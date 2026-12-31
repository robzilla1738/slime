//! W07 end-to-end verification suite:
//! - 1,000 live updates under 8-thread concurrent load mixing clean code updates,
//!   explicit type migrations, and all planted fault classes (0 lost requests,
//!   100% fault rollback, every swap pause < 5 ms, bounded slot/buffer retention)
//! - Real `slime_mir::Module` + `slime_vm::Vm` live update with `SLMSNP01` snapshots
//!   and `slime_replay::schema` + explicit `MirWorldConverter` migrations
//! - 100 MiB populated `CowPageHeap` live update pause (< 5 ms)
//! - Explicit rollback, double-rollback denial, journal overflow safety, and reverse migration
//! - Fail-closed `SLMRUN02` replay proof controls (EXIT_FAIL, DIFF_FOR_REVIEW, INCONCLUSIVE,
//!   live I/O attempt, truncation, panic, missing recordings)
//! - Probation trap rollback preserving every acknowledged write and retrying the trapping request
//! - Stale base generation, non-monotonic generation, epoch mismatch, and faulted-digest quarantine.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use slime_live::{
    migrate_mir_world, record_live_exchange, roundtrip_slmsnp01, sha256, snapshot_vm_for_update,
    FieldSpec, FieldType, LiveConfig, LiveError, LiveProgram, LiveRequest, LiveResponse, LiveState,
    LiveUpdater, MigrationFn, RequestOutcome, SlotStatus, StateSchema, StateValue,
    UpdateOutcome, UpdatePlan, VersionMeta, VmLiveProgram,
};
use slime_mir::{
    verify_all, BinOp, ConstValue, FieldDef, Function, GlobalDef, GlobalId, Module, Operand,
    Rvalue, Span, Statement, StructDef, StructId, Terminator, Type,
};
use slime_replay::mini_json::{hex_decode, Json};
use slime_replay::request_proof::{CandidateRun, ProofContract, RequestExecution};
use slime_replay::request_run::{
    DbCell, PrestateRow, RequestArchive, RequestHeader, StagedWrite, TablePrestate,
};
use slime_replay::slimerun::RunEventKind;
use slime_replay::snapshot::decode_snapshot_bin;
use slime_live::RecordingBuffer;
use slime_vm::{Value, Vm};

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
                name: "cents_mode".to_owned(),
                ty: FieldType::Bool,
                default: StateValue::Bool(true),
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

fn digest(label: &str) -> [u8; 32] {
    sha256(label.as_bytes())
}

fn make_req(id: &str, method: &str, path: &str, payload: &str, is_write: bool) -> LiveRequest {
    LiveRequest {
        request_id: id.to_owned(),
        method: method.to_owned(),
        path: path.to_owned(),
        payload: payload.to_owned(),
        deadline_ns: 1_000_000,
        is_write,
    }
}

fn ledger_prestate(bal: i64) -> Vec<TablePrestate> {
    let mut cols = std::collections::BTreeMap::new();
    cols.insert("id".to_owned(), DbCell::I64(1));
    cols.insert("bal".to_owned(), DbCell::I64(bal));
    vec![TablePrestate {
        table: "ledger".to_owned(),
        columns: vec!["id".to_owned(), "bal".to_owned()],
        pk_column: "id".to_owned(),
        ddl: None,
        rows: vec![PrestateRow {
            pk: "acct".to_owned(),
            version: 1,
            cols,
        }],
    }]
}

fn ledger_write(next_bal: i64) -> Vec<StagedWrite> {
    let mut cols = std::collections::BTreeMap::new();
    cols.insert("bal".to_owned(), DbCell::I64(next_bal));
    vec![StagedWrite {
        table: "ledger".to_owned(),
        op: "update".to_owned(),
        pk: "acct".to_owned(),
        version: 1,
        cols,
    }]
}

fn assert_no_oracle_events(archive: &RequestArchive) -> Result<(), String> {
    for ev in &archive.events {
        if matches!(
            ev.kind,
            RunEventKind::ResponseSent | RunEventKind::TxCommitIntent | RunEventKind::TxOutcome
        ) {
            return Err(format!("oracle event {:?} leaked into candidate archive", ev.kind));
        }
    }
    Ok(())
}

fn prestate_balance(archive: &RequestArchive) -> Result<i64, String> {
    let tables = archive.initial_prestate_tables()?;
    Ok(tables
        .iter()
        .find(|t| t.table == "ledger")
        .and_then(|t| t.rows.iter().find(|r| r.pk == "acct"))
        .and_then(|r| r.cols.get("bal"))
        .and_then(DbCell::as_i64)
        .unwrap_or(0))
}

fn request_from_event(ev: &slime_replay::request_run::RequestEvent) -> LiveRequest {
    let method = ev
        .payload
        .get("method")
        .and_then(Json::as_str)
        .unwrap_or("GET")
        .to_owned();
    let path = ev
        .payload
        .get("path")
        .and_then(Json::as_str)
        .unwrap_or("/")
        .to_owned();
    let payload = ev
        .payload
        .get("raw_hex")
        .and_then(Json::as_str)
        .and_then(|hx| hex_decode(hx).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|raw| raw.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()))
        .unwrap_or_default();
    let is_write = method == "POST" || method == "PUT";
    LiveRequest {
        request_id: ev.request_id.clone(),
        method,
        path,
        payload,
        deadline_ns: ev.monotonic_ns.unwrap_or(1_000_000),
        is_write,
    }
}

fn replay_via_handler(
    prog: &dyn LiveProgram,
    archive: &RequestArchive,
    bump_status: i64,
    live_io: bool,
) -> Result<CandidateRun, String> {
    assert_no_oracle_events(archive)?;
    let init_bal = prestate_balance(archive)?;
    let mut sim_state = LiveState::new(prog.meta().schema.clone(), 4096, prog.meta().capability_epoch)
        .map_err(|e| e.to_string())?;
    if sim_state
        .schema
        .fields
        .iter()
        .any(|f| f.name == "balance" && f.ty == FieldType::F64)
    {
        sim_state
            .set_field("balance", StateValue::F64(init_bal as f64))
            .map_err(|e| e.to_string())?;
    } else {
        sim_state
            .set_field("balance", StateValue::I64(init_bal))
            .map_err(|e| e.to_string())?;
    }

    let mut execs = Vec::new();
    for ev in &archive.events {
        if ev.kind == RunEventKind::RequestStart {
            let req = request_from_event(ev);
            let out = prog.handle(&mut sim_state, &req);
            let (resp, committed) = match out {
                RequestOutcome::Ok(r) => (r, true),
                RequestOutcome::AppRejected(r) => (r, false),
                RequestOutcome::Trap(msg) => return Err(msg),
            };
            execs.push(RequestExecution {
                request_id: req.request_id,
                response_status: resp.status + bump_status,
                response_body: resp.body,
                writes: resp.writes,
                span: resp.span,
                callers: resp.callers,
                committed,
            });
        }
    }
    Ok(CandidateRun {
        requests_executed: execs,
        opened_handles: Vec::new(),
        closed_handles: Vec::new(),
        ownership_violations: Vec::new(),
        inconclusive_gap: None,
        live_io_attempted: live_io,
        validation_probe_rejected: None,
    })
}

#[derive(Clone, Copy)]
enum FaultKind {
    None,
    InitPanic,
    ReplayFail,
    ReplayDiff,
    ReplayLiveIo,
    ReplayPanic,
    PostSwapCanaryTrap,
    PostSwapLiveTrapOnNth(u64),
    DeltaTrapOnWrite,
}

struct LedgerProgram {
    meta: VersionMeta,
    is_f64: bool,
    fault: FaultKind,
    trap_counter: AtomicU64,
}

impl LedgerProgram {
    fn new(generation: u64, label: &str, is_f64: bool, fault: FaultKind) -> Self {
        let schema = if is_f64 {
            schema_f64(generation)
        } else {
            schema_i64(generation)
        };
        Self {
            meta: VersionMeta {
                version_id: label.to_owned(),
                generation,
                content_sha256: digest(label),
                schema,
                capability_epoch: 1,
            },
            is_f64,
            fault,
            trap_counter: AtomicU64::new(0),
        }
    }

    fn new_with_epoch(generation: u64, label: &str, epoch: u64, sha: [u8; 32]) -> Self {
        Self {
            meta: VersionMeta {
                version_id: label.to_owned(),
                generation,
                content_sha256: sha,
                schema: schema_i64(generation),
                capability_epoch: epoch,
            },
            is_f64: false,
            fault: FaultKind::None,
            trap_counter: AtomicU64::new(0),
        }
    }
}

impl LiveProgram for LedgerProgram {
    fn meta(&self) -> &VersionMeta {
        &self.meta
    }

    fn init_check(&self, state: &LiveState) -> Result<(), String> {
        if matches!(self.fault, FaultKind::InitPanic) {
            panic!("planted init panic on gen {}", self.meta.generation);
        }
        let _ = state.get_field("balance").ok_or("missing balance")?;
        Ok(())
    }

    fn validate_invariant(&self, state: &LiveState) -> Result<(), String> {
        match state.get_field("balance") {
            Some(StateValue::I64(v)) if *v >= 0 => Ok(()),
            Some(StateValue::F64(v)) if *v >= 0.0 && v.is_finite() => Ok(()),
            other => Err(format!("invalid balance invariant: {other:?}")),
        }
    }

    fn prestate_before_request(&self, state: &LiveState, _req: &LiveRequest) -> Vec<TablePrestate> {
        let bal = match state.get_field("balance") {
            Some(StateValue::I64(v)) => *v,
            Some(StateValue::F64(v)) => v.round() as i64,
            _ => 0,
        };
        ledger_prestate(bal)
    }

    fn handle(&self, state: &mut LiveState, req: &LiveRequest) -> RequestOutcome {
        if matches!(self.fault, FaultKind::PostSwapCanaryTrap) && req.path == "/health" {
            return RequestOutcome::Trap("planted canary trap".to_owned());
        }
        if matches!(self.fault, FaultKind::DeltaTrapOnWrite) && req.path == "/delta_poison" {
            return RequestOutcome::Trap("planted delta trap".to_owned());
        }
        if let FaultKind::PostSwapLiveTrapOnNth(n) = self.fault {
            if req.path != "/health" {
                let hit = self.trap_counter.fetch_add(1, Ordering::Relaxed) + 1;
                if hit == n {
                    // Intentionally corrupt balance before trapping to prove rollback restores snapshot!
                    let _ = if self.is_f64 {
                        state.set_field("balance", StateValue::F64(-9999.0))
                    } else {
                        state.set_field("balance", StateValue::I64(-9999))
                    };
                    return RequestOutcome::Trap(format!("planted live trap on request #{hit}"));
                }
            }
        }
        if req.path == "/health" {
            return RequestOutcome::Ok(LiveResponse::ok(200, "healthy"));
        }
        if req.path == "/credit" || req.path == "/delta_poison" {
            let delta = req.payload.parse::<i64>().unwrap_or(1);
            if delta < 0 {
                return RequestOutcome::AppRejected(LiveResponse::ok(400, "negative credit"));
            }
            if self.is_f64 {
                let cur = match state.get_field("balance") {
                    Some(StateValue::F64(v)) => *v,
                    _ => return RequestOutcome::Trap("balance field type mismatch".to_owned()),
                };
                let next = cur + delta as f64;
                if let Err(e) = state.set_field("balance", StateValue::F64(next)) {
                    return RequestOutcome::Trap(e.to_string());
                }
                let next_i64 = next.round() as i64;
                let _ = state.heap.write(0, &next_i64.to_le_bytes());
                return RequestOutcome::Ok(LiveResponse {
                    status: 200,
                    body: format!("{next_i64}"),
                    writes: ledger_write(next_i64),
                    span: None,
                    callers: Vec::new(),
                    committed: true,
                });
            } else {
                let cur = match state.get_field("balance") {
                    Some(StateValue::I64(v)) => *v,
                    _ => return RequestOutcome::Trap("balance field type mismatch".to_owned()),
                };
                let next = cur + delta;
                if let Err(e) = state.set_field("balance", StateValue::I64(next)) {
                    return RequestOutcome::Trap(e.to_string());
                }
                let _ = state.heap.write(0, &next.to_le_bytes());
                return RequestOutcome::Ok(LiveResponse {
                    status: 200,
                    body: format!("{next}"),
                    writes: ledger_write(next),
                    span: None,
                    callers: Vec::new(),
                    committed: true,
                });
            }
        }
        if req.path == "/balance" {
            let val = match state.get_field("balance") {
                Some(StateValue::I64(v)) => *v,
                Some(StateValue::F64(v)) => *v as i64,
                _ => return RequestOutcome::Trap("missing balance".to_owned()),
            };
            return RequestOutcome::Ok(LiveResponse::ok(200, format!("{val}")));
        }
        RequestOutcome::AppRejected(LiveResponse::ok(404, "unknown path"))
    }

    fn prove_recording(&self, archive: &RequestArchive) -> Result<CandidateRun, String> {
        let saved_hits = self.trap_counter.load(Ordering::Relaxed);
        let res = match self.fault {
            FaultKind::ReplayFail => Err("planted offline replay failure".to_owned()),
            FaultKind::ReplayDiff => replay_via_handler(self, archive, 1, false),
            FaultKind::ReplayLiveIo => replay_via_handler(self, archive, 0, true),
            FaultKind::ReplayPanic => panic!("planted panic during recording replay"),
            _ => replay_via_handler(self, archive, 0, false),
        };
        self.trap_counter.store(saved_hits, Ordering::Relaxed);
        res
    }
}

fn migrate_i64_to_f64() -> MigrationFn {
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
            values: vec![
                StateValue::F64(bal),
                StateValue::Bool(true),
                StateValue::Bytes(blob),
            ],
            heap: old.heap.clone(),
            seq: old.seq,
            capability_epoch: old.capability_epoch,
            vm_snapshot: old.vm_snapshot.clone(),
        })
    })
}

fn migrate_f64_to_i64() -> MigrationFn {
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

fn init_updater(config: LiveConfig, heap_bytes: usize, blob_bytes: usize) -> (Arc<LiveUpdater>, Arc<Vec<u8>>) {
    let v0 = Arc::new(LedgerProgram::new(1, "v1-boot", false, FaultKind::None));
    let mut state = LiveState::new(v0.meta().schema.clone(), heap_bytes, 1).expect("init state");
    let blob = Arc::new(vec![0x5Au8; blob_bytes]);
    state
        .set_field("blob", StateValue::Bytes(Arc::clone(&blob)))
        .expect("set blob");
    let updater = Arc::new(LiveUpdater::new(config, v0, state).expect("init updater"));
    // Seed an initial live exchange so recording proof gate has >= 1 archive immediately.
    updater
        .serve(&make_req("seed-0", "GET", "/health", "", false))
        .expect("seed request");
    (updater, blob)
}

#[test]
fn w07_1000_updates_under_concurrent_load_zero_loss_and_sub_5ms_pause() {
    let enforce_timing = match std::env::var("SLIME_ENFORCE_TIMING").ok().as_deref() {
        Some("1") => true,
        Some("0") => false,
        _ => !cfg!(debug_assertions),
    };
    let config = LiveConfig {
        max_pause_budget_us: 5_000,
        min_recordings_for_update: 1,
        max_retained_recordings: 32,
        max_retained_recording_bytes: 2 * 1024 * 1024,
        probation_requests: 3,
        max_rollback_journal: 128,
        max_faulted_digests: 512,
        max_history_events: 128,
        probation_wait_timeout_ms: 1_000,
        auto_record_live_requests: true,
        ..LiveConfig::default()
    };
    let (updater, shared_blob) = init_updater(config, 1024 * 1024, 4 * 1024 * 1024);

    let stop = Arc::new(AtomicBool::new(false));
    let total_credits = Arc::new(AtomicU64::new(0));
    let total_served = Arc::new(AtomicU64::new(0));
    let total_failed = Arc::new(AtomicU64::new(0));

    let mut workers = Vec::new();
    for tid in 0..8u64 {
        let up = Arc::clone(&updater);
        let st = Arc::clone(&stop);
        let cred = Arc::clone(&total_credits);
        let ok = Arc::clone(&total_served);
        let bad = Arc::clone(&total_failed);
        workers.push(thread::spawn(move || {
            let mut local_idx = 0u64;
            while !st.load(Ordering::Relaxed) {
                local_idx += 1;
                let is_write = local_idx % 2 == 1;
                let req = if is_write {
                    make_req(
                        &format!("t{tid}-r{local_idx}"),
                        "POST",
                        "/credit",
                        "1",
                        true,
                    )
                } else {
                    make_req(&format!("t{tid}-r{local_idx}"), "GET", "/balance", "", false)
                };
                match up.serve(&req) {
                    Ok(resp) if resp.status == 200 => {
                        ok.fetch_add(1, Ordering::Relaxed);
                        if is_write {
                            cred.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    _ => {
                        bad.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }));
    }

    // Drive 1,000 updates mixing clean swaps, bidirectional type migrations, and planted faults.
    let mut active_is_f64 = false;
    let mut expected_clean = 0u64;
    let mut expected_faults = 0u64;
    let mut observed_clean = 0u64;
    let mut observed_faults = 0u64;
    let mut quarantined_sample: Option<[u8; 32]> = None;

    for i in 1..=1_000u64 {
        let base_gen = updater.active_generation().expect("active gen");
        let next_gen = updater.high_water_generation().max(base_gen) + 1;
        let label = format!("rel-{i}");
        let mut plan_migration: Option<MigrationFn> = None;
        let mut post_swap_probe: Option<LiveRequest> = None;
        let mut target_f64 = active_is_f64;

        let (candidate, is_fault) = match i % 10 {
            0 => {
                // Planted bad recording replay (EXIT_FAIL).
                (
                    Arc::new(LedgerProgram::new(next_gen, &label, active_is_f64, FaultKind::ReplayFail)),
                    true,
                )
            }
            1 => {
                // Planted schema type change WITHOUT converter (MigrationRequired).
                (
                    Arc::new(LedgerProgram::new(next_gen, &label, !active_is_f64, FaultKind::None)),
                    true,
                )
            }
            2 => {
                // Planted migration error.
                target_f64 = !active_is_f64;
                plan_migration = Some(Arc::new(|_, _| Err("planted conversion error".to_owned())));
                (
                    Arc::new(LedgerProgram::new(next_gen, &label, target_f64, FaultKind::None)),
                    true,
                )
            }
            3 => {
                // Planted migration panic.
                target_f64 = !active_is_f64;
                plan_migration = Some(Arc::new(|_, _| panic!("planted conversion panic")));
                (
                    Arc::new(LedgerProgram::new(next_gen, &label, target_f64, FaultKind::None)),
                    true,
                )
            }
            4 => {
                // Planted init panic.
                (
                    Arc::new(LedgerProgram::new(next_gen, &label, active_is_f64, FaultKind::InitPanic)),
                    true,
                )
            }
            5 => {
                // Planted post-swap canary trap (swaps in, fails probe, rolls back immediately!).
                let cand = Arc::new(LedgerProgram::new(
                    next_gen,
                    &label,
                    active_is_f64,
                    FaultKind::PostSwapCanaryTrap,
                ));
                if quarantined_sample.is_none() {
                    quarantined_sample = Some(cand.meta().content_sha256);
                }
                post_swap_probe = Some(make_req(&format!("probe-{i}"), "GET", "/health", "", false));
                (cand, true)
            }
            6 => {
                // Clean bidirectional type migration (i64 <-> f64) preserving 4 MiB Arc blob!
                target_f64 = !active_is_f64;
                plan_migration = Some(if target_f64 {
                    migrate_i64_to_f64()
                } else {
                    migrate_f64_to_i64()
                });
                post_swap_probe = Some(make_req(&format!("probe-{i}"), "GET", "/health", "", false));
                (
                    Arc::new(LedgerProgram::new(next_gen, &label, target_f64, FaultKind::None)),
                    false,
                )
            }
            _ => {
                // Clean same-schema code update.
                post_swap_probe = Some(make_req(&format!("probe-{i}"), "GET", "/health", "", false));
                (
                    Arc::new(LedgerProgram::new(next_gen, &label, active_is_f64, FaultKind::None)),
                    false,
                )
            }
        };

        let mut plan = UpdatePlan::new(base_gen, candidate);
        plan.migration = plan_migration;
        plan.post_swap_probe = post_swap_probe;

        if is_fault {
            expected_faults += 1;
            match updater.update(plan) {
                Err(_) | Ok(UpdateOutcome::RolledBackPostSwap { .. }) => {
                    observed_faults += 1;
                }
                Ok(UpdateOutcome::Committed { to_gen, .. }) => {
                    panic!("planted fault update #{i} unexpectedly committed as gen {to_gen}");
                }
            }
            assert_eq!(updater.active_generation().expect("gen unchanged"), base_gen);
        } else {
            expected_clean += 1;
            match updater.update(plan) {
                Ok(UpdateOutcome::Committed {
                    to_gen,
                    cutover_pause_us,
                    ..
                }) => {
                    assert_eq!(to_gen, next_gen);
                    if enforce_timing {
                        assert!(
                            cutover_pause_us < 5_000,
                            "swap #{i} cutover pause {cutover_pause_us} us exceeded 5 ms"
                        );
                    }
                    active_is_f64 = target_f64;
                    observed_clean += 1;
                }
                other => panic!("clean update #{i} failed: {other:?}"),
            }
        }
        assert!(updater.retained_slot_count().expect("slots") <= 2);
    }

    stop.store(true, Ordering::Relaxed);
    for w in workers {
        w.join().expect("worker joined");
    }

    // Re-attempting a quarantined faulted digest must fail closed.
    if let Some(bad_sha) = quarantined_sample {
        let base = updater.active_generation().expect("base");
        let reuse_gen = updater.high_water_generation().max(base) + 1;
        let reuse = Arc::new(LedgerProgram::new_with_epoch(reuse_gen, "reuse-bad", 1, bad_sha));
        let res = updater.update(UpdatePlan::new(base, reuse));
        assert!(matches!(res, Err(LiveError::FaultedVersionRejected { .. })));
    }

    // Verify zero lost requests, exact ledger conservation, blob identity, and bounded memory.
    let failed = total_failed.load(Ordering::Relaxed);
    let served = total_served.load(Ordering::Relaxed);
    let expected_balance = total_credits.load(Ordering::Relaxed) as i64;
    let actual_balance = match updater.active_field("balance").expect("balance field") {
        Some(StateValue::I64(v)) => v,
        Some(StateValue::F64(v)) => v.round() as i64,
        other => panic!("unexpected balance value: {other:?}"),
    };
    match updater.active_field("blob").expect("blob field") {
        Some(StateValue::Bytes(b)) => assert!(Arc::ptr_eq(&b, &shared_blob)),
        other => panic!("expected zero-copy preserved blob Arc, got {other:?}"),
    }

    let metrics = updater.metrics().expect("metrics");
    eprintln!(
        "W07_LOAD_METRICS updates_total=1000 clean={observed_clean} faults_rolled_back={observed_faults} served={served} failed={failed} balance={actual_balance}/{expected_balance} swap_us(p50={}/p95={}/p99={}/max={}) snap_us(p50={}/p95={}/p99={}/max={}) rb_us(p50={}/p95={}/p99={}/max={}) serve_us(p50={}/p95={}/p99={}/max={}) violations={} retained_slots={} recordings={} faulted_digests={}",
        metrics.swap_pauses.p50_us,
        metrics.swap_pauses.p95_us,
        metrics.swap_pauses.p99_us,
        metrics.swap_pauses.max_us,
        metrics.snapshot_pauses.p50_us,
        metrics.snapshot_pauses.p95_us,
        metrics.snapshot_pauses.p99_us,
        metrics.snapshot_pauses.max_us,
        metrics.rollback_pauses.p50_us,
        metrics.rollback_pauses.p95_us,
        metrics.rollback_pauses.p99_us,
        metrics.rollback_pauses.max_us,
        metrics.serve_latencies.p50_us,
        metrics.serve_latencies.p95_us,
        metrics.serve_latencies.p99_us,
        metrics.serve_latencies.max_us,
        metrics.swap_pause_violations,
        updater.retained_slot_count().expect("slots"),
        updater.recording_count().expect("recordings"),
        updater.faulted_digest_count().expect("faulted"),
    );

    assert_eq!(observed_clean, expected_clean);
    assert_eq!(observed_faults, expected_faults);
    assert_eq!(failed, 0, "lost or failed requests under live update load");
    assert!(served > 0, "concurrent workers must serve traffic during updates");
    assert_eq!(actual_balance, expected_balance, "ledger conservation mismatch");
    if enforce_timing {
        assert_eq!(metrics.swap_pause_violations, 0);
        assert!(metrics.swap_pauses.max_us < 5_000);
    } else {
        // Under unoptimized debug builds or SLIME_ENFORCE_TIMING=0 on shared CI VMs,
        // single-sample outliers reflect OS preemption rather than Phase 4 work.
        // Full strict < 5 ms max/violations enforcement runs via tools/perf_gate.sh.
        assert!(
            metrics.swap_pauses.p95_us < 5_000,
            "swap p95 {} us exceeded 5 ms",
            metrics.swap_pauses.p95_us
        );
        assert!(
            metrics.rollback_pauses.p95_us < 5_000,
            "rollback p95 {} us exceeded 5 ms",
            metrics.rollback_pauses.p95_us
        );
    }
    assert!(updater.retained_slot_count().expect("slots") <= 2);
    assert!(updater.recording_count().expect("recordings") <= 32);
    assert!(updater.faulted_digest_count().expect("faulted") <= 512);
    assert!(updater.audit_log().expect("audit").len() <= 128);
}

#[test]
fn w07_probation_live_trap_preserves_acknowledged_writes_and_retries_fault() {
    let config = LiveConfig {
        probation_requests: 4,
        max_rollback_journal: 16,
        ..LiveConfig::default()
    };
    let (updater, _) = init_updater(config, 64 * 1024, 16);
    updater
        .serve(&make_req("pre-1", "POST", "/credit", "5", true))
        .expect("pre-1");

    let v2 = Arc::new(LedgerProgram::new(
        2,
        "v2-trap-on-3rd",
        false,
        FaultKind::PostSwapLiveTrapOnNth(3),
    ));
    let out = updater.update(UpdatePlan::new(1, v2)).expect("swap to v2");
    assert!(matches!(
        out,
        UpdateOutcome::Committed {
            to_gen: 2,
            in_probation: true,
            ..
        }
    ));

    // Requests 1 & 2 succeed on v2 (acknowledged writes: +10, +20 -> balance 35).
    assert_eq!(
        updater
            .serve(&make_req("p-1", "POST", "/credit", "10", true))
            .expect("p-1")
            .body,
        "15"
    );
    assert_eq!(
        updater
            .serve(&make_req("p-2", "POST", "/credit", "20", true))
            .expect("p-2")
            .body,
        "35"
    );
    // Request 3 traps on v2 -> auto-rolls back to warm v1, replays p-1 & p-2, retries p-3 -> 42!
    let r3 = updater
        .serve(&make_req("p-3", "POST", "/credit", "7", true))
        .expect("p-3 must succeed via transparent rollback+retry");
    assert_eq!(r3.body, "42");
    assert_eq!(updater.active_generation().expect("gen"), 1);
    assert_eq!(updater.previous_generation().expect("prev"), None);
    assert_eq!(
        updater.active_field("balance").expect("bal"),
        Some(StateValue::I64(42))
    );

    // Double rollback must fail cleanly instead of reusing the faulted v2.
    assert!(matches!(updater.rollback(), Err(LiveError::NoRollbackTarget)));
    // Re-deploying the faulted v2 digest must be rejected.
    let v2_again = Arc::new(LedgerProgram::new(
        3,
        "v2-trap-on-3rd",
        false,
        FaultKind::None,
    ));
    assert!(matches!(
        updater.update(UpdatePlan::new(1, v2_again)),
        Err(LiveError::FaultedVersionRejected { .. })
    ));
}

fn wait_flag(flag: &AtomicBool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !flag.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_micros(200));
    }
    flag.load(Ordering::Acquire)
}

#[test]
fn w07_delta_catchup_trap_aborts_before_swap_without_losing_requests() {
    let config = LiveConfig {
        probation_requests: 0,
        ..LiveConfig::default()
    };
    let (updater, _) = init_updater(config, 64 * 1024, 16);

    let mig_entered = Arc::new(AtomicBool::new(false));
    let poison_arrived = Arc::new(AtomicBool::new(false));
    let up_w = Arc::clone(&updater);
    let entered_mig = Arc::clone(&mig_entered);
    let entered_w = Arc::clone(&mig_entered);
    let arrived_mig = Arc::clone(&poison_arrived);
    let arrived_w = Arc::clone(&poison_arrived);

    // Handshake strictly after Phase 2 enables delta tracking so `/delta_poison` always lands in the delta ring.
    let mig: MigrationFn = Arc::new(move |old: &LiveState, new_schema: &StateSchema| {
        entered_mig.store(true, Ordering::Release);
        assert!(
            wait_flag(&arrived_mig, Duration::from_secs(5)),
            "writer did not commit /delta_poison while migration was paused"
        );
        Ok(old.clone_with_schema(new_schema))
    });
    let writer = thread::spawn(move || {
        assert!(
            wait_flag(&entered_w, Duration::from_secs(5)),
            "migration did not enter before writer timeout"
        );
        let r = up_w
            .serve(&make_req("dp-1", "POST", "/delta_poison", "3", true))
            .expect("delta_poison succeeds on v1");
        arrived_w.store(true, Ordering::Release);
        r
    });

    let cand = Arc::new(LedgerProgram::new(
        2,
        "v2-delta-trap",
        false,
        FaultKind::DeltaTrapOnWrite,
    ));
    let mut plan = UpdatePlan::new(1, cand);
    plan.migration = Some(mig);
    let res = updater.update(plan);
    let w_resp = writer.join().expect("writer joined");
    assert_eq!(w_resp.body, "3");
    assert!(matches!(res, Err(LiveError::DeltaTrap { .. })));
    assert_eq!(updater.active_generation().expect("gen"), 1);
    assert_eq!(
        updater.active_field("balance").expect("bal"),
        Some(StateValue::I64(3))
    );
}

#[test]
fn w07_explicit_rollback_double_rollback_and_reverse_migration() {
    let config = LiveConfig {
        probation_requests: 0,
        max_rollback_journal: 2,
        ..LiveConfig::default()
    };
    let (updater, _) = init_updater(config, 64 * 1024, 16);
    updater
        .serve(&make_req("b0", "POST", "/credit", "10", true))
        .expect("b0");

    // 1. Journal-backed explicit rollback (within cap).
    let v2 = Arc::new(LedgerProgram::new(2, "v2-clean", false, FaultKind::None));
    updater.update(UpdatePlan::new(1, v2)).expect("swap v2");
    updater
        .serve(&make_req("b1", "POST", "/credit", "5", true))
        .expect("b1");
    let rb = updater.rollback().expect("explicit rollback");
    assert_eq!(rb.to_gen, 1);
    assert_eq!(rb.replayed_requests, 1);
    assert!(!rb.used_reverse_migration);
    assert_eq!(
        updater.active_field("balance").expect("bal"),
        Some(StateValue::I64(15))
    );
    assert!(matches!(updater.rollback(), Err(LiveError::NoRollbackTarget)));

    // 2. Overflow without reverse migration refuses silent data loss.
    let v3 = Arc::new(LedgerProgram::new(3, "v3-overflow", false, FaultKind::None));
    updater.update(UpdatePlan::new(1, v3)).expect("swap v3");
    for k in 0..3 {
        updater
            .serve(&make_req(&format!("ov-{k}"), "POST", "/credit", "2", true))
            .expect("ov");
    }
    assert!(matches!(updater.rollback(), Err(LiveError::RollbackDenied { .. })));
    // Explicit discard reports exact dropped count.
    let disc = updater
        .rollback_to_pre_swap_snapshot()
        .expect("explicit discard rollback");
    assert_eq!(disc.dropped_requests, 3);
    assert_eq!(
        updater.active_field("balance").expect("bal"),
        Some(StateValue::I64(15))
    );

    // 3. Overflow WITH reverse migration preserves all writes losslessly.
    let v4 = Arc::new(LedgerProgram::new(4, "v4-rev", true, FaultKind::None));
    let mut plan = UpdatePlan::new(1, v4);
    plan.migration = Some(migrate_i64_to_f64());
    plan.reverse_migration = Some(migrate_f64_to_i64());
    updater.update(plan).expect("swap v4");
    for k in 0..4 {
        updater
            .serve(&make_req(&format!("rev-{k}"), "POST", "/credit", "3", true))
            .expect("rev");
    }
    let rev_rb = updater.rollback().expect("reverse migration rollback");
    assert!(rev_rb.used_reverse_migration);
    assert_eq!(rev_rb.dropped_requests, 0);
    assert_eq!(
        updater.active_field("balance").expect("bal"),
        Some(StateValue::I64(27))
    );
}

#[test]
fn w07_recording_proof_fail_closed_controls() {
    let config = LiveConfig {
        min_recordings_for_update: 1,
        auto_record_live_requests: false,
        ..LiveConfig::default()
    };
    let v1 = Arc::new(LedgerProgram::new(1, "v1-proof", false, FaultKind::None));
    let state = LiveState::new(v1.meta().schema.clone(), 64 * 1024, 1).expect("state");
    let updater = LiveUpdater::new(config, v1, state).expect("updater");

    // 1. Empty recording buffer -> MissingRecordings (no proof bypass).
    let v2 = Arc::new(LedgerProgram::new(2, "v2-empty", false, FaultKind::None));
    assert!(matches!(
        updater.update(UpdatePlan::new(1, v2)),
        Err(LiveError::MissingRecordings {
            required_min: 1,
            found: 0
        })
    ));

    // Seed one valid SLMRUN02 recording.
    let good_case = record_live_exchange(
        "orders_v1",
        1,
        "handle_request",
        Vec::new(),
        &make_req("rec-1", "GET", "/health", "", false),
        &LiveResponse::ok(200, "healthy"),
    )
    .expect("record");
    assert!(updater.push_recording(good_case.clone()).expect("push"));

    // 2. EXIT_DIFF_FOR_REVIEW (status drift) -> rejected.
    let diff_cand = Arc::new(LedgerProgram::new(2, "v2-diff", false, FaultKind::ReplayDiff));
    assert!(matches!(
        updater.update(UpdatePlan::new(1, diff_cand)),
        Err(LiveError::ReplayProofFailed { exit_code: 2, .. })
    ));

    // 3. live_io_attempted -> EXIT_INCONCLUSIVE (4) -> rejected.
    let io_cand = Arc::new(LedgerProgram::new(2, "v2-io", false, FaultKind::ReplayLiveIo));
    assert!(matches!(
        updater.update(UpdatePlan::new(1, io_cand)),
        Err(LiveError::ReplayProofFailed { exit_code: 4, .. })
    ));

    // 4. Candidate panic during replay -> rejected.
    let panic_cand = Arc::new(LedgerProgram::new(2, "v2-panic", false, FaultKind::ReplayPanic));
    assert!(matches!(
        updater.update(UpdatePlan::new(1, panic_cand)),
        Err(LiveError::ReplayProofFailed { exit_code: 1, .. })
    ));

    // 5. Truncated / incomplete archive (both in-memory flag and real byte truncation) -> rejected.
    let mut bad_case = good_case.clone();
    bad_case.name = "truncated_flag".to_owned();
    bad_case.archive.truncated_tail = true;
    let mut plan = UpdatePlan::new(1, Arc::new(LedgerProgram::new(2, "v2-trunc", false, FaultKind::None)));
    plan.extra_recordings = vec![bad_case];
    assert!(matches!(
        updater.update(plan),
        Err(LiveError::ReplayProofFailed { exit_code: 4, .. })
    ));

    let enc = good_case.archive.encode().expect("encode SLMRUN02");
    let byte_trunc = RequestArchive::decode(&enc[..enc.len() - 5]).expect("decode torn SLMRUN02");
    assert!(byte_trunc.truncated_tail);
    let mut plan_bt = UpdatePlan::new(1, Arc::new(LedgerProgram::new(2, "v2-byte-trunc", false, FaultKind::None)));
    plan_bt.extra_recordings = vec![slime_live::RecordedCase {
        name: "truncated_bytes".to_owned(),
        archive: byte_trunc,
        contract: None,
    }];
    assert!(matches!(
        updater.update(plan_bt),
        Err(LiveError::ReplayProofFailed { exit_code: 4, .. })
    ));

    // 6. Contract schema version mismatch -> rejected.
    let contract = ProofContract {
        schema_version: Some(99),
        ..ProofContract::default()
    };
    let mut plan_c = UpdatePlan::new(1, Arc::new(LedgerProgram::new(2, "v2-schema", false, FaultKind::None)));
    plan_c.contract = Some(contract);
    assert!(matches!(
        updater.update(plan_c),
        Err(LiveError::ReplayProofFailed { exit_code: 4, .. })
    ));

    // 7. SQL durable write mismatch (EXIT_FAIL = 1) -> rejected and quarantined.
    let mut pre_cols = std::collections::BTreeMap::new();
    pre_cols.insert("id".to_owned(), DbCell::I64(1));
    pre_cols.insert("bal".to_owned(), DbCell::I64(100));
    let prestate = vec![TablePrestate {
        table: "accounts".to_owned(),
        columns: vec!["id".to_owned(), "bal".to_owned()],
        pk_column: "id".to_owned(),
        ddl: None,
        rows: vec![PrestateRow {
            pk: "1".to_owned(),
            version: 1,
            cols: pre_cols,
        }],
    }];
    let mut write_cols = std::collections::BTreeMap::new();
    write_cols.insert("bal".to_owned(), DbCell::I64(110));
    let sql_resp = LiveResponse {
        status: 200,
        body: "110".to_owned(),
        writes: vec![StagedWrite {
            table: "accounts".to_owned(),
            op: "update".to_owned(),
            pk: "1".to_owned(),
            version: 1,
            cols: write_cols,
        }],
        span: None,
        callers: Vec::new(),
        committed: true,
    };
    let sql_case = record_live_exchange(
        "orders_v1",
        1,
        "handle_request",
        prestate,
        &make_req("sql-1", "POST", "/credit", "10", true),
        &sql_resp,
    )
    .expect("sql record");
    struct WrongSqlWriteProgram(VersionMeta);
    impl LiveProgram for WrongSqlWriteProgram {
        fn meta(&self) -> &VersionMeta {
            &self.0
        }
        fn handle(&self, _state: &mut LiveState, _req: &LiveRequest) -> RequestOutcome {
            RequestOutcome::Ok(LiveResponse::ok(200, "110"))
        }
        fn prove_recording(&self, archive: &RequestArchive) -> Result<CandidateRun, String> {
            assert_no_oracle_events(archive)?;
            let mut bad_cols = std::collections::BTreeMap::new();
            bad_cols.insert("bal".to_owned(), DbCell::I64(999));
            let mut execs = Vec::new();
            for ev in &archive.events {
                if ev.kind == RunEventKind::RequestStart {
                    execs.push(RequestExecution {
                        request_id: ev.request_id.clone(),
                        response_status: 200,
                        response_body: "110".to_owned(),
                        writes: vec![StagedWrite {
                            table: "accounts".to_owned(),
                            op: "update".to_owned(),
                            pk: "1".to_owned(),
                            version: 1,
                            cols: bad_cols.clone(),
                        }],
                        span: None,
                        callers: Vec::new(),
                        committed: true,
                    });
                }
            }
            Ok(CandidateRun {
                requests_executed: execs,
                opened_handles: Vec::new(),
                closed_handles: Vec::new(),
                ownership_violations: Vec::new(),
                inconclusive_gap: None,
                live_io_attempted: false,
                validation_probe_rejected: None,
            })
        }
    }
    let bad_sql_prog = Arc::new(WrongSqlWriteProgram(VersionMeta {
        version_id: "v2-bad-sql".to_owned(),
        generation: 2,
        content_sha256: digest("v2-bad-sql"),
        schema: schema_i64(2),
        capability_epoch: 1,
    }));
    let mut sql_plan = UpdatePlan::new(1, bad_sql_prog);
    sql_plan.extra_recordings = vec![sql_case];
    assert!(matches!(
        updater.update(sql_plan),
        Err(LiveError::ReplayProofFailed { exit_code: 1, .. })
    ));

    assert_eq!(updater.active_generation().expect("gen"), 1);
}

#[test]
fn w07_stale_generation_epoch_and_non_quarantined_plan_errors() {
    let (updater, _) = init_updater(LiveConfig::default(), 64 * 1024, 16);

    // Zero digest rejected.
    let zero_sha = Arc::new(LedgerProgram::new_with_epoch(2, "zero", 1, [0u8; 32]));
    assert!(matches!(
        updater.update(UpdatePlan::new(1, zero_sha)),
        Err(LiveError::InvalidConfig(_))
    ));

    // Stale expected_base_gen rejected.
    let ok_sha = digest("healthy-reusable");
    let stale_cand = Arc::new(LedgerProgram::new_with_epoch(2, "stale", 1, ok_sha));
    assert!(matches!(
        updater.update(UpdatePlan::new(99, stale_cand)),
        Err(LiveError::StaleBaseGeneration {
            expected: 99,
            actual: 1
        })
    ));

    // Non-monotonic generation rejected.
    let same_gen = Arc::new(LedgerProgram::new_with_epoch(1, "same-gen", 1, ok_sha));
    assert!(matches!(
        updater.update(UpdatePlan::new(1, same_gen)),
        Err(LiveError::NonMonotonicGeneration {
            active: 1,
            attempted: 1
        })
    ));

    // Epoch mismatch rejected.
    let wrong_epoch = Arc::new(LedgerProgram::new_with_epoch(2, "epoch", 2, ok_sha));
    assert!(matches!(
        updater.update(UpdatePlan::new(1, wrong_epoch)),
        Err(LiveError::EpochMismatch {
            expected: 1,
            actual: 2
        })
    ));

    // Plan-level failures above must NOT quarantine a healthy digest!
    let valid_reuse = Arc::new(LedgerProgram::new_with_epoch(2, "reuse-ok", 1, ok_sha));
    assert!(matches!(
        updater.update(UpdatePlan::new(1, valid_reuse)),
        Ok(UpdateOutcome::Committed { to_gen: 2, .. })
    ));
}

#[test]
fn w07_100mib_cow_heap_update_pause_under_5ms() {
    let hundred_mib = 100 * 1024 * 1024;
    let v0 = Arc::new(LedgerProgram::new(1, "v1-100mib", false, FaultKind::None));
    let mut state = LiveState::new(v0.meta().schema.clone(), hundred_mib, 1).expect("init state");
    // Materialize all 25,600 distinct 4 KiB pages with non-zero unique bytes (zero shared-zero aliasing!).
    let mut page_buf = [0u8; 4096];
    let n_pages = hundred_mib / 4096;
    for p in 0..n_pages {
        page_buf[0] = ((p % 251) + 1) as u8;
        page_buf[1] = ((p / 251) % 251) as u8;
        page_buf[4095] = 0xA5;
        state.heap.write(p * 4096, &page_buf).expect("populate page");
    }
    // Commit 1 dirty write right before snapshot cutover.
    state.heap.write(123 * 4096, &[0xDE, 0xAD, 0xBE, 0xEF]).expect("dirty page");

    let updater = LiveUpdater::new(LiveConfig::default(), v0, state).expect("init updater");
    updater
        .serve(&make_req("seed-100", "GET", "/health", "", false))
        .expect("seed request");

    // Update with type migration over the populated 100 MiB CoW heap.
    let v2 = Arc::new(LedgerProgram::new(2, "v2-100mib", true, FaultKind::None));
    let mut plan = UpdatePlan::new(1, v2);
    plan.migration = Some(migrate_i64_to_f64());
    match updater.update(plan).expect("100MiB live update") {
        UpdateOutcome::Committed {
            snapshot_pause_us,
            cutover_pause_us,
            migrated,
            ..
        } => {
            assert!(migrated);
            eprintln!(
                "W07_100MIB_PAUSE snapshot_pause_us={snapshot_pause_us} cutover_pause_us={cutover_pause_us}"
            );
            assert!(snapshot_pause_us < 5_000, "100MiB snapshot pause {snapshot_pause_us} us >= 5 ms");
            assert!(cutover_pause_us < 5_000, "100MiB cutover pause {cutover_pause_us} us >= 5 ms");
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    // Verify dirty page and far untouched page both survived intact.
    assert_eq!(
        updater.read_active_heap(123 * 4096, 4).expect("dirty read"),
        vec![0xDE, 0xAD, 0xBE, 0xEF]
    );
    let far_page = n_pages - 1;
    let far = updater.read_active_heap(far_page * 4096, 2).expect("far read");
    assert_eq!(far, vec![((far_page % 251) + 1) as u8, ((far_page / 251) % 251) as u8]);
    assert_eq!(updater.active_status().expect("status"), SlotStatus::Probation { remaining: 4 });
}

fn build_mir_step_module(name: &str, mult: i64, world_fields: Vec<FieldDef>) -> Module {
    let span = Span::synthetic();
    let mut m = Module::new(name);
    m.add_struct(StructDef {
        id: StructId(0),
        name: "World".to_owned(),
        fields: world_fields,
        is_copy: true,
        is_world: true,
        span,
    });
    m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "acc".to_owned(),
        ty: Type::I64,
        init: ConstValue::I64(0),
        is_param: false,
        is_mut: true,
        span,
    });
    let mut f = Function::new("step", Type::I64, span);
    let entry = f.add_block();
    f.entry_block = entry;
    let p_state = f.add_param("state", Type::I64, false, span);
    let p_delta = f.add_param("delta", Type::I64, false, span);
    let scaled = f.add_local("scaled", Type::I64, false, span);
    let out = f.add_local("out", Type::I64, false, span);
    f.block_mut(entry).push(Statement::Assign {
        place: slime_mir::Place::local(scaled),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::Copy(slime_mir::Place::local(p_delta)),
            rhs: Operand::Const(ConstValue::I64(mult)),
        },
        span,
    });
    f.block_mut(entry).push(Statement::Assign {
        place: slime_mir::Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(slime_mir::Place::local(p_state)),
            rhs: Operand::Copy(slime_mir::Place::local(scaled)),
        },
        span,
    });
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Copy(slime_mir::Place::local(out)),
        span,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid MIR module");
    m
}

#[test]
fn w07_real_mir_vm_live_update_slmsnp01_and_schema_migration() {
    let span = Span::synthetic();
    let v1_mod = Arc::new(build_mir_step_module(
        "mir_v1",
        1,
        vec![FieldDef {
            name: "count".to_owned(),
            ty: Type::I64,
            span,
            default_value: None,
        }],
    ));
    let v2_add_mod = Arc::new(build_mir_step_module(
        "mir_v2_add",
        1,
        vec![
            FieldDef {
                name: "count".to_owned(),
                ty: Type::I64,
                span,
                default_value: None,
            },
            FieldDef {
                name: "scale".to_owned(),
                ty: Type::I64,
                span,
                default_value: Some(ConstValue::I64(2)),
            },
        ],
    ));
    let v3_type_mod = Arc::new(build_mir_step_module(
        "mir_v3_type",
        1,
        vec![FieldDef {
            name: "count".to_owned(),
            ty: Type::F64,
            span,
            default_value: None,
        }],
    ));
    let v3_diff_body_mod = Arc::new(build_mir_step_module(
        "mir_v1",
        999,
        vec![FieldDef {
            name: "count".to_owned(),
            ty: Type::I64,
            span,
            default_value: None,
        }],
    ));
    // Defect #11: digest ignores tag and hashes actual MIR structure/constants.
    assert_eq!(
        VmLiveProgram::module_digest(&v1_mod, "step", "tag-a"),
        VmLiveProgram::module_digest(&v1_mod, "step", "tag-b")
    );
    assert_ne!(
        VmLiveProgram::module_digest(&v1_mod, "step", "same"),
        VmLiveProgram::module_digest(&v3_diff_body_mod, "step", "same")
    );

    // 1. Strict slime_replay::schema migration (additive explicit default OK; type change rejected without converter).
    let old_world = Value::Struct {
        id: StructId(0),
        fields: vec![Value::I64(41)],
    };
    let migrated_add =
        migrate_mir_world(&v1_mod, &v2_add_mod, "World", &old_world, &[], None).expect("additive");
    assert_eq!(
        migrated_add,
        Value::Struct {
            id: StructId(0),
            fields: vec![Value::I64(41), Value::I64(2)],
        }
    );
    assert!(matches!(
        migrate_mir_world(&v1_mod, &v3_type_mod, "World", &old_world, &[], None),
        Err(LiveError::MigrationFailed { .. })
    ));
    let conv: slime_live::MirWorldConverter = Arc::new(|val, _old, _new| match val {
        Value::Struct { fields, .. } => match fields.first() {
            Some(Value::I64(n)) => Ok(Value::Struct {
                id: StructId(0),
                fields: vec![Value::F64(*n as f64)],
            }),
            other => Err(format!("bad field: {other:?}")),
        },
        other => Err(format!("expected struct: {other:?}")),
    });
    let migrated_type =
        migrate_mir_world(&v1_mod, &v3_type_mod, "World", &old_world, &[], Some(&conv))
            .expect("explicit converter");
    assert_eq!(
        migrated_type,
        Value::Struct {
            id: StructId(0),
            fields: vec![Value::F64(41.0)],
        }
    );

    // Panic inside MirWorldConverter must be contained cleanly.
    let panic_conv: slime_live::MirWorldConverter = Arc::new(|_, _, _| panic!("boom converter"));
    assert!(matches!(
        migrate_mir_world(&v1_mod, &v3_type_mod, "World", &old_world, &[], Some(&panic_conv)),
        Err(LiveError::MigrationPanicked { .. })
    ));

    // Defect #7: MirWorldConverter returning scalar or wrong field type must be rejected.
    let scalar_conv: slime_live::MirWorldConverter = Arc::new(|_, _, _| Ok(Value::I64(42)));
    assert!(matches!(
        migrate_mir_world(&v1_mod, &v3_type_mod, "World", &old_world, &[], Some(&scalar_conv)),
        Err(LiveError::MigrationInvalidState(_))
    ));
    let wrong_ty_conv: slime_live::MirWorldConverter = Arc::new(|_, _, _| {
        Ok(Value::Struct {
            id: StructId(0),
            fields: vec![Value::I64(41)],
        })
    });
    assert!(matches!(
        migrate_mir_world(&v1_mod, &v3_type_mod, "World", &old_world, &[], Some(&wrong_ty_conv)),
        Err(LiveError::MigrationInvalidState(_))
    ));

    // 2. Host VmLiveProgram inside LiveUpdater with real SLMSNP01 snapshot round-trip.
    let make_vm_prog = |generation: u64, tag: &str, m: Arc<Module>| {
        let meta = VersionMeta {
            version_id: tag.to_owned(),
            generation,
            content_sha256: VmLiveProgram::module_digest(&m, "step", tag),
            schema: schema_i64(generation),
            capability_epoch: 1,
        };
        let handle = Arc::new(
            |module: &Module, handler: &str, state: &mut LiveState, req: &LiveRequest| {
                let delta = req.payload.parse::<i64>().unwrap_or(0);
                let cur = match state.get_field("balance") {
                    Some(StateValue::I64(v)) => *v,
                    _ => return RequestOutcome::Trap("bad balance".to_owned()),
                };
                let mut vm = Vm::new(module);
                let res = vm.call_by_name(handler, vec![Value::I64(cur), Value::I64(delta)]);
                match res {
                    Ok(Value::I64(next)) => {
                        let _ = vm.write_global(GlobalId(0), Value::I64(next));
                        let meta_snap = VersionMeta {
                            version_id: "snap".to_owned(),
                            generation: state.schema.generation,
                            content_sha256: [1u8; 32],
                            schema: state.schema.clone(),
                            capability_epoch: state.capability_epoch,
                        };
                        match snapshot_vm_for_update(&vm, &meta_snap, state.seq + 1)
                            .and_then(|s| roundtrip_slmsnp01(&s))
                        {
                            Ok(s) => state.vm_snapshot = Some(s),
                            Err(e) => return RequestOutcome::Trap(e.to_string()),
                        }
                        let _ = state.set_field("balance", StateValue::I64(next));
                        RequestOutcome::Ok(LiveResponse::ok(200, format!("{next}")))
                    }
                    other => RequestOutcome::Trap(format!("VM returned {other:?}")),
                }
            },
        );
        let prove = Arc::new(|module: &Module, handler: &str, archive: &RequestArchive| {
            assert_no_oracle_events(archive)?;
            let mut cur = prestate_balance(archive)?;
            let mut execs = Vec::new();
            for ev in &archive.events {
                if ev.kind == RunEventKind::RequestStart {
                    let req = request_from_event(ev);
                    let delta = req.payload.parse::<i64>().unwrap_or(0);
                    let mut vm = Vm::new(module);
                    match vm.call_by_name(handler, vec![Value::I64(cur), Value::I64(delta)]) {
                        Ok(Value::I64(next)) => {
                            cur = next;
                            execs.push(RequestExecution {
                                request_id: req.request_id,
                                response_status: 200,
                                response_body: format!("{next}"),
                                writes: Vec::new(),
                                span: None,
                                callers: Vec::new(),
                                committed: true,
                            });
                        }
                        other => return Err(format!("VM replay returned {other:?}")),
                    }
                }
            }
            Ok(CandidateRun {
                requests_executed: execs,
                opened_handles: Vec::new(),
                closed_handles: Vec::new(),
                ownership_violations: Vec::new(),
                inconclusive_gap: None,
                live_io_attempted: false,
                validation_probe_rejected: None,
            })
        });
        Arc::new(VmLiveProgram::new(meta, m, "step", 0, handle, prove))
    };

    let p1 = make_vm_prog(1, "mir-v1", Arc::clone(&v1_mod));
    let mut s1 = LiveState::new(p1.meta().schema.clone(), 4096, 1).expect("s1");
    s1.vm_snapshot = Some(p1.capture_initial_snapshot(Value::I64(0), 1).expect("init snap"));
    let updater = LiveUpdater::new(
        LiveConfig {
            probation_requests: 0,
            ..LiveConfig::default()
        },
        p1,
        s1,
    )
    .expect("updater");

    assert_eq!(
        updater
            .serve(&make_req("m-1", "POST", "/step", "5", true))
            .expect("m-1")
            .body,
        "5"
    );
    let snap_bytes = updater.snapshot_active_slmsnp01(2).expect("vm slmsnp01");
    let snap = decode_snapshot_bin(&snap_bytes).expect("decode vm slmsnp01");
    assert_eq!(snap.globals.len(), 1);

    let p2 = make_vm_prog(2, "mir-v2", Arc::clone(&v3_type_mod));
    updater.update(UpdatePlan::new(1, p2)).expect("swap mir-v2");
    assert_eq!(
        updater
            .serve(&make_req("m-2", "POST", "/step", "5", true))
            .expect("m-2")
            .body,
        "10"
    );
    // Roll back from mir-v2 to warm mir-v1 and confirm m-2 is preserved (5 + 5 = 10 -> +5 = 15)!
    let rb = updater.rollback().expect("rollback mir-v2 -> mir-v1");
    assert_eq!(rb.to_gen, 1);
    assert_eq!(rb.replayed_requests, 1);
    assert_eq!(
        updater.active_field("balance").expect("bal"),
        Some(StateValue::I64(10))
    );
    assert_eq!(
        updater
            .serve(&make_req("m-3", "POST", "/step", "5", true))
            .expect("m-3")
            .body,
        "15"
    );
}

#[test]
fn w07_round2_regressions_all_review_defects() {
    // Defect #4: min_recordings_for_update == 0 rejected, empty & unreplied archives rejected.
    let v_zero = Arc::new(LedgerProgram::new(1, "r2-v1", false, FaultKind::None));
    let s_zero = LiveState::new(v_zero.meta().schema.clone(), 4096, 1).expect("s");
    assert!(matches!(
        LiveUpdater::new(
            LiveConfig {
                min_recordings_for_update: 0,
                ..LiveConfig::default()
            },
            v_zero,
            s_zero
        ),
        Err(LiveError::InvalidConfig(_))
    ));

    let (updater, _) = init_updater(
        LiveConfig {
            probation_requests: 0,
            max_rollback_journal: 0,
            auto_record_live_requests: false,
            ..LiveConfig::default()
        },
        4096,
        16,
    );
    let empty_archive = RequestArchive::new(RequestHeader::default());
    let mut empty_plan = UpdatePlan::new(
        1,
        Arc::new(LedgerProgram::new(2, "r2-empty-rec", false, FaultKind::None)),
    );
    empty_plan.extra_recordings = vec![slime_live::RecordedCase {
        name: "empty".to_owned(),
        archive: empty_archive,
        contract: None,
    }];
    assert!(matches!(
        updater.update(empty_plan),
        Err(LiveError::ReplayProofFailed {
            error_code,
            exit_code: 4,
            ..
        }) if error_code == "E_INCONCLUSIVE_EMPTY_ARCHIVE"
    ));

    // Unreplied archive (RequestStart with no ResponseSent) rejected.
    let mut rec = slime_replay::RequestRecorder::new(
        slime_replay::RecordPolicy {
            mode: slime_replay::RecordMode::All,
            tier: slime_replay::CaptureTier::Complete,
            capture_unrelated: true,
            ..slime_replay::RecordPolicy::default()
        },
        RequestHeader::default(),
    )
    .expect("recorder");
    rec.record_request_start("u-1", 1, "GET", "/health", b"GET /health HTTP/1.1\r\n\r\n", None, 1);
    let mut unreplied_plan = UpdatePlan::new(
        1,
        Arc::new(LedgerProgram::new(2, "r2-unreplied", false, FaultKind::None)),
    );
    unreplied_plan.extra_recordings = vec![slime_live::RecordedCase {
        name: "unreplied".to_owned(),
        archive: rec.finish(),
        contract: None,
    }];
    assert!(matches!(
        updater.update(unreplied_plan),
        Err(LiveError::ReplayProofFailed {
            exit_code: 4,
            ..
        })
    ));

    // Defect #1: write probe with max_rollback_journal == 0 marks overflow -> RollbackDenied.
    let seed_ok = record_live_exchange(
        "default_v1",
        1,
        "handle_request",
        ledger_prestate(0),
        &make_req("seed-probe", "GET", "/health", "", false),
        &LiveResponse::ok(200, "healthy"),
    )
    .expect("seed record");
    assert!(updater.push_recording(seed_ok).expect("push seed"));
    let v2 = Arc::new(LedgerProgram::new(2, "r2-probe-write", false, FaultKind::None));
    let mut probe_plan = UpdatePlan::new(1, v2);
    probe_plan.post_swap_probe = Some(make_req("wp-1", "POST", "/credit", "100", true));
    updater.update(probe_plan).expect("swap with write probe");
    assert_eq!(updater.active_field("balance").expect("bal"), Some(StateValue::I64(100)));
    assert!(matches!(updater.rollback(), Err(LiveError::RollbackDenied { .. })));

    // Defect #10: live_io_attempted (exit 4) IS quarantined.
    let (up_io, _) = init_updater(LiveConfig::default(), 4096, 16);
    let io_cand = Arc::new(LedgerProgram::new(2, "r2-live-io", false, FaultKind::ReplayLiveIo));
    assert!(matches!(
        up_io.update(UpdatePlan::new(1, io_cand)),
        Err(LiveError::ReplayProofFailed { exit_code: 4, .. })
    ));
    let io_retry = Arc::new(LedgerProgram::new(2, "r2-live-io", false, FaultKind::None));
    assert!(matches!(
        up_io.update(UpdatePlan::new(1, io_retry)),
        Err(LiveError::FaultedVersionRejected { .. })
    ));

    // Defect #8: high-water generation blocks reusing gen 2 after rolling back to gen 1.
    let (up_hwm, _) = init_updater(
        LiveConfig {
            probation_requests: 0,
            ..LiveConfig::default()
        },
        4096,
        16,
    );
    up_hwm
        .update(UpdatePlan::new(
            1,
            Arc::new(LedgerProgram::new(2, "r2-gen2", false, FaultKind::None)),
        ))
        .expect("swap gen 2");
    up_hwm.rollback().expect("rollback to gen 1");
    assert!(matches!(
        up_hwm.update(UpdatePlan::new(
            1,
            Arc::new(LedgerProgram::new(2, "r2-gen2-stale", false, FaultKind::None)),
        )),
        Err(LiveError::NonMonotonicGeneration { active: 2, attempted: 2 })
    ));

    // Defect #9: denied fault rollback does NOT quarantine active v2.
    let (up_q, _) = init_updater(
        LiveConfig {
            probation_requests: 0,
            max_rollback_journal: 1,
            rollback_on_trap_when_active: true,
            ..LiveConfig::default()
        },
        4096,
        16,
    );
    up_q.update(UpdatePlan::new(
        1,
        Arc::new(LedgerProgram::new(2, "r2-no-poison", false, FaultKind::PostSwapLiveTrapOnNth(3))),
    ))
    .expect("swap v2");
    up_q.serve(&make_req("q-1", "POST", "/credit", "1", true)).expect("q-1");
    up_q.serve(&make_req("q-2", "POST", "/credit", "1", true)).expect("q-2 overflow");
    assert!(matches!(
        up_q.serve(&make_req("q-3", "POST", "/credit", "1", true)),
        Err(LiveError::RollbackDenied { .. })
    ));
    assert_eq!(up_q.faulted_digest_count().expect("not quarantined"), 0);
    assert_eq!(up_q.active_generation().expect("still v2"), 2);

    // Defect #12: RecordingBuffer enforces exact encoded byte size including header.
    let big_case = record_live_exchange(
        "schema_long_name",
        1,
        "handle_request",
        Vec::new(),
        &make_req("sz-1", "GET", "/health", "", false),
        &LiveResponse::ok(200, "healthy"),
    )
    .expect("record");
    let exact_len = big_case.archive.encode().expect("encode").len();
    assert!(exact_len > 256);
    let mut buf = RecordingBuffer::new(10, exact_len - 1);
    assert!(!buf.push(big_case.clone()));
    let mut buf_fit = RecordingBuffer::new(10, exact_len);
    assert!(buf_fit.push(big_case));
}

#[test]
fn w07_round2_app_rejected_delta_and_rollback_and_invariant_guards() {
    // Defect #2: AppRejected on already-committed delta request aborts with DeltaTrap.
    struct RejectSpecialProgram {
        meta: VersionMeta,
        reject_special: bool,
        negative_on_replay: bool,
    }
    impl LiveProgram for RejectSpecialProgram {
        fn meta(&self) -> &VersionMeta {
            &self.meta
        }
        fn validate_invariant(&self, state: &LiveState) -> Result<(), String> {
            match state.get_field("balance") {
                Some(StateValue::I64(v)) if *v >= 0 => Ok(()),
                other => Err(format!("negative balance {other:?}")),
            }
        }
        fn prestate_before_request(&self, state: &LiveState, _req: &LiveRequest) -> Vec<TablePrestate> {
            let bal = match state.get_field("balance") {
                Some(StateValue::I64(v)) => *v,
                _ => 0,
            };
            ledger_prestate(bal)
        }
        fn handle(&self, state: &mut LiveState, req: &LiveRequest) -> RequestOutcome {
            if req.path == "/health" {
                return RequestOutcome::Ok(LiveResponse::ok(200, "healthy"));
            }
            if req.path == "/special" {
                if self.reject_special {
                    return RequestOutcome::AppRejected(LiveResponse::ok(400, "unsupported"));
                }
                if self.negative_on_replay && state.seq > 0 {
                    let _ = state.set_field("balance", StateValue::I64(-500));
                    return RequestOutcome::Ok(LiveResponse::ok(200, "-500"));
                }
                let cur = match state.get_field("balance") {
                    Some(StateValue::I64(v)) => *v,
                    _ => 0,
                };
                let next = cur + 50;
                let _ = state.set_field("balance", StateValue::I64(next));
                return RequestOutcome::Ok(LiveResponse {
                    status: 200,
                    body: format!("{next}"),
                    writes: ledger_write(next),
                    span: None,
                    callers: Vec::new(),
                    committed: true,
                });
            }
            RequestOutcome::AppRejected(LiveResponse::ok(404, "missing"))
        }
        fn prove_recording(&self, archive: &RequestArchive) -> Result<CandidateRun, String> {
            replay_via_handler(self, archive, 0, false)
        }
    }

    // Part A: Delta catch-up AppRejected -> DeltaTrap (balance stays 50 on v1!).
    let p1 = Arc::new(RejectSpecialProgram {
        meta: VersionMeta {
            version_id: "sp-v1".to_owned(),
            generation: 1,
            content_sha256: digest("sp-v1"),
            schema: schema_i64(1),
            capability_epoch: 1,
        },
        reject_special: false,
        negative_on_replay: false,
    });
    let s1 = LiveState::new(p1.meta().schema.clone(), 4096, 1).expect("s1");
    let up = Arc::new(LiveUpdater::new(
        LiveConfig {
            probation_requests: 0,
            ..LiveConfig::default()
        },
        p1,
        s1,
    )
    .expect("up"));
    up.serve(&make_req("sp-seed", "GET", "/health", "", false)).expect("seed");
    let mig_entered = Arc::new(AtomicBool::new(false));
    let arrived = Arc::new(AtomicBool::new(false));
    let entered_m = Arc::clone(&mig_entered);
    let entered_w = Arc::clone(&mig_entered);
    let arrived_m = Arc::clone(&arrived);
    let arrived_w = Arc::clone(&arrived);
    let up_w = Arc::clone(&up);
    let mig: MigrationFn = Arc::new(move |old, ns| {
        entered_m.store(true, Ordering::Release);
        assert!(
            wait_flag(&arrived_m, Duration::from_secs(5)),
            "writer did not commit /special while migration was paused"
        );
        Ok(old.clone_with_schema(ns))
    });
    let t = thread::spawn(move || {
        assert!(
            wait_flag(&entered_w, Duration::from_secs(5)),
            "migration did not enter before writer timeout"
        );
        up_w.serve(&make_req("sp-1", "POST", "/special", "", true)).expect("special ok on v1");
        arrived_w.store(true, Ordering::Release);
    });
    let mut plan = UpdatePlan::new(
        1,
        Arc::new(RejectSpecialProgram {
            meta: VersionMeta {
                version_id: "sp-v2".to_owned(),
                generation: 2,
                content_sha256: digest("sp-v2"),
                schema: schema_i64(2),
                capability_epoch: 1,
            },
            reject_special: true,
            negative_on_replay: false,
        }),
    );
    plan.migration = Some(mig);
    let res = up.update(plan);
    t.join().expect("join");
    assert!(matches!(res, Err(LiveError::DeltaTrap { .. })));
    assert_eq!(up.active_field("balance").expect("bal"), Some(StateValue::I64(50)));

    // Part B: Rollback AppRejected -> RollbackReplayFailed (never silently drops +25!).
    let rp1 = Arc::new(RejectSpecialProgram {
        meta: VersionMeta {
            version_id: "rp-v1".to_owned(),
            generation: 1,
            content_sha256: digest("rp-v1"),
            schema: schema_i64(1),
            capability_epoch: 1,
        },
        reject_special: true,
        negative_on_replay: false,
    });
    let up_r = LiveUpdater::new(
        LiveConfig {
            probation_requests: 0,
            ..LiveConfig::default()
        },
        rp1,
        LiveState::new(schema_i64(1), 4096, 1).expect("sr1"),
    )
    .expect("up_r");
    up_r.serve(&make_req("rp-seed", "GET", "/health", "", false)).expect("seed");
    up_r.update(UpdatePlan::new(
        1,
        Arc::new(RejectSpecialProgram {
            meta: VersionMeta {
                version_id: "rp-v2".to_owned(),
                generation: 2,
                content_sha256: digest("rp-v2"),
                schema: schema_i64(2),
                capability_epoch: 1,
            },
            reject_special: false,
            negative_on_replay: false,
        }),
    ))
    .expect("swap rp-v2");
    up_r.serve(&make_req("rp-1", "POST", "/special", "", true)).expect("rp-1");
    assert!(matches!(up_r.rollback(), Err(LiveError::RollbackReplayFailed { .. })));
    assert_eq!(up_r.active_generation().expect("still v2"), 2);
    assert_eq!(up_r.active_field("balance").expect("kept 50"), Some(StateValue::I64(50)));

    // Part C: Rollback validate_invariant failure -> RollbackReplayFailed (blocks -500!).
    let ip1 = Arc::new(RejectSpecialProgram {
        meta: VersionMeta {
            version_id: "ip-v1".to_owned(),
            generation: 1,
            content_sha256: digest("ip-v1"),
            schema: schema_i64(1),
            capability_epoch: 1,
        },
        reject_special: false,
        negative_on_replay: true,
    });
    let up_i = LiveUpdater::new(
        LiveConfig {
            probation_requests: 0,
            ..LiveConfig::default()
        },
        ip1,
        LiveState::new(schema_i64(1), 4096, 1).expect("si1"),
    )
    .expect("up_i");
    up_i.serve(&make_req("ip-seed", "GET", "/health", "", false)).expect("seed");
    up_i.update(UpdatePlan::new(
        1,
        Arc::new(RejectSpecialProgram {
            meta: VersionMeta {
                version_id: "ip-v2".to_owned(),
                generation: 2,
                content_sha256: digest("ip-v2"),
                schema: schema_i64(2),
                capability_epoch: 1,
            },
            reject_special: false,
            negative_on_replay: false,
        }),
    ))
    .expect("swap ip-v2");
    up_i.serve(&make_req("ip-1", "POST", "/special", "", true)).expect("ip-1");
    assert!(matches!(up_i.rollback(), Err(LiveError::RollbackReplayFailed { .. })));
    assert_eq!(up_i.active_generation().expect("still v2"), 2);
    assert_eq!(up_i.active_field("balance").expect("kept 50"), Some(StateValue::I64(50)));
}

trait LiveStateTestExt {
    fn clone_with_schema(&self, new_schema: &StateSchema) -> LiveState;
}

impl LiveStateTestExt for LiveState {
    fn clone_with_schema(&self, new_schema: &StateSchema) -> LiveState {
        LiveState {
            schema: new_schema.clone(),
            values: self.values.clone(),
            heap: self.heap.clone(),
            seq: self.seq,
            capability_epoch: self.capability_epoch,
            vm_snapshot: self.vm_snapshot.clone(),
        }
    }
}
