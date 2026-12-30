//! Independent blind adversarial tests for L06 (slime-mir suspension/real-time).

use slime_mir::no_alloc::{
    check_may_park_roots, check_real_time_roots, classify_function_execution, ExecutionClass,
};
use slime_mir::{
    ConstValue, FuncSig, Function, MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};

const SP: Span = Span::new(1, 1, 2);

#[test]
fn may_park_rejects_unknown_indirect_call() {
    let mut m = Module::new("l06_review_mir");
    let sig_id = m.intern_sig(FuncSig {
        params: vec![],
        ret: Type::Unit,
    });
    let mut mp = Function::new("may_park_entry", Type::Unit, SP);
    let cb = mp.add_param("cb", Type::Func(sig_id), false, SP);
    let entry = mp.add_block();
    let next = mp.add_block();
    mp.block_mut(entry).set_term(Terminator::Call {
        callee: Operand::copy_local(cb),
        args: vec![],
        dst: None,
        next,
        span: SP,
    });
    mp.block_mut(next)
        .set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let mp_id = m.add_function(mp);

    let res = check_may_park_roots(&m, &[mp_id]);
    assert!(
        res.is_err(),
        "@may_park must reject unresolved IndirectCall (Unknown could execute worker-blocking code), got Ok"
    );
}

#[test]
fn may_park_rejects_unannotated_provider_call() {
    let mut m = Module::new("l06_review_mir_prov");
    let mut mp = Function::new("mp_prov", Type::Unit, SP);
    let entry = mp.add_block();
    mp.block_mut(entry).push(Statement::CapabilityCall {
        cap: "CustomCap".to_owned(),
        method: "do_blocking_thing".to_owned(),
        args: vec![],
        dst: None,
        span: SP,
    });
    mp.block_mut(entry)
        .set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let mp_id = m.add_function(mp);

    let res = check_may_park_roots(&m, &[mp_id]);
    assert!(
        res.is_err(),
        "@may_park must reject unannotated provider call (Unknown could block OS worker thread), got Ok"
    );
}

#[test]
fn real_time_chain_preserves_full_hops_across_park_and_block_and_join() {
    let mut m = Module::new("l06_review_mir_chain");

    let mut leaf_block = Function::new("leaf_fs", Type::Unit, SP);
    let b0 = leaf_block.add_block();
    leaf_block.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Fs".to_owned(),
        method: "open".to_owned(),
        args: vec![],
        dst: None,
        span: SP,
    });
    leaf_block
        .block_mut(b0)
        .set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let leaf_block_id = m.add_function(leaf_block);

    let mut leaf_park = Function::new("leaf_chan_wait", Type::Unit, SP);
    leaf_park.intrinsic = Some(MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let bp = leaf_park.add_block();
    leaf_park
        .block_mut(bp)
        .set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let leaf_park_id = m.add_function(leaf_park);

    let mut mid = Function::new("mid", Type::Unit, SP);
    let m0 = mid.add_block();
    let m1 = mid.add_block();
    let m2 = mid.add_block();
    mid.block_mut(m0).set_term(Terminator::Call {
        callee: Operand::FuncRef(leaf_park_id),
        args: vec![],
        dst: None,
        next: m1,
        span: SP,
    });
    mid.block_mut(m1).set_term(Terminator::Call {
        callee: Operand::FuncRef(leaf_block_id),
        args: vec![],
        dst: None,
        next: m2,
        span: SP,
    });
    mid.block_mut(m2)
        .set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let mid_id = m.add_function(mid);

    let mut root = Function::new("rt_root", Type::Unit, SP);
    let r0 = root.add_block();
    let r1 = root.add_block();
    root.block_mut(r0).set_term(Terminator::Call {
        callee: Operand::FuncRef(mid_id),
        args: vec![],
        dst: None,
        next: r1,
        span: SP,
    });
    root.block_mut(r1)
        .set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let root_id = m.add_function(root);

    let (class, _) = classify_function_execution(&m, &m.functions[root_id.index()]);
    assert_eq!(class, ExecutionClass::WorkerBlocking);

    let errs = check_real_time_roots(&m, &[root_id]).expect_err("must reject");
    assert!(
        errs.iter().any(|d| d.code == "E_BLOCKING_IN_REAL_TIME" && d.message.contains("rt_root -> mid -> leaf_fs")),
        "missing full blocking chain: {errs:?}"
    );
    assert!(
        errs.iter().any(|d| d.code == "E_PARK_IN_REAL_TIME" && d.message.contains("rt_root -> mid -> leaf_chan_wait")),
        "missing full parking chain: {errs:?}"
    );
}

#[test]
fn real_time_alloc_only_is_not_real_time_safe() {
    let mut m = Module::new("l06_review_mir_alloc");
    let mut rt = Function::new("rt_alloc_only", Type::Unit, SP);
    let dst = rt.add_local("p", Type::I64, false, SP);
    let entry = rt.add_block();
    rt.block_mut(entry).push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::Alloc { ty: Type::I64, count: Operand::Const(ConstValue::U32(1)) },
        span: SP,
    });
    rt.block_mut(entry)
        .set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let rt_id = m.add_function(rt);

    let errs = check_real_time_roots(&m, &[rt_id]).expect_err("alloc in @real_time must fail");
    assert!(errs.iter().any(|d| d.code == "E_ALLOC_IN_REAL_TIME"), "{errs:?}");
    let (cls, _) = classify_function_execution(&m, &m.functions[rt_id.index()]);
    assert_ne!(cls, ExecutionClass::RealTimeSafe);
}
