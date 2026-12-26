# `fots-relay` — Flight of the Swallow Discovery & Opaque UDP Relay Server

Standalone TypeScript / **Bun** server providing:
1. **HTTP/JSON Discovery Control Plane** (`Bun.serve`, OpenAPI 3.1 at `GET /v1/openapi.json`): room creation, password protection (salted SHA-256), room browser listing with live player rosters, heartbeats with 65s asset-load grace, and deterministic automatic **Host Migration**.
2. **Zero-Game-Logic 12-Byte Opaque UDP Relay Data Plane** (`Bun.udpSocket`): NAT-friendly UDP proxy forwarding end-to-end encrypted `renet2_netcode` payloads untouched, unauthenticated `CTRL_PING`/`CTRL_PONG` RTT probes, `dst_peer = 0xFFFF` room fanout broadcast, and `host_epoch` split-brain fencing.

Zero `renet2` or `postcard` dependency on the server — runs on Linux, Windows, macOS, ARM64, or Docker without cross-compilation.

> **Status:** Experimental prototype / proof of concept — not a production-grade server.
>
> **Required for Docker / remote VPS hosting:** Both **`FOTS_UDP_PORT`** (matching `-p <port>:<port>/udp`) and **`RELAY_PUBLIC_HOST`** (public IP or hostname) are **required** so remote clients can reach the UDP relay.

## Quick Start (Local)

```bash
bun run start
```

Run the test suite:

```bash
bun test
```

## Environment Variables

| Variable | Default | Description |
|---|---|---|
| `FOTS_HTTP_HOST` | `0.0.0.0` | HTTP bind address |
| `FOTS_HTTP_PORT` | `7780` | HTTP discovery API port |
| `FOTS_UDP_HOST` | `0.0.0.0` | UDP relay bind address |
| `RELAY_UDP_PORT_RANGE` | `30000-59999` | Random free UDP port range sampled at startup |
| `FOTS_UDP_PORT` | *(required in Docker/VPS)* | **Required** pinned UDP port for Docker / firewalled VPS (`-p <port>:<port>/udp`) |
| `RELAY_PUBLIC_HOST` | *(required in Docker/VPS)* | **Required** public IP/hostname advertised in `/v1/health`, `/v1/rooms`, and `/join` (local default: `127.0.0.1`) |
| `FOTS_MAX_ROOMS` | `512` | Max concurrent rooms |
| `FOTS_MAX_PLAYERS` | `8` | Max players per room (`2..=8`) |
| `FOTS_HOST_TIMEOUT_MS` | `5000` | Silence timeout before triggering Host Migration (`15000` when loading) |
| `FOTS_PEER_TIMEOUT_MS` | `15000` | Normal peer silence eviction timeout (`65000` when `loading_scenes: true`) |
| `FOTS_MIGRATION_GRACE_MS` | `8000` | Grace period before cascading re-election if elected Host crashes |

## Docker / VPS Deployment

```bash
docker build -t fots-relay .
docker run -d --name fots-relay \
  -p 7780:7780/tcp \
  -p 41234:41234/udp \
  -e FOTS_UDP_PORT=41234 \
  -e RELAY_PUBLIC_HOST=relay.example.com \
  fots-relay
```

Or bind directly on the host network (`--network host`) to let `RELAY_UDP_PORT_RANGE=30000-59999` pick a random free UDP port automatically — clients discover `relay_udp_host` and `relay_udp_port` automatically from `GET /v1/health` / `POST /v1/rooms`.

## Wire Contract Summary

### HTTP Endpoints (OpenAPI 3.1)
- `GET /v1/health` — status, uptime, `rooms_count`, advertised `relay_udp_host` & `relay_udp_port`
- `GET /v1/openapi.json` — full OpenAPI 3.1 JSON schema
- `GET /v1/rooms` — active rooms with `status: "open" | "full" | "loading"`, `players[]`, `host_peer_id`, `host_epoch`
- `POST /v1/rooms` — create room (`peer_id = 1`, `host_epoch = 1`, salted SHA-256 optional password)
- `POST /v1/rooms/:roomId/join` — join by `room_id` or 6-char `room_code` (validates password, protocol, capacity)
- `POST /v1/rooms/:roomId/heartbeat` — refresh liveness, `loading_scenes`, roster, and poll authoritative `host_peer_id`/`host_epoch`
- `POST /v1/rooms/:roomId/host-ready` — newly elected Host confirms `RenetServer` is live for `host_epoch`
- `POST /v1/rooms/:roomId/leave` — graceful exit; immediately elects next Host if Host leaves

### 12-Byte Big-Endian UDP Header
`[magic: u16 = 0x4652 "FR", room_id: u16, host_epoch: u16, src_peer: u16, dst_peer: u16, flags: u8, reserved: u8]`
- `flags`: `0x01 = DATA`, `0x02 = FANOUT` (`dst_peer = 0xFFFF`), `0x04 = CONTROL` (`dst_peer = 0x0000`)
- Control opcodes (byte 12):
  - `0x01 CTRL_REGISTER` `[0x01, token:16B]` -> replies `0x07 CTRL_REGISTER_ACK` `[0x07, host_peer:u16, host_epoch:u16, host_ready:u8]`
  - `0x02 CTRL_KEEPALIVE` `[0x02, token:16B]` -> refreshes NAT binding & replies `0x07 CTRL_REGISTER_ACK`
  - `0x03 CTRL_HOST_MIGRATE` `[0x03, new_host:u16, new_epoch:u16, departed_host:u16, host_ready:u8]`
  - `0x05 CTRL_PING` `[0x05, nonce:8B]` -> unauthenticated immediate `0x06 CTRL_PONG` `[0x06, nonce:8B]`
