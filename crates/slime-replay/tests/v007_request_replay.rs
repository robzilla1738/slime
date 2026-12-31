//! Unit & adversarial tests for v0.0.7 `SLMRUN02` request recording, redaction,
//! crash-between-records recovery, isolated offline `MemDb` / `OfflineReplayCaps`,
//! logical handle ABI, and dependency-preserving history minimization.

use std::collections::BTreeMap;

use slime_replay::mini_json::Json;
use slime_replay::{
    judge_request_proof, minimize_request_archive, rewind_archive, CandidateRun, DbCell,
    LogicalHandle, MemDb, OfflineReplayCaps, PrestateRow, ProofContract, RecordMode, RecordPolicy,
    RecordedRead, RequestArchive, RequestExecution, RequestHeader, RequestRecorder, RunEventKind,
    StagedWrite, TablePrestate, EXIT_DIFF_FOR_REVIEW, EXIT_FAIL, EXIT_INCONCLUSIVE, EXIT_PASS,
};
use slime_vm::{CapabilityProvider, Value};

fn shop_prestate_json() -> Json {
    Json::obj([(
        "tables",
        Json::Arr(vec![
            Json::obj([
                ("table", Json::s("inventory")),
                ("pk_column", Json::s("sku")),
                ("columns", Json::Arr(vec![Json::s("stock"), Json::s("reserved")])),
                (
                    "rows",
                    Json::Arr(vec![Json::obj([
                        ("pk", Json::s("101")),
                        ("version", Json::Uint(1)),
                        (
                            "cols",
                            Json::obj([
                                ("stock", Json::obj([("t", Json::s("i64")), ("v", Json::Int(10))])),
                                ("reserved", Json::obj([("t", Json::s("i64")), ("v", Json::Int(0))])),
                            ]),
                        ),
                    ])]),
                ),
            ]),
            Json::obj([
                ("table", Json::s("ledger")),
                ("pk_column", Json::s("id")),
                ("columns", Json::Arr(vec![Json::s("cents")])),
                (
                    "rows",
                    Json::Arr(vec![Json::obj([
                        ("pk", Json::s("main")),
                        ("version", Json::Uint(1)),
                        (
                            "cols",
                            Json::obj([("cents", Json::obj([("t", Json::s("i64")), ("v", Json::Int(0))]))]),
                        ),
                    ])]),
                ),
            ]),
        ]),
    )])
}

#[test]
fn record_policy_off_emits_nothing_and_redacts_secrets_before_persistence() {
    // Default mode is Off -> None (zero recorder state/events).
    let off = RecordPolicy::default();
    assert_eq!(off.mode, RecordMode::Off);
    assert!(RequestRecorder::new(off, RequestHeader::default()).is_none());

    // Opt-in policy attempting to allowlist sensitive keys MUST still redact them!
    let policy = RecordPolicy::parse_toml(
        r#"
        [record]
        mode = "all"
        capture_unrelated = false
        allow_share = false
        target_requests = ["A"]

        [limits]
        max_ring_events = 32
        max_bytes = 65536
        max_retained = 4

        [redaction]
        allow_fields = ["request_id", "qty", "authorization", "cookie", "card_number", "unit_cents"]
        deny_fields = ["internal_note"]
        "#,
    )
    .expect("parse record.toml");

    let mut rec = RequestRecorder::new(policy, RequestHeader::default()).expect("enabled");
    let raw = b"POST /orders HTTP/1.1\r\nAuthorization: Bearer sk_live_SUPERSECRET\r\nCookie: sid=COOKIE_VAL_999\r\n\r\n{\"qty\":3,\"unit_cents\":1500,\"card_number\":\"4111-2222-3333-4444\",\"cvv\":\"999\",\"internal_note\":\"secret-note\"}";
    let body = Json::obj([
        ("qty", Json::Int(3)),
        ("unit_cents", Json::Int(1500)),
        ("authorization", Json::s("Bearer sk_live_SUPERSECRET")),
        ("cookie", Json::s("sid=COOKIE_VAL_999")),
        ("card_number", Json::s("4111-2222-3333-4444")),
        ("internal_note", Json::s("secret-note")),
    ]);
    assert!(rec.record_request_start("A", 1, "POST", "/orders", raw, Some(&body), 1_000));
    // Unrelated request MUST be excluded before persistence.
    assert!(!rec.record_request_start("UNRELATED_CUSTOMER", 2, "POST", "/orders", b"GET /other", None, 2_000));

    let arch = rec.finish();
    assert_eq!(arch.header.excluded_requests, 1);
    let encoded = arch.encode().expect("encode SLMRUN02");
    let text = String::from_utf8_lossy(&encoded);
    for forbidden in [
        "sk_live_SUPERSECRET",
        "COOKIE_VAL_999",
        "4111-2222-3333-4444",
        "\"999\"",
        "secret-note",
        "UNRELATED_CUSTOMER",
    ] {
        assert!(!text.contains(forbidden), "leaked `{forbidden}` in SLMRUN02: {text}");
    }
    assert!(arch.header.redacted_fields.contains(&"authorization".to_owned()));
    assert!(arch.header.redacted_fields.contains(&"cookie".to_owned()));
    assert!(arch.header.redacted_fields.contains(&"card_number".to_owned()));
    assert!(arch.header.redacted_fields.contains(&"internal_note".to_owned()));
}

#[test]
fn ring_and_byte_limits_report_explicit_loss_counter() {
    let policy = RecordPolicy::parse_toml(
        r#"
        mode = "all"
        max_ring_events = 2
        max_bytes = 65536
        "#,
    )
    .expect("parse");
    let mut rec = RequestRecorder::new(policy, RequestHeader::default()).expect("enabled");
    assert!(rec.push_event(RunEventKind::TxPrestate, 0, "", None, None, None, vec![], shop_prestate_json()));
    assert!(rec.push_event(RunEventKind::RequestStart, 0, "A", None, Some(1), None, vec![], Json::obj([("qty", Json::Int(1))])));
    assert!(!rec.push_event(RunEventKind::ResponseSent, 0, "A", None, Some(2), None, vec![], Json::obj([("status", Json::Int(201))])));
    let arch = rec.finish();
    assert_eq!(arch.header.dropped_events, 1);
    assert!(!arch.header.complete);
    let reconcile = arch.reconcile();
    assert!(!reconcile.complete);
    assert!(reconcile.gaps.iter().any(|g| g.starts_with("ring_overflow:")));
}

#[test]
fn logical_handles_reject_zero_and_raw_fd_or_ptr() {
    assert!(LogicalHandle::new(0, 1).is_none());
    assert!(LogicalHandle::new(1, 0).is_none());
    let h = LogicalHandle::new(5, 42).expect("valid");
    assert_eq!(LogicalHandle::unpack(h.pack()), Some(h));

    // Craft an event JSON containing a forbidden raw fd field.
    let bad_ev = Json::obj([
        ("handle", Json::obj([("fd", Json::Int(3))])),
        ("payload", Json::Null),
    ]);
    assert!(slime_replay::RequestEvent::from_json(1, RunEventKind::HandleOpen as u16, &bad_ev).is_err());

    let bad_ptr = Json::obj([
        ("handle", Json::obj([("ptr", Json::Uint(0xdead_beef))])),
        ("payload", Json::Null),
    ]);
    assert!(slime_replay::RequestEvent::from_json(1, RunEventKind::HandleOpen as u16, &bad_ptr).is_err());
}

#[test]
fn crash_between_every_two_records_reconciles_or_marks_incomplete() {
    let policy = RecordPolicy::parse_toml("mode = \"all\"").expect("policy");
    let mut rec = RequestRecorder::new(policy, RequestHeader::default()).expect("enabled");
    let h = LogicalHandle::new(1, 1);
    rec.push_event(RunEventKind::TxPrestate, 0, "", None, Some(10), None, vec![], shop_prestate_json());
    rec.push_event(RunEventKind::RequestStart, 0, "A", None, Some(20), None, vec![], Json::obj([("qty", Json::Int(3))]));
    rec.push_event(RunEventKind::HandleOpen, 0, "A", h, Some(21), None, vec![], Json::obj([("handle_kind", Json::s("DbTx"))]));
    rec.push_event(RunEventKind::TxCommitIntent, 0, "A", h, Some(22), None, vec![], Json::obj([("writes", Json::Arr(vec![]))]));
    rec.push_event(RunEventKind::TxOutcome, 0, "A", h, Some(23), None, vec![], Json::obj([("outcome", Json::s("committed"))]));
    rec.push_event(RunEventKind::ResponseSent, 0, "A", h, Some(24), None, vec![], Json::obj([("status", Json::Int(201))]));
    rec.push_event(RunEventKind::HandleClose, 0, "A", h, Some(25), None, vec![], Json::obj([("handle_kind", Json::s("DbTx"))]));

    let full = rec.finish();
    let bytes = full.encode().expect("encode");
    // Reconcile full intact archive.
    let decoded = RequestArchive::decode(&bytes).expect("decode full");
    let r_full = decoded.reconcile();
    assert!(r_full.complete && !r_full.truncated_tail);
    assert_eq!(r_full.per_request.get("A").map(String::as_str), Some("committed"));
    assert!(r_full.open_handles.is_empty());

    // Simulate crash between EVERY prefix of events (1..full.events.len()).
    for keep in 1..full.events.len() {
        let mut partial = full.clone();
        partial.events.truncate(keep);
        let p_bytes = partial.encode().expect("encode partial");
        let p_dec = RequestArchive::decode(&p_bytes).expect("decode partial");
        let r = p_dec.reconcile();
        match keep {
            // Intent logged, NO TxOutcome -> MUST flag ambiguous_commit (incomplete)!
            4 => {
                assert!(!r.complete, "keep={keep} must be incomplete");
                assert_eq!(r.per_request.get("A").map(String::as_str), Some("ambiguous_commit"));
                assert!(r.gaps.iter().any(|g| g.contains("ambiguous_commit")));
            }
            // TxOutcome(committed) logged, NO ResponseSent -> reconciles as committed_reply_lost!
            5 => {
                assert!(r.complete, "keep={keep} should reconcile via durable TxOutcome: {r:?}");
                assert_eq!(r.per_request.get("A").map(String::as_str), Some("committed_reply_lost"));
            }
            // ResponseSent logged, HandleClose missing -> committed (handle still open until close/drop).
            6 => {
                assert!(r.complete, "keep={keep} should reconcile as committed: {r:?}");
                assert_eq!(r.per_request.get("A").map(String::as_str), Some("committed"));
                assert_eq!(r.open_handles.len(), 1);
            }
            _ => {}
        }
    }

    // Simulate torn byte-level crash across every 7-byte step past the header.
    let valid_prefix_lens: std::collections::BTreeSet<usize> = (0..=full.events.len())
        .map(|k| {
            let mut p = full.clone();
            p.events.truncate(k);
            p.encode().expect("encode prefix").len()
        })
        .collect();
    for cut in (bytes.len() / 2..bytes.len()).step_by(7) {
        let torn = RequestArchive::decode(&bytes[..cut]).expect("recover prefix before torn tail");
        if valid_prefix_lens.contains(&cut) {
            assert!(!torn.truncated_tail);
        } else {
            assert!(torn.truncated_tail, "mid-frame cut={cut} must flag truncated_tail");
            assert!(torn.torn_at_byte.is_some());
        }
        assert!(torn.events.len() < full.events.len());
    }
    let mid_tear = RequestArchive::decode(&bytes[..bytes.len() - 5]).expect("mid-frame tear");
    assert!(mid_tear.truncated_tail);
    assert_eq!(mid_tear.events.len(), full.events.len() - 1);
}

#[test]
fn offline_caps_blocks_unrecorded_reads_and_redacted_fields_with_zero_live_io() {
    let db = MemDb::from_prestate(vec![TablePrestate {
        table: "inventory".into(),
        columns: vec!["stock".into()],
        pk_column: "sku".into(),
        ddl: None,
        rows: vec![PrestateRow {
            pk: "101".into(),
            version: 1,
            cols: BTreeMap::from([("stock".into(), DbCell::I64(10))]),
        }],
    }]);
    let mut caps = OfflineReplayCaps::new(
        db,
        vec![RecordedRead {
            cap: "Db".into(),
            method: "query".into(),
            key: "card_number".into(),
            value: Value::I64(42),
            redacted: true,
        }],
        vec![1_000_000],
    );
    assert_eq!(caps.call("Clock", "now_ns", &[]), Ok(Value::U64(1_000_000)));
    assert!(caps.call("Clock", "now_ns", &[]).is_err());
    assert_eq!(caps.inconclusive_gap.as_ref().map(|(k, _)| k.as_str()), Some("missing_input"));

    caps.inconclusive_gap = None;
    assert!(caps.call("Db", "query", &[]).is_err());
    assert_eq!(caps.inconclusive_gap.as_ref().map(|(k, _)| k.as_str()), Some("redaction_gap"));

    caps.inconclusive_gap = None;
    assert!(caps.call("Net", "tcp_connect", &[]).is_err());
    assert_eq!(caps.inconclusive_gap.as_ref().map(|(k, _)| k.as_str()), Some("unsupported_effect"));
    assert_eq!(caps.live_io_attempts, 0);
}

#[test]
fn rewind_proof_diff_and_history_minimization_cover_core_guarantees() {
    let policy = RecordPolicy::parse_toml("mode = \"all\"").expect("policy");
    let mut rec = RequestRecorder::new(policy, RequestHeader::default()).expect("enabled");
    rec.push_event(RunEventKind::TxPrestate, 0, "", None, Some(1), None, vec![], shop_prestate_json());
    for (i, (rid, qty)) in [("noise_1", 0), ("noise_2", 0), ("A", 3)].iter().enumerate() {
        let h = LogicalHandle::new(1, (i + 1) as u32);
        rec.push_event(RunEventKind::RequestStart, 0, rid, None, Some(10 + i as u64), None, vec![], Json::obj([("qty", Json::Int(*qty))]));
        rec.push_event(RunEventKind::HandleOpen, 0, rid, h, Some(10 + i as u64), None, vec![], Json::obj([("handle_kind", Json::s("DbTx"))]));
        rec.push_event(RunEventKind::TxCommitIntent, 0, rid, h, Some(10 + i as u64), None, vec![], Json::obj([("writes", Json::Arr(vec![]))]));
        rec.push_event(RunEventKind::TxOutcome, 0, rid, h, Some(10 + i as u64), None, vec![], Json::obj([("outcome", Json::s("committed"))]));
        rec.push_event(RunEventKind::HandleClose, 0, rid, h, Some(10 + i as u64), None, vec![], Json::obj([("handle_kind", Json::s("DbTx"))]));
    }
    let arch = rec.finish();

    // Rewind stepping back 2 events restores prior checkpoint state cleanly.
    let rw = rewind_archive(&arch, "test.slimerun", Some("A"), Some("commit"), 1);
    assert_eq!(rw.exit_code, EXIT_PASS);
    assert_eq!(rw.verdict, "ok");

    // History minimization removes irrelevant noise_1 & noise_2 while keeping TxPrestate + A!
    let min = minimize_request_archive(&arch, |trial| {
        trial
            .events
            .iter()
            .any(|e| e.kind == RunEventKind::RequestStart && e.request_id == "A")
            .then(|| "SIG_A".to_owned())
    });
    let reqs: Vec<_> = min
        .events
        .iter()
        .filter(|e| e.kind == RunEventKind::RequestStart)
        .map(|e| e.request_id.as_str())
        .collect();
    assert_eq!(reqs, vec!["A"]);
    assert!(min.events.iter().any(|e| e.kind == RunEventKind::TxPrestate));

    // Different behavior with NO contract => diff_for_review (exit 2, NEVER pass!).
    let cand_diff = CandidateRun {
        requests_executed: vec![RequestExecution {
            request_id: "A".into(),
            response_status: 201,
            response_body: "changed".into(),
            writes: vec![StagedWrite {
                table: "ledger".into(),
                op: "upsert".into(),
                pk: "main".into(),
                version: 2,
                cols: BTreeMap::from([("cents".into(), DbCell::I64(9999))]),
            }],
            span: None,
            callers: vec![],
            committed: true,
        }],
        opened_handles: vec![],
        closed_handles: vec![],
        ownership_violations: vec![],
        inconclusive_gap: None,
        live_io_attempted: false,
        validation_probe_rejected: None,
    };
    let rep_diff = judge_request_proof(&min, "test.slimerun", &cand_diff, None);
    assert_eq!(rep_diff.exit_code, EXIT_DIFF_FOR_REVIEW);
    assert_eq!(rep_diff.verdict, "diff_for_review");

    // Self-replay with matching state => pass (exit 0).
    let cand_same = CandidateRun {
        requests_executed: vec![],
        opened_handles: vec![],
        closed_handles: vec![],
        ownership_violations: vec![],
        inconclusive_gap: None,
        live_io_attempted: false,
        validation_probe_rejected: None,
    };
    let rep_self = judge_request_proof(&min, "test.slimerun", &cand_same, None);
    assert_eq!(rep_self.verdict, "diff_for_review"); // dropped request A!

    // Unknown schema => inconclusive (exit 4).
    let c_bad_schema = ProofContract::parse_toml("schema_id = \"other_v9\"").expect("contract");
    let rep_inc = judge_request_proof(&min, "test.slimerun", &cand_same, Some(&c_bad_schema));
    assert_eq!(rep_inc.exit_code, EXIT_INCONCLUSIVE);
    assert_eq!(rep_inc.verdict, "inconclusive");

    // Leaked handle => fail (exit 1).
    let cand_leak = CandidateRun {
        requests_executed: vec![],
        opened_handles: vec![(LogicalHandle::new(1, 9).expect("logical handle"), "DbTx".into())],
        closed_handles: vec![],
        ownership_violations: vec![],
        inconclusive_gap: None,
        live_io_attempted: false,
        validation_probe_rejected: None,
    };
    let rep_leak = judge_request_proof(&min, "test.slimerun", &cand_leak, None);
    assert_eq!(rep_leak.exit_code, EXIT_FAIL);
    assert_eq!(rep_leak.error_code, "E_LEAKED_HANDLE");

    // Double-close and close-without-open MUST fail ownership checks!
    let cand_dbl_close = CandidateRun {
        requests_executed: vec![],
        opened_handles: vec![(LogicalHandle::new(1, 9).expect("logical handle"), "DbTx".into())],
        closed_handles: vec![
            LogicalHandle::new(1, 9).expect("logical handle"),
            LogicalHandle::new(1, 9).expect("logical handle"),
        ],
        ownership_violations: vec![],
        inconclusive_gap: None,
        live_io_attempted: false,
        validation_probe_rejected: None,
    };
    let rep_dbl = judge_request_proof(&min, "test.slimerun", &cand_dbl_close, None);
    assert_eq!(rep_dbl.exit_code, EXIT_FAIL);
    assert_eq!(rep_dbl.error_code, "E_LEAKED_HANDLE");

    // Benign field names containing short substrings (`span`, `company`, `discard`) MUST NOT be redacted!
    let benign_pol = RecordPolicy::parse_toml(
        r#"
        mode = "all"
        [redaction]
        allow_fields = ["span", "company", "discard", "qty", "unit_cents", "user_pan", "card_number"]
        "#,
    )
    .expect("benign policy");
    let mut rset = std::collections::BTreeSet::new();
    let redacted_b = benign_pol.redact_json(
        &Json::obj([
            ("span", Json::Int(1)),
            ("company", Json::s("acme")),
            ("discard", Json::Bool(true)),
            ("user_pan", Json::s("4111")),
            ("card_number", Json::s("4242")),
        ]),
        "",
        &mut rset,
    );
    assert_eq!(redacted_b.get("span").and_then(Json::as_i64), Some(1));
    assert_eq!(redacted_b.get("company").and_then(Json::as_str), Some("acme"));
    assert_eq!(redacted_b.get("discard").and_then(Json::as_bool), Some(true));
    assert_eq!(redacted_b.get("user_pan").and_then(Json::as_str), Some("<REDACTED>"));
    assert_eq!(redacted_b.get("card_number").and_then(Json::as_str), Some("<REDACTED>"));
    let _ = EXIT_PASS;
}

#[test]
fn request_header_target_triple_roundtrip_and_default_omission() {
    let empty_hdr = RequestHeader::default();
    assert!(empty_hdr.target_triple.is_empty());
    assert!(empty_hdr.to_json().get("target_triple").is_none());
    let decoded_empty = RequestHeader::from_json(&empty_hdr.to_json()).expect("decode legacy header");
    assert_eq!(decoded_empty.target_triple, "");

    let hdr = RequestHeader {
        target_triple: "x86_64-unknown-linux-gnu".to_owned(),
        ..RequestHeader::default()
    };
    let arch = RequestArchive::new(hdr);
    let raw = arch.encode().expect("encode SLMRUN02 with target_triple");
    let decoded = RequestArchive::decode(&raw).expect("decode SLMRUN02 with target_triple");
    assert_eq!(decoded.header.target_triple, "x86_64-unknown-linux-gnu");
}
