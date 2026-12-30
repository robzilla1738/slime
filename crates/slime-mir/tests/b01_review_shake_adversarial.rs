//! Independent adversarial B01 review tests for MIR reachability.
//! Note: `Function::visit_func_ids_mut` MirIntrinsic coverage is deferred until L01 unlocks
//! `crates/slime-mir/src/ops/function.rs` (B01 guards all 9 `FuncId` fields in `specialize.rs`).

use slime_mir::ir::{
    ConstValue, ExternFnDef, Function, MirIntrinsic, Module, Operand, Place, Rvalue, Statement,
    Terminator, VtableDef,
};
use slime_mir::shake::tree_shake;
use slime_mir::types::{
    ElemTypeId, ExternFnId, FieldDef, StructDef, StructId, TableTypeDef, TrapCode, Type,
    VtableId,
};
use slime_mir::{verify_module, FatPtrDef, Span};

fn sp(start: u32, end: u32) -> Span {
    Span::new(0, start, end)
}

#[test]
fn tree_shake_prunes_large_dead_assert_and_asset_and_remaps_columns() {
    let mut m = Module::new("b01_rev_prune");
    let dead_assert_sp = sp(10, 20);
    let dead_asset_sp = sp(21, 30);
    let live_assert_sp = sp(100, 110);
    let live_trap_sp = sp(111, 120);
    let live_asset_sp = sp(121, 130);
    let live_fn_sp = sp(90, 150);

    let big_dead_msg = format!("DEAD_SENTINEL_{}", "X".repeat(4096));
    m.assertion_messages.insert(dead_assert_sp, big_dead_msg.clone());
    m.assertion_messages.insert(live_assert_sp, "LIVE_ASSERT_9827".into());
    m.assertion_messages.insert(live_trap_sp, "LIVE_TRAP_4412".into());
    m.assertion_messages.insert(live_fn_sp, "LIVE_FN_SYNTH_FALLBACK".into());
    m.embedded_assets.insert(dead_asset_sp, "assets/dead_unused.bin".into());
    m.embedded_assets.insert(live_asset_sp, "assets/live_used.bin".into());

    let dead_row = m.add_struct(StructDef {
        id: StructId(0),
        name: "DeadRow".into(),
        fields: vec![FieldDef { name: "a".into(), ty: Type::I32, span: sp(0, 1), default_value: None }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let live_row = m.add_struct(StructDef {
        id: StructId(0),
        name: "LiveRow".into(),
        fields: vec![FieldDef { name: "b".into(), ty: Type::I64, span: sp(2, 3), default_value: None }],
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

    let byte_slice = Type::Slice { mutable: false, elem: Box::new(Type::U32) };

    let mut dead = Function::new("dead_fn", Type::Unit, sp(1, 50));
    let dl = dead.add_local("b", byte_slice.clone(), false, dead_asset_sp);
    let db = dead.add_block();
    dead.block_mut(db).push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(false)),
        code: TrapCode::AssertFailed,
        span: dead_assert_sp,
    });
    dead.block_mut(db).push(Statement::Assign {
        place: Place::local(dl),
        rvalue: Rvalue::StaticBytes(vec![1, 2, 3]),
        span: dead_asset_sp,
    });
    dead.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(31, 35),
    });
    m.add_function(dead);

    let mut main = Function::new("main", Type::I32, live_fn_sp);
    main.is_pub = true;
    let p_ok = main.add_param("ok", Type::Bool, false, sp(91, 92));
    let _p_col = main.add_param("col", Type::Columns(ElemTypeId(1)), false, sp(93, 94));
    let _p_view = main.add_param(
        "view",
        Type::ColumnsView { mutable: true, elem_type: ElemTypeId(1), fields: vec![0] },
        false,
        sp(95, 96),
    );
    let ll = main.add_local("b", byte_slice, false, live_asset_sp);
    let b0 = main.add_block();
    let b_ok = main.add_block();
    let b_trap = main.add_block();
    main.block_mut(b0).push(Statement::Assert {
        cond: Operand::copy_local(p_ok),
        code: TrapCode::AssertFailed,
        span: live_assert_sp,
    });
    main.block_mut(b0).push(Statement::Assign {
        place: Place::local(ll),
        rvalue: Rvalue::StaticBytes(vec![9, 8, 7]),
        span: live_asset_sp,
    });
    main.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(p_ok),
        then_block: b_ok,
        else_block: b_trap,
        span: sp(131, 132),
    });
    main.block_mut(b_ok).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(133, 134),
    });
    main.block_mut(b_trap).set_term(Terminator::Trap {
        code: TrapCode::AssertFailed,
        span: live_trap_sp,
    });
    let main_id = m.add_function(main);

    let (shaken, _) = tree_shake(&m, &[main_id]);
    verify_module(&shaken).expect("shaken valid");
    assert_eq!(shaken.assertion_messages.get(&live_assert_sp).map(String::as_str), Some("LIVE_ASSERT_9827"));
    assert_eq!(shaken.assertion_messages.get(&live_trap_sp).map(String::as_str), Some("LIVE_TRAP_4412"));
    assert_eq!(shaken.assertion_messages.get(&live_fn_sp).map(String::as_str), Some("LIVE_FN_SYNTH_FALLBACK"));
    assert!(!shaken.assertion_messages.contains_key(&dead_assert_sp));
    assert!(!shaken.assertion_messages.values().any(|v| v == &big_dead_msg));
    assert_eq!(
        shaken.embedded_assets.get(&live_asset_sp),
        Some(&std::path::PathBuf::from("assets/live_used.bin"))
    );
    assert!(!shaken.embedded_assets.contains_key(&dead_asset_sp));
    assert_eq!(shaken.table_types.len(), 1);
    assert_eq!(shaken.functions[0].locals[1].ty, Type::Columns(ElemTypeId(0)));
    assert_eq!(
        shaken.functions[0].locals[2].ty,
        Type::ColumnsView { mutable: true, elem_type: ElemTypeId(0), fields: vec![0] }
    );
}

#[test]
fn tree_shake_preserves_vtables_when_fat_ptr_arrives_via_extern_return() {
    let mut m = Module::new("b01_rev_ext_vt");
    let fat = m.add_struct(StructDef {
        id: StructId(0),
        name: "Dyn".into(),
        fields: vec![
            FieldDef { name: "data".into(), ty: Type::U64, span: sp(0, 1), default_value: None },
            FieldDef { name: "vt".into(), ty: Type::U64, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    m.fat_ptr_structs.insert(fat, FatPtrDef { owned: false });
    let wrap = m.add_struct(StructDef {
        id: StructId(0),
        name: "Wrap".into(),
        fields: vec![FieldDef { name: "d".into(), ty: Type::Struct(fat), span: sp(0, 1), default_value: None }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let mut m1 = Function::new("impl_m1", Type::I32, sp(1, 2));
    m1.add_param("self", Type::U64, false, sp(1, 2));
    let b1 = m1.add_block();
    m1.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(1)), span: sp(1, 2) });
    let m1_id = m.add_function(m1);
    let _vt = m.add_vtable(VtableDef {
        id: VtableId(0), concrete_ty: Type::I32, drop_fn: None, methods: vec![m1_id],
    });
    m.extern_fns.push(ExternFnDef {
        id: ExternFnId(0),
        symbol: "host_make_dyn".into(),
        library: None,
        params: vec![],
        param_is_mut_ptr: vec![],
        ret: Type::Struct(wrap),
    });
    let mut ext_fn = Function::new("host_make_dyn", Type::Struct(wrap), sp(2, 3));
    ext_fn.extern_c = Some(ExternFnId(0));
    let eb = ext_fn.add_block();
    ext_fn.block_mut(eb).set_term(Terminator::Unreachable { span: sp(2, 3) });
    let ext_id = m.add_function(ext_fn);

    let mut call_dyn = Function::new("call_dyn", Type::I32, sp(3, 4));
    call_dyn.intrinsic = Some(MirIntrinsic::FatPtrCall { fat_struct: fat, method_index: 0, consumes: false });
    call_dyn.add_param("d", Type::Struct(fat), false, sp(3, 4));
    let cb = call_dyn.add_block();
    call_dyn.block_mut(cb).set_term(Terminator::Unreachable { span: sp(3, 4) });
    let call_id = m.add_function(call_dyn);

    let mut main = Function::new("main", Type::I32, sp(10, 20));
    let w = main.add_local("w", Type::Struct(wrap), false, sp(11, 12));
    let r = main.add_local("r", Type::I32, false, sp(13, 14));
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(ext_id), args: vec![], dst: Some(Place::local(w)), next: b1, span: sp(11, 12),
    });
    main.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(call_id), args: vec![Operand::Copy(Place::local(w).field(0))], dst: Some(Place::local(r)), next: b2, span: sp(13, 14),
    });
    main.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp(15, 16) });
    let main_id = m.add_function(main);

    let (shaken, _) = tree_shake(&m, &[main_id]);
    verify_module(&shaken).expect("extern vtable module valid");
    assert_eq!(shaken.vtables.len(), 1, "extern-returned wrapped FatPtr lost its vtable");
    assert!(shaken.functions.iter().any(|f| f.name == "impl_m1"));
}
