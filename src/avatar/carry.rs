//! Co-op Carry / Put Down runtime helpers (`#250` / `#295` / `#296` / `#298`):
//! - Carrier side: applies/removes vanilla `"CarryingShoulder"` / `"CarryingDouble"`
//!   `Proto.Attachment` on `localChar` via `Item::AddSingleAttachment` (`0x7DC840`) /
//!   `Item::RemoveSingleAttachment` (`0x7EFFC0`) for real vanilla carrying arms pose + walk speed cap.
//! - Carried side: keeps `localChar` in `RagdollAlive` (`controlMode == 1`, `SetUpright(false)`)
//!   and applies a frame-rate-independent, mass-independent critically-damped velocity spring
//!   (`Rigidbody::AddForce(..., ForceMode::VelocityChange)`) toward `carrier_clone`'s live vanilla
//!   `carriersData (+0xB38)` `Util.CarryData.handle (+0x10)` `Transform` (with fallback bone anchor
//!   and `> 2.0m` safety teleport snap).

use crate::avatar::peer_actions::{
    RVA_CHARACTER_SWITCH_TO_RAGDOLL_MODE, RVA_RAGDOLL_CONTROLLER_KILL_VELOCITY,
    RVA_RAGDOLL_CONTROLLER_SET_UPRIGHT, TYPE_RAGDOLL_CONTROLLER,
};
use crate::avatar::pose::rotate_vec_by_quat;
use crate::avatar::puppet::{
    call_puppet_master_teleport, read_character_puppet_master, read_character_ragdoll,
};
use crate::avatar::ragdoll_pose::{BONE_CHEST, RVA_ANIMATOR_GET_BONE_TRANSFORM};
use crate::plugin::{log_info_host, log_warn_host};
use crate::protocol::{CarryStyle, NetQuat, NetVec3};
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, Il2CppString as RawIl2CppString, Vector3};
use fots_modloader_sdk::generated::{offsets, types, TypeMeta};
use fots_modloader_sdk::il2cpp::{
    read_field, read_il2cpp_string, resolve_class, unbox_value, CachedRvaMethod, GcHandle,
    Il2CppDict, Il2CppList,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    create_il2cpp_string, is_unity_object_alive, read_unity_object_name, Component, GameManager,
    Resources, Transform,
};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Exact vanilla `Proto.AttachmentTemplate` names applied to the carrier (`#298`).
pub const TMPL_CARRYING_SHOULDER: &str = "CarryingShoulder";
pub const TMPL_CARRYING_DOUBLE: &str = "CarryingDouble";

/// Exact vanilla `Character.carriersData (+0xB38)` dictionary keys (`#298`).
pub const CARRIER_KEY_SHOULDER: &str = "shoulder";
pub const CARRIER_KEY_FRONT: &str = "front";

/// Verified `Proto.Character` / `Proto.Repository` / `Proto.Util.CarryData` / `FakeDictionary` offsets.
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

/// Verified non-ICF (`icf=1`) RVAs for carrier attachments and carried rigidbody spring-damper.
pub const RVA_ATTACHMENT_CTOR: usize = 0x6EAEB0;
pub const RVA_ITEM_ADD_SINGLE_ATTACHMENT: usize = 0x7DC840;
pub const RVA_ITEM_REMOVE_SINGLE_ATTACHMENT: usize = 0x7EFFC0;
pub const RVA_RIGIDBODY_ADD_FORCE_MODE: usize = 0x2B9D7F0;
pub const RVA_RIGIDBODY_GET_POSITION: usize = 0x2B9E480;
pub const RVA_RIGIDBODY_GET_VELOCITY: usize = 0x2B9E600;

/// Spring-damper tuning constants (frame-rate independent via `ForceMode::VelocityChange = 2`).
pub const CARRY_SPRING_STIFFNESS: f32 = 180.0;
pub const CARRY_SPRING_DAMPING: f32 = 24.0;
pub const CARRY_SECONDARY_STIFFNESS: f32 = 95.0;
pub const CARRY_SECONDARY_DAMPING: f32 = 18.0;
pub const CARRY_GRAVITY_COMP_MPS2: f32 = 14.5;
pub const CARRY_MAX_ACCEL_MPS2: f32 = 140.0;
pub const CARRY_MAX_DV_PER_FRAME: f32 = 4.5;
pub const CARRY_TELEPORT_SNAP_DIST_M: f32 = 2.0;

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
static METHOD_RB_ADD_FORCE_MODE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RIGIDBODY,
    b"AddForce\0",
    2,
    RVA_RIGIDBODY_ADD_FORCE_MODE,
    "UnityEngine.Rigidbody::AddForce(Vector3, ForceMode)",
);
static METHOD_RB_GET_POSITION: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RIGIDBODY,
    b"get_position\0",
    0,
    RVA_RIGIDBODY_GET_POSITION,
    "UnityEngine.Rigidbody::get_position",
);
static METHOD_RB_GET_VELOCITY: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RIGIDBODY,
    b"get_velocity\0",
    0,
    RVA_RIGIDBODY_GET_VELOCITY,
    "UnityEngine.Rigidbody::get_velocity",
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

fn active_carrier_attachments() -> &'static Mutex<HashMap<usize, ActiveCarrierAttachment>> {
    ACTIVE_CARRIER_ATTACHMENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Spring-damper parameters for mass-independent carry velocity steering.
#[derive(Debug, Clone, Copy)]
pub struct CarrySpringParams {
    pub stiffness: f32,
    pub damping: f32,
    pub gravity_comp: f32,
    pub max_accel: f32,
}

/// Exact `AttachmentTemplate` asset name for `style`.
#[inline]
pub const fn carrier_attachment_template_name(style: CarryStyle) -> &'static str {
    match style {
        CarryStyle::Shoulder => TMPL_CARRYING_SHOULDER,
        CarryStyle::Front => TMPL_CARRYING_DOUBLE,
    }
}

/// Exact `Character.carriersData (+0xB38)` lookup key for `style`.
#[inline]
pub const fn carrier_data_key(style: CarryStyle) -> &'static str {
    match style {
        CarryStyle::Shoulder => CARRIER_KEY_SHOULDER,
        CarryStyle::Front => CARRIER_KEY_FRONT,
    }
}

/// Compute a clamped, frame-rate-independent velocity delta (`ForceMode::VelocityChange`) pulling
/// a rigidbody at `(body_pos, body_vel)` toward `anchor_pos` with gravity feedforward.
/// Returns `NetVec3::ZERO` if any input is non-finite.
pub fn compute_clamped_carry_dv(
    body_pos: NetVec3,
    body_vel: NetVec3,
    anchor_pos: NetVec3,
    params: CarrySpringParams,
    dt_secs: f32,
) -> NetVec3 {
    let finite = body_pos.x.is_finite()
        && body_pos.y.is_finite()
        && body_pos.z.is_finite()
        && body_vel.x.is_finite()
        && body_vel.y.is_finite()
        && body_vel.z.is_finite()
        && anchor_pos.x.is_finite()
        && anchor_pos.y.is_finite()
        && anchor_pos.z.is_finite()
        && dt_secs.is_finite();
    if !finite {
        return NetVec3::ZERO;
    }
    let dt = dt_secs.clamp(0.004, 0.05);
    // Cap effective damping ratio per frame so `d * dt` never overshoots velocity reversal.
    let eff_damping = params.damping.min(0.85 / dt);

    let mut ax = (anchor_pos.x - body_pos.x) * params.stiffness - body_vel.x * eff_damping;
    let mut ay = (anchor_pos.y - body_pos.y) * params.stiffness - body_vel.y * eff_damping
        + params.gravity_comp;
    let mut az = (anchor_pos.z - body_pos.z) * params.stiffness - body_vel.z * eff_damping;

    let accel_sq = ax * ax + ay * ay + az * az;
    let max_a = params.max_accel.max(1.0);
    if accel_sq > max_a * max_a {
        let scale = max_a / accel_sq.sqrt();
        ax *= scale;
        ay *= scale;
        az *= scale;
    }

    let mut dvx = ax * dt;
    let mut dvy = ay * dt;
    let mut dvz = az * dt;
    let dv_sq = dvx * dvx + dvy * dvy + dvz * dvz;
    if dv_sq > CARRY_MAX_DV_PER_FRAME * CARRY_MAX_DV_PER_FRAME {
        let scale = CARRY_MAX_DV_PER_FRAME / dv_sq.sqrt();
        dvx *= scale;
        dvy *= scale;
        dvz *= scale;
    }

    NetVec3::new(dvx, dvy, dvz)
}

/// Compute primary (`rbHip`) and secondary (`rbAbdomenUpper`) world targets around `anchor`
/// given the carrier's world rotation `carrier_rot` and `style`.
pub fn compute_carry_body_targets(
    anchor: NetVec3,
    carrier_rot: NetQuat,
    style: CarryStyle,
) -> (NetVec3, NetVec3) {
    let q = carrier_rot.normalized();
    let (hip_local, chest_local) = match style {
        // Fireman carry: pelvis rests on shoulder handle; upper chest drapes slightly behind.
        CarryStyle::Shoulder => (NetVec3::ZERO, NetVec3::new(0.0, -0.05, -0.14)),
        // Cradle carry: hips slightly to carrier's left arm, upper torso cradled slightly right & up.
        CarryStyle::Front => (
            NetVec3::new(-0.12, -0.02, 0.0),
            NetVec3::new(0.18, 0.08, 0.0),
        ),
    };
    let hip_off = rotate_vec_by_quat(q, hip_local);
    let chest_off = rotate_vec_by_quat(q, chest_local);
    (
        NetVec3::new(
            anchor.x + hip_off.x,
            anchor.y + hip_off.y,
            anchor.z + hip_off.z,
        ),
        NetVec3::new(
            anchor.x + chest_off.x,
            anchor.y + chest_off.y,
            anchor.z + chest_off.z,
        ),
    )
}

/// Lookup a string-keyed value inside a `Proto.Util.FakeDictionary<string, T>` checking both
/// its runtime `dict (+0x18)` and its serialized `initialDictionary (+0x10)` fallback.
unsafe fn lookup_fake_dictionary_string(
    fake_dict: *mut Il2CppObject,
    target_key: &str,
) -> Option<*mut Il2CppObject> {
    if fake_dict.is_null() {
        return None;
    }
    let dict_ptr: *mut Il2CppObject = read_field(fake_dict, OFFSET_FAKE_DICT_DICT);
    if let Some(dict) = Il2CppDict::<*mut RawIl2CppString, *mut Il2CppObject>::from_raw(dict_ptr) {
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

unsafe fn find_carrier_attachment_template(style: CarryStyle) -> Option<*mut Il2CppObject> {
    let target_name = carrier_attachment_template_name(style);

    if let Ok(Some(gm)) = GameManager::instance() {
        let gm_ptr = gm.as_ptr();
        if is_unity_object_alive(gm_ptr) {
            let repo: *mut Il2CppObject =
                read_field(gm_ptr, offsets::proto::game_manager::instance::REPOSITORY);
            if is_unity_object_alive(repo) {
                let fake_dict: *mut Il2CppObject =
                    read_field(repo, OFFSET_REPOSITORY_ATTACHMENT_TEMPLATES);
                if let Some(tmpl) = lookup_fake_dictionary_string(fake_dict, target_name) {
                    if is_unity_object_alive(tmpl) {
                        return Some(tmpl);
                    }
                }
            }
        }
    }

    if let Ok(all) = Resources::find_objects_of_type_all(TYPE_ATTACHMENT_TEMPLATE) {
        for tmpl in all {
            if !is_unity_object_alive(tmpl) {
                continue;
            }
            if read_unity_object_name(tmpl)
                .is_some_and(|n| n.trim().eq_ignore_ascii_case(target_name))
            {
                return Some(tmpl);
            }
        }
    }
    None
}

unsafe fn apply_carrier_attachment_internal(
    target_char: *mut Il2CppObject,
    style: CarryStyle,
) -> bool {
    if !is_unity_object_alive(target_char) {
        return false;
    }
    let key = target_char as usize;

    {
        let guard = active_carrier_attachments()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(active) = guard.get(&key) {
            if active.style == style {
                return true;
            }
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

unsafe fn remove_carrier_attachment_internal(target_char: *mut Il2CppObject) -> bool {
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
        METHOD_ITEM_REMOVE_SINGLE_ATTACHMENT
            .invoke_instance(target_char, &mut il2cpp_args![att, &mut recalc])
            .is_ok()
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

/// Drop any tracked carrier attachment GC handle when a cloned dummy avatar is destroyed.
pub(crate) fn forget_carrier_attachment_ptr(char_raw_ptr: usize) {
    if char_raw_ptr != 0 {
        let mut guard = active_carrier_attachments()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.remove(&char_raw_ptr);
    }
}

/// Apply the vanilla `"CarryingShoulder"` or `"CarryingDouble"` attachment onto the local carrier
/// `local_char` (`#298`) for real carrying arms animation + walk speed cap.
///
/// # Safety
/// Must be called on the Unity main thread with a live local `Proto.Character`.
pub unsafe fn apply_local_carrier_attachment(
    local_char: *mut Il2CppObject,
    style: CarryStyle,
) -> bool {
    apply_carrier_attachment_internal(local_char, style)
}

/// Remove any active multiplayer carrier attachment (`"CarryingShoulder"` / `"CarryingDouble"`)
/// from `local_char` cleanly via `Proto.Item::RemoveSingleAttachment(local_char, att, true)`.
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn remove_local_carrier_attachment(local_char: *mut Il2CppObject) -> bool {
    remove_carrier_attachment_internal(local_char)
}

/// Apply (`Some(style)`) or remove (`None`) carrier arm-pose attachment visuals on a remote
/// `carrier_clone` (with strict pointer-aliasing guard against `local_char`).
///
/// # Safety
/// Must be called on the Unity main thread with a live remote `carrier_clone`.
pub unsafe fn set_remote_carrier_attachment(
    carrier_clone: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    style: Option<CarryStyle>,
) -> bool {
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

/// Resolve the live world-space carry anchor `(anchor_pos, carrier_rot, putdown_offset_local)` on
/// `carrier_clone`, preferring `carrier_clone.carriersData (+0xB38)[key].handle (+0x10)` and
/// falling back to `BONE_CHEST` / root transform offsets.
unsafe fn resolve_carrier_clone_anchor(
    carrier_clone: *mut Il2CppObject,
    style: CarryStyle,
) -> Option<(NetVec3, NetQuat, NetVec3)> {
    if !is_unity_object_alive(carrier_clone) {
        return None;
    }
    let carrier_tf = Component::transform(carrier_clone)?;
    let carrier_pos = NetVec3::from(Transform::position(carrier_tf)?);
    let carrier_rot = Transform::rotation(carrier_tf)
        .map(NetQuat::from)
        .unwrap_or(NetQuat::IDENTITY)
        .normalized();

    let default_putdown = NetVec3::new(0.0, 0.35, 0.75);
    let carriers_data: *mut Il2CppObject =
        read_field(carrier_clone, OFFSET_CHARACTER_CARRIERS_DATA);
    if let Some(carry_data) = lookup_fake_dictionary_string(carriers_data, carrier_data_key(style))
    {
        let handle_tf: *mut Il2CppObject = read_field(carry_data, OFFSET_CARRY_DATA_HANDLE);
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
        if let Some(pos) = is_unity_object_alive(handle_tf)
            .then(|| Transform::position(handle_tf))
            .flatten()
        {
            let v = NetVec3::from(pos);
            if v.x.is_finite() && v.y.is_finite() && v.z.is_finite() {
                return Some((v, carrier_rot, putdown_off));
            }
        }
    }

    // Fallback: carrier's Chest bone (or root + 1.25m) + style local offset.
    let anim: *mut Il2CppObject =
        read_field(carrier_clone, offsets::proto::character::instance::ANIMATOR);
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
        default_putdown,
    ))
}

unsafe fn apply_carry_spring_to_rb(
    rb: *mut Il2CppObject,
    target: NetVec3,
    params: CarrySpringParams,
    dt_secs: f32,
) -> Option<NetVec3> {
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

    let dv = compute_clamped_carry_dv(pos, vel, target, params, dt_secs);
    if dv.x.abs() > 1e-5 || dv.y.abs() > 1e-5 || dv.z.abs() > 1e-5 {
        let mut dv_v: Vector3 = dv.into();
        let mut mode: i32 = FORCE_MODE_VELOCITY_CHANGE;
        let _ = METHOD_RB_ADD_FORCE_MODE.call2(rb, &mut dv_v, &mut mode);
    }
    Some(pos)
}

/// Tick the carried peer's local ragdoll physics once per Unity main-thread frame (`#296`/`#298`):
/// - Keeps `local_char` in `RagdollAlive` (`controlMode == 1`, `SetUpright(false, false)`).
/// - Pulls `rbHip` (`+0xC0`) and `rbAbdomenUpper` (`+0xD0`) smoothly toward `carrier_clone`'s
///   live vanilla `carriersData` anchor using clamped velocity-change springs, with a `> 2.0m`
///   safety `PuppetMaster::Teleport` snap if snagged on geometry.
///
/// # Safety
/// Must be called on the Unity main thread with live `local_char` and `carrier_clone`.
pub unsafe fn tick_local_carried_physics(
    local_char: *mut Il2CppObject,
    carrier_clone: *mut Il2CppObject,
    style: CarryStyle,
    dt_secs: f32,
) -> bool {
    if !is_unity_object_alive(local_char)
        || !is_unity_object_alive(carrier_clone)
        || local_char == carrier_clone
    {
        return false;
    }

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

    let Some((anchor_pos, carrier_rot, _)) = resolve_carrier_clone_anchor(carrier_clone, style)
    else {
        return false;
    };

    let rc = read_character_ragdoll(local_char);
    if rc.is_null() {
        return false;
    }
    let mut upright: u8 = 0;
    let mut force_ev: u8 = 0;
    let _ = METHOD_RC_SET_UPRIGHT_CARRY.call2(rc, &mut upright, &mut force_ev);

    let (hip_target, chest_target) = compute_carry_body_targets(anchor_pos, carrier_rot, style);
    let rb_hip: *mut Il2CppObject = read_field(rc, OFFSET_RAGDOLL_CONTROLLER_RB_HIP);
    let rb_chest: *mut Il2CppObject = read_field(rc, OFFSET_RAGDOLL_CONTROLLER_RB_ABDOMEN_UPPER);

    // If snagged behind a wall/doorframe (> 2.0m away), gently teleport PuppetMaster to anchor.
    if is_unity_object_alive(rb_hip) {
        if let Some(hip_pos) = METHOD_RB_GET_POSITION
            .call0(rb_hip)
            .ok()
            .and_then(|b| unbox_value::<Vector3>(b))
            .map(NetVec3::from)
        {
            let dx = hip_target.x - hip_pos.x;
            let dy = hip_target.y - hip_pos.y;
            let dz = hip_target.z - hip_pos.z;
            if dx * dx + dy * dy + dz * dz > CARRY_TELEPORT_SNAP_DIST_M * CARRY_TELEPORT_SNAP_DIST_M
            {
                let _ = METHOD_RC_KILL_VELOCITY_CARRY.call0(rc);
                let pm = read_character_puppet_master(local_char);
                if is_unity_object_alive(pm) {
                    let _ = call_puppet_master_teleport(pm, hip_target, carrier_rot, true);
                }
                return true;
            }
        }
    }

    let hip_ok = apply_carry_spring_to_rb(
        rb_hip,
        hip_target,
        CarrySpringParams {
            stiffness: CARRY_SPRING_STIFFNESS,
            damping: CARRY_SPRING_DAMPING,
            gravity_comp: CARRY_GRAVITY_COMP_MPS2,
            max_accel: CARRY_MAX_ACCEL_MPS2,
        },
        dt_secs,
    )
    .is_some();

    let chest_params = match style {
        CarryStyle::Shoulder => CarrySpringParams {
            stiffness: CARRY_SECONDARY_STIFFNESS,
            damping: CARRY_SECONDARY_DAMPING,
            gravity_comp: CARRY_GRAVITY_COMP_MPS2 * 0.6,
            max_accel: CARRY_MAX_ACCEL_MPS2,
        },
        CarryStyle::Front => CarrySpringParams {
            stiffness: CARRY_SPRING_STIFFNESS * 0.85,
            damping: CARRY_SPRING_DAMPING,
            gravity_comp: CARRY_GRAVITY_COMP_MPS2,
            max_accel: CARRY_MAX_ACCEL_MPS2,
        },
    };
    let _ = apply_carry_spring_to_rb(rb_chest, chest_target, chest_params, dt_secs);

    hip_ok
}

/// Cleanly release a carried local peer on `CarryStop` / carrier disconnect (`#296`/`#298`/`#302`):
/// kills ragdoll velocity and gently places them next to the carrier using vanilla `offsetOnPutdown`.
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn stop_local_carried_physics(
    local_char: *mut Il2CppObject,
    carrier_clone: Option<*mut Il2CppObject>,
    style: CarryStyle,
) -> bool {
    if !is_unity_object_alive(local_char) {
        return false;
    }
    let rc = read_character_ragdoll(local_char);
    if !rc.is_null() {
        let _ = METHOD_RC_KILL_VELOCITY_CARRY.call0(rc);
    }

    if let Some(carrier_clone) = carrier_clone {
        if is_unity_object_alive(carrier_clone) && carrier_clone != local_char {
            if let Some((_, carrier_rot, putdown_local)) =
                resolve_carrier_clone_anchor(carrier_clone, style)
            {
                if let Some(carrier_tf) = Component::transform(carrier_clone) {
                    if let Some(c_pos) = Transform::position(carrier_tf).map(NetVec3::from) {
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
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn carry_verified_constants_templates_and_keys() {
        assert_eq!(
            carrier_attachment_template_name(CarryStyle::Shoulder),
            "CarryingShoulder"
        );
        assert_eq!(
            carrier_attachment_template_name(CarryStyle::Front),
            "CarryingDouble"
        );
        assert_eq!(carrier_data_key(CarryStyle::Shoulder), "shoulder");
        assert_eq!(carrier_data_key(CarryStyle::Front), "front");
        assert_eq!(OFFSET_CHARACTER_CARRIERS_DATA, 0xB38);
        assert_eq!(OFFSET_CHARACTER_CARRIER_ATTACHMENT, 0xBB0);
        assert_eq!(OFFSET_REPOSITORY_ATTACHMENT_TEMPLATES, 0x70);
        assert_eq!(OFFSET_CARRY_DATA_HANDLE, 0x10);
        assert_eq!(OFFSET_CARRY_DATA_OFFSET_ON_PUTDOWN, 0x20);
        assert_eq!(OFFSET_RAGDOLL_CONTROLLER_RB_HIP, 0xC0);
        assert_eq!(OFFSET_RAGDOLL_CONTROLLER_RB_ABDOMEN_UPPER, 0xD0);
        assert_eq!(RVA_ATTACHMENT_CTOR, 0x6EAEB0);
        assert_eq!(RVA_ITEM_ADD_SINGLE_ATTACHMENT, 0x7DC840);
        assert_eq!(RVA_ITEM_REMOVE_SINGLE_ATTACHMENT, 0x7EFFC0);
        assert_eq!(RVA_RIGIDBODY_ADD_FORCE_MODE, 0x2B9D7F0);
        assert_eq!(RVA_RIGIDBODY_GET_POSITION, 0x2B9E480);
        assert_eq!(RVA_RIGIDBODY_GET_VELOCITY, 0x2B9E600);
    }

    #[test]
    fn carry_spring_damper_pulls_toward_anchor_clamps_extremes_and_rejects_nan() {
        let params = CarrySpringParams {
            stiffness: CARRY_SPRING_STIFFNESS,
            damping: CARRY_SPRING_DAMPING,
            gravity_comp: CARRY_GRAVITY_COMP_MPS2,
            max_accel: CARRY_MAX_ACCEL_MPS2,
        };
        // Pulls upward/forward toward anchor with gravity feedforward.
        let dv = compute_clamped_carry_dv(
            NetVec3::new(0.0, 1.0, 0.0),
            NetVec3::ZERO,
            NetVec3::new(0.0, 1.2, 0.3),
            params,
            0.016,
        );
        assert!(dv.y > 0.5 && dv.z > 0.5);

        // Huge displacement clamps cleanly to CARRY_MAX_ACCEL_MPS2 * dt and <= CARRY_MAX_DV_PER_FRAME.
        let huge = compute_clamped_carry_dv(
            NetVec3::ZERO,
            NetVec3::ZERO,
            NetVec3::new(50.0, 50.0, 50.0),
            params,
            0.05,
        );
        let mag = (huge.x * huge.x + huge.y * huge.y + huge.z * huge.z).sqrt();
        assert!(mag <= CARRY_MAX_DV_PER_FRAME + 1e-4);

        // Non-finite inputs safely produce zero delta velocity.
        assert_eq!(
            compute_clamped_carry_dv(
                NetVec3::new(f32::NAN, 0.0, 0.0),
                NetVec3::ZERO,
                NetVec3::ZERO,
                params,
                0.016,
            ),
            NetVec3::ZERO
        );

        // Shoulder vs Front target offsets separate hip and chest cleanly.
        let anchor = NetVec3::new(1.0, 1.4, 2.0);
        let (sh_hip, sh_chest) =
            compute_carry_body_targets(anchor, NetQuat::IDENTITY, CarryStyle::Shoulder);
        assert!(approx(sh_hip.x, anchor.x, 1e-4));
        assert!(sh_chest.z < sh_hip.z);

        let (fr_hip, fr_chest) =
            compute_carry_body_targets(anchor, NetQuat::IDENTITY, CarryStyle::Front);
        assert!(fr_hip.x < anchor.x && fr_chest.x > anchor.x && fr_chest.y > fr_hip.y);
    }
}
