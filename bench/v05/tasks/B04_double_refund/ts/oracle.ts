export interface Payment { cents: number; refunded: boolean; }
export function refund(p: Payment): Payment | null { return p.refunded ? null : { ...p, refunded: true }; }
