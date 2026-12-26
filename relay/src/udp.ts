import type { RelayConfig } from "./config.ts";
import type { RoomStore } from "./rooms.ts";
import {
  CTRL_HOST_MIGRATE,
  CTRL_KEEPALIVE,
  CTRL_PING,
  CTRL_PONG,
  CTRL_REGISTER,
  CTRL_REGISTER_ACK,
  DST_PEER_CONTROL,
  DST_PEER_FANOUT,
  FLAG_CONTROL,
  FLAG_DATA,
  FLAG_FANOUT,
  MAX_RELAY_PAYLOAD_BYTES,
  RELAY_HEADER_BYTES,
  RELAY_MAGIC,
  type HostMigrateEvent,
  type RelayHeader,
  type UdpEndpoint,
} from "./types.ts";
import { bindBunUdpSocket, type UdpTransportAdapter } from "./udp-adapter.ts";

export function encodeRelayHeader(
  hdr: RelayHeader,
  out = new Uint8Array(RELAY_HEADER_BYTES),
): Uint8Array {
  const view = new DataView(out.buffer, out.byteOffset, RELAY_HEADER_BYTES);
  view.setUint16(0, hdr.magic, false);
  view.setUint16(2, hdr.roomId & 0xffff, false);
  view.setUint16(4, hdr.hostEpoch & 0xffff, false);
  view.setUint16(6, hdr.srcPeer & 0xffff, false);
  view.setUint16(8, hdr.dstPeer & 0xffff, false);
  view.setUint8(10, hdr.flags & 0xff);
  view.setUint8(11, hdr.reserved & 0xff);
  return out;
}

export function decodeRelayHeader(buf: Uint8Array): RelayHeader | null {
  if (buf.byteLength < RELAY_HEADER_BYTES) return null;
  const view = new DataView(buf.buffer, buf.byteOffset, RELAY_HEADER_BYTES);
  const magic = view.getUint16(0, false);
  if (magic !== RELAY_MAGIC) return null;
  return {
    magic,
    roomId: view.getUint16(2, false),
    hostEpoch: view.getUint16(4, false),
    srcPeer: view.getUint16(6, false),
    dstPeer: view.getUint16(8, false),
    flags: view.getUint8(10),
    reserved: view.getUint8(11),
  };
}

export function buildRelayPacket(hdr: RelayHeader, payload: Uint8Array): Uint8Array {
  const frame = new Uint8Array(RELAY_HEADER_BYTES + payload.byteLength);
  encodeRelayHeader(hdr, frame);
  frame.set(payload, RELAY_HEADER_BYTES);
  return frame;
}

export interface UdpRelayMetrics {
  rxPackets: number;
  txPackets: number;
  droppedMalformed: number;
  droppedStaleEpoch: number;
  droppedUnbound: number;
  pingsAnswered: number;
  registersAccepted: number;
  keepalivesAccepted: number;
  fanoutBroadcasts: number;
}

/**
 * Zero-game-logic 12-byte Opaque UDP Relay Server.
 * Parses ONLY the first 12 bytes (`RelayHeader`) and forwards bytes `12..N` untouched.
 */
export class UdpRelayServer {
  private adapter: UdpTransportAdapter | null = null;
  private readonly pingRateBuckets = new Map<string, { count: number; windowStart: number }>();
  private readonly pendingTimers = new Set<ReturnType<typeof setTimeout>>();

  public readonly metrics: UdpRelayMetrics = {
    rxPackets: 0,
    txPackets: 0,
    droppedMalformed: 0,
    droppedStaleEpoch: 0,
    droppedUnbound: 0,
    pingsAnswered: 0,
    registersAccepted: 0,
    keepalivesAccepted: 0,
    fanoutBroadcasts: 0,
  };

  constructor(
    private readonly config: RelayConfig,
    private readonly store: RoomStore,
  ) {}

  public get port(): number {
    return this.adapter?.port ?? 0;
  }

  public async start(): Promise<number> {
    this.adapter = await bindBunUdpSocket({
      hostname: this.config.udpHost,
      explicitPort: this.config.udpPort,
      rangeMin: this.config.udpPortRangeMin,
      rangeMax: this.config.udpPortRangeMax,
      onPacket: (data, remote) => this.handleDatagram(data, remote),
    });
    this.store.setAdvertisedUdpEndpoint(this.config.publicUdpHost, this.adapter.port);
    return this.adapter.port;
  }

  public stop(): void {
    for (const timer of this.pendingTimers) {
      clearTimeout(timer);
    }
    this.pendingTimers.clear();
    this.adapter?.close();
    this.adapter = null;
  }

  private sendRaw(frame: Uint8Array, target: UdpEndpoint): void {
    if (!this.adapter) return;
    this.adapter.send(frame, target.port, target.address);
    this.metrics.txPackets++;
  }

  private allowPing(ip: string, now: number): boolean {
    if (this.config.disableRateLimit) return true;
    const bucket = this.pingRateBuckets.get(ip);
    if (!bucket || now - bucket.windowStart >= 10_000) {
      this.pingRateBuckets.set(ip, { count: 1, windowStart: now });
      return true;
    }
    if (bucket.count >= 60) return false;
    bucket.count++;
    return true;
  }

  public handleDatagram(buf: Uint8Array, remote: UdpEndpoint, now = Date.now()): void {
    this.metrics.rxPackets++;
    if (
      buf.byteLength < RELAY_HEADER_BYTES ||
      buf.byteLength > RELAY_HEADER_BYTES + MAX_RELAY_PAYLOAD_BYTES
    ) {
      this.metrics.droppedMalformed++;
      return;
    }

    const hdr = decodeRelayHeader(buf);
    if (!hdr) {
      this.metrics.droppedMalformed++;
      return;
    }

    const payload = buf.subarray(RELAY_HEADER_BYTES);

    // 1. Control plane over UDP (flags === 0x04, dst_peer === 0x0000)
    if ((hdr.flags & FLAG_CONTROL) !== 0 && hdr.dstPeer === DST_PEER_CONTROL) {
      this.handleControl(hdr, payload, remote, now);
      return;
    }

    // 2. Opaque DATA forwarding (FLAG_DATA 0x01 or FLAG_FANOUT 0x02)
    if ((hdr.flags & (FLAG_DATA | FLAG_FANOUT)) === 0) {
      this.metrics.droppedMalformed++;
      return;
    }

    const room = this.store.touchUdpPeer(hdr.roomId, hdr.srcPeer, remote, now);
    if (!room) {
      this.metrics.droppedUnbound++;
      return;
    }

    // Hard split-brain fence: drop any DATA packet carrying a stale/mismatched host_epoch.
    if (hdr.hostEpoch !== room.hostEpoch) {
      this.metrics.droppedStaleEpoch++;
      return;
    }

    // Server-side fanout broadcast (dst_peer === 0xFFFF) to every other bound peer in room.
    if (hdr.dstPeer === DST_PEER_FANOUT) {
      this.metrics.fanoutBroadcasts++;
      for (const peer of room.peers.values()) {
        if (peer.peerId === hdr.srcPeer || !peer.udpEndpoint) continue;
        this.sendRaw(buf, peer.udpEndpoint);
      }
      return;
    }

    // Unicast peer-to-peer opaque forwarding.
    const dst = room.peers.get(hdr.dstPeer);
    if (!dst || !dst.udpEndpoint) {
      this.metrics.droppedUnbound++;
      return;
    }
    this.sendRaw(buf, dst.udpEndpoint);
  }

  private handleControl(
    hdr: RelayHeader,
    payload: Uint8Array,
    remote: UdpEndpoint,
    now: number,
  ): void {
    if (payload.byteLength < 1) {
      this.metrics.droppedMalformed++;
      return;
    }
    const opcode = payload[0];

    // Unauthenticated RTT probe: CTRL_PING (0x05, 8B nonce) -> CTRL_PONG (0x06, same 8B nonce)
    if (opcode === CTRL_PING) {
      if (payload.byteLength < 9) {
        this.metrics.droppedMalformed++;
        return;
      }
      if (!this.allowPing(remote.address, now)) return;

      const pongPayload = new Uint8Array(9);
      pongPayload[0] = CTRL_PONG;
      pongPayload.set(payload.subarray(1, 9), 1);

      const frame = buildRelayPacket(
        {
          magic: RELAY_MAGIC,
          roomId: hdr.roomId,
          hostEpoch: hdr.hostEpoch,
          srcPeer: DST_PEER_CONTROL,
          dstPeer: hdr.srcPeer,
          flags: FLAG_CONTROL,
          reserved: 0,
        },
        pongPayload,
      );
      this.sendRaw(frame, remote);
      this.metrics.pingsAnswered++;
      return;
    }

    // Authenticated NAT pinhole register / keepalive:
    // CTRL_REGISTER (0x01) or CTRL_KEEPALIVE (0x02) carrying 16-byte raw session token
    if (opcode === CTRL_REGISTER || opcode === CTRL_KEEPALIVE) {
      if (payload.byteLength < 17) {
        this.metrics.droppedMalformed++;
        return;
      }
      const token = payload.subarray(1, 17);
      const room = this.store.bindUdpPeer(hdr.roomId, hdr.srcPeer, token, remote, now);
      if (!room) {
        this.metrics.droppedUnbound++;
        return;
      }
      if (opcode === CTRL_REGISTER) {
        this.metrics.registersAccepted++;
      } else {
        this.metrics.keepalivesAccepted++;
      }

      // CTRL_REGISTER_ACK: [0x07, host_peer: u16 BE, host_epoch: u16 BE, host_ready: u8]
      const ackPayload = new Uint8Array(6);
      const view = new DataView(ackPayload.buffer);
      view.setUint8(0, CTRL_REGISTER_ACK);
      view.setUint16(1, room.hostPeerId & 0xffff, false);
      view.setUint16(3, room.hostEpoch & 0xffff, false);
      view.setUint8(5, room.state === "active" ? 1 : 0);

      const frame = buildRelayPacket(
        {
          magic: RELAY_MAGIC,
          roomId: room.roomId,
          hostEpoch: room.hostEpoch,
          srcPeer: DST_PEER_CONTROL,
          dstPeer: hdr.srcPeer,
          flags: FLAG_CONTROL,
          reserved: 0,
        },
        ackPayload,
      );
      this.sendRaw(frame, remote);
      return;
    }

    this.metrics.droppedMalformed++;
  }

  /**
   * Push `CTRL_HOST_MIGRATE` (3x at `migratePushRepeatMs` spacing) to target bound peers.
   * Payload: `[0x03, new_host: u16 BE, new_epoch: u16 BE, departed_host: u16 BE, host_ready: u8]`.
   */
  public pushHostMigrate(ev: HostMigrateEvent): void {
    const payload = new Uint8Array(8);
    const view = new DataView(payload.buffer);
    view.setUint8(0, CTRL_HOST_MIGRATE);
    view.setUint16(1, ev.newHostPeerId & 0xffff, false);
    view.setUint16(3, ev.newEpoch & 0xffff, false);
    view.setUint16(5, ev.departedHostPeerId & 0xffff, false);
    view.setUint8(7, ev.hostReady ? 1 : 0);

    const frame = buildRelayPacket(
      {
        magic: RELAY_MAGIC,
        roomId: ev.roomId,
        hostEpoch: ev.newEpoch,
        srcPeer: DST_PEER_CONTROL,
        dstPeer: DST_PEER_FANOUT,
        flags: FLAG_CONTROL,
        reserved: 0,
      },
      payload,
    );

    const sendOnce = () => {
      for (const target of ev.targets) {
        this.sendRaw(frame, target);
      }
    };
    sendOnce();

    const repeatMs = this.config.migratePushRepeatMs;
    if (repeatMs <= 0) return;

    for (const delay of [repeatMs, repeatMs * 2]) {
      const timer = setTimeout(() => {
        this.pendingTimers.delete(timer);
        sendOnce();
      }, delay);
      this.pendingTimers.add(timer);
    }
  }
}
