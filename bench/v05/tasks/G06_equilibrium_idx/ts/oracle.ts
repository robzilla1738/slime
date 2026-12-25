export function equilibrium(xs: readonly number[], len: number): number {
  let total = 0;
  for (let i = 0; i < len; i++) total += xs[i];
  let left = 0;
  for (let i = 0; i < len; i++) {
    if (left === total - left - xs[i]) return i;
    left += xs[i];
  }
  return -1;
}
