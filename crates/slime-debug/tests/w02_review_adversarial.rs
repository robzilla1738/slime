//! Independent blind adversarial review tests for `W02` (`slime-debug::timeline`).
//! Asserts the contract required by `W02.md` and `plan.json` against real schemas and edge cases.

use std::collections::BTreeMap;

use slime_debug::checkpoint::{PagedMemory, SessionMeta, SessionTrace, SourceLoc, TraceOp, WriteOp, PAGE_SIZE};
use slime_debug::json::{parse_json, JsonValue};
use slime_debug::timeline::*;
use slime_replay::identity::{
    CausalEdge, DataClass, EventIdentity, ExecutionEngine, IdentityEvent, IdentityTrace,
    OmissionReason, OperationIdentity, OperationKind, Precision, ResourceFamily, ResourceIdentity,
    SpanIdentity, TaskIdentity, EXEC_IDENTITY_VERSION,
};
use slime_replay::mini_json::{self, Json};
use slime_replay::request_run::{DbCell, RequestArchive, RequestEvent, RequestHeader, StagedWrite};
use slime_replay::slimerun::{LogicalHandle, ReplayFidelity, RunEventKind};
use slime_mir::TrapCode;
use slime_replay::task_orders::offline::{
    Completeness, EffectClass, OfflineDecisionBundle, RecordedEffect,
    ScheduleModel, ScheduleRecord, OFFLINE_BUNDLE_VERSION,
};
use slime_replay::vm_trace::Scalar;

fn mk_write(
    idx: usize,
    step: u64,
    task_id: u32,
    field: &str,
    val: i64,
    db: Option<DbRowMeta>,
) -> TimelineEvent {
    TimelineEvent {
        event_idx: idx,
        step,
        task_id,
        engine: ExecutionEngine::Vm,
        loc: SourceLoc::new("adv.slime", (idx + 1) as u32, 1, "fn_adv"),
        call_stack: Vec::new(),
        kind: EventKind::Write(Box::new(WriteMeta {
            addr: None,
            field_path: Some(field.to_owned()),
            frame: 1,
            owner: 1,
            slot: idx as u32,
            prev_bytes: Vec::new(),
            new_bytes: val.to_le_bytes().to_vec(),
            before: None,
            after: Some(Scalar::I64(val)),
            db,
            kernel: None,
        })),
        is_secret: false,
    }
}

/// Real `SLMRUN02` `TxCommitIntent` events emitted by `crates/slime-cli/src/v05_cli/request.rs`
/// use `{"writes": [StagedWrite, ...]}` (parsed by `request_proof.rs`).
#[test]
fn adv_slmrun02_staged_writes_payload_must_be_indexed() {
    let mut arch = RequestArchive::new(RequestHeader::default());
    let h = LogicalHandle { generation: 1, slot: 1 };
    arch.events.push(RequestEvent {
        seq: 1,
        kind: RunEventKind::RequestStart,
        task_id: 1,
        request_id: "A".to_owned(),
        handle: None,
        monotonic_ns: Some(1_000),
        span: None,
        callers: vec!["handle_order".to_owned()],
        payload: Json::obj([("method", Json::s("POST")), ("path", Json::s("/orders"))]),
    });
    let w = StagedWrite {
        table: "inventory".to_owned(),
        op: "upsert".to_owned(),
        pk: "101".to_owned(),
        version: 2,
        cols: BTreeMap::from([("stock".to_owned(), DbCell::I64(7))]),
    };
    arch.events.push(RequestEvent {
        seq: 2,
        kind: RunEventKind::TxCommitIntent,
        task_id: 1,
        request_id: "A".to_owned(),
        handle: Some(h),
        monotonic_ns: Some(2_000),
        span: None,
        callers: vec!["handle_order".to_owned()],
        payload: Json::obj([("writes", Json::Arr(vec![w.to_json()]))]),
    });
    arch.events.push(RequestEvent {
        seq: 3,
        kind: RunEventKind::TxOutcome,
        task_id: 1,
        request_id: "A".to_owned(),
        handle: Some(h),
        monotonic_ns: Some(3_000),
        span: None,
        callers: vec!["handle_order".to_owned()],
        payload: Json::obj([("outcome", Json::s("committed"))]),
    });

    let decoded = RequestArchive::decode(&arch.encode().expect("encode")).expect("decode");
    let tl = from_request_archive(&decoded, ExecutionEngine::Native).expect("adapt");
    let target = TimelineTarget::parse("db:inventory#101.stock").expect("target");
    let ans = tl.query(&TimelineQuery::LastWrite {
        target,
        at_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(r) = ans else {
        panic!("expected Cause");
    };
    assert_eq!(
        r.verdict,
        CauseVerdict::Found,
        "real SLMRUN02 StagedWrite payload (`writes`) must be indexed, got {r:?}"
    );
    assert_eq!(r.direct_write.as_ref().expect("hit").db_tx_id, Some(h.pack()));
    assert_eq!(
        r.direct_write.as_ref().expect("hit").after.as_deref(),
        Some("0x37")
    );
}

/// A `delta` row with `op: "delete"` must be recorded as `DbRowOp::Remove`, not `Put`.
#[test]
fn adv_slmrun02_delta_delete_is_not_put() {
    let mut arch = RequestArchive::new(RequestHeader::default());
    let h = LogicalHandle { generation: 1, slot: 9 };
    arch.events.push(RequestEvent {
        seq: 1,
        kind: RunEventKind::TxCommitIntent,
        task_id: 1,
        request_id: "del".to_owned(),
        handle: Some(h),
        monotonic_ns: Some(1_000),
        span: None,
        callers: vec!["delete_row".to_owned()],
        payload: mini_json::parse(
            r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"changes","columns":["status"],"pk_column":"id","schema_version":1,"delta":[{"op":"delete","rowid":1,"pk":"9","version":2,"cols":{"status":{"t":"text","v":"gone"}}}]}]}"#,
        )
        .expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 2,
        kind: RunEventKind::TxOutcome,
        task_id: 1,
        request_id: "del".to_owned(),
        handle: Some(h),
        monotonic_ns: Some(2_000),
        span: None,
        callers: vec!["delete_row".to_owned()],
        payload: mini_json::parse(r#"{"outcome":"committed"}"#).expect("json"),
    });
    let tl = from_request_archive(&arch, ExecutionEngine::Native).expect("adapt");
    let op = tl.events.iter().find_map(|ev| match &ev.kind {
        EventKind::Write(w) => w.db.as_ref().map(|d| d.op),
        _ => None,
    });
    assert_eq!(op, Some(DbRowOp::Remove));
}

/// Incomplete/dropped recordings (`dropped_events > 0`, `dropped_bytes > 0`, `RecordGap`,
/// `omitted_families`) must NOT claim `CauseVerdict::NotFound` ("complete coverage confirmed no write").
#[test]
fn adv_partial_and_dropped_recordings_must_not_claim_not_found() {
    // 1. SLMRUN02 with dropped_events > 0
    let hdr = RequestHeader {
        dropped_events: 42,
        complete: false,
        incomplete_reason: Some("ring overflow".to_owned()),
        ..RequestHeader::default()
    };
    let arch_ev = RequestArchive::new(hdr);
    let tl_ev = from_request_archive(&arch_ev, ExecutionEngine::Native).expect("adapt");
    let ans_ev = tl_ev.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::parse("db:orders#1.total").expect("target"),
        at_event: None,
        include_rolled_back: false,
    });
    assert!(
        matches!(ans_ev, TimelineAnswer::Cause(ref r) if matches!(r.verdict, CauseVerdict::Inconclusive { .. })),
        "dropped_events > 0 must yield Inconclusive, got {ans_ev:?}"
    );

    // 2. SLMRUN02 with dropped_bytes > 0 (even if dropped_events == 0)
    let hdr_b = RequestHeader {
        dropped_bytes: 4096,
        ..RequestHeader::default()
    };
    let arch_b = RequestArchive::new(hdr_b);
    let tl_b = from_request_archive(&arch_b, ExecutionEngine::Native).expect("adapt");
    assert!(
        !tl_b.meta.coverage.is_complete(),
        "dropped_bytes > 0 must not be marked Complete"
    );
    let ans_b = tl_b.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::field("missing"),
        at_event: None,
        include_rolled_back: false,
    });
    assert!(
        matches!(ans_b, TimelineAnswer::Cause(ref r) if matches!(r.verdict, CauseVerdict::Inconclusive { .. })),
        "dropped_bytes > 0 must yield Inconclusive, got {ans_b:?}"
    );

    // 3. SLMEID01 with omitted write family and dropped_events > 0
    let mut m = slime_replay::identity::CoverageManifest {
        version: EXEC_IDENTITY_VERSION,
        engine: ExecutionEngine::Native,
        opt_level: "release".to_owned(),
        build_id: "b1".to_owned(),
        fidelity: ReplayFidelity::BoundaryTainted,
        covered_families: Default::default(),
        omitted_families: [("write".to_owned(), OmissionReason::RingOverflow)]
            .into_iter()
            .collect(),
        sampled_families: Default::default(),
        dropped_events: 100,
        truncated: false,
        redacted_fields: Vec::new(),
        event_count: 0,
        complete: false,
    };
    m.event_count = 0;
    let id_trace = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: m,
        events: Vec::new(),
        causal_edges: Vec::<CausalEdge>::new(),
    };
    let tl_id = from_identity_trace(&id_trace).expect("adapt identity");
    let ans_id = tl_id.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::field("balance"),
        at_event: None,
        include_rolled_back: false,
    });
    assert!(
        matches!(ans_id, TimelineAnswer::Cause(ref r) if matches!(r.verdict, CauseVerdict::Inconclusive { .. })),
        "SLMEID01 with dropped_events=100 and omitted write family must yield Inconclusive, got {ans_id:?}"
    );
}

/// `TimelineIndex::history` with `include_rolled_back: false` must NOT silently emit
/// writes from an `Uncertain` transaction as though they committed.
#[test]
fn adv_history_must_not_silently_include_uncertain_db_writes() {
    let tl = Timeline::new(
        TimelineMeta::default(),
        vec![
            mk_write(
                0,
                1,
                1,
                "db:acct#1.bal",
                100,
                Some(DbRowMeta {
                    table: "acct".to_owned(),
                    row_key: "1".to_owned(),
                    column: Some("bal".to_owned()),
                    tx_id: 1,
                    connection: 1,
                    op: DbRowOp::Update,
                    outcome: DbTxOutcome::Committed,
                }),
            ),
            mk_write(
                1,
                2,
                1,
                "db:acct#1.bal",
                999,
                Some(DbRowMeta {
                    table: "acct".to_owned(),
                    row_key: "1".to_owned(),
                    column: Some("bal".to_owned()),
                    tx_id: 2,
                    connection: 1,
                    op: DbRowOp::Update,
                    outcome: DbTxOutcome::Uncertain,
                }),
            ),
        ],
        Vec::new(),
    );
    let hist = tl.query(&TimelineQuery::History {
        target: TimelineTarget::parse("db:acct#1.bal").expect("target"),
        from_event: None,
        to_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::History { items, .. } = hist else {
        panic!("expected History");
    };
    assert_eq!(
        items.len(),
        1,
        "history(include_rolled_back=false) must not mix Uncertain tx writes as committed: {items:?}"
    );
}

/// `SLMTIM01` JSON codec must preserve non-zero `initial_mem`, reject `u64 -> u32` truncation,
/// reject unknown `trap_kind`, and reject wrong-typed optional fields.
#[test]
fn adv_codec_preserves_initial_mem_and_rejects_truncation_and_bad_types() {
    // 1. Non-zero initial_mem must survive JSON round-trip.
    let mut mem = PagedMemory::new(PAGE_SIZE * 2);
    let _ = mem.write_bytes(16, b"SEED_MEM_BYTES");
    let ev = TimelineEvent {
        event_idx: 0,
        step: 1,
        task_id: 1,
        engine: ExecutionEngine::Native,
        loc: SourceLoc::new("m.slime", 1, 1, "f"),
        call_stack: Vec::new(),
        kind: EventKind::Write(Box::new(WriteMeta {
            addr: Some(100),
            field_path: Some("x".to_owned()),
            frame: 0,
            owner: 0,
            slot: 0,
            prev_bytes: Vec::new(),
            new_bytes: vec![0x42],
            before: None,
            after: None,
            db: None,
            kernel: None,
        })),
        is_secret: false,
    };
    let tl = Timeline::from_parts_with_mem(
        TimelineMeta {
            mem_len: mem.len(),
            ..TimelineMeta::default()
        },
        mem,
        vec![ev],
        Vec::new(),
        8,
        4,
    );
    let rt = Timeline::from_json(&tl.to_json()).expect("decode round-trip");
    let mut cur = rt.cursor();
    let _ = cur.jump_to_event(Some(0)).expect("jump");
    assert_eq!(
        cur.mem().read_bytes(16, 14),
        b"SEED_MEM_BYTES",
        "SLMTIM01 round-trip silently wiped non-zero initial_mem"
    );

    // 2. u32 overflow in task must be rejected, not silently wrapped to 0.
    let bad_task = r#"{"format":"SLMTIM01","schema_version":1,"session_id":"s","engine":"vm","mem_len":0,"seed":0,"native_interleavings_missing":false,"coverage":{"status":"complete"},"events":[{"idx":0,"step":1,"task":4294967296,"engine":"vm","loc":{"file":"a","line":1,"col":1,"func":"f"},"stack":[],"secret":false,"kind":{"type":"note","label":"n","detail":""}}],"flows":[]}"#;
    assert!(
        Timeline::from_json(bad_task).is_err(),
        "task_id 2^32 must be rejected, not silently wrapped to 0"
    );

    // 3. Unknown trap_kind must be rejected, not silently mapped to Panic.
    let bad_trap = r#"{"format":"SLMTIM01","schema_version":1,"session_id":"s","engine":"vm","mem_len":0,"seed":0,"native_interleavings_missing":false,"coverage":{"status":"complete"},"events":[{"idx":0,"step":1,"task":1,"engine":"vm","loc":{"file":"a","line":1,"col":1,"func":"f"},"stack":[],"secret":false,"kind":{"type":"trap","trap_kind":"bogus_kind","message":"m"}}],"flows":[]}"#;
    assert!(
        Timeline::from_json(bad_trap).is_err(),
        "unknown trap_kind must be rejected"
    );

    // 4. Wrong-typed prev_hex / db fields must be rejected, not silently dropped.
    let bad_prev = r#"{"format":"SLMTIM01","schema_version":1,"session_id":"s","engine":"vm","mem_len":0,"seed":0,"native_interleavings_missing":false,"coverage":{"status":"complete"},"events":[{"idx":0,"step":1,"task":1,"engine":"vm","loc":{"file":"a","line":1,"col":1,"func":"f"},"stack":[],"secret":false,"kind":{"type":"write","addr":null,"field":"x","frame":0,"owner":0,"slot":0,"prev_hex":12345,"new_hex":"01","before":null,"after":null,"db":"not_an_object","kernel":null}}],"flows":[]}"#;
    assert!(
        Timeline::from_json(bad_prev).is_err(),
        "wrong-typed prev_hex/db must be rejected"
    );
}

/// `scrub_secrets` must scrub `ev.is_secret` even if `meta.secrets` is empty, must scrub
/// secrets spanning a 4 KiB page boundary, must scrub metadata/field_path/loc/call_stack,
/// and must flip coverage to `Redacted` when a secret only lives in `initial_mem`.
#[test]
fn adv_scrub_secrets_covers_flag_page_boundary_and_initial_mem() {
    // 1. ev.is_secret == true with empty meta.secrets
    let mut tl_flag = Timeline::new(
        TimelineMeta::default(),
        vec![TimelineEvent {
            event_idx: 0,
            step: 1,
            task_id: 1,
            engine: ExecutionEngine::Vm,
            loc: SourceLoc::new("a.slime", 1, 1, "auth"),
            call_stack: Vec::new(),
            kind: EventKind::Cap {
                capability: "Http".to_owned(),
                method: "send".to_owned(),
                args: "BEARER_FLAG_SECRET".to_owned(),
                outcome: "ok".to_owned(),
                is_secret: true,
            },
            is_secret: true,
        }],
        Vec::new(),
    );
    let _ = tl_flag.scrub_secrets();
    assert!(
        !tl_flag.to_json().contains("BEARER_FLAG_SECRET"),
        "is_secret event must be scrubbed even when meta.secrets is empty"
    );

    // 2. Secret spanning 4 KiB page boundary in initial_mem only
    let mut mem = PagedMemory::new(PAGE_SIZE * 2);
    let _ = mem.write_bytes(PAGE_SIZE - 6, b"BOUNDARY_TOKEN");
    let mut tl_bnd = Timeline::from_parts_with_mem(
        TimelineMeta {
            mem_len: mem.len(),
            secrets: vec!["BOUNDARY_TOKEN".to_owned()],
            ..TimelineMeta::default()
        },
        mem,
        Vec::new(),
        Vec::new(),
        8,
        4,
    );
    let _ = tl_bnd.scrub_secrets();
    let after = tl_bnd.cursor().mem().read_bytes(PAGE_SIZE - 6, 14);
    assert_ne!(
        after.as_slice(),
        b"BOUNDARY_TOKEN",
        "secret spanning 4 KiB page boundary must be scrubbed"
    );
    assert!(
        matches!(tl_bnd.meta.coverage, CoverageStatus::Redacted { .. }),
        "scrubbing a secret in initial_mem must mark coverage Redacted, got {:?}",
        tl_bnd.meta.coverage
    );

    // 3. Secret inside field_path / loc.func
    let mut s = SessionTrace::new(
        SessionMeta {
            session_id: "s".to_owned(),
            target_triple: "x86_64".to_owned(),
            seed: 0,
            secrets: vec!["PW_IN_FIELD_99".to_owned()],
        },
        PAGE_SIZE,
    );
    s.ops.push(TraceOp::Write(WriteOp {
        step: 1,
        task_id: 1,
        addr: 0,
        new_bytes: vec![1],
        field_path: Some("hdr.PW_IN_FIELD_99".to_owned()),
        loc: SourceLoc::new("s.slime", 1, 1, "fn_PW_IN_FIELD_99"),
        call_stack: vec![SourceLoc::new("s.slime", 1, 1, "fn_PW_IN_FIELD_99")],
    }));
    let mut tl_fp = from_session_trace(&s, ExecutionEngine::Vm, CoverageStatus::Complete);
    let _ = tl_fp.scrub_secrets();
    assert!(
        !tl_fp.to_json().contains("PW_IN_FIELD_99"),
        "secret inside field_path/loc/call_stack must be scrubbed"
    );
}

/// `from_wasm_trace_json` must not mark a compile-error JSON (`ok: false`, no `truncated`,
/// `diagnostics` non-empty) as `CoverageStatus::Complete`.
#[test]
fn adv_wasm_compile_error_json_is_not_complete() {
    let compile_err = r#"{"ok":false,"step_count":0,"crash_step":null,"last_write":null,"caps":[],"events":[],"trap":null,"diagnostics":[{"code":"E0301","message":"type mismatch"}],"human":"error"}"#;
    match from_wasm_trace_json(compile_err) {
        Err(_) => {}
        Ok(tl) => {
            let ans = tl.query(&TimelineQuery::LastWrite {
                target: TimelineTarget::field("x"),
                at_event: None,
                include_rolled_back: false,
            });
            assert!(
                matches!(ans, TimelineAnswer::Cause(ref r) if matches!(r.verdict, CauseVerdict::Inconclusive { .. })),
                "wasm compile-error JSON must fail or be Inconclusive, got {ans:?}"
            );
        }
    }
}

/// `from_offline_bundle` must not mark a failed DB write (`outcome: Err(trap)`) as committed.
#[test]
fn adv_offline_bundle_failed_db_write_not_committed() {
    let bundle = OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "fail_tx".to_owned(),
        source_host: "linux-x86_64".to_owned(),
        program_sha256: [3u8; 32],
        initial_world_bytes: None,
        entry_fn: "run".to_owned(),
        entry_args: Vec::new(),
        seed: 1,
        effects: vec![RecordedEffect {
            seq: 1,
            task_id: 1,
            cap: "Db".to_owned(),
            method: "update".to_owned(),
            class: EffectClass::ExternalReceipt,
            args: Vec::new(),
            outcome: Err(TrapCode::Panic),
            receipt_id: None,
            causal_deps: Vec::new(),
            resource_key: Some("db:orders#5.status".to_owned()),
            is_write: true,
            checkpoint_ref: None,
        }],
        schedule: ScheduleRecord {
            model: ScheduleModel::SerialDefault,
            ..ScheduleRecord::default()
        },
        checkpoints: Vec::new(),
        failing_seq: Some(1),
        expected_failure: None,
        completeness: Completeness::Complete,
    };
    let tl = from_offline_bundle(&bundle).expect("adapt offline");
    let ans = tl.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::parse("db:orders#5.status").expect("target"),
        at_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(r) = ans else {
        panic!("expected Cause");
    };
    assert_ne!(
        r.verdict,
        CauseVerdict::Found,
        "failed DB write (outcome: Err) must not appear as a committed write"
    );
}

/// `from_identity_trace` must not collapse distinct child tasks under the same `root_id`
/// and must not classify `TaskSpawn` / `CapCall` as `EventKind::Write`.
#[test]
fn adv_identity_trace_preserves_child_tasks_and_non_write_kinds() {
    let parent_task = TaskIdentity::root(1);
    let child_a = parent_task.child(1, 1);
    let child_b = parent_task.child(2, 2);
    let ev_a = IdentityEvent {
        id: EventIdentity::new(
            "r",
            child_a,
            OperationIdentity::new(OperationKind::RunEvent(RunEventKind::HandleOpen), "spawn_a", "main", 1, false),
            1,
        ),
        span: SpanIdentity::new("a", "main", "handle_open", "spawn_a", 1, "m.slime", 1, 1, 1, 1),
        resource: None,
        data_class: DataClass::Computed,
        precision: Precision::BitExact,
        payload_digest: None,
        value_encoding: None,
    };
    let ev_b = IdentityEvent {
        id: EventIdentity::new(
            "r",
            child_b,
            OperationIdentity::new(OperationKind::RunEvent(RunEventKind::CapCall), "http.get", "worker", 2, true),
            2,
        ),
        span: SpanIdentity::new("b", "worker", "cap_call", "http.get", 2, "w.slime", 2, 1, 2, 1),
        resource: Some(ResourceIdentity::new(ResourceFamily::File, LogicalHandle { generation: 1, slot: 1 }, "f").expect("res")),
        data_class: DataClass::ObservedExternal,
        precision: Precision::BitExact,
        payload_digest: None,
        value_encoding: None,
    };
    let trace = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: slime_replay::identity::CoverageManifest {
            version: EXEC_IDENTITY_VERSION,
            engine: ExecutionEngine::Vm,
            opt_level: "dev".to_owned(),
            build_id: "b".to_owned(),
            fidelity: ReplayFidelity::Exact,
            covered_families: ["handle_open".to_owned(), "cap_call".to_owned()]
                .into_iter()
                .collect(),
            omitted_families: Default::default(),
            sampled_families: Default::default(),
            dropped_events: 0,
            truncated: false,
            redacted_fields: Vec::new(),
            event_count: 2,
            complete: true,
        },
        events: vec![ev_a, ev_b],
        causal_edges: Vec::new(),
    };
    let tl = from_identity_trace(&trace).expect("adapt identity");
    assert_ne!(
        tl.events[0].task_id, tl.events[1].task_id,
        "distinct child tasks under same root_id must not collapse to identical task_id"
    );
    assert_eq!(
        tl.index.write_count(),
        0,
        "TaskSpawn and CapCall must not be indexed as memory/value Write events"
    );
}

/// `origin_write` in a fork DAG must pick the chronologically earliest origin (`min step`),
/// not simply the last element appended by BFS.
#[test]
fn adv_explain_cause_origin_picks_earliest_not_last_bfs_node() {
    let tl = Timeline::new(
        TimelineMeta::default(),
        vec![
            mk_write(0, 1, 1, "root_early", 10, None),
            mk_write(1, 50, 2, "mid_branch", 20, None),
            mk_write(2, 60, 2, "later_parent", 30, None),
            mk_write(3, 100, 1, "symptom", 40, None),
        ],
        vec![
            ValueFlowEdge { from_event: 0, to_event: 3, kind: FlowKind::CopyAssign, note: "direct early".to_owned() },
            ValueFlowEdge { from_event: 2, to_event: 3, kind: FlowKind::CopyAssign, note: "later branch".to_owned() },
            ValueFlowEdge { from_event: 1, to_event: 2, kind: FlowKind::CopyAssign, note: "mid".to_owned() },
        ],
    );
    let ans = tl.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::field("symptom"),
        at_event: None,
        include_rolled_back: false,
        max_depth: 16,
    });
    let TimelineAnswer::Cause(r) = ans else {
        panic!("expected Cause");
    };
    assert_eq!(
        r.origin_write.as_ref().expect("origin").event_idx,
        0,
        "origin_write must be earliest event #0 (step 1), got {:?}",
        r.origin_write
    );
}

/// `JumpToEvent` beyond `events.len()` must not render as "before event 0", and
/// `TimelineTarget::parse` must round-trip `TimelineTarget::label()` for scoped fields.
#[test]
fn adv_jump_oob_and_target_label_roundtrip_and_rebuild_checkpoints() {
    let mut mem = PagedMemory::new(PAGE_SIZE);
    let _ = mem.write_bytes(0, &[1, 2, 3, 4]);
    let mut tl = Timeline::from_parts_with_mem(
        TimelineMeta {
            mem_len: mem.len(),
            ..TimelineMeta::default()
        },
        mem,
        vec![TimelineEvent {
            event_idx: 0,
            step: 1,
            task_id: 1,
            engine: ExecutionEngine::Vm,
            loc: SourceLoc::new("a.slime", 1, 1, "f"),
            call_stack: Vec::new(),
            kind: EventKind::Write(Box::new(WriteMeta {
                addr: Some(0),
                field_path: Some("x".to_owned()),
                frame: 7,
                owner: 7,
                slot: 0,
                prev_bytes: vec![1, 2, 3, 4],
                new_bytes: vec![9, 9, 9, 9],
                before: None,
                after: None,
                db: None,
                kernel: None,
            })),
            is_secret: false,
        }],
        Vec::new(),
        1,
        1,
    );

    // 1. JumpToEvent OOB must not claim "before event 0".
    let oob = tl.query(&TimelineQuery::JumpToEvent { event_idx: 99 });
    let human = oob.render_human();
    assert!(
        !human.contains("before event 0"),
        "out-of-range JumpToEvent(99) must not render as `before event 0`, got: {human}"
    );
    let j = parse_json(&oob.to_json()).expect("json");
    assert_eq!(j.get("kind").and_then(JsonValue::as_str), Some("error"));
    assert_eq!(j.get("code").and_then(JsonValue::as_str), Some("E_EVENT_OOB"));

    // 2. Scoped Field label must round-trip through TimelineTarget::parse.
    let scoped = TimelineTarget::Field {
        path: "tmp".to_owned(),
        frame: Some(7),
        owner: Some(7),
        task_id: Some(1),
    };
    let parsed = TimelineTarget::parse(&scoped.label()).expect("parse label");
    assert_eq!(
        parsed, scoped,
        "TimelineTarget::parse(label) lost frame/owner/task_id scoping"
    );

    // 3. rebuild_index after mutating write bytes must refresh checkpoints.
    if let EventKind::Write(w) = &mut tl.events[0].kind {
        w.new_bytes = vec![5, 6, 7, 8];
    }
    tl.rebuild_index();
    let mut cur = tl.cursor();
    let _ = cur.jump_to_event(Some(0)).expect("jump");
    assert_eq!(
        cur.mem().read_bytes(0, 4),
        vec![5, 6, 7, 8],
        "rebuild_index() left stale checkpoint bytes"
    );
}
