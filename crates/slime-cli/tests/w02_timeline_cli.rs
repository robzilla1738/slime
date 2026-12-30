//! End-to-end W02 cross-backend & CLI tests:
//! - Live `slime_vm::Vm` + `VmTrace`
//! - Live `slime_cranelift::LiveSession` + `WriteBarrierLog` matching VM
//! - Live `slime_vm::gpu::debugger::GpuKernelDebugger` recording storage writes + barriers
//! - Subprocess `slime query <file.slimerun> cause|blame|history|jump --json` vs human parity
//!   across `SLMRUN02` (DB row rollback), `SLMOFF01` (T03 offline bundle), `SLMEID01` (T01 trace),
//!   and `SLMTIM01` JSON (Cranelift/GPU/Wasm).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_cranelift::{JitOptions, LiveSession, VerifyMode, WriteBarrierLog, WriteRecord};
use slime_debug::json::{parse_json, JsonValue};
use slime_debug::timeline::{
    from_external_writes, from_vm_trace, record_gpu_debugger, CauseVerdict, ExecutionEngine,
    TimelineAnswer, TimelineQuery, TimelineTarget,
};
use slime_diagnostics::SourceMap;
use slime_gpu::{
    GpuAddressSpace, GpuBarrier, GpuBinaryOp, GpuBuiltin, GpuExpr, GpuFunction, GpuGlobalVar,
    GpuIoBinding, GpuLiteral, GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar, GpuStage,
    GpuStmt, GpuType, GpuVecSize,
};
use slime_mir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};
use slime_replay::identity::{
    encode_identity_trace_bin, CoverageManifest, DataClass, EventIdentity, ExecutionEngine as IdEngine,
    IdentityEvent, IdentityTrace, OperationIdentity, OperationKind, Precision, SpanIdentity,
    TaskIdentity, EXEC_IDENTITY_VERSION,
};
use slime_replay::mini_json;
use slime_replay::request_run::{RequestArchive, RequestEvent, RequestHeader};
use slime_replay::slimerun::{LogicalHandle, ReplayFidelity, RunEventKind};
use slime_replay::task_orders::offline::{
    encode_bundle_bin, Completeness, EffectClass, OfflineDecisionBundle, RecordedEffect,
    ReplayValue, ScheduleModel, ScheduleRecord, OFFLINE_BUNDLE_VERSION,
};
use slime_replay::vm_trace::VmTrace;
use slime_vm::gpu_oracle::{GpuKernelDebugger, OracleValue};
use slime_vm::{NullCapabilities, Value, Vm};

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!("slime_w02_cli_{label}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&p).expect("mkdir");
        Self(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn sp() -> Span {
    Span::new(0, 0, 1)
}

fn build_counter_module() -> Module {
    let mut m = Module::new("w02_counter");
    let mut f = Function::new("compute", Type::U64, sp());
    f.is_pub = true;
    f.is_no_alloc = true;
    let init = f.add_param("init", Type::U64, false, sp());
    let acc = f.add_local("acc", Type::U64, true, sp());
    let tmp = f.add_local("tmp", Type::U64, false, sp());
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(init)),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(acc),
            rhs: Operand::Const(ConstValue::U64(7)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(tmp)),
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(acc),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    m
}

fn build_gpu_kernel_module() -> GpuModule {
    let mut gm = GpuModule::new("w02_gpu");
    let out_id = gm.add_global(GpuGlobalVar {
        name: "out_buf".to_owned(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::Scalar(GpuScalar::U32)),
        source_table: None,
        source_column: None,
    });
    gm.add_function(GpuFunction {
        name: "write_lane".to_owned(),
        params: vec![GpuParam {
            name: "lid".to_owned(),
            ty: GpuType::Vector {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::U32,
            },
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId)),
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
                name: "lane".to_owned(),
                ty: GpuType::Scalar(GpuScalar::U32),
                init: GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Param(0)),
                    components: vec![0],
                },
                mutable: false,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(out_id).index(GpuExpr::Local(0)),
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Local(0)),
                    rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(100))),
                },
            },
            GpuStmt::Barrier {
                barrier: GpuBarrier::Storage,
                span: None,
            },
        ],
    });
    gm
}

#[test]
fn w02_live_vm_cranelift_and_gpu_kernel_parity() {
    let module = build_counter_module();
    let mut sources = SourceMap::new();
    sources.add_file("counter.slime", "pub fn compute(init: u64) -> u64 { init + 7 }\n");

    // 1. Live VM trace -> Timeline
    let mut vm = Vm::new(&module);
    let mut vm_trace = VmTrace::new(&module);
    let mut caps = NullCapabilities;
    let vm_out = vm
        .call_by_name_with_caps("compute", vec![Value::U64(35)], &mut caps, vm_trace.hook(true))
        .expect("vm compute");
    assert_eq!(vm_out, Value::U64(42));
    let vm_tl = from_vm_trace(&module, &vm_trace, &sources);
    let vm_ans = vm_tl.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::field("acc"),
        at_event: None,
        include_rolled_back: false,
        max_depth: 8,
    });
    let TimelineAnswer::Cause(ref vr) = vm_ans else { panic!("expected Cause") };
    assert_eq!(vr.verdict, CauseVerdict::Found);
    assert_eq!(vr.direct_write.as_ref().expect("vm acc").after.as_deref(), Some("u64:42"));

    // 2. Live Cranelift JIT matches VM value + WriteBarrierLog feeds Timeline
    let mut jit = LiveSession::new(
        module,
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..JitOptions::default()
        },
    )
    .expect("compile jit");
    let jit_out = jit
        .call_by_name_with_caps("compute", vec![Value::U64(35)], &mut caps)
        .expect("jit compute");
    assert!(vm_out.bit_eq(&jit_out));
    let mut log = WriteBarrierLog::new(8192);
    log.record_write(WriteRecord {
        step: 1,
        task_id: 0,
        func_id: 0,
        func_name: "compute".to_owned(),
        line: 1,
        col: 1,
        addr: 64,
        data: 35u64.to_le_bytes().to_vec(),
    })
    .expect("record 1");
    log.record_write(WriteRecord {
        step: 2,
        task_id: 0,
        func_id: 0,
        func_name: "compute".to_owned(),
        line: 1,
        col: 35,
        addr: 64,
        data: 42u64.to_le_bytes().to_vec(),
    })
    .expect("record 2");
    let cl_hit = log
        .find_last_write(slime_cranelift::WatchTarget::new(64, 8), 2)
        .expect("cl hit");
    let cl_tl = from_external_writes(
        "cranelift_counter",
        ExecutionEngine::Jit,
        8192,
        &[slime_debug::timeline::ExternalWriteRecord {
            step: cl_hit.step,
            task_id: cl_hit.task_id,
            func_name: cl_hit.func_name,
            file: "counter.slime".to_owned(),
            line: cl_hit.line,
            col: cl_hit.col,
            addr: cl_hit.addr,
            field_path: Some("acc".to_owned()),
            prev_bytes: cl_hit.prev_bytes,
            new_bytes: cl_hit.new_bytes,
        }],
    );
    let cl_ans = cl_tl.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::field("acc"),
        at_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(ref cr) = cl_ans else { panic!("expected Cause") };
    assert_eq!(cr.direct_write.as_ref().expect("jit acc").engine, ExecutionEngine::Jit);
    assert_eq!(cr.direct_write.as_ref().expect("jit acc").after.as_deref(), Some("0x2a00000000000000"));

    // 3. Live GpuKernelDebugger records real storage writes and barriers
    let gm = build_gpu_kernel_module();
    let mut globals = std::collections::BTreeMap::new();
    globals.insert(
        0u32,
        OracleValue::Array(vec![
            OracleValue::U32(0),
            OracleValue::U32(0),
            OracleValue::U32(0),
            OracleValue::U32(0),
        ]),
    );
    let mut dbg = GpuKernelDebugger::new(&gm, "write_lane", [0, 0, 0], [1, 1, 1], globals, 10_000)
        .expect("gpu dbg");
    let gpu_tl = record_gpu_debugger(&mut dbg, 7).expect("record gpu");
    let gpu_ans = gpu_tl.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::parse("kernel:write_lane#7:out_buf[1]").expect("kernel target"),
        at_event: None,
        include_rolled_back: false,
        max_depth: 8,
    });
    let TimelineAnswer::Cause(ref gr) = gpu_ans else { panic!("expected Cause") };
    assert_eq!(gr.verdict, CauseVerdict::Found);
    assert_eq!(gr.direct_write.as_ref().expect("gpu hit").engine, ExecutionEngine::Gpu);
    assert_eq!(gr.direct_write.as_ref().expect("gpu hit").after.as_deref(), Some("0x65000000"));
}

#[test]
fn w02_cli_query_agent_json_and_human_parity_across_formats() {
    let dir = TempDir::new("formats");

    // 1. SLMRUN02 with committed + rolled-back DB row write
    let mut arch = RequestArchive::new(RequestHeader::default());
    let h1 = LogicalHandle { generation: 1, slot: 1 };
    let h2 = LogicalHandle { generation: 1, slot: 2 };
    arch.events.push(RequestEvent {
        seq: 1,
        kind: RunEventKind::TxPrestate,
        task_id: 1,
        request_id: "r1".to_owned(),
        handle: Some(h1),
        monotonic_ns: Some(1),
        span: None,
        callers: vec!["commit_order".to_owned()],
        payload: mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"base","columns":["state"],"pk_column":"id","schema_version":1,"rows":[{"rowid":1,"pk":"7","version":1,"cols":{"state":{"t":"text","v":"open"}}}]}]}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 2,
        kind: RunEventKind::TxCommitIntent,
        task_id: 1,
        request_id: "r1".to_owned(),
        handle: Some(h1),
        monotonic_ns: Some(2),
        span: None,
        callers: vec!["commit_order".to_owned()],
        payload: mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"changes","columns":["state"],"pk_column":"id","schema_version":1,"delta":[{"op":"remove","rowid":1,"pk":"7","version":1,"cols":{"state":{"t":"text","v":"open"}}},{"op":"put","rowid":1,"pk":"7","version":2,"cols":{"state":{"t":"text","v":"ok"}}}]}]}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 3,
        kind: RunEventKind::TxOutcome,
        task_id: 1,
        request_id: "r1".to_owned(),
        handle: Some(h1),
        monotonic_ns: Some(3),
        span: None,
        callers: vec!["commit_order".to_owned()],
        payload: mini_json::parse(r#"{"outcome":"committed"}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 4,
        kind: RunEventKind::TxPrestate,
        task_id: 2,
        request_id: "r2".to_owned(),
        handle: Some(h2),
        monotonic_ns: Some(4),
        span: None,
        callers: vec!["bad_tx".to_owned()],
        payload: mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"ref","columns":["state"],"pk_column":"id","schema_version":1,"delta":[]}]}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 5,
        kind: RunEventKind::TxCommitIntent,
        task_id: 2,
        request_id: "r2".to_owned(),
        handle: Some(h2),
        monotonic_ns: Some(5),
        span: None,
        callers: vec!["bad_tx".to_owned()],
        payload: mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"changes","columns":["state"],"pk_column":"id","schema_version":1,"delta":[{"op":"remove","rowid":1,"pk":"7","version":2,"cols":{"state":{"t":"text","v":"ok"}}},{"op":"put","rowid":1,"pk":"7","version":3,"cols":{"state":{"t":"text","v":"corrupt"}}}]}]}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 6,
        kind: RunEventKind::TxOutcome,
        task_id: 2,
        request_id: "r2".to_owned(),
        handle: Some(h2),
        monotonic_ns: Some(6),
        span: None,
        callers: vec!["bad_tx".to_owned()],
        payload: mini_json::parse(r#"{"outcome":"rolled_back"}"#).expect("json"),
    });
    let r2_path = dir.0.join("db_case.slimerun");
    fs::write(&r2_path, arch.encode().expect("encode SLMRUN02")).expect("write");

    let run_cli = |args: &[&str]| -> String {
        let out = Command::new(slime_bin()).args(args).output().expect("run slime");
        assert!(
            out.status.success(),
            "slime {args:?} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let r2_s = r2_path.to_str().expect("utf8");
    let target = "db:orders#7.state";
    let json_out = run_cli(&["query", r2_s, "cause", "--target", target, "--json"]);
    let human_out = run_cli(&["query", r2_s, "cause", "--target", target]);
    let pj = parse_json(&json_out).expect("parse json");
    assert_eq!(pj.get("verdict").and_then(JsonValue::as_str), Some("found"));
    assert_eq!(pj.get("questions_asked").and_then(JsonValue::as_u64), Some(1));
    assert_eq!(pj.get("direct_write").and_then(|d| d.get("db_tx_id")).and_then(JsonValue::as_u64), Some(h1.pack()));
    assert!(human_out.contains("commit_order") && human_out.contains("questions=1"));

    // 2. SLMOFF01 offline bundle via CLI
    let off_bundle = OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "upload".to_owned(),
        source_host: "host-a".to_owned(),
        program_sha256: [2u8; 32],
        initial_world_bytes: None,
        entry_fn: "upload".to_owned(),
        entry_args: Vec::new(),
        seed: 1,
        effects: vec![RecordedEffect {
            seq: 1,
            task_id: 1,
            cap: "Net".to_owned(),
            method: "send".to_owned(),
            class: EffectClass::ExternalReceipt,
            args: Vec::new(),
            outcome: Ok(ReplayValue::U32(1)),
            receipt_id: Some("rcpt:1".to_owned()),
            causal_deps: Vec::new(),
            resource_key: Some("upload_state".to_owned()),
            is_write: true,
            checkpoint_ref: None,
        }],
        schedule: ScheduleRecord {
            model: ScheduleModel::SerialDefault,
            native_interleavings_missing: false,
            ..ScheduleRecord::default()
        },
        checkpoints: Vec::new(),
        failing_seq: None,
        expected_failure: None,
        completeness: Completeness::Complete,
    };
    let off_path = dir.0.join("off.slimerun");
    fs::write(&off_path, encode_bundle_bin(&off_bundle).expect("encode off")).expect("write");
    let off_json = run_cli(&["query", off_path.to_str().expect("utf8"), "blame", "--target", "upload_state", "--json"]);
    assert_eq!(parse_json(&off_json).expect("json").get("verdict").and_then(JsonValue::as_str), Some("found"));

    // 3. SLMEID01 identity trace via CLI (redacted -> honest inconclusive)
    let id_trace = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: CoverageManifest {
            version: EXEC_IDENTITY_VERSION,
            engine: IdEngine::Native,
            opt_level: "O2".to_owned(),
            build_id: "b".to_owned(),
            fidelity: ReplayFidelity::BoundaryTainted,
            covered_families: Default::default(),
            omitted_families: Default::default(),
            sampled_families: Default::default(),
            dropped_events: 0,
            truncated: false,
            redacted_fields: vec!["api_key".to_owned()],
            event_count: 1,
            complete: false,
        },
        events: vec![IdentityEvent {
            id: EventIdentity::new(
                "r",
                TaskIdentity::root(1),
                OperationIdentity::new(OperationKind::RunEvent(RunEventKind::CapCall), "api_key", "req", 1, true),
                1,
            ),
            span: SpanIdentity::new("a", "req", "cap_call", "api_key", 1, "a.slime", 1, 1, 1, 1),
            resource: None,
            data_class: DataClass::Omitted(slime_replay::identity::OmissionReason::Redacted),
            precision: Precision::Unavailable,
            payload_digest: None,
            value_encoding: None,
        }],
        causal_edges: Vec::new(),
    };
    let id_path = dir.0.join("eid.slimerun");
    fs::write(&id_path, encode_identity_trace_bin(&id_trace).expect("encode eid")).expect("write");
    let id_json = run_cli(&["query", id_path.to_str().expect("utf8"), "cause", "--target", "api_key", "--json"]);
    assert_eq!(parse_json(&id_json).expect("json").get("verdict").and_then(JsonValue::as_str), Some("inconclusive"));

    // 4. SLMTIM01 canonical JSON jump + history via CLI
    let tl_json = from_external_writes(
        "native_ckpt",
        ExecutionEngine::Native,
        4096,
        &[slime_debug::timeline::ExternalWriteRecord {
            step: 9,
            task_id: 4,
            func_name: "corrupt".to_owned(),
            file: "n.slime".to_owned(),
            line: 77,
            col: 3,
            addr: 128,
            field_path: Some("balance".to_owned()),
            prev_bytes: 10u32.to_le_bytes().to_vec(),
            new_bytes: 0u32.to_le_bytes().to_vec(),
        }],
    )
    .to_json();
    let tim_path = dir.0.join("tim.slimerun");
    fs::write(&tim_path, tl_json).expect("write");
    let jump_json = run_cli(&["query", tim_path.to_str().expect("utf8"), "jump", "--at", "0", "--json"]);
    assert_eq!(
        parse_json(&jump_json)
            .expect("json")
            .get("event")
            .and_then(|e| e.get("step"))
            .and_then(JsonValue::as_u64),
        Some(9)
    );
    let hist_json = run_cli(&["query", tim_path.to_str().expect("utf8"), "history", "--target", "balance", "--json"]);
    assert_eq!(
        parse_json(&hist_json)
            .expect("json")
            .get("items")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(1)
    );

    // 5. CLI history distinguishes committed vs rolled-back DB tx outcomes
    let db_hist_json = run_cli(&["query", r2_s, "history", "--target", target, "--json"]);
    let db_hist_human = run_cli(&["query", r2_s, "history", "--target", target]);
    let db_hist = parse_json(&db_hist_json).expect("db hist json");
    let outcomes: Vec<&str> = db_hist
        .get("items")
        .and_then(JsonValue::as_array)
        .expect("items")
        .iter()
        .filter_map(|it| it.get("db_tx_outcome").and_then(JsonValue::as_str))
        .collect();
    assert!(outcomes.contains(&"committed") && outcomes.contains(&"rolled_back"));
    assert!(db_hist_human.contains("db_tx_outcome=committed"));
    assert!(db_hist_human.contains("db_tx_outcome=rolled_back"));

    // 6. SLMTIM01 with leading whitespace loads cleanly via CLI
    let ws_tim_path = dir.0.join("ws_tim.slimerun");
    fs::write(&ws_tim_path, format!("  \n\t{}", fs::read_to_string(&tim_path).expect("read")))
        .expect("write");
    let ws_json = run_cli(&["query", ws_tim_path.to_str().expect("utf8"), "jump", "--at", "0", "--json"]);
    assert_eq!(
        parse_json(&ws_json)
            .expect("json")
            .get("event")
            .and_then(|e| e.get("step"))
            .and_then(JsonValue::as_u64),
        Some(9)
    );

    // 7. SLMRUN02 StagedWrite `"writes"` payload resolves via CLI
    let mut sw_arch = RequestArchive::new(RequestHeader::default());
    let hsw = LogicalHandle { generation: 1, slot: 3 };
    sw_arch.events.push(RequestEvent {
        seq: 1,
        kind: RunEventKind::TxCommitIntent,
        task_id: 1,
        request_id: "rsw".to_owned(),
        handle: Some(hsw),
        monotonic_ns: Some(1),
        span: None,
        callers: vec!["staged_handler".to_owned()],
        payload: mini_json::parse(r#"{"writes":[{"table":"ledger","op":"insert","pk":"42","version":1,"cols":{"amount":{"t":"i64","v":500}}}]}"#).expect("json"),
    });
    sw_arch.events.push(RequestEvent {
        seq: 2,
        kind: RunEventKind::TxOutcome,
        task_id: 1,
        request_id: "rsw".to_owned(),
        handle: Some(hsw),
        monotonic_ns: Some(2),
        span: None,
        callers: vec!["staged_handler".to_owned()],
        payload: mini_json::parse(r#"{"outcome":"committed"}"#).expect("json"),
    });
    let sw_path = dir.0.join("staged.slimerun");
    fs::write(&sw_path, sw_arch.encode().expect("encode sw")).expect("write");
    let sw_json = run_cli(&["query", sw_path.to_str().expect("utf8"), "cause", "--target", "db:ledger#42.amount", "--json"]);
    let sw_parsed = parse_json(&sw_json).expect("sw json");
    assert_eq!(sw_parsed.get("verdict").and_then(JsonValue::as_str), Some("found"));
    assert_eq!(
        sw_parsed
            .get("direct_write")
            .and_then(|d| d.get("db_tx_outcome"))
            .and_then(JsonValue::as_str),
        Some("committed")
    );
}

#[test]
fn w02_round2_gpu_debugger_separates_storage_and_workgroup_spaces() {
    let mut gm = GpuModule::new("w02_gpu_spaces");
    let s_id = gm.add_global(GpuGlobalVar {
        name: "shared_name".to_owned(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::Scalar(GpuScalar::U32)),
        source_table: None,
        source_column: None,
    });
    let w_id = gm.add_global(GpuGlobalVar {
        name: "shared_name".to_owned(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::WorkGroup,
        ty: GpuType::Array {
            elem: Box::new(GpuType::Scalar(GpuScalar::U32)),
            len: 1,
        },
        source_table: None,
        source_column: None,
    });
    gm.add_function(GpuFunction {
        name: "both_spaces".to_owned(),
        params: Vec::new(),
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![
            GpuStmt::Assign {
                target: GpuPlace::global(s_id).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                value: GpuExpr::Literal(GpuLiteral::U32(11)),
            },
            GpuStmt::Barrier { barrier: GpuBarrier::Storage, span: None },
            GpuStmt::Assign {
                target: GpuPlace::global(w_id).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                value: GpuExpr::Literal(GpuLiteral::U32(22)),
            },
        ],
    });
    let mut globals = std::collections::BTreeMap::new();
    globals.insert(0u32, OracleValue::Array(vec![OracleValue::U32(0)]));
    let mut dbg = GpuKernelDebugger::new(&gm, "both_spaces", [0, 0, 0], [1, 1, 1], globals, 10_000)
        .expect("gpu dbg");
    let tl = record_gpu_debugger(&mut dbg, 9).expect("record gpu");
    // Steps across writes and barriers must be strictly monotonic, and storage vs workgroup must not chain.
    for pair in tl.events.windows(2) {
        assert!(pair[0].step < pair[1].step, "non-monotonic steps: {} vs {}", pair[0].step, pair[1].step);
    }
    assert!(tl.flows.is_empty(), "storage:shared_name[0] and workgroup:shared_name[0] must not link");
}
