//! Authoritative Listen-Server (`renet2`) event loop.

use crate::controller::leash_table::LeashTable;
use crate::controller::shadow_ledger::PromotedHostState;
use crate::ownership::{BarrierState, LoadingBarrier, OwnershipTable};
use crate::protocol::{
    decode_packet, encode_packet, Channel, CharacterAppearance, CharacterSitState,
    CharacterSplatsData, CharacterVitalsData, NetVec3, Packet, PeerInfo, TimedLockInfo,
    HOST_PEER_ID, RENET_PROTOCOL_ID,
};
use crate::transport::items_ledger::HostEntityLedger;
use crate::transport::relay_socket::{
    bind_random_free_udp_port, virtual_peer_addr, RelayControlEvent, RelaySocketConfig,
    RelaySocketHandle, RelayUdpSocket, DEFAULT_FREE_PORT_MAX, DEFAULT_FREE_PORT_MIN,
};
use crate::transport::server_commands::{handle_host_command, HostCommandContext};
use crate::transport::server_packets::handle_host_packet;
use crate::transport::{
    build_connection_config, unix_now, CarryTable, Ch0SequenceFilter, GameToNet, NetToGame,
    ReadyBindInfo, RelayHostStartParams, MAX_CLIENTS, NET_TICK_PERIOD, STATS_INTERVAL,
};
use crate::ui_state::{NetMode, PacketCounters};
use crossbeam_channel::{Receiver, Sender};
use renet2::{ClientId, RenetServer, ServerEvent};
use renet2_netcode::{
    NativeSocket, NetcodeServerTransport, ServerAuthentication, ServerSetupConfig,
};
use std::collections::{HashMap, HashSet};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

pub(crate) struct HostPeerEntry {
    pub(crate) client_id: ClientId,
    pub(crate) info: PeerInfo,
}

/// Authoritative Host cache + Ch0 sequence filter for per-peer vitals and splats catchup.
#[derive(Default)]
pub(crate) struct HostVitalsState {
    pub(crate) ch0_filter: Ch0SequenceFilter,
    pub(crate) ragdoll_ch0_filter: Ch0SequenceFilter,
    pub(crate) latest_vitals: HashMap<u32, CharacterVitalsData>,
    pub(crate) latest_splats: HashMap<u32, CharacterSplatsData>,
    pub(crate) latest_sit: HashMap<u32, CharacterSitState>,
    pub(crate) latest_gravity: Option<(NetVec3, NetVec3, f32)>,
    pub(crate) latest_timed_locks: Vec<TimedLockInfo>,
    pub(crate) leash_table: LeashTable,
    /// Peer IDs that were actively in the session prior to host migration and are eligible for
    /// one-time zero-reload migration resume (`resume_epoch == Some(host_epoch)`, `#408`).
    pub(crate) migrated_peer_ids: HashSet<u32>,
}

impl HostVitalsState {
    pub(crate) fn remove_peer(&mut self, peer_id: u32) {
        self.ch0_filter.remove(peer_id);
        self.ragdoll_ch0_filter.remove(peer_id);
        self.latest_vitals.remove(&peer_id);
        self.latest_splats.remove(&peer_id);
        self.latest_sit.remove(&peer_id);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_host(
    bind_addr: SocketAddr,
    host_uid: String,
    host_name: String,
    host_preset: String,
    scene_handle: i32,
    host_appearance: CharacterAppearance,
    deferred_welcome: bool,
    to_net_rx: Receiver<GameToNet>,
    from_net_tx: Sender<NetToGame>,
    stop: Arc<AtomicBool>,
    ready_tx: Sender<Result<ReadyBindInfo, String>>,
) {
    let (udp, bound_addr) = if bind_addr.port() == 0 && !bind_addr.ip().is_loopback() {
        match bind_random_free_udp_port(DEFAULT_FREE_PORT_MIN, DEFAULT_FREE_PORT_MAX) {
            Ok(pair) => pair,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("UDP random-port host bind failed: {e}")));
                return;
            }
        }
    } else {
        let sock = match UdpSocket::bind(bind_addr) {
            Ok(s) => s,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("UDP host bind {bind_addr} failed: {e}")));
                return;
            }
        };
        let addr = match sock.local_addr() {
            Ok(a) => a,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("local_addr failed: {e}")));
                return;
            }
        };
        (sock, addr)
    };
    let native_socket = match NativeSocket::new(udp) {
        Ok(s) => s,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("NativeSocket init failed: {e}")));
            return;
        }
    };

    let setup_cfg = ServerSetupConfig {
        current_time: unix_now(),
        max_token_lifetime: 0,
        max_clients: MAX_CLIENTS,
        protocol_id: RENET_PROTOCOL_ID,
        socket_addresses: vec![vec![bound_addr]],
        authentication: ServerAuthentication::Unsecure,
    };

    let transport = match NetcodeServerTransport::new(setup_cfg, native_socket) {
        Ok(t) => t,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("NetcodeServerTransport init failed: {e}")));
            return;
        }
    };

    let _ = ready_tx.send(Ok((bound_addr, None)));
    run_host_loop(
        transport,
        bound_addr,
        None,
        HOST_PEER_ID,
        1,
        host_uid,
        host_name,
        host_preset,
        scene_handle,
        host_appearance,
        deferred_welcome,
        None,
        to_net_rx,
        from_net_tx,
        stop,
    );
}

pub(crate) fn run_relay_host(
    params: RelayHostStartParams,
    to_net_rx: Receiver<GameToNet>,
    from_net_tx: Sender<NetToGame>,
    stop: Arc<AtomicBool>,
    ready_tx: Sender<Result<ReadyBindInfo, String>>,
) {
    let cfg = RelaySocketConfig {
        relay_addr: params.relay_addr,
        room_id: params.room_id,
        local_peer_id: params.local_peer_id as u16,
        remote_host_peer_id: params.local_peer_id as u16,
        host_epoch: params.host_epoch,
        relay_token: params.relay_token,
        is_server: true,
    };
    let relay_sock = match params.shared_udp {
        Some(udp) => RelayUdpSocket::with_shared_udp(udp, cfg),
        None => RelayUdpSocket::bind_ephemeral(cfg),
    };
    let relay_sock = match relay_sock {
        Ok(s) => s,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("RelayUdpSocket host init failed: {e}")));
            return;
        }
    };
    let handle = relay_sock.handle();
    let shared_udp = handle.shared_udp();
    let virtual_addr = virtual_peer_addr(params.room_id, params.local_peer_id as u16);

    let setup_cfg = ServerSetupConfig {
        current_time: unix_now(),
        max_token_lifetime: 0,
        max_clients: MAX_CLIENTS,
        protocol_id: RENET_PROTOCOL_ID,
        socket_addresses: vec![vec![virtual_addr]],
        authentication: ServerAuthentication::Unsecure,
    };

    let transport = match NetcodeServerTransport::new(setup_cfg, relay_sock) {
        Ok(t) => t,
        Err(e) => {
            let _ = ready_tx.send(Err(format!(
                "NetcodeServerTransport (relay) init failed: {e}"
            )));
            return;
        }
    };

    let _ = ready_tx.send(Ok((params.relay_addr, Some(shared_udp))));
    let was_promoted = params.promoted_state.is_some();
    if was_promoted {
        let _ = from_net_tx.send(NetToGame::PromotedToHost {
            host_epoch: params.host_epoch,
            local_peer_id: params.local_peer_id,
        });
    }
    run_host_loop(
        transport,
        params.relay_addr,
        Some(handle),
        params.local_peer_id,
        params.host_epoch,
        params.host_uid,
        params.host_name,
        params.host_preset,
        params.scene_handle,
        params.appearance,
        params.deferred_welcome,
        params.promoted_state,
        to_net_rx,
        from_net_tx,
        stop,
    );
}

#[allow(clippy::too_many_arguments)]
fn run_host_loop(
    mut transport: NetcodeServerTransport,
    bound_addr: SocketAddr,
    relay_handle: Option<RelaySocketHandle>,
    host_peer_id: u32,
    host_epoch: u16,
    host_uid: String,
    mut host_name: String,
    mut host_preset: String,
    mut scene_handle: i32,
    mut host_appearance: CharacterAppearance,
    deferred_welcome: bool,
    promoted_state: Option<PromotedHostState>,
    to_net_rx: Receiver<GameToNet>,
    from_net_tx: Sender<NetToGame>,
    stop: Arc<AtomicBool>,
) {
    let mut server = RenetServer::new(build_connection_config());
    let _ = from_net_tx.send(NetToGame::Started {
        mode: NetMode::Host,
        local_peer_id: host_peer_id,
        bound_addr,
    });

    let mut client_to_peer: HashMap<ClientId, u32> = HashMap::new();
    let mut peers: HashMap<u32, HostPeerEntry> = HashMap::new();
    let mut next_peer_id: u32 = host_peer_id.saturating_add(1);
    let mut next_teleport_seq: u32 = 1;
    let mut next_transfer_id: u32 = 1;
    let mut next_host_xform_seq: u16 = 1;
    let mut server_tick: u32 = 0;

    let mut ch0_filter = Ch0SequenceFilter::new();
    let mut vitals_state = HostVitalsState::default();
    let mut ownership = OwnershipTable::new();
    let mut entity_ledger = HostEntityLedger::new();
    let mut carry_table = CarryTable::new();
    let mut reconcile_packets: Vec<Packet> = Vec::new();
    if let Some(promoted) = promoted_state {
        entity_ledger = promoted.entity_ledger;
        ownership = promoted.ownership;
        carry_table = promoted.carry_table;
        vitals_state.latest_vitals = promoted.latest_vitals;
        vitals_state.latest_splats = promoted.latest_splats;
        vitals_state.latest_sit = promoted.latest_sit;
        vitals_state.leash_table = promoted.leash_table;
        vitals_state.migrated_peer_ids = promoted
            .known_peers
            .keys()
            .copied()
            .filter(|&pid| pid != host_peer_id)
            .collect();
        next_peer_id = promoted.next_peer_id.max(host_peer_id.saturating_add(1));
        if promoted.scene_handle != 0 {
            scene_handle = promoted.scene_handle;
        }
        reconcile_packets = promoted.reconcile_packets;
    }
    let mut loading_barrier = LoadingBarrier::default();
    let mut counters = PacketCounters::default();

    let mut last_tick = Instant::now();
    let mut last_stats = Instant::now();
    let mut role_revoked = false;

    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }

        let now = Instant::now();
        let dt = now.duration_since(last_tick);
        last_tick = now;
        server_tick = server_tick.wrapping_add(1);

        server.update(dt);
        if let Err(e) = transport.update(dt, &mut server) {
            let _ = from_net_tx.send(NetToGame::Error(format!("host transport error: {e:?}")));
        }

        // Split-brain fence: if fots-relay already moved to a newer host_epoch with another host,
        // step down cleanly and notify the controller.
        if let Some(handle) = &relay_handle {
            for ev in handle.drain_control_events() {
                if let RelayControlEvent::HostMigrate {
                    new_host_peer_id,
                    new_host_epoch,
                    departed_host_peer_id,
                    host_ready,
                } = ev
                {
                    if new_host_epoch > host_epoch && u32::from(new_host_peer_id) != host_peer_id {
                        let _ = from_net_tx.send(NetToGame::RelayHostMigrate {
                            new_host_peer_id: u32::from(new_host_peer_id),
                            new_host_epoch,
                            departed_host_peer_id: u32::from(departed_host_peer_id),
                            host_ready,
                        });
                        role_revoked = true;
                        break;
                    }
                }
            }
            if role_revoked {
                break;
            }
        }

        // 1. Process renet2 connection lifecycle events.
        while let Some(ev) = server.get_event() {
            match ev {
                ServerEvent::ClientConnected { client_id: _ } => {}
                ServerEvent::ClientDisconnected { client_id, reason } => {
                    if let Some(peer_id) = client_to_peer.remove(&client_id) {
                        peers.remove(&peer_id);
                        ch0_filter.remove(peer_id);
                        vitals_state.remove_peer(peer_id);
                        if vitals_state.leash_table.remove_peer(peer_id) {
                            let leash_pkt = vitals_state.leash_table.state_packet();
                            server_broadcast_pkt(
                                &mut server,
                                None,
                                Channel::ReliableOrdered,
                                &leash_pkt,
                                &mut counters,
                            );
                            let _ = from_net_tx.send(NetToGame::LeashStateChanged {
                                leashes: vitals_state.leash_table.snapshot(),
                            });
                        }
                        for carry_pkt in carry_table.remove_peer(peer_id) {
                            if let Packet::CarryState {
                                carrier_peer_id,
                                carried_peer_id,
                                style,
                            } = carry_pkt
                            {
                                server_broadcast_pkt(
                                    &mut server,
                                    None,
                                    Channel::ReliableOrdered,
                                    &carry_pkt,
                                    &mut counters,
                                );
                                let _ = from_net_tx.send(NetToGame::CarryStateChanged {
                                    carrier_peer_id,
                                    carried_peer_id,
                                    style,
                                });
                            }
                        }

                        for released_guid in ownership.release_all_for_peer(peer_id) {
                            let pkt = Packet::OwnershipRelease {
                                object_guid: released_guid,
                                former_owner_peer_id: peer_id,
                            };
                            server_broadcast_pkt(
                                &mut server,
                                None,
                                Channel::ReliableOrdered,
                                &pkt,
                                &mut counters,
                            );
                            let _ = from_net_tx.send(NetToGame::OwnershipReleased {
                                object_guid: released_guid,
                                former_owner_peer_id: peer_id,
                            });
                        }

                        if loading_barrier.is_active() {
                            loading_barrier.remove_peer(peer_id);
                            check_and_flush_host_barrier(
                                &mut loading_barrier,
                                &mut server,
                                &from_net_tx,
                                now,
                                &mut counters,
                            );
                        }

                        let reason_str = reason.to_string();
                        let _ = from_net_tx.send(NetToGame::PeerLeft {
                            peer_id,
                            reason: reason_str.clone(),
                        });
                        server_broadcast_pkt(
                            &mut server,
                            None,
                            Channel::ReliableOrdered,
                            &Packet::PeerLeft {
                                peer_id,
                                reason: reason_str,
                            },
                            &mut counters,
                        );
                    }
                }
            }
        }

        // 2. Receive packets across all 3 channels for every connected renet2 client.
        let active_client_ids: Vec<ClientId> = server.clients_id();
        for client_id in active_client_ids {
            for ch in [
                Channel::ReliableOrdered,
                Channel::UnreliableSequenced,
                Channel::ReliableUnordered,
            ] {
                while let Some(bytes) = server.receive_message(client_id, ch as u8) {
                    counters.rx_packets = counters.rx_packets.saturating_add(1);
                    counters.rx_bytes = counters.rx_bytes.saturating_add(bytes.len() as u64);
                    if let Ok(pkt) = decode_packet(&bytes) {
                        handle_host_packet(
                            &mut server,
                            client_id,
                            pkt,
                            now,
                            host_peer_id,
                            host_epoch,
                            &host_uid,
                            &host_name,
                            &host_preset,
                            &host_appearance,
                            deferred_welcome,
                            scene_handle,
                            server_tick,
                            &reconcile_packets,
                            &mut client_to_peer,
                            &mut peers,
                            &mut next_peer_id,
                            &mut ch0_filter,
                            &mut vitals_state,
                            &mut ownership,
                            &mut entity_ledger,
                            &mut carry_table,
                            &mut loading_barrier,
                            &from_net_tx,
                            &mut counters,
                        );
                    }
                }
            }
        }

        // 3. Drain main-thread commands.
        let mut should_exit = false;
        while let Ok(cmd) = to_net_rx.try_recv() {
            let mut cmd_ctx = HostCommandContext {
                server: &mut server,
                now,
                server_tick,
                host_peer_id,
                host_epoch,
                host_uid: &host_uid,
                host_name: &mut host_name,
                host_preset: &mut host_preset,
                host_appearance: &mut host_appearance,
                scene_handle: &mut scene_handle,
                peers: &peers,
                next_teleport_seq: &mut next_teleport_seq,
                next_transfer_id: &mut next_transfer_id,
                next_host_xform_seq: &mut next_host_xform_seq,
                ownership: &mut ownership,
                entity_ledger: &mut entity_ledger,
                carry_table: &mut carry_table,
                vitals_state: &mut vitals_state,
                loading_barrier: &mut loading_barrier,
                from_net_tx: &from_net_tx,
                counters: &mut counters,
            };
            if handle_host_command(cmd, &mut cmd_ctx) {
                should_exit = true;
                break;
            }
        }
        if should_exit {
            break;
        }

        // 4. Evaluate 60s loading barrier timeout.
        if loading_barrier.is_active() {
            check_and_flush_host_barrier(
                &mut loading_barrier,
                &mut server,
                &from_net_tx,
                now,
                &mut counters,
            );
        }

        // 5. Emit RTT and transport stats periodically.
        if now.duration_since(last_stats) >= STATS_INTERVAL {
            last_stats = now;
            for (&peer_id, entry) in &peers {
                let rtt_ms = (server.rtt(entry.client_id) * 1000.0) as f32;
                let _ = from_net_tx.send(NetToGame::PeerRttUpdated { peer_id, rtt_ms });
            }
            let _ = from_net_tx.send(NetToGame::StatsUpdated(counters));
        }

        transport.send_packets(&mut server);
        thread::sleep(NET_TICK_PERIOD);
    }

    // Clean host shutdown: notify clients and flush disconnect packets (skip when role revoked).
    if !role_revoked {
        server_broadcast_pkt(
            &mut server,
            None,
            Channel::ReliableOrdered,
            &Packet::PeerLeft {
                peer_id: host_peer_id,
                reason: "host shutting down".to_string(),
            },
            &mut counters,
        );
        transport.send_packets(&mut server);
        transport.disconnect_all(&mut server);
        let _ = from_net_tx.send(NetToGame::Disconnected {
            reason: "host stopped".to_string(),
        });
    } else {
        transport.disconnect_all(&mut server);
    }
}

pub(crate) fn check_and_flush_host_barrier(
    barrier: &mut LoadingBarrier,
    server: &mut RenetServer,
    from_net_tx: &Sender<NetToGame>,
    now: Instant,
    counters: &mut PacketCounters,
) {
    match barrier.evaluate(now) {
        BarrierState::AllReady | BarrierState::TimedOut => {
            let scene_handle = barrier.scene_handle();
            barrier.clear();
            server_broadcast_pkt(
                server,
                None,
                Channel::ReliableOrdered,
                &Packet::SceneBarrierCleared { scene_handle },
                counters,
            );
            let _ = from_net_tx.send(NetToGame::LoadingBarrierUpdate {
                active: false,
                scene_handle,
                pending_peers: Vec::new(),
            });
        }
        BarrierState::Waiting | BarrierState::Inactive => {}
    }
}

pub(crate) fn server_send_pkt(
    server: &mut RenetServer,
    client_id: ClientId,
    ch: Channel,
    pkt: &Packet,
    counters: &mut PacketCounters,
) {
    if let Ok(bytes) = encode_packet(pkt) {
        counters.tx_packets = counters.tx_packets.saturating_add(1);
        counters.tx_bytes = counters.tx_bytes.saturating_add(bytes.len() as u64);
        server.send_message(client_id, ch as u8, bytes);
    }
}

pub(crate) fn server_broadcast_pkt(
    server: &mut RenetServer,
    except_client: Option<ClientId>,
    ch: Channel,
    pkt: &Packet,
    counters: &mut PacketCounters,
) {
    if let Ok(bytes) = encode_packet(pkt) {
        let len = bytes.len() as u64;
        match except_client {
            Some(ex) => server.broadcast_message_except(ex, ch as u8, bytes),
            None => server.broadcast_message(ch as u8, bytes),
        }
        counters.tx_packets = counters.tx_packets.saturating_add(1);
        counters.tx_bytes = counters.tx_bytes.saturating_add(len);
    }
}
