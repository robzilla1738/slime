import assert from "node:assert/strict";
import test from "node:test";
import { fnv1a32 } from "./solution.ts";
test("fnv1a", () => {
  assert.equal(fnv1a32([0, 0, 0, 0, 0, 0, 0, 0], 0), 0x811c9dc5);
  assert.equal(fnv1a32([97, 0, 0, 0, 0, 0, 0, 0], 1), 0xe40c292c);
  assert.equal(fnv1a32([102, 111, 111, 0, 0, 0, 0, 0], 3), 0xa9f37ed7);
});
