//! Immediate-mode 4-subtab F9 UI for `Mods/multiplayer.dll` via `fots-abi::UiApi`.

use crate::chat_rp::{classify_rp_line, is_preformatted_rp_line};
use crate::discovery::{RoomStatus, RoomSummary, mark_browser_visible};
use crate::plugin::to_cstring;
use crate::profile::{
    DEFAULT_CHARACTER_PRESETS, DEFAULT_DISCOVERY_URL, DEFAULT_MAX_PLAYERS, DEFAULT_PRESET,
    DEFAULT_ROOM_NAME,
};
use crate::protocol::DEFAULT_PORT;
use crate::ui_state::{LogKind, MpCommand, MpUiSnapshot, NetMode};
use core::ffi::{c_char, c_void};
use fots_modloader_abi::UiApi;
use fots_modloader_sdk::safety::guard_ffi;
use std::ffi::CString;
use std::net::SocketAddr;
use std::sync::{Mutex, OnceLock};

pub(crate) const SUBTAB_CONNECT: usize = 0;
pub(crate) const SUBTAB_PLAYERS: usize = 1;
pub(crate) const SUBTAB_CHARACTER: usize = 2;
pub(crate) const SUBTAB_CHAT: usize = 3;
const SUBTAB_NAMES: [&str; 4] = ["Connect", "Players", "Character", "Chat"];

const MAX_RECENT_LOG_LINES: usize = 24;
pub(crate) const CHAT_ACTION_RGB: (u8, u8, u8) = (230, 118, 255);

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
        let (_, rgb) = classify_rp_line(text);
        return (text.to_string(), rgb);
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
    let (_, rgb) = classify_rp_line(&line);
    (line, rgb)
}

/// Return the longest valid UTF-8 prefix of `bytes` so a host `text_input` buffer cut mid-codepoint
/// on multi-byte characters (e.g. Cyrillic) never silently collapses the entire input to `""`.
pub(crate) fn utf8_valid_prefix(bytes: &[u8]) -> &str {
    match core::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(err) => core::str::from_utf8(&bytes[..err.valid_up_to()]).unwrap_or(""),
    }
}

pub(crate) struct TextBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> TextBuf<N> {
    pub(crate) fn from_str(initial: &str) -> Self {
        let mut out = Self {
            buf: [0u8; N],
            len: 0,
        };
        out.set(initial);
        out
    }

    pub(crate) fn set(&mut self, value: &str) {
        let max_bytes = N.saturating_sub(1);
        let mut copy_len = value.len().min(max_bytes);
        while copy_len > 0 && !value.is_char_boundary(copy_len) {
            copy_len -= 1;
        }
        self.buf[..copy_len].copy_from_slice(&value.as_bytes()[..copy_len]);
        if N > 0 {
            self.buf[copy_len] = 0;
        }
        self.len = copy_len;
    }

    fn clear(&mut self) {
        if N > 0 {
            self.buf[0] = 0;
        }
        self.len = 0;
    }

    pub(crate) fn as_str(&self) -> &str {
        let end = self.len.min(N.saturating_sub(1));
        utf8_valid_prefix(&self.buf[..end])
    }

    unsafe fn draw(&mut self, ui: *mut c_void, api: &UiApi, label: &str) -> bool {
        unsafe {
            let clabel = to_cstring(label);
            (api.text_input)(
                ui,
                clabel.as_ptr(),
                self.buf.as_mut_ptr(),
                N,
                &mut self.len as *mut usize,
            ) != 0
        }
    }
}

pub(crate) struct PluginUiState {
    pub(crate) active_subtab: usize,
    profile_synced: bool,
    last_synced_preset: String,
    player_name: TextBuf<64>,
    selected_preset: String,
    discovery_url: TextBuf<128>,
    room_name: TextBuf<64>,
    room_password: TextBuf<64>,
    room_max_players: i32,
    browser_search: TextBuf<64>,
    join_password: TextBuf<64>,
    hide_full_rooms: bool,
    host_port: TextBuf<16>,
    connect_addr: TextBuf<64>,
    chat_input: TextBuf<256>,
    last_error: Option<String>,
    profile_notice: Option<String>,
}

impl Default for PluginUiState {
    fn default() -> Self {
        Self {
            active_subtab: SUBTAB_CONNECT,
            profile_synced: false,
            last_synced_preset: String::new(),
            player_name: TextBuf::from_str("Player"),
            selected_preset: DEFAULT_PRESET.to_string(),
            discovery_url: TextBuf::from_str(DEFAULT_DISCOVERY_URL),
            room_name: TextBuf::from_str(DEFAULT_ROOM_NAME),
            room_password: TextBuf::from_str(""),
            room_max_players: i32::from(DEFAULT_MAX_PLAYERS),
            browser_search: TextBuf::from_str(""),
            join_password: TextBuf::from_str(""),
            hide_full_rooms: false,
            host_port: TextBuf::from_str("0"),
            connect_addr: TextBuf::from_str(&format!("127.0.0.1:{DEFAULT_PORT}")),
            chat_input: TextBuf::from_str(""),
            last_error: None,
            profile_notice: None,
        }
    }
}

static UI_STATE: OnceLock<Mutex<PluginUiState>> = OnceLock::new();

fn ui_state() -> &'static Mutex<PluginUiState> {
    UI_STATE.get_or_init(|| Mutex::new(PluginUiState::default()))
}

fn clean_player_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "Player".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) unsafe fn ui_heading(ui: *mut c_void, api: &UiApi, text: &str) {
    unsafe {
        let s = to_cstring(text);
        (api.heading)(ui, s.as_ptr());
    }
}

pub(crate) unsafe fn ui_label(ui: *mut c_void, api: &UiApi, text: &str) {
    unsafe {
        let s = to_cstring(text);
        (api.label)(ui, s.as_ptr());
    }
}

pub(crate) unsafe fn ui_colored_label(ui: *mut c_void, api: &UiApi, rgb: (u8, u8, u8), text: &str) {
    unsafe {
        let s = to_cstring(text);
        (api.colored_label)(ui, rgb.0, rgb.1, rgb.2, s.as_ptr());
    }
}

pub(crate) unsafe fn ui_button(ui: *mut c_void, api: &UiApi, text: &str) -> bool {
    unsafe {
        let s = to_cstring(text);
        (api.button)(ui, s.as_ptr()) != 0
    }
}

unsafe fn ui_progress_bar(ui: *mut c_void, api: &UiApi, fraction: f32, overlay: &str) {
    unsafe {
        let s = to_cstring(overlay);
        (api.progress_bar)(ui, fraction.clamp(0.0, 1.0), s.as_ptr());
    }
}

pub(crate) unsafe extern "C" fn draw_multiplayer_tab(
    ui: *mut c_void,
    api: *const UiApi,
    _user_data: *mut c_void,
) {
    unsafe {
        guard_ffi("mp_draw_tab", (), || {
            if ui.is_null() || api.is_null() {
                return;
            }
            let api_ref = &*api;
            let snap = crate::ui_snapshot();
            let mut state = ui_state().lock().unwrap_or_else(|e| e.into_inner());
            draw_multiplayer_tab_inner(ui, api_ref, &snap, &mut state);
        });
    }
}

unsafe extern "C" fn draw_subtab_bar(ui: *mut c_void, api: *const UiApi, user_data: *mut c_void) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let state = &mut *(user_data as *mut PluginUiState);
        for (idx, &title) in SUBTAB_NAMES.iter().enumerate() {
            let ctitle = to_cstring(title);
            let selected = u8::from(state.active_subtab == idx);
            if (api.selectable_tab)(ui, ctitle.as_ptr(), selected) != 0 {
                state.active_subtab = idx;
            }
        }
    }
}

struct HostRowCtx<'a> {
    state: &'a mut PluginUiState,
    is_hosting: bool,
    in_playable_world: bool,
}

unsafe extern "C" fn draw_host_row(ui: *mut c_void, api: *const UiApi, user_data: *mut c_void) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let ctx = &mut *(user_data as *mut HostRowCtx<'_>);
        let _ = ctx.state.host_port.draw(ui, api, "Port");
        if ctx.is_hosting {
            if ui_button(ui, api, "Stop Host") {
                crate::send_command(MpCommand::Disconnect);
                ctx.state.last_error = None;
            }
        } else if !ctx.in_playable_world {
            ui_colored_label(
                ui,
                api,
                (185, 175, 130),
                "Load a save / enter a level to host a room.",
            );
        } else if ui_button(ui, api, "Start Host") {
            match ctx.state.host_port.as_str().trim().parse::<u16>() {
                Ok(port) => {
                    let name = clean_player_name(ctx.state.player_name.as_str());
                    crate::send_command(MpCommand::StartHost { port, name });
                    ctx.state.last_error = None;
                }
                Err(_) => {
                    ctx.state.last_error =
                        Some("Invalid host port (expected 0..=65535)".to_string());
                }
            }
        }
    }
}

unsafe extern "C" fn draw_connect_row(ui: *mut c_void, api: *const UiApi, user_data: *mut c_void) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let state = &mut *(user_data as *mut PluginUiState);
        let _ = state.connect_addr.draw(ui, api, "Server");
        if ui_button(ui, api, "Connect") {
            match state.connect_addr.as_str().trim().parse::<SocketAddr>() {
                Ok(addr) => {
                    let name = clean_player_name(state.player_name.as_str());
                    crate::send_command(MpCommand::Connect { addr, name });
                    state.last_error = None;
                }
                Err(_) => {
                    state.last_error =
                        Some("Invalid address (expected e.g. 127.0.0.1:7777)".to_string());
                }
            }
        }
        if ui_button(ui, api, "Disconnect") {
            crate::send_command(MpCommand::Disconnect);
            state.last_error = None;
        }
    }
}

unsafe extern "C" fn draw_chat_row(ui: *mut c_void, api: *const UiApi, user_data: *mut c_void) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let state = &mut *(user_data as *mut PluginUiState);
        let _ = state.chat_input.draw(ui, api, "Message:");
        if ui_button(ui, api, "Send") {
            let msg = state.chat_input.as_str().trim().to_string();
            if !msg.is_empty() {
                crate::send_command(MpCommand::SendChat(msg));
                state.chat_input.clear();
            }
        }
    }
}

fn connection_banner(snap: &MpUiSnapshot) -> (String, (u8, u8, u8)) {
    if snap.migrating_host {
        return (
            format!(
                "Status: MIGRATING HOST (Epoch #{})...",
                snap.host_epoch.saturating_add(1)
            ),
            (255, 200, 90),
        );
    }
    match snap.mode {
        NetMode::Offline => ("Status: OFFLINE".to_string(), (165, 170, 180)),
        NetMode::Host => {
            if snap.snapshot_progress.is_some() {
                (
                    "Status: HOSTING (Syncing Snapshot)".to_string(),
                    (255, 200, 90),
                )
            } else if let Some(rid) = snap.active_room_id {
                (
                    format!(
                        "Status: HOSTING (Relay Room #{rid} · Epoch #{})",
                        snap.host_epoch
                    ),
                    (95, 220, 120),
                )
            } else {
                (
                    "Status: HOSTING (Direct Listen-Server)".to_string(),
                    (95, 220, 120),
                )
            }
        }
        NetMode::Client => {
            if snap.local_peer_id == 0 {
                ("Status: CONNECTING...".to_string(), (255, 205, 95))
            } else if snap.snapshot_progress.is_some()
                || snap.snapshot_status.contains("snapshot")
                || snap.snapshot_status.contains("Loading Host world")
            {
                ("Status: SYNCING SNAPSHOT".to_string(), (255, 195, 85))
            } else if let Some(rid) = snap.active_room_id {
                (
                    format!(
                        "Status: ONLINE (Relay Room #{rid} · Epoch #{} · Host #{})",
                        snap.host_epoch, snap.host_peer_id
                    ),
                    (95, 185, 255),
                )
            } else {
                ("Status: ONLINE (Client)".to_string(), (95, 185, 255))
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

struct SessionHeaderCtx<'a> {
    snap: &'a MpUiSnapshot,
    state: &'a mut PluginUiState,
}

unsafe extern "C" fn draw_session_header_cb(
    ui: *mut c_void,
    api: *const UiApi,
    user_data: *mut c_void,
) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let ctx = &mut *(user_data as *mut SessionHeaderCtx<'_>);
        let (banner_text, banner_rgb) = connection_banner(ctx.snap);
        ui_colored_label(ui, api, banner_rgb, &banner_text);
        if let Some(label) = active_disconnect_button_label(ctx.snap)
            && ui_button(ui, api, label)
        {
            crate::send_command(MpCommand::Disconnect);
            ctx.state.last_error = None;
        }
    }
}

fn ping_rgb(ping_ms: f32) -> (u8, u8, u8) {
    if ping_ms < 60.0 {
        (95, 220, 120)
    } else if ping_ms < 120.0 {
        (255, 205, 90)
    } else {
        (255, 105, 105)
    }
}

fn room_status_rgb(status: RoomStatus) -> (u8, u8, u8) {
    match status {
        RoomStatus::Open => (95, 220, 120),
        RoomStatus::Loading => (255, 195, 85),
        RoomStatus::Full => (160, 165, 175),
    }
}

struct CreateRoomCtx<'a> {
    state: &'a mut PluginUiState,
    snap: &'a MpUiSnapshot,
}

unsafe extern "C" fn draw_create_room_panel(
    ui: *mut c_void,
    api: &UiApi,
    ctx: &mut CreateRoomCtx<'_>,
) {
    unsafe {
        let _ = ctx.state.room_name.draw(ui, api, "Room Name:");
        let _ = ctx.state.room_password.draw(ui, api, "Password:");
        let slider_lbl = to_cstring("Max Players:");
        let _ = (api.slider_i32)(
            ui,
            slider_lbl.as_ptr(),
            &mut ctx.state.room_max_players as *mut i32,
            2,
            8,
        );
        ctx.state.room_max_players = ctx.state.room_max_players.clamp(2, 8);
        if ctx.snap.mode == NetMode::Host && ctx.snap.active_room_id.is_some() {
            if ui_button(ui, api, "Stop Relay Room") {
                crate::send_command(MpCommand::Disconnect);
                ctx.state.last_error = None;
            }
        } else if !ctx.snap.in_playable_world {
            ui_colored_label(
                ui,
                api,
                (185, 175, 130),
                "Load a save / enter a level to host a room.",
            );
        } else if ui_button(ui, api, "Host Room (Relay)") {
            let room_name = ctx.state.room_name.as_str().trim().to_string();
            let password = {
                let p = ctx.state.room_password.as_str().trim();
                if p.is_empty() {
                    None
                } else {
                    Some(p.to_string())
                }
            };
            let player_name = clean_player_name(ctx.state.player_name.as_str());
            crate::send_command(MpCommand::HostRelayRoom {
                room_name: if room_name.is_empty() {
                    DEFAULT_ROOM_NAME.to_string()
                } else {
                    room_name
                },
                password,
                max_players: ctx.state.room_max_players.clamp(2, 8) as u8,
                player_name,
            });
            ctx.state.last_error = None;
        }
    }
}

unsafe extern "C" fn draw_create_room_cb(
    ui: *mut c_void,
    api: *const UiApi,
    user_data: *mut c_void,
) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        draw_create_room_panel(ui, &*api, &mut *(user_data as *mut CreateRoomCtx<'_>));
    }
}

struct BrowserToolbarCtx<'a> {
    state: &'a mut PluginUiState,
    ping_ms: Option<f32>,
}

unsafe extern "C" fn draw_browser_toolbar_cb(
    ui: *mut c_void,
    api: *const UiApi,
    user_data: *mut c_void,
) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let ctx = &mut *(user_data as *mut BrowserToolbarCtx<'_>);
        let _ = ctx.state.browser_search.draw(ui, api, "Search:");
        let mut hide_full = u8::from(ctx.state.hide_full_rooms);
        let hide_lbl = to_cstring("Hide Full");
        if (api.checkbox)(ui, hide_lbl.as_ptr(), &mut hide_full as *mut u8) != 0 {
            ctx.state.hide_full_rooms = hide_full != 0;
        }
        if ui_button(ui, api, "Refresh") {
            crate::send_command(MpCommand::RefreshServerBrowser);
        }
        if let Some(ms) = ctx.ping_ms {
            ui_colored_label(ui, api, ping_rgb(ms), &format!("{ms:.0} ms"));
        }
    }
}

struct RoomCardCtx<'a> {
    room: &'a RoomSummary,
    ping_ms: Option<f32>,
    active_room_id: Option<u16>,
    mode: NetMode,
    player_name: &'a str,
    join_password: &'a str,
}

unsafe extern "C" fn draw_room_roster_cb(
    ui: *mut c_void,
    api: *const UiApi,
    user_data: *mut c_void,
) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let room = &*(user_data as *const RoomSummary);
        if room.players.is_empty() {
            ui_colored_label(ui, api, (160, 165, 175), "  (no players reported)");
            return;
        }
        for p in &room.players {
            let host_badge = if p.is_host { " [Host]" } else { "" };
            ui_label(
                ui,
                api,
                &format!("  • {} ({}){}", p.name, p.preset, host_badge),
            );
        }
    }
}

unsafe extern "C" fn draw_room_card_cb(ui: *mut c_void, api: *const UiApi, user_data: *mut c_void) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let ctx = &*(user_data as *const RoomCardCtx<'_>);
        let room = ctx.room;
        let lock_prefix = if room.has_password { "[Locked] " } else { "" };
        ui_heading(ui, api, &format!("{lock_prefix}{}", room.name));

        let ping_str = ctx
            .ping_ms
            .map(|ms| format!(" · {ms:.0} ms"))
            .unwrap_or_default();
        ui_colored_label(
            ui,
            api,
            room_status_rgb(room.status),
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
        ui_label(ui, api, &preview);

        if room.players.len() > 1 {
            let roster_lbl = to_cstring(&format!(
                "Player list ({})##room_roster_{}",
                room.players.len(),
                room.room_id
            ));
            (api.collapsing)(
                ui,
                roster_lbl.as_ptr(),
                0,
                draw_room_roster_cb,
                (room as *const RoomSummary) as *mut c_void,
            );
        }

        let already_in = ctx.active_room_id == Some(room.room_id);
        if already_in {
            ui_colored_label(ui, api, (95, 220, 120), "Connected");
            let leave_lbl = if ctx.mode == NetMode::Host {
                format!("Stop Hosting##room_leave_{}", room.room_id)
            } else {
                format!("Leave Room##room_leave_{}", room.room_id)
            };
            if ui_button(ui, api, &leave_lbl) {
                crate::send_command(MpCommand::Disconnect);
            }
        } else if room.status != RoomStatus::Full {
            let btn_lbl = format!("Join##room_{}", room.room_id);
            if ui_button(ui, api, &btn_lbl) {
                let pw = {
                    let t = ctx.join_password.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    }
                };
                crate::send_command(MpCommand::JoinRelayRoom {
                    room_id: room.room_id,
                    password: pw,
                    player_name: clean_player_name(ctx.player_name),
                });
            }
        }
    }
}

struct RoomColumnsCtx<'a> {
    rooms: &'a [&'a RoomSummary],
    ping_ms: Option<f32>,
    active_room_id: Option<u16>,
    mode: NetMode,
    player_name: String,
    join_password: String,
}

unsafe extern "C" fn draw_room_columns_cb(
    ui: *mut c_void,
    api: *const UiApi,
    col_idx: usize,
    user_data: *mut c_void,
) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let ctx = &*(user_data as *const RoomColumnsCtx<'_>);
        for (idx, &room) in ctx.rooms.iter().enumerate() {
            if idx % 2 != col_idx {
                continue;
            }
            let card_ctx = RoomCardCtx {
                room,
                ping_ms: ctx.ping_ms,
                active_room_id: ctx.active_room_id,
                mode: ctx.mode,
                player_name: &ctx.player_name,
                join_password: &ctx.join_password,
            };
            (api.card_begin)(
                ui,
                draw_room_card_cb,
                (&card_ctx as *const RoomCardCtx<'_>) as *mut c_void,
            );
        }
    }
}

struct DiscoveryUrlRowCtx<'a> {
    state: &'a mut PluginUiState,
}

unsafe extern "C" fn draw_discovery_url_row_cb(
    ui: *mut c_void,
    api: *const UiApi,
    user_data: *mut c_void,
) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let ctx = &mut *(user_data as *mut DiscoveryUrlRowCtx<'_>);
        let _ = ctx.state.discovery_url.draw(ui, api, "Discovery URL:");
        if ui_button(ui, api, "Save URL") {
            let url = ctx.state.discovery_url.as_str().trim().to_string();
            if !url.is_empty() {
                crate::send_command(MpCommand::SetDiscoveryUrl(url));
            }
        }
    }
}

struct AdvancedDirectCtx<'a> {
    state: &'a mut PluginUiState,
    is_hosting: bool,
    in_playable_world: bool,
}

unsafe extern "C" fn draw_advanced_direct_cb(
    ui: *mut c_void,
    api: *const UiApi,
    user_data: *mut c_void,
) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let ctx = &mut *(user_data as *mut AdvancedDirectCtx<'_>);

        let mut url_ctx = DiscoveryUrlRowCtx { state: ctx.state };
        (api.horizontal_begin)(
            ui,
            draw_discovery_url_row_cb,
            (&mut url_ctx as *mut DiscoveryUrlRowCtx<'_>) as *mut c_void,
        );

        (api.separator)(ui);
        ui_heading(ui, api, "Host");
        ui_colored_label(
            ui,
            api,
            (160, 170, 185),
            "Direct IP / LAN (Port 0 = auto random free port 30000-59999)",
        );
        {
            let mut host_ctx = HostRowCtx {
                state: ctx.state,
                is_hosting: ctx.is_hosting,
                in_playable_world: ctx.in_playable_world,
            };
            (api.horizontal_begin)(
                ui,
                draw_host_row,
                (&mut host_ctx as *mut HostRowCtx<'_>) as *mut c_void,
            );
        }

        ui_heading(ui, api, "Connect");
        let state_ptr = (ctx.state as *mut PluginUiState) as *mut c_void;
        (api.horizontal_begin)(ui, draw_connect_row, state_ptr);
    }
}

unsafe fn draw_connect_subtab(
    ui: *mut c_void,
    api: &UiApi,
    snap: &MpUiSnapshot,
    state: &mut PluginUiState,
) {
    unsafe {
        // Signal background DiscoveryWorker that the Servers/Connect browser is actively open
        // (auto-polls GET /v1/rooms + UDP ping every 3.5s while visible, 0 B/s when closed).
        mark_browser_visible();

        // 0. Always-visible connection banner + Leave Room / Stop Hosting / Disconnect button (#385).
        {
            let mut hdr_ctx = SessionHeaderCtx { snap, state };
            (api.horizontal_begin)(
                ui,
                draw_session_header_cb,
                (&mut hdr_ctx as *mut SessionHeaderCtx<'_>) as *mut c_void,
            );
        }
        (api.separator)(ui);

        // 1. Host a Room (Relay)
        let create_title = to_cstring("Host a Room (Relay)");
        {
            let mut create_ctx = CreateRoomCtx { state, snap };
            (api.collapsing)(
                ui,
                create_title.as_ptr(),
                1,
                draw_create_room_cb,
                (&mut create_ctx as *mut CreateRoomCtx<'_>) as *mut c_void,
            );
        }

        (api.separator)(ui);

        // 2. Server Browser (auto-polling every 3.5s while visible)
        let query_lower = state.browser_search.as_str().trim().to_ascii_lowercase();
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

        ui_heading(
            ui,
            api,
            &format!("Servers ({}) · Auto-refresh 3.5s", filtered_rooms.len()),
        );
        {
            let mut tb_ctx = BrowserToolbarCtx {
                state,
                ping_ms: snap.browser_ping_ms,
            };
            (api.horizontal_begin)(
                ui,
                draw_browser_toolbar_cb,
                (&mut tb_ctx as *mut BrowserToolbarCtx<'_>) as *mut c_void,
            );
        }

        if filtered_rooms.iter().any(|r| r.has_password) {
            let _ = state.join_password.draw(ui, api, "Join Password:");
        }

        if let Some(err) = &snap.browser_error {
            ui_colored_label(ui, api, (255, 115, 115), &format!("Discovery: {err}"));
        }

        if filtered_rooms.is_empty() {
            ui_colored_label(
                ui,
                api,
                (160, 165, 175),
                "No active rooms found. Click Host Room (Relay) or Refresh.",
            );
        } else {
            let cols_ctx = RoomColumnsCtx {
                rooms: &filtered_rooms,
                ping_ms: snap.browser_ping_ms,
                active_room_id: snap.active_room_id,
                mode: snap.mode,
                player_name: state.player_name.as_str().to_string(),
                join_password: state.join_password.as_str().to_string(),
            };
            (api.columns)(
                ui,
                2,
                draw_room_columns_cb,
                (&cols_ctx as *const RoomColumnsCtx<'_>) as *mut c_void,
            );
        }

        (api.separator)(ui);

        // 3. Collapsible Advanced: Discovery URL override + Direct IP / LAN hosting & connect
        let adv_title = to_cstring("Advanced: Discovery Server & Direct IP / LAN");
        let adv_default_open =
            u8::from(snap.mode != NetMode::Offline && snap.active_room_id.is_none());
        {
            let mut adv_ctx = AdvancedDirectCtx {
                state,
                is_hosting: snap.mode == NetMode::Host,
                in_playable_world: snap.in_playable_world,
            };
            (api.collapsing)(
                ui,
                adv_title.as_ptr(),
                adv_default_open,
                draw_advanced_direct_cb,
                (&mut adv_ctx as *mut AdvancedDirectCtx<'_>) as *mut c_void,
            );
        }

        if let Some(err) = &state.last_error {
            ui_colored_label(ui, api, (255, 95, 95), err);
        }

        (api.separator)(ui);

        let (banner_text, banner_rgb) = connection_banner(snap);
        ui_colored_label(ui, api, banner_rgb, &banner_text);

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
            ui_progress_bar(ui, api, frac, &overlay);
        } else if !snap.snapshot_status.is_empty() {
            ui_colored_label(ui, api, (130, 225, 185), &snap.snapshot_status);
        }

        let bound_text = snap
            .bound_addr
            .map(|a| format!(" | Addr: {a}"))
            .unwrap_or_default();
        ui_label(
            ui,
            api,
            &format!(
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
            ),
        );

        if snap.loading_barrier_active {
            ui_colored_label(
                ui,
                api,
                (255, 190, 80),
                &format!(
                    "Loading Barrier: ACTIVE (pending peers: {:?})",
                    snap.loading_pending_peers
                ),
            );
        } else {
            ui_label(ui, api, "Loading Barrier: Idle");
        }

        ui_label(
            ui,
            api,
            &format!(
                "TX: {} pkts ({:.1} KiB) | RX: {} pkts ({:.1} KiB) | Stale Ch0: {}",
                snap.counters.tx_packets,
                (snap.counters.tx_bytes as f64) / 1024.0,
                snap.counters.rx_packets,
                (snap.counters.rx_bytes as f64) / 1024.0,
                snap.counters.dropped_stale_ch0,
            ),
        );
    }
}

unsafe fn draw_character_subtab(
    ui: *mut c_void,
    api: &UiApi,
    snap: &MpUiSnapshot,
    state: &mut PluginUiState,
) {
    unsafe {
        ui_heading(ui, api, "Player Profile & Character Preset");
        let _ = state.player_name.draw(ui, api, "Player Name:");

        let uid_display = if snap.local_uid.is_empty() {
            "(uninitialized)".to_string()
        } else {
            snap.local_uid.clone()
        };
        ui_colored_label(
            ui,
            api,
            (160, 175, 195),
            &format!("Player UID: {uid_display}"),
        );

        (api.separator)(ui);

        if snap.in_playable_world {
            ui_label(ui, api, &format!("Character Preset: {}", snap.local_preset));
            ui_colored_label(
                ui,
                api,
                (185, 175, 130),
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
                let c_items: Vec<CString> = preset_list.iter().map(|p| to_cstring(p)).collect();
                let ptrs: Vec<*const c_char> = c_items.iter().map(|s| s.as_ptr()).collect();
                let mut idx = preset_list
                    .iter()
                    .position(|p| p.eq_ignore_ascii_case(&state.selected_preset))
                    .unwrap_or(0);
                let lbl = to_cstring("Character Preset:");
                if (api.combo_box)(ui, lbl.as_ptr(), ptrs.as_ptr(), ptrs.len(), &mut idx) != 0
                    && let Some(chosen) = preset_list.get(idx)
                {
                    state.selected_preset = chosen.clone();
                    state.profile_notice = None;
                }
            }
        }

        (api.separator)(ui);

        if ui_button(ui, api, "Save Profile") {
            let player_name = clean_player_name(state.player_name.as_str());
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
            ui_colored_label(ui, api, (115, 225, 145), notice);
        }
    }
}

unsafe fn draw_chat_subtab(
    ui: *mut c_void,
    api: &UiApi,
    snap: &MpUiSnapshot,
    state: &mut PluginUiState,
) {
    unsafe {
        ui_heading(ui, api, "Chat & Multiplayer Events");
        (api.horizontal_begin)(
            ui,
            draw_chat_row,
            (state as *mut PluginUiState) as *mut c_void,
        );

        (api.separator)(ui);

        let start = snap.recent_log.len().saturating_sub(MAX_RECENT_LOG_LINES);
        if snap.recent_log.is_empty() {
            ui_colored_label(ui, api, (160, 165, 175), "No chat or events yet.");
            return;
        }
        for entry in &snap.recent_log[start..] {
            if entry.kind == LogKind::Chat {
                let (line, rgb) = format_chat_entry(entry.sender.as_deref(), &entry.text);
                ui_colored_label(ui, api, rgb, &line);
                continue;
            }
            let rgb = match entry.kind {
                LogKind::Door | LogKind::Elevator => (130, 215, 255),
                LogKind::Teleport => (190, 150, 255),
                LogKind::Ownership => (245, 215, 110),
                LogKind::Error => (255, 95, 95),
                LogKind::Chat | LogKind::System => (165, 175, 190),
            };
            let line = entry
                .sender
                .as_deref()
                .map_or_else(|| entry.text.clone(), |s| format!("[{s}] {}", entry.text));
            ui_colored_label(ui, api, rgb, &line);
        }
    }
}

pub(crate) unsafe fn draw_multiplayer_tab_inner(
    ui: *mut c_void,
    api: &UiApi,
    snap: &MpUiSnapshot,
    state: &mut PluginUiState,
) {
    unsafe {
        if !state.profile_synced {
            if !snap.local_name.trim().is_empty() {
                state.player_name.set(&snap.local_name);
            }
            if !snap.local_preset.trim().is_empty() {
                state.selected_preset = snap.local_preset.clone();
                state.last_synced_preset = snap.local_preset.clone();
            }
            if !snap.discovery_url.trim().is_empty() {
                state.discovery_url.set(&snap.discovery_url);
            }
            if !snap.default_room_name.trim().is_empty() {
                state.room_name.set(&snap.default_room_name);
            }
            if (2..=8).contains(&snap.default_max_players) {
                state.room_max_players = i32::from(snap.default_max_players);
            }
            if !snap.last_direct_addr.trim().is_empty() {
                state.connect_addr.set(&snap.last_direct_addr);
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

        let state_ptr = (state as *mut PluginUiState) as *mut c_void;
        (api.horizontal_begin)(ui, draw_subtab_bar, state_ptr);
        (api.separator)(ui);

        match state.active_subtab {
            SUBTAB_PLAYERS => crate::plugin::ui_players::draw_players_subtab(ui, api, snap),
            SUBTAB_CHARACTER => draw_character_subtab(ui, api, snap, state),
            SUBTAB_CHAT => draw_chat_subtab(ui, api, snap, state),
            _ => {
                state.active_subtab = SUBTAB_CONNECT;
                draw_connect_subtab(ui, api, snap, state);
            }
        }
    }
}
