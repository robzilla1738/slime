export function refill(tokens: number, added: number, cap: number): number { return Math.min(cap, tokens + added); }
