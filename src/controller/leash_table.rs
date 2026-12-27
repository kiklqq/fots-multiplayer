//! Authoritative Co-Op Leash table (`#455`), enforcing mutual exclusion, cycle freedom,
//! tie/take/length adjustments, and automatic cleanup on disconnect/Main Menu.

use crate::chat_rp::AutoRpInteraction;
use crate::controller::MultiplayerController;
use crate::game_sync::peer_ops_state::set_active_leashes_hook_state;
use crate::game_sync::{
    GRAVITY_PRESET_SHIP, get_component_transform, get_transform_position, read_local_character,
};
use crate::protocol::{LeashAnchor, LeashEntry, NetVec3, Packet, PeerActionKind};
use crate::transport::GameToNet;
use crate::ui_state::LogKind;
use fots_modloader_il2cpp::Il2CppApi;
use std::collections::HashMap;

/// Default leash length (meters) when clipping a leash via ActionWheel.
pub const DEFAULT_LEASH_LENGTH_M: f32 = 2.0;
/// Minimum / maximum configurable leash length (meters).
pub const MIN_LEASH_LENGTH_M: f32 = 0.8;
pub const MAX_LEASH_LENGTH_M: f32 = 5.0;

#[inline]
pub fn clamp_leash_length(len: f32) -> f32 {
    if !len.is_finite() {
        return DEFAULT_LEASH_LENGTH_M;
    }
    len.clamp(MIN_LEASH_LENGTH_M, MAX_LEASH_LENGTH_M)
}

/// Authoritative active leash table (`leashed_peer_id -> LeashEntry`).
///
/// Invariants:
/// - No self-leash (`holder != leashed`).
/// - No circular leash loops (`A -> B -> ... -> A`).
/// - At most 1 active leash per `leashed_peer_id`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct LeashTable {
    entries: HashMap<u32, LeashEntry>,
}

impl LeashTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub fn get(&self, leashed_peer_id: u32) -> Option<LeashEntry> {
        self.entries.get(&leashed_peer_id).copied()
    }

    /// Snapshot all active leashes in deterministic order by `leashed_peer_id`.
    pub fn snapshot(&self) -> Vec<LeashEntry> {
        let mut out: Vec<LeashEntry> = self.entries.values().copied().collect();
        out.sort_by_key(|e| e.leashed_peer_id);
        out
    }

    /// Build a `Packet::LeashState` snapshot for `Ch1` broadcast / late-join catchup.
    pub fn state_packet(&self) -> Packet {
        Packet::LeashState {
            leashes: self.snapshot(),
        }
    }

    /// Replace all entries from an authoritative Host `Packet::LeashState`.
    pub fn apply_authoritative(&mut self, leashes: &[LeashEntry]) {
        self.entries.clear();
        for &entry in leashes {
            if entry.leashed_peer_id != 0 {
                self.entries.insert(entry.leashed_peer_id, entry);
            }
        }
    }

    /// Returns `true` if attaching `leashed_peer_id -> Peer(holder_peer_id)` would form a cycle
    /// (e.g. `A` leashed to `B` while `B` is directly or transitively leashed to `A`).
    fn would_create_cycle(&self, holder_peer_id: u32, leashed_peer_id: u32) -> bool {
        if holder_peer_id == leashed_peer_id {
            return true;
        }
        let mut cur = holder_peer_id;
        for _ in 0..=self.entries.len() {
            match self.entries.get(&cur).map(|e| e.anchor) {
                Some(LeashAnchor::Peer(next)) => {
                    if next == leashed_peer_id {
                        return true;
                    }
                    cur = next;
                }
                _ => return false,
            }
        }
        true
    }

    /// Clip a leash onto `leashed_peer_id` held by `holder_peer_id` (or take over an existing leash).
    pub fn start_leash(
        &mut self,
        holder_peer_id: u32,
        leashed_peer_id: u32,
        max_length_m: f32,
    ) -> bool {
        if holder_peer_id == 0
            || leashed_peer_id == 0
            || self.would_create_cycle(holder_peer_id, leashed_peer_id)
        {
            return false;
        }
        let len = clamp_leash_length(max_length_m);
        self.entries.insert(
            leashed_peer_id,
            LeashEntry {
                leashed_peer_id,
                anchor: LeashAnchor::Peer(holder_peer_id),
                max_length_m: len,
            },
        );
        true
    }

    /// Take over an existing leash onto `new_holder_peer_id`, preserving its current length.
    pub fn take_leash(&mut self, new_holder_peer_id: u32, leashed_peer_id: u32) -> bool {
        let len = self
            .entries
            .get(&leashed_peer_id)
            .map(|e| e.max_length_m)
            .unwrap_or(DEFAULT_LEASH_LENGTH_M);
        self.start_leash(new_holder_peer_id, leashed_peer_id, len)
    }

    /// Unclip the active leash on `leashed_peer_id`.
    pub fn stop_leash(&mut self, leashed_peer_id: u32) -> bool {
        self.entries.remove(&leashed_peer_id).is_some()
    }

    /// Tie an existing leash (or freshly tie `leashed_peer_id`) to a fixed world coordinate.
    pub fn tie_at(&mut self, leashed_peer_id: u32, pos: NetVec3) -> bool {
        if leashed_peer_id == 0 || !pos.x.is_finite() || !pos.y.is_finite() || !pos.z.is_finite() {
            return false;
        }
        let len = self
            .entries
            .get(&leashed_peer_id)
            .map(|e| e.max_length_m)
            .unwrap_or(DEFAULT_LEASH_LENGTH_M);
        self.entries.insert(
            leashed_peer_id,
            LeashEntry {
                leashed_peer_id,
                anchor: LeashAnchor::WorldPoint(pos),
                max_length_m: len,
            },
        );
        true
    }

    /// Adjust the length of an active leash for `leashed_peer_id`.
    pub fn set_length(&mut self, leashed_peer_id: u32, max_length_m: f32) -> bool {
        let Some(entry) = self.entries.get_mut(&leashed_peer_id) else {
            return false;
        };
        entry.max_length_m = clamp_leash_length(max_length_m);
        true
    }

    /// Clear all leashes where `peer_id` is either the leashed wearer OR the peer holder.
    pub fn remove_peer(&mut self, peer_id: u32) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|&leashed, e| leashed != peer_id && e.anchor != LeashAnchor::Peer(peer_id));
        self.entries.len() != before
    }
}

impl MultiplayerController {
    /// Apply an authoritative Host `LeashState` snapshot onto `leash_table`, `shadow_ledger`,
    /// and the lock-free hook mirror (`#455`/`#459`).
    pub(crate) fn apply_authoritative_leashes(&mut self, leashes: Vec<LeashEntry>) {
        self.shadow_ledger.record_leashes(&leashes);
        self.leash_table.apply_authoritative(&leashes);
        set_active_leashes_hook_state(self.local_peer_id, &self.leash_table.snapshot());
    }

    /// Dispatch a local Co-Op Leash action (from radial ActionWheel or F9 Players UI) with auto-`/me`.
    pub(crate) fn send_local_leash_action(
        &mut self,
        target_peer_id: u32,
        mut action: PeerActionKind,
    ) {
        if target_peer_id == 0 {
            return;
        }
        if let PeerActionKind::LeashTieAt { pos } = action
            && pos == NetVec3::ZERO
        {
            let tie_pos = if Il2CppApi::get().is_some()
                && let Some(lc) = unsafe { read_local_character() }
            {
                unsafe { crate::avatar::resolve_local_right_hand_world_pos(lc) }.unwrap_or_else(
                    || {
                        let foot = unsafe { get_component_transform(lc) }
                            .and_then(|tf| unsafe { get_transform_position(tf) })
                            .map(NetVec3::from)
                            .or(self.prev_local_pos);
                        crate::avatar::sanitize_peer_hand_tie_pos(None, foot)
                    },
                )
            } else {
                crate::avatar::sanitize_peer_hand_tie_pos(None, self.prev_local_pos)
            };
            action = PeerActionKind::LeashTieAt { pos: tie_pos };
        }
        let target_name = if target_peer_id == self.local_peer_id {
            self.profile.player_name.clone()
        } else {
            self.peer_display_name(target_peer_id)
        };
        match action {
            PeerActionKind::LeashStart { .. } => {
                self.emit_auto_rp_interaction(AutoRpInteraction::LeashClip {
                    target: &target_name,
                });
            }
            PeerActionKind::LeashStop => {
                self.emit_auto_rp_interaction(AutoRpInteraction::LeashUnclip {
                    target: &target_name,
                });
            }
            PeerActionKind::LeashYank => {
                self.emit_auto_rp_interaction(AutoRpInteraction::LeashYank {
                    target: &target_name,
                });
            }
            PeerActionKind::LeashTieAt { .. } => {
                self.emit_auto_rp_interaction(AutoRpInteraction::LeashTie {
                    target: &target_name,
                });
            }
            PeerActionKind::LeashSetLength { .. } => {}
            _ => return,
        }
        if let Some(rt) = &self.runtime {
            let _ = rt.send(GameToNet::SendPeerAction {
                target_peer_id,
                action,
            });
        }
        self.push_log(
            LogKind::System,
            None,
            format!("Leash action {action:?} -> {target_name} (#{target_peer_id})"),
        );
    }

    /// Per-frame visual catenary chain update + smooth owner-side taut-leash pull physics (`#454`/`#455`).
    pub(crate) fn tick_co_op_leashes(
        &mut self,
        local_char: *mut fots_modloader_il2cpp::Il2CppObject,
        dt_secs: f32,
    ) {
        let leashes = self.leash_table.snapshot();
        let gravity = self
            .latest_host_gravity
            .or(self.last_broadcast_gravity)
            .map(|g| g.gravity)
            .unwrap_or(GRAVITY_PRESET_SHIP);
        unsafe {
            crate::avatar::publish_visual_leashes_for_late_update(
                &leashes,
                self.local_peer_id,
                local_char,
                self.scene_bridge.avatars(),
                gravity,
            );
        }
        if let Some(my_leash) = self.leash_table.get(self.local_peer_id)
            && let Some(anchor_pos) = unsafe {
                crate::avatar::resolve_leash_anchor_world_pos(
                    my_leash.anchor,
                    self.local_peer_id,
                    local_char,
                    self.scene_bridge.avatars(),
                )
            }
        {
            let res = unsafe {
                crate::avatar::tick_local_leashed_physics(
                    local_char,
                    anchor_pos,
                    my_leash.max_length_m,
                    gravity,
                    dt_secs,
                )
            };
            if res == crate::avatar::LeashTickResult::Snapped {
                if let Some(rt) = &self.runtime {
                    let _ = rt.send(GameToNet::SendPeerAction {
                        target_peer_id: self.local_peer_id,
                        action: PeerActionKind::LeashStop,
                    });
                }
                self.push_log(
                    LogKind::System,
                    None,
                    "Leash snapped (>15 m distance) — auto-unleashed",
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leash_table_enforces_no_self_no_cycles_tie_take_length_and_disconnect_cleanup() {
        let mut t = LeashTable::new();
        assert!(!t.start_leash(1, 1, 2.0), "self-leash must be rejected");
        assert!(t.start_leash(1, 2, 2.0));
        assert!(
            !t.start_leash(2, 1, 2.0),
            "direct 2-peer cycle (1->2->1) must be rejected"
        );
        assert!(t.start_leash(2, 3, 1.5), "chain 1 -> 2 -> 3 is acyclic");
        assert!(
            !t.start_leash(3, 1, 2.0),
            "transitive 3-peer cycle (1->2->3->1) must be rejected"
        );

        // Adjust length clamps cleanly into [0.8, 5.0].
        assert!(t.set_length(2, 0.2));
        assert!((t.get(2).unwrap().max_length_m - MIN_LEASH_LENGTH_M).abs() < 1e-5);
        assert!(t.set_length(2, 12.0));
        assert!((t.get(2).unwrap().max_length_m - MAX_LEASH_LENGTH_M).abs() < 1e-5);

        // Tie to world fixture preserves length and breaks peer-chain dependency.
        let wall = NetVec3::new(1.0, 2.0, 3.0);
        assert!(t.tie_at(2, wall));
        assert_eq!(t.get(2).unwrap().anchor, LeashAnchor::WorldPoint(wall));

        // Take leash transfers holder cleanly.
        assert!(t.take_leash(1, 2));
        assert_eq!(t.get(2).unwrap().anchor, LeashAnchor::Peer(1));

        // Disconnect removes any leash where departing peer is holder OR wearer.
        assert!(t.remove_peer(2));
        assert!(t.get(2).is_none());
        assert!(
            t.get(3).is_none(),
            "peer 3 was held by departing peer 2 and must be released"
        );
        assert!(t.is_empty());
    }
}
