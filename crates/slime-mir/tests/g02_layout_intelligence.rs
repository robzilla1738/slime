//! G02 comprehensive verification for shared layout descriptors, external
//! byte-stability, observability gating, cold-field pruning, lost-update /
//! unused-upload / stale-ID diagnostics, nonalias & range facts, and
//! graph layout validation.

use slime_mir::graph::{
    validate_compute_graph, BufferDecl, BufferHandle, BufferId, BufferLayoutKind, BufferLifetime,
    BufferShape, ComputeGraph, EdgeAccess, GraphNode, GraphOp, NodeId, NumericPolicy,
    OrderingPolicy, PurityContract, ScanReduceOp, StepId, TrapPolicy, BufferValue,
};
use slime_mir::{
    analyze_field_usage, check_external_layout_stability, check_stable_slot,
    derive_graph_nonalias_facts, derive_layout_facts, derive_layout_observability,
    derive_stable_index_range_facts, derive_tiled_range_facts, describe_layout,
    describe_table_layout, validate_private_rep_change, BinOp, ConstValue, FieldDef, Function,
    LayoutRule, LayoutVisibility, Module, NonaliasKind, Operand, Place, RangeOrigin, Rvalue, Span,
    Statement, StorageLayoutKind, StructDef, StructId, Terminator, TrapCode, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

fn particle_module() -> (Module, StructId, slime_mir::ElemTypeId, slime_mir::TableId) {
    let mut m = Module::new("g02_particles");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Particle".into(),
        fields: vec![
            FieldDef { name: "alive".into(), ty: Type::Bool, default_value: None, span: sp() },
            // 3 bytes internal padding before f32 under Abi/Std430
            FieldDef { name: "pos".into(), ty: Type::Vec2, default_value: None, span: sp() },
            FieldDef { name: "life".into(), ty: Type::F32, default_value: None, span: sp() },
            FieldDef { name: "cold_debug".into(), ty: Type::Vec4, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let etid = m.add_table_type("Particle", Type::Struct(sid));
    let tid = m.add_table("particles", etid);
    (m, sid, etid, tid)
}

#[test]
fn shared_descriptor_covers_row_column_tiled_and_stable_index() {
    let (m, sid, etid, _) = particle_module();
    let ty = Type::Struct(sid);

    let row_abi = describe_layout(
        &m,
        "Particle",
        &ty,
        StorageLayoutKind::Row { rule: LayoutRule::Abi },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("row abi");
    assert_eq!(row_abi.logical_bytes, 1 + 8 + 4 + 16);
    assert_eq!(row_abi.padding_bytes, 3);
    assert_eq!(row_abi.padding_regions.len(), 1);
    assert_eq!(row_abi.padding_regions[0].offset, 1);
    assert_eq!(row_abi.padding_regions[0].len, 3);
    assert_eq!(row_abi.row_bytes, 32);
    assert_eq!(row_abi.row_align, 4);
    assert_eq!(row_abi.stable_meta_bytes_per_slot, 0);

    let row_std140 = describe_layout(
        &m,
        "Particle",
        &ty,
        StorageLayoutKind::Row { rule: LayoutRule::Std140 },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("row std140");
    assert_eq!(row_std140.row_align, 16);
    assert!(row_std140.padding_bytes > row_abi.padding_bytes);
    assert_ne!(row_abi.digest, row_std140.digest);

    let col = describe_table_layout(
        &m,
        etid,
        StorageLayoutKind::Column { flattened_vecs: true },
        LayoutVisibility::Private,
        None,
    )
    .expect("column");
    assert_eq!(col.padding_bytes, 0);
    assert_eq!(col.row_bytes, col.logical_bytes);
    assert_eq!(col.stable_meta_bytes_per_slot, 0);

    let tiled = describe_layout(
        &m,
        "Particle",
        &ty,
        StorageLayoutKind::Tiled {
            tile_x: 8,
            tile_y: 4,
            rule: LayoutRule::Std430,
        },
        LayoutVisibility::Private,
        None,
    )
    .expect("tiled");
    assert_eq!(tiled.tile_bytes, Some(32 * tiled.row_bytes));

    let stable = describe_table_layout(
        &m,
        etid,
        StorageLayoutKind::StableIndex,
        LayoutVisibility::Private,
        None,
    )
    .expect("stable");
    assert_eq!(stable.stable_meta_bytes_per_slot, 16);
    assert_eq!(stable.stable_d2s_bytes_per_row, 4);
    assert_eq!(stable.padding_bytes, 0);

    // Zero tile dimensions fail cleanly.
    for (tx, ty_dim) in [(0, 4), (8, 0)] {
        let err = describe_layout(
            &m,
            "Particle",
            &ty,
            StorageLayoutKind::Tiled {
                tile_x: tx,
                tile_y: ty_dim,
                rule: LayoutRule::Std430,
            },
            LayoutVisibility::Private,
            None,
        )
        .expect_err("zero tile dim must fail");
        assert_eq!(err.code, "E_LAYOUT_INVALID");
    }
}

#[test]
fn external_layout_stability_rejects_silent_padding_and_reorder_diffs() {
    let (mut m, sid, _, _) = particle_module();
    let ty = Type::Struct(sid);
    let before = describe_layout(
        &m,
        "Particle",
        &ty,
        StorageLayoutKind::Row { rule: LayoutRule::Abi },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("before");
    check_external_layout_stability(&before, &before).expect("identical is stable");

    // Swapping `alive` (bool) after `pos` (vec2) changes internal->trailing padding.
    m.structs[sid.index()].fields.swap(0, 1);
    let after = describe_layout(
        &m,
        "Particle",
        &ty,
        StorageLayoutKind::Row { rule: LayoutRule::Abi },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("after");
    let errs = check_external_layout_stability(&before, &after)
        .expect_err("reordered external struct must fail");
    assert!(errs.iter().any(|e| e.code == "E_LAYOUT_PADDING_DIFF"), "{errs:?}");

    // Narrowing a field silently also fails external stability.
    let (mut m2, sid2, _, _) = particle_module();
    let before2 = describe_layout(
        &m2,
        "Particle",
        &Type::Struct(sid2),
        StorageLayoutKind::Row { rule: LayoutRule::Abi },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("before2");
    m2.structs[sid2.index()].fields.push(FieldDef {
        name: "flags".into(),
        ty: Type::U32,
        default_value: None,
        span: sp(),
    });
    let wide = describe_layout(
        &m2,
        "Particle",
        &Type::Struct(sid2),
        StorageLayoutKind::Row { rule: LayoutRule::Abi },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("wide");
    m2.narrow_fields.insert((sid2, 4), 8);
    let narrow = describe_layout(
        &m2,
        "Particle",
        &Type::Struct(sid2),
        StorageLayoutKind::Row { rule: LayoutRule::Abi },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("narrow");
    let errs2 = check_external_layout_stability(&wide, &narrow)
        .expect_err("silent width change must fail");
    assert!(errs2.iter().any(|e| e.code == "E_LAYOUT_PADDING_DIFF"), "{errs2:?}");
    let _ = before2;
}

#[test]
fn observability_allows_unobserved_private_rep_change_and_blocks_all_four_observations() {
    // 1. Unobserved private struct: allowed.
    let (m_priv, sid, etid, tid) = particle_module();
    let obs_priv = derive_layout_observability(&m_priv, &Type::Struct(sid), Some(etid));
    assert!(obs_priv.can_change_private_rep(), "{obs_priv:?}");
    let before = describe_table_layout(&m_priv, etid, StorageLayoutKind::Row { rule: LayoutRule::Abi }, LayoutVisibility::Private, None).expect("before desc");
    let after = describe_table_layout(&m_priv, etid, StorageLayoutKind::Column { flattened_vecs: true }, LayoutVisibility::Private, None).expect("after desc");
    validate_private_rep_change(&before, &after, &obs_priv).expect("unobserved private rep change allowed");

    // 2. Address observed (Borrow).
    let mut m_addr = m_priv.clone();
    let mut f = Function::new("take_addr", Type::Unit, sp());
    let p = f.add_local("p", Type::Struct(sid), false, sp());
    let r = f.add_local("r", Type::Ref { mutable: false, inner: Box::new(Type::Struct(sid)) }, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Borrow { mutable: false, place: Place::local(p) },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m_addr.add_function(f);
    let obs_addr = derive_layout_observability(&m_addr, &Type::Struct(sid), Some(etid));
    assert!(obs_addr.address_observed && !obs_addr.can_change_private_rep());
    assert_eq!(validate_private_rep_change(&before, &after, &obs_addr).expect_err("addr observed")[0].code, "E_LAYOUT_OBSERVABLE");

    // 3. ABI observed (pub fn).
    let mut m_abi = m_priv.clone();
    let mut f = Function::new("pub_api", Type::Unit, sp());
    f.is_pub = true;
    f.add_param("p", Type::Struct(sid), false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m_abi.add_function(f);
    let obs_abi = derive_layout_observability(&m_abi, &Type::Struct(sid), Some(etid));
    assert!(obs_abi.abi_observed && !obs_abi.can_change_private_rep());

    // 4. Ordering observed (ColumnsGetAt).
    let mut m_ord = m_priv.clone();
    let mut f = Function::new("idx_cols", Type::Unit, sp());
    let c = f.add_local("c", Type::Columns(etid), false, sp());
    let out = f.add_local("out", Type::Struct(sid), false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::ColumnsGetAt { columns: Place::local(c), index: Operand::Const(ConstValue::U32(0)) },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m_ord.add_function(f);
    let obs_ord = derive_layout_observability(&m_ord, &Type::Struct(sid), Some(etid));
    assert!(obs_ord.ordering_observed && !obs_ord.can_change_private_rep());

    // 5. Identity observed (Handle local / TableInsert).
    let mut m_id = m_priv.clone();
    let mut f = Function::new("use_handle", Type::Unit, sp());
    f.add_local("h", Type::Handle(tid), false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m_id.add_function(f);
    let obs_id = derive_layout_observability(&m_id, &Type::Struct(sid), Some(etid));
    assert!(obs_id.identity_observed && !obs_id.can_change_private_rep());

    // 6. External visibility always rejects rep change with E_LAYOUT_PADDING_DIFF.
    let ext_before = describe_table_layout(&m_priv, etid, StorageLayoutKind::Row { rule: LayoutRule::Abi }, LayoutVisibility::ExternalAbi, None).expect("ext before");
    let ext_after = describe_table_layout(&m_priv, etid, StorageLayoutKind::Column { flattened_vecs: false }, LayoutVisibility::ExternalAbi, None).expect("ext after");
    assert_eq!(validate_private_rep_change(&ext_before, &ext_after, &obs_priv).expect_err("ext rep change")[0].code, "E_LAYOUT_PADDING_DIFF");
}

#[test]
fn cold_unused_field_adds_zero_steady_upload_and_catches_lost_updates() {
    let (m, sid, etid, _) = particle_module();
    let mut cb = Function::new("step_life", Type::Bool, sp());
    let p = cb.add_param(
        "p",
        Type::Ref { mutable: true, inner: Box::new(Type::Struct(sid)) },
        true,
        sp(),
    );
    let keep = cb.add_local("keep", Type::Bool, false, sp());
    let bb = cb.add_block();
    cb.entry_block = bb;
    // Reads field 2 (`life`), writes field 2 (`life`), leaves `alive`, `pos`, `cold_debug` untouched.
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(p).deref().field(2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FSub,
            lhs: Operand::Copy(Place::local(p).deref().field(2)),
            rhs: Operand::Const(ConstValue::F32(0.1)),
        },
        span: sp(),
    });
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(keep),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::Copy(Place::local(p).deref().field(2)),
            rhs: Operand::Const(ConstValue::F32(0.0)),
        },
        span: sp(),
    });
    cb.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(keep), span: sp() });

    let usage = analyze_field_usage(&m, &Type::Struct(sid), &[&cb]);
    assert_eq!(usage.cold_unused_fields(), vec![0, 1, 3]);
    assert_eq!(usage.dirty_fields(), vec![false, false, true, false]);
    assert!(!usage.whole_row_escape);

    let desc = describe_table_layout(
        &m,
        etid,
        StorageLayoutKind::Column { flattened_vecs: false },
        LayoutVisibility::Private,
        Some(&usage),
    )
    .expect("desc with usage");
    assert!(desc.fields[3].cold_unused);
    assert_eq!(desc.fields[3].upload_bytes_per_row, 0, "cold_debug adds 0 steady upload bytes");
    assert_eq!(desc.steady_upload_bytes_per_row, 4);
    assert_eq!(desc.saved_upload_bytes_per_row, 1 + 8 + 16);

    // Exact dirty & upload masks pass.
    usage.validate_dirty_plan(&[false, false, true, false]).expect("valid dirty");
    usage.validate_upload_plan(&desc, &[false, false, true, false]).expect("valid upload");

    // Lost update fails!
    let lost = usage.validate_dirty_plan(&[false, false, false, false]).expect_err("lost update");
    assert_eq!(lost[0].code, "E_LAYOUT_LOST_UPDATE");
    let lost_up = usage.validate_upload_plan(&desc, &[false, false, false, false]).expect_err("lost upload");
    assert_eq!(lost_up[0].code, "E_LAYOUT_LOST_UPDATE");

    // Uploading cold unused field fails!
    let wasted = usage.validate_upload_plan(&desc, &[false, false, true, true]).expect_err("cold upload");
    assert_eq!(wasted[0].code, "E_LAYOUT_UNUSED_UPLOAD");

    // Reading a field inside ColumnsPush must mark that field read (never falsely cold).
    let mut cb_push = cb.clone();
    let out_cols = cb_push.add_local("out_cols", Type::Columns(etid), false, sp());
    cb_push.blocks[0].stmts.push(Statement::ColumnsPush {
        columns: Place::local(out_cols),
        value: Operand::Copy(Place::local(p).deref().field(3)),
        span: sp(),
    });
    let push_usage = analyze_field_usage(&m, &Type::Struct(sid), &[&cb_push]);
    assert!(push_usage.fields[3].read, "ColumnsPush value read must keep field hot");
    assert!(!push_usage.cold_unused_fields().contains(&3));
}

#[test]
fn nonalias_range_facts_and_stable_slot_validation_are_conservative_and_exact() {
    let (mut m, sid, etid, _tid) = particle_module();
    m.narrow_fields.insert((sid, 2), 16);

    let mut f = Function::new("kernel", Type::Unit, sp());
    let a = f.add_param("a", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, true, sp());
    let b = f.add_param("b", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, true, sp());
    let cols = f.add_local("cols", Type::Columns(etid), false, sp());
    let _tbl = f.add_local("tbl", Type::Table(etid), false, sp());
    let part = f.add_local("part", Type::Struct(sid), false, sp());
    let masked = f.add_local("masked", Type::U32, false, sp());
    let idx = f.add_local("idx", Type::U32, false, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(masked),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::BitAnd,
            lhs: Operand::Const(ConstValue::U32(99)),
            rhs: Operand::Const(ConstValue::U32(0x3f)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(idx),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedRem,
            lhs: Operand::copy_local(masked),
            rhs: Operand::Const(ConstValue::U32(16)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(idx),
            rhs: Operand::Const(ConstValue::U32(16)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assert {
        cond: Operand::copy_local(cond),
        code: TrapCode::OutOfBounds,
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    let _ = (a, b, cols, part);

    let facts = derive_layout_facts(&m, &f);
    assert!(facts.nonalias.iter().any(|n| n.kind == NonaliasKind::DistinctLocalMut));
    assert!(facts.nonalias.iter().any(|n| n.kind == NonaliasKind::DistinctColumnBuffers));
    assert!(facts.ranges.iter().any(|r| r.subject == "masked" && r.min == 0 && r.max == 63 && r.origin == RangeOrigin::MaskBound));
    assert!(facts.ranges.iter().any(|r| r.subject == "idx" && r.min == 0 && r.max == 15 && r.proves_inbounds && r.origin == RangeOrigin::ModuloBound));
    assert!(facts.ranges.iter().any(|r| r.subject == "idx" && r.max == 15 && r.origin == RangeOrigin::AssertGuard));
    assert!(facts.ranges.iter().any(|r| r.subject == "part.life" && r.min == 0 && r.max == 65535 && r.origin == RangeOrigin::NarrowField));

    // Reassigning idx before Assert invalidates the stale cond_bounds entry.
    let mut f_reassigned = f.clone();
    let assert_pos = f_reassigned.blocks[0]
        .stmts
        .iter()
        .position(|s| matches!(s, Statement::Assert { .. }))
        .expect("assert");
    f_reassigned.blocks[0].stmts.insert(
        assert_pos,
        Statement::Assign {
            place: Place::local(idx),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(99))),
            span: sp(),
        },
    );
    let reassigned_facts = derive_layout_facts(&m, &f_reassigned);
    assert!(
        !reassigned_facts
            .ranges
            .iter()
            .any(|r| r.subject == "idx" && r.origin == RangeOrigin::AssertGuard),
        "reassigned idx must not inherit stale AssertGuard"
    );

    // Escaping borrow suppresses DistinctColumnBuffers!
    let mut f_esc = f.clone();
    let esc_ref = f_esc.add_local("esc", Type::Ref { mutable: false, inner: Box::new(Type::Columns(etid)) }, false, sp());
    f_esc.blocks[0].stmts.push(Statement::Assign {
        place: Place::local(esc_ref),
        rvalue: Rvalue::Borrow { mutable: false, place: Place::local(cols) },
        span: sp(),
    });
    let esc_facts = derive_layout_facts(&m, &f_esc);
    assert!(
        !esc_facts.nonalias.iter().any(|n| n.kind == NonaliasKind::DistinctColumnBuffers && n.lhs.starts_with("cols.")),
        "escaped columns local must not receive DistinctColumnBuffers"
    );

    // Tiled range facts (exact multiple vs non-multiple tail).
    let tiled = derive_tiled_range_facts(130, 64, 16, 8).expect("tiled ranges");
    let gx = tiled.iter().find(|r| r.subject == "global_x").expect("global_x");
    let gy = tiled.iter().find(|r| r.subject == "global_y").expect("global_y");
    assert!(!gx.proves_inbounds, "130 is not multiple of 16; tail guard required");
    assert!(gy.proves_inbounds, "64 is multiple of 8");

    // StableIndex invariants & stale-ID rejections.
    let srange = derive_stable_index_range_facts(10, 16, 12, 16);
    assert!(srange.iter().any(|r| r.subject == "live_handle.gen" && r.min == 1));
    assert_eq!(check_stable_slot(7, (7, 2, 3), 12, Some((3, 5, 1))), Ok(5));
    for bad in [
        (8, 2, 3), // wrong table
        (7, 2, 0), // gen == 0
        (7, 99, 3), // slot OOB
        (7, 2, 2), // stale gen
    ] {
        assert_eq!(check_stable_slot(7, bad, 12, Some((3, 5, 1))).expect_err("bad handle").code, "E_LAYOUT_STALE_ID");
    }
    assert_eq!(check_stable_slot(7, (7, 2, 3), 12, Some((3, 5, 2))).expect_err("exhausted slot").code, "E_LAYOUT_STALE_ID"); // exhausted
    assert_eq!(check_stable_slot(7, (7, 2, 3), 12, Some((3, 5, 0))).expect_err("dead slot").code, "E_LAYOUT_STALE_ID"); // dead

    // Graph nonalias & layout validation.
    let mut g = ComputeGraph::new("g02_graph");
    let b0 = BufferHandle::new(
        g.add_buffer(BufferDecl {
            id: BufferId(0),
            name: "in".into(),
            elem_ty: Type::I32,
            shape: BufferShape::Dense1D(8),
            layout: BufferLayoutKind::StableIndex,
            lifetime: BufferLifetime::Input,
            byte_capacity: None,
            span: sp(),
        }),
        0,
    );
    let b1 = BufferHandle::new(
        g.add_buffer(BufferDecl {
            id: BufferId(0),
            name: "out".into(),
            elem_ty: Type::I32,
            shape: BufferShape::Scalar,
            layout: BufferLayoutKind::Packed,
            lifetime: BufferLifetime::Output,
            byte_capacity: None,
            span: sp(),
        }),
        0,
    );
    g.mark_input(b0);
    g.mark_output(b1);
    g.add_node(GraphNode {
        id: NodeId(0),
        name: "red".into(),
        step: StepId(0),
        op: GraphOp::Reduce { input: b0, op: ScanReduceOp::Add, identity: BufferValue::I32(0) },
        inputs: vec![EdgeAccess::read(b0, sp())],
        outputs: vec![EdgeAccess::write(b1, sp())],
        after: vec![],
        shape: BufferShape::Scalar,
        layout: BufferLayoutKind::Packed,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Deterministic,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: sp(),
    });
    assert!(validate_compute_graph(&g, &m).is_ok());
    assert!(!derive_graph_nonalias_facts(&g).is_empty());
    assert_eq!(BufferLayoutKind::StableIndex.to_storage_layout_kind(), StorageLayoutKind::StableIndex);

    // Invalid tiled & stable-index scalar buffers fail graph validation.
    g.buffers[0].layout = BufferLayoutKind::Tiled { tile_x: 0, tile_y: 8 };
    g.buffers[1].layout = BufferLayoutKind::StableIndex;
    let errs = validate_compute_graph(&g, &m).expect_err("invalid layouts must fail");
    assert_eq!(errs.len(), 2, "{errs:?}");
    assert!(errs.iter().all(|e| e.code == "E_GRAPH_SHAPE"));
}
