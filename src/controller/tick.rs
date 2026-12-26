//! Main-thread per-frame tick, Host snapshot capture, and Client world-load orchestration.

use crate::avatar::{
    apply_character_preset_and_appearance, compute_right_offset_spawn,
    enumerate_available_character_names, find_held_melee_weapon, find_held_remote_controller,
    peer_id_for_avatar_ptr, read_local_character_sit_state, read_local_character_splats,
    read_local_character_vitals, read_world_ready_flags, remove_local_carrier_attachment,
    resolve_character_carry_anchor, set_remote_carrier_attachment, sync_character_voice_audio_mute,
    tick_local_carried_physics, tick_local_injector_effects, tick_pending_peer_push,
};
use crate::chat_rp::AutoRpInteraction;
use crate::controller::MultiplayerController;
use crate::game_sync::{
    apply_gravity_request, drain_local_events, equip_local_starter_clothes, go_to_main_menu,
    gravity_changed_significantly, is_game_manager_loading_game, is_local_character_teleporting,
    load_client_game_from_disk, next_in_playable_world, read_gravity_state,
    read_held_melee_item_name, read_local_character, read_local_player_pose,
    save_host_session_to_disk, set_mp_time_lock_active, set_outbound_sync_enabled, set_time_scale,
    should_restore_collapsed_gravity, sit_state_changed, LocalGameEvent,
};
use crate::profile::default_host_sync_sav_path;
use crate::protocol::{
    compress_world_snapshot, CarryStyle, CharacterExpressionData, CharacterSplatsData,
    CharacterVocalData, NetVec3, PeerActionKind,
};
use crate::transport::{GameToNet, LocalTransformSample};
use crate::ui_state::{LogKind, NetMode};
use fots_modloader_il2cpp::Il2CppApi;
use std::fs;

/// Target local movement transmission rate (25 Hz = 40 ms interval).
const TRANSFORM_SEND_INTERVAL_SECS: f32 = 1.0 / 25.0;

/// Target local character vitals polling rate (4 Hz = 250 ms interval).
const VITALS_POLL_INTERVAL_SECS: f32 = 0.25;

/// Forced vitals heartbeat retransmission interval (seconds) when values are steady.
const VITALS_HEARTBEAT_SECS: f32 = 2.0;

/// Minimum quantized delta (out of 255) that triggers an immediate vitals transmit.
const VITALS_DELTA_THRESHOLD: u8 = 2;

/// Target local skin splats polling rate (1 Hz = 1.0 s interval).
const SPLATS_POLL_INTERVAL_SECS: f32 = 1.0;

/// Target local furniture `Sittable` posture polling rate (10 Hz = 0.1 s interval, `#431` §3).
const SIT_POLL_INTERVAL_SECS: f32 = 0.10;

/// Host periodic `Proto.GravityManager` polling interval (2 Hz = 0.5 s, `#400`/`#401`).
const GRAVITY_POLL_INTERVAL_SECS: f32 = 0.5;

/// Host periodic persistence interval for `worlds/latest.peers.json`.
const PEER_SAVE_INTERVAL_SECS: f32 = 15.0;

/// Retry interval for avatar cloning if `localChar` is temporarily unavailable.
const AVATAR_BIND_RETRY_SECS: f32 = 1.0;

/// Post-scene-load settle delay (seconds) before outbound door/elevator hook events are enabled.
const OUTBOUND_SYNC_SETTLE_SECS: f64 = 2.5;

impl MultiplayerController {
    /// Main-thread frame tick: enforces online `Time.timeScale = 1.0`, drains network/hook events,
    /// orchestrates world snapshot save/load, transmits 25 Hz local pose, and binds/animates
    /// independent cloned dummy remote avatars.
    pub fn tick(&mut self, dt_secs: f32) {
        let clamped_dt = dt_secs.clamp(0.0, 0.25);
        self.sim_time_secs += clamped_dt as f64;
        let il2cpp_ready = Il2CppApi::get().is_some();

        // 0. Lock Time.timeScale = 1.0 and block SlowTime/FastForward/pause while actively playing
        //    in Multiplayer (leaving scene loading and single-player unaffected, #246).
        let mp_time_lock = self.mode != NetMode::Offline
            && il2cpp_ready
            && !self.is_client_awaiting_snapshot()
            && unsafe { read_world_ready_flags() == Some((true, false)) };
        set_mp_time_lock_active(mp_time_lock);
        if mp_time_lock {
            let _ = unsafe { set_time_scale(1.0) };
        }

        // 1. Drain incoming network events.
        let mut net_events = Vec::new();
        if let Some(rt) = &self.runtime {
            while let Some(ev) = rt.try_recv() {
                net_events.push(ev);
            }
        }
        for ev in net_events {
            self.handle_net_event(ev);
        }

        // 1b. Deferred Client return to Main Menu after disconnect.
        if self.pending_return_to_main_menu && il2cpp_ready {
            match unsafe { read_world_ready_flags() } {
                Some((true, false)) => {
                    self.pending_return_to_main_menu = false;
                    if let Err(err) = unsafe { go_to_main_menu() } {
                        self.push_log(LogKind::Error, None, format!("GoToMainMenu failed: {err}"));
                    }
                }
                Some((false, false)) => {
                    self.pending_return_to_main_menu = false;
                }
                _ => {}
            }
        }

        // 2. Fulfill pending Host handshakes (Session::SaveToDisk -> compress -> CompletePeerWelcome).
        if self.mode == NetMode::Host && !self.pending_host_handshakes.is_empty() {
            self.process_pending_host_handshakes(il2cpp_ready);
        }

        // 3. Process Client pending World Snapshot load (GameManager::LoadGame -> SceneReady).
        if self.mode == NetMode::Client && il2cpp_ready {
            self.process_pending_client_world_load();
        }

        // 4. Refresh available presets once in-world, update outbound hook gate, sync local nickname.
        let (is_playing, loading_scenes) = if il2cpp_ready {
            unsafe { read_world_ready_flags().unwrap_or((false, false)) }
        } else {
            (false, false)
        };
        // 4a. Drain DiscoveryWorker events, send Relay heartbeats (with loading_scenes 65s grace),
        //     and advance any pending zero-reload Host Migration.
        self.tick_discovery_and_migration(clamped_dt, loading_scenes);
        let loading_game = if il2cpp_ready {
            unsafe { is_game_manager_loading_game() }
        } else {
            false
        };
        if loading_scenes {
            if !self.prev_loading_scenes
                && il2cpp_ready
                && self.in_playable_world
                && !self.is_client_awaiting_snapshot()
                && !loading_game
            {
                self.pre_deck_load_gravity = unsafe { read_gravity_state() };
            }
            if loading_game || !self.in_playable_world {
                self.last_scene_load_time_secs = self.sim_time_secs;
            }
            set_outbound_sync_enabled(false);
        }
        let world_playing_ready = is_playing && !loading_scenes;
        if il2cpp_ready {
            let local_char_opt = unsafe { read_local_character() };
            let local_char_alive =
                local_char_opt.is_some_and(|c| unsafe { crate::avatar::is_unity_object_alive(c) });
            if local_char_alive {
                if let Some(lc) = local_char_opt {
                    self.last_local_char_ptr = lc as usize;
                }
            }
            self.in_playable_world = next_in_playable_world(
                self.in_playable_world,
                is_playing,
                loading_scenes,
                loading_game,
                local_char_alive,
            );
            if self.mode != NetMode::Offline
                && self.in_playable_world
                && !self.is_client_awaiting_snapshot()
            {
                self.session_entered_playable_world = true;
            }
            if self.maybe_auto_disconnect_on_main_menu(is_playing, loading_scenes, loading_game) {
                self.prev_loading_scenes = loading_scenes;
                return;
            }
            if self.prev_loading_scenes
                && !loading_scenes
                && world_playing_ready
                && !self.is_client_awaiting_snapshot()
            {
                self.handle_post_deck_load_gravity_restore();
            }
            if world_playing_ready {
                if let Some(lc) = local_char_opt {
                    let _ = unsafe { tick_pending_peer_push(lc) };
                    if local_char_alive {
                        unsafe { tick_local_injector_effects(lc, clamped_dt) };
                        self.holding_remote_controller =
                            unsafe { find_held_remote_controller(lc).is_some() };
                    } else {
                        self.holding_remote_controller = false;
                    }
                    if self.mode != NetMode::Offline
                        && local_char_alive
                        && (lc as usize) != self.local_voice_muted_char_ptr
                    {
                        unsafe { sync_character_voice_audio_mute(lc, true) };
                        self.local_voice_muted_char_ptr = lc as usize;
                    }
                }
            }
        }
        self.prev_loading_scenes = loading_scenes;
        let awaiting_client_snapshot = self.is_client_awaiting_snapshot();
        let settle_elapsed =
            (self.sim_time_secs - self.last_scene_load_time_secs) >= OUTBOUND_SYNC_SETTLE_SECS;
        let outbound_sync_ok = self.mode != NetMode::Offline
            && self.pending_migration.is_none()
            && is_playing
            && !loading_scenes
            && !awaiting_client_snapshot
            && settle_elapsed;
        set_outbound_sync_enabled(outbound_sync_ok);

        if world_playing_ready && !self.presets_enumerated_in_world {
            self.available_presets = unsafe { enumerate_available_character_names() };
            self.presets_enumerated_in_world = true;
        }
        if world_playing_ready && !self.local_preset_applied_in_world && !awaiting_client_snapshot {
            self.local_preset_applied_in_world = true;
            let desired = self.profile.preset.trim();
            if !desired.is_empty() && !desired.eq_ignore_ascii_case("Sandy") {
                self.apply_local_preset_now(il2cpp_ready);
            }
        }
        if self.mode != NetMode::Offline && world_playing_ready {
            self.sync_local_nickname_override(il2cpp_ready);
        }

        // 5. Drain locally captured Door/Elevator hook events when outbound sync is enabled.
        let local_events = drain_local_events();
        if self.runtime.is_some() && outbound_sync_ok {
            for ev in local_events {
                match ev {
                    LocalGameEvent::DoorAction {
                        door_guid,
                        action,
                        locked,
                        open,
                    } => {
                        if !self.door_sync_guard.allow_local_outbound(
                            door_guid,
                            &action,
                            self.sim_time_secs,
                        ) {
                            continue;
                        }
                        self.shadow_ledger
                            .record_door(door_guid, action.clone(), locked, open);
                        self.push_log(
                            LogKind::Door,
                            None,
                            format!("Local door {door_guid}: {action:?}"),
                        );
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::DoorInteract {
                                door_guid,
                                action,
                                locked,
                                open,
                            });
                        }
                    }
                    LocalGameEvent::ElevatorAction {
                        elevator_guid,
                        action,
                        target_floor_index,
                        cabin_pos,
                    } => {
                        self.shadow_ledger.record_elevator(
                            elevator_guid,
                            action.clone(),
                            target_floor_index,
                            cabin_pos,
                        );
                        self.push_log(
                            LogKind::Elevator,
                            None,
                            format!("Local elevator {elevator_guid}: {action:?}"),
                        );
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::ElevatorInteract {
                                elevator_guid,
                                action,
                                target_floor_index,
                                cabin_pos,
                            });
                        }
                    }
                    LocalGameEvent::BodyExpressionChanged(action) => {
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::SendCharacterExpression(
                                CharacterExpressionData {
                                    peer_id: self.local_peer_id,
                                    action,
                                },
                            ));
                        }
                    }
                    LocalGameEvent::CharacterVocal(event) => {
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::SendCharacterVocal(CharacterVocalData {
                                peer_id: self.local_peer_id,
                                event,
                            }));
                        }
                    }
                    LocalGameEvent::CharacterSpeech(mut speech) => {
                        speech.peer_id = self.local_peer_id;
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::SendCharacterSpeech(speech));
                        }
                    }
                    LocalGameEvent::CharacterAnim(mut anim) => {
                        anim.peer_id = self.local_peer_id;
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::SendCharacterAnimEvent(anim));
                        }
                    }
                    LocalGameEvent::RagdollPoseSampled(mut pose) => {
                        pose.peer_id = self.local_peer_id;
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::SendRagdollPose(pose));
                        }
                    }
                    LocalGameEvent::PeerActionRequested {
                        target_char_ptr,
                        action,
                    } => {
                        if let Some(target_peer_id) = peer_id_for_avatar_ptr(
                            target_char_ptr as *mut fots_modloader_il2cpp::Il2CppObject,
                        ) {
                            if matches!(
                                action,
                                PeerActionKind::LeashStart { .. }
                                    | PeerActionKind::LeashStop
                                    | PeerActionKind::LeashTieAt { .. }
                                    | PeerActionKind::LeashSetLength { .. }
                                    | PeerActionKind::LeashYank
                            ) {
                                self.send_local_leash_action(target_peer_id, action);
                                continue;
                            }
                            let target_name = self.peer_display_name(target_peer_id);
                            if let Some(rt) = &self.runtime {
                                let _ = rt.send(GameToNet::SendPeerAction {
                                    target_peer_id,
                                    action,
                                });
                            }
                            let held_weapon_label = if matches!(action, PeerActionKind::MeleeHit) {
                                if il2cpp_ready {
                                    unsafe {
                                        read_local_character()
                                            .and_then(|lc| find_held_melee_weapon(lc))
                                            .map(|w| read_held_melee_item_name(w))
                                            .unwrap_or_else(|| "riding crop".to_string())
                                    }
                                } else {
                                    "riding crop".to_string()
                                }
                            } else {
                                String::new()
                            };
                            let (verb, rp_action) = match action {
                                PeerActionKind::Push { .. } => (
                                    "Pushed",
                                    AutoRpInteraction::Push {
                                        target: &target_name,
                                    },
                                ),
                                PeerActionKind::HelpStandUp => (
                                    "Helping stand up:",
                                    AutoRpInteraction::HelpUp {
                                        target: &target_name,
                                    },
                                ),
                                PeerActionKind::CarryStart {
                                    style: CarryStyle::Shoulder,
                                } => (
                                    "Picking up",
                                    AutoRpInteraction::CarryShoulder {
                                        target: &target_name,
                                    },
                                ),
                                PeerActionKind::CarryStart {
                                    style: CarryStyle::Front,
                                } => (
                                    "Picking up",
                                    AutoRpInteraction::CarryFront {
                                        target: &target_name,
                                    },
                                ),
                                PeerActionKind::CarryStop => (
                                    "Putting down",
                                    AutoRpInteraction::PutDown {
                                        target: &target_name,
                                    },
                                ),
                                PeerActionKind::MeleeHit => (
                                    "Struck",
                                    AutoRpInteraction::StrikeWithItem {
                                        item: &held_weapon_label,
                                        target: &target_name,
                                    },
                                ),
                                PeerActionKind::LeashStart { .. }
                                | PeerActionKind::LeashStop
                                | PeerActionKind::LeashTieAt { .. }
                                | PeerActionKind::LeashSetLength { .. }
                                | PeerActionKind::LeashYank => unreachable!(),
                            };
                            self.emit_auto_rp_interaction(rp_action);
                            self.push_log(
                                LogKind::System,
                                None,
                                format!("{verb} {target_name} (#{target_peer_id})"),
                            );
                        }
                    }
                    LocalGameEvent::PeerInventoryOpened { target_char_ptr } => {
                        if let Some(target_peer_id) = peer_id_for_avatar_ptr(
                            target_char_ptr as *mut fots_modloader_il2cpp::Il2CppObject,
                        ) {
                            let target_name = self.peer_display_name(target_peer_id);
                            self.emit_auto_rp_interaction(AutoRpInteraction::SearchGear {
                                target: &target_name,
                            });
                        }
                    }
                    LocalGameEvent::RemotePaired { target_char_ptr } => {
                        if let Some(target_peer_id) = peer_id_for_avatar_ptr(
                            target_char_ptr as *mut fots_modloader_il2cpp::Il2CppObject,
                        ) {
                            self.paired_remote_peer_id = Some(target_peer_id);
                            let target_name = self.peer_display_name(target_peer_id);
                            let msg = format!("Remote paired to {target_name} (#{target_peer_id}) — open F9 -> Players to control");
                            self.push_log(LogKind::System, None, msg.clone());
                            crate::plugin::push_chat_line_to_host(Some("System"), &msg);
                        }
                    }
                    LocalGameEvent::InjectPeer {
                        target_char_ptr,
                        mode,
                    } => {
                        if let Some(target_peer_id) = peer_id_for_avatar_ptr(
                            target_char_ptr as *mut fots_modloader_il2cpp::Il2CppObject,
                        ) {
                            self.send_local_device_control(
                                target_peer_id,
                                crate::protocol::DeviceControlKind::Inject(mode),
                            );
                        }
                    }
                    LocalGameEvent::TieHeldLeashAt {
                        target_peer_id,
                        pos,
                    } => {
                        self.send_local_leash_action(
                            target_peer_id,
                            PeerActionKind::LeashTieAt { pos },
                        );
                    }
                    LocalGameEvent::CarryPutdownRequested => {
                        let _ = self.request_local_carry_stop("putdown keybind");
                    }
                    other => self.handle_local_phase2_event(other),
                }
            }
        }
        self.tick_phase2_items(clamped_dt, outbound_sync_ok);

        // 6. Send local player transform at 25 Hz (Ch0) when in-world.
        if self.autotest.is_some() {
            self.pre_pose_autotest_tick(il2cpp_ready);
        }
        self.transform_accum_secs += clamped_dt;
        if self.transform_accum_secs >= TRANSFORM_SEND_INTERVAL_SECS {
            let sample_dt = self.transform_accum_secs;
            self.transform_accum_secs = 0.0;
            if self.runtime.is_some() && world_playing_ready && !awaiting_client_snapshot {
                if let Some(pose) =
                    unsafe { read_local_player_pose(self.prev_local_pos, sample_dt) }
                {
                    self.prev_local_pos = Some(pose.pos);
                    self.prev_local_rot = pose.rot;
                    if let Some(rt) = &self.runtime {
                        let _ = rt.send(GameToNet::SendTransform(LocalTransformSample {
                            timestamp_ms: self.now_ms(),
                            pos: pose.pos,
                            rot: pose.rot,
                            vel: pose.vel,
                            look_dir: pose.look_dir,
                            stance: pose.stance,
                            anim_input: pose.anim_input,
                            anim_horiz_mag: pose.anim_horiz_mag,
                            is_grounded: pose.is_grounded,
                            control_mode: pose.control_mode,
                            arms_alternate: pose.arms_alternate,
                            arms_horizontal: pose.arms_horizontal,
                            arms_vertical: pose.arms_vertical,
                            guard_height: pose.guard_height,
                            override_arms_weight: pose.override_arms_weight,
                        }));
                    }
                }
            }
        }

        // 6b. Poll local character vitals (4 Hz, delta-gated + 2s heartbeat) and splats (1 Hz).
        if self.runtime.is_some()
            && world_playing_ready
            && !awaiting_client_snapshot
            && self.local_peer_id != 0
        {
            self.vitals_accum_secs += clamped_dt;
            self.vitals_heartbeat_secs += clamped_dt;
            if self.vitals_accum_secs >= VITALS_POLL_INTERVAL_SECS {
                self.vitals_accum_secs = 0.0;
                if let Some(local_char) = unsafe { read_local_character() } {
                    let seq = self.vitals_out_seq;
                    if let Some(vitals) =
                        unsafe { read_local_character_vitals(local_char, self.local_peer_id, seq) }
                    {
                        let (should_send, reliable) = vitals.should_transmit(
                            self.last_sent_vitals.as_ref(),
                            self.vitals_heartbeat_secs,
                            VITALS_DELTA_THRESHOLD,
                            VITALS_HEARTBEAT_SECS,
                        );
                        if should_send {
                            self.vitals_out_seq = self.vitals_out_seq.wrapping_add(1).max(1);
                            self.vitals_heartbeat_secs = 0.0;
                            self.last_sent_vitals = Some(vitals);
                            if let Some(rt) = &self.runtime {
                                let _ = rt.send(GameToNet::SendCharacterVitals {
                                    data: vitals,
                                    reliable,
                                });
                            }
                        }
                    }
                }
            }

            self.splats_accum_secs += clamped_dt;
            if self.splats_accum_secs >= SPLATS_POLL_INTERVAL_SECS {
                self.splats_accum_secs = 0.0;
                if let Some(local_char) = unsafe { read_local_character() } {
                    if let Some(serialized) = unsafe { read_local_character_splats(local_char) } {
                        if self.last_sent_splats.as_deref() != Some(serialized.as_str()) {
                            self.last_sent_splats = Some(serialized.clone());
                            if let Some(rt) = &self.runtime {
                                let _ =
                                    rt.send(GameToNet::SendCharacterSplats(CharacterSplatsData {
                                        peer_id: self.local_peer_id,
                                        serialized_splats: serialized,
                                    }));
                            }
                        }
                    }
                }
            }

            self.sit_poll_accum_secs += clamped_dt;
            if self.sit_poll_accum_secs >= SIT_POLL_INTERVAL_SECS {
                self.sit_poll_accum_secs = 0.0;
                if let Some(local_char) = unsafe { read_local_character() } {
                    let cur_sit = unsafe { read_local_character_sit_state(local_char) };
                    if sit_state_changed(self.last_sent_sit, cur_sit) {
                        self.last_sent_sit = cur_sit;
                        self.shadow_ledger.record_sit(self.local_peer_id, cur_sit);
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::SendCharacterSitState(cur_sit));
                        }
                    }
                }
            }
        }

        // 6c. Host 2 Hz GravityManager poll (ONLY when loadingScenes == 0 so transient 0G
        //     inhibition during additive deck loads is never broadcast, #400/#401).
        if self.mode == NetMode::Host
            && il2cpp_ready
            && world_playing_ready
            && !loading_scenes
            && self.runtime.is_some()
        {
            self.gravity_poll_accum_secs += clamped_dt;
            if self.gravity_poll_accum_secs >= GRAVITY_POLL_INTERVAL_SECS {
                self.gravity_poll_accum_secs = 0.0;
                if let Some(cur) = unsafe { read_gravity_state() } {
                    if gravity_changed_significantly(self.last_broadcast_gravity, cur) {
                        self.last_broadcast_gravity = Some(cur);
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::BroadcastGravity {
                                gravity: cur.gravity,
                                target_gravity: cur.target_gravity,
                                change_speed: cur.change_speed,
                            });
                        }
                    }
                }
            }
        }

        // 6d. Host-authoritative timed-lock countdown tick + 1 Hz status broadcast (`#448`).
        if self.mode == NetMode::Host && self.in_playable_world {
            self.tick_host_timed_locks(clamped_dt);
        }

        // 7. Auto-clone independent remote dummy avatars & apply interpolated poses.
        // Update live local-carrier anchor BEFORE section 7 pose apply so `carried_clone` has
        // zero 1-frame lag behind `localChar`'s shoulder/front handle while walking (`#347`).
        if world_playing_ready && il2cpp_ready && self.local_peer_id != 0 {
            if let Some((carried_peer_id, style)) = self.carry_table.carrying(self.local_peer_id) {
                let anchor = unsafe { read_local_character() }
                    .and_then(|lc| unsafe { resolve_character_carry_anchor(lc, style) });
                self.scene_bridge
                    .avatars_mut()
                    .set_peer_carry_anchor_override(carried_peer_id, anchor);
            }
        }
        let avatar_bind_ready = world_playing_ready
            && !awaiting_client_snapshot
            && !unsafe { is_local_character_teleporting() };
        let sim_time = self.sim_time_secs;
        let local_fallback_pos = self.prev_local_pos.unwrap_or(NetVec3::ZERO);
        let local_fallback_rot = self.prev_local_rot;
        let mut newly_bound_logs = Vec::new();
        for (&peer_id, peer) in self.peers.iter_mut() {
            if peer.bind_cooldown_secs > 0.0 {
                peer.bind_cooldown_secs = (peer.bind_cooldown_secs - clamped_dt).max(0.0);
            }

            if avatar_bind_ready
                && !self.scene_bridge.has_remote_proxy(peer_id)
                && peer.bind_cooldown_secs <= 0.0
            {
                let init_pos = if peer.last_pos != NetVec3::ZERO {
                    peer.last_pos
                } else {
                    compute_right_offset_spawn(local_fallback_pos, local_fallback_rot, 1.2)
                };
                let init_rot = peer.last_rot;
                match unsafe {
                    self.scene_bridge.bind_remote_avatar(
                        peer_id,
                        &peer.info.preset,
                        &peer.info.appearance,
                        &peer.info.name,
                        init_pos,
                        init_rot,
                    )
                } {
                    Ok(bound_name) => {
                        newly_bound_logs.push((peer_id, bound_name));
                    }
                    Err(_) => {
                        peer.bind_cooldown_secs = AVATAR_BIND_RETRY_SECS;
                    }
                }
            }

            if let Some(pose) = peer.interp.sample(sim_time) {
                peer.last_pos = pose.pos;
                peer.last_rot = pose.rot;
                if world_playing_ready && !awaiting_client_snapshot {
                    let force_tp = core::mem::take(&mut peer.needs_hard_teleport);
                    let _ = unsafe {
                        self.scene_bridge
                            .apply_remote_pose(peer_id, &pose, clamped_dt, force_tp)
                    };
                }
            }
        }

        for (peer_id, bound_name) in newly_bound_logs {
            self.replay_pending_for_peer(peer_id);
            if il2cpp_ready {
                if let Some(vitals) = self.last_remote_vitals.get(&peer_id).cloned() {
                    let _ = unsafe {
                        self.scene_bridge
                            .avatars_mut()
                            .apply_peer_vitals(peer_id, &vitals)
                    };
                }
                if let Some(splats) = self.last_remote_splats.get(&peer_id).cloned() {
                    let _ = unsafe {
                        self.scene_bridge
                            .avatars_mut()
                            .apply_peer_splats(peer_id, &splats)
                    };
                }
                if let Some(sit) = self.last_remote_sit.get(&peer_id).copied() {
                    self.scene_bridge
                        .avatars_mut()
                        .set_peer_sit_state(peer_id, Some(sit));
                }
                if let Some((_, carry_style)) = self.carry_table.carrying(peer_id) {
                    if let (Some(lc), Some(clone_ptr)) = (
                        unsafe { read_local_character() },
                        self.scene_bridge.avatars().bound_raw_ptr(peer_id),
                    ) {
                        let _ = unsafe {
                            set_remote_carrier_attachment(clone_ptr, lc, Some(carry_style))
                        };
                    }
                }
            }
            if self.snapshot_progress.is_none() && !self.awaiting_snapshot_load_finish {
                self.snapshot_status = format!("Avatar bound: {bound_name}");
            }
            self.push_log(
                LogKind::System,
                None,
                format!("Avatar bound: {bound_name} (peer #{peer_id})"),
            );
        }

        // 7b. Co-op carry per-frame maintenance:
        // - Refresh live carrier anchors for any observer-watched remote carry pairs (`#347`).
        // - Auto-drop if the local carrier enters ragdoll/unconscious (`controlMode != 0`).
        // - Drive spring-damper physics on the carried local peer toward the carrier clone's
        //   freshly updated vanilla `carriersData` anchor.
        if world_playing_ready && il2cpp_ready && self.local_peer_id != 0 {
            let remote_pairs: Vec<(u32, u32, crate::protocol::CarryStyle)> = self
                .carry_table
                .map()
                .iter()
                .filter_map(|(&carrier_id, &(carried_id, style))| {
                    (carrier_id != self.local_peer_id && carried_id != self.local_peer_id)
                        .then_some((carrier_id, carried_id, style))
                })
                .collect();
            for (carrier_id, carried_id, style) in remote_pairs {
                let anchor = self
                    .scene_bridge
                    .avatars()
                    .bound_raw_ptr(carrier_id)
                    .and_then(|c| unsafe { resolve_character_carry_anchor(c, style) });
                self.scene_bridge
                    .avatars_mut()
                    .set_peer_carry_anchor_override(carried_id, anchor);
            }

            if let Some(local_char) = unsafe { read_local_character() } {
                self.tick_co_op_leashes(local_char, clamped_dt);
                if let Some((carried_peer_id, _style)) =
                    self.carry_table.carrying(self.local_peer_id)
                {
                    let local_mode: i32 = unsafe {
                        fots_modloader_sdk::il2cpp::read_field(
                            local_char,
                            fots_modloader_sdk::generated::offsets::proto::character::instance::CONTROL_MODE,
                        )
                    };
                    if local_mode != 0 && self.carry_auto_drop_sent_for != Some(carried_peer_id) {
                        self.carry_auto_drop_sent_for = Some(carried_peer_id);
                        let _ = unsafe { remove_local_carrier_attachment(local_char) };
                        let _ = self.request_local_carry_stop("carrier ragdolled");
                    }
                }
                if let Some((carrier_peer_id, style)) =
                    self.carry_table.carried_by(self.local_peer_id)
                {
                    if let Some(carrier_clone) =
                        self.scene_bridge.avatars().bound_raw_ptr(carrier_peer_id)
                    {
                        let _ = unsafe {
                            tick_local_carried_physics(local_char, carrier_clone, style, clamped_dt)
                        };
                    }
                }
            }
        }

        // 8. Periodically flush Host world peer positions to `worlds/latest.peers.json`.
        if self.mode == NetMode::Host && !self.peers.is_empty() {
            self.peer_save_accum_secs += clamped_dt;
            if self.peer_save_accum_secs >= PEER_SAVE_INTERVAL_SECS {
                self.peer_save_accum_secs = 0.0;
                self.flush_world_peers_to_disk();
            }
        }

        // 9. Advance optional `FOTS_AUTOTEST=1` E2E stage driver (100% no-op when unset).
        if self.autotest.is_some() {
            self.tick_autotest(il2cpp_ready);
        }
    }

    fn process_pending_host_handshakes(&mut self, il2cpp_ready: bool) {
        while let Some(info) = self.pending_host_handshakes.pop_front() {
            if il2cpp_ready {
                if let Some((true, true)) = unsafe { read_world_ready_flags() } {
                    self.pending_host_handshakes.push_front(info);
                    break;
                }
                if unsafe { is_local_character_teleporting() } {
                    self.pending_host_handshakes.push_front(info);
                    break;
                }
            }

            let (spawn_pos, spawn_rot) = (None, None);
            let mut snapshot_compressed: Option<Vec<u8>> = None;
            if il2cpp_ready {
                match unsafe { read_world_ready_flags() } {
                    Some((true, false)) => {
                        self.snapshot_status = "Sending snapshot...".to_string();
                        match default_host_sync_sav_path() {
                            Ok(sync_path) => match unsafe { save_host_session_to_disk(&sync_path) }
                            {
                                Ok(()) => match fs::read(&sync_path) {
                                    Ok(raw_bytes) => match compress_world_snapshot(&raw_bytes) {
                                        Ok(compressed) => {
                                            self.push_log(
                                                LogKind::System,
                                                None,
                                                format!(
                                                    "Captured Host world snapshot ({:.1} KiB -> {:.1} KiB compressed) for {}",
                                                    raw_bytes.len() as f64 / 1024.0,
                                                    compressed.len() as f64 / 1024.0,
                                                    info.name
                                                ),
                                            );
                                            snapshot_compressed = Some(compressed);
                                        }
                                        Err(e) => {
                                            self.push_log(
                                                LogKind::Error,
                                                None,
                                                format!("Snapshot compression failed: {e}"),
                                            );
                                        }
                                    },
                                    Err(e) => {
                                        self.push_log(
                                            LogKind::Error,
                                            None,
                                            format!("Failed to read host_sync.sav: {e}"),
                                        );
                                    }
                                },
                                Err(e) => {
                                    self.push_log(
                                        LogKind::Error,
                                        None,
                                        format!("Session::SaveToDisk failed: {e}"),
                                    );
                                }
                            },
                            Err(e) => {
                                self.push_log(
                                    LogKind::Error,
                                    None,
                                    format!("Mod data dir unavailable for host_sync.sav: {e}"),
                                );
                            }
                        }
                    }
                    _ => {
                        self.push_log(
                            LogKind::System,
                            None,
                            format!(
                                "Host not in-world; welcomed {} without world snapshot",
                                info.name
                            ),
                        );
                    }
                }
            }

            if let Some(rt) = &self.runtime {
                let _ = rt.send(GameToNet::CompletePeerWelcome {
                    target_peer_id: info.peer_id,
                    scene_handle: self.local_scene_handle,
                    spawn_pos,
                    spawn_rot,
                    snapshot_compressed,
                });
            }
        }
    }

    fn process_pending_client_world_load(&mut self) {
        let Some((is_playing, loading_scenes)) = (unsafe { read_world_ready_flags() }) else {
            return;
        };

        if let Some(path) = self.pending_world_load_path.as_ref() {
            if !loading_scenes {
                let path = path.clone();
                self.pending_world_load_path = None;
                set_outbound_sync_enabled(false);
                self.last_scene_load_time_secs = self.sim_time_secs;
                let _ = drain_local_events();
                self.snapshot_status = "Loading Host world...".to_string();
                self.snapshot_progress = None;
                let started_in_world = self.in_playable_world;
                let pre_local_char_ptr =
                    unsafe { read_local_character() }.map_or(0, |ptr| ptr as usize);
                match unsafe { load_client_game_from_disk(&path) } {
                    Ok(()) => {
                        self.awaiting_host_snapshot_load = true;
                        self.awaiting_snapshot_load_finish = true;
                        self.snapshot_load_started_in_world = started_in_world;
                        self.snapshot_load_pre_local_char_ptr = pre_local_char_ptr;
                        self.saw_loading_scenes_true = false;
                        self.snapshot_scene_loaded_seen = false;
                        self.snapshot_load_wait_ticks = 0;
                        self.push_log(
                            LogKind::System,
                            None,
                            format!("Loading Host world from {}", path.display()),
                        );
                    }
                    Err(err) => {
                        self.awaiting_host_snapshot_load = false;
                        self.snapshot_status = format!("World load failed: {err}");
                        self.push_log(
                            LogKind::Error,
                            None,
                            format!("GameManager::LoadGame failed: {err}"),
                        );
                    }
                }
            }
        }

        if self.awaiting_snapshot_load_finish {
            if loading_scenes {
                self.saw_loading_scenes_true = true;
                self.last_scene_load_time_secs = self.sim_time_secs;
            } else if is_playing {
                self.snapshot_load_wait_ticks = self.snapshot_load_wait_ticks.saturating_add(1);
                let local_char_opt = unsafe { read_local_character() };
                let local_char_changed = self.snapshot_load_started_in_world
                    && self.snapshot_load_pre_local_char_ptr != 0
                    && local_char_opt
                        .is_some_and(|p| p as usize != self.snapshot_load_pre_local_char_ptr);
                let fallback_ticks = if self.snapshot_load_started_in_world {
                    180
                } else {
                    30
                };
                let transition_complete = self.saw_loading_scenes_true
                    || self.snapshot_scene_loaded_seen
                    || local_char_changed
                    || self.snapshot_load_wait_ticks >= fallback_ticks;
                if transition_complete {
                    let teleport_still_pending = (self.snapshot_load_wait_ticks < 3
                        || unsafe { is_local_character_teleporting() })
                        && self.snapshot_load_wait_ticks < 180;
                    if teleport_still_pending {
                        return;
                    }
                    if let Some(local_char) = local_char_opt {
                        self.awaiting_host_snapshot_load = false;
                        self.awaiting_snapshot_load_finish = false;
                        self.snapshot_load_started_in_world = false;
                        self.snapshot_load_pre_local_char_ptr = 0;
                        self.saw_loading_scenes_true = false;
                        self.snapshot_scene_loaded_seen = false;
                        self.snapshot_load_wait_ticks = 0;
                        self.session_entered_playable_world = true;
                        self.last_scene_load_time_secs = self.sim_time_secs;
                        let _ = drain_local_events();
                        self.presets_enumerated_in_world = false;

                        unsafe {
                            self.scene_bridge.refresh_scene_objects();
                        }

                        // Apply Client's own chosen character preset (face + skin + hair) so Client
                        // spawns as their own preset rather than Host's Sandy.
                        let desired_preset = self.profile.preset.trim().to_string();
                        self.local_preset_applied_in_world = true;
                        if !desired_preset.is_empty()
                            && !desired_preset.eq_ignore_ascii_case("Sandy")
                        {
                            match unsafe {
                                apply_character_preset_and_appearance(
                                    local_char,
                                    &desired_preset,
                                    &self.local_appearance,
                                )
                            } {
                                Ok(applied) => {
                                    self.push_log(
                                        LogKind::System,
                                        None,
                                        format!(
                                            "Applied local Client preset '{applied}' after world load"
                                        ),
                                    );
                                }
                                Err(err) => {
                                    self.push_log(
                                        LogKind::Error,
                                        None,
                                        format!(
                                            "Failed to apply local Client preset '{desired_preset}': {err}"
                                        ),
                                    );
                                }
                            }
                        }

                        // Equip clean starter clothes on Client's localChar (without inheriting
                        // Host's restraints or stealing Host's clothing GUIDs!) and broadcast them
                        // to Host & peers via PeerBody(local_peer_id). Runs before Host's detached
                        // snapshot items attach to PeerBody(1) so cloned templates are cleanly unworn.
                        if self.local_peer_id != 0 {
                            let equipped = unsafe {
                                equip_local_starter_clothes(
                                    local_char,
                                    &desired_preset,
                                    self.local_peer_id,
                                )
                            };
                            if !equipped.is_empty() {
                                let count = equipped.len();
                                self.broadcast_equipped_starter_clothes(equipped);
                                self.push_log(
                                    LogKind::System,
                                    None,
                                    format!("Equipped {count} starter clothing item(s) for Client"),
                                );
                            }
                        }

                        // Queue Host's snapshot-extracted worn clothes, restraints, locks, security,
                        // and tethers onto PeerBody(HOST_PEER_ID) so they attach cleanly as soon as
                        // Host's remote avatar binds.
                        if let Some(host_worn) = self.pending_host_worn_snapshot.take() {
                            self.queue_host_worn_snapshot(host_worn);
                        }

                        self.replay_all_pending_entities();
                        if self.local_peer_id != 0 {
                            self.replay_pending_for_peer(self.local_peer_id);
                        }
                        if let Some(host_g) = self.latest_host_gravity {
                            let _ = unsafe {
                                apply_gravity_request(host_g.gravity, Some(host_g.change_speed))
                            };
                        }

                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::NotifySceneLoaded {
                                scene_handle: self.local_scene_handle,
                            });
                        }
                        self.snapshot_status = "Connected".to_string();
                        self.snapshot_progress = None;
                    }
                }
            }
        }
    }

    /// Restore pre-elevator gravity on Host if `LoadScenesCoro` unexpectedly collapsed it to 0G
    /// (then broadcast authoritative gravity), or re-apply Host's authoritative gravity on Client
    /// right after `loadingScenes` transitions `true -> false` (`#400`/`#401`).
    fn handle_post_deck_load_gravity_restore(&mut self) {
        let pre_grav = self.pre_deck_load_gravity.take();
        match self.mode {
            NetMode::Client => {
                if let Some(host_g) = self.latest_host_gravity {
                    let _ =
                        unsafe { apply_gravity_request(host_g.gravity, Some(host_g.change_speed)) };
                } else if let Some(restore_vec) = unsafe { read_gravity_state() }
                    .and_then(|post| should_restore_collapsed_gravity(pre_grav, post))
                {
                    let _ = unsafe {
                        apply_gravity_request(restore_vec, pre_grav.map(|g| g.change_speed))
                    };
                }
            }
            NetMode::Host | NetMode::Offline => {
                if let Some(restore_vec) = unsafe { read_gravity_state() }
                    .and_then(|post| should_restore_collapsed_gravity(pre_grav, post))
                {
                    if unsafe {
                        apply_gravity_request(restore_vec, pre_grav.map(|g| g.change_speed))
                    } {
                        self.push_log(
                            LogKind::System,
                            None,
                            format!(
                                "Restored pre-elevator gravity ({:.2}, {:.2}, {:.2}) after additive deck load",
                                restore_vec.x, restore_vec.y, restore_vec.z
                            ),
                        );
                    }
                }
                if self.mode == NetMode::Host {
                    if let Some(cur) = unsafe { read_gravity_state() } {
                        self.last_broadcast_gravity = Some(cur);
                        if let Some(rt) = &self.runtime {
                            let _ = rt.send(GameToNet::BroadcastGravity {
                                gravity: cur.gravity,
                                target_gravity: cur.target_gravity,
                                change_speed: cur.change_speed,
                            });
                        }
                    }
                }
            }
        }
    }
}
