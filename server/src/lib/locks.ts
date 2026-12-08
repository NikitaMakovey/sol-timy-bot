/**
 * Per-key async mutex. Reservation and purchase application for one event
 * run serialized so two concurrent orders are never assigned the same NFT.
 * In-process only — fine for the single-instance hackathon deployment.
 */
const chains = new Map<string, Promise<unknown>>();

export function withLock<T>(key: string, fn: () => Promise<T>): Promise<T> {
  const prev = chains.get(key) ?? Promise.resolve();
  const next = prev.then(fn, fn);
  chains.set(
    key,
    next.catch(() => undefined),
  );
  return next;
}
