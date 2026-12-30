//! Regression tests for C03 Wasm32 stack-accounting units (`#1169`).

use std::fs;
use std::path::Path;
use std::process::Command;

use slime_llvm::{compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    BinOp, CastKind, ConstValue, Function, LocalId, Module, Operand, Place, Projection, Rvalue,
    Span, Statement, Terminator, TrapCode, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

fn temp_out(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_c03_wfix_{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    dir.join(name)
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

fn wasm_su_total(llvm_ir: &str, opt: OptLevel, tag: &str) -> u64 {
    let ll = temp_out(&format!("{tag}.ll"));
    let obj = temp_out(&format!("{tag}.o"));
    fs::write(&ll, llvm_ir).expect("write ir");
    let out = Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", "-mcpu=generic", opt.as_flag(), "-c", "-fstack-usage", "-x", "ir"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("clang -fstack-usage");
    assert!(out.status.success(), "clang failed: {}", String::from_utf8_lossy(&out.stderr));
    let su = fs::read_to_string(obj.with_extension("su")).expect("read .su");
    let _ = fs::remove_file(&ll);
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(obj.with_extension("su"));
    su.lines()
        .map(|row| row.split('\t').nth(1).and_then(|n| n.parse::<u64>().ok()).expect("su bytes"))
        .sum()
}

fn build_acyclic_big_chain(u32_lens: &[u32], read_buf: bool) -> Module {
    let mut m = Module::new("c03_wfix_chain");
    let mut ids = Vec::with_capacity(u32_lens.len());
    for (i, &len) in u32_lens.iter().enumerate() {
        let mut f = Function::new(format!("stage_{i}"), Type::I32, sp());
        f.is_pub = i == 0;
        let _x = f.add_param("x", Type::I32, false, sp());
        let _buf = f.add_local("buf", Type::Array(Box::new(Type::U32), len), true, sp());
        let _i0 = f.add_local("i0", Type::U64, false, sp());
        f.entry_block = f.add_block();
        ids.push(m.add_function(f));
    }
    for i in 0..u32_lens.len() {
        let f = &mut m.functions[i];
        let x = LocalId(0);
        let buf = LocalId(1);
        let i0 = LocalId(2);
        let b0 = f.entry_block;
        let b1 = f.add_block();
        let r = f.add_local("r", Type::I32, false, sp());
        let out = f.add_local("out", Type::I32, false, sp());
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(i0),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place { local: buf, projections: vec![Projection::Index(i0)] },
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32((i + 1) as u32))),
            span: sp(),
        });
        if i + 1 < u32_lens.len() {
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
        if read_buf {
            let v = f.add_local("v", Type::U32, false, sp());
            let w = f.add_local("w", Type::I32, false, sp());
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(v),
                rvalue: Rvalue::Use(Operand::Copy(Place {
                    local: buf,
                    projections: vec![Projection::Index(i0)],
                })),
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(w),
                rvalue: Rvalue::Cast {
                    kind: CastKind::U32ToI32Wrap,
                    operand: Operand::copy_local(v),
                },
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::WrapAdd,
                    lhs: Operand::copy_local(r),
                    rhs: Operand::copy_local(w),
                },
                span: sp(),
            });
        } else {
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Use(Operand::copy_local(r)),
                span: sp(),
            });
        }
        f.block_mut(b1).set_term(Terminator::Return {
            value: Operand::copy_local(out),
            span: sp(),
        });
    }
    m.entry_points.push(ids[0]);
    m
}

fn build_dead_big_plus_live_rec() -> Module {
    let mut m = Module::new("c03_wfix_mixed");
    // f0: dead_big with 128 KiB dead buffer (eliminated to 0 B in -O2 .su).
    let mut dead = Function::new("dead_big", Type::I32, sp());
    dead.is_pub = true;
    let buf = dead.add_local("buf", Type::Array(Box::new(Type::U64), 16 * 1024), true, sp());
    let i0 = dead.add_local("i0", Type::U64, false, sp());
    let db = dead.add_block();
    dead.entry_block = db;
    dead.block_mut(db).push(Statement::Assign {
        place: Place::local(i0),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(),
    });
    dead.block_mut(db).push(Statement::Assign {
        place: Place { local: buf, projections: vec![Projection::Index(i0)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(99))),
        span: sp(),
    });
    dead.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    let f_dead = m.add_function(dead);

    // f1: live_rec with 40 KiB live buffer (survives in -O2 .su via indexing both ends around call).
    let u32_len = 10 * 1024u32;
    let mut rec = Function::new("live_rec", Type::I32, sp());
    rec.is_pub = true;
    let n = rec.add_param("n", Type::I32, false, sp());
    let rbuf = rec.add_local("rbuf", Type::Array(Box::new(Type::U32), u32_len), true, sp());
    let r_u32 = rec.add_local("r_u32", Type::U32, false, sp());
    let r_idx = rec.add_local("r_idx", Type::U64, false, sp());
    let cond = rec.add_local("cond", Type::Bool, false, sp());
    let nm1 = rec.add_local("nm1", Type::I32, false, sp());
    let sub = rec.add_local("sub", Type::I32, false, sp());
    let v = rec.add_local("v", Type::U32, false, sp());
    let w = rec.add_local("w", Type::I32, false, sp());
    let out = rec.add_local("out", Type::I32, false, sp());
    let b0 = rec.add_block();
    let b_base = rec.add_block();
    let b_rec = rec.add_block();
    let b_after = rec.add_block();
    rec.entry_block = b0;
    rec.block_mut(b0).push(Statement::Assign {
        place: Place::local(r_u32),
        rvalue: Rvalue::Cast {
            kind: CastKind::I32ToU32Wrap,
            operand: Operand::copy_local(n),
        },
        span: sp(),
    });
    rec.block_mut(b0).push(Statement::Assign {
        place: Place::local(r_idx),
        rvalue: Rvalue::Cast {
            kind: CastKind::U32ToU64,
            operand: Operand::copy_local(r_u32),
        },
        span: sp(),
    });
    rec.block_mut(b0).push(Statement::Assign {
        place: Place { local: rbuf, projections: vec![Projection::Index(r_idx)] },
        rvalue: Rvalue::Cast {
            kind: CastKind::I32ToU32Wrap,
            operand: Operand::copy_local(n),
        },
        span: sp(),
    });
    rec.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    rec.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_base,
        else_block: b_rec,
        span: sp(),
    });
    rec.block_mut(b_base).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(),
    });
    rec.block_mut(b_rec).push(Statement::Assign {
        place: Place::local(nm1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    rec.block_mut(b_rec).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(1)),
        args: vec![Operand::copy_local(nm1)],
        dst: Some(Place::local(sub)),
        next: b_after,
        span: sp(),
    });
    rec.block_mut(b_after).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: rbuf,
            projections: vec![Projection::Index(r_idx)],
        })),
        span: sp(),
    });
    rec.block_mut(b_after).push(Statement::Assign {
        place: Place::local(w),
        rvalue: Rvalue::Cast {
            kind: CastKind::U32ToI32Wrap,
            operand: Operand::copy_local(v),
        },
        span: sp(),
    });
    rec.block_mut(b_after).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(sub),
            rhs: Operand::copy_local(w),
        },
        span: sp(),
    });
    rec.block_mut(b_after).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(),
    });
    let f_rec = m.add_function(rec);
    m.entry_points.push(f_dead);
    m.entry_points.push(f_rec);
    m
}

fn build_c03_big_rec() -> Module {
    let mut m = Module::new("c03_wfix_big_rec");
    let big_ty = Type::Array(Box::new(Type::U64), 16 * 1024);
    let mut f = Function::new("big_rec", Type::U64, sp());
    f.is_pub = true;
    let n = f.add_param("n", Type::U64, false, sp());
    let buf = f.add_local("buf", big_ty, true, sp());
    let i0 = f.add_local("i0", Type::U32, false, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let next = f.add_local("next", Type::U64, false, sp());
    let sub = f.add_local("sub", Type::U64, false, sp());
    let entry = f.add_block();
    let base = f.add_block();
    let rec = f.add_block();
    f.entry_block = entry;
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::U64(0)),
        },
        span: sp(),
    });
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: base,
        else_block: rec,
        span: sp(),
    });
    f.block_mut(base).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(0)),
        span: sp(),
    });
    f.block_mut(rec).push(Statement::Assign {
        place: Place::local(i0),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: sp(),
    });
    f.block_mut(rec).push(Statement::Assign {
        place: Place { local: buf, projections: vec![Projection::Index(i0)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(1))),
        span: sp(),
    });
    f.block_mut(rec).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(),
    });
    f.block_mut(rec).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::copy_local(next)],
        dst: Some(Place::local(sub)),
        next: base,
        span: sp(),
    });
    let f0 = m.add_function(f);
    m.entry_points.push(f0);
    m
}

#[test]
fn wasm32_acyclic_68k_pre_llvm_small_su_chain_succeeds_at_o0_and_o2() {
    // Mirrors slime_audio_fx (#1169): 34,536 B -> 33,472 B array locals (68,008+ B pre-LLVM), <= 4 KiB at -O2.
    let m = build_acyclic_big_chain(&[34_536 / 4, 33_472 / 4], false);
    for opt in [OptLevel::O0, OptLevel::O2] {
        let opts = CodegenOptions {
            target: Target::Wasm32,
            opt_level: opt,
            trap_mode: TrapMode::TrapCode,
            tree_shake: true,
            wasm_exports: vec!["stage_0".into()],
            ..Default::default()
        };
        let em = emit_module(&m, &opts).expect("emit wasm32 chain");
        if opt == OptLevel::O2 {
            let su = wasm_su_total(&em.llvm_ir, opt, "chain_o2");
            assert!(su <= 4096, "expected <= 4 KiB post-LLVM .su at -O2, got {su}");
        }
        let wasm_path = temp_out(&format!("chain_{opt:?}.wasm"));
        compile_wasm(&em.llvm_ir, &wasm_path, &opts).expect("compile wasm32 chain");
        let res = run_wasm_node(&wasm_path, "stage_0", &["42"]);
        let _ = fs::remove_file(&wasm_path);
        assert_eq!(res, "OK:42", "acyclic 68 KiB chain must succeed at {opt:?}, got {res}");
    }
}

#[test]
fn wasm32_dead_big_plus_live_rec_traps_oom_not_oob() {
    let m = build_dead_big_plus_live_rec();
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: vec!["dead_big".into(), "live_rec".into()],
        ..Default::default()
    };
    let em = emit_module(&m, &opts).expect("emit mixed");
    let wasm_path = temp_out("mixed_o2.wasm");
    compile_wasm(&em.llvm_ir, &wasm_path, &opts).expect("compile mixed");
    let oom = TrapCode::OutOfMemory as u32;
    let dead_res = run_wasm_node(&wasm_path, "dead_big", &[]);
    let rec_res = run_wasm_node(&wasm_path, "live_rec", &["8"]);
    let _ = fs::remove_file(&wasm_path);
    assert_eq!(dead_res, "OK:1");
    assert_eq!(
        rec_res,
        format!("TRAP:{oom}:RuntimeError"),
        "live_rec with sibling dead_big must trap OOM ({oom}), not OOB! got={rec_res}"
    );
}

#[test]
fn wasm32_big_rec_and_12x128k_dag_preserve_c03_verdicts() {
    let rec = build_c03_big_rec();
    let oom = TrapCode::OutOfMemory as u32;
    for opt in [OptLevel::O0, OptLevel::O2] {
        let opts = CodegenOptions {
            target: Target::Wasm32,
            opt_level: opt,
            trap_mode: TrapMode::TrapCode,
            tree_shake: true,
            wasm_exports: vec!["big_rec".into()],
            ..Default::default()
        };
        let em = emit_module(&rec, &opts).expect("emit big_rec");
        let wasm_path = temp_out(&format!("big_rec_{opt:?}.wasm"));
        compile_wasm(&em.llvm_ir, &wasm_path, &opts).expect("compile big_rec");
        for (arg, expect) in [
            ("0n", "OK:0".to_owned()),
            ("1n", format!("TRAP:{oom}:RuntimeError")),
            ("12n", format!("TRAP:{oom}:RuntimeError")),
        ] {
            let got = run_wasm_node(&wasm_path, "big_rec", &[arg]);
            assert_eq!(got, expect, "big_rec({arg}) at {opt:?}: got={got}");
        }
        let _ = fs::remove_file(&wasm_path);
    }

    let dag = build_acyclic_big_chain(&[32 * 1024; 12], true);
    let dag_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: vec!["stage_0".into()],
        ..Default::default()
    };
    let dag_em = emit_module(&dag, &dag_opts).expect("emit dag");
    let dag_wasm = temp_out("dag_12x128k.wasm");
    compile_wasm(&dag_em.llvm_ir, &dag_wasm, &dag_opts).expect("compile dag");
    let got = run_wasm_node(&dag_wasm, "stage_0", &["0"]);
    let _ = fs::remove_file(&dag_wasm);
    // sum(1..=12) = 78
    assert_eq!(got, "OK:78", "DAG_O0_12x128K must succeed, got={got}");
}
