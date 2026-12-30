
use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn run_nested_call(
        &mut self,
        fid: FuncId,
        args: Vec<Value>,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        let base_depth = self.frames.len();
        if base_depth == 0 {
            self.last_trap = None;
            if let Some(trace) = &mut self.collection_trace {
                trace.pending = None;
                trace.cleanup_start = None;
            }
        }
        let first_temp = self.next_temp_id;
        self.push_frame(fid, args, None, BlockId(0), true, span)?;
        let result = self.run_until_depth(base_depth, caps, tracer);
        if let Err(ref err) = result {
            if base_depth == 0 {
                let (code, sp, msg) = match err {
                    VmError::Trap {
                        code,
                        span,
                        message,
                    } => (*code, *span, message.clone()),
                    VmError::Runtime(message) => (TrapCode::Panic, Span::synthetic(), message.clone()),
                };
                self.unwind_task_locks_with_poison(self.task_id, Some((code, sp, msg)));
            }
            // Run `call_cleanup` entries on caller frames above `base_depth` LIFO,
            // preserving the original trap diagnostics and cumulative step budget.
            self.run_call_cleanups_down_to(base_depth, caps, tracer);
            // A trap bypasses Return and callback writeback. Discard this
            // invocation's frames and scratch cells, preserving the caller's
            // references, cumulative step budget and observable writes.
            self.frames.truncate(base_depth);
            self.temp_cells.retain(|&id, _| id < first_temp);
        }
        result
    }

    pub(crate) fn run_call_cleanups_down_to(
        &mut self,
        target_depth: usize,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) {
        let saved_trap = self.last_trap.clone();
        let mut is_trapping_frame = true;
        while self.frames.len() > target_depth {
            let frame_idx = self.frames.len() - 1;
            let (fid, blk, stmt_idx) = (
                self.frames[frame_idx].func_id,
                self.frames[frame_idx].block,
                self.frames[frame_idx].stmt_idx,
            );
            if is_trapping_frame && !self.module.user_drops.stmt_trap_cleanup.is_empty() && stmt_idx > 0 {
                let trap_si = stmt_idx - 1;
                let stmt_entries = self
                    .module
                    .user_drops
                    .stmt_trap_cleanup
                    .get(&(fid, blk, trap_si))
                    .cloned();
                if let Some(entries) = stmt_entries {
                    for (place, drop_fid) in entries {
                        let Some(val_opt) = self.frames[frame_idx].locals.get(place.local.index())
                        else {
                            continue;
                        };
                        if val_opt.is_none() {
                            continue;
                        }
                        let mut steps = Vec::with_capacity(place.projections.len());
                        let mut supported = true;
                        for proj in &place.projections {
                            match proj {
                                Projection::Field(i) => steps.push(RefStep::Field(*i)),
                                Projection::Downcast(v) => steps.push(RefStep::Downcast(*v)),
                                Projection::Index(idx_lid) => {
                                    let idx = self.frames[frame_idx]
                                        .locals
                                        .get(idx_lid.index())
                                        .and_then(|v| v.as_ref())
                                        .and_then(|v| match v {
                                            Value::U32(n) => Some(*n as usize),
                                            Value::I32(n) if *n >= 0 => Some(*n as usize),
                                            Value::U64(n) => usize::try_from(*n).ok(),
                                            Value::I64(n) if *n >= 0 => usize::try_from(*n).ok(),
                                            _ => None,
                                        });
                                    if let Some(i) = idx {
                                        steps.push(RefStep::Index(i));
                                    } else {
                                        supported = false;
                                        break;
                                    }
                                }
                                Projection::Deref => {
                                    supported = false;
                                    break;
                                }
                            }
                        }
                        if !supported {
                            continue;
                        }
                        let arg = Value::Ref(RefTarget::Local {
                            frame: frame_idx,
                            local: place.local.0,
                            steps,
                        });
                        let _ = self.run_nested_call(
                            drop_fid,
                            vec![arg],
                            Span::synthetic(),
                            caps,
                            tracer,
                        );
                    }
                }
            }
            is_trapping_frame = false;
            let entries = self
                .module
                .functions
                .get(fid.index())
                .and_then(|f| f.call_cleanup.get(&blk))
                .cloned();
            if let Some(entries) = entries {
                for (local, drop_fid) in entries {
                    let Some(val_opt) = self.frames[frame_idx].locals.get(local.index()) else {
                        continue;
                    };
                    if val_opt.is_none() {
                        continue;
                    }
                    let is_intrinsic = self
                        .module
                        .functions
                        .get(drop_fid.index())
                        .is_some_and(|f| f.intrinsic.is_some());
                    let arg = if is_intrinsic {
                        val_opt.clone().unwrap_or(Value::Unit)
                    } else {
                        Value::Ref(RefTarget::Local {
                            frame: frame_idx,
                            local: local.0,
                            steps: Vec::new(),
                        })
                    };
                    let _ = self.run_nested_call(drop_fid, vec![arg], Span::synthetic(), caps, tracer);
                }
            }
            if let Some(mut popped) = self.frames.pop() {
                for slot in popped.locals.iter_mut() {
                    if let Some(val) = slot.take() {
                        dismantle_value(val);
                    }
                }
            }
        }
        self.last_trap = saved_trap;
    }
    /// Run whole tasks in controlled order with no external capability provider.
    /// A default schedule follows the ordinary VM order. Advance it only after
    /// a completed run and use a fresh VM for each independent exploration.
    pub fn call_scheduled(
        &mut self,
        name: &str,
        args: Vec<Value>,
        schedule: &mut crate::TaskSchedule,
    ) -> Result<Value, VmError> {
        self.call_scheduled_with_caps(name, args, schedule, &mut NullCapabilities, None)
    }
    /// Capture the reference dispatch history while tracing the same execution.
    pub fn call_scheduled_with_caps(
        &mut self,
        name: &str,
        args: Vec<Value>,
        schedule: &mut crate::TaskSchedule,
        caps: &mut dyn CapabilityProvider,
        tracer: Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        schedule.rewind();
        self.task_schedule = Some(std::mem::take(schedule));
        let result = self.call_by_name_with_caps(name, args, caps, tracer);
        *schedule = self.task_schedule.take().expect("installed VM task schedule");
        if result.is_ok() && !schedule.complete() {
            return Err(VmError::Runtime("task replay stopped before its requested dispatch".into()));
        }
        result
    }
    pub fn call_by_name(&mut self, name: &str, args: Vec<Value>) -> Result<Value, VmError> {
        let mut caps = NullCapabilities;
        self.call_by_name_with_caps(name, args, &mut caps, None)
    }
    pub fn call_by_name_with_caps(
        &mut self,
        name: &str,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
        tracer: Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        let fid = self
            .module
            .func_by_name(name)
            .map(|f| f.id)
            .ok_or_else(|| VmError::Runtime(format!("function `{}` not found", name)))?;
        self.call(fid, args, caps, tracer)
    }
    pub fn call(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
        mut tracer: Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        if !std::ptr::eq(self.module, self.checked_module) {
            self.needs_parking = self.module.functions.iter().any(requires_parking);
            self.checked_module = self.module;
        }
        self.call_with_tracer_ref(func_id, args, caps, &mut tracer)
    }
    pub(crate) fn call_with_tracer_ref(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        self.run_nested_call(func_id, args, Span::synthetic(), caps, tracer)
    }
    /// Calls `func_id` passing `first` via a temporary mutable reference (`mut` param),
    /// returning `(updated_first, return_value)`.
    pub fn call_with_mut_first(
        &mut self,
        func_id: FuncId,
        first: Value,
        mut rest: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
        tracer: Option<&mut dyn WriteTraceHook>,
    ) -> Result<(Value, Value), VmError> {
        let tid = self.alloc_temp(first);
        let mut args = Vec::with_capacity(1 + rest.len());
        args.push(Value::Ref(RefTarget::Temp {
            id: tid,
            steps: Vec::new(),
        }));
        args.append(&mut rest);
        let result = self.call(func_id, args, caps, tracer);
        let updated = self.take_temp(tid);
        result.map(|ret| (updated, ret))
    }
    pub(crate) fn push_frame(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        dst: Option<Place>,
        ret_block: BlockId,
        is_boundary: bool,
        call_span: Span,
    ) -> Result<(), VmError> {
        if self.frames.len() >= self.config.max_call_depth {
            return Err(self.record_trap(
                TrapCode::OutOfMemory,
                TrapOperandKind::CallDepth,
                self.frames.len() as u64,
                self.config.max_call_depth as u64,
                "call stack depth exceeded",
                call_span,
            ));
        }
        let func = self
            .module
            .functions
            .get(func_id.index())
            .ok_or_else(|| VmError::Runtime(format!("invalid FuncId {:?}", func_id)))?;
        if args.len() != func.param_count {
            return Err(VmError::Runtime(format!(
                "function `{}` expects {} args, got {}",
                func.name,
                func.param_count,
                args.len()
            )));
        }
        let mut locals = vec![None; func.locals.len()];
        for (i, a) in args.into_iter().enumerate() {
            locals[i] = Some(a);
        }
        self.frames.push(Frame {
            func_id,
            invocation: self.steps + 1,
            call_span,
            locals,
            block: func.entry_block,
            stmt_idx: 0,
            dst,
            ret_block,
            is_boundary,
        });
        Ok(())
    }
}
