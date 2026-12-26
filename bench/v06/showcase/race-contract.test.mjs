import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import test from "node:test";
import {verifyRace} from "./race-contract.mjs";

const file = new URL("./apple-m5-max-race.jsonl", import.meta.url);
const records = readFileSync(file, "utf8").trim().split("\n").map(JSON.parse);
test("recorded full race", () => verifyRace(...records));
for (const [name, change] of Object.entries({
  "simulation drift": r => r.outcome.trace = "0".repeat(64),
  "missing contact": r => r.outcome.events.pop(),
  "different audio": r => r.outcome.pcm = "0".repeat(64),
  "shorter race": r => r.raceFrames--,
  "lower resolution": r => r.captures.grid.w--,
  "missing frame capture": r => delete r.captures.finish,
  "extra Wasm page": r => r.wasmBytes += 65536,
})) {
  test("reject repeatable regression in both runs: " + name, () => {
    const [header, first, replay] = structuredClone(records);
    change(first);
    change(replay);
    assert.throws(() => verifyRace(header, first, replay), assert.AssertionError);
  });
}
test("reject drift between rendered runs", () => {
  const [header, first, replay] = structuredClone(records);
  replay.captures.contact.sha256 = "0".repeat(64);
  assert.throws(() => verifyRace(header, first, replay), assert.AssertionError);
});
