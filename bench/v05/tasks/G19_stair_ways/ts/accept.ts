import assert from "node:assert/strict";
import test from "node:test";
import { tribonacciWays } from "./solution.ts";
test("stairs", () => {
  assert.equal(tribonacciWays(0), 1);
  assert.equal(tribonacciWays(3), 4);
  assert.equal(tribonacciWays(4), 7);
  assert.equal(tribonacciWays(10), 274);
});
