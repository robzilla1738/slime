import assert from "node:assert/strict";
import test from "node:test";
import { manhattan, bboxPerimeter } from "./solution.ts";
test("bbox", () => {
  const pts = [{ x: -1, y: 2 }, { x: 4, y: -3 }, { x: 2, y: 5 }, { x: 0, y: 0 }];
  assert.equal(manhattan(pts[0], pts[1]), 10);
  assert.equal(bboxPerimeter(pts, 4), 26);
  assert.equal(bboxPerimeter(pts, 0), 0);
});
