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
}
