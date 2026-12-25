import type { Lanes } from "./model.ts";
export function nextLane(l: Lanes): number { return l.highLen > 0 ? 1 : l.lowLen > 0 ? 2 : 0; }
