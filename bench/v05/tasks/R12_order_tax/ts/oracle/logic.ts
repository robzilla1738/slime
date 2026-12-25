import type { Order } from "./model.ts";
export function total(o: Order): number { const tax = o.exempt ? 0 : Math.trunc((o.subtotal * o.taxPct) / 100); const ship = o.subtotal >= 5000 ? 0 : 500; return o.subtotal + tax + ship; }
