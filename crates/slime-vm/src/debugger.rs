//! Source-level live VM debugging, task wait-chain inspection, heap/table
//! resource views, safe snapshot evaluation, and quiescent-point helpers.

use std::collections::{BTreeMap, BTreeSet};

use slime_mir::{
    BlockId, FuncId, Module, Place, Span, Statement, Terminator, TrapCode,
};

use crate::caps::{CapabilityProvider, NullCapabilities};
use crate::conc::parked::{CompactFrameBuf, ParkedWaitKind, WaitPayload};
use crate::conc::scheduler::SchedStepResult;
use crate::snapshot::VmExecSnapshot;
use crate::trace::WriteTraceHook;
use crate::value::{ColumnData, RefStep, RefTarget, TableInstance, Value};
use crate::vm::{Frame, Vm, VmError, VmTrapDetail};

/// Result of advancing a paused VM by one MIR statement or terminator.
#[derive(Clone, Debug)]
pub enum DebugStepOutcome {
    /// Execution paused cleanly between statements or terminators.
    Paused {
        task_id: u32,
        func_id: FuncId,
        block: BlockId,
        stmt_idx: usize,
        span: Span,
        call_depth: usize,
        next_is_call: Option<FuncId>,
        next_write: Option<PendingWrite>,
    },
    /// Root invocation returned normally.
    Returned(Value),
    /// Execution trapped; `detail` carries the full trap stack when available.
    Trapped {
        code: TrapCode,
        message: String,
        span: Span,
        detail: Option<VmTrapDetail>,
    },
}

/// Metadata about the write statement or terminator about to execute.
#[derive(Clone, Debug)]
pub struct PendingWrite {
    pub target_name: String,
    pub is_temporary: bool,
    pub before: Option<Value>,
    pub span: Span,
}

/// Read-only view of one active or parked activation frame.
#[derive(Clone, Debug)]
pub struct DebugFrameView {
    pub frame_index: usize,
    pub func_id: FuncId,
    pub func_name: String,
    pub invocation: u64,
    pub block: BlockId,
    pub stmt_idx: usize,
    pub span: Span,
    /// `(local_id, name, is_temporary, value_if_initialized)`.
    pub locals: Vec<(u32, String, bool, Option<Value>)>,
}

/// Directed wait edge used to reconstruct multi-task wait chains and detect cycles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskWaitEdge {
    pub from_task: u32,
    pub to_task: Option<u32>,
    pub kind: String,
    pub target_id: u64,
    pub deadline_ns: Option<u64>,
    pub reason: String,
}

/// Snapshot of one task inside the VM scheduler (or root task when single-threaded).
#[derive(Clone, Debug)]
pub struct TaskDebugView {
    pub task_id: u32,
    pub parent: Option<u32>,
    pub scope_id: Option<u64>,
    pub status: String,
    pub wait_kind: String,
    pub wait_target: Option<u64>,
    pub deadline_ns: Option<u64>,
    pub cancelled: bool,
    pub pending_trap: Option<i32>,
    /// Innermost frame first.
    pub frames: Vec<DebugFrameView>,
}

/// Complete task hierarchy, wait chains, and detected wait cycles.
#[derive(Clone, Debug)]
pub struct TaskWaitChainReport {
    pub active_task: u32,
    pub tasks: Vec<TaskDebugView>,
    pub wait_edges: Vec<TaskWaitEdge>,
    pub cycles: Vec<Vec<u32>>,
}

/// Read-only summary of a single live heap/temp/shared cell.
#[derive(Clone, Debug)]
pub struct HeapCellView {
    pub id: u64,
    pub kind: &'static str,
    pub value: Value,
}

/// Read-only summary of a live SoA `TableInstance`.
#[derive(Clone, Debug)]
pub struct TableResourceView {
    pub table_id: u32,
    pub arena_id: u32,
    pub struct_name: Option<String>,
    pub live_rows: usize,
    pub capacity: u32,
    pub slot_count: usize,
    pub alive_slots: usize,
    pub exhausted_slots: usize,
    pub free_slots: usize,
    pub col_names: Vec<String>,
}

/// Read-only summary of a live channel.
#[derive(Clone, Debug)]
pub struct ChanResourceView {
    pub chan_id: u64,
    pub capacity: usize,
    pub buffered: usize,
    pub closed: bool,
    pub recv_waiters: Vec<u32>,
    pub send_waiters: Vec<u32>,
}

/// Read-only summary of a live lock.
#[derive(Clone, Debug)]
pub struct LockResourceView {
    pub lock_id: u64,
    pub locked: bool,
    pub owner: Option<u32>,
    pub waiters: Vec<u32>,
}

/// Snapshot of live VM heap, table, channel, and lock resources.
#[derive(Clone, Debug)]
pub struct HeapResourceReport {
    pub alloc_count: u64,
    pub free_count: u64,
    pub drop_count: u64,
    pub reserved_bytes: u64,
    pub heap_cells: Vec<HeapCellView>,
    pub temp_cells: Vec<HeapCellView>,
    pub shared_cells: Vec<HeapCellView>,
    pub tables: Vec<TableResourceView>,
    pub chans: Vec<ChanResourceView>,
    pub locks: Vec<LockResourceView>,
}

/// Persistent stepping state paired with a live `Vm`.
#[derive(Clone, Copy, Debug, Default)]
pub struct VmDebugCursor {
    pub resume_active: bool,
    pub quantum_end: u64,
}

/// Live VM observation of the next instruction about to execute.
#[derive(Clone, Debug)]
pub struct NextInstrInfo {
    pub task_id: u32,
    pub func_id: FuncId,
    pub block: BlockId,
    pub stmt_idx: usize,
    pub span: Span,
    pub call_depth: usize,
    pub next_is_call: Option<FuncId>,
    pub next_write: Option<PendingWrite>,
}

fn next_span_in_frames(module: &Module, frames: &[Frame]) -> Option<(FuncId, BlockId, usize, Span)> {
    let top = frames.last()?;
    let func = module.functions.get(top.func_id.index())?;
    let block = func.blocks.get(top.block.index())?;
    let span = if top.stmt_idx < block.stmts.len() {
        block.stmts[top.stmt_idx].span()
    } else {
        block.terminator.span()
    };
    Some((top.func_id, top.block, top.stmt_idx, span))
}

fn build_frame_views(module: &Module, frames: &[Frame]) -> Vec<DebugFrameView> {
    let mut out = Vec::with_capacity(frames.len());
    for (idx, fr) in frames.iter().enumerate().rev() {
        let Some(func) = module.functions.get(fr.func_id.index()) else {
            continue;
        };
        let span = if idx + 1 == frames.len() {
            func.blocks
                .get(fr.block.index())
                .map(|b| {
                    if fr.stmt_idx < b.stmts.len() {
                        b.stmts[fr.stmt_idx].span()
                    } else {
                        b.terminator.span()
                    }
                })
                .unwrap_or(fr.call_span)
        } else {
            fr.call_span
        };
        let locals = func
            .locals
            .iter()
            .enumerate()
            .map(|(lid, decl)| {
                (
                    lid as u32,
                    decl.name.clone(),
                    decl.is_temporary,
                    fr.locals.get(lid).cloned().flatten(),
                )
            })
            .collect();
        out.push(DebugFrameView {
            frame_index: idx,
            func_id: fr.func_id,
            func_name: func.name.clone(),
            invocation: fr.invocation,
            block: fr.block,
            stmt_idx: fr.stmt_idx,
            span,
            locals,
        });
    }
    out
}

fn project_value<'a>(mut cur: &'a Value, steps: &[RefStep]) -> Option<&'a Value> {
    for step in steps {
        cur = match (step, cur) {
            (RefStep::Field(i), Value::Struct { fields, .. } | Value::Tuple(fields)) => {
                fields.get(*i as usize)?
            }
            (RefStep::Index(i), Value::Array(elems)) => elems.get(*i)?,
            (RefStep::Downcast(_), Value::Enum { payload, .. }) => payload.first()?,
            _ => return None,
        };
    }
    Some(cur)
}

fn collect_tables(
    module: &Module,
    val: &Value,
    seen: &mut BTreeSet<(u32, u32)>,
    out: &mut Vec<TableResourceView>,
) {
    let mut stack = vec![val];
    while let Some(v) = stack.pop() {
        match v {
            Value::Table(t) => {
                if seen.insert((t.table_id, t.arena_id)) {
                    out.push(summarize_table(module, t));
                }
                for col in &t.columns {
                    if let ColumnData::Generic(vs) = col {
                        stack.extend(vs.iter());
                    }
                }
            }
            Value::Columns(c) => {
                for col in &c.columns {
                    if let ColumnData::Generic(vs) = col {
                        stack.extend(vs.iter());
                    }
                }
            }
            Value::Struct { fields, .. }
            | Value::Enum { payload: fields, .. }
            | Value::Tuple(fields)
            | Value::Array(fields) => stack.extend(fields.iter()),
            _ => {}
        }
    }
}

fn summarize_table(module: &Module, t: &TableInstance) -> TableResourceView {
    let alive_slots = t.slots.iter().filter(|s| s.alive).count();
    let exhausted_slots = t.slots.iter().filter(|s| s.exhausted).count();
    let struct_name = t
        .struct_id
        .and_then(|sid| module.structs.get(sid.index()))
        .map(|s| s.name.clone());
    TableResourceView {
        table_id: t.table_id,
        arena_id: t.arena_id,
        struct_name,
        live_rows: t.dense_to_slot.len(),
        capacity: t.capacity,
        slot_count: t.slots.len(),
        alive_slots,
        exhausted_slots,
        free_slots: t.free_list.len(),
        col_names: t.col_names.to_vec(),
    }
}

fn find_wait_cycles(edges: &[TaskWaitEdge]) -> Vec<Vec<u32>> {
    let mut adj: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for e in edges {
        if let Some(to) = e.to_task {
            adj.entry(e.from_task).or_default().push(to);
        }
    }
    let mut visited = BTreeSet::new();
    let mut cycles = Vec::new();
    let mut seen_canon = BTreeSet::new();
    for &start in adj.keys() {
        if visited.contains(&start) {
            continue;
        }
        let mut stack = vec![start];
        let mut in_stack = BTreeMap::new();
        in_stack.insert(start, 0usize);
        fn dfs(
            u: u32,
            adj: &BTreeMap<u32, Vec<u32>>,
            visited: &mut BTreeSet<u32>,
            stack: &mut Vec<u32>,
            in_stack: &mut BTreeMap<u32, usize>,
            seen_canon: &mut BTreeSet<Vec<u32>>,
            cycles: &mut Vec<Vec<u32>>,
        ) {
            if let Some(neighbors) = adj.get(&u) {
                for &v in neighbors {
                    if let Some(&pos) = in_stack.get(&v) {
                        let mut cyc = stack[pos..].to_vec();
                        if let Some((min_i, _)) = cyc.iter().enumerate().min_by_key(|(_, id)| **id) {
                            cyc.rotate_left(min_i);
                        }
                        if seen_canon.insert(cyc.clone()) {
                            cycles.push(cyc);
                        }
                    } else if !visited.contains(&v) {
                        in_stack.insert(v, stack.len());
                        stack.push(v);
                        dfs(v, adj, visited, stack, in_stack, seen_canon, cycles);
                        stack.pop();
                        in_stack.remove(&v);
                    }
                }
            }
            visited.insert(u);
        }
        dfs(
            start,
            &adj,
            &mut visited,
            &mut stack,
            &mut in_stack,
            &mut seen_canon,
            &mut cycles,
        );
    }
    cycles
}

impl<'m> Vm<'m> {
    /// Push the root frame for step-by-step live debugging without executing it yet.
    pub fn debug_begin(&mut self, func_id: FuncId, args: Vec<Value>) -> Result<VmDebugCursor, VmError> {
        self.frames.clear();
        self.last_trap = None;
        self.scheduler = None;
        self.task_id = 0;
        self.push_frame(func_id, args, None, BlockId(0), true, Span::synthetic())?;
        Ok(VmDebugCursor::default())
    }

    /// Observe the exact location, callee, and pre-write value at the current pause point.
    pub fn debug_next_info(&self) -> Option<NextInstrInfo> {
        let (func_id, block, stmt_idx, span) = next_span_in_frames(self.module, &self.frames)?;
        let top = self.frames.last()?;
        let func = self.module.functions.get(top.func_id.index())?;
        let bb = func.blocks.get(top.block.index())?;
        let frame_idx = self.frames.len() - 1;
        let (next_is_call, next_write) = if stmt_idx < bb.stmts.len() {
            let stmt = &bb.stmts[stmt_idx];
            (None, self.pending_write_for_stmt(frame_idx, func, stmt))
        } else {
            let call_target = match &bb.terminator {
                Terminator::Call {
                    callee: slime_mir::Operand::FuncRef(fid),
                    ..
                } => Some(*fid),
                _ => None,
            };
            (call_target, None)
        };
        Some(NextInstrInfo {
            task_id: self.task_id,
            func_id,
            block,
            stmt_idx,
            span,
            call_depth: self.frames.len(),
            next_is_call,
            next_write,
        })
    }

    fn pending_write_for_stmt(
        &self,
        frame_idx: usize,
        func: &slime_mir::Function,
        stmt: &Statement,
    ) -> Option<PendingWrite> {
        match stmt {
            Statement::Assign { place, span, .. } => {
                let (name, is_temporary) = func
                    .locals
                    .get(place.local.index())
                    .map(|l| (l.name.clone(), l.is_temporary))
                    .unwrap_or_else(|| (format!("_{}", place.local.0), true));
                let before = self.debug_read_place(frame_idx, place);
                Some(PendingWrite {
                    target_name: name,
                    is_temporary,
                    before,
                    span: *span,
                })
            }
            Statement::WriteGlobal { global, span, .. } => {
                let name = self
                    .module
                    .globals
                    .get(global.index())
                    .map(|g| g.name.clone())
                    .unwrap_or_else(|| format!("global_{}", global.0));
                let before = self.globals.get(global.index()).cloned();
                Some(PendingWrite {
                    target_name: name,
                    is_temporary: false,
                    before,
                    span: *span,
                })
            }
            Statement::TableSet { table, handle, span, .. } => {
                let name = func
                    .locals
                    .get(table.local.index())
                    .map(|l| format!("{}[handle]", l.name))
                    .unwrap_or_else(|| "table[handle]".to_owned());
                let hval = match handle {
                    slime_mir::Operand::Copy(p) | slime_mir::Operand::Move(p) => {
                        self.debug_read_place(frame_idx, p)
                    }
                    _ => None,
                };
                let before = self
                    .debug_read_place(frame_idx, table)
                    .and_then(|tv| match (tv, hval) {
                        (Value::Table(t), Some(Value::Handle(h))) => t.get(h).ok(),
                        _ => None,
                    });
                Some(PendingWrite {
                    target_name: name,
                    is_temporary: false,
                    before,
                    span: *span,
                })
            }
            _ => None,
        }
    }

    /// Execute exactly one MIR statement or terminator across single- or multi-task execution.
    pub fn debug_step_one(
        &mut self,
        cursor: &mut VmDebugCursor,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<DebugStepOutcome, VmError> {
        let res = if self.scheduler.is_some() {
            let pause_at = self.steps.saturating_add(1);
            let mut qend = cursor.quantum_end;
            match self.drive_scheduler_body(0, None, pause_at, cursor.resume_active, &mut qend, caps, tracer) {
                Ok(SchedStepResult::Returned(val)) => {
                    cursor.resume_active = false;
                    cursor.quantum_end = 0;
                    return Ok(DebugStepOutcome::Returned(val));
                }
                Ok(SchedStepResult::Paused {
                    resume_active,
                    quantum_end,
                }) => {
                    cursor.resume_active = resume_active;
                    cursor.quantum_end = quantum_end;
                    Ok(())
                }
                Err(err) => Err(err),
            }
        } else {
            let pause_at = self.steps.saturating_add(1);
            match self.run_until_depth_step(0, pause_at, caps, tracer) {
                Ok(crate::conc::scheduler::StepOutcome::Returned(val)) => {
                    cursor.resume_active = false;
                    cursor.quantum_end = 0;
                    return Ok(DebugStepOutcome::Returned(val));
                }
                Ok(crate::conc::scheduler::StepOutcome::Continue) => Ok(()),
                Ok(crate::conc::scheduler::StepOutcome::Parked(req)) => {
                    let (now, _) = self.current_now_ns(caps);
                    self.scheduler = Some(Box::new(crate::conc::scheduler::VmScheduler::new(
                        self.task_id,
                        0,
                        now,
                    )));
                    let pause_at2 = self.steps.saturating_add(1);
                    let mut qend = 0u64;
                    match self.drive_scheduler_body(0, Some(*req), pause_at2, false, &mut qend, caps, tracer) {
                        Ok(SchedStepResult::Returned(val)) => {
                            cursor.resume_active = false;
                            cursor.quantum_end = 0;
                            return Ok(DebugStepOutcome::Returned(val));
                        }
                        Ok(SchedStepResult::Paused {
                            resume_active,
                            quantum_end,
                        }) => {
                            cursor.resume_active = resume_active;
                            cursor.quantum_end = quantum_end;
                            Ok(())
                        }
                        Err(err) => Err(err),
                    }
                }
                Err(err) => Err(err),
            }
        };

        if let Err(err) = res {
            self.capture_missing_trap(&err);
            let (code, message, span) = match &err {
                VmError::Trap {
                    code,
                    message,
                    span,
                } => (*code, message.clone(), *span),
                VmError::Runtime(msg) => (TrapCode::Panic, msg.clone(), Span::synthetic()),
            };
            return Ok(DebugStepOutcome::Trapped {
                code,
                message,
                span,
                detail: self.last_trap.clone(),
            });
        }

        if let Some(info) = self.debug_next_info() {
            Ok(DebugStepOutcome::Paused {
                task_id: info.task_id,
                func_id: info.func_id,
                block: info.block,
                stmt_idx: info.stmt_idx,
                span: info.span,
                call_depth: info.call_depth,
                next_is_call: info.next_is_call,
                next_write: info.next_write,
            })
        } else {
            Ok(DebugStepOutcome::Returned(Value::Unit))
        }
    }

    /// Safely read a `Place` inside `frame_idx` without trapping or mutating the VM.
    pub fn debug_read_place(&self, frame_idx: usize, place: &Place) -> Option<Value> {
        self.read_place(frame_idx, place, Span::synthetic()).ok()
    }

    /// Safely resolve a `RefTarget` across locals, heap cells, temp cells, and shared cells.
    pub fn debug_resolve_ref(&self, target: &RefTarget) -> Option<Value> {
        match target {
            RefTarget::Local {
                frame,
                local,
                steps,
            } => {
                let val = self.frames.get(*frame)?.locals.get(*local as usize)?.as_ref()?;
                project_value(val, steps).cloned()
            }
            RefTarget::Heap { alloc_id, steps } => {
                let val = self.heap_cells.get(alloc_id)?;
                project_value(val, steps).cloned()
            }
            RefTarget::Temp { id, steps } => {
                let val = self.temp_cells.get(id)?;
                project_value(val, steps).cloned()
            }
            RefTarget::Shared { handle, steps } => {
                let (_, _, val_opt) = self.shared_cells.get(handle)?;
                project_value(val_opt.as_ref()?, steps).cloned()
            }
            RefTarget::StaticBytes { bytes, steps } => {
                let arr = Value::Array(bytes.iter().map(|&b| Value::U32(b as u32)).collect());
                project_value(&arr, steps).cloned()
            }
            RefTarget::TableRow {
                owner,
                slot,
                row_steps,
            } => {
                let tv = self.debug_resolve_ref(owner)?;
                let Value::Table(t) = tv else {
                    return None;
                };
                let entry = t.slots.get(*slot as usize)?;
                if !entry.alive {
                    return None;
                }
                let row = t.get_at(entry.dense_idx).ok()?;
                project_value(&row, row_steps).cloned()
            }
            RefTarget::ColumnSlice { owner, steps, .. } => {
                let val = self.debug_resolve_ref(owner)?;
                project_value(&val, steps).cloned()
            }
        }
    }

    /// Read activation frames for `task_id` (active live stack or decoded parked `CompactFrameBuf`).
    pub fn debug_frames_for_task(&self, task_id: u32) -> Vec<DebugFrameView> {
        if task_id == self.task_id {
            return build_frame_views(self.module, &self.frames);
        }
        let Some(sched) = self.scheduler.as_deref() else {
            return Vec::new();
        };
        let Some(task) = sched.tasks.get(&task_id) else {
            return Vec::new();
        };
        let Some(saved) = task.saved_frames.as_ref() else {
            return Vec::new();
        };
        match saved.try_decode() {
            Ok(frames) => build_frame_views(self.module, &frames),
            Err(_) => Vec::new(),
        }
    }

    /// Current live call depth of `task_id`.
    pub fn debug_call_depth(&self, task_id: u32) -> usize {
        if task_id == self.task_id {
            return self.frames.len();
        }
        self.scheduler
            .as_deref()
            .and_then(|s| s.tasks.get(&task_id))
            .and_then(|t| t.saved_frames.as_ref())
            .map_or(0, |sf| sf.frame_count as usize)
    }

    /// Inspect all tasks, wait reasons, parent/child chains, and wait cycles.
    pub fn debug_task_wait_chains(&self) -> TaskWaitChainReport {
        let Some(sched) = self.scheduler.as_deref() else {
            let frames = build_frame_views(self.module, &self.frames);
            return TaskWaitChainReport {
                active_task: self.task_id,
                tasks: vec![TaskDebugView {
                    task_id: self.task_id,
                    parent: None,
                    scope_id: None,
                    status: "running".to_owned(),
                    wait_kind: "none".to_owned(),
                    wait_target: None,
                    deadline_ns: None,
                    cancelled: false,
                    pending_trap: None,
                    frames,
                }],
                wait_edges: Vec::new(),
                cycles: Vec::new(),
            };
        };

        let mut tasks = Vec::with_capacity(sched.tasks.len());
        let mut wait_edges = Vec::new();
        for (&tid, t) in &sched.tasks {
            let status = if t.terminal {
                "completed"
            } else if t.cancelled {
                "cancelled"
            } else if tid == sched.active_task {
                "running"
            } else if t.wait.is_some() {
                "waiting"
            } else if !t.started && t.pending_start.is_some() {
                "pending_start"
            } else {
                "runnable"
            };
            let (wait_target, deadline_ns) = match &t.wait {
                Some(w) => (
                    Some(w.target),
                    (w.deadline_ns != u64::MAX).then_some(w.deadline_ns),
                ),
                None => (None, None),
            };
            if let Some(w) = &t.wait {
                match w.kind {
                    ParkedWaitKind::Lock => {
                        let owner = self.locks.get(&w.target).and_then(|l| l.owner);
                        wait_edges.push(TaskWaitEdge {
                            from_task: tid,
                            to_task: owner,
                            kind: w.kind.label().to_owned(),
                            target_id: w.target,
                            deadline_ns,
                            reason: match owner {
                                Some(o) => format!("waiting for lock {} held by task {o}", w.target),
                                None => format!("waiting for lock {}", w.target),
                            },
                        });
                    }
                    ParkedWaitKind::Join => {
                        let children: Vec<u32> = sched
                            .scopes
                            .get(&w.target)
                            .map(|sc| {
                                sc.child_tasks
                                    .iter()
                                    .copied()
                                    .filter(|cid| sched.tasks.get(cid).is_some_and(|c| !c.terminal))
                                    .collect()
                            })
                            .unwrap_or_default();
                        if children.is_empty() {
                            wait_edges.push(TaskWaitEdge {
                                from_task: tid,
                                to_task: None,
                                kind: w.kind.label().to_owned(),
                                target_id: w.target,
                                deadline_ns,
                                reason: format!("joining scope {}", w.target),
                            });
                        } else {
                            for cid in children {
                                wait_edges.push(TaskWaitEdge {
                                    from_task: tid,
                                    to_task: Some(cid),
                                    kind: w.kind.label().to_owned(),
                                    target_id: w.target,
                                    deadline_ns,
                                    reason: format!("joining child task {cid} in scope {}", w.target),
                                });
                            }
                        }
                    }
                    ParkedWaitKind::ChanRecv => {
                        let senders: Vec<u32> = self
                            .chans
                            .get(&w.target)
                            .map(|c| c.send_waiters.iter().map(|(s, _)| *s).collect())
                            .unwrap_or_default();
                        if senders.is_empty() {
                            wait_edges.push(TaskWaitEdge {
                                from_task: tid,
                                to_task: None,
                                kind: w.kind.label().to_owned(),
                                target_id: w.target,
                                deadline_ns,
                                reason: format!("awaiting recv on chan {}", w.target),
                            });
                        } else {
                            for s in senders {
                                wait_edges.push(TaskWaitEdge {
                                    from_task: tid,
                                    to_task: Some(s),
                                    kind: w.kind.label().to_owned(),
                                    target_id: w.target,
                                    deadline_ns,
                                    reason: format!("awaiting chan {} sender task {s}", w.target),
                                });
                            }
                        }
                    }
                    ParkedWaitKind::ChanSend => {
                        let recvs: Vec<u32> = self
                            .chans
                            .get(&w.target)
                            .map(|c| c.recv_waiters.iter().copied().collect())
                            .unwrap_or_default();
                        if recvs.is_empty() {
                            wait_edges.push(TaskWaitEdge {
                                from_task: tid,
                                to_task: None,
                                kind: w.kind.label().to_owned(),
                                target_id: w.target,
                                deadline_ns,
                                reason: format!("awaiting send capacity on chan {}", w.target),
                            });
                        } else {
                            for r in recvs {
                                wait_edges.push(TaskWaitEdge {
                                    from_task: tid,
                                    to_task: Some(r),
                                    kind: w.kind.label().to_owned(),
                                    target_id: w.target,
                                    deadline_ns,
                                    reason: format!("awaiting chan {} receiver task {r}", w.target),
                                });
                            }
                        }
                    }
                    ParkedWaitKind::NetWait => {
                        let extra = match &w.payload {
                            WaitPayload::NetWait(nw) => format!(" (chan={}, streams={})", nw.chan, nw.streams.len()),
                            _ => String::new(),
                        };
                        wait_edges.push(TaskWaitEdge {
                            from_task: tid,
                            to_task: None,
                            kind: w.kind.label().to_owned(),
                            target_id: w.target,
                            deadline_ns,
                            reason: format!("waiting on net_wait {}{extra}", w.target),
                        });
                    }
                    other => {
                        wait_edges.push(TaskWaitEdge {
                            from_task: tid,
                            to_task: None,
                            kind: other.label().to_owned(),
                            target_id: w.target,
                            deadline_ns,
                            reason: w.describe(),
                        });
                    }
                }
            }
            let frames = if tid == sched.active_task {
                build_frame_views(self.module, &self.frames)
            } else {
                t.saved_frames
                    .as_ref()
                    .and_then(|sf: &CompactFrameBuf| sf.try_decode().ok())
                    .map(|fs| build_frame_views(self.module, &fs))
                    .unwrap_or_default()
            };
            tasks.push(TaskDebugView {
                task_id: tid,
                parent: t.parent,
                scope_id: t.scope_id,
                status: status.to_owned(),
                wait_kind: t.wait_kind.label().to_owned(),
                wait_target,
                deadline_ns,
                cancelled: t.cancelled,
                pending_trap: t.pending_trap,
                frames,
            });
        }
        let cycles = find_wait_cycles(&wait_edges);
        TaskWaitChainReport {
            active_task: sched.active_task,
            tasks,
            wait_edges,
            cycles,
        }
    }

    /// Snapshot live heap cells, temp cells, shared cells, tables, channels, and locks.
    pub fn debug_heap_resources(&self) -> HeapResourceReport {
        let mut heap_cells: Vec<HeapCellView> = self
            .heap_cells
            .iter()
            .map(|(&id, v)| HeapCellView {
                id,
                kind: "heap",
                value: v.clone(),
            })
            .collect();
        heap_cells.sort_by_key(|c| c.id);

        let mut temp_cells: Vec<HeapCellView> = self
            .temp_cells
            .iter()
            .map(|(&id, v)| HeapCellView {
                id,
                kind: "temp",
                value: v.clone(),
            })
            .collect();
        temp_cells.sort_by_key(|c| c.id);

        let mut shared_cells: Vec<HeapCellView> = self
            .shared_cells
            .iter()
            .filter_map(|(&id, (_, _, opt))| {
                opt.as_ref().map(|v| HeapCellView {
                    id,
                    kind: "shared",
                    value: v.clone(),
                })
            })
            .collect();
        shared_cells.sort_by_key(|c| c.id);

        let mut seen = BTreeSet::new();
        let mut tables = Vec::new();
        for g in &self.globals {
            collect_tables(self.module, g, &mut seen, &mut tables);
        }
        for fr in &self.frames {
            for slot in fr.locals.iter().flatten() {
                collect_tables(self.module, slot, &mut seen, &mut tables);
            }
        }
        for c in heap_cells.iter().chain(&temp_cells).chain(&shared_cells) {
            collect_tables(self.module, &c.value, &mut seen, &mut tables);
        }
        if let Some(sched) = self.scheduler.as_deref() {
            for task in sched.tasks.values() {
                if let Some(sf) = &task.saved_frames {
                    if let Ok(frames) = sf.try_decode() {
                        for fr in &frames {
                            for slot in fr.locals.iter().flatten() {
                                collect_tables(self.module, slot, &mut seen, &mut tables);
                            }
                        }
                    }
                }
            }
        }
        tables.sort_by_key(|t| (t.table_id, t.arena_id));

        let mut chans: Vec<ChanResourceView> = self
            .chans
            .iter()
            .map(|(&id, c)| ChanResourceView {
                chan_id: id,
                capacity: c.cap,
                buffered: c.buf.len(),
                closed: c.closed,
                recv_waiters: c.recv_waiters.iter().copied().collect(),
                send_waiters: c.send_waiters.iter().map(|(tid, _)| *tid).collect(),
            })
            .collect();
        chans.sort_by_key(|c| c.chan_id);

        let mut locks: Vec<LockResourceView> = self
            .locks
            .iter()
            .map(|(&id, l)| LockResourceView {
                lock_id: id,
                locked: l.locked,
                owner: l.owner,
                waiters: l.waiters.iter().copied().collect(),
            })
            .collect();
        locks.sort_by_key(|l| l.lock_id);

        HeapResourceReport {
            alloc_count: self.alloc_count,
            free_count: self.free_count,
            drop_count: self.drop_count,
            reserved_bytes: self.reserved_bytes,
            heap_cells,
            temp_cells,
            shared_cells,
            tables,
            chans,
            locks,
        }
    }

    /// Evaluate a function call safely inside a cloned snapshot using `NullCapabilities`
    /// so debugger inspection never mutates live state or triggers external I/O.
    pub fn debug_eval_safe_call(
        &self,
        cursor: VmDebugCursor,
        func_id: FuncId,
        args: Vec<Value>,
        max_steps: u64,
    ) -> Result<Value, String> {
        let func = self
            .module
            .functions
            .get(func_id.index())
            .ok_or_else(|| format!("function {:?} not found", func_id))?;
        if func.is_may_park {
            return Err(format!("refusing to call may-park function `{}` during debug eval", func.name));
        }
        if func.extern_c.is_some() {
            return Err(format!("refusing to call extern C function `{}` during debug eval", func.name));
        }
        if !func.needs.is_empty() {
            return Err(format!(
                "refusing to call capability-requiring function `{}` during safe debug eval",
                func.name
            ));
        }
        let fn_name = func.name.clone();
        let snap = self.capture_exec_snapshot(cursor.resume_active, cursor.quantum_end)?;
        let mut isolated = Vm::restore_exec_snapshot(self.module, snap)?;
        isolated.config.max_steps = isolated.steps.saturating_add(max_steps.max(1));
        isolated.scheduler = None;
        let mut caps = NullCapabilities;
        isolated
            .call_by_name_with_caps(&fn_name, args, &mut caps, None)
            .map_err(|e| e.to_string())
    }

    /// Capture a snapshot suitable for reverse navigation or transactional hot-swap.
    pub fn debug_capture_snapshot(&self, cursor: VmDebugCursor) -> Result<VmExecSnapshot, String> {
        self.capture_exec_snapshot(cursor.resume_active, cursor.quantum_end)
    }

    /// Verify whether all active and parked frames are at a quiescent point for `changed_funcs`.
    pub fn debug_check_quiescent(&self, changed_funcs: &[FuncId]) -> Result<(), Vec<String>> {
        let mut blockers = Vec::new();
        for (idx, fr) in self.frames.iter().enumerate() {
            if changed_funcs.contains(&fr.func_id) {
                let name = self
                    .module
                    .functions
                    .get(fr.func_id.index())
                    .map_or("?", |f| f.name.as_str());
                // A frame is quiescent only when at statement 0 of a block or between calls;
                // mid-frame hot-swap requires an explicit migrator or caller unwind.
                if fr.stmt_idx != 0 {
                    blockers.push(format!(
                        "active frame #{idx} in `{name}` paused mid-block ({}:stmt {})",
                        fr.block.0, fr.stmt_idx
                    ));
                }
            }
        }
        if let Some(sched) = self.scheduler.as_deref() {
            for (&tid, task) in &sched.tasks {
                if tid == sched.active_task || task.terminal {
                    continue;
                }
                if let Some(sf) = &task.saved_frames {
                    match sf.try_decode() {
                        Ok(frames) => {
                            for (idx, fr) in frames.iter().enumerate() {
                                if changed_funcs.contains(&fr.func_id) {
                                    let name = self
                                        .module
                                        .functions
                                        .get(fr.func_id.index())
                                        .map_or("?", |f| f.name.as_str());
                                    blockers.push(format!(
                                        "parked task {tid} frame #{idx} suspended inside changed function `{name}`"
                                    ));
                                }
                            }
                        }
                        Err(e) => blockers.push(format!("parked task {tid} frame decode failed: {e}")),
                    }
                }
            }
        }
        if blockers.is_empty() {
            Ok(())
        } else {
            Err(blockers)
        }
    }

    /// Return the current trap detail, if any.
    pub fn debug_last_trap(&self) -> Option<&VmTrapDetail> {
        self.last_trap.as_ref()
    }

    /// Return the currently executing task ID.
    pub fn debug_active_task_id(&self) -> u32 {
        self.task_id
    }

    /// Return captured stdout output so far.
    pub fn debug_stdout(&self) -> &str {
        &self.stdout
    }
}
