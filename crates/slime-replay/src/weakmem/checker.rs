//! Exhaustive bounded execution-graph explorer and standalone trace replayer.

use std::collections::{BTreeMap, BTreeSet};

use super::axioms::{check_consistency, find_data_race};
use super::model::{
    Binding, Event, EventKind, Invariant, LocId, MemoryModel, MemoryOrder, Op, Program, RegId,
    ReplayTrace, ThreadId, TraceEvent, ViolationKind, WeakMemError, INIT_TID, MAX_REGS,
};

/// Resource limits controlling exhaustive weak-memory exploration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckLimits {
    pub max_executions: usize,
    pub max_events_per_exec: usize,
    pub max_co_orderings: usize,
    pub max_pending_rounds: usize,
}

impl Default for CheckLimits {
    fn default() -> Self {
        Self {
            max_executions: 50_000,
            max_events_per_exec: 64,
            max_co_orderings: 4_096,
            max_pending_rounds: 6,
        }
    }
}

/// Terminal verdict of [`check_program`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchOutcome {
    /// Entire bounded execution space explored with zero violations.
    Clean,
    /// Consistent execution violated an assertion, invariant, or data-race freedom.
    Violation(Box<ReplayTrace>),
    /// Exploration hit a configured [`CheckLimits`] bound before finishing.
    Truncated(String),
}

/// Summary metrics emitted by [`check_program`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckReport {
    pub model: MemoryModel,
    pub outcome: SearchOutcome,
    pub candidates_checked: usize,
    pub consistent_executions: usize,
    pub unique_graphs: usize,
    pub truncated: bool,
}

#[derive(Clone)]
enum Frame {
    Do(Op),
    PopCtrl(usize),
}

#[derive(Clone)]
struct PendingRead {
    event_id: usize,
    loc: LocId,
    val: u64,
}

#[derive(Clone)]
struct ExecState {
    events: Vec<Event>,
    frames: Vec<Vec<Frame>>,
    next_po: Vec<usize>,
    regs: Vec<[u64; MAX_REGS as usize]>,
    reg_deps: Vec<[Vec<usize>; MAX_REGS as usize]>,
    ctrl_stack: Vec<Vec<usize>>,
    failed_assert: Option<(ThreadId, String)>,
    pending_reads: Vec<PendingRead>,
}

struct Explorer<'a> {
    program: &'a Program,
    model: MemoryModel,
    limits: CheckLimits,
    seen_graphs: BTreeSet<GraphKey>,
    value_domain: BTreeMap<LocId, BTreeSet<u64>>,
    pending_enabled: bool,
    candidates_checked: usize,
    consistent_executions: usize,
    violation: Option<ReplayTrace>,
    truncated_reason: Option<String>,
}

type GraphKey = (
    Vec<(u16, usize, Option<u16>, EventKind, u32, bool, Option<u64>, Option<u64>, Option<usize>)>,
    Vec<(u16, Vec<usize>)>,
);

fn empty_reg_deps() -> [Vec<usize>; MAX_REGS as usize] {
    std::array::from_fn(|_| Vec::new())
}

fn deps_for_mask(mask: u64, reg_deps: &[Vec<usize>; MAX_REGS as usize]) -> Vec<usize> {
    let mut out = BTreeSet::new();
    let mut bits = mask;
    while bits != 0 {
        let r = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        for &eid in &reg_deps[r] {
            out.insert(eid);
        }
    }
    out.into_iter().collect()
}

fn merge_deps(a: &[usize], b: &[usize]) -> Vec<usize> {
    let mut out: BTreeSet<usize> = a.iter().copied().collect();
    out.extend(b.iter().copied());
    out.into_iter().collect()
}

fn current_ctrl_deps(ctrl: &[usize]) -> Vec<usize> {
    let mut out: BTreeSet<usize> = BTreeSet::new();
    out.extend(ctrl.iter().copied());
    out.into_iter().collect()
}

fn initial_state(program: &Program) -> ExecState {
    let mut events = Vec::with_capacity(program.init.len());
    for (id, &(loc, val)) in program.init.iter().enumerate() {
        events.push(Event {
            id,
            tid: INIT_TID,
            po_idx: id,
            loc: Some(loc),
            kind: EventKind::InitWrite,
            order: MemoryOrder::Release,
            is_plain: false,
            read_val: None,
            write_val: Some(val),
            rf_from: None,
            data_deps: Vec::new(),
            ctrl_deps: Vec::new(),
        });
    }
    let tc = program.threads.len();
    let frames = program
        .threads
        .iter()
        .map(|t| t.ops.iter().rev().cloned().map(Frame::Do).collect())
        .collect();
    ExecState {
        events,
        frames,
        next_po: vec![0; tc],
        regs: vec![[0u64; MAX_REGS as usize]; tc],
        reg_deps: (0..tc).map(|_| empty_reg_deps()).collect(),
        ctrl_stack: vec![Vec::new(); tc],
        failed_assert: None,
        pending_reads: Vec::new(),
    }
}

/// Exhaustively explores all legal executions of `program` under `model` within `limits`.
pub fn check_program(
    program: &Program,
    model: MemoryModel,
    limits: CheckLimits,
) -> Result<CheckReport, WeakMemError> {
    program.validate()?;

    let mut value_domain: BTreeMap<LocId, BTreeSet<u64>> = BTreeMap::new();
    for &(loc, val) in &program.init {
        value_domain.entry(loc).or_default().insert(val);
    }

    let mut explorer = Explorer {
        program,
        model,
        limits,
        seen_graphs: BTreeSet::new(),
        value_domain,
        pending_enabled: false,
        candidates_checked: 0,
        consistent_executions: 0,
        violation: None,
        truncated_reason: None,
    };

    let init = initial_state(program);
    explorer.step(init.clone());

    // For ARMv8, repeat with speculative future-read values until `value_domain` reaches a fixpoint
    // so independent load-buffering outcomes (`r1=1, r2=1`) are never missed.
    if model == MemoryModel::ArmV8 && explorer.violation.is_none() && explorer.truncated_reason.is_none() {
        explorer.pending_enabled = true;
        let mut converged = false;
        let mut round = 0usize;
        while round < limits.max_pending_rounds {
            round += 1;
            let before = explorer.value_domain.clone();
            explorer.step(init.clone());
            if explorer.violation.is_some() || explorer.truncated_reason.is_some() {
                converged = true;
                break;
            }
            if explorer.value_domain == before {
                converged = true;
                break;
            }
        }
        if !converged && explorer.violation.is_none() && explorer.truncated_reason.is_none() {
            explorer.truncated_reason = Some(format!(
                "max_pending_rounds ({}) reached before value_domain converged",
                limits.max_pending_rounds
            ));
        }
    }

    let truncated = explorer.truncated_reason.is_some();
    let outcome = if let Some(trace) = explorer.violation {
        SearchOutcome::Violation(Box::new(trace))
    } else if let Some(reason) = explorer.truncated_reason {
        SearchOutcome::Truncated(reason)
    } else {
        SearchOutcome::Clean
    };

    Ok(CheckReport {
        model,
        outcome,
        candidates_checked: explorer.candidates_checked,
        consistent_executions: explorer.consistent_executions,
        unique_graphs: explorer.seen_graphs.len(),
        truncated,
    })
}

enum CoOrderError {
    Impossible,
    LimitExceeded,
}

impl<'a> Explorer<'a> {
    fn stopped(&self) -> bool {
        self.violation.is_some() || self.truncated_reason.is_some()
    }

    fn record_consistent_values(&mut self, events: &[Event]) {
        for ev in events {
            if ev.kind.is_write() {
                if let (Some(loc), Some(val)) = (ev.loc, ev.write_val) {
                    self.value_domain.entry(loc).or_default().insert(val);
                }
            }
        }
    }

    fn pop_ctrl_frames(state: &mut ExecState, tid: usize) {
        while let Some(&Frame::PopCtrl(len)) = state.frames[tid].last() {
            state.frames[tid].pop();
            state.ctrl_stack[tid].truncate(len);
        }
    }

    fn step(&mut self, mut state: ExecState) {
        if self.stopped() {
            return;
        }
        // Greedily execute thread-local ops, fences, and pure stores (zero read-from branching).
        loop {
            for tid in 0..state.frames.len() {
                Self::pop_ctrl_frames(&mut state, tid);
            }
            let Some(tid) = (0..state.frames.len()).find(|&t| {
                matches!(
                    state.frames[t].last(),
                    Some(Frame::Do(
                        Op::Local { .. }
                            | Op::If { .. }
                            | Op::Assume { .. }
                            | Op::Assert { .. }
                            | Op::Fence { .. }
                            | Op::Store { .. }
                            | Op::PlainStore { .. }
                    ))
                )
            }) else {
                break;
            };
            let Some(Frame::Do(op)) = state.frames[tid].pop() else {
                continue;
            };
            match op {
                Op::Local { dst, expr } => {
                    let val = expr.eval(&state.regs[tid]);
                    let deps = deps_for_mask(expr.used_regs_mask(), &state.reg_deps[tid]);
                    state.regs[tid][dst.0 as usize] = val;
                    state.reg_deps[tid][dst.0 as usize] = deps;
                }
                Op::If {
                    cond,
                    then_ops,
                    else_ops,
                } => {
                    let taken = cond.eval(&state.regs[tid]) != 0;
                    let cdeps = deps_for_mask(cond.used_regs_mask(), &state.reg_deps[tid]);
                    let saved = state.ctrl_stack[tid].len();
                    state.ctrl_stack[tid].extend(cdeps);
                    state.frames[tid].push(Frame::PopCtrl(saved));
                    let branch = if taken { then_ops } else { else_ops };
                    for sub in branch.into_iter().rev() {
                        state.frames[tid].push(Frame::Do(sub));
                    }
                }
                Op::Assume { cond } => {
                    if cond.eval(&state.regs[tid]) == 0 {
                        return;
                    }
                }
                Op::Assert { cond, label } => {
                    if cond.eval(&state.regs[tid]) == 0 && state.failed_assert.is_none() {
                        state.failed_assert = Some((ThreadId(tid as u16), label));
                    }
                }
                Op::Fence { order } => {
                    if state.events.len() >= self.limits.max_events_per_exec {
                        self.truncated_reason = Some(format!(
                            "max_events_per_exec ({}) reached",
                            self.limits.max_events_per_exec
                        ));
                        return;
                    }
                    let id = state.events.len();
                    let po_idx = state.next_po[tid];
                    state.next_po[tid] += 1;
                    state.events.push(Event {
                        id,
                        tid: ThreadId(tid as u16),
                        po_idx,
                        loc: None,
                        kind: EventKind::Fence,
                        order,
                        is_plain: false,
                        read_val: None,
                        write_val: None,
                        rf_from: None,
                        data_deps: Vec::new(),
                        ctrl_deps: current_ctrl_deps(&state.ctrl_stack[tid]),
                    });
                }
                Op::Store { loc, val, order }
                    if !self.push_store(&mut state, tid, loc, &val, order, false) =>
                {
                    return;
                }
                Op::PlainStore { loc, val }
                    if !self.push_store(&mut state, tid, loc, &val, MemoryOrder::Relaxed, true) =>
                {
                    return;
                }
                _ => {}
            }
        }

        // All remaining threads are finished or parked on a Load / PlainLoad / Rmw / Cas.
        let runnable: Vec<usize> = (0..state.frames.len())
            .filter(|&t| !state.frames[t].is_empty())
            .collect();
        if runnable.is_empty() {
            self.resolve_pending_and_check(state);
            return;
        }

        for tid in runnable {
            if self.stopped() {
                return;
            }
            let Some(Frame::Do(op)) = state.frames[tid].last().cloned() else {
                continue;
            };
            let loc = match &op {
                Op::Load { loc, .. }
                | Op::PlainLoad { loc, .. }
                | Op::Rmw { loc, .. }
                | Op::Cas { loc, .. } => *loc,
                _ => continue,
            };
            let existing_writes: Vec<(usize, u64)> = state
                .events
                .iter()
                .filter(|e| e.kind.is_write() && e.loc == Some(loc))
                .map(|e| (e.id, e.write_val.unwrap_or(0)))
                .collect();
            let other_unfinished = (0..state.frames.len())
                .any(|t| t != tid && !state.frames[t].is_empty());
            for (wid, wval) in existing_writes {
                if self.stopped() {
                    return;
                }
                let mut next = state.clone();
                next.frames[tid].pop();
                if self.apply_read_op(&mut next, tid, &op, Some(wid), wval) {
                    self.step(next);
                }
            }
            if self.pending_enabled && other_unfinished {
                let extra_vals: Vec<u64> = self
                    .value_domain
                    .get(&loc)
                    .into_iter()
                    .flat_map(|set| set.iter().copied())
                    .collect();
                for sval in extra_vals {
                    if self.stopped() {
                        return;
                    }
                    let mut next = state.clone();
                    next.frames[tid].pop();
                    if self.apply_read_op(&mut next, tid, &op, None, sval) {
                        self.step(next);
                    }
                }
            }
        }
    }

    fn push_store(
        &mut self,
        state: &mut ExecState,
        tid: usize,
        loc: LocId,
        val_expr: &super::model::Expr,
        order: MemoryOrder,
        is_plain: bool,
    ) -> bool {
        if state.events.len() >= self.limits.max_events_per_exec {
            self.truncated_reason = Some(format!(
                "max_events_per_exec ({}) reached",
                self.limits.max_events_per_exec
            ));
            return false;
        }
        let val = val_expr.eval(&state.regs[tid]);
        let id = state.events.len();
        let po_idx = state.next_po[tid];
        state.next_po[tid] += 1;
        state.events.push(Event {
            id,
            tid: ThreadId(tid as u16),
            po_idx,
            loc: Some(loc),
            kind: EventKind::Store,
            order,
            is_plain,
            read_val: None,
            write_val: Some(val),
            rf_from: None,
            data_deps: deps_for_mask(val_expr.used_regs_mask(), &state.reg_deps[tid]),
            ctrl_deps: current_ctrl_deps(&state.ctrl_stack[tid]),
        });
        true
    }

    fn apply_read_op(
        &mut self,
        state: &mut ExecState,
        tid: usize,
        op: &Op,
        rf_from: Option<usize>,
        read_val: u64,
    ) -> bool {
        if state.events.len() >= self.limits.max_events_per_exec {
            self.truncated_reason = Some(format!(
                "max_events_per_exec ({}) reached",
                self.limits.max_events_per_exec
            ));
            return false;
        }
        let id = state.events.len();
        let po_idx = state.next_po[tid];
        state.next_po[tid] += 1;
        let ctrl_deps = current_ctrl_deps(&state.ctrl_stack[tid]);

        match op {
            Op::Load { dst, loc, order } => {
                state.events.push(Event {
                    id,
                    tid: ThreadId(tid as u16),
                    po_idx,
                    loc: Some(*loc),
                    kind: EventKind::Load,
                    order: *order,
                    is_plain: false,
                    read_val: Some(read_val),
                    write_val: None,
                    rf_from,
                    data_deps: Vec::new(),
                    ctrl_deps,
                });
                state.regs[tid][dst.0 as usize] = read_val;
                state.reg_deps[tid][dst.0 as usize] = vec![id];
                if rf_from.is_none() {
                    state.pending_reads.push(PendingRead {
                        event_id: id,
                        loc: *loc,
                        val: read_val,
                    });
                }
            }
            Op::PlainLoad { dst, loc } => {
                state.events.push(Event {
                    id,
                    tid: ThreadId(tid as u16),
                    po_idx,
                    loc: Some(*loc),
                    kind: EventKind::Load,
                    order: MemoryOrder::Relaxed,
                    is_plain: true,
                    read_val: Some(read_val),
                    write_val: None,
                    rf_from,
                    data_deps: Vec::new(),
                    ctrl_deps,
                });
                state.regs[tid][dst.0 as usize] = read_val;
                state.reg_deps[tid][dst.0 as usize] = vec![id];
                if rf_from.is_none() {
                    state.pending_reads.push(PendingRead {
                        event_id: id,
                        loc: *loc,
                        val: read_val,
                    });
                }
            }
            Op::Rmw {
                dst,
                loc,
                kind,
                arg,
                order,
            } => {
                let arg_val = arg.eval(&state.regs[tid]);
                let new_val = kind.apply(read_val, arg_val);
                let data_deps = deps_for_mask(arg.used_regs_mask(), &state.reg_deps[tid]);
                state.events.push(Event {
                    id,
                    tid: ThreadId(tid as u16),
                    po_idx,
                    loc: Some(*loc),
                    kind: EventKind::Rmw,
                    order: *order,
                    is_plain: false,
                    read_val: Some(read_val),
                    write_val: Some(new_val),
                    rf_from,
                    data_deps,
                    ctrl_deps,
                });
                state.regs[tid][dst.0 as usize] = read_val;
                state.reg_deps[tid][dst.0 as usize] = vec![id];
                if rf_from.is_none() {
                    state.pending_reads.push(PendingRead {
                        event_id: id,
                        loc: *loc,
                        val: read_val,
                    });
                }
            }
            Op::Cas {
                dst_prev,
                dst_ok,
                loc,
                expected,
                desired,
                success,
                failure,
            } => {
                let exp_val = expected.eval(&state.regs[tid]);
                let des_val = desired.eval(&state.regs[tid]);
                let ok = read_val == exp_val;
                let exp_deps = deps_for_mask(expected.used_regs_mask(), &state.reg_deps[tid]);
                let des_deps = deps_for_mask(desired.used_regs_mask(), &state.reg_deps[tid]);
                let data_deps = if ok {
                    merge_deps(&exp_deps, &des_deps)
                } else {
                    exp_deps
                };
                state.events.push(Event {
                    id,
                    tid: ThreadId(tid as u16),
                    po_idx,
                    loc: Some(*loc),
                    kind: if ok {
                        EventKind::CasSuccess
                    } else {
                        EventKind::CasFail
                    },
                    order: if ok { *success } else { *failure },
                    is_plain: false,
                    read_val: Some(read_val),
                    write_val: ok.then_some(des_val),
                    rf_from,
                    data_deps,
                    ctrl_deps,
                });
                state.regs[tid][dst_prev.0 as usize] = read_val;
                state.regs[tid][dst_ok.0 as usize] = u64::from(ok);
                state.reg_deps[tid][dst_prev.0 as usize] = vec![id];
                state.reg_deps[tid][dst_ok.0 as usize] = vec![id];
                if rf_from.is_none() {
                    state.pending_reads.push(PendingRead {
                        event_id: id,
                        loc: *loc,
                        val: read_val,
                    });
                }
            }
            _ => return false,
        }
        true
    }

    fn resolve_pending_and_check(&mut self, state: ExecState) {
        if self.stopped() {
            return;
        }
        if let Some(pending) = state.pending_reads.first().cloned() {
            let matches: Vec<usize> = state
                .events
                .iter()
                .filter(|w| {
                    w.kind.is_write()
                        && w.loc == Some(pending.loc)
                        && w.write_val == Some(pending.val)
                        && w.id != pending.event_id
                })
                .map(|w| w.id)
                .collect();
            for wid in matches {
                if self.stopped() {
                    return;
                }
                let mut next = state.clone();
                next.events[pending.event_id].rf_from = Some(wid);
                next.pending_reads.remove(0);
                self.resolve_pending_and_check(next);
            }
            return;
        }
        self.enumerate_co_orders(&state);
    }

    /// Enumerates all RMW-atomic total modification orders per location.
    fn enumerate_co_orders(&mut self, state: &ExecState) {
        let mut per_loc: Vec<(LocId, Vec<Vec<usize>>)> = Vec::new();
        for &(loc, _) in &self.program.init {
            match build_atomic_co_orders(&state.events, loc, self.limits.max_co_orderings) {
                Ok(orders) => per_loc.push((loc, orders)),
                Err(CoOrderError::Impossible) => return,
                Err(CoOrderError::LimitExceeded) => {
                    self.truncated_reason = Some(format!(
                        "max_co_orderings ({}) reached on location {}",
                        self.limits.max_co_orderings,
                        self.program.loc_name(loc)
                    ));
                    return;
                }
            }
        }
        let mut chosen: Vec<(LocId, Vec<usize>)> = Vec::with_capacity(per_loc.len());
        self.product_co(state, &per_loc, 0, &mut chosen);
    }

    fn product_co(
        &mut self,
        state: &ExecState,
        per_loc: &[(LocId, Vec<Vec<usize>>)],
        idx: usize,
        chosen: &mut Vec<(LocId, Vec<usize>)>,
    ) {
        if self.stopped() {
            return;
        }
        if idx == per_loc.len() {
            self.evaluate_candidate(state, chosen);
            return;
        }
        let (loc, orders) = &per_loc[idx];
        for order in orders {
            chosen.push((*loc, order.clone()));
            self.product_co(state, per_loc, idx + 1, chosen);
            chosen.pop();
        }
    }

    fn evaluate_candidate(&mut self, state: &ExecState, co_orders: &[(LocId, Vec<usize>)]) {
        let key = graph_key(&state.events, co_orders);
        if !self.seen_graphs.insert(key) {
            return;
        }
        self.candidates_checked += 1;
        if self.candidates_checked > self.limits.max_executions {
            self.truncated_reason = Some(format!(
                "max_executions ({}) reached",
                self.limits.max_executions
            ));
            return;
        }
        let Ok(verdict) = check_consistency(&state.events, co_orders, self.model) else {
            return;
        };
        self.consistent_executions += 1;
        self.record_consistent_values(&state.events);

        let final_mem = compute_final_mem(&state.events, co_orders);
        if let Some((tid, label)) = &state.failed_assert {
            self.violation = Some(build_trace(
                self.program,
                self.model,
                &state.events,
                co_orders,
                &state.regs,
                &final_mem,
                ViolationKind::AssertionFailed {
                    tid: *tid,
                    label: label.clone(),
                },
            ));
            return;
        }
        if self.program.check_data_races {
            if let Some((a, b, loc)) = find_data_race(&state.events, &verdict.hb) {
                self.violation = Some(build_trace(
                    self.program,
                    self.model,
                    &state.events,
                    co_orders,
                    &state.regs,
                    &final_mem,
                    ViolationKind::DataRace { a, b, loc },
                ));
                return;
            }
        }
        if let Some(name) = first_violated_invariant(self.program, &state.regs, &final_mem) {
            self.violation = Some(build_trace(
                self.program,
                self.model,
                &state.events,
                co_orders,
                &state.regs,
                &final_mem,
                ViolationKind::InvariantViolated { name },
            ));
        }
    }
}

fn graph_key(events: &[Event], co_orders: &[(LocId, Vec<usize>)]) -> GraphKey {
    let mut sorted_ids: Vec<usize> = (0..events.len()).collect();
    sorted_ids.sort_by_key(|&i| (events[i].tid.0, events[i].po_idx));
    let mut remap = vec![0usize; events.len()];
    for (new_id, &old_id) in sorted_ids.iter().enumerate() {
        remap[old_id] = new_id;
    }
    let norm_events = sorted_ids
        .iter()
        .map(|&old| {
            let e = &events[old];
            (
                e.tid.0,
                e.po_idx,
                e.loc.map(|l| l.0),
                e.kind,
                e.order.code(),
                e.is_plain,
                e.read_val,
                e.write_val,
                e.rf_from.map(|r| remap[r]),
            )
        })
        .collect();
    let norm_co = co_orders
        .iter()
        .map(|(loc, writes)| (loc.0, writes.iter().map(|&w| remap[w]).collect()))
        .collect();
    (norm_events, norm_co)
}

/// Builds every RMW-atomic `co` permutation for `loc` by grouping `[head, rmw1, rmw2, ...]`
/// into indivisible chains and pinning the `InitWrite` chain at index 0.
fn build_atomic_co_orders(
    events: &[Event],
    loc: LocId,
    limit: usize,
) -> Result<Vec<Vec<usize>>, CoOrderError> {
    let mut init_id = None;
    let mut writes = Vec::new();
    let mut next_rmw: BTreeMap<usize, usize> = BTreeMap::new();
    for ev in events {
        if ev.loc != Some(loc) || !ev.kind.is_write() {
            continue;
        }
        if ev.kind == EventKind::InitWrite {
            init_id = Some(ev.id);
        }
        writes.push(ev.id);
        if ev.kind.is_rmw() {
            let src = ev.rf_from.ok_or(CoOrderError::Impossible)?;
            if next_rmw.insert(src, ev.id).is_some() {
                return Err(CoOrderError::Impossible);
            }
        }
    }
    let init = init_id.ok_or(CoOrderError::Impossible)?;
    let mut chains: Vec<Vec<usize>> = Vec::new();
    let mut visited = BTreeSet::new();

    let mut build_chain = |head: usize| -> Result<Vec<usize>, CoOrderError> {
        let mut chain = Vec::new();
        let mut cur = head;
        loop {
            if !visited.insert(cur) {
                return Err(CoOrderError::Impossible);
            }
            chain.push(cur);
            match next_rmw.get(&cur) {
                Some(&nxt) => cur = nxt,
                None => return Ok(chain),
            }
        }
    };

    let init_chain = build_chain(init)?;
    for &wid in &writes {
        if wid == init || events[wid].kind.is_rmw() {
            continue;
        }
        chains.push(build_chain(wid)?);
    }
    if visited.len() != writes.len() {
        return Err(CoOrderError::Impossible);
    }

    let mut out = Vec::new();
    let mut used = vec![false; chains.len()];
    let mut acc = init_chain;
    permute_chains(&chains, &mut used, &mut acc, limit, &mut out)?;
    Ok(out)
}

fn permute_chains(
    chains: &[Vec<usize>],
    used: &mut [bool],
    acc: &mut Vec<usize>,
    limit: usize,
    out: &mut Vec<Vec<usize>>,
) -> Result<(), CoOrderError> {
    if used.iter().all(|&u| u) {
        if out.len() >= limit {
            return Err(CoOrderError::LimitExceeded);
        }
        out.push(acc.clone());
        return Ok(());
    }
    for (i, chain) in chains.iter().enumerate() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let saved = acc.len();
        acc.extend(chain.iter().copied());
        permute_chains(chains, used, acc, limit, out)?;
        acc.truncate(saved);
        used[i] = false;
    }
    Ok(())
}

fn compute_final_mem(events: &[Event], co_orders: &[(LocId, Vec<usize>)]) -> Vec<(LocId, u64)> {
    co_orders
        .iter()
        .map(|(loc, writes)| {
            let last = writes.last().copied().unwrap_or(0);
            (*loc, events[last].write_val.unwrap_or(0))
        })
        .collect()
}

fn first_violated_invariant(
    program: &Program,
    regs: &[[u64; MAX_REGS as usize]],
    final_mem: &[(LocId, u64)],
) -> Option<String> {
    let mem_lookup = |loc: LocId| -> u64 {
        final_mem
            .iter()
            .find(|&&(l, _)| l == loc)
            .map_or(0, |&(_, v)| v)
    };
    for inv in &program.invariants {
        match inv {
            Invariant::ForbidFinalRegs { name, conds } => {
                if conds
                    .iter()
                    .all(|&(tid, reg, val)| regs[tid.0 as usize][reg.0 as usize] == val)
                {
                    return Some(name.clone());
                }
            }
            Invariant::ForbidFinalState {
                name,
                regs: rconds,
                mem: mconds,
            } => {
                let regs_hit = rconds
                    .iter()
                    .all(|&(tid, reg, val)| regs[tid.0 as usize][reg.0 as usize] == val);
                let mem_hit = mconds.iter().all(|&(loc, val)| mem_lookup(loc) == val);
                if regs_hit && mem_hit {
                    return Some(name.clone());
                }
            }
            Invariant::RequireFinalExpr {
                name,
                bindings,
                cond,
            } => {
                let mut env = [0u64; MAX_REGS as usize];
                for &(dst, binding) in bindings {
                    env[dst.0 as usize] = match binding {
                        Binding::ThreadReg(tid, reg) => regs[tid.0 as usize][reg.0 as usize],
                        Binding::FinalMem(loc) => mem_lookup(loc),
                    };
                }
                if cond.eval(&env) == 0 {
                    return Some(name.clone());
                }
            }
        }
    }
    None
}

fn build_trace(
    program: &Program,
    model: MemoryModel,
    events: &[Event],
    co_orders: &[(LocId, Vec<usize>)],
    regs: &[[u64; MAX_REGS as usize]],
    final_mem: &[(LocId, u64)],
    violation: ViolationKind,
) -> ReplayTrace {
    let mut used_regs: Vec<BTreeSet<u16>> = vec![BTreeSet::new(); program.threads.len()];
    for (tid, t) in program.threads.iter().enumerate() {
        collect_written_regs(&t.ops, &mut used_regs[tid]);
    }
    let final_regs = used_regs
        .into_iter()
        .enumerate()
        .map(|(tid, set)| {
            set.into_iter()
                .map(|r| (RegId(r), regs[tid][r as usize]))
                .collect()
        })
        .collect();
    ReplayTrace {
        program_name: program.name.clone(),
        model,
        events: events.iter().map(TraceEvent::from).collect(),
        co_orders: co_orders.to_vec(),
        final_regs,
        final_mem: final_mem.to_vec(),
        violation,
    }
}

fn collect_written_regs(ops: &[Op], out: &mut BTreeSet<u16>) {
    for op in ops {
        match op {
            Op::Load { dst, .. }
            | Op::PlainLoad { dst, .. }
            | Op::Rmw { dst, .. }
            | Op::Local { dst, .. } => {
                out.insert(dst.0);
            }
            Op::Cas {
                dst_prev, dst_ok, ..
            } => {
                out.insert(dst_prev.0);
                out.insert(dst_ok.0);
            }
            Op::If {
                then_ops, else_ops, ..
            } => {
                collect_written_regs(then_ops, out);
                collect_written_regs(else_ops, out);
            }
            Op::Store { .. }
            | Op::PlainStore { .. }
            | Op::Fence { .. }
            | Op::Assume { .. }
            | Op::Assert { .. } => {}
        }
    }
}

/// Independently replays `trace` against `program`, re-checking thread control flow,
/// register/memory values, memory-model axioms, and the exact reported [`ViolationKind`].
pub fn replay_trace(program: &Program, trace: &ReplayTrace) -> Result<ViolationKind, WeakMemError> {
    program.validate()?;
    if trace.program_name != program.name {
        return Err(WeakMemError::InvalidReplay(format!(
            "trace is for `{}`, expected `{}`",
            trace.program_name, program.name
        )));
    }
    let events: Vec<Event> = trace.events.iter().map(Event::from).collect();

    // Verify initial writes match `program.init`.
    if events.len() < program.init.len() {
        return Err(WeakMemError::InvalidReplay("missing initial write events".into()));
    }
    for (idx, &(loc, val)) in program.init.iter().enumerate() {
        let ev = &events[idx];
        if ev.id != idx
            || ev.kind != EventKind::InitWrite
            || ev.tid != INIT_TID
            || ev.po_idx != idx
            || ev.loc != Some(loc)
            || ev.order != MemoryOrder::Release
            || ev.is_plain
            || ev.read_val.is_some()
            || ev.write_val != Some(val)
            || ev.rf_from.is_some()
            || !ev.data_deps.is_empty()
            || !ev.ctrl_deps.is_empty()
        {
            return Err(WeakMemError::InvalidReplay(format!(
                "init event {idx} mismatch"
            )));
        }
    }

    // Group trace events per thread in program order.
    let mut per_thread: Vec<Vec<&Event>> = vec![Vec::new(); program.threads.len()];
    for ev in &events[program.init.len()..] {
        let tid = ev.tid.0 as usize;
        if tid >= per_thread.len() {
            return Err(WeakMemError::InvalidReplay(format!(
                "trace event e{} has invalid thread id {}",
                ev.id, ev.tid.0
            )));
        }
        per_thread[tid].push(ev);
    }
    for (tid, list) in per_thread.iter_mut().enumerate() {
        list.sort_by_key(|e| e.po_idx);
        for (expected_po, ev) in list.iter().enumerate() {
            if ev.po_idx != expected_po {
                return Err(WeakMemError::InvalidReplay(format!(
                    "thread {tid} po gap at {expected_po}"
                )));
            }
        }
    }

    // Re-execute every thread against the recorded event stream.
    let mut regs = vec![[0u64; MAX_REGS as usize]; program.threads.len()];
    let mut reg_deps: Vec<[Vec<usize>; MAX_REGS as usize]> = (0..program.threads.len())
        .map(|_| empty_reg_deps())
        .collect();
    let mut failed_assert: Option<(ThreadId, String)> = None;

    for (tid, thread) in program.threads.iter().enumerate() {
        let mut cursor = 0usize;
        let mut ctrl = Vec::new();
        let mut stack: Vec<Frame> = thread.ops.iter().rev().cloned().map(Frame::Do).collect();
        while let Some(frame) = stack.pop() {
            match frame {
                Frame::PopCtrl(len) => ctrl.truncate(len),
                Frame::Do(op) => match op {
                    Op::Local { dst, expr } => {
                        let val = expr.eval(&regs[tid]);
                        let deps = deps_for_mask(expr.used_regs_mask(), &reg_deps[tid]);
                        regs[tid][dst.0 as usize] = val;
                        reg_deps[tid][dst.0 as usize] = deps;
                    }
                    Op::If {
                        cond,
                        then_ops,
                        else_ops,
                    } => {
                        let taken = cond.eval(&regs[tid]) != 0;
                        let cdeps = deps_for_mask(cond.used_regs_mask(), &reg_deps[tid]);
                        let saved = ctrl.len();
                        ctrl.extend(cdeps);
                        stack.push(Frame::PopCtrl(saved));
                        let branch = if taken { then_ops } else { else_ops };
                        for sub in branch.into_iter().rev() {
                            stack.push(Frame::Do(sub));
                        }
                    }
                    Op::Assume { cond } => {
                        if cond.eval(&regs[tid]) == 0 {
                            return Err(WeakMemError::InvalidReplay(format!(
                                "thread {tid} failed Assume condition"
                            )));
                        }
                    }
                    Op::Assert { cond, label } => {
                        if cond.eval(&regs[tid]) == 0 && failed_assert.is_none() {
                            failed_assert = Some((ThreadId(tid as u16), label));
                        }
                    }
                    Op::Fence { order } => {
                        let ev = next_ev(&per_thread[tid], &mut cursor, tid)?;
                        let expected_ctrl = current_ctrl_deps(&ctrl);
                        if ev.kind != EventKind::Fence
                            || ev.order != order
                            || ev.is_plain
                            || ev.loc.is_some()
                            || ev.read_val.is_some()
                            || ev.write_val.is_some()
                            || !ev.data_deps.is_empty()
                            || ev.ctrl_deps != expected_ctrl
                        {
                            return Err(WeakMemError::InvalidReplay(format!(
                                "thread {tid} fence mismatch at e{}",
                                ev.id
                            )));
                        }
                    }
                    Op::Store { loc, val, order } => {
                        let ev = next_ev(&per_thread[tid], &mut cursor, tid)?;
                        check_replay_store(ev, loc, val.eval(&regs[tid]), order, false, &val, &reg_deps[tid], &ctrl)?;
                    }
                    Op::PlainStore { loc, val } => {
                        let ev = next_ev(&per_thread[tid], &mut cursor, tid)?;
                        check_replay_store(ev, loc, val.eval(&regs[tid]), MemoryOrder::Relaxed, true, &val, &reg_deps[tid], &ctrl)?;
                    }
                    Op::Load { dst, loc, order } => {
                        let ev = next_ev(&per_thread[tid], &mut cursor, tid)?;
                        let expected_ctrl = current_ctrl_deps(&ctrl);
                        if ev.kind != EventKind::Load
                            || ev.loc != Some(loc)
                            || ev.order != order
                            || ev.is_plain
                            || ev.write_val.is_some()
                            || !ev.data_deps.is_empty()
                            || ev.ctrl_deps != expected_ctrl
                        {
                            return Err(WeakMemError::InvalidReplay(format!(
                                "thread {tid} load mismatch at e{}",
                                ev.id
                            )));
                        }
                        let val = ev.read_val.ok_or_else(|| WeakMemError::InvalidReplay("load missing read_val".into()))?;
                        regs[tid][dst.0 as usize] = val;
                        reg_deps[tid][dst.0 as usize] = vec![ev.id];
                    }
                    Op::PlainLoad { dst, loc } => {
                        let ev = next_ev(&per_thread[tid], &mut cursor, tid)?;
                        let expected_ctrl = current_ctrl_deps(&ctrl);
                        if ev.kind != EventKind::Load
                            || ev.loc != Some(loc)
                            || ev.order != MemoryOrder::Relaxed
                            || !ev.is_plain
                            || ev.write_val.is_some()
                            || !ev.data_deps.is_empty()
                            || ev.ctrl_deps != expected_ctrl
                        {
                            return Err(WeakMemError::InvalidReplay(format!(
                                "thread {tid} plain load mismatch at e{}",
                                ev.id
                            )));
                        }
                        let val = ev.read_val.ok_or_else(|| WeakMemError::InvalidReplay("plain load missing read_val".into()))?;
                        regs[tid][dst.0 as usize] = val;
                        reg_deps[tid][dst.0 as usize] = vec![ev.id];
                    }
                    Op::Rmw {
                        dst,
                        loc,
                        kind,
                        arg,
                        order,
                    } => {
                        let ev = next_ev(&per_thread[tid], &mut cursor, tid)?;
                        let rval = ev.read_val.ok_or_else(|| WeakMemError::InvalidReplay("rmw missing read_val".into()))?;
                        let wval = kind.apply(rval, arg.eval(&regs[tid]));
                        let exp_deps = deps_for_mask(arg.used_regs_mask(), &reg_deps[tid]);
                        let expected_ctrl = current_ctrl_deps(&ctrl);
                        if ev.kind != EventKind::Rmw
                            || ev.loc != Some(loc)
                            || ev.order != order
                            || ev.is_plain
                            || ev.write_val != Some(wval)
                            || ev.data_deps != exp_deps
                            || ev.ctrl_deps != expected_ctrl
                        {
                            return Err(WeakMemError::InvalidReplay(format!(
                                "thread {tid} rmw mismatch at e{}",
                                ev.id
                            )));
                        }
                        regs[tid][dst.0 as usize] = rval;
                        reg_deps[tid][dst.0 as usize] = vec![ev.id];
                    }
                    Op::Cas {
                        dst_prev,
                        dst_ok,
                        loc,
                        expected,
                        desired,
                        success,
                        failure,
                    } => {
                        let ev = next_ev(&per_thread[tid], &mut cursor, tid)?;
                        let rval = ev.read_val.ok_or_else(|| WeakMemError::InvalidReplay("cas missing read_val".into()))?;
                        let exp_val = expected.eval(&regs[tid]);
                        let des_val = desired.eval(&regs[tid]);
                        let ok = rval == exp_val;
                        let exp_deps = deps_for_mask(expected.used_regs_mask(), &reg_deps[tid]);
                        let des_deps = deps_for_mask(desired.used_regs_mask(), &reg_deps[tid]);
                        let want_deps = if ok {
                            merge_deps(&exp_deps, &des_deps)
                        } else {
                            exp_deps
                        };
                        let expected_ctrl = current_ctrl_deps(&ctrl);
                        let want_kind = if ok {
                            EventKind::CasSuccess
                        } else {
                            EventKind::CasFail
                        };
                        let want_order = if ok { success } else { failure };
                        let want_write = ok.then_some(des_val);
                        if ev.kind != want_kind
                            || ev.loc != Some(loc)
                            || ev.order != want_order
                            || ev.is_plain
                            || ev.write_val != want_write
                            || ev.data_deps != want_deps
                            || ev.ctrl_deps != expected_ctrl
                        {
                            return Err(WeakMemError::InvalidReplay(format!(
                                "thread {tid} cas mismatch at e{}",
                                ev.id
                            )));
                        }
                        regs[tid][dst_prev.0 as usize] = rval;
                        regs[tid][dst_ok.0 as usize] = u64::from(ok);
                        reg_deps[tid][dst_prev.0 as usize] = vec![ev.id];
                        reg_deps[tid][dst_ok.0 as usize] = vec![ev.id];
                    }
                },
            }
        }
        if cursor != per_thread[tid].len() {
            return Err(WeakMemError::InvalidReplay(format!(
                "thread {tid} has {} trailing trace events",
                per_thread[tid].len() - cursor
            )));
        }
    }

    // Re-check final registers for exact equality (no missing, duplicate, or forged entries).
    let mut used_regs: Vec<BTreeSet<u16>> = vec![BTreeSet::new(); program.threads.len()];
    for (tid, t) in program.threads.iter().enumerate() {
        collect_written_regs(&t.ops, &mut used_regs[tid]);
    }
    let expected_final_regs: Vec<Vec<(RegId, u64)>> = used_regs
        .into_iter()
        .enumerate()
        .map(|(tid, set)| {
            set.into_iter()
                .map(|r| (RegId(r), regs[tid][r as usize]))
                .collect()
        })
        .collect();
    if trace.final_regs != expected_final_regs {
        return Err(WeakMemError::InvalidReplay("final_regs mismatch".into()));
    }

    // Re-check axiomatic consistency under the recorded model.
    let verdict = check_consistency(&events, &trace.co_orders, trace.model)
        .map_err(|msg| WeakMemError::InvalidReplay(format!("inconsistent trace: {msg}")))?;
    let final_mem = compute_final_mem(&events, &trace.co_orders);
    if final_mem != trace.final_mem {
        return Err(WeakMemError::InvalidReplay("final_mem mismatch".into()));
    }

    // Re-derive the exact violation recorded in the trace.
    let observed = if let Some((tid, label)) = failed_assert {
        ViolationKind::AssertionFailed { tid, label }
    } else if program.check_data_races {
        if let Some((a, b, loc)) = find_data_race(&events, &verdict.hb) {
            ViolationKind::DataRace { a, b, loc }
        } else if let Some(name) = first_violated_invariant(program, &regs, &final_mem) {
            ViolationKind::InvariantViolated { name }
        } else {
            return Err(WeakMemError::InvalidReplay("replayed execution is clean".into()));
        }
    } else if let Some(name) = first_violated_invariant(program, &regs, &final_mem) {
        ViolationKind::InvariantViolated { name }
    } else {
        return Err(WeakMemError::InvalidReplay("replayed execution is clean".into()));
    };

    if observed != trace.violation {
        return Err(WeakMemError::InvalidReplay(format!(
            "observed violation {observed:?} != recorded {:?}",
            trace.violation
        )));
    }
    Ok(observed)
}

fn next_ev<'a>(
    list: &[&'a Event],
    cursor: &mut usize,
    tid: usize,
) -> Result<&'a Event, WeakMemError> {
    let ev = list
        .get(*cursor)
        .copied()
        .ok_or_else(|| WeakMemError::InvalidReplay(format!("thread {tid} ran out of trace events")))?;
    *cursor += 1;
    Ok(ev)
}

#[allow(clippy::too_many_arguments)]
fn check_replay_store(
    ev: &Event,
    loc: LocId,
    val: u64,
    order: MemoryOrder,
    is_plain: bool,
    expr: &super::model::Expr,
    reg_deps: &[Vec<usize>; MAX_REGS as usize],
    ctrl: &[usize],
) -> Result<(), WeakMemError> {
    let exp_deps = deps_for_mask(expr.used_regs_mask(), reg_deps);
    let exp_ctrl = current_ctrl_deps(ctrl);
    if ev.kind != EventKind::Store
        || ev.loc != Some(loc)
        || ev.order != order
        || ev.is_plain != is_plain
        || ev.read_val.is_some()
        || ev.write_val != Some(val)
        || ev.data_deps != exp_deps
        || ev.ctrl_deps != exp_ctrl
    {
        return Err(WeakMemError::InvalidReplay(format!(
            "store mismatch at e{}",
            ev.id
        )));
    }
    Ok(())
}
