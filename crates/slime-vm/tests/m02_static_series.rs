//! Two counted regions share an induction value. Eliminating a loop
//! requires proving every comparison and every checked update.
use slime_mir::{
    autodiff::{build_reverse_grad, AutodiffOptions},
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmError};

fn series(end: Option<i32>, increment: i32) -> (Module, String, bool) {
    let mut m = Module::new("regions");
    let span = Span::synthetic();
    let mut f = Function::new("series", Type::F64, span);
    let x = f.add_param("x", Type::F64, false, span);
    let int = |n| Operand::Const(ConstValue::I32(n));
    let copy = Operand::copy_local;
    let limit = end
        .map(int)
        .unwrap_or_else(|| copy(f.add_param("n", Type::I32, false, span)));
    let y = f.add_local("y", Type::F64, true, span);
    let i = f.add_local("i", Type::I32, true, span);
    let cond = f.add_local("test", Type::Bool, true, span);
    let entry = f.add_block();
    let h1 = f.add_block();
    let b1 = f.add_block();
    let h2 = f.add_block();
    let b2 = f.add_block();
    let exit = f.add_block();
    let assign = |id, rvalue| Statement::Assign {
        place: Place::local(id),
        rvalue,
        span,
    };
    let binary = |id, op, lhs, rhs| assign(id, Rvalue::BinaryOp { op, lhs, rhs });
    f.block_mut(entry).push(assign(y, Rvalue::Use(copy(x))));
    f.block_mut(entry).push(assign(i, Rvalue::Use(int(0))));
    f.block_mut(entry).set_term(Terminator::Goto(h1));
    for (head, body, after, bound, op, step) in [
        (h1, b1, h2, int(3), BinOp::FMul, 1),
        (h2, b2, exit, limit, BinOp::FAdd, increment),
    ] {
        f.block_mut(head)
            .push(binary(cond, BinOp::Lt, copy(i), bound));
        f.block_mut(head).set_term(Terminator::Branch {
            cond: copy(cond),
            then_block: body,
            else_block: after,
            span,
        });
        f.block_mut(body).push(binary(y, op, copy(y), copy(x)));
        f.block_mut(body)
            .push(binary(i, BinOp::CheckedAdd, copy(i), int(step)));
        f.block_mut(body).set_term(Terminator::Goto(head));
    }
    f.block_mut(exit).set_term(Terminator::Return {
        value: copy(y),
        span,
    });
    let id = m.add_function(f);
    let report =
        build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("series gradient");
    verify_all(&mut m).expect("verified series");
    (m, report.func_name, report.stats.tape_is_stack_only)
}

#[test]
fn static_and_runtime_regions_agree_with_exact_polynomial() {
    for end in [Some(8), None] {
        let (m, name, stack) = series(end, 1);
        for n in [1, 3, 8, 16] {
            let x = 0.75_f64;
            let mut args = vec![Value::F64(x)];
            if end.is_none() {
                args.push(Value::I32(n));
            }
            let run = |target: &str| {
                let mut vm = Vm::new(&m);
                let value = vm.call_by_name(target, args.clone()).expect("run");
                (value, vm.steps)
            };
            let (primal, p) = run("series");
            let (pair, r) = run(&name);
            let Value::F64(primal) = primal else {
                panic!("scalar")
            };
            let Value::Tuple(pair) = pair else {
                panic!("pair")
            };
            let [Value::F64(y), Value::F64(d)] = pair.as_slice() else {
                panic!("two scalars")
            };
            let extra = f64::from((end.unwrap_or(n) - 3).max(0));
            assert_eq!(y.to_bits(), primal.to_bits());
            assert_eq!(*y, x.powi(4) + extra * x);
            assert_eq!(*d, 4.0 * x.powi(3) + extra);
            if end.is_some() {
                eprintln!("static {p}->{r}");
                assert!(r <= 3 * p);
                assert!(stack);
            }
        }
    }
}

#[test]
fn unprovable_counter_increment_retains_overflow() {
    let (m, name, _) = series(Some(8), i32::MAX);
    for target in ["series", &name] {
        let err = Vm::new(&m)
            .call_by_name(target, vec![Value::F64(1.5)])
            .expect_err("overflow");
        assert!(matches!(
            err,
            VmError::Trap {
                code: TrapCode::IntegerOverflow,
                ..
            }
        ));
    }
}
