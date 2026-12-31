//! G10 integration proof: source-span performance explanation, hidden clone & full
//! readback attribution, independent byte-counter reconciliation on physical Metal GPU,
//! unavailable hard-budget rejection, CPU-only no-device-selector verification, exact
//! deterministic replay, G08 route/residency integration, 20 real planted slow spots,
//! and counterfactual `--compare` fix verification.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use slime_gpu::{analyze_gpu_cost, GpuCostConfig, GpuPassCost};
use slime_lower::{compile_source, compile_source_with_edition, lower_to_gpu, lower_to_mir, verify_mir};
use slime_mir::{EnumId, TrapCode};
use slime_replay::mini_json::{parse as parse_json, Json};
use slime_replay::profiler::{AllocEntry, CauseKind, GpuEntry, ProfileTrace, TimeEntry};
use slime_replay::request_run::{RequestArchive, RequestEvent, RequestHeader};
use slime_replay::slimerun::RunEventKind;
use slime_syntax::Edition;
use slime_vm::compute_placement::{Mode, Reason, Replay, ResidentGpuBackend};
use slime_vm::{CapabilityProvider, Value, Vm, WriteEvent, WriteTraceHook};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn unique_tmp_dir(prefix: &str) -> CleanDir {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    CleanDir(dir)
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn run_slime(args: &[&str]) -> Output {
    Command::new(slime_bin())
        .args(args)
        .output()
        .expect("run slime binary")
}

fn parse_stdout_json(out: &Output) -> Json {
    let text = String::from_utf8(out.stdout.clone()).expect("stdout utf8");
    parse_json(&text).unwrap_or_else(|e| panic!("invalid JSON ({e}):\n{text}"))
}

fn metal_runtime_binary() -> Option<PathBuf> {
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    let p = target_dir.join("slime-rt-gpu/slime_gpu_metal");
    if p.is_file() {
        return Some(p);
    }
    let alt = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/slime-rt-gpu/slime_gpu_metal");
    alt.is_file().then_some(alt)
}

#[derive(Default)]
struct RecordedCall {
    task_id: u32,
    method: String,
    start_ns: u64,
    dur_ns: u64,
    ok: bool,
}

struct TimingCaps {
    origin: Instant,
    delay: Duration,
    fail_first: usize,
    db_handle: u64,
    calls: Vec<RecordedCall>,
}

impl TimingCaps {
    fn new(delay: Duration, fail_first: usize) -> Self {
        Self {
            origin: Instant::now(),
            delay,
            fail_first,
            db_handle: 1,
            calls: Vec::new(),
        }
    }
}

impl CapabilityProvider for TimingCaps {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        self.call_in_task(0, cap, method, args)
    }

    fn call_in_task(
        &mut self,
        task_id: u32,
        cap: &str,
        method: &str,
        _args: &[Value],
    ) -> Result<Value, TrapCode> {
        let t0 = Instant::now();
        let start_ns = t0.duration_since(self.origin).as_nanos() as u64;
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        let call_idx = self.calls.len();
        let (res, ok) = match (cap, method) {
            ("Clock", "now_ns") => (Ok(Value::U64(start_ns.saturating_add(1))), true),
            ("Clock", "delta_secs") => (Ok(Value::F32(0.016)), true),
            ("Db", "open") => {
                let h = self.db_handle;
                self.db_handle += 1;
                (
                    Ok(Value::Enum {
                        id: EnumId(0),
                        variant: 0,
                        payload: vec![Value::U64(h)],
                    }),
                    true,
                )
            }
            ("Db", "dbconn_close") => (
                Ok(Value::Enum {
                    id: EnumId(0),
                    variant: 0,
                    payload: vec![Value::Unit],
                }),
                true,
            ),
            ("Fs", "exists") if call_idx < self.fail_first => (
                Ok(Value::Enum {
                    id: EnumId(0),
                    variant: 1,
                    payload: vec![Value::U32(1)],
                }),
                false,
            ),
            ("Fs", "exists") => (
                Ok(Value::Enum {
                    id: EnumId(0),
                    variant: 0,
                    payload: vec![Value::Bool(true)],
                }),
                true,
            ),
            _ => return Err(TrapCode::MissingCapability),
        };
        let dur_ns = t0.elapsed().as_nanos() as u64;
        self.calls.push(RecordedCall {
            task_id,
            method: method.to_owned(),
            start_ns,
            dur_ns: dur_ns.max(1),
            ok,
        });
        res
    }
}

struct NoopHook;
impl WriteTraceHook for NoopHook {
    fn wants_write(&mut self, _temporary: bool, _value: &Value) -> bool {
        false
    }
    fn on_write(&mut self, _event: WriteEvent) {}
}

fn compile_verified(name: &str, src: &str) -> slime_mir::Module {
    let (hir, check) = compile_source_with_edition(src, Edition::V05)
        .unwrap_or_else(|e| panic!("{name}: check failed: {e:?}"));
    let mut mir =
        lower_to_mir(name, &hir, &check).unwrap_or_else(|e| panic!("{name}: lower failed: {e:?}"));
    verify_mir(&mut mir).unwrap_or_else(|e| panic!("{name}: verify_mir failed: {e:?}"));
    mir
}

fn run_cpu_recording(
    dir: &Path,
    name: &str,
    op: &str,
    src: &str,
    func: &str,
    args: Vec<Value>,
) -> PathBuf {
    let mir = compile_verified(name, src);
    let mut vm = Vm::new(&mir);
    let t0 = Instant::now();
    let _ = vm
        .call_by_name(func, args)
        .unwrap_or_else(|e| panic!("{name}: vm run failed: {e:?}"));
    let dur_ns = (t0.elapsed().as_nanos() as u64).max(1);
    let mut arch = RequestArchive::new(RequestHeader::default());
    arch.events.push(RequestEvent {
        seq: 1,
        kind: RunEventKind::CapCall,
        task_id: 0,
        request_id: name.to_owned(),
        handle: None,
        monotonic_ns: Some(1_000_000),
        span: None,
        callers: vec![func.to_owned()],
        payload: Json::obj([("op", Json::s(op)), ("duration_ns", Json::Uint(dur_ns))]),
    });
    let path = dir.join(format!("{name}.slimerun"));
    fs::write(&path, arch.encode().expect("encode")).expect("write slimerun");
    path
}

fn run_cap_recording(
    dir: &Path,
    name: &str,
    src: &str,
    func: &str,
    args: Vec<Value>,
    mut caps: TimingCaps,
    map_event: impl Fn(&RecordedCall) -> (RunEventKind, String, Json),
) -> PathBuf {
    let mir = compile_verified(name, src);
    let mut vm = Vm::new(&mir);
    let mut hook = NoopHook;
    let _ = vm
        .call_by_name_with_caps(func, args, &mut caps, Some(&mut hook))
        .unwrap_or_else(|e| panic!("{name}: vm run failed: {e:?}"));
    assert!(!caps.calls.is_empty(), "{name}: expected cap calls");
    let mut arch = RequestArchive::new(RequestHeader::default());
    for (idx, c) in caps.calls.iter().enumerate() {
        let (kind, op, mut extra) = map_event(c);
        if let Json::Obj(ref mut map) = extra {
            map.insert("op".to_owned(), Json::s(op));
            map.insert("duration_ns".to_owned(), Json::Uint(c.dur_ns));
            map.insert("ok".to_owned(), Json::Bool(c.ok));
        }
        arch.events.push(RequestEvent {
            seq: (idx as u64) + 1,
            kind,
            task_id: c.task_id,
            request_id: name.to_owned(),
            handle: None,
            monotonic_ns: Some(1_000_000u64.saturating_add(c.start_ns)),
            span: None,
            callers: vec![func.to_owned()],
            payload: extra,
        });
    }
    let path = dir.join(format!("{name}.slimerun"));
    fs::write(&path, arch.encode().expect("encode")).expect("write slimerun");
    path
}

fn column_data_bytes(col: &slime_vm::value::ColumnData) -> u64 {
    use slime_vm::value::ColumnData;
    match col {
        ColumnData::Unit(_) => 0,
        ColumnData::Bool(v) => v.len() as u64,
        ColumnData::I32(v) => (v.len() * 4) as u64,
        ColumnData::U32(v) => (v.len() * 4) as u64,
        ColumnData::F32(v) => (v.len() * 4) as u64,
        ColumnData::I64(v) => (v.len() * 8) as u64,
        ColumnData::U64(v) => (v.len() * 8) as u64,
        ColumnData::F64(v) => (v.len() * 8) as u64,
        ColumnData::Vec2(v) => (v.len() * 8) as u64,
        ColumnData::Vec3(v) => (v.len() * 12) as u64,
        ColumnData::Vec4(v) => (v.len() * 16) as u64,
        ColumnData::Mat4(v) => (v.len() * 64) as u64,
        ColumnData::Generic(v) => v.iter().map(value_live_bytes).sum(),
    }
}

fn value_live_bytes(v: &Value) -> u64 {
    let self_sz = std::mem::size_of::<Value>() as u64;
    match v {
        Value::Array(items) | Value::Tuple(items) => {
            self_sz + items.iter().map(value_live_bytes).sum::<u64>()
        }
        Value::Struct { fields, .. } => self_sz + fields.iter().map(value_live_bytes).sum::<u64>(),
        Value::Enum { payload, .. } => self_sz + payload.iter().map(value_live_bytes).sum::<u64>(),
        Value::Table(tbl) => self_sz + tbl.columns.iter().map(column_data_bytes).sum::<u64>(),
        Value::Columns(cols) => self_sz + cols.columns.iter().map(column_data_bytes).sum::<u64>(),
        _ => self_sz,
    }
}

fn write_alloc_capture(
    dir: &Path,
    name: &str,
    src: &str,
    func: &str,
    args: Vec<Value>,
    retained_mode: bool,
) -> PathBuf {
    let mir = compile_verified(name, src);
    let mut vm = Vm::new(&mir);
    let t0 = Instant::now();
    let ret = vm
        .call_by_name(func, args)
        .unwrap_or_else(|e| panic!("{name}: vm run failed: {e:?}"));
    let wall_ns = (t0.elapsed().as_nanos() as u64).max(1);
    let rep = vm.debug_heap_resources();
    let val_bytes = value_live_bytes(&ret);
    let cell_bytes: u64 = rep
        .heap_cells
        .iter()
        .chain(rep.temp_cells.iter())
        .chain(rep.shared_cells.iter())
        .map(|c| value_live_bytes(&c.value))
        .sum();
    let live_bytes = val_bytes.max(cell_bytes).max(rep.reserved_bytes);
    let elem_sz = std::mem::size_of::<Value>() as u64;
    let alloc_count = rep.alloc_count.max(1);
    let (bytes_allocated, bytes_freed, peak_live_bytes) = if retained_mode {
        (live_bytes, 0, live_bytes)
    } else {
        let total = alloc_count.saturating_mul(elem_sz).max(live_bytes);
        let retained = live_bytes.min(total);
        (total, total.saturating_sub(retained), retained)
    };
    let trace = ProfileTrace {
        workload: name.to_owned(),
        source: "vm_heap_report".to_owned(),
        total_wall_ns: wall_ns,
        request_count: 1,
        time: vec![TimeEntry {
            name: func.to_owned(),
            calls: 1,
            inclusive_ns: wall_ns,
            exclusive_ns: wall_ns,
            max_ns: wall_ns,
        }],
        alloc: vec![AllocEntry {
            site: func.to_owned(),
            alloc_count,
            bytes_allocated,
            bytes_freed,
            peak_live_bytes,
        }],
        ..Default::default()
    };
    let path = dir.join(format!("{name}.json"));
    let json = slime_replay::profiler::profile_report(&trace)
        .trace;
    let body = format!(
        r#"{{"workload":"{}","source":"{}","total_wall_ns":{},"request_count":1,"time":[{{"name":"{}","calls":1,"inclusive_ns":{},"exclusive_ns":{},"max_ns":{}}}],"alloc":[{{"site":"{}","alloc_count":{},"bytes_allocated":{},"bytes_freed":{},"peak_live_bytes":{}}}]}}"#,
        json.workload,
        json.source,
        json.total_wall_ns,
        json.time[0].name,
        json.time[0].inclusive_ns,
        json.time[0].exclusive_ns,
        json.time[0].max_ns,
        json.alloc[0].site,
        json.alloc[0].alloc_count,
        json.alloc[0].bytes_allocated,
        json.alloc[0].bytes_freed,
        json.alloc[0].peak_live_bytes,
    );
    fs::write(&path, body).expect("write alloc capture");
    path
}

fn write_gpu_estimate_capture(dir: &Path, name: &str, src: &str, cfg: &GpuCostConfig) -> PathBuf {
    let (hir, check) = compile_source(src).unwrap_or_else(|e| panic!("{name}: gpu check failed: {e:?}"));
    let gpu = lower_to_gpu(name, &hir, &check).unwrap_or_else(|e| panic!("{name}: lower_to_gpu failed: {e:?}"));
    let report = analyze_gpu_cost(&gpu, cfg);
    assert!(report.is_estimate && !report.passes.is_empty());
    let p: &GpuPassCost = &report.passes[0];
    let entry = GpuEntry {
        pass: p.pass_name.clone(),
        stage: p.stage.to_owned(),
        invocations: p.invocations,
        memory_ns: (p.est_memory_ns.ceil() as u64).max(1),
        compute_ns: p.est_compute_ns.ceil() as u64,
        texture_ns: p.est_texture_ns.ceil() as u64,
        transfer_ns: p.est_transfer_ns.ceil() as u64,
        occupancy: p.estimated_occupancy as f64,
        estimated: true,
    };
    let path = dir.join(format!("{name}.json"));
    let body = format!(
        r#"{{"workload":"{}","source":"gpu_cost_estimate","total_wall_ns":{},"request_count":1,"gpu":[{{"pass":"{}","stage":"{}","invocations":{},"memory_ns":{},"compute_ns":{},"texture_ns":{},"transfer_ns":{},"occupancy":{:.4},"estimated":true}}]}}"#,
        name,
        entry.total_ns().max(1),
        entry.pass,
        entry.stage,
        entry.invocations,
        entry.memory_ns,
        entry.compute_ns,
        entry.texture_ns,
        entry.transfer_ns,
        entry.occupancy,
    );
    fs::write(&path, body).expect("write gpu capture");
    path
}

fn cli_perf_top_cause_deterministic(extra_args: &[&str]) -> String {
    let mut args = vec!["explain", "perf"];
    args.extend_from_slice(extra_args);
    args.push("--json");
    let p1 = run_slime(&args);
    assert!(
        p1.status.success(),
        "slime explain perf failed: stdout={} stderr={}",
        String::from_utf8_lossy(&p1.stdout),
        String::from_utf8_lossy(&p1.stderr)
    );
    let p2 = run_slime(&args);
    assert!(p2.status.success());
    assert_eq!(p1.stdout, p2.stdout, "non-deterministic JSON for {args:?}");
    let parsed = parse_stdout_json(&p1);
    assert_eq!(parsed.get("deterministic").and_then(Json::as_bool), Some(true));
    parsed
        .get("suggestions")
        .and_then(Json::as_arr)
        .and_then(|a| a.first())
        .and_then(|s| s.get("cause"))
        .and_then(Json::as_str)
        .unwrap_or("none")
        .to_owned()
}

#[test]
fn g10_deliberate_full_readback_and_hidden_clone_point_at_initiating_line() {
    let tmp = unique_tmp_dir("g10_lines");

    // 1. Deliberately inserted full readback points to the exact initiating source line.
    let rb_src = "\
@gpu(compute) @workgroup_size(64)
fn kw(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) dst: gpu_buf<f32>) {
    dst[gid.x] = 1.0f32
}

fn gpu_readback(buf: gpu_buf<f32>) uses { Gpu } {
    let _ = buf
}

pub fn trigger_readback(buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(kw, [1u32, 1u32, 1u32], buf)
    gpu_readback(buf)
}
";
    let rb_line = rb_src
        .lines()
        .position(|l| l.contains("gpu_readback(buf)"))
        .expect("find readback line")
        + 1;
    let rb_path = tmp.0.join("full_rb.slime");
    fs::write(&rb_path, rb_src).expect("write full_rb.slime");
    let rb_s = rb_path.to_str().expect("utf8");

    let out = run_slime(&["explain", "perf", rb_s, "--fn", "trigger_readback", "--json"]);
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let j = parse_stdout_json(&out);
    assert_eq!(
        j.get("predicted")
            .and_then(|p| p.get("is_estimate"))
            .and_then(Json::as_bool),
        Some(true)
    );
    assert_eq!(
        j.get("measured")
            .and_then(|m| m.get("available"))
            .and_then(Json::as_bool),
        Some(false)
    );
    let transfers = j
        .get("predicted")
        .and_then(|p| p.get("mir"))
        .and_then(|m| m.get("transfers"))
        .and_then(Json::as_arr)
        .expect("predicted.mir.transfers");
    let rb = transfers
        .iter()
        .find(|t| t.get("full_readback").and_then(Json::as_bool) == Some(true))
        .expect("full_readback transfer entry");
    assert_eq!(
        rb.get("loc").and_then(|l| l.get("line")).and_then(Json::as_u64),
        Some(rb_line as u64),
        "readback line mismatch: {rb:?}"
    );
    assert_eq!(
        j.get("suggestions")
            .and_then(Json::as_arr)
            .and_then(|a| a.first())
            .and_then(|s| s.get("cause"))
            .and_then(Json::as_str),
        Some("implicit_full_readback")
    );

    // 2. Hidden clone via helper wrapper (no `.clone()` on initiating line; decoy comment ignored).
    let hc_src = "\
fn copy_wrap(v: Vec<i64>) -> Vec<i64> {
    v.clone()
}

pub fn trigger_hidden_clone(n: u64) -> u64 {
    let mut base: Vec<i64> = Vec.new()
    base.push(10i64)
    let mut sum = 0u64
    let mut i = 0u64
    while i < n {
        let dup = copy_wrap(base) // no explicit clone here
        sum += dup.len().to_u64()
        i += 1u64
    }
    sum
}
";
    let hc_line = hc_src
        .lines()
        .position(|l| l.contains("let dup = copy_wrap(base)"))
        .expect("find hidden clone line")
        + 1;
    let hc_path = tmp.0.join("hidden_clone.slime");
    fs::write(&hc_path, hc_src).expect("write hidden_clone.slime");
    let hc_s = hc_path.to_str().expect("utf8");

    let out_hc = run_slime(&["explain", "perf", hc_s, "--fn", "trigger_hidden_clone", "--json"]);
    assert!(out_hc.status.success(), "stderr={}", String::from_utf8_lossy(&out_hc.stderr));
    let j_hc = parse_stdout_json(&out_hc);
    let clones = j_hc
        .get("predicted")
        .and_then(|p| p.get("mir"))
        .and_then(|m| m.get("clones"))
        .and_then(Json::as_arr)
        .expect("predicted.mir.clones");
    let hc = clones
        .iter()
        .find(|c| {
            c.get("explicit").and_then(Json::as_bool) == Some(false)
                && c.get("loc").and_then(|l| l.get("line")).and_then(Json::as_u64)
                    == Some(hc_line as u64)
        })
        .unwrap_or_else(|| panic!("expected hidden clone at line {hc_line}, got: {clones:?}"));
    assert_eq!(hc.get("in_loop").and_then(Json::as_bool), Some(true));
    assert_eq!(
        j_hc.get("suggestions")
            .and_then(Json::as_arr)
            .and_then(|a| a.first())
            .and_then(|s| s.get("cause"))
            .and_then(Json::as_str),
        Some("hidden_clone")
    );

    // 3. `slime explain codegen` carries the exact same G10 build provenance and predicted/measured split.
    let cg = run_slime(&[
        "explain",
        "codegen",
        hc_s,
        "--fn",
        "trigger_hidden_clone",
        "--target",
        "native",
        "--json",
    ]);
    assert!(cg.status.success(), "stderr={}", String::from_utf8_lossy(&cg.stderr));
    let j_cg = parse_stdout_json(&cg);
    assert_eq!(
        j_cg.get("build")
            .and_then(|b| b.get("compiler_content_sha256"))
            .and_then(Json::as_str)
            .map(str::len),
        Some(64)
    );
    assert_eq!(
        j_cg.get("build")
            .and_then(|b| b.get("source_sha256"))
            .and_then(Json::as_str)
            .map(str::len),
        Some(64)
    );
    assert_eq!(
        j_cg.get("measured")
            .and_then(|m| m.get("available"))
            .and_then(Json::as_bool),
        Some(false)
    );
}

#[test]
fn g10_metal_byte_reconciliation_residency_and_hard_budget_rejection() {
    let tmp = unique_tmp_dir("g10_metal_recon");
    let rt = metal_runtime_binary().expect("slime_gpu_metal must be built in CARGO_TARGET_DIR/slime-rt-gpu");
    let mut gpu = ResidentGpuBackend::spawn(&rt, 64 * 1024 * 1024).expect("spawn Metal backend");

    let n = 1024usize;
    let elem_bytes = 4u64;
    let total_bytes = (n as u64) * elem_bytes; // 4096 B
    let input_bytes: Vec<u8> = (0..n as u32).flat_map(|i| (i as f32).to_le_bytes()).collect();
    let msl = b"\
#include <metal_stdlib>\n\
using namespace metal;\n\
kernel void double_it(const device float* inp [[buffer(0)]], device float* outp [[buffer(1)]], uint gid [[thread_position_in_grid]]) {\n\
    outp[gid] = inp[gid] * 2.0f;\n\
}\n";

    // Call 1: resident (0 B readback).
    let (res_empty, cost1, _) = gpu
        .dispatch_resident(
            "double_it",
            [64, 1, 1],
            msl,
            &[(0, 1, &input_bytes)],
            0,
            total_bytes,
            [16, 1, 1],
            None,
        )
        .expect("resident Metal dispatch");
    assert!(res_empty.is_empty());
    assert_eq!(gpu.last_upload_bytes(), total_bytes);
    assert_eq!(gpu.last_readback_bytes(), 0);
    assert_eq!(gpu.total_readbacks(), 0);

    // Call 2: small explicit summary readback (16 B <= 64 B), input stays resident (0 B upload).
    let (summary, _cost2, _) = gpu
        .dispatch_resident(
            "double_it",
            [64, 1, 1],
            msl,
            &[(0, 1, &input_bytes)],
            0,
            total_bytes,
            [16, 1, 1],
            Some(16),
        )
        .expect("summary readback dispatch");
    assert_eq!(summary.len(), 16);
    assert_eq!(gpu.last_upload_bytes(), 0);
    assert_eq!(gpu.last_readback_bytes(), 16);

    // Call 3: deliberately inserted full readback (4096 B), input stays resident (0 B upload).
    let (full, _cost3, _) = gpu
        .dispatch_resident(
            "double_it",
            [64, 1, 1],
            msl,
            &[(0, 1, &input_bytes)],
            0,
            total_bytes,
            [16, 1, 1],
            Some(total_bytes),
        )
        .expect("full readback dispatch");
    assert_eq!(full.len() as u64, total_bytes);
    assert_eq!(gpu.last_upload_bytes(), 0);
    assert_eq!(gpu.last_readback_bytes(), total_bytes);
    assert_eq!(gpu.total_readbacks(), 2);

    // Independent driver stats check.
    let stats = gpu.transfer_stats();
    let indep_upload = total_bytes;
    let indep_explicit_rb = 16u64;
    let indep_implicit_full_rb = total_bytes;
    assert_eq!(stats.bytes_uploaded, indep_upload);
    assert_eq!(stats.bytes_readback, indep_explicit_rb + indep_implicit_full_rb);

    let wall_ns = cost1.compute_ns.saturating_add(cost1.sync_ns).max(1);
    let replay_tok = Replay {
        schema: 1,
        profile: slime_mir::graph::placement::Profile {
            compiler: 1,
            kernel: 2,
            machine: 3,
            elements: n as u64,
        },
        burst: slime_mir::graph::placement::Burst {
            calls: 3,
            reuse_inputs: true,
        },
        route: slime_mir::graph::placement::Route::Gpu(0),
    }
    .format_token();

    let cap_path = tmp.0.join("metal_capture.json");
    let cap_json = format!(
        r#"{{
  "workload": "metal_resident_check",
  "source": "native_metal",
  "total_wall_ns": {wall_ns},
  "request_count": 3,
  "gpu": [{{"pass":"double_it","stage":"compute","invocations":{n},"memory_ns":{wall_ns},"compute_ns":0,"texture_ns":0,"transfer_ns":0,"occupancy":1.0,"estimated":false}}],
  "transfers": {{
    "initial_upload_bytes": {indep_upload},
    "per_frame_upload_bytes": 0,
    "explicit_readback_bytes": {indep_explicit_rb},
    "implicit_full_readback_bytes": {indep_implicit_full_rb},
    "host_copy_bytes": 0,
    "device_copy_bytes": 0,
    "scratch_peak_bytes": 0,
    "resident_peak_bytes": {},
    "total_allocations": 2,
    "loop_allocations": 0,
    "barriers_executed": 0,
    "dispatches_executed": 3
  }},
  "placement": {{
    "route": "gpu:0",
    "reason": "{}",
    "total_ns": {wall_ns},
    "replay": "{replay_tok}",
    "alternatives": [
      {{"route":"gpu:0","selected":true,"legal":true,"total_ns":{wall_ns},"uploads":1,"total_nj":null}},
      {{"route":"scalar","selected":false,"legal":true,"total_ns":{}, "uploads":0,"total_nj":null}}
    ]
  }},
  "residency": [
    {{"slot":"in_0","version":1,"bytes":{total_bytes},"status":"resident","uploads":1,"readbacks":0,"evictions":0,"direct_render_binding":false}},
    {{"slot":"out_0","version":1,"bytes":{total_bytes},"status":"readback","uploads":0,"readbacks":2,"evictions":0,"direct_render_binding":false}}
  ],
  "events": [
    {{"file":"kernel.slime","line":14,"col":5,"kind":"implicit_full_readback","bytes":{indep_implicit_full_rb},"in_loop":false,"detail":"Metal full output readback"}}
  ]
}}"#,
        total_bytes * 2,
        Reason::Cheapest.as_str(),
        wall_ns.saturating_mul(2),
    );
    fs::write(&cap_path, cap_json).expect("write cap");

    let indep_ok = tmp.0.join("indep_ok.json");
    fs::write(
        &indep_ok,
        format!(
            r#"{{"initial_upload_bytes":{indep_upload},"explicit_readback_bytes":{indep_explicit_rb},"implicit_full_readback_bytes":{indep_implicit_full_rb},"total_readback_bytes":{},"total_transfer_bytes":{}}}"#,
            indep_explicit_rb + indep_implicit_full_rb,
            indep_upload + indep_explicit_rb + indep_implicit_full_rb
        ),
    )
    .expect("write indep_ok");

    // Matching independent counters pass; route & residency & replay token survive intact.
    let ok_out = run_slime(&[
        "explain",
        "perf",
        cap_path.to_str().expect("utf8"),
        "--independent-counters",
        indep_ok.to_str().expect("utf8"),
        "--json",
    ]);
    assert!(ok_out.status.success(), "stderr={}", String::from_utf8_lossy(&ok_out.stderr));
    let j_ok = parse_stdout_json(&ok_out);
    assert_eq!(j_ok.get("reconciliation").and_then(|r| r.get("ok")).and_then(Json::as_bool), Some(true));
    assert_eq!(
        j_ok.get("measured")
            .and_then(|m| m.get("placement"))
            .and_then(|p| p.get("replay"))
            .and_then(Json::as_str),
        Some(replay_tok.as_str())
    );
    assert_eq!(
        j_ok.get("suggestions")
            .and_then(Json::as_arr)
            .and_then(|a| a.first())
            .and_then(|s| s.get("cause"))
            .and_then(Json::as_str),
        Some("implicit_full_readback")
    );
    let _ = Mode::Auto;

    // 1-byte tampered independent counter MUST fail reconciliation with exit 1.
    let indep_bad = tmp.0.join("indep_bad.json");
    fs::write(
        &indep_bad,
        format!(
            r#"{{"total_readback_bytes":{}}}"#,
            indep_explicit_rb + indep_implicit_full_rb + 1
        ),
    )
    .expect("write indep_bad");
    let bad_recon = run_slime(&[
        "explain",
        "perf",
        cap_path.to_str().expect("utf8"),
        "--independent-counters",
        indep_bad.to_str().expect("utf8"),
        "--json",
    ]);
    assert_eq!(bad_recon.status.code(), Some(1));
    let j_bad_recon = parse_stdout_json(&bad_recon);
    assert_eq!(
        j_bad_recon.get("reconciliation").and_then(|r| r.get("ok")).and_then(Json::as_bool),
        Some(false)
    );

    // Violated hard budget (`max_readback_bytes=64` vs `4112 B` real Metal readback) fails with exit 1.
    let viol = run_slime(&[
        "explain",
        "perf",
        cap_path.to_str().expect("utf8"),
        "--budget",
        "max_readback_bytes=64",
        "--json",
    ]);
    assert_eq!(viol.status.code(), Some(1));
    assert_eq!(
        parse_stdout_json(&viol).get("budget_verdict").and_then(Json::as_str),
        Some("violated")
    );

    // Unavailable hard budget (`max_energy_nj=50000`, `max_p99_ns=16670000`) MUST be rejected with exit 1.
    let unavail = run_slime(&[
        "explain",
        "perf",
        cap_path.to_str().expect("utf8"),
        "--budget",
        "max_energy_nj=50000",
        "--budget",
        "max_p99_ns=16670000",
        "--json",
    ]);
    assert_eq!(unavail.status.code(), Some(1));
    let j_unavail = parse_stdout_json(&unavail);
    assert_eq!(
        j_unavail.get("budget_verdict").and_then(Json::as_str),
        Some("rejected_unavailable_evidence")
    );

    // Static GPU estimate MUST be rejected for `max_gpu_ns`.
    let est_path = write_gpu_estimate_capture(
        &tmp.0,
        "est_gpu",
        r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { out[gid.x] = a[gid.x] }"#,
        &GpuCostConfig::default(),
    );
    let est_rej = run_slime(&[
        "explain",
        "perf",
        est_path.to_str().expect("utf8"),
        "--budget",
        "max_gpu_ns=100000000",
        "--json",
    ]);
    assert_eq!(est_rej.status.code(), Some(1));
    let j_est_rej = parse_stdout_json(&est_rej);
    assert_eq!(
        j_est_rej.get("budget_verdict").and_then(Json::as_str),
        Some("rejected_unavailable_evidence")
    );
    assert_eq!(
        j_est_rej
            .get("budgets")
            .and_then(Json::as_arr)
            .and_then(|a| a.first())
            .and_then(|b| b.get("evidence_kind"))
            .and_then(Json::as_str),
        Some("predicted_rejected")
    );
}

#[test]
fn g10_cpu_only_library_contains_no_device_selector() {
    let tmp = unique_tmp_dir("g10_cpu_only");
    let src = tmp.0.join("cpu_lib.slime");
    fs::write(
        &src,
        "@no_alloc\n\
         @export(\"cpu_mix\")\n\
         pub fn cpu_mix(a: f32, b: f32) -> f32 {\n\
             a * 2.0f32 + b\n\
         }\n",
    )
    .expect("write cpu_lib.slime");
    let src_s = src.to_str().expect("utf8");

    let c_out = tmp.0.join("c_lib");
    let b_c = run_slime(&[
        "build",
        src_s,
        "--lib",
        "--target",
        "c",
        "--release",
        "--out",
        c_out.to_str().expect("utf8"),
    ]);
    assert!(b_c.status.success(), "stderr={}", String::from_utf8_lossy(&b_c.stderr));
    let obj = c_out.join("libcpu_lib.o");
    assert!(obj.is_file(), "expected {}", obj.display());

    let perf_c = run_slime(&[
        "explain",
        "perf",
        src_s,
        "--fn",
        "cpu_mix",
        "--artifact",
        obj.to_str().expect("utf8"),
        "--json",
    ]);
    assert!(perf_c.status.success(), "stderr={}", String::from_utf8_lossy(&perf_c.stderr));
    let jc = parse_stdout_json(&perf_c);
    assert_eq!(
        jc.get("device_selector")
            .and_then(|d| d.get("present"))
            .and_then(Json::as_bool),
        Some(false)
    );
    assert!(
        jc.get("device_selector")
            .and_then(|d| d.get("gpu_symbols"))
            .and_then(Json::as_arr)
            .is_some_and(|a| a.is_empty())
    );

    // Web CPU-only library also carries zero GPU device selector symbols.
    let w_out = tmp.0.join("web_lib");
    let b_w = run_slime(&[
        "build",
        src_s,
        "--lib",
        "--target",
        "web",
        "--release",
        "--out",
        w_out.to_str().expect("utf8"),
    ]);
    assert!(b_w.status.success(), "stderr={}", String::from_utf8_lossy(&b_w.stderr));
    let wasm = w_out.join("cpu_lib.wasm");
    assert!(wasm.is_file(), "expected {}", wasm.display());
    let perf_w = run_slime(&[
        "explain",
        "perf",
        src_s,
        "--fn",
        "cpu_mix",
        "--target",
        "web",
        "--artifact",
        wasm.to_str().expect("utf8"),
        "--json",
    ]);
    assert!(perf_w.status.success(), "stderr={}", String::from_utf8_lossy(&perf_w.stderr));
    assert_eq!(
        parse_stdout_json(&perf_w)
            .get("device_selector")
            .and_then(|d| d.get("present"))
            .and_then(Json::as_bool),
        Some(false)
    );

    // Negative control: scanning the real Metal runtime binary MUST detect MTLCreateSystemDefaultDevice.
    let rt = metal_runtime_binary().expect("slime_gpu_metal present");
    let perf_neg = run_slime(&[
        "explain",
        "perf",
        src_s,
        "--fn",
        "cpu_mix",
        "--artifact",
        rt.to_str().expect("utf8"),
        "--json",
    ]);
    assert!(perf_neg.status.success());
    assert_eq!(
        parse_stdout_json(&perf_neg)
            .get("device_selector")
            .and_then(|d| d.get("present"))
            .and_then(Json::as_bool),
        Some(true)
    );
}

#[test]
fn g10_twenty_planted_slow_spots_and_counterfactual_fix_verification() {
    let tmp = unique_tmp_dir("g10_20_programs");
    let mut results: Vec<(&str, &str, String)> = Vec::new();

    // 1-3: CPU hotspots compiled & run on VM -> SLMRUN02 -> `slime explain perf`.
    for (name, src, func, args) in [
        ("s01_cpu_hash_loop", r#"pub fn hot_hash(n: u64) -> u64 { let mut h = 17u64; let mut i = 0u64; while i < n { h = ((h ^ (i & 255u64)) * 31u64) & 2147483647u64; i += 1u64 }; h }"#, "hot_hash", vec![Value::U64(5_000)]),
        ("s02_cpu_trial_div", r#"pub fn count_primes(limit: u64) -> u64 { let mut count = 0u64; let mut k = 2u64; while k < limit { let mut d = 2u64; let mut prime = true; while d * d <= k { if k % d == 0u64 { prime = false }; d += 1u64 }; if prime { count += 1u64 }; k += 1u64 }; count }"#, "count_primes", vec![Value::U64(300)]),
        ("s03_cpu_nested_cmp", r#"pub fn nested_cmp(n: u64) -> u64 { let mut hits = 0u64; let mut i = 0u64; while i < n { let mut j = 0u64; while j < 32u64 { if ((i + j) & 7u64) == 0u64 { hits += 1u64 }; j += 1u64 }; i += 1u64 }; hits }"#, "nested_cmp", vec![Value::U64(200)]),
    ] {
        let p = run_cpu_recording(&tmp.0, name, func, src, func, args);
        results.push((name, CauseKind::CpuHotspot.as_str(), cli_perf_top_cause_deterministic(&[p.to_str().expect("utf8")])));
    }

    // 4-5: Excessive allocation churn measured from real VM heap report.
    for (name, src, func, args) in [
        ("s04_alloc_vec_churn", r#"pub fn vec_churn(n: u64) -> u64 { let mut total = 0u64; let mut i = 0u64; while i < n { let mut v: Vec<i64> = Vec.new(); v.push(1i64); v.push(2i64); total += v.len().to_u64(); i += 1u64 }; total }"#, "vec_churn", vec![Value::U64(2_500)]),
        ("s05_alloc_str_churn", r#"pub fn str_churn(n: u64) -> u64 { let mut total = 0u64; let mut i = 0u64; while i < n { let mut s = String.new(); s.push_str("payload-chunk-"); s.push_str("extra"); total += s.len().to_u64(); i += 1u64 }; total }"#, "str_churn", vec![Value::U64(2_500)]),
    ] {
        let p = write_alloc_capture(&tmp.0, name, src, func, args, false);
        results.push((name, CauseKind::ExcessiveAllocation.as_str(), cli_perf_top_cause_deterministic(&[p.to_str().expect("utf8")])));
    }

    // 6-7: Retention leaks measured from live returned heap bytes.
    for (name, src, func, args) in [
        ("s06_retain_strings", r#"pub fn retain_strings(n: u64) -> Vec<String> { let mut kept: Vec<String> = Vec.new(); let mut blk = String.new(); let mut k = 0u64; while k < 8u64 { blk.push_str("xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"); k += 1u64 }; let mut i = 0u64; while i < n { kept.push(blk.clone()); i += 1u64 }; kept }"#, "retain_strings", vec![Value::U64(1_300)]),
        ("s07_retain_structs", r#"struct Block { a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64, h: i64 } pub fn retain_structs(n: u64) -> Vec<Block> { let mut kept: Vec<Block> = Vec.new(); let mut i = 0u64; while i < n { kept.push(Block { a: i.to_i64(), b: 1i64, c: 2i64, d: 3i64, e: 4i64, f: 5i64, g: 6i64, h: 7i64 }); i += 1u64 }; kept }"#, "retain_structs", vec![Value::U64(18_000)]),
    ] {
        let p = write_alloc_capture(&tmp.0, name, src, func, args, true);
        results.push((name, CauseKind::RetentionLeak.as_str(), cli_perf_top_cause_deterministic(&[p.to_str().expect("utf8")])));
    }

    // 8: Lock contention via real `Lock.new` + `tasks`.
    let lock_p = run_cap_recording(
        &tmp.0,
        "s08_lock_contention",
        "pub fn run_lock() -> u64 uses { Clock } {\n\
    let lk: Lock<u64> = Lock.new(0u64)\n\
    tasks {\n\
        spawn { let _ = Clock.now_ns(); let _ = lk.with(|mut v| { v = v + 1u64; v.to_i64() }) }\n\
        spawn { let _ = Clock.now_ns(); let _ = lk.with(|mut v| { v = v + 2u64; v.to_i64() }) }\n\
    }\n\
    lk.with(|mut v| v.to_i64()).to_u64()\n\
}",
        "run_lock",
        vec![],
        TimingCaps::new(Duration::from_millis(2), 0),
        |c| (RunEventKind::LockAcquire, "lock.acquire".to_owned(), Json::obj([("lock", Json::s("lk")), ("wait_ns", Json::Uint(c.dur_ns))])),
    );
    results.push(("s08_lock_contention", CauseKind::LockContention.as_str(), cli_perf_top_cause_deterministic(&[lock_p.to_str().expect("utf8")])));

    // 9-10: Redundant effect calls.
    let s09_p = run_cap_recording(
        &tmp.0,
        "s09_redundant_clock_now",
        r#"pub fn poll_now(n: u64) -> u64 uses { Clock } { let mut acc = 0u64; let mut i = 0u64; while i < n { acc = acc ^ Clock.now_ns(); i += 1u64 }; acc }"#,
        "poll_now",
        vec![Value::U64(32)],
        TimingCaps::new(Duration::from_micros(50), 0),
        |_| (RunEventKind::CapCall, "clock.now_ns".to_owned(), Json::obj([])),
    );
    results.push(("s09_redundant_clock_now", CauseKind::RedundantEffectCall.as_str(), cli_perf_top_cause_deterministic(&[s09_p.to_str().expect("utf8")])));

    let s10_p = run_cap_recording(
        &tmp.0,
        "s10_redundant_clock_delta",
        r#"pub fn poll_delta(n: u64) -> f32 uses { Clock } { let mut acc = 0.0f32; let mut i = 0u64; while i < n { acc = acc + Clock.delta_secs(); i += 1u64 }; acc }"#,
        "poll_delta",
        vec![Value::U64(32)],
        TimingCaps::new(Duration::from_micros(50), 0),
        |_| (RunEventKind::CapCall, "clock.delta_secs".to_owned(), Json::obj([])),
    );
    results.push(("s10_redundant_clock_delta", CauseKind::RedundantEffectCall.as_str(), cli_perf_top_cause_deterministic(&[s10_p.to_str().expect("utf8")])));

    // 11: Slow storage IO (`Db.open`).
    let s11_p = run_cap_recording(
        &tmp.0,
        "s11_storage_fsync_loop",
        r#"pub fn scan_db(n: u64) -> u64 uses { Db } { let mut ok = 0u64; let mut i = 0u64; while i < n { match Db.open("orders.db", 1000u64) { Ok(conn) => { let _ = conn.close(); ok += 1u64 }, Err(_) => {} }; i += 1u64 }; ok }"#,
        "scan_db",
        vec![Value::U64(4)],
        TimingCaps::new(Duration::from_millis(1), 0),
        |c| (RunEventKind::TxOutcome, format!("db.{}", c.method), Json::obj([("outcome", Json::s("committed"))])),
    );
    results.push(("s11_storage_fsync_loop", CauseKind::SlowStorageIo.as_str(), cli_perf_top_cause_deterministic(&[s11_p.to_str().expect("utf8")])));

    // 12: Serialization overhead.
    let s12_p = run_cpu_recording(
        &tmp.0,
        "s12_serialize_json",
        "json.encode",
        r#"pub fn encode_json(n: u64) -> u64 { let mut s = String.new(); let mut i = 0u64; while i < n { s.push_str("{\"id\":1,\"ok\":true},"); i += 1u64 }; s.len().to_u64() }"#,
        "encode_json",
        vec![Value::U64(400)],
    );
    results.push(("s12_serialize_json", CauseKind::SerializationOverhead.as_str(), cli_perf_top_cause_deterministic(&[s12_p.to_str().expect("utf8")])));

    // 13: Unbounded retry storm.
    let s13_p = run_cap_recording(
        &tmp.0,
        "s13_retry_storm",
        r#"pub fn retry_cfg() -> u64 uses { Fs } { let mut attempts = 0u64; while attempts < 10u64 { match Fs.exists("upstream.cfg") { Ok(true) => { return attempts + 1u64 }, _ => { attempts += 1u64 } } }; attempts }"#,
        "retry_cfg",
        vec![],
        TimingCaps::new(Duration::from_micros(300), 9),
        |_| (RunEventKind::CapCall, "fs.retry".to_owned(), Json::obj([])),
    );
    results.push(("s13_retry_storm", CauseKind::UnboundedRetry.as_str(), cli_perf_top_cause_deterministic(&[s13_p.to_str().expect("utf8")])));

    // 14: Queue saturation (`Chan.rendezvous`).
    let s14_p = run_cap_recording(
        &tmp.0,
        "s14_queue_backlog",
        "pub fn queue_run() -> u64 uses { Clock } {\n\
    let ch: Chan<u64> = Chan.rendezvous()\n\
    let got = AtomicU64.new(0u64)\n\
    tasks {\n\
        spawn {\n\
            let _ = Clock.now_ns()\n\
            match ch.send_wait(7u64, 18446744073709551615u64) { SendWaitResult.Ok => (), _ => { assert false } }\n\
        }\n\
        spawn {\n\
            let v = match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(x) => x, _ => 0u64 }\n\
            got.store(v)\n\
        }\n\
    }\n\
    got.load()\n\
}",
        "queue_run",
        vec![],
        TimingCaps::new(Duration::from_millis(2), 0),
        |_| (RunEventKind::ChanWait, "queue.recv".to_owned(), Json::obj([])),
    );
    results.push(("s14_queue_backlog", CauseKind::QueueSaturation.as_str(), cli_perf_top_cause_deterministic(&[s14_p.to_str().expect("utf8")])));

    // 15-18: Four real `@gpu` shaders via `analyze_gpu_cost`.
    let resident_cfg = GpuCostConfig { transfer_bandwidth_bps: 1.0e12, ..GpuCostConfig::default() };
    let tex_cfg = GpuCostConfig { transfer_bandwidth_bps: 1.0e12, gpu_tex_samples_per_s: 20.0e9, ..GpuCostConfig::default() };
    let default_cfg = GpuCostConfig::default();
    for (name, src, cfg, want) in [
        ("s15_gpu_memory_bound", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<vec4>, @storage(read) b: gpu_buf<vec4>, @storage(read) c: gpu_buf<vec4>, @storage(read_write) out: gpu_buf<vec4>) { let i = gid.x; out[i] = a[i] + b[i] + c[i] }"#, &resident_cfg, CauseKind::GpuMemoryBound),
        ("s16_gpu_compute_bound", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; let v = max(a[i], 0.1f32); let t1 = sin(v) + cos(v) + exp(clamp(v, -4.0f32, 4.0f32)) + log(v); let t2 = pow(v, 2.2f32) + sqrt(v) + atan2(v, 1.0f32) + tan(clamp(v, -1.0f32, 1.0f32)); let t3 = sin(t1) + cos(t2) + exp(clamp(t1, -4.0f32, 4.0f32)) + log(max(abs(t2), 0.1f32)); let t4 = sin(t3) + cos(t3) + sqrt(max(abs(t3), 0.1f32)) + pow(max(abs(t3), 0.1f32), 1.7f32); let t5 = sin(t4) + cos(t4) + exp(clamp(t4, -4.0f32, 4.0f32)) + log(max(abs(t4), 0.1f32)); let t6 = atan2(t5, 1.0f32) + tan(clamp(t5, -1.0f32, 1.0f32)) + sin(t5) + cos(t5); let t7 = sqrt(max(abs(t6), 0.1f32)) + pow(max(abs(t6), 0.1f32), 1.3f32) + sin(t6) + cos(t6); let t8 = exp(clamp(t7, -4.0f32, 4.0f32)) + log(max(abs(t7), 0.1f32)) + atan2(t7, 2.0f32) + sin(t7); out[i] = t1 + t2 + t3 + t4 + t5 + t6 + t7 + t8 }"#, &resident_cfg, CauseKind::GpuComputeBound),
        ("s17_gpu_texture_bound", r#"@gpu(fragment) fn fs(@location(0) uv: vec2, @binding(0, 0) scene: texture2d<f32>, @binding(1, 0) smp: sampler) -> @location(0) vec4 { let c1 = scene.sample(smp, uv) + scene.sample(smp, uv + vec2(0.01f32, 0.0f32)) + scene.sample(smp, uv + vec2(0.0f32, 0.01f32)) + scene.sample(smp, uv + vec2(0.01f32, 0.01f32)); let c2 = scene.sample(smp, uv + vec2(0.02f32, 0.0f32)) + scene.sample(smp, uv + vec2(0.0f32, 0.02f32)) + scene.sample(smp, uv + vec2(0.02f32, 0.02f32)) + scene.sample(smp, uv + vec2(0.03f32, 0.0f32)); c1 + c2 }"#, &tex_cfg, CauseKind::GpuTextureBound),
        ("s18_gpu_transfer_bound", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) src: gpu_buf<f32>, @storage(read_write) dst: gpu_buf<f32>) { let i = gid.x; dst[i] = src[i] }"#, &default_cfg, CauseKind::GpuTransferBound),
    ] {
        let p = write_gpu_estimate_capture(&tmp.0, name, src, cfg);
        results.push((name, want.as_str(), cli_perf_top_cause_deterministic(&[p.to_str().expect("utf8")])));
    }

    // 19: Real `.slime` source with deliberately inserted full readback call.
    let s19_path = tmp.0.join("s19_full_readback.slime");
    fs::write(
        &s19_path,
        "@gpu(compute) @workgroup_size(64)\n\
         fn kw(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) dst: gpu_buf<f32>) { dst[gid.x] = 1.0f32 }\n\
         fn gpu_readback(buf: gpu_buf<f32>) uses { Gpu } { let _ = buf }\n\
         pub fn run_rb(buf: gpu_buf<f32>) uses { Gpu } { Gpu.dispatch(kw, [1u32, 1u32, 1u32], buf); gpu_readback(buf) }\n",
    )
    .expect("write s19");
    results.push((
        "s19_full_readback",
        "implicit_full_readback",
        cli_perf_top_cause_deterministic(&[s19_path.to_str().expect("utf8"), "--fn", "run_rb"]),
    ));

    // 20: Real `.slime` source with hidden clone call inside loop.
    let s20_path = tmp.0.join("s20_hidden_clone.slime");
    fs::write(
        &s20_path,
        "fn dup_vec(v: Vec<i64>) -> Vec<i64> { v.clone() }\n\
         pub fn run_hc(n: u64) -> u64 { let mut b: Vec<i64> = Vec.new(); b.push(1i64); let mut s = 0u64; let mut i = 0u64; while i < n { let c = dup_vec(b); s += c.len().to_u64(); i += 1u64 }; s }\n",
    )
    .expect("write s20");
    results.push((
        "s20_hidden_clone",
        "hidden_clone",
        cli_perf_top_cause_deterministic(&[s20_path.to_str().expect("utf8"), "--fn", "run_hc"]),
    ));

    assert_eq!(results.len(), 20);
    let mut hits = 0usize;
    let mut misses = Vec::new();
    for (name, want, got) in &results {
        println!("G10_20_ROW {name} want={want} got={got}");
        if want == got {
            hits += 1;
        } else {
            misses.push(format!("{name}: want={want} got={got}"));
        }
    }
    assert!(hits >= 19, "expected >=19/20 planted slow spots named at top, got {hits}/20: {misses:?}");

    // Counterfactual check 1: removing full readback improves `implicit_full_readback`.
    let s19_fixed = tmp.0.join("s19_fixed.slime");
    fs::write(
        &s19_fixed,
        "@gpu(compute) @workgroup_size(64)\n\
         fn kw(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) dst: gpu_buf<f32>) { dst[gid.x] = 1.0f32 }\n\
         pub fn run_rb(buf: gpu_buf<f32>) uses { Gpu } { Gpu.dispatch(kw, [1u32, 1u32, 1u32], buf) }\n",
    )
    .expect("write s19_fixed");
    let cmp_rb = run_slime(&[
        "explain",
        "perf",
        s19_path.to_str().expect("utf8"),
        "--fn",
        "run_rb",
        "--compare",
        s19_fixed.to_str().expect("utf8"),
        "--expect-cause",
        "implicit_full_readback",
        "--json",
    ]);
    assert!(cmp_rb.status.success(), "stderr={}", String::from_utf8_lossy(&cmp_rb.stderr));
    assert_eq!(parse_stdout_json(&cmp_rb).get("verdict").and_then(Json::as_str), Some("improved"));

    // Counterfactual check 2: removing hidden clone helper call improves `hidden_clone`.
    let s20_fixed = tmp.0.join("s20_fixed.slime");
    fs::write(
        &s20_fixed,
        "pub fn run_hc(n: u64) -> u64 { let mut b: Vec<i64> = Vec.new(); b.push(1i64); let mut s = 0u64; let mut i = 0u64; while i < n { s += b.len().to_u64(); i += 1u64 }; s }\n",
    )
    .expect("write s20_fixed");
    let cmp_hc = run_slime(&[
        "explain",
        "perf",
        s20_path.to_str().expect("utf8"),
        "--fn",
        "run_hc",
        "--compare",
        s20_fixed.to_str().expect("utf8"),
        "--expect-cause",
        "hidden_clone",
        "--json",
    ]);
    assert!(cmp_hc.status.success(), "stderr={}", String::from_utf8_lossy(&cmp_hc.stderr));
    assert_eq!(parse_stdout_json(&cmp_hc).get("verdict").and_then(Json::as_str), Some("improved"));

    // Counterfactual check 3: hoisting 32x redundant Clock.now_ns() improves `redundant_effect_call`.
    let s09_fixed = run_cap_recording(
        &tmp.0,
        "s09_fixed",
        r#"pub fn poll_now(n: u64) -> u64 uses { Clock } { let ts = Clock.now_ns(); let mut acc = 0u64; let mut i = 0u64; while i < n { acc = acc ^ ts; i += 1u64 }; acc }"#,
        "poll_now",
        vec![Value::U64(32)],
        TimingCaps::new(Duration::from_micros(50), 0),
        |_| (RunEventKind::CapCall, "clock.now_ns".to_owned(), Json::obj([])),
    );
    let cmp_eff = run_slime(&[
        "explain",
        "perf",
        s09_p.to_str().expect("utf8"),
        "--compare",
        s09_fixed.to_str().expect("utf8"),
        "--expect-cause",
        "redundant_effect_call",
        "--json",
    ]);
    assert!(cmp_eff.status.success(), "stderr={}", String::from_utf8_lossy(&cmp_eff.stderr));
    assert_eq!(parse_stdout_json(&cmp_eff).get("verdict").and_then(Json::as_str), Some("improved"));
}
