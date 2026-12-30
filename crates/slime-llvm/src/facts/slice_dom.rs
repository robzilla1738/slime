//! CFG dominator analysis and slice-header invariance tracking for sound
//! deduplication of repeated `%slime.Slice` header validations inside a function.
//!
//! Soundness invariants:
//! - Validation is NEVER hoisted above a branch or loop. A validated
//!   `(data_ptr, len_i64, len_i32)` triple is recorded at the exact MIR block
//!   where validation executes, and reused only in blocks strictly dominated
//!   by that block (so the dominating validation always executed on every path
//!   reaching the reuse site).
//! - A slice local is eligible only when its header `(ptr, len)` can never be
//!   overwritten anywhere in the function (no direct or `*local` assignment,
//!   no `Call` destination writing `local`/`*local`, no `&mut` borrow of the
//!   header, and no forwarding of a `&mut [T]` header to a callee that writes
//!   through its parameter header).
//! - On `Target::Wasm32`, linear memory can only grow (never shrink), so a
//!   previously validated in-bounds span remains within `memory.size`.
//! - Adapted foreign views (`%slime.View`) are excluded from caching.

use std::collections::{HashMap, HashSet};

use slime_mir::{
    BinOp, ConstValue, FuncId, Function, LocalId, Module, Operand, Place, Projection, Rvalue,
    Statement, Terminator, Type,
};

pub(crate) type SliceHeaderTriple = (String, String, String);

/// A canonical single-entry, single-header unsigned ascending loop
/// (`idx < limit`, `idx += 1`) eligible for preheader slice-bounds versioning.
#[derive(Clone, Debug)]
pub(crate) struct LoopBoundPlan {
    pub(crate) preheader: u32,
    pub(crate) header: u32,
    pub(crate) blocks: HashSet<u32>,
    pub(crate) limit_local: LocalId,
    /// Invariant slice locals indexed solely by proven `< limit` locals inside `blocks`.
    pub(crate) slices: Vec<LocalId>,
    /// Exact `(block_id, stmt_index)` sites inside `blocks` whose `Projection::Index`
    /// on a slice in `slices` is proven `< limit` in the versioned fast path.
    pub(crate) fast_sites: HashSet<(u32, usize)>,
    /// External exit block -> immutable `body_bounded_defs` locals guaranteed `< limit_local`
    /// on every edge from `blocks` to that exit block.
    pub(crate) exit_bounded_locals: HashMap<u32, Vec<LocalId>>,
    /// External exit block -> locals guaranteed `<= limit_local` on every edge
    /// from `blocks` to that exit block (entry-bounded `idx_local`, or
    /// accumulators initialized `<= limit_local` and only assigned
    /// `body_bounded_defs` / `limit_local` / pre-increment `idx_local`).
    pub(crate) exit_le_locals: HashMap<u32, Vec<LocalId>>,
}

/// A pure single-entry ascending loop `idx < inv_slice.len()` where `idx` is
/// entry-bounded `<= inv_slice.len()` and steps only by `+1`. Emits
/// `llvm.assume(idx <= inv_slice.len())` on edges targeting `exit_blocks`.
#[derive(Clone, Debug)]
pub(crate) struct InvLenExitPlan {
    pub(crate) slice_local: LocalId,
    pub(crate) idx_local: LocalId,
    /// `(block_id, exit_block_id)` edges where `idx_local <= slice_local.len()`.
    pub(crate) exit_edges: HashSet<(u32, u32)>,
}

pub(crate) struct SliceDom {
    /// Immediate dominator indexed by `block_index[id.0]`.
    idom: Vec<Option<usize>>,
    block_index: HashMap<u32, usize>,
    invariant: Vec<bool>,
    /// Per invariant slice local: validated `(def_block, (data_p, len_i64, len_i32))` entries.
    validated: HashMap<LocalId, Vec<(u32, SliceHeaderTriple)>>,
    /// Per invariant slice local: `(def_block, p_ok_ssa)` where `len != 0 => p_ok`.
    validated_p_ok: HashMap<LocalId, Vec<(u32, String)>>,
    pub(crate) loop_plans: Vec<LoopBoundPlan>,
    pub(crate) inv_len_exits: Vec<InvLenExitPlan>,
    /// `(src_bb, dst_bb)` edges where `slice_local.len() != 0` is guaranteed.
    pub(crate) len_nz_edges: HashMap<(u32, u32), Vec<LocalId>>,
    len_nz_locals: HashSet<LocalId>,
}

impl SliceDom {
    pub(crate) fn new(m: &Module, f: &Function) -> Self {
        let mut block_index = HashMap::with_capacity(f.blocks.len());
        for (i, b) in f.blocks.iter().enumerate() {
            block_index.insert(b.id.0, i);
        }
        let idom = compute_idom(f, &block_index);
        let invariant = compute_invariant_slice_locals(m, f);
        let fn_mut_borrowed = compute_fn_mut_borrowed(f);
        let loop_plans =
            compute_loop_bound_plans(m, f, &block_index, &idom, &invariant, &fn_mut_borrowed);
        let inv_len_exits = compute_inv_len_exits(
            f,
            &block_index,
            &idom,
            &invariant,
            &loop_plans,
            &fn_mut_borrowed,
        );
        let len_nz_edges = compute_len_nz_edges(f, &invariant, &fn_mut_borrowed);
        let len_nz_locals = len_nz_edges.values().flat_map(|v| v.iter().copied()).collect();
        Self {
            idom,
            block_index,
            invariant,
            validated: HashMap::new(),
            validated_p_ok: HashMap::new(),
            loop_plans,
            inv_len_exits,
            len_nz_edges,
            len_nz_locals,
        }
    }

    pub(crate) fn uses_len_nz(&self, local: LocalId) -> bool {
        self.len_nz_locals.contains(&local)
    }

    pub(crate) fn is_invariant(&self, local: LocalId) -> bool {
        self.invariant.get(local.index()).copied().unwrap_or(false)
    }

    pub(crate) fn dominates(&self, a: u32, b: u32) -> bool {
        let (Some(&ai), Some(&bi)) = (self.block_index.get(&a), self.block_index.get(&b)) else {
            return false;
        };
        if self.idom.get(bi).copied().flatten().is_none() {
            return false;
        }
        let mut cur = bi;
        loop {
            if cur == ai {
                return true;
            }
            match self.idom[cur] {
                Some(parent) if parent != cur => cur = parent,
                _ => return false,
            }
        }
    }

    pub(crate) fn lookup(&self, local: LocalId, cur_block: u32) -> Option<(String, String, String)> {
        let entries = self.validated.get(&local)?;
        entries
            .iter()
            .find(|(def_bb, _)| self.dominates(*def_bb, cur_block))
            .map(|(_, triple)| triple.clone())
    }

    pub(crate) fn record(&mut self, local: LocalId, cur_block: u32, triple: (String, String, String)) {
        if self.is_invariant(local) {
            self.validated.entry(local).or_default().push((cur_block, triple));
        }
    }

    pub(crate) fn record_p_ok(&mut self, local: LocalId, cur_block: u32, p_ok: String) {
        if self.is_invariant(local) {
            self.validated_p_ok.entry(local).or_default().push((cur_block, p_ok));
        }
    }

    pub(crate) fn lookup_p_ok(&self, local: LocalId, cur_block: u32) -> Option<String> {
        let entries = self.validated_p_ok.get(&local)?;
        entries
            .iter()
            .find(|(def_bb, _)| self.dominates(*def_bb, cur_block))
            .map(|(_, p_ok)| p_ok.clone())
    }
}

fn is_header_place(p: &Place) -> bool {
    p.projections.is_empty() || matches!(p.projections.as_slice(), [Projection::Deref])
}

fn is_slice_or_slice_ref(ty: &Type) -> bool {
    match ty {
        Type::Slice { .. } => true,
        Type::Ref { inner, .. } => matches!(inner.as_ref(), Type::Slice { .. }),
        _ => false,
    }
}

fn is_header_operand(op: &Operand, pred: &impl Fn(LocalId) -> bool) -> Option<LocalId> {
    match op {
        Operand::Copy(src) | Operand::Move(src) if is_header_place(src) && pred(src.local) => {
            Some(src.local)
        }
        _ => None,
    }
}

fn for_each_header_escape(stmt: &Statement, pred: &impl Fn(LocalId) -> bool, mut on_escape: impl FnMut(LocalId)) {
    let check_op = |op: &Operand, on_escape: &mut dyn FnMut(LocalId)| {
        if let Some(id) = is_header_operand(op, pred) {
            on_escape(id);
        }
    };
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            if is_header_place(place) && pred(place.local) {
                on_escape(place.local);
            }
            match rvalue {
                Rvalue::Use(op)
                | Rvalue::Cast { operand: op, .. }
                | Rvalue::TableInsert { value: op, .. }
                | Rvalue::TableTryInsert { value: op, .. } => check_op(op, &mut on_escape),
                Rvalue::Borrow { place: src, mutable: true }
                    if is_header_place(src) && pred(src.local) =>
                {
                    on_escape(src.local);
                }
                Rvalue::Aggregate { operands, .. } => {
                    for op in operands {
                        check_op(op, &mut on_escape);
                    }
                }
                _ => {}
            }
        }
        Statement::WriteGlobal { value: op, .. }
        | Statement::TableSet { value: op, .. }
        | Statement::TableSetAt { value: op, .. } => check_op(op, &mut on_escape),
        Statement::TableRetainMut { extra_args, .. }
        | Statement::ColumnsRetainMut { extra_args, .. }
        | Statement::TablePairMut { extra_args, .. }
        | Statement::TableForEachPairMut { extra_args, .. }
        | Statement::CapabilityCall { args: extra_args, .. } => {
            for op in extra_args {
                check_op(op, &mut on_escape);
            }
        }
        Statement::ColumnsWithAt { extra_args, dst, .. } => {
            if let Some(d) = dst {
                if is_header_place(d) && pred(d.local) {
                    on_escape(d.local);
                }
            }
            for op in extra_args {
                check_op(op, &mut on_escape);
            }
        }
        Statement::Swap { a, b, .. } => {
            if is_header_place(a) && pred(a.local) {
                on_escape(a.local);
            }
            if is_header_place(b) && pred(b.local) {
                on_escape(b.local);
            }
        }
        Statement::Print { value: Some(op), .. } => check_op(op, &mut on_escape),
        Statement::Print { value: None, .. } => {}
        _ => {}
    }
}

/// Conservatively prove that callee `fid` never writes or escapes the slice
/// header of parameter `param_idx`.
fn callee_preserves_slice_header(m: &Module, fid: FuncId, param_idx: usize) -> bool {
    let Some(callee) = m.functions.get(fid.index()) else {
        return false;
    };
    let Some(param) = callee.param_locals().get(param_idx) else {
        return false;
    };
    let pid = param.id;
    let is_pid = |lid: LocalId| lid == pid;
    let mut escaped = false;
    for b in &callee.blocks {
        for s in &b.stmts {
            for_each_header_escape(s, &is_pid, |_| escaped = true);
            if escaped {
                return false;
            }
        }
        match &b.terminator {
            Terminator::Call { dst: Some(place), .. }
                if place.local == pid && is_header_place(place) =>
            {
                return false;
            }
            Terminator::Call { args, .. }
                if args.iter().any(|arg| is_header_operand(arg, &is_pid).is_some()) =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}

fn compute_invariant_slice_locals(m: &Module, f: &Function) -> Vec<bool> {
    let mut inv: Vec<bool> = f.locals.iter().map(|l| is_slice_or_slice_ref(&l.ty)).collect();
    let is_mut_slice_ref = |lid: LocalId| {
        matches!(
            &f.locals[lid.index()].ty,
            Type::Ref { mutable: true, inner } if matches!(inner.as_ref(), Type::Slice { .. })
        )
    };
    // Only parameters already initialized on entry have an invariant header;
    // locally constructed slices would need single-def tracking.
    let params = f.param_locals();
    for (i, flag) in inv.iter_mut().enumerate() {
        if !params.iter().any(|p| p.id.index() == i) {
            *flag = false;
        }
    }
    for b in &f.blocks {
        for s in &b.stmts {
            if let Statement::Assign { place, rvalue, .. } = s {
                if is_header_place(place) {
                    inv[place.local.index()] = false;
                }
                if let Rvalue::Borrow { place: src, mutable: true } = rvalue {
                    if is_header_place(src) {
                        inv[src.local.index()] = false;
                    }
                }
            } else {
                for_each_stmt_written_local(s, |wl| {
                    let is_hdr = match s {
                        Statement::Swap { a, b, .. } => {
                            (a.local == wl && is_header_place(a))
                                || (b.local == wl && is_header_place(b))
                        }
                        Statement::ColumnsWithAt { dst: Some(d), .. } => {
                            d.local == wl && is_header_place(d)
                        }
                        _ => true,
                    };
                    if is_hdr {
                        inv[wl.index()] = false;
                    }
                });
            }
            for_each_header_escape(s, &is_mut_slice_ref, |lid| inv[lid.index()] = false);
        }
        if let Terminator::Call { callee, args, dst, .. } = &b.terminator {
            if let Some(d) = dst {
                if is_header_place(d) {
                    inv[d.local.index()] = false;
                }
            }
            for (idx, arg) in args.iter().enumerate() {
                if let Some(lid) = is_header_operand(arg, &is_mut_slice_ref) {
                    let safe = matches!(callee, Operand::FuncRef(fid) if callee_preserves_slice_header(m, *fid, idx));
                    if !safe {
                        inv[lid.index()] = false;
                    }
                }
            }
        }
    }
    inv
}

fn dominates_idx(idom: &[Option<usize>], a: usize, b: usize) -> bool {
    if idom.get(b).copied().flatten().is_none() {
        return false;
    }
    let mut cur = b;
    loop {
        if cur == a {
            return true;
        }
        match idom[cur] {
            Some(parent) if parent != cur => cur = parent,
            _ => return false,
        }
    }
}

fn is_unsigned_idx_ty(ty: &Type) -> bool {
    matches!(ty, Type::U32 | Type::U64)
}

fn is_const_one(op: &Operand) -> bool {
    matches!(op, Operand::Const(ConstValue::U32(1) | ConstValue::U64(1)))
}

fn is_plus_one_rvalue(rv: &Rvalue, idx: LocalId) -> bool {
    let Rvalue::BinaryOp {
        op: BinOp::CheckedAdd | BinOp::WrapAdd,
        lhs,
        rhs,
    } = rv
    else {
        return false;
    };
    let is_idx = |op: &Operand| {
        matches!(op, Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() && p.local == idx)
    };
    (is_idx(lhs) && is_const_one(rhs)) || (is_const_one(lhs) && is_idx(rhs))
}

fn place_writes_local(p: &Place, target: LocalId) -> bool {
    p.local == target && p.projections.is_empty()
}

fn for_each_stmt_written_local(stmt: &Statement, mut f: impl FnMut(LocalId)) {
    match stmt {
        Statement::Assign { place, .. } | Statement::Drop { place, .. } => f(place.local),
        Statement::TableRemove { dst: Some(place), .. }
        | Statement::TableSwapRemove { dst: Some(place), .. }
        | Statement::ColumnsPop { dst: Some(place), .. }
        | Statement::ColumnsRemove { dst: Some(place), .. }
        | Statement::ColumnsSwapRemove { dst: Some(place), .. }
        | Statement::ColumnsWithAt { dst: Some(place), .. }
        | Statement::CapabilityCall { dst: Some(place), .. } => f(place.local),
        Statement::Swap { a, b, .. } => {
            f(a.local);
            f(b.local);
        }
        Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => f(*local),
        _ => {}
    }
}

fn stmt_borrows_mut_local(stmt: &Statement) -> Option<LocalId> {
    match stmt {
        Statement::Assign {
            rvalue: Rvalue::Borrow { place, mutable: true },
            ..
        } => Some(place.local),
        _ => None,
    }
}

fn stmt_borrows_mut(stmt: &Statement, target: LocalId) -> bool {
    stmt_borrows_mut_local(stmt) == Some(target)
}

fn compute_fn_mut_borrowed(f: &Function) -> HashSet<LocalId> {
    let mut out = HashSet::new();
    for b in &f.blocks {
        for s in &b.stmts {
            if let Some(lid) = stmt_borrows_mut_local(s) {
                out.insert(lid);
            }
        }
    }
    out
}

fn compute_loop_bound_plans(
    m: &Module,
    f: &Function,
    idx_map: &HashMap<u32, usize>,
    idom: &[Option<usize>],
    invariant: &[bool],
    fn_mut_borrowed: &HashSet<LocalId>,
) -> Vec<LoopBoundPlan> {
    let n = f.blocks.len();
    let succs: Vec<Vec<usize>> = f
        .blocks
        .iter()
        .map(|b| block_succs(&b.terminator, idx_map))
        .collect();
    let mut preds = vec![Vec::new(); n];
    for (u, list) in succs.iter().enumerate() {
        for &v in list {
            preds[v].push(u);
        }
    }

    let mut claimed: HashSet<u32> = HashSet::new();
    let mut plans = Vec::new();

    for h in 0..n {
        if idom[h].is_none() {
            continue;
        }
        let backedges: Vec<usize> = preds[h]
            .iter()
            .copied()
            .filter(|&p| dominates_idx(idom, h, p))
            .collect();
        if backedges.is_empty() {
            continue;
        }
        let external_preds: Vec<usize> = preds[h]
            .iter()
            .copied()
            .filter(|&p| !dominates_idx(idom, h, p) && idom[p].is_some())
            .collect();
        if external_preds.len() != 1 {
            continue;
        }
        let pre = external_preds[0];
        let pre_id = f.blocks[pre].id.0;
        let h_id = f.blocks[h].id.0;

        // Gather the natural loop body via reverse DFS from backedges stopping at `h`.
        let mut loop_set = HashSet::new();
        loop_set.insert(h);
        let mut stack = Vec::new();
        for be in backedges {
            if loop_set.insert(be) {
                stack.push(be);
            }
        }
        while let Some(cur) = stack.pop() {
            for &p in &preds[cur] {
                if loop_set.insert(p) {
                    stack.push(p);
                }
            }
        }
        let block_ids: HashSet<u32> = loop_set.iter().map(|&bi| f.blocks[bi].id.0).collect();
        if block_ids.iter().any(|id| claimed.contains(id)) || claimed.contains(&pre_id) {
            continue;
        }
        // Reject loops with any external entry into a non-header block.
        let single_entry = loop_set.iter().all(|&bi| {
            bi == h || preds[bi].iter().all(|p| loop_set.contains(p))
        });
        if !single_entry {
            continue;
        }

        // Header must be a pure `idx < limit` branch.
        let h_block = &f.blocks[h];
        let Terminator::Branch { cond, then_block, else_block, .. } = &h_block.terminator else {
            continue;
        };
        let (Operand::Copy(cond_p) | Operand::Move(cond_p)) = cond else {
            continue;
        };
        if !cond_p.is_plain_local() {
            continue;
        }
        let Some(&body_idx) = idx_map.get(&then_block.0) else {
            continue;
        };
        if !loop_set.contains(&body_idx) || idx_map.get(&else_block.0).is_some_and(|e| loop_set.contains(e)) {
            continue;
        }
        if preds[body_idx].len() != 1 || preds[body_idx][0] != h {
            continue;
        }
        let mut header_pure = true;
        let mut cmp_pair = None;
        for s in &h_block.stmts {
            match s {
                Statement::Assign { place, rvalue, .. } if place.is_plain_local() => match rvalue {
                    Rvalue::BinaryOp { op: BinOp::Lt, lhs, rhs } if place.local == cond_p.local => {
                        let (
                            Operand::Copy(lp) | Operand::Move(lp),
                            Operand::Copy(rp) | Operand::Move(rp),
                        ) = (lhs, rhs)
                        else {
                            header_pure = false;
                            break;
                        };
                        if lp.is_plain_local() && rp.is_plain_local() {
                            cmp_pair = Some((lp.local, rp.local));
                        } else {
                            header_pure = false;
                        }
                    }
                    Rvalue::Use(Operand::Copy(p) | Operand::Move(p)) if p.is_plain_local() => {}
                    _ => {
                        header_pure = false;
                        break;
                    }
                },
                _ => {
                    header_pure = false;
                    break;
                }
            }
        }
        let Some((idx_local, limit_local)) = cmp_pair.filter(|_| header_pure) else {
            continue;
        };
        if idx_local == limit_local
            || !is_unsigned_idx_ty(&f.locals[idx_local.index()].ty)
            || f.locals[idx_local.index()].ty != f.locals[limit_local.index()].ty
        {
            continue;
        }

        // Verify `limit_local` is loop-invariant and `idx_local` only steps by `+1`.
        let mut valid_loop = true;
        let mut write_counts: HashMap<LocalId, usize> = HashMap::new();
        let mut inc_tmps: HashSet<LocalId> = HashSet::new();
        for &bi in &loop_set {
            let b = &f.blocks[bi];
            for s in &b.stmts {
                if stmt_borrows_mut(s, limit_local) || stmt_borrows_mut(s, idx_local) {
                    valid_loop = false;
                    break;
                }
                if let Statement::Assign { place, rvalue, .. } = s {
                    if place.is_plain_local() {
                        *write_counts.entry(place.local).or_insert(0) += 1;
                    }
                    if place_writes_local(place, limit_local) {
                        valid_loop = false;
                        break;
                    }
                    if is_plus_one_rvalue(rvalue, idx_local) && place.is_plain_local() {
                        if place.local != idx_local {
                            inc_tmps.insert(place.local);
                        }
                    } else if place_writes_local(place, idx_local) {
                        let ok_tmp = matches!(
                            rvalue,
                            Rvalue::Use(Operand::Copy(p) | Operand::Move(p))
                                if p.is_plain_local() && inc_tmps.contains(&p.local)
                        );
                        if !ok_tmp {
                            valid_loop = false;
                            break;
                        }
                    }
                } else {
                    for_each_stmt_written_local(s, |wl| {
                        if wl == limit_local || wl == idx_local {
                            valid_loop = false;
                        }
                        *write_counts.entry(wl).or_insert(0) += 1;
                    });
                }
            }
            if let Terminator::Call { dst: Some(d), .. } = &b.terminator {
                if d.local == limit_local || d.local == idx_local {
                    valid_loop = false;
                }
                if d.is_plain_local() {
                    *write_counts.entry(d.local).or_insert(0) += 1;
                }
            }
            if !valid_loop {
                break;
            }
        }
        // Reject indirect `tmp = idx + 1` temps that are written more than once.
        if !valid_loop || inc_tmps.iter().any(|t| write_counts.get(t).copied().unwrap_or(0) != 1) {
            continue;
        }
        // Also verify every `inc_tmp` is only copied from `idx + 1` before `idx` changes.
        let mut idx_mut_blocks: HashSet<usize> = HashSet::new();
        for &bi in &loop_set {
            if f.blocks[bi].stmts.iter().any(|s| {
                matches!(s, Statement::Assign { place, .. } if place_writes_local(place, idx_local))
            }) {
                idx_mut_blocks.insert(bi);
            }
        }
        // Check reachability from `body_idx` without crossing an `idx_local` mutation block.
        let mut pre_inc: HashSet<usize> = HashSet::new();
        let mut q = vec![body_idx];
        while let Some(cur) = q.pop() {
            if !pre_inc.insert(cur) || idx_mut_blocks.contains(&cur) {
                continue;
            }
            for &nx in &succs[cur] {
                if nx != h && loop_set.contains(&nx) {
                    q.push(nx);
                }
            }
        }

        // Track locals guaranteed equal to pre-increment `idx_local` (defined in `body_idx`
        // before any mutation of `idx_local`, written exactly once in `loop_set`, never borrowed).
        let mut bounded: HashSet<LocalId> = HashSet::new();
        bounded.insert(idx_local);
        let mut body_bounded_defs: HashSet<LocalId> = HashSet::new();
        let mut seen_idx_mut_in_body = false;
        let body_b = &f.blocks[body_idx];
        for s in &body_b.stmts {
            if let Statement::Assign { place, rvalue, .. } = s {
                if place_writes_local(place, idx_local) {
                    seen_idx_mut_in_body = true;
                    continue;
                }
                if !seen_idx_mut_in_body && place.is_plain_local() {
                    if let Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) = rvalue {
                        if src.is_plain_local()
                            && bounded.contains(&src.local)
                            && write_counts.get(&place.local).copied().unwrap_or(0) == 1
                            && f.locals[place.local.index()].ty == f.locals[idx_local.index()].ty
                        {
                            let borrowed = loop_set.iter().any(|&bi| {
                                f.blocks[bi].stmts.iter().any(|st| stmt_borrows_mut(st, place.local))
                            });
                            if !borrowed {
                                bounded.insert(place.local);
                                body_bounded_defs.insert(place.local);
                            }
                        }
                    }
                }
            }
        }

        // Collect all proven-in-bounds slice index sites `(block_id, stmt_index)`.
        let mut slices: Vec<LocalId> = Vec::new();
        let mut fast_sites: HashSet<(u32, usize)> = HashSet::new();
        let is_inv_slice = |lid: LocalId| invariant.get(lid.index()).copied().unwrap_or(false);
        let place_slice_bounded = |p: &Place, can_use_idx: bool| -> Option<LocalId> {
            let (slice_lid, idx_lid) = match p.projections.as_slice() {
                [Projection::Index(i)] => (p.local, *i),
                [Projection::Deref, Projection::Index(i)] => (p.local, *i),
                _ => return None,
            };
            if !is_inv_slice(slice_lid) {
                return None;
            }
            let slice_ty = match &f.locals[slice_lid.index()].ty {
                Type::Slice { elem, .. } => Some(elem.as_ref()),
                Type::Ref { inner, .. } => match inner.as_ref() {
                    Type::Slice { elem, .. } => Some(elem.as_ref()),
                    _ => None,
                },
                _ => None,
            };
            let elem_ty = slice_ty?;
            if m.adapted_slice_elements.contains(elem_ty) {
                return None;
            }
            if body_bounded_defs.contains(&idx_lid) || (idx_lid == idx_local && can_use_idx) {
                Some(slice_lid)
            } else {
                None
            }
        };

        for &bi in &loop_set {
            if bi == h || !pre_inc.contains(&bi) {
                continue;
            }
            let b = &f.blocks[bi];
            let mut mutated_here = false;
            for (si, s) in b.stmts.iter().enumerate() {
                let mut hit = None;
                if let Statement::Assign { place, rvalue, .. } = s {
                    // Only elide bounds checks when the whole statement touches a
                    // single proven-bounded slice-indexed place (`fast_sites` is per stmt).
                    let place_has_idx = place.projections.iter().any(|p| matches!(p, Projection::Index(_)));
                    let mut found: Option<LocalId> = None;
                    let mut ok = true;
                    if place_has_idx {
                        match place_slice_bounded(place, !mutated_here) {
                            Some(slid) => found = Some(slid),
                            None => ok = false,
                        }
                    }
                    let mut check_op = |op: &Operand| {
                        if let Operand::Copy(src) | Operand::Move(src) = op {
                            let has_idx = src.projections.iter().any(|p| matches!(p, Projection::Index(_)));
                            if has_idx {
                                match (found, place_slice_bounded(src, !mutated_here)) {
                                    (None, Some(slid)) => found = Some(slid),
                                    _ => ok = false,
                                }
                            }
                        }
                    };
                    match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::Cast { operand: op, .. }
                        | Rvalue::UnaryOp { operand: op, .. } => check_op(op),
                        Rvalue::BinaryOp { lhs, rhs, .. } => {
                            check_op(lhs);
                            check_op(rhs);
                        }
                        _ => ok = false,
                    }
                    if ok {
                        hit = found;
                    }
                    if place_writes_local(place, idx_local) {
                        mutated_here = true;
                    }
                }
                if let Some(slid) = hit {
                    if !slices.contains(&slid) {
                        slices.push(slid);
                    }
                    fast_sites.insert((b.id.0, si));
                }
            }
        }

        if slices.is_empty() || fast_sites.is_empty() {
            continue;
        }
        let mut exit_bounded_locals: HashMap<u32, Vec<LocalId>> = HashMap::new();
        let mut exit_le_locals: HashMap<u32, Vec<LocalId>> = HashMap::new();
        let lim_ty = &f.locals[limit_local.index()].ty;
        if matches!(lim_ty, Type::U32 | Type::U64) {
            let mut exit_preds: HashMap<u32, Vec<usize>> = HashMap::new();
            for &bi in &loop_set {
                let mut push = |tb: u32| {
                    if !block_ids.contains(&tb) {
                        exit_preds.entry(tb).or_default().push(bi);
                    }
                };
                match &f.blocks[bi].terminator {
                    Terminator::Goto(t) => push(t.0),
                    Terminator::Branch { then_block, else_block, .. } => {
                        push(then_block.0);
                        push(else_block.0);
                    }
                    Terminator::SwitchInt { targets, otherwise, .. } => {
                        for (_, t) in targets {
                            push(t.0);
                        }
                        push(otherwise.0);
                    }
                    Terminator::Call { next, .. } => push(next.0),
                    Terminator::Return { .. }
                    | Terminator::Trap { .. }
                    | Terminator::Unreachable { .. } => {}
                }
            }
            let idx_entry_le =
                entry_le_limit(f, pre, &preds, fn_mut_borrowed, idx_local, limit_local);
            let mut le_candidates: Vec<LocalId> = Vec::new();
            if idx_entry_le {
                le_candidates.push(idx_local);
            }
            for cand in &f.locals {
                let lid = cand.id;
                if lid == idx_local || lid == limit_local || cand.ty != *lim_ty {
                    continue;
                }
                if !entry_le_limit(f, pre, &preds, fn_mut_borrowed, lid, limit_local) {
                    continue;
                }
                let mut acc_ok = true;
                for &bi in &loop_set {
                    let b = &f.blocks[bi];
                    let mut idx_mutated = false;
                    for s in &b.stmts {
                        if stmt_borrows_mut(s, lid) {
                            acc_ok = false;
                            break;
                        }
                        if let Statement::Assign { place, rvalue, .. } = s {
                            if place_writes_local(place, lid) {
                                let rhs_ok = matches!(
                                    rvalue,
                                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                                        if src.is_plain_local()
                                            && (src.local == limit_local
                                                || body_bounded_defs.contains(&src.local)
                                                || (src.local == idx_local
                                                    && pre_inc.contains(&bi)
                                                    && !idx_mutated))
                                );
                                if !rhs_ok {
                                    acc_ok = false;
                                    break;
                                }
                            }
                            if place_writes_local(place, idx_local) {
                                idx_mutated = true;
                            }
                        } else {
                            for_each_stmt_written_local(s, |wl| {
                                if wl == lid {
                                    acc_ok = false;
                                }
                            });
                        }
                    }
                    if matches!(&b.terminator, Terminator::Call { dst: Some(d), .. } if d.local == lid) {
                        acc_ok = false;
                    }
                    if !acc_ok {
                        break;
                    }
                }
                if acc_ok {
                    le_candidates.push(lid);
                }
            }
            le_candidates.sort_by_key(|l| l.0);
            for (ebb, preds) in exit_preds {
                let all_pre_inc = !body_bounded_defs.is_empty()
                    && preds.iter().all(|&bi| pre_inc.contains(&bi) && bi != h && bi != body_idx);
                if all_pre_inc {
                    let mut lids: Vec<LocalId> = body_bounded_defs
                        .iter()
                        .copied()
                        .filter(|lid| f.locals[lid.index()].ty == *lim_ty)
                        .collect();
                    lids.sort_by_key(|l| l.0);
                    if !lids.is_empty() {
                        exit_bounded_locals.insert(ebb, lids);
                    }
                }
                let idx_pre_inc_exit = preds
                    .iter()
                    .all(|&bi| (pre_inc.contains(&bi) && bi != h && bi != body_idx) || bi == h);
                let mut le_lids = Vec::new();
                for &lid in &le_candidates {
                    if lid == idx_local && !idx_pre_inc_exit {
                        continue;
                    }
                    le_lids.push(lid);
                }
                if !le_lids.is_empty() {
                    exit_le_locals.insert(ebb, le_lids);
                }
            }
        }
        slices.sort_by_key(|l| l.0);
        claimed.extend(block_ids.iter().copied());
        plans.push(LoopBoundPlan {
            preheader: pre_id,
            header: h_id,
            blocks: block_ids,
            limit_local,
            slices,
            fast_sites,
            exit_bounded_locals,
            exit_le_locals,
        });
    }
    plans
}

/// Returns `true` when `x <= limit` is statically guaranteed on exit from `pre`
/// (assuming `limit` is unchanged): either `x` and `limit` share a copy-alias
/// root, `x` is assigned `0`, or `x` aliases a local proven `< limit` /
/// `<= limit` (including checked unsigned `limit - x`) on a dominating
/// single-predecessor branch into `pre`.
fn entry_le_limit(
    f: &Function,
    pre: usize,
    preds: &[Vec<usize>],
    fn_mut_borrowed: &HashSet<LocalId>,
    x: LocalId,
    limit: LocalId,
) -> bool {
    if x == limit {
        return true;
    }
    let lim_ty = &f.locals[limit.index()].ty;
    let is_plain_same_ty = |l: LocalId| f.locals[l.index()].ty == *lim_ty;
    // Check whether `x` and `limit` hold the exact same value (or `x == 0`) at exit
    // from `pre` via forward local value numbering (handles `comma = end; lim = end`
    // regardless of statement order). Any mut-borrowed, dropped, or indirectly-written
    // local is poisoned and never shares a value id or equals constant zero.
    {
        let mut next_id = 1u32; // 0 = constant zero
        let mut vals: HashMap<LocalId, u32> = HashMap::new();
        let mut poisoned: HashSet<LocalId> = fn_mut_borrowed.clone();
        let fresh = |next_id: &mut u32| -> u32 {
            let id = *next_id;
            *next_id += 1;
            id
        };
        let val_of = |l: LocalId,
                      vals: &mut HashMap<LocalId, u32>,
                      poisoned: &HashSet<LocalId>,
                      next_id: &mut u32|
         -> u32 {
            if poisoned.contains(&l) {
                return fresh(next_id);
            }
            *vals.entry(l).or_insert_with(|| fresh(next_id))
        };
        for s in &f.blocks[pre].stmts {
            let borrowed_here = stmt_borrows_mut_local(s);
            if let Statement::Assign { place, rvalue, .. } = s {
                let vid = if place.is_plain_local() {
                    match rvalue {
                        Rvalue::Use(Operand::Const(ConstValue::U32(0) | ConstValue::U64(0))) => 0,
                        Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                            if src.is_plain_local() =>
                        {
                            val_of(src.local, &mut vals, &poisoned, &mut next_id)
                        }
                        _ => fresh(&mut next_id),
                    }
                } else {
                    fresh(&mut next_id)
                };
                if let Some(bl) = borrowed_here {
                    poisoned.insert(bl);
                    vals.remove(&bl);
                }
                if place.is_plain_local() && !poisoned.contains(&place.local) {
                    vals.insert(place.local, vid);
                } else {
                    vals.remove(&place.local);
                }
            } else {
                if let Some(bl) = borrowed_here {
                    poisoned.insert(bl);
                    vals.remove(&bl);
                }
                for_each_stmt_written_local(s, |wl| {
                    vals.remove(&wl);
                });
            }
        }
        if !poisoned.contains(&x) {
            let vx = val_of(x, &mut vals, &poisoned, &mut next_id);
            if vx == 0 {
                return true;
            }
            if !poisoned.contains(&limit) {
                let vl = val_of(limit, &mut vals, &poisoned, &mut next_id);
                if vx == vl {
                    return true;
                }
            }
        }
    }
    // Single joint backward walk tracking `(cur_x, cur_lim)` simultaneously so an
    // alias or comparison/CheckedSub is only ever matched against the exact live values
    // that reach the exit of `pre` without intervening writes or mutable borrows.
    let mut cur_x = x;
    let mut cur_lim = limit;
    let mut lim_valid = !fn_mut_borrowed.contains(&limit) && is_plain_same_ty(limit);
    if fn_mut_borrowed.contains(&x) || !is_plain_same_ty(x) {
        return false;
    }
    let mut cur_bb = pre;
    let mut visited: HashSet<usize> = HashSet::new();
    let mut pending_branch: Option<(LocalId, bool, bool)> = None;
    for _ in 0..5 {
        if !visited.insert(cur_bb) {
            return false;
        }
        let b = &f.blocks[cur_bb];
        let mut cond_live = pending_branch.map(|(c, _, _)| c);
        let (is_then, is_else) = pending_branch.map(|(_, t, e)| (t, e)).unwrap_or((false, false));
        for s in b.stmts.iter().rev() {
            if lim_valid && cur_x == cur_lim {
                return true;
            }
            if let Some(bl) = stmt_borrows_mut_local(s) {
                if bl == cur_x {
                    return false;
                }
                if bl == cur_lim {
                    lim_valid = false;
                }
                if cond_live == Some(bl) {
                    cond_live = None;
                }
            }
            let mut wrote_x_or_lim = false;
            let mut early_ret: Option<bool> = None;
            for_each_stmt_written_local(s, |wl| {
                if early_ret.is_some() {
                    return;
                }
                if cond_live == Some(wl) {
                    let mut next_cond = None;
                    if let Statement::Assign { place, rvalue, .. } = s {
                        if place.is_plain_local()
                            && !fn_mut_borrowed.contains(&wl)
                            && place.local != cur_x
                            && place.local != cur_lim
                        {
                            match rvalue {
                                Rvalue::BinaryOp { op, lhs, rhs } if lim_valid => {
                                    let pl = |o: &Operand| match o {
                                        Operand::Copy(q) | Operand::Move(q)
                                            if q.is_plain_local() =>
                                        {
                                            Some(q.local)
                                        }
                                        _ => None,
                                    };
                                    let matched = match (op, pl(lhs), pl(rhs)) {
                                        (BinOp::Lt | BinOp::Le, Some(a), Some(c))
                                            if a == cur_x && c == cur_lim && is_then =>
                                        {
                                            true
                                        }
                                        (BinOp::Gt | BinOp::Ge, Some(a), Some(c))
                                            if a == cur_lim && c == cur_x && is_then =>
                                        {
                                            true
                                        }
                                        (BinOp::Lt | BinOp::Le, Some(a), Some(c))
                                            if a == cur_lim && c == cur_x && is_else =>
                                        {
                                            true
                                        }
                                        (BinOp::Gt | BinOp::Ge, Some(a), Some(c))
                                            if a == cur_x && c == cur_lim && is_else =>
                                        {
                                            true
                                        }
                                        _ => false,
                                    };
                                    if matched {
                                        early_ret = Some(true);
                                        return;
                                    }
                                }
                                Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                                    if src.is_plain_local()
                                        && !fn_mut_borrowed.contains(&src.local) =>
                                {
                                    next_cond = Some(src.local);
                                }
                                _ => {}
                            }
                        }
                    }
                    cond_live = next_cond;
                }
                if wl == cur_x {
                    wrote_x_or_lim = true;
                    match s {
                        Statement::Assign {
                            place,
                            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0) | ConstValue::U64(0))),
                            ..
                        } if place.is_plain_local() => {
                            early_ret = Some(true);
                            return;
                        }
                        Statement::Assign {
                            place,
                            rvalue: Rvalue::Use(Operand::Copy(src) | Operand::Move(src)),
                            ..
                        } if place.is_plain_local()
                            && src.is_plain_local()
                            && !fn_mut_borrowed.contains(&src.local)
                            && is_plain_same_ty(src.local) =>
                        {
                            cur_x = src.local;
                            if lim_valid && cur_x == cur_lim {
                                early_ret = Some(true);
                                return;
                            }
                        }
                        _ => {
                            early_ret = Some(false);
                            return;
                        }
                    }
                }
                if wl == cur_lim && lim_valid {
                    wrote_x_or_lim = true;
                    match s {
                        Statement::Assign {
                            place,
                            rvalue: Rvalue::Use(Operand::Copy(src) | Operand::Move(src)),
                            ..
                        } if place.is_plain_local()
                            && src.is_plain_local()
                            && !fn_mut_borrowed.contains(&src.local)
                            && is_plain_same_ty(src.local) =>
                        {
                            cur_lim = src.local;
                            if cur_x == cur_lim {
                                early_ret = Some(true);
                            }
                        }
                        _ => lim_valid = false,
                    }
                }
            });
            if let Some(r) = early_ret {
                return r;
            }
            // Checked unsigned `cur_lim - cur_x` succeeding guarantees `cur_x <= cur_lim`
            // only when the subtraction itself does not overwrite `cur_x` or `cur_lim`.
            if !wrote_x_or_lim && lim_valid {
                if let Statement::Assign {
                    rvalue:
                        Rvalue::BinaryOp {
                            op: BinOp::CheckedSub,
                            lhs: Operand::Copy(lp) | Operand::Move(lp),
                            rhs: Operand::Copy(rp) | Operand::Move(rp),
                        },
                    ..
                } = s
                {
                    if lp.is_plain_local()
                        && rp.is_plain_local()
                        && lp.local == cur_lim
                        && rp.local == cur_x
                    {
                        return true;
                    }
                }
            }
        }
        if lim_valid && cur_x == cur_lim {
            return true;
        }
        if preds[cur_bb].len() != 1 {
            return false;
        }
        let p = preds[cur_bb][0];
        let pb = &f.blocks[p];
        if let Terminator::Call { dst: Some(d), .. } = &pb.terminator {
            if d.local == cur_x {
                return false;
            }
            if d.local == cur_lim {
                lim_valid = false;
            }
        }
        let cur_id = b.id.0;
        pending_branch = match &pb.terminator {
            Terminator::Branch { cond, then_block, else_block, .. } => match cond {
                Operand::Copy(cp) | Operand::Move(cp)
                    if cp.is_plain_local() && !fn_mut_borrowed.contains(&cp.local) =>
                {
                    let is_then = then_block.0 == cur_id && else_block.0 != cur_id;
                    let is_else = else_block.0 == cur_id && then_block.0 != cur_id;
                    if is_then || is_else {
                        Some((cp.local, is_then, is_else))
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        };
        cur_bb = p;
    }
    false
}

/// Detects pure single-entry ascending loops of the form `while idx < slice.len()`
/// (where `slice` is invariant and `len` is reloaded/cast inside the header block),
/// recording exit edges where `idx <= slice.len()` is guaranteed.
fn compute_inv_len_exits(
    f: &Function,
    idx_map: &HashMap<u32, usize>,
    idom: &[Option<usize>],
    invariant: &[bool],
    existing: &[LoopBoundPlan],
    fn_mut_borrowed: &HashSet<LocalId>,
) -> Vec<InvLenExitPlan> {
    let n = f.blocks.len();
    let succs: Vec<Vec<usize>> = f
        .blocks
        .iter()
        .map(|b| block_succs(&b.terminator, idx_map))
        .collect();
    let mut preds = vec![Vec::new(); n];
    for (u, list) in succs.iter().enumerate() {
        for &v in list {
            preds[v].push(u);
        }
    }
    let claimed: HashSet<u32> = existing.iter().flat_map(|p| p.blocks.iter().copied()).collect();
    let mut out = Vec::new();
    for h in 0..n {
        if idom[h].is_none() || claimed.contains(&f.blocks[h].id.0) {
            continue;
        }
        let backedges: Vec<usize> = preds[h]
            .iter()
            .copied()
            .filter(|&p| dominates_idx(idom, h, p))
            .collect();
        if backedges.is_empty() {
            continue;
        }
        let external_preds: Vec<usize> = preds[h]
            .iter()
            .copied()
            .filter(|&p| !dominates_idx(idom, h, p) && idom[p].is_some())
            .collect();
        if external_preds.len() != 1 {
            continue;
        }
        let pre = external_preds[0];
        let Terminator::Branch { cond, then_block, .. } = &f.blocks[h].terminator else {
            continue;
        };
        let (Operand::Copy(cond_p) | Operand::Move(cond_p)) = cond else {
            continue;
        };
        if !cond_p.is_plain_local() {
            continue;
        }
        // Header must derive `limit_local` purely from `Len(inv_slice)` (+ optional U32->U64 cast)
        // and compare `idx_local < limit_local`.
        let mut len_tmps: HashMap<LocalId, LocalId> = HashMap::new();
        let mut cmp_pair = None;
        let mut pure = true;
        for s in &f.blocks[h].stmts {
            match s {
                Statement::Assign { place, rvalue, .. } if place.is_plain_local() => match rvalue {
                    Rvalue::Len(sp)
                        if sp.is_plain_local()
                            && invariant.get(sp.local.index()).copied().unwrap_or(false) =>
                    {
                        len_tmps.insert(place.local, sp.local);
                    }
                    Rvalue::Cast {
                        kind: slime_mir::CastKind::U32ToU64,
                        operand: Operand::Copy(sp) | Operand::Move(sp),
                    } if sp.is_plain_local() && len_tmps.contains_key(&sp.local) => {
                        let slid = len_tmps[&sp.local];
                        len_tmps.insert(place.local, slid);
                    }
                    Rvalue::Use(Operand::Copy(sp) | Operand::Move(sp)) if sp.is_plain_local() => {
                        if let Some(&slid) = len_tmps.get(&sp.local) {
                            len_tmps.insert(place.local, slid);
                        } else {
                            len_tmps.remove(&place.local);
                        }
                    }
                    Rvalue::BinaryOp { op: BinOp::Lt, lhs, rhs }
                        if place.local == cond_p.local =>
                    {
                        let (
                            Operand::Copy(lp) | Operand::Move(lp),
                            Operand::Copy(rp) | Operand::Move(rp),
                        ) = (lhs, rhs)
                        else {
                            pure = false;
                            break;
                        };
                        if lp.is_plain_local()
                            && rp.is_plain_local()
                            && len_tmps.contains_key(&rp.local)
                        {
                            cmp_pair = Some((lp.local, len_tmps[&rp.local]));
                        } else {
                            pure = false;
                        }
                    }
                    _ => {
                        pure = false;
                        break;
                    }
                },
                _ => {
                    pure = false;
                    break;
                }
            }
        }
        let Some((idx_local, slice_local)) = cmp_pair.filter(|_| pure) else {
            continue;
        };
        if !is_unsigned_idx_ty(&f.locals[idx_local.index()].ty) {
            continue;
        }
        // Gather natural loop body.
        let mut loop_set = HashSet::new();
        loop_set.insert(h);
        let mut stack = Vec::new();
        for be in backedges {
            if loop_set.insert(be) {
                stack.push(be);
            }
        }
        while let Some(cur) = stack.pop() {
            for &p in &preds[cur] {
                if loop_set.insert(p) {
                    stack.push(p);
                }
            }
        }
        let block_ids: HashSet<u32> = loop_set.iter().map(|&bi| f.blocks[bi].id.0).collect();
        let Some(&body_idx) = idx_map.get(&then_block.0) else {
            continue;
        };
        if !loop_set.contains(&body_idx)
            || loop_set
                .iter()
                .any(|&bi| bi != h && preds[bi].iter().any(|p| !loop_set.contains(p)))
        {
            continue;
        }
        // Verify `idx_local` only steps by `+1` and is never borrowed or written by a call.
        let mut valid = true;
        let mut write_counts: HashMap<LocalId, usize> = HashMap::new();
        let mut inc_tmps: HashSet<LocalId> = HashSet::new();
        let mut idx_mut_blocks: HashSet<usize> = HashSet::new();
        for &bi in &loop_set {
            for s in &f.blocks[bi].stmts {
                if stmt_borrows_mut(s, idx_local) {
                    valid = false;
                    break;
                }
                if let Statement::Assign { place, rvalue, .. } = s {
                    if place.is_plain_local() {
                        *write_counts.entry(place.local).or_insert(0) += 1;
                    }
                    if is_plus_one_rvalue(rvalue, idx_local) && place.is_plain_local() {
                        if place.local != idx_local {
                            inc_tmps.insert(place.local);
                        } else {
                            idx_mut_blocks.insert(bi);
                        }
                    } else if place_writes_local(place, idx_local) {
                        let ok_tmp = matches!(
                            rvalue,
                            Rvalue::Use(Operand::Copy(p) | Operand::Move(p))
                                if p.is_plain_local() && inc_tmps.contains(&p.local)
                        );
                        if !ok_tmp {
                            valid = false;
                            break;
                        }
                        idx_mut_blocks.insert(bi);
                    }
                } else {
                    for_each_stmt_written_local(s, |wl| {
                        if wl == idx_local {
                            valid = false;
                        }
                        *write_counts.entry(wl).or_insert(0) += 1;
                    });
                }
            }
            if matches!(&f.blocks[bi].terminator, Terminator::Call { dst: Some(d), .. } if d.local == idx_local) {
                valid = false;
            }
            if !valid {
                break;
            }
        }
        if !valid || inc_tmps.iter().any(|t| write_counts.get(t).copied().unwrap_or(0) != 1) {
            continue;
        }
        if !entry_le_inv_slice_len(f, pre, &preds, fn_mut_borrowed, idx_local, slice_local) {
            continue;
        }
        // Any exit edge from a block in `loop_set` that has NOT crossed an `idx_local`
        // mutation block (including header-false and short-circuit `&&` exits!) satisfies
        // `idx_local <= slice_local.len()`.
        let mut pre_inc: HashSet<usize> = HashSet::new();
        let mut q = vec![h];
        while let Some(cur) = q.pop() {
            if !pre_inc.insert(cur) || idx_mut_blocks.contains(&cur) {
                continue;
            }
            for &nx in &succs[cur] {
                if nx != h && loop_set.contains(&nx) {
                    q.push(nx);
                }
            }
        }
        let mut exit_edges = HashSet::new();
        for &bi in &pre_inc {
            if idx_mut_blocks.contains(&bi) {
                continue;
            }
            let bid = f.blocks[bi].id.0;
            let mut add = |tb: u32| {
                if !block_ids.contains(&tb) {
                    exit_edges.insert((bid, tb));
                }
            };
            match &f.blocks[bi].terminator {
                Terminator::Goto(t) => add(t.0),
                Terminator::Branch { then_block, else_block, .. } => {
                    add(then_block.0);
                    add(else_block.0);
                }
                Terminator::SwitchInt { targets, otherwise, .. } => {
                    for (_, t) in targets {
                        add(t.0);
                    }
                    add(otherwise.0);
                }
                Terminator::Call { next, .. } => add(next.0),
                Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
        if !exit_edges.is_empty() {
            out.push(InvLenExitPlan { slice_local, idx_local, exit_edges });
        }
    }
    out
}

/// Finds branch edges `(src_bb, dst_bb)` where an invariant slice's length is
/// statically guaranteed `!= 0` (e.g., `then` of `idx < s.len()` / `s.len() > idx`
/// / `s.len() != 0`, or `else` of `s.len() == 0`).
fn compute_len_nz_edges(
    f: &Function,
    invariant: &[bool],
    fn_mut_borrowed: &HashSet<LocalId>,
) -> HashMap<(u32, u32), Vec<LocalId>> {
    let mut out: HashMap<(u32, u32), Vec<LocalId>> = HashMap::new();
    for b in &f.blocks {
        let Terminator::Branch { cond, then_block, else_block, .. } = &b.terminator else {
            continue;
        };
        let (Operand::Copy(cp) | Operand::Move(cp)) = cond else {
            continue;
        };
        if !cp.is_plain_local() || then_block == else_block || fn_mut_borrowed.contains(&cp.local) {
            continue;
        }
        let mut len_tmps: HashMap<LocalId, LocalId> = HashMap::new();
        let mut pending_hit: Option<(u32, LocalId)> = None;
        for s in &b.stmts {
            if let Some(bl) = stmt_borrows_mut_local(s) {
                len_tmps.remove(&bl);
                if bl == cp.local {
                    pending_hit = None;
                }
            }
            if let Statement::Assign { place, rvalue, .. } = s {
                if place.local == cp.local {
                    pending_hit = None;
                }
                if !place.is_plain_local() || fn_mut_borrowed.contains(&place.local) {
                    len_tmps.remove(&place.local);
                    continue;
                }
                match rvalue {
                    Rvalue::Len(sp)
                        if sp.is_plain_local()
                            && invariant.get(sp.local.index()).copied().unwrap_or(false) =>
                    {
                        len_tmps.insert(place.local, sp.local);
                    }
                    Rvalue::Cast {
                        kind: slime_mir::CastKind::U32ToU64,
                        operand: Operand::Copy(sp) | Operand::Move(sp),
                    } if sp.is_plain_local() && len_tmps.contains_key(&sp.local) => {
                        let slid = len_tmps[&sp.local];
                        len_tmps.insert(place.local, slid);
                    }
                    Rvalue::Use(Operand::Copy(sp) | Operand::Move(sp)) if sp.is_plain_local() => {
                        if let Some(&slid) = len_tmps.get(&sp.local) {
                            len_tmps.insert(place.local, slid);
                        } else {
                            len_tmps.remove(&place.local);
                        }
                    }
                    Rvalue::BinaryOp { op, lhs, rhs } if place.local == cp.local => {
                        let len_of = |o: &Operand| match o {
                            Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
                                len_tmps.get(&p.local).copied()
                            }
                            _ => None,
                        };
                        let is_zero = |o: &Operand| {
                            matches!(o, Operand::Const(ConstValue::U32(0) | ConstValue::U64(0)))
                        };
                        let is_uns = |o: &Operand| match o {
                            Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
                                is_unsigned_idx_ty(&f.locals[p.local.index()].ty)
                            }
                            Operand::Const(ConstValue::U32(_) | ConstValue::U64(_)) => true,
                            _ => false,
                        };
                        pending_hit = match op {
                            BinOp::Lt if is_uns(lhs) => len_of(rhs).map(|s| (then_block.0, s)),
                            BinOp::Gt if is_uns(rhs) => len_of(lhs).map(|s| (then_block.0, s)),
                            BinOp::Ne if is_zero(rhs) => len_of(lhs).map(|s| (then_block.0, s)),
                            BinOp::Ne if is_zero(lhs) => len_of(rhs).map(|s| (then_block.0, s)),
                            BinOp::Eq if is_zero(rhs) => len_of(lhs).map(|s| (else_block.0, s)),
                            BinOp::Eq if is_zero(lhs) => len_of(rhs).map(|s| (else_block.0, s)),
                            _ => None,
                        };
                        len_tmps.remove(&place.local);
                    }
                    _ => {
                        len_tmps.remove(&place.local);
                    }
                }
            } else {
                for_each_stmt_written_local(s, |wl| {
                    len_tmps.remove(&wl);
                    if wl == cp.local {
                        pending_hit = None;
                    }
                });
            }
        }
        if let Some((dst, slid)) = pending_hit {
            out.entry((b.id.0, dst)).or_default().push(slid);
        }
    }
    out
}

fn entry_le_inv_slice_len(
    f: &Function,
    pre: usize,
    preds: &[Vec<usize>],
    fn_mut_borrowed: &HashSet<LocalId>,
    x: LocalId,
    slice_local: LocalId,
) -> bool {
    let mut cur_x = x;
    let mut cur_bb = pre;
    let mut visited: HashSet<usize> = HashSet::new();
    for _ in 0..6 {
        if !visited.insert(cur_bb) || fn_mut_borrowed.contains(&cur_x) {
            return false;
        }
        let b = &f.blocks[cur_bb];
        let mut resolved_zero = false;
        let mut invalidated = false;
        for s in b.stmts.iter().rev() {
            if stmt_borrows_mut(s, cur_x) {
                return false;
            }
            let mut wrote_cur_x = false;
            for_each_stmt_written_local(s, |wl| {
                if wl == cur_x {
                    wrote_cur_x = true;
                }
            });
            if wrote_cur_x {
                match s {
                    Statement::Assign {
                        place,
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0) | ConstValue::U64(0))),
                        ..
                    } if place.is_plain_local() => {
                        resolved_zero = true;
                        break;
                    }
                    Statement::Assign {
                        place,
                        rvalue: Rvalue::Use(Operand::Copy(src) | Operand::Move(src)),
                        ..
                    } if place.is_plain_local()
                        && src.is_plain_local()
                        && !fn_mut_borrowed.contains(&src.local) =>
                    {
                        cur_x = src.local;
                    }
                    _ => {
                        invalidated = true;
                        break;
                    }
                }
            }
        }
        if resolved_zero {
            return true;
        }
        if invalidated || preds[cur_bb].len() != 1 {
            return false;
        }
        let p = preds[cur_bb][0];
        let pb = &f.blocks[p];
        if matches!(&pb.terminator, Terminator::Call { dst: Some(d), .. } if d.local == cur_x) {
            return false;
        }
        let cur_id = b.id.0;
        if let Terminator::Branch { cond, then_block, else_block, .. } = &pb.terminator {
            let (Operand::Copy(cp) | Operand::Move(cp)) = cond else {
                return false;
            };
            if cp.is_plain_local() && !fn_mut_borrowed.contains(&cp.local) {
                let is_then = then_block.0 == cur_id && else_block.0 != cur_id;
                if is_then {
                    // Single forward pass so `cp` only matches `len_tmps` live at `cp`'s write,
                    // and any later write/borrow/drop of `cp` or `cur_x` clears `matched`.
                    let mut len_tmps: HashSet<LocalId> = HashSet::new();
                    let mut matched = false;
                    for s in &pb.stmts {
                        if let Some(bl) = stmt_borrows_mut_local(s) {
                            len_tmps.remove(&bl);
                            if bl == cur_x || bl == cp.local {
                                matched = false;
                            }
                        }
                        if let Statement::Assign { place, rvalue, .. } = s {
                            if place.local == cp.local {
                                matched = if place.is_plain_local() && place.local != cur_x {
                                    match rvalue {
                                        Rvalue::BinaryOp { op, lhs, rhs } => {
                                            let pl = |o: &Operand| match o {
                                                Operand::Copy(q) | Operand::Move(q)
                                                    if q.is_plain_local() =>
                                                {
                                                    Some(q.local)
                                                }
                                                _ => None,
                                            };
                                            matches!(
                                                (op, pl(lhs), pl(rhs)),
                                                (BinOp::Lt | BinOp::Le, Some(a), Some(c))
                                                    if a == cur_x && len_tmps.contains(&c)
                                            ) || matches!(
                                                (op, pl(lhs), pl(rhs)),
                                                (BinOp::Gt | BinOp::Ge, Some(a), Some(c))
                                                    if len_tmps.contains(&a) && c == cur_x
                                            )
                                        }
                                        _ => false,
                                    }
                                } else {
                                    false
                                };
                            }
                            if place.local == cur_x {
                                matched = false;
                            }
                            if !place.is_plain_local() || fn_mut_borrowed.contains(&place.local) {
                                len_tmps.remove(&place.local);
                            } else {
                                match rvalue {
                                    Rvalue::Len(sp)
                                        if sp.is_plain_local() && sp.local == slice_local =>
                                    {
                                        len_tmps.insert(place.local);
                                    }
                                    Rvalue::Cast {
                                        kind: slime_mir::CastKind::U32ToU64,
                                        operand: Operand::Copy(sp) | Operand::Move(sp),
                                    } if sp.is_plain_local() && len_tmps.contains(&sp.local) => {
                                        len_tmps.insert(place.local);
                                    }
                                    Rvalue::Use(Operand::Copy(sp) | Operand::Move(sp))
                                        if sp.is_plain_local() && len_tmps.contains(&sp.local) =>
                                    {
                                        len_tmps.insert(place.local);
                                    }
                                    _ => {
                                        len_tmps.remove(&place.local);
                                    }
                                }
                            }
                        } else {
                            for_each_stmt_written_local(s, |wl| {
                                len_tmps.remove(&wl);
                                if wl == cur_x || wl == cp.local {
                                    matched = false;
                                }
                            });
                        }
                    }
                    if matched {
                        return true;
                    }
                }
            }
        }
        cur_bb = p;
    }
    false
}

fn block_succs(term: &Terminator, idx_map: &HashMap<u32, usize>) -> Vec<usize> {
    let push = |id: u32, out: &mut Vec<usize>| {
        if let Some(&i) = idx_map.get(&id) {
            out.push(i);
        }
    };
    let mut out = Vec::new();
    match term {
        Terminator::Goto(b) => push(b.0, &mut out),
        Terminator::Branch { then_block, else_block, .. } => {
            push(then_block.0, &mut out);
            push(else_block.0, &mut out);
        }
        Terminator::SwitchInt { targets, otherwise, .. } => {
            for (_, b) in targets {
                push(b.0, &mut out);
            }
            push(otherwise.0, &mut out);
        }
        Terminator::Call { next, .. } => push(next.0, &mut out),
        Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
    }
    out
}

fn compute_idom(f: &Function, idx_map: &HashMap<u32, usize>) -> Vec<Option<usize>> {
    let n = f.blocks.len();
    let Some(&entry) = idx_map.get(&f.entry_block.0) else {
        return vec![None; n];
    };
    let succs: Vec<Vec<usize>> = f
        .blocks
        .iter()
        .map(|b| block_succs(&b.terminator, idx_map))
        .collect();
    let mut preds = vec![Vec::new(); n];
    for (u, list) in succs.iter().enumerate() {
        for &v in list {
            preds[v].push(u);
        }
    }
    // Iterative DFS postorder -> reverse postorder.
    let mut visited = vec![false; n];
    let mut postorder = Vec::with_capacity(n);
    let mut stack = vec![(entry, 0usize)];
    visited[entry] = true;
    while let Some((u, next_i)) = stack.last_mut() {
        let u = *u;
        if *next_i < succs[u].len() {
            let v = succs[u][*next_i];
            *next_i += 1;
            if !visited[v] {
                visited[v] = true;
                stack.push((v, 0));
            }
        } else {
            postorder.push(u);
            stack.pop();
        }
    }
    let mut rpo = postorder;
    rpo.reverse();
    let mut rpo_rank = vec![usize::MAX; n];
    for (rank, &b) in rpo.iter().enumerate() {
        rpo_rank[b] = rank;
    }

    let mut idom = vec![None; n];
    idom[entry] = Some(entry);
    let intersect = |idom: &[Option<usize>], mut a: usize, mut b: usize| -> usize {
        while a != b {
            while rpo_rank[a] > rpo_rank[b] {
                a = idom[a].unwrap_or(entry);
            }
            while rpo_rank[b] > rpo_rank[a] {
                b = idom[b].unwrap_or(entry);
            }
        }
        a
    };
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &rpo {
            if b == entry {
                continue;
            }
            let mut new_idom = None;
            for &p in &preds[b] {
                if idom[p].is_none() {
                    continue;
                }
                new_idom = Some(match new_idom {
                    None => p,
                    Some(cur) => intersect(&idom, cur, p),
                });
            }
            if new_idom != idom[b] {
                idom[b] = new_idom;
                changed = true;
            }
        }
    }
    idom
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_mir::{Span, Type};

    fn span() -> Span {
        Span::synthetic()
    }

    fn assign(dst: LocalId, rvalue: Rvalue) -> Statement {
        Statement::Assign { place: Place::local(dst), rvalue, span: span() }
    }

    fn copy(l: LocalId) -> Operand {
        Operand::Copy(Place::local(l))
    }

    fn u64_const(v: u64) -> Operand {
        Operand::Const(ConstValue::U64(v))
    }

    #[test]
    fn len_nz_edges_clears_pending_hit_on_cond_overwrite_borrow_or_drop() {
        let mut f = Function::new("t", Type::Unit, span());
        let s = f.add_local("s", Type::Slice { elem: Box::new(Type::U32), mutable: false }, false, span());
        let idx = f.add_local("idx", Type::U64, false, span());
        let l = f.add_local("l", Type::U64, false, span());
        let c = f.add_local("c", Type::Bool, true, span());
        let other = f.add_local("other", Type::Bool, false, span());
        let r = f.add_local("r", Type::Ref { inner: Box::new(Type::Bool), mutable: true }, false, span());
        f.param_count = 3;
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let inv = vec![true, false, false, false, false, false];
        let br = Terminator::Branch { cond: copy(c), then_block: b1, else_block: b2, span: span() };
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: span() });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: span() });

        // Positive baseline: l = s.len(); c = idx < l; br c
        f.block_mut(b0).stmts = vec![
            assign(l, Rvalue::Len(Place::local(s))),
            assign(c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy(idx), rhs: copy(l) }),
        ];
        f.block_mut(b0).set_term(br.clone());
        let edges = compute_len_nz_edges(&f, &inv, &compute_fn_mut_borrowed(&f));
        assert_eq!(edges.get(&(b0.0, b1.0)), Some(&vec![s]));

        // Overwrite with Use(other) must clear pending_hit.
        f.block_mut(b0).stmts.push(assign(c, Rvalue::Use(copy(other))));
        assert!(compute_len_nz_edges(&f, &inv, &compute_fn_mut_borrowed(&f)).is_empty());

        // Overwrite with Drop must clear pending_hit.
        f.block_mut(b0).stmts.pop();
        f.block_mut(b0).stmts.push(Statement::Drop { place: Place::local(c), span: span() });
        assert!(compute_len_nz_edges(&f, &inv, &compute_fn_mut_borrowed(&f)).is_empty());

        // Mutable borrow of cond must clear pending_hit.
        f.block_mut(b0).stmts.pop();
        f.block_mut(b0).stmts.push(assign(r, Rvalue::Borrow { place: Place::local(c), mutable: true }));
        assert!(compute_len_nz_edges(&f, &inv, &compute_fn_mut_borrowed(&f)).is_empty());
    }

    #[test]
    fn entry_le_limit_rejects_mut_borrow_and_stale_limit_alias_or_checked_sub() {
        let mut f = Function::new("t", Type::Unit, span());
        let a = f.add_local("a", Type::U64, true, span());
        let lim = f.add_local("lim", Type::U64, true, span());
        let x = f.add_local("x", Type::U64, true, span());
        let d = f.add_local("d", Type::U64, false, span());
        let r = f.add_local("r", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, span());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Goto(b1));
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: span() });
        let preds = vec![vec![], vec![0]];

        // Bug 2: x = 0; r = &mut x; *r = 100 must NOT prove x <= lim.
        f.block_mut(b0).stmts = vec![
            assign(x, Rvalue::Use(u64_const(0))),
            assign(r, Rvalue::Borrow { place: Place::local(x), mutable: true }),
            Statement::Assign {
                place: Place { local: r, projections: vec![Projection::Deref] },
                rvalue: Rvalue::Use(u64_const(100)),
                span: span(),
            },
        ];
        assert!(!entry_le_limit(&f, 0, &preds, &compute_fn_mut_borrowed(&f), x, lim));

        // Bug 2b: x = 0; r = &mut x; lim = x; *r = 100 must NOT prove x <= lim.
        f.block_mut(b0).stmts = vec![
            assign(x, Rvalue::Use(u64_const(0))),
            assign(r, Rvalue::Borrow { place: Place::local(x), mutable: true }),
            assign(lim, Rvalue::Use(copy(x))),
            Statement::Assign {
                place: Place { local: r, projections: vec![Projection::Deref] },
                rvalue: Rvalue::Use(u64_const(100)),
                span: span(),
            },
        ];
        assert!(!entry_le_limit(&f, 0, &preds, &compute_fn_mut_borrowed(&f), x, lim));

        // Bug 3a: a = 4; lim = a; a = 1000; d = a - x must NOT prove x <= lim.
        f.block_mut(b0).stmts = vec![
            assign(a, Rvalue::Use(u64_const(4))),
            assign(lim, Rvalue::Use(copy(a))),
            assign(a, Rvalue::Use(u64_const(1000))),
            assign(d, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: copy(a), rhs: copy(x) }),
        ];
        assert!(!entry_le_limit(&f, 0, &preds, &compute_fn_mut_borrowed(&f), x, lim));

        // Bug 3b: a = 4; lim = a; a = 1000; x = a must NOT prove x <= lim.
        f.block_mut(b0).stmts = vec![
            assign(a, Rvalue::Use(u64_const(4))),
            assign(lim, Rvalue::Use(copy(a))),
            assign(a, Rvalue::Use(u64_const(1000))),
            assign(x, Rvalue::Use(copy(a))),
        ];
        assert!(!entry_le_limit(&f, 0, &preds, &compute_fn_mut_borrowed(&f), x, lim));

        // Bug 3c: lim = lim - x overwrites lim and must NOT prove x <= lim.
        f.block_mut(b0).stmts = vec![
            assign(lim, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: copy(lim), rhs: copy(x) }),
        ];
        assert!(!entry_le_limit(&f, 0, &preds, &compute_fn_mut_borrowed(&f), x, lim));

        // Positive check: x = a; lim = a (order-independent VN) proves x <= lim.
        f.block_mut(b0).stmts = vec![
            assign(x, Rvalue::Use(copy(a))),
            assign(lim, Rvalue::Use(copy(a))),
        ];
        assert!(entry_le_limit(&f, 0, &preds, &compute_fn_mut_borrowed(&f), x, lim));

        // Positive check: valid CheckedSub `d = lim - x` in pred proves x <= lim.
        f.block_mut(b0).stmts = vec![
            assign(d, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: copy(lim), rhs: copy(x) }),
        ];
        f.block_mut(b1).stmts.clear();
        assert!(entry_le_limit(&f, 1, &preds, &compute_fn_mut_borrowed(&f), x, lim));
    }

    #[test]
    fn entry_le_inv_slice_len_enforces_stmt_order_and_mut_borrow() {
        let mut f = Function::new("t", Type::Unit, span());
        let s = f.add_local("s", Type::Slice { elem: Box::new(Type::U32), mutable: false }, false, span());
        let idx = f.add_local("idx", Type::U64, true, span());
        let l = f.add_local("l", Type::U64, true, span());
        let c = f.add_local("c", Type::Bool, true, span());
        let r = f.add_local("r", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, span());
        let pb = f.add_block();
        let pre = f.add_block();
        let exit = f.add_block();
        f.block_mut(pb).set_term(Terminator::Branch { cond: copy(c), then_block: pre, else_block: exit, span: span() });
        f.block_mut(pre).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: span() });
        f.block_mut(exit).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: span() });
        let preds = vec![vec![], vec![0], vec![0]];

        // Bug 4a: l = 1000; c = idx < l; l = s.len() must NOT prove idx <= s.len().
        f.block_mut(pb).stmts = vec![
            assign(l, Rvalue::Use(u64_const(1000))),
            assign(c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy(idx), rhs: copy(l) }),
            assign(l, Rvalue::Len(Place::local(s))),
        ];
        assert!(!entry_le_inv_slice_len(&f, 1, &preds, &compute_fn_mut_borrowed(&f), idx, s));

        // Bug 4b: l = s.len(); c = idx < l; r = &mut idx; *r = 1000 must NOT prove idx <= s.len().
        f.block_mut(pb).stmts = vec![
            assign(l, Rvalue::Len(Place::local(s))),
            assign(c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy(idx), rhs: copy(l) }),
            assign(r, Rvalue::Borrow { place: Place::local(idx), mutable: true }),
            Statement::Assign {
                place: Place { local: r, projections: vec![Projection::Deref] },
                rvalue: Rvalue::Use(u64_const(1000)),
                span: span(),
            },
        ];
        assert!(!entry_le_inv_slice_len(&f, 1, &preds, &compute_fn_mut_borrowed(&f), idx, s));

        // Bug 4c: l = s.len(); c = idx < l; c = true must NOT prove idx <= s.len().
        f.block_mut(pb).stmts = vec![
            assign(l, Rvalue::Len(Place::local(s))),
            assign(c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy(idx), rhs: copy(l) }),
            assign(c, Rvalue::Use(Operand::Const(ConstValue::Bool(true)))),
        ];
        assert!(!entry_le_inv_slice_len(&f, 1, &preds, &compute_fn_mut_borrowed(&f), idx, s));

        // Positive check: l = s.len(); c = idx < l proves idx <= s.len() on `then`.
        f.block_mut(pb).stmts = vec![
            assign(l, Rvalue::Len(Place::local(s))),
            assign(c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy(idx), rhs: copy(l) }),
        ];
        assert!(entry_le_inv_slice_len(&f, 1, &preds, &compute_fn_mut_borrowed(&f), idx, s));
    }

    #[test]
    fn swap_and_columns_with_at_invalidate_slice_dom_facts() {
        let mut f = Function::new("t", Type::Unit, span());
        let s = f.add_local("s", Type::Slice { elem: Box::new(Type::U32), mutable: false }, false, span());
        let s2 = f.add_local("s2", Type::Slice { elem: Box::new(Type::U32), mutable: false }, false, span());
        let idx = f.add_local("idx", Type::U64, true, span());
        let lim = f.add_local("lim", Type::U64, true, span());
        let l = f.add_local("l", Type::U64, true, span());
        let c = f.add_local("c", Type::Bool, true, span());
        let other = f.add_local("other", Type::Bool, true, span());
        let cols = f.add_local("cols", Type::Columns(slime_mir::ElemTypeId(0)), false, span());
        f.param_count = 2;
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let br = Terminator::Branch { cond: copy(c), then_block: b1, else_block: b2, span: span() };
        f.block_mut(b0).set_term(br);
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: span() });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: span() });
        let preds = vec![vec![], vec![0], vec![0]];
        let inv = vec![true, true, false, false, false, false, false, false];
        let swap = |a: LocalId, b: LocalId| Statement::Swap {
            a: Place::local(a),
            b: Place::local(b),
            span: span(),
        };
        let with_at = |dst: LocalId| Statement::ColumnsWithAt {
            columns: Place::local(cols),
            index: u64_const(0),
            mutable: false,
            callback: FuncId(0),
            extra_args: vec![],
            dst: Some(Place::local(dst)),
            span: span(),
        };

        // `compute_invariant_slice_locals`: Swap/ColumnsWithAt writing slice header invalidates it.
        let m = Module::new("t");
        f.block_mut(b0).stmts = vec![swap(s2, s)];
        let inv_swap = compute_invariant_slice_locals(&m, &f);
        assert!(!inv_swap[s.index()] && !inv_swap[s2.index()]);
        f.block_mut(b0).stmts = vec![with_at(s)];
        let inv_cb = compute_invariant_slice_locals(&m, &f);
        assert!(!inv_cb[s.index()] && inv_cb[s2.index()]);

        // `len_nz_edges`: Swap/ColumnsWithAt overwriting cond invalidates pending_hit.
        let base_len_nz = vec![
            assign(l, Rvalue::Len(Place::local(s))),
            assign(c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy(idx), rhs: copy(l) }),
        ];
        f.block_mut(b0).stmts = base_len_nz.clone();
        assert_eq!(
            compute_len_nz_edges(&f, &inv, &compute_fn_mut_borrowed(&f)).get(&(b0.0, b1.0)),
            Some(&vec![s])
        );
        for killer in [swap(other, c), with_at(c)] {
            let mut stmts = base_len_nz.clone();
            stmts.push(killer);
            f.block_mut(b0).stmts = stmts;
            assert!(compute_len_nz_edges(&f, &inv, &compute_fn_mut_borrowed(&f)).is_empty());
        }

        // `entry_le_limit`: forward VN and backward walk reject Swap/ColumnsWithAt overwriting `idx` or `lim`.
        for killer in [swap(lim, idx), with_at(idx)] {
            f.block_mut(b0).stmts = vec![assign(idx, Rvalue::Use(u64_const(0))), killer];
            assert!(!entry_le_limit(&f, 0, &preds, &compute_fn_mut_borrowed(&f), idx, lim));
        }

        // `entry_le_inv_slice_len`: forward check in pred rejects Swap/ColumnsWithAt overwriting `idx` or `c`.
        for killer in [swap(lim, idx), swap(other, c), with_at(idx), with_at(c)] {
            let mut stmts = base_len_nz.clone();
            stmts.push(killer);
            f.block_mut(b0).stmts = stmts;
            assert!(!entry_le_inv_slice_len(&f, 1, &preds, &compute_fn_mut_borrowed(&f), idx, s));
        }
    }
}
