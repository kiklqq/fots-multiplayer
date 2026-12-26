/**
 * Runtime configuration for `fots-relay` (parsed from environment variables or overrides).
 */
export interface RelayConfig {
  /** HTTP bind address (default: "0.0.0.0"). */
  httpHost: string;
  /** HTTP discovery port (default: 7780; 0 picks an ephemeral OS port for tests). */
  httpPort: number;
  /** UDP bind address (default: "0.0.0.0"). */
  udpHost: string;
  /** Optional explicit UDP port override (when set, bypasses random range selection). */
  udpPort?: number;
  /** Inclusive min UDP port for random dynamic selection (default: 30000). */
  udpPortRangeMin: number;
  /** Inclusive max UDP port for random dynamic selection (default: 59999). */
  udpPortRangeMax: number;
  /** Public UDP host/IP advertised in HTTP responses (default: "127.0.0.1"). */
  publicUdpHost: string;
  /** Whether `publicUdpHost` was explicitly configured (disables HTTP `Host` header inference). */
  publicUdpHostExplicit: boolean;
  /** Server version string reported in `/v1/health`. */
  serverVersion: string;
  /** Minimum supported FotS multiplayer protocol version. */
  minProtocolVersion: number;
  /** Maximum supported FotS multiplayer protocol version. */
  maxProtocolVersion: number;
  /** Maximum concurrent rooms on this relay instance. */
  maxRooms: number;
  /** Maximum players allowed per room (clamped to 2..=8). */
  maxPlayersPerRoom: number;
  /** Normal peer silence timeout (ms) across both HTTP & UDP before eviction. */
  peerTimeoutMs: number;
  /** Peer silence timeout (ms) while `loading_scenes === true` (FotS ~29s asset load). */
  peerLoadingTimeoutMs: number;
  /** Current Host silence timeout (ms) before triggering automatic Host Migration. */
  hostTimeoutMs: number;
  /** Current Host silence timeout (ms) while `loading_scenes === true`. */
  hostLoadingTimeoutMs: number;
  /** Grace period (ms) for an elected Host to call `/host-ready` before cascading re-election. */
  migrationGraceMs: number;
  /** Empty room retention delay (ms) before purging. */
  emptyRoomPurgeMs: number;
  /** Interval (ms) for the background TTL sweeper. */
  sweeperIntervalMs: number;
  /** Delay (ms) between repeated UDP migration control pushes (3x). */
  migratePushRepeatMs: number;
  /** Disable HTTP/UDP rate limiting (useful in stress tests). */
  disableRateLimit: boolean;
}

export function parsePortRange(raw: string | undefined): [number, number] {
  if (!raw) return [30000, 59999];
  const m = raw.trim().match(/^(\d{1,5})\s*[-:]\s*(\d{1,5})$/);
  if (!m) return [30000, 59999];
  const lo = Math.max(1024, Math.min(65535, Number(m[1])));
  const hi = Math.max(lo, Math.min(65535, Number(m[2])));
  return [lo, hi];
}

function parseIntEnv(key: string, fallback: number): number {
  const raw = process.env[key];
  if (raw === undefined || raw.trim() === "") return fallback;
  const n = Number(raw);
  return Number.isFinite(n) ? Math.trunc(n) : fallback;
}

export function loadConfig(overrides: Partial<RelayConfig> = {}): RelayConfig {
  const [rangeMin, rangeMax] = parsePortRange(process.env.RELAY_UDP_PORT_RANGE);
  const explicitUdp = process.env.FOTS_UDP_PORT;
  const parsedUdp =
    explicitUdp !== undefined && explicitUdp.trim() !== "" ? Number(explicitUdp) : undefined;

  const envPublicHost = (
    process.env.RELAY_PUBLIC_HOST ||
    process.env.FOTS_PUBLIC_UDP_HOST ||
    ""
  ).trim();
  const overridePublicHost = overrides.publicUdpHost?.trim();

  const base: RelayConfig = {
    httpHost: process.env.FOTS_HTTP_HOST || "0.0.0.0",
    httpPort: parseIntEnv("FOTS_HTTP_PORT", 7780),
    udpHost: process.env.FOTS_UDP_HOST || "0.0.0.0",
    udpPort:
      parsedUdp !== undefined && Number.isFinite(parsedUdp) && parsedUdp >= 0 && parsedUdp <= 65535
        ? Math.trunc(parsedUdp)
        : undefined,
    udpPortRangeMin: rangeMin,
    udpPortRangeMax: rangeMax,
    publicUdpHost: overridePublicHost || envPublicHost || "127.0.0.1",
    publicUdpHostExplicit:
      overrides.publicUdpHostExplicit ?? Boolean(overridePublicHost || envPublicHost),
    serverVersion: "0.1.0",
    minProtocolVersion: parseIntEnv("FOTS_MIN_PROTOCOL_VERSION", 1),
    maxProtocolVersion: parseIntEnv("FOTS_MAX_PROTOCOL_VERSION", 99),
    maxRooms: parseIntEnv("FOTS_MAX_ROOMS", 512),
    maxPlayersPerRoom: Math.max(2, Math.min(8, parseIntEnv("FOTS_MAX_PLAYERS", 8))),
    peerTimeoutMs: parseIntEnv("FOTS_PEER_TIMEOUT_MS", 15_000),
    peerLoadingTimeoutMs: parseIntEnv("FOTS_PEER_LOADING_TIMEOUT_MS", 65_000),
    hostTimeoutMs: parseIntEnv("FOTS_HOST_TIMEOUT_MS", 5_000),
    hostLoadingTimeoutMs: parseIntEnv("FOTS_HOST_LOADING_TIMEOUT_MS", 15_000),
    migrationGraceMs: parseIntEnv("FOTS_MIGRATION_GRACE_MS", 8_000),
    emptyRoomPurgeMs: parseIntEnv("FOTS_EMPTY_ROOM_PURGE_MS", 10_000),
    sweeperIntervalMs: parseIntEnv("FOTS_SWEEPER_INTERVAL_MS", 1_000),
    migratePushRepeatMs: parseIntEnv("FOTS_MIGRATE_PUSH_REPEAT_MS", 150),
    disableRateLimit: process.env.FOTS_DISABLE_RATE_LIMIT === "1",
  };

  return { ...base, ...overrides };
}
