//! Pure-Rust co-op multiplayer crate (`cdylib` + `rlib`) for Flight of the Swallow.
//!
//! Architecture:
//! - Listen-Server (Host = world authority) + UDP Client powered by `renet2` + `renet2_netcode`
//!   (60s timeout for FotS's ~29s `sharedassets2.assets` loads, 3 channels: Ch0 Unreliable,
//!   Ch1 ReliableOrdered, Ch2 ReliableUnordered) on a dedicated OS thread.
//! - Join-from-Main-Menu via Host `Session::SaveToDisk` -> `flate2` chunked `WorldSnapshotChunk`
//!   -> Client `GameManager::LoadGame` -> `SceneReady` (no auto-teleport; manual `TP to` only).
//! - Independent cloned dummy `Proto.Character` avatars (wrapped in `LocalCharCloneGuard`) with
//!   live `CharacterModel` template/skin/morph swap and `Object::Destroy` cleanup — zero ship NPCs touched.
//! - Persistent client profile (`Mods\data\multiplayer\profile.json`) and host world peer state
//!   (`Mods\data\multiplayer\worlds\latest.peers.json`).

pub mod autotest;
pub mod avatar;
pub mod chat_rp;
pub mod controller;
pub mod discovery;
pub mod game_sync;
pub mod interpolation;
pub mod ownership;
pub mod plugin;
pub mod profile;
pub mod protocol;
pub mod suppress;
pub mod transport;
pub mod ui_state;

pub use controller::{
    MANUAL_TELEPORT_X_OFFSET_M, MultiplayerController, compute_manual_teleport_target,
    is_multiplayer_connected, should_suppress_client_ai,
};

fots_modloader_sdk::export_plugin!(plugin::MultiplayerPlugin);

use crate::ui_state::{MpCommand, MpUiSnapshot};
use crossbeam_channel::{Receiver, Sender};
use std::sync::{Mutex, OnceLock, RwLock};

struct GlobalState {
    controller: Mutex<MultiplayerController>,
    cmd_tx: Sender<MpCommand>,
    cmd_rx: Receiver<MpCommand>,
    cached_snapshot: RwLock<MpUiSnapshot>,
}

static GLOBAL: OnceLock<GlobalState> = OnceLock::new();

fn global() -> &'static GlobalState {
    GLOBAL.get_or_init(|| {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let mut ctrl = MultiplayerController::new();
        ctrl.load_persistent_state();
        let initial_snap = ctrl.snapshot();
        GlobalState {
            controller: Mutex::new(ctrl),
            cmd_tx,
            cmd_rx,
            cached_snapshot: RwLock::new(initial_snap),
        }
    })
}

/// Initialize the multiplayer subsystem once `GameAssembly.dll` (`Il2CppApi`) is loaded.
pub fn init_on_game_assembly() -> Result<(), String> {
    let g = global();
    let mut ctrl = g.controller.lock().unwrap_or_else(|e| e.into_inner());
    let res = ctrl.init_hooks();
    let snap = ctrl.snapshot();
    *g.cached_snapshot.write().unwrap_or_else(|e| e.into_inner()) = snap;
    res
}

/// Initialize the multiplayer subsystem inside a `Mods/multiplayer.dll` plugin via `fots-loader`'s
/// central [`fots_modloader_sdk::hooks::HookManager`] (never touches local `minhook`).
pub fn init_on_host(hooks: fots_modloader_sdk::hooks::HookManager) -> Result<(), String> {
    let g = global();
    let mut ctrl = g.controller.lock().unwrap_or_else(|e| e.into_inner());
    let res = ctrl.init_hooks_via_host(hooks);
    let snap = ctrl.snapshot();
    *g.cached_snapshot.write().unwrap_or_else(|e| e.into_inner()) = snap;
    res
}

/// Advance multiplayer networking, hook queues, and remote peer interpolation on the Unity main thread.
pub fn on_main_thread_tick(dt_secs: f32) {
    let g = global();
    let mut ctrl = g.controller.lock().unwrap_or_else(|e| e.into_inner());
    while let Ok(cmd) = g.cmd_rx.try_recv() {
        ctrl.handle_command(cmd);
    }
    ctrl.tick(dt_secs);
    let snap = ctrl.snapshot();
    *g.cached_snapshot.write().unwrap_or_else(|e| e.into_inner()) = snap;
}

/// Handle a Unity `SceneManager` load callback on the main thread.
pub fn on_scene_loaded(scene_handle: i32) {
    on_scene_loaded_with_mode(scene_handle, 0);
}

/// Handle a Unity `SceneManager` load callback with its `LoadSceneMode` (`0=Single`, `1=Additive`).
pub fn on_scene_loaded_with_mode(scene_handle: i32, mode: i32) {
    let g = global();
    let mut ctrl = g.controller.lock().unwrap_or_else(|e| e.into_inner());
    ctrl.on_scene_loaded_with_mode(scene_handle, mode);
    let snap = ctrl.snapshot();
    *g.cached_snapshot.write().unwrap_or_else(|e| e.into_inner()) = snap;
}

/// Enqueue a UI/host command from any thread (lock-free).
pub fn send_command(cmd: MpCommand) {
    let _ = global().cmd_tx.send(cmd);
}

/// Retrieve the latest UI snapshot from any thread (safe to call from DX11 `egui` render thread).
pub fn ui_snapshot() -> MpUiSnapshot {
    global()
        .cached_snapshot
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Shut down the background network thread, hooks, and GC handles cleanly.
pub fn shutdown() {
    let g = global();
    let mut ctrl = g.controller.lock().unwrap_or_else(|e| e.into_inner());
    ctrl.shutdown();
    let snap = ctrl.snapshot();
    *g.cached_snapshot.write().unwrap_or_else(|e| e.into_inner()) = snap;
}
