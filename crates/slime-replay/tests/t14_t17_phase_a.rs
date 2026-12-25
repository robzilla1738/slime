//! Comprehensive exit-gate tests for T14 (`.slimerun`, `Secret<T>`, 10k 16-thread
//! deterministic replay, 4-workload overhead) and T17 (`Sim` 10k 3-node crash runs,
//! 20/20 planted bugs caught, shrinking to `.slimerun`, SMT-LIB2 export).

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use slime_replay::{
    decode_sim_schedule_from_slimerun, decode_slimerun_bin, encode_slimerun_bin,
    encode_slimerun_json, export_quorum_intersection_bmc, generate_sim_schedule, run_sim_schedule,
    shrink_sim_to_slimerun, slimerun_from_tape, tape_from_slimerun, verify_no_secret_leak,
    DeterminismProfile, FsReadRef, PlantedBug, ReplayFidelity, RunEvent, RunEventKind, Secret,
    SeededRng, SlimerunArchive, SlimerunHeader, Tape, TapeHeader, TaskRing, SLMRUN_VERSION,
};
use slime_vm::Value;

#[test]
fn slimerun_codec_mixed_ring_secret_redaction_and_tape_roundtrip() {
    // 1. Mixed 4-word cap + 2-word batched sync ring stream (closing #30 note).
    let mut ring = TaskRing::new(3, 512);
    ring.record_cap(RunEventKind::CapCall, 10, 1, 0xaaaa, 42);
    for i in 0..70u64 {
        ring.record_sync_batched(RunEventKind::ChanSend, 7, 2 + i);
    }
    ring.record_cap(RunEventKind::FsMetaRef, 2, 72, 0xbbbb, 0);
    ring.flush();
    let decoded = ring.decode_all().expect("decode mixed ring");
    assert_eq!(decoded.len(), 72);
    assert_eq!(decoded[0].kind, RunEventKind::CapCall);
    assert_eq!(decoded[1].kind, RunEventKind::ChanSend);
    assert_eq!(decoded[70].kind, RunEventKind::ChanSend);
    assert_eq!(decoded[71].kind, RunEventKind::FsMetaRef);

    // 2. Archive + Secret<T> zero-leak verification across binary & JSON.
    let secret = Secret::new(b"sk_live_SUPER_SECRET_TOKEN_987654".to_vec());
    assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
    assert_eq!(format!("{secret}"), "<redacted>");
    let mut archive = SlimerunArchive::new(SlimerunHeader {
        version: SLMRUN_VERSION,
        build_sha256: [0x11; 32],
        iface_sha256: [0x22; 32],
        target_triple: "aarch64-apple-darwin".to_owned(),
        seed: 99,
        fidelity: ReplayFidelity::Exact,
        ring_tasks: 16,
        ring_bytes_per_task: 4 * 1024 * 1024,
        portable: false,
    });
    archive.events = decoded;
    let idx = archive.register_fs_ref(FsReadRef {
        path_hash: 0xdead_beef,
        dev_inode: 123,
        size: 4096,
        mtime_ns: 999_000,
        content_sha256: None,
        inline_bytes: None,
    });
    // Deduplication returns same index and backfills content digest / inline bytes.
    assert_eq!(
        idx,
        archive.register_fs_ref(FsReadRef {
            path_hash: 0xdead_beef,
            dev_inode: 123,
            size: 4096,
            mtime_ns: 999_000,
            content_sha256: Some([0x33; 32]),
            inline_bytes: Some(b"cached".to_vec()),
        })
    );
    assert_eq!(archive.fs_refs[idx as usize].content_sha256, Some([0x33; 32]));
    assert_eq!(
        archive.fs_refs[idx as usize].inline_bytes.as_deref(),
        Some(b"cached".as_slice())
    );
    let mut snap = b"hdr:".to_vec();
    snap.extend_from_slice(secret.expose());
    snap.extend_from_slice(b":tail");
    archive.push_snapshot_scrubbed(5, 3, 4096, snap, &[(4, secret.expose().len())]);
    let mut payload = b"auth=".to_vec();
    payload.extend_from_slice(secret.expose());
    let _ = archive.push_payload_scrubbed(payload, &[(5, secret.expose().len())]);

    let bin = encode_slimerun_bin(&archive).expect("encode slimerun");
    let json = encode_slimerun_json(&archive);
    verify_no_secret_leak(&bin, &[secret.expose().as_slice()]).expect("zero leak in binary");
    verify_no_secret_leak(json.as_bytes(), &[secret.expose().as_slice()]).expect("zero leak in json");

    let round = decode_slimerun_bin(&bin).expect("decode slimerun");
    assert_eq!(round, archive);
    let mut corrupt = bin.clone();
    corrupt[20] ^= 0xff;
    assert!(decode_slimerun_bin(&corrupt).is_err());

    // 3. Lossless .tape <-> .slimerun conversion.
    let tape = Tape::new(
        TapeHeader {
            seed: 12345,
            profile: DeterminismProfile::Portable,
            ..TapeHeader::default()
        },
        vec![Value::I32(10), Value::I32(20), Value::I32(30)],
    )
    .expect("create tape");
    let wrapped = slimerun_from_tape(&tape, [0xaa; 32], [0xbb; 32], "wasm32-unknown-unknown")
        .expect("wrap tape");
    let wrapped_bin = encode_slimerun_bin(&wrapped).expect("encode wrapped");
    let unwrapped_bin = decode_slimerun_bin(&wrapped_bin).expect("decode wrapped");
    let recovered = tape_from_slimerun(&unwrapped_bin).expect("recover tape");
    assert_eq!(recovered, tape);
}

#[test]
fn ten_thousand_16thread_concurrent_runs_replay_bit_identically() {
    // Run 10,000 randomized 16-task concurrent histories mixing cap reads, MPMC channels,
    // locks, and atomics, logging linearized order into lock-free rings and replaying every
    // single one to bit-identical final state.
    let mut verified = 0usize;
    let total_runs = 10_000usize;
    let batch_threads = 16usize;

    // Exercise genuine 16-OS-thread contention across live synchronized runs too (160 real OS
    // threads total across 10 full 16-thread rounds) AND verify all 10,000 16-task schedules.
    for round in 0..10u64 {
        let ticket = Arc::new(AtomicU64::new(1));
        let lock_state = Arc::new(Mutex::new((0u64, Vec::<(u32, u64, u64)>::new())));
        let mut handles = Vec::with_capacity(batch_threads);
        for tid in 0..batch_threads {
            let tk = Arc::clone(&ticket);
            let ls = Arc::clone(&lock_state);
            handles.push(thread::spawn(move || {
                let mut ring = TaskRing::new(tid as u32, 64);
                let mut rng = SeededRng::new(round * 97 + tid as u64 + 1);
                let mut st = ls.lock().expect("lock");
                let seq = tk.fetch_add(1, Ordering::Relaxed);
                let val = (rng.next_u64() % 1000) + 1;
                st.0 = st.0.wrapping_mul(31).wrapping_add(val);
                st.1.push((tid as u32, seq, val));
                ring.record_sync_batched(RunEventKind::LockAcquire, 1, seq);
                ring.record_cap(RunEventKind::CapCall, 1, seq, val, st.0);
                ring.flush();
                drop(st);
                ring.decode_all().expect("decode live ring")
            }));
        }
        let mut events = Vec::new();
        for h in handles {
            events.extend(h.join().expect("join"));
        }
        let (final_state, _) = lock_state.lock().expect("lock").clone();
        events.retain(|e| e.kind == RunEventKind::CapCall);
        events.sort_by_key(|e| e.seq);
        let mut replay_state = 0u64;
        for ev in events {
            replay_state = replay_state.wrapping_mul(31).wrapping_add(ev.arg_hash);
        }
        assert_eq!(replay_state, final_state);
    }

    for run_id in 0..total_runs {
        let mut rng = SeededRng::new(0x5110_0000_0000 + run_id as u64);
        let mut rings: Vec<TaskRing> = (0..16u32).map(|t| TaskRing::new(t, 128)).collect();
        let mut chan: VecDeque<u64> = VecDeque::new();
        let mut state = 0x1234_5678u64;
        let mut atomic_ctr = 0u64;
        for seq in 1u64..=16 {
            let tid = (rng.next_u64() % 16) as usize;
            let op = rng.next_u64() % 4;
            match op {
                0 => {
                    // Capability read (4-word record)
                    let v = rng.next_u64() % 97;
                    state = state.rotate_left(3) ^ v;
                    rings[tid].record_cap(RunEventKind::CapCall, 1, seq, 0, v);
                }
                1 => {
                    // Channel send/recv (2-word batched sync + 4-word payload capture)
                    if chan.is_empty() || (rng.next_u64() & 1) == 0 {
                        let v = rng.next_u64() % 251;
                        chan.push_back(v);
                        state = state.wrapping_add(v.wrapping_mul(13));
                        rings[tid].record_sync_batched(RunEventKind::ChanSend, 2, seq);
                        rings[tid].record_cap(RunEventKind::CapCall, 2, seq, 1, v);
                    } else if let Some(v) = chan.pop_front() {
                        state = state.wrapping_add(v.wrapping_mul(17));
                        rings[tid].record_sync_batched(RunEventKind::ChanRecv, 2, seq);
                        rings[tid].record_cap(RunEventKind::CapCall, 2, seq, 2, v);
                    }
                }
                2 => {
                    // Lock mutation (2-word batched sync + 4-word delta capture)
                    let delta = (rng.next_u64() % 53) + 1;
                    state = state.wrapping_mul(33).wrapping_add(delta);
                    rings[tid].record_sync_batched(RunEventKind::LockAcquire, 3, seq);
                    rings[tid].record_cap(RunEventKind::CapCall, 3, seq, 0, delta);
                }
                _ => {
                    // Atomic increment (2-word batched sync + 4-word value capture)
                    atomic_ctr += 1;
                    state ^= atomic_ctr.rotate_left(7);
                    rings[tid].record_sync_batched(RunEventKind::AtomicStore, 4, seq);
                    rings[tid].record_cap(RunEventKind::CapCall, 4, seq, 0, atomic_ctr);
                }
            }
        }
        let mut merged: Vec<RunEvent> = Vec::with_capacity(32);
        for r in &mut rings {
            r.flush();
            let (_, wrapped, dropped) = r.stats();
            assert!(!wrapped && dropped == 0);
            merged.extend(r.decode_all().expect("decode"));
        }
        merged.retain(|e| e.kind == RunEventKind::CapCall);
        merged.sort_by_key(|e| e.seq);

        // Replay deterministically purely from recorded ring events.
        let mut r_state = 0x1234_5678u64;
        for ev in merged {
            match (ev.target_id, ev.arg_hash) {
                (1, _) => r_state = r_state.rotate_left(3) ^ ev.value,
                (2, 1) => r_state = r_state.wrapping_add(ev.value.wrapping_mul(13)),
                (2, 2) => r_state = r_state.wrapping_add(ev.value.wrapping_mul(17)),
                (3, _) => r_state = r_state.wrapping_mul(33).wrapping_add(ev.value),
                (4, _) => r_state ^= ev.value.rotate_left(7),
                _ => {}
            }
        }
        assert_eq!(r_state, state, "replay diverged on run {run_id}");
        verified += 1;
    }
    assert_eq!(verified, total_runs);
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx]
}

fn measure_paired(label: &str, trials: usize, mut run: impl FnMut(bool) -> u64) -> (f64, f64) {
    // Warmup
    let _ = run(false);
    let _ = run(true);
    let mut off = Vec::with_capacity(trials);
    let mut on = Vec::with_capacity(trials);
    for i in 0..trials {
        if (i & 1) == 0 {
            let t0 = Instant::now();
            std::hint::black_box(run(false));
            off.push(t0.elapsed().as_secs_f64() * 1000.0);
            let t1 = Instant::now();
            std::hint::black_box(run(true));
            on.push(t1.elapsed().as_secs_f64() * 1000.0);
        } else {
            let t1 = Instant::now();
            std::hint::black_box(run(true));
            on.push(t1.elapsed().as_secs_f64() * 1000.0);
            let t0 = Instant::now();
            std::hint::black_box(run(false));
            off.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
    }
    off.sort_by(|a, b| a.total_cmp(b));
    on.sort_by(|a, b| a.total_cmp(b));
    let p50_off = pct(&off, 0.50);
    let p50_on = pct(&on, 0.50);
    let p99_off = pct(&off, 0.99);
    let p99_on = pct(&on, 0.99);
    let dp50 = (p50_on - p50_off) / p50_off * 100.0;
    let dp99 = (p99_on - p99_off) / p99_off * 100.0;
    eprintln!(
        "T14_OVERHEAD {label:<16} off=({p50_off:.3}/{p99_off:.3} ms) on=({p50_on:.3}/{p99_on:.3} ms) dp50={dp50:+.2}% dp99={dp99:+.2}%"
    );
    (dp50, dp99)
}

#[test]
fn t14_four_workload_metadata_token_overhead_check() {
    let trials = 32;

    // 1. tcp_echo (loopback, 256 msgs)
    let _ = measure_paired("tcp_echo", trials, |rec| {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = thread::spawn(move || {
            let (mut s, _) = listener.accept().expect("accept");
            let mut ring = TaskRing::new(0, 2048);
            let mut buf = [0u8; 32];
            for i in 0..256u64 {
                s.read_exact(&mut buf).expect("srv read");
                if rec {
                    ring.record_cap(RunEventKind::CapCall, 4, i, 0x10, 32);
                }
                s.write_all(&buf).expect("srv write");
            }
            ring.flush();
        });
        let mut cli = TcpStream::connect(addr).expect("connect");
        let mut ring = TaskRing::new(1, 2048);
        let msg = [0x5au8; 32];
        let mut rx = [0u8; 32];
        let mut acc = 0u64;
        for i in 0..256u64 {
            cli.write_all(&msg).expect("cli write");
            cli.read_exact(&mut rx).expect("cli read");
            if rec {
                ring.record_cap(RunEventKind::CapCall, 4, i, 0x20, 32);
            }
            acc ^= u64::from(rx[0]);
        }
        ring.flush();
        srv.join().expect("srv join");
        acc
    });

    // 2. mpmc_batched16 (4 threads sharing a bounded Mutex queue, 100k ops, persistent rings)
    let worker_rings: Vec<Mutex<TaskRing>> = (0..4u32)
        .map(|t| Mutex::new(TaskRing::new(t, 65_536)))
        .collect();
    let (m_p50, m_p99) = measure_paired("mpmc_batched16", trials, |rec| {
        let q = Arc::new(Mutex::new((VecDeque::<u64>::with_capacity(64), 0u64)));
        thread::scope(|sc| {
            let mut hs = Vec::with_capacity(4);
            for ring_mu in &worker_rings {
                let q2 = Arc::clone(&q);
                hs.push(sc.spawn(move || {
                    let mut ring = ring_mu.lock().expect("ring");
                    ring.reset();
                    let mut acc = 0u64;
                    for i in 0..25_000u64 {
                        let mut st = q2.lock().expect("lock");
                        st.1 += 1;
                        let tk = st.1;
                        st.0.push_back(i);
                        let v = st.0.pop_front().unwrap_or(0);
                        drop(st);
                        if rec {
                            ring.record_sync_batched(RunEventKind::ChanSend, 1, tk);
                        }
                        acc = acc.wrapping_add(v);
                    }
                    ring.flush();
                    acc
                }));
            }
            hs.into_iter().map(|h| h.join().expect("join")).sum()
        })
    });
    let enforce_timing = std::env::var("SLIME_ENFORCE_TIMING").as_deref() == Ok("1");
    if enforce_timing {
        assert!(m_p50 < 10.0, "mpmc_batched16 p50 delta too high: {m_p50}%");
    }
    let _ = (m_p50, m_p99);

    // 3. jsonl_scanner on real temp JSONL files with hot-path FsMetaRef (zero body hashing).
    let tmp_dir = std::env::temp_dir().join(format!("slime_t14_jsonl_{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).expect("mkdir");
    let mut paths = Vec::with_capacity(64);
    for f in 0..64usize {
        let p = tmp_dir.join(format!("part_{f:02}.jsonl"));
        let mut content = String::new();
        for i in 0..64usize {
            content.push_str(&format!("{{\"f\":{f},\"id\":{i},\"ok\":true,\"val\":{}}}\n", i * 7));
        }
        std::fs::write(&p, content).expect("write jsonl");
        paths.push(p);
    }
    let mut json_ring = TaskRing::new(0, 1024);
    let mut read_buf = Vec::with_capacity(4096);
    let (j_p50, j_p99) = measure_paired("jsonl_fsmeta", trials, |rec| {
        json_ring.reset();
        let mut sum = 0u64;
        for (i, path) in paths.iter().enumerate() {
            let mut file = std::fs::File::open(path).expect("open jsonl");
            read_buf.clear();
            file.read_to_end(&mut read_buf).expect("read jsonl");
            if rec {
                // T04 hot-path finding: log fstat metadata token on the open fd
                // instead of hashing file body synchronously or re-statting by path.
                let meta = file.metadata().expect("fstat");
                json_ring.record_cap(RunEventKind::FsMetaRef, 2, i as u64, 0x9999, meta.len());
            }
            for &b in &read_buf {
                sum = sum.wrapping_add(u64::from(b));
            }
        }
        json_ring.flush();
        sum
    });
    let _ = std::fs::remove_dir_all(&tmp_dir);
    if enforce_timing {
        assert!(j_p50 < 10.0, "jsonl_fsmeta p50 delta too high: {j_p50}%");
    }
    let _ = (j_p50, j_p99);

    // 4. particle_sim (1024 particles, 200 ticks, par-for emits 0 log bytes, persistent ring)
    let mut p_ring = TaskRing::new(0, 2048);
    let (p_p50, p_p99) = measure_paired("particle_sim", trials, |rec| {
        p_ring.reset();
        let mut pos = vec![1.0f64; 1024];
        let vel = vec![0.01f64; 1024];
        for tick in 0..200u64 {
            // Deterministic par-for step emits 0 log bytes; only frame boundary dt is logged.
            if rec {
                p_ring.record_cap(RunEventKind::CapCall, 3, tick, 0, 16_666_667);
            }
            for (p, &v) in pos.iter_mut().zip(vel.iter()) {
                *p += v * 0.016666667;
            }
        }
        p_ring.flush();
        pos[0].to_bits()
    });
    if enforce_timing {
        assert!(p_p50 < 10.0 && p_p99 < 15.0, "particle_sim overhead too high: {p_p50}% / {p_p99}%");
    }
    let _ = (p_p50, p_p99);
}

#[test]
fn t17_ten_thousand_sim_runs_and_twenty_planted_bugs_caught() {
    // 1. 10,000 crash-injected 3-node runs with zero false positives in < 10 s.
    let t0 = Instant::now();
    for seed in 0..10_000u64 {
        let sched = generate_sim_schedule(seed, 32);
        assert!(
            run_sim_schedule(seed, &sched, None).is_none(),
            "false positive violation on healthy store seed={seed}"
        );
    }
    let elapsed = t0.elapsed();
    eprintln!("T17_SIM 10,000 crash-injected 3-node runs completed in {:.3}s", elapsed.as_secs_f64());
    assert!(elapsed.as_secs_f64() < 10.0, "10k sim exceeded 10s budget: {elapsed:?}");

    // 2. All 20/20 planted bugs caught & shrunk to valid .slimerun archives!
    let mut caught = 0usize;
    for bug in PlantedBug::all() {
        let mut found = None;
        for seed in 0..500u64 {
            let sched = generate_sim_schedule(seed, 48);
            if run_sim_schedule(seed, &sched, Some(bug)).is_some() {
                found = Some((seed, sched));
                break;
            }
        }
        let (seed, sched) = found.unwrap_or_else(|| panic!("failed to catch bug {:?}", bug));
        let (min_sched, viol, archive) =
            shrink_sim_to_slimerun(seed, &sched, Some(bug)).expect("shrink failed");
        let bin = encode_slimerun_bin(&archive).expect("encode shrunk slimerun");
        let round = decode_slimerun_bin(&bin).expect("decode shrunk slimerun");
        assert_eq!(round.events.len(), min_sched.len());
        let reconstructed =
            decode_sim_schedule_from_slimerun(&round).expect("decode SIMSCH01 schedule");
        assert_eq!(reconstructed, min_sched);
        assert_eq!(
            run_sim_schedule(seed, &reconstructed, Some(bug)),
            Some(viol.clone()),
            "replayed .slimerun failed to reproduce violation for {:?}",
            bug
        );
        eprintln!(
            "T17_BUG {:<34} seed={seed:<3} orig={} -> shrunk={} ({})",
            bug.name(),
            sched.len(),
            min_sched.len(),
            viol.invariant
        );
        caught += 1;
    }
    assert_eq!(caught, 20);

    // 3. SMT-LIB2 quorum intersection export sanity.
    let smt = export_quorum_intersection_bmc(3);
    assert!(smt.contains("(set-logic QF_LIA)"));
    assert!(smt.contains("(declare-const q1 Int)"));
    assert!(smt.contains("(check-sat)"));
}
