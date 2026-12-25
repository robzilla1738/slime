import type { Samples } from "./model.ts";
export function trimmedMean(s: Samples): number { if (s.len < 3) return -1; let mn = s.xs[0], mx = mn, sum = 0; for (let i = 0; i < s.len; i++) { const v = s.xs[i]; sum += v; mn = Math.min(mn, v); mx = Math.max(mx, v); } return Math.trunc((sum - mn - mx) / (s.len - 2)); }
