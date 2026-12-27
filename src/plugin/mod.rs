#![deny(unsafe_code)]
//! Safe `fots-sdk` plugin lifecycle (`Mods/multiplayer.dll`) integration for `fots-loader`.
//!
//! Safety invariants:
//! - Never initializes or calls local `minhook` when running as a plugin; all gameplay hooks are
//!   installed/removed exclusively through [`PluginContext::hooks`].
//! - All C ABI exports, `HostApi` validation, `Il2CppApi::init_global`, re-entrancy guards,
//!   non-blocking `try_lock` UI dispatch, and `guard_ffi` panic boundaries are owned by
//!   `fots_modloader_sdk::export_plugin!`.

#[cfg(test)]
mod tests;
pub(crate) mod ui;
pub(crate) mod ui_players;

use crate::ui_state::MpCommand;
use fots_modloader_sdk::game::MainThread;
use fots_modloader_sdk::host_log::{HOST_LOG_ERROR, HOST_LOG_INFO, HOST_LOG_WARN, try_log_global};
use fots_modloader_sdk::plugin::{Plugin, PluginContext, PluginMeta};
use fots_modloader_sdk::ui::Ui;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use ui::PluginUiState;

const FLAG_SUPPRESS_CLIENT_AI: &str = "suppress_client_ai";
const FLAG_MP_CONNECTED: &str = "mp_connected";

static HOST_CTX: RwLock<Option<PluginContext>> = RwLock::new(None);
static LAST_MP_CONNECTED_FLAG: AtomicU8 = AtomicU8::new(u8::MAX);
static UI_STATE: OnceLock<Mutex<PluginUiState>> = OnceLock::new();

fn ui_state() -> &'static Mutex<PluginUiState> {
    UI_STATE.get_or_init(|| Mutex::new(PluginUiState::default()))
}

fn host_ctx() -> Option<PluginContext> {
    HOST_CTX.read().ok().and_then(|g| g.clone())
}

fn set_host_ctx(ctx: Option<PluginContext>) {
    if let Ok(mut guard) = HOST_CTX.write() {
        *guard = ctx;
    }
}

/// Forward a log line to `modloader.dll`'s unified logger (`Mods\logs\sdk\latest.log` + F9 `Logs` tab).
pub(crate) fn log_to_host(level: u32, msg: &str) {
    log_to_host_tagged(level, "multiplayer", msg);
}

/// Forward a tagged log line to `modloader.dll`'s unified logger (`Mods\logs\sdk\latest*.log` + F9 `Logs` tab).
pub(crate) fn log_to_host_tagged(level: u32, tag: &str, msg: &str) {
    let resolved_tag = if tag.trim().is_empty() {
        "multiplayer"
    } else {
        tag
    };
    if let Some(ctx) = host_ctx() {
        ctx.log_tag(level, resolved_tag, msg);
    } else {
        let _ = try_log_global(level, Some(resolved_tag), msg);
    }
    match level {
        HOST_LOG_ERROR => fots_modloader_sdk::log::log_error(resolved_tag, msg),
        HOST_LOG_WARN => fots_modloader_sdk::log::log_warn(resolved_tag, msg),
        _ => fots_modloader_sdk::log::log_info(resolved_tag, msg),
    }
}

/// Log an INFO diagnostic line routed to `modloader.dll`'s unified SDK log with explicit `tag`.
pub(crate) fn log_info_host(tag: &str, msg: impl AsRef<str>) {
    log_to_host_tagged(HOST_LOG_INFO, tag, msg.as_ref());
}

/// Log a WARN diagnostic line routed to `modloader.dll`'s unified SDK log with explicit `tag`.
pub(crate) fn log_warn_host(tag: &str, msg: impl AsRef<str>) {
    log_to_host_tagged(HOST_LOG_WARN, tag, msg.as_ref());
}

/// Log an ERROR diagnostic line routed to `modloader.dll`'s unified SDK log with explicit `tag`.
#[allow(dead_code)]
pub(crate) fn log_error_host(tag: &str, msg: impl AsRef<str>) {
    log_to_host_tagged(HOST_LOG_ERROR, tag, msg.as_ref());
}

/// Forward a chat line to `modloader.dll`'s bottom-left quick-chat HUD.
pub(crate) fn push_chat_line_to_host(sender: Option<&str>, text: &str) {
    if let Some(ctx) = host_ctx() {
        ctx.push_chat_line(sender, text);
    }
}

/// Write a `HostApi` shared atomic flag (`0..=255`). Safe no-op when running without `fots-loader`.
pub(crate) fn set_host_shared_flag(name: &str, value: u8) {
    if let Some(ctx) = host_ctx() {
        ctx.set_shared_flag(name, value);
    }
}

/// Read a `HostApi` shared atomic flag (`0` when running without `fots-loader` or unset).
pub(crate) fn get_host_shared_flag(name: &str) -> u8 {
    host_ctx().map_or(0, |ctx| ctx.shared_flag(name))
}

#[inline]
fn push_suppress_client_ai_flag(ctx: &PluginContext, suppress: bool) {
    ctx.set_shared_flag(FLAG_SUPPRESS_CLIENT_AI, u8::from(suppress));
}

#[inline]
fn push_mp_connected_flag(ctx: &PluginContext, connected: bool) {
    let val = u8::from(connected);
    if LAST_MP_CONNECTED_FLAG.swap(val, Ordering::AcqRel) != val {
        ctx.set_shared_flag(FLAG_MP_CONNECTED, val);
    }
}

/// Safe `fots-sdk` [`Plugin`] implementation exported as `Mods/multiplayer.dll`.
#[derive(Default)]
pub struct MultiplayerPlugin;

impl Plugin for MultiplayerPlugin {
    const META: PluginMeta = PluginMeta::new("multiplayer", "0.1.5")
        .load_order(10)
        .with_ui_tab("Multiplayer")
        .with_chat_sink();

    fn init(ctx: &PluginContext) -> Result<Self, Box<dyn std::error::Error>> {
        set_host_ctx(Some(ctx.clone()));

        let ga_base = ctx.game_assembly_base();
        if ga_base != 0 {
            if let Err(err) = crate::init_on_host(ctx.hooks()) {
                ctx.error(format!(
                    "gameplay hook installation via HostApi failed: {err}"
                ));
                crate::shutdown();
                set_host_ctx(None);
                return Err(err.into());
            }
        } else {
            ctx.warn("GameAssembly.dll base is 0 during plugin init; deferring IL2CPP access");
        }

        LAST_MP_CONNECTED_FLAG.store(u8::MAX, Ordering::Release);
        push_suppress_client_ai_flag(ctx, crate::should_suppress_client_ai());
        push_mp_connected_flag(ctx, crate::is_multiplayer_connected());

        ctx.info(format!("multiplayer plugin initialized (ga=0x{ga_base:X})"));
        Ok(Self)
    }

    fn on_update(&mut self, _game: &MainThread, dt_secs: f32, ctx: &PluginContext) {
        crate::on_main_thread_tick(dt_secs);
        push_suppress_client_ai_flag(ctx, crate::should_suppress_client_ai());
        push_mp_connected_flag(ctx, crate::is_multiplayer_connected());
    }

    fn on_scene_loaded(&mut self, scene_handle: i32, mode: i32, _game: &MainThread) {
        crate::on_scene_loaded_with_mode(scene_handle, mode);
    }

    fn draw_ui_independent(ui: &mut Ui<'_>, _ctx: &PluginContext) -> bool {
        let snap = crate::ui_snapshot();
        let mut state = ui_state().lock().unwrap_or_else(|e| e.into_inner());
        ui::draw_multiplayer_tab_inner(ui, &snap, &mut state);
        true
    }

    fn on_chat(&mut self, text: &str, _game: &MainThread, _ctx: &PluginContext) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            crate::send_command(MpCommand::SendChat(trimmed.to_string()));
        }
    }

    fn shutdown(&mut self, ctx: &PluginContext) {
        crate::shutdown();
        push_suppress_client_ai_flag(ctx, false);
        push_mp_connected_flag(ctx, false);
        ctx.info("multiplayer plugin shut down cleanly");
        set_host_ctx(None);
    }
}
