//! Co-Op Leash runtime (`#454`):
//! - Collar detection (`is_collar_item_name`, `character_has_worn_collar`) sampled into
//!   `character_status::HAS_COLLAR` (`1 << 11`).
//! - Explosion-free 3D catenary `UnityEngine.LineRenderer` chain/rope rendered on both screens
//!   between live animated `BONE_RIGHT_HAND` (or `WorldPoint`) and `BONE_NECK`, with gravity-aware
//!   sag (zero sag in 0G) and clean `Object::Destroy` teardown.
//! - Smooth owner-side taut-leash physics (`tick_local_leashed_physics`): slack inside
//!   `max_length_m`, smooth spring pull + radius clamp while standing (`controlMode == 0`),
//!   clamped `carry_math` rigidbody pull while ragdolled / 0G (`controlMode != 0`), auto-snap
//!   at `> 15.0m`, and camera-safe `trigger_local_leash_yank`.

use crate::avatar::carry::{
    METHOD_RB_ADD_FORCE_MODE, METHOD_RB_GET_POSITION, METHOD_RB_GET_VELOCITY,
    OFFSET_RAGDOLL_CONTROLLER_RB_ABDOMEN_UPPER, OFFSET_RAGDOLL_CONTROLLER_RB_HIP,
};
use crate::avatar::carry_math::{
    compute_clamped_carry_dv, CarrySpringParams, CARRY_MAX_ACCEL_MPS2,
};
use crate::avatar::devices::RVA_ITEM_GET_CONTENTS;
use crate::avatar::hair::clone_unity_object;
use crate::avatar::leash_walk::{
    clear_local_leash_move_pull, compute_standing_leash_pull_vector, set_local_leash_move_pull,
};
use crate::avatar::peer_actions::{
    apply_peer_push, configure_cloned_operation_template, OFFSET_OPERABLE_CACHED_COMMANDS,
    OFFSET_OPERABLE_OPERATIONS, OFFSET_OPERABLE_OPERATIONS_ORIG, OFFSET_OP_TMPL_COMMAND,
    TYPE_OPERATION_TEMPLATE,
};
use crate::avatar::puppet::read_character_ragdoll;
use crate::avatar::ragdoll_pose::{
    BONE_CHEST, BONE_NECK, BONE_RIGHT_HAND, RVA_ANIMATOR_GET_BONE_TRANSFORM,
};
use crate::avatar::skin::strip_clone_suffix;
use crate::avatar::{is_protected_avatar_ptr, RemoteAvatarRegistry};
use crate::game_sync::hooks_anim::{
    OFFSET_CHARACTER_OP_LEFT_HAND, OFFSET_CHARACTER_OP_RIGHT_HAND,
    RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
};
use crate::game_sync::{METHOD_OBJECT_DESTROY, METHOD_OBJECT_DONT_DESTROY_ON_LOAD};
use crate::protocol::{LeashAnchor, LeashEntry, NetVec3};
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use core::mem::size_of;
use fots_modloader_il2cpp::{
    Il2CppApi, Il2CppArrayHeader, Il2CppObject, Il2CppString as RawIl2CppString, Vector3,
};
use fots_modloader_sdk::generated::{offsets, types, TypeMeta};
use fots_modloader_sdk::il2cpp::{
    invoke_dynamic_instance, read_field, read_il2cpp_string, read_string_field, resolve_class,
    unbox_value, write_ref_field, CachedRvaMethod, GcHandle, Il2CppArray, Il2CppList,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    create_il2cpp_string, is_unity_object_alive, read_unity_object_name, Component, Resources,
    Transform,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

/// Lowercase ActionWheel command identifiers for Wave 3 Co-Op Leash ops (`#454`, `#459`).
pub const MP_CMD_LEASH: &str = "mp_leash";
pub const MP_CMD_UNLEASH: &str = "mp_unleash";
pub const MP_CMD_YANK_LEASH: &str = "mp_yank_leash";
pub const MP_CMD_TIE_LEASH_HERE: &str = "mp_tie_leash_here";
pub const MP_CMD_TAKE_LEASH: &str = "mp_take_leash";

pub const LABEL_MP_LEASH: &str = "Leash";
pub const LABEL_MP_UNLEASH: &str = "Unleash";
pub const LABEL_MP_YANK_LEASH: &str = "Yank Leash";
pub const LABEL_MP_TIE_LEASH_HERE: &str = "Tie Here";
pub const LABEL_MP_TIE_LEASH_HERE_WORLD: &str = "Tie Leash Here";
pub const LABEL_MP_TAKE_LEASH: &str = "Take Leash";

pub const PRIORITY_MP_UNLEASH: i32 = 19;
pub const PRIORITY_MP_TAKE_LEASH: i32 = 15;
pub const PRIORITY_MP_TIE_LEASH_HERE: i32 = 14;
pub const PRIORITY_MP_LEASH: i32 = 13;
pub const PRIORITY_MP_YANK_LEASH: i32 = 12;

/// Number of vertices rendered along each catenary leash curve.
pub const LEASH_SEGMENT_POINTS: usize = 14;
/// Distance (meters) above which a leash automatically snaps (e.g. teleport / far desync).
pub const LEASH_SNAP_DISTANCE_M: f32 = 15.0;
/// Hard clamp margin beyond `max_length_m` for standing leashed movement.
pub const LEASH_HARD_CLAMP_SLACK_M: f32 = 0.35;
const LEASH_STANDING_PULL_GAIN: f32 = 9.0;
const LEASH_STANDING_MAX_SPEED_MPS: f32 = 6.5;
const LEASH_RAGDOLL_STIFFNESS: f32 = 135.0;
const LEASH_RAGDOLL_DAMPING: f32 = 18.0;
const LEASH_YANK_IMPULSE: f32 = 95.0;
const LEASH_WIDTH_M: f32 = 0.016;
const FORCE_MODE_VELOCITY_CHANGE: i32 = 2;

/// Verified `UnityEngine` `LineRenderer` / `Renderer` / `Shader` / `Material` metadata & RVAs (`dump.cs`).
pub const TYPE_UNITY_LINE_RENDERER: TypeMeta = TypeMeta {
    assembly: "UnityEngine.CoreModule.dll",
    namespace: "UnityEngine",
    name: "LineRenderer",
    typedef_index: 9829,
};
pub const TYPE_UNITY_RENDERER: TypeMeta = TypeMeta {
    assembly: "UnityEngine.CoreModule.dll",
    namespace: "UnityEngine",
    name: "Renderer",
    typedef_index: 9831,
};
pub const TYPE_UNITY_SHADER: TypeMeta = TypeMeta {
    assembly: "UnityEngine.CoreModule.dll",
    namespace: "UnityEngine",
    name: "Shader",
    typedef_index: 9833,
};
pub const TYPE_UNITY_MATERIAL_LEASH: TypeMeta = TypeMeta {
    assembly: "UnityEngine.CoreModule.dll",
    namespace: "UnityEngine",
    name: "Material",
    typedef_index: 9834,
};

pub const RVA_GAME_OBJECT_CTOR_STRING: usize = 0x2B219C0;
pub const RVA_GAME_OBJECT_ADD_COMPONENT_TYPE: usize = 0x2B20FF0;
pub const RVA_LINE_RENDERER_SET_POS_COUNT: usize = 0x2AF35F0;
pub const RVA_LINE_RENDERER_SET_POSITION: usize = 0x2AF3350;
pub const RVA_LINE_RENDERER_SET_START_WIDTH: usize = 0x2AF36D0;
pub const RVA_LINE_RENDERER_SET_END_WIDTH: usize = 0x2AF3510;
pub const RVA_LINE_RENDERER_SET_NUM_CAP_VERTICES: usize = 0x2AF35B0;
pub const RVA_LINE_RENDERER_SET_USE_WORLD_SPACE: usize = 0x2AF3720;
pub const RVA_LINE_RENDERER_SET_START_COLOR: usize = 0x2AF3680;
pub const RVA_LINE_RENDERER_SET_END_COLOR: usize = 0x2AF34C0;
pub const RVA_RENDERER_SET_SHARED_MATERIAL: usize = 0x2B03F30;
pub const RVA_RENDERER_SET_SHADOW_CASTING_MODE: usize = 0x2B04A30;
pub const RVA_RENDERER_SET_RECEIVE_SHADOWS: usize = 0x2B049A0;
pub const RVA_SHADER_FIND: usize = 0x2B053D0;
pub const RVA_MATERIAL_CTOR_SHADER: usize = 0x2AF6D90;
pub const RVA_MATERIAL_SET_COLOR: usize = 0x2AF7410;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct UnityColor {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

const STEEL_CHAIN_COLOR: UnityColor = UnityColor {
    r: 0.72,
    g: 0.76,
    b: 0.82,
    a: 1.0,
};

static METHOD_ITEM_GET_CONTENTS_LEASH: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"GetContents\0",
    1,
    RVA_ITEM_GET_CONTENTS,
    "Proto.Item::GetContents(bool)",
);
static METHOD_CHAR_GET_ITEMS_ON_OPERATOR_LEASH: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetItemsOnOperator\0",
    1,
    RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
    "Proto.Character::GetItemsOnOperator(Operator)",
);
static METHOD_ANIMATOR_GET_BONE_LEASH: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetBoneTransform\0",
    1,
    RVA_ANIMATOR_GET_BONE_TRANSFORM,
    "UnityEngine.Animator::GetBoneTransform",
);
static METHOD_GO_CTOR_STRING: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::GAME_OBJECT,
    b".ctor\0",
    1,
    RVA_GAME_OBJECT_CTOR_STRING,
    "UnityEngine.GameObject::.ctor(string)",
);
static METHOD_GO_ADD_COMPONENT_TYPE: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::GAME_OBJECT,
    b"AddComponent\0",
    1,
    RVA_GAME_OBJECT_ADD_COMPONENT_TYPE,
    "UnityEngine.GameObject::AddComponent(Type)",
);
static METHOD_LR_SET_POS_COUNT: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_LINE_RENDERER,
    b"set_positionCount\0",
    1,
    RVA_LINE_RENDERER_SET_POS_COUNT,
    "UnityEngine.LineRenderer::set_positionCount",
);
static METHOD_LR_SET_POSITION: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_LINE_RENDERER,
    b"SetPosition\0",
    2,
    RVA_LINE_RENDERER_SET_POSITION,
    "UnityEngine.LineRenderer::SetPosition",
);
static METHOD_LR_SET_START_WIDTH: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_LINE_RENDERER,
    b"set_startWidth\0",
    1,
    RVA_LINE_RENDERER_SET_START_WIDTH,
    "UnityEngine.LineRenderer::set_startWidth",
);
static METHOD_LR_SET_END_WIDTH: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_LINE_RENDERER,
    b"set_endWidth\0",
    1,
    RVA_LINE_RENDERER_SET_END_WIDTH,
    "UnityEngine.LineRenderer::set_endWidth",
);
static METHOD_LR_SET_NUM_CAP_VERTICES: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_LINE_RENDERER,
    b"set_numCapVertices\0",
    1,
    RVA_LINE_RENDERER_SET_NUM_CAP_VERTICES,
    "UnityEngine.LineRenderer::set_numCapVertices",
);
static METHOD_LR_SET_USE_WORLD_SPACE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_LINE_RENDERER,
    b"set_useWorldSpace\0",
    1,
    RVA_LINE_RENDERER_SET_USE_WORLD_SPACE,
    "UnityEngine.LineRenderer::set_useWorldSpace",
);
static METHOD_LR_SET_START_COLOR: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_LINE_RENDERER,
    b"set_startColor\0",
    1,
    RVA_LINE_RENDERER_SET_START_COLOR,
    "UnityEngine.LineRenderer::set_startColor",
);
static METHOD_LR_SET_END_COLOR: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_LINE_RENDERER,
    b"set_endColor\0",
    1,
    RVA_LINE_RENDERER_SET_END_COLOR,
    "UnityEngine.LineRenderer::set_endColor",
);
static METHOD_RENDERER_SET_SHARED_MATERIAL: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RENDERER,
    b"set_sharedMaterial\0",
    1,
    RVA_RENDERER_SET_SHARED_MATERIAL,
    "UnityEngine.Renderer::set_sharedMaterial",
);
static METHOD_RENDERER_SET_SHADOW_CASTING: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RENDERER,
    b"set_shadowCastingMode\0",
    1,
    RVA_RENDERER_SET_SHADOW_CASTING_MODE,
    "UnityEngine.Renderer::set_shadowCastingMode",
);
static METHOD_RENDERER_SET_RECEIVE_SHADOWS: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RENDERER,
    b"set_receiveShadows\0",
    1,
    RVA_RENDERER_SET_RECEIVE_SHADOWS,
    "UnityEngine.Renderer::set_receiveShadows",
);
static METHOD_SHADER_FIND: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_SHADER,
    b"Find\0",
    1,
    RVA_SHADER_FIND,
    "UnityEngine.Shader::Find",
);
static METHOD_MATERIAL_CTOR_SHADER: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_MATERIAL_LEASH,
    b".ctor\0",
    1,
    RVA_MATERIAL_CTOR_SHADER,
    "UnityEngine.Material::.ctor(Shader)",
);
static METHOD_MATERIAL_SET_COLOR: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_MATERIAL_LEASH,
    b"set_color\0",
    1,
    RVA_MATERIAL_SET_COLOR,
    "UnityEngine.Material::set_color",
);

/// Result of ticking taut-leash physics on the leashed player's `localChar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeashTickResult {
    /// Within `max_length_m` — completely slack.
    Slack,
    /// Beyond `max_length_m` — smoothly pulling toward the anchor.
    Pulled,
    /// Exceeded `15.0m` snap threshold — controller should auto-unleash.
    Snapped,
}

/// Returns `true` if `name` identifies a worn collar item (`chaincollar`, `elegancecollar`,
/// `posturecollar`, `shockcollar`, etc., case-insensitive after stripping `(Clone)`).
pub fn is_collar_item_name(name: &str) -> bool {
    let clean = strip_clone_suffix(name).trim().to_ascii_lowercase();
    !clean.is_empty() && clean.contains("collar")
}

/// Returns `true` if `character` is currently wearing a collar item (excluding items merely held
/// in hand) by inspecting `Proto.Item::GetContents(true)` (`0x7E5740`) (`#454`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn character_has_worn_collar(character: *mut Il2CppObject) -> bool {
    if !is_unity_object_alive(character) {
        return false;
    }
    let mut held_items: HashSet<usize> = HashSet::new();
    for op_offset in [
        OFFSET_CHARACTER_OP_RIGHT_HAND,
        OFFSET_CHARACTER_OP_LEFT_HAND,
    ] {
        let op_ptr: *mut Il2CppObject = read_field(character, op_offset);
        if !is_unity_object_alive(op_ptr) {
            continue;
        }
        let mut params: [*mut c_void; 1] = [op_ptr as *mut c_void];
        if let Ok(list_ptr) =
            METHOD_CHAR_GET_ITEMS_ON_OPERATOR_LEASH.invoke_instance(character, &mut params)
        {
            if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) {
                for &it in list.as_slice() {
                    if !it.is_null() {
                        held_items.insert(it as usize);
                    }
                }
            }
        }
    }

    let mut recursive: u8 = 1;
    let Ok(list_ptr) = METHOD_ITEM_GET_CONTENTS_LEASH.call1(character, &mut recursive) else {
        return false;
    };
    let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) else {
        return false;
    };
    for &item in list.as_slice() {
        if !is_unity_object_alive(item)
            || held_items.contains(&(item as usize))
            || read_field::<u8>(item, offsets::proto::actor::instance::MARKED_FOR_DESTROY) != 0
        {
            continue;
        }
        let displayed: u8 = read_field(item, offsets::proto::item::instance::DISPLAYED_ON_SCREEN);
        if displayed == 0 {
            continue;
        }
        let prefab = read_string_field(item, offsets::proto::persistent::instance::PREFAB_NAME)
            .unwrap_or_default();
        let obj_name = read_unity_object_name(item).unwrap_or_default();
        if is_collar_item_name(&prefab) || is_collar_item_name(&obj_name) {
            return true;
        }
    }
    false
}

/// Compute `LEASH_SEGMENT_POINTS` (14) world-space catenary curve vertices sagging along `gravity`
/// proportional to `sqrt(max(0, max_length_m^2 - dist^2)) * 0.42` (zero sag in 0G, `#454`).
pub fn compute_leash_catenary_points(
    start: NetVec3,
    end: NetVec3,
    max_length_m: f32,
    gravity: NetVec3,
) -> [NetVec3; LEASH_SEGMENT_POINTS] {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let dz = end.z - start.z;
    let dist_sq = dx * dx + dy * dy + dz * dz;
    let len = max_length_m.max(0.2);

    let g_mag = (gravity.x * gravity.x + gravity.y * gravity.y + gravity.z * gravity.z).sqrt();
    let (gx, gy, gz, sag) = if g_mag > 0.05 && g_mag.is_finite() {
        let g_scale = (g_mag / 5.04).clamp(0.0, 1.0);
        let slack_sq = (len * len - dist_sq).max(0.0);
        let raw_sag = slack_sq.sqrt() * 0.42 * g_scale;
        (
            gravity.x / g_mag,
            gravity.y / g_mag,
            gravity.z / g_mag,
            raw_sag.min(1.6),
        )
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };

    let mut pts = [NetVec3::ZERO; LEASH_SEGMENT_POINTS];
    let denom = (LEASH_SEGMENT_POINTS - 1) as f32;
    for (i, slot) in pts.iter_mut().enumerate() {
        let t = i as f32 / denom;
        let arch = 4.0 * t * (1.0 - t) * sag;
        *slot = NetVec3::new(
            start.x + dx * t + gx * arch,
            start.y + dy * t + gy * arch,
            start.z + dz * t + gz * arch,
        );
    }
    pts
}

/// Pure standing taut-leash pull & radius clamp calculation (`#454`):
/// - `dist_3d > 15.0m` -> `LeashTickResult::Snapped`.
/// - Within `max_length_m` -> `LeashTickResult::Slack`.
/// - Beyond `max_length_m` -> pulls smoothly toward `anchor_pos` (horizontal in gravity to preserve
///   floor height, full 3D in 0G) and hard-clamps to `max_length_m + 0.35m`.
pub fn compute_standing_leash_step(
    cur_pos: NetVec3,
    anchor_pos: NetVec3,
    max_length_m: f32,
    gravity: NetVec3,
    dt_secs: f32,
) -> (LeashTickResult, Option<NetVec3>) {
    let finite = cur_pos.x.is_finite()
        && cur_pos.y.is_finite()
        && cur_pos.z.is_finite()
        && anchor_pos.x.is_finite()
        && anchor_pos.y.is_finite()
        && anchor_pos.z.is_finite()
        && max_length_m.is_finite()
        && dt_secs.is_finite();
    if !finite {
        return (LeashTickResult::Slack, None);
    }

    let dx = anchor_pos.x - cur_pos.x;
    let dy = anchor_pos.y - cur_pos.y;
    let dz = anchor_pos.z - cur_pos.z;
    let dist_3d = (dx * dx + dy * dy + dz * dz).sqrt();
    if dist_3d > LEASH_SNAP_DISTANCE_M {
        return (LeashTickResult::Snapped, None);
    }

    let max_len = max_length_m.clamp(0.4, 10.0);
    let g_mag = (gravity.x * gravity.x + gravity.y * gravity.y + gravity.z * gravity.z).sqrt();
    let zero_g = !g_mag.is_finite() || g_mag <= 0.05;

    let (px, py, pz, eff_dist) = if zero_g {
        (dx, dy, dz, dist_3d)
    } else {
        let h_dist = (dx * dx + dz * dz).sqrt();
        (dx, 0.0, dz, h_dist)
    };

    if eff_dist <= max_len || eff_dist < 1e-4 {
        return (LeashTickResult::Slack, None);
    }

    let dt = dt_secs.clamp(0.004, 0.05);
    let excess = eff_dist - max_len;
    let mut step = (excess * LEASH_STANDING_PULL_GAIN * dt).min(LEASH_STANDING_MAX_SPEED_MPS * dt);
    let hard_excess = eff_dist - (max_len + LEASH_HARD_CLAMP_SLACK_M);
    if hard_excess > step {
        step = hard_excess;
    }
    let step = step.min(excess);
    let inv = 1.0 / eff_dist;
    let next = NetVec3::new(
        cur_pos.x + px * inv * step,
        cur_pos.y + py * inv * step,
        cur_pos.z + pz * inv * step,
    );
    (LeashTickResult::Pulled, Some(next))
}

unsafe fn resolve_character_bone_world_pos(
    character: *mut Il2CppObject,
    primary_bone: i32,
    fallback_y_offset: f32,
) -> Option<NetVec3> {
    if !is_unity_object_alive(character) {
        return None;
    }
    let anim: *mut Il2CppObject =
        read_field(character, offsets::proto::character::instance::ANIMATOR);
    if is_unity_object_alive(anim) {
        for mut bone_id in [primary_bone, BONE_CHEST] {
            if let Ok(tf) = METHOD_ANIMATOR_GET_BONE_LEASH.call1(anim, &mut bone_id) {
                if is_unity_object_alive(tf) {
                    if let Some(pos) = Transform::position(tf).map(NetVec3::from) {
                        if pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite() {
                            return Some(pos);
                        }
                    }
                }
            }
        }
    }
    let root_tf = Component::transform(character)?;
    let root = Transform::position(root_tf).map(NetVec3::from)?;
    Some(NetVec3::new(root.x, root.y + fallback_y_offset, root.z))
}

unsafe fn resolve_peer_character(
    peer_id: u32,
    local_peer_id: u32,
    local_char: *mut Il2CppObject,
    avatars: &RemoteAvatarRegistry,
) -> Option<*mut Il2CppObject> {
    if peer_id == 0 {
        return None;
    }
    if peer_id == local_peer_id {
        is_unity_object_alive(local_char).then_some(local_char)
    } else {
        avatars
            .bound_raw_ptr(peer_id)
            .filter(|&p| is_unity_object_alive(p))
    }
}

/// Resolve the live world-space anchor point for a [`LeashAnchor`] (`BONE_RIGHT_HAND` on a peer
/// holder, or the exact pinned world coordinate for `WorldPoint`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn resolve_leash_anchor_world_pos(
    anchor: LeashAnchor,
    local_peer_id: u32,
    local_char: *mut Il2CppObject,
    avatars: &RemoteAvatarRegistry,
) -> Option<NetVec3> {
    match anchor {
        LeashAnchor::WorldPoint(pos) => {
            (pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite()).then_some(pos)
        }
        LeashAnchor::Peer(holder_id) => {
            let ch = resolve_peer_character(holder_id, local_peer_id, local_char, avatars)?;
            resolve_character_bone_world_pos(ch, BONE_RIGHT_HAND, 1.0)
        }
    }
}

struct VisualLeashObj {
    go: GcHandle<Il2CppObject>,
    lr: GcHandle<Il2CppObject>,
}

// Safety: Unity handles are only touched on the Unity main thread.
unsafe impl Send for VisualLeashObj {}

struct SharedLeashMaterial(GcHandle<Il2CppObject>);
unsafe impl Send for SharedLeashMaterial {}

static VISUAL_LEASHES: OnceLock<Mutex<HashMap<u32, VisualLeashObj>>> = OnceLock::new();
static LEASH_MATERIAL: Mutex<Option<SharedLeashMaterial>> = Mutex::new(None);

fn visual_leashes() -> &'static Mutex<HashMap<u32, VisualLeashObj>> {
    VISUAL_LEASHES.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn get_or_create_leash_material() -> Option<*mut Il2CppObject> {
    {
        let guard = LEASH_MATERIAL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = guard.as_ref() {
            let ptr = m.0.target();
            if is_unity_object_alive(ptr) {
                return Some(ptr);
            }
        }
    }

    let api = Il2CppApi::get()?;
    let mut shader: *mut Il2CppObject = core::ptr::null_mut();
    for candidate in [
        "HDRP/Unlit",
        "Sprites/Default",
        "Unlit/Color",
        "Hidden/Internal-Colored",
    ] {
        if let Ok(name_il) = create_il2cpp_string(candidate) {
            if let Ok(found) = METHOD_SHADER_FIND.invoke_static(&mut il2cpp_args![name_il]) {
                if is_unity_object_alive(found) {
                    shader = found;
                    break;
                }
            }
        }
    }
    if !is_unity_object_alive(shader) {
        return None;
    }

    let mat_cls = resolve_class(TYPE_UNITY_MATERIAL_LEASH).ok()?;
    let mat = (api.il2cpp_object_new)(mat_cls);
    if mat.is_null() {
        return None;
    }
    if METHOD_MATERIAL_CTOR_SHADER
        .invoke_managed_instance(mat, &mut il2cpp_args![shader])
        .is_err()
        || !is_unity_object_alive(mat)
    {
        return None;
    }
    let mut col = STEEL_CHAIN_COLOR;
    let mut col_arg: [*mut c_void; 1] = [&mut col as *mut UnityColor as *mut c_void];
    let _ = METHOD_MATERIAL_SET_COLOR.invoke_instance(mat, &mut col_arg);

    if let Ok(handle) = GcHandle::new(mat, false) {
        let mut guard = LEASH_MATERIAL.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(SharedLeashMaterial(handle));
    }
    Some(mat)
}

unsafe fn spawn_visual_leash_obj() -> Option<VisualLeashObj> {
    let api = Il2CppApi::get()?;
    let go_cls = resolve_class(types::unity_engine::GAME_OBJECT).ok()?;
    let lr_cls = resolve_class(TYPE_UNITY_LINE_RENDERER).ok()?;
    let lr_type = (api.il2cpp_class_get_type)(lr_cls);
    if lr_type.is_null() {
        return None;
    }
    let lr_type_obj = (api.il2cpp_type_get_object)(lr_type);
    if lr_type_obj.is_null() {
        return None;
    }

    let go = (api.il2cpp_object_new)(go_cls);
    if go.is_null() {
        return None;
    }
    let name_il = create_il2cpp_string("MpVisualLeash").ok()?;
    if METHOD_GO_CTOR_STRING
        .invoke_managed_instance(go, &mut il2cpp_args![name_il])
        .is_err()
        || !is_unity_object_alive(go)
    {
        return None;
    }
    let _ = METHOD_OBJECT_DONT_DESTROY_ON_LOAD.invoke_static(&mut il2cpp_args![go]);

    let lr = METHOD_GO_ADD_COMPONENT_TYPE
        .invoke_instance(go, &mut il2cpp_args![lr_type_obj])
        .ok()
        .filter(|&p| is_unity_object_alive(p))?;

    let mut world_space: u8 = 1;
    let mut width: f32 = LEASH_WIDTH_M;
    let mut cap_verts: i32 = 4;
    let mut pos_count: i32 = LEASH_SEGMENT_POINTS as i32;
    let mut col = STEEL_CHAIN_COLOR;
    let mut shadow_off: i32 = 0;
    let mut recv_shadows: u8 = 0;

    let _ = METHOD_LR_SET_USE_WORLD_SPACE.call1(lr, &mut world_space);
    let _ = METHOD_LR_SET_START_WIDTH.call1(lr, &mut width);
    let _ = METHOD_LR_SET_END_WIDTH.call1(lr, &mut width);
    let _ = METHOD_LR_SET_NUM_CAP_VERTICES.call1(lr, &mut cap_verts);
    let _ = METHOD_LR_SET_POS_COUNT.call1(lr, &mut pos_count);
    let mut col_arg: [*mut c_void; 1] = [&mut col as *mut UnityColor as *mut c_void];
    let _ = METHOD_LR_SET_START_COLOR.invoke_instance(lr, &mut col_arg);
    let _ = METHOD_LR_SET_END_COLOR.invoke_instance(lr, &mut col_arg);
    let _ = METHOD_RENDERER_SET_SHADOW_CASTING.call1(lr, &mut shadow_off);
    let _ = METHOD_RENDERER_SET_RECEIVE_SHADOWS.call1(lr, &mut recv_shadows);
    if let Some(mat) = get_or_create_leash_material() {
        let _ = METHOD_RENDERER_SET_SHARED_MATERIAL.invoke_instance(lr, &mut il2cpp_args![mat]);
    }

    let go_handle = GcHandle::new(go, false).ok()?;
    let lr_handle = GcHandle::new(lr, false).ok()?;
    Some(VisualLeashObj {
        go: go_handle,
        lr: lr_handle,
    })
}

unsafe fn destroy_visual_leash_obj(obj: VisualLeashObj) {
    let go = obj.go.target();
    if is_unity_object_alive(go) {
        let _ = METHOD_OBJECT_DESTROY.invoke_static(&mut il2cpp_args![go]);
    }
    drop(obj.lr);
    drop(obj.go);
}

/// Destroy all active visual leash `GameObject`s and clear world tie-leash operable tags
/// (call on disconnect or full world reload).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn clear_all_visual_leashes() {
    clear_world_tie_leash_cache();
    clear_local_leash_move_pull();
    let removed: Vec<VisualLeashObj> = {
        let mut map = visual_leashes().lock().unwrap_or_else(|e| e.into_inner());
        map.drain().map(|(_, v)| v).collect()
    };
    if Il2CppApi::get().is_some() {
        for obj in removed {
            destroy_visual_leash_obj(obj);
        }
    }
}

/// Create, update, and clean up 3D catenary `LineRenderer` chains for all active [`LeashEntry`]s
/// once per Unity main-thread frame (`#454`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn sync_visual_leashes(
    leashes: &[LeashEntry],
    local_peer_id: u32,
    local_char: *mut Il2CppObject,
    avatars: &RemoteAvatarRegistry,
    gravity: NetVec3,
) {
    let active_ids: HashSet<u32> = leashes.iter().map(|l| l.leashed_peer_id).collect();
    let stale: Vec<VisualLeashObj> = {
        let mut map = visual_leashes().lock().unwrap_or_else(|e| e.into_inner());
        let stale_keys: Vec<u32> = map
            .keys()
            .copied()
            .filter(|id| !active_ids.contains(id))
            .collect();
        stale_keys
            .into_iter()
            .filter_map(|id| map.remove(&id))
            .collect()
    };
    for obj in stale {
        destroy_visual_leash_obj(obj);
    }

    for entry in leashes {
        let Some(anchor_pos) =
            resolve_leash_anchor_world_pos(entry.anchor, local_peer_id, local_char, avatars)
        else {
            continue;
        };
        let Some(leashed_ch) =
            resolve_peer_character(entry.leashed_peer_id, local_peer_id, local_char, avatars)
        else {
            continue;
        };
        let Some(neck_pos) = resolve_character_bone_world_pos(leashed_ch, BONE_NECK, 1.35) else {
            continue;
        };

        let lr_ptr = {
            let mut map = visual_leashes().lock().unwrap_or_else(|e| e.into_inner());
            let needs_spawn = map
                .get(&entry.leashed_peer_id)
                .is_none_or(|v| !is_unity_object_alive(v.lr.target()));
            if needs_spawn {
                if let Some(old) = map.remove(&entry.leashed_peer_id) {
                    destroy_visual_leash_obj(old);
                }
                let Some(fresh) = spawn_visual_leash_obj() else {
                    continue;
                };
                map.insert(entry.leashed_peer_id, fresh);
            }
            map.get(&entry.leashed_peer_id)
                .map(|v| v.lr.target())
                .unwrap_or(core::ptr::null_mut())
        };
        if !is_unity_object_alive(lr_ptr) {
            continue;
        }

        let pts = compute_leash_catenary_points(anchor_pos, neck_pos, entry.max_length_m, gravity);
        for (i, &p) in pts.iter().enumerate() {
            let mut idx = i as i32;
            let mut pos_v: Vector3 = p.into();
            let _ = METHOD_LR_SET_POSITION.call2(lr_ptr, &mut idx, &mut pos_v);
        }
    }
}

/// Tick taut-leash physics on the leashed player's own `local_char` once per frame (`#454`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn tick_local_leashed_physics(
    local_char: *mut Il2CppObject,
    anchor_pos: NetVec3,
    max_length_m: f32,
    gravity: NetVec3,
    dt_secs: f32,
) -> LeashTickResult {
    if !is_unity_object_alive(local_char) {
        clear_local_leash_move_pull();
        return LeashTickResult::Slack;
    }

    let control_mode: i32 = read_field(
        local_char,
        offsets::proto::character::instance::CONTROL_MODE,
    );
    if control_mode == 0 {
        let Some(tf) = Component::transform(local_char) else {
            clear_local_leash_move_pull();
            return LeashTickResult::Slack;
        };
        let Some(cur_pos) = Transform::position(tf).map(NetVec3::from) else {
            clear_local_leash_move_pull();
            return LeashTickResult::Slack;
        };
        let (res, pull_vec, emergency_clamp) =
            compute_standing_leash_pull_vector(cur_pos, anchor_pos, max_length_m, gravity, dt_secs);
        if let Some((dir, strength)) = pull_vec {
            set_local_leash_move_pull(dir, strength);
        } else {
            clear_local_leash_move_pull();
        }
        if let Some(clamped_pos) = emergency_clamp {
            let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
            let _ = Transform::set_position(tf, clamped_pos.into());
        }
        return res;
    }

    clear_local_leash_move_pull();

    // Ragdoll / 0G mode: reuse clamped `carry_math` spring-damper on chest (fallback hip) RB.
    let rc = read_character_ragdoll(local_char);
    if rc.is_null() {
        return LeashTickResult::Slack;
    }
    let rb_chest: *mut Il2CppObject = read_field(rc, OFFSET_RAGDOLL_CONTROLLER_RB_ABDOMEN_UPPER);
    let rb_hip: *mut Il2CppObject = read_field(rc, OFFSET_RAGDOLL_CONTROLLER_RB_HIP);
    let target_rb = if is_unity_object_alive(rb_chest) {
        rb_chest
    } else if is_unity_object_alive(rb_hip) {
        rb_hip
    } else {
        return LeashTickResult::Slack;
    };

    let Some(rb_pos) = METHOD_RB_GET_POSITION
        .call0(target_rb)
        .ok()
        .and_then(|b| unbox_value::<Vector3>(b))
        .map(NetVec3::from)
    else {
        return LeashTickResult::Slack;
    };
    let dx = rb_pos.x - anchor_pos.x;
    let dy = rb_pos.y - anchor_pos.y;
    let dz = rb_pos.z - anchor_pos.z;
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    if !dist.is_finite() {
        return LeashTickResult::Slack;
    }
    if dist > LEASH_SNAP_DISTANCE_M {
        return LeashTickResult::Snapped;
    }
    let max_len = max_length_m.clamp(0.4, 10.0);
    if dist <= max_len || dist < 1e-4 {
        return LeashTickResult::Slack;
    }

    let inv = max_len / dist;
    let sphere_target = NetVec3::new(
        anchor_pos.x + dx * inv,
        anchor_pos.y + dy * inv,
        anchor_pos.z + dz * inv,
    );
    let vel = METHOD_RB_GET_VELOCITY
        .call0(target_rb)
        .ok()
        .and_then(|b| unbox_value::<Vector3>(b))
        .map(NetVec3::from)
        .unwrap_or(NetVec3::ZERO);

    let dv = compute_clamped_carry_dv(
        rb_pos,
        vel,
        sphere_target,
        CarrySpringParams {
            stiffness: LEASH_RAGDOLL_STIFFNESS,
            damping: LEASH_RAGDOLL_DAMPING,
            gravity_comp: 0.0,
            max_accel: CARRY_MAX_ACCEL_MPS2,
        },
        dt_secs,
    );
    if dv.x.abs() > 1e-5 || dv.y.abs() > 1e-5 || dv.z.abs() > 1e-5 {
        let mut dv_v: Vector3 = dv.into();
        let mut mode: i32 = FORCE_MODE_VELOCITY_CHANGE;
        let _ = METHOD_RB_ADD_FORCE_MODE.call2(target_rb, &mut dv_v, &mut mode);
    }
    LeashTickResult::Pulled
}

/// Safely yank/trip `local_char` toward `anchor_pos` using the camera-safe deferred ragdoll shove
/// pipeline (`apply_peer_push`, `#454`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn trigger_local_leash_yank(local_char: *mut Il2CppObject, anchor_pos: NetVec3) -> bool {
    if !is_unity_object_alive(local_char) {
        return false;
    }
    let Some(tf) = Component::transform(local_char) else {
        return false;
    };
    let Some(cur_pos) = Transform::position(tf).map(NetVec3::from) else {
        return false;
    };
    let pull_dir = NetVec3::new(anchor_pos.x - cur_pos.x, 0.15, anchor_pos.z - cur_pos.z);
    apply_peer_push(local_char, pull_dir, LEASH_YANK_IMPULSE)
}

struct SharedWorldTieLeashOp(GcHandle);
unsafe impl Send for SharedWorldTieLeashOp {}

static WORLD_TIE_LEASH_TMPL: Mutex<Option<SharedWorldTieLeashOp>> = Mutex::new(None);
static WORLD_TIE_LEASH_TAGGED: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();

fn world_tie_leash_tagged() -> &'static Mutex<HashSet<usize>> {
    WORLD_TIE_LEASH_TAGGED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Clear the O(1) world-operable tie-leash tag cache (called on disconnect / full scene reload).
pub(crate) fn clear_world_tie_leash_cache() {
    world_tie_leash_tagged()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

unsafe fn get_or_create_world_tie_leash_template(
    prototype_hint: *mut Il2CppObject,
) -> Option<*mut Il2CppObject> {
    {
        let guard = WORLD_TIE_LEASH_TMPL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.as_ref() {
            let ptr = cached.0.target();
            if is_unity_object_alive(ptr) {
                return Some(ptr);
            }
        }
    }

    let mut proto = if is_unity_object_alive(prototype_hint) {
        prototype_hint
    } else {
        core::ptr::null_mut()
    };
    if proto.is_null() {
        if let Ok(all_ops) = Resources::find_objects_of_type_all(TYPE_OPERATION_TEMPLATE) {
            proto = all_ops
                .into_iter()
                .find(|&p| is_unity_object_alive(p))
                .unwrap_or(core::ptr::null_mut());
        }
    }
    if !is_unity_object_alive(proto) {
        return None;
    }

    let tmpl = clone_unity_object(proto).ok()?;
    configure_cloned_operation_template(
        tmpl,
        LABEL_MP_TIE_LEASH_HERE_WORLD,
        MP_CMD_TIE_LEASH_HERE,
        PRIORITY_MP_TIE_LEASH_HERE,
    )
    .ok()?;
    let _ = METHOD_OBJECT_DONT_DESTROY_ON_LOAD.invoke_static(&mut il2cpp_args![tmpl]);
    if let Ok(handle) = GcHandle::new(tmpl, false) {
        let mut guard = WORLD_TIE_LEASH_TMPL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(SharedWorldTieLeashOp(handle));
    }
    Some(tmpl)
}

/// Ensure a non-character world `Proto.Operable` (bed, chair, locker, door, railing, etc.) carries
/// the shared `"Tie Leash Here"` (`mp_tie_leash_here`, priority `14`) ActionWheel operation once,
/// with an O(1) `HashSet<usize>` fast path cleared on reload (`#459`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Operable`.
pub unsafe fn ensure_world_operable_tie_leash_op(operable: *mut Il2CppObject) {
    if !is_unity_object_alive(operable) || is_protected_avatar_ptr(operable) {
        return;
    }
    let key = operable as usize;
    if world_tie_leash_tagged()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key)
    {
        return;
    }

    // Never mutate `Proto.Character` instances (guards `local_char`, `clone_char`, and ship NPCs).
    if let Ok(char_cls) = resolve_class(types::proto::CHARACTER) {
        if (*operable).klass == char_cls {
            return;
        }
    }

    let ops_ptr: *mut Il2CppObject = read_field(operable, OFFSET_OPERABLE_OPERATIONS);
    let existing_arr = Il2CppArray::<*mut Il2CppObject>::from_raw(ops_ptr);
    let existing_slice: &[*mut Il2CppObject] = match &existing_arr {
        Some(a) => a.as_slice(),
        None => &[],
    };

    let mut already_present = false;
    let mut proto_hint: *mut Il2CppObject = core::ptr::null_mut();
    for &op in existing_slice {
        if !is_unity_object_alive(op) {
            continue;
        }
        if proto_hint.is_null() {
            proto_hint = op;
        }
        if read_string_field(op, OFFSET_OP_TMPL_COMMAND)
            .is_some_and(|c| c.eq_ignore_ascii_case(MP_CMD_TIE_LEASH_HERE))
        {
            already_present = true;
            break;
        }
    }

    if !already_present {
        let Some(tmpl) = get_or_create_world_tie_leash_template(proto_hint) else {
            return;
        };
        let Some(api) = Il2CppApi::get() else {
            return;
        };
        let Ok(op_cls) = resolve_class(TYPE_OPERATION_TEMPLATE) else {
            return;
        };
        let new_len = existing_slice.len() + 1;
        let new_arr = (api.il2cpp_array_new)(op_cls, new_len);
        if new_arr.is_null() {
            return;
        }
        let data_base =
            (new_arr as *mut u8).add(size_of::<Il2CppArrayHeader>()) as *mut *mut c_void;
        for (idx, &op) in existing_slice.iter().enumerate() {
            (api.il2cpp_gc_wbarrier_set_field)(new_arr, data_base.add(idx), op as *mut c_void);
        }
        (api.il2cpp_gc_wbarrier_set_field)(
            new_arr,
            data_base.add(existing_slice.len()),
            tmpl as *mut c_void,
        );
        let _ = write_ref_field(operable, OFFSET_OPERABLE_OPERATIONS, new_arr);
        let _ = write_ref_field(operable, OFFSET_OPERABLE_OPERATIONS_ORIG, new_arr);
    }

    let mut cmds_list: *mut Il2CppObject = read_field(operable, OFFSET_OPERABLE_CACHED_COMMANDS);
    if cmds_list.is_null() {
        let _ = invoke_dynamic_instance(
            operable,
            b"CacheCommands\0",
            0,
            &mut [],
            "Operable::CacheCommands",
        );
        cmds_list = read_field(operable, OFFSET_OPERABLE_CACHED_COMMANDS);
    }
    if !cmds_list.is_null() {
        let has_cmd = Il2CppList::<*mut RawIl2CppString>::from_raw(cmds_list).is_some_and(|l| {
            l.as_slice().iter().any(|&raw| {
                read_il2cpp_string(raw)
                    .is_some_and(|s| s.eq_ignore_ascii_case(MP_CMD_TIE_LEASH_HERE))
            })
        });
        if !has_cmd {
            if let Ok(cmd_str) = create_il2cpp_string(MP_CMD_TIE_LEASH_HERE) {
                let _ = invoke_dynamic_instance(
                    cmds_list,
                    b"Add\0",
                    1,
                    &mut il2cpp_args![cmd_str],
                    "List<string>::Add",
                );
            }
        }
    }

    world_tie_leash_tagged()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn leash_collar_detection_catenary_sag_and_standing_pull_math() {
        assert_eq!(MP_CMD_LEASH, "mp_leash");
        assert_eq!(MP_CMD_UNLEASH, "mp_unleash");
        assert_eq!(MP_CMD_YANK_LEASH, "mp_yank_leash");
        assert_eq!(MP_CMD_TIE_LEASH_HERE, "mp_tie_leash_here");
        assert_eq!(MP_CMD_TAKE_LEASH, "mp_take_leash");
        assert_eq!(TYPE_UNITY_LINE_RENDERER.typedef_index, 9829);
        assert_eq!(RVA_LINE_RENDERER_SET_POSITION, 0x2AF3350);
        assert_eq!(RVA_SHADER_FIND, 0x2B053D0);
        assert_eq!(RVA_MATERIAL_CTOR_SHADER, 0x2AF6D90);

        // Collar detection (case-insensitive + Clone suffix).
        assert!(is_collar_item_name("chaincollar"));
        assert!(is_collar_item_name("PostureCollar(Clone)"));
        assert!(is_collar_item_name("elegancecollar"));
        assert!(!is_collar_item_name("armbinder"));
        assert!(!is_collar_item_name(""));

        // Catenary curve: 0G produces zero sag; 1G/Ship gravity sags cleanly downward at midpoint.
        let a = NetVec3::new(0.0, 1.4, 0.0);
        let b = NetVec3::new(1.2, 1.4, 0.0);
        let pts_0g = compute_leash_catenary_points(a, b, 2.0, NetVec3::ZERO);
        assert!((pts_0g[0].x - a.x).abs() < 1e-5);
        assert!((pts_0g[LEASH_SEGMENT_POINTS - 1].x - b.x).abs() < 1e-5);
        assert!((pts_0g[LEASH_SEGMENT_POINTS / 2].y - 1.4).abs() < 1e-5);

        let pts_ship = compute_leash_catenary_points(a, b, 2.0, NetVec3::new(0.0, -5.04, 0.0));
        assert!(pts_ship[LEASH_SEGMENT_POINTS / 2].y < 1.0);
        // Taut leash (dist >= max_len) has zero sag even under gravity.
        let pts_taut = compute_leash_catenary_points(
            NetVec3::new(0.0, 1.4, 0.0),
            NetVec3::new(2.5, 1.4, 0.0),
            2.0,
            NetVec3::new(0.0, -5.04, 0.0),
        );
        assert!((pts_taut[LEASH_SEGMENT_POINTS / 2].y - 1.4).abs() < 1e-5);

        // Standing pull: slack inside max_len, pulls & hard-clamps outside, snaps > 15m.
        let grav = NetVec3::new(0.0, -5.04, 0.0);
        let (r_slack, p_slack) = compute_standing_leash_step(
            NetVec3::new(1.5, 0.0, 0.0),
            NetVec3::new(0.0, 1.0, 0.0),
            2.0,
            grav,
            0.016,
        );
        assert_eq!(r_slack, LeashTickResult::Slack);
        assert!(p_slack.is_none());

        let (r_pull, p_pull) = compute_standing_leash_step(
            NetVec3::new(4.0, 0.5, 0.0),
            NetVec3::new(0.0, 1.5, 0.0),
            2.0,
            grav,
            0.016,
        );
        assert_eq!(r_pull, LeashTickResult::Pulled);
        let next = p_pull.unwrap();
        assert!(next.x <= 2.0 + LEASH_HARD_CLAMP_SLACK_M + 1e-4);
        assert!((next.y - 0.5).abs() < 1e-5); // ground Y preserved under gravity

        let (r_snap, _) = compute_standing_leash_step(
            NetVec3::new(20.0, 0.0, 0.0),
            NetVec3::ZERO,
            2.0,
            grav,
            0.016,
        );
        assert_eq!(r_snap, LeashTickResult::Snapped);
    }
}
