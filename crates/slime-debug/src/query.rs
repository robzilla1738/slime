//! Structured `slime query` engine and `slime open` timeline formatter.

use std::fmt::Write as _;

use crate::checkpoint::{hex_bytes, ReplayCursor, SessionTrace, TraceOp};
use crate::json::push_json_str;
use crate::provenance::{find_last_write, WatchRange, WriteProvenance};

/// Query command executed against a recorded [`SessionTrace`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryKind {
    /// List events up to `at_step`.
    Events,
    /// List tasks and their stack/state at `at_step`.
    Tasks,
    /// Read bytes stored at `watch` at `at_step`.
    Value {
        /// Target address/field range.
        watch: WatchRange,
    },
    /// Pinpoint the last write overlapping `watch` at or before `at_step`.
    LastWrite {
        /// Target address/field range.
        watch: WatchRange,
    },
    /// Render a compact multi-task timeline summary (`slime open`).
    Timeline,
}

/// Result of executing a [`QueryKind`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryOutput {
    /// Event rows `(step, task_id, kind, detail)`.
    Events(Vec<(u64, u32, &'static str, String)>),
    /// Task summaries `(task_id, state_tag, top_location)`.
    Tasks(Vec<(u32, u32, String)>),
    /// Raw bytes observed at `watch`.
    Value {
        /// Byte address.
        addr: usize,
        /// Observed bytes.
        bytes: Vec<u8>,
        /// Exact value for a named scalar in a VM recording.
        scalar: Option<slime_replay::vm_trace::Scalar>,
    },
    /// Provenance result of `last-write`.
    LastWrite(Option<WriteProvenance>),
    /// Timeline rows `(step, task_id, summary)`.
    Timeline(Vec<(u64, u32, String)>),
}

/// Run `kind` over `session` at `at_step` (defaults to the final recorded step / crash).
pub fn execute_query(
    session: &SessionTrace,
    kind: &QueryKind,
    at_step: Option<u64>,
) -> QueryOutput {
    let target_step = at_step.unwrap_or_else(|| session.max_step());
    match kind {
        QueryKind::Events => {
            let rows = session
                .ops
                .iter()
                .filter(|op| op.step() <= target_step)
                .map(|op| {
                    let (label, detail) = match op {
                        TraceOp::Write(w) => (
                            "write",
                            match session.scalars.get(&w.step) {
                                Some(store) => format!(
                                    "{} = {}",
                                    w.field_path.as_deref().unwrap_or("?"),
                                    store.after.encode()
                                ),
                                None => format!("addr={} len={}", w.addr, w.new_bytes.len()),
                            },
                        ),
                        TraceOp::Cap(c) => (
                            "cap",
                            format!("{}.{}({})", c.capability, c.method, c.canonical_args),
                        ),
                        TraceOp::TaskSwitch { task_id, .. } => {
                            ("switch", format!("task={task_id}"))
                        }
                        TraceOp::Trap(t) => ("trap", format!("{}: {}", t.kind.as_str(), t.message)),
                    };
                    (op.step(), op.task_id(), label, detail)
                })
                .collect();
            QueryOutput::Events(rows)
        }
        QueryKind::Tasks => {
            let mut cursor = ReplayCursor::new(session);
            cursor.seek_to_step(target_step);
            let rows = cursor
                .tasks()
                .values()
                .map(|tf| {
                    let top = tf.call_stack.first().map_or_else(
                        || "<idle>".to_string(),
                        |l| format!("{}:{}:{} ({})", l.file, l.line, l.col, l.func),
                    );
                    (tf.task_id, tf.state_tag, top)
                })
                .collect();
            QueryOutput::Tasks(rows)
        }
        QueryKind::Value { watch } => {
            if watch.len == 0 && watch.field_path.is_some() {
                let hit = find_last_write(session, watch, target_step);
                return QueryOutput::Value {
                    addr: hit.as_ref().map_or(0, |p| p.addr),
                    scalar: hit
                        .as_ref()
                        .and_then(|p| p.scalar.as_ref())
                        .map(|s| s.after),
                    bytes: hit.map_or_else(Vec::new, |p| p.new_bytes),
                };
            }
            let mut cursor = ReplayCursor::new(session);
            cursor.seek_to_step(target_step);
            QueryOutput::Value {
                addr: watch.addr,
                bytes: cursor.mem().read_bytes(watch.addr, watch.len),
                scalar: None,
            }
        }
        QueryKind::LastWrite { watch } => {
            QueryOutput::LastWrite(find_last_write(session, watch, target_step))
        }
        QueryKind::Timeline => {
            let rows = session
                .ops
                .iter()
                .filter(|op| op.step() <= target_step)
                .map(|op| {
                    let summary = match op {
                        TraceOp::Write(w) => format!(
                            "write {} @ {}:{}:{}",
                            w.field_path.as_deref().unwrap_or("mem"),
                            w.loc.file,
                            w.loc.line,
                            w.loc.col
                        ),
                        TraceOp::Cap(c) => {
                            format!("{}.{} -> {}", c.capability, c.method, c.outcome)
                        }
                        TraceOp::TaskSwitch { task_id, .. } => format!("switch -> task {task_id}"),
                        TraceOp::Trap(t) => format!(
                            "TRAP({}) {} @ {}:{}:{}",
                            t.kind.as_str(),
                            t.message,
                            t.loc.file,
                            t.loc.line,
                            t.loc.col
                        ),
                    };
                    (op.step(), op.task_id(), summary)
                })
                .collect();
            QueryOutput::Timeline(rows)
        }
    }
}

impl QueryOutput {
    /// Serialize the query result as compact JSON.
    pub fn to_json(&self) -> String {
        self.to_json_with_coverage(None)
    }

    /// Include the recording's coverage in a timeline without changing legacy output.
    pub fn to_json_with_coverage(&self, coverage: Option<&str>) -> String {
        let mut out = String::new();
        match self {
            Self::Events(rows) => {
                out.push_str("{\"kind\":\"events\",\"items\":[");
                for (i, (step, tid, label, detail)) in rows.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let _ = write!(out, "{{\"step\":{step},\"task\":{tid},\"op\":");
                    push_json_str(&mut out, label);
                    out.push_str(",\"detail\":");
                    push_json_str(&mut out, detail);
                    out.push('}');
                }
                out.push_str("]}");
            }
            Self::Tasks(rows) => {
                out.push_str("{\"kind\":\"tasks\",\"items\":[");
                for (i, (tid, tag, top)) in rows.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let _ = write!(out, "{{\"task\":{tid},\"state_tag\":{tag},\"top\":");
                    push_json_str(&mut out, top);
                    out.push('}');
                }
                out.push_str("]}");
            }
            Self::Value {
                addr,
                bytes,
                scalar,
            } => {
                let _ = write!(out, "{{\"kind\":\"value\",\"addr\":{addr},\"hex\":");
                push_json_str(&mut out, &hex_bytes(bytes));
                if let Some(value) = scalar {
                    out.push_str(",\"value\":");
                    push_json_str(&mut out, &value.encode());
                }
                out.push('}');
            }
            Self::LastWrite(None) => out.push_str("{\"kind\":\"last_write\",\"hit\":null}"),
            Self::LastWrite(Some(p)) => {
                let _ = write!(
                    out,
                    "{{\"kind\":\"last_write\",\"hit\":{{\"step\":{},\"task\":{},\"func\":",
                    p.step, p.task_id
                );
                push_json_str(&mut out, &p.func_name);
                out.push_str(",\"file\":");
                push_json_str(&mut out, &p.file);
                let _ = write!(out, ",\"line\":{},\"col\":{},\"prev_hex\":", p.line, p.col);
                push_json_str(&mut out, &hex_bytes(&p.prev_bytes));
                out.push_str(",\"new_hex\":");
                push_json_str(&mut out, &hex_bytes(&p.new_bytes));
                if let Some(store) = &p.scalar {
                    let _ = write!(
                        out,
                        ",\"frame\":{},\"owner_frame\":{},\"slot\":{},\"target\":",
                        store.frame, store.owner, store.slot
                    );
                    push_json_str(&mut out, p.field_path.as_deref().unwrap_or(""));
                    out.push_str(",\"before\":");
                    if let Some(value) = store.before {
                        push_json_str(&mut out, &value.encode());
                    } else {
                        out.push_str("null");
                    }
                    out.push_str(",\"after\":");
                    push_json_str(&mut out, &store.after.encode());
                }
                out.push_str("}}");
            }
            Self::Timeline(rows) => {
                out.push_str("{\"kind\":\"timeline\"");
                if let Some(coverage) = coverage {
                    out.push_str(",\"coverage\":");
                    push_json_str(&mut out, coverage);
                }
                out.push_str(",\"items\":[");
                for (i, (step, tid, summary)) in rows.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let _ = write!(out, "{{\"step\":{step},\"task\":{tid},\"summary\":");
                    push_json_str(&mut out, summary);
                    out.push('}');
                }
                out.push_str("]}");
            }
        }
        out
    }

    /// Render a compact human-readable table/timeline view.
    pub fn render_human(&self) -> String {
        let mut out = String::new();
        match self {
            Self::Events(rows) => {
                for (step, tid, label, detail) in rows {
                    let _ = writeln!(out, "#{step:<6} t{tid:<3} {label:<7} {detail}");
                }
            }
            Self::Tasks(rows) => {
                for (tid, tag, top) in rows {
                    let _ = writeln!(out, "task {tid:<3} state={tag:<3} {top}");
                }
            }
            Self::Value {
                addr,
                bytes,
                scalar,
            } => {
                if let Some(value) = scalar {
                    let _ = write!(out, "{} ", value.encode());
                }
                let _ = writeln!(
                    out,
                    "mem[{addr}..{}]: 0x{}",
                    addr + bytes.len(),
                    hex_bytes(bytes)
                );
            }
            Self::LastWrite(None) => out.push_str("no matching write found\n"),
            Self::LastWrite(Some(p)) => {
                if let Some(store) = &p.scalar {
                    let _ = writeln!(
                        out,
                        "last-write @ step #{} task {} in {} ({}:{}:{}) {} {} -> {}",
                        p.step,
                        p.task_id,
                        p.func_name,
                        p.file,
                        p.line,
                        p.col,
                        p.field_path.as_deref().unwrap_or("?"),
                        store
                            .before
                            .map_or_else(|| "<uninitialized>".to_owned(), |s| s.encode()),
                        store.after.encode()
                    );
                    return out;
                }
                let _ = writeln!(
                    out,
                    "last-write @ step #{} task {} in {} ({}:{}:{}) {} -> {}",
                    p.step,
                    p.task_id,
                    p.func_name,
                    p.file,
                    p.line,
                    p.col,
                    hex_bytes(&p.prev_bytes),
                    hex_bytes(&p.new_bytes)
                );
            }
            Self::Timeline(rows) => {
                for (step, tid, summary) in rows {
                    let _ = writeln!(out, "[#{step:>5}] T{tid:<2} | {summary}");
                }
            }
        }
        out
    }
}
