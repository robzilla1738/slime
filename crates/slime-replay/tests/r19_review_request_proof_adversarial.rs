//! Independent adversarial review tests for `reduce_optional_gets` handle-family scoping.
use slime_replay::mini_json::Json;
use slime_replay::request_proof::ProofContract;
use slime_replay::{
    preserve_contract_causal_requests, LogicalHandle, RequestArchive, RequestEvent, RequestHeader,
    RunEventKind,
};
use RunEventKind::{
    CapCall, ClientDisconnect, HandleClose, HandleOpen, RecordGap, RequestStart, ResponseSent,
    TxCommitIntent,
};

fn contract() -> ProofContract {
    let toml = r#"
[contract]
contract_version = 2
schema_id = "native_http_sql_v1"
require_all_requests = false
require_handle_cleanup = false

[response_status]
A = 201

[optional_get_status]
"/ready" = 200
"#;
    ProofContract::parse_toml(toml).expect("valid contract")
}

fn ev(seq: u64, req: &str, kind: RunEventKind, slot: u32, payload: Json) -> RequestEvent {
    RequestEvent {
        seq,
        request_id: req.into(),
        kind,
        task_id: 0,
        handle: LogicalHandle::new(1, slot),
        monotonic_ns: None,
        span: None,
        callers: vec![],
        payload,
    }
}

fn get_window(start_seq: u64, req: &str, slot: u32) -> Vec<RequestEvent> {
    let net = Json::obj([("handle_kind", Json::s("NetConn"))]);
    vec![
        ev(start_seq, "", HandleOpen, slot, net.clone()),
        ev(
            start_seq + 1,
            req,
            RequestStart,
            slot,
            Json::obj([
                ("method", Json::s("GET")),
                ("path", Json::s("/ready")),
                ("body", Json::s("")),
            ]),
        ),
        ev(
            start_seq + 2,
            req,
            ResponseSent,
            slot,
            Json::obj([("body", Json::s("{}")), ("status", Json::Int(200))]),
        ),
        ev(start_seq + 3, req, HandleClose, slot, net),
    ]
}

fn archive(events: Vec<RequestEvent>) -> RequestArchive {
    RequestArchive {
        header: RequestHeader::default(),
        events,
        truncated_tail: false,
        torn_at_byte: None,
    }
}

#[test]
fn interleaved_db_stmt_and_net_conn_keeps_all_db_events_and_exact_window() {
    let db = Json::obj([("handle_kind", Json::s("DbStmt"))]);
    let db_call = Json::obj([
        ("stmt", Json::Int(1)),
        ("tx", Json::Int(0)),
        ("db_err", Json::Int(0)),
    ]);
    let mut events = vec![
        ev(1, "native", HandleOpen, 2, db.clone()),
        ev(2, "native", CapCall, 2, db_call.clone()),
        ev(3, "native", HandleClose, 2, db.clone()),
    ];
    events.extend(get_window(4, "ready", 2));
    // Reopening DbStmt on the same (1, 2) after NetConn closes must also stay untouched.
    events.push(ev(8, "A", HandleOpen, 2, db.clone()));
    events.push(ev(9, "A", CapCall, 2, db_call));
    events.push(ev(10, "A", HandleClose, 2, db));
    let src = archive(events);
    let reduced = preserve_contract_causal_requests(&src, &contract());
    let mut expected = src.events[..3].to_vec();
    expected.extend_from_slice(&src.events[7..]);
    assert_eq!(reduced.events, expected);
}

#[test]
fn unattributed_orphan_cap_call_while_db_conn_is_open_must_block_pruning() {
    // In real services, DbConn stays open for the entire process lifetime.
    // A stray unattributed CapCall (no handle_kind, no DB payload fields) on
    // the reused (1, 2) handle after NetConn closes is NOT provably scoped to
    // DbConn and must block pruning of the optional GET.
    let db_conn = Json::obj([("handle_kind", Json::s("DbConn"))]);
    let mut events = vec![ev(1, "native", HandleOpen, 2, db_conn.clone())];
    events.extend(get_window(2, "ready", 2));
    events.push(ev(6, "native", CapCall, 2, Json::Null));
    events.push(ev(7, "native", HandleClose, 2, db_conn));
    let src = archive(events);
    let reduced = preserve_contract_causal_requests(&src, &contract());
    assert_eq!(
        reduced.events, src.events,
        "unattributed CapCall sharing (1, 2) was masked by an open DbConn"
    );
}

#[test]
fn mismatched_other_family_close_does_not_mask_or_corrupt_lifetime_tracking() {
    let db_stmt = Json::obj([("handle_kind", Json::s("DbStmt"))]);
    let db_conn = Json::obj([("handle_kind", Json::s("DbConn"))]);
    let mut events = vec![
        ev(1, "native", HandleOpen, 2, db_stmt.clone()),
        // Closing DbConn when only DbStmt is open must not close DbStmt.
        ev(2, "native", HandleClose, 2, db_conn),
        ev(
            3,
            "native",
            CapCall,
            2,
            Json::obj([
                ("stmt", Json::Int(1)),
                ("tx", Json::Int(0)),
                ("db_err", Json::Int(0)),
            ]),
        ),
        ev(4, "native", HandleClose, 2, db_stmt),
    ];
    events.extend(get_window(5, "ready", 2));
    let src = archive(events);
    let reduced = preserve_contract_causal_requests(&src, &contract());
    assert_eq!(reduced.events, src.events[..4]);
}

#[test]
fn two_optional_gets_reusing_same_net_conn_handle_are_both_retained() {
    let mut events = get_window(1, "ready1", 2);
    events.extend(get_window(5, "ready2", 2));
    let src = archive(events);
    assert_eq!(preserve_contract_causal_requests(&src, &contract()).events, src.events);
}

#[test]
fn client_disconnect_and_record_gap_and_tx_inside_window_block_pruning() {
    let db_conn = Json::obj([("handle_kind", Json::s("DbConn"))]);
    let mut with_disc = vec![ev(1, "native", HandleOpen, 2, db_conn.clone())];
    with_disc.extend(get_window(2, "ready", 2));
    with_disc.push(ev(6, "other", ClientDisconnect, 2, Json::Null));
    with_disc.push(ev(7, "native", HandleClose, 2, db_conn));
    let src = archive(with_disc);
    assert_eq!(preserve_contract_causal_requests(&src, &contract()).events, src.events);

    let mut with_gap = get_window(1, "ready", 2);
    with_gap.push(ev(5, "", RecordGap, 9, Json::Null));
    let src = archive(with_gap);
    assert_eq!(preserve_contract_causal_requests(&src, &contract()).events, src.events);

    let mut with_tx = get_window(1, "ready", 2);
    with_tx.insert(2, ev(99, "ready", TxCommitIntent, 2, Json::Null));
    let src = archive(with_tx);
    assert_eq!(preserve_contract_causal_requests(&src, &contract()).events, src.events);
}

#[test]
fn missing_handle_kind_on_open_or_close_blocks_pruning() {
    let mut bad_open = get_window(1, "ready", 2);
    bad_open[0].payload = Json::obj([]);
    let src = archive(bad_open);
    assert_eq!(preserve_contract_causal_requests(&src, &contract()).events, src.events);

    let mut bad_close = get_window(1, "ready", 2);
    bad_close[3].payload = Json::obj([]);
    let src = archive(bad_close);
    assert_eq!(preserve_contract_causal_requests(&src, &contract()).events, src.events);
}
