//! Phase 2 main-thread controller integration for world items, containers/lockers, restraints,
//! tethers, dynamic spawn/despawn, `PendingEntityQueue` self-healing replay, and loose item
//! physics streaming (15 Hz + reliable rest pose on sleep).

use crate::avatar::peer_id_for_avatar_ptr;
use crate::chat_rp::AutoRpInteraction;
use crate::controller::{
    MultiplayerController, PendingHostWornSnapshot, TrackedLooseItem, LOOSE_ITEM_MIN_SAMPLES,
};
use crate::game_sync::{
    encode_target_ref, lookup_actor_by_guid, normalize_prefab_name, read_canonical_prefab_name,
    read_local_character, resolve_live_drop_pose, resolve_live_spawn_state,
    sample_loose_item_physics, stabilize_loose_item_rigidbody, ApplyEntityResult, LocalGameEvent,
    PendingEntityAction,
};
use crate::plugin::log_info_host;
use crate::protocol::{
    ItemLockSyncData, ItemOwnerSyncData, ItemQuantitySyncData, ItemSecuritySyncData,
    LooseItemTransformData, NetQuat, NetVec3, OwnershipKind, PersistentGuid, SpawnEntityData,
    TargetRef, TetherSyncData, HOST_PEER_ID, STATE_HEAL_PEER_ID,
};
use crate::transport::{GameToNet, NetToGame};
use fots_modloader_il2cpp::Il2CppApi;

/// Loose physics item transform broadcast rate (~15 Hz = 66.7 ms).
const LOOSE_ITEM_STREAM_INTERVAL_SECS: f32 = 1.0 / 15.0;

/// Speed threshold (m/s) below which an awake loose physics item is treated as settled.
const LOOSE_ITEM_REST_SPEED_SQ: f32 = 0.02 * 0.02;

/// Maximum concurrent loose physics items tracked locally for outbound streaming.
const MAX_TRACKED_LOOSE_ITEMS: usize = 32;

impl MultiplayerController {
    /// Forward a single locally hooked Phase 2 `LocalGameEvent` over `GameToNet`.
    pub(crate) fn handle_local_phase2_event(&mut self, ev: LocalGameEvent) {
        if self.runtime.is_none() {
            return;
        }
        let local_char = if Il2CppApi::get().is_some() {
            unsafe { read_local_character() }
        } else {
            None
        };
        let local_pid = self.local_peer_id;

        let outbound = match ev {
            LocalGameEvent::EntitySpawned {
                guid,
                mut prefab,
                is_item,
                mut pos,
                mut rot,
                quantity,
                obj_ptr,
            } => {
                prefab = normalize_prefab_name(&prefab);
                if Il2CppApi::get().is_some() {
                    if let Some(live) = unsafe { resolve_live_spawn_state(guid, obj_ptr, is_item) }
                    {
                        if !live.is_persistent || live.marked_for_destroy {
                            return;
                        }
                        if !live.prefab.is_empty() {
                            prefab = live.prefab;
                        }
                        pos = live.pos;
                        rot = live.rot;
                        if is_item && live.is_loose {
                            self.track_loose_item(guid);
                        }
                    } else if obj_ptr != 0 {
                        // Spawned object was already destroyed before frame drain.
                        return;
                    }
                } else if is_item {
                    self.track_loose_item(guid);
                }
                if prefab.is_empty() {
                    return;
                }
                Some(GameToNet::SpawnEntity(SpawnEntityData {
                    guid,
                    prefab,
                    is_item,
                    pos,
                    rot,
                    quantity,
                    spawner_peer_id: local_pid,
                }))
            }
            LocalGameEvent::EntityDespawned { guid } => {
                self.tracked_loose_items.remove(&guid);
                self.loose_item_out_seq.remove(&guid);
                self.loose_item_seq_filter.remove(&guid);
                Some(GameToNet::DespawnEntity { guid })
            }
            LocalGameEvent::ItemOwnerChanged {
                item_guid,
                old_owner_ptr,
                target_ptr,
                target_guid,
                params,
                level,
                sort_type,
                mut drop_pos,
                mut drop_rot,
                replaced_by_guid,
                replaced_prefab,
                active_obj_ptr,
            } => {
                let target = encode_target_ref(
                    target_ptr,
                    target_guid,
                    local_char,
                    local_pid,
                    self.scene_bridge.avatars(),
                );
                let active_guid = replaced_by_guid.unwrap_or(item_guid);
                let old_target = self.resolve_previous_item_target(
                    item_guid,
                    old_owner_ptr,
                    local_char,
                    local_pid,
                );
                let item_label = self.resolve_rp_item_label(
                    item_guid,
                    active_guid,
                    active_obj_ptr,
                    replaced_prefab.as_deref(),
                );
                if let Some(TargetRef::PeerBody(old_pid)) = old_target {
                    if old_pid != local_pid && target != TargetRef::PeerBody(old_pid) {
                        let target_name = self.peer_display_name(old_pid);
                        self.emit_auto_rp_interaction(AutoRpInteraction::RemoveItem {
                            item: &item_label,
                            target: &target_name,
                        });
                    }
                }
                if let TargetRef::PeerBody(new_pid) = target {
                    if new_pid != local_pid && old_target != Some(TargetRef::PeerBody(new_pid)) {
                        let target_name = self.peer_display_name(new_pid);
                        self.emit_auto_rp_interaction(AutoRpInteraction::PutOnItem {
                            item: &item_label,
                            target: &target_name,
                        });
                    }
                }
                if target == TargetRef::None {
                    // Re-read world pose AFTER `Item::ExecuteOperation("drop")` finishes calling
                    // `Item::Drop(actor)` so we never send pre-drop `(0,0,0)` sky coordinates.
                    if Il2CppApi::get().is_some() {
                        if let Some((live_pos, live_rot)) =
                            unsafe { resolve_live_drop_pose(active_guid, active_obj_ptr) }
                        {
                            drop_pos = Some(live_pos);
                            drop_rot = Some(live_rot);
                        }
                        let drop_obj = if active_obj_ptr != 0 {
                            Some(active_obj_ptr as *mut fots_modloader_il2cpp::Il2CppObject)
                        } else {
                            unsafe { lookup_actor_by_guid(active_guid) }
                        };
                        if let Some(obj) = drop_obj {
                            let _ = unsafe { stabilize_loose_item_rigidbody(obj) };
                        }
                    }
                    self.track_loose_item(active_guid);
                } else {
                    self.tracked_loose_items.remove(&item_guid);
                    self.tracked_loose_items.remove(&active_guid);
                    self.loose_item_seq_filter.remove(&item_guid);
                    self.loose_item_seq_filter.remove(&active_guid);
                }
                Some(GameToNet::ItemOwnerSync(ItemOwnerSyncData {
                    item_guid,
                    target,
                    params,
                    level,
                    sort_type,
                    drop_pos,
                    drop_rot,
                    replaced_by_guid,
                    replaced_prefab: replaced_prefab.map(|p| normalize_prefab_name(&p)),
                    initiator_peer_id: local_pid,
                }))
            }
            LocalGameEvent::ItemLockChanged {
                item_guid,
                locked,
                with_sound,
            } => {
                let prev_locked = self
                    .shadow_ledger
                    .entity_ledger
                    .get(&item_guid)
                    .and_then(|r| r.lock.as_ref())
                    .map(|l| l.locked);
                if prev_locked != Some(locked) {
                    if let Some(remote_pid) = self.resolve_item_remote_wearer(item_guid, local_pid)
                    {
                        let item_label = self.resolve_rp_item_label(item_guid, item_guid, 0, None);
                        let target_name = self.peer_display_name(remote_pid);
                        let action = if locked {
                            AutoRpInteraction::LockItem {
                                item: &item_label,
                                target: &target_name,
                            }
                        } else {
                            AutoRpInteraction::UnlockItem {
                                item: &item_label,
                                target: &target_name,
                            }
                        };
                        self.emit_auto_rp_interaction(action);
                    }
                }
                if !locked {
                    self.on_host_item_unlocked_cancel_timed_lock(item_guid);
                }
                Some(GameToNet::ItemLockSync(ItemLockSyncData {
                    item_guid,
                    locked,
                    with_sound,
                    initiator_peer_id: local_pid,
                }))
            }
            LocalGameEvent::ItemSecurityChanged {
                item_guid,
                security,
                sequence_index,
            } => Some(GameToNet::ItemSecuritySync(ItemSecuritySyncData {
                item_guid,
                security,
                sequence_index,
                initiator_peer_id: local_pid,
            })),
            LocalGameEvent::ItemQuantityChanged {
                item_guid,
                quantity,
            } => Some(GameToNet::ItemQuantitySync(ItemQuantitySyncData {
                item_guid,
                quantity,
                initiator_peer_id: local_pid,
            })),
            LocalGameEvent::TetherChanged {
                tether_guid,
                active,
                immediate,
                source_ptr,
                source_guid,
                target_ptr,
                target_guid,
                tether_data_name,
                force_ragdoll,
                spring_factor,
                damper_factor,
                min_distance_factor,
                max_distance_factor,
            } => {
                let source = encode_target_ref(
                    source_ptr,
                    source_guid,
                    local_char,
                    local_pid,
                    self.scene_bridge.avatars(),
                );
                let target = encode_target_ref(
                    target_ptr,
                    target_guid,
                    local_char,
                    local_pid,
                    self.scene_bridge.avatars(),
                );
                let prev_tether = self
                    .shadow_ledger
                    .entity_ledger
                    .get(&tether_guid)
                    .and_then(|r| r.tether.as_ref())
                    .cloned();
                let prev_active = prev_tether.as_ref().map(|t| t.active);
                if prev_active != Some(active) {
                    let pick_remote = |a: TargetRef, b: TargetRef| match (a, b) {
                        (TargetRef::PeerBody(pid), _) if pid != local_pid => Some(pid),
                        (_, TargetRef::PeerBody(pid)) if pid != local_pid => Some(pid),
                        _ => None,
                    };
                    let remote_pid = pick_remote(source, target).or_else(|| {
                        prev_tether
                            .as_ref()
                            .and_then(|t| pick_remote(t.source, t.target))
                    });
                    if let Some(pid) = remote_pid {
                        let target_name = self.peer_display_name(pid);
                        let action = if active {
                            AutoRpInteraction::AttachTether {
                                target: &target_name,
                            }
                        } else {
                            AutoRpInteraction::DetachTether {
                                target: &target_name,
                            }
                        };
                        self.emit_auto_rp_interaction(action);
                    }
                }
                Some(GameToNet::TetherSync(TetherSyncData {
                    tether_guid,
                    active,
                    immediate,
                    source,
                    target,
                    tether_data_name,
                    force_ragdoll,
                    spring_factor,
                    damper_factor,
                    min_distance_factor,
                    max_distance_factor,
                    initiator_peer_id: local_pid,
                }))
            }
            LocalGameEvent::LooseItemGrabbed { item_guid } => {
                self.track_loose_item(item_guid);
                Some(GameToNet::RequestOwnership {
                    object_guid: item_guid,
                    kind: OwnershipKind::Transient,
                    lock: false,
                })
            }
            LocalGameEvent::DoorAction { .. }
            | LocalGameEvent::ElevatorAction { .. }
            | LocalGameEvent::BodyExpressionChanged(_)
            | LocalGameEvent::CharacterVocal(_)
            | LocalGameEvent::CharacterSpeech(_)
            | LocalGameEvent::CharacterAnim(_)
            | LocalGameEvent::RagdollPoseSampled(_)
            | LocalGameEvent::PeerActionRequested { .. }
            | LocalGameEvent::PeerInventoryOpened { .. }
            | LocalGameEvent::RemotePaired { .. }
            | LocalGameEvent::InjectPeer { .. }
            | LocalGameEvent::TieHeldLeashAt { .. }
            | LocalGameEvent::CarryPutdownRequested => None,
        };

        if let (Some(rt), Some(msg)) = (&self.runtime, outbound) {
            // Mirror client's own outbound Phase 2 mutations into ShadowLedger so promotion is bit-complete.
            match &msg {
                GameToNet::SpawnEntity(d) => self.shadow_ledger.record_spawn(d.clone()),
                GameToNet::DespawnEntity { guid } => self.shadow_ledger.record_despawn(*guid),
                GameToNet::ItemOwnerSync(d) => self.shadow_ledger.record_item_owner(d.clone()),
                GameToNet::ItemLockSync(d) => self.shadow_ledger.record_item_lock(d.clone()),
                GameToNet::ItemSecuritySync(d) => {
                    self.shadow_ledger.record_item_security(d.clone())
                }
                GameToNet::ItemQuantitySync(d) => {
                    self.shadow_ledger.record_item_quantity(d.clone())
                }
                GameToNet::TetherSync(d) => self.shadow_ledger.record_tether(d.clone()),
                GameToNet::LooseItemTransform(d) => {
                    self.shadow_ledger.record_loose_transform(d.clone())
                }
                _ => {}
            }
            let _ = rt.send(msg);
        }
    }

    fn resolve_previous_item_target(
        &self,
        item_guid: PersistentGuid,
        old_owner_ptr: usize,
        local_char: Option<*mut fots_modloader_il2cpp::Il2CppObject>,
        local_pid: u32,
    ) -> Option<TargetRef> {
        if old_owner_ptr != 0 {
            let encoded = encode_target_ref(
                old_owner_ptr,
                None,
                local_char,
                local_pid,
                self.scene_bridge.avatars(),
            );
            if encoded != TargetRef::None {
                return Some(encoded);
            }
        }
        self.shadow_ledger
            .entity_ledger
            .get(&item_guid)
            .and_then(|r| r.owner.as_ref())
            .map(|o| o.target)
    }

    fn resolve_item_remote_wearer(&self, item_guid: PersistentGuid, local_pid: u32) -> Option<u32> {
        if let Some(TargetRef::PeerBody(pid)) = self
            .shadow_ledger
            .entity_ledger
            .get(&item_guid)
            .and_then(|r| r.owner.as_ref())
            .map(|o| o.target)
        {
            if pid != local_pid {
                return Some(pid);
            }
        }
        if Il2CppApi::get().is_some() {
            if let Some(item_obj) = unsafe { lookup_actor_by_guid(item_guid) } {
                let owner_ptr: *mut fots_modloader_il2cpp::Il2CppObject = unsafe {
                    fots_modloader_sdk::il2cpp::read_field(
                        item_obj,
                        fots_modloader_sdk::generated::offsets::proto::item::instance::CONTAINED_IN,
                    )
                };
                if let Some(pid) = peer_id_for_avatar_ptr(owner_ptr) {
                    if pid != local_pid {
                        return Some(pid);
                    }
                }
            }
        }
        None
    }

    fn resolve_rp_item_label(
        &self,
        item_guid: PersistentGuid,
        active_guid: PersistentGuid,
        active_obj_ptr: usize,
        replaced_prefab: Option<&str>,
    ) -> String {
        if let Some(p) = replaced_prefab.filter(|s| !s.trim().is_empty()) {
            return p.to_string();
        }
        if Il2CppApi::get().is_some() {
            if active_obj_ptr != 0 {
                let name = unsafe {
                    read_canonical_prefab_name(
                        active_obj_ptr as *mut fots_modloader_il2cpp::Il2CppObject,
                    )
                };
                if !name.is_empty() {
                    return name;
                }
            }
            if let Some(item_obj) = unsafe {
                lookup_actor_by_guid(active_guid).or_else(|| lookup_actor_by_guid(item_guid))
            } {
                let name = unsafe { read_canonical_prefab_name(item_obj) };
                if !name.is_empty() {
                    return name;
                }
            }
        }
        for g in [active_guid, item_guid] {
            if let Some(prefab) = self
                .shadow_ledger
                .entity_ledger
                .get(&g)
                .and_then(|r| r.spawn.as_ref())
                .map(|s| s.prefab.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                return prefab.to_string();
            }
        }
        String::new()
    }

    fn track_loose_item(&mut self, guid: PersistentGuid) {
        if guid.is_empty() {
            return;
        }
        if self.tracked_loose_items.len() >= MAX_TRACKED_LOOSE_ITEMS
            && !self.tracked_loose_items.contains_key(&guid)
        {
            if let Some(first) = self.tracked_loose_items.keys().next().copied() {
                self.tracked_loose_items.remove(&first);
            }
        }
        let next_base = self.loose_item_out_seq.get(&guid).copied().unwrap_or(0);
        self.tracked_loose_items.insert(
            guid,
            TrackedLooseItem {
                seq: next_base,
                remaining_min_samples: LOOSE_ITEM_MIN_SAMPLES,
            },
        );
    }

    #[inline]
    pub(crate) fn is_self_echo(&self, peer_id: u32) -> bool {
        peer_id != STATE_HEAL_PEER_ID && peer_id == self.local_peer_id
    }

    /// Handle an inbound Phase 2 `NetToGame` event, applying immediately or queueing into
    /// `PendingEntityQueue` and sending `RequestEntityState { guid }` on unknown GUIDs.
    pub(crate) fn handle_net_phase2_event(&mut self, ev: NetToGame) {
        let il2cpp_ready = Il2CppApi::get().is_some();
        match ev {
            NetToGame::ApplySpawnEntity(data) => {
                self.shadow_ledger.record_spawn(data.clone());
                if self.is_self_echo(data.spawner_peer_id) {
                    return;
                }
                let guid = data.guid;
                if il2cpp_ready && unsafe { self.scene_bridge.apply_spawn_entity(&data) } {
                    let queued = self.scene_bridge.pending_entities_mut().take_for_guid(guid);
                    for action in queued {
                        self.apply_pending_action(action);
                    }
                }
            }
            NetToGame::ApplyDespawnEntity {
                guid,
                initiator_peer_id,
            } => {
                self.shadow_ledger.record_despawn(guid);
                self.scene_bridge.pending_entities_mut().discard_guid(guid);
                self.tracked_loose_items.remove(&guid);
                self.loose_item_out_seq.remove(&guid);
                self.loose_item_seq_filter.remove(&guid);
                if !self.is_self_echo(initiator_peer_id) && il2cpp_ready {
                    let _ = unsafe { self.scene_bridge.apply_despawn_entity(guid) };
                }
            }
            NetToGame::ApplyItemOwnerSync(data) => {
                self.shadow_ledger.record_item_owner(data.clone());
                if self.is_self_echo(data.initiator_peer_id) {
                    return;
                }
                self.tracked_loose_items.remove(&data.item_guid);
                if data.target != TargetRef::None {
                    self.loose_item_seq_filter.remove(&data.item_guid);
                }
                self.apply_pending_action(PendingEntityAction::Owner(data));
            }
            NetToGame::ApplyItemLockSync(data) => {
                self.shadow_ledger.record_item_lock(data.clone());
                if !data.locked {
                    self.on_host_item_unlocked_cancel_timed_lock(data.item_guid);
                }
                if self.is_self_echo(data.initiator_peer_id) {
                    return;
                }
                self.apply_pending_action(PendingEntityAction::Lock(data));
            }
            NetToGame::ApplyItemSecuritySync(data) => {
                self.shadow_ledger.record_item_security(data.clone());
                if self.is_self_echo(data.initiator_peer_id) {
                    return;
                }
                self.apply_pending_action(PendingEntityAction::Security(data));
            }
            NetToGame::ApplyItemQuantitySync(data) => {
                self.shadow_ledger.record_item_quantity(data.clone());
                if self.is_self_echo(data.initiator_peer_id) {
                    return;
                }
                self.apply_pending_action(PendingEntityAction::Quantity(data));
            }
            NetToGame::ApplyTetherSync(data) => {
                self.shadow_ledger.record_tether(data.clone());
                if self.is_self_echo(data.initiator_peer_id) {
                    return;
                }
                self.apply_pending_action(PendingEntityAction::Tether(data));
            }
            NetToGame::ApplyLooseItemTransform(data) => {
                self.shadow_ledger.record_loose_transform(data.clone());
                if self.is_self_echo(data.owner_peer_id) {
                    return;
                }
                if !self.loose_item_seq_filter.accept(
                    data.item_guid,
                    data.owner_peer_id,
                    data.seq,
                    data.settled,
                ) {
                    return;
                }
                self.tracked_loose_items.remove(&data.item_guid);
                self.apply_pending_action(PendingEntityAction::LooseTransform(data));
            }
            _ => {}
        }
    }

    pub(crate) fn apply_pending_action(&mut self, action: PendingEntityAction) {
        if Il2CppApi::get().is_none() {
            return;
        }
        let local_pid = self.local_peer_id;
        let res = match &action {
            PendingEntityAction::Quantity(d) => unsafe {
                self.scene_bridge.apply_item_quantity_sync(d)
            },
            PendingEntityAction::Owner(d) => unsafe {
                self.scene_bridge.apply_item_owner_sync(d, local_pid)
            },
            PendingEntityAction::Lock(d) => unsafe { self.scene_bridge.apply_item_lock_sync(d) },
            PendingEntityAction::Security(d) => unsafe {
                self.scene_bridge.apply_item_security_sync(d)
            },
            PendingEntityAction::Tether(d) => unsafe {
                self.scene_bridge.apply_tether_sync(d, local_pid)
            },
            PendingEntityAction::LooseTransform(d) => unsafe {
                self.scene_bridge.apply_loose_item_transform(d)
            },
        };
        match res {
            ApplyEntityResult::MissingEntity(missing_guid) => {
                let should_request = self.scene_bridge.pending_entities_mut().enqueue(
                    missing_guid,
                    action,
                    self.sim_time_secs,
                );
                if should_request {
                    if let Some(rt) = &self.runtime {
                        let _ = rt.send(GameToNet::RequestEntityState { guid: missing_guid });
                    }
                }
            }
            ApplyEntityResult::MissingPeerAvatar(peer_id) => {
                self.scene_bridge.pending_entities_mut().enqueue_for_peer(
                    peer_id,
                    action,
                    self.sim_time_secs,
                );
            }
            ApplyEntityResult::Applied | ApplyEntityResult::Failed => {}
        }
    }

    /// Queue Host's snapshot-extracted worn clothes, restraints, locks, security, and active
    /// tethers for `TargetRef::PeerBody(HOST_PEER_ID)`, spawning any missing dynamic/non-repo
    /// items first and replaying immediately if Host's remote avatar is already bound.
    pub(crate) fn queue_host_worn_snapshot(&mut self, worn: PendingHostWornSnapshot) {
        let il2cpp_ready = Il2CppApi::get().is_some();
        let (host_pos, host_rot) = self
            .peers
            .get(&HOST_PEER_ID)
            .map(|p| (p.last_pos, p.last_rot))
            .unwrap_or((NetVec3::ZERO, NetQuat::IDENTITY));
        let now = self.sim_time_secs;
        let item_count = worn.items.len();
        let tether_count = worn.tethers.len();

        for item in worn.items {
            if il2cpp_ready && !item.prefab_name.is_empty() {
                let missing = unsafe { lookup_actor_by_guid(item.item_guid).is_none() };
                if missing {
                    let spawn_data = SpawnEntityData {
                        guid: item.item_guid,
                        prefab: item.prefab_name.clone(),
                        is_item: true,
                        pos: host_pos,
                        rot: host_rot,
                        quantity: item.quantity,
                        spawner_peer_id: STATE_HEAL_PEER_ID,
                    };
                    let _ = unsafe { self.scene_bridge.apply_spawn_entity(&spawn_data) };
                }
            }

            let pending = self.scene_bridge.pending_entities_mut();
            if let Some(quantity) = item.quantity {
                pending.enqueue_for_peer(
                    HOST_PEER_ID,
                    PendingEntityAction::Quantity(ItemQuantitySyncData {
                        item_guid: item.item_guid,
                        quantity,
                        initiator_peer_id: STATE_HEAL_PEER_ID,
                    }),
                    now,
                );
            }
            pending.enqueue_for_peer(
                HOST_PEER_ID,
                PendingEntityAction::Owner(ItemOwnerSyncData {
                    item_guid: item.item_guid,
                    target: TargetRef::PeerBody(HOST_PEER_ID),
                    params: item.attachment_params,
                    level: item.attachment_level,
                    sort_type: 0,
                    drop_pos: None,
                    drop_rot: None,
                    replaced_by_guid: None,
                    replaced_prefab: None,
                    initiator_peer_id: STATE_HEAL_PEER_ID,
                }),
                now,
            );
            if let Some(locked) = item.locked {
                pending.enqueue_for_peer(
                    HOST_PEER_ID,
                    PendingEntityAction::Lock(ItemLockSyncData {
                        item_guid: item.item_guid,
                        locked,
                        with_sound: false,
                        initiator_peer_id: STATE_HEAL_PEER_ID,
                    }),
                    now,
                );
            }
            if let Some(security) = item.security {
                pending.enqueue_for_peer(
                    HOST_PEER_ID,
                    PendingEntityAction::Security(ItemSecuritySyncData {
                        item_guid: item.item_guid,
                        security,
                        sequence_index: 0,
                        initiator_peer_id: STATE_HEAL_PEER_ID,
                    }),
                    now,
                );
            }
        }

        for tether in worn.tethers {
            self.scene_bridge.pending_entities_mut().enqueue_for_peer(
                HOST_PEER_ID,
                PendingEntityAction::Tether(TetherSyncData {
                    tether_guid: tether.tether_guid,
                    active: true,
                    immediate: true,
                    source: tether.source,
                    target: tether.target,
                    tether_data_name: tether.tether_data_name,
                    force_ragdoll: tether.force_ragdoll,
                    spring_factor: tether.spring_factor,
                    damper_factor: tether.damper_factor,
                    min_distance_factor: tether.min_distance_factor,
                    max_distance_factor: tether.max_distance_factor,
                    initiator_peer_id: STATE_HEAL_PEER_ID,
                }),
                now,
            );
        }

        log_info_host(
            "mp-items",
            format!(
                "queued {item_count} Host worn item(s) and {tether_count} tether(s) for PeerBody({HOST_PEER_ID})"
            ),
        );

        if il2cpp_ready && self.scene_bridge.has_remote_proxy(HOST_PEER_ID) {
            self.replay_pending_for_peer(HOST_PEER_ID);
        }
    }

    /// Broadcast freshly equipped local Client starter clothes (`SpawnEntity` + `ItemOwnerSync`)
    /// to Host and all remote peers so everyone sees Client clothed on `PeerBody(local_peer_id)`.
    pub(crate) fn broadcast_equipped_starter_clothes(
        &self,
        equipped: Vec<(SpawnEntityData, ItemOwnerSyncData)>,
    ) {
        if self.local_peer_id == 0 || equipped.is_empty() {
            return;
        }
        let Some(rt) = &self.runtime else {
            return;
        };
        for (spawn, owner) in equipped {
            let _ = rt.send(GameToNet::SpawnEntity(spawn));
            let _ = rt.send(GameToNet::ItemOwnerSync(owner));
        }
    }

    /// Replay all queued `PeerBody(peer_id)` actions right after `bind_peer_avatar(peer_id)`
    /// succeeds (or `local_char` finishes loading).
    pub(crate) fn replay_pending_for_peer(&mut self, peer_id: u32) {
        if Il2CppApi::get().is_none() {
            return;
        }
        let queued = self
            .scene_bridge
            .pending_entities_mut()
            .take_for_peer(peer_id);
        for action in queued {
            self.apply_pending_action(action);
        }
    }

    /// Replay all queued pending entity actions (called when a scene finishes loading or the
    /// `LoadingBarrier` clears).
    pub(crate) fn replay_all_pending_entities(&mut self) {
        if Il2CppApi::get().is_none() || self.scene_bridge.pending_entities().is_empty() {
            return;
        }
        let all = self.scene_bridge.pending_entities_mut().take_all();
        for (_, actions) in all {
            for action in actions {
                self.apply_pending_action(action);
            }
        }
    }

    /// Tick pending-entity TTL eviction and 15 Hz loose physics item streaming (with reliable
    /// `settled = true` rest pose once the rigidbody sleeps).
    pub(crate) fn tick_phase2_items(&mut self, dt_secs: f32, outbound_sync_ok: bool) {
        let _ = self
            .scene_bridge
            .pending_entities_mut()
            .evict_expired(self.sim_time_secs);

        if !outbound_sync_ok || self.tracked_loose_items.is_empty() || Il2CppApi::get().is_none() {
            return;
        }

        self.loose_item_accum_secs += dt_secs;
        if self.loose_item_accum_secs < LOOSE_ITEM_STREAM_INTERVAL_SECS {
            return;
        }
        self.loose_item_accum_secs = 0.0;

        let local_pid = self.local_peer_id;
        let mut to_remove = Vec::new();
        let guids: Vec<PersistentGuid> = self.tracked_loose_items.keys().copied().collect();
        for guid in guids {
            let Some(sample) = (unsafe { sample_loose_item_physics(guid) }) else {
                to_remove.push(guid);
                continue;
            };
            let physically_settled = sample.is_sleeping
                || (sample.vel.length_sq() <= LOOSE_ITEM_REST_SPEED_SQ
                    && sample.ang_vel.length_sq() <= LOOSE_ITEM_REST_SPEED_SQ);
            let remaining_after = self
                .tracked_loose_items
                .get(&guid)
                .map(|t| t.remaining_min_samples.saturating_sub(1))
                .unwrap_or(0);
            let settled = physically_settled && remaining_after == 0;
            let seq = {
                let entry = self.loose_item_out_seq.entry(guid).or_insert(0);
                *entry = entry.wrapping_add(1);
                self.tracked_loose_items.insert(
                    guid,
                    TrackedLooseItem {
                        seq: *entry,
                        remaining_min_samples: remaining_after,
                    },
                );
                *entry
            };
            if let Some(rt) = &self.runtime {
                let _ = rt.send(GameToNet::LooseItemTransform(LooseItemTransformData {
                    item_guid: guid,
                    seq,
                    pos: sample.pos,
                    rot: sample.rot,
                    vel: sample.vel,
                    ang_vel: sample.ang_vel,
                    settled,
                    owner_peer_id: local_pid,
                }));
            }
            if settled {
                to_remove.push(guid);
            }
        }
        for guid in to_remove {
            self.tracked_loose_items.remove(&guid);
        }
    }
}
