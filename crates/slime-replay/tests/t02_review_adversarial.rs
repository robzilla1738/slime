//! Independent blind adversarial review tests for T02 ("Keep recording fast and complete").
//!
//! Attacks:
//! 1. Redaction bypasses (LF request w/ CRLFCRLF in body, URL fragment kv secrets,
//!    trailing `&` form body, `bound_string` exceeding `max_field_bytes`, discarded
//!    `truncated` sets for `required_fields`, dotted `required_fields` paths).
//! 2. Policy TOML strictness & canonical names (`stop_keep_prefix`, `overwrite`,
//!    `flight-history`, `ring`, duplicate keys, `sample` <-> `sample_every`,
//!    `allow_fields` attempting to override mandatory deny).
//! 3. Boundedness, completeness, ordered handoff, and 60-order loss reconciliation
//!    (`WorkerEventBuffer` dict/payload retention under wrap, `dropped_bytes` propagation,
//!    `Counters` header parity, `request_proof` inconclusive codes).
//! 4. `SLMRNG01` / `SLMCMP01` / `SLMRUN02` / `SLMEID01` tampering, malformed inputs,
//!    and memory-amplification/allocation DoS bombs.

use std::collections::BTreeSet;

use slime_replay::compact_ring::{
    recover_ring, CompactRingWriter, RING_DATA_OFFSET, RING_HEADER_SLOT_BYTES,
};
use slime_replay::identity::{
    decode_identity_trace_bin, encode_identity_trace_bin, ExecutionEngine, IdentityTrace,
};
use slime_replay::mini_json::Json;
use slime_replay::policy::{
    BackpressurePolicy, CaptureTier, RecordPolicy, REDACTED_MARKER, TRUNCATED_SUFFIX,
};
use slime_replay::request_proof::{judge_request_proof, CandidateRun, EXIT_INCONCLUSIVE};
use slime_replay::request_run::{
    compress_bytes, decompress_bytes, handoff_workers_ordered, RequestArchive, RequestEvent,
    RequestHeader, SpanRef, WorkerEventBuffer, SLMCMP01_MAGIC,
};
use slime_replay::slimerun::{LogicalHandle, RunEventKind};
use slime_replay::RequestRecorder;

fn fnv1a64_local(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

fn parse_policy(toml: &str) -> RecordPolicy {
    RecordPolicy::parse_toml(toml).expect("valid policy")
}

fn mk_event(seq: u64, kind: RunEventKind, req_id: &str, payload: Json) -> RequestEvent {
    RequestEvent {
        seq,
        kind,
        task_id: 0,
        request_id: req_id.to_owned(),
        handle: LogicalHandle::new(1, 1),
        monotonic_ns: Some(1_000_000 + seq * 1_000),
        span: None,
        callers: Vec::new(),
        payload,
    }
}

#[test]
fn adv_policy_smuggled_lf_request_with_crlfcrlf_in_body_must_redact() {
    let pol = parse_policy("[record]\nmode = \"all\"\n");
    let mut redacted = BTreeSet::new();
    // Request uses LF delimiters; body embeds CRLFCRLF to confuse header/body splitting.
    let raw = b"POST /login HTTP/1.1\nHost: 127.0.0.1\nContent-Type: application/x-www-form-urlencoded\n\npassword=Hunter2&sku=1\r\n\r\ntrailing=ok";
    let clean = String::from_utf8(pol.sanitize_request_bytes(raw, &mut redacted)).expect("utf8");
    assert!(
        !clean.contains("Hunter2"),
        "LF+CRLFCRLF header/body confusion leaked password verbatim: {clean:?}"
    );
}

#[test]
fn adv_policy_fragment_kv_secrets_must_redact() {
    let pol = parse_policy("[record]\nmode = \"all\"\n");
    let mut redacted = BTreeSet::new();
    let target = "/callback?ok=1#access_token=FRAG_TOK_999&api_key=FRAG_KEY_888&foo=bar";
    let clean = pol.sanitize_request_target(target, &mut redacted);
    assert!(
        !clean.contains("FRAG_TOK_999") && !clean.contains("FRAG_KEY_888"),
        "fragment kv secret leaked verbatim: {clean}"
    );
    assert!(clean.contains("foo=bar"), "benign fragment param lost: {clean}");
}

#[test]
fn adv_policy_form_body_with_trailing_ampersand_must_redact() {
    let pol = parse_policy("[record]\nmode = \"all\"\n");
    let mut redacted = BTreeSet::new();
    let raw = b"POST /pay HTTP/1.1\r\nHost: local\r\n\r\nsku=101&password=TRAILING_PW_777&";
    let clean = String::from_utf8(pol.sanitize_request_bytes(raw, &mut redacted)).expect("utf8");
    assert!(
        !clean.contains("TRAILING_PW_777"),
        "trailing '&' bypassed form-body redaction: {clean:?}"
    );
}

#[test]
fn adv_policy_bound_string_must_respect_small_max_field_bytes() {
    let pol = parse_policy("[record]\nmode = \"all\"\n[limits]\nmax_field_bytes = 5\n");
    let mut red = BTreeSet::new();
    let mut trunc = BTreeSet::new();
    let out = pol.redact_json_bounded(&Json::s("hello world"), "note", false, &mut red, &mut trunc);
    let s = out.as_str().expect("string");
    assert!(
        s.len() <= 5,
        "bound_string returned {} bytes (`{s}`), exceeding max_field_bytes = 5 (suffix len = {})",
        s.len(),
        TRUNCATED_SUFFIX.len()
    );
}

#[test]
fn adv_policy_required_fields_detect_truncation_in_raw_http_and_dotted_redaction() {
    // 1. Truncated required field inside raw HTTP request header/JSON body must be reported.
    let pol = parse_policy(
        "[record]\nmode = \"all\"\ncapture_unrelated = true\n[limits]\nmax_field_bytes = 20\n[retention]\nrequired_fields = [\"note\"]\n",
    );
    let mut rec = RequestRecorder::new(pol, RequestHeader::default()).expect("enabled");
    let long_note = "x".repeat(80);
    let raw = format!(
        "POST /orders HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\r\n{{\"note\":\"{long_note}\"}}"
    );
    assert!(rec.record_request_start("r1", 1, "POST", "/orders", raw.as_bytes(), None, 100));
    let arch = rec.finish();
    assert!(
        arch.header.omitted_inputs.iter().any(|x| x == "truncated:note"),
        "truncation of required field `note` inside raw HTTP body was silently omitted! omitted_inputs={:?}",
        arch.header.omitted_inputs
    );

    // 2. Redacted dotted required field `user.secret` must be recorded in omitted_inputs.
    let pol2 = parse_policy(
        "[record]\nmode = \"all\"\ncapture_unrelated = true\n[retention]\nrequired_fields = [\"user.secret\"]\n",
    );
    let mut rec2 = RequestRecorder::new(pol2, RequestHeader::default()).expect("enabled");
    let payload = Json::obj([(
        "user",
        Json::obj([("secret", Json::s("top_secret")), ("id", Json::Uint(1))]),
    )]);
    assert!(rec2.push_event(
        RunEventKind::CapCall,
        0,
        "r2",
        None,
        Some(10),
        None,
        Vec::new(),
        payload
    ));
    let arch2 = rec2.finish();
    assert!(
        arch2
            .header
            .omitted_inputs
            .iter()
            .any(|x| x == "redacted:user.secret"),
        "redaction of dotted required field `user.secret` missed! omitted_inputs={:?} redacted={:?}",
        arch2.header.omitted_inputs,
        arch2.header.redacted_fields
    );
}

#[test]
fn adv_policy_canonical_names_and_mandatory_deny_and_strict_toml() {
    let p = parse_policy(
        "[record]\nmode = \"all\"\ntier = \"flight-history\"\nbackpressure = \"stop_keep_prefix\"\n[redaction]\nallow_fields = [\"authorization\", \"password\", \"card_number\", \"sku\"]\n",
    );
    assert_eq!(p.tier, CaptureTier::FlightHistory);
    assert_eq!(p.backpressure, BackpressurePolicy::StopKeepPrefix);
    assert!(p.should_redact("authorization"));
    assert!(p.should_redact("password"));
    assert!(p.should_redact("card_number"));
    assert!(!p.should_redact("sku"));

    assert!(RecordPolicy::parse_toml("mode = \"all\"\nbackpressure = \"sample\"\n").is_err());
    assert!(RecordPolicy::parse_toml("mode = \"all\"\nsample_every = 4\n").is_err());
    assert!(RecordPolicy::parse_toml("mode = \"all\"\nmode = \"off\"\n").is_err());
    assert!(RecordPolicy::parse_toml("[record]\nunknown = true\n").is_err());

    // CamelCase, percent-encoded, and token prefix secrets.
    let mut red = BTreeSet::new();
    let j = Json::obj([
        ("xApiKey", Json::s("v1")),
        ("cardNumber", Json::s("4111")),
        ("ghp", Json::s("ghp_1234567890abcdef")),
        ("slack", Json::s("xoxb-1234-5678")),
        ("aws", Json::s("AKIAIOSFODNN7EXAMPLE")),
        ("cardinal", Json::s("north")),
    ]);
    let out = p.redact_json_denylist_only(&j, "", &mut red);
    for k in ["xApiKey", "cardNumber", "ghp", "slack", "aws"] {
        assert_eq!(out.get(k).and_then(Json::as_str), Some(REDACTED_MARKER), "failed {k}");
    }
    assert_eq!(out.get("cardinal").and_then(Json::as_str), Some("north"));
}

#[test]
fn adv_counters_tier_header_matches_dropped_counters() {
    let pol = parse_policy("[record]\nmode = \"all\"\ntier = \"counters\"\ncapture_unrelated = true\n");
    let mut rec = RequestRecorder::new(pol, RequestHeader::default()).expect("enabled");
    for i in 1..=5u64 {
        assert!(!rec.push_event(
            RunEventKind::RequestStart,
            0,
            &format!("r{i}"),
            None,
            Some(i * 10),
            None,
            Vec::new(),
            Json::obj([("i", Json::Uint(i))]),
        ));
    }
    let dropped_cnt = rec.counters().events_dropped;
    let dropped_by = rec.counters().bytes_dropped;
    let arch = rec.finish();
    assert!(!arch.header.complete);
    assert_eq!(arch.header.incomplete_reason.as_deref(), Some("counters_only"));
    assert!(arch.events.is_empty());
    assert_eq!(
        arch.header.dropped_events, dropped_cnt,
        "Counters tier archive.header.dropped_events ({}) disagrees with counters.events_dropped ({dropped_cnt})",
        arch.header.dropped_events
    );
    assert_eq!(
        arch.header.dropped_bytes, dropped_by,
        "Counters tier archive.header.dropped_bytes ({}) disagrees with counters.bytes_dropped ({dropped_by})",
        arch.header.dropped_bytes
    );
}

#[test]
fn adv_worker_event_buffer_must_bound_retained_payload_and_dict_memory() {
    let mut wb = WorkerEventBuffer::new(0, 4, true);
    for i in 0..500u64 {
        wb.push(
            RunEventKind::CapCall,
            0,
            &format!("req_{i}"),
            None,
            1_000 + i,
            None,
            &[],
            Json::obj([("uniq", Json::Uint(i)), ("pad", Json::s("payload_data"))]),
        );
    }
    assert_eq!(wb.len(), 4);
    assert!(wb.uncovered_head.is_some());
    assert!(
        wb.unique_payloads() <= 16,
        "WorkerEventBuffer retained {} unique payloads when max_events = 4 (unbounded memory leak on wrap!)",
        wb.unique_payloads()
    );
}

#[test]
fn adv_handoff_60_orders_under_contention_reconciles_and_reports_gaps() {
    let mut workers = Vec::new();
    for wid in 0..4u32 {
        // Worker 3 saturates intentionally (max_events = 20 for 15*2 = 30 events).
        let cap = if wid == 3 { 20 } else { 128 };
        let mut wb = WorkerEventBuffer::new(wid, cap, false);
        for k in 0..15u64 {
            let oid = wid * 15 + k as u32;
            let rid = format!("order_{oid:03}");
            let ts = 1_000_000 + (k * 4 + u64::from(wid)) * 100;
            wb.push(
                RunEventKind::RequestStart,
                wid,
                &rid,
                LogicalHandle::new(1, oid + 1),
                ts,
                None,
                &[],
                Json::obj([("order", Json::Uint(u64::from(oid)))]),
            );
            wb.push(
                RunEventKind::ResponseSent,
                wid,
                &rid,
                LogicalHandle::new(1, oid + 1),
                ts + 50,
                None,
                &[],
                Json::obj([("status", Json::Uint(201))]),
            );
        }
        workers.push(wb);
    }
    let pol = parse_policy(
        "[record]\nmode = \"all\"\ncapture_unrelated = true\n[limits]\nmax_ring_events = 256\nmax_bytes = 1048576\n",
    );
    let mut rec = RequestRecorder::new(pol, RequestHeader::default()).expect("enabled");
    handoff_workers_ordered(workers, &mut rec).expect("ordered handoff");
    let arch = rec.finish();
    assert!(!arch.header.complete);
    assert_eq!(arch.header.dropped_events, 10);
    assert!(
        arch.header.dropped_bytes > 0,
        "dropped_bytes stayed 0 despite 10 dropped events in worker 3"
    );
    assert!(arch.events.windows(2).all(|w| w[0].monotonic_ns <= w[1].monotonic_ns));
    let mut seen_orders = BTreeSet::new();
    for ev in &arch.events {
        if ev.kind == RunEventKind::RequestStart {
            seen_orders.insert(ev.request_id.clone());
        }
    }
    // Workers 0, 1, 2 keep all 45; worker 3 keeps first 10 orders -> 55 kept, 5 lost.
    assert_eq!(seen_orders.len(), 55);
    assert!(arch.header.omitted_inputs.iter().any(|s| s.contains("worker_3_uncovered_tail")));
    let judge = judge_request_proof(
        &arch,
        "mem.slimerun",
        &CandidateRun {
            requests_executed: Vec::new(),
            opened_handles: Vec::new(),
            closed_handles: Vec::new(),
            ownership_violations: Vec::new(),
            inconclusive_gap: None,
            live_io_attempted: false,
            validation_probe_rejected: None,
        },
        None,
    );
    assert_eq!(judge.exit_code, EXIT_INCONCLUSIVE);
}

#[test]
fn adv_request_proof_maps_omitted_input_codes() {
    let base_hdr = |omitted: Vec<String>| RequestHeader {
        complete: false,
        incomplete_reason: Some("policy_gap".to_owned()),
        omitted_inputs: omitted,
        ..RequestHeader::default()
    };
    let cand = CandidateRun {
        requests_executed: Vec::new(),
        opened_handles: Vec::new(),
        closed_handles: Vec::new(),
        ownership_violations: Vec::new(),
        inconclusive_gap: None,
        live_io_attempted: false,
        validation_probe_rejected: None,
    };
    let r1 = judge_request_proof(
        &RequestArchive::new(base_hdr(vec!["redacted:token".to_owned()])),
        "r1.slimerun",
        &cand,
        None,
    );
    assert_eq!(r1.error_code, "E_INCONCLUSIVE_REDACTION_GAP");

    let r2 = judge_request_proof(
        &RequestArchive::new(base_hdr(vec!["truncated:note".to_owned()])),
        "r2.slimerun",
        &cand,
        None,
    );
    assert_eq!(r2.error_code, "E_INCONCLUSIVE_MISSING_INPUT");
}

#[test]
fn adv_slmcmp01_malformed_and_bomb_inputs_fail_closed() {
    assert!(decompress_bytes(b"BAD").is_err());
    let sample = compress_bytes(b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaabbbbbbbb").expect("compress");
    assert_eq!(decompress_bytes(&sample).expect("roundtrip"), b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaabbbbbbbb");

    // Flip checksum byte.
    let mut bad_csum = sample.clone();
    bad_csum[18] ^= 0xff;
    assert!(decompress_bytes(&bad_csum).is_err());

    // Payload length mismatch.
    let mut bad_plen = sample.clone();
    bad_plen[24] = bad_plen[24].wrapping_add(1);
    assert!(decompress_bytes(&bad_plen).is_err());

    // Match distance 0 bomb.
    let mut dist0 = Vec::new();
    dist0.extend_from_slice(SLMCMP01_MAGIC);
    dist0.extend_from_slice(&4u64.to_le_bytes());
    dist0.extend_from_slice(&0u64.to_le_bytes());
    dist0.extend_from_slice(&3u32.to_le_bytes());
    dist0.extend_from_slice(&[0x80, 0x00, 0x00]);
    assert!(decompress_bytes(&dist0).is_err());

    // Exceeds MAX_SLMRUN02_BYTES.
    let mut huge = Vec::new();
    huge.extend_from_slice(SLMCMP01_MAGIC);
    huge.extend_from_slice(&(u64::MAX).to_le_bytes());
    huge.extend_from_slice(&0u64.to_le_bytes());
    huge.extend_from_slice(&0u32.to_le_bytes());
    assert!(decompress_bytes(&huge).is_err());

    // Raw 64 MiB claim with 0 payload bytes must return Err without aborting/OOMing.
    let mut prealloc_bomb = Vec::new();
    prealloc_bomb.extend_from_slice(SLMCMP01_MAGIC);
    prealloc_bomb.extend_from_slice(&(64u64 * 1024 * 1024).to_le_bytes());
    prealloc_bomb.extend_from_slice(&0u64.to_le_bytes());
    prealloc_bomb.extend_from_slice(&0u32.to_le_bytes());
    assert!(decompress_bytes(&prealloc_bomb).is_err());
}

#[test]
fn adv_slmrng01_malformed_headers_batches_and_seq_start_gt_1() {
    // 1. Span with NUL byte rejected.
    let mut w = CompactRingWriter::new(4096, 1000, true).expect("ring");
    let bad_span = RequestEvent {
        span: Some(SpanRef {
            file: "a\0b.slime".to_owned(),
            line: 1,
            col: 1,
            func: "f".to_owned(),
        }),
        ..mk_event(1, RunEventKind::CapCall, "r1", Json::Null)
    };
    assert!(w.append_batch(&[bad_span]).is_err());

    // 2. Oversized incompressible batch exceeding ring capacity rejected cleanly.
    let mut rng = 0x9e37_79b9_7f4a_7c15u64;
    let incomp: String = (0..8192)
        .map(|_| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (b'a' + (rng % 26) as u8) as char
        })
        .collect();
    let huge_ev = mk_event(1, RunEventKind::CapCall, "r1", Json::s(incomp));
    assert!(w.append_batch(&[huge_ev]).is_err());

    // 3. Round-trip extreme floats / ints.
    let ext = vec![
        mk_event(1, RunEventKind::CapCall, "r1", Json::Float(-0.0)),
        mk_event(2, RunEventKind::CapCall, "r1", Json::Int(i64::MIN)),
        mk_event(3, RunEventKind::CapCall, "r1", Json::Uint(u64::MAX)),
        mk_event(4, RunEventKind::CapCall, "r1", Json::Float(f64::NAN)),
    ];
    w.append_batch(&ext).expect("append extremes");
    let rec = recover_ring(w.as_bytes()).expect("recover extremes");
    assert_eq!(rec.events.len(), 4);
    assert!(rec.events[3].payload.as_f64().is_some_and(f64::is_nan));
    assert_eq!(rec.events[0].payload.as_f64().map(f64::to_bits), Some((-0.0f64).to_bits()));

    // 4. Wrap starting at seq=100 reports uncovered_head.first_seq accurately.
    let mut w2 = CompactRingWriter::new(512, 1000, false).expect("ring2");
    for b in 0..10u64 {
        let base = 100 + b * 4;
        let batch = (0..4)
            .map(|k| mk_event(base + k, RunEventKind::CapCall, &format!("r_{b}"), Json::s("x".repeat(40))))
            .collect::<Vec<_>>();
        w2.append_batch(&batch).expect("append wrap");
    }
    let rec2 = recover_ring(w2.as_bytes()).expect("recover wrap");
    let head = rec2.uncovered_head.expect("must have uncovered_head");
    assert_eq!(
        head.first_seq, 100,
        "uncovered_head.first_seq hardcoded to 1 instead of actual first evicted seq 100 (got {})",
        head.first_seq
    );

    // 5. Crafted valid-checksum REC_TAG_JSON_BATCH with truncated entry length / bad kind.
    let mut crafted = vec![0u8; RING_DATA_OFFSET + 256];
    let mut bad_batch = Vec::new();
    bad_batch.extend_from_slice(&999u16.to_le_bytes()); // invalid RunEventKind
    bad_batch.extend_from_slice(&1u64.to_le_bytes());
    bad_batch.extend_from_slice(&2u32.to_le_bytes());
    bad_batch.extend_from_slice(b"{}");
    let mut rh = [0u8; 16];
    rh[0..4].copy_from_slice(&(bad_batch.len() as u32).to_le_bytes());
    rh[4] = 3; // REC_TAG_JSON_BATCH
    rh[5] = 0;
    let mut cin = Vec::new();
    cin.extend_from_slice(&rh[0..8]);
    cin.extend_from_slice(&bad_batch);
    rh[8..16].copy_from_slice(&fnv1a64_local(&cin).to_le_bytes());
    crafted[RING_DATA_OFFSET..RING_DATA_OFFSET + 16].copy_from_slice(&rh);
    crafted[RING_DATA_OFFSET + 16..RING_DATA_OFFSET + 16 + bad_batch.len()].copy_from_slice(&bad_batch);
    let mut slot = [0u8; RING_HEADER_SLOT_BYTES];
    slot[0..8].copy_from_slice(b"SLMRNG01");
    slot[8..10].copy_from_slice(&1u16.to_le_bytes());
    slot[10..12].copy_from_slice(&2u16.to_le_bytes()); // COMPLETE
    slot[16..24].copy_from_slice(&1u64.to_le_bytes()); // gen
    slot[24..32].copy_from_slice(&256u64.to_le_bytes()); // cap
    slot[32..40].copy_from_slice(&((16 + bad_batch.len()) as u64).to_le_bytes()); // wp
    slot[40..48].copy_from_slice(&1u64.to_le_bytes());
    slot[48..56].copy_from_slice(&1u64.to_le_bytes());
    let hcsum = fnv1a64_local(&slot[0..120]);
    slot[120..128].copy_from_slice(&hcsum.to_le_bytes());
    crafted[0..RING_HEADER_SLOT_BYTES].copy_from_slice(&slot);
    let cr = recover_ring(&crafted).expect("recover returns incomplete, not panic");
    assert!(!cr.complete);
    assert!(cr.corrupt_tail_bytes > 0);
    assert!(cr.events.is_empty());

    // 6. SLMEID01 malformed/tampered frames fail closed.
    let trace = IdentityTrace::from_request_archive(
        &RequestArchive::new(RequestHeader::default()),
        ExecutionEngine::Native,
        "O2",
        "t02-adv",
    )
    .expect("trace");
    let enc = encode_identity_trace_bin(&trace).expect("encode SLMEID01");
    assert!(decode_identity_trace_bin(&enc).is_ok());
    assert!(decode_identity_trace_bin(&enc[..enc.len() - 1]).is_err());
    let mut trailing = enc.clone();
    trailing.push(0);
    assert!(decode_identity_trace_bin(&trailing).is_err());
    let mut flipped = enc.clone();
    flipped[enc.len() - 1] ^= 1;
    assert!(decode_identity_trace_bin(&flipped).is_err());
    let mut bad_flags = enc.clone();
    bad_flags[10] = 1;
    assert!(decode_identity_trace_bin(&bad_flags).is_err());
}
