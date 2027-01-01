//! Pass 5: Sound forward copy propagation and self-copy removal.
//!
//! Tracks exact block-local `dst = src` equalities between plain, unborrowed,
//! `Copy` locals (invalidating both sides on any write, swap, drop, borrow,
//! storage lifetime event, or call mutation). Removes `x = x` self-copies and
//! replaces downstream plain reads of `dst` with `src` without changing traps,
//! moves, drops, or float bit patterns.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{Function, Module, Operand, Place, Projection, Rvalue, Statement, Terminator};
use crate::opt::OptMode;
use crate::types::LocalId;

fn copy_borrowed(f: &Function) -> BTreeSet<LocalId> {
    let mut borrowed = BTreeSet::new();
    for bb in &f.blocks {
        for s in &bb.stmts {
            if let Statement::Assign {
                rvalue: Rvalue::Borrow { place, .. },
                ..
            } = s
            {
                borrowed.insert(place.local);
            }
        }
    }
    borrowed
}

fn kill_local(lid: LocalId, env: &mut BTreeMap<LocalId, LocalId>) {
    env.remove(&lid);
    env.retain(|_, src| *src != lid);
}

fn subst_operand(op: &mut Operand, env: &BTreeMap<LocalId, LocalId>) -> bool {
    if let Operand::Copy(p) = op {
        if p.is_plain_local() {
            if let Some(&root) = env.get(&p.local) {
                if root != p.local {
                    p.local = root;
                    return true;
                }
            }
        }
    }
    false
}

fn subst_place_index(place: &mut Place, env: &BTreeMap<LocalId, LocalId>) -> bool {
    let mut changed = false;
    for proj in &mut place.projections {
        if let Projection::Index(idx) = proj {
            if let Some(&root) = env.get(idx) {
                if root != *idx {
                    *idx = root;
                    changed = true;
                }
            }
        }
    }
    changed
}

fn propagate_in_function(module: &Module, f: &mut Function) -> bool {
    let borrowed = copy_borrowed(f);
    let is_safe_copy_local = |lid: LocalId| -> bool {
        let Some(decl) = f.locals.get(lid.index()) else {
            return false;
        };
        !borrowed.contains(&lid)
            && !module.type_needs_drop(&decl.ty)
            && !module.is_type_linear(&decl.ty)
            && module.is_type_copy(&decl.ty)
            && !decl.ty.is_scoped_borrow()
    };

    let mut changed = false;
    for bi in 0..f.blocks.len() {
        let mut env: BTreeMap<LocalId, LocalId> = BTreeMap::new();
        let stmts = &mut f.blocks[bi].stmts;
        let mut keep = vec![true; stmts.len()];

        for (si, stmt) in stmts.iter_mut().enumerate() {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    changed |= subst_place_index(place, &env);
                    match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::UnaryOp { operand: op, .. }
                        | Rvalue::Cast { operand: op, .. }
                        | Rvalue::TableNew { capacity: op, .. }
                        | Rvalue::TableContains { handle: op, .. }
                        | Rvalue::TableInsert { value: op, .. }
                        | Rvalue::TableTryInsert { value: op, .. }
                        | Rvalue::TableGet { handle: op, .. }
                        | Rvalue::TableGetMut { handle: op, .. }
                        | Rvalue::TableGetAt { dense_index: op, .. }
                        | Rvalue::TableHandleAt { dense_index: op, .. }
                        | Rvalue::ColumnsNew { capacity: op, .. }
                        | Rvalue::ColumnsTryPush { value: op, .. }
                        | Rvalue::ColumnsGetAt { index: op, .. }
                        | Rvalue::HandleParts(op)
                        | Rvalue::Alloc { count: op, .. } => {
                            changed |= subst_operand(op, &env);
                        }
                        Rvalue::BinaryOp { lhs, rhs, .. }
                        | Rvalue::Subslice { start: lhs, end: rhs, .. } => {
                            changed |= subst_operand(lhs, &env);
                            changed |= subst_operand(rhs, &env);
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for op in operands {
                                changed |= subst_operand(op, &env);
                            }
                        }
                        Rvalue::Borrow { .. }
                        | Rvalue::EnumTag(_)
                        | Rvalue::StaticBytes(_)
                        | Rvalue::SliceOffset { .. }
                        | Rvalue::Len(_)
                        | Rvalue::ReadGlobal(_)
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
                    }

                    // Check self-copy elimination after substitution (`x = Copy(x)`).
                    if place.is_plain_local() && is_safe_copy_local(place.local) {
                        if let Rvalue::Use(Operand::Copy(src)) = rvalue {
                            if src.is_plain_local() && src.local == place.local {
                                keep[si] = false;
                                changed = true;
                                continue;
                            }
                        }
                    }

                    let dst_lid = place.local;
                    kill_local(dst_lid, &mut env);

                    if place.is_plain_local() && is_safe_copy_local(dst_lid) {
                        if let Rvalue::Use(Operand::Copy(src)) = rvalue {
                            if src.is_plain_local()
                                && is_safe_copy_local(src.local)
                                && src.local != dst_lid
                                && f.locals[src.local.index()].ty == f.locals[dst_lid.index()].ty
                            {
                                let root = env.get(&src.local).copied().unwrap_or(src.local);
                                env.insert(dst_lid, root);
                            }
                        }
                    }
                }
                Statement::WriteGlobal { value: op, .. }
                | Statement::Assert { cond: op, .. } => {
                    changed |= subst_operand(op, &env);
                }
                Statement::Print { value: Some(op), .. } => {
                    changed |= subst_operand(op, &env);
                }
                Statement::Swap { a, b, .. } => {
                    kill_local(a.local, &mut env);
                    kill_local(b.local, &mut env);
                }
                Statement::Drop { place, .. } => {
                    kill_local(place.local, &mut env);
                }
                Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                    kill_local(*local, &mut env);
                }
                Statement::CapabilityCall { args, dst, .. } => {
                    for a in args {
                        changed |= subst_operand(a, &env);
                    }
                    if let Some(d) = dst {
                        kill_local(d.local, &mut env);
                    }
                }
                Statement::TableRemove { table, dst, .. }
                | Statement::TableSwapRemove { table, dst, .. } => {
                    kill_local(table.local, &mut env);
                    if let Some(d) = dst {
                        kill_local(d.local, &mut env);
                    }
                }
                Statement::TableTake { table, dst, .. } => {
                    kill_local(table.local, &mut env);
                    kill_local(dst.local, &mut env);
                }
                Statement::ColumnsPop { columns, dst, .. }
                | Statement::ColumnsRemove { columns, dst, .. }
                | Statement::ColumnsSwapRemove { columns, dst, .. } => {
                    kill_local(columns.local, &mut env);
                    if let Some(d) = dst {
                        kill_local(d.local, &mut env);
                    }
                }
                Statement::ColumnsWithAt { columns, dst, .. } => {
                    kill_local(columns.local, &mut env);
                    if let Some(d) = dst {
                        kill_local(d.local, &mut env);
                    }
                    env.clear();
                }
                Statement::TableRetainMut { .. }
                | Statement::TablePairMut { .. }
                | Statement::TableForEachPairMut { .. }
                | Statement::ColumnsRetainMut { .. } => {
                    env.clear();
                }
                Statement::TableReserve { table, .. }
                | Statement::TableSet { table, .. }
                | Statement::TableSetAt { table, .. } => {
                    kill_local(table.local, &mut env);
                }
                Statement::ColumnsReserve { columns, .. }
                | Statement::ColumnsClear { columns, .. }
                | Statement::ColumnsPush { columns, .. }
                | Statement::ColumnsSetAt { columns, .. } => {
                    kill_local(columns.local, &mut env);
                }
                Statement::Print { value: None, .. } | Statement::Nop { .. } => {}
            }
        }

        if keep.iter().any(|&k| !k) {
            let mut idx = 0;
            stmts.retain(|_| {
                let k = keep[idx];
                idx += 1;
                k
            });
        }

        match &mut f.blocks[bi].terminator {
            Terminator::Branch { cond, .. }
            | Terminator::SwitchInt { discr: cond, .. }
            | Terminator::Return { value: cond, .. } => {
                changed |= subst_operand(cond, &env);
            }
            Terminator::Call { callee, args, .. } => {
                changed |= subst_operand(callee, &env);
                for a in args {
                    changed |= subst_operand(a, &env);
                }
            }
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }
    changed
}

pub(crate) fn run(module: &mut Module, mode: &OptMode) -> usize {
    if matches!(mode, OptMode::None) {
        return 0;
    }
    let snap = module.clone();
    let mut changed = 0usize;
    for fi in 0..module.functions.len() {
        if module.functions[fi].intrinsic.is_some() || module.functions[fi].extern_c.is_some() {
            continue;
        }
        if propagate_in_function(&snap, &mut module.functions[fi]) {
            changed += 1;
        }
    }
    changed
}
