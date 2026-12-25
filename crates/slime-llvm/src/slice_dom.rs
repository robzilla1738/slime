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

use std::collections::HashMap;

use slime_mir::{
    FuncId, Function, LocalId, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
    Type,
};

pub(crate) type SliceHeaderTriple = (String, String, String);

pub(crate) struct SliceDom {
    /// Immediate dominator indexed by `block_index[id.0]`.
    idom: Vec<Option<usize>>,
    block_index: HashMap<u32, usize>,
    invariant: Vec<bool>,
    /// Per invariant slice local: validated `(def_block, (data_p, len_i64, len_i32))` entries.
    validated: HashMap<LocalId, Vec<(u32, SliceHeaderTriple)>>,
}

impl SliceDom {
    pub(crate) fn new(m: &Module, f: &Function) -> Self {
        let mut block_index = HashMap::with_capacity(f.blocks.len());
        for (i, b) in f.blocks.iter().enumerate() {
            block_index.insert(b.id.0, i);
        }
        let idom = compute_idom(f, &block_index);
        let invariant = compute_invariant_slice_locals(m, f);
        Self {
            idom,
            block_index,
            invariant,
            validated: HashMap::new(),
        }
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
