//! Check value reads, tracing and error locations independently of MIR generation.
use slime_mir::{
    verify_all, BinOp, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator,
    TrapCode, Type,
};
use slime_vm::{NullCapabilities, Value, VecWriteTracer, Vm, VmError};

const SITE: Span = Span::new(17, 23, 40);

fn sum(field: bool, count: usize) -> Module {
    let mut m = Module::new("reads");
    let mut f = Function::new("sum", Type::I32, SITE);
    let accum = f.add_param("sum", Type::I32, true, SITE);
    let ty = if field {
        Type::Tuple(vec![Type::I32, Type::I32])
    } else {
        Type::I32
    };
    let rhs = f.add_param("operand", ty, false, SITE);
    let rhs = if field {
        Place::local(rhs).field(1)
    } else {
        Place::local(rhs)
    };
    let b = f.add_block();
    for _ in 0..count {
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(accum),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(accum),
                rhs: Operand::Copy(rhs.clone()),
            },
            span: SITE,
        });
    }
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(accum),
        span: SITE,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid sum");
    m
}

fn args(field: bool, x: i32) -> Vec<Value> {
    let rhs = if field {
        Value::Tuple(vec![Value::I32(99), Value::I32(3)])
    } else {
        Value::I32(3)
    };
    vec![Value::I32(x), rhs]
}

#[test]
fn plain_and_tuple_reads_preserve_cost_overwrites_and_overflow() {
    for field in [false, true] {
        let m = sum(field, 2);
        for initial in [5, i32::MAX - 4] {
            let mut vm = Vm::new(&m);
            let mut tracer = VecWriteTracer::default();
            let result = vm.call_by_name_with_caps(
                "sum",
                args(field, initial),
                &mut NullCapabilities,
                Some(&mut tracer),
            );
            if initial == 5 {
                assert_eq!(result.expect("sum"), Value::I32(11));
                assert_eq!(vm.steps, 3);
                assert_eq!(tracer.events.len(), 2);
            } else {
                assert!(matches!(
                    result,
                    Err(VmError::Trap {
                        code: TrapCode::IntegerOverflow,
                        span: SITE,
                        ..
                    })
                ));
                assert_eq!(vm.steps, 2);
                assert_eq!(tracer.events.len(), 1);
            }
            for (i, event) in tracer.events.iter().enumerate() {
                let old = initial + 3 * i as i32;
                assert_eq!(event.old_value, Some(Value::I32(old)));
                assert_eq!(event.new_value, Value::I32(old + 3));
                assert_eq!(event.span, SITE);
            }
        }
    }
}

#[test]
fn vector_field_preserves_signed_zero_and_bounds_trap() {
    for index in [1, 2] {
        let mut m = Module::new("lane");
        let mut f = Function::new("lane", Type::F32, SITE);
        let v = f.add_param("v", Type::Vec2, false, SITE);
        let b = f.add_block();
        f.block_mut(b).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(v).field(index)),
            span: SITE,
        });
        m.add_function(f);
        // The out-of-range control intentionally exercises the VM's
        // check even for MIR supplied without prior validation.
        let mut vm = Vm::new(&m);
        let value = vm.call_by_name("lane", vec![Value::Vec2([1., -0.])]);
        if index == 1 {
            let Value::F32(x) = value.expect("lane one") else {
                panic!("expected f32")
            };
            assert_eq!(x.to_bits(), (-0.0_f32).to_bits());
        } else {
            assert!(matches!(
                value,
                Err(VmError::Trap {
                    code: TrapCode::OutOfBounds,
                    span: SITE,
                    ..
                })
            ));
        }
        assert_eq!(vm.steps, 1);
    }
}
