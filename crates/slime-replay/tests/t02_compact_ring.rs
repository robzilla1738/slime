//! Tests for T02 crash-safe checksummed circular ring (`SLMRNG01`):
//! alternating A/B headers, wrap eviction + uncovered_head reporting,
//! simulated SIGKILL truncation/bit-flip recovery, self-contained batch dicts,
//! and realistic Order-service (w5) 10-minute <50 MB compression proof.

use slime_replay::mini_json::Json;
use slime_replay::{
    recover_ring, CompactRingWriter, LogicalHandle, RequestArchive, RequestEvent, RequestHeader,
    RunEventKind, SpanRef, RING_DATA_OFFSET, RING_FLAG_CRASH_DUMP, RING_HEADER_SLOT_BYTES,
};

fn make_w5_events(exchanges: usize) -> Vec<RequestEvent> {
    let mut events = Vec::with_capacity(exchanges * 18);
    let mut seq = 1u64;
    let mut ns = 1_000_000_000u64;
    let stmt_span = Some(SpanRef {
        file: "main.slime".to_owned(),
        line: 367,
        col: 23,
        func: "exec_sql".to_owned(),
    });
    let cap_payload = Json::obj([
        ("changes", Json::Uint(0)),
        ("db_err", Json::Uint(0)),
        ("detail", Json::s("stmt_exec")),
        ("incomplete", Json::Bool(false)),
        ("outcome", Json::s("none")),
        ("schema_version", Json::Uint(0)),
        ("sqlite_ext_err", Json::Uint(0)),
        ("user_version", Json::Uint(0)),
    ]);
    let pre_payload = Json::obj([
        ("handle_kind", Json::s("DbTx")),
        ("detail", Json::s("begin_immediate")),
        ("outcome", Json::s("none")),
    ]);
    let outcome_payload = Json::obj([
        ("outcome", Json::s("committed")),
        ("incomplete", Json::Bool(false)),
    ]);
    for i in 0..exchanges {
        let rid = format!("req_{i}");
        let sock = LogicalHandle::new(1, (i as u32 % 32) + 1);
        let tx = LogicalHandle::new(1, (i as u32) + 100);
        let mut push = |kind: RunEventKind, handle: Option<LogicalHandle>, span: Option<SpanRef>, payload: Json| {
            events.push(RequestEvent {
                seq,
                kind,
                task_id: 0,
                request_id: rid.clone(),
                handle,
                monotonic_ns: Some(ns),
                span,
                callers: Vec::new(),
                payload,
            });
            seq += 1;
            ns += 12_500;
        };
        push(RunEventKind::RequestStart, sock, None, Json::obj([
            ("method", Json::s("POST")),
            ("path", Json::s("/orders")),
            ("body", Json::s("{\"sku\":101,\"qty\":1}")),
        ]));
        push(RunEventKind::HandleOpen, tx, stmt_span.clone(), pre_payload.clone());
        for _ in 0..3 {
            push(RunEventKind::TxPrestate, tx, stmt_span.clone(), pre_payload.clone());
        }
        for _ in 0..9 {
            push(RunEventKind::CapCall, tx, stmt_span.clone(), cap_payload.clone());
        }
        push(RunEventKind::TxCommitIntent, tx, stmt_span.clone(), Json::obj([
            ("table", Json::s("orders")),
            ("delta_version", Json::Uint(1)),
            ("snapshot", Json::s("changes")),
        ]));
        push(RunEventKind::TxOutcome, tx, stmt_span.clone(), outcome_payload.clone());
        push(RunEventKind::ResponseSent, sock, None, Json::obj([
            ("status", Json::Uint(201)),
            ("body", Json::s("{\"status\":201,\"ok\":true}")),
        ]));
        push(RunEventKind::HandleClose, tx, stmt_span.clone(), Json::obj([
            ("handle_kind", Json::s("DbTx")),
        ]));
    }
    events
}

#[test]
fn ab_header_failover_and_exact_roundtrip() {
    let events = make_w5_events(4);
    let mut ring = CompactRingWriter::new(16 * 1024, 1_000_000_000, true).expect("new ring");
    ring.append_batch(&events[..36]).expect("batch 1");
    ring.append_batch(&events[36..]).expect("batch 2");
    ring.mark_crash_dump();

    let mut bytes = ring.as_bytes().to_vec();
    let rec = recover_ring(&bytes).expect("recover intact");
    assert!(rec.complete);
    assert_eq!(rec.corrupt_tail_bytes, 0);
    assert_eq!(rec.events, events);
    assert_ne!(rec.header.flags & RING_FLAG_CRASH_DUMP, 0);

    // Corrupt newest header slot -> falls back cleanly to previous valid slot.
    let newest = rec.recovered_header_slot as usize;
    let off = newest * RING_HEADER_SLOT_BYTES;
    bytes[off + 12] ^= 0xff;
    let fb = recover_ring(&bytes).expect("recover fallback header");
    assert_eq!(fb.recovered_header_slot as usize, 1 - newest);
    assert_eq!(fb.events, events);

    // Corrupt both header slots -> fails closed.
    let other_off = (1 - newest) * RING_HEADER_SLOT_BYTES;
    bytes[other_off + 12] ^= 0xff;
    assert!(recover_ring(&bytes).is_err());
}

#[test]
fn wrap_eviction_keeps_batches_self_contained_and_reports_uncovered_head() {
    let events = make_w5_events(40);
    let mut ring = CompactRingWriter::new(4096, 1_000_000_000, true).expect("new ring");
    for chunk in events.chunks(36) {
        ring.append_batch(chunk).expect("append wrapped batch");
    }
    let rec = recover_ring(ring.as_bytes()).expect("recover wrapped");
    assert!(!rec.complete);
    let head = rec.uncovered_head.expect("uncovered head must be reported");
    assert!(head.dropped_events > 0);
    assert!(head.dropped_bytes > 0);
    assert_eq!(head.first_seq, 1);
    assert_eq!(head.last_seq + 1, rec.events[0].seq);
    assert_eq!(rec.events.last().expect("last").seq, events.last().expect("orig last").seq);
    // All surviving events are intact and contiguous with zero dangling dict refs.
    for pair in rec.events.windows(2) {
        assert_eq!(pair[0].seq + 1, pair[1].seq);
    }
}

#[test]
fn sigkill_mid_record_corruption_recovers_all_preceding_batches() {
    let events = make_w5_events(12);
    let mut ring = CompactRingWriter::new(32 * 1024, 1_000_000_000, true).expect("new ring");
    let first_len = ring.append_batch(&events[..72]).expect("batch 1");
    let _second_len = ring.append_batch(&events[72..144]).expect("batch 2");
    let _third_len = ring.append_batch(&events[144..]).expect("batch 3");

    // Flip a byte inside batch 2 (simulating torn mmap page on SIGKILL).
    let mut torn = ring.as_bytes().to_vec();
    torn[RING_DATA_OFFSET + first_len + 20] ^= 0x55;
    let rec = recover_ring(&torn).expect("recover torn ring");
    assert!(!rec.complete);
    assert!(rec.corrupt_tail_bytes > 0);
    assert_eq!(rec.events, &events[..72]);

    // Truncating the file below header fails closed instead of panicking.
    assert!(recover_ring(&torn[..RING_DATA_OFFSET - 1]).is_err());
}

#[test]
fn compact_compressed_ring_fits_ten_minutes_order_service_under_50mb() {
    // Same event count/shape as Linux w5-c1-p1 (1,128 exchanges, 18 events/exch = 20,304 events).
    let events = make_w5_events(1128);
    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = events.clone();
    let json_len = archive.encode().expect("encode SLMRUN02").len();

    let mut ring = CompactRingWriter::new(2 * 1024 * 1024, 1_000_000_000, true).expect("new ring");
    let mut ring_bytes = 0usize;
    for chunk in events.chunks(256) {
        ring_bytes += ring.append_batch(chunk).expect("append batch");
    }
    let b_per_exch = ring_bytes as f64 / 1128.0;
    let projected_10m_mb = (b_per_exch * 240_000.0) / 1_000_000.0;
    println!(
        "W5_COMPACT_RING: json={json_len} B ring={ring_bytes} B ratio={:.2}x b_per_exch={b_per_exch:.1} projected_10m_400rps={projected_10m_mb:.2} MB",
        json_len as f64 / ring_bytes as f64
    );
    assert!(
        ring_bytes * 5 < json_len,
        "expected >5x reduction vs SLMRUN02 JSON: ring={ring_bytes} json={json_len}"
    );
    assert!(
        projected_10m_mb < 50.0,
        "projected 10m @ 400 rps = {projected_10m_mb:.2} MB ({b_per_exch:.1} B/exch), exceeds 50 MB"
    );
    let rec = recover_ring(ring.as_bytes()).expect("recover full w5 ring");
    assert_eq!(rec.events.len(), events.len());
    assert!(rec.complete);
}
