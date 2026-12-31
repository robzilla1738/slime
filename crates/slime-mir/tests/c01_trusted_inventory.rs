//! Unit and integration checks for `slime_mir::trusted`.

use std::path::Path;

use slime_mir::trusted::{
    audit_mir_module, count_runtime_c_lines, parse_inventory_str,
    TrustedTier, TRUSTED_C_CORE_BUDGET_LINES,
};
const INVENTORY_TSV: &str = include_str!("../src/trusted/inventory.tsv");
use slime_mir::{
    AggregateKind, BasicBlock, BlockId, ConstValue, FuncId, Function, LocalDecl, LocalId,
    MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type,
};

#[test]
fn canonical_inventory_parses_cleanly_and_covers_tiers() {
    let inv = parse_inventory_str(INVENTORY_TSV).expect("parse canonical inventory");
    assert_eq!(inv.len(), 794, "expected 694 contracts + 56 prims + 20 inline helpers + 19 obligations + 5 rust_unsafe");
    assert_eq!(inv.iter().filter(|p| p.tier == TrustedTier::CoreTcb).count(), 57);
    assert_eq!(inv.iter().filter(|p| p.tier == TrustedTier::SysPrimitive).count(), 76);
    assert_eq!(inv.iter().filter(|p| p.tier == TrustedTier::Obligation).count(), 19);
    assert_eq!(inv.iter().filter(|p| p.tier == TrustedTier::HostCapability).count(), 637);
    assert_eq!(inv.iter().filter(|p| p.tier == TrustedTier::RustUnsafe).count(), 5);
}

#[test]
fn inventory_parser_rejects_bad_header_empty_and_duplicates() {
    assert!(parse_inventory_str("bad\n").is_err());
    let hdr = "id\tservice\ttier\tsymbol\townership\terrors\tthreads\twrapper_checks\tproof_or_test\twitness\n";
    assert!(parse_inventory_str(hdr).is_err());
    let row = "a:x\tsvc\tcore_tcb\tx\tvalue\tno error\tany thread\tcheck\tf.c\tw\n";
    assert!(parse_inventory_str(&format!("{hdr}{row}{row}")).is_err());
}

#[test]
fn runtime_c_line_counts_hold_core_budget_and_ratchets() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let counts = count_runtime_c_lines(&root);
    assert!(counts.core_hand_lines < TRUSTED_C_CORE_BUDGET_LINES);
    assert!(counts.core_hand_lines <= counts.core_ratchet_lines);
    assert!(counts.core_with_wrappers_lines < TRUSTED_C_CORE_BUDGET_LINES);
    assert!(counts.full_runtime_hand_lines <= counts.full_runtime_ratchet_lines);
}

#[test]
fn audit_mir_module_skips_unreachable_capability_function() {
    let sp = Span::synthetic();
    let mut main_fn = Function::new("main", Type::I32, sp);
    main_fn.id = FuncId(0);
    main_fn.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![],
        terminator: Terminator::Return {
            value: Operand::Const(ConstValue::I32(42)),
            span: sp,
        },
    });
    let mut dead_fn = Function::new("dead_io", Type::Unit, sp);
    dead_fn.id = FuncId(1);
    dead_fn.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![Statement::CapabilityCall {
            cap: "Fs".to_owned(),
            method: "open".to_owned(),
            args: vec![],
            dst: None,
            span: sp,
        }],
        terminator: Terminator::Trap {
            code: TrapCode::Unreachable,
            span: sp,
        },
    });
    let mut module = Module::new("reach");
    module.entry_points.push(FuncId(0));
    module.functions.push(main_fn);
    module.functions.push(dead_fn);

    let inv = parse_inventory_str(INVENTORY_TSV).expect("parse canonical inventory");
    let report = audit_mir_module("reach.slime", &module, &inv).expect("audit");
    assert_eq!(report.dependency_count, 0);
    assert!(report.services_used.is_empty());
    assert!(report.unregistered_externs.is_empty());
}

fn cap_fn(id: u32, name: &str, cap: &str, method: &str, sp: Span) -> Function {
    let mut f = Function::new(name, Type::Unit, sp);
    f.id = FuncId(id);
    f.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![Statement::CapabilityCall {
            cap: cap.to_owned(),
            method: method.to_owned(),
            args: vec![],
            dst: None,
            span: sp,
        }],
        terminator: Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        },
    });
    f
}

#[test]
fn audit_mir_module_tracks_funcrefs_cleanups_extra_args_and_cap_helpers() {
    let sp = Span::synthetic();
    let mut main_fn = Function::new("main", Type::Unit, sp);
    main_fn.id = FuncId(0);
    main_fn.locals.push(LocalDecl {
        id: LocalId(0),
        is_temporary: true,
        name: "tmp".to_owned(),
        ty: Type::Unit,
        mutable: false,
        span: sp,
    });
    main_fn.call_cleanup.insert(BlockId(0), vec![(LocalId(0), FuncId(3))]);
    main_fn.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![
            Statement::Assign {
                place: Place::local(LocalId(0)),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Tuple,
                    operands: vec![Operand::FuncRef(FuncId(2))],
                },
                span: sp,
            },
            Statement::TableRetainMut {
                table: Place::local(LocalId(0)),
                callback: FuncId(5),
                extra_args: vec![Operand::FuncRef(FuncId(4))],
                span: sp,
            },
        ],
        terminator: Terminator::Call {
            callee: Operand::FuncRef(FuncId(5)),
            args: vec![Operand::FuncRef(FuncId(1))],
            dst: None,
            next: BlockId(0),
            span: sp,
        },
    });
    let mut noop = Function::new("noop", Type::Unit, sp);
    noop.id = FuncId(5);
    noop.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![],
        terminator: Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        },
    });
    let mut test_only = cap_fn(6, "__test_0_ignored", "Tls", "server_ctx", sp);
    test_only.id = FuncId(6);

    let mut module = Module::new("indirect_reach");
    module.entry_points.push(FuncId(0));
    module.functions.push(main_fn);
    module.functions.push(cap_fn(1, "via_call_arg", "Fs", "open", sp));
    module.functions.push(cap_fn(2, "via_aggregate", "Net", "tcp_connect", sp));
    module.functions.push(cap_fn(3, "via_cleanup", "Db", "open", sp));
    module.functions.push(cap_fn(4, "via_extra_arg", "Clock", "now_ns", sp));
    module.functions.push(noop);
    module.functions.push(test_only);

    let inv = parse_inventory_str(INVENTORY_TSV).expect("parse canonical inventory");
    let report = audit_mir_module("indirect.slime", &module, &inv).expect("audit");
    let syms: Vec<&str> = report.trusted_primitives.iter().map(|e| e.symbol.as_str()).collect();
    assert!(syms.contains(&"slime_cap_fs_open"), "missing Call.args FuncRef: {syms:?}");
    assert!(syms.contains(&"slime_cap_net_tcp_connect"), "missing Aggregate FuncRef: {syms:?}");
    assert!(syms.contains(&"slime_cap_db_open"), "missing call_cleanup drop fn: {syms:?}");
    assert!(syms.contains(&"slime_cap_clock_now_ns"), "missing extra_args FuncRef: {syms:?}");
    assert!(!syms.contains(&"slime_cap_tls_server_ctx"), "leaked __test_ fn: {syms:?}");

    // Verify all 7 previously-omitted slime_cap_* helper/intrinsic exports appear.
    let mut helper_mod = Module::new("helpers");
    let mut hmain = Function::new("main", Type::Unit, sp);
    hmain.id = FuncId(0);
    hmain.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![
            Statement::CapabilityCall { cap: "Desktop".to_owned(), method: "desktopwindow_clipboard_get".to_owned(), args: vec![], dst: None, span: sp },
            Statement::CapabilityCall { cap: "Http".to_owned(), method: "encode_response".to_owned(), args: vec![], dst: None, span: sp },
            Statement::CapabilityCall { cap: "Ws".to_owned(), method: "accept_key".to_owned(), args: vec![], dst: None, span: sp },
            Statement::CapabilityCall { cap: "Process".to_owned(), method: "current_dir".to_owned(), args: vec![], dst: None, span: sp },
            Statement::CapabilityCall { cap: "Net".to_owned(), method: "internal_stream_fd".to_owned(), args: vec![], dst: None, span: sp },
        ],
        terminator: Terminator::Call {
            callee: Operand::FuncRef(FuncId(1)),
            args: vec![],
            dst: None,
            next: BlockId(0),
            span: sp,
        },
    });
    let mut net_wait_fn = Function::new("nw", Type::Unit, sp);
    net_wait_fn.id = FuncId(1);
    net_wait_fn.intrinsic = Some(MirIntrinsic::NetWait { elem_ty: Type::Unit });
    net_wait_fn.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![],
        terminator: Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp },
    });
    helper_mod.entry_points.push(FuncId(0));
    helper_mod.functions.push(hmain);
    helper_mod.functions.push(net_wait_fn);
    let hreport = audit_mir_module("helpers.slime", &helper_mod, &inv).expect("helper audit");
    let hsyms: Vec<&str> = hreport.trusted_primitives.iter().map(|e| e.symbol.as_str()).collect();
    for expected in [
        "slime_cap_desktop_free_buf",
        "slime_cap_http_free_buf",
        "slime_cap_net_internal_stream_fd",
        "slime_cap_net_wait",
        "slime_cap_process_free_buf",
        "slime_cap_process_init",
        "slime_cap_ws_free_buf",
    ] {
        assert!(hsyms.contains(&expected), "missing {expected} in {hsyms:?}");
    }

    // Empty entry_points (or test-only entry_points) must skip __test_* functions.
    let mut tmod = Module::new("tests_only");
    tmod.entry_points.push(FuncId(0));
    tmod.functions.push(cap_fn(0, "__test_0_generated_wrapper_checks", "Fs", "open", sp));
    let treport = audit_mir_module("tests_only.slime", &tmod, &inv).expect("test-only audit");
    assert_eq!(treport.dependency_count, 0, "unexpected deps: {:?}", treport.trusted_primitives);
}
