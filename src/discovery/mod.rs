//! Discovery HTTP/JSON client, OpenAPI 3.1 DTOs, and visibility-gated background browser poller
//! for `fots-relay`.

pub mod http;
pub mod types;
pub mod worker;

#[cfg(test)]
mod tests;

pub use http::DiscoveryHttpClient;
pub use types::{
    CreateRoomReq, CreateRoomResp, DEFAULT_DISCOVERY_URL, HealthResponse, HeartbeatReq,
    HeartbeatResp, HostReadyReq, JoinRoomReq, JoinRoomResp, LeaveRoomReq, PeerIdentity,
    RoomListResponse, RoomPlayerSummary, RoomStatus, RoomSummary, resolve_effective_relay_udp_addr,
    resolve_effective_relay_udp_host, resolve_host_port, resolve_host_port_for_discovery,
};
pub use worker::{
    BROWSER_VISIBLE_WINDOW_MS, DEFAULT_BROWSER_POLL_INTERVAL, DiscoveryCommand, DiscoveryEvent,
    DiscoveryWorker, clear_browser_visible, is_browser_recently_visible, mark_browser_visible,
};
