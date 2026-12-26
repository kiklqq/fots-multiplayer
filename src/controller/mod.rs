//! Core main-thread multiplayer controller bridging UI commands, `renet2` transport, and Unity scene.

mod commands;
mod items_sync;
mod net_events;
mod relay_migration;
pub mod shadow_ledger;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_carry;
mod tick;
pub(crate) mod timed_locks;

use self::relay_migration::{ActiveRelaySession, PendingHostMigration};
use self::shadow_ledger::ShadowLedger;
use self::timed_locks::TimedLockTable;
use crate::autotest::AutotestDriver;
use crate::avatar::{
    is_unity_object_alive, remove_local_carrier_attachment, resolve_character_carry_anchor,
    set_character_voices_muted, set_remote_carrier_attachment, stop_local_carried_physics,
    sync_character_voice_audio_mute, NicknameOverrides,
};
use crate::chat_rp::{format_auto_rp_action, AutoRpInteraction};
use crate::discovery::{DiscoveryWorker, RoomSummary};
use crate::game_sync::hooks_anim::{clear_all_peer_bound_arms, set_local_carry_hook_state};
use crate::game_sync::{
    clear_security_throttle_cache, clear_vocal_cooldown_cache, drain_local_events,
    is_additive_deck_stream, is_game_manager_loading_game, read_local_character,
    set_mp_time_lock_active, set_outbound_sync_enabled, DoorSyncGuard, GameplayHooks, GravityState,
    SceneSyncBridge,
};
use crate::interpolation::InterpolationBuffer;
use crate::ownership::OwnershipTable;
use crate::plugin::{log_info_host, log_warn_host};
use crate::profile::{
    default_profile_path, default_world_peers_path, load_or_create_profile, load_world_peers,
    merge_available_presets, save_world_peers, PlayerProfile, WorldPeersSave,
};
use crate::protocol::{
    CarryStyle, CharacterAppearance, CharacterSitState, CharacterVitalsData, HostTetherSnapshot,
    HostWornItemSnapshot, NetQuat, NetVec3, PeerActionKind, PeerInfo, PersistentGuid,
    TimedLockInfo, HOST_PEER_ID,
};
use crate::transport::{CarryTable, GameToNet, LooseItemSequenceFilter, NetRuntime};
use crate::ui_state::{LogEntry, LogKind, MpUiSnapshot, NetMode, PacketCounters, PeerSnapshot};
use fots_modloader_il2cpp::Il2CppApi;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Maximum log entries retained for UI rendering.
const MAX_UI_LOG_ENTRIES: usize = 128;

/// Horizontal X offset (meters) applied when manually teleporting to a remote peer via `TP to`
/// so the local player does not clip directly inside the target peer's character.
pub const MANUAL_TELEPORT_X_OFFSET_M: f32 = 0.8;

/// Compute the local player's destination for an explicit manual `TP to` peer action.
#[inline]
pub fn compute_manual_teleport_target(peer_pos: NetVec3) -> NetVec3 {
    NetVec3::new(
        peer_pos.x + MANUAL_TELEPORT_X_OFFSET_M,
        peer_pos.y,
        peer_pos.z,
    )
}

/// Fast atomic flag exposed to AI hooks: `true` when connected as a non-host client (Host-only AI).
pub(crate) static SUPPRESS_CLIENT_AI: AtomicBool = AtomicBool::new(false);
/// Fast atomic flag exposed to `fots-loader` (`"mp_connected"`): `true` when `Host` or `Client`.
static MP_CONNECTED: AtomicBool = AtomicBool::new(false);

/// Returns `true` when connected as a non-host client so local `BehaviorManager` AI ticks are disabled.
#[inline]
pub fn should_suppress_client_ai() -> bool {
    SUPPRESS_CLIENT_AI.load(Ordering::Acquire)
}

/// Returns `true` when currently hosting or connected as a multiplayer client.
#[inline]
pub fn is_multiplayer_connected() -> bool {
    MP_CONNECTED.load(Ordering::Acquire)
}

/// Tracking state for a locally dropped or freshly spawned loose physics item being streamed at
/// 15 Hz. Enforces a minimum sample window (`remaining_min_samples`) before allowing `settled = true`
/// so newly dropped/spawned items never drop out on frame 1 before `Persistent.rb` wakes up.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) struct TrackedLooseItem {
    pub(crate) seq: u16,
    pub(crate) remaining_min_samples: u8,
}

/// Minimum 15 Hz samples (~0.53s) streamed before a loose item may settle to sleep.
pub(crate) const LOOSE_ITEM_MIN_SAMPLES: u8 = 8;

/// Host's worn clothes, restraints, and active tethers extracted from a received world snapshot
/// and held across additive `on_scene_loaded` clears until Client's `LoadGame` completes.
#[derive(Debug, Clone, Default)]
pub(crate) struct PendingHostWornSnapshot {
    pub(crate) items: Vec<HostWornItemSnapshot>,
    pub(crate) tethers: Vec<HostTetherSnapshot>,
}

pub(crate) struct RemotePeerState {
    pub(crate) info: PeerInfo,
    pub(crate) rtt_ms: f32,
    pub(crate) scene_handle: i32,
    pub(crate) last_pos: NetVec3,
    pub(crate) last_rot: NetQuat,
    pub(crate) last_control_mode: u8,
    pub(crate) needs_hard_teleport: bool,
    pub(crate) bind_cooldown_secs: f32,
    pub(crate) interp: InterpolationBuffer,
}

/// Core main-thread multiplayer controller bridging UI commands, `renet2` transport, and Unity scene.
pub struct MultiplayerController {
    pub(crate) epoch: Instant,
    pub(crate) sim_time_secs: f64,
    pub(crate) transform_accum_secs: f32,
    pub(crate) vitals_accum_secs: f32,
    pub(crate) vitals_heartbeat_secs: f32,
    pub(crate) vitals_out_seq: u16,
    pub(crate) last_sent_vitals: Option<CharacterVitalsData>,
    pub(crate) splats_accum_secs: f32,
    pub(crate) last_sent_splats: Option<String>,
    pub(crate) sit_poll_accum_secs: f32,
    pub(crate) last_sent_sit: Option<CharacterSitState>,
    pub(crate) last_remote_vitals: HashMap<u32, CharacterVitalsData>,
    pub(crate) last_remote_splats: HashMap<u32, String>,
    pub(crate) last_remote_sit: HashMap<u32, CharacterSitState>,
    pub(crate) autotest_expr_received: bool,
    pub(crate) autotest_speech_received: bool,
    pub(crate) autotest_ragdoll_pose_received: bool,
    pub(crate) autotest_anim_event_received: bool,
    pub(crate) loose_item_accum_secs: f32,
    pub(crate) peer_save_accum_secs: f32,
    pub(crate) prev_local_pos: Option<NetVec3>,
    pub(crate) prev_local_rot: NetQuat,
    pub(crate) tracked_loose_items: HashMap<PersistentGuid, TrackedLooseItem>,
    pub(crate) loose_item_out_seq: HashMap<PersistentGuid, u16>,
    pub(crate) loose_item_seq_filter: LooseItemSequenceFilter,

    pub(crate) mode: NetMode,
    pub(crate) local_peer_id: u32,
    pub(crate) host_peer_id: u32,
    pub(crate) host_epoch: u16,
    pub(crate) profile: PlayerProfile,
    pub(crate) profile_path: Option<PathBuf>,
    pub(crate) world_peers_path: Option<PathBuf>,
    pub(crate) world_peers: WorldPeersSave,
    pub(crate) discovery: Option<DiscoveryWorker>,
    pub(crate) browser_rooms: Vec<RoomSummary>,
    pub(crate) browser_ping_ms: Option<f32>,
    pub(crate) browser_error: Option<String>,
    pub(crate) active_relay: Option<ActiveRelaySession>,
    pub(crate) pending_migration: Option<PendingHostMigration>,
    pub(crate) pending_relay_room_name: String,
    pub(crate) shadow_ledger: ShadowLedger,
    pub(crate) available_presets: Vec<String>,
    pub(crate) presets_enumerated_in_world: bool,
    pub(crate) local_preset_applied_in_world: bool,

    pub(crate) local_scene_handle: i32,
    pub(crate) in_playable_world: bool,
    pub(crate) session_entered_playable_world: bool,
    pub(crate) last_local_char_ptr: usize,
    pub(crate) prev_loading_scenes: bool,
    pub(crate) pre_deck_load_gravity: Option<GravityState>,
    pub(crate) gravity_poll_accum_secs: f32,
    pub(crate) last_broadcast_gravity: Option<GravityState>,
    pub(crate) latest_host_gravity: Option<GravityState>,
    pub(crate) chat_rp_seq: u64,
    pub(crate) local_appearance: CharacterAppearance,
    pub(crate) local_nickname_char_ptr: usize,
    pub(crate) local_voice_muted_char_ptr: usize,

    pub(crate) suppress_client_ai: bool,
    pub(crate) loading_barrier_active: bool,
    pub(crate) loading_pending_peers: Vec<u32>,

    pub(crate) pending_host_handshakes: VecDeque<PeerInfo>,
    pub(crate) pending_world_load_path: Option<PathBuf>,
    pub(crate) pending_host_worn_snapshot: Option<PendingHostWornSnapshot>,
    pub(crate) awaiting_host_snapshot_load: bool,
    pub(crate) expecting_migration_resume: bool,
    pub(crate) awaiting_snapshot_load_finish: bool,
    pub(crate) snapshot_load_started_in_world: bool,
    pub(crate) snapshot_load_pre_local_char_ptr: usize,
    pub(crate) saw_loading_scenes_true: bool,
    pub(crate) snapshot_scene_loaded_seen: bool,
    pub(crate) snapshot_load_wait_ticks: u32,
    pub(crate) pending_return_to_main_menu: bool,
    pub(crate) last_scene_load_time_secs: f64,
    pub(crate) snapshot_status: String,
    pub(crate) snapshot_progress: Option<(u32, u32)>,

    pub(crate) runtime: Option<NetRuntime>,
    pub(crate) hooks: Option<GameplayHooks>,
    pub(crate) scene_bridge: SceneSyncBridge,
    pub(crate) door_sync_guard: DoorSyncGuard,
    pub(crate) ownership: OwnershipTable,
    pub(crate) carry_table: CarryTable,
    pub(crate) carry_auto_drop_sent_for: Option<u32>,
    pub(crate) holding_remote_controller: bool,
    pub(crate) paired_remote_peer_id: Option<u32>,
    pub(crate) timed_locks: TimedLockTable,
    pub(crate) timed_lock_broadcast_accum_secs: f32,
    pub(crate) visible_timed_locks: Vec<TimedLockInfo>,
    pub(crate) peers: BTreeMap<u32, RemotePeerState>,
    pub(crate) counters: PacketCounters,
    pub(crate) log: VecDeque<LogEntry>,
    pub(crate) autotest: Option<AutotestDriver>,
}

impl Default for MultiplayerController {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiplayerController {
    pub fn new() -> Self {
        let profile = PlayerProfile::default();
        let local_appearance = CharacterAppearance {
            template_name: profile.preset.clone(),
            ..CharacterAppearance::default()
        };
        Self {
            epoch: Instant::now(),
            sim_time_secs: 0.0,
            transform_accum_secs: 0.0,
            vitals_accum_secs: 0.0,
            vitals_heartbeat_secs: 0.0,
            vitals_out_seq: 1,
            last_sent_vitals: None,
            splats_accum_secs: 0.0,
            last_sent_splats: None,
            sit_poll_accum_secs: 0.0,
            last_sent_sit: None,
            last_remote_vitals: HashMap::new(),
            last_remote_splats: HashMap::new(),
            last_remote_sit: HashMap::new(),
            autotest_expr_received: false,
            autotest_speech_received: false,
            autotest_ragdoll_pose_received: false,
            autotest_anim_event_received: false,
            loose_item_accum_secs: 0.0,
            peer_save_accum_secs: 0.0,
            prev_local_pos: None,
            prev_local_rot: NetQuat::IDENTITY,
            tracked_loose_items: HashMap::new(),
            loose_item_out_seq: HashMap::new(),
            loose_item_seq_filter: LooseItemSequenceFilter::new(),
            mode: NetMode::Offline,
            local_peer_id: 0,
            host_peer_id: HOST_PEER_ID,
            host_epoch: 1,
            profile,
            profile_path: None,
            world_peers_path: None,
            world_peers: WorldPeersSave::default(),
            discovery: None,
            browser_rooms: Vec::new(),
            browser_ping_ms: None,
            browser_error: None,
            active_relay: None,
            pending_migration: None,
            pending_relay_room_name: String::new(),
            shadow_ledger: ShadowLedger::new(),
            available_presets: merge_available_presets(&[]),
            presets_enumerated_in_world: false,
            local_preset_applied_in_world: false,
            local_scene_handle: 0,
            in_playable_world: false,
            session_entered_playable_world: false,
            last_local_char_ptr: 0,
            prev_loading_scenes: false,
            pre_deck_load_gravity: None,
            gravity_poll_accum_secs: 0.0,
            last_broadcast_gravity: None,
            latest_host_gravity: None,
            chat_rp_seq: 1,
            local_appearance,
            local_nickname_char_ptr: 0,
            local_voice_muted_char_ptr: 0,
            suppress_client_ai: false,
            loading_barrier_active: false,
            loading_pending_peers: Vec::new(),
            pending_host_handshakes: VecDeque::new(),
            pending_world_load_path: None,
            pending_host_worn_snapshot: None,
            awaiting_host_snapshot_load: false,
            expecting_migration_resume: false,
            awaiting_snapshot_load_finish: false,
            snapshot_load_started_in_world: false,
            snapshot_load_pre_local_char_ptr: 0,
            saw_loading_scenes_true: false,
            snapshot_scene_loaded_seen: false,
            snapshot_load_wait_ticks: 0,
            pending_return_to_main_menu: false,
            last_scene_load_time_secs: 0.0,
            snapshot_status: String::new(),
            snapshot_progress: None,
            runtime: None,
            hooks: None,
            scene_bridge: SceneSyncBridge::new(),
            door_sync_guard: DoorSyncGuard::new(),
            ownership: OwnershipTable::new(),
            carry_table: CarryTable::new(),
            carry_auto_drop_sent_for: None,
            holding_remote_controller: false,
            paired_remote_peer_id: None,
            timed_locks: TimedLockTable::new(),
            timed_lock_broadcast_accum_secs: 0.0,
            visible_timed_locks: Vec::new(),
            peers: BTreeMap::new(),
            counters: PacketCounters::default(),
            log: VecDeque::with_capacity(MAX_UI_LOG_ENTRIES),
            autotest: AutotestDriver::from_env(),
        }
    }

    /// Load persistent `profile.json` and `worlds/latest.peers.json` from `Mods\data\multiplayer\`.
    pub fn load_persistent_state(&mut self) {
        match default_profile_path() {
            Ok(path) => match load_or_create_profile(&path) {
                Ok(loaded) => {
                    self.profile = loaded;
                    self.local_appearance.template_name = self.profile.preset.clone();
                    self.profile_path = Some(path.clone());
                    log_info_host(
                        "mp",
                        format!(
                            "loaded profile uid={} name='{}' preset='{}' ({})",
                            self.profile.player_uid,
                            self.profile.player_name,
                            self.profile.preset,
                            path.display()
                        ),
                    );
                }
                Err(err) => {
                    log_warn_host("mp", format!("profile load failed: {err}"));
                }
            },
            Err(err) => {
                log_warn_host("mp", format!("mod data dir unavailable for profile: {err}"));
            }
        }

        if let Ok(peers_path) = default_world_peers_path() {
            self.world_peers = load_world_peers(&peers_path);
            self.world_peers_path = Some(peers_path);
        }
        let _ = self.ensure_discovery_worker();
    }

    pub(crate) fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    pub(crate) fn set_mode(&mut self, mode: NetMode) {
        self.mode = mode;
        self.suppress_client_ai = mode == NetMode::Client;
        SUPPRESS_CLIENT_AI.store(self.suppress_client_ai, Ordering::Release);
        let connected = mode != NetMode::Offline;
        MP_CONNECTED.store(connected, Ordering::Release);
        set_character_voices_muted(connected);
        if Il2CppApi::get().is_some() {
            if let Some(lc) =
                unsafe { read_local_character() }.filter(|&ch| unsafe { is_unity_object_alive(ch) })
            {
                unsafe { sync_character_voice_audio_mute(lc, connected) };
                self.local_voice_muted_char_ptr = if connected { lc as usize } else { 0 };
            } else {
                self.local_voice_muted_char_ptr = 0;
            }
            unsafe {
                self.scene_bridge
                    .avatars()
                    .sync_all_avatars_voice_mute(connected);
            }
        } else if !connected {
            self.local_voice_muted_char_ptr = 0;
        }
    }

    pub(crate) fn peer_display_name(&self, peer_id: u32) -> String {
        self.peers
            .get(&peer_id)
            .map(|p| p.info.name.clone())
            .unwrap_or_else(|| format!("Peer #{peer_id}"))
    }

    /// Broadcast an automatic proximity `/me` RP chat line for a player-to-player interaction (`#415`).
    pub(crate) fn emit_auto_rp_interaction(&mut self, action: AutoRpInteraction<'_>) {
        let formatted = format_auto_rp_action(&self.profile.player_name, action);
        if let Some(rt) = &self.runtime {
            let _ = rt.send(GameToNet::SendChat(formatted));
        } else {
            self.push_log(LogKind::Chat, None, formatted);
        }
    }

    pub(crate) fn sync_local_nickname_override(&mut self, il2cpp_ready: bool) {
        if self.mode == NetMode::Offline {
            if self.local_nickname_char_ptr != 0 {
                NicknameOverrides::global().remove(self.local_nickname_char_ptr);
                self.local_nickname_char_ptr = 0;
            }
            return;
        }
        if !il2cpp_ready {
            return;
        }
        let current_ptr = unsafe { read_local_character() }
            .filter(|&ch| unsafe { is_unity_object_alive(ch) })
            .map(|ch| ch as usize)
            .unwrap_or(0);
        if current_ptr != self.local_nickname_char_ptr {
            if self.local_nickname_char_ptr != 0 {
                NicknameOverrides::global().remove(self.local_nickname_char_ptr);
            }
            self.local_nickname_char_ptr = current_ptr;
        }
        if current_ptr != 0 {
            NicknameOverrides::global().set(current_ptr, &self.profile.player_name);
        }
    }

    pub(crate) fn push_log(
        &mut self,
        kind: LogKind,
        sender: Option<String>,
        text: impl Into<String>,
    ) {
        let text = text.into();
        let abi_lvl = match kind {
            LogKind::Error => fots_modloader_abi::LOG_ERROR,
            _ => fots_modloader_abi::LOG_INFO,
        };
        crate::plugin::log_to_host(abi_lvl, &text);
        if kind == LogKind::Chat {
            crate::plugin::push_chat_line_to_host(sender.as_deref(), &text);
        }
        if self.log.len() >= MAX_UI_LOG_ENTRIES {
            self.log.pop_front();
        }
        self.log.push_back(LogEntry {
            timestamp_ms: self.now_ms(),
            kind,
            sender,
            text,
        });
    }

    pub(crate) fn flush_world_peers_to_disk(&mut self) {
        if self.mode != NetMode::Host {
            return;
        }
        for peer in self.peers.values() {
            if !peer.info.player_uid.is_empty() && peer.last_pos != NetVec3::ZERO {
                self.world_peers.upsert(
                    &peer.info.player_uid,
                    peer.info.name.clone(),
                    peer.info.preset.clone(),
                    peer.last_pos,
                    peer.last_rot,
                );
            }
        }
        if let Some(path) = &self.world_peers_path {
            if let Err(err) = save_world_peers(path, &self.world_peers) {
                log_warn_host("mp", format!("failed to save world peers: {err}"));
            }
        }
    }

    /// Read-only access to the mirrored 2-tier object ownership table.
    #[inline]
    pub fn ownership(&self) -> &OwnershipTable {
        &self.ownership
    }

    /// Returns `true` when connected as a non-host client (Host-only AI policy).
    #[inline]
    pub fn suppress_client_ai(&self) -> bool {
        self.suppress_client_ai
    }

    /// Returns `true` when a deferred `GameManager::GoToMainMenu` return is armed after a Client
    /// disconnected from a loaded or loading Host world.
    #[inline]
    pub fn is_pending_return_to_main_menu(&self) -> bool {
        self.pending_return_to_main_menu
    }

    pub(crate) fn should_arm_return_to_main_menu(&self, prev_mode: NetMode) -> bool {
        if prev_mode != NetMode::Client {
            return false;
        }
        self.in_playable_world
            || self.awaiting_snapshot_load_finish
            || self.pending_world_load_path.is_some()
    }

    /// Returns `true` while a Client is still waiting to receive and finish loading the Host's
    /// world snapshot (so old-scene `SceneReady`, transforms, vitals, hooks, and avatar binds
    /// never fire prematurely when joining from an already-loaded playable scene, `#385`).
    #[inline]
    pub(crate) fn is_client_awaiting_snapshot(&self) -> bool {
        self.mode == NetMode::Client
            && (self.awaiting_host_snapshot_load
                || self.awaiting_snapshot_load_finish
                || self.pending_world_load_path.is_some())
    }

    /// Auto-disconnect when a previously in-world Multiplayer session settles back in Main Menu
    /// (`!is_playing && !loading_scenes && !loading_game`, `#385`/`#409`), leaving Main Menu joins
    /// and mid-load scene transitions untouched.
    pub(crate) fn maybe_auto_disconnect_on_main_menu(
        &mut self,
        is_playing: bool,
        loading_scenes: bool,
        loading_game: bool,
    ) -> bool {
        if self.mode != NetMode::Offline
            && self.session_entered_playable_world
            && !is_playing
            && !loading_scenes
            && !loading_game
            && !self.is_client_awaiting_snapshot()
        {
            self.disconnect_internal("returned to Main Menu", false);
            return true;
        }
        false
    }

    /// Install toggleable gameplay hooks once `GameAssembly.dll` (`Il2CppApi`) is ready.
    pub fn init_hooks(&mut self) -> Result<(), String> {
        if self.hooks.is_some() {
            return Ok(());
        }
        if Il2CppApi::get().is_none() {
            self.push_log(
                LogKind::System,
                None,
                "Il2CppApi not ready; deferring gameplay hook install",
            );
            return Ok(());
        }
        match unsafe { GameplayHooks::install() } {
            Ok(hooks) => {
                self.hooks = Some(hooks);
                self.push_log(LogKind::System, None, "Co-op gameplay hooks installed");
                Ok(())
            }
            Err(err) => {
                self.push_log(LogKind::Error, None, format!("Hook install failed: {err}"));
                Err(err)
            }
        }
    }

    /// Install toggleable gameplay hooks via `fots-loader`'s central [`fots_modloader_abi::HookApi`].
    pub fn init_hooks_via_host(
        &mut self,
        hook_api: fots_modloader_abi::HookApi,
    ) -> Result<(), String> {
        if self.hooks.is_some() {
            return Ok(());
        }
        match unsafe { GameplayHooks::install_via_host(hook_api) } {
            Ok(hooks) => {
                self.hooks = Some(hooks);
                self.push_log(
                    LogKind::System,
                    None,
                    "Co-op gameplay hooks installed (host HookApi)",
                );
                Ok(())
            }
            Err(err) => {
                self.push_log(
                    LogKind::Error,
                    None,
                    format!("Host hook install failed: {err}"),
                );
                Err(err)
            }
        }
    }

    pub(crate) fn reset_session_state(&mut self) {
        self.set_mode(NetMode::Offline);
        self.local_peer_id = 0;
        self.host_peer_id = HOST_PEER_ID;
        self.host_epoch = 1;
        self.pending_migration = None;
        self.shadow_ledger.clear();
        self.loading_barrier_active = false;
        self.loading_pending_peers.clear();
        self.pending_host_handshakes.clear();
        self.pending_world_load_path = None;
        self.pending_host_worn_snapshot = None;
        self.awaiting_host_snapshot_load = false;
        self.expecting_migration_resume = false;
        self.awaiting_snapshot_load_finish = false;
        self.snapshot_load_started_in_world = false;
        self.snapshot_load_pre_local_char_ptr = 0;
        self.saw_loading_scenes_true = false;
        self.snapshot_scene_loaded_seen = false;
        self.snapshot_load_wait_ticks = 0;
        self.session_entered_playable_world = false;
        self.pre_deck_load_gravity = None;
        self.gravity_poll_accum_secs = 0.0;
        self.last_broadcast_gravity = None;
        self.latest_host_gravity = None;
        self.snapshot_status.clear();
        self.snapshot_progress = None;
        self.peers.clear();
        self.ownership.clear();
        self.door_sync_guard.clear();
        self.clear_all_carry_state(false);
        clear_all_peer_bound_arms();
        crate::avatar::clear_local_injector_effects();
        self.holding_remote_controller = false;
        self.paired_remote_peer_id = None;
        self.timed_locks.clear();
        self.timed_lock_broadcast_accum_secs = 0.0;
        self.visible_timed_locks.clear();
        self.tracked_loose_items.clear();
        self.loose_item_out_seq.clear();
        self.loose_item_seq_filter.clear();
        self.vitals_accum_secs = 0.0;
        self.vitals_heartbeat_secs = 0.0;
        self.vitals_out_seq = 1;
        self.last_sent_vitals = None;
        self.splats_accum_secs = 0.0;
        self.last_sent_splats = None;
        self.sit_poll_accum_secs = 0.0;
        self.last_sent_sit = None;
        crate::avatar::clear_local_injector_effects();
        self.holding_remote_controller = false;
        self.timed_locks.clear();
        self.timed_lock_broadcast_accum_secs = 0.0;
        self.visible_timed_locks.clear();
        self.last_remote_vitals.clear();
        self.last_remote_splats.clear();
        self.last_remote_sit.clear();
        self.autotest_expr_received = false;
        self.autotest_speech_received = false;
        self.autotest_ragdoll_pose_received = false;
        self.autotest_anim_event_received = false;
        clear_security_throttle_cache();
        clear_vocal_cooldown_cache();
        self.scene_bridge.clear();
        self.local_nickname_char_ptr = 0;
        self.local_voice_muted_char_ptr = 0;
        NicknameOverrides::global().clear();
    }

    pub(crate) fn disconnect_internal(&mut self, reason: &str, arm_return_to_main_menu: bool) {
        let prev_mode = self.mode;
        let should_return =
            arm_return_to_main_menu && self.should_arm_return_to_main_menu(prev_mode);
        set_outbound_sync_enabled(false);
        set_mp_time_lock_active(false);
        let _ = drain_local_events();
        self.flush_world_peers_to_disk();
        self.leave_active_relay_room();
        if let Some(mut rt) = self.runtime.take() {
            rt.shutdown();
            self.push_log(LogKind::System, None, format!("Disconnected ({reason})"));
        }
        self.clear_all_carry_state(reason != "shutdown");
        self.reset_session_state();
        self.counters = PacketCounters::default();

        if should_return {
            self.pending_return_to_main_menu = true;
            const MSG: &str = "Disconnected from Host — returning to Main Menu";
            self.push_log(LogKind::System, None, MSG);
            crate::plugin::push_chat_line_to_host(Some("System"), MSG);
        }
    }

    /// Returns `true` when the player is currently inside an active playable level (not Main Menu
    /// or mid-load) and therefore allowed to host a multiplayer room (`#260`).
    ///
    /// Pure read of `self.in_playable_world` (updated strictly inside `tick()` on the Unity main
    /// thread after `GameManager::Update` begins, NEVER invoking IL2CPP during `fots_plugin_init`
    /// or `snapshot()` before `il2cpp_init`, `#291`).
    #[inline]
    pub(crate) fn is_hosting_allowed(&self) -> bool {
        self.in_playable_world
    }

    /// Notify controller of a Unity scene load on the main thread (single/full load default).
    pub fn on_scene_loaded(&mut self, scene_handle: i32) {
        self.on_scene_loaded_with_mode(scene_handle, 0);
    }

    /// Notify controller of a Unity scene load on the main thread with its `LoadSceneMode`
    /// (`0 = Single`, `1 = Additive`). Preserves remote avatars, worn items, active carry,
    /// bound arms, ownership, and outbound sync across in-world additive elevator deck streams
    /// (`#400`/`#401`).
    pub fn on_scene_loaded_with_mode(&mut self, scene_handle: i32, mode: i32) {
        let il2cpp_ready = Il2CppApi::get().is_some();
        let cur_local_char_ptr = if il2cpp_ready {
            unsafe { read_local_character() }
                .filter(|&ch| unsafe { is_unity_object_alive(ch) })
                .map_or(0, |ch| ch as usize)
        } else {
            self.last_local_char_ptr
        };
        let loading_game = if il2cpp_ready {
            unsafe { is_game_manager_loading_game() }
        } else {
            false
        };

        if is_additive_deck_stream(
            mode,
            self.in_playable_world,
            self.awaiting_snapshot_load_finish,
            loading_game,
            self.last_local_char_ptr,
            cur_local_char_ptr,
        ) {
            if il2cpp_ready {
                unsafe {
                    self.scene_bridge
                        .avatars()
                        .preserve_avatars_for_additive_deck_stream();
                    self.scene_bridge.refresh_scene_objects();
                }
            }
            self.replay_all_pending_entities();
            self.push_log(
                LogKind::System,
                None,
                format!(
                    "Additive deck scene loaded (handle={scene_handle}, mode={mode}) — preserving avatars, clothes, and carry"
                ),
            );
            return;
        }

        set_outbound_sync_enabled(false);
        self.last_scene_load_time_secs = self.sim_time_secs;
        let _ = drain_local_events();
        self.local_scene_handle = scene_handle;
        self.last_local_char_ptr = if il2cpp_ready { cur_local_char_ptr } else { 0 };
        if !il2cpp_ready {
            self.in_playable_world = scene_handle != 0;
            if self.in_playable_world
                && self.mode != NetMode::Offline
                && !self.is_client_awaiting_snapshot()
            {
                self.session_entered_playable_world = true;
            }
        }
        self.prev_local_pos = None;
        self.local_voice_muted_char_ptr = 0;
        self.sit_poll_accum_secs = 0.0;
        self.last_sent_sit = None;
        crate::avatar::clear_local_injector_effects();
        self.holding_remote_controller = false;
        self.timed_locks.clear();
        self.timed_lock_broadcast_accum_secs = 0.0;
        self.visible_timed_locks.clear();
        self.presets_enumerated_in_world = false;
        self.local_preset_applied_in_world = false;
        if self.awaiting_snapshot_load_finish {
            self.snapshot_scene_loaded_seen = true;
        }
        for peer in self.peers.values_mut() {
            peer.interp.clear();
            peer.bind_cooldown_secs = 0.0;
        }
        self.ownership.clear();
        self.door_sync_guard.clear();
        self.clear_all_carry_state(il2cpp_ready && cur_local_char_ptr != 0);
        clear_all_peer_bound_arms();
        self.tracked_loose_items.clear();
        self.loose_item_out_seq.clear();
        self.loose_item_seq_filter.clear();
        self.vitals_accum_secs = 0.0;
        self.vitals_heartbeat_secs = 0.0;
        self.last_sent_vitals = None;
        self.splats_accum_secs = 0.0;
        self.last_sent_splats = None;
        clear_security_throttle_cache();
        clear_vocal_cooldown_cache();
        self.scene_bridge.clear();
        self.local_nickname_char_ptr = 0;
        self.local_voice_muted_char_ptr = 0;
        NicknameOverrides::global().clear();
        if Il2CppApi::get().is_some() {
            unsafe {
                self.scene_bridge.refresh_scene_objects();
            }
        }
        if !il2cpp_ready && scene_handle == 0 {
            let _ = self.maybe_auto_disconnect_on_main_menu(false, false, false);
        } else if il2cpp_ready {
            let is_playing =
                unsafe { crate::avatar::read_world_ready_flags() }.is_some_and(|(p, _)| p);
            if !is_playing && !loading_game {
                let _ = self.maybe_auto_disconnect_on_main_menu(false, false, false);
            }
        }
        if !self.is_client_awaiting_snapshot() {
            if let Some(rt) = &self.runtime {
                let _ = rt.send(GameToNet::NotifySceneLoaded { scene_handle });
            }
        }
        self.push_log(
            LogKind::System,
            None,
            format!("Scene loaded (handle={scene_handle})"),
        );
    }

    /// Read-only access to the mirrored active carry-pair table (`#297`).
    #[inline]
    pub fn carry_table(&self) -> &CarryTable {
        &self.carry_table
    }

    /// Synchronize the lockless carry-state mirror queried by `CanExecuteOperation`,
    /// `ExecuteOperation`, and `ActionManager::CarryPutdown` hooks.
    pub(crate) fn sync_carry_hook_state(&self) {
        let (carrying_target, carrying_style) = self
            .carry_table
            .carrying(self.local_peer_id)
            .map_or((0, None), |(target, style)| (target, Some(style)));
        let carried_by = self
            .carry_table
            .carried_by(self.local_peer_id)
            .map_or(0, |(carrier, _)| carrier);
        let mut busy = Vec::with_capacity(self.carry_table.len() * 2);
        for (&carrier, &(carried, _)) in self.carry_table.map() {
            busy.push(carrier);
            busy.push(carried);
        }
        set_local_carry_hook_state(carrying_target, carrying_style, carried_by, &busy);
    }

    /// Clear all active carry state, optionally detaching local/remote carry attachments & physics
    /// when currently in a playable world (`self.in_playable_world && Il2CppApi::get().is_some()`).
    pub(crate) fn clear_all_carry_state(&mut self, run_il2cpp_cleanup: bool) {
        let prev_carrying = self.carry_table.carrying(self.local_peer_id);
        let prev_carried = self.carry_table.carried_by(self.local_peer_id);
        let remote_carriers: Vec<u32> = self
            .carry_table
            .map()
            .keys()
            .copied()
            .filter(|&cid| cid != self.local_peer_id)
            .collect();
        let all_carried: Vec<u32> = self
            .carry_table
            .map()
            .values()
            .map(|&(carried, _)| carried)
            .collect();
        self.carry_table.clear();
        self.carry_auto_drop_sent_for = None;
        self.sync_carry_hook_state();
        for carried_id in all_carried {
            self.scene_bridge
                .avatars_mut()
                .set_peer_carry_anchor_override(carried_id, None);
        }

        if !run_il2cpp_cleanup || !self.in_playable_world || Il2CppApi::get().is_none() {
            return;
        }
        let local_char = unsafe { read_local_character() };
        if let Some(lc) = local_char {
            if prev_carrying.is_some() {
                let _ = unsafe { remove_local_carrier_attachment(lc) };
            }
            if let Some((carrier_id, style)) = prev_carried {
                let clone_opt = self.scene_bridge.avatars().bound_raw_ptr(carrier_id);
                let _ = unsafe { stop_local_carried_physics(lc, clone_opt, style) };
            }
            for carrier_id in remote_carriers {
                if let Some(clone_ptr) = self.scene_bridge.avatars().bound_raw_ptr(carrier_id) {
                    let _ = unsafe { set_remote_carrier_attachment(clone_ptr, lc, None) };
                }
            }
        }
    }

    /// Clean up any active carry pair involving a departing `peer_id` before unbinding its avatar.
    pub(crate) fn cleanup_carry_for_departed_peer(&mut self, departed_peer_id: u32) {
        let local_was_carrying = self
            .carry_table
            .carrying(self.local_peer_id)
            .is_some_and(|(cid, _)| cid == departed_peer_id);
        let local_was_carried = self
            .carry_table
            .carried_by(self.local_peer_id)
            .filter(|&(carrier, _)| carrier == departed_peer_id);
        let other_carrier_dropping_departed: Option<u32> = self
            .carry_table
            .carried_by(departed_peer_id)
            .map(|(carrier, _)| carrier)
            .filter(|&carrier| carrier != self.local_peer_id && carrier != departed_peer_id);

        let cleared = self.carry_table.remove_peer(departed_peer_id);
        for pkt in &cleared {
            if let crate::protocol::Packet::CarryState {
                carried_peer_id, ..
            } = *pkt
            {
                self.scene_bridge
                    .avatars_mut()
                    .set_peer_carry_anchor_override(carried_peer_id, None);
            }
        }
        if self.carry_auto_drop_sent_for == Some(departed_peer_id) {
            self.carry_auto_drop_sent_for = None;
        }
        if !cleared.is_empty() {
            self.sync_carry_hook_state();
        }
        if !self.in_playable_world || Il2CppApi::get().is_none() {
            return;
        }
        if let Some(lc) = unsafe { read_local_character() } {
            if local_was_carrying {
                let _ = unsafe { remove_local_carrier_attachment(lc) };
            }
            if let Some((carrier_id, style)) = local_was_carried {
                let clone_opt = self.scene_bridge.avatars().bound_raw_ptr(carrier_id);
                let _ = unsafe { stop_local_carried_physics(lc, clone_opt, style) };
            }
            if let Some(other_carrier) = other_carrier_dropping_departed {
                if let Some(clone_ptr) = self.scene_bridge.avatars().bound_raw_ptr(other_carrier) {
                    let _ = unsafe { set_remote_carrier_attachment(clone_ptr, lc, None) };
                }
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

    /// Apply an authoritative `CarryState` transition (from Host or offline test/fallback)
    /// updating `carry_table`, `shadow_ledger`, hook state, and carrier/carried visuals & physics.
    pub(crate) fn apply_carry_state_change(
        &mut self,
        carrier_peer_id: u32,
        carried_peer_id: u32,
        style: Option<CarryStyle>,
    ) {
        let prev_carrying = self.carry_table.carrying(self.local_peer_id);
        let prev_carried = self.carry_table.carried_by(self.local_peer_id);

        self.shadow_ledger
            .record_carry_state(carrier_peer_id, carried_peer_id, style);
        self.carry_table
            .apply_authoritative(carrier_peer_id, carried_peer_id, style);
        if style.is_none()
            && carrier_peer_id == self.local_peer_id
            && self
                .carry_auto_drop_sent_for
                .is_some_and(|cid| carried_peer_id == 0 || cid == carried_peer_id)
        {
            self.carry_auto_drop_sent_for = None;
        }
        self.sync_carry_hook_state();

        let peer_label = |peers: &BTreeMap<u32, RemotePeerState>, pid: u32| -> String {
            peers
                .get(&pid)
                .map(|p| p.info.name.clone())
                .unwrap_or_else(|| format!("Peer #{pid}"))
        };

        let il2cpp_live = self.in_playable_world && Il2CppApi::get().is_some();
        let local_char = il2cpp_live
            .then(|| unsafe { read_local_character() })
            .flatten();

        match style {
            Some(s) => {
                if carried_peer_id != self.local_peer_id && il2cpp_live {
                    let carrier_char = if carrier_peer_id == self.local_peer_id {
                        local_char
                    } else {
                        self.scene_bridge.avatars().bound_raw_ptr(carrier_peer_id)
                    };
                    let anchor =
                        carrier_char.and_then(|c| unsafe { resolve_character_carry_anchor(c, s) });
                    self.scene_bridge
                        .avatars_mut()
                        .set_peer_carry_anchor_override(carried_peer_id, anchor);
                }
                if carrier_peer_id == self.local_peer_id {
                    self.carry_auto_drop_sent_for = None;
                    if let Some(lc) = local_char {
                        let _ = unsafe { crate::avatar::apply_local_carrier_attachment(lc, s) };
                    }
                    let name = peer_label(&self.peers, carried_peer_id);
                    self.push_log(
                        LogKind::System,
                        None,
                        format!("Carrying {name} (#{carried_peer_id}, {})", s.label()),
                    );
                } else {
                    if let (Some(lc), Some(carrier_clone)) = (
                        local_char,
                        self.scene_bridge.avatars().bound_raw_ptr(carrier_peer_id),
                    ) {
                        let _ =
                            unsafe { set_remote_carrier_attachment(carrier_clone, lc, Some(s)) };
                    }
                    if carried_peer_id == self.local_peer_id {
                        let name = peer_label(&self.peers, carrier_peer_id);
                        self.push_log(
                            LogKind::System,
                            None,
                            format!("{name} (#{carrier_peer_id}) picked you up ({})", s.label()),
                        );
                    }
                }
            }
            None => {
                if carried_peer_id != 0 {
                    self.scene_bridge
                        .avatars_mut()
                        .set_peer_carry_anchor_override(carried_peer_id, None);
                }
                if let Some((prev_cid, _)) = prev_carrying {
                    if carrier_peer_id == self.local_peer_id {
                        self.scene_bridge
                            .avatars_mut()
                            .set_peer_carry_anchor_override(prev_cid, None);
                    }
                }
                if carrier_peer_id == self.local_peer_id
                    || prev_carrying.is_some_and(|(cid, _)| cid == carried_peer_id)
                {
                    if let Some(lc) = local_char {
                        let _ = unsafe { remove_local_carrier_attachment(lc) };
                    }
                    let name = peer_label(&self.peers, carried_peer_id);
                    self.push_log(
                        LogKind::System,
                        None,
                        format!("Put down {name} (#{carried_peer_id})"),
                    );
                } else if let (Some(lc), Some(carrier_clone)) = (
                    local_char,
                    self.scene_bridge.avatars().bound_raw_ptr(carrier_peer_id),
                ) {
                    let _ = unsafe { set_remote_carrier_attachment(carrier_clone, lc, None) };
                }

                if let Some((prev_carrier, prev_style)) = prev_carried {
                    if prev_carrier == carrier_peer_id || carried_peer_id == self.local_peer_id {
                        if let Some(lc) = local_char {
                            let clone_opt = self.scene_bridge.avatars().bound_raw_ptr(prev_carrier);
                            let _ =
                                unsafe { stop_local_carried_physics(lc, clone_opt, prev_style) };
                        }
                        let name = peer_label(&self.peers, prev_carrier);
                        self.push_log(LogKind::System, None, format!("{name} put you down"));
                    }
                }
            }
        }
    }

    /// Produce an immutable [`MpUiSnapshot`] for UI rendering.
    pub fn snapshot(&self) -> MpUiSnapshot {
        let carrying_peer_name = self
            .carry_table
            .carrying(self.local_peer_id)
            .map(|(carried_id, _)| self.peer_display_name(carried_id));
        let paired_remote_peer_name = self
            .paired_remote_peer_id
            .map(|pid| self.peer_display_name(pid));
        let locked_peer_items = self.collect_locked_peer_items();
        let active_timed_locks = if self.mode == NetMode::Host {
            self.timed_locks.snapshot_for_viewer(self.local_peer_id)
        } else {
            self.visible_timed_locks.clone()
        };
        let peers = self
            .peers
            .iter()
            .map(|(&peer_id, st)| PeerSnapshot {
                peer_id,
                player_uid: st.info.player_uid.clone(),
                name: st.info.name.clone(),
                preset: st.info.preset.clone(),
                rtt_ms: st.rtt_ms,
                pos: st.last_pos,
                scene_handle: st.scene_handle,
                proxy_bound: self.scene_bridge.has_remote_proxy(peer_id),
                bound_avatar_name: self.scene_bridge.bound_avatar_name(peer_id),
                appearance: st.info.appearance.clone(),
            })
            .collect();

        MpUiSnapshot {
            mode: self.mode,
            bound_addr: self.runtime.as_ref().map(NetRuntime::bound_addr),
            local_peer_id: self.local_peer_id,
            host_peer_id: self.host_peer_id,
            host_epoch: self.host_epoch,
            active_room_id: self.active_relay.as_ref().map(|r| r.room_id),
            active_room_name: self
                .active_relay
                .as_ref()
                .map(|r| r.room_name.clone())
                .unwrap_or_default(),
            migrating_host: self.pending_migration.is_some(),
            local_uid: self.profile.player_uid.clone(),
            local_name: self.profile.player_name.clone(),
            local_preset: self.profile.preset.clone(),
            discovery_url: self.profile.discovery_url.clone(),
            default_room_name: self.profile.room_name.clone(),
            default_max_players: self.profile.max_players,
            last_direct_addr: self.profile.last_direct_addr.clone(),
            browser_rooms: self.browser_rooms.clone(),
            browser_ping_ms: self.browser_ping_ms,
            browser_error: self.browser_error.clone(),
            available_presets: self.available_presets.clone(),
            local_scene_handle: self.local_scene_handle,
            local_pos: self.prev_local_pos.unwrap_or(NetVec3::ZERO),
            in_playable_world: self.in_playable_world,
            hooks_installed: self.hooks.is_some(),
            suppress_client_ai: self.suppress_client_ai,
            loading_barrier_active: self.loading_barrier_active,
            loading_pending_peers: self.loading_pending_peers.clone(),
            snapshot_status: self.snapshot_status.clone(),
            snapshot_progress: self.snapshot_progress,
            carrying_peer_name,
            holding_remote_controller: self.holding_remote_controller,
            paired_remote_peer_id: self.paired_remote_peer_id,
            paired_remote_peer_name,
            locked_peer_items,
            active_timed_locks,
            peers,
            recent_log: self.log.iter().cloned().collect(),
            counters: self.counters,
        }
    }

    /// Cleanly tear down transport, discovery worker, hooks, persistent peer saves, and avatars.
    pub fn shutdown(&mut self) {
        self.disconnect_internal("shutdown", false);
        if let Some(mut disc) = self.discovery.take() {
            disc.shutdown();
        }
        self.pending_return_to_main_menu = false;
        self.hooks = None;
    }
}
