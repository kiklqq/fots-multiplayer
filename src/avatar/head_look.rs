//! Smooth, 100% twitch-free head rotation synchronization for cloned remote peer avatars
//! (`#240` / `#305` / `#339` / `#345` / `#346`).
//!
//! Architecture:
//! - On clone setup (`configure_cloned_head_look`), DISABLES `EyeAndHeadAnimator (+0x880)`,
//!   `LookTargetController (+0x878)`, and `LookAtIK (+0x858)` (with strict `!= local_*` guards)
//!   so ZERO Unity subsystems fight over `Spine`/`Neck`/`Head`.
//! - During `drive_dummy_pose` (`Update`), computes FOV-clamped (`±65°` yaw, `±35°` pitch)
//!   EMA-smoothed (`11 Hz`) local `(yaw_rad, pitch_rad)` relative to `body_rot` and publishes it
//!   to `HEAD_LOOK_LATE_TARGETS[clone_char]`.
//! - Inside `detour_character_late_update` (`0x73AF80`, strictly AFTER Unity's `Animator` runs),
//!   [`apply_clone_head_look_late_update`] applies world-frame additive delta quaternions:
//!   **35%** onto cached `BONE_NECK (9)` and **65%** onto cached `BONE_HEAD (10)`.

use crate::avatar::pose::rotate_vec_by_quat;
use crate::avatar::ragdoll_pose::{
    BONE_HEAD, BONE_NECK, OFFSET_CHARACTER_AIM_IK_PRIMARY, OFFSET_CHARACTER_AIM_IK_SECONDARY,
    OFFSET_CHARACTER_FULL_BODY_BIPED_IK, OFFSET_CHARACTER_GROUNDER, OFFSET_CHARACTER_LOOK_AT_IK,
    RVA_ANIMATOR_GET_BONE_TRANSFORM,
};
use crate::protocol::{NetQuat, NetVec3};
use crate::suppress::{SuppressCategory, SuppressGuard};
use fots_modloader_il2cpp::{Il2CppObject, Vector3};
use fots_modloader_sdk::generated::{TypeMeta, offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppArray, read_field, unbox_value, write_ref_field, write_value_field,
};
use fots_modloader_sdk::unity::{
    Behaviour, Component, GameObject, Transform, is_unity_object_alive, read_local_character,
};
use std::collections::{HashMap, HashSet};
use std::sync::{OnceLock, RwLock};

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
pub const HEAD_ANIMATION_TYPE_SMOOTH_DAMPING: i32 = 1;
pub const EHA_UPDATE_TYPE_LATE_UPDATE: i32 = 0;
pub const EHA_UPDATE_TYPE_EXTERNAL: i32 = 2;
pub const EHA_LOOK_TARGET_SPECIFIC_THING: i32 = 6;

/// Verified non-ICF RVAs for `RealisticEyeMovements.EyeAndHeadAnimator` (`dump.cs`).
pub const RVA_EHA_GET_HEAD_DIRECTION: usize = 0xA09530;
pub const RVA_EHA_GET_OWN_EYE_CENTER: usize = 0xA0A100;
pub const RVA_EHA_LOOK_AT_SPECIFIC_THING_VEC3: usize = 0xA0D3F0;
pub const RVA_EHA_UPDATE1: usize = 0xA0F6B0;
pub const RVA_EHA_UPDATE2: usize = 0xA0F980;

/// Direct-bone head look tuning (`#339` / `#345` / `#346`).
pub const HEAD_LOOK_TARGET_DISTANCE_M: f32 = 10.0;
pub const HEAD_LOOK_EMA_RATE_HZ: f32 = 11.0;
pub const HEAD_LOOK_TRACK_TARGET_SPEED: f32 = 6.0;
pub const HEAD_LOOK_MAX_YAW_DEG: f32 = 65.0;
pub const HEAD_LOOK_MAX_PITCH_DEG: f32 = 35.0;
pub const HEAD_LOOK_NECK_SHARE: f32 = 0.35;
pub const HEAD_LOOK_HEAD_SHARE: f32 = 0.65;

/// Root-anchored eye heights (meters) by `Util.Stance`.
pub const EYE_HEIGHT_STANDING_M: f32 = 1.55;
pub const EYE_HEIGHT_CROUCHING_M: f32 = 1.12;
pub const EYE_HEIGHT_PRONE_M: f32 = 0.50;

/// Verified non-ICF RVAs for `UnityEngine.Animator` update mode (`#376`, `Normal = 0`,
/// `AnimatePhysics = 1`) — switching remote clones to `Normal (0)` eliminates 50 Hz
/// `AnimatePhysics` vs 60–144 FPS `LateUpdate` bone-accumulation flicker.
pub const RVA_ANIMATOR_GET_UPDATE_MODE: usize = 0x2ADAB30;
pub const RVA_ANIMATOR_SET_UPDATE_MODE: usize = 0x2ADAF40;
pub const ANIMATOR_UPDATE_MODE_NORMAL: i32 = 0;

/// Verified `Proto.Character.IKComponents` (`IK[]`) and `Proto.PostureCorrecter`
/// (`puppetMaster +0x18`, `active +0x20`) offsets (`#376` / `#392`), plus
/// `RootMotion.FinalIK.IKExecutionOrder` metadata.
pub const OFFSET_CHARACTER_IK_COMPONENTS: usize = 0x9A8;
pub const OFFSET_POSTURE_CORRECTER_PUPPET_MASTER: usize = 0x18;
pub const OFFSET_POSTURE_CORRECTER_ACTIVE: usize = 0x20;
pub const TYPE_IK_EXECUTION_ORDER: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "RootMotion.FinalIK",
    name: "IKExecutionOrder",
    typedef_index: 7711,
};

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
static METHOD_ANIMATOR_GET_BONE_HEAD_LOOK: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetBoneTransform\0",
    1,
    RVA_ANIMATOR_GET_BONE_TRANSFORM,
    "UnityEngine.Animator::GetBoneTransform",
);
static METHOD_ANIMATOR_GET_UPDATE_MODE: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"get_updateMode\0",
    0,
    RVA_ANIMATOR_GET_UPDATE_MODE,
    "UnityEngine.Animator::get_updateMode",
);
static METHOD_ANIMATOR_SET_UPDATE_MODE: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"set_updateMode\0",
    1,
    RVA_ANIMATOR_SET_UPDATE_MODE,
    "UnityEngine.Animator::set_updateMode",
);

/// Switch `clone_anim` to `AnimatorUpdateMode::Normal (0)` (`0x2ADAF40`) with strict aliasing
/// guard against `local_anim` so Unity evaluates the clone's `Animator` cleanly on every render
/// frame right before `LateUpdate` (`#376`).
///
/// # Safety
/// Unity main thread only.
pub(crate) unsafe fn set_clone_animator_normal_update_mode(
    clone_anim: *mut Il2CppObject,
    local_anim: *mut Il2CppObject,
) {
    unsafe {
        if !is_unity_object_alive(clone_anim) || (!local_anim.is_null() && clone_anim == local_anim)
        {
            return;
        }
        let mut mode: i32 = ANIMATOR_UPDATE_MODE_NORMAL;
        let _ = METHOD_ANIMATOR_SET_UPDATE_MODE.call1(clone_anim, &mut mode);
    }
}

/// Returns `true` iff `clone_anim` was ALREADY in `AnimatorUpdateMode::Normal (0)` on this frame.
/// If not, switches it to `Normal (0)` and returns `false` so `apply_clone_head_look_late_update`
/// skips additive bone multiplication for one frame and can NEVER stack `q_delta` (`#376`).
pub(crate) unsafe fn ensure_clone_animator_normal_update_mode(
    clone_anim: *mut Il2CppObject,
    local_anim: *mut Il2CppObject,
) -> bool {
    unsafe {
        if !is_unity_object_alive(clone_anim) || (!local_anim.is_null() && clone_anim == local_anim)
        {
            return false;
        }
        let cur_mode = METHOD_ANIMATOR_GET_UPDATE_MODE
            .call0(clone_anim)
            .ok()
            .and_then(|b| unbox_value::<i32>(b));
        if cur_mode == Some(ANIMATOR_UPDATE_MODE_NORMAL) {
            return true;
        }
        let mut mode: i32 = ANIMATOR_UPDATE_MODE_NORMAL;
        let _ = METHOD_ANIMATOR_SET_UPDATE_MODE.call1(clone_anim, &mut mode);
        false
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct LateHeadLookEntry {
    active: bool,
    body_rot: NetQuat,
    yaw_rad: f32,
    pitch_rad: f32,
    cached_animator: usize,
    neck_bone: usize,
    head_bone: usize,
}

static HEAD_LOOK_LATE_TARGETS: OnceLock<RwLock<HashMap<usize, LateHeadLookEntry>>> =
    OnceLock::new();

fn head_look_late_targets() -> &'static RwLock<HashMap<usize, LateHeadLookEntry>> {
    HEAD_LOOK_LATE_TARGETS.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Remove cached `LateUpdate` head-look target & bone pointers when a cloned avatar is destroyed.
pub(crate) fn forget_head_look_target(char_raw_ptr: usize) {
    if char_raw_ptr != 0 {
        head_look_late_targets()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&char_raw_ptr);
    }
}

/// Mark `clone_char`'s `LateUpdate` head-look inactive (e.g. ragdoll, unconscious, timed out).
pub(crate) fn deactivate_clone_head_look(clone_char: *mut Il2CppObject) {
    if clone_char.is_null() {
        return;
    }
    let mut map = head_look_late_targets()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(&(clone_char as usize)) {
        entry.active = false;
    }
}

/// Per-peer EMA-smoothed `(yaw_rad, pitch_rad)` head-look state stored in `RemoteAvatarRegistry`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RemoteHeadLookState {
    pub smoothed_dir: Option<NetVec3>,
    pub smoothed_yaw_rad: f32,
    pub smoothed_pitch_rad: f32,
    pub initialized: bool,
}

impl RemoteHeadLookState {
    /// Extract FOV-clamped local `(yaw_rad, pitch_rad)` from `raw_look_dir` relative to `body_rot`
    /// and advance the 11 Hz EMA smoother.
    pub fn step_yaw_pitch(
        &mut self,
        raw_look_dir: NetVec3,
        body_rot: NetQuat,
        dt_secs: f32,
    ) -> Option<(f32, f32)> {
        let (target_yaw, target_pitch) = extract_clamped_local_yaw_pitch(raw_look_dir, body_rot)?;
        if !self.initialized {
            self.smoothed_yaw_rad = target_yaw;
            self.smoothed_pitch_rad = target_pitch;
            self.initialized = true;
        } else {
            let dt = dt_secs.clamp(0.0, 0.25);
            let alpha = 1.0 - (-HEAD_LOOK_EMA_RATE_HZ * dt).exp();
            self.smoothed_yaw_rad += (target_yaw - self.smoothed_yaw_rad) * alpha;
            self.smoothed_pitch_rad += (target_pitch - self.smoothed_pitch_rad) * alpha;
        }
        Some((self.smoothed_yaw_rad, self.smoothed_pitch_rad))
    }

    /// Back-compat world-direction EMA step helper.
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

/// Hamilton quaternion product `a * b`.
#[inline]
pub fn quat_mul(a: NetQuat, b: NetQuat) -> NetQuat {
    NetQuat::new(
        a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
        a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
        a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
    )
    .normalized()
}

/// Unit quaternion representing a rotation of `angle_rad` around unit `axis` (Unity left-handed).
#[inline]
pub fn quat_from_axis_angle(axis: NetVec3, angle_rad: f32) -> NetQuat {
    let len_sq = axis.x * axis.x + axis.y * axis.y + axis.z * axis.z;
    if len_sq < 1e-8 || !angle_rad.is_finite() {
        return NetQuat::IDENTITY;
    }
    let inv = 1.0 / len_sq.sqrt();
    let half = angle_rad * 0.5;
    let s = half.sin();
    NetQuat::new(
        axis.x * inv * s,
        axis.y * inv * s,
        axis.z * inv * s,
        half.cos(),
    )
    .normalized()
}

/// Extract FOV-clamped local `(yaw_rad, pitch_rad)` from world `look_dir` relative to `body_rot`:
/// - `yaw_rad > 0`: looking to the character's right (`+X`), clamped to `±65°`.
/// - `pitch_rad > 0`: looking up (`+Y`), clamped to `±35°`.
pub fn extract_clamped_local_yaw_pitch(look_dir: NetVec3, body_rot: NetQuat) -> Option<(f32, f32)> {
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
    Some((yaw, pitch))
}

/// Compute world-frame additive delta quaternions `(q_neck_delta, q_head_delta)` for `BONE_NECK`
/// (35%) and `BONE_HEAD` (65% on top of `Neck` -> 100% total).
///
/// In Unity left-handed coordinates (`+X=right, +Y=up, +Z=forward`):
/// - `+yaw` around `world_up (0, 1, 0)` turns forward toward right (`+X`).
/// - `-pitch` around `body_right` tilts forward upward (`+Y`).
pub fn compute_neck_and_head_delta_quats(
    body_rot: NetQuat,
    yaw_rad: f32,
    pitch_rad: f32,
) -> (NetQuat, NetQuat) {
    let world_up = NetVec3::new(0.0, 1.0, 0.0);
    let body_right = rotate_vec_by_quat(body_rot.normalized(), NetVec3::new(1.0, 0.0, 0.0));

    let q_neck = quat_mul(
        quat_from_axis_angle(world_up, yaw_rad * HEAD_LOOK_NECK_SHARE),
        quat_from_axis_angle(body_right, -pitch_rad * HEAD_LOOK_NECK_SHARE),
    );
    let q_head = quat_mul(
        quat_from_axis_angle(world_up, yaw_rad * HEAD_LOOK_HEAD_SHARE),
        quat_from_axis_angle(body_right, -pitch_rad * HEAD_LOOK_HEAD_SHARE),
    );
    (q_neck, q_head)
}

/// Root-anchored eye height (meters) for `Proto.Util.Stance`.
#[inline]
pub fn head_look_eye_height_for_stance(stance: u8) -> f32 {
    match stance {
        1..=4 | 8 => EYE_HEIGHT_PRONE_M,
        5..=7 | 9 | 10 => EYE_HEIGHT_CROUCHING_M,
        _ => EYE_HEIGHT_STANDING_M,
    }
}

/// Clamp world-space `look_dir` to `±HEAD_LOOK_MAX_YAW_DEG` yaw and `±HEAD_LOOK_MAX_PITCH_DEG`
/// pitch relative to `body_rot`.
pub fn clamp_look_dir_to_body_fov(look_dir: NetVec3, body_rot: NetQuat) -> Option<NetVec3> {
    let (yaw, pitch) = extract_clamped_local_yaw_pitch(look_dir, body_rot)?;
    let cos_p = pitch.cos();
    let clamped_local = NetVec3::new(cos_p * yaw.sin(), pitch.sin(), cos_p * yaw.cos());
    let out = rotate_vec_by_quat(body_rot.normalized(), clamped_local);
    let len_sq = out.x * out.x + out.y * out.y + out.z * out.z;
    if len_sq > 1e-6 {
        let inv = 1.0 / len_sq.sqrt();
        Some(NetVec3::new(out.x * inv, out.y * inv, out.z * inv))
    } else {
        None
    }
}

/// Compute the world-space look target point `eye_origin + normalize(look_dir) * distance`.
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

/// Resolve a safe positive head angle limit (degrees) from `char_limit`, falling back to `fallback`.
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
    unsafe {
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
}

/// Disable all 3 competing head-look subsystems on `clone_char` (`EyeAndHeadAnimator`,
/// `LookTargetController`, and `LookAtIK`) with strict `!= local_*` aliasing guards so direct
/// `LateUpdate` `Neck`/`Head` bone rotation has 100% twitch-free authority (`#339` / `#345`).
///
/// # Safety
/// Must be called on the Unity main thread with live `clone_char` distinct from `local_char`.
pub(crate) unsafe fn configure_cloned_head_look(
    local_char: *mut Il2CppObject,
    clone_char: *mut Il2CppObject,
) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return;
        }

        write_value_field::<u8>(clone_char, OFFSET_CHARACTER_CAN_LOOK_IDLY, 0);
        write_value_field::<u8>(clone_char, OFFSET_CHARACTER_CAN_LOOK_AROUND, 0);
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

        for comp_off in [
            OFFSET_CHARACTER_LOOK_TARGET_CONTROLLER,
            OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR,
            OFFSET_CHARACTER_LOOK_AT_IK,
            OFFSET_CHARACTER_FULL_BODY_BIPED_IK,
            OFFSET_CHARACTER_GROUNDER,
            OFFSET_CHARACTER_AIM_IK_PRIMARY,
            OFFSET_CHARACTER_AIM_IK_SECONDARY,
        ] {
            let local_comp: *mut Il2CppObject = if is_unity_object_alive(local_char) {
                read_field(local_char, comp_off)
            } else {
                core::ptr::null_mut()
            };
            let clone_comp: *mut Il2CppObject = read_field(clone_char, comp_off);
            if is_unity_object_alive(clone_comp)
                && (local_comp.is_null() || clone_comp != local_comp)
            {
                if comp_off == OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR {
                    let _ = write_ref_field(
                        clone_comp,
                        OFFSET_EHA_ON_CANNOT_GET_TARGET_INTO_VIEW,
                        core::ptr::null_mut(),
                    );
                    let _ = write_ref_field(
                        clone_comp,
                        OFFSET_EHA_ON_TARGET_DESTROYED,
                        core::ptr::null_mut(),
                    );
                    write_value_field::<u8>(clone_comp, OFFSET_EHA_USE_HEAD_JITTER, 0);
                }
                let _ = Behaviour::set_enabled(clone_comp, false);
            }
        }
    }
}

/// Disable ALL remaining competing leg/body IK & posture scripts on `clone_char` / `clone_root_go`
/// (`IKComponents[] +0x9A8`, `IKExecutionOrder`, and `PostureCorrecter +0x848` with `active = 0`
/// + `enabled = false` while keeping the component alive so `UpdateAnimator` stays NRE-free, `#376`).
///
/// # Safety
/// Unity main thread only.
pub(crate) unsafe fn disable_competing_clone_ik_and_posture(
    local_char: *mut Il2CppObject,
    clone_root_go: *mut Il2CppObject,
    clone_char: *mut Il2CppObject,
) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return;
        }

        // 1. Configure `PostureCorrecter (+0x848)` for flicker-free footwear/restraint posture under
        //    `AnimatorUpdateMode::Normal (0)` (`#390` / `#392`): clear `puppetMaster (+0x18) = null`
        //    so `HavePuppetMaster()` is ALWAYS `false` (running `Apply` deterministically once per
        //    render frame in `LateUpdate`, never via 50 Hz `PuppetMaster` FixedUpdate), and keep
        //    `active (+0x20) = 1` + `enabled = true` while standing (`control_mode == 0`).
        let local_posture: *mut Il2CppObject = if is_unity_object_alive(local_char) {
            read_field(
                local_char,
                offsets::proto::character::instance::POSTURE_CORRECTER,
            )
        } else {
            core::ptr::null_mut()
        };
        let clone_posture: *mut Il2CppObject = read_field(
            clone_char,
            offsets::proto::character::instance::POSTURE_CORRECTER,
        );
        if is_unity_object_alive(clone_posture)
            && (local_posture.is_null() || clone_posture != local_posture)
        {
            let _ = write_ref_field(
                clone_posture,
                OFFSET_POSTURE_CORRECTER_PUPPET_MASTER,
                core::ptr::null_mut(),
            );
            write_value_field::<u8>(clone_posture, OFFSET_POSTURE_CORRECTER_ACTIVE, 1);
            let _ = Behaviour::set_enabled(clone_posture, true);
        }

        // 2. Disable every `IK` in `clone_char.IKComponents (+0x9A8)` not aliased with `local_char`.
        let mut local_iks: HashSet<usize> = HashSet::new();
        if is_unity_object_alive(local_char) {
            let arr_ptr: *mut Il2CppObject = read_field(local_char, OFFSET_CHARACTER_IK_COMPONENTS);
            if let Some(arr) = Il2CppArray::<*mut Il2CppObject>::from_raw(arr_ptr) {
                for &ik in arr.as_slice() {
                    if !ik.is_null() {
                        local_iks.insert(ik as usize);
                    }
                }
            }
        }
        let clone_iks_ptr: *mut Il2CppObject =
            read_field(clone_char, OFFSET_CHARACTER_IK_COMPONENTS);
        if let Some(arr) = Il2CppArray::<*mut Il2CppObject>::from_raw(clone_iks_ptr) {
            for &ik in arr.as_slice() {
                if is_unity_object_alive(ik) && !local_iks.contains(&(ik as usize)) {
                    let _ = Behaviour::set_enabled(ik, false);
                }
            }
        }

        // 3. Disable every `RootMotion.FinalIK.IKExecutionOrder` (`TypeDefIndex: 7711`) under
        //    `clone_root_go` (skipping any aliased with `local_char`'s hierarchy).
        if is_unity_object_alive(clone_root_go) {
            let mut local_orders: HashSet<usize> = HashSet::new();
            if is_unity_object_alive(local_char)
                && let Some(local_go) = Component::game_object(local_char)
            {
                for ord in
                    GameObject::get_components_in_children(local_go, TYPE_IK_EXECUTION_ORDER, true)
                {
                    if !ord.is_null() {
                        local_orders.insert(ord as usize);
                    }
                }
            }
            for ord in
                GameObject::get_components_in_children(clone_root_go, TYPE_IK_EXECUTION_ORDER, true)
            {
                if is_unity_object_alive(ord) && !local_orders.contains(&(ord as usize)) {
                    let _ = Behaviour::set_enabled(ord, false);
                }
            }
        }
    }
}

/// Update the EMA-smoothed target `(yaw, pitch)` for `clone_char` during `drive_dummy_pose`
/// (`Update`); actual bone rotations are applied strictly post-`Animator` inside
/// [`apply_clone_head_look_late_update`] (`#339` / `#345` / `#346`).
///
/// # Safety
/// Must be called on the Unity main thread with live `clone_char` distinct from `local_char`.
pub(crate) unsafe fn drive_clone_head_look(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    body_rot: NetQuat,
    look_dir: NetVec3,
    state: &mut RemoteHeadLookState,
    dt_secs: f32,
) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return;
        }

        let Some((yaw_rad, pitch_rad)) = state.step_yaw_pitch(look_dir, body_rot, dt_secs) else {
            deactivate_clone_head_look(clone_char);
            return;
        };

        let key = clone_char as usize;
        let mut map = head_look_late_targets()
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(key).or_default();
        entry.active = true;
        entry.body_rot = body_rot.normalized();
        entry.yaw_rad = yaw_rad;
        entry.pitch_rad = pitch_rad;
    }
}

/// Apply 35% `BONE_NECK (9)` + 65% `BONE_HEAD (10)` world-frame additive head rotation to a
/// standing, conscious remote clone strictly inside `Proto.Character::LateUpdate` (`0x73AF80`)
/// AFTER Unity's `Animator` has evaluated the frame's bones (`#339` / `#345` / `#346`).
///
/// # Safety
/// Must be called on the Unity main thread from `detour_character_late_update` for a protected
/// remote `clone_char`.
pub unsafe fn apply_clone_head_look_late_update(clone_char: *mut Il2CppObject) {
    unsafe {
        if !is_unity_object_alive(clone_char) {
            return;
        }
        let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
        if !local_char.is_null() && clone_char == local_char {
            return;
        }

        let key = clone_char as usize;
        let mut entry = {
            let map = head_look_late_targets()
                .read()
                .unwrap_or_else(|e| e.into_inner());
            let Some(&e) = map.get(&key) else {
                return;
            };
            e
        };
        if !entry.active || (entry.yaw_rad.abs() < 1e-4 && entry.pitch_rad.abs() < 1e-4) {
            return;
        }

        let clone_anim: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::character::instance::ANIMATOR);
        if !is_unity_object_alive(clone_anim) {
            return;
        }
        let local_anim: *mut Il2CppObject = if is_unity_object_alive(local_char) {
            read_field(local_char, offsets::proto::character::instance::ANIMATOR)
        } else {
            core::ptr::null_mut()
        };
        if !local_anim.is_null() && clone_anim == local_anim {
            return;
        }

        // Belt-and-suspenders anti-accumulation guard (`#376`): only multiply additive bone deltas
        // when `clone_anim` was ALREADY in `AnimatorUpdateMode::Normal (0)` on this frame so Unity's
        // Animator freshly evaluated Neck/Head right before `LateUpdate`.
        if !ensure_clone_animator_normal_update_mode(clone_anim, local_anim) {
            return;
        }

        let anim_addr = clone_anim as usize;
        if entry.cached_animator != anim_addr
            || !is_unity_object_alive(entry.neck_bone as *mut Il2CppObject)
            || !is_unity_object_alive(entry.head_bone as *mut Il2CppObject)
        {
            let mut neck_id = BONE_NECK;
            let mut head_id = BONE_HEAD;
            let neck = METHOD_ANIMATOR_GET_BONE_HEAD_LOOK
                .call1(clone_anim, &mut neck_id)
                .ok()
                .filter(|&t| is_unity_object_alive(t))
                .map_or(0, |t| t as usize);
            let head = METHOD_ANIMATOR_GET_BONE_HEAD_LOOK
                .call1(clone_anim, &mut head_id)
                .ok()
                .filter(|&t| is_unity_object_alive(t))
                .map_or(0, |t| t as usize);
            entry.cached_animator = anim_addr;
            entry.neck_bone = neck;
            entry.head_bone = head;
            if let Some(slot) = head_look_late_targets()
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&key)
            {
                slot.cached_animator = anim_addr;
                slot.neck_bone = neck;
                slot.head_bone = head;
            }
        }

        let (q_neck_delta, q_head_delta) =
            compute_neck_and_head_delta_quats(entry.body_rot, entry.yaw_rad, entry.pitch_rad);

        let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
        let neck_tf = entry.neck_bone as *mut Il2CppObject;
        if is_unity_object_alive(neck_tf)
            && let Some(cur_rot) = Transform::rotation(neck_tf).map(NetQuat::from)
        {
            let next_rot = quat_mul(q_neck_delta, cur_rot);
            let _ = Transform::set_rotation(neck_tf, next_rot.into());
        }
        let head_tf = entry.head_bone as *mut Il2CppObject;
        if is_unity_object_alive(head_tf)
            && let Some(cur_rot) = Transform::rotation(head_tf).map(NetQuat::from)
        {
            let next_rot = quat_mul(q_head_delta, cur_rot);
            let _ = Transform::set_rotation(head_tf, next_rot.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avatar::clone::is_stray_leash_handle_name;
    use crate::avatar::ragdoll_pose::resolve_ragdoll_hips_pos;
    use crate::avatar::reactions::format_remote_subtitle_for_peer;
    use crate::avatar::vitals::{
        RVA_CHARACTER_IS_HOPPING, RVA_CHARACTER_IS_SUBMISSIVE, RVA_CHARACTER_SET_HOP,
        RVA_CHARACTER_SET_SUB, RVA_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT,
        RVA_ITEM_UPDATE_BODY_OVERRIDE_REFERENCES,
    };

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn direct_bone_head_look_delta_signs_clamping_and_ema() {
        // Looking right (+X, +Z) -> positive yaw, rotates forward (+Z) toward right (+X).
        let (yaw_r, pitch_r) =
            extract_clamped_local_yaw_pitch(NetVec3::new(1.0, 0.0, 1.0), NetQuat::IDENTITY)
                .unwrap();
        assert!(approx(yaw_r, 45.0_f32.to_radians(), 1e-3));
        assert!(approx(pitch_r, 0.0, 1e-3));

        let (q_neck, q_head) = compute_neck_and_head_delta_quats(NetQuat::IDENTITY, yaw_r, pitch_r);
        let combined = quat_mul(q_head, q_neck);
        let fwd_right = rotate_vec_by_quat(combined, NetVec3::new(0.0, 0.0, 1.0));
        assert!(approx(fwd_right.x, 45.0_f32.to_radians().sin(), 1e-3));
        assert!(approx(fwd_right.z, 45.0_f32.to_radians().cos(), 1e-3));

        // Looking up (+Y, +Z) -> positive pitch, rotates forward (+Z) upward (+Y)!
        let (yaw_u, pitch_u) =
            extract_clamped_local_yaw_pitch(NetVec3::new(0.0, 0.5, 0.866_025_4), NetQuat::IDENTITY)
                .unwrap();
        assert!(approx(yaw_u, 0.0, 1e-3));
        assert!(approx(pitch_u, 30.0_f32.to_radians(), 1e-3));

        let (q_neck_u, q_head_u) =
            compute_neck_and_head_delta_quats(NetQuat::IDENTITY, yaw_u, pitch_u);
        let combined_u = quat_mul(q_head_u, q_neck_u);
        let fwd_up = rotate_vec_by_quat(combined_u, NetVec3::new(0.0, 0.0, 1.0));
        assert!(
            fwd_up.y > 0.45,
            "looking up must tilt head +Y, got {:?}",
            fwd_up
        );

        // Extreme behind-back & overhead targets clamp strictly to ±65° yaw / ±35° pitch.
        let (cy, cp) =
            extract_clamped_local_yaw_pitch(NetVec3::new(0.3, 0.99, -1.0), NetQuat::IDENTITY)
                .unwrap();
        assert!(cy.abs() <= HEAD_LOOK_MAX_YAW_DEG.to_radians() + 1e-4);
        assert!(cp.abs() <= HEAD_LOOK_MAX_PITCH_DEG.to_radians() + 1e-4);

        // EMA smoother converges without snapping instantaneously.
        let mut st = RemoteHeadLookState::default();
        let (y0, _) = st
            .step_yaw_pitch(NetVec3::new(0.0, 0.0, 1.0), NetQuat::IDENTITY, 0.016)
            .unwrap();
        let (y1, _) = st
            .step_yaw_pitch(NetVec3::new(1.0, 0.0, 1.0), NetQuat::IDENTITY, 0.016)
            .unwrap();
        assert!(approx(y0, 0.0, 1e-4));
        assert!(y1 > 0.0 && y1 < 45.0_f32.to_radians());
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn hop_sub_rvas_leash_handle_filter_carry_anchor_and_peer_subtitle_dedup() {
        assert_eq!(RVA_CHARACTER_IS_HOPPING, 0x738DE0);
        assert_eq!(RVA_CHARACTER_SET_HOP, 0x759590);
        assert_eq!(RVA_CHARACTER_IS_SUBMISSIVE, 0x73A540);
        assert_eq!(RVA_CHARACTER_SET_SUB, 0x75A690);
        assert_eq!(RVA_ITEM_UPDATE_BODY_OVERRIDE_REFERENCES, 0x7F5590);
        assert_eq!(RVA_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT, 0x7F5380);
        assert_eq!(RVA_ANIMATOR_GET_UPDATE_MODE, 0x2ADAB30);
        assert_eq!(RVA_ANIMATOR_SET_UPDATE_MODE, 0x2ADAF40);
        assert_eq!(ANIMATOR_UPDATE_MODE_NORMAL, 0);
        assert_eq!(OFFSET_CHARACTER_IK_COMPONENTS, 0x9A8);
        assert_eq!(OFFSET_POSTURE_CORRECTER_PUPPET_MASTER, 0x18);
        assert_eq!(OFFSET_POSTURE_CORRECTER_ACTIVE, 0x20);
        assert_eq!(TYPE_IK_EXECUTION_ORDER.typedef_index, 7711);
        assert_eq!(
            crate::avatar::puppet::OFFSET_PUPPET_MASTER_FIX_TARGET_TRANSFORMS,
            0x48
        );

        assert!(is_stray_leash_handle_name(
            "Leash handle [param:leashhandleleft]",
            ""
        ));
        assert!(is_stray_leash_handle_name("foo", "leash_handle"));
        assert!(!is_stray_leash_handle_name("Hair_Long", "hair_long"));

        // Zero-lag carry anchor locks hips directly onto live handle.
        let anchor = NetVec3::new(5.0, 1.4, -2.0);
        assert_eq!(
            resolve_ragdoll_hips_pos(
                NetVec3::new(1.0, 1.0, 1.0),
                Some(NetVec3::new(2.0, 1.0, 1.0)),
                0.25,
                Some(anchor)
            ),
            anchor
        );

        // `#352`: omit `[Name]` when speaker matches peer's own display name; keep if different.
        assert_eq!(
            format_remote_subtitle_for_peer("HostAuto", Some("hostauto"), "  I'm tough!  "),
            "I'm tough!"
        );
        assert_eq!(
            format_remote_subtitle_for_peer("Narrator", Some("HostAuto"), "A door clicks."),
            "[Narrator] A door clicks."
        );
        assert_eq!(
            format_remote_subtitle_for_peer("", Some("HostAuto"), "<color=#C6A8E8>* waves</color>"),
            "<color=#C6A8E8>* waves</color>"
        );
    }
}
