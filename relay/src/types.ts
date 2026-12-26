/**
 * Shared OpenAPI 3.1 HTTP DTOs and 12-byte UDP Relay Wire Constants.
 * Aligned bit-for-bit with `multiplayer/src/discovery/` & `transport/relay_socket.rs` (#218).
 */

// ---------------------------------------------------------------------------
// 12-Byte UDP Proxy Header Constants (Big-Endian)
// ---------------------------------------------------------------------------
export const RELAY_HEADER_BYTES = 12;
export const RELAY_MAGIC = 0x4652; // 'F','R'
export const MAX_RELAY_PAYLOAD_BYTES = 1400;

export const DST_PEER_CONTROL = 0x0000;
export const DST_PEER_FANOUT = 0xffff;

export const FLAG_DATA = 0x01;
export const FLAG_FANOUT = 0x02;
export const FLAG_CONTROL = 0x04;

// Control opcodes (byte 12 when flags === FLAG_CONTROL && dst_peer === DST_PEER_CONTROL)
export const CTRL_REGISTER = 0x01; // [0x01, token:16B]
export const CTRL_KEEPALIVE = 0x02; // [0x02, token:16B]
export const CTRL_HOST_MIGRATE = 0x03; // [0x03, new_host:u16BE, new_epoch:u16BE, departed_host:u16BE, host_ready:u8]
export const CTRL_PING = 0x05; // [0x05, nonce:u64BE]
export const CTRL_PONG = 0x06; // [0x06, nonce:u64BE]
export const CTRL_REGISTER_ACK = 0x07; // [0x07, host_peer:u16BE, host_epoch:u16BE, host_ready:u8]

export interface RelayHeader {
  magic: number;
  roomId: number;
  hostEpoch: number;
  srcPeer: number;
  dstPeer: number;
  flags: number;
  reserved: number;
}

export interface UdpEndpoint {
  address: string;
  port: number;
}

// ---------------------------------------------------------------------------
// HTTP / OpenAPI 3.1 DTOs
// ---------------------------------------------------------------------------

/** Public room browser status (never exposes internal "migrating" state). */
export type PublicRoomStatus = "open" | "full" | "loading";

/** Internal room lifecycle state. */
export type InternalRoomState = "active" | "migrating";

export interface HealthResponse {
  ok: boolean;
  status: "ok";
  server_version: string;
  min_protocol_version: number;
  max_protocol_version: number;
  relay_udp_host: string;
  relay_udp_port: number;
  uptime_s: number;
  rooms_count: number;
  active_rooms: number;
}

export interface PeerIdentity {
  name: string;
  preset: string;
  player_uid: string;
}

export interface RoomPlayerSummary {
  peer_id: number;
  name: string;
  preset: string;
  is_host: boolean;
}

export interface RoomSummary {
  room_id: number;
  room_code: string;
  name: string;
  host_name: string;
  status: PublicRoomStatus;
  has_password: boolean;
  protocol_version: number;
  player_count: number;
  max_players: number;
  players: RoomPlayerSummary[];
  host_peer_id: number;
  host_epoch: number;
  scene_handle: number;
  relay_udp_host: string;
  relay_udp_port: number;
}

export interface RoomListResponse {
  rooms: RoomSummary[];
  server_time_ms: number;
}

export interface CreateRoomRequest {
  name: string;
  password?: string | null;
  max_players: number;
  protocol_version: number;
  /** Primary nested identity per #218. */
  host?: PeerIdentity;
  /** Optional flat fallback fields per spike §1.3. */
  player_uid?: string;
  player_name?: string;
  preset?: string;
  scene_handle?: number;
}

export interface JoinRoomRequest {
  password?: string | null;
  protocol_version: number;
  /** Primary nested identity per #218. */
  peer?: PeerIdentity;
  /** Optional flat fallback fields per spike §1.3. */
  player_uid?: string;
  player_name?: string;
  preset?: string;
}

export interface RoomSessionCredentials {
  room_id: number;
  room_code: string;
  peer_id: number;
  assigned_peer_id: number;
  host_peer_id: number;
  host_epoch: number;
  relay_token: string;
  session_token_hex: string;
  netcode_key_hex: string;
  players: RoomPlayerSummary[];
  relay_udp_host: string;
  relay_udp_port: number;
}

export interface HeartbeatRequest {
  peer_id: number;
  relay_token?: string;
  session_token_hex?: string;
  host_epoch: number;
  loading_scenes?: boolean;
  is_playing?: boolean;
  scene_handle?: number;
  rtt_ms?: number;
  name?: string;
  player_name?: string;
  preset?: string;
}

export interface HeartbeatResponse {
  ok: boolean;
  state: InternalRoomState;
  host_peer_id: number;
  host_epoch: number;
  host_ready: boolean;
  role_revoked: boolean;
  netcode_key_hex: string | null;
  active_peer_ids: number[];
  players: RoomPlayerSummary[];
}

export interface HostReadyRequest {
  peer_id: number;
  relay_token?: string;
  session_token_hex?: string;
  host_epoch: number;
}

export interface LeaveRoomRequest {
  peer_id: number;
  relay_token?: string;
  session_token_hex?: string;
}

export interface ErrorResponse {
  error: string;
  code: string;
}

// ---------------------------------------------------------------------------
// Internal Store Structures
// ---------------------------------------------------------------------------

export interface PeerRecord {
  peerId: number;
  playerUid: string;
  name: string;
  preset: string;
  sessionToken: Uint8Array;
  sessionTokenHex: string;
  udpEndpoint: UdpEndpoint | null;
  lastHttpAt: number;
  lastUdpAt: number;
  lastSeenAt: number;
  isPlaying: boolean;
  loadingScenes: boolean;
  rttMs: number;
  joinedAt: number;
}

export interface RoomRecord {
  roomId: number;
  roomCode: string;
  name: string;
  passwordSalt: Uint8Array | null;
  passwordHash: Uint8Array | null;
  maxPlayers: number;
  protocolVersion: number;
  sceneHandle: number;
  hostPeerId: number;
  hostEpoch: number;
  state: InternalRoomState;
  netcodeKey: Uint8Array;
  netcodeKeyHex: string;
  nextPeerId: number;
  peers: Map<number, PeerRecord>;
  createdAt: number;
  emptySince: number | null;
  migrationStartedAt: number | null;
  departedHostPeerId: number | null;
}

export interface HostMigrateEvent {
  roomId: number;
  newHostPeerId: number;
  newEpoch: number;
  departedHostPeerId: number;
  hostReady: boolean;
  targets: UdpEndpoint[];
}
