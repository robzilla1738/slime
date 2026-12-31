//! A projected scalar move cannot consume a containing, non-Copy tuple.
use slime_mir::{
    verify_all, AggregateKind, FieldDef, Function, Module, Operand, Place, Rvalue, Span, Statement,
    StructDef, StructId, Terminator, Type,
};
use slime_vm::{Value, Vm};

#[test]
fn projected_move_and_nested_copy_keep_the_owner_and_nan_bits() {
    let mut m = Module::new("projected");
    let span = Span::new(1, 5, 8);
    let id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Owned".into(),
        fields: vec![FieldDef {
            name: "tag".into(),
            ty: Type::I32,
            span,
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span,
    });
    let input = Type::Tuple(vec![Type::F32, Type::Struct(id)]);
    assert!(!m.is_type_copy(&input));
    let output = Type::Tuple(vec![Type::F32, Type::I32, Type::F32, input.clone()]);
    let mut function = Function::new("read", output.clone(), span);
    let src = Place::local(function.add_param("src", input, false, span));
    let dst = Place::local(function.add_local("dst", output, false, span));
    let block = function.add_block();
    function.block_mut(block).push(Statement::Assign {
        place: dst.clone(),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![
                Operand::Move(src.clone().field(0)),
                Operand::Copy(src.clone().field(1).field(0)),
                Operand::Copy(src.clone().field(0)),
                Operand::Move(src),
            ],
        },
        span,
    });
    function.block_mut(block).set_term(Terminator::Return {
        value: Operand::Move(dst),
        span,
    });
    m.add_function(function);
    verify_all(&mut m).expect("valid aggregate reads");
    let mut vm = Vm::new(&m);
    for bits in [0x7f80_0246, 0xffc0_0456, 0x8000_0000, 1] {
        let scalar = Value::F32(f32::from_bits(bits));
        let tag = Value::I32(-9);
        let owner = Value::Tuple(vec![
            scalar.clone(),
            Value::Struct {
                id,
                fields: vec![tag.clone()],
            },
        ]);
        let actual = vm
            .call_by_name("read", vec![owner.clone()])
            .expect("owner still initialized");
        let expected = Value::Tuple(vec![scalar.clone(), tag, scalar, owner]);
        assert!(
            expected.bit_eq(&actual),
            "input {bits:#x} produced {actual:?}"
        );
    }
}
