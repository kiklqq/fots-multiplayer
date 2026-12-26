//! Safe, idiomatic HTTP/HTTPS JSON client powered by `ureq 3` (`native-tls` / Windows SChannel)
//! for the `fots-relay` Discovery Control Plane.

use crate::discovery::types::{
    CreateRoomReq, CreateRoomResp, HealthResponse, HeartbeatReq, HeartbeatResp, HostReadyReq,
    JoinRoomReq, JoinRoomResp, LeaveRoomReq, RoomListResponse,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::time::{Duration, Instant};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::Agent;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const GLOBAL_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;

/// Normalize a user-supplied Discovery URL (`http://host:port`, `https://host/prefix`, or bare
/// `host:port`) into a canonical scheme-prefixed base URL without a trailing slash.
pub(crate) fn normalize_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("discovery URL is empty".to_string());
    }
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("https://", r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        ("http://", r)
    } else if trimmed.contains("://") {
        return Err(format!("unsupported URL scheme in '{raw}'"));
    } else {
        ("http://", trimmed)
    };
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() || rest.starts_with('/') {
        return Err(format!("missing host in discovery URL '{raw}'"));
    }
    Ok(format!("{scheme}{rest}"))
}

/// Blocking HTTP/HTTPS JSON client used exclusively on the background [`super::DiscoveryWorker`].
#[derive(Debug, Clone)]
pub struct DiscoveryHttpClient {
    base_url: String,
    agent: Agent,
}

impl DiscoveryHttpClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let agent: Agent = Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(GLOBAL_TIMEOUT))
            .http_status_as_error(false)
            .user_agent("fots-mp/1.0")
            .tls_config(tls)
            .build()
            .into();
        Self {
            base_url: base_url.into(),
            agent,
        }
    }

    #[inline]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn set_base_url(&mut self, url: impl Into<String>) {
        self.base_url = url.into();
    }

    /// `GET /v1/health` returning `(HealthResponse, http_rtt_ms)`.
    pub fn get_health(&self) -> Result<(HealthResponse, f32), String> {
        self.get_json("/v1/health")
    }

    /// `GET /v1/rooms` returning `(RoomListResponse, http_rtt_ms)`.
    pub fn list_rooms(&self) -> Result<(RoomListResponse, f32), String> {
        self.get_json("/v1/rooms")
    }

    /// `POST /v1/rooms`.
    pub fn create_room(&self, req: &CreateRoomReq) -> Result<CreateRoomResp, String> {
        self.post_json("/v1/rooms", req)
    }

    /// `POST /v1/rooms/{room_id}/join`.
    pub fn join_room(&self, room_id: u16, req: &JoinRoomReq) -> Result<JoinRoomResp, String> {
        self.post_json(&format!("/v1/rooms/{room_id}/join"), req)
    }

    /// `POST /v1/rooms/{room_id}/heartbeat`.
    pub fn heartbeat(&self, room_id: u16, req: &HeartbeatReq) -> Result<HeartbeatResp, String> {
        self.post_json(&format!("/v1/rooms/{room_id}/heartbeat"), req)
    }

    /// `POST /v1/rooms/{room_id}/host-ready`.
    pub fn host_ready(&self, room_id: u16, req: &HostReadyReq) -> Result<HeartbeatResp, String> {
        self.post_json(&format!("/v1/rooms/{room_id}/host-ready"), req)
    }

    /// `POST /v1/rooms/{room_id}/leave`.
    pub fn leave_room(&self, room_id: u16, req: &LeaveRoomReq) -> Result<(), String> {
        let path = format!("/v1/rooms/{room_id}/leave");
        let url = self.endpoint_url(&path)?;
        let mut resp = self
            .agent
            .post(&url)
            .header("Accept", "application/json")
            .send_json(req)
            .map_err(|e| format!("POST {path} failed: {e}"))?;
        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            Ok(())
        } else {
            let body = resp
                .body_mut()
                .with_config()
                .limit(MAX_RESPONSE_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            Err(format_http_error(&format!("POST {path}"), status, &body))
        }
    }

    fn endpoint_url(&self, endpoint: &str) -> Result<String, String> {
        let base = normalize_base_url(&self.base_url)?;
        let ep = endpoint.trim_start_matches('/');
        Ok(format!("{base}/{ep}"))
    }

    fn get_json<Resp: DeserializeOwned>(&self, path: &str) -> Result<(Resp, f32), String> {
        let url = self.endpoint_url(path)?;
        let started = Instant::now();
        let mut resp = self
            .agent
            .get(&url)
            .header("Accept", "application/json")
            .call()
            .map_err(|e| format!("GET {path} failed: {e}"))?;
        let status = resp.status().as_u16();
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|e| format!("GET {path} read body failed: {e}"))?;
        let elapsed_ms = started.elapsed().as_secs_f32() * 1000.0;
        let parsed = decode_json_response(&format!("GET {path}"), status, &body)?;
        Ok((parsed, elapsed_ms))
    }

    fn post_json<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        path: &str,
        req: &Req,
    ) -> Result<Resp, String> {
        let url = self.endpoint_url(path)?;
        let mut resp = self
            .agent
            .post(&url)
            .header("Accept", "application/json")
            .send_json(req)
            .map_err(|e| format!("POST {path} failed: {e}"))?;
        let status = resp.status().as_u16();
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|e| format!("POST {path} read body failed: {e}"))?;
        decode_json_response(&format!("POST {path}"), status, &body)
    }
}

fn decode_json_response<T: DeserializeOwned>(
    label: &str,
    status: u16,
    body: &[u8],
) -> Result<T, String> {
    if !(200..300).contains(&status) {
        return Err(format_http_error(label, status, body));
    }
    serde_json::from_slice(body)
        .map_err(|e| format!("{label} JSON decode failed (status {status}): {e}"))
}

pub(crate) fn format_http_error(label: &str, status: u16, body: &[u8]) -> String {
    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body) {
        if let Some(err_str) = val
            .get("error")
            .or_else(|| val.get("message"))
            .and_then(|v| v.as_str())
        {
            return format!("{label} HTTP {status}: {err_str}");
        }
    }
    let snippet = String::from_utf8_lossy(body);
    let trimmed = snippet.trim();
    if trimmed.is_empty() {
        format!("{label} HTTP {status}")
    } else {
        format!("{label} HTTP {status}: {trimmed}")
    }
}
