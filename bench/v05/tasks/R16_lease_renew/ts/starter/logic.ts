import type { Lease } from "./model.ts";
export function renew(l: Lease, tok: number, now: number, ttl: number): Lease | null { return tok >= l.token ? { ...l, token: tok, expiresAt: now + ttl } : null; }
