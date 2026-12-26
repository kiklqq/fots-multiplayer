//! Phase 2 `TargetRef` encode/decode and authoritative Unity receiver application for dynamic
//! spawns, destruction, `Item::SetOwner` (including atomic `replaceOnOwnerChange`), `ItemLock`,
//! `ItemRestraint`, `Item::SetQuantity`, and loose world physics items.
//!
//! All Unity/Proto invocations execute strictly via `il2cpp_runtime_invoke` under `SuppressGuard`.

use crate::avatar::{RemoteAvatarRegistry, is_unity_object_alive};
use crate::game_sync::il2cpp_ops::{
    get_component_game_object, get_component_transform, get_rigidbody_velocity,
    get_transform_position, get_transform_rotation, read_local_character, set_game_object_active,
    set_transform_position, set_transform_rotation,
};
pub use crate::game_sync::items_prefab::{
    LiveSpawnState, canonical_item_key, normalize_prefab_name, prefab_names_match,
    read_canonical_prefab_name, resolve_live_drop_pose, resolve_live_spawn_state,
};
use crate::game_sync::items_prefab::{find_item_template_by_prefab, read_item_prefab_field};
use crate::game_sync::methods::{
    METHOD_GAME_OBJECT_GET_COMPONENT, METHOD_RIGIDBODY_SET_IS_KINEMATIC,
};
use crate::game_sync::methods_items::{
    COLLISION_DETECTION_MODE_CONTINUOUS, METHOD_BLEND_SHAPES_REBUILD,
    METHOD_CHARACTER_SET_CURRENT_RESTRAINT, METHOD_GAME_MANAGER_INSTANTIATE_ITEM,
    METHOD_GAME_MANAGER_INSTANTIATE_ITEM_GO, METHOD_GAME_MANAGER_INSTANTIATE_PERSISTENT,
    METHOD_GAME_MANAGER_INSTANTIATE_PREFAB, METHOD_ITEM_COPY, METHOD_ITEM_DROP_AT,
    METHOD_ITEM_IS_CHARACTER, METHOD_ITEM_LOCK_LOCK, METHOD_ITEM_RECALCULATE_IK_TARGETS,
    METHOD_ITEM_RECALCULATE_PHYSIC_CONSTRAINTS, METHOD_ITEM_REMOVE_ATTACHMENT_AT,
    METHOD_ITEM_RESET_BODY_OVERRIDE_LAYERS_WEIGHTS, METHOD_ITEM_RESET_PHYSIC_CONSTRAINTS,
    METHOD_ITEM_RESTRAINT_SET_SECURITY, METHOD_ITEM_SET_OWNER, METHOD_ITEM_SET_QUANTITY,
    METHOD_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT, METHOD_ITEM_UPDATE_BODY_OVERRIDE_REFS,
    METHOD_PERSISTENT_DO_DESTROY, METHOD_RIGIDBODY_GET_ANGULAR_VELOCITY,
    METHOD_RIGIDBODY_IS_SLEEPING, METHOD_RIGIDBODY_MOVE_POSITION, METHOD_RIGIDBODY_MOVE_ROTATION,
    METHOD_RIGIDBODY_SET_ANGULAR_VELOCITY, METHOD_RIGIDBODY_SET_COLLISION_DETECTION_MODE,
    METHOD_RIGIDBODY_SET_USE_GRAVITY, METHOD_RIGIDBODY_SET_VELOCITY, METHOD_RIGIDBODY_SLEEP,
    build_managed_string_array, game_object_scene_handle, lookup_actor_by_guid,
    rebuild_character_postures_after_detach, stamp_canonical_guid,
};
pub use crate::game_sync::methods_items::{
    hide_orphaned_locked_forms, should_hide_orphaned_lock_go, should_purge_character_attachment,
};
use crate::game_sync::{RawGuid, SceneSyncBridge};
use crate::plugin::log_warn_host;
use crate::protocol::{
    ItemLockSyncData, ItemOwnerSyncData, ItemQuantitySyncData, ItemSecuritySyncData,
    LooseItemTransformData, NetQuat, NetVec3, PersistentGuid, SpawnEntityData, TargetRef,
};
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use core::mem::size_of;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, Quaternion, Vector3};
use fots_modloader_sdk::generated::{offsets, types};
use fots_modloader_sdk::il2cpp::{
    Il2CppArray, Il2CppList, Il2CppString, Il2CppType, read_field, write_ref_field,
    write_value_field,
};
use fots_modloader_sdk::unity::GameManager;

/// Offset of `GuidComponent.guid` (`private Guid guid`, verified `dump.cs` L50019).
const OFFSET_GUID_COMPONENT_GUID: usize = 0x18;

/// Offset of `GuidComponent.serializedGuid` (`[SerializeField] private byte[]`, verified `dump.cs` L50021).
const OFFSET_GUID_COMPONENT_SERIALIZED_GUID: usize = 0x28;

/// Verified `Proto.Item` / `Proto.Attachment` / `Proto.ItemLock` / `Proto.Character` offsets (`dump.cs`).
pub const OFFSET_ITEM_ATTACHMENT: usize = 0x440;
pub const OFFSET_ITEM_CONTAINED_ATTACHMENTS: usize = 0x448;
pub const OFFSET_ITEM_BODY_OVERRIDE_ATTACHMENTS: usize = 0x450;
pub const OFFSET_ATTACHMENT_ACTIVE: usize = 0x10;
pub const OFFSET_ATTACHMENT_ITEM: usize = 0x18;
pub const OFFSET_ATTACHMENT_FORMS: usize = 0x38;
pub const OFFSET_ITEM_LOCK_OBJECTS_WHEN_LOCKED: usize = 0x60;
pub const OFFSET_ITEM_LOCK_OBJECTS_WHEN_UNLOCKED: usize = 0x68;
pub const OFFSET_CHARACTER_STANCE: usize = 0x660;
pub const OFFSET_CHARACTER_CURRENT_RESTRAINT: usize = 0x670;
pub const OFFSET_CHARACTER_BLEND_SHAPES_CONTROLLER: usize = 0x840;
pub const OFFSET_BLEND_SHAPES_WRAPPERS: usize = 0x38;
pub const OFFSET_BLEND_SHAPES_SMR_BODY: usize = 0x50;
pub const OFFSET_CHARACTER_MODEL_BODY: usize = 0x28;
/// `Proto.BodyOverrideZone.Arms = 3`.
pub const BODY_OVERRIDE_ZONE_ARMS: usize = 3;

/// RAII guard that temporarily nulls `GuidComponent.{guid, serializedGuid}` and worn-state
/// references on a template `Proto.Item` during cloning so `OnBeforeSerialize` never repopulates a
/// duplicate GUID, the clone starts cleanly unowned with zero `Guid Collision`, and the original
/// item is immediately restored on `Drop`.
struct ItemCloneGuard {
    template_item: *mut Il2CppObject,
    guid_comp: *mut Il2CppObject,
    saved_guid: RawGuid,
    saved_serialized_guid: *mut Il2CppObject,
    saved_contained_in: *mut Il2CppObject,
    saved_cached_is_owned: u8,
    saved_contents: *mut Il2CppObject,
    saved_attachment: *mut Il2CppObject,
    saved_contained_attachments: *mut Il2CppObject,
}

impl ItemCloneGuard {
    unsafe fn enter(template_item: *mut Il2CppObject) -> Self {
        unsafe {
            let guid_comp: *mut Il2CppObject = read_field(
                template_item,
                offsets::proto::persistent::instance::CACHED_GUID_COMPONENT,
            );
            let (saved_guid, saved_serialized_guid) = if is_unity_object_alive(guid_comp) {
                let prev_guid: RawGuid = read_field(guid_comp, OFFSET_GUID_COMPONENT_GUID);
                let prev_bytes: *mut Il2CppObject =
                    read_field(guid_comp, OFFSET_GUID_COMPONENT_SERIALIZED_GUID);
                write_value_field(guid_comp, OFFSET_GUID_COMPONENT_GUID, RawGuid::default());
                let _ = write_ref_field(
                    guid_comp,
                    OFFSET_GUID_COMPONENT_SERIALIZED_GUID,
                    core::ptr::null_mut(),
                );
                (prev_guid, prev_bytes)
            } else {
                (RawGuid::default(), core::ptr::null_mut())
            };

            let saved_contained_in: *mut Il2CppObject =
                read_field(template_item, offsets::proto::item::instance::CONTAINED_IN);
            let saved_cached_is_owned: u8 = read_field(
                template_item,
                offsets::proto::item::instance::CACHED_IS_OWNED,
            );
            let saved_contents: *mut Il2CppObject =
                read_field(template_item, offsets::proto::item::instance::CONTENTS);
            let saved_attachment: *mut Il2CppObject =
                read_field(template_item, offsets::proto::item::instance::ATTACHMENT);
            let saved_contained_attachments: *mut Il2CppObject = read_field(
                template_item,
                offsets::proto::item::instance::CONTAINED_ATTACHMENTS,
            );

            let _ = write_ref_field(
                template_item,
                offsets::proto::item::instance::CONTAINED_IN,
                core::ptr::null_mut(),
            );
            write_value_field::<u8>(
                template_item,
                offsets::proto::item::instance::CACHED_IS_OWNED,
                0,
            );
            let _ = write_ref_field(
                template_item,
                offsets::proto::item::instance::CONTENTS,
                core::ptr::null_mut(),
            );
            let _ = write_ref_field(
                template_item,
                offsets::proto::item::instance::ATTACHMENT,
                core::ptr::null_mut(),
            );
            let _ = write_ref_field(
                template_item,
                offsets::proto::item::instance::CONTAINED_ATTACHMENTS,
                core::ptr::null_mut(),
            );

            Self {
                template_item,
                guid_comp,
                saved_guid,
                saved_serialized_guid,
                saved_contained_in,
                saved_cached_is_owned,
                saved_contents,
                saved_attachment,
                saved_contained_attachments,
            }
        }
    }
}

impl Drop for ItemCloneGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.template_item.is_null() {
                let _ = write_ref_field(
                    self.template_item,
                    offsets::proto::item::instance::CONTAINED_IN,
                    self.saved_contained_in,
                );
                write_value_field::<u8>(
                    self.template_item,
                    offsets::proto::item::instance::CACHED_IS_OWNED,
                    self.saved_cached_is_owned,
                );
                let _ = write_ref_field(
                    self.template_item,
                    offsets::proto::item::instance::CONTENTS,
                    self.saved_contents,
                );
                let _ = write_ref_field(
                    self.template_item,
                    offsets::proto::item::instance::ATTACHMENT,
                    self.saved_attachment,
                );
                let _ = write_ref_field(
                    self.template_item,
                    offsets::proto::item::instance::CONTAINED_ATTACHMENTS,
                    self.saved_contained_attachments,
                );
            }
            if is_unity_object_alive(self.guid_comp) {
                write_value_field(self.guid_comp, OFFSET_GUID_COMPONENT_GUID, self.saved_guid);
                let _ = write_ref_field(
                    self.guid_comp,
                    OFFSET_GUID_COMPONENT_SERIALIZED_GUID,
                    self.saved_serialized_guid,
                );
            }
        }
    }
}

unsafe fn is_character_item(item: *mut Il2CppObject) -> bool {
    unsafe {
        let Ok(boxed) = METHOD_ITEM_IS_CHARACTER.invoke_instance(item, &mut []) else {
            return false;
        };
        if boxed.is_null() {
            return false;
        }
        *((boxed as *const u8).add(size_of::<Il2CppObject>())) != 0
    }
}

/// Inspect `(contained_attachments_count, arms_override_attachments_count)` on `character`.
///
/// # Safety
/// Must be called on the Unity main thread with a valid `Proto.Character` pointer.
pub unsafe fn inspect_character_arm_override_state(character: *mut Il2CppObject) -> (usize, usize) {
    unsafe {
        if !is_unity_object_alive(character) {
            return (0, 0);
        }
        let contained_ptr: *mut Il2CppObject =
            read_field(character, OFFSET_ITEM_CONTAINED_ATTACHMENTS);
        let contained_count = Il2CppList::<*mut Il2CppObject>::from_raw(contained_ptr)
            .map_or(0, |l| l.as_slice().len());

        let overrides_ptr: *mut Il2CppObject =
            read_field(character, OFFSET_ITEM_BODY_OVERRIDE_ATTACHMENTS);
        let arms_count = Il2CppArray::<*mut Il2CppObject>::from_raw(overrides_ptr)
            .and_then(|arr| arr.as_slice().get(BODY_OVERRIDE_ZONE_ARMS).copied())
            .and_then(|list_ptr| Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr))
            .map_or(0, |l| l.as_slice().len());

        (contained_count, arms_count)
    }
}

/// Ensure `character.blendShapesController.wrappers (+0x38)` is non-empty before invoking
/// `Proto.Item::SetOwner`, preventing the unchecked `wrappers.get_Item(0)`
/// `ArgumentOutOfRangeException` inside `Proto.Character::RefreshShapeDrivers` (`0x74F660`) on
/// freshly cloned remote dummies whose `Character::Start` never ran.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn ensure_character_blend_shapes_ready(character: *mut Il2CppObject) {
    unsafe {
        if !is_unity_object_alive(character) || !is_character_item(character) {
            return;
        }
        let bsc: *mut Il2CppObject =
            read_field(character, OFFSET_CHARACTER_BLEND_SHAPES_CONTROLLER);
        if !is_unity_object_alive(bsc) {
            return;
        }
        let wrappers_ptr: *mut Il2CppObject = read_field(bsc, OFFSET_BLEND_SHAPES_WRAPPERS);
        let wrappers_empty = Il2CppList::<*mut Il2CppObject>::from_raw(wrappers_ptr)
            .is_none_or(|list| list.as_slice().is_empty());
        if !wrappers_empty {
            return;
        }
        let smr_body: *mut Il2CppObject = read_field(bsc, OFFSET_BLEND_SHAPES_SMR_BODY);
        if !is_unity_object_alive(smr_body) {
            let model: *mut Il2CppObject =
                read_field(character, offsets::proto::character::instance::MODEL);
            if is_unity_object_alive(model) {
                let model_body: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_BODY);
                if is_unity_object_alive(model_body) {
                    let _ = write_ref_field(bsc, OFFSET_BLEND_SHAPES_SMR_BODY, model_body);
                }
            }
        }
        let _ = METHOD_BLEND_SHAPES_REBUILD.invoke_instance(bsc, &mut []);
    }
}

/// Post-detach safeguard for `Proto.Item::SetOwner`: when a worn restraint/item is removed from a
/// `Proto.Character`, `Item::RemoveAttachment` can skip resetting `BodyOverrideZone` layers,
/// `Postures`, `IKTargets`, and `PhysicConstraints` if `item.attachment` was null/inactive or
/// swapped, leaving arms permanently locked behind the character's back.
///
/// Purges any ghost/stale `Attachment`s in `old_owner.containedAttachments (+0x448)` and cleanly
/// recomputes body-override layers, IK targets, physics constraints, postures, and
/// `currentRestraint` so any still-worn items stay intact while removed restraints release fully.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn cleanup_detached_character_attachments(
    old_owner: *mut Il2CppObject,
    old_item: *mut Il2CppObject,
    returned_item: *mut Il2CppObject,
) -> usize {
    unsafe {
        if !is_unity_object_alive(old_owner) || !is_character_item(old_owner) {
            return 0;
        }

        // 1. Purge any ghost/stale Attachment entries in `old_owner.containedAttachments (+0x448)`.
        let mut purged = 0usize;
        let contained_ptr: *mut Il2CppObject =
            read_field(old_owner, OFFSET_ITEM_CONTAINED_ATTACHMENTS);
        if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contained_ptr) {
            let len = list.as_slice().len();
            for idx in (0..len).rev() {
                let Some(cur_list) = Il2CppList::<*mut Il2CppObject>::from_raw(contained_ptr)
                else {
                    break;
                };
                let Some(&att) = cur_list.as_slice().get(idx) else {
                    continue;
                };
                let is_stale = if att.is_null() {
                    true
                } else {
                    let att_active = read_field::<u8>(att, OFFSET_ATTACHMENT_ACTIVE) != 0;
                    let att_item: *mut Il2CppObject = read_field(att, OFFSET_ATTACHMENT_ITEM);
                    let att_item_is_null = att_item.is_null();
                    let att_item_alive = !att_item_is_null && is_unity_object_alive(att_item);
                    let matches_removed = !att_item_is_null
                        && (att_item == old_item
                            || (!returned_item.is_null() && att_item == returned_item));
                    let owner_mismatch = att_item_alive
                        && read_field::<*mut Il2CppObject>(
                            att_item,
                            offsets::proto::item::instance::CONTAINED_IN,
                        ) != old_owner;
                    should_purge_character_attachment(
                        att_active,
                        att_item_is_null,
                        att_item_alive,
                        matches_removed,
                        owner_mismatch,
                    )
                };
                if is_stale {
                    let mut i = idx as i32;
                    let mut p: [*mut c_void; 1] = [(&mut i as *mut i32).cast::<c_void>()];
                    if METHOD_ITEM_REMOVE_ATTACHMENT_AT
                        .invoke_instance(old_owner, &mut p)
                        .is_ok()
                    {
                        purged += 1;
                    }
                }
            }
        }

        // 2. Refresh bodyOverrideAttachments[0..9], zero all override animator layers (killing
        //    DOTweens), then reapply ONLY still-worn overrides for the character's current stance.
        let mut phase: i32 = 2;
        let mut phase_params: [*mut c_void; 1] = [(&mut phase as *mut i32).cast::<c_void>()];
        let _ = METHOD_ITEM_UPDATE_BODY_OVERRIDE_REFS.invoke_instance(old_owner, &mut phase_params);

        let mut zero_w: f32 = 0.0;
        let mut reset_w_params: [*mut c_void; 1] = [(&mut zero_w as *mut f32).cast::<c_void>()];
        let _ = METHOD_ITEM_RESET_BODY_OVERRIDE_LAYERS_WEIGHTS
            .invoke_instance(old_owner, &mut reset_w_params);

        let mut stance: i32 = read_field(old_owner, OFFSET_CHARACTER_STANCE);
        let mut dur: f32 = 0.0;
        let mut layer_params: [*mut c_void; 2] = [
            (&mut stance as *mut i32).cast::<c_void>(),
            (&mut dur as *mut f32).cast::<c_void>(),
        ];
        let _ = METHOD_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT
            .invoke_instance(old_owner, &mut layer_params);

        // 3. Recompute IK targets, physics constraints (ConfigurableJoints in ragdoll), and postures.
        let mut ik_dur: f32 = 0.0;
        let mut ik_params: [*mut c_void; 1] = [(&mut ik_dur as *mut f32).cast::<c_void>()];
        let _ = METHOD_ITEM_RECALCULATE_IK_TARGETS.invoke_instance(old_owner, &mut ik_params);

        let _ = METHOD_ITEM_RESET_PHYSIC_CONSTRAINTS.invoke_instance(old_owner, &mut []);
        let mut need_prep: u8 = 0;
        let mut delay: f32 = 0.0;
        let mut phys_params: [*mut c_void; 2] = [
            (&mut need_prep as *mut u8).cast::<c_void>(),
            (&mut delay as *mut f32).cast::<c_void>(),
        ];
        let _ =
            METHOD_ITEM_RECALCULATE_PHYSIC_CONSTRAINTS.invoke_instance(old_owner, &mut phys_params);

        rebuild_character_postures_after_detach(old_owner);

        // 4. Clear stale `Character.currentRestraint (+0x670)` if it belonged to the detached item.
        let cur_restraint: *mut Il2CppObject =
            read_field(old_owner, OFFSET_CHARACTER_CURRENT_RESTRAINT);
        if !cur_restraint.is_null() {
            let should_clear = if !is_unity_object_alive(cur_restraint) {
                true
            } else {
                let r_go = get_component_game_object(cur_restraint);
                let old_go = get_component_game_object(old_item);
                let ret_go = if !returned_item.is_null() {
                    get_component_game_object(returned_item)
                } else {
                    None
                };
                r_go.is_some() && (r_go == old_go || (ret_go.is_some() && r_go == ret_go))
            };
            if should_clear {
                let mut escape_action: i32 = 0;
                let mut cr_params: [*mut c_void; 2] = [
                    core::ptr::null_mut(),
                    (&mut escape_action as *mut i32).cast::<c_void>(),
                ];
                let _ = METHOD_CHARACTER_SET_CURRENT_RESTRAINT
                    .invoke_instance(old_owner, &mut cr_params);
            }
        }

        purged
    }
}

/// Instantiate a `Proto.Item` by `prefab_name`: fast-path `GameManager::InstantiateItem(string)`
/// for all `Repository.prefabs` entries, with clean fallback to `Resources.FindObjectsOfTypeAll`
/// (`GameManager::InstantiateItem(GameObject)` for pure prefab assets with `scene.handle == 0`,
/// `Proto.Item::Copy(false)` for scene-placed items with `scene.handle != 0`) under `ItemCloneGuard`.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init` (caller should hold `SuppressCategory::Items`).
pub unsafe fn instantiate_item_by_prefab(prefab_name: &str) -> Option<*mut Il2CppObject> {
    unsafe {
        let normalized = normalize_prefab_name(prefab_name);
        let trimmed = normalized.as_str();
        if trimmed.is_empty() || Il2CppApi::get().is_none() {
            return None;
        }
        let gm = GameManager::instance().ok()??;
        let gm_ptr = gm.as_ptr();
        if !is_unity_object_alive(gm_ptr) {
            return None;
        }

        // 1. Fast path: Repository.prefabs lookup via GameManager::InstantiateItem(string).
        if let Ok(prefab_str) = Il2CppString::new(trimmed) {
            let mut params: [*mut c_void; 1] = [prefab_str.as_ptr() as *mut c_void];
            if let Ok(spawned) =
                METHOD_GAME_MANAGER_INSTANTIATE_ITEM.invoke_instance(gm_ptr, &mut params)
                && is_unity_object_alive(spawned)
            {
                return Some(spawned);
            }
        }

        // 2. Non-Repository fallback: resolve loaded prefab/scene Proto.Item and clone cleanly.
        let template_item = find_item_template_by_prefab(trimmed)?;
        let template_go = get_component_game_object(template_item)?;
        let scene_handle = game_object_scene_handle(template_go);

        let cloned = {
            let _guard = ItemCloneGuard::enter(template_item);
            if scene_handle == 0 {
                let mut go_params: [*mut c_void; 1] = [template_go as *mut c_void];
                METHOD_GAME_MANAGER_INSTANTIATE_ITEM_GO
                    .invoke_instance(gm_ptr, &mut go_params)
                    .ok()
            } else {
                let mut keep_parent: u8 = 0;
                let mut copy_params: [*mut c_void; 1] =
                    [(&mut keep_parent as *mut u8).cast::<c_void>()];
                METHOD_ITEM_COPY
                    .invoke_instance(template_item, &mut copy_params)
                    .ok()
                    .filter(|&p| is_unity_object_alive(p) && p != template_item)
                    .or_else(|| {
                        let mut go_params: [*mut c_void; 1] = [template_go as *mut c_void];
                        METHOD_GAME_MANAGER_INSTANTIATE_ITEM_GO
                            .invoke_instance(gm_ptr, &mut go_params)
                            .ok()
                    })
            }
        }?;

        if !is_unity_object_alive(cloned) || cloned == template_item {
            return None;
        }

        write_value_field::<u8>(
            cloned,
            offsets::proto::persistent::instance::IS_PERSISTENT,
            1,
        );
        write_value_field::<u8>(
            cloned,
            offsets::proto::persistent::instance::IS_INSTANTIATED,
            1,
        );
        write_value_field::<u8>(cloned, offsets::proto::actor::instance::USE, 1);
        write_value_field::<u8>(cloned, offsets::proto::actor::instance::MANUAL_ID, 0);
        let _ = write_ref_field(
            cloned,
            offsets::proto::item::instance::CONTAINED_IN,
            core::ptr::null_mut(),
        );
        write_value_field::<u8>(cloned, offsets::proto::item::instance::CACHED_IS_OWNED, 0);
        let _ = write_ref_field(
            cloned,
            offsets::proto::item::instance::ATTACHMENT,
            core::ptr::null_mut(),
        );
        if read_item_prefab_field(cloned).is_none()
            && let Ok(managed_prefab) = Il2CppString::new(trimmed)
        {
            let _ = write_ref_field(
                cloned,
                offsets::proto::persistent::instance::PREFAB_NAME,
                managed_prefab.as_ptr() as *mut Il2CppObject,
            );
        }
        if let Some(cloned_go) = get_component_game_object(cloned) {
            let _ = set_game_object_active(cloned_go, true);
        }
        Some(cloned)
    }
}

/// Outcome of applying an inbound Phase 2 entity state packet to the local Unity scene.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ApplyEntityResult {
    /// Applied cleanly to the live Unity object.
    Applied,
    /// Required entity or target GUID was not found locally — enqueue in `PendingEntityQueue`
    /// and send `RequestEntityState { guid }` to the Host.
    MissingEntity(PersistentGuid),
    /// Referenced `TargetRef::PeerBody(peer_id)` avatar is not yet bound locally — enqueue in
    /// `PendingEntityQueue` keyed by `peer_id` and replay immediately once `bind_peer_avatar` succeeds.
    MissingPeerAvatar(u32),
    /// Could not apply (offline or invocation failure).
    Failed,
}

/// Failure reason returned by [`decode_target_ref`].
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DecodeTargetError {
    /// `TargetRef::WorldGuid(guid)` was not found in the active scene.
    MissingEntity(PersistentGuid),
    /// `TargetRef::PeerBody(peer_id)` avatar (or local character) is not bound/live yet.
    MissingPeerAvatar(u32),
}

/// Snapshot of a tracked loose world physics item sampled on the main thread.
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct LoosePhysicsSample {
    pub pos: NetVec3,
    pub rot: NetQuat,
    pub vel: NetVec3,
    pub ang_vel: NetVec3,
    pub is_sleeping: bool,
}

/// Encode a raw owner/endpoint pointer (plus its pre-captured `fallback_guid`) into a [`TargetRef`].
pub fn encode_target_ref(
    raw_ptr: usize,
    fallback_guid: Option<PersistentGuid>,
    local_char: Option<*mut Il2CppObject>,
    local_peer_id: u32,
    avatars: &RemoteAvatarRegistry,
) -> TargetRef {
    if raw_ptr == 0 {
        return TargetRef::None;
    }
    if let Some(lc) = local_char
        && lc as usize == raw_ptr
        && local_peer_id != 0
    {
        return TargetRef::PeerBody(local_peer_id);
    }
    if let Some(peer_id) = avatars.peer_for_ptr(raw_ptr as *mut Il2CppObject) {
        return TargetRef::PeerBody(peer_id);
    }
    match fallback_guid {
        Some(g) if !g.is_empty() => TargetRef::WorldGuid(g),
        _ => TargetRef::None,
    }
}

/// Decode a [`TargetRef`] into a live `*mut Il2CppObject` (null for [`TargetRef::None`]).
///
/// Returns [`DecodeTargetError::MissingEntity`] when a `WorldGuid` is not yet loaded/spawned
/// locally, or [`DecodeTargetError::MissingPeerAvatar`] when a `PeerBody` has no live avatar yet.
///
/// # Safety
/// Must be called on the Unity main thread when resolving `WorldGuid` via `GameManager::GetActor`.
pub unsafe fn decode_target_ref(
    target: TargetRef,
    local_char: Option<*mut Il2CppObject>,
    local_peer_id: u32,
    avatars: &RemoteAvatarRegistry,
) -> Result<*mut Il2CppObject, DecodeTargetError> {
    unsafe {
        match target {
            TargetRef::None => Ok(core::ptr::null_mut()),
            TargetRef::PeerBody(pid) if pid == local_peer_id => local_char
                .filter(|&c| is_unity_object_alive(c))
                .ok_or(DecodeTargetError::MissingPeerAvatar(pid)),
            TargetRef::PeerBody(pid) => avatars
                .bound_raw_ptr(pid)
                .filter(|&c| is_unity_object_alive(c))
                .ok_or(DecodeTargetError::MissingPeerAvatar(pid)),
            TargetRef::WorldGuid(guid) => {
                lookup_actor_by_guid(guid).ok_or(DecodeTargetError::MissingEntity(guid))
            }
        }
    }
}

/// Default upward clearance (meters) passed to `Item::DropAt` so thin collars/small items
/// never spawn intersecting ship deck colliders (`#428` §3b / `#431` §2).
pub const LOOSE_ITEM_DROP_DIST_UP: f32 = 0.15;

pub(crate) unsafe fn find_item_component(
    item: *mut Il2CppObject,
    meta: fots_modloader_sdk::generated::TypeMeta,
) -> Option<*mut Il2CppObject> {
    unsafe {
        let go = get_component_game_object(item)?;
        let ty = Il2CppType::of_meta(meta).ok()?;
        let mut params: [*mut c_void; 1] = [ty as *mut c_void];
        let comp = METHOD_GAME_OBJECT_GET_COMPONENT
            .invoke_instance(go, &mut params)
            .ok()?;
        is_unity_object_alive(comp).then_some(comp)
    }
}

/// Restore normal dynamic physics (`isKinematic = false`, `useGravity = true`), set
/// `CollisionDetectionMode.Continuous (1)`, and zero linear/angular velocity on every `Rigidbody`
/// of a dropped loose item so previously frozen spawner items always regain gravity and never
/// tunnel through ship decks (`#431` §2 / `#514`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Item` / `Proto.Persistent`.
pub unsafe fn stabilize_loose_item_rigidbody(item: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(item) {
            return false;
        }
        let mut rbs: Vec<*mut Il2CppObject> = Vec::new();
        let root_rb: *mut Il2CppObject = read_field(item, offsets::proto::persistent::instance::RB);
        if is_unity_object_alive(root_rb) {
            rbs.push(root_rb);
        }
        if let Some(go) = get_component_game_object(item) {
            for rb in fots_modloader_sdk::unity::GameObject::get_components_in_children(
                go,
                types::unity_engine::RIGIDBODY,
                true,
            ) {
                if is_unity_object_alive(rb) && !rbs.contains(&rb) {
                    rbs.push(rb);
                }
            }
        }
        if rbs.is_empty() {
            return false;
        }
        for rb in rbs {
            let mut kinematic: u8 = 0;
            let mut kin_args: [*mut c_void; 1] = [(&mut kinematic as *mut u8).cast::<c_void>()];
            let _ = METHOD_RIGIDBODY_SET_IS_KINEMATIC.invoke_instance(rb, &mut kin_args);
            let mut use_gravity: u8 = 1;
            let mut grav_args: [*mut c_void; 1] = [(&mut use_gravity as *mut u8).cast::<c_void>()];
            let _ = METHOD_RIGIDBODY_SET_USE_GRAVITY.invoke_instance(rb, &mut grav_args);
            let mut mode = COLLISION_DETECTION_MODE_CONTINUOUS;
            let mut mode_args: [*mut c_void; 1] = [(&mut mode as *mut i32).cast::<c_void>()];
            let _ =
                METHOD_RIGIDBODY_SET_COLLISION_DETECTION_MODE.invoke_instance(rb, &mut mode_args);
            let mut zero = Vector3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            };
            let mut v_args: [*mut c_void; 1] = [(&mut zero as *mut Vector3).cast::<c_void>()];
            let _ = METHOD_RIGIDBODY_SET_VELOCITY.invoke_instance(rb, &mut v_args);
            let mut w_args: [*mut c_void; 1] = [(&mut zero as *mut Vector3).cast::<c_void>()];
            let _ = METHOD_RIGIDBODY_SET_ANGULAR_VELOCITY.invoke_instance(rb, &mut w_args);
        }
        true
    }
}

unsafe fn read_rigidbody_is_sleeping(rb: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(rb) {
            return true;
        }
        let Ok(boxed) = METHOD_RIGIDBODY_IS_SLEEPING.invoke_instance(rb, &mut []) else {
            return true;
        };
        if boxed.is_null() {
            return true;
        }
        let b = *((boxed as *const u8).add(size_of::<Il2CppObject>()));
        b != 0
    }
}

unsafe fn read_rigidbody_angular_velocity(rb: *mut Il2CppObject) -> Option<Vector3> {
    unsafe {
        if !is_unity_object_alive(rb) {
            return None;
        }
        let boxed = METHOD_RIGIDBODY_GET_ANGULAR_VELOCITY
            .invoke_instance(rb, &mut [])
            .ok()?;
        if boxed.is_null() {
            return None;
        }
        let v_ptr = (boxed as *const u8).add(size_of::<Il2CppObject>()) as *const Vector3;
        Some(core::ptr::read_unaligned(v_ptr))
    }
}

/// Sample a loose world item's transform + rigidbody kinematics for physics streaming.
///
/// Returns `None` if the item is missing, destroyed, or no longer loose (`containedIn != null`).
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn sample_loose_item_physics(guid: PersistentGuid) -> Option<LoosePhysicsSample> {
    unsafe {
        let item = lookup_actor_by_guid(guid)?;
        let contained_in: *mut Il2CppObject =
            read_field(item, offsets::proto::item::instance::CONTAINED_IN);
        if !contained_in.is_null() {
            return None;
        }
        let tf = get_component_transform(item)?;
        let pos: NetVec3 = get_transform_position(tf)?.into();
        let rot: NetQuat = get_transform_rotation(tf)?.into();
        let rb: *mut Il2CppObject = read_field(item, offsets::proto::persistent::instance::RB);
        if is_unity_object_alive(rb) {
            let vel = get_rigidbody_velocity(rb)
                .map(NetVec3::from)
                .unwrap_or(NetVec3::ZERO);
            let ang_vel = read_rigidbody_angular_velocity(rb)
                .map(NetVec3::from)
                .unwrap_or(NetVec3::ZERO);
            let is_sleeping = read_rigidbody_is_sleeping(rb);
            Some(LoosePhysicsSample {
                pos,
                rot: rot.normalized(),
                vel,
                ang_vel,
                is_sleeping,
            })
        } else {
            Some(LoosePhysicsSample {
                pos,
                rot: rot.normalized(),
                vel: NetVec3::ZERO,
                ang_vel: NetVec3::ZERO,
                is_sleeping: true,
            })
        }
    }
}

impl SceneSyncBridge {
    /// Spawn a dynamically instantiated prefab (`InstantiateItem` / `InstantiatePersistent`) under
    /// `SuppressCategory::Items` and stamp its canonical `PersistentGuid`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn apply_spawn_entity(&mut self, data: &SpawnEntityData) -> bool {
        unsafe {
            if Il2CppApi::get().is_none() || data.guid.is_empty() || data.prefab.trim().is_empty() {
                return false;
            }
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            let _t_guard = SuppressGuard::enter(SuppressCategory::Transforms);

            let obj = if let Some(existing) = lookup_actor_by_guid(data.guid) {
                existing
            } else if data.is_item {
                let Some(spawned) = instantiate_item_by_prefab(&data.prefab) else {
                    log_warn_host(
                        "mp-items",
                        format!(
                            "failed to instantiate item '{}' (repo+fallback) for {}",
                            data.prefab, data.guid
                        ),
                    );
                    return false;
                };
                let _ = stamp_canonical_guid(spawned, data.guid);
                spawned
            } else {
                let Ok(Some(gm)) = GameManager::instance() else {
                    return false;
                };
                let gm_ptr = gm.as_ptr();
                if !is_unity_object_alive(gm_ptr) {
                    return false;
                }
                let Ok(prefab_str) = Il2CppString::new(&data.prefab) else {
                    return false;
                };
                let mut params: [*mut c_void; 1] = [prefab_str.as_ptr() as *mut c_void];
                let spawned = METHOD_GAME_MANAGER_INSTANTIATE_PERSISTENT
                    .invoke_instance(gm_ptr, &mut params)
                    .ok()
                    .filter(|&p| is_unity_object_alive(p))
                    .or_else(|| {
                        METHOD_GAME_MANAGER_INSTANTIATE_PREFAB
                            .invoke_instance(gm_ptr, &mut params)
                            .ok()
                            .filter(|&go| is_unity_object_alive(go))
                            .and_then(|go| {
                                fots_modloader_sdk::unity::GameObject::get_component_meta(
                                    go,
                                    types::proto::PERSISTENT,
                                )
                            })
                            .filter(|&p| is_unity_object_alive(p))
                    });
                let Some(spawned) = spawned else {
                    log_warn_host(
                        "mp-items",
                        format!(
                            "failed to instantiate persistent '{}' (InstantiatePersistent+InstantiatePrefab) for {}",
                            data.prefab, data.guid
                        ),
                    );
                    return false;
                };
                let _ = stamp_canonical_guid(spawned, data.guid);
                spawned
            };

            if data.is_item
                && let Some(go) = get_component_game_object(obj)
            {
                let _ = set_game_object_active(go, true);
            }
            if let Some(tf) = get_component_transform(obj) {
                let _ = set_transform_position(tf, data.pos.into());
                let _ = set_transform_rotation(tf, data.rot.normalized().into());
            }
            if data.is_item {
                if let Some(mut qty) = data.quantity {
                    let mut q_params: [*mut c_void; 1] = [(&mut qty as *mut i32).cast::<c_void>()];
                    let _ = METHOD_ITEM_SET_QUANTITY.invoke_instance(obj, &mut q_params);
                }
                let _ = stabilize_loose_item_rigidbody(obj);
            }
            true
        }
    }

    /// Destroy an entity by `PersistentGuid` via `Proto.Persistent::DoDestroy` under `SuppressGuard`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn apply_despawn_entity(&mut self, guid: PersistentGuid) -> bool {
        unsafe {
            if Il2CppApi::get().is_none() || guid.is_empty() {
                return false;
            }
            let Some(obj) = lookup_actor_by_guid(guid) else {
                return true;
            };
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            METHOD_PERSISTENT_DO_DESTROY
                .invoke_instance(obj, &mut [])
                .is_ok()
        }
    }

    /// Apply an authoritative `Item::SetOwner` transition (floor / hand / locker / clothes /
    /// restraints + atomic `replaceOnOwnerChange` GUID stamping) under `SuppressGuard`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn apply_item_owner_sync(
        &mut self,
        data: &ItemOwnerSyncData,
        local_peer_id: u32,
    ) -> ApplyEntityResult {
        unsafe {
            if Il2CppApi::get().is_none() || data.item_guid.is_empty() {
                return ApplyEntityResult::Failed;
            }
            let Some(item) = lookup_actor_by_guid(data.item_guid) else {
                return ApplyEntityResult::MissingEntity(data.item_guid);
            };
            let local_char = read_local_character();
            let new_owner =
                match decode_target_ref(data.target, local_char, local_peer_id, self.avatars()) {
                    Ok(ptr) => ptr,
                    Err(DecodeTargetError::MissingEntity(missing_target)) => {
                        return ApplyEntityResult::MissingEntity(missing_target);
                    }
                    Err(DecodeTargetError::MissingPeerAvatar(pid)) => {
                        return ApplyEntityResult::MissingPeerAvatar(pid);
                    }
                };

            let old_owner: *mut Il2CppObject =
                read_field(item, offsets::proto::item::instance::CONTAINED_IN);
            ensure_character_blend_shapes_ready(old_owner);
            ensure_character_blend_shapes_ready(new_owner);
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            let str_arr = build_managed_string_array(&data.params).unwrap_or(core::ptr::null_mut());
            let mut level = data.level;
            let mut sort_type = data.sort_type;
            let mut params: [*mut c_void; 4] = [
                new_owner as *mut c_void,
                str_arr as *mut c_void,
                (&mut level as *mut i32).cast::<c_void>(),
                (&mut sort_type as *mut i32).cast::<c_void>(),
            ];
            let Ok(returned) = METHOD_ITEM_SET_OWNER.invoke_instance(item, &mut params) else {
                return ApplyEntityResult::Failed;
            };

            if is_unity_object_alive(old_owner) && old_owner != new_owner {
                let _ = cleanup_detached_character_attachments(old_owner, item, returned);
                if crate::avatar::is_protected_avatar_ptr(old_owner) {
                    crate::avatar::refresh_clone_audio_muffling(old_owner);
                }
            }
            if is_unity_object_alive(new_owner) && crate::avatar::is_protected_avatar_ptr(new_owner)
            {
                crate::avatar::refresh_clone_audio_muffling(new_owner);
            }

            let active_item =
                if let Some(new_guid) = data.replaced_by_guid.filter(|g| !g.is_empty()) {
                    if is_unity_object_alive(returned) && returned != item {
                        let _ = stamp_canonical_guid(returned, new_guid);
                        returned
                    } else {
                        item
                    }
                } else {
                    item
                };

            if is_unity_object_alive(new_owner)
                && crate::avatar::is_protected_avatar_ptr(new_owner)
                && is_unity_object_alive(active_item)
            {
                // Keep worn items on DontDestroyOnLoad remote clones immune to additive deck unloads (#400).
                let _ = crate::avatar::mark_item_scene_independent(active_item);
            }
            if data.target != TargetRef::None && is_unity_object_alive(active_item) {
                let _ = hide_orphaned_locked_forms(active_item);
            }

            if data.target == TargetRef::None && is_unity_object_alive(active_item) {
                let _t_guard = SuppressGuard::enter(SuppressCategory::Transforms);
                if let Some(go) = get_component_game_object(active_item) {
                    let _ = set_game_object_active(go, true);
                }
                let dropped_via_api = if let Some(pos) = data.drop_pos {
                    let mut pos_v: Vector3 = pos.into();
                    let mut rot_q: Quaternion = data
                        .drop_rot
                        .unwrap_or(NetQuat::IDENTITY)
                        .normalized()
                        .into();
                    let mut dist_up: f32 = LOOSE_ITEM_DROP_DIST_UP;
                    let mut drop_params: [*mut c_void; 3] = [
                        (&mut pos_v as *mut Vector3).cast::<c_void>(),
                        (&mut rot_q as *mut Quaternion).cast::<c_void>(),
                        (&mut dist_up as *mut f32).cast::<c_void>(),
                    ];
                    METHOD_ITEM_DROP_AT
                        .invoke_instance(active_item, &mut drop_params)
                        .is_ok()
                } else {
                    false
                };
                if !dropped_via_api && let Some(tf) = get_component_transform(active_item) {
                    if let Some(pos) = data.drop_pos {
                        let _ = set_transform_position(tf, pos.into());
                    }
                    if let Some(rot) = data.drop_rot {
                        let _ = set_transform_rotation(tf, rot.normalized().into());
                    }
                }
                let _ = stabilize_loose_item_rigidbody(active_item);
            }
            ApplyEntityResult::Applied
        }
    }

    /// Apply an authoritative `ItemLock::Lock` state under `SuppressGuard`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn apply_item_lock_sync(&mut self, data: &ItemLockSyncData) -> ApplyEntityResult {
        unsafe {
            if Il2CppApi::get().is_none() || data.item_guid.is_empty() {
                return ApplyEntityResult::Failed;
            }
            let Some(item) = lookup_actor_by_guid(data.item_guid) else {
                return ApplyEntityResult::MissingEntity(data.item_guid);
            };
            let Some(lock_comp) = find_item_component(item, types::proto::ITEM_LOCK) else {
                return ApplyEntityResult::Failed;
            };
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            let mut locked: u8 = u8::from(data.locked);
            let mut with_sound: u8 = u8::from(data.with_sound);
            let mut params: [*mut c_void; 2] = [
                (&mut locked as *mut u8).cast::<c_void>(),
                (&mut with_sound as *mut u8).cast::<c_void>(),
            ];
            if METHOD_ITEM_LOCK_LOCK
                .invoke_instance(lock_comp, &mut params)
                .is_ok()
            {
                let _ = hide_orphaned_locked_forms(item);
                ApplyEntityResult::Applied
            } else {
                ApplyEntityResult::Failed
            }
        }
    }

    /// Apply an authoritative `ItemRestraint::SetSecurity` update under `SuppressGuard`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn apply_item_security_sync(
        &mut self,
        data: &ItemSecuritySyncData,
    ) -> ApplyEntityResult {
        unsafe {
            if Il2CppApi::get().is_none() || data.item_guid.is_empty() {
                return ApplyEntityResult::Failed;
            }
            let Some(item) = lookup_actor_by_guid(data.item_guid) else {
                return ApplyEntityResult::MissingEntity(data.item_guid);
            };
            let Some(restraint) = find_item_component(item, types::proto::ITEM_RESTRAINT) else {
                return ApplyEntityResult::Failed;
            };
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            write_value_field::<i32>(
                restraint,
                offsets::proto::item_restraint::instance::CURRENT_SEQUENCE_INDEX,
                data.sequence_index,
            );
            let mut sec = data.security;
            let mut params: [*mut c_void; 1] = [(&mut sec as *mut f32).cast::<c_void>()];
            if METHOD_ITEM_RESTRAINT_SET_SECURITY
                .invoke_instance(restraint, &mut params)
                .is_ok()
            {
                ApplyEntityResult::Applied
            } else {
                ApplyEntityResult::Failed
            }
        }
    }

    /// Apply an authoritative `Item::SetQuantity` update under `SuppressGuard`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn apply_item_quantity_sync(
        &mut self,
        data: &ItemQuantitySyncData,
    ) -> ApplyEntityResult {
        unsafe {
            if Il2CppApi::get().is_none() || data.item_guid.is_empty() {
                return ApplyEntityResult::Failed;
            }
            let Some(item) = lookup_actor_by_guid(data.item_guid) else {
                return ApplyEntityResult::MissingEntity(data.item_guid);
            };
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            let mut qty = data.quantity;
            let mut params: [*mut c_void; 1] = [(&mut qty as *mut i32).cast::<c_void>()];
            if METHOD_ITEM_SET_QUANTITY
                .invoke_instance(item, &mut params)
                .is_ok()
            {
                ApplyEntityResult::Applied
            } else {
                ApplyEntityResult::Failed
            }
        }
    }

    /// Apply a replicated loose world physics item transform (and rest-pose sleep when `settled`).
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn apply_loose_item_transform(
        &mut self,
        data: &LooseItemTransformData,
    ) -> ApplyEntityResult {
        unsafe {
            if Il2CppApi::get().is_none() || data.item_guid.is_empty() {
                return ApplyEntityResult::Failed;
            }
            let Some(item) = lookup_actor_by_guid(data.item_guid) else {
                return ApplyEntityResult::MissingEntity(data.item_guid);
            };
            let contained_in: *mut Il2CppObject =
                read_field(item, offsets::proto::item::instance::CONTAINED_IN);
            if !contained_in.is_null() {
                return ApplyEntityResult::Applied;
            }

            let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
            let rb: *mut Il2CppObject = read_field(item, offsets::proto::persistent::instance::RB);
            if is_unity_object_alive(rb) {
                let mut pos_v: Vector3 = data.pos.into();
                let mut rot_q: Quaternion = data.rot.normalized().into();
                let mut p_params: [*mut c_void; 1] =
                    [(&mut pos_v as *mut Vector3).cast::<c_void>()];
                let mut r_params: [*mut c_void; 1] =
                    [(&mut rot_q as *mut Quaternion).cast::<c_void>()];
                let _ = METHOD_RIGIDBODY_MOVE_POSITION.invoke_instance(rb, &mut p_params);
                let _ = METHOD_RIGIDBODY_MOVE_ROTATION.invoke_instance(rb, &mut r_params);

                let mut vel_v: Vector3 = data.vel.into();
                let mut ang_v: Vector3 = data.ang_vel.into();
                let mut v_params: [*mut c_void; 1] =
                    [(&mut vel_v as *mut Vector3).cast::<c_void>()];
                let mut a_params: [*mut c_void; 1] =
                    [(&mut ang_v as *mut Vector3).cast::<c_void>()];
                let _ = METHOD_RIGIDBODY_SET_VELOCITY.invoke_instance(rb, &mut v_params);
                let _ = METHOD_RIGIDBODY_SET_ANGULAR_VELOCITY.invoke_instance(rb, &mut a_params);

                if data.settled {
                    let _ = METHOD_RIGIDBODY_SLEEP.invoke_instance(rb, &mut []);
                }
            } else if let Some(tf) = get_component_transform(item) {
                let _ = set_transform_position(tf, data.pos.into());
                let _ = set_transform_rotation(tf, data.rot.normalized().into());
            }
            ApplyEntityResult::Applied
        }
    }
}
