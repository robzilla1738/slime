import assert from "node:assert/strict";
import {readFileSync} from "node:fs";

const baseline = new URL("./apple-m5-max-race.jsonl", import.meta.url);
const [scenario, reference, repeat] = readFileSync(baseline, "utf8").trim().split("\n").map(JSON.parse);
assert.deepEqual(reference.outcome, repeat.outcome);
assert.deepEqual(reference.captures, repeat.captures);
assert.equal(reference.raceFrames, repeat.raceFrames);

export function verifyRace(header, first, replay) {
  assert.equal(header.seed, scenario.seed);
  assert.equal(header.hz, scenario.hz);
  for (const result of [first, replay]) {
    assert.equal(result.raceFrames, reference.raceFrames);
    assert.deepEqual(result.outcome, reference.outcome);
    assert.equal(result.peak, reference.peak);
    assert(result.wasmBytes > 0 && result.wasmBytes <= reference.wasmBytes,
      "End-of-race Wasm memory exceeded the reference");
    assert.deepEqual(Object.keys(result.captures).sort(), Object.keys(reference.captures).sort());
    for (const [name, shot] of Object.entries(reference.captures)) {
      const actual = result.captures[name];
      assert.equal(actual.w, shot.w);
      assert.equal(actual.h, shot.h);
      assert.match(actual.sha256, /^[a-f0-9]{64}$/);
    }
  }
  // GPU drivers and PNG encoders can vary between machines.
  assert.deepEqual(replay.captures, first.captures);
}
