import type { Stock } from "./model.ts";
export function reserve(s: Stock, qty: number): Stock | null { return qty >= 0 && s.onHand - s.reserved >= qty ? { ...s, reserved: s.reserved + qty } : null; }
