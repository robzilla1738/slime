export function hash1(b: number): number { return Math.imul(0x811c9dc5 ^ b, 0x01000193) >>> 0; }
