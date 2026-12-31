//! Profile-guided guarded runtime-value specialization on MIR.
//!
//! Unlike static call-site specialization (`slime_mir::opt::passes::specialize`),
//! this pass handles dominant scalar argument values observed at runtime in
//! Day-1 profiles (for example configuration flags, mode tags, or divisors passed
//! through variables). Every specialization is protected by an exact bit-equality
//! entry guard (`CastKind::F32ToBits`/`F64ToBits` for floats so `-0.0`, `+0.0`,
//! and distinct NaN payloads never collide), guaranteeing identical semantics on
//! every unseen Day-2 input.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use slime_mir::opt::{parse_const_arg_key, sha256_hex, ProfileData};
use slime_mir::{
    BasicBlock, BinOp, BlockId, CastKind, ConstValue, FuncId, Function, LocalDecl, LocalId, Module,
    Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};

use super::pgo::is_value_profile_scalar;

const MIN_VALUE_HITS: u64 = 16;
const MIN_SHARE_PCT: u64 = 80;
const MAX_GUARDED_SPECS: usize = 16;
const MAX_SPEC_BLOCKS: usize = 40;

/// Entry guard branch-weight and hot-clone metadata returned for `PgoApply`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GuardHint {
    pub(crate) orig_name: String,
    pub(crate) spec_name: String,
    pub(crate) guard_bb: u32,
    pub(crate) hot_hits: u64,
    pub(crate) slow_hits: u64,
}

/// Applies guarded runtime-value specializations from `profile` to `module`.
/// Returns `(specialized_count, guard_hints)`.
pub(crate) fn specialize_hot_values(
    module: &mut Module,
    profile: &ProfileData,
    protected: &BTreeSet<FuncId>,
) -> (usize, Vec<GuardHint>) {
    if profile.const_arg_hits.is_empty() {
        return (0, Vec::new());
    }

    // Group observed runtime argument counts per `(callee_name, param_idx)`.
    let mut grouped: BTreeMap<(&str, usize), Vec<(&str, u64)>> = BTreeMap::new();
    for ((callee, param_idx, key), &hits) in &profile.const_arg_hits {
        if hits > 0 {
            grouped
                .entry((callee.as_str(), *param_idx))
                .or_default()
                .push((key.as_str(), hits));
        }
    }

    let addr_taken = collect_addr_taken(module);
    let mut candidates: Vec<(FuncId, usize, String, ConstValue, u64, u64)> = Vec::new();
    for ((callee_name, param_idx), mut entries) in grouped {
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let total: u64 = entries.iter().fold(0u64, |acc, &(_, h)| acc.saturating_add(h));
        let (best_key, best_hits) = entries[0];
        if best_hits < MIN_VALUE_HITS || total == 0 {
            continue;
        }
        // Check `best_hits / total >= MIN_SHARE_PCT / 100` without floating point or overflow.
        if u128::from(best_hits) * 100 < u128::from(total) * u128::from(MIN_SHARE_PCT) {
            continue;
        }
        let Some(const_val) = parse_const_arg_key(best_key) else {
            continue;
        };
        let Some(func) = module.func_by_name(callee_name) else {
            continue;
        };
        let fid = func.id;
        if !is_eligible(module, func, param_idx, protected, &addr_taken) {
            continue;
        }
        candidates.push((
            fid,
            param_idx,
            best_key.to_owned(),
            const_val,
            best_hits,
            total.saturating_sub(best_hits),
        ));
    }

    candidates.sort_by(|a, b| b.4.cmp(&a.4).then_with(|| a.0.cmp(&b.0)).then_with(|| a.1.cmp(&b.1)));

    let mut specialized_fns = BTreeSet::new();
    let mut guard_hints = Vec::new();
    let mut created = 0usize;

    for (fid, param_idx, key, const_val, hot_hits, slow_hits) in candidates {
        if created >= MAX_GUARDED_SPECS || specialized_fns.contains(&fid) {
            continue;
        }
        let orig = module.functions[fid.index()].clone();
        if param_idx >= orig.param_count {
            continue;
        }
        let param_ty = orig.locals[param_idx].ty.clone();
        if !const_matches_type(&const_val, &param_ty) {
            continue;
        }
        let mut spec = orig.clone();
        let simplified = propagate_and_fold(&mut spec, param_idx, &const_val);
        if !simplified {
            continue;
        }
        let tag = &sha256_hex(format!("v04|{}|{}|{}", orig.name, param_idx, key).as_bytes())[..10];
        let spec_name = format!("{}__pgo_val_{tag}", orig.name);
        if module.func_by_name(&spec_name).is_some() {
            continue;
        }
        spec.name = spec_name.clone();
        spec.is_pub = false;
        let spec_id = module.add_function(spec);

        let guard_bb = insert_entry_guard(
            &mut module.functions[fid.index()],
            param_idx,
            &param_ty,
            &const_val,
            spec_id,
        );
        guard_hints.push(GuardHint {
            orig_name: orig.name,
            spec_name,
            guard_bb: guard_bb.0,
            hot_hits,
            slow_hits,
        });
        specialized_fns.insert(fid);
        created += 1;
    }

    (created, guard_hints)
}

fn is_eligible(
    module: &Module,
    f: &Function,
    param_idx: usize,
    protected: &BTreeSet<FuncId>,
    addr_taken: &std::collections::HashSet<FuncId>,
) -> bool {
    if f.is_pub
        || f.name == "main"
        || f.name.contains("__pgo_val_")
        || f.name.contains("__spec_")
        || f.name.contains("__cold_outline_")
        || f.intrinsic.is_some()
        || f.extern_c.is_some()
        || f.gpu_stage.is_some()
        || module.entry_points.contains(&f.id)
        || protected.contains(&f.id)
        || addr_taken.contains(&f.id)
        || !f.call_cleanup.is_empty()
        || !f.trap_cleanup.is_empty()
        || !f.narrow_views.is_empty()
        || !f.narrow_local_shapes.is_empty()
        || !f.secret_locals.is_empty()
        || f.param_takes.iter().any(|&t| t)
        || param_idx >= f.param_count
        || f.blocks.is_empty()
        || f.blocks.len() > MAX_SPEC_BLOCKS
    {
        return false;
    }
    if !is_value_profile_scalar(&f.locals[param_idx].ty) {
        return false;
    }
    // Skip recursive functions so the entry guard cannot self-recurse unproductively.
    let self_id = f.id;
    let is_self_recursive = f.blocks.iter().any(|bb| {
        matches!(
            &bb.terminator,
            Terminator::Call {
                callee: Operand::FuncRef(cid),
                ..
            } if *cid == self_id
        )
    });
    if is_self_recursive {
        return false;
    }
    // Parameter must never be overwritten or borrowed inside the body.
    let target = LocalId(param_idx as u32);
    let mutated_or_borrowed = f.blocks.iter().any(|bb| {
        let stmt_bad = bb.stmts.iter().any(|s| stmt_writes_or_borrows(s, target));
        let term_bad = matches!(
            &bb.terminator,
            Terminator::Call { dst: Some(p), .. } if p.local == target
        );
        stmt_bad || term_bad
    });
    !mutated_or_borrowed
}

fn stmt_writes_or_borrows(stmt: &Statement, target: LocalId) -> bool {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            place.local == target
                || matches!(rvalue, Rvalue::Borrow { place: src, .. } if src.local == target)
        }
        Statement::Swap { a, b, .. } => a.local == target || b.local == target,
        Statement::CapabilityCall { dst, .. } => dst.as_ref().is_some_and(|p| p.local == target),
        Statement::TableRemove { dst, .. }
        | Statement::TableSwapRemove { dst, .. }
        | Statement::ColumnsPop { dst, .. }
        | Statement::ColumnsRemove { dst, .. }
        | Statement::ColumnsSwapRemove { dst, .. }
        | Statement::ColumnsWithAt { dst, .. } => dst.as_ref().is_some_and(|p| p.local == target),
        Statement::TableTake { dst, .. } => dst.local == target,
        Statement::TableSet { table, .. }
        | Statement::TableSetAt { table, .. }
        | Statement::TableReserve { table, .. }
        | Statement::TableRetainMut { table, .. }
        | Statement::TablePairMut { table, .. }
        | Statement::TableForEachPairMut { table, .. } => table.local == target,
        Statement::ColumnsReserve { columns, .. }
        | Statement::ColumnsClear { columns, .. }
        | Statement::ColumnsPush { columns, .. }
        | Statement::ColumnsSetAt { columns, .. }
        | Statement::ColumnsRetainMut { columns, .. } => columns.local == target,
        _ => false,
    }
}

fn collect_addr_taken(module: &Module) -> std::collections::HashSet<FuncId> {
    let mut out = std::collections::HashSet::new();
    for f in &module.functions {
        for bb in &f.blocks {
            for s in &bb.stmts {
                crate::emit::collect_funcrefs_in_stmt(s, &mut out);
                if let Statement::ColumnsRetainMut { callback, .. }
                | Statement::ColumnsWithAt { callback, .. }
                | Statement::TableRetainMut { callback, .. }
                | Statement::TablePairMut { callback, .. }
                | Statement::TableForEachPairMut { callback, .. } = s
                {
                    out.insert(*callback);
                }
            }
            match &bb.terminator {
                Terminator::Call { callee, args, .. } => {
                    if !matches!(callee, Operand::FuncRef(_)) {
                        crate::emit::collect_funcrefs_in_operand(callee, &mut out);
                    }
                    for a in args {
                        crate::emit::collect_funcrefs_in_operand(a, &mut out);
                    }
                }
                Terminator::Branch { cond, .. } => {
                    crate::emit::collect_funcrefs_in_operand(cond, &mut out);
                }
                Terminator::SwitchInt { discr, .. } => {
                    crate::emit::collect_funcrefs_in_operand(discr, &mut out);
                }
                Terminator::Return { value, .. } => {
                    crate::emit::collect_funcrefs_in_operand(value, &mut out);
                }
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
    }
    out
}

fn const_matches_type(c: &ConstValue, ty: &Type) -> bool {
    matches!(
        (c, ty),
        (ConstValue::Bool(_), Type::Bool)
            | (ConstValue::I32(_), Type::I32)
            | (ConstValue::I64(_), Type::I64)
            | (ConstValue::U32(_), Type::U32)
            | (ConstValue::U64(_), Type::U64)
            | (ConstValue::F32(_), Type::F32)
            | (ConstValue::F64(_), Type::F64)
    )
}

/// Propagates `value` strictly through entry-block non-trapping integer/bool copies
/// and folds any operation, cast, branch, or switch whose inputs become constant.
/// Float constants are never substituted into operands (avoiding `f32` sNaN quietening
/// via `fmt_f32`); only exact `F32ToBits`/`F64ToBits` casts fold to integer bit patterns.
/// Returns `true` only when at least one `BinaryOp`, `Cast`, `Branch`, or `SwitchInt`
/// actually folds or collapses (preventing bloat from pure copy clones).
fn propagate_and_fold(f: &mut Function, param_idx: usize, value: &ConstValue) -> bool {
    let target = LocalId(param_idx as u32);
    let float_bits = match value {
        ConstValue::F32(v) => Some(ConstValue::U32(v.to_bits())),
        ConstValue::F64(v) => Some(ConstValue::U64(v.to_bits())),
        _ => None,
    };
    let mut consts: HashMap<LocalId, ConstValue> = HashMap::new();
    let mut borrowed: std::collections::HashSet<LocalId> = std::collections::HashSet::new();
    if float_bits.is_none() {
        consts.insert(target, value.clone());
    }
    let mut folded_any = false;

    let entry_id = f.entry_block;
    let Some(entry) = f.blocks.iter_mut().find(|b| b.id == entry_id) else {
        return false;
    };

    for stmt in &mut entry.stmts {
        match stmt {
            Statement::Assign { place, rvalue, .. } => {
                // Any borrow invalidates cached constants on the borrowed local (and
                // prevents subsequent writes through the ref from poisoning `consts`).
                if let Rvalue::Borrow { place: src, .. } = rvalue {
                    borrowed.insert(src.local);
                    consts.remove(&src.local);
                }
                if place.projections.iter().any(|p| matches!(p, slime_mir::Projection::Deref)) {
                    for b in &borrowed {
                        consts.remove(b);
                    }
                    consts.remove(&place.local);
                    continue;
                }
                if !place.is_plain_local() {
                    consts.remove(&place.local);
                    continue;
                }
                match rvalue {
                    Rvalue::Use(op) => {
                        let _ = subst_operand(op, &consts);
                        if let Operand::Const(c) = op {
                            if !matches!(c, ConstValue::F32(_) | ConstValue::F64(_)) {
                                consts.insert(place.local, c.clone());
                            } else {
                                consts.remove(&place.local);
                            }
                        } else {
                            consts.remove(&place.local);
                        }
                    }
                    Rvalue::BinaryOp { op, lhs, rhs } => {
                        let _ = subst_operand(lhs, &consts);
                        let _ = subst_operand(rhs, &consts);
                        if let (Operand::Const(a), Operand::Const(b)) = (&*lhs, &*rhs) {
                            if let Some(folded) = fold_exact_binop(*op, a, b) {
                                *rvalue = Rvalue::Use(Operand::Const(folded.clone()));
                                consts.insert(place.local, folded);
                                folded_any = true;
                                continue;
                            }
                        }
                        consts.remove(&place.local);
                    }
                    Rvalue::Cast { kind, operand } => {
                        // Fold exact float->bits directly from the guarded parameter bits
                        // without ever materializing an `f32` sNaN constant literal.
                        let direct_float_bits = match (*kind, operand.clone(), &float_bits) {
                            (
                                CastKind::F32ToBits,
                                Operand::Copy(p) | Operand::Move(p),
                                Some(bits_const @ ConstValue::U32(_)),
                            ) if p.is_plain_local() && p.local == target => {
                                Some(bits_const.clone())
                            }
                            (
                                CastKind::F64ToBits,
                                Operand::Copy(p) | Operand::Move(p),
                                Some(bits_const @ ConstValue::U64(_)),
                            ) if p.is_plain_local() && p.local == target => {
                                Some(bits_const.clone())
                            }
                            _ => None,
                        };
                        if let Some(folded) = direct_float_bits {
                            *rvalue = Rvalue::Use(Operand::Const(folded.clone()));
                            consts.insert(place.local, folded);
                            folded_any = true;
                            continue;
                        }
                        let _ = subst_operand(operand, &consts);
                        if let Operand::Const(a) = operand {
                            if let Some(folded) = fold_exact_cast(*kind, a) {
                                *rvalue = Rvalue::Use(Operand::Const(folded.clone()));
                                consts.insert(place.local, folded);
                                folded_any = true;
                                continue;
                            }
                        }
                        consts.remove(&place.local);
                    }
                    _ => {
                        consts.remove(&place.local);
                    }
                }
            }
            Statement::Assert { cond, .. } => {
                let _ = subst_operand(cond, &consts);
            }
            Statement::Swap { a, b, .. } => {
                consts.remove(&a.local);
                consts.remove(&b.local);
            }
            Statement::CapabilityCall { dst, .. } => {
                if let Some(p) = dst {
                    consts.remove(&p.local);
                }
                for b in &borrowed {
                    consts.remove(b);
                }
            }
            Statement::TableRemove { table, dst, .. }
            | Statement::TableSwapRemove { table, dst, .. } => {
                consts.remove(&table.local);
                if let Some(p) = dst {
                    consts.remove(&p.local);
                }
            }
            Statement::TableTake { table, dst, .. } => {
                consts.remove(&table.local);
                consts.remove(&dst.local);
            }
            Statement::TableReserve { table, .. }
            | Statement::TableSet { table, .. }
            | Statement::TableSetAt { table, .. }
            | Statement::TableRetainMut { table, .. }
            | Statement::TablePairMut { table, .. }
            | Statement::TableForEachPairMut { table, .. } => {
                consts.remove(&table.local);
            }
            Statement::ColumnsPop { columns, dst, .. }
            | Statement::ColumnsRemove { columns, dst, .. }
            | Statement::ColumnsSwapRemove { columns, dst, .. }
            | Statement::ColumnsWithAt { columns, dst, .. } => {
                consts.remove(&columns.local);
                if let Some(p) = dst {
                    consts.remove(&p.local);
                }
            }
            Statement::ColumnsReserve { columns, .. }
            | Statement::ColumnsClear { columns, .. }
            | Statement::ColumnsPush { columns, .. }
            | Statement::ColumnsSetAt { columns, .. }
            | Statement::ColumnsRetainMut { columns, .. } => {
                consts.remove(&columns.local);
            }
            Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                consts.remove(local);
                borrowed.remove(local);
            }
            Statement::Drop { place, .. } => {
                consts.remove(&place.local);
            }
            Statement::WriteGlobal { .. } | Statement::Print { .. } | Statement::Nop { .. } => {}
        }
    }

    match &mut entry.terminator {
        Terminator::Branch {
            cond,
            then_block,
            else_block,
            ..
        } => {
            let _ = subst_operand(cond, &consts);
            if let Operand::Const(ConstValue::Bool(b)) = *cond {
                let target_bb = if b { *then_block } else { *else_block };
                entry.terminator = Terminator::Goto(target_bb);
                folded_any = true;
            }
        }
        Terminator::SwitchInt {
            discr,
            targets,
            otherwise,
            ..
        } => {
            let _ = subst_operand(discr, &consts);
            if let Operand::Const(c) = discr {
                if let Some(bits) = const_switch_bits(c) {
                    let chosen = targets
                        .iter()
                        .find(|(k, _)| *k == bits)
                        .map_or(*otherwise, |(_, bb)| *bb);
                    entry.terminator = Terminator::Goto(chosen);
                    folded_any = true;
                }
            }
        }
        Terminator::Call { args, .. } => {
            for arg in args {
                let _ = subst_operand(arg, &consts);
            }
        }
        Terminator::Return { value, .. } => {
            let _ = subst_operand(value, &consts);
        }
        Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
    }

    folded_any
}

fn subst_operand(op: &mut Operand, consts: &HashMap<LocalId, ConstValue>) -> bool {
    let (Operand::Copy(p) | Operand::Move(p)) = op else {
        return false;
    };
    if !p.is_plain_local() {
        return false;
    }
    let Some(c) = consts.get(&p.local) else {
        return false;
    };
    *op = Operand::Const(c.clone());
    true
}

fn const_switch_bits(c: &ConstValue) -> Option<u64> {
    match *c {
        ConstValue::Bool(b) => Some(u64::from(b)),
        ConstValue::I32(v) => Some(v as i64 as u64),
        ConstValue::I64(v) => Some(v as u64),
        ConstValue::U32(v) => Some(u64::from(v)),
        ConstValue::U64(v) => Some(v),
        _ => None,
    }
}

/// Strictly exact, trap-free, IEEE-754-safe integer/bool constant folding.
/// Never folds floating-point arithmetic (`FAdd`/`FSub`/`FMul`/`FDiv`).
fn fold_exact_binop(op: BinOp, a: &ConstValue, b: &ConstValue) -> Option<ConstValue> {
    match (op, a, b) {
        (BinOp::WrapAdd, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::I32(x.wrapping_add(*y))),
        (BinOp::WrapAdd, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::U32(x.wrapping_add(*y))),
        (BinOp::WrapAdd, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::I64(x.wrapping_add(*y))),
        (BinOp::WrapAdd, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::U64(x.wrapping_add(*y))),
        (BinOp::WrapSub, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::I32(x.wrapping_sub(*y))),
        (BinOp::WrapSub, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::U32(x.wrapping_sub(*y))),
        (BinOp::WrapSub, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::I64(x.wrapping_sub(*y))),
        (BinOp::WrapSub, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::U64(x.wrapping_sub(*y))),
        (BinOp::WrapMul, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::I32(x.wrapping_mul(*y))),
        (BinOp::WrapMul, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::U32(x.wrapping_mul(*y))),
        (BinOp::WrapMul, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::I64(x.wrapping_mul(*y))),
        (BinOp::WrapMul, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::U64(x.wrapping_mul(*y))),
        (BinOp::CheckedAdd, ConstValue::I32(x), ConstValue::I32(y)) => x.checked_add(*y).map(ConstValue::I32),
        (BinOp::CheckedAdd, ConstValue::U32(x), ConstValue::U32(y)) => x.checked_add(*y).map(ConstValue::U32),
        (BinOp::CheckedAdd, ConstValue::I64(x), ConstValue::I64(y)) => x.checked_add(*y).map(ConstValue::I64),
        (BinOp::CheckedAdd, ConstValue::U64(x), ConstValue::U64(y)) => x.checked_add(*y).map(ConstValue::U64),
        (BinOp::CheckedSub, ConstValue::I32(x), ConstValue::I32(y)) => x.checked_sub(*y).map(ConstValue::I32),
        (BinOp::CheckedSub, ConstValue::U32(x), ConstValue::U32(y)) => x.checked_sub(*y).map(ConstValue::U32),
        (BinOp::CheckedSub, ConstValue::I64(x), ConstValue::I64(y)) => x.checked_sub(*y).map(ConstValue::I64),
        (BinOp::CheckedSub, ConstValue::U64(x), ConstValue::U64(y)) => x.checked_sub(*y).map(ConstValue::U64),
        (BinOp::CheckedMul, ConstValue::I32(x), ConstValue::I32(y)) => x.checked_mul(*y).map(ConstValue::I32),
        (BinOp::CheckedMul, ConstValue::U32(x), ConstValue::U32(y)) => x.checked_mul(*y).map(ConstValue::U32),
        (BinOp::CheckedMul, ConstValue::I64(x), ConstValue::I64(y)) => x.checked_mul(*y).map(ConstValue::I64),
        (BinOp::CheckedMul, ConstValue::U64(x), ConstValue::U64(y)) => x.checked_mul(*y).map(ConstValue::U64),
        (BinOp::BitAnd, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::I32(x & y)),
        (BinOp::BitAnd, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::U32(x & y)),
        (BinOp::BitAnd, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::I64(x & y)),
        (BinOp::BitAnd, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::U64(x & y)),
        (BinOp::BitOr, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::I32(x | y)),
        (BinOp::BitOr, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::U32(x | y)),
        (BinOp::BitOr, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::I64(x | y)),
        (BinOp::BitOr, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::U64(x | y)),
        (BinOp::BitXor, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::I32(x ^ y)),
        (BinOp::BitXor, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::U32(x ^ y)),
        (BinOp::BitXor, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::I64(x ^ y)),
        (BinOp::BitXor, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::U64(x ^ y)),
        (BinOp::Eq, ConstValue::Bool(x), ConstValue::Bool(y)) => Some(ConstValue::Bool(x == y)),
        (BinOp::Eq, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::Bool(x == y)),
        (BinOp::Eq, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::Bool(x == y)),
        (BinOp::Eq, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::Bool(x == y)),
        (BinOp::Eq, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::Bool(x == y)),
        (BinOp::Ne, ConstValue::Bool(x), ConstValue::Bool(y)) => Some(ConstValue::Bool(x != y)),
        (BinOp::Ne, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::Bool(x != y)),
        (BinOp::Ne, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::Bool(x != y)),
        (BinOp::Ne, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::Bool(x != y)),
        (BinOp::Ne, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::Bool(x != y)),
        (BinOp::And, ConstValue::Bool(x), ConstValue::Bool(y)) => Some(ConstValue::Bool(*x && *y)),
        (BinOp::Or, ConstValue::Bool(x), ConstValue::Bool(y)) => Some(ConstValue::Bool(*x || *y)),
        (BinOp::Lt, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::Bool(x < y)),
        (BinOp::Lt, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::Bool(x < y)),
        (BinOp::Lt, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::Bool(x < y)),
        (BinOp::Lt, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::Bool(x < y)),
        (BinOp::Le, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::Bool(x <= y)),
        (BinOp::Le, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::Bool(x <= y)),
        (BinOp::Le, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::Bool(x <= y)),
        (BinOp::Le, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::Bool(x <= y)),
        (BinOp::Gt, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::Bool(x > y)),
        (BinOp::Gt, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::Bool(x > y)),
        (BinOp::Gt, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::Bool(x > y)),
        (BinOp::Gt, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::Bool(x > y)),
        (BinOp::Ge, ConstValue::I32(x), ConstValue::I32(y)) => Some(ConstValue::Bool(x >= y)),
        (BinOp::Ge, ConstValue::I64(x), ConstValue::I64(y)) => Some(ConstValue::Bool(x >= y)),
        (BinOp::Ge, ConstValue::U32(x), ConstValue::U32(y)) => Some(ConstValue::Bool(x >= y)),
        (BinOp::Ge, ConstValue::U64(x), ConstValue::U64(y)) => Some(ConstValue::Bool(x >= y)),
        _ => None,
    }
}

fn fold_exact_cast(kind: CastKind, val: &ConstValue) -> Option<ConstValue> {
    match (kind, val) {
        (CastKind::F32ToBits, ConstValue::F32(v)) => Some(ConstValue::U32(v.to_bits())),
        (CastKind::F64ToBits, ConstValue::F64(v)) => Some(ConstValue::U64(v.to_bits())),
        (CastKind::I32ToI64, ConstValue::I32(v)) => Some(ConstValue::I64(i64::from(*v))),
        (CastKind::U32ToU64, ConstValue::U32(v)) => Some(ConstValue::U64(u64::from(*v))),
        (CastKind::U32ToI64, ConstValue::U32(v)) => Some(ConstValue::I64(i64::from(*v))),
        (CastKind::BoolToU32, ConstValue::Bool(v)) => Some(ConstValue::U32(u32::from(*v))),
        (CastKind::U32ToBool, ConstValue::U32(v)) => Some(ConstValue::Bool(*v != 0)),
        _ => None,
    }
}

/// Inserts a new entry block checking exact bit equality against `const_val`,
/// dispatching to `spec_id` on match and falling through to the original
/// entry block (untouched, safe even if it is a loop header!) on mismatch.
fn insert_entry_guard(
    f: &mut Function,
    param_idx: usize,
    param_ty: &Type,
    const_val: &ConstValue,
    spec_id: FuncId,
) -> BlockId {
    let old_entry = f.entry_block;
    let span = f.span;
    let param_local = LocalId(param_idx as u32);
    let cond_local = push_temp_local(f, Type::Bool, span);

    let mut guard_stmts = Vec::new();
    match (param_ty, const_val) {
        (Type::F32, ConstValue::F32(fv)) => {
            let bits_local = push_temp_local(f, Type::U32, span);
            guard_stmts.push(Statement::Assign {
                place: Place::local(bits_local),
                rvalue: Rvalue::Cast {
                    kind: CastKind::F32ToBits,
                    operand: Operand::Copy(Place::local(param_local)),
                },
                span,
            });
            guard_stmts.push(Statement::Assign {
                place: Place::local(cond_local),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: Operand::Copy(Place::local(bits_local)),
                    rhs: Operand::Const(ConstValue::U32(fv.to_bits())),
                },
                span,
            });
        }
        (Type::F64, ConstValue::F64(fv)) => {
            let bits_local = push_temp_local(f, Type::U64, span);
            guard_stmts.push(Statement::Assign {
                place: Place::local(bits_local),
                rvalue: Rvalue::Cast {
                    kind: CastKind::F64ToBits,
                    operand: Operand::Copy(Place::local(param_local)),
                },
                span,
            });
            guard_stmts.push(Statement::Assign {
                place: Place::local(cond_local),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: Operand::Copy(Place::local(bits_local)),
                    rhs: Operand::Const(ConstValue::U64(fv.to_bits())),
                },
                span,
            });
        }
        _ => {
            guard_stmts.push(Statement::Assign {
                place: Place::local(cond_local),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: Operand::Copy(Place::local(param_local)),
                    rhs: Operand::Const(const_val.clone()),
                },
                span,
            });
        }
    }

    let is_unit_ret = matches!(f.ret_ty, Type::Unit);
    let ret_local = (!is_unit_ret).then(|| push_temp_local(f, f.ret_ty.clone(), span));
    let args: Vec<Operand> = (0..f.param_count)
        .map(|i| Operand::Copy(Place::local(LocalId(i as u32))))
        .collect();

    let next_bb = f.blocks.iter().map(|b| b.id.0).max().map_or(0, |m| m + 1);
    let fast_bb = BlockId(next_bb);
    let ret_bb = BlockId(next_bb + 1);
    let guard_bb = BlockId(next_bb + 2);

    f.blocks.push(BasicBlock {
        id: fast_bb,
        stmts: Vec::new(),
        terminator: Terminator::Call {
            callee: Operand::FuncRef(spec_id),
            args,
            dst: ret_local.map(Place::local),
            next: ret_bb,
            span,
        },
    });
    f.blocks.push(BasicBlock {
        id: ret_bb,
        stmts: Vec::new(),
        terminator: Terminator::Return {
            value: match ret_local {
                Some(lid) => Operand::Copy(Place::local(lid)),
                None => Operand::Const(ConstValue::Unit),
            },
            span,
        },
    });
    f.blocks.push(BasicBlock {
        id: guard_bb,
        stmts: guard_stmts,
        terminator: Terminator::Branch {
            cond: Operand::Copy(Place::local(cond_local)),
            then_block: fast_bb,
            else_block: old_entry,
            span,
        },
    });
    f.entry_block = guard_bb;
    guard_bb
}

fn push_temp_local(f: &mut Function, ty: Type, span: Span) -> LocalId {
    let id = LocalId(f.locals.len() as u32);
    f.locals.push(LocalDecl {
        id,
        name: format!("__pgo_tmp_{}", id.0),
        ty,
        mutable: false,
        is_temporary: true,
        span,
    });
    id
}
