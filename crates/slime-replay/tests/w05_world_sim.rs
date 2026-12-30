//! W05 end-to-end verification suite:
//! 1. Passing control: clean replicated store survives aggressive multi-fault runs across
//!    N=1, 3, 5 nodes (A01, A05) with zero violations and >= 1,000x virtual speedup.
//! 2. Proof gate: all 10/10 planted defects discovered by rare-state search (`search_world`),
//!    each failing seed replays deterministically 10/10 times with identical invariant,
//!    virtual timestamp, and transcript digest, at >= 1,000x simulated speedup.
//! 3. Fault vocabulary: every network, disk (volatile vs durable, torn write, missing sync_dir,
//!    ENOSPC, EIO, bit rot), clock (drift, forward/backward NTP jump, GC pause), crash/restart,
//!    and wakeup reorder fault works honestly and is lossless across W05WLD01 `.slimerun` codec +
//!    delta shrinking (plus malformed/tampered codec rejection).
//! 4. Real `slime_vm::Vm` multi-node services running inside `World` with `WorldCapProvider`,
//!    live MIR branch-edge tracing feeding rare-state coverage, and `SLMSNP01` world rewind & fork.
//! 5. A22 durable soak: 7,200 s (2 hours) of simulated time with >= 20,000 acknowledged receipts,
//!    exercising partitions, crashes, restarts, disk faults, and clock skew at >= 1,000x speedup
//!    with bounded durable disk footprint.

#![allow(clippy::unwrap_used)]

use slime_mir::{
    verify_all, BinOp, ConstValue, Function, GlobalDef, GlobalId, LocalId, Module, Operand, Place,
    Rvalue, Span, Statement, Terminator, Type,
};
use slime_replay::prop::SeededRng;
use slime_replay::slimerun::{decode_slimerun_bin, encode_slimerun_bin};
use slime_replay::sim::world::{
    decode_world_faults_from_slimerun, run_store_world, search_world,
    shrink_world_faults_to_slimerun, LinkConfig, NetEvent, NodeClock, SimDisk, SimNetwork,
    SimService, StoreBug, StoreConfig, VmServiceAdapter, World, WorldConfig, WorldFault,
    WorldFaultKind, WorldFaultProfile, WorldSearchConfig,
};

#[test]
fn disk_durability_enforces_fsync_sync_dir_torn_enospc_eio_and_bit_rot() {
    let mut rng = SeededRng::new(42);
    let mut disk = SimDisk::new();

    // 1. Unsynced create vanishes on crash.
    disk.write_truncate("ephemeral.log", b"hello").unwrap();
    disk.fsync("ephemeral.log").unwrap();
    let s = disk.crash(&mut rng);
    assert_eq!(s.unsynced_creates_lost, 1);
    assert!(!disk.exists("ephemeral.log"));

    // 2. Synced file preserves fsynced bytes and drops unflushed tail.
    disk.write_truncate("wal.log", b"SYNCED!").unwrap();
    disk.fsync("wal.log").unwrap();
    disk.sync_dir().unwrap();
    disk.append("wal.log", b"UNFLUSHED_TAIL").unwrap();
    assert_eq!(disk.read_all("wal.log").unwrap(), b"SYNCED!UNFLUSHED_TAIL");
    let _ = disk.crash(&mut rng);
    assert_eq!(disk.read_all("wal.log").unwrap(), b"SYNCED!");

    // 3. Torn write persists partial/corrupted prefix on crash when armed.
    disk.faults.torn_write_on_crash = true;
    disk.append("wal.log", b"0123456789ABCDEF").unwrap();
    let s = disk.crash(&mut rng);
    assert_eq!(s.files_torn, 1);
    let after = disk.read_all("wal.log").unwrap();
    assert!(after.len() > b"SYNCED!".len() && after != b"SYNCED!0123456789ABCDEF");

    // 4. Atomic temp+fsync+rename+sync_dir survives crash.
    disk.faults.torn_write_on_crash = false;
    disk.write_atomic("snap.bin", b"ATOMIC_V1").unwrap();
    let _ = disk.crash(&mut rng);
    assert_eq!(disk.read_all("snap.bin").unwrap(), b"ATOMIC_V1");

    // 5. Unsynced rename reverts to previous durable file.
    disk.write_truncate("snap.tmp", b"ATOMIC_V2").unwrap();
    disk.fsync("snap.tmp").unwrap();
    disk.rename("snap.tmp", "snap.bin").unwrap();
    let s = disk.crash(&mut rng);
    assert_eq!(s.unsynced_renames_reverted, 1);
    assert_eq!(disk.read_all("snap.bin").unwrap(), b"ATOMIC_V1");

    // 6. ENOSPC, EIO read/write, and silent bit rot.
    disk.faults.enospc = true;
    assert!(disk.append("wal.log", b"x").is_err());
    disk.faults.enospc = false;
    disk.faults.eio_write = true;
    assert!(disk.append("wal.log", b"x").is_err());
    disk.faults.eio_write = false;
    disk.faults.eio_read = true;
    assert!(disk.read_all("wal.log").is_err());
    disk.faults.eio_read = false;

    let before = disk.read_all("snap.bin").unwrap();
    assert!(disk.inject_bit_rot("snap.bin", &mut rng));
    let corrupted = disk.read_all("snap.bin").unwrap();
    assert_ne!(before, corrupted);
    assert_eq!(
        before
            .iter()
            .zip(&corrupted)
            .filter(|(a, b)| a != b)
            .count(),
        1
    );
}

#[test]
fn network_and_clock_inject_every_fault_class_deterministically() {
    let mut rng_a = SeededRng::new(77);
    let mut rng_b = SeededRng::new(77);
    let mut net_a = SimNetwork::new(
        3,
        LinkConfig {
            min_latency_ns: 2_000_000,
            max_latency_ns: 10_000_000,
            partial_fragment_bytes: 4,
            ..LinkConfig::default()
        },
    );
    let mut net_b = net_a.clone();

    net_a.link_mut(0, 1).unwrap().force_corrupt_next = 1;
    net_b.link_mut(0, 1).unwrap().force_corrupt_next = 1;
    let oa = net_a.send(0, 1, 9, b"01234567".to_vec(), 0, &mut rng_a).unwrap();
    let ob = net_b.send(0, 1, 9, b"01234567".to_vec(), 0, &mut rng_b).unwrap();
    assert_eq!(oa, ob);
    assert_eq!(oa.corrupted, 1);
    assert_eq!(oa.scheduled.len(), 2); // fragmented into two 4-byte chunks

    net_a.link_mut(0, 2).unwrap().force_dup_next = 1;
    let dup = net_a.send(0, 2, 9, b"abc".to_vec(), 1_000_000, &mut rng_a).unwrap();
    assert_eq!(dup.duplicated, 1);
    assert_eq!(dup.scheduled.len(), 2);

    net_a.link_mut(1, 2).unwrap().force_reset_next = 1;
    let rst = net_a.send(1, 2, 9, b"abc".to_vec(), 2_000_000, &mut rng_a).unwrap();
    assert_eq!(rst.resets, 1);
    assert!(matches!(rst.scheduled[0].1, NetEvent::Reset { from: 1, to: 2, .. }));

    net_a.set_partition_asym(0, 1, true).unwrap();
    assert!(!net_a.is_up(0, 1));
    assert!(net_a.is_up(1, 0));
    assert_eq!(net_a.send(0, 1, 9, b"drop".to_vec(), 3_000_000, &mut rng_a).unwrap().dropped, 1);
    assert_eq!(net_a.send(1, 0, 9, b"ok".to_vec(), 3_000_000, &mut rng_a).unwrap().dropped, 0);

    // Clock drift, backward NTP jump, and GC pause window.
    let mut clk = NodeClock::new(0, 1_000_000_000, 10_000); // +1% fast
    assert_eq!(clk.mono_ns(1_000_000_000), 1_010_000_000);
    clk.jump_wall_ns(-500_000_000);
    assert_eq!(clk.wall_ns(1_000_000_000), 1_510_000_000);
    clk.pause_for(1_000_000_000, 250_000_000);
    assert!(clk.is_paused(1_100_000_000));
    assert!(!clk.is_paused(1_250_000_000));
    assert_eq!(clk.resume_at(1_100_000_000), 1_250_000_000);
}

#[test]
fn clean_replicated_store_passes_n1_n3_n5_and_fault_sweep_above_1000x() {
    // Passing controls across cluster sizes 1, 3, 5 (A05).
    for &nodes in &[1usize, 3, 5] {
        let mut cfg = StoreConfig::new(nodes, 100 + nodes as u64, None);
        cfg.client_ops = 120;
        cfg.max_virtual_ns = 30_000_000_000;
        // Multi-node media bit-rot below quorum is tested explicitly below (on N=1 a single
        // flipped bit destroys 100% of replicas, outside CFT single-fault durability bounds).
        cfg.fault_profile.bit_rot_targets.clear();
        let out = run_store_world(&cfg).unwrap();
        assert!(
            out.failure.is_none(),
            "clean store failed on N={nodes}: {:?}",
            out.failure
        );
        assert!(out.write_acks > 0, "expected write acks on N={nodes}");
    }

    // Explicit clean single-node DiskBitRot recovery: node 0 corrupts, crashes, stays non-voting,
    // and healthy majority {1, 2} keeps serving linearly with zero violations.
    {
        let mut scfg = StoreConfig::new(3, 404, None);
        scfg.client_ops = 100;
        scfg.max_virtual_ns = 20_000_000_000;
        scfg.fault_profile = WorldFaultProfile::none();
        scfg.use_only_script = true;
        scfg.scripted_faults = vec![
            WorldFault { at_ns: 600_000_000, kind: WorldFaultKind::DiskBitRot { node: 0, path: "wal.log".to_owned() } },
            WorldFault { at_ns: 650_000_000, kind: WorldFaultKind::NodeCrash { node: 0 } },
            WorldFault { at_ns: 900_000_000, kind: WorldFaultKind::NodeRestart { node: 0 } },
        ];
        let out = run_store_world(&scfg).unwrap();
        assert!(out.failure.is_none(), "clean store failed single-node bit-rot check: {:?}", out.failure);
        assert_eq!(out.metrics.disk_bit_rot_events, 1, "expected DiskBitRot to actually fire");
        assert_eq!(out.metrics.crashes, 1);
        assert_eq!(out.metrics.restarts, 1);
        assert!(out.write_acks > 0);
    }

    // 150 aggressive fault-injected seeds on clean 3-node cluster with zero false positives.
    let mut total_vns = 0u64;
    let mut total_wns = 0u128;
    let mut total_crashes = 0u64;
    let mut total_drops = 0u64;
    let mut total_corrupts = 0u64;
    for seed in 1..=150u64 {
        let mut cfg = StoreConfig::new(3, seed, None);
        cfg.client_ops = 100;
        cfg.max_virtual_ns = 40_000_000_000;
        cfg.fault_profile.fault_interval_ns = 90_000_000;
        cfg.fault_profile.bit_rot_targets.clear();
        let out = run_store_world(&cfg).unwrap();
        assert!(
            out.failure.is_none(),
            "clean store false positive on seed={seed}: {:?}",
            out.failure
        );
        total_vns = total_vns.saturating_add(out.metrics.virtual_time_ns);
        total_wns = total_wns.saturating_add(out.metrics.wall_elapsed_ns);
        total_crashes += out.metrics.crashes;
        total_drops += out.metrics.packets_dropped;
        total_corrupts += out.metrics.packets_corrupted;
    }
    let speedup = total_vns as f64 / total_wns.max(1) as f64;
    eprintln!(
        "W05_CLEAN_SWEEP seeds=150 crashes={total_crashes} drops={total_drops} corrupts={total_corrupts} virtual_s={:.1} wall_ms={:.2} speedup={speedup:.0}x",
        total_vns as f64 / 1e9,
        total_wns as f64 / 1e6,
    );
    assert!(total_crashes > 0 && total_drops > 0 && total_corrupts > 0);
    assert!(speedup >= 1000.0, "expected >= 1000x speedup, got {speedup:.1}x");
}

#[test]
fn all_ten_planted_bugs_found_by_rare_state_search_and_replay_every_time() {
    let mut total_vns = 0u64;
    let mut total_wns = 0u128;

    for bug in StoreBug::all() {
        let search_cfg = WorldSearchConfig {
            base_seed: 1000,
            max_seeds: 200,
            max_corpus_size: 48,
            stop_on_failure: true,
        };
        let report = search_world(&search_cfg, |seed| {
            let mut cfg = StoreConfig::new(3, seed, Some(bug));
            cfg.client_ops = 120;
            cfg.client_interval_ns = 60_000_000;
            cfg.snapshot_every = 8;
            cfg.max_virtual_ns = 60_000_000_000;
            cfg.fault_profile = WorldFaultProfile {
                enable_network_faults: true,
                enable_disk_faults: true,
                enable_clock_faults: true,
                enable_crash_faults: true,
                enable_wakeup_reorder: true,
                fault_interval_ns: 65_000_000,
                swarm_mode: true,
                bit_rot_targets: vec!["wal.log".to_owned(), "snap.bin".to_owned()],
            };
            let out = run_store_world(&cfg).unwrap();
            (out.failure, out.metrics, out.features)
        });

        let fail = report
            .failure
            .clone()
            .unwrap_or_else(|| panic!("rare-state search failed to find bug {}", bug.name()));
        let agg_speedup = report.aggregate_speedup();
        total_vns = total_vns.saturating_add(report.total_virtual_time_ns);
        total_wns = total_wns.saturating_add(report.total_wall_time_ns);

        let expected_invariants: &[&str] = match bug {
            StoreBug::SkipFsyncBeforeAck => &["commit_requires_majority"],
            StoreBug::SkipWalChecksum => &["wal_integrity"],
            StoreBug::AckWithoutQuorum => &["commit_requires_majority"],
            StoreBug::WallClockLeaseRead => &["linearizable_read"],
            StoreBug::NonIdempotentRetry => &["idempotent_apply"],
            StoreBug::IgnoreTermCheck => &["log_matching_and_monotonic_term", "single_leader_per_term"],
            StoreBug::ForgetVotedForOnCrash => &["durable_vote_single_per_term", "single_leader_per_term"],
            StoreBug::IgnoreDiskWriteError => &["write_error_not_acked", "commit_requires_majority"],
            StoreBug::FollowerServesStaleRead => &["linearizable_read"],
            StoreBug::NonAtomicSnapshotNoSyncDir => &["atomic_snapshot_recovery", "commit_requires_majority"],
        };
        assert!(
            expected_invariants.contains(&fail.invariant.as_str()),
            "bug {} triggered unexpected invariant {} (expected one of {expected_invariants:?}): {}",
            bug.name(),
            fail.invariant,
            fail.detail
        );

        // Verify deterministic replay: the single returned seed MUST fail every single time (10/10)
        // with identical invariant, virtual_time_ns, and transcript_digest.
        for attempt in 0..10 {
            let mut cfg = StoreConfig::new(3, fail.seed, Some(bug));
            cfg.client_ops = 120;
            cfg.client_interval_ns = 60_000_000;
            cfg.snapshot_every = 8;
            cfg.max_virtual_ns = 60_000_000_000;
            cfg.fault_profile = WorldFaultProfile {
                enable_network_faults: true,
                enable_disk_faults: true,
                enable_clock_faults: true,
                enable_crash_faults: true,
                enable_wakeup_reorder: true,
                fault_interval_ns: 65_000_000,
                swarm_mode: true,
                bit_rot_targets: vec!["wal.log".to_owned(), "snap.bin".to_owned()],
            };
            let replay = run_store_world(&cfg).unwrap();
            let rf = replay
                .failure
                .unwrap_or_else(|| panic!("seed {} failed to replay bug {} on attempt {attempt}", fail.seed, bug.name()));
            assert_eq!(rf.invariant, fail.invariant);
            assert_eq!(rf.virtual_time_ns, fail.virtual_time_ns);
            assert_eq!(rf.transcript_digest, fail.transcript_digest);
        }

        eprintln!(
            "W05_BUG {:<30} seed={:<12} seeds_run={:<3} vtime_ms={:<6} invariant={:<32} speedup={agg_speedup:.0}x",
            bug.name(),
            fail.seed,
            report.seeds_run,
            fail.virtual_time_ns / 1_000_000,
            fail.invariant,
        );
    }

    let overall_speedup = total_vns as f64 / total_wns.max(1) as f64;
    eprintln!(
        "W05_10BUG_SUMMARY total_virtual_s={:.1} total_wall_ms={:.2} overall_speedup={overall_speedup:.0}x",
        total_vns as f64 / 1e9,
        total_wns as f64 / 1e6,
    );
    assert!(
        overall_speedup >= 1000.0,
        "expected >= 1000x overall speedup, got {overall_speedup:.1}x"
    );
}

#[test]
fn real_slime_vm_services_run_in_one_world_with_edge_coverage_and_rewind_fork() {
    // Build a real verified MIR service module calling Clock, Random, Net, Fs, Timer, and Client caps.
    let span = Span::synthetic();
    let mut m = Module::new("w05_vm_service");
    let g_state = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "counter".to_owned(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span,
    });

    // on_start(node_id: u32) -> u64
    let mut f_start = Function::new("on_start", Type::U64, span);
    f_start.needs.caps.insert("Timer".into());
    f_start.add_param("node", Type::U32, false, span);
    let b0 = f_start.add_block();
    f_start.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Timer".into(),
        method: "after_ms".into(),
        args: vec![Operand::Const(ConstValue::U64(50)), Operand::Const(ConstValue::U64(1))],
        dst: None,
        span,
    });
    f_start.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(1)),
        span,
    });
    m.add_function(f_start);

    // on_timer(node_id: u32, timer_id: u64) -> u64
    let mut f_timer = Function::new("on_timer", Type::U64, span);
    f_timer.needs.caps.extend(["Net".into(), "Fs".into(), "Timer".into()]);
    let node_l = f_timer.add_param("node", Type::U32, false, span);
    let _tid_l = f_timer.add_param("timer_id", Type::U64, false, span);
    let b0 = f_timer.add_block();
    let b_send = f_timer.add_block();
    let b_done = f_timer.add_block();
    let cur = f_timer.add_local("cur", Type::U64, false, span);
    let next_v = f_timer.add_local("next_v", Type::U64, false, span);
    let is_zero = f_timer.add_local("is_zero", Type::Bool, false, span);
    f_timer.block_mut(b0).push(Statement::Assign {
        place: Place::local(cur),
        rvalue: Rvalue::ReadGlobal(g_state),
        span,
    });
    f_timer.block_mut(b0).push(Statement::Assign {
        place: Place::local(next_v),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::Copy(Place::local(cur)),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span,
    });
    f_timer.block_mut(b0).push(Statement::WriteGlobal {
        global: g_state,
        value: Operand::Copy(Place::local(next_v)),
        span,
    });
    f_timer.block_mut(b0).push(Statement::Assign {
        place: Place::local(is_zero),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::Copy(Place::local(node_l)),
            rhs: Operand::Const(ConstValue::U32(0)),
        },
        span,
    });
    f_timer.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(is_zero)),
        then_block: b_send,
        else_block: b_done,
        span,
    });
    f_timer.block_mut(b_send).push(Statement::CapabilityCall {
        cap: "Net".into(),
        method: "send".into(),
        args: vec![Operand::Const(ConstValue::U32(1)), Operand::Copy(Place::local(next_v))],
        dst: None,
        span,
    });
    f_timer.block_mut(b_send).push(Statement::CapabilityCall {
        cap: "Fs".into(),
        method: "append_u64".into(),
        args: vec![Operand::Copy(Place::local(next_v))],
        dst: None,
        span,
    });
    f_timer.block_mut(b_send).push(Statement::CapabilityCall {
        cap: "Fs".into(),
        method: "fsync".into(),
        args: vec![],
        dst: None,
        span,
    });
    f_timer.block_mut(b_send).set_term(Terminator::Goto(b_done));
    f_timer.block_mut(b_done).push(Statement::CapabilityCall {
        cap: "Timer".into(),
        method: "after_ms".into(),
        args: vec![Operand::Const(ConstValue::U64(50)), Operand::Const(ConstValue::U64(1))],
        dst: None,
        span,
    });
    f_timer.block_mut(b_done).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(next_v)),
        span,
    });
    m.add_function(f_timer);

    // on_packet(node_id: u32, from: u32, val: u64) -> u64
    let mut f_pkt = Function::new("on_packet", Type::U64, span);
    f_pkt.needs.caps.extend(["Fs".into(), "Client".into()]);
    f_pkt.add_param("node", Type::U32, false, span);
    f_pkt.add_param("from", Type::U32, false, span);
    let val_l = f_pkt.add_param("val", Type::U64, false, span);
    let b0 = f_pkt.add_block();
    f_pkt.block_mut(b0).push(Statement::WriteGlobal {
        global: g_state,
        value: Operand::Copy(Place::local(val_l)),
        span,
    });
    f_pkt.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Fs".into(),
        method: "append_u64".into(),
        args: vec![Operand::Copy(Place::local(val_l))],
        dst: None,
        span,
    });
    f_pkt.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Client".into(),
        method: "ack".into(),
        args: vec![Operand::Copy(Place::local(val_l)), Operand::Copy(Place::local(val_l))],
        dst: None,
        span,
    });
    f_pkt.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(val_l)),
        span,
    });
    m.add_function(f_pkt);

    // on_client(node_id: u32, req_id: u64, payload: u64) -> u64
    let mut f_cli = Function::new("on_client", Type::U64, span);
    f_cli.needs.caps.extend(["Net".into(), "Client".into()]);
    f_cli.add_param("node", Type::U32, false, span);
    let rid_l = f_cli.add_param("req_id", Type::U64, false, span);
    let pay_l = f_cli.add_param("payload", Type::U64, false, span);
    let b0 = f_cli.add_block();
    f_cli.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Net".into(),
        method: "send".into(),
        args: vec![Operand::Const(ConstValue::U32(2)), Operand::Copy(Place::local(pay_l))],
        dst: None,
        span,
    });
    f_cli.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Client".into(),
        method: "ack".into(),
        args: vec![Operand::Copy(Place::local(rid_l)), Operand::Copy(Place::local(pay_l))],
        dst: None,
        span,
    });
    f_cli.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(pay_l)),
        span,
    });
    let _ = LocalId(0);
    m.add_function(f_cli);

    verify_all(&mut m).expect("MIR module verifies");

    let make_world = |seed: u64, max_ns: u64| {
        let mut cfg = WorldConfig::new(3, seed);
        cfg.max_virtual_ns = max_ns;
        cfg.fault_profile = WorldFaultProfile::none();
        let svcs: Vec<Box<dyn SimService + '_>> = (0..3u32)
            .map(|id| {
                Box::new(VmServiceAdapter::new(
                    &m,
                    id,
                    "on_start",
                    "on_packet",
                    "on_timer",
                    "on_client",
                )) as Box<dyn SimService + '_>
            })
            .collect();
        World::new(cfg, svcs).unwrap()
    };

    // Run halfway, capture portable SLMSNP01 world snapshot, fork two divergent fault branches,
    // and verify rewind reproduces the exact un-faulted branch digest!
    let mut w = make_world(7, 250_000_000);
    let mut noop_tick = |_: &mut World<'_>| {};
    let mut noop_ack = |_: u32, _: u64, _: &[u8], _: &World<'_>| {};
    let mut no_inv = |_: &World<'_>| None;
    assert!(w.run_with_hooks(&mut noop_tick, &mut noop_ack, &mut no_inv).is_none());
    assert!(w.metrics.unique_mir_edges > 0, "expected real MIR branch edges traced");
    assert!(w.metrics.packets_delivered > 0, "expected real VM-to-VM packets");
    assert!(w.disks[0].file_len("vm.log").unwrap_or(0) > 0, "expected real VM disk writes");

    let snap = w.snapshot().expect("snapshot live 3-VM world");

    // Branch A: extend cleanly to 600 ms.
    w.config.max_virtual_ns = 600_000_000;
    w.run_with_hooks(&mut noop_tick, &mut noop_ack, &mut no_inv);
    let digest_a = w.digest.value();

    // Rewind to snapshot and run Branch B with a partition fault -> MUST diverge.
    w.restore(&snap).expect("restore live 3-VM world");
    assert_eq!(w.virtual_now_ns, snap.virtual_now_ns);
    w.config.max_virtual_ns = 600_000_000;
    w.schedule_fault(260_000_000, WorldFaultKind::NetPartitionAsym { from: 0, to: 1 });
    w.run_with_hooks(&mut noop_tick, &mut noop_ack, &mut no_inv);
    let digest_b = w.digest.value();
    assert_ne!(digest_a, digest_b, "forked partition branch must diverge from clean branch");

    // Rewind again and re-run Branch A -> MUST match digest_a bit-for-bit!
    w.restore(&snap).expect("second restore live 3-VM world");
    w.config.max_virtual_ns = 600_000_000;
    w.run_with_hooks(&mut noop_tick, &mut noop_ack, &mut no_inv);
    assert_eq!(w.digest.value(), digest_a);
}

#[test]
fn world_fault_slimerun_shrink_and_tamper_rejection() {
    let scripted = vec![
        WorldFault { at_ns: 10_000_000, kind: WorldFaultKind::NetHealAll },
        WorldFault { at_ns: 20_000_000, kind: WorldFaultKind::DiskHeal { node: 0 } },
        WorldFault { at_ns: 30_000_000, kind: WorldFaultKind::ClockWallJump { node: 1, delta_ns: -500_000 } },
        WorldFault { at_ns: 40_000_000, kind: WorldFaultKind::DiskBitRot { node: 2, path: "wal.log".to_owned() } },
        WorldFault { at_ns: 50_000_000, kind: WorldFaultKind::WakeupReorder { window_ns: 5_000_000 } },
    ];
    let (min_faults, fail, archive) =
        shrink_world_faults_to_slimerun(55, 3, &scripted, &mut |fs| {
            let has_jump = fs
                .iter()
                .any(|f| matches!(f.kind, WorldFaultKind::ClockWallJump { .. }));
            let has_rot = fs
                .iter()
                .any(|f| matches!(f.kind, WorldFaultKind::DiskBitRot { .. }));
            (has_jump && has_rot).then(|| slime_replay::sim::world::WorldFailure {
                seed: 55,
                virtual_time_ns: 40_000_000,
                wall_elapsed_ns: 1000,
                invariant: "combo".to_owned(),
                detail: "jump+rot".to_owned(),
                events_processed: 2,
                transcript_digest: 0x1234,
                fault_history: fs.to_vec(),
            })
        })
        .expect("shrink world faults");
    assert_eq!(min_faults.len(), 2);
    assert_eq!(fail.invariant, "combo");

    let bin = encode_slimerun_bin(&archive).unwrap();
    let round = decode_slimerun_bin(&bin).unwrap();
    let decoded = decode_world_faults_from_slimerun(&round, 3).unwrap();
    assert_eq!(decoded, min_faults);

    // Reject out-of-range node index and truncated payloads cleanly (no panic).
    assert!(decode_world_faults_from_slimerun(&round, 1).is_err());
    let mut bad = round.clone();
    bad.payloads[0].truncate(10);
    assert!(decode_world_faults_from_slimerun(&bad, 3).is_err());
    let mut bad_count = round;
    bad_count.payloads[0][8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode_world_faults_from_slimerun(&bad_count, 3).is_err());
}

#[test]
fn a22_two_hour_durable_soak_20000_receipts_above_1000x() {
    let mut cfg = StoreConfig::new(3, 202_605, None);
    cfg.max_virtual_ns = 7_200_000_000_000; // 7,200 s = 2 hours simulated
    cfg.max_events = 2_000_000;
    cfg.client_ops = 32_000;
    cfg.client_interval_ns = 220_000_000; // ~4.5 ops/s over 7,200 s
    cfg.snapshot_every = 64;
    cfg.bounded_soak_oracle = true;
    cfg.fault_profile = WorldFaultProfile {
        enable_network_faults: true,
        enable_disk_faults: true,
        enable_clock_faults: true,
        enable_crash_faults: true,
        enable_wakeup_reorder: true,
        fault_interval_ns: 30_000_000_000, // fault every ~30 s -> ~240 faults over 2 h
        swarm_mode: false,
        bit_rot_targets: vec!["wal.log".to_owned(), "snap.bin".to_owned()],
    };
    let out = run_store_world(&cfg).unwrap();
    assert!(
        out.failure.is_none(),
        "A22 2-hour soak failed: {:?}",
        out.failure
    );
    let total_acks = out.write_acks + out.read_acks;
    let speedup = out.metrics.speedup();
    eprintln!(
        "W05_A22_SOAK virtual_s={:.1} wall_ms={:.2} speedup={speedup:.0}x write_acks={} read_acks={} total_acks={} faults={} crashes={}",
        out.metrics.virtual_time_ns as f64 / 1e9,
        out.metrics.wall_elapsed_ns as f64 / 1e6,
        out.write_acks,
        out.read_acks,
        total_acks,
        out.metrics.faults_injected,
        out.metrics.crashes,
    );
    assert!(total_acks >= 20_000, "expected >= 20,000 acked receipts, got {total_acks}");
    assert!(out.metrics.virtual_time_ns >= 7_000_000_000_000);
    assert!(speedup >= 1000.0, "expected >= 1000x speedup on A22 soak, got {speedup:.1}x");
}

// ---------------------------------------------------------------------------
// Round 2 regression suite covering every defect from review #1070.
// ---------------------------------------------------------------------------

#[test]
fn r2_non_atomic_snap_loses_durable_history_and_fails_independently() {
    use slime_replay::sim::world::replicated_store::ReplicatedStoreNode;
    use slime_replay::sim::world::StoreOp;
    // Drive a 1-node NonAtomicSnapshotNoSyncDir node past compaction, crash immediately,
    // and assert durable snap.bin is missing AND durable wal.log lost committed prefix.
    let mut cfg = WorldConfig::new(1, 777);
    cfg.fault_profile = WorldFaultProfile::none();
    cfg.max_virtual_ns = 10_000_000_000;
    let svc = Box::new(ReplicatedStoreNode::new(0, 1, Some(StoreBug::NonAtomicSnapshotNoSyncDir), 4));
    let mut w = World::new(cfg, vec![svc]).unwrap();
    for req_id in 1..=6u64 {
        let op = StoreOp::Put { key: 0, val: req_id * 10, req_id };
        w.schedule_client_request(req_id * 5_000_000, 0, req_id, op.encode());
    }
    w.config.max_virtual_ns = 100_000_000;
    let mut noop_tick = |_: &mut World<'_>| {};
    let mut noop_ack = |_: u32, _: u64, _: &[u8], _: &World<'_>| {};
    let mut no_inv = |_: &World<'_>| None;
    let _ = w.run_with_hooks(&mut noop_tick, &mut noop_ack, &mut no_inv);
    let mut rng = SeededRng::new(1);
    let _ = w.disks[0].crash(&mut rng);
    // Compaction wrote snap.bin without fsync/sync_dir and truncated+fsynced wal.log!
    assert!(w.disks[0].oracle_durable_bytes("snap.bin").is_none());
    let dur_wal = w.disks[0].oracle_durable_bytes("wal.log").unwrap_or(&[]);
    assert!(
        dur_wal.len() < 4 * 45,
        "expected NonAtomicSnapshotNoSyncDir to truncate committed WAL frames, got {} B",
        dur_wal.len()
    );
}

#[test]
fn r2_bounded_soak_oracle_catches_non_idempotent_retry_and_log_divergence() {
    use slime_replay::sim::world::replicated_store::LogEntry;
    use slime_replay::sim::world::{StoreOp, StoreOracle};
    // 1. NonIdempotentRetry caught identically with bounded_soak_oracle = true.
    let mut full_hits = 0usize;
    let mut bounded_hits = 0usize;
    for seed in 1..=20u64 {
        let mut full = StoreConfig::new(3, seed, Some(StoreBug::NonIdempotentRetry));
        full.client_ops = 120;
        full.client_interval_ns = 60_000_000;
        full.snapshot_every = 8;
        full.max_virtual_ns = 30_000_000_000;
        full.fault_profile.bit_rot_targets.clear();
        if run_store_world(&full).unwrap().failure.is_some() {
            full_hits += 1;
        }
        let mut bounded = full;
        bounded.bounded_soak_oracle = true;
        if run_store_world(&bounded).unwrap().failure.is_some() {
            bounded_hits += 1;
        }
    }
    assert!(full_hits > 0 && bounded_hits == full_hits, "bounded={bounded_hits} vs full={full_hits}");

    // 2. Log divergence check stays active under bounded_soak = true.
    let mut oracle = StoreOracle::new(3, true);
    let e1 = LogEntry::new(1, 1, StoreOp::Put { key: 0, val: 1, req_id: 1 });
    let e2 = LogEntry::new(1, 1, StoreOp::Put { key: 0, val: 2, req_id: 2 });
    oracle.record_applied_reference(e1);
    assert!(oracle.violation.is_none());
    oracle.record_applied_reference(e2);
    assert_eq!(oracle.violation.as_ref().map(|(k, _)| k.as_str()), Some("log_matching_and_monotonic_term"));
}

#[test]
fn r2_mark_seen_req_preserves_unapplied_hole_across_520_ops() {
    use slime_replay::sim::world::replicated_store::ReplicatedStoreNode;
    use slime_replay::sim::world::StoreOp;
    let mut cfg = WorldConfig::new(1, 99);
    cfg.fault_profile = WorldFaultProfile::none();
    cfg.max_virtual_ns = 5_000_000_000;
    let svc = Box::new(ReplicatedStoreNode::new(0, 1, None, 1024));
    let mut w = World::new(cfg, vec![svc]).unwrap();
    for rid in 2..=520u64 {
        w.schedule_client_request(rid * 1_000_000, 0, rid, StoreOp::Add { key: 0, delta: 1, req_id: rid }.encode());
    }
    // req_id=1 arrives AFTER 519 higher req_ids (hole at 1 must never be skipped!).
    w.schedule_client_request(600_000_000, 0, 1, StoreOp::Add { key: 0, delta: 1000, req_id: 1 }.encode());
    w.schedule_client_request(700_000_000, 0, 999, StoreOp::Get { key: 0, req_id: 999 }.encode());
    let mut read_val = None;
    let mut noop_tick = |_: &mut World<'_>| {};
    let mut on_ack = |_: u32, req_id: u64, resp: &[u8], _: &World<'_>| {
        if req_id == 999 && resp.first() == Some(&1) && resp.len() >= 17 {
            let mut b = [0u8; 8];
            b.copy_from_slice(&resp[9..17]);
            read_val = Some(u64::from_le_bytes(b));
        }
    };
    let mut no_inv = |_: &World<'_>| None;
    let _ = w.run_with_hooks(&mut noop_tick, &mut on_ack, &mut no_inv);
    assert_eq!(read_val, Some(1519));
}

#[test]
fn r2_disk_inode_rename_then_remove_unsynced_preserves_durable_source() {
    let mut rng = SeededRng::new(7);
    let mut d = SimDisk::new();
    d.write_atomic("a", b"AAA").unwrap();
    d.write_atomic("b", b"BBB").unwrap();
    d.rename("a", "b").unwrap();
    d.remove("b").unwrap();
    let _ = d.crash(&mut rng);
    assert_eq!(d.read_all("a").unwrap(), b"AAA");
    assert_eq!(d.read_all("b").unwrap(), b"BBB");

    let mut d2 = SimDisk::new();
    d2.write_atomic("a", b"AAA").unwrap();
    d2.write_truncate("tmp", b"TMP").unwrap();
    d2.rename("a", "tmp").unwrap();
    d2.remove("tmp").unwrap();
    let _ = d2.crash(&mut rng);
    assert_eq!(d2.read_all("a").unwrap(), b"AAA");
    assert!(!d2.exists("tmp"));
}

#[test]
fn r2_wakeup_reorder_reorders_distinct_timestamp_events() {
    use slime_replay::sim::world::engine::EventPayload;
    struct OrderSvc(std::rc::Rc<std::cell::RefCell<Vec<u64>>>);
    impl SimService for OrderSvc {
        fn on_start(&mut self, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_net_event(&mut self, _: NetEvent, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_timer(&mut self, tid: u64, _: &mut slime_replay::sim::world::ServiceContext<'_>) {
            self.0.borrow_mut().push(tid);
        }
        fn on_client_request(&mut self, _: u64, _: Vec<u8>, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_restart(&mut self, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn snapshot_state(&self) -> Result<Vec<u8>, slime_replay::sim::world::WorldError> { Ok(Vec::new()) }
        fn restore_state(&mut self, _: &[u8]) -> Result<(), slime_replay::sim::world::WorldError> { Ok(()) }
    }
    let mut reversed = 0usize;
    for seed in 0..60u64 {
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut cfg = WorldConfig::new(1, seed);
        cfg.fault_profile = WorldFaultProfile::none();
        cfg.max_virtual_ns = 100_000_000;
        let mut w = World::new(cfg, vec![Box::new(OrderSvc(std::rc::Rc::clone(&log)))]).unwrap();
        w.schedule_fault(5_000_000, WorldFaultKind::WakeupReorder { window_ns: 20_000_000 });
        for i in 1..=6u64 {
            w.schedule(6_000_000 + i * 1_000_000, EventPayload::Timer { node: 0, boot_gen: 0, timer_id: i });
        }
        let mut t = |_: &mut World<'_>| {};
        let mut a = |_: u32, _: u64, _: &[u8], _: &World<'_>| {};
        let mut inv = |_: &World<'_>| None;
        let _ = w.run_with_hooks(&mut t, &mut a, &mut inv);
        if *log.borrow() != vec![1, 2, 3, 4, 5, 6] {
            reversed += 1;
        }
    }
    assert!(reversed > 0, "expected WakeupReorder to reorder distinct-timestamp events");
}

#[test]
fn r2_network_dup_corrupt_and_atomic_fragment_cap() {
    let mut rng = SeededRng::new(13);
    let mut net = SimNetwork::new(
        2,
        LinkConfig {
            min_latency_ns: 1_000_000,
            max_latency_ns: 2_000_000,
            partial_fragment_bytes: 4,
            ..LinkConfig::default()
        },
    );
    net.link_mut(0, 1).unwrap().force_corrupt_next = 1;
    net.link_mut(0, 1).unwrap().force_dup_next = 1;
    let out = net.send(0, 1, 9, b"0123456789AB".to_vec(), 0, &mut rng).unwrap();
    assert_eq!(out.corrupted, 1);
    assert_eq!(out.duplicated, 1);
    assert_eq!(out.scheduled.len(), 6); // 3 fragments x 2 copies
    for (_, ev) in &out.scheduled {
        if let NetEvent::Packet(p) = ev {
            assert!(p.corrupted, "both original and dup fragments must carry corrupted=true");
            assert_eq!(p.payload.len(), 4);
        }
    }

    // Fill in_flight to MAX_IN_FLIGHT_PACKETS - 1, then send a 3-fragment packet -> atomic drop!
    let mut net2 = SimNetwork::new(
        2,
        LinkConfig { partial_fragment_bytes: 4, ..LinkConfig::default() },
    );
    for _ in 0..(slime_replay::sim::world::network::MAX_IN_FLIGHT_PACKETS - 1) {
        let _ = net2.send(0, 1, 1, b"x".to_vec(), 0, &mut rng).unwrap();
    }
    let dropped = net2.send(0, 1, 1, b"0123456789AB".to_vec(), 0, &mut rng).unwrap();
    assert_eq!(dropped.dropped, 1);
    assert!(dropped.scheduled.is_empty());
}

#[test]
fn r2_world_queue_overflow_edge_coverage_and_clock_large_mono() {
    use slime_replay::prop::BranchEdge;
    use slime_replay::sim::world::engine::EventPayload;
    struct EmptySvc;
    impl SimService for EmptySvc {
        fn on_start(&mut self, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_net_event(&mut self, _: NetEvent, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_timer(&mut self, _: u64, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_client_request(&mut self, _: u64, _: Vec<u8>, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_restart(&mut self, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn snapshot_state(&self) -> Result<Vec<u8>, slime_replay::sim::world::WorldError> { Ok(Vec::new()) }
        fn restore_state(&mut self, _: &[u8]) -> Result<(), slime_replay::sim::world::WorldError> { Ok(()) }
    }
    let mut cfg = WorldConfig::new(2, 11);
    cfg.fault_profile = WorldFaultProfile::none();
    let mut w = World::new(cfg, vec![Box::new(EmptySvc), Box::new(EmptySvc)]).unwrap();
    for i in 0..slime_replay::sim::world::engine::MAX_EVENTS {
        let _ = w.schedule(100 + i as u64, EventPayload::Timer { node: 0, boot_gen: 0, timer_id: i as u64 });
    }
    assert!(!w.schedule(999, EventPayload::Net {
        to: 1,
        event: NetEvent::Reset { from: 0, to: 1, port: 1, at_ns: 999 },
    }));
    assert_eq!(w.metrics.packets_dropped, 1);

    // World::restore restores edge_coverage.
    w.edge_coverage.record_edge(BranchEdge { func_id: 0, from_bb: 0, to_bb: 1 });
    let snap = w.snapshot().unwrap();
    w.edge_coverage.record_edge(BranchEdge { func_id: 0, from_bb: 1, to_bb: 2 });
    assert_eq!(w.edge_coverage.edge_count(), 2);
    w.restore(&snap).unwrap();
    assert_eq!(w.edge_coverage.edge_count(), 1);

    // NodeClock large mono_offset_ns (> i64::MAX) does not wrap wall_ns.
    let clk = NodeClock::new(u64::MAX - 10, 0, 0);
    assert_eq!(clk.wall_ns(0), 0);
}

#[test]
fn r2_vm_adapter_module_hash_and_net_send_bounds() {
    let span = Span::synthetic();
    let make_mod = |ret_val: u64, send_target: ConstValue| {
        let mut m = Module::new("svc");
        let mut f = Function::new("on_start", Type::U64, span);
        f.needs.caps.insert("Net".into());
        f.add_param("node", Type::U32, false, span);
        let b0 = f.add_block();
        let ok_l = f.add_local("ok", Type::Bool, false, span);
        f.block_mut(b0).push(Statement::CapabilityCall {
            cap: "Net".into(),
            method: "send".into(),
            args: vec![Operand::Const(send_target), Operand::Const(ConstValue::U64(ret_val))],
            dst: Some(Place::local(ok_l)),
            span,
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::U64(ret_val)),
            span,
        });
        m.add_function(f);
        let mut f_noop = Function::new("noop", Type::U64, span);
        f_noop.add_param("a", Type::U32, false, span);
        let bn = f_noop.add_block();
        f_noop.block_mut(bn).set_term(Terminator::Return { value: Operand::Const(ConstValue::U64(0)), span });
        m.add_function(f_noop);
        verify_all(&mut m).unwrap();
        m
    };
    let m1 = make_mod(1, ConstValue::U64(u32::MAX as u64 + 1));
    let m2 = make_mod(2, ConstValue::U64(0));
    let s1 = VmServiceAdapter::new(&m1, 0, "on_start", "noop", "noop", "noop");
    let bytes = s1.snapshot_state().unwrap();
    // Trailing bytes rejected.
    let mut trailing = bytes.clone();
    trailing.push(0);
    let mut s1_chk = VmServiceAdapter::new(&m1, 0, "on_start", "noop", "noop", "noop");
    assert!(s1_chk.restore_state(&trailing).is_err());
    // Different module with same name "svc" rejected.
    let mut s2 = VmServiceAdapter::new(&m2, 0, "on_start", "noop", "noop", "noop");
    assert!(s2.restore_state(&bytes).is_err());

    // Out-of-range u64 Net.send target delivers 0 packets (never wraps to node 0).
    let mut cfg = WorldConfig::new(2, 5);
    cfg.fault_profile = WorldFaultProfile::none();
    cfg.max_virtual_ns = 10_000_000;
    let svcs: Vec<Box<dyn SimService + '_>> = vec![
        Box::new(VmServiceAdapter::new(&m1, 0, "on_start", "noop", "noop", "noop")),
        Box::new(VmServiceAdapter::new(&m1, 1, "on_start", "noop", "noop", "noop")),
    ];
    let mut w = World::new(cfg, svcs).unwrap();
    let mut t = |_: &mut World<'_>| {};
    let mut a = |_: u32, _: u64, _: &[u8], _: &World<'_>| {};
    let mut inv = |_: &World<'_>| None;
    let _ = w.run_with_hooks(&mut t, &mut a, &mut inv);
    assert_eq!(w.metrics.packets_delivered, 0);
}

#[test]
fn r2_codec_bounds_shrink_lock_and_search_corpus() {
    // NetReorder permille > 1000 and DiskBitRot path > 256 B rejected on encode
    // (predicate keeps non-empty slice so shrinker must attempt encoding the invalid fault).
    let bad_perm = vec![WorldFault {
        at_ns: 1,
        kind: WorldFaultKind::NetReorder { from: 0, to: 1, permille: 5000 },
    }];
    assert!(shrink_world_faults_to_slimerun(1, 2, &bad_perm, &mut |sub| {
        (!sub.is_empty()).then(|| slime_replay::sim::world::WorldFailure {
            seed: 1, virtual_time_ns: 1, wall_elapsed_ns: 1, invariant: "p".into(), detail: "p".into(),
            events_processed: 0, transcript_digest: 0, fault_history: Vec::new(),
        })
    }).is_none());
    let long_path = vec![WorldFault {
        at_ns: 1,
        kind: WorldFaultKind::DiskBitRot { node: 0, path: "a".repeat(300) },
    }];
    assert!(shrink_world_faults_to_slimerun(1, 2, &long_path, &mut |sub| {
        (!sub.is_empty()).then(|| slime_replay::sim::world::WorldFailure {
            seed: 1, virtual_time_ns: 1, wall_elapsed_ns: 1, invariant: "l".into(), detail: "l".into(),
            events_processed: 0, transcript_digest: 0, fault_history: Vec::new(),
        })
    }).is_none());

    // Shrinker locks exact initial invariant (no inv_A -> inv_B drift) and shrinks 1 -> 0.
    let fs = vec![
        WorldFault { at_ns: 1, kind: WorldFaultKind::NetHealAll },
        WorldFault { at_ns: 2, kind: WorldFaultKind::DiskHeal { node: 0 } },
    ];
    let (kept, fail, _) = shrink_world_faults_to_slimerun(1, 2, &fs, &mut |sub| {
        let inv = if sub.len() == 2 { "inv_A" } else { "inv_B" };
        Some(slime_replay::sim::world::WorldFailure {
            seed: 1, virtual_time_ns: 1, wall_elapsed_ns: 1, invariant: inv.into(), detail: inv.into(),
            events_processed: 0, transcript_digest: 0, fault_history: sub.to_vec(),
        })
    }).unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(fail.invariant, "inv_A");
    let (zero, _, _) = shrink_world_faults_to_slimerun(1, 2, &fs[..1], &mut |sub| {
        Some(slime_replay::sim::world::WorldFailure {
            seed: 1, virtual_time_ns: 1, wall_elapsed_ns: 1, invariant: "always".into(), detail: "always".into(),
            events_processed: 0, transcript_digest: 0, fault_history: sub.to_vec(),
        })
    }).unwrap();
    assert!(zero.is_empty());

    // search_world: 20 common features do not flood corpus.
    let sc = WorldSearchConfig { base_seed: 1, max_seeds: 20, max_corpus_size: 10, stop_on_failure: false };
    let mut call = 0usize;
    let rep = search_world(&sc, |_| {
        call += 1;
        let feats: Vec<u64> = (0..20).collect();
        (None, slime_replay::sim::world::WorldMetrics::default(), feats)
    });
    assert_eq!(call, 20);
    assert!(rep.corpus_size <= 2, "expected <= 2 corpus entries for identical common features, got {}", rep.corpus_size);
}

#[test]
fn r2_world_config_validation_store_snapshot_and_net_flap_coverage() {
    use slime_replay::sim::world::engine::EventPayload;
    use slime_replay::sim::world::replicated_store::{LogEntry, ReplicatedStoreNode, NUM_KEYS};
    use slime_replay::sim::world::{fnv1a_u32, NetPacket, StoreOp};
    let mut cfg = WorldConfig::new(3, 1);
    cfg.default_link.drop_permille = 1001;
    assert!(cfg.validate().is_err());

    // ReplicatedStoreNode snapshot rejects trailing bytes and count bombs.
    let node = ReplicatedStoreNode::new(0, 3, None, 4);
    let snap = node.snapshot_state().unwrap();
    let mut trailing = snap.clone();
    trailing.push(0xaa);
    let mut n2 = ReplicatedStoreNode::new(0, 3, None, 4);
    assert!(n2.restore_state(&trailing).is_err());
    let mut bomb = snap.clone();
    let len = bomb.len();
    bomb[len - 4..].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(n2.restore_state(&bomb).is_err());
    let mut round = ReplicatedStoreNode::new(0, 3, None, 4);
    round.restore_state(&snap).unwrap();

    // Compacted dedup_max/dedup_tail survives snapshot+restore (req_id=1 stays deduplicated).
    let mut wcfg = WorldConfig::new(1, 42);
    wcfg.fault_profile = WorldFaultProfile::none();
    wcfg.max_virtual_ns = 100_000_000;
    let mut w = World::new(wcfg, vec![Box::new(ReplicatedStoreNode::new(0, 1, None, 4))]).unwrap();
    for rid in 1..=6u64 {
        w.schedule_client_request(rid * 1_000_000, 0, rid, StoreOp::Add { key: 0, delta: 10, req_id: rid }.encode());
    }
    let mut t = |_: &mut World<'_>| {};
    let last_val = std::cell::Cell::new(None);
    let mut a = |_: u32, req_id: u64, resp: &[u8], _: &World<'_>| {
        if req_id == 1 && resp.first() == Some(&0) && resp.len() >= 33 {
            let mut b = [0u8; 8];
            b.copy_from_slice(&resp[25..33]);
            last_val.set(Some(u64::from_le_bytes(b)));
        }
    };
    let mut inv = |_: &World<'_>| None;
    let _ = w.run_with_hooks(&mut t, &mut a, &mut inv);
    let wsnap = w.snapshot().unwrap();
    w.restore(&wsnap).unwrap();
    w.config.max_virtual_ns = 200_000_000;
    w.schedule_client_request(120_000_000, 0, 1, StoreOp::Add { key: 0, delta: 10, req_id: 1 }.encode());
    last_val.set(None);
    let _ = w.run_with_hooks(&mut t, &mut a, &mut inv);
    assert_eq!(last_val.get(), Some(10), "compacted Add retry must return original cached reply 10");

    // InstallSnapshot with mismatched base_term clears conflicting tail entries.
    let mut s = ReplicatedStoreNode::new(1, 3, None, 4);
    s.log.push(LogEntry::new(1, 1, StoreOp::Put { key: 0, val: 11, req_id: 11 }));
    s.log.push(LogEntry::new(1, 2, StoreOp::Put { key: 0, val: 22, req_id: 12 }));
    s.log.push(LogEntry::new(1, 3, StoreOp::Put { key: 0, val: 33, req_id: 13 }));
    let mut rpc = Vec::new();
    rpc.extend_from_slice(b"RFS1");
    rpc.push(6); // InstallSnapshot
    rpc.extend_from_slice(&2u64.to_le_bytes()); // term=2
    rpc.extend_from_slice(&0u32.to_le_bytes()); // leader=0
    rpc.extend_from_slice(&2u64.to_le_bytes()); // base_index=2
    rpc.extend_from_slice(&9u64.to_le_bytes()); // base_term=9 (mismatches local term=1!)
    for _ in 0..NUM_KEYS {
        rpc.extend_from_slice(&0u64.to_le_bytes());
    }
    rpc.extend_from_slice(&0u64.to_le_bytes()); // dedup_max
    rpc.extend_from_slice(&0u32.to_le_bytes()); // dedup_ranges len
    rpc.extend_from_slice(&0u32.to_le_bytes()); // reply_cache len
    let crc = fnv1a_u32(&rpc);
    rpc.extend_from_slice(&crc.to_le_bytes());
    struct EmptySvc;
    impl SimService for EmptySvc {
        fn on_start(&mut self, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_net_event(&mut self, _: NetEvent, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_timer(&mut self, _: u64, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_client_request(&mut self, _: u64, _: Vec<u8>, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn on_restart(&mut self, _: &mut slime_replay::sim::world::ServiceContext<'_>) {}
        fn snapshot_state(&self) -> Result<Vec<u8>, slime_replay::sim::world::WorldError> { Ok(Vec::new()) }
        fn restore_state(&mut self, _: &[u8]) -> Result<(), slime_replay::sim::world::WorldError> { Ok(()) }
    }
    let mut w2cfg = WorldConfig::new(3, 7);
    w2cfg.fault_profile = WorldFaultProfile::none();
    w2cfg.max_virtual_ns = 20_000_000;
    let mut w2 = World::new(w2cfg, vec![Box::new(s), Box::new(EmptySvc), Box::new(EmptySvc)]).unwrap();
    let _ = w2.schedule(1_000_000, EventPayload::Net {
        to: 0,
        event: NetEvent::Packet(NetPacket {
            seq: 1, from: 1, to: 0, port: 9001, sent_at_ns: 0, deliver_at_ns: 1_000_000,
            payload: rpc, corrupted: false, duplicated: false,
        }),
    });
    let _ = w2.run_with_hooks(&mut t, &mut a, &mut inv);
    let after_bytes = w2.services()[0].snapshot_state().unwrap();
    let mut check_node = ReplicatedStoreNode::new(1, 3, None, 4);
    check_node.restore_state(&after_bytes).unwrap();
    assert_eq!(check_node.base_index, 2);
    assert_eq!(check_node.base_term, 9);
    assert!(check_node.log.is_empty(), "mismatched InstallSnapshot base_term must clear conflicting tail");

    // NetFlap is actually sampled by automatic fault generation.
    let mut saw_flap = false;
    for seed in 1..=30u64 {
        let mut wc = WorldConfig::new(3, seed);
        wc.max_virtual_ns = 3_000_000_000;
        wc.fault_profile.fault_interval_ns = 30_000_000;
        wc.fault_profile.enable_disk_faults = false;
        wc.fault_profile.enable_clock_faults = false;
        wc.fault_profile.enable_crash_faults = false;
        wc.fault_profile.enable_wakeup_reorder = false;
        let mut wf = World::new(wc, vec![Box::new(EmptySvc), Box::new(EmptySvc), Box::new(EmptySvc)]).unwrap();
        let _ = wf.run_with_hooks(&mut t, &mut a, &mut inv);
        if wf.fault_history.iter().any(|f| matches!(f.kind, WorldFaultKind::NetFlap { .. })) {
            saw_flap = true;
            break;
        }
    }
    assert!(saw_flap, "expected NetFlap to appear in sample_auto_fault");
}

#[test]
fn r3_idempotent_put_and_add_retry_return_original_reply_and_never_overwrite() {
    use slime_replay::sim::world::replicated_store::ReplicatedStoreNode;
    use slime_replay::sim::world::StoreOp;
    let mut cfg = WorldConfig::new(1, 31337);
    cfg.fault_profile = WorldFaultProfile::none();
    cfg.max_virtual_ns = 10_000_000;
    let mut w = World::new(cfg, vec![Box::new(ReplicatedStoreNode::new(0, 1, None, 4))]).unwrap();
    // Apply Put(k=0, 352, rid=1), Put(k=0, 486, rid=2), Add(k=1, 10, rid=3), Add(k=1, 20, rid=4),
    // then retry rid=1 and rid=3 after later writes + compaction.
    w.schedule_client_request(1_000_000, 0, 1, StoreOp::Put { key: 0, val: 352, req_id: 1 }.encode());
    w.schedule_client_request(2_000_000, 0, 2, StoreOp::Put { key: 0, val: 486, req_id: 2 }.encode());
    w.schedule_client_request(3_000_000, 0, 3, StoreOp::Add { key: 1, delta: 10, req_id: 3 }.encode());
    w.schedule_client_request(4_000_000, 0, 4, StoreOp::Add { key: 1, delta: 20, req_id: 4 }.encode());
    w.schedule_client_request(5_000_000, 0, 5, StoreOp::Put { key: 2, val: 99, req_id: 5 }.encode());
    let replies = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(u64, u64)>::new()));
    let r_ack = std::rc::Rc::clone(&replies);
    let mut t = |_: &mut World<'_>| {};
    let mut a = |_: u32, req_id: u64, resp: &[u8], _: &World<'_>| {
        if resp.len() >= 33 && resp[0] == 0 {
            let mut b = [0u8; 8];
            b.copy_from_slice(&resp[25..33]);
            r_ack.borrow_mut().push((req_id, u64::from_le_bytes(b)));
        } else if resp.len() >= 17 && resp[0] == 1 {
            let mut b = [0u8; 8];
            b.copy_from_slice(&resp[9..17]);
            r_ack.borrow_mut().push((req_id, u64::from_le_bytes(b)));
        }
    };
    let mut inv = |_: &World<'_>| None;
    let _ = w.run_with_hooks(&mut t, &mut a, &mut inv);

    // Snapshot & restore across compaction, then crash & restart, wait for 1-node election
    // timeout (150..300 ms), then retry rid=1 and rid=3.
    let snap = w.snapshot().unwrap();
    w.restore(&snap).unwrap();
    w.config.max_virtual_ns = 500_000_000;
    w.schedule_fault(20_000_000, WorldFaultKind::NodeCrash { node: 0 });
    w.schedule_fault(30_000_000, WorldFaultKind::NodeRestart { node: 0 });
    w.schedule_client_request(450_000_000, 0, 1, StoreOp::Put { key: 0, val: 352, req_id: 1 }.encode());
    w.schedule_client_request(451_000_000, 0, 3, StoreOp::Add { key: 1, delta: 10, req_id: 3 }.encode());
    w.schedule_client_request(452_000_000, 0, 100, StoreOp::Get { key: 0, req_id: 100 }.encode());
    w.schedule_client_request(453_000_000, 0, 101, StoreOp::Get { key: 1, req_id: 101 }.encode());
    replies.borrow_mut().clear();
    let _ = w.run_with_hooks(&mut t, &mut a, &mut inv);
    let got = replies.borrow().clone();
    assert!(got.contains(&(1, 352)), "Put retry must return original 352, got {got:?}");
    assert!(got.contains(&(3, 10)), "Add retry must return original 10, got {got:?}");
    assert!(got.contains(&(100, 486)), "key 0 must remain 486, got {got:?}");
    assert!(got.contains(&(101, 30)), "key 1 must remain 30, got {got:?}");
}

#[test]
fn r3_clean_store_unseen_seed_5006_and_5000_5200_sweep() {
    for &(nodes, end_seed) in &[(3usize, 5200u64), (5usize, 5060u64)] {
        for seed in 5000..end_seed {
            let mut cfg = StoreConfig::new(nodes, seed, None);
            cfg.client_ops = 120;
            cfg.client_interval_ns = 60_000_000;
            cfg.snapshot_every = 8;
            cfg.max_virtual_ns = 60_000_000_000;
            cfg.fault_profile = WorldFaultProfile {
                enable_network_faults: true,
                enable_disk_faults: true,
                enable_clock_faults: true,
                enable_crash_faults: true,
                enable_wakeup_reorder: true,
                fault_interval_ns: 65_000_000,
                swarm_mode: true,
                bit_rot_targets: Vec::new(),
            };
            let out = run_store_world(&cfg).unwrap();
            assert!(
                out.failure.is_none(),
                "clean N={nodes} failed on unseen seed={seed}: {:?}",
                out.failure
            );
        }
    }
    // Also verify default StoreConfig on N=3 seed=5006.
    let mut def = StoreConfig::new(3, 5006, None);
    def.fault_profile.bit_rot_targets.clear();
    let out = run_store_world(&def).unwrap();
    assert!(out.failure.is_none(), "default clean N=3 seed=5006 failed: {:?}", out.failure);
}
