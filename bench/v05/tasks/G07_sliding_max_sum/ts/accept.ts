import assert from "node:assert/strict";
import test from "node:test";
import { maxSubarray } from "./solution.ts";
test("kadane", () => {
  assert.equal(maxSubarray([-2, 1, -3, 4, -1, 2, 1, -5], 8), 6);
  assert.equal(maxSubarray([-8, -3, -6, -2, -5, -4, 0, 0], 6), -2);
  assert.equal(maxSubarray([7, 0, 0, 0, 0, 0, 0, 0], 1), 7);
});
