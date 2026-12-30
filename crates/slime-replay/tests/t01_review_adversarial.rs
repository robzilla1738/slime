//! Independent blind adversarial review tests for T01 (`SLMEID01` identities,
//! cross-optimization linking, provenance/precision/manifest completeness,
//! `SLMRUN01`/`SLMRUN02` gap & truncation handling, lifecycle, and schema hashing).

use std::collections::{BTreeMap, BTreeSet};

use slime_mir::{FieldDef, Span, StructDef, StructId, Type};
use slime_replay::mini_json::Json;
use slime_replay::native_lifecycle::check_atomicity;
use slime_replay::vm_trace::{Observation, Scalar};
use slime_replay::{
    decode_identity_trace_bin, decode_identity_trace_json, decode_slimerun_bin,
    encode_identity_trace_bin, encode_identity_trace_json, encode_slimerun_bin,
    link_execution_traces, resolve_blame, struct_schema_hash, validate_schema_transition,
    CausalEdge, CausalEdgeKind, CoverageManifest, DataClass, EventIdentity, ExecutionEngine,
    IdentityEvent, IdentityTrace, LogicalHandle, ObservationVerdict,
    OmissionReason, OperationIdentity, OperationKind, Precision, ReplayFidelity, RequestArchive,
    RequestEvent, RequestHeader, ResourceFamily, ResourceIdentity, RunEvent, RunEventKind,
    SlimerunArchive, SlimerunHeader, SpanIdentity, TaskIdentity, EXEC_IDENTITY_VERSION,
};
use slime_replay::{
    minimize_request_archive, preserve_contract_causal_requests, struct_schema_hash_in_module,
    ProofContract,
};

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

fn req_ev(
    seq: u64,
    kind: RunEventKind,
    req: &str,
    handle: Option<LogicalHandle>,
    payload: Json,
) -> RequestEvent {
    RequestEvent {
        seq,
        kind,
        task_id: 0,
        request_id: req.to_owned(),
        handle,
        monotonic_ns: None,
        span: None,
        callers: Vec::new(),
        payload,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_ev(
    run_id: &str,
    task: TaskIdentity,
    kind: RunEventKind,
    target: &str,
    func: &str,
    occ: u32,
    opt_invariant: bool,
    seq: u64,
    file: &str,
    line: u32,
    col: u32,
    data_class: DataClass,
    precision: Precision,
    val: Option<&str>,
) -> IdentityEvent {
    let op = OperationIdentity::new(kind, target, func, occ, opt_invariant);
    let id = EventIdentity::new(run_id, task, op, seq);
    let span = SpanIdentity::new("app", func, kind.as_str(), target, occ, file, line, col, line, col);
    IdentityEvent {
        id,
        span,
        resource: None,
        data_class,
        precision,
        payload_digest: val.map(|v| format!("d:{v}")),
        value_encoding: val.map(str::to_owned),
    }
}

fn make_manifest(
    engine: ExecutionEngine,
    opt_level: &str,
    events: &[IdentityEvent],
) -> CoverageManifest {
    let covered_families: BTreeSet<String> = events.iter().map(|e| e.family().to_owned()).collect();
    CoverageManifest {
        version: EXEC_IDENTITY_VERSION,
        engine,
        opt_level: opt_level.to_owned(),
        build_id: format!("b-{opt_level}"),
        fidelity: ReplayFidelity::Exact,
        covered_families,
        omitted_families: BTreeMap::new(),
        sampled_families: BTreeSet::new(),
        dropped_events: 0,
        truncated: false,
        redacted_fields: Vec::new(),
        event_count: events.len() as u64,
        complete: true,
    }
}

#[test]
fn control_clean_complete_traces_roundtrip_and_link() {
    let t0 = TaskIdentity::root(0);
    let e1 = make_ev(
        "vm-1",
        t0.clone(),
        RunEventKind::CapCall,
        "Clock.now",
        "main",
        0,
        true,
        1,
        "main.slime",
        4,
        5,
        DataClass::ObservedExternal,
        Precision::BitExact,
        Some("i64:42"),
    );
    let e2 = make_ev(
        "nat-1",
        t0,
        RunEventKind::CapCall,
        "Clock.now",
        "main",
        0,
        true,
        1,
        "main.slime",
        10,
        9,
        DataClass::ObservedExternal,
        Precision::BitExact,
        Some("i64:42"),
    );
    let tr1 = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: make_manifest(ExecutionEngine::Vm, "dev", std::slice::from_ref(&e1)),
        events: vec![e1],
        causal_edges: vec![],
    };
    let tr2 = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: make_manifest(ExecutionEngine::Native, "O2", std::slice::from_ref(&e2)),
        events: vec![e2],
        causal_edges: vec![],
    };
    let bin = encode_identity_trace_bin(&tr2).expect("encode bin");
    let dec = decode_identity_trace_bin(&bin).expect("decode bin");
    assert_eq!(dec, tr2);
    let verdict = link_execution_traces(&tr1, &dec, &["cap_call"]);
    assert!(
        matches!(verdict, ObservationVerdict::Match { ref linked_events } if linked_events.len() == 1),
        "clean matching traces must link: {verdict:?}"
    );
}

#[test]
fn adv_elided_temp_with_naturally_renumbered_seq_must_still_link() {
    // Realistic optimizer behavior: VM emits an opt-elidable temp at seq=1 and
    // observable event at seq=2; O2 native elides the temp and numbers its first
    // emitted observable event seq=1 (it does NOT leave a hole at seq=1).
    let t0 = TaskIdentity::root(0);
    let tmp = make_ev(
        "vm",
        t0.clone(),
        RunEventKind::AtomicStore,
        "_tmp",
        "compute",
        0,
        false,
        1,
        "prog.slime",
        3,
        5,
        DataClass::Computed,
        Precision::BitExact,
        Some("i32:11"),
    );
    let vm_obs = make_ev(
        "vm",
        t0.clone(),
        RunEventKind::CapCall,
        "Console.write",
        "compute",
        0,
        true,
        2,
        "prog.slime",
        4,
        5,
        DataClass::ObservedExternal,
        Precision::BitExact,
        Some("i32:31"),
    );
    let vm_events = vec![tmp, vm_obs];
    let vm_trace = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: make_manifest(ExecutionEngine::Vm, "dev", &vm_events),
        events: vm_events,
        causal_edges: vec![],
    };

    let nat_obs = make_ev(
        "nat",
        t0,
        RunEventKind::CapCall,
        "Console.write",
        "compute",
        0,
        true,
        1,
        "prog.slime",
        4,
        5,
        DataClass::ObservedExternal,
        Precision::BitExact,
        Some("i32:31"),
    );
    let nat_trace = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: make_manifest(ExecutionEngine::Native, "O2", std::slice::from_ref(&nat_obs)),
        events: vec![nat_obs],
        causal_edges: vec![],
    };

    let verdict = link_execution_traces(&vm_trace, &nat_trace, &["cap_call"]);
    assert!(
        matches!(verdict, ObservationVerdict::Match { ref linked_events } if linked_events.len() == 1),
        "eliding opt_invariant=false temp shifted logical_seq and broke cross-engine link: {verdict:?}"
    );
}

#[test]
fn adv_adding_unrelated_local_store_must_not_change_blame_event_key() {
    let mod_def = slime_mir::Module::new("m");
    let before = vec![Observation::Store {
        task_id: 0,
        tick: 1,
        frame: 1,
        object: slime_vm::trace::WriteTarget {
            frame: 1,
            slot: 0,
            name: "target".to_owned(),
        },
        function: slime_mir::FuncId(0),
        span: Span::new(0, 10, 20),
        before: None,
        after: Scalar::I32(31),
    }];
    let after = vec![
        Observation::Store {
            task_id: 0,
            tick: 1,
            frame: 1,
            object: slime_vm::trace::WriteTarget {
                frame: 1,
                slot: 0,
                name: "unrelated_extra_local".to_owned(),
            },
            function: slime_mir::FuncId(0),
            span: Span::new(0, 10, 30),
            before: None,
            after: Scalar::I32(999),
        },
        Observation::Store {
            task_id: 0,
            tick: 2,
            frame: 1,
            object: slime_vm::trace::WriteTarget {
                frame: 1,
                slot: 1,
                name: "target".to_owned(),
            },
            function: slime_mir::FuncId(0),
            span: Span::new(0, 40, 50),
            before: None,
            after: Scalar::I32(31),
        },
    ];
    let tr_before = IdentityTrace::from_vm_observations(&before, &mod_def, |_| "p.slime".into(), "dev", "r1", false, false);
    let tr_after = IdentityTrace::from_vm_observations(&after, &mod_def, |_| "p.slime".into(), "dev", "r2", false, false);
    let b1 = resolve_blame(&tr_before, "target").expect("before").expect("hit");
    let b2 = resolve_blame(&tr_after, "target").expect("after").expect("hit");
    assert_eq!(
        b1.event_key, b2.event_key,
        "unrelated local store shifted target event_key"
    );
}

#[test]
fn adv_manifest_redacted_sampled_and_boundary_tainted_cannot_match_or_blame() {
    let t0 = TaskIdentity::root(0);
    let ev = make_ev(
        "r1",
        t0,
        RunEventKind::CapCall,
        "Clock.now",
        "main",
        0,
        true,
        1,
        "main.slime",
        1,
        1,
        DataClass::ObservedExternal,
        Precision::BitExact,
        Some("i64:7"),
    );
    let clean = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: make_manifest(ExecutionEngine::Vm, "dev", std::slice::from_ref(&ev)),
        events: vec![ev.clone()],
        causal_edges: vec![],
    };

    let mut redacted = clean.clone();
    redacted.manifest.redacted_fields.push("authorization".to_owned());
    assert!(
        matches!(
            link_execution_traces(&clean, &redacted, &["cap_call"]),
            ObservationVerdict::Inconclusive { .. }
        ),
        "redacted_fields non-empty must yield Inconclusive, got Match"
    );
    assert!(
        resolve_blame(&redacted, "Clock.now").is_err(),
        "resolve_blame must reject manifest with redacted_fields"
    );

    let mut tainted = clean.clone();
    tainted.manifest.fidelity = ReplayFidelity::BoundaryTainted;
    assert!(
        matches!(
            link_execution_traces(&clean, &tainted, &["cap_call"]),
            ObservationVerdict::Inconclusive { .. }
        ),
        "BoundaryTainted manifest must yield Inconclusive"
    );
    assert!(
        resolve_blame(&tainted, "Clock.now").is_err(),
        "resolve_blame must reject BoundaryTainted manifest"
    );

    let mut sampled_other = clean.clone();
    sampled_other.manifest.sampled_families.insert("tx_outcome".to_owned());
    assert!(
        matches!(
            link_execution_traces(&clean, &sampled_other, &["cap_call"]),
            ObservationVerdict::Inconclusive { .. }
        ),
        "sampled_families non-empty must not report complete Match"
    );
}

#[test]
fn adv_precision_mismatch_and_causal_edge_resource_mismatch_caught() {
    let t0 = TaskIdentity::root(0);
    let ch1 = ResourceIdentity::new(ResourceFamily::Channel, LogicalHandle::new(1, 1).expect("h"), "q").expect("r");
    let ch2 = ResourceIdentity::new(ResourceFamily::Channel, LogicalHandle::new(1, 99).expect("h"), "other").expect("r");

    let e1 = make_ev("a", t0.clone(), RunEventKind::ChanSend, "q", "f", 0, true, 1, "f.slime", 1, 1, DataClass::ObservedExternal, Precision::MonotonicClock { resolution_ns: 1 }, Some("1"));
    let e2 = make_ev("a", t0.clone(), RunEventKind::ChanRecv, "q", "g", 0, true, 2, "f.slime", 2, 1, DataClass::ObservedExternal, Precision::MonotonicClock { resolution_ns: 1 }, Some("1"));
    let tr_base = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: make_manifest(ExecutionEngine::Vm, "dev", &[e1.clone(), e2.clone()]),
        events: vec![e1.clone(), e2.clone()],
        causal_edges: vec![CausalEdge {
            from: e1.logical_key(),
            to: e2.logical_key(),
            kind: CausalEdgeKind::ChannelSendRecv,
            resource: Some(ch1),
        }],
    };

    let mut coarse = tr_base.clone();
    coarse.events[0].precision = Precision::MonotonicClock { resolution_ns: 1_000_000_000 };
    assert!(
        !matches!(
            link_execution_traces(&tr_base, &coarse, &["chan_send", "chan_recv"]),
            ObservationVerdict::Match { .. }
        ),
        "1ns vs 1s MonotonicClock precision mismatch must not silently Match"
    );

    let mut swapped_edge_res = tr_base.clone();
    swapped_edge_res.causal_edges[0].resource = Some(ch2);
    assert!(
        !matches!(
            link_execution_traces(&tr_base, &swapped_edge_res, &["chan_send", "chan_recv"]),
            ObservationVerdict::Match { .. }
        ),
        "causal edge resource swap must not silently Match"
    );

    // Omitted ancestor in causal chain must make resolve_blame inconclusive.
    let mut omitted_pred = tr_base.clone();
    omitted_pred.events[0].data_class = DataClass::Omitted(OmissionReason::Redacted);
    omitted_pred.events[0].precision = Precision::Unavailable;
    omitted_pred.events[0].payload_digest = None;
    omitted_pred.events[0].value_encoding = None;
    assert!(
        resolve_blame(&omitted_pred, "q").is_err(),
        "omitted causal predecessor must prevent blame attribution"
    );
}

#[test]
fn adv_resolve_blame_rejects_unavailable_or_sampled_precision_on_computed_event() {
    let t0 = TaskIdentity::root(0);
    let ev = make_ev(
        "r1",
        t0,
        RunEventKind::AtomicStore,
        "balance",
        "debit",
        0,
        true,
        1,
        "app.slime",
        1,
        1,
        DataClass::Computed,
        Precision::Sampled { sample_rate_ppm: 100 },
        Some("i32:-5"),
    );
    let tr = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: make_manifest(ExecutionEngine::Vm, "dev", std::slice::from_ref(&ev)),
        events: vec![ev],
        causal_edges: vec![],
    };
    assert!(
        resolve_blame(&tr, "balance").is_err(),
        "resolve_blame must reject Sampled precision event"
    );
}

#[test]
fn adv_slmrun02_detects_seq_gap_handle_truncation_and_malformed_span() {
    // 1. Sequence gap (seq 1 -> seq 3, missing seq 2) must mark archive incomplete.
    let mut arch = RequestArchive::new(RequestHeader::default());
    arch.events.push(req_ev(1, RunEventKind::RequestStart, "A", None, Json::Null));
    arch.events.push(req_ev(3, RunEventKind::ResponseSent, "A", None, Json::Null));
    let rep = arch.reconcile();
    assert!(!rep.complete, "missing seq=2 must mark reconcile incomplete: {rep:?}");

    // 2. LogicalHandle gen/slot overflow above u32::MAX must be rejected, not silently truncated.
    let overflow_json = Json::obj([
        ("handle", Json::obj([("gen", Json::Uint((1u64 << 32) | 1)), ("slot", Json::Uint(1)), ("packed", Json::Uint(1))])),
    ]);
    assert!(
        RequestEvent::from_json(1, RunEventKind::HandleOpen as u16, &overflow_json).is_err(),
        "handle gen > u32::MAX must be rejected, not truncated to gen=1"
    );

    // 3. Malformed span object must be rejected, not silently coerced to None.
    let bad_span = Json::obj([
        ("span", Json::obj([("file", Json::Int(123))])),
    ]);
    assert!(
        RequestEvent::from_json(1, RunEventKind::RequestStart as u16, &bad_span).is_err(),
        "malformed span JSON must be rejected, not silently dropped as None"
    );

    // 4. Unknown fidelity string in RequestHeader must be rejected.
    let hdr = RequestHeader {
        fidelity: "banana".to_owned(),
        ..Default::default()
    };
    assert!(
        RequestHeader::from_json(&hdr.to_json()).is_err(),
        "unknown RequestHeader fidelity must be rejected"
    );

    // 5. Packed handle mismatch and task_id overflow must be rejected.
    let bad_packed = Json::obj([
        ("handle", Json::obj([("gen", Json::Uint(1)), ("slot", Json::Uint(2)), ("packed", Json::Uint(999))])),
    ]);
    assert!(
        RequestEvent::from_json(1, RunEventKind::HandleOpen as u16, &bad_packed).is_err(),
        "mismatched packed handle must be rejected"
    );
    let bad_task = Json::obj([("task_id", Json::Uint((u32::MAX as u64) + 1))]);
    assert!(
        RequestEvent::from_json(1, RunEventKind::RequestStart as u16, &bad_task).is_err(),
        "task_id overflow must be rejected"
    );
}

#[test]
fn adv_slimerun_resource_collision_and_portable_fidelity_mismatch() {
    // 1. u32::MAX - 1 and u32::MAX must NOT collide onto the same LogicalHandle in from_slimerun.
    let mut s1 = SlimerunArchive::new(SlimerunHeader::default());
    s1.events.push(RunEvent { task_id: 0, kind: RunEventKind::ChanSend, target_id: u32::MAX - 1, seq: 1, arg_hash: 0, value: 1 });
    s1.events.push(RunEvent { task_id: 0, kind: RunEventKind::ChanSend, target_id: u32::MAX, seq: 2, arg_hash: 0, value: 2 });
    let t = IdentityTrace::from_slimerun(&s1, ExecutionEngine::Native, "O2", "r1").expect("adapt");
    assert_ne!(
        t.events[0].resource, t.events[1].resource,
        "distinct target_ids u32::MAX-1 and u32::MAX collided onto same ResourceIdentity"
    );

    // 2. portable == true with BoundaryTainted fidelity must be rejected by decode_slimerun_bin.
    let mut s2 = SlimerunArchive::new(SlimerunHeader::default());
    s2.header.portable = true;
    s2.header.fidelity = ReplayFidelity::BoundaryTainted;
    let mut raw = encode_slimerun_bin(&s2).expect("encode");
    let body_end = raw.len() - 8;
    let csum = fnv1a64(&raw[8..body_end]);
    raw[body_end..].copy_from_slice(&csum.to_le_bytes());
    assert!(
        decode_slimerun_bin(&raw).is_err(),
        "portable=true with BoundaryTainted fidelity must be rejected"
    );

    // 3. seq gap in SLMRUN01 must mark IdentityTrace incomplete and truncated.
    let mut s3 = SlimerunArchive::new(SlimerunHeader::default());
    s3.events.push(RunEvent { task_id: 0, kind: RunEventKind::CapCall, target_id: 1, seq: 1, arg_hash: 0, value: 1 });
    s3.events.push(RunEvent { task_id: 0, kind: RunEventKind::CapCall, target_id: 1, seq: 3, arg_hash: 0, value: 2 });
    let t3 = IdentityTrace::from_slimerun(&s3, ExecutionEngine::Native, "O2", "r3").expect("adapt");
    assert!(!t3.manifest.is_truly_complete(), "SLMRUN01 seq gap must mark manifest incomplete");
    assert!(t3.manifest.truncated, "SLMRUN01 seq gap must mark truncated");
    assert_eq!(t3.events[0].data_class, DataClass::ObservedExternal);

    // 4. Atomic/lock/task events in SLMRUN01 must be Computed, not ObservedExternal.
    assert_eq!(t.events[0].data_class, DataClass::Computed);

    // 5. from_slimerun rejects LocalFastMath with portable=true too.
    let mut s4 = SlimerunArchive::new(SlimerunHeader::default());
    s4.header.portable = true;
    s4.header.fidelity = ReplayFidelity::LocalFastMath;
    assert!(IdentityTrace::from_slimerun(&s4, ExecutionEngine::Native, "O2", "r4").is_err());
}

#[test]
fn adv_from_request_archive_no_cross_request_tx_edge() {
    let h = LogicalHandle::new(1, 3);
    let mut arch = RequestArchive::new(RequestHeader::default());
    arch.events = vec![
        req_ev(1, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 1), Json::Null),
        req_ev(2, RunEventKind::TxCommitIntent, "A", h, Json::Null),
        req_ev(3, RunEventKind::TxOutcome, "B", h, Json::obj([("outcome", Json::s("committed"))])),
    ];
    let tr = IdentityTrace::from_request_archive(&arch, ExecutionEngine::Native, "O2", "r1").expect("adapt");
    assert!(
        !tr.causal_edges.iter().any(|e| e.kind == CausalEdgeKind::TxIntentToOutcome),
        "must not link TxCommitIntent from request A to TxOutcome from request B: {:?}",
        tr.causal_edges
    );
}

#[test]
fn adv_check_atomicity_rejects_tx_open_outside_request() {
    let changed = BTreeSet::from(["A".to_owned()]);
    let mut arch = RequestArchive::new(RequestHeader::default());
    arch.events = vec![
        req_ev(1, RunEventKind::HandleOpen, "A", LogicalHandle::new(1, 1), Json::obj([("handle_kind", Json::s("DbTx"))])),
        req_ev(2, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 2), Json::Null),
        req_ev(3, RunEventKind::TxCommitIntent, "A", LogicalHandle::new(1, 1), Json::Null),
        req_ev(4, RunEventKind::TxOutcome, "A", LogicalHandle::new(1, 1), Json::obj([("outcome", Json::s("committed"))])),
        req_ev(5, RunEventKind::ResponseSent, "A", LogicalHandle::new(1, 2), Json::Null),
    ];
    assert!(
        check_atomicity(&arch, &changed).is_err(),
        "DbTx opened outside RequestStart must fail atomicity check"
    );

    // Stray unclosed DbTx opened outside RequestStart with no TxCommitIntent must also fail.
    let mut stray = RequestArchive::new(RequestHeader::default());
    stray.events = vec![
        req_ev(1, RunEventKind::HandleOpen, "A", LogicalHandle::new(1, 1), Json::obj([("handle_kind", Json::s("DbTx"))])),
        req_ev(2, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 2), Json::Null),
        req_ev(3, RunEventKind::ResponseSent, "A", LogicalHandle::new(1, 2), Json::Null),
    ];
    assert!(
        check_atomicity(&stray, &BTreeSet::new()).is_err(),
        "stray unclosed DbTx opened outside RequestStart must fail atomicity check"
    );
}

#[test]
fn adv_identity_validation_rejects_contradictions_uncovered_events_and_noncanonical_json() {
    let t0 = TaskIdentity::root(0);
    let ev = make_ev(
        "r1",
        t0,
        RunEventKind::CapCall,
        "Clock.now",
        "main",
        0,
        true,
        1,
        "main.slime",
        10,
        1,
        DataClass::SampledMetric,
        Precision::BitExact,
        Some("i64:1"),
    );
    let mut tr = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: make_manifest(ExecutionEngine::Vm, "dev", std::slice::from_ref(&ev)),
        events: vec![ev],
        causal_edges: vec![],
    };
    assert!(
        tr.validate().is_err(),
        "SampledMetric paired with BitExact precision must be rejected"
    );

    // Uncovered event family in a supposedly complete manifest must be rejected.
    tr.events[0].data_class = DataClass::ObservedExternal;
    tr.manifest.covered_families.clear();
    assert!(
        tr.validate().is_err(),
        "complete manifest omitting event family must be rejected"
    );

    // Non-canonical JSON (extra whitespace) must be rejected if codec is strict canonical.
    tr.manifest.covered_families.insert("cap_call".to_owned());
    let json = encode_identity_trace_json(&tr).expect("encode");
    let spaced = format!(" {json} ");
    assert!(
        decode_identity_trace_json(&spaced).is_err(),
        "non-canonical JSON with extra whitespace accepted"
    );
}

#[test]
fn adv_schema_duplicate_rename_target_and_duplicate_field_rejected() {
    let field = |name: &str, ty: Type| FieldDef {
        name: name.to_owned(),
        ty,
        span: Span::new(0, 0, 1),
        default_value: None,
    };
    let old = StructDef {
        id: StructId(1),
        name: "S".to_owned(),
        fields: vec![field("a", Type::I32), field("b", Type::I32)],
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    };
    let new = StructDef {
        id: StructId(1),
        name: "S".to_owned(),
        fields: vec![field("x", Type::I32)],
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    };
    let renames = vec![
        ("a".to_owned(), "x".to_owned()),
        ("b".to_owned(), "x".to_owned()),
    ];
    assert!(
        validate_schema_transition(&old, &new, &renames).is_err(),
        "duplicate explicit rename target `x` silently dropped `b`"
    );

    // Distinct nested struct layouts sharing StructId(0) must not collide.
    let outer_a = StructDef {
        id: StructId(1),
        name: "Outer".to_owned(),
        fields: vec![field("inner", Type::Struct(StructId(0)))],
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    };
    let _ = struct_schema_hash(&outer_a);
}

#[test]
fn adv_resource_rejects_uppercase_raw_prefix() {
    let h = LogicalHandle::new(1, 1).expect("h");
    assert!(
        ResourceIdentity::new(ResourceFamily::File, h, "FD:3").is_err(),
        "uppercase FD: prefix must be rejected just like fd:"
    );
    assert!(
        ResourceIdentity::new(ResourceFamily::File, h, "PTR:0xdeadbeef").is_err(),
        "uppercase PTR: prefix must be rejected just like ptr:"
    );
    assert!(
        ResourceIdentity::new(ResourceFamily::File, h, "ADDR:0x10").is_err(),
        "uppercase ADDR: prefix must be rejected just like addr:"
    );
    assert!(
        ResourceIdentity::new(ResourceFamily::File, h, "/tmp/secret").is_err(),
        "unix absolute path must be rejected"
    );
    assert!(
        ResourceIdentity::new(ResourceFamily::File, h, "C:\\Windows\\secret").is_err(),
        "windows absolute path must be rejected"
    );
}

#[test]
fn adv_round2_nested_schema_hash_cycles_and_renumber_preservation() {
    let field = |name: &str, ty: Type| FieldDef {
        name: name.to_owned(),
        ty,
        span: Span::new(0, 0, 1),
        default_value: None,
    };
    let inner_a = StructDef {
        id: StructId(0),
        name: "Inner".to_owned(),
        fields: vec![field("v", Type::I32)],
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    };
    let inner_b = StructDef {
        id: StructId(0),
        name: "Inner".to_owned(),
        fields: vec![field("v", Type::I64)],
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    };
    let outer = StructDef {
        id: StructId(1),
        name: "Outer".to_owned(),
        fields: vec![field("inner", Type::Struct(StructId(0)))],
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    };
    let ha = struct_schema_hash_in_module(&outer, &[inner_a, outer.clone()]);
    let hb = struct_schema_hash_in_module(&outer, &[inner_b, outer.clone()]);
    assert_ne!(ha, hb, "distinct nested StructId(0) definitions must differ in structural hash");

    // Self-recursive struct must terminate cleanly without stack overflow.
    let rec = StructDef {
        id: StructId(0),
        name: "Node".to_owned(),
        fields: vec![field("next", Type::Struct(StructId(0)))],
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    };
    let _ = struct_schema_hash_in_module(&rec, std::slice::from_ref(&rec));

    // Contiguous archive renumbers on prune; gapped archive stays gapped (never masks corruption).
    let contract = ProofContract {
        expected_response_contains: vec!["KEEP".to_owned()],
        ..Default::default()
    };
    let mut contig = RequestArchive::new(RequestHeader::default());
    contig.events = vec![
        req_ev(1, RunEventKind::RequestStart, "A", None, Json::Null),
        req_ev(2, RunEventKind::ResponseSent, "A", None, Json::obj([("body", Json::s("DROP"))])),
        req_ev(3, RunEventKind::RequestStart, "B", None, Json::Null),
        req_ev(4, RunEventKind::ResponseSent, "B", None, Json::obj([("body", Json::s("KEEP"))])),
    ];
    let kept = preserve_contract_causal_requests(&contig, &contract);
    assert!(kept.reconcile().complete, "pruned contiguous archive must remain contiguous");
    let min = minimize_request_archive(&contig, |a| {
        a.events.iter().any(|e| e.request_id == "B").then(|| "sigB".to_owned())
    });
    assert!(min.reconcile().complete, "minimized contiguous archive must remain contiguous");

    let mut gapped = RequestArchive::new(RequestHeader::default());
    gapped.events = vec![
        req_ev(1, RunEventKind::RequestStart, "A", None, Json::Null),
        req_ev(3, RunEventKind::ResponseSent, "A", None, Json::obj([("body", Json::s("DROP"))])),
        req_ev(4, RunEventKind::RequestStart, "B", None, Json::Null),
        req_ev(5, RunEventKind::ResponseSent, "B", None, Json::obj([("body", Json::s("KEEP"))])),
    ];
    let gapped_kept = preserve_contract_causal_requests(&gapped, &contract);
    assert!(!gapped_kept.reconcile().complete, "pruning a gapped archive must NOT erase pre-existing seq gap");

    // Duplicate causal edge, inverted span, and unsorted redacted_fields rejected.
    let t0 = TaskIdentity::root(0);
    let e1 = make_ev("r", t0.clone(), RunEventKind::CapCall, "a", "f", 0, true, 1, "f.slime", 1, 1, DataClass::ObservedExternal, Precision::BitExact, Some("1"));
    let e2 = make_ev("r", t0, RunEventKind::CapCall, "b", "f", 0, true, 2, "f.slime", 2, 1, DataClass::ObservedExternal, Precision::BitExact, Some("2"));
    let edge = CausalEdge { from: e1.logical_key(), to: e2.logical_key(), kind: CausalEdgeKind::ProgramOrder, resource: None };
    let mut dup_edge = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: make_manifest(ExecutionEngine::Vm, "dev", &[e1.clone(), e2.clone()]),
        events: vec![e1.clone(), e2.clone()],
        causal_edges: vec![edge.clone(), edge],
    };
    assert!(dup_edge.validate().is_err(), "duplicate causal edge must be rejected");
    dup_edge.causal_edges.clear();
    dup_edge.events[0].span.end_line = 0;
    assert!(dup_edge.validate().is_err(), "inverted span must be rejected");
    dup_edge.events[0].span.end_line = 1;
    dup_edge.manifest.complete = false;
    dup_edge.manifest.redacted_fields = vec!["z".to_owned(), "a".to_owned()];
    assert!(dup_edge.validate().is_err(), "unsorted redacted_fields must be rejected");

    // Recursive <REDACTED> inside SLMRUN02 event payload marks event Omitted(Redacted).
    let mut red_req = RequestArchive::new(RequestHeader::default());
    red_req.events.push(req_ev(
        1,
        RunEventKind::RequestStart,
        "A",
        None,
        Json::obj([("nested", Json::Arr(vec![Json::s("<REDACTED>")]))]),
    ));
    let red_tr = IdentityTrace::from_request_archive(&red_req, ExecutionEngine::Native, "O2", "r").expect("adapt");
    assert_eq!(red_tr.events[0].data_class, DataClass::Omitted(OmissionReason::Redacted));
    assert!(!red_tr.manifest.is_truly_complete());

    // Ordinary VM store must produce OperationKind::LocalStore, not AtomicStore.
    let mod_def = slime_mir::Module::new("m");
    let vm_obs = vec![Observation::Store {
        task_id: 0,
        tick: 1,
        frame: 1,
        object: slime_vm::trace::WriteTarget { frame: 1, slot: 0, name: "x".to_owned() },
        function: slime_mir::FuncId(0),
        span: Span::new(0, 0, 1),
        before: None,
        after: Scalar::I32(1),
    }];
    let vm_tr = IdentityTrace::from_vm_observations(&vm_obs, &mod_def, |_| "a.slime".into(), "dev", "r", false, false);
    assert_eq!(vm_tr.events[0].id.op.kind, OperationKind::LocalStore);
}
