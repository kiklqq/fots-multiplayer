//! Fast lock-free / `RwLock` mirrors of co-op carry state and remote `BOUND_ARMS` status queried
//! by `CanExecuteOperation`, `ExecuteOperation`, and `ActionManager::CarryPutdown` (`#297`/`#305`).

use crate::protocol::CarryStyle;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::{OnceLock, RwLock};

static LOCAL_CARRYING_TARGET_PEER_ID: AtomicU32 = AtomicU32::new(0);
static LOCAL_CARRYING_STYLE_CODE: AtomicU8 = AtomicU8::new(0);
static LOCAL_CARRIED_BY_PEER_ID: AtomicU32 = AtomicU32::new(0);
static BUSY_CARRY_PEER_IDS: OnceLock<RwLock<HashSet<u32>>> = OnceLock::new();
static BOUND_ARMS_PEER_IDS: OnceLock<RwLock<HashSet<u32>>> = OnceLock::new();

fn busy_carry_peers() -> &'static RwLock<HashSet<u32>> {
    BUSY_CARRY_PEER_IDS.get_or_init(|| RwLock::new(HashSet::new()))
}

fn bound_arms_peers() -> &'static RwLock<HashSet<u32>> {
    BOUND_ARMS_PEER_IDS.get_or_init(|| RwLock::new(HashSet::new()))
}

/// Update synced `character_status::BOUND_ARMS` (`1 << 6`) state for remote `peer_id` (`#305` §2).
pub(crate) fn set_peer_bound_arms(peer_id: u32, bound_arms: bool) {
    if peer_id == 0 {
        return;
    }
    let mut guard = bound_arms_peers()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    if bound_arms {
        guard.insert(peer_id);
    } else {
        guard.remove(&peer_id);
    }
}

pub(crate) fn clear_all_peer_bound_arms() {
    bound_arms_peers()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

#[inline]
pub(crate) fn is_peer_hands_bound(peer_id: u32) -> bool {
    peer_id != 0
        && bound_arms_peers()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&peer_id)
}

/// Pure eligibility predicate for `mp_open_inv` (`"Open"`, `#305` §2 / `#388`): requires local
/// player to be standing (`local_mode == 0`) AND the target peer to either have synced
/// `BOUND_ARMS` (`1 << 6`) OR be in ragdoll (`target_mode != 0`).
#[inline]
pub fn can_open_remote_peer_inventory(
    local_mode: i32,
    target_mode: i32,
    target_peer_id: u32,
    target_hands_bound: bool,
) -> bool {
    local_mode == 0 && target_peer_id != 0 && (target_hands_bound || target_mode != 0)
}

/// Pure eligibility predicate for `mp_carry_shoulder` / `mp_carry_front` (`#347`): requires local
/// player to be standing (`local_mode == 0`), the target peer to be in ragdoll (`target_mode != 0`,
/// conscious or unconscious), and neither peer already involved in an active carry.
#[inline]
pub fn can_start_carry_remote_peer(
    local_mode: i32,
    target_mode: i32,
    local_carrying: u32,
    local_carried: u32,
    target_peer_id: u32,
    target_busy: bool,
) -> bool {
    local_mode == 0
        && target_mode != 0
        && local_carrying == 0
        && local_carried == 0
        && target_peer_id != 0
        && !target_busy
}

#[inline]
fn encode_carry_style(style: Option<CarryStyle>) -> u8 {
    match style {
        None => 0,
        Some(CarryStyle::Shoulder) => 1,
        Some(CarryStyle::Front) => 2,
    }
}

#[inline]
pub(crate) fn local_carrying_target_peer_id() -> u32 {
    LOCAL_CARRYING_TARGET_PEER_ID.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn local_carrying_style() -> Option<CarryStyle> {
    match LOCAL_CARRYING_STYLE_CODE.load(Ordering::Acquire) {
        1 => Some(CarryStyle::Shoulder),
        2 => Some(CarryStyle::Front),
        _ => None,
    }
}

#[inline]
pub(crate) fn local_carried_by_peer_id() -> u32 {
    LOCAL_CARRIED_BY_PEER_ID.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn is_peer_busy_in_carry(peer_id: u32) -> bool {
    peer_id != 0
        && busy_carry_peers()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&peer_id)
}

/// Synchronize the lockless carry-state mirror queried by ActionWheel & `CarryPutdown` hooks.
pub(crate) fn set_local_carry_hook_state(
    carrying_target: u32,
    carrying_style: Option<CarryStyle>,
    carried_by: u32,
    busy_peer_ids: &[u32],
) {
    LOCAL_CARRYING_TARGET_PEER_ID.store(carrying_target, Ordering::Release);
    LOCAL_CARRYING_STYLE_CODE.store(encode_carry_style(carrying_style), Ordering::Release);
    LOCAL_CARRIED_BY_PEER_ID.store(carried_by, Ordering::Release);
    let mut guard = busy_carry_peers()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    guard.clear();
    guard.extend(busy_peer_ids.iter().copied());
}
