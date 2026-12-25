import assert from "node:assert/strict";
import test from "node:test";
import { zigzagEncode, zigzagDecode, varintLen } from "./solution.ts";
test("zz", () => {
  assert.equal(zigzagEncode(0), 0);
  assert.equal(zigzagEncode(-1), 1);
  assert.equal(zigzagEncode(1), 2);
  assert.equal(zigzagEncode(-2), 3);
  assert.equal(zigzagDecode(zigzagEncode(-42)), -42);
  assert.equal(varintLen(127), 1);
  assert.equal(varintLen(128), 2);
  assert.equal(varintLen(16384), 3);
});
