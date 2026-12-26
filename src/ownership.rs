//! 2-tier host-arbitrated object ownership table (`Exclusive` vs `Transient` + `is_owner_locked`)
//! and 60-second scene loading readiness barrier (`LoadingBarrier`).

use crate::protocol::{OwnershipKind, PersistentGuid};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Default scene loading barrier timeout (60s accommodates FotS's ~29s `sharedassets2.assets` load).
pub const DEFAULT_LOADING_BARRIER_TIMEOUT: Duration = Duration::from_secs(60);

/// Authoritative ownership record for a replicated scene object.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct OwnershipEntry {
    pub owner_peer_id: u32,
    pub kind: OwnershipKind,
    /// When `true` (held, seated, restrained), ownership cannot be stolen by another peer.
    pub is_owner_locked: bool,
    pub generation: u32,
}

/// Host arbitration result for an [`crate::protocol::Packet::OwnershipRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnershipDecision {
    Granted(OwnershipEntry),
    Denied {
        current_owner: u32,
        reason: &'static str,
    },
}

/// 2-tier ownership registry (`Exclusive` / `Transient` with `is_owner_locked` protection).
#[derive(Debug, Default, Clone)]
pub struct OwnershipTable {
    entries: HashMap<PersistentGuid, OwnershipEntry>,
}

impl OwnershipTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Look up the current ownership entry for `guid`.
    #[inline]
    pub fn get(&self, guid: &PersistentGuid) -> Option<&OwnershipEntry> {
        self.entries.get(guid)
    }

    /// Arbitrate an ownership request on the Host.
    pub fn request(
        &mut self,
        guid: PersistentGuid,
        requester_peer_id: u32,
        kind: OwnershipKind,
        lock: bool,
    ) -> OwnershipDecision {
        if let Some(existing) = self.entries.get_mut(&guid) {
            if existing.owner_peer_id == requester_peer_id {
                existing.kind = kind;
                existing.is_owner_locked = lock;
                existing.generation = existing.generation.wrapping_add(1);
                return OwnershipDecision::Granted(*existing);
            }
            if existing.is_owner_locked {
                return OwnershipDecision::Denied {
                    current_owner: existing.owner_peer_id,
                    reason: "owner locked (held/seated/restrained)",
                };
            }
            if existing.kind == OwnershipKind::Exclusive {
                return OwnershipDecision::Denied {
                    current_owner: existing.owner_peer_id,
                    reason: "exclusive ownership active",
                };
            }
            // Transient & unlocked: allow transfer to requester.
            existing.owner_peer_id = requester_peer_id;
            existing.kind = kind;
            existing.is_owner_locked = lock;
            existing.generation = existing.generation.wrapping_add(1);
            return OwnershipDecision::Granted(*existing);
        }

        let entry = OwnershipEntry {
            owner_peer_id: requester_peer_id,
            kind,
            is_owner_locked: lock,
            generation: 1,
        };
        self.entries.insert(guid, entry);
        OwnershipDecision::Granted(entry)
    }

    /// Release ownership of `guid` if currently owned by `requester_peer_id`.
    ///
    /// Returns `Some(former_owner_peer_id)` when released, `None` if unowned or owned by someone else.
    pub fn release(&mut self, guid: &PersistentGuid, requester_peer_id: u32) -> Option<u32> {
        let is_owner = self
            .entries
            .get(guid)
            .is_some_and(|e| e.owner_peer_id == requester_peer_id);
        if is_owner {
            self.entries.remove(guid);
            Some(requester_peer_id)
        } else {
            None
        }
    }

    /// Force-release every object held by a disconnecting peer, returning the released GUIDs.
    pub fn release_all_for_peer(&mut self, peer_id: u32) -> Vec<PersistentGuid> {
        let released: Vec<PersistentGuid> = self
            .entries
            .iter()
            .filter(|(_, e)| e.owner_peer_id == peer_id)
            .map(|(&g, _)| g)
            .collect();
        for g in &released {
            self.entries.remove(g);
        }
        released
    }

    /// Mirror an authoritative host grant on a client (ignoring stale generations).
    pub fn apply_grant(&mut self, guid: PersistentGuid, entry: OwnershipEntry) -> bool {
        if let Some(existing) = self.entries.get(&guid) {
            if entry.generation < existing.generation {
                return false;
            }
        }
        self.entries.insert(guid, entry);
        true
    }

    /// Mirror an authoritative host release on a client.
    pub fn apply_release(&mut self, guid: &PersistentGuid, former_owner_peer_id: u32) -> bool {
        if self
            .entries
            .get(guid)
            .is_some_and(|e| e.owner_peer_id == former_owner_peer_id)
        {
            self.entries.remove(guid);
            true
        } else {
            false
        }
    }

    /// Clear all ownership entries (e.g. on scene load or disconnect).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Evaluation state of a [`LoadingBarrier`].
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum BarrierState {
    Inactive,
    Waiting,
    AllReady,
    TimedOut,
}

/// Coordinates scene/floor transitions so gameplay resumes once all peers finish loading
/// (with a 60s timeout guard for FotS's ~29s `sharedassets2.assets` load).
#[derive(Debug, Clone)]
pub struct LoadingBarrier {
    active: bool,
    scene_handle: i32,
    expected_peers: HashSet<u32>,
    ready_peers: HashSet<u32>,
    started_at: Option<Instant>,
    timeout: Duration,
}

impl Default for LoadingBarrier {
    fn default() -> Self {
        Self::new(DEFAULT_LOADING_BARRIER_TIMEOUT)
    }
}

impl LoadingBarrier {
    pub fn new(timeout: Duration) -> Self {
        Self {
            active: false,
            scene_handle: 0,
            expected_peers: HashSet::new(),
            ready_peers: HashSet::new(),
            started_at: None,
            timeout,
        }
    }

    /// Start waiting for `expected_peers` to finish loading `scene_handle`.
    pub fn begin(
        &mut self,
        scene_handle: i32,
        expected_peers: impl IntoIterator<Item = u32>,
        now: Instant,
    ) {
        self.active = true;
        self.scene_handle = scene_handle;
        self.expected_peers = expected_peers.into_iter().collect();
        self.ready_peers.clear();
        self.started_at = Some(now);
    }

    /// Record that `peer_id` finished loading `scene_handle`.
    ///
    /// Returns `true` if the barrier just reached `AllReady`.
    pub fn mark_ready(&mut self, peer_id: u32, scene_handle: i32) -> bool {
        if !self.active || self.scene_handle != scene_handle {
            return false;
        }
        if self.expected_peers.contains(&peer_id) {
            self.ready_peers.insert(peer_id);
        }
        self.is_all_ready()
    }

    /// Remove a disconnected peer from the expected set so remaining peers do not stall.
    pub fn remove_peer(&mut self, peer_id: u32) {
        self.expected_peers.remove(&peer_id);
        self.ready_peers.remove(&peer_id);
    }

    /// Complete and deactivate the barrier.
    pub fn clear(&mut self) {
        self.active = false;
        self.expected_peers.clear();
        self.ready_peers.clear();
        self.started_at = None;
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub fn scene_handle(&self) -> i32 {
        self.scene_handle
    }

    #[inline]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    #[inline]
    pub fn is_all_ready(&self) -> bool {
        self.active
            && self
                .expected_peers
                .iter()
                .all(|id| self.ready_peers.contains(id))
    }

    /// Check current barrier status at `now`.
    pub fn evaluate(&self, now: Instant) -> BarrierState {
        if !self.active {
            return BarrierState::Inactive;
        }
        if self.is_all_ready() {
            return BarrierState::AllReady;
        }
        if let Some(start) = self.started_at {
            if now.duration_since(start) >= self.timeout {
                return BarrierState::TimedOut;
            }
        }
        BarrierState::Waiting
    }

    /// Sorted list of peer IDs that have not yet reported `Ready`.
    pub fn pending_peers(&self) -> Vec<u32> {
        if !self.active {
            return Vec::new();
        }
        let mut pending: Vec<u32> = self
            .expected_peers
            .iter()
            .copied()
            .filter(|id| !self.ready_peers.contains(id))
            .collect();
        pending.sort_unstable();
        pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_table_enforces_locked_and_exclusive_vs_transient() {
        let mut table = OwnershipTable::new();
        let item = PersistentGuid([0x11; 16]);

        // Initial transient unlocked grant to peer 2.
        let d1 = table.request(item, 2, OwnershipKind::Transient, false);
        assert!(matches!(
            d1,
            OwnershipDecision::Granted(OwnershipEntry {
                owner_peer_id: 2,
                kind: OwnershipKind::Transient,
                is_owner_locked: false,
                generation: 1
            })
        ));

        // Peer 3 can steal transient unlocked item.
        let d2 = table.request(item, 3, OwnershipKind::Transient, true);
        assert!(matches!(
            d2,
            OwnershipDecision::Granted(OwnershipEntry {
                owner_peer_id: 3,
                is_owner_locked: true,
                generation: 2,
                ..
            })
        ));

        // Peer 2 CANNOT steal while is_owner_locked == true (held/seated/restrained).
        let d3 = table.request(item, 2, OwnershipKind::Exclusive, false);
        assert!(matches!(
            d3,
            OwnershipDecision::Denied {
                current_owner: 3,
                ..
            }
        ));

        // Peer 2 cannot release peer 3's item.
        assert_eq!(table.release(&item, 2), None);
        assert_eq!(table.release(&item, 3), Some(3));

        // Exclusive unlocked item also denies theft until released or disconnect.
        let seat = PersistentGuid([0x22; 16]);
        assert!(matches!(
            table.request(seat, 2, OwnershipKind::Exclusive, false),
            OwnershipDecision::Granted(_)
        ));
        assert!(matches!(
            table.request(seat, 3, OwnershipKind::Exclusive, false),
            OwnershipDecision::Denied {
                current_owner: 2,
                ..
            }
        ));

        // Disconnect releases all entries owned by peer 2.
        let released = table.release_all_for_peer(2);
        assert_eq!(released, vec![seat]);
        assert!(table.is_empty());
    }

    #[test]
    fn loading_barrier_waits_for_all_peers_and_respects_60s_timeout() {
        let t0 = Instant::now();
        let mut barrier = LoadingBarrier::default();
        assert_eq!(barrier.timeout(), Duration::from_secs(60));
        assert_eq!(barrier.evaluate(t0), BarrierState::Inactive);

        barrier.begin(42, [1, 2, 3], t0);
        assert_eq!(
            barrier.evaluate(t0 + Duration::from_secs(29)),
            BarrierState::Waiting
        );
        assert_eq!(barrier.pending_peers(), vec![1, 2, 3]);

        assert!(!barrier.mark_ready(1, 42));
        assert!(!barrier.mark_ready(2, 999)); // wrong scene handle ignored
        assert!(!barrier.mark_ready(2, 42));
        assert_eq!(barrier.pending_peers(), vec![3]);

        // Still waiting at 59s, times out at 60s.
        assert_eq!(
            barrier.evaluate(t0 + Duration::from_secs(59)),
            BarrierState::Waiting
        );
        assert_eq!(
            barrier.evaluate(t0 + Duration::from_secs(60)),
            BarrierState::TimedOut
        );

        // Once peer 3 reports ready (or disconnects), barrier becomes AllReady.
        assert!(barrier.mark_ready(3, 42));
        assert_eq!(
            barrier.evaluate(t0 + Duration::from_secs(30)),
            BarrierState::AllReady
        );
        assert!(barrier.pending_peers().is_empty());
    }
}
