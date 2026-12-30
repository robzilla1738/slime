//! Proof-first baseline for T02 ("Keep recording fast and complete").
//!
//! Controls pass on base `2b17d2c2`; every `bug_*` test reproduces a real
//! recording completeness, collection-time redaction, or policy-validation defect.

use slime_replay::mini_json::Json;
use slime_replay::policy::{RecordMode, RecordPolicy, REDACTED_MARKER};
use slime_replay::request_run::{RequestHeader, RequestRecorder};
use slime_replay::slimerun::RunEventKind;
use std::collections::BTreeSet;

fn all_policy(max_ring_events: usize, max_bytes: usize) -> RecordPolicy {
    RecordPolicy::parse_toml(&format!(
        r#"
        [record]
        mode = "all"
        capture_unrelated = true
        [limits]
        max_ring_events = {max_ring_events}
        max_bytes = {max_bytes}
        "#
    ))
    .expect("parse policy")
}

#[test]
fn control_default_off_redacts_headers_and_reconciles_complete() {
    let off = RecordPolicy::default();
    assert_eq!(off.mode, RecordMode::Off);
    assert!(RequestRecorder::new(off, RequestHeader::default()).is_none());

    let policy = all_policy(16, 65536);
    let mut rec = RequestRecorder::new(policy, RequestHeader::default()).expect("enabled");
    let raw = b"POST /orders HTTP/1.1\r\nAuthorization: Bearer sk_live_HDRSECRET\r\nCookie: sid=COOKIE_ABC\r\n\r\n{\"sku\":101,\"card_number\":\"4111-2222-3333-4444\",\"cvv\":\"999\"}";
    assert!(rec.record_request_start("req1", 1, "POST", "/orders", raw, None, 100));
    let arch = rec.finish();
    let wire = arch.encode().expect("encode");
    let text = String::from_utf8_lossy(&wire);
    assert!(!text.contains("sk_live_HDRSECRET"));
    assert!(!text.contains("COOKIE_ABC"));
    assert!(!text.contains("4111-2222-3333-4444"));
    assert!(arch.reconcile().gaps.is_empty());
}

#[test]
fn control_benign_substrings_not_false_positive_redacted() {
    let policy = all_policy(16, 65536);
    let mut redacted = BTreeSet::new();
    let input = Json::obj([
        ("discard", Json::s("keep_discard")),
        ("wildcard", Json::s("keep_wildcard")),
        ("authority", Json::s("keep_authority")),
        ("author", Json::s("keep_author")),
        ("tokenizer", Json::s("keep_tokenizer")),
        ("passport", Json::s("keep_passport")),
        ("cardinal", Json::s("keep_cardinal")),
    ]);
    let out = policy.redact_json_denylist_only(&input, "", &mut redacted);
    for (k, expected) in [
        ("discard", "keep_discard"),
        ("wildcard", "keep_wildcard"),
        ("authority", "keep_authority"),
        ("author", "keep_author"),
        ("tokenizer", "keep_tokenizer"),
        ("passport", "keep_passport"),
        ("cardinal", "keep_cardinal"),
    ] {
        assert_eq!(out.get(k).and_then(Json::as_str), Some(expected), "false positive on {k}");
    }
    assert!(redacted.is_empty(), "unexpected redactions: {redacted:?}");
}

#[test]
fn bug_sanitize_request_bytes_redacts_query_string_secrets() {
    let policy = all_policy(16, 65536);
    let mut redacted = BTreeSet::new();
    let raw = b"POST /orders?sku=101&token=QUERY_TOK_777&api_key=QUERY_KEY_888&pass=QUERY_PW_999 HTTP/1.1\r\nHost: local\r\n\r\n{}";
    let clean = String::from_utf8(policy.sanitize_request_bytes(raw, &mut redacted)).expect("utf8");
    assert!(!clean.contains("QUERY_TOK_777"), "leaked token in query: {clean}");
    assert!(!clean.contains("QUERY_KEY_888"), "leaked api_key in query: {clean}");
    assert!(clean.contains("sku=101"), "benign query param dropped: {clean}");
    assert!(clean.contains(REDACTED_MARKER), "expected redaction marker: {clean}");
    assert!(redacted.contains("token") && redacted.contains("api_key"), "redacted set={redacted:?}");
}

#[test]
fn bug_sanitize_request_bytes_redacts_form_urlencoded_secrets() {
    let policy = all_policy(16, 65536);
    let mut redacted = BTreeSet::new();
    let raw = b"POST /pay HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\n\r\nsku=101&api_key=FORM_KEY_123&card_number=4111-2222-3333-4444&cvv=999";
    let clean = String::from_utf8(policy.sanitize_request_bytes(raw, &mut redacted)).expect("utf8");
    assert!(!clean.contains("FORM_KEY_123"), "leaked form api_key: {clean}");
    assert!(!clean.contains("4111-2222-3333-4444"), "leaked form card_number: {clean}");
    assert!(!clean.contains("cvv=999"), "leaked form cvv: {clean}");
    assert!(clean.contains("sku=101"), "benign form field dropped: {clean}");
}

#[test]
fn bug_redact_json_catches_compound_camelcase_secrets() {
    let policy = all_policy(16, 65536);
    let mut redacted = BTreeSet::new();
    let input = Json::obj([
        ("userPassword", Json::s("pw_secret_1")),
        ("authToken", Json::s("tok_secret_2")),
        ("privateKey", Json::s("pk_secret_3")),
        ("clientSecret", Json::s("cs_secret_4")),
        ("sku", Json::s("101")),
    ]);
    let out = policy.redact_json_denylist_only(&input, "", &mut redacted);
    for k in ["userPassword", "authToken", "privateKey", "clientSecret"] {
        assert_eq!(out.get(k).and_then(Json::as_str), Some(REDACTED_MARKER), "missed camelCase secret `{k}`");
    }
    assert_eq!(out.get("sku").and_then(Json::as_str), Some("101"));
}

#[test]
fn bug_parse_toml_rejects_duplicate_keys() {
    let dup = "mode = \"all\"\nmode = \"off\"\n";
    assert!(
        RecordPolicy::parse_toml(dup).is_err(),
        "duplicate `mode` key must be rejected instead of silently overwriting"
    );
}

#[test]
fn bug_request_recorder_ring_overflow_accounts_bytes_and_reason() {
    // 1) push_event ring_overflow must account dropped_bytes too.
    let mut rec = RequestRecorder::new(all_policy(1, 65536), RequestHeader::default()).expect("rec");
    assert!(rec.push_event(RunEventKind::CapCall, 0, "r1", None, Some(1), None, vec![], Json::obj([("x", Json::Int(1))])));
    assert!(!rec.push_event(RunEventKind::CapCall, 0, "r2", None, Some(2), None, vec![], Json::obj([("x", Json::Int(2))])));
    let arch = rec.finish();
    assert!(!arch.header.complete);
    assert_eq!(arch.header.incomplete_reason.as_deref(), Some("ring_overflow"));
    assert_eq!(arch.header.dropped_events, 1);
    assert!(arch.header.dropped_bytes > 22, "expected dropped_bytes > 22, got {}", arch.header.dropped_bytes);

    // 2) record_request_start hitting max_ring_events must report ring_overflow, not byte_limit.
    let mut rec2 = RequestRecorder::new(all_policy(1, 65536), RequestHeader::default()).expect("rec2");
    let raw = b"POST /orders HTTP/1.1\r\nHost: local\r\n\r\n{}";
    assert!(rec2.record_request_start("r1", 1, "POST", "/orders", raw, None, 10));
    assert!(!rec2.record_request_start("r2", 2, "POST", "/orders", raw, None, 20));
    let arch2 = rec2.finish();
    assert_eq!(
        arch2.header.incomplete_reason.as_deref(),
        Some("ring_overflow"),
        "expected ring_overflow on max_ring_events saturation, got {:?}",
        arch2.header.incomplete_reason
    );
}

#[test]
fn bug_record_request_start_redacts_query_string_in_path() {
    let mut rec = RequestRecorder::new(all_policy(16, 65536), RequestHeader::default()).expect("rec");
    let raw = b"GET /orders?sku=101&token=PATH_TOK_999 HTTP/1.1\r\nHost: local\r\n\r\n";
    assert!(rec.record_request_start("r1", 1, "GET", "/orders?sku=101&token=PATH_TOK_999", raw, None, 10));
    let arch = rec.finish();
    let path = arch.events[0].payload.get("path").and_then(Json::as_str).unwrap_or("");
    assert!(!path.contains("PATH_TOK_999"), "leaked token in RequestStart.path: {path}");
    assert!(path.contains("sku=101"), "benign query param dropped: {path}");
}
