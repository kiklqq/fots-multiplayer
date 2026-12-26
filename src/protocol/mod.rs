//! Wire protocol types, sequence arithmetic, and `postcard` framing for `renet2` UDP co-op sync.

pub mod items;
pub mod snapshot;
#[cfg(test)]
mod tests;
pub mod vitals;

pub use items::{
    ItemLockSyncData, ItemOwnerSyncData, ItemQuantitySyncData, ItemSecuritySyncData,
    LooseItemTransformData, PeerId, SpawnEntityData, TargetRef, TetherSyncData, STATE_HEAL_PEER_ID,
};
pub use snapshot::{
    compress_world_snapshot, decompress_world_snapshot, extract_and_sanitize_client_snapshot,
    sanitize_client_snapshot, split_snapshot_chunks, HostTetherSnapshot, HostWornItemSnapshot,
    SanitizedSnapshot, SnapshotAssembler,
};
pub use vitals::{
    character_attitude, character_status, dequantize_signed_i8, dequantize_unit_u8,
    pack_smallest_three_quat, quantize_signed_f32, quantize_unit_f32, unpack_smallest_three_quat,
    AnimEventKind, CarryStyle, CharacterAnimEventData, CharacterExpressionData, CharacterSitState,
    CharacterSpeechData, CharacterSplatsData, CharacterVitalsData, CharacterVocalData,
    CharacterVocalEvent, DeviceControlKind, ExpressionAction, InjectorMode, LeashAnchor,
    LeashEntry, PeerActionKind, PlayerRagdollPoseData, ShockCommand, TimedLockInfo, VibeCommand,
    DEFAULT_PEER_PUSH_IMPULSE, RAGDOLL_CHILD_BONE_COUNT,
};

use core::fmt;
use fots_modloader_il2cpp::{Quaternion, Vector3};
use serde::{Deserialize, Serialize};

/// Protocol compatibility version exchanged during `Hello`/`Welcome`.
pub const PROTOCOL_VERSION: u16 = 10;

/// 64-bit `renet2_netcode` protocol identifier (unique to FotS co-op v1).
pub const RENET_PROTOCOL_ID: u64 = 0x464F_5453_434F_0001;

/// Default listen-server UDP port.
pub const DEFAULT_PORT: u16 = 7777;

/// Reserved peer ID assigned to the Listen-Server host.
pub const HOST_PEER_ID: u32 = 1;

/// Safe UDP payload ceiling avoiding IPv4 fragmentation on unreliable datagrams.
pub const MAX_DATAGRAM_BYTES: usize = 1400;

/// Maximum compressed payload bytes per `WorldSnapshotChunk` over `Ch1` (`ReliableOrdered`).
pub const SNAPSHOT_CHUNK_SIZE: usize = 32 * 1024;

/// Compare two `u16` sequence numbers accounting for 16-bit wraparound (RFC 1982).
///
/// Returns `true` if `s1` is strictly more recent than `s2`.
#[inline]
pub fn seq_more_recent(s1: u16, s2: u16) -> bool {
    ((s1 > s2) && (s1 - s2 <= 32_768)) || ((s1 < s2) && (s2 - s1 > 32_768))
}

/// Signed modular difference `newer - older` in `[-32768, 32767]`.
#[inline]
pub fn seq_diff(newer: u16, older: u16) -> i32 {
    (newer.wrapping_sub(older) as i16) as i32
}

/// Transport delivery channel mapped 1:1 to `renet2` channel IDs.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Channel {
    /// Ch0: `SendType::Unreliable` (25 Hz movement transforms with `u16` seq stale-drop).
    UnreliableSequenced = 0,
    /// Ch1: `SendType::ReliableOrdered` (handshake, doors, elevators, teleports, appearance, chat, ownership, loading barrier).
    ReliableOrdered = 1,
    /// Ch2: `SendType::ReliableUnordered` (one-shot SFX/VFX/notifications).
    ReliableUnordered = 2,
}

impl From<Channel> for u8 {
    #[inline]
    fn from(ch: Channel) -> Self {
        ch as u8
    }
}

/// Serializable 3D vector mirroring `UnityEngine.Vector3`.
#[derive(Debug, Copy, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NetVec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl NetVec3 {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub fn to_array(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }

    #[inline]
    pub fn from_array(a: [f32; 3]) -> Self {
        Self::new(a[0], a[1], a[2])
    }

    #[inline]
    pub fn length_sq(self) -> f32 {
        self.x * self.x + self.y * self.y + self.z * self.z
    }

    #[inline]
    pub fn length(self) -> f32 {
        self.length_sq().sqrt()
    }

    #[inline]
    pub fn normalized(self) -> Self {
        let len = self.length();
        if len > 1e-6 {
            Self::new(self.x / len, self.y / len, self.z / len)
        } else {
            Self::new(0.0, 0.0, 1.0)
        }
    }
}

impl From<Vector3> for NetVec3 {
    #[inline]
    fn from(v: Vector3) -> Self {
        Self {
            x: v.x,
            y: v.y,
            z: v.z,
        }
    }
}

impl From<NetVec3> for Vector3 {
    #[inline]
    fn from(v: NetVec3) -> Self {
        Self {
            x: v.x,
            y: v.y,
            z: v.z,
        }
    }
}

/// Serializable quaternion mirroring `UnityEngine.Quaternion`.
#[derive(Debug, Copy, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetQuat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl NetQuat {
    pub const IDENTITY: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 1.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    #[inline]
    pub fn to_array(self) -> [f32; 4] {
        [self.x, self.y, self.z, self.w]
    }

    #[inline]
    pub fn from_array(a: [f32; 4]) -> Self {
        Self::new(a[0], a[1], a[2], a[3])
    }

    #[inline]
    pub fn dot(self, rhs: Self) -> f32 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z + self.w * rhs.w
    }

    #[inline]
    pub fn normalized(self) -> Self {
        let len = self.dot(self).sqrt();
        if len > 1e-6 {
            Self::new(self.x / len, self.y / len, self.z / len, self.w / len)
        } else {
            Self::IDENTITY
        }
    }
}

impl Default for NetQuat {
    #[inline]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl From<Quaternion> for NetQuat {
    #[inline]
    fn from(q: Quaternion) -> Self {
        Self {
            x: q.x,
            y: q.y,
            z: q.z,
            w: q.w,
        }
    }
}

impl From<NetQuat> for Quaternion {
    #[inline]
    fn from(q: NetQuat) -> Self {
        Self {
            x: q.x,
            y: q.y,
            z: q.z,
            w: q.w,
        }
    }
}

/// Raw 16-byte `System.Guid` identifier read from `Proto.Persistent`.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct PersistentGuid(pub [u8; 16]);

impl PersistentGuid {
    pub const EMPTY: Self = Self([0u8; 16]);

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0 == [0u8; 16]
    }

    /// Parse a canonical `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` `System.Guid` string into the
    /// exact 16-byte mixed-endian layout produced by [`Display`] / `System.Guid`.
    pub fn parse_str(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        let mut parts = trimmed.split('-');
        let p0 = parts.next()?;
        let p1 = parts.next()?;
        let p2 = parts.next()?;
        let p3 = parts.next()?;
        let p4 = parts.next()?;
        if parts.next().is_some()
            || p0.len() != 8
            || p1.len() != 4
            || p2.len() != 4
            || p3.len() != 4
            || p4.len() != 12
        {
            return None;
        }
        let a = u32::from_str_radix(p0, 16).ok()?;
        let c = u16::from_str_radix(p1, 16).ok()?;
        let d = u16::from_str_radix(p2, 16).ok()?;
        let mut b = [0u8; 16];
        b[0..4].copy_from_slice(&a.to_le_bytes());
        b[4..6].copy_from_slice(&c.to_le_bytes());
        b[6..8].copy_from_slice(&d.to_le_bytes());
        let tail = format!("{p3}{p4}");
        for i in 0..8 {
            b[8 + i] = u8::from_str_radix(&tail[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(Self(b))
    }
}

impl fmt::Debug for PersistentGuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PersistentGuid({self})")
    }
}

impl fmt::Display for PersistentGuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        let a = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let c = u16::from_le_bytes([b[4], b[5]]);
        let d = u16::from_le_bytes([b[6], b[7]]);
        write!(
            f,
            "{a:08x}-{c:04x}-{d:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
        )
    }
}

/// Minimal player character customization descriptor synced on join and update.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CharacterAppearance {
    pub template_name: String,
    pub skin_tint: [f32; 4],
    pub roughness: f32,
    pub clothes_prefabs: Vec<String>,
}

impl Default for CharacterAppearance {
    fn default() -> Self {
        Self {
            template_name: String::new(),
            skin_tint: [1.0, 1.0, 1.0, 1.0],
            roughness: 0.5,
            clothes_prefabs: Vec::new(),
        }
    }
}

/// Public metadata for a connected peer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub peer_id: u32,
    pub player_uid: String,
    pub name: String,
    pub preset: String,
    pub appearance: CharacterAppearance,
}

/// Discrete replicated `Proto.Door` action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DoorAction {
    Unlock { with_sound: bool },
    Lock { with_sound: bool },
    Open { factor: f32, force: bool },
    Close { factor: f32, force: bool },
}

/// Discrete replicated `Proto.Elevator` / `Proto.ElevatorUI` action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ElevatorAction {
    Call { floor_index: i32, force: bool },
    StartMoving,
    UiButtonPressed { message: String },
}

/// 2-tier ownership lease semantics.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OwnershipKind {
    /// Held exclusively until explicitly released or owner disconnects.
    Exclusive,
    /// Dynamic physics lease that another peer may take over unless `is_owner_locked` is set.
    Transient,
}

/// Application-layer payload serialized with `postcard` over `renet2` channels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Packet {
    /// Client -> Host handshake request (Ch1).
    Hello {
        protocol_version: u16,
        player_uid: String,
        name: String,
        preset: String,
        appearance: CharacterAppearance,
        /// Present when reconnecting to a newly elected host after migration (`expects_world_snapshot = false`).
        resume_epoch: Option<u16>,
        /// Preserved room-stable `peer_id` across host migration (or Relay-assigned `peer_id`).
        previous_peer_id: Option<u32>,
    },
    /// Host -> Client handshake acceptance, spawn pose, and full peer list (Ch1).
    Welcome {
        assigned_peer_id: u32,
        /// Dynamic authoritative host peer ID for `host_epoch` (`HOST_PEER_ID = 1` in Direct IP mode).
        host_peer_id: u32,
        /// Monotonic host term (`1` initially; increments on every automatic host migration).
        host_epoch: u16,
        scene_handle: i32,
        peers: Vec<PeerInfo>,
        server_tick: u32,
        spawn_pos: Option<NetVec3>,
        spawn_rot: Option<NetQuat>,
        expects_world_snapshot: bool,
    },
    /// Host -> Client chunked zlib-compressed `.sav` snapshot payload (Ch1, each chunk <= 32 KiB).
    WorldSnapshotChunk {
        transfer_id: u32,
        chunk_index: u32,
        total_chunks: u32,
        data: Vec<u8>,
    },
    /// Host -> Clients notification that a peer joined (Ch1).
    PeerJoined(PeerInfo),
    /// Host -> Clients (or Client -> Host graceful disconnect) peer departure notice (Ch1).
    PeerLeft { peer_id: u32, reason: String },
    /// Application-level RTT probe (Ch0).
    Ping { nonce: u64, sent_ms: u64 },
    /// Application-level RTT probe response (Ch0).
    Pong { nonce: u64, echoed_ms: u64 },
    /// Owner-authoritative 25 Hz movement snapshot with `u16` seq for drop-stale (Ch0).
    PlayerTransform {
        peer_id: u32,
        seq: u16,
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
        /// Standing-mode individual arm controls (`Proto.Character` `+0x690/+0x694/+0x698/+0xD7C`).
        arms_alternate: i8,
        arms_horizontal: i8,
        arms_vertical: i8,
        guard_height: u8,
        /// Quantized `[0.0..=1.0]` weight of the Animator `"OverrideArms"` layer (`Shift` standing limb control).
        override_arms_weight: u8,
    },
    /// Client -> Host door interaction request (Ch1).
    DoorRequest {
        door_guid: PersistentGuid,
        action: DoorAction,
    },
    /// Host -> All authoritative door state broadcast (Ch1).
    DoorState {
        door_guid: PersistentGuid,
        action: DoorAction,
        locked: bool,
        open: bool,
        initiator_peer_id: u32,
    },
    /// Client -> Host elevator call/transition request (Ch1).
    ElevatorRequest {
        elevator_guid: PersistentGuid,
        action: ElevatorAction,
        cabin_pos: NetVec3,
    },
    /// Host -> All authoritative elevator event with cabin anchor (Ch1).
    ElevatorSync {
        elevator_guid: PersistentGuid,
        action: ElevatorAction,
        target_floor_index: i32,
        cabin_pos: NetVec3,
        initiator_peer_id: u32,
    },
    /// Host -> Peer sequence-stamped hard position override (Ch1).
    TeleportOverride {
        target_peer_id: u32,
        seq: u32,
        pos: NetVec3,
        rot: NetQuat,
        reason: String,
    },
    /// Peer appearance customization update (Ch1).
    AppearanceUpdate {
        peer_id: u32,
        appearance: CharacterAppearance,
    },
    /// Text chat message (Ch1).
    ChatMsg {
        sender_peer_id: u32,
        sender_name: String,
        text: String,
    },
    /// Client -> Host 2-tier ownership lease request (Ch1).
    OwnershipRequest {
        object_guid: PersistentGuid,
        kind: OwnershipKind,
        lock: bool,
    },
    /// Host -> All authoritative ownership grant broadcast (Ch1).
    OwnershipGrant {
        object_guid: PersistentGuid,
        owner_peer_id: u32,
        kind: OwnershipKind,
        is_owner_locked: bool,
        generation: u32,
    },
    /// Client -> Host / Host -> All ownership release notice (Ch1).
    OwnershipRelease {
        object_guid: PersistentGuid,
        former_owner_peer_id: u32,
    },
    /// Host -> All scene transition notification starting the 60s loading barrier (Ch1).
    SceneLoading { scene_handle: i32 },
    /// Client -> Host notification that local scene loading finished (Ch1).
    SceneReady { peer_id: u32, scene_handle: i32 },
    /// Host -> All notification that all peers are ready (or timeout elapsed) (Ch1).
    SceneBarrierCleared { scene_handle: i32 },
    /// One-shot SFX/VFX/notification broadcast on Ch2 (`ReliableUnordered`).
    OneShotEffect {
        kind: String,
        pos: NetVec3,
        param: f32,
    },
    /// Dynamic prefab spawn (`InstantiateItem` / `InstantiatePersistent`) on Ch1 (`ReliableOrdered`).
    SpawnEntity(SpawnEntityData),
    /// Unified entity destruction (`Persistent::DoDestroy`) on Ch1 (`ReliableOrdered`).
    DespawnEntity {
        guid: PersistentGuid,
        initiator_peer_id: PeerId,
    },
    /// Universal item ownership/attachment funnel (`Item::SetOwner` + atomic `replaceOnOwnerChange`) on Ch1.
    ItemOwnerSync(ItemOwnerSyncData),
    /// Container/locker/restraint lock toggle (`ItemLock::Lock`) on Ch1.
    ItemLockSync(ItemLockSyncData),
    /// Restraint struggle / lockpick progress (`ItemRestraint::SetSecurity`) on Ch1.
    ItemSecuritySync(ItemSecuritySyncData),
    /// Stack / consumable quantity update (`Item::SetQuantity`) on Ch1.
    ItemQuantitySync(ItemQuantitySyncData),
    /// Leash/rope tether state (`Tether::{Apply, Clear, SetTetherData}`) on Ch1.
    TetherSync(TetherSyncData),
    /// Loose world physics item transform (Ch0 while active, Ch1 when `settled == true`).
    LooseItemTransform(LooseItemTransformData),
    /// Client -> Host self-healing state request for an unknown or out-of-order `PersistentGuid` (Ch1).
    RequestEntityState { guid: PersistentGuid },
    /// Quantized character traits, emotions, and status flags (Ch0 4 Hz delta-gated, Ch1 on status edge).
    CharacterVitalsSync(CharacterVitalsData),
    /// Discrete facial/body expression start or stop event (Ch2 `ReliableUnordered`).
    CharacterExpressionSync(CharacterExpressionData),
    /// Serialized `CharacterModel` skin splats state (Ch1 `ReliableOrdered`).
    CharacterSplatsSync(CharacterSplatsData),
    /// Non-dialogue vocalizations, damage comments, impact SFX, and breathing cues (Ch2).
    CharacterVocalSync(CharacterVocalData),
    /// Spoken/emoted TIC dialogue or bark line with optional voice-clip node key (Ch2).
    CharacterSpeechSync(CharacterSpeechData),
    /// Full 16-bone ragdoll & limb-manipulation pose (`Ch0`, 25 Hz ONLY while `control_mode != 0`).
    PlayerRagdollPose(PlayerRagdollPoseData),
    /// Discrete action/one-shot animation (`Operation::PlayAnimation` / `PlayAnimationCoro`) on `Ch1`.
    CharacterAnimEvent(CharacterAnimEventData),
    /// Directed multiplayer peer interaction (`"Push"`, `"Help Up"`, carry requests) on `Ch1` (`ReliableOrdered`).
    PeerAction {
        actor_peer_id: PeerId,
        target_peer_id: PeerId,
        action: PeerActionKind,
    },
    /// Host-authoritative co-op carry state broadcast (`Ch1` `ReliableOrdered`, `#297`).
    /// `style: Some(s)` starts carrying `carried_peer_id` by `carrier_peer_id`; `style: None` stops.
    CarryState {
        carrier_peer_id: PeerId,
        carried_peer_id: PeerId,
        style: Option<CarryStyle>,
    },
    /// Host -> All authoritative `Proto.GravityManager` state (`Ch1`, `#400`/`#401`).
    GravitySync {
        gravity: NetVec3,
        target_gravity: NetVec3,
        change_speed: f32,
    },
    /// Furniture sitting/lying `"Sit"` Animator layer state (`Ch1`, `#428`/`#431`).
    CharacterSitSync {
        peer_id: PeerId,
        sit: Option<CharacterSitState>,
    },
    /// Directed Vibe/Shock Remote, Bio-Injector, or Timed Lock command (`Ch1`, `#448`).
    PeerDeviceControl {
        actor_peer_id: PeerId,
        target_peer_id: PeerId,
        command: DeviceControlKind,
    },
    /// Host-authoritative active timed locks snapshot (`Ch1`, `#448`).
    TimedLockStatus { locks: Vec<TimedLockInfo> },
    /// Host-authoritative active co-op leashes snapshot (`Ch1`, `#454`/`#455`).
    LeashState { leashes: Vec<LeashEntry> },
}

/// Optional explicit envelope struct retained for diagnostics/testing compatibility.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireEnvelope {
    pub channel: Channel,
    pub seq: u16,
    pub ack: u16,
    pub ack_bits: u32,
    pub payload: Packet,
}

/// Wire serialization/deserialization error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    EncodeFailed(String),
    DecodeFailed(String),
    DatagramTooLarge(usize),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EncodeFailed(e) => write!(f, "postcard encode failed: {e}"),
            Self::DecodeFailed(e) => write!(f, "postcard decode failed: {e}"),
            Self::DatagramTooLarge(n) => {
                write!(
                    f,
                    "encoded datagram ({n} bytes) exceeds MTU limit ({MAX_DATAGRAM_BYTES})"
                )
            }
        }
    }
}

impl std::error::Error for ProtocolError {}

/// Serialize a [`Packet`] with `postcard` for transmission on a `renet2` channel.
pub fn encode_packet(pkt: &Packet) -> Result<Vec<u8>, ProtocolError> {
    postcard::to_allocvec(pkt).map_err(|e| ProtocolError::EncodeFailed(e.to_string()))
}

/// Deserialize a [`Packet`] received from a `renet2` channel.
pub fn decode_packet(bytes: &[u8]) -> Result<Packet, ProtocolError> {
    postcard::from_bytes(bytes).map_err(|e| ProtocolError::DecodeFailed(e.to_string()))
}

/// Serialize a [`WireEnvelope`] with `postcard`.
pub fn encode_envelope(env: &WireEnvelope) -> Result<Vec<u8>, ProtocolError> {
    let bytes =
        postcard::to_allocvec(env).map_err(|e| ProtocolError::EncodeFailed(e.to_string()))?;
    if bytes.len() > MAX_DATAGRAM_BYTES {
        return Err(ProtocolError::DatagramTooLarge(bytes.len()));
    }
    Ok(bytes)
}

/// Deserialize a [`WireEnvelope`] from raw bytes.
pub fn decode_envelope(bytes: &[u8]) -> Result<WireEnvelope, ProtocolError> {
    postcard::from_bytes(bytes).map_err(|e| ProtocolError::DecodeFailed(e.to_string()))
}
