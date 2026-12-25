export function maxDepth(toks: readonly number[], len: number): number {
  let d = 0, best = 0;
  for (let i = 0; i < len; i++) {
    if (toks[i] === 1) { d++; best = Math.max(best, d); }
    else if (toks[i] === -1) { d--; if (d < 0) return -1; }
  }
  return d === 0 ? best : -1;
}
