// Blind adversarial review test for Order F04 (PR #550, reviewer helium-birch).
// Written strictly before reading bench/v010/f04/verify_f04.mjs.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../../..");
const HOST_PATH_RE = /\/Users\/[A-Za-z0-9._-]+|\/home\/[A-Za-z0-9._-]+|[A-Za-z]:\\Users\\[A-Za-z0-9._-]+/i;

function copyDir(src, dst) {
  fs.cpSync(src, dst, { recursive: true, dereference: false });
}

let passed = 0;
let failed = 0;
async function check(name, fn) {
  try {
    await fn();
    console.log(`PASS ${name}`);
    passed++;
  } catch (err) {
    console.error(`FAIL ${name}: ${err?.message ?? err}`);
    failed++;
  }
}

const work = fs.mkdtempSync(path.join(os.tmpdir(), "f04-birch-"));
const kitSrc = path.join(work, "kit");
try {
  execFileSync("node", [path.join(ROOT, "tools/demo/build_f04_kit.mjs"), kitSrc], { stdio: "pipe" });

  await check("clean-room copy verifies standalone with zero host paths and zero external URLs", () => {
    const clean = path.join(work, "clean");
    copyDir(kitSrc, clean);
    const out = execFileSync("node", ["verify.mjs"], { cwd: clean, encoding: "utf8" });
    const parsed = JSON.parse(out);
    assert.equal(parsed.status, "F04_KIT_VERIFIED");
    assert.equal(parsed.manifestChecked, true);
    assert.equal(parsed.deviceReplayIsRealGpu, false);

    // Check every kit file for concrete host paths and demo.html for external URLs
    const manifest = JSON.parse(fs.readFileSync(path.join(clean, "manifest.json"), "utf8"));
    for (const rel of Object.keys(manifest.files)) {
      const txt = fs.readFileSync(path.join(clean, rel), "utf8");
      assert.equal(HOST_PATH_RE.test(txt), false, `host path found in ${rel}`);
    }
    const demoHtml = fs.readFileSync(path.join(clean, "demo.html"), "utf8");
    assert.equal(/https?:\/\/|fetch\(|XMLHttpRequest|WebSocket/i.test(demoHtml), false, "network ref in demo.html");
  });

  await check("manifest rejects 1-byte mutation, deletion, stray file, traversal key, and corrupt JSON", () => {
    const expectFail = (setup, label) => {
      const dir = path.join(work, `tamper-${label}`);
      copyDir(kitSrc, dir);
      setup(dir);
      assert.throws(() => execFileSync("node", ["verify.mjs"], { cwd: dir, stdio: "pipe" }), `${label} must fail`);
    };

    expectFail((d) => {
      const p = path.join(d, "WALKTHROUGH.md");
      fs.writeFileSync(p, fs.readFileSync(p, "utf8") + " ");
    }, "flip");
    expectFail((d) => fs.rmSync(path.join(d, "raw/fixture.json")), "delete");
    expectFail((d) => fs.writeFileSync(path.join(d, "stray.txt"), "extra"), "stray");
    expectFail((d) => {
      const mp = path.join(d, "manifest.json");
      const m = JSON.parse(fs.readFileSync(mp, "utf8"));
      m.files["../escape"] = "0".repeat(64);
      fs.writeFileSync(mp, JSON.stringify(m));
    }, "traversal");
    expectFail((d) => fs.writeFileSync(path.join(d, "manifest.json"), "{broken"), "badjson");
  });

  await check("manifest rejects symlink replacing sealed file even with identical content", () => {
    const dir = path.join(work, "tamper-symlink");
    copyDir(kitSrc, dir);
    const target = path.join(work, "external-walkthrough.md");
    fs.copyFileSync(path.join(dir, "WALKTHROUGH.md"), target);
    fs.rmSync(path.join(dir, "WALKTHROUGH.md"));
    fs.symlinkSync(target, path.join(dir, "WALKTHROUGH.md"));
    assert.throws(
      () => execFileSync("node", ["verify.mjs"], { cwd: dir, stdio: "pipe" }),
      "symlink in kit must fail closed",
    );
  });

  await check("candidate tie-rule flip fails with TIE_ORDER and hardware modes fail closed", async () => {
    const dir = path.join(work, "tie-flip");
    copyDir(kitSrc, dir);
    const cp = path.join(dir, "src/candidate.mjs");
    const orig = fs.readFileSync(cp, "utf8");
    const flipped = orig.replace("b.distanceSquared === a.distanceSquared && b.id < a.id", "b.distanceSquared === a.distanceSquared && b.id > a.id");
    assert.notEqual(flipped, orig);
    assert.ok(flipped.includes("return b.distanceSquared < a.distanceSquared ||\n    (b.distanceSquared === a.distanceSquared && b.id > a.id);"));
    fs.writeFileSync(cp, flipped);
    assert.throws(
      () => execFileSync("node", ["verify.mjs", "--skip-manifest"], { cwd: dir, stdio: "pipe" }),
      (err) => String(err.stderr ?? "").includes("TIE_ORDER") || String(err.stdout ?? "").includes("TIE_ORDER"),
    );

    const mod = await import(pathToFileURL(path.join(kitSrc, "src/candidate.mjs")).href);
    const fix = JSON.parse(fs.readFileSync(path.join(kitSrc, "raw/fixture.json"), "utf8"));
    const locs = fix.tie_case.snapshot.locations;
    const q = fix.tie_case.query;
    assert.throws(() => mod.runTrial(locs, q, { hardwareMode: "bogus" }));
    assert.equal(mod.runTrial(locs, q, { hardwareMode: "forced_gpu", gpuAvailable: false }).outcome, "insufficient_evidence");
    assert.equal(mod.runTrial(locs, q, { hardwareMode: "forced_gpu", simulatedReportedBackend: "cpu_scalar" }).outcome, "wrong");
    assert.throws(() => mod.runTrial(locs, q, { maxGpuBufferBytes: Number.NaN }));
  });

  await check("device_replay_sample honestly reports isRealGpu=false and competitors match", () => {
    const rs = fs.readFileSync(path.join(kitSrc, "competitors/rust/main.rs"), "utf8");
    assert.ok(rs.includes("#![forbid(unsafe_code)]"), "missing #![forbid(unsafe_code)] in rust competitor");
    const fix = JSON.parse(fs.readFileSync(path.join(kitSrc, "raw/fixture.json"), "utf8"));
    const pyOut = JSON.parse(execFileSync("python3", ["-B", path.join(kitSrc, "competitors/python/main.py"), path.join(kitSrc, "raw/fixture.json")], { encoding: "utf8" }));
    const nodeOut = JSON.parse(execFileSync("node", [path.join(kitSrc, "competitors/node/main.mjs"), path.join(kitSrc, "raw/fixture.json")], { encoding: "utf8" }));
    assert.deepEqual(pyOut.tie_case.ids, fix.tie_case.expected_ids);
    assert.deepEqual(nodeOut.tie_case.ids, fix.tie_case.expected_ids);
    assert.deepEqual(pyOut.seed17.dists, fix.seed17.expected_dists);
    assert.deepEqual(nodeOut.seed17.dists, fix.seed17.expected_dists);
    const sample = JSON.parse(fs.readFileSync(path.join(kitSrc, "raw/device_replay_sample.json"), "utf8"));
    assert.equal(sample.record.backend.kind, "cpu_oracle");
    assert.equal(sample.record.backend.device_class, "CPU");
  });
} finally {
  fs.rmSync(work, { recursive: true, force: true });
}

console.log(`BIRCH_F04_RESULT passed=${passed} failed=${failed}`);
if (failed > 0) process.exit(1);
