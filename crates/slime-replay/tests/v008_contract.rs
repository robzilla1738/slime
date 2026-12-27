//! Native contract syntax, selector and observed handle lifecycle checks.
use slime_replay::request_proof::ProofContract;

const NATIVE: &str = r#"
[contract]
contract_version = 2
schema_id = "native_http_sql_v1"
require_handle_cleanup = false

[response_status]
A = 201
B = 409
A_retry = 201
overloaded = 429

[retry_of]
A_retry = "A"

[identity_field]
A_retry = "id"

[response_body]
B = "conflict"

[validation_probe]
method = "POST"
path = "/slots"
body = "{\"qty\":0}"
status = 422
"#;

#[test]
fn request_selectors_are_typed_and_unambiguous() -> Result<(), String> {
    let c = ProofContract::parse_toml(NATIVE)?;
    assert_eq!(c.response_status["B"], 409);
    assert_eq!(c.response_status["overloaded"], 429);
    assert_eq!(c.retry_of["A_retry"], "A");
    assert_eq!(c.identity_field["A_retry"], "id");
    assert_eq!(c.response_body["B"], "conflict");
    let probe = c.validation_probe.ok_or("missing probe")?;
    assert_eq!(probe.body, r#"{"qty":0}"#);
    assert_eq!(probe.status, Some(422));
    assert_eq!(probe.path, "/slots");
    Ok(())
}

#[test]
fn unsupported_or_ambiguous_assertions_cannot_silently_pass() {
    for (orig, replacement) in [
        ("version = 2", "version = 1"),
        ("version = 2", "version = 3"),
        ("version = 2", "version = 4294967298"),
        ("B = 409", "B = 409\n\"B\" = 201"),
        ("B = 409", "B = 600"),
        ("A_retry = \"id\"", "B = \"id\""),
        ("B = \"conflict\"", "B = 409"),
        ("B = 409", "B = \"409\""),
        ("status = 422", "status = 503"),
        ("status = 422", "status = 422\nunknown = 1"),
        ("status = 422", ""),
        ("status = 422", "status = 422\n[unknown]"),
        (
            "status = 422",
            "status = 422\n[expected_i64]\nmalformed = 123",
        ),
        (
            "status = 422",
            "status = 422\n[expected_row_counts]\nt = 1\nt = 2",
        ),
        ("version = 2", "version = 2\nexpected_response_status = 200"),
        (
            "version = 2",
            "version = 2\ninvariants = [\"stock >= 0\", \"stock>=0\"]",
        ),
        ("/slots", "/slots\\r\\nfoo"),
    ] {
        assert!(
            ProofContract::parse_toml(&NATIVE.replace(orig, replacement)).is_err(),
            "accepted {replacement}"
        );
    }
}

#[test]
fn actual_generations_define_ownership_and_missing_data_never_passes() -> Result<(), String> {
    use slime_replay::{
        mini_json::Json, native_lifecycle::inspect, LogicalHandle, RequestArchive, RequestEvent,
        RequestHeader, RunEventKind,
    };
    use RunEventKind::{HandleClose, HandleOpen, RequestStart};
    let event = |seq, kind, family, generation| RequestEvent {
        seq,
        kind,
        task_id: 0,
        request_id: "A".into(),
        handle: LogicalHandle::new(generation, 1),
        monotonic_ns: None,
        span: None,
        callers: vec![],
        payload: Json::obj([("handle_kind", Json::s(family))]),
    };
    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![
        event(1, HandleOpen, "DbConn", 1),
        event(2, HandleOpen, "NetConn", 1),
        event(3, RequestStart, "NetConn", 1),
        event(4, HandleClose, "NetConn", 1),
        event(5, HandleClose, "DbConn", 1),
    ];
    let measured = inspect(&archive, &["A"])?;
    assert!(measured.valid());
    assert_eq!((measured.opened, measured.closed), (2, 2));
    assert!(inspect(&archive, &["B"]).is_err());
    archive.events.pop();
    let leak = inspect(&archive, &["A"])?;
    assert!(!leak.valid());
    assert_eq!(leak.leaked, ["DbConn 1:1"]);
    archive.events.push(event(5, HandleClose, "DbConn", 2));
    assert!(!inspect(&archive, &["A"])?.violations.is_empty());
    archive.truncated_tail = true;
    assert!(inspect(&archive, &["A"]).is_err());
    Ok(())
}

#[test]
fn boundary_expectations_belong_to_distinct_requests() -> Result<(), String> {
    let src = include_str!("../../../bench/v008/cases/shop.contract");
    let c = ProofContract::parse_toml(src)?;
    assert_eq!(c.after_i64["A"]["balance.1.stock"], 7);
    assert_eq!(c.after_i64["B"]["balance.1.stock"], 5);
    assert!(ProofContract::parse_toml(&src.replace("A.balance", "B.balance")).is_err());
    Ok(())
}

#[test]
fn one_commit_per_change_requires_intent_and_outcome() -> Result<(), String> {
    use slime_replay::{
        mini_json::Json, native_lifecycle::check_atomicity, LogicalHandle, RequestArchive,
        RequestEvent, RequestHeader, RunEventKind,
    };
    use RunEventKind::{HandleOpen, RequestStart, ResponseSent, TxCommitIntent, TxOutcome};
    let event = |seq, kind, generation| RequestEvent {
        seq,
        kind,
        task_id: 0,
        request_id: "A".into(),
        handle: LogicalHandle::new(generation, 1),
        monotonic_ns: None,
        span: None,
        callers: vec![],
        payload: Json::obj([
            ("handle_kind", Json::s("DbTx")),
            ("outcome", Json::s("committed")),
        ]),
    };
    let changed = std::collections::BTreeSet::from(["A".to_string()]);
    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![
        event(1, RequestStart, 1),
        event(2, HandleOpen, 1),
        event(3, TxCommitIntent, 1),
        event(4, TxOutcome, 1),
        event(5, ResponseSent, 1),
    ];
    assert_eq!(check_atomicity(&archive, &changed)?, None);
    archive.events.pop();
    archive.events.extend([
        event(5, HandleOpen, 2),
        event(6, TxCommitIntent, 2),
        event(7, TxOutcome, 2),
        event(8, ResponseSent, 1),
    ]);
    assert_eq!(check_atomicity(&archive, &changed)?.as_deref(), Some("A"));
    archive.events.remove(2);
    assert!(check_atomicity(&archive, &changed).is_err());
    archive.events = vec![event(1, RequestStart, 1), event(2, ResponseSent, 1)];
    assert!(check_atomicity(&archive, &changed).is_err());
    Ok(())
}
