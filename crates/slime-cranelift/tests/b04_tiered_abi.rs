//! Exercise the isolated hot path on both sides of the ABI storage boundary.
use slime_cranelift::{JitOptions, TieredOptions, TieredSession};
use slime_mir::{ConstValue, Function, Module, Operand, Span, Terminator, Type};
use slime_vm::{Value, VmError};

fn pick_last(arity: usize, ty: Type) -> Function {
    let span = Span::new(5, 7, 31);
    let mut function = Function::new("pick", ty.clone(), span);
    let mut value = Operand::Const(ConstValue::Unit);
    for index in 0..arity {
        let param = function.add_param(format!("p{index}"), ty.clone(), false, span);
        value = Operand::copy_local(param);
    }
    let entry = function.add_block();
    function
        .block_mut(entry)
        .set_term(Terminator::Return { value, span });
    function
}

#[test]
fn isolated_calls_preserve_arg_order_and_result_bits_on_both_sides_of_one_word() {
    for (arity, ty, first, last) in [
        (0, Type::Unit, Value::Unit, Value::Unit),
        (
            8,
            Type::F64,
            Value::F64(-0.0),
            Value::F64(f64::from_bits(0xfff8_0000_0000_3141)),
        ),
        (9, Type::I64, Value::I64(-3), Value::I64(i64::MIN)),
        (
            2,
            Type::Tuple(vec![Type::U32, Type::I32]),
            Value::Tuple(vec![Value::U32(0), Value::I32(-42)]),
            Value::Tuple(vec![Value::U32(u32::MAX), Value::I32(1)]),
        ),
        (
            1,
            Type::Tuple(vec![Type::U64, Type::I64]),
            Value::Tuple(vec![Value::U64(11), Value::I64(-7)]),
            Value::Tuple(vec![Value::U64(u64::MAX), Value::I64(99)]),
        ),
    ] {
        let mut module = Module::new("abi");
        module.add_function(pick_last(arity, ty));
        slime_mir::verify_all(&mut module).expect("valid");
        for verify_memory in [false, true] {
            let mut jit = TieredSession::new_verified(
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
            for expected in [&first, &last, &first] {
                let mut args = vec![first.clone(); arity];
                if let Some(value) = args.last_mut() {
                    *value = expected.clone();
                }
                let actual = jit.call_by_name("pick", args).expect("hot call");
                assert!(actual.bit_eq(expected), "{actual:?} vs {expected:?}");
                assert!(matches!(
                    jit.call_by_name("pick",vec![first.clone();arity+1]),
                    Err(VmError::Runtime(msg)) if msg.contains("expects")
                ));
            }
            assert_eq!(jit.stats().jit_calls, 6);
            assert_eq!(jit.stats().vm_calls, 0);
        }
    }
}
