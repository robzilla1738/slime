export function maxSum(xs: readonly number[]): number { let cur = 0, best = 0; for (const v of xs) { cur = Math.max(cur + v, v); best = Math.max(best, cur); } return best; }
