//! Independent blind adversarial tests for C01 trusted inventory, MIR
//! reachability auditing, line-count accounting, and `check_contracts.py` gates.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_mir::trusted::{
    audit_from_symbols, audit_mir_module, count_runtime_c_lines, format_trusted_json,
    parse_inventory_str, TrustedTier, TRUSTED_C_CORE_BUDGET_LINES,
};
use slime_mir::{
    AggregateKind, BasicBlock, BlockId, ConstValue, FuncId, Function, LocalDecl, LocalId,
    MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type,
    VtableDef, VtableId,
};

const INVENTORY_TSV: &str = include_str!("../src/trusted/inventory.tsv");

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slime_c01_rev_mir_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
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
        terminator: Terminator::Trap {
            code: TrapCode::Unreachable,
            span: sp,
        },
    });
    f
}

#[test]
fn audit_mir_module_tracks_funcrefs_in_args_aggregates_cleanup_and_vtables() {
    let sp = Span::synthetic();
    let inv = parse_inventory_str(INVENTORY_TSV).expect("parse inventory");

    // 1. FuncRef passed directly in Terminator::Call.args
    let mut main_arg = Function::new("main", Type::Unit, sp);
    main_arg.id = FuncId(0);
    main_arg.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![],
        terminator: Terminator::Call {
            callee: Operand::FuncRef(FuncId(1)),
            args: vec![Operand::FuncRef(FuncId(2))],
            dst: None,
            next: BlockId(0),
            span: sp,
        },
    });
    let mut apply = Function::new("apply", Type::Unit, sp);
    apply.id = FuncId(1);
    apply.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![],
        terminator: Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        },
    });
    let mut m1 = Module::new("call_arg");
    m1.entry_points.push(FuncId(0));
    m1.functions
        .extend([main_arg, apply, cap_fn(2, "hidden_fs", "Fs", "open", sp)]);
    let r1 = audit_mir_module("call_arg.slime", &m1, &inv).expect("audit call_arg");
    assert!(
        r1.trusted_primitives
            .iter()
            .any(|e| e.symbol == "slime_cap_fs_open"),
        "expected slime_cap_fs_open in {:?}",
        r1.trusted_primitives
    );

    // 2. FuncRef stored inside Rvalue::Aggregate
    let mut main_agg = Function::new("main", Type::Unit, sp);
    main_agg.id = FuncId(0);
    main_agg.locals.push(LocalDecl {
        id: LocalId(0),
        name: "tmp".to_owned(),
        ty: Type::Unit,
        mutable: false,
        span: sp,
        is_temporary: false,
    });
    main_agg.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![Statement::Assign {
            place: Place::local(LocalId(0)),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: vec![Operand::FuncRef(FuncId(1))],
            },
            span: sp,
        }],
        terminator: Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        },
    });
    let mut m2 = Module::new("agg");
    m2.entry_points.push(FuncId(0));
    m2.functions
        .extend([main_agg, cap_fn(1, "hidden_net", "Net", "tcp_connect", sp)]);
    let r2 = audit_mir_module("agg.slime", &m2, &inv).expect("audit agg");
    assert!(
        r2.trusted_primitives
            .iter()
            .any(|e| e.symbol == "slime_cap_net_tcp_connect"),
        "expected slime_cap_net_tcp_connect in {:?}",
        r2.trusted_primitives
    );

    // 3. call_cleanup drop function holding Db capability call
    let mut main_clean = Function::new("main", Type::Unit, sp);
    main_clean.id = FuncId(0);
    main_clean
        .call_cleanup
        .insert(BlockId(0), vec![(LocalId(0), FuncId(1))]);
    main_clean.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![],
        terminator: Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        },
    });
    let mut m3 = Module::new("cleanup");
    m3.entry_points.push(FuncId(0));
    m3.functions
        .extend([main_clean, cap_fn(1, "drop_db", "Db", "open", sp)]);
    let r3 = audit_mir_module("cleanup.slime", &m3, &inv).expect("audit cleanup");
    assert!(
        r3.trusted_primitives
            .iter()
            .any(|e| e.symbol == "slime_cap_db_open"),
        "expected slime_cap_db_open in {:?}",
        r3.trusted_primitives
    );

    // 4. FatPtrMake vtable methods and drop_fn
    let mut main_vt = Function::new("main", Type::Unit, sp);
    main_vt.id = FuncId(0);
    main_vt.intrinsic = Some(MirIntrinsic::FatPtrMake {
        fat_struct: slime_mir::StructId(0),
        vtable: VtableId(0),
        data_ty: Type::Unit,
        owned: false,
    });
    let mut m4 = Module::new("vtable");
    m4.entry_points.push(FuncId(0));
    m4.vtables.push(VtableDef {
        id: VtableId(0),
        concrete_ty: Type::Unit,
        methods: vec![FuncId(1)],
        drop_fn: Some(FuncId(2)),
    });
    m4.functions.extend([
        main_vt,
        cap_fn(1, "vt_http", "Http", "encode_response", sp),
        cap_fn(2, "vt_drop_ws", "Ws", "wssession_close_frame", sp),
    ]);
    let r4 = audit_mir_module("vtable.slime", &m4, &inv).expect("audit vtable");
    let syms4: BTreeSet<&str> = r4
        .trusted_primitives
        .iter()
        .map(|e| e.symbol.as_str())
        .collect();
    assert!(syms4.contains("slime_cap_http_encode_response"));
    assert!(syms4.contains("slime_cap_http_free_buf"));
    assert!(syms4.contains("slime_cap_ws_wssession_close_frame"));
    assert!(syms4.contains("slime_cap_ws_free_buf"));
}

#[test]
fn audit_covers_all_seven_cap_helpers_filters_test_entries_and_labels_line_sources() {
    let sp = Span::synthetic();
    let inv = parse_inventory_str(INVENTORY_TSV).expect("parse inventory");

    let mut main_fn = Function::new("main", Type::Unit, sp);
    main_fn.id = FuncId(0);
    main_fn.blocks.push(BasicBlock {
        id: BlockId(0),
        stmts: vec![
            Statement::CapabilityCall {
                cap: "Desktop".to_owned(),
                method: "desktopwindow_clipboard_get".to_owned(),
                args: vec![],
                dst: None,
                span: sp,
            },
            Statement::CapabilityCall {
                cap: "Http".to_owned(),
                method: "encode_response".to_owned(),
                args: vec![],
                dst: None,
                span: sp,
            },
            Statement::CapabilityCall {
                cap: "Net".to_owned(),
                method: "internal_stream_fd".to_owned(),
                args: vec![],
                dst: None,
                span: sp,
            },
            Statement::CapabilityCall {
                cap: "Net".to_owned(),
                method: "wait".to_owned(),
                args: vec![],
                dst: None,
                span: sp,
            },
            Statement::CapabilityCall {
                cap: "Process".to_owned(),
                method: "current_dir".to_owned(),
                args: vec![],
                dst: None,
                span: sp,
            },
            Statement::CapabilityCall {
                cap: "Ws".to_owned(),
                method: "accept_key".to_owned(),
                args: vec![],
                dst: None,
                span: sp,
            },
        ],
        terminator: Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        },
    });
    let test_fn = cap_fn(1, "__test_0_should_be_skipped", "Fs", "open", sp);

    let mut m = Module::new("caps");
    m.entry_points.extend([FuncId(0), FuncId(1)]);
    m.functions.extend([main_fn, test_fn]);

    let report = audit_mir_module("caps.slime", &m, &inv).expect("audit caps");
    let syms: BTreeSet<&str> = report
        .trusted_primitives
        .iter()
        .map(|e| e.symbol.as_str())
        .collect();
    for expected in [
        "slime_cap_desktop_free_buf",
        "slime_cap_http_free_buf",
        "slime_cap_net_internal_stream_fd",
        "slime_cap_net_wait",
        "slime_cap_process_free_buf",
        "slime_cap_process_init",
        "slime_cap_ws_free_buf",
    ] {
        assert!(syms.contains(expected), "missing {expected} in {syms:?}");
    }
    assert!(
        !syms.contains("slime_cap_fs_open"),
        "test entry point leaked into audit: {syms:?}"
    );
    assert_eq!(report.line_counts_source, "ratchet_ceiling");

    let counts = count_runtime_c_lines(&repo_root());
    let measured = audit_from_symbols(
        "caps.slime",
        "mir_reachable",
        &inv,
        Default::default(),
        Default::default(),
    )
    .expect("audit_from_symbols")
    .with_line_counts(counts);
    assert_eq!(measured.line_counts_source, "measured");
    assert!(measured.core_c_lines < TRUSTED_C_CORE_BUDGET_LINES);
    let json = format_trusted_json(&measured);
    assert!(json.contains("\"line_counts_source\": \"measured\""));
}

#[test]
fn inventory_covers_inline_helpers_and_rejects_unaccounted_rust_unsafe() {
    let root = repo_root();
    let inv = parse_inventory_str(INVENTORY_TSV).expect("parse inventory");
    let inv_syms: BTreeSet<&str> = inv.iter().map(|p| p.symbol.as_str()).collect();
    let prim_h = fs::read_to_string(root.join("runtime/slime-rt-c/slime_primitives.h"))
        .expect("read slime_primitives.h");

    // Every SLIME_PRIM_INLINE helper must appear in inventory.tsv.
    let mut inline_count = 0usize;
    for line in prim_h.lines() {
        if line.starts_with("SLIME_PRIM_INLINE ") {
            let before_paren = line.split('(').next().expect("paren");
            let sym = before_paren
                .split_whitespace()
                .last()
                .expect("symbol")
                .trim_start_matches('*');
            assert!(
                inv_syms.contains(sym),
                "SLIME_PRIM_INLINE helper `{sym}` missing from inventory.tsv"
            );
            inline_count += 1;
        }
    }
    assert!(inline_count >= 20, "expected >=20 inline helpers, got {inline_count}");

    // Every rust_unsafe row must point to a real test file, not itself or "unsafe".
    for p in inv.iter().filter(|p| p.tier == TrustedTier::RustUnsafe) {
        assert_ne!(p.witness, "unsafe");
        assert!(
            p.proof_or_test.contains("/tests/")
                || p.proof_or_test.ends_with("_tests.rs")
                || p.proof_or_test.ends_with("tests.rs"),
            "rust_unsafe {} points to non-test {}",
            p.id,
            p.proof_or_test
        );
    }

    // Core/prim/obligation tiers must never cite check_contracts.py or interop server.
    for p in inv.iter().filter(|p| {
        matches!(
            p.tier,
            TrustedTier::CoreTcb | TrustedTier::SysPrimitive | TrustedTier::Obligation
        )
    }) {
        assert!(!p.proof_or_test.ends_with("check_contracts.py"), "{}", p.id);
        assert!(!p.proof_or_test.ends_with("tls_interop_server.c"), "{}", p.id);
    }
}

#[test]
fn check_contracts_blocks_cpp_bypass_keyword_witness_and_prod_proof_file() {
    let root = repo_root();
    let td = TempDir::new("cc_neg");
    let inv_text = fs::read_to_string(root.join("crates/slime-mir/src/trusted/inventory.tsv"))
        .expect("read inventory");
    let mut lines: Vec<String> = inv_text.lines().map(str::to_owned).collect();

    // 1. Keyword witness "return" rejected.
    let mut kw_lines = lines.clone();
    let mut cols: Vec<String> = kw_lines[1].split('\t').map(str::to_owned).collect();
    cols[9] = "return".to_owned();
    kw_lines[1] = cols.join("\t");
    let kw_path = td.0.join("kw.tsv");
    fs::write(&kw_path, kw_lines.join("\n") + "\n").expect("write kw.tsv");
    let out = Command::new("python3")
        .current_dir(&root)
        .args([
            "runtime/contracts/check_contracts.py",
            "--trusted-only",
            "--inventory",
            kw_path.to_str().expect("utf-8"),
        ])
        .output()
        .expect("run kw check");
    assert!(!out.status.success(), "keyword witness 'return' must fail");

    // 2. Production source file as proof_or_test rejected.
    let mut prod_lines = lines.clone();
    let mut pcols: Vec<String> = prod_lines[1].split('\t').map(str::to_owned).collect();
    pcols[8] = "runtime/slime-rt-c/slime_rt.c".to_owned();
    pcols[9] = "slime_alloc".to_owned();
    prod_lines[1] = pcols.join("\t");
    let prod_path = td.0.join("prod.tsv");
    fs::write(&prod_path, prod_lines.join("\n") + "\n").expect("write prod.tsv");
    let out = Command::new("python3")
        .current_dir(&root)
        .args([
            "runtime/contracts/check_contracts.py",
            "--trusted-only",
            "--inventory",
            prod_path.to_str().expect("utf-8"),
        ])
        .output()
        .expect("run prod check");
    assert!(!out.status.success(), "production file witness must fail");

    // 3. check_contracts.py cited for core_tcb rejected.
    let mut core_cc = lines.clone();
    let core_idx = core_cc
        .iter()
        .position(|l| l.contains("\tcore_tcb\t"))
        .expect("core_tcb row");
    let mut ccols: Vec<String> = core_cc[core_idx].split('\t').map(str::to_owned).collect();
    assert_eq!(ccols[2], "core_tcb");
    ccols[8] = "runtime/contracts/check_contracts.py".to_owned();
    ccols[9] = "validate".to_owned();
    core_cc[core_idx] = ccols.join("\t");
    let cc_path = td.0.join("core_cc.tsv");
    fs::write(&cc_path, core_cc.join("\n") + "\n").expect("write core_cc.tsv");
    let out = Command::new("python3")
        .current_dir(&root)
        .args([
            "runtime/contracts/check_contracts.py",
            "--trusted-only",
            "--inventory",
            cc_path.to_str().expect("utf-8"),
        ])
        .output()
        .expect("run core_cc check");
    assert!(!out.status.success(), "check_contracts.py for core_tcb must fail");

    // 4. Missing SLIME_PRIM_INLINE helper rejected.
    lines.retain(|l| !l.starts_with("slime-rt-c:slime_prim_bump_next_offset\t"));
    let miss_path = td.0.join("miss_inline.tsv");
    fs::write(&miss_path, lines.join("\n") + "\n").expect("write miss_inline.tsv");
    let out = Command::new("python3")
        .current_dir(&root)
        .args([
            "runtime/contracts/check_contracts.py",
            "--trusted-only",
            "--inventory",
            miss_path.to_str().expect("utf-8"),
        ])
        .output()
        .expect("run miss_inline check");
    assert!(!out.status.success(), "missing inline helper must fail");

    // 5. .cpp/.hpp lines are counted (not bypassed) via direct python import check.
    let fake_dir = td.0.join("fake_rt");
    fs::create_dir_all(&fake_dir).expect("mkdir fake_rt");
    fs::write(fake_dir.join("evil.cpp"), "int a;\n".repeat(10_000)).expect("write evil.cpp");
    fs::write(fake_dir.join("evil.hpp"), "int b;\n".repeat(10_000)).expect("write evil.hpp");
    fs::write(fake_dir.join("ok.c"), "int c;\n").expect("write ok.c");
    let py = format!(
        "import sys, pathlib; sys.path.insert(0, 'runtime/contracts'); import check_contracts as cc; n = cc._count_service_c_lines(pathlib.Path(r'{}'), skip_generated=True); assert n == 20001, n",
        fake_dir.display()
    );
    let out = Command::new("python3")
        .current_dir(&root)
        .args(["-c", &py])
        .output()
        .expect("run cpp count check");
    assert!(
        out.status.success(),
        "expected cpp/hpp lines counted:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
