//! Preserve fields saved by an earlier block when grouping later frame writes.
use slime_mir::{
    autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget},
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

#[test]
fn two_blocks_keep_early_frame_fields_and_respect_overwrites() {
    for overwrite in [false, true] {
        let budget = 512;
        let span = Span::synthetic();
        let mut m = Module::new("two_writes");
        let mut f = Function::new("iter", Type::F64, span);
        let x = f.add_param("x", Type::F64, false, span);
        let n = f.add_param("n", Type::I32, false, span);
        let acc = f.add_local("acc", Type::F64, true, span);
        let [u, v, w, p, q] =
            ["u", "v", "w", "p", "q"].map(|name| f.add_local(name, Type::F64, true, span));
        let i = f.add_local("i", Type::I32, true, span);
        let cond = f.add_local("cond", Type::Bool, true, span);
        let [start, head, early, late, end] = std::array::from_fn(|_| f.add_block());
        let copy = Operand::copy_local;
        let int = |k| Operand::Const(ConstValue::I32(k));
        let assign = |place, rvalue| Statement::Assign {
            place,
            rvalue,
            span,
        };
        let put = |local, value| assign(Place::local(local), value);
        let bin = |op, lhs, rhs| Rvalue::BinaryOp { op, lhs, rhs };
        f.block_mut(start).push(put(acc, Rvalue::Use(copy(x))));
        f.block_mut(start).push(put(i, Rvalue::Use(int(0))));
        f.block_mut(start).set_term(Terminator::Goto(head));
        f.block_mut(head)
            .push(put(cond, bin(BinOp::Lt, copy(i), copy(n))));
        f.block_mut(head).set_term(Terminator::Branch {
            cond: copy(cond),
            then_block: early,
            else_block: end,
            span,
        });
        for (dst, op, a, b) in [
            (u, BinOp::FMul, acc, x),
            (v, BinOp::FAdd, u, x),
            (w, BinOp::FAdd, v, x),
        ] {
            f.block_mut(early).push(put(dst, bin(op, copy(a), copy(b))));
        }
        f.block_mut(early).set_term(Terminator::Goto(late));
        f.block_mut(late)
            .push(put(p, bin(BinOp::FMul, copy(u), copy(v))));
        if overwrite {
            f.block_mut(late)
                .push(put(u, bin(BinOp::FAdd, copy(u), copy(x))));
        }
        f.block_mut(late)
            .push(put(q, bin(BinOp::FMul, copy(u), copy(w))));
        f.block_mut(late)
            .push(put(acc, bin(BinOp::FAdd, copy(p), copy(q))));
        f.block_mut(late)
            .push(put(i, bin(BinOp::CheckedAdd, copy(i), int(1))));
        f.block_mut(late).set_term(Terminator::Goto(head));
        f.block_mut(end).set_term(Terminator::Return {
            value: copy(acc),
            span,
        });
        let id = m.add_function(f);
        let opt = AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(budget),
            ..Default::default()
        };
        let vjp = build_reverse_vjp(&mut m, id, &opt).expect("checkpoint VJP");
        assert_eq!(vjp.stats.checkpointed_loops, 1);
        assert!((1..=budget).contains(&vjp.stats.estimated_tape_bytes));
        verify_all(&mut m).expect("verify two-block checkpoint");
        let restored=m.functions[vjp.func_id.index()].blocks.iter().flat_map(|b| &b.stmts).filter(|stmt| {
 let Statement::Assign{place,rvalue:Rvalue::Aggregate{operands,..},..}=stmt else{return false};
 operands.iter().any(|op|matches!(op,Operand::Copy(src) if src.local==place.local && !src.is_plain_local()))
}).count();
        eprintln!("overwrite={overwrite} merged={restored}");
        for n in [0, 1, 2, 3, 4, 7, 17, 23, 71] {
            for x in [-0.17_f64, 0.11] {
                let mut y = x;
                let mut dy = 1_f64;
                for _ in 0..n {
                    let u = y * x;
                    let du = dy * x + y;
                    let v = u + x;
                    let dv = du + 1.;
                    let w = v + x;
                    let dw = dv + 1.;
                    let (later, d_later) = if overwrite { (v, dv) } else { (u, du) };
                    y = u * v + later * w;
                    dy = du * v + u * dv + d_later * w + later * dw;
                }
                let seed = -2.5_f64;
                let mut vm = Vm::new(&m);
                let result = vm
                    .call_by_name(
                        &vjp.func_name,
                        vec![Value::F64(x), Value::I32(n), Value::F64(seed)],
                    )
                    .expect("VJP");
                let Value::Tuple(parts) = result else {
                    panic!("VJP tuple")
                };
                assert_eq!(parts[0], Value::F64(y));
                let Value::F64(gradient) = parts[1] else {
                    panic!("gradient")
                };
                assert!(
                    (gradient - dy * seed).abs() <= 2e-13,
                    "x={x} n={n} actual={gradient} expected={}",
                    dy * seed
                );
            }
        }
        assert_eq!(restored > 0, !overwrite);
    }
}
