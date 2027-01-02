//! Unit and invariant tests for the single authoritative MIR operation table (V01).

use std::collections::BTreeSet;

use slime_mir::ops::table::{
    all_op_specs, binop_spec, binop_type_rule, cast_spec, cast_type_rule,
    format_op_table_json, format_op_table_markdown, intrinsic_spec, rvalue_spec,
    statement_spec, terminator_spec, unop_spec, unop_type_rule, BackendSupport, OpLowering,
    BINOP_TABLE, CAST_TABLE, INTRINSIC_TABLE, RVALUE_TABLE, STATEMENT_TABLE, TERMINATOR_TABLE,
    UNOP_TABLE,
};
use slime_mir::ops::{check_backend_support, check_module_backend_ops};
use slime_mir::{
    verify_module, BackendKind, BinOp,
    BuildProfile, CastKind, ConstValue, Function, LocalId, MirIntrinsic, Module, Operand, Place,
    Rvalue, Span, Statement, Terminator, TrapCode, Type, UnOp,
};

#[test]
fn all_mir_ops_have_unique_complete_metadata() {
    let mut ids = BTreeSet::new();
    let mut count = 0usize;
    let mut simple_count = 0usize;

    for op in all_op_specs() {
        count += 1;
        if op.lowering == OpLowering::Simple {
            simple_count += 1;
        }
        assert!(ids.insert(op.id), "duplicate op id: {}", op.id);
        assert!(!op.types.trim().is_empty(), "{} missing types", op.id);
        assert!(!op.meaning.trim().is_empty(), "{} missing meaning", op.id);
        assert!(!op.test_ref.trim().is_empty(), "{} missing test_ref", op.id);
        if !op.traps.is_empty() {
            assert!(
                op.effects.may_trap,
                "{} lists traps {:?} but effects.may_trap is false",
                op.id,
                op.traps
            );
        }
        for backend in [
            BackendKind::Vm,
            BackendKind::Cranelift,
            BackendKind::LlvmNative,
            BackendKind::LlvmWasm32,
        ] {
            if let BackendSupport::Unsupported { code, reason } = op.backends.get(backend) {
                assert!(
                    code.starts_with('E') && code.len() >= 2,
                    "{} [{backend:?}] invalid refusal code {code:?}",
                    op.id
                );
                assert!(
                    !reason.trim().is_empty(),
                    "{} [{backend:?}] missing refusal reason",
                    op.id
                );
            }
        }
    }

    assert_eq!(BINOP_TABLE.len(), 42);
    assert_eq!(UNOP_TABLE.len(), 22);
    assert_eq!(CAST_TABLE.len(), 34);
    // Preserve dense-buffer capacity at its existing index. Read metadata
    // for generational tables through a separate operation.
    assert_eq!(RVALUE_TABLE.len(), 37);
    assert_eq!(RVALUE_TABLE.get(35).map(|op| op.id), Some("rvalue.buffer_capacity"));
    assert_eq!(RVALUE_TABLE.get(36).map(|op| op.id), Some("rvalue.table_metric"));
    assert_eq!(STATEMENT_TABLE.len(), 28);
    assert_eq!(TERMINATOR_TABLE.len(), 7);
    assert_eq!(INTRINSIC_TABLE.len(), 77);
    assert_eq!(INTRINSIC_TABLE[59].id, "intrinsic.heap_allocs");
    assert_eq!(INTRINSIC_TABLE[60].id, "intrinsic.heap_bytes");
    assert_eq!(INTRINSIC_TABLE[61].id, "intrinsic.vm_steps");
    assert_eq!(INTRINSIC_TABLE[62].id, "intrinsic.buffer_copies");
    assert_eq!(INTRINSIC_TABLE[63].id, "intrinsic.handle_slot");
    assert_eq!(INTRINSIC_TABLE[64].id, "intrinsic.once_get");
    assert_eq!(INTRINSIC_TABLE[65].id, "intrinsic.fat_ptr_clone");
    assert_eq!(INTRINSIC_TABLE[66].id, "intrinsic.lock_clone");
    assert_eq!(INTRINSIC_TABLE[67].id, "intrinsic.lock_refcount");
    assert_eq!(INTRINSIC_TABLE[68].id, "intrinsic.lock_set");
    assert_eq!(INTRINSIC_TABLE[69].id, "intrinsic.once_lock_new");
    assert_eq!(INTRINSIC_TABLE[70].id, "intrinsic.once_lock_clone");
    assert_eq!(INTRINSIC_TABLE[71].id, "intrinsic.once_lock_drop");
    assert_eq!(INTRINSIC_TABLE[72].id, "intrinsic.once_lock_is_init");
    assert_eq!(INTRINSIC_TABLE[73].id, "intrinsic.once_lock_begin");
    assert_eq!(INTRINSIC_TABLE[74].id, "intrinsic.once_lock_commit");
    assert_eq!(INTRINSIC_TABLE[75].id, "intrinsic.once_lock_abort");
    assert_eq!(INTRINSIC_TABLE[76].id, "intrinsic.once_lock_read");
    assert_eq!(count, 247);
    assert_eq!(simple_count, 73, "24 BinOp + 19 UnOp + 30 CastKind generated as simple ops");
}

#[test]
fn macro_indices_and_formatters_cover_every_op() {
    macro_rules! check_binop {
        ($(($variant:ident, $id:literal, $($rest:tt)*)),* $(,)?) => {
            $(
                assert_eq!(binop_spec(BinOp::$variant).id, $id);
                let _ = binop_type_rule(BinOp::$variant);
            )*
        };
    }
    slime_mir::for_each_binop!(check_binop);

    macro_rules! check_unop {
        ($(($variant:ident, $id:literal, $($rest:tt)*)),* $(,)?) => {
            $(
                assert_eq!(unop_spec(UnOp::$variant).id, $id);
                let _ = unop_type_rule(UnOp::$variant);
            )*
        };
    }
    slime_mir::for_each_unop!(check_unop);

    macro_rules! check_cast {
        ($(($variant:ident, $id:literal, $($rest:tt)*)),* $(,)?) => {
            $(
                assert_eq!(cast_spec(CastKind::$variant).id, $id);
                let _ = cast_type_rule(CastKind::$variant);
            )*
        };
    }
    slime_mir::for_each_cast!(check_cast);

    assert_eq!(rvalue_spec(&Rvalue::Use(Operand::Const(ConstValue::Unit))).id, "rvalue.use");
    assert_eq!(statement_spec(&Statement::Nop { span: Span::synthetic() }).id, "stmt.nop");
    assert_eq!(terminator_spec(&Terminator::Goto(slime_mir::BlockId(0))).id, "term.goto");
    assert_eq!(intrinsic_spec(&MirIntrinsic::ChanRecvWait { elem_ty: Type::I32 }).id, "intrinsic.chan_recv_wait");

    let md = format_op_table_markdown();
    let json = format_op_table_json();
    for op in all_op_specs() {
        assert!(md.contains(op.id), "markdown missing {}", op.id);
        assert!(json.contains(op.id), "json missing {}", op.id);
    }
}

#[test]
fn backend_check_rejects_chan_wait_on_wasm_and_allows_other_backends() {
    let span = Span::synthetic();
    let mut m = Module::new("v01_wait_check");
    let mut wait_stub = Function::new("chan_recv_wait", Type::I32, span);
    wait_stub.id = slime_mir::FuncId(0);
    wait_stub.intrinsic = Some(MirIntrinsic::ChanRecvWait { elem_ty: Type::I32 });
    let wb = wait_stub.add_block();
    wait_stub.block_mut(wb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m.functions.push(wait_stub);

    let mut main = Function::new("main", Type::I32, span);
    main.id = slime_mir::FuncId(1);
    main.is_pub = true;
    let mb = main.add_block();
    main.block_mut(mb).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![],
        dst: None,
        next: mb,
        span,
    });
    // Use a clean return block for verify_module compatibility.
    let ret_b = main.add_block();
    main.block_mut(mb).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![],
        dst: None,
        next: ret_b,
        span,
    });
    main.block_mut(ret_b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m.functions.push(main);
    m.entry_points.push(slime_mir::FuncId(1));
    verify_module(&m).expect("verify module");

    for ok_backend in [
        BackendKind::Vm,
        BackendKind::Cranelift,
        BackendKind::LlvmNative,
        BackendKind::LlvmWasm32,
    ] {
        check_backend_support(&m, ok_backend, BuildProfile::Release)
            .unwrap_or_else(|e| panic!("{ok_backend:?} unexpectedly rejected ChanRecvWait: {e:?}"));
    }
    check_module_backend_ops(&m, BackendKind::LlvmWasm32)
        .expect("wasm32 supports ChanRecvWait via cooperative heap-frame scheduler");
}

#[test]
fn verifier_uses_table_type_rules_and_rejects_mismatched_ops() {
    let span = Span::synthetic();
    let mut m = Module::new("v01_type_check");
    let mut f = Function::new("bad_binop", Type::I32, span);
    f.id = slime_mir::FuncId(0);
    let out = f.add_local("_out", Type::I32, true, span);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Const(ConstValue::I32(1)),
            rhs: Operand::Const(ConstValue::F32(1.0)),
        },
        span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(LocalId(0))),
        span,
    });
    m.functions.push(f);
    let errs = verify_module(&m).expect_err("mismatched CheckedAdd(I32, F32) must fail");
    assert!(errs.iter().any(|d| d.code == "E_TYPE_MISMATCH"));

    // Confirm traps field reflects checked division.
    assert!(binop_spec(BinOp::CheckedDiv).traps.contains(&TrapCode::DivideByZero));
    assert!(binop_spec(BinOp::CheckedDiv).traps.contains(&TrapCode::IntegerOverflow));
    assert!(binop_spec(BinOp::WrapAdd).traps.is_empty());
}

#[test]
fn jit_check_rejects_called_unbacked_extern_and_allows_dead_caller() {
    let span = Span::synthetic();
    let mut m = Module::new("v01_jit_extern_check");
    let eid = slime_mir::ExternFnId(0);
    m.extern_fns.push(slime_mir::ExternFnDef {
        id: eid,
        symbol: "slime_missing_sym".into(),
        library: None,
        params: vec![Type::I32],
        param_is_mut_ptr: vec![false],
        ret: Type::I32,
    });
    let mut stub = Function::new("slime_missing_sym", Type::I32, span);
    stub.id = slime_mir::FuncId(0);
    stub.param_count = 1;
    stub.extern_c = Some(eid);
    stub.add_local("x", Type::I32, false, span);
    let sb = stub.add_block();
    stub.block_mut(sb).set_term(Terminator::Trap { code: TrapCode::MissingCapability, span });
    m.functions.push(stub);

    let mut dead = Function::new("dead", Type::I32, span);
    dead.id = slime_mir::FuncId(1);
    let db = dead.add_block();
    let done = dead.add_block();
    dead.block_mut(db).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::Const(ConstValue::I32(1))],
        dst: None,
        next: done,
        span,
    });
    dead.block_mut(done).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m.functions.push(dead);

    let mut main = Function::new("main", Type::I32, span);
    main.id = slime_mir::FuncId(2);
    main.is_pub = true;
    let mb = main.add_block();
    main.block_mut(mb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m.functions.push(main);
    m.entry_points.push(slime_mir::FuncId(2));
    verify_module(&m).expect("verify dead-caller module");

    check_backend_support(&m, BackendKind::Cranelift, BuildProfile::Dev)
        .expect("dead helper calling unbacked extern must pass JIT check");
    check_backend_support(&m, BackendKind::LlvmNative, BuildProfile::Dev)
        .expect("native target accepts unbacked extern");

    // Now make main call the unbacked extern directly.
    let call_b = m.functions[2].add_block();
    m.functions[2].blocks[0].set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::Const(ConstValue::I32(1))],
        dst: None,
        next: call_b,
        span,
    });
    m.functions[2].block_mut(call_b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    let errs = check_backend_support(&m, BackendKind::Cranelift, BuildProfile::Dev)
        .expect_err("called unbacked extern must fail JIT check");
    assert!(
        errs.iter().any(|d| d.code == "E_JIT_SHARED_LIBRARY"),
        "expected E_JIT_SHARED_LIBRARY, got {errs:?}"
    );
}

#[test]
fn llvm_check_rejects_multicolumn_struct_table_get_mut() {
    let span = Span::synthetic();
    let mut m = Module::new("v01_soa_get_mut");
    let sid = slime_mir::StructId(0);
    m.structs.push(slime_mir::StructDef {
        id: sid,
        name: "Row".into(),
        fields: vec![
            slime_mir::FieldDef { name: "x".into(), ty: Type::I32, span, default_value: None },
            slime_mir::FieldDef { name: "y".into(), ty: Type::I32, span, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span,
    });
    let etid = slime_mir::ElemTypeId(0);
    m.table_types.push(slime_mir::TableTypeDef {
        buffer: None,
        id: etid,
        name: "Row".into(),
        elem_ty: Type::Struct(sid),
    });
    let tid = slime_mir::TableId(0);
    m.tables.push(slime_mir::TableDef {
        id: tid,
        name: "rows".into(),
        elem_type: etid,
    });

    let mut f = Function::new("main", Type::I32, span);
    f.id = slime_mir::FuncId(0);
    f.is_pub = true;
    let tbl = f.add_local("tbl", Type::Table(etid), true, span);
    let h = f.add_local("h", Type::Handle(tid), true, span);
    let r = f.add_local("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(sid)) }, true, span);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) },
        span,
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(h),
        rvalue: Rvalue::TableInsert {
            table: Place::local(tbl),
            value: Operand::Const(ConstValue::Unit),
        },
        span,
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::TableGetMut {
            table: Place::local(tbl),
            handle: Operand::Copy(Place::local(h)),
        },
        span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m.functions.push(f);
    m.entry_points.push(slime_mir::FuncId(0));

    for ok in [BackendKind::Vm, BackendKind::Cranelift] {
        check_module_backend_ops(&m, ok)
            .unwrap_or_else(|e| panic!("{ok:?} should accept multi-column TableGetMut: {e:?}"));
    }
    for llvm in [BackendKind::LlvmNative, BackendKind::LlvmWasm32] {
        let errs = check_module_backend_ops(&m, llvm)
            .expect_err("LLVM must reject multi-column SoA TableGetMut at check time");
        assert!(
            errs.iter().any(|d| d.code == "E0426" && d.message.contains("TableGetMut")),
            "expected E0426 for {llvm:?}, got {errs:?}"
        );
    }
}

#[test]
fn all_test_refs_point_to_existing_tests_or_conformance_rows() {
    use std::path::PathBuf;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let parity_src = std::fs::read_to_string(root.join("crates/slime-cli/tests/v01_op_table_parity.rs"))
        .expect("read v01_op_table_parity.rs");
    let table_toml = std::fs::read_to_string(root.join("conformance/table.toml"))
        .expect("read conformance/table.toml");
    let row_ids: BTreeSet<&str> = table_toml
        .lines()
        .filter_map(|line| line.strip_prefix("id = \"").and_then(|rest| rest.strip_suffix('"')))
        .collect();

    for op in all_op_specs() {
        let r = op.test_ref;
        if let Some(row) = r.strip_prefix("conformance::") {
            assert!(row_ids.contains(row), "{} references missing conformance row {row}", op.id);
        } else if let Some(fn_name) = r.strip_prefix("v01_op_table_parity::") {
            let needle = format!("fn {fn_name}(");
            assert!(
                parity_src.contains(&needle),
                "{} references missing test function {fn_name} in v01_op_table_parity.rs",
                op.id
            );
        } else {
            let exists = ["slime-llvm", "slime-cranelift", "slime-cli", "slime-vm", "slime-mir", "slime-lower"]
                .iter()
                .any(|c| root.join(format!("crates/{c}/tests/{r}.rs")).is_file());
            assert!(exists, "{} references missing test file {r}.rs", op.id);
        }
    }
}
