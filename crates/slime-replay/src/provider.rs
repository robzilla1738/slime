use std::collections::HashMap;

use slime_mir::{FuncId, Module, TrapCode, Type};
use slime_vm::{
    restore_world, snapshot_world, CapabilityProvider, NullCapabilities, Value, Vm, VmError,
};

use crate::run::CheckpointStore;
use crate::tape::{Tape, TapeHeader};

#[derive(Clone, Debug)]
struct RunSegment {
    start_tick: u32,
    step_fn: FuncId,
    params: Option<Value>,
}

#[derive(Clone, Debug)]
struct StoredRun {
    tape_id: u64,
    ticks: u32,
    segments: Vec<RunSegment>,
    checkpoints: CheckpointStore,
}

impl StoredRun {
    fn segment_for(&self, tick: u32) -> &RunSegment {
        let mut cur = &self.segments[0];
        for seg in &self.segments[1..] {
            if seg.start_tick <= tick {
                cur = seg;
            } else {
                break;
            }
        }
        cur
    }
}

#[derive(Clone, Debug)]
struct StoredBranch {
    tape_id: u64,
    after_tick: u32,
    prefix_segments: Vec<RunSegment>,
    prefix_origin: slime_vm::WorldSnapshot,
    prefix_state: slime_vm::WorldSnapshot,
    step_fn: FuncId,
    params: Option<Value>,
}

/// Live `"Replay"` `CapabilityProvider` backing programmable-history operations
/// (`Tape.generate`, `tape.shift`, `simulate`, `run.at`, `run.final_state`, `run.first`,
/// `run.branch`, `branch.set_params`, `branch.set_step`, `branch.run`, `run.replay`, `run.diff`)
/// directly inside `slime-vm` and `slime test`!
///
/// Exact `"Replay"` method contract:
/// - `"tape_generate"` `[len: U32, gen_fn: Func, ...extra_args]` -> `U64(tape_id)`
/// - `"tape_shift"` `[tape_id: U64, delta: I32|I64, target_fn?: Func, neutral_fn?: Func, neutral_val?: Value]` -> `U64(new_tape_id)`
/// - `"simulate"` `[initial_world: W, tape_id: U64, ticks: U32, params?: P, step_fn?: Func]` -> `U64(run_id)`
/// - `"run_at"` `[run_id: U64, tick: U32]` -> `W`
/// - `"run_final_state"` `[run_id: U64]` -> `W`
/// - `"run_first"` `[run_id: U64, pred_fn: Func, ...extra_args]` -> `Tuple([Bool(found), U32(tick), W])`
/// - `"run_branch"` `[run_id: U64, after_tick: U32]` -> `U64(branch_id)`
/// - `"branch_set_params"` `[branch_id: U64, params: P]` -> `Unit`
/// - `"branch_set_step"` `[branch_id: U64, step_fn: Func]` -> `Unit`
/// - `"branch_run"` `[branch_id: U64, additional_ticks: U32]` -> `U64(new_run_id)`
/// - `"run_replay"` `[run_id: U64, params?: P, step_fn?: Func]` -> `U64(new_run_id)`
/// - `"run_diff"` `[run_a: U64, run_b: U64, obs_fn: Func, ...extra_args]` -> `Tuple([Bool(found), U32(tick), left_obs, right_obs])`
pub struct ReplayCapabilityProvider<'m> {
    module: &'m Module,
    default_step_fn: Option<FuncId>,
    checkpoint_interval: u32,
    checkpoint_budget_bytes: usize,
    next_id: u64,
    tapes: HashMap<u64, Tape<Value>>,
    runs: HashMap<u64, StoredRun>,
    branches: HashMap<u64, StoredBranch>,
}

impl<'m> ReplayCapabilityProvider<'m> {
    pub fn new(module: &'m Module) -> Self {
        let default_step_fn = module
            .functions
            .iter()
            .find(|f| f.is_step)
            .map(|f| f.id);
        Self::for_step(module, default_step_fn)
    }

    /// Construct fresh replay state using the step already located by the VM.
    pub fn from_image(image: &slime_vm::VmImage<'m>) -> Self {
        Self::for_step(image.module(), image.default_step())
    }

    fn for_step(module: &'m Module, default_step_fn: Option<FuncId>) -> Self {
        Self {
            module,
            default_step_fn,
            checkpoint_interval: 8,
            checkpoint_budget_bytes: 16 * 1024 * 1024,
            next_id: 1,
            tapes: HashMap::new(),
            runs: HashMap::new(),
            branches: HashMap::new(),
        }
    }

    pub fn with_default_step(mut self, step_fn: FuncId) -> Self {
        self.default_step_fn = Some(step_fn);
        self
    }

    pub fn with_checkpoint_policy(mut self, interval: u32, budget_bytes: usize) -> Self {
        self.checkpoint_interval = interval;
        self.checkpoint_budget_bytes = budget_bytes;
        self
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn invoke_pure(&self, fid: FuncId, args: Vec<Value>) -> Result<Value, TrapCode> {
        let mut vm = Vm::new(self.module);
        let mut caps = NullCapabilities;
        vm.call(fid, args, &mut caps, None).map_err(vm_err_to_trap)
    }

    fn invoke_step(
        &self,
        fid: FuncId,
        world: Value,
        input: Value,
        params: Option<&Value>,
        tick: u32,
    ) -> Result<Value, TrapCode> {
        let func = self
            .module
            .functions
            .get(fid.index())
            .ok_or(TrapCode::Panic)?;
        let mut vm = Vm::new(self.module);
        vm.tick = tick as u64;
        let mut caps = NullCapabilities;

        let mut rest = vec![input];
        if let Some(p) = params {
            if func.param_count >= 3 {
                rest.push(p.clone());
            }
        }
        let first_is_mut_ref = func
            .param_locals()
            .first()
            .is_some_and(|l| matches!(l.ty, Type::Ref { mutable: true, .. }));
        if first_is_mut_ref {
            let (updated, _ret) = vm
                .call_with_mut_first(fid, world, rest, &mut caps, None)
                .map_err(vm_err_to_trap)?;
            Ok(updated)
        } else {
            let mut full = Vec::with_capacity(1 + rest.len());
            full.push(world);
            full.append(&mut rest);
            vm.call(fid, full, &mut caps, None).map_err(vm_err_to_trap)
        }
    }

    fn run_state_at(&self, run: &StoredRun, tick: u32) -> Result<Value, TrapCode> {
        if tick > run.ticks {
            return Err(TrapCode::OutOfBounds);
        }
        if let Some(snap) = run.checkpoints.get_exact(tick) {
            return restore_world(snap).map_err(|_| TrapCode::Panic);
        }
        let (start_tick, base_snap) = run
            .checkpoints
            .nearest_at_or_before(tick)
            .ok_or(TrapCode::OutOfBounds)?;
        let tape = self.tapes.get(&run.tape_id).ok_or(TrapCode::StaleHandle)?;
        let mut cur = restore_world(base_snap).map_err(|_| TrapCode::Panic)?;
        for t in start_tick..tick {
            let seg = run.segment_for(t);
            let inp = tape.inputs.get(t as usize).ok_or(TrapCode::OutOfBounds)?.clone();
            cur = self.invoke_step(seg.step_fn, cur, inp, seg.params.as_ref(), t)?;
        }
        Ok(cur)
    }

    fn simulate_into_run(
        &mut self,
        initial_world: Value,
        tape_id: u64,
        ticks: u32,
        params: Option<Value>,
        step_fn: FuncId,
    ) -> Result<u64, TrapCode> {
        let tape = self.tapes.get(&tape_id).ok_or(TrapCode::StaleHandle)?.clone();
        if ticks as usize > tape.inputs.len() {
            return Err(TrapCode::OutOfBounds);
        }
        let origin_snap = snapshot_world(&initial_world)?;
        let mut checkpoints = CheckpointStore::new(self.checkpoint_budget_bytes);
        let _ = checkpoints.insert(0, origin_snap, true);

        let mut cur = initial_world;
        for t in 0..ticks {
            let inp = tape.inputs[t as usize].clone();
            cur = self.invoke_step(step_fn, cur, inp, params.as_ref(), t)?;
            let next_tick = t + 1;
            if self.checkpoint_interval > 0
                && (next_tick % self.checkpoint_interval == 0 || next_tick == ticks)
            {
                let snap = snapshot_world(&cur)?;
                let _ = checkpoints.insert(next_tick, snap, false);
            }
        }
        let id = self.alloc_id();
        self.runs.insert(
            id,
            StoredRun {
                tape_id,
                ticks,
                segments: vec![RunSegment {
                    start_tick: 0,
                    step_fn,
                    params,
                }],
                checkpoints,
            },
        );
        Ok(id)
    }

    fn handle_tape_generate(&mut self, args: &[Value]) -> Result<Value, TrapCode> {
        let len = as_u32(args.first().ok_or(TrapCode::Panic)?)?;
        let gen_fn = as_func(args.get(1).ok_or(TrapCode::Panic)?)?;
        let extras = &args[2..];
        let mut inputs = Vec::with_capacity(len as usize);
        for t in 0..len {
            let mut cb_args = Vec::with_capacity(1 + extras.len());
            cb_args.push(Value::U32(t));
            cb_args.extend(extras.iter().cloned());
            inputs.push(self.invoke_pure(gen_fn, cb_args)?);
        }
        let tape = Tape::new(TapeHeader::default(), inputs).map_err(|_| TrapCode::Panic)?;
        let id = self.alloc_id();
        self.tapes.insert(id, tape);
        Ok(Value::U64(id))
    }

    fn handle_tape_shift(&mut self, args: &[Value]) -> Result<Value, TrapCode> {
        let tape_id = as_u64(args.first().ok_or(TrapCode::Panic)?)?;
        let delta = as_i64(args.get(1).ok_or(TrapCode::Panic)?)?;
        let src = self.tapes.get(&tape_id).ok_or(TrapCode::StaleHandle)?.clone();

        let new_tape = if args.len() >= 5 {
            let target_fn = as_func(&args[2])?;
            let neutral_fn = as_func(&args[3])?;
            let neutral_val = args[4].clone();
            src.shift(
                |v| matches!(self.invoke_pure(target_fn, vec![v.clone()]), Ok(Value::Bool(true))),
                |v| matches!(self.invoke_pure(neutral_fn, vec![v.clone()]), Ok(Value::Bool(true))),
                neutral_val,
                delta,
            )
        } else {
            let neutral_val = match src.inputs.first() {
                Some(Value::Struct { id, fields }) if fields.len() == 1 && matches!(fields[0], Value::Bool(_)) => {
                    Value::Struct { id: *id, fields: vec![Value::Bool(false)] }
                }
                _ => Value::Bool(false),
            };
            src.shift(
                is_active_input,
                |v| !is_active_input(v),
                neutral_val,
                delta,
            )
        }
        .map_err(|_| TrapCode::OutOfBounds)?;

        let id = self.alloc_id();
        self.tapes.insert(id, new_tape);
        Ok(Value::U64(id))
    }

    fn handle_simulate(&mut self, args: &[Value]) -> Result<Value, TrapCode> {
        let initial = args.first().ok_or(TrapCode::Panic)?.clone();
        let tape_id = as_u64(args.get(1).ok_or(TrapCode::Panic)?)?;
        let ticks = as_u32(args.get(2).ok_or(TrapCode::Panic)?)?;
        let params = args.get(3).and_then(|v| match v {
            Value::Unit => None,
            other => Some(other.clone()),
        });
        let step_fn = match args.get(4) {
            Some(Value::Func(fid)) => *fid,
            _ => self.default_step_fn.ok_or(TrapCode::MissingCapability)?,
        };
        let id = self.simulate_into_run(initial, tape_id, ticks, params, step_fn)?;
        Ok(Value::U64(id))
    }

    fn handle_run_first(&self, args: &[Value]) -> Result<Value, TrapCode> {
        let run_id = as_u64(args.first().ok_or(TrapCode::Panic)?)?;
        let pred_fn = as_func(args.get(1).ok_or(TrapCode::Panic)?)?;
        let extras = &args[2..];
        let run = self.runs.get(&run_id).ok_or(TrapCode::StaleHandle)?;
        let tape = self.tapes.get(&run.tape_id).ok_or(TrapCode::StaleHandle)?;

        let init = self.run_state_at(run, 0)?;
        let mut cur = init.clone();
        let mut cb_args = Vec::with_capacity(1 + extras.len());
        cb_args.push(cur.clone());
        cb_args.extend(extras.iter().cloned());
        if as_bool(&self.invoke_pure(pred_fn, cb_args)?)? {
            return Ok(Value::Tuple(vec![Value::Bool(true), Value::U32(0), cur]));
        }
        for t in 0..run.ticks {
            let seg = run.segment_for(t);
            let inp = tape.inputs[t as usize].clone();
            cur = self.invoke_step(seg.step_fn, cur, inp, seg.params.as_ref(), t)?;
            let mut cb_args = Vec::with_capacity(1 + extras.len());
            cb_args.push(cur.clone());
            cb_args.extend(extras.iter().cloned());
            if as_bool(&self.invoke_pure(pred_fn, cb_args)?)? {
                return Ok(Value::Tuple(vec![Value::Bool(true), Value::U32(t + 1), cur]));
            }
        }
        Ok(Value::Tuple(vec![Value::Bool(false), Value::U32(0), init]))
    }

    fn handle_run_branch(&mut self, args: &[Value]) -> Result<Value, TrapCode> {
        let run_id = as_u64(args.first().ok_or(TrapCode::Panic)?)?;
        let after_tick = as_u32(args.get(1).ok_or(TrapCode::Panic)?)?;
        let run = self.runs.get(&run_id).ok_or(TrapCode::StaleHandle)?.clone();
        if after_tick > run.ticks {
            return Err(TrapCode::OutOfBounds);
        }
        let origin = run
            .checkpoints
            .get_exact(0)
            .ok_or(TrapCode::OutOfBounds)?
            .clone();
        let state = self.run_state_at(&run, after_tick)?;
        let prefix_state = snapshot_world(&state)?;
        let active = run.segment_for(after_tick).clone();
        let mut prefix_segments: Vec<RunSegment> = run
            .segments
            .iter()
            .filter(|s| s.start_tick < after_tick || s.start_tick == 0)
            .cloned()
            .collect();
        if prefix_segments.is_empty() {
            prefix_segments.push(active.clone());
        }
        let id = self.alloc_id();
        self.branches.insert(
            id,
            StoredBranch {
                tape_id: run.tape_id,
                after_tick,
                prefix_segments,
                prefix_origin: origin,
                prefix_state,
                step_fn: active.step_fn,
                params: active.params,
            },
        );
        Ok(Value::U64(id))
    }

    fn handle_branch_run(&mut self, args: &[Value]) -> Result<Value, TrapCode> {
        let br_id = as_u64(args.first().ok_or(TrapCode::Panic)?)?;
        let add_ticks = as_u32(args.get(1).ok_or(TrapCode::Panic)?)?;
        let br = self.branches.get(&br_id).ok_or(TrapCode::StaleHandle)?.clone();
        let end_tick = br.after_tick.checked_add(add_ticks).ok_or(TrapCode::OutOfBounds)?;
        let tape = self.tapes.get(&br.tape_id).ok_or(TrapCode::StaleHandle)?.clone();
        if end_tick as usize > tape.inputs.len() {
            return Err(TrapCode::OutOfBounds);
        }

        let mut checkpoints = CheckpointStore::new(self.checkpoint_budget_bytes);
        let _ = checkpoints.insert(0, br.prefix_origin, true);
        let _ = checkpoints.insert(br.after_tick, br.prefix_state.clone(), true);

        let mut cur = restore_world(&br.prefix_state).map_err(|_| TrapCode::Panic)?;
        for t in br.after_tick..end_tick {
            let inp = tape.inputs[t as usize].clone();
            cur = self.invoke_step(br.step_fn, cur, inp, br.params.as_ref(), t)?;
            let next_tick = t + 1;
            if self.checkpoint_interval > 0
                && (next_tick % self.checkpoint_interval == 0 || next_tick == end_tick)
            {
                let snap = snapshot_world(&cur)?;
                let _ = checkpoints.insert(next_tick, snap, false);
            }
        }
        let mut segments = br.prefix_segments;
        segments.push(RunSegment {
            start_tick: br.after_tick,
            step_fn: br.step_fn,
            params: br.params,
        });
        let id = self.alloc_id();
        self.runs.insert(
            id,
            StoredRun {
                tape_id: br.tape_id,
                ticks: end_tick,
                segments,
                checkpoints,
            },
        );
        Ok(Value::U64(id))
    }

    fn handle_run_replay(&mut self, args: &[Value]) -> Result<Value, TrapCode> {
        let run_id = as_u64(args.first().ok_or(TrapCode::Panic)?)?;
        let run = self.runs.get(&run_id).ok_or(TrapCode::StaleHandle)?.clone();
        let init = self.run_state_at(&run, 0)?;
        let params = match args.get(1) {
            Some(Value::Unit) => run.segments[0].params.clone(),
            Some(v) => Some(v.clone()),
            None => run.segments[0].params.clone(),
        };
        let step_fn = match args.get(2) {
            Some(Value::Func(fid)) => *fid,
            _ => run.segments[0].step_fn,
        };
        let id = self.simulate_into_run(init, run.tape_id, run.ticks, params, step_fn)?;
        Ok(Value::U64(id))
    }

    fn handle_run_diff(&self, args: &[Value]) -> Result<Value, TrapCode> {
        let run_a_id = as_u64(args.first().ok_or(TrapCode::Panic)?)?;
        let run_b_id = as_u64(args.get(1).ok_or(TrapCode::Panic)?)?;
        let obs_fn = as_func(args.get(2).ok_or(TrapCode::Panic)?)?;
        let extras = &args[3..];
        let run_a = self.runs.get(&run_a_id).ok_or(TrapCode::StaleHandle)?;
        let run_b = self.runs.get(&run_b_id).ok_or(TrapCode::StaleHandle)?;
        let tape_a = self.tapes.get(&run_a.tape_id).ok_or(TrapCode::StaleHandle)?;
        let tape_b = self.tapes.get(&run_b.tape_id).ok_or(TrapCode::StaleHandle)?;
        let common = run_a.ticks.min(run_b.ticks);

        let mut cur_a = self.run_state_at(run_a, 0)?;
        let mut cur_b = self.run_state_at(run_b, 0)?;
        let obs_call = |v: &Value| -> Result<Value, TrapCode> {
            let mut cb_args = Vec::with_capacity(1 + extras.len());
            cb_args.push(v.clone());
            cb_args.extend(extras.iter().cloned());
            self.invoke_pure(obs_fn, cb_args)
        };
        let oa0 = obs_call(&cur_a)?;
        let ob0 = obs_call(&cur_b)?;
        if !oa0.bit_eq(&ob0) {
            return Ok(Value::Tuple(vec![Value::Bool(true), Value::U32(0), oa0, ob0]));
        }
        for t in 0..common {
            let sa = run_a.segment_for(t);
            let sb = run_b.segment_for(t);
            cur_a = self.invoke_step(sa.step_fn, cur_a, tape_a.inputs[t as usize].clone(), sa.params.as_ref(), t)?;
            cur_b = self.invoke_step(sb.step_fn, cur_b, tape_b.inputs[t as usize].clone(), sb.params.as_ref(), t)?;
            let oa = obs_call(&cur_a)?;
            let ob = obs_call(&cur_b)?;
            if !oa.bit_eq(&ob) {
                return Ok(Value::Tuple(vec![Value::Bool(true), Value::U32(t + 1), oa, ob]));
            }
        }
        Ok(Value::Tuple(vec![Value::Bool(false), Value::U32(0), oa0.clone(), oa0]))
    }
}

impl CapabilityProvider for ReplayCapabilityProvider<'_> {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        if cap != "Replay" {
            return Err(TrapCode::MissingCapability);
        }
        match method {
            "tape_generate" => self.handle_tape_generate(args),
            "tape_shift" => self.handle_tape_shift(args),
            "simulate" => self.handle_simulate(args),
            "run_at" => {
                let run_id = as_u64(args.first().ok_or(TrapCode::Panic)?)?;
                let tick = as_u32(args.get(1).ok_or(TrapCode::Panic)?)?;
                let run = self.runs.get(&run_id).ok_or(TrapCode::StaleHandle)?;
                self.run_state_at(run, tick)
            }
            "run_final_state" => {
                let run_id = as_u64(args.first().ok_or(TrapCode::Panic)?)?;
                let run = self.runs.get(&run_id).ok_or(TrapCode::StaleHandle)?;
                self.run_state_at(run, run.ticks)
            }
            "run_first" => self.handle_run_first(args),
            "run_branch" => self.handle_run_branch(args),
            "branch_set_params" => {
                let br_id = as_u64(args.first().ok_or(TrapCode::Panic)?)?;
                let params = args.get(1).ok_or(TrapCode::Panic)?.clone();
                let br = self.branches.get_mut(&br_id).ok_or(TrapCode::StaleHandle)?;
                br.params = Some(params);
                Ok(Value::Unit)
            }
            "branch_set_step" => {
                let br_id = as_u64(args.first().ok_or(TrapCode::Panic)?)?;
                let step_fn = as_func(args.get(1).ok_or(TrapCode::Panic)?)?;
                let br = self.branches.get_mut(&br_id).ok_or(TrapCode::StaleHandle)?;
                br.step_fn = step_fn;
                Ok(Value::Unit)
            }
            "branch_run" => self.handle_branch_run(args),
            "run_replay" => self.handle_run_replay(args),
            "run_diff" => self.handle_run_diff(args),
            _ => Err(TrapCode::MissingCapability),
        }
    }
}

fn is_active_input(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Struct { fields, .. } if fields.len() == 1 => {
            matches!(fields[0], Value::Bool(true))
        }
        _ => false,
    }
}

fn vm_err_to_trap(err: VmError) -> TrapCode {
    match err {
        VmError::Trap { code, .. } => code,
        VmError::Runtime(_) => TrapCode::Panic,
    }
}

fn as_u32(v: &Value) -> Result<u32, TrapCode> {
    match v {
        Value::U32(x) => Ok(*x),
        Value::I32(x) if *x >= 0 => Ok(*x as u32),
        _ => Err(TrapCode::Panic),
    }
}

fn as_u64(v: &Value) -> Result<u64, TrapCode> {
    match v {
        Value::U64(x) => Ok(*x),
        Value::U32(x) => Ok(*x as u64),
        _ => Err(TrapCode::Panic),
    }
}

fn as_i64(v: &Value) -> Result<i64, TrapCode> {
    match v {
        Value::I64(x) => Ok(*x),
        Value::I32(x) => Ok(*x as i64),
        _ => Err(TrapCode::Panic),
    }
}

fn as_bool(v: &Value) -> Result<bool, TrapCode> {
    match v {
        Value::Bool(b) => Ok(*b),
        _ => Err(TrapCode::Panic),
    }
}

fn as_func(v: &Value) -> Result<FuncId, TrapCode> {
    match v {
        Value::Func(fid) => Ok(*fid),
        _ => Err(TrapCode::Panic),
    }
}
