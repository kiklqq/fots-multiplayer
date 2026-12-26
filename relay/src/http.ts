import type { RelayConfig } from "./config.ts";
import { buildOpenApiSpec } from "./openapi.ts";
import { RoomError, type RoomStore } from "./rooms.ts";
import type {
  CreateRoomRequest,
  HealthResponse,
  HeartbeatRequest,
  HostReadyRequest,
  JoinRoomRequest,
  LeaveRoomRequest,
  RoomListResponse,
} from "./types.ts";

interface RateBucket {
  count: number;
  windowStart: number;
}

class IpRateLimiter {
  private readonly buckets = new Map<string, RateBucket>();

  public allow(key: string, maxPerMinute: number, now = Date.now()): boolean {
    const existing = this.buckets.get(key);
    if (!existing || now - existing.windowStart >= 60_000) {
      this.buckets.set(key, { count: 1, windowStart: now });
      return true;
    }
    if (existing.count >= maxPerMinute) return false;
    existing.count++;
    return true;
  }

  public prune(now = Date.now()): void {
    for (const [k, b] of this.buckets) {
      if (now - b.windowStart >= 60_000) this.buckets.delete(k);
    }
  }
}

const CORS_HEADERS: Record<string, string> = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type",
};

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      ...CORS_HEADERS,
    },
  });
}

async function parseJsonBody<T>(req: Request): Promise<T> {
  const raw = await req.text();
  if (raw.length > 32 * 1024) {
    throw new RoomError(413, "PAYLOAD_TOO_LARGE", "Request body exceeds 32 KiB limit");
  }
  try {
    const parsed = JSON.parse(raw);
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
      throw new RoomError(400, "INVALID_JSON", "Expected JSON object body");
    }
    return parsed as T;
  } catch (err) {
    if (err instanceof RoomError) throw err;
    throw new RoomError(400, "INVALID_JSON", "Malformed JSON request body");
  }
}

function parseBoolParam(val: string | null): boolean {
  return val === "1" || val === "true";
}

function isLoopbackOrUnspecifiedHost(host: string): boolean {
  const clean = host.trim().replace(/^\[|\]$/g, "").toLowerCase();
  if (!clean || clean === "localhost" || clean === "0.0.0.0" || clean === "::1" || clean === "::") {
    return true;
  }
  return /^127(?:\.\d{1,3}){3}$/.test(clean);
}

/**
 * Extract the bare host from an HTTP `Host` / `X-Forwarded-Host` header (stripping `:port`) and
 * infer the advertised UDP host when `RELAY_PUBLIC_HOST` was not explicitly configured (`#378`).
 */
export function inferAdvertisedUdpHost(
  config: Pick<RelayConfig, "publicUdpHost" | "publicUdpHostExplicit">,
  hostHeader: string | null,
  fallbackHost: string,
): string {
  if (config.publicUdpHostExplicit) {
    return fallbackHost;
  }
  const raw = (hostHeader ?? "").split(",")[0]?.trim() ?? "";
  if (!raw || /[\s/@\\]/.test(raw)) {
    return fallbackHost;
  }
  let host = raw;
  if (raw.startsWith("[")) {
    const closeIdx = raw.indexOf("]");
    if (closeIdx <= 1) return fallbackHost;
    host = raw.slice(1, closeIdx);
  } else {
    const colonIdx = raw.lastIndexOf(":");
    if (colonIdx > 0 && raw.indexOf(":") === colonIdx && /^\d+$/.test(raw.slice(colonIdx + 1))) {
      host = raw.slice(0, colonIdx);
    }
  }
  if (!host || isLoopbackOrUnspecifiedHost(host)) {
    return fallbackHost;
  }
  return host;
}

export class HttpDiscoveryServer {
  private server: ReturnType<typeof Bun.serve> | null = null;
  private readonly limiter = new IpRateLimiter();
  private readonly startedAt = Date.now();
  private readonly openApiJson: string;

  constructor(
    private readonly config: RelayConfig,
    private readonly store: RoomStore,
  ) {
    this.openApiJson = JSON.stringify(buildOpenApiSpec(config.serverVersion));
  }

  public get port(): number {
    return this.server?.port ?? 0;
  }

  public get baseUrl(): string {
    const host = this.config.httpHost === "0.0.0.0" ? "127.0.0.1" : this.config.httpHost;
    return `http://${host}:${this.port}`;
  }

  public start(): number {
    this.server = Bun.serve({
      hostname: this.config.httpHost,
      port: this.config.httpPort,
      fetch: (req, srv) => this.handleRequest(req, srv),
    });
    return this.server.port ?? this.config.httpPort;
  }

  public stop(): void {
    this.server?.stop(true);
    this.server = null;
  }

  public pruneRateLimits(now = Date.now()): void {
    this.limiter.prune(now);
  }

  private clientIp(req: Request, srv: ReturnType<typeof Bun.serve>): string {
    const forwarded = req.headers.get("x-forwarded-for");
    if (forwarded) {
      const first = forwarded.split(",")[0]?.trim();
      if (first) return first;
    }
    return srv.requestIP(req)?.address ?? "unknown";
  }

  private checkLimit(ip: string, bucket: string, limitPerMin: number): Response | null {
    if (this.config.disableRateLimit) return null;
    if (!this.limiter.allow(`${ip}:${bucket}`, limitPerMin)) {
      return jsonResponse({ error: "Rate limit exceeded", code: "RATE_LIMITED" }, 429);
    }
    return null;
  }

  private async handleRequest(
    req: Request,
    srv: ReturnType<typeof Bun.serve>,
  ): Promise<Response> {
    if (req.method === "OPTIONS") {
      return new Response(null, { status: 204, headers: CORS_HEADERS });
    }

    const url = new URL(req.url);
    const path = url.pathname.replace(/\/+$/, "") || "/";
    const ip = this.clientIp(req, srv);
    const requestHostHeader = req.headers.get("x-forwarded-host") ?? req.headers.get("host");
    const advertisedHost = inferAdvertisedUdpHost(
      this.config,
      requestHostHeader,
      this.store.getAdvertisedUdpEndpoint().host,
    );

    try {
      // GET /v1/health
      if (req.method === "GET" && path === "/v1/health") {
        const limited = this.checkLimit(ip, "health", 120);
        if (limited) return limited;

        const udp = this.store.getAdvertisedUdpEndpoint();
        const roomsCount = this.store.activeRoomCount;
        const body: HealthResponse = {
          ok: true,
          status: "ok",
          server_version: this.config.serverVersion,
          min_protocol_version: this.config.minProtocolVersion,
          max_protocol_version: this.config.maxProtocolVersion,
          relay_udp_host: advertisedHost,
          relay_udp_port: udp.port,
          uptime_s: Math.floor((Date.now() - this.startedAt) / 1000),
          rooms_count: roomsCount,
          active_rooms: roomsCount,
        };
        return jsonResponse(body, 200);
      }

      // GET /v1/openapi.json
      if (req.method === "GET" && path === "/v1/openapi.json") {
        const limited = this.checkLimit(ip, "openapi", 60);
        if (limited) return limited;
        return new Response(this.openApiJson, {
          status: 200,
          headers: {
            "Content-Type": "application/json; charset=utf-8",
            ...CORS_HEADERS,
          },
        });
      }

      // GET /v1/rooms
      if (req.method === "GET" && path === "/v1/rooms") {
        const limited = this.checkLimit(ip, "list", 60);
        if (limited) return limited;

        const protoRaw = url.searchParams.get("protocol");
        const protocol =
          protoRaw !== null && /^\d+$/.test(protoRaw) ? Number(protoRaw) : undefined;
        const query = url.searchParams.get("q") ?? undefined;
        const hideFull = parseBoolParam(url.searchParams.get("hide_full"));
        const hideLocked = parseBoolParam(url.searchParams.get("hide_locked"));

        const body: RoomListResponse = {
          rooms: this.store
            .listRooms({ protocol, query, hideFull, hideLocked })
            .map((room) => ({ ...room, relay_udp_host: advertisedHost })),
          server_time_ms: Date.now(),
        };
        return jsonResponse(body, 200);
      }

      // POST /v1/rooms
      if (req.method === "POST" && path === "/v1/rooms") {
        const limited = this.checkLimit(ip, "create", 10);
        if (limited) return limited;

        const body = await parseJsonBody<CreateRoomRequest>(req);
        const creds = this.store.createRoom(body);
        return jsonResponse({ ...creds, relay_udp_host: advertisedHost }, 201);
      }

      // POST /v1/rooms/:roomId/(join|heartbeat|host-ready|leave)
      const roomMatch = path.match(/^\/v1\/rooms\/([^/]+)\/(join|heartbeat|host-ready|leave)$/);
      if (req.method === "POST" && roomMatch) {
        const roomIdOrCode = decodeURIComponent(roomMatch[1]!);
        const action = roomMatch[2]!;

        if (action === "join") {
          const limited = this.checkLimit(ip, "join", 20);
          if (limited) return limited;
          const body = await parseJsonBody<JoinRoomRequest>(req);
          const creds = this.store.joinRoom(roomIdOrCode, body);
          return jsonResponse({ ...creds, relay_udp_host: advertisedHost }, 200);
        }

        if (action === "heartbeat") {
          const limited = this.checkLimit(ip, "heartbeat", 120);
          if (limited) return limited;
          const body = await parseJsonBody<HeartbeatRequest>(req);
          const resp = this.store.heartbeat(roomIdOrCode, body);
          return jsonResponse(resp, 200);
        }

        if (action === "host-ready") {
          const limited = this.checkLimit(ip, "host-ready", 30);
          if (limited) return limited;
          const body = await parseJsonBody<HostReadyRequest>(req);
          const resp = this.store.hostReady(roomIdOrCode, body);
          return jsonResponse(resp, 200);
        }

        if (action === "leave") {
          const limited = this.checkLimit(ip, "leave", 60);
          if (limited) return limited;
          const body = await parseJsonBody<LeaveRoomRequest>(req);
          this.store.leaveRoom(roomIdOrCode, body);
          return jsonResponse({ ok: true }, 200);
        }
      }

      return jsonResponse({ error: "Not found", code: "NOT_FOUND" }, 404);
    } catch (err) {
      if (err instanceof RoomError) {
        return jsonResponse({ error: err.message, code: err.code }, err.status);
      }
      return jsonResponse({ error: "Internal server error", code: "INTERNAL_ERROR" }, 500);
    }
  }
}
