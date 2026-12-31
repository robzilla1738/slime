//! A checked projection must not be reused after its index changes through a reference.
use slime_mir::autodiff::derivatives::{emit_reverse_unop, EmitCtx};
use slime_mir::{
    verify_all, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span, StructDef,
    StructId, Terminator, TrapCode, Type, UnOp,
};
use slime_vm::{Value, Vm, VmError};

const FIRST: Span = Span::new(27, 5, 15);
const SECOND: Span = Span::new(27, 65, 95);

#[test]
fn aliased_index_write_invalidates_a_checked_projection_even_for_zero_seed() {
    for next_block in [false, true] {
        let mut m = Module::new("alias");
        let row = m.add_struct(StructDef {
            id: StructId(0),
            name: "Root".into(),
            fields: vec![FieldDef {
                name: "sqrt".into(),
                ty: Type::F32,
                span: FIRST,
                default_value: None,
            }],
            is_copy: true,
            is_world: false,
            span: FIRST,
        });
        let mut f = Function::new("adj", Type::F32, FIRST);
        let data = f.add_param(
            "data",
            Type::Array(Box::new(Type::Struct(row)), 2),
            false,
            FIRST,
        );
        let target = f.add_param("target", Type::U32, false, FIRST);
        let seed = f.add_param("seed", Type::F32, false, FIRST);
        let first = f.add_block();
        let mut ctx = EmitCtx::new(&mut f, first, FIRST);
        let index = ctx.assign_new(
            "index",
            Type::U32,
            Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        );
        let alias = ctx.assign_new(
            "alias",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U32),
            },
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(index),
            },
        );
        let field = Operand::Copy(Place::local(data).index(index).field(0));
        ctx.assign_new("first", Type::F32, Rvalue::Use(field.clone()));
        ctx.assign(
            Place::local(alias).deref(),
            Rvalue::Use(Operand::copy_local(target)),
        );
        if next_block {
            let next = ctx.func.add_block();
            ctx.func.block_mut(first).set_term(Terminator::Goto(next));
            ctx.cur_bb = next;
        }
        ctx.span = SECOND;
        let result = emit_reverse_unop(
            &mut ctx,
            UnOp::FSqrt,
            &Type::F32,
            &Type::F32,
            Operand::Const(ConstValue::F32(16.)),
            field,
            Operand::copy_local(seed),
        )
        .expect("sqrt derivative");
        ctx.func.block_mut(ctx.cur_bb).set_term(Terminator::Return {
            value: result,
            span: SECOND,
        });
        m.add_function(f);
        verify_all(&mut m).expect("well-formed derivative");
        let mut vm = Vm::new(&m);
        let make = |val| Value::Struct {
            id: row,
            fields: vec![Value::F32(val)],
        };
        for d in [0., -0., 8.] {
            for i in [1, 2, 0] {
                let result = vm.call_by_name(
                    "adj",
                    vec![
                        Value::Array(vec![make(2.), make(4.)]),
                        Value::U32(i),
                        Value::F32(d),
                    ],
                );
                if i == 2 {
                    assert!(
                        matches!(
                            result,
                            Err(VmError::Trap {
                                code: TrapCode::OutOfBounds,
                                span: SECOND,
                                ..
                            })
                        ),
                        "{result:?}"
                    );
                } else {
                    let Value::F32(out) = result.expect("valid row") else {
                        panic!("f32 adjoint")
                    };
                    let expected = if d == 0. {
                        0f32
                    } else if i == 0 {
                        2.
                    } else {
                        1.
                    };
                    assert_eq!(out.to_bits(), expected.to_bits());
                }
            }
        }
    }
}
