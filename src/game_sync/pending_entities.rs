//! Bounded `PendingEntityQueue` (15s TTL) for out-of-order or unloaded-scene Phase 2 entity RPCs.
//!
//! When an incoming `ItemOwnerSync`, `ItemLockSync`, `ItemSecuritySync`, `ItemQuantitySync`,
//! `TetherSync`, or `LooseItemTransform` references a `PersistentGuid` not yet present in the
//! local scene, it is queued here and triggers a deduplicated `RequestEntityState { guid }` to
//! the Host. When `SpawnEntity` arrives (or a scene / `LoadingBarrier` completes), queued actions
//! replay in causal order (`Quantity` -> `Owner` -> `Lock` -> `Security` -> `Tether` -> `Loose`).

use crate::protocol::{
    ItemLockSyncData, ItemOwnerSyncData, ItemQuantitySyncData, ItemSecuritySyncData,
    LooseItemTransformData, PersistentGuid, TetherSyncData,
};
use std::collections::HashMap;

/// Maximum number of distinct unknown GUIDs queued concurrently.
pub const MAX_PENDING_ENTITIES: usize = 256;

/// Maximum queued actions stored per unknown GUID.
pub const MAX_ACTIONS_PER_ENTITY: usize = 16;

/// Maximum queued actions stored per unbound `PeerBody(peer_id)` avatar (covers full outfit +
/// restraints + locks + security + tethers on join).
pub const MAX_ACTIONS_PER_PEER: usize = 128;

/// Time-to-live (seconds) before an unresolved pending entity entry is evicted.
pub const PENDING_ENTITY_TTL_SECS: f64 = 15.0;

/// Time-to-live (seconds) for `PeerBody(peer_id)` buckets (exceeds 60s `LoadingBarrier` / ~30s
/// `LoadGame` so Host/peer worn clothes & restraints never expire while loading).
pub const PENDING_PEER_TTL_SECS: f64 = 90.0;

/// Minimum interval (seconds) between repeated `RequestEntityState` queries for the same GUID.
pub const REQUEST_STATE_COOLDOWN_SECS: f64 = 2.0;

/// Deferred Phase 2 action waiting on an entity GUID to spawn or finish loading.
#[derive(Debug, Clone, PartialEq)]
pub enum PendingEntityAction {
    Quantity(ItemQuantitySyncData),
    Owner(ItemOwnerSyncData),
    Lock(ItemLockSyncData),
    Security(ItemSecuritySyncData),
    Tether(TetherSyncData),
    LooseTransform(LooseItemTransformData),
}

impl PendingEntityAction {
    /// Causal replay priority (lower runs first; guarantees `Security` runs AFTER `Owner`
    /// because `ItemRestraint::AfterSetOwner` resets security).
    #[inline]
    pub const fn causal_order(&self) -> u8 {
        match self {
            Self::Quantity(_) => 0,
            Self::Owner(_) => 1,
            Self::Lock(_) => 2,
            Self::Security(_) => 3,
            Self::Tether(_) => 4,
            Self::LooseTransform(_) => 5,
        }
    }
}

#[derive(Debug, Clone)]
struct PendingBucket {
    created_at_secs: f64,
    last_requested_at_secs: Option<f64>,
    actions: Vec<PendingEntityAction>,
}

#[derive(Debug, Clone)]
struct PendingPeerBucket {
    created_at_secs: f64,
    actions: Vec<PendingEntityAction>,
}

/// Bounded queue holding Phase 2 RPCs whose target/item GUID or `PeerBody(peer_id)` avatar is not
/// yet live locally.
#[derive(Debug, Default)]
pub struct PendingEntityQueue {
    buckets: HashMap<PersistentGuid, PendingBucket>,
    peer_buckets: HashMap<u32, PendingPeerBucket>,
}

impl PendingEntityQueue {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.buckets.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty() && self.peer_buckets.is_empty()
    }

    #[inline]
    pub fn action_count_for(&self, guid: &PersistentGuid) -> usize {
        self.buckets.get(guid).map_or(0, |b| b.actions.len())
    }

    #[inline]
    pub fn peer_action_count(&self, peer_id: u32) -> usize {
        self.peer_buckets
            .get(&peer_id)
            .map_or(0, |b| b.actions.len())
    }

    pub fn clear(&mut self) {
        self.buckets.clear();
        self.peer_buckets.clear();
    }

    /// Enqueue `action` keyed by `missing_guid` at simulation time `now_secs`.
    ///
    /// Returns `true` if the caller should send `RequestEntityState { guid: missing_guid }` to the Host.
    pub fn enqueue(
        &mut self,
        missing_guid: PersistentGuid,
        action: PendingEntityAction,
        now_secs: f64,
    ) -> bool {
        if missing_guid.is_empty() {
            return false;
        }
        self.evict_expired(now_secs);

        if !self.buckets.contains_key(&missing_guid) && self.buckets.len() >= MAX_PENDING_ENTITIES {
            if let Some(oldest_guid) = self
                .buckets
                .iter()
                .min_by(|a, b| {
                    a.1.created_at_secs
                        .partial_cmp(&b.1.created_at_secs)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(&g, _)| g)
            {
                self.buckets.remove(&oldest_guid);
            }
        }

        let bucket = self
            .buckets
            .entry(missing_guid)
            .or_insert_with(|| PendingBucket {
                created_at_secs: now_secs,
                last_requested_at_secs: None,
                actions: Vec::new(),
            });

        // Coalesce latest LooseTransform / Security / Quantity / Lock to prevent queue bloat.
        let replaced_existing = match &action {
            PendingEntityAction::LooseTransform(_) => replace_last_matching(
                &mut bucket.actions,
                |a| matches!(a, PendingEntityAction::LooseTransform(_)),
                action.clone(),
            ),
            PendingEntityAction::Security(_) => replace_last_matching(
                &mut bucket.actions,
                |a| matches!(a, PendingEntityAction::Security(_)),
                action.clone(),
            ),
            PendingEntityAction::Quantity(_) => replace_last_matching(
                &mut bucket.actions,
                |a| matches!(a, PendingEntityAction::Quantity(_)),
                action.clone(),
            ),
            PendingEntityAction::Lock(_) => replace_last_matching(
                &mut bucket.actions,
                |a| matches!(a, PendingEntityAction::Lock(_)),
                action.clone(),
            ),
            _ => false,
        };
        if !replaced_existing {
            if bucket.actions.len() >= MAX_ACTIONS_PER_ENTITY {
                bucket.actions.remove(0);
            }
            bucket.actions.push(action);
        }

        let should_request = match bucket.last_requested_at_secs {
            None => true,
            Some(prev) => (now_secs - prev) >= REQUEST_STATE_COOLDOWN_SECS,
        };
        if should_request {
            bucket.last_requested_at_secs = Some(now_secs);
        }
        should_request
    }

    /// Drain all queued actions for `guid` sorted in causal replay order.
    pub fn take_for_guid(&mut self, guid: PersistentGuid) -> Vec<PendingEntityAction> {
        let Some(mut bucket) = self.buckets.remove(&guid) else {
            return Vec::new();
        };
        bucket
            .actions
            .sort_by_key(PendingEntityAction::causal_order);
        bucket.actions
    }

    /// Drain all queued actions across every pending GUID (e.g. on scene load / `LoadingBarrier` clear).
    pub fn take_all(&mut self) -> Vec<(PersistentGuid, Vec<PendingEntityAction>)> {
        self.buckets
            .drain()
            .map(|(guid, mut bucket)| {
                bucket
                    .actions
                    .sort_by_key(PendingEntityAction::causal_order);
                (guid, bucket.actions)
            })
            .collect()
    }

    /// Enqueue a `PeerBody(peer_id)`-dependent action (`ItemOwnerSync` / `TetherSync`) until
    /// `peer_id`'s avatar finishes binding.
    pub fn enqueue_for_peer(&mut self, peer_id: u32, action: PendingEntityAction, now_secs: f64) {
        if peer_id == 0 {
            return;
        }
        self.evict_expired(now_secs);
        let bucket = self
            .peer_buckets
            .entry(peer_id)
            .or_insert_with(|| PendingPeerBucket {
                created_at_secs: now_secs,
                actions: Vec::new(),
            });
        if bucket.actions.len() >= MAX_ACTIONS_PER_PEER {
            bucket.actions.remove(0);
        }
        bucket.actions.push(action);
    }

    /// Drain all queued actions waiting on `peer_id`'s avatar, sorted in causal replay order.
    pub fn take_for_peer(&mut self, peer_id: u32) -> Vec<PendingEntityAction> {
        let Some(mut bucket) = self.peer_buckets.remove(&peer_id) else {
            return Vec::new();
        };
        bucket
            .actions
            .sort_by_key(PendingEntityAction::causal_order);
        bucket.actions
    }

    /// Drop any queued actions for a departed peer.
    pub fn discard_peer(&mut self, peer_id: u32) -> bool {
        self.peer_buckets.remove(&peer_id).is_some()
    }

    /// Drop any queued actions for a GUID confirmed despawned/phantom by the Host.
    pub fn discard_guid(&mut self, guid: PersistentGuid) -> bool {
        self.buckets.remove(&guid).is_some()
    }

    /// Evict expired entries (`PENDING_ENTITY_TTL_SECS` for entity buckets,
    /// `PENDING_PEER_TTL_SECS` for peer avatar buckets), returning how many were removed.
    pub fn evict_expired(&mut self, now_secs: f64) -> usize {
        let before_guid = self.buckets.len();
        self.buckets
            .retain(|_, b| (now_secs - b.created_at_secs) < PENDING_ENTITY_TTL_SECS);
        let before_peer = self.peer_buckets.len();
        self.peer_buckets
            .retain(|_, b| (now_secs - b.created_at_secs) < PENDING_PEER_TTL_SECS);
        (before_guid - self.buckets.len()) + (before_peer - self.peer_buckets.len())
    }
}

fn replace_last_matching<F>(
    vec: &mut [PendingEntityAction],
    pred: F,
    replacement: PendingEntityAction,
) -> bool
where
    F: Fn(&PendingEntityAction) -> bool,
{
    if let Some(slot) = vec.iter_mut().rev().find(|a| pred(a)) {
        *slot = replacement;
        true
    } else {
        false
    }
}
