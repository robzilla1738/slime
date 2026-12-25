export function fnv1a32(buf: readonly number[], len: number): number {
  let h = 0x811c9dc5 >>> 0;
  for (let i = 0; i < len; i++) {
    h ^= buf[i] & 0xff;
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h;
}
