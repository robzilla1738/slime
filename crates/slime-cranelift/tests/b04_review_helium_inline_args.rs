//! Independent blind adversarial tests for `TieredSession::run_jit_call_isolated`
//! inline `[0u64; 8]` argument boundary and heap/copy accounting (B04 / PR #450).

use slime_cranelift::{JitOptions, TieredOptions, TieredSession, VerifyMode};
use slime_mir::{
    verify_all, BinOp, ConstValue, FieldDef, Function, MirIntrinsic, Module, Operand, Place,
    Rvalue, Span, Statement, StructDef, StructId, Terminator, Type,
};
use slime_vm::{NullCapabilities, Value, Vm};

fn add_counter_fn(m: &mut Module, intrinsic: MirIntrinsic) -> slime_mir::FuncId {
    let mut f = Function::new(format!("q_{intrinsic:?}"), Type::U64, Span::synthetic());
    f.intrinsic = Some(intrinsic);
    m.add_function(f)
}

fn direct_sum_module(n_params: usize) -> Module {
    let span = Span::synthetic();
    let mut m = Module::new(format!("direct_{n_params}"));
    let q_copies = add_counter_fn(&mut m, MirIntrinsic::BufferCopies);
    let q_allocs = add_counter_fn(&mut m, MirIntrinsic::HeapAllocs);
    let q_bytes = add_counter_fn(&mut m, MirIntrinsic::HeapBytes);

    let mut f = Function::new("sum_direct", Type::Tuple(vec![Type::I64, Type::U64, Type::U64, Type::U64]), span);
    f.is_pub = true;
    let params: Vec<_> = (0..n_params)
        .map(|i| f.add_param(format!("p{i}"), Type::I64, false, span))
        .collect();
    let acc = f.add_local("acc", Type::I64, true, span);
    let copies = f.add_local("copies", Type::U64, false, span);
    let allocs = f.add_local("allocs", Type::U64, false, span);
    let bytes = f.add_local("bytes", Type::U64, false, span);
    let bb0 = f.add_block();
    let bb1 = f.add_block();
    let bb2 = f.add_block();
    let bb3 = f.add_block();
    f.block_mut(bb0).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
        span,
    });
    for (i, p) in params.iter().enumerate() {
        let weighted = f.add_local(format!("w{i}"), Type::I64, false, span);
        let next = f.add_local(format!("n{i}"), Type::I64, false, span);
        f.block_mut(bb0).push(Statement::Assign {
            place: Place::local(weighted),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedMul,
                lhs: Operand::copy_local(*p),
                rhs: Operand::Const(ConstValue::I64((i as i64) + 1)),
            },
            span,
        });
        f.block_mut(bb0).push(Statement::Assign {
            place: Place::local(next),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(acc),
                rhs: Operand::copy_local(weighted),
            },
            span,
        });
        f.block_mut(bb0).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::Use(Operand::copy_local(next)),
            span,
        });
    }
    f.block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(q_copies),
        args: vec![],
        dst: Some(Place::local(copies)),
        next: bb1,
        span,
    });
    f.block_mut(bb1).set_term(Terminator::Call {
        callee: Operand::FuncRef(q_allocs),
        args: vec![],
        dst: Some(Place::local(allocs)),
        next: bb2,
        span,
    });
    f.block_mut(bb2).set_term(Terminator::Call {
        callee: Operand::FuncRef(q_bytes),
        args: vec![],
        dst: Some(Place::local(bytes)),
        next: bb3,
        span,
    });
    let ret = f.add_local("ret", Type::Tuple(vec![Type::I64, Type::U64, Type::U64, Type::U64]), false, span);
    f.block_mut(bb3).push(Statement::Assign {
        place: Place::local(ret),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Tuple,
            operands: vec![
                Operand::copy_local(acc),
                Operand::copy_local(copies),
                Operand::copy_local(allocs),
                Operand::copy_local(bytes),
            ],
        },
        span,
    });
    f.block_mut(bb3).set_term(Terminator::Return {
        value: Operand::copy_local(ret),
        span,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid direct MIR");
    m
}

fn mixed_agg_module(n_params: usize) -> (Module, StructId) {
    let span = Span::synthetic();
    let mut m = Module::new(format!("mixed_{n_params}"));
    let q_copies = add_counter_fn(&mut m, MirIntrinsic::BufferCopies);
    let q_allocs = add_counter_fn(&mut m, MirIntrinsic::HeapAllocs);
    let q_bytes = add_counter_fn(&mut m, MirIntrinsic::HeapBytes);
    let sid = StructId(0);
    m.add_struct(StructDef {
        id: sid,
        name: "Pair".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::I64, default_value: None, span },
            FieldDef { name: "b".into(), ty: Type::I64, default_value: None, span },
        ],
        is_copy: true,
        is_world: false,
        span,
    });
    let mut f = Function::new("sum_mixed", Type::Tuple(vec![Type::I64, Type::U64, Type::U64, Type::U64]), span);
    f.is_pub = true;
    let params: Vec<(slime_mir::LocalId, bool)> = (0..n_params)
        .map(|i| {
            let is_agg = i % 2 == 1;
            let ty = if is_agg { Type::Struct(sid) } else { Type::I64 };
            (f.add_param(format!("p{i}"), ty, false, span), is_agg)
        })
        .collect();
    let acc = f.add_local("acc", Type::I64, true, span);
    let copies = f.add_local("copies", Type::U64, false, span);
    let allocs = f.add_local("allocs", Type::U64, false, span);
    let bytes = f.add_local("bytes", Type::U64, false, span);
    let bb0 = f.add_block();
    let bb1 = f.add_block();
    let bb2 = f.add_block();
    let bb3 = f.add_block();
    f.block_mut(bb0).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
        span,
    });
    for (i, (p, is_agg)) in params.iter().enumerate() {
        let term = if *is_agg {
            let s = f.add_local(format!("s{i}"), Type::I64, false, span);
            f.block_mut(bb0).push(Statement::Assign {
                place: Place::local(s),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd,
                    lhs: Operand::Copy(Place::local(*p).field(0)),
                    rhs: Operand::Copy(Place::local(*p).field(1)),
                },
                span,
            });
            s
        } else {
            *p
        };
        let next = f.add_local(format!("n{i}"), Type::I64, false, span);
        f.block_mut(bb0).push(Statement::Assign {
            place: Place::local(next),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(acc),
                rhs: Operand::copy_local(term),
            },
            span,
        });
        f.block_mut(bb0).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::Use(Operand::copy_local(next)),
            span,
        });
    }
    f.block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(q_copies),
        args: vec![],
        dst: Some(Place::local(copies)),
        next: bb1,
        span,
    });
    f.block_mut(bb1).set_term(Terminator::Call {
        callee: Operand::FuncRef(q_allocs),
        args: vec![],
        dst: Some(Place::local(allocs)),
        next: bb2,
        span,
    });
    f.block_mut(bb2).set_term(Terminator::Call {
        callee: Operand::FuncRef(q_bytes),
        args: vec![],
        dst: Some(Place::local(bytes)),
        next: bb3,
        span,
    });
    let ret = f.add_local("ret", Type::Tuple(vec![Type::I64, Type::U64, Type::U64, Type::U64]), false, span);
    f.block_mut(bb3).push(Statement::Assign {
        place: Place::local(ret),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Tuple,
            operands: vec![
                Operand::copy_local(acc),
                Operand::copy_local(copies),
                Operand::copy_local(allocs),
                Operand::copy_local(bytes),
            ],
        },
        span,
    });
    f.block_mut(bb3).set_term(Terminator::Return {
        value: Operand::copy_local(ret),
        span,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid mixed MIR");
    (m, sid)
}

#[test]
fn inline_args_boundaries_7_8_9_and_mixed_aggregates_match_vm_and_counters() {
    for n in [7usize, 8, 9] {
        let m = direct_sum_module(n);
        let args: Vec<Value> = (0..n).map(|i| Value::I64((i as i64) * 3 - 5)).collect();
        let mut vm = Vm::new(&m);
        let want = vm
            .call_by_name_with_caps("sum_direct", args.clone(), &mut NullCapabilities, None)
            .expect("vm direct");

        let mut tiered = TieredSession::new_verified(
            m,
            TieredOptions {
                call_threshold: 1,
                jit_options: JitOptions {
                    verify_mode: VerifyMode::Full,
                    ..JitOptions::default()
                },
                ..TieredOptions::default()
            },
        )
        .expect("tiered");
        for _ in 0..3 {
            let got = tiered
                .call_by_name_with_caps("sum_direct", args.clone(), &mut NullCapabilities)
                .expect("jit direct");
            assert_eq!(got, want, "direct mismatch for n={n}");
        }
        assert!(tiered.stats().jit_calls >= 1);
    }

    for n in [8usize, 10] {
        let (m, sid) = mixed_agg_module(n);
        let args: Vec<Value> = (0..n)
            .map(|i| {
                if i % 2 == 1 {
                    Value::Struct {
                        id: sid,
                        fields: vec![Value::I64(i as i64 * 10), Value::I64(i as i64 + 1)],
                    }
                } else {
                    Value::I64(i as i64 * 2 + 7)
                }
            })
            .collect();
        let mut vm = Vm::new(&m);
        let want = vm
            .call_by_name_with_caps("sum_mixed", args.clone(), &mut NullCapabilities, None)
            .expect("vm mixed");

        let mut tiered = TieredSession::new_verified(
            m,
            TieredOptions {
                call_threshold: 1,
                jit_options: JitOptions {
                    verify_mode: VerifyMode::Full,
                    ..JitOptions::default()
                },
                ..TieredOptions::default()
            },
        )
        .expect("tiered mixed");
        for _ in 0..3 {
            let got = tiered
                .call_by_name_with_caps("sum_mixed", args.clone(), &mut NullCapabilities)
                .expect("jit mixed");
            assert_eq!(got, want, "mixed mismatch (acc/copies/allocs/bytes) for n={n}");
        }
        assert!(tiered.stats().jit_calls >= 1);
    }
}
