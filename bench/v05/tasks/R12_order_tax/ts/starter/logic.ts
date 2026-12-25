import type { Order } from "./model.ts";
export function total(o: Order): number { return o.subtotal + Math.trunc((o.subtotal * o.taxPct) / 100) + 500; }
