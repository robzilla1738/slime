//! Independent blind adversarial tests for G11 real-time MIR enforcement.

use slime_mir::ir::{
    AggregateKind, BinOp, ConstValue, GlobalDef, MirIntrinsic, Module, Operand, Place,
    Rvalue, Statement, Terminator,
};
use slime_mir::no_alloc::{
    check_real_time_roots, classify_function_execution, ExecutionClass,
};
use slime_mir::types::{
    BlockId, BufferLayout, ElemTypeId, FuncId, StructId, TableDef, TableId, TableTypeDef, Type,
};
use slime_mir::{check_no_alloc, verify_all, Function, Span};

fn sp(id: u32) -> Span {
    Span::new(0, id * 10, id * 10 + 5)
}

fn make_rt_root(m: &mut Module, name: &str) -> FuncId {
    let mut f = Function::new(name, Type::Unit, sp(1));
    f.is_real_time = true;
    f.is_no_alloc = true;
    m.add_function(f)
}

fn wire_call(m: &mut Module, caller: FuncId, callee: FuncId, call_span: Span) {
    let f = &mut m.functions[caller.index()];
    let bb = if f.blocks.is_empty() { f.add_block() } else { BlockId(0) };
    let next = f.add_block();
    f.block_mut(bb).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args: Vec::new(),
        dst: None,
        next,
        span: call_span,
    });
    f.block_mut(next).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: call_span,
    });
}

fn finish_ret(m: &mut Module, fid: FuncId) {
    let f = &mut m.functions[fid.index()];
    let bb = if f.blocks.is_empty() { f.add_block() } else { BlockId(0) };
    let fspan = f.span;
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: fspan,
    });
}

#[test]
fn blind_acyclic_diamond_passes_and_classifies_real_time_safe() {
    let mut m = Module::new("diamond");
    let rt = make_rt_root(&mut m, "rt_root");
    let a = m.add_function(Function::new("branch_a", Type::Unit, sp(2)));
    let b = m.add_function(Function::new("branch_b", Type::Unit, sp(3)));
    let leaf = m.add_function(Function::new("shared_leaf", Type::Unit, sp(4)));

    finish_ret(&mut m, leaf);
    wire_call(&mut m, a, leaf, sp(5));
    wire_call(&mut m, b, leaf, sp(6));

    // rt -> a, rt -> b (shared leaf is a DAG diamond, not a cycle).
    let f = &mut m.functions[rt.index()];
    let bb0 = f.add_block();
    let bb1 = f.add_block();
    let bb2 = f.add_block();
    f.block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(a),
        args: vec![],
        dst: None,
        next: bb1,
        span: sp(7),
    });
    f.block_mut(bb1).set_term(Terminator::Call {
        callee: Operand::FuncRef(b),
        args: vec![],
        dst: None,
        next: bb2,
        span: sp(8),
    });
    f.block_mut(bb2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(9),
    });

    check_real_time_roots(&m, &[rt]).expect("acyclic diamond must pass real-time check");
    check_no_alloc(&m).expect("acyclic diamond must pass no_alloc");
    let (cls, paths) = classify_function_execution(&m, &m.functions[rt.index()]);
    assert_eq!(cls, ExecutionClass::RealTimeSafe, "unexpected class {cls:?}, paths={paths:?}");
}

#[test]
fn blind_recursion_cycles_rejected_including_callbacks() {
    // 1. Direct self recursion.
    {
        let mut m = Module::new("self_rec");
        let rt = make_rt_root(&mut m, "rt_self");
        wire_call(&mut m, rt, rt, sp(2));
        let errs = check_real_time_roots(&m, &[rt]).expect_err("self recursion must fail");
        assert!(errs.iter().any(|d| d.code == "E_RECURSION_IN_REAL_TIME"), "{errs:?}");
        assert_ne!(
            classify_function_execution(&m, &m.functions[rt.index()]).0,
            ExecutionClass::RealTimeSafe
        );
    }

    // 2. Mutual recursion reachable below rt root (rt -> a -> b -> a).
    {
        let mut m = Module::new("mutual_rec");
        let rt = make_rt_root(&mut m, "rt_entry");
        let a = m.add_function(Function::new("node_a", Type::Unit, sp(2)));
        let b = m.add_function(Function::new("node_b", Type::Unit, sp(3)));
        wire_call(&mut m, rt, a, sp(4));
        wire_call(&mut m, a, b, sp(5));
        wire_call(&mut m, b, a, sp(6));
        let errs = check_real_time_roots(&m, &[rt]).expect_err("mutual recursion must fail");
        assert!(
            errs.iter().any(|d| d.code == "E_RECURSION_IN_REAL_TIME"
                && d.message.contains("node_a")
                && d.message.contains("node_b")),
            "{errs:?}"
        );
    }

    // 3. Cycle mediated by TableRetainMut callback.
    {
        let mut m = Module::new("cb_rec");
        let rt = make_rt_root(&mut m, "rt_cb");
        let cb = m.add_function(Function::new("retain_cb", Type::Unit, sp(2)));
        let tbl_local = m.functions[rt.index()].add_local("t", Type::Table(ElemTypeId(0)), true, sp(3));
        let bb = m.functions[rt.index()].add_block();
        m.functions[rt.index()].block_mut(bb).push(Statement::TableRetainMut {
            table: Place::local(tbl_local),
            callback: cb,
            extra_args: vec![],
            span: sp(4),
        });
        m.functions[rt.index()].block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(5),
        });
        wire_call(&mut m, cb, rt, sp(6));
        let errs = check_real_time_roots(&m, &[rt]).expect_err("callback cycle must fail");
        assert!(errs.iter().any(|d| d.code == "E_RECURSION_IN_REAL_TIME"), "{errs:?}");
    }
}

#[test]
fn blind_try_channel_ops_take_mutexes_and_must_fail_realtime() {
    // Verified directly in runtime/slime-rt-tasks/parts/slime_tasks/05b_channels_ops_close.inc:
    // slime_chan_try_send_owned, slime_chan_try_recv, and slime_chan_recv_state all acquire
    // st_mutex_lock(&chan->mu) + st_mutex_lock(&chan->pool->mu), call SLIME_REC_TLS_FLUSH(),
    // free(s.item), emit_event(), and wake_task().
    for (label, intr) in [
        ("ChanTrySendOwned", MirIntrinsic::ChanTrySendOwned { elem_ty: Type::U64 }),
        ("ChanTryRecv", MirIntrinsic::ChanTryRecv { elem_ty: Type::U64 }),
        ("ChanRecvState", MirIntrinsic::ChanRecvState { elem_ty: Type::U64 }),
    ] {
        let mut m = Module::new(label);
        let rt = make_rt_root(&mut m, "audio_cb");
        let mid = m.add_function(Function::new("helper_mid", Type::Unit, sp(2)));
        let mut leaf = Function::new(label, Type::I32, sp(3));
        leaf.intrinsic = Some(intr);
        let leaf_id = m.add_function(leaf);
        wire_call(&mut m, rt, mid, sp(4));
        wire_call(&mut m, mid, leaf_id, sp(5));

        let res = check_real_time_roots(&m, &[rt]);
        let (cls, _) = classify_function_execution(&m, &m.functions[rt.index()]);
        assert!(
            res.is_err() && cls != ExecutionClass::RealTimeSafe,
            "{label} acquires OS mutexes / calls free() / wakes tasks in slime-rt-tasks, must be rejected in @real_time (got res={res:?}, cls={cls:?})"
        );
    }
}

#[test]
fn blind_transitive_planted_blocking_alloc_foreign_and_drop_catalog() {
    let intrinsics: Vec<(&str, MirIntrinsic)> = vec![
        ("LockNew", MirIntrinsic::LockNew { elem_ty: Type::U64 }),
        ("LockAcquire", MirIntrinsic::LockAcquire),
        ("LockRelease", MirIntrinsic::LockRelease),
        ("LockDrop", MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None }),
        ("ChanNew", MirIntrinsic::ChanNew { elem_ty: Type::U64 }),
        ("ChanNewRendezvous", MirIntrinsic::ChanNewRendezvous { elem_ty: Type::U64 }),
        ("ChanSend", MirIntrinsic::ChanSend { elem_ty: Type::U64 }),
        ("ChanRecv", MirIntrinsic::ChanRecv { elem_ty: Type::U64 }),
        ("ChanRecvWait", MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 }),
        ("ChanSendWait", MirIntrinsic::ChanSendWait { elem_ty: Type::U64 }),
        ("ChanClose", MirIntrinsic::ChanClose),
        ("ChanDrop", MirIntrinsic::ChanDrop),
        ("NetWait", MirIntrinsic::NetWait { elem_ty: Type::U64 }),
        ("TaskScopeNew", MirIntrinsic::TaskScopeNew),
        ("TaskScopeSetLimit", MirIntrinsic::TaskScopeSetLimit),
        ("TaskScopeJoin", MirIntrinsic::TaskScopeJoin),
        ("AtomicU64New", MirIntrinsic::AtomicU64New),
        ("AtomicBoolNew", MirIntrinsic::AtomicBoolNew),
        ("AtomicU64Drop", MirIntrinsic::AtomicU64Drop),
        ("AtomicBoolDrop", MirIntrinsic::AtomicBoolDrop),
        ("SharedNew", MirIntrinsic::SharedNew { inner_ty: Type::U64, shared_struct: StructId(0) }),
        ("SharedDrop", MirIntrinsic::SharedDrop { inner_ty: Type::U64, shared_struct: StructId(0), drop_fn: None }),
        ("WeakDowngrade", MirIntrinsic::WeakDowngrade { shared_struct: StructId(0), weak_struct: StructId(1) }),
        ("BoxDynNew", MirIntrinsic::FatPtrMake { fat_struct: StructId(0), vtable: slime_mir::VtableId(0), data_ty: Type::U64, owned: true }),
        ("FatPtrCall", MirIntrinsic::FatPtrCall { fat_struct: StructId(0), method_index: 0, consumes: false }),
        ("FatPtrDrop", MirIntrinsic::FatPtrDrop { fat_struct: StructId(0) }),
        ("ExternCall", MirIntrinsic::ExternCall { extern_id: slime_mir::ExternFnId(0), args: vec![] }),
    ];

    assert!(intrinsics.len() >= 25);
    for (label, intr) in intrinsics {
        let mut m = Module::new(label);
        let rt = make_rt_root(&mut m, "audio_cb");
        let mid = m.add_function(Function::new("mid_helper", Type::Unit, sp(2)));
        let mut leaf = Function::new(label, Type::Unit, sp(3));
        leaf.intrinsic = Some(intr);
        let leaf_id = m.add_function(leaf);
        wire_call(&mut m, rt, mid, sp(4));
        wire_call(&mut m, mid, leaf_id, sp(5));

        let errs = check_real_time_roots(&m, &[rt]).expect_err(&format!("{label} must fail"));
        assert!(!errs.is_empty(), "{label} must be rejected in @real_time");
        assert!(
            errs.iter().any(|d| d.message.contains("audio_cb -> mid_helper")),
            "{label} missing shortest call chain in diagnostic: {errs:?}"
        );
        assert_ne!(
            classify_function_execution(&m, &m.functions[rt.index()]).0,
            ExecutionClass::RealTimeSafe,
            "{label} must not classify RealTimeSafe"
        );
    }

    // Also LockWith with pure callback, ParForReduce with pure leaf/merge, TaskScopeRun, TaskSpawn.
    let mut m = Module::new("pure_cb_blockers");
    let rt = make_rt_root(&mut m, "audio_cb");
    let pure_cb = m.add_function(Function::new("pure_cb", Type::I64, sp(2)));
    finish_ret(&mut m, pure_cb);
    let mut lw = Function::new("lock_with_pure", Type::I64, sp(3));
    lw.intrinsic = Some(MirIntrinsic::LockWith { elem_ty: Type::U64, callback: pure_cb });
    let lw_id = m.add_function(lw);
    wire_call(&mut m, rt, lw_id, sp(4));
    assert!(check_real_time_roots(&m, &[rt]).is_err(), "LockWith must fail even with pure callback");

    let mut m2 = Module::new("par_for_pure");
    let rt2 = make_rt_root(&mut m2, "audio_cb");
    let leaf = m2.add_function(Function::new("leaf", Type::U64, sp(2)));
    finish_ret(&mut m2, leaf);
    let merge = m2.add_function(Function::new("merge", Type::U64, sp(3)));
    finish_ret(&mut m2, merge);
    let mut pf = Function::new("par_for", Type::U64, sp(4));
    pf.intrinsic = Some(MirIntrinsic::ParForReduce { elem_ty: Type::U64, map_leaf: leaf, merge, disjoint_writes: None });
    let pf_id = m2.add_function(pf);
    wire_call(&mut m2, rt2, pf_id, sp(5));
    assert!(check_real_time_roots(&m2, &[rt2]).is_err(), "ParForReduce must fail even with pure leaf/merge");

    // Capability calls (including Clock.now_ns / unknown custom provider).
    for (cap, method) in [
        ("Fs", "read"),
        ("Db", "query"),
        ("Stdio", "read_line"),
        ("Process", "spawn"),
        ("Http", "get"),
        ("Tls", "handshake"),
        ("Desktop", "notify"),
        ("Console", "write"),
        ("Net", "tcp_connect"),
        ("Net", "wait"),
        ("Clock", "sleep_until_ns"),
        ("Clock", "now_ns"),
        ("CustomVendor", "wait_forever"),
    ] {
        let mut mc = Module::new(cap);
        let rtc = make_rt_root(&mut mc, "audio_cb");
        let bb = mc.functions[rtc.index()].add_block();
        mc.functions[rtc.index()].block_mut(bb).push(Statement::CapabilityCall {
            cap: cap.to_owned(),
            method: method.to_owned(),
            args: vec![],
            dst: None,
            span: sp(10),
        });
        mc.functions[rtc.index()].block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(11),
        });
        assert!(
            check_real_time_roots(&mc, &[rtc]).is_err(),
            "CapabilityCall {cap}.{method} must fail @real_time"
        );
    }

    // call_cleanup path reaching a blocking drop function.
    let mut mcl = Module::new("cleanup_block");
    let rtc = make_rt_root(&mut mcl, "audio_cb");
    let pure_fn = mcl.add_function(Function::new("pure_callee", Type::Unit, sp(2)));
    finish_ret(&mut mcl, pure_fn);
    let mut drop_fn = Function::new("lock_drop_cleanup", Type::Unit, sp(3));
    drop_fn.intrinsic = Some(MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None });
    let drop_id = mcl.add_function(drop_fn);
    let bb0 = mcl.functions[rtc.index()].add_block();
    let bb1 = mcl.functions[rtc.index()].add_block();
    let loc = mcl.functions[rtc.index()].add_local("guard", Type::U64, false, sp(4));
    mcl.functions[rtc.index()].block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(pure_fn),
        args: vec![],
        dst: None,
        next: bb1,
        span: sp(5),
    });
    mcl.functions[rtc.index()].call_cleanup.insert(bb0, vec![(loc, drop_id)]);
    mcl.functions[rtc.index()].block_mut(bb1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(6),
    });
    assert!(
        check_real_time_roots(&mcl, &[rtc]).is_err(),
        "blocking call_cleanup must fail @real_time"
    );
}

#[test]
fn blind_hidden_init_mutable_global_vs_immutable_const_global() {
    // Mutable global write & read must fail.
    for is_write in [true, false] {
        let mut m = Module::new("mut_glob");
        m.globals.push(GlobalDef {
            id: slime_mir::GlobalId(0),
            name: "g_lazy_init".to_owned(),
            ty: Type::U32,
            is_mut: true,
            is_param: false,
            init: ConstValue::U32(0),
            span: sp(1),
        });
        let rt = make_rt_root(&mut m, "audio_cb");
        let mid = m.add_function(Function::new("lazy_helper", Type::Unit, sp(2)));
        let loc = m.functions[mid.index()].add_local("v", Type::U32, false, sp(3));
        let bb = m.functions[mid.index()].add_block();
        if is_write {
            m.functions[mid.index()].block_mut(bb).push(Statement::WriteGlobal {
                global: slime_mir::GlobalId(0),
                value: Operand::Const(ConstValue::U32(1)),
                span: sp(4),
            });
        } else {
            m.functions[mid.index()].block_mut(bb).push(Statement::Assign {
                place: Place::local(loc),
                rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(0)),
                span: sp(4),
            });
        }
        m.functions[mid.index()].block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(5),
        });
        wire_call(&mut m, rt, mid, sp(6));
        let errs = check_real_time_roots(&m, &[rt]).expect_err("mutable global must fail");
        assert!(errs.iter().any(|d| d.code == "E_HIDDEN_INIT_IN_REAL_TIME"), "{errs:?}");
        assert_ne!(
            classify_function_execution(&m, &m.functions[rt.index()]).0,
            ExecutionClass::RealTimeSafe
        );
    }

    // Immutable global read must pass.
    let mut m = Module::new("imm_glob");
    m.globals.push(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "LUT_COEFF".to_owned(),
        ty: Type::F32,
        is_mut: false,
        is_param: false,
        init: ConstValue::F32(0.5),
        span: sp(1),
    });
    let rt = make_rt_root(&mut m, "audio_cb");
    let loc = m.functions[rt.index()].add_local("c", Type::F32, false, sp(2));
    let bb = m.functions[rt.index()].add_block();
    m.functions[rt.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(loc),
        rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(0)),
        span: sp(3),
    });
    m.functions[rt.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(4),
    });
    check_real_time_roots(&m, &[rt]).expect("immutable global read must stay allowed");
    assert_eq!(
        classify_function_execution(&m, &m.functions[rt.index()]).0,
        ExecutionClass::RealTimeSafe
    );
}

#[test]
fn blind_table_new_zero_dense_vs_generational_and_verify_all_without_no_alloc_flag() {
    let mut m = Module::new("tables");
    m.table_types.push(TableTypeDef {
        id: ElemTypeId(0),
        name: "DenseBuf".to_owned(),
        elem_ty: Type::F32,
        buffer: Some(BufferLayout { narrow_bits: None }),
    });
    m.table_types.push(TableTypeDef {
        id: ElemTypeId(1),
        name: "GenRow".to_owned(),
        elem_ty: Type::F32,
        buffer: None,
    });
    m.tables.push(TableDef {
        id: TableId(0),
        name: "dense_t".to_owned(),
        elem_type: ElemTypeId(0),
    });
    m.tables.push(TableDef {
        id: TableId(1),
        name: "gen_t".to_owned(),
        elem_type: ElemTypeId(1),
    });

    // Control: zero-capacity dense buffer.
    let rt_dense = make_rt_root(&mut m, "rt_dense");
    let ld = m.functions[rt_dense.index()].add_local("t", Type::Table(ElemTypeId(0)), false, sp(2));
    let bb = m.functions[rt_dense.index()].add_block();
    m.functions[rt_dense.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(ld),
        rvalue: Rvalue::TableNew {
            table_id: TableId(0),
            capacity: Operand::Const(ConstValue::U32(0)),
        },
        span: sp(3),
    });
    m.functions[rt_dense.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(4),
    });
    check_real_time_roots(&m, &[rt_dense]).expect("zero-cap dense buffer stays allowed");

    // Generational TableNew(0) allocates metadata -> must fail.
    let rt_gen = make_rt_root(&mut m, "rt_gen");
    let lg = m.functions[rt_gen.index()].add_local("t", Type::Table(ElemTypeId(1)), false, sp(5));
    let bb2 = m.functions[rt_gen.index()].add_block();
    m.functions[rt_gen.index()].block_mut(bb2).push(Statement::Assign {
        place: Place::local(lg),
        rvalue: Rvalue::TableNew {
            table_id: TableId(1),
            capacity: Operand::Const(ConstValue::U32(0)),
        },
        span: sp(6),
    });
    m.functions[rt_gen.index()].block_mut(bb2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(7),
    });
    assert!(
        check_real_time_roots(&m, &[rt_gen]).is_err(),
        "zero-cap generational table must fail @real_time"
    );

    // verify_all enforces is_real_time even when is_no_alloc is explicitly false.
    let mut mv = Module::new("rt_only_flag");
    let mut rt = Function::new("rt_only", Type::Unit, sp(1));
    rt.is_real_time = true;
    rt.is_no_alloc = false;
    let loc = rt.add_local("x", Type::F32, false, sp(2));
    let bb = rt.add_block();
    rt.block_mut(bb).push(Statement::Assign {
        place: Place::local(loc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::Const(ConstValue::F32(1.0)),
            rhs: Operand::Const(ConstValue::F32(2.0)),
        },
        span: sp(3),
    });
    rt.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(4),
    });
    let _ = AggregateKind::Tuple;
    mv.add_function(rt);
    verify_all(&mut mv).expect("pure rt_only function passes");

    let mut rt_bad = Function::new("rt_only_bad", Type::Unit, sp(5));
    rt_bad.is_real_time = true;
    rt_bad.is_no_alloc = false;
    rt_bad.intrinsic = Some(MirIntrinsic::LockRelease);
    mv.add_function(rt_bad);
    assert!(verify_all(&mut mv).is_err(), "verify_all must reject LockRelease when is_real_time && !is_no_alloc");
}
