//! Independent blind adversarial tests for L11 allocation, ZST layouts,
//! wasm32 free-list reuse, and pure no-heap symbol omission.
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    BinOp, ConstValue, ElemTypeId, FieldDef, FuncId, Function, Module, Operand, Place, Rvalue,
    Span, Statement, StructDef, StructId, TableDef, TableId, TableTypeDef, Terminator, Type,
};

fn build_pure_no_heap_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("pure_no_heap");
    let mut f = Function::new("add_pure", Type::I64, sp);
    f.id = FuncId(0);
    f.is_pub = true;
    f.is_no_alloc = true;
    let a = f.add_param("a", Type::I64, false, sp);
    let b = f.add_param("b", Type::I64, false, sp);
    let r = f.add_local("r", Type::I64, false, sp);
    let entry = f.add_block();
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(a)),
            rhs: Operand::Copy(Place::local(b)),
        },
        span: sp,
    });
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(r)),
        span: sp,
    });
    m.functions.push(f);
    m.entry_points.push(FuncId(0));
    m
}

fn build_zst_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("zst_col_tbl");
    let empty_sid = StructId(0);
    m.structs.push(StructDef {
        id: empty_sid,
        name: "Empty".into(),
        fields: vec![],
        is_copy: true,
        is_world: false,
        span: sp,
    });
    let etid = ElemTypeId(0);
    m.table_types.push(TableTypeDef {
        buffer: None,
        id: etid,
        name: "Empty".into(),
        elem_ty: Type::Struct(empty_sid),
    });
    let tid = TableId(0);
    m.tables.push(TableDef {
        id: tid,
        name: "zsts".into(),
        elem_type: etid,
    });
    let mut f = Function::new("main", Type::I32, sp);
    f.id = FuncId(0);
    f.is_pub = true;
    let c = f.add_local("c", Type::Columns(etid), true, sp);
    let t = f.add_local("t", Type::Table(etid), true, sp);
    let entry = f.add_block();
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::ColumnsNew {
            elem_type: etid,
            capacity: Operand::Const(ConstValue::U32(8)),
        },
        span: sp,
    });
    f.block_mut(entry).push(Statement::ColumnsReserve {
        columns: Place::local(c),
        additional: Operand::Const(ConstValue::U32(16)),
        span: sp,
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::TableNew {
            table_id: tid,
            capacity: Operand::Const(ConstValue::U32(4)),
        },
        span: sp,
    });
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp,
    });
    m.functions.push(f);
    m.entry_points.push(FuncId(0));
    m
}

fn build_pair_columns_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("wasm_try_alloc_check");
    let pair_sid = StructId(0);
    m.structs.push(StructDef {
        id: pair_sid,
        name: "Pair".into(),
        fields: vec![
            FieldDef {
                name: "a".into(),
                ty: Type::I64,
                default_value: None,
                span: sp,
            },
            FieldDef {
                name: "b".into(),
                ty: Type::I64,
                default_value: None,
                span: sp,
            },
        ],
        is_copy: true,
        is_world: false,
        span: sp,
    });
    let petid = ElemTypeId(0);
    m.table_types.push(TableTypeDef {
        buffer: None,
        id: petid,
        name: "Pair".into(),
        elem_ty: Type::Struct(pair_sid),
    });
    let mut f = Function::new("main", Type::I32, sp);
    f.id = FuncId(0);
    f.is_pub = true;
    let c = f.add_local("c", Type::Columns(petid), true, sp);
    let entry = f.add_block();
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::ColumnsNew {
            elem_type: petid,
            capacity: Operand::Const(ConstValue::U32(4)),
        },
        span: sp,
    });
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp,
    });
    m.functions.push(f);
    m.entry_points.push(FuncId(0));
    m
}

#[test]
fn pure_no_heap_native_and_wasm_omit_allocator_symbols() {
    let m = build_pure_no_heap_module();
    let native_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        host_allocator: false,
        ..CodegenOptions::default()
    };
    let native_ir = emit_module(&m, &native_opts).expect("native emit").llvm_ir;
    for sym in ["@malloc", "@free", "@__slime_alloc", "@__slime_try_alloc", "@__slime_bump_alloc"] {
        assert!(!native_ir.contains(sym), "native pure no-heap IR must not contain {sym}");
    }

    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        host_allocator: false,
        ..CodegenOptions::default()
    };
    let wasm_ir = emit_module(&m, &wasm_opts).expect("wasm emit").llvm_ir;
    for sym in ["@__slime_alloc", "@__slime_try_alloc", "@__slime_bump_alloc", "@__slime_free_head"] {
        assert!(!wasm_ir.contains(sym), "wasm pure no-heap IR must not contain {sym}");
    }
}

#[test]
fn zst_columns_and_table_emit_valid_zero_data_alloc_ir() {
    let mz = build_zst_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&mz, &opts).expect("zst emit").llvm_ir;
    let col_new = ir
        .split("define internal %slime.Columns @__slime_col0_new")
        .nth(1)
        .expect("missing col0_new")
        .split("\n}\n")
        .next()
        .expect("missing col0_new body");
    assert!(!col_new.contains("__slime_alloc"), "all-ZST columns_new must not allocate: {col_new}");
    let tbl_new = ir
        .split("define internal %slime.Table @__slime_tbl0_new")
        .nth(1)
        .expect("missing tbl0_new")
        .split("\n}\n")
        .next()
        .expect("missing tbl0_new body");
    assert!(
        !tbl_new.contains("getelementptr ptr, ptr %cols"),
        "all-ZST table_new must not allocate column buffer: {tbl_new}"
    );
}

#[test]
fn wasm_try_alloc_reuses_freelist() {
    let mw = build_pair_columns_module();
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&mw, &opts).expect("wasm emit").llvm_ir;
    let body = ir
        .split("define internal ptr @__slime_try_alloc(")
        .nth(1)
        .expect("missing @__slime_try_alloc")
        .split("\n}\n")
        .next()
        .expect("missing @__slime_try_alloc body");
    assert!(
        body.contains("@__slime_free_head"),
        "wasm32 @__slime_try_alloc must reuse @__slime_free_head:\n{body}"
    );
    assert!(body.contains("divide:"), "wasm32 @__slime_try_alloc must split oversized free blocks");
    assert!(body.contains("@__slime_try_alloc_aligned"), "must fall back to fallible growth");
    assert!(!body.contains("@__slime_trap"), "must remain fallible (never trap)");
}
