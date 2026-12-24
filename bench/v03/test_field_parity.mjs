// Untimed W2/W3 full-field parity against every measured layout and an
// independent f32 oracle. Use --full for all registered public strata.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync } from "node:fs";
import path from "node:path";
import { w2FieldBits, w3FieldBits } from "./oracles/field_bits.mjs";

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
  }
}

const arms = {
  w3: ["slime_soa", "rust_aos", "rust_vec_soa", "rust_scalar_soa", "rust_id_soa"],
  w2: ["slime_soa", "rust_aos", "rust_scalar_soa", "rust_handle_soa"],
};
const fields = ["pos.x", "pos.y", "vel.x", "vel.y", "life"];
let cases = 0, words = 0;
function check(workload, args, expected) {
  const label = `${workload}(${args.join(",")})`;
  for (const arm of arms[workload]) {
    const raw = run(path.join(out, `field-parity-${workload}`), [arm, ...args.map(String)]);
    assert.ok(raw.length >= 4, `${label}/${arm}: missing count`);
    const count = raw.readUInt32LE(0);
    assert.equal(raw.length, 4 + 4 * count, `${label}/${arm}: wrong byte length`);
    assert.equal(count, expected.length, `${label}/${arm}: wrong field count`);
    for (let i = 0; i < count; i++) {
      const got = raw.readUInt32LE(4 + i * 4);
      const want = expected[i];
      assert.equal(got, want,
        `${label}/${arm} row ${Math.floor(i / 5)} ${fields[i % 5]}: 0x${got.toString(16)} vs 0x${want.toString(16)}`);
    }
    cases++;
    words += count;
  }
}

const w3Rows = full ? [63, 64, 65, 1023, 1024, 16384, 100000] : [63, 65];
for (const n of w3Rows) {
  for (const [ticks, seed] of full ? [[40, 1234567], [5, 9876543]] : [[5, 9876543]]) {
    check("w3", [n, ticks, seed], w3FieldBits(n, ticks, seed));
  }
}
const w2Cases = full ? [
  [0, 0], [1, 0], [1, 1], [1, 2], [10, 0], [10, 1], [10, 2],
  [50, 0], [50, 1], [50, 2], [90, 0], [90, 1], [90, 2],
  [99, 0], [99, 1], [99, 2], [100, 0],
] : [[0, 0], [50, 2], [100, 0]];
for (const [pct, pattern] of w2Cases) {
  for (const [n, seed] of full ? [[50000, 424242], [503, 77777]] : [[257, 77777]]) {
    check("w2", [n, pct, pattern, seed], w2FieldBits(n, pct, pattern, seed));
  }
}
console.log(JSON.stringify({ cases, words, full, field_parity: "exact" }));
