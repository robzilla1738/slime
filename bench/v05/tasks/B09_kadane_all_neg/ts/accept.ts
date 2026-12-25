import assert from "node:assert/strict"; import test from "node:test"; import { maxSum } from "./solution.ts"; test("B09_kadane_all_neg", () => { assert.equal(maxSum([-9, -3, -7, -5]), -3); });
