import type { CartLine } from "./model.ts";
export function lineTotal(l: CartLine): number { const g = l.unitCents * l.qty; return l.qty >= 10 ? g - Math.min(500, Math.trunc(g / 10)) : g; }
