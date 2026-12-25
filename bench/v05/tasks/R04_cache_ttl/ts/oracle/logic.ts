import type { Entry } from "./model.ts";
export function lookup(e: Entry, key: number, now: number): number | null { if (e.key !== key) return null; if (e.expiresAt !== 0 && now >= e.expiresAt) return null; return e.val; }
