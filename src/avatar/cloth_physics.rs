//! TLSF-safe MagicaCloth V1 (`BaseCloth` / `MagicaBoneCloth`), MagicaCloth V2, and `DynamicBone`
//! hair/cloth recovery, anti-cull stabilization, and gravity-transition resets (`#510`, `#567`,
//! `#626`, `#627`).
//!
//! Safety invariants:
//! - Unity main thread only; every managed invocation goes through `il2cpp_runtime_invoke`.
//! - Never calls `OnDispose`/`ChangeData` or touches TLSF `teamId` directly — uses clean
//!   `Behaviour::set_enabled(false) -> restore rest transforms -> set_enabled(true)` followed by
//!   2-arg `BaseCloth::ResetCloth(TeleportMode.Reset, -1.0f)` (`0x19E28D0`).
//! - Never modifies `PhysicsTeam.updateMode (+0x44)` on `local_char` (`force_normal_update_mode =
//!   false` for `local_char`, `true` ONLY for remote clones).
//! - Restores serialized bone rest poses ONLY for `MagicaBoneCloth` (`TypeDefIndex: 11994`, hair),
//!   skipping `MagicaBoneSpring` (breasts) to preserve morph offsets.
//! - Rejects aliased components/transforms whenever an `alias_guard_go` is provided.

use crate::avatar::ragdoll_pose::RVA_TRANSFORM_SET_LOCAL_ROTATION;
use crate::avatar::snapshot_protected_avatar_ptrs;
use crate::protocol::NetVec3;
use crate::suppress::{SuppressCategory, SuppressGuard};
use fots_modloader_il2cpp::{Il2CppClass, Il2CppObject, Quaternion, Vector3};
use fots_modloader_sdk::generated::{TypeMeta, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppList, read_field, resolve_class, write_value_field,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    Behaviour, Component, GameObject, is_unity_object_alive, read_local_character,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Verified `MagicaCloth.BaseCloth` (`MagicaCloth.dll`, `TypeDefIndex: 11957`, base of both
/// `MagicaBoneCloth` hair/skirts and `MagicaBoneSpring` breasts, `#510`/`#512`).
pub const TYPE_MAGICA_BASE_CLOTH: TypeMeta = TypeMeta {
    assembly: "MagicaCloth.dll",
    namespace: "MagicaCloth",
    name: "BaseCloth",
    typedef_index: 11957,
};
/// Verified `MagicaCloth.MagicaBoneCloth` (`MagicaCloth.dll`, `TypeDefIndex: 11994`, `#626`).
/// All 25 FOTS hair prefabs use `MagicaBoneCloth` (distinct from `MagicaBoneSpring` breasts).
pub const TYPE_MAGICA_BONE_CLOTH: TypeMeta = TypeMeta {
    assembly: "MagicaCloth.dll",
    namespace: "MagicaCloth",
    name: "MagicaBoneCloth",
    typedef_index: 11994,
};
/// Verified `MagicaCloth2.MagicaCloth` (`MagicaClothV2.dll`, `TypeDefIndex: 14261`, `#512`).
pub const TYPE_MAGICA_CLOTH2: TypeMeta = TypeMeta {
    assembly: "MagicaClothV2.dll",
    namespace: "MagicaCloth2",
    name: "MagicaCloth",
    typedef_index: 14261,
};
/// Verified `DynamicBone` (`Assembly-CSharp.dll`, `TypeDefIndex: 1080`, `#626`).
pub const TYPE_DYNAMIC_BONE: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "",
    name: "DynamicBone",
    typedef_index: 1080,
};

/// Verified `MagicaCloth.PhysicsTeam` offsets (`dump.cs` TypeDefIndex 12133, `#510`/`#626`).
pub const OFFSET_PHYSICS_TEAM_UPDATE_MODE: usize = 0x44;
pub const OFFSET_PHYSICS_TEAM_CULLING_MODE: usize = 0x48;
pub const OFFSET_PHYSICS_TEAM_TEAM_ID: usize = 0x50;

/// Verified `MagicaCloth.BaseCloth.clothParams` pointer offset (`dump.cs` TypeDefIndex 11957).
pub const OFFSET_BASE_CLOTH_CLOTH_PARAMS: usize = 0x70;
/// Verified `MagicaCloth.ClothParams` teleport-reset offsets (`dump.cs` TypeDefIndex 11991).
pub const OFFSET_CLOTH_PARAMS_USE_RESET_TELEPORT: usize = 0xB0;
pub const OFFSET_CLOTH_PARAMS_TELEPORT_DISTANCE: usize = 0xB4;
pub const OFFSET_CLOTH_PARAMS_TELEPORT_MODE: usize = 0xBC;

/// Verified `MagicaCloth.MagicaBoneCloth` serialized rest-pose list offsets (`dump.cs` TypeDefIndex 11994).
pub const OFFSET_MAGICA_BONE_CLOTH_USE_TRANSFORM_LIST: usize = 0xD8;
pub const OFFSET_MAGICA_BONE_CLOTH_USE_TRANSFORM_POSITION_LIST: usize = 0xE0;
pub const OFFSET_MAGICA_BONE_CLOTH_USE_TRANSFORM_ROTATION_LIST: usize = 0xE8;

/// Verified `PhysicsTeam.TeamUpdateMode.Normal = 0` (`dump.cs`).
pub const TEAM_UPDATE_MODE_NORMAL: i32 = 0;
/// Verified `PhysicsTeam.TeamCullingMode.Off = 100` (`dump.cs` TypeDefIndex 12131, `#626`).
/// Prevents `BaseCloth::OnChangeCalculation` from setting `Flag_Pause (0x100)` when hair bounds
/// drift off-head, which otherwise silently drops `ResetCloth()` calls.
pub const TEAM_CULLING_MODE_OFF: i32 = 100;
/// Verified `ClothParams.TeleportMode.Reset = 0` (`dump.cs` TypeDefIndex 11986, `#626`).
pub const CLOTH_TELEPORT_MODE_RESET: i32 = 0;
/// Default teleport auto-reset threshold (meters) enabled on hair `MagicaBoneCloth` prefabs so
/// sudden carry/elevator/0G snaps reset cleanly instead of jamming hair into head colliders.
pub const HAIR_RESET_TELEPORT_DISTANCE_M: f32 = 0.5;

/// Verified non-ICF RVAs for cloth/hair recovery and stabilization (`#510`/`#512`/`#626`).
pub const RVA_BEHAVIOUR_GET_IS_ACTIVE_AND_ENABLED: usize = 0x2B1E2F0;
pub const RVA_BASE_CLOTH_RESET_CLOTH: usize = 0x19E28A0;
pub const RVA_BASE_CLOTH_RESET_CLOTH_WITH_MODE: usize = 0x19E28D0;
pub const RVA_MAGICA_CLOTH2_IS_VALID: usize = 0x1A1BDA0;
pub const RVA_MAGICA_CLOTH2_RESET_CLOTH: usize = 0x1A1C1F0;
pub const RVA_DYNAMIC_BONE_RESET_PARTICLES_POSITION: usize = 0x67FBB0;
pub const RVA_TRANSFORM_SET_LOCAL_POSITION: usize = 0x2B35670;
pub const RVA_CHARACTER_RECALCULATE_MAGICA_CLOTH_DATA_FROM_ATTACHMENTS: usize = 0x749900;

/// Minimum squared quaternion norm accepted when restoring serialized hair bone local rotations
/// (rejects zero/degenerate quaternions that would cause `ReadBoneJob1` `1.0 / dot(q,q)` NaNs).
const MIN_REST_QUAT_NORM_SQ: f32 = 1e-6;
/// Gravity magnitude thresholds for detecting `0G <-> non-0G` regime transitions.
const GRAVITY_ZERO_REGIME_MAX_LEN: f32 = 0.05;
const GRAVITY_NONZERO_REGIME_MIN_LEN: f32 = 0.10;
const GRAVITY_LARGE_DELTA_MPS2: f32 = 2.0;

static LAST_STABILIZED_LOCAL_CHAR: AtomicUsize = AtomicUsize::new(0);

static METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::BEHAVIOUR,
    b"get_isActiveAndEnabled\0",
    0,
    RVA_BEHAVIOUR_GET_IS_ACTIVE_AND_ENABLED,
    "UnityEngine.Behaviour::get_isActiveAndEnabled",
);
static METHOD_BASE_CLOTH_RESET_CLOTH_WITH_MODE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_MAGICA_BASE_CLOTH,
    b"ResetCloth\0",
    2,
    RVA_BASE_CLOTH_RESET_CLOTH_WITH_MODE,
    "MagicaCloth.BaseCloth::ResetCloth(TeleportMode, float)",
);
static METHOD_MAGICA_CLOTH2_IS_VALID: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_MAGICA_CLOTH2,
    b"IsValid\0",
    0,
    RVA_MAGICA_CLOTH2_IS_VALID,
    "MagicaCloth2.MagicaCloth::IsValid",
);
static METHOD_MAGICA_CLOTH2_RESET_CLOTH: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_MAGICA_CLOTH2,
    b"ResetCloth\0",
    0,
    RVA_MAGICA_CLOTH2_RESET_CLOTH,
    "MagicaCloth2.MagicaCloth::ResetCloth",
);
static METHOD_DYNAMIC_BONE_RESET_PARTICLES_POSITION: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_DYNAMIC_BONE,
    b"ResetParticlesPosition\0",
    0,
    RVA_DYNAMIC_BONE_RESET_PARTICLES_POSITION,
    "DynamicBone::ResetParticlesPosition",
);
static METHOD_TRANSFORM_SET_LOCAL_POSITION: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::TRANSFORM,
    b"set_localPosition\0",
    1,
    RVA_TRANSFORM_SET_LOCAL_POSITION,
    "UnityEngine.Transform::set_localPosition",
);
static METHOD_TRANSFORM_SET_LOCAL_ROTATION: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::TRANSFORM,
    b"set_localRotation\0",
    1,
    RVA_TRANSFORM_SET_LOCAL_ROTATION,
    "UnityEngine.Transform::set_localRotation",
);
static METHOD_CHARACTER_RECALCULATE_MAGICA_CLOTH_DATA: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"RecalculateMagicaClothDataFromAttachments\0",
    0,
    RVA_CHARACTER_RECALCULATE_MAGICA_CLOTH_DATA_FROM_ATTACHMENTS,
    "Proto.Character::RecalculateMagicaClothDataFromAttachments",
);

/// Validate and normalize a serialized `MagicaBoneCloth` rest-pose `(localPosition, localRotation)`
/// pair before writing it back onto a live Unity bone `Transform` (`#626`/`#627`).
///
/// Returns `None` if any component is non-finite (`NaN`/`Inf`) or if `rot` has near-zero norm.
#[inline]
pub fn sanitize_rest_pose_local(pos: Vector3, rot: Quaternion) -> Option<(Vector3, Quaternion)> {
    if !pos.x.is_finite()
        || !pos.y.is_finite()
        || !pos.z.is_finite()
        || !rot.x.is_finite()
        || !rot.y.is_finite()
        || !rot.z.is_finite()
        || !rot.w.is_finite()
    {
        return None;
    }
    let norm_sq = rot.x * rot.x + rot.y * rot.y + rot.z * rot.z + rot.w * rot.w;
    if !norm_sq.is_finite() || norm_sq < MIN_REST_QUAT_NORM_SQ {
        return None;
    }
    let inv_norm = 1.0 / norm_sq.sqrt();
    Some((
        pos,
        Quaternion {
            x: rot.x * inv_norm,
            y: rot.y * inv_norm,
            z: rot.z * inv_norm,
            w: rot.w * inv_norm,
        },
    ))
}

/// Returns `true` when gravity transitions between `0G` and `non-0G` (or jumps by `>= 2.0 m/s²`),
/// warranting a preventative hair `ResetCloth(TeleportMode.Reset, -1.0f)` pass (`#626`/`#627`).
#[inline]
pub fn is_gravity_regime_transition(prev: Option<NetVec3>, next: NetVec3) -> bool {
    if !next.x.is_finite() || !next.y.is_finite() || !next.z.is_finite() {
        return false;
    }
    let Some(p) = prev else {
        return false;
    };
    if !p.x.is_finite() || !p.y.is_finite() || !p.z.is_finite() {
        return false;
    }
    let prev_len = p.length();
    let next_len = next.length();
    let zero_to_nonzero =
        prev_len < GRAVITY_ZERO_REGIME_MAX_LEN && next_len >= GRAVITY_NONZERO_REGIME_MIN_LEN;
    let nonzero_to_zero =
        prev_len >= GRAVITY_NONZERO_REGIME_MIN_LEN && next_len < GRAVITY_ZERO_REGIME_MAX_LEN;
    let dx = next.x - p.x;
    let dy = next.y - p.y;
    let dz = next.z - p.z;
    let delta = (dx * dx + dy * dy + dz * dz).sqrt();
    zero_to_nonzero || nonzero_to_zero || delta >= GRAVITY_LARGE_DELTA_MPS2
}

#[inline]
unsafe fn is_magica_bone_cloth(
    component: *mut Il2CppObject,
    bone_cloth_cls: *mut Il2CppClass,
) -> bool {
    unsafe {
        !component.is_null() && !bone_cloth_cls.is_null() && (*component).klass == bone_cloth_cls
    }
}

unsafe fn configure_hair_bone_cloth_fields(bc: *mut Il2CppObject) {
    unsafe {
        if read_field::<i32>(bc, OFFSET_PHYSICS_TEAM_CULLING_MODE) != TEAM_CULLING_MODE_OFF {
            write_value_field::<i32>(bc, OFFSET_PHYSICS_TEAM_CULLING_MODE, TEAM_CULLING_MODE_OFF);
        }
        // `ClothParams` (`TypeDefIndex: 11991`) is a plain `[Serializable]` managed class (NOT
        // `UnityEngine.Object`), so check `!is_null()` rather than `is_unity_object_alive`.
        let cloth_params: *mut Il2CppObject = read_field(bc, OFFSET_BASE_CLOTH_CLOTH_PARAMS);
        if !cloth_params.is_null() {
            write_value_field::<u8>(cloth_params, OFFSET_CLOTH_PARAMS_USE_RESET_TELEPORT, 1);
            write_value_field::<f32>(
                cloth_params,
                OFFSET_CLOTH_PARAMS_TELEPORT_DISTANCE,
                HAIR_RESET_TELEPORT_DISTANCE_M,
            );
            write_value_field::<i32>(
                cloth_params,
                OFFSET_CLOTH_PARAMS_TELEPORT_MODE,
                CLOTH_TELEPORT_MODE_RESET,
            );
        }
    }
}

unsafe fn invoke_base_cloth_reset_with_mode(bc: *mut Il2CppObject) -> bool {
    unsafe {
        let mut teleport_mode: i32 = CLOTH_TELEPORT_MODE_RESET;
        let mut stabilization_time: f32 = -1.0;
        METHOD_BASE_CLOTH_RESET_CLOTH_WITH_MODE
            .invoke_instance(
                bc,
                &mut il2cpp_args![&mut teleport_mode, &mut stabilization_time],
            )
            .is_ok()
    }
}

unsafe fn restore_bone_cloth_rest_transforms(
    bc: *mut Il2CppObject,
    alias_transforms: &HashSet<usize>,
) -> usize {
    unsafe {
        let tf_list_ptr: *mut Il2CppObject =
            read_field(bc, OFFSET_MAGICA_BONE_CLOTH_USE_TRANSFORM_LIST);
        let pos_list_ptr: *mut Il2CppObject =
            read_field(bc, OFFSET_MAGICA_BONE_CLOTH_USE_TRANSFORM_POSITION_LIST);
        let rot_list_ptr: *mut Il2CppObject =
            read_field(bc, OFFSET_MAGICA_BONE_CLOTH_USE_TRANSFORM_ROTATION_LIST);
        let (Some(tf_list), Some(pos_list), Some(rot_list)) = (
            Il2CppList::<*mut Il2CppObject>::from_raw(tf_list_ptr),
            Il2CppList::<Vector3>::from_raw(pos_list_ptr),
            Il2CppList::<Quaternion>::from_raw(rot_list_ptr),
        ) else {
            return 0;
        };
        let tfs = tf_list.as_slice();
        let positions = pos_list.as_slice();
        let rotations = rot_list.as_slice();
        let count = tfs.len().min(positions.len()).min(rotations.len());
        if count == 0 {
            return 0;
        }
        let _tf_guard = SuppressGuard::enter(SuppressCategory::Transforms);
        let mut restored = 0usize;
        for i in 0..count {
            let tf = tfs[i];
            if !is_unity_object_alive(tf) || alias_transforms.contains(&(tf as usize)) {
                continue;
            }
            let Some((mut pos, mut rot)) = sanitize_rest_pose_local(positions[i], rotations[i])
            else {
                continue;
            };
            let _ = METHOD_TRANSFORM_SET_LOCAL_POSITION
                .invoke_instance(tf, &mut il2cpp_args![&mut pos]);
            let _ = METHOD_TRANSFORM_SET_LOCAL_ROTATION
                .invoke_instance(tf, &mut il2cpp_args![&mut rot]);
            restored += 1;
        }
        restored
    }
}

unsafe fn collect_alias_components(
    alias_guard_go: Option<*mut Il2CppObject>,
    type_meta: TypeMeta,
) -> HashSet<usize> {
    unsafe {
        let mut set = HashSet::new();
        if let Some(guard_go) = alias_guard_go
            && is_unity_object_alive(guard_go)
        {
            for c in GameObject::get_components_in_children(guard_go, type_meta, true) {
                if !c.is_null() {
                    set.insert(c as usize);
                }
            }
        }
        set
    }
}

/// Hard TLSF-safe recovery routine for MagicaCloth V1 (`BaseCloth`), `DynamicBone`, and
/// MagicaCloth V2 under `root_go` (`#626`/`#627`).
///
/// - When `force_normal_update_mode == true` (remote clones ONLY; ALWAYS `false` for `local_char`),
///   writes `PhysicsTeam.updateMode (+0x44) = 0 (Normal)` unconditionally.
/// - For every `MagicaBoneCloth` (hair — skipping `MagicaBoneSpring` breasts): sets
///   `cullingMode = Off (100)` + `clothParams` teleport auto-reset, disables the component
///   (`BaseCloth::OnInactive`), restores every bone in `useTransformList` to its validated
///   serialized rest pose (`useTransformPositionList` / `useTransformRotationList`), re-enables it
///   (`BaseCloth::OnActive`), and invokes 2-arg `BaseCloth::ResetCloth(TeleportMode.Reset, -1.0f)`.
/// - Also resets active `DynamicBone` (`ResetParticlesPosition`) and valid `MagicaCloth2` components.
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn hard_reset_cloth_under_root(
    root_go: *mut Il2CppObject,
    alias_guard_go: Option<*mut Il2CppObject>,
    force_normal_update_mode: bool,
) -> usize {
    unsafe {
        if !is_unity_object_alive(root_go) {
            return 0;
        }
        if let Some(guard_go) = alias_guard_go
            && is_unity_object_alive(guard_go)
            && guard_go == root_go
        {
            return 0;
        }

        let alias_v1 = collect_alias_components(alias_guard_go, TYPE_MAGICA_BASE_CLOTH);
        let alias_v2 = collect_alias_components(alias_guard_go, TYPE_MAGICA_CLOTH2);
        let alias_dyn = collect_alias_components(alias_guard_go, TYPE_DYNAMIC_BONE);
        let alias_tfs = collect_alias_components(alias_guard_go, types::unity_engine::TRANSFORM);
        let bone_cloth_cls = resolve_class(TYPE_MAGICA_BONE_CLOTH)
            .ok()
            .unwrap_or(core::ptr::null_mut());

        let mut reset = 0usize;
        for c in GameObject::get_components_in_children(root_go, TYPE_MAGICA_BASE_CLOTH, true) {
            if !is_unity_object_alive(c) || alias_v1.contains(&(c as usize)) {
                continue;
            }
            if force_normal_update_mode
                && read_field::<i32>(c, OFFSET_PHYSICS_TEAM_UPDATE_MODE) != TEAM_UPDATE_MODE_NORMAL
            {
                write_value_field::<i32>(
                    c,
                    OFFSET_PHYSICS_TEAM_UPDATE_MODE,
                    TEAM_UPDATE_MODE_NORMAL,
                );
            }
            let is_hair_bone_cloth = is_magica_bone_cloth(c, bone_cloth_cls);
            if is_hair_bone_cloth {
                configure_hair_bone_cloth_fields(c);
            }
            let active = METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED
                .call0_unbox::<u8>(c)
                .is_ok_and(|v| v != 0);
            if !active {
                continue;
            }
            let team_id: i32 = read_field(c, OFFSET_PHYSICS_TEAM_TEAM_ID);
            if team_id < 0 {
                continue;
            }

            // Clean TLSF-safe disable -> restore rest transforms -> re-enable -> forced TeleportMode.Reset.
            let _ = Behaviour::set_enabled(c, false);
            if is_hair_bone_cloth {
                let _ = restore_bone_cloth_rest_transforms(c, &alias_tfs);
            }
            let _ = Behaviour::set_enabled(c, true);
            if invoke_base_cloth_reset_with_mode(c) {
                reset += 1;
            }
        }

        for db in GameObject::get_components_in_children(root_go, TYPE_DYNAMIC_BONE, true) {
            if !is_unity_object_alive(db) || alias_dyn.contains(&(db as usize)) {
                continue;
            }
            let active = METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED
                .call0_unbox::<u8>(db)
                .is_ok_and(|v| v != 0);
            if !active {
                continue;
            }
            if METHOD_DYNAMIC_BONE_RESET_PARTICLES_POSITION
                .call0(db)
                .is_ok()
            {
                reset += 1;
            }
        }

        for c in GameObject::get_components_in_children(root_go, TYPE_MAGICA_CLOTH2, true) {
            if !is_unity_object_alive(c) || alias_v2.contains(&(c as usize)) {
                continue;
            }
            let active = METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED
                .call0_unbox::<u8>(c)
                .is_ok_and(|v| v != 0);
            if !active {
                continue;
            }
            let valid = METHOD_MAGICA_CLOTH2_IS_VALID
                .call0_unbox::<u8>(c)
                .is_ok_and(|v| v != 0);
            if !valid {
                continue;
            }
            if METHOD_MAGICA_CLOTH2_RESET_CLOTH.call0(c).is_ok() {
                reset += 1;
            }
        }

        reset
    }
}

/// Hard-reset all MagicaCloth V1/V2 & `DynamicBone` hair/cloth physics on `local_char` without
/// ever modifying `local_char`'s vanilla `PhysicsTeam.updateMode` (`#626`/`#627`).
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn reset_local_cloth_physics(local_char: *mut Il2CppObject) -> usize {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return 0;
        }
        let Some(local_go) = Component::game_object(local_char) else {
            return 0;
        };
        hard_reset_cloth_under_root(local_go, None, false)
    }
}

/// Align every active MagicaCloth V1 (`BaseCloth`: hair `MagicaBoneCloth` + breasts
/// `MagicaBoneSpring`) under `clone_root_go` to `TeamUpdateMode::Normal (0)` and run hard
/// TLSF-safe hair/cloth recovery (including `DynamicBone` and `MagicaCloth2`, `#510`/`#626`/`#627`).
///
/// Strictly skips any component or transform aliased with `local_char`.
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn reset_clone_cloth_physics(
    clone_root_go: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    unsafe {
        let local_go = if is_unity_object_alive(local_char) {
            Component::game_object(local_char)
        } else {
            None
        };
        hard_reset_cloth_under_root(clone_root_go, local_go, true)
    }
}

/// Preventative stabilization on a character's `MagicaBoneCloth` hair components: sets
/// `cullingMode (+0x48) = 100 (TeamCullingMode.Off)`, enables `clothParams` teleport auto-reset,
/// and optionally invokes `Proto.Character::RecalculateMagicaClothDataFromAttachments()` (`0x749900`).
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn stabilize_hair_cloth_under_character(
    character: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    recalculate_attachments: bool,
) -> usize {
    unsafe {
        if !is_unity_object_alive(character) {
            return 0;
        }
        let Some(char_go) = Component::game_object(character) else {
            return 0;
        };
        let alias_guard_go = if is_unity_object_alive(local_char) && character != local_char {
            Component::game_object(local_char)
        } else {
            None
        };
        if let Some(guard_go) = alias_guard_go
            && guard_go == char_go
        {
            return 0;
        }
        let alias_hair = collect_alias_components(alias_guard_go, TYPE_MAGICA_BONE_CLOTH);
        let mut stabilized = 0usize;
        for bc in GameObject::get_components_in_children(char_go, TYPE_MAGICA_BONE_CLOTH, true) {
            if !is_unity_object_alive(bc) || alias_hair.contains(&(bc as usize)) {
                continue;
            }
            configure_hair_bone_cloth_fields(bc);
            stabilized += 1;
        }
        if recalculate_attachments {
            let _ = METHOD_CHARACTER_RECALCULATE_MAGICA_CLOTH_DATA.call0(character);
        }
        stabilized
    }
}

/// One-time O(1) preventative stabilization of `local_char`'s hair `MagicaBoneCloth`s upon entering
/// the playable world (retries until at least one hair `MagicaBoneCloth` is present, then becomes a
/// single atomic comparison per tick, `#627`).
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn ensure_local_hair_cloth_stabilized_once(local_char: *mut Il2CppObject) {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return;
        }
        let addr = local_char as usize;
        if LAST_STABILIZED_LOCAL_CHAR.load(Ordering::Relaxed) == addr {
            return;
        }
        if stabilize_hair_cloth_under_character(local_char, local_char, false) > 0 {
            LAST_STABILIZED_LOCAL_CHAR.store(addr, Ordering::Relaxed);
        }
    }
}

unsafe fn soft_reset_hair_cloth_under_root(
    root_go: *mut Il2CppObject,
    alias_guard_go: Option<*mut Il2CppObject>,
    force_normal_update_mode: bool,
) -> usize {
    unsafe {
        if !is_unity_object_alive(root_go) {
            return 0;
        }
        if let Some(guard_go) = alias_guard_go
            && guard_go == root_go
        {
            return 0;
        }
        let alias_v1 = collect_alias_components(alias_guard_go, TYPE_MAGICA_BASE_CLOTH);
        let bone_cloth_cls = resolve_class(TYPE_MAGICA_BONE_CLOTH)
            .ok()
            .unwrap_or(core::ptr::null_mut());
        let mut reset = 0usize;
        for c in GameObject::get_components_in_children(root_go, TYPE_MAGICA_BASE_CLOTH, true) {
            if !is_unity_object_alive(c) || alias_v1.contains(&(c as usize)) {
                continue;
            }
            if force_normal_update_mode
                && read_field::<i32>(c, OFFSET_PHYSICS_TEAM_UPDATE_MODE) != TEAM_UPDATE_MODE_NORMAL
            {
                write_value_field::<i32>(
                    c,
                    OFFSET_PHYSICS_TEAM_UPDATE_MODE,
                    TEAM_UPDATE_MODE_NORMAL,
                );
            }
            if is_magica_bone_cloth(c, bone_cloth_cls) {
                configure_hair_bone_cloth_fields(c);
            }
            let active = METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED
                .call0_unbox::<u8>(c)
                .is_ok_and(|v| v != 0);
            if !active {
                continue;
            }
            let team_id: i32 = read_field(c, OFFSET_PHYSICS_TEAM_TEAM_ID);
            if team_id < 0 {
                continue;
            }
            if invoke_base_cloth_reset_with_mode(c) {
                reset += 1;
            }
        }
        reset
    }
}

/// Stabilize `cullingMode = Off (100)` + `clothParams` teleport auto-reset and run a soft 2-arg
/// `BaseCloth::ResetCloth(TeleportMode.Reset, -1.0f)` across `local_char` AND all live remote
/// clones during gravity regime transitions (`0G <-> Ship / Earth`, `#626`/`#627`).
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn stabilize_all_hair_cloth_on_gravity_change() -> usize {
    unsafe {
        let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
        let local_go = if is_unity_object_alive(local_char) {
            Component::game_object(local_char)
        } else {
            None
        };
        let mut total = 0usize;
        if let Some(go) = local_go {
            total += soft_reset_hair_cloth_under_root(go, None, false);
        }
        for clone_ptr in snapshot_protected_avatar_ptrs() {
            if !is_unity_object_alive(clone_ptr) || clone_ptr == local_char {
                continue;
            }
            if let Some(clone_go) = Component::game_object(clone_ptr) {
                total += soft_reset_hair_cloth_under_root(clone_go, local_go, true);
            }
        }
        total
    }
}

/// Lightweight pass ensuring every non-aliased MagicaCloth V1 `BaseCloth` component under
/// `clone_root_go` uses `TeamUpdateMode::Normal (0)` instead of `UnityPhysics (1)` (`#566`/`#567`)
/// and every hair `MagicaBoneCloth` keeps `cullingMode = Off (100)` (`#626`/`#627`).
///
/// Performs **zero** `ResetCloth()` calls so hair/breast springs never snap or pop when newly
/// unpacked hair kits or dynamically equipped clothing components settle.
///
/// # Safety
/// Must be called on the Unity main thread.
pub(crate) unsafe fn ensure_clone_cloth_normal_update_mode(
    clone_root_go: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    unsafe {
        if !is_unity_object_alive(clone_root_go) {
            return 0;
        }
        let local_go = if is_unity_object_alive(local_char) {
            Component::game_object(local_char)
        } else {
            None
        };
        if let Some(guard_go) = local_go
            && guard_go == clone_root_go
        {
            return 0;
        }
        let local_v1 = collect_alias_components(local_go, TYPE_MAGICA_BASE_CLOTH);
        let bone_cloth_cls = resolve_class(TYPE_MAGICA_BONE_CLOTH)
            .ok()
            .unwrap_or(core::ptr::null_mut());

        let mut updated = 0usize;
        for c in GameObject::get_components_in_children(clone_root_go, TYPE_MAGICA_BASE_CLOTH, true)
        {
            if !is_unity_object_alive(c) || local_v1.contains(&(c as usize)) {
                continue;
            }
            if read_field::<i32>(c, OFFSET_PHYSICS_TEAM_UPDATE_MODE) != TEAM_UPDATE_MODE_NORMAL {
                write_value_field::<i32>(
                    c,
                    OFFSET_PHYSICS_TEAM_UPDATE_MODE,
                    TEAM_UPDATE_MODE_NORMAL,
                );
                updated += 1;
            }
            if is_magica_bone_cloth(c, bone_cloth_cls) {
                configure_hair_bone_cloth_fields(c);
            }
        }
        updated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn verified_hair_cloth_recovery_constants_and_rvas() {
        assert_eq!(TYPE_MAGICA_BASE_CLOTH.assembly, "MagicaCloth.dll");
        assert_eq!(TYPE_MAGICA_BASE_CLOTH.typedef_index, 11957);
        assert_eq!(TYPE_MAGICA_BONE_CLOTH.assembly, "MagicaCloth.dll");
        assert_eq!(TYPE_MAGICA_BONE_CLOTH.typedef_index, 11994);
        assert_eq!(TYPE_MAGICA_CLOTH2.assembly, "MagicaClothV2.dll");
        assert_eq!(TYPE_MAGICA_CLOTH2.typedef_index, 14261);
        assert_eq!(TYPE_DYNAMIC_BONE.assembly, "Assembly-CSharp.dll");
        assert_eq!(TYPE_DYNAMIC_BONE.typedef_index, 1080);

        assert_eq!(OFFSET_PHYSICS_TEAM_UPDATE_MODE, 0x44);
        assert_eq!(OFFSET_PHYSICS_TEAM_CULLING_MODE, 0x48);
        assert_eq!(OFFSET_PHYSICS_TEAM_TEAM_ID, 0x50);
        assert_eq!(OFFSET_BASE_CLOTH_CLOTH_PARAMS, 0x70);
        assert_eq!(OFFSET_CLOTH_PARAMS_USE_RESET_TELEPORT, 0xB0);
        assert_eq!(OFFSET_CLOTH_PARAMS_TELEPORT_DISTANCE, 0xB4);
        assert_eq!(OFFSET_CLOTH_PARAMS_TELEPORT_MODE, 0xBC);
        assert_eq!(OFFSET_MAGICA_BONE_CLOTH_USE_TRANSFORM_LIST, 0xD8);
        assert_eq!(OFFSET_MAGICA_BONE_CLOTH_USE_TRANSFORM_POSITION_LIST, 0xE0);
        assert_eq!(OFFSET_MAGICA_BONE_CLOTH_USE_TRANSFORM_ROTATION_LIST, 0xE8);

        assert_eq!(TEAM_UPDATE_MODE_NORMAL, 0);
        assert_eq!(TEAM_CULLING_MODE_OFF, 100);
        assert_eq!(CLOTH_TELEPORT_MODE_RESET, 0);

        assert_eq!(RVA_BASE_CLOTH_RESET_CLOTH, 0x19E28A0);
        assert_eq!(RVA_BASE_CLOTH_RESET_CLOTH_WITH_MODE, 0x19E28D0);
        assert_eq!(RVA_MAGICA_CLOTH2_IS_VALID, 0x1A1BDA0);
        assert_eq!(RVA_MAGICA_CLOTH2_RESET_CLOTH, 0x1A1C1F0);
        assert_eq!(RVA_DYNAMIC_BONE_RESET_PARTICLES_POSITION, 0x67FBB0);
        assert_eq!(RVA_TRANSFORM_SET_LOCAL_POSITION, 0x2B35670);
        assert_eq!(RVA_TRANSFORM_SET_LOCAL_ROTATION, 0x2B35710);
        assert_eq!(
            RVA_CHARACTER_RECALCULATE_MAGICA_CLOTH_DATA_FROM_ATTACHMENTS,
            0x749900
        );
    }

    #[test]
    fn rest_pose_sanitizer_rejects_nan_inf_and_zero_quat_and_normalizes_valid() {
        let valid_pos = Vector3 {
            x: 0.01,
            y: -0.05,
            z: 0.02,
        };
        let unnorm_rot = Quaternion {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            w: 2.0,
        };
        let (p, r) = sanitize_rest_pose_local(valid_pos, unnorm_rot).expect("valid pose");
        assert!((p.y + 0.05).abs() < 1e-6);
        assert!((r.w - 1.0).abs() < 1e-6);

        // Zero quaternion (would cause ReadBoneJob1 1.0/dot(q,q) NaN) must be rejected.
        assert!(
            sanitize_rest_pose_local(
                valid_pos,
                Quaternion {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0
                }
            )
            .is_none()
        );
        // Tiny sub-threshold degenerate quaternion rejected.
        assert!(
            sanitize_rest_pose_local(
                valid_pos,
                Quaternion {
                    x: 1e-5,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0
                }
            )
            .is_none()
        );
        // NaN / Inf position or rotation rejected.
        assert!(
            sanitize_rest_pose_local(
                Vector3 {
                    x: f32::NAN,
                    y: 0.0,
                    z: 0.0
                },
                unnorm_rot
            )
            .is_none()
        );
        assert!(
            sanitize_rest_pose_local(
                valid_pos,
                Quaternion {
                    x: 0.0,
                    y: f32::INFINITY,
                    z: 0.0,
                    w: 1.0
                }
            )
            .is_none()
        );
    }

    #[test]
    fn gravity_regime_transition_detects_0g_and_large_jumps_only() {
        let zero = NetVec3::ZERO;
        let ship = NetVec3::new(0.0, -5.04, 0.0);
        let earth = NetVec3::new(0.0, -9.81, 0.0);

        assert!(!is_gravity_regime_transition(None, ship));
        assert!(is_gravity_regime_transition(Some(ship), zero));
        assert!(is_gravity_regime_transition(Some(zero), ship));
        assert!(is_gravity_regime_transition(Some(ship), earth));
        assert!(!is_gravity_regime_transition(
            Some(ship),
            NetVec3::new(0.0, -5.05, 0.0)
        ));
        assert!(!is_gravity_regime_transition(
            Some(ship),
            NetVec3::new(f32::NAN, 0.0, 0.0)
        ));
    }
}
