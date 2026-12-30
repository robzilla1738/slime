//! Independent blind adversarial tests for PR #164 (`native_lifecycle::check_atomicity`
//! pre-request `rid == "native"` startup transaction rules).

use std::collections::BTreeSet;

use slime_replay::mini_json::Json;
use slime_replay::native_lifecycle::{check_atomicity, inspect};
use slime_replay::{LogicalHandle, RequestArchive, RequestEvent, RequestHeader, RunEventKind};

fn ev(
    seq: u64,
    kind: RunEventKind,
    rid: &str,
    handle: Option<LogicalHandle>,
    payload: Json,
) -> RequestEvent {
    RequestEvent {
        seq,
        kind,
        task_id: 0,
        request_id: rid.to_owned(),
        handle,
        monotonic_ns: None,
        span: None,
        callers: Vec::new(),
        payload,
    }
}

fn tx_open(seq: u64, rid: &str, gen: u32, slot: u32) -> RequestEvent {
    ev(
        seq,
        RunEventKind::HandleOpen,
        rid,
        LogicalHandle::new(gen, slot),
        Json::obj([("handle_kind", Json::s("DbTx"))]),
    )
}

fn tx_close(seq: u64, rid: &str, gen: u32, slot: u32) -> RequestEvent {
    ev(
        seq,
        RunEventKind::HandleClose,
        rid,
        LogicalHandle::new(gen, slot),
        Json::obj([("handle_kind", Json::s("DbTx"))]),
    )
}

fn tx_intent(seq: u64, rid: &str, gen: u32, slot: u32) -> RequestEvent {
    ev(
        seq,
        RunEventKind::TxCommitIntent,
        rid,
        LogicalHandle::new(gen, slot),
        Json::Null,
    )
}

fn tx_outcome(seq: u64, rid: &str, gen: u32, slot: u32, outcome: &str) -> RequestEvent {
    ev(
        seq,
        RunEventKind::TxOutcome,
        rid,
        LogicalHandle::new(gen, slot),
        Json::obj([("outcome", Json::s(outcome))]),
    )
}

fn req_start(seq: u64, rid: &str, slot: u32) -> RequestEvent {
    ev(seq, RunEventKind::RequestStart, rid, LogicalHandle::new(1, slot), Json::Null)
}

fn resp_sent(seq: u64, rid: &str, slot: u32) -> RequestEvent {
    ev(seq, RunEventKind::ResponseSent, rid, LogicalHandle::new(1, slot), Json::Null)
}

fn arch(events: Vec<RequestEvent>) -> RequestArchive {
    let mut a = RequestArchive::new(RequestHeader::default());
    a.events = events;
    a
}

#[test]
fn adv_startup_tx_rejects_unclosed_at_request_start_and_eof() {
    let empty = BTreeSet::new();

    // Unclosed startup tx at RequestStart("A").
    assert!(check_atomicity(
        &arch(vec![tx_open(1, "native", 1, 1), req_start(2, "A", 2), resp_sent(3, "A", 2)]),
        &empty,
    )
    .is_err());

    // Unclosed startup tx at RequestStart("native") (must not bind into request named "native").
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            req_start(2, "native", 2),
            tx_intent(3, "native", 1, 1),
            tx_outcome(4, "native", 1, 1, "committed"),
            resp_sent(5, "native", 2),
        ]),
        &empty,
    )
    .is_err());

    // Startup tx with TxCommitIntent but no TxOutcome at RequestStart.
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "native", 1, 1),
            req_start(3, "A", 2),
            resp_sent(4, "A", 2),
        ]),
        &empty,
    )
    .is_err());

    // Unclosed startup tx at EOF (no requests).
    assert!(check_atomicity(&arch(vec![tx_open(1, "native", 1, 1)]), &empty).is_err());

    // Closed startup tx at EOF with zero HTTP requests.
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "native", 1, 1),
            tx_outcome(3, "native", 1, 1, "committed"),
        ]),
        &empty,
    )
    .is_err());

    // Startup tx closed, followed by open RequestStart that never sends ResponseSent.
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "native", 1, 1),
            tx_outcome(3, "native", 1, 1, "committed"),
            req_start(4, "A", 2),
        ]),
        &empty,
    )
    .is_err());
}

#[test]
fn adv_startup_tx_intent_outcome_and_handle_validation() {
    let empty = BTreeSet::new();

    // Missing TxCommitIntent before committed outcome.
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_outcome(2, "native", 1, 1, "committed"),
            req_start(3, "A", 2),
            resp_sent(4, "A", 2),
        ]),
        &empty,
    )
    .is_err());

    // Unknown outcome even with TxCommitIntent.
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "native", 1, 1),
            tx_outcome(3, "native", 1, 1, "uncertain"),
            req_start(4, "A", 2),
            resp_sent(5, "A", 2),
        ]),
        &empty,
    )
    .is_err());

    // Missing outcome field even with TxCommitIntent.
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "native", 1, 1),
            ev(3, RunEventKind::TxOutcome, "native", LogicalHandle::new(1, 1), Json::Null),
            req_start(4, "A", 2),
            resp_sent(5, "A", 2),
        ]),
        &empty,
    )
    .is_err());

    // Intent then rolled_back is valid; duplicate outcome after rollback fails.
    assert_eq!(
        check_atomicity(
            &arch(vec![
                tx_open(1, "native", 1, 1),
                tx_intent(2, "native", 1, 1),
                tx_outcome(3, "native", 1, 1, "rolled_back"),
                req_start(4, "A", 2),
                resp_sent(5, "A", 2),
            ]),
            &empty,
        )
        .expect("intent then rollback"),
        None
    );
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "native", 1, 1),
            tx_outcome(3, "native", 1, 1, "rolled_back"),
            tx_outcome(4, "native", 1, 1, "committed"),
            req_start(5, "A", 2),
            resp_sent(6, "A", 2),
        ]),
        &empty,
    )
    .is_err());

    // Missing handle on pre-request DbTx HandleOpen.
    assert!(check_atomicity(
        &arch(vec![
            ev(
                1,
                RunEventKind::HandleOpen,
                "native",
                None,
                Json::obj([("handle_kind", Json::s("DbTx"))]),
            ),
            req_start(2, "A", 2),
            resp_sent(3, "A", 2),
        ]),
        &empty,
    )
    .is_err());

    // TxOutcome without prior HandleOpen(DbTx) (only DbConn opened).
    assert!(check_atomicity(
        &arch(vec![
            ev(
                1,
                RunEventKind::HandleOpen,
                "native",
                LogicalHandle::new(1, 1),
                Json::obj([("handle_kind", Json::s("DbConn"))]),
            ),
            tx_intent(2, "native", 1, 1),
            tx_outcome(3, "native", 1, 1, "committed"),
            req_start(4, "A", 2),
            resp_sent(5, "A", 2),
        ]),
        &empty,
    )
    .is_err());

    // Truncated archive or RecordGap with valid startup tx must fail.
    let mut trunc = arch(vec![
        tx_open(1, "native", 1, 1),
        tx_intent(2, "native", 1, 1),
        tx_outcome(3, "native", 1, 1, "committed"),
        req_start(4, "A", 2),
        resp_sent(5, "A", 2),
    ]);
    trunc.truncated_tail = true;
    assert!(check_atomicity(&trunc, &empty).is_err());

    let mut gapped = arch(vec![
        tx_open(1, "native", 1, 1),
        tx_intent(2, "native", 1, 1),
        tx_outcome(3, "native", 1, 1, "committed"),
        ev(
            4,
            RunEventKind::RecordGap,
            "native",
            None,
            Json::obj([("gap_kind", Json::s("dropped"))]),
        ),
        req_start(5, "A", 2),
        resp_sent(6, "A", 2),
    ]);
    assert!(check_atomicity(&gapped, &empty).is_err());
    gapped.events.remove(3);
    assert!(check_atomicity(&gapped, &empty).is_err(), "seq gap 3->5 must fail");
}

#[test]
fn adv_startup_tx_rejects_gen_reuse_and_rid_spoofing() {
    let empty = BTreeSet::new();
    let changed_a = BTreeSet::from(["A".to_owned()]);

    // Gen rollback startup(gen=5,slot=1) -> request(gen=2,slot=1).
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 5, 1),
            tx_intent(2, "native", 5, 1),
            tx_outcome(3, "native", 5, 1, "committed"),
            req_start(4, "A", 2),
            tx_open(5, "A", 2, 1),
            tx_intent(6, "A", 2, 1),
            tx_outcome(7, "A", 2, 1, "committed"),
            resp_sent(8, "A", 2),
        ]),
        &changed_a,
    )
    .is_err());

    // Equal gen startup(gen=1,slot=1) -> startup(gen=1,slot=1).
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_outcome(2, "native", 1, 1, "rolled_back"),
            tx_open(3, "native", 1, 1),
            tx_intent(4, "native", 1, 1),
            tx_outcome(5, "native", 1, 1, "committed"),
            req_start(6, "A", 2),
            resp_sent(7, "A", 2),
        ]),
        &empty,
    )
    .is_err());

    // Gen rollback startup(5) -> startup(2) -> startup(3).
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 5, 1),
            tx_outcome(2, "native", 5, 1, "rolled_back"),
            tx_open(3, "native", 2, 1),
            tx_outcome(4, "native", 2, 1, "rolled_back"),
            req_start(5, "A", 2),
            resp_sent(6, "A", 2),
        ]),
        &empty,
    )
    .is_err());

    // Non-native rid pre-request (HandleOpen, cross-rid intent, cross-rid outcome).
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "A", 1, 1),
            tx_intent(2, "A", 1, 1),
            tx_outcome(3, "A", 1, 1, "committed"),
            req_start(4, "A", 2),
            resp_sent(5, "A", 2),
        ]),
        &empty,
    )
    .is_err());
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "A", 1, 1),
            tx_outcome(3, "native", 1, 1, "committed"),
            req_start(4, "A", 2),
            resp_sent(5, "A", 2),
        ]),
        &empty,
    )
    .is_err());
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "native", 1, 1),
            tx_outcome(3, "A", 1, 1, "committed"),
            req_start(4, "A", 2),
            resp_sent(5, "A", 2),
        ]),
        &empty,
    )
    .is_err());

    // ResponseSent("native") before any RequestStart.
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "native", 1, 1),
            tx_outcome(3, "native", 1, 1, "committed"),
            resp_sent(4, "native", 2),
        ]),
        &empty,
    )
    .is_err());

    // rid=="native" between two HTTP requests.
    assert!(check_atomicity(
        &arch(vec![
            req_start(1, "A", 2),
            resp_sent(2, "A", 2),
            tx_open(3, "native", 1, 1),
            tx_intent(4, "native", 1, 1),
            tx_outcome(5, "native", 1, 1, "committed"),
            req_start(6, "B", 3),
            resp_sent(7, "B", 3),
        ]),
        &empty,
    )
    .is_err());

    // rid=="native" after RequestStart("native") + ResponseSent("native").
    assert!(check_atomicity(
        &arch(vec![
            req_start(1, "native", 2),
            resp_sent(2, "native", 2),
            tx_open(3, "native", 1, 1),
            tx_intent(4, "native", 1, 1),
            tx_outcome(5, "native", 1, 1, "committed"),
        ]),
        &empty,
    )
    .is_err());
}

#[test]
fn adv_startup_tx_never_pollutes_http_committed_set() {
    let changed_native = BTreeSet::from(["native".to_owned()]);

    // Startup "native" committed, HTTP request "native" did NOT commit, yet changed contains "native".
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "native", 1, 1),
            tx_outcome(3, "native", 1, 1, "committed"),
            req_start(4, "native", 2),
            resp_sent(5, "native", 2),
        ]),
        &changed_native,
    )
    .is_err());

    // Startup "native" committed, HTTP request "A" did NOT commit, changed contains "native".
    assert!(check_atomicity(
        &arch(vec![
            tx_open(1, "native", 1, 1),
            tx_intent(2, "native", 1, 1),
            tx_outcome(3, "native", 1, 1, "committed"),
            req_start(4, "A", 2),
            resp_sent(5, "A", 2),
        ]),
        &changed_native,
    )
    .is_err());

    // Startup "native" committed, HTTP request "native" commits TWICE -> split commit detected!
    assert_eq!(
        check_atomicity(
            &arch(vec![
                tx_open(1, "native", 1, 1),
                tx_intent(2, "native", 1, 1),
                tx_outcome(3, "native", 1, 1, "committed"),
                req_start(4, "native", 2),
                tx_open(5, "native", 2, 1),
                tx_intent(6, "native", 2, 1),
                tx_outcome(7, "native", 2, 1, "committed"),
                tx_open(8, "native", 3, 1),
                tx_intent(9, "native", 3, 1),
                tx_outcome(10, "native", 3, 1, "committed"),
                resp_sent(11, "native", 2),
            ]),
            &changed_native,
        )
        .expect("split commit result"),
        Some("native".to_owned())
    );
}

#[test]
fn adv_startup_tx_nested_and_inspect_probe() {
    // Nested/overlapping startup native txs: document exact behavior of check_atomicity.
    let nested_same_slot = arch(vec![
        tx_open(1, "native", 1, 1),
        tx_open(2, "native", 2, 1),
        tx_intent(3, "native", 2, 1),
        tx_outcome(4, "native", 2, 1, "committed"),
        tx_intent(5, "native", 1, 1),
        tx_outcome(6, "native", 1, 1, "committed"),
        req_start(7, "A", 2),
        resp_sent(8, "A", 2),
    ]);
    let nested_res = check_atomicity(&nested_same_slot, &BTreeSet::new());
    eprintln!("PROBE nested_same_slot_startup_tx={nested_res:?}");

    let nested_diff_slot = arch(vec![
        tx_open(1, "native", 1, 1),
        tx_open(2, "native", 1, 2),
        tx_intent(3, "native", 1, 2),
        tx_outcome(4, "native", 1, 2, "committed"),
        tx_intent(5, "native", 1, 1),
        tx_outcome(6, "native", 1, 1, "committed"),
        req_start(7, "A", 3),
        resp_sent(8, "A", 3),
    ]);
    let nested_diff_res = check_atomicity(&nested_diff_slot, &BTreeSet::new());
    eprintln!("PROBE nested_diff_slot_startup_tx={nested_diff_res:?}");

    // inspect() still requires balanced HandleClose(DbTx) for startup txs.
    let life_ok = inspect(
        &arch(vec![
            ev(1, RunEventKind::HandleOpen, "native", LogicalHandle::new(1, 1), Json::obj([("handle_kind", Json::s("DbConn"))])),
            tx_open(2, "native", 1, 2),
            tx_close(3, "native", 1, 2),
            ev(4, RunEventKind::HandleOpen, "A", LogicalHandle::new(1, 3), Json::obj([("handle_kind", Json::s("NetConn"))])),
            req_start(5, "A", 3),
            resp_sent(6, "A", 3),
            ev(7, RunEventKind::HandleClose, "A", LogicalHandle::new(1, 3), Json::obj([("handle_kind", Json::s("NetConn"))])),
            ev(8, RunEventKind::HandleClose, "native", LogicalHandle::new(1, 1), Json::obj([("handle_kind", Json::s("DbConn"))])),
        ]),
        &["A"],
    )
    .expect("inspect ok");
    assert!(life_ok.valid());

    let life_leak = inspect(
        &arch(vec![
            ev(1, RunEventKind::HandleOpen, "native", LogicalHandle::new(1, 1), Json::obj([("handle_kind", Json::s("DbConn"))])),
            tx_open(2, "native", 1, 2),
            ev(3, RunEventKind::HandleOpen, "A", LogicalHandle::new(1, 3), Json::obj([("handle_kind", Json::s("NetConn"))])),
            req_start(4, "A", 3),
            resp_sent(5, "A", 3),
            ev(6, RunEventKind::HandleClose, "A", LogicalHandle::new(1, 3), Json::obj([("handle_kind", Json::s("NetConn"))])),
            ev(7, RunEventKind::HandleClose, "native", LogicalHandle::new(1, 1), Json::obj([("handle_kind", Json::s("DbConn"))])),
        ]),
        &["A"],
    )
    .expect("inspect leak");
    assert!(!life_leak.valid());
    assert!(life_leak.leaked.iter().any(|s| s.contains("DbTx 1:2")));
}
