import assert from "node:assert/strict";
import test from "node:test";
import { luhnValid } from "./solution.ts";
test("luhn", () => {
  assert.equal(luhnValid([7, 9, 9, 2, 7, 3, 9, 8], 0), false);
  assert.equal(luhnValid([4, 2, 4, 2, 4, 2, 4, 2], 8), true);
  assert.equal(luhnValid([4, 2, 4, 2, 4, 2, 4, 3], 8), false);
  assert.equal(luhnValid([1, 8, 0, 0, 0, 0, 0, 0], 2), true);
});
