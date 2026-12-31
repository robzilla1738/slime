//! Signed counters cross zero, then restart from a negative value in a second loop.
use slime_mir::autodiff::{build_reverse_grad, build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

#[test]
fn signed_stride_then_counter_reset_preserves_scalar_versions() {
    for stop in [-1, 1, 5, 69] {
        let span = Span::synthetic();
        let mut m = Module::new("series");
        let mut f = Function::new("sample", Type::F32, span);
        let x = f.add_param("x", Type::F32, true, span);
        let i = f.add_local("i", Type::I32, true, span);
        let cond = f.add_local("cond", Type::Bool, true, span);
        let copy = Operand::copy_local;
        let int = |k| Operand::Const(ConstValue::I32(k));
        let assign = |local, rvalue| Statement::Assign {
            place: Place::local(local),
            rvalue,
            span,
        };
        let bin = |dst, op, lhs, rhs| assign(dst, Rvalue::BinaryOp { op, lhs, rhs });
        let mut start = f.add_block();
        for (lo, hi, op, c) in [(-3, 1, BinOp::FMul, 2.), (-1, stop, BinOp::FAdd, 1.25)] {
            let [head, body, end] = std::array::from_fn(|_| f.add_block());
            f.block_mut(start).push(assign(i, Rvalue::Use(int(lo))));
            f.block_mut(start).set_term(Terminator::Goto(head));
            f.block_mut(head)
                .push(bin(cond, BinOp::Lt, copy(i), int(hi)));
            f.block_mut(head).set_term(Terminator::Branch {
                cond: copy(cond),
                then_block: body,
                else_block: end,
                span,
            });
            f.block_mut(body)
                .push(bin(x, op, copy(x), Operand::Const(ConstValue::F32(c))));
            f.block_mut(body)
                .push(bin(i, BinOp::CheckedAdd, copy(i), int(2)));
            f.block_mut(body).set_term(Terminator::Goto(head));
            start = end;
        }
        f.block_mut(start).set_term(Terminator::Return {
            value: copy(x),
            span,
        });
        let id = m.add_function(f);
        let grad = build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("grad");
        let vjp = build_reverse_vjp(&mut m, id, &AutodiffOptions::default()).expect("runtime VJP");
        let reference = AutodiffOptions {
            generated_name: Some("bounded".into()),
            memory_budget: MemoryBudget::Bytes(64 * 1024),
            ..Default::default()
        };
        build_reverse_vjp(&mut m, id, &reference).expect("bounded VJP");
        verify_all(&mut m).expect("valid MIR");
        for x in [-3.5, -0., 0., 2.25] {
            let run = |name: &str, seed: Option<f32>| {
                let mut vm = Vm::new(&m);
                let mut args = vec![Value::F32(x)];
                args.extend(seed.map(Value::F32));
                let value = vm.call_by_name(name, args).expect("VM");
                (value, vm.steps)
            };
            let (y, p) = run("sample", None);
            let expected = (-1..stop).step_by(2).fold(x * 4., |v, _| v + 1.25);
            assert_eq!(y, Value::F32(expected));
            let (g, r) = run(&grad.func_name, None);
            assert_eq!(g, Value::Tuple(vec![y.clone(), Value::F32(4.)]));
            for seed in [-3.75, 0., 0.5] {
                let pair = run(&vjp.func_name, Some(seed)).0;
                assert_eq!(pair, run("bounded", Some(seed)).0);
                assert_eq!(pair, Value::Tuple(vec![y.clone(), Value::F32(seed * 4.)]));
            }
            eprintln!("second stop {stop}, cost {p}->{r}");
            assert!(r <= 3 * p);
        }
    }
}
