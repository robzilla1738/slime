// Verify saved output from tools/dist/package_toolchain.sh --verify-preview.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";

const sha256 = /^[0-9a-f]{64}$/;
const planCases = [
  ["cold", 0, 0], ["comment", 2, 0], ["mutation", 1, 1],
  ["moved failure", 1, 1], ["restore", 1, 0], ["seed", 0, 0],
  ["filter", 0, 0], ["lost cache", 0, 0], ["table cold", 0, 0],
  ["table warm", 2, 0], ["table callback", 1, 1], ["table restored", 1, 0],
  ["table callee", 1, 1], ["empty", 0, 0], ["restore removed suite", 0, 0],
];

function one(rows, label) {
  assert.equal(rows.length, 1, "expected exactly one " + label);
  return rows[0];
}

function verify(file) {
  const lines = readFileSync(file, "utf8").trimEnd().split(/\r?\n/);
  const records = lines.filter(line => line.startsWith("{")).map(JSON.parse);
  const record = key => one(records.filter(row => Object.hasOwn(row, key)), key + " record");
  const match = pattern => one(
    lines.map((line, index) => ({captures: pattern.exec(line), index})).filter(row => row.captures),
    pattern.toString(),
  );

  const host = record("installed_sha256");
  const platform = {darwin: "macos", linux: "linux"}[host.platform];
  const arch = {arm64: "arm64", x64: "x86_64"}[host.arch];
  assert(platform && arch, "unsupported preview host");
  assert.match(host.version, /^slime \d+\.\d+\.\d+(?:[+-][A-Za-z0-9.+-]+)?$/);
  const version = host.version.slice("slime ".length);
  assert.equal(match(/^slime (\S+)$/).captures[1], version, "installed reported version");
  assert.match(host.node, /^v\d+\.\d+\.\d+/);
  assert.match(host.rustc, /^rustc \d+\.\d+\.\d+/);
  assert.match(host.clang, /\bclang version \d/);
  assert.match(host.llvm, /\bLLVM version \d/);
  for (const key of ["build_sha256", "installed_sha256", "files_sha256", "archive_sha256"]) {
    assert.match(host[key], sha256, key);
  }
  const [, artifact, archiveBytes] = match(/^PACKAGED: (\S+\.tar\.gz) \((\d+) bytes, [\d.]+ MiB\)$/).captures;
  assert.equal(artifact, `slime-${version}-${platform}-${arch}.tar.gz`);
  assert.equal(Number(archiveBytes), host.archive_bytes, "archive size differs");
  assert(host.archive_bytes > 0 && host.archive_bytes < 15 * 1024 ** 2, "archive size budget");

  const currentPreview = version !== "0.5.0" && version !== "0.0.6";
  const installedTests = ["iso add", "particle step"];
  if (currentPreview) installedTests.push("full point excluded and ties prefer lower IDs");
  const summaries = installedTests.map(name => {
    const {index} = match(new RegExp(`^test ${name} \\.\\.\\. ok \\(\\d+(?:\\.\\d+)? ms\\)$`));
    assert.match(lines[index + 1], /^test result: 1 passed; 0 failed \(\d+(?:\.\d+)? ms\)$/, name);
    return index + 1;
  });
  assert.deepEqual(lines.flatMap((line, i) => line.startsWith("test result: 1 passed;") ? [i] : []),
    summaries, "extracted toolchain test order and counts");
  if (currentPreview) {
    const files = [
      "manifest.json", "wgsl", "wasm", "compute.mjs", "compute.d.mts",
      "compute.auto.mjs", "compute.auto.d.mts", "compute.workers.mjs",
      "compute.workers.d.mts", "compute.worker.mjs", "wasm.sym",
    ].map(suffix => "  dist/particles." + suffix);
    const {index} = match(/^Built 11 artifact\(s\) \(release\):$/);
    assert.deepEqual(lines.slice(index + 1, index + 1 + files.length).sort(), files.sort(),
      "incomplete installed compute artifacts");
    assert.equal(lines.filter(line => line.startsWith("  dist/particles.")).length, files.length);
    match(/^ISOLATED_DISPATCH: PASS$/);
    match(/^broken: fail — durable mismatch at points\.7\.version after reserve:/);
    match(/^snapshot used 32 handle opens \(limit 30\)$/);
    match(/^fixed used 30 handle opens \(limit 30\)$/);
  } else {
    match(/^Built 6 artifact\(s\) \(release\):$/);
  }
  match(/^  dist\/particles\.compute\.mjs$/);
  match(/^Artifact: dist\/particles\.wasm \(wasm\)$/);
  const asset = record("raw_bytes");
  assert.equal(asset.schema_version, 1);
  assert.equal(asset.kind, "asset");
  assert.equal(asset.passed, true);
  assert.match(asset.compressor, /\S/);
  for (const [key, label] of [["raw_bytes", "Raw"], ["gzip_bytes", "Gzip"]]) {
    const [, bytes] = match(new RegExp(`^  ${label} size: +([0-9]+) B `)).captures;
    assert(Number(bytes) > 0, label + " particle size");
    assert.equal(asset[key], Number(bytes), label + " size differs");
  }
  const compute = match(/^ISOLATED_COMPUTE: PASS$/).index;
  const preview = match(/^ISOLATED_PREVIEW: PASS$/).index;
  match(/^ISOLATED_VERIFY: PASS$/);
  assert(compute < preview && lines.at(-1) === "ISOLATED_VERIFY: PASS", "incomplete preview run");

  const plan = records.filter(row => Object.hasOwn(row, "mode"));
  assert.deepEqual(plan.map(({mode, name, hits, failed}) => [mode, name, hits, failed]),
    ["--plan", "--reuse"].flatMap(mode => planCases.map(row => [mode, ...row])),
    "planner scenario order, predicted hits and failures");
  for (const {wall, full} of plan) {
    assert(Number.isFinite(wall) && wall >= 0 && Number.isFinite(full) && full >= 0, "planner times");
  }
  const {projects, slots, evicted} = record("projects");
  assert.equal(projects, 65);
  assert(Number.isSafeInteger(slots) && slots >= 1 && slots <= 64, "cache slot count");
  assert(Number.isSafeInteger(evicted) && evicted >= projects - slots && evicted <= projects, "cache eviction count");

  const editions = record("mappedWarnings");
  assert.deepEqual(editions, {
    checks: 10, mappedWarnings: 12, warmControls: 12, staleAssertions: 5, jit: 2, mcp: 4, watch: 2,
  });
  const replay = record("unchecked999");
  assert.deepEqual(replay, {
    original: "still_broken", unchecked999: "no_longer_traps", checked999: "still_broken",
    guarded: "fixed_for_case", frozenAssertion: true, changedExpectationRejected: true,
    offlineTests: 5, serde: ["vm", "jit", "native"],
  });
  const {compiler_sha256, public_pin_sha256, ...w7} = record("revert_matches");
  assert.equal(compiler_sha256, host.installed_sha256, "W7 ran a different compiler");
  assert.match(public_pin_sha256, sha256, "W7 public fixture identity");
  assert.deepEqual(w7, {
    check: "w7_private_fault", project: "lens_cli_with_lens_core", added_lines: 1000,
    linked_consumers: 3, vm_tests: 12, expected_failures: 1, stale_consumer_rejected: true,
    repaired_digest: "12706675174777654052", fault_digest: "3975378887846660707", revert_matches: true,
  });

  const chrome = match(/^test dsp_cartridge_builds_and_verifies_web_worklet_and_clap \.\.\. CHROME_AUDIO_OK:blocks=(\d+):cmds=(\d+):err=([\deE+.-]+)$/);
  const [blocks, commands, maxError] = chrome.captures.slice(1).map(Number);
  assert(Number.isSafeInteger(blocks) && blocks >= 37, "Chrome blocks");
  assert(Number.isSafeInteger(commands) && commands >= 5, "Chrome commands");
  assert(maxError >= 0 && maxError < 1e-4, "Chrome audio error");
  const clap = lines.filter(line => line.startsWith("CLAP_VALIDATOR_SUMMARY:"));
  let validator = null;
  if (clap.length) {
    assert.equal(clap[0], lines[chrome.index + 1], "CLAP validator report order");
    const result = /^CLAP_VALIDATOR_SUMMARY: (\d+) tests run, (\d+) passed, 0 failed, 0 warnings, (\d+) skipped$/
      .exec(one(clap, "CLAP validator report"));
    assert(result, "CLAP validator failed or was incomplete");
    const [total, passed, skipped] = result.slice(1).map(Number);
    assert(Number.isSafeInteger(total) && passed > 0 && total === passed + skipped, "CLAP validator test counts");
    validator = {total, passed, skipped};
  }
  const audioCount = currentPreview ? 4 : 2;
  const audio = match(new RegExp("^running " + audioCount + " tests$")).index;
  const denied = match(/^test rejects_non_no_alloc_audio_entrypoints \.\.\. ok$/).index;
  const audioResult = match(/^test result: ok\. (\d+) passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in [\d.]+s$/);
  assert.equal(Number(audioResult.captures[1]), audioCount);
  if (audioCount === 4) {
    const startup = match(/^test chrome_failure_reports_only_the_bounded_stderr_tail \.\.\. ok$/).index;
    assert(audio < startup && startup < chrome.index);
    const preconnect = match(/^test speculative_audio_connection_can_serve_a_later_module \.\.\. ok$/).index;
    assert(denied < preconnect && preconnect < audioResult.index);
  }
  assert(audio < chrome.index && lines[chrome.index + 1 + clap.length] === "ok"
    && chrome.index < denied && denied < audioResult.index && audioResult.index < preview, "audio host-test sequence");

  return {
    shared: {version, asset, editions, replay, w7: {...w7, public_pin_sha256}, plan_cases: plan.length},
    host: {...host, cache: {projects, slots, evicted}, chrome: {blocks, commands, max_error: maxError},
      audio_tests: audioCount, clap_c_host: true, clap_validator: validator},
  };
}

const files = process.argv.slice(2);
assert(files.length > 0, "usage: node verify-preview.mjs LOG [LOG ...]");
const logs = files.map(file => {
  try {
    return verify(file);
  } catch (error) {
    throw new Error(`${file}: ${error.message}`, {cause: error});
  }
});
for (const [i, log] of logs.entries()) {
  assert.deepEqual(log.shared, logs[0].shared, `${files[i]}: shared results differ`);
}
console.log(JSON.stringify({verified: logs.length, ...logs[0].shared, hosts: logs.map(log => log.host)}));
