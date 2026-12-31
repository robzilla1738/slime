//! Whole-slot transfer followed by reuse of a moved local must leave both
//! owners available for cleanup. A nested borrow still updates the root.
use slime_mir::{
    verify_all, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator,
    Type,
};
use slime_vm::{NullCapabilities, Value, VecWriteTracer, Vm};

#[test]
fn moved_slot_reinitializes_and_nested_borrow_writes_through() {
    let mut m = Module::new("transfer");
    let elem = m.add_table_type("items", Type::I32);
    let id = m.add_table("numbers", elem);
    let span = Span::new(0, 3, 11);
    let mut f = Function::new("update", Type::I32, span);
    let root = f.add_param(
        "root",
        Type::Tuple(vec![Type::I32, Type::Tuple(vec![Type::I32, Type::I32])]),
        true,
        span,
    );
    let slot = f.add_local("slot", Type::Table(elem), true, span);
    let dst = f.add_local("dst", Type::Table(elem), false, span);
    let pointer = f.add_local(
        "ptr",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::I32),
        },
        false,
        span,
    );
    let block = f.add_block();
    let selected = Place::local(root).field(1).field(0);
    let new_table = || Rvalue::TableNew {
        table_id: id,
        capacity: Operand::Const(ConstValue::U32(3)),
    };
    for (place, rvalue) in [
        (Place::local(slot), new_table()),
        (
            Place::local(dst),
            Rvalue::Use(Operand::Move(Place::local(slot))),
        ),
        (Place::local(slot), new_table()),
        (
            Place::local(pointer),
            Rvalue::Borrow {
                mutable: true,
                place: selected.clone(),
            },
        ),
        (
            Place::local(pointer).deref(),
            Rvalue::Use(Operand::Const(ConstValue::I32(83))),
        ),
    ] {
        f.block_mut(block).push(Statement::Assign {
            place,
            rvalue,
            span,
        });
    }
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::Copy(selected),
        span,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid ownership");
    for traced in [false, true] {
        let arg = Value::Tuple(vec![
            Value::I32(1),
            Value::Tuple(vec![Value::I32(2), Value::I32(3)]),
        ]);
        let mut vm = Vm::new(&m);
        let mut trace = VecWriteTracer::default();
        let result = vm.call_by_name_with_caps(
            "update",
            vec![arg],
            &mut NullCapabilities,
            if traced { Some(&mut trace) } else { None },
        );
        assert_eq!(result, Ok(Value::I32(83)));
        assert_eq!((vm.free_count, vm.drop_count), (2, 2));
        if traced {
            let event = trace
                .events
                .iter()
                .find(|e| e.local_name == "ptr" && e.field_path == ".*")
                .expect("reference write");
            assert_eq!(event.target.as_ref().expect("target").name, "root.1.0");
            assert_eq!(event.old_value, Some(Value::I32(2)));
            assert_eq!(event.new_value, Value::I32(83));
        }
    }
}
