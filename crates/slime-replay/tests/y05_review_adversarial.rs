//! Blind adversarial review tests for Y05 (`slime-replay::{observability, profiler}`).

use slime_replay::mini_json::Json;
use slime_replay::observability::{
    derive_telemetry, scan_raw_telemetry_bytes, verify_telemetry_isolation, ObservabilityConfig,
    SpanStatus,
};
use slime_replay::profiler::{
    profile_report, verify_change, AllocEntry, CauseKind, LockEntry, ProfileTrace, TimeEntry,
};
use slime_replay::request_run::{RequestArchive, RequestEvent, RequestHeader};
use slime_replay::slimerun::RunEventKind;

fn ev(seq: u64, kind: RunEventKind, task_id: u32, req: &str, ns: u64, payload: Json) -> RequestEvent {
    RequestEvent {
        seq,
        kind,
        task_id,
        request_id: req.to_owned(),
        handle: None,
        monotonic_ns: Some(ns),
        span: None,
        callers: Vec::new(),
        payload,
    }
}

#[test]
fn adv_traceparent_header_preserves_w3c_trace_id() {
    let expected_trace = "4bf92f3577b34da6a3ce929d0e0e4736";
    let tp = format!("00-{expected_trace}-00f067aa0ba902b7-01");
    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![ev(
        1,
        RunEventKind::RequestStart,
        1,
        "req-tp",
        1_000_000,
        Json::obj([
            ("op", Json::s("http.get")),
            ("traceparent", Json::s(tp)),
        ]),
    )];
    let tel = derive_telemetry(&archive, &ObservabilityConfig::default());
    assert_eq!(tel.spans[0].trace_id, expected_trace);
}

#[test]
fn adv_default_redaction_covers_identifiers_nested_objects_and_pii() {
    let secret = "sk_live_ADV_IDENT_SECRET_88888";
    let ssn = "123-45-6789";
    let pan = "4111-1111-1111-1111";
    let email = "alice@example.com";
    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![ev(
        1,
        RunEventKind::RequestStart,
        1,
        &format!("req-{secret}"),
        1_000_000,
        Json::obj([
            ("op", Json::s(format!("GET /items?key={secret}"))),
            ("tenant_id", Json::s(email)),
            ("note", Json::s(format!("ssn={ssn} pan={pan} email={email}"))),
            (
                "meta",
                Json::obj([
                    ("email", Json::s(email)),
                    ("card-number", Json::s(pan)),
                    ("raw_body", Json::s(secret)),
                ]),
            ),
        ]),
    )];
    let tel = derive_telemetry(&archive, &ObservabilityConfig::default());
    let iso = verify_telemetry_isolation(
        &tel,
        &[],
        &[
            secret.to_owned(),
            ssn.to_owned(),
            pan.to_owned(),
            email.to_owned(),
        ],
    );
    assert!(iso.ok, "default telemetry leaked sensitive values: {:?}", iso);
}

#[test]
fn adv_isolation_catches_untagged_and_non_jsonl_and_no_overflow_fp() {
    let canary_a = "CANARY_ALPHA_ADV_111";
    let canary_b = "CANARY_BRAVO_ADV_222";

    // 1. Untagged system task carrying tenant canary must be flagged.
    let mut untagged = RequestArchive::new(RequestHeader::default());
    untagged.events = vec![ev(
        1,
        RunEventKind::CapCall,
        7,
        "",
        1_000_000,
        Json::obj([("op", Json::s("bg.flush")), ("note", Json::s(canary_a))]),
    )];
    let untagged_tel = derive_telemetry(&untagged, &ObservabilityConfig::default());
    let untagged_iso =
        verify_telemetry_isolation(&untagged_tel, &[("alpha".into(), canary_a.into())], &[]);
    assert!(!untagged_iso.ok, "untagged span leaking alpha canary must fail isolation");

    // 2. scan_raw_telemetry_bytes must catch canary leak inside OTLP JSON and OpenMetrics.
    let mut leaked = RequestArchive::new(RequestHeader::default());
    leaked.events = vec![ev(
        1,
        RunEventKind::RequestStart,
        1,
        "r-a",
        1_000_000,
        Json::obj([
            ("op", Json::s("http.get")),
            ("tenant_id", Json::s("alpha")),
            ("note", Json::s(canary_b)),
        ]),
    )];
    let leaked_tel = derive_telemetry(&leaked, &ObservabilityConfig::default());
    let otlp_report = scan_raw_telemetry_bytes(
        leaked_tel.to_otlp_json().as_bytes(),
        &[],
        &[("alpha".into(), canary_a.into()), ("bravo".into(), canary_b.into())],
    );
    assert!(!otlp_report.ok, "OTLP JSON cross-tenant canary leak must be detected");

    // 3. Cardinality overflow into "_other" must NOT false-positive a tenant's own canary.
    let mut overflow = RequestArchive::new(RequestHeader::default());
    overflow.events = vec![
        ev(
            1,
            RunEventKind::RequestStart,
            1,
            "r1",
            1_000_000,
            Json::obj([
                ("op", Json::s("http.get")),
                ("tenant_id", Json::s("alpha")),
                ("note", Json::s(canary_a)),
            ]),
        ),
        ev(
            2,
            RunEventKind::RequestStart,
            2,
            "r2",
            2_000_000,
            Json::obj([
                ("op", Json::s("http.get")),
                ("tenant_id", Json::s("bravo")),
                ("note", Json::s(canary_b)),
            ]),
        ),
    ];
    let cfg = ObservabilityConfig {
        max_tenant_cardinality: 1,
        ..ObservabilityConfig::default()
    };
    let ov_tel = derive_telemetry(&overflow, &cfg);
    let ov_iso = verify_telemetry_isolation(
        &ov_tel,
        &[("alpha".into(), canary_a.into()), ("bravo".into(), canary_b.into())],
        &[],
    );
    assert!(ov_iso.ok, "cardinality overflow false-positived own canary: {:?}", ov_iso);
}

#[test]
fn adv_is_error_event_rejects_benign_outcomes() {
    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![
        ev(
            1,
            RunEventKind::TxOutcome,
            1,
            "r-deferred",
            1_000_000,
            Json::obj([("op", Json::s("tx")), ("outcome", Json::s("deferred"))]),
        ),
        ev(
            2,
            RunEventKind::TxOutcome,
            2,
            "r-override",
            2_000_000,
            Json::obj([("op", Json::s("tx")), ("outcome", Json::s("override"))]),
        ),
        ev(
            3,
            RunEventKind::ResponseSent,
            3,
            "r-false-err",
            3_000_000,
            Json::obj([("op", Json::s("http.resp")), ("error", Json::Bool(false))]),
        ),
        ev(
            4,
            RunEventKind::ResponseSent,
            4,
            "r-empty-err",
            4_000_000,
            Json::obj([("op", Json::s("http.resp")), ("error", Json::s(""))]),
        ),
    ];
    let tel = derive_telemetry(&archive, &ObservabilityConfig::default());
    assert_eq!(
        tel.metrics.request_errors_total, 0,
        "benign outcomes flagged as errors: {:?}",
        tel.spans
            .iter()
            .filter(|s| s.status == SpanStatus::Error)
            .map(|s| &s.request_id)
            .collect::<Vec<_>>()
    );
}

#[test]
fn adv_profiler_edge_cases_and_verify_change_regressions() {
    // 1. Interleaved requests and non-storage substrings ("sandbox", "feedback").
    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![
        ev(1, RunEventKind::RequestStart, 1, "r1", 1_000_000, Json::obj([("op", Json::s("sandbox"))])),
        ev(2, RunEventKind::RequestStart, 2, "r2", 2_000_000, Json::obj([("op", Json::s("feedback"))])),
        ev(3, RunEventKind::ResponseSent, 1, "r1", 51_000_000, Json::obj([("op", Json::s("http.resp"))])),
        ev(4, RunEventKind::ResponseSent, 2, "r2", 52_000_000, Json::obj([("op", Json::s("http.resp"))])),
    ];
    let trace = ProfileTrace::from_request_archive(&archive, "interleaved");
    assert_eq!(trace.storage_io_ns, 0, "sandbox/feedback misclassified as storage I/O");
    let sandbox = trace.time.iter().find(|e| e.name == "sandbox").expect("sandbox entry");
    assert_eq!(sandbox.exclusive_ns, 50_000_000, "interleaved request duration lost");

    // 2. from_json with retry_wait_ns and omitted total_wall_ns must stay bounded.
    let retry_trace = ProfileTrace::from_json(r#"{"workload":"r","retry_count":10,"retry_wait_ns":50000000}"#)
        .expect("parse retry trace");
    let rep = profile_report(&retry_trace);
    assert!(
        rep.total_wall_ns >= 50_000_000 && rep.suggestions[0].score <= 2.0,
        "retry_wait_ns omitted from total_wall_ns fallback: wall={} score={}",
        rep.total_wall_ns,
        rep.suggestions[0].score
    );

    // 3. verify_change must catch >10% regression in time/wall and sibling alloc metric.
    let before_lock = profile_report(&ProfileTrace {
        workload: "b".into(),
        source: "trace".into(),
        total_wall_ns: 100_000_000,
        request_count: 10,
        time: vec![TimeEntry { name: "work".into(), calls: 10, inclusive_ns: 20_000_000, exclusive_ns: 20_000_000, max_ns: 2_000_000 }],
        locks: vec![LockEntry { lock_name: "m".into(), acquires: 100, contended: 80, wait_ns: 80_000_000, hold_ns: 10_000_000, max_wait_ns: 5_000_000 }],
        ..Default::default()
    });
    let after_slow_cpu = profile_report(&ProfileTrace {
        workload: "a".into(),
        source: "trace".into(),
        total_wall_ns: 250_000_000,
        request_count: 10,
        time: vec![TimeEntry { name: "work".into(), calls: 10, inclusive_ns: 245_000_000, exclusive_ns: 245_000_000, max_ns: 25_000_000 }],
        locks: vec![LockEntry { lock_name: "m".into(), acquires: 100, contended: 1, wait_ns: 5_000_000, hold_ns: 10_000_000, max_wait_ns: 1_000_000 }],
        ..Default::default()
    });
    let v_cpu = verify_change(&before_lock, &after_slow_cpu, CauseKind::LockContention);
    assert_eq!(v_cpu.verdict, "regressed", "12x CPU regression falsely marked improved: {:?}", v_cpu);

    let before_leak = profile_report(&ProfileTrace {
        workload: "bl".into(),
        source: "trace".into(),
        total_wall_ns: 50_000_000,
        request_count: 10,
        alloc: vec![AllocEntry { site: "s".into(), alloc_count: 100, bytes_allocated: 16_000_000, bytes_freed: 1_000_000, peak_live_bytes: 15_000_000 }],
        ..Default::default()
    });
    let after_churn = profile_report(&ProfileTrace {
        workload: "al".into(),
        source: "trace".into(),
        total_wall_ns: 50_000_000,
        request_count: 10,
        alloc: vec![AllocEntry { site: "s".into(), alloc_count: 100_000, bytes_allocated: 160_000_000, bytes_freed: 159_900_000, peak_live_bytes: 500_000 }],
        ..Default::default()
    });
    let v_churn = verify_change(&before_leak, &after_churn, CauseKind::RetentionLeak);
    assert_eq!(v_churn.verdict, "regressed", "1000x alloc churn regression falsely marked improved: {:?}", v_churn);
}
