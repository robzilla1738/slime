export function maj(xs: readonly number[]): number | null { let c = 0, n = 0; for (const v of xs) { if (n === 0) { c = v; n = 1; } else if (v === c) n++; else n--; } return c; }
