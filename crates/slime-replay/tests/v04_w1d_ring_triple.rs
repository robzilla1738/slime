//! Wave 1D test: verify `SLMRNG01` `target_triple` round-trips cleanly via `REC_TAG_META`,
//! preserves backward compatibility when empty, and populates `to_request_archive().header`.
use slime_replay::{recover_ring, CompactRingWriter, RequestArchive, RequestHeader};

#[test]
fn slmrng01_preserves_target_triple_and_from_archive() {
    let hdr = RequestHeader {
        target_triple: "aarch64-apple-darwin".to_owned(),
        ..RequestHeader::default()
    };
    let archive = RequestArchive::new(hdr);

    let ring = CompactRingWriter::from_archive(&archive, 4096, true).expect("build ring");
    assert_eq!(ring.header().target_triple, "aarch64-apple-darwin");

    let rec = recover_ring(ring.as_bytes()).expect("recover ring");
    assert!(rec.complete);
    assert_eq!(rec.corrupt_tail_bytes, 0);
    assert_eq!(rec.header.target_triple, "aarch64-apple-darwin");
    assert_eq!(rec.to_request_archive().header.target_triple, "aarch64-apple-darwin");

    // Empty target_triple emits no REC_TAG_META frame and stays complete with empty string.
    let plain = CompactRingWriter::new(4096, 0, false).expect("plain ring");
    let rec_plain = recover_ring(plain.as_bytes()).expect("recover plain");
    assert!(rec_plain.complete);
    assert_eq!(rec_plain.header.target_triple, "");
    assert_eq!(rec_plain.to_request_archive().header.target_triple, "");

    // Overlong target_triple (>256 bytes) fails closed.
    let mut bad = CompactRingWriter::new(4096, 0, false).expect("bad ring");
    assert!(bad.set_target_triple("x".repeat(300)).is_err());

    // Clearing a previously set target_triple emits a clearing REC_TAG_META record.
    let mut cleared = CompactRingWriter::new(4096, 0, false).expect("cleared ring");
    cleared.set_target_triple("aarch64-apple-darwin").expect("set triple");
    cleared.set_target_triple("").expect("clear triple");
    let rec_cleared = recover_ring(cleared.as_bytes()).expect("recover cleared");
    assert!(rec_cleared.complete);
    assert_eq!(rec_cleared.header.target_triple, "");
    assert_eq!(rec_cleared.to_request_archive().header.target_triple, "");

    // Tampered REC_TAG_META schema (non-string target_triple) must fail completeness check.
    let mut bytes = ring.as_bytes().to_vec();
    let body = br#"{"target_triple":1234567890}"#;
    let mut rhdr = [0u8; 16];
    rhdr[0..4].copy_from_slice(&(body.len() as u32).to_le_bytes());
    rhdr[4] = 4u8; // REC_TAG_META
    let mut csum_in = Vec::with_capacity(8 + body.len());
    csum_in.extend_from_slice(&rhdr[0..8]);
    csum_in.extend_from_slice(body);
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in &csum_in {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    rhdr[8..16].copy_from_slice(&h.to_le_bytes());
    let off = slime_replay::RING_DATA_OFFSET;
    bytes[off..off + 16].copy_from_slice(&rhdr);
    bytes[off + 16..off + 16 + body.len()].copy_from_slice(body);
    let rec_bad_meta = recover_ring(&bytes).expect("recover bad meta");
    assert!(!rec_bad_meta.complete, "invalid REC_TAG_META schema must clear complete");
    assert!(rec_bad_meta.corrupt_tail_bytes > 0);
}
