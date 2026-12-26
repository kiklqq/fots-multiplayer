import type { UdpEndpoint } from "./types.ts";

export type UdpPacketHandler = (data: Uint8Array, remote: UdpEndpoint) => void;

/**
 * Thin UDP transport abstraction so `fots-relay` runs natively on `Bun.udpSocket`
 * while staying trivially portable to Node.js `node:dgram` or mock sockets in tests.
 */
export interface UdpTransportAdapter {
  readonly port: number;
  readonly hostname: string;
  send(data: Uint8Array, port: number, address: string): void;
  close(): void;
}

export interface BindUdpOptions {
  hostname: string;
  explicitPort?: number;
  rangeMin: number;
  rangeMax: number;
  maxAttempts?: number;
  onPacket: UdpPacketHandler;
}

/**
 * Bind a `Bun.udpSocket` on either `explicitPort` (when specified) or a random
 * free port in `[rangeMin, rangeMax]` with automatic retry on `EADDRINUSE`.
 */
export async function bindBunUdpSocket(opts: BindUdpOptions): Promise<UdpTransportAdapter> {
  const makeSocket = async (port: number) => {
    const sock = await Bun.udpSocket({
      hostname: opts.hostname,
      port,
      socket: {
        data(_socket, buf, remotePort, remoteAddress) {
          const view =
            buf instanceof Uint8Array
              ? buf
              : new Uint8Array(buf as ArrayBufferLike);
          opts.onPacket(view, { address: remoteAddress, port: remotePort });
        },
        error(_socket, err) {
          // Transient ICMP port-unreachable errors on Windows/Linux must never crash the relay.
          void err;
        },
      },
    });
    return {
      port: sock.port,
      hostname: sock.hostname,
      send(data: Uint8Array, targetPort: number, targetAddress: string) {
        try {
          sock.send(data, targetPort, targetAddress);
        } catch {
          // Ignore transient send errors (e.g. unreachable NAT endpoint).
        }
      },
      close() {
        try {
          sock.close();
        } catch {
          // Already closed.
        }
      },
    };
  };

  if (opts.explicitPort !== undefined) {
    return makeSocket(opts.explicitPort);
  }

  const attempts = opts.maxAttempts ?? 40;
  const span = Math.max(1, opts.rangeMax - opts.rangeMin + 1);
  let lastError: unknown = null;

  for (let i = 0; i < attempts; i++) {
    const candidate = opts.rangeMin + Math.floor(Math.random() * span);
    try {
      return await makeSocket(candidate);
    } catch (err) {
      lastError = err;
    }
  }

  // Final fallback: ask the OS for any ephemeral free port if the entire sampled range failed.
  try {
    return await makeSocket(0);
  } catch (err) {
    throw lastError ?? err;
  }
}
