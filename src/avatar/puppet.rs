//! PuppetMaster Kinematic/Active ragdoll helpers, `PuppetMaster::Teleport`, and carrier-handle /
//! debug-GO gizmo deactivation for cloned dummy remote avatars.

use crate::avatar::clone::TYPE_REFERENCE_CHARACTER;
use crate::game_sync::METHOD_CHARACTER_DEACTIVATE_CARRIER_HANDLES;
use crate::plugin::log_warn_host;
use crate::protocol::{NetQuat, NetVec3};
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::mem::size_of;
use fots_modloader_il2cpp::{
    Il2CppApi, Il2CppObject, Il2CppString as RawIl2CppString, Quaternion, Vector3,
};
use fots_modloader_sdk::generated::{TypeMeta, offsets};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppArray, Il2CppDict, Il2CppList, invoke_dynamic_instance, read_field,
    write_ref_field, write_value_field,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    Behaviour, Component, GameObject, Transform, is_unity_object_alive,
};

/// Verified RVA for `RootMotion.Dynamics.PuppetMaster::FixMusclePositions()` (`0` args).
pub const RVA_PUPPET_MASTER_FIX_MUSCLE_POSITIONS: usize = 0x60ED40;

/// Verified RVA for `RootMotion.Dynamics.PuppetMaster::Initiate()` (`0` args).
pub const RVA_PUPPET_MASTER_INITIATE: usize = 0x610F00;

/// Verified RVA for `RootMotion.Dynamics.PuppetMaster::Teleport(Vector3, Quaternion, bool)`.
pub const RVA_PUPPET_MASTER_TELEPORT: usize = 0x61BCB0;

/// Verified RVA for `UnityEngine.Collider::set_enabled(bool)` (`dump.cs` TypeDefIndex 16825).
pub const RVA_COLLIDER_SET_ENABLED: usize = 0x2B94590;

/// Verified `Proto.Character.capsule` (`CapsuleCollider`) instance field offset (`dump.cs`).
pub const OFFSET_CHARACTER_CAPSULE: usize = 0x830;

const TYPE_UNITY_COLLIDER: TypeMeta = TypeMeta {
    assembly: "UnityEngine.PhysicsModule.dll",
    namespace: "UnityEngine",
    name: "Collider",
    typedef_index: 16825,
};

static METHOD_COLLIDER_SET_ENABLED: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_COLLIDER,
    b"set_enabled\0",
    1,
    RVA_COLLIDER_SET_ENABLED,
    "UnityEngine.Collider::set_enabled",
);

/// Verified `RootMotion.Dynamics.PuppetMaster` instance field offsets (`GameAssembly.dll`).
pub const OFFSET_PUPPET_MASTER_TARGET_ROOT: usize = 0x20;
pub const OFFSET_PUPPET_MASTER_MODE: usize = 0x40;
pub const OFFSET_PUPPET_MASTER_FIX_TARGET_TRANSFORMS: usize = 0x48;
pub const OFFSET_PUPPET_MASTER_MUSCLES: usize = 0x78;
pub const OFFSET_PUPPET_MASTER_BEHAVIORS: usize = 0xE0;
pub const OFFSET_PUPPET_MASTER_INITIATED: usize = 0xE8;
pub const OFFSET_PUPPET_MASTER_AWAKE_FAILED: usize = 0x106;
pub const OFFSET_MUSCLE_JOINT: usize = 0x18;
pub const OFFSET_MUSCLE_TARGET: usize = 0x20;
pub const PUPPET_MASTER_MODE_ACTIVE: i32 = 0;
pub const PUPPET_MASTER_MODE_KINEMATIC: i32 = 1;

/// Snapshot of the critical `PuppetMaster` safety invariants checked before any write/enable/teleport.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct PuppetMasterSafetyState {
    pub clone_pm: usize,
    pub local_pm: usize,
    pub target_root: usize,
    pub local_tf: usize,
    pub initiated: u8,
    pub behaviors: usize,
}

/// Pure safety predicate enforcing all 3 `PuppetMaster` hard invariants:
/// 1. `clone_pm != 0 && clone_pm != local_pm` (never alias or mutate Host's own `PuppetMaster`).
/// 2. `local_tf == 0 || target_root != local_tf` (never allow `clone_pm` to drive Host's skeleton).
/// 3. `initiated != 0 && behaviors != 0` (never enable an uninitiated `PuppetMaster` whose
///    `FixedUpdate` unconditionally dereferences `behaviors (+0xE0)`).
#[inline]
pub const fn is_puppet_master_safe_to_enable(state: &PuppetMasterSafetyState) -> bool {
    state.clone_pm != 0
        && state.clone_pm != state.local_pm
        && (state.local_tf == 0 || state.target_root != state.local_tf)
        && state.initiated != 0
        && state.behaviors != 0
}

/// Toggle `clone_char.capsule (+0x830)` (`UnityEngine.Collider::set_enabled`) with a strict
/// pointer-aliasing guard against `local_char` so PhysX never depenetrates active ragdoll muscles
/// upward out of the character's kinematic capsule (`control_mode != 0`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char`.
pub(crate) unsafe fn set_clone_capsule_enabled(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    enabled: bool,
) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return;
        }
        let clone_cap: *mut Il2CppObject = read_field(clone_char, OFFSET_CHARACTER_CAPSULE);
        if !is_unity_object_alive(clone_cap) {
            return;
        }
        if is_unity_object_alive(local_char) {
            let local_cap: *mut Il2CppObject = read_field(local_char, OFFSET_CHARACTER_CAPSULE);
            if clone_cap == local_cap {
                return;
            }
        }
        let mut flag = u8::from(enabled);
        let _ = METHOD_COLLIDER_SET_ENABLED.call1(clone_cap, &mut flag);
    }
}

/// Read a character's `RagdollController` if alive, else null.
#[inline]
pub(crate) unsafe fn read_character_ragdoll(character: *mut Il2CppObject) -> *mut Il2CppObject {
    unsafe {
        if !is_unity_object_alive(character) {
            return core::ptr::null_mut();
        }
        let ragdoll: *mut Il2CppObject = read_field(
            character,
            offsets::proto::character::instance::RAGDOLL_CONTROLLER,
        );
        if is_unity_object_alive(ragdoll) {
            ragdoll
        } else {
            core::ptr::null_mut()
        }
    }
}

/// Read a character's `RagdollController.puppetMaster` if alive, else null.
#[inline]
pub(crate) unsafe fn read_character_puppet_master(
    character: *mut Il2CppObject,
) -> *mut Il2CppObject {
    unsafe {
        let ragdoll = read_character_ragdoll(character);
        if ragdoll.is_null() {
            return core::ptr::null_mut();
        }
        let pm: *mut Il2CppObject = read_field(
            ragdoll,
            offsets::proto::ragdoll_controller::instance::PUPPET_MASTER,
        );
        if is_unity_object_alive(pm) {
            pm
        } else {
            core::ptr::null_mut()
        }
    }
}

/// Read the verified `targetRoot (+0x20)`, `behaviors (+0xE0)`, and `initiated (+0xE8)` fields
/// from `clone_pm` into a [`PuppetMasterSafetyState`] snapshot.
///
/// # Safety
/// `clone_pm` must be null or point to a valid `RootMotion.Dynamics.PuppetMaster` instance
/// (or a >= `0xF0`-byte aligned test buffer).
pub unsafe fn read_puppet_master_safety_state(
    clone_pm: *mut Il2CppObject,
    local_pm: *mut Il2CppObject,
    local_tf: *mut Il2CppObject,
) -> PuppetMasterSafetyState {
    unsafe {
        if clone_pm.is_null() {
            return PuppetMasterSafetyState {
                clone_pm: 0,
                local_pm: local_pm as usize,
                target_root: 0,
                local_tf: local_tf as usize,
                initiated: 0,
                behaviors: 0,
            };
        }
        let target_root: *mut Il2CppObject = read_field(clone_pm, OFFSET_PUPPET_MASTER_TARGET_ROOT);
        let behaviors: *mut Il2CppObject = read_field(clone_pm, OFFSET_PUPPET_MASTER_BEHAVIORS);
        let initiated: u8 = read_field(clone_pm, OFFSET_PUPPET_MASTER_INITIATED);
        PuppetMasterSafetyState {
            clone_pm: clone_pm as usize,
            local_pm: local_pm as usize,
            target_root: target_root as usize,
            local_tf: local_tf as usize,
            initiated,
            behaviors: behaviors as usize,
        }
    }
}

/// Returns `true` iff `clone_pm` is alive AND passes all 3 [`is_puppet_master_safe_to_enable`]
/// hard invariants against `(local_pm, local_tf)`.
#[inline]
pub(crate) unsafe fn is_puppet_master_live_and_safe(
    clone_pm: *mut Il2CppObject,
    local_pm: *mut Il2CppObject,
    local_tf: *mut Il2CppObject,
) -> bool {
    unsafe {
        if !is_unity_object_alive(clone_pm) {
            return false;
        }
        let st = read_puppet_master_safety_state(clone_pm, local_pm, local_tf);
        is_puppet_master_safe_to_enable(&st)
    }
}

/// Invoke `RootMotion.Dynamics.PuppetMaster::FixMusclePositions()` (`0x60ED40`, 0 args) strictly
/// via `il2cpp_runtime_invoke`, and align each muscle's joint rotation to its target rotation so
/// `PuppetMaster::Initiate()` / `IsValid()` passes cleanly.
///
/// # Safety
/// Must be called on the Unity main thread with a live `PuppetMaster` distinct from Host's.
pub(crate) unsafe fn align_cloned_puppet_muscles(
    pm: *mut Il2CppObject,
    local_tf: *mut Il2CppObject,
) {
    unsafe {
        if !is_unity_object_alive(pm) {
            return;
        }
        let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
        let _ = invoke_dynamic_instance(
            pm,
            b"FixMusclePositions\0",
            0,
            &mut [],
            "PuppetMaster::FixMusclePositions",
        );

        let muscles_ptr: *mut Il2CppObject = read_field(pm, OFFSET_PUPPET_MASTER_MUSCLES);
        let Some(muscles) = Il2CppArray::<*mut Il2CppObject>::from_raw(muscles_ptr) else {
            return;
        };
        for &muscle in muscles.as_slice() {
            if muscle.is_null() {
                continue;
            }
            let joint: *mut Il2CppObject = read_field(muscle, OFFSET_MUSCLE_JOINT);
            let target: *mut Il2CppObject = read_field(muscle, OFFSET_MUSCLE_TARGET);
            if !is_unity_object_alive(joint) || !is_unity_object_alive(target) {
                continue;
            }
            if !local_tf.is_null() && target == local_tf {
                continue;
            }
            if let (Some(joint_tf), Some(target_rot)) =
                (Component::transform(joint), Transform::rotation(target))
                && (local_tf.is_null() || joint_tf != local_tf)
            {
                let _ = Transform::set_rotation(joint_tf, target_rot);
            }
        }
    }
}

/// Disable an unsafe/uninitiated `clone_pm` (`Behaviour::set_enabled(false)`) and ONLY deactivate
/// its `GameObject` when it is distinct from `clone_char`'s GO, distinct from `local_pm`'s GO, AND
/// contains ZERO `Proto.ReferenceCharacter` clickables (preserving native hover/ActionWheel hitboxes
/// while `Character::RefreshPuppetActivity` hook prevents game code from ever re-enabling `clone_pm`).
///
/// # Safety
/// Must be called on the Unity main thread.
pub(crate) unsafe fn deactivate_unsafe_puppet_master_go(
    clone_pm: *mut Il2CppObject,
    clone_char: *mut Il2CppObject,
    local_pm: *mut Il2CppObject,
) {
    unsafe {
        if !is_unity_object_alive(clone_pm) {
            return;
        }
        if !local_pm.is_null() && clone_pm == local_pm {
            return;
        }
        let _ = Behaviour::set_enabled(clone_pm, false);
        let Some(pm_go) = Component::game_object(clone_pm) else {
            return;
        };
        let char_go = Component::game_object(clone_char).unwrap_or(core::ptr::null_mut());
        let local_pm_go = Component::game_object(local_pm).unwrap_or(core::ptr::null_mut());
        if !char_go.is_null() && pm_go == char_go {
            return;
        }
        if !local_pm_go.is_null() && pm_go == local_pm_go {
            return;
        }
        // Preserve any GameObject hierarchy containing ReferenceCharacter hover/interaction clickables!
        if !GameObject::get_components_in_children(pm_go, TYPE_REFERENCE_CHARACTER, true).is_empty()
        {
            return;
        }
        let _ = GameObject::set_active(pm_go, false);
    }
}

/// Re-enforce `PuppetMaster` safety on `clone_char` (e.g. after `ItemKit::Unpack` hair swap
/// triggered `Character::RefreshPuppetActivity`), guaranteeing an uninitiated `clone_pm` can
/// never remain enabled and spam `FixedUpdate`/`LateUpdate` NREs.
///
/// # Safety
/// Must be called on the Unity main thread.
pub(crate) unsafe fn enforce_cloned_puppet_master_safety(
    local_char: *mut Il2CppObject,
    clone_char: *mut Il2CppObject,
) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return;
        }
        let local_tf = Component::transform(local_char).unwrap_or(core::ptr::null_mut());
        let local_ragdoll = read_character_ragdoll(local_char);
        let local_pm = read_character_puppet_master(local_char);
        let clone_ragdoll = read_character_ragdoll(clone_char);
        if clone_ragdoll.is_null() || (!local_ragdoll.is_null() && clone_ragdoll == local_ragdoll) {
            return;
        }
        let clone_pm: *mut Il2CppObject = read_field(
            clone_ragdoll,
            offsets::proto::ragdoll_controller::instance::PUPPET_MASTER,
        );
        if !is_puppet_master_live_and_safe(clone_pm, local_pm, local_tf) {
            deactivate_unsafe_puppet_master_go(clone_pm, clone_char, local_pm);
            let _ = Behaviour::set_enabled(clone_ragdoll, false);
        }
    }
}

/// Invoke `RootMotion.Dynamics.PuppetMaster::Initiate()` (`0x610F00`, 0 args) strictly via
/// `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `PuppetMaster` component distinct from Host's.
pub(crate) unsafe fn call_puppet_master_initiate(pm: *mut Il2CppObject) -> Result<(), String> {
    unsafe {
        if !is_unity_object_alive(pm) {
            return Err("PuppetMaster is null/destroyed".to_string());
        }
        let _ = invoke_dynamic_instance(pm, b"Initiate\0", 0, &mut [], "PuppetMaster::Initiate")?;
        Ok(())
    }
}

/// Map synced `Proto.Character.controlMode` to `(PuppetMaster.mode, RagdollController.enabled)`.
///
/// Cloned remote avatars NEVER switch `PuppetMaster` to `Active (0)` (local physics simulation
/// diverges from remote ragdoll/limb manipulation); instead `PuppetMaster` stays `Kinematic (1)`
/// when safe/initiated (so muscle colliders track the replicated humanoid bones cleanly) and
/// `RagdollController` stays disabled (`false`), while `ragdoll_pose` drives all 16+1 humanoid bones
/// directly from `PlayerRagdollPose`.
#[inline]
pub const fn puppet_master_mode_for_control_mode(_control_mode: u8) -> (i32, bool) {
    (PUPPET_MASTER_MODE_KINEMATIC, false)
}

/// Invoke `RootMotion.Dynamics.PuppetMaster::Teleport(Vector3, Quaternion, bool moveToTarget)`
/// (`0x61BCB0`, 3 args) strictly via `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `PuppetMaster` component.
pub(crate) unsafe fn call_puppet_master_teleport(
    pm: *mut Il2CppObject,
    pos: NetVec3,
    rot: NetQuat,
    move_to_target: bool,
) -> Result<(), String> {
    unsafe {
        if !is_unity_object_alive(pm) {
            return Err("PuppetMaster is null/destroyed".to_string());
        }
        let mut pos_v: Vector3 = pos.into();
        let mut rot_q: Quaternion = rot.normalized().into();
        let mut mtt: u8 = u8::from(move_to_target);
        let _ = invoke_dynamic_instance(
            pm,
            b"Teleport\0",
            3,
            &mut il2cpp_args![&mut pos_v, &mut rot_q, &mut mtt],
            "PuppetMaster::Teleport",
        )?;
        Ok(())
    }
}

unsafe fn deactivate_carry_data_handle(carry_data: *mut Il2CppObject) -> bool {
    unsafe {
        if carry_data.is_null() {
            return false;
        }
        let handle_tf: *mut Il2CppObject = read_field(
            carry_data,
            offsets::proto::util_carry_data::instance::HANDLE,
        );
        Component::game_object(handle_tf)
            .is_some_and(|handle_go| GameObject::set_active(handle_go, false).is_ok())
    }
}

unsafe fn resolve_instance_field_offset(obj: *mut Il2CppObject, name_nul: &[u8]) -> Option<usize> {
    unsafe {
        let api = Il2CppApi::get()?;
        let klass = (api.il2cpp_object_get_class)(obj as *const Il2CppObject);
        if klass.is_null() {
            return None;
        }
        let f = (api.il2cpp_class_get_field_from_name)(klass, name_nul.as_ptr() as *const i8);
        if f.is_null() {
            return None;
        }
        let off = (api.il2cpp_field_get_offset)(f);
        (off >= size_of::<Il2CppObject>()).then_some(off)
    }
}

/// Safely configure `clone_char`'s `RagdollController` and `PuppetMaster` while enforcing all
/// three hard safety invariants against `local_char`:
/// - Never touch `clone_pm` or `local_pm` if `clone_pm == local_pm`.
/// - Never allow `clone_pm.targetRoot (+0x20)` to alias `local_tf` (rewrite via GC write barrier
///   to `clone_tf` or disable `clone_pm`).
/// - If `clone_pm.initiated (+0xE8) == 0`, align `clone_pm.transform` to `clone_tf`, verify
///   `targetRoot == clone_tf`, invoke `PuppetMaster::Initiate()`, and ONLY enable / `Teleport`
///   when `initiated != 0 && behaviors (+0xE0) != null`.
///
/// Returns `(pm_enabled, pm_teleported)`.
///
/// # Safety
/// Must be called on the Unity main thread with live `local_char` and `clone_char`.
pub(crate) unsafe fn configure_cloned_puppet_master(
    local_char: *mut Il2CppObject,
    clone_char: *mut Il2CppObject,
    initial_pos: NetVec3,
    initial_rot: NetQuat,
) -> (bool, bool) {
    unsafe {
        let local_tf = Component::transform(local_char).unwrap_or(core::ptr::null_mut());
        let clone_tf = Component::transform(clone_char).unwrap_or(core::ptr::null_mut());
        let local_ragdoll = read_character_ragdoll(local_char);
        let local_pm = read_character_puppet_master(local_char);

        let clone_ragdoll = read_character_ragdoll(clone_char);
        if clone_ragdoll.is_null() {
            return (false, false);
        }
        if clone_ragdoll == local_ragdoll {
            log_warn_host(
                "mp-avatar",
                "cloned dummy RagdollController aliases localChar — skipping all PuppetMaster/Ragdoll writes",
            );
            return (false, false);
        }

        let (pm_mode, ragdoll_enabled) = puppet_master_mode_for_control_mode(0);
        let clone_pm: *mut Il2CppObject = read_field(
            clone_ragdoll,
            offsets::proto::ragdoll_controller::instance::PUPPET_MASTER,
        );

        // HARD INVARIANT 1: Never touch clone_pm or local_pm if they alias!
        if !local_pm.is_null() && clone_pm == local_pm {
            log_warn_host(
                "mp-avatar",
                format!(
                    "cloned dummy PuppetMaster 0x{:X} aliases localChar PuppetMaster — refusing all writes and leaving clone ragdoll disabled",
                    clone_pm as usize
                ),
            );
            let _ = Behaviour::set_enabled(clone_ragdoll, false);
            return (false, false);
        }

        if !is_unity_object_alive(clone_pm) {
            let _ = Behaviour::set_enabled(clone_ragdoll, false);
            return (false, false);
        }

        // HARD INVARIANT 2: Ensure clone_pm.targetRoot (+0x20) never points to local_tf.
        let mut target_root: *mut Il2CppObject =
            read_field(clone_pm, OFFSET_PUPPET_MASTER_TARGET_ROOT);
        if !local_tf.is_null() && target_root == local_tf {
            if !clone_tf.is_null() && clone_tf != local_tf {
                match write_ref_field(clone_pm, OFFSET_PUPPET_MASTER_TARGET_ROOT, clone_tf) {
                    Ok(()) => {
                        target_root = read_field(clone_pm, OFFSET_PUPPET_MASTER_TARGET_ROOT);
                        log_warn_host(
                            "mp-avatar",
                            format!(
                                "rebound clone_pm 0x{:X} targetRoot from local_tf to clone_tf 0x{:X}",
                                clone_pm as usize, clone_tf as usize
                            ),
                        );
                    }
                    Err(err) => {
                        log_warn_host(
                            "mp-avatar",
                            format!(
                                "failed to rebind clone_pm targetRoot: {err}; disabling clone_pm"
                            ),
                        );
                        deactivate_unsafe_puppet_master_go(clone_pm, clone_char, local_pm);
                        let _ = Behaviour::set_enabled(clone_ragdoll, false);
                        return (false, false);
                    }
                }
            }
            if target_root == local_tf {
                log_warn_host(
                    "mp-avatar",
                    "clone_pm.targetRoot still aliases local_tf; disabling clone_pm to protect Host",
                );
                deactivate_unsafe_puppet_master_go(clone_pm, clone_char, local_pm);
                let _ = Behaviour::set_enabled(clone_ragdoll, false);
                return (false, false);
            }
        }

        // HARD INVARIANT 3: Never enable an uninitiated PuppetMaster (behaviors == null spams FixedUpdate NRE).
        let initiated: u8 = read_field(clone_pm, OFFSET_PUPPET_MASTER_INITIATED);
        if initiated == 0 {
            if !clone_tf.is_null() && clone_tf != local_tf {
                if let Some(pm_tf) = Component::transform(clone_pm)
                    && pm_tf != local_tf
                {
                    let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
                    if let Some(pos) = Transform::position(clone_tf) {
                        let _ = Transform::set_position(pm_tf, pos);
                    }
                    if let Some(rot) = Transform::rotation(clone_tf) {
                        let _ = Transform::set_rotation(pm_tf, rot);
                    }
                }
                if target_root != clone_tf {
                    let _ = write_ref_field(clone_pm, OFFSET_PUPPET_MASTER_TARGET_ROOT, clone_tf);
                }
            }
            // Align every muscle position & rotation to its target bone before calling Initiate().
            align_cloned_puppet_muscles(clone_pm, local_tf);
            write_value_field::<u8>(clone_pm, OFFSET_PUPPET_MASTER_AWAKE_FAILED, 0);
            if let Err(err) = call_puppet_master_initiate(clone_pm) {
                log_warn_host(
                    "mp-avatar",
                    format!("PuppetMaster::Initiate failed on clone_pm: {err}"),
                );
            }
        }

        let safety = read_puppet_master_safety_state(clone_pm, local_pm, local_tf);
        if !is_puppet_master_safe_to_enable(&safety) {
            log_warn_host(
                "mp-avatar",
                format!(
                    "clone_pm 0x{:X} failed safety check (initiated={}, behaviors=0x{:X}, targetRoot=0x{:X}); keeping disabled/inactive for zero NREs",
                    safety.clone_pm, safety.initiated, safety.behaviors, safety.target_root
                ),
            );
            deactivate_unsafe_puppet_master_go(clone_pm, clone_char, local_pm);
            let _ = Behaviour::set_enabled(clone_ragdoll, false);
            return (false, false);
        }

        write_value_field::<u8>(clone_pm, OFFSET_PUPPET_MASTER_FIX_TARGET_TRANSFORMS, 0);
        write_value_field::<i32>(clone_pm, OFFSET_PUPPET_MASTER_MODE, pm_mode);
        let _ = Behaviour::set_enabled(clone_pm, true);
        let pm_teleported =
            call_puppet_master_teleport(clone_pm, initial_pos, initial_rot, true).is_ok();
        let _ = Behaviour::set_enabled(clone_ragdoll, ragdoll_enabled);
        (true, pm_teleported)
    }
}

/// Deactivate `Proto.Character`'s RGB XYZ carrier handle gizmos and debug GOs cleanly so they can
/// never remain visible even when `Actor::Awake` aborted early.
pub(crate) unsafe fn deactivate_carrier_handles_and_debug_gos(
    clone_char: *mut Il2CppObject,
) -> (usize, usize) {
    unsafe {
        let _ = METHOD_CHARACTER_DEACTIVATE_CARRIER_HANDLES.invoke_instance(clone_char, &mut []);

        let mut debug_deactivated = 0usize;
        for off in [
            offsets::proto::character::instance::DEBUG_GO,
            offsets::proto::character::instance::DEBUG_DESTINATION,
        ] {
            let go: *mut Il2CppObject = read_field(clone_char, off);
            if is_unity_object_alive(go) && GameObject::set_active(go, false).is_ok() {
                debug_deactivated += 1;
            }
        }

        let mut handles_deactivated = 0usize;
        let carriers_data: *mut Il2CppObject = read_field(
            clone_char,
            offsets::proto::character::instance::CARRIERS_DATA,
        );
        if !carriers_data.is_null() {
            let dict_off = resolve_instance_field_offset(carriers_data, b"dict\0").unwrap_or(0x18);
            let dict_ptr: *mut Il2CppObject = read_field(carriers_data, dict_off);
            if let Some(dict) =
                Il2CppDict::<*mut RawIl2CppString, *mut Il2CppObject>::from_raw(dict_ptr)
            {
                for (_, &carry_data) in dict.iter() {
                    if deactivate_carry_data_handle(carry_data) {
                        handles_deactivated += 1;
                    }
                }
            }

            let init_off = resolve_instance_field_offset(carriers_data, b"initialDictionary\0")
                .unwrap_or(0x10);
            let list_ptr: *mut Il2CppObject = read_field(carriers_data, init_off);
            if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) {
                for &pair in list.as_slice() {
                    if pair.is_null() {
                        continue;
                    }
                    let val_off = resolve_instance_field_offset(pair, b"value\0").unwrap_or(0x18);
                    let carry_data: *mut Il2CppObject = read_field(pair, val_off);
                    if deactivate_carry_data_handle(carry_data) {
                        handles_deactivated += 1;
                    }
                }
            }
        }

        (handles_deactivated, debug_deactivated)
    }
}
