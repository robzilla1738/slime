//! Blind adversarial tests for Wave 1D V04 `SLMRNG01` `target_triple` metadata framing
//! (PR #559, reviewer helium-birch). Written before reading `v04_w1d_ring_triple.rs`.
#![allow(clippy::unwrap_used)]

use slime_replay::mini_json::Json;
use slime_replay::{
    recover_ring, CompactRingWriter, RequestArchive, RequestEvent, RequestHeader, RunEventKind,
    RING_DATA_OFFSET,
};

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn sample_event(seq: u64) -> RequestEvent {
    RequestEvent {
        seq,
        kind: RunEventKind::RequestStart,
        task_id: 0,
        request_id: format!("req_{seq}"),
        handle: None,
        monotonic_ns: Some(1_000 + seq),
        span: None,
        callers: Vec::new(),
        payload: Json::obj([("k", Json::s("v"))]),
    }
}

fn craft_raw_meta_ring(body: &[u8]) -> Vec<u8> {
    let off = RING_DATA_OFFSET;
    let mut w2 = CompactRingWriter::new(4096, 100, false).unwrap();
    let placeholder = "x".repeat(body.len().saturating_sub(r#"{"target_triple":""}"#.len()));
    assert!(
        placeholder.len() <= 256,
        "craft_raw_meta_ring helper expects matching triple size"
    );
    w2.set_target_triple(placeholder).unwrap();
    let mut out = w2.as_bytes().to_vec();
    let orig_len = u32::from_le_bytes(out[off..off + 4].try_into().unwrap()) as usize;
    assert_eq!(orig_len, body.len(), "body len must match placeholder frame len");
    let mut hdr = [0u8; 16];
    hdr[0..4].copy_from_slice(&(body.len() as u32).to_le_bytes());
    hdr[4] = 4u8; // REC_TAG_META
    hdr[5] = 0u8;
    hdr[6..8].copy_from_slice(&0u16.to_le_bytes());
    let mut cin = Vec::with_capacity(8 + body.len());
    cin.extend_from_slice(&hdr[0..8]);
    cin.extend_from_slice(body);
    hdr[8..16].copy_from_slice(&fnv1a64(&cin).to_le_bytes());
    out[off..off + 16].copy_from_slice(&hdr);
    out[off + 16..off + 16 + body.len()].copy_from_slice(body);
    out
}

#[test]
fn empty_target_triple_emits_no_meta_record_and_is_backward_compatible() {
    let mut plain = CompactRingWriter::new(4096, 0, false).unwrap();
    plain.append_batch(&[sample_event(1)]).unwrap();

    let mut empty_triple = CompactRingWriter::new(4096, 0, false).unwrap();
    empty_triple.set_target_triple("").unwrap();
    empty_triple.append_batch(&[sample_event(1)]).unwrap();

    assert_eq!(plain.as_bytes(), empty_triple.as_bytes());
    let rec = recover_ring(empty_triple.as_bytes()).unwrap();
    assert!(rec.complete);
    assert_eq!(rec.header.target_triple, "");
    assert_eq!(rec.to_request_archive().header.target_triple, "");
}

#[test]
fn oversized_target_triple_rejected_and_256b_round_trips() {
    let mut w = CompactRingWriter::new(4096, 0, false).unwrap();
    assert!(w.set_target_triple("a".repeat(257)).is_err());

    let exact_256 = "b".repeat(256);
    assert!(w.set_target_triple(&exact_256).is_ok());
    w.append_batch(&[sample_event(1)]).unwrap();
    let rec = recover_ring(w.as_bytes()).unwrap();
    assert!(rec.complete);
    assert_eq!(rec.header.target_triple, exact_256);
    assert_eq!(rec.to_request_archive().header.target_triple, exact_256);
}

#[test]
fn clearing_target_triple_does_not_resurrect_stale_meta_on_recovery() {
    let mut w = CompactRingWriter::new(4096, 0, false).unwrap();
    w.set_target_triple("aarch64-apple-darwin").unwrap();
    w.set_target_triple("").unwrap();
    w.append_batch(&[sample_event(1)]).unwrap();
    let rec = recover_ring(w.as_bytes()).unwrap();
    assert!(rec.complete);
    assert_eq!(
        rec.header.target_triple, "",
        "clearing target_triple to empty must not silently recover stale triple"
    );
}

#[test]
fn truncated_corrupt_non_utf8_and_bad_schema_meta_fail_closed() {
    let mut w = CompactRingWriter::new(4096, 0, false).unwrap();
    w.set_target_triple("x86_64-unknown-linux-gnu").unwrap();
    let mut flipped = w.as_bytes().to_vec();
    flipped[RING_DATA_OFFSET + 20] ^= 0x01;
    let rec_flip = recover_ring(&flipped).unwrap();
    assert!(!rec_flip.complete);
    assert!(rec_flip.corrupt_tail_bytes > 0);

    // Valid checksum, invalid UTF-8 inside REC_TAG_META
    let mut raw_utf8 = br#"{"target_triple":"xx"}"#.to_vec();
    raw_utf8[18] = 0xff;
    raw_utf8[19] = 0xfe;
    let utf8_ring = craft_raw_meta_ring(&raw_utf8);
    let rec_utf8 = recover_ring(&utf8_ring).unwrap();
    assert!(!rec_utf8.complete, "non-UTF8 REC_TAG_META must mark ring incomplete");

    // Valid checksum, valid UTF-8, valid JSON, wrong schema (integer instead of string)
    let bad_schema = br#"{"target_triple":1234567890}"#;
    let schema_ring = craft_raw_meta_ring(bad_schema);
    let rec_schema = recover_ring(&schema_ring).unwrap();
    assert!(
        !rec_schema.complete,
        "malformed REC_TAG_META JSON schema must mark ring incomplete"
    );
}

#[test]
fn from_archive_preserves_target_triple_and_keeps_seq_bounds_clean() {
    let hdr = RequestHeader {
        target_triple: "aarch64-unknown-linux-gnu".to_owned(),
        ..RequestHeader::default()
    };
    let mut arch = RequestArchive::new(hdr);
    arch.events = (1..=3).map(sample_event).collect();
    let w = CompactRingWriter::from_archive(&arch, 4096, false).unwrap();
    let rec = recover_ring(w.as_bytes()).unwrap();
    assert!(rec.complete);
    assert_eq!(rec.to_request_archive().header.target_triple, "aarch64-unknown-linux-gnu");
    assert_eq!(rec.events.len(), 3);
    assert_eq!(rec.header.first_seq, 1);
    assert_eq!(rec.header.last_seq, 3);
}
