//! Multi-backend adapters turning existing Slime recordings and live debugger
//! streams into one unified [`Timeline`] (`W02`).

use std::collections::{BTreeMap, HashMap};

use slime_diagnostics::{FileId, SourceMap, Span};
use slime_mir::Module as MirModule;
use slime_replay::identity::{
    CausalEdgeKind, DataClass, ExecutionEngine, IdentityTrace, ResourceFamily,
};
use slime_replay::mini_json::Json;
use slime_replay::request_run::{DbCell, RequestArchive, StagedWrite, TablePrestate};
use slime_replay::slimerun::RunEventKind;
use slime_replay::task_orders::offline::{Completeness, OfflineDecisionBundle, ScheduleModel};
use slime_replay::vm_trace::{Observation, Scalar, VmTrace};
use slime_vm::gpu_oracle::{GpuKernelDebugger, KernelStepOutcome, OracleValue};

use crate::checkpoint::{SessionTrace, SourceLoc, TraceOp, TrapKind};
use crate::json::{parse_json, JsonValue};

use super::{
    CoverageStatus, DbRowMeta, DbRowOp, DbTxOutcome, EventKind, FlowKind, KernelMeta, Timeline,
    TimelineError, TimelineEvent, TimelineMeta, ValueFlowEdge, WriteMeta,
};

/// Backend-neutral memory write record used to ingest Cranelift `WriteBarrierLog`,
/// LLVM/C `slime_checkpoint.c`, or custom native recorders without cyclic deps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalWriteRecord {
    /// Execution step number.
    pub step: u64,
    /// Task ID that performed the write.
    pub task_id: u32,
    /// Enclosing function name.
    pub func_name: String,
    /// Source file path.
    pub file: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub col: u32,
    /// Byte address written.
    pub addr: usize,
    /// Logical field path if known.
    pub field_path: Option<String>,
    /// Previous bytes immediately before the write.
    pub prev_bytes: Vec<u8>,
    /// Newly written bytes.
    pub new_bytes: Vec<u8>,
}

/// Pre-captured GPU/compute kernel write record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuWriteRecord {
    /// Execution step number.
    pub step: u64,
    /// Kernel entry name.
    pub kernel: String,
    /// Dispatch identifier.
    pub dispatch_id: u64,
    /// Workgroup coordinates `[x, y, z]`.
    pub workgroup: [u32; 3],
    /// Local invocation coordinates `[x, y, z]`.
    pub invocation: [u32; 3],
    /// Buffer/binding name.
    pub buffer: String,
    /// Element or byte offset inside `buffer`.
    pub offset: u64,
    /// Address space label (`storage`, `workgroup`).
    pub space: String,
    /// Bytes before write.
    pub prev_bytes: Vec<u8>,
    /// Bytes after write.
    pub new_bytes: Vec<u8>,
    /// Source location label.
    pub loc: SourceLoc,
}

/// Adapt a [`SessionTrace`] (`SLMRUN01`, native checkpoint ring, or replay session).
pub fn from_session_trace(
    session: &SessionTrace,
    engine: ExecutionEngine,
    coverage: CoverageStatus,
) -> Timeline {
    let mut events = Vec::with_capacity(session.ops.len());
    let mut flows = Vec::new();
    let mut prev_task: Option<u32> = None;
    let mut last_write_for_field = HashMap::<String, usize>::new();
    let mut last_event_on_task = HashMap::<u32, usize>::new();

    for (i, op) in session.ops.iter().enumerate() {
        let (task_id, step, loc, call_stack, kind, is_secret) = match op {
            TraceOp::Write(w) => {
                let scalar = session.scalars.get(&w.step);
                let prev_bytes = scalar
                    .and_then(|s| s.before)
                    .map_or_else(Vec::new, Scalar::bytes);
                let wmeta = WriteMeta {
                    addr: Some(w.addr),
                    field_path: w.field_path.clone(),
                    frame: scalar.map_or(0, |s| s.frame),
                    owner: scalar.map_or(0, |s| s.owner),
                    slot: scalar.map_or(0, |s| s.slot),
                    prev_bytes,
                    new_bytes: w.new_bytes.clone(),
                    before: scalar.and_then(|s| s.before),
                    after: scalar.map(|s| s.after),
                    db: None,
                    kernel: None,
                };
                if let Some(fp) = &w.field_path {
                    if let Some(&prev_idx) = last_write_for_field.get(fp) {
                        flows.push(ValueFlowEdge {
                            from_event: prev_idx,
                            to_event: i,
                            kind: FlowKind::CopyAssign,
                            note: format!("overwrite {fp}"),
                        });
                    }
                    last_write_for_field.insert(fp.clone(), i);
                }
                (w.task_id, w.step, w.loc.clone(), w.call_stack.clone(), EventKind::Write(Box::new(wmeta)), false)
            }
            TraceOp::Cap(c) => (
                c.task_id,
                c.step,
                SourceLoc::new("<cap>", 0, 0, &c.capability),
                Vec::new(),
                EventKind::Cap {
                    capability: c.capability.clone(),
                    method: c.method.clone(),
                    args: c.canonical_args.clone(),
                    outcome: c.outcome.clone(),
                    is_secret: c.is_secret,
                },
                c.is_secret,
            ),
            TraceOp::TaskSwitch { step, task_id } => {
                let from_task = prev_task;
                prev_task = Some(*task_id);
                (
                    *task_id,
                    *step,
                    SourceLoc::new("<sched>", 0, 0, "switch"),
                    Vec::new(),
                    EventKind::TaskSwitch {
                        from_task,
                        to_task: *task_id,
                    },
                    false,
                )
            }
            TraceOp::Trap(t) => {
                if let Some(&prev_idx) = last_event_on_task.get(&t.task_id) {
                    flows.push(ValueFlowEdge {
                        from_event: prev_idx,
                        to_event: i,
                        kind: FlowKind::TrapOrigin,
                        note: t.message.clone(),
                    });
                }
                (
                    t.task_id,
                    t.step,
                    t.loc.clone(),
                    vec![t.loc.clone()],
                    EventKind::Trap {
                        kind: t.kind,
                        message: t.message.clone(),
                    },
                    false,
                )
            }
        };
        last_event_on_task.insert(task_id, i);
        events.push(TimelineEvent {
            event_idx: i,
            step,
            task_id,
            engine,
            loc,
            call_stack,
            kind,
            is_secret,
        });
    }

    let meta = TimelineMeta {
        session_id: session.metadata.session_id.clone(),
        engine,
        coverage,
        mem_len: session.initial_mem.len(),
        seed: session.metadata.seed,
        native_interleavings_missing: engine == ExecutionEngine::Native,
        secrets: session.metadata.secrets.clone(),
    };
    Timeline::from_parts_with_mem(meta, session.initial_mem.clone(), events, flows, 1024, 32)
}

/// Adapt a live or recorded [`VmTrace`] directly with exact scalar values and spans.
pub fn from_vm_trace(module: &MirModule, trace: &VmTrace, sources: &SourceMap) -> Timeline {
    let coverage = if trace.redacted {
        CoverageStatus::Redacted {
            fields: vec!["module_contains_secrets".to_owned()],
        }
    } else if !trace.active {
        CoverageStatus::Unavailable {
            reason: "vm trace inactive".to_owned(),
        }
    } else if trace.truncated {
        CoverageStatus::Truncated {
            reason: "vm trace hit MAX_OBSERVATIONS".to_owned(),
        }
    } else {
        CoverageStatus::Complete
    };

    let mut events = Vec::with_capacity(trace.events.len());
    let mut flows = Vec::new();
    let mut last_by_slot = HashMap::<(u64, u32, String), usize>::new();

    for (i, obs) in trace.events.iter().enumerate() {
        let step = (i as u64) + 1;
        match obs {
            Observation::Store {
                task_id,
                frame,
                object,
                function,
                span,
                before,
                after,
                ..
            } => {
                let func = module
                    .functions
                    .get(function.index())
                    .map_or("?", |f| f.name.as_str());
                let loc = sources
                    .locate(Span::new(FileId(span.file), span.start, span.end))
                    .map_or_else(
                        || SourceLoc::new("<unknown>", 0, 0, func),
                        |(sf, lc, _)| SourceLoc::new(sf.name(), lc.line as u32, lc.column as u32, func),
                    );
                let key = (object.frame, object.slot, object.name.clone());
                if let Some(&prev_idx) = last_by_slot.get(&key) {
                    flows.push(ValueFlowEdge {
                        from_event: prev_idx,
                        to_event: i,
                        kind: FlowKind::CopyAssign,
                        note: format!("slot {} updated", object.name),
                    });
                }
                last_by_slot.insert(key, i);
                events.push(TimelineEvent {
                    event_idx: i,
                    step,
                    task_id: *task_id,
                    engine: ExecutionEngine::Vm,
                    call_stack: vec![loc.clone()],
                    loc,
                    kind: EventKind::Write(Box::new(WriteMeta {
                        addr: None,
                        field_path: Some(object.name.clone()),
                        frame: *frame,
                        owner: object.frame,
                        slot: object.slot,
                        prev_bytes: before.map_or_else(Vec::new, Scalar::bytes),
                        new_bytes: after.bytes(),
                        before: *before,
                        after: Some(*after),
                        db: None,
                        kernel: None,
                    })),
                    is_secret: false,
                });
            }
            Observation::Provider {
                task_id,
                cap,
                method,
                arguments,
                outcome,
            } => {
                events.push(TimelineEvent {
                    event_idx: i,
                    step,
                    task_id: *task_id,
                    engine: ExecutionEngine::Vm,
                    loc: SourceLoc::new("<cap>", 0, 0, cap),
                    call_stack: Vec::new(),
                    kind: EventKind::Cap {
                        capability: cap.clone(),
                        method: method.clone(),
                        args: arguments.clone(),
                        outcome: outcome.clone(),
                        is_secret: false,
                    },
                    is_secret: false,
                });
            }
        }
    }

    Timeline::new(
        TimelineMeta {
            session_id: module.name.clone(),
            engine: ExecutionEngine::Vm,
            coverage,
            mem_len: 0,
            seed: 0,
            native_interleavings_missing: false,
            secrets: Vec::new(),
        },
        events,
        flows,
    )
}

/// Adapt a `SLMRUN02` [`RequestArchive`] including database row prestates, delta
/// intents, transaction commit/rollback/uncertain outcomes, and causal links.
pub fn from_request_archive(
    archive: &RequestArchive,
    engine: ExecutionEngine,
) -> Result<Timeline, TimelineError> {
    let mut events = Vec::new();
    let mut flows = Vec::new();
    let mut req_start_event = HashMap::<String, usize>::new();
    let mut tx_events = HashMap::<u64, Vec<usize>>::new();
    let mut has_gap = false;

    for ev in &archive.events {
        let loc = match &ev.span {
            Some(sp) => SourceLoc::new(
                &sp.file,
                sp.line,
                sp.col,
                ev.callers.first().map_or("", String::as_str),
            ),
            None => SourceLoc::new(
                "<slimerun02>",
                0,
                0,
                ev.callers.first().map_or(ev.kind.as_str(), String::as_str),
            ),
        };
        let call_stack: Vec<SourceLoc> = ev
            .callers
            .iter()
            .map(|c| SourceLoc::new(&loc.file, loc.line, loc.col, c))
            .collect();
        let tx_id = ev.handle.map_or(0, |h| h.pack());

        match ev.kind {
            RunEventKind::RequestStart => {
                let idx = events.len();
                req_start_event.insert(ev.request_id.clone(), idx);
                events.push(TimelineEvent {
                    event_idx: idx,
                    step: ev.seq,
                    task_id: ev.task_id,
                    engine,
                    loc,
                    call_stack,
                    kind: EventKind::Note {
                        label: "request_start".to_owned(),
                        detail: ev.request_id.clone(),
                    },
                    is_secret: false,
                });
            }
            RunEventKind::TxPrestate | RunEventKind::TxCommitIntent => {
                let is_pre = ev.kind == RunEventKind::TxPrestate;
                let mut row_entries: Vec<(String, u64, DeltaRow)> = Vec::new();
                let tables = ev
                    .payload
                    .get("tables")
                    .and_then(Json::as_arr)
                    .unwrap_or(&[]);
                for t in tables {
                    let table_name = t
                        .get("table")
                        .and_then(Json::as_str)
                        .ok_or_else(|| TimelineError::new("E_SLMRUN02", "table entry missing name"))?;
                    let conn = t.get("connection").and_then(Json::as_u64).unwrap_or(0);
                    let row_items: Vec<DeltaRow> =
                        if let Some(delta) = t.get("delta").and_then(Json::as_arr) {
                            extract_delta_rows(delta)?
                        } else if let Ok(pre) = TablePrestate::from_json(t) {
                            let op = if is_pre { DbRowOp::Snapshot } else { DbRowOp::Put };
                            let mut out = Vec::new();
                            for row in &pre.rows {
                                let row_key = row.pk.clone();
                                if row.cols.is_empty() {
                                    out.push(DeltaRow {
                                        row_key,
                                        op,
                                        col: None,
                                        bytes: Vec::new(),
                                    });
                                } else {
                                    for (col, val) in &row.cols {
                                        out.push(DeltaRow {
                                            row_key: row_key.clone(),
                                            op,
                                            col: Some(col.clone()),
                                            bytes: val.display_compact().into_bytes(),
                                        });
                                    }
                                }
                            }
                            out
                        } else {
                            Vec::new()
                        };
                    for item in row_items {
                        row_entries.push((table_name.to_owned(), conn, item));
                    }
                }
                if let Some(writes) = ev.payload.get("writes").and_then(Json::as_arr) {
                    for wj in writes {
                        let sw = StagedWrite::from_json(wj)
                            .map_err(|e| TimelineError::new("E_SLMRUN02", e))?;
                        let op = parse_db_row_op(&sw.op);
                        if op == DbRowOp::Remove || sw.cols.is_empty() {
                            row_entries.push((
                                sw.table,
                                0,
                                DeltaRow {
                                    row_key: sw.pk,
                                    op,
                                    col: None,
                                    bytes: Vec::new(),
                                },
                            ));
                        } else {
                            for (col, val) in sw.cols {
                                row_entries.push((
                                    sw.table.clone(),
                                    0,
                                    DeltaRow {
                                        row_key: sw.pk.clone(),
                                        op,
                                        col: Some(col),
                                        bytes: val.display_compact().into_bytes(),
                                    },
                                ));
                            }
                        }
                    }
                }
                let effective_tx_id = if ev.handle.is_none() && !is_pre {
                    u64::MAX.saturating_sub(ev.seq)
                } else {
                    tx_id
                };
                for (table_name, conn, DeltaRow { row_key, op, col, bytes: new_bytes }) in row_entries {
                    let idx = events.len();
                    let field_path = match &col {
                        Some(c) => format!("db:{table_name}#{row_key}.{c}"),
                        None => format!("db:{table_name}#{row_key}"),
                    };
                    if let Some(&req_idx) = req_start_event.get(&ev.request_id) {
                        flows.push(ValueFlowEdge {
                            from_event: req_idx,
                            to_event: idx,
                            kind: FlowKind::DbRowWrite,
                            note: format!("request {} -> {field_path}", ev.request_id),
                        });
                    }
                    if let Some(prev_tx_ev) =
                        tx_events.get(&effective_tx_id).and_then(|v| v.last()).copied()
                    {
                        if !is_pre {
                            flows.push(ValueFlowEdge {
                                from_event: prev_tx_ev,
                                to_event: idx,
                                kind: FlowKind::DbRowWrite,
                                note: format!("tx {effective_tx_id} staged {field_path}"),
                            });
                        }
                    }
                    tx_events.entry(effective_tx_id).or_default().push(idx);
                    events.push(TimelineEvent {
                        event_idx: idx,
                        step: ev.seq,
                        task_id: ev.task_id,
                        engine,
                        loc: loc.clone(),
                        call_stack: call_stack.clone(),
                        kind: EventKind::Write(Box::new(WriteMeta {
                            addr: None,
                            field_path: Some(field_path),
                            frame: 0,
                            owner: 0,
                            slot: 0,
                            prev_bytes: Vec::new(),
                            new_bytes,
                            before: None,
                            after: None,
                            db: Some(DbRowMeta {
                                table: table_name,
                                row_key,
                                column: col,
                                tx_id: effective_tx_id,
                                connection: conn,
                                op,
                                outcome: if is_pre {
                                    DbTxOutcome::Committed
                                } else {
                                    DbTxOutcome::Pending
                                },
                            }),
                            kernel: None,
                        })),
                        is_secret: false,
                    });
                }
            }
            RunEventKind::TxOutcome => {
                if ev.handle.is_none() {
                    events.push(TimelineEvent {
                        event_idx: events.len(),
                        step: ev.seq,
                        task_id: ev.task_id,
                        engine,
                        loc,
                        call_stack,
                        kind: EventKind::Note {
                            label: "tx_outcome_unhandled".to_owned(),
                            detail: ev.payload.to_compact(),
                        },
                        is_secret: false,
                    });
                    continue;
                }
                let raw_out = ev
                    .payload
                    .get("outcome")
                    .and_then(Json::as_str)
                    .unwrap_or("uncertain");
                let outcome = match raw_out {
                    "committed" => DbTxOutcome::Committed,
                    "rolled_back" => DbTxOutcome::RolledBack,
                    _ => DbTxOutcome::Uncertain,
                };
                let idx = events.len();
                if let Some(list) = tx_events.get(&tx_id) {
                    for &prev in list {
                        flows.push(ValueFlowEdge {
                            from_event: prev,
                            to_event: idx,
                            kind: FlowKind::DbTxCommit,
                            note: format!("tx {tx_id} {raw_out}"),
                        });
                    }
                }
                events.push(TimelineEvent {
                    event_idx: idx,
                    step: ev.seq,
                    task_id: ev.task_id,
                    engine,
                    loc,
                    call_stack,
                    kind: EventKind::DbTxBoundary {
                        tx_id,
                        connection: 0,
                        outcome,
                        detail: raw_out.to_owned(),
                    },
                    is_secret: false,
                });
            }
            RunEventKind::RecordGap => {
                has_gap = true;
                events.push(TimelineEvent {
                    event_idx: events.len(),
                    step: ev.seq,
                    task_id: ev.task_id,
                    engine,
                    loc,
                    call_stack,
                    kind: EventKind::Note {
                        label: "record_gap".to_owned(),
                        detail: ev.payload.to_compact(),
                    },
                    is_secret: false,
                });
            }
            RunEventKind::ChanSend | RunEventKind::ChanRecv => {
                let ch = ev
                    .payload
                    .get("channel")
                    .and_then(Json::as_str)
                    .unwrap_or("chan")
                    .to_owned();
                let is_send = ev.kind == RunEventKind::ChanSend;
                events.push(TimelineEvent {
                    event_idx: events.len(),
                    step: ev.seq,
                    task_id: ev.task_id,
                    engine,
                    loc,
                    call_stack,
                    kind: EventKind::ChannelTransfer {
                        channel: ch,
                        from_task: ev.task_id,
                        to_task: None,
                        is_send,
                        value_summary: ev.payload.to_compact(),
                    },
                    is_secret: false,
                });
            }
            RunEventKind::CapCall => {
                let cap = ev
                    .payload
                    .get("cap")
                    .and_then(Json::as_str)
                    .unwrap_or("cap")
                    .to_owned();
                let method = ev
                    .payload
                    .get("method")
                    .and_then(Json::as_str)
                    .unwrap_or("call")
                    .to_owned();
                let outcome = ev
                    .payload
                    .get("outcome")
                    .map(Json::to_compact)
                    .unwrap_or_else(|| "ok".to_owned());
                let idx = events.len();
                if let Some(&req_idx) = req_start_event.get(&ev.request_id) {
                    flows.push(ValueFlowEdge {
                        from_event: req_idx,
                        to_event: idx,
                        kind: FlowKind::CapEffect,
                        note: format!("{cap}.{method}"),
                    });
                }
                events.push(TimelineEvent {
                    event_idx: idx,
                    step: ev.seq,
                    task_id: ev.task_id,
                    engine,
                    loc,
                    call_stack,
                    kind: EventKind::Cap {
                        capability: cap,
                        method,
                        args: ev.payload.get("args").map_or_else(String::new, Json::to_compact),
                        outcome,
                        is_secret: false,
                    },
                    is_secret: false,
                });
            }
            _ => {
                events.push(TimelineEvent {
                    event_idx: events.len(),
                    step: ev.seq,
                    task_id: ev.task_id,
                    engine,
                    loc,
                    call_stack,
                    kind: EventKind::Note {
                        label: ev.kind.as_str().to_owned(),
                        detail: ev.payload.to_compact(),
                    },
                    is_secret: false,
                });
            }
        }
    }

    let coverage = if archive.truncated_tail {
        CoverageStatus::Truncated {
            reason: "SLMRUN02 truncated tail".to_owned(),
        }
    } else if !archive.header.redacted_fields.is_empty() {
        CoverageStatus::Redacted {
            fields: archive.header.redacted_fields.clone(),
        }
    } else if !archive.header.complete
        || archive.header.dropped_events > 0
        || archive.header.dropped_bytes > 0
        || archive.header.excluded_requests > 0
        || has_gap
    {
        CoverageStatus::Partial {
            reason: archive.header.incomplete_reason.clone().unwrap_or_else(|| {
                format!(
                    "dropped_events={} dropped_bytes={} excluded_requests={} has_gap={has_gap}",
                    archive.header.dropped_events,
                    archive.header.dropped_bytes,
                    archive.header.excluded_requests
                )
            }),
        }
    } else {
        CoverageStatus::Complete
    };

    Ok(Timeline::new(
        TimelineMeta {
            session_id: archive.header.handler_fn.clone(),
            engine,
            coverage,
            mem_len: 0,
            seed: archive.header.seed,
            native_interleavings_missing: engine == ExecutionEngine::Native,
            secrets: Vec::new(),
        },
        events,
        flows,
    ))
}

struct DeltaRow {
    row_key: String,
    op: DbRowOp,
    col: Option<String>,
    bytes: Vec<u8>,
}

fn parse_db_row_op(s: &str) -> DbRowOp {
    match s {
        "remove" | "delete" => DbRowOp::Remove,
        "update" | "upsert" => DbRowOp::Update,
        "snapshot" => DbRowOp::Snapshot,
        _ => DbRowOp::Put,
    }
}

fn extract_delta_rows(delta: &[Json]) -> Result<Vec<DeltaRow>, TimelineError> {
    let mut out = Vec::new();
    for row in delta {
        let row_key = row
            .get("pk")
            .or_else(|| row.get("rowid"))
            .map(|v| v.as_str().map_or_else(|| v.to_compact(), str::to_owned))
            .unwrap_or_else(|| "0".to_owned());
        let op = row
            .get("op")
            .and_then(Json::as_str)
            .map_or(DbRowOp::Put, parse_db_row_op);
        if op == DbRowOp::Remove {
            out.push(DeltaRow {
                row_key,
                op,
                col: None,
                bytes: Vec::new(),
            });
            continue;
        }
        if let Some(cols) = row.get("cols").and_then(Json::as_obj) {
            for (col, val) in cols {
                let bytes = DbCell::from_json(val)
                    .map_or_else(|_| val.to_compact(), |c| c.display_compact())
                    .into_bytes();
                out.push(DeltaRow {
                    row_key: row_key.clone(),
                    op,
                    col: Some(col.clone()),
                    bytes,
                });
            }
        } else {
            out.push(DeltaRow {
                row_key,
                op,
                col: None,
                bytes: row.to_compact().into_bytes(),
            });
        }
    }
    Ok(out)
}

/// Adapt a `T03` [`OfflineDecisionBundle`] (`SLMOFF01`), preserving causal dependencies
/// and honest non-exhaustive/truncated/redacted coverage flags.
pub fn from_offline_bundle(bundle: &OfflineDecisionBundle) -> Result<Timeline, TimelineError> {
    bundle
        .validate()
        .map_err(|e| TimelineError::new("E_SLMOFF01", e.to_string()))?;
    let mut seq_to_idx = HashMap::<u64, usize>::with_capacity(bundle.effects.len());
    let mut events = Vec::with_capacity(bundle.effects.len());
    let mut flows = Vec::new();
    let native_missing = matches!(
        bundle.schedule.model,
        ScheduleModel::NativeInterleaving { .. }
    ) || matches!(
        bundle.completeness,
        Completeness::NativeInterleavingsUnobserved { .. }
    );

    for eff in &bundle.effects {
        let i = events.len();
        seq_to_idx.insert(eff.seq, i);
        let outcome_str = match &eff.outcome {
            Ok(v) => format!("{v:?}"),
            Err(trap) => format!("TRAP({trap:?})"),
        };
        let loc = SourceLoc::new("<slmoff01>", eff.seq as u32, 1, format!("{}.{}", eff.cap, eff.method));
        let kind = if eff.is_write {
            let db = eff.resource_key.as_deref().and_then(|key| {
                let mut meta = parse_db_resource_key(key, eff.seq)?;
                meta.outcome = if eff.outcome.is_ok() {
                    DbTxOutcome::Committed
                } else {
                    DbTxOutcome::RolledBack
                };
                Some(meta)
            });
            EventKind::Write(Box::new(WriteMeta {
                addr: None,
                field_path: eff
                    .resource_key
                    .clone()
                    .or_else(|| Some(format!("{}.{}", eff.cap, eff.method))),
                frame: 0,
                owner: 0,
                slot: 0,
                prev_bytes: Vec::new(),
                new_bytes: outcome_str.into_bytes(),
                before: None,
                after: None,
                db,
                kernel: None,
            }))
        } else {
            EventKind::Cap {
                capability: eff.cap.clone(),
                method: eff.method.clone(),
                args: format!("{:?}", eff.args),
                outcome: outcome_str,
                is_secret: false,
            }
        };
        events.push(TimelineEvent {
            event_idx: i,
            step: eff.seq,
            task_id: eff.task_id,
            engine: ExecutionEngine::Vm,
            call_stack: vec![loc.clone()],
            loc,
            kind,
            is_secret: false,
        });
        if bundle.failing_seq == Some(eff.seq) || eff.outcome.is_err() {
            let trap_idx = events.len();
            let trap_kind = match &eff.outcome {
                Err(slime_mir::TrapCode::OutOfBounds) => TrapKind::Bounds,
                Err(slime_mir::TrapCode::IntegerOverflow) => TrapKind::Overflow,
                Err(slime_mir::TrapCode::DivideByZero) => TrapKind::DivZero,
                Err(slime_mir::TrapCode::AssertFailed) => TrapKind::Assertion,
                _ => TrapKind::Panic,
            };
            let msg = bundle
                .expected_failure
                .clone()
                .unwrap_or_else(|| format!("{}.{} failed at seq {}", eff.cap, eff.method, eff.seq));
            flows.push(ValueFlowEdge {
                from_event: i,
                to_event: trap_idx,
                kind: FlowKind::TrapOrigin,
                note: msg.clone(),
            });
            events.push(TimelineEvent {
                event_idx: trap_idx,
                step: eff.seq,
                task_id: eff.task_id,
                engine: ExecutionEngine::Vm,
                call_stack: Vec::new(),
                loc: SourceLoc::new("<slmoff01>", eff.seq as u32, 1, format!("{}.{}", eff.cap, eff.method)),
                kind: EventKind::Trap {
                    kind: trap_kind,
                    message: msg,
                },
                is_secret: false,
            });
        }
    }

    for eff in &bundle.effects {
        let Some(&to_idx) = seq_to_idx.get(&eff.seq) else {
            continue;
        };
        for &dep in &eff.causal_deps {
            if let Some(&from_idx) = seq_to_idx.get(&dep) {
                let fkind = if events[from_idx].task_id != events[to_idx].task_id {
                    FlowKind::ChannelHandoff
                } else if matches!(&events[to_idx].kind, EventKind::Write(w) if w.db.is_some()) {
                    FlowKind::DbRowWrite
                } else {
                    FlowKind::CapEffect
                };
                flows.push(ValueFlowEdge {
                    from_event: from_idx,
                    to_event: to_idx,
                    kind: fkind,
                    note: format!("dep seq {dep} -> {}", eff.seq),
                });
            }
        }
    }

    let coverage = match &bundle.completeness {
        Completeness::Complete if !native_missing => CoverageStatus::Complete,
        Completeness::Complete => CoverageStatus::Partial {
            reason: "native interleavings unobserved".to_owned(),
        },
        Completeness::Truncated { reason } => CoverageStatus::Truncated {
            reason: reason.clone(),
        },
        Completeness::Redacted { fields } => CoverageStatus::Redacted {
            fields: fields.clone(),
        },
        Completeness::NativeInterleavingsUnobserved { reason } => CoverageStatus::Partial {
            reason: reason.clone(),
        },
    };

    Ok(Timeline::new(
        TimelineMeta {
            session_id: bundle.scenario.clone(),
            engine: ExecutionEngine::Vm,
            coverage,
            mem_len: 0,
            seed: bundle.seed,
            native_interleavings_missing: native_missing,
            secrets: Vec::new(),
        },
        events,
        flows,
    ))
}

fn parse_db_resource_key(key: &str, tx_id: u64) -> Option<DbRowMeta> {
    let rest = key.strip_prefix("db:")?;
    let (table, tail) = rest.split_once('#')?;
    let (row_key, col) = match tail.split_once('.') {
        Some((r, c)) => (r.to_owned(), Some(c.to_owned())),
        None => (tail.to_owned(), None),
    };
    Some(DbRowMeta {
        table: table.to_owned(),
        row_key,
        column: col,
        tx_id,
        connection: 0,
        op: DbRowOp::Put,
        outcome: DbTxOutcome::Pending,
    })
}

/// Adapt a `T01` [`IdentityTrace`] (`SLMEID01`), keeping its engine, causal DAG,
/// distinct child task identities, non-write event kinds, and strict coverage honesty.
pub fn from_identity_trace(trace: &IdentityTrace) -> Result<Timeline, TimelineError> {
    use slime_replay::identity::OperationKind;

    trace
        .validate()
        .map_err(|e| TimelineError::new("E_SLMEID01", e.to_string()))?;
    let mut key_to_idx = HashMap::<String, usize>::with_capacity(trace.events.len());
    let mut task_map = HashMap::<String, u32>::new();
    let mut used_tids = std::collections::BTreeSet::<u32>::new();
    let mut next_child_tid: u32 = 1;
    let mut events = Vec::with_capacity(trace.events.len());

    // Reserve root task IDs first so child tasks never collide with a root task.
    for ev in &trace.events {
        if ev.id.task.spawn_path.is_empty() {
            let root = ev.id.task.root_id as u32;
            task_map.entry(ev.id.task.canonical_id()).or_insert_with(|| {
                used_tids.insert(root);
                root
            });
        }
    }

    for (i, ev) in trace.events.iter().enumerate() {
        key_to_idx.insert(ev.logical_key(), i);
        let task_key = ev.id.task.canonical_id();
        let task_id = *task_map.entry(task_key).or_insert_with(|| {
            while used_tids.contains(&next_child_tid) {
                next_child_tid = next_child_tid.saturating_add(1);
            }
            let assigned = next_child_tid;
            used_tids.insert(assigned);
            next_child_tid = next_child_tid.saturating_add(1);
            assigned
        });
        let loc = SourceLoc::new(
            &ev.span.file_label,
            ev.span.line,
            ev.span.col,
            &ev.id.op.func,
        );
        let is_secret = matches!(
            ev.data_class,
            DataClass::Omitted(slime_replay::identity::OmissionReason::Redacted)
        );
        let res_tx_id = ev.resource.as_ref().map_or(0, |r| r.handle.pack());
        let kind = match ev.id.op.kind {
            OperationKind::LocalStore => {
                let db = ev.resource.as_ref().and_then(|r| {
                    if matches!(
                        r.family,
                        ResourceFamily::DbConn | ResourceFamily::DbStmt | ResourceFamily::DbTx
                    ) {
                        parse_db_resource_key(&r.logical_name, res_tx_id)
                    } else {
                        None
                    }
                });
                let kernel = ev.resource.as_ref().and_then(|r| {
                    if r.family == ResourceFamily::DeviceBuffer {
                        Some(KernelMeta {
                            kernel: ev.id.op.func.clone(),
                            dispatch_id: 1,
                            workgroup: [0, 0, 0],
                            invocation: [0, 0, 0],
                            buffer: r.logical_name.clone(),
                            offset: 0,
                            space: "storage".to_owned(),
                        })
                    } else {
                        None
                    }
                });
                EventKind::Write(Box::new(WriteMeta {
                    addr: None,
                    field_path: Some(ev.id.op.target.clone()),
                    frame: 0,
                    owner: 0,
                    slot: 0,
                    prev_bytes: Vec::new(),
                    new_bytes: ev
                        .value_encoding
                        .as_deref()
                        .unwrap_or("")
                        .as_bytes()
                        .to_vec(),
                    before: None,
                    after: ev.value_encoding.as_deref().and_then(Scalar::decode),
                    db,
                    kernel,
                }))
            }
            OperationKind::RunEvent(RunEventKind::TxPrestate | RunEventKind::TxCommitIntent) => {
                let is_pre = matches!(
                    ev.id.op.kind,
                    OperationKind::RunEvent(RunEventKind::TxPrestate)
                );
                let db = ev
                    .resource
                    .as_ref()
                    .and_then(|r| parse_db_resource_key(&r.logical_name, res_tx_id))
                    .map(|mut m| {
                        m.op = if is_pre { DbRowOp::Snapshot } else { DbRowOp::Put };
                        m.outcome = if is_pre {
                            DbTxOutcome::Committed
                        } else {
                            DbTxOutcome::Pending
                        };
                        m
                    });
                EventKind::Write(Box::new(WriteMeta {
                    addr: None,
                    field_path: Some(ev.id.op.target.clone()),
                    frame: 0,
                    owner: 0,
                    slot: 0,
                    prev_bytes: Vec::new(),
                    new_bytes: ev
                        .value_encoding
                        .as_deref()
                        .unwrap_or("")
                        .as_bytes()
                        .to_vec(),
                    before: None,
                    after: ev.value_encoding.as_deref().and_then(Scalar::decode),
                    db,
                    kernel: None,
                }))
            }
            OperationKind::RunEvent(RunEventKind::TxOutcome) => {
                let outcome = match ev.value_encoding.as_deref() {
                    Some("committed") => DbTxOutcome::Committed,
                    Some("rolled_back") => DbTxOutcome::RolledBack,
                    _ => DbTxOutcome::Uncertain,
                };
                EventKind::DbTxBoundary {
                    tx_id: res_tx_id,
                    connection: 0,
                    outcome,
                    detail: ev.value_encoding.clone().unwrap_or_default(),
                }
            }
            OperationKind::RunEvent(RunEventKind::ChanSend | RunEventKind::ChanRecv) => {
                let is_send = matches!(
                    ev.id.op.kind,
                    OperationKind::RunEvent(RunEventKind::ChanSend)
                );
                EventKind::ChannelTransfer {
                    channel: ev.id.op.target.clone(),
                    from_task: task_id,
                    to_task: None,
                    is_send,
                    value_summary: ev.value_encoding.clone().unwrap_or_default(),
                }
            }
            OperationKind::RunEvent(RunEventKind::CapCall | RunEventKind::FsMetaRef | RunEventKind::Cancel) => {
                EventKind::Cap {
                    capability: ev
                        .resource
                        .as_ref()
                        .map_or_else(|| "cap".to_owned(), |r| r.family.as_str().to_owned()),
                    method: ev.id.op.target.clone(),
                    args: String::new(),
                    outcome: ev.value_encoding.clone().unwrap_or_default(),
                    is_secret,
                }
            }
            OperationKind::RunEvent(other) => EventKind::Note {
                label: other.as_str().to_owned(),
                detail: ev.id.op.target.clone(),
            },
        };
        events.push(TimelineEvent {
            event_idx: i,
            step: ev.id.logical_seq,
            task_id,
            engine: trace.manifest.engine,
            call_stack: vec![loc.clone()],
            loc,
            kind,
            is_secret,
        });
    }

    let mut flows = Vec::with_capacity(trace.causal_edges.len());
    for edge in &trace.causal_edges {
        if let (Some(&from), Some(&to)) = (key_to_idx.get(&edge.from), key_to_idx.get(&edge.to)) {
            let fkind = match edge.kind {
                CausalEdgeKind::SpawnChild | CausalEdgeKind::JoinChild => FlowKind::TaskSpawn,
                CausalEdgeKind::ChannelSendRecv | CausalEdgeKind::WakeWaiter => {
                    FlowKind::ChannelHandoff
                }
                CausalEdgeKind::RequestToTx | CausalEdgeKind::TxToResponse => FlowKind::DbRowWrite,
                CausalEdgeKind::TxIntentToOutcome => FlowKind::DbTxCommit,
                CausalEdgeKind::WriteToRead | CausalEdgeKind::LockHandoff => FlowKind::SharedMemory,
                CausalEdgeKind::ProgramOrder | CausalEdgeKind::CancelPropagate => {
                    FlowKind::CopyAssign
                }
            };
            flows.push(ValueFlowEdge {
                from_event: from,
                to_event: to,
                kind: fkind,
                note: edge.kind.as_str().to_owned(),
            });
        }
    }

    let m = &trace.manifest;
    let coverage = if m.truncated {
        CoverageStatus::Truncated {
            reason: "SLMEID01 manifest truncated".to_owned(),
        }
    } else if !m.redacted_fields.is_empty() {
        CoverageStatus::Redacted {
            fields: m.redacted_fields.clone(),
        }
    } else if !m.is_truly_complete() {
        CoverageStatus::Partial {
            reason: format!(
                "dropped={} omitted={} sampled={}",
                m.dropped_events,
                m.omitted_families.len(),
                m.sampled_families.len()
            ),
        }
    } else {
        CoverageStatus::Complete
    };

    Ok(Timeline::new(
        TimelineMeta {
            session_id: m.build_id.clone(),
            engine: m.engine,
            coverage,
            mem_len: 0,
            seed: 0,
            native_interleavings_missing: m.engine == ExecutionEngine::Native,
            secrets: Vec::new(),
        },
        events,
        flows,
    ))
}

/// Step a live [`GpuKernelDebugger`] workgroup to completion and capture every
/// storage/workgroup write and barrier into a [`Timeline`] (`ExecutionEngine::Gpu`).
pub fn record_gpu_debugger(
    dbg: &mut GpuKernelDebugger<'_>,
    dispatch_id: u64,
) -> Result<Timeline, String> {
    let kernel = dbg.entry_name().to_owned();
    let mut prev_globals = dbg.globals();
    let mut prev_wg = dbg.workgroup_storage();
    let mut events = Vec::new();
    let mut flows = Vec::new();
    let mut last_write_for_buf = HashMap::<(String, String, u64), usize>::new();
    let mut next_step = 0u64;

    loop {
        let inv_views = dbg.invocations();
        let outcome = dbg.step_one().map_err(|e| format!("{e:?}"))?;
        match outcome {
            KernelStepOutcome::Barrier { inv_id, barrier } => {
                next_step += 1;
                let wg = inv_views
                    .iter()
                    .find(|v| v.inv_id == inv_id)
                    .map_or([0, 0, 0], |v| v.workgroup);
                events.push(TimelineEvent {
                    event_idx: events.len(),
                    step: next_step,
                    task_id: inv_id,
                    engine: ExecutionEngine::Gpu,
                    loc: SourceLoc::new("<gpu>", next_step as u32, 1, &kernel),
                    call_stack: Vec::new(),
                    kind: EventKind::KernelBarrier {
                        kernel: kernel.clone(),
                        dispatch_id,
                        workgroup: wg,
                        barrier: format!("{barrier:?}"),
                    },
                    is_secret: false,
                });
            }
            KernelStepOutcome::Stepped {
                inv_id,
                stmt_desc,
                ..
            } => {
                let (wg, local_id) = inv_views
                    .iter()
                    .find(|v| v.inv_id == inv_id)
                    .map_or(([0, 0, 0], [0, 0, 0]), |v| (v.workgroup, v.local_id));
                let cur_globals = dbg.globals();
                diff_gpu_map(
                    &kernel,
                    dispatch_id,
                    wg,
                    local_id,
                    inv_id,
                    &mut next_step,
                    &stmt_desc,
                    "storage",
                    &prev_globals,
                    &cur_globals,
                    &mut events,
                    &mut flows,
                    &mut last_write_for_buf,
                );
                prev_globals = cur_globals;

                let cur_wg = dbg.workgroup_storage();
                diff_gpu_map(
                    &kernel,
                    dispatch_id,
                    wg,
                    local_id,
                    inv_id,
                    &mut next_step,
                    &stmt_desc,
                    "workgroup",
                    &prev_wg,
                    &cur_wg,
                    &mut events,
                    &mut flows,
                    &mut last_write_for_buf,
                );
                prev_wg = cur_wg;
            }
            KernelStepOutcome::Completed { .. } => break,
        }
    }

    Ok(Timeline::new(
        TimelineMeta {
            session_id: format!("gpu:{kernel}#{dispatch_id}"),
            engine: ExecutionEngine::Gpu,
            coverage: CoverageStatus::Complete,
            mem_len: 0,
            seed: 0,
            native_interleavings_missing: false,
            secrets: Vec::new(),
        },
        events,
        flows,
    ))
}

#[allow(clippy::too_many_arguments)]
fn diff_gpu_map(
    kernel: &str,
    dispatch_id: u64,
    workgroup: [u32; 3],
    invocation: [u32; 3],
    inv_id: u32,
    next_step: &mut u64,
    stmt_desc: &str,
    space: &str,
    prev: &BTreeMap<String, OracleValue>,
    curr: &BTreeMap<String, OracleValue>,
    events: &mut Vec<TimelineEvent>,
    flows: &mut Vec<ValueFlowEdge>,
    last_write_for_buf: &mut HashMap<(String, String, u64), usize>,
) {
    for (buf, new_val) in curr {
        let old_val = prev.get(buf);
        if old_val == Some(new_val) {
            continue;
        }
        match (old_val, new_val) {
            (Some(OracleValue::Array(old_arr)), OracleValue::Array(new_arr))
                if old_arr.len() == new_arr.len() =>
            {
                for (off, (ov, nv)) in old_arr.iter().zip(new_arr.iter()).enumerate() {
                    if ov != nv {
                        *next_step += 1;
                        push_gpu_write(
                            kernel,
                            dispatch_id,
                            workgroup,
                            invocation,
                            inv_id,
                            *next_step,
                            stmt_desc,
                            space,
                            buf,
                            off as u64,
                            oracle_bytes(ov),
                            oracle_bytes(nv),
                            events,
                            flows,
                            last_write_for_buf,
                        );
                    }
                }
            }
            (None, OracleValue::Array(new_arr)) => {
                for (off, nv) in new_arr.iter().enumerate() {
                    *next_step += 1;
                    push_gpu_write(
                        kernel,
                        dispatch_id,
                        workgroup,
                        invocation,
                        inv_id,
                        *next_step,
                        stmt_desc,
                        space,
                        buf,
                        off as u64,
                        Vec::new(),
                        oracle_bytes(nv),
                        events,
                        flows,
                        last_write_for_buf,
                    );
                }
            }
            _ => {
                *next_step += 1;
                push_gpu_write(
                    kernel,
                    dispatch_id,
                    workgroup,
                    invocation,
                    inv_id,
                    *next_step,
                    stmt_desc,
                    space,
                    buf,
                    0,
                    old_val.map_or_else(Vec::new, oracle_bytes),
                    oracle_bytes(new_val),
                    events,
                    flows,
                    last_write_for_buf,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_gpu_write(
    kernel: &str,
    dispatch_id: u64,
    workgroup: [u32; 3],
    invocation: [u32; 3],
    inv_id: u32,
    step: u64,
    stmt_desc: &str,
    space: &str,
    buffer: &str,
    offset: u64,
    prev_bytes: Vec<u8>,
    new_bytes: Vec<u8>,
    events: &mut Vec<TimelineEvent>,
    flows: &mut Vec<ValueFlowEdge>,
    last_write_for_buf: &mut HashMap<(String, String, u64), usize>,
) {
    let idx = events.len();
    let key = (space.to_owned(), buffer.to_owned(), offset);
    if let Some(&prev_idx) = last_write_for_buf.get(&key) {
        flows.push(ValueFlowEdge {
            from_event: prev_idx,
            to_event: idx,
            kind: FlowKind::KernelWrite,
            note: format!("{space}:{buffer}[{offset}] overwritten by inv {inv_id}"),
        });
    }
    last_write_for_buf.insert(key, idx);
    let loc = SourceLoc::new("<gpu>", step as u32, inv_id + 1, kernel);
    events.push(TimelineEvent {
        event_idx: idx,
        step,
        task_id: inv_id,
        engine: ExecutionEngine::Gpu,
        call_stack: vec![loc.clone()],
        loc,
        kind: EventKind::Write(Box::new(WriteMeta {
            addr: None,
            field_path: Some(format!("kernel:{kernel}#{dispatch_id}:{buffer}[{offset}]")),
            frame: u64::from(inv_id),
            owner: 0,
            slot: offset as u32,
            prev_bytes,
            new_bytes,
            before: None,
            after: None,
            db: None,
            kernel: Some(KernelMeta {
                kernel: kernel.to_owned(),
                dispatch_id,
                workgroup,
                invocation,
                buffer: buffer.to_owned(),
                offset,
                space: format!("{space}:{stmt_desc}"),
            }),
        })),
        is_secret: false,
    });
}

fn oracle_bytes(v: &OracleValue) -> Vec<u8> {
    match v {
        OracleValue::Unit => Vec::new(),
        OracleValue::Bool(b) => vec![u8::from(*b)],
        OracleValue::I32(n) => n.to_le_bytes().to_vec(),
        OracleValue::U32(n) => n.to_le_bytes().to_vec(),
        OracleValue::F32(f) => f.to_bits().to_le_bytes().to_vec(),
        other => format!("{other:?}").into_bytes(),
    }
}

/// Adapt the JSON format emitted by `crates/slime-wasm/src/rewind.rs::record_trace_json`.
pub fn from_wasm_trace_json(raw_json: &str) -> Result<Timeline, TimelineError> {
    let root = parse_json(raw_json).map_err(|e| TimelineError::new("E_WASM_JSON", e))?;
    let entry = root.get("entry").and_then(JsonValue::as_str).unwrap_or("wasm");
    let truncated = root
        .get("truncated")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let raw_events = root
        .get("events")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| TimelineError::new("E_WASM_JSON", "missing `events` array"))?;

    let mut events = Vec::with_capacity(raw_events.len());
    let mut flows = Vec::new();
    let mut last_by_target = HashMap::<(u64, u32, String), usize>::new();

    let ok_flag = root.get("ok").and_then(JsonValue::as_bool).unwrap_or(true);
    let has_diags = root
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .is_some_and(|d| !d.is_empty());
    let mut last_event_by_task = HashMap::<u32, usize>::new();

    for (i, item) in raw_events.iter().enumerate() {
        let step = item.get("step").and_then(JsonValue::as_u64).unwrap_or((i as u64) + 1);
        let task_id = item.get("task_id").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        let func = item.get("func").and_then(JsonValue::as_str).unwrap_or(entry);
        let line = item.get("line").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        let col = item.get("col").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        let target = item.get("target").and_then(JsonValue::as_str).unwrap_or("?");
        let frame = item.get("frame").and_then(JsonValue::as_u64).unwrap_or(0);
        let owner = item.get("owner_frame").and_then(JsonValue::as_u64).unwrap_or(0);
        let slot = item.get("slot").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        let before = item.get("before").and_then(JsonValue::as_str).and_then(Scalar::decode);
        let after = item.get("after").and_then(JsonValue::as_str).and_then(Scalar::decode);
        let loc = SourceLoc::new(format!("{entry}.slime"), line, col, func);
        let key = (owner, slot, target.to_owned());
        if let Some(&prev_idx) = last_by_target.get(&key) {
            flows.push(ValueFlowEdge {
                from_event: prev_idx,
                to_event: i,
                kind: FlowKind::CopyAssign,
                note: format!("wasm overwrite {target}"),
            });
        }
        last_by_target.insert(key, i);
        last_event_by_task.insert(task_id, i);
        events.push(TimelineEvent {
            event_idx: i,
            step,
            task_id,
            engine: ExecutionEngine::Wasm,
            call_stack: vec![loc.clone()],
            loc,
            kind: EventKind::Write(Box::new(WriteMeta {
                addr: None,
                field_path: Some(target.to_owned()),
                frame,
                owner,
                slot,
                prev_bytes: before.map_or_else(Vec::new, Scalar::bytes),
                new_bytes: after.map_or_else(Vec::new, Scalar::bytes),
                before,
                after,
                db: None,
                kernel: None,
            })),
            is_secret: false,
        });
    }

    if let Some(caps) = root.get("caps").and_then(JsonValue::as_array) {
        for c in caps {
            let cap = c.get("cap").and_then(JsonValue::as_str).unwrap_or("cap");
            let method = c.get("method").and_then(JsonValue::as_str).unwrap_or("call");
            let idx = events.len();
            events.push(TimelineEvent {
                event_idx: idx,
                step: (idx as u64) + 1,
                task_id: 0,
                engine: ExecutionEngine::Wasm,
                loc: SourceLoc::new("<cap>", 0, 0, cap),
                call_stack: Vec::new(),
                kind: EventKind::Cap {
                    capability: cap.to_owned(),
                    method: method.to_owned(),
                    args: String::new(),
                    outcome: "recorded".to_owned(),
                    is_secret: false,
                },
                is_secret: false,
            });
        }
    }

    let trap_present = root
        .get("trap")
        .is_some_and(|v| !matches!(v, JsonValue::Null));
    if let Some(trap) = root.get("trap").filter(|v| !matches!(v, JsonValue::Null)) {
        let code = trap.get("code").and_then(JsonValue::as_str).unwrap_or("panic");
        let message = trap.get("message").and_then(JsonValue::as_str).unwrap_or("trap");
        let line = trap.get("line").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        let col = trap.get("col").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        let trap_task = trap.get("task_id").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        let idx = events.len();
        if let Some(&prev_idx) = last_event_by_task.get(&trap_task) {
            flows.push(ValueFlowEdge {
                from_event: prev_idx,
                to_event: idx,
                kind: FlowKind::TrapOrigin,
                note: message.to_owned(),
            });
        }
        let kind = match code {
            "AssertionFailed" | "AssertFailed" => TrapKind::Assertion,
            "OutOfBounds" => TrapKind::Bounds,
            "IntegerOverflow" => TrapKind::Overflow,
            "DivideByZero" => TrapKind::DivZero,
            _ => TrapKind::Panic,
        };
        let loc = SourceLoc::new(format!("{entry}.slime"), line, col, entry);
        events.push(TimelineEvent {
            event_idx: idx,
            step: (idx as u64) + 1,
            task_id: trap_task,
            engine: ExecutionEngine::Wasm,
            call_stack: vec![loc.clone()],
            loc,
            kind: EventKind::Trap {
                kind,
                message: message.to_owned(),
            },
            is_secret: false,
        });
    }

    let coverage = if truncated {
        CoverageStatus::Truncated {
            reason: "wasm trace truncated".to_owned(),
        }
    } else if !ok_flag && events.is_empty() && !trap_present && has_diags {
        CoverageStatus::Unavailable {
            reason: "wasm compile error: no execution trace produced".to_owned(),
        }
    } else if !ok_flag && events.is_empty() && !trap_present {
        CoverageStatus::Unavailable {
            reason: "wasm run failed without recorded events or trap".to_owned(),
        }
    } else {
        CoverageStatus::Complete
    };

    Ok(Timeline::new(
        TimelineMeta {
            session_id: entry.to_owned(),
            engine: ExecutionEngine::Wasm,
            coverage,
            mem_len: 0,
            seed: 0,
            native_interleavings_missing: false,
            secrets: Vec::new(),
        },
        events,
        flows,
    ))
}

/// Adapt backend-neutral write records (e.g. Cranelift `WriteBarrierLog` or LLVM C
/// `slime_checkpoint.c` provenance dumps) into a [`Timeline`].
pub fn from_external_writes(
    session_id: impl Into<String>,
    engine: ExecutionEngine,
    mem_len: usize,
    writes: &[ExternalWriteRecord],
) -> Timeline {
    let mut events = Vec::with_capacity(writes.len());
    let mut flows = Vec::new();
    let mut last_by_addr = HashMap::<usize, usize>::new();

    for (i, w) in writes.iter().enumerate() {
        if let Some(&prev_idx) = last_by_addr.get(&w.addr) {
            flows.push(ValueFlowEdge {
                from_event: prev_idx,
                to_event: i,
                kind: FlowKind::CopyAssign,
                note: format!("overwrite 0x{:x}", w.addr),
            });
        }
        last_by_addr.insert(w.addr, i);
        let loc = SourceLoc::new(&w.file, w.line, w.col, &w.func_name);
        events.push(TimelineEvent {
            event_idx: i,
            step: w.step,
            task_id: w.task_id,
            engine,
            call_stack: vec![loc.clone()],
            loc,
            kind: EventKind::Write(Box::new(WriteMeta {
                addr: Some(w.addr),
                field_path: w.field_path.clone(),
                frame: 0,
                owner: 0,
                slot: 0,
                prev_bytes: w.prev_bytes.clone(),
                new_bytes: w.new_bytes.clone(),
                before: None,
                after: None,
                db: None,
                kernel: None,
            })),
            is_secret: false,
        });
    }

    let initial_mem = super::PagedMemory::new(mem_len);
    Timeline::from_parts_with_mem(
        TimelineMeta {
            session_id: session_id.into(),
            engine,
            coverage: CoverageStatus::Complete,
            mem_len,
            seed: 0,
            native_interleavings_missing: engine == ExecutionEngine::Native,
            secrets: Vec::new(),
        },
        initial_mem,
        events,
        flows,
        1024,
        32,
    )
}
