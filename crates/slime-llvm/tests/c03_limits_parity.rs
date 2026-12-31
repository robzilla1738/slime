//! Comprehensive C03 LLVM checks: zero-overhead acyclic DAG elision, caller-to-cycle
//! and cycle-to-leaf exact depth parity, checked byte-size math in buffer/columns/tables,
//! `grow_slots` rollback hygiene, and native `PTRDIFF_MAX` allocation guard.

use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    BinOp, BufferLayout, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span,
    Statement, StructDef, StructId, TableDef, TableId, Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmConfig, VmError};
use std::process::Command;

fn sp() -> Span {
    Span::synthetic()
}

fn entry_calls_rec_calls_leaf_module() -> Module {
    let mut m = Module::new("c03_chain");
    // f0: entry(n) -> rec(n)
    let mut entry_fn = Function::new("entry_fn", Type::I32, sp());
    entry_fn.is_pub = true;
    let en = entry_fn.add_param("n", Type::I32, false, sp());
    let er = entry_fn.add_local("r", Type::I32, false, sp());
    let eb = entry_fn.add_block();
    let ed = entry_fn.add_block();
    entry_fn.entry_block = eb;
    entry_fn.block_mut(eb).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(1)),
        args: vec![Operand::copy_local(en)],
        dst: Some(Place::local(er)),
        next: ed,
        span: sp(),
    });
    entry_fn.block_mut(ed).set_term(Terminator::Return {
        value: Operand::copy_local(er),
        span: sp(),
    });
    let f0 = m.add_function(entry_fn);

    // f1: rec(n) -> if n <= 0 { leaf() } else { rec(n - 1) }
    let mut rec_fn = Function::new("rec", Type::I32, sp());
    let n = rec_fn.add_param("n", Type::I32, false, sp());
    let cond = rec_fn.add_local("cond", Type::Bool, false, sp());
    let next = rec_fn.add_local("next", Type::I32, false, sp());
    let sub = rec_fn.add_local("sub", Type::I32, false, sp());
    let r_entry = rec_fn.add_block();
    let r_base = rec_fn.add_block();
    let r_step = rec_fn.add_block();
    let r_done = rec_fn.add_block();
    rec_fn.entry_block = r_entry;
    rec_fn.block_mut(r_entry).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    rec_fn.block_mut(r_entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: r_base,
        else_block: r_step,
        span: sp(),
    });
    rec_fn.block_mut(r_base).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(2)),
        args: vec![],
        dst: Some(Place::local(sub)),
        next: r_done,
        span: sp(),
    });
    rec_fn.block_mut(r_step).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    rec_fn.block_mut(r_step).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(1)),
        args: vec![Operand::copy_local(next)],
        dst: Some(Place::local(sub)),
        next: r_done,
        span: sp(),
    });
    rec_fn.block_mut(r_done).set_term(Terminator::Return {
        value: Operand::copy_local(sub),
        span: sp(),
    });
    m.add_function(rec_fn);

    // f2: leaf() -> 99
    let mut leaf = Function::new("leaf", Type::I32, sp());
    let lb = leaf.add_block();
    leaf.entry_block = lb;
    leaf.block_mut(lb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(99)),
        span: sp(),
    });
    m.add_function(leaf);
    m.entry_points.push(f0);
    m
}

fn acyclic_small_module() -> Module {
    let mut m = Module::new("c03_acyclic");
    let mut f = Function::new("main", Type::I32, sp());
    f.is_pub = true;
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn collections_module() -> Module {
    let mut m = Module::new("c03_cols");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Pair".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::U64, default_value: None, span: sp() },
            FieldDef { name: "b".into(), ty: Type::U64, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let t_elem = m.add_table_type("pair_tbl", Type::Struct(sid));
    m.tables.push(TableDef {
        id: TableId(0),
        name: "pairs".into(),
        elem_type: t_elem,
    });
    let b_elem = m.add_table_type("buf_u64", Type::U64);
    m.table_types[b_elem.index()].buffer = Some(BufferLayout { narrow_bits: None });
    m.tables.push(TableDef {
        id: TableId(1),
        name: "buf".into(),
        elem_type: b_elem,
    });

    let mut f = Function::new("exercise", Type::Bool, sp());
    f.is_pub = true;
    let add = f.add_param("add", Type::U32, false, sp());
    let t = f.add_local("t", Type::Table(t_elem), false, sp());
    let b = f.add_local("b", Type::Table(b_elem), false, sp());
    let c = f.add_local("c", Type::Columns(t_elem), false, sp());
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
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(b),
        rvalue: Rvalue::TableNew {
            table_id: TableId(1),
            capacity: Operand::Const(ConstValue::U32(2)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::TableReserve {
        table: Place::local(b),
        additional: Operand::copy_local(add),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::ColumnsNew {
            elem_type: t_elem,
            capacity: Operand::Const(ConstValue::U32(2)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::ColumnsReserve {
        columns: Place::local(c),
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

#[test]
fn acyclic_small_module_emits_zero_depth_or_stack_globals() {
    let m = acyclic_small_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        ..Default::default()
    };
    let em = emit_module(&m, &opts).expect("emit");
    assert!(!em.llvm_ir.contains("@__slime_depth"));
    assert!(!em.llvm_ir.contains("@__slime_stack_bytes"));
}

#[test]
fn entry_rec_leaf_exact_depth_509_ok_and_510_traps_in_leaf_on_vm_and_llvm() {
    // Call stack depth: entry_fn (0) -> rec(n) (1) -> ... -> rec(0) (n+1) -> leaf() (n+2).
    // With max_call_depth = 512: n=509 reaches leaf at depth 511 (OK); n=510 reaches leaf at 512 (TRAP).
    let m = entry_calls_rec_calls_leaf_module();
    let mut vm = Vm::with_config(&m, VmConfig::default());
    assert_eq!(vm.call_by_name("entry_fn", vec![Value::I32(509)]).expect("vm 509"), Value::I32(99));
    assert!(matches!(
        vm.call_by_name("entry_fn", vec![Value::I32(510)]),
        Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })
    ));

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..Default::default()
    };
    let em = emit_module(&m, &opts).expect("emit");
    assert!(
        !em.llvm_ir.contains("memory(none)"),
        "depth-checked functions must not carry memory(none):\n{}",
        em.llvm_ir
    );
    assert!(
        !em.llvm_ir.contains("speculatable"),
        "depth-checked functions must not carry speculatable:\n{}",
        em.llvm_ir
    );
    let harness = r#"
#include <stdlib.h>
extern int32_t entry_fn(int32_t);
int main(int argc, char **argv) {
    int32_t n = argc > 1 ? (int32_t)strtol(argv[1], 0, 10) : 0;
    return entry_fn(n) == 99 ? 0 : 2;
}
"#;
    let bin = std::env::temp_dir().join(format!("slime_c03_chain_{}", std::process::id()));
    compile_native(&em.llvm_ir, &bin, &opts, Some(harness)).expect("compile");
    let ok = Command::new(&bin).arg("509").status().expect("run 509");
    let bad = Command::new(&bin).arg("510").status().expect("run 510");
    let _ = std::fs::remove_file(&bin);
    assert_eq!(ok.code(), Some(0), "entry_fn(509) must succeed, got {ok:?}");
    assert_eq!(
        bad.code(),
        Some(100 + TrapCode::OutOfMemory as i32),
        "entry_fn(510) must trap OutOfMemory (107) in leaf, got {bad:?}"
    );
}

#[test]
fn collections_ir_uses_checked_mul_grow_slots_rollback_and_ptrdiff_guard() {
    let m = collections_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..Default::default()
    };
    let em = emit_module(&m, &opts).expect("emit");
    assert!(em.llvm_ir.contains("icmp ugt i64 %bytes, 9223372036854775807"));
    assert!(em.llvm_ir.contains("gs_oom_free_s:"));
    assert!(em.llvm_ir.contains("@llvm.umul.with.overflow.i64"));
}

#[test]
fn acyclic_dag_10x1mib_traps_oom_not_sigsegv_at_o0() {
    let mut m = Module::new("c03_dag_10x1mib");
    let big_arr = Type::Array(Box::new(Type::U64), 128 * 1024); // 1 MiB
    for i in 0..10u32 {
        let mut f = Function::new(format!("dag_{i}"), Type::I32, sp());
        f.is_pub = i == 0;
        let buf = f.add_local("buf", big_arr.clone(), true, sp());
        let i0 = f.add_local("i0", Type::U32, false, sp());
        let entry = f.add_block();
        f.entry_block = entry;
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(i0),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
            span: sp(),
        });
        let mut idx0 = Place::local(buf);
        idx0.projections.push(slime_mir::Projection::Index(i0));
        f.block_mut(entry).push(Statement::Assign {
            place: idx0,
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(i as u64 + 1))),
            span: sp(),
        });
        if i + 1 < 10 {
            let sub = f.add_local("sub", Type::I32, false, sp());
            let done = f.add_block();
            f.block_mut(entry).set_term(Terminator::Call {
                callee: Operand::FuncRef(slime_mir::FuncId(i + 1)),
                args: vec![],
                dst: Some(Place::local(sub)),
                next: done,
                span: sp(),
            });
            f.block_mut(done).set_term(Terminator::Return {
                value: Operand::copy_local(sub),
                span: sp(),
            });
        } else {
            f.block_mut(entry).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::I32(1)),
                span: sp(),
            });
        }
        let fid = m.add_function(f);
        if i == 0 {
            m.entry_points.push(fid);
        }
    }
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..Default::default()
    };
    let em = emit_module(&m, &opts).expect("emit dag");
    let harness = r#"
extern int32_t dag_0(void);
int main(void) { return dag_0() == 1 ? 0 : 2; }
"#;
    let bin = std::env::temp_dir().join(format!("slime_c03_dag10_{}", std::process::id()));
    compile_native(&em.llvm_ir, &bin, &opts, Some(harness)).expect("compile dag");
    let status = Command::new(&bin).status().expect("run dag");
    let _ = std::fs::remove_file(&bin);
    assert_eq!(
        status.code(),
        Some(100 + TrapCode::OutOfMemory as i32),
        "10x1 MiB acyclic DAG must trap OutOfMemory (107), not SIGSEGV, got {status:?}"
    );
}

#[test]
fn task_worker_failure_trap_code_avoids_frame_restore_symbol() {
    let mut m = Module::new("c03_worker_trap_code");
    let mut spawn = Function::new("spawn_wrapper", Type::I32, sp());
    spawn.is_pub = true;
    spawn.intrinsic = Some(slime_mir::MirIntrinsic::TaskSpawn {
        task_fn: slime_mir::FuncId(1),
        on_cancel: None,
        discard: None,
    });
    let sb = spawn.add_block();
    spawn.entry_block = sb;
    spawn.block_mut(sb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(),
    });
    let mut worker = Function::new("worker", Type::I32, sp());
    let wb = worker.add_block();
    let wtrap = worker.add_block();
    worker.entry_block = wb;
    worker.block_mut(wb).set_term(Terminator::Branch {
        cond: Operand::Const(ConstValue::Bool(true)),
        then_block: wtrap,
        else_block: wtrap,
        span: sp(),
    });
    worker.block_mut(wtrap).set_term(Terminator::Trap {
        code: TrapCode::Panic,
        span: sp(),
    });
    let f0 = m.add_function(spawn);
    m.add_function(worker);
    m.entry_points.push(f0);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..Default::default()
    };
    let em = emit_module(&m, &opts).expect("emit worker");
    assert!(
        !em.llvm_ir.contains("__slime_frame_restore"),
        "TrapMode::TrapCode task worker must not emit __slime_frame_restore:\n{}",
        em.llvm_ir
    );
}

#[test]
fn wasm32_big_frame_uses_link_time_max_stack_bytes_global() {
    let mut m = Module::new("wasm_max_stack");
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
    let mut idx0 = Place::local(buf);
    idx0.projections.push(slime_mir::Projection::Index(i0));
    f.block_mut(rec).push(Statement::Assign {
        place: idx0,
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

    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..Default::default()
    };
    let em = emit_module(&m, &opts).expect("emit wasm32");
    assert!(em.llvm_ir.contains("@__slime_max_stack_bytes = weak global i64"));
    assert!(em.llvm_ir.contains("load i64, ptr @__slime_max_stack_bytes, align 8"));
}
