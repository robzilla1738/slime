import assert from "node:assert/strict";
import test from "node:test";
import { maxDepth } from "./solution.ts";
test("parens", () => {
  assert.equal(maxDepth([1, 1, -1, 1, -1, -1, 0, 0], 6), 2);
  assert.equal(maxDepth([-1, 1, 0, 0, 0, 0, 0, 0], 2), -1);
  assert.equal(maxDepth([1, 1, -1, 0, 0, 0, 0, 0], 3), -1);
  assert.equal(maxDepth([0, 0, 0, 0, 0, 0, 0, 0], 2), 0);
});
