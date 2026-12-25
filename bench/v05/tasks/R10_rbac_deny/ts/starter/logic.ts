import type { Policy } from "./model.ts";
export function allowed(p: Policy, need: number): boolean { return (p.allowMask & need) === need; }
