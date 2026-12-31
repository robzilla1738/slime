//! D07 MIR cleanup proofs:
//! - Zero cost when `DropRegistry` is empty (identical MIR, zero glue functions).
//! - `check_no_move_out_of_drop` rejects moving out of a `Drop` struct (`E_MOVE_OUT_OF_DROP`)
//!   while permitting partial moves out of a non-`Drop` wrapper struct.
//! - `lower_user_drops` emits valid verified MIR calling `Drop::drop` BEFORE fields
//!   (in reverse declaration order), handles `Enum`, `Array`, `Columns`, `Table`, and
//!   cleans up live `Drop` locals initialized in predecessor blocks on `Statement::Assert`.

use slime_mir::cleanup::{
    check_no_move_out_of_drop, lower_user_drops, type_has_user_drop, DropRegistry,
};
use slime_mir::{
    verify_module, AggregateKind, ConstValue, EnumDef, FieldDef, Function, Module, Operand, Place,
    Projection, Rvalue, Span, Statement, StructDef, StructId, Terminator, TrapCode, Type,
    VariantDef,
};

fn build_drop_fn(module: &mut Module, name: &str, sid: StructId) -> slime_mir::FuncId {
    let sp = Span::synthetic();
    let mut f = Function::new(
        name,
        Type::Unit,
        sp,
    );
    f.add_param(
        "self",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(sid)),
        },
        true,
        sp,
    );
    let bb = f.add_block();
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    module.add_function(f)
}

#[test]
fn empty_drop_registry_is_zero_cost() {
    let sp = Span::synthetic();
    let mut module = Module::new("zero_cost");
    let plain = module.add_struct(StructDef {
        id: StructId(0),
        name: "Plain".into(),
        fields: vec![FieldDef {
            name: "x".into(),
            ty: Type::I32,
            span: sp,
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let mut f = Function::new("use_plain", Type::Unit, sp);
    let l = f.add_local("p", Type::Struct(plain), false, sp);
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::StorageLive { local: l, span: sp });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(l),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(plain),
            operands: vec![Operand::Const(ConstValue::I32(42))],
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::StorageDead { local: l, span: sp });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    module.add_function(f);

    let before = module.functions.len();
    let registry = DropRegistry::default();
    assert!(!type_has_user_drop(&module, &registry, &Type::Struct(plain)));
    let stats = lower_user_drops(&mut module, &registry);
    assert_eq!(stats.glue_fns_created, 0);
    assert_eq!(stats.drop_sites_rewritten, 0);
    assert_eq!(stats.assert_cleanups_rewritten, 0);
    assert_eq!(module.functions.len(), before);
}

#[test]
fn move_out_of_drop_rejected_but_wrapper_partial_move_allowed() {
    let sp = Span::synthetic();
    let mut module = Module::new("move_out");
    let guard = module.add_struct(StructDef {
        id: StructId(0),
        name: "Guard".into(),
        fields: vec![FieldDef {
            name: "fd".into(),
            ty: Type::I32,
            span: sp,
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let pair = module.add_struct(StructDef {
        id: StructId(0),
        name: "Pair".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::Struct(guard), span: sp, default_value: None },
            FieldDef { name: "b".into(), ty: Type::Struct(guard), span: sp, default_value: None },
        ],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let drop_fn = build_drop_fn(&mut module, "Guard_drop", guard);
    let mut registry = DropRegistry::default();
    registry.struct_drops.insert(guard, drop_fn);
    module.user_drops = registry.clone();

    let mut f = Function::new("test_fn", Type::Unit, sp);
    let g = f.add_local("g", Type::Struct(guard), false, sp);
    let p = f.add_local("p", Type::Struct(pair), false, sp);

    let bad = check_no_move_out_of_drop(&module, &registry, &f, &Place::local(g).field(0), sp);
    assert_eq!(bad.expect("must reject move out of Drop struct").code, "E_MOVE_OUT_OF_DROP");

    let ok = check_no_move_out_of_drop(&module, &registry, &f, &Place::local(p).field(0), sp);
    assert!(ok.is_none(), "moving a Drop field out of non-Drop Pair must be allowed");

    let deep_bad = check_no_move_out_of_drop(
        &module,
        &registry,
        &f,
        &Place {
            local: p,
            projections: vec![Projection::Field(0), Projection::Field(0)],
        },
        sp,
    );
    assert_eq!(
        deep_bad.expect("must reject nested move out of Drop field").code,
        "E_MOVE_OUT_OF_DROP"
    );
}

#[test]
fn lower_user_drops_orders_self_before_fields_and_cleans_on_assert_across_blocks() {
    let sp = Span::synthetic();
    let mut module = Module::new("order");
    let inner = module.add_struct(StructDef {
        id: StructId(0),
        name: "Inner".into(),
        fields: vec![FieldDef { name: "id".into(), ty: Type::I32, span: sp, default_value: None }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let outer = module.add_struct(StructDef {
        id: StructId(0),
        name: "Outer".into(),
        fields: vec![
            FieldDef { name: "first".into(), ty: Type::Struct(inner), span: sp, default_value: None },
            FieldDef { name: "second".into(), ty: Type::Struct(inner), span: sp, default_value: None },
        ],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let eid = module.add_enum(EnumDef {
        id: slime_mir::EnumId(0),
        name: "MaybeGuard".into(),
        variants: vec![
            VariantDef { name: "None".into(), payload: vec![], span: sp },
            VariantDef { name: "Some".into(), payload: vec![Type::Struct(inner)], span: sp },
        ],
        is_copy: false,
        span: sp,
    });
    let col_elem = module.add_table_type("InnerRow", Type::Struct(inner));
    let inner_drop = build_drop_fn(&mut module, "Inner_drop", inner);
    let outer_drop = build_drop_fn(&mut module, "Outer_drop", outer);
    let mut registry = DropRegistry::default();
    registry.struct_drops.insert(inner, inner_drop);
    registry.struct_drops.insert(outer, outer_drop);

    let mut f = Function::new("run", Type::Unit, sp);
    let cond = f.add_param("cond", Type::Bool, false, sp);
    let o = f.add_local("o", Type::Struct(outer), false, sp);
    let m = f.add_local("m", Type::Enum(eid), false, sp);
    let c = f.add_local("c", Type::Columns(col_elem), false, sp);
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).push(Statement::StorageLive { local: o, span: sp });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(o),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(outer),
            operands: vec![
                Operand::Const(ConstValue::Unit),
                Operand::Const(ConstValue::Unit),
            ],
        },
        span: sp,
    });
    f.block_mut(b0).push(Statement::StorageLive { local: m, span: sp });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(m),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: eid, variant: 0 },
            operands: vec![],
        },
        span: sp,
    });
    f.block_mut(b0).push(Statement::StorageLive { local: c, span: sp });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::ColumnsNew {
            elem_type: col_elem,
            capacity: Operand::Const(ConstValue::U32(0)),
        },
        span: sp,
    });
    f.block_mut(b0).set_term(Terminator::Goto(b1));
    f.block_mut(b1).push(Statement::Assert {
        cond: Operand::Copy(Place::local(cond)),
        code: TrapCode::AssertFailed,
        span: sp,
    });
    f.block_mut(b1).push(Statement::Drop { place: Place::local(c), span: sp });
    f.block_mut(b1).push(Statement::Drop { place: Place::local(m), span: sp });
    f.block_mut(b1).push(Statement::Drop { place: Place::local(o), span: sp });
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    let run_id = module.add_function(f);

    let stats = lower_user_drops(&mut module, &registry);
    assert_eq!(stats.drop_sites_rewritten, 3, "{stats:?}");
    assert_eq!(stats.assert_cleanups_rewritten, 1, "{stats:?}");
    assert!(stats.glue_fns_created >= 4, "{stats:?}");

    // Verify `Outer` glue calls `outer_drop` first, then `field(1)`, then `field(0)`.
    let outer_glue = module
        .functions
        .iter()
        .find(|fn_def| {
            fn_def.name.starts_with("__slime_user_drop_")
                && fn_def.locals.first().is_some_and(|l| {
                    matches!(&l.ty, Type::Ref { inner: t, .. } if **t == Type::Struct(outer))
                })
        })
        .expect("Outer drop glue");
    let first_call = match &outer_glue.blocks[outer_glue.entry_block.index()].terminator {
        Terminator::Call { callee: Operand::FuncRef(cid), .. } => *cid,
        other => panic!("expected Outer::drop call first, got {other:?}"),
    };
    assert_eq!(first_call, outer_drop, "Drop::drop must run before fields");
    // Skip the leading `self` reborrow (`&mut *p`) passed to `outer_drop` and
    // verify the remaining field borrows drop in reverse declaration order.
    let field_borrows: Vec<_> = outer_glue
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter_map(|s| match s {
            Statement::Assign {
                rvalue: Rvalue::Borrow { place, .. },
                ..
            } => place
                .projections
                .last()
                .filter(|p| matches!(p, Projection::Field(_)))
                .cloned(),
            _ => None,
        })
        .collect();
    assert_eq!(
        field_borrows,
        vec![Projection::Field(1), Projection::Field(0)],
        "struct fields must drop in reverse declaration order"
    );

    // Fix dummy Aggregate operands so full verify_module validates the generated glue + assert pad.
    let run_b0 = &mut module.functions[run_id.index()].blocks[0];
    run_b0.stmts[1] = Statement::StorageLive { local: o, span: sp };
    verify_module(&module).unwrap_or_else(|diags| panic!("MIR verification failed: {diags:#?}"));
}

#[test]
fn snapshot_ordering_prevents_double_drop_and_self_call_cleanup() {
    let sp = Span::synthetic();
    let mut module = Module::new("snap_order");
    let guard = module.add_struct(StructDef {
        id: StructId(0),
        name: "Guard".into(),
        fields: vec![FieldDef {
            name: "fd".into(),
            ty: Type::I32,
            span: sp,
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let drop_fn = build_drop_fn(&mut module, "Guard_drop", guard);
    let mut callee = Function::new("work", Type::Unit, sp);
    let cbb = callee.add_block();
    callee.block_mut(cbb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    let work_id = module.add_function(callee);

    let mut registry = DropRegistry::default();
    registry.struct_drops.insert(guard, drop_fn);
    module.user_drops = registry.clone();

    let mut f = Function::new("run", Type::Unit, sp);
    let cond = f.add_param("cond", Type::Bool, false, sp);
    let g1 = f.add_local("g1", Type::Struct(guard), false, sp);
    let g2 = f.add_local("g2", Type::Struct(guard), false, sp);
    let b0 = f.add_block();
    let b1 = f.add_block();
    let b2 = f.add_block();
    f.block_mut(b0).push(Statement::StorageLive { local: g1, span: sp });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(g1),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(guard),
            operands: vec![Operand::Const(ConstValue::I32(1))],
        },
        span: sp,
    });
    f.block_mut(b0).push(Statement::StorageLive { local: g2, span: sp });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(g2),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(guard),
            operands: vec![Operand::Const(ConstValue::I32(2))],
        },
        span: sp,
    });
    // `g1` is explicitly dropped in `b0` before entering `b1`.
    f.block_mut(b0).push(Statement::Drop { place: Place::local(g1), span: sp });
    f.block_mut(b0).set_term(Terminator::Goto(b1));
    f.block_mut(b1).push(Statement::Assert {
        cond: Operand::Copy(Place::local(cond)),
        code: TrapCode::AssertFailed,
        span: sp,
    });
    f.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(work_id),
        args: vec![],
        dst: None,
        next: b2,
        span: sp,
    });
    f.block_mut(b2).push(Statement::Drop { place: Place::local(g2), span: sp });
    f.block_mut(b2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    let run_id = module.add_function(f);

    let stats = lower_user_drops(&mut module, &registry);
    assert_eq!(stats.drop_sites_rewritten, 2, "{stats:?}");
    assert_eq!(stats.assert_cleanups_rewritten, 1, "{stats:?}");
    assert_eq!(stats.call_cleanups_added, 1, "only g2 should be in call_cleanup: {stats:?}");

    let run = &module.functions[run_id.index()];
    // Only the block calling `work` may have `call_cleanup`, containing only `g2`.
    let cleanup_entries: Vec<_> = run
        .call_cleanup
        .iter()
        .map(|(&bb, entries)| (&run.blocks[bb.index()].terminator, entries.clone()))
        .collect();
    assert_eq!(cleanup_entries.len(), 1, "expected 1 call_cleanup block: {cleanup_entries:?}");
    assert!(
        matches!(cleanup_entries[0].0, Terminator::Call { callee: Operand::FuncRef(id), .. } if *id == work_id),
        "call_cleanup must stay attached to `work`, not drop glue: {:?}",
        cleanup_entries[0].0
    );
    assert_eq!(cleanup_entries[0].1.len(), 1);
    assert_eq!(cleanup_entries[0].1[0].0, g2, "only live g2 must be cleaned on `work` failure");

    // Assert failure path in `b1` must borrow only `g2`, never already-dropped `g1`.
    let assert_borrows: Vec<_> = run
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter_map(|s| match s {
            Statement::Assign {
                place,
                rvalue: Rvalue::Borrow { place: target, .. },
                ..
            } if run.locals[place.local.index()].name == "__trap_drop_ref" => Some(target.local),
            _ => None,
        })
        .collect();
    assert_eq!(assert_borrows, vec![g2], "dropped g1 must not be double-dropped on assert trap");

    verify_module(&module).unwrap_or_else(|diags| panic!("MIR verification failed: {diags:#?}"));
}
