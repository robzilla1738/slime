import type { Cluster } from "./model.ts";
export function status(c: Cluster): number { return c.healthy * 2 > c.total ? 2 : c.healthy > 0 ? 1 : 0; }
