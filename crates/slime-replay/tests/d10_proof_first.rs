//! Proof-first baseline for D10 (named atomic orderings + weak-memory model checker).
//!
//! - Control: `slime-vm` executes a Store-Buffering (SB) program over built-in
//!   `AtomicU64` under every seeded `TaskSchedule` and never observes `(0, 0)`
//!   because built-in atomics are sequentially consistent and serial.
//! - Failing proofs (before D10): neither `std/atomic/` nor
//!   `crates/slime-replay/src/weakmem/` exists in the baseline checkout.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use slime_mir::{
    verify_all, BinOp, ConstValue, FuncId, Function, GlobalDef, GlobalId, LocalId, MirIntrinsic,
    Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};
use slime_vm::{NullCapabilities, TaskSchedule, Value, Vm};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn add_global_u64(m: &mut Module, name: &str) -> GlobalId {
    m.add_global(GlobalDef {
        id: GlobalId(0),
        name: name.into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: Span::synthetic(),
    })
}

fn add_intr(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type, bool)>,
    ret: Type,
    intr: MirIntrinsic,
) -> FuncId {
    let span = Span::synthetic();
    let mut f = Function::new(name, ret, span);
    for (pname, pty, is_ref) in params {
        f.add_param(pname, pty, is_ref, span);
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn call_ret(
    f: &mut Function,
    bb: slime_mir::BlockId,
    callee: FuncId,
    args: Vec<Operand>,
    dst: Option<LocalId>,
    next: slime_mir::BlockId,
) {
    f.block_mut(bb).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: dst.map(Place::local),
        next,
        span: Span::synthetic(),
    });
}

fn build_sb_worker(
    m: &mut Module,
    name: &str,
    store_g: GlobalId,
    load_g: GlobalId,
    out_g: GlobalId,
    a_store: FuncId,
    a_load: FuncId,
) -> FuncId {
    let span = Span::synthetic();
    let mut f = Function::new(name, Type::I32, span);
    let _ctx = f.add_param("ctx", Type::U64, false, span);
    let b0 = f.add_block();
    let b1 = f.add_block();
    let b2 = f.add_block();
    let b3 = f.add_block();
    let hs = f.add_local("hs", Type::U64, false, span);
    let hl = f.add_local("hl", Type::U64, false, span);
    let rv = f.add_local("rv", Type::U64, false, span);
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(hs),
        rvalue: Rvalue::ReadGlobal(store_g),
        span,
    });
    call_ret(
        &mut f,
        b0,
        a_store,
        vec![Operand::copy_local(hs), Operand::Const(ConstValue::U64(1))],
        None,
        b1,
    );
    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(hl),
        rvalue: Rvalue::ReadGlobal(load_g),
        span,
    });
    call_ret(&mut f, b1, a_load, vec![Operand::copy_local(hl)], Some(rv), b2);
    f.block_mut(b2).push(Statement::WriteGlobal {
        global: out_g,
        value: Operand::copy_local(rv),
        span,
    });
    f.block_mut(b2).set_term(Terminator::Goto(b3));
    f.block_mut(b3).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m.add_function(f)
}

/// Passing control: built-in `AtomicU64` + `TaskSchedule` enforces SeqCst, so
/// SB (`x=1; r1=y || y=1; r2=x`) only observes `(0, 1)`, `(1, 0)`, or `(1, 1)`
/// — never the weak `(0, 0)` store-buffering outcome.
#[test]
fn control_vm_seqcst_sb_never_observes_weak_zero_zero() {
    let span = Span::synthetic();
    let mut m = Module::new("d10_sb_control");
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_store = add_intr(&mut m, "a_store", vec![("h", Type::U64, false), ("v", Type::U64, false)], Type::Unit, MirIntrinsic::AtomicU64Store);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);

    let gx = add_global_u64(&mut m, "g_x");
    let gy = add_global_u64(&mut m, "g_y");
    let gr1 = add_global_u64(&mut m, "g_r1");
    let gr2 = add_global_u64(&mut m, "g_r2");

    let t1 = build_sb_worker(&mut m, "t1", gx, gy, gr1, a_store, a_load);
    let t2 = build_sb_worker(&mut m, "t2", gy, gx, gr2, a_store, a_load);
    let scope = add_intr(
        &mut m,
        "scope",
        vec![("ctx", Type::U64, false)],
        Type::I32,
        MirIntrinsic::TaskScopeRun { tasks: vec![t1, t2], on_cancel: vec![] },
    );

    let mut main = Function::new("main", Type::U64, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    let hx = main.add_local("hx", Type::U64, false, span);
    let hy = main.add_local("hy", Type::U64, false, span);
    let r1 = main.add_local("r1", Type::U64, false, span);
    let r2 = main.add_local("r2", Type::U64, false, span);
    let shifted = main.add_local("shifted", Type::U64, false, span);
    let packed = main.add_local("packed", Type::U64, false, span);
    call_ret(&mut main, b0, a_new, vec![Operand::Const(ConstValue::U64(0))], Some(hx), b1);
    main.block_mut(b1).push(Statement::WriteGlobal {
        global: gx,
        value: Operand::copy_local(hx),
        span,
    });
    call_ret(&mut main, b1, a_new, vec![Operand::Const(ConstValue::U64(0))], Some(hy), b2);
    main.block_mut(b2).push(Statement::WriteGlobal {
        global: gy,
        value: Operand::copy_local(hy),
        span,
    });
    call_ret(&mut main, b2, scope, vec![Operand::Const(ConstValue::U64(0))], None, b3);
    main.block_mut(b3).push(Statement::Assign {
        place: Place::local(r1),
        rvalue: Rvalue::ReadGlobal(gr1),
        span,
    });
    main.block_mut(b3).push(Statement::Assign {
        place: Place::local(r2),
        rvalue: Rvalue::ReadGlobal(gr2),
        span,
    });
    main.block_mut(b3).push(Statement::Assign {
        place: Place::local(shifted),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Shl,
            lhs: Operand::copy_local(r1),
            rhs: Operand::Const(ConstValue::U32(1)),
        },
        span,
    });
    main.block_mut(b3).push(Statement::Assign {
        place: Place::local(packed),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::BitOr,
            lhs: Operand::copy_local(shifted),
            rhs: Operand::copy_local(r2),
        },
        span,
    });
    main.block_mut(b3).set_term(Terminator::Return {
        value: Operand::copy_local(packed),
        span,
    });
    m.add_function(main);

    verify_all(&mut m).expect("verify SB control MIR");

    let mut observed = BTreeSet::new();
    for seed in 0u64..32 {
        let mut sched = TaskSchedule::seeded(seed);
        let mut vm = Vm::new(&m);
        let mut caps = NullCapabilities;
        let out = vm
            .call_scheduled_with_caps("main", vec![], &mut sched, &mut caps, None)
            .expect("SB control executes");
        let Value::U64(bits) = out else {
            panic!("expected U64, got {out:?}");
        };
        observed.insert(bits);
    }
    assert!(
        !observed.contains(&0),
        "SeqCst VM unexpectedly produced weak (0, 0) outcome: {observed:?}"
    );
    assert!(!observed.is_empty());
}

/// Proof-first gap 1: `std/atomic` package with named memory orderings must exist.
#[test]
fn proof_first_std_atomic_declares_named_orderings() {
    let root = repo_root();
    let manifest = root.join("std/atomic/slime.toml");
    let lib = root.join("std/atomic/src/lib.slime");
    assert!(manifest.is_file(), "missing {}", manifest.display());
    assert!(lib.is_file(), "missing {}", lib.display());
    let src = fs::read_to_string(&lib).expect("read std/atomic/src/lib.slime");
    for name in ["Relaxed", "Acquire", "Release", "AcqRel", "SeqCst", "OrderError"] {
        assert!(src.contains(name), "std/atomic missing `{name}`");
    }
}

/// Proof-first gap 2: `crates/slime-replay/src/weakmem` checker must exist and be exported.
#[test]
fn proof_first_weakmem_module_declared() {
    let root = repo_root();
    let weakmem_mod = root.join("crates/slime-replay/src/weakmem/mod.rs");
    let replay_lib = root.join("crates/slime-replay/src/lib.rs");
    assert!(weakmem_mod.is_file(), "missing {}", weakmem_mod.display());
    let lib_src = fs::read_to_string(&replay_lib).expect("read slime-replay lib.rs");
    assert!(
        lib_src.contains("pub mod weakmem;"),
        "slime-replay/src/lib.rs does not export `pub mod weakmem;`"
    );
}
