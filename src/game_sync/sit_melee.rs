//! Wave 1 helpers for furniture `CharacterSitState` change detection and 1-click Riding Crop
//! (`Proto.ItemMeleeWeapon`) strike execution (`#428` / `#431`).

use crate::avatar::{
    MP_CMD_INJECT_APHRODISIAC, MP_CMD_INJECT_SEDATIVE, MP_CMD_INJECT_STIMULANT, MP_CMD_LEASH,
    MP_CMD_PAIR_REMOTE, MP_CMD_TAKE_LEASH, MP_CMD_TIE_LEASH_HERE, MP_CMD_UNLEASH,
    MP_CMD_YANK_LEASH, find_held_bio_injector, find_held_remote_controller,
    is_protected_avatar_ptr, is_unity_object_alive, peer_id_for_avatar_ptr,
};
use crate::controller::leash_table::DEFAULT_LEASH_LENGTH_M;
use crate::game_sync::hooks::{GameplayHookTarget, is_outbound_sync_enabled, push_local_event};
use crate::game_sync::hooks_anim::{
    ANIM_LAYER_SUFFIX_UPPER_BODY, METHOD_CHAR_GET_ITEMS_ON_OPERATOR, OFFSET_CHARACTER_OP_LEFT_HAND,
    OFFSET_CHARACTER_OP_RIGHT_HAND, OFFSET_ITEM_ATTACHMENT_TEMPLATES, OFFSET_OP_TMPL_COMMAND,
    OFFSET_OP_TMPL_PARAM, OFFSET_OPERABLE_OPERATIONS, PEER_ACTION_ANIM_HELP_UP,
    PEER_ACTION_ANIM_PUSH, is_non_wear_param, play_local_operation_anim, read_operation_command,
};
use crate::game_sync::items::{find_item_component, read_canonical_prefab_name};
use crate::game_sync::peer_ops_state::{
    can_leash_remote_peer, can_take_leash_on_clone, can_tie_leash_on_clone,
    can_unleash_remote_peer, can_yank_remote_peer, clamp_world_tie_pos, hook_leash_for_peer,
    hook_local_peer_id, local_held_leash_target_peer,
};
use crate::game_sync::{
    LocalGameEvent, get_component_transform, get_transform_position, read_local_character,
};
use crate::protocol::{CharacterSitState, InjectorMode, NetVec3, PeerActionKind};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppObject, Il2CppString as RawIl2CppString, MethodInfo};
use fots_modloader_sdk::generated::{MethodRva, TypeMeta, offsets};
use fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod;
use fots_modloader_sdk::il2cpp::{
    Il2CppArray, Il2CppList, Il2CppString, read_field, write_value_field,
};
use std::sync::atomic::{AtomicUsize, Ordering};

/// `Proto.ItemMeleeWeapon` (`dump.cs`, `TypeDefIndex: 2276`).
pub const TYPE_PROTO_ITEM_MELEE_WEAPON: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "ItemMeleeWeapon",
    typedef_index: 2276,
};

/// Verified `Proto.ItemExtension.item` (`+0x30`) & `additionalOperations` (`+0x38`) (`dump.cs`).
pub const OFFSET_ITEM_EXTENSION_ITEM: usize = 0x30;
pub const OFFSET_ITEM_EXTENSION_ADDITIONAL_OPS: usize = 0x38;

/// Verified non-ICF RVA for `Proto.ItemMeleeWeapon::Animate(string)` (`dump.cs`, `#428`).
pub const RVA_ITEM_MELEE_WEAPON_ANIMATE: usize = 0x817790;
/// Verified non-ICF RVA for `Proto.Operable::CanExecute(Operation, out string)` (`dump.cs`, `#459`).
pub const RVA_OPERABLE_CAN_EXECUTE: MethodRva = MethodRva {
    rva: 0x878EF0,
    arity: 3,
    icf_shared: false,
};
/// Verified non-ICF RVA for `Proto.Operation::Execute()` (`dump.cs`, `#459`).
pub const RVA_OPERATION_EXECUTE: MethodRva = MethodRva {
    rva: 0x886830,
    arity: 1,
    icf_shared: false,
};
/// Verified `Proto.Operation` field offsets (`dump.cs`, `TypeDefIndex: 2444`).
pub const OFFSET_OPERATION_OPERABLE: usize = 0x20;
pub const OFFSET_OPERATION_STATE: usize = 0x4C;
const UTIL_TER_FALSE: i32 = -1;
const UTIL_TER_TRUE: i32 = 1;
const OPERATION_STATE_SUCCESS: i32 = 2;
const OPERATION_STATE_FAILURE: i32 = 3;
const MAX_WORLD_TIE_DISTANCE_M: f32 = 3.0;

static ORIG_OPERABLE_CAN_EXECUTE: AtomicUsize = AtomicUsize::new(0);
static ORIG_OPERATION_EXECUTE: AtomicUsize = AtomicUsize::new(0);

type FnOperableCanExecute = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut Il2CppObject,
    *mut *mut RawIl2CppString,
    *const MethodInfo,
) -> i32;
type FnOperationExecute = unsafe extern "C-unwind" fn(*mut Il2CppObject, *const MethodInfo) -> i32;

static METHOD_ITEM_MELEE_WEAPON_ANIMATE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_ITEM_MELEE_WEAPON,
    b"Animate\0",
    1,
    RVA_ITEM_MELEE_WEAPON_ANIMATE,
    "Proto.ItemMeleeWeapon::Animate(string)",
);

/// Pure eligibility predicate for the 1-click `"Strike"` (`mp_strike_crop`) peer wheel verb.
#[inline]
pub fn can_strike_remote_peer_with_melee(local_mode: i32, has_held_melee: bool) -> bool {
    local_mode == 0 && has_held_melee
}

/// Returns `true` if `cmd` is a Wave 2 Remote / Bio-Injector or Wave 3 Co-Op Leash peer wheel verb.
#[inline]
pub fn is_wave2_peer_wheel_cmd(cmd: &str) -> bool {
    matches!(
        cmd,
        MP_CMD_PAIR_REMOTE
            | MP_CMD_INJECT_SEDATIVE
            | MP_CMD_INJECT_STIMULANT
            | MP_CMD_INJECT_APHRODISIAC
            | MP_CMD_LEASH
            | MP_CMD_UNLEASH
            | MP_CMD_YANK_LEASH
            | MP_CMD_TIE_LEASH_HERE
            | MP_CMD_TAKE_LEASH
    )
}

/// Evaluate `CanExecuteOperation` eligibility for Wave 2 Remote / Bio-Injector and Wave 3 Leash peer verbs.
///
/// # Safety
/// Must be called on the Unity main thread with valid `local_char` and `target_char`.
pub unsafe fn can_execute_wave2_peer_op(
    cmd: &str,
    local_mode: i32,
    local_char: *mut Il2CppObject,
    target_peer_id: u32,
) -> bool {
    unsafe {
        let local_pid = hook_local_peer_id();
        let existing_leash = hook_leash_for_peer(target_peer_id);
        match cmd {
            MP_CMD_PAIR_REMOTE => {
                local_mode == 0 && find_held_remote_controller(local_char).is_some()
            }
            MP_CMD_INJECT_SEDATIVE | MP_CMD_INJECT_STIMULANT | MP_CMD_INJECT_APHRODISIAC => {
                local_mode == 0 && find_held_bio_injector(local_char).is_some()
            }
            MP_CMD_LEASH => {
                can_leash_remote_peer(local_mode, local_pid, target_peer_id, existing_leash)
            }
            MP_CMD_UNLEASH => can_unleash_remote_peer(local_pid, existing_leash),
            MP_CMD_YANK_LEASH => can_yank_remote_peer(local_mode, local_pid, existing_leash),
            MP_CMD_TIE_LEASH_HERE => can_tie_leash_on_clone(local_mode, local_pid, existing_leash),
            MP_CMD_TAKE_LEASH => can_take_leash_on_clone(local_mode, local_pid, existing_leash),
            _ => false,
        }
    }
}

/// Execute a Wave 2 Remote / Bio-Injector or Wave 3 Leash peer wheel verb on a `clone_char`.
///
/// # Safety
/// Must be called on the Unity main thread with live `local_char` and `target_char`.
pub unsafe fn execute_wave2_peer_op(
    cmd: &str,
    local_char: *mut Il2CppObject,
    target_char: *mut Il2CppObject,
) -> bool {
    unsafe {
        match cmd {
            MP_CMD_PAIR_REMOTE => {
                if find_held_remote_controller(local_char).is_none() {
                    return false;
                }
                push_local_event(LocalGameEvent::RemotePaired {
                    target_char_ptr: target_char as usize,
                });
                true
            }
            MP_CMD_INJECT_SEDATIVE | MP_CMD_INJECT_STIMULANT | MP_CMD_INJECT_APHRODISIAC => {
                if find_held_bio_injector(local_char).is_none() {
                    return false;
                }
                let mode = match cmd {
                    MP_CMD_INJECT_SEDATIVE => InjectorMode::Sedative,
                    MP_CMD_INJECT_STIMULANT => InjectorMode::Stimulant,
                    _ => InjectorMode::Aphrodisiac,
                };
                play_local_operation_anim(
                    local_char,
                    ANIM_LAYER_SUFFIX_UPPER_BODY,
                    PEER_ACTION_ANIM_HELP_UP,
                );
                push_local_event(LocalGameEvent::InjectPeer {
                    target_char_ptr: target_char as usize,
                    mode,
                });
                true
            }
            MP_CMD_LEASH => {
                play_local_operation_anim(
                    local_char,
                    ANIM_LAYER_SUFFIX_UPPER_BODY,
                    PEER_ACTION_ANIM_HELP_UP,
                );
                push_local_event(LocalGameEvent::PeerActionRequested {
                    target_char_ptr: target_char as usize,
                    action: PeerActionKind::LeashStart {
                        max_length_m: DEFAULT_LEASH_LENGTH_M,
                    },
                });
                true
            }
            MP_CMD_UNLEASH => {
                play_local_operation_anim(
                    local_char,
                    ANIM_LAYER_SUFFIX_UPPER_BODY,
                    PEER_ACTION_ANIM_HELP_UP,
                );
                push_local_event(LocalGameEvent::PeerActionRequested {
                    target_char_ptr: target_char as usize,
                    action: PeerActionKind::LeashStop,
                });
                true
            }
            MP_CMD_YANK_LEASH => {
                play_local_operation_anim(
                    local_char,
                    ANIM_LAYER_SUFFIX_UPPER_BODY,
                    PEER_ACTION_ANIM_PUSH,
                );
                push_local_event(LocalGameEvent::PeerActionRequested {
                    target_char_ptr: target_char as usize,
                    action: PeerActionKind::LeashYank,
                });
                true
            }
            MP_CMD_TIE_LEASH_HERE => {
                let local_pos = get_component_transform(local_char)
                    .and_then(|tf| get_transform_position(tf))
                    .map(NetVec3::from)
                    .unwrap_or(NetVec3::ZERO);
                let tie_pos = NetVec3::new(local_pos.x, local_pos.y + 1.0, local_pos.z);
                play_local_operation_anim(
                    local_char,
                    ANIM_LAYER_SUFFIX_UPPER_BODY,
                    PEER_ACTION_ANIM_HELP_UP,
                );
                push_local_event(LocalGameEvent::PeerActionRequested {
                    target_char_ptr: target_char as usize,
                    action: PeerActionKind::LeashTieAt { pos: tie_pos },
                });
                true
            }
            MP_CMD_TAKE_LEASH => {
                let target_pid = peer_id_for_avatar_ptr(target_char).unwrap_or(0);
                let max_length_m = hook_leash_for_peer(target_pid)
                    .map(|e| e.max_length_m)
                    .unwrap_or(DEFAULT_LEASH_LENGTH_M);
                play_local_operation_anim(
                    local_char,
                    ANIM_LAYER_SUFFIX_UPPER_BODY,
                    PEER_ACTION_ANIM_HELP_UP,
                );
                push_local_event(LocalGameEvent::PeerActionRequested {
                    target_char_ptr: target_char as usize,
                    action: PeerActionKind::LeashStart { max_length_m },
                });
                true
            }
            _ => false,
        }
    }
}

unsafe extern "C-unwind" fn detour_operable_can_execute(
    this: *mut Il2CppObject,
    operation: *mut Il2CppObject,
    reason: *mut *mut RawIl2CppString,
    method: *const MethodInfo,
) -> i32 {
    unsafe {
        if !is_protected_avatar_ptr(this)
            && read_operation_command(operation).as_deref() == Some(MP_CMD_TIE_LEASH_HERE)
        {
            let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
            if is_unity_object_alive(this)
                && is_unity_object_alive(local_char)
                && this != local_char
            {
                let local_mode: i32 = read_field(
                    local_char,
                    offsets::proto::character::instance::CONTROL_MODE,
                );
                if local_mode == 0 && local_held_leash_target_peer() != 0 {
                    return UTIL_TER_TRUE;
                }
            }
            return UTIL_TER_FALSE;
        }
        let orig_addr = ORIG_OPERABLE_CAN_EXECUTE.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnOperableCanExecute = core::mem::transmute(orig_addr);
            orig(this, operation, reason, method)
        } else {
            UTIL_TER_FALSE
        }
    }
}

unsafe extern "C-unwind" fn detour_operation_execute(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) -> i32 {
    unsafe {
        if !this.is_null() && read_operation_command(this).as_deref() == Some(MP_CMD_TIE_LEASH_HERE)
        {
            let operable: *mut Il2CppObject = read_field(this, OFFSET_OPERATION_OPERABLE);
            if is_unity_object_alive(operable) && !is_protected_avatar_ptr(operable) {
                let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
                let held_target = local_held_leash_target_peer();
                if is_outbound_sync_enabled()
                    && held_target != 0
                    && is_unity_object_alive(local_char)
                    && operable != local_char
                {
                    let local_pos = get_component_transform(local_char)
                        .and_then(|tf| get_transform_position(tf))
                        .map(NetVec3::from)
                        .unwrap_or(NetVec3::ZERO);
                    let op_pos = get_component_transform(operable)
                        .and_then(|tf| get_transform_position(tf))
                        .map(NetVec3::from)
                        .unwrap_or(local_pos);
                    let raw_tie = clamp_world_tie_pos(local_pos, op_pos, MAX_WORLD_TIE_DISTANCE_M);
                    let tie_pos =
                        NetVec3::new(raw_tie.x, raw_tie.y.max(local_pos.y + 0.5), raw_tie.z);
                    play_local_operation_anim(
                        local_char,
                        ANIM_LAYER_SUFFIX_UPPER_BODY,
                        PEER_ACTION_ANIM_HELP_UP,
                    );
                    push_local_event(LocalGameEvent::TieHeldLeashAt {
                        target_peer_id: held_target,
                        pos: tie_pos,
                    });
                    write_value_field(this, OFFSET_OPERATION_STATE, OPERATION_STATE_SUCCESS);
                    return OPERATION_STATE_SUCCESS;
                }
                return OPERATION_STATE_FAILURE;
            }
        }
        let orig_addr = ORIG_OPERATION_EXECUTE.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnOperationExecute = core::mem::transmute(orig_addr);
            orig(this, method)
        } else {
            OPERATION_STATE_FAILURE
        }
    }
}

pub(crate) fn world_leash_hook_targets() -> [GameplayHookTarget; 2] {
    [
        (
            "Proto.Operable::CanExecute",
            RVA_OPERABLE_CAN_EXECUTE,
            detour_operable_can_execute as *const () as *mut c_void,
            &ORIG_OPERABLE_CAN_EXECUTE,
        ),
        (
            "Proto.Operation::Execute",
            RVA_OPERATION_EXECUTE,
            detour_operation_execute as *const () as *mut c_void,
            &ORIG_OPERATION_EXECUTE,
        ),
    ]
}

/// Returns `true` when two `Option<CharacterSitState>` samples differ meaningfully (handling
/// floating-point jitter in `speed` and `variations`).
pub fn sit_state_changed(prev: Option<CharacterSitState>, cur: Option<CharacterSitState>) -> bool {
    match (prev, cur) {
        (None, None) => false,
        (Some(_), None) | (None, Some(_)) => true,
        (Some(a), Some(b)) => {
            if a.sitting_id != b.sitting_id || a.mirror != b.mirror {
                return true;
            }
            if (a.speed - b.speed).abs() > 0.01 {
                return true;
            }
            a.variations
                .iter()
                .zip(b.variations.iter())
                .any(|(x, y)| (x - y).abs() > 0.01)
        }
    }
}

/// Resolve `(item_obj, melee_ext_obj)` from the pointer returned by `find_held_melee_weapon`
/// (accepts either a `Proto.Item` or a `Proto.ItemMeleeWeapon` component cleanly).
unsafe fn resolve_item_and_melee_ext(
    held_obj: *mut Il2CppObject,
) -> (Option<*mut Il2CppObject>, Option<*mut Il2CppObject>) {
    unsafe {
        if !is_unity_object_alive(held_obj) {
            return (None, None);
        }
        if let Some(ext) = find_item_component(held_obj, TYPE_PROTO_ITEM_MELEE_WEAPON) {
            return (Some(held_obj), Some(ext));
        }
        // Otherwise `held_obj` may already be the `ItemMeleeWeapon` `ItemExtension` component.
        let owner_item: *mut Il2CppObject = read_field(held_obj, OFFSET_ITEM_EXTENSION_ITEM);
        if is_unity_object_alive(owner_item) {
            (Some(owner_item), Some(held_obj))
        } else {
            (Some(held_obj), None)
        }
    }
}

/// Read a readable item label for a held melee weapon (`"riding crop"` fallback).
///
/// # Safety
/// Must be called on the Unity main thread with a valid or null `held_obj`.
pub unsafe fn read_held_melee_item_name(held_obj: *mut Il2CppObject) -> String {
    unsafe {
        let (item_opt, _) = resolve_item_and_melee_ext(held_obj);
        if let Some(item) = item_opt {
            let name = read_canonical_prefab_name(item);
            if !name.trim().is_empty() {
                return name;
            }
        }
        "riding crop".to_string()
    }
}

/// Trigger the held `ItemMeleeWeapon`'s strike animation on `local_char` (preferring
/// `ItemMeleeWeapon::Animate(expr)` from its configured `additionalOperations`, with fallback
/// to an upper-body swing anim) and return the weapon's prefab name for auto-`/me`.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn trigger_held_melee_strike_anim(
    local_char: *mut Il2CppObject,
    held_obj: *mut Il2CppObject,
) -> String {
    unsafe {
        let (item_opt, ext_opt) = resolve_item_and_melee_ext(held_obj);
        let label = item_opt
            .map(|i| read_canonical_prefab_name(i))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "riding crop".to_string());

        let mut animated = false;
        if let Some(ext) = ext_opt {
            let ops_list: *mut Il2CppObject = read_field(ext, OFFSET_ITEM_EXTENSION_ADDITIONAL_OPS);
            if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(ops_list) {
                for &tmpl in list.as_slice() {
                    if !is_unity_object_alive(tmpl) {
                        continue;
                    }
                    let param_raw: *mut RawIl2CppString = read_field(tmpl, OFFSET_OP_TMPL_PARAM);
                    let Some(expr_name) = Il2CppString::from_raw(param_raw)
                        .map(|s| s.to_rust_string().trim().to_string())
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    if let Ok(managed) = Il2CppString::new(&expr_name) {
                        let mut args: [*mut c_void; 1] = [managed.as_ptr() as *mut c_void];
                        if METHOD_ITEM_MELEE_WEAPON_ANIMATE
                            .invoke_instance(ext, &mut args)
                            .is_ok()
                        {
                            animated = true;
                            break;
                        }
                    }
                }
            }
        }
        if !animated && is_unity_object_alive(local_char) {
            play_local_operation_anim(
                local_char,
                ANIM_LAYER_SUFFIX_UPPER_BODY,
                PEER_ACTION_ANIM_PUSH,
            );
        }
        label
    }
}

/// Returns `true` if `item` is a scripted handheld device (Remote Controller or Bio-Injector)
/// that must never be offered as a wearable `"Put on"` item on a remote peer (`#491`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Item` pointer.
pub(crate) unsafe fn is_excluded_device_wearable_item(item: *mut Il2CppObject) -> bool {
    unsafe {
        let prefab = read_canonical_prefab_name(item);
        let obj_name =
            crate::game_sync::il2cpp_ops::read_unity_object_name(item).unwrap_or_default();
        crate::avatar::is_excluded_device_wearable_name(&prefab)
            || crate::avatar::is_excluded_device_wearable_name(&obj_name)
    }
}

unsafe fn is_wearable_item(item: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(item)
            || read_field::<u8>(item, offsets::proto::actor::instance::MARKED_FOR_DESTROY) != 0
            || is_excluded_device_wearable_item(item)
        {
            return false;
        }
        let templates_ptr: *mut Il2CppObject = read_field(item, OFFSET_ITEM_ATTACHMENT_TEMPLATES);
        Il2CppArray::<*mut Il2CppObject>::from_raw(templates_ptr)
            .is_some_and(|arr| !arr.as_slice().is_empty())
    }
}

/// Find a wearable `Proto.Item` currently held in `local_char`'s right or left hand.
pub(crate) unsafe fn find_held_wearable_item(
    local_char: *mut Il2CppObject,
) -> Option<*mut Il2CppObject> {
    unsafe {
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
}

/// Resolve the cleanest wear attachment params for `item` by inspecting its own `"add"`
/// `OperationTemplate[]` (`Operable.operations +0x368`) entries (e.g. `["mouth"]`/`["neck"]`/
/// `["back"]`/`["body"]`), falling back to `["body"]`.
pub(crate) unsafe fn resolve_wear_params_for_item(item: *mut Il2CppObject) -> Vec<String> {
    unsafe {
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
}

/// Prepare dynamic MP ActionWheel templates on root wheel open (`override_templates.is_null()`).
///
/// Skipping rebuild when `!override_templates.is_null()` preserves `parentTemplate.children`
/// pointers sitting on `actionWheel.stack` while drilling into multi-level submenus (`#524`/`#525`).
///
/// # Safety
/// Must be called on the Unity main thread inside `Character::CalculateListOfOperations`.
pub(crate) unsafe fn prepare_root_wheel_operations(
    local_char: *mut Il2CppObject,
    operable: *mut Il2CppObject,
    override_templates: *mut Il2CppObject,
) {
    unsafe {
        if !override_templates.is_null() || !is_unity_object_alive(operable) {
            return;
        }
        if crate::avatar::is_protected_avatar_ptr(operable) {
            crate::avatar::refresh_equip_held_submenu_for_clone(local_char, operable);
        } else if operable != local_char && local_held_leash_target_peer() != 0 {
            crate::avatar::ensure_world_operable_tie_leash_op(operable);
        }
    }
}
