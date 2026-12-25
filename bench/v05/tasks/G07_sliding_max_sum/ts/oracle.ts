export function maxSubarray(xs: readonly number[], len: number): number {
  let cur = xs[0], best = xs[0];
  for (let i = 1; i < len; i++) {
    cur = Math.max(cur + xs[i], xs[i]);
    best = Math.max(best, cur);
  }
  return best;
}
