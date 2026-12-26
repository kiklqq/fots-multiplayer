//! Cloned dummy `Proto.CharacterModel` trait resting/freezing (calm breathing) and cloned
//! non-hair worn-item stripping so remote `PeerBody(peer_id)` clothes attach with zero duplicates.

use crate::avatar::clone_guards::{
    clear_item_persistence_flags, neutralize_nested_contents_recursive,
};
use crate::avatar::is_protected_avatar_ptr;
use crate::game_sync::{
    METHOD_ITEM_DO_DESTROY, METHOD_ITEM_REMOVE_ITEM, METHOD_OBJECT_DESTROY, TYPE_SYSTEM_STRING,
};
use crate::suppress::{SuppressCategory, SuppressGuard};
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject};
use fots_modloader_sdk::generated::{offsets, TypeMeta};
use fots_modloader_sdk::il2cpp::{read_field, resolve_class, write_value_field, Il2CppList};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    is_unity_object_alive, read_local_character, Behaviour, Component, GameObject,
};
use std::collections::HashSet;

/// Verified `MagicaCloth.MagicaMeshCloth` metadata (`dump.cs` Image 12 `MagicaCloth.dll`,
/// `TypeDefIndex: 11996`, `#417`/`#419`): disabled on remote clones so clothing renders cleanly
/// via `SkinnedMeshRenderer` without ceiling stretch / `teamId == -1` particle explosions while
/// keeping hair `MagicaBoneCloth` intact.
pub const TYPE_MAGICA_MESH_CLOTH: TypeMeta = TypeMeta {
    assembly: "MagicaCloth.dll",
    namespace: "MagicaCloth",
    name: "MagicaMeshCloth",
    typedef_index: 11996,
};

/// Verified `Proto.CharacterModel.allowChangingSkinMaterials` offset (`+0x35`, `dump.cs`).
pub const OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS: usize = 0x35;

/// Verified `Proto.Trait` field offsets (`dump.cs` TypeDefIndex 2783).
pub const OFFSET_TRAIT_VALUE: usize = 0x20;
pub const OFFSET_TRAIT_PREVIOUS_VALUE: usize = 0x24;
pub const OFFSET_TRAIT_FROZEN: usize = 0x50;

/// Verified `(offset, rested_value)` pairs for all 14 `Proto.Trait` fields on `Proto.CharacterModel`.
/// Setting `stamina = 1.0` and `pleasure/orgasm/afterglow/wetness/oil/sweat = 0.0` (with
/// `frozen = 1`) guarantees `GetBreathingSpeed()` and `GetBreathingStrength()` stay calmly rested.
pub const CHARACTER_MODEL_RESTED_TRAITS: &[(usize, f32)] = &[
    (0x50, 1.0),  // health
    (0x68, 1.0),  // willpower
    (0x70, 1.0),  // comfort
    (0x88, 1.0),  // stamina
    (0xA0, 1.0),  // focus
    (0xD0, 0.0),  // desire
    (0xD8, 0.0),  // pleasure
    (0xE0, 0.0),  // orgasm
    (0xE8, 0.0),  // afterglow
    (0xF0, 0.5),  // temperature (normal = 0.5)
    (0xF8, 1.0),  // balance
    (0x100, 0.0), // wetness
    (0x108, 0.0), // oil
    (0x110, 0.0), // sweat
];

/// Returns `true` if a cloned item in a remote dummy avatar's `Item.contents` should be stripped
/// so the remote peer's authoritative `PeerBody(peer_id)` clothes & restraints can attach cleanly
/// with zero duplicates.
///
/// Visible/equipment items (`displayed_on_screen == true`: clothes, underwear, footwear,
/// restraints, keys, inventory) are ALWAYS stripped; hidden attachments (`displayed_on_screen ==
/// false`: hair, eyebrows, eyelashes, internal body sub-meshes) are preserved here (and swapped
/// by `skin::apply_dummy_skin_and_appearance`).
#[inline]
pub const fn should_strip_cloned_dummy_item(displayed_on_screen: bool) -> bool {
    displayed_on_screen
}

/// Set a single `Proto.Trait` instance to `target_value` and freeze natural variation so it never
/// drifts on a cloned dummy avatar.
///
/// # Safety
/// `trait_ptr` must be null or point to a valid writable `Proto.Trait` (at least `0x54` bytes).
pub unsafe fn set_trait_rested_and_frozen(trait_ptr: *mut Il2CppObject, target_value: f32) {
    if trait_ptr.is_null() {
        return;
    }
    write_value_field::<f32>(trait_ptr, OFFSET_TRAIT_VALUE, target_value);
    write_value_field::<f32>(trait_ptr, OFFSET_TRAIT_PREVIOUS_VALUE, target_value);
    write_value_field::<u8>(trait_ptr, OFFSET_TRAIT_FROZEN, 1);
}

/// Reset and freeze all 14 `Proto.Trait` fields on `clone_model` to calm, rested defaults so
/// `CharacterModel::GetBreathingSpeed()` / `GetBreathingStrength()` never report 100% exhaustion.
///
/// Refuses to touch `clone_model` if it aliases `local_model`.
///
/// # Safety
/// Must be called on the Unity main thread (or with valid aligned test buffers).
pub unsafe fn reset_cloned_model_traits_to_rested(
    clone_model: *mut Il2CppObject,
    local_model: *mut Il2CppObject,
) -> usize {
    if clone_model.is_null() || (!local_model.is_null() && clone_model == local_model) {
        return 0;
    }
    let mut updated = 0usize;
    for &(off, val) in CHARACTER_MODEL_RESTED_TRAITS {
        let trait_ptr: *mut Il2CppObject = read_field(clone_model, off);
        if !trait_ptr.is_null() {
            set_trait_rested_and_frozen(trait_ptr, val);
            updated += 1;
        }
    }
    updated
}

unsafe fn collect_item_ptrs_recursive(container: *mut Il2CppObject, out: &mut HashSet<usize>) {
    if !is_unity_object_alive(container) {
        return;
    }
    let contents_ptr: *mut Il2CppObject =
        read_field(container, offsets::proto::item::instance::CONTENTS);
    let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) else {
        return;
    };
    for &item in list.as_slice() {
        if is_unity_object_alive(item) && out.insert(item as usize) {
            collect_item_ptrs_recursive(item, out);
        }
    }
}

/// Allocate a 0-length managed `System.String[]` for `Proto.Item::RemoveItem` calls.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub(crate) unsafe fn allocate_empty_string_array() -> *mut Il2CppObject {
    Il2CppApi::get()
        .and_then(|api| {
            resolve_class(TYPE_SYSTEM_STRING)
                .ok()
                .map(|cls| (api.il2cpp_array_new)(cls, 0))
        })
        .unwrap_or(core::ptr::null_mut())
}

/// Neutralize persistence flags on `item`, detach it from `owner` via `Item::RemoveItem`, and
/// destroy both the managed `Item` (`DoDestroy`) and its `GameObject` (`Object::Destroy`).
///
/// # Safety
/// Must be called on the Unity main thread under `SuppressCategory::Items`.
pub(crate) unsafe fn remove_and_destroy_item(
    owner: *mut Il2CppObject,
    item: *mut Il2CppObject,
    empty_str_arr: *mut Il2CppObject,
) {
    clear_item_persistence_flags(item);
    let _ = METHOD_ITEM_REMOVE_ITEM.invoke_instance(owner, &mut il2cpp_args![item, empty_str_arr]);
    let _ = METHOD_ITEM_DO_DESTROY.invoke_instance(item, &mut []);
    if let Some(go) = Component::game_object(item) {
        let _ = METHOD_OBJECT_DESTROY.invoke_static(&mut il2cpp_args![go]);
    }
}

/// Remove and destroy all cloned non-hair worn/inventory items (`displayedOnScreen != 0`) from
/// `clone_char` under `SuppressCategory::Items` so the remote peer's authoritative
/// `PeerBody(peer_id)` clothes and restraints attach cleanly without duplicates.
///
/// Defensively collects all of `local_char`'s item pointers first and refuses to touch any
/// aliased item pointer.
///
/// # Safety
/// Must be called on the Unity main thread with live, distinct `clone_char` and `local_char`.
pub(crate) unsafe fn strip_cloned_non_hair_items(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char) {
        return 0;
    }
    let _items_guard = SuppressGuard::enter(SuppressCategory::Items);

    let mut local_items = HashSet::new();
    if is_unity_object_alive(local_char) {
        collect_item_ptrs_recursive(local_char, &mut local_items);
    }

    let mut to_strip: Vec<*mut Il2CppObject> = Vec::new();
    let contents_ptr: *mut Il2CppObject =
        read_field(clone_char, offsets::proto::item::instance::CONTENTS);
    if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) {
        for &item in list.as_slice() {
            if !is_unity_object_alive(item) || local_items.contains(&(item as usize)) {
                continue;
            }
            let displayed: u8 =
                read_field(item, offsets::proto::item::instance::DISPLAYED_ON_SCREEN);
            if should_strip_cloned_dummy_item(displayed != 0) {
                to_strip.push(item);
            }
        }
    }

    if to_strip.is_empty() {
        return 0;
    }

    let empty_str_arr = allocate_empty_string_array();

    let mut stripped = 0usize;
    for item in to_strip {
        if !is_unity_object_alive(item) || local_items.contains(&(item as usize)) {
            continue;
        }
        let mut visited = HashSet::new();
        visited.insert(item as usize);
        let _ = neutralize_nested_contents_recursive(item, &mut visited);
        remove_and_destroy_item(clone_char, item, empty_str_arr);
        stripped += 1;
    }

    stripped
}

/// Write `Proto.Actor.sceneIndependent (+0xC9) = 1` on a valid writable `Proto.Actor`/`Item`
/// buffer (unit-testable helper for [`mark_item_scene_independent`], `#400`/`#402`).
///
/// # Safety
/// `item` must be null or point to a valid writable `Proto.Actor`/`Item` (at least `0xCA` bytes).
pub unsafe fn mark_item_scene_independent_raw(item: *mut Il2CppObject) -> bool {
    if item.is_null() {
        return false;
    }
    write_value_field::<u8>(item, offsets::proto::actor::instance::SCENE_INDEPENDENT, 1);
    true
}

/// Disable all `MagicaCloth.MagicaMeshCloth` (`TypeDefIndex: 11996`) components under `go`
/// (skipping any pointer aliased with `local_char`'s hierarchy) so remote clone clothing renders
/// cleanly via `SkinnedMeshRenderer` with zero ceiling stretch while preserving hair
/// `MagicaBoneCloth` (`#417` / `#419`).
unsafe fn disable_clone_mesh_cloth_under_go(
    go: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    if !is_unity_object_alive(go) {
        return 0;
    }
    let mut local_cloths: HashSet<usize> = HashSet::new();
    if is_unity_object_alive(local_char) {
        if let Some(local_go) = Component::game_object(local_char) {
            if local_go == go {
                return 0;
            }
            for c in GameObject::get_components_in_children(local_go, TYPE_MAGICA_MESH_CLOTH, true)
            {
                if !c.is_null() {
                    local_cloths.insert(c as usize);
                }
            }
        }
    }
    let mut disabled = 0usize;
    for c in GameObject::get_components_in_children(go, TYPE_MAGICA_MESH_CLOTH, true) {
        if is_unity_object_alive(c)
            && !local_cloths.contains(&(c as usize))
            && Behaviour::set_enabled(c, false).is_ok()
        {
            disabled += 1;
        }
    }
    disabled
}

/// Stamp `Proto.Actor.sceneIndependent (+0xC9) = 1` on a live `Proto.Item` attached to a remote
/// `clone_char` AND disable `MagicaCloth.MagicaMeshCloth` on both the item and its owning remote
/// clone (since `Attachment::Attach` re-parents worn cloth forms onto `clone_char`'s skeleton,
/// `#400` / `#402` / `#417` / `#419`).
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn mark_item_scene_independent(item: *mut Il2CppObject) -> bool {
    if !is_unity_object_alive(item) {
        return false;
    }
    let ok = mark_item_scene_independent_raw(item);
    let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
    if let Some(item_go) = Component::game_object(item) {
        let _ = disable_clone_mesh_cloth_under_go(item_go, local_char);
    }
    let owner: *mut Il2CppObject = read_field(item, offsets::proto::item::instance::CONTAINED_IN);
    if is_unity_object_alive(owner) && owner != local_char && is_protected_avatar_ptr(owner) {
        if let Some(owner_go) = Component::game_object(owner) {
            let _ = disable_clone_mesh_cloth_under_go(owner_go, local_char);
        }
    }
    ok
}

unsafe fn mark_contents_scene_independent_recursive(
    container: *mut Il2CppObject,
    local_items: &HashSet<usize>,
    visited: &mut HashSet<usize>,
) -> usize {
    if !is_unity_object_alive(container) {
        return 0;
    }
    let contents_ptr: *mut Il2CppObject =
        read_field(container, offsets::proto::item::instance::CONTENTS);
    let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) else {
        return 0;
    };
    let mut marked = 0usize;
    for &item in list.as_slice() {
        let addr = item as usize;
        if !is_unity_object_alive(item) || local_items.contains(&addr) || !visited.insert(addr) {
            continue;
        }
        if mark_item_scene_independent_raw(item) {
            marked += 1;
        }
        marked += mark_contents_scene_independent_recursive(item, local_items, visited);
    }
    marked
}

/// Recursively stamp `Proto.Actor.sceneIndependent (+0xC9) = 1` on every worn/contained item on
/// `clone_char` (strictly refusing to touch `local_char` or any item aliased with `local_char`),
/// guaranteeing clothes, restraints, and hair survive additive elevator deck unloads (`#400`/`#402`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char` distinct from `local_char`.
pub unsafe fn mark_clone_contents_scene_independent(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char) {
        return 0;
    }
    let mut local_items = HashSet::new();
    if is_unity_object_alive(local_char) {
        local_items.insert(local_char as usize);
        collect_item_ptrs_recursive(local_char, &mut local_items);
    }
    let mut visited = HashSet::new();
    visited.insert(clone_char as usize);
    let marked = mark_contents_scene_independent_recursive(clone_char, &local_items, &mut visited);
    if let Some(clone_go) = Component::game_object(clone_char) {
        let _ = disable_clone_mesh_cloth_under_go(clone_go, local_char);
    }
    marked
}
