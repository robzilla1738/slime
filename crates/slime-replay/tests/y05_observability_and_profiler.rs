//! Y05 tests: zero-code-change telemetry derivation, OTLP/OpenMetrics/JSONL/Chrome exports,
//! redaction + tenant isolation, and 5-view profiler with 20 planted slow spots + change verify.

use slime_replay::compact_ring::CompactRingWriter;
use slime_replay::mini_json::{parse as parse_json, Json};
use slime_replay::observability::{
    derive_telemetry, load_recording_archive, scan_raw_telemetry_bytes, verify_telemetry_isolation,
    ObservabilityConfig,
};
use slime_replay::profiler::{
    profile_report, verify_change, AllocEntry, CacheEntry, CauseKind, GpuEntry, LockEntry,
    ProfileTrace, ProfileView, TimeEntry,
};
use slime_replay::request_run::{RequestArchive, RequestEvent, RequestHeader};
use slime_replay::slimerun::RunEventKind;

fn ev(seq: u64, kind: RunEventKind, req: &str, ns: u64, payload: Json) -> RequestEvent {
    RequestEvent {
        seq,
        kind,
        task_id: 1,
        request_id: req.to_owned(),
        handle: None,
        monotonic_ns: Some(ns),
        span: None,
        callers: Vec::new(),
        payload,
    }
}

#[test]
fn derive_telemetry_from_slmrun02_redacts_secrets_isolates_tenants_and_links_recordings() {
    let secret = "sk_live_Y05_TOP_SECRET_123456";
    let canary_a = "CANARY_ALPHA_ONLY_9001";
    let canary_b = "CANARY_BRAVO_ONLY_9002";

    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![
        ev(
            1,
            RunEventKind::RequestStart,
            "req-ok-a",
            1_000_000,
            Json::obj([
                ("op", Json::s("http.import")),
                ("tenant_id", Json::s("alpha")),
                ("authorization", Json::s(format!("Bearer {secret}"))),
                ("note", Json::s(format!("tenant={canary_a}"))),
            ]),
        ),
        ev(
            2,
            RunEventKind::TxOutcome,
            "req-ok-a",
            5_000_000,
            Json::obj([
                ("op", Json::s("db.commit")),
                ("tenant_id", Json::s("alpha")),
                ("outcome", Json::s("committed")),
                ("duration_ms", Json::Uint(4)),
            ]),
        ),
        ev(
            3,
            RunEventKind::RequestStart,
            "req-fail-b",
            10_000_000,
            Json::obj([
                ("op", Json::s("http.import")),
                ("tenant_id", Json::s("bravo")),
                ("api_key", Json::s(secret)),
                ("note", Json::s(format!("tenant={canary_b} raw={secret}"))),
            ]),
        ),
        ev(
            4,
            RunEventKind::TxOutcome,
            "req-fail-b",
            260_000_000,
            Json::obj([
                ("op", Json::s("db.commit")),
                ("tenant_id", Json::s("bravo")),
                ("outcome", Json::s("failed")),
                ("status", Json::Uint(503)),
                ("duration_ms", Json::Uint(250)),
            ]),
        ),
    ];

    let bytes = archive.encode().expect("encode SLMRUN02");
    let loaded = load_recording_archive(&bytes).expect("decode SLMRUN02");
    let cfg = ObservabilityConfig {
        service_name: "order-service".to_owned(),
        service_version: "1.0.0".to_owned(),
        slow_request_ms: 100.0,
        recording_path: Some("runs/order.slimerun".to_owned()),
        ..ObservabilityConfig::default()
    };
    let tel = derive_telemetry(&loaded, &cfg);
    assert_eq!(tel.metrics.requests_total, 2);
    assert_eq!(tel.metrics.request_errors_total, 1);
    assert_eq!(tel.metrics.request_slow_total, 1);
    assert_eq!(tel.failed_or_slow_refs.len(), 1);
    assert_eq!(tel.failed_or_slow_refs[0].request_id, "req-fail-b");
    assert_eq!(tel.failed_or_slow_refs[0].reason, "failed_and_slow");

    let otlp = tel.to_otlp_json();
    let parsed_otlp = parse_json(&otlp).expect("valid OTLP JSON");
    assert!(parsed_otlp.get("resourceSpans").is_some());
    assert!(tel.to_openmetrics().contains("slime_requests_total"));
    assert!(tel.to_structured_logs_jsonl().contains("req-fail-b"));
    assert!(tel.to_chrome_trace_json().contains("traceEvents"));

    let iso = verify_telemetry_isolation(
        &tel,
        &[
            ("alpha".to_owned(), canary_a.to_owned()),
            ("bravo".to_owned(), canary_b.to_owned()),
        ],
        &[secret.to_owned()],
    );
    assert!(iso.ok, "unexpected leaks: {:?}", iso);

    // Negative control: disabling redaction leaks secret and scanner MUST catch it.
    let unsafe_cfg = ObservabilityConfig {
        redact_sensitive: false,
        ..cfg
    };
    let unsafe_tel = derive_telemetry(&loaded, &unsafe_cfg);
    let bad_iso = verify_telemetry_isolation(&unsafe_tel, &[], &[secret.to_owned()]);
    assert!(!bad_iso.ok, "negative control must catch leaked secret");
}

#[test]
fn load_recording_archive_supports_slmrng01_ring() {
    let mut ring = CompactRingWriter::new(8192, 0, false).expect("create SLMRNG01 ring");
    ring.append_batch(&[ev(
        1,
        RunEventKind::RequestStart,
        "ring-req-1",
        1_000_000,
        Json::obj([("op", Json::s("http.get")), ("tenant_id", Json::s("t1"))]),
    )])
    .expect("append ring event");
    let loaded = load_recording_archive(ring.as_bytes()).expect("decode SLMRNG01");
    assert_eq!(loaded.events.len(), 1);
    let tel = derive_telemetry(&loaded, &ObservabilityConfig::default());
    assert_eq!(tel.metrics.requests_total, 1);
}

// Unit coverage of all 14 `CauseKind` scoring formulas, JSON schema (incl. hardware PMU
// `CacheThrashing` reserved for `G10`), and `verify_change` regression detection.
// For the 20 real compiled/executed `.slime` programs, see
// `crates/slime-cli/tests/y05_observe_cli.rs::profiler_identifies_20_real_compiled_slime_programs_and_verifies_fix`.
#[test]
fn profiler_scoring_formulas_cover_all_14_causes_deterministically() {
    let cases: Vec<(ProfileTrace, CauseKind)> = vec![
        // 1-2: CPU hotspots
        (ProfileTrace {
            workload: "w01_hash_loop".into(), source: "trace".into(), total_wall_ns: 100_000_000, request_count: 10,
            time: vec![TimeEntry { name: "hot_hash".into(), calls: 10, inclusive_ns: 80_000_000, exclusive_ns: 80_000_000, max_ns: 9_000_000 }],
            ..Default::default()
        }, CauseKind::CpuHotspot),
        (ProfileTrace {
            workload: "w02_sort_cmp".into(), source: "trace".into(), total_wall_ns: 50_000_000, request_count: 5,
            time: vec![
                TimeEntry { name: "cmp_key".into(), calls: 50, inclusive_ns: 42_000_000, exclusive_ns: 42_000_000, max_ns: 1_000_000 },
                TimeEntry { name: "io_flush".into(), calls: 5, inclusive_ns: 3_000_000, exclusive_ns: 3_000_000, max_ns: 700_000 },
            ],
            ..Default::default()
        }, CauseKind::CpuHotspot),
        // 3-4: Excessive allocations
        (ProfileTrace {
            workload: "w03_vec_churn".into(), source: "trace".into(), total_wall_ns: 20_000_000, request_count: 1,
            alloc: vec![AllocEntry { site: "build_rows".into(), alloc_count: 25_000, bytes_allocated: 16_000_000, bytes_freed: 15_900_000, peak_live_bytes: 200_000 }],
            ..Default::default()
        }, CauseKind::ExcessiveAllocation),
        (ProfileTrace {
            workload: "w04_string_concat".into(), source: "trace".into(), total_wall_ns: 40_000_000, request_count: 10,
            alloc: vec![AllocEntry { site: "format_msg".into(), alloc_count: 40_000, bytes_allocated: 24_000_000, bytes_freed: 23_500_000, peak_live_bytes: 500_000 }],
            ..Default::default()
        }, CauseKind::ExcessiveAllocation),
        // 5-6: Retention leaks
        (ProfileTrace {
            workload: "w05_unbounded_cache".into(), source: "trace".into(), total_wall_ns: 30_000_000, request_count: 100,
            alloc: vec![AllocEntry { site: "session_map".into(), alloc_count: 100, bytes_allocated: 64_000_000, bytes_freed: 2_000_000, peak_live_bytes: 62_000_000 }],
            ..Default::default()
        }, CauseKind::RetentionLeak),
        (ProfileTrace {
            workload: "w06_forgotten_close".into(), source: "trace".into(), total_wall_ns: 30_000_000, request_count: 20,
            alloc: vec![AllocEntry { site: "frame_pool".into(), alloc_count: 20, bytes_allocated: 16_000_000, bytes_freed: 1_000_000, peak_live_bytes: 15_000_000 }],
            ..Default::default()
        }, CauseKind::RetentionLeak),
        // 7-8: Cache thrashing
        (ProfileTrace {
            workload: "w07_aos_stride".into(), source: "trace".into(), total_wall_ns: 100_000_000, request_count: 1,
            cache: vec![CacheEntry { name: "particle_step".into(), hits: 10_000, misses: 90_000, working_set_bytes: 64_000_000, stall_ns: 65_000_000 }],
            ..Default::default()
        }, CauseKind::CacheThrashing),
        (ProfileTrace {
            workload: "w08_pointer_chase".into(), source: "trace".into(), total_wall_ns: 80_000_000, request_count: 1,
            cache: vec![CacheEntry { name: "tree_lookup".into(), hits: 20_000, misses: 80_000, working_set_bytes: 48_000_000, stall_ns: 52_000_000 }],
            ..Default::default()
        }, CauseKind::CacheThrashing),
        // 9-10: Lock contention
        (ProfileTrace {
            workload: "w09_global_mutex".into(), source: "trace".into(), total_wall_ns: 100_000_000, request_count: 100,
            locks: vec![LockEntry { lock_name: "ledger_mtx".into(), acquires: 1000, contended: 850, wait_ns: 70_000_000, hold_ns: 20_000_000, max_wait_ns: 5_000_000 }],
            ..Default::default()
        }, CauseKind::LockContention),
        (ProfileTrace {
            workload: "w10_pool_lock".into(), source: "trace".into(), total_wall_ns: 60_000_000, request_count: 60,
            locks: vec![LockEntry { lock_name: "conn_pool".into(), acquires: 600, contended: 420, wait_ns: 38_000_000, hold_ns: 8_000_000, max_wait_ns: 2_000_000 }],
            ..Default::default()
        }, CauseKind::LockContention),
        // 11-14: Four GPU bottlenecks
        (ProfileTrace {
            workload: "w11_gpu_mem".into(), source: "trace".into(), total_wall_ns: 10_000_000, request_count: 1,
            gpu: vec![GpuEntry { pass: "gbuffer".into(), stage: "fragment".into(), invocations: 1_000_000, memory_ns: 7_000_000, compute_ns: 500_000, texture_ns: 200_000, transfer_ns: 100_000, occupancy: 0.75, estimated: false }],
            ..Default::default()
        }, CauseKind::GpuMemoryBound),
        (ProfileTrace {
            workload: "w12_gpu_compute".into(), source: "trace".into(), total_wall_ns: 10_000_000, request_count: 1,
            gpu: vec![GpuEntry { pass: "raymarch".into(), stage: "compute".into(), invocations: 500_000, memory_ns: 400_000, compute_ns: 8_000_000, texture_ns: 100_000, transfer_ns: 100_000, occupancy: 0.35, estimated: false }],
            ..Default::default()
        }, CauseKind::GpuComputeBound),
        (ProfileTrace {
            workload: "w13_gpu_tex".into(), source: "trace".into(), total_wall_ns: 10_000_000, request_count: 1,
            gpu: vec![GpuEntry { pass: "blur".into(), stage: "fragment".into(), invocations: 2_000_000, memory_ns: 500_000, compute_ns: 400_000, texture_ns: 7_500_000, transfer_ns: 100_000, occupancy: 0.80, estimated: false }],
            ..Default::default()
        }, CauseKind::GpuTextureBound),
        (ProfileTrace {
            workload: "w14_gpu_xfer".into(), source: "trace".into(), total_wall_ns: 10_000_000, request_count: 1,
            gpu: vec![GpuEntry { pass: "upload_mesh".into(), stage: "copy".into(), invocations: 64, memory_ns: 300_000, compute_ns: 100_000, texture_ns: 0, transfer_ns: 8_200_000, occupancy: 1.0, estimated: false }],
            ..Default::default()
        }, CauseKind::GpuTransferBound),
        // 15-16: Slow storage IO
        (ProfileTrace {
            workload: "w15_fsync_per_row".into(), source: "trace".into(), total_wall_ns: 200_000_000, request_count: 10,
            storage_io_ns: 170_000_000,
            ..Default::default()
        }, CauseKind::SlowStorageIo),
        (ProfileTrace {
            workload: "w16_full_table_scan".into(), source: "trace".into(), total_wall_ns: 120_000_000, request_count: 4,
            storage_io_ns: 95_000_000,
            ..Default::default()
        }, CauseKind::SlowStorageIo),
        // 17: Redundant effect call
        (ProfileTrace {
            workload: "w17_n_plus_one".into(), source: "trace".into(), total_wall_ns: 100_000_000, request_count: 2,
            time: vec![TimeEntry { name: "db_read_row".into(), calls: 400, inclusive_ns: 75_000_000, exclusive_ns: 75_000_000, max_ns: 500_000 }],
            ..Default::default()
        }, CauseKind::RedundantEffectCall),
        // 18: Unbounded retry
        (ProfileTrace {
            workload: "w18_retry_storm".into(), source: "trace".into(), total_wall_ns: 150_000_000, request_count: 5,
            retry_count: 40, retry_wait_ns: 110_000_000,
            ..Default::default()
        }, CauseKind::UnboundedRetry),
        // 19: Serialization overhead
        (ProfileTrace {
            workload: "w19_double_json".into(), source: "trace".into(), total_wall_ns: 80_000_000, request_count: 10,
            serialization_ns: 58_000_000,
            ..Default::default()
        }, CauseKind::SerializationOverhead),
        // 20: Queue saturation
        (ProfileTrace {
            workload: "w20_queue_backlog".into(), source: "trace".into(), total_wall_ns: 200_000_000, request_count: 20,
            queue_wait_ns: 160_000_000,
            ..Default::default()
        }, CauseKind::QueueSaturation),
    ];

    assert_eq!(cases.len(), 20);
    let mut hits = 0usize;
    for (trace, expected) in &cases {
        let r1 = profile_report(trace);
        let r2 = profile_report(trace);
        // Replay determinism: identical counts & JSON byte-for-byte.
        assert_eq!(
            r1.to_json(ProfileView::All).to_compact(),
            r2.to_json(ProfileView::All).to_compact()
        );
        if r1.suggestions.first().map(|s| s.cause) == Some(*expected) {
            hits += 1;
        }
    }
    assert!(hits >= 19, "planted slow-spot top-1 accuracy {hits}/20 below 19/20 bar");

    // Verify before/after change checking.
    let before = profile_report(&cases[8].0);
    let after = profile_report(&ProfileTrace {
        workload: "w09_global_mutex_fixed".into(),
        source: "trace".into(),
        total_wall_ns: 35_000_000,
        request_count: 100,
        locks: vec![LockEntry {
            lock_name: "ledger_mtx".into(),
            acquires: 1000,
            contended: 20,
            wait_ns: 3_000_000,
            hold_ns: 10_000_000,
            max_wait_ns: 200_000,
        }],
        ..Default::default()
    });
    let verified = verify_change(&before, &after, CauseKind::LockContention);
    assert_eq!(verified.verdict, "improved");
    assert!(verified.reduction_pct > 90.0);

    // Same-view sibling regression must be detected.
    let regressed_after = profile_report(&ProfileTrace {
        workload: "w09_sibling_regress".into(),
        source: "trace".into(),
        total_wall_ns: 120_000_000,
        request_count: 100,
        storage_io_ns: 10_000_000,
        locks: after.trace.locks.clone(),
        time: vec![TimeEntry { name: "hot".into(), calls: 10, inclusive_ns: 90_000_000, exclusive_ns: 90_000_000, max_ns: 10_000_000 }],
        ..Default::default()
    });
    let before_with_time = profile_report(&ProfileTrace {
        time: vec![TimeEntry { name: "hot".into(), calls: 10, inclusive_ns: 5_000_000, exclusive_ns: 5_000_000, max_ns: 1_000_000 }],
        ..cases[8].0.clone()
    });
    let reg = verify_change(&before_with_time, &regressed_after, CauseKind::LockContention);
    assert_eq!(reg.verdict, "regressed");
    assert!(reg.regressed_views.iter().any(|v| v == "time"));

    // Exact tie between texture_ns and memory_ns matches `slime-gpu/src/cost.rs:399` (TextureBound).
    let tie = GpuEntry {
        pass: "blur".into(),
        stage: "fragment".into(),
        invocations: 65_536,
        memory_ns: 26_215,
        compute_ns: 1_000,
        texture_ns: 26_215,
        transfer_ns: 0,
        occupancy: 1.0,
        estimated: true,
    };
    assert_eq!(tie.dominant_cause(), CauseKind::GpuTextureBound);
}

#[test]
fn observability_round2_traceparent_pii_isolation_and_error_tokens() {
    let tp = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    let ssn = "123-45-6789";
    let pan = "4111-1111-1111-1111";
    let email = "alice@example.com";

    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![
        ev(
            1,
            RunEventKind::RequestStart,
            "req-tp",
            1_000_000,
            Json::obj([
                ("op", Json::s("sandbox.exec")),
                ("traceparent", Json::s(tp)),
                ("tenant_id", Json::s("t1")),
                ("outcome", Json::s("deferred")),
                ("error", Json::Bool(false)),
                ("note", Json::s(format!("ssn={ssn} pan={pan} email={email}"))),
            ]),
        ),
        ev(
            2,
            RunEventKind::ResponseSent,
            "req-tp",
            250_000_000,
            Json::obj([
                ("op", Json::s("sandbox.done")),
                ("tenant_id", Json::s("t1")),
                ("duration_ms", Json::Uint(249)),
                ("outcome", Json::s("override_ok")),
            ]),
        ),
    ];
    let cfg = ObservabilityConfig {
        service_name: "svc".to_owned(),
        max_tenant_cardinality: 1,
        ..ObservabilityConfig::default()
    };
    let tel = derive_telemetry(&archive, &cfg);
    let root = tel.spans.iter().find(|s| s.kind == "SERVER").expect("root span");
    assert_eq!(root.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(root.parent_span_id, "00f067aa0ba902b7");
    assert_eq!(root.end_ns, 250_000_000);
    assert_eq!(tel.metrics.request_errors_total, 0);
    assert!(tel.to_openmetrics().contains("slime_effect_duration_ms_total"));

    let iso = verify_telemetry_isolation(
        &tel,
        &[("t1".to_owned(), "T1_CANARY".to_owned())],
        &[ssn.to_owned(), pan.to_owned(), email.to_owned()],
    );
    assert!(iso.ok, "unexpected leaks: {:?}", iso);

    // Raw scanner must catch cross-tenant canary inside OTLP JSON.
    let raw_otlp = r#"{"resourceSpans":[{"scopeSpans":[{"spans":[{"name":"leak","attributes":[{"key":"slime.tenant_id","value":{"stringValue":"alpha"}},{"key":"note","value":{"stringValue":"BRAVO_CANARY_88"}}]}]}]}]}"#;
    let raw_report = scan_raw_telemetry_bytes(
        raw_otlp.as_bytes(),
        &[],
        &[("bravo".to_owned(), "BRAVO_CANARY_88".to_owned())],
    );
    assert!(!raw_report.ok);

    // Interleaved profiler durations + "sandbox" must NOT classify as storage_io.
    let mut interleaved = RequestArchive::new(RequestHeader::default());
    interleaved.events = vec![
        ev(1, RunEventKind::CapCall, "a", 1_000_000, Json::obj([("op", Json::s("sandbox.run"))])),
        ev(2, RunEventKind::CapCall, "b", 2_000_000, Json::obj([("op", Json::s("feedback.log"))])),
        ev(3, RunEventKind::CapCall, "a", 51_000_000, Json::obj([("op", Json::s("sandbox.end"))])),
        ev(4, RunEventKind::CapCall, "b", 7_000_000, Json::obj([("op", Json::s("feedback.end"))])),
    ];
    let pt = ProfileTrace::from_request_archive(&interleaved, "interleaved");
    assert_eq!(pt.storage_io_ns, 0);
    let run_entry = pt.time.iter().find(|t| t.name == "sandbox.run").expect("sandbox.run");
    assert_eq!(run_entry.exclusive_ns, 50_000_000);

    // Embedded credential tokens inside identifiers/paths must be scrubbed everywhere.
    let emb_secret = "sk_live_ADV_IDENT_SECRET_88888";
    let mut emb_arch = RequestArchive::new(RequestHeader::default());
    emb_arch.events = vec![ev(
        1,
        RunEventKind::RequestStart,
        &format!("req-{emb_secret}"),
        1_000_000,
        Json::obj([
            ("op", Json::s(format!("op/{emb_secret}"))),
            ("tenant_id", Json::s("alpha")),
            ("duration_ms", Json::Uint(250)),
        ]),
    )];
    let emb_tel = derive_telemetry(&emb_arch, &ObservabilityConfig::default());
    assert!(verify_telemetry_isolation(&emb_tel, &[], &[emb_secret.to_owned()]).ok);

    // Single-event archive with duration_ms must populate total_wall_ns.
    let single_pt = ProfileTrace::from_request_archive(&emb_arch, "single");
    assert_eq!(single_pt.total_wall_ns, 250_000_000);

    // Fixing RetentionLeak by blowing up alloc_count/bytes_allocated MUST report regressed.
    let leak_before = profile_report(&ProfileTrace {
        workload: "leak".into(),
        source: "trace".into(),
        total_wall_ns: 30_000_000,
        request_count: 100,
        alloc: vec![AllocEntry { site: "s".into(), alloc_count: 100, bytes_allocated: 16_000_000, bytes_freed: 1_000_000, peak_live_bytes: 15_000_000 }],
        ..Default::default()
    });
    let leak_after = profile_report(&ProfileTrace {
        workload: "leak_fixed_badly".into(),
        source: "trace".into(),
        total_wall_ns: 30_000_000,
        request_count: 100,
        alloc: vec![AllocEntry { site: "s".into(), alloc_count: 100_000, bytes_allocated: 160_000_000, bytes_freed: 159_900_000, peak_live_bytes: 500_000 }],
        ..Default::default()
    });
    let leak_ver = verify_change(&leak_before, &leak_after, CauseKind::RetentionLeak);
    assert_eq!(leak_ver.verdict, "regressed");
    assert!(leak_ver.regressed_views.iter().any(|v| v == "alloc_count"));
    assert!(leak_ver.regressed_views.iter().any(|v| v == "bytes_allocated"));
}

#[test]
fn observability_extracts_traceparent_and_tenant_from_native_http_headers() {
    let secret = "sk_live_NATIVE_HDR_SECRET_424242";
    let cookie = "sid=supersecretcookievalue";
    let tp_ok = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    let tp_fail = "00-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bbbbbbbbbbbbbbbb-01";

    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![
        ev(
            1,
            RunEventKind::RequestStart,
            "ord-1",
            1_000_000,
            Json::obj([
                ("method", Json::s("POST")),
                ("path", Json::s("/import")),
                (
                    "headers",
                    Json::obj([
                        ("Traceparent", Json::s(tp_ok)),
                        ("X-Tenant-Id", Json::s("alpha")),
                        ("Authorization", Json::s(format!("Bearer {secret}"))),
                        ("Cookie", Json::s(cookie)),
                    ]),
                ),
            ]),
        ),
        ev(
            2,
            RunEventKind::ResponseSent,
            "ord-1",
            4_000_000,
            Json::obj([("status", Json::Uint(200))]),
        ),
        ev(
            3,
            RunEventKind::RequestStart,
            "ord-miss-1",
            10_000_000,
            Json::obj([
                ("method", Json::s("GET")),
                ("path", Json::s("/orders/9999")),
                (
                    "headers",
                    Json::obj([
                        ("traceparent", Json::s(tp_fail)),
                        ("x-tenant-id", Json::s("bravo")),
                    ]),
                ),
            ]),
        ),
        ev(
            4,
            RunEventKind::ResponseSent,
            "ord-miss-1",
            12_000_000,
            Json::obj([("status", Json::Uint(404))]),
        ),
        ev(
            5,
            RunEventKind::RequestStart,
            "ord-redacted",
            20_000_000,
            Json::obj([
                ("method", Json::s("GET")),
                ("path", Json::s("/orders/1")),
                (
                    "headers",
                    Json::obj([
                        ("Traceparent", Json::s("00-00000000000000000000000000000000-00f067aa0ba902b7-01")),
                        ("X-Tenant-Id", Json::s("<REDACTED>")),
                    ]),
                ),
            ]),
        ),
        ev(
            6,
            RunEventKind::RequestStart,
            "ord-top-redacted",
            30_000_000,
            Json::obj([
                ("method", Json::s("GET")),
                ("path", Json::s("/orders/2")),
                ("tenant_id", Json::s("<REDACTED>")),
                ("traceparent", Json::s("<REDACTED>")),
                (
                    "headers",
                    Json::obj([
                        ("traceparent", Json::s(tp_ok)),
                        ("x-tenant-id", Json::s("epsilon-uk")),
                    ]),
                ),
            ]),
        ),
    ];

    let cfg = ObservabilityConfig {
        service_name: "slime-order".to_owned(),
        recording_path: Some("runs/native.slimerun".to_owned()),
        ..ObservabilityConfig::default()
    };
    let tel = derive_telemetry(&archive, &cfg);

    let ok_root = tel
        .spans
        .iter()
        .find(|s| s.kind == "SERVER" && s.request_id == "ord-1")
        .expect("ord-1 root span");
    assert_eq!(ok_root.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(ok_root.parent_span_id, "00f067aa0ba902b7");
    assert_eq!(ok_root.tenant_id.as_deref(), Some("alpha"));

    let fail_root = tel
        .spans
        .iter()
        .find(|s| s.kind == "SERVER" && s.request_id == "ord-miss-1")
        .expect("ord-miss-1 root span");
    assert_eq!(fail_root.trace_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(fail_root.parent_span_id, "bbbbbbbbbbbbbbbb");
    assert_eq!(fail_root.tenant_id.as_deref(), Some("bravo"));
    assert!(fail_root.recording_ref.is_some());

    let red_root = tel
        .spans
        .iter()
        .find(|s| s.kind == "SERVER" && s.request_id == "ord-redacted")
        .expect("ord-redacted root span");
    assert_ne!(red_root.trace_id, "00000000000000000000000000000000");
    assert!(red_root.parent_span_id.is_empty());
    assert_eq!(red_root.tenant_id, None);

    let top_red_root = tel
        .spans
        .iter()
        .find(|s| s.kind == "SERVER" && s.request_id == "ord-top-redacted")
        .expect("ord-top-redacted root span");
    assert_eq!(top_red_root.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(top_red_root.parent_span_id, "00f067aa0ba902b7");
    assert_eq!(top_red_root.tenant_id, None);

    let metrics = tel.to_openmetrics();
    assert!(metrics.contains("slime_tenant_requests_total{service=\"slime-order\",tenant=\"alpha\"} 1"));
    assert!(metrics.contains("slime_tenant_requests_total{service=\"slime-order\",tenant=\"bravo\"} 1"));
    assert!(metrics.contains("slime_tenant_errors_total{service=\"slime-order\",tenant=\"bravo\"} 1"));
    assert!(!metrics.contains("<REDACTED>"));
    assert!(!tel.metrics.per_tenant_requests.contains_key("<REDACTED>"));

    let iso = verify_telemetry_isolation(&tel, &[], &[secret.to_owned(), cookie.to_owned()]);
    assert!(iso.ok, "unexpected leaks: {:?}", iso);
}
