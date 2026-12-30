//! Comprehensive T02 verification: tiers, retention policy, backpressure,
//! uncovered head/tail reporting, sensitive-data bounding, omitted-input
//! disclosure, compact IDs, delta timestamps, content dedup, SLMCMP01
//! compression, and 60-order loss test under multi-threaded contention.

use slime_replay::mini_json::Json;
use slime_replay::policy::{
    BackpressurePolicy, CaptureTier, RecordPolicy, REDACTED_MARKER, TRUNCATED_SUFFIX,
};
use slime_replay::request_proof::{
    judge_request_proof, CandidateRun, ProofContract, EXIT_INCONCLUSIVE,
};
use slime_replay::request_run::{
    compress_bytes, decompress_bytes, handoff_workers_ordered, RequestArchive, RequestHeader,
    RequestRecorder, SpanRef, WorkerEventBuffer, SLMCMP01_MAGIC,
};
use slime_replay::slimerun::{LogicalHandle, RunEventKind};
use std::collections::BTreeSet;
use std::thread;

fn parse(toml: &str) -> RecordPolicy {
    RecordPolicy::parse_toml(toml).expect("parse policy")
}

#[test]
fn separate_tiers_counters_flight_history_and_complete() {
    // 1. Counters tier retains zero events, marks incomplete (`counters_only`), tracks exact counts.
    let p_cnt = parse(
        r#"
        [record]
        mode = "all"
        tier = "counters"
        capture_unrelated = true
        [limits]
        max_ring_events = 100
        max_bytes = 65536
        "#,
    );
    assert_eq!(p_cnt.retention().tier, CaptureTier::Counters);
    let mut rec = RequestRecorder::new(p_cnt, RequestHeader::default()).expect("enabled");
    for i in 0..10u64 {
        assert!(!rec.push_event(
            RunEventKind::CapCall,
            0,
            &format!("ord_{i}"),
            None,
            Some(i + 1),
            None,
            vec![],
            Json::obj([("i", Json::Uint(i))]),
        ));
    }
    let c = rec.counters().clone();
    assert_eq!(c.events_seen, 10);
    assert_eq!(c.events_kept, 0);
    assert_eq!(c.events_dropped, 10);
    assert_eq!(c.bytes_seen, c.bytes_kept + c.bytes_dropped);
    let arch = rec.finish();
    assert!(arch.events.is_empty());
    assert!(!arch.header.complete);
    assert_eq!(arch.header.capture_tier, "counters");
    assert!(arch.reconcile().gaps.iter().any(|g| g == "counters_only"));

    // 2. FlightHistory tier wraps via DropOldest, reporting exact uncovered_head.
    let p_fh = parse(
        r#"
        [record]
        mode = "all"
        tier = "flight_history"
        capture_unrelated = true
        [retention]
        max_ring_events = 4
        max_bytes = 65536
        "#,
    );
    assert_eq!(p_fh.retention().backpressure, BackpressurePolicy::DropOldest);
    let mut rec = RequestRecorder::new(p_fh, RequestHeader::default()).expect("enabled");
    for i in 1..=10u64 {
        assert!(rec.push_event(
            RunEventKind::CapCall,
            0,
            &format!("ord_{i}"),
            None,
            Some(i * 10),
            None,
            vec![],
            Json::obj([("i", Json::Uint(i))]),
        ));
    }
    let c = rec.counters().clone();
    assert_eq!(c.events_seen, 10);
    assert_eq!(c.events_kept, 4);
    assert_eq!(c.events_dropped, 6);
    assert_eq!(c.bytes_seen, c.bytes_kept + c.bytes_dropped);
    let arch = rec.finish();
    let seqs: Vec<u64> = arch.events.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![7, 8, 9, 10]);
    let rep = arch.reconcile();
    assert!(!rep.complete);
    let head = rep.uncovered_head.expect("uncovered_head");
    assert_eq!((head.first_seq, head.last_seq, head.dropped_events), (1, 6, 6));
    assert!(rep.gaps.iter().any(|g| g.starts_with("uncovered_head:1..=6:")));
    assert!(
        !rep.gaps.iter().any(|g| g.starts_with("missing_observation:seq_gap")),
        "expected ring wrap not to masquerade as silent seq gap: {:?}",
        rep.gaps
    );
    let wire = arch.encode().expect("encode");
    let decoded = RequestArchive::decode(&wire).expect("decode");
    assert_eq!(decoded.header.uncovered_head, arch.header.uncovered_head);
    assert_eq!(decoded.header.capture_tier, "flight_history");

    // 3. Complete tier uses StopKeepPrefix, keeping contiguous prefix and reporting uncovered_tail.
    let p_cmp = parse(
        r#"
        [record]
        mode = "all"
        tier = "complete"
        capture_unrelated = true
        [limits]
        max_ring_events = 3
        max_bytes = 65536
        "#,
    );
    let mut rec = RequestRecorder::new(p_cmp, RequestHeader::default()).expect("enabled");
    for i in 1..=7u64 {
        let ok = rec.push_event(
            RunEventKind::CapCall,
            0,
            &format!("ord_{i}"),
            None,
            Some(i),
            None,
            vec![],
            Json::obj([("i", Json::Uint(i))]),
        );
        assert_eq!(ok, i <= 3);
    }
    let arch = rec.finish();
    let rep = arch.reconcile();
    assert!(!rep.complete);
    let tail = rep.uncovered_tail.expect("uncovered_tail");
    assert_eq!((tail.first_seq, tail.last_seq, tail.dropped_events), (4, 7, 4));
    assert!(tail.dropped_bytes > 22 * 4);
    assert_eq!(arch.events.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2, 3]);
}

#[test]
fn flight_history_max_age_and_sampling_backpressure_are_explicit() {
    let p_age = parse(
        r#"
        mode = "all"
        tier = "flight_history"
        capture_unrelated = true
        max_ring_events = 100
        max_bytes = 65536
        max_age_ms = 50
        "#,
    );
    let mut rec = RequestRecorder::new(p_age, RequestHeader::default()).expect("enabled");
    for t_ms in [0u64, 20, 40, 80, 100] {
        assert!(rec.push_event(
            RunEventKind::CapCall,
            0,
            "r",
            None,
            Some(t_ms * 1_000_000),
            None,
            vec![],
            Json::obj([("t", Json::Uint(t_ms))]),
        ));
    }
    let arch = rec.finish();
    // Cutoff at 100ms is 50ms -> events at 0, 20, 40 ms evicted.
    assert_eq!(arch.events.len(), 2);
    assert_eq!(arch.header.uncovered_head.as_ref().map(|h| h.reason.as_str()), Some("max_age"));

    let p_samp = parse(
        r#"
        mode = "all"
        capture_unrelated = true
        backpressure = "sample"
        sample_every = 3
        max_ring_events = 100
        max_bytes = 65536
        "#,
    );
    let mut rec = RequestRecorder::new(p_samp, RequestHeader::default()).expect("enabled");
    for i in 1..=9u64 {
        let _ = rec.push_event(
            RunEventKind::CapCall,
            0,
            "r",
            None,
            Some(i),
            None,
            vec![],
            Json::obj([("i", Json::Uint(i))]),
        );
    }
    let arch = rec.finish();
    assert_eq!(arch.events.len(), 3);
    assert!(!arch.header.complete);
    assert_eq!(arch.header.incomplete_reason.as_deref(), Some("sampled"));
    assert!(RecordPolicy::parse_toml("mode = \"all\"\nbackpressure = \"sample\"\n").is_err());
    assert!(RecordPolicy::parse_toml("mode = \"all\"\nsample_every = 2\n").is_err());
    assert!(RecordPolicy::parse_toml("mode = \"all\"\nbackpressure = \"sample\"\nsample_every = 0\n").is_err());
}

#[test]
fn collection_bounds_redact_before_truncating_and_disclose_required_omissions() {
    let policy = parse(
        r#"
        mode = "all"
        capture_unrelated = true
        max_ring_events = 32
        max_bytes = 65536
        max_field_bytes = 24
        max_payload_bytes = 2048
        required_fields = ["sku", "note", "token"]
        "#,
    );
    let mut rec = RequestRecorder::new(policy, RequestHeader::default()).expect("enabled");
    let raw = b"POST /buy?%74oken=PCT_SECRET_777&sku=101#sk_live_FRAG_888 HTTP/1.1\r\nHost: local\r\n\r\nsku=101&secret=FORM_SEC_999";
    let body = Json::obj([
        ("sku", Json::s("101")),
        ("token", Json::s("VERY_LONG_SECRET_SHOULD_NOT_KEEP_PREFIX")),
        ("note", Json::s("hello-héllo-this-string-exceeds-24-bytes")),
        ("gh", Json::s("ghp_1234567890abcdef")),
        ("aws", Json::s("AKIAIOSFODNN7EXAMPLE")),
    ]);
    assert!(rec.record_request_start("A", 1, "POST", "/buy?%74oken=PCT_SECRET_777&sku=101#sk_live_FRAG_888", raw, Some(&body), 100));
    let arch = rec.finish();
    let wire = arch.encode().expect("encode");
    let text = String::from_utf8_lossy(&wire);
    for secret in [
        "PCT_SECRET_777",
        "FRAG_888",
        "FORM_SEC_999",
        "VERY_LONG_SECRET",
        "ghp_1234567890abcdef",
        "AKIAIOSFODNN7EXAMPLE",
    ] {
        assert!(!text.contains(secret), "secret leaked: {secret}");
    }
    let note = arch.events[0]
        .payload
        .get("body")
        .and_then(|b| b.get("note"))
        .and_then(Json::as_str)
        .expect("note string");
    assert!(note.ends_with(TRUNCATED_SUFFIX), "expected truncation suffix: {note}");
    assert!(note.len() <= 24, "note exceeded max_field_bytes: {}", note.len());
    assert_eq!(
        arch.events[0].payload.get("body").and_then(|b| b.get("token")).and_then(Json::as_str),
        Some(REDACTED_MARKER)
    );
    let rep = arch.reconcile();
    assert!(!rep.complete);
    assert!(rep.omitted_inputs.iter().any(|x| x == "redacted:token"), "{:?}", rep.omitted_inputs);
    assert!(rep.omitted_inputs.iter().any(|x| x == "truncated:note"), "{:?}", rep.omitted_inputs);

    // Proof verifier MUST fail closed with E_INCONCLUSIVE_REDACTION_GAP.
    let contract = ProofContract {
        contract_version: 1,
        require_all_requests: true,
        required_fields: vec!["note".to_owned()],
        ..ProofContract::default()
    };
    let report = judge_request_proof(
        &arch,
        "mem.slimerun",
        &CandidateRun {
            requests_executed: vec![],
            opened_handles: vec![],
            closed_handles: vec![],
            ownership_violations: vec![],
            inconclusive_gap: None,
            live_io_attempted: false,
            validation_probe_rejected: None,
        },
        Some(&contract),
    );
    assert_eq!(report.exit_code, EXIT_INCONCLUSIVE);
    assert_eq!(report.error_code, "E_INCONCLUSIVE_REDACTION_GAP");
}

#[test]
fn sixty_order_loss_test_under_contention_ordered_handoff_and_compression() {
    const WORKERS: usize = 8;
    const ORDERS: usize = 60;

    // Spawn 8 OS threads writing bounded per-worker buffers (no lock on producer hot path!).
    let handles: Vec<_> = (0..WORKERS)
        .map(|wid| {
            thread::spawn(move || {
                let mut buf = WorkerEventBuffer::new(wid as u32, 64, false);
                let shared_span = SpanRef {
                    file: "order_service/src/main.slime".into(),
                    line: 42,
                    col: 5,
                    func: "handle_order".into(),
                };
                for idx in (wid..ORDERS).step_by(WORKERS) {
                    let rid = format!("order_{idx:02}");
                    let base_ns = 1_000_000 + (idx as u64) * 1000;
                    let tx = LogicalHandle::new(1, (idx as u32) + 1);
                    assert!(buf.push(
                        RunEventKind::RequestStart,
                        wid as u32,
                        &rid,
                        tx,
                        base_ns,
                        Some(&shared_span),
                        &["main".into(), "router".into()],
                        Json::obj([("sku", Json::Int(101)), ("qty", Json::Int(1))]),
                    ));
                    assert!(buf.push(
                        RunEventKind::TxCommitIntent,
                        wid as u32,
                        &rid,
                        tx,
                        base_ns + 100,
                        Some(&shared_span),
                        &["main".into(), "router".into()],
                        Json::obj([("op", Json::s("commit_order")), ("sku", Json::Int(101))]),
                    ));
                    assert!(buf.push(
                        RunEventKind::TxOutcome,
                        wid as u32,
                        &rid,
                        tx,
                        base_ns + 200,
                        Some(&shared_span),
                        &["main".into(), "router".into()],
                        Json::obj([("outcome", Json::s("committed"))]),
                    ));
                    assert!(buf.push(
                        RunEventKind::ResponseSent,
                        wid as u32,
                        &rid,
                        tx,
                        base_ns + 300,
                        Some(&shared_span),
                        &["main".into(), "router".into()],
                        Json::obj([("status", Json::Int(201))]),
                    ));
                }
                assert_eq!(buf.dropped_events, 0);
                assert!(buf.bytes_saved_dedup > 0, "expected payload dedup savings");
                assert_eq!(buf.last_ts_delta_ns(), Some(100));
                buf
            })
        })
        .collect();

    let buffers: Vec<_> = handles.into_iter().map(|h| h.join().expect("join")).collect();
    let total_unique: usize = buffers.iter().map(|b| b.unique_payloads()).sum();
    assert_eq!(total_unique, WORKERS * 4, "4 distinct payloads repeated per worker");

    let policy = parse(
        r#"
        mode = "all"
        tier = "complete"
        capture_unrelated = true
        compress_content = true
        compact_ids = true
        delta_timestamps = true
        max_ring_events = 1024
        max_bytes = 1048576
        "#,
    );
    let mut rec = RequestRecorder::new(policy.clone(), RequestHeader::default()).expect("rec");
    handoff_workers_ordered(buffers, &mut rec).expect("handoff");
    assert!(rec.counters().bytes_saved_dedup > 0);
    let arch = rec.finish();
    assert_eq!(arch.events.len(), ORDERS * 4);
    let rep = arch.reconcile();
    assert!(rep.complete, "gaps={:?}", rep.gaps);
    assert_eq!(rep.per_request.len(), ORDERS);
    for idx in 0..ORDERS {
        let rid = format!("order_{idx:02}");
        assert_eq!(rep.per_request.get(&rid).map(String::as_str), Some("committed"), "{rid}");
    }
    // Check timestamp order is strictly non-decreasing across merged workers.
    for w in arch.events.windows(2) {
        assert!(w[0].monotonic_ns <= w[1].monotonic_ns);
    }

    // Content-addressed SLMCMP01 compression shrinks repetitive 60-order trace substantially.
    let raw = arch.encode().expect("encode");
    let compressed = compress_bytes(&raw).expect("compress");
    assert!(compressed.starts_with(SLMCMP01_MAGIC));
    assert!(
        compressed.len() < raw.len() / 2,
        "expected >2x compression: raw={} compressed={}",
        raw.len(),
        compressed.len()
    );
    let restored = decompress_bytes(&compressed).expect("decompress");
    assert_eq!(restored, raw);
    // Tampered compressed bytes rejected.
    let mut bad = compressed.clone();
    bad[compressed.len() - 1] ^= 0x55;
    assert!(decompress_bytes(&bad).is_err());

    // Edge inputs: empty, tiny, RLE overlapping copy, decompression bomb & bad offsets.
    for sample in [b"".as_slice(), b"a", b"ab", b"abc", &vec![b'A'; 500]] {
        let c = compress_bytes(sample).expect("compress edge");
        assert_eq!(decompress_bytes(&c).expect("decompress edge"), sample);
    }
    let mut bomb = Vec::from(SLMCMP01_MAGIC.as_slice());
    bomb.extend_from_slice(&u64::MAX.to_le_bytes());
    bomb.extend_from_slice(&0u64.to_le_bytes());
    bomb.extend_from_slice(&0u32.to_le_bytes());
    assert!(decompress_bytes(&bomb).is_err());
    let mut bad_dist = Vec::from(SLMCMP01_MAGIC.as_slice());
    bad_dist.extend_from_slice(&4u64.to_le_bytes());
    bad_dist.extend_from_slice(&0u64.to_le_bytes());
    bad_dist.extend_from_slice(&3u32.to_le_bytes());
    bad_dist.extend_from_slice(&[0x80, 0x00, 0x00]); // dist=0
    assert!(decompress_bytes(&bad_dist).is_err());

    // Forced saturation on the 60-order stream: keep prefix + report exact uncovered_tail!
    let mut sat_buf = WorkerEventBuffer::new(0, 12, false);
    for idx in 0..ORDERS {
        let rid = format!("order_{idx:02}");
        sat_buf.push(
            RunEventKind::RequestStart,
            0,
            &rid,
            None,
            100 + idx as u64,
            None,
            &[],
            Json::obj([("i", Json::Uint(idx as u64))]),
        );
    }
    assert_eq!(sat_buf.dropped_events, (ORDERS - 12) as u64);
    let tail = sat_buf.uncovered_tail.clone().expect("worker uncovered_tail");
    assert_eq!((tail.first_seq, tail.last_seq), (13, 60));

    let mut sat_rec = RequestRecorder::new(policy, RequestHeader::default()).expect("sat_rec");
    handoff_workers_ordered(vec![sat_buf], &mut sat_rec).expect("handoff sat");
    let sat_arch = sat_rec.finish();
    let sat_rep = sat_arch.reconcile();
    assert!(!sat_rep.complete);
    assert!(sat_rep.omitted_inputs.iter().any(|s| s == "worker_0_uncovered_tail:13..=60"));

    // Abrupt mid-frame truncation inside ResponseSent recovers 59 committed + 1 committed_reply_lost.
    let cut = raw.len() - 17;
    let torn = RequestArchive::decode(&raw[..cut]).expect("recover torn");
    assert!(torn.truncated_tail);
    assert!(torn.torn_at_byte.is_some());
    let torn_rep = torn.reconcile();
    assert!(!torn_rep.complete);
    let committed_set: BTreeSet<_> = torn_rep
        .per_request
        .iter()
        .filter(|(_, st)| st.as_str() == "committed")
        .map(|(k, _)| k.clone())
        .collect();
    assert_eq!(committed_set.len(), ORDERS - 1, "59 complete orders + 1 torn tail");
    assert_eq!(
        torn_rep.per_request.get("order_59").map(String::as_str),
        Some("committed_reply_lost")
    );

    // Abrupt cut before TxOutcome completes leaves order_59 ambiguous_commit.
    let last_resp_len = arch.events.last().expect("last").to_json().to_compact().len() + 22;
    let cut_tx = raw.len() - last_resp_len - 17;
    let torn_tx = RequestArchive::decode(&raw[..cut_tx]).expect("recover torn tx");
    let torn_tx_rep = torn_tx.reconcile();
    assert!(!torn_tx_rep.complete);
    assert_eq!(
        torn_tx_rep.per_request.get("order_59").map(String::as_str),
        Some("ambiguous_commit")
    );
}

#[test]
fn round1_review_regressions_redaction_bounds_workers_and_counters() {
    // 5a. LF-delimited HTTP request with CRLFCRLF inside body must NOT leak password=.
    let pol = RecordPolicy::parse_toml("[record]\nmode = \"all\"\n").expect("policy");
    let mut red = BTreeSet::new();
    let lf_req = b"POST /login HTTP/1.1\nHost: x\nContent-Type: application/x-www-form-urlencoded\n\nuser=bob&note=a\r\n\r\n&password=Hunter2";
    let san = String::from_utf8(pol.sanitize_request_bytes(lf_req, &mut red)).expect("utf8");
    assert!(!san.contains("Hunter2"), "LF request leaked password: {san}");

    // 5b. URL #fragment key=value pairs must be redacted without leaking tokens.
    let mut fred = BTreeSet::new();
    let target = pol.sanitize_request_target("/cb#access_token=FRAG_TOK_999&api_key=FRAG_KEY_888", &mut fred);
    assert!(!target.contains("FRAG_TOK_999") && !target.contains("FRAG_KEY_888"), "{target}");
    assert!(fred.contains("access_token") && fred.contains("api_key"), "{fred:?}");

    // 6. Required raw JSON body truncation reported, dotted path recorded, max_field_bytes honored.
    let p6 = RecordPolicy::parse_toml(
        "[record]\nmode = \"all\"\n[limits]\nmax_field_bytes = 20\nrequired_fields = [\"note\"]\n",
    )
    .expect("p6");
    let mut rec = RequestRecorder::new(p6, RequestHeader::default()).expect("rec");
    rec.record_request_start(
        "r1",
        1,
        "POST",
        "/x",
        b"POST /x HTTP/1.1\r\nHost: h\r\n\r\n{\"note\":\"abcdefghijklmnopqrstuvwxyz\",\"user\":{\"secret\":\"S99\"}}",
        None,
        10,
    );
    let arch = rec.finish();
    assert!(
        arch.header.omitted_inputs.iter().any(|s| s == "truncated:note"),
        "expected truncated:note in {:?}",
        arch.header.omitted_inputs
    );
    assert!(
        arch.header.redacted_fields.iter().any(|s| s == "user.secret"),
        "expected dotted user.secret in {:?}",
        arch.header.redacted_fields
    );

    let p5 = RecordPolicy::parse_toml("[record]\nmode = \"all\"\n[limits]\nmax_field_bytes = 5\n").expect("p5");
    let mut t5 = BTreeSet::new();
    let bounded = p5.redact_json_bounded(&Json::s("abcdefghij"), "k", false, &mut BTreeSet::new(), &mut t5);
    assert!(bounded.as_str().expect("str").len() <= 5, "exceeded max_field_bytes=5: {bounded:?}");

    // 7a. Counters tier updates header.dropped_events & complete=false.
    let pc = RecordPolicy::parse_toml("[record]\nmode = \"all\"\ntier = \"counters\"\n").expect("pc");
    let mut rc = RequestRecorder::new(pc, RequestHeader::default()).expect("rc");
    for i in 0..5 {
        rc.push_event(RunEventKind::CapCall, 0, &format!("r{i}"), None, Some(i), None, Vec::new(), Json::obj([("v", Json::Uint(i))]));
    }
    assert_eq!(rc.counters().events_dropped, 5);
    let ac = rc.finish();
    assert!(!ac.header.complete);
    assert_eq!(ac.header.dropped_events, 5);
    assert!(ac.header.dropped_bytes > 0);

    // 7b. WorkerEventBuffer bounds retained unique payloads & handoff propagates dropped_bytes.
    let mut wb = WorkerEventBuffer::new(3, 4, true);
    for i in 0..500u64 {
        wb.push(RunEventKind::CapCall, 0, &format!("req_{i}"), None, i * 10, None, &[], Json::obj([("u", Json::Uint(i))]));
    }
    assert_eq!(wb.len(), 4);
    assert!(wb.unique_payloads() <= 16, "unbounded payloads retained: {}", wb.unique_payloads());
    assert!(wb.uncovered_head.as_ref().expect("head").dropped_bytes > 0);
    let mut rh = RequestRecorder::new(
        RecordPolicy::parse_toml("[record]\nmode = \"all\"\n").expect("pol"),
        RequestHeader::default(),
    )
    .expect("rh");
    handoff_workers_ordered(vec![wb], &mut rh).expect("handoff");
    let ah = rh.finish();
    assert!(!ah.header.complete);
    assert!(ah.header.dropped_bytes > 0, "dropped_bytes lost in handoff");
}
