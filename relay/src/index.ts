import { loadConfig, type RelayConfig } from "./config.ts";
import { HttpDiscoveryServer } from "./http.ts";
import { RoomStore } from "./rooms.ts";
import { UdpRelayServer } from "./udp.ts";

/**
 * Combined Discovery (HTTP/JSON OpenAPI 3.1) + Opaque 12-Byte UDP Relay Server.
 */
export class FotsRelayServer {
  public readonly config: RelayConfig;
  public readonly store: RoomStore;
  public readonly udp: UdpRelayServer;
  public readonly http: HttpDiscoveryServer;
  private sweeperTimer: ReturnType<typeof setInterval> | null = null;

  constructor(overrides: Partial<RelayConfig> = {}) {
    this.config = loadConfig(overrides);
    this.store = new RoomStore(this.config, {
      onHostMigrate: (ev) => this.udp.pushHostMigrate(ev),
    });
    this.udp = new UdpRelayServer(this.config, this.store);
    this.http = new HttpDiscoveryServer(this.config, this.store);
  }

  public async start(): Promise<{ httpPort: number; udpPort: number; httpUrl: string }> {
    const udpPort = await this.udp.start();
    const httpPort = this.http.start();

    this.sweeperTimer = setInterval(() => {
      const now = Date.now();
      this.store.sweep(now);
      this.http.pruneRateLimits(now);
    }, this.config.sweeperIntervalMs);

    return { httpPort, udpPort, httpUrl: this.http.baseUrl };
  }

  public stop(): void {
    if (this.sweeperTimer !== null) {
      clearInterval(this.sweeperTimer);
      this.sweeperTimer = null;
    }
    this.http.stop();
    this.udp.stop();
  }
}

if (import.meta.main) {
  const relay = new FotsRelayServer();
  const { httpPort, udpPort } = await relay.start();
  const advertised = relay.store.getAdvertisedUdpEndpoint();

  console.log(
    `[fots-relay v${relay.config.serverVersion}] HTTP discovery listening on http://${relay.config.httpHost}:${httpPort}`,
  );
  console.log(
    `[fots-relay v${relay.config.serverVersion}] UDP relay listening on ${relay.config.udpHost}:${udpPort} (advertised ${advertised.host}:${advertised.port})`,
  );
  console.log(
    `[fots-relay v${relay.config.serverVersion}] OpenAPI 3.1 spec: http://127.0.0.1:${httpPort}/v1/openapi.json`,
  );

  const shutdown = (signal: string) => {
    console.log(`[fots-relay] Received ${signal}, shutting down...`);
    relay.stop();
    process.exit(0);
  };
  process.on("SIGINT", () => shutdown("SIGINT"));
  process.on("SIGTERM", () => shutdown("SIGTERM"));
}
