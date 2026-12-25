export interface Win { start: number; size: number; used: number; limit: number; }
export function allowHit(w: Win, now: number): [Win, boolean] {
  const cur = now - w.start >= w.size ? { ...w, start: now, used: 0 } : w;
  if (cur.used < cur.limit) return [{ ...cur, used: cur.used + 1 }, true];
  return [cur, false];
}
