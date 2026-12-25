import type { Cluster } from "./model.ts";
export function status(c: Cluster): number { return c.healthy >= Math.trunc(c.total / 2) ? 2 : 0; }
