//! Independent blind adversarial tests for PR #197 (`ab90e432`) in `slime_interop::plugin_host`.

use std::process::Command;

use slime_interop::plugin_host::{
    emit_plugin_host_mjs, PluginCapabilityGrant, PluginLimits, PluginManifest, PluginTrustTier,
};
use slime_interop::{AbiFunc, AbiType, ExportModule};

fn score_module() -> ExportModule {
    let mut m = ExportModule::new("adv_mem_policy");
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
fn blind_emitted_mjs_adversarial_wasm_memory_and_parser_audit() {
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
        vec![PluginCapabilityGrant::new("env", ["boom"])],
    )
    .expect("valid manifest");
    let mjs = emit_plugin_host_mjs(&m, &manifest).expect("emit mjs");

    let tmp_dir = std::env::temp_dir().join(format!("slime_x10_adv_mjs_{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let host_path = tmp_dir.join("host.mjs");
    let driver_path = tmp_dir.join("driver.mjs");
    std::fs::write(&host_path, &mjs).expect("write host.mjs");

    let driver = r#"
import assert from "node:assert/strict";
import fs from "node:fs";
import { createPluginInstance, PluginHostError } from "./host.mjs";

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
const overlongU32 = (n) => {
  let v = BigInt(n);
  const out = [];
  for (let i = 0; i < 4; i++) {
    out.push(Number(v & 0x7fn) | 0x80);
    v >>= 7n;
  }
  out.push(Number(v & 0x0fn));
  return out;
};
const vec = (items) => [...uleb(items.length), ...items.flat()];
const sec = (id, payload) => [id, ...uleb(payload.length), ...payload];
const str = (s) => {
  const b = [...new TextEncoder().encode(s)];
  return [...uleb(b.length), ...b];
};
const lim = (min, max = null, extraFlags = 0) =>
  max === null
    ? [extraFlags, ...uleb(min)]
    : [0x01 | extraFlags, ...uleb(min), ...uleb(max)];
const header = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];

const makeClean = ({ importEntries = [], memEntries = [], customBefore = false, exportMemName = null, extraType = null, startImport = false, scoreBody = [0x00, 0x41, 42, 0x0b] } = {}) => {
  const types = [[0x60, 0x00, 0x01, 0x7f]];
  if (extraType) types.push(extraType);
  const c0 = customBefore ? sec(0, [...str("fake"), 0x05, 0x03, 0x01, 0x00, 0x09]) : [];
  const s1 = sec(1, vec(types));
  const s2 = importEntries.length ? sec(2, vec(importEntries)) : [];
  const s3 = sec(3, vec([[0x00]]));
  const s5 = memEntries.length ? sec(5, vec(memEntries)) : [];
  const fnImports = importEntries.filter((x) => {
    const ml = x[0];
    const nl = x[1 + ml];
    return x[2 + ml + nl] === 0x00;
  }).length;
  const expEntries = [[...str("score"), 0x00, ...uleb(fnImports)]];
  if (exportMemName) expEntries.push([...str(exportMemName), 0x02, 0x00]);
  const s7 = sec(7, vec(expEntries));
  const s8 = startImport ? sec(8, [0x00]) : [];
  const s10 = sec(10, vec([[...uleb(scoreBody.length), ...scoreBody]]));
  return new Uint8Array([...header, ...c0, ...s1, ...s2, ...s3, ...s5, ...s7, ...s8, ...s10]);
};

// Track any findings explicitly so we get a complete empirical report!
const findings = [];
const note = (name, ok, detail) => {
  console.log(`${ok ? "PASS" : "FINDING"}: ${name}${detail ? " -- " + detail : ""}`);
  if (!ok) findings.push({ name, detail });
};

// 1. Custom section with fake sec-5 bytes before real sec-2/5 must not confuse parser.
const okCustom = makeClean({ customBefore: true, memEntries: [lim(1, 2)], exportMemName: "memory" });
const instCustom = await createPluginInstance(okCustom);
assert.equal(instCustom.exports.score(), 42);
note("custom section before sec5", true);

// 2. Overlong valid 5-byte LEB128 for internal memory limits.
const overlongOk = makeClean({ memEntries: [[0x01, ...overlongU32(1), ...overlongU32(2)]] });
const instOl = await createPluginInstance(overlongOk);
assert.equal(instOl.exports.score(), 42);
const overlongBad = makeClean({ memEntries: [[0x01, ...overlongU32(1), ...overlongU32(3)]] });
let olRej = false;
try { await createPluginInstance(overlongBad); } catch (e) { olRej = e.code === "MEMORY_LIMIT_EXCEEDED"; }
note("overlong 5-byte LEB128 valid/reject", olRej, olRej ? "" : "did not reject max=3 overlong");

// 3. Truncated / malformed / wrong-order sections fail closed.
for (const [label, bytes] of [
  ["truncated header", new Uint8Array([0x00, 0x61, 0x73, 0x6d])],
  ["truncated sec5 len", new Uint8Array([...header, 0x05, 0x80])],
  ["sec5 before sec2", new Uint8Array([...header, ...sec(5, vec([lim(1, 2)])), ...sec(2, vec([]))])],
]) {
  let failed = false;
  try { await createPluginInstance(bytes); } catch { failed = true; }
  assert.equal(failed, true, `${label} must fail`);
}
note("truncated/out-of-order rejected by compile+parser", true);

// 4. Imported memory (0, 0) succeeds.
const zeroImport = makeClean({ importEntries: [[...str("env"), ...str("memory"), 0x02, ...lim(0, 0)]] });
const instZero = await createPluginInstance(zeroImport);
assert.equal(instZero.memory.buffer.byteLength, 0);
note("imported memory (0,0)", true);

// 5. Snapshot TOCTOU: mutate caller Uint8Array synchronously right after calling createPluginInstance.
const toctouBuf = makeClean({ memEntries: [lim(1, 2)] });
const toctouCopy = new Uint8Array(toctouBuf);
const p = createPluginInstance(toctouCopy);
toctouCopy.fill(0xff);
const instToctou = await p;
assert.equal(instToctou.exports.score(), 42);
note("snapshot TOCTOU slice", true);

// 6. Start function must NOT run when internal memory exceeds maxPages.
const startMod = makeClean({
  extraType: [0x60, 0x00, 0x00],
  importEntries: [[...str("env"), ...str("boom"), 0x00, 0x01]],
  memEntries: [lim(1, 3)],
  startImport: true,
});
let startRan = false;
let startCode = null;
try {
  await createPluginInstance(startMod, { hostFns: { "env.boom": () => { startRan = true; } } });
} catch (e) {
  startCode = e.code;
}
note("start function blocked by memory inspection before instantiate", !startRan && startCode === "MEMORY_LIMIT_EXCEEDED", `startRan=${startRan} code=${startCode}`);

// 7. Standalone extraction of inspectWasmMemories for direct parser fuzz checks.
const hostSrc = fs.readFileSync(new URL("./host.mjs", import.meta.url), "utf8");
const startIdx = hostSrc.indexOf("const inspectWasmMemories =");
const endIdx = hostSrc.indexOf("const instantiate =", startIdx);
assert.ok(startIdx > 0 && endIdx > startIdx);
const inspectSrc = hostSrc.slice(startIdx, endIdx);
const mkInspector = new Function("PluginHostError", "record", `${inspectSrc}\nreturn inspectWasmMemories;`);
const inspect = mkInspector(PluginHostError, () => {});

// 7a. Non-canonical 5-byte u32 with unused upper bits (0x7f -> > u32::MAX).
const badU32HighBits = new Uint8Array([...header, ...sec(5, vec([[0x01, 0x80, 0x80, 0x80, 0x80, 0x7f, 0x02]]))]);
let highBitRej = null;
try {
  inspect(badU32HighBits, 2);
} catch (e) {
  highBitRej = e.code;
}
// Note: 0x7_0000_0000n > 2n so MEMORY_LIMIT_EXCEEDED happens on min, check secLen / count / flags high bits instead!
const badFlagsHighBits = new Uint8Array([...header, ...sec(5, vec([[0x80, 0x80, 0x80, 0x80, 0x70, 0x01]]))]);
let flagsHighBitErr = null;
try { inspect(badFlagsHighBits, 2); } catch (e) { flagsHighBitErr = `${e.code}:${e.message}`; }
// With 0x10 on byte 5 (`0x1_0000_0001 & ~0x07 == 0` in 32-bit JS bitwise op!!):
const flagsWrap32 = new Uint8Array([...header, ...sec(5, vec([[0x81, 0x80, 0x80, 0x80, 0x10, 0x01, 0x02]]))]);
let flagsWrapResult = "threw";
try {
  flagsWrapResult = JSON.stringify(inspect(flagsWrap32, 2), (_, v) => typeof v === "bigint" ? v.toString() : v);
} catch (e) {
  flagsWrapResult = `ERR:${e.code}:${e.message}`;
}
note(
  "readLeb rejects non-canonical 5-byte u32 flags wrapping 32-bit bitwise mask",
  flagsWrapResult.startsWith("ERR:INCOMPATIBLE_MODULE"),
  `got ${flagsWrapResult}`,
);

// 7b. Custom page size flags 0x08 / 0x09 rejected directly.
const customPg = new Uint8Array([...header, ...sec(5, vec([[0x09, 0x01, 0x01, 0x00]]))]);
let cpErr = null;
try { inspect(customPg, 2); } catch (e) { cpErr = e.code; }
note("flags 0x09 custom page size rejected", cpErr === "MEMORY_LIMIT_EXCEEDED", `got ${cpErr}`);

// 7c. Combined imported (1,1) + internal (0,0) slips past `internalMaxTotal > 0n`.
const impPlusZeroInt = makeClean({
  importEntries: [[...str("env"), ...str("memory"), 0x02, ...lim(1, 1)]],
  memEntries: [lim(0, 0)],
});
let impZeroOk = false;
try {
  inspect(impPlusZeroInt, 2);
  impZeroOk = false; // slipped through!
} catch (e) {
  impZeroOk = e.code === "MEMORY_LIMIT_EXCEEDED";
}
note("imported + internal (0,0) rejected", impZeroOk, impZeroOk ? "" : "accepted because internalMaxTotal === 0n");

// 8. Non-memory import named `env.memory` (function import) bypasses MISSING_CAPABILITY check at line 820.
const fnEnvMem = makeClean({
  importEntries: [[...str("env"), ...str("memory"), 0x00, 0x00]],
});
let fnEnvCode = null;
try {
  await createPluginInstance(fnEnvMem);
} catch (e) {
  fnEnvCode = e.code ?? e.constructor.name;
}
note("env.memory imported as function rejected with MISSING_CAPABILITY", fnEnvCode === "MISSING_CAPABILITY", `got ${fnEnvCode}`);

// 9. Shared memory (flags 0x03) — imported and internal!
const sharedImp = makeClean({
  importEntries: [[...str("env"), ...str("memory"), 0x02, ...lim(1, 2, 0x02)]],
});
let sharedImpErr = null;
try {
  await createPluginInstance(sharedImp);
} catch (e) {
  sharedImpErr = `${e.code ?? e.constructor.name}:${e.message}`;
}
note("imported shared memory (0x03) cleanly handled or rejected with PluginHostError", sharedImpErr === null || sharedImpErr.startsWith("MEMORY_LIMIT_EXCEEDED:") || sharedImpErr.startsWith("INCOMPATIBLE_MODULE:"), `got ${sharedImpErr}`);

const sharedInt = makeClean({
  memEntries: [lim(1, 2, 0x02)],
  exportMemName: "memory",
});
let sharedIntOutcome = null;
try {
  const si = await createPluginInstance(sharedInt);
  const isSAB = si.memory?.buffer instanceof SharedArrayBuffer;
  sharedIntOutcome = `ALLOWED_SAB=${isSAB}`;
} catch (e) {
  sharedIntOutcome = `${e.code ?? e.constructor.name}:${e.message}`;
}
note("internal shared memory (0x03) rejected (no silent SharedArrayBuffer)", !sharedIntOutcome.startsWith("ALLOWED_SAB=true"), `got ${sharedIntOutcome}`);

// 10. Multi-memory & duplicate `env.memory` imports!
let multiMemSupported = true;
try {
  const probe = makeClean({ memEntries: [lim(1, 1), lim(1, 1)] });
  await WebAssembly.compile(probe);
} catch {
  multiMemSupported = false;
}
console.log(`INFO: Node multi-memory supported = ${multiMemSupported}`);
if (multiMemSupported) {
  // 10a. Two internal memories summing to 3 > maxPages=2 -> MEMORY_LIMIT_EXCEEDED
  const mmOver = makeClean({ memEntries: [lim(1, 1), lim(1, 2)] });
  let mmOverCode = null;
  try { await createPluginInstance(mmOver); } catch (e) { mmOverCode = e.code; }
  note("multi-memory internal (1,1)+(1,2) > 2 rejected", mmOverCode === "MEMORY_LIMIT_EXCEEDED", `got ${mmOverCode}`);

  // 10b. Duplicate `env.memory` imports with incompatible intersecting limits: (2,2) then (0,1).
  const dupImp = makeClean({
    importEntries: [
      [...str("env"), ...str("memory"), 0x02, ...lim(2, 2)],
      [...str("env"), ...str("memory"), 0x02, ...lim(0, 1)],
    ],
  });
  let dupErr = null;
  try {
    await createPluginInstance(dupImp);
  } catch (e) {
    dupErr = `${e.code ?? e.constructor.name}:${e.message}`;
  }
  note(
    "duplicate env.memory imports (2,2)+(0,1) rejected with PluginHostError",
    dupErr !== null && (dupErr.startsWith("MEMORY_LIMIT_EXCEEDED:") || dupErr.startsWith("INCOMPATIBLE_MODULE:")),
    `got ${dupErr}`,
  );
}

// 11. Memory64 (flags 0x05) check if supported by Node.
let mem64Supported = true;
try {
  const p64 = makeClean({ memEntries: [lim(1, 2, 0x04)] });
  await WebAssembly.compile(p64);
} catch {
  mem64Supported = false;
}
console.log(`INFO: Node memory64 supported = ${mem64Supported}`);
if (mem64Supported) {
  const imp64 = makeClean({
    importEntries: [[...str("env"), ...str("memory"), 0x02, ...lim(1, 2, 0x04)]],
  });
  let imp64Err = null;
  try { await createPluginInstance(imp64); } catch (e) { imp64Err = `${e.code ?? e.constructor.name}:${e.message}`; }
  note(
    "imported memory64 (0x05) cleanly handled or rejected with PluginHostError",
    imp64Err === null || imp64Err.startsWith("MEMORY_LIMIT_EXCEEDED:") || imp64Err.startsWith("INCOMPATIBLE_MODULE:"),
    `got ${imp64Err}`,
  );
}

// 12. Typed-ref table import (0x63 0x7f = funcref null) + env.memory.
// Verify skipValType handles 0x63 0x7f directly on inspect().
const rawTypedRef = new Uint8Array([
  ...header,
  ...sec(2, vec([
    [...str("env"), ...str("tbl"), 0x01, 0x63, 0x7f, 0x00, 0x00],
    [...str("env"), ...str("memory"), 0x02, ...lim(3, 3)],
  ])),
]);
let trCode = null;
try { inspect(rawTypedRef, 2); } catch (e) { trCode = e.code; }
note("typed-ref table import skipped and following memory rejected", trCode === "MEMORY_LIMIT_EXCEEDED", `got ${trCode}`);

// 13. Non-env.memory memory import rejected with MISSING_CAPABILITY.
const otherMem = makeClean({
  importEntries: [[...str("other"), ...str("mem"), 0x02, ...lim(1, 1)]],
});
let omCode = null;
try { await createPluginInstance(otherMem); } catch (e) { omCode = e.code; }
note("other.mem import rejected with MISSING_CAPABILITY", omCode === "MISSING_CAPABILITY", `got ${omCode}`);

if (findings.length > 0) {
  console.error("ADVERSARIAL_FINDINGS=" + JSON.stringify(findings));
  process.exit(1);
}
console.log("X10_MJS_ADV_REVIEW_OK");
"#;
    std::fs::write(&driver_path, driver).expect("write driver.mjs");

    let output = Command::new("node")
        .arg(&driver_path)
        .output()
        .expect("run node adversarial driver");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    assert!(
        output.status.success(),
        "node adversarial review found defects:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
