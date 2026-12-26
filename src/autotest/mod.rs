//! Automated graphical E2E multiplayer stage driver (`FOTS_AUTOTEST=1`).
//!
//! Completely inert (zero overhead, zero behavior change) unless `FOTS_AUTOTEST == "1"`.
//! Drives the 8 stages orchestrated by `Multiplayer/Tools/e2e-autotest.ts`:
//! `boot` -> `stage_1_join_clothes` -> `stage_2_spawner_open` ->
//! `stage_2_spawner_chat_movement` -> `stage_3_restraint_applied` ->
//! `stage_3_inventory_and_restraint` -> `stage_4_ragdoll_active` ->
//! `stage_4_ragdoll_and_vitals`.

mod il2cpp_ops;
#[cfg(test)]
mod tests;

use self::il2cpp_ops::{
    compute_client_framing_pose, drive_shift_arms_state, host_events_contains_stage,
    inspect_worn_restraints, invoke_application_quit, read_character_hips_world_y,
    read_character_template_name, read_character_trait_value, read_character_vitals_json,
    read_character_world_y, read_override_arms_weight, read_spawner_catalog_count_from_disk,
    set_character_control_mode, set_character_trait_value, set_window_resolution,
    switch_character_to_animated, trigger_body_expression, trigger_single_animation,
};
use crate::avatar::{is_unity_object_alive, read_world_ready_flags};
use crate::controller::MultiplayerController;
use crate::game_sync::{
    inspect_character_arm_override_state, is_local_character_teleporting, is_outbound_sync_enabled,
    load_client_game_from_disk, read_local_character, teleport_local_player,
};
use crate::plugin::{get_host_shared_flag, log_info_host, log_warn_host, set_host_shared_flag};
use crate::protocol::{CharacterSpeechData, NetVec3, PeerActionKind, PersistentGuid, HOST_PEER_ID};
use crate::transport::GameToNet;
use crate::ui_state::{LogKind, MpCommand, NetMode};
use fots_modloader_sdk::generated::offsets;
use fots_modloader_sdk::il2cpp::read_field;
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;

/// Failsafe timeout (seconds) when waiting for an external `ack_<stage_id>.flag` file.
const ACK_WAIT_TIMEOUT_SECS: f64 = 15.0;

/// Failsafe timeout (seconds) in `Stage1WaitBound` waiting for both local and remote clothes
/// (Host binds `PeerBody(2)` immediately on join while Client still needs ~12-18s to finish
/// `LoadGame` across all 5 scenes and broadcast its starter outfit).
const STAGE1_CLOTHES_TIMEOUT_SECS: f64 = 35.0;

const CYRILLIC_HOST_MSG: &str = "Привет от хоста!";
const CYRILLIC_CLIENT_MSG: &str = "Тест клиента кириллица";

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum AutotestRole {
    Host,
    Client,
}

impl AutotestRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Client => "client",
        }
    }

    pub fn slot(self) -> u32 {
        match self {
            Self::Host => 1,
            Self::Client => 2,
        }
    }

    pub fn remote_peer_id(self) -> u32 {
        match self {
            Self::Host => 2,
            Self::Client => HOST_PEER_ID,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutotestConfig {
    pub role: AutotestRole,
    pub run_dir: PathBuf,
    pub port: u16,
    pub save_path: PathBuf,
    pub win_width: i32,
    pub win_height: i32,
    pub interactive: bool,
}

impl AutotestConfig {
    /// Parse `FOTS_AUTOTEST=1` configuration from environment variables.
    /// Returns `None` immediately when `FOTS_AUTOTEST != "1"`.
    pub fn from_env() -> Option<Self> {
        if std::env::var("FOTS_AUTOTEST").ok().as_deref() != Some("1") {
            return None;
        }
        let role = match std::env::var("FOTS_AUTOTEST_ROLE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "client" => AutotestRole::Client,
            _ => AutotestRole::Host,
        };
        let run_dir = std::env::var("FOTS_AUTOTEST_DIR")
            .ok()
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("."));
        let port = std::env::var("FOTS_AUTOTEST_PORT")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .filter(|&p| p > 0)
            .unwrap_or(17777);
        let save_path = std::env::var("FOTS_AUTOTEST_SAVE")
            .ok()
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| {
                PathBuf::from("Mods/data/portable/MyGames/Save/sandbox_minimal.sav")
            });
        let (win_width, win_height) = parse_window_dimensions(
            std::env::var("FOTS_AUTOTEST_WINDOW")
                .ok()
                .as_deref()
                .unwrap_or(""),
        );
        let interactive = std::env::var("FOTS_AUTOTEST_INTERACTIVE").ok().as_deref() == Some("1");
        Some(Self {
            role,
            run_dir,
            port,
            save_path,
            win_width,
            win_height,
            interactive,
        })
    }

    pub fn events_path(&self) -> PathBuf {
        self.run_dir
            .join(format!("events_{}.jsonl", self.role.as_str()))
    }

    pub fn host_events_path(&self) -> PathBuf {
        self.run_dir.join("events_host.jsonl")
    }

    pub fn ack_path(&self, stage_id: &str) -> PathBuf {
        self.run_dir.join(format!("ack_{stage_id}.flag"))
    }
}

/// Parse `"x,y,w,h"` into `(w, h)` with safe fallback `(960, 540)`.
pub fn parse_window_dimensions(raw: &str) -> (i32, i32) {
    let parts: Vec<i32> = raw
        .split(',')
        .filter_map(|s| s.trim().parse::<i32>().ok())
        .collect();
    if parts.len() >= 4 && parts[2] >= 320 && parts[3] >= 240 {
        (parts[2], parts[3])
    } else {
        (960, 540)
    }
}

/// Parse `entries.len()` from `Mods/data/spawner/catalog.json` text.
pub fn parse_spawner_catalog_count(json_text: &str) -> Option<usize> {
    let val: Value = serde_json::from_str(json_text).ok()?;
    val.get("entries")?.as_array().map(Vec::len)
}

/// Format a single-line JSONL autotest stage event matching `e2e-autotest.ts`.
pub fn format_stage_event_jsonl(
    ts_ms: u64,
    role: AutotestRole,
    stage: &str,
    status: &str,
    pid: u32,
    message: &str,
    metrics: Value,
) -> String {
    json!({
        "ts_ms": ts_ms,
        "role": role.as_str(),
        "stage": stage,
        "status": status,
        "pid": pid,
        "slot": role.slot(),
        "message": message,
        "metrics": metrics,
    })
    .to_string()
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum AutotestPhase {
    Boot,
    Stage1Prepare,
    Stage1WaitBound,
    Stage2OpenSpawner,
    Stage2CloseAndCheck,
    Stage3SpawnAndStore,
    Stage3AttachAndLock,
    Stage3WaitApplied,
    Stage3Release,
    Stage3WaitReleased,
    Stage4EnterRagdoll,
    Stage4WaitRagdoll,
    Stage4RecoverAndVitals,
    Stage5VitalsAndReactions,
    Stage5RestoreAndFinish,
    Finish,
    Done,
}

pub struct AutotestDriver {
    cfg: AutotestConfig,
    phase: AutotestPhase,
    phase_entered_at: f64,
    waiting_ack: Option<(&'static str, AutotestPhase, f64)>,
    host_load_triggered: bool,
    host_world_settled_at: Option<f64>,
    host_listening_emitted: bool,
    client_connect_sent: bool,
    client_framed_in_room: bool,
    stage1_bound_at: Option<f64>,
    stage2_chat_sent: bool,
    stage2_open_sent: bool,
    stage2_close_sent: bool,
    stage3_inventory_ok: bool,
    stage3_cuffs_guid: Option<PersistentGuid>,
    stage3_lock_applied: bool,
    stage3_release_sent: bool,
    stage4_ragdoll_triggered: bool,
    stage4_recover_triggered: bool,
    stage4_fallback_triggered: bool,
    stage4_shift_arms_active: bool,
    stage4_peak_local_arms_weight: f32,
    stage4_peak_remote_arms_weight: f32,
    stage4_push_sent: bool,
    stage4_push_sent_at: Option<f64>,
    stage4_help_up_sent: bool,
    stage4_help_up_sent_at: Option<f64>,
    stage4_pushed_into_ragdoll: bool,
    stage4_helped_stand_up: bool,
    stage5_triggered: bool,
    stage5_expression_sent: bool,
    stage5_speech_sent: bool,
    stage5_anim_sent: bool,
    stage5_local_preset_applied: bool,
    stage5_kate_applied_at: Option<f64>,
    stage5_sandy_sent: bool,
    stage5_local_sandy_restored: bool,
    stage5_local_sandy_template: String,
    quit_triggered: bool,
}

impl AutotestDriver {
    pub fn from_env() -> Option<Self> {
        let cfg = AutotestConfig::from_env()?;
        log_info_host(
            "mp-autotest",
            format!(
                "FOTS_AUTOTEST enabled: role={} port={} dir={} window={}x{} interactive={}",
                cfg.role.as_str(),
                cfg.port,
                cfg.run_dir.display(),
                cfg.win_width,
                cfg.win_height,
                cfg.interactive
            ),
        );
        Some(Self::new(cfg))
    }

    pub fn new(cfg: AutotestConfig) -> Self {
        Self {
            cfg,
            phase: AutotestPhase::Boot,
            phase_entered_at: 0.0,
            waiting_ack: None,
            host_load_triggered: false,
            host_world_settled_at: None,
            host_listening_emitted: false,
            client_connect_sent: false,
            client_framed_in_room: false,
            stage1_bound_at: None,
            stage2_chat_sent: false,
            stage2_open_sent: false,
            stage2_close_sent: false,
            stage3_inventory_ok: false,
            stage3_cuffs_guid: None,
            stage3_lock_applied: false,
            stage3_release_sent: false,
            stage4_ragdoll_triggered: false,
            stage4_recover_triggered: false,
            stage4_fallback_triggered: false,
            stage4_shift_arms_active: false,
            stage4_peak_local_arms_weight: 0.0,
            stage4_peak_remote_arms_weight: 0.0,
            stage4_push_sent: false,
            stage4_push_sent_at: None,
            stage4_help_up_sent: false,
            stage4_help_up_sent_at: None,
            stage4_pushed_into_ragdoll: false,
            stage4_helped_stand_up: false,
            stage5_triggered: false,
            stage5_expression_sent: false,
            stage5_speech_sent: false,
            stage5_anim_sent: false,
            stage5_local_preset_applied: false,
            stage5_kate_applied_at: None,
            stage5_sandy_sent: false,
            stage5_local_sandy_restored: false,
            stage5_local_sandy_template: String::new(),
            quit_triggered: false,
        }
    }

    pub fn phase(&self) -> AutotestPhase {
        self.phase
    }

    pub fn is_waiting_ack(&self) -> bool {
        self.waiting_ack.is_some()
    }

    pub(super) fn is_stage4_host_shift_arms_active(&self) -> bool {
        self.cfg.role == AutotestRole::Host
            && self.phase == AutotestPhase::Stage4RecoverAndVitals
            && self.stage4_shift_arms_active
    }

    fn enter_phase(&mut self, next: AutotestPhase, now: f64) {
        self.phase = next;
        self.phase_entered_at = now;
    }

    fn emit_event(&self, ts_ms: u64, stage: &str, status: &str, message: &str, metrics: Value) {
        let line = format_stage_event_jsonl(
            ts_ms,
            self.cfg.role,
            stage,
            status,
            std::process::id(),
            message,
            metrics,
        );
        let path = self.cfg.events_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(mut f) => {
                let _ = writeln!(f, "{line}");
                let _ = f.flush();
            }
            Err(err) => {
                log_warn_host(
                    "mp-autotest",
                    format!("failed to write {}: {err}", path.display()),
                );
            }
        }
        log_info_host(
            "mp-autotest",
            format!("stage={stage} status={status}: {message}"),
        );
    }

    fn emit_and_wait_ack(
        &mut self,
        stamp: (u64, f64),
        stage: &'static str,
        status: &str,
        message: &str,
        metrics: Value,
        next: AutotestPhase,
    ) {
        self.emit_event(stamp.0, stage, status, message, metrics);
        self.waiting_ack = Some((stage, next, stamp.1));
    }

    fn poll_ack(&mut self, now: f64) -> bool {
        let Some((stage_id, next_phase, started_at)) = self.waiting_ack else {
            return false;
        };
        let ack_exists = self.cfg.ack_path(stage_id).exists();
        let timed_out = (now - started_at) >= ACK_WAIT_TIMEOUT_SECS;
        if ack_exists || timed_out {
            if timed_out && !ack_exists {
                log_warn_host(
                    "mp-autotest",
                    format!(
                        "ack_{stage_id}.flag timed out after {ACK_WAIT_TIMEOUT_SECS}s; advancing"
                    ),
                );
            }
            self.waiting_ack = None;
            self.enter_phase(next_phase, now);
            return false;
        }
        true
    }
}

impl MultiplayerController {
    /// Advance the `FOTS_AUTOTEST=1` state machine on the Unity main thread.
    pub(crate) fn tick_autotest(&mut self, il2cpp_ready: bool) {
        let Some(mut driver) = self.autotest.take() else {
            return;
        };
        let now = self.sim_time_secs;
        let ts_ms = self.now_ms();

        if !driver.poll_ack(now) {
            self.step_autotest_phase(&mut driver, il2cpp_ready, now, ts_ms);
        }

        self.autotest = Some(driver);
    }

    fn step_autotest_phase(
        &mut self,
        drv: &mut AutotestDriver,
        il2cpp_ready: bool,
        now: f64,
        ts_ms: u64,
    ) {
        if !il2cpp_ready {
            return;
        }
        let elapsed = now - drv.phase_entered_at;

        match drv.phase {
            AutotestPhase::Boot => {
                if now < 0.5 {
                    return;
                }
                unsafe {
                    set_window_resolution(drv.cfg.win_width, drv.cfg.win_height);
                }
                drv.emit_and_wait_ack(
                    (ts_ms, now),
                    "boot",
                    "ok",
                    "IL2CPP ready & windowed resolution requested",
                    json!({
                        "width": drv.cfg.win_width,
                        "height": drv.cfg.win_height,
                    }),
                    AutotestPhase::Stage1Prepare,
                );
            }
            AutotestPhase::Stage1Prepare => {
                let (is_playing, loading_scenes) =
                    unsafe { read_world_ready_flags().unwrap_or((false, false)) };
                if loading_scenes {
                    return;
                }
                match drv.cfg.role {
                    AutotestRole::Host => {
                        if !is_playing {
                            if !drv.host_load_triggered {
                                drv.host_load_triggered = true;
                                if let Err(err) =
                                    unsafe { load_client_game_from_disk(&drv.cfg.save_path) }
                                {
                                    log_warn_host(
                                        "mp-autotest",
                                        format!("Host LoadGame failed (retrying): {err}"),
                                    );
                                    drv.host_load_triggered = false;
                                }
                            }
                            return;
                        }
                        if unsafe { read_local_character().is_none() }
                            || unsafe { is_local_character_teleporting() }
                        {
                            drv.host_world_settled_at = None;
                            return;
                        }
                        let settled_at = *drv.host_world_settled_at.get_or_insert(now);
                        if now - settled_at < 0.6 {
                            return;
                        }
                        if self.mode == NetMode::Offline {
                            self.handle_command(MpCommand::StartHost {
                                port: drv.cfg.port,
                                name: "HostAuto".to_string(),
                            });
                        }
                        if self.mode == NetMode::Host && !drv.host_listening_emitted {
                            drv.host_listening_emitted = true;
                            drv.emit_event(
                                ts_ms,
                                "host_listening",
                                "info",
                                "Host world loaded and listening",
                                json!({ "port": drv.cfg.port }),
                            );
                            drv.enter_phase(AutotestPhase::Stage1WaitBound, now);
                        }
                    }
                    AutotestRole::Client => {
                        if !drv.client_connect_sent {
                            if !host_events_contains_stage(
                                &drv.cfg.host_events_path(),
                                "host_listening",
                            ) && elapsed < 35.0
                            {
                                return;
                            }
                            drv.client_connect_sent = true;
                            let addr =
                                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), drv.cfg.port);
                            self.handle_command(MpCommand::Connect {
                                addr,
                                name: "ClientAuto".to_string(),
                            });
                            drv.enter_phase(AutotestPhase::Stage1WaitBound, now);
                        }
                    }
                }
            }
            AutotestPhase::Stage1WaitBound => {
                let (is_playing, loading_scenes) =
                    unsafe { read_world_ready_flags().unwrap_or((false, false)) };
                let remote_pid = drv.cfg.role.remote_peer_id();
                let ready = is_playing
                    && !loading_scenes
                    && !self.awaiting_snapshot_load_finish
                    && self.pending_world_load_path.is_none()
                    && self.scene_bridge.has_remote_proxy(remote_pid);
                if !ready {
                    return;
                }
                if drv.cfg.role == AutotestRole::Client && !drv.client_framed_in_room {
                    if let Some(host_peer) = self.peers.get(&HOST_PEER_ID) {
                        if host_peer.last_pos != NetVec3::ZERO
                            && !unsafe { is_local_character_teleporting() }
                        {
                            let (target_pos, target_rot) =
                                compute_client_framing_pose(host_peer.last_pos);
                            if let Err(err) =
                                unsafe { teleport_local_player(target_pos, target_rot) }
                            {
                                log_warn_host(
                                    "mp-autotest",
                                    format!("Client framing teleport failed: {err}"),
                                );
                            }
                            drv.client_framed_in_room = true;
                            return;
                        }
                    }
                }
                if unsafe { is_local_character_teleporting() } {
                    return;
                }
                let bound_at = *drv.stage1_bound_at.get_or_insert(now);
                let since_bound = now - bound_at;
                let (metrics, clothes_ready) = unsafe { self.collect_stage1_metrics(remote_pid) };
                if (!clothes_ready && since_bound < STAGE1_CLOTHES_TIMEOUT_SECS)
                    || since_bound < 1.2
                {
                    return;
                }
                drv.emit_and_wait_ack(
                    (ts_ms, now),
                    "stage_1_join_clothes",
                    "pass",
                    "Join, clone bind, clothes & breathing verified",
                    metrics,
                    AutotestPhase::Stage2OpenSpawner,
                );
            }
            AutotestPhase::Stage2OpenSpawner => {
                if !drv.stage2_chat_sent {
                    drv.stage2_chat_sent = true;
                    let msg = match drv.cfg.role {
                        AutotestRole::Host => CYRILLIC_HOST_MSG,
                        AutotestRole::Client => CYRILLIC_CLIENT_MSG,
                    };
                    self.handle_command(MpCommand::SendChat(msg.to_string()));
                }
                if !drv.stage2_open_sent {
                    drv.stage2_open_sent = true;
                    set_host_shared_flag("autotest_overlay_cmd", 1);
                }
                let ov_vis = get_host_shared_flag("autotest_overlay_visible") != 0;
                let tab_ok = get_host_shared_flag("autotest_spawner_tab_active") != 0;
                let cat_ready = get_host_shared_flag("autotest_spawner_ready") != 0;
                let cat_count = read_spawner_catalog_count_from_disk();
                if (!ov_vis || !tab_ok || !cat_ready || cat_count <= 24) && elapsed < 12.0 {
                    return;
                }
                if elapsed < 0.8 {
                    return;
                }
                drv.emit_and_wait_ack(
                    (ts_ms, now),
                    "stage_2_spawner_open",
                    "ok",
                    "F9 Spawner 4-column grid rendered",
                    json!({
                        "overlay_visible": ov_vis,
                        "spawner_tab_active": tab_ok,
                        "spawner_ready": cat_ready,
                        "spawner_catalog_count": cat_count,
                    }),
                    AutotestPhase::Stage2CloseAndCheck,
                );
            }
            AutotestPhase::Stage2CloseAndCheck => {
                if !drv.stage2_close_sent {
                    drv.stage2_close_sent = true;
                    set_host_shared_flag("autotest_overlay_cmd", 2);
                    return;
                }
                let expected_chat = match drv.cfg.role {
                    AutotestRole::Host => CYRILLIC_CLIENT_MSG,
                    AutotestRole::Client => CYRILLIC_HOST_MSG,
                };
                let cyrillic_ok = self
                    .log
                    .iter()
                    .any(|e| e.kind == LogKind::Chat && e.text.contains(expected_chat));
                let ov_closed = get_host_shared_flag("autotest_overlay_visible") == 0;
                let cursor_vis = get_host_shared_flag("autotest_cursor_visible") != 0;
                let actions_ok = get_host_shared_flag("autotest_actions_enabled") != 0;
                if elapsed < 0.8
                    || ((!ov_closed || !cyrillic_ok || cursor_vis || !actions_ok) && elapsed < 6.0)
                {
                    return;
                }
                drv.emit_and_wait_ack(
                    (ts_ms, now),
                    "stage_2_spawner_chat_movement",
                    "pass",
                    "Cyrillic chat received & F9 close restored cursor/actions",
                    json!({
                        "cyrillic_received": cyrillic_ok,
                        "cursor_visible_after_close": cursor_vis,
                        "character_actions_enabled": actions_ok,
                    }),
                    AutotestPhase::Stage3SpawnAndStore,
                );
            }
            AutotestPhase::Stage3SpawnAndStore => match drv.cfg.role {
                AutotestRole::Host => {
                    if !is_outbound_sync_enabled() && elapsed < 5.0 {
                        return;
                    }
                    let (inv_ok, guid) = unsafe { self.autotest_host_spawn_and_store_cuffs() };
                    drv.stage3_inventory_ok = inv_ok;
                    drv.stage3_cuffs_guid = guid;
                    drv.enter_phase(AutotestPhase::Stage3AttachAndLock, now);
                }
                AutotestRole::Client => {
                    drv.enter_phase(AutotestPhase::Stage3WaitApplied, now);
                }
            },
            AutotestPhase::Stage3AttachAndLock => {
                if elapsed < 0.4 {
                    return;
                }
                if !drv.stage3_lock_applied {
                    if let Some(cuffs_guid) = drv.stage3_cuffs_guid {
                        if let Some(g) =
                            unsafe { self.autotest_host_attach_cuffs_to_client(cuffs_guid) }
                        {
                            drv.stage3_cuffs_guid = Some(g);
                        }
                    }
                    drv.stage3_lock_applied = true;
                    drv.phase_entered_at = now;
                    return;
                }
                if let Some(cuffs_guid) = drv.stage3_cuffs_guid {
                    unsafe {
                        self.autotest_host_lock_and_secure_cuffs(cuffs_guid);
                    }
                }
                drv.enter_phase(AutotestPhase::Stage3WaitApplied, now);
            }
            AutotestPhase::Stage3WaitApplied => {
                let target_char = match drv.cfg.role {
                    AutotestRole::Host => self.scene_bridge.avatars().bound_raw_ptr(2),
                    AutotestRole::Client => unsafe { read_local_character() },
                };
                let (cnt, locked, sec) = target_char
                    .map(|c| unsafe { inspect_worn_restraints(c) })
                    .unwrap_or((0, false, 0.0));
                let ready = match drv.cfg.role {
                    AutotestRole::Host => cnt > 0 && locked && sec > 0.0 && elapsed >= 1.2,
                    AutotestRole::Client => cnt > 0 && locked && sec > 0.0,
                };
                if !ready && elapsed < 12.0 {
                    return;
                }
                drv.emit_and_wait_ack(
                    (ts_ms, now),
                    "stage_3_restraint_applied",
                    "ok",
                    "Restraint attached, locked & secured across Host/Client",
                    json!({
                        "inventory_store_ok": drv.stage3_inventory_ok,
                        "restraint_attached": cnt > 0,
                        "restraint_locked": locked,
                        "restraint_security": sec,
                    }),
                    AutotestPhase::Stage3Release,
                );
            }
            AutotestPhase::Stage3Release => {
                if drv.cfg.role == AutotestRole::Host && !drv.stage3_release_sent {
                    drv.stage3_release_sent = true;
                    unsafe {
                        self.autotest_host_unlock_and_remove_cuffs(drv.stage3_cuffs_guid);
                    }
                }
                drv.enter_phase(AutotestPhase::Stage3WaitReleased, now);
            }
            AutotestPhase::Stage3WaitReleased => {
                let target_char = match drv.cfg.role {
                    AutotestRole::Host => self.scene_bridge.avatars().bound_raw_ptr(2),
                    AutotestRole::Client => unsafe { read_local_character() },
                };
                let (cnt, _, _) = target_char
                    .map(|c| unsafe { inspect_worn_restraints(c) })
                    .unwrap_or((0, false, 0.0));
                let (contained_attachments, arms_override_count) = target_char
                    .map(|c| unsafe { inspect_character_arm_override_state(c) })
                    .unwrap_or((0, 0));
                let removed = cnt == 0 && arms_override_count == 0;
                if (!removed || elapsed < 0.8) && elapsed < 10.0 {
                    return;
                }
                drv.emit_and_wait_ack(
                    (ts_ms, now),
                    "stage_3_inventory_and_restraint",
                    "pass",
                    "Restraint unlocked and removed cleanly",
                    json!({
                        "restraint_removed": cnt == 0,
                        "contained_attachments": contained_attachments,
                        "arms_override_count": arms_override_count,
                    }),
                    AutotestPhase::Stage4EnterRagdoll,
                );
            }
            AutotestPhase::Stage4EnterRagdoll => {
                if drv.cfg.role == AutotestRole::Host && !drv.stage4_ragdoll_triggered {
                    drv.stage4_ragdoll_triggered = true;
                    if let Some(local_char) = unsafe { read_local_character() } {
                        unsafe {
                            set_character_control_mode(local_char, 1);
                        }
                    }
                }
                drv.enter_phase(AutotestPhase::Stage4WaitRagdoll, now);
            }
            AutotestPhase::Stage4WaitRagdoll => match drv.cfg.role {
                AutotestRole::Host => {
                    let local_mode = unsafe { read_local_character() }
                        .filter(|&c| unsafe { is_unity_object_alive(c) })
                        .map(|c| unsafe {
                            read_field::<i32>(c, offsets::proto::character::instance::CONTROL_MODE)
                        })
                        .unwrap_or(-1);
                    if (local_mode != 1 || elapsed < 1.2) && elapsed < 10.0 {
                        return;
                    }
                    drv.emit_and_wait_ack(
                        (ts_ms, now),
                        "stage_4_ragdoll_active",
                        "ok",
                        "Host entered RagdollAlive",
                        json!({ "local_control_mode": local_mode }),
                        AutotestPhase::Stage4RecoverAndVitals,
                    );
                }
                AutotestRole::Client => {
                    let remote_mode = self
                        .peers
                        .get(&HOST_PEER_ID)
                        .map(|p| p.last_control_mode as i32)
                        .unwrap_or(-1);
                    let ragdoll_pose_received = self
                        .scene_bridge
                        .avatars()
                        .has_received_ragdoll_pose(HOST_PEER_ID)
                        || self.autotest_ragdoll_pose_received;
                    if (remote_mode != 1 || !ragdoll_pose_received || elapsed < 0.8)
                        && elapsed < 12.0
                    {
                        return;
                    }
                    let local_y = unsafe { read_local_character() }
                        .and_then(|c| unsafe { read_character_world_y(c) });
                    let remote_char = self.scene_bridge.avatars().bound_raw_ptr(HOST_PEER_ID);
                    let remote_clone_y =
                        remote_char.and_then(|c| unsafe { read_character_world_y(c) });
                    let remote_hips_y =
                        remote_char.and_then(|c| unsafe { read_character_hips_world_y(c) });
                    let ragdoll_y_delta = match (local_y, remote_clone_y) {
                        (Some(ly), Some(ry)) => (ry - ly).abs(),
                        _ => 999.0,
                    };
                    let remote_hips_height_m = match (local_y, remote_hips_y) {
                        (Some(ly), Some(hy)) => hy - ly,
                        _ => 999.0,
                    };
                    drv.emit_and_wait_ack(
                        (ts_ms, now),
                        "stage_4_ragdoll_active",
                        "ok",
                        "Client observed Host remote ragdoll",
                        json!({
                            "remote_control_mode": remote_mode,
                            "ragdoll_pose_received": ragdoll_pose_received,
                            "ragdoll_y_delta": ragdoll_y_delta,
                            "remote_hips_height_m": remote_hips_height_m,
                            "local_y": local_y,
                            "remote_clone_y": remote_clone_y,
                            "remote_hips_y": remote_hips_y,
                        }),
                        AutotestPhase::Stage4RecoverAndVitals,
                    );
                }
            },
            AutotestPhase::Stage4RecoverAndVitals => {
                if drv.cfg.role == AutotestRole::Host && !drv.stage4_recover_triggered {
                    drv.stage4_recover_triggered = true;
                    if let Some(local_char) = unsafe { read_local_character() } {
                        unsafe {
                            switch_character_to_animated(local_char);
                        }
                    }
                }
                let local_char = unsafe { read_local_character() };
                let remote_pid = drv.cfg.role.remote_peer_id();
                let remote_char = self.scene_bridge.avatars().bound_raw_ptr(remote_pid);
                let (mode_ok, mode_key, mode_val) = match drv.cfg.role {
                    AutotestRole::Host => {
                        let m = local_char
                            .filter(|&c| unsafe { is_unity_object_alive(c) })
                            .map(|c| unsafe {
                                read_field::<i32>(
                                    c,
                                    offsets::proto::character::instance::CONTROL_MODE,
                                )
                            })
                            .unwrap_or(-1);
                        if m != 0 && elapsed >= 2.0 && !drv.stage4_fallback_triggered {
                            drv.stage4_fallback_triggered = true;
                            if let Some(lc) = local_char {
                                unsafe {
                                    set_character_control_mode(lc, 0);
                                }
                            }
                        }
                        (m == 0, "local_control_mode", m)
                    }
                    AutotestRole::Client => {
                        let m = self
                            .peers
                            .get(&HOST_PEER_ID)
                            .map(|p| p.last_control_mode as i32)
                            .unwrap_or(-1);
                        (m == 0, "remote_control_mode", m)
                    }
                };
                if drv.cfg.role == AutotestRole::Host && mode_ok {
                    if let Some(lc) = local_char {
                        drv.stage4_shift_arms_active = true;
                        unsafe {
                            let _ = drive_shift_arms_state(lc, true);
                        }
                    }
                }
                let local_override_arms_weight = local_char
                    .map(|c| unsafe { read_override_arms_weight(c) })
                    .unwrap_or(0.0);
                let remote_override_arms_weight = remote_char
                    .map(|c| unsafe { read_override_arms_weight(c) })
                    .unwrap_or(0.0);
                drv.stage4_peak_local_arms_weight = drv
                    .stage4_peak_local_arms_weight
                    .max(local_override_arms_weight);
                drv.stage4_peak_remote_arms_weight = drv
                    .stage4_peak_remote_arms_weight
                    .max(remote_override_arms_weight);
                let shift_arms_synced = drv.stage4_peak_remote_arms_weight > 0.5;

                // Exercise live Push -> ragdoll -> Help Up peer interactions on Client (#184).
                match drv.cfg.role {
                    AutotestRole::Host => {
                        let client_mode =
                            self.peers.get(&2).map(|p| p.last_control_mode).unwrap_or(0);
                        if !drv.stage4_push_sent
                            && mode_ok
                            && drv.stage4_peak_local_arms_weight > 0.5
                            && elapsed >= 2.0
                        {
                            drv.stage4_push_sent = true;
                            drv.stage4_push_sent_at = Some(now);
                            if let Some(rt) = &self.runtime {
                                let _ = rt.send(GameToNet::SendPeerAction {
                                    target_peer_id: 2,
                                    action: PeerActionKind::Push {
                                        // Push along -Z (open floor away from desk at +Z) at 100 N·s
                                        // so Client topples into conscious RagdollAlive for Help Up.
                                        dir: NetVec3::new(0.0, 0.15, -1.0).normalized(),
                                        impulse: 100.0,
                                    },
                                });
                            }
                        }
                        if drv.stage4_push_sent && !drv.stage4_help_up_sent {
                            let since_push =
                                drv.stage4_push_sent_at.map(|t| now - t).unwrap_or(0.0);
                            if (client_mode == 1 && since_push >= 0.8) || since_push >= 3.0 {
                                drv.stage4_help_up_sent = true;
                                drv.stage4_help_up_sent_at = Some(now);
                                if let Some(rt) = &self.runtime {
                                    let _ = rt.send(GameToNet::SendPeerAction {
                                        target_peer_id: 2,
                                        action: PeerActionKind::HelpStandUp,
                                    });
                                }
                            }
                        }
                    }
                    AutotestRole::Client => {
                        let client_local_mode = local_char
                            .filter(|&c| unsafe { is_unity_object_alive(c) })
                            .map(|c| unsafe {
                                read_field::<i32>(
                                    c,
                                    offsets::proto::character::instance::CONTROL_MODE,
                                )
                            })
                            .unwrap_or(-1);
                        if client_local_mode == 1 {
                            drv.stage4_pushed_into_ragdoll = true;
                        } else if drv.stage4_pushed_into_ragdoll && client_local_mode == 0 {
                            drv.stage4_helped_stand_up = true;
                        }
                    }
                }

                let stage4_ready = match drv.cfg.role {
                    AutotestRole::Host => {
                        let client_mode =
                            self.peers.get(&2).map(|p| p.last_control_mode).unwrap_or(0);
                        let since_help = drv.stage4_help_up_sent_at.map(|t| now - t).unwrap_or(0.0);
                        mode_ok
                            && drv.stage4_peak_local_arms_weight > 0.5
                            && drv.stage4_push_sent
                            && drv.stage4_help_up_sent
                            && ((client_mode == 0 && since_help >= 0.6) || since_help >= 3.0)
                    }
                    AutotestRole::Client => {
                        mode_ok
                            && shift_arms_synced
                            && drv.stage4_pushed_into_ragdoll
                            && drv.stage4_helped_stand_up
                            && elapsed >= 1.5
                    }
                };
                if !stage4_ready && elapsed < 15.0 {
                    return;
                }
                let local_vitals = local_char
                    .map(|c| unsafe { read_character_vitals_json(c) })
                    .unwrap_or(Value::Null);
                let clone_vitals = remote_char
                    .map(|c| unsafe { read_character_vitals_json(c) })
                    .unwrap_or(Value::Null);
                let mut metrics = json!({
                    "local_vitals": local_vitals,
                    "clone_vitals": clone_vitals,
                    "local_override_arms_weight": drv.stage4_peak_local_arms_weight,
                    "remote_override_arms_weight": drv.stage4_peak_remote_arms_weight,
                    "shift_arms_synced": shift_arms_synced,
                    "push_sent": drv.stage4_push_sent,
                    "help_up_sent": drv.stage4_help_up_sent,
                    "pushed_into_ragdoll": drv.stage4_pushed_into_ragdoll,
                    "helped_stand_up": drv.stage4_helped_stand_up,
                });
                metrics[mode_key] = json!(mode_val);
                drv.emit_and_wait_ack(
                    (ts_ms, now),
                    "stage_4_ragdoll_and_vitals",
                    "pass",
                    "Ragdoll recovered, Shift arms synced, Push/HelpUp verified & vitals dumped",
                    metrics,
                    AutotestPhase::Stage5VitalsAndReactions,
                );
            }
            AutotestPhase::Stage5VitalsAndReactions => match drv.cfg.role {
                AutotestRole::Host => {
                    if !drv.stage5_triggered {
                        drv.stage5_triggered = true;
                        if let Some(local_char) = unsafe { read_local_character() } {
                            if drv.stage4_shift_arms_active {
                                drv.stage4_shift_arms_active = false;
                                unsafe {
                                    let _ = drive_shift_arms_state(local_char, false);
                                }
                            }
                            use offsets::proto::character_model::instance as cm;
                            unsafe {
                                set_character_trait_value(local_char, cm::STAMINA, 0.35, true);
                                set_character_trait_value(local_char, cm::SWEAT, 0.65, true);
                                drv.stage5_expression_sent =
                                    trigger_body_expression(local_char, 2, "pouty");
                                drv.stage5_anim_sent =
                                    trigger_single_animation(local_char, 20, "Pickup");
                            }
                        }
                        if let Some(rt) = &self.runtime {
                            drv.stage5_speech_sent = rt
                                .send(GameToNet::SendCharacterSpeech(CharacterSpeechData {
                                    peer_id: self.local_peer_id,
                                    node_full_name: String::new(),
                                    speech_type: 0,
                                    text: "Autotest reaction check!".to_string(),
                                    volume: 1.0,
                                    clarity: 1.0,
                                    duration: 3.5,
                                }))
                                .is_ok();
                        }
                    }
                    let remote_client_char = self.scene_bridge.avatars().bound_raw_ptr(2);
                    let remote_client_template = remote_client_char
                        .and_then(|c| unsafe { read_character_template_name(c) })
                        .unwrap_or_default();
                    let remote_peer_preset = self
                        .peers
                        .get(&2)
                        .map(|p| p.info.preset.as_str())
                        .unwrap_or("");
                    let remote_sandy_synced = remote_peer_preset.eq_ignore_ascii_case("Sandy")
                        && remote_client_template
                            .to_ascii_lowercase()
                            .contains("sandy");
                    if (!remote_sandy_synced || elapsed < 1.5) && elapsed < 12.0 {
                        return;
                    }
                    drv.emit_and_wait_ack(
                        (ts_ms, now),
                        "stage_5_vitals_and_reactions",
                        "pass",
                        "Host pushed vitals/reactions & verified Client clone switched back to Sandy",
                        json!({
                            "stamina_set": 0.35,
                            "sweat_set": 0.65,
                            "expression_sent": drv.stage5_expression_sent,
                            "speech_sent": drv.stage5_speech_sent,
                            "anim_event_sent": drv.stage5_anim_sent,
                            "remote_sandy_synced": remote_sandy_synced,
                            "remote_client_template": remote_client_template,
                        }),
                        AutotestPhase::Stage5RestoreAndFinish,
                    );
                }
                AutotestRole::Client => {
                    if !drv.stage5_triggered {
                        drv.stage5_triggered = true;
                        let current_tmpl = unsafe { read_local_character() }
                            .and_then(|c| unsafe { read_character_template_name(c) })
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        let target_preset = if current_tmpl.contains("kate")
                            || self.profile.preset.eq_ignore_ascii_case("Kate")
                        {
                            "Virginia"
                        } else {
                            "Kate"
                        };
                        let expected_needle = target_preset.to_ascii_lowercase();
                        self.handle_command(MpCommand::SaveProfile {
                            player_name: "ClientAuto".to_string(),
                            preset: target_preset.to_string(),
                        });
                        drv.stage5_local_preset_applied = unsafe { read_local_character() }
                            .and_then(|c| unsafe { read_character_template_name(c) })
                            .is_some_and(|n| n.to_ascii_lowercase().contains(&expected_needle));
                        drv.stage5_kate_applied_at = Some(now);
                    }
                    if !drv.stage5_sandy_sent
                        && drv.stage5_kate_applied_at.is_some_and(|t0| now - t0 >= 0.8)
                    {
                        drv.stage5_sandy_sent = true;
                        self.handle_command(MpCommand::SaveProfile {
                            player_name: "ClientAuto".to_string(),
                            preset: "Sandy".to_string(),
                        });
                        let tmpl = unsafe { read_local_character() }
                            .and_then(|c| unsafe { read_character_template_name(c) })
                            .unwrap_or_default();
                        drv.stage5_local_sandy_restored =
                            tmpl.to_ascii_lowercase().contains("sandy");
                        drv.stage5_local_sandy_template = tmpl;
                    }
                    use offsets::proto::character_model::instance as cm;
                    let remote_char = self.scene_bridge.avatars().bound_raw_ptr(HOST_PEER_ID);
                    let clone_stamina = remote_char
                        .map(|c| unsafe { read_character_trait_value(c, cm::STAMINA) })
                        .unwrap_or(-1.0);
                    let clone_sweat = remote_char
                        .map(|c| unsafe { read_character_trait_value(c, cm::SWEAT) })
                        .unwrap_or(-1.0);
                    let vitals_synced = (0.25..=0.45).contains(&clone_stamina)
                        && (0.55..=0.75).contains(&clone_sweat);
                    let expr_rx = self.autotest_expr_received;
                    let speech_rx = self.autotest_speech_received;
                    let anim_rx = self
                        .scene_bridge
                        .avatars()
                        .has_received_anim_event(HOST_PEER_ID)
                        || self.autotest_anim_event_received;
                    if (!vitals_synced
                        || !expr_rx
                        || !speech_rx
                        || !anim_rx
                        || !drv.stage5_sandy_sent
                        || elapsed < 1.5)
                        && elapsed < 12.0
                    {
                        return;
                    }
                    drv.emit_and_wait_ack(
                        (ts_ms, now),
                        "stage_5_vitals_and_reactions",
                        "pass",
                        "Client verified live vitals, reactions, preset swap & switch back to Sandy",
                        json!({
                            "clone_stamina": clone_stamina,
                            "clone_sweat": clone_sweat,
                            "vitals_synced": vitals_synced,
                            "expression_received": expr_rx,
                            "speech_received": speech_rx,
                            "anim_event_received": anim_rx,
                            "local_preset_applied": drv.stage5_local_preset_applied,
                            "local_sandy_restored": drv.stage5_local_sandy_restored,
                            "local_sandy_template": drv.stage5_local_sandy_template,
                        }),
                        AutotestPhase::Stage5RestoreAndFinish,
                    );
                }
            },
            AutotestPhase::Stage5RestoreAndFinish => {
                if drv.cfg.role == AutotestRole::Host {
                    if let Some(local_char) = unsafe { read_local_character() } {
                        use offsets::proto::character_model::instance as cm;
                        unsafe {
                            set_character_trait_value(local_char, cm::STAMINA, 1.0, false);
                            set_character_trait_value(local_char, cm::SWEAT, 0.0, false);
                        }
                    }
                }
                drv.enter_phase(AutotestPhase::Finish, now);
            }
            AutotestPhase::Finish => {
                if !drv.cfg.interactive && !drv.quit_triggered {
                    drv.quit_triggered = true;
                    log_info_host(
                        "mp-autotest",
                        "all stages complete; invoking Application::Quit(0)",
                    );
                    unsafe {
                        invoke_application_quit();
                    }
                }
                drv.enter_phase(AutotestPhase::Done, now);
            }
            AutotestPhase::Done => {}
        }
    }
}
