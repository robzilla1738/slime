import assert from "node:assert/strict";
import test from "node:test";
import { equilibrium } from "./solution.ts";
test("eq", () => {
  assert.equal(equilibrium([1, 7, 3, 6, 5, 6, 0, 0], 6), 3);
  assert.equal(equilibrium([1, 2, 3, 0, 0, 0, 0, 0], 3), -1);
  assert.equal(equilibrium([2, 1, -1, 0, 0, 0, 0, 0], 3), 0);
});
