//! A failed hot call must not poison a later scalar return or aggregate argument.
use slime_cranelift::{JitOptions, TieredOptions, TieredSession};
use slime_mir::{
    BinOp, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmError};

fn fixture(arity: usize) -> Module {
    let mut module = Module::new("boundary");
    let site = Span::new(4, 12, 36);
    let mut f = Function::new("mixed", Type::I64, site);
    let pair = f.add_param("pair", Type::Tuple(vec![Type::I64, Type::I64]), false, site);
    for i in 1..arity - 1 {
        f.add_param(format!("arg{i}"), Type::F64, false, site);
    }
    let tail = f.add_param("tail", Type::I64, false, site);
    let total = f.add_local("total", Type::I64, false, site);
    let block = f.add_block();
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(total),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(pair).field(1)),
            rhs: Operand::copy_local(tail),
        },
        span: site,
    });
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::copy_local(total),
        span: site,
    });
    module.add_function(f);
    slime_mir::verify_all(&mut module).expect("valid MIR");
    module
}

#[test]
fn mixed_slots_recover_after_overflow_with_and_without_shadow_checks() {
    for arity in [8, 9] {
        let module = fixture(arity);
        for verify_memory in [false, true] {
            let mut session = TieredSession::new_verified(
                module.clone(),
                TieredOptions {
                    call_threshold: 1,
                    osr_threshold: 0,
                    jit_options: JitOptions {
                        verify_memory,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .expect("session");
            for (left, right) in [
                (13, 42),
                (i64::MAX, 1),
                (i64::MIN, 0),
                (-1, i64::MIN),
                (7, -11),
            ] {
                let mut args = vec![Value::F64(-0.); arity];
                args[0] = Value::Tuple(vec![Value::I64(99), Value::I64(left)]);
                args[arity - 1] = Value::I64(right);
                let oracle = Vm::new(&module).call_by_name("mixed", args.clone());
                let hot = session.call_by_name("mixed", args);
                match left.checked_add(right) {
                    Some(expected) => {
                        assert_eq!(hot.expect("hot sum"), Value::I64(expected));
                        assert_eq!(oracle.expect("VM sum"), Value::I64(expected));
                    }
                    None => {
                        for result in [hot, oracle] {
                            assert!(
                                matches!(
                                    result,
                                    Err(VmError::Trap {
                                        code: TrapCode::IntegerOverflow,
                                        ..
                                    })
                                ),
                                "{result:?}"
                            );
                        }
                    }
                }
            }
            assert_eq!(session.stats().vm_calls, 0);
            assert_eq!(session.stats().jit_calls, 5);
        }
    }
}
