import type { Node } from "./model.ts";
export function select(a: Node, b: Node): number { const wa = a.drained ? -1 : Math.min(100, a.weight); const wb = b.drained ? -1 : Math.min(100, b.weight); return wa < 0 && wb < 0 ? -1 : wa >= wb ? a.id : b.id; }
