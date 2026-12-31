//! A saved scalar outside the loop and a shifting sample inside the loop must
//! both survive subsequent writes. The derivative is analytic at every bound.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, LocalId, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, Type,
};
use slime_vm::{Value, Vm};

fn exercise(n: u32, signed: bool) -> (u64, u64) {
    let mut m = Module::new("rolling");
    let span = Span::synthetic();
    let mut f = Function::new("series", Type::F64, span);
    let x = f.add_param("x", Type::F64, true, span);
    let s = f.add_local("s", Type::F64, true, span);
    let v = f.add_local("v", Type::F64, true, span);
    let i = f.add_local("i", if signed { Type::I32 } else { Type::U32 }, true, span);
    let cond = f.add_local("test", Type::Bool, true, span);
    let entry = f.add_block();
    let head = f.add_block();
    let body = f.add_block();
    let exit = f.add_block();
    let index = |k| {
        Operand::Const(if signed {
            ConstValue::I32(i32::try_from(k).expect("small bound"))
        } else {
            ConstValue::U32(k)
        })
    };
    let copy = Operand::copy_local;
    let assign = |local: LocalId, rvalue| Statement::Assign {
        place: Place::local(local),
        rvalue,
        span,
    };
    let bin = |local, op, lhs, rhs| assign(local, Rvalue::BinaryOp { op, lhs, rhs });
    f.block_mut(entry)
        .push(bin(s, BinOp::FMul, copy(x), copy(x)));
    f.block_mut(entry).push(assign(i, Rvalue::Use(index(0))));
    f.block_mut(entry).set_term(Terminator::Goto(head));
    f.block_mut(head)
        .push(bin(cond, BinOp::Lt, copy(i), index(n)));
    f.block_mut(head).set_term(Terminator::Branch {
        cond: copy(cond),
        then_block: body,
        else_block: exit,
        span,
    });
    f.block_mut(body)
        .push(bin(v, BinOp::FMul, copy(x), copy(x)));
    f.block_mut(body)
        .push(bin(s, BinOp::FAdd, copy(s), copy(v)));
    f.block_mut(body).push(bin(
        x,
        BinOp::FAdd,
        copy(x),
        Operand::Const(ConstValue::F64(0.125)),
    ));
    f.block_mut(body)
        .push(bin(i, BinOp::CheckedAdd, copy(i), index(1)));
    f.block_mut(body).set_term(Terminator::Goto(head));
    f.block_mut(exit)
        .push(bin(s, BinOp::FMul, copy(s), copy(s)));
    f.block_mut(exit).set_term(Terminator::Return {
        value: copy(s),
        span,
    });
    let id = m.add_function(f);
    let grad = build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("reverse");
    verify_all(&mut m).expect("valid rolling series");
    let x = -2.25;
    let run = |name: &str| {
        let mut vm = Vm::new(&m);
        let result = vm
            .call_by_name(name, vec![Value::F64(x)])
            .expect("run series");
        (result, vm.steps)
    };
    let (primal, p) = run("series");
    let (pair, r) = run(&grad.func_name);
    let Value::Tuple(values) = pair else {
        panic!("gradient tuple")
    };
    let [Value::F64(y), Value::F64(d)] = values.as_slice() else {
        panic!("expected two f64s")
    };
    let Value::F64(original) = primal else {
        panic!("scalar series")
    };
    let sum = x * x
        + (0..n)
            .map(|k| (x + f64::from(k) * 0.125).powi(2))
            .sum::<f64>();
    let dx = 2.0 * x
        + (0..n)
            .map(|k| 2.0 * (x + f64::from(k) * 0.125))
            .sum::<f64>();
    assert_eq!(y.to_bits(), original.to_bits());
    assert_eq!(y.to_bits(), (sum * sum).to_bits());
    assert_eq!(d.to_bits(), (2.0 * sum * dx).to_bits());
    if n == 0 {
        // The statically empty body has no history. The general scalar
        // emitter copies s before squaring it, while SSA reuses its value.
        let generated = &m.functions[grad.func_id.index()];
        assert!(grad.stats.tape_is_stack_only);
        assert_eq!(grad.stats.taped_loops, 0);
        assert!(!generated
            .locals
            .iter()
            .any(|local| { matches!(local.ty, Type::Columns(_) | Type::Array(..)) }));
        let snapshots = generated
            .blocks
            .iter()
            .flat_map(|bb| &bb.stmts)
            .filter(|stmt| {
                matches!(stmt, Statement::Assign {
                rvalue: Rvalue::Use(Operand::Copy(src)), ..
            } if src.local == s)
            })
            .count();
        assert_eq!(
            grad.stats.estimated_tape_bytes,
            snapshots * size_of::<f64>()
        );
    } else {
        assert_eq!(grad.stats.tape_is_stack_only, (1..=256).contains(&n));
    }
    if n <= 1 {
        assert!(r <= 3 * p, "short series primal {p} reverse {r}");
    }
    eprintln!(
        "signed={signed} n={n} steps={p}->{r} tape={}B",
        grad.stats.estimated_tape_bytes
    );
    (p, r)
}

#[test]
fn mixed_tape_boundary_derivatives() {
    for signed in [false, true] {
        for n in [0, 1, 7, 255, 256, 257] {
            exercise(n, signed);
        }
    }
}

#[test]
fn mixed_tape_cost() {
    let (p, r) = exercise(100, true);
    assert!(r <= 3 * p, "series primal {p} reverse {r}");
}
