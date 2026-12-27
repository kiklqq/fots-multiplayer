//! Cloned dummy `Proto.CharacterModel` trait resting/freezing (calm breathing) and cloned
//! non-hair worn-item stripping so remote `PeerBody(peer_id)` clothes attach with zero duplicates.

use crate::avatar::clone_guards::{
    clear_item_persistence_flags, neutralize_nested_contents_recursive,
};
use crate::avatar::is_protected_avatar_ptr;
use crate::game_sync::{
    METHOD_ITEM_DO_DESTROY, METHOD_ITEM_REMOVE_ITEM, METHOD_OBJECT_DESTROY, TYPE_SYSTEM_STRING,
};
use crate::protocol::{NetQuat, NetVec3};
use crate::suppress::{SuppressCategory, SuppressGuard};
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject};
use fots_modloader_sdk::generated::{TypeMeta, offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppList, read_field, resolve_class, write_value_field,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    Behaviour, Component, GameObject, Transform, is_unity_object_alive, read_local_character,
};
use std::collections::HashSet;

/// Verified `MagicaCloth.BaseCloth` (`MagicaCloth.dll`, `TypeDefIndex: 11957`, base of both
/// `MagicaBoneCloth` hair/skirts and `MagicaBoneSpring` breasts, `#510`/`#512`).
pub const TYPE_MAGICA_BASE_CLOTH: TypeMeta = TypeMeta {
    assembly: "MagicaCloth.dll",
    namespace: "MagicaCloth",
    name: "BaseCloth",
    typedef_index: 11957,
};
/// Verified `MagicaCloth2.MagicaCloth` (`MagicaClothV2.dll`, `TypeDefIndex: 14261`, `#512`).
pub const TYPE_MAGICA_CLOTH2: TypeMeta = TypeMeta {
    assembly: "MagicaClothV2.dll",
    namespace: "MagicaCloth2",
    name: "MagicaCloth",
    typedef_index: 14261,
};
/// Verified `MagicaCloth.PhysicsTeam` offsets (`dump.cs` TypeDefIndex 12133).
pub const OFFSET_PHYSICS_TEAM_UPDATE_MODE: usize = 0x44;
pub const OFFSET_PHYSICS_TEAM_TEAM_ID: usize = 0x50;
pub const TEAM_UPDATE_MODE_NORMAL: i32 = 0;

/// Verified non-ICF RVAs for `Behaviour::get_isActiveAndEnabled`, V1 `BaseCloth::ResetCloth`, and
/// V2 `MagicaCloth2.MagicaCloth::{IsValid, ResetCloth}` (`#510`/`#512`).
pub const RVA_BEHAVIOUR_GET_IS_ACTIVE_AND_ENABLED: usize = 0x2B1E2F0;
pub const RVA_BASE_CLOTH_RESET_CLOTH: usize = 0x19E28A0;
pub const RVA_MAGICA_CLOTH2_IS_VALID: usize = 0x1A1BDA0;
pub const RVA_MAGICA_CLOTH2_RESET_CLOTH: usize = 0x1A1C1F0;

/// Standing clone root-transform deadzone thresholds (`#509`/`#511`/`#512`) so idle remote clones
/// never feed sub-mm quantized micro-steps into MagicaCloth hair & breast springs.
pub const STANDING_TRANSFORM_POS_DEADZONE_M: f32 = 0.004;
pub const STANDING_TRANSFORM_ROT_DOT_MIN: f32 = 0.999_996_5;
pub const STANDING_TRANSFORM_VEL_MAX_MPS: f32 = 0.02;

static METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::BEHAVIOUR,
    b"get_isActiveAndEnabled\0",
    0,
    RVA_BEHAVIOUR_GET_IS_ACTIVE_AND_ENABLED,
    "UnityEngine.Behaviour::get_isActiveAndEnabled",
);
static METHOD_BASE_CLOTH_RESET_CLOTH: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_MAGICA_BASE_CLOTH,
    b"ResetCloth\0",
    0,
    RVA_BASE_CLOTH_RESET_CLOTH,
    "MagicaCloth.BaseCloth::ResetCloth",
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

/// Verified `MagicaCloth.MagicaMeshCloth` metadata (`dump.cs` Image 12 `MagicaCloth.dll`,
/// `TypeDefIndex: 11996`, `#417`/`#419`): disabled on remote clones so clothing renders cleanly
/// via `SkinnedMeshRenderer` without ceiling stretch / `teamId == -1` particle explosions while
/// keeping hair `MagicaBoneCloth` intact.
pub const TYPE_MAGICA_MESH_CLOTH: TypeMeta = TypeMeta {
    assembly: "MagicaCloth.dll",
    namespace: "MagicaCloth",
    name: "MagicaMeshCloth",
    typedef_index: 11996,
};

/// Verified `Proto.CharacterModel.allowChangingSkinMaterials` offset (`+0x35`, `dump.cs`).
pub const OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS: usize = 0x35;

/// Verified `Proto.Trait` field offsets (`dump.cs` TypeDefIndex 2783).
pub const OFFSET_TRAIT_VALUE: usize = 0x20;
pub const OFFSET_TRAIT_PREVIOUS_VALUE: usize = 0x24;
pub const OFFSET_TRAIT_FROZEN: usize = 0x50;

/// Verified `(offset, rested_value)` pairs for all 14 `Proto.Trait` fields on `Proto.CharacterModel`.
/// Setting `stamina = 1.0` and `pleasure/orgasm/afterglow/wetness/oil/sweat = 0.0` (with
/// `frozen = 1`) guarantees `GetBreathingSpeed()` and `GetBreathingStrength()` stay calmly rested.
pub const CHARACTER_MODEL_RESTED_TRAITS: &[(usize, f32)] = &[
    (0x50, 1.0),  // health
    (0x68, 1.0),  // willpower
    (0x70, 1.0),  // comfort
    (0x88, 1.0),  // stamina
    (0xA0, 1.0),  // focus
    (0xD0, 0.0),  // desire
    (0xD8, 0.0),  // pleasure
    (0xE0, 0.0),  // orgasm
    (0xE8, 0.0),  // afterglow
    (0xF0, 0.5),  // temperature (normal = 0.5)
    (0xF8, 1.0),  // balance
    (0x100, 0.0), // wetness
    (0x108, 0.0), // oil
    (0x110, 0.0), // sweat
];

/// Returns `true` if a cloned item in a remote dummy avatar's `Item.contents` should be stripped
/// so the remote peer's authoritative `PeerBody(peer_id)` clothes & restraints can attach cleanly
/// with zero duplicates.
///
/// Visible/equipment items (`displayed_on_screen == true`: clothes, underwear, footwear,
/// restraints, keys, inventory) are ALWAYS stripped; hidden attachments (`displayed_on_screen ==
/// false`: hair, eyebrows, eyelashes, internal body sub-meshes) are preserved here (and swapped
/// by `skin::apply_dummy_skin_and_appearance`).
#[inline]
pub const fn should_strip_cloned_dummy_item(displayed_on_screen: bool) -> bool {
    displayed_on_screen
}

/// Set a single `Proto.Trait` instance to `target_value` and freeze natural variation so it never
/// drifts on a cloned dummy avatar.
///
/// # Safety
/// `trait_ptr` must be null or point to a valid writable `Proto.Trait` (at least `0x54` bytes).
pub unsafe fn set_trait_rested_and_frozen(trait_ptr: *mut Il2CppObject, target_value: f32) {
    unsafe {
        if trait_ptr.is_null() {
            return;
        }
        write_value_field::<f32>(trait_ptr, OFFSET_TRAIT_VALUE, target_value);
        write_value_field::<f32>(trait_ptr, OFFSET_TRAIT_PREVIOUS_VALUE, target_value);
        write_value_field::<u8>(trait_ptr, OFFSET_TRAIT_FROZEN, 1);
    }
}

/// Reset and freeze all 14 `Proto.Trait` fields on `clone_model` to calm, rested defaults so
/// `CharacterModel::GetBreathingSpeed()` / `GetBreathingStrength()` never report 100% exhaustion.
///
/// Refuses to touch `clone_model` if it aliases `local_model`.
///
/// # Safety
/// Must be called on the Unity main thread (or with valid aligned test buffers).
pub unsafe fn reset_cloned_model_traits_to_rested(
    clone_model: *mut Il2CppObject,
    local_model: *mut Il2CppObject,
) -> usize {
    unsafe {
        if clone_model.is_null() || (!local_model.is_null() && clone_model == local_model) {
            return 0;
        }
        let mut updated = 0usize;
        for &(off, val) in CHARACTER_MODEL_RESTED_TRAITS {
            let trait_ptr: *mut Il2CppObject = read_field(clone_model, off);
            if !trait_ptr.is_null() {
                set_trait_rested_and_frozen(trait_ptr, val);
                updated += 1;
            }
        }
        updated
    }
}

unsafe fn collect_item_ptrs_recursive(container: *mut Il2CppObject, out: &mut HashSet<usize>) {
    unsafe {
        if !is_unity_object_alive(container) {
            return;
        }
        let contents_ptr: *mut Il2CppObject =
            read_field(container, offsets::proto::item::instance::CONTENTS);
        let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) else {
            return;
        };
        for &item in list.as_slice() {
            if is_unity_object_alive(item) && out.insert(item as usize) {
                collect_item_ptrs_recursive(item, out);
            }
        }
    }
}

/// Allocate a 0-length managed `System.String[]` for `Proto.Item::RemoveItem` calls.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub(crate) unsafe fn allocate_empty_string_array() -> *mut Il2CppObject {
    unsafe {
        Il2CppApi::get()
            .and_then(|api| {
                resolve_class(TYPE_SYSTEM_STRING)
                    .ok()
                    .map(|cls| (api.il2cpp_array_new)(cls, 0))
            })
            .unwrap_or(core::ptr::null_mut())
    }
}

/// Neutralize persistence flags on `item`, detach it from `owner` via `Item::RemoveItem`, and
/// destroy both the managed `Item` (`DoDestroy`) and its `GameObject` (`Object::Destroy`).
///
/// # Safety
/// Must be called on the Unity main thread under `SuppressCategory::Items`.
pub(crate) unsafe fn remove_and_destroy_item(
    owner: *mut Il2CppObject,
    item: *mut Il2CppObject,
    empty_str_arr: *mut Il2CppObject,
) {
    unsafe {
        clear_item_persistence_flags(item);
        let _ =
            METHOD_ITEM_REMOVE_ITEM.invoke_instance(owner, &mut il2cpp_args![item, empty_str_arr]);
        let _ = METHOD_ITEM_DO_DESTROY.invoke_instance(item, &mut []);
        if let Some(go) = Component::game_object(item) {
            let _ = METHOD_OBJECT_DESTROY.invoke_static(&mut il2cpp_args![go]);
        }
    }
}

/// Remove and destroy all cloned non-hair worn/inventory items (`displayedOnScreen != 0`) from
/// `clone_char` under `SuppressCategory::Items` so the remote peer's authoritative
/// `PeerBody(peer_id)` clothes and restraints attach cleanly without duplicates.
///
/// Defensively collects all of `local_char`'s item pointers first and refuses to touch any
/// aliased item pointer.
///
/// # Safety
/// Must be called on the Unity main thread with live, distinct `clone_char` and `local_char`.
pub(crate) unsafe fn strip_cloned_non_hair_items(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return 0;
        }
        let _items_guard = SuppressGuard::enter(SuppressCategory::Items);

        let mut local_items = HashSet::new();
        if is_unity_object_alive(local_char) {
            collect_item_ptrs_recursive(local_char, &mut local_items);
        }

        let mut to_strip: Vec<*mut Il2CppObject> = Vec::new();
        let contents_ptr: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::item::instance::CONTENTS);
        if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) {
            for &item in list.as_slice() {
                if !is_unity_object_alive(item) || local_items.contains(&(item as usize)) {
                    continue;
                }
                let displayed: u8 =
                    read_field(item, offsets::proto::item::instance::DISPLAYED_ON_SCREEN);
                if should_strip_cloned_dummy_item(displayed != 0) {
                    to_strip.push(item);
                }
            }
        }

        if to_strip.is_empty() {
            return 0;
        }

        let empty_str_arr = allocate_empty_string_array();

        let mut stripped = 0usize;
        for item in to_strip {
            if !is_unity_object_alive(item) || local_items.contains(&(item as usize)) {
                continue;
            }
            let mut visited = HashSet::new();
            visited.insert(item as usize);
            let _ = neutralize_nested_contents_recursive(item, &mut visited);
            remove_and_destroy_item(clone_char, item, empty_str_arr);
            stripped += 1;
        }

        stripped
    }
}

/// Write `Proto.Actor.sceneIndependent (+0xC9) = 1` on a valid writable `Proto.Actor`/`Item`
/// buffer (unit-testable helper for [`mark_item_scene_independent`], `#400`/`#402`).
///
/// # Safety
/// `item` must be null or point to a valid writable `Proto.Actor`/`Item` (at least `0xCA` bytes).
pub unsafe fn mark_item_scene_independent_raw(item: *mut Il2CppObject) -> bool {
    unsafe {
        if item.is_null() {
            return false;
        }
        write_value_field::<u8>(item, offsets::proto::actor::instance::SCENE_INDEPENDENT, 1);
        true
    }
}

/// Disable all `MagicaCloth.MagicaMeshCloth` (`TypeDefIndex: 11996`) components under `go`
/// (skipping any pointer aliased with `local_char`'s hierarchy) so remote clone clothing renders
/// cleanly via `SkinnedMeshRenderer` with zero ceiling stretch while preserving hair
/// `MagicaBoneCloth` (`#417` / `#419`).
unsafe fn disable_clone_mesh_cloth_under_go(
    go: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    unsafe {
        if !is_unity_object_alive(go) {
            return 0;
        }
        let mut local_cloths: HashSet<usize> = HashSet::new();
        if is_unity_object_alive(local_char)
            && let Some(local_go) = Component::game_object(local_char)
        {
            if local_go == go {
                return 0;
            }
            for c in GameObject::get_components_in_children(local_go, TYPE_MAGICA_MESH_CLOTH, true)
            {
                if !c.is_null() {
                    local_cloths.insert(c as usize);
                }
            }
        }
        let mut disabled = 0usize;
        for c in GameObject::get_components_in_children(go, TYPE_MAGICA_MESH_CLOTH, true) {
            if is_unity_object_alive(c)
                && !local_cloths.contains(&(c as usize))
                && Behaviour::set_enabled(c, false).is_ok()
            {
                disabled += 1;
            }
        }
        disabled
    }
}

/// Stamp `Proto.Actor.sceneIndependent (+0xC9) = 1` on a live `Proto.Item` attached to a remote
/// `clone_char` AND disable `MagicaCloth.MagicaMeshCloth` on both the item and its owning remote
/// clone (since `Attachment::Attach` re-parents worn cloth forms onto `clone_char`'s skeleton,
/// `#400` / `#402` / `#417` / `#419`).
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn mark_item_scene_independent(item: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(item) {
            return false;
        }
        let ok = mark_item_scene_independent_raw(item);
        let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
        if let Some(item_go) = Component::game_object(item) {
            let _ = disable_clone_mesh_cloth_under_go(item_go, local_char);
        }
        let owner: *mut Il2CppObject =
            read_field(item, offsets::proto::item::instance::CONTAINED_IN);
        if is_unity_object_alive(owner)
            && owner != local_char
            && is_protected_avatar_ptr(owner)
            && let Some(owner_go) = Component::game_object(owner)
        {
            let _ = disable_clone_mesh_cloth_under_go(owner_go, local_char);
        }
        ok
    }
}

unsafe fn mark_contents_scene_independent_recursive(
    container: *mut Il2CppObject,
    local_items: &HashSet<usize>,
    visited: &mut HashSet<usize>,
) -> usize {
    unsafe {
        if !is_unity_object_alive(container) {
            return 0;
        }
        let contents_ptr: *mut Il2CppObject =
            read_field(container, offsets::proto::item::instance::CONTENTS);
        let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) else {
            return 0;
        };
        let mut marked = 0usize;
        for &item in list.as_slice() {
            let addr = item as usize;
            if !is_unity_object_alive(item) || local_items.contains(&addr) || !visited.insert(addr)
            {
                continue;
            }
            if mark_item_scene_independent_raw(item) {
                marked += 1;
            }
            marked += mark_contents_scene_independent_recursive(item, local_items, visited);
        }
        marked
    }
}

/// Recursively stamp `Proto.Actor.sceneIndependent (+0xC9) = 1` on every worn/contained item on
/// `clone_char` (strictly refusing to touch `local_char` or any item aliased with `local_char`),
/// guaranteeing clothes, restraints, and hair survive additive elevator deck unloads (`#400`/`#402`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char` distinct from `local_char`.
pub unsafe fn mark_clone_contents_scene_independent(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return 0;
        }
        let mut local_items = HashSet::new();
        if is_unity_object_alive(local_char) {
            local_items.insert(local_char as usize);
            collect_item_ptrs_recursive(local_char, &mut local_items);
        }
        let mut visited = HashSet::new();
        visited.insert(clone_char as usize);
        let marked =
            mark_contents_scene_independent_recursive(clone_char, &local_items, &mut visited);
        if let Some(clone_go) = Component::game_object(clone_char) {
            let _ = disable_clone_mesh_cloth_under_go(clone_go, local_char);
        }
        marked
    }
}

/// Stance-based chest anchor heights (meters above `clone_char`'s root `Transform`) for the
/// zero-jitter hover/ActionWheel `BoxCollider` (`clickables[0]`), matching `Util.Stance`.
pub const CLICKABLE_CHEST_Y_STANDING: f32 = 1.12;
pub const CLICKABLE_CHEST_Y_CROUCHING: f32 = 0.78;
pub const CLICKABLE_CHEST_Y_PRONE: f32 = 0.38;
/// Exponential smoothing rate (Hz) for `clickables[0]` stance-height and ragdoll world tracking.
pub const CLICKABLE_SMOOTH_RATE_HZ: f32 = 10.0;
/// Minimum world-space movement (meters) required to move `clickables[0]` during ragdoll.
pub const CLICKABLE_RAGDOLL_DEADBAND_M: f32 = 0.015;
/// Vertical offset (meters) above ragdoll hips for `clickables[0]` world anchor.
pub const CLICKABLE_RAGDOLL_HIPS_Y_OFFSET: f32 = 0.10;

/// Map `Proto.Util.Stance` enum value to a rock-solid chest anchor height (meters).
#[inline]
pub fn clickable_target_chest_y(stance: u8) -> f32 {
    match stance {
        1..=4 | 8 => CLICKABLE_CHEST_Y_PRONE,
        5..=7 | 9 | 10 => CLICKABLE_CHEST_Y_CROUCHING,
        _ => CLICKABLE_CHEST_Y_STANDING,
    }
}

/// Per-peer EMA-smoothed, deadband-filtered anchor state for `clone_char.clickables[0]` (`#268`).
#[derive(Debug, Clone, Copy)]
pub struct ClickableAnchorState {
    pub smooth_chest_y: f32,
    pub smooth_ragdoll_world: Option<NetVec3>,
}

impl Default for ClickableAnchorState {
    fn default() -> Self {
        Self {
            smooth_chest_y: CLICKABLE_CHEST_Y_STANDING,
            smooth_ragdoll_world: None,
        }
    }
}

impl ClickableAnchorState {
    /// Advance EMA-smoothed local chest height for standing/animated mode (`control_mode == 0`).
    pub fn step_standing_y(&mut self, stance: u8, dt_secs: f32) -> f32 {
        self.smooth_ragdoll_world = None;
        let target_y = clickable_target_chest_y(stance);
        let dt = dt_secs.clamp(0.0, 0.25);
        let alpha = 1.0 - (-CLICKABLE_SMOOTH_RATE_HZ * dt).exp();
        let next = self.smooth_chest_y + (target_y - self.smooth_chest_y) * alpha;
        self.smooth_chest_y = if target_y == 0.0 && next.abs() < 1e-4 {
            0.0
        } else {
            next
        };
        self.smooth_chest_y
    }

    /// Advance deadband-filtered, EMA-smoothed world anchor for ragdoll mode (`control_mode != 0`).
    pub fn step_ragdoll_world(&mut self, hips_pos: NetVec3, dt_secs: f32) -> NetVec3 {
        let target = NetVec3::new(
            hips_pos.x,
            hips_pos.y + CLICKABLE_RAGDOLL_HIPS_Y_OFFSET,
            hips_pos.z,
        );
        let Some(cur) = self.smooth_ragdoll_world else {
            self.smooth_ragdoll_world = Some(target);
            return target;
        };
        let dx = target.x - cur.x;
        let dy = target.y - cur.y;
        let dz = target.z - cur.z;
        let dist_sq = dx * dx + dy * dy + dz * dz;
        if dist_sq < CLICKABLE_RAGDOLL_DEADBAND_M * CLICKABLE_RAGDOLL_DEADBAND_M {
            return cur;
        }
        let dt = dt_secs.clamp(0.0, 0.25);
        let alpha = 1.0 - (-CLICKABLE_SMOOTH_RATE_HZ * dt).exp();
        let next = NetVec3::new(cur.x + dx * alpha, cur.y + dy * alpha, cur.z + dz * alpha);
        self.smooth_ragdoll_world = Some(next);
        next
    }
}

/// Rotate vector `v` by unit quaternion `q` (`q * (v, 0) * q^-1`).
#[inline]
pub fn rotate_vec_by_quat(q: NetQuat, v: NetVec3) -> NetVec3 {
    let q = q.normalized();
    let tx = 2.0 * (q.y * v.z - q.z * v.y);
    let ty = 2.0 * (q.z * v.x - q.x * v.z);
    let tz = 2.0 * (q.x * v.y - q.y * v.x);
    NetVec3::new(
        v.x + q.w * tx + (q.y * tz - q.z * ty),
        v.y + q.w * ty + (q.z * tx - q.x * tz),
        v.z + q.w * tz + (q.x * ty - q.y * tx),
    )
}

/// Compute a spawn position offset to the right of `host_pos` by `distance` meters (`host_pos + right * distance`).
#[inline]
pub fn compute_right_offset_spawn(host_pos: NetVec3, host_rot: NetQuat, distance: f32) -> NetVec3 {
    let right = rotate_vec_by_quat(host_rot, NetVec3::new(1.0, 0.0, 0.0));
    NetVec3::new(
        host_pos.x + right.x * distance,
        host_pos.y + right.y * distance,
        host_pos.z + right.z * distance,
    )
}

/// Extract Unity Y-up left-handed heading yaw in radians `[-pi, pi]` from a quaternion.
#[inline]
pub fn quat_yaw_radians(q: NetQuat) -> f32 {
    let q = q.normalized();
    let fwd_x = 2.0 * (q.x * q.z + q.w * q.y);
    let fwd_z = 1.0 - 2.0 * (q.x * q.x + q.y * q.y);
    fwd_x.atan2(fwd_z)
}

/// Wrap an angle in radians into `[-pi, pi]`.
#[inline]
pub fn wrap_angle_pi(mut angle: f32) -> f32 {
    use core::f32::consts::PI;
    while angle > PI {
        angle -= 2.0 * PI;
    }
    while angle < -PI {
        angle += 2.0 * PI;
    }
    angle
}

/// Pure standing root-transform deadzone predicate (`#509`/`#511`/`#512`): returns `true` when a
/// standing, idle remote clone's target `(pos, rot)` is within `< 4mm` and `< 0.3°` of its live
/// Unity `Transform`, preventing quantized micro-steps from resonating MagicaCloth hair/breasts.
#[allow(clippy::too_many_arguments)]
pub fn should_skip_standing_transform_write(
    cur_pos: Option<NetVec3>,
    target_pos: NetVec3,
    cur_rot: Option<NetQuat>,
    target_rot: NetQuat,
    control_mode: u8,
    force_teleport: bool,
    anim_horiz_mag: f32,
    vel: NetVec3,
) -> bool {
    if control_mode != 0 || force_teleport {
        return false;
    }
    let horiz_speed_sq = vel.x * vel.x + vel.z * vel.z;
    if anim_horiz_mag >= STANDING_TRANSFORM_VEL_MAX_MPS
        || horiz_speed_sq >= STANDING_TRANSFORM_VEL_MAX_MPS * STANDING_TRANSFORM_VEL_MAX_MPS
    {
        return false;
    }
    let (Some(cp), Some(cr)) = (cur_pos, cur_rot) else {
        return false;
    };
    let dx = target_pos.x - cp.x;
    let dy = target_pos.y - cp.y;
    let dz = target_pos.z - cp.z;
    let dist_sq = dx * dx + dy * dy + dz * dz;
    if !dist_sq.is_finite()
        || dist_sq >= STANDING_TRANSFORM_POS_DEADZONE_M * STANDING_TRANSFORM_POS_DEADZONE_M
    {
        return false;
    }
    let a = cr.normalized();
    let b = target_rot.normalized();
    let dot = (a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w).abs();
    dot.is_finite() && dot >= STANDING_TRANSFORM_ROT_DOT_MIN
}

/// Apply `clone_char`'s root `Transform` `(position, rotation)`, skipping sub-mm standing idle
/// micro-steps via [`should_skip_standing_transform_write`] (`#511`/`#512`).
///
/// # Safety
/// Unity main thread only.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn apply_clone_root_transform(
    clone_char: *mut Il2CppObject,
    target_pos: NetVec3,
    target_rot: NetQuat,
    control_mode: u8,
    force_teleport: bool,
    anim_horiz_mag: f32,
    vel: NetVec3,
) {
    unsafe {
        let Some(tf) = Component::transform(clone_char) else {
            return;
        };
        let cur_pos = Transform::position(tf).map(NetVec3::from);
        let cur_rot = Transform::rotation(tf).map(NetQuat::from);
        if should_skip_standing_transform_write(
            cur_pos,
            target_pos,
            cur_rot,
            target_rot,
            control_mode,
            force_teleport,
            anim_horiz_mag,
            vel,
        ) {
            return;
        }
        let _guard = SuppressGuard::enter(SuppressCategory::Transforms);
        let _ = Transform::set_position(tf, target_pos.into());
        let _ = Transform::set_rotation(tf, target_rot.normalized().into());
    }
}

/// Align every active MagicaCloth V1 (`BaseCloth`: hair `MagicaBoneCloth` + breasts
/// `MagicaBoneSpring`) under `clone_root_go` to `TeamUpdateMode::Normal (0)` (matching `clone_anim`
/// update rate) and reset both V1 (`BaseCloth::ResetCloth` `0x19E28A0`) and V2
/// (`MagicaCloth2.MagicaCloth::ResetCloth` `0x1A1C1F0`) cloth simulations (`#510`/`#511`/`#512`).
///
/// Strictly skips any component aliased with `local_char` and skips V1 teams with `teamId < 0`
/// (preserving Magica TLSF memory safety).
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn reset_clone_cloth_physics(
    clone_root_go: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    unsafe {
        if !is_unity_object_alive(clone_root_go) {
            return 0;
        }
        let mut local_v1: HashSet<usize> = HashSet::new();
        let mut local_v2: HashSet<usize> = HashSet::new();
        if is_unity_object_alive(local_char)
            && let Some(local_go) = Component::game_object(local_char)
        {
            if local_go == clone_root_go {
                return 0;
            }
            for c in GameObject::get_components_in_children(local_go, TYPE_MAGICA_BASE_CLOTH, true)
            {
                if !c.is_null() {
                    local_v1.insert(c as usize);
                }
            }
            for c in GameObject::get_components_in_children(local_go, TYPE_MAGICA_CLOTH2, true) {
                if !c.is_null() {
                    local_v2.insert(c as usize);
                }
            }
        }

        let mut reset = 0usize;
        for c in GameObject::get_components_in_children(clone_root_go, TYPE_MAGICA_BASE_CLOTH, true)
        {
            if !is_unity_object_alive(c) || local_v1.contains(&(c as usize)) {
                continue;
            }
            // ALWAYS write `TeamUpdateMode::Normal (0)` even when `!active` or `team_id < 0` so
            // `BaseClothInit` initializes directly in `Normal` on `Start()`, and post-init
            // `BaseCloth::UpdateBlend` (`0x19E2AC0`) automatically syncs native Burst `TeamData`
            // and clears `boneUnityPhysicsList` (`#566`/`#567`).
            if read_field::<i32>(c, OFFSET_PHYSICS_TEAM_UPDATE_MODE) != TEAM_UPDATE_MODE_NORMAL {
                write_value_field::<i32>(
                    c,
                    OFFSET_PHYSICS_TEAM_UPDATE_MODE,
                    TEAM_UPDATE_MODE_NORMAL,
                );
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
            if METHOD_BASE_CLOTH_RESET_CLOTH.call0(c).is_ok() {
                reset += 1;
            }
        }

        for c in GameObject::get_components_in_children(clone_root_go, TYPE_MAGICA_CLOTH2, true) {
            if !is_unity_object_alive(c) || local_v2.contains(&(c as usize)) {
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

/// Lightweight pass ensuring every non-aliased MagicaCloth V1 `BaseCloth` component under
/// `clone_root_go` uses `TeamUpdateMode::Normal (0)` instead of `UnityPhysics (1)` (`#566`/`#567`).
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
        let mut local_v1: HashSet<usize> = HashSet::new();
        if is_unity_object_alive(local_char)
            && let Some(local_go) = Component::game_object(local_char)
        {
            if local_go == clone_root_go {
                return 0;
            }
            for c in GameObject::get_components_in_children(local_go, TYPE_MAGICA_BASE_CLOTH, true)
            {
                if !c.is_null() {
                    local_v1.insert(c as usize);
                }
            }
        }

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
        }
        updated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn magica_cloth_reset_constants_and_standing_deadzone() {
        assert_eq!(TYPE_MAGICA_BASE_CLOTH.assembly, "MagicaCloth.dll");
        assert_eq!(TYPE_MAGICA_BASE_CLOTH.typedef_index, 11957);
        assert_eq!(TYPE_MAGICA_CLOTH2.assembly, "MagicaClothV2.dll");
        assert_eq!(TYPE_MAGICA_CLOTH2.typedef_index, 14261);
        assert_eq!(OFFSET_PHYSICS_TEAM_UPDATE_MODE, 0x44);
        assert_eq!(OFFSET_PHYSICS_TEAM_TEAM_ID, 0x50);
        assert_eq!(RVA_BASE_CLOTH_RESET_CLOTH, 0x19E28A0);
        assert_eq!(RVA_MAGICA_CLOTH2_IS_VALID, 0x1A1BDA0);
        assert_eq!(RVA_MAGICA_CLOTH2_RESET_CLOTH, 0x1A1C1F0);

        let p0 = NetVec3::new(1.0, 2.0, 3.0);
        let q0 = NetQuat::IDENTITY;
        // Standing still with <4mm / <0.3 deg jitter -> skip transform write.
        assert!(should_skip_standing_transform_write(
            Some(p0),
            NetVec3::new(1.001, 2.0, 3.001),
            Some(q0),
            q0,
            0,
            false,
            0.0,
            NetVec3::ZERO,
        ));
        // Real movement (>4mm) -> write transform.
        assert!(!should_skip_standing_transform_write(
            Some(p0),
            NetVec3::new(1.02, 2.0, 3.0),
            Some(q0),
            q0,
            0,
            false,
            0.0,
            NetVec3::ZERO,
        ));
        // Force teleport or ragdoll or active walking velocity -> never skip.
        assert!(!should_skip_standing_transform_write(
            Some(p0),
            p0,
            Some(q0),
            q0,
            0,
            true,
            0.0,
            NetVec3::ZERO,
        ));
        assert!(!should_skip_standing_transform_write(
            Some(p0),
            p0,
            Some(q0),
            q0,
            1,
            false,
            0.0,
            NetVec3::ZERO,
        ));
        assert!(!should_skip_standing_transform_write(
            Some(p0),
            p0,
            Some(q0),
            q0,
            0,
            false,
            0.25,
            NetVec3::ZERO,
        ));
    }
}
