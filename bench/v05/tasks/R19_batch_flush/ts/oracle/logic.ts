import type { Batch } from "./model.ts";
export function shouldFlush(b: Batch): boolean { return b.count >= b.maxCount || b.bytes >= b.maxBytes; }
