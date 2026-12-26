//! Smooth, twitch-free head and eye look synchronization for cloned remote peer avatars via
//! `RealisticEyeMovements.EyeAndHeadAnimator` (`Proto.Character + 0x880`).
//!
//! Safety invariants:
//! - Every Unity/IL2CPP call executes on the Unity main thread via `il2cpp_runtime_invoke`.
//! - Every `LookTargetController` / `EyeAndHeadAnimator` / `LookAtIK` pointer is checked with
//!   `is_unity_object_alive` AND strict aliasing guards against `local_char`'s components.
//! - Clears `OnCannotGetTargetIntoView (+0x20)` & `OnTargetDestroyed (+0x28)` delegates, disables
//!   `useHeadJitter (+0x140)`, switches `HeadComponent.headAnimationType (+0x148)` to
//!   `SmoothDamping (1)`, and keeps `updateType (+0x150) = LateUpdate (0)` so Unity ticks EHA
//!   strictly AFTER `Animator` with zero feedback twitching (`#299` / `#300` / `#305`).

use crate::avatar::pose::rotate_vec_by_quat;
use crate::avatar::ragdoll_pose::OFFSET_CHARACTER_LOOK_AT_IK;
use crate::protocol::{NetQuat, NetVec3};
use crate::suppress::{SuppressCategory, SuppressGuard};
use fots_modloader_il2cpp::{Il2CppObject, Vector3};
use fots_modloader_sdk::generated::TypeMeta;
use fots_modloader_sdk::il2cpp::{
    read_field, unbox_value, write_ref_field, write_value_field, CachedRvaMethod, Il2CppArray,
};
use fots_modloader_sdk::unity::{is_unity_object_alive, Behaviour, Transform};

/// Verified `Proto.Character` head/eye look field offsets (`dump.cs` TypeDefIndex 2057).
pub const OFFSET_CHARACTER_CAN_LOOK_IDLY: usize = 0x656;
pub const OFFSET_CHARACTER_LOOK_TARGET_CONTROLLER: usize = 0x878;
pub const OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR: usize = 0x880;
pub const OFFSET_CHARACTER_MAX_HEAD_PITCH_UP: usize = 0xA90;
pub const OFFSET_CHARACTER_MAX_HEAD_PITCH_DOWN: usize = 0xA94;
pub const OFFSET_CHARACTER_MAX_HEAD_YAW: usize = 0xA98;
pub const OFFSET_CHARACTER_LOOK_AT_OVERRIDE: usize = 0xB20;
pub const OFFSET_CHARACTER_CURRENT_LOOK_TARGET: usize = 0xB28;
pub const OFFSET_CHARACTER_CONVERSATION_LOOK_TARGET: usize = 0xB30;
pub const OFFSET_CHARACTER_CAN_LOOK_AROUND: usize = 0xC10;

/// Verified `RealisticEyeMovements.EyeAndHeadAnimator` field offsets (`dump.cs` TypeDefIndex 3273).
pub const OFFSET_EHA_MAIN_WEIGHT: usize = 0x18;
pub const OFFSET_EHA_ON_CANNOT_GET_TARGET_INTO_VIEW: usize = 0x20;
pub const OFFSET_EHA_ON_TARGET_DESTROYED: usize = 0x28;
pub const OFFSET_EHA_HEAD_TRACK_TARGET_SPEED: usize = 0x3C;
pub const OFFSET_EHA_HEAD_WEIGHT: usize = 0x44;
pub const OFFSET_EHA_MAX_HEAD_PITCH_UP: usize = 0x70;
pub const OFFSET_EHA_MAX_HEAD_PITCH_DOWN: usize = 0x74;
pub const OFFSET_EHA_MAX_HEAD_YAW: usize = 0x78;
pub const OFFSET_EHA_HEAD_COMPONENT: usize = 0x120;
pub const OFFSET_EHA_EYES_WEIGHT: usize = 0x128;
pub const OFFSET_EHA_USE_HEAD_JITTER: usize = 0x140;
pub const OFFSET_EHA_UPDATE_TYPE: usize = 0x150;
pub const OFFSET_EHA_EYELIDS_WEIGHT: usize = 0x160;
pub const OFFSET_EHA_CURRENT_HEAD_TARGET_POI: usize = 0x270;
pub const OFFSET_EHA_CURRENT_EYE_TARGET_POI: usize = 0x278;
pub const OFFSET_EHA_CREATED_TARGET_XFORMS: usize = 0x2A8;
pub const OFFSET_EHA_IS_INITIALIZED: usize = 0x390;
pub const OFFSET_EHA_LOOK_TARGET: usize = 0x3A8;

/// Verified `RealisticEyeMovements.HeadComponent.headAnimationType` offset (`dump.cs` TypeDefIndex 3299).
pub const OFFSET_HEAD_COMPONENT_ANIMATION_TYPE: usize = 0x148;
/// `HeadComponent.HeadAnimationType::SmoothDamping` (`dump.cs` TypeDefIndex 3298).
pub const HEAD_ANIMATION_TYPE_SMOOTH_DAMPING: i32 = 1;

/// `EyeAndHeadAnimator.UpdateType::LateUpdate` (`0`) / `External` (`2`) (`dump.cs` TypeDefIndex 3269).
pub const EHA_UPDATE_TYPE_LATE_UPDATE: i32 = 0;
pub const EHA_UPDATE_TYPE_EXTERNAL: i32 = 2;

/// `EyeAndHeadAnimator.LookTarget::SpecificThing` (`dump.cs` TypeDefIndex 3270).
pub const EHA_LOOK_TARGET_SPECIFIC_THING: i32 = 6;

/// Verified non-ICF RVAs for `RealisticEyeMovements.EyeAndHeadAnimator` (`dump.cs`).
pub const RVA_EHA_GET_HEAD_DIRECTION: usize = 0xA09530;
pub const RVA_EHA_GET_OWN_EYE_CENTER: usize = 0xA0A100;
pub const RVA_EHA_LOOK_AT_SPECIFIC_THING_VEC3: usize = 0xA0D3F0;
pub const RVA_EHA_UPDATE1: usize = 0xA0F6B0;
pub const RVA_EHA_UPDATE2: usize = 0xA0F980;

/// Distance (meters) ahead of the peer's root-anchored eye height to place the virtual look target.
pub const HEAD_LOOK_TARGET_DISTANCE_M: f32 = 10.0;

/// Exponential smoothing rate (Hz) applied to replicated 3D `look_dir` per remote peer (`#305`).
pub const HEAD_LOOK_EMA_RATE_HZ: f32 = 12.0;

/// Smooth tracking speed written to `EyeAndHeadAnimator.headTrackTargetSpeed (+0x3C)` (`#305`).
pub const HEAD_LOOK_TRACK_TARGET_SPEED: f32 = 6.0;

/// FOV clamp relative to `clone_char`'s body forward so targets never go out-of-view (`#305`).
pub const HEAD_LOOK_MAX_YAW_DEG: f32 = 70.0;
pub const HEAD_LOOK_MAX_PITCH_DEG: f32 = 38.0;

/// Root-anchored eye heights (meters above `effective_pos`) by `Util.Stance` (avoids feedback
/// wobble from reading the moving `GetOwnEyeCenter()` bone transform).
pub const EYE_HEIGHT_STANDING_M: f32 = 1.55;
pub const EYE_HEIGHT_CROUCHING_M: f32 = 1.12;
pub const EYE_HEIGHT_PRONE_M: f32 = 0.50;

/// Sensible fallback head rotation limits (degrees) when cloning from a peer in First-Person View.
const DEFAULT_MAX_HEAD_PITCH_UP_DEG: f32 = 40.0;
const DEFAULT_MAX_HEAD_PITCH_DOWN_DEG: f32 = 40.0;
const DEFAULT_MAX_HEAD_YAW_DEG: f32 = 75.0;

pub const TYPE_EYE_AND_HEAD_ANIMATOR: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "RealisticEyeMovements",
    name: "EyeAndHeadAnimator",
    typedef_index: 3273,
};

static METHOD_EHA_GET_HEAD_DIRECTION: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_EYE_AND_HEAD_ANIMATOR,
    b"GetHeadDirection\0",
    0,
    RVA_EHA_GET_HEAD_DIRECTION,
    "EyeAndHeadAnimator::GetHeadDirection",
);
static METHOD_EHA_LOOK_AT_SPECIFIC_THING_VEC3: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_EYE_AND_HEAD_ANIMATOR,
    b"LookAtSpecificThing\0",
    2,
    RVA_EHA_LOOK_AT_SPECIFIC_THING_VEC3,
    "EyeAndHeadAnimator::LookAtSpecificThing(Vector3, float)",
);

/// Per-peer head-look EMA smoother and post-initialization delegate sanitization latch (`#305`).
#[derive(Debug, Default, Clone, Copy)]
pub struct RemoteHeadLookState {
    pub smoothed_dir: Option<NetVec3>,
    pub sanitized_after_init: bool,
}

impl RemoteHeadLookState {
    /// Clamp `raw_look_dir` within `±70°` yaw / `±38°` pitch relative to `body_rot`, then advance
    /// the 12 Hz EMA smoother toward the clamped world-space unit direction.
    pub fn step_dir(
        &mut self,
        raw_look_dir: NetVec3,
        body_rot: NetQuat,
        dt_secs: f32,
    ) -> Option<NetVec3> {
        let clamped_world = clamp_look_dir_to_body_fov(raw_look_dir, body_rot)?;
        let next = match self.smoothed_dir {
            Some(cur) => {
                let dt = dt_secs.clamp(0.0, 0.25);
                let alpha = 1.0 - (-HEAD_LOOK_EMA_RATE_HZ * dt).exp();
                let bx = cur.x + (clamped_world.x - cur.x) * alpha;
                let by = cur.y + (clamped_world.y - cur.y) * alpha;
                let bz = cur.z + (clamped_world.z - cur.z) * alpha;
                let len_sq = bx * bx + by * by + bz * bz;
                if len_sq > 1e-6 {
                    let inv = 1.0 / len_sq.sqrt();
                    NetVec3::new(bx * inv, by * inv, bz * inv)
                } else {
                    clamped_world
                }
            }
            None => clamped_world,
        };
        self.smoothed_dir = Some(next);
        Some(next)
    }
}

/// Root-anchored eye height (meters) for `Proto.Util.Stance` (`#305`).
#[inline]
pub fn head_look_eye_height_for_stance(stance: u8) -> f32 {
    match stance {
        1..=4 | 8 => EYE_HEIGHT_PRONE_M,
        5..=7 | 9 | 10 => EYE_HEIGHT_CROUCHING_M,
        _ => EYE_HEIGHT_STANDING_M,
    }
}

/// Clamp world-space `look_dir` to `±HEAD_LOOK_MAX_YAW_DEG` yaw and `±HEAD_LOOK_MAX_PITCH_DEG`
/// pitch relative to `body_rot` so `EyeAndHeadAnimator`'s target never exits its FOV (`#305`).
pub fn clamp_look_dir_to_body_fov(look_dir: NetVec3, body_rot: NetQuat) -> Option<NetVec3> {
    if !look_dir.x.is_finite() || !look_dir.y.is_finite() || !look_dir.z.is_finite() {
        return None;
    }
    let len_sq = look_dir.x * look_dir.x + look_dir.y * look_dir.y + look_dir.z * look_dir.z;
    if len_sq < 1e-6 {
        return None;
    }
    let inv_len = 1.0 / len_sq.sqrt();
    let unit_world = NetVec3::new(
        look_dir.x * inv_len,
        look_dir.y * inv_len,
        look_dir.z * inv_len,
    );

    let q = body_rot.normalized();
    let inv_q = NetQuat::new(-q.x, -q.y, -q.z, q.w);
    let local = rotate_vec_by_quat(inv_q, unit_world);

    let max_yaw = HEAD_LOOK_MAX_YAW_DEG.to_radians();
    let max_pitch = HEAD_LOOK_MAX_PITCH_DEG.to_radians();
    let yaw = local.x.atan2(local.z).clamp(-max_yaw, max_yaw);
    let pitch = local.y.clamp(-1.0, 1.0).asin().clamp(-max_pitch, max_pitch);

    let cos_p = pitch.cos();
    let clamped_local = NetVec3::new(cos_p * yaw.sin(), pitch.sin(), cos_p * yaw.cos());
    let out = rotate_vec_by_quat(q, clamped_local);
    let out_len_sq = out.x * out.x + out.y * out.y + out.z * out.z;
    if out_len_sq > 1e-6 {
        let inv = 1.0 / out_len_sq.sqrt();
        Some(NetVec3::new(out.x * inv, out.y * inv, out.z * inv))
    } else {
        Some(unit_world)
    }
}

/// Compute the world-space look target point `eye_origin + normalize(look_dir) * distance`,
/// returning `None` if any component is non-finite or `look_dir` is near-zero.
#[inline]
pub fn compute_head_look_target(
    eye_origin: NetVec3,
    look_dir: NetVec3,
    distance: f32,
) -> Option<NetVec3> {
    if !eye_origin.x.is_finite()
        || !eye_origin.y.is_finite()
        || !eye_origin.z.is_finite()
        || !look_dir.x.is_finite()
        || !look_dir.y.is_finite()
        || !look_dir.z.is_finite()
        || !distance.is_finite()
        || distance <= 1e-3
    {
        return None;
    }
    let len_sq = look_dir.x * look_dir.x + look_dir.y * look_dir.y + look_dir.z * look_dir.z;
    if len_sq < 1e-6 {
        return None;
    }
    let inv_len = 1.0 / len_sq.sqrt();
    Some(NetVec3::new(
        eye_origin.x + look_dir.x * inv_len * distance,
        eye_origin.y + look_dir.y * inv_len * distance,
        eye_origin.z + look_dir.z * inv_len * distance,
    ))
}

/// Resolve a safe positive head angle limit (degrees) from `char_limit`, falling back to `fallback`
/// if `char_limit` is non-finite or too small (e.g. zeroed in First-Person View).
#[inline]
pub fn resolve_head_angle_limit(char_limit: f32, fallback: f32) -> f32 {
    if char_limit.is_finite() && char_limit >= 5.0 {
        char_limit.clamp(5.0, 90.0)
    } else {
        fallback
    }
}

/// Read the live 3D head look direction (yaw + pitch) of `character` via
/// `RealisticEyeMovements.EyeAndHeadAnimator::GetHeadDirection()` (`0xA09530`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn read_character_head_look_dir(character: *mut Il2CppObject) -> Option<NetVec3> {
    if !is_unity_object_alive(character) {
        return None;
    }
    let eha: *mut Il2CppObject = read_field(character, OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR);
    if !is_unity_object_alive(eha) {
        return None;
    }
    let head_comp: *mut Il2CppObject = read_field(eha, OFFSET_EHA_HEAD_COMPONENT);
    if head_comp.is_null() {
        return None;
    }
    let boxed = METHOD_EHA_GET_HEAD_DIRECTION.call0(eha).ok()?;
    let v = unbox_value::<Vector3>(boxed)?;
    if !v.x.is_finite() || !v.y.is_finite() || !v.z.is_finite() {
        return None;
    }
    let len_sq = v.x * v.x + v.y * v.y + v.z * v.z;
    if len_sq < 1e-6 {
        return None;
    }
    let inv_len = 1.0 / len_sq.sqrt();
    Some(NetVec3::new(v.x * inv_len, v.y * inv_len, v.z * inv_len))
}

/// Strip `LookTargetController`'s C# event delegates from `clone_eha`, disable head jitter,
/// force `UpdateType::LateUpdate (0)`, set `headTrackTargetSpeed = 6.0`, and switch
/// `HeadComponent.headAnimationType` to `SmoothDamping (1)` (`#305`).
unsafe fn sanitize_cloned_eha(clone_char: *mut Il2CppObject, clone_eha: *mut Il2CppObject) {
    let _ = write_ref_field(
        clone_eha,
        OFFSET_EHA_ON_CANNOT_GET_TARGET_INTO_VIEW,
        core::ptr::null_mut(),
    );
    let _ = write_ref_field(
        clone_eha,
        OFFSET_EHA_ON_TARGET_DESTROYED,
        core::ptr::null_mut(),
    );
    write_value_field::<u8>(clone_eha, OFFSET_EHA_USE_HEAD_JITTER, 0);
    write_value_field::<i32>(
        clone_eha,
        OFFSET_EHA_UPDATE_TYPE,
        EHA_UPDATE_TYPE_LATE_UPDATE,
    );
    write_value_field::<f32>(
        clone_eha,
        OFFSET_EHA_HEAD_TRACK_TARGET_SPEED,
        HEAD_LOOK_TRACK_TARGET_SPEED,
    );

    let head_comp: *mut Il2CppObject = read_field(clone_eha, OFFSET_EHA_HEAD_COMPONENT);
    if !head_comp.is_null() {
        write_value_field::<i32>(
            head_comp,
            OFFSET_HEAD_COMPONENT_ANIMATION_TYPE,
            HEAD_ANIMATION_TYPE_SMOOTH_DAMPING,
        );
    }

    let _ = write_ref_field(
        clone_char,
        OFFSET_CHARACTER_LOOK_AT_OVERRIDE,
        core::ptr::null_mut(),
    );
    let _ = write_ref_field(
        clone_char,
        OFFSET_CHARACTER_CURRENT_LOOK_TARGET,
        core::ptr::null_mut(),
    );
    let _ = write_ref_field(
        clone_char,
        OFFSET_CHARACTER_CONVERSATION_LOOK_TARGET,
        core::ptr::null_mut(),
    );
}

/// Configure a freshly cloned remote avatar's head & eye look subsystem (`#241` / `#305`).
///
/// # Safety
/// Must be called on the Unity main thread with live `clone_char` distinct from `local_char`.
pub(crate) unsafe fn configure_cloned_head_look(
    local_char: *mut Il2CppObject,
    clone_char: *mut Il2CppObject,
) {
    if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char) {
        return;
    }

    write_value_field::<u8>(clone_char, OFFSET_CHARACTER_CAN_LOOK_IDLY, 0);
    write_value_field::<u8>(clone_char, OFFSET_CHARACTER_CAN_LOOK_AROUND, 0);

    let local_ltc: *mut Il2CppObject = if is_unity_object_alive(local_char) {
        read_field(local_char, OFFSET_CHARACTER_LOOK_TARGET_CONTROLLER)
    } else {
        core::ptr::null_mut()
    };
    let clone_ltc: *mut Il2CppObject =
        read_field(clone_char, OFFSET_CHARACTER_LOOK_TARGET_CONTROLLER);
    if is_unity_object_alive(clone_ltc) && (local_ltc.is_null() || clone_ltc != local_ltc) {
        let _ = Behaviour::set_enabled(clone_ltc, false);
    }

    let local_ik: *mut Il2CppObject = if is_unity_object_alive(local_char) {
        read_field(local_char, OFFSET_CHARACTER_LOOK_AT_IK)
    } else {
        core::ptr::null_mut()
    };
    let clone_ik: *mut Il2CppObject = read_field(clone_char, OFFSET_CHARACTER_LOOK_AT_IK);
    if is_unity_object_alive(clone_ik) && (local_ik.is_null() || clone_ik != local_ik) {
        let _ = Behaviour::set_enabled(clone_ik, true);
    }

    let local_eha: *mut Il2CppObject = if is_unity_object_alive(local_char) {
        read_field(local_char, OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR)
    } else {
        core::ptr::null_mut()
    };
    let clone_eha: *mut Il2CppObject =
        read_field(clone_char, OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR);
    if !is_unity_object_alive(clone_eha) || (!local_eha.is_null() && clone_eha == local_eha) {
        return;
    }

    let _ = Behaviour::set_enabled(clone_eha, true);
    sanitize_cloned_eha(clone_char, clone_eha);

    let pitch_up = resolve_head_angle_limit(
        read_field::<f32>(clone_char, OFFSET_CHARACTER_MAX_HEAD_PITCH_UP),
        DEFAULT_MAX_HEAD_PITCH_UP_DEG,
    );
    let pitch_down = resolve_head_angle_limit(
        read_field::<f32>(clone_char, OFFSET_CHARACTER_MAX_HEAD_PITCH_DOWN),
        DEFAULT_MAX_HEAD_PITCH_DOWN_DEG,
    );
    let yaw_max = resolve_head_angle_limit(
        read_field::<f32>(clone_char, OFFSET_CHARACTER_MAX_HEAD_YAW),
        DEFAULT_MAX_HEAD_YAW_DEG,
    );
    write_value_field::<f32>(clone_eha, OFFSET_EHA_MAX_HEAD_PITCH_UP, pitch_up);
    write_value_field::<f32>(clone_eha, OFFSET_EHA_MAX_HEAD_PITCH_DOWN, pitch_down);
    write_value_field::<f32>(clone_eha, OFFSET_EHA_MAX_HEAD_YAW, yaw_max);

    for weight_off in [
        OFFSET_EHA_MAIN_WEIGHT,
        OFFSET_EHA_HEAD_WEIGHT,
        OFFSET_EHA_EYES_WEIGHT,
        OFFSET_EHA_EYELIDS_WEIGHT,
    ] {
        let cur: f32 = read_field(clone_eha, weight_off);
        if !cur.is_finite() || cur < 0.01 {
            write_value_field::<f32>(clone_eha, weight_off, 1.0);
        }
    }
}

unsafe fn is_transform_in_eha_ring(eha: *mut Il2CppObject, candidate: *mut Il2CppObject) -> bool {
    if !is_unity_object_alive(candidate) {
        return false;
    }
    let arr_ptr: *mut Il2CppObject = read_field(eha, OFFSET_EHA_CREATED_TARGET_XFORMS);
    let Some(arr) = Il2CppArray::<*mut Il2CppObject>::from_raw(arr_ptr) else {
        return false;
    };
    arr.as_slice().contains(&candidate)
}

/// Drive `clone_char`'s head and eye rotation smoothly toward `look_dir` while standing
/// (`control_mode == 0`) and conscious (`#241` / `#305`):
/// - Clamps `look_dir` within `±70°` yaw / `±38°` pitch relative to `body_rot` and EMA-smooths
///   at `12 Hz` so targets never leave FOV or twitch.
/// - Anchors `eye_origin` to root-space `effective_pos + (0, stance_eye_y, 0)` (zero feedback).
/// - Updates `currentHeadTargetPOI` in-place once `SpecificThing (6)` is active, letting Unity's
///   native `EyeAndHeadAnimator::LateUpdate` + `OnVeryLateUpdate` run cleanly AFTER `Animator`.
///
/// # Safety
/// Must be called on the Unity main thread with live `clone_char` distinct from `local_char`.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn drive_clone_head_look(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    effective_pos: NetVec3,
    body_rot: NetQuat,
    stance: u8,
    look_dir: NetVec3,
    state: &mut RemoteHeadLookState,
    dt_secs: f32,
) {
    if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char) {
        return;
    }

    write_value_field::<u8>(clone_char, OFFSET_CHARACTER_CAN_LOOK_IDLY, 0);
    write_value_field::<u8>(clone_char, OFFSET_CHARACTER_CAN_LOOK_AROUND, 0);

    let local_eha: *mut Il2CppObject = if is_unity_object_alive(local_char) {
        read_field(local_char, OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR)
    } else {
        core::ptr::null_mut()
    };
    let clone_eha: *mut Il2CppObject =
        read_field(clone_char, OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR);
    if !is_unity_object_alive(clone_eha) || (!local_eha.is_null() && clone_eha == local_eha) {
        return;
    }

    if read_field::<u8>(clone_eha, OFFSET_EHA_IS_INITIALIZED) == 0 {
        return;
    }
    let head_comp: *mut Il2CppObject = read_field(clone_eha, OFFSET_EHA_HEAD_COMPONENT);
    let created_arr: *mut Il2CppObject = read_field(clone_eha, OFFSET_EHA_CREATED_TARGET_XFORMS);
    if head_comp.is_null() || created_arr.is_null() {
        return;
    }

    // Re-sanitize once after `EyeAndHeadAnimator::Initialize()` completes so delegates/jitter/
    // `SmoothDamping`/`LateUpdate` stay locked even if `Initialize()` ran on Frame 1.
    if !state.sanitized_after_init {
        sanitize_cloned_eha(clone_char, clone_eha);
        state.sanitized_after_init = true;
    }

    let Some(smooth_dir) = state.step_dir(look_dir, body_rot, dt_secs) else {
        return;
    };

    let eye_origin = NetVec3::new(
        effective_pos.x,
        effective_pos.y + head_look_eye_height_for_stance(stance),
        effective_pos.z,
    );
    let Some(target_pt) =
        compute_head_look_target(eye_origin, smooth_dir, HEAD_LOOK_TARGET_DISTANCE_M)
    else {
        return;
    };

    let look_target: i32 = read_field(clone_eha, OFFSET_EHA_LOOK_TARGET);
    let cur_head_poi: *mut Il2CppObject = read_field(clone_eha, OFFSET_EHA_CURRENT_HEAD_TARGET_POI);
    let cur_eye_poi: *mut Il2CppObject = read_field(clone_eha, OFFSET_EHA_CURRENT_EYE_TARGET_POI);

    if look_target == EHA_LOOK_TARGET_SPECIFIC_THING
        && !cur_head_poi.is_null()
        && cur_head_poi == cur_eye_poi
        && is_transform_in_eha_ring(clone_eha, cur_head_poi)
    {
        let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
        let _ = Transform::set_position(cur_head_poi, target_pt.into());
    } else {
        let mut pt: Vector3 = target_pt.into();
        let mut latency: f32 = 0.0;
        let _ = METHOD_EHA_LOOK_AT_SPECIFIC_THING_VEC3.call2(clone_eha, &mut pt, &mut latency);
    }
}
