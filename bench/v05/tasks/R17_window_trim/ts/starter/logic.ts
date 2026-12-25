import type { Samples } from "./model.ts";
export function trimmedMean(s: Samples): number { let sum = 0; for (let i = 0; i < s.len; i++) sum += s.xs[i]; return Math.trunc(sum / s.len); }
