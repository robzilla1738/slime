//! Changing oracle retention must preserve rapid checkpoint outcomes and replay.
use slime_replay::sim::world::{run_store_world, StoreConfig};

#[test]
fn bounded_and_complete_history_agree_on_rapid_checkpoints() {
    for (nodes, seed, period) in [(1, 19021, 4), (3, 721, 13), (5, 6541, 4)] {
        let mut cfg = StoreConfig::new(nodes, seed, None);
        cfg.snapshot_every = period;
        cfg.client_ops = 352;
        cfg.max_virtual_ns = 45_000_000_000;
        let complete = run_store_world(&cfg).expect("complete");
        cfg.bounded_soak_oracle = true;
        let bounded = run_store_world(&cfg).expect("bounded");
        assert!(complete.failure.is_none(), "{seed}: {:?}", complete.failure);
        assert!(bounded.failure.is_none(), "{seed}: {:?}", bounded.failure);
        assert!(complete.write_acks > period * 2);
        assert_eq!(complete.final_ref_kv, bounded.final_ref_kv);
        assert_eq!(complete.transcript_digest, bounded.transcript_digest);
        assert_eq!(
            (complete.write_acks, complete.read_acks),
            (bounded.write_acks, bounded.read_acks)
        );
        assert_eq!(complete.features, bounded.features);
    }
}
