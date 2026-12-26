//! Pure-Rust `renet2` + `renet2_netcode` UDP transport runtime (Host & Client) on a dedicated
//! OS thread bridged to Unity main thread via lock-free `crossbeam-channel` queues.
//!
//! Critical FotS tuning:
//! - Netcode disconnect timeout is configured to **60 seconds** (`NETCODE_TIMEOUT_SECS = 60`)
//!   because `sharedassets2.assets` takes ~29s to load and default 5-15s timeouts drop clients mid-load.
//! - Channels:
//!   - `Ch0` (`SendType::Unreliable`): 25 Hz `PlayerTransform` with `u16` wraparound stale-packet drop.
//!   - `Ch1` (`SendType::ReliableOrdered`): handshake, doors, elevators, teleports, appearance, chat,
//!     ownership locks, and 60s scene loading barrier.
//!   - `Ch2` (`SendType::ReliableUnordered`): one-shot SFX/VFX/notifications.

mod client;
mod client_commands;
pub mod items_ledger;
pub mod relay_socket;
pub(crate) mod server;
mod server_commands;
mod server_packets;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_items;

pub use items_ledger::{
    EntityLedgerRecord, HostEntityLedger, ItemOwnerArbitration, LooseItemSequenceFilter,
};
pub use relay_socket::{
    bind_random_free_udp_port, decode_relay_token_hex, measure_udp_ping_ms,
    peer_id_from_virtual_addr, virtual_peer_addr, RelayControlEvent, RelayHeader,
    RelaySocketConfig, RelaySocketHandle, RelayUdpSocket, DEFAULT_FREE_PORT_MAX,
    DEFAULT_FREE_PORT_MIN,
};

use crate::controller::shadow_ledger::PromotedHostState;
use crate::profile::{generate_player_uid, DEFAULT_PRESET};
use crate::protocol::{
    seq_more_recent, CarryStyle, Channel, CharacterAnimEventData, CharacterAppearance,
    CharacterExpressionData, CharacterSitState, CharacterSpeechData, CharacterSplatsData,
    CharacterVitalsData, CharacterVocalData, DeviceControlKind, DoorAction, ElevatorAction,
    ItemLockSyncData, ItemOwnerSyncData, ItemQuantitySyncData, ItemSecuritySyncData, LeashEntry,
    LooseItemTransformData, NetQuat, NetVec3, OwnershipKind, Packet, PeerActionKind, PeerInfo,
    PersistentGuid, PlayerRagdollPoseData, SpawnEntityData, TetherSyncData, TimedLockInfo,
    RENET_PROTOCOL_ID,
};
use crate::ui_state::{NetMode, PacketCounters};
pub(crate) use client::client_send_pkt;
use crossbeam_channel::{Receiver, Sender};
use renet2::{ChannelConfig, ConnectionConfig, SendType};
use renet2_netcode::{ConnectToken, NETCODE_KEY_BYTES};
pub(crate) use server::{server_broadcast_pkt, server_send_pkt};
use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Critical FotS netcode timeout: 60 seconds (accommodates ~29s `sharedassets2.assets` loads).
pub const NETCODE_TIMEOUT_SECS: i32 = 60;

/// Token expiry window in seconds (generous for LAN/Tailscale clock skew).
const TOKEN_EXPIRE_SECS: u64 = 300;

/// Maximum concurrent client slots on the Listen-Server host.
pub(crate) const MAX_CLIENTS: usize = 8;

/// Dedicated net thread tick period (10 ms = 100 Hz).
pub(crate) const NET_TICK_PERIOD: Duration = Duration::from_millis(10);

/// Periodic stats / RTT emission interval.
pub(crate) const STATS_INTERVAL: Duration = Duration::from_millis(250);

static NEXT_CLIENT_ID: AtomicU64 = AtomicU64::new(1);

/// Build the 3-channel `renet2` [`ConnectionConfig`] shared by Host and Client.
pub fn build_connection_config() -> ConnectionConfig {
    let channels = vec![
        ChannelConfig {
            channel_id: Channel::UnreliableSequenced as u8,
            max_memory_usage_bytes: 2 * 1024 * 1024,
            send_type: SendType::Unreliable {
                ordered_reliable_substrate: false,
            },
        },
        ChannelConfig {
            channel_id: Channel::ReliableOrdered as u8,
            max_memory_usage_bytes: 16 * 1024 * 1024,
            send_type: SendType::ReliableOrdered {
                resend_time: Duration::from_millis(100),
            },
        },
        ChannelConfig {
            channel_id: Channel::ReliableUnordered as u8,
            max_memory_usage_bytes: 2 * 1024 * 1024,
            send_type: SendType::ReliableUnordered {
                resend_time: Duration::from_millis(200),
            },
        },
    ];
    ConnectionConfig::from_shared_channels(channels)
}

/// Generate a `renet2_netcode` [`ConnectToken`] carrying the 60-second timeout policy.
pub fn generate_client_connect_token(
    current_time: Duration,
    client_id: u64,
    server_addr: SocketAddr,
) -> Result<ConnectToken, String> {
    ConnectToken::generate(
        current_time,
        RENET_PROTOCOL_ID,
        TOKEN_EXPIRE_SECS,
        client_id,
        NETCODE_TIMEOUT_SECS,
        0,
        vec![server_addr],
        None,
        &[0u8; NETCODE_KEY_BYTES],
    )
    .map_err(|e| format!("failed to generate ConnectToken: {e}"))
}

pub(crate) fn unix_now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

pub(crate) fn allocate_client_id() -> u64 {
    let seq = NEXT_CLIENT_ID.fetch_add(1, Ordering::Relaxed);
    let nanos = unix_now().subsec_nanos() as u64;
    (seq << 32) ^ nanos ^ 0x5A5A_1234_ABCD_0001
}

/// Tracks highest received `u16` sequence per peer on `Ch0` and rejects stale/duplicate frames.
#[derive(Debug, Default)]
pub struct Ch0SequenceFilter {
    last_seq: HashMap<u32, u16>,
}

impl Ch0SequenceFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if `seq` is strictly newer than the last accepted sequence for `peer_id`.
    pub fn accept(&mut self, peer_id: u32, seq: u16) -> bool {
        match self.last_seq.get(&peer_id).copied() {
            None => {
                self.last_seq.insert(peer_id, seq);
                true
            }
            Some(last) => {
                if seq_more_recent(seq, last) {
                    self.last_seq.insert(peer_id, seq);
                    true
                } else {
                    false
                }
            }
        }
    }

    pub fn remove(&mut self, peer_id: u32) {
        self.last_seq.remove(&peer_id);
    }
}

/// Authoritative active carry-pair table (`carrier_peer_id -> (carried_peer_id, CarryStyle)`)
/// enforcing strict mutual exclusion: no self-carry, and neither carrier nor carried peer may
/// already be carrying or being carried (`#297`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CarryTable {
    active: HashMap<u32, (u32, CarryStyle)>,
}

impl CarryTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.active.clear();
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.active.len()
    }

    #[inline]
    pub fn map(&self) -> &HashMap<u32, (u32, CarryStyle)> {
        &self.active
    }

    /// Returns `Some((carried_peer_id, style))` if `peer_id` is currently carrying someone.
    #[inline]
    pub fn carrying(&self, peer_id: u32) -> Option<(u32, CarryStyle)> {
        self.active.get(&peer_id).copied()
    }

    /// Returns `Some((carrier_peer_id, style))` if `peer_id` is currently being carried.
    #[inline]
    pub fn carried_by(&self, peer_id: u32) -> Option<(u32, CarryStyle)> {
        self.active
            .iter()
            .find_map(|(&carrier, &(carried, style))| {
                (carried == peer_id).then_some((carrier, style))
            })
    }

    /// Returns `true` if `peer_id` is currently either a carrier or being carried.
    #[inline]
    pub fn is_peer_busy(&self, peer_id: u32) -> bool {
        self.active.contains_key(&peer_id)
            || self.active.values().any(|&(carried, _)| carried == peer_id)
    }

    /// Host-authoritative start arbitration: rejects self-carry or any peer already busy in a carry.
    pub fn try_start(&mut self, carrier: u32, carried: u32, style: CarryStyle) -> Option<Packet> {
        if carrier == 0
            || carried == 0
            || carrier == carried
            || self.is_peer_busy(carrier)
            || self.is_peer_busy(carried)
        {
            return None;
        }
        self.active.insert(carrier, (carried, style));
        Some(Packet::CarryState {
            carrier_peer_id: carrier,
            carried_peer_id: carried,
            style: Some(style),
        })
    }

    /// Host-authoritative stop arbitration: allows `carrier` to put down their carried peer
    /// (`target_hint == 0` or matching `carried_peer_id`).
    pub fn stop(&mut self, carrier: u32, target_hint: u32) -> Option<Packet> {
        let (carried, _) = self.active.get(&carrier).copied()?;
        if target_hint != 0 && target_hint != carried {
            return None;
        }
        self.active.remove(&carrier);
        Some(Packet::CarryState {
            carrier_peer_id: carrier,
            carried_peer_id: carried,
            style: None,
        })
    }

    /// Mirror an authoritative `Packet::CarryState` transition on Clients / `ShadowLedger`.
    pub fn apply_authoritative(&mut self, carrier: u32, carried: u32, style: Option<CarryStyle>) {
        match style {
            Some(s) => {
                if carrier == 0 || carried == 0 || carrier == carried {
                    return;
                }
                self.active.retain(|&c, &mut (t, _)| {
                    c != carrier && t != carrier && c != carried && t != carried
                });
                self.active.insert(carrier, (carried, s));
            }
            None => {
                if let Some(&(cur_carried, _)) = self.active.get(&carrier) {
                    if carried == 0 || cur_carried == carried {
                        self.active.remove(&carrier);
                    }
                }
                if carried != 0 {
                    self.active.retain(|_, &mut (t, _)| t != carried);
                }
            }
        }
    }

    /// Clear any active carry involving `peer_id` (as carrier OR carried) and return the
    /// authoritative release packets (`style: None`) to broadcast.
    pub fn remove_peer(&mut self, peer_id: u32) -> Vec<Packet> {
        let mut removed = Vec::new();
        self.active.retain(|&carrier, &mut (carried, _)| {
            if carrier == peer_id || carried == peer_id {
                removed.push((carrier, carried));
                false
            } else {
                true
            }
        });
        removed.sort_unstable();
        removed
            .into_iter()
            .map(|(carrier_peer_id, carried_peer_id)| Packet::CarryState {
                carrier_peer_id,
                carried_peer_id,
                style: None,
            })
            .collect()
    }

    /// Build deterministic `Ch1` catchup packets for all active carry pairs.
    pub fn catchup_packets(&self) -> Vec<Packet> {
        let mut pairs: Vec<(u32, u32, CarryStyle)> = self
            .active
            .iter()
            .map(|(&carrier, &(carried, style))| (carrier, carried, style))
            .collect();
        pairs.sort_by_key(|&(carrier, carried, _)| (carrier, carried));
        pairs
            .into_iter()
            .map(
                |(carrier_peer_id, carried_peer_id, style)| Packet::CarryState {
                    carrier_peer_id,
                    carried_peer_id,
                    style: Some(style),
                },
            )
            .collect()
    }
}

/// Local movement and animator sample sent from Unity main thread at 25 Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalTransformSample {
    pub timestamp_ms: u64,
    pub pos: NetVec3,
    pub rot: NetQuat,
    pub vel: NetVec3,
    pub look_dir: NetVec3,
    pub stance: u8,
    pub anim_input: NetVec3,
    pub anim_horiz_mag: f32,
    pub is_grounded: bool,
    pub control_mode: u8,
    pub arms_alternate: i8,
    pub arms_horizontal: i8,
    pub arms_vertical: i8,
    pub guard_height: u8,
    pub override_arms_weight: u8,
}

/// Messages sent from Unity main thread to the background `renet2` network thread.
#[derive(Debug, Clone)]
pub enum GameToNet {
    SendTransform(LocalTransformSample),
    /// Diagnostic/test variant allowing an explicit `u16` sequence number on Ch0.
    SendTransformWithSeq {
        seq: u16,
        sample: LocalTransformSample,
    },
    DoorInteract {
        door_guid: PersistentGuid,
        action: DoorAction,
        locked: bool,
        open: bool,
    },
    ElevatorInteract {
        elevator_guid: PersistentGuid,
        action: ElevatorAction,
        target_floor_index: i32,
        cabin_pos: NetVec3,
    },
    TeleportPeer {
        target_peer_id: u32,
        pos: NetVec3,
        rot: NetQuat,
        reason: String,
    },
    UpdateAppearance(CharacterAppearance),
    UpdateName(String),
    SendChat(String),
    RequestOwnership {
        object_guid: PersistentGuid,
        kind: OwnershipKind,
        lock: bool,
    },
    ReleaseOwnership {
        object_guid: PersistentGuid,
    },
    /// Host starts a loading barrier for `scene_handle`; client marks itself ready for `scene_handle`.
    NotifySceneLoaded {
        scene_handle: i32,
    },
    /// Broadcast a one-shot SFX/VFX event over Ch2 (`ReliableUnordered`).
    TriggerOneShotEffect {
        kind: String,
        pos: NetVec3,
        param: f32,
    },
    /// Host main-thread response to `PeerHandshakePending`: sends `Welcome` + optional compressed snapshot chunks.
    CompletePeerWelcome {
        target_peer_id: u32,
        scene_handle: i32,
        spawn_pos: Option<NetVec3>,
        spawn_rot: Option<NetQuat>,
        snapshot_compressed: Option<Vec<u8>>,
    },
    SpawnEntity(SpawnEntityData),
    DespawnEntity {
        guid: PersistentGuid,
    },
    ItemOwnerSync(ItemOwnerSyncData),
    ItemLockSync(ItemLockSyncData),
    ItemSecuritySync(ItemSecuritySyncData),
    ItemQuantitySync(ItemQuantitySyncData),
    TetherSync(TetherSyncData),
    LooseItemTransform(LooseItemTransformData),
    RequestEntityState {
        guid: PersistentGuid,
    },
    SendCharacterVitals {
        data: CharacterVitalsData,
        reliable: bool,
    },
    SendCharacterExpression(CharacterExpressionData),
    SendCharacterSplats(CharacterSplatsData),
    SendCharacterVocal(CharacterVocalData),
    SendCharacterSpeech(CharacterSpeechData),
    SendRagdollPose(PlayerRagdollPoseData),
    SendCharacterAnimEvent(CharacterAnimEventData),
    SendPeerAction {
        target_peer_id: u32,
        action: PeerActionKind,
    },
    /// Host -> All authoritative `Proto.GravityManager` state (`Ch1`, `#400`/`#401`).
    BroadcastGravity {
        gravity: NetVec3,
        target_gravity: NetVec3,
        change_speed: f32,
    },
    /// Furniture sitting/lying `"Sit"` Animator layer state (`Ch1`, `#428`/`#431`).
    SendCharacterSitState(Option<CharacterSitState>),
    /// Directed Wave 2 Vibe/Shock Remote, Bio-Injector, or Timed Lock command (`Ch1`, `#448`).
    SendPeerDeviceControl {
        target_peer_id: u32,
        command: DeviceControlKind,
    },
    /// Host -> All timed-lock snapshot (server masks `remaining_secs = None` per hidden wearer, `#448`).
    BroadcastTimedLocks {
        locks: Vec<TimedLockInfo>,
    },
    Shutdown,
}

/// Events emitted by the background `renet2` network thread to the Unity main thread.
#[derive(Debug, Clone)]
pub enum NetToGame {
    Started {
        mode: NetMode,
        local_peer_id: u32,
        bound_addr: SocketAddr,
    },
    Connected {
        local_peer_id: u32,
        host_peer_id: u32,
        host_epoch: u16,
        scene_handle: i32,
        peers: Vec<PeerInfo>,
        spawn_pos: Option<NetVec3>,
        spawn_rot: Option<NetQuat>,
        expects_world_snapshot: bool,
    },
    Disconnected {
        reason: String,
    },
    /// Relay UDP `CTRL_HOST_MIGRATE` control push received from `fots-relay`.
    RelayHostMigrate {
        new_host_peer_id: u32,
        new_host_epoch: u16,
        departed_host_peer_id: u32,
        host_ready: bool,
    },
    /// Relay Client lost connection to the current Host without explicit shutdown; controller
    /// holds world state intact while awaiting automatic Host Migration election.
    RelayHostLost {
        former_host_peer_id: u32,
        reason: String,
    },
    /// Emitted once a newly promoted Relay Host has bound `RenetServer` for `host_epoch`.
    PromotedToHost {
        host_epoch: u16,
        local_peer_id: u32,
    },
    PeerHandshakePending {
        info: PeerInfo,
    },
    SnapshotProgress {
        sending: bool,
        completed_chunks: u32,
        total_chunks: u32,
    },
    WorldSnapshotReceived {
        transfer_id: u32,
        raw_save_bytes: Vec<u8>,
    },
    PeerJoined(PeerInfo),
    PeerLeft {
        peer_id: u32,
        reason: String,
    },
    PeerRttUpdated {
        peer_id: u32,
        rtt_ms: f32,
    },
    RemoteTransform {
        peer_id: u32,
        timestamp_ms: u64,
        pos: NetVec3,
        rot: NetQuat,
        vel: NetVec3,
        look_dir: NetVec3,
        stance: u8,
        anim_input: NetVec3,
        anim_horiz_mag: f32,
        is_grounded: bool,
        control_mode: u8,
        arms_alternate: i8,
        arms_horizontal: i8,
        arms_vertical: i8,
        guard_height: u8,
        override_arms_weight: u8,
    },
    ApplyDoorState {
        door_guid: PersistentGuid,
        action: DoorAction,
        locked: bool,
        open: bool,
        initiator_peer_id: u32,
    },
    ApplyElevatorSync {
        elevator_guid: PersistentGuid,
        action: ElevatorAction,
        target_floor_index: i32,
        cabin_pos: NetVec3,
        initiator_peer_id: u32,
    },
    ApplyTeleportOverride {
        target_peer_id: u32,
        seq: u32,
        pos: NetVec3,
        rot: NetQuat,
        reason: String,
    },
    ApplyAppearance {
        peer_id: u32,
        appearance: CharacterAppearance,
    },
    ChatReceived {
        sender_peer_id: u32,
        sender_name: String,
        text: String,
    },
    OwnershipGranted {
        object_guid: PersistentGuid,
        owner_peer_id: u32,
        kind: OwnershipKind,
        is_owner_locked: bool,
        generation: u32,
    },
    OwnershipDenied {
        object_guid: PersistentGuid,
        current_owner: u32,
        reason: String,
    },
    OwnershipReleased {
        object_guid: PersistentGuid,
        former_owner_peer_id: u32,
    },
    LoadingBarrierUpdate {
        active: bool,
        scene_handle: i32,
        pending_peers: Vec<u32>,
    },
    OneShotEffectReceived {
        kind: String,
        pos: NetVec3,
        param: f32,
    },
    ApplySpawnEntity(SpawnEntityData),
    ApplyDespawnEntity {
        guid: PersistentGuid,
        initiator_peer_id: u32,
    },
    ApplyItemOwnerSync(ItemOwnerSyncData),
    ApplyItemLockSync(ItemLockSyncData),
    ApplyItemSecuritySync(ItemSecuritySyncData),
    ApplyItemQuantitySync(ItemQuantitySyncData),
    ApplyTetherSync(TetherSyncData),
    ApplyLooseItemTransform(LooseItemTransformData),
    ApplyCharacterVitals(CharacterVitalsData),
    ApplyCharacterExpression(CharacterExpressionData),
    ApplyCharacterSplats(CharacterSplatsData),
    ApplyCharacterVocal(CharacterVocalData),
    ApplyCharacterSpeech(CharacterSpeechData),
    ApplyRagdollPose(PlayerRagdollPoseData),
    ApplyCharacterAnimEvent(CharacterAnimEventData),
    ApplyPeerAction {
        actor_peer_id: u32,
        action: PeerActionKind,
    },
    CarryStateChanged {
        carrier_peer_id: u32,
        carried_peer_id: u32,
        style: Option<CarryStyle>,
    },
    ApplyGravity {
        gravity: NetVec3,
        target_gravity: NetVec3,
        change_speed: f32,
    },
    ApplyCharacterSitState {
        peer_id: u32,
        sit: Option<CharacterSitState>,
    },
    ApplyPeerDeviceControl {
        actor_peer_id: u32,
        target_peer_id: u32,
        command: DeviceControlKind,
    },
    TimedLockStatusUpdated {
        locks: Vec<TimedLockInfo>,
    },
    LeashStateChanged {
        leashes: Vec<LeashEntry>,
    },
    StatsUpdated(PacketCounters),
    Error(String),
}

/// Startup parameters for hosting a room over `fots-relay` (`RelayUdpSocket`), either fresh
/// (`promoted_state = None`) or promoted from a surviving Client's [`PromotedHostState`].
pub struct RelayHostStartParams {
    pub relay_addr: SocketAddr,
    pub room_id: u16,
    pub local_peer_id: u32,
    pub host_epoch: u16,
    pub relay_token: [u8; 16],
    pub shared_udp: Option<Arc<UdpSocket>>,
    pub host_uid: String,
    pub host_name: String,
    pub host_preset: String,
    pub scene_handle: i32,
    pub appearance: CharacterAppearance,
    pub deferred_welcome: bool,
    pub promoted_state: Option<PromotedHostState>,
}

/// Startup parameters for joining or resuming a room over `fots-relay` (`RelayUdpSocket`).
pub struct RelayClientStartParams {
    pub relay_addr: SocketAddr,
    pub room_id: u16,
    pub local_peer_id: u32,
    pub host_peer_id: u32,
    pub host_epoch: u16,
    pub relay_token: [u8; 16],
    pub shared_udp: Option<Arc<UdpSocket>>,
    pub resume_epoch: Option<u16>,
    pub player_uid: String,
    pub name: String,
    pub preset: String,
    pub appearance: CharacterAppearance,
}

pub(crate) type ReadyBindInfo = (SocketAddr, Option<Arc<UdpSocket>>);

/// Handle to the dedicated `renet2` networking OS thread.
///
/// Dropping `NetRuntime` performs a clean disconnect/shutdown and joins the network thread.
pub struct NetRuntime {
    mode: NetMode,
    bound_addr: SocketAddr,
    relay_udp: Option<Arc<UdpSocket>>,
    to_net_tx: Sender<GameToNet>,
    from_net_rx: Receiver<NetToGame>,
    stop_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl NetRuntime {
    /// Start a Listen-Server host on `bind_addr` with immediate `Welcome` (compatibility helper).
    pub fn start_host(
        bind_addr: SocketAddr,
        host_name: String,
        scene_handle: i32,
        appearance: CharacterAppearance,
    ) -> Result<Self, String> {
        let preset = if appearance.template_name.trim().is_empty() {
            DEFAULT_PRESET.to_string()
        } else {
            appearance.template_name.clone()
        };
        Self::start_host_with_profile(
            bind_addr,
            generate_player_uid(),
            host_name,
            preset,
            scene_handle,
            appearance,
            false,
        )
    }

    /// Start a Listen-Server host with full profile identity and optional deferred `Welcome`.
    #[allow(clippy::too_many_arguments)]
    pub fn start_host_with_profile(
        bind_addr: SocketAddr,
        host_uid: String,
        host_name: String,
        host_preset: String,
        scene_handle: i32,
        appearance: CharacterAppearance,
        deferred_welcome: bool,
    ) -> Result<Self, String> {
        Self::spawn(
            NetMode::Host,
            move |to_net_rx, from_net_tx, stop, ready_tx| {
                server::run_host(
                    bind_addr,
                    host_uid,
                    host_name,
                    host_preset,
                    scene_handle,
                    appearance,
                    deferred_welcome,
                    to_net_rx,
                    from_net_tx,
                    stop,
                    ready_tx,
                );
            },
        )
    }

    /// Start a UDP client connecting to `server_addr` with 60s netcode timeout (compatibility helper).
    pub fn start_client(
        server_addr: SocketAddr,
        name: String,
        appearance: CharacterAppearance,
    ) -> Result<Self, String> {
        let preset = if appearance.template_name.trim().is_empty() {
            DEFAULT_PRESET.to_string()
        } else {
            appearance.template_name.clone()
        };
        Self::start_client_with_profile(
            server_addr,
            generate_player_uid(),
            name,
            preset,
            appearance,
        )
    }

    /// Start a UDP client with full persistent `player_uid` and chosen character `preset`.
    pub fn start_client_with_profile(
        server_addr: SocketAddr,
        player_uid: String,
        name: String,
        preset: String,
        appearance: CharacterAppearance,
    ) -> Result<Self, String> {
        Self::spawn(
            NetMode::Client,
            move |to_net_rx, from_net_tx, stop, ready_tx| {
                client::run_client(
                    server_addr,
                    player_uid,
                    name,
                    preset,
                    appearance,
                    to_net_rx,
                    from_net_tx,
                    stop,
                    ready_tx,
                );
            },
        )
    }

    /// Start a Relay Listen-Server host over `fots-relay` (fresh or promoted via `ShadowLedger`).
    pub fn start_relay_host(params: RelayHostStartParams) -> Result<Self, String> {
        Self::spawn(
            NetMode::Host,
            move |to_net_rx, from_net_tx, stop, ready_tx| {
                server::run_relay_host(params, to_net_rx, from_net_tx, stop, ready_tx);
            },
        )
    }

    /// Start a Relay UDP client over `fots-relay` (fresh join or zero-reload migration resume).
    pub fn start_relay_client(params: RelayClientStartParams) -> Result<Self, String> {
        Self::spawn(
            NetMode::Client,
            move |to_net_rx, from_net_tx, stop, ready_tx| {
                client::run_relay_client(params, to_net_rx, from_net_tx, stop, ready_tx);
            },
        )
    }

    fn spawn<F>(mode: NetMode, runner: F) -> Result<Self, String>
    where
        F: FnOnce(
                Receiver<GameToNet>,
                Sender<NetToGame>,
                Arc<AtomicBool>,
                Sender<Result<ReadyBindInfo, String>>,
            ) + Send
            + 'static,
    {
        let (to_net_tx, to_net_rx) = crossbeam_channel::unbounded();
        let (from_net_tx, from_net_rx) = crossbeam_channel::unbounded();
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);

        let thread = thread::Builder::new()
            .name("fots-mp-renet2".to_string())
            .spawn(move || runner(to_net_rx, from_net_tx, stop_bg, ready_tx))
            .map_err(|e| format!("failed to spawn net thread: {e}"))?;

        let (bound_addr, relay_udp) = match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(info)) => info,
            Ok(Err(err)) => {
                let _ = thread.join();
                return Err(err);
            }
            Err(_) => {
                stop_flag.store(true, Ordering::Release);
                let _ = thread.join();
                return Err("timed out waiting for renet2 UDP socket bind".to_string());
            }
        };

        Ok(Self {
            mode,
            bound_addr,
            relay_udp,
            to_net_tx,
            from_net_rx,
            stop_flag,
            thread: Some(thread),
        })
    }

    #[inline]
    pub fn mode(&self) -> NetMode {
        self.mode
    }

    #[inline]
    pub fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    /// Underlying shared OS UDP socket when running in Relay mode (reused across Host Migration).
    #[inline]
    pub fn shared_relay_udp(&self) -> Option<Arc<UdpSocket>> {
        self.relay_udp.as_ref().map(Arc::clone)
    }

    /// Enqueue a message from the Unity main thread to the background network thread (lock-free).
    pub fn send(&self, msg: GameToNet) -> Result<(), String> {
        self.to_net_tx
            .send(msg)
            .map_err(|_| "network runtime channel closed".to_string())
    }

    /// Non-blocking drain of pending events from the background network thread.
    #[inline]
    pub fn try_recv(&self) -> Option<NetToGame> {
        self.from_net_rx.try_recv().ok()
    }

    /// Direct reference to the incoming event receiver (for batch drains / tests).
    #[inline]
    pub fn receiver(&self) -> &Receiver<NetToGame> {
        &self.from_net_rx
    }

    /// Gracefully stop the network thread and wait for completion.
    pub fn shutdown(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        let _ = self.to_net_tx.send(GameToNet::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for NetRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}
