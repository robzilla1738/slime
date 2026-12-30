//! Independent blind adversarial CLI & GPU tests for `W02`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_debug::json::{parse_json, JsonValue};
use slime_debug::timeline::{
    from_external_writes, record_gpu_debugger, ExecutionEngine, ExternalWriteRecord,
};
use slime_gpu::{
    GpuAddressSpace, GpuBarrier, GpuExpr, GpuFunction, GpuGlobalVar, GpuLiteral, GpuModule,
    GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuStmt, GpuType,
};
use slime_replay::mini_json;
use slime_replay::request_run::{RequestArchive, RequestEvent, RequestHeader};
use slime_replay::slimerun::{LogicalHandle, RunEventKind};
use slime_vm::gpu_oracle::{GpuKernelDebugger, OracleValue};

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "slime_w02_rev_cli_{label}_{}_{nanos}",
            std::process::id()
        ));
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

/// Pretty-printed or leading-whitespace `SLMTIM01` JSON must load via `slime query`.
#[test]
fn adv_cli_loads_slmtim01_with_leading_whitespace() {
    let dir = TempDir::new("ws_json");
    let raw = from_external_writes(
        "ws_test",
        ExecutionEngine::Native,
        4096,
        &[ExternalWriteRecord {
            step: 3,
            task_id: 2,
            func_name: "write_x".to_owned(),
            file: "w.slime".to_owned(),
            line: 10,
            col: 1,
            addr: 64,
            field_path: Some("x".to_owned()),
            prev_bytes: 0u32.to_le_bytes().to_vec(),
            new_bytes: 42u32.to_le_bytes().to_vec(),
        }],
    )
    .to_json();
    let path = dir.0.join("pretty.slimerun");
    fs::write(&path, format!("\n  {raw}\n")).expect("write");

    let out = Command::new(slime_bin())
        .args([
            "query",
            path.to_str().expect("utf8"),
            "cause",
            "--target",
            "x",
            "--json",
        ])
        .output()
        .expect("run slime");
    assert!(
        out.status.success(),
        "leading-whitespace SLMTIM01 failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed = parse_json(&String::from_utf8_lossy(&out.stdout)).expect("json");
    assert_eq!(parsed.get("verdict").and_then(JsonValue::as_str), Some("found"));
}

/// CLI `history` includes rolled-back writes (`include_rolled_back: true`), so JSON/human
/// output must surface `db_tx_outcome` so agents and people can tell committed from rolled back.
#[test]
fn adv_cli_history_distinguishes_committed_from_rolled_back_tx() {
    let dir = TempDir::new("hist_tx");
    let mut arch = RequestArchive::new(RequestHeader::default());
    let h_ok = LogicalHandle { generation: 1, slot: 1 };
    let h_rb = LogicalHandle { generation: 1, slot: 2 };
    arch.events.push(RequestEvent {
        seq: 1,
        kind: RunEventKind::TxPrestate,
        task_id: 1,
        request_id: "r1".to_owned(),
        handle: Some(h_ok),
        monotonic_ns: Some(1),
        span: None,
        callers: vec!["ok_tx".to_owned()],
        payload: mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"base","columns":["state"],"pk_column":"id","schema_version":1,"rows":[{"rowid":1,"pk":"7","version":1,"cols":{"state":{"t":"text","v":"open"}}}]}]}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 2,
        kind: RunEventKind::TxCommitIntent,
        task_id: 1,
        request_id: "r1".to_owned(),
        handle: Some(h_ok),
        monotonic_ns: Some(2),
        span: None,
        callers: vec!["ok_tx".to_owned()],
        payload: mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"changes","columns":["state"],"pk_column":"id","schema_version":1,"delta":[{"op":"remove","rowid":1,"pk":"7","version":1,"cols":{"state":{"t":"text","v":"open"}}},{"op":"put","rowid":1,"pk":"7","version":2,"cols":{"state":{"t":"text","v":"paid"}}}]}]}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 3,
        kind: RunEventKind::TxOutcome,
        task_id: 1,
        request_id: "r1".to_owned(),
        handle: Some(h_ok),
        monotonic_ns: Some(3),
        span: None,
        callers: vec!["ok_tx".to_owned()],
        payload: mini_json::parse(r#"{"outcome":"committed"}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 4,
        kind: RunEventKind::TxPrestate,
        task_id: 2,
        request_id: "r2".to_owned(),
        handle: Some(h_rb),
        monotonic_ns: Some(4),
        span: None,
        callers: vec!["rb_tx".to_owned()],
        payload: mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"ref","columns":["state"],"pk_column":"id","schema_version":1,"delta":[]}]}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 5,
        kind: RunEventKind::TxCommitIntent,
        task_id: 2,
        request_id: "r2".to_owned(),
        handle: Some(h_rb),
        monotonic_ns: Some(5),
        span: None,
        callers: vec!["rb_tx".to_owned()],
        payload: mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"changes","columns":["state"],"pk_column":"id","schema_version":1,"delta":[{"op":"remove","rowid":1,"pk":"7","version":2,"cols":{"state":{"t":"text","v":"paid"}}},{"op":"put","rowid":1,"pk":"7","version":3,"cols":{"state":{"t":"text","v":"reverted"}}}]}]}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 6,
        kind: RunEventKind::TxOutcome,
        task_id: 2,
        request_id: "r2".to_owned(),
        handle: Some(h_rb),
        monotonic_ns: Some(6),
        span: None,
        callers: vec!["rb_tx".to_owned()],
        payload: mini_json::parse(r#"{"outcome":"rolled_back"}"#).expect("json"),
    });
    let path = dir.0.join("hist.slimerun");
    fs::write(&path, arch.encode().expect("encode")).expect("write");
    let out = Command::new(slime_bin())
        .args([
            "query",
            path.to_str().expect("utf8"),
            "history",
            "--target",
            "db:orders#7.state",
            "--json",
        ])
        .output()
        .expect("run slime");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let j_text = String::from_utf8_lossy(&out.stdout);
    let parsed = parse_json(&j_text).expect("json");
    let items = parsed
        .get("items")
        .and_then(JsonValue::as_array)
        .expect("items array");
    assert!(items.len() >= 2, "expected >= 2 history items, got: {j_text}");
    assert!(
        items.iter().all(|it| it.get("db_tx_outcome").is_some()),
        "history items must include db_tx_outcome to distinguish committed vs rolled_back: {j_text}"
    );
}

/// `record_gpu_debugger` must separate same-named `storage` and `workgroup` buffers when
/// linking causal overwrite edges, and keep `step` strictly non-decreasing across barriers.
#[test]
fn adv_gpu_debugger_separates_storage_and_workgroup_lineage_and_monotonic_steps() {
    let mut gm = GpuModule::new("adv_gpu");
    let st_id = gm.add_global(GpuGlobalVar {
        name: "shared_name".to_owned(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::Scalar(GpuScalar::U32)),
        source_table: None,
        source_column: None,
    });
    let wg_id = gm.add_global(GpuGlobalVar {
        name: "shared_name".to_owned(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::WorkGroup,
        ty: GpuType::Array {
            elem: Box::new(GpuType::Scalar(GpuScalar::U32)),
            len: 2,
        },
        source_table: None,
        source_column: None,
    });
    gm.add_function(GpuFunction {
        name: "k".to_owned(),
        params: Vec::new(),
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![
            GpuStmt::Assign {
                target: GpuPlace::global(st_id).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                value: GpuExpr::Literal(GpuLiteral::U32(11)),
            },
            GpuStmt::Barrier {
                barrier: GpuBarrier::WorkGroup,
                span: None,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(wg_id).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                value: GpuExpr::Literal(GpuLiteral::U32(22)),
            },
        ],
    });
    let mut globals = BTreeMap::new();
    globals.insert(
        0u32,
        OracleValue::Array(vec![OracleValue::U32(0), OracleValue::U32(0)]),
    );
    let mut dbg = GpuKernelDebugger::new(&gm, "k", [0, 0, 0], [1, 1, 1], globals, 1000)
        .expect("gpu dbg");
    let tl = record_gpu_debugger(&mut dbg, 1).expect("record gpu");
    // Ensure step values are non-decreasing across writes and barriers.
    for pair in tl.events.windows(2) {
        assert!(
            pair[0].step <= pair[1].step,
            "GPU timeline step went backwards across barrier: {} > {}",
            pair[0].step,
            pair[1].step
        );
    }
    // Storage write and workgroup write to same-named buffer must NOT be linked as overwrite.
    assert!(
        tl.flows.is_empty(),
        "storage vs workgroup buffers named `shared_name` must not share overwrite lineage: {:?}",
        tl.flows
    );
}
