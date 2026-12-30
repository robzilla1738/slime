//! Zero-overhead tiered execution hooks for `slime-cranelift`'s VM->JIT engine.
//!
//! Ordinary `Vm::call` does not enter this module, preserving baseline oracle speed.

use std::collections::HashMap;

use slime_mir::{BlockId, FuncId, Operand, Place, Span, Terminator, TrapCode};

use crate::caps::CapabilityProvider;
use crate::conc::scheduler::StepOutcome;
use crate::trace::WriteTraceHook;
use crate::value::Value;
use crate::vm::{Vm, VmError, VmTrapDetail};

/// State captured when the tiered driver suspends at a hot call or loop backedge.
#[derive(Clone, Debug)]
pub enum TierEvent {
    /// Execution finished normally and returned `value`.
    Returned(Value),
    /// Frame hit `call_threshold` or is calling an already-compiled function.
    /// The call has NOT been pushed onto `vm.frames` yet.
    CallReady {
        func_id: FuncId,
        args: Vec<Value>,
        dst: Option<Place>,
        next_block: BlockId,
        span: Span,
        remaining_depth: usize,
    },
    /// Execution reached the top of `header` via a backward edge that met `osr_threshold`.
    LoopHot {
        func_id: FuncId,
        header: BlockId,
        remaining_depth: usize,
    },
}

/// Snapshot of the active VM frame immediately before mid-loop OSR handoff.
#[derive(Clone, Debug)]
pub struct OsrFrameSnapshot {
    pub func_id: FuncId,
    pub block: BlockId,
    pub locals: Vec<Option<Value>>,
    pub remaining_depth: usize,
}

/// Saved execution state for an outer call being resumed after a tiered JIT callee returns.
#[derive(Clone, Debug)]
pub struct PendingTierCall {
    pub dst: Option<Place>,
    pub next_block: BlockId,
    pub span: Span,
}

impl<'m> Vm<'m> {
    /// Pushes the initial boundary frame for tiered execution.
    pub fn begin_tiered_call(&mut self, func_id: FuncId, args: Vec<Value>) -> Result<usize, VmError> {
        let base_depth = self.frames.len();
        if base_depth == 0 {
            self.last_trap = None;
            if let Some(trace) = &mut self.collection_trace {
                trace.pending = None;
                trace.cleanup_start = None;
            }
        }
        self.push_frame(func_id, args, None, BlockId(0), true, Span::synthetic())?;
        Ok(base_depth)
    }

    /// Runs VM bytecode until normal return, a call to a compiled/hot function,
    /// or a hot loop backedge ready for On-Stack Replacement.
    #[allow(clippy::too_many_arguments)]
    pub fn run_tiered_step(
        &mut self,
        target_depth: usize,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
        call_counts: &mut [u64],
        loop_counts: &mut HashMap<(FuncId, BlockId), u64>,
        call_threshold: u64,
        osr_threshold: u64,
        is_compiled: impl Fn(FuncId) -> bool,
    ) -> Result<TierEvent, VmError> {
        loop {
            self.steps += 1;
            if self.steps > self.config.max_steps {
                return Err(VmError::Trap {
                    code: TrapCode::Panic,
                    message: "VM step limit exceeded".into(),
                    span: Span::synthetic(),
                });
            }
            let cur_depth = self.frames.len();
            if cur_depth <= target_depth {
                return Ok(TierEvent::Returned(Value::Unit));
            }
            let frame_idx = cur_depth - 1;
            let (func_id, block_id, stmt_idx) = {
                let fr = &self.frames[frame_idx];
                (fr.func_id, fr.block, fr.stmt_idx)
            };
            let func = &self.module.functions[func_id.index()];
            let block = &func.blocks[block_id.index()];

            if stmt_idx < block.stmts.len() {
                let stmt = &block.stmts[stmt_idx];
                self.frames[frame_idx].stmt_idx += 1;
                match self.exec_stmt(frame_idx, stmt, caps, tracer) {
                    Ok(None) => {}
                    Ok(Some(req)) => {
                        return self.drive_park(target_depth, req, caps, tracer).map(TierEvent::Returned);
                    }
                    Err(err) => {
                        self.capture_missing_trap(&err);
                        return Err(err);
                    }
                }
                continue;
            }

            let term = &block.terminator;
            // Intercept hot/compiled direct calls before pushing a VM frame.
            if let Terminator::Call {
                callee: Operand::FuncRef(callee_id),
                args,
                dst,
                next,
                span,
            } = term
            {
                let callee_fn = &self.module.functions[callee_id.index()];
                if callee_fn.extern_c.is_none() && callee_fn.intrinsic.is_none() {
                    let count = call_counts.get_mut(callee_id.index()).map(|c| {
                        *c += 1;
                        *c
                    }).unwrap_or(0);
                    let compiled = is_compiled(*callee_id);
                    if compiled || (call_threshold > 0 && count >= call_threshold) {
                        let mut eval_args = Vec::with_capacity(args.len());
                        for a in args {
                            eval_args.push(self.eval_operand(frame_idx, a, *span)?);
                        }
                        if self.frames.len() >= self.config.max_call_depth {
                            return Err(self.record_trap(
                                TrapCode::OutOfMemory,
                                slime_mir::TrapOperandKind::CallDepth,
                                self.frames.len() as u64,
                                self.config.max_call_depth as u64,
                                "call stack depth exceeded",
                                *span,
                            ));
                        }
                        return Ok(TierEvent::CallReady {
                            func_id: *callee_id,
                            args: eval_args,
                            dst: dst.clone(),
                            next_block: *next,
                            span: *span,
                            remaining_depth: self.config.max_call_depth.saturating_sub(self.frames.len()),
                        });
                    }
                }
            }

            match self.exec_term(frame_idx, term, caps, tracer) {
                Ok(StepOutcome::Continue) => {
                    // Only check backward CFG edges within the same frame (ignore calls/returns).
                    if self.frames.len() == cur_depth && osr_threshold > 0 {
                        let next_block = self.frames[frame_idx].block;
                        if next_block.0 <= block_id.0 {
                            let hits = loop_counts.entry((func_id, next_block)).or_insert(0);
                            *hits += 1;
                            if *hits >= osr_threshold {
                                return Ok(TierEvent::LoopHot {
                                    func_id,
                                    header: next_block,
                                    remaining_depth: self
                                        .config
                                        .max_call_depth
                                        .saturating_sub(self.frames.len() - 1),
                                });
                            }
                        }
                    }
                }
                Ok(StepOutcome::Parked(req)) => {
                    return self.drive_park(target_depth, *req, caps, tracer).map(TierEvent::Returned);
                }
                Ok(StepOutcome::Returned(ret_val)) => {
                    if let Some(guard) = self.maybe_pop_lock_guard(self.frames.len()) {
                        let caller_idx = self.frames.len() - 1;
                        self.release_lock_guard(guard.clone());
                        if let Some(d) = guard.caller_dst() {
                            self.write_place(caller_idx, &d, ret_val, guard.span, tracer)?;
                        }
                        self.frames[caller_idx].block = guard.caller_next;
                        self.frames[caller_idx].stmt_idx = 0;
                        continue;
                    }
                    if self.frames.len() == target_depth {
                        return Ok(TierEvent::Returned(ret_val));
                    }
                }
                Err(err) => {
                    self.capture_missing_trap(&err);
                    return Err(err);
                }
            }
        }
    }

    /// Reads the top frame's live locals so `slime-cranelift` can enter OSR directly at `block`.
    pub fn snapshot_top_frame_for_osr(&self) -> Option<OsrFrameSnapshot> {
        let fr = self.frames.last()?;
        Some(OsrFrameSnapshot {
            func_id: fr.func_id,
            block: fr.block,
            locals: fr.locals.clone(),
            remaining_depth: self.config.max_call_depth.saturating_sub(self.frames.len() - 1),
        })
    }

    /// Resumes the caller after a compiled function invoked from `TierEvent::CallReady` returns.
    pub fn complete_call_from_jit(
        &mut self,
        pending: PendingTierCall,
        ret_val: Value,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        let caller_idx = self
            .frames
            .len()
            .checked_sub(1)
            .ok_or_else(|| VmError::Runtime("missing caller frame after JIT call".into()))?;
        if let Some(ref d) = pending.dst {
            self.write_place(caller_idx, d, ret_val, pending.span, tracer)?;
        }
        self.frames[caller_idx].block = pending.next_block;
        self.frames[caller_idx].stmt_idx = 0;
        Ok(())
    }

    /// Pushes a VM frame when `TierEvent::CallReady` declines JIT execution.
    pub fn fallback_push_call(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        pending: PendingTierCall,
    ) -> Result<(), VmError> {
        self.push_frame(
            func_id,
            args,
            pending.dst,
            pending.next_block,
            false,
            pending.span,
        )
    }

    /// Completes the top frame after mid-loop OSR finished executing it in Cranelift.
    pub fn complete_top_frame_from_osr(
        &mut self,
        target_depth: usize,
        ret_val: Value,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Option<Value>, VmError> {
        let popped = self
            .frames
            .pop()
            .ok_or_else(|| VmError::Runtime("missing frame after OSR return".into()))?;
        if !popped.is_boundary {
            if let Some(caller_idx) = self.frames.len().checked_sub(1) {
                if let Some(ref d) = popped.dst {
                    self.write_place(caller_idx, d, ret_val.clone(), popped.call_span, tracer)?;
                }
                self.frames[caller_idx].block = popped.ret_block;
                self.frames[caller_idx].stmt_idx = 0;
            }
        }
        if self.frames.len() == target_depth {
            Ok(Some(ret_val))
        } else {
            Ok(None)
        }
    }

    /// Records a trap originating in JIT/OSR execution and unwinds frames back to `target_depth`.
    pub fn fail_tiered_call(&mut self, target_depth: usize, trap: VmTrapDetail) -> VmError {
        let err = VmError::Trap {
            code: trap.code,
            message: trap.detail.clone(),
            span: trap.span,
        };
        self.last_trap = Some(trap);
        self.frames.truncate(target_depth);
        err
    }

    /// Number of active call frames on the VM stack.
    pub fn frame_depth(&self) -> usize {
        self.frames.len()
    }

    /// True when the VM has no tracing, concurrency, or FFI state that blocks OSR.
    pub fn is_osr_clean(&self) -> bool {
        self.collection_trace.is_none()
            && self.edge_trace.is_none()
            && self.task_id == 0
            && self.scheduler.is_none()
            && !self.extern_c_tainted
    }

    /// Appends stdout emitted while executing inside a tiered JIT/OSR frame.
    pub fn append_stdout(&mut self, text: &str) {
        self.stdout.push_str(text);
    }
}
