export function zzDec(z: number): number { return (z >>> 1) ^ -(z & 1); }
