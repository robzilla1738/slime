import assert from "node:assert/strict";
import test from "node:test";
import { majority } from "./solution.ts";
test("maj", () => {
  assert.equal(majority([2, 2, 1, 2, 3, 2, 2, 0], 7), 2);
  assert.equal(majority([1, 2, 3, 4, 1, 2, 0, 0], 6), null);
  assert.equal(majority([1, 1, 2, 2, 0, 0, 0, 0], 4), null);
});
