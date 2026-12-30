//! T01 proof-first regression tests for execution identity, lifecycle,
//! reconciliation, and schema incompatibilities.

use std::collections::{BTreeMap, BTreeSet};

use slime_mir::{FieldDef, Span, StructDef, StructId, Type};
use slime_replay::mini_json::Json;
use slime_replay::{
    apply_schema_plan, decode_slimerun_bin, encode_slimerun_bin,
    native_lifecycle::{check_atomicity, inspect},
    struct_schema_hash, FieldAction, LogicalHandle, RequestArchive, RequestEvent, RequestHeader,
    RunEventKind, SchemaPlan, SlimerunArchive, SlimerunHeader, SLMRUN02_VERSION,
};
use slime_vm::Value;

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

fn ev(seq: u64, kind: RunEventKind, req: &str, handle: Option<LogicalHandle>, payload: Json) -> RequestEvent {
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

#[test]
fn control_valid_slimerun_lifecycle_atomicity_and_schema_pass() {
    // 1. Valid SLMRUN01 round-trip.
    let arch = SlimerunArchive::new(SlimerunHeader::default());
    let raw = encode_slimerun_bin(&arch).expect("encode valid SLMRUN01");
    let dec = decode_slimerun_bin(&raw).expect("decode valid SLMRUN01");
    assert!(!dec.header.portable);

    // 2. Valid handle lifecycle.
    let mut req_arch = RequestArchive::new(RequestHeader::default());
    req_arch.events = vec![
        ev(1, RunEventKind::HandleOpen, "A", LogicalHandle::new(1, 1), Json::obj([("handle_kind", Json::s("DbConn"))])),
        ev(2, RunEventKind::HandleOpen, "A", LogicalHandle::new(1, 2), Json::obj([("handle_kind", Json::s("NetConn"))])),
        ev(3, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 2), Json::Null),
        ev(4, RunEventKind::HandleOpen, "A", LogicalHandle::new(1, 3), Json::obj([("handle_kind", Json::s("DbTx"))])),
        ev(5, RunEventKind::TxCommitIntent, "A", LogicalHandle::new(1, 3), Json::Null),
        ev(6, RunEventKind::TxOutcome, "A", LogicalHandle::new(1, 3), Json::obj([("outcome", Json::s("committed"))])),
        ev(7, RunEventKind::HandleClose, "A", LogicalHandle::new(1, 3), Json::obj([("handle_kind", Json::s("DbTx"))])),
        ev(8, RunEventKind::ResponseSent, "A", LogicalHandle::new(1, 2), Json::Null),
        ev(9, RunEventKind::HandleClose, "A", LogicalHandle::new(1, 2), Json::obj([("handle_kind", Json::s("NetConn"))])),
        ev(10, RunEventKind::HandleClose, "A", LogicalHandle::new(1, 1), Json::obj([("handle_kind", Json::s("DbConn"))])),
    ];
    let life = inspect(&req_arch, &["A"]).expect("valid lifecycle");
    assert!(life.valid());
    let changed = BTreeSet::from(["A".to_owned()]);
    assert_eq!(check_atomicity(&req_arch, &changed).expect("valid atomicity"), None);

    // 3. Valid schema plan.
    let def = StructDef {
        id: StructId(1),
        name: "State".to_owned(),
        fields: vec![FieldDef {
            name: "x".to_owned(),
            ty: Type::I32,
            span: Span::new(0, 0, 1),
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    };
    let h = struct_schema_hash(&def);
    let plan = SchemaPlan {
        old_hash: h,
        new_hash: h,
        actions: vec![FieldAction::Copy { old_idx: 0, new_idx: 0, name: "x".to_owned() }],
    };
    let old_val = Value::Struct { id: StructId(1), fields: vec![Value::I32(7)] };
    let out = apply_schema_plan(&old_val, &def, &plan).expect("valid plan");
    assert_eq!(out, old_val);
}

#[test]
fn bug_slimerun_rejects_invalid_portable_bool_byte() {
    let arch = SlimerunArchive::new(SlimerunHeader::default());
    let mut raw = encode_slimerun_bin(&arch).expect("encode");
    // Locate `portable` byte right after: magic(8) + version(2) + build(32) + iface(32) + triple_len(4) + "local"(5) + seed(8) + fidelity(1) = 92.
    let portable_offset = 8 + 2 + 32 + 32 + 4 + 5 + 8 + 1;
    assert_eq!(raw[portable_offset], 0);
    raw[portable_offset] = 2; // invalid bool encoding, re-sign checksum so only bool validation catches it.
    let body_end = raw.len() - 8;
    let csum = fnv1a64(&raw[8..body_end]);
    raw[body_end..].copy_from_slice(&csum.to_le_bytes());
    assert!(
        decode_slimerun_bin(&raw).is_err(),
        "invalid portable flag byte 2 must be rejected, not coerced to true"
    );
}

#[test]
fn bug_native_lifecycle_tracks_monotonic_max_generation_after_rollback() {
    let mut arch = RequestArchive::new(RequestHeader::default());
    let open = |seq, gen, slot, kind| {
        ev(seq, RunEventKind::HandleOpen, "A", LogicalHandle::new(gen, slot), Json::obj([("handle_kind", Json::s(kind))]))
    };
    let close = |seq, gen, slot, kind| {
        ev(seq, RunEventKind::HandleClose, "A", LogicalHandle::new(gen, slot), Json::obj([("handle_kind", Json::s(kind))]))
    };
    arch.events = vec![
        open(1, 5, 1, "DbConn"),
        close(2, 5, 1, "DbConn"),
        // Violation 1: generation rolls back from 5 -> 2.
        open(3, 2, 1, "DbConn"),
        close(4, 2, 1, "DbConn"),
        // Violation 2: generation 3 is STILL below previously seen max generation 5!
        open(5, 3, 1, "DbConn"),
        close(6, 3, 1, "DbConn"),
        open(7, 1, 2, "NetConn"),
        ev(8, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 2), Json::Null),
        close(9, 1, 2, "NetConn"),
    ];
    let life = inspect(&arch, &["A"]).expect("inspect returns violations");
    assert!(
        life.violations.iter().any(|v| v.contains("reused DbConn 2:1")),
        "gen=2 after gen=5 must be flagged as reused, got {:?}",
        life.violations
    );
    assert!(
        life.violations.iter().any(|v| v.contains("reused DbConn 3:1")),
        "gen=3 after gen=5 must STILL be flagged as reused (max generation must not roll back), got {:?}",
        life.violations
    );
}

#[test]
fn bug_check_atomicity_rejects_truncated_and_out_of_request_tx_and_reused_tx_handle() {
    let changed = BTreeSet::from(["A".to_owned()]);
    let tx_open = |seq, gen| ev(seq, RunEventKind::HandleOpen, "A", LogicalHandle::new(gen, 1), Json::obj([("handle_kind", Json::s("DbTx"))]));
    let tx_intent = |seq, gen| ev(seq, RunEventKind::TxCommitIntent, "A", LogicalHandle::new(gen, 1), Json::Null);
    let tx_out = |seq, gen| ev(seq, RunEventKind::TxOutcome, "A", LogicalHandle::new(gen, 1), Json::obj([("outcome", Json::s("committed"))]));

    // 1. Truncated archive must be rejected.
    let mut trunc = RequestArchive::new(RequestHeader::default());
    trunc.events = vec![
        ev(1, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 2), Json::Null),
        tx_open(2, 1),
        tx_intent(3, 1),
        tx_out(4, 1),
        ev(5, RunEventKind::ResponseSent, "A", LogicalHandle::new(1, 2), Json::Null),
    ];
    trunc.truncated_tail = true;
    assert!(check_atomicity(&trunc, &changed).is_err(), "truncated archive must fail atomicity check");

    // 2. Stray TxCommitIntent / TxOutcome outside any RequestStart must be rejected.
    let mut stray = RequestArchive::new(RequestHeader::default());
    stray.events = vec![
        ev(1, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 2), Json::Null),
        tx_open(2, 1),
        tx_intent(3, 1),
        tx_out(4, 1),
        ev(5, RunEventKind::ResponseSent, "A", LogicalHandle::new(1, 2), Json::Null),
        tx_intent(6, 2),
        tx_out(7, 2),
    ];
    assert!(check_atomicity(&stray, &changed).is_err(), "tx event outside active request must be rejected");

    // 3. Reusing DbTx handle (gen 1, slot 1) across two transactions must be rejected.
    let mut reuse = RequestArchive::new(RequestHeader::default());
    reuse.events = vec![
        ev(1, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 2), Json::Null),
        tx_open(2, 1),
        tx_intent(3, 1),
        tx_out(4, 1),
        tx_open(5, 1),
        tx_intent(6, 1),
        tx_out(7, 1),
        ev(8, RunEventKind::ResponseSent, "A", LogicalHandle::new(1, 2), Json::Null),
    ];
    assert!(check_atomicity(&reuse, &changed).is_err(), "reused DbTx handle generation must be rejected");
}

#[test]
fn bug_reconcile_treats_unknown_or_corrupt_or_incompatible_gaps_as_incomplete() {
    for gap_kind in ["corrupt_frame", "incompatible_version", "omitted_data", "missing_observation", "sampled_only"] {
        let mut arch = RequestArchive::new(RequestHeader::default());
        arch.events.push(ev(
            1,
            RunEventKind::RecordGap,
            "A",
            None,
            Json::obj([("gap_kind", Json::s(gap_kind))]),
        ));
        let rep = arch.reconcile();
        assert!(!rep.complete, "gap_kind `{gap_kind}` must mark archive incomplete: {rep:?}");
    }

    let mut bad_ver = RequestArchive::new(RequestHeader::default());
    bad_ver.header.format_version = SLMRUN02_VERSION + 1;
    let rep = bad_ver.reconcile();
    assert!(!rep.complete, "incompatible format_version must mark archive incomplete: {rep:?}");
}

#[test]
fn bug_apply_schema_plan_rejects_mismatched_hash_and_oob_index_without_panic() {
    let def = StructDef {
        id: StructId(1),
        name: "State".to_owned(),
        fields: vec![FieldDef {
            name: "x".to_owned(),
            ty: Type::I32,
            span: Span::new(0, 0, 1),
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    };
    let old_val = Value::Struct { id: StructId(1), fields: vec![Value::I32(7)] };

    let bad_hash = SchemaPlan {
        old_hash: struct_schema_hash(&def),
        new_hash: struct_schema_hash(&def).wrapping_add(1),
        actions: vec![FieldAction::Copy { old_idx: 0, new_idx: 0, name: "x".to_owned() }],
    };
    assert!(apply_schema_plan(&old_val, &def, &bad_hash).is_err(), "mismatched new_hash must fail");

    let oob_idx = SchemaPlan {
        old_hash: struct_schema_hash(&def),
        new_hash: struct_schema_hash(&def),
        actions: vec![FieldAction::Copy { old_idx: 0, new_idx: 9, name: "x".to_owned() }],
    };
    assert!(apply_schema_plan(&old_val, &def, &oob_idx).is_err(), "out-of-bounds new_idx must return Err, not panic");
}

use slime_replay::vm_trace::{Observation, Scalar};
use slime_replay::request_run::MAX_SLMRUN02_BYTES;
use slime_replay::{
    decode_identity_trace_bin, decode_identity_trace_json, encode_identity_trace_bin,
    encode_identity_trace_json, link_execution_traces, resolve_blame, struct_schema_hash_in_module,
    CausalEdge, CausalEdgeKind, CoverageManifest, DataClass, EventIdentity, ExecutionEngine,
    IdentityEvent, IdentityTrace, InconclusiveReason, ObservationVerdict, OmissionReason,
    OperationIdentity, OperationKind, Precision, ReplayFidelity, ResourceFamily,
    ResourceIdentity, RunEvent, SpanIdentity, TaskIdentity, EXEC_IDENTITY_VERSION, MAX_TAPE_BYTES,
};

#[allow(clippy::too_many_arguments)]
fn sample_event(
    run_id: &str,
    task: TaskIdentity,
    kind: RunEventKind,
    target: &str,
    func: &str,
    occ: u32,
    opt_invariant: bool,
    seq: u64,
    file_label: &str,
    line: u32,
    col: u32,
    data_class: DataClass,
    precision: Precision,
    val: Option<&str>,
) -> IdentityEvent {
    let op = OperationIdentity::new(kind, target, func, occ, opt_invariant);
    let id = EventIdentity::new(run_id, task, op, seq);
    let span = SpanIdentity::new("app", func, kind.as_str(), target, occ, file_label, line, col, line, col);
    IdentityEvent {
        id,
        span,
        resource: None,
        data_class,
        precision,
        payload_digest: val.map(|v| format!("v:{v}")),
        value_encoding: val.map(str::to_owned),
    }
}

fn complete_manifest(engine: ExecutionEngine, opt_level: &str, events: &[IdentityEvent]) -> CoverageManifest {
    let mut covered = BTreeSet::new();
    for ev in events {
        covered.insert(ev.family().to_owned());
    }
    CoverageManifest {
        version: EXEC_IDENTITY_VERSION,
        engine,
        opt_level: opt_level.to_owned(),
        build_id: format!("build-{opt_level}"),
        fidelity: ReplayFidelity::Exact,
        covered_families: covered,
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
fn slmeid01_roundtrip_and_strict_rejection_of_corrupt_truncated_incompatible_inputs() {
    let res = ResourceIdentity::new(ResourceFamily::Channel, LogicalHandle::new(2, 7).expect("h"), "orders")
        .expect("resource");
    assert_eq!(res.canonical_id(), "v1:Channel:2:7:orders");
    assert!(ResourceIdentity::new(ResourceFamily::File, LogicalHandle::new(1, 1).expect("h"), "fd:3").is_err());
    assert!(ResourceIdentity::new(ResourceFamily::File, LogicalHandle::new(1, 1).expect("h"), "ptr:0x10").is_err());
    assert!(ResourceIdentity::new(ResourceFamily::File, LogicalHandle::new(1, 1).expect("h"), "addr:99").is_err());

    let t0 = TaskIdentity::root(0);
    let t1 = t0.child(0, 1);
    assert_eq!(t1.canonical_id(), "v1:t0/0");

    let mut e1 = sample_event(
        "run-a",
        t0.clone(),
        RunEventKind::ChanSend,
        "orders",
        "submit",
        0,
        true,
        1,
        "/opt/example/project/main.slime",
        10,
        4,
        DataClass::ObservedExternal,
        Precision::BitExact,
        Some("i64:42"),
    );
    assert_eq!(e1.span.file_label, "main.slime");
    e1.resource = Some(res.clone());
    let mut e2 = sample_event(
        "run-a",
        t1,
        RunEventKind::ChanRecv,
        "orders",
        "worker",
        0,
        true,
        2,
        "worker.slime",
        22,
        8,
        DataClass::ObservedExternal,
        Precision::BitExact,
        Some("i64:42"),
    );
    e2.resource = Some(res.clone());
    let events = vec![e1.clone(), e2.clone()];
    let trace = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: complete_manifest(ExecutionEngine::Vm, "dev", &events),
        events,
        causal_edges: vec![CausalEdge {
            from: e1.logical_key(),
            to: e2.logical_key(),
            kind: CausalEdgeKind::ChannelSendRecv,
            resource: Some(res),
        }],
    };
    let bin = encode_identity_trace_bin(&trace).expect("encode SLMEID01");
    let dec = decode_identity_trace_bin(&bin).expect("decode SLMEID01");
    assert_eq!(dec, trace);
    let json = encode_identity_trace_json(&trace).expect("json");
    assert_eq!(decode_identity_trace_json(&json).expect("decode json"), trace);

    // Bad magic -> IncompatibleVersion.
    let mut bad_magic = bin.clone();
    bad_magic[0] = b'X';
    assert_eq!(decode_identity_trace_bin(&bad_magic).expect_err("magic").reason, InconclusiveReason::IncompatibleVersion);

    // Bumped version -> IncompatibleVersion.
    let mut bad_ver = bin.clone();
    bad_ver[8] = 2;
    assert_eq!(decode_identity_trace_bin(&bad_ver).expect_err("ver").reason, InconclusiveReason::IncompatibleVersion);

    // Nonzero flags -> IncompatibleVersion.
    let mut bad_flags = bin.clone();
    bad_flags[10] = 1;
    assert_eq!(decode_identity_trace_bin(&bad_flags).expect_err("flags").reason, InconclusiveReason::IncompatibleVersion);

    // Truncated -> Truncated.
    assert_eq!(decode_identity_trace_bin(&bin[..bin.len() - 3]).expect_err("trunc").reason, InconclusiveReason::Truncated);
    assert_eq!(decode_identity_trace_bin(&bin[..10]).expect_err("short").reason, InconclusiveReason::Truncated);

    // Trailing bytes -> Corrupt.
    let mut trailing = bin.clone();
    trailing.push(0);
    assert_eq!(decode_identity_trace_bin(&trailing).expect_err("trail").reason, InconclusiveReason::Corrupt);

    // Flipped payload bit -> Corrupt (checksum mismatch).
    let mut flipped = bin.clone();
    flipped[20] ^= 1;
    assert_eq!(decode_identity_trace_bin(&flipped).expect_err("flip").reason, InconclusiveReason::Corrupt);

    // Unknown field in JSON -> Corrupt.
    let extra = json.replacen("\"format\":\"SLMEID01\",", "\"format\":\"SLMEID01\",\"extra\":true,", 1);
    assert_ne!(extra, json);
    assert_eq!(decode_identity_trace_json(&extra).expect_err("extra").reason, InconclusiveReason::Corrupt);

    // Non-canonical JSON (extra whitespace) -> Corrupt.
    assert_eq!(
        decode_identity_trace_json(&format!(" {json}")).expect_err("ws").reason,
        InconclusiveReason::Corrupt
    );

    // Duplicate JSON key -> Corrupt.
    let dup = json.replacen("\"format\":\"SLMEID01\",", "\"format\":\"SLMEID01\",\"format\":\"SLMEID01\",", 1);
    assert_ne!(dup, json);
    assert_eq!(decode_identity_trace_json(&dup).expect_err("dup").reason, InconclusiveReason::Corrupt);

    // Cycle in causal graph -> BrokenCausalEdge.
    let mut cyclic = trace.clone();
    cyclic.causal_edges.push(CausalEdge {
        from: e2.logical_key(),
        to: e1.logical_key(),
        kind: CausalEdgeKind::ProgramOrder,
        resource: None,
    });
    assert_eq!(cyclic.validate().expect_err("cycle").reason, InconclusiveReason::BrokenCausalEdge);

    // Self-loop -> BrokenCausalEdge.
    let mut self_loop = trace.clone();
    self_loop.causal_edges = vec![CausalEdge {
        from: e1.logical_key(),
        to: e1.logical_key(),
        kind: CausalEdgeKind::ProgramOrder,
        resource: None,
    }];
    assert_eq!(self_loop.validate().expect_err("self-loop").reason, InconclusiveReason::BrokenCausalEdge);

    // Dangling edge -> BrokenCausalEdge.
    let mut dangling = trace.clone();
    dangling.causal_edges = vec![CausalEdge {
        from: e1.logical_key(),
        to: "missing-key".to_owned(),
        kind: CausalEdgeKind::ProgramOrder,
        resource: None,
    }];
    assert_eq!(dangling.validate().expect_err("dangling").reason, InconclusiveReason::BrokenCausalEdge);

    // Omitted event must NOT carry payload/value.
    let mut bad_omitted = trace.clone();
    bad_omitted.events[0].data_class = DataClass::Omitted(OmissionReason::Redacted);
    assert_eq!(bad_omitted.validate().expect_err("omitted val").reason, InconclusiveReason::Corrupt);

    // Invalid precision bounds.
    let mut bad_prec = trace.clone();
    bad_prec.events[0].precision = Precision::Sampled { sample_rate_ppm: 0 };
    assert_eq!(bad_prec.validate().expect_err("ppm=0").reason, InconclusiveReason::Corrupt);
    bad_prec.events[0].precision = Precision::Sampled { sample_rate_ppm: 1_000_001 };
    assert_eq!(bad_prec.validate().expect_err("ppm>1e6").reason, InconclusiveReason::Corrupt);
    bad_prec.events[0].precision = Precision::MonotonicClock { resolution_ns: 0 };
    assert_eq!(bad_prec.validate().expect_err("res=0").reason, InconclusiveReason::Corrupt);

    // Oversized SLMRUN01 and SLMRUN02 rejected cleanly before parsing.
    assert!(decode_slimerun_bin(&vec![0u8; MAX_TAPE_BYTES + 1]).is_err());
    assert!(RequestArchive::decode(&vec![0u8; MAX_SLMRUN02_BYTES + 1]).is_err());
}

#[test]
fn link_execution_traces_handles_optimization_elision_provenance_and_inconclusive() {
    let t0 = TaskIdentity::root(0);
    let obs_vm = sample_event("vm-run", t0.clone(), RunEventKind::CapCall, "Console.write", "main", 0, true, 1, "main.slime", 4, 5, DataClass::ObservedExternal, Precision::BitExact, Some("ok"));
    let internal_temp = sample_event("vm-run", t0.clone(), RunEventKind::AtomicStore, "_tmp0", "main", 0, false, 2, "main.slime", 5, 5, DataClass::Computed, Precision::BitExact, Some("i32:9"));
    let store_vm = sample_event("vm-run", t0.clone(), RunEventKind::AtomicStore, "total", "main", 0, true, 3, "main.slime", 6, 5, DataClass::Computed, Precision::BitExact, Some("i32:10"));
    let vm_events = vec![obs_vm.clone(), internal_temp, store_vm.clone()];
    let vm_trace = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: complete_manifest(ExecutionEngine::Vm, "dev", &vm_events),
        events: vm_events,
        causal_edges: vec![CausalEdge {
            from: obs_vm.logical_key(),
            to: store_vm.logical_key(),
            kind: CausalEdgeKind::ProgramOrder,
            resource: None,
        }],
    };

    // Optimized native omits `_tmp0` (`opt_invariant == false`) and shifts line/col -> still MATCH!
    let obs_nat = sample_event("native-run", t0.clone(), RunEventKind::CapCall, "Console.write", "main", 0, true, 1, "main.slime", 12, 19, DataClass::ObservedExternal, Precision::BitExact, Some("ok"));
    let store_nat = sample_event("native-run", t0.clone(), RunEventKind::AtomicStore, "total", "main", 0, true, 3, "main.slime", 14, 19, DataClass::Computed, Precision::BitExact, Some("i32:10"));
    let nat_events = vec![obs_nat.clone(), store_nat.clone()];
    let nat_trace = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: complete_manifest(ExecutionEngine::Native, "O2", &nat_events),
        events: nat_events,
        causal_edges: vec![CausalEdge {
            from: obs_nat.logical_key(),
            to: store_nat.logical_key(),
            kind: CausalEdgeKind::ProgramOrder,
            resource: None,
        }],
    };
    match link_execution_traces(&vm_trace, &nat_trace, &["cap_call", "atomic_store"]) {
        ObservationVerdict::Match { linked_events } => assert_eq!(linked_events.len(), 2),
        other => panic!("expected Match across VM and O2 native, got {other:?}"),
    }

    // Sampled metric instead of exact observation -> Inconclusive(SampledOnly).
    let mut sampled = nat_trace.clone();
    sampled.manifest.covered_families.remove("cap_call");
    sampled.manifest.sampled_families.insert("cap_call".to_owned());
    sampled.manifest.complete = false;
    match link_execution_traces(&vm_trace, &sampled, &["cap_call"]) {
        ObservationVerdict::Inconclusive { reason: InconclusiveReason::SampledOnly, .. } => {}
        other => panic!("expected SampledOnly, got {other:?}"),
    }

    // Omitted family -> Inconclusive(OmittedData).
    let mut omitted = nat_trace.clone();
    omitted.manifest.covered_families.remove("atomic_store");
    omitted.manifest.omitted_families.insert("atomic_store".to_owned(), OmissionReason::OptimizedOut);
    omitted.manifest.complete = false;
    match link_execution_traces(&vm_trace, &omitted, &["atomic_store"]) {
        ObservationVerdict::Inconclusive { reason: InconclusiveReason::OmittedData, .. } => {}
        other => panic!("expected OmittedData, got {other:?}"),
    }

    // Truncated manifest -> Inconclusive(Truncated).
    let mut trunc = nat_trace.clone();
    trunc.manifest.truncated = true;
    match link_execution_traces(&vm_trace, &trunc, &["cap_call"]) {
        ObservationVerdict::Inconclusive { reason: InconclusiveReason::Truncated, .. } => {}
        other => panic!("expected Truncated, got {other:?}"),
    }

    // Fast-math downgrade vs BitExact -> Inconclusive(FidelityDowngrade).
    let mut fast = nat_trace.clone();
    fast.events[1].precision = Precision::LocalFastMath;
    match link_execution_traces(&vm_trace, &fast, &["atomic_store"]) {
        ObservationVerdict::Inconclusive { reason: InconclusiveReason::FidelityDowngrade, .. } => {}
        other => panic!("expected FidelityDowngrade, got {other:?}"),
    }

    // Missing required family coverage -> Inconclusive(MissingObservation).
    match link_execution_traces(&vm_trace, &nat_trace, &["tx_outcome"]) {
        ObservationVerdict::Inconclusive { reason: InconclusiveReason::MissingObservation, .. } => {}
        other => panic!("expected MissingObservation, got {other:?}"),
    }

    // Data class confusion (`ObservedExternal` vs `Computed`) -> Mismatch.
    let mut wrong_class = nat_trace.clone();
    wrong_class.events[0].data_class = DataClass::Computed;
    assert!(matches!(
        link_execution_traces(&vm_trace, &wrong_class, &["cap_call"]),
        ObservationVerdict::Mismatch { .. }
    ));

    // Value divergence on complete exact traces -> Mismatch.
    let mut wrong_val = nat_trace.clone();
    wrong_val.events[1].value_encoding = Some("i32:99".to_owned());
    wrong_val.events[1].payload_digest = Some("v:i32:99".to_owned());
    assert!(matches!(
        link_execution_traces(&vm_trace, &wrong_val, &["atomic_store"]),
        ObservationVerdict::Mismatch { .. }
    ));

    // Missing causal edge -> Mismatch.
    let mut missing_edge = nat_trace.clone();
    missing_edge.causal_edges.clear();
    assert!(matches!(
        link_execution_traces(&vm_trace, &missing_edge, &["cap_call", "atomic_store"]),
        ObservationVerdict::Mismatch { .. }
    ));
}

#[test]
fn rename_unrelated_local_preserves_blame_and_adapters_preserve_omissions() {
    let t0 = TaskIdentity::root(0);
    let make_trace = |unrelated: &str, line_shift: u32, col_shift: u32| {
        let u = sample_event("r1", t0.clone(), RunEventKind::AtomicStore, unrelated, "compute", 0, false, 1, "app.slime", 2 + line_shift, 5, DataClass::Computed, Precision::BitExact, Some("i32:3"));
        let b = sample_event("r1", t0.clone(), RunEventKind::AtomicStore, "balance", "compute", 0, true, 2, "app.slime", 3 + line_shift, 5 + col_shift, DataClass::Computed, Precision::BitExact, Some("i32:-1"));
        let events = vec![u.clone(), b.clone()];
        IdentityTrace {
            version: EXEC_IDENTITY_VERSION,
            manifest: complete_manifest(ExecutionEngine::Vm, "dev", &events),
            events,
            causal_edges: vec![CausalEdge {
                from: u.logical_key(),
                to: b.logical_key(),
                kind: CausalEdgeKind::ProgramOrder,
                resource: None,
            }],
        }
    };
    let before = make_trace("tmp", 0, 0);
    let after = make_trace("renamed_unrelated_local_with_long_identifier", 4, 38);
    let blame_before = resolve_blame(&before, "balance").expect("ok").expect("hit");
    let blame_after = resolve_blame(&after, "balance").expect("ok").expect("hit");
    assert_eq!(blame_before.event_key, blame_after.event_key);
    assert_eq!(blame_before.span.semantic_digest(), blame_after.span.semantic_digest());
    assert_eq!(blame_before.op.digest(), blame_after.op.digest());
    assert_eq!(blame_after.causal_chain.len(), 2);

    // SLMRUN01 adapter rejects bad version and preserves sync causal edges.
    let mut s1 = SlimerunArchive::new(SlimerunHeader::default());
    s1.events.push(RunEvent { task_id: 0, kind: RunEventKind::ChanSend, target_id: 4, seq: 1, arg_hash: 0, value: 9 });
    s1.events.push(RunEvent { task_id: 1, kind: RunEventKind::ChanRecv, target_id: 4, seq: 2, arg_hash: 0, value: 9 });
    let t1 = IdentityTrace::from_slimerun(&s1, ExecutionEngine::Native, "O2", "nat-1").expect("slimerun adapt");
    assert_eq!(t1.causal_edges.len(), 1);
    assert_eq!(t1.causal_edges[0].kind, CausalEdgeKind::ChannelSendRecv);
    s1.header.version = 99;
    assert_eq!(
        IdentityTrace::from_slimerun(&s1, ExecutionEngine::Native, "O2", "nat-1").expect_err("bad ver").reason,
        InconclusiveReason::IncompatibleVersion
    );

    // SLMRUN02 adapter preserves request -> tx -> outcome -> response chain and marks redaction/gaps.
    let mut req = RequestArchive::new(RequestHeader::default());
    req.header.redacted_fields.push("authorization".to_owned());
    req.events = vec![
        ev(1, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 2), Json::Null),
        ev(2, RunEventKind::TxCommitIntent, "A", LogicalHandle::new(1, 3), Json::Null),
        ev(3, RunEventKind::TxOutcome, "A", LogicalHandle::new(1, 3), Json::obj([("outcome", Json::s("committed"))])),
        ev(4, RunEventKind::ResponseSent, "A", LogicalHandle::new(1, 2), Json::Null),
    ];
    let rt = IdentityTrace::from_request_archive(&req, ExecutionEngine::Native, "O2", "req-1").expect("req adapt");
    assert_eq!(rt.causal_edges.len(), 3);
    assert!(rt.manifest.omitted_families.contains_key("redacted_fields"));
    assert!(!rt.manifest.is_truly_complete());

    // VmTrace adapter classifies uninstrumented provider args honestly as Omitted.
    let empty_mod = slime_mir::Module::new("empty");
    let vm_obs = vec![
        Observation::Provider {
            task_id: 0,
            cap: "Fs".to_owned(),
            method: "read".to_owned(),
            arguments: "<unavailable>".to_owned(),
            outcome: "ok".to_owned(),
        },
        Observation::Provider {
            task_id: 0,
            cap: "Clock".to_owned(),
            method: "now".to_owned(),
            arguments: "i64:0".to_owned(),
            outcome: Scalar::I64(123).encode(),
        },
    ];
    let vt = IdentityTrace::from_vm_observations(&vm_obs, &empty_mod, |_| "test.slime".to_owned(), "dev", "vm-1", false, false);
    assert!(matches!(vt.events[0].data_class, DataClass::Omitted(OmissionReason::Uninstrumented)));
    assert_eq!(vt.events[1].data_class, DataClass::ObservedExternal);
}

#[test]
fn round2_review_regressions_seq_independence_completeness_precision_and_schema() {
    use slime_replay::{validate_schema_transition, RequestEvent};

    let t0 = TaskIdentity::root(0);

    // 1. Natural seq renumbering after eliding opt_invariant=false temp MUST still Match!
    let vm_tmp = sample_event("vm", t0.clone(), RunEventKind::AtomicLoad, "_tmp", "f", 0, false, 1, "a.slime", 1, 1, DataClass::Computed, Precision::BitExact, Some("i32:1"));
    let vm_out = sample_event("vm", t0.clone(), RunEventKind::CapCall, "Console.write", "f", 0, true, 2, "a.slime", 2, 1, DataClass::ObservedExternal, Precision::BitExact, Some("ok"));
    let o2_out = sample_event("o2", t0.clone(), RunEventKind::CapCall, "Console.write", "f", 0, true, 1, "a.slime", 2, 1, DataClass::ObservedExternal, Precision::BitExact, Some("ok"));
    let vm_t = IdentityTrace { version: EXEC_IDENTITY_VERSION, manifest: complete_manifest(ExecutionEngine::Vm, "dev", &[vm_tmp.clone(), vm_out.clone()]), events: vec![vm_tmp, vm_out], causal_edges: vec![] };
    let o2_t = IdentityTrace { version: EXEC_IDENTITY_VERSION, manifest: complete_manifest(ExecutionEngine::Native, "O2", std::slice::from_ref(&o2_out)), events: vec![o2_out.clone()], causal_edges: vec![] };
    assert!(matches!(link_execution_traces(&vm_t, &o2_t, &["cap_call"]), ObservationVerdict::Match { .. }));

    // 2. Redacted fields, sampled families, and BoundaryTainted break is_truly_complete / blame / link.
    let mut red = o2_t.clone();
    red.manifest.redacted_fields.push("authorization".to_owned());
    assert!(!red.manifest.is_truly_complete());
    assert_eq!(resolve_blame(&red, "Console.write").expect_err("redacted blame").reason, InconclusiveReason::OmittedData);
    assert!(matches!(link_execution_traces(&o2_t, &red, &["cap_call"]), ObservationVerdict::Inconclusive { reason: InconclusiveReason::OmittedData, .. }));

    let mut taint = o2_t.clone();
    taint.manifest.fidelity = ReplayFidelity::BoundaryTainted;
    assert!(!taint.manifest.is_truly_complete());
    assert!(matches!(link_execution_traces(&o2_t, &taint, &["cap_call"]), ObservationVerdict::Inconclusive { reason: InconclusiveReason::FidelityDowngrade, .. }));

    // 3. MonotonicClock resolution mismatch MUST return Inconclusive(FidelityDowngrade).
    let c1 = sample_event("a", t0.clone(), RunEventKind::CapCall, "Clock.now", "f", 0, true, 1, "a.slime", 1, 1, DataClass::ObservedExternal, Precision::MonotonicClock { resolution_ns: 1 }, Some("1"));
    let c2 = sample_event("b", t0.clone(), RunEventKind::CapCall, "Clock.now", "f", 0, true, 1, "a.slime", 1, 1, DataClass::ObservedExternal, Precision::MonotonicClock { resolution_ns: 1_000_000_000 }, Some("1"));
    let t_c1 = IdentityTrace { version: EXEC_IDENTITY_VERSION, manifest: complete_manifest(ExecutionEngine::Vm, "dev", std::slice::from_ref(&c1)), events: vec![c1], causal_edges: vec![] };
    let t_c2 = IdentityTrace { version: EXEC_IDENTITY_VERSION, manifest: complete_manifest(ExecutionEngine::Native, "O2", std::slice::from_ref(&c2)), events: vec![c2], causal_edges: vec![] };
    assert!(matches!(link_execution_traces(&t_c1, &t_c2, &["cap_call"]), ObservationVerdict::Inconclusive { reason: InconclusiveReason::FidelityDowngrade, .. }));

    // 4. Causal edge resource mismatch MUST return Mismatch.
    let r1 = ResourceIdentity::new(ResourceFamily::Channel, LogicalHandle::new(1, 1).expect("h"), "a").expect("r1");
    let r2 = ResourceIdentity::new(ResourceFamily::Channel, LogicalHandle::new(1, 2).expect("h"), "b").expect("r2");
    let e1 = sample_event("r", t0.clone(), RunEventKind::ChanSend, "q", "f", 0, true, 1, "a.slime", 1, 1, DataClass::Computed, Precision::BitExact, Some("1"));
    let e2 = sample_event("r", t0.clone(), RunEventKind::ChanRecv, "q", "f", 0, true, 2, "a.slime", 2, 1, DataClass::Computed, Precision::BitExact, Some("1"));
    let te1 = IdentityTrace { version: EXEC_IDENTITY_VERSION, manifest: complete_manifest(ExecutionEngine::Vm, "dev", &[e1.clone(), e2.clone()]), events: vec![e1.clone(), e2.clone()], causal_edges: vec![CausalEdge { from: e1.logical_key(), to: e2.logical_key(), kind: CausalEdgeKind::ChannelSendRecv, resource: Some(r1) }] };
    let te2 = IdentityTrace { version: EXEC_IDENTITY_VERSION, manifest: complete_manifest(ExecutionEngine::Native, "O2", &[e1.clone(), e2.clone()]), events: vec![e1.clone(), e2.clone()], causal_edges: vec![CausalEdge { from: e1.logical_key(), to: e2.logical_key(), kind: CausalEdgeKind::ChannelSendRecv, resource: Some(r2) }] };
    assert!(matches!(link_execution_traces(&te1, &te2, &["chan_send", "chan_recv"]), ObservationVerdict::Mismatch { .. }));

    // 5. Omitted causal ancestor blocks resolve_blame!
    let mut anc_om = sample_event("r", t0.clone(), RunEventKind::CapCall, "Net.read", "f", 0, true, 1, "a.slime", 1, 1, DataClass::Omitted(OmissionReason::Redacted), Precision::Unavailable, None);
    anc_om.payload_digest = None;
    anc_om.value_encoding = None;
    let dep = sample_event("r", t0.clone(), RunEventKind::CapCall, "Db.write", "f", 0, true, 2, "a.slime", 2, 1, DataClass::ObservedExternal, Precision::BitExact, Some("ok"));
    let tr_anc = IdentityTrace { version: EXEC_IDENTITY_VERSION, manifest: complete_manifest(ExecutionEngine::Vm, "dev", &[anc_om.clone(), dep.clone()]), events: vec![anc_om.clone(), dep.clone()], causal_edges: vec![CausalEdge { from: anc_om.logical_key(), to: dep.logical_key(), kind: CausalEdgeKind::ProgramOrder, resource: None }] };
    assert_eq!(resolve_blame(&tr_anc, "Db.write").expect_err("omitted ancestor").reason, InconclusiveReason::OmittedData);

    // 6. Validation invariants: (SampledMetric, BitExact), (Omitted, BitExact), duplicate edge, inverted span, uppercase FD:/PTR:/ADDR:, abs path, unsorted redacted_fields, uncovered family.
    let mut bad_samp = o2_out.clone();
    bad_samp.data_class = DataClass::SampledMetric;
    bad_samp.precision = Precision::BitExact;
    let tr_bad_samp = IdentityTrace { version: EXEC_IDENTITY_VERSION, manifest: complete_manifest(ExecutionEngine::Vm, "dev", &[bad_samp.clone()]), events: vec![bad_samp], causal_edges: vec![] };
    assert_eq!(tr_bad_samp.validate().expect_err("sampled+exact").reason, InconclusiveReason::Corrupt);

    let mut dup_edge = te1.clone();
    dup_edge.causal_edges.push(dup_edge.causal_edges[0].clone());
    assert_eq!(dup_edge.validate().expect_err("dup edge").reason, InconclusiveReason::BrokenCausalEdge);

    let mut inv_span = o2_t.clone();
    inv_span.events[0].span.end_line = 0;
    assert_eq!(inv_span.validate().expect_err("inverted span").reason, InconclusiveReason::Corrupt);

    let mut uncov = o2_t.clone();
    uncov.manifest.covered_families.clear();
    assert_eq!(uncov.validate().expect_err("uncovered").reason, InconclusiveReason::Corrupt);

    let mut unsort_red = o2_t.clone();
    unsort_red.manifest.redacted_fields = vec!["z".to_owned(), "a".to_owned()];
    assert_eq!(unsort_red.validate().expect_err("unsorted redacted").reason, InconclusiveReason::Corrupt);

    for bad_res in ["FD:3", "PTR:0x1", "ADDR:9", "/etc/passwd", "C:\\Windows\\x"] {
        assert!(ResourceIdentity::new(ResourceFamily::File, LogicalHandle::new(1, 1).expect("h"), bad_res).is_err(), "accepted {bad_res}");
    }

    // 7. SLMRUN02 seq gap (including u64::MAX saturation boundary), handle overflow/packed mismatch, malformed span, unknown fidelity.
    let mut gap_arch = RequestArchive::new(RequestHeader::default());
    gap_arch.events = vec![
        ev(1, RunEventKind::RequestStart, "A", None, Json::Null),
        ev(3, RunEventKind::ResponseSent, "A", None, Json::Null),
    ];
    assert!(!gap_arch.reconcile().complete);

    let mut max_seq_arch = RequestArchive::new(RequestHeader::default());
    max_seq_arch.events = vec![
        ev(u64::MAX, RunEventKind::RequestStart, "A", None, Json::Null),
        ev(u64::MAX, RunEventKind::ResponseSent, "A", None, Json::Null),
    ];
    let max_rep = max_seq_arch.reconcile();
    assert!(!max_rep.complete, "duplicate u64::MAX seq must report a seq gap");
    assert!(
        max_rep.gaps.iter().any(|g| g.contains("seq_gap")),
        "expected seq_gap in {:?}",
        max_rep.gaps
    );

    let bad_hdr_json = Json::obj([
        ("format_version", Json::Uint(u64::from(SLMRUN02_VERSION))),
        ("schema_version", Json::Uint(1)),
        ("complete", Json::Bool(true)),
        ("fidelity", Json::s("banana")),
    ]);
    assert!(RequestHeader::from_json(&bad_hdr_json).is_err());

    let bad_packed = Json::obj([
        ("handle", Json::obj([("gen", Json::Uint(1)), ("slot", Json::Uint(2)), ("packed", Json::Uint(999))])),
        ("payload", Json::Null),
    ]);
    assert!(RequestEvent::from_json(1, RunEventKind::HandleOpen as u16, &bad_packed).is_err());

    let overflow_gen = Json::obj([
        ("handle", Json::obj([("gen", Json::Uint(u64::from(u32::MAX) + 2)), ("slot", Json::Uint(1))])),
        ("payload", Json::Null),
    ]);
    assert!(RequestEvent::from_json(1, RunEventKind::HandleOpen as u16, &overflow_gen).is_err());

    let bad_span = Json::obj([("span", Json::s("not-an-object")), ("payload", Json::Null)]);
    assert!(RequestEvent::from_json(1, RunEventKind::RequestStart as u16, &bad_span).is_err());

    // 8. SLMRUN01 u32::MAX-1 vs u32::MAX distinct resources, BoundaryTainted+portable rejected,
    //    computed classification for sync ops, and seq gap detection.
    let mut max_arch = SlimerunArchive::new(SlimerunHeader::default());
    max_arch.events.push(RunEvent { task_id: 0, kind: RunEventKind::ChanSend, target_id: u32::MAX - 1, seq: 1, arg_hash: 0, value: 1 });
    max_arch.events.push(RunEvent { task_id: 0, kind: RunEventKind::ChanSend, target_id: u32::MAX, seq: 3, arg_hash: 0, value: 2 });
    let max_t = IdentityTrace::from_slimerun(&max_arch, ExecutionEngine::Native, "O2", "m").expect("adapt");
    assert_ne!(max_t.events[0].resource, max_t.events[1].resource);
    assert_eq!(max_t.events[0].data_class, DataClass::Computed);
    assert!(!max_t.manifest.is_truly_complete(), "seq gap 1->3 must mark SLMRUN01 incomplete");

    let mut bt = SlimerunArchive::new(SlimerunHeader::default());
    bt.header.fidelity = ReplayFidelity::BoundaryTainted;
    bt.header.portable = true;
    let raw_bt = encode_slimerun_bin(&bt).expect("encode");
    assert!(decode_slimerun_bin(&raw_bt).is_err(), "BoundaryTainted+portable must fail decode");

    // 9. from_request_archive never links TxCommitIntent(A, h) -> TxOutcome(B, h) across request_ids.
    let mut cross = RequestArchive::new(RequestHeader::default());
    cross.events = vec![
        ev(1, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 2), Json::Null),
        ev(2, RunEventKind::TxCommitIntent, "A", LogicalHandle::new(1, 3), Json::Null),
        ev(3, RunEventKind::TxOutcome, "B", LogicalHandle::new(1, 3), Json::obj([("outcome", Json::s("committed"))])),
    ];
    let cross_t = IdentityTrace::from_request_archive(&cross, ExecutionEngine::Native, "O2", "c").expect("adapt");
    assert!(!cross_t.causal_edges.iter().any(|e| e.kind == CausalEdgeKind::TxIntentToOutcome));

    // 10. from_request_archive flags <REDACTED> payloads.
    let mut red_arch = RequestArchive::new(RequestHeader::default());
    red_arch.events = vec![ev(1, RunEventKind::RequestStart, "A", None, Json::obj([("token", Json::s("<REDACTED>"))]))];
    let red_t = IdentityTrace::from_request_archive(&red_arch, ExecutionEngine::Native, "O2", "r").expect("adapt");
    assert!(matches!(red_t.events[0].data_class, DataClass::Omitted(OmissionReason::Redacted)));
    assert!(!red_t.manifest.is_truly_complete());

    // 11. Stray unclosed DbTx HandleOpen outside RequestStart rejected by check_atomicity.
    let mut stray_open = RequestArchive::new(RequestHeader::default());
    stray_open.events = vec![
        ev(1, RunEventKind::HandleOpen, "A", LogicalHandle::new(1, 3), Json::obj([("handle_kind", Json::s("DbTx"))])),
        ev(2, RunEventKind::RequestStart, "A", LogicalHandle::new(1, 2), Json::Null),
        ev(3, RunEventKind::ResponseSent, "A", LogicalHandle::new(1, 2), Json::Null),
    ];
    assert!(check_atomicity(&stray_open, &BTreeSet::new()).is_err());

    // 12. schema.rs rejects duplicate rename targets, duplicate fields, and hashes nested structs.
    let mk_field = |n: &str, ty: Type| FieldDef { name: n.to_owned(), ty, span: Span::new(0, 0, 1), default_value: None };
    let old_s = StructDef { id: StructId(0), name: "S".into(), fields: vec![mk_field("a", Type::I32), mk_field("b", Type::I32)], is_copy: false, is_world: false, span: Span::new(0, 0, 1) };
    let new_s = StructDef { id: StructId(0), name: "S".into(), fields: vec![mk_field("x", Type::I32)], is_copy: false, is_world: false, span: Span::new(0, 0, 1) };
    assert!(validate_schema_transition(&old_s, &new_s, &[("a".into(), "x".into()), ("b".into(), "x".into())]).is_err());
    let dup_s = StructDef { id: StructId(0), name: "S".into(), fields: vec![mk_field("a", Type::I32), mk_field("a", Type::I32)], is_copy: false, is_world: false, span: Span::new(0, 0, 1) };
    assert!(validate_schema_transition(&dup_s, &new_s, &[]).is_err());

    let inner_a = StructDef { id: StructId(1), name: "Inner".into(), fields: vec![mk_field("v", Type::I32)], is_copy: false, is_world: false, span: Span::new(0, 0, 1) };
    let inner_b = StructDef { id: StructId(1), name: "Inner".into(), fields: vec![mk_field("v", Type::I64)], is_copy: false, is_world: false, span: Span::new(0, 0, 1) };
    for wrapped in [
        Type::Struct(StructId(1)),
        Type::Array(Box::new(Type::Struct(StructId(1))), 4),
        Type::Tuple(vec![Type::Bool, Type::Struct(StructId(1))]),
        Type::Ref { mutable: false, inner: Box::new(Type::Struct(StructId(1))) },
        Type::Slice { mutable: true, elem: Box::new(Type::Struct(StructId(1))) },
        Type::Array(Box::new(Type::Tuple(vec![Type::Ref { mutable: true, inner: Box::new(Type::Struct(StructId(1))) }])), 2),
    ] {
        let outer = StructDef { id: StructId(0), name: "Outer".into(), fields: vec![mk_field("inner", wrapped.clone())], is_copy: false, is_world: false, span: Span::new(0, 0, 1) };
        assert_ne!(
            struct_schema_hash_in_module(&outer, &[outer.clone(), inner_a.clone()]),
            struct_schema_hash_in_module(&outer, &[outer.clone(), inner_b.clone()]),
            "nested structural hash must distinguish inner definitions inside {wrapped:?}"
        );
    }
    let self_arr = StructDef {
        id: StructId(0),
        name: "SelfArr".into(),
        fields: vec![mk_field("children", Type::Array(Box::new(Type::Struct(StructId(0))), 2))],
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    };
    let _ = struct_schema_hash_in_module(&self_arr, std::slice::from_ref(&self_arr));

    // 13. Ensure OperationKind::LocalStore is distinct from RunEventKind::AtomicStore.
    assert_ne!(OperationKind::LocalStore.as_str(), OperationKind::RunEvent(RunEventKind::AtomicStore).as_str());
}

#[test]
fn check_atomicity_allows_only_closed_pre_request_native_startup_tx() {
    let tx_open = |seq, rid, gen| ev(seq, RunEventKind::HandleOpen, rid, LogicalHandle::new(gen, 1), Json::obj([("handle_kind", Json::s("DbTx"))]));
    let tx_intent = |seq, rid, gen| ev(seq, RunEventKind::TxCommitIntent, rid, LogicalHandle::new(gen, 1), Json::Null);
    let tx_out = |seq, rid, gen, outcome| ev(seq, RunEventKind::TxOutcome, rid, LogicalHandle::new(gen, 1), Json::obj([("outcome", Json::s(outcome))]));
    let req_start = |seq, rid| ev(seq, RunEventKind::RequestStart, rid, LogicalHandle::new(1, 2), Json::Null);
    let resp_sent = |seq, rid| ev(seq, RunEventKind::ResponseSent, rid, LogicalHandle::new(1, 2), Json::Null);
    let changed = BTreeSet::from(["A".to_owned()]);

    // Valid: two startup native txs (commit + rollback) strictly before RequestStart("A"), then request tx.
    let mut valid = RequestArchive::new(RequestHeader::default());
    valid.events = vec![
        tx_open(1, "native", 1),
        tx_intent(2, "native", 1),
        tx_out(3, "native", 1, "committed"),
        tx_open(4, "native", 2),
        tx_out(5, "native", 2, "rolled_back"),
        req_start(6, "A"),
        tx_open(7, "A", 3),
        tx_intent(8, "A", 3),
        tx_out(9, "A", 3, "committed"),
        resp_sent(10, "A"),
    ];
    assert_eq!(check_atomicity(&valid, &changed).expect("valid startup txs"), None);

    // Valid: startup native tx followed by an HTTP request literally named "native".
    let mut req_named_native = RequestArchive::new(RequestHeader::default());
    req_named_native.events = vec![
        tx_open(1, "native", 1),
        tx_intent(2, "native", 1),
        tx_out(3, "native", 1, "committed"),
        req_start(4, "native"),
        tx_open(5, "native", 2),
        tx_intent(6, "native", 2),
        tx_out(7, "native", 2, "committed"),
        resp_sent(8, "native"),
    ];
    assert_eq!(
        check_atomicity(&req_named_native, &BTreeSet::from(["native".to_owned()])).expect("native request"),
        None
    );

    // Reject: unclosed native tx crossing into RequestStart.
    let mut open_at_req = RequestArchive::new(RequestHeader::default());
    open_at_req.events = vec![tx_open(1, "native", 1), req_start(2, "A"), resp_sent(3, "A")];
    assert!(check_atomicity(&open_at_req, &BTreeSet::new()).is_err());

    // Reject: native tx commit missing TxCommitIntent.
    let mut no_intent = RequestArchive::new(RequestHeader::default());
    no_intent.events = vec![
        tx_open(1, "native", 1),
        tx_out(2, "native", 1, "committed"),
        req_start(3, "A"),
        resp_sent(4, "A"),
    ];
    assert!(check_atomicity(&no_intent, &BTreeSet::new()).is_err());

    // Reject: request reuses DbTx generation from startup native tx.
    let mut reuse_gen = RequestArchive::new(RequestHeader::default());
    reuse_gen.events = vec![
        tx_open(1, "native", 1),
        tx_intent(2, "native", 1),
        tx_out(3, "native", 1, "committed"),
        req_start(4, "A"),
        tx_open(5, "A", 1),
        tx_intent(6, "A", 1),
        tx_out(7, "A", 1, "committed"),
        resp_sent(8, "A"),
    ];
    assert!(check_atomicity(&reuse_gen, &changed).is_err());

    // Reject: native tx after first RequestStart / ResponseSent.
    let mut after_req = RequestArchive::new(RequestHeader::default());
    after_req.events = vec![
        req_start(1, "A"),
        resp_sent(2, "A"),
        tx_open(3, "native", 1),
        tx_intent(4, "native", 1),
        tx_out(5, "native", 1, "committed"),
    ];
    assert!(check_atomicity(&after_req, &BTreeSet::new()).is_err());

    // Reject: native tx during an active request.
    let mut during_req = RequestArchive::new(RequestHeader::default());
    during_req.events = vec![
        req_start(1, "A"),
        tx_open(2, "native", 1),
        tx_intent(3, "native", 1),
        tx_out(4, "native", 1, "committed"),
        resp_sent(5, "A"),
    ];
    assert!(check_atomicity(&during_req, &BTreeSet::new()).is_err());

    // Reject: non-native tx before first RequestStart.
    let mut non_native = RequestArchive::new(RequestHeader::default());
    non_native.events = vec![
        tx_open(1, "A", 1),
        tx_intent(2, "A", 1),
        tx_out(3, "A", 1, "committed"),
        req_start(4, "A"),
        resp_sent(5, "A"),
    ];
    assert!(check_atomicity(&non_native, &BTreeSet::new()).is_err());

    // Reject: only startup native tx with zero HTTP requests.
    let mut only_startup = RequestArchive::new(RequestHeader::default());
    only_startup.events = vec![
        tx_open(1, "native", 1),
        tx_intent(2, "native", 1),
        tx_out(3, "native", 1, "committed"),
    ];
    assert!(check_atomicity(&only_startup, &BTreeSet::new()).is_err());

    // Reject: stray native TxCommitIntent after valid startup tx closes.
    let mut stray_intent = RequestArchive::new(RequestHeader::default());
    stray_intent.events = vec![
        tx_open(1, "native", 1),
        tx_intent(2, "native", 1),
        tx_out(3, "native", 1, "committed"),
        tx_intent(4, "native", 2),
        req_start(5, "A"),
        resp_sent(6, "A"),
    ];
    assert!(check_atomicity(&stray_intent, &BTreeSet::new()).is_err());
}
