//! Phase 2 IL2CPP `MethodInfo` wrappers, exact-RVA overload resolution (for overloaded methods
//! such as `Persistent::SetGuid(Guid)`, `GameManager::InstantiateItem(string)`, and
//! `Tether::SetTetherData(string)`), canonical GUID stamping, and `GameManager::GetActor` lookup.
//!
//! Every Unity/Proto invocation goes strictly through `il2cpp_runtime_invoke`.

use crate::avatar::is_unity_object_alive;
use crate::game_sync::RawGuid;
use crate::game_sync::methods::{CachedMethod, TYPE_SYSTEM_STRING};
use crate::plugin::log_warn_host;
use crate::protocol::PersistentGuid;
use core::ffi::c_void;
use core::mem::size_of;
use fots_modloader_il2cpp::{
    Il2CppApi, Il2CppArrayHeader, Il2CppObject, Il2CppString as RawIl2CppString,
};
use fots_modloader_sdk::generated::{offsets, rvas, types};
pub(crate) use fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod;
use fots_modloader_sdk::il2cpp::{
    Il2CppArray, Il2CppList, Il2CppString, resolve_class, write_value_field,
};
use fots_modloader_sdk::unity::GameManager;
use std::sync::atomic::{AtomicU64, Ordering};

/// Verified managed parameter counts (`arity - 1` for instance methods).
pub const ARGS_ITEM_SET_OWNER: i32 = 4;
pub const ARGS_ITEM_SET_QUANTITY: i32 = 1;
pub const ARGS_ITEM_LOCK_LOCK: i32 = 2;
pub const ARGS_ITEM_RESTRAINT_SET_SECURITY: i32 = 1;
pub const ARGS_TETHER_APPLY: i32 = 1;
pub const ARGS_TETHER_CLEAR: i32 = 0;
pub const ARGS_TETHER_SET_TETHER_DATA: i32 = 1;
pub const ARGS_PERSISTENT_DO_DESTROY: i32 = 0;
pub const ARGS_PERSISTENT_SET_GUID: i32 = 1;
pub const ARGS_PERSISTENT_GET_PREFAB_NAME: i32 = 0;
pub const ARGS_OPERABLE_GET_SHORT_NAME: i32 = 0;
pub const ARGS_ITEM_DROP_AT: i32 = 3;
pub const ARGS_GAME_MANAGER_GET_ACTOR: i32 = 1;
pub const ARGS_GAME_MANAGER_INSTANTIATE_ITEM: i32 = 1;
pub const ARGS_GAME_MANAGER_INSTANTIATE_ITEM_GO: i32 = 1;
pub const ARGS_GAME_MANAGER_INSTANTIATE_PERSISTENT: i32 = 1;
pub const ARGS_GAME_MANAGER_INSTANTIATE_PREFAB: i32 = 1;
pub const ARGS_ITEM_COPY: i32 = 1;
pub const ARGS_ITEM_IS_CHARACTER: i32 = 0;
pub const ARGS_RIGIDBODY_IS_SLEEPING: i32 = 0;
pub const ARGS_RIGIDBODY_SLEEP: i32 = 0;
pub const ARGS_RIGIDBODY_SET_VELOCITY: i32 = 1;
pub const ARGS_RIGIDBODY_GET_ANGULAR_VELOCITY: i32 = 0;
pub const ARGS_RIGIDBODY_SET_ANGULAR_VELOCITY: i32 = 1;
pub const ARGS_RIGIDBODY_MOVE_POSITION: i32 = 1;
pub const ARGS_RIGIDBODY_MOVE_ROTATION: i32 = 1;
pub const ARGS_RIGIDBODY_SET_COLLISION_DETECTION_MODE: i32 = 1;
pub const ARGS_RIGIDBODY_SET_USE_GRAVITY: i32 = 1;
/// `UnityEngine.CollisionDetectionMode.Continuous = 1` (`dump.cs`, `TypeDefIndex: 16817`).
pub const COLLISION_DETECTION_MODE_CONTINUOUS: i32 = 1;
pub const ARGS_ITEM_REMOVE_ATTACHMENT_AT: i32 = 1;
pub const ARGS_ITEM_UPDATE_BODY_OVERRIDE_REFS: i32 = 1;
pub const ARGS_ITEM_RESET_BODY_OVERRIDE_LAYERS_WEIGHTS: i32 = 1;
pub const ARGS_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT: i32 = 2;
pub const ARGS_ITEM_RECALCULATE_IK_TARGETS: i32 = 1;
pub const ARGS_ITEM_RESET_PHYSIC_CONSTRAINTS: i32 = 0;
pub const ARGS_ITEM_RECALCULATE_PHYSIC_CONSTRAINTS: i32 = 2;
pub const ARGS_ITEM_RESET_POSTURES: i32 = 0;
pub const ARGS_ITEM_RECALCULATE_POSTURES: i32 = 0;
pub const ARGS_CHARACTER_SET_CURRENT_RESTRAINT: i32 = 2;
pub const ARGS_BLEND_SHAPES_REBUILD: i32 = 0;

/// Verified non-ICF RVAs for post-detach `Attachment` / `BodyOverrideZone` / `Postures` /
/// `PhysicConstraints` cleanup and `BlendShapesController::Rebuild` (`dump.cs` + disasm).
pub const RVA_ITEM_REMOVE_ATTACHMENT_AT: usize = 0x7EF4C0;
pub const RVA_ITEM_UPDATE_BODY_OVERRIDE_REFS: usize = 0x7F5590;
pub const RVA_ITEM_RESET_BODY_OVERRIDE_LAYERS_WEIGHTS: usize = 0x7F0820;
pub const RVA_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT: usize = 0x7F5380;
pub const RVA_ITEM_RECALCULATE_IK_TARGETS: usize = 0x7EBEE0;
pub const RVA_ITEM_RESET_PHYSIC_CONSTRAINTS: usize = 0x7F0C00;
pub const RVA_ITEM_RECALCULATE_PHYSIC_CONSTRAINTS: usize = 0x7EC4B0;
pub const RVA_CHARACTER_SET_CURRENT_RESTRAINT: usize = 0x7589A0;
pub const RVA_BLEND_SHAPES_REBUILD: usize = 0x717D30;
/// Verified `Proto.Item::DropAt(Vector3, Quaternion, float)` (`dump.cs` L81960, invoke-only).
pub const RVA_ITEM_DROP_AT: usize = 0x7E16C0;
/// Verified `UnityEngine.Rigidbody::set_collisionDetectionMode(CollisionDetectionMode)` (`dump.cs`, invoke-only).
pub const RVA_RIGIDBODY_SET_COLLISION_DETECTION_MODE: usize = 0x2B9E880;
/// Verified `UnityEngine.Rigidbody::set_useGravity(bool)` (`dump.cs`, non-ICF invoke-only, `#514`).
pub const RVA_RIGIDBODY_SET_USE_GRAVITY: usize = 0x2B9ED90;

pub(crate) static METHOD_ITEM_SET_OWNER: CachedMethod = CachedMethod::new(
    types::proto::ITEM,
    b"SetOwner\0",
    ARGS_ITEM_SET_OWNER,
    "Proto.Item::SetOwner",
);
pub(crate) static METHOD_ITEM_SET_QUANTITY: CachedMethod = CachedMethod::new(
    types::proto::ITEM,
    b"SetQuantity\0",
    ARGS_ITEM_SET_QUANTITY,
    "Proto.Item::SetQuantity",
);
pub(crate) static METHOD_ITEM_LOCK_LOCK: CachedMethod = CachedMethod::new(
    types::proto::ITEM_LOCK,
    b"Lock\0",
    ARGS_ITEM_LOCK_LOCK,
    "Proto.ItemLock::Lock",
);
pub(crate) static METHOD_ITEM_RESTRAINT_SET_SECURITY: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM_RESTRAINT,
    b"set_Security\0",
    ARGS_ITEM_RESTRAINT_SET_SECURITY,
    rvas::proto::item_restraint::SET_SECURITY.rva,
    "Proto.ItemRestraint::set_Security",
);
pub(crate) static METHOD_TETHER_APPLY: CachedMethod = CachedMethod::new(
    types::proto::TETHER,
    b"Apply\0",
    ARGS_TETHER_APPLY,
    "Proto.Tether::Apply",
);
pub(crate) static METHOD_TETHER_CLEAR: CachedMethod = CachedMethod::new(
    types::proto::TETHER,
    b"Clear\0",
    ARGS_TETHER_CLEAR,
    "Proto.Tether::Clear",
);
pub(crate) static METHOD_TETHER_SET_TETHER_DATA: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::TETHER,
    b"SetTetherData\0",
    ARGS_TETHER_SET_TETHER_DATA,
    rvas::proto::tether::SET_TETHER_DATA_A2_2.rva,
    "Proto.Tether::SetTetherData(string)",
);
pub(crate) static METHOD_PERSISTENT_DO_DESTROY: CachedMethod = CachedMethod::new(
    types::proto::PERSISTENT,
    b"DoDestroy\0",
    ARGS_PERSISTENT_DO_DESTROY,
    "Proto.Persistent::DoDestroy",
);
pub(crate) static METHOD_PERSISTENT_SET_GUID: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::PERSISTENT,
    b"SetGuid\0",
    ARGS_PERSISTENT_SET_GUID,
    rvas::proto::persistent::SET_GUID_A2_2.rva,
    "Proto.Persistent::SetGuid(Guid)",
);
pub(crate) static METHOD_PERSISTENT_GET_PREFAB_NAME: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::PERSISTENT,
    b"get_PrefabName\0",
    ARGS_PERSISTENT_GET_PREFAB_NAME,
    rvas::proto::persistent::GET_PREFAB_NAME.rva,
    "Proto.Persistent::get_PrefabName",
);
pub(crate) static METHOD_OPERABLE_GET_SHORT_NAME: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::OPERABLE,
    b"get_ShortName\0",
    ARGS_OPERABLE_GET_SHORT_NAME,
    rvas::proto::operable::GET_SHORT_NAME.rva,
    "Proto.Operable::get_ShortName",
);
pub(crate) static METHOD_ITEM_DROP_AT: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"DropAt\0",
    ARGS_ITEM_DROP_AT,
    RVA_ITEM_DROP_AT,
    "Proto.Item::DropAt(Vector3,Quaternion,float)",
);
pub(crate) static METHOD_GAME_MANAGER_GET_ACTOR: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::GAME_MANAGER,
    b"GetActor\0",
    ARGS_GAME_MANAGER_GET_ACTOR,
    rvas::proto::game_manager::GET_ACTOR_A2.rva,
    "Proto.GameManager::GetActor(Guid)",
);
pub(crate) static METHOD_GAME_MANAGER_INSTANTIATE_ITEM: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::GAME_MANAGER,
    b"InstantiateItem\0",
    ARGS_GAME_MANAGER_INSTANTIATE_ITEM,
    rvas::proto::game_manager::INSTANTIATE_ITEM_A2.rva,
    "Proto.GameManager::InstantiateItem(string)",
);
pub(crate) static METHOD_GAME_MANAGER_INSTANTIATE_ITEM_GO: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::GAME_MANAGER,
    b"InstantiateItem\0",
    ARGS_GAME_MANAGER_INSTANTIATE_ITEM_GO,
    rvas::proto::game_manager::INSTANTIATE_ITEM_A2_2.rva,
    "Proto.GameManager::InstantiateItem(GameObject)",
);
pub(crate) static METHOD_ITEM_COPY: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"Copy\0",
    ARGS_ITEM_COPY,
    rvas::proto::item::COPY.rva,
    "Proto.Item::Copy(bool)",
);
pub(crate) static METHOD_ITEM_IS_CHARACTER: CachedMethod = CachedMethod::new(
    types::proto::ITEM,
    b"IsCharacter\0",
    ARGS_ITEM_IS_CHARACTER,
    "Proto.Item::IsCharacter",
);
pub(crate) static METHOD_GAME_MANAGER_INSTANTIATE_PERSISTENT: CachedRvaMethod =
    CachedRvaMethod::new(
        types::proto::GAME_MANAGER,
        b"InstantiatePersistent\0",
        ARGS_GAME_MANAGER_INSTANTIATE_PERSISTENT,
        rvas::proto::game_manager::INSTANTIATE_PERSISTENT.rva,
        "Proto.GameManager::InstantiatePersistent(string)",
    );
pub(crate) static METHOD_GAME_MANAGER_INSTANTIATE_PREFAB: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::GAME_MANAGER,
    b"InstantiatePrefab\0",
    ARGS_GAME_MANAGER_INSTANTIATE_PREFAB,
    rvas::proto::game_manager::INSTANTIATE_PREFAB.rva,
    "Proto.GameManager::InstantiatePrefab(string)",
);
pub(crate) static METHOD_RIGIDBODY_IS_SLEEPING: CachedMethod = CachedMethod::new(
    types::unity_engine::RIGIDBODY,
    b"IsSleeping\0",
    ARGS_RIGIDBODY_IS_SLEEPING,
    "UnityEngine.Rigidbody::IsSleeping",
);
pub(crate) static METHOD_RIGIDBODY_SLEEP: CachedMethod = CachedMethod::new(
    types::unity_engine::RIGIDBODY,
    b"Sleep\0",
    ARGS_RIGIDBODY_SLEEP,
    "UnityEngine.Rigidbody::Sleep",
);
pub(crate) static METHOD_RIGIDBODY_SET_VELOCITY: CachedMethod = CachedMethod::new(
    types::unity_engine::RIGIDBODY,
    b"set_velocity\0",
    ARGS_RIGIDBODY_SET_VELOCITY,
    "UnityEngine.Rigidbody::set_velocity",
);
pub(crate) static METHOD_RIGIDBODY_GET_ANGULAR_VELOCITY: CachedMethod = CachedMethod::new(
    types::unity_engine::RIGIDBODY,
    b"get_angularVelocity\0",
    ARGS_RIGIDBODY_GET_ANGULAR_VELOCITY,
    "UnityEngine.Rigidbody::get_angularVelocity",
);
pub(crate) static METHOD_RIGIDBODY_SET_ANGULAR_VELOCITY: CachedMethod = CachedMethod::new(
    types::unity_engine::RIGIDBODY,
    b"set_angularVelocity\0",
    ARGS_RIGIDBODY_SET_ANGULAR_VELOCITY,
    "UnityEngine.Rigidbody::set_angularVelocity",
);
pub(crate) static METHOD_RIGIDBODY_MOVE_POSITION: CachedMethod = CachedMethod::new(
    types::unity_engine::RIGIDBODY,
    b"MovePosition\0",
    ARGS_RIGIDBODY_MOVE_POSITION,
    "UnityEngine.Rigidbody::MovePosition",
);
pub(crate) static METHOD_RIGIDBODY_MOVE_ROTATION: CachedMethod = CachedMethod::new(
    types::unity_engine::RIGIDBODY,
    b"MoveRotation\0",
    ARGS_RIGIDBODY_MOVE_ROTATION,
    "UnityEngine.Rigidbody::MoveRotation",
);
pub(crate) static METHOD_RIGIDBODY_SET_COLLISION_DETECTION_MODE: CachedRvaMethod =
    CachedRvaMethod::new(
        types::unity_engine::RIGIDBODY,
        b"set_collisionDetectionMode\0",
        ARGS_RIGIDBODY_SET_COLLISION_DETECTION_MODE,
        RVA_RIGIDBODY_SET_COLLISION_DETECTION_MODE,
        "UnityEngine.Rigidbody::set_collisionDetectionMode",
    );
pub(crate) static METHOD_RIGIDBODY_SET_USE_GRAVITY: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::RIGIDBODY,
    b"set_useGravity\0",
    ARGS_RIGIDBODY_SET_USE_GRAVITY,
    RVA_RIGIDBODY_SET_USE_GRAVITY,
    "UnityEngine.Rigidbody::set_useGravity",
);
pub(crate) static METHOD_ITEM_REMOVE_ATTACHMENT_AT: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"RemoveAttachmentAt\0",
    ARGS_ITEM_REMOVE_ATTACHMENT_AT,
    RVA_ITEM_REMOVE_ATTACHMENT_AT,
    "Proto.Item::RemoveAttachmentAt(int)",
);
pub(crate) static METHOD_ITEM_UPDATE_BODY_OVERRIDE_REFS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"UpdateBodyOverrideReferences\0",
    ARGS_ITEM_UPDATE_BODY_OVERRIDE_REFS,
    RVA_ITEM_UPDATE_BODY_OVERRIDE_REFS,
    "Proto.Item::UpdateBodyOverrideReferences(int)",
);
pub(crate) static METHOD_ITEM_RESET_BODY_OVERRIDE_LAYERS_WEIGHTS: CachedRvaMethod =
    CachedRvaMethod::new(
        types::proto::ITEM,
        b"ResetBodyOverrideLayersWeights\0",
        ARGS_ITEM_RESET_BODY_OVERRIDE_LAYERS_WEIGHTS,
        RVA_ITEM_RESET_BODY_OVERRIDE_LAYERS_WEIGHTS,
        "Proto.Item::ResetBodyOverrideLayersWeights(float)",
    );
pub(crate) static METHOD_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT: CachedRvaMethod =
    CachedRvaMethod::new(
        types::proto::ITEM,
        b"UpdateBodyOverrideLayerWeight\0",
        ARGS_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT,
        RVA_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT,
        "Proto.Item::UpdateBodyOverrideLayerWeight(Stance,float)",
    );
pub(crate) static METHOD_ITEM_RECALCULATE_IK_TARGETS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"RecalculateIKTargets\0",
    ARGS_ITEM_RECALCULATE_IK_TARGETS,
    RVA_ITEM_RECALCULATE_IK_TARGETS,
    "Proto.Item::RecalculateIKTargets(float)",
);
pub(crate) static METHOD_ITEM_RESET_PHYSIC_CONSTRAINTS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"ResetPhysicConstraints\0",
    ARGS_ITEM_RESET_PHYSIC_CONSTRAINTS,
    RVA_ITEM_RESET_PHYSIC_CONSTRAINTS,
    "Proto.Item::ResetPhysicConstraints()",
);
pub(crate) static METHOD_ITEM_RECALCULATE_PHYSIC_CONSTRAINTS: CachedRvaMethod =
    CachedRvaMethod::new(
        types::proto::ITEM,
        b"RecalculatePhysicConstraints\0",
        ARGS_ITEM_RECALCULATE_PHYSIC_CONSTRAINTS,
        RVA_ITEM_RECALCULATE_PHYSIC_CONSTRAINTS,
        "Proto.Item::RecalculatePhysicConstraints(bool,float)",
    );
pub(crate) static METHOD_ITEM_RESET_POSTURES: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"ResetPostures\0",
    ARGS_ITEM_RESET_POSTURES,
    rvas::proto::item::RESET_POSTURES.rva,
    "Proto.Item::ResetPostures()",
);
pub(crate) static METHOD_ITEM_RECALCULATE_POSTURES: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"RecalculatePostures\0",
    ARGS_ITEM_RECALCULATE_POSTURES,
    rvas::proto::item::RECALCULATE_POSTURES.rva,
    "Proto.Item::RecalculatePostures()",
);
pub(crate) static METHOD_CHARACTER_SET_CURRENT_RESTRAINT: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SetCurrentRestraint\0",
    ARGS_CHARACTER_SET_CURRENT_RESTRAINT,
    RVA_CHARACTER_SET_CURRENT_RESTRAINT,
    "Proto.Character::SetCurrentRestraint(ItemRestraint,EscapeAction)",
);
pub(crate) static METHOD_BLEND_SHAPES_REBUILD: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::BLEND_SHAPES_CONTROLLER,
    b"Rebuild\0",
    ARGS_BLEND_SHAPES_REBUILD,
    RVA_BLEND_SHAPES_REBUILD,
    "Proto.BlendShapesController::Rebuild()",
);

static METHOD_GAME_OBJECT_GET_TRANSFORM: CachedMethod = CachedMethod::new(
    types::unity_engine::GAME_OBJECT,
    b"get_transform\0",
    0,
    "UnityEngine.GameObject::get_transform",
);

/// Pure predicate for `#406`/`#412` §1: returns `true` when a `GameObject` listed in
/// `ItemLock.objectsToShowWhenLocked/Unlocked` stayed parented directly under the worn item's
/// root `Transform` (never re-parented onto the wearer's skeleton) AND is absent from the active
/// `Attachment.forms` list (e.g., `Armbinder`'s 4 legacy `(unused)` ceiling padlocks).
#[inline]
pub fn should_hide_orphaned_lock_go(
    go_tf: usize,
    go_parent_tf: usize,
    item_tf: usize,
    active_form_tfs: &[usize],
) -> bool {
    go_tf != 0 && item_tf != 0 && go_parent_tf == item_tf && !active_form_tfs.contains(&go_tf)
}

/// Deactivate orphaned static `ItemLock` visual `GameObject`s (e.g., `Armbinder`'s 4 unused
/// ceiling padlocks left inside `objectsToShowWhenLocked +0x60`) on an actively attached item
/// while leaving all real rigged/attached forms untouched (`#406`/`#412` §1).
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn hide_orphaned_locked_forms(item: *mut Il2CppObject) -> usize {
    use crate::game_sync::il2cpp_ops::{
        get_component_transform, get_transform_parent, set_game_object_active,
    };
    use crate::game_sync::items::{
        OFFSET_ATTACHMENT_ACTIVE, OFFSET_ATTACHMENT_FORMS, OFFSET_ITEM_ATTACHMENT,
        OFFSET_ITEM_LOCK_OBJECTS_WHEN_LOCKED, OFFSET_ITEM_LOCK_OBJECTS_WHEN_UNLOCKED,
        find_item_component,
    };
    use fots_modloader_sdk::il2cpp::read_field;
    unsafe {
        if Il2CppApi::get().is_none() || !is_unity_object_alive(item) {
            return 0;
        }
        let att: *mut Il2CppObject = read_field(item, OFFSET_ITEM_ATTACHMENT);
        if att.is_null() || read_field::<u8>(att, OFFSET_ATTACHMENT_ACTIVE) == 0 {
            return 0;
        }
        let Some(item_tf) = get_component_transform(item) else {
            return 0;
        };
        let Some(lock_comp) = find_item_component(item, types::proto::ITEM_LOCK) else {
            return 0;
        };
        let forms_ptr: *mut Il2CppObject = read_field(att, OFFSET_ATTACHMENT_FORMS);
        let mut active_form_tfs: Vec<usize> = Vec::new();
        if let Some(forms) = Il2CppList::<*mut Il2CppObject>::from_raw(forms_ptr) {
            for &tf in forms.as_slice() {
                if !tf.is_null() {
                    active_form_tfs.push(tf as usize);
                }
            }
        }
        let mut hidden = 0usize;
        for list_off in [
            OFFSET_ITEM_LOCK_OBJECTS_WHEN_LOCKED,
            OFFSET_ITEM_LOCK_OBJECTS_WHEN_UNLOCKED,
        ] {
            let list_ptr: *mut Il2CppObject = read_field(lock_comp, list_off);
            let Some(gos) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) else {
                continue;
            };
            for &go in gos.as_slice() {
                if !is_unity_object_alive(go) {
                    continue;
                }
                let Ok(go_tf) = METHOD_GAME_OBJECT_GET_TRANSFORM.invoke_instance(go, &mut [])
                else {
                    continue;
                };
                if !is_unity_object_alive(go_tf) {
                    continue;
                }
                let parent_tf = get_transform_parent(go_tf).map_or(0, |p| p as usize);
                if should_hide_orphaned_lock_go(
                    go_tf as usize,
                    parent_tf,
                    item_tf as usize,
                    &active_form_tfs,
                ) && set_game_object_active(go, false).is_ok()
                {
                    hidden += 1;
                }
            }
        }
        hidden
    }
}

/// Pure purge predicate for `cleanup_detached_character_attachments` (`#530`/`#531`):
/// - Inactive attachments (`!att_active`) are always stale and purged.
/// - Active item-less virtual attachments (`att_active && att_item_is_null` — e.g. `SetAttitude`,
///   `SetSub`, `SetHop`, carrier, and initial attachments) are NEVER purged.
/// - Active item-backed attachments are purged if the backing item is dead, matches the removed
///   or replaced item, or is no longer owned by `old_owner`.
#[inline]
pub fn should_purge_character_attachment(
    att_active: bool,
    att_item_is_null: bool,
    att_item_alive: bool,
    matches_removed: bool,
    owner_mismatch: bool,
) -> bool {
    if !att_active {
        return true;
    }
    if att_item_is_null {
        return false;
    }
    !att_item_alive || matches_removed || owner_mismatch
}

/// Rebuild `Character.postures (+0xC98)` from surviving `containedAttachments` (`Item::ResetPostures`
/// `0x7F0D20` + `Item::RecalculatePostures` `0x7EC640`) and keep remote clone base Animator layers
/// intact (`#530`/`#531`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub(crate) unsafe fn rebuild_character_postures_after_detach(character: *mut Il2CppObject) {
    unsafe {
        let _ = METHOD_ITEM_RESET_POSTURES.invoke_instance(character, &mut []);
        let _ = METHOD_ITEM_RECALCULATE_POSTURES.invoke_instance(character, &mut []);
        if crate::avatar::is_protected_avatar_ptr(character) {
            let local_anim = crate::game_sync::il2cpp_ops::read_local_character()
                .filter(|&lc| is_unity_object_alive(lc))
                .map_or(core::ptr::null_mut(), |lc| {
                    fots_modloader_sdk::il2cpp::read_field::<*mut Il2CppObject>(
                        lc,
                        offsets::proto::character::instance::ANIMATOR,
                    )
                });
            crate::avatar::pose::assert_clone_animated_base_layers(character, local_anim);
        }
    }
}

/// Stamp canonical `guid` onto `persistent` via `Proto.Persistent::SetGuid(Guid)` (`0x893FA0`,
/// which re-registers in `GuidManager`) and mirror it into `Persistent.cachedGuid (+0x60)`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Persistent`.
pub unsafe fn stamp_canonical_guid(
    persistent: *mut Il2CppObject,
    guid: PersistentGuid,
) -> Result<(), String> {
    unsafe {
        if !is_unity_object_alive(persistent) || guid.is_empty() {
            return Err(
                "stamp_canonical_guid requires live persistent and non-empty guid".to_string(),
            );
        }
        let mut raw = RawGuid { bytes: guid.0 };
        let mut params: [*mut c_void; 1] = [(&mut raw as *mut RawGuid).cast::<c_void>()];
        if let Err(err) = METHOD_PERSISTENT_SET_GUID.invoke_instance(persistent, &mut params) {
            log_warn_host("mp-items", format!("Persistent::SetGuid failed: {err}"));
        }
        write_value_field(
            persistent,
            offsets::proto::persistent::instance::CACHED_GUID,
            raw,
        );
        Ok(())
    }
}

/// Read `UnityEngine.GameObject.get_scene().handle` (`0` for prefab assets not in any scene,
/// non-zero for scene-resident objects) via `fots_modloader_sdk::unity::GameObject::scene_handle`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `UnityEngine.GameObject`.
pub unsafe fn game_object_scene_handle(go: *mut Il2CppObject) -> i32 {
    unsafe { fots_modloader_sdk::unity::GameObject::scene_handle(go) }
}

/// O(1) lookup of a persistent `Proto.Actor` / `Proto.Item` / `Proto.Tether` by `PersistentGuid`
/// via `Proto.GameManager::GetActor(Guid)` (`0x836E70`, `il2cpp_runtime_invoke`).
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn lookup_actor_by_guid(guid: PersistentGuid) -> Option<*mut Il2CppObject> {
    unsafe {
        if guid.is_empty() || Il2CppApi::get().is_none() {
            return None;
        }
        let gm = GameManager::instance().ok()??;
        let gm_ptr = gm.as_ptr();
        if !is_unity_object_alive(gm_ptr) {
            return None;
        }
        let mut raw = RawGuid { bytes: guid.0 };
        let mut params: [*mut c_void; 1] = [(&mut raw as *mut RawGuid).cast::<c_void>()];
        let actor = METHOD_GAME_MANAGER_GET_ACTOR
            .invoke_instance(gm_ptr, &mut params)
            .ok()?;
        is_unity_object_alive(actor).then_some(actor)
    }
}

/// Generate a fresh non-zero `PersistentGuid` (used only when a dynamically spawned object has an
/// empty GUID before network broadcast).
pub fn generate_runtime_guid() -> PersistentGuid {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let lo = nanos ^ (seq.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let hi = (nanos.rotate_left(29)) ^ (seq.wrapping_mul(0xBF58_476D_1CE4_E5B9)) ^ 0x4D50_0002;
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&lo.to_le_bytes());
    bytes[8..].copy_from_slice(&hi.to_le_bytes());
    // Stamp RFC-4122 v4 variant bits so System.Guid.ToString() formats cleanly.
    bytes[7] = (bytes[7] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    PersistentGuid(bytes)
}

/// Allocate a managed `System.String[]` populated with `items` using GC write barriers.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn build_managed_string_array(items: &[String]) -> Option<*mut Il2CppObject> {
    unsafe {
        let api = Il2CppApi::get()?;
        let str_cls = resolve_class(TYPE_SYSTEM_STRING).ok()?;
        let arr = (api.il2cpp_array_new)(str_cls, items.len());
        if arr.is_null() {
            return None;
        }
        let data = (arr as *mut u8).add(size_of::<Il2CppArrayHeader>()) as *mut *mut c_void;
        for (idx, text) in items.iter().enumerate() {
            if let Ok(managed) = Il2CppString::new(text) {
                (api.il2cpp_gc_wbarrier_set_field)(
                    arr,
                    data.add(idx),
                    managed.as_ptr() as *mut c_void,
                );
            }
        }
        Some(arr)
    }
}

/// Safely decode a managed `string[]` or `List<string>` argument passed to `Item::SetOwner`.
///
/// # Safety
/// `obj` must be null or a valid managed `string[]` / `List<string>` pointer.
pub unsafe fn read_managed_strings_arg(obj: *mut Il2CppObject) -> Vec<String> {
    unsafe {
        if obj.is_null() {
            return Vec::new();
        }
        let is_list = Il2CppApi::get().is_some_and(|api| {
            let cls = (api.il2cpp_object_get_class)(obj as *const Il2CppObject);
            if cls.is_null() {
                return false;
            }
            let name = (api.il2cpp_class_get_name)(cls);
            !name.is_null()
                && core::ffi::CStr::from_ptr(name)
                    .to_string_lossy()
                    .starts_with("List")
        });

        if is_list {
            if let Some(list) = Il2CppList::<*mut RawIl2CppString>::from_raw(obj) {
                return list
                    .as_slice()
                    .iter()
                    .filter_map(|&s| Il2CppString::from_raw(s).map(|m| m.to_rust_string()))
                    .collect();
            }
            return Vec::new();
        }

        if let Some(arr) = Il2CppArray::<*mut RawIl2CppString>::from_raw(obj) {
            let len = arr.len().min(64);
            let slice = core::slice::from_raw_parts(arr.data_ptr(), len);
            return slice
                .iter()
                .filter_map(|&s| Il2CppString::from_raw(s).map(|m| m.to_rust_string()))
                .collect();
        }
        Vec::new()
    }
}
