//! UDP Client (`renet2`) event loop, inbound packet handler, and outbound command sender.

use crate::protocol::{
    decode_packet, encode_packet, Channel, CharacterAppearance, Packet, SnapshotAssembler,
    HOST_PEER_ID, PROTOCOL_VERSION,
};
use crate::transport::client_commands::handle_client_command;
use crate::transport::relay_socket::{
    virtual_peer_addr, RelayControlEvent, RelaySocketConfig, RelaySocketHandle, RelayUdpSocket,
};
use crate::transport::{
    allocate_client_id, build_connection_config, generate_client_connect_token, unix_now,
    Ch0SequenceFilter, GameToNet, NetToGame, ReadyBindInfo, RelayClientStartParams,
    NET_TICK_PERIOD, STATS_INTERVAL,
};
use crate::ui_state::{NetMode, PacketCounters};
use crossbeam_channel::{Receiver, Sender};
use renet2::RenetClient;
use renet2_netcode::{ClientAuthentication, NativeSocket, NetcodeClientTransport};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

pub(crate) struct ClientLoopState {
    pub(crate) player_uid: String,
    pub(crate) name: String,
    pub(crate) preset: String,
    pub(crate) appearance: CharacterAppearance,
    pub(crate) local_peer_id: u32,
    pub(crate) host_peer_id: u32,
    pub(crate) host_epoch: u16,
    pub(crate) resume_epoch: Option<u16>,
    pub(crate) previous_peer_id: Option<u32>,
    pub(crate) next_xform_seq: u16,
    pub(crate) ch0_filter: Ch0SequenceFilter,
    pub(crate) vitals_ch0_filter: Ch0SequenceFilter,
    pub(crate) ragdoll_ch0_filter: Ch0SequenceFilter,
    pub(crate) snapshot_assembler: SnapshotAssembler,
    pub(crate) counters: PacketCounters,
    pub(crate) disconnect_reason: String,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_client(
    server_addr: SocketAddr,
    player_uid: String,
    name: String,
    preset: String,
    appearance: CharacterAppearance,
    to_net_rx: Receiver<GameToNet>,
    from_net_tx: Sender<NetToGame>,
    stop: Arc<AtomicBool>,
    ready_tx: Sender<Result<ReadyBindInfo, String>>,
) {
    let bind_ip = match server_addr.ip() {
        IpAddr::V4(v4) if v4.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(_) => IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
    };
    let udp = match UdpSocket::bind(SocketAddr::new(bind_ip, 0)) {
        Ok(s) => s,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("UDP client bind failed: {e}")));
            return;
        }
    };
    let bound_addr = match udp.local_addr() {
        Ok(a) => a,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("client local_addr failed: {e}")));
            return;
        }
    };
    let native_socket = match NativeSocket::new(udp) {
        Ok(s) => s,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("NativeSocket init failed: {e}")));
            return;
        }
    };

    let now_unix = unix_now();
    let client_id = allocate_client_id();
    let connect_token = match generate_client_connect_token(now_unix, client_id, server_addr) {
        Ok(t) => t,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };
    let auth = ClientAuthentication::Secure { connect_token };
    let transport = match NetcodeClientTransport::new(now_unix, auth, native_socket) {
        Ok(t) => t,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("NetcodeClientTransport init failed: {e}")));
            return;
        }
    };

    let _ = ready_tx.send(Ok((bound_addr, None)));
    run_client_loop(
        transport,
        bound_addr,
        None,
        0,
        HOST_PEER_ID,
        1,
        None,
        None,
        player_uid,
        name,
        preset,
        appearance,
        to_net_rx,
        from_net_tx,
        stop,
    );
}

pub(crate) fn run_relay_client(
    params: RelayClientStartParams,
    to_net_rx: Receiver<GameToNet>,
    from_net_tx: Sender<NetToGame>,
    stop: Arc<AtomicBool>,
    ready_tx: Sender<Result<ReadyBindInfo, String>>,
) {
    let cfg = RelaySocketConfig {
        relay_addr: params.relay_addr,
        room_id: params.room_id,
        local_peer_id: params.local_peer_id as u16,
        remote_host_peer_id: params.host_peer_id as u16,
        host_epoch: params.host_epoch,
        relay_token: params.relay_token,
        is_server: false,
    };
    let relay_sock = match params.shared_udp {
        Some(udp) => RelayUdpSocket::with_shared_udp(udp, cfg),
        None => RelayUdpSocket::bind_ephemeral(cfg),
    };
    let relay_sock = match relay_sock {
        Ok(s) => s,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("RelayUdpSocket client init failed: {e}")));
            return;
        }
    };
    let handle = relay_sock.handle();
    let shared_udp = handle.shared_udp();
    let server_virtual = virtual_peer_addr(params.room_id, params.host_peer_id as u16);

    let now_unix = unix_now();
    let client_id = allocate_client_id();
    let connect_token = match generate_client_connect_token(now_unix, client_id, server_virtual) {
        Ok(t) => t,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };
    let auth = ClientAuthentication::Secure { connect_token };
    let transport = match NetcodeClientTransport::new(now_unix, auth, relay_sock) {
        Ok(t) => t,
        Err(e) => {
            let _ = ready_tx.send(Err(format!(
                "NetcodeClientTransport (relay) init failed: {e}"
            )));
            return;
        }
    };

    let _ = ready_tx.send(Ok((params.relay_addr, Some(shared_udp))));
    run_client_loop(
        transport,
        params.relay_addr,
        Some(handle),
        params.local_peer_id,
        params.host_peer_id,
        params.host_epoch,
        params.resume_epoch,
        Some(params.local_peer_id),
        params.player_uid,
        params.name,
        params.preset,
        params.appearance,
        to_net_rx,
        from_net_tx,
        stop,
    );
}

#[allow(clippy::too_many_arguments)]
fn run_client_loop(
    mut transport: NetcodeClientTransport,
    bound_addr: SocketAddr,
    relay_handle: Option<RelaySocketHandle>,
    initial_local_peer_id: u32,
    initial_host_peer_id: u32,
    initial_host_epoch: u16,
    resume_epoch: Option<u16>,
    previous_peer_id: Option<u32>,
    player_uid: String,
    name: String,
    preset: String,
    appearance: CharacterAppearance,
    to_net_rx: Receiver<GameToNet>,
    from_net_tx: Sender<NetToGame>,
    stop: Arc<AtomicBool>,
) {
    let mut client = RenetClient::new(build_connection_config(), false);

    let _ = from_net_tx.send(NetToGame::Started {
        mode: NetMode::Client,
        local_peer_id: initial_local_peer_id,
        bound_addr,
    });

    let mut hello_sent = false;
    let mut st = ClientLoopState {
        player_uid,
        name,
        preset,
        appearance,
        local_peer_id: initial_local_peer_id,
        host_peer_id: initial_host_peer_id,
        host_epoch: initial_host_epoch,
        resume_epoch,
        previous_peer_id,
        next_xform_seq: 1,
        ch0_filter: Ch0SequenceFilter::new(),
        vitals_ch0_filter: Ch0SequenceFilter::new(),
        ragdoll_ch0_filter: Ch0SequenceFilter::new(),
        snapshot_assembler: SnapshotAssembler::new(),
        counters: PacketCounters::default(),
        disconnect_reason: "client stopped".to_string(),
    };

    let mut last_tick = Instant::now();
    let mut last_stats = Instant::now();
    let mut explicit_shutdown = false;
    let mut migration_signaled = false;

    loop {
        if stop.load(Ordering::Acquire) {
            explicit_shutdown = true;
            break;
        }

        let now = Instant::now();
        let dt = now.duration_since(last_tick);
        last_tick = now;

        client.update(dt);
        if let Err(e) = transport.update(dt, &mut client) {
            st.disconnect_reason = format!("transport error: {e}");
            break;
        }

        // Drain relay UDP control pushes (`CTRL_HOST_MIGRATE` for sub-second zero-reload handoff).
        if let Some(handle) = &relay_handle {
            for ev in handle.drain_control_events() {
                if let RelayControlEvent::HostMigrate {
                    new_host_peer_id,
                    new_host_epoch,
                    departed_host_peer_id,
                    host_ready,
                } = ev
                {
                    if new_host_epoch > st.host_epoch {
                        migration_signaled = true;
                        let _ = from_net_tx.send(NetToGame::RelayHostMigrate {
                            new_host_peer_id: u32::from(new_host_peer_id),
                            new_host_epoch,
                            departed_host_peer_id: u32::from(departed_host_peer_id),
                            host_ready,
                        });
                    }
                }
            }
        }

        if client.is_disconnected() {
            if let Some(r) = client.disconnect_reason() {
                st.disconnect_reason = r.to_string();
            }
            break;
        }

        if client.is_connected() && !hello_sent {
            hello_sent = true;
            client_send_pkt(
                &mut client,
                Channel::ReliableOrdered,
                &Packet::Hello {
                    protocol_version: PROTOCOL_VERSION,
                    player_uid: st.player_uid.clone(),
                    name: st.name.clone(),
                    preset: st.preset.clone(),
                    appearance: st.appearance.clone(),
                    resume_epoch: st.resume_epoch,
                    previous_peer_id: st.previous_peer_id,
                },
                &mut st.counters,
            );
        }

        let mut host_closed = false;
        for ch in [
            Channel::ReliableOrdered,
            Channel::UnreliableSequenced,
            Channel::ReliableUnordered,
        ] {
            while let Some(bytes) = client.receive_message(ch as u8) {
                st.counters.rx_packets = st.counters.rx_packets.saturating_add(1);
                st.counters.rx_bytes = st.counters.rx_bytes.saturating_add(bytes.len() as u64);
                if let Ok(pkt) = decode_packet(&bytes) {
                    if handle_client_packet(pkt, &mut st, &from_net_tx) {
                        host_closed = true;
                        break;
                    }
                }
            }
            if host_closed {
                break;
            }
        }
        if host_closed {
            break;
        }

        let mut should_exit = false;
        while let Ok(cmd) = to_net_rx.try_recv() {
            if handle_client_command(cmd, &mut client, &mut st) {
                should_exit = true;
                explicit_shutdown = true;
                break;
            }
        }
        if should_exit {
            break;
        }

        if now.duration_since(last_stats) >= STATS_INTERVAL {
            last_stats = now;
            if client.is_connected() {
                let rtt_ms = (client.rtt() * 1000.0) as f32;
                let _ = from_net_tx.send(NetToGame::PeerRttUpdated {
                    peer_id: st.host_peer_id,
                    rtt_ms,
                });
            }
            let _ = from_net_tx.send(NetToGame::StatsUpdated(st.counters));
        }

        if let Err(e) = transport.send_packets(&mut client) {
            st.disconnect_reason = format!("send error: {e}");
            break;
        }
        thread::sleep(NET_TICK_PERIOD);
    }

    if explicit_shutdown && client.is_connected() && st.local_peer_id != 0 {
        client_send_pkt(
            &mut client,
            Channel::ReliableOrdered,
            &Packet::PeerLeft {
                peer_id: st.local_peer_id,
                reason: "client disconnected".to_string(),
            },
            &mut st.counters,
        );
        let _ = transport.send_packets(&mut client);
        thread::sleep(std::time::Duration::from_millis(25));
    }
    client.disconnect();
    let _ = transport.send_packets(&mut client);
    transport.disconnect();

    // In Relay mode, losing the Host without an explicit shutdown triggers zero-reload Host
    // Migration instead of kicking the player back to Main Menu!
    if relay_handle.is_some() && !explicit_shutdown {
        if !migration_signaled {
            let _ = from_net_tx.send(NetToGame::RelayHostLost {
                former_host_peer_id: st.host_peer_id,
                reason: st.disconnect_reason,
            });
        }
    } else {
        let _ = from_net_tx.send(NetToGame::Disconnected {
            reason: st.disconnect_reason,
        });
    }
}

/// Returns `true` if the host closed the connection and the client loop should exit.
fn handle_client_packet(
    pkt: Packet,
    st: &mut ClientLoopState,
    from_net_tx: &Sender<NetToGame>,
) -> bool {
    match pkt {
        Packet::Welcome {
            assigned_peer_id,
            host_peer_id,
            host_epoch,
            scene_handle,
            peers,
            spawn_pos,
            spawn_rot,
            expects_world_snapshot,
            ..
        } => {
            st.local_peer_id = assigned_peer_id;
            st.host_peer_id = host_peer_id;
            st.host_epoch = host_epoch;
            let _ = from_net_tx.send(NetToGame::Connected {
                local_peer_id: st.local_peer_id,
                host_peer_id,
                host_epoch,
                scene_handle,
                peers,
                spawn_pos,
                spawn_rot,
                expects_world_snapshot,
            });
        }
        Packet::WorldSnapshotChunk {
            transfer_id,
            chunk_index,
            total_chunks,
            data,
        } => match st
            .snapshot_assembler
            .push_chunk(transfer_id, chunk_index, total_chunks, data)
        {
            Ok(Some(raw_save_bytes)) => {
                let _ = from_net_tx.send(NetToGame::SnapshotProgress {
                    sending: false,
                    completed_chunks: total_chunks,
                    total_chunks,
                });
                let _ = from_net_tx.send(NetToGame::WorldSnapshotReceived {
                    transfer_id,
                    raw_save_bytes,
                });
            }
            Ok(None) => {
                if let Some((done, total)) = st.snapshot_assembler.progress() {
                    let _ = from_net_tx.send(NetToGame::SnapshotProgress {
                        sending: false,
                        completed_chunks: done,
                        total_chunks: total,
                    });
                }
            }
            Err(err) => {
                let _ = from_net_tx.send(NetToGame::Error(format!(
                    "world snapshot chunk error: {err}"
                )));
            }
        },
        Packet::PeerJoined(info) => {
            let _ = from_net_tx.send(NetToGame::PeerJoined(info));
        }
        Packet::PeerLeft { peer_id, reason } => {
            if peer_id == st.host_peer_id {
                st.disconnect_reason = reason;
                return true;
            }
            st.ch0_filter.remove(peer_id);
            st.vitals_ch0_filter.remove(peer_id);
            st.ragdoll_ch0_filter.remove(peer_id);
            let _ = from_net_tx.send(NetToGame::PeerLeft { peer_id, reason });
        }
        Packet::PlayerTransform {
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
        } => {
            if !st.ch0_filter.accept(peer_id, seq) {
                st.counters.dropped_stale_ch0 = st.counters.dropped_stale_ch0.saturating_add(1);
                return false;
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
        }
        Packet::DoorState {
            door_guid,
            action,
            locked,
            open,
            initiator_peer_id,
        } => {
            let _ = from_net_tx.send(NetToGame::ApplyDoorState {
                door_guid,
                action,
                locked,
                open,
                initiator_peer_id,
            });
        }
        Packet::ElevatorSync {
            elevator_guid,
            action,
            target_floor_index,
            cabin_pos,
            initiator_peer_id,
        } => {
            let _ = from_net_tx.send(NetToGame::ApplyElevatorSync {
                elevator_guid,
                action,
                target_floor_index,
                cabin_pos,
                initiator_peer_id,
            });
        }
        Packet::TeleportOverride {
            target_peer_id,
            seq,
            pos,
            rot,
            reason,
        } => {
            let _ = from_net_tx.send(NetToGame::ApplyTeleportOverride {
                target_peer_id,
                seq,
                pos,
                rot,
                reason,
            });
        }
        Packet::AppearanceUpdate {
            peer_id,
            appearance,
        } => {
            let _ = from_net_tx.send(NetToGame::ApplyAppearance {
                peer_id,
                appearance,
            });
        }
        Packet::ChatMsg {
            sender_peer_id,
            sender_name,
            text,
        } => {
            let _ = from_net_tx.send(NetToGame::ChatReceived {
                sender_peer_id,
                sender_name,
                text,
            });
        }
        Packet::OwnershipGrant {
            object_guid,
            owner_peer_id,
            kind,
            is_owner_locked,
            generation,
        } => {
            let _ = from_net_tx.send(NetToGame::OwnershipGranted {
                object_guid,
                owner_peer_id,
                kind,
                is_owner_locked,
                generation,
            });
        }
        Packet::OwnershipRelease {
            object_guid,
            former_owner_peer_id,
        } => {
            let _ = from_net_tx.send(NetToGame::OwnershipReleased {
                object_guid,
                former_owner_peer_id,
            });
        }
        Packet::SceneLoading { scene_handle } => {
            let _ = from_net_tx.send(NetToGame::LoadingBarrierUpdate {
                active: true,
                scene_handle,
                pending_peers: vec![st.local_peer_id],
            });
        }
        Packet::SceneBarrierCleared { scene_handle } => {
            let _ = from_net_tx.send(NetToGame::LoadingBarrierUpdate {
                active: false,
                scene_handle,
                pending_peers: Vec::new(),
            });
        }
        Packet::OneShotEffect { kind, pos, param } => {
            let _ = from_net_tx.send(NetToGame::OneShotEffectReceived { kind, pos, param });
        }
        Packet::SpawnEntity(data) => {
            let _ = from_net_tx.send(NetToGame::ApplySpawnEntity(data));
        }
        Packet::DespawnEntity {
            guid,
            initiator_peer_id,
        } => {
            let _ = from_net_tx.send(NetToGame::ApplyDespawnEntity {
                guid,
                initiator_peer_id,
            });
        }
        Packet::ItemOwnerSync(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyItemOwnerSync(data));
        }
        Packet::ItemLockSync(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyItemLockSync(data));
        }
        Packet::ItemSecuritySync(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyItemSecuritySync(data));
        }
        Packet::ItemQuantitySync(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyItemQuantitySync(data));
        }
        Packet::TetherSync(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyTetherSync(data));
        }
        Packet::LooseItemTransform(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyLooseItemTransform(data));
        }
        Packet::CharacterVitalsSync(data) => {
            if !st.vitals_ch0_filter.accept(data.peer_id, data.seq) {
                st.counters.dropped_stale_ch0 = st.counters.dropped_stale_ch0.saturating_add(1);
                return false;
            }
            let _ = from_net_tx.send(NetToGame::ApplyCharacterVitals(data));
        }
        Packet::CharacterExpressionSync(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyCharacterExpression(data));
        }
        Packet::CharacterSplatsSync(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyCharacterSplats(data));
        }
        Packet::CharacterVocalSync(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyCharacterVocal(data));
        }
        Packet::CharacterSpeechSync(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyCharacterSpeech(data));
        }
        Packet::PlayerRagdollPose(data) => {
            if !st.ragdoll_ch0_filter.accept(data.peer_id, data.seq) {
                st.counters.dropped_stale_ch0 = st.counters.dropped_stale_ch0.saturating_add(1);
                return false;
            }
            let _ = from_net_tx.send(NetToGame::ApplyRagdollPose(data));
        }
        Packet::CharacterAnimEvent(data) => {
            let _ = from_net_tx.send(NetToGame::ApplyCharacterAnimEvent(data));
        }
        Packet::PeerAction {
            actor_peer_id,
            target_peer_id,
            action,
        } if target_peer_id == st.local_peer_id => {
            let _ = from_net_tx.send(NetToGame::ApplyPeerAction {
                actor_peer_id,
                action,
            });
        }
        Packet::CarryState {
            carrier_peer_id,
            carried_peer_id,
            style,
        } => {
            let _ = from_net_tx.send(NetToGame::CarryStateChanged {
                carrier_peer_id,
                carried_peer_id,
                style,
            });
        }
        Packet::GravitySync {
            gravity,
            target_gravity,
            change_speed,
        } => {
            let _ = from_net_tx.send(NetToGame::ApplyGravity {
                gravity,
                target_gravity,
                change_speed,
            });
        }
        Packet::CharacterSitSync { peer_id, sit } => {
            let _ = from_net_tx.send(NetToGame::ApplyCharacterSitState { peer_id, sit });
        }
        Packet::PeerDeviceControl {
            actor_peer_id,
            target_peer_id,
            command,
        } if target_peer_id == st.local_peer_id
            || matches!(
                command,
                crate::protocol::DeviceControlKind::Vibe(_)
                    | crate::protocol::DeviceControlKind::Shock(_)
            ) =>
        {
            let _ = from_net_tx.send(NetToGame::ApplyPeerDeviceControl {
                actor_peer_id,
                target_peer_id,
                command,
            });
        }
        Packet::TimedLockStatus { locks } => {
            let _ = from_net_tx.send(NetToGame::TimedLockStatusUpdated { locks });
        }
        Packet::LeashState { leashes } => {
            let _ = from_net_tx.send(NetToGame::LeashStateChanged { leashes });
        }
        _ => {}
    }
    false
}

pub(crate) fn client_send_pkt(
    client: &mut RenetClient,
    ch: Channel,
    pkt: &Packet,
    counters: &mut PacketCounters,
) {
    if let Ok(bytes) = encode_packet(pkt) {
        counters.tx_packets = counters.tx_packets.saturating_add(1);
        counters.tx_bytes = counters.tx_bytes.saturating_add(bytes.len() as u64);
        client.send_message(ch as u8, bytes);
    }
}
