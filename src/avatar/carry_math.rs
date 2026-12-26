//! Pure, unit-testable Co-op Carry math (`#344` / `#349` / `#358`):
//! - Root-relative vanilla handle projection (`RelativeHandlePose`), immune to frozen remote
//!   `PuppetMaster` handles at spawn (`#358`).
//! - Exact vanilla handle-to-handle rigidbody alignment (`compute_handle_aligned_rb_target`).
//! - Clamped world-space angular velocity spring (`compute_clamped_angular_velocity`).
//! - Mass-independent linear spring-damper velocity delta (`compute_clamped_carry_dv`).

use crate::avatar::head_look::quat_mul;
use crate::avatar::pose::rotate_vec_by_quat;
use crate::protocol::{CarryStyle, NetQuat, NetVec3};

/// Spring-damper & angular alignment tuning constants.
pub const CARRY_SPRING_STIFFNESS: f32 = 210.0;
pub const CARRY_SPRING_DAMPING: f32 = 26.0;
pub const CARRY_SECONDARY_STIFFNESS: f32 = 85.0;
pub const CARRY_SECONDARY_DAMPING: f32 = 18.0;
pub const CARRY_GRAVITY_COMP_MPS2: f32 = 14.5;
pub const CARRY_MAX_ACCEL_MPS2: f32 = 160.0;
pub const CARRY_MAX_DV_PER_FRAME: f32 = 5.0;
pub const CARRY_ANGULAR_GAIN: f32 = 12.0;
pub const CARRY_MAX_ANGULAR_VEL_RAD_S: f32 = 14.0;
pub const CARRY_TELEPORT_SNAP_DIST_M: f32 = 2.0;

/// Vanilla carrier handle pose captured relative to a standing `local_char`'s root `Transform`
/// (`#358`), allowing remote `carrier_clone`s (whose `PuppetMaster` is disabled/frozen at spawn)
/// to project the exact vanilla shoulder/front handle position & orientation anywhere in the map.
#[derive(Debug, Clone, Copy)]
pub struct RelativeHandlePose {
    pub local_pos: NetVec3,
    pub local_rot: NetQuat,
    pub putdown_local: NetVec3,
}

/// Spring-damper parameters for mass-independent carry velocity steering.
#[derive(Debug, Clone, Copy)]
pub struct CarrySpringParams {
    pub stiffness: f32,
    pub damping: f32,
    pub gravity_comp: f32,
    pub max_accel: f32,
}

#[inline]
pub(crate) fn style_slot(style: CarryStyle) -> usize {
    match style {
        CarryStyle::Shoulder => 0,
        CarryStyle::Front => 1,
    }
}

#[inline]
pub(crate) fn quat_inv(q: NetQuat) -> NetQuat {
    let n = q.normalized();
    NetQuat::new(-n.x, -n.y, -n.z, n.w)
}

/// Convert a standing character's live `(h_pos, h_rot)` into root-relative `(local_pos, local_rot)`.
pub fn compute_root_relative_handle_pose(
    root_pos: NetVec3,
    root_rot: NetQuat,
    h_pos: NetVec3,
    h_rot: NetQuat,
    putdown_local: NetVec3,
) -> RelativeHandlePose {
    let inv_r = quat_inv(root_rot);
    let local_pos = rotate_vec_by_quat(
        inv_r,
        NetVec3::new(
            h_pos.x - root_pos.x,
            h_pos.y - root_pos.y,
            h_pos.z - root_pos.z,
        ),
    );
    RelativeHandlePose {
        local_pos,
        local_rot: quat_mul(inv_r, h_rot.normalized()),
        putdown_local,
    }
}

/// Project a cached standing root-relative handle pose onto a live carrier's `(pos, rot)`.
pub fn apply_root_relative_handle_pose(
    carrier_pos: NetVec3,
    carrier_rot: NetQuat,
    rel: RelativeHandlePose,
) -> (NetVec3, NetQuat) {
    let q = carrier_rot.normalized();
    let world_off = rotate_vec_by_quat(q, rel.local_pos);
    (
        NetVec3::new(
            carrier_pos.x + world_off.x,
            carrier_pos.y + world_off.y,
            carrier_pos.z + world_off.z,
        ),
        quat_mul(q, rel.local_rot),
    )
}

/// Compute exact vanilla target `(target_rb_pos, target_rb_rot)` that aligns `carriedHandle`
/// 1:1 in world position and rotation onto `carrierHandle` (`#349`).
pub fn compute_handle_aligned_rb_target(
    carrier_h_pos: NetVec3,
    carrier_h_rot: NetQuat,
    carried_h_pos: NetVec3,
    carried_h_rot: NetQuat,
    rb_pos: NetVec3,
    rb_rot: NetQuat,
) -> (NetVec3, NetQuat) {
    let rb_inv = quat_inv(rb_rot);
    let q_local = quat_mul(rb_inv, carried_h_rot.normalized());
    let p_local = rotate_vec_by_quat(
        rb_inv,
        NetVec3::new(
            carried_h_pos.x - rb_pos.x,
            carried_h_pos.y - rb_pos.y,
            carried_h_pos.z - rb_pos.z,
        ),
    );
    let target_rb_rot = quat_mul(carrier_h_rot.normalized(), quat_inv(q_local));
    let world_off = rotate_vec_by_quat(target_rb_rot, p_local);
    let target_rb_pos = NetVec3::new(
        carrier_h_pos.x - world_off.x,
        carrier_h_pos.y - world_off.y,
        carrier_h_pos.z - world_off.z,
    );
    (target_rb_pos, target_rb_rot)
}

/// Compute clamped world-space angular velocity (rad/s) driving `cur_rot` smoothly toward
/// `target_rot` along the shortest quaternion path (`#349`).
pub fn compute_clamped_angular_velocity(
    cur_rot: NetQuat,
    target_rot: NetQuat,
    gain: f32,
    max_rad_s: f32,
) -> NetVec3 {
    let mut q_err = quat_mul(target_rot.normalized(), quat_inv(cur_rot));
    if q_err.w < 0.0 {
        q_err = NetQuat::new(-q_err.x, -q_err.y, -q_err.z, -q_err.w);
    }
    let sin_half = (q_err.x * q_err.x + q_err.y * q_err.y + q_err.z * q_err.z).sqrt();
    if sin_half < 1e-5 || !sin_half.is_finite() {
        return NetVec3::ZERO;
    }
    let angle = 2.0 * sin_half.atan2(q_err.w.clamp(-1.0, 1.0));
    let speed = (angle * gain).clamp(-max_rad_s.abs(), max_rad_s.abs());
    let scale = speed / sin_half;
    NetVec3::new(q_err.x * scale, q_err.y * scale, q_err.z * scale)
}

/// Compute a clamped, frame-rate-independent velocity delta (`ForceMode::VelocityChange`) pulling
/// a rigidbody at `(body_pos, rel_vel)` toward `anchor_pos` with gravity feedforward.
pub fn compute_clamped_carry_dv(
    body_pos: NetVec3,
    rel_vel: NetVec3,
    anchor_pos: NetVec3,
    params: CarrySpringParams,
    dt_secs: f32,
) -> NetVec3 {
    let finite = body_pos.x.is_finite()
        && body_pos.y.is_finite()
        && body_pos.z.is_finite()
        && rel_vel.x.is_finite()
        && rel_vel.y.is_finite()
        && rel_vel.z.is_finite()
        && anchor_pos.x.is_finite()
        && anchor_pos.y.is_finite()
        && anchor_pos.z.is_finite()
        && dt_secs.is_finite();
    if !finite {
        return NetVec3::ZERO;
    }
    let dt = dt_secs.clamp(0.004, 0.05);
    let eff_damping = params.damping.min(0.85 / dt);

    let mut ax = (anchor_pos.x - body_pos.x) * params.stiffness - rel_vel.x * eff_damping;
    let mut ay = (anchor_pos.y - body_pos.y) * params.stiffness - rel_vel.y * eff_damping
        + params.gravity_comp;
    let mut az = (anchor_pos.z - body_pos.z) * params.stiffness - rel_vel.z * eff_damping;

    let accel_sq = ax * ax + ay * ay + az * az;
    let max_a = params.max_accel.max(1.0);
    if accel_sq > max_a * max_a {
        let scale = max_a / accel_sq.sqrt();
        ax *= scale;
        ay *= scale;
        az *= scale;
    }

    let mut dvx = ax * dt;
    let mut dvy = ay * dt;
    let mut dvz = az * dt;
    let dv_sq = dvx * dvx + dvy * dvy + dvz * dvz;
    if dv_sq > CARRY_MAX_DV_PER_FRAME * CARRY_MAX_DV_PER_FRAME {
        let scale = CARRY_MAX_DV_PER_FRAME / dv_sq.sqrt();
        dvx *= scale;
        dvy *= scale;
        dvz *= scale;
    }
    NetVec3::new(dvx, dvy, dvz)
}

/// Compute fallback primary (`rbHip`) and secondary (`rbAbdomenUpper`) targets around `anchor`
/// when `Actor.carryData` handles are unavailable.
pub fn compute_carry_body_targets(
    anchor: NetVec3,
    carrier_rot: NetQuat,
    style: CarryStyle,
) -> (NetVec3, NetVec3) {
    let q = carrier_rot.normalized();
    let (hip_local, chest_local) = match style {
        CarryStyle::Shoulder => (NetVec3::ZERO, NetVec3::new(0.0, -0.05, -0.14)),
        CarryStyle::Front => (
            NetVec3::new(-0.12, -0.02, 0.0),
            NetVec3::new(0.18, 0.08, 0.0),
        ),
    };
    let hip_off = rotate_vec_by_quat(q, hip_local);
    let chest_off = rotate_vec_by_quat(q, chest_local);
    (
        NetVec3::new(
            anchor.x + hip_off.x,
            anchor.y + hip_off.y,
            anchor.z + hip_off.z,
        ),
        NetVec3::new(
            anchor.x + chest_off.x,
            anchor.y + chest_off.y,
            anchor.z + chest_off.z,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avatar::carry::*;
    use crate::avatar::head_look::quat_from_axis_angle;
    use core::f32::consts::FRAC_PI_2;

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn carry_verified_constants_templates_and_keys() {
        assert_eq!(
            carrier_attachment_template_name(CarryStyle::Shoulder),
            "CarryingShoulder"
        );
        assert_eq!(
            carrier_attachment_template_name(CarryStyle::Front),
            "CarryingDouble"
        );
        assert_eq!(carrier_data_key(CarryStyle::Shoulder), "shoulder");
        assert_eq!(carrier_data_key(CarryStyle::Front), "front");
        assert_eq!(carried_data_key(CarryStyle::Shoulder), "hip");
        assert_eq!(carried_data_key(CarryStyle::Front), "chest");
        assert_eq!(OFFSET_ACTOR_CARRY_DATA, 0x1D8);
        assert_eq!(OFFSET_CHARACTER_CARRIERS_DATA, 0xB38);
        assert_eq!(OFFSET_CHARACTER_CARRIER_ATTACHMENT, 0xBB0);
        assert_eq!(OFFSET_REPOSITORY_ATTACHMENT_TEMPLATES, 0x70);
        assert_eq!(OFFSET_CARRY_DATA_HANDLE, 0x10);
        assert_eq!(OFFSET_CARRY_DATA_OFFSET_ON_PUTDOWN, 0x20);
        assert_eq!(OFFSET_RAGDOLL_CONTROLLER_RB_HIP, 0xC0);
        assert_eq!(OFFSET_RAGDOLL_CONTROLLER_RB_ABDOMEN_UPPER, 0xD0);
        assert_eq!(RVA_ATTACHMENT_CTOR, 0x6EAEB0);
        assert_eq!(RVA_ITEM_ADD_SINGLE_ATTACHMENT, 0x7DC840);
        assert_eq!(RVA_ITEM_REMOVE_SINGLE_ATTACHMENT, 0x7EFFC0);
        assert_eq!(RVA_RIGIDBODY_ADD_FORCE_MODE, 0x2B9D7F0);
        assert_eq!(RVA_RIGIDBODY_GET_POSITION, 0x2B9E480);
        assert_eq!(RVA_RIGIDBODY_GET_ROTATION, 0x2B9E520);
        assert_eq!(RVA_RIGIDBODY_GET_VELOCITY, 0x2B9E600);
        assert_eq!(RVA_RIGIDBODY_SET_ANGULAR_VELOCITY, 0x2B9E790);
    }

    #[test]
    fn carry_handle_alignment_angular_spring_and_clamping() {
        let params = CarrySpringParams {
            stiffness: CARRY_SPRING_STIFFNESS,
            damping: CARRY_SPRING_DAMPING,
            gravity_comp: CARRY_GRAVITY_COMP_MPS2,
            max_accel: CARRY_MAX_ACCEL_MPS2,
        };
        let dv = compute_clamped_carry_dv(
            NetVec3::new(0.0, 1.0, 0.0),
            NetVec3::ZERO,
            NetVec3::new(0.0, 1.2, 0.3),
            params,
            0.016,
        );
        assert!(dv.y > 0.5 && dv.z > 0.5);

        let huge = compute_clamped_carry_dv(
            NetVec3::ZERO,
            NetVec3::ZERO,
            NetVec3::new(50.0, 50.0, 50.0),
            params,
            0.05,
        );
        let mag = (huge.x * huge.x + huge.y * huge.y + huge.z * huge.z).sqrt();
        assert!(mag <= CARRY_MAX_DV_PER_FRAME + 1e-4);

        let rb_pos = NetVec3::new(0.0, 1.0, 0.0);
        let rb_rot = NetQuat::IDENTITY;
        let carried_h_pos = NetVec3::new(0.0, 1.0, 0.2);
        let carried_h_rot = quat_from_axis_angle(NetVec3::new(1.0, 0.0, 0.0), FRAC_PI_2);
        let carrier_h_pos = NetVec3::new(3.0, 1.5, -1.0);
        let carrier_h_rot = quat_from_axis_angle(NetVec3::new(0.0, 1.0, 0.0), FRAC_PI_2);

        let (t_pos, t_rot) = compute_handle_aligned_rb_target(
            carrier_h_pos,
            carrier_h_rot,
            carried_h_pos,
            carried_h_rot,
            rb_pos,
            rb_rot,
        );
        let q_local = quat_mul(quat_inv(rb_rot), carried_h_rot);
        let achieved_h_rot = quat_mul(t_rot, q_local);
        let dot = (achieved_h_rot.x * carrier_h_rot.x
            + achieved_h_rot.y * carrier_h_rot.y
            + achieved_h_rot.z * carrier_h_rot.z
            + achieved_h_rot.w * carrier_h_rot.w)
            .abs();
        assert!(approx(dot, 1.0, 1e-4));

        let achieved_h_pos = {
            let off = rotate_vec_by_quat(t_rot, NetVec3::new(0.0, 0.0, 0.2));
            NetVec3::new(t_pos.x + off.x, t_pos.y + off.y, t_pos.z + off.z)
        };
        assert!(approx(achieved_h_pos.x, carrier_h_pos.x, 1e-4));
        assert!(approx(achieved_h_pos.y, carrier_h_pos.y, 1e-4));
        assert!(approx(achieved_h_pos.z, carrier_h_pos.z, 1e-4));

        let omega = compute_clamped_angular_velocity(
            NetQuat::IDENTITY,
            carrier_h_rot,
            CARRY_ANGULAR_GAIN,
            CARRY_MAX_ANGULAR_VEL_RAD_S,
        );
        assert!(omega.y > 0.0 && omega.y <= CARRY_MAX_ANGULAR_VEL_RAD_S + 1e-4);
    }

    #[test]
    fn root_relative_handle_projection_tracks_moved_rotated_carrier() {
        // Capture handle on standing local_char at spawn with +0.2 right, +1.35 up, +0.1 forward.
        let spawn_pos = NetVec3::new(-4.0, 0.0, 2.0);
        let spawn_rot = NetQuat::IDENTITY;
        let spawn_h_pos = NetVec3::new(-3.8, 1.35, 2.1);
        let spawn_h_rot = quat_from_axis_angle(NetVec3::new(1.0, 0.0, 0.0), 0.35);
        let putdown = NetVec3::new(0.0, 0.35, 0.75);

        let rel = compute_root_relative_handle_pose(
            spawn_pos,
            spawn_rot,
            spawn_h_pos,
            spawn_h_rot,
            putdown,
        );
        assert!(approx(rel.local_pos.x, 0.2, 1e-4));
        assert!(approx(rel.local_pos.y, 1.35, 1e-4));
        assert!(approx(rel.local_pos.z, 0.1, 1e-4));

        // Project onto remote carrier_clone 50m away rotated +90 deg yaw around +Y:
        // local (+0.2, +1.35, +0.1) rotates to (+0.1, +1.35, -0.2) in Unity left-handed coords.
        let far_pos = NetVec3::new(46.0, 3.0, -28.0);
        let far_rot = quat_from_axis_angle(NetVec3::new(0.0, 1.0, 0.0), FRAC_PI_2);
        let (proj_pos, proj_rot) = apply_root_relative_handle_pose(far_pos, far_rot, rel);
        assert!(approx(proj_pos.x, 46.1, 1e-4));
        assert!(approx(proj_pos.y, 4.35, 1e-4));
        assert!(approx(proj_pos.z, -28.2, 1e-4));

        let expected_rot = quat_mul(far_rot, spawn_h_rot);
        let dot = (proj_rot.x * expected_rot.x
            + proj_rot.y * expected_rot.y
            + proj_rot.z * expected_rot.z
            + proj_rot.w * expected_rot.w)
            .abs();
        assert!(approx(dot, 1.0, 1e-4));
    }
}
