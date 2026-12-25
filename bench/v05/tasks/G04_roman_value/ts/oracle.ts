function symVal(c: number): number {
  switch (c) {
    case 73: return 1; case 86: return 5; case 88: return 10;
    case 76: return 50; case 67: return 100; case 68: return 500; case 77: return 1000;
    default: return -1;
  }
}
export function romanToI32(buf: readonly number[], len: number): number {
  let total = 0;
  for (let i = 0; i < len; i++) {
    const cur = symVal(buf[i]);
    if (cur < 0) return -1;
    if (i + 1 < len && cur < symVal(buf[i + 1])) total -= cur; else total += cur;
  }
  return total;
}
