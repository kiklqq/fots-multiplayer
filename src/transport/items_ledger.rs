//! Host-authoritative Phase 2 entity ledger, simultaneous-grab arbitration, and
//! `RequestEntityState` self-healing packet synthesis.

use crate::ownership::{OwnershipDecision, OwnershipTable};
use crate::protocol::{
    seq_more_recent, Channel, ItemLockSyncData, ItemOwnerSyncData, ItemQuantitySyncData,
    ItemSecuritySyncData, LooseItemTransformData, NetQuat, NetVec3, OwnershipKind, Packet,
    PersistentGuid, SpawnEntityData, TargetRef, TetherSyncData, STATE_HEAL_PEER_ID,
};
use crate::transport::{server_broadcast_pkt, server_send_pkt, NetToGame};
use crate::ui_state::PacketCounters;
use crossbeam_channel::Sender;
use renet2::{ClientId, RenetServer};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct LooseSeqState {
    owner_peer_id: u32,
    last_seq: u16,
    settled: bool,
}

/// Per-GUID loose physics item sequence filter rejecting stale/out-of-order `Ch0` updates
/// (including delayed `Ch0` packets arriving after a reliable `Ch1` `settled == true` rest pose).
#[derive(Debug, Default, Clone)]
pub struct LooseItemSequenceFilter {
    states: HashMap<PersistentGuid, LooseSeqState>,
}

impl LooseItemSequenceFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if `(owner_peer_id, seq, settled)` is newer than the last accepted state
    /// for `guid` and should be applied/relayed.
    pub fn accept(
        &mut self,
        guid: PersistentGuid,
        owner_peer_id: u32,
        seq: u16,
        settled: bool,
    ) -> bool {
        if guid.is_empty() {
            return false;
        }
        // Authoritative state-heal packets reset the filter baseline unconditionally.
        if owner_peer_id == STATE_HEAL_PEER_ID {
            self.states.insert(
                guid,
                LooseSeqState {
                    owner_peer_id,
                    last_seq: seq,
                    settled,
                },
            );
            return true;
        }
        match self.states.get_mut(&guid) {
            None => {
                self.states.insert(
                    guid,
                    LooseSeqState {
                        owner_peer_id,
                        last_seq: seq,
                        settled,
                    },
                );
                true
            }
            Some(st) => {
                if st.owner_peer_id != owner_peer_id {
                    st.owner_peer_id = owner_peer_id;
                    st.last_seq = seq;
                    st.settled = settled;
                    return true;
                }
                if st.settled && !settled {
                    if seq_more_recent(seq, st.last_seq) {
                        st.last_seq = seq;
                        st.settled = false;
                        true
                    } else {
                        false
                    }
                } else if settled && !st.settled {
                    if seq == st.last_seq || seq_more_recent(seq, st.last_seq) {
                        st.last_seq = seq;
                        st.settled = true;
                        true
                    } else {
                        false
                    }
                } else if seq_more_recent(seq, st.last_seq) {
                    st.last_seq = seq;
                    st.settled = settled;
                    true
                } else {
                    false
                }
            }
        }
    }

    pub fn remove(&mut self, guid: &PersistentGuid) {
        self.states.remove(guid);
    }

    pub fn clear(&mut self) {
        self.states.clear();
    }
}

/// Returns `true` when `Item::SetOwner` `params` indicate an active hand-held grab (which uses
/// exclusive locked ownership to arbitrate simultaneous grab races) rather than worn clothes or
/// restraints on a character body (which teammates/Host must be able to untie or remove).
fn is_hand_hold_params(params: &[String]) -> bool {
    params.iter().any(|p| {
        let lower = p.trim().to_ascii_lowercase();
        lower.contains("hand")
            || lower.contains("grab")
            || lower.contains("hold")
            || lower.contains("carry")
    })
}

/// Latest authoritative state cached by the Host for a single persistent entity.
#[derive(Debug, Clone, Default)]
pub struct EntityLedgerRecord {
    pub spawn: Option<SpawnEntityData>,
    pub owner: Option<ItemOwnerSyncData>,
    pub lock: Option<ItemLockSyncData>,
    pub security: Option<ItemSecuritySyncData>,
    pub quantity: Option<ItemQuantitySyncData>,
    pub tether: Option<TetherSyncData>,
    pub loose_transform: Option<LooseItemTransformData>,
}

/// Host arbitration outcome for an incoming [`ItemOwnerSyncData`].
#[derive(Debug, Clone, PartialEq)]
pub enum ItemOwnerArbitration {
    /// Ownership transition accepted; broadcast to all peers.
    Accepted(ItemOwnerSyncData),
    /// Ownership conflict (simultaneous grab/equip race); send authoritative rollback only to loser.
    Rejected {
        rollback: ItemOwnerSyncData,
        current_owner: u32,
    },
}

/// Authoritative Host state cache for dynamically spawned/modified items, containers, restraints,
/// tethers, and destroyed GUIDs. Powers `RequestEntityState` self-healing and race arbitration.
#[derive(Debug, Default, Clone)]
pub struct HostEntityLedger {
    entities: HashMap<PersistentGuid, EntityLedgerRecord>,
    destroyed: HashSet<PersistentGuid>,
    loose_seq_filter: LooseItemSequenceFilter,
}

impl HostEntityLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.entities.clear();
        self.destroyed.clear();
        self.loose_seq_filter.clear();
    }

    #[inline]
    pub fn is_destroyed(&self, guid: &PersistentGuid) -> bool {
        self.destroyed.contains(guid)
    }

    #[inline]
    pub fn get(&self, guid: &PersistentGuid) -> Option<&EntityLedgerRecord> {
        self.entities.get(guid)
    }

    #[inline]
    pub fn records(&self) -> &HashMap<PersistentGuid, EntityLedgerRecord> {
        &self.entities
    }

    /// Record a dynamically spawned entity in the Host ledger.
    pub fn record_spawn(&mut self, data: SpawnEntityData) {
        if data.guid.is_empty() {
            return;
        }
        self.destroyed.remove(&data.guid);
        let rec = self.entities.entry(data.guid).or_default();
        if let Some(qty) = data.quantity {
            rec.quantity = Some(ItemQuantitySyncData {
                item_guid: data.guid,
                quantity: qty,
                initiator_peer_id: data.spawner_peer_id,
            });
        }
        rec.spawn = Some(data);
    }

    /// Record an authoritative despawn/destroy and release any ownership lease.
    pub fn record_despawn(&mut self, guid: PersistentGuid, ownership: &mut OwnershipTable) {
        if guid.is_empty() {
            return;
        }
        self.entities.remove(&guid);
        self.loose_seq_filter.remove(&guid);
        self.destroyed.insert(guid);
        if let Some(entry) = ownership.get(&guid).copied() {
            let _ = ownership.release(&guid, entry.owner_peer_id);
        }
    }

    /// Arbitrate an `ItemOwnerSync` transition against `ownership` to prevent simultaneous
    /// locker/floor grab duplication while permitting cross-peer untying/removal of worn clothes
    /// and restraints on `TargetRef::PeerBody(target_pid)`.
    pub fn arbitrate_item_owner(
        &mut self,
        ownership: &mut OwnershipTable,
        mut data: ItemOwnerSyncData,
        sender_peer_id: u32,
    ) -> ItemOwnerArbitration {
        data.initiator_peer_id = sender_peer_id;
        let guid = data.item_guid;
        let is_hand_hold = is_hand_hold_params(&data.params);

        match data.target {
            TargetRef::PeerBody(target_pid) if target_pid == sender_peer_id && is_hand_hold => {
                if let OwnershipDecision::Denied { current_owner, .. } =
                    ownership.request(guid, sender_peer_id, OwnershipKind::Exclusive, true)
                {
                    let rollback = self.build_rollback_owner(guid, current_owner);
                    return ItemOwnerArbitration::Rejected {
                        rollback,
                        current_owner,
                    };
                }
            }
            TargetRef::PeerBody(target_pid) => {
                if let Some(existing) = ownership.get(&guid).copied() {
                    let conflict = existing.owner_peer_id != sender_peer_id
                        && existing.owner_peer_id != target_pid
                        && (existing.is_owner_locked || existing.kind == OwnershipKind::Exclusive);
                    if conflict {
                        let rollback = self.build_rollback_owner(guid, existing.owner_peer_id);
                        return ItemOwnerArbitration::Rejected {
                            rollback,
                            current_owner: existing.owner_peer_id,
                        };
                    }
                    let _ = ownership.release(&guid, existing.owner_peer_id);
                }
                // Worn clothes/restraints on a peer body are NOT owner-locked so Host or
                // teammates can untie, uncuff, or remove them cleanly.
                let _ = ownership.request(guid, target_pid, OwnershipKind::Transient, false);
            }
            TargetRef::WorldGuid(_) | TargetRef::None => {
                if let Some(existing) = ownership.get(&guid).copied() {
                    let conflict = existing.owner_peer_id != sender_peer_id
                        && (existing.is_owner_locked || existing.kind == OwnershipKind::Exclusive);
                    if conflict {
                        let rollback = self.build_rollback_owner(guid, existing.owner_peer_id);
                        return ItemOwnerArbitration::Rejected {
                            rollback,
                            current_owner: existing.owner_peer_id,
                        };
                    }
                    let _ = ownership.release(&guid, existing.owner_peer_id);
                }
            }
        }

        self.destroyed.remove(&guid);
        if let Some(new_guid) = data.replaced_by_guid.filter(|g| !g.is_empty()) {
            self.record_despawn(guid, ownership);
            self.destroyed.remove(&new_guid);
            let new_rec = self.entities.entry(new_guid).or_default();
            if let Some(prefab) = data.replaced_prefab.clone().filter(|s| !s.is_empty()) {
                new_rec.spawn = Some(SpawnEntityData {
                    guid: new_guid,
                    prefab,
                    is_item: true,
                    pos: data.drop_pos.unwrap_or(NetVec3::ZERO),
                    rot: data.drop_rot.unwrap_or(NetQuat::IDENTITY),
                    quantity: None,
                    spawner_peer_id: sender_peer_id,
                });
            }
            let mut replacement_owner = data.clone();
            replacement_owner.item_guid = new_guid;
            replacement_owner.replaced_by_guid = None;
            replacement_owner.replaced_prefab = None;
            new_rec.owner = Some(replacement_owner);
            if let TargetRef::PeerBody(holder) = data.target {
                let (kind, lock) = if holder == sender_peer_id && is_hand_hold {
                    (OwnershipKind::Exclusive, true)
                } else {
                    (OwnershipKind::Transient, false)
                };
                let _ = ownership.request(new_guid, holder, kind, lock);
            }
        } else {
            let rec = self.entities.entry(guid).or_default();
            rec.owner = Some(data.clone());
            if data.target != TargetRef::None {
                rec.loose_transform = None;
                self.loose_seq_filter.remove(&guid);
            }
        }

        ItemOwnerArbitration::Accepted(data)
    }

    fn build_rollback_owner(&self, guid: PersistentGuid, current_owner: u32) -> ItemOwnerSyncData {
        if let Some(mut existing) = self.entities.get(&guid).and_then(|r| r.owner.clone()) {
            // Ensure rollback initiator differs from the losing peer so its receiver applies it.
            existing.initiator_peer_id = current_owner;
            existing.replaced_by_guid = None;
            existing.replaced_prefab = None;
            return existing;
        }
        ItemOwnerSyncData {
            item_guid: guid,
            target: TargetRef::PeerBody(current_owner),
            params: Vec::new(),
            level: 0,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: current_owner,
        }
    }

    pub fn record_lock(&mut self, data: ItemLockSyncData) -> ItemLockSyncData {
        if !data.item_guid.is_empty() {
            self.destroyed.remove(&data.item_guid);
            self.entities.entry(data.item_guid).or_default().lock = Some(data.clone());
        }
        data
    }

    pub fn record_security(&mut self, data: ItemSecuritySyncData) -> ItemSecuritySyncData {
        if !data.item_guid.is_empty() {
            self.destroyed.remove(&data.item_guid);
            self.entities.entry(data.item_guid).or_default().security = Some(data.clone());
        }
        data
    }

    pub fn record_quantity(&mut self, data: ItemQuantitySyncData) -> ItemQuantitySyncData {
        if !data.item_guid.is_empty() {
            self.destroyed.remove(&data.item_guid);
            self.entities.entry(data.item_guid).or_default().quantity = Some(data.clone());
        }
        data
    }

    pub fn record_tether(&mut self, data: TetherSyncData) -> TetherSyncData {
        if !data.tether_guid.is_empty() {
            self.destroyed.remove(&data.tether_guid);
            self.entities.entry(data.tether_guid).or_default().tether = Some(data.clone());
        }
        data
    }

    /// Record a loose world physics transform if its per-GUID sequence is newer than the last
    /// accepted update (rejecting stale `Ch0` frames arriving after `settled == true`).
    pub fn record_loose_transform(&mut self, data: LooseItemTransformData) -> bool {
        let guid = data.item_guid;
        if !self
            .loose_seq_filter
            .accept(guid, data.owner_peer_id, data.seq, data.settled)
        {
            return false;
        }
        self.entities.entry(guid).or_default().loose_transform = Some(data);
        true
    }

    /// Build the ordered self-healing packet sequence responding to `RequestEntityState { guid }`.
    ///
    /// - Explicitly destroyed entity -> `DespawnEntity { guid }`.
    /// - Untracked pre-existing scene GUID (not in `entities` and not in `destroyed`) -> empty
    ///   `Vec` (never destroy untracked scene lockers/furniture/NPCs).
    /// - Known live entity -> `SpawnEntity` (if dynamic) + `ItemQuantitySync` + `ItemOwnerSync` +
    ///   `ItemLockSync` + `ItemSecuritySync` (always after owner!) + `TetherSync` +
    ///   `LooseItemTransform`, tagged with [`STATE_HEAL_PEER_ID`] so receivers never drop replies
    ///   as self-echoes.
    pub fn build_entity_state_response(&self, guid: PersistentGuid) -> Vec<Packet> {
        if self.destroyed.contains(&guid) {
            return vec![Packet::DespawnEntity {
                guid,
                initiator_peer_id: STATE_HEAL_PEER_ID,
            }];
        }
        let Some(rec) = self.entities.get(&guid) else {
            return Vec::new();
        };

        let mut packets = Vec::with_capacity(6);
        if let Some(spawn) = &rec.spawn {
            let mut s = spawn.clone();
            s.spawner_peer_id = STATE_HEAL_PEER_ID;
            packets.push(Packet::SpawnEntity(s));
        }
        if let Some(qty) = &rec.quantity {
            let mut q = qty.clone();
            q.initiator_peer_id = STATE_HEAL_PEER_ID;
            packets.push(Packet::ItemQuantitySync(q));
        }
        if let Some(owner) = &rec.owner {
            let mut o = owner.clone();
            o.initiator_peer_id = STATE_HEAL_PEER_ID;
            packets.push(Packet::ItemOwnerSync(o));
        }
        if let Some(lock) = &rec.lock {
            let mut l = lock.clone();
            l.initiator_peer_id = STATE_HEAL_PEER_ID;
            packets.push(Packet::ItemLockSync(l));
        }
        // Apply security strictly AFTER ItemOwnerSync because ItemRestraint::AfterSetOwner resets security.
        if let Some(sec) = &rec.security {
            let mut s = sec.clone();
            s.initiator_peer_id = STATE_HEAL_PEER_ID;
            packets.push(Packet::ItemSecuritySync(s));
        }
        if let Some(tether) = &rec.tether {
            let mut t = tether.clone();
            t.initiator_peer_id = STATE_HEAL_PEER_ID;
            packets.push(Packet::TetherSync(t));
        }
        if let Some(loose) = &rec.loose_transform {
            if rec
                .owner
                .as_ref()
                .is_none_or(|o| o.target == TargetRef::None)
            {
                let mut l = loose.clone();
                l.owner_peer_id = STATE_HEAL_PEER_ID;
                packets.push(Packet::LooseItemTransform(l));
            }
        }
        packets
    }

    /// Build a globally causally-ordered catch-up packet burst for a newly loaded peer
    /// (`SceneReady`), syncing all live session entities (including existing remote peers'
    /// `PeerBody(peer_id)` clothes/restraints and any Host/world item changes made during the
    /// joining peer's world load) plus confirmed despawns.
    ///
    /// Ordering across all entities: `Despawn` -> `Spawn` -> `Quantity` -> `Owner` -> `Lock` ->
    /// `Security` -> `Tether` -> `LooseTransform`, all tagged with [`STATE_HEAL_PEER_ID`].
    pub fn build_join_catchup_packets(&self) -> Vec<Packet> {
        let mut packets = Vec::new();
        for &guid in &self.destroyed {
            packets.push(Packet::DespawnEntity {
                guid,
                initiator_peer_id: STATE_HEAL_PEER_ID,
            });
        }
        for rec in self.entities.values() {
            if let Some(spawn) = &rec.spawn {
                let mut s = spawn.clone();
                s.spawner_peer_id = STATE_HEAL_PEER_ID;
                packets.push(Packet::SpawnEntity(s));
            }
        }
        for rec in self.entities.values() {
            if let Some(qty) = &rec.quantity {
                let mut q = qty.clone();
                q.initiator_peer_id = STATE_HEAL_PEER_ID;
                packets.push(Packet::ItemQuantitySync(q));
            }
        }
        for rec in self.entities.values() {
            if let Some(owner) = &rec.owner {
                let mut o = owner.clone();
                o.initiator_peer_id = STATE_HEAL_PEER_ID;
                packets.push(Packet::ItemOwnerSync(o));
            }
        }
        for rec in self.entities.values() {
            if let Some(lock) = &rec.lock {
                let mut l = lock.clone();
                l.initiator_peer_id = STATE_HEAL_PEER_ID;
                packets.push(Packet::ItemLockSync(l));
            }
        }
        for rec in self.entities.values() {
            if let Some(sec) = &rec.security {
                let mut s = sec.clone();
                s.initiator_peer_id = STATE_HEAL_PEER_ID;
                packets.push(Packet::ItemSecuritySync(s));
            }
        }
        for rec in self.entities.values() {
            if let Some(tether) = &rec.tether {
                let mut t = tether.clone();
                t.initiator_peer_id = STATE_HEAL_PEER_ID;
                packets.push(Packet::TetherSync(t));
            }
        }
        for rec in self.entities.values() {
            if let Some(loose) = &rec.loose_transform {
                if rec
                    .owner
                    .as_ref()
                    .is_none_or(|o| o.target == TargetRef::None)
                {
                    let mut l = loose.clone();
                    l.owner_peer_id = STATE_HEAL_PEER_ID;
                    packets.push(Packet::LooseItemTransform(l));
                }
            }
        }
        packets
    }

    /// Mirror an authoritative `ItemOwnerSyncData` packet into a client-side `ShadowLedger`
    /// without running grab arbitration (keeps `OwnershipTable` and replacement GUIDs in sync).
    pub fn record_mirrored_owner(
        &mut self,
        data: ItemOwnerSyncData,
        ownership: &mut OwnershipTable,
    ) {
        let guid = data.item_guid;
        if guid.is_empty() {
            return;
        }
        let is_hand_hold = is_hand_hold_params(&data.params);
        self.destroyed.remove(&guid);

        if let Some(new_guid) = data.replaced_by_guid.filter(|g| !g.is_empty()) {
            self.record_despawn(guid, ownership);
            self.destroyed.remove(&new_guid);
            let new_rec = self.entities.entry(new_guid).or_default();
            if let Some(prefab) = data.replaced_prefab.clone().filter(|s| !s.is_empty()) {
                new_rec.spawn = Some(SpawnEntityData {
                    guid: new_guid,
                    prefab,
                    is_item: true,
                    pos: data.drop_pos.unwrap_or(NetVec3::ZERO),
                    rot: data.drop_rot.unwrap_or(NetQuat::IDENTITY),
                    quantity: None,
                    spawner_peer_id: data.initiator_peer_id,
                });
            }
            let mut replacement_owner = data.clone();
            replacement_owner.item_guid = new_guid;
            replacement_owner.replaced_by_guid = None;
            replacement_owner.replaced_prefab = None;
            new_rec.owner = Some(replacement_owner);
            if let TargetRef::PeerBody(holder) = data.target {
                let (kind, lock) = if is_hand_hold {
                    (OwnershipKind::Exclusive, true)
                } else {
                    (OwnershipKind::Transient, false)
                };
                let _ = ownership.request(new_guid, holder, kind, lock);
            }
        } else {
            let rec = self.entities.entry(guid).or_default();
            rec.owner = Some(data.clone());
            if data.target != TargetRef::None {
                rec.loose_transform = None;
                self.loose_seq_filter.remove(&guid);
            }
            match data.target {
                TargetRef::PeerBody(holder) => {
                    if let Some(prev) = ownership.get(&guid).copied() {
                        if prev.owner_peer_id != holder {
                            let _ = ownership.release(&guid, prev.owner_peer_id);
                        }
                    }
                    let (kind, lock) = if is_hand_hold {
                        (OwnershipKind::Exclusive, true)
                    } else {
                        (OwnershipKind::Transient, false)
                    };
                    let _ = ownership.request(guid, holder, kind, lock);
                }
                TargetRef::WorldGuid(_) | TargetRef::None => {
                    if let Some(prev) = ownership.get(&guid).copied() {
                        let _ = ownership.release(&guid, prev.owner_peer_id);
                    }
                }
            }
        }
    }

    /// Clean up a departed peer (especially a departed former Host during automatic Host Migration):
    /// - Releases all ownership leases held by `departed_peer_id` (`OwnershipRelease`).
    /// - Drops any hand-held / exclusively leased items owned by `PeerBody(departed_peer_id)` onto
    ///   the floor at `drop_pos` (`TargetRef::None`) so keycards/tools are never lost.
    /// - Removes non-hand-held worn clothes/restraints owned by `PeerBody(departed_peer_id)` from
    ///   the ledger (they despawn with the departed peer's unbound avatar).
    /// - Clears any active tether anchored to `PeerBody(departed_peer_id)` so leashed surviving
    ///   peers detach cleanly (`TetherSync { active: false }`).
    pub fn cleanup_departed_peer(
        &mut self,
        departed_peer_id: u32,
        drop_pos: NetVec3,
        ownership: &mut OwnershipTable,
    ) -> Vec<Packet> {
        let mut packets = Vec::new();
        let mut exclusive_held: HashSet<PersistentGuid> = HashSet::new();

        let pre_guids: Vec<PersistentGuid> = self.entities.keys().copied().collect();
        for guid in pre_guids {
            if let Some(entry) = ownership.get(&guid) {
                if entry.owner_peer_id == departed_peer_id
                    && (entry.kind == OwnershipKind::Exclusive || entry.is_owner_locked)
                {
                    exclusive_held.insert(guid);
                }
            }
        }

        for released_guid in ownership.release_all_for_peer(departed_peer_id) {
            packets.push(Packet::OwnershipRelease {
                object_guid: released_guid,
                former_owner_peer_id: departed_peer_id,
            });
        }

        let departed_ref = TargetRef::PeerBody(departed_peer_id);
        let mut worn_to_remove = Vec::new();
        let mut guids: Vec<PersistentGuid> = self.entities.keys().copied().collect();
        guids.sort_by_key(|g| g.0);

        for guid in guids {
            let Some(rec) = self.entities.get_mut(&guid) else {
                continue;
            };
            if let Some(owner) = &mut rec.owner {
                if owner.target == departed_ref {
                    let keep_on_floor =
                        is_hand_hold_params(&owner.params) || exclusive_held.contains(&guid);
                    if keep_on_floor {
                        owner.target = TargetRef::None;
                        owner.params.clear();
                        owner.level = 0;
                        owner.drop_pos = Some(drop_pos);
                        owner.drop_rot = Some(NetQuat::IDENTITY);
                        owner.initiator_peer_id = STATE_HEAL_PEER_ID;
                        packets.push(Packet::ItemOwnerSync(owner.clone()));
                    } else {
                        worn_to_remove.push(guid);
                    }
                }
            }
            if let Some(tether) = &mut rec.tether {
                if tether.active && (tether.source == departed_ref || tether.target == departed_ref)
                {
                    tether.active = false;
                    tether.initiator_peer_id = STATE_HEAL_PEER_ID;
                    packets.push(Packet::TetherSync(tether.clone()));
                }
            }
        }

        for guid in worn_to_remove {
            self.entities.remove(&guid);
            self.loose_seq_filter.remove(&guid);
        }

        packets
    }
}

/// Dispatch inbound Phase 2 item/tether/spawn packets received on the Listen-Server host.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_host_item_packet(
    server: &mut RenetServer,
    client_id: ClientId,
    peer_id: u32,
    pkt: Packet,
    ownership: &mut OwnershipTable,
    ledger: &mut HostEntityLedger,
    from_net_tx: &Sender<NetToGame>,
    counters: &mut PacketCounters,
) {
    match pkt {
        Packet::SpawnEntity(mut data) => {
            data.spawner_peer_id = peer_id;
            ledger.record_spawn(data.clone());
            let _ = from_net_tx.send(NetToGame::ApplySpawnEntity(data.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::SpawnEntity(data),
                counters,
            );
        }
        Packet::DespawnEntity { guid, .. } => {
            ledger.record_despawn(guid, ownership);
            let _ = from_net_tx.send(NetToGame::ApplyDespawnEntity {
                guid,
                initiator_peer_id: peer_id,
            });
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::DespawnEntity {
                    guid,
                    initiator_peer_id: peer_id,
                },
                counters,
            );
        }
        Packet::ItemOwnerSync(data) => {
            match ledger.arbitrate_item_owner(ownership, data, peer_id) {
                ItemOwnerArbitration::Accepted(accepted) => {
                    let _ = from_net_tx.send(NetToGame::ApplyItemOwnerSync(accepted.clone()));
                    server_broadcast_pkt(
                        server,
                        Some(client_id),
                        Channel::ReliableOrdered,
                        &Packet::ItemOwnerSync(accepted),
                        counters,
                    );
                }
                ItemOwnerArbitration::Rejected {
                    rollback,
                    current_owner,
                } => {
                    let _ = from_net_tx.send(NetToGame::OwnershipDenied {
                        object_guid: rollback.item_guid,
                        current_owner,
                        reason: "item grab race lost — sent rollback".to_string(),
                    });
                    server_send_pkt(
                        server,
                        client_id,
                        Channel::ReliableOrdered,
                        &Packet::ItemOwnerSync(rollback),
                        counters,
                    );
                }
            }
        }
        Packet::ItemLockSync(mut data) => {
            data.initiator_peer_id = peer_id;
            let saved = ledger.record_lock(data);
            let _ = from_net_tx.send(NetToGame::ApplyItemLockSync(saved.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::ItemLockSync(saved),
                counters,
            );
        }
        Packet::ItemSecuritySync(mut data) => {
            data.initiator_peer_id = peer_id;
            let saved = ledger.record_security(data);
            let _ = from_net_tx.send(NetToGame::ApplyItemSecuritySync(saved.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::ItemSecuritySync(saved),
                counters,
            );
        }
        Packet::ItemQuantitySync(mut data) => {
            data.initiator_peer_id = peer_id;
            let saved = ledger.record_quantity(data);
            let _ = from_net_tx.send(NetToGame::ApplyItemQuantitySync(saved.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::ItemQuantitySync(saved),
                counters,
            );
        }
        Packet::TetherSync(mut data) => {
            data.initiator_peer_id = peer_id;
            let saved = ledger.record_tether(data);
            let _ = from_net_tx.send(NetToGame::ApplyTetherSync(saved.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::TetherSync(saved),
                counters,
            );
        }
        Packet::LooseItemTransform(mut data) => {
            data.owner_peer_id = peer_id;
            let owned_by_other = ownership
                .get(&data.item_guid)
                .is_some_and(|e| e.owner_peer_id != peer_id);
            if !owned_by_other && ledger.record_loose_transform(data.clone()) {
                if data.settled {
                    if let Some(entry) = ownership.get(&data.item_guid).copied() {
                        if entry.owner_peer_id == peer_id
                            && entry.kind == OwnershipKind::Transient
                            && !entry.is_owner_locked
                        {
                            let _ = ownership.release(&data.item_guid, peer_id);
                        }
                    }
                }
                let ch = if data.settled {
                    Channel::ReliableOrdered
                } else {
                    Channel::UnreliableSequenced
                };
                let _ = from_net_tx.send(NetToGame::ApplyLooseItemTransform(data.clone()));
                server_broadcast_pkt(
                    server,
                    Some(client_id),
                    ch,
                    &Packet::LooseItemTransform(data),
                    counters,
                );
            }
        }
        Packet::RequestEntityState { guid } => {
            for resp in ledger.build_entity_state_response(guid) {
                server_send_pkt(server, client_id, Channel::ReliableOrdered, &resp, counters);
            }
        }
        _ => {}
    }
}
