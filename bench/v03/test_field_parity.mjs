// Untimed W2/W3 full-field parity against every measured layout and an
// independent f32 oracle. Use --full for all registered public strata.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { w2FieldBits, w2ProbeBits, w3FieldBits } from "./oracles/field_bits.mjs";
import { oracleW2StableFilter, oracleW3Particles } from "./oracles/oracles.mjs";
import { verifyProtocol } from "./protocol.mjs";
import { verifyContractManifest } from "./evaluate.mjs";

verifyProtocol();
verifyContractManifest(process.cwd());
const full = process.argv.includes("--full");
const prebuilt = process.env.FIELD_PARITY_BIN_DIR;
mkdirSync("target", { recursive: true });
const out = prebuilt || mkdtempSync(path.resolve("target/field-parity-"));
const slime = process.env.SLIME_BIN || "target/debug/slime";
function run(program, args, options = {}) {
  return execFileSync(program, args, { stdio: ["ignore", "pipe", "inherit"], maxBuffer: 8 << 20, ...options });
}
if (!prebuilt) {
  const rust = path.join(out, "libv03_rust.a");
  run("rustc", ["--crate-type=staticlib", "-C", "opt-level=3", "-C", "overflow-checks=on",
    "bench/v03/rust/v03_benches.rs", "-o", rust]);
  for (const [workload, source] of [["w3", "w3_particles"], ["w2", "w2_stable_filter"]]) {
    run(slime, ["build", `bench/v03/slime/${source}.slime`, "--lib", "--target", "c", "--release", "--out", out]);
    run("clang", ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", `-DV03_${workload.toUpperCase()}`,
      "-ffp-contract=off", "-I", out, "bench/v03/field_parity.c", path.join(out, `lib${source}.o`),
      rust, "-lm", "-lpthread", "-ldl", "-o", path.join(out, `field-parity-${workload}`)]);
    run("clang", ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", `-DV03_${workload.toUpperCase()}`,
      "-ffp-contract=off", "-I", out, "bench/v03/harness_v03.c", path.join(out, `lib${source}.o`),
      rust, "-lm", "-lpthread", "-ldl", "-o", path.join(out, `harness_v03_${workload}`)]);
  }
}

const w3 = JSON.parse(readFileSync(new URL("contracts/w3_particles.json", import.meta.url)));
const w2 = JSON.parse(readFileSync(new URL("contracts/w2_stable_filter.json", import.meta.url)));
const arms = {
  w3: [...new Set(Object.values(w3.arms).flat())],
  w2: [...new Set(Object.values(w2.arms).flat())],
};
const fields = ["pos.x", "pos.y", "vel.x", "vel.y", "life"];
let cases = 0, words = 0;
function checkCombined(workload, args, expected) {
  for (const arm of arms[workload]) {
    const raw = run(path.join(out, `harness_v03_${workload}`),
      [workload === "w3" ? "combined_full" : "combined", arm, ...args.map(String)]);
    assert.equal(raw.toString().trim().split(/\s+/)[0], expected,
      `${workload}/combined/${arm}(${args.join(",")})`);
  }
}
function assertExactWords(raw, expected, label, phase) {
    assert.ok(raw.length >= 4, `${label}: missing count`);
    const count = raw.readUInt32LE(0);
    assert.equal(raw.length, 4 + 4 * count, `${label}: wrong byte length`);
    assert.equal(count, expected.length, `${label}: wrong field count`);
    const stride = phase === "probes" ? 7 : 5;
    for (let i = 0; i < count; i++) {
      const got = raw.readUInt32LE(4 + i * 4);
      const want = expected[i];
      assert.equal(got, want,
        `${label} row ${Math.floor(i / stride)} ${phase === "probes" ? ["expected", "present", ...fields][i % stride] : fields[i % stride]}: 0x${got.toString(16)} vs 0x${want.toString(16)}`);
    }
}
function check(workload, phase, args, expected, selectedArms = arms[workload]) {
  const label = `${workload}/${phase}(${args.join(",")})`;
  for (const arm of selectedArms) {
    const raw = run(path.join(out, `field-parity-${workload}`), [arm, phase, ...args.map(String)]);
    assertExactWords(raw, expected, `${label}/${arm}`, phase);
    cases++;
    words += expected.length;
  }
}

const w3Rows = full ? w3.row_count_strata : [63, 65];
for (const n of w3Rows) {
  for (const [ticks, seed] of full ? [[w3.default_ticks, w3.public_dev_seeds[0]], [5, w3.public_dev_seeds[1]]]
    : [[5, w3.public_dev_seeds[1]]]) {
    checkCombined("w3", [n, ticks, seed], oracleW3Particles(n, ticks, seed).checksum);
    for (const phase of ["constructed", "updated", "warm_updated"]) {
      check("w3", phase, [n, ticks, seed], w3FieldBits(n, ticks, seed, phase));
    }
  }
}
const w2Cases = full ? w2.survival_pct_strata.flatMap(pct =>
  w2.patterns_by_survival_pct[pct].map(({ id }) => [pct, id])) : [[0, 0], [50, 2], [100, 0]];
for (const [pct, pattern] of w2Cases) {
  for (const [n, seed] of full ? [[w2.default_n, w2.public_dev_seeds[0]], [503, w2.public_dev_seeds[1]]]
    : [[257, w2.public_dev_seeds[1]]]) {
    checkCombined("w2", [n, pct, pattern, seed], oracleW2StableFilter(n, pct, pattern, seed).plain_checksum);
    for (const phase of ["constructed", "filtered"]) {
      check("w2", phase, [n, pct, pattern, seed], w2FieldBits(n, pct, pattern, seed, phase));
    }
    check("w2", "probes", [n, pct, pattern, seed], w2ProbeBits(n, pct, pattern, seed),
      ["slime_soa", "rust_handle_soa"]);
  }
}
// A quantized checksum would miss this one-bit change. The field comparator
// must identify the precise row and field even when trunc(x*16) is unchanged.
const lowBitChange = Buffer.alloc(8);
lowBitChange.writeUInt32LE(1, 0);
lowBitChange.writeUInt32LE(0x4454edf7, 4);
const original = new DataView(new ArrayBuffer(4));
original.setUint32(0, 0x4454edf6, true);
const changed = new DataView(new ArrayBuffer(4));
changed.setUint32(0, 0x4454edf7, true);
assert.equal(Math.trunc(original.getFloat32(0, true) * 16), Math.trunc(changed.getFloat32(0, true) * 16));
assert.throws(() => assertExactWords(lowBitChange, Uint32Array.of(0x4454edf6), "control", "updated"),
  /control row 0 pos\.x/);
const digest = file => createHash("sha256").update(readFileSync(file)).digest("hex");
console.log(JSON.stringify({ cases, words, full, field_parity: "exact", negative_control: "rejected",
  build_mode: prebuilt ? "prebuilt" : "fresh",
  toolchain: {
    node: process.version,
    rustc: run("rustc", ["--version"]).toString().trim(),
    clang: run("clang", ["--version"]).toString().split("\n")[0],
    slime_sha256: digest(slime),
  },
  source_sha256: {
    w2_contract: digest("bench/v03/contracts/w2_stable_filter.json"),
    w3_contract: digest("bench/v03/contracts/w3_particles.json"),
    field_oracle: digest("bench/v03/oracles/field_bits.mjs"),
    slime_w2: digest("bench/v03/slime/w2_stable_filter.slime"),
    slime_w3: digest("bench/v03/slime/w3_particles.slime"),
    rust: digest("bench/v03/rust/v03_benches.rs"),
    test_driver: digest("bench/v03/test_field_parity.mjs"),
    field_harness: digest("bench/v03/field_parity.c"),
    timed_harness: digest("bench/v03/harness_v03.c"),
  }, executable_sha256: Object.fromEntries(["w2", "w3"].flatMap(workload =>
    ["field-parity", "harness_v03"].map(name => {
      const file = path.join(out, name === "field-parity" ? `${name}-${workload}` : `${name}_${workload}`);
      return [path.basename(file), digest(file)];
    }))) }));
