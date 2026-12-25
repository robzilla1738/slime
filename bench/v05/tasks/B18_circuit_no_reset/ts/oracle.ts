export function nextFailures(failures: number, ok: boolean): number { return ok ? 0 : failures + 1; }
