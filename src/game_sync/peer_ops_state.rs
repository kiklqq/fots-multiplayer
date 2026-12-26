//! Fast lock-free / `RwLock` mirrors of co-op carry state and remote `BOUND_ARMS` status queried
//! by `CanExecuteOperation`, `ExecuteOperation`, and `ActionManager::CarryPutdown` (`#297`/`#305`).

use crate::protocol::{CarryStyle, LeashAnchor, LeashEntry};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::{OnceLock, RwLock};

static LOCAL_CARRYING_TARGET_PEER_ID: AtomicU32 = AtomicU32::new(0);
static LOCAL_CARRYING_STYLE_CODE: AtomicU8 = AtomicU8::new(0);
static LOCAL_CARRIED_BY_PEER_ID: AtomicU32 = AtomicU32::new(0);
static LOCAL_PEER_ID_MIRROR: AtomicU32 = AtomicU32::new(0);
static LOCAL_HELD_LEASH_TARGET_PEER: AtomicU32 = AtomicU32::new(0);
static BUSY_CARRY_PEER_IDS: OnceLock<RwLock<HashSet<u32>>> = OnceLock::new();
static BOUND_ARMS_PEER_IDS: OnceLock<RwLock<HashSet<u32>>> = OnceLock::new();
static COLLAR_PEER_IDS: OnceLock<RwLock<HashSet<u32>>> = OnceLock::new();
static ACTIVE_LEASHES_MIRROR: OnceLock<RwLock<Vec<LeashEntry>>> = OnceLock::new();

fn busy_carry_peers() -> &'static RwLock<HashSet<u32>> {
    BUSY_CARRY_PEER_IDS.get_or_init(|| RwLock::new(HashSet::new()))
}

fn bound_arms_peers() -> &'static RwLock<HashSet<u32>> {
    BOUND_ARMS_PEER_IDS.get_or_init(|| RwLock::new(HashSet::new()))
}

fn collar_peers() -> &'static RwLock<HashSet<u32>> {
    COLLAR_PEER_IDS.get_or_init(|| RwLock::new(HashSet::new()))
}

fn active_leashes_mirror() -> &'static RwLock<Vec<LeashEntry>> {
    ACTIVE_LEASHES_MIRROR.get_or_init(|| RwLock::new(Vec::new()))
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
    collar_peers()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    active_leashes_mirror()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    LOCAL_PEER_ID_MIRROR.store(0, Ordering::Release);
    LOCAL_HELD_LEASH_TARGET_PEER.store(0, Ordering::Release);
}

/// Update synced `character_status::HAS_COLLAR` (`1 << 11`) state for remote `peer_id` (`#455`).
pub(crate) fn set_peer_has_collar(peer_id: u32, has_collar: bool) {
    if peer_id == 0 {
        return;
    }
    let mut guard = collar_peers().write().unwrap_or_else(|e| e.into_inner());
    if has_collar {
        guard.insert(peer_id);
    } else {
        guard.remove(&peer_id);
    }
}

#[inline]
pub(crate) fn is_peer_wearing_collar(peer_id: u32) -> bool {
    peer_id != 0
        && collar_peers()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&peer_id)
}

/// Synchronize the lockless active-leashes mirror queried by ActionWheel hooks (`#455`/`#459`).
pub(crate) fn set_active_leashes_hook_state(local_peer_id: u32, leashes: &[LeashEntry]) {
    LOCAL_PEER_ID_MIRROR.store(local_peer_id, Ordering::Release);
    let held_target = if local_peer_id != 0 {
        leashes
            .iter()
            .find(|e| e.anchor == LeashAnchor::Peer(local_peer_id))
            .map_or(0, |e| e.leashed_peer_id)
    } else {
        0
    };
    LOCAL_HELD_LEASH_TARGET_PEER.store(held_target, Ordering::Release);
    let mut guard = active_leashes_mirror()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    guard.clear();
    guard.extend_from_slice(leashes);
}

#[inline]
pub(crate) fn local_held_leash_target_peer() -> u32 {
    LOCAL_HELD_LEASH_TARGET_PEER.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn hook_local_peer_id() -> u32 {
    LOCAL_PEER_ID_MIRROR.load(Ordering::Acquire)
}

pub(crate) fn hook_leash_for_peer(target_peer_id: u32) -> Option<LeashEntry> {
    if target_peer_id == 0 {
        return None;
    }
    active_leashes_mirror()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .copied()
        .find(|e| e.leashed_peer_id == target_peer_id)
}

/// Pure eligibility predicate for `mp_leash` (`#455`): standing local player, target wears a collar,
/// and target is not already leashed to `local_peer_id`.
#[inline]
pub fn can_leash_remote_peer(
    local_mode: i32,
    local_peer_id: u32,
    target_peer_id: u32,
    target_has_collar: bool,
    existing_leash: Option<LeashEntry>,
) -> bool {
    local_mode == 0
        && local_peer_id != 0
        && target_peer_id != 0
        && target_peer_id != local_peer_id
        && target_has_collar
        && existing_leash.is_none_or(|e| e.anchor != LeashAnchor::Peer(local_peer_id))
}

/// Pure eligibility predicate for `mp_unleash` (`#455`): target is leashed to `local_peer_id` or a world anchor.
#[inline]
pub fn can_unleash_remote_peer(local_peer_id: u32, existing_leash: Option<LeashEntry>) -> bool {
    let Some(entry) = existing_leash else {
        return false;
    };
    matches!(entry.anchor, LeashAnchor::WorldPoint(_))
        || entry.anchor == LeashAnchor::Peer(local_peer_id)
}

/// Pure eligibility predicate for `mp_yank_leash` (`#455`): standing local player holding target's leash.
#[inline]
pub fn can_yank_remote_peer(
    local_mode: i32,
    local_peer_id: u32,
    existing_leash: Option<LeashEntry>,
) -> bool {
    local_mode == 0
        && local_peer_id != 0
        && existing_leash.is_some_and(|e| e.anchor == LeashAnchor::Peer(local_peer_id))
}

/// Pure eligibility predicate for `mp_tie_leash_here` on a `clone_char` (`#459`).
#[inline]
pub fn can_tie_leash_on_clone(
    local_mode: i32,
    local_peer_id: u32,
    existing_leash: Option<LeashEntry>,
) -> bool {
    local_mode == 0
        && local_peer_id != 0
        && existing_leash.is_some_and(|e| e.anchor == LeashAnchor::Peer(local_peer_id))
}

/// Pure eligibility predicate for `mp_take_leash` on a `clone_char` (`#459`): standing local player
/// picking up a peer's leash that is currently tied to a fixed world point.
#[inline]
pub fn can_take_leash_on_clone(
    local_mode: i32,
    local_peer_id: u32,
    existing_leash: Option<LeashEntry>,
) -> bool {
    local_mode == 0
        && local_peer_id != 0
        && existing_leash.is_some_and(|e| matches!(e.anchor, LeashAnchor::WorldPoint(_)))
}

/// Clamp a world `Operable` tie-point position within `max_dist_m` (`<= 3.0m`) of `local_pos` (`#459`).
pub fn clamp_world_tie_pos(
    local_pos: crate::protocol::NetVec3,
    operable_pos: crate::protocol::NetVec3,
    max_dist_m: f32,
) -> crate::protocol::NetVec3 {
    let dx = operable_pos.x - local_pos.x;
    let dy = operable_pos.y - local_pos.y;
    let dz = operable_pos.z - local_pos.z;
    let dist_sq = dx * dx + dy * dy + dz * dz;
    if !dist_sq.is_finite() || max_dist_m <= 0.0 {
        return local_pos;
    }
    let dist = dist_sq.sqrt();
    if dist <= max_dist_m {
        operable_pos
    } else {
        let scale = max_dist_m / dist;
        crate::protocol::NetVec3::new(
            local_pos.x + dx * scale,
            local_pos.y + dy * scale,
            local_pos.z + dz * scale,
        )
    }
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
