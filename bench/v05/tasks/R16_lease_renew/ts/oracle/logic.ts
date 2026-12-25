import type { Lease } from "./model.ts";
export function renew(l: Lease, tok: number, now: number, ttl: number): Lease | null { return tok > l.token && now <= l.expiresAt + l.grace ? { ...l, token: tok, expiresAt: now + ttl } : null; }
