//! Sound lockstep CFG simulation-relation (bisimulation) checker.
//!
//! Proves equivalence of functions containing arbitrary unbounded loops by
//! establishing a per-block simulation relation over ALL reachable blocks:
//! - identical block-entry live-in state,
//! - identical ordered observable events (`Print`, `WriteGlobal`, `Drop`,
//!   `CapabilityCall`, `Alloc`, `Call`, collection mutations),
//! - identical trap conditions and trap order (using independent sound
//!   forward interval invariants computed from entry to validate `BoundsElim`),
//! - identical branch/switch/return/trap terminators and live-out local values.
//!
//! Also checks `Inline` (fusing single-block callee into the caller block) and
//! `ColdOutline` (expanding `__cold_outline_*` on the after side) inside loops.
//! Never truncates loops and never guesses `Proved`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::ir::{
    BinOp, ConstValue, Function, Module, Operand, Place, PrintFormat, Projection, Rvalue,
    Statement, Terminator, UnOp,
};
use crate::opt_verify::smt::{type_key, Interval, SymArena, SymConst, SymEvent, SymExpr, SymId};
use crate::types::{BlockId, LocalId, TrapCode, Type};

/// Result of attempting a lockstep CFG bisimulation proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BisimResult {
    Proved { obligations: usize },
    Mismatch { detail: String },
    Unknown(String),
}

mod analysis;
use analysis::{compute_entry_intervals, compute_entry_lt_facts, compute_live_in};

#[derive(Clone)]
struct BlockState {
    locals: BTreeMap<LocalId, SymId>,
    refs: BTreeMap<LocalId, LocalId>,
    fn_borrowed: BTreeSet<LocalId>,
    heap_state: SymId,
    events: Vec<SymEvent>,
    traps: Vec<(TrapCode, SymId, Vec<SymEvent>)>,
    asserted: BTreeSet<SymId>,
    effect_epoch: u32,
    global_epoch: u32,
    /// Block-entry `SymId -> Interval` snapshot so copies (`l8 = l5`) keep `l5`'s interval.
    entry_sym_intervals: std::collections::HashMap<SymId, Interval>,
    /// Sound block-local `lhs < rhs` facts (same-width integer locals) proving `lhs + 1` safe.
    lt_facts: BTreeSet<(LocalId, LocalId)>,
}

impl BlockState {
    fn read_local(&self, arena: &mut SymArena, f: &Function, lid: LocalId) -> SymId {
        if let Some(&target) = self.refs.get(&lid) {
            let inner = if target != lid {
                self.locals.get(&target).copied().unwrap_or_else(|| {
                    let tk = f
                        .locals
                        .get(target.index())
                        .map(|l| type_key(&l.ty))
                        .unwrap_or_else(|| "unit".into());
                    arena.intern(SymExpr::Param {
                        index: target.0 as usize,
                        name: format!("l_{}", target.0),
                        ty_key: tk,
                    })
                })
            } else {
                let tk = f
                    .locals
                    .get(lid.index())
                    .map(|l| type_key(&l.ty))
                    .unwrap_or_else(|| "unit".into());
                arena.intern(SymExpr::Param {
                    index: lid.0 as usize,
                    name: format!("l_{}", lid.0),
                    ty_key: tk,
                })
            };
            return arena.intern(SymExpr::Aggregate {
                tag: "ref_val".into(),
                elems: vec![inner],
            });
        }
        if let Some(&v) = self.locals.get(&lid) {
            return v;
        }
        let tk = f
            .locals
            .get(lid.index())
            .map(|l| type_key(&l.ty))
            .unwrap_or_else(|| "unit".into());
        arena.intern(SymExpr::Param {
            index: lid.0 as usize,
            name: format!("l_{}", lid.0),
            ty_key: tk,
        })
    }

    fn invalidate_ref_targets(&mut self, arena: &mut SymArena, f: &Function, tag: &str) {
        let targets: Vec<LocalId> = self.refs.values().copied().collect();
        for target in targets {
            let tk = f
                .locals
                .get(target.index())
                .map(|l| type_key(&l.ty))
                .unwrap_or_else(|| "unit".into());
            let tok = arena.intern(SymExpr::CallResult {
                callee_id: 0xffff_ffec,
                callee_name: tag.to_owned(),
                args: Vec::new(),
                epoch: self.effect_epoch,
                ty_key: tk,
            });
            self.locals.insert(target, tok);
        }
    }

    fn invalidate_arg_refs(&mut self, arena: &mut SymArena, f: &Function, args: &[Operand], tag: &str) {
        for a in args {
            let (Operand::Copy(p) | Operand::Move(p)) = a else {
                continue;
            };
            if !p.is_plain_local() {
                continue;
            }
            let Some(&target) = self.refs.get(&p.local) else {
                continue;
            };
            let tk = f
                .locals
                .get(target.index())
                .map(|l| type_key(&l.ty))
                .unwrap_or_else(|| "unit".into());
            let tok = arena.intern(SymExpr::CallResult {
                callee_id: 0xffff_ffeb,
                callee_name: tag.to_owned(),
                args: Vec::new(),
                epoch: self.effect_epoch,
                ty_key: tk,
            });
            self.locals.insert(target, tok);
        }
    }

    fn read_place(&self, arena: &mut SymArena, f: &Function, p: &Place) -> Option<SymId> {
        if p.projections.is_empty() {
            return Some(self.read_local(arena, f, p.local));
        }
        if matches!(p.projections.as_slice(), [Projection::Deref]) {
            if let Some(&target) = self.refs.get(&p.local) {
                return Some(self.read_local(arena, f, target));
            }
        }
        let mut cur = self.read_local(arena, f, p.local);
        let mut saw_deref = false;
        let mut tag_parts = Vec::with_capacity(p.projections.len());
        let mut elems = Vec::new();
        for pr in &p.projections {
            match pr {
                Projection::Deref => {
                    if !saw_deref {
                        saw_deref = true;
                        elems.push(self.heap_state);
                        elems.push(cur);
                    }
                    tag_parts.push("D".to_owned());
                }
                Projection::Field(i) => {
                    if saw_deref {
                        tag_parts.push(format!("F{i}"));
                    } else {
                        cur = arena.make_extract(cur, *i);
                    }
                }
                Projection::Index(il) => {
                    let iv = self.read_local(arena, f, *il);
                    if saw_deref {
                        tag_parts.push("I".to_owned());
                        elems.push(iv);
                    } else {
                        cur = arena.intern(SymExpr::Index { base: cur, idx: iv });
                    }
                }
                Projection::Downcast(v) => {
                    if saw_deref {
                        tag_parts.push(format!("C{v}"));
                    } else {
                        cur = arena.intern(SymExpr::Extract { base: cur, idx: 0x8000_0000 | *v });
                    }
                }
            }
        }
        if saw_deref {
            cur = arena.intern(SymExpr::Aggregate {
                tag: format!("dr:{}", tag_parts.join(".")),
                elems,
            });
        }
        Some(cur)
    }

    fn read_op(&self, arena: &mut SymArena, f: &Function, op: &Operand) -> Option<SymId> {
        match op {
            Operand::Copy(p) | Operand::Move(p) => self.read_place(arena, f, p),
            Operand::Const(c) => Some(arena.from_mir_const(c)),
            Operand::FuncRef(id) => Some(arena.intern(SymExpr::Const(SymConst::FuncRef(id.0)))),
        }
    }

    fn write_place(&mut self, arena: &mut SymArena, f: &Function, p: &Place, v: SymId) -> bool {
        if p.projections.is_empty() {
            self.refs.remove(&p.local);
            self.locals.insert(p.local, v);
            if self.fn_borrowed.contains(&p.local) {
                self.heap_state = arena.intern(SymExpr::Aggregate {
                    tag: format!("hw:{}", p.local.0),
                    elems: vec![self.heap_state, v],
                });
            }
            return true;
        }
        if matches!(p.projections.as_slice(), [Projection::Deref]) {
            if let Some(&target) = self.refs.get(&p.local) {
                self.refs.remove(&target);
                self.locals.insert(target, v);
                if self.fn_borrowed.contains(&target) {
                    self.heap_state = arena.intern(SymExpr::Aggregate {
                        tag: format!("hw:{}", target.0),
                        elems: vec![self.heap_state, v],
                    });
                }
                return true;
            }
        }
        if p.projections.iter().any(|pr| matches!(pr, Projection::Deref)) {
            // Sound heap-threaded model for cross-block or parameter deref writes:
            // emit an observable DerefWrite event, advance heap_state, and clobber
            // every local whose address is taken anywhere in the function.
            let base = self.read_local(arena, f, p.local);
            let mut tag_parts = Vec::with_capacity(p.projections.len());
            let mut args = vec![self.heap_state, base, v];
            for pr in &p.projections {
                match pr {
                    Projection::Deref => tag_parts.push("D".to_owned()),
                    Projection::Field(i) => tag_parts.push(format!("F{i}")),
                    Projection::Downcast(c) => tag_parts.push(format!("C{c}")),
                    Projection::Index(il) => {
                        tag_parts.push("I".to_owned());
                        args.push(self.read_local(arena, f, *il));
                    }
                }
            }
            let kind = format!("DerefWrite:{}", tag_parts.join("."));
            self.events.push(SymEvent::MemEffect {
                kind: kind.clone(),
                args: args.clone(),
            });
            self.heap_state = arena.intern(SymExpr::Aggregate {
                tag: kind,
                elems: args,
            });
            let borrowed: Vec<LocalId> = self.fn_borrowed.iter().copied().collect();
            for bl in borrowed {
                let prev_bl = self.read_local(arena, f, bl);
                let clob = arena.intern(SymExpr::Aggregate {
                    tag: format!("clobber:{}", bl.0),
                    elems: vec![self.heap_state, prev_bl],
                });
                self.locals.insert(bl, clob);
            }
            self.asserted.clear();
            return true;
        }
        let prev = self.locals.get(&p.local).copied().unwrap_or_else(|| arena.unit());
        let mut tag_parts = Vec::with_capacity(p.projections.len());
        let mut elems = vec![prev, v];
        for pr in &p.projections {
            match pr {
                Projection::Deref => return false,
                Projection::Field(i) => tag_parts.push(format!("F{i}")),
                Projection::Downcast(c) => tag_parts.push(format!("C{c}")),
                Projection::Index(il) => {
                    // Use the resolved symbolic index value, never the raw LocalId name.
                    let idx_sym = self.read_local(arena, f, *il);
                    tag_parts.push("I".to_owned());
                    elems.push(idx_sym);
                }
            }
        }
        let updated = arena.intern(SymExpr::Aggregate {
            tag: format!("upd:{}", tag_parts.join(".")),
            elems,
        });
        self.locals.insert(p.local, updated);
        if self.fn_borrowed.contains(&p.local) {
            self.heap_state = arena.intern(SymExpr::Aggregate {
                tag: format!("hw:{}", p.local.0),
                elems: vec![self.heap_state, updated],
            });
        }
        true
    }

    fn interval_for(&self, arena: &SymArena, _f: &Function, op: &Operand) -> Option<Interval> {
        match op {
            Operand::Const(c) => match *c {
                ConstValue::I32(v) => Some(Interval::exact(v as i128)),
                ConstValue::U32(v) => Some(Interval::exact(v as i128)),
                ConstValue::I64(v) => Some(Interval::exact(v as i128)),
                ConstValue::U64(v) => Some(Interval::exact(v as i128)),
                _ => None,
            },
            Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
                let s = self.locals.get(&p.local).copied()?;
                arena.eval_interval(s, &self.entry_sym_intervals)
            }
            _ => None,
        }
    }
}

fn format_code(fmt: PrintFormat) -> u8 {
    match fmt {
        PrintFormat::Empty => 0,
        PrintFormat::Str => 1,
        PrintFormat::String => 2,
        PrintFormat::Bool => 3,
        PrintFormat::Signed => 4,
        PrintFormat::Unsigned => 5,
    }
}

fn op_ty_key(f: &Function, op: &Operand) -> String {
    match op {
        Operand::Const(c) => type_key(&c.ty()),
        Operand::Copy(p) | Operand::Move(p) => {
            let ty = crate::opt_verify::sym::crate_verify_helper::place_type_fallback(f, p);
            type_key(&ty)
        }
        Operand::FuncRef(_) => "unit".into(),
    }
}

fn step_block_stmts(
    module: &Module,
    f: &Function,
    stmts: &[Statement],
    st: &mut BlockState,
    arena: &mut SymArena,
) -> bool {
    for stmt in stmts {
        match stmt {
            Statement::Nop { .. }
            | Statement::StorageLive { .. }
            | Statement::StorageDead { .. } => {}
            Statement::Assert { cond, code, .. } => {
                let Some(cv) = st.read_op(arena, f, cond) else {
                    return false;
                };
                if matches!(arena.get(cv), SymExpr::Const(SymConst::Bool(true))) {
                    continue;
                }
                if st.asserted.contains(&cv) {
                    continue;
                }
                let fail = arena.make_not(cv);
                st.traps.push((*code, fail, st.events.clone()));
                st.asserted.insert(cv);
            }
            Statement::Print { format, value, newline, .. } => {
                let v = match value {
                    Some(op) => match st.read_op(arena, f, op) {
                        Some(id) => Some(id),
                        None => return false,
                    },
                    None => None,
                };
                st.events.push(SymEvent::Print {
                    format: format_code(*format),
                    newline: *newline,
                    value: v,
                });
            }
            Statement::WriteGlobal { global, value, .. } => {
                let Some(v) = st.read_op(arena, f, value) else {
                    return false;
                };
                st.global_epoch += 1;
                st.events.push(SymEvent::WriteGlobal { global: global.0, value: v });
            }
            Statement::Drop { place, .. } => {
                let Some(v) = st.read_place(arena, f, place) else {
                    return false;
                };
                let tk = f
                    .locals
                    .get(place.local.index())
                    .map(|l| type_key(&l.ty))
                    .unwrap_or_else(|| "unit".into());
                st.events.push(SymEvent::Drop { ty_key: tk, value: v });
                st.asserted.clear();
                st.lt_facts.retain(|&(a, b)| a != place.local && b != place.local);
            }
            Statement::Swap { a, b, .. } => {
                st.lt_facts.clear();
                let (Some(va), Some(vb)) = (
                    st.read_place(arena, f, a),
                    st.read_place(arena, f, b),
                ) else {
                    return false;
                };
                if !st.write_place(arena, f, a, vb) || !st.write_place(arena, f, b, va) {
                    return false;
                }
                st.asserted.clear();
            }
            Statement::CapabilityCall { cap, method, args, dst, .. } => {
                let mut sargs = Vec::with_capacity(args.len());
                for a in args {
                    let Some(sv) = st.read_op(arena, f, a) else {
                        return false;
                    };
                    sargs.push(sv);
                }
                st.effect_epoch += 1;
                st.events.push(SymEvent::CapCall {
                    cap: cap.clone(),
                    method: method.clone(),
                    args: sargs.clone(),
                });
                if let Some(d) = dst {
                    let tk = f
                        .locals
                        .get(d.local.index())
                        .map(|l| type_key(&l.ty))
                        .unwrap_or_else(|| "unit".into());
                    let res = arena.intern(SymExpr::CallResult {
                        callee_id: 0xffff_fffe,
                        callee_name: format!("cap:{cap}.{method}"),
                        args: sargs,
                        epoch: st.effect_epoch,
                        ty_key: tk,
                    });
                    if !st.write_place(arena, f, d, res) {
                        return false;
                    }
                }
                st.invalidate_arg_refs(arena, f, args, &format!("cap:{cap}.{method}"));
                st.heap_state = arena.intern(SymExpr::Aggregate {
                    tag: format!("cap_hs:{}", st.effect_epoch),
                    elems: vec![st.heap_state],
                });
                st.asserted.clear();
                st.lt_facts.clear();
            }
            Statement::Assign { place, rvalue, .. } => {
                let dst_is_ref = place.is_plain_local()
                    && matches!(
                        f.locals.get(place.local.index()).map(|l| &l.ty),
                        Some(Type::Ref { .. })
                    );
                let val = match rvalue {
                    Rvalue::Use(op) => {
                        if let Operand::Copy(src) | Operand::Move(src) = op {
                            if src.is_plain_local() {
                                if let Some(&target) = st.refs.get(&src.local) {
                                    if !place.is_plain_local() {
                                        return false;
                                    }
                                    if matches!(op, Operand::Move(_)) {
                                        st.refs.remove(&src.local);
                                    }
                                    st.locals.remove(&place.local);
                                    st.refs.insert(place.local, target);
                                    continue;
                                }
                            }
                        }
                        if dst_is_ref && !place.is_plain_local() {
                            return false;
                        }
                        let Some(v) = st.read_op(arena, f, op) else {
                            return false;
                        };
                        v
                    }
                    Rvalue::Borrow { mutable, place: src } => {
                        if src.is_plain_local() && place.is_plain_local() {
                            st.locals.remove(&place.local);
                            st.refs.insert(place.local, src.local);
                            continue;
                        }
                        let Some(base) = st.read_place(arena, f, src) else {
                            return false;
                        };
                        let mut tag_parts = Vec::with_capacity(src.projections.len());
                        let mut elems = vec![st.heap_state, base];
                        for pr in &src.projections {
                            match pr {
                                Projection::Deref => tag_parts.push("D".to_owned()),
                                Projection::Field(i) => tag_parts.push(format!("F{i}")),
                                Projection::Downcast(c) => tag_parts.push(format!("C{c}")),
                                Projection::Index(il) => {
                                    tag_parts.push("I".to_owned());
                                    elems.push(st.read_local(arena, f, *il));
                                }
                            }
                        }
                        st.refs.remove(&place.local);
                        arena.intern(SymExpr::Aggregate {
                            tag: format!("borrow:{mutable}:{}", tag_parts.join(".")),
                            elems,
                        })
                    }
                    Rvalue::BinaryOp { op, lhs, rhs } => {
                        let (Some(lv), Some(rv)) = (
                            st.read_op(arena, f, lhs),
                            st.read_op(arena, f, rhs),
                        ) else {
                            return false;
                        };
                        let tk = op_ty_key(f, lhs);
                        match op {
                            BinOp::CheckedAdd | BinOp::CheckedSub | BinOp::CheckedMul => {
                                let proved_safe = match (
                                    st.interval_for(arena, f, lhs),
                                    st.interval_for(arena, f, rhs),
                                    Interval::for_type_key(&tk),
                                ) {
                                    (Some(l), Some(r), Some(b)) => match op {
                                        BinOp::CheckedAdd => l
                                            .lo
                                            .checked_add(r.lo)
                                            .zip(l.hi.checked_add(r.hi))
                                            .is_some_and(|(lo, hi)| Interval { lo, hi }.contains_bounds(b)),
                                        BinOp::CheckedSub => l
                                            .lo
                                            .checked_sub(r.hi)
                                            .zip(l.hi.checked_sub(r.lo))
                                            .is_some_and(|(lo, hi)| Interval { lo, hi }.contains_bounds(b)),
                                        BinOp::CheckedMul => match (
                                            l.lo.checked_mul(r.lo),
                                            l.lo.checked_mul(r.hi),
                                            l.hi.checked_mul(r.lo),
                                            l.hi.checked_mul(r.hi),
                                        ) {
                                            (Some(p0), Some(p1), Some(p2), Some(p3)) => Interval {
                                                lo: p0.min(p1).min(p2).min(p3),
                                                hi: p0.max(p1).max(p2).max(p3),
                                            }
                                            .contains_bounds(b),
                                            _ => false,
                                        },
                                        _ => false,
                                    },
                                    _ => false,
                                };
                                let rel_safe = !proved_safe
                                    && *op == BinOp::CheckedAdd
                                    && matches!(
                                        rhs,
                                        Operand::Const(ConstValue::I32(1) | ConstValue::U32(1) | ConstValue::I64(1) | ConstValue::U64(1))
                                    )
                                    && matches!(
                                        lhs,
                                        Operand::Copy(p) | Operand::Move(p)
                                            // Copies share a symbolic value. A later overwrite changes
                                            // that symbol, so it cannot inherit the overflow proof.
                                            if p.is_plain_local() && st.lt_facts.iter().any(|&(a, _)| {
                                                st.locals.get(&a) == Some(&lv)
                                                    && f.locals.get(a.index()).zip(f.locals.get(p.local.index()))
                                                        .is_some_and(|(src, dst)| src.ty == dst.ty)
                                            })
                                    );
                                if !proved_safe && !rel_safe {
                                    let ov = arena.make_overflow(*op, &tk, lv, rv);
                                    st.traps.push((TrapCode::IntegerOverflow, ov, st.events.clone()));
                                }
                            }
                            BinOp::CheckedDiv | BinOp::CheckedRem => {
                                let z = arena.intern(SymExpr::Const(match tk.as_str() {
                                    "i32" => SymConst::I32(0),
                                    "u32" => SymConst::U32(0),
                                    "i64" => SymConst::I64(0),
                                    _ => SymConst::U64(0),
                                }));
                                let dz = arena.make_binop(BinOp::Eq, &tk, rv, z);
                                st.traps.push((TrapCode::DivideByZero, dz, st.events.clone()));
                                if tk == "i32" || tk == "i64" {
                                    let min_c = arena.intern(SymExpr::Const(if tk == "i32" {
                                        SymConst::I32(i32::MIN)
                                    } else {
                                        SymConst::I64(i64::MIN)
                                    }));
                                    let neg1 = arena.intern(SymExpr::Const(if tk == "i32" {
                                        SymConst::I32(-1)
                                    } else {
                                        SymConst::I64(-1)
                                    }));
                                    let is_min = arena.make_binop(BinOp::Eq, &tk, lv, min_c);
                                    let is_neg1 = arena.make_binop(BinOp::Eq, &tk, rv, neg1);
                                    let ov = arena.make_and(is_min, is_neg1);
                                    st.traps.push((TrapCode::IntegerOverflow, ov, st.events.clone()));
                                }
                            }
                            BinOp::Shl | BinOp::Shr => {
                                let w = if tk == "i64" || tk == "u64" { 64 } else { 32 };
                                let wc = arena.intern(SymExpr::Const(SymConst::U32(w)));
                                let ov = arena.make_binop(BinOp::Ge, "u32", rv, wc);
                                st.traps.push((TrapCode::IntegerOverflow, ov, st.events.clone()));
                            }
                            _ => {}
                        }
                        arena.make_binop(*op, &tk, lv, rv)
                    }
                    Rvalue::UnaryOp { op, operand } => {
                        let Some(ov) = st.read_op(arena, f, operand) else {
                            return false;
                        };
                        let tk = op_ty_key(f, operand);
                        if matches!(op, UnOp::CheckedNeg) {
                            let nov = arena.make_neg_overflow(&tk, ov);
                            if !matches!(arena.get(nov), SymExpr::Const(SymConst::Bool(false))) {
                                st.traps.push((TrapCode::IntegerOverflow, nov, st.events.clone()));
                            }
                        }
                        arena.intern(SymExpr::Un { op: *op, ty_key: tk, operand: ov })
                    }
                    Rvalue::Cast { kind, operand } => {
                        let Some(ov) = st.read_op(arena, f, operand) else {
                            return false;
                        };
                        let res = arena.intern(SymExpr::Cast { kind: *kind, operand: ov });
                        if matches!(
                            kind,
                            crate::ir::CastKind::I64ToI32Checked
                                | crate::ir::CastKind::U64ToU32Checked
                                | crate::ir::CastKind::I64ToU64Checked
                                | crate::ir::CastKind::U64ToI64Checked
                                | crate::ir::CastKind::I32ToU32Checked
                                | crate::ir::CastKind::U32ToI32Checked
                                | crate::ir::CastKind::F32ToI32Checked
                                | crate::ir::CastKind::F32ToU32Checked
                                | crate::ir::CastKind::F64ToU32Checked
                                | crate::ir::CastKind::F64ToI64Checked
                        ) {
                            let pred = arena.intern(SymExpr::Opaque {
                                id: 900_000 + (*kind as u32),
                                label: format!("cast_ov:{kind:?}:{ov:?}"),
                            });
                            st.traps.push((TrapCode::IntegerOverflow, pred, st.events.clone()));
                        }
                        res
                    }
                    Rvalue::Aggregate { kind, operands } => {
                        let mut elems = Vec::with_capacity(operands.len());
                        for o in operands {
                            let Some(v) = st.read_op(arena, f, o) else {
                                return false;
                            };
                            elems.push(v);
                        }
                        let tag = match kind {
                            crate::ir::AggregateKind::Vec2 => "vec2".into(),
                            crate::ir::AggregateKind::Vec3 => "vec3".into(),
                            crate::ir::AggregateKind::Vec4 => "vec4".into(),
                            crate::ir::AggregateKind::Mat4 => "mat4".into(),
                            other => format!("{other:?}"),
                        };
                        arena.intern(SymExpr::Aggregate { tag, elems })
                    }
                    Rvalue::StaticBytes(bytes) => arena.intern(SymExpr::Const(SymConst::Bytes(bytes.clone()))),
                    Rvalue::ReadGlobal(gid) => {
                        let tk = module
                            .globals
                            .get(gid.index())
                            .map(|g| type_key(&g.ty))
                            .unwrap_or_else(|| "unit".into());
                        arena.intern(SymExpr::Global {
                            id: gid.0,
                            epoch: st.global_epoch,
                            ty_key: tk,
                        })
                    }
                    Rvalue::EnumTag(p) => {
                        let Some(v) = st.read_place(arena, f, p) else {
                            return false;
                        };
                        arena.intern(SymExpr::Extract { base: v, idx: 0xffff_1000 })
                    }
                    Rvalue::Len(p) => {
                        let Some(v) = st.read_place(arena, f, p) else {
                            return false;
                        };
                        arena.intern(SymExpr::Extract { base: v, idx: 0xffff_2000 })
                    }
                    other => {
                        st.effect_epoch += 1;
                        let encoded = {
                            let mut read_p = |a: &mut SymArena, p: &Place| st.read_place(a, f, p);
                            crate::opt_verify::sym::encode_other_rvalue(other, arena, f, &mut read_p)
                        };
                        let Some((name, mut args)) = encoded else {
                            return false;
                        };
                        if dst_is_ref {
                            args.push(st.heap_state);
                        }
                        st.events.push(SymEvent::MemEffect { kind: name.clone(), args: args.clone() });
                        let tok = arena.intern(SymExpr::CallResult {
                            callee_id: 0xffff_fff1,
                            callee_name: name,
                            args,
                            epoch: st.effect_epoch,
                            ty_key: f
                                .locals
                                .get(place.local.index())
                                .map(|l| type_key(&l.ty))
                                .unwrap_or_else(|| "unit".into()),
                        });
                        if matches!(
                            other,
                            Rvalue::TableGetMut { .. }
                                | Rvalue::BufferView { mutable: true, .. }
                                | Rvalue::ColumnsProject { mutable: true, .. }
                                | Rvalue::Subslice { mutable: true, .. }
                        ) {
                            st.heap_state = arena.intern(SymExpr::Aggregate {
                                tag: format!("ref_mut_hs:{}", st.effect_epoch),
                                elems: vec![st.heap_state, tok],
                            });
                        }
                        tok
                    }
                };
                // Any plain local overwrite invalidates asserted predicate on old symbolic id only
                // if future assert reads the overwritten local (tracked via new SymId automatically).
                if !st.write_place(arena, f, place, val) {
                    return false;
                }
                if !place.is_plain_local() {
                    // Indirect/projected write could alias a previously asserted local.
                    st.asserted.clear();
                    st.lt_facts.clear();
                } else {
                    st.lt_facts.retain(|&(a, b)| a != place.local && b != place.local);
                }
            }
            other => {
                st.lt_facts.clear();
                st.effect_epoch += 1;
                let epoch = st.effect_epoch;
                let encoded = {
                    let mut read_p = |a: &mut SymArena, p: &Place| st.read_place(a, f, p);
                    crate::opt_verify::sym::encode_other_stmt(other, arena, f, &mut read_p)
                };
                let Some(eff) = encoded else {
                    return false;
                };
                if eff.invokes_callback {
                    st.global_epoch += 1;
                    st.invalidate_ref_targets(arena, f, &eff.tag);
                    st.heap_state = arena.intern(SymExpr::Aggregate {
                        tag: format!("cb_hs:{epoch}"),
                        elems: vec![st.heap_state],
                    });
                }
                st.events.push(SymEvent::MemEffect {
                    kind: eff.tag.clone(),
                    args: eff.args.clone(),
                });
                if let Some(cp) = eff.mut_place {
                    let tk = f
                        .locals
                        .get(cp.local.index())
                        .map(|l| type_key(&l.ty))
                        .unwrap_or_else(|| "unit".into());
                    let tok = arena.intern(SymExpr::CallResult {
                        callee_id: 0xffff_ffed,
                        callee_name: format!("mut:{}", eff.tag),
                        args: eff.args.clone(),
                        epoch,
                        ty_key: tk,
                    });
                    if !st.write_place(arena, f, cp, tok) {
                        return false;
                    }
                }
                if let Some(d) = eff.dst {
                    let tk = f
                        .locals
                        .get(d.local.index())
                        .map(|l| type_key(&l.ty))
                        .unwrap_or_else(|| "unit".into());
                    let tok = arena.intern(SymExpr::CallResult {
                        callee_id: 0xffff_ffef,
                        callee_name: eff.tag,
                        args: eff.args,
                        epoch,
                        ty_key: tk,
                    });
                    if !st.write_place(arena, f, d, tok) {
                        return false;
                    }
                }
                st.asserted.clear();
            }
        }
    }
    true
}

/// Checks lockstep CFG bisimulation across every reachable block of `(before_fn, after_fn)`.
/// Independently verifies leading loop-invariant `Assert`s hoisted from a
/// closed single-preheader loop header into the end of its sole `Goto(header)`
/// preheader, returning `(before_header_skip_prefix, after_pre_keep_len)`.
fn find_verified_hoisted_asserts(
    before_fn: &Function,
    after_fn: &Function,
) -> (BTreeMap<BlockId, usize>, BTreeMap<BlockId, usize>) {
    let mut skip_before_hdr = BTreeMap::new();
    let mut trim_after_pre = BTreeMap::new();
    if !before_fn.call_cleanup.is_empty()
        || !before_fn.trap_cleanup.is_empty()
        || !after_fn.call_cleanup.is_empty()
        || !after_fn.trap_cleanup.is_empty()
        || before_fn.blocks.len() != after_fn.blocks.len()
        || before_fn.entry_block != after_fn.entry_block
    {
        return (skip_before_hdr, trim_after_pre);
    }
    let nblocks = before_fn.blocks.len();
    let mut preds: BTreeMap<BlockId, Vec<BlockId>> = BTreeMap::new();
    for bb in &before_fn.blocks {
        for s in bb.terminator.successors() {
            preds.entry(s).or_default().push(bb.id);
        }
    }
    let mut reachable = vec![false; nblocks];
    let mut stack = vec![before_fn.entry_block];
    while let Some(b) = stack.pop() {
        if b.index() < nblocks && !reachable[b.index()] {
            reachable[b.index()] = true;
            stack.extend(before_fn.blocks[b.index()].terminator.successors());
        }
    }
    let mut borrowed = BTreeSet::new();
    for bb in &before_fn.blocks {
        for s in &bb.stmts {
            if let Statement::Assign {
                rvalue: Rvalue::Borrow { place, .. } | Rvalue::Subslice { place, .. },
                ..
            } = s
            {
                borrowed.insert(place.local);
            }
        }
    }
    let assert_eq = |a: &Statement, b: &Statement| match (a, b) {
        (
            Statement::Assert { cond: ca, code: cda, .. },
            Statement::Assert { cond: cb, code: cdb, .. },
        ) => ca == cb && cda == cdb,
        _ => false,
    };

    for hi in 0..nblocks {
        let header = before_fn.blocks[hi].id;
        if header == before_fn.entry_block || !reachable[hi] {
            continue;
        }
        let Some(hpreds) = preds.get(&header) else { continue };
        if hpreds.len() != 2 {
            continue;
        }
        let (pre, latch) = if hpreds[0].index() < hi && hpreds[1].index() >= hi {
            (hpreds[0], hpreds[1])
        } else if hpreds[1].index() < hi && hpreds[0].index() >= hi {
            (hpreds[1], hpreds[0])
        } else {
            continue;
        };
        if !reachable[pre.index()]
            || !reachable[latch.index()]
            || latch.index() >= nblocks
            || !matches!(before_fn.blocks[pre.index()].terminator, Terminator::Goto(t) if t == header)
            || !matches!(after_fn.blocks[pre.index()].terminator, Terminator::Goto(t) if t == header)
            || trim_after_pre.contains_key(&pre)
        {
            continue;
        }
        let mut loop_closed = true;
        for (bi, bb) in before_fn.blocks.iter().enumerate().take(latch.index() + 1).skip(hi) {
            for s in bb.terminator.successors() {
                let bad_latch = bi == latch.index() && s != header;
                let bad_mid =
                    bi != hi && bi != latch.index() && (s.index() < hi || s.index() > latch.index());
                if bad_latch || bad_mid {
                    loop_closed = false;
                }
            }
        }
        if !loop_closed {
            continue;
        }
        let mut written = BTreeSet::new();
        for bb in before_fn.blocks.iter().take(latch.index() + 1).skip(hi) {
            for stmt in &bb.stmts {
                match stmt {
                    Statement::Assign { place, .. } => {
                        written.insert(place.local);
                    }
                    Statement::Swap { a, b, .. } => {
                        written.insert(a.local);
                        written.insert(b.local);
                    }
                    Statement::CapabilityCall { dst: Some(p), .. }
                    | Statement::TableRemove { dst: Some(p), .. }
                    | Statement::TableSwapRemove { dst: Some(p), .. }
                    | Statement::TableTake { dst: p, .. }
                    | Statement::ColumnsPop { dst: Some(p), .. }
                    | Statement::ColumnsRemove { dst: Some(p), .. }
                    | Statement::ColumnsSwapRemove { dst: Some(p), .. }
                    | Statement::ColumnsWithAt { dst: Some(p), .. } => {
                        written.insert(p.local);
                    }
                    _ => {}
                }
            }
            if let Terminator::Call { dst: Some(p), .. } = &bb.terminator {
                written.insert(p.local);
            }
        }

        let b_hdr = &before_fn.blocks[hi].stmts;
        let a_pre = &after_fn.blocks[pre.index()].stmts;
        let b_pre = &before_fn.blocks[pre.index()].stmts;
        if a_pre.len() <= b_pre.len() {
            continue;
        }
        let extra = a_pre.len() - b_pre.len();
        let tail = &a_pre[b_pre.len()..];
        let mut matched_indices = Vec::with_capacity(extra);
        let mut ok = true;
        let mut scan = 0usize;
        for t_stmt in tail {
            let Statement::Assert { cond, .. } = t_stmt else {
                ok = false;
                break;
            };
            let inv = match cond {
                Operand::Const(_) => true,
                Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
                    !written.contains(&p.local) && !borrowed.contains(&p.local)
                }
                _ => false,
            };
            if !inv {
                ok = false;
                break;
            }
            while scan < b_hdr.len() && matches!(b_hdr[scan], Statement::Nop { .. }) {
                scan += 1;
            }
            if scan >= b_hdr.len() || !assert_eq(&b_hdr[scan], t_stmt) {
                ok = false;
                break;
            }
            matched_indices.push(scan);
            scan += 1;
        }
        if ok && matched_indices.len() == extra {
            skip_before_hdr.insert(header, scan);
            trim_after_pre.insert(pre, b_pre.len());
        }
    }
    (skip_before_hdr, trim_after_pre)
}

pub fn check_cfg_bisimulation(
    before_mod: &Module,
    before_fn: &Function,
    after_mod: &Module,
    after_fn: &Function,
) -> BisimResult {
    if before_fn.blocks.is_empty() || after_fn.blocks.is_empty() {
        return BisimResult::Unknown("empty CFG".into());
    }
    let before_ivs = compute_entry_intervals(before_fn);
    let after_ivs = compute_entry_intervals(after_fn);
    let before_lts = compute_entry_lt_facts(before_fn);
    let after_lts = compute_entry_lt_facts(after_fn);
    let live_in = compute_live_in(before_fn);
    let (skip_before_hdr, trim_after_pre) = find_verified_hoisted_asserts(before_fn, after_fn);

    let mut arena = SymArena::new();
    let mut visited: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut queue: VecDeque<(BlockId, BlockId)> = VecDeque::new();
    queue.push_back((before_fn.entry_block, after_fn.entry_block));
    let mut obligations = 0usize;

    let collect_borrowed = |f: &Function| -> BTreeSet<LocalId> {
        let mut s = BTreeSet::new();
        for bb in &f.blocks {
            for stmt in &bb.stmts {
                if let Statement::Assign {
                    rvalue: Rvalue::Borrow { place, .. },
                    ..
                } = stmt
                {
                    s.insert(place.local);
                }
            }
        }
        s
    };
    let mut fn_borrowed = collect_borrowed(before_fn);
    fn_borrowed.extend(collect_borrowed(after_fn));

    while let Some((b_id, a_id)) = queue.pop_front() {
        if !visited.insert((b_id.0, a_id.0)) {
            continue;
        }
        let (Some(b_bb), Some(a_bb)) = (
            before_fn.blocks.get(b_id.index()),
            after_fn.blocks.get(a_id.index()),
        ) else {
            return BisimResult::Unknown("invalid block reference".into());
        };
        let b_entry_iv = before_ivs
            .get(b_id.index())
            .and_then(|v| v.clone())
            .unwrap_or_else(|| vec![None; before_fn.locals.len()]);
        let a_entry_iv = after_ivs
            .get(a_id.index())
            .and_then(|v| v.clone())
            .unwrap_or_else(|| vec![None; after_fn.locals.len()]);

        // Build identical symbolic entry states for all shared locals.
        let mut init_locals = BTreeMap::new();
        let mut b_sym_ivs = std::collections::HashMap::new();
        let mut a_sym_ivs = std::collections::HashMap::new();
        for l in &before_fn.locals {
            let s = arena.intern(SymExpr::Param {
                index: l.id.0 as usize,
                name: format!("b{}_l{}", b_id.0, l.id.0),
                ty_key: type_key(&l.ty),
            });
            init_locals.insert(l.id, s);
            if let Some(iv) = b_entry_iv.get(l.id.index()).copied().flatten() {
                b_sym_ivs.insert(s, iv);
            }
            if let Some(iv) = a_entry_iv.get(l.id.index()).copied().flatten() {
                a_sym_ivs.insert(s, iv);
            }
        }

        let heap_entry = arena.intern(SymExpr::Param {
            index: 0x00ff_0000 + b_id.0 as usize,
            name: format!("b{}_heap", b_id.0),
            ty_key: "heap".into(),
        });
        let mut b_state = BlockState {
            locals: init_locals.clone(),
            refs: BTreeMap::new(),
            fn_borrowed: fn_borrowed.clone(),
            heap_state: heap_entry,
            events: Vec::new(),
            traps: Vec::new(),
            asserted: BTreeSet::new(),
            effect_epoch: 0,
            global_epoch: 0,
            entry_sym_intervals: b_sym_ivs,
            lt_facts: before_lts
                .get(b_id.index())
                .and_then(|v| v.clone())
                .unwrap_or_default(),
        };
        let mut a_state = BlockState {
            locals: init_locals,
            refs: BTreeMap::new(),
            fn_borrowed: fn_borrowed.clone(),
            heap_state: heap_entry,
            events: Vec::new(),
            traps: Vec::new(),
            asserted: BTreeSet::new(),
            effect_epoch: 0,
            global_epoch: 0,
            entry_sym_intervals: a_sym_ivs,
            lt_facts: after_lts
                .get(a_id.index())
                .and_then(|v| v.clone())
                .unwrap_or_default(),
        };

        let b_stmts = skip_before_hdr
            .get(&b_id)
            .map_or(b_bb.stmts.as_slice(), |&skip| &b_bb.stmts[skip..]);
        let a_stmts = trim_after_pre
            .get(&a_id)
            .map_or(a_bb.stmts.as_slice(), |&keep| &a_bb.stmts[..keep]);
        if !step_block_stmts(before_mod, before_fn, b_stmts, &mut b_state, &mut arena)
            || !step_block_stmts(after_mod, after_fn, a_stmts, &mut a_state, &mut arena)
        {
            return BisimResult::Unknown("unsupported statement in block bisimulation".into());
        }

        // Check Inline: before block calls a single-block callee jumping to `next`,
        // while after block absorbed it and ends with `Goto(next)`.
        if let (
            Terminator::Call {
                callee: Operand::FuncRef(cid),
                args,
                dst,
                next,
                ..
            },
            Terminator::Goto(a_next),
        ) = (&b_bb.terminator, &a_bb.terminator)
        {
            if let Some(callee) = before_mod.functions.get(cid.index()) {
                if callee.blocks.len() == 1
                    && callee.is_fast_math == before_fn.is_fast_math
                    && callee.call_cleanup.is_empty()
                    && callee.trap_cleanup.is_empty()
                    && callee.intrinsic.is_none()
                    && callee.extern_c.is_none()
                    && callee.locals.iter().all(|l| !l.ty.is_scoped_borrow())
                    && callee.param_count == args.len()
                {
                    let cbb = &callee.blocks[callee.entry_block.index()];
                    if let Terminator::Return { value: ret_val, .. } = &cbb.terminator {
                        let caller_locals = b_state.locals.clone();
                        let caller_refs = b_state.refs.clone();
                        let mut arg_syms = Vec::with_capacity(args.len());
                        let mut args_ok = true;
                        for a in args {
                            match b_state.read_op(&mut arena, before_fn, a) {
                                Some(sv) => arg_syms.push(sv),
                                None => {
                                    args_ok = false;
                                    break;
                                }
                            }
                        }
                        if args_ok {
                            let mut c_locals = BTreeMap::new();
                            for (pi, sv) in arg_syms.into_iter().enumerate() {
                                c_locals.insert(LocalId(pi as u32), sv);
                            }
                            b_state.locals = c_locals;
                            b_state.refs.clear();
                            if step_block_stmts(before_mod, callee, &cbb.stmts, &mut b_state, &mut arena) {
                                if let Some(ret_sym) = b_state.read_op(&mut arena, callee, ret_val) {
                                    b_state.locals = caller_locals;
                                    b_state.refs = caller_refs;
                                    let write_ok = match dst {
                                        Some(d) => b_state.write_place(&mut arena, before_fn, d, ret_sym),
                                        None => true,
                                    };
                                    if write_ok && b_state.events == a_state.events && b_state.traps == a_state.traps {
                                        let Some(li) = live_in.get(next.index()) else {
                                            return BisimResult::Unknown("missing live_in for inline next".into());
                                        };
                                        let mut all_ok = true;
                                        for &lid in li {
                                            if b_state.refs.get(&lid) != a_state.refs.get(&lid)
                                                || b_state.locals.get(&lid).copied()
                                                    != a_state.locals.get(&lid).copied()
                                            {
                                                all_ok = false;
                                                break;
                                            }
                                        }
                                        if all_ok {
                                            obligations += 1;
                                            queue.push_back((*next, *a_next));
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Check ColdOutline: after block calls `__cold_outline_*` terminating in Trap.
        if let (
            Terminator::Trap { code: b_code, .. },
            Terminator::Call { callee: Operand::FuncRef(cid), args, .. },
        ) = (&b_bb.terminator, &a_bb.terminator)
        {
            if let Some(helper) = after_mod.functions.get(cid.index()) {
                if helper.name.starts_with("__cold_outline_")
                    && helper.blocks.len() == 1
                    && helper.locals.iter().all(|l| !l.ty.is_scoped_borrow())
                {
                    let hbb = &helper.blocks[0];
                    if let Terminator::Trap { code: h_code, .. } = hbb.terminator {
                        let saved_locals = a_state.locals.clone();
                        let saved_refs = a_state.refs.clone();
                        let mut arg_syms = Vec::with_capacity(args.len());
                        let mut args_ok = true;
                        for a in args {
                            match a_state.read_op(&mut arena, after_fn, a) {
                                Some(sv) => arg_syms.push(sv),
                                None => {
                                    args_ok = false;
                                    break;
                                }
                            }
                        }
                        if args_ok {
                            a_state.locals.clear();
                            a_state.refs.clear();
                            for (pi, sv) in arg_syms.into_iter().enumerate() {
                                a_state.locals.insert(LocalId(pi as u32), sv);
                            }
                            if step_block_stmts(after_mod, helper, &hbb.stmts, &mut a_state, &mut arena) {
                                if b_code == &h_code
                                    && b_state.events == a_state.events
                                    && b_state.traps == a_state.traps
                                {
                                    obligations += 1;
                                    a_state.locals = saved_locals;
                                    a_state.refs = saved_refs;
                                    continue;
                                }
                                return BisimResult::Mismatch {
                                    detail: format!("outlined cold block {} changed trap/events", b_id.0),
                                };
                            }
                        }
                    }
                }
            }
        }

        if b_state.events != a_state.events {
            return BisimResult::Mismatch {
                detail: format!("block {} event/drop trace differs", b_id.0),
            };
        }
        if b_state.traps != a_state.traps {
            return BisimResult::Mismatch {
                detail: format!("block {} trap conditions or trap order differ", b_id.0),
            };
        }
        obligations += 1;

        // Match terminators and check successor live-in equality!
        let check_live_out = |succ_b: BlockId, bs: &BlockState, as_: &BlockState| -> Result<(), LocalId> {
            if bs.heap_state != as_.heap_state {
                return Err(LocalId(u32::MAX - 1));
            }
            let Some(li) = live_in.get(succ_b.index()) else {
                return Err(LocalId(u32::MAX));
            };
            for &lid in li {
                if bs.refs.get(&lid) != as_.refs.get(&lid)
                    || bs.locals.get(&lid).copied() != as_.locals.get(&lid).copied()
                {
                    return Err(lid);
                }
            }
            Ok(())
        };

        match (&b_bb.terminator, &a_bb.terminator) {
            (Terminator::Goto(bt), Terminator::Goto(at)) => {
                if let Err(lid) = check_live_out(*bt, &b_state, &a_state) {
                    return BisimResult::Unknown(format!(
                        "block {} live-out local {} differs on goto (b={:?} a={:?})",
                        b_id.0,
                        lid.0,
                        b_state.locals.get(&lid).map(|s| arena.get(*s)),
                        a_state.locals.get(&lid).map(|s| arena.get(*s))
                    ));
                }
                queue.push_back((*bt, *at));
            }
            (
                Terminator::Branch { cond: bc, then_block: bt, else_block: be, .. },
                Terminator::Branch { cond: ac, then_block: at, else_block: ae, .. },
            ) => {
                let (Some(bv), Some(av)) = (
                    b_state.read_op(&mut arena, before_fn, bc),
                    a_state.read_op(&mut arena, after_fn, ac),
                ) else {
                    return BisimResult::Unknown(format!("block {} branch condition unreadable", b_id.0));
                };
                if bv != av {
                    return BisimResult::Unknown(format!("block {} branch condition differs", b_id.0));
                }
                if check_live_out(*bt, &b_state, &a_state).is_err()
                    || check_live_out(*be, &b_state, &a_state).is_err()
                {
                    return BisimResult::Unknown(format!("block {} live-out differs on branch", b_id.0));
                }
                queue.push_back((*bt, *at));
                queue.push_back((*be, *ae));
            }
            (
                Terminator::SwitchInt { discr: bd, targets: bt, otherwise: bo, .. },
                Terminator::SwitchInt { discr: ad, targets: at, otherwise: ao, .. },
            ) if bt.len() == at.len() => {
                let (Some(bv), Some(av)) = (
                    b_state.read_op(&mut arena, before_fn, bd),
                    a_state.read_op(&mut arena, after_fn, ad),
                ) else {
                    return BisimResult::Unknown(format!("block {} switch discr unreadable", b_id.0));
                };
                if bv != av {
                    return BisimResult::Unknown(format!("block {} switch discr differs", b_id.0));
                }
                for ((bk, bb_t), (ak, ab_t)) in bt.iter().zip(at.iter()) {
                    if bk != ak || check_live_out(*bb_t, &b_state, &a_state).is_err() {
                        return BisimResult::Unknown(format!("block {} switch target differs", b_id.0));
                    }
                    queue.push_back((*bb_t, *ab_t));
                }
                if check_live_out(*bo, &b_state, &a_state).is_err() {
                    return BisimResult::Unknown(format!("block {} switch otherwise differs", b_id.0));
                }
                queue.push_back((*bo, *ao));
            }
            (
                Terminator::Call { callee: bc, args: ba, dst: bd, next: bn, .. },
                Terminator::Call { callee: ac, args: aa, dst: ad, next: an, .. },
            ) if ba.len() == aa.len() && bd == ad => {
                let callees_match = match (bc, ac) {
                    (Operand::FuncRef(bf), Operand::FuncRef(af)) => {
                        let bn_s = before_mod.functions.get(bf.index()).map(|f| f.name.as_str());
                        let an_s = after_mod.functions.get(af.index()).map(|f| f.name.as_str());
                        bn_s == an_s
                    }
                    _ => match (
                        b_state.read_op(&mut arena, before_fn, bc),
                        a_state.read_op(&mut arena, after_fn, ac),
                    ) {
                        (Some(bv), Some(av)) => bv == av,
                        _ => false,
                    },
                };
                if !callees_match {
                    return BisimResult::Unknown(format!("block {} callee differs", b_id.0));
                }
                for (b_arg, a_arg) in ba.iter().zip(aa.iter()) {
                    let (Some(bv), Some(av)) = (
                        b_state.read_op(&mut arena, before_fn, b_arg),
                        a_state.read_op(&mut arena, after_fn, a_arg),
                    ) else {
                        return BisimResult::Unknown(format!("block {} call arg unreadable", b_id.0));
                    };
                    if bv != av {
                        return BisimResult::Unknown(format!("block {} call arg differs", b_id.0));
                    }
                }
                if check_live_out(*bn, &b_state, &a_state).is_err() {
                    return BisimResult::Unknown(format!("block {} live-out differs on call", b_id.0));
                }
                queue.push_back((*bn, *an));
            }
            (Terminator::Return { value: bv, .. }, Terminator::Return { value: av, .. }) => {
                let (Some(br), Some(ar)) = (
                    b_state.read_op(&mut arena, before_fn, bv),
                    a_state.read_op(&mut arena, after_fn, av),
                ) else {
                    return BisimResult::Unknown(format!("block {} return value unreadable", b_id.0));
                };
                if br != ar {
                    return BisimResult::Unknown(format!("block {} return value differs", b_id.0));
                }
            }
            (Terminator::Trap { code: bc, .. }, Terminator::Trap { code: ac, .. }) if bc == ac => {}
            (Terminator::Unreachable { .. }, Terminator::Unreachable { .. }) => {}
            _ => {
                return BisimResult::Unknown(format!("block {} terminator shape differs", b_id.0));
            }
        }
        let _ = Type::Unit;
    }

    BisimResult::Proved { obligations }
}
