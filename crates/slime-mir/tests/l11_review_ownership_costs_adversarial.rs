//! Independent blind adversarial test for L11 ownership cost visibility.
use slime_mir::{
    no_alloc::{ownership_cost_sites, OwnershipCostKind},
    ConstValue, FieldDef, FuncId, Function, Module, Operand, Place, Span, StructDef, StructId,
    Terminator, Type,
};

fn big_struct_module() -> (Module, StructId) {
    let sp = Span::default();
    let mut m = Module::new("large_copy_paths");
    let big_sid = StructId(0);
    m.structs.push(StructDef {
        id: big_sid,
        name: "Big".into(),
        fields: vec![FieldDef {
            name: "arr".into(),
            ty: Type::Array(Box::new(Type::U64), 16), // 128 bytes > 64 bytes
            default_value: None,
            span: sp,
        }],
        is_copy: true,
        is_world: false,
        span: sp,
    });
    (m, big_sid)
}

#[test]
fn ownership_cost_sites_reports_large_copy_passed_as_call_arg() {
    let sp = Span::default();
    let (mut m, big_sid) = big_struct_module();
    let mut callee = Function::new("sink", Type::Unit, sp);
    callee.id = FuncId(0);
    let _b = callee.add_param("b", Type::Struct(big_sid), false, sp);
    let cbb = callee.add_block();
    callee.block_mut(cbb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });

    let mut caller = Function::new("caller", Type::Unit, sp);
    caller.id = FuncId(1);
    let big = caller.add_param("big", Type::Struct(big_sid), false, sp);
    let bb0 = caller.add_block();
    let bb1 = caller.add_block();
    caller.block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![Operand::Copy(Place::local(big))],
        dst: None,
        next: bb1,
        span: Span::new(0, 10, 20),
    });
    caller.block_mut(bb1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });

    m.functions.push(callee);
    m.functions.push(caller);

    let sites = ownership_cost_sites(&m, &m.functions[1]);
    assert!(
        sites
            .iter()
            .any(|s| s.kind == OwnershipCostKind::LargeCopy && s.estimated_bytes == Some(128)),
        "expected LargeCopy (128 B) for Terminator::Call arg, got {sites:?}"
    );
}

#[test]
fn ownership_cost_sites_reports_large_copy_on_return() {
    let sp = Span::default();
    let (mut m, big_sid) = big_struct_module();
    let mut f = Function::new("ret_big", Type::Struct(big_sid), sp);
    f.id = FuncId(0);
    let big = f.add_param("big", Type::Struct(big_sid), false, sp);
    let bb0 = f.add_block();
    f.block_mut(bb0).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(big)),
        span: Span::new(0, 1, 5),
    });
    m.functions.push(f);

    let sites = ownership_cost_sites(&m, &m.functions[0]);
    assert!(
        sites
            .iter()
            .any(|s| s.kind == OwnershipCostKind::LargeCopy && s.estimated_bytes == Some(128)),
        "expected LargeCopy (128 B) for Terminator::Return value, got {sites:?}"
    );
}
