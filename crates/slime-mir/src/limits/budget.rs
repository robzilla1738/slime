//! Canonical call-depth, task-stack, and nested scope memory-budget contracts
//! shared across `slime-vm`, `slime-cranelift`, `slime-llvm`, and `runtime/`.

use std::collections::HashSet;
use std::fmt;

use crate::ir::{MirIntrinsic, Module, Operand, Rvalue, Statement, Terminator};
use crate::types::FuncId;

/// Single stated dynamic call-depth limit shared across VM, JIT, native LLVM, and Wasm.
pub const DEFAULT_MAX_CALL_DEPTH: u32 = 512;

/// Default initial writable stack window for demand-backed POSIX task fibers.
pub const DEFAULT_TASK_STACK_INITIAL_BYTES: usize = 256 * 1024;

/// Default upper limit to which a task fiber stack can grow on demand before trapping.
pub const DEFAULT_TASK_STACK_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Conservative cumulative frame-byte ceiling enforced under the default 8 MiB stack.
pub const DEFAULT_MAX_STACK_BYTES: u64 = 6 * 1024 * 1024;

/// Sentinel indicating no explicit byte limit is active.
pub const UNLIMITED_MEMORY_BYTES: u64 = u64::MAX;

/// Minimum per-frame alloca size that triggers cumulative stack-byte accounting.
pub const STACK_FRAME_TRACK_THRESHOLD_BYTES: u64 = 1024;

/// Failure classification returned by fallible allocation and budget operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AllocErrorKind {
    OutOfMemory,
    BudgetExceeded,
    Overflow,
    InvalidAlignment,
    FaultInjected,
}

/// Structured error returned by fallible allocation and scope-budget checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocError {
    pub kind: AllocErrorKind,
    pub requested: u64,
    pub limit: u64,
    pub used: u64,
}

impl fmt::Display for AllocError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            AllocErrorKind::OutOfMemory => {
                write!(f, "out of memory requesting {} bytes", self.requested)
            }
            AllocErrorKind::BudgetExceeded => write!(
                f,
                "memory budget exceeded requesting {} bytes (used {}, limit {})",
                self.requested, self.used, self.limit
            ),
            AllocErrorKind::Overflow => {
                write!(f, "allocation size overflow requesting {} bytes", self.requested)
            }
            AllocErrorKind::InvalidAlignment => {
                write!(f, "invalid allocation alignment {}", self.requested)
            }
            AllocErrorKind::FaultInjected => {
                write!(f, "injected allocation failure requesting {} bytes", self.requested)
            }
        }
    }
}

impl std::error::Error for AllocError {}

/// Compute `count * elem_size` without silent wraparound.
#[inline]
pub const fn checked_alloc_bytes(count: u64, elem_size: u64) -> Result<u64, AllocError> {
    match count.checked_mul(elem_size) {
        Some(total) => Ok(total),
        None => Err(AllocError {
            kind: AllocErrorKind::Overflow,
            requested: count,
            limit: UNLIMITED_MEMORY_BYTES,
            used: 0,
        }),
    }
}

/// Snapshot of a [`MemoryBudget`]'s counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryBudgetStats {
    pub limit_bytes: u64,
    pub used_bytes: u64,
    pub peak_bytes: u64,
    pub failed_allocs: u64,
    pub alloc_seq: u64,
    pub scope_depth: usize,
}

/// Token returned by [`MemoryBudget::enter_scope`] and consumed by [`MemoryBudget::leave_scope`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryScopeToken {
    id: u64,
}

/// Instance-owned, zero-global memory budget with monotonic nested scopes and
/// deterministic N-th-allocation fault injection.
#[derive(Clone, Debug)]
pub struct MemoryBudget {
    limit_bytes: u64,
    used_bytes: u64,
    peak_bytes: u64,
    failed_allocs: u64,
    fail_on_alloc: u64,
    alloc_seq: u64,
    next_scope_id: u64,
    scopes: Vec<(u64, u64)>,
}

impl Default for MemoryBudget {
    fn default() -> Self {
        Self::unlimited()
    }
}

impl MemoryBudget {
    pub const fn new(limit_bytes: u64) -> Self {
        Self {
            limit_bytes,
            used_bytes: 0,
            peak_bytes: 0,
            failed_allocs: 0,
            fail_on_alloc: 0,
            alloc_seq: 0,
            next_scope_id: 1,
            scopes: Vec::new(),
        }
    }

    pub const fn unlimited() -> Self {
        Self::new(UNLIMITED_MEMORY_BYTES)
    }

    #[inline]
    pub const fn is_active(&self) -> bool {
        self.limit_bytes != UNLIMITED_MEMORY_BYTES || self.fail_on_alloc != 0
    }

    #[inline]
    pub const fn limit_bytes(&self) -> u64 {
        self.limit_bytes
    }

    #[inline]
    pub const fn used_bytes(&self) -> u64 {
        self.used_bytes
    }

    pub fn set_limit(&mut self, limit_bytes: u64) {
        self.limit_bytes = limit_bytes;
    }

    /// Fails the `nth` (`>= 1`) charge call with [`AllocErrorKind::FaultInjected`].
    /// Passing `0` disables fault injection.
    pub fn set_fail_on_alloc(&mut self, nth: u64) {
        self.fail_on_alloc = nth;
        self.alloc_seq = 0;
    }

    /// Restore serialized limit and live byte usage on snapshot restore.
    pub fn restore(&mut self, limit_bytes: u64, used_bytes: u64) {
        self.limit_bytes = limit_bytes;
        self.used_bytes = used_bytes;
        if used_bytes > self.peak_bytes {
            self.peak_bytes = used_bytes;
        }
        self.scopes.clear();
    }

    /// Push a scoped byte budget relative to currently live bytes.
    /// A nested scope can tighten but never loosen an enclosing active limit.
    pub fn enter_scope(&mut self, budget_bytes: u64) -> MemoryScopeToken {
        let prev_limit = self.limit_bytes;
        let scoped_abs = self.used_bytes.saturating_add(budget_bytes);
        self.limit_bytes = prev_limit.min(scoped_abs);
        let id = self.next_scope_id;
        self.next_scope_id = self.next_scope_id.wrapping_add(1).max(1);
        self.scopes.push((id, prev_limit));
        MemoryScopeToken { id }
    }

    /// Restore the enclosing scope's limit while retaining live bytes that escaped.
    /// Leaving a stale or already-closed token is a safe no-op.
    pub fn leave_scope(&mut self, token: MemoryScopeToken) {
        if let Some(pos) = self.scopes.iter().position(|&(sid, _)| sid == token.id) {
            let restored = self.scopes[pos].1;
            self.scopes.truncate(pos);
            self.limit_bytes = restored;
        }
    }

    /// Attempt to reserve `bytes` under the active scope limit and fault hook.
    #[inline]
    pub fn try_charge(&mut self, bytes: u64) -> Result<(), AllocError> {
        if !self.is_active() {
            return Ok(());
        }
        if bytes == 0 && self.fail_on_alloc == 0 {
            return Ok(());
        }
        self.alloc_seq = self.alloc_seq.saturating_add(1);
        if self.fail_on_alloc != 0 && self.alloc_seq == self.fail_on_alloc {
            self.failed_allocs = self.failed_allocs.saturating_add(1);
            return Err(AllocError {
                kind: AllocErrorKind::FaultInjected,
                requested: bytes,
                limit: self.limit_bytes,
                used: self.used_bytes,
            });
        }
        if self.limit_bytes == UNLIMITED_MEMORY_BYTES {
            return Ok(());
        }
        let next = match self.used_bytes.checked_add(bytes) {
            Some(v) => v,
            None => {
                self.failed_allocs = self.failed_allocs.saturating_add(1);
                return Err(AllocError {
                    kind: AllocErrorKind::Overflow,
                    requested: bytes,
                    limit: self.limit_bytes,
                    used: self.used_bytes,
                });
            }
        };
        if next > self.limit_bytes {
            self.failed_allocs = self.failed_allocs.saturating_add(1);
            return Err(AllocError {
                kind: AllocErrorKind::BudgetExceeded,
                requested: bytes,
                limit: self.limit_bytes,
                used: self.used_bytes,
            });
        }
        self.used_bytes = next;
        if next > self.peak_bytes {
            self.peak_bytes = next;
        }
        Ok(())
    }

    /// Credit back `bytes` released by a freed collection or buffer.
    #[inline]
    pub fn release(&mut self, bytes: u64) {
        self.used_bytes = self.used_bytes.saturating_sub(bytes);
    }

    pub fn stats(&self) -> MemoryBudgetStats {
        MemoryBudgetStats {
            limit_bytes: self.limit_bytes,
            used_bytes: self.used_bytes,
            peak_bytes: self.peak_bytes,
            failed_allocs: self.failed_allocs,
            alloc_seq: self.alloc_seq,
            scope_depth: self.scopes.len(),
        }
    }
}

/// Sound static result deciding which functions require runtime call-depth checks.
///
/// Any function participating in a cycle, reachable from or able to reach a cycle,
/// indirect call, or address-taken callback, or lying on a DAG call path that can
/// reach depth `max_depth`, has `needs_check == true`. Small acyclic programs pay
/// zero bytes and zero runtime instructions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallDepthPlan {
    pub max_depth: u32,
    needs_check: Vec<bool>,
}

impl CallDepthPlan {
    #[inline]
    pub fn needs_check(&self, id: FuncId) -> bool {
        self.needs_check.get(id.index()).copied().unwrap_or(true)
    }

    #[inline]
    pub fn any_checked(&self) -> bool {
        self.needs_check.iter().any(|&v| v)
    }
}

fn collect_operand_refs(op: &Operand, out: &mut HashSet<FuncId>) {
    if let Operand::FuncRef(fid) = op {
        out.insert(*fid);
    }
}

fn collect_rvalue_refs(rv: &Rvalue, out: &mut HashSet<FuncId>) {
    match rv {
        Rvalue::Use(op)
        | Rvalue::TableInsert { value: op, .. }
        | Rvalue::TableTryInsert { value: op, .. }
        | Rvalue::ColumnsTryPush { value: op, .. }
        | Rvalue::TableNew { capacity: op, .. }
        | Rvalue::ColumnsNew { capacity: op, .. }
        | Rvalue::Alloc { count: op, .. }
        | Rvalue::UnaryOp { operand: op, .. }
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::TableContains { handle: op, .. }
        | Rvalue::TableGet { handle: op, .. }
        | Rvalue::TableGetMut { handle: op, .. }
        | Rvalue::TableGetAt { dense_index: op, .. }
        | Rvalue::TableHandleAt { dense_index: op, .. }
        | Rvalue::HandleParts(op)
        | Rvalue::ColumnsGetAt { index: op, .. } => collect_operand_refs(op, out),
        Rvalue::BinaryOp { lhs, rhs, .. } => {
            collect_operand_refs(lhs, out);
            collect_operand_refs(rhs, out);
        }
        Rvalue::Aggregate { operands, .. } => {
            for op in operands {
                collect_operand_refs(op, out);
            }
        }
        Rvalue::Borrow { .. }
        | Rvalue::EnumTag(_)
        | Rvalue::StaticBytes(_)
        | Rvalue::ReadGlobal(_)
        | Rvalue::Len(_)
        | Rvalue::SliceOffset { .. }
        | Rvalue::TableLen { .. }
        | Rvalue::BufferCapacity { .. }
        | Rvalue::TableMetric { .. }
        | Rvalue::BufferView { .. }
        | Rvalue::FreezeBuffer { .. }
        | Rvalue::ColumnsLen { .. }
        | Rvalue::ColumnsCap { .. }
        | Rvalue::ColumnsProject { .. }
        | Rvalue::ColumnsViewLen { .. }
        | Rvalue::ColumnsViewField { .. }
        | Rvalue::TableIntoColumns { .. }
        | Rvalue::ColumnsIntoTable { .. } => {}
        Rvalue::Subslice { start, end, .. } => {
            collect_operand_refs(start, out);
            collect_operand_refs(end, out);
        }
    }
}

fn collect_stmt_edges(
    stmt: &Statement,
    direct: &mut Vec<usize>,
    addr_taken: &mut HashSet<FuncId>,
) {
    match stmt {
        Statement::TableRetainMut { callback, extra_args, .. }
        | Statement::TableForEachPairMut { callback, extra_args, .. }
        | Statement::TablePairMut { callback, extra_args, .. }
        | Statement::ColumnsRetainMut { callback, extra_args, .. }
        | Statement::ColumnsWithAt { callback, extra_args, .. } => {
            direct.push(callback.index());
            for a in extra_args {
                collect_operand_refs(a, addr_taken);
            }
        }
        Statement::Assign { rvalue, .. } => collect_rvalue_refs(rvalue, addr_taken),
        Statement::TableReserve { additional: op, .. }
        | Statement::TableSet { value: op, .. }
        | Statement::TableSetAt { value: op, .. }
        | Statement::ColumnsReserve { additional: op, .. }
        | Statement::ColumnsPush { value: op, .. }
        | Statement::ColumnsSetAt { value: op, .. }
        | Statement::WriteGlobal { value: op, .. }
        | Statement::Assert { cond: op, .. } => collect_operand_refs(op, addr_taken),
        Statement::Print { value, .. } => {
            if let Some(op) = value {
                collect_operand_refs(op, addr_taken);
            }
        }
        Statement::CapabilityCall { args, .. } => {
            for a in args {
                collect_operand_refs(a, addr_taken);
            }
        }
        Statement::TableRemove { handle: op, .. }
        | Statement::TableSwapRemove { handle: op, .. }
        | Statement::TableTake { handle: op, .. }
        | Statement::ColumnsRemove { index: op, .. }
        | Statement::ColumnsSwapRemove { index: op, .. } => {
            collect_operand_refs(op, addr_taken);
        }
        Statement::Swap { .. }
        | Statement::StorageLive { .. }
        | Statement::StorageDead { .. }
        | Statement::Drop { .. }
        | Statement::ColumnsClear { .. }
        | Statement::ColumnsPop { .. }
        | Statement::Nop { .. } => {}
    }
}

/// Analyze a MIR module to soundly elide call-depth guards only on DAG functions
/// provably incapable of reaching `max_depth` or calling into checked functions.
pub fn analyze_call_depth(module: &Module, extra_roots: &[FuncId], max_depth: u32) -> CallDepthPlan {
    let n = module.functions.len();
    if n == 0 {
        return CallDepthPlan {
            max_depth,
            needs_check: Vec::new(),
        };
    }

    let mut callees: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut callers: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut addr_taken = HashSet::new();
    let mut has_indirect = vec![false; n];

    for (i, func) in module.functions.iter().enumerate() {
        if let Some(intr) = &func.intrinsic {
            match intr {
                MirIntrinsic::SharedDrop { drop_fn: Some(cb), .. }
                | MirIntrinsic::LockSet { drop_fn: Some(cb), .. }
                | MirIntrinsic::LockDrop { drop_fn: Some(cb), .. }
                | MirIntrinsic::OnceLockDrop { drop_fn: Some(cb), .. } => {
                    callees[i].push(cb.index());
                }
                MirIntrinsic::OnceGet { init_fn, drop_fn, .. } => {
                    callees[i].push(init_fn.index());
                    if let Some(d) = drop_fn {
                        callees[i].push(d.index());
                    }
                }
                MirIntrinsic::LockWith { callback, .. } => callees[i].push(callback.index()),
                MirIntrinsic::FatPtrMake { vtable, .. } => {
                    if let Some(vt) = module.vtables.get(vtable.0 as usize) {
                        if let Some(d) = vt.drop_fn {
                            addr_taken.insert(d);
                        }
                        for &m in &vt.methods {
                            addr_taken.insert(m);
                        }
                    }
                }
                MirIntrinsic::FatPtrCall { .. } => has_indirect[i] = true,
                MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                    for cb in tasks.iter().chain(on_cancel.iter()) {
                        callees[i].push(cb.index());
                    }
                }
                MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                    callees[i].push(task_fn.index());
                    if let Some(cb) = on_cancel {
                        callees[i].push(cb.index());
                    }
                    if let Some(cb) = discard {
                        callees[i].push(cb.index());
                    }
                }
                MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
                    callees[i].push(map_leaf.index());
                    callees[i].push(merge.index());
                }
                _ => {}
            }
        }
        for cleanups in func.call_cleanup.values() {
            for &(_, cb) in cleanups {
                callees[i].push(cb.index());
            }
        }
        for block in &func.blocks {
            for stmt in &block.stmts {
                collect_stmt_edges(stmt, &mut callees[i], &mut addr_taken);
            }
            match &block.terminator {
                Terminator::Call { callee, args, .. } => {
                    if let Operand::FuncRef(fid) = callee {
                        callees[i].push(fid.index());
                    } else {
                        has_indirect[i] = true;
                        collect_operand_refs(callee, &mut addr_taken);
                    }
                    for a in args {
                        collect_operand_refs(a, &mut addr_taken);
                    }
                }
                Terminator::Branch { cond, .. } => collect_operand_refs(cond, &mut addr_taken),
                Terminator::SwitchInt { discr, .. } => collect_operand_refs(discr, &mut addr_taken),
                Terminator::Return { value, .. } => collect_operand_refs(value, &mut addr_taken),
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
        callees[i].retain(|&c| c < n);
        callees[i].sort_unstable();
        callees[i].dedup();
        for &c in &callees[i] {
            callers[c].push(i);
        }
    }

    // Any function involved in a cycle or indirect-call graph is unbounded.
    let mut in_deg = vec![0usize; n];
    for list in &callees {
        for &c in list {
            in_deg[c] += 1;
        }
    }
    let mut queue: Vec<usize> = (0..n).filter(|&i| in_deg[i] == 0).collect();
    let mut topo = Vec::with_capacity(n);
    while let Some(u) = queue.pop() {
        topo.push(u);
        for &v in &callees[u] {
            in_deg[v] -= 1;
            if in_deg[v] == 0 {
                queue.push(v);
            }
        }
    }

    let mut checked = vec![false; n];
    if topo.len() < n {
        // Remaining nodes with non-zero in-degree belong to or are reachable from cycles.
        for (i, &deg) in in_deg.iter().enumerate() {
            if deg > 0 {
                checked[i] = true;
            }
        }
    }
    for (i, &ind) in has_indirect.iter().enumerate() {
        if ind {
            checked[i] = true;
        }
    }
    if has_indirect.iter().any(|&v| v) {
        for fid in &addr_taken {
            if fid.index() < n {
                checked[fid.index()] = true;
            }
        }
    }

    // Propagate checked forward to callees (they can be entered at >= max_depth).
    let mut work: Vec<usize> = (0..n).filter(|&i| checked[i]).collect();
    while let Some(u) = work.pop() {
        for &v in &callees[u] {
            if !checked[v] {
                checked[v] = true;
                work.push(v);
            }
        }
    }

    // Compute longest DAG entry depth for unchecked nodes.
    let mut roots = HashSet::new();
    for (i, f) in module.functions.iter().enumerate() {
        if f.is_pub || f.name == "main" {
            roots.insert(i);
        }
    }
    for fid in module.entry_points.iter().chain(extra_roots.iter()).chain(addr_taken.iter()) {
        if fid.index() < n {
            roots.insert(fid.index());
        }
    }
    let mut depth = vec![0u32; n];
    for &u in &topo {
        if checked[u] {
            continue;
        }
        let next = depth[u].saturating_add(1);
        for &v in &callees[u] {
            if next > depth[v] {
                depth[v] = next;
            }
            if depth[v] >= max_depth {
                checked[v] = true;
            }
        }
    }

    // Propagate checked backward to callers so depth counts from the true entry
    // point match VM and Cranelift frame-for-frame.
    let mut rev_work: Vec<usize> = (0..n).filter(|&i| checked[i]).collect();
    while let Some(v) = rev_work.pop() {
        for &u in &callers[v] {
            if !checked[u] {
                checked[u] = true;
                rev_work.push(u);
            }
        }
    }

    CallDepthPlan {
        max_depth,
        needs_check: checked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Function;
    use crate::span::Span;
    use crate::types::Type;

    #[test]
    fn nested_scope_budget_tightens_never_loosens_and_injects_faults() {
        let mut budget = MemoryBudget::new(100);
        assert!(budget.try_charge(40).is_ok());
        let inner = budget.enter_scope(30);
        assert_eq!(budget.limit_bytes(), 70);
        assert!(budget.try_charge(25).is_ok());
        assert_eq!(
            budget.try_charge(10).expect_err("over inner cap").kind,
            AllocErrorKind::BudgetExceeded
        );
        // Deeper scope asking for 1000 bytes stays capped at enclosing 70 bytes.
        let deeper = budget.enter_scope(1000);
        assert_eq!(budget.limit_bytes(), 70);
        assert!(budget.try_charge(10).is_err());
        budget.leave_scope(deeper);
        budget.leave_scope(inner);
        assert_eq!(budget.limit_bytes(), 100);
        // Double-leaving a stale token must not clobber an unrelated new scope.
        let fresh = budget.enter_scope(15);
        assert_eq!(budget.limit_bytes(), 80);
        budget.leave_scope(inner);
        assert_eq!(budget.limit_bytes(), 80);
        budget.leave_scope(fresh);
        assert_eq!(budget.limit_bytes(), 100);
        assert_eq!(budget.used_bytes(), 65);
        assert!(budget.try_charge(35).is_ok());
        assert!(budget.try_charge(1).is_err());
        budget.release(50);
        assert_eq!(budget.used_bytes(), 50);

        budget.set_fail_on_alloc(2);
        assert!(budget.try_charge(1).is_ok());
        assert_eq!(
            budget.try_charge(1).expect_err("injected fault").kind,
            AllocErrorKind::FaultInjected
        );
        assert!(budget.try_charge(1).is_ok());
    }

    #[test]
    fn checked_alloc_bytes_rejects_overflow() {
        assert_eq!(checked_alloc_bytes(8, 16).expect("valid mul"), 128);
        assert_eq!(
            checked_alloc_bytes(u64::MAX, 2).expect_err("overflow").kind,
            AllocErrorKind::Overflow
        );
    }

    #[test]
    fn call_depth_plan_elides_small_dag_and_checks_cycle_plus_caller_and_leaf() {
        let sp = Span::synthetic();
        let mut m = Module::new("plan");
        // f0: entry -> f1 (rec cycle) -> f2 (leaf); f3: standalone acyclic
        for name in ["entry", "rec", "leaf", "alone"] {
            let mut f = Function::new(name, Type::Unit, sp);
            let bb = f.add_block();
            f.entry_block = bb;
            f.is_pub = name == "entry" || name == "alone";
            f.block_mut(bb).set_term(Terminator::Return {
                value: Operand::Const(crate::ir::ConstValue::Unit),
                span: sp,
            });
            m.add_function(f);
        }
        let entry0 = m.functions[0].entry_block;
        m.functions[0].blocks[0].set_term(Terminator::Call {
            callee: Operand::FuncRef(FuncId(1)),
            args: vec![],
            dst: None,
            next: entry0,
            span: sp,
        });
        let rec_bb = m.functions[1].add_block();
        m.functions[1].blocks[0].set_term(Terminator::Call {
            callee: Operand::FuncRef(FuncId(1)),
            args: vec![],
            dst: None,
            next: rec_bb,
            span: sp,
        });
        m.functions[1].blocks[rec_bb.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(FuncId(2)),
            args: vec![],
            dst: None,
            next: rec_bb,
            span: sp,
        });
        let plan = analyze_call_depth(&m, &[], DEFAULT_MAX_CALL_DEPTH);
        assert!(plan.needs_check(FuncId(0)), "caller of cycle must be checked for exact depth");
        assert!(plan.needs_check(FuncId(1)), "cycle node must be checked");
        assert!(plan.needs_check(FuncId(2)), "leaf called by cycle must be checked");
        assert!(!plan.needs_check(FuncId(3)), "unrelated small acyclic fn elides check");
    }
}
