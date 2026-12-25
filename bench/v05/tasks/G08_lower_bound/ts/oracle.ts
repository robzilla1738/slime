export function lowerBound(xs: readonly number[], len: number, target: number): number {
  let lo = 0, hi = len;
  while (lo < hi) {
    const mid = lo + Math.trunc((hi - lo) / 2);
    if (xs[mid] < target) lo = mid + 1; else hi = mid;
  }
  return lo;
}
