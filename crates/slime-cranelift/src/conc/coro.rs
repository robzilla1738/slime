//! Stackless heap-frame coroutine analysis, layout, and runtime support for Cranelift JIT (`S04`).
//!
//! Zero `unsafe` code lives in this module. Eligible `TaskSpawn`
//! roots and their transitive suspending callees calling `ChanRecvWait`, `ChanSendWait`, array-backed select, `NetWait`, locks or nested scopes
//! run directly on `slime-tasks`'s poll loop using compact heap-allocated [`CoroFrame`]s
//! instead of `256 KiB` `mmap` OS fiber stacks. Unsupported shapes (indirect calls,
//! unbounded select pointers,
//! `ParForReduce`, `CapabilityCall`, `--jit-verify`, hot-swapped epochs) fall back cleanly
//! to [`crate::trampoline::fiber::TaskFiber`].

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use slime_mir::{
    align_up, BlockId, FuncId, Function, LocalId, MirIntrinsic, Module, Operand, Place, Rvalue,
    Statement, Terminator, TrapCode,
};
use slime_tasks::{monotonic_now_ns, Chan, RecvWaitState, SendWaitOutcome, SendWaitState, TaskId};

use super::{
    channels::{attach_chan_item, detach_chan_item, PendingNetWait, SelectWait},
    ChanItem,
};
use crate::layout::{is_direct_arg_type, type_size_align_abi};
use crate::trampoline::{
    with_bytes, with_bytes_mut, with_host_mut, write_raw_u32, AlignedBuf, DispatchTable,
    JitContext, PinnedCodeGen,
};

/// Sentinel status returned by compiled `__slime_jcoro_<fid>` functions and
/// `slime_rt_coro_*` poll helpers when a task parked without completing or trapping.
pub(crate) const CORO_PENDING: u32 = 0xFFFF_FFFE;

/// Compact heap-frame layout computed for one eligible suspending MIR function.
#[derive(Clone, Debug)]
pub(crate) struct CoroFrameLayout {
    pub(crate) total_bytes: u32,
    /// Byte offset inside `CoroFrame::bytes` indexed by `LocalId::index()`.
    pub(crate) local_offsets: Vec<Option<u32>>,
    /// `(abi_size, is_direct_arg)` for each incoming parameter `0..param_count`.
    pub(crate) params: Vec<(u32, bool)>,
}

/// Classification of a suspending `Terminator::Call` inside a coroutine function.
#[derive(Clone, Copy, Debug)]
pub(crate) enum CoroSuspendKind {
    ChanRecvWait,
    ChanSendWait,
    Select { capacity: u32 },
    NetWait,
    LockAcquire,
    LockWith(FuncId),
    Scope(FuncId),
    CoroCall(FuncId),
}

/// Analysis result selecting eligible `TaskSpawn` roots and their transitive callees.
#[derive(Clone, Debug)]
pub(crate) struct CoroPlan {
    pub(crate) coro_fns: BTreeSet<FuncId>,
    pub(crate) roots: BTreeSet<FuncId>,
    pub(crate) layouts: HashMap<FuncId, Arc<CoroFrameLayout>>,
    pub(crate) suspend_blocks: HashMap<FuncId, Vec<(BlockId, u32, CoroSuspendKind)>>,
}

/// Immutable finalized table of compiled coroutine entry points bound to a `CodeEpoch`.
pub(crate) struct CoroTable {
    pub(crate) dispatch: DispatchTable,
    pub(crate) slots: HashMap<FuncId, (u32, Arc<CoroFrameLayout>)>,
    pub(crate) roots: BTreeSet<FuncId>,
    /// Keeps the `OwnedJitModule`s owning `dispatch`'s finalized code pointers alive.
    pub(crate) _pinned: Vec<Arc<PinnedCodeGen>>,
}

pub(crate) enum PendingWait {
    Join(u64),
    Callback(Box<super::locks::CallbackLease>),
    Select(Box<SelectWait>),
    Net(Box<PendingNetWait>),
    Recv {
        ch: Arc<Chan<ChanItem>>,
        tid: TaskId,
    },
    Send {
        ch: Arc<Chan<ChanItem>>,
        tid: TaskId,
    },
}

/// Heap-allocated, pinned continuation frame for one active coroutine call frame.
pub(crate) struct CoroFrame {
    pub(crate) state: u32,
    pub(crate) bytes: AlignedBuf,
    pub(crate) child: Option<Box<CoroFrame>>,
    pub(crate) wait: Option<PendingWait>,
    live_bytes: Arc<AtomicU64>,
    tracked_len: u64,
}

impl CoroFrame {
    pub(crate) fn new(layout: &CoroFrameLayout, live_bytes: Arc<AtomicU64>) -> Self {
        let len = layout.total_bytes.max(8) as usize;
        let bytes = AlignedBuf::new_zeroed(len);
        let tracked_len = len as u64;
        live_bytes.fetch_add(tracked_len, Ordering::Relaxed);
        Self {
            state: 0,
            bytes,
            child: None,
            wait: None,
            live_bytes,
            tracked_len,
        }
    }

    pub(crate) fn write_root_arg(&mut self, layout: &CoroFrameLayout, arg: u64) {
        if let Some(Some(off)) = layout.local_offsets.first().copied() {
            let start = off as usize;
            let dst = self.bytes.as_bytes_mut();
            if start + 8 <= dst.len() {
                dst[start..start + 8].copy_from_slice(&arg.to_ne_bytes());
            }
        }
    }

    pub(crate) fn cancel_waits(&mut self) {
        if let Some(child) = self.child.as_mut() {
            child.cancel_waits();
        }
        if let Some(wait) = self.wait.take() {
            match wait {
                PendingWait::Join(_) => {}
                PendingWait::Callback(lease) => drop(lease),
                PendingWait::Select(wait) => drop(wait),
                PendingWait::Net(wait) => drop(wait),
                PendingWait::Recv { ch, tid, .. } => {
                    let _ = ch.cancel_recv_waiter(tid);
                }
                PendingWait::Send { ch, tid, .. } => {
                    let _ = ch.cancel_send_waiter(tid);
                }
            }
        }
    }
}

impl Drop for CoroFrame {
    fn drop(&mut self) {
        self.cancel_waits();
        // Drop children first (also subtracts their frame bytes).
        let _ = self.child.take();
        self.live_bytes.fetch_sub(self.tracked_len, Ordering::Relaxed);
    }
}

/// Active coroutine execution context attached to `JitHostState` strictly during one poll.
pub(crate) struct CoroExecState {
    pub(crate) cur_frame: Option<Box<CoroFrame>>,
    pub(crate) table: Arc<CoroTable>,
    pub(crate) tid: TaskId,
    pub(crate) cancelled: bool,
    pub(crate) live_bytes: Arc<AtomicU64>,
}

/// Source select lowers to an immutable reference to a fixed u64 array.
/// A scalar pointer has no known array bound for the poll helper.
fn select_capacity(f: &Function) -> Option<u32> {
    use slime_mir::Type;
    let [handles, count, deadline] = f.param_locals() else { return None };
    let Type::Ref { mutable: false, inner } = &handles.ty else { return None };
    let Type::Array(elem, n) = inner.as_ref() else { return None };
    (elem.as_ref() == &Type::U64 && count.ty == Type::U64 && deadline.ty == Type::U64)
        .then_some(*n)
}

fn is_pollable_wait_intrinsic(intr: &MirIntrinsic) -> bool {
    matches!(
        intr,
        MirIntrinsic::ChanRecvWait { .. } | MirIntrinsic::ChanSendWait { .. } | MirIntrinsic::LockAcquire
            | MirIntrinsic::NetWait { .. }
            | MirIntrinsic::TaskScopeJoin | MirIntrinsic::TaskScopeRun { .. }
            | MirIntrinsic::TaskSpawn { .. }
    )
}

fn is_coro_safe_intrinsic(intr: &MirIntrinsic) -> bool {
    matches!(
        intr,
        MirIntrinsic::ChanRecvWait { .. }
            | MirIntrinsic::ChanSendWait { .. }
            | MirIntrinsic::TaskScopeNew
            | MirIntrinsic::TaskScopeSetLimit
            | MirIntrinsic::TaskScopeSetDeadline
            | MirIntrinsic::TaskScopeCancel
            | MirIntrinsic::TaskScopeStat
            | MirIntrinsic::HandleSlot { .. }
            | MirIntrinsic::LockNew { .. }
            | MirIntrinsic::LockRelease
            | MirIntrinsic::LockClone
            | MirIntrinsic::LockRefCount
            | MirIntrinsic::LockDrop { .. }
            | MirIntrinsic::FatPtrClone { .. }
            | MirIntrinsic::OnceLockNew { .. }
            | MirIntrinsic::OnceLockClone { .. }
            | MirIntrinsic::OnceLockDrop { .. }
            | MirIntrinsic::OnceLockIsInit { .. }
            | MirIntrinsic::OnceLockCommit { .. }
            | MirIntrinsic::OnceLockAbort { .. }
            | MirIntrinsic::OnceLockRead { .. }
            | MirIntrinsic::SharedNew { .. }
            | MirIntrinsic::SharedClone { .. }
            | MirIntrinsic::SharedGet { .. }
            | MirIntrinsic::SharedDrop { .. }
            | MirIntrinsic::OnceGet { .. }
            | MirIntrinsic::HeapAllocs
            | MirIntrinsic::VmSteps
            | MirIntrinsic::BufferCopies
            | MirIntrinsic::HeapBytes
            | MirIntrinsic::SharedRefCount { .. }
            | MirIntrinsic::WeakDowngrade { .. }
            | MirIntrinsic::WeakClone { .. }
            | MirIntrinsic::WeakUpgrade { .. }
            | MirIntrinsic::WeakStrongCount { .. }
            | MirIntrinsic::WeakWeakCount { .. }
            | MirIntrinsic::WeakDrop { .. }
            | MirIntrinsic::AtomicU64New
            | MirIntrinsic::AtomicU64Load
            | MirIntrinsic::AtomicU64Store
            | MirIntrinsic::AtomicU64FetchAdd
            | MirIntrinsic::AtomicU64CompareExchange
            | MirIntrinsic::AtomicU64Drop
            | MirIntrinsic::AtomicBoolNew
            | MirIntrinsic::AtomicBoolLoad
            | MirIntrinsic::AtomicBoolStore
            | MirIntrinsic::AtomicBoolSwap
            | MirIntrinsic::AtomicBoolDrop
            | MirIntrinsic::ChanNew { .. }
            | MirIntrinsic::ChanNewRendezvous { .. }
            | MirIntrinsic::ChanSend { .. }
            | MirIntrinsic::ChanTrySendOwned { .. }
            | MirIntrinsic::ChanRecv { .. }
            | MirIntrinsic::ChanTryRecv { .. }
            | MirIntrinsic::ChanRecvState { .. }
            | MirIntrinsic::ChanClose
            | MirIntrinsic::ChanStat
            | MirIntrinsic::ChanDrop
            | MirIntrinsic::FAsinF32
            | MirIntrinsic::FAsinF64
            | MirIntrinsic::FAcosF32
            | MirIntrinsic::FAcosF64
            | MirIntrinsic::SecretMarkBuf
    )
}

impl CoroPlan {
    /// Analyzes `module` and returns `None` when no eligible `TaskSpawn` root exists.
    pub(crate) fn analyze(module: &Module) -> Option<Self> {
        let mut disqualified = HashSet::new();
        let mut callers: HashMap<FuncId, Vec<FuncId>> = HashMap::new();
        let mut callees: HashMap<FuncId, Vec<FuncId>> = HashMap::new();
        let mut queue = VecDeque::new();
        let mut coro_fns = BTreeSet::new();

        for f in &module.functions {
            if f.extern_c.is_some() {
                disqualified.insert(f.id);
                continue;
            }
            if let Some(intr) = &f.intrinsic {
                if is_pollable_wait_intrinsic(intr)
                    || (matches!(intr, MirIntrinsic::ChanSelectWait) && select_capacity(f).is_some())
                {
                    queue.push_back(f.id);
                } else if !is_coro_safe_intrinsic(intr) {
                    disqualified.insert(f.id);
                }
                continue;
            }
            for b in &f.blocks {
                for stmt in &b.stmts {
                    if matches!(stmt, Statement::CapabilityCall { .. }) {
                        disqualified.insert(f.id);
                    }
                }
                if let Terminator::Call { callee, .. } = &b.terminator {
                    match callee {
                        Operand::FuncRef(cid) => {
                            // The wrapper is a runtime operation, but its body is
                            // a real child call and can itself park or be ineligible.
                            let target = match &module.functions.get(cid.index())?.intrinsic {
                                Some(MirIntrinsic::LockWith { callback, elem_ty }) => {
                                    let wrapper = &module.functions[cid.index()];
                                    let body = module.functions.get(callback.index())?;
                                    let [value, extra] = body.param_locals() else { return None };
                                    let valid_ref = matches!(&value.ty, slime_mir::Type::Ref {
                                        mutable: true, inner
                                    } if inner.as_ref() == elem_ty);
                                    if body.intrinsic.is_some() || !valid_ref || extra.ty != slime_mir::Type::U64
                                        || body.ret_ty != wrapper.ret_ty
                                        || wrapper.param_count != 2
                                        || wrapper.param_locals().iter().any(|p| p.ty != slime_mir::Type::U64)
                                    {
                                        disqualified.insert(f.id);
                                        continue;
                                    }
                                    // The outer ticket can park even if its body
                                    // has no suspension points. Give the callback
                                    // a frame entry so the same acquire, unwind
                                    // and release path covers both cases.
                                    if coro_fns.insert(*callback) {
                                        queue.push_back(*callback);
                                    }
                                    *callback
                                }
                                _ => *cid,
                            };
                            callers.entry(target).or_default().push(f.id);
                            callees.entry(f.id).or_default().push(target);
                        }
                        Operand::Copy(_) | Operand::Move(_) | Operand::Const(_) => {
                            disqualified.insert(f.id);
                        }
                    }
                }
            }
        }

        // Reverse-BFS from pollable wait intrinsics to discover suspending functions.
        while let Some(fid) = queue.pop_front() {
            if let Some(cs) = callers.get(&fid) {
                for &caller in cs {
                    let cf = &module.functions[caller.index()];
                    if cf.intrinsic.is_none()
                        && !disqualified.contains(&caller)
                        && coro_fns.insert(caller)
                    {
                        queue.push_back(caller);
                    }
                }
            }
        }

        // Propagate disqualification backward along direct call edges.
        let mut bad_q: VecDeque<FuncId> = disqualified.iter().copied().collect();
        while let Some(bad) = bad_q.pop_front() {
            if let Some(cs) = callers.get(&bad) {
                for &caller in cs {
                    let cf = &module.functions[caller.index()];
                    if cf.intrinsic.is_none() && disqualified.insert(caller) {
                        bad_q.push_back(caller);
                    }
                }
            }
        }

        coro_fns.retain(|fid| !disqualified.contains(fid));

        // A discard hook runs at scope finalization, outside the worker frame.
        let mut roots = BTreeSet::new();
        let mut add_root = |id: FuncId| {
            let tf = &module.functions[id.index()];
            if coro_fns.contains(&id)
                && tf.param_count <= 1
                && tf.param_locals().first().is_none_or(|p| is_direct_arg_type(&p.ty))
            {
                roots.insert(id);
            }
        };
        for f in &module.functions {
            match &f.intrinsic {
                Some(MirIntrinsic::TaskSpawn { task_fn, .. }) => add_root(*task_fn),
                Some(MirIntrinsic::TaskScopeRun { tasks, .. }) => {
                    for &id in tasks {
                        add_root(id);
                    }
                }
                _ => {}
            }
        }
        if roots.is_empty() {
            return None;
        }

        // Restrict compiled coroutine set to functions reachable from eligible roots.
        let mut reachable = BTreeSet::new();
        let mut rq: VecDeque<FuncId> = roots.iter().copied().collect();
        while let Some(fid) = rq.pop_front() {
            if !reachable.insert(fid) {
                continue;
            }
            if let Some(cs) = callees.get(&fid) {
                for &cid in cs {
                    if coro_fns.contains(&cid) {
                        rq.push_back(cid);
                    }
                }
            }
        }

        let mut layouts = HashMap::new();
        let mut suspend_blocks = HashMap::new();
        for &fid in &reachable {
            let f = &module.functions[fid.index()];
            let sblks = collect_suspend_blocks(module, f, &reachable)?;
            let layout = compute_frame_layout(module, f, &sblks)?;
            layouts.insert(fid, Arc::new(layout));
            suspend_blocks.insert(fid, sblks);
        }

        Some(Self {
            coro_fns: reachable,
            roots,
            layouts,
            suspend_blocks,
        })
    }
}

fn collect_suspend_blocks(
    module: &Module,
    func: &Function,
    coro_fns: &BTreeSet<FuncId>,
) -> Option<Vec<(BlockId, u32, CoroSuspendKind)>> {
    let mut out = Vec::new();
    let mut next_state = 1u32;
    for b in &func.blocks {
        if let Terminator::Call {
            callee: Operand::FuncRef(cid),
            ..
        } = &b.terminator
        {
            let kind = match module.functions.get(cid.index())?.intrinsic.as_ref() {
                Some(MirIntrinsic::ChanRecvWait { .. }) => Some(CoroSuspendKind::ChanRecvWait),
                Some(MirIntrinsic::ChanSendWait { .. }) => Some(CoroSuspendKind::ChanSendWait),
                Some(MirIntrinsic::LockAcquire) => Some(CoroSuspendKind::LockAcquire),
                Some(MirIntrinsic::TaskSpawn { .. } | MirIntrinsic::TaskScopeJoin
                    | MirIntrinsic::TaskScopeRun { .. }) => Some(CoroSuspendKind::Scope(*cid)),
                Some(MirIntrinsic::LockWith { callback, .. }) if coro_fns.contains(callback) => {
                    Some(CoroSuspendKind::LockWith(*callback))
                }
                Some(MirIntrinsic::ChanSelectWait) => Some(CoroSuspendKind::Select {
                    capacity: select_capacity(module.functions.get(cid.index())?)?,
                }),
                Some(MirIntrinsic::NetWait { .. }) => Some(CoroSuspendKind::NetWait),
                None if coro_fns.contains(cid) => Some(CoroSuspendKind::CoroCall(*cid)),
                _ => None,
            };
            if let Some(k) = kind {
                out.push((b.id, next_state, k));
                next_state = next_state.checked_add(1)?;
            }
        }
    }
    Some(out)
}

fn mark_place_use(p: &Place, set: &mut HashSet<LocalId>) {
    set.insert(p.local);
    for proj in &p.projections {
        if let slime_mir::Projection::Index(idx) = proj {
            set.insert(*idx);
        }
    }
}

fn mark_op_use(op: &Operand, set: &mut HashSet<LocalId>) {
    if let Operand::Copy(p) | Operand::Move(p) = op {
        mark_place_use(p, set);
    }
}

fn collect_rvalue_uses(rv: &Rvalue, uses: &mut HashSet<LocalId>, addr_taken: &mut HashSet<LocalId>) {
    match rv {
        Rvalue::Use(op)
        | Rvalue::UnaryOp { operand: op, .. }
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::HandleParts(op)
        | Rvalue::Alloc { count: op, .. }
        | Rvalue::TableNew { capacity: op, .. }
        | Rvalue::ColumnsNew { capacity: op, .. } => {
            mark_op_use(op, uses);
        }
        Rvalue::Borrow { place, .. } => {
            mark_place_use(place, uses);
            addr_taken.insert(place.local);
        }
        Rvalue::BinaryOp { lhs, rhs, .. } => {
            mark_op_use(lhs, uses);
            mark_op_use(rhs, uses);
        }
        Rvalue::Aggregate { operands, .. } => {
            for e in operands {
                mark_op_use(e, uses);
            }
        }
        Rvalue::Subslice { place, start, end, .. } => {
            mark_place_use(place, uses);
            addr_taken.insert(place.local);
            mark_op_use(start, uses);
            mark_op_use(end, uses);
        }
        Rvalue::SliceOffset { base, sub } => {
            mark_place_use(base, uses);
            mark_place_use(sub, uses);
        }
        Rvalue::EnumTag(p)
        | Rvalue::Len(p)
        | Rvalue::TableLen { table: p }
        | Rvalue::BufferCapacity { table: p }
        | Rvalue::TableMetric { table: p, .. }
        | Rvalue::BufferView { table: p, .. }
        | Rvalue::FreezeBuffer { table: p }
        | Rvalue::TableIntoColumns { table: p }
        | Rvalue::ColumnsLen { columns: p }
        | Rvalue::ColumnsCap { columns: p }
        | Rvalue::ColumnsProject { columns: p, .. }
        | Rvalue::ColumnsIntoTable { columns: p, .. }
        | Rvalue::ColumnsViewLen { view: p }
        | Rvalue::ColumnsViewField { view: p, .. } => mark_place_use(p, uses),
        Rvalue::TableContains { table, handle: op }
        | Rvalue::TableInsert { table, value: op }
        | Rvalue::TableTryInsert { table, value: op, .. }
        | Rvalue::TableGet { table, handle: op }
        | Rvalue::TableGetMut { table, handle: op }
        | Rvalue::TableGetAt { table, dense_index: op }
        | Rvalue::TableHandleAt { table, dense_index: op }
        | Rvalue::ColumnsTryPush { columns: table, value: op, .. }
        | Rvalue::ColumnsGetAt { columns: table, index: op } => {
            mark_place_use(table, uses);
            mark_op_use(op, uses);
        }
        Rvalue::ReadGlobal(_) | Rvalue::StaticBytes(_) => {}
    }
}

fn block_successors(term: &Terminator) -> Vec<BlockId> {
    match term {
        Terminator::Goto(t) => vec![*t],
        Terminator::Branch {
            then_block,
            else_block,
            ..
        } => vec![*then_block, *else_block],
        Terminator::SwitchInt {
            targets,
            otherwise,
            ..
        } => targets
            .iter()
            .map(|(_, b)| *b)
            .chain(std::iter::once(*otherwise))
            .collect(),
        Terminator::Call { next, .. } => vec![*next],
        Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {
            Vec::new()
        }
    }
}

fn compute_frame_layout(
    module: &Module,
    func: &Function,
    suspend_blocks: &[(BlockId, u32, CoroSuspendKind)],
) -> Option<CoroFrameLayout> {
    let n = func.blocks.len();
    let mut b_use: Vec<HashSet<LocalId>> = vec![HashSet::new(); n];
    let mut b_def: Vec<HashSet<LocalId>> = vec![HashSet::new(); n];
    let mut addr_taken = HashSet::new();
    let mut must_spill = HashSet::new();

    for i in 0..func.param_count {
        must_spill.insert(LocalId(i as u32));
    }

    for b in &func.blocks {
        let bi = b.id.index();
        for stmt in &b.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    collect_rvalue_uses(rvalue, &mut b_use[bi], &mut addr_taken);
                    if place.projections.is_empty() {
                        b_def[bi].insert(place.local);
                    } else {
                        mark_place_use(place, &mut b_use[bi]);
                    }
                }
                Statement::Drop { place, .. } => mark_place_use(place, &mut b_use[bi]),
                Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                    b_def[bi].insert(*local);
                }
                Statement::Print { value: Some(op), .. }
                | Statement::WriteGlobal { value: op, .. }
                | Statement::Assert { cond: op, .. } => mark_op_use(op, &mut b_use[bi]),
                Statement::Swap { a, b, .. } => {
                    mark_place_use(a, &mut b_use[bi]);
                    mark_place_use(b, &mut b_use[bi]);
                }
                Statement::TableReserve { table, additional, .. }
                | Statement::ColumnsReserve { columns: table, additional, .. } => {
                    mark_place_use(table, &mut b_use[bi]);
                    mark_op_use(additional, &mut b_use[bi]);
                }
                Statement::TableSet { table, handle: op1, value: op2, .. }
                | Statement::TableSetAt { table, dense_index: op1, value: op2, .. }
                | Statement::ColumnsSetAt { columns: table, index: op1, value: op2, .. } => {
                    mark_place_use(table, &mut b_use[bi]);
                    mark_op_use(op1, &mut b_use[bi]);
                    mark_op_use(op2, &mut b_use[bi]);
                }
                Statement::TableRemove { table, handle: op, dst, .. }
                | Statement::TableSwapRemove { table, handle: op, dst, .. }
                | Statement::ColumnsRemove { columns: table, index: op, dst, .. }
                | Statement::ColumnsSwapRemove { columns: table, index: op, dst, .. } => {
                    mark_place_use(table, &mut b_use[bi]);
                    mark_op_use(op, &mut b_use[bi]);
                    if let Some(d) = dst {
                        mark_place_use(d, &mut b_use[bi]);
                    }
                }
                Statement::TableTake { table, handle: op, dst, .. } => {
                    mark_place_use(table, &mut b_use[bi]);
                    mark_op_use(op, &mut b_use[bi]);
                    mark_place_use(dst, &mut b_use[bi]);
                }
                Statement::TableRetainMut { table, extra_args, .. }
                | Statement::TableForEachPairMut { table, extra_args, .. }
                | Statement::ColumnsRetainMut { columns: table, extra_args, .. } => {
                    mark_place_use(table, &mut b_use[bi]);
                    for a in extra_args {
                        mark_op_use(a, &mut b_use[bi]);
                    }
                }
                Statement::TablePairMut { table, handle_a, handle_b, extra_args, .. } => {
                    mark_place_use(table, &mut b_use[bi]);
                    mark_op_use(handle_a, &mut b_use[bi]);
                    mark_op_use(handle_b, &mut b_use[bi]);
                    for a in extra_args {
                        mark_op_use(a, &mut b_use[bi]);
                    }
                }
                Statement::ColumnsClear { columns, .. } => mark_place_use(columns, &mut b_use[bi]),
                Statement::ColumnsPush { columns, value, .. } => {
                    mark_place_use(columns, &mut b_use[bi]);
                    mark_op_use(value, &mut b_use[bi]);
                }
                Statement::ColumnsPop { columns, dst, .. } => {
                    mark_place_use(columns, &mut b_use[bi]);
                    if let Some(d) = dst {
                        mark_place_use(d, &mut b_use[bi]);
                    }
                }
                Statement::ColumnsWithAt { columns, index, extra_args, dst, .. } => {
                    mark_place_use(columns, &mut b_use[bi]);
                    mark_op_use(index, &mut b_use[bi]);
                    for a in extra_args {
                        mark_op_use(a, &mut b_use[bi]);
                    }
                    if let Some(d) = dst {
                        mark_place_use(d, &mut b_use[bi]);
                    }
                }
                Statement::CapabilityCall { args, dst, .. } => {
                    for a in args {
                        mark_op_use(a, &mut b_use[bi]);
                    }
                    if let Some(d) = dst {
                        mark_place_use(d, &mut b_use[bi]);
                    }
                }
                Statement::Print { value: None, .. } | Statement::Nop { .. } => {}
            }
        }
        match &b.terminator {
            Terminator::Branch { cond, .. } | Terminator::SwitchInt { discr: cond, .. } => {
                mark_op_use(cond, &mut b_use[bi]);
            }
            Terminator::Call { args, dst, .. } => {
                for a in args {
                    mark_op_use(a, &mut b_use[bi]);
                }
                if let Some(d) = dst {
                    if d.projections.is_empty() {
                        b_def[bi].insert(d.local);
                    } else {
                        mark_place_use(d, &mut b_use[bi]);
                    }
                }
            }
            Terminator::Return { value, .. } => mark_op_use(value, &mut b_use[bi]),
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }

    // Standard backward liveness analysis.
    let mut live_in: Vec<HashSet<LocalId>> = vec![HashSet::new(); n];
    let mut live_out: Vec<HashSet<LocalId>> = vec![HashSet::new(); n];
    let mut changed = true;
    while changed {
        changed = false;
        for b in func.blocks.iter().rev() {
            let bi = b.id.index();
            let mut out = HashSet::new();
            for succ in block_successors(&b.terminator) {
                if let Some(sin) = live_in.get(succ.index()) {
                    out.extend(sin.iter().copied());
                }
            }
            let mut inn = b_use[bi].clone();
            for &lid in &out {
                if !b_def[bi].contains(&lid) {
                    inn.insert(lid);
                }
            }
            if out != live_out[bi] || inn != live_in[bi] {
                live_out[bi] = out;
                live_in[bi] = inn;
                changed = true;
            }
        }
    }

    must_spill.extend(addr_taken);
    for &(bid, _, kind) in suspend_blocks {
        let bi = bid.index();
        if let Some(lo) = live_out.get(bi) {
            must_spill.extend(lo.iter().copied());
        }
        // Resume re-evaluates wait arguments directly from the frame.
        if matches!(
            kind,
            CoroSuspendKind::ChanRecvWait | CoroSuspendKind::ChanSendWait
                | CoroSuspendKind::Scope(_) | CoroSuspendKind::Select { .. }
                | CoroSuspendKind::NetWait | CoroSuspendKind::LockAcquire | CoroSuspendKind::LockWith(_)
        ) {
            if let Terminator::Call { args, .. } = &func.blocks[bi].terminator {
                for a in args {
                    mark_op_use(a, &mut must_spill);
                }
            }
        }
    }

    let mut local_offsets = vec![None; func.locals.len()];
    let mut off = 0u32;
    for l in &func.locals {
        if !must_spill.contains(&l.id) {
            continue;
        }
        let (sz, al) = type_size_align_abi(module, &l.ty)?;
        if sz == 0 {
            continue;
        }
        let align = al.max(1);
        off = align_up(off, align);
        local_offsets[l.id.index()] = Some(off);
        off = off.checked_add(sz)?;
    }
    let total_bytes = align_up(off.max(8), 8);

    let mut params = Vec::with_capacity(func.param_count);
    for local in func.locals.iter().take(func.param_count) {
        let ty = &local.ty;
        let (sz, _) = type_size_align_abi(module, ty)?;
        params.push((sz, is_direct_arg_type(ty)));
    }

    Some(CoroFrameLayout {
        total_bytes,
        local_offsets,
        params,
    })
}

/// Returns the heap-pinned data pointer for the active coroutine frame.
pub(crate) extern "C" fn rt_coro_frame_ptr(ctx: *mut JitContext) -> *mut u8 {
    with_host_mut(ctx, |host| {
        host.coro_exec
            .as_mut()
            .and_then(|ex| ex.cur_frame.as_mut())
            .map_or(std::ptr::null_mut(), |f| f.bytes.as_mut_ptr())
    })
    .unwrap_or(std::ptr::null_mut())
}

/// Returns the active coroutine frame's resume state (`0` = initial entry).
pub(crate) extern "C" fn rt_coro_get_state(ctx: *mut JitContext) -> u32 {
    with_host_mut(ctx, |host| {
        host.coro_exec
            .as_ref()
            .and_then(|ex| ex.cur_frame.as_ref())
            .map_or(0, |f| f.state)
    })
    .unwrap_or(0)
}

/// Park on the existing FIFO ticket queue. The owning host remains pinned
/// while holding a lock, including across a subsequent channel suspension.
pub(crate) extern "C" fn rt_coro_poll_lock(
    ctx: *mut JitContext,
    handle: u64,
    state_id: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let tid = host.task_id();
        let slot = host.wait_slot_for(tid);
        let acquired = host.sync.lock_entry(handle)
            .and_then(|(lock, _)| host.poll_lock(handle, &lock, tid));
        let Some(frame) = host.coro_exec.as_mut().and_then(|ex| ex.cur_frame.as_mut()) else {
            return TrapCode::Panic as u32;
        };
        if matches!(acquired, Ok(false)) {
            if let Some(slot) = slot {
                slot.begin(&format!("Lock.acquire(lock #{handle})"), false, false);
            }
            frame.state = state_id;
            return CORO_PENDING;
        }
        if let Some(slot) = slot { slot.end(); }
        frame.state = 0;
        acquired.map_or_else(|trap| trap as u32, |_| 0)
    }).unwrap_or(TrapCode::Panic as u32)
}

/// Preserve arm order and the deadline across spurious wakes. Dropping a
/// completed or cancelled selection releases its wake registrations.
pub(crate) extern "C" fn rt_coro_poll_select_wait(
    ctx: *mut JitContext,
    chans_ptr: *const u8,
    count: u64,
    capacity: u32,
    deadline_ns: u64,
    state_id: u32,
    out_rc: *mut u8,
) -> u32 {
    if count > u64::from(capacity) {
        return TrapCode::Panic as u32;
    }
    with_host_mut(ctx, |host| {
        let tid = host.task_id();
        let cancelled = host.task_cancelled();
        let slot = host.wait_slot_for(tid);
        let Some(frame) = host.coro_exec.as_mut().and_then(|ex| ex.cur_frame.as_mut()) else {
            return TrapCode::Panic as u32;
        };
        let selection = match frame.wait.take() {
            Some(PendingWait::Select(wait)) => wait,
            Some(_) => return TrapCode::Panic as u32,
            None => match SelectWait::new(host, chans_ptr, count, deadline_ns, Some(tid)) {
                Ok(wait) => Box::new(wait),
                Err(code) => return code,
            },
        };
        let Some(frame) = host.coro_exec.as_mut().and_then(|ex| ex.cur_frame.as_mut()) else {
            return TrapCode::Panic as u32;
        };
        if let Some(code) = selection.poll(cancelled) {
            if let Some(slot) = slot { slot.end(); }
            frame.state = 0;
            if write_raw_u32(out_rc, code as u32) { 0 } else { TrapCode::Panic as u32 }
        } else {
            if let Some(slot) = slot {
                slot.begin(&format!("select({count} chans)"), deadline_ns != u64::MAX, false);
            }
            frame.wait = Some(PendingWait::Select(selection));
            frame.state = state_id;
            CORO_PENDING
        }
    }).unwrap_or(TrapCode::Panic as u32)
}

/// Non-blocking stackless poll for `MirIntrinsic::ChanRecvWait`.
///
/// Returns `0` when a terminal result (`1`, `-1`, `-2`, `-3`) was written to `out_rc`,
/// [`CORO_PENDING`] when the task parked in `slime-tasks`, or a `TrapCode` on error.
pub(crate) extern "C" fn rt_coro_poll_recv_wait(
    ctx: *mut JitContext,
    handle: u64,
    deadline_ns: u64,
    dst_ptr: *mut u8,
    elem_sz: u32,
    state_id: u32,
    out_rc: *mut u8,
) -> u32 {
    let Some((entry, tid, cancelled, wait_slot)) = with_host_mut(ctx, |host| {
        let entry = host
            .sync
            .chans
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let tid = host.task_id();
        let cancelled = host.task_cancelled();
        let wait_slot = host.wait_slot_for(tid);
        (entry, tid, cancelled, wait_slot)
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some((ch, notify)) = entry else {
        return TrapCode::StaleHandle as u32;
    };
    let dl = (deadline_ns != u64::MAX).then_some(deadline_ns);
    let now = monotonic_now_ns();
    let code = match ch.poll_recv_wait(tid, dl, now, cancelled) {
        RecvWaitState::Item(item) => {
            let rc = with_host_mut(ctx, |host| attach_chan_item(host, item, dst_ptr, elem_sz))
                .unwrap_or(TrapCode::Panic as u32);
            if rc != 0 {
                return rc;
            }
            notify.notify();
            1i32
        }
        RecvWaitState::Closed => -1i32,
        RecvWaitState::TimedOut => -2i32,
        RecvWaitState::Cancelled => -3i32,
        RecvWaitState::Pending => {
            if let Some(slot) = &wait_slot {
                slot.begin(
                    &format!("Chan.recv_wait(chan #{handle})"),
                    deadline_ns != u64::MAX,
                    false,
                );
            }
            let _ = with_host_mut(ctx, |host| {
                if let Some(frame) = host
                    .coro_exec
                    .as_mut()
                    .and_then(|ex| ex.cur_frame.as_mut())
                {
                    frame.state = state_id;
                    frame.wait = Some(PendingWait::Recv { ch, tid });
                }
            });
            return CORO_PENDING;
        }
    };
    if let Some(slot) = &wait_slot {
        slot.end();
    }
    let _ = with_host_mut(ctx, |host| {
        if let Some(frame) = host
            .coro_exec
            .as_mut()
            .and_then(|ex| ex.cur_frame.as_mut())
        {
            frame.state = 0;
            frame.wait = None;
        }
    });
    if write_raw_u32(out_rc, code as u32) {
        0
    } else {
        TrapCode::Panic as u32
    }
}

/// Non-blocking stackless poll for `MirIntrinsic::ChanSendWait`.
#[allow(clippy::too_many_arguments)]
pub(crate) extern "C" fn rt_coro_poll_send_wait(
    ctx: *mut JitContext,
    handle: u64,
    src_ptr: *const u8,
    elem_sz: u32,
    elem_ty_fid: u32,
    deadline_ns: u64,
    rej_ptr: *mut u8,
    state_id: u32,
    out_rc: *mut u8,
) -> u32 {
    let Some((pending, tid, cancelled, wait_slot)) = with_host_mut(ctx, |host| {
        let pending = host
            .coro_exec
            .as_mut()
            .and_then(|ex| ex.cur_frame.as_mut())
            .and_then(|f| f.wait.take());
        let tid = host.task_id();
        let cancelled = host.task_cancelled();
        let wait_slot = host.wait_slot_for(tid);
        (pending, tid, cancelled, wait_slot)
    }) else {
        return TrapCode::Panic as u32;
    };

    let (code, rejected) = if let Some(PendingWait::Send { ch, tid: wtid }) = pending {
        let outcome = if cancelled {
            if let Some(v) = ch.cancel_send_waiter(wtid) {
                Some(SendWaitOutcome::Cancelled(v))
            } else {
                ch.take_send_wait_outcome(wtid)
            }
        } else if let Some(out) = ch.take_send_wait_outcome(wtid) {
            Some(out)
        } else {
            let now = monotonic_now_ns();
            if now >= deadline_ns {
                ch.expire_waiters(now);
                ch.take_send_wait_outcome(wtid)
            } else {
                None
            }
        };
        match outcome {
            Some(SendWaitOutcome::Ok) => (1i32, None),
            Some(SendWaitOutcome::Closed(v)) => (-1i32, Some(v)),
            Some(SendWaitOutcome::TimedOut(v)) => (-2i32, Some(v)),
            Some(SendWaitOutcome::Cancelled(v)) => (-3i32, Some(v)),
            None => {
                let _ = with_host_mut(ctx, |host| {
                    if let Some(frame) = host
                        .coro_exec
                        .as_mut()
                        .and_then(|ex| ex.cur_frame.as_mut())
                    {
                        frame.state = state_id;
                        frame.wait = Some(PendingWait::Send {
                            ch,
                            tid: wtid,
                        });
                    }
                });
                return CORO_PENDING;
            }
        }
    } else {
        let Some((entry, item)) = with_host_mut(ctx, |host| {
            let entry = host
                .sync
                .chans
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&handle)
                .cloned();
            let item = if entry.is_some() {
                with_bytes(src_ptr, elem_sz as usize, |b| b.to_vec())
                    .map(|bytes| detach_chan_item(host, elem_ty_fid, bytes))
            } else {
                None
            };
            (entry, item)
        }) else {
            return TrapCode::Panic as u32;
        };
        let Some((ch, notify)) = entry else {
            return TrapCode::StaleHandle as u32;
        };
        let item = match item {
            Some(Ok(it)) => it,
            Some(Err(code)) => return code,
            None => return TrapCode::Panic as u32,
        };
        let dl = (deadline_ns != u64::MAX).then_some(deadline_ns);
        match ch.poll_send_wait(tid, item, dl, monotonic_now_ns(), cancelled) {
            SendWaitState::Ok => {
                notify.notify();
                (1i32, None)
            }
            SendWaitState::Closed(v) => (-1i32, Some(v)),
            SendWaitState::TimedOut(v) => (-2i32, Some(v)),
            SendWaitState::Cancelled(v) => (-3i32, Some(v)),
            SendWaitState::Pending => {
                notify.notify();
                if let Some(slot) = &wait_slot {
                    slot.begin(
                        &format!("Chan.send_wait(chan #{handle})"),
                        deadline_ns != u64::MAX,
                        false,
                    );
                }
                let _ = with_host_mut(ctx, |host| {
                    if let Some(frame) = host
                        .coro_exec
                        .as_mut()
                        .and_then(|ex| ex.cur_frame.as_mut())
                    {
                        frame.state = state_id;
                        frame.wait = Some(PendingWait::Send { ch, tid });
                    }
                });
                return CORO_PENDING;
            }
        }
    };

    if let Some(slot) = &wait_slot {
        slot.end();
    }
    let _ = with_host_mut(ctx, |host| {
        if let Some(frame) = host
            .coro_exec
            .as_mut()
            .and_then(|ex| ex.cur_frame.as_mut())
        {
            frame.state = 0;
        }
    });
    if let Some(rej) = rejected {
        let rc = with_host_mut(ctx, |host| attach_chan_item(host, rej, rej_ptr, elem_sz))
            .unwrap_or(TrapCode::Panic as u32);
        if rc != 0 {
            return rc;
        }
    }
    if write_raw_u32(out_rc, code as u32) {
        0
    } else {
        TrapCode::Panic as u32
    }
}

/// Starts or resumes a nested coroutine call, linking its heap frame onto `parent.child`.
pub(crate) extern "C" fn rt_coro_call_child(
    ctx: *mut JitContext,
    child_fid: u32,
    args_ptr: *const u64,
    ret_ptr: *mut u8,
    state_id: u32,
) -> u32 {
    let Some((mut parent, table, slot_id, mut child)) = with_host_mut(ctx, |host| {
        let ex = host.coro_exec.as_mut()?;
        let mut parent = ex.cur_frame.take()?;
        let table = Arc::clone(&ex.table);
        let (slot_id, layout) = table.slots.get(&FuncId(child_fid))?.clone();
        let child = if let Some(existing) = parent.child.take() {
            existing
        } else {
            let mut frame = Box::new(CoroFrame::new(&layout, Arc::clone(&ex.live_bytes)));
            let n = layout.params.len();
            if n > 0 {
                let copied = with_bytes(args_ptr.cast::<u8>(), n * 8, |raw_args| {
                    let dst = frame.bytes.as_bytes_mut();
                    for (i, &(sz, is_direct)) in layout.params.iter().enumerate() {
                        let Some(Some(off)) = layout.local_offsets.get(i).copied() else {
                            continue;
                        };
                        let off = off as usize;
                        let sz = sz as usize;
                        if sz == 0 || off + sz > dst.len() {
                            continue;
                        }
                        let mut word = [0u8; 8];
                        word.copy_from_slice(&raw_args[i * 8..(i + 1) * 8]);
                        if is_direct {
                            dst[off..off + sz].copy_from_slice(&word[..sz]);
                        } else {
                            let p = u64::from_ne_bytes(word) as usize as *const u8;
                            if with_bytes(p, sz, |src| dst[off..off + sz].copy_from_slice(src))
                                .is_none()
                            {
                                return false;
                            }
                        }
                    }
                    true
                });
                if copied != Some(true) {
                    ex.cur_frame = Some(parent);
                    return None;
                }
            }
            frame
        };
        parent.state = state_id;
        ex.cur_frame = Some(child);
        Some((parent, table, slot_id))
    })
    .flatten()
    .map(|(parent, table, slot_id)| (parent, table, slot_id, ()))
    else {
        return TrapCode::Panic as u32;
    };
    let _ = &mut child;
    let ret_sz = with_host_mut(ctx, |host| {
        let f = host.module.functions.get(child_fid as usize)?;
        type_size_align_abi(&host.module, &f.ret_ty).map(|(s, _)| s as usize)
    })
    .flatten()
    .unwrap_or(0);
    let mut tmp_ret = vec![0u8; ret_sz.max(8)];
    let st = crate::trampoline::call_coro_child(ctx, &table.dispatch, slot_id, child_fid, &mut tmp_ret);
    if st == 0
        && ret_sz > 0
        && !ret_ptr.is_null()
        && with_bytes_mut(ret_ptr, ret_sz, |dst| dst.copy_from_slice(&tmp_ret[..ret_sz])).is_none()
    {
        let _ = with_host_mut(ctx, |host| {
            if let Some(ex) = host.coro_exec.as_mut() {
                let _ = ex.cur_frame.take();
                parent.state = 0;
                ex.cur_frame = Some(parent);
            }
        });
        return TrapCode::Panic as u32;
    }
    let _ = with_host_mut(ctx, |host| {
        if let Some(ex) = host.coro_exec.as_mut() {
            let returned_child = ex.cur_frame.take();
            if st == CORO_PENDING {
                parent.child = returned_child;
                parent.state = state_id;
            } else {
                drop(returned_child);
                parent.state = 0;
            }
            ex.cur_frame = Some(parent);
        }
    });
    st
}
