#![forbid(unsafe_code)]
//! Immediate-mode 4-subtab F9 UI for `Mods/multiplayer.dll` via safe [`fots_modloader_sdk::ui::Ui`].

use crate::chat_rp::{classify_rp_line, is_preformatted_rp_line};
use crate::discovery::{RoomStatus, RoomSummary, mark_browser_visible};
use crate::plugin::ui_players::VibeSliderState;
use crate::profile::{
    DEFAULT_CHARACTER_PRESETS, DEFAULT_DISCOVERY_URL, DEFAULT_MAX_PLAYERS, DEFAULT_PRESET,
    DEFAULT_ROOM_NAME,
};
use crate::protocol::DEFAULT_PORT;
use crate::ui_state::{LogKind, MpCommand, MpUiSnapshot, NetMode};
use fots_modloader_sdk::ui::{Color32, Ui};
use std::net::SocketAddr;

pub(crate) const SUBTAB_CONNECT: usize = 0;
pub(crate) const SUBTAB_PLAYERS: usize = 1;
pub(crate) const SUBTAB_CHARACTER: usize = 2;
pub(crate) const SUBTAB_CHAT: usize = 3;
const SUBTAB_NAMES: [&str; 4] = ["Connect", "Players", "Character", "Chat"];

const MAX_RECENT_LOG_LINES: usize = 24;
pub(crate) const CHAT_ACTION_RGB: (u8, u8, u8) = (230, 118, 255);

#[inline]
const fn rgb(c: (u8, u8, u8)) -> Color32 {
    Color32::rgb(c.0, c.1, c.2)
}

/// Parse `/me <action>` (case-insensitive) or `*<action>` / `*<action>*` RP action text.
pub(crate) fn parse_chat_action(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    if trimmed
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("/me "))
    {
        let action = trimmed[4..].trim();
        if !action.is_empty() {
            return Some(action);
        }
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('*') {
        let mut body = rest.trim();
        if let Some(unwrapped) = body.strip_suffix('*') {
            body = unwrapped.trim();
        }
        if !body.is_empty() {
            return Some(body);
        }
    }
    None
}

/// Format a chat line and return `(display_line, rgb_color)` matching `fots-loader`'s HUD colors.
pub(crate) fn format_chat_entry(sender: Option<&str>, text: &str) -> (String, (u8, u8, u8)) {
    if is_preformatted_rp_line(text) {
        let (_, rgb_tuple) = classify_rp_line(text);
        return (text.to_string(), rgb_tuple);
    }
    if let Some(action) = parse_chat_action(text) {
        let line = match sender.map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => format!("* {name} {action}"),
            None => format!("* {action}"),
        };
        return (line, CHAT_ACTION_RGB);
    }
    let line = match sender.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => format!("[{name}] {text}"),
        None => text.to_string(),
    };
    let (_, rgb_tuple) = classify_rp_line(&line);
    (line, rgb_tuple)
}

pub(crate) struct PluginUiState {
    pub(crate) active_subtab: usize,
    profile_synced: bool,
    last_synced_preset: String,
    player_name: String,
    selected_preset: String,
    discovery_url: String,
    room_name: String,
    room_password: String,
    room_max_players: i32,
    browser_search: String,
    join_password: String,
    hide_full_rooms: bool,
    host_port: String,
    connect_addr: String,
    chat_input: String,
    last_error: Option<String>,
    profile_notice: Option<String>,
    vibe_slider: VibeSliderState,
}

impl Default for PluginUiState {
    fn default() -> Self {
        Self {
            active_subtab: SUBTAB_CONNECT,
            profile_synced: false,
            last_synced_preset: String::new(),
            player_name: "Player".to_string(),
            selected_preset: DEFAULT_PRESET.to_string(),
            discovery_url: DEFAULT_DISCOVERY_URL.to_string(),
            room_name: DEFAULT_ROOM_NAME.to_string(),
            room_password: String::new(),
            room_max_players: i32::from(DEFAULT_MAX_PLAYERS),
            browser_search: String::new(),
            join_password: String::new(),
            hide_full_rooms: false,
            host_port: "0".to_string(),
            connect_addr: format!("127.0.0.1:{DEFAULT_PORT}"),
            chat_input: String::new(),
            last_error: None,
            profile_notice: None,
            vibe_slider: VibeSliderState::default(),
        }
    }
}

fn clean_player_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "Player".to_string()
    } else {
        trimmed.to_string()
    }
}

fn connection_banner(snap: &MpUiSnapshot) -> (String, Color32) {
    if snap.migrating_host {
        return (
            format!(
                "Status: MIGRATING HOST (Epoch #{})...",
                snap.host_epoch.saturating_add(1)
            ),
            Color32::rgb(255, 200, 90),
        );
    }
    match snap.mode {
        NetMode::Offline => ("Status: OFFLINE".to_string(), Color32::rgb(165, 170, 180)),
        NetMode::Host => {
            if snap.snapshot_progress.is_some() {
                (
                    "Status: HOSTING (Syncing Snapshot)".to_string(),
                    Color32::rgb(255, 200, 90),
                )
            } else if let Some(rid) = snap.active_room_id {
                (
                    format!(
                        "Status: HOSTING (Relay Room #{rid} · Epoch #{})",
                        snap.host_epoch
                    ),
                    Color32::rgb(95, 220, 120),
                )
            } else {
                (
                    "Status: HOSTING (Direct Listen-Server)".to_string(),
                    Color32::rgb(95, 220, 120),
                )
            }
        }
        NetMode::Client => {
            if snap.local_peer_id == 0 {
                (
                    "Status: CONNECTING...".to_string(),
                    Color32::rgb(255, 205, 95),
                )
            } else if snap.snapshot_progress.is_some()
                || snap.snapshot_status.contains("snapshot")
                || snap.snapshot_status.contains("Loading Host world")
            {
                (
                    "Status: SYNCING SNAPSHOT".to_string(),
                    Color32::rgb(255, 195, 85),
                )
            } else if let Some(rid) = snap.active_room_id {
                (
                    format!(
                        "Status: ONLINE (Relay Room #{rid} · Epoch #{} · Host #{})",
                        snap.host_epoch, snap.host_peer_id
                    ),
                    Color32::rgb(95, 185, 255),
                )
            } else {
                (
                    "Status: ONLINE (Client)".to_string(),
                    Color32::rgb(95, 185, 255),
                )
            }
        }
    }
}

pub(crate) fn active_disconnect_button_label(snap: &MpUiSnapshot) -> Option<&'static str> {
    match snap.mode {
        NetMode::Offline => None,
        NetMode::Host => Some("Stop Hosting"),
        NetMode::Client if snap.active_room_id.is_some() => Some("Leave Room"),
        NetMode::Client => Some("Disconnect"),
    }
}

fn ping_color(ping_ms: f32) -> Color32 {
    if ping_ms < 60.0 {
        Color32::rgb(95, 220, 120)
    } else if ping_ms < 120.0 {
        Color32::rgb(255, 205, 90)
    } else {
        Color32::rgb(255, 105, 105)
    }
}

fn room_status_color(status: RoomStatus) -> Color32 {
    match status {
        RoomStatus::Open => Color32::rgb(95, 220, 120),
        RoomStatus::Loading => Color32::rgb(255, 195, 85),
        RoomStatus::Full => Color32::rgb(160, 165, 175),
    }
}

fn draw_create_room_panel(ui: &mut Ui<'_>, snap: &MpUiSnapshot, state: &mut PluginUiState) {
    let _ = ui.text_edit("Room Name:", &mut state.room_name);
    let _ = ui.text_edit("Password:", &mut state.room_password);
    let _ = ui.slider_i32("Max Players:", &mut state.room_max_players, 2..=8);
    state.room_max_players = state.room_max_players.clamp(2, 8);

    if snap.mode == NetMode::Host && snap.active_room_id.is_some() {
        if ui.button("Stop Relay Room") {
            crate::send_command(MpCommand::Disconnect);
            state.last_error = None;
        }
    } else if !snap.in_playable_world {
        ui.colored_label(
            Color32::rgb(185, 175, 130),
            "Load a save / enter a level to host a room.",
        );
    } else if ui.button("Host Room (Relay)") {
        let room_name = state.room_name.trim().to_string();
        let password = {
            let p = state.room_password.trim();
            if p.is_empty() {
                None
            } else {
                Some(p.to_string())
            }
        };
        let player_name = clean_player_name(&state.player_name);
        crate::send_command(MpCommand::HostRelayRoom {
            room_name: if room_name.is_empty() {
                DEFAULT_ROOM_NAME.to_string()
            } else {
                room_name
            },
            password,
            max_players: state.room_max_players.clamp(2, 8) as u8,
            player_name,
        });
        state.last_error = None;
    }
}

fn draw_room_card(
    ui: &mut Ui<'_>,
    room: &RoomSummary,
    ping_ms: Option<f32>,
    active_room_id: Option<u16>,
    mode: NetMode,
    player_name: &str,
    join_password: &str,
) {
    let lock_prefix = if room.has_password { "[Locked] " } else { "" };
    ui.heading(&format!("{lock_prefix}{}", room.name));

    let ping_str = ping_ms
        .map(|ms| format!(" · {ms:.0} ms"))
        .unwrap_or_default();
    ui.colored_label(
        room_status_color(room.status),
        &format!(
            "● {} · {}/{} players{}",
            room.status.as_label(),
            room.player_count,
            room.max_players,
            ping_str
        ),
    );

    let preview: String = if room.players.is_empty() {
        "Players: -".to_string()
    } else {
        let names: Vec<String> = room
            .players
            .iter()
            .take(4)
            .map(|p| {
                if p.is_host {
                    format!("{} [Host]", p.name)
                } else {
                    p.name.clone()
                }
            })
            .collect();
        format!("Players: {}", names.join(", "))
    };
    ui.label(&preview);

    if room.players.len() > 1 {
        let roster_title = format!(
            "Player list ({})##room_roster_{}",
            room.players.len(),
            room.room_id
        );
        ui.collapsing(&roster_title, false, |ui| {
            if room.players.is_empty() {
                ui.colored_label(Color32::rgb(160, 165, 175), "  (no players reported)");
                return;
            }
            for p in &room.players {
                let host_badge = if p.is_host { " [Host]" } else { "" };
                ui.label(&format!("  • {} ({}){}", p.name, p.preset, host_badge));
            }
        });
    }

    let already_in = active_room_id == Some(room.room_id);
    if already_in {
        ui.colored_label(Color32::rgb(95, 220, 120), "Connected");
        let leave_label = if mode == NetMode::Host {
            "Stop Hosting"
        } else {
            "Leave Room"
        };
        if ui.button_id(leave_label, &format!("room_leave_{}", room.room_id)) {
            crate::send_command(MpCommand::Disconnect);
        }
    } else if room.status != RoomStatus::Full
        && ui.button_id("Join", &format!("room_{}", room.room_id))
    {
        let pw = {
            let t = join_password.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        };
        crate::send_command(MpCommand::JoinRelayRoom {
            room_id: room.room_id,
            password: pw,
            player_name: clean_player_name(player_name),
        });
    }
}

fn draw_host_row(
    ui: &mut Ui<'_>,
    state: &mut PluginUiState,
    is_hosting: bool,
    in_playable_world: bool,
) {
    let _ = ui.text_edit("Port", &mut state.host_port);
    if is_hosting {
        if ui.button("Stop Host") {
            crate::send_command(MpCommand::Disconnect);
            state.last_error = None;
        }
    } else if !in_playable_world {
        ui.colored_label(
            Color32::rgb(185, 175, 130),
            "Load a save / enter a level to host a room.",
        );
    } else if ui.button("Start Host") {
        match state.host_port.trim().parse::<u16>() {
            Ok(port) => {
                let name = clean_player_name(&state.player_name);
                crate::send_command(MpCommand::StartHost { port, name });
                state.last_error = None;
            }
            Err(_) => {
                state.last_error = Some("Invalid host port (expected 0..=65535)".to_string());
            }
        }
    }
}

fn draw_connect_row(ui: &mut Ui<'_>, state: &mut PluginUiState) {
    let _ = ui.text_edit("Server", &mut state.connect_addr);
    if ui.button("Connect") {
        match state.connect_addr.trim().parse::<SocketAddr>() {
            Ok(addr) => {
                let name = clean_player_name(&state.player_name);
                crate::send_command(MpCommand::Connect { addr, name });
                state.last_error = None;
            }
            Err(_) => {
                state.last_error =
                    Some("Invalid address (expected e.g. 127.0.0.1:7777)".to_string());
            }
        }
    }
    if ui.button("Disconnect") {
        crate::send_command(MpCommand::Disconnect);
        state.last_error = None;
    }
}

fn draw_connect_subtab(ui: &mut Ui<'_>, snap: &MpUiSnapshot, state: &mut PluginUiState) {
    // Signal background DiscoveryWorker that the Servers/Connect browser is actively open
    // (auto-polls GET /v1/rooms + UDP ping every 3.5s while visible, 0 B/s when closed).
    mark_browser_visible();

    // 0. Always-visible connection banner + Leave Room / Stop Hosting / Disconnect button (#385).
    ui.horizontal(|ui| {
        let (banner_text, banner_color) = connection_banner(snap);
        ui.colored_label(banner_color, &banner_text);
        if let Some(label) = active_disconnect_button_label(snap)
            && ui.button(label)
        {
            crate::send_command(MpCommand::Disconnect);
            state.last_error = None;
        }
    });
    ui.separator();

    // 1. Host a Room (Relay)
    ui.collapsing("Host a Room (Relay)", true, |ui| {
        draw_create_room_panel(ui, snap, state);
    });

    ui.separator();

    // 2. Server Browser (auto-polling every 3.5s while visible)
    let query_lower = state.browser_search.trim().to_ascii_lowercase();
    let filtered_rooms: Vec<&RoomSummary> = snap
        .browser_rooms
        .iter()
        .filter(|r| !state.hide_full_rooms || r.status != RoomStatus::Full)
        .filter(|r| {
            query_lower.is_empty()
                || r.name.to_ascii_lowercase().contains(&query_lower)
                || r.players
                    .iter()
                    .any(|p| p.name.to_ascii_lowercase().contains(&query_lower))
        })
        .collect();

    ui.heading(&format!(
        "Servers ({}) · Auto-refresh 3.5s",
        filtered_rooms.len()
    ));
    ui.horizontal(|ui| {
        let _ = ui.text_edit("Search:", &mut state.browser_search);
        let _ = ui.checkbox("Hide Full", &mut state.hide_full_rooms);
        if ui.button("Refresh") {
            crate::send_command(MpCommand::RefreshServerBrowser);
        }
        if let Some(ms) = snap.browser_ping_ms {
            ui.colored_label(ping_color(ms), &format!("{ms:.0} ms"));
        }
    });

    if filtered_rooms.iter().any(|r| r.has_password) {
        let _ = ui.text_edit("Join Password:", &mut state.join_password);
    }

    if let Some(err) = &snap.browser_error {
        ui.colored_label(Color32::rgb(255, 115, 115), &format!("Discovery: {err}"));
    }

    if filtered_rooms.is_empty() {
        ui.colored_label(
            Color32::rgb(160, 165, 175),
            "No active rooms found. Click Host Room (Relay) or Refresh.",
        );
    } else {
        let player_name = state.player_name.clone();
        let join_password = state.join_password.clone();
        ui.columns(2, |col_idx, ui| {
            for (idx, &room) in filtered_rooms.iter().enumerate() {
                if idx % 2 != col_idx {
                    continue;
                }
                ui.card(|ui| {
                    draw_room_card(
                        ui,
                        room,
                        snap.browser_ping_ms,
                        snap.active_room_id,
                        snap.mode,
                        &player_name,
                        &join_password,
                    );
                });
            }
        });
    }

    ui.separator();

    // 3. Collapsible Advanced: Discovery URL override + Direct IP / LAN hosting & connect
    let adv_default_open = snap.mode != NetMode::Offline && snap.active_room_id.is_none();
    let is_hosting = snap.mode == NetMode::Host;
    let in_playable_world = snap.in_playable_world;
    ui.collapsing(
        "Advanced: Discovery Server & Direct IP / LAN",
        adv_default_open,
        |ui| {
            ui.horizontal(|ui| {
                let _ = ui.text_edit("Discovery URL:", &mut state.discovery_url);
                if ui.button("Save URL") {
                    let url = state.discovery_url.trim().to_string();
                    if !url.is_empty() {
                        crate::send_command(MpCommand::SetDiscoveryUrl(url));
                    }
                }
            });

            ui.separator();
            ui.heading("Host");
            ui.colored_label(
                Color32::rgb(160, 170, 185),
                "Direct IP / LAN (Port 0 = auto random free port 30000-59999)",
            );
            ui.horizontal(|ui| draw_host_row(ui, state, is_hosting, in_playable_world));

            ui.heading("Connect");
            ui.horizontal(|ui| draw_connect_row(ui, state));
        },
    );

    if let Some(err) = &state.last_error {
        ui.colored_label(Color32::rgb(255, 95, 95), err);
    }

    ui.separator();

    let (banner_text, banner_color) = connection_banner(snap);
    ui.colored_label(banner_color, &banner_text);

    if let Some((done, total)) = snap.snapshot_progress {
        let frac = if total > 0 {
            (done as f32) / (total as f32)
        } else {
            0.0
        };
        let overlay = if snap.snapshot_status.is_empty() {
            format!("Snapshot {done}/{total}")
        } else {
            snap.snapshot_status.clone()
        };
        ui.progress_bar(frac.clamp(0.0, 1.0), Some(&overlay));
    } else if !snap.snapshot_status.is_empty() {
        ui.colored_label(Color32::rgb(130, 225, 185), &snap.snapshot_status);
    }

    let bound_text = snap
        .bound_addr
        .map(|a| format!(" | Addr: {a}"))
        .unwrap_or_default();
    ui.label(&format!(
        "Local Peer: #{} | Peers: {} | Scene: {} | Hooks: {}{}",
        snap.local_peer_id,
        snap.peers.len(),
        snap.local_scene_handle,
        if snap.hooks_installed {
            "OK"
        } else {
            "Pending"
        },
        bound_text,
    ));

    if snap.loading_barrier_active {
        ui.colored_label(
            Color32::rgb(255, 190, 80),
            &format!(
                "Loading Barrier: ACTIVE (pending peers: {:?})",
                snap.loading_pending_peers
            ),
        );
    } else {
        ui.label("Loading Barrier: Idle");
    }

    ui.label(&format!(
        "TX: {} pkts ({:.1} KiB) | RX: {} pkts ({:.1} KiB) | Stale Ch0: {}",
        snap.counters.tx_packets,
        (snap.counters.tx_bytes as f64) / 1024.0,
        snap.counters.rx_packets,
        (snap.counters.rx_bytes as f64) / 1024.0,
        snap.counters.dropped_stale_ch0,
    ));
}

fn draw_character_subtab(ui: &mut Ui<'_>, snap: &MpUiSnapshot, state: &mut PluginUiState) {
    ui.heading("Player Profile & Character Preset");
    let _ = ui.text_edit("Player Name:", &mut state.player_name);

    let uid_display = if snap.local_uid.is_empty() {
        "(uninitialized)".to_string()
    } else {
        snap.local_uid.clone()
    };
    ui.colored_label(
        Color32::rgb(160, 175, 195),
        &format!("Player UID: {uid_display}"),
    );

    ui.separator();

    if snap.in_playable_world {
        ui.label(&format!("Character Preset: {}", snap.local_preset));
        ui.colored_label(
            Color32::rgb(185, 175, 130),
            "Character preset can only be changed in the Main Menu.",
        );
    } else {
        let fallback_presets: Vec<String>;
        let preset_list: &[String] = if snap.available_presets.is_empty() {
            fallback_presets = DEFAULT_CHARACTER_PRESETS
                .iter()
                .map(|s| (*s).to_string())
                .collect();
            &fallback_presets
        } else {
            &snap.available_presets
        };
        if !preset_list.is_empty() {
            let mut idx = preset_list
                .iter()
                .position(|p| p.eq_ignore_ascii_case(&state.selected_preset))
                .unwrap_or(0);
            if ui.combo_box("Character Preset:", &mut idx, preset_list)
                && let Some(chosen) = preset_list.get(idx)
            {
                state.selected_preset = chosen.clone();
                state.profile_notice = None;
            }
        }
    }

    ui.separator();

    if ui.button("Save Profile") {
        let player_name = clean_player_name(&state.player_name);
        let preset = if snap.in_playable_world {
            snap.local_preset.clone()
        } else {
            state.selected_preset.clone()
        };
        crate::send_command(MpCommand::SaveProfile {
            player_name: player_name.clone(),
            preset: preset.clone(),
        });
        state.profile_notice = Some(format!("Saved profile ({player_name} / {preset})"));
    }

    if let Some(notice) = &state.profile_notice {
        ui.colored_label(Color32::rgb(115, 225, 145), notice);
    }
}

fn draw_chat_subtab(ui: &mut Ui<'_>, snap: &MpUiSnapshot, state: &mut PluginUiState) {
    ui.heading("Chat & Multiplayer Events");
    ui.horizontal(|ui| {
        let _ = ui.text_edit("Message:", &mut state.chat_input);
        if ui.button("Send") {
            let msg = state.chat_input.trim().to_string();
            if !msg.is_empty() {
                crate::send_command(MpCommand::SendChat(msg));
                state.chat_input.clear();
            }
        }
    });

    ui.separator();

    let start = snap.recent_log.len().saturating_sub(MAX_RECENT_LOG_LINES);
    if snap.recent_log.is_empty() {
        ui.colored_label(Color32::rgb(160, 165, 175), "No chat or events yet.");
        return;
    }
    for entry in &snap.recent_log[start..] {
        if entry.kind == LogKind::Chat {
            let (line, line_rgb) = format_chat_entry(entry.sender.as_deref(), &entry.text);
            ui.colored_label(rgb(line_rgb), &line);
            continue;
        }
        let color = match entry.kind {
            LogKind::Door | LogKind::Elevator => Color32::rgb(130, 215, 255),
            LogKind::Teleport => Color32::rgb(190, 150, 255),
            LogKind::Ownership => Color32::rgb(245, 215, 110),
            LogKind::Error => Color32::rgb(255, 95, 95),
            LogKind::Chat | LogKind::System => Color32::rgb(165, 175, 190),
        };
        let line = entry
            .sender
            .as_deref()
            .map_or_else(|| entry.text.clone(), |s| format!("[{s}] {}", entry.text));
        ui.colored_label(color, &line);
    }
}

pub(crate) fn draw_multiplayer_tab_inner(
    ui: &mut Ui<'_>,
    snap: &MpUiSnapshot,
    state: &mut PluginUiState,
) {
    if !state.profile_synced {
        if !snap.local_name.trim().is_empty() {
            state.player_name = snap.local_name.clone();
        }
        if !snap.local_preset.trim().is_empty() {
            state.selected_preset = snap.local_preset.clone();
            state.last_synced_preset = snap.local_preset.clone();
        }
        if !snap.discovery_url.trim().is_empty() {
            state.discovery_url = snap.discovery_url.clone();
        }
        if !snap.default_room_name.trim().is_empty() {
            state.room_name = snap.default_room_name.clone();
        }
        if (2..=8).contains(&snap.default_max_players) {
            state.room_max_players = i32::from(snap.default_max_players);
        }
        if !snap.last_direct_addr.trim().is_empty() {
            state.connect_addr = snap.last_direct_addr.clone();
        }
        state.profile_synced = true;
    } else if !snap.local_preset.trim().is_empty()
        && !snap
            .local_preset
            .eq_ignore_ascii_case(state.last_synced_preset.trim())
    {
        // Keep the combo synchronized when connect-time auto-preset selection updates the profile.
        state.selected_preset = snap.local_preset.clone();
        state.last_synced_preset = snap.local_preset.clone();
    }

    ui.horizontal(|ui| {
        for (idx, &title) in SUBTAB_NAMES.iter().enumerate() {
            if ui.selectable_tab(title, state.active_subtab == idx) {
                state.active_subtab = idx;
            }
        }
    });
    ui.separator();

    match state.active_subtab {
        SUBTAB_PLAYERS => {
            crate::plugin::ui_players::draw_players_subtab(ui, snap, &mut state.vibe_slider);
        }
        SUBTAB_CHARACTER => draw_character_subtab(ui, snap, state),
        SUBTAB_CHAT => draw_chat_subtab(ui, snap, state),
        _ => {
            state.active_subtab = SUBTAB_CONNECT;
            draw_connect_subtab(ui, snap, state);
        }
    }
}
