//! Pass 7: Sound fixed-size allocation promotion.
//!
//! Promotes small, non-escaping, single-element (`count == 1`) `Rvalue::Alloc`
//! sites of non-drop, `Copy`, scalar/aggregate types into a typed stack local
//! borrowed directly via `Rvalue::Borrow`, eliminating dynamic allocation while
//! preserving exact initialization, aliasing, read/write, and trap behavior.
//! Never promotes allocations inside loops, allocations of non-Copy/drop types,
//! allocations whose count is not constant `1`, or allocations that escape into
//! returns, calls, globals, or aggregates.

use std::collections::BTreeSet;

use crate::ir::{
    ConstValue, Function, LocalDecl, Module, Operand, Place, Rvalue, Statement, Terminator,
};
use crate::layout::type_size_align;
use crate::opt::OptMode;
use crate::types::{LayoutRule, LocalId, Type};

fn max_fixed_bytes(mode: &OptMode) -> u32 {
    match mode {
        OptMode::None => 0,
        OptMode::Speed => 256,
        OptMode::Size => 128,
        OptMode::ProfileGuided(_) => 256,
    }
}

fn default_const_for(ty: &Type) -> Option<ConstValue> {
    Some(match ty {
        Type::Unit => ConstValue::Unit,
        Type::Bool => ConstValue::Bool(false),
        Type::I32 => ConstValue::I32(0),
        Type::I64 => ConstValue::I64(0),
        Type::U32 => ConstValue::U32(0),
        Type::U64 => ConstValue::U64(0),
        Type::F32 => ConstValue::F32(0.0),
        Type::F64 => ConstValue::F64(0.0),
        Type::Vec2 => ConstValue::Vec2([0.0; 2]),
        Type::Vec3 => ConstValue::Vec3([0.0; 3]),
        Type::Vec4 => ConstValue::Vec4([0.0; 4]),
        Type::Mat4 => ConstValue::Mat4([0.0; 16]),
        _ => return None,
    })
}

fn is_const_one(op: &Operand) -> bool {
    matches!(
        op,
        Operand::Const(ConstValue::U32(1) | ConstValue::U64(1) | ConstValue::I32(1) | ConstValue::I64(1))
    )
}

fn is_in_loop(f: &Function, target_bi: usize) -> bool {
    // Conservative check: any block with a back-edge reachable from itself counts as looping.
    let n = f.blocks.len();
    let mut stack = Vec::new();
    for succ in f.blocks[target_bi].terminator.successors() {
        stack.push(succ.index());
    }
    let mut seen = vec![false; n];
    while let Some(bi) = stack.pop() {
        if bi == target_bi {
            return true;
        }
        if bi >= n || seen[bi] {
            continue;
        }
        seen[bi] = true;
        for succ in f.blocks[bi].terminator.successors() {
            stack.push(succ.index());
        }
    }
    false
}

fn local_escapes(f: &Function, ptr_local: LocalId, def_bi: usize, def_si: usize) -> bool {
    let uses_ptr = |op: &Operand| match op {
        Operand::Copy(p) | Operand::Move(p) => p.local == ptr_local,
        _ => false,
    };
    let mut defs = 0usize;
    for (bi, bb) in f.blocks.iter().enumerate() {
        for (si, stmt) in bb.stmts.iter().enumerate() {
            if bi == def_bi && si == def_si {
                defs += 1;
                continue;
            }
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if place.local == ptr_local && place.is_plain_local() {
                        return true;
                    }
                    // Allow `*ptr_local = ...` and reads of `*ptr_local` only.
                    match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::UnaryOp { operand: op, .. }
                        | Rvalue::Cast { operand: op, .. } => {
                            if let Operand::Copy(p) | Operand::Move(p) = op {
                                if p.local == ptr_local && p.projections.is_empty() {
                                    return true;
                                }
                            }
                        }
                        Rvalue::BinaryOp { lhs, rhs, .. } => {
                            for op in [lhs, rhs] {
                                if let Operand::Copy(p) | Operand::Move(p) = op {
                                    if p.local == ptr_local && p.projections.is_empty() {
                                        return true;
                                    }
                                }
                            }
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            if operands.iter().any(|op| {
                                matches!(op, Operand::Copy(p) | Operand::Move(p) if p.local == ptr_local && p.projections.is_empty())
                            }) {
                                return true;
                            }
                        }
                        Rvalue::Borrow { place: bp, .. } if bp.local == ptr_local => return true,
                        Rvalue::Subslice { place: bp, start, end, .. } => {
                            if bp.local == ptr_local || uses_ptr(start) || uses_ptr(end) {
                                return true;
                            }
                        }
                        Rvalue::SliceOffset { base, sub }
                            if base.local == ptr_local || sub.local == ptr_local =>
                        {
                            return true;
                        }
                        _ => {
                            if place.local == ptr_local && place.projections.is_empty() {
                                return true;
                            }
                            let mentions_ptr = match rvalue {
                                Rvalue::TableNew { capacity: op, .. }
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
                                | Rvalue::Alloc { count: op, .. } => uses_ptr(op),
                                Rvalue::EnumTag(p)
                                | Rvalue::Len(p)
                                | Rvalue::TableLen { table: p }
                                | Rvalue::BufferCapacity { table: p }
                                | Rvalue::TableMetric { table: p, .. }
                                | Rvalue::BufferView { table: p, .. }
                                | Rvalue::FreezeBuffer { table: p }
                                | Rvalue::ColumnsLen { columns: p }
                                | Rvalue::ColumnsCap { columns: p }
                                | Rvalue::ColumnsProject { columns: p, .. }
                                | Rvalue::ColumnsViewLen { view: p }
                                | Rvalue::ColumnsViewField { view: p, .. }
                                | Rvalue::TableIntoColumns { table: p }
                                | Rvalue::ColumnsIntoTable { columns: p, .. } => p.local == ptr_local,
                                _ => false,
                            };
                            if mentions_ptr {
                                return true;
                            }
                        }
                    }
                }
                Statement::WriteGlobal { value, .. }
                | Statement::Assert { cond: value, .. }
                | Statement::TableReserve { additional: value, .. }
                | Statement::ColumnsReserve { additional: value, .. }
                | Statement::ColumnsPush { value, .. }
                | Statement::TableRemove { handle: value, .. }
                | Statement::TableSwapRemove { handle: value, .. }
                | Statement::TableTake { handle: value, .. }
                | Statement::ColumnsRemove { index: value, .. }
                | Statement::ColumnsSwapRemove { index: value, .. } => {
                    if uses_ptr(value) {
                        return true;
                    }
                }
                Statement::TableSet { handle, value, .. }
                | Statement::TableSetAt { dense_index: handle, value, .. }
                | Statement::ColumnsSetAt { index: handle, value, .. } => {
                    if uses_ptr(handle) || uses_ptr(value) {
                        return true;
                    }
                }
                Statement::CapabilityCall { args, dst, .. } => {
                    if args.iter().any(uses_ptr) || dst.as_ref().is_some_and(|d| d.local == ptr_local) {
                        return true;
                    }
                }
                Statement::Swap { a, b, .. } => {
                    if (a.local == ptr_local && a.is_plain_local())
                        || (b.local == ptr_local && b.is_plain_local())
                    {
                        return true;
                    }
                }
                Statement::Drop { place, .. } if place.local == ptr_local => return true,
                Statement::Print { value: Some(op), .. } if uses_ptr(op) => return true,
                Statement::TableRetainMut { extra_args, .. }
                | Statement::TableForEachPairMut { extra_args, .. }
                | Statement::ColumnsRetainMut { extra_args, .. } => {
                    if extra_args.iter().any(uses_ptr) {
                        return true;
                    }
                }
                Statement::TablePairMut { handle_a, handle_b, extra_args, .. } => {
                    if uses_ptr(handle_a) || uses_ptr(handle_b) || extra_args.iter().any(uses_ptr) {
                        return true;
                    }
                }
                Statement::ColumnsWithAt { index, extra_args, dst, .. }
                    if uses_ptr(index)
                        || extra_args.iter().any(uses_ptr)
                        || dst.as_ref().is_some_and(|d| d.local == ptr_local) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        match &bb.terminator {
            Terminator::Return { value, .. }
            | Terminator::Branch { cond: value, .. }
            | Terminator::SwitchInt { discr: value, .. } => {
                if uses_ptr(value) {
                    return true;
                }
            }
            Terminator::Call { callee, args, dst, .. } => {
                if uses_ptr(callee)
                    || args.iter().any(uses_ptr)
                    || dst.as_ref().is_some_and(|d| d.local == ptr_local)
                {
                    return true;
                }
            }
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }
    defs != 1
}

fn promote_in_function(module: &Module, f: &mut Function, max_bytes: u32) -> bool {
    // Only promote allocations in functions without `@no_alloc`/`@real_time`
    // (those already reject `Alloc`) and with empty `call_cleanup`/`trap_cleanup`.
    if !f.call_cleanup.is_empty() || !f.trap_cleanup.is_empty() {
        return false;
    }
    let mut candidates: Vec<(usize, usize, LocalId, Type, ConstValue)> = Vec::new();
    let mut seen_locals = BTreeSet::new();
    for (bi, bb) in f.blocks.iter().enumerate() {
        for (si, stmt) in bb.stmts.iter().enumerate() {
            let Statement::Assign {
                place,
                rvalue: Rvalue::Alloc { ty, count },
                ..
            } = stmt
            else {
                continue;
            };
            if !place.is_plain_local() || !is_const_one(count) || is_in_loop(f, bi) {
                continue;
            }
            if !seen_locals.insert(place.local) {
                continue;
            }
            if module.type_needs_drop(ty) || module.is_type_linear(ty) || !module.is_type_copy(ty) {
                continue;
            }
            let Some((bytes, _)) = type_size_align(module, ty, LayoutRule::Abi) else {
                continue;
            };
            if bytes > max_bytes {
                continue;
            }
            let Some(init) = default_const_for(ty) else {
                continue;
            };
            if local_escapes(f, place.local, bi, si) {
                continue;
            }
            candidates.push((bi, si, place.local, ty.clone(), init));
        }
    }
    if candidates.is_empty() {
        return false;
    }
    for (bi, si, ptr_local, ty, init) in candidates.into_iter().rev() {
        let span = f.blocks[bi].stmts[si].span();
        let slot = LocalId(f.locals.len() as u32);
        f.locals.push(LocalDecl {
            id: slot,
            is_temporary: true,
            name: format!("__fixed_slot_{}", ptr_local.0),
            ty,
            mutable: true,
            span,
        });
        let init_stmt = Statement::Assign {
            place: Place::local(slot),
            rvalue: Rvalue::Use(Operand::Const(init)),
            span,
        };
        let borrow_stmt = Statement::Assign {
            place: Place::local(ptr_local),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: Place::local(slot),
            },
            span,
        };
        f.blocks[bi].stmts[si] = borrow_stmt;
        f.blocks[bi].stmts.insert(si, init_stmt);
    }
    true
}

pub(crate) fn run(module: &mut Module, mode: &OptMode) -> usize {
    let max_bytes = max_fixed_bytes(mode);
    if max_bytes == 0 {
        return 0;
    }
    let snap = module.clone();
    let mut changed = 0usize;
    for fi in 0..module.functions.len() {
        if module.functions[fi].intrinsic.is_some()
            || module.functions[fi].extern_c.is_some()
            || module.functions[fi].gpu_stage.is_some()
        {
            continue;
        }
        if promote_in_function(&snap, &mut module.functions[fi], max_bytes) {
            changed += 1;
        }
    }
    changed
}
