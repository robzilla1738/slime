// Replay the archived Mac regressions without invoking a compiler or linker.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {existsSync, readFileSync} from "node:fs";
import {fileURLToPath} from "node:url";
import {gunzipSync} from "node:zlib";

const path = name => fileURLToPath(new URL(name, import.meta.url));
const bytes = name => readFileSync(path(name));
const read = name => JSON.parse(bytes(name));
const sha = data => createHash("sha256").update(data).digest("hex");
const driver = name => sha(bytes("../" + name));
const rows = name => gunzipSync(bytes(name)).toString().trimEnd().split("\n").map(JSON.parse);
const layoutCompiler = "0b78fffdfdf35e682bb1823bd62a4026a70961b1b4539701b7bee3ed28b96a7e";
const rustCompiler = "dbb41f6c929c060c594be25630ac290036d41aa676e8e4a170f88d23b4bbff3f";

function layoutReport(...args) {
  return JSON.parse(execFileSync(process.execPath, [path("../layout-report.mjs"), ...args]));
}

function checkLayouts() {
  const first = "mac-layout-smoke.jsonl.gz";
  const second = "mac-rust-layout-smoke.jsonl.gz";
  const baseline = rows(first);
  const repeat = rows(second);
  assert.equal(sha(gunzipSync(bytes(first))), "056191e9a3507aedf13254429f9308a862e6976c9b9f962af8310ffb0cc2eb14");
  assert.deepEqual(repeat[0], {...baseline[0], compiler:rustCompiler});
  assert.deepEqual(repeat.slice(1), baseline.slice(1));
  const smoke = layoutReport("--smoke", path(first));
  assert.equal(smoke.compiler, layoutCompiler);
  assert.equal(smoke.outcomes, "5735320b42980184ab6d7b182f8e6360903fdc4ff3e73c186d5b715d1a9607a6");
  assert.deepEqual([smoke.linked, smoke.diagnostics, smoke.interrupted, smoke.layoutChanges], [23, 3, 5, 16]);

  const report = "mac-layout.json";
  const logs = [0, 100, 200, 300].map(seed => `mac-layout-${seed}.jsonl.gz`);
  const files = [report, ...logs];
  if (!files.some(name => existsSync(path(name)))) return null;
  for (const name of files) assert(existsSync(path(name)), "Incomplete layout archive, missing " + name);
  const full = layoutReport(...logs.map(path));
  assert.deepEqual(full, read(report));
  assert.equal(full.compiler, layoutCompiler);
  assert.deepEqual(full.headers, smoke.headers);
  assert.deepEqual(full.objects, smoke.objects);
  assert.deepEqual(rows(logs[0]).slice(1, 27), baseline.slice(1, -1));
  assert.deepEqual([full.edits, full.baselines, full.linked, full.diagnostics, full.interrupted],
    [10000, 4, 8804, 1200, 2000]);
  return full.outcomes;
}

function checkNative() {
  const [header, ...history] = rows("mac-rust-native-smoke.jsonl.gz");
  const current = read("mac.json").at(-1);
  assert.deepEqual(header, {compiler:rustCompiler, platform:"darwin", arch:"arm64", start:0, count:25,
    client:current.client, driver:driver("native-edits.mjs"), fixture:driver("edits.mjs")});
  assert.deepEqual(history.pop(), {valid:23, rejected:3, interrupted:5, hits:6, object:current.object});
  assert.deepEqual(history, rows("mac-current-0.jsonl.gz").slice(1, 27));
  const reuse = read("mac-rust-native-reuse.json");
  assert.deepEqual(reuse, {...read("mac-reuse.json"), compiler:rustCompiler});
  assert.equal(reuse.driver, driver("native-reuse.py"));
  assert.equal(reuse.checks.length, 44);
  const publication = read("mac-rust-native-publication.json");
  assert.deepEqual(publication, {...read("mac-publish.json"), compiler_sha256:rustCompiler});
  assert.equal(publication.driver_sha256, driver("native-publication.py"));
  assert(publication.ok && publication.archive_reproduced && publication.journal_prefixes === 8);
  const members = ["Cargo.toml", "build.rs", "src/lib.rs"];
  assert.deepEqual(read("mac-rust-publication.json"), {
    ok:true, journal_prefixes:22, prefixes:{initial:10, replacement:12},
    invalid_journals:["damaged", "extra", "redirected"],
    protected_destinations:[...members, "src", "src symlink"], refused_targets:["c", "native"],
    legacy_upgrade:true, protected_legacy_members:members,
    receipt_sha256:"7b0bc2484539d985cbec54602a49be4b24f5131c738d8ae0a3413974bb980bd2",
    compiler_sha256:rustCompiler, driver_sha256:driver("rust-publication.py"),
  });
}

function checkBuilds() {
  const result = read("mac-rust-build.json");
  assert.equal(result.compiler, rustCompiler);
  assert.equal(result.driver, driver("rust-build.py"));
  const original = bytes("../../../../examples/cartridge_demo/src/main.slime").toString();
  const edited = original.replace("let mid = (a + b) * 0.5", "let mid = (a + b) * 0.25");
  assert.notEqual(original, edited);
  const stages = ["restore", "repeat", "body", "repeat_body"];
  assert.equal(result.rounds, 6);
  assert.equal(result.pairs.length, 7 * stages.length);
  const receipts = new Map();
  for (const [index, pair] of result.pairs.entries()) {
    const stage = stages[index % stages.length];
    const changed = stage.endsWith("body");
    assert.equal(pair.round, Math.floor(index / stages.length));
    assert.equal(pair.stage, stage);
    assert.equal(pair.source, sha(changed ? edited : original));
    assert.equal(pair.expected, changed ? "1 0.75 5" : "2 1.5 5");
    const modes = ["fresh", "reuse"];
    if ((pair.round + index) % 2) modes.reverse();
    assert.deepEqual(Object.keys(pair).slice(-2), modes);
    for (const mode of modes) {
      const sample = pair[mode];
      for (const ns of [sample.slime_ns, sample.cargo_ns]) assert(Number.isSafeInteger(ns) && ns > 0);
      assert.equal(sample.total_ns, sample.slime_ns + sample.cargo_ns);
      assert.equal(sample.basis, mode === "reuse" && stage.startsWith("repeat") ? "mir" : null);
      assert.match(sample.receipt, /^[a-f0-9]{64}$/);
      if (!receipts.has(pair.source)) receipts.set(pair.source, sample.receipt);
      assert.equal(sample.receipt, receipts.get(pair.source));
    }
  }
  assert.equal(new Set(receipts.values()).size, 2);
  for (const stage of stages) {
    const measured = result.pairs.filter(pair => pair.stage === stage && pair.round > 0);
    for (const mode of ["fresh", "reuse"]) {
      for (const key of ["slime", "cargo", "total"]) {
        const ns = measured.map(pair => pair[mode][key + "_ns"]).sort((a, b) => a - b);
        assert.equal(result.median_ms[stage][mode][key], (ns[2] + ns[3]) / 2e6);
      }
    }
  }
  assert.equal(sha(bytes("mac-rust-build.json")), "8680c09e18b06a9551367795c66f936068d551f32df0ff5c579f33f2b3d2c7b7");
  return result.pairs.length;
}

checkNative();
console.log(JSON.stringify({buildPairs:checkBuilds(), layoutSmokeRuns:2, fullOutcomes:checkLayouts()}));
