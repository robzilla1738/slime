//! Unified recursive bounded-memory reverse-mode emission for sequential multi-loop,
//! branched, and arbitrarily nested loops (plus immutable `ColumnsView` and non-escaping
//! single-block local `Borrow` aliases), strictly within [`MemoryBudget::Bytes`].

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    AggregateKind, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Statement,
    Terminator, UnOp,
};
use crate::span::Span;
use crate::types::{BlockId, LocalId, StructId, Type};

use super::super::budget::{plan_multi_loop_budget, tape_bytes, LoopStrategy};
use super::super::cfg::{
    is_structured_loop, loop_entry_live_locals, record_stmt_defs, record_term_defs, CfgInfo,
    NaturalLoop,
};
use super::super::derivatives::EmitCtx;
use super::super::effects::DiffPlan;
use super::super::types::{emit_zero_value, scalar_one, TangentMap};
use super::super::{AutodiffError, AutodiffOptions, AutodiffReport, AutodiffStats, MemoryBudget};
use super::analysis::{
    analyze_rev_block_info, collect_indirectly_mutated_locals, collect_saved_needs,
    record_stmt_reads, record_term_reads,
};
use super::checkpoint_borrow::{collect_borrow_ctx, emit_rev_block, BlockBorrowCtx};
use super::emit::{
    copy_saved_operand, emit_pack_return, emit_zero_struct, map_operand, map_place,
    remap_stmt_basic,
};
use super::{
    add_frame_struct, build_return_type, setup_reverse_params_and_adjoints, RevBlockInfo, RevSetup,
    SavedExpr, SavedNeed,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ScopeNode {
    Block(BlockId),
    Loop(usize),
}

pub(super) struct LoopPlan {
    lp: NaturalLoop,
    children: Vec<usize>,
    topo_nodes: Vec<ScopeNode>,
    live_state: Vec<LocalId>,
    cp_sid: StructId,
    iter_sid: StructId,
    took_block_field: BTreeMap<BlockId, u32>,
    took_child_field: BTreeMap<usize, u32>,
    child_snap_field: BTreeMap<usize, u32>,
    slot_field: BTreeMap<usize, u32>,
    checkpoint_slots: usize,
    window_iters: usize,
    cp_buf: LocalId,
    win_buf: LocalId,
    iter_frame: LocalId,
    exit_frame: LocalId,
    entry_snap: Option<LocalId>,
    cp_len: LocalId,
    cp_stride: LocalId,
    cur_iter: LocalId,
    total_iters: LocalId,
    win_start: LocalId,
    win_end: LocalId,
    rev_iter: LocalId,
    replay_iter: LocalId,
    seg_start: LocalId,
}

pub(super) struct MultiCtx<'a> {
    pub(super) module: &'a Module,
    pub(super) work: &'a Function,
    pub(super) needs: &'a BTreeMap<BlockId, BTreeMap<usize, SavedNeed>>,
    pub(super) active_locals: &'a BTreeSet<LocalId>,
    pub(super) adj_local: &'a BTreeMap<LocalId, LocalId>,
    pub(super) borrow: &'a BlockBorrowCtx,
    pub(super) rev_info: &'a RevBlockInfo,
    pub(super) tmap: &'a TangentMap,
    pub(super) local_offset: u32,
    pub(super) saved_ret: LocalId,
    pub(super) ret_local: LocalId,
    pub(super) exit_bb: BlockId,
    pub(super) seed_param: Option<LocalId>,
    pub(super) loops: &'a [LoopPlan],
    pub(super) span: Span,
}

impl<'a> MultiCtx<'a> {
    pub(super) fn map_local(&self, l: LocalId) -> LocalId {
        if l.index() < self.work.param_count {
            l
        } else {
            LocalId(l.0 + self.local_offset)
        }
    }
}

fn topo_sort_scope(
    work: &Function,
    cfg: &CfgInfo,
    own_blocks: &BTreeSet<BlockId>,
    child_loops: &[usize],
    loop_header_to_idx: &BTreeMap<BlockId, usize>,
    self_header: Option<BlockId>,
) -> Option<Vec<ScopeNode>> {
    let mut nodes: Vec<ScopeNode> = own_blocks.iter().copied().map(ScopeNode::Block).collect();
    for &ci in child_loops {
        nodes.push(ScopeNode::Loop(ci));
    }
    let node_set: BTreeSet<ScopeNode> = nodes.iter().copied().collect();
    let mut indeg: BTreeMap<ScopeNode, usize> = nodes.iter().map(|&n| (n, 0)).collect();
    let mut succs: BTreeMap<ScopeNode, Vec<ScopeNode>> = nodes.iter().map(|&n| (n, Vec::new())).collect();

    let node_of = |b: BlockId| -> Option<ScopeNode> {
        if own_blocks.contains(&b) {
            Some(ScopeNode::Block(b))
        } else if let Some(&ci) = loop_header_to_idx.get(&b) {
            child_loops.contains(&ci).then_some(ScopeNode::Loop(ci))
        } else {
            None
        }
    };

    for &b in own_blocks {
        let u = ScopeNode::Block(b);
        for s in work.blocks[b.index()].terminator.successors() {
            if Some(s) == self_header || s.index() >= work.blocks.len() || !cfg.reachable[s.index()] {
                continue;
            }
            if let Some(v) = node_of(s) {
                if u != v && node_set.contains(&v) && !succs[&u].contains(&v) {
                    succs.get_mut(&u).expect("u").push(v);
                    *indeg.get_mut(&v).expect("v") += 1;
                }
            }
        }
    }
    for &ci in child_loops {
        let u = ScopeNode::Loop(ci);
        for &eb in &cfg.loops[ci].exits {
            for s in work.blocks[eb.index()].terminator.successors() {
                if cfg.loops[ci].body.contains(&s)
                    || Some(s) == self_header
                    || s.index() >= work.blocks.len()
                    || !cfg.reachable[s.index()]
                {
                    continue;
                }
                if let Some(v) = node_of(s) {
                    if u != v && node_set.contains(&v) && !succs[&u].contains(&v) {
                        succs.get_mut(&u).expect("u").push(v);
                        *indeg.get_mut(&v).expect("v") += 1;
                    }
                }
            }
        }
    }

    let mut ready: Vec<ScopeNode> = nodes.iter().copied().filter(|n| indeg[n] == 0).collect();
    let mut order = Vec::with_capacity(nodes.len());
    while let Some(u) = ready.pop() {
        order.push(u);
        for &v in &succs[&u] {
            let e = indeg.get_mut(&v).expect("v");
            *e -= 1;
            if *e == 0 {
                ready.push(v);
            }
        }
    }
    (order.len() == nodes.len()).then_some(order)
}

fn emit_block_saves_before(
    mctx: &MultiCtx<'_>,
    b: BlockId,
    si: usize,
    write_slot: &impl Fn(&mut EmitCtx<'_>, usize, Operand),
    ctx: &mut EmitCtx<'_>,
) {
    let map_local = |l: LocalId| mctx.map_local(l);
    if let Some(need) = mctx.needs.get(&b).and_then(|m| m.get(&si)) {
        for (slot_id, _, sexpr) in &need.slots {
            let op = match sexpr {
                SavedExpr::Lhs(o) | SavedExpr::Rhs(o) | SavedExpr::Unary(o) => {
                    copy_saved_operand(o, &map_local)
                }
                SavedExpr::IndexLocal(il) => Operand::copy_local(map_local(*il)),
                SavedExpr::Result(_) => continue,
            };
            write_slot(ctx, *slot_id, op);
        }
    }
}

fn emit_block_saves_after(
    mctx: &MultiCtx<'_>,
    b: BlockId,
    si: usize,
    write_slot: &impl Fn(&mut EmitCtx<'_>, usize, Operand),
    ctx: &mut EmitCtx<'_>,
) {
    let map_local = |l: LocalId| mctx.map_local(l);
    if let Some(need) = mctx.needs.get(&b).and_then(|m| m.get(&si)) {
        for (slot_id, _, sexpr) in &need.slots {
            if let SavedExpr::Result(p) = sexpr {
                write_slot(ctx, *slot_id, Operand::Copy(map_place(p, &map_local)));
            }
        }
    }
}

fn emit_block_stmts_fwd(
    mctx: &MultiCtx<'_>,
    b: BlockId,
    write_slot: &impl Fn(&mut EmitCtx<'_>, usize, Operand),
    ctx: &mut EmitCtx<'_>,
) {
    let bb = &mctx.work.blocks[b.index()];
    let map_local = |l: LocalId| mctx.map_local(l);
    for (si, stmt) in bb.stmts.iter().enumerate() {
        emit_block_saves_before(mctx, b, si, write_slot, ctx);
        if !matches!(stmt, Statement::Drop { .. }) {
            ctx.push(remap_stmt_basic(mctx.module, mctx.work, stmt, &map_local));
        }
        emit_block_saves_after(mctx, b, si, write_slot, ctx);
    }
    if let Some(need) = mctx.needs.get(&b).and_then(|m| m.get(&bb.stmts.len())) {
        for (slot_id, _, sexpr) in &need.slots {
            if let SavedExpr::Unary(o) = sexpr {
                write_slot(ctx, *slot_id, copy_saved_operand(o, &map_local));
            }
        }
    }
}

fn snapshot_live_state(mctx: &MultiCtx<'_>, lp: &LoopPlan, dst_place: Place, ctx: &mut EmitCtx<'_>) {
    let mut ops = vec![Operand::Const(ConstValue::U32(0))];
    for &ll in &lp.live_state {
        ops.push(Operand::copy_local(mctx.map_local(ll)));
    }
    let snap = ctx.assign_new(
        "__ad_snap",
        Type::Struct(lp.cp_sid),
        Rvalue::Aggregate { kind: AggregateKind::Struct(lp.cp_sid), operands: ops },
    );
    ctx.assign(dst_place, Rvalue::Use(Operand::copy_local(snap)));
}

fn restore_live_state(mctx: &MultiCtx<'_>, lp: &LoopPlan, src_place: Place, ctx: &mut EmitCtx<'_>) {
    let snap = ctx.assign_new("__ad_rs", Type::Struct(lp.cp_sid), Rvalue::Use(Operand::Copy(src_place)));
    for (fi, &ll) in lp.live_state.iter().enumerate() {
        ctx.assign(
            Place::local(mctx.map_local(ll)),
            Rvalue::Use(Operand::Copy(Place::local(snap).field((fi + 1) as u32))),
        );
    }
}

/// Emits a primal-only loop run (zero frame writes) for `loop_idx`, exiting each edge
/// `target` via `on_exit(func, target)`.
fn emit_loop_primal(
    mctx: &MultiCtx<'_>,
    loop_idx: usize,
    on_exit: &dyn Fn(&mut Function, BlockId) -> BlockId,
    out: &mut Function,
) -> BlockId {
    let lp = &mctx.loops[loop_idx];
    let header_bb = out.add_block();
    let mut block_bbs: BTreeMap<BlockId, BlockId> = BTreeMap::new();
    let mut child_entries: BTreeMap<usize, BlockId> = BTreeMap::new();
    for &n in &lp.topo_nodes {
        match n {
            ScopeNode::Block(b) => {
                let bb = if b == lp.lp.header { header_bb } else { out.add_block() };
                block_bbs.insert(b, bb);
            }
            ScopeNode::Loop(ci) => {
                child_entries.insert(ci, out.add_block());
            }
        }
    }
    let route = |func: &mut Function, s: BlockId| -> BlockId {
        if s == lp.lp.header {
            header_bb
        } else if let Some(&bb) = block_bbs.get(&s) {
            bb
        } else if let Some(&ci) = lp.children.iter().find(|&&ci| mctx.loops[ci].lp.header == s) {
            child_entries[&ci]
        } else {
            on_exit(func, s)
        }
    };
    for &ci in &lp.children {
        let ce = emit_loop_primal(mctx, ci, &|f, s| route(f, s), out);
        out.blocks[child_entries[&ci].index()].set_term(Terminator::Goto(ce));
    }
    let map_local = |l: LocalId| mctx.map_local(l);
    for &n in &lp.topo_nodes {
        let ScopeNode::Block(b) = n else { continue };
        let bb = &mctx.work.blocks[b.index()];
        let mut ctx = EmitCtx::new(out, block_bbs[&b], bb.terminator.span());
        for stmt in &bb.stmts {
            if !matches!(stmt, Statement::Drop { .. }) {
                ctx.push(remap_stmt_basic(mctx.module, mctx.work, stmt, &map_local));
            }
        }
        let cur = ctx.cur_bb;
        emit_routed_term(ctx.func, cur, &bb.terminator, &map_local, &route);
    }
    header_bb
}

fn emit_routed_term(
    func: &mut Function,
    cur: BlockId,
    term: &Terminator,
    map_local: &impl Fn(LocalId) -> LocalId,
    route: &impl Fn(&mut Function, BlockId) -> BlockId,
) {
    match term {
        Terminator::Goto(t) => {
            let d = route(func, *t);
            func.blocks[cur.index()].set_term(Terminator::Goto(d));
        }
        Terminator::Branch { cond, then_block, else_block, span } => {
            let td = route(func, *then_block);
            let ed = route(func, *else_block);
            func.blocks[cur.index()].set_term(Terminator::Branch {
                cond: map_operand(cond, map_local),
                then_block: td,
                else_block: ed,
                span: *span,
            });
        }
        Terminator::SwitchInt { discr, targets, otherwise, span } => {
            let ts: Vec<(u64, BlockId)> = targets.iter().map(|(v, s)| (*v, route(func, *s))).collect();
            let od = route(func, *otherwise);
            func.blocks[cur.index()].set_term(Terminator::SwitchInt {
                discr: map_operand(discr, map_local),
                targets: ts,
                otherwise: od,
                span: *span,
            });
        }
        Terminator::Call { callee, args, dst, next, span } => {
            let nd = route(func, *next);
            func.blocks[cur.index()].set_term(Terminator::Call {
                callee: map_operand(callee, map_local),
                args: args.iter().map(|a| map_operand(a, map_local)).collect(),
                dst: dst.as_ref().map(|p| map_place(p, map_local)),
                next: nd,
                span: *span,
            });
        }
        Terminator::Trap { code, span } => func.blocks[cur.index()].set_term(Terminator::Trap { code: *code, span: *span }),
        Terminator::Unreachable { span } => func.blocks[cur.index()].set_term(Terminator::Unreachable { span: *span }),
        Terminator::Return { .. } => {}
    }
}

/// Emits one forward iteration of `loop_idx` recording into `lp.iter_frame`,
/// running direct child loops purely forward while snapshotting their entry `live_state`.
fn emit_loop_iter_record(
    mctx: &MultiCtx<'_>,
    loop_idx: usize,
    on_latch: &dyn Fn(&mut EmitCtx<'_>) -> BlockId,
    on_exit: &dyn Fn(&mut EmitCtx<'_>) -> BlockId,
    out: &mut Function,
) -> BlockId {
    let lp = &mctx.loops[loop_idx];
    let mut block_bbs: BTreeMap<BlockId, BlockId> = BTreeMap::new();
    let mut child_entries: BTreeMap<usize, BlockId> = BTreeMap::new();
    for &n in &lp.topo_nodes {
        match n {
            ScopeNode::Block(b) => {
                block_bbs.insert(b, out.add_block());
            }
            ScopeNode::Loop(ci) => {
                child_entries.insert(ci, out.add_block());
            }
        }
    }
    let route = |func: &mut Function, s: BlockId| -> BlockId {
        if s == lp.lp.header {
            let tr = func.add_block();
            let mut tc = EmitCtx::new(func, tr, mctx.span);
            let dst = on_latch(&mut tc);
            let te = tc.cur_bb;
            tc.func.blocks[te.index()].set_term(Terminator::Goto(dst));
            tr
        } else if let Some(&bb) = block_bbs.get(&s) {
            bb
        } else if let Some(&ci) = lp.children.iter().find(|&&ci| mctx.loops[ci].lp.header == s) {
            child_entries[&ci]
        } else {
            let tr = func.add_block();
            let mut tc = EmitCtx::new(func, tr, mctx.span);
            let dst = on_exit(&mut tc);
            let te = tc.cur_bb;
            tc.func.blocks[te.index()].set_term(Terminator::Goto(dst));
            tr
        }
    };
    for &ci in &lp.children {
        let mut tc = EmitCtx::new(out, child_entries[&ci], mctx.span);
        tc.assign(
            Place::local(lp.iter_frame).field(lp.took_child_field[&ci]),
            Rvalue::Use(Operand::Const(ConstValue::Bool(true))),
        );
        snapshot_live_state(
            mctx,
            &mctx.loops[ci],
            Place::local(lp.iter_frame).field(lp.child_snap_field[&ci]),
            &mut tc,
        );
        let cur = tc.cur_bb;
        let ce = emit_loop_primal(mctx, ci, &|f, s| route(f, s), tc.func);
        tc.func.blocks[cur.index()].set_term(Terminator::Goto(ce));
    }
    let map_local = |l: LocalId| mctx.map_local(l);
    let write_slot = |c: &mut EmitCtx<'_>, sid: usize, op: Operand| {
        if let Some(&sf) = lp.slot_field.get(&sid) {
            c.assign(Place::local(lp.iter_frame).field(sf), Rvalue::Use(op));
        }
    };
    for &n in &lp.topo_nodes {
        let ScopeNode::Block(b) = n else { continue };
        let bb = &mctx.work.blocks[b.index()];
        let mut ctx = EmitCtx::new(out, block_bbs[&b], bb.terminator.span());
        ctx.assign(
            Place::local(lp.iter_frame).field(lp.took_block_field[&b]),
            Rvalue::Use(Operand::Const(ConstValue::Bool(true))),
        );
        emit_block_stmts_fwd(mctx, b, &write_slot, &mut ctx);
        let cur = ctx.cur_bb;
        emit_routed_term(ctx.func, cur, &bb.terminator, &map_local, &route);
    }
    block_bbs[&lp.lp.header]
}

/// Emits a full checkpointed forward pass for `loop_idx` (resetting counters and filling
/// `cp_buf`, `win_buf`, `exit_frame`, `total_iters`), jumping to `after_bb` on loop exit.
fn emit_loop_checkpointed_forward(
    mctx: &MultiCtx<'_>,
    loop_idx: usize,
    after_bb: BlockId,
    out: &mut Function,
) -> BlockId {
    let lp = &mctx.loops[loop_idx];
    let span = mctx.span;
    let init_bb = out.add_block();
    let fwd_hdr = out.add_block();

    {
        let mut ctx = EmitCtx::new(out, init_bb, span);
        let z_fr = emit_zero_struct(mctx.module, ctx.func, ctx.cur_bb, lp.iter_sid, span);
        ctx.assign(Place::local(lp.exit_frame), Rvalue::Use(z_fr));
        ctx.assign(Place::local(lp.cp_len), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(lp.cp_stride), Rvalue::Use(Operand::Const(ConstValue::U32(1))));
        ctx.assign(Place::local(lp.cur_iter), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(lp.total_iters), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(lp.win_start), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(lp.win_end), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        let end = ctx.cur_bb;
        ctx.func.blocks[end.index()].set_term(Terminator::Goto(fwd_hdr));
    }

    let mut ctx = EmitCtx::new(out, fwd_hdr, span);
    let rem = ctx.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(lp.cur_iter), Operand::copy_local(lp.cp_stride));
    let should_cp = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(rem), Operand::Const(ConstValue::U32(0)));
    let allow_more = if lp.checkpoint_slots == 1 {
        ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(lp.cp_len), Operand::Const(ConstValue::U32(0)))
    } else {
        ctx.assign_new("__ad_am", Type::Bool, Rvalue::Use(Operand::Const(ConstValue::Bool(true))))
    };
    let do_cp = ctx.binop(BinOp::And, Type::Bool, Operand::copy_local(should_cp), Operand::copy_local(allow_more));
    ctx.branch_if(
        Operand::copy_local(do_cp),
        |c| {
            if lp.checkpoint_slots > 1 {
                let is_full = c.binop(BinOp::Ge, Type::Bool, Operand::copy_local(lp.cp_len), Operand::Const(ConstValue::U32(lp.checkpoint_slots as u32)));
                c.branch_if(
                    Operand::copy_local(is_full),
                    |c2| {
                        let j = c2.assign_new("__ad_cj", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(1))));
                        let chdr = c2.func.add_block();
                        let cbody = c2.func.add_block();
                        let cend = c2.func.add_block();
                        let prev = c2.cur_bb;
                        c2.func.blocks[prev.index()].set_term(Terminator::Goto(chdr));
                        let mut hc = EmitCtx::new(c2.func, chdr, span);
                        let src_i = hc.binop(BinOp::CheckedMul, Type::U32, Operand::copy_local(j), Operand::Const(ConstValue::U32(2)));
                        let cont = hc.binop(BinOp::Lt, Type::Bool, Operand::copy_local(src_i), Operand::Const(ConstValue::U32(lp.checkpoint_slots as u32)));
                        let hcur = hc.cur_bb;
                        hc.func.blocks[hcur.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cont), then_block: cbody, else_block: cend, span });
                        let mut bc = EmitCtx::new(c2.func, cbody, span);
                        let val = Operand::Copy(Place::local(lp.cp_buf).index(src_i));
                        bc.assign(Place::local(lp.cp_buf).index(j), Rvalue::Use(val));
                        let jnext = bc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(j), Operand::Const(ConstValue::U32(1)));
                        bc.assign(Place::local(j), Rvalue::Use(Operand::copy_local(jnext)));
                        let bcur = bc.cur_bb;
                        bc.func.blocks[bcur.index()].set_term(Terminator::Goto(chdr));
                        c2.cur_bb = cend;
                        c2.assign(Place::local(lp.cp_len), Rvalue::Use(Operand::copy_local(j)));
                        let st2 = c2.binop(BinOp::CheckedMul, Type::U32, Operand::copy_local(lp.cp_stride), Operand::Const(ConstValue::U32(2)));
                        c2.assign(Place::local(lp.cp_stride), Rvalue::Use(Operand::copy_local(st2)));
                    },
                    |_| {},
                );
            }
            let rem2 = c.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(lp.cur_iter), Operand::copy_local(lp.cp_stride));
            let still_aligned = c.binop(BinOp::Eq, Type::Bool, Operand::copy_local(rem2), Operand::Const(ConstValue::U32(0)));
            c.branch_if(
                Operand::copy_local(still_aligned),
                |wc| {
                    let mut ops = vec![Operand::copy_local(lp.cur_iter)];
                    for &ll in &lp.live_state {
                        ops.push(Operand::copy_local(mctx.map_local(ll)));
                    }
                    let snap = wc.assign_new("__ad_snap", Type::Struct(lp.cp_sid), Rvalue::Aggregate { kind: AggregateKind::Struct(lp.cp_sid), operands: ops });
                    wc.assign(Place::local(lp.cp_buf).index(lp.cp_len), Rvalue::Use(Operand::copy_local(snap)));
                    let nl = wc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(lp.cp_len), Operand::Const(ConstValue::U32(1)));
                    wc.assign(Place::local(lp.cp_len), Rvalue::Use(Operand::copy_local(nl)));
                },
                |_| {},
            );
        },
        |_| {},
    );
    let z_fr = emit_zero_struct(mctx.module, ctx.func, ctx.cur_bb, lp.iter_sid, span);
    ctx.assign(Place::local(lp.iter_frame), Rvalue::Use(z_fr));
    let body_start = ctx.cur_bb;
    let body_entry = emit_loop_iter_record(
        mctx,
        loop_idx,
        &|c| {
            let slot = c.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(lp.cur_iter), Operand::Const(ConstValue::U32(lp.window_iters as u32)));
            c.assign(Place::local(lp.win_buf).index(slot), Rvalue::Use(Operand::copy_local(lp.iter_frame)));
            let ni = c.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(lp.cur_iter), Operand::Const(ConstValue::U32(1)));
            c.assign(Place::local(lp.cur_iter), Rvalue::Use(Operand::copy_local(ni)));
            c.assign(Place::local(lp.win_end), Rvalue::Use(Operand::copy_local(lp.cur_iter)));
            let gt_w = c.binop(BinOp::Gt, Type::Bool, Operand::copy_local(lp.cur_iter), Operand::Const(ConstValue::U32(lp.window_iters as u32)));
            let ws = c.select_val(
                Operand::copy_local(gt_w),
                Type::U32,
                |c2| Operand::copy_local(c2.binop(BinOp::CheckedSub, Type::U32, Operand::copy_local(lp.cur_iter), Operand::Const(ConstValue::U32(lp.window_iters as u32)))),
                |_| Operand::Const(ConstValue::U32(0)),
            );
            c.assign(Place::local(lp.win_start), Rvalue::Use(Operand::copy_local(ws)));
            fwd_hdr
        },
        &|c| {
            c.assign(Place::local(lp.exit_frame), Rvalue::Use(Operand::copy_local(lp.iter_frame)));
            c.assign(Place::local(lp.total_iters), Rvalue::Use(Operand::copy_local(lp.cur_iter)));
            after_bb
        },
        ctx.func,
    );
    ctx.func.blocks[body_start.index()].set_term(Terminator::Goto(body_entry));
    init_bb
}

/// Reverses one recorded iteration frame of `loop_idx`, recursing into any taken child loops.
fn emit_reverse_frame_nodes(
    mctx: &MultiCtx<'_>,
    loop_idx: usize,
    frame_local: LocalId,
    start_bb: BlockId,
    done_bb: BlockId,
    out: &mut Function,
) {
    let lp = &mctx.loops[loop_idx];
    let mut cur = start_bb;
    for &n in lp.topo_nodes.iter().rev() {
        let run_bb = out.add_block();
        let next_bb = out.add_block();
        let cond = match n {
            ScopeNode::Block(b) => Operand::Copy(Place::local(frame_local).field(lp.took_block_field[&b])),
            ScopeNode::Loop(ci) => Operand::Copy(Place::local(frame_local).field(lp.took_child_field[&ci])),
        };
        out.blocks[cur.index()].set_term(Terminator::Branch {
            cond,
            then_block: run_bb,
            else_block: next_bb,
            span: mctx.span,
        });
        match n {
            ScopeNode::Block(b) => {
                let mut ctx = EmitCtx::new(out, run_bb, mctx.span);
                emit_rev_block(
                    mctx,
                    b,
                    &|sid| lp.slot_field.get(&sid).map(|&f| Operand::Copy(Place::local(frame_local).field(f))),
                    &mut ctx,
                );
                let end = ctx.cur_bb;
                ctx.func.blocks[end.index()].set_term(Terminator::Goto(next_bb));
            }
            ScopeNode::Loop(ci) => {
                let child = &mctx.loops[ci];
                let mut ctx = EmitCtx::new(out, run_bb, mctx.span);
                restore_live_state(mctx, child, Place::local(frame_local).field(lp.child_snap_field[&ci]), &mut ctx);
                let restore_end = ctx.cur_bb;
                let rev_entry = emit_loop_reverse_with_replay(mctx, ci, next_bb, ctx.func);
                let fwd_entry = emit_loop_checkpointed_forward(mctx, ci, rev_entry, ctx.func);
                ctx.func.blocks[restore_end.index()].set_term(Terminator::Goto(fwd_entry));
            }
        }
        cur = next_bb;
    }
    out.blocks[cur.index()].set_term(Terminator::Goto(done_bb));
}

/// Reverses `exit_frame` and all completed iterations `total_iters - 1 ..= 0` of `loop_idx`,
/// replaying from `cp_buf` on window misses, then jumping to `done_bb`.
fn emit_loop_reverse_with_replay(
    mctx: &MultiCtx<'_>,
    loop_idx: usize,
    done_bb: BlockId,
    out: &mut Function,
) -> BlockId {
    let lp = &mctx.loops[loop_idx];
    let span = mctx.span;
    let rev_exit_bb = out.add_block();
    let set_riter_bb = out.add_block();
    let rev_hdr = out.add_block();
    let step_bb = out.add_block();

    emit_reverse_frame_nodes(mctx, loop_idx, lp.exit_frame, rev_exit_bb, set_riter_bb, out);
    {
        let mut ctx = EmitCtx::new(out, set_riter_bb, span);
        ctx.assign(Place::local(lp.rev_iter), Rvalue::Use(Operand::copy_local(lp.total_iters)));
        let end = ctx.cur_bb;
        ctx.func.blocks[end.index()].set_term(Terminator::Goto(rev_hdr));
    }
    {
        let mut ctx = EmitCtx::new(out, rev_hdr, span);
        let done = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(lp.rev_iter), Operand::Const(ConstValue::U32(0)));
        let cur = ctx.cur_bb;
        ctx.func.blocks[cur.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(done),
            then_block: done_bb,
            else_block: step_bb,
            span,
        });
    }

    let mut sctx = EmitCtx::new(out, step_bb, span);
    let ri1 = sctx.binop(BinOp::CheckedSub, Type::U32, Operand::copy_local(lp.rev_iter), Operand::Const(ConstValue::U32(1)));
    sctx.assign(Place::local(lp.rev_iter), Rvalue::Use(Operand::copy_local(ri1)));
    let ge_ws = sctx.binop(BinOp::Ge, Type::Bool, Operand::copy_local(lp.rev_iter), Operand::copy_local(lp.win_start));
    let lt_we = sctx.binop(BinOp::Lt, Type::Bool, Operand::copy_local(lp.rev_iter), Operand::copy_local(lp.win_end));
    let in_win = sctx.binop(BinOp::And, Type::Bool, Operand::copy_local(ge_ws), Operand::copy_local(lt_we));
    let miss = sctx.unop(UnOp::Not, Type::Bool, Operand::copy_local(in_win));

    sctx.branch_if(
        Operand::copy_local(miss),
        |mc| {
            let best_k = mc.assign_new("__ad_bk", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(0))));
            let scan_k = mc.assign_new("__ad_sk", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(1))));
            let shdr = mc.func.add_block();
            let sbody = mc.func.add_block();
            let sdone = mc.func.add_block();
            let scur = mc.cur_bb;
            mc.func.blocks[scur.index()].set_term(Terminator::Goto(shdr));
            let mut hc = EmitCtx::new(mc.func, shdr, span);
            let slt = hc.binop(BinOp::Lt, Type::Bool, Operand::copy_local(scan_k), Operand::copy_local(lp.cp_len));
            let hcur = hc.cur_bb;
            hc.func.blocks[hcur.index()].set_term(Terminator::Branch { cond: Operand::copy_local(slt), then_block: sbody, else_block: sdone, span });
            let mut bc = EmitCtx::new(mc.func, sbody, span);
            let cp_it = Operand::Copy(Place::local(lp.cp_buf).index(scan_k).field(0));
            let le_ri = bc.binop(BinOp::Le, Type::Bool, cp_it, Operand::copy_local(lp.rev_iter));
            bc.branch_if(Operand::copy_local(le_ri), |u| u.assign(Place::local(best_k), Rvalue::Use(Operand::copy_local(scan_k))), |_| {});
            let knext = bc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(scan_k), Operand::Const(ConstValue::U32(1)));
            bc.assign(Place::local(scan_k), Rvalue::Use(Operand::copy_local(knext)));
            let bcur = bc.cur_bb;
            bc.func.blocks[bcur.index()].set_term(Terminator::Goto(shdr));

            mc.cur_bb = sdone;
            let snap = mc.assign_new("__ad_rs", Type::Struct(lp.cp_sid), Rvalue::Use(Operand::Copy(Place::local(lp.cp_buf).index(best_k))));
            mc.assign(Place::local(lp.replay_iter), Rvalue::Use(Operand::Copy(Place::local(snap).field(0))));
            for (fi, &ll) in lp.live_state.iter().enumerate() {
                mc.assign(Place::local(mctx.map_local(ll)), Rvalue::Use(Operand::Copy(Place::local(snap).field((fi + 1) as u32))));
            }
            let target_end = mc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(lp.rev_iter), Operand::Const(ConstValue::U32(1)));
            let gt_w = mc.binop(BinOp::Gt, Type::Bool, Operand::copy_local(target_end), Operand::Const(ConstValue::U32(lp.window_iters as u32)));
            let cand = mc.select_val(
                Operand::copy_local(gt_w),
                Type::U32,
                |c2| Operand::copy_local(c2.binop(BinOp::CheckedSub, Type::U32, Operand::copy_local(target_end), Operand::Const(ConstValue::U32(lp.window_iters as u32)))),
                |_| Operand::Const(ConstValue::U32(0)),
            );
            let use_cand = mc.binop(BinOp::Gt, Type::Bool, Operand::copy_local(cand), Operand::copy_local(lp.replay_iter));
            let ss = mc.select_val(Operand::copy_local(use_cand), Type::U32, |_| Operand::copy_local(cand), |_| Operand::copy_local(lp.replay_iter));
            mc.assign(Place::local(lp.seg_start), Rvalue::Use(Operand::copy_local(ss)));

            let rhdr = mc.func.add_block();
            let rrun = mc.func.add_block();
            let rdone = mc.func.add_block();
            let rcur = mc.cur_bb;
            mc.func.blocks[rcur.index()].set_term(Terminator::Goto(rhdr));
            let mut rc = EmitCtx::new(mc.func, rhdr, span);
            let rle = rc.binop(BinOp::Le, Type::Bool, Operand::copy_local(lp.replay_iter), Operand::copy_local(lp.rev_iter));
            let rhc = rc.cur_bb;
            rc.func.blocks[rhc.index()].set_term(Terminator::Branch { cond: Operand::copy_local(rle), then_block: rrun, else_block: rdone, span });
            let mut rzc = EmitCtx::new(mc.func, rrun, span);
            let z_fr = emit_zero_struct(mctx.module, rzc.func, rzc.cur_bb, lp.iter_sid, span);
            rzc.assign(Place::local(lp.iter_frame), Rvalue::Use(z_fr));
            let rze = rzc.cur_bb;
            let rbody_entry = emit_loop_iter_record(
                mctx,
                loop_idx,
                &|c| {
                    let in_seg = c.binop(BinOp::Ge, Type::Bool, Operand::copy_local(lp.replay_iter), Operand::copy_local(lp.seg_start));
                    c.branch_if(
                        Operand::copy_local(in_seg),
                        |wc| {
                            let slot = wc.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(lp.replay_iter), Operand::Const(ConstValue::U32(lp.window_iters as u32)));
                            wc.assign(Place::local(lp.win_buf).index(slot), Rvalue::Use(Operand::copy_local(lp.iter_frame)));
                        },
                        |_| {},
                    );
                    let ri_n = c.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(lp.replay_iter), Operand::Const(ConstValue::U32(1)));
                    c.assign(Place::local(lp.replay_iter), Rvalue::Use(Operand::copy_local(ri_n)));
                    rhdr
                },
                &|_| rdone,
                rzc.func,
            );
            rzc.func.blocks[rze.index()].set_term(Terminator::Goto(rbody_entry));
            mc.cur_bb = rdone;
            mc.assign(Place::local(lp.win_start), Rvalue::Use(Operand::copy_local(lp.seg_start)));
            mc.assign(Place::local(lp.win_end), Rvalue::Use(Operand::copy_local(target_end)));
        },
        |_| {},
    );

    let slot = sctx.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(lp.rev_iter), Operand::Const(ConstValue::U32(lp.window_iters as u32)));
    let loaded = sctx.assign_new("__ad_lf", Type::Struct(lp.iter_sid), Rvalue::Use(Operand::Copy(Place::local(lp.win_buf).index(slot))));
    let rev_frame_bb = sctx.func.add_block();
    let se = sctx.cur_bb;
    sctx.func.blocks[se.index()].set_term(Terminator::Goto(rev_frame_bb));
    emit_reverse_frame_nodes(mctx, loop_idx, loaded, rev_frame_bb, rev_hdr, out);
    rev_exit_bb
}

/// Emits bounded-memory reverse-mode AD for multi-loop, branched, nested, and
/// immutable-`ColumnsView` / single-block-borrow loop CFGs under [`MemoryBudget::Bytes`].
#[allow(clippy::too_many_arguments)]
pub(super) fn build_multi_checkpointed_reverse(
    module: &mut Module,
    orig: &Function,
    work: &Function,
    ret_local: LocalId,
    exit_bb: BlockId,
    cfg: &CfgInfo,
    active_locals: &BTreeSet<LocalId>,
    gen_name: &str,
    options: &AutodiffOptions,
    plan: &DiffPlan,
    tmap: &mut TangentMap,
) -> Result<AutodiffReport, AutodiffError> {
    let span = orig.span;
    let n_loops = cfg.loops.len();
    let budget_limit = match options.memory_budget {
        MemoryBudget::Bytes(l) => l,
        MemoryBudget::Unlimited => unreachable!("multi checkpointing requires MemoryBudget::Bytes"),
    };

    // 1. Validate structured loops and build nesting tree.
    let mut header_to_idx: BTreeMap<BlockId, usize> = BTreeMap::new();
    for (i, lp) in cfg.loops.iter().enumerate() {
        if !is_structured_loop(cfg, lp) {
            return Err(AutodiffError::new(
                "E_AD_BUDGET_EXCEEDED",
                format!("loop at block {} is unstructured (multi-latch or multi-entry); cannot checkpoint under MemoryBudget::Bytes", lp.header.0),
                &orig.name,
                span,
            ));
        }
        if header_to_idx.insert(lp.header, i).is_some() {
            return Err(AutodiffError::new(
                "E_AD_BUDGET_EXCEEDED",
                format!("multiple natural loops share header block {}; cannot checkpoint under MemoryBudget::Bytes", lp.header.0),
                &orig.name,
                span,
            ));
        }
    }
    let mut parent: Vec<Option<usize>> = vec![None; n_loops];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n_loops];
    let mut top_loops: Vec<usize> = Vec::new();
    for (i, lp) in cfg.loops.iter().enumerate() {
        let p = cfg
            .loops
            .iter()
            .enumerate()
            .filter(|(j, other)| *j != i && other.body.len() > lp.body.len() && lp.body.is_subset(&other.body))
            .min_by_key(|(_, other)| other.body.len())
            .map(|(j, _)| j);
        if let Some(pi) = p {
            if !lp.exits.iter().all(|eb| {
                work.blocks[eb.index()]
                    .terminator
                    .successors()
                    .iter()
                    .all(|s| cfg.loops[pi].body.contains(s) || !cfg.reachable[s.index()])
            }) {
                return Err(AutodiffError::new(
                    "E_AD_BUDGET_EXCEEDED",
                    format!("inner loop at block {} exits directly past enclosing loop {}; cannot checkpoint", lp.header.0, cfg.loops[pi].header.0),
                    &orig.name,
                    span,
                ));
            }
            parent[i] = Some(pi);
            children[pi].push(i);
        } else {
            top_loops.push(i);
        }
    }

    // 2. Partition reachable blocks into `own_blocks` per scope and topologically sort each scope DAG.
    let own_blocks_for = |scope: Option<usize>| -> BTreeSet<BlockId> {
        let pool: Box<dyn Iterator<Item = BlockId>> = match scope {
            None => Box::new((0..work.blocks.len()).map(|i| BlockId(i as u32)).filter(|b| cfg.reachable[b.index()])),
            Some(li) => Box::new(cfg.loops[li].body.iter().copied()),
        };
        let kids = match scope {
            None => &top_loops,
            Some(li) => &children[li],
        };
        pool.filter(|b| kids.iter().all(|&ci| !cfg.loops[ci].body.contains(b))).collect()
    };
    let root_own = own_blocks_for(None);
    if !root_own.contains(&exit_bb) {
        return Err(AutodiffError::new(
            "E_AD_BUDGET_EXCEEDED",
            "exit block lies inside a loop; bounded checkpointing requires a post-loop exit",
            &orig.name,
            span,
        ));
    }
    let root_topo = topo_sort_scope(work, cfg, &root_own, &top_loops, &header_to_idx, None).ok_or_else(|| {
        AutodiffError::new(
            "E_AD_BUDGET_EXCEEDED",
            "top-level CFG contains cycle outside structured natural loops",
            &orig.name,
            span,
        )
    })?;
    let mut loop_own = Vec::with_capacity(n_loops);
    let mut loop_topo = Vec::with_capacity(n_loops);
    for (i, lp) in cfg.loops.iter().enumerate() {
        let own = own_blocks_for(Some(i));
        let topo = topo_sort_scope(work, cfg, &own, &children[i], &header_to_idx, Some(lp.header)).ok_or_else(|| {
            AutodiffError::new(
                "E_AD_BUDGET_EXCEEDED",
                format!("loop body at block {} contains unstructured cycle", lp.header.0),
                &orig.name,
                span,
            )
        })?;
        loop_own.push(own);
        loop_topo.push(topo);
    }

    // 3. Collect saved needs + live_state and construct frame structs bottom-up so child
    // `cp_sid` ABI alignment is exact when computing parent `iter_sid` and budgets.
    let needs = collect_saved_needs(module, work, cfg, active_locals, true);
    let mut written_anywhere = collect_indirectly_mutated_locals(work);
    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        for s in &bb.stmts {
            record_stmt_defs(s, &mut written_anywhere);
        }
        record_term_defs(&bb.terminator, &mut written_anywhere);
    }
    let mut live_states: Vec<Vec<LocalId>> = Vec::with_capacity(n_loops);
    for lp in &cfg.loops {
        let mut live: BTreeSet<LocalId> = loop_entry_live_locals(work, lp).into_iter().collect();
        for &b in &lp.body {
            let bb = &work.blocks[b.index()];
            let mut reads = Vec::new();
            for s in &bb.stmts {
                record_stmt_reads(s, &mut reads);
            }
            record_term_reads(&bb.terminator, &mut reads);
            for l in reads {
                let ty = &work.locals[l.index()].ty;
                if written_anywhere.contains(&l)
                    && !ty.is_scoped_borrow()
                    && !matches!(ty, Type::Table(_) | Type::Columns(_))
                {
                    live.insert(l);
                }
            }
        }
        live_states.push(live.into_iter().collect());
    }

    let mut depth_order: Vec<usize> = (0..n_loops).collect();
    depth_order.sort_by_key(|&i| std::cmp::Reverse(cfg.loops[i].depth));
    let mut cp_sids = vec![StructId(0); n_loops];
    let mut iter_sids = vec![StructId(0); n_loops];
    let mut state_bytes = vec![0usize; n_loops];
    let mut frame_bytes = vec![0usize; n_loops];
    let mut took_block_fields: Vec<BTreeMap<BlockId, u32>> = vec![BTreeMap::new(); n_loops];
    let mut took_child_fields: Vec<BTreeMap<usize, u32>> = vec![BTreeMap::new(); n_loops];
    let mut child_snap_fields: Vec<BTreeMap<usize, u32>> = vec![BTreeMap::new(); n_loops];
    let mut slot_fields: Vec<BTreeMap<usize, u32>> = vec![BTreeMap::new(); n_loops];
    let mut stored_values = 0usize;
    for &i in &depth_order {
        let mut cp_tys = vec![Type::U32];
        for &ll in &live_states[i] {
            cp_tys.push(work.locals[ll.index()].ty.clone());
        }
        cp_sids[i] = add_frame_struct(module, format!("__ad_mcp_{}_{}_{}", orig.id.0, i, module.structs.len()), &cp_tys, span);
        state_bytes[i] = tape_bytes(module, orig, [&Type::Struct(cp_sids[i])])?;

        let mut iter_tys = Vec::new();
        for &n in &loop_topo[i] {
            match n {
                ScopeNode::Block(b) => {
                    took_block_fields[i].insert(b, iter_tys.len() as u32);
                    iter_tys.push(Type::Bool);
                    if let Some(bm) = needs.get(&b) {
                        for need in bm.values() {
                            for (slot_id, ty, _) in &need.slots {
                                slot_fields[i].insert(*slot_id, iter_tys.len() as u32);
                                iter_tys.push(ty.clone());
                                stored_values += 1;
                            }
                        }
                    }
                }
                ScopeNode::Loop(ci) => {
                    took_child_fields[i].insert(ci, iter_tys.len() as u32);
                    iter_tys.push(Type::Bool);
                    child_snap_fields[i].insert(ci, iter_tys.len() as u32);
                    iter_tys.push(Type::Struct(cp_sids[ci]));
                }
            }
        }
        iter_sids[i] = add_frame_struct(module, format!("__ad_mif_{}_{}_{}", orig.id.0, i, module.structs.len()), &iter_tys, span);
        frame_bytes[i] = tape_bytes(module, orig, [&Type::Struct(iter_sids[i])])?;
    }

    let budget_specs: Vec<(usize, usize, usize)> = (0..n_loops)
        .map(|i| {
            let entry_es = if parent[i].is_none() { state_bytes[i].max(4) } else { 0 };
            (frame_bytes[i], state_bytes[i], entry_es)
        })
        .collect();
    // 5. Build output function, verify exact ABI peak bytes <= budget_limit.
    let (combined_ret, grad_tys) = build_return_type(module, work, plan, tmap);
    let mut out = Function::new(gen_name.to_owned(), combined_ret, span);
    out.is_pub = orig.is_pub;
    out.is_fast_math = orig.is_fast_math;
    let RevSetup { seed_param, adj_local, col_view_adjs, local_offset, adj_to_zero } =
        setup_reverse_params_and_adjoints(module, work, options, plan, tmap, &mut out, active_locals);
    let borrow = collect_borrow_ctx(module, orig, work, cfg, active_locals, &adj_local, &col_view_adjs, &mut out, tmap, local_offset)?;

    let mut scalar_saved = BTreeMap::new();
    for &b in &root_own {
        if let Some(bm) = needs.get(&b) {
            for need in bm.values() {
                for (sid, ty, _) in &need.slots {
                    scalar_saved.insert(*sid, out.add_local(format!("__ad_sv_{sid}"), ty.clone(), true, span));
                    stored_values += 1;
                }
            }
        }
    }
    let top_took_block: BTreeMap<BlockId, LocalId> = root_own
        .iter()
        .map(|&b| (b, out.add_local(format!("__ad_tb_{}", b.0), Type::Bool, true, span)))
        .collect();
    let top_took_loop: BTreeMap<usize, LocalId> = top_loops
        .iter()
        .map(|&i| (i, out.add_local(format!("__ad_tl_{i}"), Type::Bool, true, span)))
        .collect();
    let saved_ret = out.add_local("__ad_ret_sv", work.ret_ty.clone(), true, span);
    let retained = scalar_saved.values()
        .chain(top_took_block.values())
        .chain(top_took_loop.values())
        .chain([&saved_ret]);
    let fixed = tape_bytes(module, orig, retained.map(|id| &out.locals[id.index()].ty))?;
    let remaining = options.memory_budget.reserve(fixed, &orig.name, span)?;
    let cp_plans = plan_multi_loop_budget(remaining, &budget_specs, &orig.name, span)?;

    let mut total_actual_bytes = fixed;
    let mut loop_plans = Vec::with_capacity(n_loops);
    let mut total_cp_slots = 0usize;
    let mut max_win_iters = 0usize;
    let mut total_recomputed = 0usize;
    for i in 0..n_loops {
        let LoopStrategy::CheckpointRecompute { checkpoint_slots, window_iters } = cp_plans[i].strategy else {
            return Err(AutodiffError::new("E_AD_INTERNAL", "expected CheckpointRecompute strategy", &orig.name, span));
        };
        let cp_arr_ty = Type::Array(Box::new(Type::Struct(cp_sids[i])), checkpoint_slots as u32);
        let win_arr_ty = Type::Array(Box::new(Type::Struct(iter_sids[i])), window_iters as u32);
        let iter_fr_ty = Type::Struct(iter_sids[i]);
        let cp_ty = Type::Struct(cp_sids[i]);
        let entry = parent[i].is_none().then_some(&cp_ty);
        let buffers = [&cp_arr_ty, &win_arr_ty, &iter_fr_ty, &iter_fr_ty];
        let loop_bytes = tape_bytes(module, orig, buffers.into_iter().chain(entry))?;
        total_actual_bytes = total_actual_bytes
            .checked_add(loop_bytes)
            .ok_or_else(|| AutodiffError::new("E_AD_BUDGET_EXCEEDED", "multi-loop ABI peak bytes overflow usize", &orig.name, span))?;
        let entry_snap = parent[i].is_none().then(|| out.add_local(format!("__ad_es_{i}"), Type::Struct(cp_sids[i]), true, span));
        total_cp_slots += checkpoint_slots;
        max_win_iters = max_win_iters.max(window_iters);
        total_recomputed += live_states[i].len();
        loop_plans.push(LoopPlan {
            lp: cfg.loops[i].clone(),
            children: children[i].clone(),
            topo_nodes: loop_topo[i].clone(),
            live_state: live_states[i].clone(),
            cp_sid: cp_sids[i],
            iter_sid: iter_sids[i],
            took_block_field: took_block_fields[i].clone(),
            took_child_field: took_child_fields[i].clone(),
            child_snap_field: child_snap_fields[i].clone(),
            slot_field: slot_fields[i].clone(),
            checkpoint_slots,
            window_iters,
            cp_buf: out.add_local(format!("__ad_cp_buf_{i}"), cp_arr_ty, true, span),
            win_buf: out.add_local(format!("__ad_win_buf_{i}"), win_arr_ty, true, span),
            iter_frame: out.add_local(format!("__ad_cur_fr_{i}"), iter_fr_ty.clone(), true, span),
            exit_frame: out.add_local(format!("__ad_exit_fr_{i}"), iter_fr_ty, true, span),
            entry_snap,
            cp_len: out.add_local(format!("__ad_cp_len_{i}"), Type::U32, true, span),
            cp_stride: out.add_local(format!("__ad_cp_stride_{i}"), Type::U32, true, span),
            cur_iter: out.add_local(format!("__ad_iter_{i}"), Type::U32, true, span),
            total_iters: out.add_local(format!("__ad_total_{i}"), Type::U32, true, span),
            win_start: out.add_local(format!("__ad_wstart_{i}"), Type::U32, true, span),
            win_end: out.add_local(format!("__ad_wend_{i}"), Type::U32, true, span),
            rev_iter: out.add_local(format!("__ad_riter_{i}"), Type::U32, true, span),
            replay_iter: out.add_local(format!("__ad_rep_i_{i}"), Type::U32, true, span),
            seg_start: out.add_local(format!("__ad_seg_s_{i}"), Type::U32, true, span),
        });
    }
    if total_actual_bytes > budget_limit {
        return Err(AutodiffError::new(
            "E_AD_BUDGET_EXCEEDED",
            format!("actual multi-loop ABI checkpoint + window + fixed tape ({total_actual_bytes} B across {n_loops} loops) exceed budget {budget_limit} B"),
            &orig.name,
            span,
        ));
    }

    let rev_info = analyze_rev_block_info(work, cfg, ret_local, active_locals, &adj_local);
    let mctx = MultiCtx {
        module,
        work,
        needs: &needs,
        active_locals,
        adj_local: &adj_local,
        borrow: &borrow,
        rev_info: &rev_info,
        tmap,
        local_offset,
        saved_ret,
        ret_local,
        exit_bb,
        seed_param,
        loops: &loop_plans,
        span,
    };

    // 6. Initialize all fixed-size buffers, scalars, adjoints, and non-param live_state locals.
    let init_bb = out.add_block();
    out.entry_block = init_bb;
    {
        let mut ctx = EmitCtx::new(&mut out, init_bb, span);
        for lp in &loop_plans {
            let z_cp = emit_zero_struct(module, ctx.func, ctx.cur_bb, lp.cp_sid, span);
            let cp_init: Vec<Operand> = (0..lp.checkpoint_slots).map(|_| z_cp.clone()).collect();
            ctx.assign(Place::local(lp.cp_buf), Rvalue::Aggregate { kind: AggregateKind::Array(Type::Struct(lp.cp_sid)), operands: cp_init });
            if let Some(es) = lp.entry_snap {
                ctx.assign(Place::local(es), Rvalue::Use(z_cp));
            }
            let z_fr = emit_zero_struct(module, ctx.func, ctx.cur_bb, lp.iter_sid, span);
            let win_init: Vec<Operand> = (0..lp.window_iters).map(|_| z_fr.clone()).collect();
            ctx.assign(Place::local(lp.win_buf), Rvalue::Aggregate { kind: AggregateKind::Array(Type::Struct(lp.iter_sid)), operands: win_init });
            ctx.assign(Place::local(lp.exit_frame), Rvalue::Use(z_fr.clone()));
            ctx.assign(Place::local(lp.iter_frame), Rvalue::Use(z_fr));
            for counter in [lp.cp_len, lp.cur_iter, lp.total_iters, lp.win_start, lp.win_end, lp.rev_iter, lp.replay_iter, lp.seg_start] {
                ctx.assign(Place::local(counter), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
            }
            ctx.assign(Place::local(lp.cp_stride), Rvalue::Use(Operand::Const(ConstValue::U32(1))));
            for &ll in &lp.live_state {
                if ll.index() >= work.param_count {
                    let lty = work.locals[ll.index()].ty.clone();
                    let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &lty, span);
                    ctx.assign(Place::local(mctx.map_local(ll)), Rvalue::Use(z));
                }
            }
        }
        let z_ret = emit_zero_value(module, ctx.func, ctx.cur_bb, &work.ret_ty, span);
        ctx.assign(Place::local(saved_ret), Rvalue::Use(z_ret));
        for &lid in scalar_saved.values().chain(adj_to_zero.iter()).chain(borrow.imm_flush_locals.iter()) {
            let ty = ctx.func.locals[lid.index()].ty.clone();
            let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &ty, span);
            ctx.assign(Place::local(lid), Rvalue::Use(z));
        }
        for &tb in top_took_block.values().chain(top_took_loop.values()) {
            ctx.assign(Place::local(tb), Rvalue::Use(Operand::Const(ConstValue::Bool(false))));
        }
    }

    // 7. Forward top-level DAG pass.
    let fwd_blocks: BTreeMap<BlockId, BlockId> = root_own.iter().map(|&b| (b, out.add_block())).collect();
    let top_loop_entries: BTreeMap<usize, BlockId> = top_loops.iter().map(|&i| (i, out.add_block())).collect();
    let rev_start_bb = out.add_block();
    let epilogue_bb = out.add_block();
    let route_top = |s: BlockId| -> BlockId {
        if let Some(&bb) = fwd_blocks.get(&s) {
            bb
        } else if let Some(&li) = top_loops.iter().find(|&&i| loop_plans[i].lp.header == s) {
            top_loop_entries[&li]
        } else {
            rev_start_bb
        }
    };
    out.blocks[init_bb.index()].set_term(Terminator::Goto(route_top(work.entry_block)));
    for &li in &top_loops {
        let mut tc = EmitCtx::new(&mut out, top_loop_entries[&li], span);
        tc.assign(Place::local(top_took_loop[&li]), Rvalue::Use(Operand::Const(ConstValue::Bool(true))));
        snapshot_live_state(&mctx, &loop_plans[li], Place::local(loop_plans[li].entry_snap.expect("top snap")), &mut tc);
        let cur = tc.cur_bb;
        let entry = emit_loop_primal(&mctx, li, &|_, s| route_top(s), tc.func);
        tc.func.blocks[cur.index()].set_term(Terminator::Goto(entry));
    }
    let write_scalar = |c: &mut EmitCtx<'_>, sid: usize, op: Operand| {
        if let Some(&lid) = scalar_saved.get(&sid) {
            c.assign(Place::local(lid), Rvalue::Use(op));
        }
    };
    let map_local = |l: LocalId| mctx.map_local(l);
    for &b in &root_own {
        let bb = &work.blocks[b.index()];
        let mut ctx = EmitCtx::new(&mut out, fwd_blocks[&b], bb.terminator.span());
        ctx.assign(Place::local(top_took_block[&b]), Rvalue::Use(Operand::Const(ConstValue::Bool(true))));
        emit_block_stmts_fwd(&mctx, b, &write_scalar, &mut ctx);
        if b == mctx.exit_bb {
            ctx.assign(Place::local(mctx.saved_ret), Rvalue::Use(Operand::copy_local(map_local(mctx.ret_local))));
            if let Some(&ret_adj) = adj_local.get(&mctx.ret_local) {
                let seed_op = match mctx.seed_param {
                    Some(sp) => Operand::copy_local(sp),
                    None => Operand::Const(scalar_one(&work.ret_ty).unwrap_or(ConstValue::F64(1.0))),
                };
                ctx.assign(Place::local(ret_adj), Rvalue::Use(seed_op));
            }
            let end = ctx.cur_bb;
            ctx.func.blocks[end.index()].set_term(Terminator::Goto(rev_start_bb));
        } else {
            let cur = ctx.cur_bb;
            emit_routed_term(ctx.func, cur, &bb.terminator, &map_local, &|_, s| route_top(s));
        }
    }

    // 8. Reverse top-level DAG pass (exact reverse topological order with `took` guards).
    let mut cur = rev_start_bb;
    for &n in root_topo.iter().rev() {
        let run_bb = out.add_block();
        let next_bb = out.add_block();
        let cond = match n {
            ScopeNode::Block(b) => Operand::copy_local(top_took_block[&b]),
            ScopeNode::Loop(i) => Operand::copy_local(top_took_loop[&i]),
        };
        out.blocks[cur.index()].set_term(Terminator::Branch {
            cond,
            then_block: run_bb,
            else_block: next_bb,
            span,
        });
        match n {
            ScopeNode::Block(b) => {
                let mut ctx = EmitCtx::new(&mut out, run_bb, span);
                emit_rev_block(&mctx, b, &|sid| scalar_saved.get(&sid).copied().map(Operand::copy_local), &mut ctx);
                let end = ctx.cur_bb;
                ctx.func.blocks[end.index()].set_term(Terminator::Goto(next_bb));
            }
            ScopeNode::Loop(i) => {
                let lp = &loop_plans[i];
                let mut ctx = EmitCtx::new(&mut out, run_bb, span);
                restore_live_state(&mctx, lp, Place::local(lp.entry_snap.expect("top snap")), &mut ctx);
                let restore_end = ctx.cur_bb;
                let rev_entry = emit_loop_reverse_with_replay(&mctx, i, next_bb, ctx.func);
                let fwd_entry = emit_loop_checkpointed_forward(&mctx, i, rev_entry, ctx.func);
                ctx.func.blocks[restore_end.index()].set_term(Terminator::Goto(fwd_entry));
            }
        }
        cur = next_bb;
    }
    out.blocks[cur.index()].set_term(Terminator::Goto(epilogue_bb));

    let mut ectx = EmitCtx::new(&mut out, epilogue_bb, span);
    let ret_val = emit_pack_return(module, work, plan, saved_ret, &adj_local, &|l| l, &grad_tys, &mut ectx);
    let end = ectx.cur_bb;
    ectx.func.blocks[end.index()].set_term(Terminator::Return {
        value: Operand::copy_local(ret_val),
        span,
    });

    let func_id = module.add_function(out);
    Ok(AutodiffReport {
        func_id,
        func_name: gen_name.to_owned(),
        primal_func_id: orig.id,
        ret_diff_ty: tmap.value_tangent_type(module, &work.ret_ty),
        stats: AutodiffStats {
            mode: options.mode,
            memory_budget: options.memory_budget,
            estimated_tape_bytes: total_actual_bytes,
            checkpoint_slots: total_cp_slots,
            window_iters: max_win_iters,
            checkpointed_loops: n_loops,
            taped_loops: 0,
            recomputed_locals: total_recomputed,
            stored_values,
            active_params: plan.active_params.clone(),
            tape_is_stack_only: true,
        },
    })
}
