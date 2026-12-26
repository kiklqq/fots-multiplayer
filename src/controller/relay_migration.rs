//! Discovery worker integration, `fots-relay` session lifecycle, and seamless zero-reload
//! automatic Host Migration (`#215`).

use crate::controller::MultiplayerController;
use crate::discovery::{
    DiscoveryCommand, DiscoveryEvent, DiscoveryWorker, HeartbeatReq, HostReadyReq, LeaveRoomReq,
};
use crate::game_sync::hooks_anim::set_peer_bound_arms;
use crate::game_sync::set_outbound_sync_enabled;
use crate::plugin::{log_info_host, log_warn_host};
use crate::protocol::Packet;
use crate::transport::{
    decode_relay_token_hex, NetRuntime, RelayClientStartParams, RelayHostStartParams,
};
use crate::ui_state::{LogKind, NetMode};
use std::net::SocketAddr;

/// Periodic HTTP heartbeat interval while acting as Relay Host (seconds).
const HOST_HEARTBEAT_INTERVAL_SECS: f32 = 2.0;
/// Periodic HTTP heartbeat interval while connected as Relay Client (seconds).
const CLIENT_HEARTBEAT_INTERVAL_SECS: f32 = 3.0;
/// Accelerated HTTP heartbeat interval while waiting for a newly elected Host to post `/host-ready`.
const MIGRATING_HEARTBEAT_INTERVAL_SECS: f32 = 0.5;
/// Maximum time (seconds) to wait for Host Migration recovery before disconnecting cleanly.
const MIGRATION_TIMEOUT_SECS: f64 = 12.0;

/// Active `fots-relay` room credentials held by [`MultiplayerController`].
#[derive(Debug, Clone)]
pub(crate) struct ActiveRelaySession {
    pub(crate) room_id: u16,
    pub(crate) room_name: String,
    pub(crate) relay_addr: SocketAddr,
    pub(crate) relay_token: [u8; 16],
    pub(crate) relay_token_hex: String,
    pub(crate) heartbeat_accum_secs: f32,
}

/// In-flight zero-reload Host Migration waiting for the newly elected Host to report `host_ready`.
#[derive(Debug, Clone)]
pub(crate) struct PendingHostMigration {
    pub(crate) new_host_epoch: u16,
    pub(crate) departed_host_peer_id: u32,
    pub(crate) started_at_secs: f64,
}

impl MultiplayerController {
    /// Lazily start the background `DiscoveryWorker` thread targeting `self.profile.discovery_url`.
    pub(crate) fn ensure_discovery_worker(&mut self) -> Option<&DiscoveryWorker> {
        if self.discovery.is_none() {
            match DiscoveryWorker::start(self.profile.discovery_url.clone()) {
                Ok(worker) => {
                    self.discovery = Some(worker);
                }
                Err(err) => {
                    self.browser_error = Some(err.clone());
                    log_warn_host("mp", format!("DiscoveryWorker start failed: {err}"));
                }
            }
        }
        self.discovery.as_ref()
    }

    /// Gracefully leave any active `fots-relay` room and clear migration state.
    pub(crate) fn leave_active_relay_room(&mut self) {
        self.pending_migration = None;
        if let Some(relay) = self.active_relay.take() {
            if self.local_peer_id != 0 {
                if let Some(worker) = &self.discovery {
                    let _ = worker.send(DiscoveryCommand::LeaveRoom {
                        room_id: relay.room_id,
                        req: LeaveRoomReq {
                            peer_id: self.local_peer_id,
                            relay_token: relay.relay_token_hex,
                        },
                    });
                }
            }
        }
    }

    /// Drain background `DiscoveryWorker` events, drive periodic `/heartbeat` liveness while in a
    /// Relay room, and enforce the migration recovery timeout.
    pub(crate) fn tick_discovery_and_migration(&mut self, clamped_dt: f32, loading_scenes: bool) {
        let mut events = Vec::new();
        if let Some(worker) = &self.discovery {
            while let Some(ev) = worker.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            self.handle_discovery_event(ev);
        }

        // Periodic HTTP heartbeat while inside a Relay room (keeps room alive, reports
        // `loading_scenes` 65s grace, and serves as fallback migration signal).
        let hb_interval = if self.pending_migration.is_some() {
            MIGRATING_HEARTBEAT_INTERVAL_SECS
        } else if self.mode == NetMode::Host {
            HOST_HEARTBEAT_INTERVAL_SECS
        } else {
            CLIENT_HEARTBEAT_INTERVAL_SECS
        };

        let mut send_hb = None;
        if let Some(relay) = self.active_relay.as_mut() {
            if self.local_peer_id != 0 {
                relay.heartbeat_accum_secs += clamped_dt;
                if relay.heartbeat_accum_secs >= hb_interval {
                    relay.heartbeat_accum_secs = 0.0;
                    send_hb = Some((relay.room_id, relay.relay_token_hex.clone()));
                }
            }
        }
        if let Some((room_id, relay_token)) = send_hb {
            let is_playing_for_relay =
                self.in_playable_world && !self.is_client_awaiting_snapshot();
            if let Some(worker) = &self.discovery {
                let _ = worker.send(DiscoveryCommand::SendHeartbeat {
                    room_id,
                    req: HeartbeatReq {
                        peer_id: self.local_peer_id,
                        relay_token,
                        host_epoch: u32::from(self.host_epoch),
                        loading_scenes,
                        is_playing: is_playing_for_relay,
                        scene_handle: self.local_scene_handle,
                        name: self.profile.player_name.clone(),
                        preset: self.profile.preset.clone(),
                    },
                });
            }
        }

        if let Some(mig) = &self.pending_migration {
            if (self.sim_time_secs - mig.started_at_secs) >= MIGRATION_TIMEOUT_SECS {
                let epoch = mig.new_host_epoch;
                self.pending_migration = None;
                self.push_log(
                    LogKind::Error,
                    None,
                    format!("Host migration (Epoch #{epoch}) timed out — disconnecting"),
                );
                self.disconnect_internal("host migration timed out", true);
            }
        }
    }

    fn handle_discovery_event(&mut self, ev: DiscoveryEvent) {
        match ev {
            DiscoveryEvent::HealthChecked { ping_ms, error, .. } => {
                self.browser_ping_ms = ping_ms;
                self.browser_error = error;
            }
            DiscoveryEvent::RoomsUpdated {
                rooms,
                ping_ms,
                error,
            } => {
                self.browser_rooms = rooms;
                if ping_ms.is_some() {
                    self.browser_ping_ms = ping_ms;
                }
                self.browser_error = error;
            }
            DiscoveryEvent::RoomCreated(resp) => {
                self.browser_error = None;
                let relay_addr = match resp.resolve_relay_addr_for(&self.profile.discovery_url) {
                    Ok(addr) => addr,
                    Err(err) => {
                        self.browser_error = Some(err.clone());
                        self.push_log(LogKind::Error, None, err);
                        return;
                    }
                };
                let relay_token = match decode_relay_token_hex(&resp.relay_token) {
                    Ok(tok) => tok,
                    Err(err) => {
                        self.browser_error = Some(err.clone());
                        self.push_log(LogKind::Error, None, err);
                        return;
                    }
                };
                let room_name = if self.pending_relay_room_name.trim().is_empty() {
                    format!("Room #{}", resp.room_id)
                } else {
                    self.pending_relay_room_name.clone()
                };
                let host_epoch = (resp.host_epoch.clamp(1, u32::from(u16::MAX))) as u16;
                match NetRuntime::start_relay_host(RelayHostStartParams {
                    relay_addr,
                    room_id: resp.room_id,
                    local_peer_id: resp.peer_id,
                    host_epoch,
                    relay_token,
                    shared_udp: None,
                    host_uid: self.profile.player_uid.clone(),
                    host_name: self.profile.player_name.clone(),
                    host_preset: self.profile.preset.clone(),
                    scene_handle: self.local_scene_handle,
                    appearance: self.local_appearance.clone(),
                    deferred_welcome: true,
                    promoted_state: None,
                }) {
                    Ok(rt) => {
                        self.set_mode(NetMode::Host);
                        self.session_entered_playable_world = true;
                        self.local_peer_id = resp.peer_id;
                        self.host_peer_id = resp.host_peer_id;
                        self.host_epoch = host_epoch;
                        self.runtime = Some(rt);
                        self.active_relay = Some(ActiveRelaySession {
                            room_id: resp.room_id,
                            room_name: room_name.clone(),
                            relay_addr,
                            relay_token,
                            relay_token_hex: resp.relay_token,
                            heartbeat_accum_secs: 0.0,
                        });
                        self.snapshot_status = format!("Hosting Relay Room '{room_name}'");
                        self.snapshot_progress = None;
                        self.push_log(
                            LogKind::System,
                            None,
                            format!(
                                "Hosting Relay Room '{}' (#{}, epoch {}, relay {})",
                                room_name, resp.room_id, host_epoch, relay_addr
                            ),
                        );
                    }
                    Err(err) => {
                        self.browser_error = Some(err.clone());
                        self.push_log(
                            LogKind::Error,
                            None,
                            format!("Relay Host start failed: {err}"),
                        );
                    }
                }
            }
            DiscoveryEvent::RoomJoined(resp) => {
                self.browser_error = None;
                if self.mode != NetMode::Offline || self.runtime.is_some() {
                    self.disconnect_internal("joining relay room", false);
                }
                let relay_addr = match resp.resolve_relay_addr_for(&self.profile.discovery_url) {
                    Ok(addr) => addr,
                    Err(err) => {
                        self.browser_error = Some(err.clone());
                        self.push_log(LogKind::Error, None, err);
                        return;
                    }
                };
                let relay_token = match decode_relay_token_hex(&resp.relay_token) {
                    Ok(tok) => tok,
                    Err(err) => {
                        self.browser_error = Some(err.clone());
                        self.push_log(LogKind::Error, None, err);
                        return;
                    }
                };
                let room_name = if self.pending_relay_room_name.trim().is_empty() {
                    format!("Room #{}", resp.room_id)
                } else {
                    self.pending_relay_room_name.clone()
                };
                let host_epoch = (resp.host_epoch.clamp(1, u32::from(u16::MAX))) as u16;
                match NetRuntime::start_relay_client(RelayClientStartParams {
                    relay_addr,
                    room_id: resp.room_id,
                    local_peer_id: resp.peer_id,
                    host_peer_id: resp.host_peer_id,
                    host_epoch,
                    relay_token,
                    shared_udp: None,
                    resume_epoch: None,
                    player_uid: self.profile.player_uid.clone(),
                    name: self.profile.player_name.clone(),
                    preset: self.profile.preset.clone(),
                    appearance: self.local_appearance.clone(),
                }) {
                    Ok(rt) => {
                        self.set_mode(NetMode::Client);
                        self.awaiting_host_snapshot_load = true;
                        self.expecting_migration_resume = false;
                        self.session_entered_playable_world = false;
                        self.local_peer_id = resp.peer_id;
                        self.host_peer_id = resp.host_peer_id;
                        self.host_epoch = host_epoch;
                        self.runtime = Some(rt);
                        self.active_relay = Some(ActiveRelaySession {
                            room_id: resp.room_id,
                            room_name: room_name.clone(),
                            relay_addr,
                            relay_token,
                            relay_token_hex: resp.relay_token,
                            heartbeat_accum_secs: 0.0,
                        });
                        self.snapshot_status = format!("Connecting to Relay Room '{room_name}'...");
                        self.snapshot_progress = None;
                        self.push_log(
                            LogKind::System,
                            None,
                            format!(
                                "Joined Relay Room '{}' (#{}, peer #{}, host #{}, epoch {})",
                                room_name,
                                resp.room_id,
                                resp.peer_id,
                                resp.host_peer_id,
                                host_epoch
                            ),
                        );
                    }
                    Err(err) => {
                        self.browser_error = Some(err.clone());
                        self.push_log(
                            LogKind::Error,
                            None,
                            format!("Relay Client start failed: {err}"),
                        );
                    }
                }
            }
            DiscoveryEvent::HeartbeatAck(hb) | DiscoveryEvent::HostReadyAck(hb) => {
                if !hb.ok {
                    return;
                }
                let hb_epoch = (hb.host_epoch.clamp(1, u32::from(u16::MAX))) as u16;
                let epoch_advanced = hb_epoch > self.host_epoch;
                let waiting_now_ready = self
                    .pending_migration
                    .as_ref()
                    .is_some_and(|m| hb.host_ready && hb_epoch >= m.new_host_epoch);
                if epoch_advanced || waiting_now_ready {
                    let departed = self
                        .pending_migration
                        .as_ref()
                        .map(|m| m.departed_host_peer_id)
                        .unwrap_or(self.host_peer_id);
                    self.handle_host_migration_signal(
                        hb.host_peer_id,
                        hb_epoch,
                        departed,
                        hb.host_ready,
                    );
                }
            }
            DiscoveryEvent::RoomLeft { .. } => {}
            DiscoveryEvent::ActionError { action, message } => {
                let err = format!("{action}: {message}");
                self.browser_error = Some(err.clone());
                self.push_log(LogKind::Error, None, err);
            }
        }
    }

    /// Handle losing the current Relay Host (prior to or alongside `CTRL_HOST_MIGRATE`): hold the
    /// loaded world intact and trigger immediate `/heartbeat` polling for election.
    pub(crate) fn handle_relay_host_lost(&mut self, former_host_peer_id: u32, reason: String) {
        if self.active_relay.is_none() {
            return;
        }
        set_outbound_sync_enabled(false);
        self.unbind_departed_peer(former_host_peer_id);
        if self.pending_migration.is_none() {
            self.pending_migration = Some(PendingHostMigration {
                new_host_epoch: self.host_epoch.saturating_add(1),
                departed_host_peer_id: former_host_peer_id,
                started_at_secs: self.sim_time_secs,
            });
        }
        if let Some(relay) = self.active_relay.as_mut() {
            relay.heartbeat_accum_secs = MIGRATING_HEARTBEAT_INTERVAL_SECS;
        }
        self.snapshot_status = "Host disconnected — migrating session...".to_string();
        log_info_host(
            "mp",
            format!("Relay host #{former_host_peer_id} lost ({reason}); awaiting migration"),
        );
        self.push_log(
            LogKind::System,
            None,
            format!("Host #{former_host_peer_id} lost — migrating room without reload..."),
        );
    }

    /// Execute or advance seamless zero-reload Host Migration upon receiving either UDP
    /// `CTRL_HOST_MIGRATE` or HTTP `HeartbeatAck`.
    pub(crate) fn handle_host_migration_signal(
        &mut self,
        new_host_peer_id: u32,
        new_host_epoch: u16,
        departed_host_peer_id: u32,
        host_ready: bool,
    ) {
        let Some(relay) = self.active_relay.clone() else {
            return;
        };
        if new_host_peer_id == 0 || new_host_epoch < self.host_epoch {
            return;
        }
        if new_host_epoch == self.host_epoch && self.pending_migration.is_none() {
            return;
        }

        set_outbound_sync_enabled(false);
        let departed = if departed_host_peer_id != 0 {
            departed_host_peer_id
        } else {
            self.host_peer_id
        };
        if departed != 0 && departed != self.local_peer_id {
            self.unbind_departed_peer(departed);
        }

        // Case 1: Local peer was elected as the new authoritative Room Host!
        if new_host_peer_id == self.local_peer_id {
            if !self.in_playable_world || self.is_client_awaiting_snapshot() {
                const MSG: &str = "Host left while you were not in a playable world — leaving room";
                log_warn_host("mp", MSG);
                self.push_log(LogKind::System, None, MSG);
                self.disconnect_internal("refused host promotion outside playable world", false);
                return;
            }
            let promoted = self
                .shadow_ledger
                .promote_to_host(departed, self.local_peer_id);
            let local_reconcile = promoted.reconcile_packets.clone();

            let shared_udp = self.runtime.as_ref().and_then(NetRuntime::shared_relay_udp);
            if let Some(mut old_rt) = self.runtime.take() {
                old_rt.shutdown();
            }

            match NetRuntime::start_relay_host(RelayHostStartParams {
                relay_addr: relay.relay_addr,
                room_id: relay.room_id,
                local_peer_id: self.local_peer_id,
                host_epoch: new_host_epoch,
                relay_token: relay.relay_token,
                shared_udp,
                host_uid: self.profile.player_uid.clone(),
                host_name: self.profile.player_name.clone(),
                host_preset: self.profile.preset.clone(),
                scene_handle: self.local_scene_handle,
                appearance: self.local_appearance.clone(),
                deferred_welcome: true,
                promoted_state: Some(promoted),
            }) {
                Ok(new_rt) => {
                    self.runtime = Some(new_rt);
                    self.set_mode(NetMode::Host);
                    self.session_entered_playable_world = true;
                    self.host_peer_id = self.local_peer_id;
                    self.host_epoch = new_host_epoch;
                    self.pending_migration = None;
                    self.snapshot_status =
                        format!("Hosting '{}' (Epoch #{new_host_epoch})", relay.room_name);

                    // Apply departed-host cleanup locally too (release leases, drop hand items, clear tethers).
                    self.apply_local_migration_reconcile(&local_reconcile);

                    if let Some(worker) = &self.discovery {
                        let _ = worker.send(DiscoveryCommand::SendHostReady {
                            room_id: relay.room_id,
                            req: HostReadyReq {
                                peer_id: self.local_peer_id,
                                relay_token: relay.relay_token_hex,
                                host_epoch: u32::from(new_host_epoch),
                            },
                        });
                    }
                    let msg = format!("You are now the room host (Epoch #{new_host_epoch})");
                    log_info_host("mp", &msg);
                    self.push_log(LogKind::System, None, msg.clone());
                    crate::plugin::push_chat_line_to_host(Some("System"), &msg);
                }
                Err(err) => {
                    self.push_log(
                        LogKind::Error,
                        None,
                        format!("Host migration promotion failed: {err}"),
                    );
                }
            }
            return;
        }

        // Case 2: Another surviving peer was elected Host and is ALREADY ready -> reconnect in place
        // ONLY if we are actively in the playable world (otherwise perform a fresh join with snapshot, #408).
        if host_ready {
            let can_resume_in_world = self.in_playable_world && !self.is_client_awaiting_snapshot();
            let shared_udp = self.runtime.as_ref().and_then(NetRuntime::shared_relay_udp);
            if let Some(mut old_rt) = self.runtime.take() {
                old_rt.shutdown();
            }
            match NetRuntime::start_relay_client(RelayClientStartParams {
                relay_addr: relay.relay_addr,
                room_id: relay.room_id,
                local_peer_id: self.local_peer_id,
                host_peer_id: new_host_peer_id,
                host_epoch: new_host_epoch,
                relay_token: relay.relay_token,
                shared_udp,
                resume_epoch: can_resume_in_world.then_some(new_host_epoch),
                player_uid: self.profile.player_uid.clone(),
                name: self.profile.player_name.clone(),
                preset: self.profile.preset.clone(),
                appearance: self.local_appearance.clone(),
            }) {
                Ok(new_rt) => {
                    self.runtime = Some(new_rt);
                    self.set_mode(NetMode::Client);
                    self.host_peer_id = new_host_peer_id;
                    self.host_epoch = new_host_epoch;
                    self.pending_migration = None;
                    self.expecting_migration_resume = can_resume_in_world;
                    self.awaiting_host_snapshot_load = !can_resume_in_world;
                    let host_name = self
                        .peers
                        .get(&new_host_peer_id)
                        .map(|p| p.info.name.clone())
                        .unwrap_or_else(|| format!("Peer #{new_host_peer_id}"));
                    self.snapshot_status = format!("Connected (Host: {host_name})");
                    let msg = format!("Host migrated to {host_name} (Epoch #{new_host_epoch})");
                    log_info_host("mp", &msg);
                    self.push_log(LogKind::System, None, msg.clone());
                    crate::plugin::push_chat_line_to_host(Some("System"), &msg);
                }
                Err(err) => {
                    self.push_log(
                        LogKind::Error,
                        None,
                        format!("Host migration reconnect failed: {err}"),
                    );
                }
            }
            return;
        }

        // Case 3: Elected Host is still binding RenetServer -> hold world & poll fast until host_ready!
        let started_at_secs = self
            .pending_migration
            .as_ref()
            .map(|m| m.started_at_secs)
            .unwrap_or(self.sim_time_secs);
        self.pending_migration = Some(PendingHostMigration {
            new_host_epoch,
            departed_host_peer_id: departed,
            started_at_secs,
        });
        if let Some(active) = self.active_relay.as_mut() {
            active.heartbeat_accum_secs = MIGRATING_HEARTBEAT_INTERVAL_SECS;
        }
        let host_name = self
            .peers
            .get(&new_host_peer_id)
            .map(|p| p.info.name.clone())
            .unwrap_or_else(|| format!("Peer #{new_host_peer_id}"));
        self.snapshot_status =
            format!("Migrating host to {host_name} (Epoch #{new_host_epoch})...");
    }

    fn unbind_departed_peer(&mut self, peer_id: u32) {
        if peer_id == 0 || peer_id == self.local_peer_id {
            return;
        }
        self.cleanup_carry_for_departed_peer(peer_id);
        set_peer_bound_arms(peer_id, false);
        self.peers.remove(&peer_id);
        self.last_remote_vitals.remove(&peer_id);
        self.last_remote_splats.remove(&peer_id);
        self.scene_bridge.unbind_remote_proxy(peer_id);
        self.scene_bridge
            .pending_entities_mut()
            .discard_peer(peer_id);
        let _ = self.ownership.release_all_for_peer(peer_id);
    }

    fn apply_local_migration_reconcile(&mut self, packets: &[Packet]) {
        for pkt in packets {
            match pkt {
                Packet::OwnershipRelease {
                    object_guid,
                    former_owner_peer_id,
                } => {
                    self.ownership
                        .apply_release(object_guid, *former_owner_peer_id);
                }
                Packet::ItemOwnerSync(data) => {
                    self.handle_net_phase2_event(crate::transport::NetToGame::ApplyItemOwnerSync(
                        data.clone(),
                    ));
                }
                Packet::TetherSync(data) => {
                    self.handle_net_phase2_event(crate::transport::NetToGame::ApplyTetherSync(
                        data.clone(),
                    ));
                }
                Packet::CarryState {
                    carrier_peer_id,
                    carried_peer_id,
                    style,
                } => {
                    self.apply_carry_state_change(*carrier_peer_id, *carried_peer_id, *style);
                }
                _ => {}
            }
        }
    }
}
