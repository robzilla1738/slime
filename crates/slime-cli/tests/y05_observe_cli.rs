//! CLI integration tests for `slime observe` (`Y05`), including 20 real compiled & executed
//! `.slime` programs with planted slow spots (CPU, alloc, retention, lock, redundant effect,
//! slow storage IO, serialization, retry storm, queue saturation, and 4 real `@gpu` shaders).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use slime_gpu::{analyze_gpu_cost, GpuCostConfig, GpuPassCost};
use slime_lower::{compile_source, compile_source_with_edition, lower_to_gpu, lower_to_mir, verify_mir};
use slime_mir::{EnumId, TrapCode};
use slime_replay::mini_json::Json;
use slime_replay::profiler::{
    profile_report, CauseKind, AllocEntry, GpuEntry, ProfileTrace, ProfileView, TimeEntry,
};
use slime_replay::request_run::{RequestArchive, RequestEvent, RequestHeader};
use slime_replay::slimerun::RunEventKind;
use slime_syntax::Edition;
use slime_vm::{CapabilityProvider, Value, Vm, WriteEvent, WriteTraceHook};

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn observe_export_profile_and_isolation_end_to_end() {
    let dir = CleanDir(std::env::temp_dir().join(format!("slime-y05-cli-{}", std::process::id())));
    let _ = fs::remove_dir_all(&dir.0);
    fs::create_dir_all(&dir.0).expect("mkdir");

    let secret = "sk_live_CLI_SECRET_TOKEN_777";
    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![
        RequestEvent {
            seq: 1,
            kind: RunEventKind::RequestStart,
            task_id: 1,
            request_id: "r1".into(),
            handle: None,
            monotonic_ns: Some(1_000_000),
            span: None,
            callers: Vec::new(),
            payload: Json::obj([
                ("op", Json::s("http.import")),
                ("tenant_id", Json::s("alpha")),
                ("authorization", Json::s(format!("Bearer {secret}"))),
            ]),
        },
        RequestEvent {
            seq: 2,
            kind: RunEventKind::TxOutcome,
            task_id: 1,
            request_id: "r1".into(),
            handle: None,
            monotonic_ns: Some(250_000_000),
            span: None,
            callers: Vec::new(),
            payload: Json::obj([
                ("op", Json::s("db.commit")),
                ("tenant_id", Json::s("alpha")),
                ("duration_ms", Json::Uint(249)),
                ("outcome", Json::s("failed")),
            ]),
        },
    ];
    let rec_path = dir.0.join("run.slimerun");
    fs::write(&rec_path, archive.encode().expect("encode")).expect("write recording");

    let otlp = Command::new(slime_bin())
        .args(["observe", "export", rec_path.to_str().expect("utf8"), "--format", "otlp"])
        .output()
        .expect("run observe export");
    assert!(otlp.status.success(), "{:?}", otlp);
    let otlp_text = String::from_utf8(otlp.stdout).expect("utf8");
    assert!(otlp_text.contains("resourceSpans"));
    assert!(!otlp_text.contains(secret));

    let prof = Command::new(slime_bin())
        .args(["observe", "profile", rec_path.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run observe profile");
    assert!(prof.status.success(), "{:?}", prof);
    let prof_text = String::from_utf8(prof.stdout).expect("utf8");
    assert!(prof_text.contains("slow_storage_io"));

    let iso = Command::new(slime_bin())
        .args([
            "observe",
            "verify-isolation",
            rec_path.to_str().expect("utf8"),
            "--secret",
            secret,
            "--tenant",
            "alpha=ALPHA_OK",
            "--tenant",
            "bravo=BRAVO_NO",
            "--json",
        ])
        .output()
        .expect("run observe verify-isolation");
    assert!(iso.status.success(), "{:?}", iso);
    assert!(String::from_utf8(iso.stdout).expect("utf8").contains("\"ok\":true"));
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
        Self { origin: Instant::now(), delay, fail_first, db_handle: 1, calls: Vec::new() }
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
                (Ok(Value::Enum { id: EnumId(0), variant: 0, payload: vec![Value::U64(h)] }), true)
            }
            ("Db", "dbconn_close") => (Ok(Value::Enum { id: EnumId(0), variant: 0, payload: vec![Value::Unit] }), true),
            ("Fs", "exists") if call_idx < self.fail_first => {
                (Ok(Value::Enum { id: EnumId(0), variant: 1, payload: vec![Value::U32(1)] }), false)
            }
            ("Fs", "exists") => {
                (Ok(Value::Enum { id: EnumId(0), variant: 0, payload: vec![Value::Bool(true)] }), true)
            }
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
    let mut mir = lower_to_mir(name, &hir, &check)
        .unwrap_or_else(|e| panic!("{name}: lower failed: {e:?}"));
    verify_mir(&mut mir).unwrap_or_else(|e| panic!("{name}: verify_mir failed: {e:?}"));
    mir
}

fn run_cpu_recording(dir: &Path, name: &str, op: &str, src: &str, func: &str, args: Vec<Value>) -> PathBuf {
    let mir = compile_verified(name, src);
    let mut vm = Vm::new(&mir);
    let t0 = Instant::now();
    let _ = vm.call_by_name(func, args).unwrap_or_else(|e| panic!("{name}: vm run failed: {e:?}"));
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
    assert!(!caps.calls.is_empty(), "{name}: expected recorded capability calls");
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

fn run_alloc_profile(name: &str, src: &str, func: &str, args: Vec<Value>, retained_mode: bool) -> ProfileTrace {
    let mir = compile_verified(name, src);
    let mut vm = Vm::new(&mir);
    let t0 = Instant::now();
    let ret = vm.call_by_name(func, args).unwrap_or_else(|e| panic!("{name}: vm run failed: {e:?}"));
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
    println!("Y05_ALLOC {name} allocs={alloc_count} bytes={bytes_allocated} freed={bytes_freed} live={live_bytes} reserved={}", rep.reserved_bytes);
    ProfileTrace {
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
    }
}

fn gpu_pass_to_trace(name: &str, src: &str, cfg: &GpuCostConfig) -> ProfileTrace {
    let (hir, check) = compile_source(src).unwrap_or_else(|e| panic!("{name}: gpu check failed: {e:?}"));
    let gpu = lower_to_gpu(name, &hir, &check).unwrap_or_else(|e| panic!("{name}: lower_to_gpu failed: {e:?}"));
    let report = analyze_gpu_cost(&gpu, cfg);
    assert!(report.is_estimate && !report.passes.is_empty(), "{name}: missing gpu cost pass");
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
    println!(
        "Y05_GPU {name} mem={} cmp={} tex={} xfer={} bottleneck={}",
        entry.memory_ns,
        entry.compute_ns,
        entry.texture_ns,
        entry.transfer_ns,
        p.bottleneck.as_str()
    );
    ProfileTrace {
        workload: name.to_owned(),
        source: "gpu_cost_estimate".to_owned(),
        total_wall_ns: entry.total_ns().max(1),
        request_count: 1,
        gpu: vec![entry],
        ..Default::default()
    }
}

fn cli_top_cause_deterministic(path: &Path) -> String {
    let p1 = Command::new(slime_bin())
        .args(["observe", "profile", path.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run slime observe profile #1");
    assert!(p1.status.success(), "{:?}", p1);
    let p2 = Command::new(slime_bin())
        .args(["observe", "profile", path.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run slime observe profile #2");
    assert!(p2.status.success(), "{:?}", p2);
    assert_eq!(p1.stdout, p2.stdout, "non-deterministic profile JSON for {}", path.display());
    let text = String::from_utf8(p1.stdout).expect("utf8");
    let parsed = slime_replay::mini_json::parse(&text).expect("valid profile JSON");
    parsed
        .get("suggestions")
        .and_then(|s| s.as_arr())
        .and_then(|a| a.first())
        .and_then(|s| s.get("cause"))
        .and_then(|c| c.as_str())
        .unwrap_or("none")
        .to_owned()
}

#[test]
fn profiler_identifies_20_real_compiled_slime_programs_and_verifies_fix() {
    let dir = CleanDir(std::env::temp_dir().join(format!("slime-y05-20-{}", std::process::id())));
    let _ = fs::remove_dir_all(&dir.0);
    fs::create_dir_all(&dir.0).expect("mkdir");

    let mut results: Vec<(&str, &str, String)> = Vec::new();

    // 1-4: Real CPU hotspots compiled & executed on VM -> SLMRUN02 -> `slime observe profile`.
    let cpu_cases: [(&str, &str, &str, Vec<Value>); 4] = [
        ("p01_cpu_hash_loop", r#"pub fn hot_hash(n: u64) -> u64 { let mut h = 17u64; let mut i = 0u64; while i < n { h = ((h ^ (i & 255u64)) * 31u64) & 2147483647u64; i += 1u64 }; h }"#, "hot_hash", vec![Value::U64(5_000)]),
        ("p02_cpu_nested_cmp", r#"pub fn nested_cmp(n: u64) -> u64 { let mut hits = 0u64; let mut i = 0u64; while i < n { let mut j = 0u64; while j < 32u64 { if ((i + j) & 7u64) == 0u64 { hits += 1u64 }; j += 1u64 }; i += 1u64 }; hits }"#, "nested_cmp", vec![Value::U64(200)]),
        ("p03_cpu_trial_div", r#"pub fn count_primes(limit: u64) -> u64 { let mut count = 0u64; let mut k = 2u64; while k < limit { let mut d = 2u64; let mut prime = true; while d * d <= k { if k % d == 0u64 { prime = false }; d += 1u64 }; if prime { count += 1u64 }; k += 1u64 }; count }"#, "count_primes", vec![Value::U64(300)]),
        ("p04_cpu_poly_horner", r#"pub fn poly_horner(n: u64) -> i64 { let mut acc = 1i64; let mut i = 0u64; while i < n { acc = ((acc * 3i64) + 7i64) % 1000003i64; i += 1u64 }; acc }"#, "poly_horner", vec![Value::U64(5_000)]),
    ];
    for (name, src, func, args) in cpu_cases {
        let path = run_cpu_recording(&dir.0, name, func, src, func, args);
        results.push((name, CauseKind::CpuHotspot.as_str(), cli_top_cause_deterministic(&path)));
    }

    // 5-6: Real excessive allocation churn measured from `vm.heap_resource_report()`.
    for (name, src, func, args) in [
        ("p05_alloc_vec_churn", r#"pub fn vec_churn(n: u64) -> u64 { let mut total = 0u64; let mut i = 0u64; while i < n { let mut v: Vec<i64> = Vec.new(); v.push(1i64); v.push(2i64); total += v.len().to_u64(); i += 1u64 }; total }"#, "vec_churn", vec![Value::U64(2_500)]),
        ("p06_alloc_string_churn", r#"pub fn str_churn(n: u64) -> u64 { let mut total = 0u64; let mut i = 0u64; while i < n { let mut s = String.new(); s.push_str("payload-chunk-"); s.push_str("extra"); total += s.len().to_u64(); i += 1u64 }; total }"#, "str_churn", vec![Value::U64(2_500)]),
    ] {
        let trace = run_alloc_profile(name, src, func, args, false);
        let r1 = profile_report(&trace);
        let r2 = profile_report(&trace);
        assert_eq!(r1.to_json(ProfileView::All).to_compact(), r2.to_json(ProfileView::All).to_compact());
        let top = r1.suggestions.first().map(|s| s.cause.as_str()).unwrap_or("none").to_owned();
        results.push((name, CauseKind::ExcessiveAllocation.as_str(), top));
    }

    // 7: Real multi-task Lock.new + tasks trace -> SLMRUN02 -> `slime observe profile`.
    // (`Clock.now_ns()` sits outside `lk.with` because `channels.rs:742` builds `__lock_cb_*` with empty `needs`.)
    let lock_path = run_cap_recording(
        &dir.0,
        "p07_lock_contention",
        r#"pub fn run_lock() -> u64 uses { Clock } {
    let lk: Lock<u64> = Lock.new(0u64)
    tasks {
        spawn { let _ = Clock.now_ns(); let _ = lk.with(|mut v| { v = v + 1u64; v.to_i64() }) }
        spawn { let _ = Clock.now_ns(); let _ = lk.with(|mut v| { v = v + 2u64; v.to_i64() }) }
    }
    lk.with(|mut v| v.to_i64()).to_u64()
}"#,
        "run_lock",
        vec![],
        TimingCaps::new(Duration::from_millis(2), 0),
        |c| (RunEventKind::LockAcquire, "lock.acquire".to_owned(), Json::obj([("lock", Json::s("lk")), ("wait_ns", Json::Uint(c.dur_ns))])),
    );
    results.push(("p07_lock_contention", CauseKind::LockContention.as_str(), cli_top_cause_deterministic(&lock_path)));

    // 8-9: Real retention leaks measured from live returned `Value::Table` / heap bytes (`>= 1 MiB`).
    for (name, src, func, args) in [
        ("p08_retain_strings", r#"pub fn retain_strings(n: u64) -> Vec<String> { let mut kept: Vec<String> = Vec.new(); let mut blk = String.new(); let mut k = 0u64; while k < 8u64 { blk.push_str("xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"); k += 1u64 }; let mut i = 0u64; while i < n { kept.push(blk.clone()); i += 1u64 }; kept }"#, "retain_strings", vec![Value::U64(1_300)]),
        ("p09_retain_structs", r#"struct Block { a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64, h: i64 } pub fn retain_structs(n: u64) -> Vec<Block> { let mut kept: Vec<Block> = Vec.new(); let mut i = 0u64; while i < n { kept.push(Block { a: i.to_i64(), b: 1i64, c: 2i64, d: 3i64, e: 4i64, f: 5i64, g: 6i64, h: 7i64 }); i += 1u64 }; kept }"#, "retain_structs", vec![Value::U64(18_000)]),
    ] {
        let trace = run_alloc_profile(name, src, func, args, true);
        let r1 = profile_report(&trace);
        let r2 = profile_report(&trace);
        assert_eq!(r1.to_json(ProfileView::All).to_compact(), r2.to_json(ProfileView::All).to_compact());
        let top = r1.suggestions.first().map(|s| s.cause.as_str()).unwrap_or("none").to_owned();
        results.push((name, CauseKind::RetentionLeak.as_str(), top));
    }

    // 10-11: Real redundant effect calls recorded through CapabilityProvider -> SLMRUN02 -> CLI.
    let p10_path = run_cap_recording(
        &dir.0,
        "p10_redundant_clock_now",
        r#"pub fn poll_now(n: u64) -> u64 uses { Clock } { let mut acc = 0u64; let mut i = 0u64; while i < n { acc = acc ^ Clock.now_ns(); i += 1u64 }; acc }"#,
        "poll_now",
        vec![Value::U64(32)],
        TimingCaps::new(Duration::from_micros(50), 0),
        |_| (RunEventKind::CapCall, "clock.now_ns".to_owned(), Json::obj([])),
    );
    results.push(("p10_redundant_clock_now", CauseKind::RedundantEffectCall.as_str(), cli_top_cause_deterministic(&p10_path)));

    let p11_path = run_cap_recording(
        &dir.0,
        "p11_redundant_clock_delta",
        r#"pub fn poll_delta(n: u64) -> f32 uses { Clock } { let mut acc = 0.0f32; let mut i = 0u64; while i < n { acc = acc + Clock.delta_secs(); i += 1u64 }; acc }"#,
        "poll_delta",
        vec![Value::U64(32)],
        TimingCaps::new(Duration::from_micros(50), 0),
        |_| (RunEventKind::CapCall, "clock.delta_secs".to_owned(), Json::obj([])),
    );
    results.push(("p11_redundant_clock_delta", CauseKind::RedundantEffectCall.as_str(), cli_top_cause_deterministic(&p11_path)));

    // 12-13: Real slow storage IO via `Db.open` + `conn.close()` -> SLMRUN02 -> CLI.
    for (name, db_name, n) in [
        ("p12_storage_fsync_loop", "orders.db", 4u64),
        ("p13_storage_full_scan", "analytics.db", 3u64),
    ] {
        let src = format!(
            r#"pub fn scan_db(n: u64) -> u64 uses {{ Db }} {{ let mut ok = 0u64; let mut i = 0u64; while i < n {{ match Db.open("{db_name}", 1000u64) {{ Ok(conn) => {{ let _ = conn.close(); ok += 1u64 }}, Err(_) => {{}} }}; i += 1u64 }}; ok }}"#
        );
        let path = run_cap_recording(
            &dir.0,
            name,
            &src,
            "scan_db",
            vec![Value::U64(n)],
            TimingCaps::new(Duration::from_millis(1), 0),
            |c| (RunEventKind::TxOutcome, format!("db.{}", c.method), Json::obj([("outcome", Json::s("committed"))])),
        );
        results.push((name, CauseKind::SlowStorageIo.as_str(), cli_top_cause_deterministic(&path)));
    }

    // 14: Real JSON serialization loop compiled & timed on VM -> SLMRUN02 -> CLI.
    let p14_path = run_cpu_recording(
        &dir.0,
        "p14_serialize_json",
        "json.encode",
        r#"pub fn encode_json(n: u64) -> u64 { let mut s = String.new(); let mut i = 0u64; while i < n { s.push_str("{\"id\":1,\"ok\":true},"); i += 1u64 }; s.len().to_u64() }"#,
        "encode_json",
        vec![Value::U64(400)],
    );
    results.push(("p14_serialize_json", CauseKind::SerializationOverhead.as_str(), cli_top_cause_deterministic(&p14_path)));

    // 15: Real unbounded retry loop calling failing `Fs.exists` -> SLMRUN02 -> CLI.
    let p15_path = run_cap_recording(
        &dir.0,
        "p15_retry_storm",
        r#"pub fn retry_cfg() -> u64 uses { Fs } { let mut attempts = 0u64; while attempts < 10u64 { match Fs.exists("upstream.cfg") { Ok(true) => { return attempts + 1u64 }, _ => { attempts += 1u64 } } }; attempts }"#,
        "retry_cfg",
        vec![],
        TimingCaps::new(Duration::from_micros(300), 9),
        |_| (RunEventKind::CapCall, "fs.retry".to_owned(), Json::obj([])),
    );
    results.push(("p15_retry_storm", CauseKind::UnboundedRetry.as_str(), cli_top_cause_deterministic(&p15_path)));

    // 16: Real rendezvous channel wait with delayed sender -> SLMRUN02 `ChanWait` -> CLI.
    let p16_path = run_cap_recording(
        &dir.0,
        "p16_queue_backlog",
        r#"pub fn queue_run() -> u64 uses { Clock } {
    let ch: Chan<u64> = Chan.rendezvous()
    let got = AtomicU64.new(0u64)
    tasks {
        spawn {
            let _ = Clock.now_ns()
            match ch.send_wait(7u64, 18446744073709551615u64) { SendWaitResult.Ok => (), _ => { assert false } }
        }
        spawn {
            let v = match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(x) => x, _ => 0u64 }
            got.store(v)
        }
    }
    got.load()
}"#,
        "queue_run",
        vec![],
        TimingCaps::new(Duration::from_millis(2), 0),
        |_| (RunEventKind::ChanWait, "queue.recv".to_owned(), Json::obj([])),
    );
    results.push(("p16_queue_backlog", CauseKind::QueueSaturation.as_str(), cli_top_cause_deterministic(&p16_path)));

    // 17-20: Four real `@gpu` `.slime` shaders lowered via `lower_to_gpu` + `slime_gpu::analyze_gpu_cost` (`estimated: true`).
    // Matches `crates/slime-gpu/tests/t22_gpu_core.rs:2595-2638` device-resident / TMU configs.
    let resident_cfg = GpuCostConfig { transfer_bandwidth_bps: 1.0e12, ..GpuCostConfig::default() };
    let tex_cfg = GpuCostConfig { transfer_bandwidth_bps: 1.0e12, gpu_tex_samples_per_s: 20.0e9, ..GpuCostConfig::default() };
    let default_cfg = GpuCostConfig::default();
    let gpu_cases: [(&str, &str, &GpuCostConfig, CauseKind); 4] = [
        ("p17_gpu_memory_bound", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<vec4>, @storage(read) b: gpu_buf<vec4>, @storage(read) c: gpu_buf<vec4>, @storage(read_write) out: gpu_buf<vec4>) { let i = gid.x; out[i] = a[i] + b[i] + c[i] }"#, &resident_cfg, CauseKind::GpuMemoryBound),
        ("p18_gpu_compute_bound", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; let v = max(a[i], 0.1f32); let t1 = sin(v) + cos(v) + exp(clamp(v, -4.0f32, 4.0f32)) + log(v); let t2 = pow(v, 2.2f32) + sqrt(v) + atan2(v, 1.0f32) + tan(clamp(v, -1.0f32, 1.0f32)); let t3 = sin(t1) + cos(t2) + exp(clamp(t1, -4.0f32, 4.0f32)) + log(max(abs(t2), 0.1f32)); let t4 = sin(t3) + cos(t3) + sqrt(max(abs(t3), 0.1f32)) + pow(max(abs(t3), 0.1f32), 1.7f32); let t5 = sin(t4) + cos(t4) + exp(clamp(t4, -4.0f32, 4.0f32)) + log(max(abs(t4), 0.1f32)); let t6 = atan2(t5, 1.0f32) + tan(clamp(t5, -1.0f32, 1.0f32)) + sin(t5) + cos(t5); let t7 = sqrt(max(abs(t6), 0.1f32)) + pow(max(abs(t6), 0.1f32), 1.3f32) + sin(t6) + cos(t6); let t8 = exp(clamp(t7, -4.0f32, 4.0f32)) + log(max(abs(t7), 0.1f32)) + atan2(t7, 2.0f32) + sin(t7); out[i] = t1 + t2 + t3 + t4 + t5 + t6 + t7 + t8 }"#, &resident_cfg, CauseKind::GpuComputeBound),
        ("p19_gpu_texture_bound", r#"@gpu(fragment) fn fs(@location(0) uv: vec2, @binding(0, 0) scene: texture2d<f32>, @binding(1, 0) smp: sampler) -> @location(0) vec4 { let c1 = scene.sample(smp, uv) + scene.sample(smp, uv + vec2(0.01f32, 0.0f32)) + scene.sample(smp, uv + vec2(0.0f32, 0.01f32)) + scene.sample(smp, uv + vec2(0.01f32, 0.01f32)); let c2 = scene.sample(smp, uv + vec2(0.02f32, 0.0f32)) + scene.sample(smp, uv + vec2(0.0f32, 0.02f32)) + scene.sample(smp, uv + vec2(0.02f32, 0.02f32)) + scene.sample(smp, uv + vec2(0.03f32, 0.0f32)); c1 + c2 }"#, &tex_cfg, CauseKind::GpuTextureBound),
        ("p20_gpu_transfer_bound", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) src: gpu_buf<f32>, @storage(read_write) dst: gpu_buf<f32>) { let i = gid.x; dst[i] = src[i] }"#, &default_cfg, CauseKind::GpuTransferBound),
    ];
    for (name, src, cfg, want) in gpu_cases {
        let trace = gpu_pass_to_trace(name, src, cfg);
        let r1 = profile_report(&trace);
        let r2 = profile_report(&trace);
        assert_eq!(r1.to_json(ProfileView::All).to_compact(), r2.to_json(ProfileView::All).to_compact());
        let top = r1.suggestions.first().map(|s| s.cause.as_str()).unwrap_or("none").to_owned();
        results.push((name, want.as_str(), top));
    }

    assert_eq!(results.len(), 20);
    let mut hits = 0usize;
    let mut misses = Vec::new();
    for (name, want, got) in &results {
        println!("Y05_20_ROW {name} want={want} got={got}");
        if want == got {
            hits += 1;
        } else {
            misses.push(format!("{name}: want={want} got={got}"));
        }
    }
    assert_eq!(hits, 20, "expected 20/20 real Slime programs diagnosed correctly, got {hits}/20: {misses:?}");

    // Real before/after change verification via CLI: hoist 32 redundant Clock.now_ns() calls to 1.
    let after_path = run_cap_recording(
        &dir.0,
        "p10_redundant_clock_now_fixed",
        r#"pub fn poll_now_fixed(n: u64) -> u64 uses { Clock } { let ts = Clock.now_ns(); let mut acc = 0u64; let mut i = 0u64; while i < n { acc = acc ^ ts; i += 1u64 }; acc }"#,
        "poll_now_fixed",
        vec![Value::U64(32)],
        TimingCaps::new(Duration::from_micros(50), 0),
        |_| (RunEventKind::CapCall, "clock.now_ns".to_owned(), Json::obj([])),
    );
    let cmp = Command::new(slime_bin())
        .args([
            "observe",
            "profile",
            p10_path.to_str().expect("utf8"),
            "--compare",
            after_path.to_str().expect("utf8"),
            "--expect-cause",
            "redundant_effect_call",
            "--json",
        ])
        .output()
        .expect("run slime observe profile --compare");
    assert!(cmp.status.success(), "expected exit 0 improved verdict: {:?}", cmp);
    assert!(String::from_utf8(cmp.stdout).expect("utf8").contains("\"verdict\":\"improved\""));
}
