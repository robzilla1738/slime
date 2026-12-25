import type { Backoff } from "./model.ts";
export function delay(b: Backoff, attempt: number, jitter: number): number { const sh = Math.min(20, attempt); const capped = Math.min(b.maxMs, b.baseMs * (1 << sh)); return Math.min(b.maxMs, capped + Math.max(0, Math.min(50, jitter))); }
