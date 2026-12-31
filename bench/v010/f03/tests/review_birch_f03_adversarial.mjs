// Blind adversarial review test for Order F03 (PR #542, reviewer helium-birch).
// Written strictly before reading bench/v010/f03/verify_f03.mjs.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import {
  buildDispatchLiveGraph,
  executeGraph,
  inspectFirstDivergence,
  reflectCoord,
  scoreLocation,
  selectPlacement,
} from "../../../../apps/dispatch/compute/live-graph.mjs";

const ROOT = path.resolve(path.dirname(new URL(import.meta.url).pathname), "../../../..");
const OUT = process.env.F03_OUT;

function makeState(n = 19) {
  const locations = [];
  for (let i = 0; i < n; i++) {
    locations.push({
      id: i,
      x: (i * 137) % 32768,
      y: (i * 251) % 32768,
      capacity: i % 3 === 0 ? 0 : 2,
      closed: i === 2 ? 1 : 0,
      version: 0,
    });
  }
  return { generation: 7, tick_seq: 11, locations };
}

function deepSnapshot(obj) {
  return JSON.stringify(obj);
}

let passed = 0;
let failed = 0;
function check(name, fn) {
  try {
    fn();
    console.log(`PASS ${name}`);
    passed++;
  } catch (err) {
    console.error(`FAIL ${name}: ${err?.message ?? err}`);
    failed++;
  }
}

// 1. Forced unavailable device must fail closed (zero silent CPU fallback).
check("forced unavailable device fails closed", () => {
  const g = buildDispatchLiveGraph({ pointCount: 5000 });
  assert.throws(
    () => selectPlacement(g, { mode: "gpu_metal", available: ["scalar", "simd"] }),
    (err) => err.code === "E_ROUTE_UNAVAILABLE",
  );
});

// 2. Explicit memory limits: finite exhaustion fails closed; NaN limit MUST NOT bypass budget!
check("finite memory budget exhaustion fails closed", () => {
  const g = buildDispatchLiveGraph({ pointCount: 5000 });
  assert.throws(
    () => selectPlacement(g, { mode: "gpu_metal", limits: { maxGpuBufferBytes: 1024 } }),
    (err) => err.code === "E_BUDGET_EXCEEDED",
  );
  assert.throws(
    () => selectPlacement(g, { mode: "auto", limits: { maxGpuBufferBytes: 1, maxWorkerPointBytes: 1, maxCpuRankBytes: 1 } }),
    (err) => err.code === "E_BUDGET_EXCEEDED",
  );
});

check("NaN memory budget limit fails closed (no bypass)", () => {
  const g = buildDispatchLiveGraph({ pointCount: 5000 });
  assert.throws(
    () => selectPlacement(g, { mode: "gpu_metal", limits: { maxGpuBufferBytes: Number.NaN } }),
    "NaN maxGpuBufferBytes must not bypass budget check",
  );
});

// 3. Forced browser_wasm without wasmDispatch must not silently fall back to JS.
check("forced browser_wasm without wasmDispatch fails closed", () => {
  const st = makeState(8);
  assert.throws(
    () => executeGraph(st, { mode: "browser_wasm", query: { x: 0, y: 0, radius: 1000 } }),
    "forced browser_wasm without wasmDispatch must fail closed instead of silently running JS",
  );
});

// 4. Forced losses at submission, completion, and publish leave committed state unchanged.
for (const phase of ["submission", "completion", "publish"]) {
  check(`forced loss at ${phase} leaves committed state untouched`, () => {
    const st = makeState(19);
    const before = deepSnapshot(st);
    const events = [
      { kind: "move", id: 1, dx: -500, dy: 900 },
      { kind: "capacity", id: 3, capacity: 5, closed: false },
    ];
    assert.throws(
      () => executeGraph(st, { events, query: { x: 100, y: 100, radius: 5000 }, injectLossAt: phase }),
      (err) => err.phase === phase,
    );
    assert.equal(deepSnapshot(st), before, `state mutated during ${phase} fault`);
  });
}

// 5. Normal path keeps intermediate readback strictly 0 B and restores no-readback flag.
check("normal path has zero intermediate readback", () => {
  const st = makeState(19);
  const res = executeGraph(st, { query: { x: 500, y: 500, radius: 20000 } });
  assert.equal(res.transfers.intermediateReadbackBytes, 0);
  assert.equal(res.transfers.finalResultReadbackBytes, 64);
  assert.equal(res.transfers.noReadbackIntermediateRestored, true);
  assert.equal(res.transfers.extraSyncBarriers, 0);
  assert.equal(res.checkpoints, null);
});

// 6. Odd-tile inspectFirstDivergence edge lanes (0, 15, 16, 18, 1-lane, empty/length mismatch).
check("inspectFirstDivergence edge lanes and odd-tile tail", () => {
  const mk = (vals) => [{ stageIndex: 1, label: "score_ranks", values: vals }];
  const base = Array.from({ length: 19 }, (_, i) => i + 1);
  assert.equal(inspectFirstDivergence(mk(base), mk([...base]), 8), null);

  for (const [lane, expTile, expLit, expOdd, expWin] of [
    [0, 0, 0, false, [0, 8]],
    [15, 1, 7, false, [8, 16]],
    [16, 2, 0, true, [16, 19]],
    [18, 2, 2, true, [16, 19]],
  ]) {
    const act = [...base];
    act[lane] = 999999;
    const d = inspectFirstDivergence(mk(base), mk(act), 8);
    assert.equal(d.globalLane, lane);
    assert.equal(d.tileIndex, expTile);
    assert.equal(d.laneInTile, expLit);
    assert.equal(d.isOddTileTail, expOdd);
    assert.deepEqual(d.reproWindowLanes, expWin);
  }

  // 1-lane slice
  const d1 = inspectFirstDivergence(mk([42]), mk([43]), 8);
  assert.equal(d1.globalLane, 0);
  assert.equal(d1.isOddTileTail, true);
  assert.deepEqual(d1.reproWindowLanes, [0, 1]);

  // Empty vs non-empty length mismatch
  const dEmpty = inspectFirstDivergence(mk([]), mk([1]), 8);
  assert.equal(dEmpty.reason, "length_mismatch");
  assert.equal(dEmpty.globalLane, 0);

  // Missing checkpoint
  const dMiss = inspectFirstDivergence(mk(base), [], 8);
  assert.equal(dMiss.reason, "missing_checkpoint");

  // Non-positive workgroupSize rejected cleanly
  assert.throws(
    () => inspectFirstDivergence(mk(base), mk([...base].map((v, i) => (i === 0 ? 0 : v))), 0),
    "workgroupSize=0 must throw instead of producing Infinity/NaN",
  );
});

// 7. reflectCoord boundaries & tie-breaking / eligibility controls.
check("reflectCoord and scoreLocation boundary controls", () => {
  assert.equal(reflectCoord(0), 0);
  assert.equal(reflectCoord(-1), 1);
  assert.equal(reflectCoord(32767), 32767);
  assert.equal(reflectCoord(32768), 32766);
  assert.equal(reflectCoord(65534), 0);
  assert.equal(reflectCoord(-65535), 1);
  // Closed or zero-capacity or out-of-bounds coord ineligible
  assert.equal(scoreLocation({ id: 0, x: 0, y: 0, capacity: 0, closed: 0 }, { x: 0, y: 0, radius: 100 }).eligible, false);
  assert.equal(scoreLocation({ id: 0, x: 0, y: 0, capacity: 1, closed: 1 }, { x: 0, y: 0, radius: 100 }).eligible, false);
  assert.equal(scoreLocation({ id: 0, x: 32768, y: 0, capacity: 1, closed: 0 }, { x: 0, y: 0, radius: 65535 }).eligible, false);
});

// 8. Rust host forbids unsafe code and compiler has zero dispatch_live/dispatch_score recognition.
check("rust_host_main forbids unsafe and crates/ has zero app recognition", () => {
  const rs = fs.readFileSync(path.join(ROOT, "bench/v010/f03/rust_host_main.rs"), "utf8");
  assert.ok(rs.includes("#![forbid(unsafe_code)]"), "missing #![forbid(unsafe_code)]");
  let hits = "";
  try {
    hits = execFileSync("git", ["-C", ROOT, "grep", "-n", "-E", "dispatch_live|dispatch_score", "--", "crates/*/src"], { encoding: "utf8" }).trim();
  } catch (err) {
    if (err.status !== 1) throw err;
  }
  assert.equal(hits, "", `unexpected compiler app recognition: ${hits}`);
});

// 9. Duplicate tick target and unknown location fail closed without mutating state.
check("duplicate tick target and unknown location fail closed", () => {
  const st = makeState(4);
  const before = deepSnapshot(st);
  assert.throws(
    () => executeGraph(st, { events: [{ kind: "move", id: 1, dx: 1, dy: 0 }, { kind: "move", id: 1, dx: 2, dy: 0 }], query: { x: 0, y: 0, radius: 1000 } }),
    (err) => err.code === "duplicate_tick_target",
  );
  assert.throws(
    () => executeGraph(st, { events: [{ kind: "move", id: 999, dx: 1, dy: 0 }], query: { x: 0, y: 0, radius: 1000 } }),
    (err) => err.code === "unknown_location",
  );
  assert.equal(deepSnapshot(st), before);
});

// 10. SLMDEVR1 tamper controls (when F03_OUT is supplied by verify_f03.mjs run).
if (OUT) {
  const slmFiles = fs.readdirSync(OUT).filter((f) => f.endsWith(".slimecase") || f.endsWith(".slmdevr1") || f.endsWith(".json"));
  const slmPath = slmFiles.map((f) => path.join(OUT, f)).find((p) => {
    try { return JSON.parse(fs.readFileSync(p, "utf8")).magic === "SLMDEVR1"; } catch { return false; }
  });
  check("SLMDEVR1 rejects tampered payload_sha256, host path, and bogus backend", () => {
    assert.ok(slmPath, `no SLMDEVR1 file found in ${OUT}`);
    const checker = path.join(ROOT, "apps/dispatch/compute/device-replay-check.mjs");
    // Baseline valid passes
    execFileSync("node", [checker, slmPath], { stdio: "pipe" });

    const orig = JSON.parse(fs.readFileSync(slmPath, "utf8"));
    const tmp = path.join(OUT, "birch_tamper_tmp.json");
    const expectFail = (obj, label) => {
      fs.writeFileSync(tmp, JSON.stringify(obj));
      assert.throws(() => execFileSync("node", [checker, tmp], { stdio: "pipe" }), `${label} must fail`);
    };
    expectFail({ ...orig, payload_sha256: "0".repeat(64) }, "tampered payload_sha256");
    expectFail({ ...orig, record: { ...orig.record, build_id: "/Users/secret/path" } }, "host path leak");
    expectFail({ ...orig, record: { ...orig.record, backend: { ...orig.record.backend, kind: "bogus_gpu" } } }, "bogus backend");
    fs.rmSync(tmp, { force: true });
  });
}

console.log(`BIRCH_F03_RESULT passed=${passed} failed=${failed}`);
if (failed > 0) process.exit(1);
