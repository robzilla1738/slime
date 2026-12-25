import type { Breaker } from "./model.ts";
export function onSuccess(_b: Breaker, _need: number): Breaker { return { state: 0, failures: 0, probeOk: 0 }; }
