//! Single-question backward provenance queries with identical human and JSON
//! agent answers (`W02`).

use std::collections::{BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::time::Instant;

use slime_replay::identity::{ExecutionEngine, InconclusiveReason};

use crate::checkpoint::hex_bytes;
use crate::json::push_json_str;

use super::{CoverageStatus, EventKind, Timeline, TimelineEvent, TimelineTarget};

/// Query executed against a [`Timeline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimelineQuery {
    /// Jump to an exact 0-based event index.
    JumpToEvent {
        /// Target event index.
        event_idx: usize,
    },
    /// Jump to the latest event with `step <= step`.
    JumpToStep {
        /// Target step number.
        step: u64,
    },
    /// Step backward `steps` events from `from_event`.
    StepBack {
        /// Starting 0-based event index.
        from_event: usize,
        /// Number of events to step backward.
        steps: usize,
    },
    /// Find the last write matching `target` at or before `at_event`.
    LastWrite {
        /// Target selector.
        target: TimelineTarget,
        /// Optional upper-bound event index (defaults to final event).
        at_event: Option<usize>,
        /// Include rolled-back or pending database writes.
        include_rolled_back: bool,
    },
    /// Single-question root-cause query returning both the direct last write and
    /// full causal chain across tasks, database rows, and GPU kernels.
    ExplainCause {
        /// Target selector.
        target: TimelineTarget,
        /// Optional upper-bound event index (defaults to final event).
        at_event: Option<usize>,
        /// Include rolled-back or pending database writes.
        include_rolled_back: bool,
        /// Maximum backward hop depth when traversing causal edges.
        max_depth: usize,
    },
    /// Return chronological write history matching `target`.
    History {
        /// Target selector.
        target: TimelineTarget,
        /// Optional lower-bound event index.
        from_event: Option<usize>,
        /// Optional upper-bound event index.
        to_event: Option<usize>,
        /// Include rolled-back or pending database writes.
        include_rolled_back: bool,
    },
    /// Return a filtered page of timeline events.
    Events {
        /// Optional task ID filter.
        task_id: Option<u32>,
        /// Optional execution backend filter.
        engine: Option<ExecutionEngine>,
        /// Number of matching events to skip.
        offset: usize,
        /// Maximum matching events to return.
        limit: usize,
    },
    /// Summarize active tasks at `at_event`.
    TasksAt {
        /// Optional upper-bound event index (defaults to final event).
        at_event: Option<usize>,
    },
}

/// Three-valued verdict preventing missing/truncated/redacted/uncertain recordings
/// from pretending no write occurred.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CauseVerdict {
    /// Exact causing write located.
    Found,
    /// Complete coverage confirmed no matching write occurred at or before `at_event`.
    NotFound,
    /// Recording could not establish a conclusive answer.
    Inconclusive {
        /// Typed inconclusive reason.
        reason: InconclusiveReason,
        /// Human-readable explanation.
        detail: String,
    },
}

impl CauseVerdict {
    /// Stable lowercase tag.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Found => "found",
            Self::NotFound => "not_found",
            Self::Inconclusive { .. } => "inconclusive",
        }
    }
}

/// One event along the backward causal chain from symptom to originating write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CauseHop {
    /// 0-based event index.
    pub event_idx: usize,
    /// Backend step number.
    pub step: u64,
    /// Task identifier.
    pub task_id: u32,
    /// Backend engine that recorded this hop.
    pub engine: ExecutionEngine,
    /// Edge/hop classification (`direct_write`, `channel_handoff`, `db_row_write`, `kernel_write`, ...).
    pub hop_kind: String,
    /// Function name at this hop.
    pub func: String,
    /// Source file path.
    pub file: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub col: u32,
    /// Target path/resource label.
    pub target: String,
    /// Optional value before write (typed scalar string or hex bytes).
    pub before: Option<String>,
    /// Optional value after write (typed scalar string or hex bytes).
    pub after: Option<String>,
    /// Optional edge note.
    pub note: String,
    /// Database tx/row metadata summary when applicable.
    pub db_tx_id: Option<u64>,
    /// GPU kernel dispatch ID when applicable.
    pub kernel_dispatch: Option<u64>,
    /// Call stack snapshot (innermost first).
    pub call_stack: Vec<String>,
}

/// Complete single-question answer to [`TimelineQuery::LastWrite`] or [`TimelineQuery::ExplainCause`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CauseReport {
    /// Three-valued verdict.
    pub verdict: CauseVerdict,
    /// Always `1` for a single-question provenance query.
    pub questions_asked: u32,
    /// Canonical label of queried target.
    pub query_target: String,
    /// Inspected upper-bound event index.
    pub at_event: Option<usize>,
    /// Recording coverage status.
    pub coverage: CoverageStatus,
    /// Direct last write (first hop) if found.
    pub direct_write: Option<CauseHop>,
    /// Earliest originating write reached through causal/value-flow edges.
    pub origin_write: Option<CauseHop>,
    /// Ordered hops from `direct_write` backwards to `origin_write`.
    pub chain: Vec<CauseHop>,
    /// Number of manual `step_back` operations from `at_event` to `direct_write`.
    pub manual_step_back_distance: Option<usize>,
    /// Number of manual `step_back` operations from `at_event` to `origin_write`.
    pub to_origin_distance: Option<usize>,
    /// Wall-clock query latency in microseconds.
    pub elapsed_us: u64,
}

/// Structured output returned by [`execute_timeline_query`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimelineAnswer {
    /// Single-event navigation result (`JumpToEvent`, `JumpToStep`, `StepBack`).
    Position {
        /// Landed event summary (`None` if before event 0).
        hop: Option<Box<CauseHop>>,
        /// Total events in the timeline.
        total_events: usize,
        /// Coverage status.
        coverage: CoverageStatus,
    },
    /// Root-cause provenance report (`LastWrite`, `ExplainCause`).
    Cause(Box<CauseReport>),
    /// Chronological list of matching writes (`History`).
    History {
        /// Queried target label.
        query_target: String,
        /// Matching hops in chronological order.
        items: Vec<CauseHop>,
        /// Coverage status.
        coverage: CoverageStatus,
    },
    /// Filtered event listing (`Events`).
    Events {
        /// Matching events.
        items: Vec<CauseHop>,
        /// Total matching events before pagination.
        total_matching: usize,
        /// Coverage status.
        coverage: CoverageStatus,
    },
    /// Active task snapshot (`TasksAt`).
    Tasks {
        /// Inspected event index.
        at_event: Option<usize>,
        /// `(task_id, last_event_hop)` pairs.
        items: Vec<(u32, CauseHop)>,
        /// Coverage status.
        coverage: CoverageStatus,
    },
}

/// Execute `query` over `timeline`, returning identical structured data for human
/// and JSON agent consumers.
pub fn execute_timeline_query(tl: &Timeline, query: &TimelineQuery) -> TimelineAnswer {
    let last_idx = tl.events.len().checked_sub(1);
    match query {
        TimelineQuery::JumpToEvent { event_idx } => {
            let hop = tl.events.get(*event_idx).map(|ev| Box::new(make_hop(ev, "event", "")));
            TimelineAnswer::Position {
                hop,
                total_events: tl.events.len(),
                coverage: tl.meta.coverage.clone(),
            }
        }
        TimelineQuery::JumpToStep { step } => {
            let hop = tl
                .index
                .event_idx_for_step(*step)
                .and_then(|i| tl.events.get(i))
                .map(|ev| Box::new(make_hop(ev, "event", "")));
            TimelineAnswer::Position {
                hop,
                total_events: tl.events.len(),
                coverage: tl.meta.coverage.clone(),
            }
        }
        TimelineQuery::StepBack { from_event, steps } => {
            let target = if *from_event >= tl.events.len() {
                None
            } else {
                from_event.checked_sub(*steps)
            };
            let hop = target
                .and_then(|i| tl.events.get(i))
                .map(|ev| Box::new(make_hop(ev, "event", "")));
            TimelineAnswer::Position {
                hop,
                total_events: tl.events.len(),
                coverage: tl.meta.coverage.clone(),
            }
        }
        TimelineQuery::LastWrite {
            target,
            at_event,
            include_rolled_back,
        } => {
            let t0 = Instant::now();
            let bound = at_event.or(last_idx).map(|i| i.min(last_idx.unwrap_or(0)));
            let report = run_cause(tl, target, bound, *include_rolled_back, 0, t0);
            TimelineAnswer::Cause(Box::new(report))
        }
        TimelineQuery::ExplainCause {
            target,
            at_event,
            include_rolled_back,
            max_depth,
        } => {
            let t0 = Instant::now();
            let bound = at_event.or(last_idx).map(|i| i.min(last_idx.unwrap_or(0)));
            let report = run_cause(tl, target, bound, *include_rolled_back, *max_depth, t0);
            TimelineAnswer::Cause(Box::new(report))
        }
        TimelineQuery::History {
            target,
            from_event,
            to_event,
            include_rolled_back,
        } => {
            let from_idx = from_event.unwrap_or(0);
            let to_idx = to_event.or(last_idx).unwrap_or(0);
            let items = if tl.events.is_empty() || from_idx > to_idx {
                Vec::new()
            } else {
                tl.index
                    .history(&tl.events, target, from_idx, to_idx, *include_rolled_back)
                    .into_iter()
                    .map(|i| make_hop(&tl.events[i], tl.events[i].kind_label(), ""))
                    .collect()
            };
            TimelineAnswer::History {
                query_target: target.label(),
                items,
                coverage: tl.meta.coverage.clone(),
            }
        }
        TimelineQuery::Events {
            task_id,
            engine,
            offset,
            limit,
        } => {
            let matched: Vec<&TimelineEvent> = tl
                .events
                .iter()
                .filter(|ev| {
                    task_id.map_or(true, |t| ev.task_id == t)
                        && engine.map_or(true, |e| ev.engine == e)
                })
                .collect();
            let total_matching = matched.len();
            let items = matched
                .into_iter()
                .skip(*offset)
                .take(*limit)
                .map(|ev| make_hop(ev, ev.kind_label(), ""))
                .collect();
            TimelineAnswer::Events {
                items,
                total_matching,
                coverage: tl.meta.coverage.clone(),
            }
        }
        TimelineQuery::TasksAt { at_event } => {
            let bound = at_event.or(last_idx);
            let items = match bound {
                Some(idx) if !tl.events.is_empty() => tl
                    .index
                    .active_tasks_at(idx.min(tl.events.len() - 1))
                    .into_iter()
                    .map(|(tid, eidx)| (tid, make_hop(&tl.events[eidx], tl.events[eidx].kind_label(), "")))
                    .collect(),
                _ => Vec::new(),
            };
            TimelineAnswer::Tasks {
                at_event: bound,
                items,
                coverage: tl.meta.coverage.clone(),
            }
        }
    }
}

fn run_cause(
    tl: &Timeline,
    target: &TimelineTarget,
    bound: Option<usize>,
    include_rolled_back: bool,
    max_depth: usize,
    t0: Instant,
) -> CauseReport {
    let label = target.label();
    // Never claim a conclusive NotFound or stale write on truncated, redacted, or unavailable traces.
    if let Some((reason, detail)) = tl.meta.coverage.inconclusive_reason() {
        return CauseReport {
            verdict: CauseVerdict::Inconclusive { reason, detail },
            questions_asked: 1,
            query_target: label,
            at_event: bound,
            coverage: tl.meta.coverage.clone(),
            direct_write: None,
            origin_write: None,
            chain: Vec::new(),
            manual_step_back_distance: None,
            to_origin_distance: None,
            elapsed_us: t0.elapsed().as_micros() as u64,
        };
    }

    let Some(at_idx) = bound else {
        return CauseReport {
            verdict: CauseVerdict::NotFound,
            questions_asked: 1,
            query_target: label,
            at_event: None,
            coverage: tl.meta.coverage.clone(),
            direct_write: None,
            origin_write: None,
            chain: Vec::new(),
            manual_step_back_distance: None,
            to_origin_distance: None,
            elapsed_us: t0.elapsed().as_micros() as u64,
        };
    };

    let (hit_opt, uncertain_tx) = tl
        .index
        .find_last_write(&tl.events, target, at_idx, include_rolled_back);

    if let Some(tx_id) = uncertain_tx {
        return CauseReport {
            verdict: CauseVerdict::Inconclusive {
                reason: InconclusiveReason::MissingObservation,
                detail: format!("database transaction {tx_id} has uncertain commit outcome"),
            },
            questions_asked: 1,
            query_target: label,
            at_event: Some(at_idx),
            coverage: tl.meta.coverage.clone(),
            direct_write: None,
            origin_write: None,
            chain: Vec::new(),
            manual_step_back_distance: None,
            to_origin_distance: None,
            elapsed_us: t0.elapsed().as_micros() as u64,
        };
    }

    let Some(start_idx) = hit_opt else {
        return CauseReport {
            verdict: CauseVerdict::NotFound,
            questions_asked: 1,
            query_target: label,
            at_event: Some(at_idx),
            coverage: tl.meta.coverage.clone(),
            direct_write: None,
            origin_write: None,
            chain: Vec::new(),
            manual_step_back_distance: None,
            to_origin_distance: None,
            elapsed_us: t0.elapsed().as_micros() as u64,
        };
    };

    let direct_hop = make_hop(&tl.events[start_idx], "direct_write", "");
    let mut chain = vec![direct_hop.clone()];

    if max_depth > 0 {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        visited.insert(start_idx);
        queue.push_back((start_idx, 0usize));
        while let Some((cur, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            for &(prev_idx, fkind, flow_i) in tl.index.incoming(cur) {
                if !visited.insert(prev_idx) {
                    continue;
                }
                let note = tl.flows.get(flow_i).map_or("", |f| f.note.as_str());
                chain.push(make_hop(&tl.events[prev_idx], fkind.as_str(), note));
                queue.push_back((prev_idx, depth + 1));
            }
        }
    }

    let origin_hop = chain.last().cloned().unwrap_or_else(|| direct_hop.clone());
    let manual_dist = at_idx.saturating_sub(direct_hop.event_idx);
    let origin_dist = at_idx.saturating_sub(origin_hop.event_idx);

    CauseReport {
        verdict: CauseVerdict::Found,
        questions_asked: 1,
        query_target: label,
        at_event: Some(at_idx),
        coverage: tl.meta.coverage.clone(),
        direct_write: Some(direct_hop),
        origin_write: Some(origin_hop),
        chain,
        manual_step_back_distance: Some(manual_dist),
        to_origin_distance: Some(origin_dist),
        elapsed_us: t0.elapsed().as_micros() as u64,
    }
}

fn make_hop(ev: &TimelineEvent, hop_kind: &str, note: &str) -> CauseHop {
    let (before, after, db_tx_id, kernel_dispatch) = match &ev.kind {
        EventKind::Write(w) => {
            let bef = w.before.map(|s| s.encode()).or_else(|| {
                (!w.prev_bytes.is_empty()).then(|| format!("0x{}", hex_bytes(&w.prev_bytes)))
            });
            let aft = w.after.map(|s| s.encode()).or_else(|| {
                (!w.new_bytes.is_empty()).then(|| format!("0x{}", hex_bytes(&w.new_bytes)))
            });
            (
                bef,
                aft,
                w.db.as_ref().map(|d| d.tx_id),
                w.kernel.as_ref().map(|k| k.dispatch_id),
            )
        }
        EventKind::DbTxBoundary { tx_id, outcome, .. } => {
            (None, Some(outcome.as_str().to_owned()), Some(*tx_id), None)
        }
        EventKind::KernelBarrier {
            dispatch_id,
            barrier,
            ..
        } => (None, Some(barrier.clone()), None, Some(*dispatch_id)),
        EventKind::ChannelTransfer { value_summary, .. } => {
            (None, Some(value_summary.clone()), None, None)
        }
        EventKind::Cap { outcome, .. } => (None, Some(outcome.clone()), None, None),
        EventKind::Trap { message, .. } => (None, Some(message.clone()), None, None),
        EventKind::Note { detail, .. } => (None, Some(detail.clone()), None, None),
        EventKind::TaskSwitch { to_task, .. } => (None, Some(format!("task:{to_task}")), None, None),
        EventKind::TaskSpawn { child_task, .. } => {
            (None, Some(format!("child:{child_task}")), None, None)
        }
    };
    let call_stack = ev
        .call_stack
        .iter()
        .map(|l| format!("{}:{}:{} ({})", l.file, l.line, l.col, l.func))
        .collect();

    CauseHop {
        event_idx: ev.event_idx,
        step: ev.step,
        task_id: ev.task_id,
        engine: ev.engine,
        hop_kind: hop_kind.to_owned(),
        func: ev.loc.func.clone(),
        file: ev.loc.file.clone(),
        line: ev.loc.line,
        col: ev.loc.col,
        target: ev.target_label(),
        before,
        after,
        note: note.to_owned(),
        db_tx_id,
        kernel_dispatch,
        call_stack,
    }
}

impl TimelineAnswer {
    /// Serialize the answer as compact RFC 8259 JSON for agents.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        match self {
            Self::Position {
                hop,
                total_events,
                coverage,
            } => {
                out.push_str("{\"kind\":\"position\",\"coverage\":");
                push_json_str(&mut out, coverage.as_str());
                let _ = write!(out, ",\"total_events\":{total_events},\"event\":");
                write_opt_hop(&mut out, hop.as_deref());
                out.push('}');
            }
            Self::Cause(r) => {
                out.push_str("{\"kind\":\"cause\",\"verdict\":");
                push_json_str(&mut out, r.verdict.as_str());
                let _ = write!(out, ",\"questions_asked\":{},\"target\":", r.questions_asked);
                push_json_str(&mut out, &r.query_target);
                out.push_str(",\"coverage\":");
                push_json_str(&mut out, r.coverage.as_str());
                out.push_str(",\"at_event\":");
                write_opt_usize(&mut out, r.at_event);
                out.push_str(",\"manual_step_back_distance\":");
                write_opt_usize(&mut out, r.manual_step_back_distance);
                out.push_str(",\"to_origin_distance\":");
                write_opt_usize(&mut out, r.to_origin_distance);
                let _ = write!(out, ",\"elapsed_us\":{}", r.elapsed_us);
                if let CauseVerdict::Inconclusive { reason, detail } = &r.verdict {
                    out.push_str(",\"inconclusive_code\":");
                    push_json_str(&mut out, reason.code());
                    out.push_str(",\"inconclusive_detail\":");
                    push_json_str(&mut out, detail);
                }
                out.push_str(",\"direct_write\":");
                write_opt_hop(&mut out, r.direct_write.as_ref());
                out.push_str(",\"origin_write\":");
                write_opt_hop(&mut out, r.origin_write.as_ref());
                out.push_str(",\"chain\":[");
                for (i, h) in r.chain.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_hop(&mut out, h);
                }
                out.push_str("]}");
            }
            Self::History {
                query_target,
                items,
                coverage,
            } => {
                out.push_str("{\"kind\":\"history\",\"target\":");
                push_json_str(&mut out, query_target);
                out.push_str(",\"coverage\":");
                push_json_str(&mut out, coverage.as_str());
                out.push_str(",\"items\":[");
                for (i, h) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_hop(&mut out, h);
                }
                out.push_str("]}");
            }
            Self::Events {
                items,
                total_matching,
                coverage,
            } => {
                out.push_str("{\"kind\":\"events\",\"coverage\":");
                push_json_str(&mut out, coverage.as_str());
                let _ = write!(out, ",\"total_matching\":{total_matching},\"items\":[");
                for (i, h) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_hop(&mut out, h);
                }
                out.push_str("]}");
            }
            Self::Tasks {
                at_event,
                items,
                coverage,
            } => {
                out.push_str("{\"kind\":\"tasks\",\"coverage\":");
                push_json_str(&mut out, coverage.as_str());
                out.push_str(",\"at_event\":");
                write_opt_usize(&mut out, *at_event);
                out.push_str(",\"items\":[");
                for (i, (tid, h)) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let _ = write!(out, "{{\"task\":{tid},\"last_event\":");
                    write_hop(&mut out, h);
                    out.push('}');
                }
                out.push_str("]}");
            }
        }
        out
    }

    /// Render the identical answer concisely for human developers.
    pub fn render_human(&self) -> String {
        let mut out = String::new();
        match self {
            Self::Position {
                hop,
                total_events,
                coverage,
            } => match hop {
                Some(h) => {
                    let _ = writeln!(
                        out,
                        "event #{} / {} (step #{}, {}, task {}, {}) {} @ {}:{}:{} {}",
                        h.event_idx,
                        total_events,
                        h.step,
                        h.engine.as_str(),
                        h.task_id,
                        coverage.as_str(),
                        h.target,
                        h.file,
                        h.line,
                        h.col,
                        h.after.as_deref().unwrap_or("")
                    );
                }
                None => {
                    let _ = writeln!(out, "before event 0 ({total_events} total, {})", coverage.as_str());
                }
            },
            Self::Cause(r) => match &r.verdict {
                CauseVerdict::Inconclusive { reason, detail } => {
                    let _ = writeln!(
                        out,
                        "inconclusive ({}) for {}: {} [coverage={}]",
                        reason.code(),
                        r.query_target,
                        detail,
                        r.coverage.as_str()
                    );
                }
                CauseVerdict::NotFound => {
                    let _ = writeln!(
                        out,
                        "not found: no write matched {} [coverage={}, questions={}]",
                        r.query_target,
                        r.coverage.as_str(),
                        r.questions_asked
                    );
                }
                CauseVerdict::Found => {
                    if let Some(d) = &r.direct_write {
                        let _ = writeln!(
                            out,
                            "cause for {} @ event #{} (step #{}, {}, task {}, func={}, {}:{}:{}) {} -> {} [questions={}, manual_step_back={}, elapsed={}us]",
                            r.query_target,
                            d.event_idx,
                            d.step,
                            d.engine.as_str(),
                            d.task_id,
                            d.func,
                            d.file,
                            d.line,
                            d.col,
                            d.before.as_deref().unwrap_or("<none>"),
                            d.after.as_deref().unwrap_or("<none>"),
                            r.questions_asked,
                            r.manual_step_back_distance.unwrap_or(0),
                            r.elapsed_us
                        );
                    }
                    for h in r.chain.iter().skip(1) {
                        let _ = writeln!(
                            out,
                            "  <- [{}] event #{} (step #{}, {}, task {}, func={}, {}:{}:{}) {} {}",
                            h.hop_kind,
                            h.event_idx,
                            h.step,
                            h.engine.as_str(),
                            h.task_id,
                            h.func,
                            h.file,
                            h.line,
                            h.col,
                            h.target,
                            h.note
                        );
                    }
                }
            },
            Self::History {
                query_target,
                items,
                coverage,
            } => {
                let _ = writeln!(out, "history for {query_target} ({} entries, {}):", items.len(), coverage.as_str());
                for h in items {
                    let _ = writeln!(
                        out,
                        "  #{} step={} t{} [{}] {} {} -> {} @ {}:{}:{}",
                        h.event_idx,
                        h.step,
                        h.task_id,
                        h.engine.as_str(),
                        h.func,
                        h.before.as_deref().unwrap_or("<none>"),
                        h.after.as_deref().unwrap_or("<none>"),
                        h.file,
                        h.line,
                        h.col
                    );
                }
            }
            Self::Events {
                items,
                total_matching,
                coverage,
            } => {
                let _ = writeln!(out, "events ({} / {}, {}):", items.len(), total_matching, coverage.as_str());
                for h in items {
                    let _ = writeln!(
                        out,
                        "  #{} step={} t{} [{}] {} {} @ {}:{}:{}",
                        h.event_idx,
                        h.step,
                        h.task_id,
                        h.engine.as_str(),
                        h.hop_kind,
                        h.target,
                        h.file,
                        h.line,
                        h.col
                    );
                }
            }
            Self::Tasks {
                at_event,
                items,
                coverage,
            } => {
                let _ = writeln!(
                    out,
                    "tasks at {:?} ({} active, {}):",
                    at_event,
                    items.len(),
                    coverage.as_str()
                );
                for (tid, h) in items {
                    let _ = writeln!(
                        out,
                        "  task {tid}: last #{} ({}) {} @ {}:{}:{}",
                        h.event_idx, h.hop_kind, h.func, h.file, h.line, h.col
                    );
                }
            }
        }
        out
    }
}

fn write_opt_usize(out: &mut String, val: Option<usize>) {
    match val {
        Some(n) => {
            let _ = write!(out, "{n}");
        }
        None => out.push_str("null"),
    }
}

fn write_opt_u64(out: &mut String, val: Option<u64>) {
    match val {
        Some(n) => {
            let _ = write!(out, "{n}");
        }
        None => out.push_str("null"),
    }
}

fn write_opt_str(out: &mut String, val: Option<&str>) {
    match val {
        Some(s) => push_json_str(out, s),
        None => out.push_str("null"),
    }
}

fn write_opt_hop(out: &mut String, hop: Option<&CauseHop>) {
    match hop {
        Some(h) => write_hop(out, h),
        None => out.push_str("null"),
    }
}

fn write_hop(out: &mut String, h: &CauseHop) {
    let _ = write!(
        out,
        "{{\"event_idx\":{},\"step\":{},\"task\":{},\"engine\":",
        h.event_idx, h.step, h.task_id
    );
    push_json_str(out, h.engine.as_str());
    out.push_str(",\"hop_kind\":");
    push_json_str(out, &h.hop_kind);
    out.push_str(",\"func\":");
    push_json_str(out, &h.func);
    out.push_str(",\"file\":");
    push_json_str(out, &h.file);
    let _ = write!(out, ",\"line\":{},\"col\":{},\"target\":", h.line, h.col);
    push_json_str(out, &h.target);
    out.push_str(",\"before\":");
    write_opt_str(out, h.before.as_deref());
    out.push_str(",\"after\":");
    write_opt_str(out, h.after.as_deref());
    out.push_str(",\"note\":");
    push_json_str(out, &h.note);
    out.push_str(",\"db_tx_id\":");
    write_opt_u64(out, h.db_tx_id);
    out.push_str(",\"kernel_dispatch\":");
    write_opt_u64(out, h.kernel_dispatch);
    out.push_str(",\"call_stack\":[");
    for (i, f) in h.call_stack.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_str(out, f);
    }
    out.push_str("]}");
}
