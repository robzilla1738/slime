//! Static projections preserve the aggregate value at construction time.
//! Invalid indices must still trap.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, AggregateKind, BinOp, CastKind, ConstValue, Function, Module, Operand, Place,
    Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmError};

fn sample(index: Option<u32>) -> (Module, String) {
    let mut m = Module::new("projection");
    let span = Span::synthetic();
    let mut f = Function::new("array", Type::F64, span);
    let x = f.add_param("x", Type::F64, true, span);
    let a = f.add_local("a", Type::Array(Box::new(Type::F64), 2), true, span);
    let i = f.add_local("i", Type::U32, false, span);
    let j = f.add_local("j", Type::U32, false, span);
    let y = f.add_local("y", Type::F64, false, span);
    let block = f.add_block();
    let assign = |local, rvalue| Statement::Assign {
        place: Place::local(local),
        rvalue,
        span,
    };
    let k = |n| Rvalue::Use(Operand::Const(ConstValue::U32(n)));
    let copy = Operand::copy_local;
    let mut push = |s| f.block_mut(block).push(s);
    let selected = index.map(k).unwrap_or_else(|| Rvalue::Cast {
        kind: CastKind::F64ToU32Checked,
        operand: copy(x),
    });
    push(assign(i, selected));
    push(assign(j, k(1)));
    push(assign(
        a,
        Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::F64),
            operands: vec![copy(x), Operand::Const(ConstValue::F64(2.0))],
        },
    ));
    push(assign(
        x,
        Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: copy(x),
            rhs: copy(x),
        },
    ));
    push(Statement::Swap {
        a: Place::local(a).index(i),
        b: Place::local(a).index(j),
        span,
    });
    push(assign(
        y,
        Rvalue::BinaryOp {
            op: BinOp::FSub,
            lhs: Operand::Copy(Place::local(a).index(j)),
            rhs: copy(x),
        },
    ));
    f.block_mut(block).set_term(Terminator::Return {
        value: copy(y),
        span,
    });
    let id = m.add_function(f);
    let report = build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("gradient");
    build_reverse_grad(
        &mut m,
        id,
        &AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(1024),
            generated_name: Some("reference".into()),
            ..Default::default()
        },
    )
    .expect("bounded control");
    verify_all(&mut m).expect("verify");
    (m, report.func_name)
}

#[test]
fn static_swap_and_overwrite_preserve_values_and_adjoints() {
    let (m, name) = sample(Some(0));
    for x in [-1.5, 0.625, -0.0, 0.0] {
        let run = |target: &str| {
            let mut vm = Vm::new(&m);
            let v = vm
                .call_by_name(target, vec![Value::F64(x)])
                .expect("execute");
            (v, vm.steps)
        };
        let (primal, p) = run("array");
        let (actual, r) = run(&name);
        let (reference, _) = run("reference");
        let bits = |value: Value| {
            let Value::Tuple(v) = value else {
                panic!("tuple")
            };
            let [Value::F64(y), Value::F64(d)] = v.as_slice() else {
                panic!("scalar pair")
            };
            (y.to_bits(), d.to_bits())
        };
        let Value::F64(primal) = primal else {
            panic!("scalar")
        };
        let pair = bits(actual);
        assert_eq!(primal.to_bits(), (x - x * x).to_bits());
        assert_eq!(pair, (primal.to_bits(), (1.0 - 2.0 * x).to_bits()));
        assert_eq!(pair, bits(reference));
        assert!(r <= 3 * p, "{x} {p}->{r}");
    }
}

#[test]
fn invalid_index_still_traps() {
    let (m, name) = sample(Some(2));
    for target in ["array", &name] {
        let error = Vm::new(&m)
            .call_by_name(target, vec![Value::F64(1.0)])
            .expect_err("out of bounds");
        assert!(
            matches!(
                error,
                VmError::Trap {
                    code: TrapCode::OutOfBounds,
                    ..
                }
            ),
            "{error:?}"
        );
    }
}

#[test]
fn runtime_projection_retains_both_traps() {
    let (m, name) = sample(None);
    for target in ["array", &name] {
        for (x, expected) in [
            (-1.0, TrapCode::IntegerOverflow),
            (2.5, TrapCode::OutOfBounds),
        ] {
            let error = Vm::new(&m)
                .call_by_name(target, vec![Value::F64(x)])
                .expect_err("invalid index");
            assert!(
                matches!(error, VmError::Trap {code,..} if code==expected),
                "{error:?}"
            );
        }
    }
}
