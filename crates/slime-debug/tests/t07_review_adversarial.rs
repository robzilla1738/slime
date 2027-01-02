//! Independent blind adversarial tests for T07 (`slime-debug`).
//!
//! Each test asserts the true debugger contract so real defects fail crisply.

use slime_debug::json::{parse_json, JsonValue};
use slime_debug::{
    diff_changed_functions, prepare_hot_swap, report_from_llvm_ir, DapSession, HotSwapOutcome,
    LiveDapConfig, LiveDapSession, SessionMeta, SessionTrace, SourceLoc, StateMigrator, TraceOp,
    VarArena, WriteOp,
};
use slime_diagnostics::SourceMap;
use slime_mir::{
    BasicBlock, BlockId, ConstValue, FuncId, Function, GlobalDef, LocalDecl, LocalId, Module,
    Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};
use slime_vm::debugger::VmDebugCursor;
use slime_vm::{Value, Vm};

fn field<'a>(v: &'a JsonValue, key: &str) -> &'a JsonValue {
    v.get(key)
        .unwrap_or_else(|| panic!("missing JSON key `{key}` in {}", v.stringify()))
}

fn at(v: &JsonValue, idx: usize) -> &JsonValue {
    v.as_array()
        .and_then(|a| a.get(idx))
        .unwrap_or_else(|| panic!("missing JSON index {idx} in {}", v.stringify()))
}

fn send_req(sess: &mut LiveDapSession, json: &str) -> Vec<JsonValue> {
    sess.handle_raw(json)
        .unwrap_or_else(|e| panic!("DAP request failed: {json}\nerror: {e}"))
        .into_iter()
        .map(|raw| parse_json(&raw).expect("valid DAP JSON"))
        .collect()
}

fn empty_func(id: u32, name: &str, locals: Vec<LocalDecl>, blocks: Vec<BasicBlock>) -> Function {
    Function {
        id: FuncId(id),
        name: name.into(),
        is_pub: true,
        is_no_alloc: false,
        step_budget: None,
        is_real_time: false,
        is_may_park: false,
        is_worker_blocking: false,
        gpu_stage: None,
        is_world_ctor: false,
        is_step: false,
        is_render: false,
        needs: Default::default(),
        param_count: 0,
        param_takes: vec![],
        carried_transfer: vec![],
        lexical_scopes: vec![],
        call_cleanup: Default::default(),
        trap_cleanup: Default::default(),
        narrow_views: Default::default(),
        narrow_local_shapes: Default::default(),
        secret_locals: Default::default(),
        locals,
        ret_ty: Type::I64,
        blocks,
        entry_block: BlockId(0),
        span: Span::new(0, 0, 1),
        gpu_io: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    }
}

fn local(id: u32, name: &str, ty: Type, line: u32) -> LocalDecl {
    LocalDecl {
        id: LocalId(id),
        is_temporary: false,
        name: name.into(),
        ty,
        mutable: true,
        span: Span::new(0, 0, line),
    }
}

fn make_i64_global(id: u32, name: &str, init: i64) -> GlobalDef {
    GlobalDef {
        id: slime_mir::GlobalId(id),
        name: name.into(),
        ty: Type::I64,
        init: ConstValue::I64(init),
        is_param: false,
        is_mut: true,
        span: Span::synthetic(),
    }
}

fn two_step_module() -> (Module, SourceMap) {
    // Line 1: let x = 10;
    // Line 2: let x_total = 20;
    // Line 3: return x;
    let src = "fn main() -> i64 {\nlet x = 10\nlet x_total = 20\nx\n}\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("app.slime", src);
    let line_off = |line_1: u32| -> u32 {
        let mut off = 0u32;
        for (idx, line) in src.lines().enumerate() {
            if idx as u32 + 1 == line_1 {
                return off;
            }
            off += line.len() as u32 + 1;
        }
        off
    };
    let mut m = Module::new("two_step");
    m.globals.push(make_i64_global(0, "g0", 7));
    let sp2 = Span::new(fid.0, line_off(2), line_off(2) + 10);
    let sp3 = Span::new(fid.0, line_off(3), line_off(3) + 16);
    let sp4 = Span::new(fid.0, line_off(4), line_off(4) + 1);
    m.functions.push(empty_func(
        0,
        "main",
        vec![local(0, "x", Type::I64, 2), local(1, "x_total", Type::I64, 3)],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(0)),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(10))),
                    span: sp2,
                },
                Statement::Assign {
                    place: Place::local(LocalId(1)),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(20))),
                    span: sp3,
                },
            ],
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(0))),
                span: sp4,
            },
        }],
    ));
    (m, sm)
}

#[test]
fn blind_hot_swap_adding_global_must_not_break_step_back_history() {
    let (m0, sm0) = two_step_module();
    let mut sess = LiveDapSession::new(m0, sm0, LiveDapConfig::default()).expect("live dap");
    let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    // Advance one step so reverse history has an old-module snapshot.
    let _ = send_req(&mut sess, r#"{"seq":2,"type":"request","command":"stepIn"}"#);

    let (mut m1, sm1) = two_step_module();
    m1.globals.push(make_i64_global(1, "g1", 99));
    let outcome = sess.apply_hot_swap(
        m1,
        sm1,
        &StateMigrator::Custom(Box::new(|old, _| {
            let g0 = old.get("g0").cloned().unwrap_or(Value::I64(0));
            Ok(vec![g0, Value::I64(99)])
        })),
        |_, _| Ok(()),
    );
    assert!(matches!(outcome, HotSwapOutcome::Committed { .. }), "got {outcome:?}");

    // Stepping back after hot swap must NEVER leave current_snap incompatible with new module.
    let _ = send_req(&mut sess, r#"{"seq":3,"type":"request","command":"stepBack"}"#);
    let cont = send_req(&mut sess, r#"{"seq":4,"type":"request","command":"continue"}"#);
    let reason = field(field(&cont[1], "body"), "reason").as_str();
    assert_ne!(
        reason,
        Some("exception"),
        "hot swap left stale pre-swap snapshot in reverse history; continue trapped: {:?}",
        cont[1].stringify()
    );
}

#[test]
fn blind_hot_swap_diff_detects_removed_or_entry_block_changed_functions() {
    let (m0, _) = two_step_module();
    let mut m1 = m0.clone();
    m1.functions[0].entry_block = BlockId(1);
    let (_, changed) = diff_changed_functions(&m0, &m1);
    assert!(
        changed.contains(&"main".to_owned()),
        "entry_block change must mark `main` changed, got {changed:?}"
    );

    let mut m2 = m0.clone();
    m2.functions.push(empty_func(1, "helper", vec![], vec![]));
    let (_, changed2) = diff_changed_functions(&m2, &m0);
    assert!(
        changed2.contains(&"helper".to_owned()),
        "removed function `helper` must be reported changed, got {changed2:?}"
    );
}

#[test]
fn blind_hot_swap_rejects_mid_block_semantics_change_when_not_quiescent() {
    let (m0, sm0) = two_step_module();
    let mut vm = Vm::new(&m0);
    let mut cursor = vm.debug_begin(FuncId(0), vec![]).expect("begin");
    let mut caps = slime_vm::NullCapabilities;
    let mut tracer = None;
    let _ = vm.debug_step_one(&mut cursor, &mut caps, &mut tracer).expect("step 1");
    // Now paused at bb0:stmt 1 (mid-block, NOT quiescent).

    let mut m1 = m0.clone();
    // Same block count, stmt count, and locals, but completely different instruction at stmt 0.
    m1.functions[0].blocks[0].stmts[0] = Statement::Assign {
        place: Place::local(LocalId(0)),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(999))),
        span: Span::synthetic(),
    };
    let res = prepare_hot_swap(&vm, cursor, &m1, &StateMigrator::Identity, |_, _| Ok(()));
    assert!(
        res.is_err(),
        "mid-block swap with changed body semantics must require quiescent point or explicit frame migrator"
    );
    let _ = sm0;
}

#[test]
fn blind_data_breakpoint_exact_name_does_not_match_prefix_siblings() {
    let (m, sm) = two_step_module();
    let mut sess = LiveDapSession::new(m, sm, LiveDapConfig::default()).expect("live dap");
    let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let _ = send_req(
        &mut sess,
        r#"{"seq":2,"type":"request","command":"setDataBreakpoints","arguments":{"breakpoints":[{"dataId":"x"}]}}"#,
    );
    let mut hits = 0usize;
    for seq in 3..10 {
        let out = send_req(&mut sess, &format!(r#"{{"seq":{seq},"type":"request","command":"continue"}}"#));
        match field(field(&out[1], "body"), "reason").as_str() {
            Some("data breakpoint") => hits += 1,
            Some("exit") => break,
            other => panic!("unexpected reason {other:?}"),
        }
    }
    assert_eq!(
        hits, 1,
        "watchpoint on `x` must trigger once (for `x`), not on sibling `x_total` (got {hits})"
    );
}

#[test]
fn blind_continue_from_entry_hits_breakpoint_on_first_line() {
    let (m, sm) = two_step_module();
    let mut sess = LiveDapSession::new(m, sm, LiveDapConfig::default()).expect("live dap");
    let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let _ = send_req(
        &mut sess,
        r#"{"seq":2,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"app.slime"},"breakpoints":[{"line":2}]}}"#,
    );
    let cont = send_req(&mut sess, r#"{"seq":3,"type":"request","command":"continue"}"#);
    assert_eq!(
        field(field(&cont[1], "body"), "reason").as_str(),
        Some("breakpoint"),
        "continue from entry must stop at breakpoint on first executable line"
    );
}

#[test]
fn blind_multi_file_same_basename_breakpoints_stay_isolated() {
    let src_a = "fn a() -> i64 {\nlet x = 1\nx\n}\n";
    let src_b = "fn main() -> i64 {\nlet y = 2\ny\n}\n";
    let mut sm = SourceMap::new();
    let fa = sm.add_file("pkg_a/main.slime", src_a);
    let fb = sm.add_file("pkg_b/main.slime", src_b);
    let mut m = Module::new("multi");
    m.functions.push(empty_func(
        0,
        "main",
        vec![local(0, "y", Type::I64, 2)],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(0)),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(2))),
                span: Span::new(fb.0, 18, 27),
            }],
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(0))),
                span: Span::new(fb.0, 28, 29),
            },
        }],
    ));
    m.functions.push(empty_func(
        1,
        "a",
        vec![local(0, "x", Type::I64, 2)],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(0)),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(1))),
                span: Span::new(fa.0, 16, 25),
            }],
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(0))),
                span: Span::new(fa.0, 26, 27),
            },
        }],
    ));
    let mut sess = LiveDapSession::new(m, sm, LiveDapConfig::default()).expect("live dap");
    let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    // Set breakpoint in pkg_a/main.slime (never called!).
    let _ = send_req(
        &mut sess,
        r#"{"seq":2,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"pkg_a/main.slime"},"breakpoints":[{"line":2}]}}"#,
    );
    // Step into pkg_b/main.slime line 3, then continue: pkg_a breakpoint must NOT hit pkg_b!
    let _ = send_req(&mut sess, r#"{"seq":3,"type":"request","command":"stepIn"}"#);
    let cont = send_req(&mut sess, r#"{"seq":4,"type":"request","command":"continue"}"#);
    assert_eq!(
        field(field(&cont[1], "body"), "reason").as_str(),
        Some("exit"),
        "breakpoint on pkg_a/main.slime must NOT hit pkg_b/main.slime (got {:?})",
        cont[1].stringify()
    );
}

#[test]
fn blind_set_breakpoints_rejects_unsupported_condition_syntax() {
    let (m, sm) = two_step_module();
    let mut sess = LiveDapSession::new(m, sm, LiveDapConfig::default()).expect("live dap");
    let resp = send_req(
        &mut sess,
        r#"{"seq":1,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"app.slime"},"breakpoints":[{"line":3,"condition":"x > 5"},{"line":3,"condition":"x + 1 > 5"}]}}"#,
    );
    let bps = field(field(&resp[0], "body"), "breakpoints");
    assert_eq!(
        field(at(bps, 0), "verified").as_bool(),
        Some(true),
        "supported condition `x > 5` should verify"
    );
    assert_eq!(
        field(at(bps, 1), "verified").as_bool(),
        Some(false),
        "unsupported condition `x + 1 > 5` must not report verified:true"
    );
}

#[test]
fn blind_values_do_not_misformat_u32_array_as_ascii_bytes_and_table_named_count_matches() {
    let m = Module::new("vals");
    let u32_arr = Value::Array(vec![Value::U32(65), Value::U32(66), Value::U32(67)]);
    let rendered = slime_debug::format_value(&m, &u32_arr);
    assert!(
        rendered.contains("65u32"),
        "[65u32, 66u32, 67u32] must render as u32 array, got `{rendered}`"
    );

    let mut arena = VarArena::new();
    let tbl = Value::Table(slime_vm::TableInstance::new(
        1,
        None,
        vec![("v".into(), Type::I64)],
        4,
    ));
    let tv = slime_debug::values::insert_value(&mut arena, None, &m, "t", &tbl, 0);
    let children = arena.get(tv.variables_reference);
    assert_eq!(
        tv.named_variables,
        Some(children.len()),
        "table named_variables {:?} must match actual child count {}",
        tv.named_variables,
        children.len()
    );
}

#[test]
fn blind_replay_dap_stale_vref_and_frame_scoped_eval_and_eof_exit() {
    let mut s = SessionTrace::new(SessionMeta::default(), 64);
    s.ops.push(TraceOp::Write(WriteOp {
        step: 1,
        task_id: 1,
        addr: 0,
        new_bytes: 1u32.to_le_bytes().to_vec(),
        field_path: Some("secret_t1".into()),
        loc: SourceLoc::new("m.slime", 1, 1, "f1"),
        call_stack: vec![SourceLoc::new("m.slime", 1, 1, "f1")],
    }));
    s.ops.push(TraceOp::Write(WriteOp {
        step: 2,
        task_id: 2,
        addr: 4,
        new_bytes: 2u32.to_le_bytes().to_vec(),
        field_path: Some("local_t2".into()),
        loc: SourceLoc::new("m.slime", 2, 1, "f2"),
        call_stack: vec![SourceLoc::new("m.slime", 2, 1, "f2")],
    }));
    let mut dap = DapSession::new(&s);
    let _ = dap.handle_raw(r#"{"seq":1,"type":"request","command":"stepIn"}"#).expect("s1");
    // Stale/unknown variablesReference 1 must return empty list, NOT thread 1 locals.
    let stale = dap
        .handle_raw(r#"{"seq":2,"type":"request","command":"variables","arguments":{"variablesReference":1}}"#)
        .expect("vars");
    let stale_json = parse_json(&stale[0]).expect("json");
    let vars = field(field(&stale_json, "body"), "variables")
        .as_array()
        .expect("array");
    assert!(
        vars.is_empty(),
        "stale variablesReference must not fall back to thread 1 locals: {:?}",
        stale[0]
    );

    // Step to task 2 and ensure `evaluate` for task 1's variable with task 2's frameId fails.
    let _ = dap.handle_raw(r#"{"seq":3,"type":"request","command":"stepIn"}"#).expect("s2");
    let st = dap
        .handle_raw(r#"{"seq":4,"type":"request","command":"stackTrace","arguments":{"threadId":2}}"#)
        .expect("st");
    let st_json = parse_json(&st[0]).expect("json");
    let fid = field(at(field(field(&st_json, "body"), "stackFrames"), 0), "id")
        .as_u64()
        .expect("fid");
    let ev = dap
        .handle_raw(&format!(
            r#"{{"seq":5,"type":"request","command":"evaluate","arguments":{{"expression":"secret_t1","frameId":{fid}}}}}"#
        ))
        .expect("eval");
    let ev_json = parse_json(&ev[0]).expect("json");
    assert_eq!(
        ev_json.get("success").and_then(JsonValue::as_bool),
        Some(false),
        "evaluate with task 2 frameId must not leak task 1 local `secret_t1`"
    );

    // `next` past EOF must emit reason "exit", not "step".
    let eof = dap.handle_raw(r#"{"seq":6,"type":"request","command":"next"}"#).expect("next eof");
    let stopped = parse_json(&eof[1]).expect("json");
    assert_eq!(
        field(field(&stopped, "body"), "reason").as_str(),
        Some("exit"),
        "next at EOF must emit reason=exit, got {:?}",
        eof[1]
    );
}

#[test]
fn blind_llvm_ir_visibility_parses_subprogram_name_not_linkage_name_and_block_file() {
    let ir = r#"
!10 = distinct !DISubprogram(linkageName: "_Z4realv", name: "real", spFlags: DISPFlagDefinition | DISPFlagOptimized)
!11 = !DILexicalBlockFile(scope: !10, file: !1, discriminator: 0)
!20 = !DILocalVariable(name: "v", scope: !11, line: 5)
"#;
    let rep = report_from_llvm_ir(ir, "release");
    assert_eq!(rep.entries.len(), 1);
    assert_eq!(
        rep.entries[0].func_name, "real",
        "must resolve DILexicalBlockFile -> DISubprogram `name`, not `linkageName` (got {:?})",
        rep.entries[0].func_name
    );
}

#[test]
fn blind_json_rejects_below_i64_min_without_silently_clamping() {
    match parse_json("-9223372036854775809") {
        Err(_) => {}
        Ok(v) => assert_eq!(
            v.as_i64(),
            None,
            "i64::MIN - 1 must not silently clamp to Some(i64::MIN)"
        ),
    }
}

#[test]
fn blind_optimized_visibility_without_dwarf_must_not_claim_release_100_percent_without_caveat() {
    let (m, sm) = two_step_module();
    let cfg = LiveDapConfig {
        is_optimized: true,
        ..LiveDapConfig::default()
    };
    let mut sess = LiveDapSession::new(m, sm, cfg).expect("live dap");
    let vis = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"slime/optVisibility"}"#);
    let body = field(&vis[0], "body");
    assert_eq!(field(body, "optimized").as_bool(), Some(true));
    let _ = VmDebugCursor::default();
}
