//! Verify untraced whole-local store fast path matches traced execution for
//! plain locals, temporaries, aggregate overwrites, and projected field stores.

use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{NullCapabilities, Value, VecWriteTracer, Vm};

const SP: Span = Span::new(3, 10, 24);

fn build_module() -> Module {
    let mut m = Module::new("place_write_parity");
    let mut f = Function::new("run", Type::Tuple(vec![Type::I32, Type::I32]), SP);
    let x = f.add_param("x", Type::I32, false, SP);
    let acc = f.add_local("acc", Type::I32, true, SP);
    let tmp = f.add_local("tmp", Type::I32, false, SP);
    f.locals[tmp.index()].is_temporary = true;
    let pair = f.add_local("pair", Type::Tuple(vec![Type::I32, Type::I32]), true, SP);
    let bb = f.add_block();

    // Plain local + temporary overwrite sequence.
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(x)),
        span: SP,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(acc),
            rhs: Operand::Const(ConstValue::I32(7)),
        },
        span: SP,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(tmp)),
        span: SP,
    });
    // Aggregate initialization, whole-local overwrite (triggers dismantle), and projected field write.
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(pair),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Tuple,
            operands: vec![Operand::Const(ConstValue::I32(1)), Operand::Const(ConstValue::I32(2))],
        },
        span: SP,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(pair),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Tuple,
            operands: vec![Operand::copy_local(acc), Operand::Const(ConstValue::I32(9))],
        },
        span: SP,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(pair).field(1),
        rvalue: Rvalue::Use(Operand::copy_local(x)),
        span: SP,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(pair),
        span: SP,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid module");
    m
}

#[test]
fn untraced_and_traced_plain_local_and_projected_stores_agree() {
    let m = build_module();
    let mut vm_untraced = Vm::new(&m);
    let got_untraced = vm_untraced
        .call_by_name_with_caps("run", vec![Value::I32(5)], &mut NullCapabilities, None)
        .expect("untraced");

    let mut vm_traced = Vm::new(&m);
    let mut tracer = VecWriteTracer::default();
    let got_traced = vm_traced
        .call_by_name_with_caps(
            "run",
            vec![Value::I32(5)],
            &mut NullCapabilities,
            Some(&mut tracer),
        )
        .expect("traced");

    assert_eq!(got_untraced, got_traced);
    assert_eq!(got_untraced, Value::Tuple(vec![Value::I32(12), Value::I32(5)]));
    assert_eq!(vm_untraced.steps, vm_traced.steps);
    // Traced path must still capture every write including whole-local stores and field writes.
    assert!(
        tracer.events.iter().any(|e| e.local_name == "pair" && e.field_path == ".1"),
        "missing projected write event: {:?}",
        tracer.events
    );
    assert!(
        tracer.events.iter().filter(|e| e.local_name == "acc").count() == 2,
        "missing plain local write events: {:?}",
        tracer.events
    );
    assert!(
        tracer.events.iter().any(|e| e.old_value == Some(Value::Tuple(vec![Value::I32(1), Value::I32(2)]))),
        "missing aggregate overwrite old_value: {:?}",
        tracer.events
    );
}
