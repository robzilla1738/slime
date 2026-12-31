//! Bounded replay through a temporary mutable reference to the running product.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

fn product(runtime: bool) -> (Module, String) {
    let s = Span::synthetic();
    let mut f = Function::new("power", Type::F32, s);
    let x = f.add_param("x", Type::F32, false, s);
    let int = |n| Operand::Const(ConstValue::I32(n));
    let copy = Operand::copy_local;
    let stop = if runtime {
        copy(f.add_param("n", Type::I32, false, s))
    } else {
        int(6)
    };
    let y = f.add_local("product", Type::F32, true, s);
    let ptr = f.add_local(
        "dest",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::F32),
        },
        true,
        s,
    );
    let t = f.add_local("t", Type::F32, true, s);
    let i = f.add_local("i", Type::I32, true, s);
    let cond = f.add_local("cond", Type::Bool, true, s);
    let entry = f.add_block();
    f.entry_block = entry;
    let header = f.add_block();
    let body = f.add_block();
    let exit = f.add_block();
    let set = |id, rvalue| Statement::Assign {
        place: Place::local(id),
        rvalue,
        span: s,
    };
    let bin = |op, lhs, rhs| Rvalue::BinaryOp { op, lhs, rhs };
    f.blocks[entry.index()].push(set(y, Rvalue::Use(copy(x))));
    f.blocks[entry.index()].push(set(i, Rvalue::Use(int(0))));
    f.blocks[entry.index()].set_term(Terminator::Goto(header));
    f.blocks[header.index()].push(set(cond, bin(BinOp::Lt, copy(i), stop)));
    f.blocks[header.index()].set_term(Terminator::Branch {
        cond: copy(cond),
        then_block: body,
        else_block: exit,
        span: s,
    });
    let indirect = Place::local(ptr).deref();
    f.blocks[body.index()].push(set(
        ptr,
        Rvalue::Borrow {
            mutable: true,
            place: Place::local(y),
        },
    ));
    f.blocks[body.index()].push(set(
        t,
        bin(BinOp::FMul, Operand::Copy(indirect.clone()), copy(x)),
    ));
    f.blocks[body.index()].push(Statement::Assign {
        place: indirect,
        rvalue: Rvalue::Use(copy(t)),
        span: s,
    });
    f.blocks[body.index()].push(set(i, bin(BinOp::CheckedAdd, copy(i), int(1))));
    f.blocks[body.index()].set_term(Terminator::Goto(header));
    f.blocks[exit.index()].set_term(Terminator::Return {
        value: copy(y),
        span: s,
    });
    let mut m = Module::new("product");
    let id = m.add_function(f);
    let report = build_reverse_grad(
        &mut m,
        id,
        &AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(768),
            ..Default::default()
        },
    )
    .expect("bounded derivative");
    assert_eq!(report.stats.checkpointed_loops, 1);
    assert!(report.stats.tape_is_stack_only);
    assert!((1..=768).contains(&report.stats.estimated_tape_bytes));
    verify_all(&mut m).expect("well-formed");
    (m, report.func_name)
}

#[test]
fn dynamic_product_replays_the_requested_trip_count() {
    check(true, &[0, 1, 6, 31]);
}

#[test]
fn fixed_product_uses_the_proven_schedule() {
    check(false, &[6]);
}

fn check(runtime: bool, counts: &[i32]) {
    let (m, name) = product(runtime);
    for &n in counts {
        for x in [-1.0_f32, -0.5, -0.0, 0.0, 0.5, 1.0] {
            let run = |entry: &str| {
                let mut args = vec![Value::F32(x)];
                if runtime {
                    args.push(Value::I32(n));
                }
                let mut vm = Vm::new(&m);
                let value = vm.call_by_name(entry, args).expect("run");
                (value, vm.steps)
            };
            let (Value::F32(primal), p) = run("power") else {
                panic!("f32")
            };
            let (Value::Tuple(pair), r) = run(&name) else {
                panic!("pair")
            };
            let [Value::F32(y), Value::F32(dx)] = pair.as_slice() else {
                panic!("f32 pair")
            };
            assert_eq!(y.to_bits(), primal.to_bits());
            assert_eq!(*y, x.powi(n + 1));
            assert_eq!(*dx, (n + 1) as f32 * x.powi(n));
            if !runtime {
                if x == -1.0 {
                    eprintln!("{p}→{r}");
                }
                assert!(r <= 3 * p, "{p}→{r}");
            }
        }
    }
}
