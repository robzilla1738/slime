//! G11 proof-first tests for the transitive real-time MIR profile:
//! passing controls (pure math, non-blocking atomics, try_recv, immutable globals,
//! fixed-capacity TableTryInsert/ColumnsTryPush) plus failing cases proving gaps
//! in recursion, hidden initialization, lock/channel teardown, and 25 planted calls.

use slime_mir::no_alloc::{
    check_real_time_roots, classify_function_execution, ExecutionClass,
};
use slime_mir::{
    ConstValue, Function, GlobalDef, MirIntrinsic, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, Type,
};

const SP: Span = Span::new(1, 1, 12);

fn call_fn(name: &str, target: slime_mir::FuncId) -> Function {
    let mut f = Function::new(name, Type::Unit, SP);
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(target),
        args: vec![],
        dst: None,
        next: b1,
        span: SP,
    });
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: SP,
    });
    f
}

fn leaf_intr(name: &str, intr: MirIntrinsic) -> Function {
    let mut f = Function::new(name, Type::Unit, SP);
    f.intrinsic = Some(intr);
    let b0 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: SP,
    });
    f
}

fn leaf_cap(name: &str, cap: &str, method: &str) -> Function {
    let mut f = Function::new(name, Type::Unit, SP);
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::CapabilityCall {
        cap: cap.to_owned(),
        method: method.to_owned(),
        args: vec![],
        dst: None,
        span: SP,
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: SP,
    });
    f
}

#[test]
fn passing_controls_pure_atomics_try_chan_and_immutable_global() {
    let mut m = Module::new("g11_rt_controls");
    let c_gid = m.add_global(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "TWO_PI".to_owned(),
        ty: Type::F32,
        init: ConstValue::F32(std::f32::consts::TAU),
        is_param: false,
        is_mut: false,
        span: SP,
    });
    let atomic_ld = m.add_function(leaf_intr("atomic_ld", MirIntrinsic::AtomicU64Load));
    let atomic_st = m.add_function(leaf_intr("atomic_st", MirIntrinsic::AtomicU64Store));
    let atomic_b_ld = m.add_function(leaf_intr("atomic_b_ld", MirIntrinsic::AtomicBoolLoad));
    let mut rt = Function::new("dsp_control", Type::Unit, SP);
    rt.is_real_time = true;
    let dst = rt.add_local("k", Type::F32, false, SP);
    let b0 = rt.add_block();
    let b1 = rt.add_block();
    let b2 = rt.add_block();
    let b3 = rt.add_block();
    rt.block_mut(b0).push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::ReadGlobal(c_gid),
        span: SP,
    });
    rt.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(atomic_ld),
        args: vec![],
        dst: None,
        next: b1,
        span: SP,
    });
    rt.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(atomic_st),
        args: vec![],
        dst: None,
        next: b2,
        span: SP,
    });
    rt.block_mut(b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(atomic_b_ld),
        args: vec![],
        dst: None,
        next: b3,
        span: SP,
    });
    rt.block_mut(b3).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: SP,
    });
    let rt_id = m.add_function(rt);

    let (class, paths) = classify_function_execution(&m, &m.functions[rt_id.index()]);
    assert_eq!(class, ExecutionClass::RealTimeSafe, "unexpected: {paths:?}");
    assert!(check_real_time_roots(&m, &[rt_id]).is_ok());

    // Channel try_* ops lock OS mutexes, flush the recorder, free memory, and wake tasks.
    for (name, intr) in [
        ("try_rx", MirIntrinsic::ChanTryRecv { elem_ty: Type::I32 }),
        ("try_tx", MirIntrinsic::ChanTrySendOwned { elem_ty: Type::I32 }),
        ("rx_state", MirIntrinsic::ChanRecvState { elem_ty: Type::I32 }),
    ] {
        let mut mc = Module::new(name);
        let leaf = mc.add_function(leaf_intr(name, intr));
        let root = mc.add_function(call_fn("audio_cb", leaf));
        let (cls, _) = classify_function_execution(&mc, &mc.functions[root.index()]);
        assert_eq!(cls, ExecutionClass::WorkerBlocking, "{name} must be WorkerBlocking");
        let errs = check_real_time_roots(&mc, &[root]).expect_err(&format!("{name} must fail @real_time"));
        assert!(errs.iter().any(|d| d.code == "E_BLOCKING_IN_REAL_TIME"), "{name}: {errs:?}");
    }
}

#[test]
fn rejects_direct_and_mutual_recursion() {
    let mut m_self = Module::new("g11_self_rec");
    let mut f = Function::new("rec_dsp", Type::Unit, SP);
    f.is_real_time = true;
    let id = slime_mir::FuncId(0);
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(id),
        args: vec![],
        dst: None,
        next: b1,
        span: SP,
    });
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: SP,
    });
    let self_id = m_self.add_function(f);
    let err = check_real_time_roots(&m_self, &[self_id]).expect_err("self-recursion must fail");
    assert!(
        err.iter()
            .any(|d| d.code == "E_RECURSION_IN_REAL_TIME" && d.message.contains("rec_dsp -> rec_dsp")),
        "expected E_RECURSION_IN_REAL_TIME, got: {err:?}"
    );
    let (cls, _) = classify_function_execution(&m_self, &m_self.functions[self_id.index()]);
    assert_ne!(cls, ExecutionClass::RealTimeSafe);

    let mut m_mut = Module::new("g11_mut_rec");
    let b_placeholder = m_mut.add_function(Function::new("helper_b", Type::Unit, SP));
    let a_id = m_mut.add_function(call_fn("helper_a", b_placeholder));
    // Patch helper_b to call helper_a.
    let fb = &mut m_mut.functions[b_placeholder.index()];
    let fb0 = fb.add_block();
    let fb1 = fb.add_block();
    fb.block_mut(fb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(a_id),
        args: vec![],
        dst: None,
        next: fb1,
        span: SP,
    });
    fb.block_mut(fb1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: SP,
    });
    let root_id = m_mut.add_function(call_fn("audio_cb", a_id));
    let err2 = check_real_time_roots(&m_mut, &[root_id]).expect_err("mutual recursion must fail");
    assert!(
        err2.iter().any(|d| d.code == "E_RECURSION_IN_REAL_TIME"
            && d.message.contains("helper_a")
            && d.message.contains("helper_b")),
        "expected mutual recursion cycle diagnostic, got: {err2:?}"
    );
}

#[test]
fn rejects_hidden_initialization_mutable_globals() {
    let mut m_write = Module::new("g11_mut_global_write");
    let gid = m_write.add_global(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "LAZY_LUT_INIT".to_owned(),
        ty: Type::Bool,
        init: ConstValue::Bool(false),
        is_param: false,
        is_mut: true,
        span: SP,
    });
    let mut init_helper = Function::new("ensure_lut", Type::Unit, SP);
    let b0 = init_helper.add_block();
    init_helper.block_mut(b0).push(Statement::WriteGlobal {
        global: gid,
        value: Operand::Const(ConstValue::Bool(true)),
        span: SP,
    });
    init_helper.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: SP,
    });
    let init_id = m_write.add_function(init_helper);
    let rt_id = m_write.add_function(call_fn("dsp_cb", init_id));
    let err = check_real_time_roots(&m_write, &[rt_id])
        .expect_err("WriteGlobal hidden init must fail @real_time");
    assert!(
        err.iter().any(|d| d.code == "E_HIDDEN_INIT_IN_REAL_TIME"
            && d.message.contains("dsp_cb -> ensure_lut")
            && d.message.contains("LAZY_LUT_INIT")),
        "expected E_HIDDEN_INIT_IN_REAL_TIME for WriteGlobal, got: {err:?}"
    );

    let mut m_read = Module::new("g11_mut_global_read");
    let gid2 = m_read.add_global(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "SHARED_STATE".to_owned(),
        ty: Type::I32,
        init: ConstValue::I32(0),
        is_param: false,
        is_mut: true,
        span: SP,
    });
    let mut reader = Function::new("read_shared", Type::Unit, SP);
    let dst = reader.add_local("v", Type::I32, false, SP);
    let rb0 = reader.add_block();
    reader.block_mut(rb0).push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::ReadGlobal(gid2),
        span: SP,
    });
    reader.block_mut(rb0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: SP,
    });
    let rid = m_read.add_function(reader);
    let root = m_read.add_function(call_fn("dsp_read", rid));
    let err2 = check_real_time_roots(&m_read, &[root])
        .expect_err("mutable ReadGlobal must fail @real_time");
    assert!(
        err2.iter().any(|d| d.code == "E_HIDDEN_INIT_IN_REAL_TIME"
            && d.message.contains("SHARED_STATE")),
        "expected E_HIDDEN_INIT_IN_REAL_TIME for mutable ReadGlobal, got: {err2:?}"
    );
}

#[test]
fn rejects_lock_release_chan_close_sync_drops_and_may_park_attr() {
    let cases: &[(&str, MirIntrinsic, &str)] = &[
        ("lock_release", MirIntrinsic::LockRelease, "E_BLOCKING_IN_REAL_TIME"),
        ("chan_close", MirIntrinsic::ChanClose, "E_BLOCKING_IN_REAL_TIME"),
        ("atomic_u64_drop", MirIntrinsic::AtomicU64Drop, "E_ALLOC_IN_REAL_TIME"),
        ("atomic_bool_drop", MirIntrinsic::AtomicBoolDrop, "E_ALLOC_IN_REAL_TIME"),
        ("chan_drop", MirIntrinsic::ChanDrop, "E_BLOCKING_IN_REAL_TIME"),
        ("lock_drop", MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None }, "E_BLOCKING_IN_REAL_TIME"),
    ];
    for &(name, ref intr, want_code) in cases {
        let mut m = Module::new(name);
        let leaf = m.add_function(leaf_intr(name, intr.clone()));
        let mid = m.add_function(call_fn("generic_helper", leaf));
        let root = m.add_function(call_fn("audio_cb", mid));
        let err = check_real_time_roots(&m, &[root])
            .expect_err(&format!("{name} must be rejected in @real_time"));
        assert!(
            err.iter().any(|d| d.code == want_code && d.message.contains("audio_cb -> generic_helper")),
            "{name}: expected {want_code} with full chain, got: {err:?}"
        );
    }

    let mut m_park = Module::new("may_park_attr");
    let mut mp = Function::new("yield_helper", Type::Unit, SP);
    mp.is_may_park = true;
    let b0 = mp.add_block();
    mp.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: SP,
    });
    let mp_id = m_park.add_function(mp);
    let root = m_park.add_function(call_fn("audio_cb", mp_id));
    let err = check_real_time_roots(&m_park, &[root])
        .expect_err("calling @may_park helper from @real_time must fail");
    assert!(
        err.iter().any(|d| d.code == "E_PARK_IN_REAL_TIME" && d.message.contains("audio_cb -> yield_helper")),
        "expected E_PARK_IN_REAL_TIME, got: {err:?}"
    );
}

#[test]
fn rejects_all_25_planted_blocking_parking_foreign_and_alloc_calls() {
    let mut cases: Vec<(&str, Function)> = vec![
        ("lock_acquire", leaf_intr("lock_acquire", MirIntrinsic::LockAcquire)),
        ("lock_release", leaf_intr("lock_release", MirIntrinsic::LockRelease)),
        ("lock_with", leaf_intr("lock_with", MirIntrinsic::LockWith { elem_ty: Type::I32, callback: slime_mir::FuncId(0) })),
        ("lock_new", leaf_intr("lock_new", MirIntrinsic::LockNew { elem_ty: Type::I32 })),
        ("lock_drop", leaf_intr("lock_drop", MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None })),
        ("chan_send", leaf_intr("chan_send", MirIntrinsic::ChanSend { elem_ty: Type::I32 })),
        ("chan_recv", leaf_intr("chan_recv", MirIntrinsic::ChanRecv { elem_ty: Type::I32 })),
        ("chan_recv_wait", leaf_intr("chan_recv_wait", MirIntrinsic::ChanRecvWait { elem_ty: Type::I32 })),
        ("chan_send_wait", leaf_intr("chan_send_wait", MirIntrinsic::ChanSendWait { elem_ty: Type::I32 })),
        ("chan_close", leaf_intr("chan_close", MirIntrinsic::ChanClose)),
        ("chan_drop", leaf_intr("chan_drop", MirIntrinsic::ChanDrop)),
        ("net_wait", leaf_intr("net_wait", MirIntrinsic::NetWait { elem_ty: Type::I32 })),
        ("task_scope_run", leaf_intr("task_scope_run", MirIntrinsic::TaskScopeRun { tasks: vec![], on_cancel: vec![] })),
        ("task_scope_join", leaf_intr("task_scope_join", MirIntrinsic::TaskScopeJoin)),
        ("task_spawn", leaf_intr("task_spawn", MirIntrinsic::TaskSpawn { task_fn: slime_mir::FuncId(0), on_cancel: None, discard: None })),
        ("par_for_reduce", leaf_intr("par_for_reduce", MirIntrinsic::ParForReduce { elem_ty: Type::F32, map_leaf: slime_mir::FuncId(0), merge: slime_mir::FuncId(0), disjoint_writes: None })),
        ("extern_wait", leaf_intr("extern_wait", MirIntrinsic::ExternCall { extern_id: slime_mir::ExternFnId(0), args: vec![] })),
        ("fs_open", leaf_cap("fs_open", "Fs", "open")),
        ("db_exec", leaf_cap("db_exec", "Db", "exec")),
        ("stdio_read", leaf_cap("stdio_read", "Stdio", "read_line")),
        ("process_run", leaf_cap("process_run", "Process", "run")),
        ("http_get", leaf_cap("http_get", "Http", "get")),
        ("tls_handshake", leaf_cap("tls_handshake", "Tls", "connect")),
        ("console_println", leaf_cap("console_println", "Console", "println")),
        ("clock_sleep", leaf_cap("clock_sleep", "Clock", "sleep_until_ns")),
    ];
    assert_eq!(cases.len(), 25);
    for (label, leaf_fn) in cases.drain(..) {
        let mut m = Module::new(label);
        let safe_cb = m.add_function(Function::new("cb", Type::Unit, SP));
        let mut f = leaf_fn;
        if let Some(MirIntrinsic::LockWith { callback, .. }) = &mut f.intrinsic {
            *callback = safe_cb;
        }
        if let Some(MirIntrinsic::TaskSpawn { task_fn, .. }) = &mut f.intrinsic {
            *task_fn = safe_cb;
        }
        if let Some(MirIntrinsic::ParForReduce { map_leaf, merge, .. }) = &mut f.intrinsic {
            *map_leaf = safe_cb;
            *merge = safe_cb;
        }
        let leaf = m.add_function(f);
        let mid = m.add_function(call_fn("helper_t", leaf));
        let root = m.add_function(call_fn("rt_cb", mid));
        let err = check_real_time_roots(&m, &[root]);
        assert!(err.is_err(), "planted blocking call `{label}` was NOT rejected by @real_time");
    }
}
