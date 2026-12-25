import type { PlanChange } from "./model.ts";
export function due(p: PlanChange): number { return p.newCents - p.oldCents; }
