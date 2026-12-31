//! A fixed tape requires proof from the program, independent of the sample argument.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, LocalId, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, Type,
};
use slime_vm::{Value, Vm};

fn gradient(end: Option<i32>, increments: usize) -> (Module, String, bool) {
    let span = Span::synthetic();
    let mut module = Module::new("counted");
    let mut func = Function::new("square", Type::F64, span);
    func.add_param("x", Type::F64, true, span);
    func.add_param("n", Type::I32, true, span);
    let i = func.add_local("i", Type::I32, true, span);
    let y = func.add_local("y", Type::F64, true, span);
    let cond = func.add_local("cond", Type::Bool, true, span);
    let entry = func.add_block();
    let header = func.add_block();
    let body = func.add_block();
    let exit = func.add_block();
    func.entry_block = entry;
    let assign = |local, rvalue| Statement::Assign {
        place: Place::local(local),
        rvalue,
        span,
    };
    let copy = Operand::copy_local;
    let int = |n| Operand::Const(ConstValue::I32(n));
    let bin = |op, lhs, rhs| Rvalue::BinaryOp { op, lhs, rhs };
    func.blocks[entry.index()].push(assign(y, Rvalue::Use(copy(LocalId(0)))));
    func.blocks[entry.index()].push(assign(i, Rvalue::Use(int(0))));
    func.blocks[entry.index()].set_term(Terminator::Goto(header));
    let limit = end.map(int).unwrap_or_else(|| copy(LocalId(1)));
    func.blocks[header.index()].push(assign(cond, bin(BinOp::Lt, copy(i), limit)));
    func.blocks[header.index()].set_term(Terminator::Branch {
        cond: copy(cond),
        then_block: body,
        else_block: exit,
        span,
    });
    func.blocks[body.index()].push(assign(y, bin(BinOp::FMul, copy(y), copy(y))));
    for _ in 0..increments {
        func.blocks[body.index()].push(assign(i, bin(BinOp::CheckedAdd, copy(i), int(1))));
    }
    func.blocks[body.index()].set_term(Terminator::Goto(header));
    func.blocks[exit.index()].set_term(Terminator::Return {
        value: copy(y),
        span,
    });
    let primal = module.add_function(func);
    let report =
        build_reverse_grad(&mut module, primal, &AutodiffOptions::default()).expect("grad");
    verify_all(&mut module).expect("verified gradient");
    let grad = &module.functions[report.func_id.index()];
    let has_columns = grad
        .locals
        .iter()
        .any(|local| matches!(local.ty, Type::Columns(_)));
    assert_eq!(!has_columns, report.stats.tape_is_stack_only);
    (module, report.func_name, !has_columns)
}

fn check(end: Option<i32>, increments: usize, stack: bool, cases: &[i32]) {
    let (m, name, fixed) = gradient(end, increments);
    assert_eq!(fixed, stack, "end={end:?}, increments={increments}");
    let mut vm = Vm::new(&m);
    for &n in cases {
        let trips = (end.unwrap_or(n).max(0) as usize).div_ceil(increments);
        for x in [1.0_f64, 0.98] {
            let (mut y, mut dy) = (x, 1.0);
            for _ in 0..trips {
                dy = (dy * y) + (dy * y);
                y *= y;
            }
            let value = vm
                .call_by_name(&name, vec![Value::F64(x), Value::I32(n)])
                .expect("run");
            let Value::Tuple(pair) = value else {
                panic!("expected tuple")
            };
            let [Value::F64(actual), Value::F64(d)] = pair.as_slice() else {
                panic!("expected f64s")
            };
            assert_eq!(*actual, y);
            assert!((d - dy).abs() <= 1e-12 * (1.0 + dy.abs()), "{d} vs {dy}");
        }
    }
}

#[test]
fn exact_counts_use_stack_and_preserve_every_saved_primal() {
    for n in [1, 7, 16, 100] {
        check(Some(n), 1, true, &[0]);
    }
}

#[test]
fn runtime_limits_extra_writes_and_long_loops_remain_growable() {
    check(None, 1, false, &[-1, 0, 1, 7, 17, 300]);
    check(Some(11), 2, false, &[0]);
    check(Some(512), 1, false, &[0]);
    assert!(!gradient(Some(i32::MAX), 1).2);
}
