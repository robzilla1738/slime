import type { CartLine } from "./model.ts";
export function lineTotal(l: CartLine): number { return l.unitCents * l.qty; }
