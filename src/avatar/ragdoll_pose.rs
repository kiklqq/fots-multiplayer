//! Full 16-bone (`Hips` + 15 child humanoid bones) ragdoll and individual limb-manipulation pose
//! sampling and remote clone playback.
//!
//! Safety invariants:
//! - Resolves & caches bone `Transform*`s via `UnityEngine.Animator::GetBoneTransform` (`0x2AD8BF0`,
//!   non-ICF) once per live `Animator`.
//! - Never switches `clone_char`'s `PuppetMaster` to `Active (0)`.
//! - Disables `clone_char.animator` (`Behaviour::set_enabled(false)`) while `control_mode != 0`
//!   (with strict `clone_anim != local_anim` aliasing guard) so `Animator` does not overwrite bone
//!   writes, and re-enables it immediately when `control_mode` returns to `0`.

use crate::avatar::puppet::read_character_ragdoll;
use crate::protocol::{
    NetQuat, NetVec3, PeerId, PlayerRagdollPoseData, RAGDOLL_CHILD_BONE_COUNT,
    pack_smallest_three_quat, unpack_smallest_three_quat,
};
use crate::suppress::{SuppressCategory, SuppressGuard};
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, MethodInfo, Quaternion};
use fots_modloader_sdk::generated::{offsets, types};
use fots_modloader_sdk::il2cpp::{CachedMethod, CachedRvaMethod, read_field};
use fots_modloader_sdk::unity::{Behaviour, Transform, is_unity_object_alive};

/// Verified non-ICF RVAs for humanoid bone lookup and local rotation read/write (`dump.cs`).
pub const RVA_ANIMATOR_GET_BONE_TRANSFORM: usize = 0x2AD8BF0;
pub const RVA_TRANSFORM_GET_LOCAL_ROTATION: usize = 0x2B34E70;
pub const RVA_TRANSFORM_SET_LOCAL_ROTATION: usize = 0x2B35710;

/// Verified `Proto.RagdollController.hip` (`UnityEngine.Transform`) field offset (`dump.cs` TypeDefIndex 2551).
pub const OFFSET_RAGDOLL_CONTROLLER_HIP: usize = 0x40;

/// Verified `Proto.Character` FinalIK component field offsets (`dump.cs`), disabled on remote
/// clones while `control_mode != 0` so FinalIK's `LateUpdate` never overwrites 17-bone ragdoll poses.
pub const OFFSET_CHARACTER_LOOK_AT_IK: usize = 0x858;
pub const OFFSET_CHARACTER_FULL_BODY_BIPED_IK: usize = 0x860;
pub const OFFSET_CHARACTER_GROUNDER: usize = 0x868;
pub const OFFSET_CHARACTER_AIM_IK_PRIMARY: usize = 0x968;
pub const OFFSET_CHARACTER_AIM_IK_SECONDARY: usize = 0x970;

const FINAL_IK_OFFSETS: [usize; 5] = [
    OFFSET_CHARACTER_LOOK_AT_IK,
    OFFSET_CHARACTER_FULL_BODY_BIPED_IK,
    OFFSET_CHARACTER_GROUNDER,
    OFFSET_CHARACTER_AIM_IK_PRIMARY,
    OFFSET_CHARACTER_AIM_IK_SECONDARY,
];

/// Verified `UnityEngine.HumanBodyBones` enum IDs (`dump.cs` TypeDefIndex 16370).
pub const BONE_HIPS: i32 = 0;
pub const BONE_LEFT_UPPER_LEG: i32 = 1;
pub const BONE_RIGHT_UPPER_LEG: i32 = 2;
pub const BONE_LEFT_LOWER_LEG: i32 = 3;
pub const BONE_RIGHT_LOWER_LEG: i32 = 4;
pub const BONE_LEFT_FOOT: i32 = 5;
pub const BONE_RIGHT_FOOT: i32 = 6;
pub const BONE_SPINE: i32 = 7;
pub const BONE_CHEST: i32 = 8;
pub const BONE_NECK: i32 = 9;
pub const BONE_HEAD: i32 = 10;
pub const BONE_LEFT_UPPER_ARM: i32 = 13;
pub const BONE_RIGHT_UPPER_ARM: i32 = 14;
pub const BONE_LEFT_LOWER_ARM: i32 = 15;
pub const BONE_RIGHT_LOWER_ARM: i32 = 16;
pub const BONE_LEFT_HAND: i32 = 17;
pub const BONE_RIGHT_HAND: i32 = 18;

/// Ordered 16 child humanoid bones replicated via smallest-three `localRotation` alongside
/// `Hips(0)` world position & rotation (`1 + 16 = 17` bones total).
pub const RAGDOLL_CHILD_BONES: [i32; RAGDOLL_CHILD_BONE_COUNT] = [
    BONE_SPINE,
    BONE_CHEST,
    BONE_NECK,
    BONE_HEAD,
    BONE_LEFT_UPPER_ARM,
    BONE_LEFT_LOWER_ARM,
    BONE_LEFT_HAND,
    BONE_RIGHT_UPPER_ARM,
    BONE_RIGHT_LOWER_ARM,
    BONE_RIGHT_HAND,
    BONE_LEFT_UPPER_LEG,
    BONE_LEFT_LOWER_LEG,
    BONE_LEFT_FOOT,
    BONE_RIGHT_UPPER_LEG,
    BONE_RIGHT_LOWER_LEG,
    BONE_RIGHT_FOOT,
];

/// Smoothing rate (Hz) used to slerp remote ragdoll bones smoothly between 25 Hz packets.
const RAGDOLL_BONE_SMOOTH_HZ: f32 = 28.0;

static METHOD_ANIMATOR_GET_BONE_TRANSFORM: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetBoneTransform\0",
    1,
    RVA_ANIMATOR_GET_BONE_TRANSFORM,
    "UnityEngine.Animator::GetBoneTransform",
);
static METHOD_TRANSFORM_SET_LOCAL_ROTATION: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::TRANSFORM,
    b"set_localRotation\0",
    1,
    RVA_TRANSFORM_SET_LOCAL_ROTATION,
    "UnityEngine.Transform::set_localRotation",
);
static METHOD_BEHAVIOUR_GET_ENABLED: CachedMethod = CachedMethod::new(
    types::unity_engine::BEHAVIOUR,
    b"get_enabled\0",
    0,
    "UnityEngine.Behaviour::get_enabled",
);

unsafe fn get_behaviour_enabled(behaviour: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(behaviour) {
            return false;
        }
        let Ok(boxed) = METHOD_BEHAVIOUR_GET_ENABLED.call0(behaviour) else {
            return false;
        };
        if boxed.is_null() {
            return false;
        }
        read_field::<u8>(boxed, core::mem::size_of::<Il2CppObject>()) != 0
    }
}

/// Disable `clone_char`'s FinalIK components while 17-bone ragdoll playback owns the skeleton
/// (saving each component's prior enabled flag and enforcing strict aliasing guards against
/// `local_char`), or restore them on return to animated `control_mode == 0`.
unsafe fn set_clone_final_ik_disabled_for_ragdoll(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    state: &mut RemoteRagdollPoseState,
    disable: bool,
) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return;
        }
        if disable {
            if state.ik_disabled_for_ragdoll {
                return;
            }
            for (i, &off) in FINAL_IK_OFFSETS.iter().enumerate() {
                let clone_ik: *mut Il2CppObject = read_field(clone_char, off);
                if !is_unity_object_alive(clone_ik) {
                    state.saved_ik_enabled[i] = false;
                    continue;
                }
                if is_unity_object_alive(local_char) {
                    let local_ik: *mut Il2CppObject = read_field(local_char, off);
                    if clone_ik == local_ik {
                        state.saved_ik_enabled[i] = false;
                        continue;
                    }
                }
                let was_enabled = get_behaviour_enabled(clone_ik);
                state.saved_ik_enabled[i] = was_enabled;
                if was_enabled {
                    let _ = Behaviour::set_enabled(clone_ik, false);
                }
            }
            state.ik_disabled_for_ragdoll = true;
        } else if state.ik_disabled_for_ragdoll {
            for (i, &off) in FINAL_IK_OFFSETS.iter().enumerate() {
                if !state.saved_ik_enabled[i] {
                    continue;
                }
                let clone_ik: *mut Il2CppObject = read_field(clone_char, off);
                if !is_unity_object_alive(clone_ik) {
                    continue;
                }
                if is_unity_object_alive(local_char) {
                    let local_ik: *mut Il2CppObject = read_field(local_char, off);
                    if clone_ik == local_ik {
                        continue;
                    }
                }
                let _ = Behaviour::set_enabled(clone_ik, true);
            }
            state.saved_ik_enabled = [false; 5];
            state.ik_disabled_for_ragdoll = false;
        }
    }
}

/// Read `UnityEngine.Transform::get_localRotation()` (`0x2B34E70`, MSVC by-value `Quaternion` ABI).
///
/// # Safety
/// Unity main thread only.
unsafe fn get_transform_local_rotation(transform: *mut Il2CppObject) -> Option<Quaternion> {
    unsafe {
        if !is_unity_object_alive(transform) {
            return None;
        }
        let api = Il2CppApi::get()?;
        type FnGetLocalRotation =
            unsafe extern "C" fn(*mut Il2CppObject, *const MethodInfo) -> Quaternion;
        let func: FnGetLocalRotation =
            core::mem::transmute(api.rva_ptr(RVA_TRANSFORM_GET_LOCAL_ROTATION));
        Some(func(transform, core::ptr::null()))
    }
}

/// Write `UnityEngine.Transform::set_localRotation(Quaternion)` (`0x2B35710`) via `il2cpp_runtime_invoke`.
///
/// # Safety
/// Unity main thread only.
unsafe fn set_transform_local_rotation(
    transform: *mut Il2CppObject,
    mut rot: Quaternion,
) -> Result<(), String> {
    unsafe {
        let _ = METHOD_TRANSFORM_SET_LOCAL_ROTATION.call1(transform, &mut rot)?;
        Ok(())
    }
}

/// Cached `Transform*` addresses (stored as `usize` for `Send + Sync` in `GlobalState`,
/// dereferenced strictly on the Unity main thread after `is_unity_object_alive`) for `Hips` + 16
/// child humanoid bones on a single `Animator`.
#[derive(Debug, Clone)]
pub struct HumanoidBoneCache {
    animator_ptr: usize,
    hips: usize,
    children: [usize; RAGDOLL_CHILD_BONE_COUNT],
}

impl Default for HumanoidBoneCache {
    fn default() -> Self {
        Self::new()
    }
}

impl HumanoidBoneCache {
    pub fn new() -> Self {
        Self {
            animator_ptr: 0,
            hips: 0,
            children: [0; RAGDOLL_CHILD_BONE_COUNT],
        }
    }

    pub fn clear(&mut self) {
        self.animator_ptr = 0;
        self.hips = 0;
        self.children = [0; RAGDOLL_CHILD_BONE_COUNT];
    }

    /// Resolve and cache all 17 bone `Transform*`s for `animator` if not already cached & alive.
    ///
    /// # Safety
    /// Must be called on the Unity main thread with a live `UnityEngine.Animator`.
    pub unsafe fn ensure_resolved(&mut self, animator: *mut Il2CppObject) -> bool {
        unsafe {
            if !is_unity_object_alive(animator) {
                self.clear();
                return false;
            }
            let anim_addr = animator as usize;
            if self.animator_ptr == anim_addr
                && is_unity_object_alive(self.hips as *mut Il2CppObject)
            {
                return true;
            }

            self.clear();
            let mut hips_id = BONE_HIPS;
            let hips = METHOD_ANIMATOR_GET_BONE_TRANSFORM
                .call1(animator, &mut hips_id)
                .ok()
                .filter(|&t| is_unity_object_alive(t))
                .unwrap_or(core::ptr::null_mut());
            if hips.is_null() {
                return false;
            }

            self.animator_ptr = anim_addr;
            self.hips = hips as usize;
            for (i, &bone_id) in RAGDOLL_CHILD_BONES.iter().enumerate() {
                let mut id = bone_id;
                self.children[i] = METHOD_ANIMATOR_GET_BONE_TRANSFORM
                    .call1(animator, &mut id)
                    .ok()
                    .filter(|&t| is_unity_object_alive(t))
                    .map_or(0, |t| t as usize);
            }
            true
        }
    }
}

/// Per-peer remote ragdoll pose smoothing & Animator-disable state stored in `RemoteAvatarRegistry`.
#[derive(Debug, Default)]
pub struct RemoteRagdollPoseState {
    pub bones: HumanoidBoneCache,
    pub target_pose: Option<PlayerRagdollPoseData>,
    pub current_hips_pos: Option<NetVec3>,
    pub current_hips_rot: Option<NetQuat>,
    pub current_child_rots: [NetQuat; RAGDOLL_CHILD_BONE_COUNT],
    pub child_rots_initialized: bool,
    pub animator_disabled_for_ragdoll: bool,
    pub ik_disabled_for_ragdoll: bool,
    pub saved_ik_enabled: [bool; 5],
    pub received_count: u32,
    /// Optional live world-space carry handle anchor (`#342`/`#346`): when `Some(anchor)`,
    /// locks `Hips` directly onto `anchor` with zero RTT lag while preserving all 16 live child
    /// ragdoll bone rotations.
    pub carry_anchor_override: Option<NetVec3>,
}

/// Resolve the target world `Hips` position for remote ragdoll playback: when actively carried
/// (`carry_anchor_override = Some(anchor)`), lock directly onto `anchor` (zero RTT lag);
/// otherwise EMA-smooth toward `incoming_hips_pos`.
#[inline]
pub fn resolve_ragdoll_hips_pos(
    incoming_hips_pos: NetVec3,
    current_hips_pos: Option<NetVec3>,
    alpha: f32,
    carry_anchor_override: Option<NetVec3>,
) -> NetVec3 {
    if let Some(anchor) = carry_anchor_override
        && anchor.x.is_finite()
        && anchor.y.is_finite()
        && anchor.z.is_finite()
    {
        return anchor;
    }
    match current_hips_pos {
        Some(cur) => NetVec3::new(
            cur.x + (incoming_hips_pos.x - cur.x) * alpha,
            cur.y + (incoming_hips_pos.y - cur.y) * alpha,
            cur.z + (incoming_hips_pos.z - cur.z) * alpha,
        ),
        None => incoming_hips_pos,
    }
}

impl RemoteRagdollPoseState {
    pub fn reset_pose_tracking(&mut self) {
        self.target_pose = None;
        self.current_hips_pos = None;
        self.current_hips_rot = None;
        self.child_rots_initialized = false;
    }
}

/// Shortest-path normalized spherical linear interpolation between unit quaternions `a` and `b`.
#[inline]
pub fn slerp_unit_quat(a: NetQuat, b: NetQuat, t: f32) -> NetQuat {
    let a = a.normalized();
    let mut b = b.normalized();
    let t = t.clamp(0.0, 1.0);
    let mut dot = a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w;
    if dot < 0.0 {
        dot = -dot;
        b = NetQuat::new(-b.x, -b.y, -b.z, -b.w);
    }
    if dot > 0.9995 {
        return NetQuat::new(
            a.x + (b.x - a.x) * t,
            a.y + (b.y - a.y) * t,
            a.z + (b.z - a.z) * t,
            a.w + (b.w - a.w) * t,
        )
        .normalized();
    }
    let theta_0 = dot.clamp(-1.0, 1.0).acos();
    let sin_0 = theta_0.sin();
    let theta = theta_0 * t;
    let s0 = (theta_0 - theta).sin() / sin_0;
    let s1 = theta.sin() / sin_0;
    NetQuat::new(
        a.x * s0 + b.x * s1,
        a.y * s0 + b.y * s1,
        a.z * s0 + b.z * s1,
        a.w * s0 + b.w * s1,
    )
    .normalized()
}

/// Sample the local character's 17 humanoid bones (`Hips` world pos+rot + 16 child bone
/// `localRotation`s packed with smallest-three) for `Packet::PlayerRagdollPose`.
///
/// Prefers `Transform::position(ragdollController.hip (+0x40))` for `hips_pos` when `rc` and
/// `rc.hip` are alive (falling back to `GetBoneTransform(Hips)`), guaranteeing exact physics
/// pelvis world height (`~floor_y + 0.95m` upright, never double-offset `+1.90m`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character` (ideally post-
/// `PuppetMaster::OnLateUpdate` while `control_mode != 0`).
pub unsafe fn sample_local_ragdoll_pose(
    local_char: *mut Il2CppObject,
    peer_id: PeerId,
    seq: u16,
) -> Option<PlayerRagdollPoseData> {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return None;
        }
        let animator: *mut Il2CppObject =
            read_field(local_char, offsets::proto::character::instance::ANIMATOR);
        if !is_unity_object_alive(animator) {
            return None;
        }

        let rc = read_character_ragdoll(local_char);
        let rc_hip_tf = if !rc.is_null() {
            let hip: *mut Il2CppObject = read_field(rc, OFFSET_RAGDOLL_CONTROLLER_HIP);
            if is_unity_object_alive(hip) {
                Some(hip)
            } else {
                None
            }
        } else {
            None
        };

        let mut hips_id = BONE_HIPS;
        let hips_tf = METHOD_ANIMATOR_GET_BONE_TRANSFORM
            .call1(animator, &mut hips_id)
            .ok()
            .filter(|&t| is_unity_object_alive(t))?;
        let hips_pos = NetVec3::from(
            rc_hip_tf
                .and_then(|t| Transform::position(t))
                .or_else(|| Transform::position(hips_tf))?,
        );
        let hips_rot = NetQuat::from(
            Transform::rotation(hips_tf)
                .or_else(|| rc_hip_tf.and_then(|t| Transform::rotation(t)))?,
        )
        .normalized();

        let mut bone_rots = [[0i16; 3]; RAGDOLL_CHILD_BONE_COUNT];
        for (i, &bone_id) in RAGDOLL_CHILD_BONES.iter().enumerate() {
            let mut id = bone_id;
            let q = METHOD_ANIMATOR_GET_BONE_TRANSFORM
                .call1(animator, &mut id)
                .ok()
                .and_then(|tf| get_transform_local_rotation(tf))
                .map(|r| NetQuat::from(r).normalized())
                .unwrap_or(NetQuat::IDENTITY);
            bone_rots[i] = pack_smallest_three_quat(q);
        }

        Some(PlayerRagdollPoseData {
            peer_id,
            seq,
            hips_pos,
            hips_rot,
            bone_rots,
        })
    }
}

/// Apply the latest replicated 16-bone ragdoll pose onto `clone_char` while `control_mode != 0`,
/// disabling `clone_char.animator` so `Animator` does not overwrite the bone transforms, and
/// re-enabling `clone_char.animator` immediately when `control_mode == 0`.
///
/// Returns `true` if ragdoll bone playback took ownership of `clone_char`'s skeleton this frame
/// (so callers should skip `Character::UpdateAnimator`).
///
/// # Safety
/// Must be called on the Unity main thread with live `clone_char` distinct from `local_char`.
pub(crate) unsafe fn step_remote_ragdoll_pose(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    local_anim: *mut Il2CppObject,
    control_mode: u8,
    state: &mut RemoteRagdollPoseState,
    dt_secs: f32,
) -> bool {
    unsafe {
        if !is_unity_object_alive(clone_char) {
            return false;
        }
        let clone_anim: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::character::instance::ANIMATOR);
        if !is_unity_object_alive(clone_anim) || (!local_anim.is_null() && clone_anim == local_anim)
        {
            return false;
        }

        if control_mode == 0 {
            if state.animator_disabled_for_ragdoll {
                let _ = Behaviour::set_enabled(clone_anim, true);
                state.animator_disabled_for_ragdoll = false;
            }
            set_clone_final_ik_disabled_for_ragdoll(clone_char, local_char, state, false);
            state.reset_pose_tracking();
            return false;
        }

        let Some(target) = state.target_pose else {
            return false;
        };

        if !state.bones.ensure_resolved(clone_anim) {
            return false;
        }

        if !state.animator_disabled_for_ragdoll {
            let _ = Behaviour::set_enabled(clone_anim, false);
            state.animator_disabled_for_ragdoll = true;
        }
        set_clone_final_ik_disabled_for_ragdoll(clone_char, local_char, state, true);

        let dt = dt_secs.clamp(0.0, 0.25);
        let alpha = 1.0 - (-RAGDOLL_BONE_SMOOTH_HZ * dt).exp();

        let next_hips_pos = resolve_ragdoll_hips_pos(
            target.hips_pos,
            state.current_hips_pos,
            alpha,
            state.carry_anchor_override,
        );
        let next_hips_rot = match state.current_hips_rot {
            Some(cur) => slerp_unit_quat(cur, target.hips_rot, alpha),
            None => target.hips_rot.normalized(),
        };
        state.current_hips_pos = Some(next_hips_pos);
        state.current_hips_rot = Some(next_hips_rot);

        let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
        let hips_tf = state.bones.hips as *mut Il2CppObject;
        if is_unity_object_alive(hips_tf) {
            let _ = Transform::set_position(hips_tf, next_hips_pos.into());
            let _ = Transform::set_rotation(hips_tf, next_hips_rot.into());
        }

        for i in 0..RAGDOLL_CHILD_BONE_COUNT {
            let target_q = unpack_smallest_three_quat(target.bone_rots[i]);
            let next_q = if state.child_rots_initialized {
                slerp_unit_quat(state.current_child_rots[i], target_q, alpha)
            } else {
                target_q
            };
            state.current_child_rots[i] = next_q;
            let bone_tf = state.bones.children[i] as *mut Il2CppObject;
            if is_unity_object_alive(bone_tf) {
                let _ = set_transform_local_rotation(bone_tf, next_q.into());
            }
        }
        state.child_rots_initialized = true;
        true
    }
}
