#[test]
fn diff_table_ops_extended_and_callback_hot_swap() {
    let mut m = Module::new("table_ext");
    let item_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Item".into(),
        fields: vec![FieldDef {
            name: "v".into(),
            ty: Type::I32,
            span: sp(0, 1),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let etid = m.add_table_type("Item", Type::Struct(item_id));
    let tid = m.add_table("items", etid);

    // retain callback factory: add `delta` to item.v, keep if item.v > 0
    let make_retain = |delta: i32| {
        let mut cb = Function::new("retain_cb", Type::Bool, sp(0, 1));
        cb.is_no_alloc = true;
        let p = cb.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::Struct(item_id)) }, true, sp(0, 1));
        let cur = cb.add_local("cur", Type::I32, false, sp(0, 1));
        let nxt = cb.add_local("nxt", Type::I32, false, sp(0, 1));
        let keep = cb.add_local("keep", Type::Bool, false, sp(0, 1));
        let b0 = cb.add_block();
        cb.block_mut(b0).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref().field(0))), span: sp(0, 1) });
        cb.block_mut(b0).push(Statement::Assign { place: Place::local(nxt), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::I32(delta)) }, span: sp(0, 1) });
        cb.block_mut(b0).push(Statement::Assign { place: Place::local(p).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(nxt)), span: sp(0, 1) });
        cb.block_mut(b0).push(Statement::Assign { place: Place::local(keep), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(nxt), rhs: Operand::Const(ConstValue::I32(0)) }, span: sp(0, 1) });
        cb.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(keep), span: sp(0, 1) });
        cb
    };
    let retain_id = m.add_function(make_retain(1));

    // for_each_pair_mut callback: a.v += 1; b.v += 2
    let mut fep = Function::new("pair_all_cb", Type::Unit, sp(0, 1));
    fep.is_no_alloc = true;
    let pa = fep.add_param("a", Type::Ref { mutable: true, inner: Box::new(Type::Struct(item_id)) }, true, sp(0, 1));
    let pb = fep.add_param("b", Type::Ref { mutable: true, inner: Box::new(Type::Struct(item_id)) }, true, sp(0, 1));
    let av = fep.add_local("av", Type::I32, false, sp(0, 1));
    let bv = fep.add_local("bv", Type::I32, false, sp(0, 1));
    let b0 = fep.add_block();
    fep.block_mut(b0).push(Statement::Assign { place: Place::local(av), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Copy(Place::local(pa).deref().field(0)), rhs: Operand::Const(ConstValue::I32(1)) }, span: sp(0, 1) });
    fep.block_mut(b0).push(Statement::Assign { place: Place::local(pa).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(av)), span: sp(0, 1) });
    fep.block_mut(b0).push(Statement::Assign { place: Place::local(bv), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Copy(Place::local(pb).deref().field(0)), rhs: Operand::Const(ConstValue::I32(2)) }, span: sp(0, 1) });
    fep.block_mut(b0).push(Statement::Assign { place: Place::local(pb).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(bv)), span: sp(0, 1) });
    fep.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    let fep_id = m.add_function(fep);

    // exercise reserve, insert, swap_remove, handle_at, set_at, for_each_pair_mut, TableGetMut + TableSet coherence, retain_mut
    let mut run = Function::new("run_table_ext", Type::Tuple(vec![Type::U32, Type::I32, Type::I32, Type::Bool]), sp(0, 1));
    let tbl = run.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let it = run.add_local("it", Type::Struct(item_id), false, sp(0, 1));
    let h0 = run.add_local("h0", Type::Handle(tid), false, sp(0, 1));
    let h1 = run.add_local("h1", Type::Handle(tid), false, sp(0, 1));
    let h2 = run.add_local("h2", Type::Handle(tid), false, sp(0, 1));
    let h_at = run.add_local("h_at", Type::Handle(tid), false, sp(0, 1));
    let rmut = run.add_local("rmut", Type::Ref { mutable: true, inner: Box::new(Type::Struct(item_id)) }, false, sp(0, 1));
    let rm_ok = run.add_local("rm_ok", Type::Bool, false, sp(0, 1));
    let len = run.add_local("len", Type::U32, false, sp(0, 1));
    let g0 = run.add_local("g0", Type::Struct(item_id), false, sp(0, 1));
    let g1 = run.add_local("g1", Type::Struct(item_id), false, sp(0, 1));
    let out = run.add_local("out", Type::Tuple(vec![Type::U32, Type::I32, Type::I32, Type::Bool]), false, sp(0, 1));
    let b0 = run.add_block();

    run.block_mut(b0).push(Statement::Assign { place: Place::local(tbl), rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(0)) }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::TableReserve { table: Place::local(tbl), additional: Operand::Const(ConstValue::U32(4)), span: sp(0, 1) });
    for (hl, v) in [(h0, 10), (h1, 20), (h2, 30)] {
        run.block_mut(b0).push(Statement::Assign { place: Place::local(it), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(item_id), operands: vec![Operand::Const(ConstValue::I32(v))] }, span: sp(0, 1) });
        run.block_mut(b0).push(Statement::Assign { place: Place::local(hl), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::copy_local(it) }, span: sp(0, 1) });
    }
    // Mutate h0 via TableGetMut, then explicitly overwrite h0 with TableSet (coherence regression!)
    run.block_mut(b0).push(Statement::Assign { place: Place::local(rmut), rvalue: Rvalue::TableGetMut { table: Place::local(tbl), handle: Operand::copy_local(h0) }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(rmut).deref().field(0), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(999))), span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(it), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(item_id), operands: vec![Operand::Const(ConstValue::I32(5))] }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::TableSet { table: Place::local(tbl), handle: Operand::copy_local(h0), value: Operand::copy_local(it), span: sp(0, 1) });
    // swap_remove middle element (h1 -> replaced by h2)
    run.block_mut(b0).push(Statement::TableSwapRemove { table: Place::local(tbl), handle: Operand::copy_local(h1), dst: Some(Place::local(rm_ok)), span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(h_at), rvalue: Rvalue::TableHandleAt { table: Place::local(tbl), dense_index: Operand::Const(ConstValue::U32(1)) }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(it), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(item_id), operands: vec![Operand::Const(ConstValue::I32(40))] }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::TableSetAt { table: Place::local(tbl), dense_index: Operand::Const(ConstValue::U32(1)), value: Operand::copy_local(it), span: sp(0, 1) });
    run.block_mut(b0).push(Statement::TableForEachPairMut { table: Place::local(tbl), callback: fep_id, extra_args: vec![], span: sp(0, 1) });
    run.block_mut(b0).push(Statement::TableRetainMut { table: Place::local(tbl), callback: retain_id, extra_args: vec![], span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::Len(Place::local(tbl)), span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(g0), rvalue: Rvalue::TableGet { table: Place::local(tbl), handle: Operand::copy_local(h0) }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(g1), rvalue: Rvalue::TableGet { table: Place::local(tbl), handle: Operand::copy_local(h_at) }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![
                Operand::copy_local(len),
                Operand::Copy(Place::local(g0).field(0)),
                Operand::Copy(Place::local(g1).field(0)),
                Operand::copy_local(rm_ok),
            ],
        },
        span: sp(0, 1),
    });
    run.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(run);

    let mut jit = LiveSession::new(m.clone(), JitOptions {
        verify_mode: VerifyMode::Full,
        ..Default::default()
    })
    .unwrap();
    assert_diff(&m, &mut jit, "run_table_ext", vec![]);

    // Hot-swap the TableRetainMut callback (`+1` -> `+100`) and verify immediately!
    let mut new_cb = make_retain(100);
    new_cb.id = retain_id;
    let mut probe = support::Probe::new();
    let start = probe.read();
    let rep = jit.hot_swap_function(new_cb).unwrap();
    let scheduling = probe.between(start);
    let after = jit.call_by_name("run_table_ext", vec![]).unwrap();
    // h0: 5 + 1 (pair) + 100 (swapped retain) = 106; h2(at 1): 40 + 2 (pair) + 100 (swapped retain) = 142
    assert_eq!(after, Value::Tuple(vec![Value::U32(2), Value::I32(106), Value::I32(142), Value::Bool(true)]));

    // Transactional reject under VerifyMode::Full: @no_alloc violation in candidate callback!
    let mut bad_no_alloc = Function::new("retain_cb", Type::Bool, sp(0, 1));
    bad_no_alloc.id = retain_id;
    bad_no_alloc.is_no_alloc = true;
    bad_no_alloc.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::Struct(item_id)) }, true, sp(0, 1));
    let _tmp_alloc = bad_no_alloc.add_local("a", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp(0, 1));
    let bb = bad_no_alloc.add_block();
    bad_no_alloc.block_mut(bb).push(Statement::Assign {
        place: Place::local(_tmp_alloc),
        rvalue: Rvalue::Alloc { ty: Type::I32, count: Operand::Const(ConstValue::U32(1)) },
        span: sp(0, 1),
    });
    bad_no_alloc.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span: sp(0, 1) });
    assert!(matches!(jit.hot_swap_function(bad_no_alloc), Err(CraneliftError::Verify(_))));
    assert_eq!(jit.call_by_name("run_table_ext", vec![]).unwrap(), after);
    support::report_swap(&rep, scheduling);
    if std::env::var_os("SLIME_ENFORCE_TIMING").as_deref() != Some("0".as_ref()) {
        assert!(rep.total_time < Duration::from_millis(20), "callback swap too slow: {:?}", rep.total_time);
    }
}

#[test]
fn diff_host_table_arg_nested_struct_and_aligned_alloc() {
    let mut m = Module::new("host_tbl_reg");
    let row_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Row".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::F64, span: sp(0, 1), default_value: Some(ConstValue::F64(1.5)) },
            FieldDef { name: "n".into(), ty: Type::I32, span: sp(0, 1), default_value: Some(ConstValue::I32(3)) },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let etid = m.add_table_type("Row", Type::Struct(row_id));
    let tid = m.add_table("rows", etid);
    let wrap_id = m.add_struct(StructDef {
        id: StructId(1),
        name: "Wrap".into(),
        fields: vec![
            FieldDef { name: "tbl".into(), ty: Type::Table(etid), span: sp(0, 1), default_value: None },
            FieldDef { name: "bias".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
        ],
        is_copy: false,
        is_world: false,
        span: sp(0, 1),
    });

    // host_direct(tbl: table<Row>) -> i32: insert one row, read back row 0.n + len
    let mut hd = Function::new("host_direct", Type::I32, sp(0, 1));
    let pt = hd.add_param("tbl", Type::Table(etid), true, sp(0, 1));
    let r = hd.add_local("r", Type::Struct(row_id), false, sp(0, 1));
    let h = hd.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let g = hd.add_local("g", Type::Struct(row_id), false, sp(0, 1));
    let len = hd.add_local("len", Type::U32, false, sp(0, 1));
    let li = hd.add_local("li", Type::I32, false, sp(0, 1));
    let out = hd.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = hd.add_block();
    hd.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(row_id),
            operands: vec![Operand::Const(ConstValue::F64(9.25)), Operand::Const(ConstValue::I32(11))],
        },
        span: sp(0, 1),
    });
    hd.block_mut(b0).push(Statement::Assign { place: Place::local(h), rvalue: Rvalue::TableInsert { table: Place::local(pt), value: Operand::copy_local(r) }, span: sp(0, 1) });
    hd.block_mut(b0).push(Statement::Assign { place: Place::local(g), rvalue: Rvalue::TableGet { table: Place::local(pt), handle: Operand::copy_local(h) }, span: sp(0, 1) });
    hd.block_mut(b0).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::TableLen { table: Place::local(pt) }, span: sp(0, 1) });
    hd.block_mut(b0).push(Statement::Assign { place: Place::local(li), rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(len) }, span: sp(0, 1) });
    hd.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Copy(Place::local(g).field(1)), rhs: Operand::copy_local(li) }, span: sp(0, 1) });
    hd.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(hd);

    // host_nested(w: Wrap) -> i32: read row 0.n + bias, then drop nested w.tbl explicitly
    let mut hn = Function::new("host_nested", Type::I32, sp(0, 1));
    let pw = hn.add_param("w", Type::Struct(wrap_id), true, sp(0, 1));
    let row = hn.add_local("row", Type::Struct(row_id), false, sp(0, 1));
    let out = hn.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = hn.add_block();
    hn.block_mut(b0).push(Statement::Assign { place: Place::local(row), rvalue: Rvalue::TableGetAt { table: Place::local(pw).field(0), dense_index: Operand::Const(ConstValue::U32(0)) }, span: sp(0, 1) });
    hn.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Copy(Place::local(row).field(1)), rhs: Operand::Copy(Place::local(pw).field(1)) }, span: sp(0, 1) });
    hn.block_mut(b0).push(Statement::Drop { place: Place::local(pw).field(0), span: sp(0, 1) });
    hn.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(hn);

    // aligned_heap_f64() -> f64: allocates Row on heap (8-byte aligned f64 field) and reads/writes it
    let mut ah = Function::new("aligned_heap_f64", Type::F64, sp(0, 1));
    let p = ah.add_local("p", Type::Ref { mutable: true, inner: Box::new(Type::Struct(row_id)) }, false, sp(0, 1));
    let cur = ah.add_local("cur", Type::F64, false, sp(0, 1));
    let nxt = ah.add_local("nxt", Type::F64, false, sp(0, 1));
    let b0 = ah.add_block();
    ah.block_mut(b0).push(Statement::Assign { place: Place::local(p), rvalue: Rvalue::Alloc { ty: Type::Struct(row_id), count: Operand::Const(ConstValue::U32(1)) }, span: sp(0, 1) });
    ah.block_mut(b0).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref().field(0))), span: sp(0, 1) });
    ah.block_mut(b0).push(Statement::Assign { place: Place::local(nxt), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::F64(4.25)) }, span: sp(0, 1) });
    ah.block_mut(b0).push(Statement::Assign { place: Place::local(p).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(nxt)), span: sp(0, 1) });
    ah.block_mut(b0).push(Statement::Drop { place: Place::local(p), span: sp(0, 1) });
    ah.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(nxt), span: sp(0, 1) });
    m.add_function(ah);

    let mut tbl = slime_vm::TableInstance::new(tid.0, Some(row_id), m.soa_columns_for(&Type::Struct(row_id)), 4);
    let _ = tbl.insert(Value::Struct { id: row_id, fields: vec![Value::F64(2.5), Value::I32(20)] }).unwrap();

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).unwrap();
    assert_diff(&m, &mut jit, "host_direct", vec![Value::Table(tbl.clone())]);
    assert_diff(
        &m,
        &mut jit,
        "host_nested",
        vec![Value::Struct {
            id: wrap_id,
            fields: vec![Value::Table(tbl), Value::I32(7)],
        }],
    );
    assert_eq!(jit.drop_count(), 1);
    assert_eq!(jit.free_count(), 1);
    assert_diff(&m, &mut jit, "aligned_heap_f64", vec![]);
    assert_eq!(jit.drop_count(), 2);
}

#[test]
fn diff_callback_trap_preserves_inner_span_and_depth_span() {
    let mut m = Module::new("span_reg");
    let etid = m.add_table_type("I32", Type::I32);
    let tid = m.add_table("nums", etid);

    let inner_span = sp(111, 222);
    let outer_span = sp(333, 444);
    let fn_span = sp(55, 66);

    let mut cb = Function::new("trap_cb", Type::Bool, fn_span);
    let _p = cb.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, true, sp(0, 1));
    let _tmp = cb.add_local("t", Type::I32, false, sp(0, 1));
    let b0 = cb.add_block();
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(_tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Const(ConstValue::I32(i32::MAX)),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: inner_span,
    });
    cb.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span: inner_span });
    let cb_id = m.add_function(cb);

    let mut caller = Function::new("run_retain", Type::Unit, sp(1, 2));
    let tbl = caller.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let _h = caller.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let b0 = caller.add_block();
    caller.block_mut(b0).push(Statement::Assign { place: Place::local(tbl), rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) }, span: sp(0, 1) });
    caller.block_mut(b0).push(Statement::Assign { place: Place::local(_h), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::I32(1)) }, span: sp(0, 1) });
    caller.block_mut(b0).push(Statement::TableRetainMut { table: Place::local(tbl), callback: cb_id, extra_args: vec![], span: outer_span });
    caller.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    m.add_function(caller);

    let mut rec = Function::new("recurse", Type::Unit, fn_span);
    let b0 = rec.add_block();
    let b1 = rec.add_block();
    rec.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(FuncId(2)), args: vec![], dst: None, next: b1, span: sp(7, 8) });
    rec.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(7, 8) });
    m.add_function(rec);

    let mut jit = LiveSession::new(m, JitOptions { max_call_depth: 8, ..Default::default() }).unwrap();
    match jit.call_by_name("run_retain", vec![]) {
        Err(CraneliftError::Trap { code, span, .. }) => {
            assert_eq!(code, TrapCode::IntegerOverflow);
            assert_eq!(span, inner_span, "outer retain_mut overwrote inner callback trap span!");
        }
        other => panic!("expected IntegerOverflow trap, got {:?}", other),
    }
    match jit.call_by_name("recurse", vec![]) {
        Err(CraneliftError::Trap { code, span, .. }) => {
            assert_eq!(code, TrapCode::OutOfMemory);
            assert_eq!(span, fn_span, "max_call_depth trap must record function span!");
        }
        other => panic!("expected OutOfMemory trap, got {:?}", other),
    }
}

#[test]
fn diff_struct_containing_enum_containing_table_move_and_drop() {
    let mut m = Module::new("nested_enum_tbl_drop");
    let etid = m.add_table_type("I32", Type::I32);
    let tid = m.add_table("nums", etid);
    let maybe_id = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "MaybeTbl".into(),
        variants: vec![
            VariantDef { name: "Empty".into(), payload: vec![], span: sp(0, 1) },
            VariantDef { name: "Full".into(), payload: vec![Type::Table(etid)], span: sp(0, 1) },
        ],
        is_copy: false,
        span: sp(0, 1),
    });
    let holder_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Holder".into(),
        fields: vec![
            FieldDef { name: "inner".into(), ty: Type::Enum(maybe_id), span: sp(0, 1), default_value: None },
            FieldDef { name: "bias".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
        ],
        is_copy: false,
        is_world: false,
        span: sp(0, 1),
    });

    // Build Holder{Full(tbl), 9}, move Holder into h2, drop moved-from h1 (must be no-op),
    // read row 0 + bias from h2, drop h2 (must drop exactly once), also test Tuple([Empty]) drop.
    let mut f = Function::new("move_and_drop_nested", Type::I32, sp(0, 1));
    let tbl = f.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let _h = f.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let en = f.add_local("en", Type::Enum(maybe_id), true, sp(0, 1));
    let h1 = f.add_local("h1", Type::Struct(holder_id), true, sp(0, 1));
    let h2 = f.add_local("h2", Type::Struct(holder_id), true, sp(0, 1));
    let tup = f.add_local("tup", Type::Tuple(vec![Type::Struct(holder_id)]), true, sp(0, 1));
    let empty_en = f.add_local("empty_en", Type::Enum(maybe_id), false, sp(0, 1));
    let empty_h = f.add_local("empty_h", Type::Struct(holder_id), false, sp(0, 1));
    let v = f.add_local("v", Type::I32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(_h),
        rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::I32(42)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(en),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: maybe_id, variant: 1 },
            operands: vec![Operand::move_local(tbl)],
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(h1),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(holder_id),
            operands: vec![Operand::move_local(en), Operand::Const(ConstValue::I32(9))],
        },
        span: sp(0, 1),
    });
    // Move h1 -> h2 -> tup.0; dropping h1 and h2 must NOT drop the live table!
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(h2),
        rvalue: Rvalue::Use(Operand::move_local(h1)),
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Drop { place: Place::local(h1), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tup),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::move_local(h2)],
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Drop { place: Place::local(h2), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::TableGetAt {
            table: Place::local(tup).field(0).field(0).downcast(1).field(0),
            dense_index: Operand::Const(ConstValue::U32(0)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(v),
            rhs: Operand::Copy(Place::local(tup).field(0).field(1)),
        },
        span: sp(0, 1),
    });
    // Drop live Tuple(Holder(MaybeTbl::Full(Table))) -> exactly 1 drop/free.
    f.block_mut(b0).push(Statement::Drop { place: Place::local(tup), span: sp(0, 1) });
    // Also drop Holder(MaybeTbl::Empty) -> must remain 1 drop/free.
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(empty_en),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: maybe_id, variant: 0 },
            operands: vec![],
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(empty_h),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(holder_id),
            operands: vec![Operand::move_local(empty_en), Operand::Const(ConstValue::I32(0))],
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Drop { place: Place::local(empty_h), span: sp(0, 1) });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(f);

    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).unwrap();
    let mut vm_caps = NullCapabilities;
    let mut jit_caps = NullCapabilities;
    assert_diff_with_caps(&mut vm, &mut jit, "move_and_drop_nested", vec![], &mut vm_caps, &mut jit_caps);
    assert_eq!(jit.drop_count(), 1);
    assert_eq!(jit.free_count(), 1);
    assert_eq!(vm.drop_count, jit.drop_count());
    assert_eq!(vm.free_count, jit.free_count());
}

#[test]
fn diff_table_try_insert_no_alloc_and_reuse() {
    let mut m = Module::new("try_insert_diff");
    let etid = m.add_table_type("I32", Type::I32);
    let tid = m.add_table("items", etid);
    let err_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "CapErr".into(),
        fields: vec![FieldDef {
            name: "code".into(),
            ty: Type::I32,
            span: sp(0, 1),
            default_value: Some(ConstValue::I32(7)),
        }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let res_eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "InsertResult".into(),
        variants: vec![
            VariantDef { name: "Ok".into(), payload: vec![Type::Handle(tid)], span: sp(0, 1) },
            VariantDef { name: "Err".into(), payload: vec![Type::Struct(err_sid)], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });

    // @no_alloc helper using TableTryInsert
    let mut helper = Function::new("try_push", Type::Enum(res_eid), sp(0, 1));
    helper.is_no_alloc = true;
    let tbl_ref = helper.add_param("t", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, true, sp(0, 1));
    let val = helper.add_param("v", Type::I32, false, sp(0, 1));
    let out = helper.add_local("out", Type::Enum(res_eid), false, sp(0, 1));
    let b0 = helper.add_block();
    helper.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::TableTryInsert {
            table: Place::local(tbl_ref).deref(),
            value: Operand::copy_local(val),
            result_enum: res_eid,
        },
        span: sp(0, 1),
    });
    helper.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    let helper_id = m.add_function(helper);

    // Driver: cap=2, try_push(10)=Ok, try_push(20)=Ok, try_push(30)=Err(CapErr{7}), remove(h0), try_push(40)=Ok(gen=2)
    let mut driver = Function::new("run_try_insert", Type::Tuple(vec![Type::U32, Type::U32, Type::U32, Type::I32, Type::U32, Type::I32]), sp(0, 1));
    let tbl = driver.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let rref = driver.add_local("rref", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, false, sp(0, 1));
    let r0 = driver.add_local("r0", Type::Enum(res_eid), false, sp(0, 1));
    let r1 = driver.add_local("r1", Type::Enum(res_eid), false, sp(0, 1));
    let r2 = driver.add_local("r2", Type::Enum(res_eid), false, sp(0, 1));
    let r3 = driver.add_local("r3", Type::Enum(res_eid), false, sp(0, 1));
    let t0 = driver.add_local("t0", Type::U32, false, sp(0, 1));
    let t1 = driver.add_local("t1", Type::U32, false, sp(0, 1));
    let t2 = driver.add_local("t2", Type::U32, false, sp(0, 1));
    let err_code = driver.add_local("ec", Type::I32, false, sp(0, 1));
    let t3 = driver.add_local("t3", Type::U32, false, sp(0, 1));
    let h0 = driver.add_local("h0", Type::Handle(tid), false, sp(0, 1));
    let h3 = driver.add_local("h3", Type::Handle(tid), false, sp(0, 1));
    let rm = driver.add_local("rm", Type::Bool, false, sp(0, 1));
    let v3 = driver.add_local("v3", Type::I32, false, sp(0, 1));
    let out = driver.add_local("out", Type::Tuple(vec![Type::U32, Type::U32, Type::U32, Type::I32, Type::U32, Type::I32]), false, sp(0, 1));

    let b0 = driver.add_block();
    let b1 = driver.add_block();
    let b2 = driver.add_block();
    let b3 = driver.add_block();
    let b4 = driver.add_block();

    driver.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) },
        span: sp(0, 1),
    });
    driver.block_mut(b0).push(Statement::Assign {
        place: Place::local(rref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    driver.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(rref), Operand::Const(ConstValue::I32(10))],
        dst: Some(Place::local(r0)),
        next: b1,
        span: sp(0, 1),
    });
    driver.block_mut(b1).push(Statement::Assign {
        place: Place::local(rref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    driver.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(rref), Operand::Const(ConstValue::I32(20))],
        dst: Some(Place::local(r1)),
        next: b2,
        span: sp(0, 1),
    });
    driver.block_mut(b2).push(Statement::Assign {
        place: Place::local(rref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    driver.block_mut(b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(rref), Operand::Const(ConstValue::I32(30))],
        dst: Some(Place::local(r2)),
        next: b3,
        span: sp(0, 1),
    });
    driver.block_mut(b3).push(Statement::Assign {
        place: Place::local(h0),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(r0).downcast(0).field(0))),
        span: sp(0, 1),
    });
    driver.block_mut(b3).push(Statement::TableRemove {
        table: Place::local(tbl),
        handle: Operand::copy_local(h0),
        dst: Some(Place::local(rm)),
        span: sp(0, 1),
    });
    driver.block_mut(b3).push(Statement::Assign {
        place: Place::local(rref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    driver.block_mut(b3).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(rref), Operand::Const(ConstValue::I32(40))],
        dst: Some(Place::local(r3)),
        next: b4,
        span: sp(0, 1),
    });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(t0), rvalue: Rvalue::EnumTag(Place::local(r0)), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(t1), rvalue: Rvalue::EnumTag(Place::local(r1)), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(t2), rvalue: Rvalue::EnumTag(Place::local(r2)), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(err_code), rvalue: Rvalue::Use(Operand::Copy(Place::local(r2).downcast(1).field(0).field(0))), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(t3), rvalue: Rvalue::EnumTag(Place::local(r3)), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(h3), rvalue: Rvalue::Use(Operand::Copy(Place::local(r3).downcast(0).field(0))), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(v3), rvalue: Rvalue::TableGet { table: Place::local(tbl), handle: Operand::copy_local(h3) }, span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![
                Operand::copy_local(t0),
                Operand::copy_local(t1),
                Operand::copy_local(t2),
                Operand::copy_local(err_code),
                Operand::copy_local(t3),
                Operand::copy_local(v3),
            ],
        },
        span: sp(0, 1),
    });
    driver.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(driver);

    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions {
        verify_mode: VerifyMode::Full,
        ..Default::default()
    })
    .unwrap();
    let mut vm_caps = NullCapabilities;
    let mut jit_caps = NullCapabilities;
    assert_diff_with_caps(&mut vm, &mut jit, "run_try_insert", vec![], &mut vm_caps, &mut jit_caps);
    // Only the initial TableNew(cap=2) allocates; try_insert never grows.
    assert_eq!(vm.alloc_count, 1);
    assert_eq!(jit.alloc_count(), 1);
}

#[test]
fn ticket02_native_64bit_slice_abi_c11_and_vm_parity() {
    use std::process::Command;

    assert_eq!(NATIVE_SLICE_SIZE, 16);
    assert_eq!(NATIVE_SLICE_ALIGN, 8);
    assert_eq!(NATIVE_SLICE_PTR_OFF, 0);
    assert_eq!(NATIVE_SLICE_LEN_OFF, 8);

    // 1. Verify byte-for-byte layout agreement with C11 (clang) for Slice and nested BufView.
    let mut layout_mod = Module::new("slice_abi_c11");
    let slice_f32 = Type::Slice {
        mutable: false,
        elem: Box::new(Type::F32),
    };
    let view_sid = layout_mod.add_struct(StructDef {
        id: StructId(0),
        name: "BufView".into(),
        fields: vec![
            FieldDef { name: "tag".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
            FieldDef { name: "data".into(), ty: slice_f32.clone(), span: sp(0, 1), default_value: None },
            FieldDef { name: "tail".into(), ty: Type::U64, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let (sl_sz, sl_al) = slime_cranelift::layout::type_size_align_abi(&layout_mod, &slice_f32).unwrap();
    assert_eq!((sl_sz, sl_al), (16, 8));
    let view_layout = compute_struct_layout(&layout_mod, view_sid, LayoutRule::Abi).unwrap();
    assert_eq!((view_layout.size, view_layout.align), (32, 8));
    assert_eq!(view_layout.fields[0].offset, 0);
    assert_eq!(view_layout.fields[1].offset, 8);
    assert_eq!(view_layout.fields[2].offset, 24);

    let c_probe = format!(
        r#"#include <stddef.h>
#include <stdint.h>
#include <stdalign.h>
struct SliceF32 {{ const float* ptr; uint64_t len; }};
struct BufView {{ int32_t tag; struct SliceF32 data; uint64_t tail; }};
_Static_assert(sizeof(struct SliceF32) == {sl_sz}, "slice size");
_Static_assert(alignof(struct SliceF32) == {sl_al}, "slice align");
_Static_assert(offsetof(struct SliceF32, ptr) == {p_off}, "slice ptr offset");
_Static_assert(offsetof(struct SliceF32, len) == {l_off}, "slice len offset");
_Static_assert(sizeof(struct BufView) == {v_sz}, "view size");
_Static_assert(alignof(struct BufView) == {v_al}, "view align");
_Static_assert(offsetof(struct BufView, tag) == {f0}, "tag offset");
_Static_assert(offsetof(struct BufView, data) == {f1}, "data offset");
_Static_assert(offsetof(struct BufView, tail) == {f2}, "tail offset");
int main(void) {{ return 0; }}
"#,
        sl_sz = sl_sz,
        sl_al = sl_al,
        p_off = NATIVE_SLICE_PTR_OFF,
        l_off = NATIVE_SLICE_LEN_OFF,
        v_sz = view_layout.size,
        v_al = view_layout.align,
        f0 = view_layout.fields[0].offset,
        f1 = view_layout.fields[1].offset,
        f2 = view_layout.fields[2].offset,
    );
    let tmp_dir = std::env::temp_dir().join(format!("slime_slice_abi_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let c_path = tmp_dir.join("probe.c");
    let exe_path = tmp_dir.join("probe");
    std::fs::write(&c_path, c_probe).unwrap();
    let cc = Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-o"])
        .arg(&exe_path)
        .arg(&c_path)
        .output()
        .expect("clang must be installed");
    assert!(cc.status.success(), "clang C11 slice ABI check failed:\n{}", String::from_utf8_lossy(&cc.stderr));
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // 2. Functional native 64-bit Slice module: by-value callee forwarding, Len, bounds-checked read & mutable writeback.
    let mut m = Module::new("slice_func");
    let ro_i32 = Type::Slice { mutable: false, elem: Box::new(Type::I32) };
    let rw_f32 = Type::Slice { mutable: true, elem: Box::new(Type::F32) };

    // helper slice_len(s: &[i32]) -> u32
    let mut f_len = Function::new("slice_len", Type::U32, sp(0, 1));
    let ps = f_len.add_param("s", ro_i32.clone(), false, sp(0, 1));
    let lout = f_len.add_local("l", Type::U32, false, sp(0, 1));
    let b0 = f_len.add_block();
    f_len.block_mut(b0).push(Statement::Assign {
        place: Place::local(lout),
        rvalue: Rvalue::Len(Place::local(ps)),
        span: sp(0, 1),
    });
    f_len.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(lout),
        span: sp(0, 1),
    });
    let len_id = m.add_function(f_len);

    // slice_sum_and_len(s: &[i32], idx: i32) -> (u32, i32): forwards `s` by value to `slice_len`
    let mut f_ro = Function::new("slice_sum_and_len", Type::Tuple(vec![Type::U32, Type::I32]), sp(0, 1));
    let ps = f_ro.add_param("s", ro_i32.clone(), false, sp(0, 1));
    let idx = f_ro.add_param("idx", Type::I32, false, sp(0, 1));
    let got_len = f_ro.add_local("gl", Type::U32, false, sp(0, 1));
    let elem = f_ro.add_local("el", Type::I32, false, sp(0, 1));
    let out = f_ro.add_local("out", Type::Tuple(vec![Type::U32, Type::I32]), false, sp(0, 1));
    let b0 = f_ro.add_block();
    let b1 = f_ro.add_block();
    f_ro.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(len_id),
        args: vec![Operand::copy_local(ps)],
        dst: Some(Place::local(got_len)),
        next: b1,
        span: sp(0, 1),
    });
    f_ro.block_mut(b1).push(Statement::Assign {
        place: Place::local(elem),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(ps).index(idx))),
        span: sp(0, 1),
    });
    f_ro.block_mut(b1).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::copy_local(got_len), Operand::copy_local(elem)],
        },
        span: sp(0, 1),
    });
    f_ro.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(0, 1),
    });
    let ro_id = m.add_function(f_ro);

    // scale_slice(s: &mut [f32], factor: f32) -> f32: scales every element in place and returns sum
    let mut f_rw = Function::new("scale_slice", Type::F32, sp(0, 1));
    let ps = f_rw.add_param("s", rw_f32.clone(), true, sp(0, 1));
    let factor = f_rw.add_param("factor", Type::F32, false, sp(0, 1));
    let slen = f_rw.add_local("len", Type::U32, false, sp(0, 1));
    let i = f_rw.add_local("i", Type::U32, true, sp(0, 1));
    let cond = f_rw.add_local("cond", Type::Bool, false, sp(0, 1));
    let v = f_rw.add_local("v", Type::F32, false, sp(0, 1));
    let nv = f_rw.add_local("nv", Type::F32, false, sp(0, 1));
    let acc = f_rw.add_local("acc", Type::F32, true, sp(0, 1));
    let ni = f_rw.add_local("ni", Type::U32, false, sp(0, 1));
    let b0 = f_rw.add_block();
    let bh = f_rw.add_block();
    let bb = f_rw.add_block();
    let be = f_rw.add_block();
    f_rw.block_mut(b0).push(Statement::Assign { place: Place::local(slen), rvalue: Rvalue::Len(Place::local(ps)), span: sp(0, 1) });
    f_rw.block_mut(b0).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp(0, 1) });
    f_rw.block_mut(b0).push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp(0, 1) });
    f_rw.block_mut(b0).set_term(Terminator::Goto(bh));
    f_rw.block_mut(bh).push(Statement::Assign { place: Place::local(cond), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(slen) }, span: sp(0, 1) });
    f_rw.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: bb, else_block: be, span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::Use(Operand::Copy(Place::local(ps).index(i))), span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(nv), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(v), rhs: Operand::copy_local(factor) }, span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(ps).index(i), rvalue: Rvalue::Use(Operand::copy_local(nv)), span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(nv) }, span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(ni), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::copy_local(ni)), span: sp(0, 1) });
    f_rw.block_mut(bb).set_term(Terminator::Goto(bh));
    f_rw.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(acc), span: sp(0, 1) });
    let rw_id = m.add_function(f_rw);

    let mut jit = LiveSession::new(m, JitOptions::default()).unwrap();
    let mut caps = NullCapabilities;

    let mut ro_args = [
        HostArg::Slice {
            elem_ty: Type::I32,
            elems: vec![Value::I32(10), Value::I32(20), Value::I32(30), Value::I32(40)],
        },
        HostArg::Value(Value::I32(2)),
    ];
    assert_eq!(
        jit.call_with_host_args(ro_id, &mut ro_args, &mut caps).unwrap(),
        Value::Tuple(vec![Value::U32(4), Value::I32(30)])
    );

    // Negative and past-end indices must trap OutOfBounds.
    ro_args[1] = HostArg::Value(Value::I32(-1));
    assert!(matches!(
        jit.call_with_host_args(ro_id, &mut ro_args, &mut caps),
        Err(CraneliftError::Trap { code: TrapCode::OutOfBounds, .. })
    ));
    ro_args[1] = HostArg::Value(Value::I32(4));
    assert!(matches!(
        jit.call_with_host_args(ro_id, &mut ro_args, &mut caps),
        Err(CraneliftError::Trap { code: TrapCode::OutOfBounds, .. })
    ));

    // Mutable slice writeback parity against equivalent Array program in slime-vm.
    let mut rw_args = [
        HostArg::Slice {
            elem_ty: Type::F32,
            elems: vec![Value::F32(1.5), Value::F32(-2.0), Value::F32(4.25), Value::F32(0.5)],
        },
        HostArg::Value(Value::F32(2.0)),
    ];
    let jit_sum = jit.call_with_host_args(rw_id, &mut rw_args, &mut caps).unwrap();
    let HostArg::Slice { elems: mutated, .. } = &rw_args[0] else {
        panic!("expected slice arg");
    };
    assert_eq!(mutated, &vec![Value::F32(3.0), Value::F32(-4.0), Value::F32(8.5), Value::F32(1.0)]);

    // Differential check against `slime-vm` executing the exact same loop over `[f32; 4]`.
    let mut vm_mod = Module::new("slice_vm_ref");
    let mut vf = Function::new("scale_arr", Type::F32, sp(0, 1));
    let pa = vf.add_param("a", Type::Array(Box::new(Type::F32), 4), true, sp(0, 1));
    let pf = vf.add_param("factor", Type::F32, false, sp(0, 1));
    let vlen = vf.add_local("len", Type::U32, false, sp(0, 1));
    let vi = vf.add_local("i", Type::U32, true, sp(0, 1));
    let vc = vf.add_local("c", Type::Bool, false, sp(0, 1));
    let vv = vf.add_local("v", Type::F32, false, sp(0, 1));
    let vnv = vf.add_local("nv", Type::F32, false, sp(0, 1));
    let vacc = vf.add_local("acc", Type::F32, true, sp(0, 1));
    let vni = vf.add_local("ni", Type::U32, false, sp(0, 1));
    let b0 = vf.add_block();
    let bh = vf.add_block();
    let bb = vf.add_block();
    let be = vf.add_block();
    vf.block_mut(b0).push(Statement::Assign { place: Place::local(vlen), rvalue: Rvalue::Len(Place::local(pa)), span: sp(0, 1) });
    vf.block_mut(b0).push(Statement::Assign { place: Place::local(vi), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp(0, 1) });
    vf.block_mut(b0).push(Statement::Assign { place: Place::local(vacc), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp(0, 1) });
    vf.block_mut(b0).set_term(Terminator::Goto(bh));
    vf.block_mut(bh).push(Statement::Assign { place: Place::local(vc), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(vi), rhs: Operand::copy_local(vlen) }, span: sp(0, 1) });
    vf.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(vc), then_block: bb, else_block: be, span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(vv), rvalue: Rvalue::Use(Operand::Copy(Place::local(pa).index(vi))), span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(vnv), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(vv), rhs: Operand::copy_local(pf) }, span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(pa).index(vi), rvalue: Rvalue::Use(Operand::copy_local(vnv)), span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(vacc), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(vacc), rhs: Operand::copy_local(vnv) }, span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(vni), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(vi), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(vi), rvalue: Rvalue::Use(Operand::copy_local(vni)), span: sp(0, 1) });
    vf.block_mut(bb).set_term(Terminator::Goto(bh));
    vf.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(vacc), span: sp(0, 1) });
    vm_mod.add_function(vf);

    let mut vm = Vm::new(&vm_mod);
    let vm_sum = vm
        .call_by_name(
            "scale_arr",
            vec![
                Value::Array(vec![Value::F32(1.5), Value::F32(-2.0), Value::F32(4.25), Value::F32(0.5)]),
                Value::F32(2.0),
            ],
        )
        .unwrap();
    assert!(vm_sum.bit_eq(&jit_sum), "vm={:?} != jit={:?}", vm_sum, jit_sum);
}

#[test]
fn sec7_epoch_pinning_concurrent_hot_swap_and_failed_swap() {
    use std::sync::{Arc, Barrier};
    use std::thread;

    let make_worker = |mul: i32| {
        let mut f = Function::new("compute", Type::I32, sp(0, 1));
        f.is_pub = true;
        f.is_no_alloc = true;
        let x = f.add_param("x", Type::I32, false, sp(0, 1));
        let r = f.add_local("r", Type::I32, false, sp(0, 1));
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedMul,
                lhs: Operand::copy_local(x),
                rhs: Operand::Const(ConstValue::I32(mul)),
            },
            span: sp(0, 1),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(0, 1),
        });
        f
    };

    let mut m = Module::new("epoch_concurrency");
    let worker_id = m.add_function(make_worker(1));
    let mut jit = LiveSession::new(m, JitOptions {
        verify_mode: VerifyMode::Full,
        ..Default::default()
    })
    .unwrap();

    let ep_v1 = jit.pin_epoch();
    let weak_v1 = jit.epoch_module_weak(worker_id).unwrap();
    assert_eq!(ep_v1.generation(), 0);
    assert_eq!(weak_v1.strong_count(), 1);

    let start_barrier = Arc::new(Barrier::new(5));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let ep = ep_v1.clone();
        let bar = Arc::clone(&start_barrier);
        handles.push(thread::spawn(move || {
            bar.wait();
            for i in 1..=200 {
                let res = LiveSession::invoke_stateless_in_epoch(&ep, 64, worker_id, vec![Value::I32(i)])
                    .expect("pinned v1 worker call must succeed");
                assert_eq!(res, Value::I32(i), "worker must observe consistent v1 code");
            }
        }));
    }

    // Release workers and concurrently publish 10 new generations + 3 rejected swaps.
    start_barrier.wait();
    for mul in 2..=11 {
        let mut cand = make_worker(mul);
        cand.id = worker_id;
        let rep = jit.hot_swap_function(cand).unwrap();
        assert_eq!(rep.generation, (mul - 1) as u64);
        assert!(weak_v1.strong_count() >= 1, "v1 code must stay pinned while workers run");
    }

    // Rejected incompatible swaps must preserve v11 cleanly.
    let mut bad_sig = Function::new("compute", Type::I64, sp(0, 1));
    bad_sig.id = worker_id;
    bad_sig.add_param("x", Type::I32, false, sp(0, 1));
    let bb = bad_sig.add_block();
    bad_sig.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I64(0)), span: sp(0, 1) });
    assert!(matches!(jit.hot_swap_function(bad_sig), Err(CraneliftError::SignatureMismatch { .. })));

    let mut bad_mir = Function::new("compute", Type::I32, sp(0, 1));
    bad_mir.id = worker_id;
    bad_mir.add_param("x", Type::I32, false, sp(0, 1));
    let bb = bad_mir.add_block();
    bad_mir.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(false)), span: sp(0, 1) });
    assert!(matches!(jit.hot_swap_function(bad_mir), Err(CraneliftError::Verify(_))));

    let mut bad_alloc = Function::new("compute", Type::I32, sp(0, 1));
    bad_alloc.id = worker_id;
    bad_alloc.is_no_alloc = true;
    bad_alloc.add_param("x", Type::I32, false, sp(0, 1));
    let al = bad_alloc.add_local("a", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp(0, 1));
    let bb = bad_alloc.add_block();
    bad_alloc.block_mut(bb).push(Statement::Assign {
        place: Place::local(al),
        rvalue: Rvalue::Alloc { ty: Type::I32, count: Operand::Const(ConstValue::U32(1)) },
        span: sp(0, 1),
    });
    bad_alloc.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp(0, 1) });
    assert!(matches!(jit.hot_swap_function(bad_alloc), Err(CraneliftError::Verify(_))));

    assert_eq!(jit.generation(), 10);
    assert_eq!(jit.call_by_name("compute", vec![Value::I32(7)]).unwrap(), Value::I32(77));

    for h in handles {
        h.join().expect("worker thread panicked");
    }
    // Session still sees v11; old pinned epoch still sees v1 until explicitly dropped.
    let mut caps = NullCapabilities;
    assert_eq!(jit.call_in_epoch(&ep_v1, worker_id, vec![Value::I32(7)], &mut caps).unwrap(), Value::I32(7));
    assert_eq!(weak_v1.strong_count(), 1);
    drop(ep_v1);
    assert_eq!(weak_v1.strong_count(), 0, "v1 code bundle must be reclaimed once all in-flight calls drain");
    assert_eq!(jit.active_module_count(), 1);
}

#[test]
fn cached_float_slices_commit_only_on_success() {
    let span = sp(0, 1);
    let mut m = Module::new("host_frame");
    let mut f = Function::new("replace_and_read", Type::F32, span);
    f.is_no_alloc = true;
    let slice = |mutable| Type::Slice { mutable, elem: Box::new(Type::F32) };
    let dst = f.add_param("dst", slice(true), true, span);
    let src = f.add_param("src", slice(false), false, span);
    let index = f.add_param("index", Type::U32, false, span);
    let zero = f.add_local("zero", Type::U32, false, span);
    let block = f.add_block();
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(zero),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span,
    });
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(dst).index(zero),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(src).index(zero))),
        span,
    });
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(src).index(index)),
        span,
    });
    let id = m.add_function(f);
    let mut jit = LiveSession::new(m, JitOptions::default()).unwrap();
    let mut caps = NullCapabilities;
    let floats = |n| HostArg::Slice { elem_ty: Type::F32, elems: vec![Value::F32(n)] };
    let mut args = [floats(1.5), floats(7.0), HostArg::Value(Value::U32(1))];
    assert!(matches!(
        jit.call_with_host_args(id, &mut args, &mut caps),
        Err(CraneliftError::Trap { code: TrapCode::OutOfBounds, .. })
    ));
    let HostArg::Slice { elems, .. } = &args[0] else { unreachable!() };
    assert_eq!(elems, &[Value::F32(1.5)]);
    args[1] = floats(-0.0);
    args[2] = HostArg::Value(Value::U32(0));
    let result = jit.call_with_host_args(id, &mut args, &mut caps).unwrap();
    assert!(result.bit_eq(&Value::F32(-0.0)));
    for arg in &args[..2] {
        let HostArg::Slice { elems, .. } = arg else { unreachable!() };
        assert!(elems[0].bit_eq(&result));
    }
}
