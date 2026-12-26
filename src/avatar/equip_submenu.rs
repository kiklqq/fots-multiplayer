//! Native `ActionWheel` submenu support for `"Put on"` (`mp_equip_held` / `mp_equip_held_opt`,
//! `#386` / `#387`):
//! - Pre-allocates a GcHandle-rooted pool of 8 reusable child `OperationTemplate`s per cloned
//!   remote avatar during `inject_custom_peer_operations`.
//! - On every `Character::CalculateListOfOperations` (`0x724D40`) hover over a remote clone,
//!   recursively collects all wear `"add"` options from the local player's held wearable item:
//!   - `0` options: clears `mp_equip_held.children` and restores default `"Put on"` state.
//!   - `1` option: clears `mp_equip_held.children` and copies `label`/`icon`/`param` directly onto
//!     `mp_equip_held` for 1-click instant equip.
//!   - `2+` options: populates `mp_equip_held.children (+0x50)` with up to 8 pooled child templates
//!     carrying each option's exact vanilla `label`, `icon`, `priority`, and `param`, letting
//!     vanilla `UIManager::ActionWheelExecuteCurrentAction` open the native submenu automatically!

use crate::avatar::clone_guards::OFFSET_LIST_SIZE;
use crate::avatar::clone_traits::allocate_empty_string_array;
use crate::avatar::devices::{is_bio_injector_prefab, is_remote_controller_prefab};
use crate::avatar::hair::clone_unity_object;
use crate::avatar::peer_actions::{
    configure_cloned_operation_template, LABEL_MP_EQUIP_HELD, OFFSET_OPERABLE_OPERATIONS,
    OFFSET_OP_TMPL_ALLOW_EQUIVALENTS, OFFSET_OP_TMPL_CHILDREN, OFFSET_OP_TMPL_COMMAND,
    OFFSET_OP_TMPL_LABEL, OFFSET_OP_TMPL_PARAM, OFFSET_OP_TMPL_PREFERRED_INDEX,
    OFFSET_OP_TMPL_PRIORITY, PRIORITY_MP_EQUIP_HELD,
};
use crate::avatar::skin::strip_clone_suffix;
use crate::game_sync::hooks_anim::{
    is_non_wear_param, OFFSET_CHARACTER_OP_LEFT_HAND, OFFSET_CHARACTER_OP_RIGHT_HAND,
    OFFSET_ITEM_ATTACHMENT_TEMPLATES, RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
};
use crate::game_sync::methods_items::{build_managed_string_array, read_managed_strings_arg};
use crate::plugin::log_warn_host;
use core::ffi::c_void;
use fots_modloader_il2cpp::Il2CppObject;
use fots_modloader_sdk::generated::{offsets, types};
use fots_modloader_sdk::il2cpp::{
    invoke_dynamic_instance, read_field, read_string_field, write_ref_field, write_value_field,
    CachedRvaMethod, GcHandle, Il2CppArray, Il2CppList,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    create_il2cpp_string, is_unity_object_alive, read_unity_object_name,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

/// Lowercase command identifier used by pooled child `OperationTemplate`s inside the `"Put on"`
/// native `ActionWheel` submenu (`#386` / `#387`).
pub const MP_CMD_EQUIP_HELD_OPT: &str = "mp_equip_held_opt";

/// Maximum number of pooled submenu child `OperationTemplate`s per cloned avatar (ActionWheel cap).
pub const EQUIP_SUBMENU_POOL_SIZE: usize = 8;

/// Verified `Proto.OperationTemplate.icon` (`UnityEngine.Sprite`) field offset (`#386`).
pub const OFFSET_OP_TMPL_ICON: usize = 0x28;

/// Maximum recursion depth when walking nested `OperationTemplate.children (+0x50)` trees.
const MAX_OPTION_RECURSION_DEPTH: usize = 4;

static METHOD_CHAR_GET_ITEMS_ON_OPERATOR_AVATAR: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetItemsOnOperator\0",
    1,
    RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
    "Proto.Character::GetItemsOnOperator(Operator)",
);

struct EquipSubmenuPool {
    root_tmpl: GcHandle<Il2CppObject>,
    default_icon: Option<GcHandle<Il2CppObject>>,
    children: Vec<GcHandle<Il2CppObject>>,
}

// Safety: `GcHandle` targets are only dereferenced on the Unity main thread.
unsafe impl Send for EquipSubmenuPool {}

static EQUIP_SUBMENU_POOLS: OnceLock<Mutex<HashMap<usize, EquipSubmenuPool>>> = OnceLock::new();

fn equip_submenu_pools() -> &'static Mutex<HashMap<usize, EquipSubmenuPool>> {
    EQUIP_SUBMENU_POOLS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Release GcHandles for `clone_char`'s `"Put on"` submenu pool when the avatar is unbound/cleaned up.
pub(crate) fn forget_equip_submenu_pool(char_raw_ptr: usize) {
    if char_raw_ptr != 0 {
        equip_submenu_pools()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&char_raw_ptr);
    }
}

/// Pure, unit-testable wear option descriptor extracted from a held item's `OperationTemplate`s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WearOptionSpec {
    pub label: String,
    pub params: Vec<String>,
    pub priority: i32,
}

#[derive(Debug, Clone)]
struct CollectedWearOption {
    spec: WearOptionSpec,
    icon_ptr: *mut Il2CppObject,
}

/// Filter, normalize, deduplicate (case-insensitively by `(label, params)`), and cap wear options
/// to at most `max_count` entries while preserving original vanilla priority/order (`#386` / `#387`).
pub fn filter_and_dedup_wear_options(
    raw: Vec<WearOptionSpec>,
    max_count: usize,
) -> Vec<WearOptionSpec> {
    let mut seen: HashSet<(String, Vec<String>)> = HashSet::new();
    let mut out = Vec::with_capacity(raw.len().min(max_count));
    for opt in raw {
        if out.len() >= max_count {
            break;
        }
        let clean_params: Vec<String> = opt
            .params
            .into_iter()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        if clean_params.is_empty() || clean_params.iter().any(|p| is_non_wear_param(p)) {
            continue;
        }
        let clean_label = {
            let trimmed = opt.label.trim();
            if trimmed.is_empty() {
                clean_params.join(" / ")
            } else {
                trimmed.to_string()
            }
        };
        let key = (
            clean_label.to_ascii_lowercase(),
            clean_params
                .iter()
                .map(|p| p.to_ascii_lowercase())
                .collect::<Vec<_>>(),
        );
        if seen.insert(key) {
            out.push(WearOptionSpec {
                label: clean_label,
                params: clean_params,
                priority: opt.priority,
            });
        }
    }
    out
}

/// Format the top-level submenu root label for a multi-option held item (e.g. `"Put on Rope"`),
/// stripping any `(Clone)` suffix and falling back cleanly to `"Put on"`.
pub fn format_equip_submenu_root_label(item_name: Option<&str>) -> String {
    let Some(raw) = item_name else {
        return LABEL_MP_EQUIP_HELD.to_string();
    };
    let clean = strip_clone_suffix(raw).trim();
    if clean.is_empty() {
        return LABEL_MP_EQUIP_HELD.to_string();
    }
    if clean.len() > 24 {
        LABEL_MP_EQUIP_HELD.to_string()
    } else {
        format!("{LABEL_MP_EQUIP_HELD} {clean}")
    }
}

/// Pre-allocate and root `EQUIP_SUBMENU_POOL_SIZE` (8) reusable child `OperationTemplate`s for
/// `clone_char`'s `mp_equip_held` root template (`#386` / `#387`).
///
/// # Safety
/// Must be called on the Unity main thread with live `clone_char`, `root_tmpl`, and `prototype`.
pub(crate) unsafe fn init_equip_submenu_pool(
    clone_char: *mut Il2CppObject,
    root_tmpl: *mut Il2CppObject,
    prototype: *mut Il2CppObject,
) -> usize {
    if !is_unity_object_alive(clone_char)
        || !is_unity_object_alive(root_tmpl)
        || !is_unity_object_alive(prototype)
    {
        return 0;
    }

    let Ok(root_handle) = GcHandle::new(root_tmpl, false) else {
        return 0;
    };
    let raw_icon: *mut Il2CppObject = read_field(root_tmpl, OFFSET_OP_TMPL_ICON);
    let default_icon = if is_unity_object_alive(raw_icon) {
        GcHandle::new(raw_icon, false).ok()
    } else {
        None
    };

    let mut children = Vec::with_capacity(EQUIP_SUBMENU_POOL_SIZE);
    for _ in 0..EQUIP_SUBMENU_POOL_SIZE {
        let Ok(child) = clone_unity_object(prototype) else {
            continue;
        };
        if let Err(err) = configure_cloned_operation_template(
            child,
            LABEL_MP_EQUIP_HELD,
            MP_CMD_EQUIP_HELD_OPT,
            PRIORITY_MP_EQUIP_HELD,
        ) {
            log_warn_host(
                "mp-avatar",
                format!("init_equip_submenu_pool: child template config failed: {err}"),
            );
            continue;
        }
        // Distinct wear options share command `"mp_equip_held_opt"` and must never deduplicate each other.
        write_value_field::<u8>(child, OFFSET_OP_TMPL_ALLOW_EQUIVALENTS, 1);
        write_value_field::<i32>(child, OFFSET_OP_TMPL_PREFERRED_INDEX, -1);
        if let Ok(handle) = GcHandle::new(child, false) {
            children.push(handle);
        }
    }

    let count = children.len();
    equip_submenu_pools()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            clone_char as usize,
            EquipSubmenuPool {
                root_tmpl: root_handle,
                default_icon,
                children,
            },
        );
    count
}

/// Returns `true` if `name` identifies a scripted handheld device (Remote Controller or
/// Bio-Injector) that must NEVER be offered as a wearable `"Put on"` item on a peer (`#491`).
pub fn is_excluded_device_wearable_name(name: &str) -> bool {
    is_remote_controller_prefab(name) || is_bio_injector_prefab(name)
}

unsafe fn is_wearable_item_local(item: *mut Il2CppObject) -> bool {
    if !is_unity_object_alive(item)
        || read_field::<u8>(item, offsets::proto::actor::instance::MARKED_FOR_DESTROY) != 0
    {
        return false;
    }
    let prefab = read_string_field(item, offsets::proto::persistent::instance::PREFAB_NAME)
        .unwrap_or_default();
    let obj_name = read_unity_object_name(item).unwrap_or_default();
    if is_excluded_device_wearable_name(&prefab) || is_excluded_device_wearable_name(&obj_name) {
        return false;
    }
    let templates_ptr: *mut Il2CppObject = read_field(item, OFFSET_ITEM_ATTACHMENT_TEMPLATES);
    Il2CppArray::<*mut Il2CppObject>::from_raw(templates_ptr)
        .is_some_and(|arr| !arr.as_slice().is_empty())
}

unsafe fn find_held_wearable_item_local(
    local_char: *mut Il2CppObject,
) -> Option<*mut Il2CppObject> {
    if !is_unity_object_alive(local_char) {
        return None;
    }
    for op_offset in [
        OFFSET_CHARACTER_OP_RIGHT_HAND,
        OFFSET_CHARACTER_OP_LEFT_HAND,
    ] {
        let op_ptr: *mut Il2CppObject = read_field(local_char, op_offset);
        if !is_unity_object_alive(op_ptr) {
            continue;
        }
        let mut params: [*mut c_void; 1] = [op_ptr as *mut c_void];
        let Ok(list_ptr) =
            METHOD_CHAR_GET_ITEMS_ON_OPERATOR_AVATAR.invoke_instance(local_char, &mut params)
        else {
            continue;
        };
        if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) {
            for &item in list.as_slice() {
                if is_wearable_item_local(item) {
                    return Some(item);
                }
            }
        }
    }
    None
}

unsafe fn walk_wear_template_tree(
    tmpl: *mut Il2CppObject,
    depth: usize,
    visited: &mut HashSet<usize>,
    out: &mut Vec<CollectedWearOption>,
) {
    if depth > MAX_OPTION_RECURSION_DEPTH || !is_unity_object_alive(tmpl) {
        return;
    }
    if !visited.insert(tmpl as usize) {
        return;
    }

    let is_add = read_string_field(tmpl, OFFSET_OP_TMPL_COMMAND)
        .is_some_and(|c| c.trim().eq_ignore_ascii_case("add"));
    if is_add {
        let param_ptr: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_PARAM);
        let params = read_managed_strings_arg(param_ptr);
        if !params.is_empty() && !params.iter().any(|p| is_non_wear_param(p)) {
            let label = read_string_field(tmpl, OFFSET_OP_TMPL_LABEL).unwrap_or_default();
            let priority: i32 = read_field(tmpl, OFFSET_OP_TMPL_PRIORITY);
            let icon_ptr: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_ICON);
            out.push(CollectedWearOption {
                spec: WearOptionSpec {
                    label,
                    params,
                    priority,
                },
                icon_ptr,
            });
        }
    }

    let children_ptr: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_CHILDREN);
    if let Some(children) = Il2CppList::<*mut Il2CppObject>::from_raw(children_ptr) {
        for &child in children.as_slice() {
            walk_wear_template_tree(child, depth + 1, visited, out);
        }
    }
}

unsafe fn collect_wear_options_for_item(item: *mut Il2CppObject) -> Vec<CollectedWearOption> {
    let mut raw = Vec::new();
    let mut visited = HashSet::new();
    let ops_ptr: *mut Il2CppObject = read_field(item, OFFSET_OPERABLE_OPERATIONS);
    if let Some(ops) = Il2CppArray::<*mut Il2CppObject>::from_raw(ops_ptr) {
        for &tmpl in ops.as_slice() {
            walk_wear_template_tree(tmpl, 0, &mut visited, &mut raw);
        }
    }

    let specs = filter_and_dedup_wear_options(
        raw.iter().map(|c| c.spec.clone()).collect(),
        EQUIP_SUBMENU_POOL_SIZE,
    );
    let mut icons_by_key: HashMap<(String, Vec<String>), *mut Il2CppObject> = HashMap::new();
    for c in raw {
        let clean_params: Vec<String> = c
            .spec
            .params
            .iter()
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .collect();
        let clean_label = {
            let t = c.spec.label.trim();
            if t.is_empty() {
                clean_params.join(" / ")
            } else {
                t.to_ascii_lowercase()
            }
        };
        icons_by_key
            .entry((clean_label, clean_params))
            .or_insert(c.icon_ptr);
    }

    let mut result: Vec<CollectedWearOption> = specs
        .into_iter()
        .map(|spec| {
            let key = (
                spec.label.to_ascii_lowercase(),
                spec.params
                    .iter()
                    .map(|p| p.to_ascii_lowercase())
                    .collect::<Vec<_>>(),
            );
            let icon_ptr = icons_by_key
                .get(&key)
                .copied()
                .unwrap_or(core::ptr::null_mut());
            CollectedWearOption { spec, icon_ptr }
        })
        .collect();

    if result.is_empty() {
        result.push(CollectedWearOption {
            spec: WearOptionSpec {
                label: LABEL_MP_EQUIP_HELD.to_string(),
                params: vec!["body".to_string()],
                priority: PRIORITY_MP_EQUIP_HELD,
            },
            icon_ptr: core::ptr::null_mut(),
        });
    }
    result
}

unsafe fn clear_children_list(children_list: *mut Il2CppObject) {
    if children_list.is_null() {
        return;
    }
    if invoke_dynamic_instance(
        children_list,
        b"Clear\0",
        0,
        &mut [],
        "List<OperationTemplate>::Clear",
    )
    .is_err()
    {
        write_value_field::<i32>(children_list, OFFSET_LIST_SIZE, 0);
    }
}

unsafe fn write_template_label_icon_params(
    tmpl: *mut Il2CppObject,
    label: &str,
    icon_ptr: *mut Il2CppObject,
    fallback_icon: *mut Il2CppObject,
    params: Option<&[String]>,
) {
    if let Ok(lbl) = create_il2cpp_string(label) {
        let _ = write_ref_field(tmpl, OFFSET_OP_TMPL_LABEL, lbl as *mut Il2CppObject);
    }
    let chosen_icon = if is_unity_object_alive(icon_ptr) {
        icon_ptr
    } else if is_unity_object_alive(fallback_icon) {
        fallback_icon
    } else {
        core::ptr::null_mut()
    };
    let _ = write_ref_field(tmpl, OFFSET_OP_TMPL_ICON, chosen_icon);
    let param_arr = match params {
        Some(list) if !list.is_empty() => {
            build_managed_string_array(list).unwrap_or_else(|| allocate_empty_string_array())
        }
        _ => allocate_empty_string_array(),
    };
    if !param_arr.is_null() {
        let _ = write_ref_field(tmpl, OFFSET_OP_TMPL_PARAM, param_arr);
    }
}

/// Synchronize `clone_char`'s `mp_equip_held` `"Put on"` `OperationTemplate` and its native
/// `children (+0x50)` submenu with `local_char`'s currently held wearable item (`#386` / `#387`).
///
/// Called from `Proto.Character::CalculateListOfOperations` (`0x724D40`) right before `orig`
/// whenever `this == localChar && is_protected_avatar_ptr(operable)`.
///
/// # Safety
/// Must be called on the Unity main thread with live `local_char` and `clone_char`.
pub unsafe fn refresh_equip_held_submenu_for_clone(
    local_char: *mut Il2CppObject,
    clone_char: *mut Il2CppObject,
) {
    if !is_unity_object_alive(local_char)
        || !is_unity_object_alive(clone_char)
        || local_char == clone_char
    {
        return;
    }

    let (root_tmpl, default_icon, child_ptrs) = {
        let guard = equip_submenu_pools()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(pool) = guard.get(&(clone_char as usize)) else {
            return;
        };
        let root = pool.root_tmpl.target();
        let def_icon = pool
            .default_icon
            .as_ref()
            .map(|h| h.target())
            .unwrap_or(core::ptr::null_mut());
        let kids: Vec<*mut Il2CppObject> = pool.children.iter().map(|h| h.target()).collect();
        (root, def_icon, kids)
    };

    if !is_unity_object_alive(root_tmpl) {
        return;
    }
    let children_list: *mut Il2CppObject = read_field(root_tmpl, OFFSET_OP_TMPL_CHILDREN);

    let Some(held_item) = find_held_wearable_item_local(local_char) else {
        clear_children_list(children_list);
        write_template_label_icon_params(
            root_tmpl,
            LABEL_MP_EQUIP_HELD,
            default_icon,
            default_icon,
            None,
        );
        return;
    };

    let options = collect_wear_options_for_item(held_item);
    clear_children_list(children_list);

    if options.len() <= 1 || children_list.is_null() || child_ptrs.len() < 2 {
        let Some(first) = options.first() else {
            write_template_label_icon_params(
                root_tmpl,
                LABEL_MP_EQUIP_HELD,
                default_icon,
                default_icon,
                None,
            );
            return;
        };
        write_template_label_icon_params(
            root_tmpl,
            &first.spec.label,
            first.icon_ptr,
            default_icon,
            Some(&first.spec.params),
        );
        return;
    }

    let item_name = read_unity_object_name(held_item);
    let root_label = format_equip_submenu_root_label(item_name.as_deref());
    let first_icon = options.first().map_or(default_icon, |opt| opt.icon_ptr);
    write_template_label_icon_params(root_tmpl, &root_label, first_icon, default_icon, None);

    for (opt, child) in options.iter().zip(child_ptrs.iter().copied()) {
        if !is_unity_object_alive(child) {
            continue;
        }
        write_template_label_icon_params(
            child,
            &opt.spec.label,
            opt.icon_ptr,
            default_icon,
            Some(&opt.spec.params),
        );
        write_value_field::<i32>(child, OFFSET_OP_TMPL_PRIORITY, opt.spec.priority);
        write_value_field::<i32>(child, OFFSET_OP_TMPL_PREFERRED_INDEX, -1);
        write_value_field::<u8>(child, OFFSET_OP_TMPL_ALLOW_EQUIVALENTS, 1);
        let _ = invoke_dynamic_instance(
            children_list,
            b"Add\0",
            1,
            &mut il2cpp_args![child],
            "List<OperationTemplate>::Add",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn equip_submenu_constants_filter_dedup_and_root_label() {
        assert_eq!(MP_CMD_EQUIP_HELD_OPT, "mp_equip_held_opt");
        assert_eq!(EQUIP_SUBMENU_POOL_SIZE, 8);
        assert_eq!(OFFSET_OP_TMPL_ICON, 0x28);

        let raw = vec![
            WearOptionSpec {
                label: "Hold in hand".into(),
                params: vec!["right_hand".into()],
                priority: 10,
            },
            WearOptionSpec {
                label: "Store in bag".into(),
                params: vec!["store".into()],
                priority: 5,
            },
            WearOptionSpec {
                label: "  Tie wrists behind back ".into(),
                params: vec!["wrists_back".into()],
                priority: 20,
            },
            // Case-insensitive duplicate must collapse cleanly.
            WearOptionSpec {
                label: "tie wrists behind back".into(),
                params: vec!["WRISTS_BACK".into()],
                priority: 15,
            },
            WearOptionSpec {
                label: "Tie wrists in front".into(),
                params: vec!["wrists_front".into()],
                priority: 18,
            },
            // Empty label falls back to joined params.
            WearOptionSpec {
                label: "   ".into(),
                params: vec!["ankles".into()],
                priority: 12,
            },
        ];

        let filtered = filter_and_dedup_wear_options(raw, EQUIP_SUBMENU_POOL_SIZE);
        assert_eq!(filtered.len(), 3);
        assert_eq!(filtered[0].label, "Tie wrists behind back");
        assert_eq!(filtered[0].params, vec!["wrists_back"]);
        assert_eq!(filtered[1].label, "Tie wrists in front");
        assert_eq!(filtered[2].label, "ankles");
        assert_eq!(filtered[2].params, vec!["ankles"]);

        // Cap strictly enforces max_count = 8.
        let many: Vec<WearOptionSpec> = (0..12)
            .map(|i| WearOptionSpec {
                label: format!("Mode {i}"),
                params: vec![format!("slot_{i}")],
                priority: i,
            })
            .collect();
        assert_eq!(
            filter_and_dedup_wear_options(many, EQUIP_SUBMENU_POOL_SIZE).len(),
            8
        );

        assert_eq!(
            format_equip_submenu_root_label(Some("Rope(Clone)")),
            "Put on Rope"
        );
        assert_eq!(format_equip_submenu_root_label(Some("   ")), "Put on");
        assert_eq!(format_equip_submenu_root_label(None), "Put on");

        // Scripted handheld devices must never appear as "Put on" wearables (`#491`).
        assert!(is_excluded_device_wearable_name("dru_larus_1(Clone)"));
        assert!(is_excluded_device_wearable_name(
            "tape_player_robert_on_sirens"
        ));
        assert!(is_excluded_device_wearable_name("Sci-Fi Handlight(Clone)"));
        assert!(is_excluded_device_wearable_name("drive_spinning_orbit"));
        assert!(!is_excluded_device_wearable_name("armbinder(Clone)"));
        assert!(!is_excluded_device_wearable_name("chaincollar"));
    }
}
