use std::collections::{BTreeMap, VecDeque};

use slime_mir::{Module, TrapCode};
use slime_vm::{
    restore_world, snapshot_world, CapabilityProvider, NullCapabilities, Value, VecWriteTracer,
    Vm, VmError, WorldSnapshot, WriteEvent,
};

use crate::error::ReplayError;
use crate::tape::Tape;

/// Checkpoint ring-buffer enforcing an explicit byte budget.
/// Evicts oldest unpinned entries first and NEVER silently evicts pinned cases.
#[derive(Clone, Debug)]
pub struct CheckpointStore {
    byte_budget: usize,
    entries: VecDeque<(u32, WorldSnapshot, bool)>,
    used_bytes: usize,
    evicted_count: u64,
}

impl CheckpointStore {
    pub fn new(byte_budget: usize) -> Self {
        Self {
            byte_budget,
            entries: VecDeque::new(),
            used_bytes: 0,
            evicted_count: 0,
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn byte_budget(&self) -> usize {
        self.byte_budget
    }

    pub fn evicted_count(&self) -> u64 {
        self.evicted_count
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn earliest_tick(&self) -> Option<u32> {
        self.entries.iter().map(|(t, _, _)| *t).min()
    }

    pub fn pinned_bytes(&self) -> usize {
        self.entries
            .iter()
            .filter(|(_, _, pinned)| *pinned)
            .map(|(_, s, _)| s.bytes.len())
            .sum()
    }

    pub fn insert(&mut self, tick: u32, snap: WorldSnapshot, pinned: bool) -> Result<(), ReplayError> {
        let sz = snap.bytes.len();
        let existing_pos = self.entries.iter().position(|(t, _, _)| *t == tick);
        let pinned_bytes_excl: usize = self
            .entries
            .iter()
            .filter(|(t, _, p)| *p && *t != tick)
            .map(|(_, s, _)| s.bytes.len())
            .sum();
        if pinned_bytes_excl.saturating_add(sz) > self.byte_budget {
            return Err(ReplayError::BudgetExceeded {
                needed_bytes: pinned_bytes_excl.saturating_add(sz),
                budget_bytes: self.byte_budget,
                pinned_bytes: self.pinned_bytes(),
            });
        }
        // Now guaranteed to fit after evicting unpinned entries — mutate transactionally.
        if let Some(pos) = existing_pos {
            if let Some((_, old, _)) = self.entries.remove(pos) {
                self.used_bytes = self.used_bytes.saturating_sub(old.bytes.len());
            }
        }
        while self.used_bytes.saturating_add(sz) > self.byte_budget {
            let Some(pos) = self.entries.iter().position(|(_, _, p)| !*p) else {
                return Err(ReplayError::BudgetExceeded {
                    needed_bytes: self.used_bytes.saturating_add(sz),
                    budget_bytes: self.byte_budget,
                    pinned_bytes: self.pinned_bytes(),
                });
            };
            if let Some((_, evicted, _)) = self.entries.remove(pos) {
                self.used_bytes = self.used_bytes.saturating_sub(evicted.bytes.len());
                self.evicted_count += 1;
            }
        }
        // Keep sorted by tick (usually appended in order).
        let insert_pos = self
            .entries
            .iter()
            .position(|(t, _, _)| *t > tick)
            .unwrap_or(self.entries.len());
        self.entries.insert(insert_pos, (tick, snap, pinned));
        self.used_bytes += sz;
        Ok(())
    }

    pub fn pin(&mut self, tick: u32) -> bool {
        if let Some(entry) = self.entries.iter_mut().find(|(t, _, _)| *t == tick) {
            entry.2 = true;
            true
        } else {
            false
        }
    }

    /// Returns the nearest retained checkpoint at or before `tick`.
    pub fn nearest_at_or_before(&self, tick: u32) -> Option<(u32, &WorldSnapshot)> {
        self.entries
            .iter()
            .rev()
            .find(|(t, _, _)| *t <= tick)
            .map(|(t, s, _)| (*t, s))
    }

    pub fn get_exact(&self, tick: u32) -> Option<&WorldSnapshot> {
        self.entries
            .iter()
            .find(|(t, _, _)| *t == tick)
            .map(|(_, s, _)| s)
    }
}

#[derive(Clone, Debug)]
pub struct RunConfig {
    pub step_fn: String,
    pub checkpoint_interval: u32,
    pub checkpoint_budget_bytes: usize,
    pub retain_origin: bool,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            step_fn: "step".into(),
            checkpoint_interval: 10,
            checkpoint_budget_bytes: 16 * 1024 * 1024,
            retain_origin: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TickDiff<O> {
    pub tick: u32,
    pub left: O,
    pub right: O,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffResult<O> {
    pub common_end_tick: u32,
    pub first_diff: Option<TickDiff<O>>,
    pub diff_count: u32,
    pub reconverged_after_diff: bool,
    /// `(left_len, right_len)` if the runs have different lengths.
    pub unpaired_suffix: Option<(u32, u32)>,
}

#[derive(Clone, Debug)]
pub struct DivergenceWitness<O> {
    pub diff: TickDiff<O>,
    pub transition_tick: u32,
    pub input: Value,
    pub left_writes: Vec<WriteEvent>,
    pub right_writes: Vec<WriteEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FailureReason {
    Trap(TrapCode),
    Predicate,
}

#[derive(Clone, Debug)]
pub struct MinimizeResult {
    pub reason: FailureReason,
    pub original_len: u32,
    pub minimized_tape: Tape<Value>,
    pub steps_used: usize,
    pub budget: usize,
    pub found_smaller: bool,
}

/// Validates and applies typed `@params` replacements to a `Vm` instance.
/// Only globals explicitly marked `is_param == true` may be replaced (no magic symbol patching).
fn apply_params(vm: &mut Vm<'_>, params: &BTreeMap<String, Value>) -> Result<(), ReplayError> {
    for (name, val) in params {
        let Some(g) = vm.module.globals.iter().find(|g| g.name == *name) else {
            return Err(ReplayError::InvalidParam {
                name: name.clone(),
                reason: "global does not exist in module".into(),
            });
        };
        if !g.is_param {
            return Err(ReplayError::InvalidParam {
                name: name.clone(),
                reason: "only globals marked @params may be replaced in an experiment".into(),
            });
        }
        vm.write_global(g.id, val.clone()).map_err(|e| ReplayError::Runtime(e.to_string()))?;
    }
    Ok(())
}

/// Advances a world value through `step_fn` for one transition `(tick -> tick + 1)`.
#[allow(clippy::too_many_arguments)]
fn step_once(
    module: &Module,
    step_fn: &str,
    params: &BTreeMap<String, Value>,
    world: Value,
    input: Value,
    tick: u32,
    caps: &mut dyn CapabilityProvider,
    mut tracer: Option<&mut VecWriteTracer>,
) -> Result<Value, ReplayError> {
    let mut vm = Vm::new(module);
    vm.tick = tick as u64;
    apply_params(&mut vm, params)?;
    let hook = tracer.as_mut().map(|t| *t as &mut dyn slime_vm::WriteTraceHook);
    vm.call_by_name_with_caps(step_fn, vec![world, input], caps, hook)
        .map_err(|err| match err {
            VmError::Trap { code, message, .. } => ReplayError::VmTrap { code, message },
            VmError::Runtime(m) => ReplayError::Runtime(m),
        })
}

#[derive(Clone, Debug)]
struct RunSegment {
    start_tick: u32,
    step_fn: String,
    params: BTreeMap<String, Value>,
}

/// Recorded deterministic execution run (`Run<W, I>`) over `slime-vm`.
/// Tick 0 holds `initial_state`; `tape.inputs[t]` transitions state `t -> t + 1`.
pub struct Run<'m> {
    pub module: &'m Module,
    pub step_fn: String,
    pub params: BTreeMap<String, Value>,
    segments: Vec<RunSegment>,
    pub tape: Tape<Value>,
    pub checkpoints: CheckpointStore,
    pub retain_origin: bool,
    origin_snapshot: Option<WorldSnapshot>,
    pub checkpoint_interval: u32,
    pub final_tick: u32,
}

impl<'m> Run<'m> {
    fn segment_for(&self, tick: u32) -> (&str, &BTreeMap<String, Value>) {
        let mut cur = &self.segments[0];
        for seg in &self.segments[1..] {
            if seg.start_tick <= tick {
                cur = seg;
            } else {
                break;
            }
        }
        (&cur.step_fn, &cur.params)
    }

    pub fn simulate(
        module: &'m Module,
        initial_world: Value,
        tape: Tape<Value>,
        params: BTreeMap<String, Value>,
        config: RunConfig,
    ) -> Result<Self, ReplayError> {
        tape.validate()?;
        let origin_snap = snapshot_world(&initial_world)
            .map_err(|c| ReplayError::Runtime(format!("initial world not snapshot-safe: {:?}", c)))?;
        let mut checkpoints = CheckpointStore::new(config.checkpoint_budget_bytes);
        if config.retain_origin {
            let _ = checkpoints.insert(0, origin_snap.clone(), true);
        }

        let mut cur = initial_world;
        let mut caps = NullCapabilities;
        for t in 0..tape.len() {
            let inp = tape.inputs[t as usize].clone();
            cur = step_once(module, &config.step_fn, &params, cur, inp, t, &mut caps, None)?;
            let next_tick = t + 1;
            if config.checkpoint_interval > 0
                && (next_tick % config.checkpoint_interval == 0 || next_tick == tape.len())
            {
                let snap = snapshot_world(&cur).map_err(|c| {
                    ReplayError::Runtime(format!("world not snapshot-safe at tick {}: {:?}", next_tick, c))
                })?;
                // Best-effort ring-buffer insertion; if budget is completely pinned, skip optional cache.
                let _ = checkpoints.insert(next_tick, snap, false);
            }
        }

        let segments = vec![RunSegment {
            start_tick: 0,
            step_fn: config.step_fn.clone(),
            params: params.clone(),
        }];
        Ok(Self {
            module,
            step_fn: config.step_fn,
            params,
            segments,
            final_tick: tape.len(),
            tape,
            checkpoints,
            retain_origin: config.retain_origin,
            origin_snapshot: if config.retain_origin {
                Some(origin_snap)
            } else {
                None
            },
            checkpoint_interval: config.checkpoint_interval,
        })
    }

    pub fn earliest_reachable_tick(&self) -> Option<u32> {
        if self.origin_snapshot.is_some() {
            Some(0)
        } else {
            self.checkpoints.earliest_tick()
        }
    }

    /// Reconstructs the read-only world state at `tick` (0-based).
    pub fn at(&self, tick: u32) -> Result<Value, ReplayError> {
        if tick > self.final_tick {
            return Err(ReplayError::MissingHistory {
                requested: tick,
                earliest: self.earliest_reachable_tick().unwrap_or(0),
                latest: self.final_tick,
            });
        }
        if let Some(snap) = self.checkpoints.get_exact(tick) {
            return restore_world(snap).map_err(ReplayError::Runtime);
        }
        let (start_tick, base_snap) = if let Some((ct, snap)) = self.checkpoints.nearest_at_or_before(tick) {
            (ct, snap)
        } else if let Some(ref origin) = self.origin_snapshot {
            (0, origin)
        } else {
            return Err(ReplayError::MissingHistory {
                requested: tick,
                earliest: self.earliest_reachable_tick().unwrap_or(self.final_tick),
                latest: self.final_tick,
            });
        };

        let mut cur = restore_world(base_snap).map_err(ReplayError::Runtime)?;
        let mut caps = NullCapabilities;
        for t in start_tick..tick {
            let (sfn, sp) = self.segment_for(t);
            let inp = self.tape.inputs[t as usize].clone();
            cur = step_once(self.module, sfn, sp, cur, inp, t, &mut caps, None)?;
        }
        Ok(cur)
    }

    pub fn final_state(&self) -> Result<Value, ReplayError> {
        self.at(self.final_tick)
    }

    /// Materializes states `0..=final_tick` sequentially in a single pass.
    pub fn materialize_all(&self) -> Result<Vec<Value>, ReplayError> {
        let mut cur = self.at(0)?;
        let mut out = Vec::with_capacity(self.final_tick as usize + 1);
        out.push(cur.clone());
        let mut caps = NullCapabilities;
        for t in 0..self.final_tick {
            let (sfn, sp) = self.segment_for(t);
            let inp = self.tape.inputs[t as usize].clone();
            cur = step_once(self.module, sfn, sp, cur, inp, t, &mut caps, None)?;
            out.push(cur.clone());
        }
        Ok(out)
    }

    pub fn first(&self, pred: impl Fn(&Value) -> bool) -> Result<Option<(u32, Value)>, ReplayError> {
        let mut cur = self.at(0)?;
        if pred(&cur) {
            return Ok(Some((0, cur)));
        }
        let mut caps = NullCapabilities;
        for t in 0..self.final_tick {
            let (sfn, sp) = self.segment_for(t);
            let inp = self.tape.inputs[t as usize].clone();
            cur = step_once(self.module, sfn, sp, cur, inp, t, &mut caps, None)?;
            if pred(&cur) {
                return Ok(Some((t + 1, cur)));
            }
        }
        Ok(None)
    }

    pub fn contains(&self, pred: impl Fn(&Value) -> bool) -> Result<bool, ReplayError> {
        Ok(self.first(pred)?.is_some())
    }

    /// Replays the entire tape from tick 0 using a different step function and/or `@params`.
    pub fn replay_using(
        &self,
        step_fn: impl Into<String>,
        params_override: Option<BTreeMap<String, Value>>,
    ) -> Result<Run<'m>, ReplayError> {
        let init = self.at(0)?;
        let cfg = RunConfig {
            step_fn: step_fn.into(),
            checkpoint_interval: self.checkpoint_interval,
            checkpoint_budget_bytes: self.checkpoints.byte_budget(),
            retain_origin: self.retain_origin,
        };
        Self::simulate(
            self.module,
            init,
            self.tape.clone(),
            params_override.unwrap_or_else(|| self.params.clone()),
            cfg,
        )
    }

    /// Starts a private experiment at the end of `after_tick`.
    /// The next input applied by the branch is `tape.inputs[after_tick]`, advancing `after_tick -> after_tick + 1`.
    /// The original `Run` stays completely immutable.
    pub fn branch(&self, after_tick: u32) -> Result<Branch<'m>, ReplayError> {
        let state = self.at(after_tick)?;
        let mut prefix_segments: Vec<RunSegment> = self
            .segments
            .iter()
            .filter(|s| s.start_tick < after_tick || s.start_tick == 0)
            .cloned()
            .collect();
        if prefix_segments.is_empty() {
            prefix_segments.push(RunSegment {
                start_tick: 0,
                step_fn: self.step_fn.clone(),
                params: self.params.clone(),
            });
        }
        Ok(Branch {
            module: self.module,
            prefix_segments,
            step_fn: self.step_fn.clone(),
            params: self.params.clone(),
            after_tick,
            prefix_snapshot: snapshot_world(&state)
                .map_err(|c| ReplayError::Runtime(format!("branch state not snapshot-safe: {:?}", c)))?,
            parent_origin: self.origin_snapshot.clone(),
            tape: self.tape.clone(),
            checkpoint_interval: self.checkpoint_interval,
            checkpoint_budget_bytes: self.checkpoints.byte_budget(),
        })
    }

    /// Compares two runs tick-by-tick across their common interval `0..=min(len_a, len_b)`.
    /// Detects earliest divergence AND whether trajectories later reconverged.
    pub fn diff<O: PartialEq + Clone>(
        &self,
        other: &Run<'_>,
        observe: impl Fn(&Value) -> O,
    ) -> Result<DiffResult<O>, ReplayError> {
        let common = self.final_tick.min(other.final_tick);
        let unpaired_suffix = if self.final_tick != other.final_tick {
            Some((self.final_tick, other.final_tick))
        } else {
            None
        };

        let mut cur_a = self.at(0)?;
        let mut cur_b = other.at(0)?;
        let mut caps_a = NullCapabilities;
        let mut caps_b = NullCapabilities;

        let mut first_diff: Option<TickDiff<O>> = None;
        let mut diff_count = 0u32;
        let mut matched_after_diff = false;

        let oa0 = observe(&cur_a);
        let ob0 = observe(&cur_b);
        if oa0 != ob0 {
            first_diff = Some(TickDiff {
                tick: 0,
                left: oa0,
                right: ob0,
            });
            diff_count += 1;
        }

        for t in 0..common {
            let (sfn_a, sp_a) = self.segment_for(t);
            let (sfn_b, sp_b) = other.segment_for(t);
            cur_a = step_once(
                self.module,
                sfn_a,
                sp_a,
                cur_a,
                self.tape.inputs[t as usize].clone(),
                t,
                &mut caps_a,
                None,
            )?;
            cur_b = step_once(
                other.module,
                sfn_b,
                sp_b,
                cur_b,
                other.tape.inputs[t as usize].clone(),
                t,
                &mut caps_b,
                None,
            )?;
            let oa = observe(&cur_a);
            let ob = observe(&cur_b);
            if oa != ob {
                if first_diff.is_none() {
                    first_diff = Some(TickDiff {
                        tick: t + 1,
                        left: oa,
                        right: ob,
                    });
                }
                diff_count += 1;
            } else if first_diff.is_some() {
                matched_after_diff = true;
            }
        }

        Ok(DiffResult {
            common_end_tick: common,
            first_diff,
            diff_count,
            reconverged_after_diff: matched_after_diff,
            unpaired_suffix,
        })
    }

    /// Finds the earliest diverging tick `t`, then reruns ONLY the transition `t - 1 -> t`
    /// on both runs with `slime_vm::VecWriteTracer` enabled to return exact source spans,
    /// field paths, old values, and new values.
    pub fn pinpoint_divergence<O: PartialEq + Clone>(
        &self,
        other: &Run<'_>,
        observe: impl Fn(&Value) -> O,
    ) -> Result<Option<DivergenceWitness<O>>, ReplayError> {
        let diff_res = self.diff(other, observe)?;
        let Some(td) = diff_res.first_diff else {
            return Ok(None);
        };
        if td.tick == 0 {
            return Ok(Some(DivergenceWitness {
                diff: td,
                transition_tick: 0,
                input: Value::Unit,
                left_writes: Vec::new(),
                right_writes: Vec::new(),
            }));
        }
        let trans_tick = td.tick - 1;
        let state_a = self.at(trans_tick)?;
        let state_b = other.at(trans_tick)?;
        let inp_a = self.tape.inputs[trans_tick as usize].clone();
        let inp_b = other.tape.inputs[trans_tick as usize].clone();
        let (sfn_a, sp_a) = self.segment_for(trans_tick);
        let (sfn_b, sp_b) = other.segment_for(trans_tick);

        let mut tr_a = VecWriteTracer::default();
        let mut tr_b = VecWriteTracer::default();
        let mut caps_a = NullCapabilities;
        let mut caps_b = NullCapabilities;
        let _ = step_once(
            self.module,
            sfn_a,
            sp_a,
            state_a,
            inp_a.clone(),
            trans_tick,
            &mut caps_a,
            Some(&mut tr_a),
        )?;
        let _ = step_once(
            other.module,
            sfn_b,
            sp_b,
            state_b,
            inp_b,
            trans_tick,
            &mut caps_b,
            Some(&mut tr_b),
        )?;

        Ok(Some(DivergenceWitness {
            diff: td,
            transition_tick: trans_tick,
            input: inp_a,
            left_writes: tr_a.events,
            right_writes: tr_b.events,
        }))
    }

    /// Minimizes the input tape via span removal (binary chunk delta-debugging)
    /// and input value simplification while strictly preserving the exact failure reason
    /// (`FailureReason::Trap(code)` or `FailureReason::Predicate`).
    pub fn minimize(
        &self,
        failure_pred: impl Fn(&Value) -> bool,
        neutral: Value,
        budget: usize,
    ) -> Result<MinimizeResult, ReplayError> {
        let init = self.at(0)?;
        let eval_reason = |tape: &Tape<Value>| -> Option<FailureReason> {
            let mut cur = init.clone();
            let mut caps = NullCapabilities;
            for t in 0..tape.len() {
                let (sfn, sp) = self.segment_for(t);
                match step_once(
                    self.module,
                    sfn,
                    sp,
                    cur,
                    tape.inputs[t as usize].clone(),
                    t,
                    &mut caps,
                    None,
                ) {
                    Ok(next) => cur = next,
                    Err(ReplayError::VmTrap { code, .. }) => return Some(FailureReason::Trap(code)),
                    Err(_) => return None,
                }
            }
            if failure_pred(&cur) {
                Some(FailureReason::Predicate)
            } else {
                None
            }
        };

        let Some(target_reason) = eval_reason(&self.tape) else {
            return Err(ReplayError::Runtime(
                "cannot minimize: original tape does not exhibit failure".into(),
            ));
        };

        let orig_len = self.tape.len();
        let mut best = self.tape.clone();
        let mut steps = 0usize;

        // Phase 1: Delta-debugging span removal.
        let mut chunk = best.len() / 2;
        while chunk >= 1 && steps < budget {
            let mut i = 0usize;
            while i < best.inputs.len() && steps < budget {
                let end = (i + chunk as usize).min(best.inputs.len());
                if best.inputs.len() <= end - i {
                    break;
                }
                let mut candidate = best.clone();
                candidate.inputs.drain(i..end);
                steps += 1;
                if eval_reason(&candidate).as_ref() == Some(&target_reason) {
                    best = candidate;
                } else {
                    i += chunk as usize;
                }
            }
            chunk /= 2;
        }

        // Phase 2: Replace individual inputs with `neutral` if failure reason still matches.
        for i in 0..best.inputs.len() {
            if steps >= budget {
                break;
            }
            if best.inputs[i].bit_eq(&neutral) {
                continue;
            }
            let mut candidate = best.clone();
            candidate.inputs[i] = neutral.clone();
            steps += 1;
            if eval_reason(&candidate).as_ref() == Some(&target_reason) {
                best = candidate;
            }
        }

        let found_smaller = best.len() < orig_len;
        Ok(MinimizeResult {
            reason: target_reason,
            original_len: orig_len,
            minimized_tape: best,
            steps_used: steps,
            budget,
            found_smaller,
        })
    }
}

/// Mutable experiment forked after `after_tick`, keeping its parent `Run` immutable.
pub struct Branch<'m> {
    module: &'m Module,
    prefix_segments: Vec<RunSegment>,
    step_fn: String,
    params: BTreeMap<String, Value>,
    pub after_tick: u32,
    prefix_snapshot: WorldSnapshot,
    parent_origin: Option<WorldSnapshot>,
    tape: Tape<Value>,
    checkpoint_interval: u32,
    checkpoint_budget_bytes: usize,
}

impl<'m> Branch<'m> {
    /// Replaces a named `@params` parameter (rejected if not declared `is_param == true`).
    pub fn replace_param(&mut self, name: impl Into<String>, value: Value) -> Result<(), ReplayError> {
        let name = name.into();
        let Some(g) = self.module.globals.iter().find(|g| g.name == name) else {
            return Err(ReplayError::InvalidParam {
                name,
                reason: "global not found".into(),
            });
        };
        if !g.is_param {
            return Err(ReplayError::InvalidParam {
                name,
                reason: "only @params globals may be replaced".into(),
            });
        }
        self.params.insert(name, value);
        Ok(())
    }

    pub fn set_step(&mut self, step_fn: impl Into<String>) {
        self.step_fn = step_fn.into();
    }

    pub fn replace_input(&mut self, tick: u32, value: Value) -> Result<(), ReplayError> {
        if tick < self.after_tick || tick >= self.tape.len() {
            return Err(ReplayError::InvalidTick {
                tick,
                max: self.tape.len().saturating_sub(1),
            });
        }
        self.tape.inputs[tick as usize] = value;
        Ok(())
    }

    /// Advances `additional_ticks` past `after_tick` using recorded inputs, returning a new `Run`
    /// that preserves the exact parent prefix `0..=after_tick` and switches to the branch's
    /// step/params for `after_tick..after_tick + additional_ticks`!
    pub fn run(&self, additional_ticks: u32) -> Result<Run<'m>, ReplayError> {
        let end_tick = self
            .after_tick
            .checked_add(additional_ticks)
            .ok_or(ReplayError::InvalidTick {
                tick: u32::MAX,
                max: self.tape.len(),
            })?;
        if end_tick > self.tape.len() {
            return Err(ReplayError::MissingHistory {
                requested: end_tick,
                earliest: self.after_tick,
                latest: self.tape.len(),
            });
        }
        let mut checkpoints = CheckpointStore::new(self.checkpoint_budget_bytes);
        if let Some(ref origin) = self.parent_origin {
            let _ = checkpoints.insert(0, origin.clone(), true);
        }
        let _ = checkpoints.insert(self.after_tick, self.prefix_snapshot.clone(), true);

        let mut cur = restore_world(&self.prefix_snapshot).map_err(ReplayError::Runtime)?;
        let mut caps = NullCapabilities;
        for t in self.after_tick..end_tick {
            let inp = self.tape.inputs[t as usize].clone();
            cur = step_once(self.module, &self.step_fn, &self.params, cur, inp, t, &mut caps, None)?;
            let next_tick = t + 1;
            if self.checkpoint_interval > 0
                && (next_tick % self.checkpoint_interval == 0 || next_tick == end_tick)
            {
                let snap = snapshot_world(&cur).map_err(|c| {
                    ReplayError::Runtime(format!("branch world not snapshot-safe: {:?}", c))
                })?;
                let _ = checkpoints.insert(next_tick, snap, false);
            }
        }

        let mut segments = self.prefix_segments.clone();
        segments.push(RunSegment {
            start_tick: self.after_tick,
            step_fn: self.step_fn.clone(),
            params: self.params.clone(),
        });

        let mut sub_tape = self.tape.clone();
        sub_tape.inputs.truncate(end_tick as usize);
        Ok(Run {
            module: self.module,
            step_fn: self.step_fn.clone(),
            params: self.params.clone(),
            segments,
            tape: sub_tape,
            checkpoints,
            retain_origin: self.parent_origin.is_some(),
            origin_snapshot: self.parent_origin.clone(),
            checkpoint_interval: self.checkpoint_interval,
            final_tick: end_tick,
        })
    }
}
