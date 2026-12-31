//! Compare direct array reads to the reference path through an enclosing tuple.
use slime_mir::{verify_all, Function, Module, Operand, Place, Span, Terminator, TrapCode, Type};
use slime_vm::{Value, Vm, VmError};

const SITE: Span = Span::new(3, 47, 58);

fn lookup(wrapped: bool, field: bool, len: u32, idx: u32) -> Result<Value, VmError> {
    let mut module = Module::new("index_paths");
    let mut f = Function::new("read", Type::I32, SITE);
    let item = if field {
        Type::Tuple(vec![Type::Bool, Type::I32])
    } else {
        Type::I32
    };
    let mut ty = Type::Array(Box::new(item), len);
    let mut data = Value::Array(
        (0..len)
            .map(|i| {
                let n = Value::I32(41 - 17 * i as i32);
                if field {
                    Value::Tuple(vec![Value::Bool(false), n])
                } else {
                    n
                }
            })
            .collect(),
    );
    if wrapped {
        ty = Type::Tuple(vec![Type::I32, ty]);
        data = Value::Tuple(vec![Value::I32(-3), data]);
    }
    let a = f.add_param("data", ty, false, SITE);
    let i = f.add_param("idx", Type::U32, false, SITE);
    let mut path = Place::local(a);
    if wrapped {
        path = path.field(1);
    }
    path = path.index(i);
    if field {
        path = path.field(1);
    }
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Copy(path),
        span: SITE,
    });
    module.add_function(f);
    verify_all(&mut module).expect("well-typed array read");
    Vm::new(&module).call_by_name("read", vec![data, Value::U32(idx)])
}

#[test]
fn direct_and_nested_paths_match_for_empty_last_and_overflowing_indices() {
    for field in [false, true] {
        for len in [0, 1, 7] {
            for idx in (0..=len).chain([u32::MAX]) {
                let direct = lookup(false, field, len, idx);
                let nested = lookup(true, field, len, idx);
                assert_eq!(format!("{direct:?}"), format!("{nested:?}"));
                if idx < len {
                    assert_eq!(direct.expect("in range"), Value::I32(41 - 17 * idx as i32));
                } else {
                    assert!(matches!(
                        direct,
                        Err(VmError::Trap {
                            code: TrapCode::OutOfBounds,
                            span: SITE,
                            ..
                        })
                    ));
                }
            }
        }
    }
}
