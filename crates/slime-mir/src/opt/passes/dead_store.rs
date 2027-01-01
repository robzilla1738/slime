//! Pass 3: Sound dead store elimination via backward block-local liveness.
//!
//! Only removes `Statement::Assign` to a plain, unborrowed local whose RHS is
//! provably pure and trap-free (never removes traps, drops, prints, global
//! writes, capability calls, allocations, table/column mutations, or stores
//! visible through projections/references/calls/successors).

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{BinOp, Function, Module, Operand, Place, Projection, Rvalue, Statement, Terminator};
use crate::opt::OptMode;
use crate::types::{BlockId, LocalId};

fn place_reads(p: &Place, out: &mut BTreeSet<LocalId>) {
    out.insert(p.local);
    for proj in &p.projections {
        if let Projection::Index(idx) = proj {
            out.insert(*idx);
        }
    }
}

fn operand_reads(op: &Operand, out: &mut BTreeSet<LocalId>) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => place_reads(p, out),
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

fn rvalue_reads(rv: &Rvalue, out: &mut BTreeSet<LocalId>) {
    match rv {
        Rvalue::Use(op)
        | Rvalue::UnaryOp { operand: op, .. }
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::TableNew { capacity: op, .. }
        | Rvalue::ColumnsNew { capacity: op, .. }
        | Rvalue::HandleParts(op)
        | Rvalue::Alloc { count: op, .. } => operand_reads(op, out),
        Rvalue::TableContains { table: place, handle: op }
        | Rvalue::TableInsert { table: place, value: op }
        | Rvalue::TableTryInsert { table: place, value: op, .. }
        | Rvalue::TableGet { table: place, handle: op }
        | Rvalue::TableGetMut { table: place, handle: op }
        | Rvalue::TableGetAt { table: place, dense_index: op }
        | Rvalue::TableHandleAt { table: place, dense_index: op }
        | Rvalue::ColumnsTryPush { columns: place, value: op, .. }
        | Rvalue::ColumnsGetAt { columns: place, index: op } => {
            place_reads(place, out);
            operand_reads(op, out);
        }
        Rvalue::Subslice { place, start: lhs, end: rhs, .. } => {
            place_reads(place, out);
            operand_reads(lhs, out);
            operand_reads(rhs, out);
        }
        Rvalue::BinaryOp { lhs, rhs, .. } => {
            operand_reads(lhs, out);
            operand_reads(rhs, out);
        }
        Rvalue::Aggregate { operands, .. } => {
            for op in operands {
                operand_reads(op, out);
            }
        }
        Rvalue::SliceOffset { base, sub } => {
            place_reads(base, out);
            place_reads(sub, out);
        }
        Rvalue::Borrow { place, .. }
        | Rvalue::EnumTag(place)
        | Rvalue::Len(place)
        | Rvalue::TableLen { table: place }
        | Rvalue::BufferCapacity { table: place }
        | Rvalue::TableMetric { table: place, .. }
        | Rvalue::BufferView { table: place, .. }
        | Rvalue::FreezeBuffer { table: place }
        | Rvalue::ColumnsLen { columns: place }
        | Rvalue::ColumnsCap { columns: place }
        | Rvalue::ColumnsProject { columns: place, .. }
        | Rvalue::ColumnsViewLen { view: place }
        | Rvalue::ColumnsViewField { view: place, .. }
        | Rvalue::TableIntoColumns { table: place }
        | Rvalue::ColumnsIntoTable { columns: place, .. } => place_reads(place, out),
        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
    }
}

fn stmt_reads(stmt: &Statement, out: &mut BTreeSet<LocalId>) {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            if !place.is_plain_local() {
                place_reads(place, out);
            }
            rvalue_reads(rvalue, out);
        }
        Statement::WriteGlobal { value: op, .. }
        | Statement::TableReserve { additional: op, .. }
        | Statement::ColumnsReserve { additional: op, .. }
        | Statement::ColumnsPush { value: op, .. }
        | Statement::TableRemove { handle: op, .. }
        | Statement::TableSwapRemove { handle: op, .. }
        | Statement::TableTake { handle: op, .. }
        | Statement::ColumnsRemove { index: op, .. }
        | Statement::ColumnsSwapRemove { index: op, .. }
        | Statement::Assert { cond: op, .. } => operand_reads(op, out),
        Statement::TableSet { handle: a, value: b, .. }
        | Statement::TableSetAt { dense_index: a, value: b, .. }
        | Statement::ColumnsSetAt { index: a, value: b, .. } => {
            operand_reads(a, out);
            operand_reads(b, out);
        }
        Statement::TableRetainMut { table, extra_args, .. } => {
            place_reads(table, out);
            for op in extra_args {
                operand_reads(op, out);
            }
        }
        Statement::ColumnsRetainMut { columns, extra_args, .. } => {
            place_reads(columns, out);
            for op in extra_args {
                operand_reads(op, out);
            }
        }
        Statement::TableForEachPairMut { table, extra_args, .. } => {
            place_reads(table, out);
            for op in extra_args {
                operand_reads(op, out);
            }
        }
        Statement::TablePairMut { table, handle_a, handle_b, extra_args, .. } => {
            place_reads(table, out);
            operand_reads(handle_a, out);
            operand_reads(handle_b, out);
            for op in extra_args {
                operand_reads(op, out);
            }
        }
        Statement::ColumnsWithAt { columns, index, extra_args, .. } => {
            place_reads(columns, out);
            operand_reads(index, out);
            for op in extra_args {
                operand_reads(op, out);
            }
        }
        Statement::CapabilityCall { args, .. } => {
            for op in args {
                operand_reads(op, out);
            }
        }
        Statement::Swap { a, b, .. } => {
            place_reads(a, out);
            place_reads(b, out);
        }
        Statement::Print { value: Some(op), .. } => operand_reads(op, out),
        Statement::Drop { place, .. } => place_reads(place, out),
        Statement::Print { value: None, .. }
        | Statement::ColumnsClear { .. }
        | Statement::ColumnsPop { .. }
        | Statement::StorageLive { .. }
        | Statement::StorageDead { .. }
        | Statement::Nop { .. } => {}
    }
    // Also treat container places on mutations as read (they are mutated in place).
    match stmt {
        Statement::TableReserve { table, .. }
        | Statement::TableSet { table, .. }
        | Statement::TableSetAt { table, .. }
        | Statement::TableRemove { table, .. }
        | Statement::TableSwapRemove { table, .. }
        | Statement::TableTake { table, .. } => place_reads(table, out),
        Statement::ColumnsReserve { columns, .. }
        | Statement::ColumnsClear { columns, .. }
        | Statement::ColumnsPush { columns, .. }
        | Statement::ColumnsSetAt { columns, .. }
        | Statement::ColumnsPop { columns, .. }
        | Statement::ColumnsRemove { columns, .. }
        | Statement::ColumnsSwapRemove { columns, .. } => place_reads(columns, out),
        _ => {}
    }
}

fn rvalue_is_pure_and_trap_free(module: &Module, f: &Function, rv: &Rvalue) -> bool {
    let op_is_plain_or_const = |op: &Operand| match op {
        Operand::Copy(p) | Operand::Move(p) => {
            p.projections.iter().all(|pr| matches!(pr, Projection::Field(_)))
                && !module.type_needs_drop(&f.locals[p.local.index()].ty)
                && !module.is_type_linear(&f.locals[p.local.index()].ty)
        }
        Operand::Const(_) | Operand::FuncRef(_) => true,
    };
    match rv {
        Rvalue::Use(op) => op_is_plain_or_const(op),
        Rvalue::BinaryOp { op, lhs, rhs } => {
            // Checked/div/rem/shift ops may trap — never delete them as dead stores!
            let may_trap = matches!(
                op,
                BinOp::CheckedAdd
                    | BinOp::CheckedSub
                    | BinOp::CheckedMul
                    | BinOp::CheckedDiv
                    | BinOp::CheckedRem
                    | BinOp::Shl
                    | BinOp::Shr
            );
            !may_trap && op_is_plain_or_const(lhs) && op_is_plain_or_const(rhs)
        }
        Rvalue::UnaryOp { op, operand } => {
            !matches!(op, crate::ir::UnOp::CheckedNeg) && op_is_plain_or_const(operand)
        }
        Rvalue::Cast { kind, operand } => {
            let may_trap = matches!(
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
            );
            !may_trap && op_is_plain_or_const(operand)
        }
        Rvalue::Aggregate { operands, .. } => operands.iter().all(op_is_plain_or_const),
        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => true,
        _ => false,
    }
}

fn compute_borrowed(f: &Function) -> BTreeSet<LocalId> {
    let mut borrowed = BTreeSet::new();
    for bb in &f.blocks {
        for stmt in &bb.stmts {
            if let Statement::Assign {
                rvalue: Rvalue::Borrow { place, .. },
                ..
            } = stmt
            {
                borrowed.insert(place.local);
            }
        }
    }
    borrowed
}

fn eliminate_in_function(module: &Module, f: &mut Function) -> bool {
    let borrowed = compute_borrowed(f);
    let mut changed = false;

    // Conservative cross-block liveness: any local read before being overwritten
    // on a plain-local Assign in ANY successor stays live-out.
    let nblocks = f.blocks.len();
    let mut block_uses: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); nblocks];
    let mut block_defs: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); nblocks];

    for (bi, bb) in f.blocks.iter().enumerate() {
        let mut uses = BTreeSet::new();
        let mut defs = BTreeSet::new();
        for stmt in &bb.stmts {
            let mut sreads = BTreeSet::new();
            stmt_reads(stmt, &mut sreads);
            for u in sreads {
                if !defs.contains(&u) {
                    uses.insert(u);
                }
            }
            if let Statement::Assign { place, .. } = stmt {
                if place.is_plain_local() {
                    defs.insert(place.local);
                }
            }
        }
        let mut tuses = BTreeSet::new();
        match &bb.terminator {
            Terminator::Branch { cond, .. }
            | Terminator::SwitchInt { discr: cond, .. }
            | Terminator::Return { value: cond, .. } => operand_reads(cond, &mut tuses),
            Terminator::Call { callee, args, .. } => {
                operand_reads(callee, &mut tuses);
                for a in args {
                    operand_reads(a, &mut tuses);
                }
            }
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
        for u in tuses {
            if !defs.contains(&u) {
                uses.insert(u);
            }
        }
        block_uses[bi] = uses;
        block_defs[bi] = defs;
    }

    let mut live_in: Vec<BTreeSet<LocalId>> = block_uses.clone();
    let mut live_out: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); nblocks];
    let block_index_by_id: BTreeMap<BlockId, usize> = f
        .blocks
        .iter()
        .enumerate()
        .map(|(i, bb)| (bb.id, i))
        .collect();
    let mut iter_changed = true;
    while iter_changed {
        iter_changed = false;
        for bi in (0..nblocks).rev() {
            let mut out = BTreeSet::new();
            for succ in f.blocks[bi].terminator.successors() {
                if let Some(lin) = live_in.get(succ.index()) {
                    out.extend(lin.iter().copied());
                }
            }
            // Keep call_cleanup locals live across call terminators.
            if let Some(cleanups) = f.call_cleanup.get(&f.blocks[bi].id) {
                for &(lid, _) in cleanups {
                    out.insert(lid);
                }
            }
            // Keep trap_cleanup block live-in locals live whenever a block has trap cleanup.
            if let Some(cleanup_bid) = f.trap_cleanup.get(&f.blocks[bi].id) {
                if let Some(&ci) = block_index_by_id.get(cleanup_bid) {
                    out.extend(live_in[ci].iter().copied());
                }
            }
            let mut next_in = block_uses[bi].clone();
            for &x in &out {
                if !block_defs[bi].contains(&x) {
                    next_in.insert(x);
                }
            }
            if out != live_out[bi] || next_in != live_in[bi] {
                live_out[bi] = out;
                live_in[bi] = next_in;
                iter_changed = true;
            }
        }
    }

    for bi in 0..nblocks {
        let mut live = live_out[bi].clone();
        let trap_live: Option<BTreeSet<LocalId>> = f
            .trap_cleanup
            .get(&f.blocks[bi].id)
            .and_then(|cb| block_index_by_id.get(cb))
            .map(|&ci| live_in[ci].clone());
        let stmts = &f.blocks[bi].stmts;
        let mut keep = vec![true; stmts.len()];
        match &f.blocks[bi].terminator {
            Terminator::Branch { cond, .. }
            | Terminator::SwitchInt { discr: cond, .. }
            | Terminator::Return { value: cond, .. } => operand_reads(cond, &mut live),
            Terminator::Call { callee, args, dst, .. } => {
                if let Some(d) = dst {
                    if d.is_plain_local() {
                        live.remove(&d.local);
                    } else {
                        place_reads(d, &mut live);
                    }
                }
                operand_reads(callee, &mut live);
                for a in args {
                    operand_reads(a, &mut live);
                }
            }
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }

        for si in (0..stmts.len()).rev() {
            let stmt = &stmts[si];
            if let Some(ref tl) = trap_live {
                let may_trap = !matches!(
                    stmt,
                    Statement::Nop { .. }
                        | Statement::StorageLive { .. }
                        | Statement::StorageDead { .. }
                        | Statement::Print { .. }
                        | Statement::WriteGlobal { .. }
                ) && !matches!(
                    stmt,
                    Statement::Assign { rvalue, .. } if rvalue_is_pure_and_trap_free(module, f, rvalue)
                );
                if may_trap {
                    live.extend(tl.iter().copied());
                }
            }
            match stmt {
                Statement::Nop { .. } => {
                    keep[si] = false;
                    changed = true;
                    continue;
                }
                Statement::Assign { place, rvalue, .. } if place.is_plain_local() => {
                    let lid = place.local;
                    let ty = &f.locals[lid.index()].ty;
                    let is_drop_or_linear = module.type_needs_drop(ty) || module.is_type_linear(ty);
                    let is_dead = !live.contains(&lid)
                        && !borrowed.contains(&lid)
                        && !is_drop_or_linear
                        && !matches!(ty, crate::types::Type::Ref { .. })
                        && rvalue_is_pure_and_trap_free(module, f, rvalue);
                    if is_dead {
                        keep[si] = false;
                        changed = true;
                        continue;
                    }
                    live.remove(&lid);
                    rvalue_reads(rvalue, &mut live);
                }
                _ => {
                    stmt_reads(stmt, &mut live);
                    if let Statement::Assign { place, .. } = stmt {
                        if !place.is_plain_local() {
                            place_reads(place, &mut live);
                        }
                    }
                }
            }
        }

        if keep.iter().any(|&k| !k) {
            let mut idx = 0;
            f.blocks[bi].stmts.retain(|_| {
                let k = keep[idx];
                idx += 1;
                k
            });
        }
    }
    changed
}

pub(crate) fn run(module: &mut Module, mode: &OptMode) -> usize {
    if matches!(mode, OptMode::None) {
        return 0;
    }
    let mut changed = 0usize;
    let snap = module.clone();
    for fi in 0..module.functions.len() {
        if module.functions[fi].intrinsic.is_some() || module.functions[fi].extern_c.is_some() {
            continue;
        }
        if eliminate_in_function(&snap, &mut module.functions[fi]) {
            changed += 1;
        }
    }
    changed
}
