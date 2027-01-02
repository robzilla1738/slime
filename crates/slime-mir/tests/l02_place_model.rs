#![allow(clippy::unwrap_used, missing_docs)]
//! L02 finite independent place model compared against `slime-mir`'s borrow
//! checker on a bounded exhaustive corpus and 100,000 generated edits.
//!
//! The model represents storage as flat atomic cells (`Scalar`, `Field`, `Elem`)
//! and each holder's borrows as explicit finite sets of `(Cell, is_mut)` plus
//! parent reborrow links — sharing no code with `slime_mir::borrow`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use slime_mir::*;

fn sp(i: u32) -> Span {
    Span::new(0, i, i + 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Cell {
    Scalar(usize),
    Field(usize, usize),
    Elem(usize, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Holder {
    Local(usize),
    Field(usize, usize),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Cap {
    cell: Cell,
    mutable: bool,
    /// Holder slot from which this capability was directly reborrowed (for deref checks).
    parent: Option<Holder>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotState {
    Init,
    Moved,
    MaybeMoved,
}

impl SlotState {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Init, Self::Init) => Self::Init,
            (Self::Moved, Self::Moved) => Self::Moved,
            _ => Self::MaybeMoved,
        }
    }
}

#[derive(Clone, Debug)]
enum Op {
    BorrowScalar { dst: usize, target: usize, mutable: bool },
    Reborrow { dst: usize, src: usize, mutable: bool },
    ReadOwner { target: usize },
    WriteOwner { target: usize, val: u32 },
    ReadDeref { holder: usize },
    WriteDeref { holder: usize, val: u32 },
    Subslice { dst: usize, src: usize, start: u64, end: u64, mutable: bool },
    SubsliceFromSlice { dst: usize, src: usize, start: u64, end: u64, mutable: bool },
    SliceLen { slice: usize },
    MakeRefPair { dst: usize, r0: usize, r1: usize },
    CallPair { a: RefArg, b: RefArg },
    MoveField { dst: usize, tuple: usize, field: usize },
    RestoreField { tuple: usize, field: usize, src: usize },
    ReadField { tuple: usize, field: usize },
    TableInsert { table: usize, val: usize },
    TableGet { dst: usize, table: usize },
    Swap { a: usize, b: usize },
    Branch { cond: usize, then_ops: Vec<Op>, else_ops: Vec<Op> },
}

#[derive(Clone, Copy, Debug)]
enum RefArg {
    PairField(usize, usize),
    Owner(usize),
}

#[derive(Clone, Debug)]
struct Spec {
    /// Local kinds for `0..locals.len()`.
    locals: Vec<LocalKind>,
    ops: Vec<Op>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalKind {
    ScalarParam,
    Arr4Param,
    PairNonCopyParam,
    BoolParam,
    RefMut,
    RefImm,
    SliceMut,
    SliceImm,
    RefPair,
    NonCopyLocal,
    TableRefImm,
}

#[derive(Clone, Debug, Default)]
struct ModelState {
    cells: BTreeMap<Cell, SlotState>,
    holders: BTreeMap<Holder, BTreeSet<Cap>>,
}

impl ModelState {
    fn join(&mut self, other: &Self) {
        for (&cell, &st) in &other.cells {
            let entry = self.cells.entry(cell).or_insert(SlotState::Moved);
            *entry = entry.join(st);
        }
        for (&h, caps) in &other.holders {
            self.holders.entry(h).or_default().extend(caps.iter().cloned());
        }
    }

    fn holder_has_mut_on(&self, cell: Cell, live: &BTreeSet<Holder>, skip: Option<Holder>) -> bool {
        live.iter().any(|h| {
            Some(*h) != skip
                && self
                    .holders
                    .get(h)
                    .is_some_and(|cs| cs.iter().any(|c| c.cell == cell && c.mutable))
        })
    }

    fn holder_has_any_on(&self, cell: Cell, live: &BTreeSet<Holder>, skip: Option<Holder>) -> bool {
        live.iter().any(|h| {
            Some(*h) != skip
                && self
                    .holders
                    .get(h)
                    .is_some_and(|cs| cs.iter().any(|c| c.cell == cell))
        })
    }

    fn child_reborrow_conflict(
        &self,
        parent: Holder,
        need_write: bool,
        live: &BTreeSet<Holder>,
    ) -> bool {
        live.iter().any(|h| {
            self.holders.get(h).is_some_and(|cs| {
                cs.iter()
                    .any(|c| c.parent == Some(parent) && (need_write || c.mutable))
            })
        })
    }
}

fn op_reads(op: &Op, out: &mut BTreeSet<Holder>) {
    match op {
        Op::Reborrow { src, .. }
        | Op::ReadDeref { holder: src }
        | Op::WriteDeref { holder: src, .. }
        | Op::SubsliceFromSlice { src, .. }
        | Op::SliceLen { slice: src }
        | Op::TableGet { table: src, .. } => {
            out.insert(Holder::Local(*src));
        }
        Op::MakeRefPair { r0, r1, .. } => {
            out.insert(Holder::Local(*r0));
            out.insert(Holder::Local(*r1));
        }
        Op::CallPair { a, b } => {
            for arg in [a, b] {
                if let RefArg::PairField(p, f) = arg {
                    out.insert(Holder::Field(*p, *f));
                }
            }
        }
        Op::TableInsert { table, val } => {
            out.insert(Holder::Local(*table));
            out.insert(Holder::Local(*val));
        }
        Op::Swap { a, b } => {
            out.insert(Holder::Local(*a));
            out.insert(Holder::Local(*b));
        }
        Op::Branch { then_ops, else_ops, .. } => {
            for sub in then_ops.iter().chain(else_ops) {
                op_reads(sub, out);
            }
        }
        _ => {}
    }
}

fn op_kills(op: &Op, out: &mut BTreeSet<Holder>) {
    match op {
        Op::BorrowScalar { dst, .. }
        | Op::Reborrow { dst, .. }
        | Op::Subslice { dst, .. }
        | Op::SubsliceFromSlice { dst, .. }
        | Op::TableGet { dst, .. } => {
            out.insert(Holder::Local(*dst));
        }
        Op::MakeRefPair { dst, .. } => {
            out.insert(Holder::Field(*dst, 0));
            out.insert(Holder::Field(*dst, 1));
        }
        Op::CallPair { a, b } => {
            for arg in [a, b] {
                if let RefArg::PairField(p, f) = arg {
                    out.insert(Holder::Field(*p, *f));
                }
            }
        }
        _ => {}
    }
}

fn compute_live_after(ops: &[Op], after_end: &BTreeSet<Holder>) -> Vec<BTreeSet<Holder>> {
    let mut result = vec![BTreeSet::new(); ops.len()];
    let mut live = after_end.clone();
    for (i, op) in ops.iter().enumerate().rev() {
        result[i] = live.clone();
        match op {
            Op::Branch { then_ops, else_ops, .. } => {
                let mut then_live = live.clone();
                if let Some(first) = compute_live_after(then_ops, &live).first() {
                    let mut tmp = first.clone();
                    if let Some(op0) = then_ops.first() {
                        let mut k = BTreeSet::new();
                        op_kills(op0, &mut k);
                        for h in k {
                            tmp.remove(&h);
                        }
                        op_reads(op0, &mut tmp);
                    }
                    then_live = tmp;
                }
                let mut else_live = live.clone();
                if let Some(first) = compute_live_after(else_ops, &live).first() {
                    let mut tmp = first.clone();
                    if let Some(op0) = else_ops.first() {
                        let mut k = BTreeSet::new();
                        op_kills(op0, &mut k);
                        for h in k {
                            tmp.remove(&h);
                        }
                        op_reads(op0, &mut tmp);
                    }
                    else_live = tmp;
                }
                live = then_live;
                live.extend(else_live);
            }
            _ => {
                let mut kills = BTreeSet::new();
                op_kills(op, &mut kills);
                for h in kills {
                    live.remove(&h);
                }
                op_reads(op, &mut live);
            }
        }
    }
    result
}

fn check_model_ops(
    spec: &Spec,
    ops: &[Op],
    state: &mut ModelState,
    live_after: &[BTreeSet<Holder>],
) -> bool {
    for (i, op) in ops.iter().enumerate() {
        let live = &live_after[i];
        match op {
            Op::BorrowScalar { dst, target, mutable } => {
                let cell = Cell::Scalar(*target);
                if state.cells.get(&cell) != Some(&SlotState::Init) {
                    return false;
                }
                let conflict = if *mutable {
                    state.holder_has_any_on(cell, live, Some(Holder::Local(*dst)))
                } else {
                    state.holder_has_mut_on(cell, live, Some(Holder::Local(*dst)))
                };
                if conflict {
                    return false;
                }
                state.holders.insert(
                    Holder::Local(*dst),
                    BTreeSet::from([Cap {
                        cell,
                        mutable: *mutable,
                        parent: None,
                    }]),
                );
                state.cells.insert(Cell::Scalar(*dst), SlotState::Init);
            }
            Op::Reborrow { dst, src, mutable } => {
                if state.cells.get(&Cell::Scalar(*src)) != Some(&SlotState::Init) {
                    return false;
                }
                let Some(src_caps) = state.holders.get(&Holder::Local(*src)).cloned() else {
                    return false;
                };
                if *mutable && spec.locals[*src] != LocalKind::RefMut {
                    return false;
                }
                for cap in &src_caps {
                    let conflict = if *mutable {
                        state.holder_has_any_on(cap.cell, live, Some(Holder::Local(*src)))
                    } else {
                        state.holder_has_mut_on(cap.cell, live, Some(Holder::Local(*src)))
                    };
                    if conflict {
                        return false;
                    }
                }
                if state.child_reborrow_conflict(Holder::Local(*src), *mutable, live) {
                    return false;
                }
                let next: BTreeSet<_> = src_caps
                    .into_iter()
                    .map(|c| Cap {
                        cell: c.cell,
                        mutable: *mutable,
                        parent: Some(Holder::Local(*src)),
                    })
                    .collect();
                state.holders.insert(Holder::Local(*dst), next);
                state.cells.insert(Cell::Scalar(*dst), SlotState::Init);
            }
            Op::ReadOwner { target } => {
                let cell = Cell::Scalar(*target);
                if state.cells.get(&cell) != Some(&SlotState::Init) {
                    return false;
                }
                if state.holder_has_mut_on(cell, live, None) {
                    return false;
                }
            }
            Op::WriteOwner { target, .. } => {
                let cell = Cell::Scalar(*target);
                if state.holder_has_any_on(cell, live, None) {
                    return false;
                }
                state.cells.insert(cell, SlotState::Init);
            }
            Op::ReadDeref { holder } => {
                if state.cells.get(&Cell::Scalar(*holder)) != Some(&SlotState::Init) {
                    return false;
                }
                if state.child_reborrow_conflict(Holder::Local(*holder), false, live) {
                    return false;
                }
            }
            Op::WriteDeref { holder, .. } => {
                if state.cells.get(&Cell::Scalar(*holder)) != Some(&SlotState::Init) {
                    return false;
                }
                if spec.locals[*holder] != LocalKind::RefMut {
                    return false;
                }
                if state.child_reborrow_conflict(Holder::Local(*holder), true, live) {
                    return false;
                }
            }
            Op::Subslice { dst, src, start, end, mutable } => {
                let mut caps = BTreeSet::new();
                for k in (*start as usize)..(*end as usize) {
                    let cell = Cell::Elem(*src, k);
                    let conflict = if *mutable {
                        state.holder_has_any_on(cell, live, Some(Holder::Local(*dst)))
                    } else {
                        state.holder_has_mut_on(cell, live, Some(Holder::Local(*dst)))
                    };
                    if conflict {
                        return false;
                    }
                    caps.insert(Cap {
                        cell,
                        mutable: *mutable,
                        parent: None,
                    });
                }
                state.holders.insert(Holder::Local(*dst), caps);
                state.cells.insert(Cell::Scalar(*dst), SlotState::Init);
            }
            Op::SubsliceFromSlice { dst, src, start, end, mutable } => {
                let Some(src_caps) = state.holders.get(&Holder::Local(*src)).cloned() else {
                    return false;
                };
                if src_caps.is_empty() {
                    return false;
                }
                // Reconstruct contiguous base range of the flat Elem set.
                let mut base_owner = None;
                let mut lo = usize::MAX;
                for c in &src_caps {
                    if let Cell::Elem(o, idx) = c.cell {
                        base_owner = Some(o);
                        lo = lo.min(idx);
                    }
                }
                let Some(owner) = base_owner else { return false };
                let mut caps = BTreeSet::new();
                for k in (lo + *start as usize)..(lo + *end as usize) {
                    let cell = Cell::Elem(owner, k);
                    let conflict = if *mutable {
                        state.holder_has_any_on(cell, live, Some(Holder::Local(*src)))
                    } else {
                        state.holder_has_mut_on(cell, live, Some(Holder::Local(*src)))
                    };
                    if conflict {
                        return false;
                    }
                    caps.insert(Cap {
                        cell,
                        mutable: *mutable,
                        parent: None,
                    });
                }
                state.holders.insert(Holder::Local(*dst), caps);
                state.cells.insert(Cell::Scalar(*dst), SlotState::Init);
            }
            Op::SliceLen { slice } => {
                if state.cells.get(&Cell::Scalar(*slice)) != Some(&SlotState::Init) {
                    return false;
                }
            }
            Op::MakeRefPair { dst, r0, r1 } => {
                let c0 = state.holders.remove(&Holder::Local(*r0)).unwrap_or_default();
                let c1 = state.holders.remove(&Holder::Local(*r1)).unwrap_or_default();
                if state.cells.get(&Cell::Scalar(*r0)) != Some(&SlotState::Init)
                    || state.cells.get(&Cell::Scalar(*r1)) != Some(&SlotState::Init)
                {
                    return false;
                }
                state.cells.insert(Cell::Scalar(*r0), SlotState::Moved);
                state.cells.insert(Cell::Scalar(*r1), SlotState::Moved);
                state.holders.insert(Holder::Field(*dst, 0), c0);
                state.holders.insert(Holder::Field(*dst, 1), c1);
                state.cells.insert(Cell::Field(*dst, 0), SlotState::Init);
                state.cells.insert(Cell::Field(*dst, 1), SlotState::Init);
            }
            Op::CallPair { a, b } => {
                let resolve = |arg: &RefArg| -> Option<Vec<(Cell, bool)>> {
                    match *arg {
                        RefArg::PairField(p, f) => {
                            if state.cells.get(&Cell::Field(p, f)) != Some(&SlotState::Init) {
                                return None;
                            }
                            Some(
                                state
                                    .holders
                                    .get(&Holder::Field(p, f))
                                    .into_iter()
                                    .flatten()
                                    .map(|c| (c.cell, c.mutable))
                                    .collect(),
                            )
                        }
                        RefArg::Owner(o) => {
                            if state.cells.get(&Cell::Scalar(o)) != Some(&SlotState::Init) {
                                return None;
                            }
                            Some(vec![(Cell::Scalar(o), false)])
                        }
                    }
                };
                let (Some(ca), Some(cb)) = (resolve(a), resolve(b)) else {
                    return false;
                };
                for &(c1, m1) in &ca {
                    for &(c2, m2) in &cb {
                        if c1 == c2 && (m1 || m2) {
                            return false;
                        }
                    }
                }
                for arg in [a, b] {
                    if let RefArg::PairField(p, f) = *arg {
                        state.cells.insert(Cell::Field(p, f), SlotState::Moved);
                        state.holders.remove(&Holder::Field(p, f));
                    }
                }
            }
            Op::MoveField { dst, tuple, field } => {
                let cell = Cell::Field(*tuple, *field);
                if state.cells.get(&cell) != Some(&SlotState::Init) {
                    return false;
                }
                state.cells.insert(cell, SlotState::Moved);
                state.cells.insert(Cell::Scalar(*dst), SlotState::Init);
            }
            Op::RestoreField { tuple, field, src } => {
                if state.cells.get(&Cell::Scalar(*src)) != Some(&SlotState::Init) {
                    return false;
                }
                state.cells.insert(Cell::Scalar(*src), SlotState::Moved);
                state.cells.insert(Cell::Field(*tuple, *field), SlotState::Init);
            }
            Op::ReadField { tuple, field } => {
                if state.cells.get(&Cell::Field(*tuple, *field)) != Some(&SlotState::Init) {
                    return false;
                }
            }
            Op::TableInsert { table, val } => {
                let val_caps = state.holders.get(&Holder::Local(*val)).cloned().unwrap_or_default();
                state
                    .holders
                    .entry(Holder::Local(*table))
                    .or_default()
                    .extend(val_caps);
                state.cells.insert(Cell::Scalar(*table), SlotState::Init);
            }
            Op::TableGet { dst, table } => {
                let t_caps = state.holders.get(&Holder::Local(*table)).cloned().unwrap_or_default();
                state.holders.insert(Holder::Local(*dst), t_caps);
                state.cells.insert(Cell::Scalar(*dst), SlotState::Init);
            }
            Op::Swap { a, b } => {
                let ca = state.cells.get(&Cell::Scalar(*a)).copied();
                let cb = state.cells.get(&Cell::Scalar(*b)).copied();
                if ca != Some(SlotState::Init) || cb != Some(SlotState::Init) {
                    return false;
                }
                if state.holder_has_any_on(Cell::Scalar(*a), live, None)
                    || state.holder_has_any_on(Cell::Scalar(*b), live, None)
                {
                    return false;
                }
                let ha = state.holders.remove(&Holder::Local(*a)).unwrap_or_default();
                let hb = state.holders.remove(&Holder::Local(*b)).unwrap_or_default();
                if !hb.is_empty() {
                    state.holders.insert(Holder::Local(*a), hb);
                }
                if !ha.is_empty() {
                    state.holders.insert(Holder::Local(*b), ha);
                }
            }
            Op::Branch { then_ops, else_ops, .. } => {
                let mut then_state = state.clone();
                let mut else_state = state.clone();
                let then_live = compute_live_after(then_ops, live);
                let else_live = compute_live_after(else_ops, live);
                if !check_model_ops(spec, then_ops, &mut then_state, &then_live) {
                    return false;
                }
                if !check_model_ops(spec, else_ops, &mut else_state, &else_live) {
                    return false;
                }
                then_state.join(&else_state);
                *state = then_state;
            }
        }
    }
    true
}

fn model_accepts(spec: &Spec) -> bool {
    let mut state = ModelState::default();
    for (i, kind) in spec.locals.iter().enumerate() {
        match kind {
            LocalKind::ScalarParam | LocalKind::Arr4Param | LocalKind::BoolParam => {
                state.cells.insert(Cell::Scalar(i), SlotState::Init);
            }
            LocalKind::PairNonCopyParam => {
                state.cells.insert(Cell::Field(i, 0), SlotState::Init);
                state.cells.insert(Cell::Field(i, 1), SlotState::Init);
            }
            LocalKind::TableRefImm => {
                state.cells.insert(Cell::Scalar(i), SlotState::Init);
            }
            _ => {}
        }
    }
    let live_after = compute_live_after(&spec.ops, &BTreeSet::new());
    check_model_ops(spec, &spec.ops, &mut state, &live_after)
}

fn lower_to_mir(spec: &Spec) -> Module {
    let mut m = Module::new("model");
    let ref_mut = Type::Ref {
        mutable: true,
        inner: Box::new(Type::U32),
    };
    let ref_imm = Type::Ref {
        mutable: false,
        inner: Box::new(Type::U32),
    };
    let slice_mut = Type::Slice {
        mutable: true,
        elem: Box::new(Type::U32),
    };
    let slice_imm = Type::Slice {
        mutable: false,
        elem: Box::new(Type::U32),
    };
    let nc_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "NC".into(),
        fields: vec![FieldDef {
            name: "v".into(),
            ty: Type::U32,
            span: sp(0),
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp(0),
    });
    let pair_nc_ty = Type::Tuple(vec![Type::Struct(nc_id), Type::Struct(nc_id)]);
    let ref_pair_ty = Type::Tuple(vec![ref_mut.clone(), ref_mut.clone()]);
    let etid = m.add_table_type("RefU32", ref_imm.clone());
    // Immutable borrows are only permitted in dense buffers (`verify/mod.rs:180`).
    m.table_types[etid.index()].buffer = Some(BufferLayout { narrow_bits: None });
    let tid = m.add_table("refs", etid);

    let mut f = Function::new("check", Type::Unit, sp(0));
    let mut ids = Vec::with_capacity(spec.locals.len());
    // Add params first (MIR invariant requires params precede non-params).
    let mut param_map = vec![LocalId(0); spec.locals.len()];
    for (i, kind) in spec.locals.iter().enumerate() {
        let is_param = matches!(
            kind,
            LocalKind::ScalarParam
                | LocalKind::Arr4Param
                | LocalKind::PairNonCopyParam
                | LocalKind::BoolParam
        );
        if is_param {
            let ty = match kind {
                LocalKind::ScalarParam => Type::U32,
                LocalKind::Arr4Param => Type::Array(Box::new(Type::U32), 4),
                LocalKind::PairNonCopyParam => pair_nc_ty.clone(),
                LocalKind::BoolParam => Type::Bool,
                _ => unreachable!(),
            };
            param_map[i] = f.add_param(format!("p{i}"), ty, true, sp(i as u32));
        }
    }
    for (i, kind) in spec.locals.iter().enumerate() {
        let id = match kind {
            LocalKind::ScalarParam
            | LocalKind::Arr4Param
            | LocalKind::PairNonCopyParam
            | LocalKind::BoolParam => param_map[i],
            LocalKind::RefMut => f.add_local(format!("l{i}"), ref_mut.clone(), true, sp(i as u32)),
            LocalKind::RefImm => f.add_local(format!("l{i}"), ref_imm.clone(), true, sp(i as u32)),
            LocalKind::SliceMut => f.add_local(format!("l{i}"), slice_mut.clone(), true, sp(i as u32)),
            LocalKind::SliceImm => f.add_local(format!("l{i}"), slice_imm.clone(), true, sp(i as u32)),
            LocalKind::RefPair => f.add_local(format!("l{i}"), ref_pair_ty.clone(), true, sp(i as u32)),
            LocalKind::NonCopyLocal => f.add_local(format!("l{i}"), Type::Struct(nc_id), true, sp(i as u32)),
            LocalKind::TableRefImm => f.add_local(format!("l{i}"), Type::Table(etid), true, sp(i as u32)),
        };
        ids.push(id);
    }

    let sink_u32 = f.add_local("sink", Type::U32, true, sp(999));
    let mut handle_for_table: BTreeMap<usize, LocalId> = BTreeMap::new();
    for (i, kind) in spec.locals.iter().enumerate() {
        if *kind == LocalKind::TableRefImm {
            let h = f.add_local(format!("h{i}"), Type::Handle(tid), true, sp(i as u32));
            handle_for_table.insert(i, h);
        }
    }

    let sig_mm = m.intern_sig(FuncSig {
        params: vec![ref_mut.clone(), ref_mut.clone()],
        ret: Type::Unit,
    });
    let sig_mu = m.intern_sig(FuncSig {
        params: vec![ref_mut.clone(), Type::U32],
        ret: Type::Unit,
    });
    let mut cb_mm = None;
    let mut cb_mu = None;
    let needs_mm = spec.ops.iter().any(|o| matches!(o, Op::CallPair { a: RefArg::PairField(..), b: RefArg::PairField(..) }));
    let needs_mu = spec.ops.iter().any(|o| matches!(o, Op::CallPair { b: RefArg::Owner(..), .. }));
    if needs_mm {
        let mut g = Function::new("cb_mm", Type::Unit, sp(0));
        let _ = g.add_param("a", ref_mut.clone(), false, sp(0));
        let _ = g.add_param("b", ref_mut.clone(), false, sp(1));
        let gb = g.add_block();
        g.block_mut(gb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(0),
        });
        cb_mm = Some((m.add_function(g), sig_mm));
    }
    if needs_mu {
        let mut g = Function::new("cb_mu", Type::Unit, sp(0));
        let _ = g.add_param("a", ref_mut.clone(), false, sp(0));
        let _ = g.add_param("b", Type::U32, false, sp(1));
        let gb = g.add_block();
        g.block_mut(gb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(0),
        });
        cb_mu = Some((m.add_function(g), sig_mu));
    }

    let entry = f.add_block();
    for (i, kind) in spec.locals.iter().enumerate() {
        if *kind == LocalKind::TableRefImm {
            f.block_mut(entry).push(Statement::Assign {
                place: Place::local(ids[i]),
                rvalue: Rvalue::TableNew {
                    table_id: tid,
                    capacity: Operand::Const(ConstValue::U32(4)),
                },
                span: sp(i as u32),
            });
        }
    }

    struct EmitCtx<'a> {
        f: &'a mut Function,
        ids: &'a [LocalId],
        sink_u32: LocalId,
        handle_for_table: &'a BTreeMap<usize, LocalId>,
        cb_mm: Option<(FuncId, FuncSigId)>,
        cb_mu: Option<(FuncId, FuncSigId)>,
        seq: u32,
    }

    impl EmitCtx<'_> {
        fn emit_ops(&mut self, cur: &mut BlockId, ops: &[Op]) {
            for op in ops {
                self.seq += 1;
                let s = sp(self.seq);
                match op {
                    Op::BorrowScalar { dst, target, mutable } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.ids[*dst]),
                            rvalue: Rvalue::Borrow {
                                place: Place::local(self.ids[*target]),
                                mutable: *mutable,
                            },
                            span: s,
                        });
                    }
                    Op::Reborrow { dst, src, mutable } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.ids[*dst]),
                            rvalue: Rvalue::Borrow {
                                place: Place::local(self.ids[*src]).deref(),
                                mutable: *mutable,
                            },
                            span: s,
                        });
                    }
                    Op::ReadOwner { target } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.sink_u32),
                            rvalue: Rvalue::Use(Operand::copy_local(self.ids[*target])),
                            span: s,
                        });
                    }
                    Op::WriteOwner { target, val } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.ids[*target]),
                            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(*val))),
                            span: s,
                        });
                    }
                    Op::ReadDeref { holder } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.sink_u32),
                            rvalue: Rvalue::Use(Operand::Copy(Place::local(self.ids[*holder]).deref())),
                            span: s,
                        });
                    }
                    Op::WriteDeref { holder, val } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.ids[*holder]).deref(),
                            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(*val))),
                            span: s,
                        });
                    }
                    Op::Subslice { dst, src, start, end, mutable }
                    | Op::SubsliceFromSlice { dst, src, start, end, mutable } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.ids[*dst]),
                            rvalue: Rvalue::Subslice {
                                place: Place::local(self.ids[*src]),
                                start: Operand::Const(ConstValue::U64(*start)),
                                end: Operand::Const(ConstValue::U64(*end)),
                                mutable: *mutable,
                            },
                            span: s,
                        });
                    }
                    Op::SliceLen { slice } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.sink_u32),
                            rvalue: Rvalue::Len(Place::local(self.ids[*slice])),
                            span: s,
                        });
                    }
                    Op::MakeRefPair { dst, r0, r1 } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.ids[*dst]),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Tuple,
                                operands: vec![
                                    Operand::move_local(self.ids[*r0]),
                                    Operand::move_local(self.ids[*r1]),
                                ],
                            },
                            span: s,
                        });
                    }
                    Op::CallPair { a, b } => {
                        let arg_op = |arg: &RefArg| match *arg {
                            RefArg::PairField(p, fi) => Operand::Move(Place::local(self.ids[p]).field(fi as u32)),
                            RefArg::Owner(o) => Operand::copy_local(self.ids[o]),
                        };
                        let (fid, _) = match b {
                            RefArg::PairField(..) => self.cb_mm.unwrap(),
                            RefArg::Owner(..) => self.cb_mu.unwrap(),
                        };
                        let next = self.f.add_block();
                        self.f.block_mut(*cur).set_term(Terminator::Call {
                            callee: Operand::FuncRef(fid),
                            args: vec![arg_op(a), arg_op(b)],
                            dst: None,
                            next,
                            span: s,
                        });
                        *cur = next;
                    }
                    Op::MoveField { dst, tuple, field } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.ids[*dst]),
                            rvalue: Rvalue::Use(Operand::Move(Place::local(self.ids[*tuple]).field(*field as u32))),
                            span: s,
                        });
                    }
                    Op::RestoreField { tuple, field, src } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.ids[*tuple]).field(*field as u32),
                            rvalue: Rvalue::Use(Operand::move_local(self.ids[*src])),
                            span: s,
                        });
                    }
                    Op::ReadField { tuple, field } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.sink_u32),
                            rvalue: Rvalue::Use(Operand::Copy(Place::local(self.ids[*tuple]).field(*field as u32).field(0))),
                            span: s,
                        });
                    }
                    Op::TableInsert { table, val } => {
                        let h = self.handle_for_table[table];
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(h),
                            rvalue: Rvalue::TableInsert {
                                table: Place::local(self.ids[*table]),
                                value: Operand::copy_local(self.ids[*val]),
                            },
                            span: s,
                        });
                    }
                    Op::TableGet { dst, table } => {
                        self.f.block_mut(*cur).push(Statement::Assign {
                            place: Place::local(self.ids[*dst]),
                            // Dense buffers lack a generational slot map (`43f50277`); extract by dense index.
                            rvalue: Rvalue::TableGetAt {
                                table: Place::local(self.ids[*table]),
                                dense_index: Operand::Const(ConstValue::U32(0)),
                            },
                            span: s,
                        });
                    }
                    Op::Swap { a, b } => {
                        self.f.block_mut(*cur).push(Statement::Swap {
                            a: Place::local(self.ids[*a]),
                            b: Place::local(self.ids[*b]),
                            span: s,
                        });
                    }
                    Op::Branch { cond, then_ops, else_ops } => {
                        let mut tb = self.f.add_block();
                        let mut eb = self.f.add_block();
                        let join = self.f.add_block();
                        self.f.block_mut(*cur).set_term(Terminator::Branch {
                            cond: Operand::copy_local(self.ids[*cond]),
                            then_block: tb,
                            else_block: eb,
                            span: s,
                        });
                        self.emit_ops(&mut tb, then_ops);
                        self.f.block_mut(tb).set_term(Terminator::Goto(join));
                        self.emit_ops(&mut eb, else_ops);
                        self.f.block_mut(eb).set_term(Terminator::Goto(join));
                        *cur = join;
                    }
                }
            }
        }
    }

    let mut cur = entry;
    let mut ctx = EmitCtx {
        f: &mut f,
        ids: &ids,
        sink_u32,
        handle_for_table: &handle_for_table,
        cb_mm,
        cb_mu,
        seq: 10,
    };
    ctx.emit_ops(&mut cur, &spec.ops);
    let final_seq = ctx.seq;
    f.block_mut(cur).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(final_seq + 1),
    });
    m.add_function(f);
    m
}

fn mir_accepts(spec: &Spec) -> bool {
    let mut m = lower_to_mir(spec);
    verify_all(&mut m).is_ok()
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
    fn bool(&mut self) -> bool {
        (self.next() & 1) == 1
    }
}

#[test]
fn bounded_exhaustive_place_corpus_agrees_with_mir() {
    let mut checked = 0usize;
    let mut accepted = 0usize;
    let mut rejected = 0usize;

    // 1. Exhaustive nested subslice range splits: a[b0..b1], s1=s[i0..i1], s2=s[j0..j1].
    for b0 in 0u64..4 {
        for b1 in (b0 + 1)..=4 {
            let len = b1 - b0;
            for i0 in 0..len {
                for i1 in (i0 + 1)..=len {
                    for j0 in 0..len {
                        for j1 in (j0 + 1)..=len {
                            for m1 in [false, true] {
                                for m2 in [false, true] {
                                    let locals = vec![
                                        LocalKind::Arr4Param,
                                        LocalKind::SliceMut,
                                        if m1 { LocalKind::SliceMut } else { LocalKind::SliceImm },
                                        if m2 { LocalKind::SliceMut } else { LocalKind::SliceImm },
                                    ];
                                    let ops = vec![
                                        Op::Subslice { dst: 1, src: 0, start: b0, end: b1, mutable: true },
                                        Op::SubsliceFromSlice { dst: 2, src: 1, start: i0, end: i1, mutable: m1 },
                                        Op::SubsliceFromSlice { dst: 3, src: 1, start: j0, end: j1, mutable: m2 },
                                        Op::SliceLen { slice: 2 },
                                        Op::SliceLen { slice: 3 },
                                    ];
                                    let spec = Spec { locals, ops };
                                    let exp = model_accepts(&spec);
                                    let got = mir_accepts(&spec);
                                    assert_eq!(got, exp, "nested subslice mismatch: {spec:?}");
                                    checked += 1;
                                    if exp { accepted += 1; } else { rejected += 1; }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Exhaustive deref-reborrow access sequences: r1 = &mut x; r2 = &(mut) *r1; op_mid; use_r2.
    for m2 in [false, true] {
        for mid in [
            Op::ReadOwner { target: 0 },
            Op::WriteOwner { target: 0, val: 5 },
            Op::ReadDeref { holder: 1 },
            Op::WriteDeref { holder: 1, val: 9 },
        ] {
            for keep_r2 in [false, true] {
                let mut ops = vec![
                    Op::BorrowScalar { dst: 1, target: 0, mutable: true },
                    Op::Reborrow { dst: 2, src: 1, mutable: m2 },
                    mid.clone(),
                ];
                if keep_r2 {
                    ops.push(Op::ReadDeref { holder: 2 });
                }
                let spec = Spec {
                    locals: vec![
                        LocalKind::ScalarParam,
                        LocalKind::RefMut,
                        if m2 { LocalKind::RefMut } else { LocalKind::RefImm },
                    ],
                    ops,
                };
                let exp = model_accepts(&spec);
                let got = mir_accepts(&spec);
                assert_eq!(got, exp, "reborrow mismatch: {spec:?}");
                checked += 1;
                if exp { accepted += 1; } else { rejected += 1; }
            }
        }
    }

    // 3. Exhaustive projected call-arg aliasing pairs.
    for (a, b) in [
        (RefArg::PairField(4, 0), RefArg::PairField(4, 1)),
        (RefArg::PairField(4, 0), RefArg::PairField(4, 0)),
        (RefArg::PairField(4, 0), RefArg::Owner(0)),
        (RefArg::PairField(4, 0), RefArg::Owner(1)),
    ] {
        let spec = Spec {
            locals: vec![
                LocalKind::ScalarParam,
                LocalKind::ScalarParam,
                LocalKind::RefMut,
                LocalKind::RefMut,
                LocalKind::RefPair,
            ],
            ops: vec![
                Op::BorrowScalar { dst: 2, target: 0, mutable: true },
                Op::BorrowScalar { dst: 3, target: 1, mutable: true },
                Op::MakeRefPair { dst: 4, r0: 2, r1: 3 },
                Op::CallPair { a, b },
            ],
        };
        let exp = model_accepts(&spec);
        let got = mir_accepts(&spec);
        assert_eq!(got, exp, "projected call mismatch: {spec:?}");
        checked += 1;
        if exp { accepted += 1; } else { rejected += 1; }
    }

    // 4. Exhaustive partial-move / restore / read combinations on 2-field non-copy tuple.
    for move_f in [0, 1] {
        for restore in [false, true] {
            for read_f in [0, 1] {
                let mut ops = vec![Op::MoveField { dst: 1, tuple: 0, field: move_f }];
                if restore {
                    ops.push(Op::RestoreField { tuple: 0, field: move_f, src: 1 });
                }
                ops.push(Op::ReadField { tuple: 0, field: read_f });
                let spec = Spec {
                    locals: vec![LocalKind::PairNonCopyParam, LocalKind::NonCopyLocal],
                    ops,
                };
                let exp = model_accepts(&spec);
                let got = mir_accepts(&spec);
                assert_eq!(got, exp, "partial move mismatch: {spec:?}");
                checked += 1;
                if exp { accepted += 1; } else { rejected += 1; }
            }
        }
    }

    // 5. Exhaustive branch-join move and borrow combinations.
    for move_then in [false, true] {
        for move_else in [false, true] {
            for read_after in [0, 1] {
                let mut then_ops = Vec::new();
                let mut else_ops = Vec::new();
                if move_then { then_ops.push(Op::MoveField { dst: 2, tuple: 0, field: 0 }); }
                if move_else { else_ops.push(Op::MoveField { dst: 2, tuple: 0, field: 0 }); }
                let spec = Spec {
                    locals: vec![
                        LocalKind::PairNonCopyParam,
                        LocalKind::BoolParam,
                        LocalKind::NonCopyLocal,
                    ],
                    ops: vec![
                        Op::Branch { cond: 1, then_ops, else_ops },
                        Op::ReadField { tuple: 0, field: read_after },
                    ],
                };
                let exp = model_accepts(&spec);
                let got = mir_accepts(&spec);
                assert_eq!(got, exp, "branch partial move mismatch: {spec:?}");
                checked += 1;
                if exp { accepted += 1; } else { rejected += 1; }
            }
        }
    }

    // 6. Exhaustive container loan insert/mutate/get sequences.
    for mut_before in [false, true] {
        for mut_after in [false, true] {
            let mut ops = vec![
                Op::BorrowScalar { dst: 2, target: 0, mutable: false },
                Op::TableInsert { table: 1, val: 2 },
            ];
            if mut_before { ops.push(Op::WriteOwner { target: 0, val: 7 }); }
            ops.push(Op::TableGet { dst: 3, table: 1 });
            ops.push(Op::ReadDeref { holder: 3 });
            if mut_after { ops.push(Op::WriteOwner { target: 0, val: 8 }); }
            let spec = Spec {
                locals: vec![
                    LocalKind::ScalarParam,
                    LocalKind::TableRefImm,
                    LocalKind::RefImm,
                    LocalKind::RefImm,
                ],
                ops,
            };
            let exp = model_accepts(&spec);
            let got = mir_accepts(&spec);
            assert_eq!(got, exp, "table loan mismatch: {spec:?}");
            checked += 1;
            if exp { accepted += 1; } else { rejected += 1; }
        }
    }

    // 7. Exhaustive direct subslice range splits: s1=a[i0..i1], s2=a[j0..j1].
    for i0 in 0u64..4 {
        for i1 in (i0 + 1)..=4 {
            for j0 in 0u64..4 {
                for j1 in (j0 + 1)..=4 {
                    for m1 in [false, true] {
                        for m2 in [false, true] {
                            let spec = Spec {
                                locals: vec![
                                    LocalKind::Arr4Param,
                                    if m1 { LocalKind::SliceMut } else { LocalKind::SliceImm },
                                    if m2 { LocalKind::SliceMut } else { LocalKind::SliceImm },
                                ],
                                ops: vec![
                                    Op::Subslice { dst: 1, src: 0, start: i0, end: i1, mutable: m1 },
                                    Op::Subslice { dst: 2, src: 0, start: j0, end: j1, mutable: m2 },
                                    Op::SliceLen { slice: 1 },
                                    Op::SliceLen { slice: 2 },
                                ],
                            };
                            let exp = model_accepts(&spec);
                            let got = mir_accepts(&spec);
                            assert_eq!(got, exp, "direct subslice mismatch: {spec:?}");
                            checked += 1;
                            if exp { accepted += 1; } else { rejected += 1; }
                        }
                    }
                }
            }
        }
    }

    // 8. Exhaustive swap + owner mutation + deref read combinations.
    for write_owner in [None, Some(0), Some(1)] {
        for read_r0 in [false, true] {
            for read_r1 in [false, true] {
                let mut ops = vec![
                    Op::BorrowScalar { dst: 2, target: 0, mutable: false },
                    Op::BorrowScalar { dst: 3, target: 1, mutable: false },
                    Op::Swap { a: 2, b: 3 },
                ];
                if let Some(o) = write_owner {
                    ops.push(Op::WriteOwner { target: o, val: 9 });
                }
                if read_r0 { ops.push(Op::ReadDeref { holder: 2 }); }
                if read_r1 { ops.push(Op::ReadDeref { holder: 3 }); }
                let spec = Spec {
                    locals: vec![
                        LocalKind::ScalarParam,
                        LocalKind::ScalarParam,
                        LocalKind::RefImm,
                        LocalKind::RefImm,
                    ],
                    ops,
                };
                let exp = model_accepts(&spec);
                let got = mir_accepts(&spec);
                assert_eq!(got, exp, "swap borrow mismatch: {spec:?}");
                checked += 1;
                if exp { accepted += 1; } else { rejected += 1; }
            }
        }
    }

    eprintln!(
        "bounded_exhaustive_place_corpus: checked={checked} accepted={accepted} rejected={rejected} mismatches=0"
    );
    assert!(checked > 1000 && accepted > 0 && rejected > 0);
}

#[test]
fn generated_100k_edits_agree_with_independent_place_model() {
    const EDITS: usize = 100_000;
    let mut rng = Rng(0x102B_EEFC_AFE1_2345_u64); // fixed seed
    let t0 = Instant::now();
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    let mut mismatches = 0usize;

    for i in 0..EDITS {
        let spec = match i % 5 {
            // Family 0: deref reborrow + edit
            0 => {
                let m1 = true;
                let m2 = rng.bool();
                let mut ops = vec![
                    Op::BorrowScalar { dst: 1, target: 0, mutable: m1 },
                    Op::Reborrow { dst: 2, src: 1, mutable: m2 },
                ];
                let mid = match rng.pick(6) {
                    0 => Op::ReadOwner { target: 0 },
                    1 => Op::WriteOwner { target: 0, val: i as u32 },
                    2 => Op::ReadDeref { holder: 1 },
                    3 => Op::WriteDeref { holder: 1, val: i as u32 },
                    4 => Op::ReadDeref { holder: 2 },
                    _ => Op::WriteDeref { holder: 2, val: i as u32 },
                };
                ops.push(mid);
                if rng.bool() {
                    ops.push(Op::ReadDeref { holder: 2 });
                }
                if rng.bool() {
                    ops.push(Op::ReadOwner { target: 0 });
                }
                Spec {
                    locals: vec![
                        LocalKind::ScalarParam,
                        LocalKind::RefMut,
                        if m2 { LocalKind::RefMut } else { LocalKind::RefImm },
                    ],
                    ops,
                }
            }
            // Family 1: nested subslice range edit
            1 => {
                let b0 = rng.pick(3) as u64;
                let b1 = b0 + 1 + rng.pick(4 - b0 as usize) as u64;
                let len = (b1 - b0) as usize;
                let i0 = rng.pick(len) as u64;
                let i1 = i0 + 1 + rng.pick(len - i0 as usize) as u64;
                let j0 = rng.pick(len) as u64;
                let j1 = j0 + 1 + rng.pick(len - j0 as usize) as u64;
                let m1 = rng.bool();
                let m2 = rng.bool();
                let mut ops = vec![
                    Op::Subslice { dst: 1, src: 0, start: b0, end: b1, mutable: true },
                    Op::SubsliceFromSlice { dst: 2, src: 1, start: i0, end: i1, mutable: m1 },
                    Op::SubsliceFromSlice { dst: 3, src: 1, start: j0, end: j1, mutable: m2 },
                ];
                if rng.bool() { ops.push(Op::SliceLen { slice: 2 }); }
                if rng.bool() { ops.push(Op::SliceLen { slice: 3 }); }
                Spec {
                    locals: vec![
                        LocalKind::Arr4Param,
                        LocalKind::SliceMut,
                        if m1 { LocalKind::SliceMut } else { LocalKind::SliceImm },
                        if m2 { LocalKind::SliceMut } else { LocalKind::SliceImm },
                    ],
                    ops,
                }
            }
            // Family 2: projected call / swap edit
            2 => {
                if rng.bool() {
                    let a = RefArg::PairField(4, rng.pick(2));
                    let b = if rng.bool() {
                        RefArg::PairField(4, rng.pick(2))
                    } else {
                        RefArg::Owner(rng.pick(2))
                    };
                    Spec {
                        locals: vec![
                            LocalKind::ScalarParam,
                            LocalKind::ScalarParam,
                            LocalKind::RefMut,
                            LocalKind::RefMut,
                            LocalKind::RefPair,
                        ],
                        ops: vec![
                            Op::BorrowScalar { dst: 2, target: 0, mutable: true },
                            Op::BorrowScalar { dst: 3, target: 1, mutable: true },
                            Op::MakeRefPair { dst: 4, r0: 2, r1: 3 },
                            Op::CallPair { a, b },
                        ],
                    }
                } else {
                    let mut ops = vec![
                        Op::BorrowScalar { dst: 2, target: 0, mutable: false },
                        Op::BorrowScalar { dst: 3, target: 1, mutable: false },
                        Op::Swap { a: 2, b: 3 },
                    ];
                    if rng.bool() { ops.push(Op::WriteOwner { target: rng.pick(2), val: 1 }); }
                    if rng.bool() { ops.push(Op::ReadDeref { holder: 2 }); }
                    if rng.bool() { ops.push(Op::ReadDeref { holder: 3 }); }
                    Spec {
                        locals: vec![
                            LocalKind::ScalarParam,
                            LocalKind::ScalarParam,
                            LocalKind::RefImm,
                            LocalKind::RefImm,
                        ],
                        ops,
                    }
                }
            }
            // Family 3: branch partial-move / restore edit
            3 => {
                let mut then_ops = vec![Op::MoveField { dst: 2, tuple: 0, field: rng.pick(2) }];
                if rng.bool() {
                    let f = match then_ops[0] { Op::MoveField { field, .. } => field, _ => 0 };
                    then_ops.push(Op::RestoreField { tuple: 0, field: f, src: 2 });
                }
                let mut else_ops = Vec::new();
                if rng.bool() {
                    else_ops.push(Op::MoveField { dst: 2, tuple: 0, field: rng.pick(2) });
                }
                Spec {
                    locals: vec![
                        LocalKind::PairNonCopyParam,
                        LocalKind::BoolParam,
                        LocalKind::NonCopyLocal,
                    ],
                    ops: vec![
                        Op::Branch { cond: 1, then_ops, else_ops },
                        Op::ReadField { tuple: 0, field: rng.pick(2) },
                    ],
                }
            }
            // Family 4: container loan insert / mutate / extract edit
            _ => {
                let mut ops = vec![
                    Op::BorrowScalar { dst: 2, target: 0, mutable: false },
                    Op::TableInsert { table: 1, val: 2 },
                ];
                if rng.bool() { ops.push(Op::WriteOwner { target: 0, val: 3 }); }
                ops.push(Op::TableGet { dst: 3, table: 1 });
                if rng.bool() { ops.push(Op::WriteOwner { target: 0, val: 4 }); }
                if rng.bool() { ops.push(Op::ReadDeref { holder: 3 }); }
                if rng.bool() { ops.push(Op::WriteOwner { target: 0, val: 5 }); }
                Spec {
                    locals: vec![
                        LocalKind::ScalarParam,
                        LocalKind::TableRefImm,
                        LocalKind::RefImm,
                        LocalKind::RefImm,
                    ],
                    ops,
                }
            }
        };

        let exp = model_accepts(&spec);
        let got = mir_accepts(&spec);
        if got != exp {
            mismatches += 1;
            if mismatches <= 5 {
                eprintln!("MISMATCH #{i}: model={exp} mir={got} spec={spec:?}");
            }
        }
        if exp { accepted += 1; } else { rejected += 1; }
    }

    let elapsed = t0.elapsed();
    eprintln!(
        "generated_100k_edits: total={EDITS} accepted={accepted} rejected={rejected} mismatches={mismatches} elapsed={elapsed:?}"
    );
    assert_eq!(mismatches, 0, "found {mismatches} mismatches between independent place model and MIR");
}
