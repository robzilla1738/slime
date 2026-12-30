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

#[test]
fn typed_reduction_keeps_read_only_selectors_and_transitive_evidence() -> Result<(), String> {
    use slime_replay::{
        mini_json::Json, preserve_contract_causal_requests, LogicalHandle, RequestArchive,
        RequestEvent, RequestHeader, RunEventKind,
    };
    use RunEventKind::{HandleOpen, RecordGap, RequestStart, ResponseSent, TxCommitIntent};
    let mut contract = ProofContract::parse_toml(
        r#"
[contract]
contract_version = 2
schema_id = "native_http_sql_v1"
require_all_requests = false
[response_status]
status = 409
[response_body]
body = "ok"
[after_i64]
"state.entries.1.count" = 3
[retry_of]
retry = "prior"
[identity_field]
retry = "key"
"#,
    )?;
    let mut archive = RequestArchive::new(RequestHeader::default());
    let mut add = |id: &str, kind, slot, body: &str| {
        archive.events.push(RequestEvent {
            seq: archive.events.len() as u64 + 1,
            request_id: id.into(),
            kind,
            task_id: 0,
            handle: LogicalHandle::new(1, slot),
            monotonic_ns: None,
            span: None,
            callers: vec![],
            payload: Json::obj([("body", Json::s(body))]),
        });
    };
    add("native", HandleOpen, 99, "");
    for (id, slot, key) in [
        ("noise", 1, 23),
        ("connection", 2, 42),
        ("sibling", 2, 7),
        ("status", 3, 99),
        ("body", 4, 98),
        ("state", 5, 97),
        ("writer", 6, 30),
        ("prior", 7, 7),
        ("retry", 8, 7),
    ] {
        add(id, RequestStart, slot, &format!(r#"{{"key":{key}}}"#));
        if id == "writer" {
            add(id, TxCommitIntent, slot, "");
        }
        add(id, ResponseSent, slot, "ok");
    }
    let reduced = preserve_contract_causal_requests(&archive, &contract);
    let ids = reduced
        .events
        .iter()
        .filter(|e| e.kind == RequestStart)
        .map(|e| e.request_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        [
            "connection",
            "sibling",
            "status",
            "body",
            "state",
            "writer",
            "prior",
            "retry"
        ]
    );
    assert_eq!(reduced.events[0].request_id, "native");
    assert_eq!(
        RequestArchive::decode(&reduced.encode()?)?.events,
        reduced.events
    );
    contract.require_all_requests = true;
    assert_eq!(
        preserve_contract_causal_requests(&archive, &contract).events,
        archive.events
    );
    contract.require_all_requests = false;
    archive.events[0].kind = RecordGap;
    assert_eq!(
        preserve_contract_causal_requests(&archive, &contract).events,
        archive.events
    );
    Ok(())
}

#[test]
fn contracts_keep_literal_hashes_and_reject_ambiguous_values() -> Result<(), String> {
    let text = NATIVE.replace(r#"B = "conflict""#, r##"B = "conflict #7" # explanation"##);
    let parsed = ProofContract::parse_toml(&text)?;
    assert_eq!(parsed.response_body["B"], "conflict #7");
    for bad in [
        "require_handle_cleanup = 0",
        "require_handle_cleanup = \"false\"",
        "require_handle_cleanup = False",
        "require_handle_cleanup = false\nrequire_handle_cleanup = true",
        "required_fields = [\"x\", \"x\"]",
        "required_fields = [\"x\" \"y\"]",
        "required_fields = [\"x\",,\"y\"]",
        "expected_response_contains = [\"\"]",
        "expected_response_contains = [\"ok\", \"ok\"]",
    ] {
        assert!(
            ProofContract::parse_toml(&NATIVE.replace("require_handle_cleanup = false", bad))
                .is_err(),
            "accepted {bad}"
        );
    }
    for invalid in ["\"B = 409", "B\" = 409", "\"\"B\"\" = 409"] {
        assert!(ProofContract::parse_toml(&NATIVE.replace("B = 409", invalid)).is_err());
    }
    Ok(())
}

#[test]
fn archive_flags_and_object_keys_fail_closed() {
    use slime_replay::{
        mini_json::{parse, Json},
        RequestHeader,
    };
    let mut raw = RequestHeader::default().to_json();
    assert!(RequestHeader::from_json(&raw).is_ok());
    if let Json::Obj(map) = &mut raw {
        map.insert("complete".into(), Json::s("true"));
    }
    assert!(RequestHeader::from_json(&raw).is_err());
    if let Json::Obj(map) = &mut raw {
        map.remove("complete");
    }
    assert!(RequestHeader::from_json(&raw).is_err());
    assert!(parse(r#"{"complete": false, "complete": true}"#).is_err());
    assert!(parse(r#"{"id": 1, "id": 2}"#).is_err());
}

#[test]
fn invariant_zero_needs_observable_integer_inputs() {
    use slime_replay::request_proof::{check_invariant_with_code, MemDb};
    use slime_replay::request_run::{DbCell, PrestateRow, TablePrestate};
    let ledger = |column: &str, values: Vec<DbCell>| {
        MemDb::from_prestate(vec![TablePrestate {
            table: "ledger".into(),
            columns: vec![column.into()],
            pk_column: "id".into(),
            ddl: None,
            rows: values
                .into_iter()
                .enumerate()
                .map(|(idx, value)| PrestateRow {
                    pk: idx.to_string(),
                    version: 1,
                    cols: std::collections::BTreeMap::from([(column.into(), value)]),
                })
                .collect(),
        }])
    };
    let missing = "E_INCONCLUSIVE_MISSING_INPUT";
    let code = |inv: &str, db: &MemDb| check_invariant_with_code(inv, db).map(|(code, _)| code);
    let empty = ledger("cents", vec![]);
    assert_eq!(code("ledger == 0", &empty), None);
    assert_eq!(code("receipt_count == debit_count", &empty), Some(missing));
    assert_eq!(code("sum_debits == ledger_cents", &empty), Some(missing));
    assert_eq!(code("debit_count == 0", &empty), Some(missing));
    assert_eq!(
        code("ledger == 0", &ledger("total", vec![DbCell::I64(18)])),
        Some(missing)
    );
    assert_eq!(
        code("ledger == 0", &ledger("cents", vec![DbCell::I64(18)])),
        Some("E_DURABLE_MISMATCH")
    );
    for cells in [
        vec![DbCell::I64(0), DbCell::Null],
        vec![DbCell::Text("0".into())],
        vec![DbCell::I64(i64::MAX), DbCell::I64(1)],
    ] {
        assert_eq!(code("ledger == 0", &ledger("cents", cells)), Some(missing));
    }
}

#[test]
fn optional_gets_require_an_explicit_successful_route_and_complete_socket() -> Result<(), String> {
    use slime_replay::{
        mini_json::Json, preserve_contract_causal_requests, LogicalHandle, RequestArchive,
        RequestEvent, RequestHeader, RunEventKind,
    };
    use RunEventKind::{HandleClose, HandleOpen, RequestStart, ResponseSent, TxCommitIntent};
    let policy = format!("{NATIVE}\n[optional_get_status]\n\"/ready\" = 200\n");
    assert!(ProofContract::parse_toml(&policy).is_err());
    let policy = policy.replace("[contract]", "[contract]\nrequire_all_requests = false");
    for invalid in ["404", "199", "300"] {
        assert!(ProofContract::parse_toml(&policy.replace("200", invalid)).is_err());
    }
    let contract = ProofContract::parse_toml(&policy)?;
    assert_eq!(
        contract.optional_get_status("GET", "/ready", ""),
        Some(&200)
    );
    assert_eq!(contract.optional_get_status("GET", "/ready?", ""), None);
    assert_eq!(contract.optional_get_status("GET", "/ready", "{}"), None);
    assert_eq!(contract.optional_get_status("POST", "/ready", ""), None);

    let mut archive = RequestArchive::new(RequestHeader::default());
    for (slot, id) in [
        (1, "noise"),
        (2, "A"),
        (3, "writer"),
        (4, "abnormal"),
        (5, "shared"),
    ] {
        let mut push = |kind, payload| {
            archive.events.push(RequestEvent {
                seq: archive.events.len() as u64 + 1,
                request_id: if kind == HandleOpen { "" } else { id }.into(),
                kind,
                task_id: 0,
                handle: LogicalHandle::new(1, slot),
                monotonic_ns: None,
                span: None,
                callers: vec![],
                payload,
            });
        };
        let net = Json::obj([("handle_kind", Json::s("NetConn"))]);
        push(HandleOpen, net.clone());
        push(
            RequestStart,
            Json::obj([
                ("method", Json::s("GET")),
                ("path", Json::s("/ready")),
                ("body", Json::s("")),
            ]),
        );
        if id == "writer" {
            push(TxCommitIntent, Json::Null);
        }
        push(
            ResponseSent,
            Json::obj([
                ("body", Json::s("ok")),
                (
                    "status",
                    Json::Int(if id == "abnormal" { 503 } else { 200 }),
                ),
            ]),
        );
        push(HandleClose, net);
    }
    let mut shared = archive.events.last().ok_or("missing handle close")?.clone();
    shared.request_id = "separate".into();
    shared.seq += 1;
    archive.events.push(shared);
    let reduced = preserve_contract_causal_requests(&archive, &contract);
    assert_eq!(reduced.events, archive.events[4..]);
    archive.events[3].handle = None;
    assert_eq!(
        preserve_contract_causal_requests(&archive, &contract).events,
        archive.events
    );

    // Distinct handle families (e.g. DbStmt) may reuse the same (gen, slot) as a
    // later optional GET NetConn. Reduction must drop only the 4 NetConn events
    // while keeping the DbStmt events and still refusing ambiguous/orphan CapCalls.
    let db_stmt = Json::obj([("handle_kind", Json::s("DbStmt"))]);
    let net_conn = Json::obj([("handle_kind", Json::s("NetConn"))]);
    let db_conn = Json::obj([("handle_kind", Json::s("DbConn"))]);
    let db_call = Json::obj([
        ("stmt", Json::Int(4294967298)),
        ("tx", Json::Int(0)),
        ("db_err", Json::Int(0)),
    ]);
    let make_ev = |seq, req: &str, kind, slot, payload| RequestEvent {
        seq,
        request_id: req.into(),
        kind,
        task_id: 0,
        handle: LogicalHandle::new(1, slot),
        monotonic_ns: None,
        span: None,
        callers: vec![],
        payload,
    };
    let mut mixed = RequestArchive {
        header: RequestHeader::default(),
        events: vec![
            make_ev(1, "native", HandleOpen, 2, db_stmt.clone()),
            make_ev(2, "native", RunEventKind::CapCall, 2, db_call.clone()),
            make_ev(3, "native", HandleClose, 2, db_stmt.clone()),
            make_ev(4, "", HandleOpen, 2, net_conn.clone()),
            make_ev(
                5,
                "ready",
                RequestStart,
                2,
                Json::obj([
                    ("method", Json::s("GET")),
                    ("path", Json::s("/ready")),
                    ("body", Json::s("")),
                ]),
            ),
            make_ev(
                6,
                "ready",
                ResponseSent,
                2,
                Json::obj([("body", Json::s("{}")), ("status", Json::Int(200))]),
            ),
            make_ev(7, "ready", HandleClose, 2, net_conn.clone()),
        ],
        truncated_tail: false,
        torn_at_byte: None,
    };
    let reduced_mixed = preserve_contract_causal_requests(&mixed, &contract);
    assert_eq!(reduced_mixed.events, mixed.events[..3]);

    // An orphan unattributed CapCall sharing (1, 2) blocks pruning even while DbConn is open.
    let mut with_open_db = mixed.clone();
    with_open_db
        .events
        .insert(0, make_ev(0, "native", HandleOpen, 2, db_conn.clone()));
    with_open_db
        .events
        .push(make_ev(8, "native", RunEventKind::CapCall, 2, Json::Null));
    with_open_db
        .events
        .push(make_ev(9, "native", HandleClose, 2, db_conn.clone()));
    assert_eq!(
        preserve_contract_causal_requests(&with_open_db, &contract).events,
        with_open_db.events
    );

    // Mismatched HandleClose(DbConn) must not drop an open DbStmt lifetime.
    let mismatched_close = RequestArchive {
        header: RequestHeader::default(),
        events: vec![
            make_ev(1, "native", HandleOpen, 2, db_stmt.clone()),
            make_ev(2, "native", HandleClose, 2, db_conn),
            make_ev(3, "native", RunEventKind::CapCall, 2, db_call),
            make_ev(4, "native", HandleClose, 2, db_stmt),
            mixed.events[3].clone(),
            mixed.events[4].clone(),
            mixed.events[5].clone(),
            mixed.events[6].clone(),
        ],
        truncated_tail: false,
        torn_at_byte: None,
    };
    assert_eq!(
        preserve_contract_causal_requests(&mismatched_close, &contract).events,
        mismatched_close.events[..4]
    );

    // An orphan unattributed CapCall sharing (1, 2) outside DbStmt blocks pruning.
    mixed.events.push(make_ev(8, "native", RunEventKind::CapCall, 2, Json::Null));
    assert_eq!(
        preserve_contract_causal_requests(&mixed, &contract).events,
        mixed.events
    );
    Ok(())
}

#[test]
fn overlapping_native_transactions_have_no_invented_owner() {
    use slime_replay::{
        mini_json::Json, RequestArchive, RequestEvent, RequestHeader, RunEventKind,
    };
    use RunEventKind::{RequestStart, ResponseSent, TxOutcome};
    let mut archive = RequestArchive::new(RequestHeader {
        schema_id: "native_http_sql_v1".into(),
        ..Default::default()
    });
    let event = |seq, kind, id: &str| RequestEvent {
        seq,
        kind,
        task_id: 0,
        request_id: id.into(),
        handle: None,
        monotonic_ns: None,
        span: None,
        callers: vec![],
        payload: Json::obj([("outcome", Json::s("committed"))]),
    };
    archive.events = vec![
        event(1, RequestStart, "A"),
        event(2, RequestStart, "B"),
        event(3, ResponseSent, "B"),
        event(4, TxOutcome, "B"),
        event(5, ResponseSent, "A"),
        event(6, RequestStart, "C"),
        event(7, TxOutcome, "C"),
        event(8, ResponseSent, "C"),
    ];
    for marked in [false, true] {
        if marked {
            let tx = &mut archive.events[3];
            tx.request_id.clear();
            tx.payload = Json::obj([
                ("outcome", Json::s("committed")),
                ("request_scope", Json::s("overlap")),
            ]);
        }
        let report = archive.reconcile();
        assert!(!report.complete);
        assert_eq!(report.gaps, ["missing_input:transaction_ownership"]);
        for id in ["A", "B"] {
            assert_eq!(report.per_request[id], "unknown_transaction_owner");
        }
        assert_eq!(report.per_request["C"], "committed");
    }
}
