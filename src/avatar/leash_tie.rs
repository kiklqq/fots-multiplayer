//! World-operable `"Tie Leash Here"` ActionWheel injection and `Collider::ClosestPointOnBounds`
//! anchor resolution (`#459`, `#567`).

use crate::avatar::hair::clone_unity_object;
use crate::avatar::is_protected_avatar_ptr;
use crate::avatar::leash::{
    LABEL_MP_TIE_LEASH_HERE_WORLD, MP_CMD_TIE_LEASH_HERE, PRIORITY_MP_TIE_LEASH_HERE,
    resolve_local_right_hand_world_pos,
};
use crate::avatar::leash_walk::{sanitize_peer_hand_tie_pos, select_world_tie_anchor};
use crate::avatar::peer_actions::{
    OFFSET_OP_TMPL_COMMAND, OFFSET_OPERABLE_CACHED_COMMANDS, OFFSET_OPERABLE_OPERATIONS,
    OFFSET_OPERABLE_OPERATIONS_ORIG, TYPE_OPERATION_TEMPLATE, configure_cloned_operation_template,
};
use crate::game_sync::METHOD_OBJECT_DONT_DESTROY_ON_LOAD;
use crate::protocol::NetVec3;
use core::ffi::c_void;
use core::mem::size_of;
use fots_modloader_il2cpp::{
    Il2CppApi, Il2CppArrayHeader, Il2CppObject, Il2CppString as RawIl2CppString, Vector3,
};
use fots_modloader_sdk::generated::{TypeMeta, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, GcHandle, Il2CppArray, Il2CppList, invoke_dynamic_instance, read_field,
    read_il2cpp_string, read_string_field, resolve_class, unbox_value, write_ref_field,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    Component, GameObject, Resources, Transform, create_il2cpp_string, is_unity_object_alive,
};
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

/// Verified `UnityEngine.Collider` metadata & RVAs (`dump.cs`, TypeDefIndex 16825).
pub const TYPE_UNITY_COLLIDER_LEASH: TypeMeta = TypeMeta {
    assembly: "UnityEngine.PhysicsModule.dll",
    namespace: "UnityEngine",
    name: "Collider",
    typedef_index: 16825,
};
pub const RVA_COLLIDER_GET_ENABLED: usize = 0x2B94490;
pub const RVA_COLLIDER_GET_IS_TRIGGER: usize = 0x2B944D0;
pub const RVA_COLLIDER_CLOSEST_POINT_ON_BOUNDS: usize = 0x2B93F70;

static METHOD_COLLIDER_GET_ENABLED: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_COLLIDER_LEASH,
    b"get_enabled\0",
    0,
    RVA_COLLIDER_GET_ENABLED,
    "UnityEngine.Collider::get_enabled",
);
static METHOD_COLLIDER_GET_IS_TRIGGER: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_COLLIDER_LEASH,
    b"get_isTrigger\0",
    0,
    RVA_COLLIDER_GET_IS_TRIGGER,
    "UnityEngine.Collider::get_isTrigger",
);
static METHOD_COLLIDER_CLOSEST_POINT_ON_BOUNDS: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_COLLIDER_LEASH,
    b"ClosestPointOnBounds\0",
    1,
    RVA_COLLIDER_CLOSEST_POINT_ON_BOUNDS,
    "UnityEngine.Collider::ClosestPointOnBounds",
);

/// Resolve the cleanest world-space `"Tie Leash Here"` anchor point on a non-character `Operable`
/// using its child `Collider::ClosestPointOnBounds(hand_pos)` (preferring solid enabled colliders
/// before triggers, falling back to a hand-height clamped operable vector, `#567`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn resolve_world_operable_tie_pos(
    local_char: *mut Il2CppObject,
    operable: *mut Il2CppObject,
    max_dist_m: f32,
) -> NetVec3 {
    unsafe {
        let foot = is_unity_object_alive(local_char)
            .then(|| Component::transform(local_char))
            .flatten()
            .and_then(|tf| Transform::position(tf).map(NetVec3::from));
        let hand = resolve_local_right_hand_world_pos(local_char)
            .unwrap_or_else(|| sanitize_peer_hand_tie_pos(None, foot));
        let fallback_op = is_unity_object_alive(operable)
            .then(|| Component::transform(operable))
            .flatten()
            .and_then(|tf| Transform::position(tf).map(NetVec3::from));

        let mut solid_pts: Vec<NetVec3> = Vec::new();
        let mut trigger_pts: Vec<NetVec3> = Vec::new();
        if is_unity_object_alive(operable)
            && let Some(op_go) = Component::game_object(operable)
        {
            for col in
                GameObject::get_components_in_children(op_go, TYPE_UNITY_COLLIDER_LEASH, false)
            {
                if !is_unity_object_alive(col) {
                    continue;
                }
                let enabled = METHOD_COLLIDER_GET_ENABLED
                    .call0_unbox::<u8>(col)
                    .is_ok_and(|v| v != 0);
                if !enabled {
                    continue;
                }
                let is_trigger = METHOD_COLLIDER_GET_IS_TRIGGER
                    .call0_unbox::<u8>(col)
                    .is_ok_and(|v| v != 0);
                let mut hand_v: Vector3 = hand.into();
                if let Ok(boxed) = METHOD_COLLIDER_CLOSEST_POINT_ON_BOUNDS.call1(col, &mut hand_v)
                    && let Some(pt) = unbox_value::<Vector3>(boxed).map(NetVec3::from)
                {
                    if is_trigger {
                        trigger_pts.push(pt);
                    } else {
                        solid_pts.push(pt);
                    }
                }
            }
        }

        let candidates = if !solid_pts.is_empty() {
            solid_pts.as_slice()
        } else {
            trigger_pts.as_slice()
        };
        select_world_tie_anchor(hand, foot.map(|f| f.y), candidates, fallback_op, max_dist_m)
    }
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
    unsafe {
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
        if proto.is_null()
            && let Ok(all_ops) = Resources::find_objects_of_type_all(TYPE_OPERATION_TEMPLATE)
        {
            proto = all_ops
                .into_iter()
                .find(|&p| is_unity_object_alive(p))
                .unwrap_or(core::ptr::null_mut());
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
}

/// Ensure a non-character world `Proto.Operable` (bed, chair, locker, door, railing, etc.) carries
/// the shared `"Tie Leash Here"` (`mp_tie_leash_here`, priority `14`) ActionWheel operation once,
/// with an O(1) `HashSet<usize>` fast path cleared on reload (`#459`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Operable`.
pub unsafe fn ensure_world_operable_tie_leash_op(operable: *mut Il2CppObject) {
    unsafe {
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
        if let Ok(char_cls) = resolve_class(types::proto::CHARACTER)
            && (*operable).klass == char_cls
        {
            return;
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

        let mut cmds_list: *mut Il2CppObject =
            read_field(operable, OFFSET_OPERABLE_CACHED_COMMANDS);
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
            let has_cmd =
                Il2CppList::<*mut RawIl2CppString>::from_raw(cmds_list).is_some_and(|l| {
                    l.as_slice().iter().any(|&raw| {
                        read_il2cpp_string(raw)
                            .is_some_and(|s| s.eq_ignore_ascii_case(MP_CMD_TIE_LEASH_HERE))
                    })
                });
            if !has_cmd && let Ok(cmd_str) = create_il2cpp_string(MP_CMD_TIE_LEASH_HERE) {
                let _ = invoke_dynamic_instance(
                    cmds_list,
                    b"Add\0",
                    1,
                    &mut il2cpp_args![cmd_str],
                    "List<string>::Add",
                );
            }
        }

        world_tie_leash_tagged()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key);
    }
}
