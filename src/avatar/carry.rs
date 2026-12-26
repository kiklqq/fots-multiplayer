//! Co-op Carry / Put Down runtime helpers (`#250` / `#295` / `#296` / `#298` / `#342` / `#344` / `#349`):
//! - Carrier side: applies/removes vanilla `"CarryingShoulder"` / `"CarryingDouble"`
//!   `Proto.Attachment` on `localChar` and remote `carrier_clone` via `Item::AddSingleAttachment`
//!   (`0x7DC840`) / `Item::RemoveSingleAttachment` (`0x7EFFC0`), followed immediately by
//!   `Item::UpdateBodyOverrideReferences(1)` (`0x7F5590`) + `UpdateBodyOverrideLayerWeight(stance, 0.0)`
//!   (`0x7F5380`) so `OverrideArms` enters the carry pose synchronously with zero DOTween delay.
//! - Carried side: resolves both `carrierHandle` (`carriersData[shoulder|front].handle`) and
//!   `carriedHandle` (`carryData[hip|chest].handle`), disables `carrier_clone`'s capsule while
//!   carried, and drives `carriedRb` with exact vanilla handle-to-handle orientation alignment
//!   (`target_rb_rot = carrierHandle.rot * inv(q_local)` + angular velocity spring + linear
//!   velocity spring with carrier velocity feedforward + `> 2.0m` safety teleport snap).

use crate::avatar::carry_math::style_slot;
pub use crate::avatar::carry_math::{
    CARRY_ANGULAR_GAIN, CARRY_GRAVITY_COMP_MPS2, CARRY_MAX_ACCEL_MPS2, CARRY_MAX_ANGULAR_VEL_RAD_S,
    CARRY_MAX_DV_PER_FRAME, CARRY_SECONDARY_DAMPING, CARRY_SECONDARY_STIFFNESS,
    CARRY_SPRING_DAMPING, CARRY_SPRING_STIFFNESS, CARRY_TELEPORT_SNAP_DIST_M, CarrySpringParams,
    RelativeHandlePose, apply_root_relative_handle_pose, compute_carry_body_targets,
    compute_clamped_angular_velocity, compute_clamped_carry_dv, compute_handle_aligned_rb_target,
    compute_root_relative_handle_pose,
};
use crate::avatar::peer_actions::{
    RVA_CHARACTER_SWITCH_TO_RAGDOLL_MODE, RVA_RAGDOLL_CONTROLLER_KILL_VELOCITY,
    RVA_RAGDOLL_CONTROLLER_SET_UPRIGHT, TYPE_RAGDOLL_CONTROLLER,
};
use crate::avatar::pose::rotate_vec_by_quat;
use crate::avatar::puppet::{
    call_puppet_master_teleport, read_character_puppet_master, read_character_ragdoll,
    set_clone_capsule_enabled,
};
use crate::avatar::ragdoll_pose::{BONE_CHEST, RVA_ANIMATOR_GET_BONE_TRANSFORM};
use crate::avatar::vitals::refresh_character_body_overrides;
use crate::plugin::{log_info_host, log_warn_host};
use crate::protocol::{CarryStyle, NetQuat, NetVec3};
use fots_modloader_il2cpp::{
    Il2CppApi, Il2CppObject, Il2CppString as RawIl2CppString, Quaternion, Vector3,
};
use fots_modloader_sdk::generated::{TypeMeta, offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, GcHandle, Il2CppDict, Il2CppList, read_field, read_il2cpp_string,
    resolve_class, unbox_value,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    Component, GameManager, Resources, Transform, create_il2cpp_string, is_unity_object_alive,
    read_local_character, read_unity_object_name,
};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Exact vanilla `Proto.AttachmentTemplate` names applied to the carrier (`#298`).
pub const TMPL_CARRYING_SHOULDER: &str = "CarryingShoulder";
pub const TMPL_CARRYING_DOUBLE: &str = "CarryingDouble";

/// Exact vanilla `Character.carriersData (+0xB38)` and `Actor.carryData (+0x1D8)` keys (`#298`/`#349`).
pub const CARRIER_KEY_SHOULDER: &str = "shoulder";
pub const CARRIER_KEY_FRONT: &str = "front";
pub const CARRIED_KEY_HIP: &str = "hip";
pub const CARRIED_KEY_CHEST: &str = "chest";

/// Verified `Proto.Character` / `Actor` / `Repository` / `Util.CarryData` / `FakeDictionary` offsets.
pub const OFFSET_ACTOR_CARRY_DATA: usize = 0x1D8;
pub const OFFSET_CHARACTER_CARRIERS_DATA: usize = 0xB38;
pub const OFFSET_CHARACTER_CARRIER_ATTACHMENT: usize = 0xBB0;
pub const OFFSET_REPOSITORY_ATTACHMENT_TEMPLATES: usize = 0x70;
pub const OFFSET_FAKE_DICT_INITIAL_LIST: usize = 0x10;
pub const OFFSET_FAKE_DICT_DICT: usize = 0x18;
pub const OFFSET_FAKE_DICT_PAIR_KEY: usize = 0x10;
pub const OFFSET_FAKE_DICT_PAIR_VALUE: usize = 0x18;
pub const OFFSET_CARRY_DATA_HANDLE: usize = 0x10;
pub const OFFSET_CARRY_DATA_OFFSET_ON_PUTDOWN: usize = 0x20;
pub const OFFSET_RAGDOLL_CONTROLLER_RB_HIP: usize = 0xC0;
pub const OFFSET_RAGDOLL_CONTROLLER_RB_ABDOMEN_UPPER: usize = 0xD0;

/// Verified non-ICF (`icf=1`) RVAs for carrier attachments and carried rigidbody alignment.
pub const RVA_ATTACHMENT_CTOR: usize = 0x6EAEB0;
pub const RVA_ITEM_ADD_SINGLE_ATTACHMENT: usize = 0x7DC840;
pub const RVA_ITEM_REMOVE_SINGLE_ATTACHMENT: usize = 0x7EFFC0;
pub const RVA_RIGIDBODY_ADD_FORCE_MODE: usize = 0x2B9D7F0;
pub const RVA_RIGIDBODY_GET_POSITION: usize = 0x2B9E480;
pub const RVA_RIGIDBODY_GET_ROTATION: usize = 0x2B9E520;
pub const RVA_RIGIDBODY_GET_VELOCITY: usize = 0x2B9E600;
pub const RVA_RIGIDBODY_SET_ANGULAR_VELOCITY: usize = 0x2B9E790;

const MAX_CARRIER_HANDLE_DIST_FROM_ROOT_M: f32 = 2.2;
const MAX_CARRIER_FEEDFORWARD_SPEED_MPS: f32 = 10.0;
const FORCE_MODE_VELOCITY_CHANGE: i32 = 2;

pub const TYPE_ATTACHMENT: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "Attachment",
    typedef_index: 1747,
};
pub const TYPE_ATTACHMENT_TEMPLATE: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "AttachmentTemplate",
    typedef_index: 1783,
};
const TYPE_UNITY_RIGIDBODY: TypeMeta = TypeMeta {
    assembly: "UnityEngine.PhysicsModule.dll",
    namespace: "UnityEngine",
    name: "Rigidbody",
    typedef_index: 16824,
};

static METHOD_ATTACHMENT_CTOR: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_ATTACHMENT,
    b".ctor\0",
    3,
    RVA_ATTACHMENT_CTOR,
    "Proto.Attachment::.ctor",
);
static METHOD_ITEM_ADD_SINGLE_ATTACHMENT: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"AddSingleAttachment\0",
    2,
    RVA_ITEM_ADD_SINGLE_ATTACHMENT,
    "Proto.Item::AddSingleAttachment",
);
static METHOD_ITEM_REMOVE_SINGLE_ATTACHMENT: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"RemoveSingleAttachment\0",
    2,
    RVA_ITEM_REMOVE_SINGLE_ATTACHMENT,
    "Proto.Item::RemoveSingleAttachment",
);
static METHOD_CHAR_SWITCH_TO_RAGDOLL_CARRY: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SwitchToRagdollMode\0",
    2,
    RVA_CHARACTER_SWITCH_TO_RAGDOLL_MODE,
    "Proto.Character::SwitchToRagdollMode",
);
static METHOD_RC_SET_UPRIGHT_CARRY: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_RAGDOLL_CONTROLLER,
    b"SetUpright\0",
    2,
    RVA_RAGDOLL_CONTROLLER_SET_UPRIGHT,
    "Proto.RagdollController::SetUpright",
);
static METHOD_RC_KILL_VELOCITY_CARRY: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_RAGDOLL_CONTROLLER,
    b"KillVelocity\0",
    0,
    RVA_RAGDOLL_CONTROLLER_KILL_VELOCITY,
    "Proto.RagdollController::KillVelocity",
);
pub(crate) static METHOD_RB_ADD_FORCE_MODE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RIGIDBODY,
    b"AddForce\0",
    2,
    RVA_RIGIDBODY_ADD_FORCE_MODE,
    "UnityEngine.Rigidbody::AddForce(Vector3, ForceMode)",
);
pub(crate) static METHOD_RB_GET_POSITION: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RIGIDBODY,
    b"get_position\0",
    0,
    RVA_RIGIDBODY_GET_POSITION,
    "UnityEngine.Rigidbody::get_position",
);
static METHOD_RB_GET_ROTATION: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RIGIDBODY,
    b"get_rotation\0",
    0,
    RVA_RIGIDBODY_GET_ROTATION,
    "UnityEngine.Rigidbody::get_rotation",
);
pub(crate) static METHOD_RB_GET_VELOCITY: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RIGIDBODY,
    b"get_velocity\0",
    0,
    RVA_RIGIDBODY_GET_VELOCITY,
    "UnityEngine.Rigidbody::get_velocity",
);
static METHOD_RB_SET_ANGULAR_VELOCITY: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RIGIDBODY,
    b"set_angularVelocity\0",
    1,
    RVA_RIGIDBODY_SET_ANGULAR_VELOCITY,
    "UnityEngine.Rigidbody::set_angularVelocity",
);
static METHOD_ANIMATOR_GET_BONE_CARRY: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetBoneTransform\0",
    1,
    RVA_ANIMATOR_GET_BONE_TRANSFORM,
    "UnityEngine.Animator::GetBoneTransform",
);

struct ActiveCarrierAttachment {
    style: CarryStyle,
    attachment: GcHandle<Il2CppObject>,
}

// Safety: only dereferenced on the Unity main thread.
unsafe impl Send for ActiveCarrierAttachment {}

static ACTIVE_CARRIER_ATTACHMENTS: OnceLock<Mutex<HashMap<usize, ActiveCarrierAttachment>>> =
    OnceLock::new();
static PREV_CARRIER_HANDLE_POS: Mutex<Option<(usize, NetVec3)>> = Mutex::new(None);
static CACHED_LOCAL_HANDLES: Mutex<[Option<RelativeHandlePose>; 2]> = Mutex::new([None, None]);

fn active_carrier_attachments() -> &'static Mutex<HashMap<usize, ActiveCarrierAttachment>> {
    ACTIVE_CARRIER_ATTACHMENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns `true` if `character` currently has an active multiplayer carrier attachment
/// (`"CarryingShoulder"` / `"CarryingDouble"`), so `drive_dummy_pose` preserves `OverrideArms >= 1.0`.
#[inline]
pub fn has_active_carrier_attachment(character: *mut Il2CppObject) -> bool {
    if character.is_null() {
        return false;
    }
    active_carrier_attachments()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(character as usize))
}

#[inline]
pub const fn carrier_attachment_template_name(style: CarryStyle) -> &'static str {
    match style {
        CarryStyle::Shoulder => TMPL_CARRYING_SHOULDER,
        CarryStyle::Front => TMPL_CARRYING_DOUBLE,
    }
}

#[inline]
pub const fn carrier_data_key(style: CarryStyle) -> &'static str {
    match style {
        CarryStyle::Shoulder => CARRIER_KEY_SHOULDER,
        CarryStyle::Front => CARRIER_KEY_FRONT,
    }
}

#[inline]
pub const fn carried_data_key(style: CarryStyle) -> &'static str {
    match style {
        CarryStyle::Shoulder => CARRIED_KEY_HIP,
        CarryStyle::Front => CARRIED_KEY_CHEST,
    }
}

unsafe fn lookup_fake_dictionary_string(
    fake_dict: *mut Il2CppObject,
    target_key: &str,
) -> Option<*mut Il2CppObject> {
    unsafe {
        if fake_dict.is_null() {
            return None;
        }
        let dict_ptr: *mut Il2CppObject = read_field(fake_dict, OFFSET_FAKE_DICT_DICT);
        if let Some(dict) =
            Il2CppDict::<*mut RawIl2CppString, *mut Il2CppObject>::from_raw(dict_ptr)
        {
            for (&k, &v) in dict.iter() {
                if !v.is_null()
                    && read_il2cpp_string(k).is_some_and(|s| s.eq_ignore_ascii_case(target_key))
                {
                    return Some(v);
                }
            }
        }
        let list_ptr: *mut Il2CppObject = read_field(fake_dict, OFFSET_FAKE_DICT_INITIAL_LIST);
        if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) {
            for &pair in list.as_slice() {
                if pair.is_null() {
                    continue;
                }
                let k: *mut RawIl2CppString = read_field(pair, OFFSET_FAKE_DICT_PAIR_KEY);
                let v: *mut Il2CppObject = read_field(pair, OFFSET_FAKE_DICT_PAIR_VALUE);
                if !v.is_null()
                    && read_il2cpp_string(k).is_some_and(|s| s.eq_ignore_ascii_case(target_key))
                {
                    return Some(v);
                }
            }
        }
        None
    }
}

unsafe fn find_carrier_attachment_template(style: CarryStyle) -> Option<*mut Il2CppObject> {
    unsafe {
        let target_name = carrier_attachment_template_name(style);
        if let Ok(Some(gm)) = GameManager::instance() {
            let gm_ptr = gm.as_ptr();
            if is_unity_object_alive(gm_ptr) {
                let repo: *mut Il2CppObject =
                    read_field(gm_ptr, offsets::proto::game_manager::instance::REPOSITORY);
                if is_unity_object_alive(repo) {
                    let fake_dict: *mut Il2CppObject =
                        read_field(repo, OFFSET_REPOSITORY_ATTACHMENT_TEMPLATES);
                    if let Some(tmpl) = lookup_fake_dictionary_string(fake_dict, target_name)
                        && is_unity_object_alive(tmpl)
                    {
                        return Some(tmpl);
                    }
                }
            }
        }
        if let Ok(all) = Resources::find_objects_of_type_all(TYPE_ATTACHMENT_TEMPLATE) {
            for tmpl in all {
                if is_unity_object_alive(tmpl)
                    && read_unity_object_name(tmpl)
                        .is_some_and(|n| n.trim().eq_ignore_ascii_case(target_name))
                {
                    return Some(tmpl);
                }
            }
        }
        None
    }
}

unsafe fn apply_carrier_attachment_internal(
    target_char: *mut Il2CppObject,
    style: CarryStyle,
) -> bool {
    unsafe {
        if !is_unity_object_alive(target_char) {
            return false;
        }
        let key = target_char as usize;
        {
            let guard = active_carrier_attachments()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(active) = guard.get(&key)
                && active.style == style
            {
                refresh_character_body_overrides(target_char);
                return true;
            }
        }
        let _ = remove_carrier_attachment_internal(target_char);

        let Some(tmpl) = find_carrier_attachment_template(style) else {
            log_warn_host(
                "mp-avatar",
                format!(
                    "apply_carrier_attachment: AttachmentTemplate '{}' not found",
                    carrier_attachment_template_name(style)
                ),
            );
            return false;
        };
        let Some(api) = Il2CppApi::get() else {
            return false;
        };
        let Ok(att_cls) = resolve_class(TYPE_ATTACHMENT) else {
            return false;
        };
        let att = (api.il2cpp_object_new)(att_cls);
        if att.is_null() {
            return false;
        }

        let null_obj: *mut Il2CppObject = core::ptr::null_mut();
        if let Err(err) = METHOD_ATTACHMENT_CTOR
            .invoke_managed_instance(att, &mut il2cpp_args![null_obj, tmpl, null_obj])
        {
            log_warn_host("mp-avatar", format!("Attachment::.ctor failed: {err}"));
            return false;
        }
        let Ok(empty_socket) = create_il2cpp_string("") else {
            return false;
        };
        if let Err(err) = METHOD_ITEM_ADD_SINGLE_ATTACHMENT
            .invoke_instance(target_char, &mut il2cpp_args![att, empty_socket])
        {
            log_warn_host(
                "mp-avatar",
                format!("Item::AddSingleAttachment failed for carrier: {err}"),
            );
            return false;
        }

        // Synchronously refresh OverrideArms layer weight (`duration = 0.0`, `#342`/`#345`).
        refresh_character_body_overrides(target_char);

        if let Ok(handle) = GcHandle::new(att, false) {
            let mut guard = active_carrier_attachments()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.insert(
                key,
                ActiveCarrierAttachment {
                    style,
                    attachment: handle,
                },
            );
        }

        log_info_host(
            "mp-avatar",
            format!(
                "applied carrier attachment '{}' onto char=0x{:X}",
                carrier_attachment_template_name(style),
                key
            ),
        );
        true
    }
}

unsafe fn remove_carrier_attachment_internal(target_char: *mut Il2CppObject) -> bool {
    unsafe {
        let key = target_char as usize;
        let active = {
            let mut guard = active_carrier_attachments()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(&key)
        };
        let Some(active) = active else {
            return false;
        };
        let att = active.attachment.target();
        let removed = if is_unity_object_alive(target_char) && !att.is_null() {
            let mut recalc: u8 = 1;
            let ok = METHOD_ITEM_REMOVE_SINGLE_ATTACHMENT
                .invoke_instance(target_char, &mut il2cpp_args![att, &mut recalc])
                .is_ok();
            refresh_character_body_overrides(target_char);
            ok
        } else {
            false
        };
        drop(active.attachment);
        if removed {
            log_info_host(
                "mp-avatar",
                format!(
                    "removed carrier attachment '{}' from char=0x{:X}",
                    carrier_attachment_template_name(active.style),
                    key
                ),
            );
        }
        removed
    }
}

pub(crate) fn forget_carrier_attachment_ptr(char_raw_ptr: usize) {
    if char_raw_ptr != 0 {
        active_carrier_attachments()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&char_raw_ptr);
    }
}

/// Apply vanilla `"CarryingShoulder"` / `"CarryingDouble"` attachment onto local carrier `local_char`.
///
/// # Safety
/// Unity main thread only.
pub unsafe fn apply_local_carrier_attachment(
    local_char: *mut Il2CppObject,
    style: CarryStyle,
) -> bool {
    unsafe { apply_carrier_attachment_internal(local_char, style) }
}

/// Remove active multiplayer carrier attachment from `local_char`.
///
/// # Safety
/// Unity main thread only.
pub unsafe fn remove_local_carrier_attachment(local_char: *mut Il2CppObject) -> bool {
    unsafe { remove_carrier_attachment_internal(local_char) }
}

/// Apply (`Some(style)`) or remove (`None`) carrier arm-pose attachment visuals on a remote
/// `carrier_clone` (aliasing-guarded against `local_char`) and refresh `OverrideArms` immediately.
///
/// # Safety
/// Unity main thread only.
pub unsafe fn set_remote_carrier_attachment(
    carrier_clone: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    style: Option<CarryStyle>,
) -> bool {
    unsafe {
        if !is_unity_object_alive(carrier_clone)
            || (!local_char.is_null() && carrier_clone == local_char)
        {
            return false;
        }
        match style {
            Some(s) => apply_carrier_attachment_internal(carrier_clone, s),
            None => remove_carrier_attachment_internal(carrier_clone),
        }
    }
}

/// Capture standing root-relative vanilla `"shoulder"` & `"front"` handle poses from `local_char`
/// (whose `PuppetMaster` IS live and moving) so remote `carrier_clone`s never read frozen
/// PuppetMaster-parented handles (`#358`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `local_char`.
pub(crate) unsafe fn cache_vanilla_carrier_handle_offsets_from_local(
    local_char: *mut Il2CppObject,
) {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return;
        }
        let mode: i32 = read_field(
            local_char,
            offsets::proto::character::instance::CONTROL_MODE,
        );
        if mode != 0 {
            return;
        }
        let Some(root_tf) = Component::transform(local_char) else {
            return;
        };
        let Some(root_pos) = Transform::position(root_tf).map(NetVec3::from) else {
            return;
        };
        let root_rot = Transform::rotation(root_tf)
            .map(NetQuat::from)
            .unwrap_or(NetQuat::IDENTITY)
            .normalized();
        let carriers_data: *mut Il2CppObject =
            read_field(local_char, OFFSET_CHARACTER_CARRIERS_DATA);
        if carriers_data.is_null() {
            return;
        }
        let default_putdown = NetVec3::new(0.0, 0.35, 0.75);
        for style in [CarryStyle::Shoulder, CarryStyle::Front] {
            let Some(carry_data) =
                lookup_fake_dictionary_string(carriers_data, carrier_data_key(style))
            else {
                continue;
            };
            let handle_tf: *mut Il2CppObject = read_field(carry_data, OFFSET_CARRY_DATA_HANDLE);
            if !is_unity_object_alive(handle_tf) {
                continue;
            }
            let Some(h_pos) = Transform::position(handle_tf).map(NetVec3::from) else {
                continue;
            };
            let dx = h_pos.x - root_pos.x;
            let dy = h_pos.y - root_pos.y;
            let dz = h_pos.z - root_pos.z;
            if !h_pos.x.is_finite()
                || !h_pos.y.is_finite()
                || !h_pos.z.is_finite()
                || dx * dx + dy * dy + dz * dz
                    > MAX_CARRIER_HANDLE_DIST_FROM_ROOT_M * MAX_CARRIER_HANDLE_DIST_FROM_ROOT_M
            {
                continue;
            }
            let h_rot = Transform::rotation(handle_tf)
                .map(NetQuat::from)
                .unwrap_or(root_rot)
                .normalized();
            let putdown_raw: Vector3 = read_field(carry_data, OFFSET_CARRY_DATA_OFFSET_ON_PUTDOWN);
            let putdown_off = if putdown_raw.x.is_finite()
                && putdown_raw.y.is_finite()
                && putdown_raw.z.is_finite()
                && (putdown_raw.x * putdown_raw.x
                    + putdown_raw.y * putdown_raw.y
                    + putdown_raw.z * putdown_raw.z)
                    > 1e-4
            {
                NetVec3::from(putdown_raw)
            } else {
                default_putdown
            };
            let rel =
                compute_root_relative_handle_pose(root_pos, root_rot, h_pos, h_rot, putdown_off);
            let mut guard = CACHED_LOCAL_HANDLES
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard[style_slot(style)] = Some(rel);
        }
    }
}

/// Resolve `(handle_pos, handle_rot, carrier_rot, putdown_local, used_vanilla_handle)`:
/// - On `local_char` (live `PuppetMaster`): reads `carriersData[style].handle` directly when
///   within `2.2m` of root (and refreshes `CACHED_LOCAL_HANDLES`).
/// - On remote `carrier_clone` (whose `PuppetMaster` is disabled/frozen at spawn, `#358`):
///   NEVER reads the frozen PuppetMaster handle; projects `CACHED_LOCAL_HANDLES` onto
///   `carrier_clone`'s live `(pos, rot)` so orientation & position match vanilla anywhere in map!
unsafe fn resolve_character_carry_anchor_pose(
    carrier: *mut Il2CppObject,
    style: CarryStyle,
) -> Option<(NetVec3, NetQuat, NetQuat, NetVec3, bool)> {
    unsafe {
        if !is_unity_object_alive(carrier) {
            return None;
        }
        let carrier_tf = Component::transform(carrier)?;
        let carrier_pos = NetVec3::from(Transform::position(carrier_tf)?);
        let carrier_rot = Transform::rotation(carrier_tf)
            .map(NetQuat::from)
            .unwrap_or(NetQuat::IDENTITY)
            .normalized();

        let default_putdown = NetVec3::new(0.0, 0.35, 0.75);
        let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
        if !local_char.is_null() {
            let needs_cache = CACHED_LOCAL_HANDLES
                .lock()
                .unwrap_or_else(|e| e.into_inner())[style_slot(style)]
            .is_none();
            if needs_cache {
                cache_vanilla_carrier_handle_offsets_from_local(local_char);
            }
        }

        let is_local_char = !local_char.is_null() && carrier == local_char;
        if is_local_char {
            let carriers_data: *mut Il2CppObject =
                read_field(carrier, OFFSET_CHARACTER_CARRIERS_DATA);
            if let Some(carry_data) =
                lookup_fake_dictionary_string(carriers_data, carrier_data_key(style))
            {
                let handle_tf: *mut Il2CppObject = read_field(carry_data, OFFSET_CARRY_DATA_HANDLE);
                let putdown_raw: Vector3 =
                    read_field(carry_data, OFFSET_CARRY_DATA_OFFSET_ON_PUTDOWN);
                let putdown_off = if putdown_raw.x.is_finite()
                    && putdown_raw.y.is_finite()
                    && putdown_raw.z.is_finite()
                    && (putdown_raw.x * putdown_raw.x
                        + putdown_raw.y * putdown_raw.y
                        + putdown_raw.z * putdown_raw.z)
                        > 1e-4
                {
                    NetVec3::from(putdown_raw)
                } else {
                    default_putdown
                };
                if is_unity_object_alive(handle_tf)
                    && let Some(h_pos) = Transform::position(handle_tf).map(NetVec3::from)
                {
                    let dx = h_pos.x - carrier_pos.x;
                    let dy = h_pos.y - carrier_pos.y;
                    let dz = h_pos.z - carrier_pos.z;
                    if h_pos.x.is_finite()
                        && h_pos.y.is_finite()
                        && h_pos.z.is_finite()
                        && dx * dx + dy * dy + dz * dz
                            <= MAX_CARRIER_HANDLE_DIST_FROM_ROOT_M
                                * MAX_CARRIER_HANDLE_DIST_FROM_ROOT_M
                    {
                        let h_rot = Transform::rotation(handle_tf)
                            .map(NetQuat::from)
                            .unwrap_or(carrier_rot)
                            .normalized();
                        return Some((h_pos, h_rot, carrier_rot, putdown_off, true));
                    }
                }
            }
        }

        // Remote carrier_clone (or fallback): project cached standing vanilla handle pose onto live
        // carrier root Transform — 100% immune to frozen PuppetMaster handles at spawn (`#358`).
        let cached = CACHED_LOCAL_HANDLES
            .lock()
            .unwrap_or_else(|e| e.into_inner())[style_slot(style)];
        if let Some(rel) = cached {
            let (h_pos, h_rot) = apply_root_relative_handle_pose(carrier_pos, carrier_rot, rel);
            return Some((h_pos, h_rot, carrier_rot, rel.putdown_local, true));
        }

        let anim: *mut Il2CppObject =
            read_field(carrier, offsets::proto::character::instance::ANIMATOR);
        let mut chest_id = BONE_CHEST;
        let chest_pos = is_unity_object_alive(anim)
            .then(|| {
                METHOD_ANIMATOR_GET_BONE_CARRY
                    .call1(anim, &mut chest_id)
                    .ok()
                    .filter(|&t| is_unity_object_alive(t))
                    .and_then(|t| Transform::position(t))
                    .map(NetVec3::from)
            })
            .flatten()
            .unwrap_or_else(|| NetVec3::new(carrier_pos.x, carrier_pos.y + 1.25, carrier_pos.z));

        let local_off = match style {
            CarryStyle::Shoulder => NetVec3::new(0.18, 0.14, 0.02),
            CarryStyle::Front => NetVec3::new(0.0, -0.08, 0.34),
        };
        let world_off = rotate_vec_by_quat(carrier_rot, local_off);
        Some((
            NetVec3::new(
                chest_pos.x + world_off.x,
                chest_pos.y + world_off.y,
                chest_pos.z + world_off.z,
            ),
            carrier_rot,
            carrier_rot,
            default_putdown,
            false,
        ))
    }
}

/// Resolve the live world-space carry handle position on `character` (`local_char` or
/// `carrier_clone`) for zero-lag `carried_clone` ragdoll anchoring (`#342` / `#346` / `#350`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn resolve_character_carry_anchor(
    character: *mut Il2CppObject,
    style: CarryStyle,
) -> Option<NetVec3> {
    unsafe { resolve_character_carry_anchor_pose(character, style).map(|(pos, _, _, _, _)| pos) }
}

unsafe fn resolve_carried_handle_pose(
    carried_char: *mut Il2CppObject,
    style: CarryStyle,
) -> Option<(NetVec3, NetQuat)> {
    unsafe {
        let carry_dict: *mut Il2CppObject = read_field(carried_char, OFFSET_ACTOR_CARRY_DATA);
        let entry = lookup_fake_dictionary_string(carry_dict, carried_data_key(style))
            .or_else(|| lookup_fake_dictionary_string(carry_dict, CARRIED_KEY_HIP))?;
        let handle_tf: *mut Il2CppObject = read_field(entry, OFFSET_CARRY_DATA_HANDLE);
        if !is_unity_object_alive(handle_tf) {
            return None;
        }
        let pos = Transform::position(handle_tf).map(NetVec3::from)?;
        let rot = Transform::rotation(handle_tf)
            .map(NetQuat::from)
            .unwrap_or(NetQuat::IDENTITY)
            .normalized();
        Some((pos, rot))
    }
}

unsafe fn estimate_carrier_handle_velocity(
    carrier_ptr: usize,
    handle_pos: NetVec3,
    dt_secs: f32,
) -> NetVec3 {
    let mut guard = PREV_CARRIER_HANDLE_POS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = *guard;
    *guard = Some((carrier_ptr, handle_pos));
    let Some((prev_ptr, prev_pos)) = prev else {
        return NetVec3::ZERO;
    };
    if prev_ptr != carrier_ptr || dt_secs < 1e-4 {
        return NetVec3::ZERO;
    }
    let dt = dt_secs.clamp(0.004, 0.1);
    let mut vx = (handle_pos.x - prev_pos.x) / dt;
    let mut vy = (handle_pos.y - prev_pos.y) / dt;
    let mut vz = (handle_pos.z - prev_pos.z) / dt;
    let spd_sq = vx * vx + vy * vy + vz * vz;
    if spd_sq > MAX_CARRIER_FEEDFORWARD_SPEED_MPS * MAX_CARRIER_FEEDFORWARD_SPEED_MPS {
        let s = MAX_CARRIER_FEEDFORWARD_SPEED_MPS / spd_sq.sqrt();
        vx *= s;
        vy *= s;
        vz *= s;
    }
    NetVec3::new(vx, vy, vz)
}

unsafe fn apply_carry_spring_to_rb(
    rb: *mut Il2CppObject,
    target_pos: NetVec3,
    target_rot: Option<NetQuat>,
    carrier_vel: NetVec3,
    params: CarrySpringParams,
    dt_secs: f32,
) -> Option<NetVec3> {
    unsafe {
        if !is_unity_object_alive(rb) {
            return None;
        }
        let pos = METHOD_RB_GET_POSITION
            .call0(rb)
            .ok()
            .and_then(|b| unbox_value::<Vector3>(b))
            .map(NetVec3::from)?;
        let vel = METHOD_RB_GET_VELOCITY
            .call0(rb)
            .ok()
            .and_then(|b| unbox_value::<Vector3>(b))
            .map(NetVec3::from)
            .unwrap_or(NetVec3::ZERO);
        let rel_vel = NetVec3::new(
            vel.x - carrier_vel.x,
            vel.y - carrier_vel.y,
            vel.z - carrier_vel.z,
        );

        let dv = compute_clamped_carry_dv(pos, rel_vel, target_pos, params, dt_secs);
        if dv.x.abs() > 1e-5 || dv.y.abs() > 1e-5 || dv.z.abs() > 1e-5 {
            let mut dv_v: Vector3 = dv.into();
            let mut mode: i32 = FORCE_MODE_VELOCITY_CHANGE;
            let _ = METHOD_RB_ADD_FORCE_MODE.call2(rb, &mut dv_v, &mut mode);
        }

        if let Some(t_rot) = target_rot
            && let Some(cur_rot) = METHOD_RB_GET_ROTATION
                .call0(rb)
                .ok()
                .and_then(|b| unbox_value::<Quaternion>(b))
                .map(NetQuat::from)
        {
            let omega = compute_clamped_angular_velocity(
                cur_rot,
                t_rot,
                CARRY_ANGULAR_GAIN,
                CARRY_MAX_ANGULAR_VEL_RAD_S,
            );
            let mut omega_v: Vector3 = omega.into();
            let _ = METHOD_RB_SET_ANGULAR_VELOCITY.call1(rb, &mut omega_v);
        }
        Some(pos)
    }
}

/// Tick the carried peer's local ragdoll physics once per Unity main-thread frame (`#344`/`#349`):
/// - Disables `carrier_clone`'s capsule so the carried ragdoll never bounces off it.
/// - Aligns `local_char`'s `carriedHandle` (`"hip"`/`"chest"`) 1:1 in BOTH position and rotation
///   onto `carrier_clone`'s `carrierHandle` (`"shoulder"`/`"front"`) with carrier velocity
///   feedforward and `> 2.0m` safety `PuppetMaster::Teleport`.
///
/// # Safety
/// Must be called on the Unity main thread with live `local_char` and `carrier_clone`.
pub unsafe fn tick_local_carried_physics(
    local_char: *mut Il2CppObject,
    carrier_clone: *mut Il2CppObject,
    style: CarryStyle,
    dt_secs: f32,
) -> bool {
    unsafe {
        if !is_unity_object_alive(local_char)
            || !is_unity_object_alive(carrier_clone)
            || local_char == carrier_clone
        {
            return false;
        }

        set_clone_capsule_enabled(carrier_clone, local_char, false);

        let cur_mode: i32 = read_field(
            local_char,
            offsets::proto::character::instance::CONTROL_MODE,
        );
        if cur_mode != 1 {
            let mut force_ragdoll: u8 = 1;
            let mut kill_vel: u8 = 1;
            let _ = METHOD_CHAR_SWITCH_TO_RAGDOLL_CARRY.call2(
                local_char,
                &mut force_ragdoll,
                &mut kill_vel,
            );
            return false;
        }

        let Some((anchor_pos, anchor_rot, carrier_rot, _, has_vanilla_handle)) =
            resolve_character_carry_anchor_pose(carrier_clone, style)
        else {
            return false;
        };
        let carrier_vel =
            estimate_carrier_handle_velocity(carrier_clone as usize, anchor_pos, dt_secs);

        let rc = read_character_ragdoll(local_char);
        if rc.is_null() {
            return false;
        }
        let mut upright: u8 = 0;
        let mut force_ev: u8 = 0;
        let _ = METHOD_RC_SET_UPRIGHT_CARRY.call2(rc, &mut upright, &mut force_ev);

        let rb_hip: *mut Il2CppObject = read_field(rc, OFFSET_RAGDOLL_CONTROLLER_RB_HIP);
        let rb_chest: *mut Il2CppObject =
            read_field(rc, OFFSET_RAGDOLL_CONTROLLER_RB_ABDOMEN_UPPER);
        let primary_rb = match style {
            CarryStyle::Shoulder => rb_hip,
            CarryStyle::Front => {
                if is_unity_object_alive(rb_chest) {
                    rb_chest
                } else {
                    rb_hip
                }
            }
        };

        // Exact vanilla handle-to-handle orientation + position target when both handles are live!
        let mut aligned_target: Option<(NetVec3, NetQuat)> = None;
        if has_vanilla_handle
            && is_unity_object_alive(primary_rb)
            && let (Some((ch_pos, ch_rot)), Some(rb_pos), Some(rb_rot)) = (
                resolve_carried_handle_pose(local_char, style),
                METHOD_RB_GET_POSITION
                    .call0(primary_rb)
                    .ok()
                    .and_then(|b| unbox_value::<Vector3>(b))
                    .map(NetVec3::from),
                METHOD_RB_GET_ROTATION
                    .call0(primary_rb)
                    .ok()
                    .and_then(|b| unbox_value::<Quaternion>(b))
                    .map(NetQuat::from),
            )
        {
            aligned_target = Some(compute_handle_aligned_rb_target(
                anchor_pos, anchor_rot, ch_pos, ch_rot, rb_pos, rb_rot,
            ));
        }

        let (primary_target_pos, primary_target_rot) = match aligned_target {
            Some((p, q)) => (p, Some(q)),
            None => {
                let (hip_t, chest_t) = compute_carry_body_targets(anchor_pos, carrier_rot, style);
                match style {
                    CarryStyle::Shoulder => (hip_t, None),
                    CarryStyle::Front => (chest_t, None),
                }
            }
        };

        if is_unity_object_alive(primary_rb)
            && let Some(rb_pos) = METHOD_RB_GET_POSITION
                .call0(primary_rb)
                .ok()
                .and_then(|b| unbox_value::<Vector3>(b))
                .map(NetVec3::from)
        {
            let dx = primary_target_pos.x - rb_pos.x;
            let dy = primary_target_pos.y - rb_pos.y;
            let dz = primary_target_pos.z - rb_pos.z;
            if dx * dx + dy * dy + dz * dz > CARRY_TELEPORT_SNAP_DIST_M * CARRY_TELEPORT_SNAP_DIST_M
            {
                let _ = METHOD_RC_KILL_VELOCITY_CARRY.call0(rc);
                let pm = read_character_puppet_master(local_char);
                if is_unity_object_alive(pm) {
                    let _ = call_puppet_master_teleport(
                        pm,
                        primary_target_pos,
                        primary_target_rot.unwrap_or(carrier_rot),
                        true,
                    );
                }
                return true;
            }
        }

        let primary_ok = apply_carry_spring_to_rb(
            primary_rb,
            primary_target_pos,
            primary_target_rot,
            carrier_vel,
            CarrySpringParams {
                stiffness: CARRY_SPRING_STIFFNESS,
                damping: CARRY_SPRING_DAMPING,
                gravity_comp: CARRY_GRAVITY_COMP_MPS2,
                max_accel: CARRY_MAX_ACCEL_MPS2,
            },
            dt_secs,
        )
        .is_some();

        // Gentle secondary stabilization on the non-primary torso RB only when vanilla handle is absent.
        if aligned_target.is_none() {
            let (hip_t, chest_t) = compute_carry_body_targets(anchor_pos, carrier_rot, style);
            let (sec_rb, sec_t) = match style {
                CarryStyle::Shoulder => (rb_chest, chest_t),
                CarryStyle::Front => (rb_hip, hip_t),
            };
            let _ = apply_carry_spring_to_rb(
                sec_rb,
                sec_t,
                None,
                carrier_vel,
                CarrySpringParams {
                    stiffness: CARRY_SECONDARY_STIFFNESS,
                    damping: CARRY_SECONDARY_DAMPING,
                    gravity_comp: CARRY_GRAVITY_COMP_MPS2 * 0.7,
                    max_accel: CARRY_MAX_ACCEL_MPS2,
                },
                dt_secs,
            );
        }

        primary_ok
    }
}

/// Cleanly release a carried local peer on `CarryStop` / carrier disconnect (`#296`/`#349`).
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn stop_local_carried_physics(
    local_char: *mut Il2CppObject,
    carrier_clone: Option<*mut Il2CppObject>,
    style: CarryStyle,
) -> bool {
    unsafe {
        {
            let mut guard = PREV_CARRIER_HANDLE_POS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *guard = None;
        }
        if let Some(cc) = carrier_clone
            && is_unity_object_alive(cc)
            && cc != local_char
        {
            set_clone_capsule_enabled(cc, local_char, true);
        }
        if !is_unity_object_alive(local_char) {
            return false;
        }
        let rc = read_character_ragdoll(local_char);
        if !rc.is_null() {
            let _ = METHOD_RC_KILL_VELOCITY_CARRY.call0(rc);
        }

        if let Some(carrier_clone) = carrier_clone
            && is_unity_object_alive(carrier_clone)
            && carrier_clone != local_char
            && let Some((_, _, carrier_rot, putdown_local, _)) =
                resolve_character_carry_anchor_pose(carrier_clone, style)
            && let Some(carrier_tf) = Component::transform(carrier_clone)
            && let Some(c_pos) = Transform::position(carrier_tf).map(NetVec3::from)
        {
            let world_off = rotate_vec_by_quat(carrier_rot, putdown_local);
            let drop_pos = NetVec3::new(
                c_pos.x + world_off.x,
                c_pos.y + world_off.y.clamp(0.15, 0.75),
                c_pos.z + world_off.z,
            );
            let pm = read_character_puppet_master(local_char);
            if is_unity_object_alive(pm) {
                let _ = call_puppet_master_teleport(pm, drop_pos, carrier_rot, true);
            }
            if !rc.is_null() {
                let _ = METHOD_RC_KILL_VELOCITY_CARRY.call0(rc);
            }
        }
        true
    }
}
