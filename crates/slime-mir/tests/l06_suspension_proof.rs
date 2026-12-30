//! L06 proof tests for MIR execution-class and suspension-path analysis.

use slime_mir::no_alloc::{
    check_may_park_roots, check_real_time_roots, classify_function_execution, ExecutionClass,
};
use slime_mir::{Function, MirIntrinsic, Module, Operand, Span, Statement, Terminator, Type};

const SP: Span = Span::new(1, 1, 10);

fn add_caller(m: &mut Module, name: &str, target: slime_mir::FuncId) -> slime_mir::FuncId {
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
    m.add_function(f)
}

#[test]
fn real_time_allows_pure_and_nonblocking_atomics_and_rejects_mutex_try_chan() {
    let mut m = Module::new("rt_ok");
    let mut atomic_store = Function::new("store_gain", Type::Unit, SP);
    atomic_store.intrinsic = Some(MirIntrinsic::AtomicU64Store);
    let store_id = m.add_function(atomic_store);

    let mut atomic_load = Function::new("load_gain", Type::Unit, SP);
    atomic_load.intrinsic = Some(MirIntrinsic::AtomicU64Load);
    let atomic_id = m.add_function(atomic_load);

    let mid = add_caller(&mut m, "step", store_id);
    let mut rt = Function::new("audio_cb", Type::Unit, SP);
    let b0 = rt.add_block();
    let b1 = rt.add_block();
    let b2 = rt.add_block();
    rt.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(mid),
        args: vec![],
        dst: None,
        next: b1,
        span: SP,
    });
    rt.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(atomic_id),
        args: vec![],
        dst: None,
        next: b2,
        span: SP,
    });
    let rt_id = m.add_function(rt);

    let (class, paths) = classify_function_execution(&m, &m.functions[rt_id.index()]);
    assert_eq!(class, ExecutionClass::RealTimeSafe, "unexpected paths: {paths:?}");
    assert!(check_real_time_roots(&m, &[rt_id]).is_ok());
    assert!(check_may_park_roots(&m, &[rt_id]).is_ok());

    // G11 proof: ChanTryRecv / ChanTrySendOwned / ChanRecvState lock OS mutexes
    // (05b_channels_ops_close.inc: st_mutex_lock, SLIME_REC_TLS_FLUSH, free, wake_task;
    // Rust crates/slime-tasks/src/sync.rs uses Mutex<ChanState<T>>) and must fail @real_time.
    let mut mc = Module::new("rt_try_chan_mutex");
    let mut try_recv = Function::new("poll_msg", Type::Unit, SP);
    try_recv.intrinsic = Some(MirIntrinsic::ChanTryRecv { elem_ty: Type::I32 });
    let try_id = mc.add_function(try_recv);
    let try_root = add_caller(&mut mc, "audio_cb", try_id);
    let (try_cls, _) = classify_function_execution(&mc, &mc.functions[try_root.index()]);
    assert_eq!(try_cls, ExecutionClass::WorkerBlocking);
    let err = check_real_time_roots(&mc, &[try_root]).expect_err("try_recv must fail @real_time");
    assert!(err.iter().any(|d| d.code == "E_BLOCKING_IN_REAL_TIME"));
}

#[test]
fn differentiates_may_park_vs_worker_blocking_with_full_call_chain() {
    let mut m = Module::new("park_vs_block");

    let mut recv = Function::new("chan_recv_op", Type::Unit, SP);
    recv.intrinsic = Some(MirIntrinsic::ChanRecv { elem_ty: Type::I32 });
    let recv_id = m.add_function(recv);
    let park_mid = add_caller(&mut m, "await_job", recv_id);
    let park_root = add_caller(&mut m, "task_entry", park_mid);

    let (class, _) = classify_function_execution(&m, &m.functions[park_root.index()]);
    assert_eq!(class, ExecutionClass::MayPark);
    assert!(check_may_park_roots(&m, &[park_root]).is_ok());
    let rt_err = check_real_time_roots(&m, &[park_root]).expect_err("park must fail @real_time");
    assert!(rt_err.iter().any(|d| d.code == "E_PARK_IN_REAL_TIME"
        && d.message.contains("task_entry -> await_job -> chan_recv_op")));

    let mut fs_leaf = Function::new("read_cfg", Type::Unit, SP);
    let b0 = fs_leaf.add_block();
    fs_leaf.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Fs".to_owned(),
        method: "open".to_owned(),
        args: vec![],
        dst: None,
        span: SP,
    });
    let fs_id = m.add_function(fs_leaf);
    let block_mid = add_caller(&mut m, "load_preset", fs_id);
    let block_root = add_caller(&mut m, "handler", block_mid);

    let (class, _) = classify_function_execution(&m, &m.functions[block_root.index()]);
    assert_eq!(class, ExecutionClass::WorkerBlocking);
    let park_err =
        check_may_park_roots(&m, &[block_root]).expect_err("blocking must fail @may_park");
    assert!(park_err.iter().any(|d| d.code == "E_BLOCKING_IN_MAY_PARK"
        && d.message.contains("handler -> load_preset -> read_cfg")));
    let rt_err =
        check_real_time_roots(&m, &[block_root]).expect_err("blocking must fail @real_time");
    assert!(rt_err.iter().any(|d| d.code == "E_BLOCKING_IN_REAL_TIME"
        && d.message.contains("handler -> load_preset -> read_cfg")));
}

#[test]
fn real_time_rejects_lock_and_indirect_with_unknown_class() {
    let mut m = Module::new("rt_lock_ind");
    let mut lock_fn = Function::new("take_lock", Type::Unit, SP);
    lock_fn.intrinsic = Some(MirIntrinsic::LockAcquire);
    let lock_id = m.add_function(lock_fn);
    let root = add_caller(&mut m, "dsp_cb", lock_id);
    let err = check_real_time_roots(&m, &[root]).expect_err("lock must fail @real_time");
    assert!(err.iter().any(|d| d.code == "E_BLOCKING_IN_REAL_TIME"
        && d.message.contains("dsp_cb -> take_lock")));

    let mut ind = Function::new("dyn_shim", Type::Unit, SP);
    ind.intrinsic = Some(MirIntrinsic::FatPtrCall {
        fat_struct: slime_mir::StructId(0),
        method_index: 0,
        consumes: false,
    });
    let ind_id = m.add_function(ind);
    let ind_root = add_caller(&mut m, "audio_dyn", ind_id);
    let (class, _) = classify_function_execution(&m, &m.functions[ind_root.index()]);
    assert_eq!(class, ExecutionClass::Unknown);
    let err = check_real_time_roots(&m, &[ind_root]).expect_err("indirect must fail @real_time");
    assert!(err.iter().any(|d| d.code == "E_INDIRECT_IN_REAL_TIME"
        && d.message.contains("audio_dyn -> dyn_shim")));

    let park_ind = check_may_park_roots(&m, &[ind_root]).expect_err("indirect must fail @may_park");
    assert!(park_ind.iter().any(|d| d.code == "E_INDIRECT_IN_MAY_PARK"
        && d.message.contains("audio_dyn -> dyn_shim")));

    let mut custom_cap = Function::new("custom_op", Type::Unit, SP);
    let b0 = custom_cap.add_block();
    custom_cap.block_mut(b0).push(Statement::CapabilityCall {
        cap: "CustomCap".to_owned(),
        method: "do_blocking_thing".to_owned(),
        args: vec![],
        dst: None,
        span: SP,
    });
    let cap_id = m.add_function(custom_cap);
    let cap_root = add_caller(&mut m, "park_custom", cap_id);
    let cap_err = check_may_park_roots(&m, &[cap_root])
        .expect_err("unannotated provider call must fail @may_park");
    assert!(cap_err.iter().any(|d| d.code == "E_INDIRECT_IN_MAY_PARK"
        && d.message.contains("park_custom -> custom_op")));
}

#[test]
fn verify_all_enforces_real_time_and_may_park_flags() {
    let mut m = Module::new("verify_all_exec_flags");
    let mut blocking = Function::new("disk_worker", Type::Unit, SP);
    blocking.is_worker_blocking = true;
    let _ = blocking.add_block();
    let block_id = m.add_function(blocking);

    let mut rt = Function::new("rt_root", Type::Unit, SP);
    rt.is_real_time = true;
    let b0 = rt.add_block();
    let b1 = rt.add_block();
    rt.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(block_id),
        args: vec![],
        dst: None,
        next: b1,
        span: SP,
    });
    let _ = m.add_function(rt);
    let err = slime_mir::verify_all(&mut m)
        .expect_err("verify_all must reject @real_time calling @worker_blocking");
    assert!(err.iter().any(|d| d.code == "E_BLOCKING_IN_REAL_TIME"));

    let mut m2 = Module::new("verify_all_rt_ok");
    let mut clean = Function::new("rt_clean", Type::Unit, SP);
    clean.is_real_time = true;
    let _ = clean.add_block();
    let _ = m2.add_function(clean);
    assert!(slime_mir::verify_all(&mut m2).is_ok());

    let mut m3 = Module::new("verify_all_park_err");
    let mut fs_leaf = Function::new("fs_leaf", Type::Unit, SP);
    fs_leaf.needs.insert("Fs");
    let fb0 = fs_leaf.add_block();
    fs_leaf.block_mut(fb0).push(Statement::CapabilityCall {
        cap: "Fs".to_owned(),
        method: "exists".to_owned(),
        args: vec![],
        dst: None,
        span: SP,
    });
    let fid = m3.add_function(fs_leaf);
    let mut park = Function::new("park_root", Type::Unit, SP);
    park.is_may_park = true;
    park.needs.insert("Fs");
    let pb0 = park.add_block();
    let pb1 = park.add_block();
    park.block_mut(pb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(fid),
        args: vec![],
        dst: None,
        next: pb1,
        span: SP,
    });
    let _ = m3.add_function(park);
    let err3 = slime_mir::verify_all(&mut m3)
        .expect_err("verify_all must reject @may_park calling Fs.exists");
    assert!(err3.iter().any(|d| d.code == "E_BLOCKING_IN_MAY_PARK"));
}
