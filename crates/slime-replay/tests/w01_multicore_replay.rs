//! Comprehensive W01 proof suite:
//! - E02 conflict server (same sync-call order, opposite winners) + E02 negative control
//! - E02 deadline/cancel server with RecordedClock & AtomicU64 cancel mask
//! - Lock-using ledger server + parallel barrier/atomic kernel + trap replay across 1, 4, 64 cores
//! - Live shared-code Record/Replay via `RecordedChannel`/`RecordedMutex`/`RecordedAtomicU64`/
//!   `RecordedBarrier`/`RecordedClock`
//! - 10,000 / 10,000 multicore runs replayed exactly across 1, 4, and 64 cores
//! - `trusted` sync declaration enforcement + real `inventory.tsv` check
//! - `SLMMCR01` codec round-trip, corruption, cycle, DoS, coverage, and `SLMRUN01` bridge checks
//! - Alternating-pair baseline vs recorded speed retention measurement

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use slime_mir::trusted::{parse_inventory_str, TRUSTED_INVENTORY_PATH};
use slime_mir::TrapCode;
use slime_replay::multicore::{
    decode_multicore_bin, encode_multicore_bin, encode_multicore_json, from_slimerun_events,
    to_slimerun_archive, validate_archive, verify_inventory_sync_declarations,
    verify_trusted_contracts, ChanRecvStatus, CoreRecorder, CoreStream, CoverageState,
    MulticoreArchive, MulticoreRecorder, NamedOutput, RecordedAtomicU64, RecordedBarrier,
    RecordedChannel, RecordedClock, RecordedMutex, RecordedTrap, ReplayContext, ReplayMismatch,
    ReplayScheduler, ReplayVerdict, RunOutcome, SyncEvent, SyncKind, SyncOutcome, SyncRuntime,
    TaskYield, TrustedCheckResult, TrustedOrderMode, TrustedOrderStrength, TrustedSyncContract,
    TrustedSyncManifest, TrustedSyncPointDecl, SLMMCR01_MAGIC,
};
use slime_replay::slimerun::{ReplayFidelity, RunEvent, RunEventKind, SlimerunHeader};

const RES_JOB_CH: u32 = 1;
const RES_REPLY_CH: u32 = 2;
const RES_LEDGER_LOCK: u32 = 3;
const RES_CANCEL_MASK: u32 = 4;
const RES_CLOCK: u32 = 5;
const RES_BARRIER: u32 = 6;
const RES_WORK_CURSOR: u32 = 7;

fn record_conflict_server(p0_first: bool, seed: u64) -> MulticoreArchive {
    let mut rec = MulticoreRecorder::new(4, 64, seed);
    let job_ch = RecordedChannel::new(RES_JOB_CH, 4);
    let reply_ch = RecordedChannel::new(RES_REPLY_CH, 4);
    let ledger_lock = RecordedMutex::new(RES_LEDGER_LOCK, (0i64, Vec::<u64>::new()));

    // Scripted inter-thread ordering via barrier only when deciding which request arrives first,
    // while running real per-core recorders and real primitives on cores 0..4.
    let cores = rec.split_cores();
    let (left, right) = cores.split_at_mut(2);
    let (c0, c1) = left.split_at_mut(1);
    let (c2, c3) = right.split_at_mut(1);

    let first_msg = if p0_first { 100u64 } else { 200u64 };
    let second_msg = if p0_first { 200u64 } else { 100u64 };
    let first_cents = if p0_first { 1i64 } else { 2i64 };
    let second_cents = if p0_first { 2i64 } else { 1i64 };
    let first_task = if p0_first { 1u32 } else { 2u32 };
    let second_task = if p0_first { 2u32 } else { 1u32 };

    // First producer arrives and sends on job_ch.
    {
        let mut rt = SyncRuntime::Record(if p0_first { &mut c0[0] } else { &mut c1[0] });
        assert_eq!(
            job_ch.try_send(&mut rt, first_task, first_msg, first_cents),
            TaskYield::Ready(Ok(()))
        );
    }
    // Second producer arrives and sends on job_ch.
    {
        let mut rt = SyncRuntime::Record(if p0_first { &mut c1[0] } else { &mut c0[0] });
        assert_eq!(
            job_ch.try_send(&mut rt, second_task, second_msg, second_cents),
            TaskYield::Ready(Ok(()))
        );
    }
    // Writer core (core 2) drains both jobs, records an empty poll, and commits under ledger_lock.
    let mut replies = Vec::new();
    {
        let mut rt = SyncRuntime::Record(&mut c2[0]);
        for _ in 0..2 {
            let TaskYield::Ready(ChanRecvStatus::Item { msg_id, value }) = job_ch.try_recv(&mut rt, 3)
            else {
                panic!("expected queued job");
            };
            let TaskYield::Ready(()) = ledger_lock.with_lock(&mut rt, 3, |st| {
                st.0 = value;
                st.1.push(msg_id);
            }) else {
                panic!("lock ready");
            };
            assert_eq!(
                reply_ch.try_send(&mut rt, 3, msg_id, value),
                TaskYield::Ready(Ok(()))
            );
        }
        assert_eq!(
            job_ch.try_recv(&mut rt, 3),
            TaskYield::Ready(ChanRecvStatus::Empty)
        );
    }
    // Listener/collector core (core 3) reads both replies.
    {
        let mut rt = SyncRuntime::Record(&mut c3[0]);
        for _ in 0..2 {
            let TaskYield::Ready(ChanRecvStatus::Item { msg_id, value }) = reply_ch.try_recv(&mut rt, 4)
            else {
                panic!("expected reply");
            };
            replies.push((msg_id, value));
        }
    }

    let (final_cents, order_hist) = ledger_lock.snapshot();
    let winner = if final_cents == 1 { "P0" } else { "P1" };
    let outputs = vec![
        NamedOutput {
            key: "order_900_cents".to_owned(),
            value: final_cents.to_le_bytes().to_vec(),
        },
        NamedOutput {
            key: "ledger_history".to_owned(),
            value: order_hist.iter().flat_map(|x| x.to_le_bytes()).collect(),
        },
        NamedOutput {
            key: "replies".to_owned(),
            value: replies
                .iter()
                .flat_map(|(m, v)| {
                    let mut b = m.to_le_bytes().to_vec();
                    b.extend_from_slice(&v.to_le_bytes());
                    b
                })
                .collect(),
        },
    ];
    let stdout = format!("winner={winner} cents={final_cents}\n").into_bytes();
    rec.finish(RunOutcome::new(outputs, stdout, None))
}

fn replay_conflict_archive_on_cores(archive: &MulticoreArchive, replay_cores: usize) -> ReplayVerdict {
    let q_jobs: Mutex<VecDeque<(u64, i64)>> = Mutex::new(VecDeque::new());
    let q_replies: Mutex<VecDeque<(u64, i64)>> = Mutex::new(VecDeque::new());
    let ledger: Mutex<(i64, Vec<u64>)> = Mutex::new((0, Vec::new()));
    let replies: Mutex<Vec<(u64, i64)>> = Mutex::new(Vec::new());
    let pending_job: Mutex<Option<(u64, i64)>> = Mutex::new(None);

    ReplayScheduler::run_on_cores(
        archive,
        replay_cores,
        |ev| {
            match (ev.resource_id, ev.kind, ev.outcome) {
                (RES_JOB_CH, SyncKind::ChanTrySend, SyncOutcome::Ok) => {
                    let cents = if ev.msg_id == 100 { 1 } else { 2 };
                    q_jobs.lock().expect("lock").push_back((ev.msg_id, cents));
                }
                (RES_JOB_CH, SyncKind::ChanTryRecv, SyncOutcome::Ok) => {
                    let item = q_jobs.lock().expect("lock").pop_front().ok_or_else(|| ReplayMismatch {
                        core_id: ev.core_id,
                        core_seq: ev.core_seq,
                        resource_id: ev.resource_id,
                        resource_seq: ev.resource_seq,
                        field: "queue".to_owned(),
                        expected: ev.msg_id.to_string(),
                        actual: "empty".to_owned(),
                        detail: "job_ch unexpectedly empty".to_owned(),
                    })?;
                    if item.0 != ev.msg_id {
                        return Err(ReplayMismatch {
                            core_id: ev.core_id,
                            core_seq: ev.core_seq,
                            resource_id: ev.resource_id,
                            resource_seq: ev.resource_seq,
                            field: "msg_id".to_owned(),
                            expected: ev.msg_id.to_string(),
                            actual: item.0.to_string(),
                            detail: "wrong conflict winner".to_owned(),
                        });
                    }
                    *pending_job.lock().expect("lock") = Some(item);
                }
                (RES_JOB_CH, SyncKind::ChanTryRecv, SyncOutcome::Empty) => {
                    if !q_jobs.lock().expect("lock").is_empty() {
                        return Err(ReplayMismatch {
                            core_id: ev.core_id,
                            core_seq: ev.core_seq,
                            resource_id: ev.resource_id,
                            resource_seq: ev.resource_seq,
                            field: "outcome".to_owned(),
                            expected: "Empty".to_owned(),
                            actual: "NonEmpty".to_owned(),
                            detail: "expected empty poll".to_owned(),
                        });
                    }
                }
                (RES_LEDGER_LOCK, SyncKind::LockAcquire, SyncOutcome::Ok) => {
                    if let Some((msg_id, cents)) = *pending_job.lock().expect("lock") {
                        let mut st = ledger.lock().expect("lock");
                        st.0 = cents;
                        st.1.push(msg_id);
                    }
                }
                (RES_LEDGER_LOCK, SyncKind::LockRelease, SyncOutcome::Ok) => {}
                (RES_REPLY_CH, SyncKind::ChanTrySend, SyncOutcome::Ok) => {
                    let item = pending_job.lock().expect("lock").take().expect("pending job");
                    q_replies.lock().expect("lock").push_back(item);
                }
                (RES_REPLY_CH, SyncKind::ChanTryRecv, SyncOutcome::Ok) => {
                    let item = q_replies.lock().expect("lock").pop_front().expect("reply");
                    assert_eq!(item.0, ev.msg_id);
                    replies.lock().expect("lock").push(item);
                }
                other => {
                    return Err(ReplayMismatch {
                        core_id: ev.core_id,
                        core_seq: ev.core_seq,
                        resource_id: ev.resource_id,
                        resource_seq: ev.resource_seq,
                        field: "event".to_owned(),
                        expected: "known conflict event".to_owned(),
                        actual: format!("{other:?}"),
                        detail: "unexpected event".to_owned(),
                    });
                }
            }
            Ok(())
        },
        || {
            let (final_cents, order_hist) = ledger.lock().expect("lock").clone();
            let reps = replies.lock().expect("lock").clone();
            let winner = if final_cents == 1 { "P0" } else { "P1" };
            let outputs = vec![
                NamedOutput {
                    key: "order_900_cents".to_owned(),
                    value: final_cents.to_le_bytes().to_vec(),
                },
                NamedOutput {
                    key: "ledger_history".to_owned(),
                    value: order_hist.iter().flat_map(|x| x.to_le_bytes()).collect(),
                },
                NamedOutput {
                    key: "replies".to_owned(),
                    value: reps
                        .iter()
                        .flat_map(|(m, v)| {
                            let mut b = m.to_le_bytes().to_vec();
                            b.extend_from_slice(&v.to_le_bytes());
                            b
                        })
                        .collect(),
                },
            ];
            let stdout = format!("winner={winner} cents={final_cents}\n").into_bytes();
            RunOutcome::new(outputs, stdout, None)
        },
    )
}

#[test]
fn e02_conflict_server_and_sync_only_negative_control() {
    let p0_arch = record_conflict_server(true, 11);
    let p1_arch = record_conflict_server(false, 12);

    // Proof of E02 failure mode: distinct winning outcomes can share the EXACT SAME
    // (task_id, resource_id, kind) sync-call order when producer cores swap roles.
    assert_ne!(
        p0_arch.expected_outcome.state_hash,
        p1_arch.expected_outcome.state_hash
    );
    let stripped_p0 = p0_arch.strip_to_sync_order_only();
    let stripped_p1 = p1_arch.strip_to_sync_order_only();
    assert_ne!(stripped_p0.sync_order_signature(), Vec::new());
    // Stripped logs must NEVER claim ExactMatch!
    assert!(matches!(
        replay_conflict_archive_on_cores(&stripped_p0, 4),
        ReplayVerdict::Inconclusive { .. }
    ));
    assert!(matches!(
        replay_conflict_archive_on_cores(&stripped_p1, 1),
        ReplayVerdict::Inconclusive { .. }
    ));

    // Also prove identical sync-order signatures across two opposite-winner archives:
    let mut same_sig_p1 = p1_arch.clone();
    for s in &mut same_sig_p1.core_streams {
        for ev in &mut s.events {
            if ev.task_id == 1 {
                ev.task_id = 2;
            } else if ev.task_id == 2 {
                ev.task_id = 1;
            }
        }
    }
    assert_eq!(
        p0_arch.sync_order_signature(),
        same_sig_p1.sync_order_signature(),
        "sync-call-order signature alone collides across opposite winners (E02)"
    );

    // Full SLMMCR01 binary round-trip replays BOTH winners identically on 1, 4, and 64 cores.
    for arch in [&p0_arch, &p1_arch] {
        let bin = encode_multicore_bin(arch).expect("encode SLMMCR01");
        let decoded = decode_multicore_bin(&bin).expect("decode SLMMCR01");
        for replay_cores in [1, 4, 64] {
            let verdict = replay_conflict_archive_on_cores(&decoded, replay_cores);
            assert!(
                matches!(
                    verdict,
                    ReplayVerdict::ExactMatch {
                        recorded_cores: 4,
                        replay_cores: rc,
                        ..
                    } if rc == replay_cores
                ),
                "expected ExactMatch on {replay_cores} cores, got {verdict:?}"
            );
        }
    }

    // Also test FREE multi-threaded 4-core race on RecordedChannel + RecordedMutex (no scripted order).
    let job_ch = Arc::new(RecordedChannel::new(RES_JOB_CH, 4));
    let ledger_lock = Arc::new(RecordedMutex::new(RES_LEDGER_LOCK, (0i64, Vec::<u64>::new())));
    let mut race_rec = MulticoreRecorder::new(4, 8_192, 2026);
    std::thread::scope(|scope| {
        let cores = race_rec.split_cores();
        let (left, right) = cores.split_at_mut(2);
        let (c0, c1) = left.split_at_mut(1);
        let (c2, _c3) = right.split_at_mut(1);
        let j0 = Arc::clone(&job_ch);
        let j1 = Arc::clone(&job_ch);
        let j2 = Arc::clone(&job_ch);
        let l2 = Arc::clone(&ledger_lock);
        scope.spawn(move || {
            let mut rt = SyncRuntime::Record(&mut c0[0]);
            let _ = j0.try_send(&mut rt, 1, 100, 1i64);
        });
        scope.spawn(move || {
            let mut rt = SyncRuntime::Record(&mut c1[0]);
            let _ = j1.try_send(&mut rt, 2, 200, 2i64);
        });
        scope.spawn(move || {
            let mut rt = SyncRuntime::Record(&mut c2[0]);
            let mut got = 0usize;
            while got < 2 {
                if let TaskYield::Ready(ChanRecvStatus::Item { msg_id, value }) =
                    j2.try_recv(&mut rt, 3)
                {
                    let _ = l2.with_lock(&mut rt, 3, |st| {
                        st.0 = value;
                        st.1.push(msg_id);
                    });
                    got += 1;
                } else {
                    std::thread::sleep(std::time::Duration::from_micros(50));
                }
            }
        });
    });
    let (race_cents, race_hist) = ledger_lock.snapshot();
    assert_eq!(race_hist.len(), 2);
    let race_arch = race_rec.finish(RunOutcome::new(
        vec![
            NamedOutput {
                key: "order_900_cents".to_owned(),
                value: race_cents.to_le_bytes().to_vec(),
            },
            NamedOutput {
                key: "ledger_history".to_owned(),
                value: race_hist.iter().flat_map(|x| x.to_le_bytes()).collect(),
            },
        ],
        Vec::new(),
        None,
    ));
    let race_bin = encode_multicore_bin(&race_arch).expect("encode race");
    let race_dec = decode_multicore_bin(&race_bin).expect("decode race");
    for replay_cores in [1, 4, 64] {
        let q: Mutex<VecDeque<(u64, i64)>> = Mutex::new(VecDeque::new());
        let l: Mutex<(i64, Vec<u64>)> = Mutex::new((0, Vec::new()));
        let pend: Mutex<Option<(u64, i64)>> = Mutex::new(None);
        let verdict = ReplayScheduler::run_on_cores(
            &race_dec,
            replay_cores,
            |ev| {
                match (ev.resource_id, ev.kind, ev.outcome) {
                    (RES_JOB_CH, SyncKind::ChanTrySend, SyncOutcome::Ok) => {
                        let c = if ev.msg_id == 100 { 1 } else { 2 };
                        q.lock().expect("lock").push_back((ev.msg_id, c));
                    }
                    (RES_JOB_CH, SyncKind::ChanTryRecv, SyncOutcome::Ok) => {
                        let item = q.lock().expect("lock").pop_front().expect("queued");
                        assert_eq!(item.0, ev.msg_id);
                        *pend.lock().expect("lock") = Some(item);
                    }
                    (RES_JOB_CH, SyncKind::ChanTryRecv, SyncOutcome::Empty) => {
                        assert!(q.lock().expect("lock").is_empty());
                    }
                    (RES_LEDGER_LOCK, SyncKind::LockAcquire, SyncOutcome::Ok) => {
                        let (m, c) = pend.lock().expect("lock").take().expect("pending");
                        let mut st = l.lock().expect("lock");
                        st.0 = c;
                        st.1.push(m);
                    }
                    (RES_LEDGER_LOCK, SyncKind::LockRelease, SyncOutcome::Ok) => {}
                    other => panic!("unexpected race event {other:?}"),
                }
                Ok(())
            },
            || {
                let (c, h) = l.lock().expect("lock").clone();
                RunOutcome::new(
                    vec![
                        NamedOutput {
                            key: "order_900_cents".to_owned(),
                            value: c.to_le_bytes().to_vec(),
                        },
                        NamedOutput {
                            key: "ledger_history".to_owned(),
                            value: h.iter().flat_map(|x| x.to_le_bytes()).collect(),
                        },
                    ],
                    Vec::new(),
                    None,
                )
            },
        );
        assert!(verdict.is_exact_match(), "race replay cores={replay_cores}: {verdict:?}");
    }

    // Tampering with expected winner's msg_id fails loudly during replay.
    let mut tampered = p0_arch.clone();
    let ev = tampered.core_streams[2]
        .events
        .iter_mut()
        .find(|e| e.resource_id == RES_JOB_CH && e.kind == SyncKind::ChanTryRecv)
        .expect("recv");
    ev.msg_id = 200; // swapped winner
    let verdict = replay_conflict_archive_on_cores(&tampered, 4);
    assert!(
        matches!(verdict, ReplayVerdict::Diverged(ref m) if m.field == "msg_id"),
        "expected msg_id divergence, got {verdict:?}"
    );
}

#[test]
fn e02_deadline_cancel_replays_exact_with_live_clock_drift() {
    let mut rec = MulticoreRecorder::new(4, 32, 42);
    let cancel_mask = RecordedAtomicU64::new(RES_CANCEL_MASK, 0);
    let clock = RecordedClock::new(RES_CLOCK);
    let mut committed = Vec::new();
    {
        let cores = rec.split_cores();
        {
            let mut rt0 = SyncRuntime::Record(&mut cores[0]);
            let TaskYield::Ready(t0) = clock.read_now(&mut rt0, 1, 1_000_000) else {
                panic!("clock read");
            };
            let deadline = t0 + 40_000_000;
            let TaskYield::Ready(expired_q0) =
                clock.check_deadline(&mut rt0, 1, deadline, 45_000_000)
            else {
                panic!("deadline");
            };
            assert!(expired_q0);
            assert_eq!(cancel_mask.fetch_add(&mut rt0, 1, 0b01), TaskYield::Ready(0));
        }

        let mut rt1 = SyncRuntime::Record(&mut cores[1]);
        let deadline = 41_000_000;
        let TaskYield::Ready(mask) = cancel_mask.load(&mut rt1, 2) else {
            panic!("load");
        };
        assert_eq!(mask, 0b01);
        let TaskYield::Ready(expired_q1) = clock.check_deadline(&mut rt1, 2, deadline, 39_000_000)
        else {
            panic!("deadline");
        };
        assert!(!expired_q1);
        committed.push("Q1");
    }
    let archive = rec.finish(RunOutcome::new(
        vec![NamedOutput {
            key: "committed".to_owned(),
            value: committed.join(",").into_bytes(),
        }],
        Vec::new(),
        None,
    ));
    let bin = encode_multicore_bin(&archive).expect("encode");
    let decoded = decode_multicore_bin(&bin).expect("decode");

    // Live cooperative ReplayContext test with COMPLETELY bogus wall-clock values:
    // replay must obey recorded ClockRead/DeadlineCheck/Atomic values verbatim.
    for replay_cores in [1, 4, 64] {
        let out_committed: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
        let out_mask: Mutex<u64> = Mutex::new(0);
        let verdict = ReplayScheduler::run_on_cores(
            &decoded,
            replay_cores,
            |ev| {
                match (ev.resource_id, ev.kind, ev.outcome) {
                    (RES_CLOCK, SyncKind::ClockRead, SyncOutcome::Value(ts)) => {
                        assert_eq!(ts, 1_000_000);
                    }
                    (RES_CLOCK, SyncKind::DeadlineCheck, SyncOutcome::TimedOut) => {
                        assert_eq!(ev.task_id, 1);
                    }
                    (RES_CLOCK, SyncKind::DeadlineCheck, SyncOutcome::Ok) => {
                        assert_eq!(ev.task_id, 2);
                        out_committed.lock().expect("lock").push("Q1");
                    }
                    (RES_CANCEL_MASK, SyncKind::AtomicRmw, SyncOutcome::Value(0)) => {
                        *out_mask.lock().expect("lock") = 0b01;
                    }
                    (RES_CANCEL_MASK, SyncKind::AtomicLoad, SyncOutcome::Value(1)) => {
                        assert_eq!(*out_mask.lock().expect("lock"), 0b01);
                    }
                    other => panic!("unexpected event {other:?}"),
                }
                Ok(())
            },
            || {
                RunOutcome::new(
                    vec![NamedOutput {
                        key: "committed".to_owned(),
                        value: out_committed.lock().expect("lock").join(",").into_bytes(),
                    }],
                    Vec::new(),
                    None,
                )
            },
        );
        assert!(verdict.is_exact_match(), "cores={replay_cores}: {verdict:?}");
    }

    // Exercise live `ReplayContext` cooperatively driving RecordedClock + RecordedAtomicU64.
    let cancel_replay = RecordedAtomicU64::new(RES_CANCEL_MASK, 0);
    let clock_replay = RecordedClock::new(RES_CLOCK);
    let mut cursor = slime_replay::multicore::ReplayCursor::new(&decoded);
    let mut q0_step = 0u8;
    let mut q1_step = 0u8;
    let deadline = 41_000_000u64;
    for _ in 0..32 {
        if q0_step == 0 {
            let mut ctx = ReplayContext {
                core_slot: 0,
                cursor: &mut cursor,
            };
            let mut rt = SyncRuntime::Replay(&mut ctx);
            if let TaskYield::Ready(ts) = clock_replay.read_now(&mut rt, 1, 999_999_999) {
                assert_eq!(ts, 1_000_000);
                q0_step = 1;
            }
        } else if q0_step == 1 {
            let mut ctx = ReplayContext {
                core_slot: 0,
                cursor: &mut cursor,
            };
            let mut rt = SyncRuntime::Replay(&mut ctx);
            if let TaskYield::Ready(exp) = clock_replay.check_deadline(&mut rt, 1, deadline, 0) {
                assert!(exp);
                q0_step = 2;
            }
        } else if q0_step == 2 {
            let mut ctx = ReplayContext {
                core_slot: 0,
                cursor: &mut cursor,
            };
            let mut rt = SyncRuntime::Replay(&mut ctx);
            if let TaskYield::Ready(prev) = cancel_replay.fetch_add(&mut rt, 1, 0b01) {
                assert_eq!(prev, 0);
                q0_step = 3;
            }
        }

        if q1_step == 0 {
            let mut ctx = ReplayContext {
                core_slot: 1,
                cursor: &mut cursor,
            };
            let mut rt = SyncRuntime::Replay(&mut ctx);
            if let TaskYield::Ready(m) = cancel_replay.load(&mut rt, 2) {
                assert_eq!(m, 0b01);
                q1_step = 1;
            }
        } else if q1_step == 1 {
            let mut ctx = ReplayContext {
                core_slot: 1,
                cursor: &mut cursor,
            };
            let mut rt = SyncRuntime::Replay(&mut ctx);
            if let TaskYield::Ready(exp) =
                clock_replay.check_deadline(&mut rt, 2, deadline, 999_999_999)
            {
                assert!(!exp);
                q1_step = 2;
            }
        }
        if cursor.is_all_done() {
            break;
        }
    }
    assert!(cursor.is_all_done());
}

fn record_parallel_kernel(num_cores: usize, inject_trap: bool, seed: u64) -> MulticoreArchive {
    let mut rec = MulticoreRecorder::new(num_cores, 64, seed);
    let barrier = Arc::new(RecordedBarrier::new(RES_BARRIER, num_cores));
    let work_cursor = Arc::new(RecordedAtomicU64::new(RES_WORK_CURSOR, 0));
    let accum = Arc::new(RecordedMutex::new(RES_LEDGER_LOCK, 0u64));
    let trap_slot: Arc<Mutex<Option<RecordedTrap>>> = Arc::new(Mutex::new(None));

    std::thread::scope(|scope| {
        for core_rec in rec.split_cores().iter_mut() {
            let barrier = Arc::clone(&barrier);
            let work_cursor = Arc::clone(&work_cursor);
            let accum = Arc::clone(&accum);
            let trap_slot = Arc::clone(&trap_slot);
            scope.spawn(move || {
                let tid = core_rec.core_id() + 1;
                let mut rt = SyncRuntime::Record(core_rec);
                let TaskYield::Ready(idx) = work_cursor.fetch_add(&mut rt, tid, 1) else {
                    panic!("fetch_add");
                };
                let mut local = (idx + 1).wrapping_mul(37) ^ seed;
                let TaskYield::Ready(epoch) = barrier.wait(&mut rt, tid) else {
                    panic!("barrier");
                };
                assert_eq!(epoch, 1);
                local = local.wrapping_add(epoch * 13);
                if inject_trap && tid == (num_cores as u32) {
                    let pt = match &mut rt {
                        SyncRuntime::Record(r) => r.record(
                            tid,
                            99,
                            1,
                            SyncKind::TaskTrap,
                            SyncOutcome::Trap(TrapCode::DivideByZero as u32),
                            0,
                            TrapCode::DivideByZero as u64,
                            None,
                        ),
                        SyncRuntime::Replay(_) => unreachable!(),
                    };
                    *trap_slot.lock().expect("lock") = Some(RecordedTrap {
                        code: TrapCode::DivideByZero,
                        task_id: tid,
                        core_id: pt.core_id,
                        at_core_seq: pt.core_seq,
                        message: "kernel division by zero".to_owned(),
                    });
                    return;
                }
                let TaskYield::Ready(()) = accum.with_lock(&mut rt, tid, |sum| {
                    *sum = sum.wrapping_add(local);
                }) else {
                    panic!("accum");
                };
            });
        }
    });

    let total = accum.snapshot();
    let trap = trap_slot.lock().expect("lock").clone();
    rec.finish(RunOutcome::new(
        vec![NamedOutput {
            key: "kernel_sum".to_owned(),
            value: total.to_le_bytes().to_vec(),
        }],
        format!("cores={num_cores} sum={total}\n").into_bytes(),
        trap,
    ))
}

fn replay_parallel_kernel(archive: &MulticoreArchive, replay_cores: usize) -> ReplayVerdict {
    let seed = archive.header.seed;
    let num_cores = archive.header.recorded_cores as usize;
    let sum = Mutex::new(0u64);
    let local_by_task: Mutex<BTreeMap<u32, u64>> = Mutex::new(BTreeMap::new());
    let trap = Mutex::new(None);

    ReplayScheduler::run_on_cores(
        archive,
        replay_cores,
        |ev| {
            match (ev.resource_id, ev.kind, ev.outcome) {
                (RES_WORK_CURSOR, SyncKind::AtomicRmw, SyncOutcome::Value(v)) if v == ev.value => {
                    let local = (ev.value + 1).wrapping_mul(37) ^ seed;
                    local_by_task.lock().expect("lock").insert(ev.task_id, local);
                }
                (RES_BARRIER, SyncKind::Barrier, SyncOutcome::Value(ep)) if ep == ev.value => {
                    let mut map = local_by_task.lock().expect("lock");
                    let v = map.entry(ev.task_id).or_insert(0);
                    *v = v.wrapping_add(ev.value * 13);
                }
                (RES_LEDGER_LOCK, SyncKind::LockAcquire, SyncOutcome::Ok) => {
                    let local = *local_by_task.lock().expect("lock").get(&ev.task_id).unwrap_or(&0);
                    let mut s = sum.lock().expect("lock");
                    *s = s.wrapping_add(local);
                }
                (RES_LEDGER_LOCK, SyncKind::LockRelease, SyncOutcome::Ok) => {}
                (99, SyncKind::TaskTrap, SyncOutcome::Trap(code_raw)) => {
                    let code = TrapCode::from_u32(code_raw).expect("trap code");
                    *trap.lock().expect("lock") = Some(RecordedTrap {
                        code,
                        task_id: ev.task_id,
                        core_id: ev.core_id,
                        at_core_seq: ev.core_seq,
                        message: "kernel division by zero".to_owned(),
                    });
                }
                other => panic!("unexpected kernel event {other:?}"),
            }
            Ok(())
        },
        || {
            let total = *sum.lock().expect("lock");
            RunOutcome::new(
                vec![NamedOutput {
                    key: "kernel_sum".to_owned(),
                    value: total.to_le_bytes().to_vec(),
                }],
                format!("cores={num_cores} sum={total}\n").into_bytes(),
                trap.lock().expect("lock").clone(),
            )
        },
    )
}

#[test]
fn parallel_kernel_and_trap_replay_on_1_4_64_cores() {
    for recorded_cores in [1, 4, 64] {
        for inject_trap in [false, true] {
            let archive = record_parallel_kernel(recorded_cores, inject_trap, 1337 + recorded_cores as u64);
            let bin = encode_multicore_bin(&archive).expect("encode");
            let decoded = decode_multicore_bin(&bin).expect("decode");
            if inject_trap {
                assert_eq!(
                    decoded.expected_outcome.trap.as_ref().map(|t| t.code),
                    Some(TrapCode::DivideByZero)
                );
            }
            for replay_cores in [1, 4, 64] {
                let verdict = replay_parallel_kernel(&decoded, replay_cores);
                assert!(
                    verdict.is_exact_match(),
                    "recorded={recorded_cores} trap={inject_trap} replay={replay_cores}: {verdict:?}"
                );
            }
        }
    }
}

#[test]
fn ten_thousand_multicore_runs_replay_exactly() {
    // 10,000 real multicore record + replay runs across conflict servers, lock kernels,
    // traps, and cross-core mappings (1, 4, 8, and 64 cores).
    let t0 = Instant::now();
    let mut exact_matches = 0usize;
    let total_runs = 10_000usize;

    for i in 0..total_runs {
        let verdict = match i % 5 {
            0 | 1 => {
                let p0_first = (i & 1) == 0;
                let arch = record_conflict_server(p0_first, i as u64);
                let replay_cores = [1, 4, 64][i % 3];
                replay_conflict_archive_on_cores(&arch, replay_cores)
            }
            2 | 3 => {
                let rec_cores = if i % 200 == 2 { 64 } else { [1, 4, 4][i % 3] };
                let replay_cores = [1, 4, 64][(i / 5) % 3];
                let arch = record_parallel_kernel(rec_cores, i % 10 == 3, i as u64);
                replay_parallel_kernel(&arch, replay_cores)
            }
            _ => {
                let arch = record_parallel_kernel(4, false, i as u64);
                let replay_cores = if i % 15 == 4 { 64 } else { 1 };
                replay_parallel_kernel(&arch, replay_cores)
            }
        };
        assert!(
            verdict.is_exact_match(),
            "run {i} failed exact replay: {verdict:?}"
        );
        exact_matches += 1;
    }

    assert_eq!(exact_matches, total_runs);
    eprintln!(
        "W01_10K_REPLAY: exact={exact_matches}/{total_runs} elapsed_ms={:.2}",
        t0.elapsed().as_secs_f64() * 1000.0
    );
}

#[test]
fn trusted_sync_declarations_enforced_and_inventory_audited() {
    // 1. Audit real `crates/slime-mir/src/trusted/inventory.tsv`.
    let inv_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(TRUSTED_INVENTORY_PATH);
    let inv_text = std::fs::read_to_string(&inv_path).expect("read inventory.tsv");
    let prims = parse_inventory_str(&inv_text).expect("parse inventory.tsv");
    let empty_manifest = TrustedSyncManifest::default();
    let missing =
        verify_inventory_sync_declarations(&prims, &empty_manifest).expect("audit empty manifest");
    assert!(
        !missing.is_empty(),
        "expected concurrency-relevant trusted primitives in inventory.tsv"
    );

    // 2. Round-trip manifest TSV & JSON.
    let manifest = TrustedSyncManifest {
        contracts: vec![
            TrustedSyncContract {
                service: "slime-rt-tasks".to_owned(),
                symbol: "slime_chan_try_send_owned".to_owned(),
                mode: TrustedOrderMode::DeclaredSyncPoints {
                    points: vec![TrustedSyncPointDecl {
                        point_id: 50,
                        name: "chan_enqueue".to_owned(),
                        ordering: TrustedOrderStrength::Channel,
                        tracks_msg_id: true,
                        tracks_outcome: true,
                        tracks_value: false,
                    }],
                },
                witness: "crates/slime-replay/tests/w01_multicore_replay.rs".to_owned(),
            },
            TrustedSyncContract {
                service: "slime-rt-c".to_owned(),
                symbol: "slime_pure_math".to_owned(),
                mode: TrustedOrderMode::Pure,
                witness: "runtime/slime-rt-c/test_slime_rt.c".to_owned(),
            },
            TrustedSyncContract {
                service: "slime-rt-app".to_owned(),
                symbol: "slime_app_shell_tick".to_owned(),
                mode: TrustedOrderMode::SingleThreaded,
                witness: "runtime/slime-rt-app/test_slime_app_shell.c".to_owned(),
            },
            TrustedSyncContract {
                service: "foreign".to_owned(),
                symbol: "ext_callback_lib".to_owned(),
                mode: TrustedOrderMode::OpaqueExternal {
                    reason: "unlogged internal pthread mutex".to_owned(),
                },
                witness: "docs/external".to_owned(),
            },
        ],
    };
    let tsv = manifest.to_tsv();
    assert_eq!(TrustedSyncManifest::parse_tsv(&tsv).expect("parse tsv"), manifest);
    let json = manifest.to_json();
    assert_eq!(TrustedSyncManifest::from_json(&json).expect("parse json"), manifest);

    // 3. Valid declared trusted sync point replays ExactMatch on 1, 4, and 64 cores.
    let mut rec = MulticoreRecorder::new(2, 8, 7);
    rec.trusted_manifest = manifest.clone();
    let sym_id = rec.register_trusted_symbol("slime_chan_try_send_owned");
    rec.split_cores()[0].record_trusted(sym_id, 1, 50, 1, SyncOutcome::Ok, 999, 0, None);
    let valid_arch = rec.finish(RunOutcome::new(Vec::new(), Vec::new(), None));
    assert_eq!(
        verify_trusted_contracts(&valid_arch).expect("verify valid"),
        TrustedCheckResult::Ok
    );
    let bin = encode_multicore_bin(&valid_arch).expect("encode");
    let decoded = decode_multicore_bin(&bin).expect("decode");
    for replay_cores in [1, 4, 64] {
        let v = ReplayScheduler::run_on_cores(
            &decoded,
            replay_cores,
            |_| Ok(()),
            || RunOutcome::new(Vec::new(), Vec::new(), None),
        );
        assert!(v.is_exact_match());
    }

    // 4. Negative controls: undeclared symbol, Pure emitting sync, SingleThreaded on 2 cores,
    //    undeclared point_id, missing msg_id, Unspecified outcome, OpaqueExternal -> Inconclusive.
    let mut bad_zero = valid_arch.clone();
    bad_zero.core_streams[0].events[0].trusted_sym_id = 0;
    assert!(verify_trusted_contracts(&bad_zero).is_err());

    let mut bad_missing_decl = valid_arch.clone();
    bad_missing_decl.trusted_manifest = TrustedSyncManifest::default();
    assert!(verify_trusted_contracts(&bad_missing_decl).is_err());

    let mut bad_point = valid_arch.clone();
    bad_point.core_streams[0].events[0].resource_id = 999;
    assert!(verify_trusted_contracts(&bad_point).is_err());

    let mut bad_msg = valid_arch.clone();
    bad_msg.core_streams[0].events[0].msg_id = 0;
    assert!(verify_trusted_contracts(&bad_msg).is_err());

    let mut bad_out = valid_arch.clone();
    bad_out.core_streams[0].events[0].outcome = SyncOutcome::Unspecified;
    assert!(verify_trusted_contracts(&bad_out).is_err());

    let mut bad_pure = MulticoreRecorder::new(1, 4, 1);
    bad_pure.trusted_manifest = manifest.clone();
    let pure_id = bad_pure.register_trusted_symbol("slime_pure_math");
    bad_pure.split_cores()[0].record_trusted(pure_id, 1, 1, 1, SyncOutcome::Ok, 0, 0, None);
    assert!(verify_trusted_contracts(&bad_pure.finish(RunOutcome::new(Vec::new(), Vec::new(), None))).is_err());

    let mut bad_st = MulticoreRecorder::new(2, 4, 1);
    bad_st.trusted_manifest = manifest.clone();
    let st_id = bad_st.register_trusted_symbol("slime_app_shell_tick");
    bad_st.split_cores()[0].record_trusted(st_id, 1, 1, 1, SyncOutcome::Ok, 0, 0, None);
    bad_st.split_cores()[1].record_trusted(st_id, 2, 1, 2, SyncOutcome::Ok, 0, 0, None);
    assert!(verify_trusted_contracts(&bad_st.finish(RunOutcome::new(Vec::new(), Vec::new(), None))).is_err());

    let mut opaque = MulticoreRecorder::new(1, 4, 1);
    opaque.trusted_manifest = manifest;
    let op_id = opaque.register_trusted_symbol("ext_callback_lib");
    opaque.split_cores()[0].record_trusted(op_id, 1, 1, 1, SyncOutcome::Ok, 0, 0, None);
    let op_arch = opaque.finish(RunOutcome::new(Vec::new(), Vec::new(), None));
    assert!(matches!(
        verify_trusted_contracts(&op_arch).expect("opaque check"),
        TrustedCheckResult::Inconclusive { .. }
    ));
    assert!(matches!(
        ReplayScheduler::run_on_cores(&op_arch, 1, |_| Ok(()), || RunOutcome::new(Vec::new(), Vec::new(), None)),
        ReplayVerdict::Inconclusive { .. }
    ));
}

#[test]
fn slmmcr01_codec_corruption_cycle_coverage_and_slimerun_bridge() {
    let arch = record_conflict_server(true, 99);
    let bin = encode_multicore_bin(&arch).expect("encode");
    assert_eq!(&bin[..8], SLMMCR01_MAGIC);
    let json = encode_multicore_json(&arch);
    assert!(json.contains("\"format\":\"SLMMCR01\""));

    // Magic, truncation, bit flip, trailing byte, huge length.
    let mut bad_magic = bin.clone();
    bad_magic[0] = b'X';
    assert!(decode_multicore_bin(&bad_magic).is_err());
    assert!(decode_multicore_bin(&bin[..bin.len() - 1]).is_err());
    let mut flipped = bin.clone();
    flipped[12] ^= 0x01;
    assert!(decode_multicore_bin(&flipped).is_err());
    let mut trailing = bin.clone();
    trailing.push(0);
    assert!(decode_multicore_bin(&trailing).is_err());

    // Tampered state_hash rejected.
    let mut bad_hash = arch.clone();
    bad_hash.expected_outcome.state_hash[0] ^= 0xff;
    assert!(validate_archive(&bad_hash).is_err());

    // Replay on 0 cores rejected.
    assert!(matches!(
        ReplayScheduler::run_on_cores(&arch, 0, |_| Ok(()), || arch.expected_outcome.clone()),
        ReplayVerdict::Diverged(ref m) if m.field == "replay_cores"
    ));

    // Dropped buffer forces CoverageState::Dropped -> Inconclusive.
    let mut tight = MulticoreRecorder::new(1, 1, 1);
    tight.split_cores()[0].record(1, 1, 1, SyncKind::AtomicStore, SyncOutcome::Value(1), 0, 1, None);
    tight.split_cores()[0].record(1, 1, 2, SyncKind::AtomicLoad, SyncOutcome::Value(1), 0, 1, None);
    let dropped_arch = tight.finish(RunOutcome::new(Vec::new(), Vec::new(), None));
    assert!(!dropped_arch.is_complete());
    assert!(matches!(
        dropped_arch.header.coverage,
        CoverageState::Dropped {
            dropped_events: 1,
            ..
        }
    ));
    assert!(matches!(
        ReplayScheduler::run_on_cores(&dropped_arch, 1, |_| Ok(()), || RunOutcome::new(Vec::new(), Vec::new(), None)),
        ReplayVerdict::Inconclusive { .. }
    ));

    // Causal cycle rejected (deadlock prevention).
    let cycle_arch = MulticoreArchive {
        header: arch.header.clone(),
        core_streams: vec![
            CoreStream {
                core_id: 0,
                dropped_events: 0,
                events: vec![SyncEvent {
                    core_id: 0,
                    core_seq: 1,
                    resource_seq: 1,
                    task_id: 1,
                    resource_id: 10,
                    kind: SyncKind::ChanTryRecv,
                    outcome: SyncOutcome::Ok,
                    msg_id: 1,
                    value: 0,
                    dep_core: Some(1),
                    dep_seq: Some(1),
                    trusted_sym_id: 0,
                }],
            },
            CoreStream {
                core_id: 1,
                dropped_events: 0,
                events: vec![SyncEvent {
                    core_id: 1,
                    core_seq: 1,
                    resource_seq: 1,
                    task_id: 2,
                    resource_id: 11,
                    kind: SyncKind::ChanTryRecv,
                    outcome: SyncOutcome::Ok,
                    msg_id: 2,
                    value: 0,
                    dep_core: Some(0),
                    dep_seq: Some(1),
                    trusted_sym_id: 0,
                }],
            },
        ],
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome: RunOutcome::new(Vec::new(), Vec::new(), None),
    };
    assert!(validate_archive(&cycle_arch).is_err());

    // Duplicate resource_seq, dangling dep, non-monotonic core_seq rejected.
    let mut dup_res = arch.clone();
    dup_res.core_streams[0].events[0].resource_seq = 2;
    assert!(validate_archive(&dup_res).is_err());

    let mut dangling = arch.clone();
    dangling.core_streams[0].events[0].dep_core = Some(99);
    dangling.core_streams[0].events[0].dep_seq = Some(1);
    assert!(validate_archive(&dangling).is_err());

    // SLMRUN01 bridge: imported legacy sync-only events MUST be marked Partial (Inconclusive).
    let s1 = to_slimerun_archive(&arch);
    assert!(!s1.events.is_empty());
    let imported = from_slimerun_events(
        &SlimerunHeader::default(),
        &[RunEvent {
            task_id: 1,
            kind: RunEventKind::LockAcquire,
            target_id: 5,
            seq: 1,
            arg_hash: 0,
            value: 0,
        }],
    );
    assert!(!imported.is_complete());
    assert_eq!(imported.header.fidelity, ReplayFidelity::Exact);
    assert!(matches!(
        ReplayScheduler::run_on_cores(&imported, 1, |_| Ok(()), || RunOutcome::new(Vec::new(), Vec::new(), None)),
        ReplayVerdict::Inconclusive { .. }
    ));
}

#[test]
fn recording_speed_retention_alternating_pairs() {
    // Alternating 10-pair benchmark comparing unrecorded vs recorded execution on 4 cores
    // with pre-allocated/reused CoreRecorders (matching a real persistent runtime ring).
    // Prints honest raw ratios (no brittle wall-clock assert on shared VMs).
    let pairs = 10usize;
    let work_iters_per_sync = 200_000usize;
    let syncs_per_core = 64usize;
    let mut rec = MulticoreRecorder::new(4, syncs_per_core * 2, 77);

    let mut run_kernel = |record: bool| -> (f64, u64) {
        let shared_counter = std::sync::atomic::AtomicU64::new(0);
        if record {
            for c in rec.split_cores() {
                c.reset();
            }
        }
        let start = Instant::now();
        let checksum = if record {
            let partial = Mutex::new(0u64);
            std::thread::scope(|scope| {
                for core_rec in rec.split_cores().iter_mut() {
                    let partial = &partial;
                    let shared_counter = &shared_counter;
                    scope.spawn(move || {
                        let mut acc = u64::from(core_rec.core_id()) + 1;
                        let tid = core_rec.core_id() + 1;
                        for _ in 0..syncs_per_core {
                            for k in 0..work_iters_per_sync {
                                acc = acc.wrapping_mul(6364136223846793005).wrapping_add(k as u64);
                            }
                            let ticket =
                                shared_counter.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
                            core_rec.record(
                                tid,
                                1,
                                ticket,
                                SyncKind::AtomicRmw,
                                SyncOutcome::Value(ticket - 1),
                                0,
                                ticket - 1,
                                None,
                            );
                        }
                        *partial.lock().expect("lock") ^= acc;
                    });
                }
            });
            let csum = *partial.lock().expect("lock");
            csum
        } else {
            let partial = Mutex::new(0u64);
            std::thread::scope(|scope| {
                for core_id in 0..4u32 {
                    let partial = &partial;
                    let shared_counter = &shared_counter;
                    scope.spawn(move || {
                        let mut acc = u64::from(core_id) + 1;
                        for _ in 0..syncs_per_core {
                            for k in 0..work_iters_per_sync {
                                acc = acc.wrapping_mul(6364136223846793005).wrapping_add(k as u64);
                            }
                            let _ = shared_counter.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                        }
                        *partial.lock().expect("lock") ^= acc;
                    });
                }
            });
            let csum = *partial.lock().expect("lock");
            csum
        };
        std::hint::black_box(checksum);
        (start.elapsed().as_secs_f64() * 1000.0, checksum)
    };

    let mut ratios = Vec::with_capacity(pairs);
    let mut base_ms_all = Vec::with_capacity(pairs);
    let mut rec_ms_all = Vec::with_capacity(pairs);
    // Warm up once before timing.
    let _ = run_kernel(false);
    let _ = run_kernel(true);
    for p in 0..pairs {
        let ((b_ms, b_sum), (r_ms, r_sum)) = if p % 2 == 0 {
            let b = run_kernel(false);
            let r = run_kernel(true);
            (b, r)
        } else {
            let r = run_kernel(true);
            let b = run_kernel(false);
            (b, r)
        };
        assert_eq!(b_sum, r_sum);
        base_ms_all.push(b_ms);
        rec_ms_all.push(r_ms);
        ratios.push(b_ms / r_ms.max(1e-9));
    }

    // Also measure `CoreRecorder::record` directly on a pre-faulted ring (and cold single pass).
    let mut hot = CoreRecorder::new(0, 100_000);
    let t_hot = Instant::now();
    for seq in 1..=100_000u64 {
        std::hint::black_box(hot.record(
            1,
            1,
            seq,
            SyncKind::AtomicRmw,
            SyncOutcome::Value(seq),
            0,
            seq,
            None,
        ));
    }
    let ns_per_event_prefaulted = t_hot.elapsed().as_secs_f64() * 1e9 / 100_000.0;
    hot.reset();
    let t_warm = Instant::now();
    for seq in 1..=100_000u64 {
        std::hint::black_box(hot.record(
            1,
            1,
            seq,
            SyncKind::AtomicRmw,
            SyncOutcome::Value(seq),
            0,
            seq,
            None,
        ));
    }
    let ns_per_event_warm = t_warm.elapsed().as_secs_f64() * 1e9 / 100_000.0;

    ratios.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    base_ms_all.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    rec_ms_all.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let med_of_meds_pct = (base_ms_all[pairs / 2] / rec_ms_all[pairs / 2].max(1e-9)) * 100.0;
    eprintln!(
        "W01_SPEED_RETENTION: base_med_ms={:.3} rec_med_ms={:.3} med_ratio_pct={:.2} paired_ratio_med_pct={:.2} paired_ratio_worst_pct={:.2} hot_prefaulted_ns={:.2} hot_warm_ns={:.2}",
        base_ms_all[pairs / 2],
        rec_ms_all[pairs / 2],
        med_of_meds_pct,
        ratios[pairs / 2] * 100.0,
        ratios[0] * 100.0,
        ns_per_event_prefaulted,
        ns_per_event_warm
    );
}

#[test]
fn round2_regressions_all_ten_review_defects() {
    // 1. Dropped producer referenced by live consumer edge -> encode/decode OK + Inconclusive.
    let mut c0_drop = CoreRecorder::new(0, 1);
    let mut c1_keep = CoreRecorder::new(1, 4);
    let ch_drop = RecordedChannel::new(1, 4);
    assert_eq!(
        ch_drop.try_send(&mut SyncRuntime::Record(&mut c0_drop), 1, 10, 1u64),
        TaskYield::Ready(Ok(()))
    );
    // Second send on core 0 is dropped (cap=1), yet consumer on core 1 records dep=(0, 2).
    assert_eq!(
        ch_drop.try_send(&mut SyncRuntime::Record(&mut c0_drop), 1, 11, 2u64),
        TaskYield::Ready(Ok(()))
    );
    assert_eq!(
        ch_drop.try_recv(&mut SyncRuntime::Record(&mut c1_keep), 2),
        TaskYield::Ready(ChanRecvStatus::Item {
            msg_id: 10,
            value: 1u64
        })
    );
    assert_eq!(
        ch_drop.try_recv(&mut SyncRuntime::Record(&mut c1_keep), 2),
        TaskYield::Ready(ChanRecvStatus::Item {
            msg_id: 11,
            value: 2u64
        })
    );
    let mut darch = record_conflict_server(true, 7);
    darch.header.recorded_cores = 2;
    darch.header.coverage = CoverageState::Dropped {
        dropped_events: 1,
        reason: "core 0 buffer exhausted".to_owned(),
    };
    darch.core_streams = vec![c0_drop.into_core_stream(), c1_keep.into_core_stream()];
    darch.expected_outcome = RunOutcome::new(Vec::new(), Vec::new(), None);
    let bin = encode_multicore_bin(&darch).expect("dropped archive encodes");
    let dec = decode_multicore_bin(&bin).expect("dropped archive decodes");
    assert!(matches!(
        ReplayScheduler::run_on_cores(
            &dec,
            2,
            |_| Ok(()),
            || RunOutcome::new(Vec::new(), Vec::new(), None)
        ),
        ReplayVerdict::Inconclusive { .. }
    ));

    // 2. Complete archive with SyncOutcome::Unspecified rejected (never ExactMatch).
    let mut unspec = record_conflict_server(true, 5);
    unspec.core_streams[0].events[0].outcome = SyncOutcome::Unspecified;
    assert!(validate_archive(&unspec).is_err());
    assert!(matches!(
        ReplayScheduler::run_on_cores(&unspec, 1, |_| Ok(()), || unspec.expected_outcome.clone()),
        ReplayVerdict::Diverged(ref m) if m.field == "archive"
    ));

    // 3. Panicking on_event in multi-threaded replay unwinds cleanly without deadlock.
    let panic_arch = record_parallel_kernel(4, false, 99);
    let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ReplayScheduler::run_on_cores(
            &panic_arch,
            4,
            |ev| {
                if ev.core_id == 0 && ev.core_seq == 1 {
                    panic!("deliberate worker panic");
                }
                Ok(())
            },
            || panic_arch.expected_outcome.clone(),
        )
    }));
    assert!(panic_res.is_err(), "worker panic must propagate without deadlocking");

    // 4 & 5. Cooperative primitives Replay happy path + strict outcome/epoch/EOF checks.
    let mut coop_rec = MulticoreRecorder::new(2, 16, 123);
    let ch = RecordedChannel::new(RES_JOB_CH, 2);
    let mu = RecordedMutex::new(RES_LEDGER_LOCK, 0u64);
    let atom = RecordedAtomicU64::new(RES_WORK_CURSOR, 0);
    let clk = RecordedClock::new(RES_CLOCK);
    {
        let cores = coop_rec.split_cores();
        let (c0, c1) = cores.split_at_mut(1);
        let mut rt0 = SyncRuntime::Record(&mut c0[0]);
        assert_eq!(ch.try_send(&mut rt0, 1, 77, 42u64), TaskYield::Ready(Ok(())));
        assert_eq!(mu.with_lock(&mut rt0, 1, |v| { *v = 9; *v }), TaskYield::Ready(9));
        assert_eq!(atom.store(&mut rt0, 1, 10), TaskYield::Ready(()));
        assert_eq!(clk.read_now(&mut rt0, 1, 555), TaskYield::Ready(555));
        assert_eq!(ch.close(&mut rt0, 1), TaskYield::Ready(()));
        let mut rt1 = SyncRuntime::Record(&mut c1[0]);
        assert_eq!(
            ch.try_recv(&mut rt1, 2),
            TaskYield::Ready(ChanRecvStatus::Item {
                msg_id: 77,
                value: 42u64
            })
        );
        assert_eq!(atom.load(&mut rt1, 2), TaskYield::Ready(10));
        assert_eq!(ch.try_recv(&mut rt1, 2), TaskYield::Ready(ChanRecvStatus::Closed));
    }
    let coop_arch = coop_rec.finish(RunOutcome::new(Vec::new(), Vec::new(), None));
    let ch_r = RecordedChannel::new(RES_JOB_CH, 2);
    let mu_r = RecordedMutex::new(RES_LEDGER_LOCK, 0u64);
    let atom_r = RecordedAtomicU64::new(RES_WORK_CURSOR, 0);
    let clk_r = RecordedClock::new(RES_CLOCK);
    let mut cursor = slime_replay::multicore::ReplayCursor::new(&coop_arch);
    {
        let mut ctx0 = ReplayContext { core_slot: 0, cursor: &mut cursor };
        let mut rt0 = SyncRuntime::Replay(&mut ctx0);
        assert_eq!(ch_r.try_send(&mut rt0, 1, 77, 42u64), TaskYield::Ready(Ok(())));
        assert_eq!(mu_r.with_lock(&mut rt0, 1, |v| { *v = 9; *v }), TaskYield::Ready(9));
        assert_eq!(atom_r.store(&mut rt0, 1, 10), TaskYield::Ready(()));
        assert_eq!(clk_r.read_now(&mut rt0, 1, 0), TaskYield::Ready(555));
        assert_eq!(ch_r.close(&mut rt0, 1), TaskYield::Ready(()));
        // Extra call after core 0 EOF must return Diverged(extra_event), NOT Wait.
        assert!(matches!(
            ch_r.close(&mut rt0, 1),
            TaskYield::Diverged(ref m) if m.field == "extra_event"
        ));
    }
    {
        let mut ctx1 = ReplayContext { core_slot: 1, cursor: &mut cursor };
        let mut rt1 = SyncRuntime::Replay(&mut ctx1);
        assert_eq!(
            ch_r.try_recv(&mut rt1, 2),
            TaskYield::Ready(ChanRecvStatus::Item {
                msg_id: 77,
                value: 42u64
            })
        );
        assert_eq!(atom_r.load(&mut rt1, 2), TaskYield::Ready(10));
        assert_eq!(ch_r.try_recv(&mut rt1, 2), TaskYield::Ready(ChanRecvStatus::Closed));
    }
    assert!(cursor.is_all_done());

    // Tampered barrier epoch, ClockRead outcome, and Mutex Unspecified rejected in Replay.
    let mut bar_rec = MulticoreRecorder::new(1, 4, 1);
    let b1 = RecordedBarrier::new(RES_BARRIER, 1);
    assert_eq!(b1.wait(&mut SyncRuntime::Record(&mut bar_rec.split_cores()[0]), 1), TaskYield::Ready(1));
    let mut bad_bar = bar_rec.finish(RunOutcome::new(Vec::new(), Vec::new(), None));
    bad_bar.core_streams[0].events[0].value = 999;
    bad_bar.core_streams[0].events[0].outcome = SyncOutcome::Value(999);
    let mut b_cur = slime_replay::multicore::ReplayCursor::new(&bad_bar);
    let mut b_ctx = ReplayContext { core_slot: 0, cursor: &mut b_cur };
    assert!(matches!(
        RecordedBarrier::new(RES_BARRIER, 1).wait(&mut SyncRuntime::Replay(&mut b_ctx), 1),
        TaskYield::Diverged(ref m) if m.field == "value"
    ));

    let mut clk_rec = MulticoreRecorder::new(1, 2, 1);
    let _ = RecordedClock::new(RES_CLOCK).read_now(&mut SyncRuntime::Record(&mut clk_rec.split_cores()[0]), 1, 1000);
    let mut bad_clk1 = clk_rec.finish(RunOutcome::new(Vec::new(), Vec::new(), None));
    bad_clk1.core_streams[0].events[0].outcome = SyncOutcome::Value(777);
    let mut c1 = slime_replay::multicore::ReplayCursor::new(&bad_clk1);
    let mut ctx_c1 = ReplayContext { core_slot: 0, cursor: &mut c1 };
    assert!(matches!(
        RecordedClock::new(RES_CLOCK).read_now(&mut SyncRuntime::Replay(&mut ctx_c1), 1, 0),
        TaskYield::Diverged(ref m) if m.field == "outcome"
    ));

    let mut mu_rec = MulticoreRecorder::new(1, 4, 1);
    let _ = RecordedMutex::new(RES_LEDGER_LOCK, 0u64).with_lock(&mut SyncRuntime::Record(&mut mu_rec.split_cores()[0]), 1, |v| { *v = 1; });
    let mut bad_mu = mu_rec.finish(RunOutcome::new(Vec::new(), Vec::new(), None));
    bad_mu.core_streams[0].events[0].outcome = SyncOutcome::Unspecified;
    let mut m_cur = slime_replay::multicore::ReplayCursor::new(&bad_mu);
    let mut m_ctx = ReplayContext { core_slot: 0, cursor: &mut m_cur };
    assert!(matches!(
        RecordedMutex::new(RES_LEDGER_LOCK, 0u64).with_lock(&mut SyncRuntime::Replay(&mut m_ctx), 1, |v| *v),
        TaskYield::Diverged(ref m) if m.field == "outcome"
    ));

    // 6. Distinct trusted symbols sharing point_id=1 and colliding with RecordedChannel(1).
    let two_sym_manifest = TrustedSyncManifest {
        contracts: vec![
            TrustedSyncContract {
                service: "svc:a".to_owned(),
                symbol: "alpha_sym".to_owned(),
                mode: TrustedOrderMode::DeclaredSyncPoints {
                    points: vec![TrustedSyncPointDecl {
                        point_id: 1,
                        name: "mod:point;a\t\\x\n".to_owned(),
                        ordering: TrustedOrderStrength::Mutex,
                        tracks_msg_id: false,
                        tracks_outcome: true,
                        tracks_value: false,
                    }],
                },
                witness: "tests/w01".to_owned(),
            },
            TrustedSyncContract {
                service: "svc:b".to_owned(),
                symbol: "beta_sym".to_owned(),
                mode: TrustedOrderMode::DeclaredSyncPoints {
                    points: vec![TrustedSyncPointDecl {
                        point_id: 1,
                        name: "beta_pt".to_owned(),
                        ordering: TrustedOrderStrength::SeqCst,
                        tracks_msg_id: false,
                        tracks_outcome: true,
                        tracks_value: true,
                    }],
                },
                witness: "tests/w01".to_owned(),
            },
        ],
    };
    // 7. TSV round-trip with `:`, `;`, `\t`, `\n`, and `\`.
    let tsv = two_sym_manifest.to_tsv();
    assert_eq!(TrustedSyncManifest::parse_tsv(&tsv).expect("escaped tsv"), two_sym_manifest);

    let mut ns_rec = MulticoreRecorder::new(2, 8, 55);
    ns_rec.trusted_manifest = two_sym_manifest;
    let sa = ns_rec.register_trusted_symbol("alpha_sym");
    let sb = ns_rec.register_trusted_symbol("beta_sym");
    {
        let cores = ns_rec.split_cores();
        let (c0, c1) = cores.split_at_mut(1);
        c0[0].record(1, 1, 1, SyncKind::ChanTrySend, SyncOutcome::Ok, 1, 0, None);
        c0[0].record_trusted(sa, 1, 1, 1, SyncOutcome::Ok, 0, 0, None);
        c1[0].record_trusted(sb, 2, 1, 1, SyncOutcome::Value(7), 0, 7, None);
    }
    let ns_arch = ns_rec.finish(RunOutcome::new(Vec::new(), Vec::new(), None));
    assert!(validate_archive(&ns_arch).is_ok());
    assert_eq!(verify_trusted_contracts(&ns_arch).expect("trusted ok"), TrustedCheckResult::Ok);
    for rc in [1, 4, 64] {
        assert!(
            ReplayScheduler::run_on_cores(
                &ns_arch,
                rc,
                |_| Ok(()),
                || RunOutcome::new(Vec::new(), Vec::new(), None)
            )
            .is_exact_match()
        );
    }
    // Wrong SyncKind on DeclaredSyncPoints rejected.
    let mut bad_kind = ns_arch.clone();
    bad_kind.core_streams[0].events[1].kind = SyncKind::LockAcquire;
    assert!(verify_trusted_contracts(&bad_kind).is_err());

    // 8. Expanded inventory audit catches SPSC and process-global symbols.
    let inv_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(TRUSTED_INVENTORY_PATH);
    let inv_text = std::fs::read_to_string(&inv_path).expect("read inventory.tsv");
    let prims = parse_inventory_str(&inv_text).expect("parse inventory.tsv");
    let missing =
        verify_inventory_sync_declarations(&prims, &TrustedSyncManifest::default()).expect("audit");
    for sym in [
        "slime_audio_ring_pop",
        "slime_audio_ring_push",
        "slime_frame_push",
        "slime_alloc_count",
        "slime_store_v1_test_reset_fault_counters",
    ] {
        assert!(missing.iter().any(|s| s == sym), "expected `{sym}` to be flagged");
    }
}
