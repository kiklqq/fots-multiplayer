//! OpenAPI 3.1 JSON DTOs for the `fots-relay` Discovery Control Plane.

use core::fmt;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};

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

    pub fn resolve_relay_addr_for(&self, discovery_url: &str) -> Result<SocketAddr, String> {
        resolve_host_port_for_discovery(discovery_url, &self.relay_udp_host, self.relay_udp_port)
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

    pub fn resolve_relay_addr_for(&self, discovery_url: &str) -> Result<SocketAddr, String> {
        resolve_host_port_for_discovery(discovery_url, &self.relay_udp_host, self.relay_udp_port)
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

    pub fn resolve_relay_addr_for(&self, discovery_url: &str) -> Result<SocketAddr, String> {
        resolve_host_port_for_discovery(discovery_url, &self.relay_udp_host, self.relay_udp_port)
    }
}

/// `POST /v1/rooms/:roomId/heartbeat` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatReq {
    pub peer_id: u32,
    pub relay_token: String,
    pub host_epoch: u32,
    pub loading_scenes: bool,
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub scene_handle: i32,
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

/// Returns `true` when `host` is empty, `localhost`, or a loopback/unspecified IP (`127.x.x.x`,
/// `0.0.0.0`, `::1`, `::`).
pub(crate) fn is_loopback_or_unspecified_host(host: &str) -> bool {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

/// Extract the bare host (without scheme, port, or path) from a Discovery URL such as
/// `http://144.31.7.86:7780/`, `https://relay.example.com/api`, or `144.31.7.86:7780`.
pub(crate) fn extract_url_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else if trimmed.contains("://") {
        return None;
    } else {
        trimmed
    };
    let authority = rest.split(['/', '?', '#']).next()?.trim();
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, hp)| hp)
        .trim();
    if host_port.is_empty() {
        return None;
    }
    let host = if let Some(inner) = host_port.strip_prefix('[') {
        let end = inner.find(']')?;
        &inner[..end]
    } else if let Some((h, port_str)) = host_port.rsplit_once(':') {
        if !h.contains(':') && !port_str.is_empty() && port_str.bytes().all(|b| b.is_ascii_digit())
        {
            h
        } else {
            host_port
        }
    } else {
        host_port
    };
    let host = host.trim();
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

/// Replace a loopback/unspecified `reported_host` (`127.0.0.1`, `localhost`, `0.0.0.0`, `::1`)
/// with the non-loopback host from `discovery_url` so remote relays started without
/// `RELAY_PUBLIC_HOST` still route UDP to the VPS (`#378`).
pub fn resolve_effective_relay_udp_host(discovery_url: &str, reported_host: &str) -> String {
    let trimmed = reported_host.trim();
    if is_loopback_or_unspecified_host(trimmed) {
        if let Some(url_host) = extract_url_host(discovery_url) {
            if !is_loopback_or_unspecified_host(&url_host) {
                return url_host;
            }
        }
    }
    trimmed.to_string()
}

/// If `reported_udp_addr` (`host:port` or `[ipv6]:port`) has a loopback/unspecified host while
/// `discovery_url` points to a non-loopback host, substitute the discovery host and preserve the
/// reported UDP port (`#378`).
pub fn resolve_effective_relay_udp_addr(discovery_url: &str, reported_udp_addr: &str) -> String {
    let trimmed = reported_udp_addr.trim();
    let parsed = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split_once("]:")
    } else {
        trimmed.rsplit_once(':')
    };
    let Some((host, port)) = parsed else {
        return trimmed.to_string();
    };
    let effective_host = resolve_effective_relay_udp_host(discovery_url, host);
    if effective_host.contains(':') {
        format!("[{effective_host}]:{port}")
    } else {
        format!("{effective_host}:{port}")
    }
}

/// Resolve a `(reported_host, port)` pair using `discovery_url` fallback when the relay reported a
/// loopback/unspecified host (`#378`).
pub fn resolve_host_port_for_discovery(
    discovery_url: &str,
    reported_host: &str,
    port: u16,
) -> Result<SocketAddr, String> {
    let host = resolve_effective_relay_udp_host(discovery_url, reported_host);
    resolve_host_port(&host, port)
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
