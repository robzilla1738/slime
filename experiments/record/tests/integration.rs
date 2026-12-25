//! Integration tests verifying recorder integrity, workload parity, and edit-replay verdicts.

use slime_record_spike::recorder::{CapId, EventKind, TaskRing, TraceArchive};
use slime_record_spike::replay::{
    record_failing_order_run, replay_order_patch, PatchVariant, Verdict,
};
use slime_record_spike::workloads::{
    run_jsonl_scanner, run_jsonl_scanner_fast_hash, run_mpmc_pipeline, run_mpmc_pipeline_batched,
    run_particle_sim, run_tcp_echo, Fixtures,
};
use std::env;

#[test]
fn all_four_workloads_preserve_checksums_without_drops_or_wrap() {
    let base = env::temp_dir().join("slime_t04_test_fixtures");
    let mut fixtures = Fixtures::new(&base).expect("create jsonl fixtures");
    let jsonl_fix = Fixtures {
        jsonl_dir: fixtures.jsonl_dir.clone(),
        jsonl_files: fixtures.jsonl_files,
        rings: Vec::new(),
    };

    let tcp_off = run_tcp_echo::<false>(&mut fixtures.rings).expect("tcp off");
    let tcp_on = run_tcp_echo::<true>(&mut fixtures.rings).expect("tcp on");
    assert_eq!(tcp_off.checksum, tcp_on.checksum);
    assert!(tcp_on.ring.events > 0 && tcp_on.ring.bytes > 0);
    assert_eq!(tcp_on.ring.dropped, 0);
    assert!(!tcp_on.ring.wrapped);

    let mpmc_off = run_mpmc_pipeline::<false>(&mut fixtures.rings);
    let mpmc_on = run_mpmc_pipeline::<true>(&mut fixtures.rings);
    assert_eq!(mpmc_off.checksum, mpmc_on.checksum);
    assert!(mpmc_on.ring.events > 0 && mpmc_on.ring.bytes > 0);
    assert_eq!(mpmc_on.ring.dropped, 0);
    assert!(!mpmc_on.ring.wrapped);

    let mpmc_b_off = run_mpmc_pipeline_batched::<false>(&mut fixtures.rings);
    let mpmc_b_on = run_mpmc_pipeline_batched::<true>(&mut fixtures.rings);
    assert_eq!(mpmc_b_off.checksum, mpmc_b_on.checksum);
    assert_eq!(mpmc_b_on.ring.events, 240_000);
    assert_eq!(mpmc_b_on.ring.bytes, 240_000 * 16);
    assert_eq!(mpmc_b_on.ring.dropped, 0);
    assert!(!mpmc_b_on.ring.wrapped);

    let scan_off = run_jsonl_scanner::<false>(&jsonl_fix, &mut fixtures.rings).expect("scan off");
    let scan_on = run_jsonl_scanner::<true>(&jsonl_fix, &mut fixtures.rings).expect("scan on");
    assert_eq!(scan_off.checksum, scan_on.checksum);
    assert_eq!(scan_on.ring.events, 20); // 4 ReadDir + 16 ReadFile
    assert_eq!(scan_on.ring.dropped, 0);
    assert!(!scan_on.ring.wrapped);

    let scan_f_off =
        run_jsonl_scanner_fast_hash::<false>(&jsonl_fix, &mut fixtures.rings).expect("scan fast off");
    let scan_f_on =
        run_jsonl_scanner_fast_hash::<true>(&jsonl_fix, &mut fixtures.rings).expect("scan fast on");
    assert_eq!(scan_f_off.checksum, scan_f_on.checksum);
    assert_eq!(scan_f_on.ring.events, 20);
    assert_eq!(scan_f_on.ring.dropped, 0);
    assert!(!scan_f_on.ring.wrapped);

    let sim_off = run_particle_sim::<false>(&mut fixtures.rings);
    let sim_on = run_particle_sim::<true>(&mut fixtures.rings);
    assert_eq!(sim_off.checksum, sim_on.checksum);
    assert!(sim_on.ring.events > 0 && sim_on.ring.bytes > 0);
    assert_eq!(sim_on.ring.dropped, 0);
    assert!(!sim_on.ring.wrapped);

    fixtures.cleanup();
}

#[test]
fn ring_encodes_bytes_and_detects_wraparound() {
    let mut ring = TaskRing::new(7, 4096);
    ring.record_bytes(11, EventKind::CapCall, CapId::Net, 3, 0xabcd, b"hello world!!");
    let events = ring.decode_all().expect("decode without wrap");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].seq, 11);
    assert_eq!(events[0].task_id, 7);
    assert_eq!(events[0].cap, CapId::Net as u16);
    assert_eq!(events[0].method, 3);
    assert_eq!(events[0].args_hash, 0xabcd);
    assert_eq!(events[0].payload.len(), 2);

    for i in 0..200u64 {
        ring.record_compact(i, EventKind::SyncTick, 0, 1, i, i);
    }
    assert!(ring.stats().wrapped);
    assert!(ring.decode_all().is_err());
}

#[test]
fn differential_edit_replay_distinguishes_all_three_verdicts() {
    let (archive, recorded) = record_failing_order_run();
    assert!(matches!(recorded, Verdict::StillBroken { step: 2, .. }));

    let blob = archive.encode();
    let roundtrip = TraceArchive::decode(&blob).expect("trace decode");
    assert_eq!(archive, roundtrip);

    let still_broken = replay_order_patch(&roundtrip, PatchVariant::StillBrokenPatch);
    assert!(matches!(still_broken, Verdict::StillBroken { step: 2, .. }));

    let fixed = replay_order_patch(&roundtrip, PatchVariant::GenuineFix);
    assert_eq!(fixed, Verdict::Fixed { replayed_events: 9 });

    let diverged = replay_order_patch(&roundtrip, PatchVariant::DivergedExtraCall);
    assert!(matches!(diverged, Verdict::Diverged { step: 2, .. }));
}
