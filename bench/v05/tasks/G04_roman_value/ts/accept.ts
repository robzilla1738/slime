import assert from "node:assert/strict";
import test from "node:test";
import { romanToI32 } from "./solution.ts";
test("roman", () => {
  assert.equal(romanToI32([88, 73, 86, 0, 0, 0, 0, 0], 3), 14);
  assert.equal(romanToI32([77, 67, 77, 88, 67, 73, 86, 0], 7), 1994);
  assert.equal(romanToI32([65, 0, 0, 0, 0, 0, 0, 0], 1), -1);
});
