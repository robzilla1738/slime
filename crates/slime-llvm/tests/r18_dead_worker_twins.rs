//! Regression test verifying `Workers` omits dead non-worker LLVM IR copies
//! only for internal functions unreachable outside specialized worker graphs,
//! while retaining every non-worker caller, export, address-taken target,
//! cleanup/callback target, and `--debug` DWARF copy.
#![allow(clippy::unwrap_used, missing_docs)]

use slime_diagnostics::SourceMap;
use slime_llvm::{emit_module, emit_module_with_sources, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    ConstValue, FuncId, FuncSig, Function, MirIntrinsic, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, TrapCode, Type,
};

fn has_def(ir: &str, name: &str) -> bool {
    let needle = format!("@{name}(");
    ir.lines().any(|l| l.starts_with("define ") && l.contains(&needle))
}

fn add_trapping_fn(
    m: &mut Module,
    name: &str,
    is_pub: bool,
    ret_ty: Type,
    params: &[Type],
    sp: Span,
) -> FuncId {
    let mut f = Function::new(name, ret_ty, sp);
    f.is_pub = is_pub;
    for (i, ty) in params.iter().enumerate() {
        f.add_param(format!("p{i}"), ty.clone(), false, sp);
    }
    let b0 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).set_term(Terminator::Trap {
        code: TrapCode::Panic,
        span: sp,
    });
    m.add_function(f)
}

fn build_module(sp: Span) -> (Module, [FuncId; 6]) {
    let mut m = Module::new("r18_dead_worker_twins");
    let worker_only_helper = add_trapping_fn(&mut m, "worker_only_helper", false, Type::I32, &[], sp);
    let shared_helper = add_trapping_fn(&mut m, "shared_helper", false, Type::I32, &[], sp);
    let worker_called_by_dead = add_trapping_fn(&mut m, "worker_called_by_dead", false, Type::I32, &[], sp);
    let addr_taken_worker = add_trapping_fn(&mut m, "addr_taken_worker", false, Type::I32, &[], sp);
    let cancel_cb = add_trapping_fn(&mut m, "cancel_cb", false, Type::Unit, &[Type::U64], sp);
    let discard_cb = add_trapping_fn(&mut m, "discard_cb", false, Type::Unit, &[Type::U64], sp);
    let pub_worker = add_trapping_fn(&mut m, "pub_worker", true, Type::I32, &[Type::U64], sp);

    let mut worker_entry = Function::new("worker_only_entry", Type::I32, sp);
    worker_entry.add_param("ctx", Type::U64, false, sp);
    let b0 = worker_entry.add_block();
    let b1 = worker_entry.add_block();
    let b2 = worker_entry.add_block();
    let b3 = worker_entry.add_block();
    let b4 = worker_entry.add_block();
    let tmp = worker_entry.add_local("t", Type::I32, false, sp);
    worker_entry.entry_block = b0;
    for (bb, next, callee) in [
        (b0, b1, worker_only_helper),
        (b1, b2, shared_helper),
        (b2, b3, worker_called_by_dead),
        (b3, b4, addr_taken_worker),
    ] {
        worker_entry.block_mut(bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(callee),
            args: vec![],
            dst: Some(Place::local(tmp)),
            next,
            span: sp,
        });
    }
    worker_entry.block_mut(b4).set_term(Terminator::Return {
        value: Operand::copy_local(tmp),
        span: sp,
    });
    let worker_only_entry = m.add_function(worker_entry);

    // Dead non-worker caller ensures a specialized callee still referenced by
    // any emitted non-worker body keeps its normal symbol definition.
    let mut dead = Function::new("dead_non_worker", Type::I32, sp);
    let db0 = dead.add_block();
    let db1 = dead.add_block();
    let dt = dead.add_local("t", Type::I32, false, sp);
    dead.entry_block = db0;
    dead.block_mut(db0).set_term(Terminator::Call {
        callee: Operand::FuncRef(worker_called_by_dead),
        args: vec![],
        dst: Some(Place::local(dt)),
        next: db1,
        span: sp,
    });
    dead.block_mut(db1).set_term(Terminator::Return {
        value: Operand::copy_local(dt),
        span: sp,
    });
    m.add_function(dead);

    let mut spawn_fn = Function::new("spawn_worker", Type::U64, sp);
    spawn_fn.add_param("scope", Type::U64, false, sp);
    spawn_fn.add_param("ctx", Type::U64, false, sp);
    spawn_fn.intrinsic = Some(MirIntrinsic::TaskSpawn {
        task_fn: worker_only_entry,
        on_cancel: Some(cancel_cb),
        discard: Some(discard_cb),
    });
    let spawn_id = m.add_function(spawn_fn);

    let mut scope_fn = Function::new("scope_worker", Type::I32, sp);
    scope_fn.add_param("ctx", Type::U64, false, sp);
    scope_fn.intrinsic = Some(MirIntrinsic::TaskScopeRun {
        tasks: vec![pub_worker],
        on_cancel: vec![],
    });
    let scope_id = m.add_function(scope_fn);

    let mut main_fn = Function::new("main_fn", Type::I32, sp);
    main_fn.is_pub = true;
    let mb0 = main_fn.add_block();
    let mb1 = main_fn.add_block();
    let mb2 = main_fn.add_block();
    let mb3 = main_fn.add_block();
    let mb4 = main_fn.add_block();
    let mt = main_fn.add_local("t", Type::I32, false, sp);
    let mu = main_fn.add_local("u", Type::U64, false, sp);
    let fn_sig = m.intern_sig(FuncSig {
        params: vec![],
        ret: Type::I32,
    });
    let fp = main_fn.add_local("fp", Type::Func(fn_sig), false, sp);
    main_fn.entry_block = mb0;
    main_fn.block_mut(mb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(spawn_id),
        args: vec![Operand::Const(ConstValue::U64(0)), Operand::Const(ConstValue::U64(0))],
        dst: Some(Place::local(mu)),
        next: mb1,
        span: sp,
    });
    main_fn.block_mut(mb1).set_term(Terminator::Call {
        callee: Operand::FuncRef(scope_id),
        args: vec![Operand::Const(ConstValue::U64(0))],
        dst: Some(Place::local(mt)),
        next: mb2,
        span: sp,
    });
    main_fn.block_mut(mb2).set_term(Terminator::Call {
        callee: Operand::FuncRef(shared_helper),
        args: vec![],
        dst: Some(Place::local(mt)),
        next: mb3,
        span: sp,
    });
    main_fn.block_mut(mb3).push(Statement::Assign {
        place: Place::local(fp),
        rvalue: Rvalue::Use(Operand::FuncRef(addr_taken_worker)),
        span: sp,
    });
    main_fn.block_mut(mb3).set_term(Terminator::Call {
        callee: Operand::copy_local(fp),
        args: vec![],
        dst: Some(Place::local(mt)),
        next: mb4,
        span: sp,
    });
    main_fn.block_mut(mb4).set_term(Terminator::Return {
        value: Operand::copy_local(mt),
        span: sp,
    });
    let main_id = m.add_function(main_fn);
    m.entry_points.push(main_id);

    (
        m,
        [
            worker_only_entry,
            worker_only_helper,
            shared_helper,
            worker_called_by_dead,
            addr_taken_worker,
            pub_worker,
        ],
    )
}

#[test]
fn omits_only_dead_non_worker_twins_and_keeps_debug_copies() {
    let mut sources = SourceMap::new();
    let fid = sources.add_file("r18.slime", "pub fn main_fn() -> i32 { 0 }\n");
    let (m, ids) = build_module(Span::new(fid.0, 0, 1));
    let [
        worker_only_entry,
        worker_only_helper,
        shared_helper,
        worker_called_by_dead,
        addr_taken_worker,
        pub_worker,
    ] = ids;

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit native IR").llvm_ir;

    for id in [
        worker_only_entry,
        worker_only_helper,
        shared_helper,
        worker_called_by_dead,
        addr_taken_worker,
        pub_worker,
    ] {
        let wname = format!("__slime.worker.{}", id.0);
        assert!(has_def(&ir, &wname), "missing worker copy `{wname}`:\n{ir}");
    }

    assert!(!has_def(&ir, "worker_only_entry"), "dead normal twin emitted:\n{ir}");
    assert!(!has_def(&ir, "worker_only_helper"), "dead normal twin emitted:\n{ir}");

    for kept in [
        "shared_helper",
        "worker_called_by_dead",
        "addr_taken_worker",
        "cancel_cb",
        "discard_cb",
        "pub_worker",
    ] {
        assert!(has_def(&ir, kept), "needed normal copy `{kept}` dropped:\n{ir}");
    }

    // Once tree-shaking removes `dead_non_worker`, `worker_called_by_dead` is
    // worker-only too and its duplicate normal copy is omitted.
    let shaken_opts = CodegenOptions {
        tree_shake: true,
        ..opts.clone()
    };
    let shaken_ir = emit_module(&m, &shaken_opts).expect("emit shaken IR").llvm_ir;
    assert!(!has_def(&shaken_ir, "worker_called_by_dead"), "shaken worker-only twin emitted");

    let dbg_ir = emit_module_with_sources(&m, &opts, Some(&sources))
        .expect("emit debug native IR")
        .llvm_ir;
    assert!(has_def(&dbg_ir, "worker_only_entry"), "debug mode must retain normal copy");
    assert!(has_def(&dbg_ir, "worker_only_helper"), "debug mode must retain normal copy");
}
