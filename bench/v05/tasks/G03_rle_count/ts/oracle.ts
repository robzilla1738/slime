export interface RleStats { runs: number; maxRun: number; }
export function rleStats(xs: readonly number[], len: number): RleStats {
  if (len === 0) return { runs: 0, maxRun: 0 };
  let runs = 1, cur = 1, best = 1;
  for (let i = 1; i < len; i++) {
    if (xs[i] === xs[i - 1]) { cur++; if (cur > best) best = cur; }
    else { runs++; cur = 1; }
  }
  return { runs, maxRun: best };
}
