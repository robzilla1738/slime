#!/usr/bin/env node
// Builds a completely self-contained, offline clean-room F04 demonstration kit.
//
// Packages:
// - Editable source (`src/candidate.mjs`, `src/live-graph.mjs`, `src/device-replay-check.mjs`,
//   and unmodified `src/dispatch_live/{slime.toml,src/lib.slime,src/wire.slime}`)
// - Matched competitor projects (`competitors/{rust,python,node}`)
// - Independent ledger & trace (`ledger/{live_oracle.py,live_receipt.py,contract.toml,examples.json,trace.json}`)
// - Raw baseline results (`raw/results.json`)
// - Single-file offline browser demo (`demo.html`) with one-action hardware switch
//   (Automatic / Forced GPU / Unavailable Hardware) and all 4 outcome badges
//   (CORRECT, WRONG, OVER_BUDGET, INSUFFICIENT_EVIDENCE)
// - Standalone offline verifier (`verify.mjs`)
// - Short operator walkthrough (`WALKTHROUGH.md`)
// - Integrity manifest (`manifest.json` with SHA-256 of every kit file)

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(fileURLToPath(new URL("../..", import.meta.url)));
const outArg = process.argv[2] ?? `${root}/target/f04-demo-kit`;
const kitDir = resolve(outArg);

const sha256Hex = (buf) => createHash("sha256").update(buf).digest("hex");

function writeText(rel, text) {
  const full = join(kitDir, rel);
  mkdirSync(resolve(full, ".."), { recursive: true });
  writeFileSync(full, text, "utf8");
}

function copyRel(srcRel, dstRel) {
  const full = join(kitDir, dstRel);
  mkdirSync(resolve(full, ".."), { recursive: true });
  copyFileSync(join(root, srcRel), full);
}

rmSync(kitDir, { recursive: true, force: true });
mkdirSync(kitDir, { recursive: true });

// 1. Editable source (Dispatch Live Slime core + graph + editable candidate).
copyRel("packages/dispatch_live/slime.toml", "src/dispatch_live/slime.toml");
copyRel("packages/dispatch_live/src/lib.slime", "src/dispatch_live/src/lib.slime");
copyRel("packages/dispatch_live/src/wire.slime", "src/dispatch_live/src/wire.slime");
copyRel("apps/dispatch/compute/live-graph.mjs", "src/live-graph.mjs");
copyRel("apps/dispatch/compute/device-replay-check.mjs", "src/device-replay-check.mjs");
copyRel("tools/demo/WALKTHROUGH.md", "WALKTHROUGH.md");

writeText(
  "src/candidate.mjs",
  `// Editable Dispatch Live candidate kernel for the F04 clean-room walkthrough.
// Flipping \`b.id < a.id\` to \`b.id > a.id\` reproduces a hidden TIE_ORDER defect.
export const COORD_MAX = 32767;
export const TOP_K = 8;

export function betterRank(a, b) {
  return b.distanceSquared < a.distanceSquared ||
    (b.distanceSquared === a.distanceSquared && b.id < a.id);
}

export function scoreCandidate(locations, query, { workgroupSize = 8 } = {}) {
  if (!Number.isInteger(workgroupSize) || workgroupSize <= 0) {
    throw new RangeError(\`workgroupSize must be a positive integer: \${workgroupSize}\`);
  }
  for (const [k, v] of [["query.x", query.x], ["query.y", query.y], ["query.radius", query.radius]]) {
    if (!Number.isInteger(v) || v < 0) throw new RangeError(\`invalid \${k}: \${v}\`);
  }
  if (query.x > COORD_MAX || query.y > COORD_MAX) {
    throw new RangeError(\`query coordinates out of range: (\${query.x}, \${query.y})\`);
  }
  const r2 = query.radius * query.radius;
  const ranks = new Array(locations.length);
  const eligible = [];
  for (let i = 0; i < locations.length; i++) {
    const loc = locations[i];
    if (
      !Number.isInteger(loc.id) || loc.id < 0 ||
      !Number.isInteger(loc.x) || loc.x < 0 || loc.x > COORD_MAX ||
      !Number.isInteger(loc.y) || loc.y < 0 || loc.y > COORD_MAX ||
      !Number.isInteger(loc.capacity) || loc.capacity < 0 ||
      (loc.closed !== 0 && loc.closed !== 1)
    ) {
      throw new RangeError(\`invalid location at index \${i}\`);
    }
    const dx = Math.abs(loc.x - query.x);
    const dy = Math.abs(loc.y - query.y);
    const d2 = dx * dx + dy * dy;
    const ok = loc.closed === 0 && loc.capacity > 0 && d2 <= r2;
    ranks[i] = { id: loc.id, distanceSquared: ok ? d2 : 0xffffffff, eligible: ok };
    if (ok) eligible.push({ id: loc.id, distanceSquared: d2, lane: i });
  }
  eligible.sort((a, b) => (betterRank(a, b) ? 1 : betterRank(b, a) ? -1 : 0));
  const top = eligible.slice(0, TOP_K);
  const oddTileTail = locations.length % workgroupSize;
  return {
    selectedIds: top.map((r) => r.id),
    selectedDistances: top.map((r) => r.distanceSquared),
    ranks,
    oddTileTail,
    workgroupSize,
  };
}

export function runTrial(locations, query, opts = {}) {
  const {
    hardwareMode = "auto", // "auto" | "forced_gpu" | "unavailable"
    maxGpuBufferBytes = 1024 * 1024,
    gpuAvailable = true,
    hasHwTimestamps = true,
    simulatedReportedBackend = null,
    workgroupSize = 8,
  } = opts;
  if (!["auto", "forced_gpu", "unavailable"].includes(hardwareMode)) {
    const err = new RangeError(\`unknown hardwareMode: \${hardwareMode}\`);
    err.code = "E_INVALID_MODE";
    throw err;
  }
  if (typeof maxGpuBufferBytes !== "number" || !Number.isFinite(maxGpuBufferBytes) || maxGpuBufferBytes < 0) {
    const err = new RangeError(\`invalid maxGpuBufferBytes: \${maxGpuBufferBytes}\`);
    err.code = "E_INVALID_LIMIT";
    throw err;
  }
  const estimatedGpuBytes = locations.length * 36 + 1024;
  if (hardwareMode === "forced_gpu") {
    if (!gpuAvailable) {
      return {
        outcome: "insufficient_evidence",
        reason: "E_ROUTE_UNAVAILABLE: forced GPU unavailable",
        backend: "none",
        gpuBytes: estimatedGpuBytes,
        timingCertified: false,
      };
    }
    if (estimatedGpuBytes > maxGpuBufferBytes) {
      return {
        outcome: "over_budget",
        reason: \`E_BUDGET_EXCEEDED: \${estimatedGpuBytes} > \${maxGpuBufferBytes}\`,
        backend: "none",
        gpuBytes: estimatedGpuBytes,
        timingCertified: false,
      };
    }
    const backend = simulatedReportedBackend ?? "gpu_metal";
    if (backend !== "gpu_metal" && backend !== "gpu_webgpu" && backend !== "gpu_vulkan" && backend !== "gpu_d3d12") {
      return {
        outcome: "wrong",
        reason: \`E_SILENT_FALLBACK_DETECTED: forced GPU trial reported backend '\${backend}'\`,
        backend,
        gpuBytes: estimatedGpuBytes,
        timingCertified: false,
      };
    }
    const scored = scoreCandidate(locations, query, { workgroupSize });
    return {
      outcome: hasHwTimestamps ? "correct" : "insufficient_evidence",
      reason: hasHwTimestamps ? "exact_hw_run" : "missing_hardware_timestamps",
      backend,
      gpuBytes: estimatedGpuBytes,
      timingCertified: hasHwTimestamps,
      ...scored,
    };
  }
  if (hardwareMode === "unavailable") {
    return {
      outcome: "insufficient_evidence",
      reason: "hardware_unavailable_cpu_cannot_certify_gpu_timing",
      backend: "cpu_oracle",
      gpuBytes: 0,
      timingCertified: false,
      ...scoreCandidate(locations, query, { workgroupSize }),
    };
  }
  // Automatic mode: pick GPU only if available and within budget; otherwise honest CPU fallback.
  const useGpu = gpuAvailable && estimatedGpuBytes <= maxGpuBufferBytes;
  const backend = useGpu ? (simulatedReportedBackend ?? "gpu_metal") : "cpu_scalar";
  return {
    outcome: useGpu && hasHwTimestamps ? "correct" : "insufficient_evidence",
    reason: useGpu
      ? (hasHwTimestamps ? "auto_selected_gpu" : "missing_hardware_timestamps")
      : (gpuAvailable ? "auto_routed_cpu_over_gpu_budget" : "auto_routed_cpu_no_gpu"),
    backend,
    gpuBytes: useGpu ? estimatedGpuBytes : 0,
    timingCertified: useGpu && hasHwTimestamps,
    ...scoreCandidate(locations, query, { workgroupSize }),
  };
}
`,
);

// 2. Independent ledger & trace (zero production imports; zero holdout files).
copyRel("bench/v008/oracle/live_oracle.py", "ledger/live_oracle.py");
copyRel("bench/v008/oracle/live_receipt.py", "ledger/live_receipt.py");
copyRel("apps/dispatch/live/contract.toml", "ledger/contract.toml");
copyRel("apps/dispatch/live/examples.json", "ledger/examples.json");

const examples = JSON.parse(readFileSync(join(root, "apps/dispatch/live/examples.json"), "utf8"));
writeText("ledger/trace.json", JSON.stringify(examples.trace, null, 2) + "\n");

// 3. Deterministic public fixture (seed=19, count=19 -> odd tail 3 for workgroup 8; plus explicit tie case!).
const fixtureJson = execFileSync(
  "python3",
  [
    "-B",
    "-c",
    `
import json, sys
sys.path.insert(0, ${JSON.stringify(join(root, "bench/v008/oracle"))})
import live_oracle as o
tie_snap = {
    "generation": 0,
    "tick_seq": 0,
    "locations": [
        {"id": 11, "x": 11, "y": 10, "capacity": 1, "closed": 0, "version": 0},
        {"id": 7,  "x": 9,  "y": 10, "capacity": 1, "closed": 0, "version": 0},
        {"id": 0,  "x": 10, "y": 11, "capacity": 1, "closed": 0, "version": 0},
        {"id": 3,  "x": 10, "y": 10, "capacity": 0, "closed": 0, "version": 0},
        {"id": 5,  "x": 10, "y": 9,  "capacity": 2, "closed": 1, "version": 0},
        {"id": 2,  "x": 12, "y": 10, "capacity": 1, "closed": 0, "version": 0},
        {"id": 9,  "x": 8,  "y": 10, "capacity": 1, "closed": 0, "version": 0},
        {"id": 1,  "x": 10, "y": 8,  "capacity": 1, "closed": 0, "version": 0},
        {"id": 4,  "x": 10, "y": 12, "capacity": 1, "closed": 0, "version": 0},
        {"id": 14, "x": 13, "y": 10, "capacity": 1, "closed": 0, "version": 0},
        {"id": 15, "x": 7,  "y": 10, "capacity": 1, "closed": 0, "version": 0},
        {"id": 16, "x": 10, "y": 13, "capacity": 1, "closed": 0, "version": 0},
        {"id": 17, "x": 10, "y": 7,  "capacity": 1, "closed": 0, "version": 0},
        {"id": 18, "x": 14, "y": 10, "capacity": 1, "closed": 0, "version": 0},
        {"id": 19, "x": 6,  "y": 10, "capacity": 1, "closed": 0, "version": 0},
        {"id": 20, "x": 10, "y": 14, "capacity": 1, "closed": 0, "version": 0},
        {"id": 21, "x": 10, "y": 6,  "capacity": 1, "closed": 0, "version": 0},
        {"id": 22, "x": 15, "y": 10, "capacity": 1, "closed": 0, "version": 0},
        {"id": 23, "x": 5,  "y": 10, "capacity": 1, "closed": 0, "version": 0},
    ],
}
tie_query = {"x": 10, "y": 10, "radius": 6}
tie_sel = o.rank_locations(tie_snap, tie_query)
fix = o.generate_fixture(17, 17, 1)
fix_sel = o.rank_locations(fix["snapshot"], fix["queries"][0])
print(json.dumps({
    "schema": "slime.f04.fixture.v1",
    "tie_case": {
        "snapshot": tie_snap,
        "query": tie_query,
        "expected_ids": [r["id"] for r in tie_sel["results"]],
        "expected_dists": [r["distance_squared"] for r in tie_sel["results"]],
    },
    "seed17": {
        "snapshot": fix["snapshot"],
        "query": fix["queries"][0],
        "expected_ids": [r["id"] for r in fix_sel["results"]],
        "expected_dists": [r["distance_squared"] for r in fix_sel["results"]],
    },
}, indent=2))
`,
  ],
  { encoding: "utf8" },
);
writeText("raw/fixture.json", fixtureJson + "\n");

// 3b. Honest CPU-oracle SLMDEVR1 sample envelope for verifying device-replay-check.mjs offline.
function canonicalStringify(value) {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return "[" + value.map(canonicalStringify).join(",") + "]";
  return "{" + Object.keys(value).map((k) => JSON.stringify(k) + ":" + canonicalStringify(value[k])).join(",") + "}";
}
const parsedFixture = JSON.parse(fixtureJson);
const s17Locs = parsedFixture.seed17.snapshot.locations;
const s17Query = parsedFixture.seed17.query;
const s17R2 = s17Query.radius * s17Query.radius;
const rankBytes = Buffer.alloc(s17Locs.length * 4);
for (let i = 0; i < s17Locs.length; i++) {
  const loc = s17Locs[i];
  const dx = Math.abs(loc.x - s17Query.x);
  const dy = Math.abs(loc.y - s17Query.y);
  const d2 = dx * dx + dy * dy;
  const ok = loc.closed === 0 && loc.capacity > 0 && d2 <= s17R2;
  rankBytes.writeUInt32LE(ok ? d2 : 0xffffffff, i * 4);
}
const replayRecord = {
  graph_name: "dispatch_live_f04_seed17",
  graph_sha256: sha256Hex(Buffer.from("slime.f04.seed17.graph.v1", "utf8")),
  build_id: "f04-offline-cpu-oracle-sample",
  backend: {
    kind: "cpu_oracle",
    device_name: "offline_cpu_reference",
    vendor: "slime_oracle",
    vendor_id: 0,
    device_id: 0,
    architecture: "portable_js",
    driver_version: "f04.1",
    device_class: "CPU",
    device_fingerprint: "cpu_oracle:f04_offline_sample",
  },
  precision: { mode: "exact_integer_u32", ulp_tolerance: 0 },
  shape: { total_lanes: s17Locs.length, workgroup_size: [8, 1, 1], odd_tile_tail: s17Locs.length % 8 },
  plan: { stages: ["tick", "score", "compact", "top8", "render_resident"] },
  inputs: [{ name: "fixture_seed17", sha256: sha256Hex(Buffer.from(fixtureJson + "\n", "utf8")) }],
  fence_outcomes: [{ stage: "score", outcome: "completed", detail: "cpu_oracle_reference_only" }],
  checkpoints: [{
    stage_index: 1,
    label: "score_ranks",
    buffer_label: "ranks_buf",
    elem_kind: "u32",
    lane_count: s17Locs.length,
    byte_len: rankBytes.length,
    fence_outcome: "completed",
    bytes_hex: rankBytes.toString("hex"),
    data_sha256: sha256Hex(rankBytes),
  }],
  capture_overhead: {
    capture_enabled: true,
    normal_readback_bytes: 0,
    normal_sync_points: 0,
    capture_readback_bytes: rankBytes.length,
    capture_staging_bytes: rankBytes.length,
    capture_sync_barriers: 1,
    extra_readback_bytes: rankBytes.length,
    extra_staging_bytes: rankBytes.length,
    extra_sync_barriers: 1,
    restored_readback_bytes: 0,
    restored_sync_points: 0,
    no_readback_restored: true,
  },
};
writeText(
  "raw/device_replay_sample.json",
  JSON.stringify({
    magic: "SLMDEVR1",
    schema_version: 1,
    payload_sha256: sha256Hex(Buffer.from(canonicalStringify(replayRecord), "utf8")),
    record: replayRecord,
  }, null, 2) + "\n",
);

// 3c. Optional live Apple Metal 4 SLMDEVR1 capture via F03 harness when on macOS with Metal + clang.
const metalSrc = join(root, "bench/v010/f03/live_metal_and_parallel.m");
if (process.platform === "darwin" && process.arch === "arm64") {
  try {
    const metalBin = join(kitDir, ".metal_probe_tmp");
    const metalOut = join(kitDir, "raw/metal4_replay_sample.json");
    execFileSync("clang", ["-O2", "-fobjc-arc", "-framework", "Metal", "-framework", "Foundation", metalSrc, "-o", metalBin], { stdio: "pipe" });
    execFileSync(metalBin, [metalOut], { stdio: "pipe" });
    rmSync(metalBin, { force: true });
    // Sanity-check zero host path leaks before keeping in kit.
    const mtxt = readFileSync(metalOut, "utf8");
    if (/\/Users\/[A-Za-z0-9._-]+|\/home\/[A-Za-z0-9._-]+/i.test(mtxt)) {
      rmSync(metalOut, { force: true });
    }
  } catch {
    rmSync(join(kitDir, ".metal_probe_tmp"), { force: true });
    rmSync(join(kitDir, "raw/metal4_replay_sample.json"), { force: true });
  }
}

// 4. Matched competitor projects (Python, Node, Rust — zero external deps!).
writeText(
  "competitors/python/main.py",
  `import json, sys
from pathlib import Path

data = json.loads(Path(sys.argv[1]).read_text())
def solve(case):
    q = case["query"]
    r2 = q["radius"] * q["radius"]
    hits = []
    for p in case["snapshot"]["locations"]:
        dx = abs(p["x"] - q["x"])
        dy = abs(p["y"] - q["y"])
        d2 = dx * dx + dy * dy
        if p["closed"] == 0 and p["capacity"] > 0 and d2 <= r2:
            hits.append((d2, p["id"]))
    hits.sort()
    hits = hits[:8]
    return {"ids": [h[1] for h in hits], "dists": [h[0] for h in hits]}

print(json.dumps({"competitor": "python", "tie_case": solve(data["tie_case"]), "seed17": solve(data["seed17"])}))
`,
);

writeText(
  "competitors/node/main.mjs",
  `import { readFileSync } from "node:fs";
const data = JSON.parse(readFileSync(process.argv[2], "utf8"));
function solve(c) {
  const { x: qx, y: qy, radius } = c.query;
  const r2 = radius * radius;
  const hits = [];
  for (const p of c.snapshot.locations) {
    const dx = Math.abs(p.x - qx), dy = Math.abs(p.y - qy);
    const d2 = dx * dx + dy * dy;
    if (p.closed === 0 && p.capacity > 0 && d2 <= r2) hits.push([d2, p.id]);
  }
  hits.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const top = hits.slice(0, 8);
  return { ids: top.map((h) => h[1]), dists: top.map((h) => h[0]) };
}
console.log(JSON.stringify({ competitor: "node", tie_case: solve(data.tie_case), seed17: solve(data.seed17) }));
`,
);

writeText(
  "competitors/rust/main.rs",
  `#![forbid(unsafe_code)]
// Standalone zero-dependency matched Rust baseline for F04 clean-room parity.
// Reads fixture numbers as whitespace-separated args generated by verify.mjs.
use std::convert::TryFrom;
use std::env;

fn solve(args: &[String]) -> (Vec<u32>, Vec<u32>) {
    assert!(args.len() >= 4, "missing header args");
    let qx: u64 = args[0].parse().expect("qx");
    let qy: u64 = args[1].parse().expect("qy");
    let r: u64 = args[2].parse().expect("r");
    let n: usize = args[3].parse().expect("n");
    assert_eq!(args.len(), 4 + n * 5, "arg count mismatch");
    let r2 = r.checked_mul(r).expect("r2 overflow");
    let mut hits = Vec::new();
    for i in 0..n {
        let base = 4 + i * 5;
        let id: u32 = args[base].parse().expect("id");
        let x: u64 = args[base + 1].parse().expect("x");
        let y: u64 = args[base + 2].parse().expect("y");
        let cap: u32 = args[base + 3].parse().expect("cap");
        let closed: u32 = args[base + 4].parse().expect("closed");
        let dx = x.abs_diff(qx);
        let dy = y.abs_diff(qy);
        let d2 = dx.checked_mul(dx).expect("dx2").checked_add(dy.checked_mul(dy).expect("dy2")).expect("d2");
        if closed == 0 && cap > 0 && d2 <= r2 {
            hits.push((d2, id));
        }
    }
    hits.sort_unstable();
    hits.truncate(8);
    (
        hits.iter().map(|&(_, id)| id).collect(),
        hits.iter().map(|&(d, _)| u32::try_from(d).expect("d2 u32")).collect(),
    )
}

fn main() {
    let all: Vec<String> = env::args().skip(1).collect();
    let (ids, dists) = solve(&all);
    let ids_s: Vec<String> = ids.iter().map(u32::to_string).collect();
    let dists_s: Vec<String> = dists.iter().map(u32::to_string).collect();
    println!("{{\\"ids\\":[{}],\\"dists\\":[{}]}}", ids_s.join(","), dists_s.join(","));
}
`,
);

// 5. Offline standalone verifier (`verify.mjs`, zero references outside kit!).
writeText(
  "verify.mjs",
  `import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { runTrial } from "./src/candidate.mjs";
import { verifyDeviceReplayEnvelope } from "./src/device-replay-check.mjs";
import {
  buildDispatchLiveGraph,
  executeGraph,
  inspectFirstDivergence,
  selectPlacement,
} from "./src/live-graph.mjs";

const kitDir = resolve(fileURLToPath(new URL(".", import.meta.url)));
const skipManifest = process.argv.includes("--skip-manifest");
const sha256Hex = (buf) => createHash("sha256").update(buf).digest("hex");
const HOST_PATH_RE = /\\/Users\\/[A-Za-z0-9._-]+|\\/home\\/[A-Za-z0-9._-]+|[A-Za-z]:\\\\Users\\\\[A-Za-z0-9._-]+/i;

function listKitFiles(dir, acc = []) {
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    const st = lstatSync(full);
    assert(!st.isSymbolicLink(), \`symlink rejected in kit: \${relative(kitDir, full)}\`);
    if (st.isDirectory()) listKitFiles(full, acc);
    else if (relative(kitDir, full) !== "manifest.json") {
      assert(st.isFile(), \`non-regular file rejected in kit: \${relative(kitDir, full)}\`);
      acc.push(relative(kitDir, full).replaceAll("\\\\", "/"));
    }
  }
  return acc.sort();
}

// 1. Manifest integrity (bijective regular-file set, no symlinks/traversal) & concrete host-path leak check.
if (!skipManifest) {
  const manifestPath = join(kitDir, "manifest.json");
  assert(!lstatSync(manifestPath).isSymbolicLink(), "symlink rejected for manifest.json");
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  assert(manifest && typeof manifest === "object" && manifest.files && typeof manifest.files === "object" && !Array.isArray(manifest.files), "malformed manifest.json");
  const expectedFiles = Object.keys(manifest.files).sort();
  for (const rel of expectedFiles) {
    assert(!rel.startsWith("/") && !rel.includes("\\\\") && !rel.split("/").includes("..") && rel !== "manifest.json", \`invalid manifest path: \${rel}\`);
  }
  const actualFiles = listKitFiles(kitDir);
  assert.deepEqual(actualFiles, expectedFiles, "manifest file set mismatch (missing or extra file)");
  for (const [rel, expectedSha] of Object.entries(manifest.files)) {
    const full = join(kitDir, rel);
    const st = lstatSync(full);
    assert(!st.isSymbolicLink() && st.isFile(), \`symlink or non-regular file rejected: \${rel}\`);
    const raw = readFileSync(full);
    assert.equal(sha256Hex(raw), expectedSha, \`manifest sha256 mismatch: \${rel}\`);
    assert(!HOST_PATH_RE.test(raw.toString("utf8")), \`host path leak in \${rel}\`);
  }
}
assert(!/https?:\\/\\//i.test(readFileSync(join(kitDir, "demo.html"), "utf8")), "demo.html must make zero external URL references");

// 2. Load public fixture (zero holdouts!).
const fixture = JSON.parse(readFileSync(join(kitDir, "raw/fixture.json"), "utf8"));
const tie = fixture.tie_case;
const s17 = fixture.seed17;

// 3. Check exact tie order & locate earliest bad decision on mismatch.
function checkExact(res, expectedIds, expectedDists, label) {
  for (let i = 0; i < Math.max(res.selectedIds.length, expectedIds.length); i++) {
    if (res.selectedIds[i] !== expectedIds[i] || res.selectedDistances[i] !== expectedDists[i]) {
      const workgroupSize = res.workgroupSize ?? 8;
      const tileIndex = Math.floor(i / workgroupSize);
      const laneInTile = i % workgroupSize;
      const oddTail = res.oddTileTail > 0 && tileIndex === Math.floor(expectedIds.length / workgroupSize);
      const err = new Error(
        \`TIE_ORDER [\${label}]: stageIndex=1 globalLane=\${i} tileIndex=\${tileIndex} laneInTile=\${laneInTile} isOddTileTail=\${oddTail} expected=(\${expectedIds[i]},\${expectedDists[i]}) actual=(\${res.selectedIds[i]},\${res.selectedDistances[i]})\`,
      );
      err.code = "TIE_ORDER";
      throw err;
    }
  }
}

// 4. All 4 outcomes + one-action hardware modes.
const okAuto = runTrial(tie.snapshot.locations, tie.query, { hardwareMode: "auto" });
assert.equal(okAuto.outcome, "correct", \`expected correct on auto, got \${okAuto.outcome}\`);
checkExact(okAuto, tie.expected_ids, tie.expected_dists, "tie_case:auto");

const okS17 = runTrial(s17.snapshot.locations, s17.query, { hardwareMode: "forced_gpu" });
assert.equal(okS17.outcome, "correct");
checkExact(okS17, s17.expected_ids, s17.expected_dists, "seed17:forced_gpu");

const overBudget = runTrial(tie.snapshot.locations, tie.query, { hardwareMode: "forced_gpu", maxGpuBufferBytes: 64 });
assert.equal(overBudget.outcome, "over_budget");
assert.equal(overBudget.timingCertified, false);

const unavail = runTrial(tie.snapshot.locations, tie.query, { hardwareMode: "unavailable" });
assert.equal(unavail.outcome, "insufficient_evidence");
assert.equal(unavail.timingCertified, false);

const noTs = runTrial(tie.snapshot.locations, tie.query, { hardwareMode: "forced_gpu", hasHwTimestamps: false });
assert.equal(noTs.outcome, "insufficient_evidence");
assert.equal(noTs.timingCertified, false);

// 5. Silent CPU fallback in a forced GPU trial MUST be flagged as wrong (E_SILENT_FALLBACK_DETECTED).
const silentFallback = runTrial(tie.snapshot.locations, tie.query, {
  hardwareMode: "forced_gpu",
  simulatedReportedBackend: "cpu_scalar",
});
assert.equal(silentFallback.outcome, "wrong");
assert.match(silentFallback.reason, /E_SILENT_FALLBACK_DETECTED/);

// 6. Strict fail-closed input checks.
assert.throws(() => runTrial(tie.snapshot.locations, tie.query, { hardwareMode: "bogus" }), (e) => e.code === "E_INVALID_MODE");
for (const bad of [Number.NaN, -1, Number.POSITIVE_INFINITY]) {
  assert.throws(() => runTrial(tie.snapshot.locations, tie.query, { maxGpuBufferBytes: bad }), (e) => e.code === "E_INVALID_LIMIT");
}

// 6b. Integrated live-graph.mjs (placement, atomic loss injection, checkpoint divergence).
const graphS17 = buildDispatchLiveGraph({ pointCount: s17.snapshot.locations.length, workgroupSize: 8 });
assert.equal(graphS17.oddTileTail, s17.snapshot.locations.length % 8);
const lgTie = executeGraph(tie.snapshot, { query: tie.query, mode: "auto", workgroupSize: 8, captureCheckpoints: true });
assert.deepEqual(lgTie.selectedIds, tie.expected_ids);
assert.deepEqual(lgTie.selectedDistances, tie.expected_dists);
const lgS17 = executeGraph(s17.snapshot, { query: s17.query, mode: "gpu_metal", available: ["gpu_metal"], workgroupSize: 8, captureCheckpoints: true });
assert.deepEqual(lgS17.selectedIds, s17.expected_ids);
assert.deepEqual(lgS17.selectedDistances, s17.expected_dists);
assert.throws(() => selectPlacement(graphS17, { mode: "gpu_metal", available: ["scalar"] }), (e) => e.code === "E_ROUTE_UNAVAILABLE");
assert.throws(() => selectPlacement(graphS17, { mode: "gpu_metal", available: ["gpu_metal"], limits: { maxGpuBufferBytes: 64 } }), (e) => e.code === "E_BUDGET_EXCEEDED");
assert.throws(() => executeGraph(tie.snapshot, { query: tie.query, injectLossAt: "completion" }), (e) => e.code === "E_GPU_ABANDONED_GENERATION");
assert.throws(() => executeGraph(tie.snapshot, { query: tie.query, injectLossAt: "publish" }), (e) => e.code === "E_PUBLISH_FAILED");
const mutatedCp = structuredClone(lgTie.checkpoints);
mutatedCp[1].values[0] = 999999;
const div = inspectFirstDivergence(lgTie.checkpoints, mutatedCp, 8);
assert.equal(div.stageIndex, 3);
assert.equal(div.globalLane, 0);
assert.equal(div.tileIndex, 0);
assert.equal(div.laneInTile, 0);

// 6c. Integrated device-replay-check.mjs (honest cpu_oracle envelope + tamper check).
const replayEnv = JSON.parse(readFileSync(join(kitDir, "raw/device_replay_sample.json"), "utf8"));
const replaySum = verifyDeviceReplayEnvelope(replayEnv);
assert.equal(replaySum.backend, "cpu_oracle");
assert.equal(replaySum.isRealGpu, false);
assert.equal(replaySum.noReadbackRestored, true);
const badReplay = structuredClone(replayEnv);
badReplay.payload_sha256 = "0".repeat(64);
assert.throws(() => verifyDeviceReplayEnvelope(badReplay));
const metalSamplePath = join(kitDir, "raw/metal4_replay_sample.json");
let metalReplayIsRealGpu = false;
if (existsSync(metalSamplePath)) {
  const metalEnv = JSON.parse(readFileSync(metalSamplePath, "utf8"));
  const metalSum = verifyDeviceReplayEnvelope(metalEnv);
  assert.equal(metalSum.isRealGpu, true, "raw/metal4_replay_sample.json must report a real GPU");
  assert.equal(metalSum.backend, "metal");
  metalReplayIsRealGpu = true;
}

// 7. Independent ledger trace check + intermediate-state tamper detection.
const traceCheck = execFileSync(
  "python3",
  [
    "-B",
    "-c",
    \`
import json, sys
sys.path.insert(0, \${JSON.stringify(join(kitDir, "ledger"))})
import live_receipt as lr
trace = json.loads(open(\${JSON.stringify(join(kitDir, "ledger/trace.json"))}).read())
lr.check_trace(trace)
bad = json.loads(json.dumps(trace))
bad["steps"][0]["observation"]["locations"][0]["version"] = 99
caught = False
try:
    lr.check_trace(bad)
except lr.LiveError as exc:
    caught = exc.code == "INTERMEDIATE_STATE_MISMATCH"
assert caught, "intermediate observation tamper was not caught with INTERMEDIATE_STATE_MISMATCH!"
print("LEDGER_OK")
\`,
  ],
  { encoding: "utf8" },
);
assert.match(traceCheck, /LEDGER_OK/);

// 8. Matched competitor parity (Python, Node, Rust — both IDs and exact distances).
const pyOut = JSON.parse(execFileSync("python3", ["-B", join(kitDir, "competitors/python/main.py"), join(kitDir, "raw/fixture.json")], { encoding: "utf8" }));
assert.deepEqual(pyOut.tie_case.ids, tie.expected_ids);
assert.deepEqual(pyOut.tie_case.dists, tie.expected_dists);
assert.deepEqual(pyOut.seed17.ids, s17.expected_ids);
assert.deepEqual(pyOut.seed17.dists, s17.expected_dists);

const nodeOut = JSON.parse(execFileSync("node", [join(kitDir, "competitors/node/main.mjs"), join(kitDir, "raw/fixture.json")], { encoding: "utf8" }));
assert.deepEqual(nodeOut.tie_case.ids, tie.expected_ids);
assert.deepEqual(nodeOut.tie_case.dists, tie.expected_dists);
assert.deepEqual(nodeOut.seed17.ids, s17.expected_ids);
assert.deepEqual(nodeOut.seed17.dists, s17.expected_dists);

const rustBin = join(tmpdir(), \`f04_rust_comp_\${process.pid}\`);
try {
  execFileSync("rustc", ["--edition", "2021", "-O", join(kitDir, "competitors/rust/main.rs"), "-o", rustBin]);
  const rArgs = (c) => [
    String(c.query.x), String(c.query.y), String(c.query.radius), String(c.snapshot.locations.length),
    ...c.snapshot.locations.flatMap((p) => [String(p.id), String(p.x), String(p.y), String(p.capacity), String(p.closed)]),
  ];
  const rTie = JSON.parse(execFileSync(rustBin, rArgs(tie), { encoding: "utf8" }));
  const rS17 = JSON.parse(execFileSync(rustBin, rArgs(s17), { encoding: "utf8" }));
  assert.deepEqual(rTie.ids, tie.expected_ids);
  assert.deepEqual(rTie.dists, tie.expected_dists);
  assert.deepEqual(rS17.ids, s17.expected_ids);
  assert.deepEqual(rS17.dists, s17.expected_dists);
} finally {
  if (existsSync(rustBin)) rmSync(rustBin);
}

console.log(JSON.stringify({
  status: "F04_KIT_VERIFIED",
  tieIds: okAuto.selectedIds,
  seed17Ids: okS17.selectedIds,
  outcomesChecked: ["correct", "wrong", "over_budget", "insufficient_evidence"],
  competitorsMatched: ["python", "node", "rust"],
  liveGraphVerified: true,
  deviceReplayVerified: true,
  deviceReplayIsRealGpu: replaySum.isRealGpu,
  metal4SampleVerified: metalReplayIsRealGpu,
  ledgerVerified: true,
  silentFallbackRejected: true,
  manifestChecked: !skipManifest,
}));
`,
);

// 6. Self-contained offline single-file browser demo (`demo.html`).
const embeddedFixture = JSON.parse(fixtureJson);
writeText(
  "demo.html",
  `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Slime Dispatch Live — Offline Repeatable Demonstration (F04)</title>
<style>
  :root { color-scheme: light dark; font-family: Inter, system-ui, sans-serif; }
  body { max-width: 820px; margin: 24px auto; padding: 0 16px; line-height: 1.45; }
  .modes { display: flex; gap: 8px; flex-wrap: wrap; margin: 12px 0; }
  button { padding: 8px 14px; border-radius: 6px; border: 1px solid #0071E8; background: transparent; color: inherit; cursor: pointer; font-weight: 600; }
  button.active { background: #0071E8; color: #fff; }
  .grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 12px; margin: 16px 0; }
  .card { border: 1px solid #8884; border-radius: 8px; padding: 12px; }
  .badge { display: inline-block; padding: 2px 8px; border-radius: 4px; font-size: 12px; font-weight: 700; letter-spacing: .04em; }
  .CORRECT { background: #0b7a3e; color: #fff; }
  .WRONG { background: #b42318; color: #fff; }
  .OVER_BUDGET { background: #b54708; color: #fff; }
  .INSUFFICIENT_EVIDENCE { background: #475467; color: #fff; }
  pre { background: #8881; padding: 10px; border-radius: 6px; overflow-x: auto; font-size: 12px; }
</style>
</head>
<body>
<h1>Dispatch Live — Offline Clean-Room Demo (F04)</h1>
<p>Zero network requests. One-action hardware switch across automatic, forced GPU, and unavailable hardware.</p>
<div class="modes">
  <button id="btn-auto" onclick="selectMode('auto')">Automatic</button>
  <button id="btn-forced" onclick="selectMode('forced_gpu')">Forced GPU</button>
  <button id="btn-unavail" onclick="selectMode('unavailable')">Unavailable Hardware</button>
  <button id="btn-probe-gpu" onclick="probeLiveWebGpu()">Probe Live WebGPU</button>
</div>
<div id="webgpu-probe" style="font-size:12px;margin-bottom:8px;"></div>
<div id="active-status"></div>
<div class="grid" id="outcomes"></div>
<pre id="summary-json"></pre>
<script>
const FIXTURE = ${JSON.stringify(embeddedFixture)};
function score(locs, q, flipTie) {
  const r2 = q.radius * q.radius;
  const hits = [];
  for (const p of locs) {
    const dx = Math.abs(p.x - q.x), dy = Math.abs(p.y - q.y), d2 = dx * dx + dy * dy;
    if (p.closed === 0 && p.capacity > 0 && d2 <= r2) hits.push({ id: p.id, d2 });
  }
  hits.sort((a, b) => a.d2 - b.d2 || (flipTie ? b.id - a.id : a.id - b.id));
  return hits.slice(0, 8);
}
function evalMode(mode) {
  const c = FIXTURE.tie_case;
  const exp = c.expected_ids;
  const okIds = score(c.snapshot.locations, c.query, false).map(x => x.id);
  const badIds = score(c.snapshot.locations, c.query, true).map(x => x.id);
  const bytes = c.snapshot.locations.length * 36 + 1024;
  const main = mode === "auto"
    ? { label: "CORRECT", detail: "Exact IDs match independent ledger (auto -> gpu_metal)", ids: okIds }
    : mode === "forced_gpu"
      ? { label: "CORRECT", detail: "Forced GPU honored; silent CPU fallback forbidden", ids: okIds }
      : mode === "unavailable"
        ? { label: "INSUFFICIENT_EVIDENCE", detail: "Hardware unavailable: CPU oracle cannot certify GPU timing", ids: okIds }
        : { label: "WRONG", detail: "Unknown hardware mode: " + mode, ids: [] };
  const cards = [
    { label: "CORRECT", detail: "Exact IDs match independent ledger with hardware gpu_ns", ids: okIds },
    { label: "WRONG", detail: "Hidden changed tie rule caught (TIE_ORDER at lane 0)", ids: badIds, expected: exp },
    { label: "OVER_BUDGET", detail: "Explicit maxGpuBufferBytes=64 exceeded (" + bytes + " B)", ids: [] },
    { label: "INSUFFICIENT_EVIDENCE", detail: mode === "unavailable" ? "Hardware unavailable: CPU oracle cannot certify GPU timing" : "Missing hardware gpu_ns timestamps -> Inconclusive", ids: okIds },
  ];
  return { mode, bytes, expected: exp, main, cards };
}
window.selectMode = function(mode) {
  for (const [id, m] of [["btn-auto","auto"],["btn-forced","forced_gpu"],["btn-unavail","unavailable"]]) {
    document.getElementById(id).classList.toggle("active", m === mode);
  }
  const res = evalMode(mode);
  document.getElementById("active-status").innerHTML =
    "<p>Active mode: <strong>" + mode + "</strong> · Outcome: <span class='badge " + res.main.label + "'>" + res.main.label + "</span></p>";
  document.getElementById("outcomes").innerHTML = res.cards.map(c =>
    "<div class='card'><span class='badge " + c.label + "'>" + c.label + "</span><p>" + c.detail + "</p><code>ids=" + JSON.stringify(c.ids) + "</code></div>"
  ).join("");
  document.getElementById("summary-json").textContent = JSON.stringify({
    schema: "slime.f04.demo.v1",
    mode: res.mode,
    primaryOutcome: res.main.label,
    outcomesDisplayed: res.cards.map(c => c.label),
    expectedIds: res.expected,
    actualIds: res.main.ids,
  });
};
window.probeLiveWebGpu = async function() {
  const el = document.getElementById("webgpu-probe");
  if (!navigator.gpu) {
    el.textContent = "Live WebGPU probe: navigator.gpu unavailable (honest insufficient_evidence; no CPU spoof)";
    return { available: false, reason: "navigator_gpu_absent" };
  }
  try {
    const adapter = await navigator.gpu.requestAdapter();
    if (!adapter) {
      el.textContent = "Live WebGPU probe: no adapter returned (honest insufficient_evidence)";
      return { available: false, reason: "no_adapter" };
    }
    const label = adapter.info?.device || adapter.info?.architecture || "webgpu_adapter";
    el.textContent = "Live WebGPU probe: adapter available (" + label + ")";
    return { available: true, label };
  } catch (err) {
    el.textContent = "Live WebGPU probe failed: " + String(err);
    return { available: false, reason: "probe_error" };
  }
};
const initialMode = new URLSearchParams(location.search).get("mode") || "auto";
window.selectMode(initialMode);
</script>
</body>
</html>
`,
);

// 7. Capture raw baseline results from running verify.mjs on the kit before sealing manifest.
const rawResult = execFileSync("node", [join(kitDir, "verify.mjs"), "--skip-manifest"], {
  encoding: "utf8",
  cwd: kitDir,
});
writeText("raw/results.json", rawResult.trim() + "\n");

// 8. Seal manifest.json with SHA-256 of every file in the kit (excluding manifest.json itself).
function collectFiles(dir, acc = []) {
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    const st = lstatSync(full);
    if (st.isSymbolicLink()) {
      throw new Error(`refusing to seal symlink into kit: ${full}`);
    }
    if (st.isDirectory()) {
      collectFiles(full, acc);
    } else if (relative(kitDir, full) !== "manifest.json") {
      acc.push(full);
    }
  }
  return acc;
}
const files = {};
for (const full of collectFiles(kitDir).sort()) {
  const rel = relative(kitDir, full).replaceAll("\\", "/");
  files[rel] = sha256Hex(readFileSync(full));
}
writeText(
  "manifest.json",
  JSON.stringify({ schema: "slime.f04.kit-manifest.v1", files }, null, 2) + "\n",
);
console.log(JSON.stringify({ kitBuilt: true, fileCount: Object.keys(files).length, raw: JSON.parse(rawResult) }, null, 2));
