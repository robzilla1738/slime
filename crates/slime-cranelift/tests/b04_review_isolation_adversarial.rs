//! Blind adversarial B04 tests for `JitImage` isolation, private-method rebuild
//! precision, epoch pinning, rollback safety, live-edit bit fidelity, and
//! assertion-message invalidation.

use std::sync::{Arc, Barrier, Weak};
use std::thread;

use slime_cranelift::{CraneliftError, JitOptions, LiveSession, VerifyMode};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, GlobalDef, GlobalId, Module, Operand, Place,
    PrintFormat, Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::{CapabilityProvider, Value, Vm, VmImage};

struct StatefulProbe {
    ticks: i32,
    poison: bool,
}

impl CapabilityProvider for StatefulProbe {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        if cap == "Probe" && method == "tick" {
            let delta = match args.first() {
                Some(Value::I32(v)) => *v,
                _ => return Err(TrapCode::Panic),
            };
            if self.poison {
                return Err(TrapCode::AssertFailed);
            }
            let prev = self.ticks;
            self.ticks += 1;
            return Ok(Value::I32(prev * 10_000 + delta));
        }
        Err(TrapCode::Panic)
    }
}

fn sp(start: u32, end: u32) -> Span {
    Span::new(0, start, end)
}

fn build_thousand_test_isolation_module() -> (Module, GlobalId, GlobalId, Vec<slime_mir::FuncId>) {
    let mut m = Module::new("b04_rev_iso_1000");
    let span = sp(0, 1);
    let g_counter = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "g_counter".into(),
        ty: Type::I32,
        init: ConstValue::I32(10),
        is_param: false,
        is_mut: true,
        span,
    });
    let g_dirty = m.add_global(GlobalDef {
        id: GlobalId(1),
        name: "g_dirty".into(),
        ty: Type::Bool,
        init: ConstValue::Bool(false),
        is_param: false,
        is_mut: true,
        span,
    });

    let scalar = m.add_table_type("scalar", Type::I32);
    let tbl_def = m.add_table("scalar", scalar);

    // Helper that creates and drops one table so collection_releases() observes ordinal 1.
    let mut touch_table = Function::new("touch_table", Type::I32, span);
    let tb = touch_table.add_block();
    let tloc = touch_table.add_local("t", Type::Table(scalar), true, span);
    let _hloc = touch_table.add_local("h", Type::Handle(tbl_def), false, span);
    touch_table.block_mut(tb).push(Statement::Assign {
        place: Place::local(tloc),
        rvalue: Rvalue::TableNew {
            table_id: tbl_def,
            capacity: Operand::Const(ConstValue::U32(4)),
        },
        span,
    });
    touch_table.block_mut(tb).push(Statement::Assign {
        place: Place::local(_hloc),
        rvalue: Rvalue::TableInsert {
            table: Place::local(tloc),
            value: Operand::Const(ConstValue::I32(42)),
        },
        span,
    });
    touch_table.block_mut(tb).push(Statement::Drop {
        place: Place::local(tloc),
        span,
    });
    touch_table.block_mut(tb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span,
    });
    let touch_id = m.add_function(touch_table);

    let mut test_ids = Vec::with_capacity(1000);
    for i in 0..1000i32 {
        let mut f = Function::new(format!("test_{i}"), Type::I32, span);
        f.is_pub = true;
        f.needs.insert("Probe");
        let entry = f.add_block();
        let after_touch = f.add_block();

        let cur = f.add_local("cur", Type::I32, false, span);
        let ok_g = f.add_local("ok_g", Type::Bool, false, span);
        let was_dirty = f.add_local("was_dirty", Type::Bool, false, span);
        let not_dirty = f.add_local("not_dirty", Type::Bool, false, span);
        let next_g = f.add_local("next_g", Type::I32, false, span);
        let probe_res = f.add_local("probe_res", Type::I32, false, span);
        let touched = f.add_local("touched", Type::I32, false, span);

        let b = f.block_mut(entry);
        // Every test MUST observe the clean initial global values.
        b.push(Statement::Assign {
            place: Place::local(cur),
            rvalue: Rvalue::ReadGlobal(g_counter),
            span,
        });
        b.push(Statement::Assign {
            place: Place::local(ok_g),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(cur),
                rhs: Operand::Const(ConstValue::I32(10)),
            },
            span,
        });
        b.push(Statement::Assert {
            cond: Operand::copy_local(ok_g),
            code: TrapCode::AssertFailed,
            span,
        });
        b.push(Statement::Assign {
            place: Place::local(was_dirty),
            rvalue: Rvalue::ReadGlobal(g_dirty),
            span,
        });
        b.push(Statement::Assign {
            place: Place::local(not_dirty),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(was_dirty),
                rhs: Operand::Const(ConstValue::Bool(false)),
            },
            span,
        });
        b.push(Statement::Assert {
            cond: Operand::copy_local(not_dirty),
            code: TrapCode::AssertFailed,
            span,
        });

        // Mutate both globals and emit stdout so any leak breaks the next test.
        b.push(Statement::Assign {
            place: Place::local(next_g),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(cur),
                rhs: Operand::Const(ConstValue::I32(i + 500)),
            },
            span,
        });
        b.push(Statement::WriteGlobal {
            global: g_counter,
            value: Operand::copy_local(next_g),
            span,
        });
        b.push(Statement::WriteGlobal {
            global: g_dirty,
            value: Operand::Const(ConstValue::Bool(true)),
            span,
        });
        b.push(Statement::Print {
            format: PrintFormat::Signed,
            value: Some(Operand::Const(ConstValue::I32(i))),
            newline: true,
            span,
        });
        b.push(Statement::CapabilityCall {
            cap: "Probe".into(),
            method: "tick".into(),
            args: vec![Operand::Const(ConstValue::I32(i))],
            dst: Some(Place::local(probe_res)),
            span,
        });

        if i % 10 == 5 {
            // Leave globals dirty and stdout written, then trap.
            b.push(Statement::Assert {
                cond: Operand::Const(ConstValue::Bool(false)),
                code: TrapCode::AssertFailed,
                span,
            });
            b.set_term(Terminator::Return {
                value: Operand::copy_local(probe_res),
                span,
            });
        } else if i % 10 == 0 {
            b.set_term(Terminator::Call {
                callee: Operand::FuncRef(touch_id),
                args: vec![],
                dst: Some(Place::local(touched)),
                next: after_touch,
                span,
            });
            f.block_mut(after_touch).set_term(Terminator::Return {
                value: Operand::copy_local(probe_res),
                span,
            });
        } else {
            b.set_term(Terminator::Return {
                value: Operand::copy_local(probe_res),
                span,
            });
        }
        test_ids.push(m.add_function(f));
    }

    verify_all(&mut m).expect("verify 1000-test isolation module");
    (m, g_counter, g_dirty, test_ids)
}

#[test]
fn prepared_image_isolates_globals_stdout_traps_caps_and_traces_across_1000_tests() {
    let (m, _gc, _gd, test_ids) = build_thousand_test_isolation_module();
    let vm_image = VmImage::new(&m);
    let jit_image = LiveSession::new(
        m.clone(),
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("compile 1000-test module")
    .into_image();

    for (i, &fid) in test_ids.iter().enumerate() {
        let mut jit_inst = jit_image.instantiate().expect("instantiate jit");
        let mut vm_inst = vm_image.instantiate();
        let trace = i % 10 == 0;
        if trace {
            jit_inst.trace_collections();
            vm_inst.trace_collections();
        }
        let mut jit_caps = StatefulProbe {
            ticks: 0,
            poison: false,
        };
        let mut vm_caps = StatefulProbe {
            ticks: 0,
            poison: false,
        };

        let jit_res = jit_inst.call(fid, vec![], &mut jit_caps);
        let vm_res = vm_inst.call(fid, vec![], &mut vm_caps, None);
        let jit_out = jit_inst.take_stdout();
        let vm_out = vm_inst.take_stdout();

        assert_eq!(jit_out, format!("{i}\n"), "stdout bleed at test {i}");
        assert_eq!(jit_out, vm_out, "vm/jit stdout mismatch at test {i}");
        assert_eq!(jit_caps.ticks, 1, "provider call count drifted at test {i}");
        assert_eq!(vm_caps.ticks, 1, "vm provider call count drifted at test {i}");

        if i % 10 == 5 {
            assert!(
                matches!(jit_res, Err(CraneliftError::Trap { code: TrapCode::AssertFailed, .. })),
                "expected trap at test {i}, got {jit_res:?}"
            );
            assert!(vm_res.is_err(), "expected VM trap at test {i}");
        } else {
            let expected = Value::I32(i as i32);
            assert_eq!(jit_res.expect("jit ok"), expected, "jit value at test {i}");
            assert_eq!(vm_res.expect("vm ok"), expected, "vm value at test {i}");
        }
        if trace {
            let (jc, jr) = jit_inst.collection_releases().expect("jit trace");
            let (vc, vr) = vm_inst.collection_releases().expect("vm trace");
            assert_eq!(jc, 1, "stale collection ordinal at test {i}");
            assert_eq!(jr.len(), 1, "stale release log at test {i}");
            assert_eq!((jc, jr.as_slice()), (vc, vr), "vm/jit trace mismatch at test {i}");
        }
    }
}

#[test]
fn concurrent_jit_instances_isolate_globals_stdout_traps_and_providers() {
    let (m, _gc, _gd, test_ids) = build_thousand_test_isolation_module();
    let image = Arc::new(
        LiveSession::new(
            m,
            JitOptions {
                verify_mode: VerifyMode::Full,
                ..Default::default()
            },
        )
        .expect("compile")
        .into_image(),
    );
    let ids = Arc::new(test_ids);
    let threads = 8;
    let barrier = Arc::new(Barrier::new(threads));

    thread::scope(|scope| {
        for t in 0..threads {
            let image = Arc::clone(&image);
            let ids = Arc::clone(&ids);
            let barrier = Arc::clone(&barrier);
            scope.spawn(move || {
                barrier.wait();
                for i in (t..ids.len()).step_by(threads) {
                    let fid = ids[i];
                    let mut inst = image.instantiate().expect("instantiate");
                    if i % 10 == 0 {
                        inst.trace_collections();
                    }
                    let mut caps = StatefulProbe {
                        ticks: 0,
                        poison: false,
                    };
                    let res = inst.call(fid, vec![], &mut caps);
                    assert_eq!(inst.take_stdout(), format!("{i}\n"));
                    assert_eq!(caps.ticks, 1);
                    if i % 10 == 5 {
                        assert!(matches!(
                            res,
                            Err(CraneliftError::Trap { code: TrapCode::AssertFailed, .. })
                        ));
                    } else {
                        assert_eq!(res.expect("ok"), Value::I32(i as i32));
                    }
                    if i % 10 == 0 {
                        let (c, r) = inst.collection_releases().expect("trace");
                        assert_eq!(c, 1);
                        assert_eq!(r.len(), 1);
                    }
                }
            });
        }
    });
}

fn const_fn(name: &str, val: i32, span: Span) -> Function {
    let mut f = Function::new(name, Type::I32, span);
    f.is_no_alloc = true;
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(val)),
        span,
    });
    f
}

fn add_const_fn(name: &str, val: i32, span: Span) -> Function {
    let mut f = Function::new(name, Type::I32, span);
    f.is_no_alloc = true;
    let x = f.add_local("x", Type::I32, false, span);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Const(ConstValue::I32(val)),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span,
    });
    f
}

#[test]
fn private_method_hot_swap_rebuilds_only_target_and_preserves_epochs_and_rollback() {
    let mut m = Module::new("b04_rev_rebuild");
    let span = sp(0, 1);
    let priv_a_id = m.add_function(const_fn("priv_a", 10, span));
    let priv_b_id = m.add_function(const_fn("priv_b", 20, span));
    let dead_id = m.add_function(const_fn("unreachable_dead", 99, span));

    for i in 0..1000 {
        let target = if i < 50 { priv_a_id } else { priv_b_id };
        let mut t = Function::new(format!("test_{i}"), Type::I32, span);
        t.is_pub = true;
        let b0 = t.add_block();
        let b1 = t.add_block();
        let r = t.add_local("r", Type::I32, false, span);
        t.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(target),
            args: vec![],
            dst: Some(Place::local(r)),
            next: b1,
            span,
        });
        t.block_mut(b1).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span,
        });
        m.add_function(t);
    }

    let mut session = LiveSession::new(
        m.clone(),
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("compile");

    let bundle_a0 = session.epoch_module_weak(priv_a_id).expect("a0");
    let bundle_b0 = session.epoch_module_weak(priv_b_id).expect("b0");
    let bundle_dead0 = session.epoch_module_weak(dead_id).expect("dead0");
    let pin0 = session.pin_epoch();

    // 1. First scalar literal edit parameterizes priv_a; second reuses that machine code (0 rebuilt).
    let mut a1_init = const_fn("priv_a", 12, span);
    a1_init.id = priv_a_id;
    let rep1_init = session.hot_swap_function(a1_init).expect("parameterize swap");
    assert_eq!(rep1_init.generation, 1);
    let bundle_a1 = session.epoch_module_weak(priv_a_id).expect("a1_init");
    let mut a1 = const_fn("priv_a", 11, span);
    a1.id = priv_a_id;
    let rep1 = session.hot_swap_function(a1).expect("literal swap");
    assert!(rep1.reused_code, "second scalar literal change should reuse code");
    assert_eq!(rep1.generation, 2);
    assert!(Weak::ptr_eq(&bundle_a1, &session.epoch_module_weak(priv_a_id).expect("a1")));
    assert!(Weak::ptr_eq(&bundle_b0, &session.epoch_module_weak(priv_b_id).expect("b1")));
    let pin1 = session.pin_epoch();

    // 2. Structural edit on priv_a rebuilds ONLY priv_a; priv_b and unreachable_dead stay pinned.
    let mut a2 = add_const_fn("priv_a", 30, span);
    a2.id = priv_a_id;
    let rep2 = session.hot_swap_function(a2).expect("structural swap");
    assert!(!rep2.reused_code, "structural change must compile new code");
    assert_eq!(rep2.generation, 3);
    let bundle_a2 = session.epoch_module_weak(priv_a_id).expect("a2");
    assert!(!Weak::ptr_eq(&bundle_a1, &bundle_a2));
    assert!(Weak::ptr_eq(&bundle_b0, &session.epoch_module_weak(priv_b_id).expect("b2")));
    assert!(Weak::ptr_eq(&bundle_dead0, &session.epoch_module_weak(dead_id).expect("dead2")));
    let pin2 = session.pin_epoch();

    // 3. Rollback: signature mismatch, MIR type error, and host rollback leave state untouched.
    let mut bad_sig = Function::new("priv_a", Type::I64, span);
    bad_sig.id = priv_a_id;
    let bb = bad_sig.add_block();
    bad_sig.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I64(1)),
        span,
    });
    assert!(matches!(
        session.hot_swap_function(bad_sig),
        Err(CraneliftError::SignatureMismatch { .. })
    ));

    let mut bad_mir = Function::new("priv_a", Type::I32, span);
    bad_mir.id = priv_a_id;
    let bb = bad_mir.add_block();
    bad_mir.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(1)),
        span,
    });
    assert!(matches!(
        session.hot_swap_function(bad_mir),
        Err(CraneliftError::Verify(_))
    ));

    let mut rolled_mod = session.module().clone();
    let mut a_rb = add_const_fn("priv_a", 999, span);
    a_rb.id = priv_a_id;
    rolled_mod.functions[priv_a_id.index()] = a_rb;
    assert_eq!(
        session.hot_swap_module(rolled_mod, || false).expect("host reject"),
        None
    );
    assert_eq!(session.generation(), 3);
    assert_eq!(session.call_by_name("test_0", vec![]).expect("a"), Value::I32(31));
    assert_eq!(session.call_by_name("test_500", vec![]).expect("b"), Value::I32(20));

    // 4. Concurrent readers on pinned generations 0, 1, 2 while main thread swaps 3..12.
    let barrier = Arc::new(Barrier::new(4));
    let t_a_id = session.module().func_by_name("test_0").expect("test_0").id;
    thread::scope(|scope| {
        for (pin, expected) in [(pin0, 10), (pin1, 11), (pin2, 31)] {
            let barrier = Arc::clone(&barrier);
            scope.spawn(move || {
                barrier.wait();
                for _ in 0..50 {
                    let v = LiveSession::invoke_stateless_in_epoch(&pin, 64, t_a_id, vec![])
                        .expect("pinned call");
                    assert_eq!(v, Value::I32(expected));
                }
            });
        }
        barrier.wait();
        for k in 0..10i32 {
            let mut ak = add_const_fn("priv_a", 100 + k, span);
            ak.id = priv_a_id;
            session.hot_swap_function(ak).expect("swap");
            assert_eq!(
                session.call_by_name("test_0", vec![]).expect("live"),
                Value::I32(101 + k)
            );
        }
    });

    drop(session);
    assert!(bundle_a0.upgrade().is_none(), "retired bundle a0 leaked");
    assert!(bundle_a2.upgrade().is_none(), "retired bundle a2 leaked");
    assert!(bundle_b0.upgrade().is_none(), "retired bundle b0 leaked");
}

#[test]
fn live_edit_float_signed_zero_nan_bounds_bool_flip_and_revert_match_clean_vm() {
    let span = sp(0, 1);

    // f64 bits: +0.0, -0.0, two distinct NaNs, revert to +0.0
    let mut mf = Module::new("b04_rev_f64");
    let mut ff = Function::new("val", Type::F64, span);
    let fb = ff.add_block();
    ff.block_mut(fb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::F64(0.0)),
        span,
    });
    ff.id = mf.add_function(ff.clone());
    let mut jf = LiveSession::new(mf, JitOptions::default()).expect("compile f64");
    for bits in [
        0x0000_0000_0000_0000u64,
        0x8000_0000_0000_0000,
        0x7ff8_0000_0000_1234,
        0xfff8_0000_dead_beef,
        0x0000_0000_0000_0000,
    ] {
        ff.block_mut(fb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::F64(f64::from_bits(bits))),
            span,
        });
        jf.hot_swap_function(ff.clone()).expect("swap f64");
        let got = jf.call_by_name("val", vec![]).expect("jit f64");
        let mut clean = Module::new("clean_f64");
        clean.add_function(ff.clone());
        let vm_got = Vm::new(&clean).call_by_name("val", vec![]).expect("vm f64");
        let expected = Value::F64(f64::from_bits(bits));
        assert!(got.bit_eq(&expected), "jit bit mismatch for {bits:#x}: {got:?}");
        assert!(vm_got.bit_eq(&expected), "vm bit mismatch for {bits:#x}: {vm_got:?}");
    }

    // i64 bounds + revert A -> B -> C -> A
    let mut mi = Module::new("b04_rev_i64");
    let mut fi = Function::new("val", Type::I64, span);
    let ib = fi.add_block();
    fi.block_mut(ib).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I64(0)),
        span,
    });
    fi.id = mi.add_function(fi.clone());
    let mut ji = LiveSession::new(mi, JitOptions::default()).expect("compile i64");
    for v in [42i64, i64::MIN, i64::MAX, 42] {
        fi.block_mut(ib).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I64(v)),
            span,
        });
        ji.hot_swap_function(fi.clone()).expect("swap i64");
        assert_eq!(ji.call_by_name("val", vec![]).expect("jit i64"), Value::I64(v));
    }

    // bool flip + type-change rejection
    let mut mb = Module::new("b04_rev_bool");
    let mut fbool = Function::new("val", Type::Bool, span);
    let bb = fbool.add_block();
    fbool.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Bool(false)),
        span,
    });
    fbool.id = mb.add_function(fbool.clone());
    let mut jb = LiveSession::new(mb, JitOptions::default()).expect("compile bool");
    for v in [true, false, true] {
        fbool.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Bool(v)),
            span,
        });
        jb.hot_swap_function(fbool.clone()).expect("swap bool");
        assert_eq!(jb.call_by_name("val", vec![]).expect("jit bool"), Value::Bool(v));
    }
    let mut wrong_ret = Function::new("val", Type::U64, span);
    wrong_ret.id = fbool.id;
    let wb = wrong_ret.add_block();
    wrong_ret.block_mut(wb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(u64::MAX)),
        span,
    });
    assert!(matches!(
        jb.hot_swap_function(wrong_ret),
        Err(CraneliftError::SignatureMismatch { .. })
    ));
}

#[test]
fn hot_swap_module_updates_assertion_messages_with_unchanged_bodies() {
    let assert_span = sp(10, 20);
    let mut m = Module::new("b04_rev_assert_msg");
    let mut f = Function::new("boom", Type::Unit, sp(0, 30));
    f.is_pub = true;
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(false)),
        code: TrapCode::AssertFailed,
        span: assert_span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: assert_span,
    });
    m.add_function(f);
    m.assertion_messages
        .insert(assert_span, "first reason".into());

    let mut session = LiveSession::new(m.clone(), JitOptions::default()).expect("compile");
    let err1 = session.call_by_name("boom", vec![]).expect_err("must trap");
    assert!(
        err1.to_string().contains("first reason"),
        "expected initial assertion message, got: {err1}"
    );

    let mut next = m.clone();
    next.assertion_messages
        .insert(assert_span, "second reason".into());
    let changed = session
        .hot_swap_module(next, || true)
        .expect("swap assertion message")
        .expect("committed");
    assert_eq!(changed, 0, "no function body changed");

    let err2 = session.call_by_name("boom", vec![]).expect_err("must trap");
    assert!(
        err2.to_string().contains("second reason"),
        "stale assertion message leaked after hot_swap_module: {err2}"
    );
}
