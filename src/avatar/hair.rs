//! Hidden hair / eyebrow / eyelash attachment swapping via `Proto.ItemKit::Unpack` (`0x8142C0`).
//!
//! Never destroys or mutates clothing, footwear, or restraints.

use crate::avatar::clone_guards::{
    clear_item_persistence_flags, neutralize_nested_contents_recursive,
};
use crate::avatar::clone_traits::{
    allocate_empty_string_array, mark_item_scene_independent_raw, remove_and_destroy_item,
};
use crate::avatar::is_protected_avatar_ptr;
use crate::avatar::puppet::RVA_COLLIDER_SET_ENABLED;
use crate::avatar::read_actor_name;
use crate::game_sync::{
    METHOD_ITEM_KIT_UNPACK, METHOD_OBJECT_DESTROY, METHOD_OBJECT_INSTANTIATE_SINGLE,
};
use crate::suppress::{SuppressCategory, SuppressGuard};
use fots_modloader_il2cpp::Il2CppObject;
use fots_modloader_sdk::generated::{TypeMeta, offsets, rvas, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppArray, Il2CppList, read_field, write_value_field,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    Component, GameObject, is_unity_object_alive, read_unity_object_name,
};
use std::collections::HashSet;

const TYPE_UNITY_COLLIDER_HAIR: TypeMeta = TypeMeta {
    assembly: "UnityEngine.PhysicsModule.dll",
    namespace: "UnityEngine",
    name: "Collider",
    typedef_index: 16825,
};

static METHOD_COLLIDER_SET_ENABLED_HAIR: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_COLLIDER_HAIR,
    b"set_enabled\0",
    1,
    RVA_COLLIDER_SET_ENABLED,
    "UnityEngine.Collider::set_enabled",
);

/// Positive keywords identifying hair / scalp / eyebrow / eyelash hidden items and item kits.
const HAIR_FACE_KEYWORDS: &[&str] = &[
    "hair", "scalp", "eyebrow", "brow", "eyelash", "lash", "ponytail", "bangs", "braid", "pigtail",
    "fringe", "bun", "bob",
];

/// Negative keywords guaranteeing clothing, footwear, and restraints are NEVER removed or swapped.
const NON_HAIR_EXCLUSIONS: &[&str] = &[
    "shirt",
    "pants",
    "dress",
    "suit",
    "jumpsuit",
    "bra",
    "panties",
    "underwear",
    "shoe",
    "boot",
    "pump",
    "sock",
    "stocking",
    "glove",
    "arms",
    "jacket",
    "skirt",
    "uniform",
    "collar",
    "cuff",
    "gag",
    "blindfold",
    "rope",
    "tape",
    "chain",
    "restraint",
    "belt",
    "holster",
    "helmet",
    "glasses",
    "weapon",
    "gun",
    "key",
];

/// Returns `true` if an item or `ItemKit` name denotes hair, eyebrows, or eyelashes (never clothes).
pub fn is_hair_or_face_attachment_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if NON_HAIR_EXCLUSIONS.iter().any(|ex| lower.contains(ex)) {
        return false;
    }
    HAIR_FACE_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

pub(crate) unsafe fn clone_unity_object(
    obj: *mut Il2CppObject,
) -> Result<*mut Il2CppObject, String> {
    unsafe {
        let cloned = METHOD_OBJECT_INSTANTIATE_SINGLE.invoke_static_verified_rva(
            rvas::unity_engine::object::INSTANTIATE_A1.rva,
            &mut il2cpp_args![obj],
        )?;
        if is_unity_object_alive(cloned) {
            Ok(cloned)
        } else {
            Err("Object::Instantiate(Object) returned null/destroyed object".to_string())
        }
    }
}

unsafe fn entry_is_hidden_hair_or_face(entry: *mut Il2CppObject, kit_name_matches: bool) -> bool {
    unsafe {
        if entry.is_null() {
            return false;
        }
        let in_use: u8 = read_field(entry, offsets::proto::item_kit_entry::instance::IN_USE);
        if in_use == 0 {
            return false;
        }
        let item: *mut Il2CppObject =
            read_field(entry, offsets::proto::item_kit_entry::instance::ITEM);
        if !is_unity_object_alive(item) {
            return false;
        }
        let displayed: u8 = read_field(item, offsets::proto::item::instance::DISPLAYED_ON_SCREEN);
        if displayed != 0 {
            return false;
        }
        let item_name_ok = read_unity_object_name(item)
            .or_else(|| read_actor_name(item))
            .is_some_and(|n| is_hair_or_face_attachment_name(&n));
        item_name_ok || kit_name_matches
    }
}

unsafe fn classify_hair_item_kit(kit: *mut Il2CppObject) -> (bool, bool) {
    unsafe {
        if !is_unity_object_alive(kit) {
            return (false, false);
        }
        let kit_name_matches =
            read_unity_object_name(kit).is_some_and(|n| is_hair_or_face_attachment_name(&n));

        let items_ptr: *mut Il2CppObject =
            read_field(kit, offsets::proto::item_kit::instance::ITEMS);
        let Some(entries) = Il2CppArray::<*mut Il2CppObject>::from_raw(items_ptr) else {
            return (kit_name_matches, kit_name_matches);
        };

        let mut hair_count = 0usize;
        let mut non_hair_count = 0usize;
        for &entry in entries.as_slice() {
            if entry.is_null() {
                continue;
            }
            let in_use: u8 = read_field(entry, offsets::proto::item_kit_entry::instance::IN_USE);
            if in_use == 0 {
                continue;
            }
            let item: *mut Il2CppObject =
                read_field(entry, offsets::proto::item_kit_entry::instance::ITEM);
            if !is_unity_object_alive(item) {
                continue;
            }
            if entry_is_hidden_hair_or_face(entry, kit_name_matches) {
                hair_count += 1;
            } else {
                non_hair_count += 1;
            }
        }

        (hair_count > 0, hair_count > 0 && non_hair_count == 0)
    }
}

/// Disable `Operable.available (+0x308)` and every `UnityEngine.Collider` on hidden worn body-part
/// items (`displayedOnScreen == 0`, such as `Scalp`, hair, eyebrows, eyelashes) on a character so
/// `Character::DetectOperables` never surfaces `"Scalp"` or steals hover focus from the peer (`#229`).
///
/// Never touches visible clothing, footwear, or restraints (`displayedOnScreen != 0`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub(crate) unsafe fn suppress_hidden_item_operables(character: *mut Il2CppObject) -> usize {
    unsafe {
        if !is_unity_object_alive(character) {
            return 0;
        }
        let mut suppressed = 0usize;
        let mut visited = HashSet::new();
        visited.insert(character as usize);

        let mut suppress_item = |item: *mut Il2CppObject| {
            if !is_unity_object_alive(item) || !visited.insert(item as usize) {
                return;
            }
            let displayed: u8 =
                read_field(item, offsets::proto::item::instance::DISPLAYED_ON_SCREEN);
            if displayed != 0 {
                return;
            }
            write_value_field::<u8>(item, offsets::proto::operable::instance::AVAILABLE, 0);
            if let Some(item_go) = Component::game_object(item) {
                for col in
                    GameObject::get_components_in_children(item_go, TYPE_UNITY_COLLIDER_HAIR, true)
                {
                    let mut disabled: u8 = 0;
                    let _ = METHOD_COLLIDER_SET_ENABLED_HAIR.call1(col, &mut disabled);
                }
            }
            suppressed += 1;
        };

        let contents_ptr: *mut Il2CppObject =
            read_field(character, offsets::proto::item::instance::CONTENTS);
        if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) {
            for &item in list.as_slice() {
                suppress_item(item);
            }
        }
        if let Some(char_go) = Component::game_object(character) {
            for item in GameObject::get_components_in_children(char_go, types::proto::ITEM, true) {
                suppress_item(item);
            }
        }
        suppressed
    }
}

/// Swap hidden hair / eyebrow / eyelash worn items on `target_char` using `cloned_tmpl.initialItemKits`
/// without disturbing clothing or creating persistent items.
pub(crate) unsafe fn swap_hair_and_face_items(
    target_char: *mut Il2CppObject,
    cloned_tmpl: *mut Il2CppObject,
) -> (usize, usize) {
    unsafe {
        let _items_guard = SuppressGuard::enter(SuppressCategory::Items);
        let kits_ptr: *mut Il2CppObject = read_field(
            cloned_tmpl,
            offsets::proto::character_template::instance::INITIAL_ITEM_KITS,
        );
        let mut hair_kits: Vec<(*mut Il2CppObject, bool)> = Vec::new();
        if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(kits_ptr) {
            for &kit in list.as_slice() {
                let (has_hair, all_hair) = classify_hair_item_kit(kit);
                if has_hair {
                    hair_kits.push((kit, all_hair));
                }
            }
        }
        if hair_kits.is_empty() {
            return (0, 0);
        }

        let mut old_hair: Vec<*mut Il2CppObject> = Vec::new();
        let contents_ptr: *mut Il2CppObject =
            read_field(target_char, offsets::proto::item::instance::CONTENTS);
        if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) {
            for &item in list.as_slice() {
                if !is_unity_object_alive(item) {
                    continue;
                }
                let displayed: u8 =
                    read_field(item, offsets::proto::item::instance::DISPLAYED_ON_SCREEN);
                if displayed != 0 {
                    continue;
                }
                let matched = read_unity_object_name(item)
                    .or_else(|| read_actor_name(item))
                    .is_some_and(|n| is_hair_or_face_attachment_name(&n));
                if matched {
                    old_hair.push(item);
                }
            }
        }

        let empty_str_arr = allocate_empty_string_array();

        let mut removed_count = 0usize;
        for item in old_hair {
            remove_and_destroy_item(target_char, item, empty_str_arr);
            removed_count += 1;
        }

        let mut unpacked_count = 0usize;
        for (kit, all_hair) in hair_kits {
            let Ok(kit_clone) = clone_unity_object(kit) else {
                continue;
            };
            write_value_field::<u8>(
                kit_clone,
                offsets::proto::item_kit::instance::MAKE_NON_PERSISTENT,
                1,
            );

            let mut safe_to_unpack = all_hair;
            if !all_hair {
                // Mixed kit (hair/brows/lashes + clothes or other items): mask out every non-hair
                // entry on the cloned ItemKitEntry[] so ONLY hidden hair/face attachments unpack.
                let orig_items_ptr: *mut Il2CppObject =
                    read_field(kit, offsets::proto::item_kit::instance::ITEMS);
                let cloned_items_ptr: *mut Il2CppObject =
                    read_field(kit_clone, offsets::proto::item_kit::instance::ITEMS);
                if !cloned_items_ptr.is_null() && cloned_items_ptr != orig_items_ptr {
                    let kit_name_matches = read_unity_object_name(kit_clone)
                        .is_some_and(|n| is_hair_or_face_attachment_name(&n));
                    if let Some(entries) =
                        Il2CppArray::<*mut Il2CppObject>::from_raw(cloned_items_ptr)
                    {
                        let mut kept = 0usize;
                        for &entry in entries.as_slice() {
                            if entry.is_null() {
                                continue;
                            }
                            if entry_is_hidden_hair_or_face(entry, kit_name_matches) {
                                kept += 1;
                            } else {
                                write_value_field::<u8>(
                                    entry,
                                    offsets::proto::item_kit_entry::instance::IN_USE,
                                    0,
                                );
                            }
                        }
                        safe_to_unpack = kept > 0;
                    }
                }
            }

            if safe_to_unpack
                && METHOD_ITEM_KIT_UNPACK
                    .invoke_instance(kit_clone, &mut il2cpp_args![target_char])
                    .is_ok()
            {
                unpacked_count += 1;
            }
            let _ = METHOD_OBJECT_DESTROY.invoke_static(&mut il2cpp_args![kit_clone]);
        }

        let is_clone = is_protected_avatar_ptr(target_char);
        let contents_after: *mut Il2CppObject =
            read_field(target_char, offsets::proto::item::instance::CONTENTS);
        if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_after) {
            let mut visited = HashSet::new();
            for &item in list.as_slice() {
                if !is_unity_object_alive(item) || !visited.insert(item as usize) {
                    continue;
                }
                let displayed: u8 =
                    read_field(item, offsets::proto::item::instance::DISPLAYED_ON_SCREEN);
                if displayed == 0 {
                    clear_item_persistence_flags(item);
                    if is_clone {
                        let _ = mark_item_scene_independent_raw(item);
                    }
                    let _ = neutralize_nested_contents_recursive(item, &mut visited);
                }
            }
        }
        suppress_hidden_item_operables(target_char);

        (removed_count, unpacked_count)
    }
}
