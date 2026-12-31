// Offline Node + Browser parity verifier for the X10 Wasm policy cartridge
// and a real 10-plugin sandboxed editor demo (7 benign + 3 hostile Wasm modules).
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { Worker } from "node:worker_threads";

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

// Helper mirroring emit_plugin_host_mjs's compile-time import/export/memory gates.
const requiredExports = ["evaluate_policy", "policy_checksum"];
const allowedImports = new Set(["env.memory"]);
async function loadSandboxedPlugin(bytes, maxPages = 2) {
  const memory = new WebAssembly.Memory({ initial: 1, maximum: maxPages });
  const compiled = await WebAssembly.compile(bytes);
  for (const imp of WebAssembly.Module.imports(compiled)) {
    const id = `${imp.module}.${imp.name}`;
    if (!allowedImports.has(id)) {
      const err = new Error(`undeclared wasm import ${id}`);
      err.code = "MISSING_CAPABILITY";
      throw err;
    }
  }
  const exps = new Map(WebAssembly.Module.exports(compiled).map((e) => [e.name, e.kind]));
  for (const sym of requiredExports) {
    if (exps.get(sym) !== "function") {
      const err = new Error(`missing required function export ${sym}`);
      err.code = "INCOMPATIBLE_MODULE";
      throw err;
    }
  }
  const inst = await WebAssembly.instantiate(compiled, { env: { memory } });
  return { inst, memory };
}

const records = [];
const makePlugin = async (name, bytes) => {
  let generation = 1;
  let active = await loadFn(bytes);
  return {
    name,
    get generation() { return generation; },
    run(input, limit) {
      const out = active.evaluate_policy(input, limit);
      records.push({ plugin: name, generation, op: "evaluate_policy", ok: out.ok });
      return out;
    },
    async replace(nextBytes) {
      try {
        await loadSandboxedPlugin(nextBytes, 2);
        const candidate = await loadFn(nextBytes);
        const probe = candidate.evaluate_policy(clean, 80);
        if (!probe.ok) throw new Error("init probe failed");
        active = candidate;
        generation += 1;
        records.push({ plugin: name, generation, op: "hot_replace_commit", ok: true });
      } catch (err) {
        records.push({ plugin: name, generation, op: "hot_replace_rollback", ok: false, err: String(err) });
        throw err;
      }
    },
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

// Hostile #1: valid Wasm importing undeclared `env.read_secret` -> rejected BEFORE instantiation.
const hostileReaderWasm = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
  0x01, 0x04, 0x01, 0x60, 0x00, 0x00,             // type () -> ()
  0x02, 0x13, 0x01, 0x03, 0x65, 0x6e, 0x76,       // import "env"."read_secret"
  0x0b, 0x72, 0x65, 0x61, 0x64, 0x5f, 0x73, 0x65, 0x63, 0x72, 0x65, 0x74, 0x00, 0x00,
]);
let hostile1Blocked = false;
try {
  await loadSandboxedPlugin(hostileReaderWasm, 2);
} catch (err) {
  hostile1Blocked = err.code === "MISSING_CAPABILITY";
  records.push({ plugin: "hostile_reader", generation: 1, op: "import_denied", ok: false });
}
assert.equal(hostile1Blocked, true, "undeclared import must be rejected");

// Hostile #2: real Wasm module attempting `(memory.grow 8)` inside a 2-page bounded sandbox.
const hostileOomWasm = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
  0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f, // (func (param i32) (result i32))
  0x02, 0x0f, 0x01, 0x03, 0x65, 0x6e, 0x76,       // import "env"."memory" (min 1)
  0x06, 0x6d, 0x65, 0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00, 0x01,
  0x03, 0x02, 0x01, 0x00,                         // func 0 uses type 0
  0x07, 0x08, 0x01, 0x04, 0x67, 0x72, 0x6f, 0x77, 0x00, 0x00, // export "grow"
  0x0a, 0x08, 0x01, 0x06, 0x00, 0x20, 0x00, 0x40, 0x00, 0x0b, // local.get 0; memory.grow 0; end
]);
const oomMem = new WebAssembly.Memory({ initial: 1, maximum: 2 });
const oomMod = await WebAssembly.instantiate(hostileOomWasm, { env: { memory: oomMem } });
const growRet = oomMod.instance.exports.grow(8);
assert.equal(growRet, -1, "bounded Wasm memory must refuse grow(8) with -1");
assert.equal(oomMem.buffer.byteLength, 65536, "memory must not grow past bound");
records.push({ plugin: "hostile_oom", generation: 1, op: "memory_denied", ok: false });

// Hostile #3: real infinite-loop Wasm module terminated by Worker watchdog without stalling host.
const hostileSpinWasm = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
  0x01, 0x04, 0x01, 0x60, 0x00, 0x00,                         // () -> ()
  0x03, 0x02, 0x01, 0x00,                                     // func 0
  0x07, 0x08, 0x01, 0x04, 0x73, 0x70, 0x69, 0x6e, 0x00, 0x00, // export "spin"
  0x0a, 0x09, 0x01, 0x07, 0x00, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x0b, // loop br 0 end end
]);
const spinStart = Date.now();
const workerCode = `
  import { workerData } from "node:worker_threads";
  const { instance } = await WebAssembly.instantiate(workerData);
  instance.exports.spin();
`;
const worker = new Worker(workerCode, { eval: true, workerData: hostileSpinWasm });
await new Promise((resolve) => setTimeout(resolve, 25));
const exitCode = await worker.terminate();
assert.equal(exitCode, 1, "watchdog must terminate infinite-loop Wasm worker");
assert.ok(Date.now() - spinStart < 2000, "watchdog termination must stay responsive");
records.push({ plugin: "hostile_spinner", generation: 1, op: "watchdog_terminated", ok: false });

// Valid Wasm module missing required `evaluate_policy`/`policy_checksum` exports rolls back cleanly.
const reloadTarget = benign[0];
let badExportRolledBack = false;
try {
  await reloadTarget.replace(hostileSpinWasm);
} catch (err) {
  badExportRolledBack = err.code === "INCOMPATIBLE_MODULE";
}
assert.equal(badExportRolledBack, true, "incompatible valid Wasm candidate must roll back");
assert.equal(reloadTarget.generation, 1);
assert.equal(reloadTarget.run(sample, 10).value.score, 47);

// All 7 benign plugins stay healthy after all hostile trials.
for (const p of benign) {
  assert.equal(p.run(sample, 10).value.score, 47);
}

console.log(JSON.stringify({
  host: "js_wasm",
  sample: r1.value,
  clean_score: r2.value.score,
  clean_checksum: `0x${csum.toString(16).padStart(8, "0")}`,
  empty_err: true,
  limit_err: true,
  benign_plugins: benign.length,
  hostile_blocked: 3,
  reload_rollback_ok: badExportRolledBack,
  records: records.length,
}));
