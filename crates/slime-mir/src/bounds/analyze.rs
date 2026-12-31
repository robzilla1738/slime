//! Worst-case stack, heap allocation, MIR step, and chip timing analysis over
//! reducible CFGs and acyclic call graphs.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    BinOp, Function, MirIntrinsic, Module, Operand, Rvalue, Statement, Terminator, UnOp,
};
use crate::layout::type_size_align;
use crate::passes::no_alloc::{callees_of, table_new_may_allocate};
use crate::span::{MirDiagnostic, Span};
use crate::types::{BlockId, FuncId, Type};

use super::loops::{const_int, find_natural_loops, resolve_mir_loop_bounds, LoopForest, ResolvedLoopBound};
use super::model::{AllocPolicy, BoundConfig, ChipModel, LoopBoundOrigin};

/// Per-loop summary included in a [`BoundReport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopBoundReport {
    pub header: BlockId,
    pub parent_header: Option<BlockId>,
    pub max_back_edges: u64,
    pub triangular_total_back_edges: Option<u64>,
    pub origin: LoopBoundOrigin,
}

/// Bounded heap allocation site accounted in a [`BoundReport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocBoundSite {
    pub func: FuncId,
    pub kind: &'static str,
    pub bytes_per_exec: u64,
    pub max_executions: u64,
    pub total_bytes: u64,
    pub span: Span,
}

/// Complete static worst-case resource report for a root function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundReport {
    pub func: FuncId,
    pub func_name: String,
    pub chip_name: &'static str,
    /// Worst-case dynamic MIR steps (1 per executed statement, 1 per terminator, plus callee steps).
    pub steps: u64,
    /// Worst-case call-chain stack bytes (plus `chip.interrupt_frame_bytes` when requested).
    pub stack_bytes: u64,
    /// Worst-case self frame size in bytes (excluding callees and interrupts).
    pub self_frame_bytes: u64,
    /// Worst-case cumulative heap allocation bytes across all reachable paths.
    pub alloc_bytes: u64,
    /// True iff no reachable path performs any heap allocation.
    pub is_allocation_free: bool,
    /// Worst-case estimated chip clock cycles on the configured [`ChipModel`].
    pub chip_cycles: u64,
    /// Worst-case estimated wall time in nanoseconds (ceiling-rounded).
    pub chip_time_ns: u64,
    /// Witness call chain achieving `stack_bytes`.
    pub stack_call_chain: Vec<FuncId>,
    /// Per-block execution upper bounds for the root function.
    pub block_counts: BTreeMap<BlockId, u64>,
    /// Resolved loop bounds for the root function.
    pub loops: Vec<LoopBoundReport>,
    /// Accounted heap allocation sites across the reachable call graph.
    pub alloc_sites: Vec<AllocBoundSite>,
}

/// Worst-case machine stack result validated against Clang `-fstack-usage` (`.su`) output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineStackReport {
    pub frames: BTreeMap<String, u64>,
    pub call_chain: Vec<String>,
    pub stack_bytes: u64,
    pub interrupt_frame_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Cost {
    steps: u64,
    cycles: u64,
    alloc_bytes: u64,
}

type BoundDiag = Box<MirDiagnostic>;

impl Cost {
    fn checked_add(self, rhs: Self, span: Span, func_name: &str) -> Result<Self, BoundDiag> {
        let ovf = || Box::new(overflow_diag("cost addition", span, func_name));
        Ok(Self {
            steps: self.steps.checked_add(rhs.steps).ok_or_else(ovf)?,
            cycles: self.cycles.checked_add(rhs.cycles).ok_or_else(ovf)?,
            alloc_bytes: self.alloc_bytes.checked_add(rhs.alloc_bytes).ok_or_else(ovf)?,
        })
    }

    fn checked_mul(self, factor: u64, span: Span, func_name: &str) -> Result<Self, BoundDiag> {
        let ovf = || Box::new(overflow_diag("loop cost multiplication", span, func_name));
        Ok(Self {
            steps: self.steps.checked_mul(factor).ok_or_else(ovf)?,
            cycles: self.cycles.checked_mul(factor).ok_or_else(ovf)?,
            alloc_bytes: self.alloc_bytes.checked_mul(factor).ok_or_else(ovf)?,
        })
    }

    fn max_components(self, rhs: Self) -> Self {
        Self {
            steps: self.steps.max(rhs.steps),
            cycles: self.cycles.max(rhs.cycles),
            alloc_bytes: self.alloc_bytes.max(rhs.alloc_bytes),
        }
    }
}

#[derive(Clone, Debug)]
struct FuncSummary {
    cost: Cost,
    self_frame_bytes: u64,
    stack_bytes: u64,
    stack_call_chain: Vec<FuncId>,
    block_counts: BTreeMap<BlockId, u64>,
    loops: Vec<LoopBoundReport>,
    alloc_sites: Vec<AllocBoundSite>,
}

fn overflow_diag(what: &str, span: Span, func_name: &str) -> MirDiagnostic {
    MirDiagnostic::error(
        "E_BOUND_OVERFLOW",
        format!("numeric overflow computing {what} in `{func_name}`"),
        span,
    )
    .with_func(func_name)
}

fn align_up_u64(val: u64, align: u64) -> Option<u64> {
    if align <= 1 {
        return Some(val);
    }
    let rem = val % align;
    if rem == 0 {
        Some(val)
    } else {
        val.checked_add(align - rem)
    }
}

fn find_call_cycle(module: &Module, root: FuncId) -> Option<Vec<FuncId>> {
    let mut state: BTreeMap<FuncId, u8> = BTreeMap::new();
    let mut path = vec![root];
    let root_fn = module.functions.get(root.index())?;
    let (direct, _) = callees_of(root_fn);
    state.insert(root, 1);
    let mut stack = vec![(root, direct, 0usize)];

    while let Some((fid, edges, next_idx)) = stack.last_mut() {
        if *next_idx >= edges.len() {
            let done = *fid;
            state.insert(done, 2);
            stack.pop();
            path.pop();
            continue;
        }
        let (callee, _) = edges[*next_idx];
        *next_idx += 1;
        match state.get(&callee).copied().unwrap_or(0) {
            1 => {
                let start = path.iter().position(|&id| id == callee).unwrap_or(0);
                let mut cycle = path[start..].to_vec();
                cycle.push(callee);
                return Some(cycle);
            }
            2 => {}
            _ => {
                let Some(f) = module.functions.get(callee.index()) else {
                    continue;
                };
                state.insert(callee, 1);
                path.push(callee);
                let (next_edges, _) = callees_of(f);
                stack.push((callee, next_edges, 0));
            }
        }
    }
    None
}

fn collect_reachable_topo(module: &Module, root: FuncId) -> Result<Vec<FuncId>, Vec<MirDiagnostic>> {
    let Some(root_fn) = module.functions.get(root.index()) else {
        return Err(vec![MirDiagnostic::error(
            "E_BOUND_MISSING_FUNCTION",
            format!("function id {} does not exist in module `{}`", root.0, module.name),
            Span::synthetic(),
        )]);
    };
    if let Some(cycle) = find_call_cycle(module, root) {
        let chain = cycle
            .iter()
            .map(|id| {
                module
                    .functions
                    .get(id.index())
                    .map_or("?", |f| f.name.as_str())
            })
            .collect::<Vec<_>>()
            .join(" -> ");
        return Err(vec![MirDiagnostic::error(
            "E_BOUND_RECURSION",
            format!("unbounded recursion reachable from `{}`: {chain}", root_fn.name),
            root_fn.span,
        )
        .with_func(&root_fn.name)]);
    }

    let mut visited = BTreeSet::new();
    let mut order = Vec::new();
    let mut stack = vec![(root, false)];
    let mut diags = Vec::new();

    while let Some((fid, expanded)) = stack.pop() {
        if expanded {
            order.push(fid);
            continue;
        }
        if !visited.insert(fid) {
            continue;
        }
        let Some(f) = module.functions.get(fid.index()) else {
            diags.push(MirDiagnostic::error(
                "E_BOUND_MISSING_FUNCTION",
                format!("called function id {} is missing from module `{}`", fid.0, module.name),
                root_fn.span,
            ));
            continue;
        };
        let (direct, indirect) = callees_of(f);
        for span in indirect {
            diags.push(
                MirDiagnostic::error(
                    "E_BOUND_INDIRECT_CALL",
                    format!("indirect call in `{}` has no static worst-case bound", f.name),
                    span,
                )
                .with_func(&f.name),
            );
        }
        if f.extern_c.is_some() {
            diags.push(
                MirDiagnostic::error(
                    "E_BOUND_UNKNOWN_CALL",
                    format!("foreign function `{}` has no static worst-case summary", f.name),
                    f.span,
                )
                .with_func(&f.name),
            );
        }
        if let Some(intr) = &f.intrinsic {
            match intr {
                MirIntrinsic::FAsinF32
                | MirIntrinsic::FAcosF32
                | MirIntrinsic::FAsinF64
                | MirIntrinsic::FAcosF64
                | MirIntrinsic::AtomicU64Load
                | MirIntrinsic::AtomicU64Store
                | MirIntrinsic::AtomicU64FetchAdd
                | MirIntrinsic::AtomicU64CompareExchange
                | MirIntrinsic::AtomicBoolLoad
                | MirIntrinsic::AtomicBoolStore
                | MirIntrinsic::AtomicBoolSwap
                | MirIntrinsic::SecretMarkBuf => {}
                MirIntrinsic::ExternCall { .. }
                | MirIntrinsic::TaskScopeRun { .. }
                | MirIntrinsic::TaskScopeNew
                | MirIntrinsic::TaskScopeSetLimit
                | MirIntrinsic::TaskScopeSetDeadline
                | MirIntrinsic::TaskScopeCancel
                | MirIntrinsic::TaskScopeStat
                | MirIntrinsic::TaskSpawn { .. }
                | MirIntrinsic::TaskScopeJoin
                | MirIntrinsic::ParForReduce { .. }
                | MirIntrinsic::LockNew { .. }
                | MirIntrinsic::LockAcquire
                | MirIntrinsic::LockRelease
                | MirIntrinsic::LockWith { .. }
                | MirIntrinsic::LockDrop
                | MirIntrinsic::ChanNew { .. }
                | MirIntrinsic::ChanNewRendezvous { .. }
                | MirIntrinsic::ChanSend { .. }
                | MirIntrinsic::ChanTrySendOwned { .. }
                | MirIntrinsic::ChanRecv { .. }
                | MirIntrinsic::ChanTryRecv { .. }
                | MirIntrinsic::ChanRecvState { .. }
                | MirIntrinsic::ChanRecvWait { .. }
                | MirIntrinsic::ChanSendWait { .. }
                | MirIntrinsic::ChanSelectWait
                | MirIntrinsic::ChanClose
                | MirIntrinsic::ChanStat
                | MirIntrinsic::ChanDrop
                | MirIntrinsic::NetWait { .. }
                | MirIntrinsic::SharedNew { .. }
                | MirIntrinsic::SharedClone { .. }
                | MirIntrinsic::SharedGet { .. }
                | MirIntrinsic::SharedRefCount { .. }
                | MirIntrinsic::SharedDrop { .. }
                | MirIntrinsic::WeakDowngrade { .. }
                | MirIntrinsic::WeakClone { .. }
                | MirIntrinsic::WeakUpgrade { .. }
                | MirIntrinsic::WeakStrongCount { .. }
                | MirIntrinsic::WeakWeakCount { .. }
                | MirIntrinsic::WeakDrop { .. }
                | MirIntrinsic::FatPtrMake { .. }
                | MirIntrinsic::FatPtrCall { .. }
                | MirIntrinsic::FatPtrDrop { .. }
                | MirIntrinsic::AtomicU64New
                | MirIntrinsic::AtomicU64Drop
                | MirIntrinsic::AtomicBoolNew
                | MirIntrinsic::AtomicBoolDrop => {
                    diags.push(
                        MirDiagnostic::error(
                            "E_BOUND_UNKNOWN_CALL",
                            format!("runtime intrinsic in `{}` has no static worst-case bound", f.name),
                            f.span,
                        )
                        .with_func(&f.name),
                    );
                }
            }
        }
        stack.push((fid, true));
        for (callee, _) in direct {
            if !visited.contains(&callee) {
                stack.push((callee, false));
            }
        }
    }

    if !diags.is_empty() {
        return Err(diags);
    }
    Ok(order)
}

fn self_frame_bytes(module: &Module, func: &Function, chip: &ChipModel) -> Result<u64, BoundDiag> {
    let mut bytes = 0u64;
    let mut max_align = chip.stack_align.max(1);
    for local in &func.locals {
        let Some((sz, al)) = type_size_align(module, &local.ty, chip.layout_rule) else {
            return Err(Box::new(
                MirDiagnostic::error(
                    "E_BOUND_INVALID_TYPE",
                    format!("local `{}` in `{}` has unsized or recursive layout", local.name, func.name),
                    local.span,
                )
                .with_func(&func.name),
            ));
        };
        let al = u64::from(al).max(1);
        bytes = align_up_u64(bytes, al)
            .and_then(|b| b.checked_add(u64::from(sz)))
            .ok_or_else(|| Box::new(overflow_diag("stack frame bytes", local.span, &func.name)))?;
        max_align = max_align.max(al);
    }
    let has_calls = func.blocks.iter().any(|b| {
        matches!(b.terminator, Terminator::Call { .. })
            || b.stmts.iter().any(|s| {
                matches!(
                    s,
                    Statement::TableRetainMut { .. }
                        | Statement::ColumnsRetainMut { .. }
                        | Statement::ColumnsWithAt { .. }
                        | Statement::TablePairMut { .. }
                        | Statement::TableForEachPairMut { .. }
                )
            })
    });
    if has_calls {
        bytes = bytes
            .checked_add(chip.frame_header_bytes)
            .ok_or_else(|| Box::new(overflow_diag("stack frame header", func.span, &func.name)))?;
    }
    align_up_u64(bytes, max_align)
        .ok_or_else(|| Box::new(overflow_diag("stack frame alignment", func.span, &func.name)))
}

fn binop_cycles(op: BinOp, chip: &ChipModel) -> u64 {
    let c = &chip.op_costs;
    match op {
        BinOp::CheckedAdd | BinOp::CheckedSub => c.alu + c.trap_check,
        BinOp::CheckedMul => c.mul + c.trap_check,
        BinOp::CheckedDiv | BinOp::CheckedRem => c.div_rem + c.trap_check,
        BinOp::WrapAdd | BinOp::WrapSub | BinOp::SatAdd | BinOp::SatSub => c.alu,
        BinOp::WrapMul | BinOp::SatMul => c.mul,
        BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::And | BinOp::Or => c.alu,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => c.alu,
        BinOp::Shl | BinOp::Shr => c.shift + c.trap_check,
        BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FMin | BinOp::FMax => c.float_basic,
        BinOp::FDiv => c.float_div_sqrt,
        BinOp::FRem | BinOp::FPow | BinOp::FAtan2 => c.float_math,
        BinOp::VecAdd | BinOp::VecSub | BinOp::VecMul | BinOp::VecScale => c.vec_scalar_op * 4,
        BinOp::VecDiv => c.float_div_sqrt * 4,
        BinOp::VecDot => (c.float_basic * 2) * 4,
        BinOp::VecCross => c.float_basic * 9,
        BinOp::MatVecMul => c.float_basic * 28,
        BinOp::MatMul => c.float_basic * 112,
    }
}

fn unop_cycles(op: UnOp, chip: &ChipModel) -> u64 {
    let c = &chip.op_costs;
    match op {
        UnOp::CheckedNeg => c.alu + c.trap_check,
        UnOp::WrapNeg | UnOp::Not | UnOp::BitNot => c.alu,
        UnOp::CountOnes | UnOp::LeadingZeros | UnOp::TrailingZeros => c.bit_count,
        UnOp::FNeg | UnOp::FAbs | UnOp::FFloor | UnOp::FCeil | UnOp::FRound => c.float_basic,
        UnOp::FSqrt => c.float_div_sqrt,
        UnOp::FExp | UnOp::FLog | UnOp::FLog2 | UnOp::FTan | UnOp::FSin | UnOp::FCos => c.float_math,
        UnOp::VecNeg => c.vec_scalar_op * 4,
        UnOp::VecLen => c.float_basic * 7 + c.float_div_sqrt,
        UnOp::VecNormalize => c.float_basic * 7 + c.float_div_sqrt * 2 + c.vec_scalar_op * 4,
    }
}

fn intrinsic_cycles(intr: &MirIntrinsic, chip: &ChipModel) -> u64 {
    let c = &chip.op_costs;
    match intr {
        MirIntrinsic::FAsinF32
        | MirIntrinsic::FAcosF32
        | MirIntrinsic::FAsinF64
        | MirIntrinsic::FAcosF64 => c.float_math,
        MirIntrinsic::AtomicU64Load
        | MirIntrinsic::AtomicU64Store
        | MirIntrinsic::AtomicBoolLoad
        | MirIntrinsic::AtomicBoolStore
        | MirIntrinsic::AtomicU64FetchAdd
        | MirIntrinsic::AtomicU64CompareExchange
        | MirIntrinsic::AtomicBoolSwap => c.mem_load + c.mem_store + c.alu,
        MirIntrinsic::SecretMarkBuf => c.alu,
        _ => c.table_op,
    }
}

fn elem_alloc_bytes(
    module: &Module,
    ty: &Type,
    count: u64,
    chip: &ChipModel,
    span: Span,
    func_name: &str,
) -> Result<u64, BoundDiag> {
    let Some((sz, al)) = type_size_align(module, ty, chip.layout_rule) else {
        return Err(Box::new(
            MirDiagnostic::error(
                "E_BOUND_INVALID_TYPE",
                format!("allocation element type in `{func_name}` has unknown layout"),
                span,
            )
            .with_func(func_name),
        ));
    };
    let stride = align_up_u64(u64::from(sz), u64::from(al))
        .ok_or_else(|| Box::new(overflow_diag("element stride", span, func_name)))?;
    stride
        .checked_mul(count)
        .ok_or_else(|| Box::new(overflow_diag("allocation byte count", span, func_name)))
}

fn constant_nonneg_u64(op: &Operand) -> Option<u64> {
    let v = const_int(op)?;
    u64::try_from(v).ok()
}

fn table_alloc_bytes(
    module: &Module,
    table_id: crate::types::TableId,
    capacity: u64,
    chip: &ChipModel,
    span: Span,
    func_name: &str,
) -> Result<u64, BoundDiag> {
    if capacity == 0 {
        return Ok(0);
    }
    let Some(tdef) = module.tables.get(table_id.index()) else {
        return Err(Box::new(overflow_diag("missing table def", span, func_name)));
    };
    let Some(tt) = module.table_types.get(tdef.elem_type.index()) else {
        return Err(Box::new(overflow_diag("missing table type def", span, func_name)));
    };
    let row_bytes = elem_alloc_bytes(module, &tt.elem_ty, capacity, chip, span, func_name)?;
    if tt.buffer.is_some() {
        return Ok(row_bytes);
    }
    // Generational table slot (12 B) + free list (4 B) + dense-to-slot (4 B) = 20 B/slot.
    let meta = capacity
        .checked_mul(20)
        .ok_or_else(|| Box::new(overflow_diag("table metadata bytes", span, func_name)))?;
    row_bytes
        .checked_add(meta)
        .ok_or_else(|| Box::new(overflow_diag("table allocation bytes", span, func_name)))
}

fn stmt_cost_and_alloc(
    module: &Module,
    func: &Function,
    stmt: &Statement,
    chip: &ChipModel,
    effective_policy: AllocPolicy,
    diags: &mut Vec<MirDiagnostic>,
    raw_alloc_sites: &mut Vec<(&'static str, u64, Span)>,
) -> Cost {
    let c = &chip.op_costs;
    let mut cycles = c.alu;
    let mut alloc_bytes = 0u64;
    let record_alloc = |diags: &mut Vec<MirDiagnostic>,
                        alloc_bytes: &mut u64,
                        raw_alloc_sites: &mut Vec<(&'static str, u64, Span)>,
                        kind: &'static str,
                        known_bytes: Result<Option<u64>, BoundDiag>,
                        span: Span| {
        if effective_policy == AllocPolicy::ForbidAll {
            diags.push(
                MirDiagnostic::error(
                    "E_BOUND_ALLOCATION",
                    format!("allocation `{kind}` forbidden in `{}` under no-alloc policy", func.name),
                    span,
                )
                .with_func(&func.name),
            );
            return;
        }
        match known_bytes {
            Ok(Some(b)) => {
                if let Some(next) = alloc_bytes.checked_add(b) {
                    *alloc_bytes = next;
                    if b > 0 {
                        raw_alloc_sites.push((kind, b, span));
                    }
                } else {
                    diags.push(overflow_diag("block allocation bytes", span, &func.name));
                }
            }
            Ok(None) => {
                diags.push(
                    MirDiagnostic::error(
                        "E_BOUND_UNBOUNDED_ALLOC",
                        format!("dynamic or unbounded allocation `{kind}` in `{}` cannot be statically bounded", func.name),
                        span,
                    )
                    .with_func(&func.name),
                );
            }
            Err(d) => diags.push(*d),
        }
    };

    match stmt {
        Statement::Assign { rvalue, span, .. } => match rvalue {
            Rvalue::Use(_) | Rvalue::Borrow { .. } | Rvalue::EnumTag(_) | Rvalue::HandleParts(_) => {
                cycles = c.move_op;
            }
            Rvalue::BinaryOp { op, .. } => cycles = binop_cycles(*op, chip),
            Rvalue::UnaryOp { op, .. } => cycles = unop_cycles(*op, chip),
            Rvalue::Cast { .. } => cycles = c.cast,
            Rvalue::Aggregate { operands, .. } => {
                cycles = c.move_op.saturating_mul(operands.len().max(1) as u64);
            }
            Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) | Rvalue::Len(_) => {
                cycles = c.mem_load;
            }
            Rvalue::Subslice { .. } | Rvalue::SliceOffset { .. } => {
                cycles = c.alu + c.trap_check;
            }
            Rvalue::TableLen { .. }
            | Rvalue::BufferView { .. }
            | Rvalue::FreezeBuffer { .. }
            | Rvalue::ColumnsLen { .. }
            | Rvalue::ColumnsCap { .. }
            | Rvalue::ColumnsProject { .. }
            | Rvalue::ColumnsViewLen { .. }
            | Rvalue::ColumnsViewField { .. } => cycles = c.mem_load,
            Rvalue::TableContains { .. }
            | Rvalue::TableGet { .. }
            | Rvalue::TableGetMut { .. }
            | Rvalue::TableGetAt { .. }
            | Rvalue::TableHandleAt { .. }
            | Rvalue::ColumnsGetAt { .. } => cycles = c.mem_load + c.alu + c.trap_check,
            Rvalue::TableTryInsert { .. } | Rvalue::ColumnsTryPush { .. } => {
                cycles = c.table_op;
            }
            Rvalue::Alloc { ty, count } => {
                cycles = c.table_op;
                let known = match constant_nonneg_u64(count) {
                    Some(k) => elem_alloc_bytes(module, ty, k, chip, *span, &func.name).map(Some),
                    None => Ok(None),
                };
                record_alloc(diags, &mut alloc_bytes, raw_alloc_sites, "Alloc", known, *span);
            }
            Rvalue::TableNew { table_id, capacity } => {
                cycles = c.table_op;
                if table_new_may_allocate(module, *table_id, capacity) {
                    let known = match constant_nonneg_u64(capacity) {
                        Some(k) => table_alloc_bytes(module, *table_id, k, chip, *span, &func.name).map(Some),
                        None => Ok(None),
                    };
                    record_alloc(diags, &mut alloc_bytes, raw_alloc_sites, "TableNew", known, *span);
                }
            }
            Rvalue::ColumnsNew { elem_type, capacity } => {
                cycles = c.table_op;
                let known = match constant_nonneg_u64(capacity) {
                    Some(k) => match module.table_types.get(elem_type.index()) {
                        Some(tt) => elem_alloc_bytes(module, &tt.elem_ty, k, chip, *span, &func.name).map(Some),
                        None => Ok(None),
                    },
                    None => Ok(None),
                };
                record_alloc(diags, &mut alloc_bytes, raw_alloc_sites, "ColumnsNew", known, *span);
            }
            Rvalue::TableInsert { .. } => {
                cycles = c.table_op;
                record_alloc(diags, &mut alloc_bytes, raw_alloc_sites, "TableInsert", Ok(None), *span);
            }
            Rvalue::TableIntoColumns { .. } => {
                cycles = c.table_op;
            }
            Rvalue::ColumnsIntoTable { .. } => {
                cycles = c.table_op;
                record_alloc(diags, &mut alloc_bytes, raw_alloc_sites, "ColumnsIntoTable", Ok(None), *span);
            }
        },
        Statement::WriteGlobal { .. } => cycles = c.mem_store,
        Statement::TableReserve { span, .. } => {
            cycles = c.table_op;
            record_alloc(diags, &mut alloc_bytes, raw_alloc_sites, "TableReserve", Ok(None), *span);
        }
        Statement::ColumnsReserve { span, .. } => {
            cycles = c.table_op;
            record_alloc(diags, &mut alloc_bytes, raw_alloc_sites, "ColumnsReserve", Ok(None), *span);
        }
        Statement::ColumnsPush { span, .. } => {
            cycles = c.table_op;
            record_alloc(diags, &mut alloc_bytes, raw_alloc_sites, "ColumnsPush", Ok(None), *span);
        }
        Statement::TableSet { .. }
        | Statement::TableSetAt { .. }
        | Statement::ColumnsSetAt { .. } => cycles = c.mem_store + c.alu + c.trap_check,
        Statement::TableRemove { .. }
        | Statement::TableSwapRemove { .. }
        | Statement::TableTake { .. }
        | Statement::ColumnsClear { .. }
        | Statement::ColumnsPop { .. }
        | Statement::ColumnsRemove { .. }
        | Statement::ColumnsSwapRemove { .. } => cycles = c.table_op,
        Statement::TableRetainMut { span, .. }
        | Statement::ColumnsRetainMut { span, .. }
        | Statement::TableForEachPairMut { span, .. }
        | Statement::ColumnsWithAt { span, .. }
        | Statement::TablePairMut { span, .. } => {
            diags.push(
                MirDiagnostic::error(
                    "E_BOUND_UNKNOWN_CALL",
                    format!("collection callback operation in `{}` has no static iteration bound", func.name),
                    *span,
                )
                .with_func(&func.name),
            );
        }
        Statement::CapabilityCall { cap, method, span, .. } => {
            diags.push(
                MirDiagnostic::error(
                    "E_BOUND_UNKNOWN_CALL",
                    format!("capability call `{cap}.{method}` in `{}` has no static worst-case bound", func.name),
                    *span,
                )
                .with_func(&func.name),
            );
        }
        Statement::Print { span, .. } => {
            if effective_policy == AllocPolicy::ForbidAll {
                diags.push(
                    MirDiagnostic::error(
                        "E_BOUND_ALLOCATION",
                        format!("I/O `Print` forbidden in `{}` under no-alloc policy", func.name),
                        *span,
                    )
                    .with_func(&func.name),
                );
            } else {
                diags.push(
                    MirDiagnostic::error(
                        "E_BOUND_UNKNOWN_CALL",
                        format!("I/O `Print` in `{}` has no static worst-case time bound", func.name),
                        *span,
                    )
                    .with_func(&func.name),
                );
            }
        }
        Statement::Swap { .. } => cycles = c.mem_load + c.mem_store * 2,
        Statement::Drop { .. } => cycles = c.alu,
        Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {
            cycles = 0;
        }
        Statement::Assert { .. } => cycles = c.trap_check,
    }

    Cost {
        steps: 1,
        cycles,
        alloc_bytes,
    }
}

struct LoopDagResult {
    iter_cost: Cost,
    exit_cost: Option<Cost>,
    back_blocks: BTreeSet<usize>,
    exit_blocks: BTreeSet<usize>,
}

struct DagCtx<'a> {
    func: &'a Function,
    idx_of: &'a BTreeMap<BlockId, usize>,
    forest: &'a LoopForest,
    block_local_cost: &'a [Cost],
    term_edge_cost: &'a dyn Fn(usize, Option<usize>) -> Cost,
    child_summaries: &'a BTreeMap<usize, (Cost, Option<Cost>, ResolvedLoopBound)>,
}

fn solve_dag_region(
    ctx: &DagCtx<'_>,
    loop_idx: Option<usize>,
    entry: usize,
) -> Result<LoopDagResult, BoundDiag> {
    let func = ctx.func;
    let idx_of = ctx.idx_of;
    let forest = ctx.forest;
    let block_local_cost = ctx.block_local_cost;
    let term_edge_cost = ctx.term_edge_cost;
    let child_summaries = ctx.child_summaries;
    let region_blocks: BTreeSet<usize> = match loop_idx {
        Some(li) => forest.loops[li].blocks.clone(),
        None => forest
            .reachable
            .iter()
            .enumerate()
            .filter_map(|(i, &r)| r.then_some(i))
            .collect(),
    };
    let children: BTreeMap<usize, usize> = match loop_idx {
        Some(li) => forest.loops[li]
            .children
            .iter()
            .map(|&ci| (forest.loops[ci].header, ci))
            .collect(),
        None => forest
            .loops
            .iter()
            .enumerate()
            .filter(|(_, lp)| lp.parent.is_none())
            .map(|(ci, lp)| (lp.header, ci))
            .collect(),
    };

    // Nodes visible inside this DAG level (collapse each direct child loop to its header supernode).
    let mut nodes: BTreeSet<usize> = BTreeSet::new();
    for &b in &region_blocks {
        let inside_child = children
            .values()
            .any(|&ci| b != forest.loops[ci].header && forest.loops[ci].blocks.contains(&b));
        if !inside_child {
            nodes.insert(b);
        }
    }

    // Collect DAG edges staying inside `nodes` (excluding back-edges of `loop_idx`).
    let mut dag_succs: BTreeMap<usize, Vec<(usize, Cost)>> = BTreeMap::new();
    let mut exit_cost_from: BTreeMap<usize, Cost> = BTreeMap::new();
    let mut iter_cost_from: BTreeMap<usize, Cost> = BTreeMap::new();
    let mut in_deg: BTreeMap<usize, usize> = nodes.iter().map(|&u| (u, 0usize)).collect();

    let push_max = |map: &mut BTreeMap<usize, Cost>, key: usize, val: Cost| {
        map.entry(key)
            .and_modify(|cur| *cur = cur.max_components(val))
            .or_insert(val);
    };

    for &u in &nodes {
        let mut edges_out: Vec<(usize, Cost)> = Vec::new();
        if let Some(&ci) = children.get(&u) {
            let child_lp = &forest.loops[ci];
            let (c_iter, c_exit, ref c_bound) = child_summaries[&ci];
            // A triangular child loop executes `T` body iterations TOTAL across all outer
            // iterations, so its per-outer-entry DAG cost is just `c_exit`; `T * c_iter` is
            // added once to the enclosing loop summary below.
            let super_cost = if c_bound.triangular_total_back_edges.is_some() {
                c_exit.unwrap_or_default()
            } else {
                let iter_total = c_iter.checked_mul(
                    c_bound.max_back_edges,
                    func.blocks[child_lp.header].terminator.span(),
                    &func.name,
                )?;
                c_exit.unwrap_or_default().checked_add(
                    iter_total,
                    func.blocks[child_lp.header].terminator.span(),
                    &func.name,
                )?
            };
            // Gather all distinct exit targets leaving `child_lp`.
            let mut child_targets = BTreeSet::new();
            let mut child_leaves_fn = false;
            for &cb in &child_lp.blocks {
                let bb = &func.blocks[cb];
                let succs = bb.terminator.successors();
                if succs.is_empty() {
                    child_leaves_fn = true;
                }
                for s in succs {
                    if let Some(&si) = idx_of.get(&s) {
                        if !child_lp.blocks.contains(&si) {
                            child_targets.insert(si);
                        }
                    }
                }
            }
            if child_leaves_fn {
                push_max(&mut exit_cost_from, u, super_cost);
            }
            for target in child_targets {
                if Some(target) == loop_idx.map(|li| forest.loops[li].header) {
                    push_max(&mut iter_cost_from, u, super_cost);
                } else if nodes.contains(&target) {
                    edges_out.push((target, super_cost));
                } else {
                    push_max(&mut exit_cost_from, u, super_cost);
                }
            }
        } else {
            let bb = &func.blocks[u];
            let succs = bb.terminator.successors();
            let self_cost = block_local_cost[u];
            if succs.is_empty() {
                let c = self_cost.checked_add(term_edge_cost(u, None), bb.terminator.span(), &func.name)?;
                push_max(&mut exit_cost_from, u, c);
            } else {
                for s in succs {
                    let Some(&si) = idx_of.get(&s) else { continue };
                    let edge = term_edge_cost(u, Some(si));
                    let total = self_cost.checked_add(edge, bb.terminator.span(), &func.name)?;
                    if loop_idx.is_some_and(|li| forest.loops[li].header == si && forest.back_edge_set.contains(&(u, si))) {
                        push_max(&mut iter_cost_from, u, total);
                    } else if nodes.contains(&si) {
                        edges_out.push((si, total));
                    } else {
                        push_max(&mut exit_cost_from, u, total);
                    }
                }
            }
        }
        for &(v, _) in &edges_out {
            *in_deg.entry(v).or_insert(0) += 1;
        }
        dag_succs.insert(u, edges_out);
    }

    // Forward DP from `entry` over topological order of `nodes`.
    let mut queue: Vec<usize> = in_deg
        .iter()
        .filter_map(|(&u, &d)| (d == 0).then_some(u))
        .collect();
    let mut best_to: BTreeMap<usize, Cost> = BTreeMap::new();
    best_to.insert(entry, Cost::default());
    let mut topo = Vec::with_capacity(nodes.len());
    while let Some(u) = queue.pop() {
        topo.push(u);
        if let Some(edges) = dag_succs.get(&u) {
            let cur = best_to.get(&u).copied();
            for &(v, w) in edges {
                if let Some(base) = cur {
                    let next = base.checked_add(w, func.blocks[u].terminator.span(), &func.name)?;
                    push_max(&mut best_to, v, next);
                }
                if let Some(d) = in_deg.get_mut(&v) {
                    *d -= 1;
                    if *d == 0 {
                        queue.push(v);
                    }
                }
            }
        }
    }

    let mut iter_cost = Cost::default();
    let mut exit_cost: Option<Cost> = None;
    let mut back_blocks = BTreeSet::new();
    let mut exit_blocks = BTreeSet::new();

    for &u in &topo {
        let Some(&base) = best_to.get(&u) else { continue };
        if let Some(&tail_w) = iter_cost_from.get(&u) {
            let total = base.checked_add(tail_w, func.blocks[u].terminator.span(), &func.name)?;
            iter_cost = iter_cost.max_components(total);
            back_blocks.insert(u);
        }
        if let Some(&ex_w) = exit_cost_from.get(&u) {
            let total = base.checked_add(ex_w, func.blocks[u].terminator.span(), &func.name)?;
            exit_cost = Some(match exit_cost {
                None => total,
                Some(cur) => cur.max_components(total),
            });
            exit_blocks.insert(u);
        }
    }

    // Reverse reachability to know which nodes can reach a back-edge vs an exit edge.
    let mut rev_preds: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (&u, edges) in &dag_succs {
        for &(v, _) in edges {
            rev_preds.entry(v).or_default().push(u);
        }
    }
    let propagate_rev = |mut seed: BTreeSet<usize>| -> BTreeSet<usize> {
        let mut stack: Vec<usize> = seed.iter().copied().collect();
        while let Some(v) = stack.pop() {
            if let Some(ps) = rev_preds.get(&v) {
                for &p in ps {
                    if best_to.contains_key(&p) && seed.insert(p) {
                        stack.push(p);
                    }
                }
            }
        }
        seed
    };

    let back_blocks = propagate_rev(back_blocks);
    let exit_blocks = propagate_rev(exit_blocks);

    Ok(LoopDagResult {
        iter_cost,
        exit_cost,
        back_blocks,
        exit_blocks,
    })
}

fn analyze_single_function(
    module: &Module,
    func: &Function,
    config: &BoundConfig,
    effective_policy: AllocPolicy,
    summaries: &BTreeMap<FuncId, FuncSummary>,
) -> Result<FuncSummary, Vec<MirDiagnostic>> {
    let chip = &config.chip;

    let n = func.blocks.len();
    if n == 0 {
        let frame = self_frame_bytes(module, func, chip).map_err(|d| vec![*d])?;
        return Ok(FuncSummary {
            cost: Cost {
                steps: 0,
                cycles: chip.op_costs.fn_prologue_epilogue,
                alloc_bytes: 0,
            },
            self_frame_bytes: frame,
            stack_bytes: frame,
            stack_call_chain: vec![func.id],
            block_counts: BTreeMap::new(),
            loops: Vec::new(),
            alloc_sites: Vec::new(),
        });
    }

    let idx_of: BTreeMap<BlockId, usize> = func
        .blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.id, i))
        .collect();
    let Some(&entry_idx) = idx_of.get(&func.entry_block) else {
        return Err(vec![MirDiagnostic::error(
            "E_BOUND_INVALID_CFG",
            format!("entry block {} missing in `{}`", func.entry_block.0, func.name),
            func.span,
        )
        .with_func(&func.name)]);
    };

    let succs: Vec<Vec<usize>> = func
        .blocks
        .iter()
        .map(|b| {
            b.terminator
                .successors()
                .into_iter()
                .filter_map(|id| idx_of.get(&id).copied())
                .collect()
        })
        .collect();

    let forest = find_natural_loops(entry_idx, &succs).map_err(|cycle| {
        let names = cycle
            .nodes
            .iter()
            .map(|&i| format!("bb{}", func.blocks[i].id.0))
            .collect::<Vec<_>>()
            .join(" -> ");
        vec![MirDiagnostic::error(
            "E_BOUND_IRREDUCIBLE_LOOP",
            format!("irreducible loop cycle in `{}`: {names}", func.name),
            func.span,
        )
        .with_func(&func.name)]
    })?;

    let resolved_loops = resolve_mir_loop_bounds(
        func,
        &idx_of,
        &succs,
        &forest,
        &config.loop_bounds,
        &config.param_bounds,
    )?;

    let mut diags = Vec::new();
    let mut block_local_cost = vec![Cost::default(); n];
    let mut block_raw_allocs: Vec<Vec<(&'static str, u64, Span)>> = vec![Vec::new(); n];
    let mut max_callee_stack = 0u64;
    let mut max_callee_chain: Vec<FuncId> = Vec::new();

    for (bi, bb) in func.blocks.iter().enumerate() {
        if !forest.reachable[bi] {
            continue;
        }
        let mut bc = Cost::default();
        for stmt in &bb.stmts {
            let sc = stmt_cost_and_alloc(
                module,
                func,
                stmt,
                chip,
                effective_policy,
                &mut diags,
                &mut block_raw_allocs[bi],
            );
            match bc.checked_add(sc, stmt.span(), &func.name) {
                Ok(next) => bc = next,
                Err(d) => diags.push(*d),
            }
        }
        // Account terminator self step + callee summary for Call terminators.
        let mut term_cost = Cost {
            steps: 1,
            cycles: 0,
            alloc_bytes: 0,
        };
        if let Terminator::Call { callee, span, .. } = &bb.terminator {
            if let Operand::FuncRef(fid) = callee {
                if let Some(csum) = summaries.get(fid) {
                    term_cost = match term_cost.checked_add(csum.cost, *span, &func.name) {
                        Ok(next) => Cost {
                            cycles: next.cycles.saturating_add(chip.op_costs.call_overhead),
                            ..next
                        },
                        Err(d) => {
                            diags.push(*d);
                            term_cost
                        }
                    };
                    if csum.stack_bytes > max_callee_stack {
                        max_callee_stack = csum.stack_bytes;
                        max_callee_chain = csum.stack_call_chain.clone();
                    }
                }
            }
            if let Some(cleanups) = func.call_cleanup.get(&bb.id) {
                for &(_, drop_fid) in cleanups {
                    if let Some(dsum) = summaries.get(&drop_fid) {
                        if dsum.stack_bytes > max_callee_stack {
                            max_callee_stack = dsum.stack_bytes;
                            max_callee_chain = dsum.stack_call_chain.clone();
                        }
                    }
                }
            }
        }
        match bc.checked_add(term_cost, bb.terminator.span(), &func.name) {
            Ok(next) => block_local_cost[bi] = next,
            Err(d) => diags.push(*d),
        }
    }

    if !diags.is_empty() {
        return Err(diags);
    }

    let term_edge_cost = |u: usize, target: Option<usize>| -> Cost {
        let cycles = match (&func.blocks[u].terminator, target) {
            (Terminator::Goto(_), Some(_)) => chip.op_costs.branch_taken,
            (Terminator::Branch { then_block, .. }, Some(t)) => {
                if idx_of.get(then_block) == Some(&t) {
                    chip.op_costs.branch_taken
                } else {
                    chip.op_costs.branch_not_taken
                }
            }
            (Terminator::SwitchInt { .. }, Some(_)) => chip.op_costs.alu + chip.op_costs.branch_taken,
            (Terminator::Call { .. }, Some(_)) => 0,
            (Terminator::Return { .. }, None) => 0,
            (Terminator::Trap { .. } | Terminator::Unreachable { .. }, None) => chip.op_costs.trap_check,
            _ => 0,
        };
        Cost { steps: 0, cycles, alloc_bytes: 0 }
    };

    // Solve nested loops bottom-up (innermost before enclosing parents).
    let mut child_summaries: BTreeMap<usize, (Cost, Option<Cost>, ResolvedLoopBound)> = BTreeMap::new();
    let mut loop_dag_results: BTreeMap<usize, LoopDagResult> = BTreeMap::new();

    for &li in &forest.innermost_order {
        let lp = &forest.loops[li];
        let ctx = DagCtx {
            func,
            idx_of: &idx_of,
            forest: &forest,
            block_local_cost: &block_local_cost,
            term_edge_cost: &term_edge_cost,
            child_summaries: &child_summaries,
        };
        let mut res = solve_dag_region(&ctx, Some(li), lp.header).map_err(|d| vec![*d])?;

        let Some(mut exit_cost) = res.exit_cost else {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_UNBOUNDED_LOOP",
                format!("loop at block {} in `{}` has no reachable exit, return, or trap", func.blocks[lp.header].id.0, func.name),
                func.blocks[lp.header].terminator.span(),
            )
            .with_func(&func.name)]);
        };

        // Add any direct triangular child loop's total body cost (`T * child_iter`) once per
        // entry to this enclosing loop so grandparent loops scale it accurately.
        for &ci in &lp.children {
            let (c_iter, _, ref c_bound) = child_summaries[&ci];
            if let Some(tri_total) = c_bound.triangular_total_back_edges {
                let extra = c_iter
                    .checked_mul(tri_total, func.blocks[forest.loops[ci].header].terminator.span(), &func.name)
                    .map_err(|d| vec![*d])?;
                exit_cost = exit_cost
                    .checked_add(extra, func.blocks[lp.header].terminator.span(), &func.name)
                    .map_err(|d| vec![*d])?;
            }
        }
        res.exit_cost = Some(exit_cost);
        child_summaries.insert(li, (res.iter_cost, res.exit_cost, resolved_loops[li].clone()));
        loop_dag_results.insert(li, res);
    }

    let root_ctx = DagCtx {
        func,
        idx_of: &idx_of,
        forest: &forest,
        block_local_cost: &block_local_cost,
        term_edge_cost: &term_edge_cost,
        child_summaries: &child_summaries,
    };
    let root_dag = solve_dag_region(&root_ctx, None, entry_idx).map_err(|d| vec![*d])?;

    let mut total_cost = root_dag.exit_cost.unwrap_or_default();
    let intr_cycles = func
        .intrinsic
        .as_ref()
        .map_or(0, |intr| intrinsic_cycles(intr, chip));
    total_cost.cycles = total_cost
        .cycles
        .checked_add(chip.op_costs.fn_prologue_epilogue)
        .and_then(|c| c.checked_add(intr_cycles))
        .ok_or_else(|| vec![overflow_diag("function cycles", func.span, &func.name)])?;

    // Derive conservative per-block execution upper bounds top-down across the loop tree.
    let mut block_counts_idx = vec![0u64; n];
    for (bi, &reach) in forest.reachable.iter().enumerate() {
        if reach {
            block_counts_idx[bi] = 1;
        }
    }
    let mut outer_order: Vec<usize> = (0..forest.loops.len()).collect();
    outer_order.sort_by_key(|&i| (std::cmp::Reverse(forest.loops[i].blocks.len()), forest.loops[i].header));
    for li in outer_order {
        let lp = &forest.loops[li];
        let rb = &resolved_loops[li];
        let dag = &loop_dag_results[&li];
        let entry_count = if lp.parent.is_some() {
            block_counts_idx[lp.header].max(1)
        } else {
            1
        };
        let total_back = rb
            .triangular_total_back_edges
            .unwrap_or_else(|| entry_count.saturating_mul(rb.max_back_edges));
        for &bi in &lp.blocks {
            let in_back = dag.back_blocks.contains(&bi);
            let in_exit = dag.exit_blocks.contains(&bi);
            let count = if in_back && in_exit {
                total_back.saturating_add(entry_count)
            } else if in_back {
                total_back
            } else if in_exit {
                entry_count
            } else {
                // Inside a child loop: scaled by its own pass below when `outer_order` reaches it.
                total_back.saturating_add(entry_count)
            };
            block_counts_idx[bi] = count;
        }
    }

    let block_counts: BTreeMap<BlockId, u64> = func
        .blocks
        .iter()
        .enumerate()
        .filter(|(i, _)| forest.reachable[*i])
        .map(|(i, b)| (b.id, block_counts_idx[i]))
        .collect();

    // Collect worst-case allocation sites (own + callees multiplied by enclosing call-block bound).
    let mut alloc_sites = Vec::new();
    for (bi, raw) in block_raw_allocs.iter().enumerate() {
        let execs = block_counts_idx[bi];
        for &(kind, bytes_per_exec, span) in raw {
            let total_bytes = bytes_per_exec
                .checked_mul(execs)
                .ok_or_else(|| vec![overflow_diag("allocation site total bytes", span, &func.name)])?;
            alloc_sites.push(AllocBoundSite {
                func: func.id,
                kind,
                bytes_per_exec,
                max_executions: execs,
                total_bytes,
                span,
            });
        }
    }
    for (bi, bb) in func.blocks.iter().enumerate() {
        if !forest.reachable[bi] {
            continue;
        }
        if let Terminator::Call { callee: Operand::FuncRef(fid), .. } = &bb.terminator {
            if let Some(csum) = summaries.get(fid) {
                let mult = block_counts_idx[bi];
                for site in &csum.alloc_sites {
                    let max_executions = site.max_executions.saturating_mul(mult);
                    let total_bytes = site.total_bytes.saturating_mul(mult);
                    alloc_sites.push(AllocBoundSite {
                        func: site.func,
                        kind: site.kind,
                        bytes_per_exec: site.bytes_per_exec,
                        max_executions,
                        total_bytes,
                        span: site.span,
                    });
                }
            }
        }
    }

    let frame = self_frame_bytes(module, func, chip).map_err(|d| vec![*d])?;
    let stack_bytes = frame
        .checked_add(max_callee_stack)
        .ok_or_else(|| vec![overflow_diag("call-chain stack bytes", func.span, &func.name)])?;
    let mut stack_call_chain = vec![func.id];
    stack_call_chain.extend(max_callee_chain);

    let loops = resolved_loops
        .into_iter()
        .map(|r| LoopBoundReport {
            header: r.header,
            parent_header: r.parent_header,
            max_back_edges: r.max_back_edges,
            triangular_total_back_edges: r.triangular_total_back_edges,
            origin: r.origin,
        })
        .collect();

    Ok(FuncSummary {
        cost: total_cost,
        self_frame_bytes: frame,
        stack_bytes,
        stack_call_chain,
        block_counts,
        loops,
        alloc_sites,
    })
}

/// Analyze worst-case stack, heap allocation, MIR steps, and chip timing for `root`.
pub fn analyze_function(
    module: &Module,
    root: FuncId,
    config: &BoundConfig,
) -> Result<BoundReport, Vec<MirDiagnostic>> {
    let topo = collect_reachable_topo(module, root)?;
    let root_fn = &module.functions[root.index()];
    let effective_policy = if root_fn.is_no_alloc
        || root_fn.is_real_time
        || root_fn.gpu_stage.is_some()
    {
        AllocPolicy::ForbidAll
    } else {
        config.alloc_policy
    };
    let mut summaries: BTreeMap<FuncId, FuncSummary> = BTreeMap::new();
    for fid in topo {
        let func = &module.functions[fid.index()];
        let sum = analyze_single_function(module, func, config, effective_policy, &summaries)?;
        summaries.insert(fid, sum);
    }
    let root_sum = summaries.remove(&root).expect("root summarized");
    let stack_bytes = if config.include_interrupt_frame {
        root_sum
            .stack_bytes
            .checked_add(config.chip.interrupt_frame_bytes)
            .ok_or_else(|| vec![overflow_diag("interrupt stack frame", root_fn.span, &root_fn.name)])?
    } else {
        root_sum.stack_bytes
    };
    let chip_time_ns = config
        .chip
        .cycles_to_ns(root_sum.cost.cycles)
        .ok_or_else(|| vec![overflow_diag("nanosecond conversion", root_fn.span, &root_fn.name)])?;

    let mut diags = Vec::new();
    if let Some(lim) = config.stack_limit_bytes {
        if stack_bytes > lim {
            diags.push(
                MirDiagnostic::error(
                    "E_BOUND_LIMIT_EXCEEDED",
                    format!("worst-case stack {stack_bytes} B exceeds limit {lim} B in `{}`", root_fn.name),
                    root_fn.span,
                )
                .with_func(&root_fn.name),
            );
        }
    }
    if let Some(lim) = config.alloc_limit_bytes {
        if root_sum.cost.alloc_bytes > lim {
            diags.push(
                MirDiagnostic::error(
                    "E_BOUND_LIMIT_EXCEEDED",
                    format!("worst-case allocation {} B exceeds limit {lim} B in `{}`", root_sum.cost.alloc_bytes, root_fn.name),
                    root_fn.span,
                )
                .with_func(&root_fn.name),
            );
        }
    }
    if let Some(lim) = config.step_limit {
        if root_sum.cost.steps > lim {
            diags.push(
                MirDiagnostic::error(
                    "E_BOUND_LIMIT_EXCEEDED",
                    format!("worst-case steps {} exceed limit {lim} in `{}`", root_sum.cost.steps, root_fn.name),
                    root_fn.span,
                )
                .with_func(&root_fn.name),
            );
        }
    }
    if let Some(lim) = config.time_limit_ns {
        if chip_time_ns > lim {
            diags.push(
                MirDiagnostic::error(
                    "E_BOUND_LIMIT_EXCEEDED",
                    format!("worst-case time {chip_time_ns} ns exceeds limit {lim} ns in `{}`", root_fn.name),
                    root_fn.span,
                )
                .with_func(&root_fn.name),
            );
        }
    }
    if !diags.is_empty() {
        return Err(diags);
    }

    Ok(BoundReport {
        func: root,
        func_name: root_fn.name.clone(),
        chip_name: config.chip.name,
        steps: root_sum.cost.steps,
        stack_bytes,
        self_frame_bytes: root_sum.self_frame_bytes,
        alloc_bytes: root_sum.cost.alloc_bytes,
        is_allocation_free: root_sum.cost.alloc_bytes == 0 && root_sum.alloc_sites.is_empty(),
        chip_cycles: root_sum.cost.cycles,
        chip_time_ns,
        stack_call_chain: root_sum.stack_call_chain,
        block_counts: root_sum.block_counts,
        loops: root_sum.loops,
        alloc_sites: root_sum.alloc_sites,
    })
}

/// Analyze every root (`is_real_time`, `is_no_alloc`, or `is_pub`) in `module`.
pub fn analyze_module(module: &Module, config: &BoundConfig) -> Result<Vec<BoundReport>, Vec<MirDiagnostic>> {
    let mut reports = Vec::new();
    let mut diags = Vec::new();
    for f in &module.functions {
        if !(f.is_real_time || f.is_no_alloc || f.is_pub) {
            continue;
        }
        match analyze_function(module, f.id, config) {
            Ok(report) => reports.push(report),
            Err(mut errs) => diags.append(&mut errs),
        }
    }
    if !diags.is_empty() {
        return Err(diags);
    }
    Ok(reports)
}

/// Parse Clang `-fstack-usage` (`.su`) output and compute the worst-case call-path
/// stack bound across the MIR call graph plus `chip.interrupt_frame_bytes`.
pub fn verify_machine_stack_su(
    module: &Module,
    root: FuncId,
    su_text: &str,
    chip: &ChipModel,
) -> Result<MachineStackReport, Vec<MirDiagnostic>> {
    let mut frames: BTreeMap<String, u64> = BTreeMap::new();
    for line in su_text.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts = line.split('\t');
        let (Some(loc), Some(size_str), Some(kind)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_INVALID_SU",
                format!("malformed stack-usage record: `{line}`"),
                Span::synthetic(),
            )]);
        };
        let Some((_, name)) = loc.rsplit_once(':') else {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_INVALID_SU",
                format!("missing symbol name in stack-usage record: `{line}`"),
                Span::synthetic(),
            )]);
        };
        if kind != "static" {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_DYNAMIC_STACK",
                format!("function `{name}` has non-static stack usage `{kind}`"),
                Span::synthetic(),
            )
            .with_func(name)]);
        }
        let Ok(size) = size_str.parse::<u64>() else {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_INVALID_SU",
                format!("invalid frame size `{size_str}` for `{name}`"),
                Span::synthetic(),
            )]);
        };
        if frames.insert(name.to_owned(), size).is_some() {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_INVALID_SU",
                format!("duplicate stack-usage record for `{name}`"),
                Span::synthetic(),
            )]);
        }
    }

    let topo = collect_reachable_topo(module, root)?;
    let mut best: BTreeMap<FuncId, (u64, Vec<String>)> = BTreeMap::new();
    for fid in topo {
        let f = &module.functions[fid.index()];
        let Some(&self_bytes) = frames.get(&f.name) else {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_INVALID_SU",
                format!("missing stack-usage record for reachable function `{}`", f.name),
                f.span,
            )
            .with_func(&f.name)]);
        };
        let (direct, _) = callees_of(f);
        let mut worst_child = 0u64;
        let mut worst_chain = Vec::new();
        for (callee, _) in direct {
            if let Some((cb, chain)) = best.get(&callee) {
                if *cb > worst_child {
                    worst_child = *cb;
                    worst_chain = chain.clone();
                }
            }
        }
        let total = self_bytes
            .checked_add(worst_child)
            .ok_or_else(|| vec![overflow_diag("machine stack bytes", f.span, &f.name)])?;
        let mut chain = vec![f.name.clone()];
        chain.extend(worst_chain);
        best.insert(fid, (total, chain));
    }
    let (fn_stack, call_chain) = best.remove(&root).expect("root computed");
    let stack_bytes = fn_stack
        .checked_add(chip.interrupt_frame_bytes)
        .ok_or_else(|| vec![overflow_diag("interrupt stack bytes", Span::synthetic(), &module.functions[root.index()].name)])?;
    Ok(MachineStackReport {
        frames,
        call_chain,
        stack_bytes,
        interrupt_frame_bytes: chip.interrupt_frame_bytes,
    })
}
