//! Opaque 12-byte UDP relay proxy adapter implementing `renet2_netcode::{ServerSocket, ClientSocket}`
//! plus dynamic free-range UDP port binding for Direct/LAN hosting.
//!
//! Wire frame layout (big-endian, 12-byte header):
//! - `0..2`  `magic: u16` (`0x4652`, ASCII `"FR"`)
//! - `2..4`  `room_id: u16`
//! - `4..6`  `host_epoch: u16` (monotonic host term; stale-epoch DATA packets are dropped)
//! - `6..8`  `src_peer: u16`
//! - `8..10` `dst_peer: u16` (`0x0000` = relay control, `0xFFFF` = room fanout, else target peer)
//! - `10`    `flags: u8` (`0x01` DATA, `0x02` FANOUT, `0x04` CONTROL)
//! - `11`    `reserved: u8` (`0x00`)
//! - `12..N` opaque payload (`renet2_netcode` encrypted bytes for DATA, or control sub-frame)

use renet2_netcode::{ClientSocket, NetcodeTransportError, ServerSocket};
use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// 2-byte UDP relay magic prefix (`"FR"` = FotS Relay).
pub const RELAY_MAGIC: u16 = 0x4652;
/// Fixed length of the binary UDP relay proxy header in bytes.
pub const RELAY_HEADER_LEN: usize = 12;
/// Destination peer ID addressing the relay server itself (`CONTROL` frames).
pub const RELAY_DST_CONTROL: u16 = 0x0000;
/// Destination peer ID requesting server-side room fanout broadcast.
pub const RELAY_DST_FANOUT: u16 = 0xFFFF;

/// Flag: opaque `renet2_netcode` unicast payload.
pub const FLAG_DATA: u8 = 0x01;
/// Flag: room-wide fanout broadcast (`dst_peer == RELAY_DST_FANOUT`).
pub const FLAG_FANOUT: u8 = 0x02;
/// Flag: relay control sub-frame (`dst_peer == RELAY_DST_CONTROL`).
pub const FLAG_CONTROL: u8 = 0x04;

/// Control opcode: bind/register NAT UDP address with 16-byte `relay_token`.
pub const CTRL_REGISTER: u8 = 0x01;
/// Control opcode: periodic NAT pinhole keepalive with 16-byte `relay_token`.
pub const CTRL_KEEPALIVE: u8 = 0x02;
/// Control opcode: relay push notifying surviving peers of host migration & readiness.
pub const CTRL_HOST_MIGRATE: u8 = 0x03;
/// Control opcode: unauthenticated RTT ping carrying 8-byte big-endian nonce.
pub const CTRL_PING: u8 = 0x05;
/// Control opcode: unauthenticated RTT pong echoing the exact 8-byte nonce.
pub const CTRL_PONG: u8 = 0x06;
/// Control opcode: relay acknowledgment of `CTRL_REGISTER` / `CTRL_KEEPALIVE`.
pub const CTRL_REGISTER_ACK: u8 = 0x07;

/// Default inclusive start of dynamic free UDP port range for Direct/LAN hosting.
pub const DEFAULT_FREE_PORT_MIN: u16 = 30_000;
/// Default inclusive end of dynamic free UDP port range for Direct/LAN hosting.
pub const DEFAULT_FREE_PORT_MAX: u16 = 59_999;

const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(4);
const MAX_UDP_PACKET_BUF: usize = 2048;

static PORT_PROBE_COUNTER: AtomicU64 = AtomicU64::new(1);
static PING_NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Decoded 12-byte big-endian relay proxy header.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct RelayHeader {
    pub room_id: u16,
    pub host_epoch: u16,
    pub src_peer: u16,
    pub dst_peer: u16,
    pub flags: u8,
    pub reserved: u8,
}

impl RelayHeader {
    /// Encode this header in big-endian byte order into `out`.
    #[inline]
    pub fn encode(&self, out: &mut [u8; RELAY_HEADER_LEN]) {
        out[0..2].copy_from_slice(&RELAY_MAGIC.to_be_bytes());
        out[2..4].copy_from_slice(&self.room_id.to_be_bytes());
        out[4..6].copy_from_slice(&self.host_epoch.to_be_bytes());
        out[6..8].copy_from_slice(&self.src_peer.to_be_bytes());
        out[8..10].copy_from_slice(&self.dst_peer.to_be_bytes());
        out[10] = self.flags;
        out[11] = self.reserved;
    }

    /// Decode a 12-byte relay header, returning `None` if truncated or magic does not match.
    #[inline]
    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < RELAY_HEADER_LEN {
            return None;
        }
        let magic = u16::from_be_bytes([buf[0], buf[1]]);
        if magic != RELAY_MAGIC {
            return None;
        }
        Some(Self {
            room_id: u16::from_be_bytes([buf[2], buf[3]]),
            host_epoch: u16::from_be_bytes([buf[4], buf[5]]),
            src_peer: u16::from_be_bytes([buf[6], buf[7]]),
            dst_peer: u16::from_be_bytes([buf[8], buf[9]]),
            flags: buf[10],
            reserved: buf[11],
        })
    }
}

/// Control messages pushed from `fots-relay` to the local `RelayUdpSocket`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RelayControlEvent {
    RegisterAck {
        host_peer_id: u16,
        host_epoch: u16,
        host_ready: bool,
    },
    HostMigrate {
        new_host_peer_id: u16,
        new_host_epoch: u16,
        departed_host_peer_id: u16,
        host_ready: bool,
    },
    Pong {
        nonce: u64,
    },
}

/// Parse a 32-character hexadecimal `relay_token` returned by `fots-relay` into 16 raw bytes.
pub fn decode_relay_token_hex(hex: &str) -> Result<[u8; 16], String> {
    let trimmed = hex.trim();
    if trimmed.len() != 32 {
        return Err(format!(
            "invalid relay_token length {} (expected 32 hex chars)",
            trimmed.len()
        ));
    }
    let mut out = [0u8; 16];
    for (idx, slot) in out.iter_mut().enumerate() {
        let pair = &trimmed[idx * 2..idx * 2 + 2];
        *slot = u8::from_str_radix(pair, 16)
            .map_err(|_| format!("invalid hex byte '{pair}' in relay_token"))?;
    }
    Ok(out)
}

/// Lossless synthetic `SocketAddr` (`10.254.<peer_hi>.<peer_lo>:<room_id>`) identifying a remote
/// peer inside `renet2_netcode` without colliding with real LAN/WAN addresses.
#[inline]
pub fn virtual_peer_addr(room_id: u16, peer_id: u16) -> SocketAddr {
    let ip = Ipv4Addr::new(10, 254, (peer_id >> 8) as u8, (peer_id & 0xFF) as u8);
    SocketAddr::V4(SocketAddrV4::new(ip, room_id.max(1)))
}

/// Extract the room `peer_id` from a synthetic [`virtual_peer_addr`].
#[inline]
pub fn peer_id_from_virtual_addr(addr: SocketAddr) -> Option<u16> {
    match addr {
        SocketAddr::V4(v4) if v4.ip().octets()[0] == 10 && v4.ip().octets()[1] == 254 => {
            let o = v4.ip().octets();
            Some(u16::from_be_bytes([o[2], o[3]]))
        }
        _ => None,
    }
}

/// Bind a UDP socket on a random free port within `min_port..=max_port` (inclusive) on `0.0.0.0`.
///
/// Falls back to OS ephemeral port (`0.0.0.0:0`) if all random probe attempts are busy.
pub fn bind_random_free_udp_port(
    min_port: u16,
    max_port: u16,
) -> io::Result<(UdpSocket, SocketAddr)> {
    bind_random_free_udp_port_on(IpAddr::V4(Ipv4Addr::UNSPECIFIED), min_port, max_port)
}

/// Bind a UDP socket on a random free port within `min_port..=max_port` (inclusive) on `bind_ip`.
///
/// Falls back to OS ephemeral port (`<bind_ip>:0`) if all random probe attempts are busy.
pub fn bind_random_free_udp_port_on(
    bind_ip: IpAddr,
    min_port: u16,
    max_port: u16,
) -> io::Result<(UdpSocket, SocketAddr)> {
    let lo = min_port.min(max_port).max(1024);
    let hi = min_port.max(max_port).max(lo);
    let span = (u32::from(hi) - u32::from(lo)) + 1;

    let seed_now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let ctr = PORT_PROBE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut state = splitmix64(
        seed_now ^ ((std::process::id() as u64) << 32) ^ ctr.wrapping_mul(0x9E37_79B9_7F4A_7C15),
    );

    let attempts = span.min(64);
    for _ in 0..attempts {
        state = splitmix64(state);
        let port = (u32::from(lo) + (state as u32 % span)) as u16;
        let candidate = SocketAddr::new(bind_ip, port);
        if let Ok(sock) = UdpSocket::bind(candidate) {
            let bound = sock.local_addr()?;
            return Ok((sock, bound));
        }
    }

    // Fallback to OS-assigned ephemeral port if every random candidate was occupied.
    let sock = UdpSocket::bind(SocketAddr::new(bind_ip, 0))?;
    let bound = sock.local_addr()?;
    Ok((sock, bound))
}

/// Measure real UDP RTT (milliseconds) to a `fots-relay` UDP endpoint via unauthenticated
/// `CTRL_PING` (`0x05`) -> `CTRL_PONG` (`0x06`).
pub fn measure_udp_ping_ms(relay_addr: SocketAddr, timeout: Duration) -> Option<f32> {
    let bind_ip = match relay_addr.ip() {
        IpAddr::V4(v4) if v4.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(_) => IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
    };
    let sock = UdpSocket::bind(SocketAddr::new(bind_ip, 0)).ok()?;
    sock.set_read_timeout(Some(timeout)).ok()?;
    sock.set_write_timeout(Some(timeout)).ok()?;

    let now_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let nonce = splitmix64(now_nanos ^ PING_NONCE_COUNTER.fetch_add(1, Ordering::Relaxed));

    let mut packet = [0u8; RELAY_HEADER_LEN + 9];
    let hdr = RelayHeader {
        room_id: 0,
        host_epoch: 0,
        src_peer: 0,
        dst_peer: RELAY_DST_CONTROL,
        flags: FLAG_CONTROL,
        reserved: 0,
    };
    let mut hdr_bytes = [0u8; RELAY_HEADER_LEN];
    hdr.encode(&mut hdr_bytes);
    packet[..RELAY_HEADER_LEN].copy_from_slice(&hdr_bytes);
    packet[RELAY_HEADER_LEN] = CTRL_PING;
    packet[RELAY_HEADER_LEN + 1..RELAY_HEADER_LEN + 9].copy_from_slice(&nonce.to_be_bytes());

    let started = Instant::now();
    sock.send_to(&packet, relay_addr).ok()?;

    let mut recv_buf = [0u8; 64];
    loop {
        let elapsed = started.elapsed();
        if elapsed >= timeout {
            return None;
        }
        let _ = sock.set_read_timeout(Some(timeout.saturating_sub(elapsed)));
        match sock.recv_from(&mut recv_buf) {
            Ok((n, _from)) => {
                if let Some(RelayControlEvent::Pong { nonce: echoed }) =
                    parse_control_frame(&recv_buf[..n])
                    && echoed == nonce
                {
                    return Some(started.elapsed().as_secs_f32() * 1000.0);
                }
            }
            Err(ref e) if e.kind() == io::ErrorKind::ConnectionReset => continue,
            Err(_) => return None,
        }
    }
}

/// Configuration for creating a [`RelayUdpSocket`].
#[derive(Debug, Clone)]
pub struct RelaySocketConfig {
    pub relay_addr: SocketAddr,
    pub room_id: u16,
    pub local_peer_id: u16,
    pub remote_host_peer_id: u16,
    pub host_epoch: u16,
    pub relay_token: [u8; 16],
    pub is_server: bool,
}

/// Cloneable side-channel handle to a [`RelayUdpSocket`] that remains accessible after the socket
/// is moved into `NetcodeServerTransport` or `NetcodeClientTransport`.
///
/// Allows the network thread to drain `CTRL_HOST_MIGRATE` / `CTRL_REGISTER_ACK` events, bump
/// `host_epoch`, update `remote_host_peer_id`, and reuse the exact same `Arc<UdpSocket>` across
/// zero-reload Host Migration.
#[derive(Debug, Clone)]
pub struct RelaySocketHandle {
    udp: Arc<UdpSocket>,
    host_epoch: Arc<AtomicU16>,
    remote_host_peer_id: Arc<AtomicU16>,
    control_events: Arc<Mutex<VecDeque<RelayControlEvent>>>,
}

impl RelaySocketHandle {
    /// Shared underlying OS UDP socket (reused on Host Migration to preserve NAT mapping).
    #[inline]
    pub fn shared_udp(&self) -> Arc<UdpSocket> {
        Arc::clone(&self.udp)
    }

    #[inline]
    pub fn host_epoch(&self) -> u16 {
        self.host_epoch.load(Ordering::Acquire)
    }

    #[inline]
    pub fn set_host_epoch(&self, epoch: u16) {
        self.host_epoch.store(epoch, Ordering::Release);
    }

    #[inline]
    pub fn remote_host_peer_id(&self) -> u16 {
        self.remote_host_peer_id.load(Ordering::Acquire)
    }

    #[inline]
    pub fn set_remote_host_peer_id(&self, host_peer_id: u16) {
        self.remote_host_peer_id
            .store(host_peer_id, Ordering::Release);
    }

    /// Drain all queued control events pushed by `fots-relay` (`CTRL_HOST_MIGRATE`, etc.).
    pub fn drain_control_events(&self) -> Vec<RelayControlEvent> {
        let mut q = self
            .control_events
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        q.drain(..).collect()
    }
}

/// Pluggable `renet2_netcode` [`ServerSocket`] + [`ClientSocket`] forwarding opaque `renet2`
/// datagrams through `fots-relay` using the 12-byte binary proxy header.
#[derive(Debug)]
pub struct RelayUdpSocket {
    udp: Arc<UdpSocket>,
    relay_addr: SocketAddr,
    room_id: u16,
    local_peer_id: u16,
    remote_host_peer_id: Arc<AtomicU16>,
    host_epoch: Arc<AtomicU16>,
    relay_token: [u8; 16],
    is_server: bool,
    closed: bool,
    registered_once: bool,
    last_keepalive: Instant,
    control_events: Arc<Mutex<VecDeque<RelayControlEvent>>>,
    recv_scratch: Vec<u8>,
    send_scratch: Vec<u8>,
}

impl RelayUdpSocket {
    /// Bind a fresh OS-ephemeral local UDP socket (`0.0.0.0:0` or `127.0.0.1:0` for loopback)
    /// and immediately send `CTRL_REGISTER` to `config.relay_addr`.
    pub fn bind_ephemeral(config: RelaySocketConfig) -> io::Result<Self> {
        let bind_ip = match config.relay_addr.ip() {
            IpAddr::V4(v4) if v4.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(_) => IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
        };
        let udp = UdpSocket::bind(SocketAddr::new(bind_ip, 0))?;
        Self::with_shared_udp(Arc::new(udp), config)
    }

    /// Wrap an existing `Arc<UdpSocket>` (e.g. reused across Host Migration) for relay traffic.
    pub fn with_shared_udp(udp: Arc<UdpSocket>, config: RelaySocketConfig) -> io::Result<Self> {
        udp.set_nonblocking(true)?;
        let mut sock = Self {
            udp,
            relay_addr: config.relay_addr,
            room_id: config.room_id,
            local_peer_id: config.local_peer_id,
            remote_host_peer_id: Arc::new(AtomicU16::new(config.remote_host_peer_id)),
            host_epoch: Arc::new(AtomicU16::new(config.host_epoch)),
            relay_token: config.relay_token,
            is_server: config.is_server,
            closed: false,
            registered_once: false,
            last_keepalive: Instant::now(),
            control_events: Arc::new(Mutex::new(VecDeque::new())),
            recv_scratch: vec![0u8; MAX_UDP_PACKET_BUF],
            send_scratch: Vec::with_capacity(MAX_UDP_PACKET_BUF),
        };
        sock.send_control_token(CTRL_REGISTER);
        sock.registered_once = true;
        sock.last_keepalive = Instant::now();
        Ok(sock)
    }

    /// Clone a side-channel handle before moving this socket into `Netcode*Transport`.
    pub fn handle(&self) -> RelaySocketHandle {
        RelaySocketHandle {
            udp: Arc::clone(&self.udp),
            host_epoch: Arc::clone(&self.host_epoch),
            remote_host_peer_id: Arc::clone(&self.remote_host_peer_id),
            control_events: Arc::clone(&self.control_events),
        }
    }

    /// Access the shared underlying OS UDP socket directly.
    #[inline]
    pub fn shared_udp(&self) -> Arc<UdpSocket> {
        Arc::clone(&self.udp)
    }

    #[inline]
    pub fn set_host_epoch(&self, epoch: u16) {
        self.host_epoch.store(epoch, Ordering::Release);
    }

    #[inline]
    pub fn set_remote_host_peer(&self, host_peer_id: u16) {
        self.remote_host_peer_id
            .store(host_peer_id, Ordering::Release);
    }

    pub fn drain_control_events(&self) -> Vec<RelayControlEvent> {
        let mut q = self
            .control_events
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        q.drain(..).collect()
    }

    fn send_control_token(&mut self, opcode: u8) {
        let mut frame = [0u8; RELAY_HEADER_LEN + 1 + 16];
        let hdr = RelayHeader {
            room_id: self.room_id,
            host_epoch: self.host_epoch.load(Ordering::Acquire),
            src_peer: self.local_peer_id,
            dst_peer: RELAY_DST_CONTROL,
            flags: FLAG_CONTROL,
            reserved: 0,
        };
        let mut hdr_bytes = [0u8; RELAY_HEADER_LEN];
        hdr.encode(&mut hdr_bytes);
        frame[..RELAY_HEADER_LEN].copy_from_slice(&hdr_bytes);
        frame[RELAY_HEADER_LEN] = opcode;
        frame[RELAY_HEADER_LEN + 1..].copy_from_slice(&self.relay_token);
        let _ = self.udp.send_to(&frame, self.relay_addr);
    }

    fn maintain_keepalive(&mut self) {
        if self.closed {
            return;
        }
        if !self.registered_once {
            self.send_control_token(CTRL_REGISTER);
            self.registered_once = true;
            self.last_keepalive = Instant::now();
        } else if self.last_keepalive.elapsed() >= KEEPALIVE_INTERVAL {
            self.send_control_token(CTRL_KEEPALIVE);
            self.last_keepalive = Instant::now();
        }
    }

    fn recv_inner(&mut self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        if self.closed {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "relay socket closed",
            ));
        }

        loop {
            match self.udp.recv_from(&mut self.recv_scratch) {
                Ok((n, _from)) => {
                    let Some(hdr) = RelayHeader::decode(&self.recv_scratch[..n]) else {
                        continue;
                    };

                    if (hdr.flags & FLAG_CONTROL) != 0 {
                        if let Some(ev) = parse_control_frame(&self.recv_scratch[..n]) {
                            let mut q = self
                                .control_events
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            q.push_back(ev);
                        }
                        continue;
                    }

                    if (hdr.flags & (FLAG_DATA | FLAG_FANOUT)) == 0 {
                        continue;
                    }
                    if hdr.room_id != self.room_id {
                        continue;
                    }
                    // Hard epoch fence: drop stale-epoch DATA packets immediately.
                    let expected_epoch = self.host_epoch.load(Ordering::Acquire);
                    if hdr.host_epoch != expected_epoch {
                        continue;
                    }

                    let payload = &self.recv_scratch[RELAY_HEADER_LEN..n];
                    if payload.len() > buffer.len() {
                        continue;
                    }

                    let virtual_src = if self.is_server {
                        if hdr.src_peer == 0 || hdr.src_peer == self.local_peer_id {
                            continue;
                        }
                        virtual_peer_addr(self.room_id, hdr.src_peer)
                    } else {
                        let expected_host = self.remote_host_peer_id.load(Ordering::Acquire);
                        if hdr.src_peer != expected_host {
                            continue;
                        }
                        virtual_peer_addr(self.room_id, expected_host)
                    };

                    buffer[..payload.len()].copy_from_slice(payload);
                    return Ok((payload.len(), virtual_src));
                }
                Err(ref e) if e.kind() == io::ErrorKind::ConnectionReset => {
                    // Windows WSAECONNRESET on UDP sockets must not abort the recv loop.
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn send_inner(&mut self, addr: SocketAddr, packet: &[u8]) -> Result<(), NetcodeTransportError> {
        if self.closed {
            return Err(
                io::Error::new(io::ErrorKind::ConnectionAborted, "relay socket closed").into(),
            );
        }

        let dst_peer = if self.is_server {
            peer_id_from_virtual_addr(addr).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("non-virtual relay destination addr: {addr}"),
                )
            })?
        } else {
            self.remote_host_peer_id.load(Ordering::Acquire)
        };

        let hdr = RelayHeader {
            room_id: self.room_id,
            host_epoch: self.host_epoch.load(Ordering::Acquire),
            src_peer: self.local_peer_id,
            dst_peer,
            flags: FLAG_DATA,
            reserved: 0,
        };

        self.send_scratch.clear();
        let mut hdr_bytes = [0u8; RELAY_HEADER_LEN];
        hdr.encode(&mut hdr_bytes);
        self.send_scratch.extend_from_slice(&hdr_bytes);
        self.send_scratch.extend_from_slice(packet);

        self.udp.send_to(&self.send_scratch, self.relay_addr)?;
        Ok(())
    }
}

impl ServerSocket for RelayUdpSocket {
    fn is_encrypted(&self) -> bool {
        false
    }

    fn is_reliable(&self) -> bool {
        false
    }

    fn addr(&self) -> io::Result<SocketAddr> {
        Ok(virtual_peer_addr(self.room_id, self.local_peer_id))
    }

    fn is_closed(&mut self) -> bool {
        self.closed
    }

    fn close(&mut self) {
        self.closed = true;
    }

    fn connection_denied(&mut self, _addr: SocketAddr) {}

    fn connection_accepted(&mut self, _client_id: u64, _addr: SocketAddr) {}

    fn disconnect(&mut self, _addr: SocketAddr) {}

    fn preupdate(&mut self) {
        self.maintain_keepalive();
    }

    fn try_recv(&mut self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.recv_inner(buffer)
    }

    fn postupdate(&mut self) {}

    fn send(&mut self, addr: SocketAddr, packet: &[u8]) -> Result<(), NetcodeTransportError> {
        self.send_inner(addr, packet)
    }
}

impl ClientSocket for RelayUdpSocket {
    fn is_encrypted(&self) -> bool {
        false
    }

    fn is_reliable(&self) -> bool {
        false
    }

    fn addr(&self) -> io::Result<SocketAddr> {
        self.udp.local_addr()
    }

    fn is_closed(&mut self) -> bool {
        self.closed
    }

    fn close(&mut self) {
        self.closed = true;
    }

    fn preupdate(&mut self) {
        self.maintain_keepalive();
    }

    fn try_recv(&mut self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.recv_inner(buffer)
    }

    fn postupdate(&mut self) {}

    fn send(&mut self, addr: SocketAddr, packet: &[u8]) -> Result<(), NetcodeTransportError> {
        self.send_inner(addr, packet)
    }
}

/// Parse a `FLAG_CONTROL` UDP frame into a [`RelayControlEvent`].
pub fn parse_control_frame(frame: &[u8]) -> Option<RelayControlEvent> {
    let hdr = RelayHeader::decode(frame)?;
    if (hdr.flags & FLAG_CONTROL) == 0 {
        return None;
    }
    let payload = &frame[RELAY_HEADER_LEN..];
    let opcode = *payload.first()?;
    match opcode {
        CTRL_REGISTER_ACK if payload.len() >= 6 => Some(RelayControlEvent::RegisterAck {
            host_peer_id: u16::from_be_bytes([payload[1], payload[2]]),
            host_epoch: u16::from_be_bytes([payload[3], payload[4]]),
            host_ready: payload[5] != 0,
        }),
        CTRL_HOST_MIGRATE if payload.len() >= 8 => Some(RelayControlEvent::HostMigrate {
            new_host_peer_id: u16::from_be_bytes([payload[1], payload[2]]),
            new_host_epoch: u16::from_be_bytes([payload[3], payload[4]]),
            departed_host_peer_id: u16::from_be_bytes([payload[5], payload[6]]),
            host_ready: payload[7] != 0,
        }),
        CTRL_PONG if payload.len() >= 9 => Some(RelayControlEvent::Pong {
            nonce: u64::from_be_bytes([
                payload[1], payload[2], payload[3], payload[4], payload[5], payload[6], payload[7],
                payload[8],
            ]),
        }),
        _ => None,
    }
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn relay_header_encode_decode_roundtrip_and_rejects_bad_magic() {
        let hdr = RelayHeader {
            room_id: 42,
            host_epoch: 3,
            src_peer: 2,
            dst_peer: 1,
            flags: FLAG_DATA,
            reserved: 0,
        };
        let mut buf = [0u8; RELAY_HEADER_LEN];
        hdr.encode(&mut buf);
        assert_eq!(&buf[0..2], b"FR");
        assert_eq!(RelayHeader::decode(&buf), Some(hdr));

        // Corrupt magic and truncated slices must be rejected.
        buf[0] = 0x00;
        assert_eq!(RelayHeader::decode(&buf), None);
        assert_eq!(RelayHeader::decode(&buf[..11]), None);
    }

    #[test]
    fn virtual_peer_addr_roundtrip_and_rejects_real_ips() {
        for peer in [1u16, 2, 255, 256, 4099, 65534] {
            let addr = virtual_peer_addr(17, peer);
            assert_eq!(peer_id_from_virtual_addr(addr), Some(peer));
            assert_eq!(addr.port(), 17);
        }
        assert_eq!(
            peer_id_from_virtual_addr("127.0.0.1:7777".parse().unwrap()),
            None
        );
        assert_eq!(
            peer_id_from_virtual_addr("192.168.1.5:7777".parse().unwrap()),
            None
        );
    }

    #[test]
    fn decode_relay_token_hex_validates_format() {
        let decoded = decode_relay_token_hex("0123456789abcdefFEDCBA9876543210").unwrap();
        assert_eq!(decoded[0], 0x01);
        assert_eq!(decoded[7], 0xEF);
        assert_eq!(decoded[8], 0xFE);
        assert_eq!(decoded[15], 0x10);

        assert!(decode_relay_token_hex("short").is_err());
        assert!(decode_relay_token_hex("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz").is_err());
    }

    #[test]
    fn bind_random_free_udp_port_stays_within_range() {
        // Bind loopback (`127.0.0.1`) in unit tests so Windows Defender Firewall never prompts
        // for ephemeral `multiplayer-<hash>.exe` test binaries.
        let (sock, addr) =
            bind_random_free_udp_port_on(IpAddr::V4(Ipv4Addr::LOCALHOST), 41_000, 41_999)
                .expect("bind failed");
        assert!(addr.ip().is_loopback());
        assert!((41_000..=41_999).contains(&addr.port()));
        drop(sock);
    }

    #[test]
    fn measure_udp_ping_ms_completes_against_loopback_pong_server() {
        let srv = UdpSocket::bind("127.0.0.1:0").expect("bind mock relay");
        let srv_addr = srv.local_addr().unwrap();
        srv.set_read_timeout(Some(Duration::from_secs(2))).unwrap();

        let t = thread::spawn(move || {
            let mut buf = [0u8; 64];
            if let Ok((n, from)) = srv.recv_from(&mut buf)
                && n >= RELAY_HEADER_LEN + 9
                && buf[RELAY_HEADER_LEN] == CTRL_PING
            {
                buf[RELAY_HEADER_LEN] = CTRL_PONG;
                let _ = srv.send_to(&buf[..n], from);
            }
        });

        let rtt = measure_udp_ping_ms(srv_addr, Duration::from_secs(1))
            .expect("loopback UDP ping must succeed");
        assert!((0.0..500.0).contains(&rtt));
        t.join().unwrap();
    }

    #[test]
    fn loopback_relay_udp_socket_relays_data_enforces_epoch_and_queues_migrate() {
        // Minimal mock UDP relay forwarding frames between Host (peer 1) and Client (peer 2).
        let relay = UdpSocket::bind("127.0.0.1:0").expect("bind mock relay");
        let relay_addr = relay.local_addr().unwrap();
        relay.set_nonblocking(true).unwrap();

        let token_host = [0x11u8; 16];
        let token_client = [0x22u8; 16];

        let mut host_sock = RelayUdpSocket::bind_ephemeral(RelaySocketConfig {
            relay_addr,
            room_id: 7,
            local_peer_id: 1,
            remote_host_peer_id: 1,
            host_epoch: 1,
            relay_token: token_host,
            is_server: true,
        })
        .expect("host relay socket");
        let host_handle = host_sock.handle();

        let mut client_sock = RelayUdpSocket::bind_ephemeral(RelaySocketConfig {
            relay_addr,
            room_id: 7,
            local_peer_id: 2,
            remote_host_peer_id: 1,
            host_epoch: 1,
            relay_token: token_client,
            is_server: false,
        })
        .expect("client relay socket");
        let client_handle = client_sock.handle();

        let host_local = host_handle.shared_udp().local_addr().unwrap();
        let client_local = client_handle.shared_udp().local_addr().unwrap();

        // Pump CTRL_REGISTER frames out of mock relay.
        let mut scratch = [0u8; 256];
        let mut regs = 0usize;
        for _ in 0..20 {
            if let Ok((n, _from)) = relay.recv_from(&mut scratch)
                && let Some(h) = RelayHeader::decode(&scratch[..n])
                && (h.flags & FLAG_CONTROL) != 0
                && scratch[RELAY_HEADER_LEN] == CTRL_REGISTER
            {
                regs += 1;
            }
            if regs >= 2 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(regs, 2, "both host and client must emit CTRL_REGISTER");

        // Client sends opaque bytes -> mock relay forwards to Host.
        ClientSocket::send(&mut client_sock, virtual_peer_addr(7, 1), b"hello-host").unwrap();
        let (n, _) = loop {
            if let Ok(r) = relay.recv_from(&mut scratch) {
                break r;
            }
            thread::sleep(Duration::from_millis(2));
        };
        let hdr = RelayHeader::decode(&scratch[..n]).unwrap();
        assert_eq!(hdr.src_peer, 2);
        assert_eq!(hdr.dst_peer, 1);
        assert_eq!(hdr.host_epoch, 1);
        relay.send_to(&scratch[..n], host_local).unwrap();

        let mut rx_buf = [0u8; 256];
        let (rx_len, rx_addr) = ServerSocket::try_recv(&mut host_sock, &mut rx_buf).unwrap();
        assert_eq!(&rx_buf[..rx_len], b"hello-host");
        assert_eq!(rx_addr, virtual_peer_addr(7, 2));

        // Stale-epoch DATA packet must be dropped by client.
        let mut stale = [0u8; RELAY_HEADER_LEN + 4];
        let mut stale_hdr_bytes = [0u8; RELAY_HEADER_LEN];
        RelayHeader {
            room_id: 7,
            host_epoch: 99,
            src_peer: 1,
            dst_peer: 2,
            flags: FLAG_DATA,
            reserved: 0,
        }
        .encode(&mut stale_hdr_bytes);
        stale[..RELAY_HEADER_LEN].copy_from_slice(&stale_hdr_bytes);
        stale[RELAY_HEADER_LEN..].copy_from_slice(b"drop");
        relay.send_to(&stale, client_local).unwrap();

        // Push CTRL_HOST_MIGRATE -> client queues event via handle.
        let mut mig = [0u8; RELAY_HEADER_LEN + 8];
        let mut mig_hdr = [0u8; RELAY_HEADER_LEN];
        RelayHeader {
            room_id: 7,
            host_epoch: 2,
            src_peer: 0,
            dst_peer: 2,
            flags: FLAG_CONTROL,
            reserved: 0,
        }
        .encode(&mut mig_hdr);
        mig[..RELAY_HEADER_LEN].copy_from_slice(&mig_hdr);
        mig[RELAY_HEADER_LEN] = CTRL_HOST_MIGRATE;
        mig[RELAY_HEADER_LEN + 1..RELAY_HEADER_LEN + 3].copy_from_slice(&2u16.to_be_bytes());
        mig[RELAY_HEADER_LEN + 3..RELAY_HEADER_LEN + 5].copy_from_slice(&2u16.to_be_bytes());
        mig[RELAY_HEADER_LEN + 5..RELAY_HEADER_LEN + 7].copy_from_slice(&1u16.to_be_bytes());
        mig[RELAY_HEADER_LEN + 7] = 0;
        relay.send_to(&mig, client_local).unwrap();

        thread::sleep(Duration::from_millis(10));
        let err = ClientSocket::try_recv(&mut client_sock, &mut rx_buf).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);

        let events = client_handle.drain_control_events();
        assert_eq!(
            events,
            vec![RelayControlEvent::HostMigrate {
                new_host_peer_id: 2,
                new_host_epoch: 2,
                departed_host_peer_id: 1,
                host_ready: false,
            }]
        );
    }
}
