export function debit(bal: number, amt: number): number | null { return bal > amt ? bal - amt : null; }
