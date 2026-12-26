//! Standing Co-Op Leash movement-vector steering (`#540`):
//! - Instead of teleporting `Transform::set_position` and faking animator fields, this module
//!   computes a camera-relative pull vector injected into `Proto.ActionManager::GetStandingMovement`
//!   (`0x82B300`).
//! - Gives 100% native walking, crouch-walking, prone-crawling, and bound-leg hopping animations
//!   on BOTH screens, real wall/door/furniture collision, stairs/slopes, and natural resistance
//!   when attempting to walk away from a taut leash anchor!
//! - Uses a wall-clock `Instant` expiry (`150ms`) so sudden unleashing or disconnect can NEVER
//!   leave stale pull input stuck.

use crate::avatar::clone_traits::rotate_vec_by_quat;
use crate::avatar::leash::{LEASH_SNAP_DISTANCE_M, LeashTickResult, compute_standing_leash_step};
use crate::protocol::{NetQuat, NetVec3};
use fots_modloader_il2cpp::Vector3;
use fots_modloader_sdk::generated::{offsets, rvas, types};
use fots_modloader_sdk::il2cpp::{CachedRvaMethod, read_field};
use fots_modloader_sdk::unity::{
    Component, Transform, is_unity_object_alive, read_local_character,
};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Standing leash pull strength floor when taut (`excess > 0`), ramping smoothly to `1.0`.
pub const LEASH_MOVE_PULL_MIN_STRENGTH: f32 = 0.35;
/// Excess distance (meters) over which pull strength ramps from `0.35` to full `1.0` jog.
pub const LEASH_MOVE_PULL_RAMP_M: f32 = 0.55;
/// Excess distance (meters) above `max_length_m` before the emergency hard-clamp engages
/// (e.g. holder drops off a ledge while leashed player has bound legs).
pub const LEASH_EMERGENCY_CLAMP_EXCESS_M: f32 = 2.0;
/// Auto-expiry duration for active pull state so sudden unleashing can never leave input stuck.
pub const LEASH_MOVE_PULL_TTL_MS: u64 = 150;

static METHOD_CAMERA_GET_MAIN: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::CAMERA,
    b"get_main\0",
    0,
    rvas::unity_engine::camera::GET_MAIN.rva,
    "UnityEngine.Camera::get_main",
);

/// Pure, unit-testable standing leash pull evaluation (`#540`):
/// - `dist_3d > 15.0m` -> `(Snapped, None, None)`.
/// - In 0G (`g_mag <= 0.05`) -> delegates to 3D `compute_standing_leash_step`, returning
///   `(res, None, step_pos)`.
/// - In normal gravity:
///   - `eff_dist <= max_len` -> `(Slack, None, None)`.
///   - `eff_dist > max_len` -> `(Pulled, Some((world_pull_dir_xz, strength)), emergency_clamp)`
///     where `strength = (0.35 + excess / 0.55).clamp(0.35, 1.0)` and `emergency_clamp` is `None`
///     for normal walking (`excess <= 2.0m`) or `Some(clamped_pos)` at `max_len + 2.0m` when
///     `excess > 2.0m`.
pub fn compute_standing_leash_pull_vector(
    cur_pos: NetVec3,
    anchor_pos: NetVec3,
    max_length_m: f32,
    gravity: NetVec3,
    dt_secs: f32,
) -> (LeashTickResult, Option<(NetVec3, f32)>, Option<NetVec3>) {
    let finite = cur_pos.x.is_finite()
        && cur_pos.y.is_finite()
        && cur_pos.z.is_finite()
        && anchor_pos.x.is_finite()
        && anchor_pos.y.is_finite()
        && anchor_pos.z.is_finite()
        && max_length_m.is_finite();
    if !finite {
        return (LeashTickResult::Slack, None, None);
    }

    let dx = anchor_pos.x - cur_pos.x;
    let dy = anchor_pos.y - cur_pos.y;
    let dz = anchor_pos.z - cur_pos.z;
    let dist_3d = (dx * dx + dy * dy + dz * dz).sqrt();
    if !dist_3d.is_finite() {
        return (LeashTickResult::Slack, None, None);
    }
    if dist_3d > LEASH_SNAP_DISTANCE_M {
        return (LeashTickResult::Snapped, None, None);
    }

    let g_mag = (gravity.x * gravity.x + gravity.y * gravity.y + gravity.z * gravity.z).sqrt();
    let zero_g = !g_mag.is_finite() || g_mag <= 0.05;
    if zero_g {
        let (res, step) =
            compute_standing_leash_step(cur_pos, anchor_pos, max_length_m, gravity, dt_secs);
        return (res, None, step);
    }

    let max_len = max_length_m.clamp(0.4, 10.0);
    let eff_dist = (dx * dx + dz * dz).sqrt();
    if !eff_dist.is_finite() || eff_dist <= max_len || eff_dist < 1e-4 {
        return (LeashTickResult::Slack, None, None);
    }

    let inv = 1.0 / eff_dist;
    let pull_dir_xz = NetVec3::new(dx * inv, 0.0, dz * inv);
    let excess = eff_dist - max_len;
    let strength = (LEASH_MOVE_PULL_MIN_STRENGTH + excess / LEASH_MOVE_PULL_RAMP_M)
        .clamp(LEASH_MOVE_PULL_MIN_STRENGTH, 1.0);

    let emergency_clamp = if excess > LEASH_EMERGENCY_CLAMP_EXCESS_M {
        let clamped_dist = max_len + LEASH_EMERGENCY_CLAMP_EXCESS_M;
        let step = eff_dist - clamped_dist;
        Some(NetVec3::new(
            cur_pos.x + pull_dir_xz.x * step,
            cur_pos.y,
            cur_pos.z + pull_dir_xz.z * step,
        ))
    } else {
        None
    };

    (
        LeashTickResult::Pulled,
        Some((pull_dir_xz, strength)),
        emergency_clamp,
    )
}

/// Project a world-space XZ pull direction & strength into camera-relative movement space
/// `(x = cam_right, y = 0, z = cam_forward)`, cancelling any outward component of `player_move`
/// opposing the leash while preserving sideways/orbiting input and clamping total XZ magnitude
/// to `<= 1.0` (`#540`).
pub fn project_world_pull_to_camera_move(
    player_move: Vector3,
    world_pull_dir_xz: NetVec3,
    pull_strength: f32,
    cam_rot: NetQuat,
) -> Vector3 {
    let dir_len = (world_pull_dir_xz.x * world_pull_dir_xz.x
        + world_pull_dir_xz.z * world_pull_dir_xz.z)
        .sqrt();
    if !dir_len.is_finite() || dir_len < 1e-4 || !pull_strength.is_finite() || pull_strength <= 0.0
    {
        return player_move;
    }
    let wx = world_pull_dir_xz.x / dir_len;
    let wz = world_pull_dir_xz.z / dir_len;
    let strength = pull_strength.clamp(0.0, 1.0);

    let q = cam_rot.normalized();
    let right_3d = rotate_vec_by_quat(q, NetVec3::new(1.0, 0.0, 0.0));
    let fwd_3d = rotate_vec_by_quat(q, NetVec3::new(0.0, 0.0, 1.0));

    let r_len = (right_3d.x * right_3d.x + right_3d.z * right_3d.z).sqrt();
    let (rx, rz) = if r_len > 1e-4 {
        (right_3d.x / r_len, right_3d.z / r_len)
    } else {
        (1.0, 0.0)
    };

    let f_len = (fwd_3d.x * fwd_3d.x + fwd_3d.z * fwd_3d.z).sqrt();
    let (fx, fz) = if f_len > 1e-4 {
        (fwd_3d.x / f_len, fwd_3d.z / f_len)
    } else {
        // Looking straight up/down: reconstruct left-handed horizontal forward from `right`.
        (-rz, rx)
    };

    let raw_px = wx * rx + wz * rz;
    let raw_pz = wx * fx + wz * fz;
    let p_len = (raw_px * raw_px + raw_pz * raw_pz).sqrt();
    if !p_len.is_finite() || p_len < 1e-4 {
        return player_move;
    }
    let px = raw_px / p_len;
    let pz = raw_pz / p_len;

    let mut mx = if player_move.x.is_finite() {
        player_move.x
    } else {
        0.0
    };
    let mut mz = if player_move.z.is_finite() {
        player_move.z
    } else {
        0.0
    };

    // Cancel any outward WASD component opposing the taut leash while keeping sideways/orbiting.
    let dot = mx * px + mz * pz;
    if dot < 0.0 {
        mx -= dot * px;
        mz -= dot * pz;
    }

    mx += px * strength;
    mz += pz * strength;

    let mag = (mx * mx + mz * mz).sqrt();
    if mag > 1.0 && mag.is_finite() {
        mx /= mag;
        mz /= mag;
    }

    Vector3 {
        x: mx,
        y: 0.0,
        z: mz,
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct LocalLeashMovePullState {
    world_pull_dir_xz: NetVec3,
    strength: f32,
    expires_at: Option<Instant>,
}

impl LocalLeashMovePullState {
    const fn empty() -> Self {
        Self {
            world_pull_dir_xz: NetVec3::ZERO,
            strength: 0.0,
            expires_at: None,
        }
    }

    fn active_at(&self, now: Instant) -> Option<(NetVec3, f32)> {
        let exp = self.expires_at?;
        if now <= exp && self.strength > 0.01 {
            Some((self.world_pull_dir_xz, self.strength))
        } else {
            None
        }
    }
}

static LOCAL_LEASH_MOVE_PULL: Mutex<LocalLeashMovePullState> =
    Mutex::new(LocalLeashMovePullState::empty());

/// Publish the active standing leash pull vector with a `150ms` auto-expiry window (`#540`).
pub(crate) fn set_local_leash_move_pull(world_pull_dir_xz: NetVec3, strength: f32) {
    let mut st = LOCAL_LEASH_MOVE_PULL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.world_pull_dir_xz = world_pull_dir_xz;
    st.strength = strength.clamp(0.0, 1.0);
    st.expires_at = Some(Instant::now() + Duration::from_millis(LEASH_MOVE_PULL_TTL_MS));
}

/// Immediately clear any active standing leash pull vector (called when slack, snapped, ragdolled,
/// or on disconnect/world reload).
pub(crate) fn clear_local_leash_move_pull() {
    let mut st = LOCAL_LEASH_MOVE_PULL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *st = LocalLeashMovePullState::empty();
}

/// Modify the camera-relative movement vector returned by `Proto.ActionManager::GetStandingMovement`
/// (`0x82B300`) whenever the local player is standing (`controlMode == 0`) and being pulled by a
/// taut Co-Op Leash (`#540`). Returns `orig_move` unchanged whenever slack, unleashed, or ragdolled.
///
/// # Safety
/// Must be called on the Unity main thread from `detour_action_manager_get_standing_movement`.
pub unsafe fn modify_standing_movement_for_leash(orig_move: Vector3) -> Vector3 {
    unsafe {
        let active = {
            let st = LOCAL_LEASH_MOVE_PULL
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.active_at(Instant::now())
        };
        let Some((world_pull_dir_xz, strength)) = active else {
            return orig_move;
        };

        let Some(local_char) = read_local_character() else {
            return orig_move;
        };
        if !is_unity_object_alive(local_char) {
            return orig_move;
        }
        let control_mode: i32 = read_field(
            local_char,
            offsets::proto::character::instance::CONTROL_MODE,
        );
        if control_mode != 0 {
            return orig_move;
        }

        let cam_rot = METHOD_CAMERA_GET_MAIN
            .invoke_static(&mut [])
            .ok()
            .filter(|&c| is_unity_object_alive(c))
            .and_then(|c| Component::transform(c))
            .and_then(|tf| Transform::rotation(tf))
            .or_else(|| Component::transform(local_char).and_then(|tf| Transform::rotation(tf)))
            .map(NetQuat::from)
            .unwrap_or(NetQuat::IDENTITY);

        project_world_pull_to_camera_move(orig_move, world_pull_dir_xz, strength, cam_rot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::f32::consts::{FRAC_PI_2, FRAC_PI_4};

    fn yaw_quat(rad: f32) -> NetQuat {
        let half = rad * 0.5;
        NetQuat::new(0.0, half.sin(), 0.0, half.cos())
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn camera_projection_handles_all_cardinal_rotations_resistance_and_orbiting() {
        assert_eq!(rvas::unity_engine::camera::GET_MAIN.rva, 0x2AE6510);
        assert!(!rvas::unity_engine::camera::GET_MAIN.icf_shared);

        let zero = Vector3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        };
        let pull_north = NetVec3::new(0.0, 0.0, 1.0); // world +Z

        // 0 deg: facing +Z -> pull +Z is forward (+Z in cam space).
        let m0 = project_world_pull_to_camera_move(zero, pull_north, 0.8, yaw_quat(0.0));
        assert!(m0.x.abs() < 1e-4 && (m0.z - 0.8).abs() < 1e-4 && m0.y == 0.0);

        // +90 deg: facing +X, right = -Z -> world +Z is cam left (-X).
        let m90 = project_world_pull_to_camera_move(zero, pull_north, 0.8, yaw_quat(FRAC_PI_2));
        assert!((m90.x + 0.8).abs() < 1e-4 && m90.z.abs() < 1e-4);

        // 180 deg: facing -Z -> world +Z is cam backward (-Z).
        let m180 = project_world_pull_to_camera_move(
            zero,
            pull_north,
            0.8,
            yaw_quat(core::f32::consts::PI),
        );
        assert!(m180.x.abs() < 1e-4 && (m180.z + 0.8).abs() < 1e-4);

        // -90 deg: facing -X, right = +Z -> world +Z is cam right (+X).
        let mn90 = project_world_pull_to_camera_move(zero, pull_north, 0.8, yaw_quat(-FRAC_PI_2));
        assert!((mn90.x - 0.8).abs() < 1e-4 && mn90.z.abs() < 1e-4);

        // Player pressing WASD directly AWAY from anchor (-Z in cam space) -> outward component
        // cancelled cleanly so player is still pulled toward anchor (+Z)!
        let resist = project_world_pull_to_camera_move(
            Vector3 {
                x: 0.0,
                y: 0.0,
                z: -1.0,
            },
            pull_north,
            0.7,
            yaw_quat(0.0),
        );
        assert!(resist.x.abs() < 1e-4 && (resist.z - 0.7).abs() < 1e-4);

        // Player pressing sideways (+X) while pulled forward (+Z) -> orbits cleanly, mag <= 1.0.
        let orbit = project_world_pull_to_camera_move(
            Vector3 {
                x: 1.0,
                y: 0.0,
                z: 0.0,
            },
            pull_north,
            0.9,
            yaw_quat(0.0),
        );
        let orbit_mag = (orbit.x * orbit.x + orbit.z * orbit.z).sqrt();
        assert!(orbit.x > 0.5 && orbit.z > 0.5 && orbit_mag <= 1.0 + 1e-5);

        // Diagonal 45 deg check ensures unit projection stays normalized.
        let m45 = project_world_pull_to_camera_move(zero, pull_north, 1.0, yaw_quat(FRAC_PI_4));
        assert!(((m45.x * m45.x + m45.z * m45.z).sqrt() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn standing_leash_pull_vector_avoids_teleport_below_2m_excess_and_clamps_above() {
        let grav = NetVec3::new(0.0, -5.04, 0.0);

        // Slack inside max_len -> no pull, no clamp.
        let (r_slack, pull_s, clamp_s) = compute_standing_leash_pull_vector(
            NetVec3::new(1.5, 0.5, 0.0),
            NetVec3::new(0.0, 1.5, 0.0),
            2.0,
            grav,
            0.016,
        );
        assert_eq!(r_slack, LeashTickResult::Slack);
        assert!(pull_s.is_none() && clamp_s.is_none());

        // Normal taut walk (excess = 0.5m <= 2.0m) -> movement pull ONLY, ZERO teleport clamp!
        let (r_taut, pull_t, clamp_t) = compute_standing_leash_pull_vector(
            NetVec3::new(2.5, 0.5, 0.0),
            NetVec3::new(0.0, 1.5, 0.0),
            2.0,
            grav,
            0.016,
        );
        assert_eq!(r_taut, LeashTickResult::Pulled);
        let (dir, strength) = pull_t.expect("pull vector expected");
        assert!((dir.x + 1.0).abs() < 1e-5 && dir.z.abs() < 1e-5);
        assert!((LEASH_MOVE_PULL_MIN_STRENGTH..=1.0).contains(&strength));
        assert!(clamp_t.is_none(), "normal taut pull must not teleport");

        // Emergency hard-clamp (> max_len + 2.0m): clamps XZ to max_len + 2.0m preserving Y.
        let (r_far, pull_f, clamp_f) = compute_standing_leash_pull_vector(
            NetVec3::new(6.0, 0.5, 0.0),
            NetVec3::new(0.0, 1.5, 0.0),
            2.0,
            grav,
            0.016,
        );
        assert_eq!(r_far, LeashTickResult::Pulled);
        assert!(pull_f.is_some());
        let clamped = clamp_f.expect("emergency clamp expected above +2.0m excess");
        assert!((clamped.x - 4.0).abs() < 1e-4 && (clamped.y - 0.5).abs() < 1e-5);

        // Snap (> 15.0m).
        let (r_snap, pull_sn, clamp_sn) = compute_standing_leash_pull_vector(
            NetVec3::new(20.0, 0.0, 0.0),
            NetVec3::ZERO,
            2.0,
            grav,
            0.016,
        );
        assert_eq!(r_snap, LeashTickResult::Snapped);
        assert!(pull_sn.is_none() && clamp_sn.is_none());
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn leash_collar_detection_catenary_sag_and_standing_pull_math() {
        use crate::avatar::leash::*;
        assert_eq!(MP_CMD_LEASH, "mp_leash");
        assert_eq!(MP_CMD_UNLEASH, "mp_unleash");
        assert_eq!(MP_CMD_YANK_LEASH, "mp_yank_leash");
        assert_eq!(MP_CMD_TIE_LEASH_HERE, "mp_tie_leash_here");
        assert_eq!(MP_CMD_TAKE_LEASH, "mp_take_leash");
        assert_eq!(TYPE_UNITY_LINE_RENDERER.typedef_index, 9829);
        assert_eq!(RVA_LINE_RENDERER_SET_POSITION, 0x2AF3350);
        assert_eq!(RVA_SHADER_FIND, 0x2B053D0);
        assert_eq!(RVA_MATERIAL_CTOR_SHADER, 0x2AF6D90);

        assert!(is_collar_item_name("chaincollar"));
        assert!(is_collar_item_name("PostureCollar(Clone)"));
        assert!(is_collar_item_name("elegancecollar"));
        assert!(!is_collar_item_name("armbinder"));
        assert!(!is_collar_item_name(""));

        let a = NetVec3::new(0.0, 1.4, 0.0);
        let b = NetVec3::new(1.2, 1.4, 0.0);
        let pts_0g = compute_leash_catenary_points(a, b, 2.0, NetVec3::ZERO);
        assert!((pts_0g[0].x - a.x).abs() < 1e-5);
        assert!((pts_0g[LEASH_SEGMENT_POINTS - 1].x - b.x).abs() < 1e-5);
        assert!((pts_0g[LEASH_SEGMENT_POINTS / 2].y - 1.4).abs() < 1e-5);

        let pts_ship = compute_leash_catenary_points(a, b, 2.0, NetVec3::new(0.0, -5.04, 0.0));
        assert!(pts_ship[LEASH_SEGMENT_POINTS / 2].y < 1.0);
        let pts_taut = compute_leash_catenary_points(
            NetVec3::new(0.0, 1.4, 0.0),
            NetVec3::new(2.5, 1.4, 0.0),
            2.0,
            NetVec3::new(0.0, -5.04, 0.0),
        );
        assert!((pts_taut[LEASH_SEGMENT_POINTS / 2].y - 1.4).abs() < 1e-5);

        let grav = NetVec3::new(0.0, -5.04, 0.0);
        let (r_slack, p_slack) = compute_standing_leash_step(
            NetVec3::new(1.5, 0.0, 0.0),
            NetVec3::new(0.0, 1.0, 0.0),
            2.0,
            grav,
            0.016,
        );
        assert_eq!(r_slack, LeashTickResult::Slack);
        assert!(p_slack.is_none());

        let (r_pull, p_pull) = compute_standing_leash_step(
            NetVec3::new(4.0, 0.5, 0.0),
            NetVec3::new(0.0, 1.5, 0.0),
            2.0,
            grav,
            0.016,
        );
        assert_eq!(r_pull, LeashTickResult::Pulled);
        let next = p_pull.unwrap();
        assert!(next.x <= 2.0 + LEASH_HARD_CLAMP_SLACK_M + 1e-4);
        assert!((next.y - 0.5).abs() < 1e-5);

        let (r_snap, _) = compute_standing_leash_step(
            NetVec3::new(20.0, 0.0, 0.0),
            NetVec3::ZERO,
            2.0,
            grav,
            0.016,
        );
        assert_eq!(r_snap, LeashTickResult::Snapped);
    }
}
