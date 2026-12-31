//! A constant bound of zero or one has no reason to save a replay stack.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions};
use slime_mir::{
    verify_all, BinOp, CastKind, ConstValue, Function, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, Type,
};
use slime_vm::{Value, Vm};

fn exercise(n: i32, observe_counter: bool) {
    let span = Span::synthetic();
    let mut f = Function::new("power", Type::F64, span);
    let x = f.add_param("x", Type::F64, false, span);
    let y = f.add_local("y", Type::F64, true, span);
    let i = f.add_local("i", Type::I32, true, span);
    let cond = f.add_local("cond", Type::Bool, true, span);
    let entry = f.add_block();
    let header = f.add_block();
    let body = f.add_block();
    let exit = f.add_block();
    let int = |n| Operand::Const(ConstValue::I32(n));
    let copy = Operand::copy_local;
    let assign = |local, rvalue| Statement::Assign {
        place: Place::local(local),
        rvalue,
        span,
    };
    let bin = |local, op, lhs, rhs| assign(local, Rvalue::BinaryOp { op, lhs, rhs });
    f.block_mut(entry)
        .push(bin(y, BinOp::FMul, copy(x), copy(x)));
    f.block_mut(entry).push(assign(i, Rvalue::Use(int(0))));
    f.block_mut(entry).set_term(Terminator::Goto(header));
    f.block_mut(header)
        .push(bin(cond, BinOp::Lt, copy(i), int(n)));
    f.block_mut(header).set_term(Terminator::Branch {
        cond: copy(cond),
        then_block: body,
        else_block: exit,
        span,
    });
    f.block_mut(body)
        .push(bin(y, BinOp::FMul, copy(y), copy(y)));
    f.block_mut(body)
        .push(bin(i, BinOp::CheckedAdd, copy(i), int(1)));
    f.block_mut(body).set_term(Terminator::Goto(header));
    f.block_mut(exit)
        .push(bin(y, BinOp::FMul, copy(y), copy(x)));
    if observe_counter {
        let count = f.add_local("count", Type::F64, false, span);
        f.block_mut(exit).push(assign(
            count,
            Rvalue::Cast {
                kind: CastKind::I32ToF64,
                operand: copy(i),
            },
        ));
        f.block_mut(exit)
            .push(bin(y, BinOp::FAdd, copy(y), copy(count)));
    }
    f.block_mut(exit).set_term(Terminator::Return {
        value: copy(y),
        span,
    });
    let mut m = Module::new("short");
    let id = m.add_function(f);
    let report = build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("gradient");
    verify_all(&mut m).expect("verify derivative");
    for x in [-1.5_f64, 0.5] {
        let run = |name: &str| {
            let mut vm = Vm::new(&m);
            let value = vm.call_by_name(name, vec![Value::F64(x)]).expect("power");
            (value, vm.steps)
        };
        let (primal, p) = run("power");
        let (pair, r) = run(&report.func_name);
        let Value::F64(primal) = primal else {
            panic!("primal")
        };
        let Value::Tuple(pair) = pair else {
            panic!("gradient pair")
        };
        let [Value::F64(y), Value::F64(d)] = pair.as_slice() else {
            panic!("two doubles")
        };
        let power = if n == 0 { 3 } else { 5 };
        let offset = if observe_counter { f64::from(n) } else { 0.0 };
        assert_eq!(y.to_bits(), primal.to_bits());
        assert_eq!(*y, x.powi(power) + offset);
        assert_eq!(*d, f64::from(power) * x.powi(power - 1));
        if !observe_counter {
            eprintln!("power n={n} {p}->{r} steps");
            assert!(r <= 3 * p, "primal={p} reverse={r}");
            assert!(report.stats.tape_is_stack_only);
            let locals = &m.functions[report.func_id.index()].locals;
            assert!(!locals
                .iter()
                .any(|v| matches!(v.ty, Type::Columns(_) | Type::Array(..))));
            let saved_bytes: usize = locals
                .iter()
                .filter(|v| v.name.starts_with("__ad_sv_"))
                .map(|v| slime_mir::autodiff::budget::storage_bytes(&m, &v.ty))
                .sum();
            assert_eq!(report.stats.estimated_tape_bytes, saved_bytes);
        }
    }
}

#[test]
fn zero_trips() {
    exercise(0, false);
}

#[test]
fn one_trip() {
    exercise(1, false);
}

#[test]
fn observed_exit_counter_is_not_lost() {
    exercise(0, true);
    exercise(1, true);
}
