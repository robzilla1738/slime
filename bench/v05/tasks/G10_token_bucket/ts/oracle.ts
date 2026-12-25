export interface Bucket { tokens: number; cap: number; lastTick: number; rate: number; }
export function bucketTake(b: Bucket, now: number, cost: number): [Bucket, boolean] {
  const dt = Math.max(0, now - b.lastTick);
  const avail = Math.min(b.cap, b.tokens + dt * b.rate);
  const lastTick = Math.max(b.lastTick, now);
  if (avail >= cost) return [{ ...b, tokens: avail - cost, lastTick }, true];
  return [{ ...b, tokens: avail, lastTick }, false];
}
