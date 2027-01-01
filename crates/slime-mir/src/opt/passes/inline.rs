//! Pass 1: Sound MIR function inlining under speed, size, and PGO thresholds.
//!
//! Inlines direct calls to small, non-recursive, single-block pure or
//! effect-preserving callees whose flags match the caller (`is_fast_math`,
//! no cleanup tables, no runtime intrinsics, no `extern "c"`, no `&mut` params
//! or borrowed locals that could alter loan semantics).

use std::collections::HashMap;

use crate::ir::{
    BasicBlock, Function, LocalDecl, Module, Operand, Place, Projection, Rvalue, Statement,
    Terminator,
};
use crate::opt::{func_ir_size, OptMode};
use crate::types::{BlockId, FuncId, LocalId};

fn inline_budget(mode: &OptMode, caller: &str, callee: &str) -> (usize, usize) {
    match mode {
        OptMode::None => (0, 0),
        OptMode::Speed => (24, 256),
        OptMode::Size => (6, 96),
        OptMode::ProfileGuided(profile) => {
            let caller_hits = profile.func_count(caller);
            let callee_hits = profile.func_count(callee);
            if caller_hits >= 100 || callee_hits >= 100 {
                (32, 320)
            } else if caller_hits >= 10 || callee_hits >= 10 {
                (16, 192)
            } else {
                (4, 96)
            }
        }
    }
}

fn is_inlineable_callee(module: &Module, caller: &Function, callee: &Function) -> bool {
    if callee.id == caller.id
        || callee.intrinsic.is_some()
        || callee.extern_c.is_some()
        || callee.gpu_stage.is_some()
        || callee.is_fast_math != caller.is_fast_math
        || (callee.is_may_park && !caller.is_may_park)
        || (callee.is_worker_blocking && !caller.is_worker_blocking)
        || (caller.is_no_alloc && !callee.is_no_alloc)
        || (caller.is_real_time && !callee.is_real_time)
        || !callee.call_cleanup.is_empty()
        || !callee.trap_cleanup.is_empty()
        || !callee.narrow_views.is_empty()
        || !callee.narrow_local_shapes.is_empty()
        || !callee.secret_locals.is_empty()
        || callee.param_takes.iter().any(|&t| t)
        || callee.blocks.len() != 1
        || module.unpacked_linear_temps.contains_key(&callee.id)
    {
        return false;
    }
    let Some(entry) = callee.blocks.get(callee.entry_block.index()) else {
        return false;
    };
    if !matches!(entry.terminator, Terminator::Return { .. }) {
        return false;
    }
    // Skip callees with borrows, refs, tables, columns, drops, or self-recursion.
    for l in &callee.locals {
        if l.ty.is_scoped_borrow() || module.type_needs_drop(&l.ty) || module.is_type_linear(&l.ty) {
            return false;
        }
    }
    for s in &entry.stmts {
        match s {
            Statement::Assign { rvalue, .. } => {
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
            }
            Statement::Drop { .. }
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
            | Statement::CapabilityCall { .. }
            | Statement::Swap { .. }
            | Statement::TableReserve { .. }
            | Statement::TableSet { .. }
            | Statement::TableSetAt { .. }
            | Statement::TableRemove { .. }
            | Statement::TableSwapRemove { .. }
            | Statement::TableTake { .. }
            | Statement::ColumnsReserve { .. }
            | Statement::ColumnsClear { .. }
            | Statement::ColumnsPush { .. }
            | Statement::ColumnsSetAt { .. }
            | Statement::ColumnsPop { .. }
            | Statement::ColumnsRemove { .. }
            | Statement::ColumnsSwapRemove { .. } => {}
        }
    }
    // Check callee capability needs are a subset of caller's declared needs.
    callee.needs.is_subset_of(&caller.needs)
}

fn remap_place(place: &Place, map: &HashMap<LocalId, LocalId>) -> Place {
    Place {
        local: map.get(&place.local).copied().unwrap_or(place.local),
        projections: place
            .projections
            .iter()
            .map(|p| match p {
                Projection::Index(idx) => {
                    Projection::Index(map.get(idx).copied().unwrap_or(*idx))
                }
                other => other.clone(),
            })
            .collect(),
    }
}

fn remap_operand(op: &Operand, map: &HashMap<LocalId, LocalId>) -> Operand {
    match op {
        Operand::Copy(p) => Operand::Copy(remap_place(p, map)),
        Operand::Move(p) => Operand::Move(remap_place(p, map)),
        Operand::Const(c) => Operand::Const(c.clone()),
        Operand::FuncRef(fid) => Operand::FuncRef(*fid),
    }
}

fn remap_stmt(stmt: &Statement, map: &HashMap<LocalId, LocalId>) -> Statement {
    match stmt {
        Statement::Assign { place, rvalue, span } => {
            let rv = match rvalue {
                Rvalue::Use(op) => Rvalue::Use(remap_operand(op, map)),
                Rvalue::Borrow { mutable, place } => Rvalue::Borrow {
                    mutable: *mutable,
                    place: remap_place(place, map),
                },
                Rvalue::BinaryOp { op, lhs, rhs } => Rvalue::BinaryOp {
                    op: *op,
                    lhs: remap_operand(lhs, map),
                    rhs: remap_operand(rhs, map),
                },
                Rvalue::UnaryOp { op, operand } => Rvalue::UnaryOp {
                    op: *op,
                    operand: remap_operand(operand, map),
                },
                Rvalue::Cast { kind, operand } => Rvalue::Cast {
                    kind: *kind,
                    operand: remap_operand(operand, map),
                },
                Rvalue::Aggregate { kind, operands } => Rvalue::Aggregate {
                    kind: kind.clone(),
                    operands: operands.iter().map(|o| remap_operand(o, map)).collect(),
                },
                Rvalue::EnumTag(p) => Rvalue::EnumTag(remap_place(p, map)),
                Rvalue::StaticBytes(b) => Rvalue::StaticBytes(b.clone()),
                Rvalue::Subslice { place, start, end, mutable } => Rvalue::Subslice {
                    place: remap_place(place, map),
                    start: remap_operand(start, map),
                    end: remap_operand(end, map),
                    mutable: *mutable,
                },
                Rvalue::SliceOffset { base, sub } => Rvalue::SliceOffset {
                    base: remap_place(base, map),
                    sub: remap_place(sub, map),
                },
                Rvalue::Len(p) => Rvalue::Len(remap_place(p, map)),
                Rvalue::ReadGlobal(g) => Rvalue::ReadGlobal(*g),
                Rvalue::TableNew { table_id, capacity } => Rvalue::TableNew {
                    table_id: *table_id,
                    capacity: remap_operand(capacity, map),
                },
                Rvalue::TableMetric { table, metric } => Rvalue::TableMetric { metric: *metric,
                    table: remap_place(table, map),
                },
                Rvalue::BufferCapacity { table } => Rvalue::BufferCapacity {
                    table: remap_place(table, map),
                },
                Rvalue::TableLen { table } => Rvalue::TableLen {
                    table: remap_place(table, map),
                },
                Rvalue::BufferView { table, mutable } => Rvalue::BufferView {
                    table: remap_place(table, map),
                    mutable: *mutable,
                },
                Rvalue::FreezeBuffer { table } => Rvalue::FreezeBuffer {
                    table: remap_place(table, map),
                },
                Rvalue::TableContains { table, handle } => Rvalue::TableContains {
                    table: remap_place(table, map),
                    handle: remap_operand(handle, map),
                },
                Rvalue::TableInsert { table, value } => Rvalue::TableInsert {
                    table: remap_place(table, map),
                    value: remap_operand(value, map),
                },
                Rvalue::TableTryInsert { table, value, result_enum } => Rvalue::TableTryInsert {
                    table: remap_place(table, map),
                    value: remap_operand(value, map),
                    result_enum: *result_enum,
                },
                Rvalue::TableGet { table, handle } => Rvalue::TableGet {
                    table: remap_place(table, map),
                    handle: remap_operand(handle, map),
                },
                Rvalue::TableGetMut { table, handle } => Rvalue::TableGetMut {
                    table: remap_place(table, map),
                    handle: remap_operand(handle, map),
                },
                Rvalue::TableGetAt { table, dense_index } => Rvalue::TableGetAt {
                    table: remap_place(table, map),
                    dense_index: remap_operand(dense_index, map),
                },
                Rvalue::TableHandleAt { table, dense_index } => Rvalue::TableHandleAt {
                    table: remap_place(table, map),
                    dense_index: remap_operand(dense_index, map),
                },
                Rvalue::HandleParts(op) => Rvalue::HandleParts(remap_operand(op, map)),
                Rvalue::ColumnsNew { elem_type, capacity } => Rvalue::ColumnsNew {
                    elem_type: *elem_type,
                    capacity: remap_operand(capacity, map),
                },
                Rvalue::ColumnsLen { columns } => Rvalue::ColumnsLen {
                    columns: remap_place(columns, map),
                },
                Rvalue::ColumnsCap { columns } => Rvalue::ColumnsCap {
                    columns: remap_place(columns, map),
                },
                Rvalue::ColumnsTryPush { columns, value, result_enum } => Rvalue::ColumnsTryPush {
                    columns: remap_place(columns, map),
                    value: remap_operand(value, map),
                    result_enum: *result_enum,
                },
                Rvalue::ColumnsGetAt { columns, index } => Rvalue::ColumnsGetAt {
                    columns: remap_place(columns, map),
                    index: remap_operand(index, map),
                },
                Rvalue::ColumnsProject { columns, fields, mutable } => Rvalue::ColumnsProject {
                    columns: remap_place(columns, map),
                    fields: fields.clone(),
                    mutable: *mutable,
                },
                Rvalue::ColumnsViewLen { view } => Rvalue::ColumnsViewLen {
                    view: remap_place(view, map),
                },
                Rvalue::ColumnsViewField { view, field_pos } => Rvalue::ColumnsViewField {
                    view: remap_place(view, map),
                    field_pos: *field_pos,
                },
                Rvalue::TableIntoColumns { table } => Rvalue::TableIntoColumns {
                    table: remap_place(table, map),
                },
                Rvalue::ColumnsIntoTable { columns, table_id } => Rvalue::ColumnsIntoTable {
                    columns: remap_place(columns, map),
                    table_id: *table_id,
                },
                Rvalue::Alloc { ty, count } => Rvalue::Alloc {
                    ty: ty.clone(),
                    count: remap_operand(count, map),
                },
            };
            Statement::Assign {
                place: remap_place(place, map),
                rvalue: rv,
                span: *span,
            }
        }
        Statement::WriteGlobal { global, value, span } => Statement::WriteGlobal {
            global: *global,
            value: remap_operand(value, map),
            span: *span,
        },
        Statement::Print { format, value, newline, span } => Statement::Print {
            format: *format,
            value: value.as_ref().map(|v| remap_operand(v, map)),
            newline: *newline,
            span: *span,
        },
        Statement::Assert { cond, code, span } => Statement::Assert {
            cond: remap_operand(cond, map),
            code: *code,
            span: *span,
        },
        Statement::CapabilityCall { cap, method, args, dst, span } => Statement::CapabilityCall {
            cap: cap.clone(),
            method: method.clone(),
            args: args.iter().map(|a| remap_operand(a, map)).collect(),
            dst: dst.as_ref().map(|d| remap_place(d, map)),
            span: *span,
        },
        Statement::Swap { a, b, span } => Statement::Swap {
            a: remap_place(a, map),
            b: remap_place(b, map),
            span: *span,
        },
        Statement::StorageLive { local, span } => Statement::StorageLive {
            local: map.get(local).copied().unwrap_or(*local),
            span: *span,
        },
        Statement::StorageDead { local, span } => Statement::StorageDead {
            local: map.get(local).copied().unwrap_or(*local),
            span: *span,
        },
        Statement::Drop { place, span } => Statement::Drop {
            place: remap_place(place, map),
            span: *span,
        },
        Statement::Nop { span } => Statement::Nop { span: *span },
        Statement::TableReserve { table, additional, span } => Statement::TableReserve {
            table: remap_place(table, map),
            additional: remap_operand(additional, map),
            span: *span,
        },
        Statement::TableSet { table, handle, value, span } => Statement::TableSet {
            table: remap_place(table, map),
            handle: remap_operand(handle, map),
            value: remap_operand(value, map),
            span: *span,
        },
        Statement::TableSetAt { table, dense_index, value, span } => Statement::TableSetAt {
            table: remap_place(table, map),
            dense_index: remap_operand(dense_index, map),
            value: remap_operand(value, map),
            span: *span,
        },
        Statement::TableRemove { table, handle, dst, span } => Statement::TableRemove {
            table: remap_place(table, map),
            handle: remap_operand(handle, map),
            dst: dst.as_ref().map(|d| remap_place(d, map)),
            span: *span,
        },
        Statement::TableSwapRemove { table, handle, dst, span } => Statement::TableSwapRemove {
            table: remap_place(table, map),
            handle: remap_operand(handle, map),
            dst: dst.as_ref().map(|d| remap_place(d, map)),
            span: *span,
        },
        Statement::TableTake { table, handle, swap, dst, span } => Statement::TableTake {
            table: remap_place(table, map),
            handle: remap_operand(handle, map),
            swap: *swap,
            dst: remap_place(dst, map),
            span: *span,
        },
        Statement::ColumnsReserve { columns, additional, span } => Statement::ColumnsReserve {
            columns: remap_place(columns, map),
            additional: remap_operand(additional, map),
            span: *span,
        },
        Statement::ColumnsClear { columns, span } => Statement::ColumnsClear {
            columns: remap_place(columns, map),
            span: *span,
        },
        Statement::ColumnsPush { columns, value, span } => Statement::ColumnsPush {
            columns: remap_place(columns, map),
            value: remap_operand(value, map),
            span: *span,
        },
        Statement::ColumnsSetAt { columns, index, value, span } => Statement::ColumnsSetAt {
            columns: remap_place(columns, map),
            index: remap_operand(index, map),
            value: remap_operand(value, map),
            span: *span,
        },
        Statement::ColumnsPop { columns, dst, span } => Statement::ColumnsPop {
            columns: remap_place(columns, map),
            dst: dst.as_ref().map(|d| remap_place(d, map)),
            span: *span,
        },
        Statement::ColumnsRemove { columns, index, dst, span } => Statement::ColumnsRemove {
            columns: remap_place(columns, map),
            index: remap_operand(index, map),
            dst: dst.as_ref().map(|d| remap_place(d, map)),
            span: *span,
        },
        Statement::ColumnsSwapRemove { columns, index, dst, span } => Statement::ColumnsSwapRemove {
            columns: remap_place(columns, map),
            index: remap_operand(index, map),
            dst: dst.as_ref().map(|d| remap_place(d, map)),
            span: *span,
        },
        Statement::TableRetainMut { .. }
        | Statement::TablePairMut { .. }
        | Statement::TableForEachPairMut { .. }
        | Statement::ColumnsRetainMut { .. }
        | Statement::ColumnsWithAt { .. } => stmt.clone(),
    }
}

pub(crate) fn run(module: &mut Module, mode: &OptMode) -> usize {
    let snapshot_funcs: Vec<Function> = module.functions.clone();
    let mut changed_funcs = 0usize;

    for fi in 0..module.functions.len() {
        let mut caller_changed = false;
        let caller_name = module.functions[fi].name.clone();
        if !module.functions[fi].call_cleanup.is_empty()
            || module.functions[fi].intrinsic.is_some()
            || module.functions[fi].extern_c.is_some()
        {
            continue;
        }
        let nblocks = module.functions[fi].blocks.len();
        for bi in 0..nblocks {
            if module.functions[fi].call_cleanup.contains_key(&BlockId(bi as u32)) {
                continue;
            }
            let term = module.functions[fi].blocks[bi].terminator.clone();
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
            let Some(callee) = snapshot_funcs.get(callee_id.index()) else {
                continue;
            };
            if callee.param_count != args.len() {
                continue;
            }
            let (max_callee, max_caller) = inline_budget(mode, &caller_name, &callee.name);
            let callee_size = func_ir_size(callee);
            if callee_size > max_callee
                || func_ir_size(&module.functions[fi]) + callee_size > max_caller
            {
                continue;
            }
            if !is_inlineable_callee(module, &module.functions[fi], callee) {
                continue;
            }
            let Some(callee_bb) = callee.blocks.get(callee.entry_block.index()) else {
                continue;
            };
            let Terminator::Return { value: ret_val, .. } = &callee_bb.terminator else {
                continue;
            };

            // Allocate fresh locals for every callee local (params + body).
            let mut lmap: HashMap<LocalId, LocalId> = HashMap::new();
            let caller = &mut module.functions[fi];
            for l in &callee.locals {
                let new_id = LocalId(caller.locals.len() as u32);
                caller.locals.push(LocalDecl {
                    id: new_id,
                    is_temporary: true,
                    name: format!("__inl_{}_{}", callee.id.0, l.name),
                    ty: l.ty.clone(),
                    mutable: true,
                    span: l.span,
                });
                lmap.insert(l.id, new_id);
            }

            let mut inlined: Vec<Statement> = Vec::with_capacity(args.len() + callee_bb.stmts.len() + 2);
            // Bind arguments in exact left-to-right call order into fresh param locals.
            for (pi, arg) in args.iter().enumerate() {
                let mapped_p = lmap[&LocalId(pi as u32)];
                inlined.push(Statement::Assign {
                    place: Place::local(mapped_p),
                    rvalue: Rvalue::Use(arg.clone()),
                    span,
                });
            }
            for stmt in &callee_bb.stmts {
                inlined.push(remap_stmt(stmt, &lmap));
            }
            if let Some(dst_place) = dst {
                inlined.push(Statement::Assign {
                    place: dst_place,
                    rvalue: Rvalue::Use(remap_operand(ret_val, &lmap)),
                    span,
                });
            } else {
                // Evaluate return operand for type/purity consistency without dropping side effects.
                let _ = ret_val;
            }
            let block: &mut BasicBlock = &mut caller.blocks[bi];
            block.stmts.extend(inlined);
            block.terminator = Terminator::Goto(next);
            caller_changed = true;
            let _ = FuncId(callee_id.0);
        }
        if caller_changed {
            changed_funcs += 1;
        }
    }
    changed_funcs
}
