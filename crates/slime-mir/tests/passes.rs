#![allow(clippy::unwrap_used, missing_docs)]
use slime_mir::*;

fn sp(start: u32, end: u32) -> Span {
    Span::new(0, start, end)
}

fn make_particle_module() -> (Module, StructId, ElemTypeId, TableId) {
    let mut m = Module::new("particles");
    let pid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Particle".into(),
        fields: vec![
            FieldDef {
                name: "pos".into(),
                ty: Type::Vec2,
                span: sp(0, 10),
                default_value: None,
            },
            FieldDef {
                name: "vel".into(),
                ty: Type::Vec2,
                span: sp(11, 20),
                default_value: None,
            },
            FieldDef {
                name: "life".into(),
                ty: Type::F32,
                span: sp(21, 30),
                default_value: None,
            },
            FieldDef {
                name: "color".into(),
                ty: Type::Vec4,
                span: sp(31, 40),
                default_value: None,
            },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 40),
    });
    let etid = m.add_table_type("Particle", Type::Struct(pid));
    let tid = m.add_table("particles", etid);
    (m, pid, etid, tid)
}

#[test]
fn valid_table_and_raii_drop_insertion() {
    let (mut m, pid, etid, tid) = make_particle_module();
    let mut f = Function::new("spawn_and_drop", Type::U32, sp(0, 100));
    let tbl = f.add_local("t", Type::Table(etid), true, sp(1, 5));
    let pos = f.add_local("pos", Type::Vec2, false, sp(6, 10));
    let col = f.add_local("col", Type::Vec4, false, sp(11, 15));
    let p = f.add_local("p", Type::Struct(pid), false, sp(16, 20));
    let _h = f.add_local("h", Type::Handle(tid), false, sp(21, 25));
    let len = f.add_local("len", Type::U32, false, sp(26, 30));

    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew {
            table_id: tid,
            capacity: Operand::Const(ConstValue::U32(8)),
        },
        span: sp(1, 5),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(pos),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::Vec2([1.0, 2.0]))),
        span: sp(6, 10),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(col),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::Vec4([1.0, 0.0, 0.0, 1.0]))),
        span: sp(11, 15),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(p),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(pid),
            operands: vec![
                Operand::copy_local(pos),
                Operand::Const(ConstValue::Vec2([0.0, -1.0])),
                Operand::Const(ConstValue::F32(1.0)),
                Operand::copy_local(col),
            ],
        },
        span: sp(16, 20),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(_h),
        rvalue: Rvalue::TableInsert {
            table: Place::local(tbl),
            value: Operand::copy_local(p),
        },
        span: sp(21, 25),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen {
            table: Place::local(tbl),
        },
        span: sp(26, 30),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(len),
        span: sp(31, 35),
    });
    m.add_function(f);

    let (own, _) = verify_all(&mut m).expect("valid module should pass");
    assert_eq!(own.drops_inserted, 1, "expected deterministic drop of local table `t`");
    let has_drop = m.functions[0].blocks[0]
        .stmts
        .iter()
        .any(|s| matches!(s, Statement::Drop { place, .. } if place.local == tbl));
    assert!(has_drop);
}

#[test]
fn rejects_use_after_move() {
    let (mut m, _, etid, _) = make_particle_module();
    let mut f = Function::new("uam", Type::U32, sp(0, 50));
    let t1 = f.add_param("t1", Type::Table(etid), false, sp(0, 5));
    let t2 = f.add_local("t2", Type::Table(etid), false, sp(6, 10));
    let len = f.add_local("len", Type::U32, false, sp(11, 15));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(t2),
        rvalue: Rvalue::Use(Operand::move_local(t1)),
        span: sp(6, 10),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen {
            table: Place::local(t1), // use after move!
        },
        span: sp(11, 15),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(len),
        span: sp(16, 20),
    });
    m.add_function(f);

    let errs = verify_all(&mut m).expect_err("must reject use-after-move");
    assert!(errs.iter().any(|d| d.code == "E_USE_AFTER_MOVE"), "{errs:?}");
}

#[test]
fn rejects_overlapping_mutable_borrow_and_remove() {
    let (mut m, pid, etid, tid) = make_particle_module();
    let mut f = Function::new("alias_remove", Type::Unit, sp(0, 50));
    let t = f.add_param("t", Type::Table(etid), true, sp(0, 5));
    let h = f.add_param("h", Type::Handle(tid), false, sp(6, 10));
    let r = f.add_local(
        "r",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(pid)),
        },
        false,
        sp(11, 15),
    );
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::TableGetMut {
            table: Place::local(t),
            handle: Operand::copy_local(h),
        },
        span: sp(11, 15),
    });
    // Attempting to remove while mutable row ref `r` is still live below!
    f.block_mut(b0).push(Statement::TableRemove {
        table: Place::local(t),
        handle: Operand::copy_local(h),
        dst: None,
        span: sp(16, 20),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r).deref().field(2),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.5))),
        span: sp(21, 25),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(26, 30),
    });
    m.add_function(f);

    let errs = verify_all(&mut m).expect_err("must reject overlapping mut borrow + remove");
    assert!(errs.iter().any(|d| d.code == "E_ALIAS_CONFLICT"), "{errs:?}");
}

#[test]
fn allows_sequential_nll_borrow_then_remove() {
    let (mut m, pid, etid, tid) = make_particle_module();
    let mut f = Function::new("seq_ok", Type::Unit, sp(0, 50));
    let t = f.add_param("t", Type::Table(etid), true, sp(0, 5));
    let h = f.add_param("h", Type::Handle(tid), false, sp(6, 10));
    let r = f.add_local(
        "r",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(pid)),
        },
        false,
        sp(11, 15),
    );
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::TableGetMut {
            table: Place::local(t),
            handle: Operand::copy_local(h),
        },
        span: sp(11, 15),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r).deref().field(2),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.5))),
        span: sp(16, 20),
    });
    // `r` is dead here (NLL ended borrow), so remove is legal!
    f.block_mut(b0).push(Statement::TableRemove {
        table: Place::local(t),
        handle: Operand::copy_local(h),
        dst: None,
        span: sp(21, 25),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(26, 30),
    });
    m.add_function(f);

    verify_all(&mut m).expect("NLL sequential borrow then remove should pass");
}

#[test]
fn nested_buffer_views_keep_the_selected_owner_live_until_last_use() {
    let span = sp(0, 100);
    let borrow_span = sp(10, 20);
    let move_span = sp(40, 50);
    let mut module = Module::new("nested_views");
    let mut buffer = |name, elem| {
        let id = module.add_table_type(name, elem);
        module.table_types[id.index()].buffer = Some(BufferLayout { narrow_bits: None });
        Type::Table(id)
    };
    let slice = |elem| Type::Slice { mutable: false, elem: Box::new(elem) };
    let row = Type::Tuple(vec![buffer("text", Type::U32)]);
    let rows = buffer("rows", row.clone());
    let pair = Type::Tuple(vec![rows.clone(), rows.clone()]);
    let signature = module.intern_sig(FuncSig { params: vec![pair.clone()], ret: Type::Unit });
    let mut f = Function::new("read_name", Type::U32, span);
    let owner = f.add_param("owner", pair, false, span);
    let index = f.add_param("index", Type::U32, false, span);
    let consume = f.add_param("consume", Type::Func(signature), false, span);
    let view = f.add_local("view", slice(row.clone()), false, span);
    let reference = Type::Ref { mutable: false, inner: Box::new(row) };
    let item = f.add_local("item", reference, false, span);
    let name = f.add_local("name", slice(Type::U32), false, span);
    let moved = f.add_local("moved", rows, false, span);
    let len = f.add_local("len", Type::U32, false, span);
    let entry = f.add_block();
    let exit = f.add_block();
    f.block_mut(entry).set_term(Terminator::Goto(exit));
    f.block_mut(exit).set_term(Terminator::Return { value: Operand::copy_local(len), span });
    let field = |i| Place::local(owner).field(i);
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(view),
        rvalue: Rvalue::BufferView { table: field(0), mutable: false },
        span: borrow_span,
    });
    let indexed = Place::local(view).index(index);
    let mut by_ref = f.clone();
    by_ref.block_mut(entry).push(Statement::Assign {
        place: Place::local(item),
        rvalue: Rvalue::Borrow { place: indexed.clone(), mutable: false },
        span: sp(20, 25),
    });
    let transfer = |i| Statement::Assign {
        place: Place::local(moved),
        rvalue: Rvalue::Use(Operand::Move(field(i))),
        span: move_span,
    };
    let read = Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::Len(Place::local(name)),
        span: sp(60, 70),
    };
    let verify = |f| {
        let mut m = module.clone();
        m.add_function(f);
        verify_all(&mut m)
    };
    let rejects = |f| {
        let errors = verify(f).expect_err("owner still borrowed");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, "E_ALIAS_CONFLICT");
        assert_eq!(errors[0].span, move_span);
        assert_eq!(errors[0].secondary[0].0, borrow_span);
    };
    // Indexing and a row reference from get/match both use the original storage.
    for (mut body, source) in [(f, indexed), (by_ref, Place::local(item).deref())] {
        body.block_mut(entry).push(Statement::Assign {
            place: Place::local(name),
            rvalue: Rvalue::BufferView { table: source.field(0), mutable: false },
            span: sp(25, 35),
        });
        body.block_mut(exit).push(read.clone());
        let mut sibling = body.clone();
        sibling.block_mut(entry).push(transfer(1));
        verify(sibling).expect("independent sibling");
        let mut after_read = body.clone();
        after_read.block_mut(exit).push(transfer(0));
        verify(after_read).expect("loan ended at last read");
        let mut before_read = body.clone();
        before_read.block_mut(entry).push(transfer(0));
        rejects(before_read);
        body.block_mut(entry).set_term(Terminator::Call {
            callee: Operand::copy_local(consume),
            args: vec![Operand::move_local(owner)],
            dst: None,
            next: exit,
            span: move_span,
        });
        rejects(body);
    }
}

#[test]
fn rejects_transitive_allocation_in_no_alloc() {
    let (mut m, pid, etid, _tid) = make_particle_module();
    let sig_id = m.intern_sig(FuncSig {
        params: vec![Type::Table(etid), Type::Struct(pid)],
        ret: Type::Unit,
    });
    let _ = sig_id;

    let mut grow = Function::new("grow_helper", Type::Unit, sp(0, 20));
    let gt = grow.add_param("t", Type::Table(etid), true, sp(0, 5));
    let gp = grow.add_param("p", Type::Struct(pid), false, sp(6, 10));
    let _gh = grow.add_local("h", Type::Handle(_tid), false, sp(11, 15));
    let gb = grow.add_block();
    grow.block_mut(gb).push(Statement::Assign {
        place: Place::local(_gh),
        rvalue: Rvalue::TableInsert {
            table: Place::local(gt),
            value: Operand::copy_local(gp),
        },
        span: sp(11, 15),
    });
    grow.block_mut(gb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(16, 20),
    });
    let grow_id = m.add_function(grow);

    let mut step = Function::new("step_no_alloc", Type::Unit, sp(30, 50));
    step.is_no_alloc = true;
    let st = step.add_param("t", Type::Table(etid), true, sp(30, 35));
    let sp_arg = step.add_param("p", Type::Struct(pid), false, sp(36, 40));
    let b0 = step.add_block();
    let b1 = step.add_block();
    step.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(grow_id),
        args: vec![Operand::move_local(st), Operand::copy_local(sp_arg)],
        dst: None,
        next: b1,
        span: sp(41, 45),
    });
    step.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(46, 50),
    });
    m.add_function(step);

    let errs = verify_all(&mut m).expect_err("@no_alloc must reject transitive TableInsert");
    assert!(
        errs.iter().any(|d| d.code == "E_ALLOC_IN_NO_ALLOC"),
        "{errs:?}"
    );
    assert!(errs[0].notes.iter().any(|n| n.contains("step_no_alloc -> grow_helper")));
}

#[test]
fn validates_gpu_subset_and_computes_std140_std430() {
    let mut m = Module::new("gpu_test");
    let cam_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Camera".into(),
        fields: vec![
            FieldDef {
                name: "view_proj".into(),
                ty: Type::Mat4,
                span: sp(0, 10),
                default_value: None,
            },
            FieldDef {
                name: "time".into(),
                ty: Type::F32,
                span: sp(11, 20),
                default_value: None,
            },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 20),
    });
    let mut vert = Function::new("vert", Type::Vec4, sp(25, 50));
    vert.gpu_stage = Some(GpuStage::Vertex);
    let cam = vert.add_param("cam", Type::Struct(cam_id), false, sp(25, 30));
    let pos = vert.add_param("pos", Type::Vec4, false, sp(31, 35));
    let vp = vert.add_local("vp", Type::Mat4, false, sp(36, 40));
    let out = vert.add_local("out", Type::Vec4, false, sp(41, 45));
    let b0 = vert.add_block();
    vert.block_mut(b0).push(Statement::Assign {
        place: Place::local(vp),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(cam).field(0))),
        span: sp(36, 40),
    });
    vert.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::MatVecMul,
            lhs: Operand::copy_local(vp),
            rhs: Operand::copy_local(pos),
        },
        span: sp(41, 45),
    });
    vert.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(46, 50),
    });
    m.add_function(vert);

    let (_, gpu) = verify_all(&mut m).expect("valid @gpu shader");
    assert_eq!(gpu.entries.len(), 1);
    assert_eq!(gpu.std140_layouts[0].size, 80); // 64 + 4 padded to 16 = 80
    assert_eq!(gpu.std140_layouts[0].align, 16);
    assert_eq!(gpu.std430_layouts[0].size, 80);
    assert_eq!(gpu.std430_layouts[0].align, 16);

    // Also test rejection of f64 in @gpu.
    let mut bad = Function::new("bad_frag", Type::F64, sp(60, 80));
    bad.gpu_stage = Some(GpuStage::Fragment);
    let b0 = bad.add_block();
    bad.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::F64(1.0)),
        span: sp(60, 80),
    });
    m.add_function(bad);
    let errs = verify_all(&mut m).expect_err("must reject f64 in @gpu");
    assert!(errs.iter().any(|d| d.code == "E_GPU_ILLEGAL_TYPE"), "{errs:?}");
}

#[test]
fn tree_shaker_removes_dead_items_and_remaps_ids() {
    let (mut m, _pid, _etid, _tid) = make_particle_module();
    let dead_struct = m.add_struct(StructDef {
        id: StructId(0),
        name: "Dead".into(),
        fields: vec![FieldDef {
            name: "x".into(),
            ty: Type::I32,
            span: sp(0, 1),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let mut dead_fn = Function::new("dead", Type::I32, sp(0, 1));
    let _d = dead_fn.add_local("d", Type::Struct(dead_struct), false, sp(0, 1));
    let db = dead_fn.add_block();
    dead_fn.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(0, 1),
    });
    m.add_function(dead_fn);

    let mut live_helper = Function::new("helper", Type::I32, sp(0, 1));
    let hp = live_helper.add_param("x", Type::I32, false, sp(0, 1));
    let hb = live_helper.add_block();
    live_helper.block_mut(hb).set_term(Terminator::Return {
        value: Operand::copy_local(hp),
        span: sp(0, 1),
    });
    let helper_id = m.add_function(live_helper);

    let mut main = Function::new("main", Type::I32, sp(0, 1));
    main.is_pub = true;
    let res = main.add_local("r", Type::I32, false, sp(0, 1));
    let b0 = main.add_block();
    let b1 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::Const(ConstValue::I32(42))],
        dst: Some(Place::local(res)),
        next: b1,
        span: sp(0, 1),
    });
    main.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(res),
        span: sp(0, 1),
    });
    let main_id = m.add_function(main);

    let (shaken, stats) = tree_shake(&m, &[main_id]);
    assert_eq!(stats.funcs_before, 3);
    assert_eq!(stats.funcs_after, 2);
    assert_eq!(stats.structs_before, 2);
    assert_eq!(stats.structs_after, 0);
    verify_module(&shaken).expect("shaken module must remain valid");
}

#[test]
fn rejects_gpu_recursion() {
    let mut m = Module::new("gpu_rec");
    let mut a = Function::new("a", Type::I32, sp(0, 10));
    a.gpu_stage = Some(GpuStage::Compute);
    let r = a.add_local("r", Type::I32, false, sp(0, 5));
    let b0 = a.add_block();
    let b1 = a.add_block();
    a.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![],
        dst: Some(Place::local(r)),
        next: b1,
        span: sp(0, 5),
    });
    a.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(6, 10),
    });
    m.add_function(a);

    let errs = verify_all(&mut m).expect_err("must reject @gpu recursion");
    assert!(errs.iter().any(|d| d.code == "E_GPU_RECURSION"), "{errs:?}");
}

#[test]
fn rejects_wrong_table_handle_statically() {
    let (mut m, pid, etid, _tid_a) = make_particle_module();
    let enemy_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Enemy".into(),
        fields: vec![FieldDef {
            name: "hp".into(),
            ty: Type::I32,
            span: sp(0, 5),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: sp(0, 5),
    });
    let etid_enemy = m.add_table_type("Enemy", Type::Struct(enemy_id));
    let tid_enemy = m.add_table("enemies", etid_enemy);

    let mut f = Function::new("wrong_handle", Type::Struct(pid), sp(0, 20));
    let tp = f.add_param("tp", Type::Table(etid), false, sp(0, 5));
    let he = f.add_param("he", Type::Handle(tid_enemy), false, sp(6, 10));
    let out = f.add_local("out", Type::Struct(pid), false, sp(11, 15));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::TableGet {
            table: Place::local(tp),
            handle: Operand::copy_local(he),
        },
        span: sp(11, 15),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(16, 20),
    });
    m.add_function(f);

    let errs = verify_all(&mut m).expect_err("must reject wrong-table handle");
    assert!(errs.iter().any(|d| d.code == "E_TYPE_MISMATCH"), "{errs:?}");
}

#[test]
fn ticket03_no_alloc_reports_shortest_call_path_and_ticket02_layouts() {
    let mut m = Module::new("shortest_path");
    let etid = m.add_table_type("i32", Type::I32);
    let tid = m.add_table("items", etid);

    // Target ABI layouts: Native 64-bit Slice = (16, 8), Wasm32 Slice = (8, 4).
    let sl = Type::Slice { mutable: false, elem: Box::new(Type::I32) };
    let pkt = m.add_struct(StructDef {
        id: StructId(0),
        name: "Packet".into(),
        fields: vec![
            FieldDef { name: "tag".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
            FieldDef { name: "data".into(), ty: sl.clone(), span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    assert_eq!(type_size_align(&m, &sl, LayoutRule::Abi), Some((16, 8)));
    assert_eq!(type_size_align(&m, &sl, LayoutRule::Wasm32Abi), Some((8, 4)));
    let nat_pkt = compute_struct_layout(&m, pkt, LayoutRule::Abi).unwrap();
    let wasm_pkt = compute_struct_layout(&m, pkt, LayoutRule::Wasm32Abi).unwrap();
    assert_eq!((nat_pkt.size, nat_pkt.fields[1].offset), (24, 8));
    assert_eq!((wasm_pkt.size, wasm_pkt.fields[1].offset), (12, 4));

    // Diamond graph: entry -> mid -> leaf (3 hops) vs entry -> d1 -> d2 -> leaf (4 hops).
    let mut leaf = Function::new("alloc_leaf", Type::Unit, sp(100, 120));
    let tbl = leaf.add_param("t", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, true, sp(0, 1));
    let _h = leaf.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let lb = leaf.add_block();
    leaf.block_mut(lb).push(Statement::Assign {
        place: Place::local(_h),
        rvalue: Rvalue::TableInsert { table: Place::local(tbl).deref(), value: Operand::Const(ConstValue::I32(1)) },
        span: sp(105, 115),
    });
    leaf.block_mut(lb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(116, 119) });
    let leaf_id = m.add_function(leaf);

    let mut d2 = Function::new("detour2", Type::Unit, sp(0, 1));
    let d2t = d2.add_param("t", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, true, sp(0, 1));
    let d2b0 = d2.add_block();
    let d2b1 = d2.add_block();
    d2.block_mut(d2b0).set_term(Terminator::Call { callee: Operand::FuncRef(leaf_id), args: vec![Operand::move_local(d2t)], dst: None, next: d2b1, span: sp(0, 1) });
    d2.block_mut(d2b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    let d2_id = m.add_function(d2);

    let mut d1 = Function::new("detour1", Type::Unit, sp(0, 1));
    let d1t = d1.add_param("t", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, true, sp(0, 1));
    let d1b0 = d1.add_block();
    let d1b1 = d1.add_block();
    d1.block_mut(d1b0).set_term(Terminator::Call { callee: Operand::FuncRef(d2_id), args: vec![Operand::move_local(d1t)], dst: None, next: d1b1, span: sp(0, 1) });
    d1.block_mut(d1b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    let d1_id = m.add_function(d1);

    let mut mid = Function::new("short_mid", Type::Unit, sp(0, 1));
    let mt = mid.add_param("t", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, true, sp(0, 1));
    let mb0 = mid.add_block();
    let mb1 = mid.add_block();
    mid.block_mut(mb0).set_term(Terminator::Call { callee: Operand::FuncRef(leaf_id), args: vec![Operand::move_local(mt)], dst: None, next: mb1, span: sp(0, 1) });
    mid.block_mut(mb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    let mid_id = m.add_function(mid);

    let mut entry = Function::new("entry", Type::Unit, sp(0, 1));
    entry.is_no_alloc = true;
    let et = entry.add_param("t", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, true, sp(0, 1));
    let eb0 = entry.add_block();
    let eb1 = entry.add_block();
    let eb2 = entry.add_block();
    let eb3 = entry.add_block();
    // Call longer detour1 FIRST to prove BFS picks the strictly shorter path through short_mid!
    let et_m = entry.add_local("tm", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, false, sp(0, 1));
    entry.block_mut(eb0).push(Statement::Assign { place: Place::local(et_m), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(et).deref() }, span: sp(0, 1) });
    entry.block_mut(eb0).set_term(Terminator::Call { callee: Operand::FuncRef(d1_id), args: vec![Operand::move_local(et_m)], dst: None, next: eb1, span: sp(0, 1) });
    entry.block_mut(eb1).push(Statement::Assign { place: Place::local(et_m), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(et).deref() }, span: sp(0, 1) });
    entry.block_mut(eb1).set_term(Terminator::Call { callee: Operand::FuncRef(mid_id), args: vec![Operand::move_local(et_m)], dst: None, next: eb2, span: sp(0, 1) });
    entry.block_mut(eb2).set_term(Terminator::Goto(eb3));
    entry.block_mut(eb3).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    m.add_function(entry);

    let errs = check_no_alloc(&m).unwrap_err();
    assert_eq!(errs.len(), 1);
    assert!(
        errs[0].message.contains("entry -> short_mid -> alloc_leaf [allocates via TableInsert]"),
        "expected shortest BFS path, got: {}",
        errs[0].message
    );
}

#[test]
fn partial_moves_keep_siblings_readable_but_reject_a_second_move() {
    let span = Span::synthetic();
    for indexed in [false, true] {
        for same in [false, true] {
            let mut m = Module::new("projected_moves");
            let elem = m.add_table_type("items", Type::I32);
            let ty = Type::Table(elem);
            let root = if indexed {
                Type::Array(Box::new(ty.clone()), 2)
            } else {
                Type::Tuple(vec![ty.clone(), ty.clone()])
            };
            let mut f = Function::new("take_fields", Type::Unit, span);
            let owner = f.add_param("owner", root, true, span);
            let index = f.add_param("index", Type::U32, false, span);
            let other = f.add_param("other", Type::U32, false, span);
            let b = f.add_block();
            for (i, field) in [0, u32::from(!same)].into_iter().enumerate() {
                let dst = f.add_local(format!("taken{i}"), ty.clone(), false, span);
                let source = if indexed {
                    Place::local(owner).index(if field == 0 { index } else { other })
                } else {
                    Place::local(owner).field(field)
                };
                f.block_mut(b).push(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Use(Operand::Move(source)),
                    span,
                });
            }
            f.block_mut(b).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span,
            });
            m.add_function(f);
            // Distinct runtime index variables can still refer to the same element.
            if indexed || same {
                let errors = verify_all(&mut m).expect_err("cannot take twice");
                assert!(errors.iter().any(|d| d.code == "E_USE_AFTER_MOVE"), "{errors:?}");
            } else {
                verify_all(&mut m).expect("disjoint fields");
            }
        }
    }
}

#[test]
fn projected_loans_follow_each_possible_owner_at_branches_and_loops() {
    let span = sp(0, 100);
    let reference = Type::Ref { mutable: false, inner: Box::new(Type::U32) };
    let mut f = Function::new("replace", Type::U32, span);
    let flag = f.add_param("flag", Type::Bool, false, span);
    let owners = ["old", "sibling", "new"].map(|name| f.add_param(name, Type::U32, true, span));
    let pair = f.add_local("pair", Type::Tuple(vec![reference.clone(), reference.clone()]), true, span);
    let entry = f.add_block();
    let left = f.add_block();
    let right = f.add_block();
    let join = f.add_block();
    let field = |i| Place::local(pair).field(i);
    let borrow = |i: usize| Rvalue::Borrow { mutable: false, place: Place::local(owners[i]) };
    let refs = ["first", "second"].map(|name| f.add_local(name, reference.clone(), false, span));
    for (i, local) in refs.into_iter().enumerate() {
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(local), rvalue: borrow(i), span,
        });
    }
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(pair),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: refs.map(Operand::copy_local).to_vec(),
        },
        span,
    });
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(flag), then_block: left, else_block: right, span,
    });
    f.block_mut(left).push(Statement::Assign { place: field(0), rvalue: borrow(2), span });
    f.block_mut(left).set_term(Terminator::Goto(join));
    f.block_mut(right).set_term(Terminator::Goto(join));
    for (local, span) in owners.into_iter().zip([sp(10, 11), sp(20, 21), sp(30, 31)]) {
        f.block_mut(join).push(Statement::Assign {
            place: Place::local(local),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(42))),
            span,
        });
    }
    let conflicts = |mut f: Function, read| {
        f.block_mut(join).set_term(Terminator::Return {
            value: Operand::Copy(field(read).deref()), span,
        });
        let mut m = Module::new("views");
        m.add_function(f);
        let errors = verify_all(&mut m).expect_err("a possible owner is mutated before the read");
        assert!(errors.iter().all(|d| d.code == "E_ALIAS_CONFLICT"), "{errors:?}");
        errors.iter().map(|d| d.span.start).collect::<Vec<_>>()
    };
    assert_eq!(conflicts(f.clone(), 0), [10, 30]);
    assert_eq!(conflicts(f.clone(), 1), [20]);

    f.block_mut(right).push(Statement::Assign {
        place: field(0), rvalue: Rvalue::Use(Operand::Copy(field(1))), span,
    });
    assert_eq!(conflicts(f.clone(), 0), [20, 30]);
    assert_eq!(conflicts(f.clone(), 1), [20]);

    // First iteration copies the sibling. Later iterations copy its replacement.
    f.block_mut(entry).set_term(Terminator::Goto(right));
    f.block_mut(right).push(Statement::Assign { place: field(1), rvalue: borrow(2), span });
    f.block_mut(right).set_term(Terminator::Branch {
        cond: Operand::copy_local(flag), then_block: right, else_block: join, span,
    });
    assert_eq!(conflicts(f.clone(), 0), [20, 30]);
    assert_eq!(conflicts(f, 1), [30]);
}

fn build_scaling_module(steps: usize) -> Module {
    let span = sp(0, 1);
    let mut m = Module::new("scaling");
    let mut f = Function::new("big_loop", Type::I64, span);
    let acc = f.add_param("acc", Type::I64, false, span);
    let flag = f.add_param("flag", Type::Bool, false, span);
    let total = f.add_local("total", Type::I64, true, span);
    let entry = f.add_block();
    let header = f.add_block();
    let exit = f.add_block();
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(total),
        rvalue: Rvalue::Use(Operand::copy_local(acc)),
        span,
    });
    f.block_mut(entry).set_term(Terminator::Goto(header));

    let mut cur = header;
    for i in 0..steps {
        let v = f.add_local(format!("v{i}"), Type::I64, false, span);
        let t_then = f.add_local(format!("tt{i}"), Type::I64, false, span);
        let t_else = f.add_local(format!("te{i}"), Type::I64, false, span);
        let b_then = f.add_block();
        let b_else = f.add_block();
        let b_join = f.add_block();
        f.block_mut(cur).push(Statement::Assign {
            place: Place::local(v),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(total),
                rhs: Operand::Const(ConstValue::I64(i as i64)),
            },
            span,
        });
        f.block_mut(cur).set_term(Terminator::Branch {
            cond: Operand::copy_local(flag),
            then_block: b_then,
            else_block: b_else,
            span,
        });
        f.block_mut(b_then).push(Statement::Assign {
            place: Place::local(t_then),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(v),
                rhs: Operand::Const(ConstValue::I64(1)),
            },
            span,
        });
        f.block_mut(b_then).push(Statement::Assign {
            place: Place::local(total),
            rvalue: Rvalue::Use(Operand::copy_local(t_then)),
            span,
        });
        f.block_mut(b_then).set_term(Terminator::Goto(b_join));
        f.block_mut(b_else).push(Statement::Assign {
            place: Place::local(t_else),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(v),
                rhs: Operand::Const(ConstValue::I64(2)),
            },
            span,
        });
        f.block_mut(b_else).push(Statement::Assign {
            place: Place::local(total),
            rvalue: Rvalue::Use(Operand::copy_local(t_else)),
            span,
        });
        f.block_mut(b_else).set_term(Terminator::Goto(b_join));
        cur = b_join;
    }
    f.block_mut(cur).set_term(Terminator::Branch {
        cond: Operand::copy_local(flag),
        then_block: header,
        else_block: exit,
        span,
    });
    f.block_mut(exit).set_term(Terminator::Return {
        value: Operand::copy_local(total),
        span,
    });
    m.add_function(f);
    m
}

#[test]
fn ownership_check_scales_near_linearly_4x_size_within_5x_time() {
    let measure = |steps: usize| {
        let base = build_scaling_module(steps);
        // Warm run to stabilize allocator/caches.
        let mut warm = base.clone();
        verify_all(&mut warm).expect("scaling module must pass verify_all");
        let mut best = std::time::Duration::MAX;
        for _ in 0..3 {
            let mut m = base.clone();
            let start = std::time::Instant::now();
            verify_all(&mut m).expect("scaling module must pass verify_all");
            best = best.min(start.elapsed());
        }
        best
    };
    let t_400 = measure(133); // ~400 blocks, ~400 locals in a wrapping loop
    let t_1600 = measure(533); // ~1600 blocks, ~1600 locals in a wrapping loop
    let ratio = t_1600.as_secs_f64() / t_400.as_secs_f64().max(1e-6);
    eprintln!(
        "ownership scaling small_ns={} large_ns={} ratio={ratio:.6}",
        t_400.as_nanos(), t_1600.as_nanos()
    );
    assert!(
        ratio <= 5.0,
        "expected 1600-block ownership check ({t_1600:?}) <= 5x 400-block ({t_400:?}), got {ratio:.2}x"
    );
}

#[test]
fn shared_reborrows_through_exclusive_reference_authorize_sibling_arguments() {
    let span = sp(0, 100);
    let shared = Type::Ref { mutable: false, inner: Box::new(Type::U32) };
    let exclusive = Type::Ref { mutable: true, inner: Box::new(Type::U32) };
    let mut m = Module::new("reborrow_call");
    let mut cmp = Function::new("cmp", Type::Bool, span);
    let _p0 = cmp.add_param("a", shared.clone(), false, span);
    let _p1 = cmp.add_param("b", shared.clone(), false, span);
    let cb = cmp.add_block();
    cmp.block_mut(cb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Bool(true)),
        span,
    });
    let cmp_id = m.add_function(cmp);

    let mut f = Function::new("compare_through_exclusive", Type::Bool, span);
    let owner = f.add_param("owner", Type::U32, true, span);
    let reference = f.add_local("r", exclusive, false, span);
    let lhs = f.add_local("lhs", shared.clone(), false, span);
    let rhs = f.add_local("rhs", shared, false, span);
    let result = f.add_local("result", Type::Bool, false, span);
    let entry = f.add_block();
    let next = f.add_block();
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(reference),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(owner) },
        span,
    });
    for target in [lhs, rhs] {
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(target),
            rvalue: Rvalue::Borrow { mutable: false, place: Place::local(reference).deref() },
            span,
        });
    }
    f.block_mut(entry).set_term(Terminator::Call {
        callee: Operand::FuncRef(cmp_id),
        args: vec![Operand::copy_local(lhs), Operand::copy_local(rhs)],
        dst: Some(Place::local(result)),
        next,
        span,
    });
    f.block_mut(next).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    m.add_function(f);

    verify_all(&mut m).expect("shared reborrows through the same exclusive borrow are authorized");
}

#[test]
fn independent_mutable_reborrows_and_owner_writes_still_conflict() {
    let span = sp(0, 100);
    let shared = Type::Ref { mutable: false, inner: Box::new(Type::U32) };
    let exclusive = Type::Ref { mutable: true, inner: Box::new(Type::U32) };

    let mut overlap = Function::new("overlap", Type::U32, span);
    let owner = overlap.add_param("owner", Type::U32, true, span);
    let reference = overlap.add_local("r", exclusive.clone(), false, span);
    let first = overlap.add_local("first", Type::Ref { mutable: true, inner: Box::new(Type::U32) }, false, span);
    let second = overlap.add_local("second", Type::Ref { mutable: true, inner: Box::new(Type::U32) }, false, span);
    let result = overlap.add_local("result", Type::U32, false, span);
    let entry = overlap.add_block();
    overlap.block_mut(entry).push(Statement::Assign {
        place: Place::local(reference),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(owner) },
        span,
    });
    for target in [first, second] {
        overlap.block_mut(entry).push(Statement::Assign {
            place: Place::local(target),
            rvalue: Rvalue::Borrow { mutable: true, place: Place::local(reference).deref() },
            span,
        });
    }
    overlap.block_mut(entry).push(Statement::Assign {
        place: Place::local(result),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(first).deref()),
            rhs: Operand::Copy(Place::local(second).deref()),
        },
        span,
    });
    overlap.block_mut(entry).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    let mut m = Module::new("overlap");
    m.add_function(overlap);
    let errs = verify_all(&mut m).expect_err("two live mutable reborrows overlap");
    assert!(errs.iter().any(|d| d.code == "E_ALIAS_CONFLICT"), "{errs:?}");

    let mut write = Function::new("write_owner", Type::U32, span);
    let owner = write.add_param("owner", Type::U32, true, span);
    let reference = write.add_local("r", exclusive, false, span);
    let view = write.add_local("view", shared, false, span);
    let result = write.add_local("result", Type::U32, false, span);
    let entry = write.add_block();
    write.block_mut(entry).push(Statement::Assign {
        place: Place::local(reference),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(owner) },
        span,
    });
    write.block_mut(entry).push(Statement::Assign {
        place: Place::local(view),
        rvalue: Rvalue::Borrow { mutable: false, place: Place::local(reference).deref() },
        span,
    });
    write.block_mut(entry).push(Statement::Assign {
        place: Place::local(owner),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(9))),
        span,
    });
    write.block_mut(entry).push(Statement::Assign {
        place: Place::local(result),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(view).deref())),
        span,
    });
    write.block_mut(entry).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    let mut m = Module::new("write_owner");
    m.add_function(write);
    let errs = verify_all(&mut m).expect_err("owner write overlaps live shared reborrow");
    assert!(errs.iter().any(|d| d.code == "E_ALIAS_CONFLICT"), "{errs:?}");
}

#[test]
fn table_get_mut_inherits_root_origin_through_a_borrowed_reference() {
    let span = sp(0, 100);
    let mut m = Module::new("get_mut_root");
    let etid = m.add_table_type("items", Type::U32);
    let tid = m.add_table("items", etid);

    let mut f = Function::new("move_root_while_row_live", Type::U32, span);
    let root = f.add_param("root", Type::Table(etid), true, span);
    let handle = f.add_param("handle", Type::Handle(tid), false, span);
    let reference = f.add_local(
        "r",
        Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) },
        false,
        span,
    );
    let row = f.add_local(
        "row",
        Type::Ref { mutable: true, inner: Box::new(Type::U32) },
        false,
        span,
    );
    let moved = f.add_local("moved", Type::Table(etid), false, span);
    let result = f.add_local("result", Type::U32, false, span);
    let entry = f.add_block();
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(reference),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(root) },
        span,
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(row),
        rvalue: Rvalue::TableGetMut {
            table: Place::local(reference).deref(),
            handle: Operand::copy_local(handle),
        },
        span,
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(moved),
        rvalue: Rvalue::Use(Operand::Move(Place::local(root))),
        span,
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(result),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(row).deref())),
        span,
    });
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    m.add_function(f);

    let errs = verify_all(&mut m).expect_err("moving the root table invalidates the live row");
    assert!(errs.iter().any(|d| d.code == "E_ALIAS_CONFLICT"), "{errs:?}");
}

#[test]
fn shared_call_result_does_not_inherit_exclusive_access_from_its_argument() {
    let span = sp(0, 100);
    let shared_u32 = Type::Ref { mutable: false, inner: Box::new(Type::U32) };
    let exclusive_u32 = Type::Ref { mutable: true, inner: Box::new(Type::U32) };
    let mut m = Module::new("call_result_reborrow");

    let mut helper = Function::new("shared_from_exclusive", shared_u32.clone(), span);
    helper.return_loan_shared_mask = 1;
    let helper_ref = helper.add_param("r", exclusive_u32.clone(), false, span);
    let helper_view = helper.add_local("view", shared_u32.clone(), false, span);
    let helper_entry = helper.add_block();
    helper.block_mut(helper_entry).push(Statement::Assign {
        place: Place::local(helper_view),
        rvalue: Rvalue::Borrow { mutable: false, place: Place::local(helper_ref).deref() },
        span,
    });
    helper.block_mut(helper_entry).set_term(Terminator::Return {
        value: Operand::copy_local(helper_view),
        span,
    });
    let helper_id = m.add_function(helper);

    let mut f = Function::new("read_owner_after_shared_result", Type::U32, span);
    let owner = f.add_param("owner", Type::U32, true, span);
    let reference = f.add_local("r", exclusive_u32, false, span);
    let shared = f.add_local("shared", shared_u32, false, span);
    let result = f.add_local("result", Type::U32, false, span);
    let entry = f.add_block();
    let next = f.add_block();
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(reference),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(owner) },
        span,
    });
    f.block_mut(entry).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::Move(Place::local(reference))],
        dst: Some(Place::local(shared)),
        next,
        span,
    });
    f.block_mut(next).push(Statement::Assign {
        place: Place::local(result),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(owner))),
        span,
    });
    f.block_mut(next).push(Statement::Assign {
        place: Place::local(result),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(result),
            rhs: Operand::Copy(Place::local(shared).deref()),
        },
        span,
    });
    f.block_mut(next).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    m.add_function(f);

    verify_all(&mut m).expect("a shared call result only grants shared access to its source");
}
