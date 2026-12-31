//! Regression tests for X10 closure defects in `slime_interop::plugin_host`.

use std::process::Command;

use slime_interop::plugin_host::{
    emit_plugin_host_mjs, PluginLimits, PluginManifest, PluginTrustTier,
};
use slime_interop::{AbiFunc, AbiType, ExportModule};

fn score_module() -> ExportModule {
    let mut m = ExportModule::new("mem_check_policy");
    m.add_function(AbiFunc {
        name: "score".to_owned(),
        export_symbol: "score".to_owned(),
        params: vec![],
        ret: AbiType::U32,
        no_alloc: true,
        doc: None,
    });
    m
}

#[test]
fn emitted_mjs_inspects_internal_and_imported_wasm_memories() {
    let m = score_module();
    let limits = PluginLimits {
        max_memory_bytes: 2 * 65_536, // MAX_WASM_PAGES = 2
        max_fuel: 1_000,
        max_wall_ms: 10,
        max_reentrancy_depth: 2,
    };
    let manifest = PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        limits,
        vec![],
    )
    .expect("valid manifest");
    let mjs = emit_plugin_host_mjs(&m, &manifest).expect("emit mjs");
    assert!(mjs.contains("const MAX_WASM_PAGES = 2;"));
    assert!(mjs.contains("inspectWasmMemories"));
    assert!(mjs.contains("MEMORY_LIMIT_EXCEEDED"));

    let tmp_dir = std::env::temp_dir().join(format!("slime_x10_mjs_{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let host_path = tmp_dir.join("host.mjs");
    let driver_path = tmp_dir.join("driver.mjs");
    std::fs::write(&host_path, &mjs).expect("write host.mjs");

    // Tests real compiled Wasm binaries against the emitted host module in Node.js.
    let driver = r#"
import assert from "node:assert/strict";
import { createPluginInstance } from "./host.mjs";

const uleb = (n) => {
  const out = [];
  let v = BigInt(n);
  do {
    let b = Number(v & 0x7fn);
    v >>= 7n;
    if (v !== 0n) b |= 0x80;
    out.push(b);
  } while (v !== 0n);
  return out;
};
const vec = (items) => [...uleb(items.length), ...items.flat()];
const sec = (id, payload) => [id, ...uleb(payload.length), ...payload];
const str = (s) => {
  const bytes = [...new TextEncoder().encode(s)];
  return [...uleb(bytes.length), ...bytes];
};
const lim = (min, max = null) =>
  max === null ? [0x00, ...uleb(min)] : [0x01, ...uleb(min), ...uleb(max)];
const makeWasm = ({ importMem = null, internalMems = [], exportMem = false, retVal = 42 } = {}) => {
  const types = sec(1, vec([[0x60, 0x00, 0x01, 0x7f]])); // () -> i32
  const imports = importMem
    ? sec(2, vec([[...str("env"), ...str("memory"), 0x02, ...lim(importMem.min, importMem.max)]]))
    : [];
  const funcs = sec(3, vec([[0x00]]));
  const mems = internalMems.length
    ? sec(5, vec(internalMems.map((m) => lim(m.min, m.max))))
    : [];
  const expEntries = [[...str("score"), 0x00, 0x00]];
  if (exportMem) expEntries.push([...str("memory"), 0x02, 0x00]);
  const exps = sec(7, vec(expEntries));
  const code = sec(10, vec([[...uleb(4), 0x00, 0x41, ...uleb(retVal), 0x0b]]));
  return new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, ...types, ...imports, ...funcs, ...mems, ...exps, ...code]);
};

const expectMemReject = async (label, bytes) => {
  let rejected = false;
  try {
    await createPluginInstance(bytes);
  } catch (err) {
    rejected = err.code === "MEMORY_LIMIT_EXCEEDED";
    assert.equal(rejected, true, `${label}: expected MEMORY_LIMIT_EXCEEDED, got ${err.code}: ${err.message}`);
  }
  assert.equal(rejected, true, `${label}: must reject`);
};

// 1. Internal unbounded (memory 1)
await expectMemReject("internal unbounded", makeWasm({ internalMems: [{ min: 1, max: null }] }));
// 2. Internal max > maxPages (1..3 vs maxPages=2)
await expectMemReject("internal max too large", makeWasm({ internalMems: [{ min: 1, max: 3 }] }));
// 3. Internal min > maxPages (3..3 vs maxPages=2)
await expectMemReject("internal min too large", makeWasm({ internalMems: [{ min: 3, max: 3 }] }));
// 4. Imported memory min > maxPages
await expectMemReject("imported min too large", makeWasm({ importMem: { min: 3, max: null } }));
// 5. Combined imported memory + internal memory exceeds maxPages
await expectMemReject(
  "imported plus internal",
  makeWasm({ importMem: { min: 1, max: null }, internalMems: [{ min: 1, max: 1 }] }),
);

// 6. Benign internal bounded (memory 1 2) exported succeeds and blocks bad hot-replace.
const okExported = makeWasm({ internalMems: [{ min: 1, max: 2 }], exportMem: true, retVal: 42 });
const inst = await createPluginInstance(okExported);
assert.equal(inst.exports.score(), 42);
assert.ok(inst.memory instanceof WebAssembly.Memory);
let replaceRejected = false;
try {
  await inst.replaceModule(makeWasm({ internalMems: [{ min: 1, max: null }] }));
} catch (err) {
  replaceRejected = err.code === "MEMORY_LIMIT_EXCEEDED";
}
assert.equal(replaceRejected, true, "hot replace with unbounded internal memory must roll back");
assert.equal(inst.generation, 1);
assert.equal(inst.exports.score(), 42);

// 7. Benign internal bounded unexported (memory 1 1) succeeds with memory === null.
const okHidden = makeWasm({ internalMems: [{ min: 1, max: 1 }], exportMem: false, retVal: 7 });
const instHidden = await createPluginInstance(okHidden);
assert.equal(instHidden.exports.score(), 7);
assert.equal(instHidden.memory, null);

// 8. Benign imported memory (env.memory min 1) still works.
const okImported = makeWasm({ importMem: { min: 1, max: null }, retVal: 19 });
const instImported = await createPluginInstance(okImported);
assert.equal(instImported.exports.score(), 19);
assert.ok(instImported.memory instanceof WebAssembly.Memory);

// 9. Benign imported memory with tighter max (min 1, max 1 < maxPages=2) clamps host max.
const okTightImport = makeWasm({ importMem: { min: 1, max: 1 }, retVal: 23 });
const instTight = await createPluginInstance(okTightImport);
assert.equal(instTight.exports.score(), 23);
assert.throws(() => instTight.memory.grow(1), RangeError);

console.log("X10_MJS_INTERNAL_MEMORY_OK");
"#;
    std::fs::write(&driver_path, driver).expect("write driver.mjs");

    let output = Command::new("node")
        .arg(&driver_path)
        .output()
        .expect("run node against emitted mjs host");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    assert!(
        output.status.success(),
        "node verification failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
