import type { Quota } from "./model.ts";
export function check(q: Quota, _now: number): boolean { return q.used < q.base; }
