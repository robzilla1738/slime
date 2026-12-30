//! B01 failing-first tests for whole-program reachability tree-shaking.

use slime_mir::ir::{
    AggregateKind, ConstValue, Function, MirIntrinsic, Module, Operand, Place, Rvalue, Statement,
    Terminator, VtableDef,
};
use slime_mir::shake::tree_shake;
use slime_mir::types::{ElemTypeId, FieldDef, StructDef, StructId, TableTypeDef, TrapCode, Type};
use slime_mir::{verify_module, FatPtrDef, Span};

fn sp(start: u32, end: u32) -> Span {
    Span::new(0, start, end)
}

#[test]
fn tree_shake_drops_unreachable_assertion_messages_and_keeps_reachable() {
    let mut m = Module::new("assert_msgs");
    let dead_span = sp(10, 20);
    let live_span = sp(30, 40);
    m.assertion_messages.insert(dead_span, "DEAD_ASSERT_MESSAGE".into());
    m.assertion_messages.insert(live_span, "LIVE_ASSERT_MESSAGE".into());

    let mut dead = Function::new("dead", Type::Unit, sp(1, 25));
    let db = dead.add_block();
    dead.block_mut(db).push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(false)),
        code: TrapCode::AssertFailed,
        span: dead_span,
    });
    dead.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(21, 24),
    });
    m.add_function(dead);

    let mut main = Function::new("main", Type::I32, sp(26, 50));
    main.is_pub = true;
    let p = main.add_param("ok", Type::Bool, false, sp(27, 29));
    let mb = main.add_block();
    main.block_mut(mb).push(Statement::Assert {
        cond: Operand::copy_local(p),
        code: TrapCode::AssertFailed,
        span: live_span,
    });
    main.block_mut(mb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(41, 49),
    });
    let main_id = m.add_function(main);

    let (shaken, _) = tree_shake(&m, &[main_id]);
    verify_module(&shaken).expect("shaken module valid");
    assert_eq!(shaken.assertion_messages.get(&live_span).map(String::as_str), Some("LIVE_ASSERT_MESSAGE"));
    assert!(!shaken.assertion_messages.contains_key(&dead_span), "dead assertion message leaked: {:?}", shaken.assertion_messages);
}

#[test]
fn tree_shake_drops_unreachable_embedded_assets_and_keeps_reachable() {
    let mut m = Module::new("embed_assets");
    let dead_span = sp(10, 20);
    let live_span = sp(30, 40);
    m.embedded_assets.insert(dead_span, "assets/dead.bin".into());
    m.embedded_assets.insert(live_span, "assets/live.bin".into());
    let byte_slice = Type::Slice { mutable: false, elem: Box::new(Type::U32) };

    let mut dead = Function::new("dead", Type::Unit, sp(1, 25));
    let dl = dead.add_local("b", byte_slice.clone(), false, dead_span);
    let db = dead.add_block();
    dead.block_mut(db).push(Statement::Assign {
        place: Place::local(dl),
        rvalue: Rvalue::StaticBytes(vec![0xff, 0xfe]),
        span: dead_span,
    });
    dead.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(21, 24),
    });
    m.add_function(dead);

    let mut main = Function::new("main", Type::I32, sp(26, 50));
    main.is_pub = true;
    let ll = main.add_local("b", byte_slice, false, live_span);
    let mb = main.add_block();
    main.block_mut(mb).push(Statement::Assign {
        place: Place::local(ll),
        rvalue: Rvalue::StaticBytes(vec![0xff, 0x00]),
        span: live_span,
    });
    main.block_mut(mb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(41, 49),
    });
    let main_id = m.add_function(main);

    let (shaken, _) = tree_shake(&m, &[main_id]);
    verify_module(&shaken).expect("shaken module valid");
    assert_eq!(shaken.embedded_assets.get(&live_span), Some(&std::path::PathBuf::from("assets/live.bin")));
    assert!(!shaken.embedded_assets.contains_key(&dead_span), "dead embedded asset leaked: {:?}", shaken.embedded_assets);
}

#[test]
fn tree_shake_drops_dead_adapted_slices_and_dead_world_type() {
    let mut m = Module::new("dead_meta_types");
    let dead_row = m.add_struct(StructDef {
        id: StructId(0),
        name: "DeadRow".into(),
        fields: vec![FieldDef { name: "x".into(), ty: Type::I32, span: sp(0, 1), default_value: None }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let live_row = m.add_struct(StructDef {
        id: StructId(0),
        name: "LiveRow".into(),
        fields: vec![FieldDef { name: "y".into(), ty: Type::I32, span: sp(2, 3), default_value: None }],
        is_copy: true,
        is_world: false,
        span: sp(2, 3),
    });
    let dead_world = m.add_struct(StructDef {
        id: StructId(0),
        name: "DeadWorld".into(),
        fields: vec![FieldDef { name: "z".into(), ty: Type::I32, span: sp(4, 5), default_value: None }],
        is_copy: true,
        is_world: true,
        span: sp(4, 5),
    });
    m.adapted_slice_elements = vec![Type::Struct(dead_row), Type::Struct(live_row)];
    m.world_type = Some(dead_world);

    let mut main = Function::new("main", Type::I32, sp(10, 20));
    main.is_pub = true;
    let _s = main.add_param(
        "rows",
        Type::Slice { mutable: false, elem: Box::new(Type::Struct(live_row)) },
        false,
        sp(11, 12),
    );
    let mb = main.add_block();
    main.block_mut(mb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(13, 19),
    });
    let main_id = m.add_function(main);

    let (shaken, _) = tree_shake(&m, &[main_id]);
    verify_module(&shaken).expect("shaken module valid");
    let names: Vec<_> = shaken.structs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["LiveRow"], "dead adapted/world types leaked into structs: {names:?}");
    assert_eq!(shaken.adapted_slice_elements.len(), 1);
    assert_eq!(shaken.world_type, None);

    // Passing control: when a live step function uses world_type, it is kept.
    let mut step = Function::new("step", Type::Unit, sp(30, 40));
    step.is_step = true;
    step.add_param("w", Type::Struct(dead_world), true, sp(31, 32));
    let sb = step.add_block();
    step.block_mut(sb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(33, 39),
    });
    let step_id = m.add_function(step);
    let (with_world, _) = tree_shake(&m, &[main_id, step_id]);
    verify_module(&with_world).expect("with_world valid");
    assert!(with_world.world_type.is_some());
}

#[test]
fn tree_shake_drops_unreachable_vtable_in_closed_program_and_keeps_when_external() {
    let mut m = Module::new("vtables");
    let fat = m.add_struct(StructDef {
        id: StructId(0),
        name: "DynBox".into(),
        fields: vec![
            FieldDef { name: "data".into(), ty: Type::U64, span: sp(0, 1), default_value: None },
            FieldDef { name: "vtable".into(), ty: Type::U64, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    m.fat_ptr_structs.insert(fat, FatPtrDef { owned: false });

    let live_data = m.add_struct(StructDef {
        id: StructId(0), name: "LiveImpl".into(), fields: vec![], is_copy: true, is_world: false, span: sp(1, 2),
    });
    let dead_data = m.add_struct(StructDef {
        id: StructId(0), name: "DeadImpl".into(), fields: vec![], is_copy: true, is_world: false, span: sp(2, 3),
    });

    let mut live_method = Function::new("live_impl_m", Type::I32, sp(3, 4));
    live_method.add_param("self", Type::U64, false, sp(3, 4));
    let lb = live_method.add_block();
    live_method.block_mut(lb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(1)), span: sp(3, 4) });
    let live_mid = m.add_function(live_method);

    let mut dead_method = Function::new("dead_impl_m", Type::I32, sp(4, 5));
    dead_method.add_param("self", Type::U64, false, sp(4, 5));
    let db = dead_method.add_block();
    dead_method.block_mut(db).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(2)), span: sp(4, 5) });
    let dead_mid = m.add_function(dead_method);

    let live_vt = m.add_vtable(VtableDef {
        id: slime_mir::VtableId(0), concrete_ty: Type::Struct(live_data), drop_fn: None, methods: vec![live_mid],
    });
    let _dead_vt = m.add_vtable(VtableDef {
        id: slime_mir::VtableId(1), concrete_ty: Type::Struct(dead_data), drop_fn: None, methods: vec![dead_mid],
    });

    let mut mk = Function::new("mk_live", Type::Struct(fat), sp(5, 6));
    mk.intrinsic = Some(MirIntrinsic::FatPtrMake {
        fat_struct: fat, vtable: live_vt, data_ty: Type::Struct(live_data), owned: false,
    });
    mk.add_param("v", Type::Struct(live_data), false, sp(5, 6));
    let mkb = mk.add_block();
    mk.block_mut(mkb).set_term(Terminator::Unreachable { span: sp(5, 6) });
    let mk_id = m.add_function(mk);

    let mut call_dyn = Function::new("call_dyn", Type::I32, sp(6, 7));
    call_dyn.intrinsic = Some(MirIntrinsic::FatPtrCall { fat_struct: fat, method_index: 0, consumes: false });
    call_dyn.add_param("o", Type::Struct(fat), false, sp(6, 7));
    let cdb = call_dyn.add_block();
    call_dyn.block_mut(cdb).set_term(Terminator::Unreachable { span: sp(6, 7) });
    let call_id = m.add_function(call_dyn);

    let mut main = Function::new("main", Type::I32, sp(10, 30));
    main.is_pub = true;
    let d = main.add_local("d", Type::Struct(live_data), false, sp(11, 12));
    let fobj = main.add_local("f", Type::Struct(fat), false, sp(13, 14));
    let res = main.add_local("r", Type::I32, false, sp(15, 16));
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    main.block_mut(b0).push(Statement::Assign {
        place: Place::local(d),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(live_data), operands: vec![] },
        span: sp(11, 12),
    });
    main.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(mk_id), args: vec![Operand::copy_local(d)], dst: Some(Place::local(fobj)), next: b1, span: sp(13, 14),
    });
    main.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(call_id), args: vec![Operand::copy_local(fobj)], dst: Some(Place::local(res)), next: b2, span: sp(15, 16),
    });
    main.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(res), span: sp(17, 18) });
    let main_id = m.add_function(main);

    let (closed, _) = tree_shake(&m, &[main_id]);
    verify_module(&closed).expect("closed shaken valid");
    assert_eq!(closed.vtables.len(), 1, "dead vtable leaked in closed program: {:?}", closed.vtables);
    assert!(!closed.functions.iter().any(|f| f.name == "dead_impl_m"));
    assert!(!closed.structs.iter().any(|s| s.name == "DeadImpl"));

    // Passing control: external root accepts FatPtr parameter -> keep all vtables.
    let (open, _) = tree_shake(&m, &[call_id]);
    verify_module(&open).expect("open shaken valid");
    assert_eq!(open.vtables.len(), 2);
}

#[test]
fn tree_shake_remaps_columns_and_columns_view_elem_types() {
    let mut m = Module::new("columns_remap");
    let dead_row = m.add_struct(StructDef {
        id: StructId(0),
        name: "DeadRow".into(),
        fields: vec![FieldDef { name: "x".into(), ty: Type::I32, span: sp(0, 1), default_value: None }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let live_row = m.add_struct(StructDef {
        id: StructId(0),
        name: "LiveRow".into(),
        fields: vec![FieldDef { name: "x".into(), ty: Type::I32, span: sp(2, 3), default_value: None }],
        is_copy: true,
        is_world: false,
        span: sp(2, 3),
    });
    m.table_types.push(TableTypeDef {
        id: ElemTypeId(0), name: "DeadRow".into(), elem_ty: Type::Struct(dead_row), buffer: None,
    });
    m.table_types.push(TableTypeDef {
        id: ElemTypeId(1), name: "LiveRow".into(), elem_ty: Type::Struct(live_row), buffer: None,
    });

    let mut f = Function::new("use_cols", Type::Unit, sp(10, 20));
    f.is_pub = true;
    f.add_param("c", Type::Columns(ElemTypeId(1)), false, sp(11, 12));
    f.add_param(
        "v",
        Type::ColumnsView { mutable: false, elem_type: ElemTypeId(1), fields: vec![0] },
        false,
        sp(13, 14),
    );
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(15, 16),
    });
    let fid = m.add_function(f);

    let (shaken, _) = tree_shake(&m, &[fid]);
    assert_eq!(shaken.table_types.len(), 1);
    assert_eq!(shaken.functions[0].locals[0].ty, Type::Columns(ElemTypeId(0)));
    assert_eq!(
        shaken.functions[0].locals[1].ty,
        Type::ColumnsView { mutable: false, elem_type: ElemTypeId(0), fields: vec![0] }
    );
    verify_module(&shaken).expect("remapped columns module valid");
}
