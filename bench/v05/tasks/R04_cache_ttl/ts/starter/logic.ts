import type { Entry } from "./model.ts";
export function lookup(e: Entry, key: number, _now: number): number | null { return e.key === key ? e.val : null; }
