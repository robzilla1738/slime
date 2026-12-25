import type { Budget } from "./model.ts";
export function level(b: Budget): number { return b.spent >= b.limit ? 2 : b.spent * 10 >= b.limit * 8 ? 1 : 0; }
