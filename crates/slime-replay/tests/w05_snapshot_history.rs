//! Exact transcript controls for frequent snapshot turnover on multiple quorum sizes.
use slime_replay::sim::world::{run_store_world, StoreConfig};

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
