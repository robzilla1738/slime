import type { Budget } from "./model.ts";
export function level(b: Budget): number { return b.spent >= b.limit ? 2 : 0; }
