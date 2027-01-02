function hashBytes(seed: number, a: number, b: number, c: number): number {
  let h = seed;
  h = (h * 31 + a) >>> 0;
  h = (h * 31 + b) >>> 0;
  h = (h * 31 + c) >>> 0;
  return h;
}

function main(): void {
  console.log(hashBytes(7, 1, 2, 3), 2 ** 10, (-1) >>> 24, 0xFF & 0x0F, 0x0A | 0x05, 0x0F ^ 0x06);
}
