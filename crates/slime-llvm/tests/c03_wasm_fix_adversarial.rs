//! Independent blind adversarial review tests for PR #159 (`C03` Wasm32 stack units fix).

use std::collections::BTreeMap;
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
    let dir = std::env::temp_dir().join(format!("slime_c03_wrev_{}", std::process::id()));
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

fn wasm_su_map(llvm_ir: &str, opt: OptLevel, tag: &str) -> (u64, BTreeMap<String, u64>) {
    let ll = temp_out(&format!("{tag}.ll"));
    let obj = temp_out(&format!("{tag}.o"));
    fs::write(&ll, llvm_ir).expect("write ir");
    let out = Command::new("clang")
        .args([
            "--target=wasm32-unknown-unknown",
            "-mcpu=generic",
            opt.as_flag(),
            "-c",
            "-fstack-usage",
            "-x",
            "ir",
        ])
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
    let mut map = BTreeMap::new();
    let mut total = 0u64;
    for row in su.lines() {
        let mut parts = row.split('\t');
        let loc_name = parts.next().unwrap_or("");
        let name = loc_name.rsplit(':').next().unwrap_or(loc_name).to_owned();
        let bytes = parts.next().and_then(|n| n.parse::<u64>().ok()).expect("su bytes");
        total = total.saturating_add(bytes);
        map.insert(name, bytes);
    }
    (total, map)
}

fn ir_guarded_sum_max(llvm_ir: &str) -> (u64, u64) {
    const MARKER: &str = "@llvm.uadd.with.overflow.i64(i64 %__slime_saved_stack, i64 ";
    llvm_ir
        .lines()
        .filter_map(|line| line.split_once(MARKER))
        .filter_map(|(_, rest)| rest.strip_suffix(')')?.parse::<u64>().ok())
        .fold((0u64, 0u64), |(sum, max), frame| {
            (sum.saturating_add(frame), max.max(frame))
        })
}

fn wasm_mem_bytes(wasm_path: &Path) -> u32 {
    let script = format!(
        r#"
const fs = require("fs");
const bytes = fs.readFileSync({path:?});
(async () => {{
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{}});
  console.log(instance.exports.memory.buffer.byteLength.toString());
}})();
"#,
        path = wasm_path.to_str().expect("wasm path utf-8"),
    );
    let out = Command::new("node").arg("-e").arg(script).output().expect("node");
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).trim().parse().expect("mem bytes")
}

/// Write `buf[i % u32_len]` across a runtime-bounded loop `0..k` and read `buf[r_idx]`
/// after the body so LLVM `-O2` cannot SROA/GVN-eliminate the stack allocation.
fn emit_loop_fill(
    f: &mut Function,
    entry: slime_mir::BlockId,
    next: slime_mir::BlockId,
    buf: LocalId,
    u32_len: u32,
    count_i32: LocalId,
    seed_i32: LocalId,
) {
    let i = f.add_local("fill_i", Type::U32, true, sp());
    let limit = f.add_local("fill_lim", Type::U32, false, sp());
    let cond = f.add_local("fill_cond", Type::Bool, false, sp());
    let rem = f.add_local("fill_rem", Type::U32, false, sp());
    let idx = f.add_local("fill_idx", Type::U64, false, sp());
    let val = f.add_local("fill_val", Type::U32, false, sp());
    let seed_u = f.add_local("fill_seed", Type::U32, false, sp());
    let i_next = f.add_local("fill_next", Type::U32, false, sp());
    let hdr = f.add_block();
    let body = f.add_block();
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: sp(),
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(limit),
        rvalue: Rvalue::Cast {
            kind: CastKind::I32ToU32Wrap,
            operand: Operand::copy_local(count_i32),
        },
        span: sp(),
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(seed_u),
        rvalue: Rvalue::Cast {
            kind: CastKind::I32ToU32Wrap,
            operand: Operand::copy_local(seed_i32),
        },
        span: sp(),
    });
    f.block_mut(entry).set_term(Terminator::Goto(hdr));
    f.block_mut(hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(limit),
        },
        span: sp(),
    });
    f.block_mut(hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: body,
        else_block: next,
        span: sp(),
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedRem,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::U32(u32_len)),
        },
        span: sp(),
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(idx),
        rvalue: Rvalue::Cast {
            kind: CastKind::U32ToU64,
            operand: Operand::copy_local(rem),
        },
        span: sp(),
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(val),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::BitXor,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(seed_u),
        },
        span: sp(),
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place { local: buf, projections: vec![Projection::Index(idx)] },
        rvalue: Rvalue::Use(Operand::copy_local(val)),
        span: sp(),
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(i_next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::U32(1)),
        },
        span: sp(),
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(i_next)),
        span: sp(),
    });
    f.block_mut(body).set_term(Terminator::Goto(hdr));
}

fn add_chain_functions(m: &mut Module, prefix: &str, u32_lens: &[u32], live_read: bool) -> Vec<slime_mir::FuncId> {
    let base = m.functions.len();
    let mut ids = Vec::with_capacity(u32_lens.len());
    for (i, &len) in u32_lens.iter().enumerate() {
        let mut f = Function::new(format!("{prefix}_{i}"), Type::I32, sp());
        f.is_pub = i == 0;
        let _x = f.add_param("x", Type::I32, false, sp());
        let _buf = f.add_local("buf", Type::Array(Box::new(Type::U32), len), true, sp());
        let _i0 = f.add_local("i0", Type::U64, false, sp());
        f.entry_block = f.add_block();
        ids.push(m.add_function(f));
    }
    for (i, &len) in u32_lens.iter().enumerate() {
        let f = &mut m.functions[base + i];
        let x = LocalId(0);
        let buf = LocalId(1);
        let i0 = LocalId(2);
        let b0 = f.entry_block;
        let b_call = f.add_block();
        let b1 = f.add_block();
        let r = f.add_local("r", Type::I32, false, sp());
        let out = f.add_local("out", Type::I32, false, sp());
        if live_read {
            emit_loop_fill(f, b0, b_call, buf, len, x, x);
        } else {
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(i0),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
                span: sp(),
            });
            f.block_mut(b0).push(Statement::Assign {
                place: Place { local: buf, projections: vec![Projection::Index(i0)] },
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
                span: sp(),
            });
            f.block_mut(b0).set_term(Terminator::Goto(b_call));
        }
        if i + 1 < u32_lens.len() {
            f.block_mut(b_call).set_term(Terminator::Call {
                callee: Operand::FuncRef(ids[i + 1]),
                args: vec![Operand::copy_local(x)],
                dst: Some(Place::local(r)),
                next: b1,
                span: sp(),
            });
        } else {
            f.block_mut(b_call).push(Statement::Assign {
                place: Place::local(r),
                rvalue: Rvalue::Use(Operand::copy_local(x)),
                span: sp(),
            });
            f.block_mut(b_call).set_term(Terminator::Goto(b1));
        }
        if live_read {
            let ru = f.add_local("ru", Type::U32, false, sp());
            let rm = f.add_local("rm", Type::U32, false, sp());
            let ridx = f.add_local("ridx", Type::U64, false, sp());
            let v = f.add_local("v", Type::U32, false, sp());
            let w = f.add_local("w", Type::I32, false, sp());
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(ru),
                rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::copy_local(x) },
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(rm),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::CheckedRem,
                    lhs: Operand::copy_local(ru),
                    rhs: Operand::Const(ConstValue::U32(len)),
                },
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(ridx),
                rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(rm) },
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(v),
                rvalue: Rvalue::Use(Operand::Copy(Place {
                    local: buf,
                    projections: vec![Projection::Index(ridx)],
                })),
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(w),
                rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Wrap, operand: Operand::copy_local(v) },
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
    ids
}

fn add_dead_func(m: &mut Module, name: &str, u64_len: u32) -> slime_mir::FuncId {
    let mut f = Function::new(name, Type::I32, sp());
    f.is_pub = true;
    let buf = f.add_local("buf", Type::Array(Box::new(Type::U64), u64_len), true, sp());
    let i0 = f.add_local("i0", Type::U64, false, sp());
    let b0 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(i0),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place { local: buf, projections: vec![Projection::Index(i0)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(7))),
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    m.add_function(f)
}

fn add_live_rec_func(m: &mut Module, name: &str, u32_len: u32) -> slime_mir::FuncId {
    let self_id = slime_mir::FuncId(m.functions.len() as u32);
    let mut rec = Function::new(name, Type::I32, sp());
    rec.is_pub = true;
    let n = rec.add_param("n", Type::I32, false, sp());
    let rbuf = rec.add_local("rbuf", Type::Array(Box::new(Type::U32), u32_len), true, sp());
    let cond = rec.add_local("cond", Type::Bool, false, sp());
    let nm1 = rec.add_local("nm1", Type::I32, false, sp());
    let sub = rec.add_local("sub", Type::I32, false, sp());
    let b0 = rec.add_block();
    let b_chk = rec.add_block();
    let b_base = rec.add_block();
    let b_rec = rec.add_block();
    let b_after = rec.add_block();
    rec.entry_block = b0;
    emit_loop_fill(&mut rec, b0, b_chk, rbuf, u32_len, n, n);
    rec.block_mut(b_chk).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    rec.block_mut(b_chk).set_term(Terminator::Branch {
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
        callee: Operand::FuncRef(self_id),
        args: vec![Operand::copy_local(nm1)],
        dst: Some(Place::local(sub)),
        next: b_after,
        span: sp(),
    });
    let ru = rec.add_local("ru", Type::U32, false, sp());
    let rm = rec.add_local("rm", Type::U32, false, sp());
    let ridx = rec.add_local("ridx", Type::U64, false, sp());
    let v = rec.add_local("v", Type::U32, false, sp());
    let w = rec.add_local("w", Type::I32, false, sp());
    let out = rec.add_local("out", Type::I32, false, sp());
    rec.block_mut(b_after).push(Statement::Assign {
        place: Place::local(ru),
        rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::copy_local(n) },
        span: sp(),
    });
    rec.block_mut(b_after).push(Statement::Assign {
        place: Place::local(rm),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedRem,
            lhs: Operand::copy_local(ru),
            rhs: Operand::Const(ConstValue::U32(u32_len)),
        },
        span: sp(),
    });
    rec.block_mut(b_after).push(Statement::Assign {
        place: Place::local(ridx),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(rm) },
        span: sp(),
    });
    rec.block_mut(b_after).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: rbuf,
            projections: vec![Projection::Index(ridx)],
        })),
        span: sp(),
    });
    rec.block_mut(b_after).push(Statement::Assign {
        place: Place::local(w),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Wrap, operand: Operand::copy_local(v) },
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
    m.add_function(rec)
}

fn add_mutual_pair(
    m: &mut Module,
    prefix: &str,
    a_u32_len: u32,
    b_u32_len: u32,
    a_live: bool,
    b_live: bool,
) -> (slime_mir::FuncId, slime_mir::FuncId) {
    let id_a = slime_mir::FuncId(m.functions.len() as u32);
    let id_b = slime_mir::FuncId(id_a.0 + 1);
    for (name, len, live, target) in [
        (format!("{prefix}_a"), a_u32_len, a_live, id_b),
        (format!("{prefix}_b"), b_u32_len, b_live, id_a),
    ] {
        let mut f = Function::new(name, Type::I32, sp());
        f.is_pub = true;
        let n = f.add_param("n", Type::I32, false, sp());
        let buf = f.add_local("buf", Type::Array(Box::new(Type::U32), len), true, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let nm1 = f.add_local("nm1", Type::I32, false, sp());
        let sub = f.add_local("sub", Type::I32, false, sp());
        let out = f.add_local("out", Type::I32, false, sp());
        let b0 = f.add_block();
        let b_chk = f.add_block();
        let b_base = f.add_block();
        let b_rec = f.add_block();
        let b_after = f.add_block();
        f.entry_block = b0;
        if live {
            emit_loop_fill(&mut f, b0, b_chk, buf, len, n, n);
        } else {
            let z = f.add_local("z", Type::U64, false, sp());
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(z),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
                span: sp(),
            });
            f.block_mut(b0).push(Statement::Assign {
                place: Place { local: buf, projections: vec![Projection::Index(z)] },
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(9))),
                span: sp(),
            });
            f.block_mut(b0).set_term(Terminator::Goto(b_chk));
        }
        f.block_mut(b_chk).push(Statement::Assign {
            place: Place::local(cond),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Le,
                lhs: Operand::copy_local(n),
                rhs: Operand::Const(ConstValue::I32(0)),
            },
            span: sp(),
        });
        f.block_mut(b_chk).set_term(Terminator::Branch {
            cond: Operand::copy_local(cond),
            then_block: b_base,
            else_block: b_rec,
            span: sp(),
        });
        f.block_mut(b_base).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(0)),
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
            callee: Operand::FuncRef(target),
            args: vec![Operand::copy_local(nm1)],
            dst: Some(Place::local(sub)),
            next: b_after,
            span: sp(),
        });
        if live {
            let ru = f.add_local("ru", Type::U32, false, sp());
            let rm = f.add_local("rm", Type::U32, false, sp());
            let ridx = f.add_local("ridx", Type::U64, false, sp());
            let v = f.add_local("v", Type::U32, false, sp());
            let w = f.add_local("w", Type::I32, false, sp());
            f.block_mut(b_after).push(Statement::Assign {
                place: Place::local(ru),
                rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::copy_local(n) },
                span: sp(),
            });
            f.block_mut(b_after).push(Statement::Assign {
                place: Place::local(rm),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::CheckedRem,
                    lhs: Operand::copy_local(ru),
                    rhs: Operand::Const(ConstValue::U32(len)),
                },
                span: sp(),
            });
            f.block_mut(b_after).push(Statement::Assign {
                place: Place::local(ridx),
                rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(rm) },
                span: sp(),
            });
            f.block_mut(b_after).push(Statement::Assign {
                place: Place::local(v),
                rvalue: Rvalue::Use(Operand::Copy(Place {
                    local: buf,
                    projections: vec![Projection::Index(ridx)],
                })),
                span: sp(),
            });
            f.block_mut(b_after).push(Statement::Assign {
                place: Place::local(w),
                rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Wrap, operand: Operand::copy_local(v) },
                span: sp(),
            });
            f.block_mut(b_after).push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::WrapAdd,
                    lhs: Operand::copy_local(sub),
                    rhs: Operand::copy_local(w),
                },
                span: sp(),
            });
        } else {
            f.block_mut(b_after).push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Use(Operand::copy_local(sub)),
                span: sp(),
            });
        }
        f.block_mut(b_after).set_term(Terminator::Return {
            value: Operand::copy_local(out),
            span: sp(),
        });
        m.add_function(f);
    }
    (id_a, id_b)
}

fn compile_and_run(
    m: &Module,
    opt: OptLevel,
    exports: &[String],
    tag: &str,
    call: &str,
    args: &[&str],
) -> (String, String, u64, BTreeMap<String, u64>, u32) {
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: opt,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: exports.to_vec(),
        ..Default::default()
    };
    let em = emit_module(m, &opts).expect("emit");
    let (su_total, su_map) = wasm_su_map(&em.llvm_ir, opt, tag);
    let wasm = temp_out(&format!("{tag}.wasm"));
    compile_wasm(&em.llvm_ir, &wasm, &opts).expect("compile");
    let mem = wasm_mem_bytes(&wasm);
    let res = run_wasm_node(&wasm, call, args);
    let _ = fs::remove_file(&wasm);
    (res, em.llvm_ir, su_total, su_map, mem)
}

#[test]
fn rev_1_exact_68k_and_dead_big_plus_live_rec() {
    let mut m = Module::new("rev_68k");
    let ids = add_chain_functions(&mut m, "s", &[34_536 / 4, 33_472 / 4], false);
    m.entry_points.push(ids[0]);
    for opt in [OptLevel::O0, OptLevel::O2] {
        let (res, ir, su, su_map, mem) = compile_and_run(
            &m,
            opt,
            &["s_0".into()],
            &format!("rev_68k_{opt:?}"),
            "s_0",
            &["42"],
        );
        let (sum_ir, max_ir) = ir_guarded_sum_max(&ir);
        eprintln!("REV_1A {opt:?}: res={res} sum_ir={sum_ir} max_ir={max_ir} su={su} map={su_map:?} mem={mem}");
        assert!(sum_ir >= 68_006);
        if opt == OptLevel::O2 {
            assert!(su <= 4096);
        }
        assert_eq!(res, "OK:42");
    }

    let mut mixed = Module::new("rev_mixed");
    let f_dead = add_dead_func(&mut mixed, "dead_big", 16 * 1024);
    let f_rec = add_live_rec_func(&mut mixed, "live_rec", 10 * 1024);
    mixed.entry_points.extend([f_dead, f_rec]);
    let oom = TrapCode::OutOfMemory as u32;
    for opt in [OptLevel::O0, OptLevel::O2] {
        let opts = CodegenOptions {
            target: Target::Wasm32,
            opt_level: opt,
            trap_mode: TrapMode::TrapCode,
            tree_shake: true,
            wasm_exports: vec!["dead_big".into(), "live_rec".into()],
            ..Default::default()
        };
        let em = emit_module(&mixed, &opts).expect("emit");
        let (su_total, su_map) = wasm_su_map(&em.llvm_ir, opt, &format!("rev_mixed_{opt:?}"));
        let wasm = temp_out(&format!("rev_mixed_{opt:?}.wasm"));
        compile_wasm(&em.llvm_ir, &wasm, &opts).expect("compile");
        let mem = wasm_mem_bytes(&wasm);
        let dead_res = run_wasm_node(&wasm, "dead_big", &[]);
        let rec_ok = run_wasm_node(&wasm, "live_rec", &["0"]);
        let rec_trap = run_wasm_node(&wasm, "live_rec", &["20"]);
        let _ = fs::remove_file(&wasm);
        eprintln!("REV_1B {opt:?}: dead={dead_res} rec0={rec_ok} rec20={rec_trap} su={su_total} map={su_map:?} mem={mem}");
        if opt == OptLevel::O2 {
            assert_eq!(su_map.get("dead_big").copied(), Some(0));
            assert!(su_map.get("live_rec").copied().unwrap_or(0) >= 40_000, "su_map={su_map:?}");
        }
        assert_eq!(dead_res, "OK:1");
        assert_eq!(rec_ok, "OK:0");
        assert_eq!(rec_trap, format!("TRAP:{oom}:RuntimeError"), "mixed {opt:?}");
    }
}

#[test]
fn rev_2a_unguarded_leaf_and_huge_su() {
    let mut m = Module::new("rev_2a_huge_callee");
    let mut huge = Function::new("huge_callee", Type::I32, sp());
    huge.is_pub = false;
    let x = huge.add_param("x", Type::I32, false, sp());
    let buf = huge.add_local("buf", Type::Array(Box::new(Type::U32), 64 * 1024), true, sp());
    let b0 = huge.add_block();
    let b1 = huge.add_block();
    huge.entry_block = b0;
    emit_loop_fill(&mut huge, b0, b1, buf, 64 * 1024, x, x);
    let u = huge.add_local("u", Type::U32, false, sp());
    let rm = huge.add_local("rm", Type::U32, false, sp());
    let idx = huge.add_local("idx", Type::U64, false, sp());
    let v = huge.add_local("v", Type::U32, false, sp());
    let w = huge.add_local("w", Type::I32, false, sp());
    let out = huge.add_local("out", Type::I32, false, sp());
    huge.block_mut(b1).push(Statement::Assign {
        place: Place::local(u),
        rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::copy_local(x) },
        span: sp(),
    });
    huge.block_mut(b1).push(Statement::Assign {
        place: Place::local(rm),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedRem,
            lhs: Operand::copy_local(u),
            rhs: Operand::Const(ConstValue::U32(64 * 1024)),
        },
        span: sp(),
    });
    huge.block_mut(b1).push(Statement::Assign {
        place: Place::local(idx),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(rm) },
        span: sp(),
    });
    huge.block_mut(b1).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: buf, projections: vec![Projection::Index(idx)] })),
        span: sp(),
    });
    huge.block_mut(b1).push(Statement::Assign {
        place: Place::local(w),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Wrap, operand: Operand::copy_local(v) },
        span: sp(),
    });
    huge.block_mut(b1).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(x), rhs: Operand::copy_local(w) },
        span: sp(),
    });
    huge.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
    let f_huge = m.add_function(huge);

    let mut leaf = Function::new("entry_leaf", Type::I32, sp());
    leaf.is_pub = true;
    let lx = leaf.add_param("x", Type::I32, false, sp());
    let lret = leaf.add_local("ret", Type::I32, false, sp());
    let lb0 = leaf.add_block();
    let lb1 = leaf.add_block();
    leaf.entry_block = lb0;
    leaf.block_mut(lb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_huge),
        args: vec![Operand::copy_local(lx)],
        dst: Some(Place::local(lret)),
        next: lb1,
        span: sp(),
    });
    leaf.block_mut(lb1).set_term(Terminator::Return { value: Operand::copy_local(lret), span: sp() });
    let f_leaf = m.add_function(leaf);
    m.entry_points.push(f_leaf);

    for opt in [OptLevel::O0, OptLevel::O2] {
        let (res, ir, su, su_map, mem) = compile_and_run(
            &m,
            opt,
            &["entry_leaf".into()],
            &format!("rev_2a_{opt:?}"),
            "entry_leaf",
            &["7"],
        );
        let (sum_ir, max_ir) = ir_guarded_sum_max(&ir);
        eprintln!("REV_2A {opt:?}: res={res} sum_ir={sum_ir} max_ir={max_ir} su={su} map={su_map:?} mem={mem}");
        if opt == OptLevel::O2 {
            assert!(su >= 256 * 1024, "expected live 256 KiB .su at -O2, got {su_map:?}");
        }
        assert_eq!(res, "OK:7", "fill loop writes i^x for i in 0..7; buf[7] stays 0 -> 7+0=7");
    }

    let mut mr = Module::new("rev_2a_rec");
    let f_rec = add_live_rec_func(&mut mr, "rec_huge", 32 * 1024);
    let mut entry = Function::new("entry", Type::I32, sp());
    entry.is_pub = true;
    let ex = entry.add_param("x", Type::I32, false, sp());
    let er = entry.add_local("r", Type::I32, false, sp());
    let eb0 = entry.add_block();
    let eb1 = entry.add_block();
    entry.entry_block = eb0;
    entry.block_mut(eb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_rec),
        args: vec![Operand::copy_local(ex)],
        dst: Some(Place::local(er)),
        next: eb1,
        span: sp(),
    });
    entry.block_mut(eb1).set_term(Terminator::Return { value: Operand::copy_local(er), span: sp() });
    let f_entry = mr.add_function(entry);
    mr.entry_points.push(f_entry);
    let oom = TrapCode::OutOfMemory as u32;
    for opt in [OptLevel::O0, OptLevel::O2] {
        let (res, _, su, su_map, mem) = compile_and_run(
            &mr,
            opt,
            &["entry".into()],
            &format!("rev_2a_rec_{opt:?}"),
            "entry",
            &["10"],
        );
        eprintln!("REV_2A_REC {opt:?}: res={res} su={su} map={su_map:?} mem={mem}");
        if opt == OptLevel::O2 {
            assert!(su_map.get("rec_huge").copied().unwrap_or(0) >= 128 * 1024, "su_map={su_map:?}");
        }
        assert_eq!(res, format!("TRAP:{oom}:RuntimeError"));
    }
}

#[test]
fn rev_2b_over_6mib_overflow_and_clamp() {
    let oom = TrapCode::OutOfMemory as u32;

    let mut m_under = Module::new("rev_2b_under");
    let ids_u = add_chain_functions(&mut m_under, "u", &[32_000; 48], false);
    m_under.entry_points.push(ids_u[0]);
    let (res_u, ir_u, su_u, _, mem_u) = compile_and_run(
        &m_under,
        OptLevel::O2,
        &["u_0".into()],
        "rev_2b_under_o2",
        "u_0",
        &["99"],
    );
    let (sum_u, max_u) = ir_guarded_sum_max(&ir_u);
    eprintln!("REV_2B_UNDER: res={res_u} sum_ir={sum_u} max_ir={max_u} su={su_u} mem={mem_u}");
    assert!(sum_u <= slime_mir::limits::DEFAULT_MAX_STACK_BYTES);
    assert_eq!(res_u, "OK:99");

    let mut m_over = Module::new("rev_2b_over");
    let ids_o = add_chain_functions(&mut m_over, "o", &[32_768; 52], false);
    m_over.entry_points.push(ids_o[0]);
    let (res_o, ir_o, su_o, _, mem_o) = compile_and_run(
        &m_over,
        OptLevel::O2,
        &["o_0".into()],
        "rev_2b_over_o2",
        "o_0",
        &["99"],
    );
    let (sum_o, max_o) = ir_guarded_sum_max(&ir_o);
    eprintln!("REV_2B_OVER: res={res_o} sum_ir={sum_o} max_ir={max_o} su={su_o} mem={mem_o}");
    assert!(sum_o > slime_mir::limits::DEFAULT_MAX_STACK_BYTES);
    assert_eq!(res_o, format!("TRAP:{oom}:RuntimeError"));

    // Export ALL 52 dead 128 KiB functions so tree-shake keeps all > 6 MiB in IR.
    let mut m_clamped = Module::new("rev_2b_clamped");
    let mut exports = Vec::new();
    for i in 0..52 {
        let nm = format!("d_{i}");
        let id = add_dead_func(&mut m_clamped, &nm, 16 * 1024);
        m_clamped.entry_points.push(id);
        exports.push(nm);
    }
    let f_rec = add_live_rec_func(&mut m_clamped, "live_rec", 10 * 1024);
    m_clamped.entry_points.push(f_rec);
    exports.push("live_rec".into());
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: exports,
        ..Default::default()
    };
    let em = emit_module(&m_clamped, &opts).expect("emit clamped");
    let (sum_c, max_c) = ir_guarded_sum_max(&em.llvm_ir);
    let wasm = temp_out("rev_2b_clamped.wasm");
    compile_wasm(&em.llvm_ir, &wasm, &opts).expect("compile clamped");
    let mem_bytes = wasm_mem_bytes(&wasm);
    let d0 = run_wasm_node(&wasm, "d_0", &[]);
    let rec_res = run_wasm_node(&wasm, "live_rec", &["200"]);
    let _ = fs::remove_file(&wasm);
    eprintln!("REV_2B_CLAMPED: sum_ir={sum_c} max_ir={max_c} mem={mem_bytes} d0={d0} rec200={rec_res}");
    assert!(sum_c > slime_mir::limits::DEFAULT_MAX_STACK_BYTES);
    assert_eq!(d0, "OK:1");
    assert_eq!(rec_res, format!("TRAP:{oom}:RuntimeError"));

    // Single dead_huge > 6 MiB (8 MiB dead IR / 0 .su) + live_rec (40 KiB).
    let mut m_single = Module::new("rev_2b_single_huge");
    let f_huge = add_dead_func(&mut m_single, "dead_huge", 1024 * 1024);
    let f_rec2 = add_live_rec_func(&mut m_single, "live_rec", 10 * 1024);
    m_single.entry_points.extend([f_huge, f_rec2]);
    let opts2 = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: vec!["dead_huge".into(), "live_rec".into()],
        ..Default::default()
    };
    let em2 = emit_module(&m_single, &opts2).expect("emit single huge");
    let wasm2 = temp_out("rev_2b_single_huge.wasm");
    compile_wasm(&em2.llvm_ir, &wasm2, &opts2).expect("compile single huge");
    let mem2 = wasm_mem_bytes(&wasm2);
    let dh = run_wasm_node(&wasm2, "dead_huge", &[]);
    let r2 = run_wasm_node(&wasm2, "live_rec", &["200"]);
    let _ = fs::remove_file(&wasm2);
    eprintln!("REV_2B_SINGLE_HUGE: mem={mem2} dh={dh} rec200={r2}");
    assert_eq!(dh, format!("TRAP:{oom}:RuntimeError"));
    assert_eq!(r2, format!("TRAP:{oom}:RuntimeError"));
}

#[test]
fn rev_2c_mutual_recursion_o0_and_o2() {
    let oom = TrapCode::OutOfMemory as u32;

    let mut m1 = Module::new("rev_2c_live_pair");
    let (a1, b1) = add_mutual_pair(&mut m1, "m", 16 * 1024, 16 * 1024, true, true);
    m1.entry_points.extend([a1, b1]);
    for opt in [OptLevel::O0, OptLevel::O2] {
        let (res, _, su, su_map, mem) = compile_and_run(
            &m1,
            opt,
            &["m_a".into(), "m_b".into()],
            &format!("rev_2c_live_{opt:?}"),
            "m_a",
            &["20"],
        );
        eprintln!("REV_2C_LIVE {opt:?}: res={res} su={su} map={su_map:?} mem={mem}");
        if opt == OptLevel::O2 {
            assert!(su >= 128 * 1024, "expected live mutual .su at -O2, got {su_map:?}");
        }
        assert_eq!(res, format!("TRAP:{oom}:RuntimeError"));
    }

    let mut m2 = Module::new("rev_2c_mixed_pair");
    let (a2, b2) = add_mutual_pair(&mut m2, "x", 32 * 1024, 10 * 1024, false, true);
    m2.entry_points.extend([a2, b2]);
    for opt in [OptLevel::O0, OptLevel::O2] {
        let (res, _, su, su_map, mem) = compile_and_run(
            &m2,
            opt,
            &["x_a".into(), "x_b".into()],
            &format!("rev_2c_mix_{opt:?}"),
            "x_a",
            &["20"],
        );
        eprintln!("REV_2C_MIX {opt:?}: res={res} su={su} map={su_map:?} mem={mem}");
        if opt == OptLevel::O2 {
            assert!(su_map.get("x_b").copied().unwrap_or(0) >= 40_000, "su_map={su_map:?}");
        }
        assert_eq!(res, format!("TRAP:{oom}:RuntimeError"));
    }
}

#[test]
fn rev_2d_dsp_init_like_10_deep_acyclic_chain_over_128k() {
    let lens = [
        34_536 / 4,
        33_472 / 4,
        20_000 / 4,
        16_384 / 4,
        12_000 / 4,
        10_000 / 4,
        9_000 / 4,
        8_500 / 4,
        8_200 / 4,
        16_000 / 4,
    ];
    let mut m = Module::new("rev_2d_dsp10");
    let ids = add_chain_functions(&mut m, "dsp", &lens, false);
    m.entry_points.push(ids[0]);
    for opt in [OptLevel::O0, OptLevel::O2] {
        let (res, ir, su, su_map, mem) = compile_and_run(
            &m,
            opt,
            &["dsp_0".into()],
            &format!("rev_2d_{opt:?}"),
            "dsp_0",
            &["123"],
        );
        let (sum_ir, max_ir) = ir_guarded_sum_max(&ir);
        eprintln!("REV_2D {opt:?}: res={res} sum_ir={sum_ir} max_ir={max_ir} su={su} map={su_map:?} mem={mem}");
        assert!(sum_ir > 128 * 1024);
        if opt == OptLevel::O2 {
            assert!(su <= 4096);
        }
        assert_eq!(res, "OK:123");
    }
}

#[test]
fn rev_2e_has_stack_guard_false_path() {
    let mut m = Module::new("rev_2e_unguarded");
    let ids = add_chain_functions(&mut m, "u", &[6_000 / 4; 20], true);
    m.entry_points.push(ids[0]);
    for opt in [OptLevel::O0, OptLevel::O2] {
        let (res, ir, su, su_map, mem) = compile_and_run(
            &m,
            opt,
            &["u_0".into()],
            &format!("rev_2e_{opt:?}"),
            "u_0",
            &["5"],
        );
        eprintln!(
            "REV_2E {opt:?}: res={res} has_guard={} su={su} entries={} mem={mem}",
            ir.contains("@__slime_max_stack_bytes"),
            su_map.len()
        );
        assert!(!ir.contains("@__slime_max_stack_bytes"));
        assert!(su >= 120_000, "expected live 120 KiB .su, got {su}");
        assert_eq!(res, "OK:5", "20 stages each read buf[5] which stays 0 for fill 0..5");
    }
}
