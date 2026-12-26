//! Non-blocking background Discovery worker thread (`crossbeam-channel`).
//!
//! Automatically polls `GET /v1/rooms` + measures real UDP `CTRL_PING`/`CTRL_PONG` RTT (with HTTP
//! RTT fallback) every `3.5s` **only** while the overlay Servers/Connect tab is actively drawn
//! (`mark_browser_visible()`), emitting zero network traffic when closed.

use crate::discovery::http::DiscoveryHttpClient;
use crate::discovery::types::{
    resolve_host_port, CreateRoomReq, CreateRoomResp, HeartbeatReq, HeartbeatResp, HostReadyReq,
    JoinRoomReq, JoinRoomResp, LeaveRoomReq, RoomSummary,
};
use crate::transport::relay_socket::measure_udp_ping_ms;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Default interval between background server-list polls while the browser tab is open.
pub const DEFAULT_BROWSER_POLL_INTERVAL: Duration = Duration::from_millis(3500);

/// Maximum age of [`LAST_BROWSER_VISIBLE_MS`] considered "currently open" (1 second).
pub const BROWSER_VISIBLE_WINDOW_MS: u64 = 1000;

const WORKER_IDLE_STEP: Duration = Duration::from_millis(150);
const UDP_PING_TIMEOUT: Duration = Duration::from_millis(600);

static LAST_BROWSER_VISIBLE_MS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Pure predicate deciding whether the Server Browser tab was drawn recently enough to keep
/// auto-polling active.
#[inline]
pub fn is_browser_recently_visible(now_ms: u64, last_visible_ms: u64, window_ms: u64) -> bool {
    last_visible_ms != 0 && now_ms.saturating_sub(last_visible_ms) <= window_ms
}

/// Lock-free heartbeat called from `plugin/ui.rs` on frames where the Servers/Connect browser tab
/// is actively visible. When the tab is closed, auto-polling stops automatically (0 B/s).
#[inline]
pub fn mark_browser_visible() {
    LAST_BROWSER_VISIBLE_MS.store(unix_now_ms(), Ordering::Release);
}

/// Clear the visibility timestamp (helper for tests / shutdown).
#[inline]
pub fn clear_browser_visible() {
    LAST_BROWSER_VISIBLE_MS.store(0, Ordering::Release);
}

/// Commands sent from the Unity main thread / UI to [`DiscoveryWorker`].
#[derive(Debug, Clone)]
pub enum DiscoveryCommand {
    SetDiscoveryUrl(String),
    RefreshNow,
    CheckHealth,
    MarkBrowserVisible,
    CreateRoom(CreateRoomReq),
    JoinRoom { room_id: u16, req: JoinRoomReq },
    SendHeartbeat { room_id: u16, req: HeartbeatReq },
    SendHostReady { room_id: u16, req: HostReadyReq },
    LeaveRoom { room_id: u16, req: LeaveRoomReq },
    Shutdown,
}

/// Asynchronous results emitted by [`DiscoveryWorker`] back to the controller/UI.
#[derive(Debug, Clone)]
pub enum DiscoveryEvent {
    HealthChecked {
        ok: bool,
        ping_ms: Option<f32>,
        relay_udp_host: String,
        relay_udp_port: u16,
        rooms_count: usize,
        error: Option<String>,
    },
    RoomsUpdated {
        rooms: Vec<RoomSummary>,
        ping_ms: Option<f32>,
        error: Option<String>,
    },
    RoomCreated(CreateRoomResp),
    RoomJoined(JoinRoomResp),
    HeartbeatAck(HeartbeatResp),
    HostReadyAck(HeartbeatResp),
    RoomLeft {
        room_id: u16,
    },
    ActionError {
        action: String,
        message: String,
    },
}

/// Dedicated background OS thread handling all Discovery HTTP calls and UDP ping probes so neither
/// the Unity main thread nor the DX11 render thread ever blocks on network I/O.
pub struct DiscoveryWorker {
    cmd_tx: Sender<DiscoveryCommand>,
    ev_rx: Receiver<DiscoveryEvent>,
    stop: Arc<AtomicBool>,
    visible_stamp: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl DiscoveryWorker {
    /// Start the discovery worker targeting `initial_url` with the default 3.5s browser poll cadence.
    pub fn start(initial_url: impl Into<String>) -> Result<Self, String> {
        Self::start_with_options(initial_url, DEFAULT_BROWSER_POLL_INTERVAL, None)
    }

    /// Start the discovery worker with a custom poll interval (and optional isolated visibility
    /// atomic for parallel unit tests).
    pub fn start_with_options(
        initial_url: impl Into<String>,
        poll_interval: Duration,
        isolated_visibility: Option<Arc<AtomicU64>>,
    ) -> Result<Self, String> {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let use_global_visibility = isolated_visibility.is_none();
        let visible_stamp = isolated_visibility.unwrap_or_else(|| Arc::new(AtomicU64::new(0)));
        let visible_bg = Arc::clone(&visible_stamp);
        let url = initial_url.into();

        let thread = thread::Builder::new()
            .name("fots-mp-discovery".to_string())
            .spawn(move || {
                run_worker(
                    url,
                    poll_interval,
                    use_global_visibility,
                    visible_bg,
                    cmd_rx,
                    ev_tx,
                    stop_bg,
                );
            })
            .map_err(|e| format!("failed to spawn discovery worker thread: {e}"))?;

        Ok(Self {
            cmd_tx,
            ev_rx,
            stop,
            visible_stamp,
            thread: Some(thread),
        })
    }

    /// Enqueue a command for the background discovery worker (non-blocking).
    pub fn send(&self, cmd: DiscoveryCommand) -> Result<(), String> {
        if matches!(cmd, DiscoveryCommand::MarkBrowserVisible) {
            let now = unix_now_ms();
            self.visible_stamp.store(now, Ordering::Release);
            mark_browser_visible();
            return Ok(());
        }
        self.cmd_tx
            .send(cmd)
            .map_err(|_| "discovery worker channel closed".to_string())
    }

    /// Non-blocking pop of the next [`DiscoveryEvent`].
    #[inline]
    pub fn try_recv(&self) -> Option<DiscoveryEvent> {
        self.ev_rx.try_recv().ok()
    }

    #[inline]
    pub fn receiver(&self) -> &Receiver<DiscoveryEvent> {
        &self.ev_rx
    }

    /// Gracefully stop the background discovery thread.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.cmd_tx.send(DiscoveryCommand::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DiscoveryWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_worker(
    initial_url: String,
    poll_interval: Duration,
    use_global_visibility: bool,
    visible_stamp: Arc<AtomicU64>,
    cmd_rx: Receiver<DiscoveryCommand>,
    ev_tx: Sender<DiscoveryEvent>,
    stop: Arc<AtomicBool>,
) {
    let mut client = DiscoveryHttpClient::new(initial_url);
    let mut cached_relay_udp: Option<SocketAddr> = None;
    let mut last_poll: Option<Instant> = None;

    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }

        match cmd_rx.recv_timeout(WORKER_IDLE_STEP) {
            Ok(cmd) => {
                if handle_command(
                    cmd,
                    &mut client,
                    &mut cached_relay_udp,
                    &mut last_poll,
                    &visible_stamp,
                    &ev_tx,
                ) {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        let stamp = if use_global_visibility {
            LAST_BROWSER_VISIBLE_MS
                .load(Ordering::Acquire)
                .max(visible_stamp.load(Ordering::Acquire))
        } else {
            visible_stamp.load(Ordering::Acquire)
        };

        if is_browser_recently_visible(unix_now_ms(), stamp, BROWSER_VISIBLE_WINDOW_MS) {
            let due = last_poll.is_none_or(|prev| prev.elapsed() >= poll_interval);
            if due {
                poll_rooms_and_ping(&client, &mut cached_relay_udp, &ev_tx);
                last_poll = Some(Instant::now());
            }
        }
    }
}

fn handle_command(
    cmd: DiscoveryCommand,
    client: &mut DiscoveryHttpClient,
    cached_relay_udp: &mut Option<SocketAddr>,
    last_poll: &mut Option<Instant>,
    visible_stamp: &AtomicU64,
    ev_tx: &Sender<DiscoveryEvent>,
) -> bool {
    match cmd {
        DiscoveryCommand::SetDiscoveryUrl(url) => {
            client.set_base_url(url);
            *cached_relay_udp = None;
            *last_poll = None;
        }
        DiscoveryCommand::RefreshNow => {
            poll_rooms_and_ping(client, cached_relay_udp, ev_tx);
            *last_poll = Some(Instant::now());
        }
        DiscoveryCommand::CheckHealth => match client.get_health() {
            Ok((h, http_ms)) => {
                let effective_host = crate::discovery::resolve_effective_relay_udp_host(
                    client.base_url(),
                    &h.relay_udp_host,
                );
                let udp_addr = resolve_host_port(&effective_host, h.relay_udp_port).ok();
                if udp_addr.is_some() {
                    *cached_relay_udp = udp_addr;
                }
                let ping_ms = udp_addr
                    .and_then(|addr| measure_udp_ping_ms(addr, UDP_PING_TIMEOUT))
                    .or(Some(http_ms));
                let _ = ev_tx.send(DiscoveryEvent::HealthChecked {
                    ok: h.status.eq_ignore_ascii_case("ok"),
                    ping_ms,
                    relay_udp_host: effective_host,
                    relay_udp_port: h.relay_udp_port,
                    rooms_count: h.rooms_count,
                    error: None,
                });
            }
            Err(err) => {
                let _ = ev_tx.send(DiscoveryEvent::HealthChecked {
                    ok: false,
                    ping_ms: None,
                    relay_udp_host: String::new(),
                    relay_udp_port: 0,
                    rooms_count: 0,
                    error: Some(err),
                });
            }
        },
        DiscoveryCommand::MarkBrowserVisible => {
            visible_stamp.store(unix_now_ms(), Ordering::Release);
        }
        DiscoveryCommand::CreateRoom(req) => match client.create_room(&req) {
            Ok(mut resp) => {
                resp.relay_udp_host = crate::discovery::resolve_effective_relay_udp_host(
                    client.base_url(),
                    &resp.relay_udp_host,
                );
                if let Ok(addr) = resp.resolve_relay_addr() {
                    *cached_relay_udp = Some(addr);
                }
                let _ = ev_tx.send(DiscoveryEvent::RoomCreated(resp));
            }
            Err(message) => {
                let _ = ev_tx.send(DiscoveryEvent::ActionError {
                    action: "create_room".to_string(),
                    message,
                });
            }
        },
        DiscoveryCommand::JoinRoom { room_id, req } => match client.join_room(room_id, &req) {
            Ok(mut resp) => {
                resp.relay_udp_host = crate::discovery::resolve_effective_relay_udp_host(
                    client.base_url(),
                    &resp.relay_udp_host,
                );
                if let Ok(addr) = resp.resolve_relay_addr() {
                    *cached_relay_udp = Some(addr);
                }
                let _ = ev_tx.send(DiscoveryEvent::RoomJoined(resp));
            }
            Err(message) => {
                let _ = ev_tx.send(DiscoveryEvent::ActionError {
                    action: "join_room".to_string(),
                    message,
                });
            }
        },
        DiscoveryCommand::SendHeartbeat { room_id, req } => match client.heartbeat(room_id, &req) {
            Ok(resp) => {
                let _ = ev_tx.send(DiscoveryEvent::HeartbeatAck(resp));
            }
            Err(message) => {
                let _ = ev_tx.send(DiscoveryEvent::ActionError {
                    action: "heartbeat".to_string(),
                    message,
                });
            }
        },
        DiscoveryCommand::SendHostReady { room_id, req } => {
            match client.host_ready(room_id, &req) {
                Ok(resp) => {
                    let _ = ev_tx.send(DiscoveryEvent::HostReadyAck(resp));
                }
                Err(message) => {
                    let _ = ev_tx.send(DiscoveryEvent::ActionError {
                        action: "host_ready".to_string(),
                        message,
                    });
                }
            }
        }
        DiscoveryCommand::LeaveRoom { room_id, req } => match client.leave_room(room_id, &req) {
            Ok(()) => {
                let _ = ev_tx.send(DiscoveryEvent::RoomLeft { room_id });
            }
            Err(message) => {
                let _ = ev_tx.send(DiscoveryEvent::ActionError {
                    action: "leave_room".to_string(),
                    message,
                });
            }
        },
        DiscoveryCommand::Shutdown => return true,
    }
    false
}

fn poll_rooms_and_ping(
    client: &DiscoveryHttpClient,
    cached_relay_udp: &mut Option<SocketAddr>,
    ev_tx: &Sender<DiscoveryEvent>,
) {
    match client.list_rooms() {
        Ok((mut list, http_ms)) => {
            for room in &mut list.rooms {
                room.relay_udp_host = crate::discovery::resolve_effective_relay_udp_host(
                    client.base_url(),
                    &room.relay_udp_host,
                );
            }
            if let Some(first) = list.rooms.first() {
                if let Ok(addr) = first.resolve_relay_addr() {
                    *cached_relay_udp = Some(addr);
                }
            } else if cached_relay_udp.is_none() {
                if let Ok((health, _)) = client.get_health() {
                    if let Ok(addr) = crate::discovery::resolve_host_port_for_discovery(
                        client.base_url(),
                        &health.relay_udp_host,
                        health.relay_udp_port,
                    ) {
                        *cached_relay_udp = Some(addr);
                    }
                }
            }

            let ping_ms = cached_relay_udp
                .and_then(|addr| measure_udp_ping_ms(addr, UDP_PING_TIMEOUT))
                .or(Some(http_ms));

            let _ = ev_tx.send(DiscoveryEvent::RoomsUpdated {
                rooms: list.rooms,
                ping_ms,
                error: None,
            });
        }
        Err(err) => {
            let _ = ev_tx.send(DiscoveryEvent::RoomsUpdated {
                rooms: Vec::new(),
                ping_ms: None,
                error: Some(err),
            });
        }
    }
}
