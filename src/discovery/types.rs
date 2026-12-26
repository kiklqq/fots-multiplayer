//! OpenAPI 3.1 JSON DTOs for the `fots-relay` Discovery Control Plane.

use core::fmt;
use serde::{Deserialize, Serialize};
use std::net::{SocketAddr, ToSocketAddrs};

/// Default local discovery URL (overridable in UI and `profile.json`).
pub const DEFAULT_DISCOVERY_URL: &str = "http://127.0.0.1:7780";

/// Public room status reported by `GET /v1/rooms`.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoomStatus {
    #[default]
    Open,
    Full,
    Loading,
}

impl RoomStatus {
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Full => "Full",
            Self::Loading => "Loading",
        }
    }
}

impl fmt::Display for RoomStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_label())
    }
}

/// Player identity submitted when creating or joining a discovery room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerIdentity {
    pub name: String,
    pub preset: String,
    pub player_uid: String,
}

/// Public player entry inside a [`RoomSummary`] or heartbeat response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomPlayerSummary {
    pub peer_id: u32,
    pub name: String,
    pub preset: String,
    pub is_host: bool,
}

/// `GET /v1/health` response payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub relay_udp_host: String,
    pub relay_udp_port: u16,
    #[serde(default)]
    pub uptime_s: u64,
    #[serde(default)]
    pub rooms_count: usize,
}

/// Public summary of an active room returned by `GET /v1/rooms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomSummary {
    pub room_id: u16,
    pub name: String,
    #[serde(default)]
    pub status: RoomStatus,
    #[serde(default)]
    pub has_password: bool,
    pub protocol_version: u16,
    pub player_count: u32,
    pub max_players: u32,
    #[serde(default)]
    pub players: Vec<RoomPlayerSummary>,
    pub host_peer_id: u32,
    pub host_epoch: u32,
    pub relay_udp_host: String,
    pub relay_udp_port: u16,
}

impl RoomSummary {
    pub fn resolve_relay_addr(&self) -> Result<SocketAddr, String> {
        resolve_host_port(&self.relay_udp_host, self.relay_udp_port)
    }
}

/// `GET /v1/rooms` response wrapper.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoomListResponse {
    #[serde(default)]
    pub rooms: Vec<RoomSummary>,
}

/// `POST /v1/rooms` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateRoomReq {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    pub max_players: u8,
    pub protocol_version: u16,
    pub host: PeerIdentity,
}

/// `POST /v1/rooms` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateRoomResp {
    pub room_id: u16,
    pub peer_id: u32,
    pub host_peer_id: u32,
    pub host_epoch: u32,
    pub relay_token: String,
    pub relay_udp_host: String,
    pub relay_udp_port: u16,
}

impl CreateRoomResp {
    pub fn resolve_relay_addr(&self) -> Result<SocketAddr, String> {
        resolve_host_port(&self.relay_udp_host, self.relay_udp_port)
    }
}

/// `POST /v1/rooms/:roomId/join` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRoomReq {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    pub protocol_version: u16,
    pub peer: PeerIdentity,
}

/// `POST /v1/rooms/:roomId/join` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRoomResp {
    pub room_id: u16,
    pub peer_id: u32,
    pub host_peer_id: u32,
    pub host_epoch: u32,
    pub relay_token: String,
    #[serde(default)]
    pub players: Vec<RoomPlayerSummary>,
    pub relay_udp_host: String,
    pub relay_udp_port: u16,
}

impl JoinRoomResp {
    pub fn resolve_relay_addr(&self) -> Result<SocketAddr, String> {
        resolve_host_port(&self.relay_udp_host, self.relay_udp_port)
    }
}

/// `POST /v1/rooms/:roomId/heartbeat` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatReq {
    pub peer_id: u32,
    pub relay_token: String,
    pub host_epoch: u32,
    pub loading_scenes: bool,
    pub name: String,
    pub preset: String,
}

/// `POST /v1/rooms/:roomId/heartbeat` and `/host-ready` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatResp {
    pub ok: bool,
    pub host_peer_id: u32,
    pub host_epoch: u32,
    pub host_ready: bool,
    #[serde(default)]
    pub players: Vec<RoomPlayerSummary>,
}

/// `POST /v1/rooms/:roomId/host-ready` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostReadyReq {
    pub peer_id: u32,
    pub relay_token: String,
    pub host_epoch: u32,
}

/// `POST /v1/rooms/:roomId/leave` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaveRoomReq {
    pub peer_id: u32,
    pub relay_token: String,
}

/// Resolve a `(host, port)` pair to an IPv4-preferred `SocketAddr`.
pub fn resolve_host_port(host: &str, port: u16) -> Result<SocketAddr, String> {
    let trimmed = host.trim();
    if trimmed.is_empty() || port == 0 {
        return Err(format!("invalid relay address '{host}:{port}'"));
    }
    let addrs: Vec<SocketAddr> = (trimmed, port)
        .to_socket_addrs()
        .map_err(|e| format!("failed to resolve relay UDP '{trimmed}:{port}': {e}"))?
        .collect();
    addrs
        .iter()
        .copied()
        .find(SocketAddr::is_ipv4)
        .or_else(|| addrs.first().copied())
        .ok_or_else(|| format!("no socket address resolved for '{trimmed}:{port}'"))
}
