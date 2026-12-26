//! Phase 2 verified non-ICF MinHook detours (`extern "C-unwind"`) for items, containers/lockers,
//! restraints, tethers, dynamic prefab spawns, destruction, and loose physics grabs.

use crate::avatar::is_unity_object_alive;
use crate::game_sync::LocalGameEvent;
use crate::game_sync::hooks::{GameplayHookTarget, is_outbound_sync_enabled, push_local_event};
use crate::game_sync::il2cpp_ops::{
    get_component_transform, get_transform_position, get_transform_rotation, read_persistent_guid,
    read_unity_object_name,
};
use crate::game_sync::items::{normalize_prefab_name, read_canonical_prefab_name};
use crate::game_sync::methods_items::{
    METHOD_ITEM_IS_CHARACTER, generate_runtime_guid, read_managed_strings_arg, stamp_canonical_guid,
};
use crate::protocol::{NetQuat, NetVec3, PersistentGuid};
use crate::suppress::{SuppressCategory, SuppressGuard, is_suppressed};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppObject, Il2CppString as RawIl2CppString, MethodInfo};
use fots_modloader_sdk::generated::{offsets, rvas};
use fots_modloader_sdk::il2cpp::{Il2CppString, read_field};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Minimum interval between throttled `ItemRestraint::SetSecurity` packets (~5 Hz = 200 ms).
pub const SECURITY_THROTTLE_INTERVAL: Duration = Duration::from_millis(200);

/// Offset of the current `f32` value inside a 16-byte `MovingFloat` struct (`+0x0C`).
pub const OFFSET_MOVING_FLOAT_CURRENT: usize = 0x0C;

/// Offset of the target `f32` value inside a 16-byte `MovingFloat` struct (`+0x08`).
pub const OFFSET_MOVING_FLOAT_TARGET: usize = 0x08;

static ORIG_ITEM_SET_OWNER: AtomicUsize = AtomicUsize::new(0);
static ORIG_ITEM_LOCK_LOCK: AtomicUsize = AtomicUsize::new(0);
static ORIG_ITEM_RESTRAINT_SET_SECURITY: AtomicUsize = AtomicUsize::new(0);
static ORIG_ITEM_SET_QUANTITY: AtomicUsize = AtomicUsize::new(0);
static ORIG_TETHER_APPLY: AtomicUsize = AtomicUsize::new(0);
static ORIG_TETHER_CLEAR: AtomicUsize = AtomicUsize::new(0);
static ORIG_TETHER_SET_TETHER_DATA: AtomicUsize = AtomicUsize::new(0);
static ORIG_PERSISTENT_DO_DESTROY: AtomicUsize = AtomicUsize::new(0);
static ORIG_GM_INSTANTIATE_ITEM: AtomicUsize = AtomicUsize::new(0);
static ORIG_GM_INSTANTIATE_ITEM_GO: AtomicUsize = AtomicUsize::new(0);
static ORIG_GM_INSTANTIATE_PERSISTENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_ITEM_COPY: AtomicUsize = AtomicUsize::new(0);
static ORIG_ITEM_GRAB_ITEM: AtomicUsize = AtomicUsize::new(0);

static SECURITY_THROTTLE_MAP: OnceLock<Mutex<HashMap<PersistentGuid, Instant>>> = OnceLock::new();

/// Clear all cached per-restraint `ItemRestraint::set_Security` throttle timestamps
/// (called on scene load and disconnect).
pub fn clear_security_throttle_cache() {
    if let Some(map) = SECURITY_THROTTLE_MAP.get() {
        map.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

fn security_throttle_allows(guid: PersistentGuid, security: f32, now: Instant) -> bool {
    if security <= 0.0 {
        if let Some(map) = SECURITY_THROTTLE_MAP.get() {
            map.lock().unwrap_or_else(|e| e.into_inner()).remove(&guid);
        }
        return true;
    }
    let map = SECURITY_THROTTLE_MAP.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    match guard.get(&guid).copied() {
        Some(last) if now.duration_since(last) < SECURITY_THROTTLE_INTERVAL => false,
        _ => {
            guard.insert(guid, now);
            true
        }
    }
}

type FnItemSetOwner = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut Il2CppObject,
    *mut Il2CppObject,
    i32,
    i32,
    *const MethodInfo,
) -> *mut Il2CppObject;
type FnItemLockLock = unsafe extern "C-unwind" fn(*mut Il2CppObject, u8, u8, *const MethodInfo);
type FnItemRestraintSetSecurity =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, f32, *const MethodInfo);
type FnItemSetQuantity = unsafe extern "C-unwind" fn(*mut Il2CppObject, i32, *const MethodInfo);
type FnTetherApply = unsafe extern "C-unwind" fn(*mut Il2CppObject, u8, *const MethodInfo) -> u8;
type FnTetherClear = unsafe extern "C-unwind" fn(*mut Il2CppObject, *const MethodInfo);
type FnTetherSetData =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, *mut RawIl2CppString, *const MethodInfo);
type FnPersistentDoDestroy = unsafe extern "C-unwind" fn(*mut Il2CppObject, *const MethodInfo);
type FnGmInstantiateByName = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut RawIl2CppString,
    *const MethodInfo,
) -> *mut Il2CppObject;
type FnGmInstantiateByGo = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut Il2CppObject,
    *const MethodInfo,
) -> *mut Il2CppObject;
type FnItemCopy =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, u8, *const MethodInfo) -> *mut Il2CppObject;
type FnItemGrabItem =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, *mut Il2CppObject, *const MethodInfo) -> u8;

#[inline]
unsafe fn is_persistent_flag_set(obj: *mut Il2CppObject) -> bool {
    unsafe {
        if obj.is_null() {
            return false;
        }
        read_field::<u8>(obj, offsets::proto::persistent::instance::IS_PERSISTENT) != 0
    }
}

#[inline]
fn should_record_item_hook() -> bool {
    is_outbound_sync_enabled() && !is_suppressed(SuppressCategory::Items)
}

unsafe fn read_object_pos_rot(obj: *mut Il2CppObject) -> (NetVec3, NetQuat) {
    unsafe {
        if let Some(tf) = get_component_transform(obj) {
            let pos = get_transform_position(tf)
                .map(NetVec3::from)
                .unwrap_or(NetVec3::ZERO);
            let rot = get_transform_rotation(tf)
                .map(|q| NetQuat::from(q).normalized())
                .unwrap_or(NetQuat::IDENTITY);
            (pos, rot)
        } else {
            (NetVec3::ZERO, NetQuat::IDENTITY)
        }
    }
}

unsafe fn read_prefab_name(persistent: *mut Il2CppObject) -> String {
    unsafe { read_canonical_prefab_name(persistent) }
}

unsafe fn is_character_item_obj(item: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(item) {
            return false;
        }
        let Ok(boxed) = METHOD_ITEM_IS_CHARACTER.invoke_instance(item, &mut []) else {
            return false;
        };
        if boxed.is_null() {
            return false;
        }
        *((boxed as *const u8).add(core::mem::size_of::<Il2CppObject>())) != 0
    }
}

unsafe fn ensure_canonical_guid(obj: *mut Il2CppObject) -> PersistentGuid {
    unsafe {
        if let Some(existing) = read_persistent_guid(obj) {
            return existing;
        }
        let fresh = generate_runtime_guid();
        let _ = stamp_canonical_guid(obj, fresh);
        fresh
    }
}

unsafe fn emit_tether_snapshot(tether: *mut Il2CppObject, immediate: bool) {
    unsafe {
        if !should_record_item_hook() || tether.is_null() || !is_persistent_flag_set(tether) {
            return;
        }
        let Some(tether_guid) = read_persistent_guid(tether) else {
            return;
        };
        let source: *mut Il2CppObject =
            read_field(tether, offsets::proto::tether::instance::SOURCE);
        let target: *mut Il2CppObject =
            read_field(tether, offsets::proto::tether::instance::TARGET);
        let force_ragdoll =
            read_field::<u8>(tether, offsets::proto::tether::instance::FORCE_RAGDOLL) != 0;
        let active =
            read_field::<u8>(tether, offsets::proto::tether::instance::IS_TETHER_ACTIVE) != 0;
        let data_name_ptr: *mut RawIl2CppString = read_field(
            tether,
            offsets::proto::tether::instance::CURRENT_TETHER_DATA_NAME,
        );
        let tether_data_name = Il2CppString::from_raw(data_name_ptr)
            .map(|s| s.to_rust_string())
            .unwrap_or_default();
        let spring_factor: f32 = read_field(
            tether,
            offsets::proto::tether::instance::SPRING_FACTOR + OFFSET_MOVING_FLOAT_CURRENT,
        );
        let damper_factor: f32 = read_field(
            tether,
            offsets::proto::tether::instance::DAMPER_FACTOR + OFFSET_MOVING_FLOAT_CURRENT,
        );
        let min_distance_factor: f32 = read_field(
            tether,
            offsets::proto::tether::instance::MIN_DISTANCE_FACTOR + OFFSET_MOVING_FLOAT_CURRENT,
        );
        let max_distance_factor: f32 = read_field(
            tether,
            offsets::proto::tether::instance::MAX_DISTANCE_FACTOR + OFFSET_MOVING_FLOAT_CURRENT,
        );
        let source_guid = if is_unity_object_alive(source) {
            read_persistent_guid(source)
        } else {
            None
        };
        let target_guid = if is_unity_object_alive(target) {
            read_persistent_guid(target)
        } else {
            None
        };

        push_local_event(LocalGameEvent::TetherChanged {
            tether_guid,
            active,
            immediate,
            source_ptr: source as usize,
            source_guid,
            target_ptr: target as usize,
            target_guid,
            tether_data_name,
            force_ragdoll,
            spring_factor,
            damper_factor,
            min_distance_factor,
            max_distance_factor,
        });
    }
}

unsafe extern "C-unwind" fn detour_item_set_owner(
    this: *mut Il2CppObject,
    new_owner: *mut Il2CppObject,
    params: *mut Il2CppObject,
    level: i32,
    sort_type: i32,
    method: *const MethodInfo,
) -> *mut Il2CppObject {
    unsafe {
        let orig_addr = ORIG_ITEM_SET_OWNER.load(Ordering::Acquire);
        if orig_addr == 0 {
            return core::ptr::null_mut();
        }
        let orig: FnItemSetOwner = core::mem::transmute(orig_addr);

        let marked_for_destroy: u8 = if this.is_null() {
            1
        } else {
            read_field(this, offsets::proto::actor::instance::MARKED_FOR_DESTROY)
        };
        let capture = should_record_item_hook()
            && !this.is_null()
            && is_persistent_flag_set(this)
            && marked_for_destroy == 0;
        if !capture {
            let ret = orig(this, new_owner, params, level, sort_type, method);
            if !new_owner.is_null() {
                let target_item = if is_unity_object_alive(ret) {
                    ret
                } else {
                    this
                };
                let _ = crate::game_sync::hide_orphaned_locked_forms(target_item);
            }
            return ret;
        }

        let old_guid = read_persistent_guid(this);
        let old_owner: *mut Il2CppObject =
            read_field(this, offsets::proto::item::instance::CONTAINED_IN);
        let replace_prefab_obj: *mut Il2CppObject = read_field(
            this,
            offsets::proto::item::instance::REPLACE_ON_OWNER_CHANGE,
        );
        let destroy_when_unworn: u8 =
            read_field(this, offsets::proto::item::instance::DESTROY_WHEN_UNWORN);
        let will_replace = !replace_prefab_obj.is_null() && new_owner != old_owner;

        let params_vec = read_managed_strings_arg(params);
        let target_guid = if is_unity_object_alive(new_owner) {
            read_persistent_guid(new_owner)
        } else {
            None
        };

        // Suppress nested InstantiateItem + DoDestroy + recursive SetOwner during replaceOnOwnerChange
        // or destroyWhenUnworn so the transition emits a single atomic ItemOwnerSync.
        let returned = if will_replace || destroy_when_unworn != 0 {
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            orig(this, new_owner, params, level, sort_type, method)
        } else {
            orig(this, new_owner, params, level, sort_type, method)
        };

        let Some(item_guid) = old_guid else {
            return returned;
        };

        if returned.is_null() {
            if destroy_when_unworn != 0
                || !is_unity_object_alive(this)
                || read_field::<u8>(this, offsets::proto::actor::instance::MARKED_FOR_DESTROY) != 0
            {
                push_local_event(LocalGameEvent::EntityDespawned { guid: item_guid });
            }
            return returned;
        }

        let (replaced_by_guid, replaced_prefab, active_obj) =
            if !returned.is_null() && returned != this && is_unity_object_alive(returned) {
                let new_guid = ensure_canonical_guid(returned);
                let mut prefab = read_prefab_name(returned);
                if prefab.is_empty() && is_unity_object_alive(replace_prefab_obj) {
                    prefab = read_unity_object_name(replace_prefab_obj)
                        .map(|n| normalize_prefab_name(&n))
                        .unwrap_or_default();
                }
                (
                    Some(new_guid),
                    (!prefab.is_empty()).then_some(prefab),
                    returned,
                )
            } else {
                (None, None, this)
            };

        // When `destroyWhenUnworn` fired inside our `SuppressGuard`, `orig` may still return `this`
        // with `markedForDestroy == 1`. Emit `EntityDespawned` instead of a stale `ItemOwnerChanged`.
        if !is_unity_object_alive(active_obj)
            || read_field::<u8>(
                active_obj,
                offsets::proto::actor::instance::MARKED_FOR_DESTROY,
            ) != 0
        {
            push_local_event(LocalGameEvent::EntityDespawned { guid: item_guid });
            return returned;
        }

        let (drop_pos, drop_rot) = if new_owner.is_null() && is_unity_object_alive(active_obj) {
            let (p, r) = read_object_pos_rot(active_obj);
            (Some(p), Some(r))
        } else {
            (None, None)
        };

        if !new_owner.is_null() {
            let _ = crate::game_sync::hide_orphaned_locked_forms(active_obj);
        }

        push_local_event(LocalGameEvent::ItemOwnerChanged {
            item_guid,
            old_owner_ptr: old_owner as usize,
            target_ptr: new_owner as usize,
            target_guid,
            params: params_vec,
            level,
            sort_type,
            drop_pos,
            drop_rot,
            replaced_by_guid,
            replaced_prefab,
            active_obj_ptr: active_obj as usize,
        });

        returned
    }
}

unsafe extern "C-unwind" fn detour_item_lock_lock(
    this: *mut Il2CppObject,
    locked: u8,
    with_sound: u8,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_ITEM_LOCK_LOCK.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnItemLockLock = core::mem::transmute(orig_addr);
            orig(this, locked, with_sound, method);
        }
        if !this.is_null() {
            let item_ptr: *mut Il2CppObject =
                read_field(this, offsets::proto::item_extension::instance::ITEM);
            if !item_ptr.is_null() {
                let _ = crate::game_sync::hide_orphaned_locked_forms(item_ptr);
            }
            if should_record_item_hook()
                && !item_ptr.is_null()
                && is_persistent_flag_set(item_ptr)
                && let Some(item_guid) = read_persistent_guid(item_ptr)
            {
                let actual_locked =
                    read_field::<u8>(this, offsets::proto::item_lock::instance::LOCKED) != 0;
                push_local_event(LocalGameEvent::ItemLockChanged {
                    item_guid,
                    locked: actual_locked,
                    with_sound: with_sound != 0,
                });
            }
        }
    }
}

unsafe extern "C-unwind" fn detour_item_restraint_set_security(
    this: *mut Il2CppObject,
    security: f32,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_ITEM_RESTRAINT_SET_SECURITY.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnItemRestraintSetSecurity = core::mem::transmute(orig_addr);
            orig(this, security, method);
        }
        if should_record_item_hook() && !this.is_null() {
            let item_ptr: *mut Il2CppObject =
                read_field(this, offsets::proto::item_extension::instance::ITEM);
            if !item_ptr.is_null()
                && is_persistent_flag_set(item_ptr)
                && let Some(item_guid) = read_persistent_guid(item_ptr)
            {
                let actual_sec: f32 =
                    read_field(this, offsets::proto::item_restraint::instance::SECURITY);
                if security_throttle_allows(item_guid, actual_sec, Instant::now()) {
                    let seq_idx: i32 = read_field(
                        this,
                        offsets::proto::item_restraint::instance::CURRENT_SEQUENCE_INDEX,
                    );
                    push_local_event(LocalGameEvent::ItemSecurityChanged {
                        item_guid,
                        security: actual_sec,
                        sequence_index: seq_idx,
                    });
                }
            }
        }
    }
}

unsafe extern "C-unwind" fn detour_item_set_quantity(
    this: *mut Il2CppObject,
    qty: i32,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_ITEM_SET_QUANTITY.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnItemSetQuantity = core::mem::transmute(orig_addr);
            orig(this, qty, method);
        }
        if should_record_item_hook()
            && is_unity_object_alive(this)
            && is_persistent_flag_set(this)
            && read_field::<u8>(this, offsets::proto::actor::instance::MARKED_FOR_DESTROY) == 0
            && let Some(item_guid) = read_persistent_guid(this)
        {
            let actual_qty: i32 = read_field(this, offsets::proto::item::instance::QUANTITY);
            push_local_event(LocalGameEvent::ItemQuantityChanged {
                item_guid,
                quantity: actual_qty,
            });
        }
    }
}

unsafe extern "C-unwind" fn detour_tether_apply(
    this: *mut Il2CppObject,
    immediate: u8,
    method: *const MethodInfo,
) -> u8 {
    unsafe {
        let orig_addr = ORIG_TETHER_APPLY.load(Ordering::Acquire);
        if orig_addr == 0 {
            return 0;
        }
        let orig: FnTetherApply = core::mem::transmute(orig_addr);
        // Suppress internal Tether::Clear called by Tether::Apply so we never emit a spurious
        // active=false packet before the authoritative active=true snapshot.
        let ok = {
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            orig(this, immediate, method)
        };
        if ok != 0 {
            emit_tether_snapshot(this, immediate != 0);
        }
        ok
    }
}

unsafe extern "C-unwind" fn detour_tether_clear(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_TETHER_CLEAR.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnTetherClear = core::mem::transmute(orig_addr);
            orig(this, method);
        }
        emit_tether_snapshot(this, false);
    }
}

unsafe extern "C-unwind" fn detour_tether_set_data(
    this: *mut Il2CppObject,
    data_name: *mut RawIl2CppString,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_TETHER_SET_TETHER_DATA.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnTetherSetData = core::mem::transmute(orig_addr);
            // Suppress internal Tether::Clear / Tether::Apply triggered inside SetTetherData.
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            orig(this, data_name, method);
        }
        emit_tether_snapshot(this, false);
    }
}

unsafe extern "C-unwind" fn detour_persistent_do_destroy(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) {
    unsafe {
        let captured_guid =
            if should_record_item_hook() && !this.is_null() && is_persistent_flag_set(this) {
                read_persistent_guid(this)
            } else {
                None
            };

        let orig_addr = ORIG_PERSISTENT_DO_DESTROY.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnPersistentDoDestroy = core::mem::transmute(orig_addr);
            orig(this, method);
        }

        if let Some(guid) = captured_guid {
            push_local_event(LocalGameEvent::EntityDespawned { guid });
        }
    }
}

unsafe fn handle_gm_instantiate_by_name(
    orig_addr: usize,
    is_item: bool,
    this: *mut Il2CppObject,
    prefab_name_ptr: *mut RawIl2CppString,
    method: *const MethodInfo,
) -> *mut Il2CppObject {
    unsafe {
        if orig_addr == 0 {
            return core::ptr::null_mut();
        }
        let orig: FnGmInstantiateByName = core::mem::transmute(orig_addr);
        let capture = should_record_item_hook();
        // Suppress nested InstantiateItem(GameObject) / Item::Copy calls during InstantiateItem(string)
        // so only a single canonical EntitySpawned event is emitted.
        let spawned = if capture {
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            orig(this, prefab_name_ptr, method)
        } else {
            orig(this, prefab_name_ptr, method)
        };
        if capture && is_unity_object_alive(spawned) && is_persistent_flag_set(spawned) {
            let guid = ensure_canonical_guid(spawned);
            let prefab = Il2CppString::from_raw(prefab_name_ptr)
                .map(|s| normalize_prefab_name(&s.to_rust_string()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| read_prefab_name(spawned));
            if !prefab.is_empty() {
                let (pos, rot) = read_object_pos_rot(spawned);
                let quantity = is_item
                    .then(|| read_field::<i32>(spawned, offsets::proto::item::instance::QUANTITY));
                push_local_event(LocalGameEvent::EntitySpawned {
                    guid,
                    prefab,
                    is_item,
                    pos,
                    rot,
                    quantity,
                    obj_ptr: spawned as usize,
                });
            }
        }
        spawned
    }
}

unsafe fn emit_non_repo_item_spawn(spawned: *mut Il2CppObject) {
    unsafe {
        if !is_unity_object_alive(spawned) || is_character_item_obj(spawned) {
            return;
        }
        // Skip hidden non-inventory body/hair attachments (e.g. ItemKit::Unpack hair/brows/lashes).
        // Do NOT reject `isPersistent == 0` here: `spawner-rs` sets `IS_PERSISTENT = 1` and final
        // `target_pos` right after `InstantiateItem(GameObject)` / `Item::Copy` returns; we re-check
        // `isPersistent`, canonical `prefabName`, and final world pose during main-thread drain.
        if read_field::<u8>(spawned, offsets::proto::item::instance::DISPLAYED_ON_SCREEN) == 0 {
            return;
        }
        let prefab = read_prefab_name(spawned);
        if prefab.is_empty() {
            return;
        }
        let guid = ensure_canonical_guid(spawned);
        let (pos, rot) = read_object_pos_rot(spawned);
        let quantity = Some(read_field::<i32>(
            spawned,
            offsets::proto::item::instance::QUANTITY,
        ));
        push_local_event(LocalGameEvent::EntitySpawned {
            guid,
            prefab,
            is_item: true,
            pos,
            rot,
            quantity,
            obj_ptr: spawned as usize,
        });
    }
}

unsafe extern "C-unwind" fn detour_gm_instantiate_item_go(
    this: *mut Il2CppObject,
    prefab_go: *mut Il2CppObject,
    method: *const MethodInfo,
) -> *mut Il2CppObject {
    unsafe {
        let orig_addr = ORIG_GM_INSTANTIATE_ITEM_GO.load(Ordering::Acquire);
        if orig_addr == 0 {
            return core::ptr::null_mut();
        }
        let orig: FnGmInstantiateByGo = core::mem::transmute(orig_addr);
        let capture = should_record_item_hook();
        let spawned = if capture {
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            orig(this, prefab_go, method)
        } else {
            orig(this, prefab_go, method)
        };
        if capture {
            emit_non_repo_item_spawn(spawned);
        }
        spawned
    }
}

unsafe extern "C-unwind" fn detour_item_copy(
    this: *mut Il2CppObject,
    keep_parent: u8,
    method: *const MethodInfo,
) -> *mut Il2CppObject {
    unsafe {
        let orig_addr = ORIG_ITEM_COPY.load(Ordering::Acquire);
        if orig_addr == 0 {
            return core::ptr::null_mut();
        }
        let orig: FnItemCopy = core::mem::transmute(orig_addr);
        let capture = should_record_item_hook();
        let spawned = if capture {
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            orig(this, keep_parent, method)
        } else {
            orig(this, keep_parent, method)
        };
        if capture {
            emit_non_repo_item_spawn(spawned);
        }
        spawned
    }
}

unsafe extern "C-unwind" fn detour_gm_instantiate_item(
    this: *mut Il2CppObject,
    prefab_name: *mut RawIl2CppString,
    method: *const MethodInfo,
) -> *mut Il2CppObject {
    unsafe {
        handle_gm_instantiate_by_name(
            ORIG_GM_INSTANTIATE_ITEM.load(Ordering::Acquire),
            true,
            this,
            prefab_name,
            method,
        )
    }
}

unsafe extern "C-unwind" fn detour_gm_instantiate_persistent(
    this: *mut Il2CppObject,
    prefab_name: *mut RawIl2CppString,
    method: *const MethodInfo,
) -> *mut Il2CppObject {
    unsafe {
        handle_gm_instantiate_by_name(
            ORIG_GM_INSTANTIATE_PERSISTENT.load(Ordering::Acquire),
            false,
            this,
            prefab_name,
            method,
        )
    }
}

unsafe extern "C-unwind" fn detour_item_grab_item(
    this: *mut Il2CppObject,
    op: *mut Il2CppObject,
    method: *const MethodInfo,
) -> u8 {
    unsafe {
        let orig_addr = ORIG_ITEM_GRAB_ITEM.load(Ordering::Acquire);
        if orig_addr == 0 {
            return 0;
        }
        let orig: FnItemGrabItem = core::mem::transmute(orig_addr);
        let ok = orig(this, op, method);
        if ok != 0 && should_record_item_hook() && !this.is_null() && is_persistent_flag_set(this) {
            let contained_in: *mut Il2CppObject =
                read_field(this, offsets::proto::item::instance::CONTAINED_IN);
            if contained_in.is_null()
                && let Some(item_guid) = read_persistent_guid(this)
            {
                push_local_event(LocalGameEvent::LooseItemGrabbed { item_guid });
            }
        }
        ok
    }
}

pub(crate) fn phase2_hook_targets() -> [GameplayHookTarget; 13] {
    [
        (
            "Item::SetOwner",
            rvas::proto::item::SET_OWNER,
            detour_item_set_owner as *mut c_void,
            &ORIG_ITEM_SET_OWNER,
        ),
        (
            "ItemLock::Lock",
            rvas::proto::item_lock::LOCK,
            detour_item_lock_lock as *mut c_void,
            &ORIG_ITEM_LOCK_LOCK,
        ),
        (
            "ItemRestraint::SetSecurity",
            rvas::proto::item_restraint::SET_SECURITY,
            detour_item_restraint_set_security as *mut c_void,
            &ORIG_ITEM_RESTRAINT_SET_SECURITY,
        ),
        (
            "Item::SetQuantity",
            rvas::proto::item::SET_QUANTITY,
            detour_item_set_quantity as *mut c_void,
            &ORIG_ITEM_SET_QUANTITY,
        ),
        (
            "Tether::Apply",
            rvas::proto::tether::APPLY,
            detour_tether_apply as *mut c_void,
            &ORIG_TETHER_APPLY,
        ),
        (
            "Tether::Clear",
            rvas::proto::tether::CLEAR,
            detour_tether_clear as *mut c_void,
            &ORIG_TETHER_CLEAR,
        ),
        (
            "Tether::SetTetherData",
            rvas::proto::tether::SET_TETHER_DATA_A2_2,
            detour_tether_set_data as *mut c_void,
            &ORIG_TETHER_SET_TETHER_DATA,
        ),
        (
            "Persistent::DoDestroy",
            rvas::proto::persistent::DO_DESTROY,
            detour_persistent_do_destroy as *mut c_void,
            &ORIG_PERSISTENT_DO_DESTROY,
        ),
        (
            "GameManager::InstantiateItem(string)",
            rvas::proto::game_manager::INSTANTIATE_ITEM_A2,
            detour_gm_instantiate_item as *mut c_void,
            &ORIG_GM_INSTANTIATE_ITEM,
        ),
        (
            "GameManager::InstantiateItem(GameObject)",
            rvas::proto::game_manager::INSTANTIATE_ITEM_A2_2,
            detour_gm_instantiate_item_go as *mut c_void,
            &ORIG_GM_INSTANTIATE_ITEM_GO,
        ),
        (
            "GameManager::InstantiatePersistent(string)",
            rvas::proto::game_manager::INSTANTIATE_PERSISTENT,
            detour_gm_instantiate_persistent as *mut c_void,
            &ORIG_GM_INSTANTIATE_PERSISTENT,
        ),
        (
            "Item::Copy(bool)",
            rvas::proto::item::COPY,
            detour_item_copy as *mut c_void,
            &ORIG_ITEM_COPY,
        ),
        (
            "Item::GrabItem",
            rvas::proto::item::GRAB_ITEM,
            detour_item_grab_item as *mut c_void,
            &ORIG_ITEM_GRAB_ITEM,
        ),
    ]
}
