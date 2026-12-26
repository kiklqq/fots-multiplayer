//! Main-thread network event handler (`NetToGame`) for [`MultiplayerController`].

use crate::avatar::{apply_peer_help_up, apply_peer_push};
use crate::chat_rp::{
    extract_rp_floating_bubble, filter_incoming_rp_chat, is_preformatted_rp_line,
    resolve_overhead_bubble_speaker, IncomingChatFilter, IC_SPEECH_BUBBLE_DURATION_SECS,
};
use crate::controller::{MultiplayerController, PendingHostWornSnapshot, RemotePeerState};
use crate::game_sync::hooks_anim::set_peer_bound_arms;
use crate::game_sync::{
    apply_gravity_request, drain_local_events, read_local_character, set_outbound_sync_enabled,
    GravityState,
};
use crate::interpolation::{InterpolationBuffer, TransformSnapshot};
use crate::ownership::OwnershipEntry;
use crate::plugin::{log_info_host, log_warn_host};
use crate::profile::{choose_join_preset, default_join_session_sav_path, save_profile};
use crate::protocol::{
    character_status, dequantize_signed_i8, dequantize_unit_u8,
    extract_and_sanitize_client_snapshot, NetQuat, NetVec3, PeerActionKind,
};
use crate::transport::NetToGame;
use crate::ui_state::{LogKind, NetMode};
use fots_modloader_il2cpp::Il2CppApi;
use std::fs;

impl MultiplayerController {
    pub(crate) fn handle_net_event(&mut self, ev: NetToGame) {
        match ev {
            NetToGame::Started {
                mode,
                local_peer_id,
                bound_addr,
            } => {
                self.set_mode(mode);
                if local_peer_id != 0 {
                    self.local_peer_id = local_peer_id;
                }
                log_info_host(
                    "mp",
                    format!("renet2 transport started ({mode:?}) on {bound_addr}"),
                );
            }
            NetToGame::PeerHandshakePending { info } => {
                let uid_short: String = info.player_uid.chars().take(8).collect();
                self.push_log(
                    LogKind::System,
                    None,
                    format!(
                        "Incoming join: {} (uid={uid_short}..., preset={})",
                        info.name, info.preset
                    ),
                );
                self.pending_host_handshakes.push_back(info);
            }
            NetToGame::SnapshotProgress {
                sending,
                completed_chunks,
                total_chunks,
            } => {
                if sending {
                    if completed_chunks >= total_chunks {
                        self.snapshot_status = "Snapshot sent".to_string();
                        self.snapshot_progress = None;
                    } else {
                        self.snapshot_status =
                            format!("Sending snapshot ({completed_chunks}/{total_chunks})...");
                        self.snapshot_progress = Some((completed_chunks, total_chunks));
                    }
                } else {
                    self.snapshot_status =
                        format!("Receiving snapshot ({completed_chunks}/{total_chunks})...");
                    self.snapshot_progress = Some((completed_chunks, total_chunks));
                }
            }
            NetToGame::WorldSnapshotReceived {
                transfer_id,
                raw_save_bytes,
            } => match default_join_session_sav_path() {
                Ok(join_path) => {
                    let (sanitized_bytes, host_items_cnt, host_tethers_cnt) =
                        match core::str::from_utf8(&raw_save_bytes) {
                            Ok(text) => {
                                let extracted = extract_and_sanitize_client_snapshot(text, None);
                                let items_cnt = extracted.host_worn_items.len();
                                let tethers_cnt = extracted.host_tethers.len();
                                self.pending_host_worn_snapshot =
                                    if items_cnt > 0 || tethers_cnt > 0 {
                                        Some(PendingHostWornSnapshot {
                                            items: extracted.host_worn_items,
                                            tethers: extracted.host_tethers,
                                        })
                                    } else {
                                        None
                                    };
                                (extracted.sanitized_sav.into_bytes(), items_cnt, tethers_cnt)
                            }
                            Err(_) => {
                                self.pending_host_worn_snapshot = None;
                                (raw_save_bytes.clone(), 0, 0)
                            }
                        };
                    match fs::write(&join_path, &sanitized_bytes) {
                        Ok(()) => {
                            self.pending_world_load_path = Some(join_path.clone());
                            self.snapshot_status = "Loading Host world...".to_string();
                            self.snapshot_progress = None;
                            self.push_log(
                                LogKind::System,
                                None,
                                format!(
                                    "Received World Snapshot #{transfer_id} ({:.1} KiB -> {:.1} KiB sanitized; preserved {host_items_cnt} Host worn item(s), {host_tethers_cnt} tether(s)) -> {}",
                                    raw_save_bytes.len() as f64 / 1024.0,
                                    sanitized_bytes.len() as f64 / 1024.0,
                                    join_path.display()
                                ),
                            );
                        }
                        Err(e) => {
                            self.push_log(
                                LogKind::Error,
                                None,
                                format!("Failed to write join_session.sav: {e}"),
                            );
                        }
                    }
                }
                Err(e) => {
                    self.push_log(
                        LogKind::Error,
                        None,
                        format!("Mod data dir unavailable for join_session.sav: {e}"),
                    );
                }
            },
            NetToGame::Connected {
                local_peer_id,
                host_peer_id,
                host_epoch,
                scene_handle,
                peers,
                spawn_pos: _,
                spawn_rot: _,
                expects_world_snapshot,
            } => {
                let is_migration_resume =
                    self.expecting_migration_resume && !expects_world_snapshot && host_epoch > 1;
                self.expecting_migration_resume = false;
                self.local_peer_id = local_peer_id;
                self.host_peer_id = host_peer_id;
                self.host_epoch = host_epoch;
                self.pending_migration = None;
                self.awaiting_host_snapshot_load = expects_world_snapshot;
                self.shadow_ledger.record_welcome(scene_handle, &peers);
                self.snapshot_status = if expects_world_snapshot {
                    "Receiving Host world snapshot...".to_string()
                } else if is_migration_resume {
                    format!("Resumed session (Host #{host_peer_id}, Epoch #{host_epoch})")
                } else if !self.in_playable_world {
                    "Connected (waiting for Host world)".to_string()
                } else {
                    "Connected".to_string()
                };

                let mut taken_presets: Vec<String> = Vec::new();
                if is_migration_resume {
                    // Preserve surviving peers & cloned avatars across zero-reload Host Migration!
                    let keep_ids: std::collections::HashSet<u32> = peers
                        .iter()
                        .filter(|p| p.peer_id != local_peer_id)
                        .map(|p| p.peer_id)
                        .collect();
                    let stale_ids: Vec<u32> = self
                        .peers
                        .keys()
                        .copied()
                        .filter(|id| !keep_ids.contains(id))
                        .collect();
                    for stale in stale_ids {
                        self.peers.remove(&stale);
                        self.scene_bridge.unbind_remote_proxy(stale);
                        self.scene_bridge.pending_entities_mut().discard_peer(stale);
                    }
                    for info in peers {
                        if info.peer_id == local_peer_id {
                            continue;
                        }
                        if let Some(existing) = self.peers.get_mut(&info.peer_id) {
                            existing.info = info;
                        } else {
                            self.peers.insert(
                                info.peer_id,
                                RemotePeerState {
                                    info,
                                    rtt_ms: 0.0,
                                    scene_handle,
                                    last_pos: NetVec3::ZERO,
                                    last_rot: NetQuat::IDENTITY,
                                    last_control_mode: 0,
                                    needs_hard_teleport: false,
                                    bind_cooldown_secs: 0.0,
                                    interp: InterpolationBuffer::default(),
                                },
                            );
                        }
                    }
                } else {
                    self.peers.clear();
                    for info in peers {
                        if info.peer_id == local_peer_id {
                            continue;
                        }
                        taken_presets.push(if info.preset.trim().is_empty() {
                            "Sandy".to_string()
                        } else {
                            info.preset.clone()
                        });
                        self.peers.insert(
                            info.peer_id,
                            RemotePeerState {
                                info,
                                rtt_ms: 0.0,
                                scene_handle,
                                last_pos: NetVec3::ZERO,
                                last_rot: NetQuat::IDENTITY,
                                last_control_mode: 0,
                                needs_hard_teleport: false,
                                bind_cooldown_secs: 0.0,
                                interp: InterpolationBuffer::default(),
                            },
                        );
                    }
                }
                if !is_migration_resume {
                    if let Some(chosen) = choose_join_preset(
                        &self.profile,
                        &taken_presets,
                        &self.available_presets,
                        local_peer_id,
                    ) {
                        let changed = !self.profile.preset.eq_ignore_ascii_case(&chosen);
                        self.profile.preset = chosen.clone();
                        self.profile.preset_explicit = true;
                        self.local_appearance.template_name = chosen.clone();
                        if let Some(path) = &self.profile_path {
                            let _ = save_profile(path, &self.profile);
                        }
                        if changed {
                            self.local_preset_applied_in_world = false;
                            if let Some(rt) = &self.runtime {
                                let _ = rt.send(crate::transport::GameToNet::UpdateAppearance(
                                    self.local_appearance.clone(),
                                ));
                            }
                            if !expects_world_snapshot
                                && !self.awaiting_snapshot_load_finish
                                && self.pending_world_load_path.is_none()
                            {
                                self.apply_local_preset_now(Il2CppApi::get().is_some());
                            }
                            log_info_host(
                                "mp",
                                format!(
                                    "Auto-selected unused character preset '{chosen}' (taken={taken_presets:?})"
                                ),
                            );
                            self.push_log(
                                LogKind::System,
                                None,
                                format!("Auto-selected unused character preset '{chosen}'"),
                            );
                        }
                    }
                }
                self.push_log(
                    LogKind::System,
                    None,
                    format!(
                        "Connected as peer #{local_peer_id} (host #{host_peer_id}, epoch #{host_epoch}, scene {scene_handle})"
                    ),
                );
            }
            NetToGame::RelayHostMigrate {
                new_host_peer_id,
                new_host_epoch,
                departed_host_peer_id,
                host_ready,
            } => {
                self.handle_host_migration_signal(
                    new_host_peer_id,
                    new_host_epoch,
                    departed_host_peer_id,
                    host_ready,
                );
            }
            NetToGame::RelayHostLost {
                former_host_peer_id,
                reason,
            } => {
                self.handle_relay_host_lost(former_host_peer_id, reason);
            }
            NetToGame::PromotedToHost {
                host_epoch,
                local_peer_id,
            } => {
                self.set_mode(NetMode::Host);
                self.local_peer_id = local_peer_id;
                self.host_peer_id = local_peer_id;
                self.host_epoch = host_epoch;
                self.pending_migration = None;
            }
            NetToGame::Disconnected { reason } => {
                let prev_mode = self.mode;
                let should_return = self.should_arm_return_to_main_menu(prev_mode);
                set_outbound_sync_enabled(false);
                let _ = drain_local_events();
                self.flush_world_peers_to_disk();
                self.clear_all_carry_state(true);
                self.reset_session_state();
                self.runtime = None;
                self.push_log(LogKind::System, None, format!("Disconnected: {reason}"));

                if should_return {
                    self.pending_return_to_main_menu = true;
                    const MSG: &str = "Disconnected from Host — returning to Main Menu";
                    self.push_log(LogKind::System, None, MSG);
                    crate::plugin::push_chat_line_to_host(Some("System"), MSG);
                }
            }
            NetToGame::PeerJoined(info) => {
                if info.peer_id == self.local_peer_id {
                    return;
                }
                self.shadow_ledger.record_peer_joined(info.clone());
                let name = info.name.clone();
                let preset = info.preset.clone();
                let pid = info.peer_id;
                if let Some(existing) = self.peers.get_mut(&pid) {
                    let prev_name = existing.info.name.clone();
                    let preset_changed = !preset.trim().is_empty()
                        && !existing.info.preset.eq_ignore_ascii_case(preset.trim());
                    existing.info.name = name.clone();
                    if !preset.trim().is_empty() {
                        existing.info.preset = preset.clone();
                    }
                    existing.info.appearance = info.appearance.clone();
                    if existing.info.appearance.template_name.trim().is_empty() {
                        existing.info.appearance.template_name = existing.info.preset.clone();
                    }
                    let live_appearance = existing.info.appearance.clone();
                    self.scene_bridge.update_remote_nickname(pid, &name);
                    if preset_changed && Il2CppApi::get().is_some() {
                        let applied = unsafe {
                            self.scene_bridge
                                .apply_remote_appearance(pid, &live_appearance)
                        };
                        if applied {
                            log_info_host(
                                "mp",
                                format!(
                                    "PeerJoined applied preset '{}' to peer #{pid}",
                                    live_appearance.template_name
                                ),
                            );
                        } else {
                            log_warn_host(
                                "mp",
                                format!(
                                    "PeerJoined could not apply preset '{}' to peer #{pid} (proxy not ready or failed)",
                                    live_appearance.template_name
                                ),
                            );
                        }
                    }
                    if prev_name != name {
                        self.push_log(
                            LogKind::System,
                            None,
                            format!("{prev_name} (#{pid}) is now known as {name}"),
                        );
                    }
                    return;
                }
                let saved_pose = self
                    .world_peers
                    .get(&info.player_uid)
                    .map(|r| (r.pos(), r.rot()));
                let (init_pos, init_rot) = saved_pose.unwrap_or((NetVec3::ZERO, NetQuat::IDENTITY));
                self.peers.insert(
                    pid,
                    RemotePeerState {
                        info,
                        rtt_ms: 0.0,
                        scene_handle: self.local_scene_handle,
                        last_pos: init_pos,
                        last_rot: init_rot,
                        last_control_mode: 0,
                        needs_hard_teleport: false,
                        bind_cooldown_secs: 0.0,
                        interp: InterpolationBuffer::default(),
                    },
                );
                self.scene_bridge.update_remote_nickname(pid, &name);
                self.push_log(
                    LogKind::System,
                    None,
                    format!("{name} (#{pid}, preset: {preset}) joined"),
                );
            }
            NetToGame::PeerLeft { peer_id, reason } => {
                self.shadow_ledger.record_peer_left(peer_id);
                if self.mode == NetMode::Host {
                    if let Some(departed) = self.peers.get(&peer_id) {
                        if !departed.info.player_uid.is_empty()
                            && departed.last_pos != NetVec3::ZERO
                        {
                            self.world_peers.upsert(
                                &departed.info.player_uid,
                                departed.info.name.clone(),
                                departed.info.preset.clone(),
                                departed.last_pos,
                                departed.last_rot,
                            );
                        }
                    }
                }
                self.cleanup_carry_for_departed_peer(peer_id);
                if self.leash_table.remove_peer(peer_id) {
                    let remaining = self.leash_table.snapshot();
                    crate::game_sync::peer_ops_state::set_active_leashes_hook_state(
                        self.local_peer_id,
                        &remaining,
                    );
                    if Il2CppApi::get().is_some() {
                        if let Some(lc) = unsafe { read_local_character() } {
                            let gravity = self
                                .latest_host_gravity
                                .or(self.last_broadcast_gravity)
                                .map(|g| g.gravity)
                                .unwrap_or(crate::game_sync::GRAVITY_PRESET_SHIP);
                            unsafe {
                                crate::avatar::sync_visual_leashes(
                                    &remaining,
                                    self.local_peer_id,
                                    lc,
                                    self.scene_bridge.avatars(),
                                    gravity,
                                );
                            }
                        }
                    }
                }
                set_peer_bound_arms(peer_id, false);
                crate::game_sync::peer_ops_state::set_peer_has_collar(peer_id, false);
                self.scene_bridge.unbind_remote_proxy(peer_id);
                self.scene_bridge
                    .pending_entities_mut()
                    .discard_peer(peer_id);
                self.last_remote_vitals.remove(&peer_id);
                self.last_remote_splats.remove(&peer_id);
                self.last_remote_sit.remove(&peer_id);
                if self.paired_remote_peer_id == Some(peer_id) {
                    self.paired_remote_peer_id = None;
                }
                if self.mode == NetMode::Host && self.timed_locks.remove_peer(peer_id) > 0 {
                    self.broadcast_host_timed_locks();
                }
                let label = self
                    .peers
                    .remove(&peer_id)
                    .map(|p| p.info.name)
                    .unwrap_or_else(|| format!("Peer #{peer_id}"));
                self.flush_world_peers_to_disk();
                self.push_log(LogKind::System, None, format!("{label} left ({reason})"));
            }
            NetToGame::PeerRttUpdated { peer_id, rtt_ms } => {
                if let Some(peer) = self.peers.get_mut(&peer_id) {
                    peer.rtt_ms = rtt_ms;
                }
            }
            NetToGame::RemoteTransform {
                peer_id,
                timestamp_ms: _,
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
                if let Some(peer) = self.peers.get_mut(&peer_id) {
                    peer.interp.push(TransformSnapshot {
                        remote_time_secs: self.sim_time_secs,
                        pos,
                        rot,
                        vel,
                        look_dir,
                        stance,
                        anim_input,
                        anim_horiz_mag,
                        is_grounded,
                        control_mode,
                        arms_alternate: dequantize_signed_i8(arms_alternate),
                        arms_horizontal: dequantize_signed_i8(arms_horizontal),
                        arms_vertical: dequantize_signed_i8(arms_vertical),
                        guard_height: dequantize_unit_u8(guard_height),
                        override_arms_weight: dequantize_unit_u8(override_arms_weight),
                    });
                    peer.last_pos = pos;
                    peer.last_rot = rot;
                    peer.last_control_mode = control_mode;
                }
                self.shadow_ledger.record_peer_pos(peer_id, pos);
            }
            NetToGame::ApplyDoorState {
                door_guid,
                action,
                locked,
                open,
                initiator_peer_id,
            } => {
                self.shadow_ledger
                    .record_door(door_guid, action.clone(), locked, open);
                if initiator_peer_id != self.local_peer_id {
                    self.door_sync_guard.record_remote_applied(
                        door_guid,
                        &action,
                        self.sim_time_secs,
                    );
                    if Il2CppApi::get().is_some() {
                        let _ = unsafe {
                            self.scene_bridge
                                .apply_door_action(door_guid, &action, locked)
                        };
                    }
                }
                self.push_log(
                    LogKind::Door,
                    None,
                    format!(
                        "Door {door_guid} -> {action:?} (locked={locked}, open={open}, by #{initiator_peer_id})"
                    ),
                );
            }
            NetToGame::ApplyElevatorSync {
                elevator_guid,
                action,
                target_floor_index,
                cabin_pos,
                initiator_peer_id,
            } => {
                self.shadow_ledger.record_elevator(
                    elevator_guid,
                    action.clone(),
                    target_floor_index,
                    cabin_pos,
                );
                if initiator_peer_id != self.local_peer_id && Il2CppApi::get().is_some() {
                    let _ = unsafe {
                        self.scene_bridge.apply_elevator_action(
                            elevator_guid,
                            &action,
                            target_floor_index,
                        )
                    };
                }
                self.push_log(
                    LogKind::Elevator,
                    None,
                    format!(
                        "Elevator {elevator_guid} -> floor {target_floor_index} ({action:?}, by #{initiator_peer_id})"
                    ),
                );
            }
            NetToGame::ApplyTeleportOverride {
                target_peer_id,
                seq,
                pos,
                rot,
                reason,
            } => {
                if target_peer_id == self.local_peer_id {
                    self.push_log(
                        LogKind::System,
                        None,
                        format!("Ignored automatic teleport override #{seq} ({reason})"),
                    );
                } else if let Some(peer) = self.peers.get_mut(&target_peer_id) {
                    peer.interp
                        .apply_teleport_override(seq, self.sim_time_secs, pos, rot);
                    peer.last_pos = pos;
                    peer.last_rot = rot;
                    peer.needs_hard_teleport = true;
                }
            }
            NetToGame::ApplyAppearance {
                peer_id,
                appearance,
            } => {
                self.shadow_ledger
                    .record_appearance(peer_id, appearance.clone());
                if let Some(peer) = self.peers.get_mut(&peer_id) {
                    if !appearance.template_name.trim().is_empty() {
                        peer.info.preset = appearance.template_name.trim().to_string();
                    }
                    peer.info.appearance = appearance.clone();
                }
                // Live skin/preset + tint swap directly on the cloned dummy (no unbind/re-clone).
                if Il2CppApi::get().is_some() {
                    let applied = unsafe {
                        self.scene_bridge
                            .apply_remote_appearance(peer_id, &appearance)
                    };
                    if applied {
                        log_info_host(
                            "mp",
                            format!(
                                "ApplyAppearance applied '{}' to peer #{peer_id}",
                                appearance.template_name
                            ),
                        );
                    } else {
                        log_warn_host(
                            "mp",
                            format!(
                                "ApplyAppearance did not apply '{}' to peer #{peer_id} (proxy not ready or failed)",
                                appearance.template_name
                            ),
                        );
                    }
                }
            }
            NetToGame::ChatReceived {
                sender_peer_id,
                sender_name,
                text,
            } => {
                let is_remote = sender_peer_id != 0 && sender_peer_id != self.local_peer_id;
                let distance_m = is_remote
                    .then(|| {
                        self.prev_local_pos
                            .filter(|p| p.length_sq() > 1e-4)
                            .zip(
                                self.peers
                                    .get(&sender_peer_id)
                                    .map(|p| p.last_pos)
                                    .filter(|p| p.length_sq() > 1e-4),
                            )
                            .map(|(lp, pp)| {
                                let dx = lp.x - pp.x;
                                let dy = lp.y - pp.y;
                                let dz = lp.z - pp.z;
                                (dx * dx + dy * dy + dz * dz).sqrt()
                            })
                    })
                    .flatten();

                let (display_text, bubble_rich_text) =
                    match filter_incoming_rp_chat(&text, &sender_name, is_remote, distance_m) {
                        IncomingChatFilter::DropOutOfRange => return,
                        IncomingChatFilter::FadedWhisper(faded) => (faded, None),
                        IncomingChatFilter::Deliver(msg) => {
                            let bubble =
                                extract_rp_floating_bubble(&msg, &sender_name).map(|b| b.rich_text);
                            (msg, bubble)
                        }
                    };

                if let Some(rich_text) = bubble_rich_text {
                    if Il2CppApi::get().is_some() {
                        // Pass empty `speaker_name` so `DisplaySubtitle` omits `[Name] ` above the
                        // character's head (color-tagged rich_text matches the HUD palette, #266/#267).
                        let speech = crate::protocol::CharacterSpeechData {
                            peer_id: sender_peer_id,
                            speech_type: 0,
                            text: rich_text,
                            node_full_name: String::new(),
                            volume: 1.0,
                            clarity: 1.0,
                            duration: IC_SPEECH_BUBBLE_DURATION_SECS,
                        };
                        match resolve_chat_bubble_target(sender_peer_id, self.local_peer_id) {
                            Some(ChatBubbleTarget::Remote(pid)) => {
                                let _ = unsafe {
                                    self.scene_bridge
                                        .avatars_mut()
                                        .play_peer_speech(pid, "", &speech)
                                };
                            }
                            Some(ChatBubbleTarget::Local) => {
                                if let Some(lc) = unsafe { read_local_character() } {
                                    let _ = unsafe {
                                        crate::avatar::play_local_speech_bubble(lc, "", &speech)
                                    };
                                }
                            }
                            None => {}
                        }
                    }
                }

                let log_sender = if is_preformatted_rp_line(&display_text) {
                    None
                } else {
                    Some(sender_name)
                };
                self.push_log(LogKind::Chat, log_sender, display_text);
            }
            NetToGame::OwnershipGranted {
                object_guid,
                owner_peer_id,
                kind,
                is_owner_locked,
                generation,
            } => {
                if owner_peer_id != self.local_peer_id {
                    self.tracked_loose_items.remove(&object_guid);
                }
                self.shadow_ledger.record_ownership_grant(
                    object_guid,
                    owner_peer_id,
                    kind,
                    is_owner_locked,
                    generation,
                );
                self.ownership.apply_grant(
                    object_guid,
                    OwnershipEntry {
                        owner_peer_id,
                        kind,
                        is_owner_locked,
                        generation,
                    },
                );
                self.push_log(
                    LogKind::Ownership,
                    None,
                    format!(
                        "Ownership {object_guid} -> peer #{owner_peer_id} ({kind:?}, locked={is_owner_locked}, gen={generation})"
                    ),
                );
            }
            NetToGame::OwnershipDenied {
                object_guid,
                current_owner,
                reason,
            } => {
                self.tracked_loose_items.remove(&object_guid);
                self.push_log(
                    LogKind::Ownership,
                    None,
                    format!("Ownership {object_guid} denied (owner #{current_owner}: {reason})"),
                );
            }
            NetToGame::OwnershipReleased {
                object_guid,
                former_owner_peer_id,
            } => {
                self.shadow_ledger
                    .record_ownership_release(object_guid, former_owner_peer_id);
                self.ownership
                    .apply_release(&object_guid, former_owner_peer_id);
                self.push_log(
                    LogKind::Ownership,
                    None,
                    format!("Ownership {object_guid} released by peer #{former_owner_peer_id}"),
                );
            }
            NetToGame::LoadingBarrierUpdate {
                active,
                scene_handle,
                pending_peers,
            } => {
                self.loading_barrier_active = active;
                self.loading_pending_peers = pending_peers;
                if !active {
                    self.replay_all_pending_entities();
                }
                self.push_log(
                    LogKind::System,
                    None,
                    if active {
                        format!("Loading barrier active for scene {scene_handle}")
                    } else {
                        format!("Loading barrier cleared for scene {scene_handle}")
                    },
                );
            }
            NetToGame::OneShotEffectReceived { kind, pos, param } => {
                self.push_log(
                    LogKind::System,
                    None,
                    format!(
                        "OneShotEffect '{kind}' at ({:.1},{:.1},{:.1}) param={param:.2}",
                        pos.x, pos.y, pos.z
                    ),
                );
            }
            ev @ (NetToGame::ApplySpawnEntity(_)
            | NetToGame::ApplyDespawnEntity { .. }
            | NetToGame::ApplyItemOwnerSync(_)
            | NetToGame::ApplyItemLockSync(_)
            | NetToGame::ApplyItemSecuritySync(_)
            | NetToGame::ApplyItemQuantitySync(_)
            | NetToGame::ApplyTetherSync(_)
            | NetToGame::ApplyLooseItemTransform(_)) => {
                self.handle_net_phase2_event(ev);
            }
            NetToGame::ApplyCharacterVitals(data) => {
                self.shadow_ledger.record_vitals(data);
                if data.peer_id != self.local_peer_id {
                    self.last_remote_vitals.insert(data.peer_id, data);
                    set_peer_bound_arms(
                        data.peer_id,
                        (data.status_flags & character_status::BOUND_ARMS) != 0,
                    );
                    crate::game_sync::peer_ops_state::set_peer_has_collar(
                        data.peer_id,
                        (data.status_flags & character_status::HAS_COLLAR) != 0,
                    );
                    if Il2CppApi::get().is_some() {
                        let _ = unsafe {
                            self.scene_bridge
                                .avatars_mut()
                                .apply_peer_vitals(data.peer_id, &data)
                        };
                    }
                }
            }
            NetToGame::ApplyCharacterExpression(data) => {
                if data.peer_id != self.local_peer_id {
                    self.autotest_expr_received = true;
                    if Il2CppApi::get().is_some() {
                        let _ = unsafe {
                            self.scene_bridge
                                .avatars_mut()
                                .apply_peer_expression(data.peer_id, &data.action)
                        };
                    }
                }
            }
            NetToGame::ApplyCharacterSplats(data) => {
                self.shadow_ledger.record_splats(data.clone());
                if data.peer_id != self.local_peer_id {
                    self.last_remote_splats
                        .insert(data.peer_id, data.serialized_splats.clone());
                    if Il2CppApi::get().is_some() {
                        let _ = unsafe {
                            self.scene_bridge
                                .avatars_mut()
                                .apply_peer_splats(data.peer_id, &data.serialized_splats)
                        };
                    }
                }
            }
            NetToGame::ApplyCharacterVocal(data) => {
                if data.peer_id != self.local_peer_id && Il2CppApi::get().is_some() {
                    let _ = unsafe {
                        self.scene_bridge
                            .avatars_mut()
                            .play_peer_vocal(data.peer_id, &data.event)
                    };
                }
            }
            NetToGame::ApplyCharacterSpeech(data) => {
                if data.peer_id != self.local_peer_id {
                    self.autotest_speech_received = true;
                    if Il2CppApi::get().is_some() {
                        let peer_name = self
                            .peers
                            .get(&data.peer_id)
                            .map(|p| p.info.name.clone())
                            .unwrap_or_default();
                        // Omit `[PlayerName]` on overhead system/character bubbles when the
                        // speaker is the peer themselves; show prefix only if distinct (`#352`).
                        let bubble_speaker =
                            resolve_overhead_bubble_speaker(&peer_name, &peer_name);
                        let _ = unsafe {
                            self.scene_bridge.avatars_mut().play_peer_speech(
                                data.peer_id,
                                bubble_speaker,
                                &data,
                            )
                        };
                    }
                }
            }
            NetToGame::ApplyRagdollPose(data) => {
                if data.peer_id != self.local_peer_id {
                    self.autotest_ragdoll_pose_received = true;
                    if Il2CppApi::get().is_some() {
                        let _ = unsafe {
                            self.scene_bridge
                                .avatars_mut()
                                .apply_peer_ragdoll_pose(data.peer_id, &data)
                        };
                    }
                }
            }
            NetToGame::ApplyCharacterAnimEvent(data) => {
                if data.peer_id != self.local_peer_id {
                    self.autotest_anim_event_received = true;
                    if Il2CppApi::get().is_some() {
                        let _ = unsafe {
                            self.scene_bridge
                                .avatars_mut()
                                .apply_peer_anim_event(data.peer_id, &data)
                        };
                    }
                }
            }
            NetToGame::ApplyPeerAction {
                actor_peer_id,
                action,
            } => {
                let actor_name = self
                    .peers
                    .get(&actor_peer_id)
                    .map(|p| p.info.name.clone())
                    .unwrap_or_else(|| format!("Peer #{actor_peer_id}"));
                match action {
                    PeerActionKind::Push { dir, impulse } => {
                        let ok = if Il2CppApi::get().is_some() {
                            unsafe { read_local_character() }
                                .is_some_and(|lc| unsafe { apply_peer_push(lc, dir, impulse) })
                        } else {
                            true
                        };
                        log_info_host(
                            "mp",
                            format!(
                                "ApplyPeerAction Push from {actor_name} (#{actor_peer_id}): dir=({:.2},{:.2},{:.2}) impulse={impulse:.1} ok={ok}",
                                dir.x, dir.y, dir.z
                            ),
                        );
                        self.push_log(LogKind::System, None, format!("{actor_name} pushed you!"));
                    }
                    PeerActionKind::HelpStandUp => {
                        let ok = if Il2CppApi::get().is_some() {
                            unsafe { read_local_character() }
                                .is_some_and(|lc| unsafe { apply_peer_help_up(lc) })
                        } else {
                            true
                        };
                        log_info_host(
                            "mp",
                            format!(
                                "ApplyPeerAction HelpStandUp from {actor_name} (#{actor_peer_id}): ok={ok}"
                            ),
                        );
                        if ok {
                            self.push_log(
                                LogKind::System,
                                None,
                                format!("{actor_name} helped you stand up"),
                            );
                        } else {
                            let msg = format!(
                                "{actor_name} tried to help you stand up, but restraints or tethers prevent it"
                            );
                            self.push_log(LogKind::System, None, msg.clone());
                            crate::plugin::push_chat_line_to_host(Some("System"), &msg);
                        }
                    }
                    PeerActionKind::CarryStart { .. } | PeerActionKind::CarryStop => {}
                    PeerActionKind::MeleeHit => {
                        if Il2CppApi::get().is_some() {
                            if let Some(lc) = unsafe { read_local_character() } {
                                unsafe { crate::avatar::apply_local_melee_hit_reaction(lc) };
                            }
                        }
                        self.push_log(LogKind::System, None, format!("{actor_name} struck you!"));
                    }
                    PeerActionKind::LeashYank => {
                        if Il2CppApi::get().is_some() {
                            if let Some(lc) = unsafe { read_local_character() } {
                                let anchor_pos = self
                                    .leash_table
                                    .get(self.local_peer_id)
                                    .and_then(|e| unsafe {
                                        crate::avatar::resolve_leash_anchor_world_pos(
                                            e.anchor,
                                            self.local_peer_id,
                                            lc,
                                            self.scene_bridge.avatars(),
                                        )
                                    })
                                    .or_else(|| self.peers.get(&actor_peer_id).map(|p| p.last_pos));
                                if let Some(pos) = anchor_pos {
                                    let _ =
                                        unsafe { crate::avatar::trigger_local_leash_yank(lc, pos) };
                                }
                            }
                        }
                        self.push_log(
                            LogKind::System,
                            None,
                            format!("{actor_name} yanked your leash!"),
                        );
                    }
                    PeerActionKind::LeashStart { .. }
                    | PeerActionKind::LeashStop
                    | PeerActionKind::LeashTieAt { .. }
                    | PeerActionKind::LeashSetLength { .. } => {}
                }
            }
            NetToGame::CarryStateChanged {
                carrier_peer_id,
                carried_peer_id,
                style,
            } => {
                self.apply_carry_state_change(carrier_peer_id, carried_peer_id, style);
            }
            NetToGame::ApplyGravity {
                gravity,
                target_gravity,
                change_speed,
            } => {
                let state = GravityState {
                    gravity,
                    target_gravity,
                    change_speed,
                };
                self.latest_host_gravity = Some(state);
                if self.mode == NetMode::Client
                    && Il2CppApi::get().is_some()
                    && !self.is_client_awaiting_snapshot()
                    && !self.prev_loading_scenes
                {
                    let _ = unsafe { apply_gravity_request(gravity, Some(change_speed)) };
                }
            }
            NetToGame::ApplyCharacterSitState { peer_id, sit } => {
                self.shadow_ledger.record_sit(peer_id, sit);
                if peer_id != self.local_peer_id {
                    match sit {
                        Some(s) => {
                            self.last_remote_sit.insert(peer_id, s);
                        }
                        None => {
                            self.last_remote_sit.remove(&peer_id);
                        }
                    }
                    self.scene_bridge
                        .avatars_mut()
                        .set_peer_sit_state(peer_id, sit);
                }
            }
            NetToGame::ApplyPeerDeviceControl {
                actor_peer_id,
                target_peer_id,
                command,
            } => {
                if matches!(
                    command,
                    crate::protocol::DeviceControlKind::TimedLockSet { .. }
                        | crate::protocol::DeviceControlKind::TimedLockCancel { .. }
                ) {
                    self.handle_host_timed_lock_command(actor_peer_id, target_peer_id, command);
                } else if target_peer_id == self.local_peer_id {
                    self.apply_local_device_command(actor_peer_id, &command);
                }
            }
            NetToGame::TimedLockStatusUpdated { locks } => {
                self.visible_timed_locks = locks;
            }
            NetToGame::LeashStateChanged { leashes } => {
                self.apply_authoritative_leashes(leashes);
            }
            NetToGame::StatsUpdated(counters) => {
                self.counters = counters;
            }
            NetToGame::Error(msg) => {
                self.push_log(LogKind::Error, None, msg);
            }
        }
    }
}

/// Resolved target character for rendering a 3D floating RP chat / `/me` bubble (`#470`/`#472`).
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum ChatBubbleTarget {
    Local,
    Remote(u32),
}

/// Resolve whether an incoming chat bubble should display over `local_char` or a remote `clone_char`.
#[inline]
pub(crate) fn resolve_chat_bubble_target(
    sender_peer_id: u32,
    local_peer_id: u32,
) -> Option<ChatBubbleTarget> {
    if sender_peer_id == 0 {
        None
    } else if sender_peer_id == local_peer_id {
        Some(ChatBubbleTarget::Local)
    } else {
        Some(ChatBubbleTarget::Remote(sender_peer_id))
    }
}
