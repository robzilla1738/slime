export function zigzagEncode(x: number): number { return ((x << 1) ^ (x >> 31)) >>> 0; }
export function zigzagDecode(z: number): number { return (z >>> 1) ^ -(z & 1); }
export function varintLen(z: number): number {
  let v = z >>> 0, n = 1;
  while (v >= 128) { v >>>= 7; n++; }
  return n;
}
