import type { Policy } from "./model.ts";
export function allowed(p: Policy, need: number): boolean { return (p.denyMask & need) === 0 && (p.allowMask & need) === need; }
