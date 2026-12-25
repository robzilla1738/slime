export interface Pt { x: number; y: number; }
export function manhattan(a: Pt, b: Pt): number { return Math.abs(a.x - b.x) + Math.abs(a.y - b.y); }
export function bboxPerimeter(pts: readonly Pt[], len: number): number {
  if (len === 0) return 0;
  let minX = pts[0].x, maxX = minX, minY = pts[0].y, maxY = minY;
  for (let i = 1; i < len; i++) {
    minX = Math.min(minX, pts[i].x); maxX = Math.max(maxX, pts[i].x);
    minY = Math.min(minY, pts[i].y); maxY = Math.max(maxY, pts[i].y);
  }
  return 2 * ((maxX - minX) + (maxY - minY));
}
