//! Direct array indexes share the checked reader with aliased slice storage.
use slime_mir::{
    verify_all, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode,
    Type,
};
use slime_vm::{NullCapabilities, RefTarget, Value, VecWriteTracer, Vm, VmError};

const READ: Span = Span::new(6, 19, 23);

fn index_read(field: bool, slice: bool, index_ty: Type, repeats: usize) -> Module {
    let mut module = Module::new("rows");
    let mut f = Function::new("read", Type::F32, READ);
    let elem = Box::new(if field {
        Type::Tuple(vec![Type::I32, Type::F32])
    } else {
        Type::F32
    });
    let rows = f.add_param("rows", Type::Array(elem.clone(), 2), false, READ);
    let src = if slice {
        f.add_param(
            "sub",
            Type::Slice {
                mutable: false,
                elem,
            },
            false,
            READ,
        )
    } else {
        rows
    };
    let index = f.add_param("index", index_ty, false, READ);
    let dst = f.add_param("dst", Type::F32, true, READ);
    let input = Place::local(src).index(index);
    let input = if field { input.field(1) } else { input };
    let b = f.add_block();
    for _ in 0..repeats {
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::Use(Operand::Copy(input.clone())),
            span: READ,
        });
    }
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(dst),
        span: READ,
    });
    module.add_function(f);
    verify_all(&mut module).expect("valid array or slice read");
    module
}

fn array(field: bool) -> Value {
    Value::Array(
        [1.0, -0.0]
            .into_iter()
            .map(|x| {
                if field {
                    Value::Tuple(vec![Value::I32(42), Value::F32(x)])
                } else {
                    Value::F32(x)
                }
            })
            .collect(),
    )
}

#[test]
fn checked_index_orders_traps_and_traces_for_all_integer_widths() {
    for (ty, one, bad) in [
        (Type::I32, Value::I32(1), Value::I32(-1)),
        (Type::I64, Value::I64(1), Value::I64(-1)),
        (Type::U32, Value::U32(1), Value::U32(2)),
        (Type::U64, Value::U64(1), Value::U64(2)),
    ] {
        for field in [false, true] {
            let m = index_read(field, false, ty.clone(), 1);
            for idx in [one.clone(), bad.clone()] {
                let valid = idx == one;
                let mut vm = Vm::new(&m);
                let mut tracer = VecWriteTracer::default();
                let result = vm.call_by_name_with_caps(
                    "read",
                    vec![array(field), idx, Value::F32(9.)],
                    &mut NullCapabilities,
                    Some(&mut tracer),
                );
                if valid {
                    assert!(result.expect("last element").bit_eq(&Value::F32(-0.)));
                    assert_eq!(vm.steps, 2);
                    assert_eq!(tracer.events.len(), 1);
                    let event = &tracer.events[0];
                    assert_eq!(event.span, READ);
                    assert_eq!(event.old_value, Some(Value::F32(9.)));
                    assert!(event.new_value.bit_eq(&Value::F32(-0.)));
                } else {
                    assert!(matches!(
                        result,
                        Err(VmError::Trap {
                            code: TrapCode::OutOfBounds,
                            span: READ,
                            ..
                        })
                    ));
                    assert_eq!(vm.steps, 1);
                    assert!(tracer.events.is_empty());
                }
            }
        }
    }
}

#[test]
fn slice_requires_its_own_origin_bounds_and_live_backing() {
    for field in [false, true] {
        let m = index_read(field, true, Type::U32, 1);
        let local = RefTarget::Local {
            frame: 0,
            local: 0,
            steps: vec![],
        };
        let stale = RefTarget::Temp {
            id: 91,
            steps: vec![],
        };
        let read = |target, index| {
            Vm::new(&m).call_by_name(
                "read",
                vec![
                    array(field),
                    Value::Slice {
                        target,
                        start: 1,
                        len: 1,
                    },
                    Value::U32(index),
                    Value::F32(9.),
                ],
            )
        };
        assert!(read(local.clone(), 0)
            .expect("offset")
            .bit_eq(&Value::F32(-0.)));
        assert!(matches!(
            read(local, 1),
            Err(VmError::Trap {
                code: TrapCode::OutOfBounds,
                span: READ,
                ..
            })
        ));
        assert!(matches!(
            read(stale, 0),
            Err(VmError::Trap {
                code: TrapCode::StaleHandle,
                span: READ,
                ..
            })
        ));
    }
}
