//! Read a scalar from a moved array of non-Copy owners without aliasing its source.
use slime_mir::{
    verify_all, FieldDef, Function, Module, Operand, Place, Rvalue, Span, Statement, StructDef,
    StructId, Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmError};

const MOVE: Span = Span::new(37, 15, 23);
const READ: Span = Span::new(37, 62, 75);

#[test]
fn array_move_keeps_leaf_bits_and_failure_location() {
    for stale in [false, true] {
        let mut m = Module::new("index");
        let row = m.add_struct(StructDef {
            id: StructId(0),
            name: "Owner".into(),
            fields: vec![FieldDef {
                name: "payload".into(),
                ty: Type::F32,
                span: MOVE,
                default_value: None,
            }],
            is_copy: false,
            is_world: false,
            span: MOVE,
        });
        let ty = Type::Array(Box::new(Type::Struct(row)), 2);
        let mut f = Function::new("read", Type::F32, MOVE);
        let src = f.add_param("src", ty.clone(), false, MOVE);
        let idx = f.add_param("index", Type::U32, false, READ);
        let dst = f.add_local("dst", ty, false, MOVE);
        let block = f.add_block();
        f.block_mut(block).push(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::Use(Operand::Move(Place::local(src))),
            span: MOVE,
        });
        let root = if stale { src } else { dst };
        f.block_mut(block).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(root).index(idx).field(0)),
            span: READ,
        });
        m.add_function(f);
        // A read from the old owner is malformed MIR. Check VM behavior even without validation.
        if !stale {
            verify_all(&mut m).expect("valid transfer");
        }
        let make = |bits| Value::Struct {
            id: row,
            fields: vec![Value::F32(f32::from_bits(bits))],
        };
        let mut vm = Vm::new(&m);
        for i in [0, 2, 1, u32::MAX, 0] {
            let result = vm.call_by_name(
                "read",
                vec![
                    Value::Array(vec![make(0x80000000), make(0xff800091)]),
                    Value::U32(i),
                ],
            );
            if stale {
                assert!(
                    matches!(result,Err(VmError::Runtime(ref message)) if message.contains("uninitialized")),
                    "{result:?}"
                );
            } else if i >= 2 {
                assert!(
                    matches!(
                        result,
                        Err(VmError::Trap {
                            code: TrapCode::OutOfBounds,
                            span: READ,
                            ..
                        })
                    ),
                    "{result:?}"
                );
            } else {
                let Value::F32(value) = result.expect("projected read") else {
                    panic!("f32 leaf")
                };
                assert_eq!(
                    value.to_bits(),
                    if i == 0 { 0x80000000 } else { 0xff800091 }
                );
            }
        }
    }
}
