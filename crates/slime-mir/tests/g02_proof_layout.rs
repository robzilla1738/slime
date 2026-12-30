//! G02 proof-first test for `slime-mir/src/layout.rs` overflow bug:
//! `Enum` payload offset computation used `saturating_add` instead of `checked_add`,
//! silently returning a bogus size instead of `None` on `u32` overflow.

use slime_mir::{
    type_size_align, EnumDef, EnumId, LayoutRule, Module, Span, Type, VariantDef,
};

#[test]
fn control_normal_enum_layout_computes_size_and_align() {
    let mut m = Module::new("enum_ok");
    let eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "OptI32".into(),
        variants: vec![
            VariantDef { name: "None".into(), payload: vec![], span: Span::synthetic() },
            VariantDef { name: "Some".into(), payload: vec![Type::I32], span: Span::synthetic() },
        ],
        is_copy: true,
        span: Span::synthetic(),
    });
    assert_eq!(type_size_align(&m, &Type::Enum(eid), LayoutRule::Abi), Some((8, 4)));
}

#[test]
fn enum_payload_u32_overflow_must_return_none() {
    let mut m = Module::new("enum_ovf");
    let huge = Type::Array(Box::new(Type::I32), u32::MAX / 4);
    let eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "HugeEnum".into(),
        variants: vec![VariantDef {
            name: "Big".into(),
            payload: vec![huge.clone(), huge],
            span: Span::synthetic(),
        }],
        is_copy: true,
        span: Span::synthetic(),
    });
    assert_eq!(
        type_size_align(&m, &Type::Enum(eid), LayoutRule::Abi),
        None,
        "enum variant payload exceeding u32::MAX must fail with None, not saturate"
    );
}
