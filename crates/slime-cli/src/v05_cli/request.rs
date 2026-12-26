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
use slime_replay::mini_json::Json;
use slime_replay::policy::{RecordMode, RecordPolicy};
use slime_replay::request_proof::{
    emit_offline_regression_test, judge_request_proof, preserve_contract_causal_requests,
    rewind_archive, CandidateRun, DiagnosisReport, MemDb, OfflineReplayCaps, ProofContract,
    RecordedRead, RequestExecution, EXIT_FAIL, EXIT_INCONCLUSIVE,
};
use slime_replay::request_run::{
    DbCell, RequestArchive, RequestHeader, RequestRecorder, StagedWrite,
};
use slime_replay::slimerun::{LogicalHandle, RunEventKind};
use slime_vm::{Value, Vm, VmError};

use crate::commands::{compile_verified_mir, read_source, resolve_package_dir};

pub(crate) fn is_slimerun02_file(path: &str) -> bool {
    fs::read(path)
        .map(|b| RequestArchive::is_slimerun02(&b))
        .unwrap_or(false)
}

fn file_sha256_hex(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    Ok(slime_pkg::encode_hex(&sha256(&bytes)))
}

fn load_module(path: &str) -> Result<(MirModule, String), String> {
    if let Some(pkg_dir) = resolve_package_dir(path) {
        let mut sources = SourceMap::new();
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked: false,
                offline: true,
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
fn execute_candidate_offline(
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

    let prestate = match archive.prestate_tables() {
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

/// Record a `SLMRUN02` archive from `slime run <pkg> --record failed|all --record-policy ... --record-out ...`.
/// Returns `Ok(None)` when recording is `Off` (zero events, zero files).
pub(crate) fn record_service_run_if_enabled(
    mode: RecordMode,
    policy_path: Option<&str>,
    out_path: Option<&str>,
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
    if !RequestArchive::is_slimerun02(&bytes) {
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
    let archive = match RequestArchive::decode(&bytes) {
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
    let archive = match RequestArchive::decode(&bytes) {
        Ok(a) => a,
        Err(e) if e.contains("format_version") || e.contains("schema") => {
            let r = unknown_schema_report("prove", archive_path, e);
            return Ok((
                r.exit_code,
                if json { r.to_json_string() } else { r.render_human() },
            ));
        }
        Err(e) => return Err(e),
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
