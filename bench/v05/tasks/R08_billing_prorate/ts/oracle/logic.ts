import type { PlanChange } from "./model.ts";
export function due(p: PlanChange): number { return Math.max(0, Math.trunc(((p.newCents - p.oldCents) * p.daysLeft) / p.cycleDays) - p.credit); }
