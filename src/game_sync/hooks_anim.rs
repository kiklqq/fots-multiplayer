//! Non-ICF gameplay hooks for universal one-shot & action animation replication (`#128`):
//!
//! Sender hooks (filtered strictly to `localChar` && `!is_suppressed(SuppressCategory::Anim)`):
//! - `Proto.Operation::PlayAnimation(Operation.Phase)` (`0x888690`)
//! - `Proto.Character::PlayAnimationCoro(...)` (`0x745350`)
//!
//! Clone side-effect guards (early-return when targeting a protected remote avatar / animator):
//! - `Proto.Character::AnimEvent(AnimationEvent)` (`0x720EA0`)
//! - `Proto.OnAnimStateModifyCharacter::OnStateEnter` (`0x90B2B0`)
//! - `Proto.OnAnimStateModifyCharacter::OnStateExit` (`0x90B390`)
//! - `Proto.OnAnimStateEnter_SetRootMotion::OnStateEnter` (`0x90B000`)
//! - `Proto.OnAnimStateExit_EnableCollisions::OnStateExit` (`0x90B0F0`)

use crate::avatar::{
    find_held_melee_weapon, is_protected_avatar_animator_ptr, is_protected_avatar_ptr,
    is_unity_object_alive, MP_CMD_STRIKE_CROP,
};
use crate::game_sync::hooks::{is_outbound_sync_enabled, push_local_event, GameplayHookTarget};
pub use crate::game_sync::peer_ops_state::{
    can_open_remote_peer_inventory, can_start_carry_remote_peer,
};
pub(crate) use crate::game_sync::peer_ops_state::{
    clear_all_peer_bound_arms, is_peer_busy_in_carry, is_peer_hands_bound,
    local_carried_by_peer_id, local_carrying_style, local_carrying_target_peer_id,
    set_local_carry_hook_state, set_peer_bound_arms,
};
use crate::game_sync::{
    get_component_transform, get_transform_forward, get_transform_position, read_local_character,
    LocalGameEvent,
};
use crate::protocol::{
    quantize_unit_f32, AnimEventKind, CarryStyle, CharacterAnimEventData, NetVec3, PeerActionKind,
    PlayerRagdollPoseData, DEFAULT_PEER_PUSH_IMPULSE,
};
use crate::suppress::{is_suppressed, SuppressCategory};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppObject, Il2CppString as RawIl2CppString, MethodInfo};
use fots_modloader_sdk::generated::{offsets, rvas, types, MethodRva, TypeMeta};
use fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod;
use fots_modloader_sdk::il2cpp::{read_field, Il2CppArray, Il2CppList, Il2CppString};
use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

/// Verified non-ICF RVA for `RootMotion.Dynamics.PuppetMaster::OnLateUpdate()` (`#147`).
/// Sampling `sample_local_ragdoll_pose` post-`OnLateUpdate` captures exact post-`Muscle::Map`
/// physics bone transforms instead of pre-physics animated transforms.
pub const RVA_PUPPET_MASTER_ON_LATE_UPDATE: MethodRva = MethodRva {
    rva: 0x613E50,
    arity: 1,
    icf_shared: false,
};

/// Minimum interval (ms) between post-`PuppetMaster::OnLateUpdate` ragdoll pose samples (25 Hz).
const RAGDOLL_SAMPLE_MIN_INTERVAL_MS: u64 = 40;

static RAGDOLL_SAMPLE_EPOCH: OnceLock<Instant> = OnceLock::new();
static LAST_RAGDOLL_SAMPLE_MS: AtomicU64 = AtomicU64::new(0);
static NEXT_RAGDOLL_POSE_SEQ: AtomicU16 = AtomicU16::new(1);

const TYPE_UNITY_ANIMATION_CLIP: TypeMeta = TypeMeta {
    assembly: "UnityEngine.AnimationModule.dll",
    namespace: "UnityEngine",
    name: "AnimationClip",
    typedef_index: 0,
};
const TYPE_UNITY_MONO_BEHAVIOUR: TypeMeta = TypeMeta {
    assembly: "UnityEngine.CoreModule.dll",
    namespace: "UnityEngine",
    name: "MonoBehaviour",
    typedef_index: 0,
};
pub const RVA_ANIMATION_CLIP_GET_LENGTH: usize = 0x2ACEE70;
pub const RVA_MONO_START_COROUTINE: usize = 0x2B239F0;
pub const RVA_ACTION_MANAGER_CARRY_PUTDOWN: MethodRva = MethodRva {
    rva: 0x8293E0,
    arity: 1,
    icf_shared: false,
};
pub const RVA_CHAR_CALCULATE_LIST_OF_OPERATIONS: MethodRva = MethodRva {
    rva: 0x724D40,
    arity: 4,
    icf_shared: false,
};
pub const ANIM_LAYER_SUFFIX_FULL_BODY: i32 = 0;
pub const ANIM_LAYER_SUFFIX_UPPER_BODY: i32 = 20;
pub const PEER_ACTION_ANIM_PUSH: &str = "OpenDoor";
pub const PEER_ACTION_ANIM_HELP_UP: &str = "Pickup";
pub const PEER_ACTION_ANIM_EQUIP: &str = "Equip";
pub const PEER_ACTION_ANIM_PICKUP_SHOULDER: &str = "PickupShoulder";
pub const PEER_ACTION_ANIM_PICKUP_FRONT: &str = "PickupDouble";
pub const PEER_ACTION_ANIM_PUTDOWN_SHOULDER: &str = "PutdownShoulder";
pub const PEER_ACTION_ANIM_PUTDOWN_FRONT: &str = "PutdownDouble";
pub const OFFSET_CHARACTER_OP_LEFT_HAND: usize = 0xA60;
pub const OFFSET_CHARACTER_OP_RIGHT_HAND: usize = 0xA68;
pub const OFFSET_ITEM_ATTACHMENT_TEMPLATES: usize = 0x3F8;
pub const OFFSET_OPERABLE_OPERATIONS: usize = 0x368;
pub const OFFSET_OP_TMPL_COMMAND: usize = 0x60;
pub const OFFSET_OP_TMPL_PARAM: usize = 0x68;
pub const RVA_CHARACTER_GET_ITEMS_ON_OPERATOR: usize = 0x733120;
pub const RVA_CHARACTER_SET_CURRENT_CONTAINER: usize = 0x7586D0;

static ORIG_OPERATION_PLAY_ANIMATION: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_PLAY_ANIMATION_CORO: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_ANIM_EVENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_ANIM_MODIFY_ENTER: AtomicUsize = AtomicUsize::new(0);
static ORIG_ANIM_MODIFY_EXIT: AtomicUsize = AtomicUsize::new(0);
static ORIG_ANIM_ROOT_MOTION_ENTER: AtomicUsize = AtomicUsize::new(0);
static ORIG_ANIM_COLLISIONS_EXIT: AtomicUsize = AtomicUsize::new(0);
static ORIG_PUPPET_MASTER_ON_LATE_UPDATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_CAN_EXECUTE_OPERATION: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_EXECUTE_OPERATION: AtomicUsize = AtomicUsize::new(0);
static ORIG_ACTION_MANAGER_CARRY_PUTDOWN: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_CALCULATE_LIST_OF_OPERATIONS: AtomicUsize = AtomicUsize::new(0);

static METHOD_OPERATION_GET_COMMAND: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::OPERATION,
    b"GetCommand\0",
    0,
    rvas::proto::operation::GET_COMMAND.rva,
    "Proto.Operation::GetCommand",
);
static METHOD_OPERATION_GET_ANIMATION_STATE_NAME: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::OPERATION,
    b"GetAnimationStateName\0",
    0,
    rvas::proto::operation::GET_ANIMATION_STATE_NAME.rva,
    "Proto.Operation::GetAnimationStateName",
);
static METHOD_CHAR_GET_CLIP: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetClip\0",
    1,
    rvas::proto::character::GET_CLIP.rva,
    "Proto.Character::GetClip",
);
static METHOD_ANIMATION_CLIP_GET_LENGTH: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_ANIMATION_CLIP,
    b"get_length\0",
    0,
    RVA_ANIMATION_CLIP_GET_LENGTH,
    "UnityEngine.AnimationClip::get_length",
);
static METHOD_CHAR_PLAY_ANIMATION_CORO: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"PlayAnimationCoro\0",
    6,
    rvas::proto::character::PLAY_ANIMATION_CORO.rva,
    "Proto.Character::PlayAnimationCoro",
);
static METHOD_MONO_START_COROUTINE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_MONO_BEHAVIOUR,
    b"StartCoroutine\0",
    1,
    RVA_MONO_START_COROUTINE,
    "UnityEngine.MonoBehaviour::StartCoroutine(IEnumerator)",
);
static METHOD_CHAR_GET_ITEMS_ON_OPERATOR: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetItemsOnOperator\0",
    1,
    RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
    "Proto.Character::GetItemsOnOperator(Operator)",
);
static METHOD_CHAR_SET_CURRENT_CONTAINER: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SetCurrentContainer\0",
    2,
    RVA_CHARACTER_SET_CURRENT_CONTAINER,
    "Proto.Character::SetCurrentContainer(Item,bool)",
);

type FnOperationPlayAnimation =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, i32, *const MethodInfo) -> f32;

type FnCharPlayAnimationCoro = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut RawIl2CppString,
    i32,
    *mut RawIl2CppString,
    f32,
    f32,
    f32,
    *const MethodInfo,
) -> *mut Il2CppObject;

type FnPuppetMasterOnLateUpdate = unsafe extern "C-unwind" fn(*mut Il2CppObject, *const MethodInfo);

type FnCharCanExecuteOperation = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut Il2CppObject,
    *mut *mut RawIl2CppString,
    *const MethodInfo,
) -> i32;

type FnCharExecuteOperation =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, *mut Il2CppObject, *const MethodInfo) -> i32;

type FnActionManagerCarryPutdown =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, *const MethodInfo) -> u8;

type FnCharCalculateListOfOperations = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut Il2CppObject,
    u8,
    *mut Il2CppObject,
    *const MethodInfo,
) -> *mut Il2CppObject;

type FnCharAnimEvent =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, *mut Il2CppObject, *const MethodInfo);

// On MSVC x64, `AnimatorStateInfo` (36 bytes > 8 bytes) is passed by hidden pointer in `r8`.
type FnStateMachineBehaviour = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut Il2CppObject,
    *const c_void,
    i32,
    *const MethodInfo,
);

/// Quantize a non-negative duration in seconds into clamped `u16` milliseconds (`0..=65535`).
#[inline]
pub fn secs_to_ms_clamped(secs: f32) -> u16 {
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    (secs * 1000.0).round().clamp(0.0, f32::from(u16::MAX)) as u16
}

/// Map `PlayAnimationCoro`'s `layerPrefix` string (`"Hit"` -> `1`, `"Operation"` -> `2`,
/// otherwise `"Single"` -> `0`).
#[inline]
pub fn encode_oneshot_layer_prefix(prefix: &str) -> u8 {
    let trimmed = prefix.trim();
    if trimmed.eq_ignore_ascii_case("Hit") {
        1
    } else if trimmed.eq_ignore_ascii_case("Operation") {
        2
    } else {
        0
    }
}

/// Play a vanilla `"Operation"` animation on `local_char` (`ANIM_LAYER_SUFFIX_UPPER_BODY = 20`
/// or `ANIM_LAYER_SUFFIX_FULL_BODY = 0`) via `PlayAnimationCoro` + `StartCoroutine`. Because
/// `PlayAnimationCoro` is hooked, it plays locally AND replicates to remote peers (`#271`/`#297`).
pub(crate) unsafe fn play_local_operation_anim(
    local_char: *mut Il2CppObject,
    layer_suffix: i32,
    state_name: &str,
) {
    if !is_unity_object_alive(local_char) {
        return;
    }
    let (Ok(layer_prefix), Ok(state_str)) = (
        Il2CppString::new("Operation"),
        Il2CppString::new(state_name),
    ) else {
        return;
    };
    let mut suffix = layer_suffix;
    let mut speed: f32 = 1.0;
    let mut fade_in: f32 = 0.08;
    let mut fade_out: f32 = 0.22;
    let mut params: [*mut c_void; 6] = [
        layer_prefix.as_ptr() as *mut c_void,
        (&mut suffix as *mut i32).cast::<c_void>(),
        state_str.as_ptr() as *mut c_void,
        (&mut speed as *mut f32).cast::<c_void>(),
        (&mut fade_in as *mut f32).cast::<c_void>(),
        (&mut fade_out as *mut f32).cast::<c_void>(),
    ];
    let Ok(coro) = METHOD_CHAR_PLAY_ANIMATION_CORO.invoke_instance(local_char, &mut params) else {
        return;
    };
    if !coro.is_null() {
        let mut sc_params: [*mut c_void; 1] = [coro as *mut c_void];
        let _ = METHOD_MONO_START_COROUTINE.invoke_instance(local_char, &mut sc_params);
    }
}

/// Play the vanilla `OperationFullBody` putdown animation matching `style` on `local_char` (`#297`).
pub(crate) unsafe fn play_local_carry_putdown_anim(
    local_char: *mut Il2CppObject,
    style: CarryStyle,
) {
    let state = match style {
        CarryStyle::Shoulder => PEER_ACTION_ANIM_PUTDOWN_SHOULDER,
        CarryStyle::Front => PEER_ACTION_ANIM_PUTDOWN_FRONT,
    };
    play_local_operation_anim(local_char, ANIM_LAYER_SUFFIX_FULL_BODY, state);
}

/// Returns `true` if `param` looks like a hand-hold or storage parameter rather than a body/wear slot.
pub(crate) fn is_non_wear_param(param: &str) -> bool {
    let lower = param.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower.contains("hand")
        || lower.contains("hold")
        || lower.contains("grab")
        || lower.contains("store")
        || lower.contains("carry")
}

unsafe fn is_wearable_item(item: *mut Il2CppObject) -> bool {
    if !is_unity_object_alive(item)
        || read_field::<u8>(item, offsets::proto::actor::instance::MARKED_FOR_DESTROY) != 0
        || crate::game_sync::sit_melee::is_excluded_device_wearable_item(item)
    {
        return false;
    }
    let templates_ptr: *mut Il2CppObject = read_field(item, OFFSET_ITEM_ATTACHMENT_TEMPLATES);
    Il2CppArray::<*mut Il2CppObject>::from_raw(templates_ptr)
        .is_some_and(|arr| !arr.as_slice().is_empty())
}

/// Find a wearable `Proto.Item` currently held in `local_char`'s right or left hand.
unsafe fn find_held_wearable_item(local_char: *mut Il2CppObject) -> Option<*mut Il2CppObject> {
    if !is_unity_object_alive(local_char) {
        return None;
    }
    for op_offset in [
        OFFSET_CHARACTER_OP_RIGHT_HAND,
        OFFSET_CHARACTER_OP_LEFT_HAND,
    ] {
        let op_ptr: *mut Il2CppObject = read_field(local_char, op_offset);
        if !is_unity_object_alive(op_ptr) {
            continue;
        }
        let mut params: [*mut c_void; 1] = [op_ptr as *mut c_void];
        let Ok(list_ptr) =
            METHOD_CHAR_GET_ITEMS_ON_OPERATOR.invoke_instance(local_char, &mut params)
        else {
            continue;
        };
        if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) {
            for &item in list.as_slice() {
                if is_wearable_item(item) {
                    return Some(item);
                }
            }
        }
    }
    None
}

/// Resolve the cleanest wear attachment params for `item` by inspecting its own `"add"`
/// `OperationTemplate[]` (`Operable.operations +0x368`) entries (e.g. `["mouth"]`/`["neck"]`/
/// `["back"]`/`["body"]`), falling back to `["body"]`.
unsafe fn resolve_wear_params_for_item(item: *mut Il2CppObject) -> Vec<String> {
    let ops_ptr: *mut Il2CppObject = read_field(item, OFFSET_OPERABLE_OPERATIONS);
    if let Some(ops) = Il2CppArray::<*mut Il2CppObject>::from_raw(ops_ptr) {
        for &tmpl in ops.as_slice() {
            if !is_unity_object_alive(tmpl) {
                continue;
            }
            let cmd_ptr: *mut RawIl2CppString = read_field(tmpl, OFFSET_OP_TMPL_COMMAND);
            let is_add = Il2CppString::from_raw(cmd_ptr)
                .is_some_and(|s| s.to_rust_string().trim().eq_ignore_ascii_case("add"));
            if !is_add {
                continue;
            }
            let param_ptr: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_PARAM);
            let params = crate::game_sync::methods_items::read_managed_strings_arg(param_ptr);
            if !params.is_empty() && !params.iter().any(|p| is_non_wear_param(p)) {
                return params;
            }
        }
    }
    vec!["body".to_string()]
}

unsafe fn try_set_owner_unsuppressed(
    item: *mut Il2CppObject,
    target_clone: *mut Il2CppObject,
    params: &[String],
) -> bool {
    let str_arr = crate::game_sync::methods_items::build_managed_string_array(params)
        .unwrap_or(core::ptr::null_mut());
    let mut level: i32 = 0;
    let mut sort_type: i32 = 0;
    let mut args: [*mut c_void; 4] = [
        target_clone as *mut c_void,
        str_arr as *mut c_void,
        (&mut level as *mut i32).cast::<c_void>(),
        (&mut sort_type as *mut i32).cast::<c_void>(),
    ];
    let Ok(returned) =
        crate::game_sync::methods_items::METHOD_ITEM_SET_OWNER.invoke_instance(item, &mut args)
    else {
        return false;
    };
    let check_obj = if is_unity_object_alive(returned) {
        returned
    } else if is_unity_object_alive(item) {
        item
    } else {
        return false;
    };
    let owner: *mut Il2CppObject =
        read_field(check_obj, offsets::proto::item::instance::CONTAINED_IN);
    owner == target_clone
}

/// Read explicit `Operation.operationTemplate (+0x10) -> param (+0x68)` string array (`#386`).
unsafe fn read_operation_template_params(operation: *mut Il2CppObject) -> Vec<String> {
    if !is_unity_object_alive(operation) {
        return Vec::new();
    }
    let tmpl: *mut Il2CppObject = read_field(
        operation,
        offsets::proto::operation::instance::OPERATION_TEMPLATE,
    );
    if !is_unity_object_alive(tmpl) {
        return Vec::new();
    }
    let param_ptr: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_PARAM);
    crate::game_sync::methods_items::read_managed_strings_arg(param_ptr)
}

/// Equip `local_char`'s currently held wearable item onto `target_clone` via unsuppressed
/// `Item::SetOwner` (so `detour_item_set_owner` automatically syncs `TargetRef::PeerBody(peer_id)`
/// to the target peer, who wears it on their real `localChar`!). When `explicit_params` is
/// non-empty (chosen via the native `mp_equip_held` submenu, `#386`), those exact vanilla params
/// are passed first.
unsafe fn equip_held_item_onto_peer(
    local_char: *mut Il2CppObject,
    target_clone: *mut Il2CppObject,
    explicit_params: &[String],
) -> bool {
    let Some(held_item) = find_held_wearable_item(local_char) else {
        return false;
    };
    crate::game_sync::ensure_character_blend_shapes_ready(target_clone);
    if !explicit_params.is_empty() {
        return try_set_owner_unsuppressed(held_item, target_clone, explicit_params);
    }
    let primary = resolve_wear_params_for_item(held_item);
    if try_set_owner_unsuppressed(held_item, target_clone, &primary) {
        return true;
    }
    let body_fallback = ["body".to_string()];
    if primary != body_fallback
        && is_unity_object_alive(held_item)
        && try_set_owner_unsuppressed(held_item, target_clone, &body_fallback)
    {
        return true;
    }
    is_unity_object_alive(held_item) && try_set_owner_unsuppressed(held_item, target_clone, &[])
}

#[inline]
unsafe fn is_local_player_ptr(character: *mut Il2CppObject) -> bool {
    !character.is_null() && read_local_character().is_some_and(|local| local == character)
}

unsafe fn lookup_clip_duration_ms(
    character: *mut Il2CppObject,
    state_name: *mut RawIl2CppString,
) -> u16 {
    if !is_unity_object_alive(character) || state_name.is_null() {
        return 0;
    }
    let mut params: [*mut c_void; 1] = [state_name as *mut c_void];
    let Ok(clip) = METHOD_CHAR_GET_CLIP.invoke_instance(character, &mut params) else {
        return 0;
    };
    if !is_unity_object_alive(clip) {
        return 0;
    }
    let len = METHOD_ANIMATION_CLIP_GET_LENGTH
        .call0_unbox::<f32>(clip)
        .unwrap_or(0.0);
    secs_to_ms_clamped(len)
}

unsafe extern "C-unwind" fn detour_operation_play_animation(
    this: *mut Il2CppObject,
    phase: i32,
    method: *const MethodInfo,
) -> f32 {
    let orig_addr = ORIG_OPERATION_PLAY_ANIMATION.load(Ordering::Acquire);
    let duration = if orig_addr != 0 {
        let orig: FnOperationPlayAnimation = core::mem::transmute(orig_addr);
        orig(this, phase, method)
    } else {
        0.0
    };

    if !is_outbound_sync_enabled()
        || is_suppressed(SuppressCategory::Anim)
        || this.is_null()
        || !(1..=3).contains(&phase)
    {
        return duration;
    }

    let op: *mut Il2CppObject = read_field(this, offsets::proto::operation::instance::OP);
    if op.is_null() {
        return duration;
    }
    let character: *mut Il2CppObject =
        read_field(op, offsets::proto::operator::instance::CHARACTER);
    if !is_local_player_ptr(character) {
        return duration;
    }

    let op_template: *mut Il2CppObject = read_field(
        this,
        offsets::proto::operation::instance::OPERATION_TEMPLATE,
    );
    if op_template.is_null() {
        return duration;
    }
    let anim_data: *mut Il2CppObject = read_field(
        op_template,
        offsets::proto::operation_template::instance::ANIMATOR_DATA,
    );
    if anim_data.is_null() {
        return duration;
    }

    let resolved_state = METHOD_OPERATION_GET_ANIMATION_STATE_NAME
        .invoke_managed_instance(this, &mut [])
        .ok()
        .and_then(|raw| Il2CppString::from_raw(raw as *mut RawIl2CppString))
        .map(|s| s.to_rust_string())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let raw: *mut RawIl2CppString = read_field(
                anim_data,
                offsets::proto::animator_data::instance::STATE_NAME,
            );
            Il2CppString::from_raw(raw)
                .map(|s| s.to_rust_string())
                .filter(|s| !s.trim().is_empty())
        });
    let Some(state_name) = resolved_state else {
        return duration;
    };

    let inverse_mirror: bool = read_field::<u8>(
        anim_data,
        offsets::proto::animator_data::instance::INVERSE_MIRROR,
    ) != 0;
    let op_tmpl: *mut Il2CppObject = read_field(op, offsets::proto::operator::instance::TEMPLATE);
    let op_mirror: bool = if !op_tmpl.is_null() {
        read_field::<u8>(
            op_tmpl,
            offsets::proto::operator_template::instance::ANIMATION_MIRROR,
        ) != 0
    } else {
        false
    };
    let layer_suffix_raw: i32 = read_field(
        anim_data,
        offsets::proto::animator_data::instance::ANIMATOR_LAYER_SUFFIX,
    );
    let layer_weight: f32 = read_field(
        anim_data,
        offsets::proto::animator_data::instance::LAYER_WEIGHT,
    );
    let ease_in: f32 = read_field(anim_data, offsets::proto::animator_data::instance::EASE_IN);
    let ease_out: f32 = read_field(anim_data, offsets::proto::animator_data::instance::EASE_OUT);

    push_local_event(LocalGameEvent::CharacterAnim(CharacterAnimEventData {
        peer_id: 0,
        kind: AnimEventKind::Operation {
            phase: phase as u8,
            mirror: op_mirror ^ inverse_mirror,
        },
        layer_suffix: layer_suffix_raw.clamp(0, u8::MAX as i32) as u8,
        state_name,
        layer_weight: quantize_unit_f32(layer_weight),
        ease_in_ms: secs_to_ms_clamped(ease_in),
        ease_out_ms: secs_to_ms_clamped(ease_out),
        duration_ms: secs_to_ms_clamped(duration),
    }));

    duration
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C-unwind" fn detour_char_play_animation_coro(
    this: *mut Il2CppObject,
    layer_prefix: *mut RawIl2CppString,
    animator_layer_suffix: i32,
    state_name: *mut RawIl2CppString,
    layer_weight: f32,
    ease_in: f32,
    ease_out: f32,
    method: *const MethodInfo,
) -> *mut Il2CppObject {
    let orig_addr = ORIG_CHAR_PLAY_ANIMATION_CORO.load(Ordering::Acquire);
    let ret = if orig_addr != 0 {
        let orig: FnCharPlayAnimationCoro = core::mem::transmute(orig_addr);
        orig(
            this,
            layer_prefix,
            animator_layer_suffix,
            state_name,
            layer_weight,
            ease_in,
            ease_out,
            method,
        )
    } else {
        core::ptr::null_mut()
    };

    if is_outbound_sync_enabled()
        && !is_suppressed(SuppressCategory::Anim)
        && is_local_player_ptr(this)
    {
        if let Some(state_str) = Il2CppString::from_raw(state_name)
            .map(|s| s.to_rust_string())
            .filter(|s| !s.trim().is_empty())
        {
            let prefix_str = Il2CppString::from_raw(layer_prefix)
                .map(|s| s.to_rust_string())
                .unwrap_or_default();
            let duration_ms = lookup_clip_duration_ms(this, state_name);
            push_local_event(LocalGameEvent::CharacterAnim(CharacterAnimEventData {
                peer_id: 0,
                kind: AnimEventKind::OneShot {
                    layer_prefix: encode_oneshot_layer_prefix(&prefix_str),
                },
                layer_suffix: animator_layer_suffix.clamp(0, u8::MAX as i32) as u8,
                state_name: state_str,
                layer_weight: quantize_unit_f32(layer_weight),
                ease_in_ms: secs_to_ms_clamped(ease_in),
                ease_out_ms: secs_to_ms_clamped(ease_out),
                duration_ms,
            }));
        }
    }

    ret
}

unsafe extern "C-unwind" fn detour_char_anim_event(
    this: *mut Il2CppObject,
    evt: *mut Il2CppObject,
    method: *const MethodInfo,
) {
    if is_protected_avatar_ptr(this) {
        return;
    }
    let orig_addr = ORIG_CHAR_ANIM_EVENT.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: FnCharAnimEvent = core::mem::transmute(orig_addr);
        orig(this, evt, method);
    }
}

unsafe extern "C-unwind" fn detour_anim_modify_enter(
    this: *mut Il2CppObject,
    animator: *mut Il2CppObject,
    state_info: *const c_void,
    layer_index: i32,
    method: *const MethodInfo,
) {
    if is_protected_avatar_animator_ptr(animator) {
        return;
    }
    let orig_addr = ORIG_ANIM_MODIFY_ENTER.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: FnStateMachineBehaviour = core::mem::transmute(orig_addr);
        orig(this, animator, state_info, layer_index, method);
    }
}

unsafe extern "C-unwind" fn detour_anim_modify_exit(
    this: *mut Il2CppObject,
    animator: *mut Il2CppObject,
    state_info: *const c_void,
    layer_index: i32,
    method: *const MethodInfo,
) {
    if is_protected_avatar_animator_ptr(animator) {
        return;
    }
    let orig_addr = ORIG_ANIM_MODIFY_EXIT.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: FnStateMachineBehaviour = core::mem::transmute(orig_addr);
        orig(this, animator, state_info, layer_index, method);
    }
}

unsafe extern "C-unwind" fn detour_anim_root_motion_enter(
    this: *mut Il2CppObject,
    animator: *mut Il2CppObject,
    state_info: *const c_void,
    layer_index: i32,
    method: *const MethodInfo,
) {
    if is_protected_avatar_animator_ptr(animator) {
        return;
    }
    let orig_addr = ORIG_ANIM_ROOT_MOTION_ENTER.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: FnStateMachineBehaviour = core::mem::transmute(orig_addr);
        orig(this, animator, state_info, layer_index, method);
    }
}

unsafe extern "C-unwind" fn detour_anim_collisions_exit(
    this: *mut Il2CppObject,
    animator: *mut Il2CppObject,
    state_info: *const c_void,
    layer_index: i32,
    method: *const MethodInfo,
) {
    if is_protected_avatar_animator_ptr(animator) {
        return;
    }
    let orig_addr = ORIG_ANIM_COLLISIONS_EXIT.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: FnStateMachineBehaviour = core::mem::transmute(orig_addr);
        orig(this, animator, state_info, layer_index, method);
    }
}

unsafe extern "C-unwind" fn detour_puppet_master_on_late_update(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) {
    let orig_addr = ORIG_PUPPET_MASTER_ON_LATE_UPDATE.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: FnPuppetMasterOnLateUpdate = core::mem::transmute(orig_addr);
        orig(this, method);
    }

    if !is_outbound_sync_enabled() || this.is_null() {
        return;
    }
    let Some(local_char) = read_local_character() else {
        return;
    };
    let control_mode: i32 = read_field(
        local_char,
        offsets::proto::character::instance::CONTROL_MODE,
    );
    if control_mode == 0 {
        return;
    }
    let local_rc: *mut Il2CppObject = read_field(
        local_char,
        offsets::proto::character::instance::RAGDOLL_CONTROLLER,
    );
    if !is_unity_object_alive(local_rc) {
        return;
    }
    let local_pm: *mut Il2CppObject = read_field(
        local_rc,
        offsets::proto::ragdoll_controller::instance::PUPPET_MASTER,
    );
    if local_pm != this {
        return;
    }

    let now_ms = RAGDOLL_SAMPLE_EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis() as u64;
    let prev_ms = LAST_RAGDOLL_SAMPLE_MS.load(Ordering::Relaxed);
    if prev_ms != 0 && now_ms.saturating_sub(prev_ms) < RAGDOLL_SAMPLE_MIN_INTERVAL_MS {
        return;
    }
    LAST_RAGDOLL_SAMPLE_MS.store(now_ms, Ordering::Relaxed);

    let seq = NEXT_RAGDOLL_POSE_SEQ.fetch_add(1, Ordering::Relaxed);
    let seq = if seq == 0 {
        NEXT_RAGDOLL_POSE_SEQ.fetch_add(1, Ordering::Relaxed)
    } else {
        seq
    };
    if let Some(pose) = crate::avatar::sample_local_ragdoll_pose(local_char, 0, seq) {
        let _: PlayerRagdollPoseData = pose;
        push_local_event(LocalGameEvent::RagdollPoseSampled(pose));
    }
}

/// Custom ActionWheel command identifiers injected onto remote peer clones (`#182`/`#184`/`#284`/`#297`).
pub const MP_CMD_PUSH: &str = "mp_push";
pub const MP_CMD_HELP_UP: &str = "mp_help_up";
pub const MP_CMD_EQUIP_HELD: &str = "mp_equip_held";
pub const MP_CMD_EQUIP_HELD_OPT: &str = "mp_equip_held_opt";
pub const MP_CMD_OPEN_INV: &str = "mp_open_inv";
pub const MP_CMD_CARRY_SHOULDER: &str = "mp_carry_shoulder";
pub const MP_CMD_CARRY_FRONT: &str = "mp_carry_front";
pub const MP_CMD_CARRY_PUTDOWN: &str = "mp_carry_putdown";

#[inline]
fn is_mp_peer_wheel_cmd(cmd: &str) -> bool {
    matches!(
        cmd,
        MP_CMD_PUSH
            | MP_CMD_HELP_UP
            | MP_CMD_EQUIP_HELD
            | MP_CMD_EQUIP_HELD_OPT
            | MP_CMD_OPEN_INV
            | MP_CMD_CARRY_SHOULDER
            | MP_CMD_CARRY_FRONT
            | MP_CMD_CARRY_PUTDOWN
            | MP_CMD_STRIKE_CROP
    ) || crate::game_sync::sit_melee::is_wave2_peer_wheel_cmd(cmd)
}

/// `Util.Ter` enum values (`False = -1`, `Unknown = 0`, `True = 1`).
const UTIL_TER_FALSE: i32 = -1;
const UTIL_TER_TRUE: i32 = 1;

/// `Proto.Operation.State` enum values (`Success = 2`, `Failure = 3`).
const OPERATION_STATE_SUCCESS: i32 = 2;
const OPERATION_STATE_FAILURE: i32 = 3;

pub(crate) unsafe fn read_operation_command(op: *mut Il2CppObject) -> Option<String> {
    if op.is_null() {
        return None;
    }
    let raw = METHOD_OPERATION_GET_COMMAND
        .invoke_managed_instance(op, &mut [])
        .ok()?;
    Il2CppString::from_raw(raw as *mut RawIl2CppString)
        .map(|s| s.to_rust_string().trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

/// Compute a normalized world-space push vector from `local_char` toward `target_char` (preferring
/// `local_char`'s forward direction, with gentle upward lift so feet clear floor friction).
unsafe fn compute_peer_push_dir(
    local_char: *mut Il2CppObject,
    target_char: *mut Il2CppObject,
) -> NetVec3 {
    let mut horiz = get_component_transform(local_char)
        .and_then(|tf| get_transform_forward(tf))
        .map(|f| NetVec3::new(f.x, 0.0, f.z))
        .unwrap_or(NetVec3::ZERO);

    let len_sq = horiz.x * horiz.x + horiz.z * horiz.z;
    if len_sq < 1e-4 {
        if let (Some(lp), Some(tp)) = (
            get_component_transform(local_char).and_then(|tf| get_transform_position(tf)),
            get_component_transform(target_char).and_then(|tf| get_transform_position(tf)),
        ) {
            horiz = NetVec3::new(tp.x - lp.x, 0.0, tp.z - lp.z);
        }
    }
    let len = (horiz.x * horiz.x + horiz.z * horiz.z).sqrt();
    let (nx, nz) = if len > 1e-4 {
        (horiz.x / len, horiz.z / len)
    } else {
        (0.0, 1.0)
    };
    NetVec3::new(nx, 0.15, nz).normalized()
}

unsafe extern "C-unwind" fn detour_char_can_execute_operation(
    this: *mut Il2CppObject,
    operation: *mut Il2CppObject,
    reason: *mut *mut RawIl2CppString,
    method: *const MethodInfo,
) -> i32 {
    if let Some(cmd) = read_operation_command(operation) {
        if is_mp_peer_wheel_cmd(&cmd) {
            let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
            let valid_pair = is_protected_avatar_ptr(this)
                && is_unity_object_alive(this)
                && is_unity_object_alive(local_char)
                && this != local_char;
            if !valid_pair {
                return UTIL_TER_FALSE;
            }
            let local_mode: i32 = read_field(
                local_char,
                offsets::proto::character::instance::CONTROL_MODE,
            );
            let target_mode: i32 =
                read_field(this, offsets::proto::character::instance::CONTROL_MODE);
            let target_peer_id = crate::avatar::peer_id_for_avatar_ptr(this).unwrap_or(0);
            let local_carrying = local_carrying_target_peer_id();
            let local_carried = local_carried_by_peer_id();
            let target_busy = is_peer_busy_in_carry(target_peer_id);
            let allowed = match cmd.as_str() {
                MP_CMD_PUSH => local_mode == 0 && target_mode == 0 && !target_busy,
                MP_CMD_HELP_UP => local_mode == 0 && target_mode != 0 && !target_busy,
                MP_CMD_EQUIP_HELD | MP_CMD_EQUIP_HELD_OPT => {
                    local_mode == 0 && find_held_wearable_item(local_char).is_some()
                }
                MP_CMD_OPEN_INV => can_open_remote_peer_inventory(
                    local_mode,
                    target_mode,
                    target_peer_id,
                    is_peer_hands_bound(target_peer_id),
                ),
                MP_CMD_CARRY_SHOULDER | MP_CMD_CARRY_FRONT => can_start_carry_remote_peer(
                    local_mode,
                    target_mode,
                    local_carrying,
                    local_carried,
                    target_peer_id,
                    target_busy,
                ),
                MP_CMD_CARRY_PUTDOWN => target_peer_id != 0 && local_carrying == target_peer_id,
                MP_CMD_STRIKE_CROP => crate::game_sync::can_strike_remote_peer_with_melee(
                    local_mode,
                    find_held_melee_weapon(local_char).is_some(),
                ),
                other => crate::game_sync::sit_melee::can_execute_wave2_peer_op(
                    other,
                    local_mode,
                    local_char,
                    target_peer_id,
                ),
            };
            return if allowed {
                UTIL_TER_TRUE
            } else {
                UTIL_TER_FALSE
            };
        }
    }

    let orig_addr = ORIG_CHAR_CAN_EXECUTE_OPERATION.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: FnCharCanExecuteOperation = core::mem::transmute(orig_addr);
        orig(this, operation, reason, method)
    } else {
        UTIL_TER_FALSE
    }
}

unsafe extern "C-unwind" fn detour_char_execute_operation(
    this: *mut Il2CppObject,
    operation: *mut Il2CppObject,
    method: *const MethodInfo,
) -> i32 {
    if let Some(cmd) = read_operation_command(operation) {
        if is_mp_peer_wheel_cmd(&cmd) {
            let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
            if is_outbound_sync_enabled()
                && is_protected_avatar_ptr(this)
                && is_unity_object_alive(this)
                && is_unity_object_alive(local_char)
                && this != local_char
            {
                if cmd == MP_CMD_EQUIP_HELD || cmd == MP_CMD_EQUIP_HELD_OPT {
                    let explicit_params = read_operation_template_params(operation);
                    return if equip_held_item_onto_peer(local_char, this, &explicit_params) {
                        play_local_operation_anim(
                            local_char,
                            ANIM_LAYER_SUFFIX_UPPER_BODY,
                            PEER_ACTION_ANIM_EQUIP,
                        );
                        OPERATION_STATE_SUCCESS
                    } else {
                        OPERATION_STATE_FAILURE
                    };
                }
                if cmd == MP_CMD_OPEN_INV {
                    let target_peer_id = crate::avatar::peer_id_for_avatar_ptr(this).unwrap_or(0);
                    let target_mode: i32 =
                        read_field(this, offsets::proto::character::instance::CONTROL_MODE);
                    if !is_peer_hands_bound(target_peer_id) && target_mode == 0 {
                        return OPERATION_STATE_FAILURE;
                    }
                    let mut show_ui: u8 = 1;
                    let mut args: [*mut c_void; 2] = [
                        this as *mut c_void,
                        (&mut show_ui as *mut u8).cast::<c_void>(),
                    ];
                    return if METHOD_CHAR_SET_CURRENT_CONTAINER
                        .invoke_instance(local_char, &mut args)
                        .is_ok()
                    {
                        push_local_event(LocalGameEvent::PeerInventoryOpened {
                            target_char_ptr: this as usize,
                        });
                        OPERATION_STATE_SUCCESS
                    } else {
                        OPERATION_STATE_FAILURE
                    };
                }
                if crate::game_sync::sit_melee::is_wave2_peer_wheel_cmd(&cmd) {
                    return if crate::game_sync::sit_melee::execute_wave2_peer_op(
                        &cmd, local_char, this,
                    ) {
                        OPERATION_STATE_SUCCESS
                    } else {
                        OPERATION_STATE_FAILURE
                    };
                }
                let action = match cmd.as_str() {
                    MP_CMD_PUSH => {
                        let dir = compute_peer_push_dir(local_char, this);
                        play_local_operation_anim(
                            local_char,
                            ANIM_LAYER_SUFFIX_UPPER_BODY,
                            PEER_ACTION_ANIM_PUSH,
                        );
                        PeerActionKind::Push {
                            dir,
                            impulse: DEFAULT_PEER_PUSH_IMPULSE,
                        }
                    }
                    MP_CMD_HELP_UP => {
                        play_local_operation_anim(
                            local_char,
                            ANIM_LAYER_SUFFIX_UPPER_BODY,
                            PEER_ACTION_ANIM_HELP_UP,
                        );
                        PeerActionKind::HelpStandUp
                    }
                    MP_CMD_CARRY_SHOULDER => {
                        let target_mode: i32 =
                            read_field(this, offsets::proto::character::instance::CONTROL_MODE);
                        if target_mode == 0 {
                            return OPERATION_STATE_FAILURE;
                        }
                        play_local_operation_anim(
                            local_char,
                            ANIM_LAYER_SUFFIX_FULL_BODY,
                            PEER_ACTION_ANIM_PICKUP_SHOULDER,
                        );
                        PeerActionKind::CarryStart {
                            style: CarryStyle::Shoulder,
                        }
                    }
                    MP_CMD_CARRY_FRONT => {
                        let target_mode: i32 =
                            read_field(this, offsets::proto::character::instance::CONTROL_MODE);
                        if target_mode == 0 {
                            return OPERATION_STATE_FAILURE;
                        }
                        play_local_operation_anim(
                            local_char,
                            ANIM_LAYER_SUFFIX_FULL_BODY,
                            PEER_ACTION_ANIM_PICKUP_FRONT,
                        );
                        PeerActionKind::CarryStart {
                            style: CarryStyle::Front,
                        }
                    }
                    MP_CMD_CARRY_PUTDOWN => {
                        let style = local_carrying_style().unwrap_or(CarryStyle::Shoulder);
                        play_local_carry_putdown_anim(local_char, style);
                        PeerActionKind::CarryStop
                    }
                    MP_CMD_STRIKE_CROP => {
                        let Some(held) = find_held_melee_weapon(local_char) else {
                            return OPERATION_STATE_FAILURE;
                        };
                        let _ = crate::game_sync::trigger_held_melee_strike_anim(local_char, held);
                        PeerActionKind::MeleeHit
                    }
                    _ => return OPERATION_STATE_FAILURE,
                };
                push_local_event(LocalGameEvent::PeerActionRequested {
                    target_char_ptr: this as usize,
                    action,
                });
                return OPERATION_STATE_SUCCESS;
            }
            return OPERATION_STATE_FAILURE;
        }
    }

    let orig_addr = ORIG_CHAR_EXECUTE_OPERATION.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: FnCharExecuteOperation = core::mem::transmute(orig_addr);
        orig(this, operation, method)
    } else {
        OPERATION_STATE_FAILURE
    }
}

unsafe extern "C-unwind" fn detour_action_manager_carry_putdown(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) -> u8 {
    if is_outbound_sync_enabled() && local_carrying_target_peer_id() != 0 {
        if let (Some(local_char), Some(style)) = (read_local_character(), local_carrying_style()) {
            play_local_carry_putdown_anim(local_char, style);
        }
        push_local_event(LocalGameEvent::CarryPutdownRequested);
        return 1;
    }
    let orig_addr = ORIG_ACTION_MANAGER_CARRY_PUTDOWN.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: FnActionManagerCarryPutdown = core::mem::transmute(orig_addr);
        orig(this, method)
    } else {
        0
    }
}

unsafe extern "C-unwind" fn detour_char_calculate_list_of_operations(
    this: *mut Il2CppObject,
    operable: *mut Il2CppObject,
    test_range: u8,
    operation_templates: *mut Il2CppObject,
    method: *const MethodInfo,
) -> *mut Il2CppObject {
    if is_outbound_sync_enabled() && is_local_player_ptr(this) && is_unity_object_alive(operable) {
        if is_protected_avatar_ptr(operable) {
            crate::avatar::refresh_equip_held_submenu_for_clone(this, operable);
        } else if operable != this
            && crate::game_sync::peer_ops_state::local_held_leash_target_peer() != 0
        {
            crate::avatar::ensure_world_operable_tie_leash_op(operable);
        }
    }
    let orig_addr = ORIG_CHAR_CALCULATE_LIST_OF_OPERATIONS.load(Ordering::Acquire);
    if orig_addr != 0 {
        let orig: FnCharCalculateListOfOperations = core::mem::transmute(orig_addr);
        orig(this, operable, test_range, operation_templates, method)
    } else {
        core::ptr::null_mut()
    }
}

pub(crate) fn action_anim_hook_targets() -> [GameplayHookTarget; 12] {
    [
        (
            "Proto.Operation::PlayAnimation",
            rvas::proto::operation::PLAY_ANIMATION,
            detour_operation_play_animation as *const () as *mut c_void,
            &ORIG_OPERATION_PLAY_ANIMATION,
        ),
        (
            "Proto.Character::PlayAnimationCoro",
            rvas::proto::character::PLAY_ANIMATION_CORO,
            detour_char_play_animation_coro as *const () as *mut c_void,
            &ORIG_CHAR_PLAY_ANIMATION_CORO,
        ),
        (
            "Proto.Character::AnimEvent",
            rvas::proto::character::ANIM_EVENT,
            detour_char_anim_event as *const () as *mut c_void,
            &ORIG_CHAR_ANIM_EVENT,
        ),
        (
            "Proto.OnAnimStateModifyCharacter::OnStateEnter",
            rvas::proto::on_anim_state_modify_character::ON_STATE_ENTER,
            detour_anim_modify_enter as *const () as *mut c_void,
            &ORIG_ANIM_MODIFY_ENTER,
        ),
        (
            "Proto.OnAnimStateModifyCharacter::OnStateExit",
            rvas::proto::on_anim_state_modify_character::ON_STATE_EXIT,
            detour_anim_modify_exit as *const () as *mut c_void,
            &ORIG_ANIM_MODIFY_EXIT,
        ),
        (
            "Proto.OnAnimStateEnter_SetRootMotion::OnStateEnter",
            rvas::proto::on_anim_state_enter_set_root_motion::ON_STATE_ENTER,
            detour_anim_root_motion_enter as *const () as *mut c_void,
            &ORIG_ANIM_ROOT_MOTION_ENTER,
        ),
        (
            "Proto.OnAnimStateExit_EnableCollisions::OnStateExit",
            rvas::proto::on_anim_state_exit_enable_collisions::ON_STATE_EXIT,
            detour_anim_collisions_exit as *const () as *mut c_void,
            &ORIG_ANIM_COLLISIONS_EXIT,
        ),
        (
            "RootMotion.Dynamics.PuppetMaster::OnLateUpdate",
            RVA_PUPPET_MASTER_ON_LATE_UPDATE,
            detour_puppet_master_on_late_update as *const () as *mut c_void,
            &ORIG_PUPPET_MASTER_ON_LATE_UPDATE,
        ),
        (
            "Proto.Character::CanExecuteOperation",
            rvas::proto::character::CAN_EXECUTE_OPERATION,
            detour_char_can_execute_operation as *const () as *mut c_void,
            &ORIG_CHAR_CAN_EXECUTE_OPERATION,
        ),
        (
            "Proto.Character::ExecuteOperation",
            rvas::proto::character::EXECUTE_OPERATION,
            detour_char_execute_operation as *const () as *mut c_void,
            &ORIG_CHAR_EXECUTE_OPERATION,
        ),
        (
            "Proto.ActionManager::CarryPutdown",
            RVA_ACTION_MANAGER_CARRY_PUTDOWN,
            detour_action_manager_carry_putdown as *const () as *mut c_void,
            &ORIG_ACTION_MANAGER_CARRY_PUTDOWN,
        ),
        (
            "Proto.Character::CalculateListOfOperations",
            RVA_CHAR_CALCULATE_LIST_OF_OPERATIONS,
            detour_char_calculate_list_of_operations as *const () as *mut c_void,
            &ORIG_CHAR_CALCULATE_LIST_OF_OPERATIONS,
        ),
    ]
}
