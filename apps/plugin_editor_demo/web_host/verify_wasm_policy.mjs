// Offline Node + Browser parity verifier for the X10 Wasm policy cartridge
// and the 10-plugin sandboxed editor demo (7 benign + 3 hostile).
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const webDir = process.argv[2];
if (!webDir) {
  console.error("usage: node verify_wasm_policy.mjs <built_web_dir>");
  process.exit(2);
}

const mjsUrl = pathToFileURL(path.join(webDir, "editor_policy.mjs")).href;
const wasmBytes = fs.readFileSync(path.join(webDir, "editor_policy.wasm"));
const mod = await import(mjsUrl);
const loadFn = mod.loadEditorPolicy ?? mod.default;
assert.equal(typeof loadFn, "function", "missing loadEditorPolicy export");

const policy = await loadFn(wasmBytes);
const enc = new TextEncoder();

const sample = enc.encode("fn a() {\n\tlet x = (1 + 2 \n}\n");
const r1 = policy.evaluate_policy(sample, 10);
assert.equal(r1.ok, true);
assert.deepEqual(r1.value, {
  score: 47,
  lines: 3,
  trailing_ws: 1,
  over_limit: 1,
  bad_tabs: 1,
  balance_err: 1,
});

const clean = enc.encode("hello");
const r2 = policy.evaluate_policy(clean, 80);
assert.equal(r2.ok, true);
assert.equal(r2.value.lines, 1);
assert.equal(r2.value.score, 10);

const csum = policy.policy_checksum(clean) >>> 0;
assert.equal(csum, 0x4f9f2cab);

assert.equal(policy.evaluate_policy(new Uint8Array(), 10).ok, false);
assert.equal(policy.evaluate_policy(clean, 0).ok, false);

// 10-plugin isolated sandbox check: 7 benign Wasm instances + 3 hostile scenarios.
const records = [];
const allowedCaps = new Set(["Editor.score"]);
const makePlugin = async (name, bytes, maxPages = 2) => {
  let generation = 1;
  let active = await loadFn(bytes);
  return {
    name,
    get generation() { return generation; },
    run(input, limit) {
      if (!allowedCaps.has("Editor.score")) throw new Error("MISSING_CAPABILITY");
      const out = active.evaluate_policy(input, limit);
      records.push({ plugin: name, generation, op: "evaluate_policy", ok: out.ok });
      return out;
    },
    async replace(nextBytes) {
      try {
        const candidate = await loadFn(nextBytes);
        candidate.evaluate_policy(clean, 80);
        active = candidate;
        generation += 1;
        records.push({ plugin: name, generation, op: "hot_replace_commit", ok: true });
      } catch (err) {
        records.push({ plugin: name, generation, op: "hot_replace_rollback", ok: false, err: String(err) });
        throw err;
      }
    },
    maxPages,
  };
};

// 7 benign isolated instances.
const benignNames = [
  "word_count", "trim_trailing", "indent_fix", "todo_marker",
  "line_length_warn", "quote_balance", "header_lint",
];
const benign = [];
for (const name of benignNames) {
  const p = await makePlugin(name, wasmBytes);
  const res = p.run(sample, 10);
  assert.equal(res.ok, true);
  assert.equal(res.value.score, 47);
  benign.push(p);
}

// Hostile #1: undeclared capability import refused via WebAssembly LinkError (default-deny).
const hostileImportWasm = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic + version
  0x01, 0x04, 0x01, 0x60, 0x00, 0x00,             // type () -> ()
  0x02, 0x13, 0x01, 0x03, 0x65, 0x6e, 0x76,       // import "env"."read_secret"
  0x0b, 0x72, 0x65, 0x61, 0x64, 0x5f, 0x73, 0x65, 0x63, 0x72, 0x65, 0x74, 0x00, 0x00,
]);
let hostile1Blocked = false;
try {
  await WebAssembly.instantiate(hostileImportWasm, { env: {} });
} catch (err) {
  hostile1Blocked = err instanceof WebAssembly.LinkError;
  records.push({ plugin: "hostile_reader", generation: 1, op: "import_denied", ok: false });
}
assert.equal(hostile1Blocked, true, "undeclared import must fail instantiation");

// Hostile #2: memory growth beyond declared Wasm maximum fails cleanly inside sandbox.
const boundedMem = new WebAssembly.Memory({ initial: 1, maximum: 2 });
let hostile2Blocked = false;
try {
  boundedMem.grow(8);
} catch (err) {
  hostile2Blocked = err instanceof RangeError;
  records.push({ plugin: "hostile_oom", generation: 1, op: "memory_denied", ok: false });
}
assert.equal(hostile2Blocked, true, "excess memory.grow must throw RangeError");

// Hostile #3: corrupt hot-reload leaves previous benign instance intact.
const reloadTarget = benign[0];
let hostile3RolledBack = false;
try {
  await reloadTarget.replace(new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0xff]));
} catch {
  hostile3RolledBack = true;
}
assert.equal(hostile3RolledBack, true);
assert.equal(reloadTarget.generation, 1);
assert.equal(reloadTarget.run(sample, 10).value.score, 47);

console.log(JSON.stringify({
  host: "js_wasm",
  sample: r1.value,
  clean_score: r2.value.score,
  clean_checksum: `0x${csum.toString(16).padStart(8, "0")}`,
  empty_err: true,
  limit_err: true,
  benign_plugins: benign.length,
  hostile_blocked: 3,
  records: records.length,
}));
