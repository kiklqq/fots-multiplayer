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

use crate::avatar::RemoteAvatarRegistry;
use crate::avatar::carry::{
    METHOD_RB_ADD_FORCE_MODE, METHOD_RB_GET_POSITION, METHOD_RB_GET_VELOCITY,
    OFFSET_RAGDOLL_CONTROLLER_RB_ABDOMEN_UPPER, OFFSET_RAGDOLL_CONTROLLER_RB_HIP,
};
use crate::avatar::carry_math::{
    CARRY_MAX_ACCEL_MPS2, CarrySpringParams, compute_clamped_carry_dv,
};
use crate::avatar::clone::OFFSET_CHARACTER_HAS_RAGDOLL;
use crate::avatar::devices::RVA_ITEM_GET_CONTENTS;
pub(crate) use crate::avatar::leash_tie::clear_world_tie_leash_cache;
pub use crate::avatar::leash_tie::{
    RVA_COLLIDER_CLOSEST_POINT_ON_BOUNDS, RVA_COLLIDER_GET_ENABLED, RVA_COLLIDER_GET_IS_TRIGGER,
    TYPE_UNITY_COLLIDER_LEASH, ensure_world_operable_tie_leash_op, resolve_world_operable_tie_pos,
};
pub use crate::avatar::leash_walk::{
    VisualLeashVisibilityAction, compute_leash_catenary_points, compute_standing_leash_step,
    decide_visual_leash_visibility, sanitize_peer_hand_tie_pos, select_world_tie_anchor,
};
use crate::avatar::leash_walk::{
    clear_local_leash_move_pull, compute_standing_leash_pull_vector, set_local_leash_move_pull,
};
use crate::avatar::peer_actions::apply_peer_push;
use crate::avatar::puppet::read_character_ragdoll;
use crate::avatar::ragdoll_pose::{
    BONE_CHEST, BONE_NECK, BONE_RIGHT_HAND, RVA_ANIMATOR_GET_BONE_TRANSFORM,
};
use crate::avatar::skin::strip_clone_suffix;
use crate::game_sync::hooks_anim::{
    OFFSET_CHARACTER_OP_LEFT_HAND, OFFSET_CHARACTER_OP_RIGHT_HAND,
    RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
};
use crate::game_sync::{METHOD_OBJECT_DESTROY, METHOD_OBJECT_DONT_DESTROY_ON_LOAD};
use crate::protocol::{LeashAnchor, LeashEntry, NetVec3};
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, Vector3};
use fots_modloader_sdk::generated::{TypeMeta, offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, GcHandle, Il2CppList, read_field, read_string_field, resolve_class,
    unbox_value,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    Component, Transform, create_il2cpp_string, is_unity_object_alive, read_unity_object_name,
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
const LEASH_RAGDOLL_STIFFNESS: f32 = 135.0;
const LEASH_RAGDOLL_DAMPING: f32 = 18.0;
const LEASH_YANK_IMPULSE: f32 = 95.0;
const LEASH_WIDTH_M: f32 = 0.016;
const FORCE_MODE_VELOCITY_CHANGE: i32 = 2;

/// Verified `Proto.RagdollController` live bone `Transform` field offsets (`dump.cs`, TypeDefIndex 2551).
pub const OFFSET_RAGDOLL_CONTROLLER_TF_ABDOMEN_UPPER: usize = 0x50;
pub const OFFSET_RAGDOLL_CONTROLLER_TF_HEAD: usize = 0x58;
pub const OFFSET_RAGDOLL_CONTROLLER_TF_HAND_LEFT: usize = 0xA0;
pub const OFFSET_RAGDOLL_CONTROLLER_TF_HAND_RIGHT: usize = 0xB8;
/// Verified `Proto.Operator.transform0` field offset (`dump.cs`, TypeDefIndex 2454).
pub const OFFSET_OPERATOR_TRANSFORM0: usize = 0x20;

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
pub const RVA_RENDERER_SET_ENABLED: usize = 0x2B04750;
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
static METHOD_RENDERER_SET_ENABLED: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_RENDERER,
    b"set_enabled\0",
    1,
    RVA_RENDERER_SET_ENABLED,
    "UnityEngine.Renderer::set_enabled",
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
    unsafe {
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
                && let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr)
            {
                for &it in list.as_slice() {
                    if !it.is_null() {
                        held_items.insert(it as usize);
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
            let displayed: u8 =
                read_field(item, offsets::proto::item::instance::DISPLAYED_ON_SCREEN);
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
}

#[inline]
unsafe fn read_ragdoll_tf_pos(rc: *mut Il2CppObject, field_offset: usize) -> Option<NetVec3> {
    unsafe {
        let tf: *mut Il2CppObject = read_field(rc, field_offset);
        if !is_unity_object_alive(tf) {
            return None;
        }
        let pos = Transform::position(tf).map(NetVec3::from)?;
        (pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite()).then_some(pos)
    }
}

unsafe fn resolve_character_bone_world_pos(
    character: *mut Il2CppObject,
    primary_bone: i32,
    fallback_y_offset: f32,
    is_local: bool,
) -> Option<NetVec3> {
    unsafe {
        if !is_unity_object_alive(character) {
            return None;
        }

        let control_mode: i32 =
            read_field(character, offsets::proto::character::instance::CONTROL_MODE);
        let has_ragdoll: u8 = read_field(character, OFFSET_CHARACTER_HAS_RAGDOLL);

        // Local character in ragdoll/0G (`controlMode != 0`): Animator bones are frozen while
        // `RagdollController (+0x838)` holds the live physics bone `Transform`s (`#566`/`#567`).
        // Remote clones drive `Animator` directly via `ragdoll_pose.rs`, so they use Animator below.
        if is_local && control_mode != 0 && has_ragdoll != 0 {
            let rc = read_character_ragdoll(character);
            if is_unity_object_alive(rc) {
                if primary_bone == BONE_NECK {
                    let upper = read_ragdoll_tf_pos(rc, OFFSET_RAGDOLL_CONTROLLER_TF_ABDOMEN_UPPER);
                    let head = read_ragdoll_tf_pos(rc, OFFSET_RAGDOLL_CONTROLLER_TF_HEAD);
                    match (upper, head) {
                        (Some(u), Some(h)) => {
                            return Some(NetVec3::new(
                                u.x + (h.x - u.x) * 0.65,
                                u.y + (h.y - u.y) * 0.65,
                                u.z + (h.z - u.z) * 0.65,
                            ));
                        }
                        (None, Some(h)) => return Some(h),
                        (Some(u), None) => return Some(u),
                        (None, None) => {}
                    }
                } else if primary_bone == BONE_RIGHT_HAND {
                    for off in [
                        OFFSET_RAGDOLL_CONTROLLER_TF_HAND_RIGHT,
                        OFFSET_RAGDOLL_CONTROLLER_TF_HAND_LEFT,
                        OFFSET_RAGDOLL_CONTROLLER_TF_ABDOMEN_UPPER,
                    ] {
                        if let Some(pos) = read_ragdoll_tf_pos(rc, off) {
                            return Some(pos);
                        }
                    }
                }
            }
        }

        // Standing local right hand: prefer `opRightHand (+0xA68) -> Operator.transform0 (+0x20)`
        // for true palm grip when alive and near the character (`#567`).
        if is_local && control_mode == 0 && primary_bone == BONE_RIGHT_HAND {
            let op_ptr: *mut Il2CppObject = read_field(character, OFFSET_CHARACTER_OP_RIGHT_HAND);
            if !op_ptr.is_null() {
                let op_tf: *mut Il2CppObject = read_field(op_ptr, OFFSET_OPERATOR_TRANSFORM0);
                if is_unity_object_alive(op_tf)
                    && let Some(pos) = Transform::position(op_tf).map(NetVec3::from)
                    && pos.x.is_finite()
                    && pos.y.is_finite()
                    && pos.z.is_finite()
                {
                    let near_root = Component::transform(character)
                        .and_then(|rtf| Transform::position(rtf).map(NetVec3::from))
                        .is_none_or(|root| {
                            let dx = pos.x - root.x;
                            let dy = pos.y - root.y;
                            let dz = pos.z - root.z;
                            (dx * dx + dy * dy + dz * dz) <= 6.25
                        });
                    if near_root {
                        return Some(pos);
                    }
                }
            }
        }

        let anim: *mut Il2CppObject =
            read_field(character, offsets::proto::character::instance::ANIMATOR);
        if is_unity_object_alive(anim) {
            for mut bone_id in [primary_bone, BONE_CHEST] {
                if let Ok(tf) = METHOD_ANIMATOR_GET_BONE_LEASH.call1(anim, &mut bone_id)
                    && is_unity_object_alive(tf)
                    && let Some(pos) = Transform::position(tf).map(NetVec3::from)
                    && pos.x.is_finite()
                    && pos.y.is_finite()
                    && pos.z.is_finite()
                {
                    return Some(pos);
                }
            }
        }
        let root_tf = Component::transform(character)?;
        let root = Transform::position(root_tf).map(NetVec3::from)?;
        (root.x.is_finite() && root.y.is_finite() && root.z.is_finite()).then_some(NetVec3::new(
            root.x,
            root.y + fallback_y_offset,
            root.z,
        ))
    }
}

/// Resolve the local holder's live world-space right-hand position (sanitized above feet) for
/// `"Tie Here"` / F9 tie anchoring (`#567`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn resolve_local_right_hand_world_pos(local_char: *mut Il2CppObject) -> Option<NetVec3> {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return None;
        }
        let foot = Component::transform(local_char)
            .and_then(|tf| Transform::position(tf).map(NetVec3::from));
        let hand = resolve_character_bone_world_pos(local_char, BONE_RIGHT_HAND, 1.0, true);
        if hand.is_none() && foot.is_none() {
            return None;
        }
        Some(sanitize_peer_hand_tie_pos(hand, foot))
    }
}

unsafe fn resolve_peer_character_with<F>(
    peer_id: u32,
    local_peer_id: u32,
    local_char: *mut Il2CppObject,
    resolve_remote: &F,
) -> Option<(*mut Il2CppObject, bool)>
where
    F: Fn(u32) -> Option<*mut Il2CppObject>,
{
    unsafe {
        if peer_id == 0 {
            return None;
        }
        if peer_id == local_peer_id {
            is_unity_object_alive(local_char).then_some((local_char, true))
        } else {
            resolve_remote(peer_id)
                .filter(|&p| is_unity_object_alive(p))
                .map(|p| (p, false))
        }
    }
}

unsafe fn resolve_leash_anchor_world_pos_with<F>(
    anchor: LeashAnchor,
    local_peer_id: u32,
    local_char: *mut Il2CppObject,
    resolve_remote: &F,
) -> Option<NetVec3>
where
    F: Fn(u32) -> Option<*mut Il2CppObject>,
{
    unsafe {
        match anchor {
            LeashAnchor::WorldPoint(pos) => {
                (pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite()).then_some(pos)
            }
            LeashAnchor::Peer(holder_id) => {
                let (ch, is_local) = resolve_peer_character_with(
                    holder_id,
                    local_peer_id,
                    local_char,
                    resolve_remote,
                )?;
                resolve_character_bone_world_pos(ch, BONE_RIGHT_HAND, 1.0, is_local)
            }
        }
    }
}

/// Resolve the live world-space anchor point for a [`LeashAnchor`] (`BONE_RIGHT_HAND` / live
/// ragdoll hand on a peer holder, or the exact pinned world coordinate for `WorldPoint`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn resolve_leash_anchor_world_pos(
    anchor: LeashAnchor,
    local_peer_id: u32,
    local_char: *mut Il2CppObject,
    avatars: &RemoteAvatarRegistry,
) -> Option<NetVec3> {
    unsafe {
        resolve_leash_anchor_world_pos_with(anchor, local_peer_id, local_char, &|pid| {
            avatars.bound_raw_ptr(pid)
        })
    }
}

struct VisualLeashObj {
    go: GcHandle<Il2CppObject>,
    lr: GcHandle<Il2CppObject>,
    visible: bool,
}

// Safety: Unity handles are only touched on the Unity main thread.
unsafe impl Send for VisualLeashObj {}

struct SharedLeashMaterial(GcHandle<Il2CppObject>);
unsafe impl Send for SharedLeashMaterial {}

#[derive(Default)]
struct LateUpdateLeashSnapshot {
    leashes: Vec<LeashEntry>,
    local_peer_id: u32,
    gravity: NetVec3,
    peer_chars: HashMap<u32, usize>,
    update_seq: u64,
    last_late_update_seq: u64,
}

static VISUAL_LEASHES: OnceLock<Mutex<HashMap<u32, VisualLeashObj>>> = OnceLock::new();
static LEASH_MATERIAL: Mutex<Option<SharedLeashMaterial>> = Mutex::new(None);
static LATE_UPDATE_LEASH_SNAP: OnceLock<Mutex<LateUpdateLeashSnapshot>> = OnceLock::new();

fn visual_leashes() -> &'static Mutex<HashMap<u32, VisualLeashObj>> {
    VISUAL_LEASHES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn late_update_leash_snap() -> &'static Mutex<LateUpdateLeashSnapshot> {
    LATE_UPDATE_LEASH_SNAP.get_or_init(|| Mutex::new(LateUpdateLeashSnapshot::default()))
}

unsafe fn get_or_create_leash_material() -> Option<*mut Il2CppObject> {
    unsafe {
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
            if let Ok(name_il) = create_il2cpp_string(candidate)
                && let Ok(found) = METHOD_SHADER_FIND.invoke_static(&mut il2cpp_args![name_il])
                && is_unity_object_alive(found)
            {
                shader = found;
                break;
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
}

unsafe fn spawn_visual_leash_obj() -> Option<VisualLeashObj> {
    unsafe {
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
            visible: true,
        })
    }
}

unsafe fn destroy_visual_leash_obj(obj: VisualLeashObj) {
    unsafe {
        let go = obj.go.target();
        if is_unity_object_alive(go) {
            let _ = METHOD_OBJECT_DESTROY.invoke_static(&mut il2cpp_args![go]);
        }
        drop(obj.lr);
        drop(obj.go);
    }
}

unsafe fn prune_stale_visual_leashes(leashes: &[LeashEntry]) {
    unsafe {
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
    }
}

unsafe fn hide_existing_visual_leash(leashed_peer_id: u32) {
    unsafe {
        let lr_to_hide: Option<*mut Il2CppObject> = {
            let mut map = visual_leashes().lock().unwrap_or_else(|e| e.into_inner());
            let Some(obj) = map.get_mut(&leashed_peer_id) else {
                return;
            };
            if decide_visual_leash_visibility(false, obj.visible)
                != VisualLeashVisibilityAction::Hide
            {
                return;
            }
            obj.visible = false;
            Some(obj.lr.target())
        };
        if let Some(lr) = lr_to_hide
            && is_unity_object_alive(lr)
        {
            let mut zero_count: i32 = 0;
            let mut disabled: u8 = 0;
            let _ = METHOD_LR_SET_POS_COUNT.call1(lr, &mut zero_count);
            let _ = METHOD_RENDERER_SET_ENABLED.call1(lr, &mut disabled);
        }
    }
}

/// Destroy all active visual leash `GameObject`s and clear world tie-leash operable tags
/// (call on disconnect or full world reload).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn clear_all_visual_leashes() {
    unsafe {
        clear_world_tie_leash_cache();
        clear_local_leash_move_pull();
        {
            let mut snap = late_update_leash_snap()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *snap = LateUpdateLeashSnapshot::default();
        }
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
}

unsafe fn sync_visual_leashes_inner<F>(
    leashes: &[LeashEntry],
    local_peer_id: u32,
    local_char: *mut Il2CppObject,
    resolve_remote: &F,
    gravity: NetVec3,
) where
    F: Fn(u32) -> Option<*mut Il2CppObject>,
{
    unsafe {
        prune_stale_visual_leashes(leashes);

        for entry in leashes {
            let endpoints = resolve_leash_anchor_world_pos_with(
                entry.anchor,
                local_peer_id,
                local_char,
                resolve_remote,
            )
            .and_then(|anchor_pos| {
                let (leashed_ch, is_local) = resolve_peer_character_with(
                    entry.leashed_peer_id,
                    local_peer_id,
                    local_char,
                    resolve_remote,
                )?;
                let neck_pos =
                    resolve_character_bone_world_pos(leashed_ch, BONE_NECK, 1.35, is_local)?;
                Some((anchor_pos, neck_pos))
            });

            let Some((anchor_pos, neck_pos)) = endpoints else {
                hide_existing_visual_leash(entry.leashed_peer_id);
                continue;
            };

            let (lr_ptr, was_visible) = {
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
                match map.get_mut(&entry.leashed_peer_id) {
                    Some(v) => {
                        let prev = v.visible;
                        v.visible = true;
                        (v.lr.target(), prev)
                    }
                    None => (core::ptr::null_mut(), false),
                }
            };
            if !is_unity_object_alive(lr_ptr) {
                continue;
            }

            let action = decide_visual_leash_visibility(true, was_visible);
            if action == VisualLeashVisibilityAction::ShowAndWrite {
                let mut count: i32 = LEASH_SEGMENT_POINTS as i32;
                let _ = METHOD_LR_SET_POS_COUNT.call1(lr_ptr, &mut count);
            }

            let pts =
                compute_leash_catenary_points(anchor_pos, neck_pos, entry.max_length_m, gravity);
            for (i, &p) in pts.iter().enumerate() {
                let mut idx = i as i32;
                let mut pos_v: Vector3 = p.into();
                let _ = METHOD_LR_SET_POSITION.call2(lr_ptr, &mut idx, &mut pos_v);
            }

            if action == VisualLeashVisibilityAction::ShowAndWrite {
                let mut enabled: u8 = 1;
                let _ = METHOD_RENDERER_SET_ENABLED.call1(lr_ptr, &mut enabled);
            }
        }
    }
}

/// Create, update, and clean up 3D catenary `LineRenderer` chains for all active [`LeashEntry`]s
/// once per Unity main-thread frame (`#454`, `#567`).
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
    unsafe {
        sync_visual_leashes_inner(
            leashes,
            local_peer_id,
            local_char,
            &|pid| avatars.bound_raw_ptr(pid),
            gravity,
        );
    }
}

/// Publish the latest active leash snapshot from `Update` so [`tick_visual_leashes_late_update`]
/// can update `LineRenderer` vertices in `Proto.Character::LateUpdate` with zero 1-frame lag
/// (`#567`). Immediately destroys stale leashes and falls back to an `Update` sync if `LateUpdate`
/// has not fired for >= 2 frames.
///
/// # Safety
/// Unity main thread only.
pub unsafe fn publish_visual_leashes_for_late_update(
    leashes: &[LeashEntry],
    local_peer_id: u32,
    local_char: *mut Il2CppObject,
    avatars: &RemoteAvatarRegistry,
    gravity: NetVec3,
) {
    unsafe {
        prune_stale_visual_leashes(leashes);

        let mut peer_chars: HashMap<u32, usize> = HashMap::new();
        for entry in leashes {
            for pid in [
                Some(entry.leashed_peer_id),
                match entry.anchor {
                    LeashAnchor::Peer(h) => Some(h),
                    LeashAnchor::WorldPoint(_) => None,
                },
            ]
            .into_iter()
            .flatten()
            {
                if pid != 0
                    && pid != local_peer_id
                    && let Some(ptr) = avatars.bound_raw_ptr(pid)
                    && is_unity_object_alive(ptr)
                {
                    peer_chars.insert(pid, ptr as usize);
                }
            }
        }

        let needs_fallback = {
            let mut snap = late_update_leash_snap()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            snap.leashes.clear();
            snap.leashes.extend_from_slice(leashes);
            snap.local_peer_id = local_peer_id;
            snap.gravity = gravity;
            snap.peer_chars = peer_chars;
            snap.update_seq = snap.update_seq.wrapping_add(1);
            if leashes.is_empty() {
                snap.last_late_update_seq = snap.update_seq;
                false
            } else {
                snap.update_seq.wrapping_sub(snap.last_late_update_seq) >= 2
            }
        };

        if needs_fallback {
            sync_visual_leashes(leashes, local_peer_id, local_char, avatars, gravity);
        }
    }
}

/// Zero-lag post-`Animator` / post-`LateUpdate` visual leash vertex sync invoked from
/// `detour_character_late_update` right after `orig(local_char)` (`#567`).
///
/// Runs at most once per `Update` frame and strictly on the live `local_char` instance.
///
/// # Safety
/// Unity main thread only.
pub unsafe fn tick_visual_leashes_late_update(character: *mut Il2CppObject) {
    unsafe {
        let maybe_work = {
            let mut snap = late_update_leash_snap()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if snap.leashes.is_empty() || snap.last_late_update_seq == snap.update_seq {
                return;
            }
            if !is_unity_object_alive(character)
                || crate::game_sync::read_local_character() != Some(character)
            {
                return;
            }
            snap.last_late_update_seq = snap.update_seq;
            (
                snap.leashes.clone(),
                snap.local_peer_id,
                snap.gravity,
                snap.peer_chars.clone(),
            )
        };
        let (leashes, local_peer_id, gravity, peer_chars) = maybe_work;
        sync_visual_leashes_inner(
            &leashes,
            local_peer_id,
            character,
            &|pid| {
                peer_chars
                    .get(&pid)
                    .copied()
                    .map(|p| p as *mut Il2CppObject)
            },
            gravity,
        );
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
    unsafe {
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
            let (res, pull_vec, emergency_clamp) = compute_standing_leash_pull_vector(
                cur_pos,
                anchor_pos,
                max_length_m,
                gravity,
                dt_secs,
            );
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
        let rb_chest: *mut Il2CppObject =
            read_field(rc, OFFSET_RAGDOLL_CONTROLLER_RB_ABDOMEN_UPPER);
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
}

/// Safely yank/trip `local_char` toward `anchor_pos` using the camera-safe deferred ragdoll shove
/// pipeline (`apply_peer_push`, `#454`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn trigger_local_leash_yank(local_char: *mut Il2CppObject, anchor_pos: NetVec3) -> bool {
    unsafe {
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
}
