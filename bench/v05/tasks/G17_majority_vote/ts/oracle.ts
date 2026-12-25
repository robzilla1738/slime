export function majority(xs: readonly number[], len: number): number | null {
  if (len === 0) return null;
  let cand = xs[0], count = 0;
  for (let i = 0; i < len; i++) {
    if (count === 0) { cand = xs[i]; count = 1; }
    else if (xs[i] === cand) count++;
    else count--;
  }
  let hits = 0;
  for (let i = 0; i < len; i++) if (xs[i] === cand) hits++;
  return hits * 2 > len ? cand : null;
}
