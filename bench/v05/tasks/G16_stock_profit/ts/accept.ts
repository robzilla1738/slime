import assert from "node:assert/strict";
import test from "node:test";
import { maxProfit } from "./solution.ts";
test("profit", () => {
  assert.equal(maxProfit([7, 1, 5, 3, 6, 4, 0, 0], 6), 5);
  assert.equal(maxProfit([7, 6, 4, 3, 1, 0, 0, 0], 5), 0);
  assert.equal(maxProfit([5, 0, 0, 0, 0, 0, 0, 0], 1), 0);
});
