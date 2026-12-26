//! UI-framework-agnostic command and status snapshot types for `fots-host` (`egui` tab).

use crate::discovery::RoomSummary;
use crate::protocol::{
    CharacterAppearance, DeviceControlKind, LeashEntry, NetVec3, OwnershipKind, PeerActionKind,
    PersistentGuid, TimedLockInfo,
};
use std::net::SocketAddr;

/// Active networking topology role.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum NetMode {
    #[default]
    Offline,
    Host,
    Client,
}

/// Commands issued by UI/host threads and executed on the Unity main thread / net runtime.
#[derive(Debug, Clone, PartialEq)]
pub enum MpCommand {
    /// Start Direct IP / LAN Listen-Server UDP host bound to `0.0.0.0:port` (`port == 0` picks a
    /// random free port from `30000..=59999`).
    StartHost { port: u16, name: String },
    /// Connect as a Direct IP / LAN UDP client to a Listen-Server host.
    Connect { addr: SocketAddr, name: String },
    /// Create and host a room on the configured Discovery / Relay server (`fots-relay`).
    HostRelayRoom {
        room_name: String,
        password: Option<String>,
        max_players: u8,
        player_name: String,
    },
    /// Join an existing room on the configured Discovery / Relay server (`fots-relay`).
    JoinRelayRoom {
        room_id: u16,
        password: Option<String>,
        player_name: String,
    },
    /// Update and persist the Discovery / Relay HTTP base URL (e.g. `http://127.0.0.1:7780`).
    SetDiscoveryUrl(String),
    /// Trigger an immediate background refresh of `GET /v1/rooms` + UDP ping measurement.
    RefreshServerBrowser,
    /// Gracefully disconnect and stop the active network runtime (leaving any relay room).
    Disconnect,
    /// Save persistent client profile (`player_name`, `preset`) to `profile.json` and sync preset.
    SaveProfile { player_name: String, preset: String },
    /// Broadcast a text chat message.
    SendChat(String),
    /// Teleport local player to a connected peer's latest known position.
    TeleportToPeer(u32),
    /// Update and replicate local character appearance.
    UpdateAppearance(CharacterAppearance),
    /// Request 2-tier ownership lease over a persistent scene object.
    RequestOwnership {
        object_guid: PersistentGuid,
        kind: OwnershipKind,
        lock: bool,
    },
    /// Release ownership of a persistent scene object.
    ReleaseOwnership { object_guid: PersistentGuid },
    /// Emit a one-shot SFX/VFX notification over Ch2 (`ReliableUnordered`).
    TriggerOneShotEffect {
        kind: String,
        pos: NetVec3,
        param: f32,
    },
    /// Override the `suppress_client_ai` flag (automatically enabled on clients, disabled on host/offline).
    SetSuppressClientAi(bool),
    /// Put down the remote peer currently carried by the local player (`#297`).
    PutDownCarriedPeer,
    /// Host-authoritative gravity preset request (`#428` §4 / `#431` §1).
    SetGravity {
        label: String,
        gravity: NetVec3,
        change_speed: f32,
    },
    /// Pair or unpair the handheld Remote Controller to a peer (`#448`).
    PairRemotePeer(Option<u32>),
    /// Send a Wave 2 Vibe/Shock Remote, Bio-Injector, or Timed Lock command (`#448`).
    SendDeviceControl {
        target_peer_id: u32,
        command: DeviceControlKind,
    },
    /// Issue a Co-Op Leash action from the F9 Players UI (`Tie Here`, `Take`, length, `Yank`, `Unleash`, `#455`).
    LeashAction {
        target_peer_id: u32,
        action: PeerActionKind,
    },
}

/// Categorization for recent chat and replication log entries.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum LogKind {
    System,
    Chat,
    Door,
    Elevator,
    Teleport,
    Ownership,
    Error,
}

/// Single event/chat log entry displayed in the multiplayer UI panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub timestamp_ms: u64,
    pub kind: LogKind,
    pub sender: Option<String>,
    pub text: String,
}

/// Locked worn item on a connected peer eligible for a Host-authoritative timed lock (`#448`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedPeerItemSnapshot {
    pub item_guid: PersistentGuid,
    pub target_peer_id: u32,
    pub target_name: String,
    pub item_label: String,
}

/// Read-only view of a connected peer for UI rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct PeerSnapshot {
    pub peer_id: u32,
    pub player_uid: String,
    pub name: String,
    pub preset: String,
    pub rtt_ms: f32,
    pub pos: NetVec3,
    pub scene_handle: i32,
    pub proxy_bound: bool,
    pub bound_avatar_name: Option<String>,
    pub appearance: CharacterAppearance,
}

/// Cumulative UDP transport counters.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub struct PacketCounters {
    pub tx_packets: u64,
    pub rx_packets: u64,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
    pub dropped_stale_ch0: u64,
}

/// Thread-safe snapshot of multiplayer state returned by [`crate::ui_snapshot`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MpUiSnapshot {
    pub mode: NetMode,
    pub bound_addr: Option<SocketAddr>,
    pub local_peer_id: u32,
    /// Current authoritative host peer ID (`1` initially; updates dynamically on Host Migration).
    pub host_peer_id: u32,
    /// Current monotonic host epoch (`1` initially; increments on Host Migration).
    pub host_epoch: u16,
    /// Active `fots-relay` room ID (`None` in Direct IP / LAN or Offline mode).
    pub active_room_id: Option<u16>,
    /// Active `fots-relay` room name (empty when not in a relay room).
    pub active_room_name: String,
    /// `true` while seamless zero-reload Host Migration is in progress.
    pub migrating_host: bool,
    pub local_uid: String,
    pub local_name: String,
    pub local_preset: String,
    pub discovery_url: String,
    pub default_room_name: String,
    pub default_max_players: u8,
    pub last_direct_addr: String,
    /// Latest room list polled from `GET /v1/rooms` by the background discovery worker.
    pub browser_rooms: Vec<RoomSummary>,
    /// Latest measured UDP/HTTP RTT (ms) to the configured Discovery / Relay server.
    pub browser_ping_ms: Option<f32>,
    /// Last Discovery HTTP error (if server unreachable or join/create failed).
    pub browser_error: Option<String>,
    pub available_presets: Vec<String>,
    pub local_scene_handle: i32,
    pub local_pos: NetVec3,
    /// `true` only when in an active playable level (`isPlaying && !loadingScenes && localChar alive`),
    /// never in the Main Menu — gates hosting so rooms cannot be created from Main Menu (`#260`).
    pub in_playable_world: bool,
    pub hooks_installed: bool,
    /// `true` on connected non-host clients to disable local `BehaviorManager` AI ticks (Host-only AI).
    pub suppress_client_ai: bool,
    /// `true` while a scene/floor loading ready barrier is waiting for peers (60s timeout).
    pub loading_barrier_active: bool,
    /// Peer IDs still loading the current scene.
    pub loading_pending_peers: Vec<u32>,
    /// Human-readable world snapshot / avatar sync status banner text.
    pub snapshot_status: String,
    /// Active chunk transfer progress `(completed_chunks, total_chunks)` if transferring.
    pub snapshot_progress: Option<(u32, u32)>,
    /// Display name of the remote peer the local player is currently carrying, if any (`#297`).
    pub carrying_peer_name: Option<String>,
    /// `true` while the local player is holding a handheld Remote Controller (`dru_larus_1` / `tape_player_robert_on_sirens`, `#448`).
    pub holding_remote_controller: bool,
    /// Currently paired peer ID for the Remote Controller, if any (`#448`).
    pub paired_remote_peer_id: Option<u32>,
    /// Display name of the currently paired remote peer, if any (`#448`).
    pub paired_remote_peer_name: Option<String>,
    /// Locked worn items on connected peers eligible for timed locks (`#448`).
    pub locked_peer_items: Vec<LockedPeerItemSnapshot>,
    /// Active Host-authoritative timed locks (masked for hidden locks targeting local peer, `#448`).
    pub active_timed_locks: Vec<TimedLockInfo>,
    /// Active Host-authoritative co-op leashes (`#455`).
    pub active_leashes: Vec<LeashEntry>,
    pub peers: Vec<PeerSnapshot>,
    pub recent_log: Vec<LogEntry>,
    pub counters: PacketCounters,
}
