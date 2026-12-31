//! A previous field read proves bounds only until the first index rebind.
use slime_mir::{
    autodiff::derivatives::{emit_forward_unop, EmitCtx},
    verify_all, BinOp, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span,
    Statement, StructDef, StructId, Terminator, TrapCode, Type, UnOp,
};
use slime_vm::{Value, Vm, VmError};

const READ: Span = Span::new(4, 8, 11);
const ROOT: Span = Span::new(4, 18, 20);

fn root(rebind: bool) -> Module {
    let mut m = Module::new("checked");
    let id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Saved".into(),
        fields: vec![FieldDef {
            name: "root".into(),
            ty: Type::F32,
            span: READ,
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: READ,
    });
    let mut f = Function::new("root", Type::F32, READ);
    let rows = f.add_param(
        "rows",
        Type::Array(Box::new(Type::Struct(id)), 1),
        false,
        READ,
    );
    let i = f.add_param("i", Type::U32, true, READ);
    let seed = f.add_param("seed", Type::F32, false, READ);
    let entry = f.add_block();
    let mut ctx = EmitCtx::new(&mut f, entry, READ);
    let root = Operand::Copy(Place::local(rows).index(i).field(0));
    ctx.binop(
        BinOp::FMul,
        Type::F32,
        root.clone(),
        Operand::Const(ConstValue::F32(0.5)),
    );
    if rebind {
        ctx.assign(
            Place::local(i),
            Rvalue::Use(Operand::Const(ConstValue::U32(1))),
        );
    }
    ctx.span = ROOT;
    let tangent = emit_forward_unop(
        &mut ctx,
        UnOp::FSqrt,
        &Type::F32,
        &Type::F32,
        Operand::copy_local(seed),
        Some(Operand::copy_local(seed)),
        root,
    )
    .expect("derivative");
    let done = ctx.cur_bb;
    f.block_mut(done).set_term(Terminator::Return {
        value: tangent,
        span: ROOT,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid root");
    m
}

#[test]
fn projected_root_preserves_both_traps_and_skips_only_a_proven_second_load() {
    for rebind in [true, false] {
        let m = root(rebind);
        for seed in [-0., 0., 1., -1.] {
            let call = |index| {
                Vm::new(&m).call_by_name(
                    "root",
                    vec![
                        Value::Array(vec![Value::Struct {
                            id: StructId(0),
                            fields: vec![Value::F32(2.)],
                        }]),
                        Value::U32(index),
                        Value::F32(seed),
                    ],
                )
            };
            assert!(matches!(
                call(1),
                Err(VmError::Trap {
                    code: TrapCode::OutOfBounds,
                    span: READ,
                    ..
                })
            ));
            if rebind {
                assert!(matches!(
                    call(0),
                    Err(VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        span: ROOT,
                        ..
                    })
                ));
            } else {
                let expected = if seed == 0. { 0. } else { seed / 4. };
                assert!(call(0).expect("valid row").bit_eq(&Value::F32(expected)));
            }
        }
        let eager = m.functions[0].blocks[0].stmts.iter().any(|s| {
            matches!(s,
                Statement::Assign{rvalue:Rvalue::Use(Operand::Copy(p)),..} if !p.is_plain_local()
            )
        });
        assert_eq!(eager, rebind);
    }
}
