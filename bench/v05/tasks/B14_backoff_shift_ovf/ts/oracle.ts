export function shiftMul(attempt: number): number { return (1 << Math.min(30, attempt)) >>> 0; }
