//! Pass 2: Sound constant-argument specialization.
//!
//! Clones a callee with a hot/repeated constant scalar parameter bound at entry
//! using exact bit identity (`to_bits()` for floats so `-0.0` and `+0.0` and
//! distinct NaN payloads never collide), propagates that constant only through
//! exact non-trapping copies and exact folding rules, and rewrites matching
//! direct call sites.

use std::collections::{BTreeMap, HashMap};

use crate::ir::{
    BinOp, ConstValue, Function, Module, Operand, Rvalue, Statement, Terminator,
};
use crate::opt::profile::{const_arg_key, parse_const_arg_key, sha256_hex};
use crate::opt::{func_ir_size, OptMode};
use crate::types::{FuncId, LocalId};

fn spec_limits(mode: &OptMode) -> (usize, usize, u64) {
    // (max_specializations, max_callee_ir_size, min_profile_hits)
    match mode {
        OptMode::None => (0, 0, u64::MAX),
        OptMode::Speed => (16, 48, 1),
        OptMode::Size => (4, 16, 1),
        OptMode::ProfileGuided(_) => (24, 64, 10),
    }
}

fn is_spec_const(c: &ConstValue) -> bool {
    matches!(
        c,
        ConstValue::Bool(_)
            | ConstValue::I32(_)
            | ConstValue::I64(_)
            | ConstValue::U32(_)
            | ConstValue::U64(_)
            | ConstValue::F32(_)
            | ConstValue::F64(_)
    )
}

fn is_specializable_callee(module: &Module, f: &Function) -> bool {
    f.intrinsic.is_none()
        && f.extern_c.is_none()
        && f.gpu_stage.is_none()
        && !f.is_pub
        && !module.entry_points.contains(&f.id)
        && f.call_cleanup.is_empty()
        && f.trap_cleanup.is_empty()
        && !f.param_takes.iter().any(|&t| t)
        && f.param_count > 0
        && f.blocks.len() <= 8
        && !f.blocks.iter().any(|bb| {
            bb.stmts.iter().any(|s| {
                matches!(
                    s,
                    Statement::Assign { rvalue: Rvalue::Borrow { .. }, .. }
                        | Statement::TableRetainMut { .. }
                        | Statement::TablePairMut { .. }
                        | Statement::TableForEachPairMut { .. }
                        | Statement::ColumnsRetainMut { .. }
                        | Statement::ColumnsWithAt { .. }
                )
            })
        })
}

/// Folds only mathematically exact, trap-free, IEEE-754-safe binary constant expressions.
fn fold_const_binop(op: BinOp, a: &ConstValue, b: &ConstValue) -> Option<ConstValue> {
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
        (BinOp::And, ConstValue::Bool(x), ConstValue::Bool(y)) => Some(ConstValue::Bool(*x && *y)),
        (BinOp::Or, ConstValue::Bool(x), ConstValue::Bool(y)) => Some(ConstValue::Bool(*x || *y)),
        _ => None,
    }
}

fn propagate_const_param(f: &mut Function, param_idx: usize, value: &ConstValue) {
    let target = LocalId(param_idx as u32);
    // Keep the parameter slot itself intact (ABI stays identical) and bind the
    // entry block to `target = value` only if `target` is never mutated or borrowed inside `f`.
    let is_written = f.blocks.iter().any(|bb| {
        bb.stmts.iter().any(|s| match s {
            Statement::Assign { place, rvalue, .. } => {
                place.local == target
                    || matches!(rvalue, Rvalue::Borrow { place: src, .. } if src.local == target)
            }
            Statement::Swap { a, b, .. } => a.local == target || b.local == target,
            Statement::Drop { place, .. } => place.local == target,
            Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                *local == target
            }
            Statement::CapabilityCall { dst, .. } => dst.as_ref().is_some_and(|d| d.local == target),
            Statement::TableReserve { table, .. }
            | Statement::TableSet { table, .. }
            | Statement::TableSetAt { table, .. }
            | Statement::TableRetainMut { table, .. }
            | Statement::TablePairMut { table, .. }
            | Statement::TableForEachPairMut { table, .. } => table.local == target,
            Statement::TableRemove { table, dst, .. }
            | Statement::TableSwapRemove { table, dst, .. } => {
                table.local == target || dst.as_ref().is_some_and(|d| d.local == target)
            }
            Statement::TableTake { table, dst, .. } => table.local == target || dst.local == target,
            Statement::ColumnsReserve { columns, .. }
            | Statement::ColumnsClear { columns, .. }
            | Statement::ColumnsPush { columns, .. }
            | Statement::ColumnsSetAt { columns, .. }
            | Statement::ColumnsRetainMut { columns, .. } => columns.local == target,
            Statement::ColumnsPop { columns, dst, .. }
            | Statement::ColumnsRemove { columns, dst, .. }
            | Statement::ColumnsSwapRemove { columns, dst, .. }
            | Statement::ColumnsWithAt { columns, dst, .. } => {
                columns.local == target || dst.as_ref().is_some_and(|d| d.local == target)
            }
            Statement::WriteGlobal { .. }
            | Statement::Print { .. }
            | Statement::Assert { .. }
            | Statement::Nop { .. } => false,
        }) || matches!(
            &bb.terminator,
            Terminator::Call { dst: Some(d), .. } if d.local == target
        )
    });
    if is_written {
        return;
    }

    let mut consts: HashMap<LocalId, ConstValue> = HashMap::new();
    consts.insert(target, value.clone());

    // Straight-line sound propagation inside entry block only so loops/joins stay untouched.
    if let Some(entry) = f.blocks.get_mut(f.entry_block.index()) {
        for stmt in &mut entry.stmts {
            let Statement::Assign { place, rvalue, .. } = stmt else {
                continue;
            };
            if !place.is_plain_local() {
                consts.remove(&place.local);
                continue;
            }
            let folded = match rvalue {
                Rvalue::Use(Operand::Copy(p) | Operand::Move(p)) if p.is_plain_local() => {
                    consts.get(&p.local).cloned()
                }
                Rvalue::Use(Operand::Const(c)) if is_spec_const(c) => Some(c.clone()),
                Rvalue::BinaryOp { op, lhs, rhs } => {
                    let lc = match lhs {
                        Operand::Const(c) => Some(&*c),
                        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => consts.get(&p.local),
                        _ => None,
                    };
                    let rc = match rhs {
                        Operand::Const(c) => Some(&*c),
                        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => consts.get(&p.local),
                        _ => None,
                    };
                    match (lc, rc) {
                        (Some(a), Some(b)) => fold_const_binop(*op, a, b),
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some(c) = folded {
                *rvalue = Rvalue::Use(Operand::Const(c.clone()));
                consts.insert(place.local, c);
            } else {
                consts.remove(&place.local);
            }
        }
        // Also substitute known constants inside entry terminator.
        let subst = |op: &mut Operand| {
            if let Operand::Copy(p) | Operand::Move(p) = op {
                if p.is_plain_local() {
                    if let Some(c) = consts.get(&p.local) {
                        *op = Operand::Const(c.clone());
                    }
                }
            }
        };
        match &mut entry.terminator {
            Terminator::Branch { cond, .. } => subst(cond),
            Terminator::Return { value, .. } => subst(value),
            Terminator::Call { args, .. } => {
                for a in args {
                    subst(a);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn run(module: &mut Module, mode: &OptMode) -> usize {
    let (max_specs, max_callee_size, min_hits) = spec_limits(mode);
    if max_specs == 0 {
        return 0;
    }

    // Collect candidate (callee_id, param_idx, const_key) frequencies across call sites.
    let mut site_counts: BTreeMap<(FuncId, usize, String), u64> = BTreeMap::new();
    for f in &module.functions {
        if f.name.contains("__spec_") {
            continue;
        }
        for bb in &f.blocks {
            if let Terminator::Call {
                callee: Operand::FuncRef(cid),
                args,
                ..
            } = &bb.terminator
            {
                let Some(callee) = module.functions.get(cid.index()) else {
                    continue;
                };
                if func_ir_size(callee) > max_callee_size || !is_specializable_callee(module, callee) {
                    continue;
                }
                for (pi, arg) in args.iter().enumerate() {
                    if let Operand::Const(c) = arg {
                        if let Some(key) = const_arg_key(c) {
                            let weight = match mode {
                                OptMode::ProfileGuided(p) => {
                                    p.func_count(&f.name).max(p.block_count(&f.name, bb.id.0))
                                }
                                _ => 1,
                            };
                            if weight >= min_hits {
                                let e = site_counts.entry((*cid, pi, key)).or_insert(0);
                                *e = e.saturating_add(weight);
                            }
                        }
                    }
                }
            }
        }
    }

    // Also avoid specializing an unmutated arg if the callee never even reads it in entry.
    let mut created: BTreeMap<(FuncId, usize, String), FuncId> = BTreeMap::new();
    let mut ordered: Vec<((FuncId, usize, String), u64)> = site_counts.into_iter().collect();
    ordered.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    for ((cid, pi, key), _score) in ordered {
        if created.len() >= max_specs {
            break;
        }
        let Some(const_val) = parse_const_arg_key(&key) else {
            continue;
        };
        let orig = module.functions[cid.index()].clone();
        // Check profile hint when in PGO mode.
        if let OptMode::ProfileGuided(p) = mode {
            if let Some((hot_key, _)) = p.hot_const_arg(&orig.name, pi, min_hits) {
                if hot_key != key {
                    continue;
                }
            }
        }
        let mut spec = orig.clone();
        propagate_const_param(&mut spec, pi, &const_val);
        if spec.blocks == orig.blocks {
            // Specialization would not simplify anything; skip bloat.
            continue;
        }
        let tag = &sha256_hex(format!("{}|{}|{}", orig.name, pi, key).as_bytes())[..10];
        let spec_name = format!("{}__spec_{tag}", orig.name);
        if module.func_by_name(&spec_name).is_some() {
            continue;
        }
        spec.name = spec_name;
        spec.is_pub = false;
        let new_id = module.add_function(spec);
        created.insert((cid, pi, key), new_id);
    }

    if created.is_empty() {
        return 0;
    }

    let mut changed_funcs = 0usize;
    for fi in 0..module.functions.len() {
        if module.functions[fi].name.contains("__spec_") {
            continue;
        }
        let mut changed = false;
        for bb in &mut module.functions[fi].blocks {
            if let Terminator::Call {
                callee: Operand::FuncRef(cid),
                args,
                ..
            } = &mut bb.terminator
            {
                for (pi, arg) in args.iter().enumerate() {
                    if let Operand::Const(c) = arg {
                        if let Some(key) = const_arg_key(c) {
                            if let Some(&spec_id) = created.get(&(*cid, pi, key)) {
                                *cid = spec_id;
                                changed = true;
                                break;
                            }
                        }
                    }
                }
            }
        }
        if changed {
            changed_funcs += 1;
        }
    }

    changed_funcs + created.len()
}
