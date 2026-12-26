//! Outbound `GameToNet` command handler for the Listen-Server host.

use crate::ownership::{LoadingBarrier, OwnershipDecision, OwnershipTable};
use crate::protocol::{
    split_snapshot_chunks, Channel, CharacterAppearance, Packet, PeerActionKind, PeerInfo,
    SNAPSHOT_CHUNK_SIZE,
};
use crate::transport::items_ledger::{HostEntityLedger, ItemOwnerArbitration};
use crate::transport::server::{HostPeerEntry, HostVitalsState};
use crate::transport::{server_broadcast_pkt, server_send_pkt, CarryTable, GameToNet, NetToGame};
use crate::ui_state::PacketCounters;
use crossbeam_channel::Sender;
use renet2::RenetServer;
use std::collections::HashMap;
use std::time::Instant;

pub(crate) struct HostCommandContext<'a> {
    pub(crate) server: &'a mut RenetServer,
    pub(crate) now: Instant,
    pub(crate) server_tick: u32,
    pub(crate) host_peer_id: u32,
    pub(crate) host_epoch: u16,
    pub(crate) host_uid: &'a str,
    pub(crate) host_name: &'a mut String,
    pub(crate) host_preset: &'a mut String,
    pub(crate) host_appearance: &'a mut CharacterAppearance,
    pub(crate) scene_handle: &'a mut i32,
    pub(crate) peers: &'a HashMap<u32, HostPeerEntry>,
    pub(crate) next_teleport_seq: &'a mut u32,
    pub(crate) next_transfer_id: &'a mut u32,
    pub(crate) next_host_xform_seq: &'a mut u16,
    pub(crate) ownership: &'a mut OwnershipTable,
    pub(crate) entity_ledger: &'a mut HostEntityLedger,
    pub(crate) carry_table: &'a mut CarryTable,
    pub(crate) vitals_state: &'a mut HostVitalsState,
    pub(crate) loading_barrier: &'a mut LoadingBarrier,
    pub(crate) from_net_tx: &'a Sender<NetToGame>,
    pub(crate) counters: &'a mut PacketCounters,
}

/// Handle a single `GameToNet` command on the Listen-Server thread.
/// Returns `true` when `GameToNet::Shutdown` is received.
pub(crate) fn handle_host_command(cmd: GameToNet, ctx: &mut HostCommandContext<'_>) -> bool {
    match cmd {
        GameToNet::SendTransform(t) => {
            let seq = *ctx.next_host_xform_seq;
            *ctx.next_host_xform_seq = ctx.next_host_xform_seq.wrapping_add(1);
            broadcast_host_transform(ctx, seq, t);
        }
        GameToNet::SendTransformWithSeq { seq, sample: t } => {
            broadcast_host_transform(ctx, seq, t);
        }
        GameToNet::DoorInteract {
            door_guid,
            action,
            locked,
            open,
        } => {
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::DoorState {
                    door_guid,
                    action,
                    locked,
                    open,
                    initiator_peer_id: ctx.host_peer_id,
                },
                ctx.counters,
            );
        }
        GameToNet::ElevatorInteract {
            elevator_guid,
            action,
            target_floor_index,
            cabin_pos,
        } => {
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::ElevatorSync {
                    elevator_guid,
                    action,
                    target_floor_index,
                    cabin_pos,
                    initiator_peer_id: ctx.host_peer_id,
                },
                ctx.counters,
            );
        }
        GameToNet::TeleportPeer {
            target_peer_id,
            pos,
            rot,
            reason,
        } => {
            let tp_seq = *ctx.next_teleport_seq;
            *ctx.next_teleport_seq = ctx.next_teleport_seq.wrapping_add(1);
            if target_peer_id == ctx.host_peer_id {
                let _ = ctx.from_net_tx.send(NetToGame::ApplyTeleportOverride {
                    target_peer_id,
                    seq: tp_seq,
                    pos,
                    rot,
                    reason,
                });
            } else if let Some(entry) = ctx.peers.get(&target_peer_id) {
                server_send_pkt(
                    ctx.server,
                    entry.client_id,
                    Channel::ReliableOrdered,
                    &Packet::TeleportOverride {
                        target_peer_id,
                        seq: tp_seq,
                        pos,
                        rot,
                        reason,
                    },
                    ctx.counters,
                );
            }
        }
        GameToNet::UpdateAppearance(app) => {
            if !app.template_name.trim().is_empty() {
                *ctx.host_preset = app.template_name.clone();
            }
            *ctx.host_appearance = app.clone();
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::AppearanceUpdate {
                    peer_id: ctx.host_peer_id,
                    appearance: app,
                },
                ctx.counters,
            );
        }
        GameToNet::UpdateName(new_name) => {
            let trimmed = new_name.trim();
            if !trimmed.is_empty() {
                *ctx.host_name = trimmed.to_string();
                let host_info = PeerInfo {
                    peer_id: ctx.host_peer_id,
                    player_uid: ctx.host_uid.to_string(),
                    name: ctx.host_name.clone(),
                    preset: ctx.host_preset.clone(),
                    appearance: ctx.host_appearance.clone(),
                };
                server_broadcast_pkt(
                    ctx.server,
                    None,
                    Channel::ReliableOrdered,
                    &Packet::PeerJoined(host_info),
                    ctx.counters,
                );
            }
        }
        GameToNet::SendChat(text) => {
            let _ = ctx.from_net_tx.send(NetToGame::ChatReceived {
                sender_peer_id: ctx.host_peer_id,
                sender_name: ctx.host_name.clone(),
                text: text.clone(),
            });
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::ChatMsg {
                    sender_peer_id: ctx.host_peer_id,
                    sender_name: ctx.host_name.clone(),
                    text,
                },
                ctx.counters,
            );
        }
        GameToNet::RequestOwnership {
            object_guid,
            kind,
            lock,
        } => match ctx
            .ownership
            .request(object_guid, ctx.host_peer_id, kind, lock)
        {
            OwnershipDecision::Granted(entry) => {
                let pkt = Packet::OwnershipGrant {
                    object_guid,
                    owner_peer_id: entry.owner_peer_id,
                    kind: entry.kind,
                    is_owner_locked: entry.is_owner_locked,
                    generation: entry.generation,
                };
                server_broadcast_pkt(
                    ctx.server,
                    None,
                    Channel::ReliableOrdered,
                    &pkt,
                    ctx.counters,
                );
                let _ = ctx.from_net_tx.send(NetToGame::OwnershipGranted {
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
                let _ = ctx.from_net_tx.send(NetToGame::OwnershipDenied {
                    object_guid,
                    current_owner,
                    reason: reason.to_string(),
                });
            }
        },
        GameToNet::ReleaseOwnership { object_guid } => {
            if let Some(former) = ctx.ownership.release(&object_guid, ctx.host_peer_id) {
                server_broadcast_pkt(
                    ctx.server,
                    None,
                    Channel::ReliableOrdered,
                    &Packet::OwnershipRelease {
                        object_guid,
                        former_owner_peer_id: former,
                    },
                    ctx.counters,
                );
                let _ = ctx.from_net_tx.send(NetToGame::OwnershipReleased {
                    object_guid,
                    former_owner_peer_id: former,
                });
            }
        }
        GameToNet::NotifySceneLoaded {
            scene_handle: new_scene,
        } => {
            *ctx.scene_handle = new_scene;
            ctx.ownership.clear();
            ctx.entity_ledger.clear();
            ctx.carry_table.clear();
            ctx.vitals_state.latest_sit.clear();
            ctx.vitals_state.latest_timed_locks.clear();
            ctx.vitals_state.leash_table.clear();
            if ctx.peers.is_empty() {
                ctx.loading_barrier.clear();
            } else {
                let mut expected: Vec<u32> = ctx.peers.keys().copied().collect();
                expected.push(ctx.host_peer_id);
                ctx.loading_barrier.begin(new_scene, expected, ctx.now);
                ctx.loading_barrier.mark_ready(ctx.host_peer_id, new_scene);
                server_broadcast_pkt(
                    ctx.server,
                    None,
                    Channel::ReliableOrdered,
                    &Packet::SceneLoading {
                        scene_handle: new_scene,
                    },
                    ctx.counters,
                );
                let _ = ctx.from_net_tx.send(NetToGame::LoadingBarrierUpdate {
                    active: true,
                    scene_handle: new_scene,
                    pending_peers: ctx.loading_barrier.pending_peers(),
                });
            }
        }
        GameToNet::TriggerOneShotEffect { kind, pos, param } => {
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableUnordered,
                &Packet::OneShotEffect { kind, pos, param },
                ctx.counters,
            );
        }
        GameToNet::CompletePeerWelcome {
            target_peer_id,
            scene_handle: welcome_scene,
            spawn_pos,
            spawn_rot,
            snapshot_compressed,
        } => {
            *ctx.scene_handle = welcome_scene;
            if let Some(entry) = ctx.peers.get(&target_peer_id) {
                let target_cid = entry.client_id;
                let target_info = entry.info.clone();
                let mut peers_list = Vec::with_capacity(ctx.peers.len() + 1);
                peers_list.push(PeerInfo {
                    peer_id: ctx.host_peer_id,
                    player_uid: ctx.host_uid.to_string(),
                    name: ctx.host_name.clone(),
                    preset: ctx.host_preset.clone(),
                    appearance: ctx.host_appearance.clone(),
                });
                for p in ctx.peers.values() {
                    peers_list.push(p.info.clone());
                }
                let expects_world_snapshot = snapshot_compressed.is_some();
                server_send_pkt(
                    ctx.server,
                    target_cid,
                    Channel::ReliableOrdered,
                    &Packet::Welcome {
                        assigned_peer_id: target_peer_id,
                        host_peer_id: ctx.host_peer_id,
                        host_epoch: ctx.host_epoch,
                        scene_handle: welcome_scene,
                        peers: peers_list,
                        server_tick: ctx.server_tick,
                        spawn_pos,
                        spawn_rot,
                        expects_world_snapshot,
                    },
                    ctx.counters,
                );
                if let Some(compressed) = snapshot_compressed {
                    let transfer_id = *ctx.next_transfer_id;
                    *ctx.next_transfer_id = ctx.next_transfer_id.wrapping_add(1).max(1);
                    let chunks =
                        split_snapshot_chunks(transfer_id, &compressed, SNAPSHOT_CHUNK_SIZE);
                    let total = chunks.len() as u32;
                    for (idx, chunk_pkt) in chunks.iter().enumerate() {
                        server_send_pkt(
                            ctx.server,
                            target_cid,
                            Channel::ReliableOrdered,
                            chunk_pkt,
                            ctx.counters,
                        );
                        let _ = ctx.from_net_tx.send(NetToGame::SnapshotProgress {
                            sending: true,
                            completed_chunks: (idx + 1) as u32,
                            total_chunks: total,
                        });
                    }
                }
                let _ = ctx
                    .from_net_tx
                    .send(NetToGame::PeerJoined(target_info.clone()));
                server_broadcast_pkt(
                    ctx.server,
                    Some(target_cid),
                    Channel::ReliableOrdered,
                    &Packet::PeerJoined(target_info),
                    ctx.counters,
                );
            }
        }
        GameToNet::SpawnEntity(mut data) => {
            data.spawner_peer_id = ctx.host_peer_id;
            ctx.entity_ledger.record_spawn(data.clone());
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::SpawnEntity(data),
                ctx.counters,
            );
        }
        GameToNet::DespawnEntity { guid } => {
            ctx.entity_ledger.record_despawn(guid, ctx.ownership);
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::DespawnEntity {
                    guid,
                    initiator_peer_id: ctx.host_peer_id,
                },
                ctx.counters,
            );
        }
        GameToNet::ItemOwnerSync(data) => {
            match ctx
                .entity_ledger
                .arbitrate_item_owner(ctx.ownership, data, ctx.host_peer_id)
            {
                ItemOwnerArbitration::Accepted(accepted) => {
                    server_broadcast_pkt(
                        ctx.server,
                        None,
                        Channel::ReliableOrdered,
                        &Packet::ItemOwnerSync(accepted),
                        ctx.counters,
                    );
                }
                ItemOwnerArbitration::Rejected {
                    rollback,
                    current_owner,
                } => {
                    let _ = ctx.from_net_tx.send(NetToGame::OwnershipDenied {
                        object_guid: rollback.item_guid,
                        current_owner,
                        reason: "host item grab race lost — rolling back".to_string(),
                    });
                    let _ = ctx
                        .from_net_tx
                        .send(NetToGame::ApplyItemOwnerSync(rollback));
                }
            }
        }
        GameToNet::ItemLockSync(mut data) => {
            data.initiator_peer_id = ctx.host_peer_id;
            let saved = ctx.entity_ledger.record_lock(data);
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::ItemLockSync(saved),
                ctx.counters,
            );
        }
        GameToNet::ItemSecuritySync(mut data) => {
            data.initiator_peer_id = ctx.host_peer_id;
            let saved = ctx.entity_ledger.record_security(data);
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::ItemSecuritySync(saved),
                ctx.counters,
            );
        }
        GameToNet::ItemQuantitySync(mut data) => {
            data.initiator_peer_id = ctx.host_peer_id;
            let saved = ctx.entity_ledger.record_quantity(data);
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::ItemQuantitySync(saved),
                ctx.counters,
            );
        }
        GameToNet::TetherSync(mut data) => {
            data.initiator_peer_id = ctx.host_peer_id;
            let saved = ctx.entity_ledger.record_tether(data);
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::TetherSync(saved),
                ctx.counters,
            );
        }
        GameToNet::LooseItemTransform(mut data) => {
            data.owner_peer_id = ctx.host_peer_id;
            let owned_by_other = ctx
                .ownership
                .get(&data.item_guid)
                .is_some_and(|e| e.owner_peer_id != ctx.host_peer_id);
            if !owned_by_other && ctx.entity_ledger.record_loose_transform(data.clone()) {
                if data.settled {
                    if let Some(entry) = ctx.ownership.get(&data.item_guid).copied() {
                        if entry.owner_peer_id == ctx.host_peer_id
                            && entry.kind == crate::protocol::OwnershipKind::Transient
                            && !entry.is_owner_locked
                        {
                            let _ = ctx.ownership.release(&data.item_guid, ctx.host_peer_id);
                        }
                    }
                }
                let ch = if data.settled {
                    Channel::ReliableOrdered
                } else {
                    Channel::UnreliableSequenced
                };
                server_broadcast_pkt(
                    ctx.server,
                    None,
                    ch,
                    &Packet::LooseItemTransform(data),
                    ctx.counters,
                );
            }
        }
        GameToNet::RequestEntityState { .. } => {}
        GameToNet::SendCharacterVitals { mut data, reliable } => {
            data.peer_id = ctx.host_peer_id;
            ctx.vitals_state
                .latest_vitals
                .insert(ctx.host_peer_id, data);
            let ch = if reliable {
                Channel::ReliableOrdered
            } else {
                Channel::UnreliableSequenced
            };
            server_broadcast_pkt(
                ctx.server,
                None,
                ch,
                &Packet::CharacterVitalsSync(data),
                ctx.counters,
            );
        }
        GameToNet::SendCharacterExpression(mut data) => {
            data.peer_id = ctx.host_peer_id;
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::CharacterExpressionSync(data),
                ctx.counters,
            );
        }
        GameToNet::SendCharacterSplats(mut data) => {
            data.peer_id = ctx.host_peer_id;
            ctx.vitals_state
                .latest_splats
                .insert(ctx.host_peer_id, data.clone());
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::CharacterSplatsSync(data),
                ctx.counters,
            );
        }
        GameToNet::SendCharacterVocal(mut data) => {
            data.peer_id = ctx.host_peer_id;
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableUnordered,
                &Packet::CharacterVocalSync(data),
                ctx.counters,
            );
        }
        GameToNet::SendCharacterSpeech(mut data) => {
            data.peer_id = ctx.host_peer_id;
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::CharacterSpeechSync(data),
                ctx.counters,
            );
        }
        GameToNet::SendRagdollPose(mut data) => {
            data.peer_id = ctx.host_peer_id;
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::UnreliableSequenced,
                &Packet::PlayerRagdollPose(data),
                ctx.counters,
            );
        }
        GameToNet::SendCharacterAnimEvent(mut data) => {
            data.peer_id = ctx.host_peer_id;
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::CharacterAnimEvent(data),
                ctx.counters,
            );
        }
        GameToNet::SendPeerAction {
            target_peer_id,
            action,
        } => match action {
            PeerActionKind::CarryStart { style } => {
                if ctx.peers.contains_key(&target_peer_id) {
                    if let Some(carry_pkt) =
                        ctx.carry_table
                            .try_start(ctx.host_peer_id, target_peer_id, style)
                    {
                        if let Packet::CarryState {
                            carrier_peer_id,
                            carried_peer_id,
                            style,
                        } = carry_pkt
                        {
                            server_broadcast_pkt(
                                ctx.server,
                                None,
                                Channel::ReliableOrdered,
                                &carry_pkt,
                                ctx.counters,
                            );
                            let _ = ctx.from_net_tx.send(NetToGame::CarryStateChanged {
                                carrier_peer_id,
                                carried_peer_id,
                                style,
                            });
                        }
                    }
                }
            }
            PeerActionKind::CarryStop => {
                if let Some(carry_pkt) = ctx.carry_table.stop(ctx.host_peer_id, target_peer_id) {
                    if let Packet::CarryState {
                        carrier_peer_id,
                        carried_peer_id,
                        style,
                    } = carry_pkt
                    {
                        server_broadcast_pkt(
                            ctx.server,
                            None,
                            Channel::ReliableOrdered,
                            &carry_pkt,
                            ctx.counters,
                        );
                        let _ = ctx.from_net_tx.send(NetToGame::CarryStateChanged {
                            carrier_peer_id,
                            carried_peer_id,
                            style,
                        });
                    }
                }
            }
            PeerActionKind::LeashStart { max_length_m } => {
                if ctx.peers.contains_key(&target_peer_id)
                    && ctx.vitals_state.leash_table.start_leash(
                        ctx.host_peer_id,
                        target_peer_id,
                        max_length_m,
                    )
                {
                    let pkt = ctx.vitals_state.leash_table.state_packet();
                    server_broadcast_pkt(
                        ctx.server,
                        None,
                        Channel::ReliableOrdered,
                        &pkt,
                        ctx.counters,
                    );
                    let _ = ctx.from_net_tx.send(NetToGame::LeashStateChanged {
                        leashes: ctx.vitals_state.leash_table.snapshot(),
                    });
                }
            }
            PeerActionKind::LeashStop => {
                if ctx.vitals_state.leash_table.stop_leash(target_peer_id) {
                    let pkt = ctx.vitals_state.leash_table.state_packet();
                    server_broadcast_pkt(
                        ctx.server,
                        None,
                        Channel::ReliableOrdered,
                        &pkt,
                        ctx.counters,
                    );
                    let _ = ctx.from_net_tx.send(NetToGame::LeashStateChanged {
                        leashes: ctx.vitals_state.leash_table.snapshot(),
                    });
                }
            }
            PeerActionKind::LeashTieAt { pos } => {
                if (target_peer_id == ctx.host_peer_id || ctx.peers.contains_key(&target_peer_id))
                    && ctx.vitals_state.leash_table.tie_at(target_peer_id, pos)
                {
                    let pkt = ctx.vitals_state.leash_table.state_packet();
                    server_broadcast_pkt(
                        ctx.server,
                        None,
                        Channel::ReliableOrdered,
                        &pkt,
                        ctx.counters,
                    );
                    let _ = ctx.from_net_tx.send(NetToGame::LeashStateChanged {
                        leashes: ctx.vitals_state.leash_table.snapshot(),
                    });
                }
            }
            PeerActionKind::LeashSetLength { max_length_m } => {
                if ctx
                    .vitals_state
                    .leash_table
                    .set_length(target_peer_id, max_length_m)
                {
                    let pkt = ctx.vitals_state.leash_table.state_packet();
                    server_broadcast_pkt(
                        ctx.server,
                        None,
                        Channel::ReliableOrdered,
                        &pkt,
                        ctx.counters,
                    );
                    let _ = ctx.from_net_tx.send(NetToGame::LeashStateChanged {
                        leashes: ctx.vitals_state.leash_table.snapshot(),
                    });
                }
            }
            other => {
                if let Some(entry) = ctx.peers.get(&target_peer_id) {
                    server_send_pkt(
                        ctx.server,
                        entry.client_id,
                        Channel::ReliableOrdered,
                        &Packet::PeerAction {
                            actor_peer_id: ctx.host_peer_id,
                            target_peer_id,
                            action: other,
                        },
                        ctx.counters,
                    );
                }
            }
        },
        GameToNet::BroadcastGravity {
            gravity,
            target_gravity,
            change_speed,
        } => {
            ctx.vitals_state.latest_gravity = Some((gravity, target_gravity, change_speed));
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::GravitySync {
                    gravity,
                    target_gravity,
                    change_speed,
                },
                ctx.counters,
            );
        }
        GameToNet::SendCharacterSitState(sit) => {
            match sit {
                Some(s) => {
                    ctx.vitals_state.latest_sit.insert(ctx.host_peer_id, s);
                }
                None => {
                    ctx.vitals_state.latest_sit.remove(&ctx.host_peer_id);
                }
            }
            server_broadcast_pkt(
                ctx.server,
                None,
                Channel::ReliableOrdered,
                &Packet::CharacterSitSync {
                    peer_id: ctx.host_peer_id,
                    sit,
                },
                ctx.counters,
            );
        }
        GameToNet::SendPeerDeviceControl {
            target_peer_id,
            command,
        } => {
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
                // Broadcast Vibe/Shock to ALL connected clients so both target and bystanders hear
                // 3D spatial buzz/zap (Host mirrors locally in `send_local_device_control`).
                server_broadcast_pkt(
                    ctx.server,
                    None,
                    Channel::ReliableOrdered,
                    &Packet::PeerDeviceControl {
                        actor_peer_id: ctx.host_peer_id,
                        target_peer_id,
                        command,
                    },
                    ctx.counters,
                );
            } else if is_timed_lock || target_peer_id == ctx.host_peer_id {
                let _ = ctx.from_net_tx.send(NetToGame::ApplyPeerDeviceControl {
                    actor_peer_id: ctx.host_peer_id,
                    target_peer_id,
                    command,
                });
            } else if let Some(entry) = ctx.peers.get(&target_peer_id) {
                server_send_pkt(
                    ctx.server,
                    entry.client_id,
                    Channel::ReliableOrdered,
                    &Packet::PeerDeviceControl {
                        actor_peer_id: ctx.host_peer_id,
                        target_peer_id,
                        command,
                    },
                    ctx.counters,
                );
            }
        }
        GameToNet::BroadcastTimedLocks { locks } => {
            ctx.vitals_state.latest_timed_locks = locks.clone();
            for (&pid, entry) in ctx.peers.iter() {
                let masked =
                    crate::controller::timed_locks::mask_timed_locks_for_viewer(&locks, pid);
                server_send_pkt(
                    ctx.server,
                    entry.client_id,
                    Channel::ReliableOrdered,
                    &Packet::TimedLockStatus { locks: masked },
                    ctx.counters,
                );
            }
        }
        GameToNet::Shutdown => return true,
    }
    false
}

fn broadcast_host_transform(
    ctx: &mut HostCommandContext<'_>,
    seq: u16,
    t: crate::transport::LocalTransformSample,
) {
    server_broadcast_pkt(
        ctx.server,
        None,
        Channel::UnreliableSequenced,
        &Packet::PlayerTransform {
            peer_id: ctx.host_peer_id,
            seq,
            timestamp_ms: t.timestamp_ms,
            pos: t.pos,
            rot: t.rot,
            vel: t.vel,
            look_dir: t.look_dir,
            stance: t.stance,
            anim_input: t.anim_input,
            anim_horiz_mag: t.anim_horiz_mag,
            is_grounded: t.is_grounded,
            control_mode: t.control_mode,
            arms_alternate: t.arms_alternate,
            arms_horizontal: t.arms_horizontal,
            arms_vertical: t.arms_vertical,
            guard_height: t.guard_height,
            override_arms_weight: t.override_arms_weight,
        },
        ctx.counters,
    );
}
