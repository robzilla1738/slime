import type { Account } from "./model.ts";
export function transfer(a: Account, amt: number, _feeBps: number): Account | null { return amt < 0 || a.balance < amt ? null : { ...a, balance: a.balance - amt }; }
