//! Forward/reverse block emitters, adjoint statement rules, and local remapping.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    AggregateKind, BinOp, ConstValue, Function, Module, Operand, Place, Projection, Rvalue,
    Statement, Terminator, UnOp,
};
use crate::span::Span;
use crate::types::{BlockId, LocalId, StructId, Type};

use super::super::cfg::NaturalLoop;
use super::super::derivatives::{
    emit_reverse_binop, emit_reverse_cast, emit_reverse_intrinsic, emit_reverse_unop, fzero,
    EmitCtx,
};
use super::super::effects::DiffPlan;
use super::super::types::{emit_accum_into, emit_zero_value, TangentMap};
use super::analysis::{op_is_active, op_ty, place_ty};
use super::borrow::{adj_place, BorrowAdj};
use super::{RevBlockInfo, RevBlockState, SavedBundle, SavedExpr, SavedNeed};

pub(super) fn emit_zero_struct(module: &Module, func: &mut Function, bb: BlockId, sid: StructId, span: Span) -> Operand {
    let fields: Vec<Type> = module.structs[sid.index()].fields.iter().map(|f| f.ty.clone()).collect();
    let ops: Vec<Operand> = fields
        .iter()
        .map(|ty| match ty {
            Type::Bool => Operand::Const(ConstValue::Bool(false)),
            Type::U32 => Operand::Const(ConstValue::U32(0)),
            Type::I32 => Operand::Const(ConstValue::I32(0)),
            Type::U64 => Operand::Const(ConstValue::U64(0)),
            Type::I64 => Operand::Const(ConstValue::I64(0)),
            _ => emit_zero_value(module, func, bb, ty, span),
        })
        .collect();
    let tmp = func.add_local("__ad_zs", Type::Struct(sid), true, span);
    func.blocks[bb.index()].push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(sid), operands: ops },
        span,
    });
    Operand::copy_local(tmp)
}

pub(super) fn topo_sort_subset(func: &Function, subset: &BTreeSet<BlockId>, header: BlockId) -> Vec<BlockId> {
    let mut indeg: BTreeMap<BlockId, usize> = subset.iter().map(|&b| (b, 0)).collect();
    for &b in subset {
        for s in func.blocks[b.index()].terminator.successors() {
            if subset.contains(&s) && s != header {
                *indeg.entry(s).or_insert(0) += 1;
            }
        }
    }
    let mut ready: Vec<BlockId> = indeg.iter().filter(|(_, &d)| d == 0).map(|(&b, _)| b).collect();
    let mut out = Vec::with_capacity(subset.len());
    while let Some(b) = ready.pop() {
        out.push(b);
        for s in func.blocks[b.index()].terminator.successors() {
            if subset.contains(&s) && s != header {
                if let Some(d) = indeg.get_mut(&s) {
                    *d -= 1;
                    if *d == 0 {
                        ready.push(s);
                    }
                }
            }
        }
    }
    for &b in subset {
        if !out.contains(&b) {
            out.push(b);
        }
    }
    out
}

pub(super) fn can_reach(func: &Function, start: BlockId, target: BlockId, stop_set: &BTreeSet<BlockId>) -> bool {
    let mut visited = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(b) = stack.pop() {
        if b == target {
            return true;
        }
        if stop_set.contains(&b) || !visited.insert(b) {
            continue;
        }
        for s in func.blocks[b.index()].terminator.successors() {
            if !visited.contains(&s) {
                stack.push(s);
            }
        }
    }
    false
}

pub(super) fn emit_acyclic_block_stmts(
    module: &Module,
    work: &Function,
    b: BlockId,
    b_needs: Option<&BTreeMap<usize, SavedNeed>>,
    scalar_saved: &BTreeMap<usize, LocalId>,
    map_local: &impl Fn(LocalId) -> LocalId,
    ctx: &mut EmitCtx<'_>,
) {
    let bb = &work.blocks[b.index()];
    for (si, stmt) in bb.stmts.iter().enumerate() {
        if let Some(need) = b_needs.and_then(|m| m.get(&si)) {
            for (slot_id, _, sexpr) in &need.slots {
                if let SavedExpr::Lhs(op) | SavedExpr::Rhs(op) | SavedExpr::Unary(op) = sexpr {
                    if let Some(&lid) = scalar_saved.get(slot_id) {
                        ctx.assign(Place::local(lid), Rvalue::Use(copy_saved_operand(op, map_local)));
                    }
                } else if let SavedExpr::IndexLocal(il) = sexpr {
                    if let Some(&lid) = scalar_saved.get(slot_id) {
                        ctx.assign(Place::local(lid), Rvalue::Use(Operand::copy_local(map_local(*il))));
                    }
                }
            }
        }
        if !matches!(stmt, Statement::Drop { .. }) {
            ctx.push(remap_stmt_basic(module, work, stmt, map_local));
        }
        if let Some(need) = b_needs.and_then(|m| m.get(&si)) {
            for (slot_id, _, sexpr) in &need.slots {
                if let SavedExpr::Result(p) = sexpr {
                    if let Some(&lid) = scalar_saved.get(slot_id) {
                        ctx.assign(Place::local(lid), Rvalue::Use(Operand::Copy(map_place(p, map_local))));
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_acyclic_fwd_block(
    module: &Module,
    work: &Function,
    b: BlockId,
    target_bb: BlockId,
    needs: &BTreeMap<BlockId, BTreeMap<usize, SavedNeed>>,
    scalar_saved: &BTreeMap<usize, LocalId>,
    pred_local: &BTreeMap<BlockId, LocalId>,
    map_local: &impl Fn(LocalId) -> LocalId,
    resolve_succ: &impl Fn(BlockId) -> BlockId,
    out: &mut Function,
) {
    let bb = &work.blocks[b.index()];
    let mut ctx = EmitCtx::new(out, target_bb, bb.terminator.span());
    emit_acyclic_block_stmts(module, work, b, needs.get(&b), scalar_saved, map_local, &mut ctx);
    let cur = ctx.cur_bb;
    let edge = |out: &mut Function, s: BlockId| -> BlockId {
        if let Some(&pl) = pred_local.get(&s) {
            let tr = out.add_block();
            out.blocks[tr.index()].push(Statement::Assign {
                place: Place::local(pl),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(b.0))),
                span: bb.terminator.span(),
            });
            out.blocks[tr.index()].set_term(Terminator::Goto(resolve_succ(s)));
            tr
        } else {
            resolve_succ(s)
        }
    };
    match &bb.terminator {
        Terminator::Goto(t) => {
            let dst = edge(ctx.func, *t);
            ctx.func.blocks[cur.index()].set_term(Terminator::Goto(dst));
        }
        Terminator::Branch { cond, then_block, else_block, span } => {
            let td = edge(ctx.func, *then_block);
            let ed = edge(ctx.func, *else_block);
            ctx.func.blocks[cur.index()].set_term(Terminator::Branch {
                cond: map_operand(cond, map_local),
                then_block: td,
                else_block: ed,
                span: *span,
            });
        }
        Terminator::SwitchInt { discr, targets, otherwise, span } => {
            let ts: Vec<(u64, BlockId)> = targets.iter().map(|(v, s)| (*v, edge(ctx.func, *s))).collect();
            let od = edge(ctx.func, *otherwise);
            ctx.func.blocks[cur.index()].set_term(Terminator::SwitchInt {
                discr: map_operand(discr, map_local),
                targets: ts,
                otherwise: od,
                span: *span,
            });
        }
        Terminator::Call { callee, args, dst, next, span } => {
            let nd = edge(ctx.func, *next);
            ctx.func.blocks[cur.index()].set_term(Terminator::Call {
                callee: map_operand(callee, map_local),
                args: args.iter().map(|a| map_operand(a, map_local)).collect(),
                dst: dst.as_ref().map(|p| map_place(p, map_local)),
                next: nd,
                span: *span,
            });
        }
        Terminator::Trap { code, span } => ctx.func.blocks[cur.index()].set_term(Terminator::Trap { code: *code, span: *span }),
        Terminator::Unreachable { span } => ctx.func.blocks[cur.index()].set_term(Terminator::Unreachable { span: *span }),
        Terminator::Return { .. } => {}
    }
}

// The checkpoint frame is private to the emitter. Group scalar saves at
// the last read site only when each source still has its original value.
// Prior blocks may already have filled other fields in the same frame.
fn coalesce_frame_saves(module: &Module, out: &mut Function, block: BlockId, frame: LocalId) {
    let Type::Struct(id) = out.locals[frame.index()].ty else {
        return;
    };
    let fields = &module.structs[id.index()].fields;
    if fields.len() > 32 || !fields.iter().all(|f| matches!(f.ty, Type::Bool | Type::F32 | Type::F64)) {
        return;
    }
    let stmts = &mut out.blocks[block.index()].stmts;
    let Some(last) = stmts.iter().rposition(|stmt| matches!(stmt,
        Statement::Assign { place, .. } if place.local == frame
    )) else {
        return;
    };
    let mut changed = BTreeSet::new();
    let mut saved = vec![None; fields.len()];
    let mut count = 0;
    for stmt in stmts[..=last].iter().rev() {
        let Statement::Assign { place, rvalue, .. } = stmt else {
            return;
        };
        if place.local != frame {
            if !place.is_plain_local() {
                return;
            }
            changed.insert(place.local);
            continue;
        }
        let ([Projection::Field(field)], Rvalue::Use(value)) = (place.projections.as_slice(), rvalue) else {
            return;
        };
        match value {
            Operand::Const(_) => {}
            Operand::Copy(source) if source.is_plain_local() && !changed.contains(&source.local) => {}
            _ => return,
        }
        if saved[*field as usize].replace(value.clone()).is_some() {
            return;
        }
        count += 1;
    }
    // Avoid rebuilding a large sparse frame for a few small writes.
    if count < 3 || count * 2 < fields.len() {
        return;
    }
    let operands = saved.into_iter().enumerate().map(|(i, op)| {
        op.unwrap_or_else(|| Operand::Copy(Place::local(frame).field(i as u32)))
    }).collect();
    let Statement::Assign { place, rvalue, .. } = &mut stmts[last] else {
        return;
    };
    *place = Place::local(frame);
    *rvalue = Rvalue::Aggregate { kind: AggregateKind::Struct(id), operands };
    stmts.retain(|stmt| !matches!(stmt, Statement::Assign { place, .. } if place.local == frame && !place.is_plain_local()));
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_loop_body_forward(
    module: &Module,
    work: &Function,
    lp: &NaturalLoop,
    topo_body: &[BlockId],
    body_bbs: &BTreeMap<BlockId, BlockId>,
    needs: &BTreeMap<BlockId, BTreeMap<usize, SavedNeed>>,
    took_field: &BTreeMap<BlockId, u32>,
    slot_field: &BTreeMap<usize, u32>,
    iter_frame: LocalId,
    map_local: &impl Fn(LocalId) -> LocalId,
    on_latch: &mut impl FnMut(&mut EmitCtx<'_>, BlockId) -> BlockId,
    on_exit: &impl Fn(&mut EmitCtx<'_>, BlockId, BlockId) -> BlockId,
    out: &mut Function,
) {
    for &b in topo_body {
        let bb = &work.blocks[b.index()];
        let mut ctx = EmitCtx::new(out, body_bbs[&b], bb.terminator.span());
        if let Some(&tf) = took_field.get(&b) {
            ctx.assign(Place::local(iter_frame).field(tf), Rvalue::Use(Operand::Const(ConstValue::Bool(true))));
        }
        let b_needs = needs.get(&b);
        for (si, stmt) in bb.stmts.iter().enumerate() {
            if let Some(need) = b_needs.and_then(|m| m.get(&si)) {
                for (slot_id, _, sexpr) in &need.slots {
                    if let Some(&sf) = slot_field.get(slot_id) {
                        let op = match sexpr {
                            SavedExpr::Lhs(o) | SavedExpr::Rhs(o) | SavedExpr::Unary(o) => copy_saved_operand(o, map_local),
                            SavedExpr::IndexLocal(il) => Operand::copy_local(map_local(*il)),
                            SavedExpr::Result(_) => continue,
                        };
                        ctx.assign(Place::local(iter_frame).field(sf), Rvalue::Use(op));
                    }
                }
            }
            if !matches!(stmt, Statement::Drop { .. }) {
                ctx.push(remap_stmt_basic(module, work, stmt, map_local));
            }
            if let Some(need) = b_needs.and_then(|m| m.get(&si)) {
                for (slot_id, _, sexpr) in &need.slots {
                    if let SavedExpr::Result(p) = sexpr {
                        if let Some(&sf) = slot_field.get(slot_id) {
                            ctx.assign(Place::local(iter_frame).field(sf), Rvalue::Use(Operand::Copy(map_place(p, map_local))));
                        }
                    }
                }
            }
        }
        if let Some(need) = b_needs.and_then(|m| m.get(&bb.stmts.len())) {
            for (slot_id, _, sexpr) in &need.slots {
                if let SavedExpr::Unary(o) = sexpr {
                    if let Some(&sf) = slot_field.get(slot_id) {
                        ctx.assign(Place::local(iter_frame).field(sf), Rvalue::Use(copy_saved_operand(o, map_local)));
                    }
                }
            }
        }
        coalesce_frame_saves(module, ctx.func, ctx.cur_bb, iter_frame);
        let cur = ctx.cur_bb;
        let mut route = |func: &mut Function, s: BlockId| -> BlockId {
            if s == lp.header {
                let tr = func.add_block();
                let mut tc = EmitCtx::new(func, tr, bb.terminator.span());
                let dst = on_latch(&mut tc, b);
                let te = tc.cur_bb;
                tc.func.blocks[te.index()].set_term(Terminator::Goto(dst));
                tr
            } else if lp.body.contains(&s) {
                body_bbs[&s]
            } else {
                let tr = func.add_block();
                let mut tc = EmitCtx::new(func, tr, bb.terminator.span());
                let dst = on_exit(&mut tc, s, b);
                let te = tc.cur_bb;
                tc.func.blocks[te.index()].set_term(Terminator::Goto(dst));
                tr
            }
        };
        match &bb.terminator {
            Terminator::Goto(t) => {
                let d = route(ctx.func, *t);
                ctx.func.blocks[cur.index()].set_term(Terminator::Goto(d));
            }
            Terminator::Branch { cond, then_block, else_block, span } => {
                let td = route(ctx.func, *then_block);
                let ed = route(ctx.func, *else_block);
                ctx.func.blocks[cur.index()].set_term(Terminator::Branch {
                    cond: map_operand(cond, map_local),
                    then_block: td,
                    else_block: ed,
                    span: *span,
                });
            }
            Terminator::SwitchInt { discr, targets, otherwise, span } => {
                let ts: Vec<(u64, BlockId)> = targets.iter().map(|(v, s)| (*v, route(ctx.func, *s))).collect();
                let od = route(ctx.func, *otherwise);
                ctx.func.blocks[cur.index()].set_term(Terminator::SwitchInt {
                    discr: map_operand(discr, map_local),
                    targets: ts,
                    otherwise: od,
                    span: *span,
                });
            }
            Terminator::Call { callee, args, dst, next, span } => {
                let nd = route(ctx.func, *next);
                ctx.func.blocks[cur.index()].set_term(Terminator::Call {
                    callee: map_operand(callee, map_local),
                    args: args.iter().map(|a| map_operand(a, map_local)).collect(),
                    dst: dst.as_ref().map(|p| map_place(p, map_local)),
                    next: nd,
                    span: *span,
                });
            }
            Terminator::Trap { code, span } => ctx.func.blocks[cur.index()].set_term(Terminator::Trap { code: *code, span: *span }),
            Terminator::Unreachable { span } => ctx.func.blocks[cur.index()].set_term(Terminator::Unreachable { span: *span }),
            Terminator::Return { .. } => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_reverse_iter_frame(
    module: &Module,
    work: &Function,
    topo_body: &[BlockId],
    needs: &BTreeMap<BlockId, BTreeMap<usize, SavedNeed>>,
    guards: Option<&BTreeMap<BlockId, u32>>,
    slot_field: &BTreeMap<usize, u32>,
    frame: &Place,
    product: Option<(usize, LocalId)>,
    active_locals: &BTreeSet<LocalId>,
    adj_local: &BTreeMap<LocalId, LocalId>,
    map_local: &impl Fn(LocalId) -> LocalId,
    tmap: &TangentMap,
    rev_info: &RevBlockInfo,
    ctx: &mut EmitCtx<'_>,
) {
    for &b in topo_body.iter().rev() {
        let reverse = |c: &mut EmitCtx<'_>| {
            emit_rev_block_body(
                module,
                work,
                b,
                needs,
                &|sid| match product {
                    Some((slot, value)) if slot == sid => Some(Operand::copy_local(value)),
                    _ => slot_field.get(&sid).map(|&f| Operand::Copy(frame.clone().field(f))),
                },
                active_locals,
                adj_local,
                map_local,
                tmap,
                rev_info,
                c,
            );
        };
        if let Some(fields) = guards {
            let took = Operand::Copy(frame.clone().field(fields[&b]));
            ctx.branch_if(took, reverse, |_| {});
        } else {
            reverse(ctx);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_rev_block_body(
    module: &Module,
    work: &Function,
    b: BlockId,
    needs: &BTreeMap<BlockId, BTreeMap<usize, SavedNeed>>,
    load_saved: &impl Fn(usize) -> Option<Operand>,
    active_locals: &BTreeSet<LocalId>,
    adj_local: &BTreeMap<LocalId, LocalId>,
    map_local: &impl Fn(LocalId) -> LocalId,
    tmap: &TangentMap,
    rev_info: &RevBlockInfo,
    ctx: &mut EmitCtx<'_>,
) {
    let bb = &work.blocks[b.index()];
    let b_needs = needs.get(&b);
    emit_rev_intrinsic_call(module, work, bb, b_needs, load_saved, active_locals, adj_local, None, map_local, tmap, ctx);
    let empty = BTreeSet::new();
    let cur_block_locals = rev_info.block_local_adjs.get(&b).unwrap_or(&empty);
    let mut rstate = RevBlockState {
        info: rev_info,
        bb_stmts: &bb.stmts,
        cur_si: 0,
        cur_block_locals,
        zero_adjs: cur_block_locals.clone(),
        aliases: BTreeMap::new(),
    };
    for (si, stmt) in bb.stmts.iter().enumerate().rev() {
        rstate.cur_si = si;
        let saved = SavedBundle::from_need(b_needs.and_then(|m| m.get(&si)), load_saved);
        emit_reverse_stmt(module, work, stmt, active_locals, adj_local, None, map_local, &saved, tmap, &mut rstate, ctx);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_rev_intrinsic_call(
    module: &Module,
    work: &Function,
    bb: &crate::ir::BasicBlock,
    b_needs: Option<&BTreeMap<usize, SavedNeed>>,
    load_saved: &impl Fn(usize) -> Option<Operand>,
    active_locals: &BTreeSet<LocalId>,
    adj_local: &BTreeMap<LocalId, LocalId>,
    borrow_env: Option<&BTreeMap<LocalId, BorrowAdj>>,
    map_local: &impl Fn(LocalId) -> LocalId,
    tmap: &TangentMap,
    ctx: &mut EmitCtx<'_>,
) {
    let Terminator::Call { callee: Operand::FuncRef(fid), args, dst: Some(dst), span: cspan, .. } =
        &bb.terminator
    else {
        return;
    };
    if !active_locals.contains(&dst.local) || args.is_empty() {
        return;
    }
    let Some(intr) = module.functions.get(fid.index()).and_then(|f| f.intrinsic.clone()) else {
        return;
    };
    let need = b_needs.and_then(|m| m.get(&bb.stmts.len()));
    let saved = SavedBundle::from_need(need, load_saved);
    let x_op = saved.unary.unwrap_or_else(|| map_operand(&args[0], map_local));
    if let Some(dst_adj) = adj_place(module, work, dst, adj_local, borrow_env, map_local, &BTreeMap::new(), ctx, tmap) {
        let dty = place_ty(module, work, dst);
        let g = ctx.assign_new("__ad_gi", dty.clone(), Rvalue::Use(Operand::Copy(dst_adj.clone())));
        let z = fzero(&dty);
        ctx.assign(dst_adj, Rvalue::Use(z));
        if let Some(contrib) = emit_reverse_intrinsic(ctx, &intr, &dty, x_op, Operand::copy_local(g)) {
            if let Operand::Copy(ap) | Operand::Move(ap) = &args[0] {
                if let Some(a_adj) = adj_place(module, work, ap, adj_local, borrow_env, map_local, &BTreeMap::new(), ctx, tmap) {
                    emit_accum_into(module, ctx, a_adj, &dty, contrib, false, *cspan);
                }
            }
        }
    }
}

pub(super) fn dispatch_acyclic_preds(
    ctx: &mut EmitCtx<'_>,
    cur_b: BlockId,
    rpreds: &[BlockId],
    pred_local: &BTreeMap<BlockId, LocalId>,
    rev_map: &BTreeMap<BlockId, BlockId>,
    fallback: BlockId,
    span: Span,
) -> BlockId {
    match rpreds.len() {
        0 => fallback,
        1 => rev_map.get(&rpreds[0]).copied().unwrap_or(fallback),
        _ => {
            let Some(&pl) = pred_local.get(&cur_b) else {
                return rev_map.get(&rpreds[0]).copied().unwrap_or(fallback);
            };
            let tr = ctx.func.add_block();
            let mut targets: Vec<(u64, BlockId)> = rpreds[..rpreds.len() - 1]
                .iter()
                .map(|p| (p.0 as u64, rev_map.get(p).copied().unwrap_or(fallback)))
                .collect();
            targets.sort_by_key(|(v, _)| *v);
            let otherwise = rev_map.get(&rpreds[rpreds.len() - 1]).copied().unwrap_or(fallback);
            ctx.func.blocks[tr.index()].set_term(Terminator::SwitchInt {
                discr: Operand::copy_local(pl),
                targets,
                otherwise,
                span,
            });
            tr
        }
    }
}

fn plain_adj_of(
    op: &Operand,
    active_locals: &BTreeSet<LocalId>,
    adj_local: &BTreeMap<LocalId, LocalId>,
    rstate: &RevBlockState<'_>,
) -> Option<(LocalId, LocalId)> {
    match op {
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() && active_locals.contains(&p.local) => {
            adj_local.get(&p.local).map(|&aid| (p.local, rstate.resolve_adj(aid)))
        }
        _ => None,
    }
}

fn is_add_sub_scalar_vec(op: BinOp, ty: &Type) -> Option<(bool, bool)> {
    let is_vec = matches!(ty, Type::Vec2 | Type::Vec3 | Type::Vec4);
    let is_flt = matches!(ty, Type::F32 | Type::F64);
    if !is_flt && !is_vec {
        return None;
    }
    match (op, is_vec) {
        (BinOp::FAdd, false) | (BinOp::VecAdd, true) => Some((false, is_vec)),
        (BinOp::FSub, false) | (BinOp::VecSub, true) => Some((true, is_vec)),
        _ => None,
    }
}

fn accum_direct_scalar_vec(
    target: LocalId,
    ty: &Type,
    is_vec: bool,
    negate: bool,
    val: Operand,
    rstate: &mut RevBlockState<'_>,
    ctx: &mut EmitCtx<'_>,
) {
    let is_zero = rstate.zero_adjs.remove(&target);
    if is_zero {
        if negate {
            let uop = if is_vec { UnOp::VecNeg } else { UnOp::FNeg };
            ctx.assign(Place::local(target), Rvalue::UnaryOp { op: uop, operand: val });
        } else if let Operand::Copy(p) | Operand::Move(p) = &val {
            if p.is_plain_local() && p.local == target {
                return;
            }
            ctx.assign(Place::local(target), Rvalue::Use(val));
        } else {
            ctx.assign(Place::local(target), Rvalue::Use(val));
        }
    } else {
        let bop = match (is_vec, negate) {
            (false, false) => BinOp::FAdd,
            (false, true) => BinOp::FSub,
            (true, false) => BinOp::VecAdd,
            (true, true) => BinOp::VecSub,
        };
        let _ = ty;
        ctx.assign(
            Place::local(target),
            Rvalue::BinaryOp { op: bop, lhs: Operand::copy_local(target), rhs: val },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn accum_mul_direct(
    target: LocalId,
    ty: &Type,
    is_vec: bool,
    g_op: Operand,
    factor: Operand,
    rstate: &mut RevBlockState<'_>,
    ctx: &mut EmitCtx<'_>,
) {
    let mop = if is_vec { BinOp::VecMul } else { BinOp::FMul };
    let aop = if is_vec { BinOp::VecAdd } else { BinOp::FAdd };
    if rstate.zero_adjs.remove(&target) {
        ctx.assign(Place::local(target), Rvalue::BinaryOp { op: mop, lhs: g_op, rhs: factor });
    } else {
        let prod = ctx.binop(mop, ty.clone(), g_op, factor);
        ctx.assign(
            Place::local(target),
            Rvalue::BinaryOp { op: aop, lhs: Operand::copy_local(target), rhs: Operand::copy_local(prod) },
        );
    }
}

fn place_reads_local(p: &Place, target: LocalId) -> bool {
    p.local == target
        || p.projections.iter().any(|pr| matches!(pr, Projection::Index(idx) if *idx == target))
}

fn rvalue_reads_local(rv: &Rvalue, target: LocalId) -> bool {
    let op_reads = |o: &Operand| matches!(o, Operand::Copy(p) | Operand::Move(p) if place_reads_local(p, target));
    match rv {
        Rvalue::Use(o) | Rvalue::Cast { operand: o, .. } | Rvalue::UnaryOp { operand: o, .. } | Rvalue::HandleParts(o) => op_reads(o),
        Rvalue::BinaryOp { lhs, rhs, .. } => op_reads(lhs) || op_reads(rhs),
        Rvalue::Aggregate { operands, .. } => operands.iter().any(op_reads),
        Rvalue::Borrow { place: p, .. } | Rvalue::Len(p) | Rvalue::EnumTag(p) => place_reads_local(p, target),
        Rvalue::Subslice { place: p, start, end, .. } => place_reads_local(p, target) || op_reads(start) || op_reads(end),
        _ => true,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_reverse_stmt(
    module: &Module,
    work: &Function,
    stmt: &Statement,
    active_locals: &BTreeSet<LocalId>,
    adj_local: &BTreeMap<LocalId, LocalId>,
    borrow_env: Option<&BTreeMap<LocalId, BorrowAdj>>,
    map_local: &impl Fn(LocalId) -> LocalId,
    saved: &SavedBundle,
    tmap: &TangentMap,
    rstate: &mut RevBlockState<'_>,
    ctx: &mut EmitCtx<'_>,
) {
    let span = stmt.span();
    let saved_idx = &saved.indices;

    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            if !active_locals.contains(&place.local) {
                return;
            }
            let p_ty = place_ty(module, work, place);
            if p_ty.is_scoped_borrow() {
                return;
            }
            let g_ty = tmap.value_tangent_type_ro(module, &p_ty).unwrap_or(p_ty.clone());
            let is_scalar_vec = matches!(g_ty, Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4);

            // Fast path for plain scalar/vec locals (zero-tracking, direct accumulation, self-update, alias).
            if place.is_plain_local() && is_scalar_vec {
                if let Some(&raw_dst_adj) = adj_local.get(&place.local) {
                    let (dst_adj, dst_preserve) = rstate.resolve_alias_entry(raw_dst_adj);
                    if rstate.zero_adjs.contains(&dst_adj) {
                        return;
                    }
                    let dst_in_rhs = rvalue_reads_local(rvalue, place.local);
                    let is_vec = matches!(g_ty, Type::Vec2 | Type::Vec3 | Type::Vec4);

                    if let Rvalue::BinaryOp { op, lhs, rhs } = rvalue {
                        let l_ty = op_ty(module, work, lhs);
                        let r_ty = op_ty(module, work, rhs);
                        let l_info = plain_adj_of(lhs, active_locals, adj_local, rstate);
                        let r_info = plain_adj_of(rhs, active_locals, adj_local, rstate);
                        let l_ok = l_info.is_some() || !op_is_active(lhs, active_locals);
                        let r_ok = r_info.is_some() || !op_is_active(rhs, active_locals);

                        if l_ok && r_ok {
                            if let Some((is_sub, _)) = is_add_sub_scalar_vec(*op, &g_ty) {
                                let dst_aliasable = rstate.cur_block_locals.contains(&dst_adj)
                                    && rstate.info.def_counts.get(&place.local).copied().unwrap_or(0) == 1
                                    && !dst_in_rhs;
                                let src_aliasable = |sl: LocalId, sa: LocalId, rstate: &RevBlockState<'_>| {
                                    sl != place.local
                                        && sa != dst_adj
                                        && rstate.zero_adjs.contains(&sa)
                                        && rstate.cur_block_locals.contains(&sa)
                                        && rstate.info.def_counts.get(&sl).copied().unwrap_or(0) == 1
                                        && rstate.info.use_counts.get(&sl).copied().unwrap_or(0) == 1
                                        && !rstate.aliases.values().any(|&(root, _)| root == sa)
                                        && rstate.can_alias_across(sl, place.local)
                                };
                                // Single-def/single-use alias: `y = x + c`, `c + x`, `x - c`, or `y = x + z`.
                                if dst_aliasable && !is_sub {
                                    if let (Some((ll, la)), Some((rl, ra))) = (l_info, r_info) {
                                        if ll != rl && src_aliasable(ll, la, rstate) && src_aliasable(rl, ra, rstate) {
                                            rstate.zero_adjs.remove(&la);
                                            rstate.zero_adjs.remove(&ra);
                                            rstate.aliases.remove(&raw_dst_adj);
                                            rstate.aliases.insert(la, (dst_adj, dst_preserve));
                                            rstate.aliases.insert(ra, (dst_adj, dst_preserve));
                                            return;
                                        }
                                    }
                                }
                                let one_side = match (l_info, r_info) {
                                    (Some((ll, la)), None) => Some((ll, la)),
                                    (None, Some((rl, ra))) if !is_sub => Some((rl, ra)),
                                    _ => None,
                                };
                                if let Some((src_l, src_a)) = one_side {
                                    if dst_aliasable && src_aliasable(src_l, src_a, rstate) {
                                        rstate.zero_adjs.remove(&src_a);
                                        rstate.aliases.remove(&raw_dst_adj);
                                        rstate.aliases.insert(src_a, (dst_adj, dst_preserve));
                                        return;
                                    }
                                }
                                // Self-update: `a = a + b`, `a = b + a`, `a = a - b` (a != b).
                                if let Some((ll, la)) = l_info {
                                    if ll == place.local && r_info.is_none_or(|(rl, _)| rl != place.local) {
                                        if let Some((rl, ra)) = r_info {
                                            if !is_sub && src_aliasable(rl, ra, rstate) {
                                                rstate.zero_adjs.remove(&ra);
                                                rstate.aliases.insert(ra, (dst_adj, true));
                                            } else {
                                                accum_direct_scalar_vec(ra, &r_ty, is_vec, is_sub, Operand::copy_local(dst_adj), rstate, ctx);
                                            }
                                        }
                                        return;
                                    }
                                    if !is_sub && r_info.is_some_and(|(rl, _)| rl == place.local) && ll != place.local {
                                        if src_aliasable(ll, la, rstate) {
                                            rstate.zero_adjs.remove(&la);
                                            rstate.aliases.insert(la, (dst_adj, true));
                                        } else {
                                            accum_direct_scalar_vec(la, &l_ty, is_vec, false, Operand::copy_local(dst_adj), rstate, ctx);
                                        }
                                        return;
                                    }
                                }
                                if let (None, Some((rl, _))) = (l_info, r_info) {
                                    if rl == place.local {
                                        if is_sub {
                                            let uop = if is_vec { UnOp::VecNeg } else { UnOp::FNeg };
                                            ctx.assign(Place::local(dst_adj), Rvalue::UnaryOp { op: uop, operand: Operand::copy_local(dst_adj) });
                                        }
                                        return;
                                    }
                                }
                                // `a = b - a` (a != b).
                                if is_sub {
                                    if let (Some((ll, la)), Some((rl, _))) = (l_info, r_info) {
                                        if rl == place.local && ll != place.local {
                                            accum_direct_scalar_vec(la, &l_ty, is_vec, false, Operand::copy_local(dst_adj), rstate, ctx);
                                            let uop = if is_vec { UnOp::VecNeg } else { UnOp::FNeg };
                                            ctx.assign(Place::local(dst_adj), Rvalue::UnaryOp { op: uop, operand: Operand::copy_local(dst_adj) });
                                            return;
                                        }
                                    }
                                }
                                // Direct `FAdd`/`FSub`/`VecAdd`/`VecSub` without `g` copy or `dst_adj = 0.0`!
                                if !dst_in_rhs {
                                    let g_op = Operand::copy_local(dst_adj);
                                    if let Some((_, la)) = l_info {
                                        accum_direct_scalar_vec(la, &l_ty, is_vec, false, g_op.clone(), rstate, ctx);
                                    }
                                    if let Some((_, ra)) = r_info {
                                        accum_direct_scalar_vec(ra, &r_ty, is_vec, is_sub, g_op, rstate, ctx);
                                    }
                                    rstate.finish_dst(module, ctx, raw_dst_adj, dst_adj, &g_ty, span);
                                    return;
                                }
                            }

                            // Direct `FMul` / `VecMul` fast path (incl. `x * x` exact `t + t`).
                            if !dst_in_rhs && matches!((op, is_vec), (BinOp::FMul, false) | (BinOp::VecMul, true)) {
                                let lv = saved.lhs.clone().unwrap_or_else(|| map_operand(lhs, map_local));
                                let rv = saved.rhs.clone().unwrap_or_else(|| map_operand(rhs, map_local));
                                let g_op = Operand::copy_local(dst_adj);
                                if let (Some((ll, la)), Some((rl, _))) = (l_info, r_info) {
                                    if ll == rl && !is_vec {
                                        // `x * x` -> exact IEEE-754 `(g * x) + (g * x)`.
                                        if rstate.zero_adjs.remove(&la) {
                                            ctx.assign(Place::local(la), Rvalue::BinaryOp { op: BinOp::FMul, lhs: g_op, rhs: lv });
                                            ctx.assign(Place::local(la), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(la), rhs: Operand::copy_local(la) });
                                        } else {
                                            let t = ctx.binop(BinOp::FMul, g_ty.clone(), g_op, lv);
                                            ctx.assign(Place::local(t), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(t) });
                                            ctx.assign(Place::local(la), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(la), rhs: Operand::copy_local(t) });
                                        }
                                        rstate.finish_dst(module, ctx, raw_dst_adj, dst_adj, &g_ty, span);
                                        return;
                                    }
                                }
                                if let Some((_, la)) = l_info {
                                    accum_mul_direct(la, &l_ty, is_vec, g_op.clone(), rv, rstate, ctx);
                                }
                                if let Some((_, ra)) = r_info {
                                    accum_mul_direct(ra, &r_ty, is_vec, g_op, lv, rstate, ctx);
                                }
                                rstate.finish_dst(module, ctx, raw_dst_adj, dst_adj, &g_ty, span);
                                return;
                            }
                        }
                    }

                    // Direct `Use(plain_local)` or `UnaryOp(FNeg/VecNeg, plain_local)` when not self-referencing.
                    if !dst_in_rhs {
                        if let Rvalue::Use(op) = rvalue {
                            if let Some((_, sa)) = plain_adj_of(op, active_locals, adj_local, rstate) {
                                accum_direct_scalar_vec(sa, &g_ty, is_vec, false, Operand::copy_local(dst_adj), rstate, ctx);
                                rstate.finish_dst(module, ctx, raw_dst_adj, dst_adj, &g_ty, span);
                                return;
                            }
                        } else if let Rvalue::UnaryOp { op, operand } = rvalue {
                            if matches!((op, is_vec), (UnOp::FNeg, false) | (UnOp::VecNeg, true)) {
                                if let Some((_, sa)) = plain_adj_of(operand, active_locals, adj_local, rstate) {
                                    accum_direct_scalar_vec(sa, &g_ty, is_vec, true, Operand::copy_local(dst_adj), rstate, ctx);
                                    rstate.finish_dst(module, ctx, raw_dst_adj, dst_adj, &g_ty, span);
                                    return;
                                }
                            }
                        }
                    }
                }
            }

            let Some(mut dst_adj) = adj_place(module, work, place, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) else {
                return;
            };
            let raw_dst_adj = dst_adj.local;
            if place.is_plain_local() {
                dst_adj.local = rstate.resolve_adj(raw_dst_adj);
            }
            let dst_in_rhs = place.is_plain_local() && rvalue_reads_local(rvalue, place.local);
            let can_borrow_g = place.is_plain_local() && is_scalar_vec && !dst_in_rhs;

            // Read incoming cotangent (or borrow `dst_adj` directly) and clear/defer zeroing.
            let g_op = if can_borrow_g {
                Operand::copy_local(dst_adj.local)
            } else {
                let g = ctx.assign_new("__ad_g", g_ty.clone(), Rvalue::Use(Operand::Copy(dst_adj.clone())));
                if place.is_plain_local() {
                    rstate.finish_dst(module, ctx, raw_dst_adj, dst_adj.local, &g_ty, span);
                } else {
                    let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &g_ty, span);
                    ctx.assign(dst_adj.clone(), Rvalue::Use(z));
                }
                Operand::copy_local(g)
            };

            let accum_place = |module: &Module,
                               ctx: &mut EmitCtx<'_>,
                               rstate: &mut RevBlockState<'_>,
                               mut a_adj: Place,
                               is_plain: bool,
                               ty: &Type,
                               delta: Operand,
                               sp: Span| {
                let is_zero = if is_plain {
                    a_adj.local = rstate.resolve_adj(a_adj.local);
                    rstate.zero_adjs.remove(&a_adj.local)
                } else {
                    false
                };
                emit_accum_into(module, ctx, a_adj, ty, delta, is_zero, sp);
            };

            match rvalue {
                Rvalue::Use(Operand::Copy(ap) | Operand::Move(ap)) if active_locals.contains(&ap.local) => {
                    if let Some(a_adj) = adj_place(module, work, ap, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) {
                        accum_place(module, ctx, rstate, a_adj, ap.is_plain_local(), &g_ty, g_op, span);
                    }
                }
                Rvalue::BinaryOp { op, lhs, rhs } => {
                    let l_ty = op_ty(module, work, lhs);
                    let r_ty = op_ty(module, work, rhs);
                    let l_act = op_is_active(lhs, active_locals);
                    let r_act = op_is_active(rhs, active_locals);
                    let lv = saved.lhs.clone().unwrap_or_else(|| map_operand(lhs, map_local));
                    let rv = saved.rhs.clone().unwrap_or_else(|| map_operand(rhs, map_local));
                    let yv = saved.result.clone().unwrap_or_else(|| Operand::Copy(map_place(place, map_local)));
                    let (da, db) = emit_reverse_binop(ctx, *op, &p_ty, &l_ty, &r_ty, lv, rv, yv, g_op, l_act, r_act);
                    if let (Some(delta), Operand::Copy(lp) | Operand::Move(lp)) = (da, lhs) {
                        if let Some(a_adj) = adj_place(module, work, lp, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) {
                            accum_place(module, ctx, rstate, a_adj, lp.is_plain_local(), &l_ty, delta, span);
                        }
                    }
                    if let (Some(delta), Operand::Copy(rp) | Operand::Move(rp)) = (db, rhs) {
                        if let Some(b_adj) = adj_place(module, work, rp, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) {
                            accum_place(module, ctx, rstate, b_adj, rp.is_plain_local(), &r_ty, delta, span);
                        }
                    }
                }
                Rvalue::UnaryOp { op, operand } => {
                    if op_is_active(operand, active_locals) {
                        let in_ty = op_ty(module, work, operand);
                        let xv = saved.unary.clone().unwrap_or_else(|| map_operand(operand, map_local));
                        let yv = saved.result.clone().unwrap_or_else(|| Operand::Copy(map_place(place, map_local)));
                        if let Some(delta) = emit_reverse_unop(ctx, *op, &p_ty, &in_ty, xv, yv, g_op) {
                            if let Operand::Copy(ap) | Operand::Move(ap) = operand {
                                if let Some(a_adj) = adj_place(module, work, ap, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) {
                                    accum_place(module, ctx, rstate, a_adj, ap.is_plain_local(), &in_ty, delta, span);
                                }
                            }
                        }
                    }
                }
                Rvalue::Cast { kind, operand } => {
                    if op_is_active(operand, active_locals) {
                        if let Some(delta) = emit_reverse_cast(ctx, *kind, g_op) {
                            let in_ty = op_ty(module, work, operand);
                            if let Operand::Copy(ap) | Operand::Move(ap) = operand {
                                if let Some(a_adj) = adj_place(module, work, ap, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) {
                                    accum_place(module, ctx, rstate, a_adj, ap.is_plain_local(), &in_ty, delta, span);
                                }
                            }
                        }
                    }
                }
                Rvalue::Aggregate { kind, operands } => {
                    let g_local = match &g_op {
                        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => p.local,
                        _ => ctx.ensure_local(g_op, &g_ty),
                    };
                    match kind {
                        AggregateKind::Struct(sid) => {
                            if let Some(layout) = tmap.struct_layout(*sid) {
                                for (i, op) in operands.iter().enumerate() {
                                    if let Some(tidx) = layout.field_map[i] {
                                        if let Operand::Copy(ap) | Operand::Move(ap) = op {
                                            if active_locals.contains(&ap.local) {
                                                if let Some(a_adj) = adj_place(module, work, ap, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) {
                                                    let ft = &layout.tangent_fields[tidx as usize];
                                                    accum_place(module, ctx, rstate, a_adj, ap.is_plain_local(), ft, Operand::Copy(Place::local(g_local).field(tidx)), span);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        AggregateKind::Tuple => {
                            let elems: Vec<Type> = operands.iter().map(|o| op_ty(module, work, o)).collect();
                            let (fm, cnt) = tmap.tuple_field_map(module, &elems);
                            for (i, op) in operands.iter().enumerate() {
                                if let Some(tidx) = fm[i] {
                                    if let Operand::Copy(ap) | Operand::Move(ap) = op {
                                        if active_locals.contains(&ap.local) {
                                            if let Some(a_adj) = adj_place(module, work, ap, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) {
                                                let elem_g = if cnt == 1 {
                                                    Operand::copy_local(g_local)
                                                } else {
                                                    Operand::Copy(Place::local(g_local).field(tidx))
                                                };
                                                let dt = tmap.value_tangent_type_ro(module, &elems[i]).unwrap_or(elems[i].clone());
                                                accum_place(module, ctx, rstate, a_adj, ap.is_plain_local(), &dt, elem_g, span);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        AggregateKind::Array(elem_ty) => {
                            let dt = tmap.value_tangent_type_ro(module, elem_ty).unwrap_or(elem_ty.clone());
                            for (i, op) in operands.iter().enumerate() {
                                if let Operand::Copy(ap) | Operand::Move(ap) = op {
                                    if active_locals.contains(&ap.local) {
                                        if let Some(a_adj) = adj_place(module, work, ap, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) {
                                            let idx_l = ctx.assign_new("__ad_ai", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(i as u32))));
                                            accum_place(module, ctx, rstate, a_adj, ap.is_plain_local(), &dt, Operand::Copy(Place::local(g_local).index(idx_l)), span);
                                        }
                                    }
                                }
                            }
                        }
                        AggregateKind::Vec2 | AggregateKind::Vec3 | AggregateKind::Vec4 | AggregateKind::Mat4 => {
                            let is_mat = matches!(kind, AggregateKind::Mat4);
                            for (i, op) in operands.iter().enumerate() {
                                if let Operand::Copy(ap) | Operand::Move(ap) = op {
                                    if active_locals.contains(&ap.local) {
                                        if let Some(a_adj) = adj_place(module, work, ap, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) {
                                            let elem_g = if is_mat {
                                                let idx_l = ctx.assign_new("__ad_mi", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(i as u32))));
                                                Operand::Copy(Place::local(g_local).index(idx_l))
                                            } else {
                                                Operand::Copy(Place::local(g_local).field(i as u32))
                                            };
                                            accum_place(module, ctx, rstate, a_adj, ap.is_plain_local(), &Type::F32, elem_g, span);
                                        }
                                    }
                                }
                            }
                        }
                        AggregateKind::Enum { enum_id, variant } => {
                            if let Some(layout) = tmap.enum_layout(*enum_id) {
                                let fmap = &layout.variant_field_maps[*variant as usize];
                                let ftypes = &layout.variant_fields[*variant as usize];
                                let mut pending: Vec<(Place, bool, Type, u32)> = Vec::new();
                                for (i, op) in operands.iter().enumerate() {
                                    if let Some(tidx) = fmap[i] {
                                        if let Operand::Copy(ap) | Operand::Move(ap) = op {
                                            if active_locals.contains(&ap.local) {
                                                if let Some(a_adj) = adj_place(module, work, ap, adj_local, borrow_env, map_local, saved_idx, ctx, tmap) {
                                                    pending.push((a_adj, ap.is_plain_local(), ftypes[tidx as usize].clone(), tidx));
                                                }
                                            }
                                        }
                                    }
                                }
                                if !pending.is_empty() {
                                    let tag = ctx.assign_new("__ad_etag", Type::U32, Rvalue::EnumTag(Place::local(g_local)));
                                    let ok = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(tag), Operand::Const(ConstValue::U32(*variant)));
                                    let zero_flags: Vec<bool> = pending
                                        .iter()
                                        .map(|(a, is_plain, _, _)| {
                                            if *is_plain {
                                                let resolved = rstate.resolve_adj(a.local);
                                                rstate.zero_adjs.remove(&resolved)
                                            } else {
                                                false
                                            }
                                        })
                                        .collect();
                                    ctx.branch_if(
                                        Operand::copy_local(ok),
                                        |tc| {
                                            for ((mut a_adj, is_plain, ft, tidx), is_zero) in pending.iter().cloned().zip(zero_flags.iter().copied()) {
                                                if is_plain {
                                                    a_adj.local = rstate.resolve_adj(a_adj.local);
                                                }
                                                let elem_g = Operand::Copy(Place::local(g_local).downcast(*variant).field(tidx));
                                                emit_accum_into(module, tc, a_adj, &ft, elem_g, is_zero, span);
                                            }
                                        },
                                        |ec| {
                                            for ((mut a_adj, is_plain, ft, _), is_zero) in pending.iter().cloned().zip(zero_flags.iter().copied()) {
                                                if is_zero {
                                                    if is_plain {
                                                        a_adj.local = rstate.resolve_adj(a_adj.local);
                                                    }
                                                    let z = emit_zero_value(module, ec.func, ec.cur_bb, &ft, span);
                                                    ec.assign(a_adj, Rvalue::Use(z));
                                                }
                                            }
                                        },
                                    );
                                }
                            }
                        }
                    }
                }
                _ => {}
            }

            if can_borrow_g {
                rstate.finish_dst(module, ctx, raw_dst_adj, dst_adj.local, &g_ty, span);
            }
        }
        Statement::Swap { a, b, .. } => {
            let da = adj_place(module, work, a, adj_local, borrow_env, map_local, saved_idx, ctx, tmap);
            let db = adj_place(module, work, b, adj_local, borrow_env, map_local, saved_idx, ctx, tmap);
            if let (Some(mut pa), Some(mut pb)) = (da, db) {
                if a.is_plain_local() {
                    pa.local = rstate.resolve_adj(pa.local);
                    rstate.zero_adjs.remove(&pa.local);
                }
                if b.is_plain_local() {
                    pb.local = rstate.resolve_adj(pb.local);
                    rstate.zero_adjs.remove(&pb.local);
                }
                ctx.push(Statement::Swap { a: pa, b: pb, span });
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_pack_return(
    _module: &Module,
    work: &Function,
    plan: &DiffPlan,
    ret_local: LocalId,
    adj_local: &BTreeMap<LocalId, LocalId>,
    map_local: &impl Fn(LocalId) -> LocalId,
    grad_tys: &[Type],
    ctx: &mut EmitCtx<'_>,
) -> LocalId {
    let grad_op = match plan.active_value_params.len() {
        0 => Operand::Const(ConstValue::Unit),
        1 => {
            let pidx = plan.active_value_params[0];
            adj_local
                .get(&LocalId(pidx as u32))
                .copied()
                .map(Operand::copy_local)
                .unwrap_or_else(|| Operand::Const(ConstValue::Unit))
        }
        _ => {
            let ops: Vec<Operand> = plan
                .active_value_params
                .iter()
                .filter_map(|&pidx| adj_local.get(&LocalId(pidx as u32)).copied().map(Operand::copy_local))
                .collect();
            let tup = ctx.assign_new(
                "__ad_grads",
                Type::Tuple(grad_tys.to_vec()),
                Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: ops },
            );
            Operand::copy_local(tup)
        }
    };
    let grad_ty = match grad_tys.len() {
        0 => Type::Unit,
        1 => grad_tys[0].clone(),
        _ => Type::Tuple(grad_tys.to_vec()),
    };
    ctx.assign_new(
        "__ad_ret",
        Type::Tuple(vec![work.ret_ty.clone(), grad_ty]),
        Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::copy_local(map_local(ret_local)), grad_op],
        },
    )
}

pub(super) fn map_place(p: &Place, map_local: &impl Fn(LocalId) -> LocalId) -> Place {
    Place {
        local: map_local(p.local),
        projections: p
            .projections
            .iter()
            .map(|pr| match pr {
                Projection::Index(idx) => Projection::Index(map_local(*idx)),
                other => other.clone(),
            })
            .collect(),
    }
}

pub(super) fn copy_saved_operand(op: &Operand, map_local: &impl Fn(LocalId) -> LocalId) -> Operand {
    match op {
        Operand::Copy(p) | Operand::Move(p) => Operand::Copy(map_place(p, map_local)),
        other => other.clone(),
    }
}

pub(super) fn map_operand(op: &Operand, map_local: &impl Fn(LocalId) -> LocalId) -> Operand {
    match op {
        Operand::Copy(p) => Operand::Copy(map_place(p, map_local)),
        Operand::Move(p) => Operand::Move(map_place(p, map_local)),
        other => other.clone(),
    }
}

fn map_primal_operand(
    module: &Module,
    work: &Function,
    op: &Operand,
    map_local: &impl Fn(LocalId) -> LocalId,
) -> Operand {
    match op {
        Operand::Move(p) if module.is_type_copy(&place_ty(module, work, p)) => {
            Operand::Copy(map_place(p, map_local))
        }
        other => map_operand(other, map_local),
    }
}

pub(super) fn remap_stmt_basic(
    module: &Module,
    work: &Function,
    stmt: &Statement,
    map_local: &impl Fn(LocalId) -> LocalId,
) -> Statement {
    let op_map = |op: &Operand| map_primal_operand(module, work, op, map_local);
    match stmt {
        Statement::Assign { place, rvalue, span } => Statement::Assign {
            place: map_place(place, map_local),
            rvalue: match rvalue {
                Rvalue::Use(op) => Rvalue::Use(op_map(op)),
                Rvalue::Borrow { mutable, place: p } => Rvalue::Borrow { mutable: *mutable, place: map_place(p, map_local) },
                Rvalue::BinaryOp { op, lhs, rhs } => Rvalue::BinaryOp { op: *op, lhs: op_map(lhs), rhs: op_map(rhs) },
                Rvalue::UnaryOp { op, operand } => Rvalue::UnaryOp { op: *op, operand: op_map(operand) },
                Rvalue::Cast { kind, operand } => Rvalue::Cast { kind: *kind, operand: op_map(operand) },
                Rvalue::Aggregate { kind, operands } => Rvalue::Aggregate {
                    kind: kind.clone(),
                    operands: operands.iter().map(op_map).collect(),
                },
                Rvalue::EnumTag(p) => Rvalue::EnumTag(map_place(p, map_local)),
                Rvalue::HandleParts(op) => Rvalue::HandleParts(op_map(op)),
                Rvalue::Subslice { place: p, start, end, mutable } => Rvalue::Subslice {
                    place: map_place(p, map_local),
                    start: op_map(start),
                    end: op_map(end),
                    mutable: *mutable,
                },
                Rvalue::SliceOffset { base, sub } => Rvalue::SliceOffset { base: map_place(base, map_local), sub: map_place(sub, map_local) },
                Rvalue::Len(p) => Rvalue::Len(map_place(p, map_local)),
                Rvalue::TableLen { table } => Rvalue::TableLen { table: map_place(table, map_local) },
                Rvalue::BufferCapacity { table } => Rvalue::BufferCapacity { table: map_place(table, map_local) },
                Rvalue::TableMetric { table, metric } => Rvalue::TableMetric { metric: *metric, table: map_place(table, map_local) },
                Rvalue::BufferView { table, mutable } => Rvalue::BufferView { table: map_place(table, map_local), mutable: *mutable },
                Rvalue::FreezeBuffer { table } => Rvalue::FreezeBuffer { table: map_place(table, map_local) },
                Rvalue::TableContains { table, handle } => Rvalue::TableContains { table: map_place(table, map_local), handle: op_map(handle) },
                Rvalue::TableGet { table, handle } => Rvalue::TableGet { table: map_place(table, map_local), handle: op_map(handle) },
                Rvalue::TableGetAt { table, dense_index } => Rvalue::TableGetAt { table: map_place(table, map_local), dense_index: op_map(dense_index) },
                Rvalue::TableHandleAt { table, dense_index } => Rvalue::TableHandleAt { table: map_place(table, map_local), dense_index: op_map(dense_index) },
                Rvalue::ColumnsLen { columns } => Rvalue::ColumnsLen { columns: map_place(columns, map_local) },
                Rvalue::ColumnsCap { columns } => Rvalue::ColumnsCap { columns: map_place(columns, map_local) },
                Rvalue::ColumnsGetAt { columns, index } => Rvalue::ColumnsGetAt { columns: map_place(columns, map_local), index: op_map(index) },
                Rvalue::ColumnsProject { columns, fields, mutable } => Rvalue::ColumnsProject { columns: map_place(columns, map_local), fields: fields.clone(), mutable: *mutable },
                Rvalue::ColumnsViewLen { view } => Rvalue::ColumnsViewLen { view: map_place(view, map_local) },
                Rvalue::ColumnsViewField { view, field_pos } => Rvalue::ColumnsViewField { view: map_place(view, map_local), field_pos: *field_pos },
                other => other.clone(),
            },
            span: *span,
        },
        Statement::Swap { a, b, span } => Statement::Swap { a: map_place(a, map_local), b: map_place(b, map_local), span: *span },
        Statement::Assert { cond, code, span } => Statement::Assert { cond: op_map(cond), code: *code, span: *span },
        Statement::StorageLive { local, span } => Statement::StorageLive { local: map_local(*local), span: *span },
        Statement::StorageDead { local, span } => Statement::StorageDead { local: map_local(*local), span: *span },
        other => other.clone(),
    }
}
