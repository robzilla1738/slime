import type { Backoff } from "./model.ts";
export function delay(b: Backoff, attempt: number, _jitter: number): number { return b.baseMs * (1 << attempt); }
