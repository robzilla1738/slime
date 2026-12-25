import type { Event } from "./model.ts";
export function exposedLen(e: Event): number { return e.sensitive ? 0 : Math.min(e.byteLen, e.maxLen); }
