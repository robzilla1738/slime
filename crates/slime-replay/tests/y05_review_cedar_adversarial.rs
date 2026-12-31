//! Blind adversarial review tests for Y05 native header telemetry extraction.

use std::collections::BTreeMap;

use slime_replay::mini_json::Json;
use slime_replay::observability::{derive_telemetry, ObservabilityConfig, SpanStatus};
use slime_replay::policy::REDACTED_MARKER;
use slime_replay::request_run::{RequestArchive, RequestEvent, RequestHeader};
use slime_replay::slimerun::RunEventKind;

fn make_event(
    seq: u64,
    kind: RunEventKind,
    request_id: &str,
    monotonic_ns: u64,
    payload: Json,
) -> RequestEvent {
    RequestEvent {
        seq,
        kind,
        task_id: 1,
        request_id: request_id.to_owned(),
        handle: None,
        monotonic_ns: Some(monotonic_ns),
        span: None,
        callers: Vec::new(),
        payload,
    }
}

fn headers_payload(entries: &[(&str, &str)]) -> Json {
    let mut hdrs = BTreeMap::new();
    for (k, v) in entries {
        hdrs.insert((*k).to_owned(), Json::s(*v));
    }
    Json::obj([("headers", Json::Obj(hdrs))])
}

fn default_cfg() -> ObservabilityConfig {
    ObservabilityConfig {
        service_name: "relay-adversarial".to_owned(),
        service_version: "0.1.0".to_owned(),
        environment: "test".to_owned(),
        slow_request_ms: 100.0,
        redact_sensitive: true,
        max_tenant_cardinality: 64,
        recording_path: Some("capture.slimerun".to_owned()),
    }
}

#[test]
fn y05_blind_case_insensitive_headers_and_secret_redaction() {
    let secret_bearer = "TOP-SECRET-BEARER-TOKEN-888421";
    let secret_cookie = "sid=SECRET-COOKIE-VALUE-999731";
    let secret_api_key = "sk-live-SECRET-API-KEY-777519";

    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events.push(make_event(
        1,
        RunEventKind::RequestStart,
        "req-mixed-1",
        1_000_000,
        headers_payload(&[
            (
                "TraceParent",
                "  00-4BF92F3577B34DA6A3CE929D0E0E4736-00F067AA0BA902B7-01  ",
            ),
            ("X-Tenant-Id", "  acme-prod  "),
            ("Authorization", &format!("Bearer {secret_bearer}")),
            ("Cookie", secret_cookie),
            ("X-Api-Key", secret_api_key),
        ]),
    ));
    archive.events.push(make_event(
        2,
        RunEventKind::ResponseSent,
        "req-mixed-1",
        3_000_000,
        Json::obj([("status", Json::Uint(200))]),
    ));
    archive.events.push(make_event(
        3,
        RunEventKind::RequestStart,
        "req-upper-2",
        4_000_000,
        headers_payload(&[
            (
                "TRACEPARENT",
                "00-abcdef0123456789abcdef0123456789-0123456789abcdef-01",
            ),
            ("x-tenant-id", "beta-eu"),
        ]),
    ));

    let tel = derive_telemetry(&archive, &default_cfg());
    assert!(tel.archive_complete);

    let root1 = tel
        .spans
        .iter()
        .find(|s| s.name == "request req-mixed-1")
        .expect("missing root span for req-mixed-1");
    assert_eq!(root1.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(root1.parent_span_id, "00f067aa0ba902b7");
    assert_eq!(root1.tenant_id.as_deref(), Some("acme-prod"));

    let root2 = tel
        .spans
        .iter()
        .find(|s| s.name == "request req-upper-2")
        .expect("missing root span for req-upper-2");
    assert_eq!(root2.trace_id, "abcdef0123456789abcdef0123456789");
    assert_eq!(root2.parent_span_id, "0123456789abcdef");
    assert_eq!(root2.tenant_id.as_deref(), Some("beta-eu"));

    assert_eq!(tel.metrics.per_tenant_requests.get("acme-prod"), Some(&1));
    assert_eq!(tel.metrics.per_tenant_requests.get("beta-eu"), Some(&1));

    let surfaces = [
        ("otlp", tel.to_otlp_json()),
        ("chrome", tel.to_chrome_trace_json()),
        ("logs", tel.to_structured_logs_jsonl()),
        ("prom", tel.to_openmetrics()),
    ];
    for (name, body) in surfaces {
        for secret in [secret_bearer, secret_cookie, secret_api_key] {
            assert!(
                !body.contains(secret),
                "secret leaked on {name} export surface"
            );
        }
    }
    assert!(
        tel.redacted_keys
            .iter()
            .any(|k| k.to_ascii_lowercase().contains("authorization")),
        "expected authorization key in redacted_keys, got {:?}",
        tel.redacted_keys
    );
    assert!(
        tel.redacted_keys
            .iter()
            .any(|k| k.to_ascii_lowercase().contains("cookie")),
        "expected cookie key in redacted_keys, got {:?}",
        tel.redacted_keys
    );
    assert!(
        tel.redacted_keys
            .iter()
            .any(|k| k.to_ascii_lowercase().contains("api-key")
                || k.to_ascii_lowercase().contains("api_key")),
        "expected api-key in redacted_keys, got {:?}",
        tel.redacted_keys
    );
}

#[test]
fn y05_blind_malformed_traceparent_headers_rejected() {
    let cases = [
        (
            "wrong_version",
            "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "4bf92f3577b34da6a3ce929d0e0e4736",
        ),
        (
            "too_short",
            "00-4bf92f3577b34da6a3ce929d0e0e473-00f067aa0ba902b7-01",
            "4bf92f3577b34da6a3ce929d0e0e473",
        ),
        (
            "too_long",
            "00-4bf92f3577b34da6a3ce929d0e0e47360-00f067aa0ba902b7-01",
            "4bf92f3577b34da6a3ce929d0e0e4736",
        ),
        (
            "all_zero_trace",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00000000000000000000000000000000",
        ),
        (
            "all_zero_span",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
            "4bf92f3577b34da6a3ce929d0e0e4736",
        ),
        (
            "non_hex",
            "00-4bf92f3577b34da6a3ce929d0e0e47zz-00f067aa0ba902b7-01",
            "4bf92f3577b34da6a3ce929d0e0e47",
        ),
        (
            "bad_delim",
            "00_4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "4bf92f3577b34da6a3ce929d0e0e4736",
        ),
        ("redacted", REDACTED_MARKER, REDACTED_MARKER),
        (
            "garbage_with_32_hex",
            "not-w3c-4bf92f3577b34da6a3ce929d0e0e4736-junk",
            "4bf92f3577b34da6a3ce929d0e0e4736",
        ),
    ];

    for (idx, (label, bad_val, forbidden_fragment)) in cases.iter().enumerate() {
        let mut archive = RequestArchive::new(RequestHeader::default());
        archive.events.push(make_event(
            1,
            RunEventKind::RequestStart,
            label,
            (idx as u64 + 1) * 1_000,
            headers_payload(&[("traceparent", bad_val)]),
        ));
        let tel = derive_telemetry(&archive, &default_cfg());
        let root = tel
            .spans
            .iter()
            .find(|s| s.name == format!("request {label}"))
            .expect("missing root span");
        assert!(
            root.parent_span_id.is_empty(),
            "case {label}: malformed traceparent produced parent_span_id={}",
            root.parent_span_id
        );
        assert_eq!(root.trace_id.len(), 32, "case {label}: invalid trace_id len");
        assert!(
            !root.trace_id.contains(forbidden_fragment),
            "case {label}: malformed traceparent leaked into trace_id={}",
            root.trace_id
        );
    }
}

#[test]
fn y05_blind_redacted_blank_and_conflicting_tenants() {
    let mut archive = RequestArchive::new(RequestHeader::default());
    // 1. Redacted x-tenant-id header must be skipped.
    archive.events.push(make_event(
        1,
        RunEventKind::RequestStart,
        "req-redacted-hdr",
        1_000,
        headers_payload(&[("x-tenant-id", REDACTED_MARKER)]),
    ));
    // 2. Whitespace-only x-tenant-id header must be skipped.
    archive.events.push(make_event(
        2,
        RunEventKind::RequestStart,
        "req-blank-hdr",
        2_000,
        headers_payload(&[("x-tenant-id", "   \t ")]),
    ));
    // 3. Mixed-case duplicate header where one is <REDACTED> and one is real.
    archive.events.push(make_event(
        3,
        RunEventKind::RequestStart,
        "req-dup-hdr",
        3_000,
        headers_payload(&[
            ("X-Tenant-Id", REDACTED_MARKER),
            ("x-tenant-id", "gamma-us"),
        ]),
    ));
    // 4. Conflicting tenants across events inside one request.
    archive.events.push(make_event(
        4,
        RunEventKind::RequestStart,
        "req-conflict",
        4_000,
        headers_payload(&[("x-tenant-id", "alpha")]),
    ));
    archive.events.push(make_event(
        5,
        RunEventKind::ResponseSent,
        "req-conflict",
        5_000,
        headers_payload(&[("X-Tenant-Id", "bravo")]),
    ));
    // 5. Failed request with header-only tenant and traceparent.
    archive.events.push(make_event(
        6,
        RunEventKind::RequestStart,
        "req-err",
        6_000,
        headers_payload(&[
            (
                "traceparent",
                "00-22223333444455556666777788889999-aaaabbbbccccdddd-01",
            ),
            ("X-Tenant-Id", "delta-jp"),
        ]),
    ));
    archive.events.push(make_event(
        7,
        RunEventKind::ClientDisconnect,
        "req-err",
        7_000,
        Json::obj([("reason", Json::s("reset"))]),
    ));
    // 6. Top-level redacted tenant_id alongside real x-tenant-id header.
    archive.events.push(make_event(
        8,
        RunEventKind::RequestStart,
        "req-top-redacted",
        8_000,
        Json::obj([
            ("tenant_id", Json::s(REDACTED_MARKER)),
            ("headers", Json::obj([("x-tenant-id", Json::s("epsilon-uk"))])),
        ]),
    ));

    let tel = derive_telemetry(&archive, &default_cfg());

    let root = |id: &str| {
        tel.spans
            .iter()
            .find(|s| s.name == format!("request {id}"))
            .expect("missing root span")
    };

    assert_eq!(root("req-redacted-hdr").tenant_id, None);
    assert_eq!(root("req-blank-hdr").tenant_id, None);
    assert_eq!(root("req-dup-hdr").tenant_id.as_deref(), Some("gamma-us"));
    assert_eq!(root("req-conflict").tenant_id, None);
    assert_eq!(
        root("req-conflict")
            .attributes
            .get("slime.tenant_conflict")
            .map(String::as_str),
        Some("true")
    );

    let err_root = root("req-err");
    assert_eq!(err_root.status, SpanStatus::Error);
    assert_eq!(err_root.trace_id, "22223333444455556666777788889999");
    assert_eq!(err_root.tenant_id.as_deref(), Some("delta-jp"));
    assert_eq!(tel.metrics.per_tenant_requests.get("delta-jp"), Some(&1));
    assert_eq!(tel.metrics.per_tenant_errors.get("delta-jp"), Some(&1));
    assert!(
        tel.failed_or_slow_refs
            .iter()
            .any(|r| r.request_id == "req-err" && r.trace_id == "22223333444455556666777788889999"),
        "expected recording_ref for failed req-err"
    );

    assert!(
        !tel.metrics.per_tenant_requests.contains_key(REDACTED_MARKER),
        "REDACTED_MARKER must never be counted as a tenant label: {:?}",
        tel.metrics.per_tenant_requests
    );
    assert_ne!(
        root("req-top-redacted").tenant_id.as_deref(),
        Some(REDACTED_MARKER),
        "top-level REDACTED_MARKER must not be treated as a tenant id"
    );
}
