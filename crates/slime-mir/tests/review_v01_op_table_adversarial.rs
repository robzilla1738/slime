//! Independent blind adversarial tests for V01 MIR operation-table integrity,
//! metadata consistency, and check-time backend verification.

use std::collections::BTreeSet;

use slime_mir::ops::table::{
    all_op_specs, binop_spec, binop_type_rule, cast_spec, cast_type_rule, format_op_table_json,
    format_op_table_markdown, unop_spec, unop_type_rule, BackendSupport, OpFamily, OpLowering,
    BINOP_TABLE, CAST_TABLE, INTRINSIC_TABLE, RVALUE_TABLE, STATEMENT_TABLE, TERMINATOR_TABLE,
    UNOP_TABLE,
};
use slime_mir::ops::{check_backend_support, check_module_backend_ops};
use slime_mir::{
    BackendKind, BasicBlock, BinOp, BlockId, BuildProfile, CastKind, ConstValue, Function,
    LocalDecl, LocalId, Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode,
    Type, UnOp,
};

fn dummy_fn(name: &str, ret_ty: Type, stmts: Vec<Statement>, terminator: Terminator) -> Function {
    Function {
        id: slime_mir::FuncId(0),
        name: name.into(),
        locals: vec![LocalDecl {
            id: LocalId(0),
            is_temporary: true,
            name: "_ret".into(),
            ty: ret_ty.clone(),
            mutable: true,
            span: Span::synthetic(),
        }],
        param_count: 0,
        param_takes: Vec::new(),
        carried_transfer: Vec::new(),
        ret_ty,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            stmts,
            terminator,
        }],
        entry_block: BlockId(0),
        is_pub: name == "main",
        is_no_alloc: false,
        step_budget: None,
        is_real_time: false,
        is_may_park: false,
        is_worker_blocking: false,
        is_world_ctor: false,
        is_step: false,
        is_render: false,
        gpu_stage: None,
        needs: slime_mir::CapabilitySet::new(),
        narrow_views: Default::default(),
        narrow_local_shapes: Default::default(),
        secret_locals: Default::default(),
        call_cleanup: Default::default(),
        trap_cleanup: Default::default(),
        gpu_io: Vec::new(),
        span: Span::synthetic(),
        lexical_scopes: Vec::new(),
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    }
}

#[test]
fn op_table_ids_unique_metadata_complete_and_trap_bits_consistent() {
    let mut ids = BTreeSet::new();
    let mut total = 0usize;
    for op in all_op_specs() {
        total += 1;
        assert!(ids.insert(op.id), "duplicate op id: {}", op.id);
        assert!(!op.types.trim().is_empty(), "empty types for {}", op.id);
        assert!(!op.meaning.trim().is_empty(), "empty meaning for {}", op.id);
        assert!(!op.test_ref.trim().is_empty(), "empty test_ref for {}", op.id);
        for &trap in op.traps {
            assert_eq!(
                TrapCode::from_u32(trap as u32),
                Some(trap),
                "invalid trap code on {}",
                op.id
            );
        }
        if !op.traps.is_empty() {
            assert!(
                op.effects.may_trap,
                "op {} declares traps {:?} but effects.may_trap is false",
                op.id, op.traps
            );
        }
        for backend in [
            BackendKind::Vm,
            BackendKind::Cranelift,
            BackendKind::LlvmNative,
            BackendKind::LlvmWasm32,
        ] {
            match op.backends.get(backend) {
                BackendSupport::Supported => {}
                BackendSupport::Partial(note) => {
                    assert!(!note.trim().is_empty(), "empty partial note on {} for {:?}", op.id, backend);
                }
                BackendSupport::Unsupported { code, reason } => {
                    assert!(
                        code.starts_with('E'),
                        "unsupported code `{code}` on {} for {:?} must start with 'E'",
                        op.id,
                        backend
                    );
                    assert!(!reason.trim().is_empty(), "empty unsupported reason on {} for {:?}", op.id, backend);
                }
            }
        }
    }
    assert_eq!(
        total,
        BINOP_TABLE.len()
            + UNOP_TABLE.len()
            + CAST_TABLE.len()
            + RVALUE_TABLE.len()
            + STATEMENT_TABLE.len()
            + TERMINATOR_TABLE.len()
            + INTRINSIC_TABLE.len()
    );
    assert_eq!(ids.len(), total);
}

#[test]
fn simple_ops_match_exhaustive_enum_lookups_and_all_backends() {
    let mut simple_binops = 0usize;
    for op in BINOP_TABLE {
        assert_eq!(op.family, OpFamily::BinOp);
        if op.lowering == OpLowering::Simple {
            simple_binops += 1;
            for b in [
                BackendKind::Vm,
                BackendKind::Cranelift,
                BackendKind::LlvmNative,
                BackendKind::LlvmWasm32,
            ] {
                assert_eq!(op.backends.get(b), BackendSupport::Supported, "simple {} must be supported on {:?}", op.id, b);
            }
        }
    }
    assert!(simple_binops >= 24, "expected at least 24 simple binops, got {simple_binops}");

    let mut simple_unops = 0usize;
    for op in UNOP_TABLE {
        assert_eq!(op.family, OpFamily::UnOp);
        if op.lowering == OpLowering::Simple {
            simple_unops += 1;
            for b in [
                BackendKind::Vm,
                BackendKind::Cranelift,
                BackendKind::LlvmNative,
                BackendKind::LlvmWasm32,
            ] {
                assert_eq!(op.backends.get(b), BackendSupport::Supported, "simple {} must be supported on {:?}", op.id, b);
            }
        }
    }
    assert!(simple_unops >= 19, "expected at least 19 simple unops, got {simple_unops}");

    let mut simple_casts = 0usize;
    for op in CAST_TABLE {
        assert_eq!(op.family, OpFamily::Cast);
        if op.lowering == OpLowering::Simple {
            simple_casts += 1;
            for b in [
                BackendKind::Vm,
                BackendKind::Cranelift,
                BackendKind::LlvmNative,
                BackendKind::LlvmWasm32,
            ] {
                assert_eq!(op.backends.get(b), BackendSupport::Supported, "simple {} must be supported on {:?}", op.id, b);
            }
        }
    }
    assert!(simple_casts >= 30, "expected at least 30 simple casts, got {simple_casts}");

    // Spot-check enum discriminant indexing equals spec lookup id and type rules match formatted text.
    let _ = binop_type_rule(BinOp::CheckedAdd);
    assert_eq!(binop_spec(BinOp::CheckedAdd).id, "binop.checked_add");
    assert_eq!(binop_spec(BinOp::Or).id, "binop.or");
    let _ = unop_type_rule(UnOp::CheckedNeg);
    assert_eq!(unop_spec(UnOp::CheckedNeg).id, "unop.checked_neg");
    assert_eq!(unop_spec(UnOp::VecNormalize).id, "unop.vec_normalize");
    let (src, dst) = cast_type_rule(CastKind::F32ToBits);
    assert_eq!((src, dst), (Type::F32, Type::U32));
    assert_eq!(cast_spec(CastKind::F32ToBits).id, "cast.f32_to_bits");
    assert_eq!(cast_spec(CastKind::U32ToBool).id, "cast.u32_to_bool");
}

#[test]
fn markdown_and_json_formatters_include_every_op_without_broken_escaping() {
    let md = format_op_table_markdown();
    let json = format_op_table_json();
    assert!(json.starts_with('[') && json.ends_with(']'));
    for op in all_op_specs() {
        assert!(md.contains(op.id), "markdown missing {}", op.id);
        assert!(json.contains(&format!("\"id\":\"{}\"", op.id)), "json missing {}", op.id);
    }
    // Lightweight bracket/brace/quote balance check (no extra crate dependency).
    let mut in_str = false;
    let mut escaped = false;
    let mut depth = 0isize;
    for ch in json.chars() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else {
            match ch {
                '"' => in_str = true,
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                _ => {}
            }
            assert!(depth >= 0, "negative nesting depth in op table JSON");
        }
    }
    assert!(!in_str, "unterminated string in op table JSON");
    assert_eq!(depth, 0, "unbalanced delimiters in op table JSON");
}

#[test]
fn release_check_rejects_replay_cap_reached_via_table_retain_callback() {
    let mut m = Module::new("v01_cb_replay");
    let elem = m.add_table_type("i32_row", Type::I32);
    let tid = m.add_table("rows", elem);

    let cb = dummy_fn(
        "cb_replay",
        Type::Bool,
        vec![Statement::CapabilityCall {
            cap: "Replay".into(),
            method: "tick".into(),
            args: Vec::new(),
            dst: None,
            span: Span::synthetic(),
        }],
        Terminator::Return {
            value: Operand::Const(ConstValue::Bool(true)),
            span: Span::synthetic(),
        },
    );
    let cb_id = m.add_function(cb);

    let mut main_fn = dummy_fn(
        "main",
        Type::Unit,
        vec![
            Statement::Assign {
                place: Place::local(LocalId(1)),
                rvalue: Rvalue::TableNew {
                    table_id: tid,
                    capacity: Operand::Const(ConstValue::U32(0)),
                },
                span: Span::synthetic(),
            },
            Statement::TableRetainMut {
                table: Place::local(LocalId(1)),
                callback: cb_id,
                extra_args: Vec::new(),
                span: Span::synthetic(),
            },
        ],
        Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: Span::synthetic(),
        },
    );
    main_fn.locals.push(LocalDecl {
        id: LocalId(1),
        is_temporary: true,
        name: "_tbl".into(),
        ty: Type::Table(elem),
        mutable: true,
        span: Span::synthetic(),
    });
    let main_id = m.add_function(main_fn);
    m.entry_points.push(main_id);

    let errs = check_backend_support(&m, BackendKind::LlvmWasm32, BuildProfile::Release)
        .expect_err("release check must reject Replay capability reached through TableRetainMut");
    assert!(
        errs.iter().any(|d| d.code == "E_RELEASE_DEV_CAP"),
        "expected E_RELEASE_DEV_CAP, got {errs:?}"
    );
    // Dev check allows Replay capability (only backend op restrictions apply).
    check_module_backend_ops(&m, BackendKind::Vm).expect("vm dev check should pass");
}

#[test]
fn conformance_table_has_zero_v01_gaps_remaining() {
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let toml_text = std::fs::read_to_string(repo_root.join("conformance/table.toml"))
        .expect("read conformance/table.toml");
    assert!(
        !toml_text.contains("owner = \"V01\""),
        "conformance/table.toml still contains owner = \"V01\" gaps"
    );
}
