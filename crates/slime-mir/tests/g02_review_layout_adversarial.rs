//! Independent blind adversarial tests for G02 (`slime-mir` layout descriptors,
//! external byte-stability, observability gating, nonalias/range facts, and
//! field-usage pruning).

use slime_mir::graph::{
    BufferDecl, BufferHandle, BufferId, BufferLayoutKind, BufferLifetime, BufferShape,
    ComputeGraph, EdgeAccess, FloatContract, GraphNode, GraphOp, NumericPolicy, OrderingPolicy,
    PurityContract, ScanReduceOp, StepId, TrapPolicy,
};
use slime_mir::{
    analyze_field_usage, check_external_layout_stability, check_stable_slot,
    compute_struct_layout, derive_graph_nonalias_facts, derive_layout_observability,
    derive_nonalias_facts, derive_range_facts, derive_stable_index_range_facts,
    derive_tiled_range_facts, describe_layout, type_size_align, validate_private_rep_change,
    AggregateKind, BasicBlock, BinOp, BlockId, ConstValue, EnumDef, EnumId,
    ExternFnDef, ExternFnId, FieldDef, Function, LayoutRule, LayoutVisibility, Module,
    NonaliasKind, Operand, Place, RangeOrigin, Rvalue, Span, Statement,
    StorageLayoutKind, StructDef, StructId, Terminator, TrapCode, Type, VariantDef,
};

fn sp() -> Span {
    Span::synthetic()
}

fn add_struct(m: &mut Module, name: &str, fields: Vec<(&str, Type)>, is_copy: bool) -> StructId {
    m.add_struct(StructDef {
        id: StructId(0),
        name: name.into(),
        fields: fields
            .into_iter()
            .map(|(n, ty)| FieldDef {
                name: n.into(),
                ty,
                default_value: None,
                span: sp(),
            })
            .collect(),
        is_copy,
        is_world: false,
        span: sp(),
    })
}

#[test]
fn control_layout_rules_overflow_and_invalid_inputs() {
    let mut m = Module::new("controls");
    // Mixed padding struct: { flag: bool, p: vec3, tail: f32 }
    let s = add_struct(
        &mut m,
        "Mixed",
        vec![("flag", Type::Bool), ("p", Type::Vec3), ("tail", Type::F32)],
        true,
    );
    let abi = compute_struct_layout(&m, s, LayoutRule::Abi).expect("abi layout");
    assert_eq!((abi.size, abi.align), (20, 4));
    assert_eq!(abi.fields[1].offset, 4);

    let s140 = compute_struct_layout(&m, s, LayoutRule::Std140).expect("std140 layout");
    assert_eq!((s140.size, s140.align), (32, 16));
    assert_eq!(s140.fields[1].offset, 16);
    assert_eq!(s140.fields[2].offset, 28);

    let s430 = compute_struct_layout(&m, s, LayoutRule::Std430).expect("std430 layout");
    assert_eq!((s430.size, s430.align), (32, 16));

    // Overflowing array and enum sizes must return None rather than wrap/panic.
    assert_eq!(
        type_size_align(&m, &Type::Array(Box::new(Type::Vec4), u32::MAX), LayoutRule::Abi),
        None
    );
    let huge_enum = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "Huge".into(),
        variants: vec![VariantDef {
            name: "Big".into(),
            payload: vec![Type::Array(Box::new(Type::U32), 1 << 29), Type::Array(Box::new(Type::U32), 1 << 29)],
            span: sp(),
        }],
        is_copy: true,
        span: sp(),
    });
    assert_eq!(type_size_align(&m, &Type::Enum(huge_enum), LayoutRule::Abi), None);

    // Zero tile dimensions rejected.
    let err = describe_layout(
        &m,
        "Mixed",
        &Type::Struct(s),
        StorageLayoutKind::Tiled { tile_x: 0, tile_y: 8, rule: LayoutRule::Std430 },
        LayoutVisibility::Private,
        None,
    )
    .expect_err("zero tile dim must fail");
    assert_eq!(err.code, "E_LAYOUT_INVALID");

    // Stable-index slot checks reject wrong table, gen 0, OOB, dead, exhausted, and mismatch.
    assert_eq!(check_stable_slot(7, (8, 0, 1), 4, Some((1, 0, 1))).expect_err("wrong table").code, "E_LAYOUT_STALE_ID");
    assert_eq!(check_stable_slot(7, (7, 0, 0), 4, Some((0, 0, 1))).expect_err("gen 0").code, "E_LAYOUT_STALE_ID");
    assert_eq!(check_stable_slot(7, (7, 4, 1), 4, Some((1, 0, 1))).expect_err("oob slot").code, "E_LAYOUT_STALE_ID");
    assert_eq!(check_stable_slot(7, (7, 1, 1), 4, None).expect_err("missing slot").code, "E_LAYOUT_STALE_ID");
    assert_eq!(check_stable_slot(7, (7, 1, 1), 4, Some((1, 0, 0))).expect_err("dead slot").code, "E_LAYOUT_STALE_ID");
    assert_eq!(check_stable_slot(7, (7, 1, u32::MAX), 4, Some((u32::MAX, 0, 2))).expect_err("exhausted slot").code, "E_LAYOUT_STALE_ID");
    assert_eq!(check_stable_slot(7, (7, 1, 2), 4, Some((3, 0, 1))).expect_err("gen mismatch").code, "E_LAYOUT_STALE_ID");
    assert_eq!(check_stable_slot(7, (7, 1, 2), 4, Some((2, 9, 1))), Ok(9));

    // Tiled non-multiple width marks global_x proves_inbounds = false.
    let tf = derive_tiled_range_facts(10, 8, 4, 4).expect("tiled");
    let gx = tf.iter().find(|f| f.subject == "global_x").expect("global_x");
    let gy = tf.iter().find(|f| f.subject == "global_y").expect("global_y");
    assert!(!gx.proves_inbounds);
    assert!(gy.proves_inbounds);

    // Stable-index range facts stay conservative when len > cap.
    let sf = derive_stable_index_range_facts(5, 4, 4, 4);
    assert!(!sf.iter().find(|f| f.subject == "len").expect("len fact").proves_inbounds);
}

#[test]
fn external_layout_stability_catches_field_type_drift() {
    // 1. Same name/offset/size/align, different scalar type (f32 -> i32).
    let mut m1 = Module::new("ext_f32");
    let s1 = add_struct(&mut m1, "Packet", vec![("val", Type::F32)], true);
    let mut m2 = Module::new("ext_i32");
    let s2 = add_struct(&mut m2, "Packet", vec![("val", Type::I32)], true);
    let d1 = describe_layout(
        &m1,
        "Packet",
        &Type::Struct(s1),
        StorageLayoutKind::Row { rule: LayoutRule::Std140 },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("describe layout");
    let d2 = describe_layout(
        &m2,
        "Packet",
        &Type::Struct(s2),
        StorageLayoutKind::Row { rule: LayoutRule::Std140 },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("describe layout");
    assert_ne!(
        d1.digest, d2.digest,
        "descriptor digest must distinguish f32 vs i32 field type"
    );
    let err = check_external_layout_stability(&d1, &d2)
        .expect_err("external stability must reject f32 -> i32 field type change");
    assert!(err.iter().any(|d| d.code == "E_LAYOUT_PADDING_DIFF"));
}

#[test]
fn external_layout_stability_catches_nested_padding_drift() {
    // 2. Nested struct reordered with identical outer size/align (internal padding shifted).
    let mut ma = Module::new("nested_a");
    let ia = add_struct(&mut ma, "Inner", vec![("a", Type::Bool), ("b", Type::F32)], true);
    let oa = add_struct(&mut ma, "Outer", vec![("inner", Type::Struct(ia)), ("tail", Type::F32)], true);
    let mut mb = Module::new("nested_b");
    let ib = add_struct(&mut mb, "Inner", vec![("a", Type::F32), ("b", Type::Bool)], true);
    let ob = add_struct(&mut mb, "Outer", vec![("inner", Type::Struct(ib)), ("tail", Type::F32)], true);
    let da = describe_layout(
        &ma,
        "Outer",
        &Type::Struct(oa),
        StorageLayoutKind::Row { rule: LayoutRule::Abi },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("describe layout");
    let db = describe_layout(
        &mb,
        "Outer",
        &Type::Struct(ob),
        StorageLayoutKind::Row { rule: LayoutRule::Abi },
        LayoutVisibility::ExternalAbi,
        None,
    )
    .expect("describe layout");
    assert!(
        da.padding_bytes >= 3 && db.padding_bytes >= 3 && da.padding_regions != db.padding_regions,
        "nested struct internal padding must not be hidden: da={da:?}, db={db:?}"
    );
    assert!(
        check_external_layout_stability(&da, &db).is_err(),
        "external stability must reject nested struct internal padding shift"
    );
}

#[test]
fn column_flattened_vecs_and_row_upload_accounting_match_layout_semantics() {
    let mut m = Module::new("cols_flat");
    let p = add_struct(&mut m, "Particle", vec![("pos", Type::Vec2), ("life", Type::F32)], true);
    let unflat = describe_layout(
        &m,
        "Particle",
        &Type::Struct(p),
        StorageLayoutKind::Column { flattened_vecs: false },
        LayoutVisibility::Private,
        None,
    )
    .expect("describe layout");
    let flat = describe_layout(
        &m,
        "Particle",
        &Type::Struct(p),
        StorageLayoutKind::Column { flattened_vecs: true },
        LayoutVisibility::Private,
        None,
    )
    .expect("describe layout");
    assert_eq!(unflat.fields.len(), 2);
    assert_eq!(
        flat.fields.len(),
        3,
        "Column {{ flattened_vecs: true }} must expand vec2 into 2 f32 columns, got {:?}",
        flat.fields
    );
}

#[test]
fn row_upload_accounting_matches_contiguous_stride() {
    let mut m = Module::new("row_upload");
    // Contiguous Row Std140 with padding: { a: f32, b: vec3 } => row_bytes = 32.
    let padded = add_struct(&mut m, "Padded", vec![("a", Type::F32), ("b", Type::Vec3)], true);
    let mut f = Function::new("touch_b", Type::Vec3, sp());
    let rp = f.add_param("r", Type::Struct(padded), false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(rp).field(1)),
        span: sp(),
    });
    let usage = analyze_field_usage(&m, &Type::Struct(padded), &[&f]);
    let row_desc = describe_layout(
        &m,
        "Padded",
        &Type::Struct(padded),
        StorageLayoutKind::Row { rule: LayoutRule::Std140 },
        LayoutVisibility::Private,
        Some(&usage),
    )
    .expect("describe layout");
    assert_eq!(row_desc.row_bytes, 32);
    assert_eq!(
        row_desc.steady_upload_bytes_per_row, 32,
        "contiguous Row buffer still transfers full 32 B row stride even when field `a` is unused"
    );
}

#[test]
fn observability_catches_field_borrows_dense_writes_and_handles_without_etid() {
    // 1. Taking `&s.x` (field borrow) observes struct address/layout!
    let mut m1 = Module::new("field_borrow");
    let s1 = add_struct(&mut m1, "Rec", vec![("x", Type::F32), ("y", Type::F32)], true);
    let mut f1 = Function::new("borrow_field", Type::Unit, sp());
    let loc = f1.add_local("r", Type::Struct(s1), true, sp());
    let rf = f1.add_local(
        "p",
        Type::Ref { mutable: true, inner: Box::new(Type::F32) },
        false,
        sp(),
    );
    let bb = f1.add_block();
    f1.entry_block = bb;
    f1.block_mut(bb).push(Statement::Assign {
        place: Place::local(rf),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(loc).field(0) },
        span: sp(),
    });
    f1.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m1.add_function(f1);
    let obs1 = derive_layout_observability(&m1, &Type::Struct(s1), None);
    assert!(
        obs1.address_observed && !obs1.can_change_private_rep(),
        "borrowing field `&r.x` must mark address_observed=true: {obs1:?}"
    );
}

#[test]
fn observability_catches_dense_writes_and_handles_without_etid() {
    // 2. TableSetAt / ColumnsSetAt observe dense ordering!
    let mut m2 = Module::new("dense_write");
    let s2 = add_struct(&mut m2, "Item", vec![("x", Type::I32)], true);
    let etid = m2.add_table_type("Item", Type::Struct(s2));
    let mut f2 = Function::new("set_at", Type::Unit, sp());
    let cols = f2.add_param("c", Type::Columns(etid), true, sp());
    let v = f2.add_param("v", Type::Struct(s2), false, sp());
    let bb = f2.add_block();
    f2.entry_block = bb;
    f2.block_mut(bb).push(Statement::ColumnsSetAt {
        columns: Place::local(cols),
        index: Operand::Const(ConstValue::U32(0)),
        value: Operand::copy_local(v),
        span: sp(),
    });
    f2.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m2.add_function(f2);
    let obs2 = derive_layout_observability(&m2, &Type::Struct(s2), Some(etid));
    assert!(
        obs2.ordering_observed && !obs2.can_change_private_rep(),
        "ColumnsSetAt must mark ordering_observed=true: {obs2:?}"
    );
}

#[test]
fn observability_catches_handles_without_etid() {
    // 3. Handle local observed even when caller passes elem_type_id = None.
    let mut m3 = Module::new("handle_no_etid");
    let s3 = add_struct(&mut m3, "Ent", vec![("hp", Type::I32)], true);
    let etid3 = m3.add_table_type("Ent", Type::Struct(s3));
    let tid3 = m3.add_table("ents", etid3);
    let mut f3 = Function::new("use_handle", Type::Unit, sp());
    let _h = f3.add_local("h", Type::Handle(tid3), false, sp());
    let bb = f3.add_block();
    f3.entry_block = bb;
    f3.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m3.add_function(f3);
    let obs3 = derive_layout_observability(&m3, &Type::Struct(s3), None);
    assert!(
        obs3.identity_observed && !obs3.can_change_private_rep(),
        "Handle local for table<Ent> must mark identity_observed=true even with elem_type_id=None: {obs3:?}"
    );

    // 4. Positive control: validate_private_rep_change rejects change when observed.
    let d_before = describe_layout(
        &m3,
        "Ent",
        &Type::Struct(s3),
        StorageLayoutKind::Row { rule: LayoutRule::Abi },
        LayoutVisibility::Private,
        None,
    )
    .expect("describe layout");
    let d_after = describe_layout(
        &m3,
        "Ent",
        &Type::Struct(s3),
        StorageLayoutKind::Column { flattened_vecs: false },
        LayoutVisibility::Private,
        None,
    )
    .expect("describe layout");
    let mut obs_addr = obs3.clone();
    obs_addr.address_observed = true;
    assert_eq!(
        validate_private_rep_change(&d_before, &d_after, &obs_addr).expect_err("obs rejected")[0].code,
        "E_LAYOUT_OBSERVABLE"
    );
}

#[test]
fn nonalias_facts_reject_indirect_extern_calls_and_aliased_locals() {
    let mut m = Module::new("nonalias_esc");
    let s = add_struct(&mut m, "P", vec![("x", Type::F32), ("y", Type::F32)], true);
    let etid = m.add_table_type("P", Type::Struct(s));
    let mut_ref = Type::Ref { mutable: true, inner: Box::new(Type::I32) };
    let sig = m.intern_sig(slime_mir::FuncSig { params: vec![mut_ref.clone(), mut_ref.clone()], ret: Type::Unit });
    let ext_id = m.add_extern_fn(ExternFnDef {
        id: ExternFnId(0),
        symbol: "c_alias".into(),
        library: None,
        params: vec![mut_ref.clone(), mut_ref.clone()],
        param_is_mut_ptr: vec![true, true],
        ret: Type::Unit,
    });
    let mut ext_fn = Function::new("c_alias_stub", Type::Unit, sp());
    ext_fn.extern_c = Some(ext_id);
    ext_fn.add_param("a", mut_ref.clone(), true, sp());
    ext_fn.add_param("b", mut_ref.clone(), true, sp());
    let ebb = ext_fn.add_block();
    ext_fn.entry_block = ebb;
    ext_fn.block_mut(ebb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    let _ext_fid = m.add_function(ext_fn);

    // Function takes an indirect function pointer `fp` and calls it with (a, b).
    let mut f = Function::new("indirect_call", Type::Unit, sp());
    let a = f.add_param("a", mut_ref.clone(), true, sp());
    let b = f.add_param("b", mut_ref.clone(), true, sp());
    let fp = f.add_param("fp", Type::Func(sig), false, sp());
    let c = f.add_param("c", Type::Columns(etid), true, sp());
    let c_alias = f.add_local("c_alias", Type::Columns(etid), true, sp());
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(c_alias),
        rvalue: Rvalue::Use(Operand::copy_local(c)),
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::copy_local(fp),
        args: vec![Operand::copy_local(a), Operand::copy_local(b)],
        dst: None,
        next: b1,
        span: sp(),
    });
    f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    let fid = m.add_function(f);

    let facts = derive_nonalias_facts(&m, &m.functions[fid.index()]);
    assert!(
        !facts.iter().any(|x| x.kind == NonaliasKind::DistinctLocalMut),
        "indirect call could invoke extern function; must not emit DistinctLocalMut unconditionally: {facts:?}"
    );
}

#[test]
fn nonalias_facts_reject_aliased_columns_local() {
    let mut m = Module::new("nonalias_col_alias");
    let s = add_struct(&mut m, "P", vec![("x", Type::F32), ("y", Type::F32)], true);
    let etid = m.add_table_type("P", Type::Struct(s));
    let mut f = Function::new("alias_cols", Type::Unit, sp());
    let c = f.add_param("c", Type::Columns(etid), true, sp());
    let c_alias = f.add_local("c_alias", Type::Columns(etid), true, sp());
    let b0 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(c_alias),
        rvalue: Rvalue::Use(Operand::copy_local(c)),
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    let fid = m.add_function(f);
    let facts = derive_nonalias_facts(&m, &m.functions[fid.index()]);
    assert!(
        !facts.iter().any(|x| x.kind == NonaliasKind::DistinctColumnBuffers && x.lhs.starts_with("c.")),
        "aliased columns local `c_alias = c` must not claim DistinctColumnBuffers blindly: {facts:?}"
    );

    // Graph nonalias check control: disjoint columns on same buffer allowed.
    let mut g = ComputeGraph::new("disjoint_cols");
    let b = g.add_buffer(BufferDecl {
        id: BufferId(0),
        name: "buf".into(),
        elem_ty: Type::Struct(s),
        shape: BufferShape::Dense1D(16),
        layout: BufferLayoutKind::SoA { fields: vec!["x".into(), "y".into()] },
        lifetime: BufferLifetime::Persistent,
        byte_capacity: None,
        span: sp(),
    });
    g.add_node(GraphNode {
        id: slime_mir::graph::NodeId(0),
        name: "n".into(),
        step: StepId(0),
        op: GraphOp::PrefixScan {
            input: BufferHandle::new(b, 0),
            op: ScanReduceOp::Add,
            exclusive: true,
            identity: slime_mir::graph::BufferValue::F32(0.0),
        },
        inputs: vec![EdgeAccess::read(BufferHandle::new(b, 0), sp()).with_column(0)],
        outputs: vec![EdgeAccess::write(BufferHandle::new(b, 0), sp()).with_column(1)],
        after: vec![],
        shape: BufferShape::Dense1D(16),
        layout: BufferLayoutKind::SoA { fields: vec!["x".into(), "y".into()] },
        numeric: NumericPolicy { float_contract: FloatContract::StrictIeee, ..Default::default() },
        ordering: OrderingPolicy::Deterministic,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: sp(),
    });
    assert_eq!(derive_graph_nonalias_facts(&g).len(), 1);
}

#[test]
fn range_facts_must_not_prove_inbounds_after_ref_mutation_reassignment_or_on_else_branch() {
    let m = Module::new("range_bugs");

    // 1. Mutate `i` through mutable borrow `p = &mut i` before `assert(cond)`.
    let mut f1 = Function::new("mut_through_ref", Type::Unit, sp());
    let i = f1.add_param("i", Type::U32, true, sp());
    let c = f1.add_local("c", Type::Bool, false, sp());
    let p = f1.add_local("p", Type::Ref { mutable: true, inner: Box::new(Type::U32) }, false, sp());
    let b0 = f1.add_block();
    f1.entry_block = b0;
    f1.block_mut(b0).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::U32(10)),
        },
        span: sp(),
    });
    f1.block_mut(b0).push(Statement::Assign {
        place: Place::local(p),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(i) },
        span: sp(),
    });
    f1.block_mut(b0).push(Statement::Assign {
        place: Place::local(p).deref(),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(999))),
        span: sp(),
    });
    f1.block_mut(b0).push(Statement::Assert { cond: Operand::copy_local(c), code: TrapCode::AssertFailed, span: sp() });
    f1.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    let rf1 = derive_range_facts(&m, &f1);
    assert!(
        !rf1.iter().any(|r| r.origin == RangeOrigin::AssertGuard && r.local == Some(i) && r.max == 9),
        "assert(c) after mutating `i` through `*p = 999` must NOT prove i <= 9: {rf1:?}"
    );
}

#[test]
fn range_facts_must_not_prove_inbounds_after_reassignment() {
    let m = Module::new("range_reassign");
    // 2. Reassign `x` after modulo bound: `x = y % 4u32; x = 1000u32;`.
    let mut f2 = Function::new("reassign_after_rem", Type::U32, sp());
    let y = f2.add_param("y", Type::U32, false, sp());
    let x = f2.add_local("x", Type::U32, true, sp());
    let b2 = f2.add_block();
    f2.entry_block = b2;
    f2.block_mut(b2).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedRem,
            lhs: Operand::copy_local(y),
            rhs: Operand::Const(ConstValue::U32(4)),
        },
        span: sp(),
    });
    f2.block_mut(b2).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1000))),
        span: sp(),
    });
    f2.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(x), span: sp() });
    let rf2 = derive_range_facts(&m, &f2);
    assert!(
        !rf2.iter().any(|r| r.origin == RangeOrigin::ModuloBound && r.proves_inbounds && r.local == Some(x)),
        "unscoped ModuloBound fact remains valid after reassigning x = 1000: {rf2:?}"
    );
}

#[test]
fn range_facts_narrow_signed_array_and_branch_scope() {
    let mut m = Module::new("range_narrow_branch");
    // 3. Narrow signed array field must NOT claim unsigned [0, 255] range!
    let s = add_struct(&mut m, "SignedArr", vec![("vals", Type::Array(Box::new(Type::I32), 4))], true);
    m.narrow_fields.insert((s, 0), 8);
    let mut f3 = Function::new("read_narrow_arr", Type::Unit, sp());
    let _p = f3.add_param("a", Type::Struct(s), false, sp());
    let b3 = f3.add_block();
    f3.entry_block = b3;
    f3.block_mut(b3).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    let rf3 = derive_range_facts(&m, &f3);
    if let Some(nf) = rf3.iter().find(|r| r.origin == RangeOrigin::NarrowField) {
        assert!(
            nf.min == -128 && nf.max == 127,
            "narrowed Array<I32, 4> element range must be signed [-128, 127], got [{}, {}]",
            nf.min,
            nf.max
        );
    }
}

#[test]
fn range_facts_branch_guard_must_be_scoped() {
    let m = Module::new("range_branch");
    // 4. BranchGuard with no block/edge scope claims i <= 9 even though else branch has i >= 10!
    let mut f4 = Function::new("branch_scope", Type::U32, sp());
    let idx = f4.add_param("idx", Type::U32, false, sp());
    let cond = f4.add_local("cond", Type::Bool, false, sp());
    let b0 = f4.add_block();
    let b_then = f4.add_block();
    let b_else = f4.add_block();
    f4.entry_block = b0;
    f4.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(idx),
            rhs: Operand::Const(ConstValue::U32(10)),
        },
        span: sp(),
    });
    f4.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_then,
        else_block: b_else,
        span: sp(),
    });
    f4.block_mut(b_then).set_term(Terminator::Return { value: Operand::copy_local(idx), span: sp() });
    f4.block_mut(b_else).set_term(Terminator::Return { value: Operand::copy_local(idx), span: sp() });
    let rf4 = derive_range_facts(&m, &f4);
    let bg = rf4
        .iter()
        .find(|r| r.origin == RangeOrigin::BranchGuard && r.subject == "idx")
        .expect("single-pred then_block should emit scoped BranchGuard");
    assert_eq!(bg.valid_block, Some(b_then), "BranchGuard must be scoped strictly to then_block");
    assert_ne!(bg.valid_block, Some(b_else), "BranchGuard must never apply to else_block");
    assert!(bg.proves_inbounds && bg.min == 0 && bg.max == 9);
}

#[test]
fn field_usage_marks_conditional_write_and_widens_on_escape_and_rejects_bad_plans() {
    let mut m = Module::new("usage_ctrl");
    let s = add_struct(
        &mut m,
        "Row",
        vec![("hot", Type::F32), ("read_only", Type::F32), ("cold", Type::F32)],
        true,
    );
    let mut cb = Function::new("cond_write_cold", Type::Bool, sp());
    let r = cb.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(s)) }, true, sp());
    let cond = cb.add_local("c", Type::Bool, false, sp());
    let b0 = cb.add_block();
    let b1 = cb.add_block();
    let b2 = cb.add_block();
    cb.entry_block = b0;
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::Copy(Place::local(r).deref().field(0)),
            rhs: Operand::Const(ConstValue::F32(0.0)),
        },
        span: sp(),
    });
    cb.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b1,
        else_block: b2,
        span: sp(),
    });
    cb.block_mut(b1).push(Statement::Assign {
        place: Place::local(r).deref().field(2),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(99.0))),
        span: sp(),
    });
    cb.block_mut(b1).set_term(Terminator::Goto(b2));
    cb.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(cond), span: sp() });
    let usage = analyze_field_usage(&m, &Type::Struct(s), &[&cb]);
    assert!(usage.fields[0].read && !usage.fields[0].written);
    assert!(!usage.fields[1].read && !usage.fields[1].written);
    assert!(usage.fields[2].written);
    assert_eq!(
        usage.validate_dirty_plan(&[false, false, false]).expect_err("lost update")[0].code,
        "E_LAYOUT_LOST_UPDATE"
    );
    let desc = describe_layout(
        &m,
        "Row",
        &Type::Struct(s),
        StorageLayoutKind::Column { flattened_vecs: false },
        LayoutVisibility::Private,
        Some(&usage),
    )
    .expect("describe layout");
    assert_eq!(
        usage.validate_upload_plan(&desc, &[true, true, true]).expect_err("cold upload")[0].code,
        "E_LAYOUT_UNUSED_UPLOAD"
    );
    assert_eq!(
        usage.validate_upload_plan(&desc, &[true, false, false]).expect_err("omitted active")[0].code,
        "E_LAYOUT_LOST_UPDATE"
    );
    assert!(usage.validate_upload_plan(&desc, &[true, false, true]).is_ok());
    let _ = (AggregateKind::Struct(s), BasicBlock { id: BlockId(0), stmts: vec![], terminator: Terminator::Unreachable { span: sp() } });
}
