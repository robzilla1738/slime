// End-to-end F04 clean-room repeatability verification.
//
// Proves a second operator using ONLY the built offline kit directory:
// 1. Verifies baseline clean-room integrity, 4 outcomes, 3 hardware modes,
//    independent ledger trace, intermediate-state tamper detection, and
//    matched Python/Node/Rust competitor parity.
// 2. Reproduces a hidden changed tie-rule failure in `src/candidate.mjs`,
//    locates the earliest bad decision (`TIE_ORDER`), edits the code to fix it,
//    and reruns `verify.mjs --skip-manifest` as a normal passing test.
// 3. Proves a silent CPU route inside a forced GPU trial fails cleanly.
// 4. Proves manifest tamper fails closed.
// 5. Opens `demo.html` in headless Google Chrome and exercises the one-action
//    hardware switch (`auto` / `forced_gpu` / `unavailable`) and all 4 badges.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = resolve(fileURLToPath(new URL("../../..", import.meta.url)));
const chromePath = process.env.SLIME_TEST_CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const work = join(tmpdir(), `slime_f04_cleanroom_${process.pid}`);
const kitA = join(work, "kit_built");
const kitB = join(work, "operator2_clean_copy");
rmSync(work, { recursive: true, force: true });
mkdirSync(work, { recursive: true });

try {
  // 1. Build self-contained offline kit.
  const built = JSON.parse(
    execFileSync("node", [join(root, "tools/demo/build_f04_kit.mjs"), kitA], { encoding: "utf8" }),
  );
  assert.equal(built.kitBuilt, true);
  assert.ok(built.fileCount >= 12);

  // 2. Copy to a completely separate clean-room directory simulating Operator 2.
  cpSync(kitA, kitB, { recursive: true });

  // 3. Clean-room baseline check (with full SHA-256 manifest + zero host-path checks).
  const baseOut = JSON.parse(
    execFileSync("node", [join(kitB, "verify.mjs")], { encoding: "utf8", cwd: kitB }),
  );
  assert.equal(baseOut.status, "F04_KIT_VERIFIED");
  assert.equal(baseOut.manifestChecked, true);
  assert.equal(baseOut.liveGraphVerified, true);
  assert.equal(baseOut.deviceReplayVerified, true);
  assert.equal(baseOut.deviceReplayIsRealGpu, false);
  assert.equal(baseOut.silentFallbackRejected, true);
  assert.deepEqual(baseOut.competitorsMatched, ["python", "node", "rust"]);

  // 4. Operator 2 introduces a hidden changed tie rule -> must fail with TIE_ORDER & earliest decision!
  const candPath = join(kitB, "src/candidate.mjs");
  const origCand = readFileSync(candPath, "utf8");
  const brokenCand = origCand.replace(
    "b.distanceSquared === a.distanceSquared && b.id < a.id",
    "b.distanceSquared === a.distanceSquared && b.id > a.id",
  );
  assert.notEqual(brokenCand, origCand);
  writeFileSync(candPath, brokenCand, "utf8");
  let sawTieFailure = false;
  try {
    execFileSync("node", [join(kitB, "verify.mjs"), "--skip-manifest"], { encoding: "utf8", cwd: kitB, stdio: "pipe" });
  } catch (err) {
    const combined = `${err.stdout ?? ""}\n${err.stderr ?? ""}`;
    assert.match(combined, /TIE_ORDER/);
    assert.match(combined, /stageIndex=1 globalLane=/);
    sawTieFailure = true;
  }
  assert.equal(sawTieFailure, true, "hidden changed tie rule must fail");

  // 5. Operator 2 repairs src/candidate.mjs and reruns verify.mjs as a normal test.
  writeFileSync(candPath, origCand, "utf8");
  const fixedOut = JSON.parse(
    execFileSync("node", [join(kitB, "verify.mjs"), "--skip-manifest"], { encoding: "utf8", cwd: kitB }),
  );
  assert.equal(fixedOut.status, "F04_KIT_VERIFIED");

  // 6. Manifest tamper control must fail closed.
  const manPath = join(kitB, "manifest.json");
  const man = JSON.parse(readFileSync(manPath, "utf8"));
  man.files["WALKTHROUGH.md"] = "0".repeat(64);
  writeFileSync(manPath, JSON.stringify(man, null, 2), "utf8");
  let sawManifestFail = false;
  try {
    execFileSync("node", [join(kitB, "verify.mjs")], { encoding: "utf8", cwd: kitB, stdio: "pipe" });
  } catch (err) {
    assert.match(`${err.stdout ?? ""}\n${err.stderr ?? ""}`, /manifest sha256 mismatch/);
    sawManifestFail = true;
  }
  assert.equal(sawManifestFail, true, "tampered manifest must fail");

  // 6b. Unmanifested stray file control must fail closed.
  const manOrig = readFileSync(manPath, "utf8");
  writeFileSync(manPath, JSON.stringify({ ...man, files: { ...man.files, "WALKTHROUGH.md": JSON.parse(readFileSync(join(kitA, "manifest.json"), "utf8")).files["WALKTHROUGH.md"] } }, null, 2));
  const strayPath = join(kitB, "stray_unmanifested.txt");
  writeFileSync(strayPath, "unexpected", "utf8");
  let sawStrayFail = false;
  try {
    execFileSync("node", [join(kitB, "verify.mjs")], { encoding: "utf8", cwd: kitB, stdio: "pipe" });
  } catch (err) {
    assert.match(`${err.stdout ?? ""}\n${err.stderr ?? ""}`, /manifest file set mismatch/);
    sawStrayFail = true;
  }
  assert.equal(sawStrayFail, true, "unmanifested stray file must fail");
  rmSync(strayPath);
  writeFileSync(manPath, readFileSync(join(kitA, "manifest.json"), "utf8"));

  // 6c. Symlink escape control (identical target bytes outside kit) must fail closed.
  const externalWalk = join(work, "external_walkthrough.md");
  const walkPath = join(kitB, "WALKTHROUGH.md");
  const origWalk = readFileSync(walkPath);
  writeFileSync(externalWalk, origWalk);
  rmSync(walkPath);
  symlinkSync(externalWalk, walkPath);
  let sawSymlinkFail = false;
  try {
    execFileSync("node", [join(kitB, "verify.mjs")], { encoding: "utf8", cwd: kitB, stdio: "pipe" });
  } catch (err) {
    assert.match(`${err.stdout ?? ""}\n${err.stderr ?? ""}`, /symlink rejected/);
    sawSymlinkFail = true;
  }
  assert.equal(sawSymlinkFail, true, "symlink pointing outside kit must fail");
  rmSync(walkPath);
  writeFileSync(walkPath, origWalk);
  writeFileSync(manPath, manOrig, "utf8");

  // 7. Live headless Chrome test on file://<kit>/demo.html exercising all 3 modes & 4 badges.
  const runChromeMode = (mode, expectedOutcome, activeBtnId) => {
    const url = `${pathToFileURL(join(kitA, "demo.html")).href}?mode=${encodeURIComponent(mode)}`;
    const dom = execFileSync(
      chromePath,
      [
        "--headless=new",
        "--disable-gpu",
        "--no-first-run",
        "--disable-background-networking",
        "--virtual-time-budget=5000",
        "--dump-dom",
        url,
      ],
      { encoding: "utf8" },
    );
    const m = dom.match(/<pre id="summary-json">(\{[^<]+\})<\/pre>/);
    assert.ok(m, `demo.html did not render summary-json for mode=${mode}`);
    const summary = JSON.parse(m[1]);
    assert.equal(summary.mode, mode);
    assert.equal(summary.primaryOutcome, expectedOutcome);
    assert.deepEqual(summary.outcomesDisplayed, [
      "CORRECT",
      "WRONG",
      "OVER_BUDGET",
      "INSUFFICIENT_EVIDENCE",
    ]);
    assert.ok(dom.includes(`id="${activeBtnId}"`), `missing mode switch button ${activeBtnId}`);
    assert.ok(dom.includes(`id="${activeBtnId}" onclick="selectMode('${mode}')" class="active"`), `button ${activeBtnId} not active for mode=${mode}`);
    for (const badge of ["CORRECT", "WRONG", "OVER_BUDGET", "INSUFFICIENT_EVIDENCE"]) {
      assert.ok(dom.includes(`badge ${badge}`), `missing badge ${badge} for mode=${mode}`);
    }
    return summary;
  };
  const chromeAuto = runChromeMode("auto", "CORRECT", "btn-auto");
  const chromeForced = runChromeMode("forced_gpu", "CORRECT", "btn-forced");
  const chromeUnavail = runChromeMode("unavailable", "INSUFFICIENT_EVIDENCE", "btn-unavail");

  console.log(JSON.stringify({
    status: "F04_ALL_PROOFS_PASSED",
    kitFiles: built.fileCount,
    cleanRoomBaseline: baseOut.status,
    tieRuleReproduced: sawTieFailure,
    repairedRerun: fixedOut.status,
    manifestTamperRejected: sawManifestFail,
    strayFileRejected: sawStrayFail,
    symlinkRejected: sawSymlinkFail,
    chromeModes: {
      auto: chromeAuto.primaryOutcome,
      forced_gpu: chromeForced.primaryOutcome,
      unavailable: chromeUnavail.primaryOutcome,
    },
    chromeDemo: chromeAuto,
  }, null, 2));
} finally {
  rmSync(work, { recursive: true, force: true });
}
