import type { Job } from "./model.ts";
export function pickFirst(a: Job, b: Job): number { const sa = a.prio + Math.trunc(a.age / 10), sb = b.prio + Math.trunc(b.age / 10); if (sa !== sb) return sa > sb ? a.id : b.id; return Math.min(a.id, b.id); }
