//! Canonical lossless JSON codec (`SLMTIM01`, schema version 1) for passing
//! unified timelines across VM, Cranelift, LLVM native, Wasm, GPU, and agents.

use std::fmt::Write as _;

use slime_replay::identity::ExecutionEngine;
use slime_replay::vm_trace::Scalar;

use crate::checkpoint::{hex_bytes, PagedMemory, SourceLoc, TrapKind};
use crate::json::{parse_json, push_json_str, JsonValue};

use super::{
    CoverageStatus, DbRowMeta, DbRowOp, DbTxOutcome, EventKind, FlowKind, KernelMeta, Timeline,
    TimelineError, TimelineEvent, TimelineMeta, ValueFlowEdge, WriteMeta,
};

/// Format identifier emitted inside canonical timeline JSON payloads.
pub const TIMELINE_FORMAT_TAG: &str = "SLMTIM01";
/// Current canonical timeline JSON schema version.
pub const TIMELINE_SCHEMA_VERSION: u64 = 1;
/// Maximum events accepted when decoding untrusted canonical JSON.
const MAX_DECODE_EVENTS: usize = 1_000_000;
/// Maximum flow edges accepted when decoding untrusted canonical JSON.
const MAX_DECODE_FLOWS: usize = 2_000_000;
/// Maximum linear memory bytes accepted when decoding untrusted canonical JSON.
const MAX_DECODE_MEM_BYTES: usize = 512 * 1024 * 1024;

/// Encode a [`Timeline`] as compact RFC 8259 canonical JSON.
pub fn encode_timeline_json(tl: &Timeline) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"format\":\"{TIMELINE_FORMAT_TAG}\",\"schema_version\":{TIMELINE_SCHEMA_VERSION},\"session_id\":"
    );
    push_json_str(&mut out, &tl.meta.session_id);
    out.push_str(",\"engine\":");
    push_json_str(&mut out, tl.meta.engine.as_str());
    let _ = write!(
        out,
        ",\"mem_len\":{},\"seed\":{},\"native_interleavings_missing\":{},\"coverage\":",
        tl.meta.mem_len, tl.meta.seed, tl.meta.native_interleavings_missing
    );
    write_coverage(&mut out, &tl.meta.coverage);
    out.push_str(",\"initial_pages\":[");
    let mut wrote_page = false;
    for pidx in 0..tl.initial_mem.page_count() {
        if !tl.initial_mem.is_zero_page(pidx) {
            if let Some(page) = tl.initial_mem.page(pidx) {
                if wrote_page {
                    out.push(',');
                }
                wrote_page = true;
                let _ = write!(out, "{{\"idx\":{pidx},\"hex\":\"{}\"}}", hex_bytes(page.as_ref()));
            }
        }
    }
    out.push_str("],\"events\":[");
    for (i, ev) in tl.events.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_event(&mut out, ev);
    }
    out.push_str("],\"flows\":[");
    for (i, f) in tl.flows.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"from\":{},\"to\":{},\"kind\":",
            f.from_event, f.to_event
        );
        push_json_str(&mut out, f.kind.as_str());
        out.push_str(",\"note\":");
        push_json_str(&mut out, &f.note);
        out.push('}');
    }
    out.push_str("]}");
    out
}

/// Decode and validate a canonical `SLMTIM01` JSON timeline.
pub fn decode_timeline_json(raw: &str) -> Result<Timeline, TimelineError> {
    let root = parse_json(raw).map_err(|e| TimelineError::new("E_TIMELINE_JSON", e))?;
    if root.get("format").and_then(JsonValue::as_str) != Some(TIMELINE_FORMAT_TAG) {
        return Err(TimelineError::new("E_TIMELINE_FORMAT", "expected format SLMTIM01"));
    }
    if root.get("schema_version").and_then(JsonValue::as_u64) != Some(TIMELINE_SCHEMA_VERSION) {
        return Err(TimelineError::new(
            "E_TIMELINE_VERSION",
            "unsupported timeline schema_version",
        ));
    }
    let session_id = req_str(&root, "session_id")?.to_owned();
    let eng_str = req_str(&root, "engine")?;
    let engine = ExecutionEngine::parse(eng_str)
        .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", format!("unknown engine `{eng_str}`")))?;
    let mem_len_u64 = opt_u64(&root, "mem_len")?.unwrap_or(0);
    if mem_len_u64 > MAX_DECODE_MEM_BYTES as u64 {
        return Err(TimelineError::new("E_TIMELINE_LIMIT", "mem_len exceeds limit"));
    }
    let mem_len = mem_len_u64 as usize;
    let mut initial_mem = PagedMemory::new(mem_len);
    if let Some(pages_val) = root.get("initial_pages") {
        if !matches!(pages_val, JsonValue::Null) {
            let pages = pages_val
                .as_array()
                .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", "`initial_pages` must be an array"))?;
            let max_pages = initial_mem.page_count();
            for p in pages {
                let pidx = req_u64(p, "idx")? as usize;
                if pidx >= max_pages {
                    return Err(TimelineError::new("E_TIMELINE_JSON", "initial_pages idx out of bounds"));
                }
                let raw_hex = req_str(p, "hex")?;
                if raw_hex.len() != crate::checkpoint::PAGE_SIZE * 2 {
                    return Err(TimelineError::new("E_TIMELINE_JSON", "initial_pages entry must be exactly PAGE_SIZE bytes"));
                }
                let bytes = unhex(raw_hex)?;
                let mut arr = [0u8; crate::checkpoint::PAGE_SIZE];
                arr.copy_from_slice(&bytes);
                initial_mem.set_page(pidx, std::sync::Arc::new(arr));
            }
        }
    }
    let seed = opt_u64(&root, "seed")?.unwrap_or(0);
    let native_missing = opt_bool(&root, "native_interleavings_missing")?.unwrap_or(false);
    let coverage = read_coverage(
        root.get("coverage")
            .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", "missing `coverage`"))?,
    )?;
    let raw_events = root
        .get("events")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", "missing `events` array"))?;
    if raw_events.len() > MAX_DECODE_EVENTS {
        return Err(TimelineError::new("E_TIMELINE_LIMIT", "too many events"));
    }
    let mut events = Vec::with_capacity(raw_events.len());
    for (i, j) in raw_events.iter().enumerate() {
        events.push(read_event(j, i)?);
    }

    let raw_flows = root
        .get("flows")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", "missing `flows` array"))?;
    if raw_flows.len() > MAX_DECODE_FLOWS {
        return Err(TimelineError::new("E_TIMELINE_LIMIT", "too many flow edges"));
    }
    let mut flows = Vec::with_capacity(raw_flows.len());
    for j in raw_flows {
        let from_event = req_u64(j, "from")? as usize;
        let to_event = req_u64(j, "to")? as usize;
        if from_event >= events.len() || to_event >= events.len() || from_event == to_event {
            return Err(TimelineError::new("E_TIMELINE_FLOW", "invalid flow edge endpoints"));
        }
        let kind_s = req_str(j, "kind")?;
        let kind = FlowKind::parse(kind_s)
            .ok_or_else(|| TimelineError::new("E_TIMELINE_FLOW", format!("unknown flow kind `{kind_s}`")))?;
        let note = opt_str(j, "note")?.unwrap_or("").to_owned();
        flows.push(ValueFlowEdge {
            from_event,
            to_event,
            kind,
            note,
        });
    }

    let meta = TimelineMeta {
        session_id,
        engine,
        coverage,
        mem_len,
        seed,
        native_interleavings_missing: native_missing,
        secrets: Vec::new(),
    };
    Ok(Timeline::from_parts_with_mem(
        meta,
        initial_mem,
        events,
        flows,
        1024,
        32,
    ))
}

fn write_coverage(out: &mut String, cov: &CoverageStatus) {
    out.push_str("{\"status\":");
    push_json_str(out, cov.as_str());
    match cov {
        CoverageStatus::Complete => {}
        CoverageStatus::Partial { reason }
        | CoverageStatus::Truncated { reason }
        | CoverageStatus::Unavailable { reason } => {
            out.push_str(",\"reason\":");
            push_json_str(out, reason);
        }
        CoverageStatus::Redacted { fields } => {
            out.push_str(",\"fields\":[");
            for (i, f) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_json_str(out, f);
            }
            out.push(']');
        }
    }
    out.push('}');
}

fn read_coverage(v: &JsonValue) -> Result<CoverageStatus, TimelineError> {
    let status = req_str(v, "status")?;
    Ok(match status {
        "complete" => CoverageStatus::Complete,
        "partial" => CoverageStatus::Partial {
            reason: v.get("reason").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
        },
        "truncated" => CoverageStatus::Truncated {
            reason: v.get("reason").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
        },
        "unavailable" => CoverageStatus::Unavailable {
            reason: v.get("reason").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
        },
        "redacted" => {
            let fields = v
                .get("fields")
                .and_then(JsonValue::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(JsonValue::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            CoverageStatus::Redacted { fields }
        }
        other => {
            return Err(TimelineError::new(
                "E_TIMELINE_JSON",
                format!("unknown coverage status `{other}`"),
            ));
        }
    })
}

fn write_loc(out: &mut String, loc: &SourceLoc) {
    out.push_str("{\"file\":");
    push_json_str(out, &loc.file);
    let _ = write!(out, ",\"line\":{},\"col\":{},\"func\":", loc.line, loc.col);
    push_json_str(out, &loc.func);
    out.push('}');
}

fn read_loc(v: &JsonValue) -> Result<SourceLoc, TimelineError> {
    Ok(SourceLoc::new(
        req_str(v, "file")?,
        req_u32(v, "line")?,
        req_u32(v, "col")?,
        req_str(v, "func")?,
    ))
}

fn write_event(out: &mut String, ev: &TimelineEvent) {
    let _ = write!(
        out,
        "{{\"idx\":{},\"step\":{},\"task\":{},\"engine\":",
        ev.event_idx, ev.step, ev.task_id
    );
    push_json_str(out, ev.engine.as_str());
    out.push_str(",\"loc\":");
    write_loc(out, &ev.loc);
    out.push_str(",\"stack\":[");
    for (i, frame) in ev.call_stack.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_loc(out, frame);
    }
    let _ = write!(out, "],\"secret\":{},\"kind\":", ev.is_secret);
    write_kind(out, &ev.kind);
    out.push('}');
}

fn write_kind(out: &mut String, kind: &EventKind) {
    match kind {
        EventKind::Write(w) => {
            out.push_str("{\"type\":\"write\",\"addr\":");
            match w.addr {
                Some(a) => {
                    let _ = write!(out, "{a}");
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"field\":");
            match &w.field_path {
                Some(fp) => push_json_str(out, fp),
                None => out.push_str("null"),
            }
            let _ = write!(
                out,
                ",\"frame\":{},\"owner\":{},\"slot\":{},\"prev_hex\":",
                w.frame, w.owner, w.slot
            );
            push_json_str(out, &hex_bytes(&w.prev_bytes));
            out.push_str(",\"new_hex\":");
            push_json_str(out, &hex_bytes(&w.new_bytes));
            out.push_str(",\"before\":");
            match w.before {
                Some(s) => push_json_str(out, &s.encode()),
                None => out.push_str("null"),
            }
            out.push_str(",\"after\":");
            match w.after {
                Some(s) => push_json_str(out, &s.encode()),
                None => out.push_str("null"),
            }
            out.push_str(",\"db\":");
            match &w.db {
                Some(db) => {
                    out.push_str("{\"table\":");
                    push_json_str(out, &db.table);
                    out.push_str(",\"row_key\":");
                    push_json_str(out, &db.row_key);
                    out.push_str(",\"column\":");
                    match &db.column {
                        Some(c) => push_json_str(out, c),
                        None => out.push_str("null"),
                    }
                    let _ = write!(
                        out,
                        ",\"tx_id\":{},\"connection\":{},\"op\":\"{}\",\"outcome\":\"{}\"}}",
                        db.tx_id,
                        db.connection,
                        db.op.as_str(),
                        db.outcome.as_str()
                    );
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"kernel\":");
            match &w.kernel {
                Some(k) => {
                    out.push_str("{\"kernel\":");
                    push_json_str(out, &k.kernel);
                    let _ = write!(
                        out,
                        ",\"dispatch_id\":{},\"workgroup\":[{},{},{}],\"invocation\":[{},{},{}],\"buffer\":",
                        k.dispatch_id,
                        k.workgroup[0],
                        k.workgroup[1],
                        k.workgroup[2],
                        k.invocation[0],
                        k.invocation[1],
                        k.invocation[2]
                    );
                    push_json_str(out, &k.buffer);
                    let _ = write!(out, ",\"offset\":{},\"space\":", k.offset);
                    push_json_str(out, &k.space);
                    out.push('}');
                }
                None => out.push_str("null"),
            }
            out.push('}');
        }
        EventKind::TaskSwitch { from_task, to_task } => {
            let from_s = from_task.map_or_else(|| "null".to_owned(), |t| t.to_string());
            let _ = write!(
                out,
                "{{\"type\":\"task_switch\",\"from\":{from_s},\"to\":{to_task}}}"
            );
        }
        EventKind::TaskSpawn { parent_task, child_task } => {
            let _ = write!(
                out,
                "{{\"type\":\"task_spawn\",\"parent\":{parent_task},\"child\":{child_task}}}"
            );
        }
        EventKind::ChannelTransfer {
            channel,
            from_task,
            to_task,
            is_send,
            value_summary,
        } => {
            let to_s = to_task.map_or_else(|| "null".to_owned(), |t| t.to_string());
            out.push_str("{\"type\":\"channel\",\"channel\":");
            push_json_str(out, channel);
            let _ = write!(out, ",\"from\":{from_task},\"to\":{to_s},\"is_send\":{is_send},\"value\":");
            push_json_str(out, value_summary);
            out.push('}');
        }
        EventKind::DbTxBoundary {
            tx_id,
            connection,
            outcome,
            detail,
        } => {
            let _ = write!(
                out,
                "{{\"type\":\"db_tx\",\"tx_id\":{tx_id},\"connection\":{connection},\"outcome\":\"{}\",\"detail\":",
                outcome.as_str()
            );
            push_json_str(out, detail);
            out.push('}');
        }
        EventKind::KernelBarrier {
            kernel,
            dispatch_id,
            workgroup,
            barrier,
        } => {
            out.push_str("{\"type\":\"kernel_barrier\",\"kernel\":");
            push_json_str(out, kernel);
            let _ = write!(
                out,
                ",\"dispatch_id\":{dispatch_id},\"workgroup\":[{},{},{}],\"barrier\":",
                workgroup[0], workgroup[1], workgroup[2]
            );
            push_json_str(out, barrier);
            out.push('}');
        }
        EventKind::Cap {
            capability,
            method,
            args,
            outcome,
            is_secret,
        } => {
            out.push_str("{\"type\":\"cap\",\"capability\":");
            push_json_str(out, capability);
            out.push_str(",\"method\":");
            push_json_str(out, method);
            out.push_str(",\"args\":");
            push_json_str(out, args);
            out.push_str(",\"outcome\":");
            push_json_str(out, outcome);
            let _ = write!(out, ",\"is_secret\":{is_secret}}}");
        }
        EventKind::Trap { kind, message } => {
            out.push_str("{\"type\":\"trap\",\"trap_kind\":");
            push_json_str(out, kind.as_str());
            out.push_str(",\"message\":");
            push_json_str(out, message);
            out.push('}');
        }
        EventKind::Note { label, detail } => {
            out.push_str("{\"type\":\"note\",\"label\":");
            push_json_str(out, label);
            out.push_str(",\"detail\":");
            push_json_str(out, detail);
            out.push('}');
        }
    }
}

fn read_event(v: &JsonValue, fallback_idx: usize) -> Result<TimelineEvent, TimelineError> {
    if let Some(idx) = opt_u64(v, "idx")? {
        if idx as usize != fallback_idx {
            return Err(TimelineError::new(
                "E_TIMELINE_JSON",
                format!("event idx mismatch: expected {fallback_idx}, got {idx}"),
            ));
        }
    }
    let step = req_u64(v, "step")?;
    let task_id = req_u32(v, "task")?;
    let eng_s = req_str(v, "engine")?;
    let engine = ExecutionEngine::parse(eng_s)
        .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", format!("unknown engine `{eng_s}`")))?;
    let loc = read_loc(
        v.get("loc")
            .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", "event missing `loc`"))?,
    )?;
    let call_stack = match v.get("stack") {
        None | Some(JsonValue::Null) => Vec::new(),
        Some(sv) => sv
            .as_array()
            .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", "`stack` must be an array"))?
            .iter()
            .map(read_loc)
            .collect::<Result<Vec<_>, _>>()?,
    };
    let is_secret = opt_bool(v, "secret")?.unwrap_or(false);
    let kind = read_kind(
        v.get("kind")
            .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", "event missing `kind`"))?,
    )?;
    Ok(TimelineEvent {
        event_idx: fallback_idx,
        step,
        task_id,
        engine,
        loc,
        call_stack,
        kind,
        is_secret,
    })
}

fn read_kind(v: &JsonValue) -> Result<EventKind, TimelineError> {
    match req_str(v, "type")? {
        "write" => {
            let addr = opt_u64(v, "addr")?.map(|a| a as usize);
            let field_path = opt_str(v, "field")?.map(str::to_owned);
            let frame = opt_u64(v, "frame")?.unwrap_or(0);
            let owner = opt_u64(v, "owner")?.unwrap_or(0);
            let slot = opt_u32(v, "slot")?.unwrap_or(0);
            let prev_bytes = unhex(opt_str(v, "prev_hex")?.unwrap_or(""))?;
            let new_bytes = unhex(opt_str(v, "new_hex")?.unwrap_or(""))?;
            let before = match opt_str(v, "before")? {
                Some(s) => Some(Scalar::decode(s).ok_or_else(|| {
                    TimelineError::new("E_TIMELINE_JSON", format!("invalid scalar `{s}`"))
                })?),
                None => None,
            };
            let after = match opt_str(v, "after")? {
                Some(s) => Some(Scalar::decode(s).ok_or_else(|| {
                    TimelineError::new("E_TIMELINE_JSON", format!("invalid scalar `{s}`"))
                })?),
                None => None,
            };
            let db = match v.get("db") {
                None | Some(JsonValue::Null) => None,
                Some(d) => {
                    if !matches!(d, JsonValue::Object(_)) {
                        return Err(TimelineError::new("E_TIMELINE_JSON", "`db` must be an object or null"));
                    }
                    let op_s = req_str(d, "op")?;
                    let op = DbRowOp::parse(op_s).ok_or_else(|| {
                        TimelineError::new("E_TIMELINE_JSON", format!("unknown db op `{op_s}`"))
                    })?;
                    let out_s = req_str(d, "outcome")?;
                    let outcome = DbTxOutcome::parse(out_s).ok_or_else(|| {
                        TimelineError::new("E_TIMELINE_JSON", format!("unknown tx outcome `{out_s}`"))
                    })?;
                    Some(DbRowMeta {
                        table: req_str(d, "table")?.to_owned(),
                        row_key: req_str(d, "row_key")?.to_owned(),
                        column: opt_str(d, "column")?.map(str::to_owned),
                        tx_id: req_u64(d, "tx_id")?,
                        connection: opt_u64(d, "connection")?.unwrap_or(0),
                        op,
                        outcome,
                    })
                }
            };
            let kernel = match v.get("kernel") {
                None | Some(JsonValue::Null) => None,
                Some(k) => {
                    if !matches!(k, JsonValue::Object(_)) {
                        return Err(TimelineError::new("E_TIMELINE_JSON", "`kernel` must be an object or null"));
                    }
                    Some(KernelMeta {
                        kernel: req_str(k, "kernel")?.to_owned(),
                        dispatch_id: req_u64(k, "dispatch_id")?,
                        workgroup: read_vec3(k.get("workgroup"))?,
                        invocation: read_vec3(k.get("invocation"))?,
                        buffer: req_str(k, "buffer")?.to_owned(),
                        offset: req_u64(k, "offset")?,
                        space: opt_str(k, "space")?.unwrap_or("").to_owned(),
                    })
                }
            };
            Ok(EventKind::Write(Box::new(WriteMeta {
                addr,
                field_path,
                frame,
                owner,
                slot,
                prev_bytes,
                new_bytes,
                before,
                after,
                db,
                kernel,
            })))
        }
        "task_switch" => Ok(EventKind::TaskSwitch {
            from_task: opt_u32(v, "from")?,
            to_task: req_u32(v, "to")?,
        }),
        "task_spawn" => Ok(EventKind::TaskSpawn {
            parent_task: req_u32(v, "parent")?,
            child_task: req_u32(v, "child")?,
        }),
        "channel" => Ok(EventKind::ChannelTransfer {
            channel: req_str(v, "channel")?.to_owned(),
            from_task: req_u32(v, "from")?,
            to_task: opt_u32(v, "to")?,
            is_send: opt_bool(v, "is_send")?.unwrap_or(true),
            value_summary: opt_str(v, "value")?.unwrap_or("").to_owned(),
        }),
        "db_tx" => {
            let out_s = req_str(v, "outcome")?;
            let outcome = DbTxOutcome::parse(out_s).ok_or_else(|| {
                TimelineError::new("E_TIMELINE_JSON", format!("unknown tx outcome `{out_s}`"))
            })?;
            Ok(EventKind::DbTxBoundary {
                tx_id: req_u64(v, "tx_id")?,
                connection: opt_u64(v, "connection")?.unwrap_or(0),
                outcome,
                detail: opt_str(v, "detail")?.unwrap_or("").to_owned(),
            })
        }
        "kernel_barrier" => Ok(EventKind::KernelBarrier {
            kernel: req_str(v, "kernel")?.to_owned(),
            dispatch_id: req_u64(v, "dispatch_id")?,
            workgroup: read_vec3(v.get("workgroup"))?,
            barrier: req_str(v, "barrier")?.to_owned(),
        }),
        "cap" => Ok(EventKind::Cap {
            capability: req_str(v, "capability")?.to_owned(),
            method: req_str(v, "method")?.to_owned(),
            args: opt_str(v, "args")?.unwrap_or("").to_owned(),
            outcome: opt_str(v, "outcome")?.unwrap_or("").to_owned(),
            is_secret: opt_bool(v, "is_secret")?.unwrap_or(false),
        }),
        "trap" => {
            let tk = match req_str(v, "trap_kind")? {
                "assertion" => TrapKind::Assertion,
                "bounds" => TrapKind::Bounds,
                "overflow" => TrapKind::Overflow,
                "div_zero" => TrapKind::DivZero,
                "race" => TrapKind::Race,
                "panic" => TrapKind::Panic,
                other => {
                    return Err(TimelineError::new(
                        "E_TIMELINE_JSON",
                        format!("unknown trap_kind `{other}`"),
                    ));
                }
            };
            Ok(EventKind::Trap {
                kind: tk,
                message: req_str(v, "message")?.to_owned(),
            })
        }
        "note" => Ok(EventKind::Note {
            label: req_str(v, "label")?.to_owned(),
            detail: opt_str(v, "detail")?.unwrap_or("").to_owned(),
        }),
        other => Err(TimelineError::new(
            "E_TIMELINE_JSON",
            format!("unknown event kind `{other}`"),
        )),
    }
}

fn read_vec3(v: Option<&JsonValue>) -> Result<[u32; 3], TimelineError> {
    let arr = v
        .and_then(JsonValue::as_array)
        .filter(|a| a.len() == 3)
        .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", "expected 3-element coordinate array"))?;
    let mut out = [0u32; 3];
    for (i, item) in arr.iter().enumerate() {
        let raw = item
            .as_u64()
            .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", "bad coord"))?;
        out[i] = u32::try_from(raw)
            .map_err(|_| TimelineError::new("E_TIMELINE_JSON", "coord overflows u32"))?;
    }
    Ok(out)
}

fn unhex(s: &str) -> Result<Vec<u8>, TimelineError> {
    if s.len() % 2 != 0 {
        return Err(TimelineError::new("E_TIMELINE_HEX", "odd-length hex string"));
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_nibble(bytes[i])?;
        let lo = hex_nibble(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, TimelineError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(TimelineError::new("E_TIMELINE_HEX", format!("invalid hex byte `{b}`"))),
    }
}

fn req_str<'a>(v: &'a JsonValue, key: &str) -> Result<&'a str, TimelineError> {
    v.get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", format!("missing string field `{key}`")))
}

fn req_u64(v: &JsonValue, key: &str) -> Result<u64, TimelineError> {
    v.get(key)
        .and_then(JsonValue::as_u64)
        .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", format!("missing integer field `{key}`")))
}

fn req_u32(v: &JsonValue, key: &str) -> Result<u32, TimelineError> {
    u32::try_from(req_u64(v, key)?)
        .map_err(|_| TimelineError::new("E_TIMELINE_JSON", format!("field `{key}` overflows u32")))
}

fn opt_str<'a>(v: &'a JsonValue, key: &str) -> Result<Option<&'a str>, TimelineError> {
    match v.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Str(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(TimelineError::new("E_TIMELINE_JSON", format!("field `{key}` must be a string or null"))),
    }
}

fn opt_u64(v: &JsonValue, key: &str) -> Result<Option<u64>, TimelineError> {
    match v.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(x) => x
            .as_u64()
            .map(Some)
            .ok_or_else(|| TimelineError::new("E_TIMELINE_JSON", format!("field `{key}` must be an integer or null"))),
    }
}

fn opt_u32(v: &JsonValue, key: &str) -> Result<Option<u32>, TimelineError> {
    match opt_u64(v, key)? {
        None => Ok(None),
        Some(n) => u32::try_from(n)
            .map(Some)
            .map_err(|_| TimelineError::new("E_TIMELINE_JSON", format!("field `{key}` overflows u32"))),
    }
}

fn opt_bool(v: &JsonValue, key: &str) -> Result<Option<bool>, TimelineError> {
    match v.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(TimelineError::new("E_TIMELINE_JSON", format!("field `{key}` must be a bool or null"))),
    }
}
