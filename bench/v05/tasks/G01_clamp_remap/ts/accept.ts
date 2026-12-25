import assert from "node:assert/strict";
import test from "node:test";
import { clampI32, remapI32 } from "./solution.ts";
test("clamp and remap", () => {
  assert.equal(clampI32(-5, 0, 10), 0);
  assert.equal(clampI32(15, 0, 10), 10);
  assert.equal(clampI32(4, 0, 10), 4);
  assert.equal(remapI32(5, 0, 10, 100, 200), 150);
  assert.equal(remapI32(-2, 0, 10, 100, 200), 100);
  assert.equal(remapI32(5, 4, 4, 7, 9), 7);
});
