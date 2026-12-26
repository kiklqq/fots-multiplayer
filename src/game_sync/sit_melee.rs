//! Wave 1 helpers for furniture `CharacterSitState` change detection and 1-click Riding Crop
//! (`Proto.ItemMeleeWeapon`) strike execution (`#428` / `#431`).

use crate::avatar::{
    find_held_bio_injector, find_held_remote_controller, is_unity_object_alive,
    MP_CMD_INJECT_APHRODISIAC, MP_CMD_INJECT_SEDATIVE, MP_CMD_INJECT_STIMULANT, MP_CMD_PAIR_REMOTE,
};
use crate::game_sync::hooks::push_local_event;
use crate::game_sync::hooks_anim::{
    play_local_operation_anim, ANIM_LAYER_SUFFIX_UPPER_BODY, OFFSET_OP_TMPL_PARAM,
    PEER_ACTION_ANIM_HELP_UP, PEER_ACTION_ANIM_PUSH,
};
use crate::game_sync::items::{find_item_component, read_canonical_prefab_name};
use crate::game_sync::LocalGameEvent;
use crate::protocol::{CharacterSitState, InjectorMode};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppObject, Il2CppString as RawIl2CppString};
use fots_modloader_sdk::generated::TypeMeta;
use fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod;
use fots_modloader_sdk::il2cpp::{read_field, Il2CppList, Il2CppString};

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

/// Returns `true` if `cmd` is one of the Wave 2 Remote / Bio-Injector peer wheel verbs (`#448`).
#[inline]
pub fn is_wave2_peer_wheel_cmd(cmd: &str) -> bool {
    matches!(
        cmd,
        MP_CMD_PAIR_REMOTE
            | MP_CMD_INJECT_SEDATIVE
            | MP_CMD_INJECT_STIMULANT
            | MP_CMD_INJECT_APHRODISIAC
    )
}

/// Evaluate `CanExecuteOperation` eligibility for Wave 2 Remote / Bio-Injector peer wheel verbs.
///
/// # Safety
/// Must be called on the Unity main thread with a valid `local_char`.
pub unsafe fn can_execute_wave2_peer_op(
    cmd: &str,
    local_mode: i32,
    local_char: *mut Il2CppObject,
) -> bool {
    if local_mode != 0 {
        return false;
    }
    match cmd {
        MP_CMD_PAIR_REMOTE => find_held_remote_controller(local_char).is_some(),
        MP_CMD_INJECT_SEDATIVE | MP_CMD_INJECT_STIMULANT | MP_CMD_INJECT_APHRODISIAC => {
            find_held_bio_injector(local_char).is_some()
        }
        _ => false,
    }
}

/// Execute a Wave 2 Remote / Bio-Injector peer wheel verb, emitting the corresponding `LocalGameEvent`.
///
/// # Safety
/// Must be called on the Unity main thread with live `local_char` and `target_char`.
pub unsafe fn execute_wave2_peer_op(
    cmd: &str,
    local_char: *mut Il2CppObject,
    target_char: *mut Il2CppObject,
) -> bool {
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
        _ => false,
    }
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

/// Read a readable item label for a held melee weapon (`"riding crop"` fallback).
///
/// # Safety
/// Must be called on the Unity main thread with a valid or null `held_obj`.
pub unsafe fn read_held_melee_item_name(held_obj: *mut Il2CppObject) -> String {
    let (item_opt, _) = resolve_item_and_melee_ext(held_obj);
    if let Some(item) = item_opt {
        let name = read_canonical_prefab_name(item);
        if !name.trim().is_empty() {
            return name;
        }
    }
    "riding crop".to_string()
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
