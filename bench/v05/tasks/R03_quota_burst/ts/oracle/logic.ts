import type { Quota } from "./model.ts";
export function check(q: Quota, now: number): boolean { return now >= q.cooldownUntil && q.used < q.base + q.burst; }
