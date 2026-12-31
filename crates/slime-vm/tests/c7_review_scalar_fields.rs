//! A copied array preserves its old elements across a swap and a write through a checked index.
use slime_mir::autodiff::{build_reverse_grad, build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, AggregateKind, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmError};

fn model(write_index: u32) -> (Module, String, String) {
    let s = Span::synthetic();
    let mut m = Module::new("fields");
    let mut f = Function::new("sample", Type::F64, s);
    let x = f.add_param("x", Type::F64, false, s);
    let array = Type::Array(Box::new(Type::F64), 2);
    let current = f.add_local("current", array.clone(), true, s);
    let snapshot = f.add_local("snapshot", array, false, s);
    let square = f.add_local("square", Type::F64, false, s);
    let alias = f.add_local(
        "alias",
        Type::Ref {
            mutable: false,
            inner: Box::new(Type::F64),
        },
        false,
        s,
    );
    let a = f.add_local("a", Type::U32, false, s);
    let b = f.add_local("b", Type::U32, true, s);
    let product = f.add_local("product", Type::F64, false, s);
    let result = f.add_local("result", Type::F64, false, s);
    let block = f.add_block();
    let copy = Operand::copy_local;
    let assign = |place, rvalue| Statement::Assign {
        place,
        rvalue,
        span: s,
    };
    let set = |id, rvalue| assign(Place::local(id), rvalue);
    let literal = |i| Rvalue::Use(Operand::Const(ConstValue::U32(i)));
    let slot = |id, i| Place::local(id).index(i);
    let read = |id, i| Operand::Copy(slot(id, i));
    for stmt in [
        set(a, literal(0)),
        set(b, literal(1)),
        set(
            alias,
            Rvalue::Borrow {
                mutable: false,
                place: Place::local(x),
            },
        ),
        set(
            square,
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: copy(x),
                rhs: copy(x),
            },
        ),
        set(
            current,
            Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::F64),
                operands: vec![copy(square), Operand::Const(ConstValue::F64(1.0))],
            },
        ),
        set(snapshot, Rvalue::Use(copy(current))),
        Statement::Swap {
            a: slot(current, a),
            b: slot(current, b),
            span: s,
        },
        set(b, literal(write_index)),
        assign(
            slot(current, b),
            Rvalue::Use(Operand::Copy(Place::local(alias).deref())),
        ),
        set(
            product,
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: read(snapshot, a),
                rhs: read(current, b),
            },
        ),
        set(
            result,
            Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: copy(product),
                rhs: read(current, a),
            },
        ),
    ] {
        f.block_mut(block).push(stmt);
    }
    f.block_mut(block).set_term(Terminator::Return {
        value: copy(result),
        span: s,
    });
    let id = m.add_function(f);
    let grad = build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("grad");
    let vjp = build_reverse_vjp(&mut m, id, &AutodiffOptions::default()).expect("vjp");
    let opts = AutodiffOptions {
        generated_name: Some("bounded".into()),
        memory_budget: MemoryBudget::Bytes(4096),
        ..Default::default()
    };
    build_reverse_vjp(&mut m, id, &opts).expect("bounded");
    verify_all(&mut m).expect("valid MIR");
    (m, grad.func_name, vjp.func_name)
}

#[test]
fn snapshot_and_shared_read_survive_swap_and_overwrite() {
    let (m, grad, vjp) = model(1);
    for x in [-2.5_f64, -0., 0., 0.5, 3.] {
        let run = |name: &str, seed: Option<f64>| {
            let mut vm = Vm::new(&m);
            let mut args = vec![Value::F64(x)];
            args.extend(seed.map(Value::F64));
            let result = vm.call_by_name(name, args).expect("run");
            (result, vm.steps)
        };
        let (y, p) = run("sample", None);
        assert_eq!(y, Value::F64(x * x * x + 1.));
        let (pair, r) = run(&grad, None);
        eprintln!("copy + swap + borrow {p}->{r}");
        assert_eq!(pair, Value::Tuple(vec![y.clone(), Value::F64(3. * x * x)]));
        for seed in [-2.75, 0., 1.25] {
            let actual = run(&vjp, Some(seed)).0;
            assert_eq!(actual, run("bounded", Some(seed)).0);
            // The gradient accumulator starts at positive zero, including for
            // negative cotangents at a stationary point.
            let expected = if x == 0. { 0. } else { 3. * x * x * seed };
            assert_eq!(actual, Value::Tuple(vec![y.clone(), Value::F64(expected)]));
        }
        assert!(r <= 3 * p);
    }
}

#[test]
fn changing_the_write_index_to_array_length_traps_even_with_zero_seed() {
    let (m, grad, vjp) = model(2);
    for name in ["sample", grad.as_str(), vjp.as_str(), "bounded"] {
        let mut args = vec![Value::F64(2.)];
        if name == vjp || name == "bounded" {
            args.push(Value::F64(0.));
        }
        let err = Vm::new(&m).call_by_name(name, args).expect_err("bounds");
        assert!(
            matches!(
                err,
                VmError::Trap {
                    code: TrapCode::OutOfBounds,
                    ..
                }
            ),
            "{name} {err:?}"
        );
    }
}
