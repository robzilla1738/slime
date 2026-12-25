import assert from "node:assert/strict";
import test from "node:test";
import { compareSpans } from "./solution.ts";
test("spans", () => {
  assert.deepEqual(compareSpans(0, 10, 5, 15), { overlap: 5, mergedLen: 15 });
  assert.deepEqual(compareSpans(0, 5, 5, 10), { overlap: 0, mergedLen: 10 });
  assert.deepEqual(compareSpans(2, 8, 12, 16), { overlap: 0, mergedLen: 10 });
});
