import type { Lanes } from "./model.ts";
export function nextLane(l: Lanes): number { if (l.lowLen > 0 && l.lowWait >= l.maxWait) return 2; return l.highLen > 0 ? 1 : l.lowLen > 0 ? 2 : 0; }
