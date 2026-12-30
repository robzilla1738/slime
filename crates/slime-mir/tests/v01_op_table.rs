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
    assert_eq!(RVALUE_TABLE.len(), 34);
    assert_eq!(STATEMENT_TABLE.len(), 27);
    assert_eq!(TERMINATOR_TABLE.len(), 7);
    assert_eq!(INTRINSIC_TABLE.len(), 47);
    assert_eq!(count, 213);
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

    for ok_backend in [BackendKind::Vm, BackendKind::Cranelift, BackendKind::LlvmNative] {
        check_backend_support(&m, ok_backend, BuildProfile::Dev)
            .unwrap_or_else(|e| panic!("{ok_backend:?} unexpectedly rejected ChanRecvWait: {e:?}"));
    }
    let errs = check_backend_support(&m, BackendKind::LlvmWasm32, BuildProfile::Release)
        .expect_err("wasm32 must reject ChanRecvWait at check time");
    assert!(
        errs.iter().any(|d| d.code == "E0426"),
        "expected E0426, got {errs:?}"
    );
    // Uncalled ChanRecvWait in release build shakes cleanly.
    let mut dead_wait = m.clone();
    dead_wait.functions[1].blocks[0].terminator = Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    };
    check_backend_support(&dead_wait, BackendKind::LlvmWasm32, BuildProfile::Release)
        .expect("unreachable ChanRecvWait must be shaken in release");
    // Unshaken Dev check flags it immediately via check_module_backend_ops.
    assert!(check_module_backend_ops(&dead_wait, BackendKind::LlvmWasm32)
        .expect_err("unshaken check must report E0426")
        .iter()
        .any(|d| d.code == "E0426"));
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
