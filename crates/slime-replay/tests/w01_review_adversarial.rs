//! Independent blind adversarial tests for W01 (`SLMMCR01` multicore replay).
//!
//! Covers:
//! - Dropped producer event referenced by a live consumer edge (must be `Inconclusive`, not `Diverged`)
//! - `Complete` archive containing `SyncOutcome::Unspecified` (must not claim `ExactMatch`)
//! - All 5 `primitives.rs` types in `SyncRuntime::Replay` mode (happy path + `Unspecified`,
//!   barrier epoch tamper, mismatched `SyncOutcome::Value`, and EOF after stream end)
//! - `ReplayScheduler::run_on_cores` panic inside `on_event` (must not deadlock waiting workers)
//! - `in_flight_res` mutual exclusion & producer-before-consumer happens-before across `64 -> 1`,
//!   `1 -> 64`, and `64 -> 64`
//! - `TrustedSyncManifest` TSV escaping, `point_id` namespace collision, non-`TrustedSyncPoint`
//!   kind with `trusted_sym_id != 0`, unused `OpaqueExternal`, and `inventory.tsv` audit coverage
//! - `CompactSyncRecord` 64-byte layout, `trusted_sym_id > u16::MAX` overflow drop, mixed 3-node
//!   causal cycle, `state_hash` boundary resistance, forged truncated archive rejection, and
//!   legacy `SLMRUN01` bridge -> `Inconclusive`

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use slime_mir::trusted::{parse_inventory_str, TRUSTED_INVENTORY_PATH};
use slime_mir::TrapCode;
use slime_replay::multicore::{
    decode_multicore_bin, encode_multicore_bin, from_slimerun_events, validate_archive,
    verify_inventory_sync_declarations, verify_trusted_contracts, ChanRecvStatus,
    CompactSyncRecord, CoreStream, CoverageState, MulticoreArchive, MulticoreHeader,
    MulticoreRecorder, NamedOutput, RecordedAtomicU64, RecordedBarrier, RecordedChannel,
    RecordedClock, RecordedMutex, RecordedTrap, ReplayContext, ReplayCursor, ReplayScheduler,
    ReplayVerdict, RunOutcome, SyncEvent, SyncKind, SyncOutcome, SyncRuntime, TaskYield,
    TrustedCheckResult, TrustedOrderMode, TrustedOrderStrength, TrustedSyncContract,
    TrustedSyncManifest, TrustedSyncPointDecl, SLMMCR01_MAGIC, SLMMCR01_VERSION,
};
use slime_replay::slimerun::{ReplayFidelity, RunEvent, RunEventKind, SlimerunHeader};

fn empty_outcome() -> RunOutcome {
    RunOutcome::new(Vec::new(), Vec::new(), None)
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    // Minimal standalone FIPS 180-4 SHA-256 for forging valid-checksum test archives.
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn mk_header(recorded_cores: u32, coverage: CoverageState) -> MulticoreHeader {
    MulticoreHeader {
        version: SLMMCR01_VERSION,
        build_sha256: [0u8; 32],
        iface_sha256: [0u8; 32],
        target_triple: "x86_64-unknown-linux-gnu".to_owned(),
        seed: 1,
        recorded_cores,
        fidelity: ReplayFidelity::Exact,
        coverage,
    }
}

#[test]
fn dropped_producer_with_live_consumer_dep_reports_inconclusive_not_diverged() {
    let ch = RecordedChannel::new(10, 4);
    let mut rec = MulticoreRecorder::new(2, 1, 7);
    {
        let cores = rec.split_cores();
        let (c0, c1) = cores.split_at_mut(1);
        let mut rt0 = SyncRuntime::Record(&mut c0[0]);
        // seq 1 fits in c0's 1-slot ring; seq 2 is dropped, yet still pushed with dep (0, 2).
        assert_eq!(ch.try_send(&mut rt0, 1, 100, 1u64), TaskYield::Ready(Ok(())));
        assert_eq!(ch.try_send(&mut rt0, 1, 200, 2u64), TaskYield::Ready(Ok(())));

        let mut rt1 = SyncRuntime::Record(&mut c1[0]);
        // Consumer records dep (0, 2) pointing at the dropped producer event.
        assert_eq!(
            ch.try_recv(&mut rt1, 2),
            TaskYield::Ready(ChanRecvStatus::Item {
                msg_id: 100,
                value: 1
            })
        );
    }
    let mut rec2 = MulticoreRecorder::new(2, 8, 7);
    let ch2 = RecordedChannel::new(10, 4);
    {
        let cores = rec2.split_cores();
        let (c0, c1) = cores.split_at_mut(1);
        let mut rt0 = SyncRuntime::Record(&mut c0[0]);
        let _ = ch2.try_send(&mut rt0, 1, 100, 1u64);
        let _ = ch2.try_send(&mut rt0, 1, 200, 2u64);
        let mut rt1 = SyncRuntime::Record(&mut c1[0]);
        let _ = ch2.try_recv(&mut rt1, 2);
        let _ = ch2.try_recv(&mut rt1, 2);
    }
    let full = rec2.finish(empty_outcome());
    let mut dropped = full;
    dropped.core_streams[0].events.truncate(1);
    dropped.core_streams[0].dropped_events = 1;
    dropped.header.coverage = CoverageState::Dropped {
        dropped_events: 1,
        reason: "per-core recording buffer exhausted".to_owned(),
    };
    assert!(!dropped.is_complete());
    assert_eq!(dropped.core_streams[1].events[1].dep_core, Some(0));
    assert_eq!(dropped.core_streams[1].events[1].dep_seq, Some(2));

    let verdict = ReplayScheduler::run_on_cores(&dropped, 1, |_| Ok(()), empty_outcome);
    assert!(
        matches!(verdict, ReplayVerdict::Inconclusive { .. }),
        "dropped producer event referenced by consumer dep must return Inconclusive, got {verdict:?}"
    );
    // Serialization should also succeed for dropped archives so callers can persist them.
    let bin = encode_multicore_bin(&dropped)
        .expect("dropped archive with dangling dep from dropped event must remain encodable");
    let _ = decode_multicore_bin(&bin).expect("dropped archive must decode");
    let _ = rec.finish(empty_outcome());
}

#[test]
fn complete_archive_with_unspecified_outcome_must_not_exact_match() {
    let arch = MulticoreArchive {
        header: mk_header(1, CoverageState::Complete),
        core_streams: vec![CoreStream {
            core_id: 0,
            dropped_events: 0,
            events: vec![SyncEvent {
                core_id: 0,
                core_seq: 1,
                resource_seq: 1,
                task_id: 1,
                resource_id: 1,
                kind: SyncKind::ChanTryRecv,
                outcome: SyncOutcome::Unspecified,
                msg_id: 0,
                value: 0,
                dep_core: None,
                dep_seq: None,
                trusted_sym_id: 0,
            }],
        }],
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome: empty_outcome(),
    };
    let verdict = ReplayScheduler::run_on_cores(&arch, 4, |_| Ok(()), empty_outcome);
    assert!(
        !verdict.is_exact_match(),
        "Complete archive containing SyncOutcome::Unspecified must never report ExactMatch, got {verdict:?}"
    );
}

#[test]
fn primitives_replay_happy_path_and_strict_outcome_checks() {
    // 1. Happy path exercising all 5 primitives in SyncRuntime::Record AND SyncRuntime::Replay.
    let mut rec = MulticoreRecorder::new(2, 32, 9);
    let ch = RecordedChannel::new(1, 2);
    let mtx = RecordedMutex::new(2, 0u64);
    let atom = RecordedAtomicU64::new(3, 10);
    let bar = RecordedBarrier::new(4, 2);
    let clk = RecordedClock::new(5);

    std::thread::scope(|scope| {
        let cores = rec.split_cores();
        let (c0, c1) = cores.split_at_mut(1);
        scope.spawn(|| {
            let mut rt = SyncRuntime::Record(&mut c0[0]);
            assert_eq!(clk.read_now(&mut rt, 1, 500), TaskYield::Ready(500));
            assert_eq!(ch.try_send(&mut rt, 1, 42, 777u64), TaskYield::Ready(Ok(())));
            assert_eq!(atom.store(&mut rt, 1, 20), TaskYield::Ready(()));
            assert_eq!(bar.wait(&mut rt, 1), TaskYield::Ready(1));
            assert!(matches!(
                mtx.with_lock(&mut rt, 1, |v| {
                    *v += 5;
                    *v
                }),
                TaskYield::Ready(5 | 6)
            ));
            assert_eq!(ch.close(&mut rt, 1), TaskYield::Ready(()));
        });
        scope.spawn(|| {
            let mut rt = SyncRuntime::Record(&mut c1[0]);
            assert_eq!(bar.wait(&mut rt, 2), TaskYield::Ready(1));
            assert_eq!(
                ch.try_recv(&mut rt, 2),
                TaskYield::Ready(ChanRecvStatus::Item {
                    msg_id: 42,
                    value: 777
                })
            );
            assert_eq!(atom.load(&mut rt, 2), TaskYield::Ready(20));
            assert_eq!(atom.fetch_add(&mut rt, 2, 3), TaskYield::Ready(20));
            assert!(matches!(
                mtx.with_lock(&mut rt, 2, |v| {
                    *v += 1;
                    *v
                }),
                TaskYield::Ready(1 | 6)
            ));
            let mut closed_or_empty = false;
            for _ in 0..10_000 {
                match ch.try_recv(&mut rt, 2) {
                    TaskYield::Ready(ChanRecvStatus::Closed) => {
                        closed_or_empty = true;
                        break;
                    }
                    TaskYield::Ready(ChanRecvStatus::Empty) => {
                        std::thread::yield_now();
                    }
                    other => panic!("unexpected recv before close: {other:?}"),
                }
            }
            assert!(closed_or_empty);
        });
    });
    let arch = rec.finish(empty_outcome());
    let bin = encode_multicore_bin(&arch).expect("encode");
    let dec = decode_multicore_bin(&bin).expect("decode");

    // Cooperatively replay every primitive on 1 thread.
    let r_ch = RecordedChannel::new(1, 2);
    let r_mtx = RecordedMutex::new(2, 0u64);
    let r_atom = RecordedAtomicU64::new(3, 10);
    let r_bar = RecordedBarrier::new(4, 2);
    let r_clk = RecordedClock::new(5);
    let mut cursor = ReplayCursor::new(&dec);
    let (mut s0, mut s1) = (0u8, 0u8);
    for _ in 0..20_000 {
        {
            let mut ctx = ReplayContext {
                core_slot: 0,
                cursor: &mut cursor,
            };
            let mut rt = SyncRuntime::Replay(&mut ctx);
            match s0 {
                0 => {
                    if let TaskYield::Ready(500) = r_clk.read_now(&mut rt, 1, 9_999) {
                        s0 = 1;
                    }
                }
                1 => {
                    if let TaskYield::Ready(Ok(())) = r_ch.try_send(&mut rt, 1, 42, 777u64) {
                        s0 = 2;
                    }
                }
                2 => {
                    if let TaskYield::Ready(()) = r_atom.store(&mut rt, 1, 20) {
                        s0 = 3;
                    }
                }
                3 => {
                    if let TaskYield::Ready(1) = r_bar.wait(&mut rt, 1) {
                        s0 = 4;
                    }
                }
                4 => {
                    if let TaskYield::Ready(_) = r_mtx.with_lock(&mut rt, 1, |v| {
                        *v += 5;
                        *v
                    }) {
                        s0 = 5;
                    }
                }
                5 => {
                    if let TaskYield::Ready(()) = r_ch.close(&mut rt, 1) {
                        s0 = 6;
                    }
                }
                _ => {}
            }
        }
        {
            let mut ctx = ReplayContext {
                core_slot: 1,
                cursor: &mut cursor,
            };
            let mut rt = SyncRuntime::Replay(&mut ctx);
            match s1 {
                0 => {
                    if let TaskYield::Ready(1) = r_bar.wait(&mut rt, 2) {
                        s1 = 1;
                    }
                }
                1 => {
                    if let TaskYield::Ready(ChanRecvStatus::Item {
                        msg_id: 42,
                        value: 777,
                    }) = r_ch.try_recv(&mut rt, 2)
                    {
                        s1 = 2;
                    }
                }
                2 => {
                    if let TaskYield::Ready(20) = r_atom.load(&mut rt, 2) {
                        s1 = 3;
                    }
                }
                3 => {
                    if let TaskYield::Ready(20) = r_atom.fetch_add(&mut rt, 2, 3) {
                        s1 = 4;
                    }
                }
                4 => {
                    if let TaskYield::Ready(_) = r_mtx.with_lock(&mut rt, 2, |v| {
                        *v += 1;
                        *v
                    }) {
                        s1 = 5;
                    }
                }
                5 => match r_ch.try_recv(&mut rt, 2) {
                    TaskYield::Ready(ChanRecvStatus::Closed) => s1 = 6,
                    TaskYield::Ready(ChanRecvStatus::Empty) | TaskYield::Wait => {}
                    other => panic!("unexpected replay recv: {other:?}"),
                },
                _ => {}
            }
        }
        if cursor.is_all_done() {
            break;
        }
    }
    assert!(cursor.is_all_done());
    assert_eq!(r_mtx.snapshot(), 6);
    assert_eq!(r_atom.current(), 23);
}

fn single_event_archive(kind: SyncKind, outcome: SyncOutcome, value: u64, msg_id: u64) -> MulticoreArchive {
    MulticoreArchive {
        header: mk_header(1, CoverageState::Complete),
        core_streams: vec![CoreStream {
            core_id: 0,
            dropped_events: 0,
            events: vec![SyncEvent {
                core_id: 0,
                core_seq: 1,
                resource_seq: 1,
                task_id: 1,
                resource_id: 1,
                kind,
                outcome,
                msg_id,
                value,
                dep_core: None,
                dep_seq: None,
                trusted_sym_id: 0,
            }],
        }],
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome: empty_outcome(),
    }
}

#[test]
fn primitive_extra_op_after_stream_eof_must_diverge_not_wait() {
    let arch = single_event_archive(SyncKind::ClockRead, SyncOutcome::Value(10), 10, 0);
    let mut cursor = ReplayCursor::new(&arch);
    let clk = RecordedClock::new(1);
    {
        let mut ctx = ReplayContext {
            core_slot: 0,
            cursor: &mut cursor,
        };
        let mut rt = SyncRuntime::Replay(&mut ctx);
        assert_eq!(clk.read_now(&mut rt, 1, 0), TaskYield::Ready(10));
    }
    assert!(cursor.is_all_done());
    let mut ctx = ReplayContext {
        core_slot: 0,
        cursor: &mut cursor,
    };
    let mut rt = SyncRuntime::Replay(&mut ctx);
    let extra = clk.read_now(&mut rt, 1, 1);
    assert!(
        matches!(extra, TaskYield::Diverged(_)),
        "extra clock read past end of core stream must return Diverged, got {extra:?}"
    );
}

#[test]
fn primitive_chan_close_rejects_unspecified_outcome() {
    let arch = single_event_archive(SyncKind::ChanClose, SyncOutcome::Unspecified, 0, 0);
    let mut cur = ReplayCursor::new(&arch);
    let mut ctx = ReplayContext {
        core_slot: 0,
        cursor: &mut cur,
    };
    let mut rt = SyncRuntime::Replay(&mut ctx);
    let close_ch: RecordedChannel<u64> = RecordedChannel::new(1, 1);
    let res = close_ch.close(&mut rt, 1);
    assert!(
        matches!(res, TaskYield::Diverged(_)),
        "ChanClose must reject SyncOutcome::Unspecified, got {res:?}"
    );
}

#[test]
fn primitive_barrier_rejects_tampered_epoch() {
    let arch = single_event_archive(SyncKind::Barrier, SyncOutcome::Value(999), 999, 0);
    let mut cur = ReplayCursor::new(&arch);
    let mut ctx = ReplayContext {
        core_slot: 0,
        cursor: &mut cur,
    };
    let mut rt = SyncRuntime::Replay(&mut ctx);
    let res = RecordedBarrier::new(1, 1).wait(&mut rt, 1);
    assert!(
        matches!(res, TaskYield::Diverged(_)),
        "Barrier::wait must reject tampered epoch 999 != 1, got {res:?}"
    );
}

#[test]
fn primitive_clock_rejects_mismatched_outcome_value() {
    let arch = single_event_archive(SyncKind::ClockRead, SyncOutcome::Value(777), 1000, 0);
    let mut cur = ReplayCursor::new(&arch);
    let mut ctx = ReplayContext {
        core_slot: 0,
        cursor: &mut cur,
    };
    let mut rt = SyncRuntime::Replay(&mut ctx);
    let res = RecordedClock::new(1).read_now(&mut rt, 1, 0);
    assert!(
        matches!(res, TaskYield::Diverged(_)),
        "ClockRead must reject mismatched outcome Value(777) vs value=1000, got {res:?}"
    );
}

#[test]
fn primitive_atomic_load_rejects_unspecified_outcome() {
    let arch = single_event_archive(SyncKind::AtomicLoad, SyncOutcome::Unspecified, 10, 0);
    let mut cur = ReplayCursor::new(&arch);
    let mut ctx = ReplayContext {
        core_slot: 0,
        cursor: &mut cur,
    };
    let mut rt = SyncRuntime::Replay(&mut ctx);
    let res = RecordedAtomicU64::new(1, 10).load(&mut rt, 1);
    assert!(
        matches!(res, TaskYield::Diverged(_)),
        "AtomicLoad must reject SyncOutcome::Unspecified, got {res:?}"
    );
}

#[test]
fn primitive_mutex_rejects_unspecified_outcome() {
    let mtx_unspec = MulticoreArchive {
        header: mk_header(1, CoverageState::Complete),
        core_streams: vec![CoreStream {
            core_id: 0,
            dropped_events: 0,
            events: vec![
                SyncEvent {
                    core_id: 0,
                    core_seq: 1,
                    resource_seq: 1,
                    task_id: 1,
                    resource_id: 1,
                    kind: SyncKind::LockAcquire,
                    outcome: SyncOutcome::Unspecified,
                    msg_id: 0,
                    value: 0,
                    dep_core: None,
                    dep_seq: None,
                    trusted_sym_id: 0,
                },
                SyncEvent {
                    core_id: 0,
                    core_seq: 2,
                    resource_seq: 2,
                    task_id: 1,
                    resource_id: 1,
                    kind: SyncKind::LockRelease,
                    outcome: SyncOutcome::Unspecified,
                    msg_id: 0,
                    value: 0,
                    dep_core: Some(0),
                    dep_seq: Some(1),
                    trusted_sym_id: 0,
                },
            ],
        }],
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome: empty_outcome(),
    };
    let mut cur = ReplayCursor::new(&mtx_unspec);
    let mut ctx = ReplayContext {
        core_slot: 0,
        cursor: &mut cur,
    };
    let mut rt = SyncRuntime::Replay(&mut ctx);
    let res = RecordedMutex::new(1, 0u64).with_lock(&mut rt, 1, |_| 1u64);
    assert!(
        matches!(res, TaskYield::Diverged(_)),
        "RecordedMutex::with_lock must reject SyncOutcome::Unspecified, got {res:?}"
    );
}

#[test]
fn scheduler_callback_panic_must_not_deadlock_other_workers() {
    let arch = MulticoreArchive {
        header: mk_header(2, CoverageState::Complete),
        core_streams: vec![
            CoreStream {
                core_id: 0,
                dropped_events: 0,
                events: vec![SyncEvent {
                    core_id: 0,
                    core_seq: 1,
                    resource_seq: 1,
                    task_id: 1,
                    resource_id: 1,
                    kind: SyncKind::AtomicStore,
                    outcome: SyncOutcome::Value(1),
                    msg_id: 0,
                    value: 1,
                    dep_core: None,
                    dep_seq: None,
                    trusted_sym_id: 0,
                }],
            },
            CoreStream {
                core_id: 1,
                dropped_events: 0,
                events: vec![SyncEvent {
                    core_id: 1,
                    core_seq: 1,
                    resource_seq: 2,
                    task_id: 2,
                    resource_id: 1,
                    kind: SyncKind::AtomicLoad,
                    outcome: SyncOutcome::Value(1),
                    msg_id: 0,
                    value: 1,
                    dep_core: Some(0),
                    dep_seq: Some(1),
                    trusted_sym_id: 0,
                }],
            },
        ],
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome: empty_outcome(),
    };

    let (tx, rx) = std::sync::mpsc::channel();
    let _handle = std::thread::spawn(move || {
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = ReplayScheduler::run_on_cores(
                &arch,
                2,
                |ev| {
                    if ev.core_id == 0 {
                        std::thread::sleep(Duration::from_millis(20));
                        panic!("simulated on_event panic");
                    }
                    Ok(())
                },
                empty_outcome,
            );
        }));
        let _ = tx.send(caught.is_err());
    });
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(true) => {}
        Ok(false) => panic!("expected callback panic to propagate"),
        Err(_) => panic!(
            "ReplayScheduler deadlocked when on_event panicked while another worker awaited condvar"
        ),
    }
}

#[test]
fn in_flight_res_mutual_exclusion_and_happens_before_across_64_1_64() {
    let mut streams = Vec::new();
    for (next_res_seq, core_id) in (1u64..).zip(0..64u32) {
        let dep = if core_id == 0 {
            None
        } else {
            Some((core_id - 1, 1))
        };
        streams.push(CoreStream {
            core_id,
            dropped_events: 0,
            events: vec![SyncEvent {
                core_id,
                core_seq: 1,
                resource_seq: next_res_seq,
                task_id: core_id + 1,
                resource_id: 42,
                kind: SyncKind::AtomicRmw,
                outcome: SyncOutcome::Value(u64::from(core_id)),
                msg_id: 0,
                value: u64::from(core_id),
                dep_core: dep.map(|d| d.0),
                dep_seq: dep.map(|d| d.1),
                trusted_sym_id: 0,
            }],
        });
    }
    let arch = MulticoreArchive {
        header: mk_header(64, CoverageState::Complete),
        core_streams: streams,
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome: empty_outcome(),
    };
    for replay_cores in [1, 4, 64] {
        let active = AtomicUsize::new(0);
        let saw_overlap = AtomicBool::new(false);
        let order = Mutex::new(Vec::new());
        let verdict = ReplayScheduler::run_on_cores(
            &arch,
            replay_cores,
            |ev| {
                let prev = active.fetch_add(1, Ordering::AcqRel);
                if prev != 0 {
                    saw_overlap.store(true, Ordering::Release);
                }
                std::thread::yield_now();
                order.lock().expect("lock").push(ev.core_id);
                active.fetch_sub(1, Ordering::AcqRel);
                Ok(())
            },
            empty_outcome,
        );
        assert!(verdict.is_exact_match(), "cores={replay_cores}: {verdict:?}");
        assert!(!saw_overlap.load(Ordering::Acquire), "in_flight_res overlapped");
        assert_eq!(*order.lock().expect("lock"), (0..64u32).collect::<Vec<_>>());
    }
}

#[test]
fn trusted_tsv_roundtrip_special_chars() {
    let special = TrustedSyncManifest {
        contracts: vec![
            TrustedSyncContract {
                service: "svc".to_owned(),
                symbol: "sym_pts".to_owned(),
                mode: TrustedOrderMode::DeclaredSyncPoints {
                    points: vec![TrustedSyncPointDecl {
                        point_id: 1,
                        name: "mod:point".to_owned(),
                        ordering: TrustedOrderStrength::Mutex,
                        tracks_msg_id: false,
                        tracks_outcome: true,
                        tracks_value: false,
                    }],
                },
                witness: "w".to_owned(),
            },
            TrustedSyncContract {
                service: "svc".to_owned(),
                symbol: "sym_op".to_owned(),
                mode: TrustedOrderMode::OpaqueExternal {
                    reason: "has\ttab".to_owned(),
                },
                witness: "w".to_owned(),
            },
        ],
    };
    let rt = TrustedSyncManifest::parse_tsv(&special.to_tsv());
    assert_eq!(
        rt.as_ref().ok(),
        Some(&special),
        "TrustedSyncManifest TSV round-trip failed on ':' or '\\t': {rt:?}"
    );
}

#[test]
fn trusted_point_id_namespace_collision() {
    // Two distinct trusted symbols both declaring point_id=1 collide on resource_id=1.
    let mut coll = MulticoreRecorder::new(2, 4, 1);
    coll.trusted_manifest = TrustedSyncManifest {
        contracts: vec![
            TrustedSyncContract {
                service: "a".to_owned(),
                symbol: "sym_a".to_owned(),
                mode: TrustedOrderMode::DeclaredSyncPoints {
                    points: vec![TrustedSyncPointDecl {
                        point_id: 1,
                        name: "p".to_owned(),
                        ordering: TrustedOrderStrength::Mutex,
                        tracks_msg_id: false,
                        tracks_outcome: true,
                        tracks_value: false,
                    }],
                },
                witness: "w".to_owned(),
            },
            TrustedSyncContract {
                service: "b".to_owned(),
                symbol: "sym_b".to_owned(),
                mode: TrustedOrderMode::DeclaredSyncPoints {
                    points: vec![TrustedSyncPointDecl {
                        point_id: 1,
                        name: "p".to_owned(),
                        ordering: TrustedOrderStrength::Mutex,
                        tracks_msg_id: false,
                        tracks_outcome: true,
                        tracks_value: false,
                    }],
                },
                witness: "w".to_owned(),
            },
        ],
    };
    let sa = coll.register_trusted_symbol("sym_a");
    let sb = coll.register_trusted_symbol("sym_b");
    {
        let cores = coll.split_cores();
        cores[0].record_trusted(sa, 1, 1, 1, SyncOutcome::Ok, 0, 0, None);
        cores[1].record_trusted(sb, 2, 1, 1, SyncOutcome::Ok, 0, 0, None);
    }
    let coll_arch = coll.finish(empty_outcome());
    assert!(
        validate_archive(&coll_arch).is_ok(),
        "two distinct trusted symbols with independent point_id=1 must not collide in resource_id namespace"
    );
}

#[test]
fn trusted_inventory_audit_catches_spsc_and_process_global() {
    let inv_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(TRUSTED_INVENTORY_PATH);
    let inv_text = std::fs::read_to_string(&inv_path).expect("read inventory.tsv");
    let prims = parse_inventory_str(&inv_text).expect("parse inventory.tsv");
    let missing = verify_inventory_sync_declarations(&prims, &TrustedSyncManifest::default())
        .expect("audit");
    for expected_missing in [
        "slime_audio_ring_pop",
        "slime_audio_ring_push",
        "slime_frame_push",
        "slime_alloc_count",
    ] {
        assert!(
            missing.iter().any(|s| s == expected_missing),
            "verify_inventory_sync_declarations missed concurrency/global primitive `{expected_missing}`"
        );
    }
}

#[test]
fn trusted_unused_opaque_external_is_inconclusive() {
    let mut rec = MulticoreRecorder::new(1, 4, 1);
    rec.trusted_manifest = TrustedSyncManifest {
        contracts: vec![TrustedSyncContract {
            service: "foreign".to_owned(),
            symbol: "opaque_unused".to_owned(),
            mode: TrustedOrderMode::OpaqueExternal {
                reason: "unlogged mutex".to_owned(),
            },
            witness: "w".to_owned(),
        }],
    };
    let _ = rec.register_trusted_symbol("opaque_unused");
    let unused_op = rec.finish(empty_outcome());
    assert!(matches!(
        verify_trusted_contracts(&unused_op).expect("ok"),
        TrustedCheckResult::Inconclusive { .. }
    ));
    assert!(matches!(
        ReplayScheduler::run_on_cores(&unused_op, 1, |_| Ok(()), empty_outcome),
        ReplayVerdict::Inconclusive { .. }
    ));
}

#[test]
fn codec_edge_cases_cycle_compact_overflow_state_hash_and_slimerun() {
    assert_eq!(std::mem::size_of::<CompactSyncRecord>(), 64);

    // CompactSyncRecord trusted_sym_id > u16::MAX drops and returns Inconclusive.
    let mut rec = MulticoreRecorder::new(1, 4, 1);
    rec.split_cores()[0].record_trusted(
        u32::from(u16::MAX) + 1,
        1,
        1,
        1,
        SyncOutcome::Ok,
        0,
        0,
        None,
    );
    let ovf_arch = rec.finish(empty_outcome());
    assert!(!ovf_arch.is_complete());
    assert!(matches!(
        ReplayScheduler::run_on_cores(&ovf_arch, 1, |_| Ok(()), empty_outcome),
        ReplayVerdict::Inconclusive { .. }
    ));

    // Mixed 3-node cycle across core order, resource ticket, and producer dep.
    let cycle3 = MulticoreArchive {
        header: mk_header(2, CoverageState::Complete),
        core_streams: vec![
            CoreStream {
                core_id: 0,
                dropped_events: 0,
                events: vec![
                    SyncEvent {
                        core_id: 0,
                        core_seq: 1,
                        resource_seq: 1,
                        task_id: 1,
                        resource_id: 10,
                        kind: SyncKind::AtomicStore,
                        outcome: SyncOutcome::Value(1),
                        msg_id: 0,
                        value: 1,
                        dep_core: Some(1),
                        dep_seq: Some(1),
                        trusted_sym_id: 0,
                    },
                    SyncEvent {
                        core_id: 0,
                        core_seq: 2,
                        resource_seq: 1,
                        task_id: 1,
                        resource_id: 11,
                        kind: SyncKind::AtomicLoad,
                        outcome: SyncOutcome::Value(1),
                        msg_id: 0,
                        value: 1,
                        dep_core: None,
                        dep_seq: None,
                        trusted_sym_id: 0,
                    },
                ],
            },
            CoreStream {
                core_id: 1,
                dropped_events: 0,
                events: vec![SyncEvent {
                    core_id: 1,
                    core_seq: 1,
                    resource_seq: 2,
                    task_id: 2,
                    resource_id: 11,
                    kind: SyncKind::AtomicStore,
                    outcome: SyncOutcome::Value(2),
                    msg_id: 0,
                    value: 2,
                    dep_core: None,
                    dep_seq: None,
                    trusted_sym_id: 0,
                }],
            },
        ],
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome: empty_outcome(),
    };
    assert!(validate_archive(&cycle3).is_err());

    // Self-dep, half-specified dep, resource_seq=0, core_seq gap, duplicate core_id.
    let mut bad = MulticoreArchive {
        header: mk_header(2, CoverageState::Complete),
        core_streams: vec![CoreStream {
            core_id: 0,
            dropped_events: 0,
            events: vec![SyncEvent {
                core_id: 0,
                core_seq: 1,
                resource_seq: 1,
                task_id: 1,
                resource_id: 1,
                kind: SyncKind::AtomicLoad,
                outcome: SyncOutcome::Value(0),
                msg_id: 0,
                value: 0,
                dep_core: Some(0),
                dep_seq: Some(1),
                trusted_sym_id: 0,
            }],
        }],
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome: empty_outcome(),
    };
    assert!(validate_archive(&bad).is_err());
    bad.core_streams[0].events[0].dep_seq = None;
    assert!(validate_archive(&bad).is_err());
    bad.core_streams[0].events[0].dep_core = None;
    bad.core_streams[0].events[0].resource_seq = 0;
    assert!(validate_archive(&bad).is_err());
    bad.core_streams[0].events[0].resource_seq = 1;
    bad.core_streams[0].events[0].core_seq = 2;
    assert!(validate_archive(&bad).is_err());
    bad.core_streams[0].events[0].core_seq = 1;
    let dup_stream = bad.core_streams[0].clone();
    bad.core_streams.push(dup_stream);
    assert!(validate_archive(&bad).is_err());

    // state_hash resistance to output reordering, key/value concatenation, and trap tampering.
    let h_ab_c = RunOutcome::compute_state_hash(
        &[NamedOutput {
            key: "ab".to_owned(),
            value: b"c".to_vec(),
        }],
        b"",
        None,
    );
    let h_a_bc = RunOutcome::compute_state_hash(
        &[NamedOutput {
            key: "a".to_owned(),
            value: b"bc".to_vec(),
        }],
        b"",
        None,
    );
    assert_ne!(h_ab_c, h_a_bc);
    let h_order1 = RunOutcome::compute_state_hash(
        &[
            NamedOutput {
                key: "x".to_owned(),
                value: b"1".to_vec(),
            },
            NamedOutput {
                key: "y".to_owned(),
                value: b"2".to_vec(),
            },
        ],
        b"",
        None,
    );
    let h_order2 = RunOutcome::compute_state_hash(
        &[
            NamedOutput {
                key: "y".to_owned(),
                value: b"2".to_vec(),
            },
            NamedOutput {
                key: "x".to_owned(),
                value: b"1".to_vec(),
            },
        ],
        b"",
        None,
    );
    assert_ne!(h_order1, h_order2);
    let trap_base = RecordedTrap {
        code: TrapCode::DivideByZero,
        task_id: 1,
        core_id: 0,
        at_core_seq: 1,
        message: "m".to_owned(),
    };
    let h_t1 = RunOutcome::compute_state_hash(&[], b"", Some(&trap_base));
    let mut trap_mod = trap_base.clone();
    trap_mod.at_core_seq = 2;
    let h_t2 = RunOutcome::compute_state_hash(&[], b"", Some(&trap_mod));
    assert_ne!(h_t1, h_t2);

    // Forged truncated archive with valid SHA-256 claiming huge event count rejects cleanly.
    let mut body = Vec::new();
    body.extend_from_slice(&SLMMCR01_VERSION.to_le_bytes());
    body.extend_from_slice(&[0u8; 64]); // build + iface sha
    body.extend_from_slice(&0u32.to_le_bytes()); // target_triple
    body.extend_from_slice(&0u64.to_le_bytes()); // seed
    body.extend_from_slice(&1u32.to_le_bytes()); // recorded_cores
    body.push(ReplayFidelity::Exact as u8);
    body.push(0u8); // Complete
    body.extend_from_slice(&2u32.to_le_bytes()); // manifest len
    body.extend_from_slice(b"[]");
    body.extend_from_slice(&0u32.to_le_bytes()); // sym_count
    body.extend_from_slice(&1u32.to_le_bytes()); // core_count
    body.extend_from_slice(&0u32.to_le_bytes()); // core_id
    body.extend_from_slice(&0u64.to_le_bytes()); // dropped
    body.extend_from_slice(&1_000_000u32.to_le_bytes()); // huge ev_count, zero event bytes follow
    let digest = sha256_bytes(&body);
    let mut forged = Vec::new();
    forged.extend_from_slice(SLMMCR01_MAGIC);
    forged.extend_from_slice(&body);
    forged.extend_from_slice(&digest);
    assert!(decode_multicore_bin(&forged).is_err());

    // Legacy SLMRUN01 import with Exact fidelity must still return Inconclusive.
    let legacy = from_slimerun_events(
        &SlimerunHeader {
            fidelity: ReplayFidelity::Exact,
            ..SlimerunHeader::default()
        },
        &[RunEvent {
            task_id: 1,
            kind: RunEventKind::ChanSend,
            target_id: 1,
            seq: 1,
            arg_hash: 100,
            value: 1,
        }],
    );
    assert!(matches!(
        ReplayScheduler::run_on_cores(&legacy, 1, |_| Ok(()), empty_outcome),
        ReplayVerdict::Inconclusive { .. }
    ));
}

#[test]
fn r2_escaped_tsv_backslashes_newlines_semicolons_and_malformed_escapes() {
    let manifest = TrustedSyncManifest {
        contracts: vec![
            TrustedSyncContract {
                service: "svc\\a\tb\nc\rd".to_owned(),
                symbol: "sym\\1\t2\n3\r4".to_owned(),
                mode: TrustedOrderMode::DeclaredSyncPoints {
                    points: vec![
                        TrustedSyncPointDecl {
                            point_id: 1,
                            name: "a:b;c\\d\te\nf\rg".to_owned(),
                            ordering: TrustedOrderStrength::Channel,
                            tracks_msg_id: true,
                            tracks_outcome: true,
                            tracks_value: false,
                        },
                        TrustedSyncPointDecl {
                            point_id: 2,
                            name: "second:point;name".to_owned(),
                            ordering: TrustedOrderStrength::Barrier,
                            tracks_msg_id: false,
                            tracks_outcome: true,
                            tracks_value: true,
                        },
                    ],
                },
                witness: "w\\x\ty\nz\r".to_owned(),
            },
            TrustedSyncContract {
                service: "ext".to_owned(),
                symbol: "op_sym".to_owned(),
                mode: TrustedOrderMode::OpaqueExternal {
                    reason: "r\\1:2;3\t4\n5\r6".to_owned(),
                },
                witness: "w2".to_owned(),
            },
        ],
    };
    let tsv = manifest.to_tsv();
    let parsed = TrustedSyncManifest::parse_tsv(&tsv).expect("escaped TSV must round-trip");
    assert_eq!(parsed, manifest);

    // Malformed escapes rejected.
    let bad_trailing = "service\tsymbol\tmode\tdetail\twitness\na\tb\tpure\t-\tw\\\n";
    assert!(TrustedSyncManifest::parse_tsv(bad_trailing).is_err());
    let bad_unknown = "service\tsymbol\tmode\tdetail\twitness\na\tb\tpure\t-\t\\x\n";
    assert!(TrustedSyncManifest::parse_tsv(bad_unknown).is_err());

    // DeclaredSyncPoints must reject non-TrustedSyncPoint event kind.
    let mut rec = MulticoreRecorder::new(1, 4, 1);
    rec.trusted_manifest = manifest;
    let sid = rec.register_trusted_symbol("sym\\1\t2\n3\r4");
    rec.split_cores()[0].record_trusted(sid, 1, 1, 1, SyncOutcome::Ok, 10, 0, None);
    let mut bad_kind = rec.finish(empty_outcome());
    bad_kind.core_streams[0].events[0].kind = SyncKind::LockAcquire;
    assert!(verify_trusted_contracts(&bad_kind).is_err());
}

#[test]
fn r2_prealloc_dos_cap_and_trusted_namespace_isolation_on_64_cores() {
    let mk_prefix = || {
        let mut b = Vec::new();
        b.extend_from_slice(&SLMMCR01_VERSION.to_le_bytes());
        b.extend_from_slice(&[0u8; 64]);
        b.extend_from_slice(&0u32.to_le_bytes()); // target_triple
        b.extend_from_slice(&0u64.to_le_bytes()); // seed
        b.extend_from_slice(&1u32.to_le_bytes()); // recorded_cores
        b.push(ReplayFidelity::Exact as u8);
        b.push(0u8); // Complete
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(b"[]");
        b
    };
    let check_forged = |body: Vec<u8>| {
        let digest = sha256_bytes(&body);
        let mut out = Vec::with_capacity(8 + body.len() + 32);
        out.extend_from_slice(SLMMCR01_MAGIC);
        out.extend_from_slice(&body);
        out.extend_from_slice(&digest);
        assert!(decode_multicore_bin(&out).is_err());
    };
    let mut b_sym = mk_prefix();
    b_sym.extend_from_slice(&4_096u32.to_le_bytes());
    check_forged(b_sym);
    let mut b_core = mk_prefix();
    b_core.extend_from_slice(&0u32.to_le_bytes());
    b_core.extend_from_slice(&1_024u32.to_le_bytes());
    check_forged(b_core);
    let mut b_ext = mk_prefix();
    b_ext.extend_from_slice(&0u32.to_le_bytes());
    b_ext.extend_from_slice(&0u32.to_le_bytes());
    b_ext.extend_from_slice(&262_144u32.to_le_bytes());
    check_forged(b_ext);
    let mut b_out = mk_prefix();
    b_out.extend_from_slice(&0u32.to_le_bytes());
    b_out.extend_from_slice(&0u32.to_le_bytes());
    b_out.extend_from_slice(&0u32.to_le_bytes());
    b_out.extend_from_slice(&262_144u32.to_le_bytes());
    check_forged(b_out);

    // Three independent resources sharing raw ID 1: regular (sym=0, res=1), sym_a (sym=1, res=1), sym_b (sym=2, res=1).
    let mut rec = MulticoreRecorder::new(3, 4, 1);
    rec.trusted_manifest = TrustedSyncManifest {
        contracts: vec![
            TrustedSyncContract {
                service: "a".to_owned(),
                symbol: "sym_a".to_owned(),
                mode: TrustedOrderMode::DeclaredSyncPoints {
                    points: vec![TrustedSyncPointDecl {
                        point_id: 1,
                        name: "p".to_owned(),
                        ordering: TrustedOrderStrength::Mutex,
                        tracks_msg_id: false,
                        tracks_outcome: true,
                        tracks_value: false,
                    }],
                },
                witness: "w".to_owned(),
            },
            TrustedSyncContract {
                service: "b".to_owned(),
                symbol: "sym_b".to_owned(),
                mode: TrustedOrderMode::DeclaredSyncPoints {
                    points: vec![TrustedSyncPointDecl {
                        point_id: 1,
                        name: "p".to_owned(),
                        ordering: TrustedOrderStrength::Mutex,
                        tracks_msg_id: false,
                        tracks_outcome: true,
                        tracks_value: false,
                    }],
                },
                witness: "w".to_owned(),
            },
        ],
    };
    let sa = rec.register_trusted_symbol("sym_a");
    let sb = rec.register_trusted_symbol("sym_b");
    {
        let cores = rec.split_cores();
        cores[0].record(1, 1, 1, SyncKind::AtomicStore, SyncOutcome::Value(7), 0, 7, None);
        cores[1].record_trusted(sa, 2, 1, 1, SyncOutcome::Ok, 0, 0, None);
        cores[2].record_trusted(sb, 3, 1, 1, SyncOutcome::Ok, 0, 0, None);
    }
    let arch = rec.finish(empty_outcome());
    let bin = encode_multicore_bin(&arch).expect("encode isolated namespaces");
    let dec = decode_multicore_bin(&bin).expect("decode isolated namespaces");
    for replay_cores in [1, 4, 64] {
        let v = ReplayScheduler::run_on_cores(&dec, replay_cores, |_| Ok(()), empty_outcome);
        assert!(v.is_exact_match(), "cores={replay_cores}: {v:?}");
    }
}
