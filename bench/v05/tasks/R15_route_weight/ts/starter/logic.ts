import type { Node } from "./model.ts";
export function select(a: Node, b: Node): number { return a.weight >= b.weight ? a.id : b.id; }
