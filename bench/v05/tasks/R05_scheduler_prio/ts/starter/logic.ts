import type { Job } from "./model.ts";
export function pickFirst(a: Job, b: Job): number { return a.prio >= b.prio ? a.id : b.id; }
