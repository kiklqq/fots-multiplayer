//! Canonical prefab name normalization, non-Repository template lookup, and deferred live
//! spawn/drop state sampling for Phase 2 item synchronization.

use crate::avatar::is_unity_object_alive;
use crate::game_sync::il2cpp_ops::{
    find_objects_of_type_all, get_component_game_object, get_component_transform,
    get_transform_position, get_transform_rotation, read_persistent_guid, read_unity_object_name,
};
use crate::game_sync::methods_items::{
    METHOD_ITEM_IS_CHARACTER, METHOD_OPERABLE_GET_SHORT_NAME, METHOD_PERSISTENT_GET_PREFAB_NAME,
    game_object_scene_handle, lookup_actor_by_guid,
};
use crate::protocol::{NetQuat, NetVec3, PersistentGuid};
use core::mem::size_of;
use fots_modloader_il2cpp::{Il2CppObject, Il2CppString as RawIl2CppString};
use fots_modloader_sdk::generated::{offsets, types};
use fots_modloader_sdk::il2cpp::{Il2CppArray, Il2CppString, Il2CppType, read_field};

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

/// Strip whitespace and any repeated trailing Unity `"(Clone)"` / `" (Clone)"` suffixes so
/// spawned/cloned object names resolve consistently across Host and Client.
pub fn normalize_prefab_name(raw: &str) -> String {
    let mut s = raw.trim();
    while let Some(stripped) = s
        .strip_suffix(" (Clone)")
        .or_else(|| s.strip_suffix("(Clone)"))
    {
        s = stripped.trim();
    }
    s.to_string()
}

/// Canonical ASCII-alphanumeric lowercase key (e.g. `"body_harness"`, `"BodyHarness(Clone)"`,
/// and `"Body harness"` all collapse to `"bodyharness"`).
pub fn canonical_item_key(raw: &str) -> String {
    normalize_prefab_name(raw)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Score how well `candidate` matches `needle` after stripping `"(Clone)"` suffixes.
///
/// Returns `Some(100)` for an exact case-insensitive normalized match, `Some(60)` for a
/// canonical alphanumeric match (`"body_harness"` <-> `"BodyHarness"`), or `None`.
pub fn prefab_names_match(candidate: &str, needle: &str) -> Option<i32> {
    let norm_cand = normalize_prefab_name(candidate);
    let norm_needle = normalize_prefab_name(needle);
    if norm_cand.is_empty() || norm_needle.is_empty() {
        return None;
    }
    if norm_cand.eq_ignore_ascii_case(&norm_needle) {
        return Some(100);
    }
    let key_cand = canonical_item_key(&norm_cand);
    let key_needle = canonical_item_key(&norm_needle);
    if !key_cand.is_empty() && key_cand == key_needle {
        return Some(60);
    }
    None
}

pub(crate) unsafe fn read_item_prefab_field(item: *mut Il2CppObject) -> Option<String> {
    unsafe {
        let raw: *mut RawIl2CppString =
            read_field(item, offsets::proto::persistent::instance::PREFAB_NAME);
        Il2CppString::from_raw(raw)
            .map(|s| normalize_prefab_name(&s.to_rust_string()))
            .filter(|s| !s.is_empty())
    }
}

unsafe fn read_actor_name_field(item: *mut Il2CppObject) -> Option<String> {
    unsafe {
        let raw: *mut RawIl2CppString = read_field(item, offsets::proto::actor::instance::NAME);
        Il2CppString::from_raw(raw)
            .map(|s| normalize_prefab_name(&s.to_rust_string()))
            .filter(|s| !s.is_empty())
    }
}

unsafe fn read_persistent_get_prefab_name(persistent: *mut Il2CppObject) -> Option<String> {
    unsafe {
        let raw = METHOD_PERSISTENT_GET_PREFAB_NAME
            .invoke_instance(persistent, &mut [])
            .ok()?;
        Il2CppString::from_raw(raw as *mut RawIl2CppString)
            .map(|s| normalize_prefab_name(&s.to_rust_string()))
            .filter(|s| !s.is_empty())
    }
}

unsafe fn read_operable_short_name(item: *mut Il2CppObject) -> Option<String> {
    unsafe {
        let raw = METHOD_OPERABLE_GET_SHORT_NAME
            .invoke_instance(item, &mut [])
            .ok()?;
        Il2CppString::from_raw(raw as *mut RawIl2CppString)
            .map(|s| normalize_prefab_name(&s.to_rust_string()))
            .filter(|s| !s.is_empty())
    }
}

/// Resolve the cleanest canonical prefab identifier for `persistent` (`Persistent::get_PrefabName`,
/// `Persistent.prefabName`, or `UnityEngine.Object.name`), always stripped of `"(Clone)"`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Persistent` pointer.
pub unsafe fn read_canonical_prefab_name(persistent: *mut Il2CppObject) -> String {
    unsafe {
        if !is_unity_object_alive(persistent) {
            return String::new();
        }
        if let Some(s) = read_persistent_get_prefab_name(persistent) {
            return s;
        }
        if let Some(s) = read_item_prefab_field(persistent) {
            return s;
        }
        read_unity_object_name(persistent)
            .map(|n| normalize_prefab_name(&n))
            .unwrap_or_default()
    }
}

/// Post-spawn live metadata re-sampled on the main thread after `spawner-rs` / game code finishes
/// setting `isPersistent`, `prefabName`, and final spawn position.
#[derive(Debug, Clone)]
pub struct LiveSpawnState {
    pub is_persistent: bool,
    pub marked_for_destroy: bool,
    pub is_loose: bool,
    pub prefab: String,
    pub pos: NetVec3,
    pub rot: NetQuat,
}

unsafe fn resolve_live_persistent(
    guid: PersistentGuid,
    obj_ptr: usize,
) -> Option<*mut Il2CppObject> {
    unsafe {
        if let Some(found) = lookup_actor_by_guid(guid) {
            return Some(found);
        }
        if obj_ptr != 0 {
            let ptr = obj_ptr as *mut Il2CppObject;
            if is_unity_object_alive(ptr) && read_persistent_guid(ptr) == Some(guid) {
                return Some(ptr);
            }
        }
        None
    }
}

/// Re-sample a newly spawned object's live `isPersistent`, `markedForDestroy`, canonical prefab
/// name, and post-positioning world transform on the main thread.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn resolve_live_spawn_state(
    guid: PersistentGuid,
    obj_ptr: usize,
    is_item: bool,
) -> Option<LiveSpawnState> {
    unsafe {
        let obj = resolve_live_persistent(guid, obj_ptr)?;
        let is_persistent =
            read_field::<u8>(obj, offsets::proto::persistent::instance::IS_PERSISTENT) != 0;
        let marked_for_destroy = if is_item {
            read_field::<u8>(obj, offsets::proto::actor::instance::MARKED_FOR_DESTROY) != 0
        } else {
            false
        };
        let is_loose = if is_item {
            read_field::<*mut Il2CppObject>(obj, offsets::proto::item::instance::CONTAINED_IN)
                .is_null()
        } else {
            false
        };
        let prefab = read_canonical_prefab_name(obj);
        let (pos, rot) = if let Some(tf) = get_component_transform(obj) {
            let p = get_transform_position(tf)
                .map(NetVec3::from)
                .unwrap_or(NetVec3::ZERO);
            let r = get_transform_rotation(tf)
                .map(|q| NetQuat::from(q).normalized())
                .unwrap_or(NetQuat::IDENTITY);
            (p, r)
        } else {
            (NetVec3::ZERO, NetQuat::IDENTITY)
        };
        Some(LiveSpawnState {
            is_persistent,
            marked_for_destroy,
            is_loose,
            prefab,
            pos,
            rot,
        })
    }
}

/// Re-sample a freshly dropped item's world `(pos, rot)` on the main thread AFTER
/// `Proto.Item::ExecuteOperation("drop")` finishes calling `Item::Drop(actor)`.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn resolve_live_drop_pose(
    guid: PersistentGuid,
    active_obj_ptr: usize,
) -> Option<(NetVec3, NetQuat)> {
    unsafe {
        let obj = resolve_live_persistent(guid, active_obj_ptr)?;
        if read_field::<u8>(obj, offsets::proto::actor::instance::MARKED_FOR_DESTROY) != 0 {
            return None;
        }
        let tf = get_component_transform(obj)?;
        let pos: NetVec3 = get_transform_position(tf)?.into();
        if !(pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite()) {
            return None;
        }
        let rot = get_transform_rotation(tf)
            .map(|q| NetQuat::from(q).normalized())
            .unwrap_or(NetQuat::IDENTITY);
        Some((pos, rot))
    }
}

/// Locate the cleanest loaded `Proto.Item` matching `prefab_name` via
/// `Resources.FindObjectsOfTypeAll<Proto.Item>()`, preferring pure prefab assets (`scene == 0`),
/// then detached scene items (`containedIn == null`), then live worn instances.
pub(crate) unsafe fn find_item_template_by_prefab(prefab_name: &str) -> Option<*mut Il2CppObject> {
    unsafe {
        let needle = normalize_prefab_name(prefab_name);
        if needle.is_empty() {
            return None;
        }
        let item_ty = Il2CppType::of_meta(types::proto::ITEM).ok()?;
        let arr_ptr = find_objects_of_type_all(item_ty).ok()?;
        let arr = Il2CppArray::<*mut Il2CppObject>::from_raw(arr_ptr)?;

        let score_template = |cand: *mut Il2CppObject, base_score: i32| -> i32 {
            let mut score = base_score;
            if let Some(go) = get_component_game_object(cand)
                && game_object_scene_handle(go) == 0
            {
                score += 200;
            }
            let contained_in: *mut Il2CppObject =
                read_field(cand, offsets::proto::item::instance::CONTAINED_IN);
            if contained_in.is_null() {
                score += 100;
            }
            if read_field::<u8>(cand, offsets::proto::item::instance::DISPLAYED_ON_SCREEN) != 0 {
                score += 10;
            }
            score
        };

        // Pass 1: fast field + Unity Object.name scan (handles prefabName, Actor.name, Object.name,
        // repeated "(Clone)" suffixes, and underscore/CamelCase equivalence like body_harness <-> BodyHarness).
        let mut best: Option<(i32, *mut Il2CppObject)> = None;
        for &cand in arr.as_slice() {
            if !is_unity_object_alive(cand)
                || read_field::<u8>(cand, offsets::proto::actor::instance::MARKED_FOR_DESTROY) != 0
                || is_character_item(cand)
            {
                continue;
            }
            let base_score = read_item_prefab_field(cand)
                .and_then(|p| prefab_names_match(&p, &needle).map(|s| s + 20))
                .or_else(|| {
                    read_actor_name_field(cand)
                        .and_then(|a| prefab_names_match(&a, &needle).map(|s| s + 10))
                })
                .or_else(|| {
                    read_unity_object_name(cand).and_then(|n| prefab_names_match(&n, &needle))
                });
            let Some(base) = base_score else {
                continue;
            };
            let score = score_template(cand, base);
            if best.is_none_or(|(b, _)| score > b) {
                best = Some((score, cand));
                if score >= 430 {
                    return Some(cand);
                }
            }
        }
        if let Some((_, ptr)) = best {
            return Some(ptr);
        }

        // Pass 2: fallback invoking Persistent::get_PrefabName() and Operable::get_ShortName().
        for &cand in arr.as_slice() {
            if !is_unity_object_alive(cand)
                || read_field::<u8>(cand, offsets::proto::actor::instance::MARKED_FOR_DESTROY) != 0
                || is_character_item(cand)
            {
                continue;
            }
            let base_score = read_persistent_get_prefab_name(cand)
                .and_then(|p| prefab_names_match(&p, &needle).map(|s| s + 15))
                .or_else(|| {
                    read_operable_short_name(cand)
                        .and_then(|s| prefab_names_match(&s, &needle).map(|sc| sc - 10))
                });
            let Some(base) = base_score else {
                continue;
            };
            let score = score_template(cand, base);
            if best.is_none_or(|(b, _)| score > b) {
                best = Some((score, cand));
            }
        }
        best.map(|(_, ptr)| ptr)
    }
}
