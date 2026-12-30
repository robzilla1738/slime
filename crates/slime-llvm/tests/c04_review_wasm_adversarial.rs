//! Independent blind adversarial tests for Wasm32 `slime_host.mjs` containment (`C04`).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_diagnostics::SourceMap;
use slime_llvm::emit::emit_module_with_trap_sources;
use slime_llvm::{compile_wasm, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_c04_rev_wasm_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn review_wasm_call_isolated_rejects_truncating_ptr_and_preserves_nested_frame_depth() {
    let mut sources = SourceMap::new();
    let src = (1..=40).map(|n| format!("line_{n}();\n")).collect::<String>();
    let fid = sources.add_file("wasm_rev.slime", src);
    let line_span = |line: u32| {
        let start = (1..line)
            .map(|n| format!("line_{n}();\n").len() as u32)
            .sum::<u32>();
        Span::new(fid.0, start, start + 6)
    };

    let mut m = Module::new("c04_rev_wasm");
    let mut tr = Function::new("boom", Type::I64, line_span(21));
    tr.is_pub = true;
    let b = tr.add_block();
    tr.block_mut(b).set_term(Terminator::Trap {
        code: TrapCode::OutOfBounds,
        span: line_span(21),
    });
    m.add_function(tr);

    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        strip_wasm: false,
        wasm_exports: vec!["boom".into()],
        ..Default::default()
    };
    let emitted = emit_module_with_trap_sources(&m, &opts, None, Some(&sources)).expect("emit");
    let dir = temp_dir("trunc");
    let wasm_path = dir.join("rev.wasm");
    let json_path = dir.join("rev.traps.json");
    compile_wasm(&emitted.llvm_ir, &wasm_path, &opts).expect("compile wasm");
    fs::write(&json_path, emitted.trap_table.to_json()).expect("write json");

    let host_mjs = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/slime-rt-web/slime_host.mjs");
    let runner = dir.join("run.mjs");
    fs::write(
        &runner,
        format!(
            r#"import fs from "node:fs";
import {{ pathToFileURL }} from "node:url";
const {{ loadSlimeWasm }} = await import(pathToFileURL({host:?}).href);
const host = await loadSlimeWasm(fs.readFileSync({wasm:?}), {{
  traps: JSON.parse(fs.readFileSync({traps:?}, "utf8")),
}});
// 1) Plant canary at linear memory 0x20 and pass out-of-range 64-bit ptr 0x1_0000_0020n.
const dv = new DataView(host.memory.buffer);
dv.setBigUint64(0x28, 0x1122334455667788n, true);
dv.setBigUint64(0x30, 0xaabbccddeeff0011n, true);
dv.setBigUint64(0x38, 0xdeadbeefcafebaben, true);
host.callIsolated("boom", [], {{
  taskId: 1,
  heldLocks: [{{ id: 1, ptr: 0x100000020n }}],
}});
const corrupted = dv.getBigUint64(0x30, true) !== 0xaabbccddeeff0011n;
// 2) Nested callIsolated must restore __slime_frame_depth to outer depth, not 0.
const dc = host.exports.__slime_frame_depth;
let clobbered = false;
let depthAfter = null;
if (dc instanceof WebAssembly.Global && (dc.value >>> 0) + 4 <= host.memory.buffer.byteLength) {{
  dv.setUint32(dc.value >>> 0, 7, true);
  host.callIsolated("boom", [], {{ taskId: 2 }});
  depthAfter = dv.getUint32(dc.value >>> 0, true);
  clobbered = depthAfter !== 7;
}}
console.log(JSON.stringify({{ corrupted, mem0x30: dv.getBigUint64(0x30, true).toString(16), hasDepth: dc instanceof WebAssembly.Global, clobbered, depthAfter }}));
if (corrupted || clobbered) process.exit(10);
console.log("WASM_REV_OK");
"#,
            host = host_mjs.to_string_lossy(),
            wasm = wasm_path.to_string_lossy(),
            traps = json_path.to_string_lossy(),
        ),
    )
    .expect("write runner");

    let out = Command::new("node").arg(&runner).output().expect("node");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "Wasm adversarial check failed status={:?} stdout={} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
