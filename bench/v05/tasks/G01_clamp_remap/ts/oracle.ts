export function clampI32(x: number, lo: number, hi: number): number {
  if (x < lo) return lo;
  if (x > hi) return hi;
  return x;
}
export function remapI32(x: number, inLo: number, inHi: number, outLo: number, outHi: number): number {
  const cx = clampI32(x, inLo, inHi);
  const den = inHi - inLo;
  if (den === 0) return outLo;
  return outLo + Math.trunc(((cx - inLo) * (outHi - outLo)) / den);
}
