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
        | Statement::TableTake { dst: place, .. }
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

mod edges;
mod plans;

use edges::*;
use plans::*;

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
