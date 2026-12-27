//! UI/host command execution (`MpCommand`) for [`MultiplayerController`].

use crate::avatar::{
    apply_character_preset_and_appearance, is_unity_object_alive, read_local_character_vitals,
    read_world_ready_flags,
};
use crate::chat_rp::{
    AutoRpInteraction, OutgoingRpChat, SpeechState, format_outgoing_rp_chat,
    is_preformatted_rp_line,
};
use crate::controller::{
    MultiplayerController, SUPPRESS_CLIENT_AI, compute_manual_teleport_target,
};
use crate::discovery::{CreateRoomReq, DiscoveryCommand, JoinRoomReq, PeerIdentity};
use crate::game_sync::hooks_anim::play_local_carry_putdown_anim;
use crate::game_sync::{
    DEFAULT_GRAVITY_CHANGE_SPEED, apply_character_appearance, parse_gravity_preset,
    read_local_character, read_local_speech_clarity, teleport_local_player,
};
use crate::plugin::log_info_host;
use crate::profile::{default_profile_path, load_world_peers, save_profile};
use crate::protocol::{HOST_PEER_ID, PROTOCOL_VERSION, PeerActionKind};
use crate::transport::{GameToNet, NetRuntime};
use crate::ui_state::{LogKind, MpCommand, NetMode};
use fots_modloader_il2cpp::Il2CppApi;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;

impl MultiplayerController {
    /// Apply `self.profile.preset` + `self.local_appearance` (face, morphs, 18-material skin,
    /// hidden hair/brows/lashes, and tint/roughness) directly onto `localChar` when in-world.
    pub(crate) fn apply_local_preset_now(&mut self, il2cpp_ready: bool) -> bool {
        if !il2cpp_ready {
            return false;
        }
        if unsafe { read_world_ready_flags() } != Some((true, false)) {
            return false;
        }
        let Some(local_char) = (unsafe { read_local_character() }) else {
            return false;
        };
        if !unsafe { is_unity_object_alive(local_char) } {
            return false;
        }
        let preset = self.profile.preset.trim().to_string();
        if preset.is_empty() {
            return false;
        }
        match unsafe {
            apply_character_preset_and_appearance(local_char, &preset, &self.local_appearance)
        } {
            Ok(applied) => {
                self.local_preset_applied_in_world = true;
                self.push_log(
                    LogKind::System,
                    None,
                    format!("Applied local character preset '{applied}'"),
                );
                true
            }
            Err(err) => {
                self.push_log(
                    LogKind::Error,
                    None,
                    format!("Failed to apply local character preset '{preset}': {err}"),
                );
                false
            }
        }
    }

    /// Execute a single UI/host command on the Unity main thread.
    pub fn handle_command(&mut self, cmd: MpCommand) {
        match cmd {
            MpCommand::StartHost { port, name } => {
                if !self.is_hosting_allowed() {
                    const MSG: &str = "Load a save / enter a level first to host a room.";
                    self.snapshot_status = MSG.to_string();
                    self.push_log(LogKind::System, None, MSG);
                    return;
                }
                self.disconnect_internal("switching to host", false);
                self.pending_return_to_main_menu = false;
                let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);
                self.profile.player_name = name;
                self.profile.sanitize();
                if let Some(path) = &self.profile_path {
                    let _ = save_profile(path, &self.profile);
                }
                if let Some(peers_path) = &self.world_peers_path {
                    self.world_peers = load_world_peers(peers_path);
                }
                match NetRuntime::start_host_with_profile(
                    bind_addr,
                    self.profile.player_uid.clone(),
                    self.profile.player_name.clone(),
                    self.profile.preset.clone(),
                    self.local_scene_handle,
                    self.local_appearance.clone(),
                    true,
                ) {
                    Ok(rt) => {
                        let bound = rt.bound_addr();
                        self.set_mode(NetMode::Host);
                        self.session_entered_playable_world = true;
                        self.local_peer_id = HOST_PEER_ID;
                        self.host_peer_id = HOST_PEER_ID;
                        self.host_epoch = 1;
                        self.runtime = Some(rt);
                        self.snapshot_status = format!("Hosting Direct ({bound})");
                        self.snapshot_progress = None;
                        self.push_log(
                            LogKind::System,
                            None,
                            format!("Hosting renet2 listen-server on {bound} (60s timeout)"),
                        );
                    }
                    Err(e) => {
                        self.push_log(LogKind::Error, None, format!("StartHost failed: {e}"));
                    }
                }
            }
            MpCommand::Connect { addr, name } => {
                self.disconnect_internal("reconnecting", false);
                self.pending_return_to_main_menu = false;
                self.profile.player_name = name;
                self.profile.last_direct_addr = addr.to_string();
                self.profile.sanitize();
                if let Some(path) = &self.profile_path {
                    let _ = save_profile(path, &self.profile);
                }
                match NetRuntime::start_client_with_profile(
                    addr,
                    self.profile.player_uid.clone(),
                    self.profile.player_name.clone(),
                    self.profile.preset.clone(),
                    self.local_appearance.clone(),
                ) {
                    Ok(rt) => {
                        self.set_mode(NetMode::Client);
                        self.awaiting_host_snapshot_load = true;
                        self.expecting_migration_resume = false;
                        self.session_entered_playable_world = false;
                        self.local_peer_id = 0;
                        self.host_peer_id = HOST_PEER_ID;
                        self.host_epoch = 1;
                        self.runtime = Some(rt);
                        self.snapshot_status = "Connecting to Host...".to_string();
                        self.snapshot_progress = None;
                        self.push_log(LogKind::System, None, format!("Connecting to {addr}..."));
                    }
                    Err(e) => {
                        self.push_log(LogKind::Error, None, format!("Connect failed: {e}"));
                    }
                }
            }
            MpCommand::HostRelayRoom {
                room_name,
                password,
                max_players,
                player_name,
            } => {
                if !self.is_hosting_allowed() {
                    const MSG: &str = "Load a save / enter a level first to host a room.";
                    self.snapshot_status = MSG.to_string();
                    self.push_log(LogKind::System, None, MSG);
                    return;
                }
                self.disconnect_internal("creating relay room", false);
                self.pending_return_to_main_menu = false;
                self.profile.player_name = player_name;
                self.profile.room_name = room_name;
                self.profile.max_players = max_players.clamp(2, 8);
                self.profile.sanitize();
                if let Some(path) = &self.profile_path {
                    let _ = save_profile(path, &self.profile);
                }
                if let Some(peers_path) = &self.world_peers_path {
                    self.world_peers = load_world_peers(peers_path);
                }
                self.pending_relay_room_name = self.profile.room_name.clone();
                self.snapshot_status = format!("Creating room '{}'...", self.profile.room_name);
                self.browser_error = None;
                let req = CreateRoomReq {
                    name: self.profile.room_name.clone(),
                    password: password.filter(|p| !p.trim().is_empty()),
                    max_players: self.profile.max_players,
                    protocol_version: PROTOCOL_VERSION,
                    host: PeerIdentity {
                        name: self.profile.player_name.clone(),
                        preset: self.profile.preset.clone(),
                        player_uid: self.profile.player_uid.clone(),
                    },
                };
                if let Some(worker) = self.ensure_discovery_worker() {
                    let _ = worker.send(DiscoveryCommand::CreateRoom(req));
                }
            }
            MpCommand::JoinRelayRoom {
                room_id,
                password,
                player_name,
            } => {
                self.disconnect_internal("joining relay room", false);
                self.pending_return_to_main_menu = false;
                self.profile.player_name = player_name;
                self.profile.sanitize();
                if let Some(path) = &self.profile_path {
                    let _ = save_profile(path, &self.profile);
                }
                self.pending_relay_room_name = self
                    .browser_rooms
                    .iter()
                    .find(|r| r.room_id == room_id)
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|| format!("Room #{room_id}"));
                self.snapshot_status = format!("Joining '{}'...", self.pending_relay_room_name);
                self.browser_error = None;
                let req = JoinRoomReq {
                    password: password.filter(|p| !p.trim().is_empty()),
                    protocol_version: PROTOCOL_VERSION,
                    peer: PeerIdentity {
                        name: self.profile.player_name.clone(),
                        preset: self.profile.preset.clone(),
                        player_uid: self.profile.player_uid.clone(),
                    },
                };
                if let Some(worker) = self.ensure_discovery_worker() {
                    let _ = worker.send(DiscoveryCommand::JoinRoom { room_id, req });
                }
            }
            MpCommand::SetDiscoveryUrl(url) => {
                self.profile.discovery_url = url;
                self.profile.sanitize();
                let clean = self.profile.discovery_url.clone();
                if let Some(path) = &self.profile_path {
                    let _ = save_profile(path, &self.profile);
                }
                self.browser_error = None;
                self.browser_ping_ms = None;
                if let Some(worker) = self.ensure_discovery_worker() {
                    let _ = worker.send(DiscoveryCommand::SetDiscoveryUrl(clean.clone()));
                    let _ = worker.send(DiscoveryCommand::RefreshNow);
                }
                self.push_log(
                    LogKind::System,
                    None,
                    format!("Discovery URL updated: {clean}"),
                );
            }
            MpCommand::RefreshServerBrowser => {
                self.browser_error = None;
                if let Some(worker) = self.ensure_discovery_worker() {
                    let _ = worker.send(DiscoveryCommand::RefreshNow);
                }
            }
            MpCommand::Disconnect => {
                self.disconnect_internal("user requested disconnect", true);
            }
            MpCommand::SaveProfile {
                player_name,
                preset,
            } => {
                self.profile.player_name = player_name;
                let preset_allowed = !self.in_playable_world;
                if preset_allowed {
                    self.profile.preset = preset;
                    self.profile.preset_explicit = true;
                }
                self.profile.sanitize();
                self.local_appearance.template_name = self.profile.preset.clone();
                if self.profile_path.is_none()
                    && let Ok(path) = default_profile_path()
                {
                    self.profile_path = Some(path);
                }
                if let Some(path) = &self.profile_path {
                    match save_profile(path, &self.profile) {
                        Ok(()) => {
                            self.push_log(
                                LogKind::System,
                                None,
                                format!(
                                    "Saved profile: {} (preset: {})",
                                    self.profile.player_name, self.profile.preset
                                ),
                            );
                        }
                        Err(err) => {
                            self.push_log(
                                LogKind::Error,
                                None,
                                format!("Failed to save profile: {err}"),
                            );
                        }
                    }
                }
                log_info_host(
                    "mp",
                    format!(
                        "SaveProfile saved name='{}' preset='{}' (preset_allowed={preset_allowed})",
                        self.profile.player_name, self.profile.preset
                    ),
                );
                if let Some(rt) = &self.runtime {
                    if preset_allowed {
                        let _ = rt.send(GameToNet::UpdateAppearance(self.local_appearance.clone()));
                    }
                    let _ = rt.send(GameToNet::UpdateName(self.profile.player_name.clone()));
                }
                if self.mode != NetMode::Offline {
                    self.sync_local_nickname_override(Il2CppApi::get().is_some());
                }
            }
            MpCommand::SendChat(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return;
                }
                if let Some(rest) = trimmed
                    .strip_prefix("/gravity")
                    .or_else(|| trimmed.strip_prefix("/grav"))
                    .filter(|r| r.is_empty() || r.starts_with(char::is_whitespace))
                {
                    if self.mode != NetMode::Host {
                        let msg = "Only the Host can change ship gravity.";
                        self.push_log(LogKind::System, None, msg);
                        crate::plugin::push_chat_line_to_host(Some("System"), msg);
                        return;
                    }
                    if let Some((label, grav)) = parse_gravity_preset(rest) {
                        self.apply_and_broadcast_host_gravity(
                            label,
                            grav,
                            DEFAULT_GRAVITY_CHANGE_SPEED,
                        );
                    } else {
                        let msg = "Usage: /gravity off | ship | earth";
                        self.push_log(LogKind::System, None, msg);
                        crate::plugin::push_chat_line_to_host(Some("System"), msg);
                    }
                    return;
                }
                let speech_state = if Il2CppApi::get().is_some() {
                    let vitals = unsafe {
                        read_local_character()
                            .and_then(|ch| read_local_character_vitals(ch, self.local_peer_id, 0))
                    }
                    .or(self.last_sent_vitals);
                    let clarity = unsafe { read_local_speech_clarity() };
                    SpeechState::from_vitals(vitals, clarity)
                } else {
                    SpeechState::from_vitals(self.last_sent_vitals, None)
                };
                self.chat_rp_seq = self.chat_rp_seq.wrapping_add(1);
                let seed = self.now_ms() ^ self.chat_rp_seq.wrapping_mul(0x9e37_79b9_7f4a_7c15);
                let speaker = self.profile.player_name.clone();
                match format_outgoing_rp_chat(&speaker, trimmed, &speech_state, seed) {
                    OutgoingRpChat::Ignore => {}
                    OutgoingRpChat::LocalSystem(msg) => {
                        self.push_log(LogKind::System, None, msg.clone());
                        crate::plugin::push_chat_line_to_host(Some("System"), &msg);
                    }
                    OutgoingRpChat::Broadcast {
                        formatted,
                        local_hint,
                    } => {
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::SendChat(formatted));
                        } else {
                            let sender = (!is_preformatted_rp_line(&formatted)).then_some(speaker);
                            self.push_log(LogKind::Chat, sender, formatted);
                        }
                        if let Some(hint) = local_hint {
                            self.push_log(LogKind::System, None, hint.clone());
                            crate::plugin::push_chat_line_to_host(Some("System"), &hint);
                        }
                    }
                }
            }
            MpCommand::TeleportToPeer(target_peer_id) => {
                if let Some(peer) = self.peers.get(&target_peer_id) {
                    let target_pos = compute_manual_teleport_target(peer.last_pos);
                    let target_rot = peer.last_rot;
                    let peer_name = peer.info.name.clone();
                    if Il2CppApi::get().is_some() {
                        match unsafe { teleport_local_player(target_pos, target_rot) } {
                            Ok(()) => {
                                self.prev_local_pos = Some(target_pos);
                                self.prev_local_rot = target_rot;
                                self.push_log(
                                    LogKind::Teleport,
                                    None,
                                    format!(
                                        "Teleported to {peer_name} (#{target_peer_id}) at ({:.2}, {:.2}, {:.2})",
                                        target_pos.x, target_pos.y, target_pos.z
                                    ),
                                );
                            }
                            Err(e) => {
                                self.push_log(
                                    LogKind::Error,
                                    None,
                                    format!("Teleport failed: {e}"),
                                );
                            }
                        }
                    } else {
                        self.prev_local_pos = Some(target_pos);
                        self.prev_local_rot = target_rot;
                        self.push_log(
                            LogKind::Teleport,
                            None,
                            format!(
                                "Teleport to {peer_name} (#{target_peer_id}) at ({:.2}, {:.2}, {:.2})",
                                target_pos.x, target_pos.y, target_pos.z
                            ),
                        );
                    }
                }
            }
            MpCommand::UpdateAppearance(appearance) => {
                let prev_preset = self.profile.preset.clone();
                if !appearance.template_name.trim().is_empty() {
                    self.profile.preset = appearance.template_name.trim().to_string();
                    self.profile.preset_explicit = true;
                }
                let preset_changed = !self.profile.preset.eq_ignore_ascii_case(prev_preset.trim());
                self.local_appearance = appearance.clone();
                if Il2CppApi::get().is_some() {
                    if preset_changed {
                        self.apply_local_preset_now(true);
                    } else if let Some(ch) = unsafe { read_local_character() } {
                        let _ = unsafe { apply_character_appearance(ch, &appearance) };
                    }
                }
                if let Some(rt) = &self.runtime {
                    let _ = rt.send(GameToNet::UpdateAppearance(appearance));
                }
                self.push_log(LogKind::System, None, "Updated local character appearance");
            }
            MpCommand::RequestOwnership {
                object_guid,
                kind,
                lock,
            } => {
                if let Some(rt) = &self.runtime {
                    let _ = rt.send(GameToNet::RequestOwnership {
                        object_guid,
                        kind,
                        lock,
                    });
                }
            }
            MpCommand::ReleaseOwnership { object_guid } => {
                if let Some(rt) = &self.runtime {
                    let _ = rt.send(GameToNet::ReleaseOwnership { object_guid });
                }
            }
            MpCommand::TriggerOneShotEffect { kind, pos, param } => {
                if let Some(rt) = &self.runtime {
                    let _ = rt.send(GameToNet::TriggerOneShotEffect { kind, pos, param });
                }
            }
            MpCommand::SetSuppressClientAi(enabled) => {
                self.suppress_client_ai = enabled;
                SUPPRESS_CLIENT_AI.store(enabled, Ordering::Release);
            }
            MpCommand::PutDownCarriedPeer => {
                if let Some((_, style)) = self.carry_table.carrying(self.local_peer_id) {
                    if self.in_playable_world
                        && Il2CppApi::get().is_some()
                        && let Some(lc) = unsafe { read_local_character() }
                    {
                        unsafe { play_local_carry_putdown_anim(lc, style) };
                    }
                    let _ = self.request_local_carry_stop("UI button");
                }
            }
            MpCommand::SetGravity {
                label,
                gravity,
                change_speed,
            } => {
                self.apply_and_broadcast_host_gravity(&label, gravity, change_speed);
            }
            MpCommand::PairRemotePeer(target) => {
                if target.is_some() && self.local_arms_bound {
                    self.push_log(
                        LogKind::System,
                        None,
                        "Hands are bound — cannot pair Remote Control.",
                    );
                    return;
                }
                self.paired_remote_peer_id = target.filter(|&pid| {
                    crate::controller::device_table::is_valid_remote_device_target(
                        pid,
                        self.local_peer_id,
                        self.peers.contains_key(&pid),
                    )
                });
                if let Some(pid) = self.paired_remote_peer_id {
                    let name = self.peer_display_name(pid);
                    self.push_log(
                        LogKind::System,
                        None,
                        format!("Remote paired to {name} (#{pid})"),
                    );
                } else {
                    self.push_log(LogKind::System, None, "Remote unpaired");
                }
            }
            MpCommand::SendDeviceControl {
                target_peer_id,
                command,
            } => {
                self.send_local_device_control(target_peer_id, command);
            }
            MpCommand::LeashAction {
                target_peer_id,
                action,
            } => {
                self.send_local_leash_action(target_peer_id, action);
            }
            MpCommand::ResetAvatarPhysics => {
                if Il2CppApi::get().is_some() {
                    let local_count = unsafe {
                        read_local_character()
                            .map(|lc| crate::avatar::reset_local_cloth_physics(lc))
                            .unwrap_or(0)
                    };
                    let remote_count =
                        unsafe { self.scene_bridge.avatars().reset_all_clone_physics() };
                    self.push_log(
                        LogKind::System,
                        None,
                        format!(
                            "Reset cloth/hair physics on {local_count} local + {remote_count} remote component(s)"
                        ),
                    );
                } else {
                    self.push_log(LogKind::System, None, "Reset avatar physics requested");
                }
            }
        }
    }

    /// Host-authoritative gravity preset application + immediate `Ch1` `GravitySync` broadcast (`#431` §1).
    pub(crate) fn apply_and_broadcast_host_gravity(
        &mut self,
        label: &str,
        gravity: crate::protocol::NetVec3,
        change_speed: f32,
    ) -> bool {
        if self.mode != NetMode::Host {
            self.push_log(
                LogKind::System,
                None,
                "Only the Host can change ship gravity.",
            );
            return false;
        }
        if !self.in_playable_world {
            self.push_log(
                LogKind::System,
                None,
                "Enter the playable world before changing ship gravity.",
            );
            return false;
        }
        if Il2CppApi::get().is_some() {
            let _ = unsafe { crate::game_sync::apply_gravity_request(gravity, Some(change_speed)) };
        }
        let state = crate::game_sync::GravityState {
            gravity,
            target_gravity: gravity,
            change_speed,
        };
        self.last_broadcast_gravity = Some(state);
        self.latest_host_gravity = Some(state);
        if let Some(rt) = &self.runtime {
            let _ = rt.send(GameToNet::BroadcastGravity {
                gravity,
                target_gravity: gravity,
                change_speed,
            });
        }
        let msg = format!("Gravity set to {label} ({:.2} m/s²)", gravity.y);
        self.push_log(LogKind::System, None, msg.clone());
        crate::plugin::push_chat_line_to_host(Some("System"), &msg);
        true
    }

    /// Dispatch a local user-initiated Wave 2 Remote (Vibe/Shock) or Bio-Injector command
    /// (strictly remote peers only — self-targeting is rejected, `#575`).
    pub(crate) fn send_local_device_control(
        &mut self,
        target_peer_id: u32,
        command: crate::protocol::DeviceControlKind,
    ) {
        use crate::protocol::DeviceControlKind;
        if self.local_arms_bound {
            self.push_log(
                LogKind::System,
                None,
                "Hands are bound — cannot use Remote Control.",
            );
            return;
        }
        if self.mode == NetMode::Offline
            || !crate::controller::device_table::is_valid_remote_device_target(
                target_peer_id,
                self.local_peer_id,
                self.peers.contains_key(&target_peer_id),
            )
        {
            return;
        }
        let target_name = self.peer_display_name(target_peer_id);
        match &command {
            DeviceControlKind::Vibe(_) | DeviceControlKind::Shock(_) => {
                self.emit_auto_rp_interaction(AutoRpInteraction::PressRemote);
            }
            DeviceControlKind::Inject(mode) => {
                self.emit_auto_rp_interaction(AutoRpInteraction::InjectPeer {
                    mode: *mode,
                    target: &target_name,
                });
            }
        }

        self.device_table.record_command(target_peer_id, &command);
        let is_audible_device = matches!(
            command,
            DeviceControlKind::Vibe(_) | DeviceControlKind::Shock(_)
        );
        if self.mode == NetMode::Host && is_audible_device && Il2CppApi::get().is_some() {
            let _ = unsafe {
                self.scene_bridge
                    .avatars()
                    .apply_remote_device_command(target_peer_id, &command)
            };
        }
        if let Some(rt) = &self.runtime {
            let _ = rt.send(GameToNet::SendPeerDeviceControl {
                target_peer_id,
                command,
            });
        }
    }

    /// Execute an incoming Vibe / Shock / Bio-Injector command on our real `localChar`.
    pub(crate) fn apply_local_device_command(
        &mut self,
        actor_peer_id: u32,
        command: &crate::protocol::DeviceControlKind,
    ) {
        use crate::protocol::{DeviceControlKind, ShockCommand, VibeCommand};
        if actor_peer_id == self.local_peer_id
            && !crate::controller::device_table::is_device_off_command(command)
        {
            return;
        }
        let actor_name = if actor_peer_id == self.local_peer_id {
            self.profile.player_name.clone()
        } else {
            self.peer_display_name(actor_peer_id)
        };
        let il2cpp_ready = Il2CppApi::get().is_some();
        self.device_table
            .record_command(self.local_peer_id, command);
        match *command {
            DeviceControlKind::Vibe(vibe_cmd) => {
                if il2cpp_ready && let Some(lc) = unsafe { read_local_character() } {
                    let applied = unsafe { crate::avatar::apply_local_vibe_command(lc, vibe_cmd) };
                    if !applied && !matches!(vibe_cmd, VibeCommand::Pattern(i) if i < 0) {
                        self.device_table.clear_vibe(self.local_peer_id);
                    }
                }
                if actor_peer_id != self.local_peer_id {
                    self.push_log(
                        LogKind::System,
                        None,
                        format!("{actor_name} triggered remote vibe ({vibe_cmd:?})"),
                    );
                }
            }
            DeviceControlKind::Shock(shock_cmd) => {
                if il2cpp_ready && let Some(lc) = unsafe { read_local_character() } {
                    let applied =
                        unsafe { crate::avatar::apply_local_shock_command(lc, shock_cmd) };
                    if !applied && !matches!(shock_cmd, ShockCommand::Stop) {
                        self.device_table.clear_zap(self.local_peer_id);
                    }
                }
                if actor_peer_id != self.local_peer_id {
                    self.push_log(
                        LogKind::System,
                        None,
                        format!("{actor_name} triggered remote shock ({shock_cmd:?})"),
                    );
                }
            }
            DeviceControlKind::Inject(mode) => {
                if il2cpp_ready && let Some(lc) = unsafe { read_local_character() } {
                    unsafe { crate::avatar::apply_local_injector_effect(lc, mode) };
                }
                self.push_log(
                    LogKind::System,
                    None,
                    format!("{actor_name} injected you with a {}", mode.label()),
                );
            }
        }
    }

    /// Request the Host to stop carrying whoever the local player is currently carrying (`#297`).
    pub(crate) fn request_local_carry_stop(&mut self, reason: &str) -> bool {
        let Some((carried_peer_id, _style)) = self.carry_table.carrying(self.local_peer_id) else {
            return false;
        };
        let target_name = self.peer_display_name(carried_peer_id);
        if let Some(rt) = &self.runtime {
            let _ = rt.send(GameToNet::SendPeerAction {
                target_peer_id: carried_peer_id,
                action: PeerActionKind::CarryStop,
            });
            self.push_log(
                LogKind::System,
                None,
                format!("Putting down {target_name} ({reason})"),
            );
        } else {
            self.apply_carry_state_change(self.local_peer_id, carried_peer_id, None);
        }
        self.emit_auto_rp_interaction(AutoRpInteraction::PutDown {
            target: &target_name,
        });
        true
    }
}
