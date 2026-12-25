import assert from "node:assert/strict";
import test from "node:test";
import { bucketTake } from "./solution.ts";
test("bucket", () => {
  const b0 = { tokens: 5, cap: 10, lastTick: 0, rate: 2 };
  const [b1, ok1] = bucketTake(b0, 10, 8);
  assert.equal(ok1, true); assert.equal(b1.tokens, 2); assert.equal(b1.lastTick, 10);
  const [b2, ok2] = bucketTake(b1, 10, 5);
  assert.equal(ok2, false); assert.equal(b2.tokens, 2);
  const [b3, ok3] = bucketTake(b2, 12, 6);
  assert.equal(ok3, true); assert.equal(b3.tokens, 0);
});
