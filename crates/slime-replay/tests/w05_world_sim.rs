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
            StoreBug::NonAtomicSnapshotNoSyncDir => &["atomic_snapshot_recovery"],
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
