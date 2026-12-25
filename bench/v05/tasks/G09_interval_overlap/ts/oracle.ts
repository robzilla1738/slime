export interface SpanStats { overlap: number; mergedLen: number; }
export function compareSpans(a0: number, a1: number, b0: number, b1: number): SpanStats {
  const ov = Math.max(0, Math.min(a1, b1) - Math.max(a0, b0));
  const mergedLen = ov > 0 ? Math.max(a1, b1) - Math.min(a0, b0) : (a1 - a0) + (b1 - b0);
  return { overlap: ov, mergedLen };
}
