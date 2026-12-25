import type { Filter } from "./model.ts";
export function step(f: Filter, raw: number): number { const d = raw - f.prev; return Math.abs(d) <= f.deadband ? f.prev : f.prev + Math.max(-f.maxStep, Math.min(f.maxStep, d)); }
