//! T01 proof-first regression tests for execution identity, lifecycle,
//! reconciliation, and schema incompatibilities.

use std::collections::BTreeSet;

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
    assert_eq!(dec.header.portable, false);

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
