import assert from "node:assert/strict";
import test from "node:test";
import { rleStats } from "./solution.ts";
test("rle", () => {
  assert.deepEqual(rleStats([1, 1, 1, 2, 2, 3, 3, 3], 8), { runs: 3, maxRun: 3 });
  assert.deepEqual(rleStats([1, 1, 1, 2, 2, 3, 3, 3], 0), { runs: 0, maxRun: 0 });
  assert.deepEqual(rleStats([5, 5, 5, 5, 1, 2, 0, 0], 6), { runs: 3, maxRun: 4 });
});
