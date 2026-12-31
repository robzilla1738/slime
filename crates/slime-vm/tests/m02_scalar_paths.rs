//! Piecewise paths must execute their own reverse actions, including any
//! trapping selector, without replaying an inactive arm.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, BinOp, CastKind, ConstValue, Function, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, TrapCode, Type, UnOp,
};
use slime_vm::{Value, Vm, VmError};

fn piecewise(use_switch: bool) -> (Module, String) {
    let span = Span::synthetic();
    let mut m = Module::new("paths");
    let mut f = Function::new("piecewise", Type::F64, span);
    let x = f.add_param("x", Type::F64, false, span);
    let y = f.add_local("y", Type::F64, true, span);
    let k = f.add_local(
        "k",
        if use_switch { Type::U32 } else { Type::Bool },
        false,
        span,
    );
    let entry = f.add_block();
    let left = f.add_block();
    let right = f.add_block();
    let join = f.add_block();
    let copy = Operand::copy_local;
    let assign = |local, rvalue| Statement::Assign {
        place: Place::local(local),
        rvalue,
        span,
    };
    let (expr, term) = if use_switch {
        (
            Rvalue::Cast {
                kind: CastKind::F64ToU32Checked,
                operand: copy(x),
            },
            Terminator::SwitchInt {
                discr: copy(k),
                targets: vec![(0, left)],
                otherwise: right,
                span,
            },
        )
    } else {
        (
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: copy(x),
                rhs: Operand::Const(ConstValue::F64(0.0)),
            },
            Terminator::Branch {
                cond: copy(k),
                then_block: left,
                else_block: right,
                span,
            },
        )
    };
    f.block_mut(entry).push(assign(k, expr));
    f.block_mut(entry).set_term(term);
    f.block_mut(left).push(assign(
        y,
        Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: copy(x),
            rhs: copy(x),
        },
    ));
    f.block_mut(left).set_term(Terminator::Goto(join));
    f.block_mut(right).push(assign(
        y,
        Rvalue::UnaryOp {
            op: UnOp::FExp,
            operand: copy(x),
        },
    ));
    f.block_mut(right).set_term(Terminator::Goto(join));
    f.block_mut(join).set_term(Terminator::Return {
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
    verify_all(&mut m).expect("verified paths");
    (m, report.func_name)
}

#[test]
fn matched_branch_history_keeps_gradients_and_cost() {
    for switch in [false, true] {
        let (m, name) = piecewise(switch);
        for input in if switch {
            [0.5, 1.5, -0.0, 2.5]
        } else {
            [-1.5, 1.5, -0.0, f64::NAN]
        } {
            let run = |target: &str| {
                let mut vm = Vm::new(&m);
                let v = vm
                    .call_by_name(target, vec![Value::F64(input)])
                    .expect("execute");
                (v, vm.steps)
            };
            let (primal, p) = run("piecewise");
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
            assert_eq!(pair.0, primal.to_bits());
            assert_eq!(pair, bits(reference));
            assert!(r <= 3 * p, "switch={switch} n={input} {p}->{r}");
        }
    }
}

#[test]
fn invalid_checked_selector_still_traps() {
    let (m, grad) = piecewise(true);
    for arg in [-2.0, f64::NAN, f64::INFINITY] {
        for name in ["piecewise", grad.as_str()] {
            let error = Vm::new(&m)
                .call_by_name(name, vec![Value::F64(arg)])
                .expect_err("cast trap");
            assert!(
                matches!(
                    error,
                    VmError::Trap {
                        code: TrapCode::IntegerOverflow,
                        ..
                    }
                ),
                "{error:?}"
            );
        }
    }
}
