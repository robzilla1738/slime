#!/usr/bin/env node
/**
 * Automated verification for Ticket 25 (Stage 1 of Issue #8).
 * Proves:
 *  1. vm, jit, native emit byte-identical scene JSON for all asset generators.
 *  2. tools/inspect_asset.mjs catches invalid data, seeded gap, flipped face,
 *     and intermediate-frame moving-part collision.
 *  3. Three different project rule sets run against the SAME unchanged mesh pair
 *     produce identical geometry/measurements and exit 0 / 1 / 0 per rule set.
 *  4. Shared code (`packages/asset_3d`, `tools/inspect_asset.mjs`) stays domain-neutral.
 */

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const slime = path.resolve(process.argv[2] ?? "target/release/slime");
const root = path.resolve(".");
const inspector = path.join(root, "tools/inspect_asset.mjs");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "slime_asset3d_"));

function runInspect(args) {
  return spawnSync("node", [inspector, ...args], { cwd: root, encoding: "utf8" });
}

function readJson(p) {
  return JSON.parse(fs.readFileSync(p, "utf8"));
}

try {
  // 1. Domain neutrality check on shared package and inspector tool
  const forbidden = /\b(hinge|hinged|lid|cable|hand|staff|anatomy|finger|digit|aesthetic)\b/i;
  for (const rel of ["packages/asset_3d/src/lib.slime", "tools/inspect_asset.mjs"]) {
    const src = fs.readFileSync(path.join(root, rel), "utf8");
    const match = src.match(forbidden);
    assert.equal(match, null, `domain-specific word '${match?.[0]}' leaked into ${rel}`);
  }
  console.log("[OK] domain-neutrality audit");

  // 1b. Shared library package check and unit tests (vm + jit)
  execFileSync(slime, ["check", "packages/asset_3d"], { cwd: root, stdio: "inherit" });
  execFileSync(slime, ["test", "packages/asset_3d", "--backend", "vm"], { cwd: root, stdio: "inherit" });
  execFileSync(slime, ["test", "packages/asset_3d", "--backend", "jit"], { cwd: root, stdio: "inherit" });
  console.log("[OK] packages/asset_3d check + unit tests (vm, jit)");

  // 2. 3-backend parity (vm, jit, native) for all generators + defects
  const cases = [
    ["bench/asset_3d/hinged_box", "main"],
    ["bench/asset_3d/hinged_box", "emit_gap"],
    ["bench/asset_3d/hinged_box", "emit_flipped_face"],
    ["bench/asset_3d/hinged_box", "emit_collision"],
    ["bench/asset_3d/cable", "main"],
    ["bench/asset_3d/cable", "emit_gap"],
    ["bench/asset_3d/cable", "emit_flipped_face"],
    ["bench/asset_3d/cable", "emit_collision"],
    ["bench/asset_3d/separation_pair", "main"],
  ];
  for (const [pkg, fnName] of cases) {
    const outs = {};
    for (const backend of ["vm", "jit", "native"]) {
      const args = ["run", pkg, "--backend", backend];
      if (fnName !== "main") args.push("--fn", fnName);
      outs[backend] = execFileSync(slime, args, { cwd: root, encoding: "utf8", maxBuffer: 32 * 1024 * 1024 });
      JSON.parse(outs[backend].trim());
    }
    assert.equal(outs.vm, outs.jit, `${pkg}:${fnName} vm vs jit mismatch`);
    assert.equal(outs.vm, outs.native, `${pkg}:${fnName} vm vs native mismatch`);
  }
  console.log("[OK] 3-backend parity across all 9 generator entries");

  // 3. Invalid input detection (Layer 1)
  const badScenePath = path.join(tmp, "bad_index.json");
  fs.writeFileSync(badScenePath, JSON.stringify({
    schema: "slime.asset_scene.v1",
    name: "bad",
    units: "mm",
    frame_count: 1,
    parts: [{ id: "p0", indexed: true, positions: [[0, 0, 0], [1, 0, 0], [0, 1, 0]], indices: [0, 1, 9] }],
    metrics: [],
  }));
  const badOut = path.join(tmp, "bad_out");
  const badRes = runInspect(["--input", badScenePath, "--out", badOut]);
  assert.equal(badRes.status, 2);
  assert.equal(readJson(path.join(badOut, "report.json")).status, "invalid_input");
  console.log("[OK] Layer 1 invalid-input rejection (exit 2)");

  // 4. Hinged box clean + seeded defects (gap, flipped face, intermediate-frame collision)
  const hbCleanOut = path.join(tmp, "hb_clean");
  const hbClean = runInspect([
    "--case", "hinged_box", "--slime", slime, "--backend", "native",
    "--rules", "bench/asset_3d/hinged_box/rules/strict.json",
    "--cameras", "bench/asset_3d/hinged_box/cameras.json",
    "--out", hbCleanOut,
  ]);
  assert.equal(hbClean.status, 0, hbClean.stderr + hbClean.stdout);
  assert.equal(readJson(path.join(hbCleanOut, "report.json")).status, "pass");
  assert.ok(fs.existsSync(path.join(hbCleanOut, "iso.svg")));
  assert.ok(fs.existsSync(path.join(hbCleanOut, "cam_hero.svg")));

  const hbGapOut = path.join(tmp, "hb_gap");
  const hbGap = runInspect([
    "--case", "hinged_box", "--variant", "emit_gap", "--slime", slime, "--backend", "native",
    "--rules", "bench/asset_3d/hinged_box/rules/strict.json", "--out", hbGapOut,
  ]);
  assert.equal(hbGap.status, 1);
  const hbGapRep = readJson(path.join(hbGapOut, "report.json"));
  assert.ok(hbGapRep.rule_results.some((r) => r.rule_id === "hb-lid-hinge-gap" && r.status === "fail" && r.measured > 10));
  assert.ok(fs.existsSync(path.join(hbGapOut, "closeup.svg")));

  const hbFlipOut = path.join(tmp, "hb_flip");
  const hbFlip = runInspect([
    "--case", "hinged_box", "--variant", "emit_flipped_face", "--slime", slime, "--backend", "native",
    "--rules", "bench/asset_3d/hinged_box/rules/strict.json", "--out", hbFlipOut,
  ]);
  assert.equal(hbFlip.status, 1);
  const hbFlipRep = readJson(path.join(hbFlipOut, "report.json"));
  assert.ok(hbFlipRep.rule_results.some((r) => r.rule_id === "hb-winding" && r.status === "fail" && r.flipped_triangles.includes(0)));

  const hbColOut = path.join(tmp, "hb_col");
  const hbCol = runInspect([
    "--case", "hinged_box", "--variant", "emit_collision", "--slime", slime, "--backend", "native",
    "--rules", "bench/asset_3d/hinged_box/rules/strict.json", "--out", hbColOut,
  ]);
  assert.equal(hbCol.status, 1);
  const hbColRep = readJson(path.join(hbColOut, "report.json"));
  assert.ok(hbColRep.rule_results.some((r) => r.rule_id === "hb-lid-front-clearance" && r.status === "fail" && r.frame === 2 && r.intersects));
  console.log("[OK] hinged_box clean pass + gap/flipped-face/frame-2-collision caught");

  // 5. Cable clean + seeded defects
  const cbCleanOut = path.join(tmp, "cb_clean");
  const cbClean = runInspect([
    "--case", "cable", "--slime", slime, "--backend", "native",
    "--rules", "bench/asset_3d/cable/rules/strict.json", "--out", cbCleanOut,
  ]);
  assert.equal(cbClean.status, 0, cbClean.stderr + cbClean.stdout);

  const cbGap = runInspect([
    "--case", "cable", "--variant", "emit_gap", "--slime", slime, "--backend", "native",
    "--rules", "bench/asset_3d/cable/rules/strict.json", "--out", path.join(tmp, "cb_gap"),
  ]);
  assert.equal(cbGap.status, 1);
  assert.ok(readJson(path.join(tmp, "cb_gap/report.json")).rule_results.some((r) => r.rule_id === "cable-anchor-b-gap" && r.status === "fail"));

  const cbFlip = runInspect([
    "--case", "cable", "--variant", "emit_flipped_face", "--slime", slime, "--backend", "native",
    "--rules", "bench/asset_3d/cable/rules/strict.json", "--out", path.join(tmp, "cb_flip"),
  ]);
  assert.equal(cbFlip.status, 1);
  assert.ok(readJson(path.join(tmp, "cb_flip/report.json")).rule_results.some((r) => r.rule_id === "cable-winding" && r.status === "fail" && r.flipped_triangles.includes(2)));

  const cbCol = runInspect([
    "--case", "cable", "--variant", "emit_collision", "--slime", slime, "--backend", "native",
    "--rules", "bench/asset_3d/cable/rules/strict.json", "--out", path.join(tmp, "cb_col"),
  ]);
  assert.equal(cbCol.status, 1);
  assert.ok(readJson(path.join(tmp, "cb_col/report.json")).rule_results.some((r) => r.rule_id === "cable-obstacle-clearance" && r.status === "fail" && r.intersects));
  console.log("[OK] cable clean pass + gap/flipped-face/collision caught");

  // 6. Three different rule sets against the SAME unchanged mesh pair
  const pairScene = path.join(tmp, "pair.json");
  fs.writeFileSync(pairScene, execFileSync(slime, ["run", "bench/asset_3d/separation_pair", "--backend", "native"], { cwd: root, encoding: "utf8" }));

  const rNone = runInspect(["--input", pairScene, "--rules", "bench/asset_3d/separation_pair/rules/no_rule.json", "--out", path.join(tmp, "sep_none")]);
  const rClear = runInspect(["--input", pairScene, "--rules", "bench/asset_3d/separation_pair/rules/require_clearance.json", "--out", path.join(tmp, "sep_clear")]);
  const rAllow = runInspect(["--input", pairScene, "--rules", "bench/asset_3d/separation_pair/rules/allow_overlap.json", "--out", path.join(tmp, "sep_allow")]);

  const repNone = readJson(path.join(tmp, "sep_none/report.json"));
  const repClear = readJson(path.join(tmp, "sep_clear/report.json"));
  const repAllow = readJson(path.join(tmp, "sep_allow/report.json"));

  assert.equal(rNone.status, 0);
  assert.equal(repNone.status, "measured");
  assert.equal(repNone.measurements.pairs[0].intersects, true);

  assert.equal(rClear.status, 1);
  assert.equal(repClear.status, "rule_failed");
  assert.equal(repClear.rule_results[0].rule_id, "pair-clearance");

  assert.equal(rAllow.status, 0);
  assert.equal(repAllow.status, "pass");
  assert.equal(repAllow.rule_results[0].status, "allowed");

  assert.equal(repNone.geometry_sha256, repClear.geometry_sha256);
  assert.equal(repNone.geometry_sha256, repAllow.geometry_sha256);
  assert.deepEqual(repNone.measurements, repClear.measurements);
  assert.deepEqual(repNone.measurements, repAllow.measurements);
  console.log("[OK] separation proof: 3 rule sets on identical geometry (0/1/0, same SHA-256)");

  // 7. Unavailable target in no_degenerate_faces must report incomplete (exit 1), never pass
  const missingRules = path.join(tmp, "missing_degen.json");
  fs.writeFileSync(missingRules, JSON.stringify({
    project: "missing-target",
    rules: [{ id: "degen-missing", kind: "no_degenerate_faces", part: "nonexistent_part" }],
  }));
  const missingOut = path.join(tmp, "missing_out");
  const missingRes = runInspect(["--input", pairScene, "--rules", missingRules, "--out", missingOut]);
  assert.equal(missingRes.status, 1);
  const missingRep = readJson(path.join(missingOut, "report.json"));
  assert.equal(missingRep.status, "incomplete");
  assert.equal(missingRep.rule_results[0].status, "incomplete");
  console.log("[OK] missing target in no_degenerate_faces reports incomplete (exit 1)");
} finally {
  fs.rmSync(tmp, { recursive: true, force: true });
}
