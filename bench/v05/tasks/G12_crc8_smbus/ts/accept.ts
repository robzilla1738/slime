import assert from "node:assert/strict";
import test from "node:test";
import { crc8 } from "./solution.ts";
test("crc8", () => {
  assert.equal(crc8([49, 50, 51, 52, 53, 54, 55, 56, 57], 9), 0xf4);
  assert.equal(crc8([0, 0, 0, 0, 0, 0, 0, 0, 0], 0), 0);
});
