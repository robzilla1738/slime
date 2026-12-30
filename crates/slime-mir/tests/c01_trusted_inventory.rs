//! Unit and integration checks for `slime_mir::trusted`.

use std::path::Path;

use slime_mir::trusted::{
    audit_mir_module, count_runtime_c_lines, parse_inventory_str,
    TrustedTier, TRUSTED_C_CORE_BUDGET_LINES,
};
const INVENTORY_TSV: &str = include_str!("../src/trusted/inventory.tsv");
use slime_mir::{
    BasicBlock, BlockId, ConstValue, FuncId, Function, Module, Operand, Span, Statement,
    Terminator, TrapCode, Type,
};

#[test]
fn canonical_inventory_parses_cleanly_and_covers_tiers() {
    let inv = parse_inventory_str(INVENTORY_TSV).expect("parse canonical inventory");
    assert_eq!(inv.len(), 711, "expected 631 contracts + 56 prims + 19 obligations + 5 rust_unsafe");
    assert_eq!(inv.iter().filter(|p| p.tier == TrustedTier::CoreTcb).count(), 56);
    assert_eq!(inv.iter().filter(|p| p.tier == TrustedTier::SysPrimitive).count(), 56);
    assert_eq!(inv.iter().filter(|p| p.tier == TrustedTier::Obligation).count(), 19);
    assert_eq!(inv.iter().filter(|p| p.tier == TrustedTier::HostCapability).count(), 575);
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
