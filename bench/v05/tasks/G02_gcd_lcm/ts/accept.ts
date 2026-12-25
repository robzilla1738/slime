import assert from "node:assert/strict";
import test from "node:test";
import { gcd, lcm, isCoprime } from "./solution.ts";
test("gcd lcm", () => {
  assert.equal(gcd(48, 18), 6);
  assert.equal(gcd(-12, 8), 4);
  assert.equal(lcm(12, 18), 36);
  assert.equal(lcm(0, 9), 0);
  assert.equal(isCoprime(14, 15), true);
  assert.equal(isCoprime(14, 21), false);
});
