//! Independent blind adversarial review tests for C03 (`slime-llvm` native & live Wasm32).

use std::fs;
use std::path::Path;
use std::process::Command;

use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    verify_all, BinOp, CastKind, ConstValue, Function, LocalId, Module, Operand, Place, Projection,
    Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmConfig, VmError};

fn sp() -> Span {
    Span::synthetic()
}

fn temp_out(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_c03_rev_{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    dir.join(name)
}

fn run_native(
    m: &Module,
    opt: OptLevel,
    trap_mode: TrapMode,
    harness_c: &str,
    tag: &str,
) -> (Option<i32>, Option<i32>, String, String) {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        trap_mode,
        tree_shake: true,
        ..Default::default()
    };
    let emitted = emit_module(m, &opts).expect("emit native IR");
    let exe = temp_out(tag);
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness_c)).expect("compile native");
    let out = Command::new(&exe).output().expect("exec native");
    let _ = fs::remove_file(&exe);
    #[cfg(unix)]
    let sig = {
        use std::os::unix::process::ExitStatusExt;
        out.status.signal()
    };
    #[cfg(not(unix))]
    let sig = None;
    (
        out.status.code(),
        sig,
        String::from_utf8_lossy(&out.stdout).trim().to_string(),
        String::from_utf8_lossy(&out.stderr).trim().to_string(),
    )
}

fn run_wasm_node(wasm_path: &Path, fn_name: &str, args: &[&str]) -> String {
    let script = format!(
        r#"
const fs = require("fs");
const bytes = fs.readFileSync({path:?});
(async () => {{
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{}});
  const ex = instance.exports;
  try {{
    const r = ex[{fn_name:?}]({args});
    console.log("OK:" + (r === undefined ? "unit" : r.toString()));
  }} catch (e) {{
    if (ex.__slime_trap_code) {{
      const mem = new DataView(ex.memory.buffer);
      const code = mem.getUint32(ex.__slime_trap_code.value, true);
      console.log("TRAP:" + code + ":" + (e && e.name ? e.name : "err"));
    }} else {{
      console.log("ERR:" + (e ? e.toString() : "unknown"));
    }}
  }}
}})();
"#,
        path = wasm_path.to_str().expect("wasm path utf-8"),
        fn_name = fn_name,
        args = args.join(", "),
    );
    let out = Command::new("node").arg("-e").arg(script).output().expect("node");
    assert!(
        out.status.success(),
        "node crashed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn build_rec_module() -> Module {
    let mut m = Module::new("c03_rev_rec");
    let mut f = Function::new("rec", Type::I32, sp());
    f.is_pub = true;
    let n = f.add_param("n", Type::I32, false, sp());
    let cond = f.add_local("c", Type::Bool, false, sp());
    let nm1 = f.add_local("nm1", Type::I32, false, sp());
    let sub = f.add_local("sub", Type::I32, false, sp());
    let out = f.add_local("out", Type::I32, false, sp());
    let b0 = f.add_block();
    let b_base = f.add_block();
    let b_rec = f.add_block();
    let b_after = f.add_block();
    f.entry_block = b0;

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_base,
        else_block: b_rec,
        span: sp(),
    });
    f.block_mut(b_base).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    f.block_mut(b_rec).push(Statement::Assign {
        place: Place::local(nm1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f.block_mut(b_rec).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::copy_local(nm1)],
        dst: Some(Place::local(sub)),
        next: b_after,
        span: sp(),
    });
    f.block_mut(b_after).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(sub),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f.block_mut(b_after).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(),
    });
    let added = m.add_function(f);
    m.entry_points.push(added);
    verify_all(&mut m).expect("verify rec");
    m
}

fn build_dag_big_frames_module(depth: usize, u32_len: u32) -> Module {
    let mut m = Module::new("c03_rev_dag_stack");
    let arr_ty = Type::Array(Box::new(Type::U32), u32_len);
    let mut ids = Vec::with_capacity(depth);
    for i in 0..depth {
        let mut f = Function::new(format!("dag_{i}"), Type::I32, sp());
        f.is_pub = i == 0;
        let _x = f.add_param("x", Type::I32, false, sp());
        let _buf = f.add_local("buf", arr_ty.clone(), true, sp());
        let _idx0 = f.add_local("idx0", Type::U64, false, sp());
        let _idxl = f.add_local("idxl", Type::U64, false, sp());
        let _v0 = f.add_local("v0", Type::U32, false, sp());
        let _vl = f.add_local("vl", Type::U32, false, sp());
        let _w0 = f.add_local("w0", Type::I32, false, sp());
        let _wl = f.add_local("wl", Type::I32, false, sp());
        let _s = f.add_local("s", Type::I32, false, sp());
        let b0 = f.add_block();
        f.entry_block = b0;
        ids.push(m.add_function(f));
    }
    for i in 0..depth {
        let f = &mut m.functions[i];
        let x = LocalId(0);
        let buf = LocalId(1);
        let idx0 = LocalId(2);
        let idxl = LocalId(3);
        let v0 = LocalId(4);
        let vl = LocalId(5);
        let w0 = LocalId(6);
        let wl = LocalId(7);
        let s = LocalId(8);
        let b0 = f.entry_block;
        let b1 = f.add_block();
        let r = f.add_local("r", Type::I32, false, sp());
        let out = f.add_local("out", Type::I32, false, sp());

        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(idx0),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(idxl),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64((u32_len - 1) as u64))),
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place {
                local: buf,
                projections: vec![Projection::Index(idx0)],
            },
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32((i + 1) as u32))),
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place {
                local: buf,
                projections: vec![Projection::Index(idxl)],
            },
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32((i + 3) as u32))),
            span: sp(),
        });
        if i + 1 < depth {
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(ids[i + 1]),
                args: vec![Operand::copy_local(x)],
                dst: Some(Place::local(r)),
                next: b1,
                span: sp(),
            });
        } else {
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(r),
                rvalue: Rvalue::Use(Operand::copy_local(x)),
                span: sp(),
            });
            f.block_mut(b0).set_term(Terminator::Goto(b1));
        }
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(v0),
            rvalue: Rvalue::Use(Operand::Copy(Place {
                local: buf,
                projections: vec![Projection::Index(idx0)],
            })),
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(vl),
            rvalue: Rvalue::Use(Operand::Copy(Place {
                local: buf,
                projections: vec![Projection::Index(idxl)],
            })),
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(w0),
            rvalue: Rvalue::Cast {
                kind: CastKind::U32ToI32Wrap,
                operand: Operand::copy_local(v0),
            },
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(wl),
            rvalue: Rvalue::Cast {
                kind: CastKind::U32ToI32Wrap,
                operand: Operand::copy_local(vl),
            },
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(s),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::copy_local(w0),
                rhs: Operand::copy_local(wl),
            },
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::copy_local(s),
                rhs: Operand::copy_local(r),
            },
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return {
            value: Operand::copy_local(out),
            span: sp(),
        });
    }
    m.entry_points.push(ids[0]);
    m
}

fn build_rec_big_frame_module(u32_len: u32) -> Module {
    let mut m = Module::new("c03_rev_rec_big");
    let arr_ty = Type::Array(Box::new(Type::U32), u32_len);
    let mut f = Function::new("rec_big", Type::I32, sp());
    f.is_pub = true;
    let n = f.add_param("n", Type::I32, false, sp());
    let buf = f.add_local("buf", arr_ty, true, sp());
    let idx0 = f.add_local("idx0", Type::U64, false, sp());
    let idxl = f.add_local("idxl", Type::U64, false, sp());
    let cond = f.add_local("c", Type::Bool, false, sp());
    let nm1 = f.add_local("nm1", Type::I32, false, sp());
    let sub = f.add_local("sub", Type::I32, false, sp());
    let v0 = f.add_local("v0", Type::U32, false, sp());
    let w0 = f.add_local("w0", Type::I32, false, sp());
    let out = f.add_local("out", Type::I32, false, sp());
    let b0 = f.add_block();
    let b_base = f.add_block();
    let b_rec = f.add_block();
    let b_after = f.add_block();
    f.entry_block = b0;

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(idx0),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(idxl),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64((u32_len - 1) as u64))),
        span: sp(),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place { local: buf, projections: vec![Projection::Index(idx0)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
        span: sp(),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place { local: buf, projections: vec![Projection::Index(idxl)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))),
        span: sp(),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_base,
        else_block: b_rec,
        span: sp(),
    });
    f.block_mut(b_base).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    f.block_mut(b_rec).push(Statement::Assign {
        place: Place::local(nm1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f.block_mut(b_rec).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::copy_local(nm1)],
        dst: Some(Place::local(sub)),
        next: b_after,
        span: sp(),
    });
    f.block_mut(b_after).push(Statement::Assign {
        place: Place::local(v0),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: buf,
            projections: vec![Projection::Index(idx0)],
        })),
        span: sp(),
    });
    f.block_mut(b_after).push(Statement::Assign {
        place: Place::local(w0),
        rvalue: Rvalue::Cast {
            kind: CastKind::U32ToI32Wrap,
            operand: Operand::copy_local(v0),
        },
        span: sp(),
    });
    f.block_mut(b_after).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(sub),
            rhs: Operand::copy_local(w0),
        },
        span: sp(),
    });
    f.block_mut(b_after).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(),
    });
    let added = m.add_function(f);
    m.entry_points.push(added);
    m
}

#[test]
fn blind_dag_cumulative_stack_overflow_traps_oom_not_sigsegv() {
    let m = build_dag_big_frames_module(10, 256 * 1024); // 10 x 1 MiB acyclic DAG
    let harness = r#"#include <stdio.h>
extern int dag_0(int);
int main(void) { printf("%d\n", dag_0(0)); return 0; }"#;
    let oom_exit = 100 + TrapCode::OutOfMemory as i32;
    for (opt, mode) in [
        (OptLevel::O0, TrapMode::TrapCode),
        (OptLevel::O3, TrapMode::TrapCode),
        (OptLevel::O3, TrapMode::TrapSite),
    ] {
        let (code, sig, stdout, stderr) =
            run_native(&m, opt, mode, harness, &format!("dag_{opt:?}_{mode:?}"));
        let ok_trap = (mode == TrapMode::TrapCode && code == Some(oom_exit))
            || (mode == TrapMode::TrapSite && (code == Some(oom_exit) || code == Some(TrapCode::OutOfMemory as i32)));
        assert!(
            ok_trap && sig.is_none(),
            "10 x 1 MiB acyclic DAG ({opt:?}, {mode:?}) must trap OOM ({oom_exit}), NOT crash! code={code:?} sig={sig:?} stdout={stdout:?} stderr={stderr:?}"
        );
    }
}

#[test]
fn blind_exact_depth_boundary_vm_native_trapsite_wasm32() {
    let m = build_rec_module();
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: vec!["rec".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).expect("emit wasm");
    let wasm_path = temp_out("c03_rev_rec.wasm");
    compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).expect("compile wasm");

    let oom_code = TrapCode::OutOfMemory as u32;
    let oom_exit = 100 + TrapCode::OutOfMemory as i32;

    for n in [509, 510, 511, 512, 513] {
        let mut vm = Vm::with_config(&m, VmConfig::default());
        let vm_res = vm.call_by_name("rec", vec![Value::I32(n)]);
        let vm_ok = match &vm_res {
            Ok(Value::I32(v)) => Ok(*v),
            Err(VmError::Trap { code, .. }) => Err(*code as u32),
            other => panic!("unexpected vm res for n={n}: {other:?}"),
        };

        let harness = format!(
            r#"#include <stdio.h>
extern int rec(int);
int main(void) {{ printf("%d\n", rec({n})); return 0; }}"#
        );
        let (nc, ns, nout, nerr) =
            run_native(&m, OptLevel::O3, TrapMode::TrapCode, &harness, &format!("nat_tc_{n}"));
        let nat_ok = if nc == Some(0) && ns.is_none() {
            Ok(nout.parse::<i32>().expect("int"))
        } else if nc == Some(oom_exit) && ns.is_none() {
            Err(oom_code)
        } else {
            panic!("native TrapCode unexpected for n={n}: code={nc:?} sig={ns:?} out={nout:?} err={nerr:?}");
        };

        let (sc, ss, sout, serr) =
            run_native(&m, OptLevel::O3, TrapMode::TrapSite, &harness, &format!("nat_ts_{n}"));
        let ts_ok = if sc == Some(0) && ss.is_none() {
            Ok(sout.parse::<i32>().expect("int"))
        } else if (sc == Some(oom_exit) || sc == Some(oom_code as i32)) && ss.is_none() {
            Err(oom_code)
        } else {
            panic!("native TrapSite unexpected for n={n}: code={sc:?} sig={ss:?} out={sout:?} err={serr:?}");
        };

        let w_raw = run_wasm_node(&wasm_path, "rec", &[&n.to_string()]);
        let wasm_ok = if let Some(v) = w_raw.strip_prefix("OK:") {
            Ok(v.parse::<i32>().expect("int"))
        } else if w_raw == format!("TRAP:{oom_code}:RuntimeError") {
            Err(oom_code)
        } else {
            panic!("wasm32 unexpected for n={n}: {w_raw}");
        };

        println!("DEPTH n={n}: vm={vm_ok:?} nat_tc={nat_ok:?} nat_ts={ts_ok:?} wasm={wasm_ok:?}");
        assert_eq!(vm_ok, nat_ok, "VM vs Native TrapCode diverged at n={n}");
        assert_eq!(vm_ok, ts_ok, "VM vs Native TrapSite diverged at n={n}");
        assert_eq!(vm_ok, wasm_ok, "VM vs Wasm32 TrapCode diverged at n={n}");
    }
    let _ = fs::remove_file(&wasm_path);
}

#[test]
fn blind_wasm32_live_big_frame_and_linear_stack_overflow() {
    // 12 recursive frames x 128 KiB = 1.5 MiB (< 6 MiB native limit, > default Wasm32 shadow stack!)
    let m = build_rec_big_frame_module(32 * 1024);
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: vec!["rec_big".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).expect("emit wasm big");
    let wasm_path = temp_out("c03_rev_rec_big.wasm");
    compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).expect("compile wasm big");

    let w_raw = run_wasm_node(&wasm_path, "rec_big", &["12"]);
    let _ = fs::remove_file(&wasm_path);
    let oom_code = TrapCode::OutOfMemory as u32;
    println!("WASM32_O0_BIG_FRAME_12x128K={w_raw}");
    assert_eq!(
        w_raw,
        format!("TRAP:{oom_code}:RuntimeError"),
        "Wasm32 -O0 12 x 128 KiB frames must trap OOM ({oom_code}) instead of silently overflowing linear-memory stack! got={w_raw}"
    );
}

#[test]
fn blind_sequential_big_frame_restores_stack_bytes() {
    let m = build_rec_big_frame_module(512 * 1024); // 2 MiB
    let harness = r#"#include <stdio.h>
extern int rec_big(int);
int main(void) {
    int sum = 0;
    for (int i = 0; i < 6; i++) sum += rec_big(0);
    printf("%d\n", sum);
    return 0;
}"#;
    let (code, sig, stdout, stderr) =
        run_native(&m, OptLevel::O3, TrapMode::TrapCode, harness, "seq_big");
    assert_eq!(
        (code, sig, stdout.as_str()),
        (Some(0), None, "6"),
        "6 sequential 2 MiB calls must restore stack_bytes; code={code:?} sig={sig:?} out={stdout:?} err={stderr:?}"
    );
}

#[test]
fn blind_task_worker_failure_trap_code_must_not_call_frame_restore() {
    let mut m = Module::new("c03_rev_worker_tc");
    let mut worker = Function::new("w_fn", Type::I32, sp());
    let x = worker.add_param("x", Type::U64, false, sp());
    let cond = worker.add_local("c", Type::Bool, false, sp());
    let r = worker.add_local("r", Type::I32, false, sp());
    let wb = worker.add_block();
    let wb_trap = worker.add_block();
    let wb_rec = worker.add_block();
    let wb_ret = worker.add_block();
    worker.entry_block = wb;
    worker.block_mut(wb).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::U64(0)),
        },
        span: sp(),
    });
    worker.block_mut(wb).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: wb_trap,
        else_block: wb_rec,
        span: sp(),
    });
    worker.block_mut(wb_trap).set_term(Terminator::Trap {
        code: TrapCode::Panic,
        span: sp(),
    });
    worker.block_mut(wb_rec).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::Const(ConstValue::U64(0))],
        dst: Some(Place::local(r)),
        next: wb_ret,
        span: sp(),
    });
    worker.block_mut(wb_ret).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    let wfid = m.add_function(worker);

    let mut scope_fn = Function::new("run_scope", Type::I32, sp());
    scope_fn.add_param("ctx", Type::U64, false, sp());
    scope_fn.intrinsic = Some(slime_mir::MirIntrinsic::TaskScopeRun {
        tasks: vec![wfid],
        on_cancel: vec![],
    });
    let sfid = m.add_function(scope_fn);

    let mut main_f = Function::new("main_run", Type::I32, sp());
    main_f.is_pub = true;
    let res = main_f.add_local("r", Type::I32, false, sp());
    let mb0 = main_f.add_block();
    let mb1 = main_f.add_block();
    main_f.entry_block = mb0;
    main_f.block_mut(mb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(sfid),
        args: vec![Operand::Const(ConstValue::U64(0))],
        dst: Some(Place::local(res)),
        next: mb1,
        span: sp(),
    });
    main_f.block_mut(mb1).set_term(Terminator::Return {
        value: Operand::copy_local(res),
        span: sp(),
    });
    let mfid = m.add_function(main_f);
    m.entry_points.push(mfid);
    verify_all(&mut m).expect("verify worker");

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit worker IR");
    assert!(
        !emitted.llvm_ir.contains("call void @__slime_frame_restore"),
        "TrapMode::TrapCode worker emitted undefined call to @__slime_frame_restore! IR snippet:\n{}",
        emitted
            .llvm_ir
            .lines()
            .filter(|l| l.contains("__slime_frame_restore") || l.contains("__slime_depth"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}
