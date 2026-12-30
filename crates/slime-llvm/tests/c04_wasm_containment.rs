//! Live Node 24 WebAssembly containment proof (`C04`):
//! - 1,000 busy tasks across every `TrapCode`, cleanup double-trap, lock-poison
//!   header mutation + waiter error, `$__stack_pointer` restoration, exact
//!   source line from `.traps.json`, and 999/999 completion.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_diagnostics::SourceMap;
use slime_llvm::emit::emit_module_with_trap_sources;
use slime_llvm::{compile_wasm, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_c04_wasm_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn wasm_thousand_tasks_isolate_every_trap_with_source_line_cleanup_and_lock_poison() {
    let mut sources = SourceMap::new();
    let src = (1..=300)
        .map(|n| format!("line_{n}();\n"))
        .collect::<String>();
    let fid = sources.add_file("wasm_worker.slime", src);
    let line_span = |line: u32| {
        let start = (1..line)
            .map(|n| format!("line_{n}();\n").len() as u32)
            .sum::<u32>();
        Span::new(fid.0, start, start + 6)
    };

    let mut m = Module::new("c04_wasm");
    let mut ok = Function::new("ok_worker", Type::I64, line_span(1));
    ok.is_pub = true;
    let x_lid = ok.add_param("x", Type::I64, false, line_span(1));
    let ret_lid = ok.add_local("_ret", Type::I64, true, line_span(1));
    let bb = ok.add_block();
    ok.block_mut(bb).push(Statement::Assign {
        place: Place::local(ret_lid),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(x_lid)),
            rhs: Operand::Const(ConstValue::I64(19)),
        },
        span: line_span(5),
    });
    ok.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(ret_lid)),
        span: line_span(6),
    });
    m.add_function(ok);

    let specs = [
        (TrapCode::IntegerOverflow, 11u32, "w_ovf"),
        (TrapCode::DivideByZero, 22, "w_div"),
        (TrapCode::OutOfBounds, 33, "w_oob"),
        (TrapCode::StaleHandle, 44, "w_stale"),
        (TrapCode::Panic, 55, "w_panic"),
        (TrapCode::AssertFailed, 66, "w_assert"),
        (TrapCode::OutOfMemory, 77, "w_oom"),
        (TrapCode::Unreachable, 88, "w_unreach"),
        (TrapCode::Alignment, 99, "w_align"),
        (TrapCode::WrongTable, 110, "w_wrong"),
        (TrapCode::InvalidEnumTag, 121, "w_tag"),
        (TrapCode::InvalidRefinement, 132, "w_ref"),
    ];
    let mut exports = vec![
        "ok_worker".to_owned(),
        "w_cleanup_trap".to_owned(),
        "w_real_div".to_owned(),
        "w_real_ovf".to_owned(),
        "w_lock_new".to_owned(),
        "w_lock_acq".to_owned(),
    ];
    for (code, line, name) in specs {
        let mut f = Function::new(name, Type::I64, line_span(line));
        f.is_pub = true;
        let b = f.add_block();
        f.block_mut(b).set_term(Terminator::Trap {
            code,
            span: line_span(line),
        });
        m.add_function(f);
        exports.push(name.to_owned());
    }

    let mut rdiv = Function::new("w_real_div", Type::I64, line_span(160));
    rdiv.is_pub = true;
    let a = rdiv.add_param("a", Type::I64, false, line_span(160));
    let b = rdiv.add_param("b", Type::I64, false, line_span(160));
    let r = rdiv.add_local("_ret", Type::I64, true, line_span(160));
    let db = rdiv.add_block();
    rdiv.block_mut(db).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::Copy(Place::local(a)),
            rhs: Operand::Copy(Place::local(b)),
        },
        span: line_span(163),
    });
    rdiv.block_mut(db).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(r)),
        span: line_span(164),
    });
    m.add_function(rdiv);

    let mut rovf = Function::new("w_real_ovf", Type::I64, line_span(170));
    rovf.is_pub = true;
    let oa = rovf.add_param("a", Type::I64, false, line_span(170));
    let ob = rovf.add_param("b", Type::I64, false, line_span(170));
    let or = rovf.add_local("_ret", Type::I64, true, line_span(170));
    let obb = rovf.add_block();
    rovf.block_mut(obb).push(Statement::Assign {
        place: Place::local(or),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(oa)),
            rhs: Operand::Copy(Place::local(ob)),
        },
        span: line_span(173),
    });
    rovf.block_mut(obb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(or)),
        span: line_span(174),
    });
    m.add_function(rovf);

    let mut lk_new_i = Function::new("w_lock_new_intr", Type::U64, line_span(180));
    lk_new_i.add_param("init", Type::U64, false, line_span(180));
    lk_new_i.intrinsic = Some(MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_new_id = m.add_function(lk_new_i);

    let mut lk_new = Function::new("w_lock_new", Type::U64, line_span(180));
    lk_new.is_pub = true;
    let init_p = lk_new.add_param("init", Type::U64, false, line_span(180));
    let ln_r = lk_new.add_local("_ret", Type::U64, true, line_span(180));
    let ln_b0 = lk_new.add_block();
    let ln_b1 = lk_new.add_block();
    lk_new.block_mut(ln_b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(lk_new_id),
        args: vec![Operand::Copy(Place::local(init_p))],
        dst: Some(Place::local(ln_r)),
        next: ln_b1,
        span: line_span(181),
    });
    lk_new.block_mut(ln_b1).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(ln_r)),
        span: line_span(182),
    });
    m.add_function(lk_new);

    let mut lk_acq_i = Function::new("w_lock_acq_intr", Type::Unit, line_span(185));
    lk_acq_i.add_param("h", Type::U64, false, line_span(185));
    lk_acq_i.intrinsic = Some(MirIntrinsic::LockAcquire);
    let lk_acq_id = m.add_function(lk_acq_i);

    let mut lk_acq = Function::new("w_lock_acq", Type::Unit, line_span(185));
    lk_acq.is_pub = true;
    let h_p = lk_acq.add_param("h", Type::U64, false, line_span(185));
    let la_b0 = lk_acq.add_block();
    let la_b1 = lk_acq.add_block();
    lk_acq.block_mut(la_b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(lk_acq_id),
        args: vec![Operand::Copy(Place::local(h_p))],
        dst: None,
        next: la_b1,
        span: line_span(186),
    });
    lk_acq.block_mut(la_b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: line_span(187),
    });
    m.add_function(lk_acq);

    let mut ctrap = Function::new("w_cleanup_trap", Type::Unit, line_span(208));
    ctrap.is_pub = true;
    let cb = ctrap.add_block();
    ctrap.block_mut(cb).set_term(Terminator::Trap {
        code: TrapCode::AssertFailed,
        span: line_span(208),
    });
    m.add_function(ctrap);

    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        strip_wasm: false,
        wasm_exports: exports,
        ..Default::default()
    };
    let emitted = emit_module_with_trap_sources(&m, &opts, None, Some(&sources)).expect("emit wasm");
    let dir = temp_dir("1000");
    let wasm_path = dir.join("c04.wasm");
    let json_path = dir.join("c04.traps.json");
    compile_wasm(&emitted.llvm_ir, &wasm_path, &opts).expect("compile wasm");
    fs::write(&json_path, emitted.trap_table.to_json()).expect("write traps json");

    let host_mjs = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/slime-rt-web/slime_host.mjs");
    let runner_mjs = dir.join("run.mjs");
    let runner = format!(
        r#"import fs from "node:fs";
import {{ pathToFileURL }} from "node:url";
const {{ loadSlimeWasm }} = await import(pathToFileURL({host:?}).href);
const bytes = fs.readFileSync({wasm:?});
const traps = JSON.parse(fs.readFileSync({traps:?}, "utf8"));
const host = await loadSlimeWasm(bytes, {{ traps }});
const specs = [
  ["w_ovf", 1, 11], ["w_div", 2, 22], ["w_oob", 3, 33], ["w_stale", 4, 44],
  ["w_panic", 5, 55], ["w_assert", 6, 66], ["w_oom", 7, 77], ["w_unreach", 8, 88],
  ["w_align", 10, 99], ["w_wrong", 11, 110], ["w_tag", 13, 121], ["w_ref", 15, 132],
];
const spBefore = host.exports.__stack_pointer ? host.exports.__stack_pointer.value : null;
for (let k = 0; k < specs.length; k++) {{
  const [fnName, code, line] = specs[k];
  const faultIdx = (k * 67 + 13) % 1000;
  const poisonedSeen = [];
  let okCount = 0;
  let failCount = 0;
  for (let i = 0; i < 1000; i++) {{
    if (i === faultIdx) {{
      const log = [];
      const res = host.callIsolated(fnName, [], {{
        taskId: i + 1,
        heldLocks: [9],
        onPoisonLock: (id, err) => poisonedSeen.push([id, err.code, err.line]),
        cleanups: [
          () => log.push(1),
          {{ name: "w_cleanup_trap", args: [] }},
          () => log.push(3),
        ],
      }});
      if (res.ok) throw new Error(`expected fault for ${{fnName}}`);
      if (res.error.code !== code || res.error.line !== line || res.error.file !== "wasm_worker.slime") {{
        throw new Error(`bad error for ${{fnName}}: ${{JSON.stringify(res.error)}}`);
      }}
      if (res.error.cleanupRan !== 3 || res.error.cleanupTrap.code !== 6 || res.error.cleanupTrap.line !== 208 || res.error.cleanupTrap.remainingCleanupsRan !== 1) {{
        throw new Error(`bad cleanup trap for ${{fnName}}: ${{JSON.stringify(res.error)}}`);
      }}
      if (log.join(",") !== "3,1") throw new Error(`bad cleanup order: ${{log}}`);
      if (poisonedSeen.length !== 1 || poisonedSeen[0][0] !== 9) throw new Error("missing lock poison");
      failCount++;
    }} else {{
      const res = host.callIsolated("ok_worker", [BigInt(i)], {{ taskId: i + 1 }});
      if (!res.ok || res.value !== BigInt(i + 19)) {{
        throw new Error(`sibling failed k=${{k}} i=${{i}}: ${{JSON.stringify(res)}}`);
      }}
      okCount++;
    }}
  }}
  if (okCount !== 999 || failCount !== 1) throw new Error(`bad counts ${{okCount}}/${{failCount}}`);
}}
// Real compiled MIR ops (CheckedDiv by zero, CheckedAdd overflow).
const rd = host.callIsolated("w_real_div", [10n, 0n], {{ taskId: 2001 }});
if (rd.ok || rd.error.code !== 2 || rd.error.line !== 163) {{
  throw new Error(`bad real div: ${{JSON.stringify(rd)}}`);
}}
const ro = host.callIsolated("w_real_ovf", [9223372036854775807n, 1n], {{ taskId: 2002 }});
if (ro.ok || ro.error.code !== 1 || ro.error.line !== 173) {{
  throw new Error(`bad real ovf: ${{JSON.stringify(ro)}}`);
}}
// Real LockNew linear-memory header poisoning via BigInt ptr + subsequent LockAcquire trap.
const lkPtr = host.call("w_lock_new", 42n);
host.call("w_lock_acq", lkPtr);
const pf = host.callIsolated("w_oob", [], {{
  taskId: 2003,
  heldLocks: [{{ id: 77, ptr: lkPtr }}],
}});
if (pf.ok || pf.error.code !== 3 || pf.error.line !== 33) {{
  throw new Error(`bad lock-holder trap: ${{JSON.stringify(pf)}}`);
}}
const dv = new DataView(host.memory.buffer);
const off = Number(lkPtr) >>> 0;
if (dv.getBigUint64(off + 8, true) !== 0n || dv.getBigUint64(off + 16, true) !== 3n || dv.getBigUint64(off + 24, true) !== ((2003n << 32n) | 33n)) {{
  throw new Error("linear memory lock header not poisoned");
}}
const acqAfter = host.callIsolated("w_lock_acq", [lkPtr], {{ taskId: 2004 }});
if (acqAfter.ok || acqAfter.error.code !== 5) {{
  throw new Error(`expected poisoned LockAcquire trap code 5: ${{JSON.stringify(acqAfter)}}`);
}}
// Invalid 64-bit ptr must NOT truncate to u32 and corrupt linear memory.
const sentinelOff = 0x30;
const savedSentinel = dv.getBigUint64(sentinelOff, true);
dv.setBigUint64(sentinelOff, 0x1122334455667788n, true);
host.callIsolated("w_oob", [], {{ taskId: 2005, heldLocks: [{{ id: 88, ptr: 0x100000020n }}] }});
if (dv.getBigUint64(sentinelOff, true) !== 0x1122334455667788n) {{
  throw new Error("64-bit invalid ptr truncated and corrupted linear memory");
}}
dv.setBigUint64(sentinelOff, savedSentinel, true);
// Nested callIsolated must restore outer __slime_frame_depth instead of zeroing it.
const depthGlobal = host.exports.__slime_frame_depth;
if (depthGlobal instanceof WebAssembly.Global) {{
  dv.setUint32(depthGlobal.value >>> 0, 7, true);
  host.callIsolated("w_oob", [], {{ taskId: 2006 }});
  if (dv.getUint32(depthGlobal.value >>> 0, true) !== 7) {{
    throw new Error(`nested frame depth clobbered: ${{dv.getUint32(depthGlobal.value >>> 0, true)}}`);
  }}
  dv.setUint32(depthGlobal.value >>> 0, 0, true);
}}
const spAfter = host.exports.__stack_pointer ? host.exports.__stack_pointer.value : null;
if (spBefore !== spAfter) throw new Error(`stack pointer leaked: ${{spBefore}} -> ${{spAfter}}`);
console.log("WASM_1000_OK:12");
"#,
        host = host_mjs.to_string_lossy(),
        wasm = wasm_path.to_string_lossy(),
        traps = json_path.to_string_lossy(),
    );
    fs::write(&runner_mjs, runner).expect("write runner");
    let out = Command::new("node").arg(&runner_mjs).output().expect("run node");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("WASM_1000_OK:12"),
        "node wasm failed status={:?} stdout={stdout:?} stderr={stderr:?}",
        out.status
    );
    let _ = fs::remove_dir_all(&dir);
}
