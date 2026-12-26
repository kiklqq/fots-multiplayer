//! Standalone `fots-abi` plugin (`Mods/multiplayer.dll`) integration for `fots-loader`.
//!
//! Safety invariants:
//! - Never initializes or calls local `minhook` (`HookGuard`) when running as a plugin; all
//!   gameplay hooks are installed/removed exclusively through `HostApi::hooks`.
//! - Every `extern "C"` entrypoint and callback is wrapped in [`fots_modloader_sdk::safety::guard_ffi`]
//!   so Rust panics never unwind across the C ABI boundary.

#[cfg(test)]
mod tests;
pub(crate) mod ui;
pub(crate) mod ui_players;

use crate::ui_state::MpCommand;
use core::ffi::{c_char, c_void};
use core::mem::size_of;
use fots_modloader_abi::{
    FOTS_ABI_VERSION, HostApi, LOG_ERROR, LOG_INFO, LOG_WARN, PLUGIN_FLAG_RUNTIME_INIT,
    PluginCallbacks, PluginInfo,
};
use fots_modloader_il2cpp::Il2CppApi;
use fots_modloader_sdk::host_log::HostLog;
use fots_modloader_sdk::safety::guard_ffi;
pub(crate) use fots_modloader_sdk::win_str::to_cstring;
use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, Ordering};
use ui::draw_multiplayer_tab;

const PLUGIN_NAME_C: &[u8] = b"multiplayer\0";
const PLUGIN_VERSION_C: &[u8] = b"0.1.5\0";
const LOG_TAG_C: &[u8] = b"multiplayer\0";
const TAB_TITLE_C: &[u8] = b"Multiplayer\0";
const FLAG_SUPPRESS_CLIENT_AI_C: &[u8] = b"suppress_client_ai\0";
const FLAG_MP_CONNECTED_C: &[u8] = b"mp_connected\0";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    abi_version: FOTS_ABI_VERSION,
    flags: PLUGIN_FLAG_RUNTIME_INIT,
    load_order: 10,
    name: PLUGIN_NAME_C.as_ptr() as *const c_char,
    version: PLUGIN_VERSION_C.as_ptr() as *const c_char,
};

static HOST_API: AtomicPtr<HostApi> = AtomicPtr::new(core::ptr::null_mut());
static HOST_LOG: HostLog = HostLog::new("multiplayer");
static PLUGIN_INITIALIZED: AtomicBool = AtomicBool::new(false);
static LAST_MP_CONNECTED_FLAG: AtomicU8 = AtomicU8::new(u8::MAX);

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
    if HOST_LOG.is_attached() {
        HOST_LOG.log_with_tag(level, resolved_tag, msg);
    } else {
        let host_ptr = HOST_API.load(Ordering::Acquire);
        if !host_ptr.is_null() {
            unsafe {
                let ctag = to_cstring(resolved_tag);
                let cmsg = to_cstring(msg);
                ((*host_ptr).log)(level, ctag.as_ptr(), cmsg.as_ptr());
            }
        }
    }
    match level {
        LOG_ERROR => fots_modloader_sdk::log::log_error(resolved_tag, msg),
        LOG_WARN => fots_modloader_sdk::log::log_warn(resolved_tag, msg),
        _ => fots_modloader_sdk::log::log_info(resolved_tag, msg),
    }
}

/// Log an INFO diagnostic line routed to `modloader.dll`'s unified SDK log with explicit `tag`.
pub(crate) fn log_info_host(tag: &str, msg: impl AsRef<str>) {
    log_to_host_tagged(LOG_INFO, tag, msg.as_ref());
}

/// Log a WARN diagnostic line routed to `modloader.dll`'s unified SDK log with explicit `tag`.
pub(crate) fn log_warn_host(tag: &str, msg: impl AsRef<str>) {
    log_to_host_tagged(LOG_WARN, tag, msg.as_ref());
}

/// Log an ERROR diagnostic line routed to `modloader.dll`'s unified SDK log with explicit `tag`.
#[allow(dead_code)]
pub(crate) fn log_error_host(tag: &str, msg: impl AsRef<str>) {
    log_to_host_tagged(LOG_ERROR, tag, msg.as_ref());
}

/// Forward a chat line to `modloader.dll`'s bottom-left quick-chat HUD.
pub(crate) fn push_chat_line_to_host(sender: Option<&str>, text: &str) {
    let host_ptr = HOST_API.load(Ordering::Acquire);
    if host_ptr.is_null() {
        return;
    }
    let csender = to_cstring(sender.unwrap_or(""));
    let ctext = to_cstring(text);
    unsafe {
        ((*host_ptr).push_chat_line)(csender.as_ptr(), ctext.as_ptr());
    }
}

/// Write a `HostApi` shared atomic flag (`0..=255`). Safe no-op when running without `fots-loader`.
pub(crate) fn set_host_shared_flag(name: &str, value: u8) {
    let host_ptr = HOST_API.load(Ordering::Acquire);
    if host_ptr.is_null() {
        return;
    }
    let cname = to_cstring(name);
    unsafe {
        ((*host_ptr).set_shared_flag)(cname.as_ptr(), value);
    }
}

/// Read a `HostApi` shared atomic flag (`0` when running without `fots-loader` or unset).
pub(crate) fn get_host_shared_flag(name: &str) -> u8 {
    let host_ptr = HOST_API.load(Ordering::Acquire);
    if host_ptr.is_null() {
        return 0;
    }
    let cname = to_cstring(name);
    unsafe { ((*host_ptr).get_shared_flag)(cname.as_ptr()) }
}

unsafe extern "C" fn on_quick_chat_send(text_utf8: *const c_char, _user_data: *mut c_void) {
    unsafe {
        guard_ffi("mp_quick_chat_send", (), || {
            if text_utf8.is_null() {
                return;
            }
            let text = CStr::from_ptr(text_utf8).to_string_lossy();
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                crate::send_command(MpCommand::SendChat(trimmed.to_string()));
            }
        });
    }
}

/// Return static `fots-abi` metadata for `fots-loader`.
#[unsafe(no_mangle)]
pub extern "C" fn fots_plugin_info() -> *const PluginInfo {
    &PLUGIN_INFO as *const PluginInfo
}

/// Runtime initialization invoked by `fots-loader` once `GameAssembly.dll` is verified.
///
/// # Safety
/// `host` must point to a valid `fots-loader` [`HostApi`] table that outlives the plugin.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fots_plugin_init(host: *const HostApi) -> i32 {
    unsafe {
        guard_ffi("fots_plugin_init", -1, || {
            if host.is_null() {
                return -1;
            }
            let host_ref = &*host;
            if host_ref.abi_version != FOTS_ABI_VERSION
                || (host_ref.struct_size as usize) < size_of::<HostApi>()
            {
                return -1;
            }
            if PLUGIN_INITIALIZED
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return 0;
            }

            HOST_API.store(host as *mut HostApi, Ordering::Release);
            HOST_LOG.attach(host_ref.log);

            let ga_base = (host_ref.game_assembly_base)();
            if ga_base != 0 {
                if let Err(err) = Il2CppApi::init_global(ga_base as *mut c_void) {
                    host_log(
                        host_ref,
                        LOG_ERROR,
                        &format!("Il2CppApi::init_global(0x{ga_base:X}) failed: {err}"),
                    );
                    HOST_API.store(core::ptr::null_mut(), Ordering::Release);
                    PLUGIN_INITIALIZED.store(false, Ordering::Release);
                    return -2;
                }
                if let Err(err) = crate::init_on_host(host_ref.hooks) {
                    host_log(
                        host_ref,
                        LOG_ERROR,
                        &format!("gameplay hook installation via HostApi failed: {err}"),
                    );
                    crate::shutdown();
                    HOST_API.store(core::ptr::null_mut(), Ordering::Release);
                    PLUGIN_INITIALIZED.store(false, Ordering::Release);
                    return -3;
                }
            } else {
                host_log(
                    host_ref,
                    LOG_WARN,
                    "GameAssembly.dll base is 0 during fots_plugin_init; deferring IL2CPP access",
                );
            }

            let callbacks = PluginCallbacks {
                user_data: core::ptr::null_mut(),
                on_scene_loaded: Some(cb_on_scene_loaded),
                on_update: Some(cb_on_update),
                on_application_quit: Some(cb_on_application_quit),
                ..PluginCallbacks::default()
            };
            let cb_id = (host_ref.register_callbacks)(&callbacks as *const PluginCallbacks);
            let tab_id = (host_ref.register_ui_tab)(
                TAB_TITLE_C.as_ptr() as *const c_char,
                draw_multiplayer_tab,
                core::ptr::null_mut(),
            );
            (host_ref.register_chat_sink)(on_quick_chat_send, core::ptr::null_mut());
            LAST_MP_CONNECTED_FLAG.store(u8::MAX, Ordering::Release);
            push_suppress_client_ai_flag(host_ref, crate::should_suppress_client_ai());
            push_mp_connected_flag(host_ref, crate::is_multiplayer_connected());

            host_log(
                host_ref,
                LOG_INFO,
                &format!(
                    "multiplayer plugin initialized (ga=0x{ga_base:X}, cb_id={cb_id}, tab_id={tab_id})"
                ),
            );
            0
        })
    }
}

/// Clean plugin shutdown invoked by `fots-loader` (idempotent).
///
/// # Safety
/// Safe to invoke during process teardown or plugin unload.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fots_plugin_shutdown() {
    guard_ffi("fots_plugin_shutdown", (), || {
        shutdown_plugin_runtime();
        HOST_LOG.detach();
        HOST_API.store(core::ptr::null_mut(), Ordering::Release);
        PLUGIN_INITIALIZED.store(false, Ordering::Release);
    });
}

fn shutdown_plugin_runtime() {
    crate::shutdown();
    let host_ptr = HOST_API.load(Ordering::Acquire);
    if !host_ptr.is_null() {
        unsafe {
            let host = &*host_ptr;
            push_suppress_client_ai_flag(host, false);
            push_mp_connected_flag(host, false);
            host_log(host, LOG_INFO, "multiplayer plugin shut down cleanly");
        }
    }
}

#[inline]
unsafe fn push_suppress_client_ai_flag(host: &HostApi, suppress: bool) {
    unsafe {
        (host.set_shared_flag)(
            FLAG_SUPPRESS_CLIENT_AI_C.as_ptr() as *const c_char,
            u8::from(suppress),
        );
    }
}

#[inline]
unsafe fn push_mp_connected_flag(host: &HostApi, connected: bool) {
    unsafe {
        let val = u8::from(connected);
        if LAST_MP_CONNECTED_FLAG.swap(val, Ordering::AcqRel) != val {
            (host.set_shared_flag)(FLAG_MP_CONNECTED_C.as_ptr() as *const c_char, val);
        }
    }
}

unsafe fn host_log(host: &HostApi, level: u32, msg: &str) {
    unsafe {
        let cmsg = to_cstring(msg);
        (host.log)(level, LOG_TAG_C.as_ptr() as *const c_char, cmsg.as_ptr());
    }
}

unsafe extern "C" fn cb_on_scene_loaded(scene_handle: i32, mode: i32, _user_data: *mut c_void) {
    guard_ffi("mp_on_scene_loaded", (), || {
        crate::on_scene_loaded_with_mode(scene_handle, mode);
    });
}

unsafe extern "C" fn cb_on_update(
    _game_manager: *mut c_void,
    dt_secs: f32,
    _user_data: *mut c_void,
) {
    unsafe {
        guard_ffi("mp_on_update", (), || {
            crate::on_main_thread_tick(dt_secs);
            let host_ptr = HOST_API.load(Ordering::Acquire);
            if !host_ptr.is_null() {
                let host = &*host_ptr;
                push_suppress_client_ai_flag(host, crate::should_suppress_client_ai());
                push_mp_connected_flag(host, crate::is_multiplayer_connected());
            }
        });
    }
}

unsafe extern "C" fn cb_on_application_quit(_user_data: *mut c_void) {
    guard_ffi("mp_on_application_quit", (), || {
        shutdown_plugin_runtime();
    });
}
