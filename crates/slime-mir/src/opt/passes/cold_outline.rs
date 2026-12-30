//! Pass 8: Sound cold-block outlining.
//!
//! Moves cold terminal trap/error basic blocks (single-predecessor non-entry
//! blocks ending in `Terminator::Trap`, or blocks explicitly marked cold by
//! `ProfileData` with `hit_count == 0` in `ProfileGuided` mode) into dedicated
//! `__cold_outline_<fn>_<bb>` helper functions, preserving exact `TrapCode`,
//! side-effect order (`Print`, `WriteGlobal`, `Assert`, `CapabilityCall`),
//! and return/trap behavior.

use std::collections::{BTreeSet, HashMap};

use crate::ir::{
    Function, LocalDecl, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
};
use crate::opt::OptMode;
use crate::span::Span;
use crate::types::{BlockId, LocalId, Type};

fn collect_place_locals(p: &Place, out: &mut BTreeSet<LocalId>) {
    out.insert(p.local);
    for proj in &p.projections {
        if let Projection::Index(idx) = proj {
            out.insert(*idx);
        }
    }
}

fn collect_op_locals(op: &Operand, out: &mut BTreeSet<LocalId>) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => collect_place_locals(p, out),
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

fn is_outlineable_cold_stmt(module: &Module, f: &Function, stmt: &Statement) -> bool {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            if !place.is_plain_local()
                || f.locals[place.local.index()].ty.is_scoped_borrow()
                || module.type_needs_drop(&f.locals[place.local.index()].ty)
            {
                return false;
            }
            matches!(
                rvalue,
                Rvalue::Use(_)
                    | Rvalue::BinaryOp { .. }
                    | Rvalue::UnaryOp { .. }
                    | Rvalue::Cast { .. }
                    | Rvalue::Aggregate { .. }
                    | Rvalue::StaticBytes(_)
                    | Rvalue::ReadGlobal(_)
            )
        }
        Statement::Print { .. }
        | Statement::WriteGlobal { .. }
        | Statement::Assert { .. }
        | Statement::Nop { .. } => true,
        _ => false,
    }
}

fn stmt_locals(stmt: &Statement, defs: &mut BTreeSet<LocalId>, up_uses: &mut BTreeSet<LocalId>) {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            let mut ruses = BTreeSet::new();
            match rvalue {
                Rvalue::Use(op)
                | Rvalue::UnaryOp { operand: op, .. }
                | Rvalue::Cast { operand: op, .. } => collect_op_locals(op, &mut ruses),
                Rvalue::BinaryOp { lhs, rhs, .. } => {
                    collect_op_locals(lhs, &mut ruses);
                    collect_op_locals(rhs, &mut ruses);
                }
                Rvalue::Aggregate { operands, .. } => {
                    for op in operands {
                        collect_op_locals(op, &mut ruses);
                    }
                }
                Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
                _ => {}
            }
            for u in ruses {
                if !defs.contains(&u) {
                    up_uses.insert(u);
                }
            }
            if place.is_plain_local() {
                defs.insert(place.local);
            }
        }
        Statement::WriteGlobal { value: op, .. }
        | Statement::Assert { cond: op, .. }
        | Statement::Print { value: Some(op), .. } => {
            let mut ruses = BTreeSet::new();
            collect_op_locals(op, &mut ruses);
            for u in ruses {
                if !defs.contains(&u) {
                    up_uses.insert(u);
                }
            }
        }
        Statement::Print { value: None, .. } | Statement::Nop { .. } => {}
        _ => {}
    }
}

fn remap_place(p: &Place, map: &HashMap<LocalId, LocalId>) -> Place {
    Place {
        local: map.get(&p.local).copied().unwrap_or(p.local),
        projections: p
            .projections
            .iter()
            .map(|pr| match pr {
                Projection::Index(idx) => {
                    Projection::Index(map.get(idx).copied().unwrap_or(*idx))
                }
                other => other.clone(),
            })
            .collect(),
    }
}

fn remap_op(op: &Operand, map: &HashMap<LocalId, LocalId>) -> Operand {
    match op {
        Operand::Copy(p) => Operand::Copy(remap_place(p, map)),
        Operand::Move(p) => Operand::Move(remap_place(p, map)),
        Operand::Const(c) => Operand::Const(c.clone()),
        Operand::FuncRef(fid) => Operand::FuncRef(*fid),
    }
}

fn remap_cold_stmt(stmt: &Statement, map: &HashMap<LocalId, LocalId>) -> Statement {
    match stmt {
        Statement::Assign { place, rvalue, span } => {
            let rv = match rvalue {
                Rvalue::Use(op) => Rvalue::Use(remap_op(op, map)),
                Rvalue::BinaryOp { op, lhs, rhs } => Rvalue::BinaryOp {
                    op: *op,
                    lhs: remap_op(lhs, map),
                    rhs: remap_op(rhs, map),
                },
                Rvalue::UnaryOp { op, operand } => Rvalue::UnaryOp {
                    op: *op,
                    operand: remap_op(operand, map),
                },
                Rvalue::Cast { kind, operand } => Rvalue::Cast {
                    kind: *kind,
                    operand: remap_op(operand, map),
                },
                Rvalue::Aggregate { kind, operands } => Rvalue::Aggregate {
                    kind: kind.clone(),
                    operands: operands.iter().map(|o| remap_op(o, map)).collect(),
                },
                other => other.clone(),
            };
            Statement::Assign {
                place: remap_place(place, map),
                rvalue: rv,
                span: *span,
            }
        }
        Statement::WriteGlobal { global, value, span } => Statement::WriteGlobal {
            global: *global,
            value: remap_op(value, map),
            span: *span,
        },
        Statement::Assert { cond, code, span } => Statement::Assert {
            cond: remap_op(cond, map),
            code: *code,
            span: *span,
        },
        Statement::Print { format, value, newline, span } => Statement::Print {
            format: *format,
            value: value.as_ref().map(|v| remap_op(v, map)),
            newline: *newline,
            span: *span,
        },
        other => other.clone(),
    }
}

fn min_cold_stmts(mode: &OptMode, profile_zero: bool) -> usize {
    match mode {
        OptMode::None => usize::MAX,
        OptMode::Size => 1,
        OptMode::Speed => 2,
        OptMode::ProfileGuided(_) => {
            if profile_zero { 1 } else { 3 }
        }
    }
}

pub(crate) fn run(module: &mut Module, mode: &OptMode) -> usize {
    if matches!(mode, OptMode::None) {
        return 0;
    }
    let orig_len = module.functions.len();
    let mut changed_funcs = 0usize;
    let mut outlined_count = 0usize;

    for fi in 0..orig_len {
        let f_name = module.functions[fi].name.clone();
        if f_name.starts_with("__cold_outline_")
            || module.functions[fi].intrinsic.is_some()
            || module.functions[fi].extern_c.is_some()
            || module.functions[fi].gpu_stage.is_some()
            || !module.functions[fi].call_cleanup.is_empty()
            || !module.functions[fi].trap_cleanup.is_empty()
        {
            continue;
        }
        let nblocks = module.functions[fi].blocks.len();
        if nblocks <= 1 {
            continue;
        }
        // Count predecessors per block.
        let mut preds = vec![0usize; nblocks];
        for bb in &module.functions[fi].blocks {
            for succ in bb.terminator.successors() {
                if succ.index() < nblocks {
                    preds[succ.index()] += 1;
                }
            }
        }

        let mut func_changed = false;
        let entry_id = module.functions[fi].entry_block;
        for bi in 0..nblocks {
            let bb_id = module.functions[fi].blocks[bi].id;
            if bb_id == entry_id || preds[bi] == 0 {
                continue;
            }
            let (code, trap_span) = match module.functions[fi].blocks[bi].terminator {
                Terminator::Trap { code, span } => (code, span),
                _ => continue,
            };
            let profile_zero = match mode {
                OptMode::ProfileGuided(p) => {
                    p.func_count(&f_name) > 0 && p.block_count(&f_name, bb_id.0) == 0
                }
                _ => false,
            };
            let min_stmts = min_cold_stmts(mode, profile_zero);
            if module.functions[fi].blocks[bi].stmts.len() < min_stmts {
                continue;
            }
            if !module.functions[fi].blocks[bi]
                .stmts
                .iter()
                .all(|s| is_outlineable_cold_stmt(module, &module.functions[fi], s))
            {
                continue;
            }
            // Collect live-in and local defs.
            let mut defs = BTreeSet::new();
            let mut live_in = BTreeSet::new();
            for s in &module.functions[fi].blocks[bi].stmts {
                stmt_locals(s, &mut defs, &mut live_in);
            }
            if live_in.len() > 6 {
                continue;
            }
            let live_in_vec: Vec<LocalId> = live_in.into_iter().collect();
            if live_in_vec.iter().any(|l| {
                let ty = &module.functions[fi].locals[l.index()].ty;
                ty.is_scoped_borrow()
                    || module.type_needs_drop(ty)
                    || module.is_type_linear(ty)
                    || !module.is_type_copy(ty)
            }) {
                continue;
            }

            let outline_name = format!("__cold_outline_{f_name}_{}", bb_id.0);
            if module.func_by_name(&outline_name).is_some() {
                continue;
            }

            // Build cold helper function with exact same statements and TrapCode.
            let mut helper = Function::new(outline_name, Type::Unit, trap_span);
            helper.is_fast_math = module.functions[fi].is_fast_math;
            helper.needs = module.functions[fi].needs.clone();
            let mut lmap = HashMap::new();
            for &lid in &live_in_vec {
                let decl = &module.functions[fi].locals[lid.index()];
                let pid = helper.add_param(decl.name.clone(), decl.ty.clone(), false, decl.span);
                lmap.insert(lid, pid);
            }
            for &lid in &defs {
                if let std::collections::hash_map::Entry::Vacant(entry) = lmap.entry(lid) {
                    let decl = &module.functions[fi].locals[lid.index()];
                    let nid = LocalId(helper.locals.len() as u32);
                    helper.locals.push(LocalDecl {
                        id: nid,
                        is_temporary: true,
                        name: decl.name.clone(),
                        ty: decl.ty.clone(),
                        mutable: true,
                        span: decl.span,
                    });
                    entry.insert(nid);
                }
            }
            let hb0 = helper.add_block();
            for s in &module.functions[fi].blocks[bi].stmts {
                helper.block_mut(hb0).push(remap_cold_stmt(s, &lmap));
            }
            helper.block_mut(hb0).set_term(Terminator::Trap {
                code,
                span: trap_span,
            });
            let helper_id = module.add_function(helper);

            // Replace cold block body with call to helper followed by Unreachable
            // (helper always traps with `code`!).
            let call_args: Vec<Operand> = live_in_vec.into_iter().map(Operand::copy_local).collect();
            let unreach_bb = module.functions[fi].add_block();
            module.functions[fi].block_mut(unreach_bb).set_term(Terminator::Unreachable {
                span: Span::synthetic(),
            });
            let bb = &mut module.functions[fi].blocks[bi];
            bb.stmts.clear();
            bb.terminator = Terminator::Call {
                callee: Operand::FuncRef(helper_id),
                args: call_args,
                dst: None,
                next: unreach_bb,
                span: trap_span,
            };
            let _ = BlockId(bb_id.0);
            func_changed = true;
            outlined_count += 1;
        }
        if func_changed {
            changed_funcs += 1;
        }
    }
    let _ = outlined_count;
    changed_funcs
}
