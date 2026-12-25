import assert from "node:assert/strict";
import test from "node:test";
import { allowHit } from "./solution.ts";
test("win", () => {
  const w0 = { start: 0, size: 10, used: 0, limit: 2 };
  const [w1, ok1] = allowHit(w0, 1);
  const [w2, ok2] = allowHit(w1, 5);
  const [w3, ok3] = allowHit(w2, 9);
  const [w4, ok4] = allowHit(w3, 10);
  assert.equal(ok1 && ok2 && !ok3 && ok4, true);
  assert.equal(w4.used, 1); assert.equal(w4.start, 10);
});
