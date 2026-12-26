//! Native multi-level `ActionWheel` submenu support for `"Put on"` (`mp_equip_held` /
//! `mp_equip_held_opt`, `#386` / `#387` / `#524` / `#525`):
//! - Maintains an expandable `GcHandle`-rooted pool of reusable `OperationTemplate`s per cloned
//!   remote avatar (16 pre-allocated on spawn, lazily growing up to 64 for deep trees like Rope),
//!   guaranteeing every pooled node owns a distinct non-null `List<OperationTemplate>` at `+0x50`.
//! - On every root `Character::CalculateListOfOperations` (`0x724D40`, `overrideTemplates == null`)
//!   hover over a remote clone, mirrors the local player's held wearable item's exact vanilla
//!   multi-level wear submenu tree (`Wear on arms...`, `Wear on legs...`, `Wear on body...`,
//!   `Wear individual...`, etc.):
//!   - `0` wear options: clears `mp_equip_held.children` and restores default `"Put on"` state.
//!   - Single top-level `Leaf`: 1-click instant equip directly on `mp_equip_held`.
//!   - `2+` top-level nodes: builds arbitrary-depth nested `Group`/`Leaf` `OperationTemplate`
//!     trees (automatically paginating any single ring with `> 8` siblings via `"More..."`),
//!     letting vanilla `UIManager::ActionWheelExecuteCurrentAction` (`0x8630D0`) drill down and
//!     navigate back natively!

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
use fots_modloader_il2cpp::{Il2CppApi, Il2CppClass, Il2CppException, Il2CppObject};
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
/// native `ActionWheel` submenu (`#386` / `#387` / `#525`).
pub const MP_CMD_EQUIP_HELD_OPT: &str = "mp_equip_held_opt";

/// Maximum direct slices per ActionWheel ring before `"More..."` overflow pagination (`#386`/`#525`).
pub const EQUIP_SUBMENU_POOL_SIZE: usize = 8;

/// Initial number of pre-allocated reusable submenu `OperationTemplate` nodes per cloned avatar.
pub const EQUIP_SUBMENU_INITIAL_NODES: usize = 16;

/// Upper bound on lazily allocated reusable submenu `OperationTemplate` nodes per cloned avatar.
pub const EQUIP_SUBMENU_MAX_NODES: usize = 64;

/// Label used for automatic overflow pagination folders when a single ring has `> 8` entries.
pub const EQUIP_SUBMENU_MORE_LABEL: &str = "More...";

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
    prototype: GcHandle<Il2CppObject>,
    default_icon: Option<GcHandle<Il2CppObject>>,
    nodes: Vec<GcHandle<Il2CppObject>>,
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

/// Pure, unit-testable multi-level `"Put on"` ActionWheel menu node (`#525`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WearMenuNode {
    Leaf(WearOptionSpec),
    Group {
        label: String,
        priority: i32,
        children: Vec<WearMenuNode>,
    },
}

/// Generic internal tree node carrying an arbitrary icon payload (`()` in pure tests,
/// `*mut Il2CppObject` at runtime) so tree normalization, collapsing, dedup, and pagination share
/// 100% identical logic between unit tests and live Unity execution.
#[derive(Debug, Clone)]
enum TreeNode<I> {
    Leaf {
        spec: WearOptionSpec,
        icon: I,
    },
    Group {
        label: String,
        priority: i32,
        icon: I,
        children: Vec<TreeNode<I>>,
    },
}

impl<I> TreeNode<I> {
    fn first_icon(&self) -> Option<&I> {
        match self {
            TreeNode::Leaf { icon, .. } => Some(icon),
            TreeNode::Group { icon, children, .. } => {
                children.first().and_then(|c| c.first_icon()).or(Some(icon))
            }
        }
    }
}

impl From<WearMenuNode> for TreeNode<()> {
    fn from(node: WearMenuNode) -> Self {
        match node {
            WearMenuNode::Leaf(spec) => TreeNode::Leaf { spec, icon: () },
            WearMenuNode::Group {
                label,
                priority,
                children,
            } => TreeNode::Group {
                label,
                priority,
                icon: (),
                children: children.into_iter().map(Into::into).collect(),
            },
        }
    }
}

impl From<TreeNode<()>> for WearMenuNode {
    fn from(node: TreeNode<()>) -> Self {
        match node {
            TreeNode::Leaf { spec, .. } => WearMenuNode::Leaf(spec),
            TreeNode::Group {
                label,
                priority,
                children,
                ..
            } => WearMenuNode::Group {
                label,
                priority,
                children: children.into_iter().map(Into::into).collect(),
            },
        }
    }
}

fn normalize_wear_leaf(opt: WearOptionSpec) -> Option<WearOptionSpec> {
    let clean_params: Vec<String> = opt
        .params
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if clean_params.is_empty() || clean_params.iter().any(|p| is_non_wear_param(p)) {
        return None;
    }
    let clean_label = {
        let trimmed = opt.label.trim();
        if trimmed.is_empty() {
            clean_params.join(" / ")
        } else {
            trimmed.to_string()
        }
    };
    Some(WearOptionSpec {
        label: clean_label,
        params: clean_params,
        priority: opt.priority,
    })
}

fn leaf_dedup_key(spec: &WearOptionSpec) -> (String, Vec<String>) {
    (
        spec.label.to_ascii_lowercase(),
        spec.params.iter().map(|p| p.to_ascii_lowercase()).collect(),
    )
}

fn normalize_sibling_nodes<I>(raw: Vec<TreeNode<I>>) -> Vec<TreeNode<I>> {
    let mut seen_leaves: HashSet<(String, Vec<String>)> = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());

    for node in raw {
        let resolved = match node {
            TreeNode::Leaf { spec, icon } => {
                let Some(clean) = normalize_wear_leaf(spec) else {
                    continue;
                };
                TreeNode::Leaf { spec: clean, icon }
            }
            TreeNode::Group {
                label,
                priority,
                icon,
                children,
            } => {
                let mut clean_children = normalize_sibling_nodes(children);
                if clean_children.is_empty() {
                    continue;
                }
                if clean_children.len() == 1 {
                    clean_children.pop().unwrap()
                } else {
                    let clean_label = {
                        let t = label.trim();
                        if t.is_empty() {
                            "Options".to_string()
                        } else {
                            t.to_string()
                        }
                    };
                    TreeNode::Group {
                        label: clean_label,
                        priority,
                        icon,
                        children: clean_children,
                    }
                }
            }
        };

        if let TreeNode::Leaf { ref spec, .. } = resolved {
            if !seen_leaves.insert(leaf_dedup_key(spec)) {
                continue;
            }
        }
        out.push(resolved);
    }

    out
}

fn paginate_tree_level<I: Clone>(
    items: Vec<TreeNode<I>>,
    max_per_ring: usize,
    more_icon: &I,
) -> Vec<TreeNode<I>> {
    let cap = max_per_ring.max(2);
    let mut items: Vec<TreeNode<I>> = items
        .into_iter()
        .map(|node| match node {
            TreeNode::Leaf { .. } => node,
            TreeNode::Group {
                label,
                priority,
                icon,
                children,
            } => TreeNode::Group {
                label,
                priority,
                icon,
                children: paginate_tree_level(children, cap, more_icon),
            },
        })
        .collect();

    if items.len() <= cap {
        return items;
    }

    let tail = items.split_off(cap - 1);
    let paginated_tail = paginate_tree_level(tail, cap, more_icon);
    let icon = paginated_tail
        .first()
        .and_then(|n| n.first_icon())
        .cloned()
        .unwrap_or_else(|| more_icon.clone());
    items.push(TreeNode::Group {
        label: EQUIP_SUBMENU_MORE_LABEL.to_string(),
        priority: i32::MIN / 2,
        icon,
        children: paginated_tail,
    });
    items
}

fn normalize_tree_impl<I: Clone>(
    raw: Vec<TreeNode<I>>,
    max_per_ring: usize,
    more_icon: &I,
) -> Vec<TreeNode<I>> {
    let mut nodes = normalize_sibling_nodes(raw);
    // Unwrap a single top-level container group directly under `"Put on <Item>"` so the player
    // lands straight on its sub-folders (e.g. `Wear on arms...`, `Wear on legs...`).
    while nodes.len() == 1 {
        let is_group = matches!(nodes.first(), Some(TreeNode::Group { .. }));
        if !is_group {
            break;
        }
        if let Some(TreeNode::Group { children, .. }) = nodes.pop() {
            nodes = children;
        }
    }
    paginate_tree_level(nodes, max_per_ring, more_icon)
}

fn count_tree_nodes<I>(nodes: &[TreeNode<I>]) -> usize {
    nodes
        .iter()
        .map(|n| match n {
            TreeNode::Leaf { .. } => 1,
            TreeNode::Group { children, .. } => 1 + count_tree_nodes(children),
        })
        .sum()
}

/// Normalize, prune empty/non-wear branches, deduplicate sibling leaves, collapse single-child
/// groups, unwrap a single top-level group, and paginate any ring with `> max_per_ring` entries
/// via nested `"More..."` folders (`#525`).
pub fn normalize_wear_menu_tree(raw: Vec<WearMenuNode>, max_per_ring: usize) -> Vec<WearMenuNode> {
    let internal: Vec<TreeNode<()>> = raw.into_iter().map(Into::into).collect();
    normalize_tree_impl(internal, max_per_ring, &())
        .into_iter()
        .map(Into::into)
        .collect()
}

/// Count total `Group` + `Leaf` nodes required across all levels of a normalized [`WearMenuNode`] tree.
pub fn count_wear_menu_nodes(nodes: &[WearMenuNode]) -> usize {
    nodes
        .iter()
        .map(|n| match n {
            WearMenuNode::Leaf(_) => 1,
            WearMenuNode::Group { children, .. } => 1 + count_wear_menu_nodes(children),
        })
        .sum()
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
        let Some(clean) = normalize_wear_leaf(opt) else {
            continue;
        };
        if seen.insert(leaf_dedup_key(&clean)) {
            out.push(clean);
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

/// Allocate a brand-new managed `List<OperationTemplate>` using `list_klass` via
/// `il2cpp_object_new` + `.ctor()` (`il2cpp_runtime_invoke`, bypassing `is_unity_object_alive`
/// because a freshly allocated `List<T>` has `_items == null` until `.ctor()` finishes).
unsafe fn allocate_fresh_children_list(list_klass: *mut Il2CppClass) -> Option<*mut Il2CppObject> {
    if list_klass.is_null() {
        return None;
    }
    let api = Il2CppApi::get()?;
    let fresh = (api.il2cpp_object_new)(list_klass);
    if fresh.is_null() {
        return None;
    }
    let ctor = (api.il2cpp_class_get_method_from_name)(list_klass, c".ctor".as_ptr(), 0);
    if ctor.is_null() {
        return None;
    }
    let mut exc: *mut Il2CppException = core::ptr::null_mut();
    let _ =
        (api.il2cpp_runtime_invoke)(ctor, fresh as *mut c_void, core::ptr::null_mut(), &mut exc);
    if !exc.is_null() {
        return None;
    }
    Some(fresh)
}

/// Ensure `tmpl.children (+0x50)` is non-null AND distinct from every address in `used_lists`
/// (preventing aliasing with `root_tmpl`, `prototype`, or sibling pool nodes, `#525`).
unsafe fn ensure_distinct_children_list(
    tmpl: *mut Il2CppObject,
    used_lists: &mut HashSet<usize>,
    list_klass: *mut Il2CppClass,
) -> Option<*mut Il2CppObject> {
    if !is_unity_object_alive(tmpl) {
        return None;
    }
    let cur: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_CHILDREN);
    if !cur.is_null() && !used_lists.contains(&(cur as usize)) {
        clear_children_list(cur);
        used_lists.insert(cur as usize);
        return Some(cur);
    }
    let fresh = allocate_fresh_children_list(list_klass)?;
    write_ref_field(tmpl, OFFSET_OP_TMPL_CHILDREN, fresh).ok()?;
    used_lists.insert(fresh as usize);
    Some(fresh)
}

unsafe fn resolve_children_list_klass(
    root_tmpl: *mut Il2CppObject,
    prototype: *mut Il2CppObject,
) -> *mut Il2CppClass {
    let Some(api) = Il2CppApi::get() else {
        return core::ptr::null_mut();
    };
    for tmpl in [root_tmpl, prototype] {
        if !is_unity_object_alive(tmpl) {
            continue;
        }
        let list: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_CHILDREN);
        if !list.is_null() {
            let klass = (api.il2cpp_object_get_class)(list as *const Il2CppObject);
            if !klass.is_null() {
                return klass;
            }
        }
    }
    core::ptr::null_mut()
}

unsafe fn allocate_pooled_submenu_node(
    prototype: *mut Il2CppObject,
    used_lists: &mut HashSet<usize>,
    list_klass: *mut Il2CppClass,
) -> Option<GcHandle<Il2CppObject>> {
    let node = clone_unity_object(prototype).ok()?;
    if let Err(err) = configure_cloned_operation_template(
        node,
        LABEL_MP_EQUIP_HELD,
        MP_CMD_EQUIP_HELD_OPT,
        PRIORITY_MP_EQUIP_HELD,
    ) {
        log_warn_host(
            "mp-avatar",
            format!("allocate_pooled_submenu_node: template config failed: {err}"),
        );
        return None;
    }
    write_value_field::<u8>(node, OFFSET_OP_TMPL_ALLOW_EQUIVALENTS, 1);
    write_value_field::<i32>(node, OFFSET_OP_TMPL_PREFERRED_INDEX, -1);
    let _ = ensure_distinct_children_list(node, used_lists, list_klass);
    GcHandle::new(node, false).ok()
}

/// Pre-allocate and root `EQUIP_SUBMENU_INITIAL_NODES` (16) reusable `OperationTemplate` nodes
/// (expandable lazily up to 64) for `clone_char`'s `mp_equip_held` root template (`#386`/`#525`).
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
    let Ok(proto_handle) = GcHandle::new(prototype, false) else {
        return 0;
    };
    let raw_icon: *mut Il2CppObject = read_field(root_tmpl, OFFSET_OP_TMPL_ICON);
    let default_icon = if is_unity_object_alive(raw_icon) {
        GcHandle::new(raw_icon, false).ok()
    } else {
        None
    };

    let list_klass = resolve_children_list_klass(root_tmpl, prototype);
    let mut used_lists: HashSet<usize> = HashSet::new();
    let proto_children: *mut Il2CppObject = read_field(prototype, OFFSET_OP_TMPL_CHILDREN);
    if !proto_children.is_null() {
        used_lists.insert(proto_children as usize);
    }
    let _ = ensure_distinct_children_list(root_tmpl, &mut used_lists, list_klass);

    let mut nodes = Vec::with_capacity(EQUIP_SUBMENU_INITIAL_NODES);
    for _ in 0..EQUIP_SUBMENU_INITIAL_NODES {
        if let Some(handle) = allocate_pooled_submenu_node(prototype, &mut used_lists, list_klass) {
            nodes.push(handle);
        }
    }

    let count = nodes.len();
    equip_submenu_pools()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            clone_char as usize,
            EquipSubmenuPool {
                root_tmpl: root_handle,
                prototype: proto_handle,
                default_icon,
                nodes,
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

/// Recursively walk `tmpl` with path-scoped cycle detection so shared sub-templates in different
/// branches are preserved (`#525`).
unsafe fn walk_wear_menu_node(
    tmpl: *mut Il2CppObject,
    depth: usize,
    path: &mut Vec<usize>,
) -> Option<TreeNode<*mut Il2CppObject>> {
    if depth > MAX_OPTION_RECURSION_DEPTH || !is_unity_object_alive(tmpl) {
        return None;
    }
    let addr = tmpl as usize;
    if path.contains(&addr) {
        return None;
    }
    path.push(addr);

    let label = read_string_field(tmpl, OFFSET_OP_TMPL_LABEL).unwrap_or_default();
    let priority: i32 = read_field(tmpl, OFFSET_OP_TMPL_PRIORITY);
    let icon_ptr: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_ICON);

    let mut child_nodes = Vec::new();
    let children_ptr: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_CHILDREN);
    if let Some(children) = Il2CppList::<*mut Il2CppObject>::from_raw(children_ptr) {
        for &child in children.as_slice() {
            if let Some(n) = walk_wear_menu_node(child, depth + 1, path) {
                child_nodes.push(n);
            }
        }
    }
    path.pop();

    if !child_nodes.is_empty() {
        return Some(TreeNode::Group {
            label,
            priority,
            icon: icon_ptr,
            children: child_nodes,
        });
    }

    let is_add = read_string_field(tmpl, OFFSET_OP_TMPL_COMMAND)
        .is_some_and(|c| c.trim().eq_ignore_ascii_case("add"));
    if !is_add {
        return None;
    }
    let param_ptr: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_PARAM);
    let params = read_managed_strings_arg(param_ptr);
    let spec = normalize_wear_leaf(WearOptionSpec {
        label,
        params,
        priority,
    })?;
    Some(TreeNode::Leaf {
        spec,
        icon: icon_ptr,
    })
}

unsafe fn collect_wear_menu_tree_for_item(
    item: *mut Il2CppObject,
    default_icon: *mut Il2CppObject,
) -> Vec<TreeNode<*mut Il2CppObject>> {
    let mut raw = Vec::new();
    let mut path = Vec::with_capacity(MAX_OPTION_RECURSION_DEPTH + 1);
    let ops_ptr: *mut Il2CppObject = read_field(item, OFFSET_OPERABLE_OPERATIONS);
    if let Some(ops) = Il2CppArray::<*mut Il2CppObject>::from_raw(ops_ptr) {
        for &tmpl in ops.as_slice() {
            if let Some(node) = walk_wear_menu_node(tmpl, 0, &mut path) {
                raw.push(node);
            }
        }
    }

    let mut normalized = normalize_tree_impl(raw, EQUIP_SUBMENU_POOL_SIZE, &default_icon);
    if normalized.is_empty() {
        normalized.push(TreeNode::Leaf {
            spec: WearOptionSpec {
                label: LABEL_MP_EQUIP_HELD.to_string(),
                params: vec!["body".to_string()],
                priority: PRIORITY_MP_EQUIP_HELD,
            },
            icon: core::ptr::null_mut(),
        });
    }
    normalized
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

unsafe fn add_child_template(parent_children: *mut Il2CppObject, child: *mut Il2CppObject) -> bool {
    if parent_children.is_null() || !is_unity_object_alive(child) {
        return false;
    }
    invoke_dynamic_instance(
        parent_children,
        b"Add\0",
        1,
        &mut il2cpp_args![child],
        "List<OperationTemplate>::Add",
    )
    .is_ok()
}

unsafe fn populate_submenu_level(
    parent_children: *mut Il2CppObject,
    nodes: &[TreeNode<*mut Il2CppObject>],
    pool_ptrs: &[*mut Il2CppObject],
    cursor: &mut usize,
    default_icon: *mut Il2CppObject,
) -> usize {
    if parent_children.is_null() {
        return 0;
    }
    let mut added = 0usize;
    for entry in nodes {
        let Some(tmpl) = take_next_alive_node(pool_ptrs, cursor) else {
            break;
        };
        match entry {
            TreeNode::Leaf { spec, icon } => {
                write_template_label_icon_params(
                    tmpl,
                    &spec.label,
                    *icon,
                    default_icon,
                    Some(&spec.params),
                );
                write_value_field::<i32>(tmpl, OFFSET_OP_TMPL_PRIORITY, spec.priority);
                write_value_field::<i32>(tmpl, OFFSET_OP_TMPL_PREFERRED_INDEX, -1);
                write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_ALLOW_EQUIVALENTS, 1);
                if add_child_template(parent_children, tmpl) {
                    added += 1;
                }
            }
            TreeNode::Group {
                label,
                priority,
                icon,
                children,
            } => {
                let group_list: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_CHILDREN);
                if group_list.is_null() {
                    continue;
                }
                let child_count =
                    populate_submenu_level(group_list, children, pool_ptrs, cursor, default_icon);
                if child_count == 0 {
                    continue;
                }
                let chosen_icon = if is_unity_object_alive(*icon) {
                    *icon
                } else {
                    entry.first_icon().copied().unwrap_or(core::ptr::null_mut())
                };
                write_template_label_icon_params(tmpl, label, chosen_icon, default_icon, None);
                write_value_field::<i32>(tmpl, OFFSET_OP_TMPL_PRIORITY, *priority);
                write_value_field::<i32>(tmpl, OFFSET_OP_TMPL_PREFERRED_INDEX, -1);
                write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_ALLOW_EQUIVALENTS, 1);
                if add_child_template(parent_children, tmpl) {
                    added += 1;
                }
            }
        }
    }
    added
}

unsafe fn take_next_alive_node(
    pool_ptrs: &[*mut Il2CppObject],
    cursor: &mut usize,
) -> Option<*mut Il2CppObject> {
    while *cursor < pool_ptrs.len() {
        let ptr = pool_ptrs[*cursor];
        *cursor += 1;
        if is_unity_object_alive(ptr) {
            return Some(ptr);
        }
    }
    None
}

/// Synchronize `clone_char`'s `mp_equip_held` `"Put on"` `OperationTemplate` and its multi-level
/// `children (+0x50)` submenu tree with `local_char`'s currently held wearable item (`#386`/`#525`).
///
/// MUST only be called from `Proto.Character::CalculateListOfOperations` (`0x724D40`) when
/// `overrideTemplates == null` (root ActionWheel open) so drilling into nested submenus never
/// mutates `parentTemplate.children` sitting on `actionWheel.stack` (`#524`).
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

    let (root_tmpl, prototype, default_icon, mut node_ptrs) = {
        let guard = equip_submenu_pools()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(pool) = guard.get(&(clone_char as usize)) else {
            return;
        };
        let root = pool.root_tmpl.target();
        let proto = pool.prototype.target();
        let def_icon = pool
            .default_icon
            .as_ref()
            .map(|h| h.target())
            .unwrap_or(core::ptr::null_mut());
        let nodes: Vec<*mut Il2CppObject> = pool.nodes.iter().map(|h| h.target()).collect();
        (root, proto, def_icon, nodes)
    };

    if !is_unity_object_alive(root_tmpl) {
        return;
    }
    let root_children: *mut Il2CppObject = read_field(root_tmpl, OFFSET_OP_TMPL_CHILDREN);
    clear_children_list(root_children);
    // Clear every pooled node's `children` list so no leaf from a previous item ever carries stale
    // children that would make `Operation::IsContainer()` (`0x888350`) return `true` (`#525`).
    for &node in &node_ptrs {
        if is_unity_object_alive(node) {
            let c_list: *mut Il2CppObject = read_field(node, OFFSET_OP_TMPL_CHILDREN);
            clear_children_list(c_list);
        }
    }

    let Some(held_item) = find_held_wearable_item_local(local_char) else {
        write_template_label_icon_params(
            root_tmpl,
            LABEL_MP_EQUIP_HELD,
            default_icon,
            default_icon,
            None,
        );
        return;
    };

    let tree = collect_wear_menu_tree_for_item(held_item, default_icon);

    // Single top-level leaf -> 1-click instant equip directly on `root_tmpl`.
    if tree.len() == 1 {
        if let Some(TreeNode::Leaf { spec, icon }) = tree.first() {
            write_template_label_icon_params(
                root_tmpl,
                &spec.label,
                *icon,
                default_icon,
                Some(&spec.params),
            );
            return;
        }
    }

    let needed = count_tree_nodes(&tree).min(EQUIP_SUBMENU_MAX_NODES);
    if needed > node_ptrs.len() && is_unity_object_alive(prototype) {
        let list_klass = resolve_children_list_klass(root_tmpl, prototype);
        let mut used_lists: HashSet<usize> = HashSet::new();
        for tmpl in [root_tmpl, prototype] {
            let l: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_CHILDREN);
            if !l.is_null() {
                used_lists.insert(l as usize);
            }
        }
        for &node in &node_ptrs {
            if is_unity_object_alive(node) {
                let l: *mut Il2CppObject = read_field(node, OFFSET_OP_TMPL_CHILDREN);
                if !l.is_null() {
                    used_lists.insert(l as usize);
                }
            }
        }

        let mut added_handles = Vec::new();
        while node_ptrs.len() + added_handles.len() < needed {
            let Some(handle) = allocate_pooled_submenu_node(prototype, &mut used_lists, list_klass)
            else {
                break;
            };
            node_ptrs.push(handle.target());
            added_handles.push(handle);
        }
        if !added_handles.is_empty() {
            let mut guard = equip_submenu_pools()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(pool) = guard.get_mut(&(clone_char as usize)) {
                pool.nodes.extend(added_handles);
            }
        }
    }

    if root_children.is_null() || node_ptrs.len() < 2 {
        write_template_label_icon_params(
            root_tmpl,
            LABEL_MP_EQUIP_HELD,
            default_icon,
            default_icon,
            None,
        );
        return;
    }

    let item_name = read_unity_object_name(held_item);
    let root_label = format_equip_submenu_root_label(item_name.as_deref());
    let first_icon = tree
        .first()
        .and_then(|n| n.first_icon())
        .copied()
        .unwrap_or(default_icon);
    write_template_label_icon_params(root_tmpl, &root_label, first_icon, default_icon, None);

    let mut cursor = 0usize;
    let _ = populate_submenu_level(root_children, &tree, &node_ptrs, &mut cursor, default_icon);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(label: &str, param: &str, priority: i32) -> WearMenuNode {
        WearMenuNode::Leaf(WearOptionSpec {
            label: label.into(),
            params: vec![param.into()],
            priority,
        })
    }

    fn group(label: &str, priority: i32, children: Vec<WearMenuNode>) -> WearMenuNode {
        WearMenuNode::Group {
            label: label.into(),
            priority,
            children,
        }
    }

    fn collect_all_leaf_params(nodes: &[WearMenuNode], out: &mut Vec<String>) {
        for n in nodes {
            match n {
                WearMenuNode::Leaf(s) => out.extend(s.params.iter().cloned()),
                WearMenuNode::Group { children, .. } => collect_all_leaf_params(children, out),
            }
        }
    }

    fn assert_all_rings_within_cap(nodes: &[WearMenuNode], cap: usize) {
        assert!(nodes.len() <= cap, "ring len {} > cap {cap}", nodes.len());
        for n in nodes {
            if let WearMenuNode::Group { children, .. } = n {
                assert!(!children.is_empty());
                assert_all_rings_within_cap(children, cap);
            }
        }
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn equip_submenu_constants_filter_dedup_and_root_label() {
        assert_eq!(MP_CMD_EQUIP_HELD_OPT, "mp_equip_held_opt");
        assert_eq!(EQUIP_SUBMENU_POOL_SIZE, 8);
        assert_eq!(EQUIP_SUBMENU_INITIAL_NODES, 16);
        assert_eq!(EQUIP_SUBMENU_MAX_NODES, 64);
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

    #[test]
    fn nested_wear_menu_tree_preserves_rope_hierarchy_prunes_collapses_and_paginates() {
        // Rope-style 3-level hierarchy wrapped in a single top-level `"Wear..."` folder plus a
        // non-wear `"Hold / Store"` branch, a single-child folder, and a duplicate sibling leaf.
        let raw_rope = vec![
            group(
                "Hold / Store",
                50,
                vec![
                    leaf("Hold in right hand", "rhand", 10),
                    leaf("Store in pocket", "store", 5),
                ],
            ),
            group(
                "Wear...",
                40,
                vec![
                    group(
                        "Wear on arms...",
                        30,
                        vec![
                            leaf("Wrists behind back", "wrists_back", 20),
                            leaf("wrists behind back", "WRISTS_BACK", 19), // duplicate
                            group(
                                "Advanced elbows...",
                                15,
                                vec![
                                    leaf("Box tie", "box_tie", 14),
                                    leaf("Strict elbows", "elbows_strict", 13),
                                ],
                            ),
                        ],
                    ),
                    group(
                        "Wear on legs...",
                        25,
                        vec![
                            leaf("Ankles together", "ankles", 20),
                            leaf("Hogtie", "hogtie", 18),
                        ],
                    ),
                    // Single-child group must collapse straight to its leaf!
                    group(
                        "Single wrapper",
                        10,
                        vec![leaf("Waist harness", "waist", 9)],
                    ),
                ],
            ),
        ];

        let normalized = normalize_wear_menu_tree(raw_rope, EQUIP_SUBMENU_POOL_SIZE);
        // Root single-group `"Wear..."` unwrapped -> 3 top-level entries: arms group, legs group,
        // and collapsed `"Waist harness"` leaf!
        assert_eq!(normalized.len(), 3);
        match &normalized[0] {
            WearMenuNode::Group {
                label, children, ..
            } => {
                assert_eq!(label, "Wear on arms...");
                assert_eq!(children.len(), 2); // duplicate removed, nested 3rd-level group preserved!
                assert!(matches!(
                    &children[1],
                    WearMenuNode::Group { label, children, .. }
                    if label == "Advanced elbows..." && children.len() == 2
                ));
            }
            other => panic!("expected arms group, got {other:?}"),
        }
        assert!(matches!(
            &normalized[1],
            WearMenuNode::Group { label, children, .. }
            if label == "Wear on legs..." && children.len() == 2
        ));
        assert!(matches!(
            &normalized[2],
            WearMenuNode::Leaf(spec) if spec.label == "Waist harness" && spec.params == vec!["waist"]
        ));
        // Total nodes: arms(1) + wrists(1) + elbows(1) + box(1) + strict(1) + legs(1) + ankles(1) + hogtie(1) + waist(1) = 9.
        assert_eq!(count_wear_menu_nodes(&normalized), 9);

        // Overflow pagination: 17 sibling leaves -> 7 + More...(7 + More...(3)), zero leaves dropped!
        let many: Vec<WearMenuNode> = (0..17)
            .map(|i| leaf(&format!("Tie {i}"), &format!("tie_{i}"), 100 - i))
            .collect();
        let paginated = normalize_wear_menu_tree(many, EQUIP_SUBMENU_POOL_SIZE);
        assert_all_rings_within_cap(&paginated, EQUIP_SUBMENU_POOL_SIZE);
        assert_eq!(paginated.len(), 8);
        assert!(matches!(
            paginated.last(),
            Some(WearMenuNode::Group { label, children, .. })
            if label == EQUIP_SUBMENU_MORE_LABEL && children.len() == 8
        ));
        let mut all_params = Vec::new();
        collect_all_leaf_params(&paginated, &mut all_params);
        assert_eq!(all_params.len(), 17);
        assert_eq!(all_params[0], "tie_0");
        assert_eq!(all_params[16], "tie_16");
    }
}
