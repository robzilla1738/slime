import assert from "node:assert/strict";
import test from "node:test";
import { mat2Det, mat2Trace, mat2Mul } from "./solution.ts";
test("mat2", () => {
  const fib = { a: 1, b: 1, c: 1, d: 0 };
  const f2 = mat2Mul(fib, fib);
  const f4 = mat2Mul(f2, f2);
  assert.equal(mat2Det(fib), -1);
  assert.equal(mat2Det(f4), 1);
  assert.equal(mat2Trace(f4), 7);
  assert.equal(f4.b, 3);
});
