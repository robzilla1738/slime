import type { Account } from "./model.ts";
export function transfer(a: Account, amt: number, feeBps: number): Account | null { const total = amt + Math.trunc((amt * feeBps) / 10000); return amt < 0 || a.balance - total < a.minBalance ? null : { ...a, balance: a.balance - total }; }
