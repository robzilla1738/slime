//! v0.0.7 request-level `.slimerun` (`SLMRUN02`) execution, rewind, proof,
//! tamper/write-scope enforcement, and offline test emission shared identically
//! by both the CLI and MCP server.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use slime_diagnostics::SourceMap;
use slime_lower::BuildProfile;
use slime_mir::{Module as MirModule, TrapCode};
use slime_pkg::{compile_package_with_sources, sha256, CompilePkgOptions, TargetKind};
use slime_replay::compact_ring::{recover_ring, RING_FLAG_CRASH_DUMP, SLMRNG01_MAGIC};
use slime_replay::mini_json::Json;
use slime_replay::policy::{RecordMode, RecordPolicy};
use slime_replay::request_proof::{
    emit_offline_regression_test, judge_request_proof, preserve_contract_causal_requests,
    rewind_archive, CandidateRun, DiagnosisReport, MemDb, OfflineReplayCaps, ProofContract,
    RecordedRead, RequestExecution, EXIT_FAIL, EXIT_INCONCLUSIVE, EXIT_PASS,
};
use slime_replay::request_run::{
    DbCell, RequestArchive, RequestHeader, RequestRecorder, StagedWrite,
};
use slime_replay::slimerun::{LogicalHandle, RunEventKind};
use slime_vm::{Value, Vm, VmError};

use crate::commands::{compile_verified_mir, read_source, resolve_package_dir};

pub(crate) fn is_slimerun02_file(path: &str) -> bool {
    fs::read(path)
        .map(|b| RequestArchive::is_slimerun02(&b) || b.starts_with(SLMRNG01_MAGIC))
        .unwrap_or(false)
}

fn file_sha256_hex(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    Ok(slime_pkg::encode_hex(&sha256(&bytes)))
}

pub(crate) fn load_module(path: &str) -> Result<(MirModule, String), String> {
    if let Some(pkg_dir) = resolve_package_dir(path) {
        let mut sources = SourceMap::new();
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked: false,
                offline: true,
                ..Default::default()
            },
            &mut sources,
        )
        .map_err(|ds| {
            ds.into_iter()
                .map(|d| d.message)
                .collect::<Vec<_>>()
                .join("\n")
        })?;
        let digest = slime_pkg::encode_hex(&sha256(pkg.lockfile.to_toml().as_bytes()));
        Ok((pkg.mir, digest))
    } else {
        let src = read_source(path)?;
        let mir = compile_verified_mir(path, &src)?;
        let digest = slime_pkg::encode_hex(&sha256(src.as_bytes()));
        Ok((mir, digest))
    }
}

/// Check that read-only evidence files match their pre-run SHA-256 digests and reject
/// any attempt to target a protected file as an output path.
fn snapshot_readonly(paths: &[&str]) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for &p in paths {
        let pb = Path::new(p);
        let canon = fs::canonicalize(pb).unwrap_or_else(|_| pb.to_path_buf());
        map.insert(canon.display().to_string(), file_sha256_hex(&canon)?);
    }
    Ok(map)
}

fn verify_readonly(before: &BTreeMap<String, String>) -> Result<(), String> {
    for (p, want) in before {
        let got = file_sha256_hex(Path::new(p))?;
        if &got != want {
            return Err(format!(
                "E_TAMPER_DETECTED: read-only evidence `{p}` was mutated during proof (expected {want}, got {got})"
            ));
        }
    }
    Ok(())
}

fn canonical_path_string(p: &str) -> String {
    let target = PathBuf::from(p);
    let canon = if target.exists() {
        fs::canonicalize(&target).unwrap_or(target)
    } else if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::canonicalize(parent)
            .unwrap_or_else(|_| parent.to_path_buf())
            .join(target.file_name().unwrap_or_default())
    } else {
        std::env::current_dir().unwrap_or_default().join(target)
    };
    canon.display().to_string()
}

fn check_emit_path_allowed(
    emit_path: &str,
    protected: &BTreeMap<String, String>,
    protected_extra: &[String],
) -> Result<(), String> {
    let s = canonical_path_string(emit_path);
    if protected.contains_key(&s) || protected_extra.iter().any(|p| p == &s) {
        return Err(format!(
            "E_REFUSED_CONTRACT_MUTATION: refusing to emit test over protected read-only file `{emit_path}`"
        ));
    }
    Ok(())
}

fn is_service_abi(mir: &MirModule, handler_name: &str) -> bool {
    let Some(func) = mir.func_by_name(handler_name) else {
        return false;
    };
    if func.param_count != 8 {
        return false;
    }
    matches!(
        &func.ret_ty,
        slime_mir::Type::Struct(id)
            if mir.structs.get(id.index()).is_some_and(|s| s.name == "ServiceOutcome")
    )
}

fn unknown_schema_report(command: &str, archive_path: &str, detail: String) -> DiagnosisReport {
    DiagnosisReport {
        schema_version: if command == "rewind" { 1 } else { 3 },
        command: command.into(),
        verdict: "inconclusive".into(),
        error_code: "E_INCONCLUSIVE_UNKNOWN_SCHEMA".into(),
        exit_code: EXIT_INCONCLUSIVE,
        request_id: None,
        span: None,
        callers: Vec::new(),
        first_wrong_effect: None,
        expected: None,
        actual: None,
        ownership: Json::obj([
            ("opened", Json::Uint(0)),
            ("closed", Json::Uint(0)),
            ("leaked", Json::Arr(Vec::new())),
            ("violations", Json::Arr(Vec::new())),
            ("complete", Json::Bool(false)),
        ]),
        missing_evidence: vec![format!("unknown_schema:{detail}")],
        confidence_scope: Json::obj([("live_io", Json::Bool(false))]),
        next_command: format!("slime prove {archive_path} --candidate <pkg> --expect <order.contract> --json"),
        detail,
        diff_preview: None,
        emitted_test: None,
        extra_fields: BTreeMap::new(),
    }
}

fn empty_candidate_gap(gap_kind: &str, detail: String, live_io_attempted: bool) -> CandidateRun {
    CandidateRun {
        requests_executed: Vec::new(),
        opened_handles: Vec::new(),
        closed_handles: Vec::new(),
        ownership_violations: Vec::new(),
        inconclusive_gap: Some((gap_kind.to_owned(), detail)),
        live_io_attempted,
        validation_probe_rejected: None,
    }
}

/// Execute a compiled Slime handler offline against reconstructed `MemDb` + recorded inputs.
/// NEVER feeds expected `TxCommitIntent` writes or `ResponseSent` bytes back as answers!
pub(crate) fn execute_candidate_offline(
    mir: &MirModule,
    archive: &RequestArchive,
    contract: Option<&ProofContract>,
) -> CandidateRun {
    let handler_name = if !archive.header.handler_fn.is_empty()
        && mir.func_by_name(&archive.header.handler_fn).is_some()
    {
        archive.header.handler_fn.as_str()
    } else if mir.func_by_name("handle_request").is_some() {
        "handle_request"
    } else {
        return empty_candidate_gap(
            "missing_input",
            format!("candidate missing handler function `{}`", archive.header.handler_fn),
            false,
        );
    };

    let Some(func) = mir.func_by_name(handler_name) else {
        return empty_candidate_gap("missing_input", "handler function missing".into(), false);
    };
    if func.param_count != 8 {
        // Unsupported ABI signature for automatic request replay; never fabricate answers.
        return empty_candidate_gap(
            "unsupported_effect",
            format!("handler `{handler_name}` takes {} args (expected 8-arg offline service ABI)", func.param_count),
            false,
        );
    }

    let prestate = match archive.initial_prestate_tables() {
        Ok(p) => p,
        Err(e) => return empty_candidate_gap("missing_input", e, false),
    };

    // Reconstruct ONLY starting prestate values (NEVER future committed writes or expected responses!).
    let init_db = MemDb::from_prestate(prestate);
    let mut stock = init_db.get_i64("inventory", "101", "stock").unwrap_or(10);
    let mut reserved = init_db.get_i64("inventory", "101", "reserved").unwrap_or(0);
    let mut ledger = init_db.get_i64("ledger", "main", "cents").unwrap_or(0);
    let mut receipts = init_db.row_count("receipts") as i64;
    let mut first_receipt_stock: BTreeMap<String, i64> = BTreeMap::new();

    // Collect recorded external inputs (clocks + reads) strictly in original order.
    let mut clocks = Vec::new();
    let mut reads = Vec::new();
    for ev in &archive.events {
        if ev.kind == RunEventKind::CapCall {
            let cap = ev.payload.get("cap").and_then(Json::as_str).unwrap_or("");
            let method = ev.payload.get("method").and_then(Json::as_str).unwrap_or("");
            if cap == "Clock" {
                if let Some(ns) = ev.monotonic_ns.or_else(|| ev.payload.get("value_ns").and_then(Json::as_u64)) {
                    clocks.push(ns);
                }
            } else {
                let redacted = ev.payload.get("redacted").and_then(Json::as_bool).unwrap_or(false);
                let key = ev.payload.get("key").and_then(Json::as_str).unwrap_or("").to_owned();
                let val_i64 = ev.payload.get("value_i64").and_then(Json::as_i64).unwrap_or(0);
                reads.push(RecordedRead {
                    cap: cap.to_owned(),
                    method: method.to_owned(),
                    key,
                    value: Value::I64(val_i64),
                    redacted,
                });
            }
        }
    }

    let mut caps = OfflineReplayCaps::new(init_db, reads, clocks);
    let mut requests_executed = Vec::new();
    let mut opened_handles = Vec::new();
    let mut closed_handles = Vec::new();
    let mut ownership_violations = Vec::new();
    let mut next_slot = 1u32;
    let redacted_header_set: Vec<String> = archive
        .header
        .redacted_fields
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    // Collect sanitized RequestStart inputs in admitted order.
    for ev in &archive.events {
        if ev.kind != RunEventKind::RequestStart {
            continue;
        }
        let body = ev.payload.get("body");
        let Some(body_obj) = body.and_then(Json::as_obj) else {
            return CandidateRun {
                requests_executed,
                opened_handles,
                closed_handles,
                ownership_violations,
                inconclusive_gap: Some((
                    "missing_input".into(),
                    format!("request `{}` missing sanitized body", ev.request_id),
                )),
                live_io_attempted: false,
                validation_probe_rejected: None,
            };
        };
        if body_obj.get("drop_request").and_then(Json::as_bool) == Some(true) {
            continue;
        }
        let qty = match body_obj.get("qty") {
            Some(Json::Str(s)) if s == "<REDACTED>" => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        "redaction_gap".into(),
                        format!("redacted field `qty` required by request `{}`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
            Some(Json::Int(n)) => *n,
            Some(Json::Uint(n)) => match i64::try_from(*n) {
                Ok(v) => v,
                Err(_) => {
                    return CandidateRun {
                        requests_executed,
                        opened_handles,
                        closed_handles,
                        ownership_violations,
                        inconclusive_gap: Some((
                            "missing_input".into(),
                            format!("request `{}` `qty` overflows i64", ev.request_id),
                        )),
                        live_io_attempted: false,
                        validation_probe_rejected: None,
                    };
                }
            },
            Some(_) => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        "missing_input".into(),
                        format!("request `{}` has invalid non-integer `qty`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
            None => {
                let kind = if redacted_header_set.iter().any(|f| f == "qty") {
                    "redaction_gap"
                } else {
                    "missing_input"
                };
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        kind.into(),
                        format!("request `{}` missing `qty`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
        };
        let unit_cents = match body_obj.get("unit_cents") {
            Some(Json::Str(s)) if s == "<REDACTED>" => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        "redaction_gap".into(),
                        format!("redacted field `unit_cents` required by request `{}`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
            Some(Json::Int(n)) => *n,
            Some(Json::Uint(n)) => match i64::try_from(*n) {
                Ok(v) => v,
                Err(_) => {
                    return CandidateRun {
                        requests_executed,
                        opened_handles,
                        closed_handles,
                        ownership_violations,
                        inconclusive_gap: Some((
                            "missing_input".into(),
                            format!("request `{}` `unit_cents` overflows i64", ev.request_id),
                        )),
                        live_io_attempted: false,
                        validation_probe_rejected: None,
                    };
                }
            },
            Some(_) => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        "missing_input".into(),
                        format!("request `{}` has invalid non-integer `unit_cents`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
            None => {
                let kind = if redacted_header_set.iter().any(|f| f == "unit_cents") {
                    "redaction_gap"
                } else {
                    "missing_input"
                };
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        kind.into(),
                        format!("request `{}` missing `unit_cents`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
        };
        let is_retry = match body_obj.get("is_retry") {
            Some(Json::Str(s)) if s == "<REDACTED>" => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        "redaction_gap".into(),
                        format!("redacted field `is_retry` required by request `{}`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
            Some(Json::Bool(b)) => i64::from(*b),
            Some(Json::Int(0)) => 0,
            Some(Json::Int(1)) => 1,
            Some(_) => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        "missing_input".into(),
                        format!("request `{}` has invalid non-boolean `is_retry`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
            None if redacted_header_set.iter().any(|f| f == "is_retry") => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        "redaction_gap".into(),
                        format!("redacted field `is_retry` required by request `{}`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
            None => 0,
        };
        let order_key = match body_obj.get("order_key") {
            Some(Json::Str(s)) if s == "<REDACTED>" => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        "redaction_gap".into(),
                        format!("redacted field `order_key` required by request `{}`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
            Some(Json::Str(s)) => s.clone(),
            Some(_) => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        "missing_input".into(),
                        format!("request `{}` has invalid `order_key`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
            None if redacted_header_set.iter().any(|f| f == "order_key") => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some((
                        "redaction_gap".into(),
                        format!("redacted field `order_key` required by request `{}`", ev.request_id),
                    )),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
            None => ev.request_id.clone(),
        };
        let saved_first = first_receipt_stock.get(&order_key).copied().unwrap_or(-1);

        let args = vec![
            Value::I64(stock),
            Value::I64(reserved),
            Value::I64(ledger),
            Value::I64(receipts),
            Value::I64(qty),
            Value::I64(unit_cents),
            Value::I64(is_retry),
            Value::I64(saved_first),
        ];

        let mut vm = Vm::new(mir);
        let res = vm.call_by_name_with_caps(handler_name, args, &mut caps, None);
        if let Some(gap) = caps.inconclusive_gap.take() {
            return CandidateRun {
                requests_executed,
                opened_handles,
                closed_handles,
                ownership_violations,
                inconclusive_gap: Some(gap),
                live_io_attempted: caps.live_io_attempts > 0,
                validation_probe_rejected: None,
            };
        }
        let outcome = match res {
            Ok(v) => v,
            Err(VmError::Trap {
                code: TrapCode::MissingCapability,
                message,
                ..
            }) => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some(("unsupported_effect".into(), message)),
                    live_io_attempted: true,
                    validation_probe_rejected: None,
                };
            }
            Err(e) => {
                return CandidateRun {
                    requests_executed,
                    opened_handles,
                    closed_handles,
                    ownership_violations,
                    inconclusive_gap: Some(("missing_input".into(), format!("VM error: {e}"))),
                    live_io_attempted: false,
                    validation_probe_rejected: None,
                };
            }
        };

        let Some(fields) = extract_outcome(mir, &outcome) else {
            return CandidateRun {
                requests_executed,
                opened_handles,
                closed_handles,
                ownership_violations,
                inconclusive_gap: Some((
                    "unsupported_effect".into(),
                    format!("handler `{handler_name}` did not return ServiceOutcome struct"),
                )),
                live_io_attempted: false,
                validation_probe_rejected: None,
            };
        };

        // Optional dropped-request simulation: if candidate explicitly reports status 0 (no-op skip),
        // exclude it from requests_executed so `require_all_requests` catches dropped order B!
        if fields.status == 0 {
            continue;
        }

        // Track logical handle open/close counts strictly (catch negative counts, leaks,
        // double-close, and close-without-open!).
        if fields.handles_opened < 0 || fields.handles_closed < 0 {
            ownership_violations.push(format!(
                "negative_handle_count:{}:opened={}:closed={}",
                ev.request_id, fields.handles_opened, fields.handles_closed
            ));
        }
        let mut req_handles = Vec::new();
        for _ in 0..fields.handles_opened.max(0) {
            if let Some(h) = LogicalHandle::new(1, next_slot) {
                next_slot = next_slot.saturating_add(1);
                opened_handles.push((h, "DbTx".to_owned()));
                req_handles.push(h);
            }
        }
        for i in 0..fields.handles_closed.max(0) as usize {
            if let Some(&h) = req_handles.get(i) {
                closed_handles.push(h);
            } else {
                ownership_violations.push(format!(
                    "close_without_open_or_double_close:{}:opened={}:closed={}",
                    ev.request_id, fields.handles_opened, fields.handles_closed
                ));
            }
        }

        let mut writes = Vec::new();
        if fields.stock != stock || fields.reserved != reserved {
            let mut cols = BTreeMap::new();
            cols.insert("stock".into(), DbCell::I64(fields.stock));
            cols.insert("reserved".into(), DbCell::I64(fields.reserved));
            writes.push(StagedWrite {
                table: "inventory".into(),
                op: "upsert".into(),
                pk: "101".into(),
                version: 1,
                cols,
            });
        }
        if fields.ledger_cents != ledger {
            let mut cols = BTreeMap::new();
            cols.insert("cents".into(), DbCell::I64(fields.ledger_cents));
            writes.push(StagedWrite {
                table: "ledger".into(),
                op: "upsert".into(),
                pk: "main".into(),
                version: 1,
                cols,
            });
        }
        for r in 0..fields.receipts_added.max(0) {
            let mut cols = BTreeMap::new();
            cols.insert("request_id".into(), DbCell::Text(ev.request_id.clone()));
            cols.insert("receipt_stock".into(), DbCell::I64(fields.receipt_stock));
            writes.push(StagedWrite {
                table: "receipts".into(),
                op: "insert".into(),
                pk: format!("{}_{r}", ev.request_id),
                version: 1,
                cols,
            });
        }
        for d in 0..fields.debits_added.max(0) {
            let mut cols = BTreeMap::new();
            cols.insert("request_id".into(), DbCell::Text(ev.request_id.clone()));
            cols.insert("cents".into(), DbCell::I64(fields.debit_cents));
            writes.push(StagedWrite {
                table: "debits".into(),
                op: "insert".into(),
                pk: format!("{}_{d}", ev.request_id),
                version: 1,
                cols,
            });
        }

        if is_retry == 0 && fields.status == 201 {
            first_receipt_stock
                .entry(order_key)
                .or_insert(fields.receipt_stock);
        }
        stock = fields.stock;
        reserved = fields.reserved;
        ledger = fields.ledger_cents;
        receipts += fields.receipts_added;

        let span = Some(slime_replay::SpanRef {
            file: archive.header.source_sha256.chars().take(12).collect::<String>() + ".slime",
            line: func.span.start.max(1),
            col: 1,
            func: handler_name.to_owned(),
        });

        requests_executed.push(RequestExecution {
            request_id: ev.request_id.clone(),
            response_status: fields.status,
            response_body: format!(
                "{{\"status\":{},\"stock\":{},\"request_id\":\"{}\"}}",
                fields.status, fields.receipt_stock, ev.request_id
            ),
            writes,
            span,
            callers: vec!["main".to_owned(), handler_name.to_owned()],
            committed: fields.status < 400,
        });
    }

    // Also include leaked handles from OfflineReplayCaps if MIR invoked Db.open/begin_tx directly.
    for (h, k) in caps.leaked_handles() {
        opened_handles.push((h, k));
    }

    // Run independent validation/oversell probe when requested by contract.
    let validation_probe_rejected = if contract.is_some_and(|c| c.check_validation_probe) {
        let mut vm = Vm::new(mir);
        let probe_args = vec![
            Value::I64(stock),
            Value::I64(reserved),
            Value::I64(ledger),
            Value::I64(receipts),
            Value::I64(9999),
            Value::I64(1500),
            Value::I64(0),
            Value::I64(-1),
        ];
        match vm.call_by_name_with_caps(handler_name, probe_args, &mut caps, None) {
            Ok(v) => extract_outcome(mir, &v).map(|o| o.status >= 400),
            Err(_) => Some(true),
        }
    } else {
        None
    };

    CandidateRun {
        requests_executed,
        opened_handles,
        closed_handles,
        ownership_violations,
        inconclusive_gap: None,
        live_io_attempted: false,
        validation_probe_rejected,
    }
}

struct OutcomeFields {
    status: i64,
    stock: i64,
    reserved: i64,
    ledger_cents: i64,
    debit_cents: i64,
    receipts_added: i64,
    debits_added: i64,
    receipt_stock: i64,
    handles_opened: i64,
    handles_closed: i64,
}

fn extract_outcome(mir: &MirModule, val: &Value) -> Option<OutcomeFields> {
    let Value::Struct { id, fields } = val else {
        return None;
    };
    let def = mir.structs.get(id.index())?;
    let get = |name: &str| -> Option<i64> {
        let idx = def.fields.iter().position(|f| f.name == name)?;
        match fields.get(idx)? {
            Value::I64(n) => Some(*n),
            Value::I32(n) => Some(i64::from(*n)),
            _ => None,
        }
    };
    Some(OutcomeFields {
        status: get("status")?,
        stock: get("stock")?,
        reserved: get("reserved")?,
        ledger_cents: get("ledger_cents")?,
        debit_cents: get("debit_cents")?,
        receipts_added: get("receipts_added")?,
        debits_added: get("debits_added")?,
        receipt_stock: get("receipt_stock")?,
        handles_opened: get("handles_opened")?,
        handles_closed: get("handles_closed")?,
    })
}

/// Recording mode and output paths shared by success and failure paths.
pub(crate) struct ServiceRecording<'a> {
    pub(crate) mode: RecordMode,
    pub(crate) policy_path: Option<&'a str>,
    pub(crate) out_path: Option<&'a str>,
}

/// Record a `SLMRUN02` archive from `slime run <pkg> --record failed|all --record-policy ... --record-out ...`.
/// Returns `Ok(None)` when recording is `Off` (zero events, zero files).
pub(crate) fn record_service_run_if_enabled(
    ServiceRecording { mode, policy_path, out_path }: ServiceRecording<'_>,
    target_path: &str,
    handler_name: &str,
    mir: &MirModule,
    source_bytes: &[u8],
    failed: bool,
) -> Result<Option<String>, String> {
    if mode == RecordMode::Off {
        return Ok(None);
    }
    if mode == RecordMode::Failed && !failed {
        return Ok(None);
    }
    if !is_service_abi(mir, handler_name) {
        return Err(format!(
            "E_INCONCLUSIVE_UNSUPPORTED_EFFECT: `--record {}` requires the 8-arg `ServiceOutcome` handler ABI (target `{handler_name}` does not implement it); use `--save-run <path>` for SLMRUN01 VM traces",
            mode.as_str()
        ));
    }
    let mut policy = match policy_path {
        Some(p) => {
            let txt = fs::read_to_string(p)
                .map_err(|e| format!("failed to read --record-policy `{p}`: {e}"))?;
            RecordPolicy::parse_toml(&txt)?
        }
        None => RecordPolicy::default(),
    };
    policy.mode = mode;

    let mut header = RequestHeader {
        compiler_version: env!("CARGO_PKG_VERSION").to_owned(),
        source_sha256: slime_pkg::encode_hex(&sha256(source_bytes)),
        package_sha256: slime_pkg::encode_hex(&sha256(source_bytes)),
        build_options: "dev".to_owned(),
        capability_grants: Vec::new(),
        schema_id: "service_orders_v1".to_owned(),
        schema_version: 1,
        provider_id: "memory_sqlite_v1".to_owned(),
        abi_version: "0.0.7-v1".to_owned(),
        handler_fn: handler_name.to_owned(),
        ..RequestHeader::default()
    };
    if let Some(p) = policy_path {
        header.readonly_digests.insert(
            p.to_owned(),
            file_sha256_hex(Path::new(p))?,
        );
    }
    let Some(mut rec) = RequestRecorder::new(policy, header) else {
        return Ok(None);
    };

    // Capture reconstructible starting prestate rows/versions.
    let prestate = Json::obj([(
        "tables",
        Json::Arr(vec![
            Json::obj([
                ("table", Json::s("inventory")),
                ("pk_column", Json::s("sku")),
                ("columns", Json::Arr(vec![Json::s("stock"), Json::s("reserved")])),
                (
                    "rows",
                    Json::Arr(vec![Json::obj([
                        ("pk", Json::s("101")),
                        ("version", Json::Uint(1)),
                        (
                            "cols",
                            Json::obj([
                                ("stock", Json::obj([("t", Json::s("i64")), ("v", Json::Int(10))])),
                                ("reserved", Json::obj([("t", Json::s("i64")), ("v", Json::Int(0))])),
                            ]),
                        ),
                    ])]),
                ),
            ]),
            Json::obj([
                ("table", Json::s("ledger")),
                ("pk_column", Json::s("id")),
                ("columns", Json::Arr(vec![Json::s("cents")])),
                (
                    "rows",
                    Json::Arr(vec![Json::obj([
                        ("pk", Json::s("main")),
                        ("version", Json::Uint(1)),
                        (
                            "cols",
                            Json::obj([("cents", Json::obj([("t", Json::s("i64")), ("v", Json::Int(0))]))]),
                        ),
                    ])]),
                ),
            ]),
            Json::obj([
                ("table", Json::s("receipts")),
                ("pk_column", Json::s("id")),
                ("columns", Json::Arr(vec![Json::s("request_id"), Json::s("receipt_stock")])),
                ("rows", Json::Arr(Vec::new())),
            ]),
            Json::obj([
                ("table", Json::s("debits")),
                ("pk_column", Json::s("id")),
                ("columns", Json::Arr(vec![Json::s("request_id"), Json::s("cents")])),
                ("rows", Json::Arr(Vec::new())),
            ]),
        ]),
    )]);
    rec.push_event(
        RunEventKind::TxPrestate,
        0,
        "",
        None,
        Some(1_000_000),
        None,
        Vec::new(),
        prestate,
    );

    // Run canonical sample order sequence through the verified 8-arg `ServiceOutcome` handler.
    {
        let mut stock = 10i64;
        let mut reserved = 0i64;
        let mut ledger = 0i64;
        let mut receipts = 0i64;
        let mut first_stock = -1i64;
        let reqs = [
            ("A", 3i64, 1500i64, false, "A"),
            ("B", 2i64, 1500i64, false, "B"),
            ("A_retry", 3i64, 1500i64, true, "A"),
        ];
        for (idx, (rid, qty, unit, is_retry, order_key)) in reqs.iter().enumerate() {
            let raw_req = format!("POST /orders HTTP/1.1\r\nX-Request-Id: {rid}\r\n\r\n{{\"sku\":101,\"qty\":{qty},\"unit_cents\":{unit},\"is_retry\":{is_retry}}}");
            let body = Json::obj([
                ("request_id", Json::s(*rid)),
                ("order_key", Json::s(*order_key)),
                ("sku", Json::Int(101)),
                ("qty", Json::Int(*qty)),
                ("unit_cents", Json::Int(*unit)),
                ("is_retry", Json::Bool(*is_retry)),
            ]);
            rec.record_request_start(
                rid,
                (idx + 1) as u64,
                "POST",
                "/orders",
                raw_req.as_bytes(),
                Some(&body),
                2_000_000_000 + idx as u64 * 1_000_000,
            );
            let h = LogicalHandle::new(1, (idx + 1) as u32);
            rec.push_event(
                RunEventKind::HandleOpen,
                0,
                rid,
                h,
                Some(2_000_000_000 + idx as u64 * 1_000_000),
                None,
                vec!["main".into(), handler_name.into()],
                Json::obj([("handle_kind", Json::s("DbTx"))]),
            );
            let mut vm = Vm::new(mir);
            let res = vm.call_by_name(
                handler_name,
                vec![
                    Value::I64(stock),
                    Value::I64(reserved),
                    Value::I64(ledger),
                    Value::I64(receipts),
                    Value::I64(*qty),
                    Value::I64(*unit),
                    Value::I64(i64::from(*is_retry)),
                    Value::I64(if *is_retry { first_stock } else { -1 }),
                ],
            );
            if let Ok(v) = res {
                if let Some(out) = extract_outcome(mir, &v) {
                    if !*is_retry && *rid == "A" {
                        first_stock = out.receipt_stock;
                    }
                    let mut writes = Vec::new();
                    if out.stock != stock || out.reserved != reserved {
                        writes.push(
                            StagedWrite {
                                table: "inventory".into(),
                                op: "upsert".into(),
                                pk: "101".into(),
                                version: 1,
                                cols: BTreeMap::from([
                                    ("stock".into(), DbCell::I64(out.stock)),
                                    ("reserved".into(), DbCell::I64(out.reserved)),
                                ]),
                            }
                            .to_json(),
                        );
                    }
                    if out.ledger_cents != ledger {
                        writes.push(
                            StagedWrite {
                                table: "ledger".into(),
                                op: "upsert".into(),
                                pk: "main".into(),
                                version: 1,
                                cols: BTreeMap::from([("cents".into(), DbCell::I64(out.ledger_cents))]),
                            }
                            .to_json(),
                        );
                    }
                    for r in 0..out.receipts_added.max(0) {
                        writes.push(
                            StagedWrite {
                                table: "receipts".into(),
                                op: "insert".into(),
                                pk: format!("{rid}_{r}"),
                                version: 1,
                                cols: BTreeMap::from([
                                    ("request_id".into(), DbCell::Text((*rid).to_owned())),
                                    ("receipt_stock".into(), DbCell::I64(out.receipt_stock)),
                                ]),
                            }
                            .to_json(),
                        );
                    }
                    for d in 0..out.debits_added.max(0) {
                        writes.push(
                            StagedWrite {
                                table: "debits".into(),
                                op: "insert".into(),
                                pk: format!("{rid}_{d}"),
                                version: 1,
                                cols: BTreeMap::from([
                                    ("request_id".into(), DbCell::Text((*rid).to_owned())),
                                    ("cents".into(), DbCell::I64(out.debit_cents)),
                                ]),
                            }
                            .to_json(),
                        );
                    }
                    let committed = out.status < 400;
                    let tx_outcome = if committed { "committed" } else { "rolled_back" };
                    rec.push_event(
                        RunEventKind::TxCommitIntent,
                        0,
                        rid,
                        h,
                        Some(2_000_500_000 + idx as u64 * 1_000_000),
                        None,
                        vec!["main".into(), handler_name.into()],
                        Json::obj([("writes", Json::Arr(if committed { writes } else { Vec::new() }))]),
                    );
                    rec.push_event(
                        RunEventKind::TxOutcome,
                        0,
                        rid,
                        h,
                        Some(2_000_800_000 + idx as u64 * 1_000_000),
                        None,
                        vec!["main".into(), handler_name.into()],
                        Json::obj([("outcome", Json::s(tx_outcome))]),
                    );
                    rec.push_event(
                        RunEventKind::ResponseSent,
                        0,
                        rid,
                        h,
                        Some(2_000_900_000 + idx as u64 * 1_000_000),
                        None,
                        vec!["main".into(), handler_name.into()],
                        Json::obj([
                            ("status", Json::Int(out.status)),
                            (
                                "body",
                                Json::s(format!(
                                    "{{\"status\":{},\"stock\":{},\"request_id\":\"{rid}\"}}",
                                    out.status, out.receipt_stock
                                )),
                            ),
                        ]),
                    );
                    if out.handles_closed >= out.handles_opened {
                        rec.push_event(
                            RunEventKind::HandleClose,
                            0,
                            rid,
                            h,
                            Some(2_000_950_000 + idx as u64 * 1_000_000),
                            None,
                            vec!["main".into(), handler_name.into()],
                            Json::obj([("handle_kind", Json::s("DbTx"))]),
                        );
                    }
                    if committed {
                        stock = out.stock;
                        reserved = out.reserved;
                        ledger = out.ledger_cents;
                        receipts += out.receipts_added;
                    }
                }
            }
        }
    }

    let archive = rec.finish();
    let encoded = archive.encode()?;
    let dest = out_path
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let stem = Path::new(target_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("run");
            PathBuf::from(format!(".slime/runs/{stem}_{}.slimerun", std::process::id()))
        });
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    fs::write(&dest, encoded).map_err(|e| format!("failed to write `{}`: {e}", dest.display()))?;
    Ok(Some(dest.display().to_string()))
}

/// Shared `slime rewind` implementation for both CLI and MCP.
pub(crate) fn rewind_render(
    path: &str,
    request: Option<&str>,
    at: Option<&str>,
    step_back: usize,
    json: bool,
) -> Result<(i32, String), String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
    let recording = if path.ends_with(".slimecase") {
        crate::portable_case::decode(&bytes)?.0
    } else {
        bytes.as_slice()
    };
    if recording.starts_with(SLMRNG01_MAGIC) {
        let rec = recover_ring(recording)?;
        let archive = rec.to_request_archive();
        let mut report = rewind_archive(&archive, path, request, at, step_back);
        report.confidence_scope = Json::obj([
            ("format", Json::s("SLMRNG01")),
            ("live_io", Json::Bool(false)),
            ("events", Json::Uint(rec.events.len() as u64)),
            ("corrupt_tail_bytes", Json::Uint(rec.corrupt_tail_bytes)),
            ("recovered_header_slot", Json::Uint(u64::from(rec.recovered_header_slot))),
            ("crash_dump", Json::Bool((rec.header.flags & RING_FLAG_CRASH_DUMP) != 0)),
        ]);
        return Ok((
            report.exit_code,
            if json { report.to_json_string() } else { report.render_human() },
        ));
    }
    if !RequestArchive::is_slimerun02(recording) {
        // Backward-compatible read-only rewind over v0.0.6 SLMRUN01 archives.
        let (archive, session, meta) = super::load_slimerun_session(path)?;
        let total = session.ops.len();
        let target_idx = match at {
            None | Some("crash") | Some("end") | Some("commit") => total.saturating_sub(1),
            Some("start") => 0,
            Some(raw) => raw
                .parse::<usize>()
                .map_err(|_| format!("invalid `--at` `{raw}`"))?
                .min(total.saturating_sub(1)),
        }
        .saturating_sub(step_back);
        let op_summary = session
            .ops
            .get(target_idx)
            .map(|o| format!("{o:?}"))
            .unwrap_or_default();
        let report = DiagnosisReport {
            schema_version: 1,
            command: "rewind".into(),
            verdict: "ok".into(),
            error_code: "OK".into(),
            exit_code: 0,
            request_id: request.map(str::to_owned),
            span: None,
            callers: Vec::new(),
            first_wrong_effect: None,
            expected: None,
            actual: Some(Json::s(op_summary)),
            ownership: Json::obj([("opened", Json::Uint(0)), ("closed", Json::Uint(0)), ("leaked", Json::Arr(Vec::new())), ("complete", Json::Bool(true))]),
            missing_evidence: Vec::new(),
            confidence_scope: Json::obj([
                ("format", Json::s("SLMRUN01")),
                ("coverage", Json::s(meta.as_ref().map_or("unavailable", |m| m.coverage.as_str()))),
                ("live_io", Json::Bool(false)),
                ("events", Json::Uint(archive.events.len() as u64)),
            ]),
            next_command: format!("slime open {path} --json"),
            detail: format!("rewound SLMRUN01 archive to index {target_idx}/{total}"),
            diff_preview: None,
            emitted_test: None,
            extra_fields: BTreeMap::from([("step_back".into(), Json::Uint(step_back as u64))]),
        };
        return Ok((
            report.exit_code,
            if json { report.to_json_string() } else { report.render_human() },
        ));
    }
    let archive = match RequestArchive::decode(recording) {
        Ok(a) => a,
        Err(e) if e.contains("format_version") || e.contains("schema") => {
            let r = unknown_schema_report("rewind", path, e);
            return Ok((
                r.exit_code,
                if json { r.to_json_string() } else { r.render_human() },
            ));
        }
        Err(e) => return Err(e),
    };
    let report = rewind_archive(&archive, path, request, at, step_back);
    Ok((
        report.exit_code,
        if json {
            report.to_json_string()
        } else {
            report.render_human()
        },
    ))
}

/// Shared `slime prove` implementation for v0.0.7 `SLMRUN02` archives (CLI + MCP).
#[allow(clippy::too_many_arguments)]
pub(crate) fn prove_v007_render(
    archive_path: &str,
    candidate_path: &str,
    expect_opt: Option<&str>,
    emit_test_opt: Option<&str>,
    json: bool,
) -> Result<(i32, String), String> {
    let bytes = fs::read(archive_path)
        .map_err(|e| format!("failed to read `{archive_path}`: {e}"))?;
    let (run, embedded, bundle_max_opens) = if archive_path.ends_with(".slimecase") {
        if expect_opt.is_some() || emit_test_opt.is_some() {
            return Err("a retained case already contains its contract".into());
        }
        let (run, text, max_opens) = crate::portable_case::decode_any(&bytes)?;
        (run, Some(text), max_opens)
    } else {
        (bytes.as_slice(), None, None)
    };
    let Some(max_opens) = bundle_max_opens else {
        return prove_recording_render(
            archive_path,
            candidate_path,
            run,
            embedded,
            expect_opt,
            emit_test_opt,
            json,
        );
    };
    // Always evaluate structured JSON internally so `max_opens` is enforced
    // identically whether or not the caller passed `--json`.
    let (mut code, raw_json) = prove_recording_render(
        archive_path,
        candidate_path,
        run,
        embedded,
        expect_opt,
        emit_test_opt,
        true,
    )?;
    let mut report = slime_replay::mini_json::parse(&raw_json)
        .map_err(|e| format!("failed to parse proof output JSON for bundle budget check: {e}"))?;
    let own_complete = report
        .get("ownership")
        .and_then(|o| o.get("complete"))
        .and_then(Json::as_bool)
        == Some(true);
    let opened = report
        .get("ownership")
        .and_then(|o| o.get("opened"))
        .and_then(Json::as_u64);
    let is_inconclusive = code == 4
        || report.get("verdict").and_then(Json::as_str) == Some("inconclusive");
    let is_fail = code == 1 || report.get("verdict").and_then(Json::as_str) == Some("fail");
    if !is_inconclusive
        && !is_fail
        && own_complete
        && opened.is_some_and(|n| n > max_opens)
    {
        code = 1;
        if let Json::Obj(map) = &mut report {
            map.insert("verdict".into(), Json::s("fail"));
            map.insert("error_code".into(), Json::s("E_HANDLE_BUDGET"));
            map.insert("exit_code".into(), Json::Int(1));
            map.insert("expected".into(), Json::Uint(max_opens));
            map.insert("actual".into(), Json::Uint(opened.unwrap_or(0)));
            map.insert(
                "detail".into(),
                Json::s(format!(
                    "handle opens {} exceeded bundle budget {max_opens}",
                    opened.unwrap_or(0)
                )),
            );
        }
    }
    let out = if json {
        report.to_compact()
    } else {
        let verdict = report
            .get("verdict")
            .and_then(Json::as_str)
            .unwrap_or("inconclusive")
            .to_ascii_uppercase();
        let error_code = report
            .get("error_code")
            .and_then(Json::as_str)
            .unwrap_or("E_INCONCLUSIVE_MISSING_INPUT");
        let detail = report
            .get("detail")
            .and_then(Json::as_str)
            .unwrap_or("see --json");
        let actual = opened.map_or_else(|| "unknown".to_string(), |v| v.to_string());
        format!("{verdict} [{error_code}] (exit {code}): {detail}\nHandle opens: {actual} (limit {max_opens})")
    };
    Ok((code, out))
}

pub(crate) fn prove_recording_render(
    archive_path: &str,
    candidate_path: &str,
    run: &[u8],
    embedded: Option<&str>,
    expect_opt: Option<&str>,
    emit_test_opt: Option<&str>,
    json: bool,
) -> Result<(i32, String), String> {
    let archive = if run.starts_with(SLMRNG01_MAGIC) {
        recover_ring(run)?.to_request_archive()
    } else {
        match RequestArchive::decode(run) {
            Ok(a) => a,
            Err(e) if e.contains("format_version") || e.contains("schema") => {
                let r = unknown_schema_report("prove", archive_path, e);
                return Ok((
                    r.exit_code,
                    if json { r.to_json_string() } else { r.render_human() },
                ));
            }
            Err(e) => return Err(e),
        }
    };

    // Snapshot all read-only evidence files BEFORE loading contract or running candidate checks.
    let mut protected_inputs = vec![archive_path];
    if let Some(exp) = expect_opt {
        if Path::new(exp).is_file() {
            protected_inputs.push(exp);
        }
    }
    let mut ro_before = snapshot_readonly(&protected_inputs)?;

    // Reject `--emit-test` when no independent contract is supplied (never silently skip).
    if emit_test_opt.is_some() && expect_opt.is_none() {
        let r = DiagnosisReport {
            schema_version: 3,
            command: "prove".into(),
            verdict: "inconclusive".into(),
            error_code: "E_INCONCLUSIVE_MISSING_INPUT".into(),
            exit_code: EXIT_INCONCLUSIVE,
            request_id: None,
            span: None,
            callers: Vec::new(),
            first_wrong_effect: None,
            expected: None,
            actual: None,
            ownership: Json::obj([
                ("opened", Json::Uint(0)),
                ("closed", Json::Uint(0)),
                ("leaked", Json::Arr(Vec::new())),
                ("violations", Json::Arr(Vec::new())),
                ("complete", Json::Bool(false)),
            ]),
            missing_evidence: vec!["missing_expected_contract_for_emit_test".into()],
            confidence_scope: Json::obj([("live_io", Json::Bool(false))]),
            next_command: format!(
                "slime prove {archive_path} --candidate {candidate_path} --expect <order.contract> --emit-test <path> --json"
            ),
            detail: "`--emit-test` requires `--expect <contract>` so generated assertions are anchored to an independent contract".into(),
            diff_preview: None,
            emitted_test: None,
            extra_fields: BTreeMap::new(),
        };
        return Ok((
            r.exit_code,
            if json { r.to_json_string() } else { r.render_human() },
        ));
    }

    // Load optional independent contract (`.contract` TOML) before checking protected emit paths
    // so `contract.readonly_digests` fixtures are also protected against overwrite/tampering!
    let contract = match expect_opt {
        None if embedded.is_some() => embedded.map(ProofContract::parse_toml).transpose()?,
        Some(p) if Path::new(p).is_file() => {
            let txt = fs::read_to_string(p)
                .map_err(|e| format!("failed to read contract `{p}`: {e}"))?;
            Some(ProofContract::parse_toml(&txt)?)
        }
        Some(raw) => {
            // Non-file `--expect` on SLMRUN02 cannot validate structured state -> inconclusive.
            let r = DiagnosisReport {
                schema_version: 3,
                command: "prove".into(),
                verdict: "inconclusive".into(),
                error_code: "E_INCONCLUSIVE_UNKNOWN_SCHEMA".into(),
                exit_code: EXIT_INCONCLUSIVE,
                request_id: None,
                span: None,
                callers: Vec::new(),
                first_wrong_effect: None,
                expected: Some(Json::s(raw)),
                actual: None,
                ownership: Json::obj([("opened", Json::Uint(0)), ("closed", Json::Uint(0)), ("leaked", Json::Arr(Vec::new())), ("violations", Json::Arr(Vec::new())), ("complete", Json::Bool(false))]),
                missing_evidence: vec![format!("contract_file_not_found:{raw}")],
                confidence_scope: Json::obj([("live_io", Json::Bool(false))]),
                next_command: format!("slime prove {archive_path} --candidate {candidate_path} --expect <order.contract> --json"),
                detail: format!("SLMRUN02 proof requires a readable `.contract` file; `{raw}` not found"),
                diff_preview: None,
                emitted_test: None,
                extra_fields: BTreeMap::new(),
            };
            return Ok((
                r.exit_code,
                if json { r.to_json_string() } else { r.render_human() },
            ));
        }
        None => None,
    };

    let mut protected_extra = Vec::new();
    if let Some(c) = &contract {
        for p in c.readonly_digests.keys() {
            let canon = canonical_path_string(p);
            if Path::new(&canon).is_file() {
                ro_before.insert(canon.clone(), file_sha256_hex(Path::new(&canon))?);
            }
            protected_extra.push(canon);
        }
    }

    if let Some(emit_p) = emit_test_opt {
        if let Err(msg) = check_emit_path_allowed(emit_p, &ro_before, &protected_extra) {
            let mut r = DiagnosisReport {
                schema_version: 3,
                command: "prove".into(),
                verdict: "fail".into(),
                error_code: "E_REFUSED_CONTRACT_MUTATION".into(),
                exit_code: EXIT_FAIL,
                request_id: None,
                span: None,
                callers: Vec::new(),
                first_wrong_effect: None,
                expected: None,
                actual: None,
                ownership: Json::obj([("opened", Json::Uint(0)), ("closed", Json::Uint(0)), ("leaked", Json::Arr(Vec::new())), ("violations", Json::Arr(Vec::new())), ("complete", Json::Bool(false))]),
                missing_evidence: Vec::new(),
                confidence_scope: Json::obj([("live_io", Json::Bool(false))]),
                next_command: format!("slime prove {archive_path} --candidate {candidate_path} --json"),
                detail: msg,
                diff_preview: None,
                emitted_test: None,
                extra_fields: BTreeMap::new(),
            };
            r.extra_fields.insert("refused".into(), Json::Bool(true));
            return Ok((
                r.exit_code,
                if json { r.to_json_string() } else { r.render_human() },
            ));
        }
    }

    // Verify any read-only fixture digests declared inside the contract.
    if let Some(c) = &contract {
        for (p, want_hex) in &c.readonly_digests {
            let got = file_sha256_hex(Path::new(p))?;
            if !got.eq_ignore_ascii_case(want_hex) {
                let r = DiagnosisReport {
                    schema_version: 3,
                    command: "prove".into(),
                    verdict: "fail".into(),
                    error_code: "E_TAMPER_DETECTED".into(),
                    exit_code: EXIT_FAIL,
                    request_id: None,
                    span: None,
                    callers: Vec::new(),
                    first_wrong_effect: None,
                    expected: Some(Json::s(want_hex)),
                    actual: Some(Json::s(got)),
                    ownership: Json::obj([("opened", Json::Uint(0)), ("closed", Json::Uint(0)), ("leaked", Json::Arr(Vec::new())), ("complete", Json::Bool(false))]),
                    missing_evidence: Vec::new(),
                    confidence_scope: Json::obj([("live_io", Json::Bool(false))]),
                    next_command: "restore baseline/fixture files and rerun".into(),
                    detail: format!("read-only digest mismatch for `{p}`"),
                    diff_preview: None,
                    emitted_test: None,
                    extra_fields: BTreeMap::new(),
                };
                return Ok((
                    r.exit_code,
                    if json { r.to_json_string() } else { r.render_human() },
                ));
            }
        }
    }

    // Dispatch real native HTTP+SQLite recordings (`native_http_sql_v1`) to isolated
    // loopback+SQLite replay against the real compiled native candidate server.
    if archive.header.schema_id == "native_http_sql_v1" {
        return prove_native_http_sql(
            &archive,
            archive_path,
            candidate_path,
            contract.as_ref(),
            emit_test_opt,
            &ro_before,
            json,
        );
    }

    // Compile candidate and execute strictly offline in `slime-vm`.
    let (cand_mir, cand_sha) = match load_module(candidate_path) {
        Ok(x) => x,
        Err(e) => {
            let r = DiagnosisReport {
                schema_version: 3,
                command: "prove".into(),
                verdict: "inconclusive".into(),
                error_code: "E_INCONCLUSIVE_MISSING_INPUT".into(),
                exit_code: EXIT_INCONCLUSIVE,
                request_id: None,
                span: None,
                callers: Vec::new(),
                first_wrong_effect: None,
                expected: None,
                actual: None,
                ownership: Json::obj([("opened", Json::Uint(0)), ("closed", Json::Uint(0)), ("leaked", Json::Arr(Vec::new())), ("complete", Json::Bool(false))]),
                missing_evidence: vec!["candidate_compile_error".into()],
                confidence_scope: Json::obj([("live_io", Json::Bool(false))]),
                next_command: format!("slime check {candidate_path} --offline"),
                detail: format!("candidate failed to compile: {e}"),
                diff_preview: None,
                emitted_test: None,
                extra_fields: BTreeMap::new(),
            };
            return Ok((
                r.exit_code,
                if json { r.to_json_string() } else { r.render_human() },
            ));
        }
    };

    let cand_run = execute_candidate_offline(&cand_mir, &archive, contract.as_ref());
    let mut report = judge_request_proof(&archive, archive_path, &cand_run, contract.as_ref());
    if embedded.is_some() {
        report.next_command = format!("slime test {archive_path} --offline --candidate {candidate_path} --json");
    }
    report
        .extra_fields
        .insert("candidate_sha256".into(), Json::s(cand_sha));

    // Verify zero tampering of read-only inputs AFTER execution.
    verify_readonly(&ro_before)?;

    // Optional causal-dependency-preserving regression test emission (never emit on `inconclusive`).
    if let (Some(emit_p), Some(c)) = (emit_test_opt, contract.as_ref()) {
        if report.verdict != "inconclusive" {
            let minimized = preserve_contract_causal_requests(&archive, c);
            let handler_name = if cand_mir.func_by_name(&archive.header.handler_fn).is_some() {
                archive.header.handler_fn.as_str()
            } else {
                "handle_request"
            };
            let test_name = Path::new(emit_p)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("repro_regression");
            match emit_offline_regression_test(test_name, handler_name, &minimized, c, emit_p) {
                Ok((test_src, diff)) => {
                    let dest = Path::new(emit_p);
                    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
                        fs::create_dir_all(parent)
                            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
                    }
                    fs::write(dest, test_src.as_bytes())
                        .map_err(|e| format!("failed to write emitted test `{emit_p}`: {e}"))?;
                    report.diff_preview = Some(diff);
                    report.emitted_test = Some(emit_p.to_owned());
                }
                Err(e) => {
                    report.missing_evidence.push(format!("emit_test_skipped:{e}"));
                }
            }
        }
    }

    Ok((
        report.exit_code,
        if json {
            report.to_json_string()
        } else {
            report.render_human()
        },
    ))
}

struct ChildGuard(std::process::Child);

impl ChildGuard {
    fn stop_gracefully(&mut self) {
        if self.0.try_wait().ok().flatten().is_some() {
            return;
        }
        #[cfg(unix)]
        {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &self.0.id().to_string()])
                .status();
        }
        #[cfg(not(unix))]
        {
            let _ = self.0.kill();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if self.0.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn sql_escape_literal(cell: &DbCell) -> String {
    match cell {
        DbCell::Null => "NULL".to_owned(),
        DbCell::I64(n) => n.to_string(),
        DbCell::F64(f) => format!("{f}"),
        DbCell::Text(s) => format!("'{}'", s.replace('\'', "''")),
        DbCell::Blob(b) => {
            let mut h = String::with_capacity(b.len() * 2 + 3);
            h.push_str("X'");
            for byte in b {
                use std::fmt::Write as _;
                let _ = write!(h, "{byte:02x}");
            }
            h.push('\'');
            h
        }
    }
}

fn quote_sql_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn build_sqlite_from_prestate(
    db_path: &Path,
    prestate: &[slime_replay::request_run::TablePrestate],
) -> Result<(), String> {
    use std::io::Write as _;
    let mut sql = String::from("PRAGMA journal_mode=WAL;\nPRAGMA synchronous=FULL;\nBEGIN;\n");
    for t in prestate {
        if let Some(ddl) = &t.ddl {
            let stmt = ddl.trim();
            if stmt.starts_with("CREATE TABLE ") && !stmt.starts_with("CREATE TABLE IF NOT EXISTS ") {
                sql.push_str("CREATE TABLE IF NOT EXISTS ");
                sql.push_str(&stmt["CREATE TABLE ".len()..]);
            } else {
                sql.push_str(stmt);
            }
            if !stmt.ends_with(';') {
                sql.push(';');
            }
            sql.push('\n');
        } else if !t.columns.is_empty() {
            let cols = t
                .columns
                .iter()
                .map(|c| quote_sql_ident(c))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!(
                "CREATE TABLE IF NOT EXISTS {} ({cols});\n",
                quote_sql_ident(&t.table)
            ));
        }
        for row in &t.rows {
            if t.columns.is_empty() {
                continue;
            }
            let cols = t
                .columns
                .iter()
                .map(|c| quote_sql_ident(c))
                .collect::<Vec<_>>()
                .join(", ");
            let vals = t
                .columns
                .iter()
                .map(|c| {
                    row.cols
                        .get(c)
                        .map(sql_escape_literal)
                        .unwrap_or_else(|| "NULL".to_owned())
                })
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!(
                "INSERT OR REPLACE INTO {} ({cols}) VALUES ({vals});\n",
                quote_sql_ident(&t.table)
            ));
        }
    }
    sql.push_str("COMMIT;\n");
    let mut child = std::process::Command::new("sqlite3")
        .arg(db_path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn sqlite3 CLI for isolated DB reconstruction: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(sql.as_bytes())
            .map_err(|e| format!("failed to feed prestate SQL to sqlite3: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("sqlite3 wait failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "sqlite3 prestate reconstruction failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

fn read_sqlite_snapshot(db_path: &Path) -> Result<MemDb, String> {
    let list_out = std::process::Command::new("sqlite3")
        .args([
            "-readonly",
            "-json",
            db_path.to_str().ok_or("non-utf8 db path")?,
            "SELECT m.name AS tbl, p.name AS col, p.pk AS pk FROM sqlite_master AS m
             LEFT JOIN pragma_table_info(m.name) AS p
             WHERE m.type='table' AND m.name NOT LIKE 'sqlite_%'
             ORDER BY m.name, p.pk;",
        ])
        .output()
        .map_err(|e| format!("failed to run sqlite3 snapshot: {e}"))?;
    if !list_out.status.success() {
        return Err(format!(
            "sqlite3 table list failed: {}",
            String::from_utf8_lossy(&list_out.stderr)
        ));
    }
    let mut tables = Vec::new();
    let schema = String::from_utf8(list_out.stdout).map_err(|e| e.to_string())?;
    let mut schema_columns = BTreeMap::<String, (Vec<String>, Vec<String>)>::new();
    if !schema.trim().is_empty() {
        let parsed = slime_replay::mini_json::parse(&schema)?;
        for row in parsed.as_arr().ok_or("expected SQLite schema rows")? {
            let table = row.get("tbl").and_then(Json::as_str).ok_or("missing SQLite table name")?;
            let (cols, keys) = schema_columns.entry(table.to_owned()).or_default();
            if let Some(col) = row.get("col").and_then(Json::as_str) {
                cols.push(col.to_owned());
                if row.get("pk").and_then(Json::as_u64).is_some_and(|pk| pk > 0) {
                    keys.push(col.to_owned());
                }
            }
        }
    }
    for (table, (cols_seen, pk_columns)) in schema_columns {
        let tname = table.as_str();
        let q = format!("SELECT * FROM {};", quote_sql_ident(tname));
        let out = std::process::Command::new("sqlite3")
            .args([
                "-readonly",
                "-json",
                db_path.to_str().ok_or("non-utf8 db path")?,
                &q,
            ])
            .output()
            .map_err(|e| format!("sqlite3 query failed for `{tname}`: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "sqlite3 query failed for `{tname}`: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let trimmed = stdout.trim();
        let mut rows = Vec::new();
        if !trimmed.is_empty() {
            let parsed = slime_replay::mini_json::parse(trimmed)
                .map_err(|e| format!("failed to parse sqlite3 -json output for `{tname}`: {e}"))?;
            if let Some(arr) = parsed.as_arr() {
                for (idx, rj) in arr.iter().enumerate() {
                    if let Some(obj) = rj.as_obj() {
                        let values = pk_columns.iter().map(|name| {
                            obj.get(name).cloned().ok_or_else(|| format!("missing key column {tname}.{name}"))
                        }).collect::<Result<Vec<_>, _>>()?;
                        let pk = match values.as_slice() {
                            [Json::Int(n)] => n.to_string(),
                            [Json::Uint(n)] => n.to_string(),
                            [Json::Str(s)] => s.clone(),
                            [] => format!("<unkeyed row {idx}>"),
                            _ => Json::Arr(values).to_compact(),
                        };
                        let mut cols = BTreeMap::new();
                        for (k, v) in obj {
                            let cell = match v {
                                Json::Null => DbCell::Null,
                                Json::Int(n) => DbCell::I64(*n),
                                Json::Uint(n) => DbCell::I64(*n as i64),
                                Json::Float(f) => DbCell::F64(*f),
                                Json::Str(s) => DbCell::Text(s.clone()),
                                other => DbCell::Text(other.to_compact()),
                            };
                            cols.insert(k.clone(), cell);
                        }
                        rows.push(slime_replay::request_run::PrestateRow {
                            pk,
                            version: 1,
                            cols,
                        });
                    }
                }
            }
        }
        tables.push(slime_replay::request_run::TablePrestate {
            table: tname.to_owned(),
            columns: cols_seen,
            pk_column: pk_columns.join(","),
            ddl: None,
            rows,
        });
    }
    Ok(MemDb::from_prestate(tables))
}

mod cancellation;
mod order;
mod peers;
mod heap;
mod response;
mod sites;
#[cfg(unix)]
mod startup;

fn send_http_request(
    interrupt: Option<&mut std::process::Child>,
    endpoint: &peers::Loopback,
    ready: Option<std::net::TcpStream>,
    method: &str,
    path: &str,
    req_id: &str,
    body: &str,
) -> Result<(i64, String), String> {
    use std::io::{Read as _, Write as _};
    let addr = endpoint.addr;
    let mut stream = match ready {
        Some(stream) => stream,
        None => endpoint.connect(std::time::Duration::from_secs(5))
            .map_err(|e| format!("failed to connect to isolated candidate on {addr}: {e}"))?,
    };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nX-Request-Id: {req_id}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("HTTP write failed for `{req_id}`: {e}"))?;
    if let Some(child) = interrupt { cancellation::interrupt(child, &stream)?; }
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("HTTP read failed for `{req_id}`: {e}"))?;
    response::decode(&raw, method).map_err(|why| format!("invalid HTTP response for `{req_id}`: {why}"))
}

fn pick_free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("failed to allocate ephemeral loopback port: {e}"))?;
    listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| format!("failed to read local_addr: {e}"))
}

fn wait_port_ready(endpoint: &peers::Loopback, child: &mut std::process::Child) -> Result<std::net::TcpStream, String> {
    use std::time::{Duration, Instant};
    let started = Instant::now();
    let deadline = started + Duration::from_secs(5);
    let addr = endpoint.addr;
    let mut attempts = 0;
    let mut last = None;
    while Instant::now() < deadline {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!("isolated candidate server exited early with {st} after {} ms ({attempts} attempts)", started.elapsed().as_millis()));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() { break; }
        attempts += 1;
        match endpoint.connect(remaining.min(Duration::from_millis(50))) {
            Ok(stream) => return Ok(stream),
            Err(err) => last = Some(err.kind()),
        }
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(20)));
    }
    let state = child.try_wait().map_err(|e| e.to_string())?
        .map_or_else(|| "running".to_owned(), |s| s.to_string());
    Err(format!("timed out waiting for candidate server on {addr} after {} ms ({attempts} attempts, last={last:?}, child={state})", started.elapsed().as_millis()))
}

fn py_repr_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

type NativeRequest = (String, String, String, String);

/// Bind selectors before starting the candidate. Both native proof and exported
/// tests consume this plan so an absent ID cannot make an assertion vacuous.
#[derive(Debug, PartialEq)]
struct RequestCheck {
    status: Option<i64>,
    retry_of: Option<usize>,
    receipt: Option<String>,
}

fn native_plan(reqs: &[NativeRequest], c: &ProofContract) -> Result<Vec<RequestCheck>, String> {
    let mut seen = BTreeMap::<&String, usize>::new();
    let mut legacy = BTreeMap::new();
    let mut plan = Vec::new();
    for (idx, (id, method, path, body)) in reqs.iter().enumerate() {
        if id.is_empty() || seen.contains_key(id) {
            return Err(format!("empty or ambiguous request ID {id:?}"));
        }
        let (status, retry_of) = if c.contract_version == 1 {
            let first = *legacy.entry((method, path, body)).or_insert(idx);
            (c.expected_response_status, (first != idx).then_some(first))
        } else {
            let status = c.response_status.get(id)
                .or_else(|| c.optional_get_status(method, path, body))
                .ok_or_else(|| format!("missing expected status for {id}"))?;
            let retry_of = c.retry_of.get(id).map(|prior| {
                seen.get(prior).copied().ok_or_else(|| format!("{id} must retry an earlier request, got {prior}"))
            }).transpose()?;
            if let (Some(prior), Some(field)) = (retry_of, c.identity_field.get(id)) {
                let (_, original_method, original_path, original_body) = &reqs[prior];
                let identity = |raw: &str| {
                    let parsed = slime_replay::mini_json::parse(raw)?;
                    match parsed.get(field) {
                        Some(value @ (Json::Str(_) | Json::Int(_) | Json::Uint(_))) => Ok(value.clone()),
                        _ => Err(format!("missing or invalid retry identity {field} for {id}")),
                    }
                };
                if (method, path) != (original_method, original_path)
                    || identity(body)? != identity(original_body)? {
                    return Err(format!("retry route or identity {field} changed for {id}"));
                }
            }
            (Some(*status), retry_of)
        };
        seen.insert(id, idx);
        plan.push(RequestCheck { status, retry_of, receipt: c.response_body.get(id).cloned() });
    }
    for id in c.response_status.keys().chain(c.response_body.keys()).chain(c.retry_of.keys()).chain(c.after_i64.keys()) {
        if !seen.contains_key(id) {
            return Err(format!("request selector {id} missing from recording"));
        }
    }
    Ok(plan)
}

fn unknown_native_ownership() -> Json {
    Json::obj([
        ("opened", Json::Null),
        ("closed", Json::Null),
        ("leaked", Json::Null),
        ("violations", Json::Null),
        ("complete", Json::Bool(false)),
    ])
}

fn emit_native_http_sql_test(
    archive: &RequestArchive,
    prestate: &[slime_replay::request_run::TablePrestate],
    reqs: &[NativeRequest],
    plan: &[RequestCheck],
    contract: &ProofContract,
    target_path: &str,
) -> Result<(String, String), String> {
    use std::fmt::Write as _;
    let mut ddl_lines = String::from("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; BEGIN;\n");
    for t in prestate {
        if let Some(ddl) = &t.ddl {
            let stmt = ddl.trim();
            if stmt.starts_with("CREATE TABLE ") && !stmt.starts_with("CREATE TABLE IF NOT EXISTS ") {
                ddl_lines.push_str("CREATE TABLE IF NOT EXISTS ");
                ddl_lines.push_str(&stmt["CREATE TABLE ".len()..]);
            } else {
                ddl_lines.push_str(stmt);
            }
            if !stmt.ends_with(';') {
                ddl_lines.push(';');
            }
            ddl_lines.push('\n');
        }
        for row in &t.rows {
            if t.columns.is_empty() {
                continue;
            }
            let cols = t
                .columns
                .iter()
                .map(|c| quote_sql_ident(c))
                .collect::<Vec<_>>()
                .join(", ");
            let vals = t
                .columns
                .iter()
                .map(|c| {
                    row.cols
                        .get(c)
                        .map(sql_escape_literal)
                        .unwrap_or_else(|| "NULL".to_owned())
                })
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                ddl_lines,
                "INSERT OR REPLACE INTO {} ({cols}) VALUES ({vals});",
                quote_sql_ident(&t.table)
            );
        }
    }
    ddl_lines.push_str("COMMIT;\n");

    let mut reqs_py = String::from("[\n");
    for (rid, method, path, body) in reqs {
        let _ = writeln!(
            reqs_py,
            "    ({}, {}, {}, {}),",
            py_repr_str(rid),
            py_repr_str(method),
            py_repr_str(path),
            py_repr_str(body)
        );
    }
    reqs_py.push(']');

    let format_fields = |fields: &BTreeMap<String, i64>| {
        let mut values = String::from("{");
        for (k, v) in fields {
            let _ = write!(values, "{}: {v}, ", py_repr_str(k));
        }
        values.push('}');
        values
    };
    let exp_i64_py = format_fields(&contract.expected_i64);
    let after = contract.after_i64.iter().map(|(id, fields)| {
        format!("{}: {}", py_repr_str(id), format_fields(fields))
    }).collect::<Vec<_>>().join(", ");
    let mut exp_rows_py = String::from("{");
    for (k, v) in &contract.expected_row_counts {
        let _ = write!(exp_rows_py, "{}: {v}, ", py_repr_str(k));
    }
    exp_rows_py.push('}');

    let checks = plan.iter().map(|check| {
        let status = check.status.map_or_else(|| "None".into(), |x| x.to_string());
        let retry = check.retry_of.map_or_else(|| "None".into(), |x| x.to_string());
        let receipt = check.receipt.as_deref().map_or_else(|| "None".into(), py_repr_str);
        format!("({status}, {retry}, {receipt})")
    }).collect::<Vec<_>>().join(", ");
    let probe_py = contract.validation_probe.as_ref().map_or_else(|| "None".into(), |p| {
        format!("({}, {}, {}, {})", py_repr_str(&p.method), py_repr_str(&p.path), py_repr_str(&p.body),
            p.status.map_or_else(|| "None".into(), |x| x.to_string()))
    });
    let fragments = contract.expected_response_contains.iter().map(|s| py_repr_str(s)).collect::<Vec<_>>().join(", ");
    let invs_py = format!(
        "[{}]",
        contract
            .invariants
            .iter()
            .map(|s| py_repr_str(s))
            .collect::<Vec<_>>()
            .join(", ")
    );

    let src = format!(
r#"#!/usr/bin/env python3
"""Auto-generated offline regression test from SLMRUN02 ({schema_id} v{schema_ver})."""
import argparse, http.client, json, operator, os, socket, sqlite3, subprocess, sys, tempfile, time
from pathlib import Path

PRESTATE_SQL = {prestate_sql}
REQUESTS = {reqs_py}
EXPECTED_I64 = {exp_i64_py}
AFTER_I64 = {{{after}}}
EXPECTED_ROW_COUNTS = {exp_rows_py}
CHECKS = [{checks}]
PROBE = {probe_py}
FRAGMENTS = [{fragments}]
INVARIANTS = {invs_py}

def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]

def send_http(port: int, method: str, path: str, req_id: str, body: str) -> tuple[int, str]:
    raw = (
        f"{{method}} {{path}} HTTP/1.1\r\nHost: 127.0.0.1:{{port}}\r\n"
        f"X-Request-Id: {{req_id}}\r\nContent-Type: application/json\r\n"
        f"Content-Length: {{len(body.encode())}}\r\nConnection: close\r\n\r\n{{body}}"
    ).encode()
    with socket.create_connection(("127.0.0.1", port), timeout=5.0) as sock:
        sock.sendall(raw)
        with http.client.HTTPResponse(sock, method=method) as response:
            response.begin()
            lengths = response.headers.get_all("Content-Length", [])
            encodings = response.headers.get_all("Transfer-Encoding", [])
            if len(lengths) > 1 or (lengths and not lengths[0].strip().isdigit()):
                raise ValueError("invalid HTTP length")
            if encodings and (lengths or len(encodings) != 1 or not response.chunked):
                raise ValueError("ambiguous HTTP transfer encoding")
            return response.status, response.read().decode("utf-8")

def check_fields(ro, fields):
    for path, want in fields.items():
        table, pk, col = path.split(".", 2)
        rows = [dict(r) for r in ro.execute(f'SELECT * FROM "{{table}}"').fetchall()]
        keys = [r[0] for r in ro.execute("SELECT name FROM pragma_table_info(?) WHERE pk > 0 ORDER BY pk", (table,))]
        def identity(row):
            parts = [row[k] for k in keys]
            return str(parts[0]) if len(parts) == 1 else json.dumps(parts, separators=(",", ":"), ensure_ascii=False)
        matched = [r for r in rows if identity(r) == pk]
        got = matched[0][col] if matched else None
        if got != want:
            raise AssertionError(f"durable mismatch at {{path}}: {{got}} != {{want}}")

def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--server-bin", required=True)
    args = ap.parse_args()
    with tempfile.TemporaryDirectory(prefix="slime-native-repro-") as td:
        work = Path(td)
        db = work / "replay.db"
        conn = sqlite3.connect(db)
        conn.executescript(PRESTATE_SQL)
        conn.close()
        cwd = work / "cwd"
        cwd.mkdir()
        port = free_port()
        env = {{"PATH": os.environ.get("PATH", ""), "SLIME_GRANT_NET": "loopback", "SLIME_GRANT_DB": str(db)}}
        proc = subprocess.Popen(
            [args.server_bin, "--db", str(db), "--port", str(port)],
            cwd=cwd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            for _ in range(250):
                if proc.poll() is not None:
                    raise SystemExit(f"server exited early: {{proc.returncode}}")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.05):
                        break
                except OSError:
                    time.sleep(0.02)
            responses = []
            for (rid, method, path, body), (expected, prior, receipt) in zip(REQUESTS, CHECKS, strict=True):
                status, resp = send_http(port, method, path, rid, body)
                if expected is not None and status != expected:
                    raise AssertionError(f"status mismatch on {{rid}}: {{status}} != {{expected}}")
                if receipt is not None and resp != receipt:
                    raise AssertionError(f"response body mismatch on {{rid}}")
                if prior is not None and (status, resp) != responses[prior]:
                    raise AssertionError(f"retry receipt mismatch on {{rid}}")
                responses.append((status, resp))
                if rid in AFTER_I64:
                    snapshot = sqlite3.connect(f"file:{{db}}?mode=ro", uri=True)
                    snapshot.row_factory = sqlite3.Row
                    try:
                        check_fields(snapshot, AFTER_I64[rid])
                    finally:
                        snapshot.close()
            for fragment in FRAGMENTS:
                if not any(fragment in body for _, body in responses):
                    raise AssertionError(f"missing response fragment {{fragment}}")
            if PROBE is not None:
                method, path, body, expected = PROBE
                pst, _ = send_http(port, method, path, "probe_invalid", body)
                if not 400 <= pst < 500 or (expected is not None and expected != pst):
                    raise AssertionError(f"validation probe bypassed: HTTP {{pst}}")
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        ro = sqlite3.connect(f"file:{{db}}?mode=ro", uri=True)
        ro.row_factory = sqlite3.Row
        try:
            check_fields(ro, EXPECTED_I64)
            for table, want in EXPECTED_ROW_COUNTS.items():
                got = ro.execute(f'SELECT COUNT(*) FROM "{{table}}"').fetchone()[0]
                if got != want:
                    raise AssertionError(f"row count mismatch in {{table}}: {{got}} != {{want}}")
            for inv in INVARIANTS:
                norm = inv.replace(" ", "")
                for op in ("==", "!=", ">=", "<=", ">", "<"):
                    if op in norm:
                        lhs, rhs = norm.split(op, 1)
                        want = int(rhs)
                        if lhs in ("stock", "reserved"):
                            for tbl in ("balance", "inventory"):
                                try:
                                    vals = [r[lhs] for r in ro.execute(f'SELECT "{{lhs}}" FROM "{{tbl}}"').fetchall()]
                                except sqlite3.OperationalError:
                                    continue
                                for v in vals:
                                    ops = {{"==": operator.eq, "!=": operator.ne, ">=": operator.ge, "<=": operator.le, ">": operator.gt, "<": operator.lt}}
                                    ok = ops[op](v, want)
                                    if not ok:
                                        raise AssertionError(f"invariant {{inv}} failed: {{tbl}}.{{lhs}}={{v}}")
                        break
        finally:
            ro.close()
    print("PASS")

if __name__ == "__main__":
    main()
"#,
        schema_id = archive.header.schema_id,
        schema_ver = archive.header.schema_version,
        prestate_sql = py_repr_str(&ddl_lines),
        reqs_py = reqs_py,
        exp_i64_py = exp_i64_py,
        exp_rows_py = exp_rows_py,
        probe_py = probe_py,
        invs_py = invs_py,
    );
    let mut diff = format!(
        "--- /dev/null\n+++ b/{target_path}\n@@ -0,0 +1,{} @@\n",
        src.lines().count()
    );
    for line in src.lines() {
        let _ = writeln!(diff, "+{line}");
    }
    Ok((src, diff))
}

#[allow(clippy::too_many_arguments)]
fn prove_native_http_sql(
    archive: &RequestArchive,
    archive_path: &str,
    candidate_path: &str,
    contract: Option<&ProofContract>,
    emit_test_opt: Option<&str>,
    ro_before: &BTreeMap<String, String>,
    json: bool,
) -> Result<(i32, String), String> {
    let rec = archive.reconcile();
    let covered_reqs: Vec<&str> = archive.events.iter()
        .filter(|event| event.kind == RunEventKind::RequestStart)
        .map(|event| event.request_id.as_str())
        .collect();
    let emit_rep = |mut r: DiagnosisReport| -> Result<(i32, String), String> {
        if archive_path.ends_with(".slimecase") {
            r.next_command = format!("slime test {archive_path} --offline --candidate {candidate_path} --json");
        }
        verify_readonly(ro_before)?;
        Ok((
            r.exit_code,
            if json { r.to_json_string() } else { r.render_human() },
        ))
    };
    let make_inconclusive = |code: &str, detail: String, gap: String| DiagnosisReport {
        schema_version: 3,
        command: "prove".into(),
        verdict: "inconclusive".into(),
        error_code: code.into(),
        exit_code: EXIT_INCONCLUSIVE,
        request_id: covered_reqs.first().map(|id| (*id).to_owned()),
        span: None,
        callers: Vec::new(),
        first_wrong_effect: None,
        expected: None,
        actual: None,
        ownership: unknown_native_ownership(),
        missing_evidence: vec![gap],
        confidence_scope: Json::obj([
            ("covered_requests", Json::Arr(covered_reqs.iter().copied().map(Json::s).collect())),
            ("contract_checked", Json::Bool(false)),
            ("live_io", Json::Bool(false)),
            ("replay_mode", Json::s("isolated_loopback_sqlite")),
            ("schema_id", Json::s(&archive.header.schema_id)),
            ("schema_version", Json::Uint(u64::from(archive.header.schema_version))),
        ]),
        next_command: format!("slime rewind {archive_path} --at end --json"),
        detail,
        diff_preview: None,
        emitted_test: None,
        extra_fields: BTreeMap::new(),
    };

    if let Some(c) = contract {
        if let Some(sid) = &c.schema_id {
            if sid != &archive.header.schema_id {
                return emit_rep(make_inconclusive(
                    "E_INCONCLUSIVE_UNKNOWN_SCHEMA",
                    format!(
                        "schema mismatch: contract expects `{sid}`, recording has `{}`",
                        archive.header.schema_id
                    ),
                    format!("unknown_schema:{sid}"),
                ));
            }
        }
        if let Some(sv) = c.schema_version {
            if sv != archive.header.schema_version {
                return emit_rep(make_inconclusive(
                    "E_INCONCLUSIVE_UNKNOWN_SCHEMA",
                    format!(
                        "schema version mismatch: contract expects v{sv}, recording has v{}",
                        archive.header.schema_version
                    ),
                    format!("unknown_schema_version:{sv}"),
                ));
            }
        }
        let redacted: std::collections::BTreeSet<String> = archive
            .header
            .redacted_fields
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        for rf in &c.required_fields {
            if redacted.contains(&rf.to_ascii_lowercase()) {
                return emit_rep(make_inconclusive(
                    "E_INCONCLUSIVE_REDACTION_GAP",
                    format!("redacted field `{rf}` is required for proof computation"),
                    format!("redaction_gap:{rf}"),
                ));
            }
        }
        if let Some(field) = c.missing_request_field(archive) {
            return emit_rep(make_inconclusive(
                "E_INCONCLUSIVE_MISSING_INPUT",
                format!("missing required request field {field}"),
                format!("missing_input:{field}"),
            ));
        }
    }
    if rec.gaps.iter().any(|gap| gap == "missing_input:transaction_ownership") {
        return emit_rep(DiagnosisReport {
            request_id: None,
            ..make_inconclusive(
                "E_INCONCLUSIVE_MISSING_INPUT",
                "Concurrent HTTP requests share database effects without a recorded owner".into(),
                "missing_input:transaction_ownership".into(),
            )
        });
    }

    if !rec.complete || !rec.gaps.is_empty() {
        return emit_rep(make_inconclusive(
            "E_INCONCLUSIVE_TRUNCATED",
            format!("recording is incomplete/inconclusive: {}", rec.gaps.join(", ")),
            "incomplete_recording".into(),
        ));
    }

    let prestate = archive.initial_prestate_tables()?;
    if prestate.is_empty() {
        return emit_rep(make_inconclusive(
            "E_INCONCLUSIVE_MISSING_INPUT",
            "native_http_sql_v1 recording missing reconstructible TxPrestate tables".into(),
            "missing_input:prestate".into(),
        ));
    }

    let mut reqs: Vec<NativeRequest> = Vec::new();
    for ev in &archive.events {
        if ev.kind != RunEventKind::RequestStart {
            continue;
        }
        let input = |field| ev.payload.get(field).and_then(Json::as_str).map(str::to_owned);
        let (Some(method), Some(path), Some(body)) = (input("method"), input("path"), input("body")) else {
            return emit_rep(make_inconclusive(
                "E_INCONCLUSIVE_MISSING_INPUT",
                format!("request {} lacks method, path or body", ev.request_id),
                "missing_input:request".into(),
            ));
        };
        if body.contains("<REDACTED>") {
            return emit_rep(make_inconclusive(
                "E_INCONCLUSIVE_REDACTION_GAP",
                format!("request `{}` body contains redacted field required for replay", ev.request_id),
                format!("redaction_gap:body:{}", ev.request_id),
            ));
        }
        reqs.push((ev.request_id.clone(), method, path, body));
    }
    if reqs.is_empty() {
        return emit_rep(make_inconclusive(
            "E_INCONCLUSIVE_MISSING_INPUT",
            "native_http_sql_v1 recording contains zero RequestStart events".into(),
            "missing_input:requests".into(),
        ));
    }

    let Some(contract) = contract else {
        return emit_rep(make_inconclusive(
            "E_INCONCLUSIVE_MISSING_INPUT",
            "native proof requires an independent contract".into(),
            "missing_input:contract".into(),
        ));
    };
    let missing_disconnect = |id: &str, reason: String| DiagnosisReport {
        request_id: Some(id.to_owned()),
        ..make_inconclusive("E_INCONCLUSIVE_MISSING_INPUT", reason, "half_close_evidence".into())
    };
    if let Some(id) = &contract.half_close {
        if cancellation::evidence(archive, id).is_err() {
            return emit_rep(missing_disconnect(id,
                format!("expected request {id} to record an in-transaction peer EOF and 499")));
        }
    }
    let plan = match native_plan(&reqs, contract) {
        Ok(plan) => plan,
        Err(reason) => return emit_rep(make_inconclusive(
            "E_INCONCLUSIVE_MISSING_INPUT", reason, "request_selectors".into(),
        )),
    };

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    // The candidate can keep its database path live across requests. A PID
    // rolling from 9999 to 10000 must not change a replay's heap budget.
    let work_dir = std::env::temp_dir().join(format!("slime-prove-native-{:010}-{nanos:020}", std::process::id()));
    let cwd_dir = work_dir.join("cwd");
    fs::create_dir_all(&cwd_dir).map_err(|e| format!("failed to create temp prove dir: {e}"))?;
    struct TmpCleanup(PathBuf);
    impl Drop for TmpCleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = TmpCleanup(work_dir.clone());

    let verify_atomicity = contract.contract_version == 2 && contract.require_tx_atomicity;
    let needs_recording = contract.require_handle_cleanup || verify_atomicity;
    let cand_path_buf = Path::new(candidate_path);
    let server_bin = if cand_path_buf.extension().and_then(|s| s.to_str()) == Some("slime") {
        let out_dir = work_dir.join("build");
        fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut build = std::process::Command::new(exe);
        build.args(["build", candidate_path, "--backend", "native", "--release", "-o"])
            .arg(&out_dir);
        if needs_recording {
            build.arg("--record-runtime");
        }
        let bout = build
            .output()
            .map_err(|e| format!("failed to compile native candidate: {e}"))?;
        if !bout.status.success() {
            return emit_rep(make_inconclusive(
                "E_INCONCLUSIVE_MISSING_INPUT",
                format!("candidate failed to compile: {}", String::from_utf8_lossy(&bout.stderr)),
                "candidate_compile_error".into(),
            ));
        }
        let stem = cand_path_buf
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("main");
        out_dir.join(stem)
    } else {
        fs::canonicalize(cand_path_buf)
            .map_err(|e| format!("candidate binary `{candidate_path}` not found: {e}"))?
    };
    let cand_sha = file_sha256_hex(&server_bin)?;

    let db_path = work_dir.join("replay.db");
    build_sqlite_from_prestate(&db_path, &prestate)?;
    let mut prev_db = read_sqlite_snapshot(&db_path)?;
    let port = pick_free_port()?;
    let mut cmd = std::process::Command::new(&server_bin);
    cmd.env_clear();
    if let Ok(path_env) = std::env::var("PATH") {
        cmd.env("PATH", path_env);
    }
    let lifecycle_path = work_dir.join("candidate.slimerun");
    let endpoint = peers::Loopback::new(port, &mut cmd, needs_recording.then_some(&lifecycle_path))?;
    cmd.env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db_path)
        .current_dir(&cwd_dir)
        .args(["--db"])
        .arg(&db_path)
        .args(["--port", &port.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(id) = &contract.half_close {
        // Earlier transactions must be able to complete without consuming
        // the selected request's single barrier. Keep the original protocol
        // for candidates that support only first-request cancellation.
        if reqs.first().map(|r| &r.0) != Some(id) {
            cmd.env("SLIME_STOP_REQUEST", id);
        }
        cmd.args(["--stop", "before_commit"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
    }
    #[cfg(unix)]
    let startup_reader = startup::observe(&mut cmd)
        .map_err(|e| format!("cannot observe candidate startup: {e}"))?;
    let mut child = ChildGuard(
        cmd.spawn()
            .map_err(|e| format!("failed to launch isolated native candidate: {e}"))?,
    );
    // Once launched, identify the tested executable even on an evidence
    // gap. A preflight rejection above must not imply candidate execution.
    let emit_rep = |mut report: DiagnosisReport| {
        report.extra_fields.insert("candidate_sha256".into(), Json::s(&cand_sha));
        emit_rep(report)
    };
    // Closing an empty readiness connection can cause a server to record a
    // spurious HTTP error. Send the first real request over this connection.
    let mut ready = match wait_port_ready(&endpoint, &mut child.0) {
        Ok(stream) => Some(stream),
        Err(e) => {
            #[cfg(unix)]
            let e = match &startup_reader {
                Some(reader) => format!("{e} (candidate-reported startup steps: {})", startup::progress(reader)),
                None => e,
            };
            child.stop_gracefully();
            return emit_rep(make_inconclusive(
                "E_INCONCLUSIVE_UNSUPPORTED_EFFECT",
                e,
                "candidate_launch_failed".into(),
            ));
        }
    };

    let mut changed = std::collections::BTreeSet::new();
    let mut responses: Vec<(String, i64, String)> = Vec::new();
    let mut divergence = None;
    let mut interruption = None;
    let mut invariant_gap = None;

    for ((rid, method, path, body), check) in reqs.iter().zip(&plan) {
        let interrupt = (contract.half_close.as_ref() == Some(rid)).then_some(&mut child.0);
        let (status, resp_body) = match send_http_request(interrupt, &endpoint, ready.take(), method, path, rid, body) {
            Ok(x) => x,
            Err(e) => {
                interruption = Some((rid.as_str(), "candidate_http_error", e));
                break;
            }
        };
        let cur_db = read_sqlite_snapshot(&db_path)?;
        if prev_db != cur_db {
            changed.insert(rid.clone());
        }
        // V1 identified an extra debit by crossing a final-state ceiling. V2
        // supplies explicit boundary values, so legitimate decreases and
        // increases are both possible without inventing intermediate limits.
        let legacy = contract.contract_version == 1;
        let fields = if legacy { Some(&contract.expected_i64) } else { contract.after_i64.get(rid) };
        if divergence.is_none() {
            for (field, &expected) in fields.into_iter().flatten() {
                let mut parts = field.splitn(3, '.');
                let (Some(t), Some(pk), Some(col)) = (parts.next(), parts.next(), parts.next()) else {
                    return Err(format!("invalid field path {field}"));
                };
                let before = prev_db.get_i64(t, pk, col);
                let got = cur_db.get_i64(t, pk, col);
                let wrong = if legacy {
                    got.is_some_and(|v| v > expected) && before.is_some_and(|v| v <= expected)
                } else {
                    got != Some(expected)
                };
                if wrong {
                    divergence = Some(("E_DURABLE_MISMATCH", rid.clone(), Json::obj([
                        ("request_id", Json::s(rid)), ("boundary", Json::s("after_response")),
                        ("table", Json::s(t)), ("pk", Json::s(pk)), ("column", Json::s(col)),
                        ("before", before.map_or(Json::Null, Json::Int)),
                        ("actual", got.map_or(Json::Null, Json::Int)),
                        ("expected", Json::Int(expected)),
                    ]), Json::Int(expected), got.map_or(Json::Null, Json::Int),
                    format!("durable mismatch at {field} after {rid}: {got:?}, expected {expected}")));
                    break;
                }
            }
        }
        if divergence.is_none() {
            for inv in &contract.invariants {
                if let Some((code, msg)) = slime_replay::request_proof::check_invariant_with_code(inv, &cur_db) {
                    if code == "E_INCONCLUSIVE_MISSING_INPUT" {
                        invariant_gap.get_or_insert(msg);
                        continue;
                    }
                    divergence = Some((code, rid.clone(), Json::obj([("kind", Json::s("invariant_failed"))]),
                        Json::s(inv), Json::s(&msg), format!("invariant {inv} failed after {rid}: {msg}")));
                    break;
                }
            }
        }
        if let Some(want) = check.status.filter(|want| status != *want && divergence.is_none()) {
            divergence = Some(("E_RESPONSE_MISMATCH", rid.clone(),
                Json::obj([("kind", Json::s("response_status")), ("request_id", Json::s(rid))]),
                Json::Int(want), Json::Int(status), format!("response status mismatch on {rid}: {status}, expected {want}")));
        }
        if let Some(want) = check.receipt.as_deref().filter(|want| *want != resp_body && divergence.is_none()) {
            divergence = Some(("E_RESPONSE_MISMATCH", rid.clone(),
                Json::obj([("kind", Json::s("response_body")), ("request_id", Json::s(rid))]),
                Json::s(want), Json::s(&resp_body), format!("response body mismatch on {rid}")));
        }
        if let Some(prior) = check.retry_of.filter(|_| divergence.is_none()) {
            let (_, orig_st, orig_body) = &responses[prior];
            if (*orig_st, orig_body.as_str()) != (status, resp_body.as_str()) {
                divergence = Some(("E_RESPONSE_MISMATCH", rid.clone(),
                    Json::obj([("kind", Json::s("retry_receipt_mismatch")), ("request_id", Json::s(rid))]),
                    Json::obj([("status", Json::Int(*orig_st)), ("body", Json::s(orig_body))]),
                    Json::obj([("status", Json::Int(status)), ("body", Json::s(&resp_body))]),
                    format!("retry {rid} differed from original receipt")));
            }
        }
        responses.push((rid.clone(), status, resp_body));
        prev_db = cur_db;
    }

    let rejected_probe_status = if let Some(p) = contract.validation_probe.as_ref().filter(|_| interruption.is_none()) {
        match send_http_request(None, &endpoint, None, &p.method, &p.path, "probe_invalid", &p.body) {
            Ok((st, _)) => (!(400..500).contains(&st) || p.status.is_some_and(|want| want != st)).then_some(st),
            Err(e) => {
                interruption = Some(("probe_invalid", "validation_probe_unavailable", e));
                None
            }
        }
    } else {
        None
    };
    child.stop_gracefully();
    // Transaction outcomes are observable only after the candidate has flushed
    // its recording. Merge them into request order before interpreting any
    // later response, probe, final-state error or interrupted request.
    let recording = needs_recording.then(|| {
        fs::read(&lifecycle_path)
            .map_err(|_| "candidate cannot produce handle events, rebuild with --record-runtime".to_string())
            .and_then(|bytes| RequestArchive::decode(&bytes))
    });
    if let (Some(id), Some(Ok(capture))) = (&contract.half_close, &recording) {
        let earlier = divergence.as_ref().map(|(_, rid, ..)| rid.as_str());
        if matches!(cancellation::evidence(capture, id), Ok(cancellation::Outcome::Committed))
            && order::precedes_response(capture, id, &responses, earlier)
        {
            divergence = Some(("E_CANCELLED_COMMIT", id.clone(),
                Json::obj([("kind", Json::s("TxOutcome"))]),
                Json::s("rolled_back"), Json::s("committed"),
                "candidate committed a cancelled request".into()));
        }
    }
    let split_violation = |id: String| (
        "E_TX_ATOMICITY", id, Json::obj([("kind", Json::s("split_commit"))]),
        Json::s("at most one commit per request"), Json::s("multiple commits"),
        String::from("candidate committed multiple transactions within one request"),
    );
    let atomicity = recording.as_ref().and_then(|r| r.as_ref().ok())
        .filter(|_| verify_atomicity)
        .map(|capture| slime_replay::native_lifecycle::check_atomicity(capture, &changed));
    if let (Some(Ok(Some(id))), Some(Ok(capture))) = (&atomicity, &recording) {
        let earlier = divergence.as_ref().map(|(_, rid, ..)| rid.as_str());
        if order::precedes_response(capture, id, &responses, earlier) {
            divergence = Some(split_violation(id.clone()));
        }
    }
    if let Some((interrupted, gap, error)) = interruption {
        // A lost later reply leaves the contract incomplete. Only the prefix
        // with observed responses can establish a violation. Never compare a
        // partial run against final-state assertions or claim full cleanup.
        let mut report = make_inconclusive("E_INCONCLUSIVE_UNSUPPORTED_EFFECT", error, gap.into());
        report.request_id = Some(interrupted.into());
        report.extra_fields.insert("interrupted_request".into(), Json::s(interrupted));
        if let Json::Obj(scope) = &mut report.confidence_scope {
            scope.insert("covered_requests".into(),
                Json::Arr(responses.iter().map(|(id, _, _)| Json::s(id)).collect()));
        }
        if let Some((code, id, effect, expected, actual, detail)) = divergence {
            report.verdict = "fail".into();
            report.exit_code = EXIT_FAIL;
            report.error_code = code.into();
            report.request_id = Some(id);
            report.first_wrong_effect = Some(effect);
            report.expected = Some(expected);
            report.actual = Some(actual);
            report.detail = format!("{detail}. Replay then stopped at {interrupted}: {}", report.detail);
            if let Some(Ok(capture)) = &recording {
                sites::annotate(&mut report, capture);
            }
        }
        return emit_rep(report);
    }
    let reopened = read_sqlite_snapshot(&db_path)?;

    let mut effects = vec![Json::s("Http"), Json::s("Db")];
    let mut ownership = unknown_native_ownership();
    let mut evidence_gap = None;
    let mut cleanup_failed = false;
    let mut split_commit = None;
    let mut cancellation_gap = None;
    let mut candidate_events = None;
    let mut measured_heap = None;
    if let Some(recording) = recording {
        let mut expected: Vec<&str> = reqs.iter().map(|r| r.0.as_str()).collect();
        if contract.validation_probe.is_some() {
            expected.push("probe_invalid");
        }
        let result = recording
            .and_then(|capture| {
                let stats = slime_replay::native_lifecycle::inspect(&capture, &expected)?;
                let assessment = heap::Assessment::inspect(&capture, &expected, contract);
                if assessment.gap.is_none() {
                    effects.push(Json::s("SlimeHeap"));
                }
                if assessment.copy_gap.is_none() {
                    effects.push(Json::s("HttpOwnedCopy"));
                }
                measured_heap = Some(assessment);
                if let Some(id) = &contract.half_close {
                    match cancellation::evidence(&capture, id) {
                        Ok(cancellation::Outcome::Committed) if divergence.is_none() => {
                            cancellation_gap = Some(missing_disconnect(id, "unverified cancellation prefix".into()));
                        }
                        Ok(_) => effects.push(Json::s("ClientDisconnect")),
                        Err(reason) => cancellation_gap = Some(missing_disconnect(id, reason)),
                    }
                }
                if let Some(result) = atomicity {
                    match result {
                        Ok(split) => {
                            split_commit = split;
                            effects.push(Json::s("TxOutcome"));
                        }
                        Err(reason) => evidence_gap = Some(reason),
                    }
                }
                candidate_events = Some(capture);
                Ok(stats)
            });
        match result {
            Ok(stats) => {
                effects.push(Json::s("Handle"));
                cleanup_failed = contract.require_handle_cleanup && !stats.valid();
                ownership = stats.report();
            }
            Err(reason) => evidence_gap = Some(reason),
        }
    }
    let scope = Json::obj([
        ("covered_requests", Json::Arr(reqs.iter().map(|r| Json::s(&r.0)).collect())),
        ("covered_effects", Json::Arr(effects)),
        ("contract_checked", Json::Bool(true)),
        ("live_io", Json::Bool(false)),
        ("replay_mode", Json::s("isolated_loopback_sqlite")),
        ("schema_id", Json::s(&archive.header.schema_id)),
        ("schema_version", Json::Uint(u64::from(archive.header.schema_version))),
    ]);
    let make_fail = |code: &str, req_id: Option<String>, eff: Json, exp: Json, act: Json, detail: String| -> DiagnosisReport {
        DiagnosisReport {
            schema_version: 3,
            command: "prove".into(),
            verdict: "fail".into(),
            error_code: code.into(),
            exit_code: EXIT_FAIL,
            request_id: req_id,
            span: None,
            callers: Vec::new(),
            first_wrong_effect: Some(eff),
            expected: Some(exp),
            actual: Some(act),
            ownership: ownership.clone(),
            missing_evidence: Vec::new(),
            confidence_scope: scope.clone(),
            next_command: format!("slime rewind {archive_path} --at commit --json"),
            detail,
            diff_preview: None,
            emitted_test: None,
            extra_fields: BTreeMap::new(),
        }
    };

    let mut report = divergence.map(|(code, rid, eff, expected, actual, detail)| {
        make_fail(code, Some(rid), eff, expected, actual, detail)
    });
    if report.is_none() {
            let c = contract;
            if let Some(status) = rejected_probe_status {
                report = Some(make_fail(
                    "E_VALIDATION_BYPASS",
                    Some("probe_invalid".into()),
                    Json::obj([("kind", Json::s("validation_bypass"))]),
                    c.validation_probe.as_ref().and_then(|probe| probe.status).map_or_else(|| Json::s("4xx"), Json::Int),
                    Json::Int(status),
                    "candidate did not return the required validation error".into(),
                ));
            }
            if report.is_none() {
                for (p, &want) in &c.expected_i64 {
                    let mut parts = p.splitn(3, '.');
                    if let (Some(t), Some(pk), Some(col)) = (parts.next(), parts.next(), parts.next()) {
                        let got = reopened.get_i64(t, pk, col);
                        if got != Some(want) {
                            report = Some(make_fail(
                                "E_DURABLE_MISMATCH",
                                reqs.last().map(|r| r.0.clone()),
                                Json::obj([
                                    ("boundary", Json::s("reopen")),
                                    ("table", Json::s(t)),
                                    ("pk", Json::s(pk)),
                                    ("column", Json::s(col)),
                                    ("expected", Json::Int(want)),
                                    ("actual", got.map(Json::Int).unwrap_or(Json::Null)),
                                ]),
                                Json::Int(want),
                                got.map(Json::Int).unwrap_or(Json::Null),
                                format!("reopened SQLite state mismatch at `{p}`: actual {got:?}, expected {want}"),
                            ));
                            break;
                        }
                    }
                }
            }
            if report.is_none() {
                for (table, &want) in &c.expected_row_counts {
                    let got = reopened.row_count(table);
                    if !reopened.tables.contains_key(table) || got != want {
                        report = Some(make_fail(
                            "E_DURABLE_MISMATCH",
                            reqs.last().map(|r| r.0.clone()),
                            Json::obj([("boundary", Json::s("reopen")), ("table", Json::s(table))]),
                            Json::Uint(want as u64),
                            if reopened.tables.contains_key(table) { Json::Uint(got as u64) } else { Json::Null },
                            format!("missing table or row count mismatch in `{table}`: expected {want}"),
                        ));
                        break;
                    }
                }
            }
            if report.is_none() {
                for needle in &c.expected_response_contains {
                    if !responses.iter().any(|(_, _, b)| b.contains(needle)) {
                        report = Some(make_fail(
                            "E_RESPONSE_MISMATCH",
                            reqs.last().map(|r| r.0.clone()),
                            Json::obj([("kind", Json::s("response_body")), ("missing", Json::s(needle))]),
                            Json::s(needle),
                            Json::s(responses.last().map(|x| x.2.as_str()).unwrap_or("")),
                            format!("expected response fragment `{needle}` not found"),
                        ));
                        break;
                    }
                }
            }
            if report.is_none() {
                for inv in &c.invariants {
                    if let Some((code, msg)) = slime_replay::request_proof::check_invariant_with_code(inv, &reopened) {
                        if code == "E_INCONCLUSIVE_MISSING_INPUT" {
                            invariant_gap.get_or_insert(msg);
                            continue;
                        }
                        report = Some(make_fail(
                            code,
                            reqs.last().map(|r| r.0.clone()),
                            Json::obj([("kind", Json::s("invariant_failed")), ("invariant", Json::s(inv))]),
                            Json::s(inv),
                            Json::s(&msg),
                            format!("invariant `{inv}` violated: {msg}"),
                        ));
                        break;
                    }
                }
            }
    }
    if report.is_none() {
        if let Some(rid) = split_commit {
            // A fully verified lifecycle can also prove a split in the
            // validation probe, outside the ordinary response sequence.
            let (code, id, effect, expected, actual, detail) = split_violation(rid);
            report = Some(make_fail(code, Some(id), effect, expected, actual, detail));
        }
    }
    if report.is_none() {
        if let Some(v) = measured_heap.as_ref().and_then(|h| h.violation.as_ref()) {
            let (code, kind) = if v.name == "http_copy_bytes" {
                ("E_REQUEST_HTTP_COPY_BUDGET", "HttpOwnedCopy")
            } else {
                ("E_REQUEST_HEAP_BUDGET", "SlimeHeap")
            };
            report = Some(make_fail(
                code, Some(v.id.clone()),
                Json::obj([("kind", Json::s(kind)), ("metric", Json::s(v.name))]),
                Json::Uint(v.limit), Json::Uint(v.actual),
                format!("{} used {} {} (limit {})", v.id, v.actual, v.name, v.limit),
            ));
        }
    }
    if report.is_none() && cleanup_failed {
        report = Some(make_fail(
            "E_HANDLE_CLEANUP", None, Json::obj([("kind", Json::s("handle_cleanup"))]),
            Json::s("all observed handles closed exactly once"), ownership.clone(),
            "candidate leaked or misused an observed native handle".into(),
        ));
    }
    if report.is_none() {
        if let Some(reason) = invariant_gap {
            return emit_rep(make_inconclusive(
                "E_INCONCLUSIVE_MISSING_INPUT", reason, "missing_input:invariant".into(),
            ));
        }
        if let Some(gap) = cancellation_gap {
            return emit_rep(gap);
        }
        if let Some(reason) = evidence_gap {
            return emit_rep(make_inconclusive(
                "E_INCONCLUSIVE_MISSING_INPUT", reason, "missing_input:handle_lifecycle".into(),
            ));
        }
        if contract.requires_heap() {
            if let Some(reason) = measured_heap.as_ref().and_then(|h| h.gap.as_ref()) {
                return emit_rep(make_inconclusive(
                    "E_INCONCLUSIVE_MISSING_INPUT", reason.clone(), "missing_input:slime_heap".into(),
                ));
            }
        }
        if contract.max_request_http_copy_bytes.is_some() {
            if let Some(reason) = measured_heap.as_ref().and_then(|h| h.copy_gap.as_ref()) {
                return emit_rep(make_inconclusive(
                    "E_INCONCLUSIVE_MISSING_INPUT", reason.clone(), "missing_input:http_copies".into(),
                ));
            }
        }
        if needs_recording && emit_test_opt.is_some() {
            return emit_rep(make_inconclusive(
                "E_INCONCLUSIVE_UNSUPPORTED_EFFECT",
                "Python export lacks lifecycle accounting, retain the case with the Slime toolchain".into(),
                "unsupported_effect:python_handle_lifecycle".into(),
            ));
        }
    }

    let mut final_report = report.unwrap_or_else(|| DiagnosisReport {
        schema_version: 3,
        command: "prove".into(),
        verdict: "pass".into(),
        error_code: "OK".into(),
        exit_code: EXIT_PASS,
        request_id: reqs.first().map(|r| r.0.clone()),
        span: None,
        callers: Vec::new(),
        first_wrong_effect: None,
        expected: Some(Json::obj([
            ("expected_i64", Json::Obj(contract.expected_i64.iter().map(|(k,v)| (k.clone(), Json::Int(*v))).collect())),
            ("expected_row_counts", Json::Obj(contract.expected_row_counts.iter().map(|(k,v)| (k.clone(), Json::Uint(*v as u64))).collect())),
        ])),
        actual: Some(reopened.summary_json()),
        ownership,
        missing_evidence: Vec::new(),
        confidence_scope: scope,
        next_command: if archive_path.ends_with(".slimecase") {
            format!("slime test {archive_path} --offline --candidate {candidate_path} --json")
        } else {
            format!("slime keep {archive_path} --expect <contract> --out tests/repro.slimecase")
        },
        detail: "checked native HTTP and reopened SQLite assertions passed".into(),
        diff_preview: None,
        emitted_test: None,
        extra_fields: BTreeMap::new(),
    });
    if let Some(events) = candidate_events {
        sites::annotate(&mut final_report, &events);
    }
    if let Some(heap) = measured_heap {
        let (allocation_report, copies) = heap.reports();
        final_report.extra_fields.insert("slime_heap".into(), allocation_report);
        final_report.extra_fields.insert("http_copies".into(), copies);
    }

    if let Some(emit_p) = emit_test_opt {
        if !needs_recording {
            let (test_src, diff) = emit_native_http_sql_test(archive, &prestate, &reqs, &plan, contract, emit_p)?;
            let dest = Path::new(emit_p);
            if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
            }
            fs::write(dest, test_src.as_bytes())
                .map_err(|e| format!("failed to write emitted test `{emit_p}`: {e}"))?;
            final_report.diff_preview = Some(diff);
            final_report.emitted_test = Some(emit_p.to_owned());
        }
    }
    emit_rep(final_report)
}
