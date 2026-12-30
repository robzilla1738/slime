//! Blind adversarial B04 tests for `ContentCodeCache` soundness, `TieredSession`
//! mid-loop OSR parity, transactional hot-swapping, oracle mode isolation, and
//! `LiveSession` in-place swap rollback.

use std::sync::{Arc, Mutex};

use slime_cranelift::{
    ContentCodeCache, CraneliftError, JitOptions, LiveSession, TieredOptions, TieredSession,
    VerifyMode,
};
use slime_mir::{
    verify_all, BinOp, ConstValue, FieldDef, Function, GlobalDef, GlobalId, Module, Operand, Place,
    PrintFormat, Rvalue, Span, Statement, StructDef, Terminator, TrapCode, Type,
};
use slime_vm::{CapabilityProvider, Value, Vm};

fn sp(start: u32, end: u32) -> Span {
    Span::new(0, start, end)
}

type CapCallRecord = (String, String, Vec<Value>);

#[derive(Default)]
struct RecordingCaps {
    seen: Arc<Mutex<Vec<CapCallRecord>>>,
}

impl CapabilityProvider for RecordingCaps {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        self.seen
            .lock()
            .expect("lock")
            .push((cap.to_owned(), method.to_owned(), args.to_vec()));
        Ok(Value::I32(7))
    }
}

/// Builds a module with two distinct structs (`PairI32 { a: i32, b: i32 }` and
/// `TripleI64 { x: i64, y: i64, z: i64 }`), a helper `send_target` that passes
/// `PairI32` to `Cap.inspect`, and a function `touch_other` that passes
/// `TripleI64` to `Cap.inspect`. When `call_other_first` is true, `touch_other`
/// runs/compiles first so the session assigns opposite `type_intern` IDs.
fn build_type_intern_module(name: &str, swap_struct_order: bool) -> (Module, slime_mir::FuncId, slime_mir::FuncId) {
    let span = sp(0, 1);
    let mut m = Module::new(name);
    let (s_pair, s_triple) = if swap_struct_order {
        let st = m.add_struct(StructDef {
            id: slime_mir::StructId(0),
            name: "TripleI64".into(),
            fields: vec![
                FieldDef { name: "x".into(), ty: Type::I64, default_value: None, span },
                FieldDef { name: "y".into(), ty: Type::I64, default_value: None, span },
                FieldDef { name: "z".into(), ty: Type::I64, default_value: None, span },
            ],
            is_copy: true,
            is_world: false,
            span,
        });
        let spair = m.add_struct(StructDef {
            id: slime_mir::StructId(1),
            name: "PairI32".into(),
            fields: vec![
                FieldDef { name: "a".into(), ty: Type::I32, default_value: None, span },
                FieldDef { name: "b".into(), ty: Type::I32, default_value: None, span },
            ],
            is_copy: true,
            is_world: false,
            span,
        });
        (spair, st)
    } else {
        let spair = m.add_struct(StructDef {
            id: slime_mir::StructId(0),
            name: "PairI32".into(),
            fields: vec![
                FieldDef { name: "a".into(), ty: Type::I32, default_value: None, span },
                FieldDef { name: "b".into(), ty: Type::I32, default_value: None, span },
            ],
            is_copy: true,
            is_world: false,
            span,
        });
        let st = m.add_struct(StructDef {
            id: slime_mir::StructId(1),
            name: "TripleI64".into(),
            fields: vec![
                FieldDef { name: "x".into(), ty: Type::I64, default_value: None, span },
                FieldDef { name: "y".into(), ty: Type::I64, default_value: None, span },
                FieldDef { name: "z".into(), ty: Type::I64, default_value: None, span },
            ],
            is_copy: true,
            is_world: false,
            span,
        });
        (spair, st)
    };

    let mut send_pair = Function::new("send_pair", Type::I32, span);
    send_pair.is_pub = true;
    send_pair.needs.insert("Cap");
    let b0 = send_pair.add_block();
    let p_loc = send_pair.add_local("p", Type::Struct(s_pair), false, span);
    let r_loc = send_pair.add_local("r", Type::I32, false, span);
    send_pair.block_mut(b0).push(Statement::Assign {
        place: Place::local(p_loc),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Struct(s_pair),
            operands: vec![
                Operand::Const(ConstValue::I32(11)),
                Operand::Const(ConstValue::I32(22)),
            ],
        },
        span,
    });
    send_pair.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Cap".into(),
        method: "inspect".into(),
        args: vec![Operand::copy_local(p_loc)],
        dst: Some(Place::local(r_loc)),
        span,
    });
    send_pair.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r_loc),
        span,
    });

    let mut send_triple = Function::new("send_triple", Type::I32, span);
    send_triple.is_pub = true;
    send_triple.needs.insert("Cap");
    let b1 = send_triple.add_block();
    let t_loc = send_triple.add_local("t", Type::Struct(s_triple), false, span);
    let r1 = send_triple.add_local("r", Type::I32, false, span);
    send_triple.block_mut(b1).push(Statement::Assign {
        place: Place::local(t_loc),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Struct(s_triple),
            operands: vec![
                Operand::Const(ConstValue::I64(101)),
                Operand::Const(ConstValue::I64(202)),
                Operand::Const(ConstValue::I64(303)),
            ],
        },
        span,
    });
    send_triple.block_mut(b1).push(Statement::CapabilityCall {
        cap: "Cap".into(),
        method: "inspect".into(),
        args: vec![Operand::copy_local(t_loc)],
        dst: Some(Place::local(r1)),
        span,
    });
    send_triple.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(r1),
        span,
    });

    let (pair_id, triple_id) = if swap_struct_order {
        let tid = m.add_function(send_triple);
        let pid = m.add_function(send_pair);
        (pid, tid)
    } else {
        let pid = m.add_function(send_pair);
        let tid = m.add_function(send_triple);
        (pid, tid)
    };

    verify_all(&mut m).expect("verify type-intern module");
    (m, pair_id, triple_id)
}

#[test]
fn shared_content_cache_preserves_type_intern_ids_across_sessions() {
    let cache = Arc::new(ContentCodeCache::default());

    // Session 1 compiles `send_pair` FIRST (interns `PairI32` -> type_id 0, `I32` -> 1).
    let (m1, pair1, _) = build_type_intern_module("m1", false);
    let mut s1 = TieredSession::new_verified(
        m1,
        TieredOptions {
            cache: Arc::clone(&cache),
            compile_threads: 1,
            call_threshold: 1,
            osr_threshold: 0,
            ..Default::default()
        },
    )
    .expect("s1");
    s1.compile_reachable(pair1).expect("compile pair1");
    let mut caps1 = RecordingCaps::default();
    assert_eq!(s1.call(pair1, vec![], &mut caps1).expect("s1 pair"), Value::I32(7));

    // Session 2 has identical `StructId(0) = PairI32` and `FuncId(0) = send_pair`
    // (Wait: also test compiling `send_triple` FIRST in Session 2 so `type_pool[0]`
    // in Session 2 is `TripleI64`, while `send_pair` hits Session 1's cached code!).
    let (m2, pair2, triple2) = build_type_intern_module("m1", false);
    let mut s2 = TieredSession::new_verified(
        m2,
        TieredOptions {
            cache: Arc::clone(&cache),
            compile_threads: 1,
            call_threshold: 1,
            osr_threshold: 0,
            ..Default::default()
        },
    )
    .expect("s2");
    // Intern TripleI64 FIRST in s2 (type_id 0 = TripleI64, type_id 1 = I32, type_id 2 = PairI32).
    s2.compile_reachable(triple2).expect("compile triple2 first");
    // Session 2 has TripleI64 interned at ID 0, conflicting with Session 1's cached PairI32 at ID 0.
    // The cache must safely reject the incompatible ID mapping (or reconcile it) so PairI32 is never corrupted.
    let _hits_before = s2.stats().cache_hits;
    s2.compile_reachable(pair2).expect("compile pair2 safely");
    let mut caps2 = RecordingCaps::default();
    let res2 = s2.call(pair2, vec![], &mut caps2);
    let seen = caps2.seen.lock().expect("lock").clone();
    assert!(res2.is_ok(), "s2 send_pair failed after cache hit: {res2:?}");
    let expected = caps1.seen.lock().expect("lock").clone();
    assert_eq!(
        seen, expected,
        "ContentCodeCache reused machine code with mismatched type_intern IDs!\n\
         expected (PairI32): {expected:?}\n\
         got      (Session2): {seen:?}"
    );
}

#[test]
fn shared_content_cache_does_not_corrupt_live_session_type_pool() {
    let cache = Arc::new(ContentCodeCache::default());
    let (m1, pair1, _) = build_type_intern_module("live_m1", false);
    // LiveSession 1 interns PairI32 at type_id 0 via send_pair.
    let mut ls1 = LiveSession::new_with_cache(m1, JitOptions::default(), Arc::clone(&cache))
        .expect("ls1");
    let mut caps1 = RecordingCaps::default();
    assert_eq!(ls1.call(pair1, vec![], &mut caps1).expect("ls1 pair"), Value::I32(7));
    let expected = caps1.seen.lock().expect("lock").clone();

    // LiveSession 2 compiles ONLY send_triple first (interns TripleI64 at type_id 0),
    // then swaps in send_pair via hot_swap_function -> hits cache from ls1!
    let (mut m2, _pair2, triple2) = build_type_intern_module("live_m1", false);
    let pair_fn = m2.functions[0].clone();
    // Temporarily replace func 0 with a dummy stub of the same signature so ls2
    // does NOT intern PairI32 during LiveSession::new_with_cache.
    let span = sp(0, 1);
    let mut dummy = Function::new("send_pair", Type::I32, span);
    dummy.id = pair_fn.id;
    dummy.is_pub = true;
    dummy.needs.insert("Cap");
    let db = dummy.add_block();
    dummy.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m2.functions[0] = dummy;

    let mut ls2 = LiveSession::new_with_cache(m2, JitOptions::default(), Arc::clone(&cache))
        .expect("ls2");
    let _ = ls2.call(triple2, vec![], &mut RecordingCaps::default());
    let _ = ls2.hot_swap_function(pair_fn).expect("swap send_pair");
    let mut caps2 = RecordingCaps::default();
    let got_res = ls2.call_by_name_with_caps("send_pair", vec![], &mut caps2);
    let got = caps2.seen.lock().expect("lock").clone();
    assert!(got_res.is_ok(), "ls2 send_pair failed after cache hit: {got_res:?}");
    assert_eq!(
        got, expected,
        "LiveSession ContentCodeCache hit decoded wrong type_pool entry!\nexpected: {expected:?}\ngot: {got:?}"
    );
}

#[test]
fn tiered_osr_preserves_signed_zero_globals_nested_calls_and_post_switch_traps() {
    let span = sp(0, 1);
    let trap_span = sp(42, 50);
    let mut m = Module::new("b04_rev_osr_adv");
    let g_sum = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "g_sum".into(),
        ty: Type::I32,
        init: ConstValue::I32(5),
        is_param: false,
        is_mut: true,
        span,
    });

    // loop_fn(n, trap_at) -> f64:
    //   carries f64 signed zero (-0.0 on entry), i32 counter, mutates g_sum,
    //   prints when i == 2, and traps with DivideByZero if i == trap_at.
    let mut f = Function::new("loop_fn", Type::F64, span);
    f.is_pub = true;
    let n = f.add_local("n", Type::I32, false, span);
    let trap_at = f.add_local("trap_at", Type::I32, false, span);
    let i = f.add_local("i", Type::I32, true, span);
    let acc_f = f.add_local("acc_f", Type::F64, true, span);
    let cond = f.add_local("cond", Type::Bool, false, span);
    let is_two = f.add_local("is_two", Type::Bool, false, span);
    let is_trap = f.add_local("is_trap", Type::Bool, false, span);
    let g_val = f.add_local("g_val", Type::I32, false, span);
    let g_next = f.add_local("g_next", Type::I32, false, span);
    let i_next = f.add_local("i_next", Type::I32, false, span);
    let _dead_div = f.add_local("dead_div", Type::I32, false, span);
    f.param_count = 2;

    let entry = f.add_block();
    let header = f.add_block();
    let body = f.add_block();
    let do_print = f.add_block();
    let check_trap = f.add_block();
    let do_trap = f.add_block();
    let cont = f.add_block();
    let exit = f.add_block();

    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
        span,
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(acc_f),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F64(-0.0))),
        span,
    });
    f.block_mut(entry).set_term(Terminator::Goto(header));

    f.block_mut(header).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(n),
        },
        span,
    });
    f.block_mut(header).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: body,
        else_block: exit,
        span,
    });

    f.block_mut(body).push(Statement::Assign {
        place: Place::local(is_two),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(2)),
        },
        span,
    });
    f.block_mut(body).set_term(Terminator::Branch {
        cond: Operand::copy_local(is_two),
        then_block: do_print,
        else_block: check_trap,
        span,
    });

    f.block_mut(do_print).push(Statement::Print {
        format: PrintFormat::Signed,
        value: Some(Operand::copy_local(i)),
        newline: true,
        span,
    });
    f.block_mut(do_print).set_term(Terminator::Goto(check_trap));

    f.block_mut(check_trap).push(Statement::Assign {
        place: Place::local(is_trap),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(trap_at),
        },
        span,
    });
    f.block_mut(check_trap).set_term(Terminator::Branch {
        cond: Operand::copy_local(is_trap),
        then_block: do_trap,
        else_block: cont,
        span,
    });

    f.block_mut(do_trap).push(Statement::Assign {
        place: Place::local(_dead_div),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::Const(ConstValue::I32(10)),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: trap_span,
    });
    f.block_mut(do_trap).set_term(Terminator::Goto(cont));

    f.block_mut(cont).push(Statement::Assign {
        place: Place::local(g_val),
        rvalue: Rvalue::ReadGlobal(g_sum),
        span,
    });
    f.block_mut(cont).push(Statement::Assign {
        place: Place::local(g_next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(g_val),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span,
    });
    f.block_mut(cont).push(Statement::WriteGlobal {
        global: g_sum,
        value: Operand::copy_local(g_next),
        span,
    });
    f.block_mut(cont).push(Statement::Assign {
        place: Place::local(acc_f),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(acc_f),
            rhs: Operand::Const(ConstValue::F64(-0.0)),
        },
        span,
    });
    f.block_mut(cont).push(Statement::Assign {
        place: Place::local(i_next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span,
    });
    f.block_mut(cont).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(i_next)),
        span,
    });
    f.block_mut(cont).set_term(Terminator::Goto(header));

    f.block_mut(exit).set_term(Terminator::Return {
        value: Operand::copy_local(acc_f),
        span,
    });

    let loop_id = m.add_function(f);

    // Outer caller stays on VM stack while callee switches mid-loop via OSR,
    // then reads mutated g_sum after callee returns.
    let mut outer = Function::new("outer", Type::I32, span);
    outer.is_pub = true;
    let np = outer.add_local("n", Type::I32, false, span);
    let tp = outer.add_local("trap_at", Type::I32, false, span);
    let fr = outer.add_local("fr", Type::F64, false, span);
    let gv = outer.add_local("gv", Type::I32, false, span);
    outer.param_count = 2;
    let ob0 = outer.add_block();
    let ob1 = outer.add_block();
    outer.block_mut(ob0).set_term(Terminator::Call {
        callee: Operand::FuncRef(loop_id),
        args: vec![Operand::copy_local(np), Operand::copy_local(tp)],
        dst: Some(Place::local(fr)),
        next: ob1,
        span,
    });
    outer.block_mut(ob1).push(Statement::Assign {
        place: Place::local(gv),
        rvalue: Rvalue::ReadGlobal(g_sum),
        span,
    });
    outer.block_mut(ob1).set_term(Terminator::Return {
        value: Operand::copy_local(gv),
        span,
    });
    let outer_id = m.add_function(outer);
    verify_all(&mut m).expect("verify osr module");

    // Reference VM run (signed zero stays -0.0, g_sum = 5 + 32 = 37).
    let mut vm = Vm::new(&m);
    let vm_f = vm
        .call(loop_id, vec![Value::I32(32), Value::I32(-1)], &mut RecordingCaps::default(), None)
        .expect("vm loop_fn");
    assert!(vm_f.bit_eq(&Value::F64(-0.0)), "expected -0.0 from VM, got {vm_f:?}");
    let vm_out = vm.take_stdout();
    assert_eq!(vm_out, "2\n");

    // Sweep switch thresholds across normal run, nested run, and post-switch trap.
    for threshold in [1u64, 2, 3, 7, 16, 31] {
        let mut s = TieredSession::new_verified(
            m.clone(),
            TieredOptions {
                call_threshold: 0,
                osr_threshold: threshold,
                compile_threads: 1,
                ..Default::default()
            },
        )
        .expect("tiered");
        let got_f = s
            .call(loop_id, vec![Value::I32(32), Value::I32(-1)], &mut RecordingCaps::default())
            .expect("tiered loop_fn");
        assert!(
            got_f.bit_eq(&Value::F64(-0.0)),
            "OSR threshold={threshold} lost -0.0 sign bit: {got_f:?}"
        );
        assert_eq!(s.take_stdout(), "2\n", "stdout mismatch at threshold={threshold}");
        assert!(s.stats().osr_entries >= 1, "expected OSR at threshold={threshold}");

        let got_outer = s
            .call(outer_id, vec![Value::I32(32), Value::I32(-1)], &mut RecordingCaps::default())
            .expect("tiered outer");
        assert_eq!(got_outer, Value::I32(37), "global sync mismatch at threshold={threshold}");

        let trap = s
            .call(loop_id, vec![Value::I32(40), Value::I32(35)], &mut RecordingCaps::default())
            .expect_err("expected post-OSR DivideByZero");
        match trap {
            slime_vm::VmError::Trap { code, span: got_sp, .. } => {
                assert_eq!(code, TrapCode::DivideByZero);
                assert_eq!(got_sp, trap_span, "wrong trap span at threshold={threshold}");
            }
            other => panic!("unexpected error at threshold={threshold}: {other:?}"),
        }
        assert_eq!(s.take_stdout(), "2\n");
    }
}

#[test]
fn tiered_session_oracle_mode_never_compiles_and_hot_swap_failure_is_transactional() {
    let span = sp(0, 1);
    let mut m = Module::new("b04_rev_oracle_swap");
    let mut f = Function::new("calc", Type::I32, span);
    f.is_pub = true;
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(42)),
        span,
    });
    let fid = m.add_function(f.clone());
    verify_all(&mut m).expect("verify");

    // 1. Oracle mode never compiles or dispatches JIT.
    let mut oracle = TieredSession::new_verified(
        m.clone(),
        TieredOptions {
            oracle_mode: true,
            call_threshold: 1,
            osr_threshold: 1,
            ..Default::default()
        },
    )
    .expect("oracle");
    for _ in 0..10 {
        assert_eq!(oracle.call_by_name("calc", vec![]).expect("ok"), Value::I32(42));
    }
    assert_eq!(oracle.stats().compiled_functions, 0);
    assert_eq!(oracle.stats().jit_calls, 0);
    assert_eq!(oracle.stats().osr_entries, 0);
    assert_eq!(oracle.stats().vm_calls, 10);

    // 2. Non-oracle hot_swap_function: failed swap must leave prior valid code intact.
    let mut live = TieredSession::new_verified(
        m,
        TieredOptions {
            call_threshold: 1,
            osr_threshold: 0,
            ..Default::default()
        },
    )
    .expect("live");
    assert_eq!(live.call(fid, vec![], &mut RecordingCaps::default()).expect("v0"), Value::I32(42));
    let before_gen = live.stats().generation;
    let mut bad = f.clone();
    bad.id = fid;
    bad.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(99)),
        span,
    });
    assert!(live.hot_swap_function(bad).is_err());
    assert_eq!(live.stats().generation, before_gen);
    assert_eq!(live.call(fid, vec![], &mut RecordingCaps::default()).expect("v0"), Value::I32(42));

    // Also test osr_entries counter is NOT inflated by normal JIT calls (osr_threshold == 0).
    let mut no_osr = TieredSession::new_verified(
        live.module().clone(),
        TieredOptions {
            call_threshold: 1,
            osr_threshold: 0,
            ..Default::default()
        },
    )
    .expect("no_osr");
    assert_eq!(no_osr.call(fid, vec![], &mut RecordingCaps::default()).expect("v0"), Value::I32(42));
    assert_eq!(
        no_osr.stats().osr_entries,
        0,
        "normal JIT call via run_jit_call_synced must not increment stats.osr_entries (got {})",
        no_osr.stats().osr_entries
    );
}

#[test]
fn shared_content_cache_empty_type_pool_on_identical_modules() {
    let cache = Arc::new(ContentCodeCache::default());
    let (m1, pair1, _) = build_type_intern_module("same_mod", false);
    let mut s1 = TieredSession::new_verified(
        m1,
        TieredOptions {
            cache: Arc::clone(&cache),
            compile_threads: 1,
            call_threshold: 1,
            osr_threshold: 0,
            ..Default::default()
        },
    )
    .expect("s1");
    s1.compile_reachable(pair1).expect("compile s1 pair");
    let mut caps1 = RecordingCaps::default();
    assert_eq!(s1.call(pair1, vec![], &mut caps1).expect("s1 call"), Value::I32(7));
    let expected = caps1.seen.lock().expect("lock").clone();

    // Fresh identical session hits cache directly WITHOUT running pre_intern_types.
    let (m2, pair2, _) = build_type_intern_module("same_mod", false);
    let mut s2 = TieredSession::new_verified(
        m2,
        TieredOptions {
            cache: Arc::clone(&cache),
            compile_threads: 1,
            call_threshold: 1,
            osr_threshold: 0,
            ..Default::default()
        },
    )
    .expect("s2");
    s2.compile_reachable(pair2).expect("cache hit s2 pair");
    assert_eq!(s2.stats().cache_hits, 1);
    let mut caps2 = RecordingCaps::default();
    let res2 = s2.call(pair2, vec![], &mut caps2);
    let seen = caps2.seen.lock().expect("lock").clone();
    assert!(
        res2.is_ok() && seen == expected,
        "Identical-module ContentCodeCache hit failed or dropped type_pool entry!\n\
         res={res2:?}\nexpected={expected:?}\ngot={seen:?}"
    );
}

#[test]
fn content_cache_eviction_invalidation_and_clear() {
    let cache = Arc::new(ContentCodeCache::new(2));
    let span = sp(0, 1);
    let make_session = |val: i32, cache: Arc<ContentCodeCache>| {
        let mut m = Module::new("ev");
        let mut f = Function::new("f", Type::I32, span);
        f.is_pub = true;
        let b = f.add_block();
        f.block_mut(b).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(val)),
            span,
        });
        let fid = m.add_function(f);
        let mut s = TieredSession::new_verified(
            m,
            TieredOptions {
                cache,
                ..Default::default()
            },
        )
        .expect("s");
        s.compile_reachable(fid).expect("compile");
        s
    };
    let _s1 = make_session(1, Arc::clone(&cache));
    let _s2 = make_session(2, Arc::clone(&cache));
    assert_eq!(cache.stats().entries, 2);
    assert_eq!(cache.stats().evictions, 0);
    let _s3 = make_session(3, Arc::clone(&cache));
    assert_eq!(cache.stats().entries, 2);
    assert_eq!(cache.stats().evictions, 1);
    cache.clear();
    assert_eq!(cache.stats().entries, 0);
}

#[test]
fn live_session_inplace_swap_rollback_and_pin_fallback() {
    let span = sp(0, 1);
    let mut m = Module::new("b04_rev_inplace");
    let mut f = Function::new("val", Type::I32, span);
    f.is_pub = true;
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(10)),
        span,
    });
    f.id = m.add_function(f.clone());
    let mut s = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("session");

    // Exclusive in-place fast path: valid swap succeeds.
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(20)),
        span,
    });
    let r1 = s.hot_swap_function(f.clone()).expect("swap 20");
    assert_eq!(r1.generation, 1);
    assert_eq!(s.call_by_name("val", vec![]).expect("20"), Value::I32(20));

    // Exclusive in-place fast path: invalid MIR rolls back cleanly.
    let mut bad = f.clone();
    bad.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(99)),
        span,
    });
    assert!(matches!(s.hot_swap_function(bad), Err(CraneliftError::Verify(_))));
    assert_eq!(s.generation(), 1);
    assert_eq!(s.call_by_name("val", vec![]).expect("still 20"), Value::I32(20));

    // External PinnedEpoch forces cloned fallback; pinned value stays 20 across swaps.
    let pin1 = s.pin_epoch();
    for v in 30..35i32 {
        f.block_mut(b).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(v)),
            span,
        });
        s.hot_swap_function(f.clone()).expect("pinned swap");
        assert_eq!(s.call_by_name("val", vec![]).expect("live"), Value::I32(v));
        assert_eq!(
            LiveSession::invoke_stateless_in_epoch(&pin1, 64, f.id, vec![]).expect("pin1"),
            Value::I32(20)
        );
    }
}
