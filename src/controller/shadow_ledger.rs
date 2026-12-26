//! Client-side mirrored authoritative state (`ShadowLedger`) for seamless zero-reload
//! automatic Host Migration (`#215`).
//!
//! Every client continuously mirrors `Ch1` authoritative broadcasts (`DoorState`, `ElevatorSync`,
//! `SpawnEntity`, `DespawnEntity`, `ItemOwnerSync`, `ItemLockSync`, `ItemSecuritySync`,
//! `ItemQuantitySync`, `TetherSync`, `LooseItemTransform`, `OwnershipGrant`/`Release`,
//! `PeerJoined`/`PeerLeft`/`AppearanceUpdate`, `CharacterVitalsSync`, `CharacterSplatsSync`).
//! When elected as the new Host, [`ShadowLedger::promote_to_host`] cleans up the departed Host's
//! leases/hand-held items/tethers and yields ready-to-run Host state + a `Ch1` reconcile burst.

use crate::controller::leash_table::LeashTable;
use crate::ownership::{OwnershipEntry, OwnershipTable};
use crate::protocol::{
    CarryStyle, CharacterAppearance, CharacterSitState, CharacterSplatsData, CharacterVitalsData,
    DoorAction, ElevatorAction, ItemLockSyncData, ItemOwnerSyncData, ItemQuantitySyncData,
    ItemSecuritySyncData, LeashEntry, LooseItemTransformData, NetVec3, OwnershipKind, Packet,
    PeerInfo, PersistentGuid, STATE_HEAL_PEER_ID, SpawnEntityData, TetherSyncData,
};
use crate::transport::CarryTable;
use crate::transport::items_ledger::HostEntityLedger;
use std::collections::HashMap;

/// Mirrored state for a scene `Proto.Door` (`PersistentGuid`).
#[derive(Debug, Clone, PartialEq)]
pub struct DoorLedgerRecord {
    pub door_guid: PersistentGuid,
    pub action: DoorAction,
    pub locked: bool,
    pub open: bool,
}

/// Mirrored state for a scene `Proto.Elevator` (`PersistentGuid`).
#[derive(Debug, Clone, PartialEq)]
pub struct ElevatorLedgerRecord {
    pub elevator_guid: PersistentGuid,
    pub action: ElevatorAction,
    pub target_floor_index: i32,
    pub cabin_pos: NetVec3,
}

/// Complete authoritative Host state promoted from a Client's [`ShadowLedger`] on migration.
pub struct PromotedHostState {
    pub entity_ledger: HostEntityLedger,
    pub ownership: OwnershipTable,
    pub carry_table: CarryTable,
    pub leash_table: LeashTable,
    pub latest_vitals: HashMap<u32, CharacterVitalsData>,
    pub latest_splats: HashMap<u32, CharacterSplatsData>,
    pub latest_sit: HashMap<u32, CharacterSitState>,
    pub known_peers: HashMap<u32, PeerInfo>,
    pub next_peer_id: u32,
    pub scene_handle: i32,
    /// Ordered `Ch1` reconcile burst to deliver to reconnecting peers (departed `PeerLeft`,
    /// released ownership leases, dropped hand-held items, cleared tethers, elevator/door states).
    pub reconcile_packets: Vec<Packet>,
}

/// Client-side shadow mirror of all Host-authoritative session ledgers.
#[derive(Default)]
pub struct ShadowLedger {
    pub entity_ledger: HostEntityLedger,
    pub ownership: OwnershipTable,
    pub carry_table: CarryTable,
    pub leash_table: LeashTable,
    pub latest_vitals: HashMap<u32, CharacterVitalsData>,
    pub latest_splats: HashMap<u32, CharacterSplatsData>,
    pub latest_sit: HashMap<u32, CharacterSitState>,
    pub doors: HashMap<PersistentGuid, DoorLedgerRecord>,
    pub elevators: HashMap<PersistentGuid, ElevatorLedgerRecord>,
    pub peers: HashMap<u32, PeerInfo>,
    pub peer_positions: HashMap<u32, NetVec3>,
    pub scene_handle: i32,
    pub next_peer_id: u32,
}

impl ShadowLedger {
    pub fn new() -> Self {
        Self {
            next_peer_id: 2,
            ..Self::default()
        }
    }

    pub fn clear(&mut self) {
        self.entity_ledger.clear();
        self.ownership.clear();
        self.carry_table.clear();
        self.leash_table.clear();
        self.latest_vitals.clear();
        self.latest_splats.clear();
        self.latest_sit.clear();
        self.doors.clear();
        self.elevators.clear();
        self.peers.clear();
        self.peer_positions.clear();
        self.scene_handle = 0;
        self.next_peer_id = 2;
    }

    #[inline]
    fn bump_next_peer_id(&mut self, seen_peer_id: u32) {
        if seen_peer_id >= self.next_peer_id {
            self.next_peer_id = seen_peer_id.saturating_add(1);
        }
    }

    pub fn record_welcome(&mut self, scene_handle: i32, peers: &[PeerInfo]) {
        self.scene_handle = scene_handle;
        for info in peers {
            self.bump_next_peer_id(info.peer_id);
            self.peers.insert(info.peer_id, info.clone());
        }
    }

    pub fn record_peer_joined(&mut self, info: PeerInfo) {
        self.bump_next_peer_id(info.peer_id);
        self.peers.insert(info.peer_id, info);
    }

    pub fn record_peer_left(&mut self, peer_id: u32) {
        self.peers.remove(&peer_id);
        self.peer_positions.remove(&peer_id);
        self.latest_vitals.remove(&peer_id);
        self.latest_splats.remove(&peer_id);
        self.latest_sit.remove(&peer_id);
        let _ = self.carry_table.remove_peer(peer_id);
        let _ = self.leash_table.remove_peer(peer_id);
        let _ = self.ownership.release_all_for_peer(peer_id);
    }

    pub fn record_appearance(&mut self, peer_id: u32, appearance: CharacterAppearance) {
        if let Some(peer) = self.peers.get_mut(&peer_id) {
            if !appearance.template_name.trim().is_empty() {
                peer.preset = appearance.template_name.trim().to_string();
            }
            peer.appearance = appearance;
        }
    }

    pub fn record_peer_pos(&mut self, peer_id: u32, pos: NetVec3) {
        if pos != NetVec3::ZERO {
            self.peer_positions.insert(peer_id, pos);
        }
    }

    pub fn record_door(
        &mut self,
        door_guid: PersistentGuid,
        action: DoorAction,
        locked: bool,
        open: bool,
    ) {
        if door_guid.is_empty() {
            return;
        }
        self.doors.insert(
            door_guid,
            DoorLedgerRecord {
                door_guid,
                action,
                locked,
                open,
            },
        );
    }

    pub fn record_elevator(
        &mut self,
        elevator_guid: PersistentGuid,
        action: ElevatorAction,
        target_floor_index: i32,
        cabin_pos: NetVec3,
    ) {
        if elevator_guid.is_empty() {
            return;
        }
        self.elevators.insert(
            elevator_guid,
            ElevatorLedgerRecord {
                elevator_guid,
                action,
                target_floor_index,
                cabin_pos,
            },
        );
    }

    pub fn record_spawn(&mut self, data: SpawnEntityData) {
        self.entity_ledger.record_spawn(data);
    }

    pub fn record_despawn(&mut self, guid: PersistentGuid) {
        self.entity_ledger.record_despawn(guid, &mut self.ownership);
    }

    pub fn record_item_owner(&mut self, data: ItemOwnerSyncData) {
        self.entity_ledger
            .record_mirrored_owner(data, &mut self.ownership);
    }

    pub fn record_item_lock(&mut self, data: ItemLockSyncData) {
        let _ = self.entity_ledger.record_lock(data);
    }

    pub fn record_item_security(&mut self, data: ItemSecuritySyncData) {
        let _ = self.entity_ledger.record_security(data);
    }

    pub fn record_item_quantity(&mut self, data: ItemQuantitySyncData) {
        let _ = self.entity_ledger.record_quantity(data);
    }

    pub fn record_tether(&mut self, data: TetherSyncData) {
        let _ = self.entity_ledger.record_tether(data);
    }

    pub fn record_loose_transform(&mut self, data: LooseItemTransformData) {
        let _ = self.entity_ledger.record_loose_transform(data);
    }

    pub fn record_ownership_grant(
        &mut self,
        object_guid: PersistentGuid,
        owner_peer_id: u32,
        kind: OwnershipKind,
        is_owner_locked: bool,
        generation: u32,
    ) {
        self.ownership.apply_grant(
            object_guid,
            OwnershipEntry {
                owner_peer_id,
                kind,
                is_owner_locked,
                generation,
            },
        );
    }

    pub fn record_ownership_release(
        &mut self,
        object_guid: PersistentGuid,
        former_owner_peer_id: u32,
    ) {
        self.ownership
            .apply_release(&object_guid, former_owner_peer_id);
    }

    pub fn record_vitals(&mut self, data: CharacterVitalsData) {
        self.latest_vitals.insert(data.peer_id, data);
    }

    pub fn record_splats(&mut self, data: CharacterSplatsData) {
        self.latest_splats.insert(data.peer_id, data);
    }

    pub fn record_sit(&mut self, peer_id: u32, sit: Option<CharacterSitState>) {
        match sit {
            Some(s) => {
                self.latest_sit.insert(peer_id, s);
            }
            None => {
                self.latest_sit.remove(&peer_id);
            }
        }
    }

    pub fn record_carry_state(
        &mut self,
        carrier_peer_id: u32,
        carried_peer_id: u32,
        style: Option<CarryStyle>,
    ) {
        self.carry_table
            .apply_authoritative(carrier_peer_id, carried_peer_id, style);
    }

    pub fn record_leashes(&mut self, leashes: &[LeashEntry]) {
        self.leash_table.apply_authoritative(leashes);
    }

    /// Promote this Client's mirrored state into live authoritative Host state upon winning
    /// Host Migration election, cleaning up `departed_host_peer_id` without losing key items.
    pub fn promote_to_host(
        &mut self,
        departed_host_peer_id: u32,
        new_host_peer_id: u32,
    ) -> PromotedHostState {
        let departed_pos = self
            .peer_positions
            .remove(&departed_host_peer_id)
            .unwrap_or(NetVec3::ZERO);
        self.peers.remove(&departed_host_peer_id);
        self.peers.remove(&new_host_peer_id);
        self.latest_vitals.remove(&departed_host_peer_id);
        self.latest_splats.remove(&departed_host_peer_id);
        self.latest_sit.remove(&departed_host_peer_id);
        self.bump_next_peer_id(departed_host_peer_id);
        self.bump_next_peer_id(new_host_peer_id);

        let mut entity_ledger = std::mem::take(&mut self.entity_ledger);
        let mut ownership = std::mem::take(&mut self.ownership);
        let mut carry_table = std::mem::take(&mut self.carry_table);
        let mut leash_table = std::mem::take(&mut self.leash_table);
        let latest_vitals = std::mem::take(&mut self.latest_vitals);
        let latest_splats = std::mem::take(&mut self.latest_splats);
        let latest_sit = std::mem::take(&mut self.latest_sit);
        let known_peers = std::mem::take(&mut self.peers);

        let mut reconcile_packets = Vec::new();
        if departed_host_peer_id != 0 {
            reconcile_packets.push(Packet::PeerLeft {
                peer_id: departed_host_peer_id,
                reason: "previous host disconnected".to_string(),
            });
            reconcile_packets.extend(carry_table.remove_peer(departed_host_peer_id));
            let _ = leash_table.remove_peer(departed_host_peer_id);
            reconcile_packets.extend(entity_ledger.cleanup_departed_peer(
                departed_host_peer_id,
                departed_pos,
                &mut ownership,
            ));
        }
        reconcile_packets.extend(carry_table.catchup_packets());
        reconcile_packets.push(leash_table.state_packet());

        // Replay tracked doors & elevators so mid-transit cabins / lock toggles reconcile cleanly.
        let mut door_guids: Vec<PersistentGuid> = self.doors.keys().copied().collect();
        door_guids.sort_by_key(|g| g.0);
        for g in door_guids {
            if let Some(d) = self.doors.get(&g) {
                reconcile_packets.push(Packet::DoorState {
                    door_guid: d.door_guid,
                    action: d.action.clone(),
                    locked: d.locked,
                    open: d.open,
                    initiator_peer_id: STATE_HEAL_PEER_ID,
                });
            }
        }
        let mut elev_guids: Vec<PersistentGuid> = self.elevators.keys().copied().collect();
        elev_guids.sort_by_key(|g| g.0);
        for g in elev_guids {
            if let Some(e) = self.elevators.get(&g) {
                reconcile_packets.push(Packet::ElevatorSync {
                    elevator_guid: e.elevator_guid,
                    action: e.action.clone(),
                    target_floor_index: e.target_floor_index,
                    cabin_pos: e.cabin_pos,
                    initiator_peer_id: STATE_HEAL_PEER_ID,
                });
            }
        }

        PromotedHostState {
            entity_ledger,
            ownership,
            carry_table,
            leash_table,
            latest_vitals,
            latest_splats,
            latest_sit,
            known_peers,
            next_peer_id: self.next_peer_id.max(new_host_peer_id.saturating_add(1)),
            scene_handle: self.scene_handle,
            reconcile_packets,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::TargetRef;

    #[test]
    fn shadow_ledger_promotion_drops_hand_items_clears_tethers_and_keeps_survivors() {
        let mut shadow = ShadowLedger::new();
        let peer1 = PeerInfo {
            peer_id: 1,
            player_uid: "u1".to_string(),
            name: "OldHost".to_string(),
            preset: "Sandy".to_string(),
            appearance: CharacterAppearance::default(),
        };
        let peer2 = PeerInfo {
            peer_id: 2,
            player_uid: "u2".to_string(),
            name: "NewHost".to_string(),
            preset: "Virginia".to_string(),
            appearance: CharacterAppearance::default(),
        };
        let peer3 = PeerInfo {
            peer_id: 3,
            player_uid: "u3".to_string(),
            name: "Survivor".to_string(),
            preset: "Kate".to_string(),
            appearance: CharacterAppearance::default(),
        };
        shadow.record_welcome(11, &[peer1, peer2, peer3]);
        shadow.record_peer_pos(1, NetVec3::new(4.0, 1.0, -2.0));

        // 1. Hand-held keycard on Host #1 -> must drop to floor at Host #1's last_pos.
        let keycard_guid = PersistentGuid([0x11; 16]);
        shadow.record_item_owner(ItemOwnerSyncData {
            item_guid: keycard_guid,
            target: TargetRef::PeerBody(1),
            params: vec!["rhand".to_string()],
            level: 0,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: 1,
        });

        // 2. Worn shirt on Host #1 -> removed from ledger (despawns with Peer #1 avatar).
        let shirt_guid = PersistentGuid([0x22; 16]);
        shadow.record_item_owner(ItemOwnerSyncData {
            item_guid: shirt_guid,
            target: TargetRef::PeerBody(1),
            params: vec!["body".to_string()],
            level: 0,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: 1,
        });

        // 3. Worn cuffs on surviving Peer #3 -> MUST remain untouched!
        let peer3_cuffs = PersistentGuid([0x33; 16]);
        shadow.record_item_owner(ItemOwnerSyncData {
            item_guid: peer3_cuffs,
            target: TargetRef::PeerBody(3),
            params: vec!["wrists".to_string()],
            level: 1,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: 1,
        });

        // 4. Active leash tether from Peer #3 to departing Host #1 -> must be cleared!
        let leash_guid = PersistentGuid([0x44; 16]);
        shadow.record_tether(TetherSyncData {
            tether_guid: leash_guid,
            active: true,
            immediate: false,
            source: TargetRef::PeerBody(3),
            target: TargetRef::PeerBody(1),
            tether_data_name: "ShortLeash".to_string(),
            force_ragdoll: false,
            spring_factor: 1.0,
            damper_factor: 0.5,
            min_distance_factor: 0.2,
            max_distance_factor: 1.5,
            initiator_peer_id: 1,
        });

        // 5. Tracked elevator & door.
        let elev_guid = PersistentGuid([0x55; 16]);
        shadow.record_elevator(
            elev_guid,
            ElevatorAction::Call {
                floor_index: 2,
                force: false,
            },
            2,
            NetVec3::new(0.0, 6.0, 0.0),
        );

        let promoted = shadow.promote_to_host(1, 2);
        assert_eq!(promoted.scene_handle, 11);
        assert_eq!(promoted.next_peer_id, 4);
        assert!(promoted.known_peers.contains_key(&3));
        assert!(!promoted.known_peers.contains_key(&1));
        assert!(!promoted.known_peers.contains_key(&2));

        // Keycard dropped to floor at (4, 1, -2); Host #1 shirt removed; Peer #3 cuffs preserved.
        let keycard = promoted
            .entity_ledger
            .get(&keycard_guid)
            .and_then(|r| r.owner.as_ref())
            .expect("keycard retained in ledger");
        assert_eq!(keycard.target, TargetRef::None);
        assert_eq!(keycard.drop_pos, Some(NetVec3::new(4.0, 1.0, -2.0)));
        assert!(promoted.entity_ledger.get(&shirt_guid).is_none());
        let p3_item = promoted
            .entity_ledger
            .get(&peer3_cuffs)
            .and_then(|r| r.owner.as_ref())
            .expect("peer 3 cuffs preserved");
        assert_eq!(p3_item.target, TargetRef::PeerBody(3));

        // Tether cleared in ledger AND present in reconcile_packets.
        let leash = promoted
            .entity_ledger
            .get(&leash_guid)
            .and_then(|r| r.tether.as_ref())
            .expect("leash entry present");
        assert!(!leash.active);

        assert!(
            promoted
                .reconcile_packets
                .iter()
                .any(|p| matches!(p, Packet::PeerLeft { peer_id: 1, .. }))
        );
        assert!(promoted.reconcile_packets.iter().any(|p| matches!(
            p,
            Packet::ItemOwnerSync(o) if o.item_guid == keycard_guid && o.target == TargetRef::None
        )));
        assert!(promoted.reconcile_packets.iter().any(|p| matches!(
            p,
            Packet::TetherSync(t) if t.tether_guid == leash_guid && !t.active
        )));
        assert!(promoted.reconcile_packets.iter().any(|p| matches!(
            p,
            Packet::ElevatorSync { elevator_guid, target_floor_index: 2, .. } if *elevator_guid == elev_guid
        )));
    }
}
