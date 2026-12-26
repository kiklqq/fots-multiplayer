//! RAII clone-hazard guards for safely instantiating `localChar` without mutating Host state,
//! polluting `GameManager::characters` / save files, triggering `Guid Collision Detected`, or
//! throwing `Grove.Brain` `Slot::DestroyReader` NREs during `Object::Instantiate`.

use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, Il2CppString as RawIl2CppString};
use fots_modloader_sdk::generated::{TypeMeta, offsets};
use fots_modloader_sdk::il2cpp::{
    Il2CppDict, Il2CppList, read_field, write_ref_field, write_value_field,
};
use fots_modloader_sdk::unity::{GameObject, is_unity_object_alive};
use std::collections::HashSet;

/// Verified `GuidComponent` metadata & field offsets (`dump.cs` TypeDefIndex 1468).
pub const TYPE_GUID_COMPONENT: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "",
    name: "GuidComponent",
    typedef_index: 1468,
};
pub const OFFSET_GUID_COMPONENT_GUID: usize = 0x18;
pub const OFFSET_GUID_COMPONENT_SERIALIZED_GUID: usize = 0x28;

/// Verified `Grove.Brain` metadata & `slots` list offset (`dump.cs` TypeDefIndex 1570).
/// Temporarily zeroing `Brain.slots._size` (`+0x18`) during `Object::Instantiate` prevents
/// `Brain::Awake/Actor::Awake -> Brain::Init -> Brain::Shutdown -> Slot::DestroyReader` from
/// throwing NRE on cloned `Slot`s whose private `poolReaders` wasn't serialized (which previously
/// aborted `Item::Awake` before allocating `bodyOverrideAttachments (+0x450)` and `attachments
/// (+0x448)`, breaking `RemoveItem`/`SetOwner`/`UpdateBodyOverrideReferences`).
pub const TYPE_GROVE_BRAIN: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Grove",
    name: "Brain",
    typedef_index: 1570,
};
pub const OFFSET_BRAIN_SLOTS: usize = 0x68;
pub const OFFSET_LIST_SIZE: usize = 0x18;

struct SavedItemFlags {
    item: *mut Il2CppObject,
    is_persistent: u8,
    manual_id: u8,
    use_flag: u8,
}

/// Saved state for a single `GuidComponent` neutralized during `Object::Instantiate`.
/// Zeroing BOTH `guid (+0x18)` and `serializedGuid (+0x28)` stops `OnBeforeSerialize` from
/// re-writing `serializedGuid` from `guid`, eliminating all `Guid Collision Detected` warnings.
pub struct SavedGuidComponent {
    pub comp: *mut Il2CppObject,
    pub saved_guid: [u8; 16],
    pub saved_serialized_guid: *mut Il2CppObject,
}

/// Write a managed reference field via IL2CPP's GC write barrier when active, or raw pointer write
/// in offline unit tests where `Il2CppApi` is uninitialized.
pub(crate) unsafe fn write_ref_or_raw(
    obj: *mut Il2CppObject,
    offset: usize,
    value: *mut Il2CppObject,
) {
    unsafe {
        if Il2CppApi::get().is_some() {
            let _ = write_ref_field(obj, offset, value);
        } else {
            write_value_field::<*mut Il2CppObject>(obj, offset, value);
        }
    }
}

/// Clear `Persistent.isPersistent`, `Actor.manualId`, and `Actor.use` on a cloned/dummy item so it
/// never registers with `GameManager`, persists to saves, or collides with source UIDs.
#[inline]
pub(crate) unsafe fn clear_item_persistence_flags(item: *mut Il2CppObject) {
    unsafe {
        write_value_field::<u8>(item, offsets::proto::persistent::instance::IS_PERSISTENT, 0);
        write_value_field::<u8>(item, offsets::proto::actor::instance::MANUAL_ID, 0);
        write_value_field::<u8>(item, offsets::proto::actor::instance::USE, 0);
    }
}

/// Temporarily zero `guid (+0x18)` and `serializedGuid (+0x28)` on a `GuidComponent`, returning
/// its saved state for immediate restoration in [`restore_guid_component`].
///
/// # Safety
/// `comp` must point to a valid writable `GuidComponent` (at least `0x30` bytes).
pub unsafe fn neutralize_guid_component(comp: *mut Il2CppObject) -> SavedGuidComponent {
    unsafe {
        let saved_guid: [u8; 16] = read_field(comp, OFFSET_GUID_COMPONENT_GUID);
        let saved_serialized_guid: *mut Il2CppObject =
            read_field(comp, OFFSET_GUID_COMPONENT_SERIALIZED_GUID);
        write_value_field::<[u8; 16]>(comp, OFFSET_GUID_COMPONENT_GUID, [0u8; 16]);
        write_ref_or_raw(
            comp,
            OFFSET_GUID_COMPONENT_SERIALIZED_GUID,
            core::ptr::null_mut(),
        );
        SavedGuidComponent {
            comp,
            saved_guid,
            saved_serialized_guid,
        }
    }
}

/// Restore a previously neutralized `GuidComponent`.
///
/// # Safety
/// `saved.comp` must still point to the valid `GuidComponent` neutralized earlier.
pub unsafe fn restore_guid_component(saved: &SavedGuidComponent) {
    unsafe {
        if saved.comp.is_null() {
            return;
        }
        write_value_field::<[u8; 16]>(saved.comp, OFFSET_GUID_COMPONENT_GUID, saved.saved_guid);
        write_ref_or_raw(
            saved.comp,
            OFFSET_GUID_COMPONENT_SERIALIZED_GUID,
            saved.saved_serialized_guid,
        );
    }
}

/// Saved state for a single `Grove.Brain.slots` (`List<Slot>`) temporarily emptied during
/// `Object::Instantiate` so `Brain::Awake`/`Actor::Awake -> Brain::Init -> Shutdown` sees 0 slots
/// instead of throwing NRE in `Slot::DestroyReader` (allowing `Actor::Awake -> Item::Awake ->
/// Character::Awake` to finish cleanly and initialize `bodyOverrideAttachments (+0x450)`).
pub struct SavedBrainSlots {
    pub slots_list: *mut Il2CppObject,
    pub saved_size: i32,
}

/// Temporarily zero `Brain.slots._size (+0x18)` on a `Grove.Brain`, returning its saved state for
/// immediate restoration in [`restore_brain_slots`].
///
/// # Safety
/// `brain` must point to a valid writable `Grove.Brain` (at least `0x70` bytes) whose `slots`
/// pointer (if non-null) points to a valid `System.Collections.Generic.List<Slot>`.
pub unsafe fn neutralize_brain_slots(brain: *mut Il2CppObject) -> Option<SavedBrainSlots> {
    unsafe {
        if brain.is_null() {
            return None;
        }
        let slots_list: *mut Il2CppObject = read_field(brain, OFFSET_BRAIN_SLOTS);
        if slots_list.is_null() {
            return None;
        }
        let saved_size: i32 = read_field(slots_list, OFFSET_LIST_SIZE);
        write_value_field::<i32>(slots_list, OFFSET_LIST_SIZE, 0);
        Some(SavedBrainSlots {
            slots_list,
            saved_size,
        })
    }
}

/// Restore a previously neutralized `Grove.Brain.slots._size`.
///
/// # Safety
/// `saved.slots_list` must still point to the valid `List<Slot>` neutralized earlier.
pub unsafe fn restore_brain_slots(saved: &SavedBrainSlots) {
    unsafe {
        if saved.slots_list.is_null() {
            return;
        }
        write_value_field::<i32>(saved.slots_list, OFFSET_LIST_SIZE, saved.saved_size);
    }
}

unsafe fn collect_hierarchy_brains(
    root_go: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> Vec<*mut Il2CppObject> {
    unsafe {
        let mut seen = HashSet::new();
        let mut result = Vec::new();

        for comp in GameObject::get_components_in_children(root_go, TYPE_GROVE_BRAIN, true) {
            if seen.insert(comp as usize) {
                result.push(comp);
            }
        }

        if is_unity_object_alive(local_char) {
            let brains_ptr: *mut Il2CppObject =
                read_field(local_char, offsets::proto::actor::instance::BRAINS);
            if let Some(brains) =
                Il2CppDict::<*mut RawIl2CppString, *mut Il2CppObject>::from_raw(brains_ptr)
            {
                for (_, &brain) in brains.iter() {
                    if is_unity_object_alive(brain) && seen.insert(brain as usize) {
                        result.push(brain);
                    }
                }
            }
        }

        result
    }
}

unsafe fn collect_hierarchy_guid_components(
    root_go: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    saved_items: &[SavedItemFlags],
) -> Vec<*mut Il2CppObject> {
    unsafe {
        let mut seen = HashSet::new();
        let mut result = Vec::new();

        for comp in GameObject::get_components_in_children(root_go, TYPE_GUID_COMPONENT, true) {
            if seen.insert(comp as usize) {
                result.push(comp);
            }
        }

        // Fallback: also capture Persistent.cachedGuidComponent (+0x70) on localChar and worn items.
        for obj in core::iter::once(local_char).chain(saved_items.iter().map(|s| s.item)) {
            if !is_unity_object_alive(obj) {
                continue;
            }
            let cached_gc: *mut Il2CppObject = read_field(
                obj,
                offsets::proto::persistent::instance::CACHED_GUID_COMPONENT,
            );
            if is_unity_object_alive(cached_gc) && seen.insert(cached_gc as usize) {
                result.push(cached_gc);
            }
        }

        result
    }
}

unsafe fn suppress_nested_contents_recursive(
    container: *mut Il2CppObject,
    visited: &mut HashSet<usize>,
    saved_items: &mut Vec<SavedItemFlags>,
) {
    unsafe {
        let contents_ptr: *mut Il2CppObject =
            read_field(container, offsets::proto::item::instance::CONTENTS);
        let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) else {
            return;
        };
        for &item in list.as_slice() {
            if !is_unity_object_alive(item) || !visited.insert(item as usize) {
                continue;
            }
            let ip: u8 = read_field(item, offsets::proto::persistent::instance::IS_PERSISTENT);
            let mid: u8 = read_field(item, offsets::proto::actor::instance::MANUAL_ID);
            let uf: u8 = read_field(item, offsets::proto::actor::instance::USE);
            clear_item_persistence_flags(item);
            saved_items.push(SavedItemFlags {
                item,
                is_persistent: ip,
                manual_id: mid,
                use_flag: uf,
            });
            suppress_nested_contents_recursive(item, visited, saved_items);
        }
    }
}

/// Recursively neutralize persistence/UID/registration flags on all nested items inside
/// `container.contents`.
pub(crate) unsafe fn neutralize_nested_contents_recursive(
    container: *mut Il2CppObject,
    visited: &mut HashSet<usize>,
) -> usize {
    unsafe {
        let contents_ptr: *mut Il2CppObject =
            read_field(container, offsets::proto::item::instance::CONTENTS);
        let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) else {
            return 0;
        };
        let mut count = 0usize;
        for &item in list.as_slice() {
            if !is_unity_object_alive(item) || !visited.insert(item as usize) {
                continue;
            }
            clear_item_persistence_flags(item);
            count += 1;
            count += neutralize_nested_contents_recursive(item, visited);
        }
        count
    }
}

/// RAII drop guard that temporarily neutralizes clone-hazard fields on `localChar`, its worn
/// `Item.contents`, all `GuidComponent`s, and all `Grove.Brain` slot lists under `root_go` during
/// `UnityEngine.Object::Instantiate`, restoring every single one immediately on drop:
/// - `Persistent.isPersistent (+0x18) = 0` (prevents save-file pollution)
/// - `Actor.manualId (+0xC8) = 0` (prevents `Actor::Awake` duplicate `"sandy"` UID self-destruct)
/// - `Actor.use (+0xEC) = 0` (makes `GameManager::RegisterActor` early-return so clone never pollutes `gm->characters`)
/// - `GenericController.player (+0x4C0) = null` (prevents clone inheriting live `PlayerManager*`)
/// - `Character.mustBeControlledByPlayerIndex (+0x4C8) = -1` (prevents clone stealing `PlayerManager.character` & `Camera`)
/// - `Character.animatorControllerIsInstantiated (+0xCA8) = 0` (CRITICAL: prevents `clone_char.SetDefaultAOC()` from calling `Object::Destroy` on `localChar`'s shared live `AnimatorOverrideController`, which put `localChar` into T-Pose!)
/// - `Character.isControlledByPlayer (+0xEBB) = 0` (prevents clone thinking it is controlled by local player)
/// - `GuidComponent.{guid (+0x18), serializedGuid (+0x28)} = 0/null` (prevents `OnBeforeSerialize` copying source GUIDs and eliminates all `Guid Collision Detected` warnings)
/// - `Grove.Brain.slots._size (+0x18) = 0` (prevents `Slot::DestroyReader` NRE aborting `Actor::Awake -> Item::Awake`)
pub struct LocalCharCloneGuard {
    local_char: *mut Il2CppObject,
    saved_is_persistent: u8,
    saved_manual_id: u8,
    saved_use: u8,
    saved_player: *mut Il2CppObject,
    saved_must_be_controlled_by_player_index: i32,
    saved_animator_controller_is_instantiated: u8,
    saved_is_controlled_by_player: u8,
    saved_items: Vec<SavedItemFlags>,
    saved_guid_components: Vec<SavedGuidComponent>,
    saved_brain_slots: Vec<SavedBrainSlots>,
}

impl LocalCharCloneGuard {
    /// Save and temporarily overwrite the clone-hazard fields on `local_char` and worn items.
    ///
    /// # Safety
    /// `local_char` must point to a valid writable `Proto.Character` (at least `0xEC0` bytes)
    /// on the Unity main thread (or an aligned test buffer in unit tests).
    pub unsafe fn enter(local_char: *mut Il2CppObject) -> Result<Self, String> {
        unsafe { Self::enter_with_root(local_char, core::ptr::null_mut()) }
    }

    /// Same as [`Self::enter`], additionally neutralizing every `GuidComponent` and `Grove.Brain`
    /// under `root_go`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread with a valid writable `local_char` (and optional
    /// live `root_go`).
    pub unsafe fn enter_with_root(
        local_char: *mut Il2CppObject,
        root_go: *mut Il2CppObject,
    ) -> Result<Self, String> {
        unsafe {
            if local_char.is_null() {
                return Err("LocalCharCloneGuard::enter called on null localChar".to_string());
            }
            let saved_is_persistent: u8 = read_field(
                local_char,
                offsets::proto::persistent::instance::IS_PERSISTENT,
            );
            let saved_manual_id: u8 =
                read_field(local_char, offsets::proto::actor::instance::MANUAL_ID);
            let saved_use: u8 = read_field(local_char, offsets::proto::actor::instance::USE);
            let saved_player: *mut Il2CppObject = read_field(
                local_char,
                offsets::proto::generic_controller::instance::PLAYER,
            );
            let saved_must_be_controlled_by_player_index: i32 = read_field(
                local_char,
                offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX,
            );
            let saved_animator_controller_is_instantiated: u8 = read_field(
                local_char,
                offsets::proto::character::instance::ANIMATOR_CONTROLLER_IS_INSTANTIATED,
            );
            let saved_is_controlled_by_player: u8 = read_field(
                local_char,
                offsets::proto::character::instance::IS_CONTROLLED_BY_PLAYER,
            );

            clear_item_persistence_flags(local_char);
            write_ref_or_raw(
                local_char,
                offsets::proto::generic_controller::instance::PLAYER,
                core::ptr::null_mut(),
            );
            write_value_field::<i32>(
                local_char,
                offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX,
                -1,
            );
            write_value_field::<u8>(
                local_char,
                offsets::proto::character::instance::ANIMATOR_CONTROLLER_IS_INSTANTIATED,
                0,
            );
            write_value_field::<u8>(
                local_char,
                offsets::proto::character::instance::IS_CONTROLLED_BY_PLAYER,
                0,
            );

            let mut saved_items = Vec::new();
            let mut saved_guid_components = Vec::new();
            let mut saved_brain_slots = Vec::new();
            if is_unity_object_alive(local_char) && Il2CppApi::get().is_some() {
                let mut visited = HashSet::new();
                visited.insert(local_char as usize);
                suppress_nested_contents_recursive(local_char, &mut visited, &mut saved_items);

                for gc in collect_hierarchy_guid_components(root_go, local_char, &saved_items) {
                    saved_guid_components.push(neutralize_guid_component(gc));
                }
                for brain in collect_hierarchy_brains(root_go, local_char) {
                    if let Some(saved) = neutralize_brain_slots(brain) {
                        saved_brain_slots.push(saved);
                    }
                }
            }

            Ok(Self {
                local_char,
                saved_is_persistent,
                saved_manual_id,
                saved_use,
                saved_player,
                saved_must_be_controlled_by_player_index,
                saved_animator_controller_is_instantiated,
                saved_is_controlled_by_player,
                saved_items,
                saved_guid_components,
                saved_brain_slots,
            })
        }
    }
}

impl Drop for LocalCharCloneGuard {
    fn drop(&mut self) {
        for saved_bs in &self.saved_brain_slots {
            unsafe {
                restore_brain_slots(saved_bs);
            }
        }
        for saved_gc in &self.saved_guid_components {
            unsafe {
                restore_guid_component(saved_gc);
            }
        }
        for saved in &self.saved_items {
            if !saved.item.is_null() {
                unsafe {
                    write_value_field::<u8>(
                        saved.item,
                        offsets::proto::persistent::instance::IS_PERSISTENT,
                        saved.is_persistent,
                    );
                    write_value_field::<u8>(
                        saved.item,
                        offsets::proto::actor::instance::MANUAL_ID,
                        saved.manual_id,
                    );
                    write_value_field::<u8>(
                        saved.item,
                        offsets::proto::actor::instance::USE,
                        saved.use_flag,
                    );
                }
            }
        }
        if !self.local_char.is_null() {
            unsafe {
                write_value_field::<u8>(
                    self.local_char,
                    offsets::proto::persistent::instance::IS_PERSISTENT,
                    self.saved_is_persistent,
                );
                write_value_field::<u8>(
                    self.local_char,
                    offsets::proto::actor::instance::MANUAL_ID,
                    self.saved_manual_id,
                );
                write_value_field::<u8>(
                    self.local_char,
                    offsets::proto::actor::instance::USE,
                    self.saved_use,
                );
                write_ref_or_raw(
                    self.local_char,
                    offsets::proto::generic_controller::instance::PLAYER,
                    self.saved_player,
                );
                write_value_field::<i32>(
                    self.local_char,
                    offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX,
                    self.saved_must_be_controlled_by_player_index,
                );
                write_value_field::<u8>(
                    self.local_char,
                    offsets::proto::character::instance::ANIMATOR_CONTROLLER_IS_INSTANTIATED,
                    self.saved_animator_controller_is_instantiated,
                );
                write_value_field::<u8>(
                    self.local_char,
                    offsets::proto::character::instance::IS_CONTROLLED_BY_PLAYER,
                    self.saved_is_controlled_by_player,
                );
            }
        }
    }
}
