import type { PeerRecord } from "./types.ts";

/**
 * Deterministic host election rule (`relay-discovery-host-migration-spike.md` §3.3, `#388`):
 * 1. Prefer peers that are actively in-world (`isPlaying === true && !loadingScenes`).
 *    Fallback to peers actively loading scenes (`loadingScenes === true`) if none are settled yet.
 *    NEVER promote a peer sitting in Main Menu (`!isPlaying && !loadingScenes`) to avoid zombie rooms.
 * 2. Sort by lowest `Math.round(rttMs / 25)` bucket (25 ms jitter tolerance).
 * 3. Tie-break by lowest `peerId` (earliest joiner, deterministic).
 */
export function selectNextHost(peers: Iterable<PeerRecord>): PeerRecord | null {
  const all = Array.from(peers);
  if (all.length === 0) return null;

  const ready = all.filter((p) => p.isPlaying && !p.loadingScenes);
  const loading = all.filter((p) => p.loadingScenes);
  const candidates = ready.length > 0 ? ready : loading;
  if (candidates.length === 0) return null;

  candidates.sort((a, b) => {
    const rttBucketA = Math.round(Math.max(0, a.rttMs) / 25);
    const rttBucketB = Math.round(Math.max(0, b.rttMs) / 25);
    if (rttBucketA !== rttBucketB) return rttBucketA - rttBucketB;
    return a.peerId - b.peerId;
  });

  return candidates[0] ?? null;
}
