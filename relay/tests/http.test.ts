import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { FotsRelayServer } from "../src/index.ts";
import type {
  HealthResponse,
  HeartbeatResponse,
  RoomListResponse,
  RoomSessionCredentials,
} from "../src/types.ts";

describe("fots-relay HTTP/JSON Discovery Control Plane", () => {
  let relay: FotsRelayServer;
  let baseUrl: string;
  let udpPort: number;

  beforeEach(async () => {
    relay = new FotsRelayServer({
      httpHost: "127.0.0.1",
      httpPort: 0,
      udpHost: "127.0.0.1",
      publicUdpHost: "127.0.0.1",
      udpPortRangeMin: 40000,
      udpPortRangeMax: 59000,
      sweeperIntervalMs: 60_000, // driven explicitly in sweeper tests
      migratePushRepeatMs: 0,
      disableRateLimit: true,
    });
    const started = await relay.start();
    baseUrl = started.httpUrl;
    udpPort = started.udpPort;
  });

  afterEach(() => {
    relay.stop();
  });

  test("GET /v1/health returns dynamic UDP port and ok status", async () => {
    const res = await fetch(`${baseUrl}/v1/health`);
    expect(res.status).toBe(200);
    const body = (await res.json()) as HealthResponse;
    expect(body.ok).toBe(true);
    expect(body.status).toBe("ok");
    expect(body.relay_udp_host).toBe("127.0.0.1");
    expect(body.relay_udp_port).toBe(udpPort);
    expect(udpPort).toBeGreaterThanOrEqual(40000);
    expect(udpPort).toBeLessThanOrEqual(59000);
    expect(body.rooms_count).toBe(0);
    expect(body.active_rooms).toBe(0);
    expect(body.uptime_s).toBeGreaterThanOrEqual(0);
  });

  test("GET /v1/openapi.json returns valid OpenAPI 3.1 document", async () => {
    const res = await fetch(`${baseUrl}/v1/openapi.json`);
    expect(res.status).toBe(200);
    const spec = (await res.json()) as {
      openapi: string;
      paths: Record<string, unknown>;
      components: { schemas: Record<string, unknown> };
    };
    expect(spec.openapi).toBe("3.1.0");
    expect(spec.paths["/v1/health"]).toBeDefined();
    expect(spec.paths["/v1/rooms"]).toBeDefined();
    expect(spec.paths["/v1/rooms/{roomId}/join"]).toBeDefined();
    expect(spec.paths["/v1/rooms/{roomId}/heartbeat"]).toBeDefined();
    expect(spec.paths["/v1/rooms/{roomId}/host-ready"]).toBeDefined();
    expect(spec.paths["/v1/rooms/{roomId}/leave"]).toBeDefined();
    expect(spec.components.schemas.RoomSummary).toBeDefined();
    expect(spec.components.schemas.RoomSessionCredentials).toBeDefined();
  });

  test("Room CRUD, password verification, protocol check, capacity limit, and filters", async () => {
    // Create password-protected 2-player room
    const createRes = await fetch(`${baseUrl}/v1/rooms`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        name: "Night Shift Keyhunt",
        password: "secret-pass",
        max_players: 2,
        protocol_version: 5,
        host: { name: "Alice", preset: "Sandy", player_uid: "uid-alice-0001" },
        scene_handle: 2,
      }),
    });
    expect(createRes.status).toBe(201);
    const hostCreds = (await createRes.json()) as RoomSessionCredentials;
    expect(hostCreds.room_id).toBe(1);
    expect(hostCreds.room_code).toMatch(/^[A-Z0-9]{6}$/);
    expect(hostCreds.peer_id).toBe(1);
    expect(hostCreds.assigned_peer_id).toBe(1);
    expect(hostCreds.host_peer_id).toBe(1);
    expect(hostCreds.host_epoch).toBe(1);
    expect(hostCreds.relay_token).toMatch(/^[0-9a-f]{32}$/);
    expect(hostCreds.session_token_hex).toBe(hostCreds.relay_token);
    expect(hostCreds.netcode_key_hex).toMatch(/^[0-9a-f]{64}$/);
    expect(hostCreds.relay_udp_port).toBe(udpPort);

    // List rooms -> status "open", has_password=true, 1 player
    const list1 = (await (await fetch(`${baseUrl}/v1/rooms?protocol=5`)).json()) as RoomListResponse;
    expect(list1.rooms.length).toBe(1);
    expect(list1.rooms[0]!.status).toBe("open");
    expect(list1.rooms[0]!.has_password).toBe(true);
    expect(list1.rooms[0]!.player_count).toBe(1);
    expect(list1.rooms[0]!.players).toEqual([
      { peer_id: 1, name: "Alice", preset: "Sandy", is_host: true },
    ]);

    // hide_locked filter hides it
    const listUnlocked = (await (
      await fetch(`${baseUrl}/v1/rooms?hide_locked=true`)
    ).json()) as RoomListResponse;
    expect(listUnlocked.rooms.length).toBe(0);

    // Wrong password -> 403
    const badPass = await fetch(`${baseUrl}/v1/rooms/${hostCreds.room_id}/join`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        password: "wrong",
        protocol_version: 5,
        peer: { name: "Bob", preset: "Virginia", player_uid: "uid-bob-0002" },
      }),
    });
    expect(badPass.status).toBe(403);

    // Protocol mismatch -> 403
    const badProto = await fetch(`${baseUrl}/v1/rooms/${hostCreds.room_id}/join`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        password: "secret-pass",
        protocol_version: 4,
        peer: { name: "Bob", preset: "Virginia", player_uid: "uid-bob-0002" },
      }),
    });
    expect(badProto.status).toBe(403);

    // Valid join by room_code -> peer_id=2, room becomes "full"
    const joinRes = await fetch(`${baseUrl}/v1/rooms/${hostCreds.room_code}/join`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        password: "secret-pass",
        protocol_version: 5,
        peer: { name: "Bob", preset: "Virginia", player_uid: "uid-bob-0002" },
      }),
    });
    expect(joinRes.status).toBe(200);
    const bobCreds = (await joinRes.json()) as RoomSessionCredentials;
    expect(bobCreds.peer_id).toBe(2);
    expect(bobCreds.host_peer_id).toBe(1);
    expect(bobCreds.players.length).toBe(2);

    const listFull = (await (await fetch(`${baseUrl}/v1/rooms`)).json()) as RoomListResponse;
    expect(listFull.rooms[0]!.status).toBe("full");

    // 3rd player -> 409 ROOM_FULL
    const fullRes = await fetch(`${baseUrl}/v1/rooms/${hostCreds.room_id}/join`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        password: "secret-pass",
        protocol_version: 5,
        peer: { name: "Cara", preset: "Kate", player_uid: "uid-cara-0003" },
      }),
    });
    expect(fullRes.status).toBe(409);

    // Heartbeat updates host loading_scenes -> status becomes "loading" when not full
    const leaveBob = await fetch(`${baseUrl}/v1/rooms/${hostCreds.room_id}/leave`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ peer_id: 2, relay_token: bobCreds.relay_token }),
    });
    expect(leaveBob.status).toBe(200);

    const hbRes = await fetch(`${baseUrl}/v1/rooms/${hostCreds.room_id}/heartbeat`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        peer_id: 1,
        relay_token: hostCreds.relay_token,
        host_epoch: 1,
        loading_scenes: true,
        name: "AliceRenamed",
        preset: "Kate",
      }),
    });
    expect(hbRes.status).toBe(200);
    const hb = (await hbRes.json()) as HeartbeatResponse;
    expect(hb.ok).toBe(true);
    expect(hb.host_ready).toBe(true);
    expect(hb.players[0]!.name).toBe("AliceRenamed");
    expect(hb.players[0]!.preset).toBe("Kate");

    const listLoading = (await (await fetch(`${baseUrl}/v1/rooms`)).json()) as RoomListResponse;
    expect(listLoading.rooms[0]!.status).toBe("loading");

    // Host leaves when alone -> room deleted cleanly
    const leaveHost = await fetch(`${baseUrl}/v1/rooms/${hostCreds.room_id}/leave`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ peer_id: 1, relay_token: hostCreds.relay_token }),
    });
    expect(leaveHost.status).toBe(200);

    const listEmpty = (await (await fetch(`${baseUrl}/v1/rooms`)).json()) as RoomListResponse;
    expect(listEmpty.rooms.length).toBe(0);
  });

  test("Per-IP HTTP rate limiter enforces 429 when enabled", async () => {
    const limitedRelay = new FotsRelayServer({
      httpHost: "127.0.0.1",
      httpPort: 0,
      udpHost: "127.0.0.1",
      publicUdpHost: "127.0.0.1",
      sweeperIntervalMs: 60_000,
      disableRateLimit: false,
    });
    const { httpUrl } = await limitedRelay.start();
    try {
      let saw429 = false;
      for (let i = 0; i < 12; i++) {
        const res = await fetch(`${httpUrl}/v1/rooms`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            name: `Room ${i}`,
            max_players: 4,
            protocol_version: 5,
            host: { name: "Host", preset: "Sandy", player_uid: `uid-rate-${i}` },
          }),
        });
        if (res.status === 429) {
          saw429 = true;
          break;
        }
      }
      expect(saw429).toBe(true);
    } finally {
      limitedRelay.stop();
    }
  });

  test("Infers advertised relay_udp_host from HTTP Host header when RELAY_PUBLIC_HOST is unset", async () => {
    const autoHostRelay = new FotsRelayServer({
      httpHost: "127.0.0.1",
      httpPort: 0,
      udpHost: "127.0.0.1",
      publicUdpHostExplicit: false,
      sweeperIntervalMs: 60_000,
      disableRateLimit: true,
    });
    const { httpUrl } = await autoHostRelay.start();
    try {
      const healthRes = await fetch(`${httpUrl}/v1/health`, {
        headers: { Host: "144.31.7.86:7780" },
      });
      expect(healthRes.status).toBe(200);
      const health = (await healthRes.json()) as HealthResponse;
      expect(health.relay_udp_host).toBe("144.31.7.86");

      const createRes = await fetch(`${httpUrl}/v1/rooms`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Host: "144.31.7.86:7780",
        },
        body: JSON.stringify({
          name: "VPS Auto-Host Room",
          max_players: 4,
          protocol_version: 6,
          host: { name: "Cass", preset: "Sandy", player_uid: "uid-cass-auto-1" },
        }),
      });
      expect(createRes.status).toBe(201);
      const created = (await createRes.json()) as RoomSessionCredentials;
      expect(created.relay_udp_host).toBe("144.31.7.86");

      const listRes = await fetch(`${httpUrl}/v1/rooms`, {
        headers: { Host: "144.31.7.86:7780" },
      });
      const list = (await listRes.json()) as RoomListResponse;
      expect(list.rooms[0]!.relay_udp_host).toBe("144.31.7.86");

      const joinRes = await fetch(`${httpUrl}/v1/rooms/${created.room_id}/join`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Host: "144.31.7.86:7780",
        },
        body: JSON.stringify({
          protocol_version: 6,
          peer: { name: "Guest", preset: "Virginia", player_uid: "uid-guest-auto-2" },
        }),
      });
      expect(joinRes.status).toBe(200);
      const joined = (await joinRes.json()) as RoomSessionCredentials;
      expect(joined.relay_udp_host).toBe("144.31.7.86");

      // Explicit publicUdpHost override on the default `relay` fixture must ignore Host header
      const explicitRes = await fetch(`${baseUrl}/v1/health`, {
        headers: { Host: "144.31.7.86:7780" },
      });
      const explicitHealth = (await explicitRes.json()) as HealthResponse;
      expect(explicitHealth.relay_udp_host).toBe("127.0.0.1");
    } finally {
      autoHostRelay.stop();
    }
  });
});
