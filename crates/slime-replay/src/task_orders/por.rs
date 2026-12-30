//! Causal order reconstruction with checkpoints, bounded Dynamic Partial-Order
//! Reduction (Flanagan & Godefroid DPOR with sleep sets), fair schedule model,
//! and bounded VM replay exploration for `T03`.

use std::collections::{BTreeMap, BTreeSet};

use slime_mir::TrapCode;
use slime_vm::{restore_world, TaskSchedule, Value, Vm, VmError, WorldSnapshot};

use super::offline::{
    CheckpointEntry, Completeness, DenyByDefaultReplayHost, FairnessPolicy, OfflineDecisionBundle,
    RecordedEffect, ReplayHostReport, ReplayMatchMode, ReplayValue, ScheduleModel, SearchBound,
};
use super::{program_trap, OrderError};
use crate::error::ReplayError;

const MAX_CONCURRENT_SAMPLE: usize = 256;
const MAX_CONCURRENT_SCAN_EVENTS: usize = 512;

/// Origin of a happens-before edge in a reconstructed causal order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CausalLinkKind {
    ProgramOrder,
    Explicit,
    ResourceConflict,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CausalLink {
    pub from_seq: u64,
    pub to_seq: u64,
    pub kind: CausalLinkKind,
    pub resource_key: Option<String>,
}

/// Verified downward-closure result for a checkpoint cut against causal deps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointCut {
    pub checkpoint_id: u32,
    pub at_seq: u64,
    pub consumed_effects: usize,
    pub downward_closed: bool,
    pub missing_deps: Vec<(u64, u64)>,
}

/// Reconstructed causal graph, vector clocks, concurrent pairs, and checkpoint cuts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CausalOrderGraph {
    pub topo_seqs: Vec<u64>,
    pub links: Vec<CausalLink>,
    pub vector_clocks: BTreeMap<u64, BTreeMap<u32, u64>>,
    pub concurrent_pair_count: usize,
    pub concurrent_pairs_sample: Vec<(u64, u64)>,
    pub checkpoint_cuts: Vec<CheckpointCut>,
}

/// Reconstructs happens-before causal order, vector clocks, concurrent event pairs,
/// and downward-closed checkpoint cuts from recorded external effects.
pub fn reconstruct_causal_order(
    effects: &[RecordedEffect],
    checkpoints: &[CheckpointEntry],
) -> Result<CausalOrderGraph, ReplayError> {
    let mut seq_to_idx: BTreeMap<u64, usize> = BTreeMap::new();
    for (idx, ev) in effects.iter().enumerate() {
        if ev.seq == 0 || seq_to_idx.insert(ev.seq, idx).is_some() {
            return Err(ReplayError::InvalidTape {
                reason: format!("invalid or duplicate effect seq {}", ev.seq),
            });
        }
    }

    let mut link_set: BTreeSet<CausalLink> = BTreeSet::new();
    let mut last_by_task: BTreeMap<u32, u64> = BTreeMap::new();
    let mut last_write_by_res: BTreeMap<&str, u64> = BTreeMap::new();
    let mut reads_since_write_by_res: BTreeMap<&str, Vec<u64>> = BTreeMap::new();

    for ev in effects {
        if let Some(&prev) = last_by_task.get(&ev.task_id) {
            link_set.insert(CausalLink {
                from_seq: prev,
                to_seq: ev.seq,
                kind: CausalLinkKind::ProgramOrder,
                resource_key: None,
            });
        }
        last_by_task.insert(ev.task_id, ev.seq);

        for &dep in &ev.causal_deps {
            if dep >= ev.seq || !seq_to_idx.contains_key(&dep) {
                return Err(ReplayError::InvalidTape {
                    reason: format!("effect seq {} has invalid causal dep {dep}", ev.seq),
                });
            }
            link_set.insert(CausalLink {
                from_seq: dep,
                to_seq: ev.seq,
                kind: CausalLinkKind::Explicit,
                resource_key: ev.resource_key.clone(),
            });
        }

        if let Some(rk) = ev.resource_key.as_deref() {
            if ev.is_write {
                if let Some(&prev_w) = last_write_by_res.get(rk) {
                    if prev_w != ev.seq {
                        link_set.insert(CausalLink {
                            from_seq: prev_w,
                            to_seq: ev.seq,
                            kind: CausalLinkKind::ResourceConflict,
                            resource_key: Some(rk.to_owned()),
                        });
                    }
                }
                if let Some(prev_rs) = reads_since_write_by_res.remove(rk) {
                    for rseq in prev_rs {
                        if rseq != ev.seq {
                            link_set.insert(CausalLink {
                                from_seq: rseq,
                                to_seq: ev.seq,
                                kind: CausalLinkKind::ResourceConflict,
                                resource_key: Some(rk.to_owned()),
                            });
                        }
                    }
                }
                last_write_by_res.insert(rk, ev.seq);
            } else {
                if let Some(&prev_w) = last_write_by_res.get(rk) {
                    if prev_w != ev.seq {
                        link_set.insert(CausalLink {
                            from_seq: prev_w,
                            to_seq: ev.seq,
                            kind: CausalLinkKind::ResourceConflict,
                            resource_key: Some(rk.to_owned()),
                        });
                    }
                }
                reads_since_write_by_res.entry(rk).or_default().push(ev.seq);
            }
        }
    }

    let links: Vec<CausalLink> = link_set.into_iter().collect();
    let mut indegree: BTreeMap<u64, usize> = effects.iter().map(|e| (e.seq, 0)).collect();
    let mut outgoing: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut incoming: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for link in &links {
        if let Some(deg) = indegree.get_mut(&link.to_seq) {
            *deg += 1;
        }
        outgoing.entry(link.from_seq).or_default().push(link.to_seq);
        incoming.entry(link.to_seq).or_default().push(link.from_seq);
    }

    // Kahn topological order with deterministic seq tie-breaking.
    let mut ready: BTreeSet<u64> = indegree
        .iter()
        .filter_map(|(&seq, &deg)| (deg == 0).then_some(seq))
        .collect();
    let mut topo_seqs = Vec::with_capacity(effects.len());
    while let Some(seq) = ready.pop_first() {
        topo_seqs.push(seq);
        if let Some(nexts) = outgoing.get(&seq) {
            for &nxt in nexts {
                if let Some(deg) = indegree.get_mut(&nxt) {
                    *deg -= 1;
                    if *deg == 0 {
                        ready.insert(nxt);
                    }
                }
            }
        }
    }
    if topo_seqs.len() != effects.len() {
        return Err(ReplayError::InvalidTape {
            reason: "causal order graph contains a cycle".to_owned(),
        });
    }

    let mut vector_clocks: BTreeMap<u64, BTreeMap<u32, u64>> = BTreeMap::new();
    for &seq in &topo_seqs {
        let ev = &effects[seq_to_idx[&seq]];
        let mut vc: BTreeMap<u32, u64> = BTreeMap::new();
        if let Some(preds) = incoming.get(&seq) {
            for &p in preds {
                if let Some(pvc) = vector_clocks.get(&p) {
                    for (&tid, &val) in pvc {
                        let entry = vc.entry(tid).or_insert(0);
                        *entry = (*entry).max(val);
                    }
                }
            }
        }
        let own = vc.entry(ev.task_id).or_insert(0);
        *own = (*own).max(seq);
        vector_clocks.insert(seq, vc);
    }

    let mut concurrent_pair_count = 0usize;
    let mut concurrent_pairs_sample = Vec::new();
    let scan_n = topo_seqs.len().min(MAX_CONCURRENT_SCAN_EVENTS);
    for i in 0..scan_n {
        let s1 = topo_seqs[i];
        let vc1 = &vector_clocks[&s1];
        for &s2 in &topo_seqs[i + 1..scan_n] {
            let vc2 = &vector_clocks[&s2];
            if !vc_leq(vc1, vc2) && !vc_leq(vc2, vc1) {
                concurrent_pair_count += 1;
                if concurrent_pairs_sample.len() < MAX_CONCURRENT_SAMPLE {
                    concurrent_pairs_sample.push((s1, s2));
                }
            }
        }
    }

    let mut checkpoint_cuts = Vec::with_capacity(checkpoints.len());
    for cp in checkpoints {
        if cp.consumed_effects > effects.len() {
            return Err(ReplayError::InvalidTape {
                reason: format!("checkpoint {} consumed_effects out of bounds", cp.id),
            });
        }
        let prefix: BTreeSet<u64> = effects[..cp.consumed_effects].iter().map(|e| e.seq).collect();
        let mut missing_deps = Vec::new();
        for ev in &effects[..cp.consumed_effects] {
            for &dep in &ev.causal_deps {
                if !prefix.contains(&dep) {
                    missing_deps.push((ev.seq, dep));
                }
            }
        }
        checkpoint_cuts.push(CheckpointCut {
            checkpoint_id: cp.id,
            at_seq: cp.at_seq,
            consumed_effects: cp.consumed_effects,
            downward_closed: missing_deps.is_empty(),
            missing_deps,
        });
    }

    Ok(CausalOrderGraph {
        topo_seqs,
        links,
        vector_clocks,
        concurrent_pair_count,
        concurrent_pairs_sample,
        checkpoint_cuts,
    })
}

fn vc_leq(a: &BTreeMap<u32, u64>, b: &BTreeMap<u32, u64>) -> bool {
    a.iter().all(|(tid, &val)| b.get(tid).copied().unwrap_or(0) >= val)
}

/// One enabled transition step exposed to [`explore_por`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchedStep {
    pub task_id: u32,
    pub label: String,
    pub resource_key: Option<String>,
    pub is_write: bool,
}

impl SchedStep {
    /// Two steps from different tasks are independent iff they do not conflict
    /// on the same resource (with at least one write) and neither is an
    /// unlabelled global barrier (`resource_key == None && is_write`).
    pub fn independent(&self, other: &Self) -> bool {
        if self.task_id == other.task_id {
            return false;
        }
        match (&self.resource_key, &other.resource_key) {
            (Some(a), Some(b)) if a == b => !(self.is_write || other.is_write),
            (Some(_), Some(_)) => true,
            _ => !(self.is_write || other.is_write),
        }
    }
}

/// Seeded ordering defect discovered by bounded partial-order reduction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PorViolation {
    pub schedule: Vec<u32>,
    pub step_index: usize,
    pub first_wrong_decision: usize,
    pub invariant: String,
    pub detail: String,
    pub missed_by_serial: bool,
}

/// Result of bounded DPOR exploration with explicit fairness and bound disclosure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PorReport {
    pub model: ScheduleModel,
    pub fairness: FairnessPolicy,
    pub bound: SearchBound,
    pub native_interleavings_missing: bool,
    pub exhaustive: bool,
    pub serial_passed: bool,
    pub violation: Option<PorViolation>,
}

impl PorReport {
    pub fn description(&self) -> String {
        if self.exhaustive {
            format!(
                "exhaustive within {} model ({} executions, {} independent pruned)",
                self.model.as_str(),
                self.bound.explored,
                self.bound.pruned_independent
            )
        } else {
            let reason = if self.native_interleavings_missing {
                "native interleavings unobserved"
            } else if let Some(r) = &self.bound.bound_reason {
                r.as_str()
            } else {
                "fairness subset"
            };
            format!(
                "bounded non-exhaustive {} search ({} executions, {} independent pruned, {} unfair skipped; {reason})",
                self.model.as_str(),
                self.bound.explored,
                self.bound.pruned_independent,
                self.bound.unfair_skipped
            )
        }
    }
}

struct PorFrame<S> {
    state: S,
    enabled: Vec<SchedStep>,
    fair_enabled: Vec<u32>,
    backtrack: BTreeSet<u32>,
    done: BTreeSet<u32>,
    sleep: BTreeSet<u32>,
    last_task: Option<u32>,
    consecutive: u32,
    wait_counts: BTreeMap<u32, u32>,
}

fn apply_fairness(
    enabled: &[SchedStep],
    fairness: FairnessPolicy,
    last_task: Option<u32>,
    consecutive: u32,
    wait_counts: &BTreeMap<u32, u32>,
    unfair_skipped: &mut usize,
) -> Vec<u32> {
    let all_ids: Vec<u32> = enabled.iter().map(|s| s.task_id).collect();
    if all_ids.len() <= 1 {
        return all_ids;
    }
    match fairness {
        FairnessPolicy::Unbounded => all_ids,
        FairnessPolicy::RoundRobin { max_consecutive } => {
            if let Some(lt) = last_task {
                if consecutive >= max_consecutive && all_ids.iter().any(|&t| t != lt) {
                    *unfair_skipped += 1;
                    return all_ids.into_iter().filter(|&t| t != lt).collect();
                }
            }
            all_ids
        }
        FairnessPolicy::WeaklyFair { max_wait_steps } => {
            let max_wait = all_ids
                .iter()
                .map(|t| wait_counts.get(t).copied().unwrap_or(0))
                .max()
                .unwrap_or(0);
            if max_wait >= max_wait_steps {
                let kept: Vec<u32> = all_ids
                    .iter()
                    .copied()
                    .filter(|t| wait_counts.get(t).copied().unwrap_or(0) == max_wait)
                    .collect();
                *unfair_skipped += all_ids.len().saturating_sub(kept.len());
                kept
            } else {
                all_ids
            }
        }
    }
}

/// Explores independent concurrent choices via bounded Flanagan–Godefroid DPOR
/// with sleep sets, fairness enforcement, and visible search bounds.
///
/// Missing native interleavings or hitting any bound always yields `exhaustive = false`.
#[allow(clippy::too_many_arguments)]
pub fn explore_por<S: Clone>(
    initial: S,
    mut bound: SearchBound,
    fairness: FairnessPolicy,
    native_interleavings_missing: bool,
    mut enabled_actions: impl FnMut(&S) -> Vec<SchedStep>,
    mut step: impl FnMut(&S, u32) -> S,
    mut check: impl FnMut(&S, &[SchedStep]) -> Option<(String, String)>,
) -> Result<PorReport, ReplayError> {
    fairness.validate()?;
    bound.explored = 0;
    bound.pruned_independent = 0;
    bound.unfair_skipped = 0;
    bound.hit_bound = false;
    bound.bound_reason = None;

    // 1. Run serial reference execution (prefer continuing active task until done/blocked).
    let mut serial_state = initial.clone();
    let mut serial_trace: Vec<SchedStep> = Vec::new();
    let mut serial_tasks: Vec<u32> = Vec::new();
    let mut serial_passed = true;
    let mut cur_task: Option<u32> = None;
    for _ in 0..bound.max_steps_per_exec.min(bound.max_depth) {
        let en = enabled_actions(&serial_state);
        if en.is_empty() {
            break;
        }
        let chosen = cur_task
            .and_then(|t| en.iter().find(|s| s.task_id == t))
            .unwrap_or(&en[0])
            .clone();
        cur_task = Some(chosen.task_id);
        serial_state = step(&serial_state, chosen.task_id);
        serial_tasks.push(chosen.task_id);
        serial_trace.push(chosen);
        if check(&serial_state, &serial_trace).is_some() {
            serial_passed = false;
            break;
        }
    }

    // 2. Bounded DFS with sleep sets and dynamic conflict backtracking.
    let init_enabled = enabled_actions(&initial);
    let init_fair = apply_fairness(
        &init_enabled,
        fairness,
        None,
        0,
        &BTreeMap::new(),
        &mut bound.unfair_skipped,
    );
    let mut init_backtrack = BTreeSet::new();
    if let Some(&first) = init_fair.first() {
        init_backtrack.insert(first);
    }

    let mut stack: Vec<PorFrame<S>> = vec![PorFrame {
        state: initial,
        enabled: init_enabled,
        fair_enabled: init_fair,
        backtrack: init_backtrack,
        done: BTreeSet::new(),
        sleep: BTreeSet::new(),
        last_task: None,
        consecutive: 0,
        wait_counts: BTreeMap::new(),
    }];
    let mut trace: Vec<SchedStep> = Vec::new();
    let mut violation: Option<PorViolation> = None;
    let mut exec_steps = 0usize;

    while !stack.is_empty() {
        if bound.hit_bound || violation.is_some() {
            break;
        }
        let stack_len = stack.len();
        let (act, parent_state, parent_enabled, parent_done, parent_sleep, parent_last, parent_consec, parent_waits) = {
            let top = stack.last_mut().expect("stack non-empty");
            if top.enabled.is_empty() {
                bound.explored += 1;
                stack.pop();
                trace.pop();
                exec_steps = exec_steps.saturating_sub(1);
                continue;
            }
            let next_tid = top
                .backtrack
                .iter()
                .copied()
                .find(|t| !top.done.contains(t) && !top.sleep.contains(t));
            let Some(tid) = next_tid else {
                if top.done.is_empty() && !top.sleep.is_empty() {
                    bound.pruned_independent += 1;
                }
                stack.pop();
                trace.pop();
                exec_steps = exec_steps.saturating_sub(1);
                continue;
            };

            if stack_len > bound.max_depth {
                bound.hit_bound = true;
                bound.bound_reason = Some(format!("hit max_depth ({})", bound.max_depth));
                break;
            }
            if bound.explored >= bound.max_executions {
                bound.hit_bound = true;
                bound.bound_reason = Some(format!("hit max_executions ({})", bound.max_executions));
                break;
            }
            if exec_steps >= bound.max_steps_per_exec {
                bound.hit_bound = true;
                bound.bound_reason = Some(format!(
                    "hit max_steps_per_exec ({})",
                    bound.max_steps_per_exec
                ));
                break;
            }

            let Some(act) = top.enabled.iter().find(|s| s.task_id == tid).cloned() else {
                top.done.insert(tid);
                continue;
            };
            let parent_state = top.state.clone();
            let parent_enabled = top.enabled.clone();
            let parent_done = top.done.clone();
            let parent_sleep = top.sleep.clone();
            let parent_last = top.last_task;
            let parent_consec = top.consecutive;
            let parent_waits = top.wait_counts.clone();
            top.done.insert(tid);
            (
                act,
                parent_state,
                parent_enabled,
                parent_done,
                parent_sleep,
                parent_last,
                parent_consec,
                parent_waits,
            )
        };
        let tid = act.task_id;

        // Record dynamic backtrack points on any earlier conflicting action.
        for (i, prev_act) in trace.iter().enumerate() {
            if prev_act.task_id != tid && !prev_act.independent(&act) {
                let frame = &mut stack[i];
                if frame.fair_enabled.contains(&tid) {
                    frame.backtrack.insert(tid);
                } else {
                    for &et in &frame.fair_enabled {
                        frame.backtrack.insert(et);
                    }
                }
            }
        }

        let next_state = step(&parent_state, tid);
        trace.push(act.clone());
        exec_steps += 1;

        if let Some((invariant, detail)) = check(&next_state, &trace) {
            bound.explored += 1;
            let schedule: Vec<u32> = trace.iter().map(|s| s.task_id).collect();
            let first_wrong_decision = schedule
                .iter()
                .zip(serial_tasks.iter())
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| schedule.len().saturating_sub(1));
            violation = Some(PorViolation {
                step_index: trace.len() - 1,
                first_wrong_decision,
                schedule,
                invariant,
                detail,
                missed_by_serial: serial_passed,
            });
            break;
        }

        let child_enabled = enabled_actions(&next_state);
        // Sleep set propagation: keep previously slept tasks + independent already-done
        // siblings ONLY while their enabled step remains independent of `act`.
        let mut child_sleep = BTreeSet::new();
        for s_tid in parent_sleep.iter().chain(parent_done.iter()) {
            if *s_tid == tid {
                continue;
            }
            let p_step = parent_enabled.iter().find(|s| s.task_id == *s_tid);
            let c_step = child_enabled.iter().find(|s| s.task_id == *s_tid);
            if let (Some(ps), Some(cs)) = (p_step, c_step) {
                if ps == cs && ps.independent(&act) {
                    child_sleep.insert(*s_tid);
                }
            }
        }

        let consecutive = if parent_last == Some(tid) {
            parent_consec.saturating_add(1)
        } else {
            1
        };
        let mut wait_counts = BTreeMap::new();
        for en_step in &child_enabled {
            if en_step.task_id == tid {
                wait_counts.insert(tid, 0);
            } else {
                let prev = parent_waits.get(&en_step.task_id).copied().unwrap_or(0);
                wait_counts.insert(en_step.task_id, prev.saturating_add(1));
            }
        }
        let child_fair = apply_fairness(
            &child_enabled,
            fairness,
            Some(tid),
            consecutive,
            &wait_counts,
            &mut bound.unfair_skipped,
        );
        let mut child_backtrack = BTreeSet::new();
        if let Some(&first) = child_fair.iter().find(|t| !child_sleep.contains(t)) {
            child_backtrack.insert(first);
        } else if !child_enabled.is_empty() && !child_sleep.is_empty() {
            bound.pruned_independent += 1;
        }

        stack.push(PorFrame {
            state: next_state,
            enabled: child_enabled,
            fair_enabled: child_fair,
            backtrack: child_backtrack,
            done: BTreeSet::new(),
            sleep: child_sleep,
            last_task: Some(tid),
            consecutive,
            wait_counts,
        });
    }

    let exhaustive = !bound.hit_bound && !native_interleavings_missing && bound.unfair_skipped == 0;
    Ok(PorReport {
        model: ScheduleModel::BoundedPor,
        fairness,
        bound,
        native_interleavings_missing,
        exhaustive,
        serial_passed,
        violation,
    })
}

/// Outcome of replaying one [`OfflineDecisionBundle`] against a verified VM module
/// under [`DenyByDefaultReplayHost`].
#[derive(Clone, Debug)]
pub struct OfflineVmReplayResult {
    pub value: Option<Value>,
    pub trap_message: Option<String>,
    pub stdout: String,
    pub host_report: ReplayHostReport,
    pub causal: CausalOrderGraph,
    pub reproduced_failing_seq: bool,
    pub schedule_history: Vec<(usize, usize)>,
    pub bound: SearchBound,
    pub exhaustive: bool,
}

fn trap_code_from_label(label: &str) -> Option<TrapCode> {
    (1..=17u32).filter_map(TrapCode::from_u32).find(|c| {
        c.as_str().eq_ignore_ascii_case(label) || c.short_name().eq_ignore_ascii_case(label)
    })
}

fn trap_matches_expected(err: &VmError, expected: &str) -> bool {
    let exp = expected.trim();
    if exp.is_empty() {
        return false;
    }
    match err {
        VmError::Trap { code, message, .. } => {
            if let Some(exp_code) = trap_code_from_label(exp) {
                return *code == exp_code;
            }
            if let Some(rest) = exp.strip_prefix("trap ") {
                if let Some((name, after_name)) = rest.split_once(" (") {
                    if let Some(exp_code) = trap_code_from_label(name.trim()) {
                        if *code != exp_code {
                            return false;
                        }
                        if let Some((_, msg_and_span)) = after_name.split_once("): ") {
                            let exp_msg = msg_and_span
                                .rsplit_once(" at ")
                                .map_or(msg_and_span, |(m, _)| m);
                            return message
                                .to_ascii_lowercase()
                                .contains(&exp_msg.to_ascii_lowercase());
                        }
                        return true;
                    }
                }
            }
            let exp_lower = exp.to_ascii_lowercase();
            message.to_ascii_lowercase().contains(&exp_lower)
                || err.to_string().to_ascii_lowercase().contains(&exp_lower)
        }
        VmError::Runtime(msg) => msg.to_ascii_lowercase().contains(&exp.to_ascii_lowercase()),
    }
}

fn build_entry_args(
    module: &slime_mir::Module,
    bundle: &OfflineDecisionBundle,
    world_bytes: Option<&[u8]>,
) -> Result<Vec<Value>, ReplayError> {
    let func = module
        .func_by_name(&bundle.entry_fn)
        .ok_or_else(|| ReplayError::InvalidTape {
            reason: format!("entry_fn `{}` not found in module", bundle.entry_fn),
        })?;
    let mut args: Vec<Value> = bundle.entry_args.iter().map(ReplayValue::to_vm).collect();
    match world_bytes {
        Some(wb) => {
            let world = restore_world(&WorldSnapshot { bytes: wb.to_vec() }).map_err(|e| {
                ReplayError::InvalidTape {
                    reason: format!("failed to restore world snapshot: {e}"),
                }
            })?;
            ReplayValue::from_vm(&world)?;
            if func.param_count == args.len() + 1 {
                args.insert(0, world);
            } else if func.param_count == args.len() && func.param_count > 0 {
                args[0] = world;
            } else {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "entry_fn `{}` expects {} args, incompatible with {} entry_args and world snapshot",
                        bundle.entry_fn,
                        func.param_count,
                        args.len()
                    ),
                });
            }
        }
        None if func.param_count != args.len() => {
            return Err(ReplayError::InvalidTape {
                reason: format!(
                    "entry_fn `{}` expects {} args, bundle provides {}",
                    bundle.entry_fn,
                    func.param_count,
                    args.len()
                ),
            });
        }
        None => {}
    }
    Ok(args)
}

/// Replays a compiled VM module strictly offline against `bundle` with zero live
/// writes, causal reconstruction, optional checkpoint resume, and bounded task
/// schedule exploration.
///
/// World snapshot contract: when `resume_checkpoint` selects a checkpoint with
/// `world_bytes` (or when starting fresh with `bundle.initial_world_bytes`), the
/// restored world replaces `entry_args[0]` if `entry_fn.param_count == entry_args.len()`
/// (and `param_count > 0`), or is prepended if `entry_fn.param_count == entry_args.len() + 1`.
/// Any other arity mismatch, or a non-zero `schedule_cursor` on checkpoint resume, is
/// rejected with `ReplayError::InvalidTape`.
pub fn replay_bundle_on_vm(
    vm: &mut Vm<'_>,
    bundle: &OfflineDecisionBundle,
    mode: ReplayMatchMode,
    resume_checkpoint: Option<u32>,
) -> Result<OfflineVmReplayResult, ReplayError> {
    let causal = reconstruct_causal_order(&bundle.effects, &bundle.checkpoints)?;
    if let Some(bad_cp) = causal.checkpoint_cuts.iter().find(|c| !c.downward_closed) {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "checkpoint {} is not downward-closed (missing causal deps: {:?})",
                bad_cp.checkpoint_id, bad_cp.missing_deps
            ),
        });
    }
    let (mut host, world_bytes) = match resume_checkpoint {
        Some(cp_id) => {
            let (h, cp) = DenyByDefaultReplayHost::from_checkpoint(bundle, cp_id, mode)?;
            if cp.schedule_cursor != 0 {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "checkpoint {cp_id} has non-zero schedule_cursor ({}), which cannot be resumed from entry_fn without VM scheduler snapshot",
                        cp.schedule_cursor
                    ),
                });
            }
            (h, cp.world_bytes.as_deref())
        }
        None => (
            DenyByDefaultReplayHost::new(bundle, mode)?,
            bundle.initial_world_bytes.as_deref(),
        ),
    };
    let args = build_entry_args(vm.module, bundle, world_bytes)?;
    let mut sched = if bundle.schedule.choices.is_empty() {
        TaskSchedule::seeded(bundle.seed)
    } else {
        TaskSchedule::from_history(bundle.schedule.choices.clone())
    };
    let exec_res = vm.call_scheduled_with_caps(&bundle.entry_fn, args, &mut sched, &mut host, None);
    let stdout = vm.take_stdout();
    let host_report = host.finish();
    let reproduced_failing_seq = match (bundle.failing_seq, &exec_res) {
        (Some(fseq), Err(err))
            if !host_report.has_divergences() && host_report.last_replayed_seq == Some(fseq) =>
        {
            let failing_effect = bundle.effects.iter().find(|e| e.seq == fseq);
            let outcome_ok = match failing_effect.map(|e| &e.outcome) {
                Some(Err(expected_code)) => {
                    matches!(err, VmError::Trap { code, .. } if code == expected_code)
                }
                Some(Ok(_)) => program_trap(err),
                None => false,
            };
            let expected_ok = match bundle.expected_failure.as_deref() {
                Some(exp) => trap_matches_expected(err, exp),
                None => true,
            };
            outcome_ok && expected_ok
        }
        _ => false,
    };
    let (value, trap_message) = match exec_res {
        Ok(v) => (Some(v), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let exhaustive = bundle.schedule.exhaustive
        && bundle.completeness.is_complete()
        && !bundle.schedule.native_interleavings_missing
        && !bundle.schedule.bound.hit_bound
        && bundle.schedule.bound.unfair_skipped == 0;
    Ok(OfflineVmReplayResult {
        value,
        trap_message,
        stdout,
        host_report,
        causal,
        reproduced_failing_seq,
        schedule_history: sched.history().to_vec(),
        bound: bundle.schedule.bound.clone(),
        exhaustive,
    })
}

/// Outcome of bounded offline VM task-order exploration.
pub type VmOrderExploreResult = (SearchBound, Option<(Vec<(usize, usize)>, OrderError)>);

/// Explores bounded alternative VM `TaskSchedule` orders offline using
/// [`DenyByDefaultReplayHost`] (`PerTaskCausal` mode) and a visible [`SearchBound`].
/// Always sets `exhaustive = false` because native OS thread interleavings are unobserved.
/// Rejects `Truncated` and `Redacted` bundles because incomplete effect tapes cannot
/// certify alternative task orders.
pub fn explore_offline_vm_orders(
    module: &slime_mir::Module,
    bundle: &OfflineDecisionBundle,
    mut bound: SearchBound,
    expected_value: &Value,
    expected_stdout: &str,
) -> Result<VmOrderExploreResult, ReplayError> {
    bundle.validate()?;
    if matches!(
        bundle.completeness,
        Completeness::Truncated { .. } | Completeness::Redacted { .. }
    ) {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "cannot explore task orders on incomplete bundle ({})",
                bundle.completeness.label()
            ),
        });
    }
    bound.explored = 0;
    bound.hit_bound = false;
    bound.bound_reason = None;
    let mut sched = TaskSchedule::default();
    let args = build_entry_args(module, bundle, bundle.initial_world_bytes.as_deref())?;
    let mut first_error = None;

    loop {
        if bound.explored >= bound.max_executions {
            bound.hit_bound = true;
            bound.bound_reason = Some(format!("hit max_executions ({})", bound.max_executions));
            break;
        }
        if bound.max_steps_per_exec == 0 {
            bound.hit_bound = true;
            bound.bound_reason = Some("hit max_steps_per_exec (0)".to_owned());
            break;
        }
        let mut host = DenyByDefaultReplayHost::new(bundle, ReplayMatchMode::PerTaskCausal)?;
        let mut vm = Vm::new(module);
        vm.config.max_steps = vm.config.max_steps.min(bound.max_steps_per_exec as u64);
        let res = vm.call_scheduled_with_caps(
            &bundle.entry_fn,
            args.clone(),
            &mut sched,
            &mut host,
            None,
        );
        let out = vm.take_stdout();
        let report = host.finish();
        bound.explored += 1;

        let hist = sched.history().to_vec();
        if report.has_divergences() {
            first_error = Some((
                hist,
                OrderError::Diverged(format!(
                    "offline replay divergence on schedule {}/{}: {:?}",
                    bound.explored, bound.max_executions, report.divergences[0]
                )),
            ));
            break;
        }
        match res {
            Err(e) if !program_trap(&e) => {
                if matches!(&e, VmError::Trap { message, .. } if message == "VM step limit exceeded")
                {
                    bound.hit_bound = true;
                    bound.bound_reason = Some(format!(
                        "hit max_steps_per_exec ({})",
                        bound.max_steps_per_exec
                    ));
                }
                first_error = Some((hist, OrderError::Inconclusive(e.to_string())));
                break;
            }
            Err(e) => {
                first_error = Some((
                    hist,
                    OrderError::StillBroken(format!("task order {} trapped: {e}", bound.explored)),
                ));
                break;
            }
            Ok(_) if out != expected_stdout => {
                first_error = Some((
                    hist,
                    OrderError::Diverged(format!(
                        "task order {} changed console output",
                        bound.explored
                    )),
                ));
                break;
            }
            Ok(v) if v != *expected_value => {
                first_error = Some((
                    hist,
                    OrderError::StillBroken(format!(
                        "task order {} returned {v:?}, expected {expected_value:?}",
                        bound.explored
                    )),
                ));
                break;
            }
            Ok(_) => {}
        }
        if !sched.advance() {
            break;
        }
    }
    Ok((bound, first_error))
}
