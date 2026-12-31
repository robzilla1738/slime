//! Exact transcript controls for frequent snapshot turnover on multiple quorum sizes.
use slime_replay::sim::world::{run_store_world, StoreConfig};

#[test]
fn every_wire_tail_matches_bytewise_checksums_and_transcripts() {
    use slime_replay::sim::world::{fnv1a_u32, WorldDigest};
    let input: Vec<u8> = (0..1024u32).map(|n| (n * 173) as u8).collect();
    let mut expected = WorldDigest::new();
    let mut actual = expected;
    for n in 0..=input.len() {
        let bytes = &input[..n];
        let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        assert_eq!(fnv1a_u32(bytes), (hash ^ (hash >> 32)) as u32);
        let tag = n as u32;
        expected.record_u64(tag, n as u64);
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            expected.record_u64(0, u64::from_le_bytes(word));
        }
        actual.record_bytes(tag, bytes);
        assert_eq!(actual.value(), expected.value(), "prefix {n}");
    }
}

#[test]
fn snapshot_turnover_preserves_acknowledgements_and_transcripts() {
    let mut observed = Vec::new();
    for (nodes, period) in [(1, 1), (3, 3), (5, 11)] {
        let mut cfg = StoreConfig::new(nodes, 3981, None);
        cfg.max_virtual_ns = 180_000_000_000;
        cfg.client_ops = 1200;
        cfg.client_interval_ns = 100_000_000;
        cfg.snapshot_every = period;
        let out = run_store_world(&cfg).expect("replicated store");
        assert_eq!(out.failure, None);
        observed.push((nodes, out.write_acks, out.read_acks, out.transcript_digest));
    }
    assert_eq!(
        observed,
        [
            (1, 337, 378, 17_939_284_834_859_871_766),
            (3, 17, 333, 17_676_104_524_409_304_127),
            (5, 66, 319, 1_200_653_660_755_542_057),
        ]
    );
}
