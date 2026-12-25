import type { Breaker } from "./model.ts";
export function onSuccess(b: Breaker, need: number): Breaker { return b.state === 2 && b.probeOk + 1 < need ? { ...b, probeOk: b.probeOk + 1 } : { state: 0, failures: 0, probeOk: 0 }; }
