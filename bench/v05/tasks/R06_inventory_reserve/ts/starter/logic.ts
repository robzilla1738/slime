import type { Stock } from "./model.ts";
export function reserve(s: Stock, qty: number): Stock | null { return s.onHand >= qty ? { ...s, reserved: s.reserved + qty } : null; }
