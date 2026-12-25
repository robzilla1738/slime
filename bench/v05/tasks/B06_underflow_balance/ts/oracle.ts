export function debit(bal: number, amt: number): number | null { return amt >= 0 && bal >= amt ? bal - amt : null; }
