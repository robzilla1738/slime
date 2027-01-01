//! Cross-package MIR function inlining for small single-block and multi-block
//! acyclic callees across the lowered module.
//!
//! Safety invariants:
//! - Only inlines non-recursive, acyclic callees whose execution/effect flags
//!   (`is_fast_math`, `is_may_park`, `is_worker_blocking`, `is_no_alloc`,
//!   `is_real_time`) and capability needs are compatible with the caller.
//! - Rejects callees with calls, drops, allocations, table/column mutations,
//!   cleanup tables, narrow views, `param_takes`, `extern "c"`, intrinsics,
//!   or `@gpu` entry annotations.
//! - Allows non-escaping `&T`/`&mut T` ref parameters when the callee neither
//!   returns nor stores nor borrows out a reference.

use std::collections::{HashMap, HashSet};

use crate::ir::{
    BasicBlock, Function, LocalDecl, Module, Operand, Place, Projection, Rvalue, Statement,
    Terminator,
};
use crate::passes::proved_opt::ProvedOptConfig;
use crate::types::{BlockId, LocalId, Type};

fn func_stmt_count(f: &Function) -> usize {
    f.blocks.iter().map(|b| b.stmts.len()).sum()
}

fn is_acyclic(f: &Function) -> bool {
    let mut state = vec![0u8; f.blocks.len()]; // 0=unvisited, 1=active, 2=done
    let mut stack: Vec<(usize, usize)> = vec![(f.entry_block.index(), 0)];
    while let Some((bi, si)) = stack.last_mut() {
        let idx = *bi;
        if idx >= f.blocks.len() {
            return false;
        }
        if *si == 0 {
            if state[idx] == 1 {
                return false;
            }
            if state[idx] == 2 {
                stack.pop();
                continue;
            }
            state[idx] = 1;
        }
        let succs = f.blocks[idx].terminator.successors();
        if *si < succs.len() {
            let next = succs[*si].index();
            *si += 1;
            if next >= f.blocks.len() || state[next] == 1 {
                return false;
            }
            if state[next] == 0 {
                stack.push((next, 0));
            }
        } else {
            state[idx] = 2;
            stack.pop();
        }
    }
    true
}

fn type_contains_borrow(module: &Module, ty: &Type, seen: &mut HashSet<u32>) -> bool {
    if ty.is_scoped_borrow() {
        return true;
    }
    match ty {
        Type::Ref { .. } | Type::Slice { .. } => true,
        Type::Array(elem, _) => type_contains_borrow(module, elem, seen),
        Type::Tuple(elems) => elems.iter().any(|e| type_contains_borrow(module, e, seen)),
        Type::Struct(sid) => {
            if !seen.insert(sid.0) {
                return false;
            }
            module
                .structs
                .get(sid.index())
                .is_some_and(|s| s.fields.iter().any(|fd| type_contains_borrow(module, &fd.ty, seen)))
        }
        Type::Enum(eid) => {
            let key = eid.0.wrapping_add(0x8000_0000);
            if !seen.insert(key) {
                return false;
            }
            module.enums.get(eid.index()).is_some_and(|e| {
                e.variants
                    .iter()
                    .any(|v| v.payload.iter().any(|p| type_contains_borrow(module, p, seen)))
            })
        }
        _ => false,
    }
}

/// `slime-llvm` defers writebacks for mutable borrows of adapted foreign slice
/// elements until the block's `Terminator::Call`, so inlining must preserve
/// that call boundary.
fn block_has_adapted_mut_borrow(module: &Module, func: &Function, bb: &BasicBlock) -> bool {
    if module.adapted_slice_elements.is_empty() {
        return false;
    }
    bb.stmts.iter().any(|stmt| {
        let Statement::Assign {
            rvalue: Rvalue::Borrow { place, mutable: true },
            ..
        } = stmt
        else {
            return false;
        };
        let mut prefix = Place {
            local: place.local,
            projections: Vec::with_capacity(place.projections.len()),
        };
        for proj in &place.projections {
            if matches!(proj, Projection::Index(_)) {
                match crate::verify::place_type(module, func, &prefix) {
                    Ok((Type::Slice { elem, .. }, _))
                        if module.adapted_slice_elements.contains(&*elem) =>
                    {
                        return true;
                    }
                    Err(_) => return true,
                    Ok(_) => {}
                }
            }
            prefix.projections.push(proj.clone());
        }
        false
    })
}

fn is_inlineable_callee(module: &Module, callee: &Function, cfg: &ProvedOptConfig) -> bool {
    if callee.step_budget.is_some()
        || callee.intrinsic.is_some()
        || callee.extern_c.is_some()
        || callee.gpu_stage.is_some()
        || !callee.call_cleanup.is_empty()
        || !callee.trap_cleanup.is_empty()
        || !callee.narrow_views.is_empty()
        || !callee.narrow_local_shapes.is_empty()
        || !callee.secret_locals.is_empty()
        || callee.param_takes.iter().any(|&t| t)
        || module.unpacked_linear_temps.contains_key(&callee.id)
        || callee.blocks.is_empty()
        || callee.blocks.len() > cfg.max_inline_blocks
        || func_stmt_count(callee) > cfg.max_inline_stmts
        || type_contains_borrow(module, &callee.ret_ty, &mut HashSet::new())
        || !is_acyclic(callee)
    {
        return false;
    }
    for l in &callee.locals {
        if module.type_needs_drop(&l.ty) || module.is_type_linear(&l.ty) {
            return false;
        }
        // Only allow ref locals that are direct parameters (no local borrow creation/escape).
        if matches!(l.ty, Type::Ref { .. }) && l.id.index() >= callee.param_count {
            return false;
        }
    }
    let mut has_return = false;
    for bb in &callee.blocks {
        match &bb.terminator {
            Terminator::Call { .. } => return false,
            Terminator::Return { .. } => has_return = true,
            Terminator::Goto(_)
            | Terminator::Branch { .. }
            | Terminator::SwitchInt { .. }
            | Terminator::Trap { .. }
            | Terminator::Unreachable { .. } => {}
        }
        for s in &bb.stmts {
            match s {
                Statement::Assign { place, rvalue, .. } => {
                    // Reject writing/storing a ref into another ref local, non-local memory, or aggregate.
                    if matches!(rvalue, Rvalue::Use(Operand::Copy(p) | Operand::Move(p)) if p.is_plain_local() && matches!(callee.locals[p.local.index()].ty, Type::Ref { .. })) {
                        return false;
                    }
                    if let Rvalue::Aggregate { operands, .. } = rvalue {
                        if operands.iter().any(|op| {
                            matches!(op, Operand::Copy(p) | Operand::Move(p)
                                if matches!(callee.locals.get(p.local.index()).map(|l| &l.ty), Some(Type::Ref { .. })))
                        }) {
                            return false;
                        }
                    }
                    if matches!(
                        rvalue,
                        Rvalue::Borrow { .. }
                            | Rvalue::Subslice { .. }
                            | Rvalue::SliceOffset { .. }
                            | Rvalue::BufferView { .. }
                            | Rvalue::FreezeBuffer { .. }
                            | Rvalue::ColumnsProject { .. }
                            | Rvalue::ColumnsViewLen { .. }
                            | Rvalue::ColumnsViewField { .. }
                            | Rvalue::Alloc { .. }
                            | Rvalue::TableNew { .. }
                            | Rvalue::ColumnsNew { .. }
                            | Rvalue::TableInsert { .. }
                            | Rvalue::TableTryInsert { .. }
                            | Rvalue::ColumnsTryPush { .. }
                    ) {
                        return false;
                    }
                    if matches!(place.local.index(), i if matches!(callee.locals[i].ty, Type::Ref { .. }) && place.projections.is_empty()) {
                        return false;
                    }
                }
                Statement::Drop { .. }
                | Statement::CapabilityCall { .. }
                | Statement::TableReserve { .. }
                | Statement::ColumnsReserve { .. }
                | Statement::ColumnsPush { .. }
                | Statement::TableRetainMut { .. }
                | Statement::TablePairMut { .. }
                | Statement::TableForEachPairMut { .. }
                | Statement::ColumnsRetainMut { .. }
                | Statement::ColumnsWithAt { .. } => return false,
                Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. }
                | Statement::WriteGlobal { .. }
                | Statement::Print { .. }
                | Statement::Assert { .. }
                | Statement::Swap { .. }
                | Statement::TableSet { .. }
                | Statement::TableSetAt { .. }
                | Statement::TableRemove { .. }
                | Statement::TableSwapRemove { .. }
                | Statement::TableTake { .. }
                | Statement::ColumnsClear { .. }
                | Statement::ColumnsSetAt { .. }
                | Statement::ColumnsPop { .. }
                | Statement::ColumnsRemove { .. }
                | Statement::ColumnsSwapRemove { .. } => {}
            }
        }
    }
    has_return
}

fn remap_place(p: &Place, lmap: &HashMap<LocalId, LocalId>) -> Place {
    Place {
        local: lmap[&p.local],
        projections: p
            .projections
            .iter()
            .map(|pr| match pr {
                Projection::Index(idx) => Projection::Index(lmap[idx]),
                other => other.clone(),
            })
            .collect(),
    }
}

fn remap_operand(op: &Operand, lmap: &HashMap<LocalId, LocalId>) -> Operand {
    match op {
        Operand::Copy(p) => Operand::Copy(remap_place(p, lmap)),
        Operand::Move(p) => Operand::Move(remap_place(p, lmap)),
        Operand::Const(c) => Operand::Const(c.clone()),
        Operand::FuncRef(fid) => Operand::FuncRef(*fid),
    }
}

fn remap_rvalue(rv: &Rvalue, lmap: &HashMap<LocalId, LocalId>) -> Rvalue {
    match rv {
        Rvalue::Use(op) => Rvalue::Use(remap_operand(op, lmap)),
        Rvalue::BinaryOp { op, lhs, rhs } => Rvalue::BinaryOp {
            op: *op,
            lhs: remap_operand(lhs, lmap),
            rhs: remap_operand(rhs, lmap),
        },
        Rvalue::UnaryOp { op, operand } => Rvalue::UnaryOp {
            op: *op,
            operand: remap_operand(operand, lmap),
        },
        Rvalue::Cast { kind, operand } => Rvalue::Cast {
            kind: *kind,
            operand: remap_operand(operand, lmap),
        },
        Rvalue::Aggregate { kind, operands } => Rvalue::Aggregate {
            kind: kind.clone(),
            operands: operands.iter().map(|o| remap_operand(o, lmap)).collect(),
        },
        Rvalue::EnumTag(p) => Rvalue::EnumTag(remap_place(p, lmap)),
        Rvalue::Len(p) => Rvalue::Len(remap_place(p, lmap)),
        Rvalue::HandleParts(op) => Rvalue::HandleParts(remap_operand(op, lmap)),
        Rvalue::TableLen { table } => Rvalue::TableLen { table: remap_place(table, lmap) },
        Rvalue::BufferCapacity { table } => Rvalue::BufferCapacity { table: remap_place(table, lmap) },
        Rvalue::TableMetric { table, metric } => Rvalue::TableMetric { metric: *metric, table: remap_place(table, lmap) },
        Rvalue::TableContains { table, handle } => Rvalue::TableContains {
            table: remap_place(table, lmap),
            handle: remap_operand(handle, lmap),
        },
        Rvalue::TableHandleAt { table, dense_index } => Rvalue::TableHandleAt {
            table: remap_place(table, lmap),
            dense_index: remap_operand(dense_index, lmap),
        },
        Rvalue::TableGet { table, handle } => Rvalue::TableGet {
            table: remap_place(table, lmap),
            handle: remap_operand(handle, lmap),
        },
        Rvalue::TableGetMut { table, handle } => Rvalue::TableGetMut {
            table: remap_place(table, lmap),
            handle: remap_operand(handle, lmap),
        },
        Rvalue::TableGetAt { table, dense_index } => Rvalue::TableGetAt {
            table: remap_place(table, lmap),
            dense_index: remap_operand(dense_index, lmap),
        },
        Rvalue::ColumnsLen { columns } => Rvalue::ColumnsLen { columns: remap_place(columns, lmap) },
        Rvalue::ColumnsCap { columns } => Rvalue::ColumnsCap { columns: remap_place(columns, lmap) },
        Rvalue::ColumnsGetAt { columns, index } => Rvalue::ColumnsGetAt {
            columns: remap_place(columns, lmap),
            index: remap_operand(index, lmap),
        },
        Rvalue::TableIntoColumns { table } => Rvalue::TableIntoColumns { table: remap_place(table, lmap) },
        Rvalue::ColumnsIntoTable { columns, table_id } => Rvalue::ColumnsIntoTable {
            columns: remap_place(columns, lmap),
            table_id: *table_id,
        },
        Rvalue::ReadGlobal(gid) => Rvalue::ReadGlobal(*gid),
        Rvalue::StaticBytes(b) => Rvalue::StaticBytes(b.clone()),
        Rvalue::Borrow { .. }
        | Rvalue::Subslice { .. }
        | Rvalue::SliceOffset { .. }
        | Rvalue::BufferView { .. }
        | Rvalue::FreezeBuffer { .. }
        | Rvalue::ColumnsProject { .. }
        | Rvalue::ColumnsViewLen { .. }
        | Rvalue::ColumnsViewField { .. }
        | Rvalue::Alloc { .. }
        | Rvalue::TableNew { .. }
        | Rvalue::ColumnsNew { .. }
        | Rvalue::TableInsert { .. }
        | Rvalue::TableTryInsert { .. }
        | Rvalue::ColumnsTryPush { .. } => rv.clone(),
    }
}

fn remap_stmt(stmt: &Statement, lmap: &HashMap<LocalId, LocalId>) -> Statement {
    match stmt {
        Statement::Assign { place, rvalue, span } => Statement::Assign {
            place: remap_place(place, lmap),
            rvalue: remap_rvalue(rvalue, lmap),
            span: *span,
        },
        Statement::StorageLive { local, span } => Statement::StorageLive { local: lmap[local], span: *span },
        Statement::StorageDead { local, span } => Statement::StorageDead { local: lmap[local], span: *span },
        Statement::Nop { span } => Statement::Nop { span: *span },
        Statement::WriteGlobal { global, value, span } => Statement::WriteGlobal {
            global: *global,
            value: remap_operand(value, lmap),
            span: *span,
        },
        Statement::Print { format, value, newline, span } => Statement::Print {
            format: *format,
            value: value.as_ref().map(|v| remap_operand(v, lmap)),
            newline: *newline,
            span: *span,
        },
        Statement::Assert { cond, code, span } => Statement::Assert {
            cond: remap_operand(cond, lmap),
            code: *code,
            span: *span,
        },
        Statement::Swap { a, b, span } => Statement::Swap {
            a: remap_place(a, lmap),
            b: remap_place(b, lmap),
            span: *span,
        },
        Statement::TableReserve { table, additional, span } => Statement::TableReserve {
            table: remap_place(table, lmap),
            additional: remap_operand(additional, lmap),
            span: *span,
        },
        Statement::TableSet { table, handle, value, span } => Statement::TableSet {
            table: remap_place(table, lmap),
            handle: remap_operand(handle, lmap),
            value: remap_operand(value, lmap),
            span: *span,
        },
        Statement::TableSetAt { table, dense_index, value, span } => Statement::TableSetAt {
            table: remap_place(table, lmap),
            dense_index: remap_operand(dense_index, lmap),
            value: remap_operand(value, lmap),
            span: *span,
        },
        Statement::TableRemove { table, handle, dst, span } => Statement::TableRemove {
            table: remap_place(table, lmap),
            handle: remap_operand(handle, lmap),
            dst: dst.as_ref().map(|d| remap_place(d, lmap)),
            span: *span,
        },
        Statement::TableSwapRemove { table, handle, dst, span } => Statement::TableSwapRemove {
            table: remap_place(table, lmap),
            handle: remap_operand(handle, lmap),
            dst: dst.as_ref().map(|d| remap_place(d, lmap)),
            span: *span,
        },
        Statement::TableTake { table, handle, swap, dst, span } => Statement::TableTake {
            table: remap_place(table, lmap),
            handle: remap_operand(handle, lmap),
            swap: *swap,
            dst: remap_place(dst, lmap),
            span: *span,
        },
        Statement::ColumnsReserve { columns, additional, span } => Statement::ColumnsReserve {
            columns: remap_place(columns, lmap),
            additional: remap_operand(additional, lmap),
            span: *span,
        },
        Statement::ColumnsClear { columns, span } => Statement::ColumnsClear {
            columns: remap_place(columns, lmap),
            span: *span,
        },
        Statement::ColumnsPush { columns, value, span } => Statement::ColumnsPush {
            columns: remap_place(columns, lmap),
            value: remap_operand(value, lmap),
            span: *span,
        },
        Statement::ColumnsSetAt { columns, index, value, span } => Statement::ColumnsSetAt {
            columns: remap_place(columns, lmap),
            index: remap_operand(index, lmap),
            value: remap_operand(value, lmap),
            span: *span,
        },
        Statement::ColumnsPop { columns, dst, span } => Statement::ColumnsPop {
            columns: remap_place(columns, lmap),
            dst: dst.as_ref().map(|d| remap_place(d, lmap)),
            span: *span,
        },
        Statement::ColumnsRemove { columns, index, dst, span } => Statement::ColumnsRemove {
            columns: remap_place(columns, lmap),
            index: remap_operand(index, lmap),
            dst: dst.as_ref().map(|d| remap_place(d, lmap)),
            span: *span,
        },
        Statement::ColumnsSwapRemove { columns, index, dst, span } => Statement::ColumnsSwapRemove {
            columns: remap_place(columns, lmap),
            index: remap_operand(index, lmap),
            dst: dst.as_ref().map(|d| remap_place(d, lmap)),
            span: *span,
        },
        other => other.clone(),
    }
}

pub fn run(module: &mut Module, cfg: &ProvedOptConfig) -> usize {
    let mut total = 0usize;
    for _round in 0..4 {
        let added = run_one_round(module, cfg);
        total += added;
        if added == 0 {
            break;
        }
    }
    total
}

fn caller_allows_callee(caller: &Function, callee: &Function) -> bool {
    callee.id != caller.id
        && callee.is_fast_math == caller.is_fast_math
        && (!callee.is_may_park || caller.is_may_park)
        && (!callee.is_worker_blocking || caller.is_worker_blocking)
        && (!caller.is_no_alloc || callee.is_no_alloc)
        && (!caller.is_real_time || callee.is_real_time)
        && callee.needs.is_subset_of(&caller.needs)
}

fn caller_is_eligible(f: &Function) -> bool {
    f.call_cleanup.is_empty()
        && f.trap_cleanup.is_empty()
        && f.intrinsic.is_none()
        && f.extern_c.is_none()
}

fn run_one_round(module: &mut Module, cfg: &ProvedOptConfig) -> usize {
    let n = module.functions.len();
    let mut callee_ok = vec![false; n];
    let mut callee_stmts = vec![0usize; n];
    for (ci, f) in module.functions.iter().enumerate() {
        if is_inlineable_callee(module, f, cfg) {
            callee_ok[ci] = true;
            callee_stmts[ci] = func_stmt_count(f);
        }
    }

    // Clone only eligible callees that are actually targeted by an eligible caller.
    let mut need_snapshot = vec![false; n];
    let mut skip_adapted_blocks: HashSet<(usize, usize)> = HashSet::new();
    let mut any_candidate = false;
    for (fi, f) in module.functions.iter().enumerate() {
        if !caller_is_eligible(f) {
            continue;
        }
        for (bi, bb) in f.blocks.iter().enumerate() {
            if let Terminator::Call {
                callee: Operand::FuncRef(cid),
                args,
                ..
            } = &bb.terminator
            {
                if block_has_adapted_mut_borrow(module, f, bb) {
                    skip_adapted_blocks.insert((fi, bi));
                    continue;
                }
                let ci = cid.index();
                if ci < n
                    && callee_ok[ci]
                    && module.functions[ci].param_count == args.len()
                    && caller_allows_callee(f, &module.functions[ci])
                {
                    need_snapshot[ci] = true;
                    any_candidate = true;
                }
            }
        }
    }
    if !any_candidate {
        return 0;
    }

    let snapshot: Vec<Option<Function>> = module
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| need_snapshot[i].then(|| f.clone()))
        .collect();
    let mut inlined_calls = 0usize;

    for (fi, caller) in module.functions.iter_mut().enumerate() {
        if !caller_is_eligible(caller) {
            continue;
        }
        let mut caller_stmts = func_stmt_count(caller);
        let orig_blocks = caller.blocks.len();
        for bi in 0..orig_blocks {
            if skip_adapted_blocks.contains(&(fi, bi)) {
                continue;
            }
            let term = caller.blocks[bi].terminator.clone();
            let Terminator::Call {
                callee: Operand::FuncRef(callee_id),
                args,
                dst,
                next,
                span,
            } = term
            else {
                continue;
            };
            let Some(Some(callee)) = snapshot.get(callee_id.index()) else {
                continue;
            };
            if callee.param_count != args.len() {
                continue;
            }
            let c_stmts = callee_stmts[callee_id.index()];
            if caller_stmts + c_stmts > cfg.max_caller_stmts {
                continue;
            }
            if !caller_allows_callee(caller, callee) {
                continue;
            }

            let mut lmap: HashMap<LocalId, LocalId> = HashMap::new();
            for l in &callee.locals {
                let new_id = LocalId(caller.locals.len() as u32);
                caller.locals.push(LocalDecl {
                    id: new_id,
                    is_temporary: true,
                    name: format!("__v02_inl_{}_{}", callee.id.0, l.name),
                    ty: l.ty.clone(),
                    mutable: true,
                    span: l.span,
                });
                lmap.insert(l.id, new_id);
            }

            let mut arg_stmts = Vec::with_capacity(args.len());
            for (pi, arg) in args.iter().enumerate() {
                arg_stmts.push(Statement::Assign {
                    place: Place::local(lmap[&LocalId(pi as u32)]),
                    rvalue: Rvalue::Use(arg.clone()),
                    span,
                });
            }

            if callee.blocks.len() == 1 {
                let Some(entry) = callee.blocks.get(callee.entry_block.index()) else {
                    continue;
                };
                let Terminator::Return { value: ret_val, .. } = &entry.terminator else {
                    continue;
                };
                let added_stmts = arg_stmts.len() + entry.stmts.len() + usize::from(dst.is_some());
                let bb: &mut BasicBlock = &mut caller.blocks[bi];
                bb.stmts.extend(arg_stmts);
                for s in &entry.stmts {
                    bb.stmts.push(remap_stmt(s, &lmap));
                }
                if let Some(d) = dst {
                    bb.stmts.push(Statement::Assign {
                        place: d,
                        rvalue: Rvalue::Use(remap_operand(ret_val, &lmap)),
                        span,
                    });
                }
                bb.terminator = Terminator::Goto(next);
                caller_stmts += added_stmts;
            } else {
                let mut added_stmts = arg_stmts.len();
                let mut bmap: HashMap<BlockId, BlockId> = HashMap::new();
                for cb in &callee.blocks {
                    bmap.insert(cb.id, caller.add_block());
                }
                for cb in &callee.blocks {
                    let nb = bmap[&cb.id];
                    let mut stmts: Vec<Statement> = cb.stmts.iter().map(|s| remap_stmt(s, &lmap)).collect();
                    let new_term = match &cb.terminator {
                        Terminator::Goto(t) => Terminator::Goto(bmap[t]),
                        Terminator::Branch {
                            cond,
                            then_block,
                            else_block,
                            span: tsp,
                        } => Terminator::Branch {
                            cond: remap_operand(cond, &lmap),
                            then_block: bmap[then_block],
                            else_block: bmap[else_block],
                            span: *tsp,
                        },
                        Terminator::SwitchInt {
                            discr,
                            targets,
                            otherwise,
                            span: tsp,
                        } => Terminator::SwitchInt {
                            discr: remap_operand(discr, &lmap),
                            targets: targets.iter().map(|(k, b)| (*k, bmap[b])).collect(),
                            otherwise: bmap[otherwise],
                            span: *tsp,
                        },
                        Terminator::Return { value, span: tsp } => {
                            if let Some(d) = &dst {
                                stmts.push(Statement::Assign {
                                    place: d.clone(),
                                    rvalue: Rvalue::Use(remap_operand(value, &lmap)),
                                    span: *tsp,
                                });
                            }
                            Terminator::Goto(next)
                        }
                        Terminator::Trap { code, span: tsp } => Terminator::Trap {
                            code: *code,
                            span: *tsp,
                        },
                        Terminator::Unreachable { span: tsp } => {
                            Terminator::Unreachable { span: *tsp }
                        }
                        Terminator::Call { .. } => unreachable!("filtered by is_inlineable_callee"),
                    };
                    added_stmts += stmts.len();
                    let target_bb = &mut caller.blocks[nb.index()];
                    target_bb.stmts = stmts;
                    target_bb.terminator = new_term;
                }
                let call_bb = &mut caller.blocks[bi];
                call_bb.stmts.extend(arg_stmts);
                call_bb.terminator = Terminator::Goto(bmap[&callee.entry_block]);
                caller_stmts += added_stmts;
            }
            inlined_calls += 1;
        }
    }
    inlined_calls
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::ConstValue;

    fn make_module(adapted: bool) -> Module {
        let sp = crate::Span::synthetic();
        let mut m = Module::new("adapted_inline");
        if adapted {
            m.adapted_slice_elements.push(Type::I32);
        }

        let mut callee = Function::new("touch", Type::Unit, sp);
        let p = callee.add_param(
            "x",
            Type::Ref {
                inner: Box::new(Type::I32),
                mutable: true,
            },
            false,
            sp,
        );
        let cb = callee.add_block();
        callee.entry_block = cb;
        callee.block_mut(cb).push(Statement::Assign {
            place: Place {
                local: p,
                projections: vec![Projection::Deref],
            },
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(1))),
            span: sp,
        });
        callee.block_mut(cb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        });
        let callee_id = m.add_function(callee);

        let mut caller = Function::new("caller", Type::Unit, sp);
        caller.is_pub = true;
        let s = caller.add_param(
            "s",
            Type::Slice {
                elem: Box::new(Type::I32),
                mutable: true,
            },
            false,
            sp,
        );
        let idx = caller.add_param("i", Type::U64, false, sp);
        let r = caller.add_local(
            "r",
            Type::Ref {
                inner: Box::new(Type::I32),
                mutable: true,
            },
            false,
            sp,
        );
        let b0 = caller.add_block();
        let b1 = caller.add_block();
        caller.entry_block = b0;
        caller.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::Borrow {
                place: Place {
                    local: s,
                    projections: vec![Projection::Index(idx)],
                },
                mutable: true,
            },
            span: sp,
        });
        caller.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(callee_id),
            args: vec![Operand::copy_local(r)],
            dst: None,
            next: b1,
            span: sp,
        });
        caller.block_mut(b1).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        });
        m.add_function(caller);
        m
    }

    #[test]
    fn preserves_call_boundary_for_adapted_foreign_mut_borrow() {
        let cfg = ProvedOptConfig::default();

        let mut adapted = make_module(true);
        assert_eq!(run(&mut adapted, &cfg), 0);
        assert!(matches!(
            adapted.functions[1].blocks[0].terminator,
            Terminator::Call { .. }
        ));

        let mut ordinary = make_module(false);
        assert_eq!(run(&mut ordinary, &cfg), 1);
        assert!(matches!(
            ordinary.functions[1].blocks[0].terminator,
            Terminator::Goto(_)
        ));
    }
}
