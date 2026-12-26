import crypto from "node:crypto";
import type { RelayConfig } from "./config.ts";
import { selectNextHost } from "./election.ts";
import type {
  CreateRoomRequest,
  HeartbeatRequest,
  HeartbeatResponse,
  HostMigrateEvent,
  HostReadyRequest,
  JoinRoomRequest,
  LeaveRoomRequest,
  PeerRecord,
  PublicRoomStatus,
  RoomPlayerSummary,
  RoomRecord,
  RoomSessionCredentials,
  RoomSummary,
  UdpEndpoint,
} from "./types.ts";

const ROOM_CODE_ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

export class RoomError extends Error {
  constructor(
    public readonly status: number,
    public readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "RoomError";
  }
}

export interface RoomStoreCallbacks {
  onHostMigrate?: (ev: HostMigrateEvent) => void;
}

function bytesToHex(bytes: Uint8Array): string {
  return Buffer.from(bytes).toString("hex");
}

function hexToBytes(hex: string | undefined): Uint8Array | null {
  if (!hex || !/^[0-9a-fA-F]+$/.test(hex) || hex.length % 2 !== 0) return null;
  return new Uint8Array(Buffer.from(hex, "hex"));
}

function hashPassword(salt: Uint8Array, password: string): Uint8Array {
  const h = crypto.createHash("sha256");
  h.update(salt);
  h.update(Buffer.from(password, "utf8"));
  return new Uint8Array(h.digest());
}

function timingSafeEqualsBytes(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  return crypto.timingSafeEqual(a, b);
}

function generateRoomCode(used: Set<string>): string {
  for (let attempt = 0; attempt < 64; attempt++) {
    const rnd = crypto.randomBytes(6);
    let code = "";
    for (let i = 0; i < 6; i++) {
      code += ROOM_CODE_ALPHABET[rnd[i]! % ROOM_CODE_ALPHABET.length];
    }
    if (!used.has(code)) return code;
  }
  return crypto.randomBytes(3).toString("hex").toUpperCase();
}

function toPlayerSummaries(room: RoomRecord): RoomPlayerSummary[] {
  const list: RoomPlayerSummary[] = [];
  for (const p of room.peers.values()) {
    list.push({
      peer_id: p.peerId,
      name: p.name,
      preset: p.preset,
      is_host: p.peerId === room.hostPeerId,
    });
  }
  list.sort((a, b) => a.peer_id - b.peer_id);
  return list;
}

function computePublicRoomStatus(room: RoomRecord): PublicRoomStatus {
  if (room.peers.size >= room.maxPlayers) return "full";
  const host = room.peers.get(room.hostPeerId);
  if (host && host.loadingScenes) return "loading";
  return "open";
}

function extractIdentity(
  nested: { name?: string; preset?: string; player_uid?: string } | undefined,
  flatName: string | undefined,
  flatPreset: string | undefined,
  flatUid: string | undefined,
): { name: string; preset: string; playerUid: string } {
  const name = (nested?.name ?? flatName ?? "").trim().slice(0, 32);
  const preset = (nested?.preset ?? flatPreset ?? "Sandy").trim().slice(0, 32) || "Sandy";
  const playerUid = (nested?.player_uid ?? flatUid ?? "").trim();
  if (playerUid.length < 4 || playerUid.length > 64) {
    throw new RoomError(400, "INVALID_PLAYER_UID", "player_uid must be 4..64 characters");
  }
  if (name.length < 1) {
    throw new RoomError(400, "INVALID_PLAYER_NAME", "Player name is required");
  }
  return { name, preset, playerUid };
}

export class RoomStore {
  private readonly rooms = new Map<number, RoomRecord>();
  private readonly codeToId = new Map<string, number>();
  private nextRoomId = 1;
  private relayUdpHost: string;
  private relayUdpPort: number;
  private readonly callbacks: RoomStoreCallbacks;

  constructor(
    private readonly config: RelayConfig,
    callbacks: RoomStoreCallbacks = {},
  ) {
    this.relayUdpHost = config.publicUdpHost;
    this.relayUdpPort = config.udpPort ?? 0;
    this.callbacks = callbacks;
  }

  public setAdvertisedUdpEndpoint(host: string, port: number): void {
    this.relayUdpHost = host;
    this.relayUdpPort = port;
  }

  public getAdvertisedUdpEndpoint(): { host: string; port: number } {
    return { host: this.relayUdpHost, port: this.relayUdpPort };
  }

  public get activeRoomCount(): number {
    return this.rooms.size;
  }

  public getRoomById(roomId: number): RoomRecord | undefined {
    return this.rooms.get(roomId);
  }

  public resolveRoom(idOrCode: string): RoomRecord | undefined {
    const trimmed = idOrCode.trim();
    if (/^\d+$/.test(trimmed)) {
      return this.rooms.get(Number(trimmed));
    }
    const id = this.codeToId.get(trimmed.toUpperCase());
    return id !== undefined ? this.rooms.get(id) : undefined;
  }

  private allocateRoomId(): number {
    for (let i = 0; i < 65535; i++) {
      const candidate = this.nextRoomId;
      this.nextRoomId = this.nextRoomId >= 65535 ? 1 : this.nextRoomId + 1;
      if (!this.rooms.has(candidate)) return candidate;
    }
    throw new RoomError(503, "ROOMS_EXHAUSTED", "All 65535 room slots are currently in use");
  }

  public listRooms(filter: {
    protocol?: number;
    query?: string;
    hideFull?: boolean;
    hideLocked?: boolean;
  }): RoomSummary[] {
    const q = filter.query?.trim().toLowerCase() ?? "";
    const out: RoomSummary[] = [];
    for (const room of this.rooms.values()) {
      if (room.peers.size === 0) continue;
      if (filter.protocol !== undefined && room.protocolVersion !== filter.protocol) continue;
      const hasPassword = room.passwordHash !== null;
      if (filter.hideLocked && hasPassword) continue;
      if (filter.hideFull && room.peers.size >= room.maxPlayers) continue;
      const host = room.peers.get(room.hostPeerId);
      if (!host) continue;
      if (room.state === "active" && !host.isPlaying && !host.loadingScenes) continue;
      const hostName = host.name;
      if (
        q.length > 0 &&
        !room.name.toLowerCase().includes(q) &&
        !room.roomCode.toLowerCase().includes(q) &&
        !hostName.toLowerCase().includes(q)
      ) {
        continue;
      }
      out.push({
        room_id: room.roomId,
        room_code: room.roomCode,
        name: room.name,
        host_name: hostName,
        status: computePublicRoomStatus(room),
        has_password: hasPassword,
        protocol_version: room.protocolVersion,
        player_count: room.peers.size,
        max_players: room.maxPlayers,
        players: toPlayerSummaries(room),
        host_peer_id: room.hostPeerId,
        host_epoch: room.hostEpoch,
        scene_handle: room.sceneHandle,
        relay_udp_host: this.relayUdpHost,
        relay_udp_port: this.relayUdpPort,
      });
    }
    out.sort((a, b) => b.player_count - a.player_count || a.room_id - b.room_id);
    return out;
  }

  public createRoom(req: CreateRoomRequest, now = Date.now()): RoomSessionCredentials {
    if (this.rooms.size >= this.config.maxRooms) {
      throw new RoomError(503, "MAX_ROOMS_REACHED", "Relay server room limit reached");
    }
    const name = typeof req.name === "string" ? req.name.trim() : "";
    if (name.length < 1 || name.length > 48) {
      throw new RoomError(400, "INVALID_NAME", "Room name must be 1..48 characters");
    }
    if (
      !Number.isInteger(req.protocol_version) ||
      req.protocol_version < this.config.minProtocolVersion ||
      req.protocol_version > this.config.maxProtocolVersion
    ) {
      throw new RoomError(
        403,
        "PROTOCOL_MISMATCH",
        `Unsupported protocol_version ${req.protocol_version}`,
      );
    }
    const maxPlayers = Math.max(
      2,
      Math.min(this.config.maxPlayersPerRoom, Math.trunc(req.max_players || 4)),
    );
    const id = extractIdentity(req.host, req.player_name, req.preset, req.player_uid);

    const passwordRaw =
      typeof req.password === "string" && req.password.length > 0 ? req.password : null;
    if (passwordRaw !== null && passwordRaw.length > 64) {
      throw new RoomError(400, "INVALID_PASSWORD", "Password must be <= 64 characters");
    }
    const passwordSalt = passwordRaw !== null ? new Uint8Array(crypto.randomBytes(16)) : null;
    const passwordHash =
      passwordRaw !== null && passwordSalt !== null ? hashPassword(passwordSalt, passwordRaw) : null;

    const roomId = this.allocateRoomId();
    const roomCode = generateRoomCode(new Set(this.codeToId.keys()));
    const netcodeKey = new Uint8Array(crypto.randomBytes(32));
    const netcodeKeyHex = bytesToHex(netcodeKey);
    const sessionToken = new Uint8Array(crypto.randomBytes(16));
    const sessionTokenHex = bytesToHex(sessionToken);

    const hostPeer: PeerRecord = {
      peerId: 1,
      playerUid: id.playerUid,
      name: id.name,
      preset: id.preset,
      sessionToken,
      sessionTokenHex,
      udpEndpoint: null,
      lastHttpAt: now,
      lastUdpAt: 0,
      lastSeenAt: now,
      isPlaying: true,
      loadingScenes: false,
      rttMs: 0,
      joinedAt: now,
    };

    const room: RoomRecord = {
      roomId,
      roomCode,
      name,
      passwordSalt,
      passwordHash,
      maxPlayers,
      protocolVersion: req.protocol_version,
      sceneHandle: Number.isInteger(req.scene_handle) ? (req.scene_handle as number) : 0,
      hostPeerId: 1,
      hostEpoch: 1,
      state: "active",
      netcodeKey,
      netcodeKeyHex,
      nextPeerId: 2,
      peers: new Map([[1, hostPeer]]),
      createdAt: now,
      emptySince: null,
      migrationStartedAt: null,
      departedHostPeerId: null,
    };

    this.rooms.set(roomId, room);
    this.codeToId.set(roomCode, roomId);

    return {
      room_id: room.roomId,
      room_code: room.roomCode,
      peer_id: hostPeer.peerId,
      assigned_peer_id: hostPeer.peerId,
      host_peer_id: room.hostPeerId,
      host_epoch: room.hostEpoch,
      relay_token: hostPeer.sessionTokenHex,
      session_token_hex: hostPeer.sessionTokenHex,
      netcode_key_hex: room.netcodeKeyHex,
      players: toPlayerSummaries(room),
      relay_udp_host: this.relayUdpHost,
      relay_udp_port: this.relayUdpPort,
    };
  }

  public joinRoom(idOrCode: string, req: JoinRoomRequest, now = Date.now()): RoomSessionCredentials {
    const room = this.resolveRoom(idOrCode);
    if (!room || room.peers.size === 0) {
      throw new RoomError(404, "ROOM_NOT_FOUND", "Room not found");
    }
    if (req.protocol_version !== room.protocolVersion) {
      throw new RoomError(
        403,
        "PROTOCOL_MISMATCH",
        `Room uses protocol ${room.protocolVersion}, client sent ${req.protocol_version}`,
      );
    }
    if (room.passwordHash && room.passwordSalt) {
      const candidate = typeof req.password === "string" ? req.password : "";
      const candidateHash = hashPassword(room.passwordSalt, candidate);
      if (!timingSafeEqualsBytes(candidateHash, room.passwordHash)) {
        throw new RoomError(403, "INVALID_PASSWORD", "Incorrect room password");
      }
    }
    const id = extractIdentity(req.peer, req.player_name, req.preset, req.player_uid);

    // Re-join with same player_uid refreshes token & metadata instead of duplicating slot.
    let existingPeer: PeerRecord | undefined;
    for (const p of room.peers.values()) {
      if (p.playerUid === id.playerUid) {
        existingPeer = p;
        break;
      }
    }
    if (!existingPeer && room.peers.size >= room.maxPlayers) {
      throw new RoomError(409, "ROOM_FULL", "Room is full");
    }

    const sessionToken = new Uint8Array(crypto.randomBytes(16));
    const sessionTokenHex = bytesToHex(sessionToken);
    let assigned: PeerRecord;

    if (existingPeer) {
      existingPeer.name = id.name;
      existingPeer.preset = id.preset;
      existingPeer.sessionToken = sessionToken;
      existingPeer.sessionTokenHex = sessionTokenHex;
      existingPeer.lastHttpAt = now;
      existingPeer.lastSeenAt = now;
      assigned = existingPeer;
    } else {
      const peerId = room.nextPeerId++;
      if (peerId > 65534) {
        throw new RoomError(409, "PEER_IDS_EXHAUSTED", "Room peer ID sequence exhausted");
      }
      assigned = {
        peerId,
        playerUid: id.playerUid,
        name: id.name,
        preset: id.preset,
        sessionToken,
        sessionTokenHex,
        udpEndpoint: null,
        lastHttpAt: now,
        lastUdpAt: 0,
        lastSeenAt: now,
        isPlaying: false,
        loadingScenes: true,
        rttMs: 0,
        joinedAt: now,
      };
      room.peers.set(peerId, assigned);
      room.emptySince = null;
    }

    return {
      room_id: room.roomId,
      room_code: room.roomCode,
      peer_id: assigned.peerId,
      assigned_peer_id: assigned.peerId,
      host_peer_id: room.hostPeerId,
      host_epoch: room.hostEpoch,
      relay_token: assigned.sessionTokenHex,
      session_token_hex: assigned.sessionTokenHex,
      netcode_key_hex: room.netcodeKeyHex,
      players: toPlayerSummaries(room),
      relay_udp_host: this.relayUdpHost,
      relay_udp_port: this.relayUdpPort,
    };
  }

  private authenticatePeer(
    room: RoomRecord,
    peerId: number,
    tokenHex: string | undefined,
  ): PeerRecord {
    const peer = room.peers.get(peerId);
    if (!peer) {
      throw new RoomError(404, "PEER_NOT_FOUND", "Peer is not a member of this room");
    }
    const provided = hexToBytes(tokenHex);
    if (!provided || !timingSafeEqualsBytes(provided, peer.sessionToken)) {
      throw new RoomError(403, "INVALID_TOKEN", "Invalid session token");
    }
    return peer;
  }

  public heartbeat(idOrCode: string, req: HeartbeatRequest, now = Date.now()): HeartbeatResponse {
    const room = this.resolveRoom(idOrCode);
    if (!room) {
      throw new RoomError(404, "ROOM_NOT_FOUND", "Room not found");
    }
    const token = req.relay_token ?? req.session_token_hex;
    const peer = this.authenticatePeer(room, req.peer_id, token);

    peer.lastHttpAt = now;
    peer.lastSeenAt = now;
    if (typeof req.loading_scenes === "boolean") {
      peer.loadingScenes = req.loading_scenes;
      if (req.is_playing === undefined) {
        peer.isPlaying = !req.loading_scenes;
      }
    }
    if (typeof req.is_playing === "boolean") peer.isPlaying = req.is_playing;
    if (typeof req.rtt_ms === "number" && Number.isFinite(req.rtt_ms) && req.rtt_ms >= 0) {
      peer.rttMs = req.rtt_ms;
    }
    const updatedName = req.name ?? req.player_name;
    if (typeof updatedName === "string" && updatedName.trim().length > 0) {
      peer.name = updatedName.trim().slice(0, 32);
    }
    if (typeof req.preset === "string" && req.preset.trim().length > 0) {
      peer.preset = req.preset.trim().slice(0, 32);
    }
    if (peer.peerId === room.hostPeerId && typeof req.scene_handle === "number") {
      room.sceneHandle = Math.trunc(req.scene_handle);
    }

    const epochAdvanced = req.host_epoch < room.hostEpoch;
    const roleRevoked = epochAdvanced && peer.peerId !== room.hostPeerId && req.host_epoch > 0;

    return {
      ok: true,
      state: room.state,
      host_peer_id: room.hostPeerId,
      host_epoch: room.hostEpoch,
      host_ready: room.state === "active",
      role_revoked: roleRevoked,
      netcode_key_hex: epochAdvanced ? room.netcodeKeyHex : null,
      active_peer_ids: Array.from(room.peers.keys()).sort((a, b) => a - b),
      players: toPlayerSummaries(room),
    };
  }

  public hostReady(idOrCode: string, req: HostReadyRequest, now = Date.now()): HeartbeatResponse {
    const room = this.resolveRoom(idOrCode);
    if (!room) {
      throw new RoomError(404, "ROOM_NOT_FOUND", "Room not found");
    }
    const token = req.relay_token ?? req.session_token_hex;
    const peer = this.authenticatePeer(room, req.peer_id, token);
    peer.lastHttpAt = now;
    peer.lastSeenAt = now;
    peer.isPlaying = true;
    peer.loadingScenes = false;

    if (peer.peerId !== room.hostPeerId || req.host_epoch !== room.hostEpoch) {
      return {
        ok: false,
        state: room.state,
        host_peer_id: room.hostPeerId,
        host_epoch: room.hostEpoch,
        host_ready: room.state === "active",
        role_revoked: true,
        netcode_key_hex: room.netcodeKeyHex,
        active_peer_ids: Array.from(room.peers.keys()).sort((a, b) => a - b),
        players: toPlayerSummaries(room),
      };
    }

    const wasMigrating = room.state === "migrating";
    const departed = room.departedHostPeerId ?? 0;
    room.state = "active";
    room.migrationStartedAt = null;
    room.departedHostPeerId = null;

    if (wasMigrating && this.callbacks.onHostMigrate) {
      const targets: UdpEndpoint[] = [];
      for (const other of room.peers.values()) {
        if (other.peerId !== room.hostPeerId && other.udpEndpoint) {
          targets.push(other.udpEndpoint);
        }
      }
      if (targets.length > 0) {
        this.callbacks.onHostMigrate({
          roomId: room.roomId,
          newHostPeerId: room.hostPeerId,
          newEpoch: room.hostEpoch,
          departedHostPeerId: departed,
          hostReady: true,
          targets,
        });
      }
    }

    return {
      ok: true,
      state: room.state,
      host_peer_id: room.hostPeerId,
      host_epoch: room.hostEpoch,
      host_ready: true,
      role_revoked: false,
      netcode_key_hex: null,
      active_peer_ids: Array.from(room.peers.keys()).sort((a, b) => a - b),
      players: toPlayerSummaries(room),
    };
  }

  public leaveRoom(idOrCode: string, req: LeaveRoomRequest, now = Date.now()): void {
    const room = this.resolveRoom(idOrCode);
    if (!room) {
      throw new RoomError(404, "ROOM_NOT_FOUND", "Room not found");
    }
    const token = req.relay_token ?? req.session_token_hex;
    this.authenticatePeer(room, req.peer_id, token);
    this.removePeerAndMaybeMigrate(room, req.peer_id, now, true);
  }

  /**
   * Authenticates and binds/refreshes a peer's observed NAT UDP endpoint via `CTRL_REGISTER` / `CTRL_KEEPALIVE`.
   */
  public bindUdpPeer(
    roomId: number,
    peerId: number,
    token: Uint8Array,
    endpoint: UdpEndpoint,
    now = Date.now(),
  ): RoomRecord | null {
    const room = this.rooms.get(roomId);
    if (!room) return null;
    const peer = room.peers.get(peerId);
    if (!peer) return null;
    if (!timingSafeEqualsBytes(token, peer.sessionToken)) return null;

    peer.udpEndpoint = { address: endpoint.address, port: endpoint.port };
    peer.lastUdpAt = now;
    peer.lastSeenAt = now;
    return room;
  }

  /**
   * Verifies that `(roomId, peerId)` matches the bound UDP source endpoint and touches `lastUdpAt`.
   */
  public touchUdpPeer(
    roomId: number,
    peerId: number,
    endpoint: UdpEndpoint,
    now = Date.now(),
  ): RoomRecord | null {
    const room = this.rooms.get(roomId);
    if (!room) return null;
    const peer = room.peers.get(peerId);
    if (!peer || !peer.udpEndpoint) return null;
    if (peer.udpEndpoint.address !== endpoint.address || peer.udpEndpoint.port !== endpoint.port) {
      return null;
    }
    peer.lastUdpAt = now;
    peer.lastSeenAt = now;
    return room;
  }

  private removePeerAndMaybeMigrate(
    room: RoomRecord,
    departedPeerId: number,
    now: number,
    deleteImmediatelyIfEmpty: boolean,
  ): void {
    room.peers.delete(departedPeerId);

    if (room.peers.size === 0) {
      if (deleteImmediatelyIfEmpty) {
        this.deleteRoom(room);
      } else if (room.emptySince === null) {
        room.emptySince = now;
      }
      return;
    }

    if (departedPeerId === room.hostPeerId) {
      this.triggerElection(room, departedPeerId, now);
    }
  }

  private triggerElection(room: RoomRecord, departedHostPeerId: number, now: number): void {
    const nextHost = selectNextHost(room.peers.values());
    if (!nextHost) {
      // No surviving peer is in a playable world or actively loading — close room immediately
      // instead of leaving a zombie Main-Menu room open (#388).
      this.deleteRoom(room);
      return;
    }

    room.hostEpoch = room.hostEpoch >= 65535 ? 1 : room.hostEpoch + 1;
    room.hostPeerId = nextHost.peerId;
    room.netcodeKey = new Uint8Array(crypto.randomBytes(32));
    room.netcodeKeyHex = bytesToHex(room.netcodeKey);
    room.state = "migrating";
    room.migrationStartedAt = now;
    room.departedHostPeerId = departedHostPeerId;

    if (this.callbacks.onHostMigrate) {
      const targets: UdpEndpoint[] = [];
      for (const p of room.peers.values()) {
        if (p.udpEndpoint) targets.push(p.udpEndpoint);
      }
      if (targets.length > 0) {
        this.callbacks.onHostMigrate({
          roomId: room.roomId,
          newHostPeerId: room.hostPeerId,
          newEpoch: room.hostEpoch,
          departedHostPeerId,
          hostReady: false,
          targets,
        });
      }
    }
  }

  private deleteRoom(room: RoomRecord): void {
    this.rooms.delete(room.roomId);
    this.codeToId.delete(room.roomCode);
  }

  /**
   * 1-second TTL sweeper enforcing:
   * - Normal peer silence (> 15s, or > 65s while `loadingScenes === true`) -> eviction.
   * - Active Host silence (> 5s, or > 15s while `loadingScenes === true`) -> host election.
   * - Cascading re-election if newly elected Host fails to call `/host-ready` within 8s.
   * - Empty room cleanup after `emptyRoomPurgeMs`.
   */
  public sweep(now = Date.now()): void {
    for (const room of Array.from(this.rooms.values())) {
      if (room.peers.size === 0) {
        if (room.emptySince !== null && now - room.emptySince >= this.config.emptyRoomPurgeMs) {
          this.deleteRoom(room);
        }
        continue;
      }

      // 1. Check migration grace deadline (double-disconnect cascading re-election).
      if (
        room.state === "migrating" &&
        room.migrationStartedAt !== null &&
        now - room.migrationStartedAt >= this.config.migrationGraceMs
      ) {
        const failedHostId = room.hostPeerId;
        this.removePeerAndMaybeMigrate(room, failedHostId, now, true);
        continue;
      }

      // 2. Evict timed-out non-host peers first so election never picks a dead peer.
      const toEvict: number[] = [];
      for (const peer of room.peers.values()) {
        if (peer.peerId === room.hostPeerId) continue;
        const limit = peer.loadingScenes
          ? this.config.peerLoadingTimeoutMs
          : this.config.peerTimeoutMs;
        if (now - peer.lastSeenAt >= limit) {
          toEvict.push(peer.peerId);
        }
      }
      for (const pid of toEvict) {
        room.peers.delete(pid);
      }

      // 3. Check current host timeout (only when active; migrating uses migrationGraceMs above).
      if (room.state === "active") {
        const host = room.peers.get(room.hostPeerId);
        if (!host) {
          this.triggerElection(room, room.hostPeerId, now);
        } else {
          const hostLimit = host.loadingScenes
            ? this.config.hostLoadingTimeoutMs
            : this.config.hostTimeoutMs;
          if (now - host.lastSeenAt >= hostLimit) {
            this.removePeerAndMaybeMigrate(room, host.peerId, now, false);
          }
        }
      }

      if (room.peers.size === 0 && room.emptySince === null) {
        room.emptySince = now;
      }
    }
  }
}
