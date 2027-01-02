//! A failed join in a worker's callee must cross its callers before the
//! scheduler can cancel siblings. Keep the ordinary ABI and trap behavior
//! intact by specializing just the paths from tasks to panic exits.
use super::super::*;
use slime_mir::{BlockId, FuncId, FuncSig, FuncSigId, MirIntrinsic};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// Share one node per indirect signature. This keeps the graph linear even
// when many callers can select from the same set of function pointers.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Function(FuncId),
    Indirect(FuncSigId),
}

fn callee(m: &Module, f: &Function, term: &Terminator) -> Option<Node> {
    match term {
        Terminator::Call {
            callee: Operand::FuncRef(id),
            ..
        } => Some(Node::Function(*id)),
        Terminator::Call {
            callee: Operand::Copy(p) | Operand::Move(p),
            ..
        } => {
            let (Type::Func(id), _) = place_type(m, f, p).ok()? else {
                return None;
            };
            Some(Node::Indirect(id))
        }
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct Workers {
    specialized: BTreeSet<Node>,
    normal_live: BTreeSet<FuncId>,
}

impl Workers {
    pub(crate) fn emit(
        out: &mut String,
        module: &Module,
        options: &CodegenOptions,
        address_taken: &HashSet<FuncId>,
        extra_exports: &[FuncId],
        depth_plan: &slime_mir::CallDepthPlan,
        track_stack: &[bool],
    ) -> Self {
        if options.target != Target::Native {
            return Self::default();
        }
        let mut pending = Vec::new();
        for f in &module.functions {
            match &f.intrinsic {
                Some(MirIntrinsic::TaskScopeRun { tasks, .. }) => {
                    pending.extend(tasks.iter().copied().map(Node::Function))
                }
                Some(MirIntrinsic::TaskSpawn { task_fn, .. }) => {
                    pending.push(Node::Function(*task_fn))
                }
                _ => {}
            }
        }
        let mut candidates = None;
        let mut callers = BTreeMap::<Node, Vec<Node>>::new();
        let mut visited = BTreeSet::new();
        let mut traps = Vec::new();
        while let Some(node) = pending.pop() {
            if !visited.insert(node) {
                continue;
            }
            let mut visit = |child| {
                callers.entry(child).or_default().push(node);
                pending.push(child);
            };
            match node {
                Node::Function(id) => {
                    let f = &module.functions[id.index()];
                    if let Some(MirIntrinsic::FatPtrCall { method_index, .. }) = f.intrinsic {
                        for vt in &module.vtables {
                            if let Some(&method) = vt.methods.get(method_index as usize) {
                                visit(Node::Function(method));
                            }
                        }
                    }
                    if let Some(MirIntrinsic::LockWith { callback, .. }) = f.intrinsic {
                        visit(Node::Function(callback));
                    }
                    if let Some(MirIntrinsic::ParForReduce { map_leaf, merge, .. }) = f.intrinsic {
                        visit(Node::Function(map_leaf));
                        visit(Node::Function(merge));
                    }
                    // Prologue guards can trap even when every MIR operation
                    // succeeds. They must receive this task's limit counters.
                    let guarded = f.intrinsic.is_none()
                        && (depth_plan.needs_check(id) || track_stack[id.index()]);
                    // A waiting worker can be cancelled before it owns the lock.
                    let mut func_may_trap = guarded || matches!(
                        f.intrinsic,
                        Some(MirIntrinsic::LockAcquire | MirIntrinsic::LockWith { .. })
                    );
                    for block in &f.blocks {
                        if let Some(child) = callee(module, f, &block.terminator) {
                            visit(child);
                        } else if matches!(
                            block.terminator,
                            Terminator::Trap { .. } | Terminator::Unreachable { .. }
                        ) {
                            func_may_trap = true;
                        }
                        if !func_may_trap && block.stmts.iter().any(stmt_may_trap) {
                            func_may_trap = true;
                        }
                    }
                    if func_may_trap {
                        traps.push(node);
                    }
                }
                Node::Indirect(sig) => {
                    let index = candidates.get_or_insert_with(|| {
                        let mut index = HashMap::<FuncSig, Vec<FuncId>>::new();
                        for f in &module.functions {
                            if address_taken.contains(&f.id) || f.is_pub {
                                let sig = module.func_sig(f.id).expect("module function");
                                index.entry(sig).or_default().push(f.id);
                            }
                        }
                        index
                    });
                    if let Some(ids) = index.get(&module.func_sigs[sig.index()]) {
                        for &id in ids {
                            visit(Node::Function(id));
                        }
                    }
                }
            }
        }
        let mut workers = Self::default();
        while let Some(node) = traps.pop() {
            if workers.specialized.insert(node) {
                if let Some(parents) = callers.remove(&node) {
                    traps.extend(parents);
                }
            }
        }
        workers.normal_live = compute_normal_live(module, &workers.specialized, address_taken, extra_exports);
        if let Some(index) = candidates {
            for &node in &workers.specialized {
                if let Node::Indirect(sig) = node {
                    let ids = &index[&module.func_sigs[sig.index()]];
                    workers.dispatch(out, module, options, sig, ids);
                }
            }
        }
        workers
    }

    // Keep pointers in their normal ABI everywhere, including in aggregates
    // and across host calls. Remap only the selected target at invocation.
    fn dispatch(
        &self,
        out: &mut String,
        module: &Module,
        options: &CodegenOptions,
        sig: FuncSigId,
        ids: &[FuncId],
    ) {
        let f = &module.functions[ids[0].index()];
        let args = abi::signature(module, f, options).join(", ");
        let sep = if args.is_empty() { "" } else { ", " };
        let ret_abi = abi::return_abi(module, &f.ret_ty, options);
        let ty = llvm_type(module, &f.ret_ty);
        let ret = abi::return_header(&ret_abi, &ty);
        let assign = if ret == "void" { "" } else { "%value = " };
        let _ = writeln!(out, "define internal {ret} @__slime.dispatch.{sig}({args}{sep}ptr %target, ptr %failed) nounwind #0 {{");
        for &id in ids.iter().filter(|id| self.contains(**id)) {
            let name = &module.functions[id.index()].name;
            let _ = writeln!(out, "  %match{id} = icmp eq ptr %target, @{name}");
            let _ = writeln!(
                out,
                "  br i1 %match{id}, label %invoke{id}, label %next{id}"
            );
            let _ = writeln!(out, "invoke{id}:");
            if ret == "void" {
                let _ = writeln!(
                    out,
                    "  call void @__slime.worker.{id}({args}{sep}ptr %failed)
  ret void"
                );
            } else {
                let _ = writeln!(
                    out,
                    "  %v{id} = call {ret} @__slime.worker.{id}({args}{sep}ptr %failed)
  ret {ret} %v{id}"
                );
            }
            let _ = writeln!(out, "next{id}:");
        }
        let _ = writeln!(out, "  {assign}call {ret} %target({args})");
        if ret == "void" {
            let _ = writeln!(out, "  ret void");
        } else {
            let _ = writeln!(out, "  ret {ret} %value");
        }
        let _ = writeln!(out, "}}");
    }

    pub(crate) fn contains(&self, f: FuncId) -> bool {
        self.specialized.contains(&Node::Function(f))
    }

    pub(crate) fn needs_normal(&self, f: FuncId) -> bool {
        self.normal_live.contains(&f)
    }

    pub(crate) fn invoke(&self, out: &mut String, f: &Function, arg: &str) {
        if self.contains(f.id) {
            crate::limits::emit_worker_state(out, "%failed");
            let _ = writeln!(
                out,
                "  %value = call i32 @__slime.worker.{}(i64 {arg}, ptr %failed)",
                f.id.0
            );
            let _ = writeln!(out, "  %err_code = load i32, ptr %failed");
            let _ = writeln!(out, "  %error = icmp ne i32 %err_code, 0");
            let _ = writeln!(
                out,
                "  %rc = select i1 %error, i32 %err_code, i32 %value"
            );
        } else {
            let _ = writeln!(out, "  %rc = call i32 @{}(i64 {arg})", f.name);
        }
    }

    pub(crate) fn cleanup(&self, m: &Module, f: &Function) -> Cleanup {
        let calls = f
            .blocks
            .iter()
            .filter_map(|block| {
                let target = callee(m, f, &block.terminator)?;
                self.specialized.contains(&target).then_some(block.id)
            })
            .collect();
        Cleanup(slime_mir::ownership::call_failure_drops(m, f, &calls))
    }
}

/// Computes which functions require a non-worker symbol so specialized-only
/// internal task graphs skip emitting dead duplicate IR copies.
fn compute_normal_live(
    module: &Module,
    specialized: &BTreeSet<Node>,
    address_taken: &HashSet<FuncId>,
    extra_exports: &[FuncId],
) -> BTreeSet<FuncId> {
    let mut live = BTreeSet::new();
    let mut work = Vec::new();
    let mark = |live: &mut BTreeSet<FuncId>, work: &mut Vec<FuncId>, id: FuncId| {
        if id.index() < module.functions.len() && live.insert(id) {
            work.push(id);
        }
    };
    for &id in address_taken.iter().chain(extra_exports.iter()) {
        mark(&mut live, &mut work, id);
    }
    for vt in &module.vtables {
        if let Some(df) = vt.drop_fn {
            mark(&mut live, &mut work, df);
        }
    }
    for f in &module.functions {
        if !specialized.contains(&Node::Function(f.id))
            || f.is_pub
            || f.name == "main"
            || module.entry_points.contains(&f.id)
            || f.extern_c.is_some()
            || f.intrinsic.is_some()
        {
            mark(&mut live, &mut work, f.id);
        }
        for glue in f.call_cleanup.values() {
            for &(_, cleanup_id) in glue {
                mark(&mut live, &mut work, cleanup_id);
            }
        }
        match &f.intrinsic {
            Some(MirIntrinsic::TaskSpawn { on_cancel, discard, .. }) => {
                if let Some(cf) = on_cancel {
                    mark(&mut live, &mut work, *cf);
                }
                if let Some(df) = discard {
                    mark(&mut live, &mut work, *df);
                }
            }
            Some(MirIntrinsic::TaskScopeRun { on_cancel, .. }) => {
                for &cf in on_cancel {
                    mark(&mut live, &mut work, cf);
                }
            }
            Some(MirIntrinsic::SharedDrop { drop_fn: Some(df), .. })
            | Some(MirIntrinsic::LockSet { drop_fn: Some(df), .. })
            | Some(MirIntrinsic::LockDrop { drop_fn: Some(df), .. })
            | Some(MirIntrinsic::OnceLockDrop { drop_fn: Some(df), .. }) => {
                mark(&mut live, &mut work, *df);
            }
            Some(MirIntrinsic::OnceGet { init_fn, drop_fn, .. }) => {
                mark(&mut live, &mut work, *init_fn);
                if let Some(df) = drop_fn {
                    mark(&mut live, &mut work, *df);
                }
            }
            _ => {}
        }
    }
    while let Some(id) = work.pop() {
        let f = &module.functions[id.index()];
        match &f.intrinsic {
            Some(MirIntrinsic::FatPtrCall { method_index, .. }) => {
                for vt in &module.vtables {
                    if let Some(&method) = vt.methods.get(*method_index as usize) {
                        mark(&mut live, &mut work, method);
                    }
                }
            }
            Some(MirIntrinsic::LockWith { callback, .. }) => {
                mark(&mut live, &mut work, *callback);
            }
            Some(MirIntrinsic::OnceGet { init_fn, drop_fn, .. }) => {
                mark(&mut live, &mut work, *init_fn);
                if let Some(df) = drop_fn {
                    mark(&mut live, &mut work, *df);
                }
            }
            Some(
                MirIntrinsic::TaskSpawn { .. }
                | MirIntrinsic::TaskScopeRun { .. }
                | MirIntrinsic::ParForReduce { .. }
                | MirIntrinsic::SharedDrop { .. }
                | MirIntrinsic::LockSet { .. }
                | MirIntrinsic::LockDrop { .. }
                | MirIntrinsic::OnceLockDrop { .. },
            ) => {}
            _ => {
                for block in &f.blocks {
                    if let Terminator::Call {
                        callee: Operand::FuncRef(cid),
                        ..
                    } = &block.terminator
                    {
                        mark(&mut live, &mut work, *cid);
                    }
                }
            }
        }
    }
    live
}

pub(crate) struct Cleanup(BTreeMap<BlockId, Vec<LocalId>>);

impl FnEmitter<'_> {
    pub(crate) fn worker_failure(&mut self, code: TrapCode) {
        let _ = writeln!(self.out, "  store i32 {}, ptr %worker_failed", code as u32);
        self.worker_return_zero();
    }

    pub(crate) fn worker_failure_value(&mut self, code_i32: &str) {
        let _ = writeln!(self.out, "  store i32 {code_i32}, ptr %worker_failed");
        self.worker_return_zero();
    }

    fn worker_return_zero(&mut self) {
        if self.coro_mode == Some(CoroMode::Native) {
            let _ = writeln!(self.out, "  ret i32 0");
            return;
        }
        self.restore_step_budget();
        crate::limits::emit_return_restore(
            &mut self.out,
            self.opts.trap_mode,
            self.worker.is_some(),
            self.saved_depth.as_deref(),
            self.tracked_stack_bytes,
        );
        let ty = match self.sroa_enum_rets.get(&self.f.id) {
            Some(&(_, words)) => sroa_enum_ret_ty(words).to_owned(),
            None => {
                let raw = llvm_type(self.m, &self.f.ret_ty);
                let ret_abi = abi::return_abi(self.m, &self.f.ret_ty, self.opts);
                abi::return_header(&ret_abi, &raw).to_owned()
            }
        };
        if ty == "void" {
            let _ = writeln!(self.out, "  ret void");
        } else {
            let _ = writeln!(self.out, "  ret {ty} zeroinitializer");
        }
    }

    pub(crate) fn emit_call_failure_drops(&mut self, locals: &[LocalId]) -> Result<(), CodegenError> {
        let block = BlockId(self.cur_block.expect("worker call in a MIR block"));
        if let Some(glue) = self.f.call_cleanup.get(&block) {
            for &(local, id) in glue {
                let f = &self.m.functions[id.index()];
                let arg = if f.intrinsic.is_some() {
                    format!("i64 {}", self.load_local(local))
                } else {
                    format!("ptr %l{}", local.0)
                };
                let _ = writeln!(self.out, "  call void @{}({arg})", f.name);
            }
        }
        for &local in locals {
            let place = Place::local(local);
            let ty = self.f.locals[local.index()].ty.clone();
            if matches!(ty, Type::Ref { .. }) {
                // This is the failure edge only. Do not consume the emitter's
                // allocation flag for the success path.
                let ptr = self.load_local(local);
                self.emit_secret_ref_wipe(local.index(), &ptr);
                let _ = writeln!(self.out, "  call void @__slime_free(ptr {ptr})");
            } else {
                let ptr = self.emit_place_ptr(&place)?.0;
                self.emit_table_drops(&ptr, &ty);
                if self.f.secret_locals.contains(&local) {
                    let shape = self.view_shapes[local.index()].clone();
                    if shaped_storage_type(self.m, &ty, shape.as_ref()) != "{}" {
                        self.emit_zero_type_volatile(&ptr, &ty, shape.as_ref());
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn worker_check(&mut self, locals: &[LocalId]) -> Result<(), CodegenError> {
        let err_code = self.next_tmp();
        let failed = self.next_tmp();
        let cleanup = self.next_lbl("worker_cleanup");
        let ok = self.next_lbl("worker_continue");
        let _ = writeln!(self.out, "  {err_code} = load i32, ptr %worker_failed");
        let _ = writeln!(self.out, "  {failed} = icmp ne i32 {err_code}, 0");
        let _ = writeln!(self.out, "  br i1 {failed}, label %{cleanup}, label %{ok}");
        let _ = writeln!(self.out, "{cleanup}:");
        self.emit_call_failure_drops(locals)?;
        // Preserve the original trap code already stored in %worker_failed by the callee.
        self.worker_return_zero();
        let _ = writeln!(self.out, "{ok}:");
        Ok(())
    }
}

fn stmt_may_trap(stmt: &Statement) -> bool {
    match stmt {
        Statement::Nop { .. } => false,
        Statement::Assign { place, rvalue, .. } => {
            place
                .projections
                .iter()
                .any(|p| matches!(p, Projection::Index(_) | Projection::Deref))
                || !matches!(
                    rvalue,
                    Rvalue::Use(Operand::Const(_))
                        | Rvalue::Borrow { .. }
                        | Rvalue::Aggregate { .. }
                        | Rvalue::Len(_)
                        | Rvalue::TableLen { .. }
                        | Rvalue::BufferCapacity { .. }
                        | Rvalue::TableMetric { .. }
                        | Rvalue::ColumnsViewLen { .. }
                )
        }
        _ => true,
    }
}

impl Cleanup {
    pub(crate) fn drops(&self, block: Option<u32>) -> Option<&[LocalId]> {
        self.0.get(&BlockId(block?)).map(Vec::as_slice)
    }
}
