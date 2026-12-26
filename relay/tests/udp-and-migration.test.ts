import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { FotsRelayServer } from "../src/index.ts";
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
  RELAY_HEADER_BYTES,
  RELAY_MAGIC,
  type HeartbeatResponse,
  type RoomListResponse,
  type RoomSessionCredentials,
} from "../src/types.ts";
import { buildRelayPacket, decodeRelayHeader } from "../src/udp.ts";

interface TestUdpPeer {
  socket: Awaited<ReturnType<typeof Bun.udpSocket>>;
  queue: Uint8Array[];
  waiters: Array<(pkt: Uint8Array) => void>;
  send(data: Uint8Array, port: number): void;
  recv(timeoutMs?: number): Promise<Uint8Array>;
  close(): void;
}

async function createUdpPeer(): Promise<TestUdpPeer> {
  const queue: Uint8Array[] = [];
  const waiters: Array<(pkt: Uint8Array) => void> = [];
  const socket = await Bun.udpSocket({
    hostname: "127.0.0.1",
    port: 0,
    socket: {
      data(_s, buf) {
        const copy = new Uint8Array(buf);
        const w = waiters.shift();
        if (w) w(copy);
        else queue.push(copy);
      },
    },
  });
  return {
    socket,
    queue,
    waiters,
    send(data: Uint8Array, port: number) {
      socket.send(data, port, "127.0.0.1");
    },
    recv(timeoutMs = 1500): Promise<Uint8Array> {
      const immediate = queue.shift();
      if (immediate) return Promise.resolve(immediate);
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          const idx = waiters.indexOf(onPacket);
          if (idx >= 0) waiters.splice(idx, 1);
          reject(new Error(`UDP recv timed out after ${timeoutMs}ms`));
        }, timeoutMs);
        const onPacket = (pkt: Uint8Array) => {
          clearTimeout(timer);
          resolve(pkt);
        };
        waiters.push(onPacket);
      });
    },
    close() {
      socket.close();
    },
  };
}

function hexToBytes(hex: string): Uint8Array {
  return new Uint8Array(Buffer.from(hex, "hex"));
}

function makeControlPayload(opcode: number, tokenHex: string): Uint8Array {
  const out = new Uint8Array(17);
  out[0] = opcode;
  out.set(hexToBytes(tokenHex), 1);
  return out;
}

describe("fots-relay UDP Data Plane & Host Migration", () => {
  let relay: FotsRelayServer;
  let baseUrl: string;
  let udpPort: number;
  const openPeers: TestUdpPeer[] = [];

  async function spawnPeer(): Promise<TestUdpPeer> {
    const p = await createUdpPeer();
    openPeers.push(p);
    return p;
  }

  beforeEach(async () => {
    relay = new FotsRelayServer({
      httpHost: "127.0.0.1",
      httpPort: 0,
      udpHost: "127.0.0.1",
      publicUdpHost: "127.0.0.1",
      sweeperIntervalMs: 60_000,
      migratePushRepeatMs: 0,
      disableRateLimit: true,
    });
    const started = await relay.start();
    baseUrl = started.httpUrl;
    udpPort = started.udpPort;
  });

  afterEach(() => {
    for (const p of openPeers.splice(0)) {
      p.close();
    }
    relay.stop();
  });

  test("Unauthenticated CTRL_PING -> CTRL_PONG echoes 8-byte nonce", async () => {
    const probe = await spawnPeer();
    const pingPayload = new Uint8Array(9);
    pingPayload[0] = CTRL_PING;
    new DataView(pingPayload.buffer).setBigUint64(1, 0x0123456789abcdefn, false);

    const req = buildRelayPacket(
      {
        magic: RELAY_MAGIC,
        roomId: 0,
        hostEpoch: 0,
        srcPeer: 0,
        dstPeer: DST_PEER_CONTROL,
        flags: FLAG_CONTROL,
        reserved: 0,
      },
      pingPayload,
    );
    probe.send(req, udpPort);

    const resp = await probe.recv();
    const hdr = decodeRelayHeader(resp);
    expect(hdr).not.toBeNull();
    expect(hdr!.flags).toBe(FLAG_CONTROL);
    const body = resp.subarray(RELAY_HEADER_BYTES);
    expect(body[0]).toBe(CTRL_PONG);
    expect(new DataView(body.buffer, body.byteOffset, body.byteLength).getBigUint64(1, false)).toBe(
      0x0123456789abcdefn,
    );
    expect(relay.udp.metrics.pingsAnswered).toBe(1);
  });

  test("CTRL_REGISTER, CTRL_KEEPALIVE, unicast opaque relay, 0xFFFF fanout, and epoch fence", async () => {
    // Create room with Host #1 + join Peer #2 + Peer #3
    const h1 = (await (
      await fetch(`${baseUrl}/v1/rooms`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          name: "Relay Data Test",
          max_players: 4,
          protocol_version: 5,
          host: { name: "Host1", preset: "Sandy", player_uid: "uid-h1-data" },
        }),
      })
    ).json()) as RoomSessionCredentials;

    const c2 = (await (
      await fetch(`${baseUrl}/v1/rooms/${h1.room_id}/join`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          protocol_version: 5,
          peer: { name: "Client2", preset: "Virginia", player_uid: "uid-c2-data" },
        }),
      })
    ).json()) as RoomSessionCredentials;

    const c3 = (await (
      await fetch(`${baseUrl}/v1/rooms/${h1.room_id}/join`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          protocol_version: 5,
          peer: { name: "Client3", preset: "Kate", player_uid: "uid-c3-data" },
        }),
      })
    ).json()) as RoomSessionCredentials;

    const sock1 = await spawnPeer();
    const sock2 = await spawnPeer();
    const sock3 = await spawnPeer();

    // Register all 3 over UDP
    for (const [sock, creds] of [
      [sock1, h1],
      [sock2, c2],
      [sock3, c3],
    ] as const) {
      sock.send(
        buildRelayPacket(
          {
            magic: RELAY_MAGIC,
            roomId: h1.room_id,
            hostEpoch: 1,
            srcPeer: creds.peer_id,
            dstPeer: DST_PEER_CONTROL,
            flags: FLAG_CONTROL,
            reserved: 0,
          },
          makeControlPayload(CTRL_REGISTER, creds.relay_token),
        ),
        udpPort,
      );
      const ack = await sock.recv();
      const ackBody = ack.subarray(RELAY_HEADER_BYTES);
      expect(ackBody[0]).toBe(CTRL_REGISTER_ACK);
      const av = new DataView(ackBody.buffer, ackBody.byteOffset, ackBody.byteLength);
      expect(av.getUint16(1, false)).toBe(1); // host_peer
      expect(av.getUint16(3, false)).toBe(1); // host_epoch
      expect(av.getUint8(5)).toBe(1); // host_ready
    }

    // Keepalive works and returns CTRL_REGISTER_ACK
    sock2.send(
      buildRelayPacket(
        {
          magic: RELAY_MAGIC,
          roomId: h1.room_id,
          hostEpoch: 1,
          srcPeer: 2,
          dstPeer: DST_PEER_CONTROL,
          flags: FLAG_CONTROL,
          reserved: 0,
        },
        makeControlPayload(CTRL_KEEPALIVE, c2.relay_token),
      ),
      udpPort,
    );
    const keepAck = await sock2.recv();
    expect(keepAck[RELAY_HEADER_BYTES]).toBe(CTRL_REGISTER_ACK);
    expect(relay.udp.metrics.keepalivesAccepted).toBe(1);

    // Unicast opaque bytes: Client #2 -> Host #1
    const opaquePayload = new Uint8Array([0xde, 0xad, 0xbe, 0xef, 0x42, 0x99]);
    sock2.send(
      buildRelayPacket(
        {
          magic: RELAY_MAGIC,
          roomId: h1.room_id,
          hostEpoch: 1,
          srcPeer: 2,
          dstPeer: 1,
          flags: FLAG_DATA,
          reserved: 0,
        },
        opaquePayload,
      ),
      udpPort,
    );
    const rxHost = await sock1.recv();
    const rxHdr = decodeRelayHeader(rxHost)!;
    expect(rxHdr.srcPeer).toBe(2);
    expect(rxHdr.dstPeer).toBe(1);
    expect(Array.from(rxHost.subarray(RELAY_HEADER_BYTES))).toEqual(Array.from(opaquePayload));

    // Stale/wrong host_epoch is dropped immediately (hard split-brain fence)
    const droppedBefore = relay.udp.metrics.droppedStaleEpoch;
    sock2.send(
      buildRelayPacket(
        {
          magic: RELAY_MAGIC,
          roomId: h1.room_id,
          hostEpoch: 99,
          srcPeer: 2,
          dstPeer: 1,
          flags: FLAG_DATA,
          reserved: 0,
        },
        new Uint8Array([1, 2, 3]),
      ),
      udpPort,
    );
    await Bun.sleep(40);
    expect(relay.udp.metrics.droppedStaleEpoch).toBe(droppedBefore + 1);
    expect(sock1.queue.length).toBe(0);

    // Fanout broadcast (dst_peer = 0xFFFF): Host #1 -> both Client #2 and Client #3
    const fanoutPayload = new Uint8Array([0xaa, 0xbb, 0xcc, 0xdd]);
    sock1.send(
      buildRelayPacket(
        {
          magic: RELAY_MAGIC,
          roomId: h1.room_id,
          hostEpoch: 1,
          srcPeer: 1,
          dstPeer: DST_PEER_FANOUT,
          flags: FLAG_FANOUT,
          reserved: 0,
        },
        fanoutPayload,
      ),
      udpPort,
    );
    const [rx2, rx3] = await Promise.all([sock2.recv(), sock3.recv()]);
    expect(Array.from(rx2.subarray(RELAY_HEADER_BYTES))).toEqual(Array.from(fanoutPayload));
    expect(Array.from(rx3.subarray(RELAY_HEADER_BYTES))).toEqual(Array.from(fanoutPayload));
    expect(sock1.queue.length).toBe(0); // sender does not receive echo
  });

  test("Graceful Host leave -> deterministic election -> UDP CTRL_HOST_MIGRATE -> host-ready", async () => {
    const h1 = (await (
      await fetch(`${baseUrl}/v1/rooms`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          name: "Migration Room",
          max_players: 4,
          protocol_version: 5,
          host: { name: "Host1", preset: "Sandy", player_uid: "uid-mig-1" },
        }),
      })
    ).json()) as RoomSessionCredentials;

    const c2 = (await (
      await fetch(`${baseUrl}/v1/rooms/${h1.room_id}/join`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          protocol_version: 5,
          peer: { name: "Client2", preset: "Virginia", player_uid: "uid-mig-2" },
        }),
      })
    ).json()) as RoomSessionCredentials;

    const c3 = (await (
      await fetch(`${baseUrl}/v1/rooms/${h1.room_id}/join`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          protocol_version: 5,
          peer: { name: "Client3", preset: "Kate", player_uid: "uid-mig-3" },
        }),
      })
    ).json()) as RoomSessionCredentials;

    // Mark Client2 & Client3 as in-world (not loading) via heartbeat
    for (const [creds, rtt] of [
      [c2, 30],
      [c3, 90],
    ] as const) {
      await fetch(`${baseUrl}/v1/rooms/${h1.room_id}/heartbeat`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          peer_id: creds.peer_id,
          relay_token: creds.relay_token,
          host_epoch: 1,
          loading_scenes: false,
          is_playing: true,
          rtt_ms: rtt,
        }),
      });
    }

    const sock2 = await spawnPeer();
    const sock3 = await spawnPeer();
    for (const [sock, creds] of [
      [sock2, c2],
      [sock3, c3],
    ] as const) {
      sock.send(
        buildRelayPacket(
          {
            magic: RELAY_MAGIC,
            roomId: h1.room_id,
            hostEpoch: 1,
            srcPeer: creds.peer_id,
            dstPeer: DST_PEER_CONTROL,
            flags: FLAG_CONTROL,
            reserved: 0,
          },
          makeControlPayload(CTRL_REGISTER, creds.relay_token),
        ),
        udpPort,
      );
      await sock.recv(); // consume CTRL_REGISTER_ACK
    }

    // Host #1 leaves gracefully -> Client #2 must be elected immediately (epoch 2)
    const leaveRes = await fetch(`${baseUrl}/v1/rooms/${h1.room_id}/leave`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ peer_id: 1, relay_token: h1.relay_token }),
    });
    expect(leaveRes.status).toBe(200);

    // Both surviving peers receive CTRL_HOST_MIGRATE with host_ready=0
    const [mig2, mig3] = await Promise.all([sock2.recv(), sock3.recv()]);
    for (const pkt of [mig2, mig3]) {
      const hdr = decodeRelayHeader(pkt)!;
      expect(hdr.hostEpoch).toBe(2);
      const body = pkt.subarray(RELAY_HEADER_BYTES);
      const dv = new DataView(body.buffer, body.byteOffset, body.byteLength);
      expect(dv.getUint8(0)).toBe(CTRL_HOST_MIGRATE);
      expect(dv.getUint16(1, false)).toBe(2); // new_host_peer_id
      expect(dv.getUint16(3, false)).toBe(2); // new_epoch
      expect(dv.getUint16(5, false)).toBe(1); // departed_host_peer_id
      expect(dv.getUint8(7)).toBe(0); // host_ready = 0
    }

    // Room list NEVER exposes "migrating" status!
    const roomsDuringMig = (await (
      await fetch(`${baseUrl}/v1/rooms`)
    ).json()) as RoomListResponse;
    expect(["open", "full", "loading"]).toContain(roomsDuringMig.rooms[0]!.status);

    // Elected Host #2 calls /host-ready -> Client #3 gets CTRL_HOST_MIGRATE with host_ready=1
    const readyRes = await fetch(`${baseUrl}/v1/rooms/${h1.room_id}/host-ready`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ peer_id: 2, relay_token: c2.relay_token, host_epoch: 2 }),
    });
    expect(readyRes.status).toBe(200);
    const readyBody = (await readyRes.json()) as HeartbeatResponse;
    expect(readyBody.ok).toBe(true);
    expect(readyBody.host_ready).toBe(true);
    expect(readyBody.host_peer_id).toBe(2);
    expect(readyBody.host_epoch).toBe(2);

    const readyPkt = await sock3.recv();
    const rBody = readyPkt.subarray(RELAY_HEADER_BYTES);
    const rdv = new DataView(rBody.buffer, rBody.byteOffset, rBody.byteLength);
    expect(rdv.getUint8(0)).toBe(CTRL_HOST_MIGRATE);
    expect(rdv.getUint16(1, false)).toBe(2);
    expect(rdv.getUint16(3, false)).toBe(2);
    expect(rdv.getUint8(7)).toBe(1); // host_ready = 1!
  });

  test("Host timeout election, loading_scenes 65s grace, and cascading double-disconnect re-election", () => {
    const t0 = 1_000_000;
    const h1 = relay.store.createRoom(
      {
        name: "Timeout & Double Disconnect",
        max_players: 4,
        protocol_version: 5,
        host: { name: "Host1", preset: "Sandy", player_uid: "uid-t1" },
      },
      t0,
    );
    const c2 = relay.store.joinRoom(
      String(h1.room_id),
      {
        protocol_version: 5,
        peer: { name: "Client2", preset: "Virginia", player_uid: "uid-t2" },
      },
      t0,
    );
    const c3 = relay.store.joinRoom(
      String(h1.room_id),
      {
        protocol_version: 5,
        peer: { name: "Client3", preset: "Kate", player_uid: "uid-t3" },
      },
      t0,
    );

    // Client2 is in-world; Client3 is loading scenes (65s grace!)
    relay.store.heartbeat(
      String(h1.room_id),
      {
        peer_id: 2,
        relay_token: c2.relay_token,
        host_epoch: 1,
        loading_scenes: false,
        is_playing: true,
        rtt_ms: 20,
      },
      t0 + 4_000,
    );
    relay.store.heartbeat(
      String(h1.room_id),
      {
        peer_id: 3,
        relay_token: c3.relay_token,
        host_epoch: 1,
        loading_scenes: true,
        is_playing: false,
        rtt_ms: 20,
      },
      t0 + 4_000,
    );

    // At t0 + 5_500, Host #1 has been silent for 5.5s (> 5s hostTimeoutMs) -> Client #2 elected (epoch 2)
    relay.store.sweep(t0 + 5_500);
    const room = relay.store.getRoomById(h1.room_id)!;
    expect(room.hostPeerId).toBe(2);
    expect(room.hostEpoch).toBe(2);
    expect(room.state).toBe("migrating");
    expect(room.peers.has(1)).toBe(false);
    expect(room.peers.has(3)).toBe(true); // Client #3 still preserved

    // Simulate double-disconnect: Client #2 ALSO crashes and never calls /host-ready!
    // After 8s migrationGraceMs (t0 + 13_600), sweeper evicts Client #2 and elects Client #3 (epoch 3)!
    relay.store.sweep(t0 + 13_600);
    expect(room.hostPeerId).toBe(3);
    expect(room.hostEpoch).toBe(3);
    expect(room.peers.has(2)).toBe(false);
    expect(room.peers.has(3)).toBe(true);

    // Verify loading_scenes 65s grace: Client #3 calls /host-ready and stays alive even if silent for 20s while loading
    relay.store.hostReady(
      String(h1.room_id),
      { peer_id: 3, relay_token: c3.relay_token, host_epoch: 3 },
      t0 + 14_000,
    );
    expect(room.state).toBe("active");

    // Re-add a loading peer #4 and verify it survives 30s silence (>15s normal, <65s loading grace)
    const c4 = relay.store.joinRoom(
      String(h1.room_id),
      {
        protocol_version: 5,
        peer: { name: "LoadingPeer4", preset: "Mina", player_uid: "uid-t4" },
      },
      t0 + 14_000,
    );
    // Keep Host #3 alive at t0 + 42_000 while Peer #4 stays silent (loadingScenes = true by default on join)
    relay.store.heartbeat(
      String(h1.room_id),
      { peer_id: 3, relay_token: c3.relay_token, host_epoch: 3, loading_scenes: false },
      t0 + 42_000,
    );
    relay.store.sweep(t0 + 44_000); // 30s silence for Peer #4 (< 65s)
    expect(room.peers.has(c4.peer_id)).toBe(true);

    // After 66s silence (> 65s loading grace), Peer #4 is evicted
    relay.store.heartbeat(
      String(h1.room_id),
      { peer_id: 3, relay_token: c3.relay_token, host_epoch: 3, loading_scenes: false },
      t0 + 80_000,
    );
    relay.store.sweep(t0 + 81_000);
    expect(room.peers.has(c4.peer_id)).toBe(false);
  });

  test("Closes room instead of promoting a Main-Menu peer when Host leaves (#388)", () => {
    const t0 = 2_000_000;
    const h1 = relay.store.createRoom(
      {
        name: "No Zombie Room",
        max_players: 4,
        protocol_version: 6,
        scene_handle: 2,
        host: { name: "Host1", preset: "Sandy", player_uid: "uid-z-1" },
      },
      t0,
    );
    const c2 = relay.store.joinRoom(
      String(h1.room_id),
      {
        protocol_version: 6,
        peer: { name: "MainMenuGuest", preset: "Virginia", player_uid: "uid-z-2" },
      },
      t0,
    );

    // Guest explicitly reports Main Menu (is_playing = false, loading_scenes = false)
    relay.store.heartbeat(
      String(h1.room_id),
      {
        peer_id: c2.peer_id,
        relay_token: c2.relay_token,
        host_epoch: 1,
        loading_scenes: false,
        is_playing: false,
        scene_handle: 0,
      },
      t0 + 1_000,
    );

    // Host leaves -> room MUST be deleted rather than advertising a zombie Main-Menu Host
    relay.store.leaveRoom(
      String(h1.room_id),
      { peer_id: 1, relay_token: h1.relay_token },
      t0 + 2_000,
    );
    expect(relay.store.getRoomById(h1.room_id)).toBeUndefined();
    expect(relay.store.listRooms({})).toEqual([]);
  });
});
