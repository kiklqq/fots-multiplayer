//! Pose math, exponential animator smoothing, 1.5s packet-loss idle fallback, PuppetMaster
//! Kinematic/Ragdoll switching, and per-frame dummy avatar pose driving.

use crate::avatar::action_anim::{RemoteActionAnimPlayer, RVA_ANIMATOR_GET_LAYER_INDEX};
use crate::avatar::carry::has_active_carrier_attachment;
use crate::avatar::clone::{
    ensure_cloned_speed_multipliers, get_game_object_transform, set_transform_local_position,
    OFFSET_CHARACTER_BASE_ANIMATOR_LAYER_INDEX, OFFSET_CHARACTER_CACHED_STANDING_SPEED_MULTIPLIERS,
    OFFSET_CHARACTER_CLICKABLES, OFFSET_CHARACTER_RAGDOLL_ANIMATOR_LAYER_INDEX,
};
use crate::avatar::clone_traits::reset_cloned_model_traits_to_rested;
use crate::avatar::expressions::{RemoteExpressionPlayer, RVA_ANIMATOR_SET_LAYER_WEIGHT};
use crate::avatar::head_look::{
    deactivate_clone_head_look, drive_clone_head_look, ensure_clone_animator_normal_update_mode,
    set_clone_animator_normal_update_mode, RemoteHeadLookState, OFFSET_POSTURE_CORRECTER_ACTIVE,
};
use crate::avatar::puppet::{
    call_puppet_master_teleport, deactivate_unsafe_puppet_master_go,
    is_puppet_master_live_and_safe, puppet_master_mode_for_control_mode,
    read_character_puppet_master, read_character_ragdoll, set_clone_capsule_enabled,
    OFFSET_PUPPET_MASTER_FIX_TARGET_TRANSFORMS, OFFSET_PUPPET_MASTER_MODE,
};
use crate::avatar::ragdoll_pose::{step_remote_ragdoll_pose, RemoteRagdollPoseState};
use crate::avatar::reactions::{play_remote_vocal_on_clone, PendingVocalQueue};
use crate::avatar::sit_pose::{drive_clone_sit_pose, RemoteSitPoseState};
use crate::avatar::vitals::{
    apply_vitals_to_clone_model, clone_has_active_arms_override, tick_remote_vitals_timers,
    RemoteVitalsState,
};
use crate::game_sync::{
    METHOD_ANIMATOR_SET_FLOAT_ID, METHOD_CHARACTER_SET_ACTIVE, METHOD_CHARACTER_TELEPORT,
    METHOD_CHARACTER_UPDATE_ANIMATOR,
};
use crate::interpolation::InterpolatedPose;
use crate::plugin::log_warn_host;
use crate::protocol::{character_status, NetQuat, NetVec3};
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::cell::Cell;
use core::f32::consts::PI;
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, Quaternion, Vector3};
use fots_modloader_sdk::generated::{offsets, types};
use fots_modloader_sdk::il2cpp::{
    read_field, resolve_class, write_value_field, CachedMethod, CachedRvaMethod, Il2CppArray,
    Il2CppList,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    create_il2cpp_string, is_unity_object_alive, read_local_character, Behaviour, Component,
    Transform,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};

/// Normalization speed (m/s) mapping world horizontal velocity to `Character` animator `[0..1]`.
const MAX_ANIM_RUN_SPEED_MPS: f32 = 3.5;

/// Normalization angular rate (rad/s) mapping yaw velocity to `Character.turnAmount` `[-1..1]`.
const MAX_ANIM_TURN_RATE_RAD_S: f32 = 3.0;

/// Exponential smoothing rate (Hz) applied to replicated animator parameters per frame.
pub const ANIM_EMA_RATE_HZ: f32 = 14.0;

/// Packet-loss timeout (seconds) after which remote animator inputs smoothly decay to idle.
pub const PACKET_LOSS_IDLE_TIMEOUT_SECS: f64 = 1.5;

/// Distance threshold (meters) triggering `PuppetMaster::Teleport` muscle snap.
pub const PUPPET_TELEPORT_SNAP_DIST_M: f32 = 2.5;

/// Stance-based chest anchor heights (meters above `clone_char`'s root `Transform`) for the
/// zero-jitter hover/ActionWheel `BoxCollider` (`clickables[0]`), matching `Util.Stance`.
pub const CLICKABLE_CHEST_Y_STANDING: f32 = 1.12;
pub const CLICKABLE_CHEST_Y_CROUCHING: f32 = 0.78;
pub const CLICKABLE_CHEST_Y_PRONE: f32 = 0.38;
/// Exponential smoothing rate (Hz) for `clickables[0]` stance-height and ragdoll world tracking.
pub const CLICKABLE_SMOOTH_RATE_HZ: f32 = 10.0;
/// Minimum world-space movement (meters) required to move `clickables[0]` during ragdoll so
/// tiny physics micro-vibrations never shake the hover UI prompt.
pub const CLICKABLE_RAGDOLL_DEADBAND_M: f32 = 0.015;
/// Vertical offset (meters) above ragdoll hips for `clickables[0]` world anchor.
pub const CLICKABLE_RAGDOLL_HIPS_Y_OFFSET: f32 = 0.10;

/// Map `Proto.Util.Stance` enum value to a rock-solid chest anchor height (meters).
#[inline]
pub fn clickable_target_chest_y(stance: u8) -> f32 {
    match stance {
        // LayingOnBack(1)..=LayingOnRight(4), LayingOnBellySupported(8)
        1..=4 | 8 => CLICKABLE_CHEST_Y_PRONE,
        // Sitting(5)..=SittingBackSupported(7), Kneeling(9), Crouching(10)
        5..=7 | 9 | 10 => CLICKABLE_CHEST_Y_CROUCHING,
        // Standing(11), Jumping/Falling/Flying(12..=15), None(0)
        _ => CLICKABLE_CHEST_Y_STANDING,
    }
}

/// Per-peer EMA-smoothed, deadband-filtered anchor state for `clone_char.clickables[0]` (`#268`).
#[derive(Debug, Clone, Copy)]
pub struct ClickableAnchorState {
    pub smooth_chest_y: f32,
    pub smooth_ragdoll_world: Option<NetVec3>,
}

impl Default for ClickableAnchorState {
    fn default() -> Self {
        Self {
            smooth_chest_y: CLICKABLE_CHEST_Y_STANDING,
            smooth_ragdoll_world: None,
        }
    }
}

impl ClickableAnchorState {
    /// Advance EMA-smoothed local chest height for standing/animated mode (`control_mode == 0`).
    pub fn step_standing_y(&mut self, stance: u8, dt_secs: f32) -> f32 {
        self.smooth_ragdoll_world = None;
        let target_y = clickable_target_chest_y(stance);
        let dt = dt_secs.clamp(0.0, 0.25);
        let alpha = 1.0 - (-CLICKABLE_SMOOTH_RATE_HZ * dt).exp();
        self.smooth_chest_y = ema_step(self.smooth_chest_y, target_y, alpha);
        self.smooth_chest_y
    }

    /// Advance deadband-filtered, EMA-smoothed world anchor for ragdoll mode (`control_mode != 0`).
    pub fn step_ragdoll_world(&mut self, hips_pos: NetVec3, dt_secs: f32) -> NetVec3 {
        let target = NetVec3::new(
            hips_pos.x,
            hips_pos.y + CLICKABLE_RAGDOLL_HIPS_Y_OFFSET,
            hips_pos.z,
        );
        let Some(cur) = self.smooth_ragdoll_world else {
            self.smooth_ragdoll_world = Some(target);
            return target;
        };
        let dx = target.x - cur.x;
        let dy = target.y - cur.y;
        let dz = target.z - cur.z;
        let dist_sq = dx * dx + dy * dy + dz * dz;
        if dist_sq < CLICKABLE_RAGDOLL_DEADBAND_M * CLICKABLE_RAGDOLL_DEADBAND_M {
            return cur;
        }
        let dt = dt_secs.clamp(0.0, 0.25);
        let alpha = 1.0 - (-CLICKABLE_SMOOTH_RATE_HZ * dt).exp();
        let next = NetVec3::new(cur.x + dx * alpha, cur.y + dy * alpha, cur.z + dz * alpha);
        self.smooth_ragdoll_world = Some(next);
        next
    }
}

/// Keep `clone_char.clickables[0]` rock-solid & EMA-smoothed (`#268`) with `Quaternion::IDENTITY`
/// world rotation so `HostAuto / X Interact / A Push` never shakes from breathing or bone sway.
unsafe fn drive_clone_clickable_anchor(
    clone_char: *mut Il2CppObject,
    local_tf: *mut Il2CppObject,
    effective_pos: NetVec3,
    pose: &InterpolatedPose,
    ragdoll_hips_pos: Option<NetVec3>,
    anchor: &mut ClickableAnchorState,
    dt_secs: f32,
) {
    let list_ptr: *mut Il2CppObject = read_field(clone_char, OFFSET_CHARACTER_CLICKABLES);
    let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) else {
        return;
    };
    let Some(&go) = list.as_slice().first() else {
        return;
    };
    let Some(click_tf) = get_game_object_transform(go) else {
        return;
    };
    if !local_tf.is_null() && click_tf == local_tf {
        return;
    }

    let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
    if pose.control_mode == 0 {
        let y = anchor.step_standing_y(pose.stance, dt_secs);
        set_transform_local_position(click_tf, Vector3 { x: 0.0, y, z: 0.0 });
        let _ = Transform::set_rotation(click_tf, NetQuat::IDENTITY.into());
    } else {
        let hips = ragdoll_hips_pos.unwrap_or_else(|| {
            NetVec3::new(effective_pos.x, effective_pos.y + 0.35, effective_pos.z)
        });
        let world_pos = anchor.step_ragdoll_world(hips, dt_secs);
        let _ = Transform::set_position(click_tf, world_pos.into());
        let _ = Transform::set_rotation(click_tf, NetQuat::IDENTITY.into());
    }
}

/// Verified `Proto.Character` standing-mode individual arm control offsets (`dump.cs`).
pub const OFFSET_CHARACTER_ARMS_ALTERNATE: usize = 0x690;
pub const OFFSET_CHARACTER_ARMS_HORIZONTAL: usize = 0x694;
pub const OFFSET_CHARACTER_ARMS_VERTICAL: usize = 0x698;
pub const OFFSET_CHARACTER_GUARD_HEIGHT: usize = 0xD7C;

/// Verified `Proto.RagdollController` standing-arms offsets (`dump.cs` TypeDefIndex 2551).
pub const OFFSET_RAGDOLL_CONTROLLER_BODY_OVERRIDE_INDEXES: usize = 0x4A0;
pub const OFFSET_RAGDOLL_CONTROLLER_IS_USING_ARMS: usize = 0x5A5;

/// `Proto.BodyOverrideZone::Arms` index (`dump.cs` TypeDefIndex 1752).
pub const BODY_OVERRIDE_ZONE_ARMS: usize = 3;

/// Verified non-ICF RVA for `UnityEngine.Animator::GetLayerWeight(int)` (`dump.cs`).
pub const RVA_ANIMATOR_GET_LAYER_WEIGHT: usize = 0x2AD9300;

static METHOD_ANIMATOR_GET_LAYER_INDEX_POSE: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetLayerIndex\0",
    1,
    RVA_ANIMATOR_GET_LAYER_INDEX,
    "UnityEngine.Animator::GetLayerIndex",
);
static METHOD_ANIMATOR_GET_LAYER_WEIGHT: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetLayerWeight\0",
    1,
    RVA_ANIMATOR_GET_LAYER_WEIGHT,
    "UnityEngine.Animator::GetLayerWeight",
);
static METHOD_ANIMATOR_SET_LAYER_WEIGHT_POSE: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetLayerWeight\0",
    2,
    RVA_ANIMATOR_SET_LAYER_WEIGHT,
    "UnityEngine.Animator::SetLayerWeight",
);
static METHOD_BEHAVIOUR_GET_ENABLED_POSE: CachedMethod = CachedMethod::new(
    types::unity_engine::BEHAVIOUR,
    b"get_enabled\0",
    0,
    "UnityEngine.Behaviour::get_enabled",
);

/// Per-clone `UpdateAnimator` failure/skip diagnostic state (`0 = ok`, `1 = err`, `2 = skipped`)
/// so unexpected animation failures log immediately once without per-frame spam (`#367`/`#368`).
static UPDATE_ANIMATOR_DIAG_STATE: OnceLock<Mutex<HashMap<usize, u8>>> = OnceLock::new();

fn update_animator_diag_map() -> &'static Mutex<HashMap<usize, u8>> {
    UPDATE_ANIMATOR_DIAG_STATE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn forget_update_animator_diag_ptr(char_raw_ptr: usize) {
    if char_raw_ptr != 0 {
        update_animator_diag_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&char_raw_ptr);
    }
}

fn transition_update_animator_diag(char_raw_ptr: usize, next_state: u8) -> bool {
    let mut guard = update_animator_diag_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = guard.insert(char_raw_ptr, next_state).unwrap_or(0);
    prev != next_state
}

unsafe fn is_behaviour_enabled_pose(behaviour: *mut Il2CppObject) -> bool {
    if !is_unity_object_alive(behaviour) {
        return false;
    }
    let Ok(boxed) = METHOD_BEHAVIOUR_GET_ENABLED_POSE.call0(behaviour) else {
        return false;
    };
    !boxed.is_null() && read_field::<u8>(boxed, core::mem::size_of::<Il2CppObject>()) != 0
}

unsafe fn read_animator_layer_weight_safe(animator: *mut Il2CppObject, mut idx: i32) -> f32 {
    if !is_unity_object_alive(animator) || idx < 0 {
        return -1.0;
    }
    METHOD_ANIMATOR_GET_LAYER_WEIGHT
        .call1(animator, &mut idx)
        .ok()
        .filter(|p| !p.is_null())
        .map(|boxed| read_field::<f32>(boxed, core::mem::size_of::<Il2CppObject>()))
        .filter(|w| w.is_finite())
        .unwrap_or(-1.0)
}

/// Assert `clone_char`'s Animator is enabled with vanilla `Animated (0)` layer weights
/// (`baseAnimatorLayerIndex = 1.0`, `ragdollAnimatorLayerIndex = 0.0`, `#367`/`#368`) after
/// `SetDefaultAOC()` or returning from ragdoll (`control_mode != 0 -> 0`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char` distinct from `local_char`.
pub(crate) unsafe fn assert_clone_animated_base_layers(
    clone_char: *mut Il2CppObject,
    local_anim: *mut Il2CppObject,
) {
    if !is_unity_object_alive(clone_char) {
        return;
    }
    let animator: *mut Il2CppObject =
        read_field(clone_char, offsets::proto::character::instance::ANIMATOR);
    if !is_unity_object_alive(animator) || (!local_anim.is_null() && animator == local_anim) {
        return;
    }
    let _ = Behaviour::set_enabled(animator, true);
    set_clone_animator_normal_update_mode(animator, local_anim);
    let mut base_idx: i32 = read_field(clone_char, OFFSET_CHARACTER_BASE_ANIMATOR_LAYER_INDEX);
    if base_idx >= 0 {
        let mut one: f32 = 1.0;
        let _ = METHOD_ANIMATOR_SET_LAYER_WEIGHT_POSE.call2(animator, &mut base_idx, &mut one);
    }
    let mut ragdoll_idx: i32 =
        read_field(clone_char, OFFSET_CHARACTER_RAGDOLL_ANIMATOR_LAYER_INDEX);
    if ragdoll_idx >= 0 {
        let mut zero: f32 = 0.0;
        let _ = METHOD_ANIMATOR_SET_LAYER_WEIGHT_POSE.call2(animator, &mut ragdoll_idx, &mut zero);
    }
}

/// Small fixed-size cache mapping `Animator*` -> `"OverrideArms"` layer index so `GetLayerIndex`
/// is resolved at most once per live local or cloned `Animator`.
static OVERRIDE_ARMS_LAYER_CACHE: Mutex<[(usize, i32); 8]> = Mutex::new([(0, -1); 8]);

unsafe fn read_body_override_arms_index_from_char(character: *mut Il2CppObject) -> i32 {
    let rc = read_character_ragdoll(character);
    if rc.is_null() {
        return -1;
    }
    let arr_ptr: *mut Il2CppObject =
        read_field(rc, OFFSET_RAGDOLL_CONTROLLER_BODY_OVERRIDE_INDEXES);
    let Some(arr) = Il2CppArray::<i32>::from_raw(arr_ptr) else {
        return -1;
    };
    arr.as_slice()
        .get(BODY_OVERRIDE_ZONE_ARMS)
        .copied()
        .filter(|&idx| idx >= 0)
        .unwrap_or(-1)
}

unsafe fn cached_override_arms_layer_index(
    character: *mut Il2CppObject,
    animator: *mut Il2CppObject,
) -> i32 {
    if !is_unity_object_alive(animator) {
        return -1;
    }
    let key = animator as usize;
    {
        let cache = OVERRIDE_ARMS_LAYER_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for &(ptr, idx) in cache.iter() {
            if ptr == key {
                return idx;
            }
        }
    }

    // 1. Primary source of truth: `RagdollController.bodyOverrideIndexes (+0x4A0)[3]`
    //    (`BodyOverrideZone::Arms`), falling back to `localChar`'s `bodyOverrideIndexes[3]`
    //    because cloned remote avatars share the exact same `AnimatorController` layer table.
    let mut idx = read_body_override_arms_index_from_char(character);
    if idx < 0 {
        if let Some(local_char) = read_local_character() {
            idx = read_body_override_arms_index_from_char(local_char);
        }
    }

    // 2. Fallback: probe Animator::GetLayerIndex for known arms-override layer names.
    if idx < 0 {
        for candidate in ["BodyOverrideArms", "OverrideArms", "ArmsOverride", "Arms"] {
            if let Ok(name_str) = create_il2cpp_string(candidate) {
                if let Ok(boxed) = METHOD_ANIMATOR_GET_LAYER_INDEX_POSE
                    .invoke_instance(animator, &mut il2cpp_args![name_str])
                {
                    if !boxed.is_null() {
                        let found = read_field::<i32>(boxed, core::mem::size_of::<Il2CppObject>());
                        if found >= 0 {
                            idx = found;
                            break;
                        }
                    }
                }
            }
        }
    }

    if idx >= 0 {
        let mut cache = OVERRIDE_ARMS_LAYER_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let slot = cache.iter().position(|&(p, _)| p == 0).unwrap_or(0);
        cache[slot] = (key, idx);
    }
    idx
}

/// Read the current Arms-override Animator layer weight (`[0.0..=1.0]`) for any live
/// `Proto.Character` (local or remote clone), resolving the layer index via
/// `RagdollController.bodyOverrideIndexes (+0x4A0)[3]` and falling back to
/// `RagdollController.isUsingArms (+0x5A5)`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn read_character_override_arms_weight(character: *mut Il2CppObject) -> f32 {
    if !is_unity_object_alive(character) {
        return 0.0;
    }
    let animator: *mut Il2CppObject =
        read_field(character, offsets::proto::character::instance::ANIMATOR);
    let mut layer_idx = cached_override_arms_layer_index(character, animator);
    if layer_idx >= 0 {
        if let Ok(boxed) = METHOD_ANIMATOR_GET_LAYER_WEIGHT.call1(animator, &mut layer_idx) {
            if !boxed.is_null() {
                let w = read_field::<f32>(boxed, core::mem::size_of::<Il2CppObject>());
                if w.is_finite() {
                    return w.clamp(0.0, 1.0);
                }
            }
        }
    }
    let rc = read_character_ragdoll(character);
    if !rc.is_null() {
        let using_arms: u8 = read_field(rc, OFFSET_RAGDOLL_CONTROLLER_IS_USING_ARMS);
        if using_arms != 0 {
            return 1.0;
        }
    }
    0.0
}

/// Defensive ragdoll Y-height sanitizer: when a remote peer enters ragdoll (`control_mode != 0`),
/// Unity's `RagdollController::PositionAndRotateAnimatedSkeleton` moves `Character.transform` up
/// to hip height (`~+0.95m`). If an ungrounded hip-origin spike (`dy > 0.65m` with near-zero
/// upward velocity `vel_y < 1.5`) arrives on a non-teleport ragdoll frame, keep `y` at the last
/// animated floor height so the clone never floats into the ceiling.
#[inline]
pub fn sanitize_ragdoll_clone_pos(
    pose_pos: NetVec3,
    vel_y: f32,
    last_animated_y: Option<f32>,
    control_mode: u8,
    force_teleport: bool,
) -> NetVec3 {
    if control_mode != 0 && !force_teleport {
        if let Some(floor_y) = last_animated_y {
            let dy = pose_pos.y - floor_y;
            if dy > 0.65 && vel_y < 1.5 {
                return NetVec3::new(pose_pos.x, floor_y, pose_pos.z);
            }
        }
    }
    pose_pos
}

static CACHED_HASH_VERTICAL_VELOCITY: AtomicI32 = AtomicI32::new(0);

thread_local! {
    static DRIVING_REMOTE_ANIMATOR: Cell<u32> = const { Cell::new(0) };
}

/// Returns `true` while [`drive_dummy_pose`] is intentionally invoking `Character::UpdateAnimator`
/// on a protected remote avatar (allowing our `UpdateAnimator` hook to pass it through while
/// blocking conflicting game `FixedUpdate`/`Update` calls).
#[inline]
pub fn is_driving_remote_animator() -> bool {
    DRIVING_REMOTE_ANIMATOR.with(|c| c.get() > 0)
}

/// RAII scope guard marking the current thread as driving a remote avatar's `UpdateAnimator`.
pub struct DrivingRemoteAnimatorGuard {
    _private: (),
}

impl DrivingRemoteAnimatorGuard {
    pub fn enter() -> Self {
        DRIVING_REMOTE_ANIMATOR.with(|c| c.set(c.get().saturating_add(1)));
        Self { _private: () }
    }
}

impl Drop for DrivingRemoteAnimatorGuard {
    fn drop(&mut self) {
        DRIVING_REMOTE_ANIMATOR.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

/// Invoke `Proto.Character::Teleport(pos, rot, true, true)` (`0x75ED10`) via `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn call_character_teleport(
    character: *mut Il2CppObject,
    pos: NetVec3,
    rot: NetQuat,
) -> Result<(), String> {
    if !is_unity_object_alive(character) {
        return Err("call_character_teleport called on null/destroyed character".to_string());
    }
    let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
    let mut pos_v: Vector3 = pos.into();
    let mut rot_q: Quaternion = rot.normalized().into();
    let mut arg2: u8 = 1;
    let mut arg3: u8 = 1;
    let _ = METHOD_CHARACTER_TELEPORT.invoke_instance(
        character,
        &mut il2cpp_args![&mut pos_v, &mut rot_q, &mut arg2, &mut arg3],
    )?;
    Ok(())
}

/// Invoke `Proto.Character::SetActive(val)` (`0x756340`) via `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn call_character_set_active(
    character: *mut Il2CppObject,
    active: bool,
) -> Result<(), String> {
    if !is_unity_object_alive(character) {
        return Err("call_character_set_active called on null/destroyed character".to_string());
    }
    let mut val: u8 = u8::from(active);
    let _ = METHOD_CHARACTER_SET_ACTIVE.invoke_instance(character, &mut il2cpp_args![&mut val])?;
    Ok(())
}

/// Local-space animator inputs derived from a remote peer's world velocity and orientation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalAnimatorInput {
    pub character_input: NetVec3,
    pub horizontal_magnitude: f32,
    pub turn_amount: f32,
    pub yaw_radians: f32,
}

/// Per-frame EMA-smoothed animator state written into a remote dummy `Proto.Character`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmoothedAnimatorState {
    pub anim_input: NetVec3,
    pub horiz_mag: f32,
    pub vel_y: f32,
    pub turn_amount: f32,
    pub is_grounded: bool,
    pub was_moving: bool,
    pub timed_out: bool,
}

/// Exponential moving average (EMA) smoother with 1.5s packet-loss idle fallback for a remote peer.
#[derive(Debug, Clone, Copy, Default)]
pub struct RemoteAnimatorSmoother {
    anim_input: NetVec3,
    horiz_mag: f32,
    vel_y: f32,
    turn_amount: f32,
    initialized: bool,
}

impl RemoteAnimatorSmoother {
    pub const fn new() -> Self {
        Self {
            anim_input: NetVec3::ZERO,
            horiz_mag: 0.0,
            vel_y: 0.0,
            turn_amount: 0.0,
            initialized: false,
        }
    }

    /// Advance the EMA filter by `dt_secs` toward the latest replicated targets, decaying smoothly
    /// to idle (`0.0`, `is_grounded = true`) if `secs_since_last_packet > 1.5`.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        target_input: NetVec3,
        target_mag: f32,
        target_vel_y: f32,
        target_turn: f32,
        target_grounded: bool,
        secs_since_last_packet: f64,
        dt_secs: f32,
    ) -> SmoothedAnimatorState {
        let timed_out = secs_since_last_packet > PACKET_LOSS_IDLE_TIMEOUT_SECS;
        let (tgt_in, tgt_mag, tgt_vy, tgt_turn, grounded) = if timed_out {
            (NetVec3::ZERO, 0.0, 0.0, 0.0, true)
        } else {
            (
                target_input,
                target_mag.clamp(0.0, 1.0),
                target_vel_y,
                target_turn.clamp(-1.0, 1.0),
                target_grounded,
            )
        };

        let clamped_dt = dt_secs.clamp(0.0, 0.25);
        if !self.initialized {
            self.anim_input = tgt_in;
            self.horiz_mag = tgt_mag;
            self.vel_y = tgt_vy;
            self.turn_amount = tgt_turn;
            self.initialized = true;
        } else {
            let alpha = 1.0 - (-ANIM_EMA_RATE_HZ * clamped_dt).exp();
            self.anim_input = NetVec3::new(
                ema_step(self.anim_input.x, tgt_in.x, alpha),
                ema_step(self.anim_input.y, tgt_in.y, alpha),
                ema_step(self.anim_input.z, tgt_in.z, alpha),
            );
            self.horiz_mag = ema_step(self.horiz_mag, tgt_mag, alpha).clamp(0.0, 1.0);
            self.vel_y = ema_step(self.vel_y, tgt_vy, alpha);
            self.turn_amount = ema_step(self.turn_amount, tgt_turn, alpha).clamp(-1.0, 1.0);
        }

        SmoothedAnimatorState {
            anim_input: self.anim_input,
            horiz_mag: self.horiz_mag,
            vel_y: self.vel_y,
            turn_amount: self.turn_amount,
            is_grounded: grounded,
            was_moving: self.horiz_mag > 0.02,
            timed_out,
        }
    }
}

#[inline]
fn ema_step(cur: f32, target: f32, alpha: f32) -> f32 {
    let next = cur + (target - cur) * alpha;
    if target == 0.0 && next.abs() < 1e-4 {
        0.0
    } else {
        next
    }
}

/// Rotate vector `v` by unit quaternion `q` (`q * (v, 0) * q^-1`).
#[inline]
pub fn rotate_vec_by_quat(q: NetQuat, v: NetVec3) -> NetVec3 {
    let q = q.normalized();
    let tx = 2.0 * (q.y * v.z - q.z * v.y);
    let ty = 2.0 * (q.z * v.x - q.x * v.z);
    let tz = 2.0 * (q.x * v.y - q.y * v.x);
    NetVec3::new(
        v.x + q.w * tx + (q.y * tz - q.z * ty),
        v.y + q.w * ty + (q.z * tx - q.x * tz),
        v.z + q.w * tz + (q.x * ty - q.y * tx),
    )
}

/// Compute a spawn position offset to the right of `host_pos` by `distance` meters (`host_pos + right * distance`).
#[inline]
pub fn compute_right_offset_spawn(host_pos: NetVec3, host_rot: NetQuat, distance: f32) -> NetVec3 {
    let right = rotate_vec_by_quat(host_rot, NetVec3::new(1.0, 0.0, 0.0));
    NetVec3::new(
        host_pos.x + right.x * distance,
        host_pos.y + right.y * distance,
        host_pos.z + right.z * distance,
    )
}

/// Extract Unity Y-up left-handed heading yaw in radians `[-pi, pi]` from a quaternion.
#[inline]
pub fn quat_yaw_radians(q: NetQuat) -> f32 {
    let q = q.normalized();
    let fwd_x = 2.0 * (q.x * q.z + q.w * q.y);
    let fwd_z = 1.0 - 2.0 * (q.x * q.x + q.y * q.y);
    fwd_x.atan2(fwd_z)
}

/// Wrap an angle in radians into `[-pi, pi]`.
#[inline]
pub fn wrap_angle_pi(mut angle: f32) -> f32 {
    while angle > PI {
        angle -= 2.0 * PI;
    }
    while angle < -PI {
        angle += 2.0 * PI;
    }
    angle
}

/// Convert world velocity & rotation into character-local walk/strafe/turn inputs for `Character::UpdateAnimator`.
pub fn compute_local_animator_input(
    world_vel: NetVec3,
    rot: NetQuat,
    prev_yaw: Option<f32>,
    dt_secs: f32,
) -> LocalAnimatorInput {
    let q = rot.normalized();
    let inv_q = NetQuat::new(-q.x, -q.y, -q.z, q.w);
    let local_vel = rotate_vec_by_quat(inv_q, world_vel);
    let horiz_speed = (local_vel.x * local_vel.x + local_vel.z * local_vel.z).sqrt();

    let (character_input, horizontal_magnitude) = if horiz_speed > 0.05 {
        let mag = (horiz_speed / MAX_ANIM_RUN_SPEED_MPS).clamp(0.0, 1.0);
        let nx = local_vel.x / horiz_speed;
        let nz = local_vel.z / horiz_speed;
        (NetVec3::new(nx * mag, 0.0, nz * mag), mag)
    } else {
        (NetVec3::ZERO, 0.0)
    };

    let yaw_radians = quat_yaw_radians(q);
    let turn_amount = if let Some(prev) = prev_yaw {
        if dt_secs > 1e-4 {
            let delta = wrap_angle_pi(yaw_radians - prev);
            let raw = (delta / dt_secs) / MAX_ANIM_TURN_RATE_RAD_S;
            if raw.abs() < 0.02 {
                0.0
            } else {
                raw.clamp(-1.0, 1.0)
            }
        } else {
            0.0
        }
    } else {
        0.0
    };

    LocalAnimatorInput {
        character_input,
        horizontal_magnitude,
        turn_amount,
        yaw_radians,
    }
}

unsafe fn read_hash_vertical_velocity() -> Option<i32> {
    let cached = CACHED_HASH_VERTICAL_VELOCITY.load(Ordering::Acquire);
    if cached != 0 {
        return Some(cached);
    }
    let api = Il2CppApi::get()?;
    let klass = resolve_class(types::proto::CHARACTER).ok()?;
    let field = (api.il2cpp_class_get_field_from_name)(klass, c"HashVerticalVelocity".as_ptr());
    if field.is_null() {
        return None;
    }
    let mut hash: i32 = 0;
    (api.il2cpp_field_static_get_value)(field, (&mut hash as *mut i32).cast::<c_void>());
    if hash != 0 {
        CACHED_HASH_VERTICAL_VELOCITY.store(hash, Ordering::Release);
        Some(hash)
    } else {
        None
    }
}

/// Drive a cloned dummy avatar's `Transform`, `PuppetMaster` Kinematic/Active ragdoll state,
/// synced vitals/breathing/emotions, EMA-smoothed `Character::UpdateAnimator`,
/// `RemoteExpressionPlayer`, delayed vocals, and `Animator::SetFloatID(HashVerticalVelocity, vel.y)`
/// strictly via `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread with a live cloned `Proto.Character`.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn drive_dummy_pose(
    clone_char: *mut Il2CppObject,
    pose: &InterpolatedPose,
    last_pos: NetVec3,
    prev_yaw: Option<f32>,
    last_control_mode: &mut Option<u8>,
    last_animated_y: &mut Option<f32>,
    smoother: &mut RemoteAnimatorSmoother,
    vitals_state: &mut RemoteVitalsState,
    expr_player: &mut RemoteExpressionPlayer,
    pending_vocals: &mut PendingVocalQueue,
    ragdoll_pose: &mut RemoteRagdollPoseState,
    action_anim: &mut RemoteActionAnimPlayer,
    clickable_anchor: &mut ClickableAnchorState,
    head_look: &mut RemoteHeadLookState,
    sit_pose: &mut RemoteSitPoseState,
    dt_secs: f32,
    force_teleport: bool,
) -> (f32, NetVec3) {
    // Re-assert dummy isolation & interaction flags every frame.
    write_value_field::<u8>(
        clone_char,
        offsets::proto::persistent::instance::IS_PERSISTENT,
        0,
    );
    write_value_field::<u8>(
        clone_char,
        offsets::proto::actor::instance::SCENE_INDEPENDENT,
        1,
    );
    write_value_field::<u8>(clone_char, offsets::proto::actor::instance::USE, 0);
    write_value_field::<u8>(clone_char, offsets::proto::operable::instance::AVAILABLE, 1);
    write_value_field::<i32>(
        clone_char,
        offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX,
        -1,
    );
    write_value_field::<i32>(
        clone_char,
        offsets::proto::character::instance::CONTROL_MODE,
        pose.control_mode as i32,
    );
    write_value_field::<u8>(
        clone_char,
        offsets::proto::character::instance::SKIP_MOVE,
        1,
    );
    write_value_field::<u8>(
        clone_char,
        offsets::proto::character::instance::ALWAYS_NEED_PUPPET,
        0,
    );
    write_value_field::<u8>(
        clone_char,
        offsets::proto::character::instance::CACHED_NEED_PUPPET,
        0,
    );

    if pose.control_mode == 0 || force_teleport {
        *last_animated_y = Some(pose.pos.y);
    }
    let effective_pos = sanitize_ragdoll_clone_pos(
        pose.pos,
        pose.vel.y,
        *last_animated_y,
        pose.control_mode,
        force_teleport,
    );

    if let Some(tf) = Component::transform(clone_char) {
        let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
        let _ = Transform::set_position(tf, effective_pos.into());
        let _ = Transform::set_rotation(tf, pose.rot.normalized().into());
    }

    let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
    if !local_char.is_null() && clone_char == local_char {
        return (prev_yaw.unwrap_or(0.0), effective_pos);
    }
    let local_tf = Component::transform(local_char).unwrap_or(core::ptr::null_mut());
    let local_ragdoll = read_character_ragdoll(local_char);
    let local_pm = read_character_puppet_master(local_char);
    let local_anim: *mut Il2CppObject = if is_unity_object_alive(local_char) {
        read_field(local_char, offsets::proto::character::instance::ANIMATOR)
    } else {
        core::ptr::null_mut()
    };

    // Switch PuppetMaster Kinematic (1) vs Active (0) + RagdollController on control_mode, and
    // snap muscles via PuppetMaster::Teleport on explicit teleport or >2.5m jump — ONLY if
    // clone_pm != local_pm && targetRoot != local_tf && initiated != 0 && behaviors != null.
    let dx = effective_pos.x - last_pos.x;
    let dy = effective_pos.y - last_pos.y;
    let dz = effective_pos.z - last_pos.z;
    let dist_sq = dx * dx + dy * dy + dz * dz;
    let needs_pm_snap =
        force_teleport || dist_sq > (PUPPET_TELEPORT_SNAP_DIST_M * PUPPET_TELEPORT_SNAP_DIST_M);
    let mode_changed = *last_control_mode != Some(pose.control_mode);
    if mode_changed {
        let standing = pose.control_mode == 0;
        set_clone_capsule_enabled(clone_char, local_char, standing);
        // Toggle `PostureCorrecter (+0x848)` by control_mode (`#392`): enabled for standing
        // footwear/restraint posture, disabled during 17-bone ragdoll playback (`control_mode != 0`).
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
            write_value_field::<u8>(
                clone_posture,
                OFFSET_POSTURE_CORRECTER_ACTIVE,
                u8::from(standing),
            );
            let _ = Behaviour::set_enabled(clone_posture, standing);
        }
    }

    let ragdoll = read_character_ragdoll(clone_char);
    if !ragdoll.is_null() && ragdoll != local_ragdoll {
        let (pm_mode, ragdoll_enabled) = puppet_master_mode_for_control_mode(pose.control_mode);
        let pm: *mut Il2CppObject = read_field(
            ragdoll,
            offsets::proto::ragdoll_controller::instance::PUPPET_MASTER,
        );
        if is_puppet_master_live_and_safe(pm, local_pm, local_tf) {
            write_value_field::<u8>(pm, OFFSET_PUPPET_MASTER_FIX_TARGET_TRANSFORMS, 0);
            write_value_field::<i32>(pm, OFFSET_PUPPET_MASTER_MODE, pm_mode);
            if mode_changed {
                // Keep PuppetMaster disabled while 17-bone ragdoll playback owns the skeleton so
                // PuppetMaster::LateUpdate never fights/overwrites remote ragdoll limbs.
                let _ = Behaviour::set_enabled(pm, pose.control_mode == 0);
            }
            if needs_pm_snap && pose.control_mode == 0 {
                let _ = call_puppet_master_teleport(pm, effective_pos, pose.rot, true);
            }
            if mode_changed {
                let _ = Behaviour::set_enabled(ragdoll, ragdoll_enabled);
                *last_control_mode = Some(pose.control_mode);
            }
        } else {
            // Never touch local_pm; explicitly keep an unsafe/uninitiated clone_pm disabled & inactive.
            if is_unity_object_alive(pm) && (local_pm.is_null() || pm != local_pm) {
                deactivate_unsafe_puppet_master_go(pm, clone_char, local_pm);
            }
            if mode_changed {
                let _ = Behaviour::set_enabled(ragdoll, false);
                *last_control_mode = Some(pose.control_mode);
            }
        }
    } else if mode_changed {
        *last_control_mode = Some(pose.control_mode);
    }

    let derived = compute_local_animator_input(pose.vel, pose.rot, prev_yaw, dt_secs);
    let has_replicated_anim = pose.anim_horiz_mag > 1e-4 || pose.anim_input.length_sq() > 1e-6;
    let target_input = if has_replicated_anim {
        pose.anim_input
    } else {
        derived.character_input
    };
    let target_mag = if has_replicated_anim {
        pose.anim_horiz_mag
    } else {
        derived.horizontal_magnitude
    };

    let smoothed = smoother.step(
        target_input,
        target_mag,
        pose.vel.y,
        derived.turn_amount,
        pose.is_grounded,
        pose.secs_since_last_packet,
        dt_secs,
    );

    write_value_field::<Vector3>(
        clone_char,
        offsets::proto::character::instance::CHARACTER_INPUT,
        smoothed.anim_input.into(),
    );
    write_value_field::<f32>(
        clone_char,
        offsets::proto::character::instance::HORIZONTAL_MAGNITUDE_RAW,
        smoothed.horiz_mag,
    );
    write_value_field::<f32>(
        clone_char,
        offsets::proto::character::instance::HORIZONTAL_MAGNITUDE,
        smoothed.horiz_mag,
    );
    write_value_field::<f32>(
        clone_char,
        offsets::proto::character::instance::TURN_AMOUNT,
        smoothed.turn_amount,
    );
    write_value_field::<u8>(
        clone_char,
        offsets::proto::character::instance::IS_GROUNDED,
        u8::from(smoothed.is_grounded),
    );
    write_value_field::<i32>(
        clone_char,
        offsets::proto::character::instance::STANCE,
        pose.stance as i32,
    );
    write_value_field::<u8>(
        clone_char,
        offsets::proto::character::instance::WAS_MOVING,
        u8::from(smoothed.was_moving),
    );
    if pose.control_mode == 0 {
        // `Character::IsMoving()` (`0x7393D0`) multiplies `horizontalMagnitude * speedFactorForAI`;
        // re-assert `1.0` every animated frame so `HashMoving` can never stall at `false` (`#367`).
        write_value_field::<f32>(
            clone_char,
            offsets::proto::character::instance::SPEED_FACTOR_FOR_AI,
            1.0,
        );
    }

    // Standing-mode individual arm manipulation & guard height (`#107`).
    if pose.arms_alternate.is_finite() {
        write_value_field::<f32>(
            clone_char,
            OFFSET_CHARACTER_ARMS_ALTERNATE,
            pose.arms_alternate.clamp(0.0, 1.0),
        );
    }
    if pose.arms_horizontal.is_finite() {
        write_value_field::<f32>(
            clone_char,
            OFFSET_CHARACTER_ARMS_HORIZONTAL,
            pose.arms_horizontal.clamp(-1.0, 1.0),
        );
    }
    if pose.arms_vertical.is_finite() {
        write_value_field::<f32>(
            clone_char,
            OFFSET_CHARACTER_ARMS_VERTICAL,
            pose.arms_vertical.clamp(-1.0, 1.0),
        );
    }
    if pose.guard_height.is_finite() {
        write_value_field::<f32>(
            clone_char,
            OFFSET_CHARACTER_GUARD_HEIGHT,
            pose.guard_height.clamp(0.0, 1.0),
        );
    }

    // Apply synced vitals (once received) or keep rested defaults until first vitals packet arrives.
    let local_model: *mut Il2CppObject = if is_unity_object_alive(local_char) {
        read_field(local_char, offsets::proto::character::instance::MODEL)
    } else {
        core::ptr::null_mut()
    };
    let clone_model: *mut Il2CppObject =
        read_field(clone_char, offsets::proto::character::instance::MODEL);
    if is_unity_object_alive(clone_model) {
        if let Some(synced) = vitals_state.latest {
            let _ = apply_vitals_to_clone_model(clone_model, local_model, &synced);
            tick_remote_vitals_timers(clone_char, clone_model, vitals_state, dt_secs);
        } else {
            let _ = reset_cloned_model_traits_to_rested(clone_model, local_model);
        }
    }

    let ragdoll_driving_bones = step_remote_ragdoll_pose(
        clone_char,
        local_char,
        local_anim,
        pose.control_mode,
        ragdoll_pose,
        dt_secs,
    );

    let animator: *mut Il2CppObject =
        read_field(clone_char, offsets::proto::character::instance::ANIMATOR);
    let rigidbody: *mut Il2CppObject =
        read_field(clone_char, offsets::proto::character::instance::RIGIDBODY);
    let posture: *mut Il2CppObject = read_field(
        clone_char,
        offsets::proto::character::instance::POSTURE_CORRECTER,
    );
    let anim_alive = is_unity_object_alive(animator);
    let anim_distinct = local_anim.is_null() || animator != local_anim;
    let rb_alive = is_unity_object_alive(rigidbody);
    let posture_alive = is_unity_object_alive(posture);
    if !ragdoll_driving_bones
        && anim_alive
        && anim_distinct
        && rb_alive
        && posture_alive
        && Il2CppApi::get().is_some()
    {
        if pose.control_mode == 0 {
            if mode_changed {
                assert_clone_animated_base_layers(clone_char, local_anim);
            } else {
                if !is_behaviour_enabled_pose(animator) {
                    let _ = Behaviour::set_enabled(animator, true);
                }
                let _ = ensure_clone_animator_normal_update_mode(animator, local_anim);
            }
            let _ = ensure_cloned_speed_multipliers(clone_char, false);
        }

        let _anim_guard = DrivingRemoteAnimatorGuard::enter();
        let mut dt: f32 = dt_secs.max(1e-4);
        let mut flag: u8 = 0;
        match METHOD_CHARACTER_UPDATE_ANIMATOR
            .invoke_instance(clone_char, &mut il2cpp_args![&mut dt, &mut flag])
        {
            Ok(_) => {
                let _ = transition_update_animator_diag(clone_char as usize, 0);
            }
            Err(err) => {
                if transition_update_animator_diag(clone_char as usize, 1) {
                    let cached_spd: usize = read_field(
                        clone_char,
                        OFFSET_CHARACTER_CACHED_STANDING_SPEED_MULTIPLIERS,
                    );
                    let sfai: f32 = read_field(
                        clone_char,
                        offsets::proto::character::instance::SPEED_FACTOR_FOR_AI,
                    );
                    let base_idx: i32 =
                        read_field(clone_char, OFFSET_CHARACTER_BASE_ANIMATOR_LAYER_INDEX);
                    let ragdoll_idx: i32 =
                        read_field(clone_char, OFFSET_CHARACTER_RAGDOLL_ANIMATOR_LAYER_INDEX);
                    let base_w = read_animator_layer_weight_safe(animator, base_idx);
                    let ragdoll_w = read_animator_layer_weight_safe(animator, ragdoll_idx);
                    log_warn_host(
                        "mp-avatar",
                        format!(
                            "Character::UpdateAnimator failed on clone=0x{:X}: {err} (cached_spd=0x{cached_spd:X}, sfai={sfai:.2}, base_w={base_w:.2}, ragdoll_w={ragdoll_w:.2}, horiz_mag={:.2})",
                            clone_char as usize, smoothed.horiz_mag
                        ),
                    );
                }
            }
        }

        if let Some(mut hash_vy) = read_hash_vertical_velocity() {
            let mut vy = smoothed.vel_y;
            let _ = METHOD_ANIMATOR_SET_FLOAT_ID
                .invoke_instance(animator, &mut il2cpp_args![&mut hash_vy, &mut vy]);
        }

        // Standing Shift limb control + active Carry/attitude/restraint Arms preservation (`#464`).
        let mut arms_weight = if smoothed.timed_out || !pose.override_arms_weight.is_finite() {
            0.0f32
        } else {
            pose.override_arms_weight.clamp(0.0, 1.0)
        };
        if has_active_carrier_attachment(clone_char) {
            arms_weight = arms_weight.max(1.0);
        }
        if !ragdoll.is_null() && ragdoll != local_ragdoll {
            write_value_field::<u8>(
                ragdoll,
                OFFSET_RAGDOLL_CONTROLLER_IS_USING_ARMS,
                u8::from(arms_weight > 0.5),
            );
        }
        if arms_weight > 0.01 || !clone_has_active_arms_override(clone_char) {
            let mut arms_layer = cached_override_arms_layer_index(clone_char, animator);
            if arms_layer >= 0 {
                let mut weight = arms_weight;
                let _ = METHOD_ANIMATOR_SET_LAYER_WEIGHT_POSE.call2(
                    animator,
                    &mut arms_layer,
                    &mut weight,
                );
            }
        }

        expr_player.tick_on_character(clone_char, local_anim, dt_secs);
        drive_clone_sit_pose(animator, pose.control_mode, sit_pose);

        // Standing twitch-free direct-bone head look (`#339` / `#345` / `#346`): publish smoothed
        // local `(yaw, pitch)` applied post-Animator in `detour_character_late_update`.
        let is_conscious = vitals_state
            .latest
            .is_none_or(|v| (v.status_flags & character_status::CONSCIOUS) != 0);
        if pose.control_mode == 0 && is_conscious && !smoothed.timed_out {
            drive_clone_head_look(
                clone_char,
                local_char,
                pose.rot,
                pose.look_dir,
                head_look,
                dt_secs,
            );
        } else {
            deactivate_clone_head_look(clone_char);
            if sit_pose.sit_layer_active && anim_alive && anim_distinct {
                drive_clone_sit_pose(animator, pose.control_mode, sit_pose);
            }
        }
    } else {
        if pose.control_mode == 0 && transition_update_animator_diag(clone_char as usize, 2) {
            log_warn_host(
                "mp-avatar",
                format!(
                    "skipped Character::UpdateAnimator on standing clone=0x{:X} (ragdoll_driving={ragdoll_driving_bones}, anim_alive={anim_alive}, anim_distinct={anim_distinct}, rb_alive={rb_alive}, posture_alive={posture_alive})",
                    clone_char as usize
                ),
            );
        }
        deactivate_clone_head_look(clone_char);
        if sit_pose.sit_layer_active && anim_alive && anim_distinct {
            drive_clone_sit_pose(animator, pose.control_mode, sit_pose);
        }
    }

    action_anim.tick_on_character(clone_char, local_anim, pose.control_mode, dt_secs);

    // Keep hover/ActionWheel clickable anchor rock-solid & EMA-smoothed (`#268`).
    drive_clone_clickable_anchor(
        clone_char,
        local_tf,
        effective_pos,
        pose,
        ragdoll_pose.current_hips_pos,
        clickable_anchor,
        dt_secs,
    );

    for ready_vocal in pending_vocals.drain_ready(dt_secs) {
        let _ = play_remote_vocal_on_clone(clone_char, local_char, &ready_vocal);
    }

    (derived.yaw_radians, effective_pos)
}
