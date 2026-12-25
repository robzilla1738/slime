export function nextFailures(failures: number, ok: boolean): number { return ok ? failures : failures + 1; }
