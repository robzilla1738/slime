//! T07 unit and subsystem tests for `slime-debug`:
//! - Exact 64-bit JSON integer codec and malformed-number rejection
//! - Rich Slime value formatting and expandable DAP trees
//! - Replay DAP depth-aware stepping, separate Watchpoints scope, exceptionInfo
//! - Honest optimized variable visibility (MIR, LLVM IR, DWARF)
//! - GPU CPU-copy kernel debugger (breakpoints, barriers, locals, globals, race detection)
//! - Device resource view inside `LiveDapSession`

use std::collections::BTreeMap;

use slime_debug::json::{parse_json, JsonValue};
use slime_debug::*;
use slime_diagnostics::SourceMap;
use slime_gpu::{
    BufferDesc, BufferUsage, GpuAddressSpace, GpuBarrier, GpuBinaryOp, GpuBuiltin, GpuExpr,
    GpuFunction, GpuGlobalVar, GpuLiteral, GpuModule, GpuParam, GpuPlace, GpuResourceTracker,
    GpuReturn, GpuScalar, GpuStage, GpuStmt, GpuType, GpuVecSize, MemoryKind,
};
use slime_mir::{
    BasicBlock, BlockId, ConstValue, EnumDef, FieldDef, FuncId, Function, GlobalDef, LocalDecl,
    LocalId, Module, Operand, Place, Rvalue, Span, Statement, StructDef, Terminator, Type,
    VariantDef,
};
use slime_vm::gpu_oracle::{GpuKernelDebugger, KernelStepOutcome, OracleError, OracleValue};
use slime_vm::{HandleValue, TableInstance, Value};

#[test]
fn json_exact_u64_i64_and_rejects_malformed_numbers() {
    let big: u64 = (1u64 << 58) + 77;
    let neg: i64 = -(1i64 << 58) - 13;
    let parsed = parse_json(&format!("{{\"u\":{big},\"i\":{neg}}}")).expect("parse exact ints");
    assert_eq!(parsed.get("u").and_then(JsonValue::as_u64), Some(big));
    assert_eq!(parsed.get("i").and_then(JsonValue::as_i64), Some(neg));
    assert_eq!(parsed.get("i").and_then(JsonValue::as_u64), None);

    for bad in ["01", "1.", "1e", "-", "1e+", "1.2.3"] {
        assert!(
            parse_json(bad).is_err(),
            "malformed JSON number `{bad}` must be rejected"
        );
    }
}

#[test]
fn value_formatter_and_tree_render_real_slime_values() {
    let mut m = Module::new("vals");
    let sid = slime_mir::StructId(0);
    m.structs.push(StructDef {
        id: sid,
        name: "Point".into(),
        fields: vec![
            FieldDef {
                name: "x".into(),
                ty: Type::I64,
                span: Span::synthetic(),
                default_value: None,
            },
            FieldDef {
                name: "y".into(),
                ty: Type::F32,
                span: Span::synthetic(),
                default_value: None,
            },
        ],
        is_copy: true,
        is_world: false,
        span: Span::synthetic(),
    });
    let eid = slime_mir::EnumId(0);
    m.enums.push(EnumDef {
        id: eid,
        name: "State".into(),
        variants: vec![
            VariantDef {
                name: "Idle".into(),
                payload: vec![],
                span: Span::synthetic(),
            },
            VariantDef {
                name: "Busy".into(),
                payload: vec![Type::U32],
                span: Span::synthetic(),
            },
        ],
        is_copy: true,
        span: Span::synthetic(),
    });

    let mut arena = VarArena::new();
    let pt = Value::Struct {
        id: sid,
        fields: vec![Value::I64(42), Value::F32(-0.0)],
    };
    let pt_var = insert_value_standalone(&mut arena, &m, "pt", &pt);
    assert_eq!(pt_var.value, "Point { x: 42i64, y: -0.0f32 }");
    assert_eq!(arena.get(pt_var.variables_reference).len(), 2);

    let st = Value::Enum {
        id: eid,
        variant: 1,
        payload: vec![Value::U32(9)],
    };
    assert_eq!(format_value(&m, &st), "State::Busy(9u32)");

    let arr = Value::Array(vec![Value::I32(1), Value::I32(2), Value::I32(3)]);
    let arr_var = insert_value_standalone(&mut arena, &m, "nums", &arr);
    assert_eq!(arr_var.value, "[1, 2, 3]");
    assert_eq!(arr_var.indexed_variables, Some(3));

    let h = Value::Handle(HandleValue {
        table_id: 3,
        slot: 7,
        gen: 2,
    });
    let h_var = insert_value_standalone(&mut arena, &m, "id", &h);
    assert_eq!(h_var.value, "id(table=3, slot=7, gen=2)");
    assert_eq!(arena.get(h_var.variables_reference).len(), 3);

    let mut tbl_inst = TableInstance::new(
        3,
        Some(sid),
        vec![("x".into(), Type::I64), ("y".into(), Type::F32)],
        8,
    );
    let _ = tbl_inst.try_insert(pt).expect("insert point");
    let tbl = Value::Table(tbl_inst);
    let tbl_var = insert_value_standalone(&mut arena, &m, "rows", &tbl);
    assert!(tbl_var.value.contains("table<Point>"));
    assert!(tbl_var.value.contains("live=1"));
    assert_eq!(tbl_var.indexed_variables, Some(1));
}

fn insert_value_standalone(
    arena: &mut VarArena,
    module: &Module,
    name: &str,
    value: &Value,
) -> DapVar {
    values::insert_value(arena, None, module, name, value, 0)
}

#[test]
fn replay_dap_depth_stepping_separate_watchpoints_and_exception_info() {
    let mut s = SessionTrace::new(SessionMeta::default(), 4096);
    s.ops.push(TraceOp::Write(WriteOp {
        step: 1,
        task_id: 1,
        addr: 0,
        new_bytes: 1u32.to_le_bytes().to_vec(),
        field_path: Some("outer_x".into()),
        loc: SourceLoc::new("m.slime", 1, 1, "outer"),
        call_stack: vec![SourceLoc::new("m.slime", 1, 1, "outer")],
    }));
    s.ops.push(TraceOp::Write(WriteOp {
        step: 2,
        task_id: 1,
        addr: 4,
        new_bytes: 2u32.to_le_bytes().to_vec(),
        field_path: Some("inner_y".into()),
        loc: SourceLoc::new("m.slime", 10, 1, "inner"),
        call_stack: vec![
            SourceLoc::new("m.slime", 10, 1, "inner"),
            SourceLoc::new("m.slime", 2, 1, "outer"),
        ],
    }));
    s.ops.push(TraceOp::Write(WriteOp {
        step: 3,
        task_id: 1,
        addr: 0,
        new_bytes: 3u32.to_le_bytes().to_vec(),
        field_path: Some("outer_x".into()),
        loc: SourceLoc::new("m.slime", 3, 1, "outer"),
        call_stack: vec![SourceLoc::new("m.slime", 3, 1, "outer")],
    }));
    s.ops.push(TraceOp::Trap(TrapInfo {
        step: 4,
        task_id: 1,
        kind: TrapKind::Overflow,
        message: "i32 overflow".into(),
        loc: SourceLoc::new("m.slime", 4, 1, "outer"),
    }));
    s.build_checkpoints(2, 2);

    let mut dap = DapSession::new(&s);
    let _ = dap.handle_raw(r#"{"seq":1,"type":"request","command":"initialize"}"#).expect("initialize");
    let _ = dap.handle_raw(r#"{"seq":2,"type":"request","command":"setDataBreakpoints","arguments":{"breakpoints":[{"dataId":"0:4"}]}}"#).expect("setDataBreakpoints");
    // Step into op 1 (outer depth=1).
    let _ = dap.handle_raw(r#"{"seq":3,"type":"request","command":"stepIn"}"#).expect("stepIn");
    assert_eq!(dap.cursor().step(), 1);
    // `next` must skip over inner (depth=2) and stop back in outer at step 3!
    let next_out = dap.handle_raw(r#"{"seq":4,"type":"request","command":"next"}"#).expect("next");
    let stopped = parse_json(&next_out[1]).expect("parse stopped json");
    assert_eq!(stopped.get("body").and_then(|b| b.get("step")).and_then(JsonValue::as_u64), Some(3));

    // Watchpoints must live in a separate scope from Locals.
    let st = dap.handle_raw(r#"{"seq":5,"type":"request","command":"stackTrace","arguments":{"threadId":1}}"#).expect("stackTrace");
    let st_json = parse_json(&st[0]).expect("parse stackTrace json");
    let fid = st_json
        .get("body")
        .and_then(|b| b.get("stackFrames"))
        .and_then(JsonValue::as_array)
        .and_then(|a| a.first())
        .and_then(|f| f.get("id"))
        .and_then(JsonValue::as_u64)
        .expect("frame id");
    let sc = dap.handle_raw(&format!(r#"{{"seq":6,"type":"request","command":"scopes","arguments":{{"frameId":{fid}}}}}"#)).expect("scopes");
    let sc_json = parse_json(&sc[0]).expect("parse scopes json");
    let scopes = sc_json
        .get("body")
        .and_then(|b| b.get("scopes"))
        .and_then(JsonValue::as_array)
        .expect("scopes array");
    assert_eq!(scopes.len(), 2);
    assert_eq!(scopes[0].get("name").and_then(JsonValue::as_str), Some("Locals"));
    assert_eq!(scopes[1].get("name").and_then(JsonValue::as_str), Some("Watchpoints"));
    let locals_ref = scopes[0].get("variablesReference").and_then(JsonValue::as_u64).expect("locals variablesReference");
    let lv = dap.handle_raw(&format!(r#"{{"seq":7,"type":"request","command":"variables","arguments":{{"variablesReference":{locals_ref}}}}}"#)).expect("variables");
    assert!(!lv[0].contains("\"name\":\"watch\""));

    // Continue to trap and check exceptionInfo + exit on further continue.
    let _ = dap.handle_raw(r#"{"seq":8,"type":"request","command":"continue"}"#).expect("continue to trap");
    let exc = dap.handle_raw(r#"{"seq":9,"type":"request","command":"exceptionInfo"}"#).expect("exceptionInfo");
    assert!(exc[0].contains("overflow"));
    assert!(exc[0].contains("i32 overflow"));
    let eof = dap.handle_raw(r#"{"seq":10,"type":"request","command":"continue"}"#).expect("continue to exit");
    assert!(eof[1].contains("\"reason\":\"exit\""));
}

#[test]
fn optimized_visibility_reports_live_const_register_spilled_and_out_honestly() {
    let ir = r#"
define i32 @calc(i32 %a) !dbg !10 {
  call void @llvm.dbg.declare(metadata ptr %l0, metadata !20, metadata !DIExpression()), !dbg !11
  call void @llvm.dbg.value(metadata i32 42, metadata !21, metadata !DIExpression()), !dbg !11
  call void @llvm.dbg.value(metadata i32 poison, metadata !22, metadata !DIExpression()), !dbg !11
  ret i32 42
}
!10 = distinct !DISubprogram(name: "calc", spFlags: DISPFlagDefinition | DISPFlagOptimized)
!20 = !DILocalVariable(name: "a", arg: 1, scope: !10, line: 1)
!21 = !DILocalVariable(name: "folded", scope: !10, line: 2)
!22 = !DILocalVariable(name: "dead_tmp", scope: !10, line: 3)
"#;
    let rep = report_from_llvm_ir(ir, "release");
    assert!(rep.is_optimized);
    assert_eq!(rep.entries.len(), 3);
    assert_eq!(rep.recoverable_count(), 2);
    assert_eq!(rep.explained_optimized_out_count(), 1);
    let dead = rep.entries.iter().find(|e| e.var_name == "dead_tmp").expect("dead_tmp entry");
    assert_eq!(dead.func_name, "calc");
    assert_eq!(dead.visibility.kind_str(), "optimized_out");
    assert!(dead.visibility.describe().contains("optimized out"));

    let dw = report_from_dwarf(
        "release",
        true,
        &[
            DwarfVarRecord {
                func_name: "f".into(),
                var_name: "r".into(),
                decl_line: 1,
                is_param: true,
                location_kind: DwarfLocationKind::Register("reg0".into()),
            },
            DwarfVarRecord {
                func_name: "f".into(),
                var_name: "s".into(),
                decl_line: 2,
                is_param: false,
                location_kind: DwarfLocationKind::StackSlot("fbreg(-8)".into()),
            },
            DwarfVarRecord {
                func_name: "f".into(),
                var_name: "gone".into(),
                decl_line: 3,
                is_param: false,
                location_kind: DwarfLocationKind::Missing,
            },
        ],
    );
    assert_eq!(dw.recoverable_count(), 2);
    assert_eq!(dw.explained_optimized_out_count(), 1);
    assert!(dw.to_json().contains("\"status\":\"optimized_out\""));
}

#[test]
fn gpu_kernel_cpu_debugger_steps_breaks_hits_barrier_and_catches_race() {
    let mut gmod = GpuModule::new("dbg_kern");
    let out_id = gmod.add_global(GpuGlobalVar {
        name: "out_buf".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::Scalar(GpuScalar::U32)),
        source_table: None,
        source_column: None,
    });
    let wg_id = gmod.add_global(GpuGlobalVar {
        name: "scratch".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::WorkGroup,
        ty: GpuType::Array {
            elem: Box::new(GpuType::Scalar(GpuScalar::U32)),
            len: 4,
        },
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
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([2, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "lane".into(),
                ty: GpuType::Scalar(GpuScalar::U32),
                init: GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Param(0)),
                    components: vec![0],
                },
                mutable: false,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(wg_id).index(GpuExpr::Local(0)),
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Local(0)),
                    rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(10))),
                },
            },
            GpuStmt::Barrier {
                barrier: GpuBarrier::WorkGroup,
                span: None,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(out_id).index(GpuExpr::Local(0)),
                value: GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(wg_id)),
                    index: Box::new(GpuExpr::Local(0)),
                },
            },
        ],
    });

    let mut globals = BTreeMap::new();
    globals.insert(
        0,
        OracleValue::Array(vec![OracleValue::U32(0), OracleValue::U32(0)]),
    );
    let mut kdbg = GpuKernelDebugger::new(&gmod, "kern", [0, 0, 0], [1, 1, 1], globals, 10_000)
        .expect("init kernel debugger");
    kdbg.set_step_breakpoints([2]);
    let hit = kdbg.continue_run().expect("run to step breakpoint");
    match hit {
        KernelStepOutcome::Stepped {
            stmt_index,
            hit_breakpoint: true,
            ..
        } => assert_eq!(stmt_index, 2),
        other => panic!("expected step breakpoint, got {other:?}"),
    }
    let invs = kdbg.invocations();
    assert_eq!(invs.len(), 2);
    assert!(invs[0].locals.iter().any(|(n, v)| n == "lane" && *v == OracleValue::U32(0)));

    // Continue through barrier to completion.
    let done = kdbg.continue_run().expect("finish kernel");
    assert!(matches!(done, KernelStepOutcome::Completed { barriers: 1, .. }));
    assert_eq!(
        kdbg.globals().get("out_buf"),
        Some(&OracleValue::Array(vec![OracleValue::U32(10), OracleValue::U32(11)]))
    );

    // Verify race detection triggers on missing barrier / conflicting write.
    let mut race_mod = GpuModule::new("race_kern");
    let r_out = race_mod.add_global(GpuGlobalVar {
        name: "shared".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::Scalar(GpuScalar::U32)),
        source_table: None,
        source_column: None,
    });
    race_mod.add_function(GpuFunction {
        name: "racy".into(),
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
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(r_out).index(GpuExpr::Literal(GpuLiteral::U32(0))),
            value: GpuExpr::Swizzle {
                base: Box::new(GpuExpr::Param(0)),
                components: vec![0],
            },
        }],
    });
    let mut rglobals = BTreeMap::new();
    rglobals.insert(0, OracleValue::Array(vec![OracleValue::U32(0)]));
    let mut rdbg = GpuKernelDebugger::new(&race_mod, "racy", [0, 0, 0], [1, 1, 1], rglobals, 1000)
        .expect("init race dbg");
    let err = rdbg.continue_run().expect_err("must detect data race");
    assert!(matches!(err, OracleError::DataRace { .. }), "got {err:?}");
}

#[test]
fn live_dap_exposes_device_tracker_stats_and_gpu_kernel_inspection() {
    let mut m = Module::new("dev_view");
    m.globals.push(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "counter".into(),
        ty: Type::I64,
        init: ConstValue::I64(7),
        is_param: false,
        is_mut: true,
        span: Span::synthetic(),
    });
    m.functions.push(Function {
        id: FuncId(0),
        name: "main".into(),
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
        locals: vec![LocalDecl {
            id: LocalId(0),
            is_temporary: false,
            name: "x".into(),
            ty: Type::I64,
            mutable: false,
            span: Span::new(0, 0, 1),
        }],
        ret_ty: Type::I64,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(0)),
                rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(0)),
                span: Span::new(0, 0, 1),
            }],
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(0))),
                span: Span::new(0, 0, 1),
            },
        }],
        entry_block: BlockId(0),
        span: Span::new(0, 0, 1),
        gpu_io: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    });
    let mut sm = SourceMap::new();
    sm.add_file("dev.slime", "fn main() -> i64 { counter }\n");

    let mut tracker = GpuResourceTracker::new(4096);
    let _buf = tracker
        .allocate_buffer(BufferDesc {
            label: "particles".into(),
            byte_size: 256,
            usage: BufferUsage::STORAGE.union(BufferUsage::COPY_DST),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("alloc buffer");

    let mut session = LiveDapSession::new(m, sm, LiveDapConfig::default())
        .expect("init live dap")
        .with_device_tracker(tracker);

    let dev = session
        .handle_raw(r#"{"seq":1,"type":"request","command":"slime/deviceView"}"#)
        .expect("deviceView");
    let dj = parse_json(&dev[0]).expect("parse deviceView json");
    let dbody = dj.get("body").expect("deviceView body");
    assert_eq!(dbody.get("live_buffers").and_then(JsonValue::as_u64), Some(1));
    assert_eq!(dbody.get("active_bytes").and_then(JsonValue::as_u64), Some(256));
    assert_eq!(dbody.get("device_lost").and_then(JsonValue::as_bool), Some(false));

    let hv = session
        .handle_raw(r#"{"seq":2,"type":"request","command":"slime/heapView"}"#)
        .expect("heapView");
    assert!(hv[0].contains("\"reserved_bytes\""));
    let tv = session
        .handle_raw(r#"{"seq":3,"type":"request","command":"slime/taskWaitChain"}"#)
        .expect("taskWaitChain");
    assert!(tv[0].contains("\"cycles\":[]"));
}

#[test]
fn round2_regressions_json_values_replay_dap_llvm_ir_and_hot_swap_diff() {
    // #10: JSON must reject i64::MIN - 1 and u64::MAX + 1 instead of silently clamping.
    assert!(parse_json("-9223372036854775809").is_err());
    assert!(parse_json("18446744073709551616").is_err());
    assert_eq!(
        parse_json("-9223372036854775808").ok().and_then(|v| v.as_i64()),
        Some(i64::MIN)
    );
    assert_eq!(
        parse_json("18446744073709551615").ok().and_then(|v| v.as_u64()),
        Some(u64::MAX)
    );

    // #7: u32 arrays stay numeric (never ASCII bytes) and Table named_variables matches child count.
    let m = Module::new("r2");
    let mut arena = VarArena::new();
    let arr = Value::Array(vec![Value::U32(65), Value::U32(66), Value::U32(67)]);
    assert_eq!(format_value(&m, &arr), "[65u32, 66u32, 67u32]");
    let mut tbl = TableInstance::new(1, Some(slime_mir::StructId(0)), vec![("k".into(), Type::U32)], 4);
    let _ = tbl
        .try_insert(Value::Struct {
            id: slime_mir::StructId(0),
            fields: vec![Value::U32(9)],
        })
        .expect("insert");
    let tv = insert_value_standalone(&mut arena, &m, "tbl", &Value::Table(tbl));
    assert_eq!(tv.named_variables, Some(arena.get(tv.variables_reference).len()));

    // #8: Replay DAP rejects stale vref fallback, scopes evaluate by frameId, and emits exit at EOF.
    let mut s = SessionTrace::new(SessionMeta::default(), 4096);
    s.ops.push(TraceOp::Write(WriteOp {
        step: 1,
        task_id: 1,
        addr: 0,
        new_bytes: 1u32.to_le_bytes().to_vec(),
        field_path: Some("secret_t1".into()),
        loc: SourceLoc::new("m.slime", 1, 1, "t1"),
        call_stack: vec![SourceLoc::new("m.slime", 1, 1, "t1")],
    }));
    s.ops.push(TraceOp::Write(WriteOp {
        step: 2,
        task_id: 2,
        addr: 4,
        new_bytes: 2u32.to_le_bytes().to_vec(),
        field_path: Some("local_t2".into()),
        loc: SourceLoc::new("m.slime", 2, 1, "t2"),
        call_stack: vec![SourceLoc::new("m.slime", 2, 1, "t2")],
    }));
    s.build_checkpoints(2, 2);
    let mut dap = DapSession::new(&s);
    let _ = dap.handle_raw(r#"{"seq":1,"type":"request","command":"initialize"}"#).expect("init");
    let _ = dap.handle_raw(r#"{"seq":2,"type":"request","command":"stepIn"}"#).expect("step1");
    let _ = dap.handle_raw(r#"{"seq":3,"type":"request","command":"stepIn"}"#).expect("step2");
    let stale = dap.handle_raw(r#"{"seq":4,"type":"request","command":"variables","arguments":{"variablesReference":1}}"#).expect("stale vref");
    assert!(stale[0].contains("\"variables\":[]"), "got {}", stale[0]);
    let st2 = parse_json(&dap.handle_raw(r#"{"seq":5,"type":"request","command":"stackTrace","arguments":{"threadId":2}}"#).expect("st2")[0]).expect("parse st2");
    let fid2 = st2.get("body").and_then(|b| b.get("stackFrames")).and_then(JsonValue::as_array).and_then(|a| a.first()).and_then(|f| f.get("id")).and_then(JsonValue::as_u64).expect("fid2");
    let ev_cross = parse_json(&dap.handle_raw(&format!(r#"{{"seq":6,"type":"request","command":"evaluate","arguments":{{"expression":"secret_t1","frameId":{fid2}}}}}"#)).expect("eval cross")[0]).expect("parse eval");
    assert_eq!(ev_cross.get("success").and_then(JsonValue::as_bool), Some(false));
    let eof_next = dap.handle_raw(r#"{"seq":7,"type":"request","command":"next"}"#).expect("next eof");
    assert!(eof_next[1].contains("\"reason\":\"exit\""), "got {}", eof_next[1]);
    let eof_step = dap.handle_raw(r#"{"seq":8,"type":"request","command":"stepIn"}"#).expect("stepIn eof");
    assert!(eof_step[1].contains("\"reason\":\"exit\""), "got {}", eof_step[1]);

    // #9: LLVM IR visibility handles linkageName, filename, and DILexicalBlockFile cleanly.
    let ir = r#"
!10 = distinct !DISubprogram(linkageName: "__pkg_a__calc", filename: "a.slime", name: "calc", spFlags: DISPFlagDefinition | DISPFlagOptimized)
!11 = !DILexicalBlockFile(scope: !10, file: !1, discriminator: 0)
!20 = !DILocalVariable(name: "v", scope: !11, line: 4)
"#;
    let rep = report_from_llvm_ir(ir, "release");
    assert_eq!(rep.entries.len(), 1);
    assert_eq!(rep.entries[0].func_name, "calc");
    let mut mod_opt = Module::new("opt");
    mod_opt.functions.push(Function {
        id: FuncId(0),
        name: "main".into(),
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
        param_count: 1,
        param_takes: vec![],
        carried_transfer: vec![],
        lexical_scopes: vec![],
        call_cleanup: Default::default(),
        trap_cleanup: Default::default(),
        narrow_views: Default::default(),
        narrow_local_shapes: Default::default(),
        secret_locals: Default::default(),
        locals: vec![LocalDecl {
            id: LocalId(0),
            is_temporary: false,
            name: "x".into(),
            ty: Type::I64,
            mutable: false,
            span: Span::new(0, 0, 1),
        }],
        ret_ty: Type::I64,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![],
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(0))),
                span: Span::new(0, 0, 1),
            },
        }],
        entry_block: BlockId(0),
        span: Span::new(0, 0, 1),
        gpu_io: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    });
    let sm = SourceMap::new();
    let opt_rep = audit_module_visibility(&mod_opt, &sm, "release", true);
    assert_eq!(opt_rep.recoverable_count(), 0);
    assert_eq!(opt_rep.explained_optimized_out_count(), 1);

    // #2: diff_changed_functions detects removed functions, entry_block, and signature changes.
    let mut mod_b = mod_opt.clone();
    mod_b.functions[0].entry_block = BlockId(1);
    let (_, changed) = diff_changed_functions(&mod_opt, &mod_b);
    assert_eq!(changed, vec!["main".to_owned()]);
    let mut mod_c = mod_opt.clone();
    mod_c.functions.clear();
    let (old_ids, changed_rm) = diff_changed_functions(&mod_opt, &mod_c);
    assert_eq!(old_ids, vec![FuncId(0)]);
    assert_eq!(changed_rm, vec!["main".to_owned()]);
}

#[test]
fn round3_gpu_step_advances_past_barrier_and_rejects_chained_condition() {
    let mut gmod = GpuModule::new("barrier_kern");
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
        name: "b_kern".into(),
        params: vec![GpuParam {
            name: "lid".into(),
            ty: GpuType::Vector {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::U32,
            },
            binding: Some(slime_gpu::GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId)),
            mutable: false,
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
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

    let mut m = Module::new("bhost");
    m.functions.push(Function {
        id: FuncId(0),
        name: "main".into(),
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
        locals: vec![],
        ret_ty: Type::I64,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![],
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I64(0)),
                span: Span::new(0, 0, 1),
            },
        }],
        entry_block: BlockId(0),
        span: Span::new(0, 0, 1),
        gpu_io: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    });
    let mut sm = SourceMap::new();
    sm.add_file("b.slime", "fn main() -> i64 { 0i64 }\n");
    let mut globals = BTreeMap::new();
    globals.insert(
        0,
        OracleValue::Array(vec![OracleValue::U32(0), OracleValue::U32(0)]),
    );
    let mut sess = LiveDapSession::new(m, sm, LiveDapConfig::default())
        .expect("init live dap")
        .with_gpu_kernel(gmod, "b_kern", [1, 1, 1], globals);

    let mut saw_barrier = false;
    let mut completed = false;
    for seq in 1..20 {
        let resp = sess
            .handle_raw(&format!(
                r#"{{"seq":{seq},"type":"request","command":"slime/inspectKernel","arguments":{{"step":true}}}}"#
            ))
            .expect("inspectKernel step");
        let j = parse_json(&resp[0]).expect("parse inspectKernel");
        let outcome = j
            .get("body")
            .and_then(|b| b.get("outcome"))
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        if outcome.starts_with("barrier ") {
            saw_barrier = true;
        }
        if outcome.starts_with("completed ") {
            completed = true;
            break;
        }
    }
    assert!(saw_barrier, "expected to pause at storage barrier");
    assert!(completed, "stepping past barrier must complete within 19 steps");

    let bad_cond = sess
        .handle_raw(r#"{"seq":30,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"b.slime"},"breakpoints":[{"line":1,"condition":"x == 1==2"}]}}"#)
        .expect("setBreakpoints chained condition");
    let bj = parse_json(&bad_cond[0]).expect("parse bp resp");
    let verified = bj
        .get("body")
        .and_then(|b| b.get("breakpoints"))
        .and_then(JsonValue::as_array)
        .and_then(|a| a.first())
        .and_then(|b| b.get("verified"))
        .and_then(JsonValue::as_bool);
    assert_eq!(verified, Some(false), "chained condition must be rejected");
}
