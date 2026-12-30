//! Proof-first tests for C03: cross-backend call-depth limits, large-frame stack
//! overflow traps, Wasm32 depth checking, and overflow-safe collection growth.

use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    BinOp, BufferLayout, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    TableDef, TableId, Terminator, TrapCode, Type,
};
use slime_vm::{Vm, VmConfig, VmError};
use std::process::Command;

fn sp() -> Span {
    Span::synthetic()
}

fn self_recursive_module() -> Module {
    let mut m = Module::new("c03_rec");
    let mut f = Function::new("rec", Type::I32, sp());
    f.is_pub = true;
    let n = f.add_param("n", Type::I32, false, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let next = f.add_local("next", Type::I32, false, sp());
    let sub = f.add_local("sub", Type::I32, false, sp());
    let entry = f.add_block();
    let base = f.add_block();
    let step = f.add_block();
    let done = f.add_block();
    f.entry_block = entry;

    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: base,
        else_block: step,
        span: sp(),
    });
    f.block_mut(base).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    f.block_mut(step).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f.block_mut(step).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::copy_local(next)],
        dst: Some(Place::local(sub)),
        next: done,
        span: sp(),
    });
    f.block_mut(done).set_term(Terminator::Return {
        value: Operand::copy_local(sub),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn mutual_recursive_module() -> Module {
    let mut m = Module::new("c03_mutual");
    for (idx, (name, other)) in [("ping", 1u32), ("pong", 0u32)].into_iter().enumerate() {
        let mut f = Function::new(name, Type::I32, sp());
        f.is_pub = idx == 0;
        let n = f.add_param("n", Type::I32, false, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let next = f.add_local("next", Type::I32, false, sp());
        let sub = f.add_local("sub", Type::I32, false, sp());
        let entry = f.add_block();
        let base = f.add_block();
        let step = f.add_block();
        let done = f.add_block();
        f.entry_block = entry;
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(cond),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Le,
                lhs: Operand::copy_local(n),
                rhs: Operand::Const(ConstValue::I32(0)),
            },
            span: sp(),
        });
        f.block_mut(entry).set_term(Terminator::Branch {
            cond: Operand::copy_local(cond),
            then_block: base,
            else_block: step,
            span: sp(),
        });
        f.block_mut(base).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(7)),
            span: sp(),
        });
        f.block_mut(step).push(Statement::Assign {
            place: Place::local(next),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedSub,
                lhs: Operand::copy_local(n),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
            span: sp(),
        });
        f.block_mut(step).set_term(Terminator::Call {
            callee: Operand::FuncRef(slime_mir::FuncId(other)),
            args: vec![Operand::copy_local(next)],
            dst: Some(Place::local(sub)),
            next: done,
            span: sp(),
        });
        f.block_mut(done).set_term(Terminator::Return {
            value: Operand::copy_local(sub),
            span: sp(),
        });
        let fid = m.add_function(f);
        if idx == 0 {
            m.entry_points.push(fid);
        }
    }
    m
}

fn big_frame_recursive_module() -> Module {
    let mut m = Module::new("c03_big_frame");
    let big_arr = Type::Array(Box::new(Type::U64), 4096); // 32 KiB per frame -> 400 frames = 12.8 MiB (> 8 MiB OS stack, < 512 depth!)
    let mut f = Function::new("big_rec", Type::I32, sp());
    f.is_pub = true;
    let n = f.add_param("n", Type::I32, false, sp());
    let buf = f.add_local("buf", big_arr, true, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let next = f.add_local("next", Type::I32, false, sp());
    let sub = f.add_local("sub", Type::I32, false, sp());
    let last_val = f.add_local("last_val", Type::U64, false, sp());
    let entry = f.add_block();
    let base = f.add_block();
    let step = f.add_block();
    let done = f.add_block();
    f.entry_block = entry;

    let i0 = f.add_local("i0", Type::U32, false, sp());
    let i_end = f.add_local("i_end", Type::U32, false, sp());
    let mut idx0 = Place::local(buf);
    idx0.projections.push(slime_mir::Projection::Index(i0));
    let mut idx_end = Place::local(buf);
    idx_end.projections.push(slime_mir::Projection::Index(i_end));

    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(i0),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: sp(),
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(i_end),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(4095))),
        span: sp(),
    });

    f.block_mut(entry).push(Statement::Assign {
        place: idx0.clone(),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(1))),
        span: sp(),
    });
    f.block_mut(entry).push(Statement::Assign {
        place: idx_end.clone(),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(2))),
        span: sp(),
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: base,
        else_block: step,
        span: sp(),
    });
    f.block_mut(base).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    f.block_mut(step).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f.block_mut(step).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::copy_local(next)],
        dst: Some(Place::local(sub)),
        next: done,
        span: sp(),
    });
    f.block_mut(done).push(Statement::Assign {
        place: Place::local(last_val),
        rvalue: Rvalue::Use(Operand::Copy(idx_end)),
        span: sp(),
    });
    let added = f.add_local("added", Type::I32, false, sp());
    let lv32 = f.add_local("lv32", Type::I32, false, sp());
    f.block_mut(done).push(Statement::Assign {
        place: Place::local(lv32),
        rvalue: Rvalue::Cast {
            kind: slime_mir::CastKind::I64ToI32Trunc,
            operand: Operand::copy_local(last_val),
        },
        span: sp(),
    });
    f.block_mut(done).push(Statement::Assign {
        place: Place::local(added),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(sub),
            rhs: Operand::copy_local(lv32),
        },
        span: sp(),
    });
    f.block_mut(done).set_term(Terminator::Return {
        value: Operand::copy_local(added),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn buffer_try_reserve_module() -> Module {
    let mut m = Module::new("c03_buf_ovf");
    let elem = m.add_table_type("buf_u64", Type::U64);
    m.table_types[elem.index()].buffer = Some(BufferLayout { narrow_bits: None });
    m.tables.push(TableDef {
        id: TableId(0),
        name: "buf".into(),
        elem_type: elem,
    });
    let mut f = Function::new("try_grow", Type::Bool, sp());
    f.is_pub = true;
    let add = f.add_param("add", Type::U32, false, sp());
    let t = f.add_local("t", Type::Table(elem), false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::TableNew {
            table_id: TableId(0),
            capacity: Operand::Const(ConstValue::U32(2)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::TableReserve {
        table: Place::local(t),
        additional: Operand::copy_local(add),
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Bool(true)),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn temp_bin(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("slime_c03_{name}_{}", std::process::id()))
}

fn run_native_with_arg(
    m: &Module,
    fn_name: &str,
    trap_mode: TrapMode,
    arg: i32,
    tag: &str,
) -> std::process::ExitStatus {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode,
        tree_shake: false,
        ..Default::default()
    };
    let emitted = emit_module(m, &opts).expect("emit llvm ir");
    let harness = format!(
        "#include <stdlib.h>\nextern int32_t {fn_name}(int32_t);\nint main(int argc, char **argv) {{ int32_t n = argc > 1 ? (int32_t)strtol(argv[1], 0, 10) : 0; return {fn_name}(n) == 1 ? 0 : 2; }}\n"
    );
    let bin = temp_bin(tag);
    compile_native(&emitted.llvm_ir, &bin, &opts, Some(&harness)).expect("compile native");
    let status = Command::new(&bin)
        .arg(arg.to_string())
        .status()
        .expect("run native");
    let _ = std::fs::remove_file(&bin);
    status
}

#[test]
fn control_vm_and_native_shallow_recursion_succeed() {
    let m = self_recursive_module();
    let mut vm = Vm::with_config(&m, VmConfig::default());
    let res = vm.call_by_name("rec", vec![slime_vm::Value::I32(511)]);
    assert_eq!(res.expect("depth 511 fits in 512"), slime_vm::Value::I32(1));
    let status = run_native_with_arg(&m, "rec", TrapMode::TrapCode, 511, "ctrl_shallow");
    assert_eq!(status.code(), Some(0), "native depth 511 must return 0, got {status:?}");
}

#[test]
fn proof_native_trap_code_deep_recursion_traps_oom_not_sigsegv() {
    let m = self_recursive_module();
    let mut vm = Vm::with_config(&m, VmConfig::default());
    assert!(matches!(
        vm.call_by_name("rec", vec![slime_vm::Value::I32(512)]),
        Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    let status_512 = run_native_with_arg(&m, "rec", TrapMode::TrapCode, 512, "rec_512");
    assert_eq!(
        status_512.code(),
        Some(100 + TrapCode::OutOfMemory as i32),
        "native TrapCode rec(512) must exit 107 (OutOfMemory), got {status_512:?}"
    );
    let status_huge = run_native_with_arg(&m, "rec", TrapMode::TrapCode, 100_000, "rec_huge");
    assert_eq!(
        status_huge.code(),
        Some(100 + TrapCode::OutOfMemory as i32),
        "native TrapCode rec(100000) must exit 107 (OutOfMemory), got {status_huge:?}"
    );
}

#[test]
fn proof_native_mutual_recursion_depth_matches_vm() {
    let m = mutual_recursive_module();
    let mut vm = Vm::with_config(&m, VmConfig::default());
    assert_eq!(
        vm.call_by_name("ping", vec![slime_vm::Value::I32(511)]).expect("vm 511"),
        slime_vm::Value::I32(7)
    );
    assert!(matches!(
        vm.call_by_name("ping", vec![slime_vm::Value::I32(512)]),
        Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })
    ));

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit mutual");
    let harness = r#"
#include <stdlib.h>
extern int32_t ping(int32_t);
int main(int argc, char **argv) {
    int32_t n = argc > 1 ? (int32_t)strtol(argv[1], 0, 10) : 0;
    return ping(n) == 7 ? 0 : 2;
}
"#;
    let bin = temp_bin("mutual");
    compile_native(&emitted.llvm_ir, &bin, &opts, Some(harness)).expect("compile mutual");
    let ok = Command::new(&bin).arg("511").status().expect("run 511");
    let bad = Command::new(&bin).arg("512").status().expect("run 512");
    let _ = std::fs::remove_file(&bin);
    assert_eq!(ok.code(), Some(0), "ping(511) must succeed, got {ok:?}");
    assert_eq!(
        bad.code(),
        Some(100 + TrapCode::OutOfMemory as i32),
        "ping(512) must trap OutOfMemory (107), got {bad:?}"
    );
}

#[test]
fn proof_native_big_frame_under_512_traps_oom_not_sigsegv() {
    let m = big_frame_recursive_module();
    let status = run_native_with_arg(&m, "big_rec", TrapMode::TrapCode, 400, "big_frame");
    assert_eq!(
        status.code(),
        Some(100 + TrapCode::OutOfMemory as i32),
        "400 * 32 KiB stack frames must trap OutOfMemory (107), not succeed/SIGSEGV, got {status:?}"
    );
}

#[test]
fn proof_wasm32_trap_code_emits_depth_check_and_buffer_uses_checked_mul() {
    let rec = self_recursive_module();
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        wasm_exports: vec!["rec".into()],
        ..Default::default()
    };
    let w_em = emit_module(&rec, &w_opts).expect("emit wasm rec");
    assert!(
        w_em.llvm_ir.contains("@__slime_depth") && w_em.llvm_ir.contains("icmp ult i32"),
        "wasm32 TrapCode recursive fn must check call depth"
    );

    let buf_mod = buffer_try_reserve_module();
    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..Default::default()
    };
    let b_em = emit_module(&buf_mod, &n_opts).expect("emit buf");
    assert!(
        b_em.llvm_ir.contains("@llvm.umul.with.overflow.i64"),
        "buffer allocation byte size computation must use checked mul:\n{}",
        b_em.llvm_ir
    );
}
