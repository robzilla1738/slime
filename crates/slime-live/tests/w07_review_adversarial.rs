//! Independent blind adversarial test suite for `slime-live` (W07).
//!
//! Targets:
//! - Post-swap write probe silent journal loss
//! - Silent drop of acknowledged committed writes on `AppRejected` during delta/rollback replay
//! - Recording-proof bypasses (empty archive, unreplied archive, `min_recordings = 0`, oracle echo)
//! - Stale generation reuse after rollback, quarantine poisoning/eviction, and `module_digest` gaps
//! - Unvalidated `migrate_mir_world` custom converter output and unchecked rollback invariants
//! - Failed type migration and read-handler trap state corruption
//! - Sequential and concurrent double rollback + mid-swap in-flight traffic safety
//! - Cutover / rollback pauses exceeding `max_pause_budget_us` (5 ms) under slow load
//! - Memory/Arc retention across 1,000 mixed updates and rollbacks (plus `RecordingBuffer` sizing)

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use slime_live::{
    migrate_mir_world, record_live_exchange, sha256, FieldSpec, FieldType, LiveConfig, LiveError,
    LiveProgram, LiveRequest, LiveResponse, LiveState, LiveUpdater, MigrationFn,
    MirWorldConverter, RecordedCase, RecordingBuffer, RequestOutcome, StateSchema, StateValue,
    UpdateOutcome, UpdatePlan, VersionMeta, VmLiveProgram,
};
use slime_mir::{
    verify_all, BinOp, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span,
    Statement, StructDef, StructId, Terminator, Type,
};
use slime_replay::mini_json::Json;
use slime_replay::request_proof::{CandidateRun, RequestExecution};
use slime_replay::request_run::{RequestArchive, RequestEvent, RequestHeader};
use slime_replay::slimerun::RunEventKind;
use slime_vm::Value;

fn schema_i64(generation: u64) -> StateSchema {
    StateSchema::new(
        generation,
        vec![
            FieldSpec {
                name: "balance".to_owned(),
                ty: FieldType::I64,
                default: StateValue::I64(0),
            },
            FieldSpec {
                name: "blob".to_owned(),
                ty: FieldType::Bytes,
                default: StateValue::Bytes(Arc::new(Vec::new())),
            },
        ],
    )
    .expect("valid i64 schema")
}

fn schema_f64(generation: u64) -> StateSchema {
    StateSchema::new(
        generation,
        vec![
            FieldSpec {
                name: "balance".to_owned(),
                ty: FieldType::F64,
                default: StateValue::F64(0.0),
            },
            FieldSpec {
                name: "blob".to_owned(),
                ty: FieldType::Bytes,
                default: StateValue::Bytes(Arc::new(Vec::new())),
            },
        ],
    )
    .expect("valid f64 schema")
}

fn req(id: &str, method: &str, path: &str, payload: &str, is_write: bool) -> LiveRequest {
    LiveRequest {
        request_id: id.to_owned(),
        method: method.to_owned(),
        path: path.to_owned(),
        payload: payload.to_owned(),
        deadline_ns: 1_000_000,
        is_write,
    }
}

fn hex_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    let nib = |c: u8| match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 0,
    };
    let mut i = 0;
    while i + 1 < b.len() {
        out.push((nib(b[i]) << 4) | nib(b[i + 1]));
        i += 2;
    }
    out
}

fn replay_candidate_no_oracle(prog: &AdvProgram, archive: &RequestArchive) -> Result<CandidateRun, String> {
    let mut st = LiveState::new(prog.meta.schema.clone(), 4096, prog.meta.capability_epoch)
        .map_err(|e| e.to_string())?;
    let saved_hits = prog.hits.load(Ordering::SeqCst);
    let mut requests_executed = Vec::new();
    for ev in &archive.events {
        if ev.kind != RunEventKind::RequestStart {
            continue;
        }
        let method = ev.payload.get("method").and_then(Json::as_str).unwrap_or("GET");
        let path = ev.payload.get("path").and_then(Json::as_str).unwrap_or("/");
        let raw_hex = ev.payload.get("raw_hex").and_then(Json::as_str).unwrap_or("");
        let raw = hex_decode(raw_hex);
        let raw_str = String::from_utf8_lossy(&raw);
        let payload = raw_str
            .split_once("\r\n\r\n")
            .map_or("", |(_, body)| body)
            .to_owned();
        let deadline_ns = ev.payload.get("deadline_ns").and_then(Json::as_u64).unwrap_or(0);
        let r = LiveRequest {
            request_id: ev.request_id.clone(),
            method: method.to_owned(),
            path: path.to_owned(),
            payload,
            deadline_ns,
            is_write: method == "POST",
        };
        let (status, body, committed) = match prog.handle(&mut st, &r) {
            RequestOutcome::Ok(resp) => (resp.status, resp.body, resp.committed),
            RequestOutcome::AppRejected(resp) => (resp.status, resp.body, false),
            RequestOutcome::Trap(e) => {
                prog.hits.store(saved_hits, Ordering::SeqCst);
                return Err(e);
            }
        };
        requests_executed.push(RequestExecution {
            request_id: ev.request_id.clone(),
            response_status: status,
            response_body: body,
            writes: Vec::new(),
            span: None,
            callers: Vec::new(),
            committed,
        });
    }
    prog.hits.store(saved_hits, Ordering::SeqCst);
    Ok(CandidateRun {
        requests_executed,
        opened_handles: Vec::new(),
        closed_handles: Vec::new(),
        ownership_violations: Vec::new(),
        inconclusive_gap: None,
        live_io_attempted: false,
        validation_probe_rejected: None,
    })
}

fn seed_health_recording(updater: &LiveUpdater) {
    let case = record_live_exchange(
        "adv_v1",
        1,
        "handle",
        Vec::new(),
        &req("seed", "GET", "/health", "", false),
        &LiveResponse::ok(200, "ok"),
    )
    .expect("record seed");
    assert!(updater.push_recording(case).expect("push seed"));
}

#[derive(Clone, Copy)]
enum Behavior {
    Normal,
    RejectSpecial,
    CorruptOnCreditRollback,
    MutateThenTrapOnRead,
    SleepOnHandleMs(u64),
    TrapOnNthWrite(u64),
    LiveIoOnReplay,
    EmptyReplay,
    FabricateUnreplied(i64),
    ObserveOracleEvents,
}

struct AdvProgram {
    meta: VersionMeta,
    is_f64: bool,
    behavior: Behavior,
    hits: AtomicU64,
    saw_oracle: Arc<AtomicBool>,
    entered_handle: Arc<AtomicBool>,
}

impl AdvProgram {
    fn new(generation: u64, label: &str, is_f64: bool, behavior: Behavior) -> Self {
        Self::with_oracle(
            generation,
            label,
            sha256(label.as_bytes()),
            is_f64,
            behavior,
            Arc::new(AtomicBool::new(false)),
        )
    }

    fn with_digest(
        generation: u64,
        label: &str,
        digest: [u8; 32],
        is_f64: bool,
        behavior: Behavior,
    ) -> Self {
        Self::with_oracle(
            generation,
            label,
            digest,
            is_f64,
            behavior,
            Arc::new(AtomicBool::new(false)),
        )
    }

    fn with_oracle(
        generation: u64,
        label: &str,
        digest: [u8; 32],
        is_f64: bool,
        behavior: Behavior,
        saw_oracle: Arc<AtomicBool>,
    ) -> Self {
        Self {
            meta: VersionMeta {
                version_id: label.to_owned(),
                generation,
                content_sha256: digest,
                schema: if is_f64 {
                    schema_f64(generation)
                } else {
                    schema_i64(generation)
                },
                capability_epoch: 1,
            },
            is_f64,
            behavior,
            hits: AtomicU64::new(0),
            saw_oracle,
            entered_handle: Arc::new(AtomicBool::new(false)),
        }
    }

    fn read_balance(&self, state: &LiveState) -> Result<i64, String> {
        match state.get_field("balance") {
            Some(StateValue::I64(v)) => Ok(*v),
            Some(StateValue::F64(v)) => Ok(v.round() as i64),
            other => Err(format!("bad balance: {other:?}")),
        }
    }

    fn write_balance(&self, state: &mut LiveState, next: i64) -> Result<(), String> {
        let val = if self.is_f64 {
            StateValue::F64(next as f64)
        } else {
            StateValue::I64(next)
        };
        state.set_field("balance", val).map_err(|e| e.to_string())
    }
}

impl LiveProgram for AdvProgram {
    fn meta(&self) -> &VersionMeta {
        &self.meta
    }

    fn validate_invariant(&self, state: &LiveState) -> Result<(), String> {
        let b = self.read_balance(state)?;
        if b < 0 {
            return Err(format!("negative balance {b}"));
        }
        Ok(())
    }

    fn handle(&self, state: &mut LiveState, r: &LiveRequest) -> RequestOutcome {
        if let Behavior::SleepOnHandleMs(ms) = self.behavior {
            self.entered_handle.store(true, Ordering::Release);
            thread::sleep(Duration::from_millis(ms));
        }
        if matches!(self.behavior, Behavior::MutateThenTrapOnRead) && r.path == "/corrupt_read" {
            let _ = self.write_balance(state, 777);
            return RequestOutcome::Trap("mutated state before read trap".to_owned());
        }
        if matches!(self.behavior, Behavior::RejectSpecial) && r.path == "/special" {
            return RequestOutcome::AppRejected(LiveResponse::ok(400, "rejected special"));
        }
        if matches!(self.behavior, Behavior::CorruptOnCreditRollback) && r.path == "/poison_inv" {
            let _ = self.write_balance(state, -500);
            return RequestOutcome::Ok(LiveResponse::ok(200, "-500"));
        }
        if let Behavior::TrapOnNthWrite(n) = self.behavior {
            if r.is_write {
                let hit = self.hits.fetch_add(1, Ordering::Relaxed) + 1;
                if hit == n {
                    let _ = self.write_balance(state, -999);
                    return RequestOutcome::Trap(format!("trap on write #{hit}"));
                }
            }
        }
        if r.path == "/health" {
            return RequestOutcome::Ok(LiveResponse::ok(200, "ok"));
        }
        if r.path == "/credit" || r.path == "/special" || r.path == "/poison_inv" {
            let delta = r.payload.parse::<i64>().unwrap_or(1);
            let cur = match self.read_balance(state) {
                Ok(v) => v,
                Err(e) => return RequestOutcome::Trap(e),
            };
            let next = cur + delta;
            if let Err(e) = self.write_balance(state, next) {
                return RequestOutcome::Trap(e);
            }
            return RequestOutcome::Ok(LiveResponse::ok(200, format!("{next}")));
        }
        if r.path == "/balance" {
            return match self.read_balance(state) {
                Ok(v) => RequestOutcome::Ok(LiveResponse::ok(200, format!("{v}"))),
                Err(e) => RequestOutcome::Trap(e),
            };
        }
        RequestOutcome::AppRejected(LiveResponse::ok(404, "missing"))
    }

    fn prove_recording(&self, archive: &RequestArchive) -> Result<CandidateRun, String> {
        if matches!(self.behavior, Behavior::ObserveOracleEvents) {
            let has_oracle = archive.events.iter().any(|ev| {
                matches!(
                    ev.kind,
                    RunEventKind::ResponseSent
                        | RunEventKind::TxCommitIntent
                        | RunEventKind::TxOutcome
                )
            });
            if has_oracle {
                self.saw_oracle.store(true, Ordering::SeqCst);
            }
        }
        match self.behavior {
            Behavior::LiveIoOnReplay => {
                let mut run = replay_candidate_no_oracle(self, archive)?;
                run.live_io_attempted = true;
                Ok(run)
            }
            Behavior::EmptyReplay => Ok(CandidateRun {
                requests_executed: Vec::new(),
                opened_handles: Vec::new(),
                closed_handles: Vec::new(),
                ownership_violations: Vec::new(),
                inconclusive_gap: None,
                live_io_attempted: false,
                validation_probe_rejected: None,
            }),
            Behavior::FabricateUnreplied(status) => {
                let reqs = archive
                    .events
                    .iter()
                    .filter(|ev| ev.kind == RunEventKind::RequestStart)
                    .map(|ev| RequestExecution {
                        request_id: ev.request_id.clone(),
                        response_status: status,
                        response_body: "forged".to_owned(),
                        writes: Vec::new(),
                        span: None,
                        callers: Vec::new(),
                        committed: true,
                    })
                    .collect();
                Ok(CandidateRun {
                    requests_executed: reqs,
                    opened_handles: Vec::new(),
                    closed_handles: Vec::new(),
                    ownership_violations: Vec::new(),
                    inconclusive_gap: None,
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                })
            }
            _ => replay_candidate_no_oracle(self, archive),
        }
    }
}

fn mig_i64_to_f64() -> MigrationFn {
    Arc::new(|old: &LiveState, new_schema: &StateSchema| {
        let bal = match old.get_field("balance") {
            Some(StateValue::I64(v)) => *v as f64,
            other => return Err(format!("expected i64 balance, got {other:?}")),
        };
        let blob = match old.get_field("blob") {
            Some(StateValue::Bytes(b)) => Arc::clone(b),
            other => return Err(format!("expected bytes blob, got {other:?}")),
        };
        Ok(LiveState {
            schema: new_schema.clone(),
            values: vec![StateValue::F64(bal), StateValue::Bytes(blob)],
            heap: old.heap.clone(),
            seq: old.seq,
            capability_epoch: old.capability_epoch,
            vm_snapshot: old.vm_snapshot.clone(),
        })
    })
}

fn mig_f64_to_i64() -> MigrationFn {
    Arc::new(|old: &LiveState, new_schema: &StateSchema| {
        let bal = match old.get_field("balance") {
            Some(StateValue::F64(v)) => v.round() as i64,
            other => return Err(format!("expected f64 balance, got {other:?}")),
        };
        let blob = match old.get_field("blob") {
            Some(StateValue::Bytes(b)) => Arc::clone(b),
            other => return Err(format!("expected bytes blob, got {other:?}")),
        };
        Ok(LiveState {
            schema: new_schema.clone(),
            values: vec![StateValue::I64(bal), StateValue::Bytes(blob)],
            heap: old.heap.clone(),
            seq: old.seq,
            capability_epoch: old.capability_epoch,
            vm_snapshot: old.vm_snapshot.clone(),
        })
    })
}

fn boot(config: LiveConfig, init_balance: i64, blob_bytes: usize) -> (Arc<LiveUpdater>, Arc<Vec<u8>>) {
    let v1 = Arc::new(AdvProgram::new(1, "v1-boot", false, Behavior::Normal));
    let mut state = LiveState::new(v1.meta().schema.clone(), 64 * 1024, 1).expect("state");
    let blob = Arc::new(vec![0x33u8; blob_bytes]);
    state
        .set_field("balance", StateValue::I64(init_balance))
        .expect("balance");
    state
        .set_field("blob", StateValue::Bytes(Arc::clone(&blob)))
        .expect("blob");
    let updater = Arc::new(LiveUpdater::new(config, v1, state).expect("updater"));
    seed_health_recording(&updater);
    (updater, blob)
}

#[test]
fn adv_post_swap_write_probe_must_not_silently_drop_on_rollback() {
    let config = LiveConfig {
        probation_requests: 0,
        max_rollback_journal: 0,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let (updater, _) = boot(config, 10, 8);
    let v2 = Arc::new(AdvProgram::new(2, "v2-probe-write", false, Behavior::Normal));
    let mut plan = UpdatePlan::new(1, v2);
    plan.post_swap_probe = Some(req("probe-w", "POST", "/credit", "100", true));
    assert!(matches!(
        updater.update(plan).expect("update with write probe"),
        UpdateOutcome::Committed { to_gen: 2, .. }
    ));
    assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(110)));

    match updater.rollback() {
        Err(LiveError::RollbackDenied { .. }) => {
            assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(110)));
        }
        Ok(rb) => {
            let bal = updater.active_field("balance").expect("bal");
            assert!(
                bal == Some(StateValue::I64(110)) || rb.dropped_requests == 1,
                "silent data loss: write probe (+100) vanished during rollback! outcome={rb:?}, balance={bal:?}"
            );
        }
        Err(other) => panic!("unexpected rollback error: {other:?}"),
    }
}

#[test]
fn adv_app_rejected_during_delta_catchup_must_not_drop_acknowledged_write() {
    let config = LiveConfig {
        probation_requests: 0,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let (updater, _) = boot(config, 0, 8);

    let committed = Arc::new(AtomicBool::new(false));
    let c_mig = Arc::clone(&committed);
    let c_thr = Arc::clone(&committed);
    let up_thr = Arc::clone(&updater);

    let mig: MigrationFn = Arc::new(move |old: &LiveState, new_schema: &StateSchema| {
        let deadline = Instant::now() + Duration::from_millis(200);
        while !c_mig.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_micros(200));
        }
        Ok(LiveState {
            schema: new_schema.clone(),
            values: old.values.clone(),
            heap: old.heap.clone(),
            seq: old.seq,
            capability_epoch: old.capability_epoch,
            vm_snapshot: old.vm_snapshot.clone(),
        })
    });

    let writer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(5));
        let resp = up_thr
            .serve(&req("ack-50", "POST", "/special", "50", true))
            .expect("v1 acknowledges /special +50");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, "50");
        c_thr.store(true, Ordering::Release);
    });

    let v2 = Arc::new(AdvProgram::new(2, "v2-rejects-special", false, Behavior::RejectSpecial));
    let mut plan = UpdatePlan::new(1, v2);
    plan.migration = Some(mig);
    let res = updater.update(plan);
    writer.join().expect("writer");

    match res {
        Err(_) => {
            assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(50)));
        }
        Ok(UpdateOutcome::Committed { .. }) => {
            let bal = updater.active_field("balance").expect("bal");
            assert_eq!(
                bal,
                Some(StateValue::I64(50)),
                "silent data loss: v2 committed after dropping acknowledged /special +50 write"
            );
        }
        Ok(UpdateOutcome::RolledBackPostSwap { .. }) => {
            assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(50)));
        }
    }
}

#[test]
fn adv_app_rejected_during_rollback_must_not_drop_acknowledged_write() {
    let config = LiveConfig {
        probation_requests: 0,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let v1 = Arc::new(AdvProgram::new(1, "v1-rejects-special", false, Behavior::RejectSpecial));
    let state = LiveState::new(v1.meta().schema.clone(), 64 * 1024, 1).expect("state");
    let updater = LiveUpdater::new(config, v1, state).expect("updater");
    seed_health_recording(&updater);

    let v2 = Arc::new(AdvProgram::new(2, "v2-accepts-special", false, Behavior::Normal));
    updater.update(UpdatePlan::new(1, v2)).expect("swap v2");
    let resp = updater
        .serve(&req("sp-25", "POST", "/special", "25", true))
        .expect("v2 commits /special +25");
    assert_eq!(resp.status, 200);
    assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(25)));

    match updater.rollback() {
        Err(_) => {
            assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(25)));
        }
        Ok(rb) => {
            let bal = updater.active_field("balance").expect("bal");
            assert_eq!(
                bal,
                Some(StateValue::I64(25)),
                "silent data loss on rollback: v1 rejected acknowledged /special +25 write (outcome={rb:?})"
            );
        }
    }
}

#[test]
fn adv_recording_proof_empty_and_unreplied_archives_must_fail_closed() {
    let config = LiveConfig {
        min_recordings_for_update: 1,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let v1 = Arc::new(AdvProgram::new(1, "v1-rec", false, Behavior::Normal));
    let state = LiveState::new(v1.meta().schema.clone(), 64 * 1024, 1).expect("state");
    let updater = LiveUpdater::new(config, v1, state).expect("updater");

    // Attack A: empty complete SLMRUN02 archive (0 events, 0 requests).
    let empty_arch = RequestArchive::new(RequestHeader {
        schema_id: "adv_v1".to_owned(),
        schema_version: 1,
        handler_fn: "handle".to_owned(),
        complete: true,
        ..RequestHeader::default()
    });
    assert!(updater
        .push_recording(RecordedCase {
            name: "empty_complete".to_owned(),
            archive: empty_arch,
            contract: None,
        })
        .expect("push empty"));
    let v2_empty = Arc::new(AdvProgram::new(2, "v2-empty-proof", false, Behavior::EmptyReplay));
    assert!(
        updater.update(UpdatePlan::new(1, v2_empty)).is_err(),
        "empty SLMRUN02 archive with 0 requests bypassed recording proof!"
    );

    // Attack B: RequestStart with no ResponseSent oracle.
    let unreplied_arch = RequestArchive {
        header: RequestHeader {
            schema_id: "adv_v1".to_owned(),
            schema_version: 1,
            handler_fn: "handle".to_owned(),
            complete: true,
            ..RequestHeader::default()
        },
        events: vec![RequestEvent {
            seq: 1,
            kind: RunEventKind::RequestStart,
            task_id: 0,
            request_id: "unreplied-1".to_owned(),
            handle: None,
            monotonic_ns: Some(10),
            span: None,
            callers: Vec::new(),
            payload: Json::obj([
                ("admitted_order", Json::Uint(1)),
                ("method", Json::s("GET")),
                ("path", Json::s("/health")),
                ("raw_hex", Json::s("")),
                ("body", Json::Null),
                ("deadline_ns", Json::Uint(10)),
            ]),
        }],
        truncated_tail: false,
        torn_at_byte: None,
    };
    let mut plan_u = UpdatePlan::new(
        1,
        Arc::new(AdvProgram::new(
            2,
            "v2-unreplied-proof",
            false,
            Behavior::FabricateUnreplied(999),
        )),
    );
    plan_u.extra_recordings = vec![RecordedCase {
        name: "unreplied".to_owned(),
        archive: unreplied_arch,
        contract: None,
    }];
    assert!(
        updater.update(plan_u).is_err(),
        "unreplied RequestStart archive let candidate fabricate status 999 and pass proof!"
    );
}

#[test]
fn adv_recording_proof_min_zero_and_oracle_leak() {
    // Attack C: min_recordings_for_update = 0 should fail config validation or refuse proof bypass.
    let zero_cfg = LiveConfig {
        min_recordings_for_update: 0,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let zero_valid = zero_cfg.validate();
    assert!(
        zero_valid.is_err(),
        "min_recordings_for_update=0 must fail LiveConfig::validate(), got {zero_valid:?}"
    );

    // Attack D: prove_recording receives expected ResponseSent/TxCommitIntent oracle events.
    let (updater, _) = boot(
        LiveConfig {
            min_recordings_for_update: 1,
            auto_record_live_requests: false,
            ..LiveConfig::default()
        },
        0,
        8,
    );
    let saw_oracle = Arc::new(AtomicBool::new(false));
    let cand = Arc::new(AdvProgram::with_oracle(
        2,
        "v2-oracle-spy",
        sha256(b"v2-oracle-spy"),
        false,
        Behavior::ObserveOracleEvents,
        Arc::clone(&saw_oracle),
    ));
    let _ = updater.update(UpdatePlan::new(1, cand));
    assert!(
        !saw_oracle.load(Ordering::SeqCst),
        "oracle events (ResponseSent/TxCommitIntent/TxOutcome) were leaked into candidate.prove_recording()"
    );
}

#[test]
fn adv_live_io_replay_candidate_is_quarantined() {
    let (updater, _) = boot(LiveConfig::default(), 0, 8);
    let bad_sha = sha256(b"v2-live-io");
    let c1 = Arc::new(AdvProgram::with_digest(
        2,
        "v2-live-io",
        bad_sha,
        false,
        Behavior::LiveIoOnReplay,
    ));
    assert!(matches!(
        updater.update(UpdatePlan::new(1, c1)),
        Err(LiveError::ReplayProofFailed { exit_code: 4, .. })
    ));

    let c2 = Arc::new(AdvProgram::with_digest(
        2,
        "v2-live-io-retry",
        bad_sha,
        false,
        Behavior::Normal,
    ));
    assert!(
        matches!(
            updater.update(UpdatePlan::new(1, c2)),
            Err(LiveError::FaultedVersionRejected { .. })
        ),
        "candidate digest that attempted live I/O during replay proof was NOT quarantined!"
    );
}

#[test]
fn adv_stale_generation_cannot_be_reused_after_rollback() {
    let config = LiveConfig {
        probation_requests: 0,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let (updater, _) = boot(config, 10, 8);

    let v2 = Arc::new(AdvProgram::new(2, "v2-original", false, Behavior::Normal));
    updater.update(UpdatePlan::new(1, v2)).expect("swap v2");
    updater.rollback().expect("rollback to v1");
    assert_eq!(updater.active_generation().expect("gen"), 1);

    // Re-attempting generation 2 after gen 2 already ran must be rejected!
    let v2_stale = Arc::new(AdvProgram::new(2, "v2-stale-reuse", false, Behavior::Normal));
    let res = updater.update(UpdatePlan::new(1, v2_stale));
    assert!(
        matches!(res, Err(LiveError::NonMonotonicGeneration { .. })),
        "stale generation 2 was reused after rollback! outcome={res:?}"
    );
}

#[test]
fn adv_rollback_denied_must_not_poison_still_active_digest() {
    let config = LiveConfig {
        probation_requests: 0,
        max_rollback_journal: 1,
        rollback_on_trap_when_active: true,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let (updater, _) = boot(config, 10, 8);
    let v2_sha = sha256(b"v2-active-overflow");
    let v2 = Arc::new(AdvProgram::with_digest(
        2,
        "v2-active-overflow",
        v2_sha,
        false,
        Behavior::TrapOnNthWrite(3),
    ));
    updater.update(UpdatePlan::new(1, v2)).expect("swap v2");
    updater.serve(&req("w1", "POST", "/credit", "1", true)).expect("w1");
    updater.serve(&req("w2", "POST", "/credit", "1", true)).expect("w2 overflow");
    // Write #3 traps while journal is overflowed -> rollback denied, v2 remains Active!
    let r3 = updater.serve(&req("w3", "POST", "/credit", "1", true));
    assert!(matches!(r3, Err(LiveError::RollbackDenied { .. })));
    assert_eq!(updater.active_generation().expect("gen"), 2);
    assert_eq!(
        updater.faulted_digest_count().expect("faulted"),
        0,
        "still-active v2 digest was quarantined even though rollback was denied!"
    );
}

#[test]
fn adv_quarantine_eviction_and_module_digest_observations() {
    let config = LiveConfig {
        probation_requests: 0,
        max_faulted_digests: 2,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let (updater, _) = boot(config, 0, 8);
    for i in 1..=3u64 {
        let label = format!("fault-{i}");
        let mut plan = UpdatePlan::new(
            1,
            Arc::new(AdvProgram::new(2, &label, true, Behavior::Normal)),
        );
        plan.migration = Some(Arc::new(|_, _| Err("boom".to_owned())));
        assert!(updater.update(plan).is_err());
    }
    let replay_f1 = updater.update(UpdatePlan::new(
        1,
        Arc::new(AdvProgram::new(2, "fault-1", false, Behavior::Normal)),
    ));
    eprintln!("OBSERVATION quarantine_cap=2 redeploy_fault_1={replay_f1:?}");

    let mk = |mult: i64| {
        let span = Span::synthetic();
        let mut m = Module::new("same_name");
        let mut f = Function::new("step", Type::I64, span);
        let entry = f.add_block();
        f.entry_block = entry;
        let x = f.add_param("x", Type::I64, false, span);
        let out = f.add_local("out", Type::I64, false, span);
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedMul,
                lhs: Operand::Copy(Place::local(x)),
                rhs: Operand::Const(ConstValue::I64(mult)),
            },
            span,
        });
        f.block_mut(entry).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(out)),
            span,
        });
        m.add_function(f);
        verify_all(&mut m).expect("valid");
        m
    };
    let m1 = mk(1);
    let m999 = mk(999);
    let d1 = VmLiveProgram::module_digest(&m1, "step", "v1");
    let d999 = VmLiveProgram::module_digest(&m999, "step", "v1");
    let d1_retag = VmLiveProgram::module_digest(&m1, "step", "v1-retag");
    assert_ne!(
        d1, d999,
        "VmLiveProgram::module_digest collided for completely different MIR bodies (mult=1 vs mult=999)!"
    );
    assert_eq!(
        d1, d1_retag,
        "VmLiveProgram::module_digest changed when only tag changed on identical MIR body!"
    );
}

#[test]
fn adv_migrate_mir_world_must_validate_custom_converter_output() {
    let span = Span::synthetic();
    let mk = |ty: Type| {
        let mut m = Module::new("mig_check");
        m.add_struct(StructDef {
            id: StructId(0),
            name: "World".to_owned(),
            fields: vec![FieldDef {
                name: "count".to_owned(),
                ty,
                span,
                default_value: None,
            }],
            is_copy: true,
            is_world: true,
            span,
        });
        m
    };
    let old_m = mk(Type::I64);
    let new_m = mk(Type::F64);
    let old_val = Value::Struct {
        id: StructId(0),
        fields: vec![Value::I64(7)],
    };

    let bad_scalar: MirWorldConverter = Arc::new(|_, _, _| Ok(Value::I64(42)));
    let r1 = migrate_mir_world(&old_m, &new_m, "World", &old_val, &[], Some(&bad_scalar));
    assert!(
        r1.is_err(),
        "migrate_mir_world accepted non-Struct scalar Value::I64(42) for World: {r1:?}"
    );

    let bad_field_ty: MirWorldConverter = Arc::new(|_, _, _| {
        Ok(Value::Struct {
            id: StructId(0),
            fields: vec![Value::Bool(true)],
        })
    });
    let r2 = migrate_mir_world(&old_m, &new_m, "World", &old_val, &[], Some(&bad_field_ty));
    assert!(
        r2.is_err(),
        "migrate_mir_world accepted wrong field type Value::Bool for Type::F64: {r2:?}"
    );
}

#[test]
fn adv_rollback_must_check_restored_version_invariant() {
    let config = LiveConfig {
        probation_requests: 0,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let v1 = Arc::new(AdvProgram::new(
        1,
        "v1-corrupt-on-replay",
        false,
        Behavior::CorruptOnCreditRollback,
    ));
    let state = LiveState::new(v1.meta().schema.clone(), 64 * 1024, 1).expect("state");
    let updater = LiveUpdater::new(config, v1, state).expect("updater");
    seed_health_recording(&updater);

    let v2 = Arc::new(AdvProgram::new(2, "v2-normal", false, Behavior::Normal));
    updater.update(UpdatePlan::new(1, v2)).expect("swap v2");
    updater
        .serve(&req("p-inv", "POST", "/poison_inv", "10", true))
        .expect("v2 commits +10");
    assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(10)));

    let rb = updater.rollback();
    assert!(
        rb.is_err(),
        "rollback silently activated corrupted v1 state violating validate_invariant (balance={:?}, rb={rb:?})",
        updater.active_field("balance").expect("bal")
    );
}

#[test]
fn adv_failed_type_migration_and_read_trap_leave_live_state_clean() {
    let config = LiveConfig {
        probation_requests: 0,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let (updater, shared_blob) = boot(config, 42, 1024);

    // 1. Migration returning wrong field count.
    let v2_cnt = Arc::new(AdvProgram::new(2, "v2-bad-count", true, Behavior::Normal));
    let mut p_cnt = UpdatePlan::new(1, v2_cnt);
    p_cnt.migration = Some(Arc::new(|old, s| {
        Ok(LiveState {
            schema: s.clone(),
            values: vec![StateValue::F64(1.0)],
            heap: old.heap.clone(),
            seq: old.seq,
            capability_epoch: 1,
            vm_snapshot: None,
        })
    }));
    assert!(matches!(updater.update(p_cnt), Err(LiveError::MigrationInvalidState(_))));

    // 2. Migration returning wrong field type.
    let v2_ty = Arc::new(AdvProgram::new(2, "v2-bad-type", true, Behavior::Normal));
    let mut p_ty = UpdatePlan::new(1, v2_ty);
    p_ty.migration = Some(Arc::new(|old, s| {
        Ok(LiveState {
            schema: s.clone(),
            values: vec![StateValue::I64(1), StateValue::Bytes(Arc::new(Vec::new()))],
            heap: old.heap.clone(),
            seq: old.seq,
            capability_epoch: 1,
            vm_snapshot: None,
        })
    }));
    assert!(matches!(updater.update(p_ty), Err(LiveError::MigrationInvalidState(_))));

    // 3. Migration returning wrong capability epoch.
    let v2_ep = Arc::new(AdvProgram::new(2, "v2-bad-epoch", true, Behavior::Normal));
    let mut p_ep = UpdatePlan::new(1, v2_ep);
    p_ep.migration = Some(Arc::new(|old, s| {
        Ok(LiveState {
            schema: s.clone(),
            values: vec![
                StateValue::F64(42.0),
                StateValue::Bytes(Arc::new(Vec::new())),
            ],
            heap: old.heap.clone(),
            seq: old.seq,
            capability_epoch: 99,
            vm_snapshot: None,
        })
    }));
    assert!(matches!(updater.update(p_ep), Err(LiveError::EpochMismatch { .. })));

    assert_eq!(updater.active_generation().expect("gen"), 1);
    assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(42)));
    match updater.active_field("blob").expect("blob") {
        Some(StateValue::Bytes(b)) => assert!(Arc::ptr_eq(&b, &shared_blob)),
        other => panic!("unexpected blob: {other:?}"),
    }

    // 4. Read request mutating state before trapping (observation on active non-probation slot).
    let v_r = Arc::new(AdvProgram::new(
        2,
        "v2-mut-read-trap",
        false,
        Behavior::MutateThenTrapOnRead,
    ));
    updater.update(UpdatePlan::new(1, v_r)).expect("swap v2");
    assert!(updater.serve(&req("mr-1", "GET", "/corrupt_read", "", false)).is_err());
    assert_eq!(
        updater.active_field("balance").expect("bal"),
        Some(StateValue::I64(42)),
        "mutating read trap corrupted live active state!"
    );
}

#[test]
fn adv_concurrent_double_rollback_executes_once_with_exact_ledger() {
    let config = LiveConfig {
        probation_requests: 0,
        max_rollback_journal: 16,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let (updater, _) = boot(config, 10, 8);
    let v2 = Arc::new(AdvProgram::new(2, "v2-rb-race", false, Behavior::Normal));
    updater.update(UpdatePlan::new(1, v2)).expect("swap v2");
    for k in 0..5 {
        updater
            .serve(&req(&format!("r-{k}"), "POST", "/credit", "3", true))
            .expect("credit");
    }
    assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(25)));

    let ok_count = Arc::new(AtomicUsize::new(0));
    let no_target = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let up = Arc::clone(&updater);
        let ok = Arc::clone(&ok_count);
        let nt = Arc::clone(&no_target);
        handles.push(thread::spawn(move || match up.rollback() {
            Ok(rb) => {
                assert_eq!(rb.to_gen, 1);
                assert_eq!(rb.replayed_requests, 5);
                ok.fetch_add(1, Ordering::Relaxed);
            }
            Err(LiveError::NoRollbackTarget) => {
                nt.fetch_add(1, Ordering::Relaxed);
            }
            Err(other) => panic!("unexpected concurrent rollback result: {other:?}"),
        }));
    }
    for h in handles {
        h.join().expect("join");
    }
    assert_eq!(ok_count.load(Ordering::Relaxed), 1);
    assert_eq!(no_target.load(Ordering::Relaxed), 7);
    assert_eq!(updater.active_generation().expect("gen"), 1);
    assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(25)));
}

#[test]
fn adv_pause_budget_over_5ms_under_slow_handler_and_delta_replay() {
    // 1. Slow in-flight request (12 ms) holds old_slot lock during cutover!
    let config = LiveConfig {
        max_pause_budget_us: 5_000,
        probation_requests: 0,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let v1 = Arc::new(AdvProgram::new(
        1,
        "v1-slow-12ms",
        false,
        Behavior::SleepOnHandleMs(12),
    ));
    let entered = Arc::clone(&v1.entered_handle);
    let state = LiveState::new(v1.meta().schema.clone(), 64 * 1024, 1).expect("state");
    let updater = Arc::new(LiveUpdater::new(config, v1, state).expect("updater"));
    seed_health_recording(&updater);

    let up_w = Arc::clone(&updater);
    let slow_started = Arc::new(AtomicBool::new(false));
    let slow_started_mig = Arc::clone(&slow_started);
    let slow_req_holder = Arc::new(std::sync::Mutex::new(None));
    let slow_req_mig = Arc::clone(&slow_req_holder);
    let mig: MigrationFn = Arc::new(move |old: &LiveState, new_schema: &StateSchema| {
        if !slow_started_mig.swap(true, Ordering::AcqRel) {
            let up_inner = Arc::clone(&up_w);
            let h = thread::spawn(move || {
                up_inner
                    .serve(&req("slow-1", "POST", "/credit", "7", true))
                    .expect("slow request completes")
            });
            *slow_req_mig.lock().expect("holder") = Some(h);
            while !entered.load(Ordering::Acquire) {
                thread::yield_now();
            }
        }
        Ok(LiveState {
            schema: new_schema.clone(),
            values: old.values.clone(),
            heap: old.heap.clone(),
            seq: old.seq,
            capability_epoch: old.capability_epoch,
            vm_snapshot: old.vm_snapshot.clone(),
        })
    });
    let v2 = Arc::new(AdvProgram::new(2, "v2-fast", false, Behavior::Normal));
    let mut plan = UpdatePlan::new(1, v2);
    plan.migration = Some(mig);
    let out = updater.update(plan).expect("update finishes");
    let h = slow_req_holder
        .lock()
        .expect("holder")
        .take()
        .expect("slow thread spawned");
    let resp = h.join().expect("slow_req");
    assert_eq!(resp.body, "7");
    let metrics = updater.metrics().expect("metrics");
    eprintln!("OBSERVATION slow_inflight_outcome={out:?} violations={}", metrics.swap_pause_violations);
    // Phase 3b catch-up absorbs the 12 ms in-flight v1 handler before Phase 4 acquires the
    // cutover lock, so the write is replayed (delta_replayed == 1) and cutover stays < 5 ms!
    match out {
        UpdateOutcome::Committed {
            cutover_pause_us,
            delta_replayed,
            ..
        } => {
            assert_eq!(delta_replayed, 1);
            assert!(
                cutover_pause_us < 5_000,
                "expected Phase 3b to keep cutover < 5 ms, got {cutover_pause_us} us"
            );
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    assert_eq!(metrics.swap_pause_violations, 0);

    // 2. Slow rollback (10 * 1 ms = ~10 ms) must count against pause metrics too!
    let config2 = LiveConfig {
        max_pause_budget_us: 5_000,
        probation_requests: 0,
        max_rollback_journal: 16,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let v1_rb = Arc::new(AdvProgram::new(
        1,
        "v1-rb-slow-1ms",
        false,
        Behavior::SleepOnHandleMs(1),
    ));
    let state2 = LiveState::new(v1_rb.meta().schema.clone(), 64 * 1024, 1).expect("state2");
    let up2 = LiveUpdater::new(config2, v1_rb, state2).expect("up2");
    seed_health_recording(&up2);
    let v2_rb = Arc::new(AdvProgram::new(2, "v2-rb-fast", false, Behavior::Normal));
    up2.update(UpdatePlan::new(1, v2_rb)).expect("swap v2");
    for k in 0..10 {
        up2.serve(&req(&format!("rb-{k}"), "POST", "/credit", "1", true))
            .expect("credit");
    }
    let rb = up2.rollback().expect("slow rollback");
    let m2 = up2.metrics().expect("m2");
    eprintln!(
        "OBSERVATION slow_rollback_pause_us={} swap_pause_violations={}",
        rb.rollback_pause_us, m2.swap_pause_violations
    );
    assert!(rb.rollback_pause_us >= 5_000);
    assert!(
        m2.swap_pause_violations >= 1,
        "rollback pause {} us exceeded 5 ms budget without incrementing swap_pause_violations!",
        rb.rollback_pause_us
    );
}

#[test]
fn adv_memory_and_arc_retention_across_1000_updates() {
    let config = LiveConfig {
        max_pause_budget_us: 5_000,
        min_recordings_for_update: 1,
        max_retained_recordings: 16,
        max_retained_recording_bytes: 256 * 1024,
        probation_requests: 0,
        max_rollback_journal: 16,
        max_faulted_digests: 64,
        max_history_events: 32,
        max_metric_samples: 64,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let (updater, shared_blob) = boot(config, 0, 2 * 1024 * 1024);

    let mut active_f64 = false;
    let mut expected_bal = 0i64;
    let mut high_gen = updater.active_generation().expect("init gen");
    for i in 1..=1_000u64 {
        let rec_case = record_live_exchange(
            "adv_v1",
            1,
            "handle",
            Vec::new(),
            &req(&format!("hl-{i}"), "GET", "/health", "", false),
            &LiveResponse::ok(200, "ok"),
        )
        .expect("record health");
        let _ = updater.push_recording(rec_case).expect("push health");
        let base = updater.active_generation().expect("base");
        high_gen = high_gen.max(base) + 1;
        let next = high_gen;
        let label = format!("mem-{i}");
        match i % 5 {
            0 => {
                // Planted migration panic.
                let cand = Arc::new(AdvProgram::new(next, &label, !active_f64, Behavior::Normal));
                let mut plan = UpdatePlan::new(base, cand);
                plan.migration = Some(Arc::new(|_, _| panic!("mem panic")));
                assert!(updater.update(plan).is_err());
            }
            1 => {
                // Clean type migration.
                let target = !active_f64;
                let cand = Arc::new(AdvProgram::new(next, &label, target, Behavior::Normal));
                let mut plan = UpdatePlan::new(base, cand);
                plan.migration = Some(if target {
                    mig_i64_to_f64()
                } else {
                    mig_f64_to_i64()
                });
                assert!(matches!(
                    updater.update(plan),
                    Ok(UpdateOutcome::Committed { .. })
                ));
                active_f64 = target;
            }
            2 => {
                // Commit then explicitly roll back.
                let cand = Arc::new(AdvProgram::new(next, &label, active_f64, Behavior::Normal));
                assert!(matches!(
                    updater.update(UpdatePlan::new(base, cand)),
                    Ok(UpdateOutcome::Committed { .. })
                ));
                updater
                    .serve(&req(&format!("mb-{i}"), "POST", "/credit", "1", true))
                    .expect("credit");
                expected_bal += 1;
                let _ = updater.rollback().expect("rb");
            }
            _ => {
                // Clean same-schema swap.
                let cand = Arc::new(AdvProgram::new(next, &label, active_f64, Behavior::Normal));
                assert!(matches!(
                    updater.update(UpdatePlan::new(base, cand)),
                    Ok(UpdateOutcome::Committed { .. })
                ));
            }
        }
        if i % 20 == 0 {
            let refs = Arc::strong_count(&shared_blob);
            assert!(
                refs <= 4,
                "Arc leak suspected at update #{i}: shared_blob strong_count={refs}"
            );
        }
    }

    assert_eq!(
        updater.active_field("balance").expect("bal"),
        Some(if active_f64 {
            StateValue::F64(expected_bal as f64)
        } else {
            StateValue::I64(expected_bal)
        })
    );
    assert!(Arc::strong_count(&shared_blob) <= 3);
    assert!(updater.retained_slot_count().expect("slots") <= 2);
    assert!(updater.recording_count().expect("rec") <= 16);
    assert!(updater.faulted_digest_count().expect("faulted") <= 64);
    assert!(updater.audit_log().expect("audit").len() <= 32);
    let m = updater.metrics().expect("m");
    assert!(m.swap_pauses.count <= 64);
    assert!(m.serve_latencies.count <= 64);

    // Check RecordingBuffer byte-accounting with huge header.
    let mut rb = RecordingBuffer::new(10, 1024);
    let huge_hdr = RequestArchive::new(RequestHeader {
        schema_id: "s".to_owned(),
        schema_version: 1,
        handler_fn: "h".to_owned(),
        complete: true,
        redacted_fields: (0..200).map(|k| format!("secret_field_name_{k:04}")).collect(),
        ..RequestHeader::default()
    });
    let pushed = rb.push(RecordedCase {
        name: "huge_hdr".to_owned(),
        archive: huge_hdr,
        contract: None,
    });
    let encoded_len = rb
        .snapshot_cases()
        .first()
        .and_then(|c| c.archive.encode().ok())
        .map_or(0, |b| b.len());
    eprintln!(
        "OBSERVATION recording_buffer_max_bytes=1024 pushed={pushed} actual_encoded_len={encoded_len}"
    );
    assert!(
        !pushed || encoded_len <= 1024,
        "RecordingBuffer accepted {encoded_len}-byte archive despite max_bytes=1024 (header size ignored)!"
    );
}
