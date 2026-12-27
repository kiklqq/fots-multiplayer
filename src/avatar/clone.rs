//! Independent cloned dummy remote-player avatar spawning, visual puppet isolation,
//! carrier-handle cleanup, PuppetMaster Kinematic/Ragdoll alignment, and
//! `UnityEngine.Object::Destroy` cleanup.
//!
//! Never repurposes or modifies any ship NPC in `GameManager::characters`.

pub use crate::avatar::clone_guards::{
    LocalCharCloneGuard, OFFSET_BRAIN_SLOTS, OFFSET_GUID_COMPONENT_GUID,
    OFFSET_GUID_COMPONENT_SERIALIZED_GUID, OFFSET_LIST_SIZE, SavedBrainSlots, SavedGuidComponent,
    TYPE_GROVE_BRAIN, TYPE_GUID_COMPONENT, neutralize_brain_slots, neutralize_guid_component,
    restore_brain_slots, restore_guid_component,
};
pub(crate) use crate::avatar::clone_traits::ensure_clone_cloth_normal_update_mode;
pub use crate::avatar::clone_traits::{
    CHARACTER_MODEL_RESTED_TRAITS, OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS,
    OFFSET_PHYSICS_TEAM_TEAM_ID, OFFSET_PHYSICS_TEAM_UPDATE_MODE, OFFSET_TRAIT_FROZEN,
    OFFSET_TRAIT_PREVIOUS_VALUE, OFFSET_TRAIT_VALUE, RVA_BASE_CLOTH_RESET_CLOTH,
    RVA_MAGICA_CLOTH2_IS_VALID, RVA_MAGICA_CLOTH2_RESET_CLOTH, STANDING_TRANSFORM_POS_DEADZONE_M,
    STANDING_TRANSFORM_ROT_DOT_MIN, STANDING_TRANSFORM_VEL_MAX_MPS, TEAM_UPDATE_MODE_NORMAL,
    TYPE_MAGICA_BASE_CLOTH, TYPE_MAGICA_CLOTH2, TYPE_MAGICA_MESH_CLOTH,
    mark_clone_contents_scene_independent, mark_item_scene_independent,
    mark_item_scene_independent_raw, reset_clone_cloth_physics,
    reset_cloned_model_traits_to_rested, set_trait_rested_and_frozen,
    should_skip_standing_transform_write, should_strip_cloned_dummy_item,
};

use crate::avatar::clone_guards::{
    clear_item_persistence_flags, neutralize_nested_contents_recursive, write_ref_or_raw,
};
use crate::avatar::clone_traits::strip_cloned_non_hair_items;
use crate::avatar::hair::{is_hair_or_face_attachment_name, suppress_hidden_item_operables};
use crate::avatar::head_look::{
    configure_cloned_head_look, disable_competing_clone_ik_and_posture,
    set_clone_animator_normal_update_mode,
};
use crate::avatar::peer_actions::inject_custom_peer_operations;
use crate::avatar::pose::{CLICKABLE_CHEST_Y_STANDING, assert_clone_animated_base_layers};
use crate::avatar::puppet::{
    configure_cloned_puppet_master, deactivate_carrier_handles_and_debug_gos,
    read_character_puppet_master, read_character_ragdoll,
};
use crate::avatar::vitals::{
    OFFSET_CHARACTER_ATTITUDE, OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT,
    OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT,
};
use crate::avatar::vitals::{
    OFFSET_CHARACTER_MODEL_CONTENTMENT, OFFSET_CHARACTER_MODEL_EXCITATION,
    OFFSET_CHARACTER_MODEL_MOTIVATION, OFFSET_CHARACTER_MODEL_TEMPLATE_SET, OFFSET_EMOTION_VALUE,
};
use crate::game_sync::{
    METHOD_ANIMATOR_SET_APPLY_ROOT_MOTION, METHOD_OBJECT_DESTROY,
    METHOD_OBJECT_DONT_DESTROY_ON_LOAD, METHOD_OBJECT_INSTANTIATE_POS_ROT,
    METHOD_OBJECT_INSTANTIATE_SINGLE, METHOD_RIGIDBODY_SET_IS_KINEMATIC,
};
use crate::plugin::{log_info_host, log_warn_host};
use crate::protocol::{NetQuat, NetVec3, character_attitude};
use crate::suppress::{SuppressCategory, SuppressGuard};
use fots_modloader_il2cpp::{
    Il2CppApi, Il2CppObject, Il2CppString as RawIl2CppString, Quaternion, Vector3,
};
use fots_modloader_sdk::generated::{offsets, rvas, types};
use fots_modloader_sdk::il2cpp::{
    CachedMethod, CachedRvaMethod, Il2CppClassRef, Il2CppDict, Il2CppList, invoke_dynamic_instance,
    read_field, read_string_field, write_value_field,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    Behaviour, Component, GameObject, ProtoCharacter, Transform, is_unity_object_alive,
    read_unity_object_name,
};
use std::collections::HashSet;

/// Verified `Proto.Actor.visemeSequencer (+0x1C0)` and `VisemeSequencer.targetGameObject (+0x50)`
/// field offsets (`#605`/`#606`).
pub const OFFSET_ACTOR_VISEME_SEQUENCER: usize = 0x1C0;
pub const OFFSET_VISEME_SEQUENCER_TARGET_GO: usize = 0x50;

/// Verified RVAs for AI brain / behavior tree shutdown and safe AOC/hip initialization.
pub const RVA_BRAIN_SHUTDOWN: usize = 0xBFBE20;
pub const RVA_BRAIN_SET_UPDATE_MODE: usize = 0xBFBC30;
pub const RVA_BEHAVIOR_DISABLE_BEHAVIOR: usize = 0xC348B0;
pub const RVA_CHARACTER_SET_DEFAULT_AOC: usize = 0x759040;
pub const RVA_CHARACTER_CACHE_ANIMATED_HIP: usize = 0x723990;
pub const RVA_CHARACTER_RECALCULATE_CACHED_SPEED_MULTIPLIERS: usize = 0x748D80;
pub const RVA_BLEND_SHAPES_REBUILD: usize = 0x717D30;
pub const RVA_GAME_OBJECT_GET_COMPONENTS_INTERNAL: usize = 0x2B21470;
pub const RVA_TRANSFORM_SET_PARENT: usize = 0x2B34280;
pub const RVA_TRANSFORM_SET_LOCAL_POSITION: usize = 0x2B35670;
pub const RVA_TRANSFORM_SET_LOCAL_SCALE: usize = 0x2B357B0;
pub const RVA_TRANSFORM_GET_LOSSY_SCALE: usize = 0x2B35060;
pub const RVA_BOX_COLLIDER_SET_CENTER: usize = 0x2B92CF0;
pub const RVA_BOX_COLLIDER_SET_SIZE: usize = 0x2B92D90;
pub const RVA_COLLIDER_SET_IS_TRIGGER: usize = 0x2B945E0;

const TYPE_UNITY_BOX_COLLIDER: fots_modloader_sdk::generated::TypeMeta =
    fots_modloader_sdk::generated::TypeMeta {
        assembly: "UnityEngine.PhysicsModule.dll",
        namespace: "UnityEngine",
        name: "BoxCollider",
        typedef_index: 16829,
    };
const TYPE_UNITY_COLLIDER_CLONE: fots_modloader_sdk::generated::TypeMeta =
    fots_modloader_sdk::generated::TypeMeta {
        assembly: "UnityEngine.PhysicsModule.dll",
        namespace: "UnityEngine",
        name: "Collider",
        typedef_index: 16825,
    };

static METHOD_TRANSFORM_SET_PARENT: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::TRANSFORM,
    b"SetParent\0",
    2,
    RVA_TRANSFORM_SET_PARENT,
    "UnityEngine.Transform::SetParent",
);
static METHOD_TRANSFORM_SET_LOCAL_POSITION: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::TRANSFORM,
    b"set_localPosition\0",
    1,
    RVA_TRANSFORM_SET_LOCAL_POSITION,
    "UnityEngine.Transform::set_localPosition",
);
static METHOD_TRANSFORM_SET_LOCAL_SCALE: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::TRANSFORM,
    b"set_localScale\0",
    1,
    RVA_TRANSFORM_SET_LOCAL_SCALE,
    "UnityEngine.Transform::set_localScale",
);
static METHOD_TRANSFORM_GET_LOSSY_SCALE: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::TRANSFORM,
    b"get_lossyScale\0",
    0,
    RVA_TRANSFORM_GET_LOSSY_SCALE,
    "UnityEngine.Transform::get_lossyScale",
);
static METHOD_BOX_COLLIDER_SET_CENTER: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_BOX_COLLIDER,
    b"set_center\0",
    1,
    RVA_BOX_COLLIDER_SET_CENTER,
    "UnityEngine.BoxCollider::set_center",
);
static METHOD_BOX_COLLIDER_SET_SIZE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_BOX_COLLIDER,
    b"set_size\0",
    1,
    RVA_BOX_COLLIDER_SET_SIZE,
    "UnityEngine.BoxCollider::set_size",
);
static METHOD_COLLIDER_SET_ENABLED_CLONE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_COLLIDER_CLONE,
    b"set_enabled\0",
    1,
    crate::avatar::puppet::RVA_COLLIDER_SET_ENABLED,
    "UnityEngine.Collider::set_enabled",
);
static METHOD_COLLIDER_SET_IS_TRIGGER: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_COLLIDER_CLONE,
    b"set_isTrigger\0",
    1,
    RVA_COLLIDER_SET_IS_TRIGGER,
    "UnityEngine.Collider::set_isTrigger",
);
static METHOD_GAME_OBJECT_GET_TRANSFORM: CachedMethod = CachedMethod::new(
    types::unity_engine::GAME_OBJECT,
    b"get_transform\0",
    0,
    "UnityEngine.GameObject::get_transform",
);
static METHOD_CHARACTER_RECALCULATE_CACHED_SPEED_MULTIPLIERS: CachedRvaMethod =
    CachedRvaMethod::new(
        types::proto::CHARACTER,
        b"RecalculateCachedSpeedMultipliers\0",
        0,
        RVA_CHARACTER_RECALCULATE_CACHED_SPEED_MULTIPLIERS,
        "Proto.Character::RecalculateCachedSpeedMultipliers",
    );

/// Verified `Proto.Character` cached speed-multiplier arrays dereferenced by `UpdateAnimator`
/// (`0x7631B0`, `#367`) before the first `Animator::SetFloat`/`SetBool` call.
pub const OFFSET_CHARACTER_CACHED_STANDING_SPEED_MULTIPLIERS: usize = 0x5A8;
pub const OFFSET_CHARACTER_CACHED_CROUCH_SPEED_MULTIPLIERS: usize = 0x5B0;
pub const OFFSET_CHARACTER_CACHED_PRONE_SPEED_MULTIPLIERS: usize = 0x5B8;

/// Verified `Proto.Character` base & ragdoll animator layer index offsets (`0xDB4`, `0xDB8`).
pub const OFFSET_CHARACTER_BASE_ANIMATOR_LAYER_INDEX: usize = 0xDB4;
pub const OFFSET_CHARACTER_RAGDOLL_ANIMATOR_LAYER_INDEX: usize = 0xDB8;

/// Ensure `clone_char`'s `cached{Standing,Crouch,Prone}SpeedMultipliers` (`+0x5A8..+0x5B8`) are
/// populated by calling `Proto.Character::RecalculateCachedSpeedMultipliers()` (`0x748D80`, 0 args)
/// whenever `force == true` or any cached array pointer is null (`#367`/`#368`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub(crate) unsafe fn ensure_cloned_speed_multipliers(
    clone_char: *mut Il2CppObject,
    force: bool,
) -> bool {
    unsafe {
        if !is_unity_object_alive(clone_char) {
            return false;
        }
        let needs_recalc = force
            || read_field::<usize>(
                clone_char,
                OFFSET_CHARACTER_CACHED_STANDING_SPEED_MULTIPLIERS,
            ) == 0
            || read_field::<usize>(clone_char, OFFSET_CHARACTER_CACHED_CROUCH_SPEED_MULTIPLIERS)
                == 0
            || read_field::<usize>(clone_char, OFFSET_CHARACTER_CACHED_PRONE_SPEED_MULTIPLIERS)
                == 0;
        if !needs_recalc {
            return true;
        }
        if let Err(err) = METHOD_CHARACTER_RECALCULATE_CACHED_SPEED_MULTIPLIERS.call0(clone_char) {
            log_warn_host(
                "mp-avatar",
                format!(
                    "Character::RecalculateCachedSpeedMultipliers failed on clone=0x{:X}: {err}",
                    clone_char as usize
                ),
            );
            return false;
        }
        true
    }
}

/// Read `UnityEngine.GameObject::get_transform()` safely (never passing a `GameObject` to
/// `Component::transform`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `UnityEngine.GameObject`.
pub(crate) unsafe fn get_game_object_transform(go: *mut Il2CppObject) -> Option<*mut Il2CppObject> {
    unsafe {
        if !is_unity_object_alive(go) {
            return None;
        }
        METHOD_GAME_OBJECT_GET_TRANSFORM
            .call0(go)
            .ok()
            .filter(|&t| is_unity_object_alive(t))
    }
}

/// Write `UnityEngine.Transform::set_localPosition(Vector3)` via `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `UnityEngine.Transform`.
pub(crate) unsafe fn set_transform_local_position(tf: *mut Il2CppObject, mut pos: Vector3) {
    unsafe {
        if is_unity_object_alive(tf) {
            let _ = METHOD_TRANSFORM_SET_LOCAL_POSITION.call1(tf, &mut pos);
        }
    }
}

/// Verified `Proto.BlendShapesController` instance field offsets (`dump.cs` TypeDefIndex 1986).
pub const OFFSET_BLEND_SHAPES_CHARACTER: usize = 0x30;
pub const OFFSET_BLEND_SHAPES_WRAPPERS: usize = 0x38;
pub const OFFSET_BLEND_SHAPES_SMR_BODY: usize = 0x50;

/// Verified `Proto.Character.clickables` (`List<GameObject>`) & `Proto.ReferenceCharacter`
/// (`TypeDefIndex 2928`, `character +0x18`) offsets for native `DetectOperables` hover/menu support.
pub const OFFSET_CHARACTER_CLICKABLES: usize = 0x9F8;
pub const OFFSET_CHARACTER_INITIALIZED: usize = 0xE84;
pub const TYPE_REFERENCE_CHARACTER: fots_modloader_sdk::generated::TypeMeta =
    fots_modloader_sdk::generated::TypeMeta {
        assembly: "Assembly-CSharp.dll",
        namespace: "Proto",
        name: "ReferenceCharacter",
        typedef_index: 2928,
    };
pub const OFFSET_REFERENCE_CHARACTER_CHAR: usize = 0x18;

/// Verified `Proto.Character` cached capability flags (`dump.cs`).
pub const OFFSET_CHARACTER_HAS_MODEL: usize = 0xEB8;
pub const OFFSET_CHARACTER_HAS_RAGDOLL: usize = 0xEB9;
pub const OFFSET_CHARACTER_HAS_PUPPET: usize = 0xEBA;

/// Verified `Proto.Character` private animator layer indices populated by `Character::Start`
/// (`0xDB4..=0xDDC`), copied from `localChar` so `UpdateAnimator` works cleanly with `cloneChar`
/// `MonoBehaviour` disabled.
pub const CHARACTER_ANIMATOR_LAYER_OFFSETS: [usize; 11] = [
    0xDB4, 0xDB8, 0xDBC, 0xDC0, 0xDC4, 0xDC8, 0xDCC, 0xDD0, 0xDD4, 0xDD8, 0xDDC,
];

/// Control mode enum value for `Proto.Character` (`0 = Animated`).
pub const CHARACTER_CONTROL_MODE_ANIMATED: i32 = 0;

/// Maximum number of parent hops walked when locating the lowest common ancestor of
/// `localChar` and its `PuppetMaster`.
const MAX_ANCESTOR_HOPS: usize = 8;

/// Return the lowest common ancestor address shared by two ancestor chains ordered from
/// node -> parent -> grandparent -> ...
pub fn find_lowest_common_ancestor(chain_a: &[usize], chain_b: &[usize]) -> Option<usize> {
    chain_a
        .iter()
        .copied()
        .find(|&addr| addr != 0 && chain_b.contains(&addr))
}

unsafe fn collect_transform_ancestors(start: *mut Il2CppObject) -> Vec<usize> {
    unsafe {
        let mut chain = Vec::with_capacity(MAX_ANCESTOR_HOPS + 1);
        let mut cur = start;
        for _ in 0..=MAX_ANCESTOR_HOPS {
            if !is_unity_object_alive(cur) {
                break;
            }
            let addr = cur as usize;
            if chain.contains(&addr) {
                break;
            }
            chain.push(addr);
            let Some(parent) = Transform::parent(cur) else {
                break;
            };
            cur = parent;
        }
        chain
    }
}

/// Determine the root `GameObject` to clone for `local_char`: collect up to 8 ancestors of
/// `local_char.transform` and `local_char->ragdollController->puppetMaster.transform` and return
/// their lowest common ancestor `GameObject` so the cloned hierarchy owns an independent
/// `PuppetMaster` (never silently aliasing Host's `local_pm`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub(crate) unsafe fn resolve_clone_root_go(
    local_char: *mut Il2CppObject,
) -> Result<*mut Il2CppObject, String> {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return Err("localChar is null or destroyed".to_string());
        }
        let local_go = Component::game_object(local_char)
            .ok_or_else(|| "localChar.gameObject is null".to_string())?;

        let Some(local_tf) = Component::transform(local_char) else {
            return Ok(local_go);
        };

        let pm = read_character_puppet_master(local_char);
        if is_unity_object_alive(pm)
            && let Some(pm_tf) = Component::transform(pm)
        {
            let local_chain = collect_transform_ancestors(local_tf);
            let pm_chain = collect_transform_ancestors(pm_tf);
            if let Some(lca_addr) = find_lowest_common_ancestor(&local_chain, &pm_chain)
                && let Some(lca_go) = Component::game_object(lca_addr as *mut Il2CppObject)
            {
                return Ok(lca_go);
            }
            log_warn_host(
                "mp-avatar",
                "no common ancestor within 8 parent levels between localChar and PuppetMaster; falling back to localChar.gameObject (PuppetMaster aliasing guard active)",
            );
        }

        Ok(local_go)
    }
}

/// Clone `root_go` with the 1-arg `Object::Instantiate(Object)` (`0x2B24F20`) overload FIRST so
/// `Target` and `PuppetMaster` preserve identical local alignment during `PuppetMaster::Awake`.
unsafe fn instantiate_root_go(
    root_go: *mut Il2CppObject,
    pos: NetVec3,
    rot: NetQuat,
) -> Result<*mut Il2CppObject, String> {
    unsafe {
        match METHOD_OBJECT_INSTANTIATE_SINGLE.invoke_static_verified_rva(
            rvas::unity_engine::object::INSTANTIATE_A1.rva,
            &mut il2cpp_args![root_go],
        ) {
            Ok(obj) if is_unity_object_alive(obj) => Ok(obj),
            _ => {
                let mut pos_v: Vector3 = pos.into();
                let mut rot_q: Quaternion = rot.normalized().into();
                METHOD_OBJECT_INSTANTIATE_POS_ROT.invoke_static_verified_rva(
                    rvas::unity_engine::object::INSTANTIATE_A3.rva,
                    &mut il2cpp_args![root_go, &mut pos_v, &mut rot_q],
                )
            }
        }
    }
}

unsafe fn find_cloned_character_component(
    clone_root_go: *mut Il2CppObject,
) -> Result<*mut Il2CppObject, String> {
    unsafe {
        GameObject::get_component_in_children_meta(clone_root_go, ProtoCharacter::META, true)
            .or_else(|| GameObject::get_component_meta(clone_root_go, ProtoCharacter::META))
            .ok_or_else(|| {
                "cloned root GameObject has no live Proto.Character component".to_string()
            })
    }
}

/// Clone `local_char` safely under [`LocalCharCloneGuard`], verify the cloned `Proto.Character`
/// is distinct from `local_char`, and mark `clone_root_go` with `DontDestroyOnLoad`.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub(crate) unsafe fn clone_local_character_dummy(
    local_char: *mut Il2CppObject,
    initial_pos: NetVec3,
    initial_rot: NetQuat,
) -> Result<(*mut Il2CppObject, *mut Il2CppObject), String> {
    unsafe {
        let _items_guard = SuppressGuard::enter(SuppressCategory::Items);
        let root_go = resolve_clone_root_go(local_char)?;

        let clone_root_go = {
            let _guard = LocalCharCloneGuard::enter_with_root(local_char, root_go)?;
            instantiate_root_go(root_go, initial_pos, initial_rot)?
        };

        if !is_unity_object_alive(clone_root_go) || clone_root_go == root_go {
            return Err("Object::Instantiate returned null or non-distinct GameObject".to_string());
        }

        let clone_char = match find_cloned_character_component(clone_root_go) {
            Ok(c) if c != local_char && is_unity_object_alive(c) => c,
            Ok(_) => {
                destroy_cloned_root_go(clone_root_go);
                return Err("cloned Proto.Character aliased localChar".to_string());
            }
            Err(err) => {
                destroy_cloned_root_go(clone_root_go);
                return Err(err);
            }
        };

        if let Err(err) =
            METHOD_OBJECT_DONT_DESTROY_ON_LOAD.invoke_static(&mut il2cpp_args![clone_root_go])
        {
            log_warn_host(
                "mp-avatar",
                format!("DontDestroyOnLoad failed for cloned dummy: {err}"),
            );
        }

        Ok((clone_root_go, clone_char))
    }
}

#[inline]
unsafe fn read_live_field_ptr(obj: *mut Il2CppObject, offset: usize) -> *mut Il2CppObject {
    unsafe {
        if is_unity_object_alive(obj) {
            read_field(obj, offset)
        } else {
            core::ptr::null_mut()
        }
    }
}

/// Ensure a cloned dummy's `Proto.BlendShapesController (+0x840)` has its `character (+0x30)` and
/// `smrBody (+0x50)` bound to the clone and invoke `BlendShapesController::Rebuild()` (`0x717D30`)
/// so `wrappers (+0x38)` is guaranteed non-empty before any `Item::SetOwner` ->
/// `Character::RefreshShapeDrivers` (`0x74F660`) calls `wrappers.get_Item(0)`.
///
/// # Safety
/// Must be called on the Unity main thread with live `clone_char` (and optional `local_char`).
pub(crate) unsafe fn rebuild_cloned_blend_shapes(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return;
        }
        let local_bsc = read_live_field_ptr(
            local_char,
            offsets::proto::character::instance::BLEND_SHAPES_CONTROLLER,
        );
        let clone_bsc: *mut Il2CppObject = read_field(
            clone_char,
            offsets::proto::character::instance::BLEND_SHAPES_CONTROLLER,
        );
        if !is_unity_object_alive(clone_bsc) || (!local_bsc.is_null() && clone_bsc == local_bsc) {
            return;
        }
        write_ref_or_raw(clone_bsc, OFFSET_BLEND_SHAPES_CHARACTER, clone_char);
        let clone_model: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::character::instance::MODEL);
        if is_unity_object_alive(clone_model) {
            let clone_body: *mut Il2CppObject =
                read_field(clone_model, offsets::proto::character_model::instance::BODY);
            if is_unity_object_alive(clone_body) {
                write_ref_or_raw(clone_bsc, OFFSET_BLEND_SHAPES_SMR_BODY, clone_body);
            }
        }
        let _ = invoke_dynamic_instance(
            clone_bsc,
            b"Rebuild\0",
            0,
            &mut [],
            "BlendShapesController::Rebuild",
        );
    }
}

/// Verify & repair `clone_char.clickables (+0x9F8)` after `Object::Instantiate` so Unity's
/// `Proto.Character::DetectOperables` (`0x727EB0`) detects the remote peer natively on hover
/// (showing nickname + ActionWheel interaction menu + allowing item use/attachment):
/// - Activates every clickable `GameObject` in `clone_char.clickables`.
/// - Rebinds every `Proto.ReferenceCharacter.character (+0x18)` on each clickable (and its
///   children) to `clone_char` so none remain aliased to `localChar` (which `DetectOperables`
///   skips as self!).
///
/// Returns `(active_clickables, all_refs_valid)`.
///
/// # Safety
/// Must be called on the Unity main thread with live `clone_char` (and optional `local_char`).
pub unsafe fn verify_and_activate_clone_clickables(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> (usize, bool) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return (0, false);
        }
        let list_ptr: *mut Il2CppObject = read_field(clone_char, OFFSET_CHARACTER_CLICKABLES);
        let Some(list) =
            fots_modloader_sdk::il2cpp::Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr)
        else {
            return (0, false);
        };

        let local_tf = Component::transform(local_char).unwrap_or(core::ptr::null_mut());
        // Parent `clickables[0]` directly onto `clone_char`'s ROOT `Transform` (NOT `BONE_CHEST`!)
        // so the hover/ActionWheel UI prompt never inherits breathing/bone sway or 1-frame `LateUpdate`
        // AABB jitter (`#268`). `drive_dummy_pose` keeps its stance height & ragdoll world anchor
        // rock-solid and EMA-smoothed with `Quaternion::IDENTITY` world rotation.
        let target_parent =
            Component::transform(clone_char).filter(|&tf| local_tf.is_null() || tf != local_tf);

        let mut active_count = 0usize;
        let mut all_valid = true;
        for (idx, &go) in list.as_slice().iter().enumerate() {
            if !is_unity_object_alive(go) {
                continue;
            }
            // Rebind every ReferenceCharacter to `clone_char` even on secondary clickables.
            for rc in GameObject::get_components_in_children(go, TYPE_REFERENCE_CHARACTER, true) {
                let cur: *mut Il2CppObject = read_field(rc, OFFSET_REFERENCE_CHARACTER_CHAR);
                if cur != clone_char {
                    write_ref_or_raw(rc, OFFSET_REFERENCE_CHARACTER_CHAR, clone_char);
                    let after: *mut Il2CppObject = read_field(rc, OFFSET_REFERENCE_CHARACTER_CHAR);
                    if after != clone_char {
                        all_valid = false;
                    }
                }
            }

            // Keep ONE clean, centered, torso-wide hitbox (`idx == 0`) on `clone_char`'s root
            // Transform and disable duplicate secondary slabs (`idx > 0`) so `front` and `back`
            // triggers never fight or flicker `closestColliderToFocus.bounds.center` (`#222`/`#268`).
            if idx > 0 {
                let _ = GameObject::set_active(go, false);
                continue;
            }

            let click_tf = get_game_object_transform(go);
            if let (Some(parent_tf), Some(click_tf)) = (target_parent, click_tf) {
                let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
                if Transform::parent(click_tf) != Some(parent_tf) {
                    let mut world_pos_stays: u8 = 0;
                    let _ = METHOD_TRANSFORM_SET_PARENT.call2(
                        click_tf,
                        parent_tf,
                        &mut world_pos_stays,
                    );
                }
                let chest_pos = Vector3 {
                    x: 0.0,
                    y: CLICKABLE_CHEST_Y_STANDING,
                    z: 0.0,
                };
                let mut one_scale = Vector3 {
                    x: 1.0,
                    y: 1.0,
                    z: 1.0,
                };
                set_transform_local_position(click_tf, chest_pos);
                let _ = Transform::set_rotation(click_tf, NetQuat::IDENTITY.into());
                let _ = METHOD_TRANSFORM_SET_LOCAL_SCALE.call1(click_tf, &mut one_scale);

                // Read world `lossyScale` of `click_tf` so the BoxCollider achieves an exact, generous
                // `(0.48, 0.72, 0.36) m` world-space torso hitbox regardless of Genesis8 bone scale.
                let (sx, sy, sz) = METHOD_TRANSFORM_GET_LOSSY_SCALE
                    .call0(click_tf)
                    .ok()
                    .filter(|p| !p.is_null())
                    .map(|boxed| {
                        let v = read_field::<Vector3>(boxed, core::mem::size_of::<Il2CppObject>());
                        (
                            if v.x.is_finite() && v.x.abs() > 1e-3 {
                                v.x.abs()
                            } else {
                                1.0
                            },
                            if v.y.is_finite() && v.y.abs() > 1e-3 {
                                v.y.abs()
                            } else {
                                1.0
                            },
                            if v.z.is_finite() && v.z.abs() > 1e-3 {
                                v.z.abs()
                            } else {
                                1.0
                            },
                        )
                    })
                    .unwrap_or((1.0, 1.0, 1.0));

                for bc in GameObject::get_components_in_children(go, TYPE_UNITY_BOX_COLLIDER, true)
                {
                    let mut center = Vector3 {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                    };
                    let mut size = Vector3 {
                        x: 0.48 / sx,
                        y: 0.72 / sy,
                        z: 0.36 / sz,
                    };
                    let mut enabled: u8 = 1;
                    let mut trigger: u8 = 1;
                    let _ = METHOD_BOX_COLLIDER_SET_CENTER.call1(bc, &mut center);
                    let _ = METHOD_BOX_COLLIDER_SET_SIZE.call1(bc, &mut size);
                    let _ = METHOD_COLLIDER_SET_IS_TRIGGER.call1(bc, &mut trigger);
                    let _ = METHOD_COLLIDER_SET_ENABLED_CLONE.call1(bc, &mut enabled);
                }
            }
            let _ = GameObject::set_active(go, true);
            active_count += 1;
        }

        // Suppress hidden body-part items (`Scalp`, hair, brows, lashes — `displayedOnScreen == 0`)
        // so they NEVER show up as hover triggers or steal `operableOfInterest` from `clone_char`.
        suppress_hidden_item_operables(clone_char);

        // Also scan under clone_char's own GameObject in case clickables weren't all listed.
        if let Some(char_go) = Component::game_object(clone_char) {
            for rc in
                GameObject::get_components_in_children(char_go, TYPE_REFERENCE_CHARACTER, true)
            {
                let cur: *mut Il2CppObject = read_field(rc, OFFSET_REFERENCE_CHARACTER_CHAR);
                if cur != clone_char {
                    write_ref_or_raw(rc, OFFSET_REFERENCE_CHARACTER_CHAR, clone_char);
                    let after: *mut Il2CppObject = read_field(rc, OFFSET_REFERENCE_CHARACTER_CHAR);
                    if after != clone_char {
                        all_valid = false;
                    }
                }
            }
        }

        (active_count, active_count > 0 && all_valid)
    }
}

/// Configure `clone_char` as an isolated, interactable, symmetric visual puppet with AI/NavMesh/root
/// motion disabled, carrier handles hidden, and `PuppetMaster` enabled in `Kinematic` mode ONLY when
/// all three Host-protection & zero-NRE safety invariants pass.
///
/// # Safety
/// Must be called on the Unity main thread with live `local_char` and cloned `clone_char`.
pub(crate) unsafe fn configure_cloned_dummy(
    local_char: *mut Il2CppObject,
    clone_root_go: *mut Il2CppObject,
    clone_char: *mut Il2CppObject,
    initial_pos: NetVec3,
    initial_rot: NetQuat,
) -> Result<(), String> {
    unsafe {
        let _items_guard = SuppressGuard::enter(SuppressCategory::Items);
        if !is_unity_object_alive(clone_char) {
            return Err("configure_cloned_dummy called on null/destroyed character".to_string());
        }
        if clone_char == local_char {
            return Err(
                "configure_cloned_dummy refused: clone_char aliases local_char".to_string(),
            );
        }

        let local_model =
            read_live_field_ptr(local_char, offsets::proto::character::instance::MODEL);
        let clone_model: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::character::instance::MODEL);
        if !local_model.is_null() && clone_model == local_model {
            log_warn_host(
                "mp-avatar",
                "cloned dummy Character.model aliases localChar.model — aborting dummy setup",
            );
            return Err("cloned Character.model aliased localChar.model".to_string());
        }

        let local_anim =
            read_live_field_ptr(local_char, offsets::proto::character::instance::ANIMATOR);
        let local_rb =
            read_live_field_ptr(local_char, offsets::proto::character::instance::RIGIDBODY);
        let local_nav = read_live_field_ptr(
            local_char,
            offsets::proto::character::instance::NAV_MESH_AGENT,
        );

        clear_item_persistence_flags(clone_char);
        write_value_field::<u8>(
            clone_char,
            offsets::proto::actor::instance::SCENE_INDEPENDENT,
            1,
        );
        write_value_field::<u8>(clone_char, offsets::proto::operable::instance::AVAILABLE, 1);
        write_ref_or_raw(
            clone_char,
            offsets::proto::generic_controller::instance::PLAYER,
            core::ptr::null_mut(),
        );
        write_value_field::<i32>(
            clone_char,
            offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX,
            -1,
        );
        write_value_field::<i32>(
            clone_char,
            offsets::proto::character::instance::CONTROL_MODE,
            CHARACTER_CONTROL_MODE_ANIMATED,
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
        write_value_field::<f32>(
            clone_char,
            offsets::proto::character::instance::SPEED_FACTOR_FOR_AI,
            1.0,
        );
        write_value_field::<u8>(
            clone_char,
            offsets::proto::character::instance::IS_CONTROLLED_BY_PLAYER,
            0,
        );

        // Strip cloned virtual `item == null` attitude/sub attachments from `containedAttachments`
        // BEFORE zeroing `+0xBF8`/`+0xC00` so a fresh clone never inherits the viewer's Submissive
        // or kneeling posture (`#464`, `#591`/`#592`).
        let _ = crate::avatar::attitude::strip_cloned_virtual_attitude_attachments(
            clone_char, local_char,
        );
        write_ref_or_raw(
            clone_char,
            OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT,
            core::ptr::null_mut(),
        );
        write_ref_or_raw(
            clone_char,
            OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT,
            core::ptr::null_mut(),
        );
        write_value_field::<i32>(
            clone_char,
            OFFSET_CHARACTER_ATTITUDE,
            i32::from(character_attitude::CASUAL),
        );

        // Decouple `clone_char.visemeSequencer (+0x1C0)` from `local_char` so cloned lip-sync
        // sequencers never alias `local_char.gameObject` (`#605`/`#606`).
        let clone_viseme: *mut Il2CppObject = read_field(clone_char, OFFSET_ACTOR_VISEME_SEQUENCER);
        let local_viseme: *mut Il2CppObject = if is_unity_object_alive(local_char) {
            read_field(local_char, OFFSET_ACTOR_VISEME_SEQUENCER)
        } else {
            core::ptr::null_mut()
        };
        if !clone_viseme.is_null() && clone_viseme == local_viseme {
            write_ref_or_raw(
                clone_char,
                OFFSET_ACTOR_VISEME_SEQUENCER,
                core::ptr::null_mut(),
            );
        } else if is_unity_object_alive(clone_viseme)
            && let Some(clone_go) = Component::game_object(clone_char)
        {
            write_ref_or_raw(clone_viseme, OFFSET_VISEME_SEQUENCER_TARGET_GO, clone_go);
        }

        // CRITICAL T-Pose fix: clear `animatorControllerIsInstantiated` & `aoc` BEFORE invoking
        // `SetDefaultAOC()` so `clone_char` instantiates its OWN independent `AnimatorOverrideController`
        // without calling `UnityEngine.Object::Destroy` on `localChar`'s shared live AOC!
        write_value_field::<u8>(
            clone_char,
            offsets::proto::character::instance::ANIMATOR_CONTROLLER_IS_INSTANTIATED,
            0,
        );
        write_ref_or_raw(
            clone_char,
            offsets::proto::character::instance::AOC,
            core::ptr::null_mut(),
        );
        let _ = invoke_dynamic_instance(
            clone_char,
            b"SetDefaultAOC\0",
            0,
            &mut [],
            "Character::SetDefaultAOC",
        );

        // Copy private animator layer indices from `localChar`, populate cached speed-multiplier
        // arrays (`#367`/`#368`), assert base=1.0 / ragdoll=0.0 layer weights after `SetDefaultAOC()`,
        // and cache animated hip so `UpdateAnimator` never throws NRE or stalls in idle.
        if is_unity_object_alive(local_char) {
            for &layer_off in &CHARACTER_ANIMATOR_LAYER_OFFSETS {
                let idx: i32 = read_field(local_char, layer_off);
                write_value_field::<i32>(clone_char, layer_off, idx);
            }
        }
        let _ = ensure_cloned_speed_multipliers(clone_char, true);
        assert_clone_animated_base_layers(clone_char, local_anim);
        let clone_ragdoll = read_character_ragdoll(clone_char);
        write_value_field::<u8>(
            clone_char,
            OFFSET_CHARACTER_HAS_MODEL,
            u8::from(is_unity_object_alive(clone_model)),
        );
        write_value_field::<u8>(
            clone_char,
            OFFSET_CHARACTER_HAS_RAGDOLL,
            u8::from(!clone_ragdoll.is_null()),
        );
        // Start with `hasPuppet = 0` until `configure_cloned_puppet_master` confirms `pm_enabled` (`#412`).
        write_value_field::<u8>(clone_char, OFFSET_CHARACTER_HAS_PUPPET, 0);
        let _ = invoke_dynamic_instance(
            clone_char,
            b"CacheAnimatedHip\0",
            0,
            &mut [],
            "Character::CacheAnimatedHip",
        );

        // Keep `clone_char` MonoBehaviour ENABLED (`isActiveAndEnabled == true` + `Operable.available
        // = 1`) so `Proto.Character::DetectOperables` (`0x727EB0`) natively shows hover nickname,
        // ActionWheel interaction menu, and item use/attachment on remote peers! Destructive lifecycle
        // callbacks (`Start`, `Update`, `ExecuteFixedUpdate`, `LateUpdate`, `OnEnable`,
        // `RefreshPuppetActivity`) are blocked cleanly by `is_protected_avatar_ptr` early-return hooks.
        write_value_field::<u8>(clone_char, OFFSET_CHARACTER_INITIALIZED, 1);
        let _ = Behaviour::set_enabled(clone_char, true);
        let _ = inject_custom_peer_operations(clone_char, local_char);
        let (clickables_active, clickables_valid) =
            verify_and_activate_clone_clickables(clone_char, local_char);
        configure_cloned_head_look(local_char, clone_char);
        disable_competing_clone_ik_and_posture(local_char, clone_root_go, clone_char);

        // Reset & freeze all 14 `CharacterModel` traits (stamina=1.0, pleasure/orgasm/wetness/oil/
        // sweat=0.0, frozen=1), disable `allowChangingSkinMaterials` (protects shared template physic
        // materials), and disable `CharacterModel`'s FixedUpdate so the dummy breathes calmly.
        let traits_reset = if is_unity_object_alive(clone_model) {
            write_value_field::<u8>(
                clone_model,
                OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS,
                0,
            );
            // `templateSet (+0x200)` is a non-serialized private bool; restore it to 1 when `template`
            // is alive so `Character::UpdateSkinShine()` (`0x7666A0`) does not early-return on clones.
            let tmpl: *mut Il2CppObject = read_field(
                clone_model,
                offsets::proto::character_model::instance::TEMPLATE,
            );
            if is_unity_object_alive(tmpl) {
                write_value_field::<u8>(clone_model, OFFSET_CHARACTER_MODEL_TEMPLATE_SET, 1);
            }
            for emo_off in [
                OFFSET_CHARACTER_MODEL_CONTENTMENT,
                OFFSET_CHARACTER_MODEL_EXCITATION,
                OFFSET_CHARACTER_MODEL_MOTIVATION,
            ] {
                let emo: *mut Il2CppObject = read_field(clone_model, emo_off);
                if !emo.is_null() {
                    write_value_field::<f32>(emo, OFFSET_EMOTION_VALUE, 0.0);
                }
            }
            let _ = Behaviour::set_enabled(clone_model, false);
            reset_cloned_model_traits_to_rested(clone_model, local_model)
        } else {
            0
        };

        // Strip cloned non-hair worn items (`displayedOnScreen != 0`) so remote `PeerBody(peer_id)`
        // clothes & restraints attach cleanly with zero duplicates; neutralize remaining hidden items.
        let stripped_items = strip_cloned_non_hair_items(clone_char, local_char);
        let mut visited = HashSet::new();
        visited.insert(clone_char as usize);
        let neutralized_items = neutralize_nested_contents_recursive(clone_char, &mut visited);
        let _ = mark_clone_contents_scene_independent(clone_char, local_char);

        // Populate `BlendShapesController.wrappers (+0x38)` on the cloned dummy so `Item::SetOwner` ->
        // `Character::RefreshShapeDrivers` never hits `ArgumentOutOfRangeException` on `wrappers[0]`.
        rebuild_cloned_blend_shapes(clone_char, local_char);

        let (handles_off, debug_off) = deactivate_carrier_handles_and_debug_gos(clone_char);

        let nav_agent: *mut Il2CppObject = read_field(
            clone_char,
            offsets::proto::character::instance::NAV_MESH_AGENT,
        );
        if nav_agent != local_nav {
            let _ = Behaviour::set_enabled(nav_agent, false);
        }

        let brains_ptr: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::actor::instance::BRAINS);
        if let Some(brains) =
            Il2CppDict::<*mut RawIl2CppString, *mut Il2CppObject>::from_raw(brains_ptr)
        {
            for (_, &brain) in brains.iter() {
                if is_unity_object_alive(brain) {
                    let _ = invoke_dynamic_instance(
                        brain,
                        b"Shutdown\0",
                        0,
                        &mut [],
                        "Brain::Shutdown",
                    );
                    let mut mode: i32 = 0;
                    let _ = invoke_dynamic_instance(
                        brain,
                        b"SetUpdateMode\0",
                        1,
                        &mut il2cpp_args![&mut mode],
                        "Brain::SetUpdateMode",
                    );
                    let _ = Behaviour::set_enabled(brain, false);
                }
            }
        }

        let bt_ptr: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::actor::instance::BEHAVIOR_TREES);
        if let Some(bts) = Il2CppDict::<*mut RawIl2CppString, *mut Il2CppObject>::from_raw(bt_ptr) {
            for (_, &bt) in bts.iter() {
                if is_unity_object_alive(bt) {
                    let _ = invoke_dynamic_instance(
                        bt,
                        b"DisableBehavior\0",
                        0,
                        &mut [],
                        "Behavior::DisableBehavior",
                    );
                    let _ = Behaviour::set_enabled(bt, false);
                }
            }
        }

        let rb: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::character::instance::RIGIDBODY);
        if is_unity_object_alive(rb) && rb != local_rb {
            let mut kin: u8 = 1;
            let _ =
                METHOD_RIGIDBODY_SET_IS_KINEMATIC.invoke_instance(rb, &mut il2cpp_args![&mut kin]);
        }

        let anim: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::character::instance::ANIMATOR);
        if !local_anim.is_null() && anim == local_anim {
            log_warn_host(
                "mp-avatar",
                "cloned dummy Animator aliases localChar Animator — skipping Animator rootMotion edit",
            );
        } else if is_unity_object_alive(anim) {
            let mut rm: u8 = 0;
            let _ = METHOD_ANIMATOR_SET_APPLY_ROOT_MOTION
                .invoke_instance(anim, &mut il2cpp_args![&mut rm]);
            // Switch clone `Animator` from `AnimatePhysics (1)` to `Normal (0)` (`#376`) so Unity
            // evaluates bones cleanly every render frame right before `LateUpdate` (0 flicker!).
            set_clone_animator_normal_update_mode(anim, local_anim);
        }

        if let Some(tf) = Component::transform(clone_char) {
            let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
            let _ = Transform::set_position(tf, initial_pos.into());
            let _ = Transform::set_rotation(tf, initial_rot.normalized().into());
        }

        let (pm_enabled, pm_teleported) =
            configure_cloned_puppet_master(local_char, clone_char, initial_pos, initial_rot);
        // Only set `hasPuppet = 1` when `clone_pm` is actually enabled (`#412`) so static
        // `puppetBone != None` attachment forms never parent onto a frozen disabled `clone_pm`.
        write_value_field::<u8>(
            clone_char,
            OFFSET_CHARACTER_HAS_PUPPET,
            u8::from(pm_enabled),
        );
        // Align MagicaCloth V1 hair/breasts to `Normal` update mode + settle springs on spawn (`#511`).
        let _ = reset_clone_cloth_physics(clone_root_go, local_char);

        log_info_host(
            "mp-avatar",
            format!(
                "configured dummy 0x{:X}: clickables={clickables_active}(valid={clickables_valid}), carrier_handles_off={handles_off}, debug_gos_off={debug_off}, items_stripped={stripped_items}, items_neutralized={neutralized_items}, traits_reset={traits_reset}, pm_enabled={pm_enabled}, pm_teleported={pm_teleported}",
                clone_char as usize
            ),
        );

        Ok(())
    }
}

/// Returns `true` if a cloned `Proto.Item` name or prefab name identifies a phantom built-in
/// `"Leash handle"` companion item that should be suppressed & deactivated (`#341`).
#[inline]
pub fn is_stray_leash_handle_name(obj_name: &str, prefab_name: &str) -> bool {
    let n = obj_name.to_ascii_lowercase();
    let p = prefab_name.to_ascii_lowercase();
    n.contains("leash handle")
        || n.contains("leash_handle")
        || p.contains("leash handle")
        || p.contains("leash_handle")
}

/// Suppress and deactivate stray companion `Proto.Item`s cloned inside `clone_root_go` (most
/// notably the built-in hidden `"Leash handle [param:leashhandleleft]"` sibling item that
/// otherwise floats in mid-air at `clone_root_go`'s spawn point when `clone_char` walks away,
/// `#341`). Never touches `clone_char`, `local_char`, or legitimate worn/hair items in
/// `clone_char.contents`.
///
/// # Safety
/// Must be called on the Unity main thread with live `clone_root_go` and `clone_char`.
pub(crate) unsafe fn suppress_stray_root_items(
    clone_root_go: *mut Il2CppObject,
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    unsafe {
        if !is_unity_object_alive(clone_root_go) || !is_unity_object_alive(clone_char) {
            return 0;
        }
        let clone_char_go = Component::game_object(clone_char).unwrap_or(core::ptr::null_mut());
        let local_char_go = Component::game_object(local_char).unwrap_or(core::ptr::null_mut());

        let mut clone_contents: HashSet<usize> = HashSet::new();
        let contents_ptr: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::item::instance::CONTENTS);
        if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) {
            for &it in list.as_slice() {
                if !it.is_null() {
                    clone_contents.insert(it as usize);
                }
            }
        }

        let mut suppressed = 0usize;
        for item in GameObject::get_components_in_children(clone_root_go, types::proto::ITEM, true)
        {
            if !is_unity_object_alive(item) || item == clone_char || item == local_char {
                continue;
            }
            let Some(item_go) = Component::game_object(item) else {
                continue;
            };
            if item_go == clone_root_go || item_go == clone_char_go || item_go == local_char_go {
                continue;
            }
            let obj_name = read_unity_object_name(item).unwrap_or_default();
            let prefab_name =
                read_string_field(item, offsets::proto::persistent::instance::PREFAB_NAME)
                    .unwrap_or_default();
            let displayed: u8 =
                read_field(item, offsets::proto::item::instance::DISPLAYED_ON_SCREEN);
            let in_contents = clone_contents.contains(&(item as usize));

            let is_stray = is_stray_leash_handle_name(&obj_name, &prefab_name)
                || (displayed == 0 && !in_contents && !is_hair_or_face_attachment_name(&obj_name));
            if !is_stray {
                continue;
            }

            write_value_field::<u8>(item, offsets::proto::operable::instance::AVAILABLE, 0);
            write_value_field::<u8>(item, offsets::proto::persistent::instance::IS_PERSISTENT, 0);
            for col in
                GameObject::get_components_in_children(item_go, TYPE_UNITY_COLLIDER_CLONE, true)
            {
                let mut off: u8 = 0;
                let _ = METHOD_COLLIDER_SET_ENABLED_CLONE.call1(col, &mut off);
            }
            let _ = GameObject::set_active(item_go, false);
            suppressed += 1;
        }
        suppressed
    }
}

/// Destroy a cloned dummy's root `GameObject` cleanly via `UnityEngine.Object::Destroy`
/// (`il2cpp_runtime_invoke`).
///
/// # Safety
/// Must be called on the Unity main thread when `Il2CppApi` is initialized.
pub unsafe fn destroy_cloned_root_go(root_go: *mut Il2CppObject) {
    unsafe {
        if Il2CppApi::get().is_none() || !is_unity_object_alive(root_go) {
            return;
        }
        // Deactivate immediately so the disconnected peer vanishes on the exact frame `PeerLeft`
        // arrives rather than lingering until Unity's deferred end-of-frame `Object::Destroy` (`#471`).
        let _ = GameObject::set_active(root_go, false);
        let _ = METHOD_OBJECT_DESTROY.invoke_static(&mut il2cpp_args![root_go]);
    }
}
