//! Round 2 independent blind adversarial tests for T07 (`slime-debug`).

use std::collections::BTreeMap;

use slime_debug::json::{parse_json, JsonValue};
use slime_debug::{
    analyze_mir_frame_visibility, audit_module_visibility, prepare_hot_swap, HotSwapOutcome,
    LiveDapConfig, LiveDapSession, StateMigrator, VarArena,
};
use slime_diagnostics::SourceMap;
use slime_gpu::{
    GpuAddressSpace, GpuBarrier, GpuBuiltin, GpuExpr, GpuFunction, GpuGlobalVar, GpuLiteral,
    GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuStmt, GpuType, GpuVecSize,
};
use slime_mir::{
    BasicBlock, BlockId, ConstValue, FuncId, Function, GlobalDef, LocalDecl, LocalId, Module,
    Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};
use slime_vm::gpu_oracle::OracleValue;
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

fn mk_func(id: u32, name: &str, locals: Vec<LocalDecl>, blocks: Vec<BasicBlock>) -> Function {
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

#[test]
fn r2_multi_file_same_basename_line3_isolated_and_retain_isolated() {
    let src_a = "fn a() -> i64 {\nlet x = 1\nx\n}\n";
    let src_b = "fn main() -> i64 {\nlet y = 2\ny\n}\n";
    let mut sm = SourceMap::new();
    let fa = sm.add_file("pkg_a/main.slime", src_a);
    let fb = sm.add_file("pkg_b/main.slime", src_b);
    let mut m = Module::new("multi");
    m.functions.push(mk_func(
        0,
        "main",
        vec![local(0, "y", Type::I64, 2)],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(0)),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(2))),
                span: Span::new(fb.0, 19, 28),
            }],
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(0))),
                span: Span::new(fb.0, 29, 30),
            },
        }],
    ));
    m.functions.push(mk_func(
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
    // Set bp on pkg_a/main.slime line 3 (never executed), then clear pkg_b/main.slime bps.
    let bp_a = send_req(
        &mut sess,
        r#"{"seq":2,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"pkg_a/main.slime"},"breakpoints":[{"line":3}]}}"#,
    );
    assert_eq!(field(at(field(field(&bp_a[0], "body"), "breakpoints"), 0), "verified").as_bool(), Some(true));
    let _ = send_req(
        &mut sess,
        r#"{"seq":3,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"pkg_b/main.slime"},"breakpoints":[]}}"#,
    );
    let cont = send_req(&mut sess, r#"{"seq":4,"type":"request","command":"continue"}"#);
    assert_eq!(
        field(field(&cont[1], "body"), "reason").as_str(),
        Some("exit"),
        "pkg_a/main.slime:3 must NOT fire on pkg_b/main.slime:3"
    );
}

#[test]
fn r2_reverse_continue_does_not_inflate_hit_condition_counter() {
    let src = "fn main() -> i64 {\nlet a = 1\nlet b = 2\nlet c = 3\na\n}\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("hits.slime", src);
    let mut m = Module::new("hits");
    m.functions.push(mk_func(
        0,
        "main",
        vec![local(0, "a", Type::I64, 2), local(1, "b", Type::I64, 3), local(2, "c", Type::I64, 4)],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(0)),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(1))),
                    span: Span::new(fid.0, 19, 28),
                },
                Statement::Assign {
                    place: Place::local(LocalId(1)),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(2))),
                    span: Span::new(fid.0, 29, 38),
                },
                Statement::Assign {
                    place: Place::local(LocalId(2)),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(3))),
                    span: Span::new(fid.0, 39, 48),
                },
            ],
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(0))),
                span: Span::new(fid.0, 49, 50),
            },
        }],
    ));
    let mut sess = LiveDapSession::new(m, sm, LiveDapConfig::default()).expect("live dap");
    let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    // Require 2 hits on line 2 (which is executed only once!).
    let _ = send_req(
        &mut sess,
        r#"{"seq":2,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"hits.slime"},"breakpoints":[{"line":2,"hitCondition":"2"}]}}"#,
    );
    // Step forward past line 2 (hits becomes 1), then reverseContinue (must NOT bump hits to 2!).
    let _ = send_req(&mut sess, r#"{"seq":3,"type":"request","command":"stepIn"}"#);
    let _ = send_req(&mut sess, r#"{"seq":4,"type":"request","command":"stepIn"}"#);
    let rev = send_req(&mut sess, r#"{"seq":5,"type":"request","command":"reverseContinue"}"#);
    assert_eq!(
        field(field(&rev[1], "body"), "reason").as_str(),
        Some("entry"),
        "reverseContinue must not bump bp.hits from 1 to 2 and hit hitCondition=2"
    );
}

#[test]
fn r2_audit_optimized_not_100pct_and_table_remove_keeps_local_live() {
    let mut sm = SourceMap::new();
    let fid = sm.add_file("opt.slime", "fn main() -> i64 {\nlet x = 1\nx\n}\n");
    let mut m = Module::new("opt");
    m.functions.push(mk_func(
        0,
        "main",
        vec![local(0, "x", Type::I64, 2)],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(0)),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(1))),
                span: Span::new(fid.0, 19, 28),
            }],
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(0))),
                span: Span::new(fid.0, 29, 30),
            },
        }],
    ));
    let rep = audit_module_visibility(&m, &sm, "release", true);
    assert_eq!(rep.recoverable_count(), 0, "optimized audit without DWARF must not claim live");
    assert_eq!(rep.explained_optimized_out_count(), 1);

    let tf = mk_func(
        0,
        "tbl",
        vec![local(0, "t", Type::I64, 1), local(1, "h", Type::I64, 1), local(2, "dst", Type::I64, 1)],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![Statement::TableTake {
                table: Place::local(LocalId(0)),
                handle: Operand::Copy(Place::local(LocalId(1))),
                dst: Place::local(LocalId(2)),
                swap: false,
                span: Span::synthetic(),
            }],
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I64(0)),
                span: Span::synthetic(),
            },
        }],
    );
    let vis = analyze_mir_frame_visibility(&tf, BlockId(0), 0, &[false, false, false], None, false);
    let t_entry = vis.iter().find(|e| e.var_name == "t").expect("t entry");
    assert_ne!(
        t_entry.visibility.kind_str(),
        "dead_after_last_use",
        "table used by TableTake must be live at stmt 0"
    );
}

#[test]
fn r2_array_pagination_over_128_and_gpu_step_past_barrier_progresses() {
    let m = Module::new("big");
    let big = Value::Array((0..150).map(Value::I64).collect());
    let mut arena = VarArena::new();
    let v = slime_debug::values::insert_value(&mut arena, None, &m, "arr", &big, 0);
    assert_eq!(arena.get(v.variables_reference).len(), 150, "must not truncate array at 128");
    assert_eq!(v.indexed_variables, Some(150));

    // Verify stateful GPU kernel stepping across a barrier makes forward progress (no infinite barrier re-hit).
    let mut gmod = GpuModule::new("bar_dbg");
    let out_id = gmod.add_global(GpuGlobalVar {
        name: "out_buf".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::Scalar(GpuScalar::U32)),
        source_table: None,
        source_column: None,
    });
    gmod.add_function(GpuFunction {
        name: "kern".into(),
        params: vec![GpuParam {
            name: "lid".into(),
            ty: GpuType::Vector {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::U32,
            },
            binding: Some(slime_gpu::GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId)),
            mutable: false,
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([2, 1, 1]),
        body: vec![
            GpuStmt::Assign {
                target: GpuPlace::global(out_id).index(GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Param(0)),
                    components: vec![0],
                }),
                value: GpuExpr::Literal(GpuLiteral::U32(1)),
            },
            GpuStmt::Barrier {
                barrier: GpuBarrier::Storage,
                span: None,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(out_id).index(GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Param(0)),
                    components: vec![0],
                }),
                value: GpuExpr::Literal(GpuLiteral::U32(2)),
            },
        ],
    });
    let mut globals = BTreeMap::new();
    globals.insert(0, OracleValue::Array(vec![OracleValue::U32(0), OracleValue::U32(0)]));
    let mut host_m = Module::new("host");
    host_m.functions.push(mk_func(
        0,
        "main",
        vec![],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![],
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I64(0)),
                span: Span::synthetic(),
            },
        }],
    ));
    let mut sess = LiveDapSession::new(host_m, SourceMap::new(), LiveDapConfig::default())
        .expect("live dap")
        .with_gpu_kernel(gmod, "kern", [1, 1, 1], globals);
    let mut saw_completed = false;
    for seq in 1..20 {
        let out = send_req(
            &mut sess,
            &format!(r#"{{"seq":{seq},"type":"request","command":"slime/inspectKernel","arguments":{{"step":true}}}}"#),
        );
        let outcome = field(field(&out[0], "body"), "outcome").as_str().unwrap_or("");
        if outcome.starts_with("completed") {
            saw_completed = true;
            break;
        }
    }
    assert!(saw_completed, "slime/inspectKernel step:true must advance past barriers to completion");
}

#[test]
fn r2_hot_swap_remaps_value_func_ids_when_new_function_inserted_before_main() {
    let mut m0 = Module::new("fnval");
    m0.globals.push(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "cb".into(),
        ty: Type::I64,
        init: ConstValue::I64(0),
        is_param: false,
        is_mut: true,
        span: Span::synthetic(),
    });
    m0.functions.push(mk_func(
        0,
        "main",
        vec![],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![],
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I64(0)),
                span: Span::synthetic(),
            },
        }],
    ));
    m0.functions.push(mk_func(
        1,
        "callee",
        vec![],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![],
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I64(7)),
                span: Span::synthetic(),
            },
        }],
    ));
    let mut vm = Vm::new(&m0);
    vm.globals[0] = Value::Func(FuncId(1));
    let cursor = vm.debug_begin(FuncId(0), vec![]).expect("begin");

    // Insert a brand-new function at index 0, shifting `main` -> 1 and `callee` -> 2.
    let mut m1 = Module::new("fnval");
    m1.globals = m0.globals.clone();
    m1.functions.push(mk_func(
        0,
        "inserted_first",
        vec![],
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![],
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I64(99)),
                span: Span::synthetic(),
            },
        }],
    ));
    let mut main_f = m0.functions[0].clone();
    main_f.id = FuncId(1);
    let mut callee_f = m0.functions[1].clone();
    callee_f.id = FuncId(2);
    m1.functions.push(main_f);
    m1.functions.push(callee_f);

    let (restored, _, _, _) = prepare_hot_swap(&vm, cursor, &m1, &StateMigrator::Identity, |_, _| Ok(()))
        .expect("prepare_hot_swap should remap FuncId cleanly");
    assert_eq!(restored.globals[0], Value::Func(FuncId(2)), "Value::Func(1) must remap to FuncId(2)");

    let mut sess = LiveDapSession::new(m0, SourceMap::new(), LiveDapConfig::default()).expect("live dap");
    let sw = sess.apply_hot_swap(m1, SourceMap::new(), &StateMigrator::Identity, |_, _| Ok(()));
    assert!(matches!(sw, HotSwapOutcome::Committed { .. }));
}
