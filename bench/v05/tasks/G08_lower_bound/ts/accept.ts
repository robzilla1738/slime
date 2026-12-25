import assert from "node:assert/strict";
import test from "node:test";
import { lowerBound } from "./solution.ts";
test("lb", () => {
  const xs = [1, 3, 3, 5, 8, 12, 0, 0];
  assert.equal(lowerBound(xs, 6, 0), 0);
  assert.equal(lowerBound(xs, 6, 3), 1);
  assert.equal(lowerBound(xs, 6, 4), 3);
  assert.equal(lowerBound(xs, 6, 12), 5);
  assert.equal(lowerBound(xs, 6, 99), 6);
});
