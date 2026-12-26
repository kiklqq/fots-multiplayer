//! Inbound packet dispatch for the Listen-Server host.

use crate::ownership::{LoadingBarrier, OwnershipDecision, OwnershipTable};
use crate::profile::DEFAULT_PRESET;
use crate::protocol::{
    Channel, CharacterAppearance, DoorAction, ElevatorAction, Packet, PeerActionKind, PeerInfo,
    PROTOCOL_VERSION,
};
use crate::transport::items_ledger::{handle_host_item_packet, HostEntityLedger};
use crate::transport::server::{check_and_flush_host_barrier, HostPeerEntry, HostVitalsState};
use crate::transport::{
    server_broadcast_pkt, server_send_pkt, CarryTable, Ch0SequenceFilter, NetToGame,
};
use crate::ui_state::PacketCounters;
use crossbeam_channel::Sender;
use renet2::{ClientId, RenetServer};
use std::collections::HashMap;
use std::time::Instant;

fn derive_door_flags(action: &DoorAction) -> (bool, bool) {
    match action {
        DoorAction::Lock { .. } => (true, false),
        DoorAction::Unlock { .. } => (false, false),
        DoorAction::Open { .. } => (false, true),
        DoorAction::Close { .. } => (false, false),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_host_packet(
    server: &mut RenetServer,
    client_id: ClientId,
    pkt: Packet,
    now: Instant,
    host_peer_id: u32,
    host_epoch: u16,
    host_uid: &str,
    host_name: &str,
    host_preset: &str,
    host_appearance: &CharacterAppearance,
    deferred_welcome: bool,
    scene_handle: i32,
    server_tick: u32,
    reconcile_packets: &[Packet],
    client_to_peer: &mut HashMap<ClientId, u32>,
    peers: &mut HashMap<u32, HostPeerEntry>,
    next_peer_id: &mut u32,
    ch0_filter: &mut Ch0SequenceFilter,
    vitals_state: &mut HostVitalsState,
    ownership: &mut OwnershipTable,
    entity_ledger: &mut HostEntityLedger,
    carry_table: &mut CarryTable,
    loading_barrier: &mut LoadingBarrier,
    from_net_tx: &Sender<NetToGame>,
    counters: &mut PacketCounters,
) {
    let existing_peer_id = client_to_peer.get(&client_id).copied();

    if existing_peer_id.is_none() {
        if let Packet::Hello {
            protocol_version,
            player_uid,
            name,
            preset,
            appearance,
            resume_epoch,
            previous_peer_id,
        } = pkt
        {
            if protocol_version != PROTOCOL_VERSION {
                server.disconnect(client_id);
                return;
            }
            // Immediately evict any stale peer session sharing the same `player_uid` (e.g. fast
            // crash/relaunch rejoin before the 60s netcode timeout expires, `#470`/`#472`).
            let trimmed_uid = player_uid.trim();
            if !trimmed_uid.is_empty() {
                let stale: Vec<(u32, ClientId)> = peers
                    .iter()
                    .filter(|(_, e)| {
                        e.client_id != client_id && e.info.player_uid.trim() == trimmed_uid
                    })
                    .map(|(&pid, e)| (pid, e.client_id))
                    .collect();
                for (old_pid, old_cid) in stale {
                    client_to_peer.remove(&old_cid);
                    peers.remove(&old_pid);
                    ch0_filter.remove(old_pid);
                    vitals_state.remove_peer(old_pid);
                    if vitals_state.leash_table.remove_peer(old_pid) {
                        let leash_pkt = vitals_state.leash_table.state_packet();
                        server_broadcast_pkt(
                            server,
                            Some(old_cid),
                            Channel::ReliableOrdered,
                            &leash_pkt,
                            counters,
                        );
                        let _ = from_net_tx.send(NetToGame::LeashStateChanged {
                            leashes: vitals_state.leash_table.snapshot(),
                        });
                    }
                    for carry_pkt in carry_table.remove_peer(old_pid) {
                        if let Packet::CarryState {
                            carrier_peer_id,
                            carried_peer_id,
                            style,
                        } = carry_pkt
                        {
                            server_broadcast_pkt(
                                server,
                                Some(old_cid),
                                Channel::ReliableOrdered,
                                &carry_pkt,
                                counters,
                            );
                            let _ = from_net_tx.send(NetToGame::CarryStateChanged {
                                carrier_peer_id,
                                carried_peer_id,
                                style,
                            });
                        }
                    }
                    for released_guid in ownership.release_all_for_peer(old_pid) {
                        server_broadcast_pkt(
                            server,
                            Some(old_cid),
                            Channel::ReliableOrdered,
                            &Packet::OwnershipRelease {
                                object_guid: released_guid,
                                former_owner_peer_id: old_pid,
                            },
                            counters,
                        );
                        let _ = from_net_tx.send(NetToGame::OwnershipReleased {
                            object_guid: released_guid,
                            former_owner_peer_id: old_pid,
                        });
                    }
                    if loading_barrier.is_active() {
                        loading_barrier.remove_peer(old_pid);
                        check_and_flush_host_barrier(
                            loading_barrier,
                            server,
                            from_net_tx,
                            now,
                            counters,
                        );
                    }
                    let reason = "reconnected".to_string();
                    let _ = from_net_tx.send(NetToGame::PeerLeft {
                        peer_id: old_pid,
                        reason: reason.clone(),
                    });
                    for other in peers.values() {
                        if other.client_id != client_id && other.client_id != old_cid {
                            server_send_pkt(
                                server,
                                other.client_id,
                                Channel::ReliableOrdered,
                                &Packet::PeerLeft {
                                    peer_id: old_pid,
                                    reason: reason.clone(),
                                },
                                counters,
                            );
                        }
                    }
                    server.disconnect(old_cid);
                }
            }
            let assigned_peer_id = match previous_peer_id {
                Some(prev) if prev != 0 && prev != host_peer_id && !peers.contains_key(&prev) => {
                    if prev >= *next_peer_id {
                        *next_peer_id = prev.saturating_add(1);
                    }
                    prev
                }
                _ => {
                    let id = *next_peer_id;
                    *next_peer_id = next_peer_id.wrapping_add(1);
                    id
                }
            };

            let resolved_preset = if preset.trim().is_empty() {
                if appearance.template_name.trim().is_empty() {
                    DEFAULT_PRESET.to_string()
                } else {
                    appearance.template_name.clone()
                }
            } else {
                preset
            };

            let info = PeerInfo {
                peer_id: assigned_peer_id,
                player_uid,
                name,
                preset: resolved_preset,
                appearance,
            };

            client_to_peer.insert(client_id, assigned_peer_id);
            peers.insert(
                assigned_peer_id,
                HostPeerEntry {
                    client_id,
                    info: info.clone(),
                },
            );

            // ONLY in-world surviving peers from the migrated roster (`resume_epoch == Some(host_epoch)`
            // AND in `migrated_peer_ids`) skip `.sav` world snapshot transfer (`#408`). Fresh Main-Menu
            // joiners to an `Epoch >= 2` room MUST go through `PeerHandshakePending` and receive a full
            // `.sav` world snapshot (`expects_world_snapshot = true`)!
            let is_migration_resume = host_epoch > 1
                && resume_epoch == Some(host_epoch)
                && previous_peer_id.is_some_and(|pid| vitals_state.migrated_peer_ids.remove(&pid));
            if deferred_welcome && !is_migration_resume {
                let _ = from_net_tx.send(NetToGame::PeerHandshakePending { info });
                return;
            }

            let mut peers_list = Vec::with_capacity(peers.len() + 1);
            peers_list.push(PeerInfo {
                peer_id: host_peer_id,
                player_uid: host_uid.to_string(),
                name: host_name.to_string(),
                preset: host_preset.to_string(),
                appearance: host_appearance.clone(),
            });
            for p in peers.values() {
                peers_list.push(p.info.clone());
            }

            server_send_pkt(
                server,
                client_id,
                Channel::ReliableOrdered,
                &Packet::Welcome {
                    assigned_peer_id,
                    host_peer_id,
                    host_epoch,
                    scene_handle,
                    peers: peers_list,
                    server_tick,
                    spawn_pos: None,
                    spawn_rot: None,
                    expects_world_snapshot: false,
                },
                counters,
            );

            if is_migration_resume {
                for pkt in reconcile_packets {
                    server_send_pkt(server, client_id, Channel::ReliableOrdered, pkt, counters);
                }
                for pkt in entity_ledger.build_join_catchup_packets() {
                    server_send_pkt(server, client_id, Channel::ReliableOrdered, &pkt, counters);
                }
                for pkt in carry_table.catchup_packets() {
                    server_send_pkt(server, client_id, Channel::ReliableOrdered, &pkt, counters);
                }
                if let Some((gravity, target_gravity, change_speed)) = vitals_state.latest_gravity {
                    server_send_pkt(
                        server,
                        client_id,
                        Channel::ReliableOrdered,
                        &Packet::GravitySync {
                            gravity,
                            target_gravity,
                            change_speed,
                        },
                        counters,
                    );
                }
                for (&vpid, vitals) in &vitals_state.latest_vitals {
                    if vpid != assigned_peer_id {
                        server_send_pkt(
                            server,
                            client_id,
                            Channel::ReliableOrdered,
                            &Packet::CharacterVitalsSync(*vitals),
                            counters,
                        );
                    }
                }
                for (&spid, splats) in &vitals_state.latest_splats {
                    if spid != assigned_peer_id {
                        server_send_pkt(
                            server,
                            client_id,
                            Channel::ReliableOrdered,
                            &Packet::CharacterSplatsSync(splats.clone()),
                            counters,
                        );
                    }
                }
                for (&sit_pid, &sit) in &vitals_state.latest_sit {
                    if sit_pid != assigned_peer_id {
                        server_send_pkt(
                            server,
                            client_id,
                            Channel::ReliableOrdered,
                            &Packet::CharacterSitSync {
                                peer_id: sit_pid,
                                sit: Some(sit),
                            },
                            counters,
                        );
                    }
                }
                if !vitals_state.latest_timed_locks.is_empty() {
                    let masked = crate::controller::timed_locks::mask_timed_locks_for_viewer(
                        &vitals_state.latest_timed_locks,
                        assigned_peer_id,
                    );
                    server_send_pkt(
                        server,
                        client_id,
                        Channel::ReliableOrdered,
                        &Packet::TimedLockStatus { locks: masked },
                        counters,
                    );
                }
                if !vitals_state.leash_table.is_empty() {
                    let leash_pkt = vitals_state.leash_table.state_packet();
                    server_send_pkt(
                        server,
                        client_id,
                        Channel::ReliableOrdered,
                        &leash_pkt,
                        counters,
                    );
                }
            }

            let _ = from_net_tx.send(NetToGame::PeerJoined(info.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::PeerJoined(info),
                counters,
            );
        }
        return;
    }

    let peer_id = existing_peer_id.unwrap();
    match pkt {
        Packet::Hello {
            name,
            preset,
            appearance,
            ..
        } => {
            if let Some(entry) = peers.get_mut(&peer_id) {
                let trimmed_name = name.trim();
                if !trimmed_name.is_empty() {
                    entry.info.name = trimmed_name.to_string();
                }
                let trimmed_preset = preset.trim();
                if !trimmed_preset.is_empty() {
                    entry.info.preset = trimmed_preset.to_string();
                }
                entry.info.appearance = appearance;
                let updated = entry.info.clone();
                let _ = from_net_tx.send(NetToGame::PeerJoined(updated.clone()));
                server_broadcast_pkt(
                    server,
                    Some(client_id),
                    Channel::ReliableOrdered,
                    &Packet::PeerJoined(updated),
                    counters,
                );
            }
        }
        Packet::PlayerTransform {
            seq,
            timestamp_ms,
            pos,
            rot,
            vel,
            look_dir,
            stance,
            anim_input,
            anim_horiz_mag,
            is_grounded,
            control_mode,
            arms_alternate,
            arms_horizontal,
            arms_vertical,
            guard_height,
            override_arms_weight,
            ..
        } => {
            if !ch0_filter.accept(peer_id, seq) {
                counters.dropped_stale_ch0 = counters.dropped_stale_ch0.saturating_add(1);
                return;
            }
            let _ = from_net_tx.send(NetToGame::RemoteTransform {
                peer_id,
                timestamp_ms,
                pos,
                rot,
                vel,
                look_dir,
                stance,
                anim_input,
                anim_horiz_mag,
                is_grounded,
                control_mode,
                arms_alternate,
                arms_horizontal,
                arms_vertical,
                guard_height,
                override_arms_weight,
            });
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::UnreliableSequenced,
                &Packet::PlayerTransform {
                    peer_id,
                    seq,
                    timestamp_ms,
                    pos,
                    rot,
                    vel,
                    look_dir,
                    stance,
                    anim_input,
                    anim_horiz_mag,
                    is_grounded,
                    control_mode,
                    arms_alternate,
                    arms_horizontal,
                    arms_vertical,
                    guard_height,
                    override_arms_weight,
                },
                counters,
            );
        }
        Packet::DoorRequest { door_guid, action } => {
            let (locked, open) = derive_door_flags(&action);
            let _ = from_net_tx.send(NetToGame::ApplyDoorState {
                door_guid,
                action: action.clone(),
                locked,
                open,
                initiator_peer_id: peer_id,
            });
            server_broadcast_pkt(
                server,
                None,
                Channel::ReliableOrdered,
                &Packet::DoorState {
                    door_guid,
                    action,
                    locked,
                    open,
                    initiator_peer_id: peer_id,
                },
                counters,
            );
        }
        Packet::ElevatorRequest {
            elevator_guid,
            action,
            cabin_pos,
        } => {
            let target_floor_index = match &action {
                ElevatorAction::Call { floor_index, .. } => *floor_index,
                _ => -1,
            };
            let _ = from_net_tx.send(NetToGame::ApplyElevatorSync {
                elevator_guid,
                action: action.clone(),
                target_floor_index,
                cabin_pos,
                initiator_peer_id: peer_id,
            });
            server_broadcast_pkt(
                server,
                None,
                Channel::ReliableOrdered,
                &Packet::ElevatorSync {
                    elevator_guid,
                    action,
                    target_floor_index,
                    cabin_pos,
                    initiator_peer_id: peer_id,
                },
                counters,
            );
        }
        Packet::AppearanceUpdate { appearance, .. } => {
            if let Some(entry) = peers.get_mut(&peer_id) {
                if !appearance.template_name.trim().is_empty() {
                    entry.info.preset = appearance.template_name.clone();
                }
                entry.info.appearance = appearance.clone();
            }
            let _ = from_net_tx.send(NetToGame::ApplyAppearance {
                peer_id,
                appearance: appearance.clone(),
            });
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::AppearanceUpdate {
                    peer_id,
                    appearance,
                },
                counters,
            );
        }
        Packet::ChatMsg { text, .. } => {
            let sender_name = peers
                .get(&peer_id)
                .map(|e| e.info.name.clone())
                .unwrap_or_else(|| format!("Peer-{peer_id}"));
            let _ = from_net_tx.send(NetToGame::ChatReceived {
                sender_peer_id: peer_id,
                sender_name: sender_name.clone(),
                text: text.clone(),
            });
            server_broadcast_pkt(
                server,
                None,
                Channel::ReliableOrdered,
                &Packet::ChatMsg {
                    sender_peer_id: peer_id,
                    sender_name,
                    text,
                },
                counters,
            );
        }
        Packet::OwnershipRequest {
            object_guid,
            kind,
            lock,
        } => match ownership.request(object_guid, peer_id, kind, lock) {
            OwnershipDecision::Granted(entry) => {
                let grant = Packet::OwnershipGrant {
                    object_guid,
                    owner_peer_id: entry.owner_peer_id,
                    kind: entry.kind,
                    is_owner_locked: entry.is_owner_locked,
                    generation: entry.generation,
                };
                server_broadcast_pkt(server, None, Channel::ReliableOrdered, &grant, counters);
                let _ = from_net_tx.send(NetToGame::OwnershipGranted {
                    object_guid,
                    owner_peer_id: entry.owner_peer_id,
                    kind: entry.kind,
                    is_owner_locked: entry.is_owner_locked,
                    generation: entry.generation,
                });
            }
            OwnershipDecision::Denied {
                current_owner,
                reason,
            } => {
                let _ = from_net_tx.send(NetToGame::OwnershipDenied {
                    object_guid,
                    current_owner,
                    reason: reason.to_string(),
                });
            }
        },
        Packet::OwnershipRelease { object_guid, .. } => {
            if let Some(former) = ownership.release(&object_guid, peer_id) {
                let rel_pkt = Packet::OwnershipRelease {
                    object_guid,
                    former_owner_peer_id: former,
                };
                server_broadcast_pkt(server, None, Channel::ReliableOrdered, &rel_pkt, counters);
                let _ = from_net_tx.send(NetToGame::OwnershipReleased {
                    object_guid,
                    former_owner_peer_id: former,
                });
            }
        }
        Packet::SceneReady {
            scene_handle: ready_scene,
            ..
        } => {
            if loading_barrier.is_active() {
                loading_barrier.mark_ready(peer_id, ready_scene);
                let pending = loading_barrier.pending_peers();
                let _ = from_net_tx.send(NetToGame::LoadingBarrierUpdate {
                    active: loading_barrier.is_active(),
                    scene_handle: loading_barrier.scene_handle(),
                    pending_peers: pending,
                });
                check_and_flush_host_barrier(loading_barrier, server, from_net_tx, now, counters);
            }
            // Replay all live session entities (other peers' worn clothes/restraints + any
            // Host/world item updates recorded while this peer was loading) in causal order.
            for pkt in entity_ledger.build_join_catchup_packets() {
                server_send_pkt(server, client_id, Channel::ReliableOrdered, &pkt, counters);
            }
            for pkt in carry_table.catchup_packets() {
                server_send_pkt(server, client_id, Channel::ReliableOrdered, &pkt, counters);
            }
            if let Some((gravity, target_gravity, change_speed)) = vitals_state.latest_gravity {
                server_send_pkt(
                    server,
                    client_id,
                    Channel::ReliableOrdered,
                    &Packet::GravitySync {
                        gravity,
                        target_gravity,
                        change_speed,
                    },
                    counters,
                );
            }
            for (&other_pid, vitals) in &vitals_state.latest_vitals {
                if other_pid != peer_id {
                    server_send_pkt(
                        server,
                        client_id,
                        Channel::ReliableOrdered,
                        &Packet::CharacterVitalsSync(*vitals),
                        counters,
                    );
                }
            }
            for (&other_pid, splats) in &vitals_state.latest_splats {
                if other_pid != peer_id {
                    server_send_pkt(
                        server,
                        client_id,
                        Channel::ReliableOrdered,
                        &Packet::CharacterSplatsSync(splats.clone()),
                        counters,
                    );
                }
            }
            for (&other_pid, &sit) in &vitals_state.latest_sit {
                if other_pid != peer_id {
                    server_send_pkt(
                        server,
                        client_id,
                        Channel::ReliableOrdered,
                        &Packet::CharacterSitSync {
                            peer_id: other_pid,
                            sit: Some(sit),
                        },
                        counters,
                    );
                }
            }
            if !vitals_state.latest_timed_locks.is_empty() {
                let masked = crate::controller::timed_locks::mask_timed_locks_for_viewer(
                    &vitals_state.latest_timed_locks,
                    peer_id,
                );
                server_send_pkt(
                    server,
                    client_id,
                    Channel::ReliableOrdered,
                    &Packet::TimedLockStatus { locks: masked },
                    counters,
                );
            }
            if !vitals_state.leash_table.is_empty() {
                let leash_pkt = vitals_state.leash_table.state_packet();
                server_send_pkt(
                    server,
                    client_id,
                    Channel::ReliableOrdered,
                    &leash_pkt,
                    counters,
                );
            }
        }
        Packet::OneShotEffect { kind, pos, param } => {
            let _ = from_net_tx.send(NetToGame::OneShotEffectReceived {
                kind: kind.clone(),
                pos,
                param,
            });
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableUnordered,
                &Packet::OneShotEffect { kind, pos, param },
                counters,
            );
        }
        Packet::Ping { nonce, sent_ms } => {
            server_send_pkt(
                server,
                client_id,
                Channel::UnreliableSequenced,
                &Packet::Pong {
                    nonce,
                    echoed_ms: sent_ms,
                },
                counters,
            );
        }
        Packet::PeerLeft { reason, .. } => {
            if let Some(removed_pid) = client_to_peer.remove(&client_id) {
                peers.remove(&removed_pid);
                ch0_filter.remove(removed_pid);
                vitals_state.remove_peer(removed_pid);
                if vitals_state.leash_table.remove_peer(removed_pid) {
                    let leash_pkt = vitals_state.leash_table.state_packet();
                    server_broadcast_pkt(
                        server,
                        None,
                        Channel::ReliableOrdered,
                        &leash_pkt,
                        counters,
                    );
                    let _ = from_net_tx.send(NetToGame::LeashStateChanged {
                        leashes: vitals_state.leash_table.snapshot(),
                    });
                }
                for carry_pkt in carry_table.remove_peer(removed_pid) {
                    if let Packet::CarryState {
                        carrier_peer_id,
                        carried_peer_id,
                        style,
                    } = carry_pkt
                    {
                        server_broadcast_pkt(
                            server,
                            None,
                            Channel::ReliableOrdered,
                            &carry_pkt,
                            counters,
                        );
                        let _ = from_net_tx.send(NetToGame::CarryStateChanged {
                            carrier_peer_id,
                            carried_peer_id,
                            style,
                        });
                    }
                }
                for released_guid in ownership.release_all_for_peer(removed_pid) {
                    server_broadcast_pkt(
                        server,
                        None,
                        Channel::ReliableOrdered,
                        &Packet::OwnershipRelease {
                            object_guid: released_guid,
                            former_owner_peer_id: removed_pid,
                        },
                        counters,
                    );
                    let _ = from_net_tx.send(NetToGame::OwnershipReleased {
                        object_guid: released_guid,
                        former_owner_peer_id: removed_pid,
                    });
                }
                if loading_barrier.is_active() {
                    loading_barrier.remove_peer(removed_pid);
                    check_and_flush_host_barrier(
                        loading_barrier,
                        server,
                        from_net_tx,
                        now,
                        counters,
                    );
                }
                let _ = from_net_tx.send(NetToGame::PeerLeft {
                    peer_id: removed_pid,
                    reason: reason.clone(),
                });
                server_broadcast_pkt(
                    server,
                    Some(client_id),
                    Channel::ReliableOrdered,
                    &Packet::PeerLeft {
                        peer_id: removed_pid,
                        reason,
                    },
                    counters,
                );
                server.disconnect(client_id);
            }
        }
        pkt @ (Packet::SpawnEntity(_)
        | Packet::DespawnEntity { .. }
        | Packet::ItemOwnerSync(_)
        | Packet::ItemLockSync(_)
        | Packet::ItemSecuritySync(_)
        | Packet::ItemQuantitySync(_)
        | Packet::TetherSync(_)
        | Packet::LooseItemTransform(_)
        | Packet::RequestEntityState { .. }) => {
            handle_host_item_packet(
                server,
                client_id,
                peer_id,
                pkt,
                ownership,
                entity_ledger,
                from_net_tx,
                counters,
            );
        }
        Packet::CharacterVitalsSync(mut data) => {
            data.peer_id = peer_id;
            if !vitals_state.ch0_filter.accept(peer_id, data.seq) {
                counters.dropped_stale_ch0 = counters.dropped_stale_ch0.saturating_add(1);
                return;
            }
            let status_changed = vitals_state.latest_vitals.get(&peer_id).is_none_or(|prev| {
                prev.status_flags != data.status_flags || prev.attitude != data.attitude
            });
            vitals_state.latest_vitals.insert(peer_id, data);
            let _ = from_net_tx.send(NetToGame::ApplyCharacterVitals(data));
            let ch = if status_changed {
                Channel::ReliableOrdered
            } else {
                Channel::UnreliableSequenced
            };
            server_broadcast_pkt(
                server,
                Some(client_id),
                ch,
                &Packet::CharacterVitalsSync(data),
                counters,
            );
        }
        Packet::CharacterExpressionSync(mut data) => {
            data.peer_id = peer_id;
            let _ = from_net_tx.send(NetToGame::ApplyCharacterExpression(data.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::CharacterExpressionSync(data),
                counters,
            );
        }
        Packet::CharacterSplatsSync(mut data) => {
            data.peer_id = peer_id;
            vitals_state.latest_splats.insert(peer_id, data.clone());
            let _ = from_net_tx.send(NetToGame::ApplyCharacterSplats(data.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::CharacterSplatsSync(data),
                counters,
            );
        }
        Packet::CharacterVocalSync(mut data) => {
            data.peer_id = peer_id;
            let _ = from_net_tx.send(NetToGame::ApplyCharacterVocal(data.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableUnordered,
                &Packet::CharacterVocalSync(data),
                counters,
            );
        }
        Packet::CharacterSpeechSync(mut data) => {
            data.peer_id = peer_id;
            let _ = from_net_tx.send(NetToGame::ApplyCharacterSpeech(data.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::CharacterSpeechSync(data),
                counters,
            );
        }
        Packet::PlayerRagdollPose(mut data) => {
            data.peer_id = peer_id;
            if !vitals_state.ragdoll_ch0_filter.accept(peer_id, data.seq) {
                counters.dropped_stale_ch0 = counters.dropped_stale_ch0.saturating_add(1);
                return;
            }
            let _ = from_net_tx.send(NetToGame::ApplyRagdollPose(data));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::UnreliableSequenced,
                &Packet::PlayerRagdollPose(data),
                counters,
            );
        }
        Packet::CharacterAnimEvent(mut data) => {
            data.peer_id = peer_id;
            let _ = from_net_tx.send(NetToGame::ApplyCharacterAnimEvent(data.clone()));
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::CharacterAnimEvent(data),
                counters,
            );
        }
        Packet::PeerAction {
            target_peer_id,
            action,
            ..
        } => {
            let actor_peer_id = peer_id;
            match action {
                PeerActionKind::CarryStart { style } => {
                    let target_exists =
                        target_peer_id == host_peer_id || peers.contains_key(&target_peer_id);
                    if target_exists {
                        if let Some(carry_pkt) =
                            carry_table.try_start(actor_peer_id, target_peer_id, style)
                        {
                            if let Packet::CarryState {
                                carrier_peer_id,
                                carried_peer_id,
                                style,
                            } = carry_pkt
                            {
                                server_broadcast_pkt(
                                    server,
                                    None,
                                    Channel::ReliableOrdered,
                                    &carry_pkt,
                                    counters,
                                );
                                let _ = from_net_tx.send(NetToGame::CarryStateChanged {
                                    carrier_peer_id,
                                    carried_peer_id,
                                    style,
                                });
                            }
                        }
                    }
                }
                PeerActionKind::CarryStop => {
                    if let Some(carry_pkt) = carry_table.stop(actor_peer_id, target_peer_id) {
                        if let Packet::CarryState {
                            carrier_peer_id,
                            carried_peer_id,
                            style,
                        } = carry_pkt
                        {
                            server_broadcast_pkt(
                                server,
                                None,
                                Channel::ReliableOrdered,
                                &carry_pkt,
                                counters,
                            );
                            let _ = from_net_tx.send(NetToGame::CarryStateChanged {
                                carrier_peer_id,
                                carried_peer_id,
                                style,
                            });
                        }
                    }
                }
                PeerActionKind::LeashStart { max_length_m } => {
                    let target_exists =
                        target_peer_id == host_peer_id || peers.contains_key(&target_peer_id);
                    if target_exists
                        && vitals_state.leash_table.start_leash(
                            actor_peer_id,
                            target_peer_id,
                            max_length_m,
                        )
                    {
                        let leash_pkt = vitals_state.leash_table.state_packet();
                        server_broadcast_pkt(
                            server,
                            None,
                            Channel::ReliableOrdered,
                            &leash_pkt,
                            counters,
                        );
                        let _ = from_net_tx.send(NetToGame::LeashStateChanged {
                            leashes: vitals_state.leash_table.snapshot(),
                        });
                    }
                }
                PeerActionKind::LeashStop => {
                    if vitals_state.leash_table.stop_leash(target_peer_id) {
                        let leash_pkt = vitals_state.leash_table.state_packet();
                        server_broadcast_pkt(
                            server,
                            None,
                            Channel::ReliableOrdered,
                            &leash_pkt,
                            counters,
                        );
                        let _ = from_net_tx.send(NetToGame::LeashStateChanged {
                            leashes: vitals_state.leash_table.snapshot(),
                        });
                    }
                }
                PeerActionKind::LeashTieAt { pos } => {
                    let target_exists =
                        target_peer_id == host_peer_id || peers.contains_key(&target_peer_id);
                    if target_exists && vitals_state.leash_table.tie_at(target_peer_id, pos) {
                        let leash_pkt = vitals_state.leash_table.state_packet();
                        server_broadcast_pkt(
                            server,
                            None,
                            Channel::ReliableOrdered,
                            &leash_pkt,
                            counters,
                        );
                        let _ = from_net_tx.send(NetToGame::LeashStateChanged {
                            leashes: vitals_state.leash_table.snapshot(),
                        });
                    }
                }
                PeerActionKind::LeashSetLength { max_length_m } => {
                    if vitals_state
                        .leash_table
                        .set_length(target_peer_id, max_length_m)
                    {
                        let leash_pkt = vitals_state.leash_table.state_packet();
                        server_broadcast_pkt(
                            server,
                            None,
                            Channel::ReliableOrdered,
                            &leash_pkt,
                            counters,
                        );
                        let _ = from_net_tx.send(NetToGame::LeashStateChanged {
                            leashes: vitals_state.leash_table.snapshot(),
                        });
                    }
                }
                other => {
                    if target_peer_id == host_peer_id {
                        let _ = from_net_tx.send(NetToGame::ApplyPeerAction {
                            actor_peer_id,
                            action: other,
                        });
                    } else if let Some(entry) = peers.get(&target_peer_id) {
                        server_send_pkt(
                            server,
                            entry.client_id,
                            Channel::ReliableOrdered,
                            &Packet::PeerAction {
                                actor_peer_id,
                                target_peer_id,
                                action: other,
                            },
                            counters,
                        );
                    }
                }
            }
        }
        Packet::CharacterSitSync { sit, .. } => {
            match sit {
                Some(s) => {
                    vitals_state.latest_sit.insert(peer_id, s);
                }
                None => {
                    vitals_state.latest_sit.remove(&peer_id);
                }
            }
            let _ = from_net_tx.send(NetToGame::ApplyCharacterSitState { peer_id, sit });
            server_broadcast_pkt(
                server,
                Some(client_id),
                Channel::ReliableOrdered,
                &Packet::CharacterSitSync { peer_id, sit },
                counters,
            );
        }
        Packet::PeerDeviceControl {
            target_peer_id,
            command,
            ..
        } => {
            let actor_peer_id = peer_id;
            let is_timed_lock = matches!(
                command,
                crate::protocol::DeviceControlKind::TimedLockSet { .. }
                    | crate::protocol::DeviceControlKind::TimedLockCancel { .. }
            );
            let is_audible_device = matches!(
                command,
                crate::protocol::DeviceControlKind::Vibe(_)
                    | crate::protocol::DeviceControlKind::Shock(_)
            );
            if is_audible_device {
                // Deliver to Host AND broadcast to all observers (excluding self only on self-target
                // where the sender already applied locally) so bystanders hear 3D spatial buzz/zap.
                let _ = from_net_tx.send(NetToGame::ApplyPeerDeviceControl {
                    actor_peer_id,
                    target_peer_id,
                    command: command.clone(),
                });
                let exclude = (target_peer_id == actor_peer_id).then_some(client_id);
                server_broadcast_pkt(
                    server,
                    exclude,
                    Channel::ReliableOrdered,
                    &Packet::PeerDeviceControl {
                        actor_peer_id,
                        target_peer_id,
                        command,
                    },
                    counters,
                );
            } else if is_timed_lock || target_peer_id == host_peer_id {
                let _ = from_net_tx.send(NetToGame::ApplyPeerDeviceControl {
                    actor_peer_id,
                    target_peer_id,
                    command,
                });
            } else if let Some(entry) = peers.get(&target_peer_id) {
                server_send_pkt(
                    server,
                    entry.client_id,
                    Channel::ReliableOrdered,
                    &Packet::PeerDeviceControl {
                        actor_peer_id,
                        target_peer_id,
                        command,
                    },
                    counters,
                );
            }
        }
        _ => {}
    }
}
