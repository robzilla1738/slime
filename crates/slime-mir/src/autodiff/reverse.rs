//! Reverse-mode Vector-Jacobian Product (VJP) and scalar gradient (`grad`) MIR transformer.
//!
//! Generates:
//! - Acyclic functions: pure stack-local reverse pass (zero heap allocations, zero tape pushes).
//! - Cyclic functions under [`MemoryBudget::Unlimited`]: per-block bundled `Columns<Frame>`
//!   tapes plus minimal predecessor tags only on multi-predecessor merge/header blocks.
//! - Cyclic single-loop functions under [`MemoryBudget::Bytes`]: fixed-size stack checkpoint
//!   and replay window arrays using online stride-doubling checkpoint compaction (exact,
//!   zero heap allocation, strictly bounded to `<= budget` bytes).

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    AggregateKind, ConstValue, Function, LocalDecl, Module, Operand, Place, Rvalue, Statement,
    Terminator,
};
use crate::span::Span;
use crate::types::{BlockId, ElemTypeId, FieldDef, FuncId, LocalId, StructDef, StructId, Type};

use super::cfg::{
    analyze_cfg, inline_direct_callees, is_checkpointable_loop,
    normalize_single_exit, record_stmt_defs, record_term_defs, CfgInfo, NaturalLoop,
};
use super::derivatives::{emit_reverse_intrinsic, EmitCtx};
use super::effects::{compute_activity, DiffPlan};
use super::types::{emit_zero_value, scalar_one, TangentMap};
use super::{AutodiffError, AutodiffOptions, AutodiffReport, AutodiffStats, DiffMode, MemoryBudget};

mod analysis;
mod borrow;
mod checkpoint;
mod checkpoint_borrow;
mod checkpoint_multi;
mod control;
mod counted;
mod join;
mod emit;
mod general;
mod scalar;

use self::analysis::{record_stmt_reads, record_term_reads};
use self::checkpoint::build_checkpointed_reverse;
use self::checkpoint_multi::build_multi_checkpointed_reverse;
use self::general::build_general_reverse;

/// What primal values a single active statement needs preserved for its reverse rule.
#[derive(Clone, Debug)]
struct SavedNeed {
    /// New slots captured at forward execution time.
    slots: Vec<(usize, Type, SavedExpr)>,
    /// Operand roles reusing an earlier slot captured in the same basic block before mutation.
    reused: Vec<(SavedRole, usize)>,
}

#[derive(Clone, Copy, Debug)]
enum SavedRole {
    Lhs,
    Rhs,
    Unary,
    IndexLocal(LocalId),
}

#[derive(Clone, Debug)]
enum SavedExpr {
    /// Left-hand operand of a binary op before the statement overwrites `place`.
    Lhs(Operand),
    /// Right-hand operand of a binary op before the statement overwrites `place`.
    Rhs(Operand),
    /// Unary or intrinsic input operand before the statement overwrites `place`.
    Unary(Operand),
    /// Output produced by the statement itself (e.g., `exp(x)`, `div`, `sqrt`, `tan`, `pow`).
    Result(Place),
    /// Dynamic index local used inside a `Place` projection.
    IndexLocal(LocalId),
}

/// Explicitly tagged saved values for one reverse statement (never positional!).
#[derive(Default)]
struct SavedBundle {
    lhs: Option<Operand>,
    rhs: Option<Operand>,
    unary: Option<Operand>,
    result: Option<Operand>,
    indices: BTreeMap<LocalId, Operand>,
}

impl SavedBundle {
    fn from_need(need: Option<&SavedNeed>, load: &impl Fn(usize) -> Option<Operand>) -> Self {
        let mut out = Self::default();
        if let Some(n) = need {
            for (slot_id, _, sexpr) in &n.slots {
                if let Some(op) = load(*slot_id) {
                    match sexpr {
                        SavedExpr::Lhs(_) => out.lhs = Some(op),
                        SavedExpr::Rhs(_) => out.rhs = Some(op),
                        SavedExpr::Unary(_) => out.unary = Some(op),
                        SavedExpr::Result(_) => out.result = Some(op),
                        SavedExpr::IndexLocal(il) => {
                            out.indices.insert(*il, op);
                        }
                    }
                }
            }
            for &(role, slot_id) in &n.reused {
                if let Some(op) = load(slot_id) {
                    match role {
                        SavedRole::Lhs => out.lhs = Some(op),
                        SavedRole::Rhs => out.rhs = Some(op),
                        SavedRole::Unary => out.unary = Some(op),
                        SavedRole::IndexLocal(il) => {
                            out.indices.insert(il, op);
                        }
                    }
                }
            }
        }
        out
    }
}

type BlockTape = (LocalId, StructId, BTreeMap<usize, u32>, Vec<Type>);

struct RevSetup {
    seed_param: Option<LocalId>,
    adj_local: BTreeMap<LocalId, LocalId>,
    col_view_adjs: BTreeMap<(LocalId, u32), LocalId>,
    local_offset: u32,
    adj_to_zero: Vec<LocalId>,
}

struct SaveCtx<'a> {
    work: &'a Function,
    cfg: &'a CfgInfo,
    written_in_block: &'a [BTreeSet<LocalId>],
    written_anywhere: &'a BTreeSet<LocalId>,
    entry_scalars: &'a BTreeSet<LocalId>,
    indirectly_mutated: &'a BTreeSet<LocalId>,
    always_tape_loops: bool,
}

impl<'a> SaveCtx<'a> {
    fn may_overwrite(&self, bid: BlockId, stmt_idx: usize, local: LocalId) -> bool {
        if self.indirectly_mutated.contains(&local) {
            return true;
        }
        if !self.written_anywhere.contains(&local) {
            return false;
        }
        if self.always_tape_loops && self.cfg.in_loop.contains(&bid) {
            return !self.entry_scalars.contains(&local);
        }
        let bb = &self.work.blocks[bid.index()];
        for s in &bb.stmts[stmt_idx..] {
            let mut defs = BTreeSet::new();
            record_stmt_defs(s, &mut defs);
            if defs.contains(&local) {
                return true;
            }
        }
        let mut tdefs = BTreeSet::new();
        record_term_defs(&bb.terminator, &mut tdefs);
        if tdefs.contains(&local) {
            return true;
        }
        let mut visited = BTreeSet::new();
        let mut stack = bb.terminator.successors();
        while let Some(next) = stack.pop() {
            if next.index() >= self.work.blocks.len() || !visited.insert(next) {
                continue;
            }
            if self.written_in_block[next.index()].contains(&local) {
                return true;
            }
            for s in self.work.blocks[next.index()].terminator.successors() {
                if !visited.contains(&s) {
                    stack.push(s);
                }
            }
        }
        false
    }
}

/// Per-block reverse-mode local analysis enabling zero-copy cotangents, dead-zero elision,
/// and safe single-def/single-use adjoint aliasing.
struct RevBlockInfo {
    /// Plain non-param, non-borrowed, non-`ret_local` locals referenced only in block `b`
    /// and defined before their first read in `b`.
    block_local_adjs: BTreeMap<BlockId, BTreeSet<LocalId>>,
    /// Count of writes and reads per plain local (excluding params and `ret_local`).
    def_counts: BTreeMap<LocalId, usize>,
    use_counts: BTreeMap<LocalId, usize>,
    /// Locals whose address or subslice is borrowed anywhere in the function.
    borrowed_locals: BTreeSet<LocalId>,
}

/// Mutable per-block reverse emission state.
struct RevBlockState<'a> {
    info: &'a RevBlockInfo,
    bb_stmts: &'a [Statement],
    cur_si: usize,
    cur_block_locals: &'a BTreeSet<LocalId>,
    /// Adjoint locals currently known logically zero at this reverse program point.
    zero_adjs: BTreeSet<LocalId>,
    /// Flat path-compressed adjoint aliases `src_adj -> (root_adj, preserve_on_release)`.
    aliases: BTreeMap<LocalId, (LocalId, bool)>,
}

impl<'a> RevBlockState<'a> {
    fn resolve_adj(&self, aid: LocalId) -> LocalId {
        self.aliases.get(&aid).map_or(aid, |&(root, _)| root)
    }

    fn resolve_alias_entry(&self, aid: LocalId) -> (LocalId, bool) {
        self.aliases.get(&aid).copied().unwrap_or((aid, false))
    }

    fn can_alias_across(&self, src_l: LocalId, dst_l: LocalId) -> bool {
        for j in (0..self.cur_si).rev() {
            let s = &self.bb_stmts[j];
            let mut defs = BTreeSet::new();
            record_stmt_defs(s, &mut defs);
            if defs.contains(&src_l) {
                return true;
            }
            if defs.contains(&dst_l) {
                return false;
            }
            let mut reads = Vec::new();
            record_stmt_reads(s, &mut reads);
            if reads.contains(&dst_l) {
                return false;
            }
        }
        false
    }

    fn finish_dst(&mut self, module: &Module, ctx: &mut EmitCtx<'_>, raw_dst_adj: LocalId, dst_adj: LocalId, g_ty: &Type, span: Span) {
        let preserve = if raw_dst_adj != dst_adj {
            self.aliases.remove(&raw_dst_adj).is_some_and(|(_, p)| p)
        } else {
            false
        };
        if self.aliases.values().any(|&(root, _)| root == dst_adj) {
            return;
        }
        if preserve {
            return;
        }
        if self.cur_block_locals.contains(&dst_adj) {
            self.zero_adjs.insert(dst_adj);
        } else {
            let z = emit_zero_value(module, ctx.func, ctx.cur_bb, g_ty, span);
            ctx.assign(Place::local(dst_adj), Rvalue::Use(z));
            self.zero_adjs.insert(dst_adj);
        }
    }
}

/// Generates a reverse-mode VJP or scalar gradient function for `plan.root_func`.
pub fn build_reverse(
    module: &mut Module,
    root_id: FuncId,
    options: &AutodiffOptions,
    plan: &DiffPlan,
) -> Result<AutodiffReport, AutodiffError> {
    let orig = module.functions[root_id.index()].clone();
    let gen_name = options.generated_name.clone().unwrap_or_else(|| {
        let prefix = if options.mode == DiffMode::ReverseGrad {
            "__ad_grad_"
        } else {
            "__ad_vjp_"
        };
        format!("{prefix}{}", orig.name)
    });

    let mut tmap = TangentMap::new();
    if let Some(intr) = orig.intrinsic.clone() {
        return build_intrinsic_reverse(module, &orig, &intr, &gen_name, options, plan, &mut tmap);
    }

    // Inline active non-recursive callees into a scratch clone so reverse mode handles
    // arbitrary call graphs without cross-call tape plumbing.
    let mut work = orig.clone();
    inline_direct_callees(module, &mut work)?;
    if options.memory_budget == MemoryBudget::Unlimited {
        counted::flatten_short(&mut work);
        control::flatten_series(&mut work);
    }
    let (ret_local, exit_bb) = normalize_single_exit(&mut work);
    let mut cfg = analyze_cfg(&work);

    if !cfg.loops.is_empty()
        && matches!(options.memory_budget, MemoryBudget::Bytes(_))
        && promote_mut_ref_params(&mut work, &cfg, exit_bb)
    {
        cfg = analyze_cfg(&work);
    }

    let param_active: Vec<bool> = (0..work.param_count)
        .map(|i| plan.active_params.contains(&i))
        .collect();
    let activity = compute_activity(module, &work, &param_active, &tmap);
    let active_locals = &activity.active_locals;

    // Decide whether bounded checkpointing applies: single value-state loop uses the
    // dedicated fast path; multi-loop, nested-loop, immutable `ColumnsView`, and
    // non-escaping single-block local borrow loops use `build_multi_checkpointed_reverse`.
    if !cfg.loops.is_empty() && matches!(options.memory_budget, MemoryBudget::Bytes(_)) {
        if let Some(lp) = cfg.loops.iter().find(|lp| loop_mutates_borrowed_state(&work, lp)) {
            return Err(AutodiffError::new(
                "E_AD_BUDGET_EXCEEDED",
                format!(
                    "loop at block {} mutates borrowed Ref/Slice state; bounded checkpointing requires value loop state",
                    lp.header.0
                ),
                &orig.name,
                orig.span,
            ));
        }
        let has_col_or_borrow_alias = plan.active_params.iter().any(|&i| {
            matches!(work.locals[i].ty, Type::ColumnsView { .. })
        }) || work.blocks.iter().any(|bb| {
            cfg.reachable[bb.id.index()]
                && bb.stmts.iter().any(|s| {
                    matches!(
                        s,
                        Statement::Assign {
                            place,
                            rvalue: Rvalue::Borrow { .. } | Rvalue::Subslice { .. } | Rvalue::ColumnsViewField { .. },
                            ..
                        } if active_locals.contains(&place.local)
                    )
                })
        });
        let emit = if !has_col_or_borrow_alias && cfg.loops.len() == 1 && is_checkpointable_loop(&cfg, &cfg.loops[0]) {
            build_checkpointed_reverse
        } else {
            build_multi_checkpointed_reverse
        };
        return emit(
            module,
            &orig,
            &work,
            ret_local,
            exit_bb,
            &cfg,
            active_locals,
            &gen_name,
            options,
            plan,
            &mut tmap,
        );
    }

    build_general_reverse(
        module,
        &orig,
        &work,
        ret_local,
        exit_bb,
        &cfg,
        active_locals,
        &gen_name,
        options,
        plan,
        &mut tmap,
    )
}

fn build_intrinsic_reverse(
    module: &mut Module,
    orig: &Function,
    intr: &crate::ir::MirIntrinsic,
    gen_name: &str,
    options: &AutodiffOptions,
    plan: &DiffPlan,
    tmap: &mut TangentMap,
) -> Result<AutodiffReport, AutodiffError> {
    let span = orig.span;
    let ty = orig.ret_ty.clone();
    let ret_ty = Type::Tuple(vec![ty.clone(), ty.clone()]);
    let mut out = Function::new(gen_name.to_owned(), ret_ty.clone(), span);
    out.is_pub = orig.is_pub;
    out.is_fast_math = orig.is_fast_math;

    let x_p = out.add_param("x", ty.clone(), false, span);
    let seed = if options.mode == DiffMode::Reverse {
        Operand::copy_local(out.add_param("seed", ty.clone(), false, span))
    } else {
        Operand::Const(scalar_one(&ty).unwrap_or(ConstValue::F64(1.0)))
    };

    let entry = out.add_block();
    let after_call = out.add_block();
    let y = out.add_local("__ad_py", ty.clone(), true, span);
    out.blocks[entry.index()].set_term(Terminator::Call {
        callee: Operand::FuncRef(orig.id),
        args: vec![Operand::copy_local(x_p)],
        dst: Some(Place::local(y)),
        next: after_call,
        span,
    });
    let mut ctx = EmitCtx::new(&mut out, after_call, span);
    let dx = emit_reverse_intrinsic(&mut ctx, intr, &ty, Operand::copy_local(x_p), seed).ok_or_else(|| {
        AutodiffError::new(
            "E_AD_UNSUPPORTED_OP",
            format!(
                "intrinsic `{}` has no reverse derivative rule",
                crate::ops::table::intrinsic_spec(intr).id
            ),
            &orig.name,
            span,
        )
    })?;
    let ret_v = ctx.assign_new(
        "__ad_ret",
        ret_ty,
        Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::copy_local(y), dx],
        },
    );
    let end = ctx.cur_bb;
    ctx.func.blocks[end.index()].set_term(Terminator::Return {
        value: Operand::copy_local(ret_v),
        span,
    });
    out.entry_block = entry;
    let func_id = module.add_function(out);
    let _ = tmap;
    Ok(AutodiffReport {
        func_id,
        func_name: gen_name.to_owned(),
        primal_func_id: orig.id,
        ret_diff_ty: Some(ty),
        stats: AutodiffStats {
            mode: options.mode,
            memory_budget: options.memory_budget,
            estimated_tape_bytes: 0,
            checkpoint_slots: 0,
            window_iters: 0,
            checkpointed_loops: 0,
            taped_loops: 0,
            recomputed_locals: 0,
            stored_values: 0,
            active_params: plan.active_params.clone(),
            tape_is_stack_only: true,
        },
    })
}

fn block_local_value_borrows(func: &Function, lp: &NaturalLoop) -> BTreeSet<(BlockId, LocalId)> {
    // Locals assigned inside `b` exclusively from `Rvalue::Borrow { mutable: true, place: src }`
    // of a non-borrow value local with no dynamic index projection, and never used outside `b`.
    let mut defs_in_blk: BTreeMap<(BlockId, LocalId), usize> = BTreeMap::new();
    let mut valid_def: BTreeSet<(BlockId, LocalId)> = BTreeSet::new();
    let mut used_blocks: BTreeMap<LocalId, BTreeSet<BlockId>> = BTreeMap::new();
    for bb in &func.blocks {
        for stmt in &bb.stmts {
            let mut reads = Vec::new();
            record_stmt_reads(stmt, &mut reads);
            for l in reads {
                used_blocks.entry(l).or_default().insert(bb.id);
            }
            if let Statement::Assign { place, rvalue, .. } = stmt {
                used_blocks.entry(place.local).or_default().insert(bb.id);
                if place.is_plain_local() && lp.body.contains(&bb.id) {
                    *defs_in_blk.entry((bb.id, place.local)).or_default() += 1;
                    if let Rvalue::Borrow { mutable: true, place: src } = rvalue {
                        let sty = &func.locals[src.local.index()].ty;
                        if !sty.is_scoped_borrow()
                            && !matches!(sty, Type::Table(_) | Type::Columns(_))
                            && !src.projections.iter().any(|p| matches!(p, crate::ir::Projection::Index(_)))
                        {
                            valid_def.insert((bb.id, place.local));
                        }
                    }
                }
            }
        }
        let mut tdefs = BTreeSet::new();
        record_term_defs(&bb.terminator, &mut tdefs);
        for l in tdefs {
            used_blocks.entry(l).or_default().insert(bb.id);
        }
        let mut treads = Vec::new();
        record_term_reads(&bb.terminator, &mut treads);
        for l in treads {
            used_blocks.entry(l).or_default().insert(bb.id);
        }
    }
    valid_def
        .into_iter()
        .filter(|&(b, l)| {
            defs_in_blk.get(&(b, l)).copied() == Some(1)
                && used_blocks.get(&l).is_none_or(|bs| bs.len() <= 1 && bs.iter().all(|&ub| ub == b))
        })
        .collect()
}

fn place_uses_leading_deref(p: &Place, target: LocalId) -> bool {
    p.local != target || matches!(p.projections.first(), Some(crate::ir::Projection::Deref))
}

fn op_uses_ref_safely(op: &Operand, target: LocalId) -> bool {
    match op {
        Operand::Copy(p) | Operand::Move(p) => place_uses_leading_deref(p, target),
        _ => true,
    }
}

fn promote_mut_ref_params(work: &mut Function, cfg: &CfgInfo, exit_bb: BlockId) -> bool {
    let mut candidates = Vec::new();
    for pidx in 0..work.param_count {
        let p = LocalId(pidx as u32);
        let Type::Ref { mutable: true, inner } = &work.locals[pidx].ty else {
            continue;
        };
        if inner.is_scoped_borrow() {
            continue;
        }
        let mutated_in_loop = cfg.loops.iter().any(|lp| {
            lp.body.iter().any(|&b| {
                let bb = &work.blocks[b.index()];
                bb.stmts.iter().any(|s| match s {
                    Statement::Assign { place, .. } => place.local == p && !place.projections.is_empty(),
                    Statement::Swap { a, b: bp, .. } => {
                        (a.local == p && !a.projections.is_empty())
                            || (bp.local == p && !bp.projections.is_empty())
                    }
                    _ => false,
                }) || matches!(
                    &bb.terminator,
                    Terminator::Call { dst: Some(d), .. } if d.local == p && !d.projections.is_empty()
                )
            })
        });
        if !mutated_in_loop {
            continue;
        }
        let safe_everywhere = work.blocks.iter().all(|bb| {
            let stmts_ok = bb.stmts.iter().all(|s| match s {
                Statement::Assign { place, rvalue, .. } => {
                    place_uses_leading_deref(place, p)
                        && match rvalue {
                            Rvalue::Use(o) | Rvalue::Cast { operand: o, .. } | Rvalue::UnaryOp { operand: o, .. } | Rvalue::HandleParts(o) => {
                                op_uses_ref_safely(o, p)
                            }
                            Rvalue::BinaryOp { lhs, rhs, .. } => op_uses_ref_safely(lhs, p) && op_uses_ref_safely(rhs, p),
                            Rvalue::Aggregate { operands, .. } => operands.iter().all(|o| op_uses_ref_safely(o, p)),
                            Rvalue::Borrow { place: src, .. }
                            | Rvalue::EnumTag(src)
                            | Rvalue::Len(src)
                            | Rvalue::TableLen { table: src }
                            | Rvalue::BufferCapacity { table: src }
                            | Rvalue::TableMetric { table: src, .. }
                            | Rvalue::BufferView { table: src, .. }
                            | Rvalue::FreezeBuffer { table: src }
                            | Rvalue::ColumnsLen { columns: src }
                            | Rvalue::ColumnsCap { columns: src }
                            | Rvalue::ColumnsProject { columns: src, .. }
                            | Rvalue::ColumnsViewLen { view: src }
                            | Rvalue::ColumnsViewField { view: src, .. } => place_uses_leading_deref(src, p),
                            Rvalue::Subslice { place: src, start, end, .. } => {
                                place_uses_leading_deref(src, p)
                                    && op_uses_ref_safely(start, p)
                                    && op_uses_ref_safely(end, p)
                            }
                            Rvalue::SliceOffset { base, sub } => {
                                place_uses_leading_deref(base, p) && place_uses_leading_deref(sub, p)
                            }
                            Rvalue::TableContains { table, handle } | Rvalue::TableGet { table, handle } => {
                                place_uses_leading_deref(table, p) && op_uses_ref_safely(handle, p)
                            }
                            Rvalue::TableGetAt { table, dense_index } | Rvalue::TableHandleAt { table, dense_index } => {
                                place_uses_leading_deref(table, p) && op_uses_ref_safely(dense_index, p)
                            }
                            Rvalue::ColumnsGetAt { columns, index } => {
                                place_uses_leading_deref(columns, p) && op_uses_ref_safely(index, p)
                            }
                            Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => true,
                            Rvalue::TableNew { .. }
                            | Rvalue::TableInsert { .. }
                            | Rvalue::TableTryInsert { .. }
                            | Rvalue::TableGetMut { .. }
                            | Rvalue::ColumnsNew { .. }
                            | Rvalue::ColumnsTryPush { .. }
                            | Rvalue::TableIntoColumns { .. }
                            | Rvalue::ColumnsIntoTable { .. }
                            | Rvalue::Alloc { .. } => false,
                        }
                }
                Statement::Swap { a, b: bp, .. } => {
                    place_uses_leading_deref(a, p) && place_uses_leading_deref(bp, p)
                }
                Statement::Assert { cond, .. } => op_uses_ref_safely(cond, p),
                Statement::Print { value: Some(v), .. } => op_uses_ref_safely(v, p),
                Statement::CapabilityCall { args, .. } => args.iter().all(|a| op_uses_ref_safely(a, p)),
                _ => true,
            });
            let term_ok = match &bb.terminator {
                Terminator::Branch { cond, .. } => op_uses_ref_safely(cond, p),
                Terminator::SwitchInt { discr, .. } => op_uses_ref_safely(discr, p),
                Terminator::Return { value, .. } => op_uses_ref_safely(value, p),
                Terminator::Call { args, dst, .. } => {
                    args.iter().all(|a| op_uses_ref_safely(a, p))
                        && dst.as_ref().is_none_or(|d| place_uses_leading_deref(d, p))
                }
                _ => true,
            };
            stmts_ok && term_ok
        });
        if safe_everywhere {
            candidates.push((p, (**inner).clone(), work.locals[pidx].name.clone(), work.locals[pidx].span));
        }
    }
    if candidates.is_empty() {
        return false;
    }

    let rewrite_place = |pl: &mut Place, p: LocalId, shadow: LocalId| {
        if pl.local == p && matches!(pl.projections.first(), Some(crate::ir::Projection::Deref)) {
            pl.local = shadow;
            pl.projections.remove(0);
        }
    };
    let rewrite_op = |op: &mut Operand, p: LocalId, shadow: LocalId| {
        if let Operand::Copy(pl) | Operand::Move(pl) = op {
            rewrite_place(pl, p, shadow);
        }
    };

    let mut promoted = Vec::with_capacity(candidates.len());
    for (p, inner_ty, name, span) in candidates {
        let shadow = work.add_local(format!("__ad_ref_val_{name}"), inner_ty, true, span);
        for bb in &mut work.blocks {
            for stmt in &mut bb.stmts {
                match stmt {
                    Statement::Assign { place, rvalue, .. } => {
                        rewrite_place(place, p, shadow);
                        match rvalue {
                            Rvalue::Use(o) | Rvalue::Cast { operand: o, .. } | Rvalue::UnaryOp { operand: o, .. } | Rvalue::HandleParts(o) => {
                                rewrite_op(o, p, shadow);
                            }
                            Rvalue::BinaryOp { lhs, rhs, .. } => {
                                rewrite_op(lhs, p, shadow);
                                rewrite_op(rhs, p, shadow);
                            }
                            Rvalue::Aggregate { operands, .. } => {
                                for o in operands {
                                    rewrite_op(o, p, shadow);
                                }
                            }
                            Rvalue::Borrow { place: src, .. }
                            | Rvalue::EnumTag(src)
                            | Rvalue::Len(src)
                            | Rvalue::TableLen { table: src }
                            | Rvalue::BufferCapacity { table: src }
                            | Rvalue::TableMetric { table: src, .. }
                            | Rvalue::BufferView { table: src, .. }
                            | Rvalue::FreezeBuffer { table: src }
                            | Rvalue::ColumnsLen { columns: src }
                            | Rvalue::ColumnsCap { columns: src }
                            | Rvalue::ColumnsProject { columns: src, .. }
                            | Rvalue::ColumnsViewLen { view: src }
                            | Rvalue::ColumnsViewField { view: src, .. } => rewrite_place(src, p, shadow),
                            Rvalue::Subslice { place: src, start, end, .. } => {
                                rewrite_place(src, p, shadow);
                                rewrite_op(start, p, shadow);
                                rewrite_op(end, p, shadow);
                            }
                            Rvalue::SliceOffset { base, sub } => {
                                rewrite_place(base, p, shadow);
                                rewrite_place(sub, p, shadow);
                            }
                            Rvalue::TableContains { table, handle } | Rvalue::TableGet { table, handle } => {
                                rewrite_place(table, p, shadow);
                                rewrite_op(handle, p, shadow);
                            }
                            Rvalue::TableGetAt { table, dense_index } | Rvalue::TableHandleAt { table, dense_index } => {
                                rewrite_place(table, p, shadow);
                                rewrite_op(dense_index, p, shadow);
                            }
                            Rvalue::ColumnsGetAt { columns, index } => {
                                rewrite_place(columns, p, shadow);
                                rewrite_op(index, p, shadow);
                            }
                            Rvalue::StaticBytes(_)
                            | Rvalue::ReadGlobal(_)
                            | Rvalue::TableNew { .. }
                            | Rvalue::TableInsert { .. }
                            | Rvalue::TableTryInsert { .. }
                            | Rvalue::TableGetMut { .. }
                            | Rvalue::ColumnsNew { .. }
                            | Rvalue::ColumnsTryPush { .. }
                            | Rvalue::TableIntoColumns { .. }
                            | Rvalue::ColumnsIntoTable { .. }
                            | Rvalue::Alloc { .. } => {}
                        }
                    }
                    Statement::Swap { a, b, .. } => {
                        rewrite_place(a, p, shadow);
                        rewrite_place(b, p, shadow);
                    }
                    Statement::Assert { cond, .. } => rewrite_op(cond, p, shadow),
                    Statement::Print { value: Some(v), .. } => rewrite_op(v, p, shadow),
                    Statement::CapabilityCall { args, .. } => {
                        for a in args {
                            rewrite_op(a, p, shadow);
                        }
                    }
                    _ => {}
                }
            }
            match &mut bb.terminator {
                Terminator::Branch { cond, .. } => rewrite_op(cond, p, shadow),
                Terminator::SwitchInt { discr, .. } => rewrite_op(discr, p, shadow),
                Terminator::Return { value, .. } => rewrite_op(value, p, shadow),
                Terminator::Call { args, dst, .. } => {
                    for a in args {
                        rewrite_op(a, p, shadow);
                    }
                    if let Some(d) = dst {
                        rewrite_place(d, p, shadow);
                    }
                }
                _ => {}
            }
        }
        promoted.push((p, shadow, span));
    }

    // Prepend entry block to snapshot `*p -> shadow` strictly before any loop header.
    let old_entry = work.entry_block;
    let pre = work.add_block();
    for &(p, shadow, span) in &promoted {
        work.blocks[pre.index()].push(Statement::Assign {
            place: Place::local(shadow),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref())),
            span,
        });
    }
    work.blocks[pre.index()].set_term(Terminator::Goto(old_entry));
    work.entry_block = pre;

    // Write final shadow values back to `*p` once in `exit_bb` (outside all loops).
    for &(p, shadow, span) in &promoted {
        work.blocks[exit_bb.index()].push(Statement::Assign {
            place: Place::local(p).deref(),
            rvalue: Rvalue::Use(Operand::copy_local(shadow)),
            span,
        });
    }
    true
}

fn write_only_mut_slices_in_loop(func: &Function, lp: &NaturalLoop) -> BTreeSet<LocalId> {
    let mut candidates = BTreeSet::new();
    for pidx in 0..func.param_count {
        let p = LocalId(pidx as u32);
        if !matches!(func.locals[pidx].ty, Type::Slice { mutable: true, .. }) {
            continue;
        }
        let mut ok = true;
        for &b in &lp.body {
            let bb = &func.blocks[b.index()];
            for stmt in &bb.stmts {
                match stmt {
                    Statement::Assign { place, rvalue, .. } => {
                        if place.local == p
                            && (place.projections.is_empty()
                                || !matches!(place.projections.first(), Some(crate::ir::Projection::Index(_)))
                                || place.projections.iter().any(|pr| matches!(pr, crate::ir::Projection::Deref)))
                        {
                            ok = false;
                        }
                        // Allow `Rvalue::Len(p)` (metadata only); reject any element read or alias.
                        let is_len_only = matches!(rvalue, Rvalue::Len(rp) if rp.local == p && rp.is_plain_local());
                        if !is_len_only {
                            let mut reads = Vec::new();
                            record_stmt_reads(stmt, &mut reads);
                            if reads.contains(&p) {
                                ok = false;
                            }
                        }
                    }
                    Statement::Swap { a, b: bp, .. } => {
                        if a.local == p || bp.local == p {
                            ok = false;
                        }
                    }
                    _ => {
                        let mut reads = Vec::new();
                        record_stmt_reads(stmt, &mut reads);
                        if reads.contains(&p) {
                            ok = false;
                        }
                    }
                }
            }
            let mut treads = Vec::new();
            record_term_reads(&bb.terminator, &mut treads);
            if treads.contains(&p) {
                ok = false;
            }
            if matches!(&bb.terminator, Terminator::Call { dst: Some(d), .. } if d.local == p) {
                ok = false;
            }
        }
        if ok {
            candidates.insert(p);
        }
    }
    candidates
}

fn loop_mutates_borrowed_state(func: &Function, lp: &NaturalLoop) -> bool {
    let local_borrows = block_local_value_borrows(func, lp);
    let write_only_slices = write_only_mut_slices_in_loop(func, lp);
    for &b in &lp.body {
        let bb = &func.blocks[b.index()];
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, .. } => {
                    let ty = &func.locals[place.local.index()].ty;
                    if ty.is_scoped_borrow()
                        && !place.projections.is_empty()
                        && !local_borrows.contains(&(b, place.local))
                        && !write_only_slices.contains(&place.local)
                    {
                        return true;
                    }
                }
                Statement::Swap { a, b: bp, .. } => {
                    let a_bad = func.locals[a.local.index()].ty.is_scoped_borrow()
                        && !a.projections.is_empty()
                        && !local_borrows.contains(&(b, a.local));
                    let b_bad = func.locals[bp.local.index()].ty.is_scoped_borrow()
                        && !bp.projections.is_empty()
                        && !local_borrows.contains(&(b, bp.local));
                    if a_bad || b_bad {
                        return true;
                    }
                }
                _ => {}
            }
        }
        if let Terminator::Call { args, dst, .. } = &bb.terminator {
            if let Some(d) = dst {
                let ty = &func.locals[d.local.index()].ty;
                if ty.is_scoped_borrow()
                    && !d.projections.is_empty()
                    && !local_borrows.contains(&(b, d.local))
                {
                    return true;
                }
            }
            if args.iter().any(|a| {
                matches!(a, Operand::Copy(p) | Operand::Move(p)
                    if matches!(func.locals[p.local.index()].ty,
                        Type::Ref { mutable: true, .. }
                        | Type::Slice { mutable: true, .. }
                        | Type::ColumnsView { mutable: true, .. }))
            }) {
                return true;
            }
        }
    }
    false
}


fn add_columns_type(module: &mut Module, name: &str, elem_ty: Type) -> ElemTypeId {
    if let Some(existing) = module.table_types.iter().find(|t| t.name == name && t.elem_ty == elem_ty && t.buffer.is_none()) {
        return existing.id;
    }
    module.add_table_type(name.to_owned(), elem_ty)
}

fn add_frame_struct(module: &mut Module, name: String, field_tys: &[Type], span: Span) -> StructId {
    let fields: Vec<FieldDef> = field_tys
        .iter()
        .enumerate()
        .map(|(i, ty)| FieldDef {
            name: format!("s{i}"),
            ty: ty.clone(),
            span,
            default_value: None,
        })
        .collect();
    module.add_struct(StructDef {
        id: StructId(0),
        name,
        fields,
        is_copy: true,
        is_world: false,
        span,
    })
}

fn build_return_type(
    module: &mut Module,
    work: &Function,
    plan: &DiffPlan,
    tmap: &mut TangentMap,
) -> (Type, Vec<Type>) {
    let mut grad_tys = Vec::new();
    for &pidx in &plan.active_value_params {
        if let Some(dt) = tmap.value_tangent_type(module, &work.locals[pidx].ty) {
            grad_tys.push(dt);
        }
    }
    let grad_ret = match grad_tys.len() {
        0 => Type::Unit,
        1 => grad_tys[0].clone(),
        _ => Type::Tuple(grad_tys.clone()),
    };
    (Type::Tuple(vec![work.ret_ty.clone(), grad_ret]), grad_tys)
}

fn setup_reverse_params_and_adjoints(
    module: &mut Module,
    work: &Function,
    options: &AutodiffOptions,
    plan: &DiffPlan,
    tmap: &mut TangentMap,
    out: &mut Function,
    active_locals: &BTreeSet<LocalId>,
) -> RevSetup {
    let span = work.span;
    // 1. Original params.
    for p in work.locals.iter().take(work.param_count) {
        out.add_param(p.name.clone(), p.ty.clone(), p.mutable, p.span);
    }
    // 2. Explicit cotangent seed param for Reverse (VJP).
    let seed_param = if options.mode == DiffMode::Reverse {
        tmap.value_tangent_type(module, &work.ret_ty)
            .map(|rty| out.add_param("seed", rty, false, span))
    } else {
        None
    };
    // 3. Adjoint mutable buffer params for active Ref/Slice/ColumnsView params.
    let mut adj_local: BTreeMap<LocalId, LocalId> = BTreeMap::new();
    let mut col_view_adjs: BTreeMap<(LocalId, u32), LocalId> = BTreeMap::new();
    for &pidx in &plan.active_ref_params {
        let p = work.locals[pidx].clone();
        match &p.ty {
            Type::Ref { inner, .. } => {
                if let Some(d_inner) = tmap.value_tangent_type(module, inner) {
                    let aid = out.add_param(
                        format!("adj_{}", p.name),
                        Type::Ref { mutable: true, inner: Box::new(d_inner) },
                        true,
                        p.span,
                    );
                    adj_local.insert(p.id, aid);
                }
            }
            Type::Slice { elem, .. } => {
                if let Some(d_elem) = tmap.value_tangent_type(module, elem) {
                    let aid = out.add_param(
                        format!("adj_{}", p.name),
                        Type::Slice { mutable: true, elem: Box::new(d_elem) },
                        true,
                        p.span,
                    );
                    adj_local.insert(p.id, aid);
                }
            }
            Type::ColumnsView { elem_type, fields, .. } => {
                if let Some(tt) = module.table_types.get(elem_type.index()).cloned() {
                    let cols = module.soa_columns_for(&tt.elem_ty);
                    for (pos, &fi) in fields.iter().enumerate() {
                        if let Some((cname, cty)) = cols.get(fi as usize) {
                            if let Some(dcol) = tmap.value_tangent_type(module, cty) {
                                let aid = out.add_param(
                                    format!("adj_{}_{}", p.name, cname),
                                    Type::Slice { mutable: true, elem: Box::new(dcol) },
                                    true,
                                    p.span,
                                );
                                col_view_adjs.insert((p.id, pos as u32), aid);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let local_offset = (out.param_count - work.param_count) as u32;

    // 4. Original non-param locals.
    for l in work.locals.iter().skip(work.param_count) {
        out.locals.push(LocalDecl {
            id: LocalId(out.locals.len() as u32),
            is_temporary: l.is_temporary,
            name: l.name.clone(),
            ty: l.ty.clone(),
            mutable: true,
            span: l.span,
        });
    }

    // 5. Value adjoint locals for every active value param and active non-param local.
    let mut adj_to_zero = Vec::new();
    for (i, l) in work.locals.iter().enumerate() {
        let orig_l = LocalId(i as u32);
        if adj_local.contains_key(&orig_l) || !active_locals.contains(&orig_l) {
            continue;
        }
        if l.ty.is_scoped_borrow() {
            continue;
        }
        if let Some(dty) = tmap.value_tangent_type(module, &l.ty) {
            let aid = out.add_local(format!("adj_{}", l.name), dty, true, l.span);
            adj_local.insert(orig_l, aid);
            adj_to_zero.push(aid);
        }
    }
    RevSetup {
        seed_param,
        adj_local,
        col_view_adjs,
        local_offset,
        adj_to_zero,
    }
}
