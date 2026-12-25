export function wrapIdx(idx: number, cap: number): number { return ((idx % cap) + cap) % cap; }
