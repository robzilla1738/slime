import assert from "node:assert/strict"; import test from "node:test"; import { hash1 } from "./solution.ts"; test("B15_fnv_missing_init", () => { assert.equal(hash1(97), 0xe40c292c); });
