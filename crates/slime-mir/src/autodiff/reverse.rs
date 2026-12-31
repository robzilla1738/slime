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
    AggregateKind, BinOp, ConstValue, Function, LocalDecl, Module, Operand, Place, Projection,
    Rvalue, Statement, Terminator, UnOp,
};
use crate::span::Span;
use crate::types::{BlockId, ElemTypeId, FieldDef, FuncId, LocalId, StructDef, StructId, Type};

use super::budget::{plan_loop_budget, storage_bytes, struct_abi_bytes, LoopStrategy};
use super::cfg::{
    analyze_cfg, inline_direct_callees, is_checkpointable_loop, loop_entry_live_locals,
    normalize_single_exit, record_stmt_defs, record_term_defs, CfgInfo, NaturalLoop,
};
use super::derivatives::{
    emit_reverse_binop, emit_reverse_cast, emit_reverse_intrinsic, emit_reverse_unop, fzero,
    EmitCtx,
};
use super::effects::{compute_activity, DiffPlan};
use super::types::{emit_accum_into, emit_zero_value, scalar_one, TangentMap};
use super::{AutodiffError, AutodiffOptions, AutodiffReport, AutodiffStats, DiffMode, MemoryBudget};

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
            return true;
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
    let (ret_local, exit_bb) = normalize_single_exit(&mut work);
    let cfg = analyze_cfg(&work);

    let param_active: Vec<bool> = (0..work.param_count)
        .map(|i| plan.active_params.contains(&i))
        .collect();
    let activity = compute_activity(module, &work, &param_active, &tmap);
    let active_locals = &activity.active_locals;

    // Decide whether bounded checkpointing applies to a single checkpointable loop.
    let has_loops = !cfg.loops.is_empty();
    let mut cp_plan_opt = None;
    let mut use_checkpoint = false;
    if has_loops {
        if let MemoryBudget::Bytes(limit) = options.memory_budget {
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
            if has_col_or_borrow_alias {
                return Err(AutodiffError::new(
                    "E_AD_BUDGET_EXCEEDED",
                    "bounded checkpointing requires value loop state without ColumnsView/Borrow/Subslice aliases",
                    &orig.name,
                    orig.span,
                ));
            }
            if cfg.loops.len() == 1 && is_checkpointable_loop(&cfg, &cfg.loops[0]) {
                let lp = &cfg.loops[0];
                if !loop_mutates_borrowed_state(&work, lp) {
                    let body_needs = collect_saved_needs(module, &work, &cfg, active_locals, true);
                    let (frame_bytes, state_bytes) = loop_frame_and_state_bytes(module, &work, lp, &body_needs);
                    let cp = plan_loop_budget(
                        options.memory_budget,
                        frame_bytes,
                        state_bytes,
                        true,
                        &orig.name,
                        orig.span,
                    )?;
                    if cp.peak_bytes > limit {
                        return Err(AutodiffError::new(
                            "E_AD_BUDGET_EXCEEDED",
                            format!("ABI-padded checkpoint + window ({} B) exceeds budget {limit} B", cp.peak_bytes),
                            &orig.name,
                            orig.span,
                        ));
                    }
                    cp_plan_opt = Some(cp);
                    use_checkpoint = true;
                } else {
                    return Err(AutodiffError::new(
                        "E_AD_BUDGET_EXCEEDED",
                        "loop mutates borrowed Ref/Slice state; bounded checkpointing requires value loop state",
                        &orig.name,
                        orig.span,
                    ));
                }
            } else {
                // Multi-loop/nested/irreducible CFG cannot guarantee bounded tape under strict budget.
                // Report honest ABI frame + state + scalar `iter_frame`/`exit_frame` accounting across loops.
                let needs = collect_saved_needs(module, &work, &cfg, active_locals, true);
                let mut total_frame_bytes = 0usize;
                let mut total_state_bytes = 0usize;
                for lp in &cfg.loops {
                    let (fb, sb) = loop_frame_and_state_bytes(module, &work, lp, &needs);
                    total_frame_bytes = total_frame_bytes.saturating_add(fb.max(4));
                    total_state_bytes = total_state_bytes.saturating_add(sb.max(4));
                }
                let min_multi_bytes = total_state_bytes.saturating_add(total_frame_bytes.saturating_mul(3));
                return Err(AutodiffError::new(
                    "E_AD_BUDGET_EXCEEDED",
                    format!(
                        "nested or multi-loop CFG ({} loops) requires unbounded tape (per-iter frames={total_frame_bytes} B, state={total_state_bytes} B, min checkpointed={min_multi_bytes} B incl. scalar iter_frame/exit_frame) under budget {:?}",
                        cfg.loops.len(),
                        options.memory_budget
                    ),
                    &orig.name,
                    orig.span,
                ));
            }
        }
    }

    if use_checkpoint {
        let cp = cp_plan_opt.ok_or_else(|| {
            AutodiffError::new("E_AD_INTERNAL", "missing checkpoint plan", &orig.name, orig.span)
        })?;
        return build_checkpointed_reverse(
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
            &cp,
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
    let dx = emit_reverse_intrinsic(&mut ctx, intr, &ty, Operand::copy_local(x_p), seed)
        .unwrap_or_else(|| fzero(&ty));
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

fn loop_frame_and_state_bytes(
    module: &Module,
    work: &Function,
    lp: &NaturalLoop,
    needs: &BTreeMap<BlockId, BTreeMap<usize, SavedNeed>>,
) -> (usize, usize) {
    let mut iter_field_tys = Vec::new();
    for b in topo_sort_subset(work, &lp.body, lp.header) {
        iter_field_tys.push(Type::Bool);
        for need in needs.get(&b).into_iter().flat_map(|m| m.values()) {
            for (_, ty, _) in &need.slots {
                iter_field_tys.push(ty.clone());
            }
        }
    }
    let frame_bytes = struct_abi_bytes(module, &iter_field_tys);
    let live = loop_entry_live_locals(work, lp);
    let mut cp_field_tys = vec![Type::U32];
    for l in live {
        cp_field_tys.push(work.locals[l.index()].ty.clone());
    }
    (frame_bytes, struct_abi_bytes(module, &cp_field_tys))
}

fn loop_mutates_borrowed_state(func: &Function, lp: &NaturalLoop) -> bool {
    for &b in &lp.body {
        let bb = &func.blocks[b.index()];
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, .. } => {
                    let ty = &func.locals[place.local.index()].ty;
                    if ty.is_scoped_borrow() && !place.projections.is_empty() {
                        return true;
                    }
                }
                Statement::Swap { a, b, .. }
                    if (func.locals[a.local.index()].ty.is_scoped_borrow() && !a.projections.is_empty())
                        || (func.locals[b.local.index()].ty.is_scoped_borrow() && !b.projections.is_empty()) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        if let Terminator::Call { args, dst, .. } = &bb.terminator {
            if let Some(d) = dst {
                let ty = &func.locals[d.local.index()].ty;
                if ty.is_scoped_borrow() && !d.projections.is_empty() {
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

fn record_place_reads(p: &Place, out: &mut Vec<LocalId>) {
    out.push(p.local);
    for pr in &p.projections {
        if let Projection::Index(idx) = pr {
            out.push(*idx);
        }
    }
}

fn record_op_reads(op: &Operand, out: &mut Vec<LocalId>) {
    if let Operand::Copy(p) | Operand::Move(p) = op {
        record_place_reads(p, out);
    }
}

fn record_stmt_reads(stmt: &Statement, out: &mut Vec<LocalId>) {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            for pr in &place.projections {
                if let Projection::Index(idx) = pr {
                    out.push(*idx);
                }
            }
            match rvalue {
                Rvalue::Use(o) | Rvalue::Cast { operand: o, .. } | Rvalue::UnaryOp { operand: o, .. } | Rvalue::HandleParts(o) => record_op_reads(o, out),
                Rvalue::BinaryOp { lhs, rhs, .. } => {
                    record_op_reads(lhs, out);
                    record_op_reads(rhs, out);
                }
                Rvalue::Aggregate { operands, .. } => {
                    for o in operands {
                        record_op_reads(o, out);
                    }
                }
                Rvalue::Borrow { place: p, .. } | Rvalue::EnumTag(p) | Rvalue::Len(p) | Rvalue::TableLen { table: p } | Rvalue::BufferView { table: p, .. } | Rvalue::FreezeBuffer { table: p } | Rvalue::ColumnsLen { columns: p } | Rvalue::ColumnsCap { columns: p } | Rvalue::ColumnsProject { columns: p, .. } | Rvalue::ColumnsViewLen { view: p } | Rvalue::ColumnsViewField { view: p, .. } => record_place_reads(p, out),
                Rvalue::Subslice { place: p, start, end, .. } => {
                    record_place_reads(p, out);
                    record_op_reads(start, out);
                    record_op_reads(end, out);
                }
                Rvalue::SliceOffset { base, sub } => {
                    record_place_reads(base, out);
                    record_place_reads(sub, out);
                }
                Rvalue::TableContains { table, handle } | Rvalue::TableGet { table, handle } => {
                    record_place_reads(table, out);
                    record_op_reads(handle, out);
                }
                Rvalue::TableGetAt { table, dense_index } | Rvalue::TableHandleAt { table, dense_index } => {
                    record_place_reads(table, out);
                    record_op_reads(dense_index, out);
                }
                Rvalue::ColumnsGetAt { columns, index } => {
                    record_place_reads(columns, out);
                    record_op_reads(index, out);
                }
                _ => {}
            }
        }
        Statement::Swap { a, b, .. } => {
            record_place_reads(a, out);
            record_place_reads(b, out);
        }
        Statement::Assert { cond, .. } => record_op_reads(cond, out),
        Statement::Print { value: Some(v), .. } => record_op_reads(v, out),
        Statement::CapabilityCall { args, .. } => {
            for a in args {
                record_op_reads(a, out);
            }
        }
        _ => {}
    }
}

fn record_term_reads(term: &Terminator, out: &mut Vec<LocalId>) {
    match term {
        Terminator::Branch { cond, .. } => record_op_reads(cond, out),
        Terminator::SwitchInt { discr, .. } => record_op_reads(discr, out),
        Terminator::Return { value, .. } => record_op_reads(value, out),
        Terminator::Call { args, dst, .. } => {
            for a in args {
                record_op_reads(a, out);
            }
            if let Some(d) = dst {
                for pr in &d.projections {
                    if let Projection::Index(idx) = pr {
                        out.push(*idx);
                    }
                }
            }
        }
        _ => {}
    }
}

fn analyze_rev_block_info(
    work: &Function,
    cfg: &CfgInfo,
    ret_local: LocalId,
    active_locals: &BTreeSet<LocalId>,
    adj_local: &BTreeMap<LocalId, LocalId>,
) -> RevBlockInfo {
    let mut borrowed: BTreeSet<LocalId> = BTreeSet::new();
    let mut blocks_touching: BTreeMap<LocalId, BTreeSet<BlockId>> = BTreeMap::new();
    let mut term_locals: BTreeSet<LocalId> = BTreeSet::new();
    let mut def_counts: BTreeMap<LocalId, usize> = BTreeMap::new();
    let mut use_counts: BTreeMap<LocalId, usize> = BTreeMap::new();

    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        for s in &bb.stmts {
            if let Statement::Assign { rvalue: Rvalue::Borrow { place: src, .. } | Rvalue::Subslice { place: src, .. }, .. } = s {
                borrowed.insert(src.local);
            }
            let mut reads = Vec::new();
            record_stmt_reads(s, &mut reads);
            for l in reads {
                blocks_touching.entry(l).or_default().insert(bb.id);
                *use_counts.entry(l).or_insert(0) += 1;
            }
            let mut defs = BTreeSet::new();
            record_stmt_defs(s, &mut defs);
            for l in defs {
                blocks_touching.entry(l).or_default().insert(bb.id);
                *def_counts.entry(l).or_insert(0) += 1;
            }
        }
        let mut t_reads = Vec::new();
        record_term_reads(&bb.terminator, &mut t_reads);
        for l in t_reads {
            blocks_touching.entry(l).or_default().insert(bb.id);
            term_locals.insert(l);
            *use_counts.entry(l).or_insert(0) += 1;
        }
        if let Terminator::Call { dst: Some(d), .. } = &bb.terminator {
            blocks_touching.entry(d.local).or_default().insert(bb.id);
            term_locals.insert(d.local);
            *def_counts.entry(d.local).or_insert(0) += 1;
        }
    }

    let mut block_local_adjs: BTreeMap<BlockId, BTreeSet<LocalId>> = BTreeMap::new();
    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        let mut seen_def: BTreeSet<LocalId> = BTreeSet::new();
        let mut read_before_def: BTreeSet<LocalId> = BTreeSet::new();
        for s in &bb.stmts {
            let mut reads = Vec::new();
            record_stmt_reads(s, &mut reads);
            for l in reads {
                if !seen_def.contains(&l) {
                    read_before_def.insert(l);
                }
            }
            if let Statement::Assign { place, .. } = s {
                if place.is_plain_local() {
                    seen_def.insert(place.local);
                }
            }
        }
        let mut locals = BTreeSet::new();
        for &l in &seen_def {
            if l.index() < work.param_count || l == ret_local || !active_locals.contains(&l) {
                continue;
            }
            if borrowed.contains(&l) || term_locals.contains(&l) || read_before_def.contains(&l) {
                continue;
            }
            let ty = &work.locals[l.index()].ty;
            if !matches!(ty, Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4) {
                continue;
            }
            if blocks_touching.get(&l).is_some_and(|bs| bs.len() == 1 && bs.contains(&bb.id)) {
                if let Some(&aid) = adj_local.get(&l) {
                    locals.insert(aid);
                }
            }
        }
        block_local_adjs.insert(bb.id, locals);
    }

    RevBlockInfo {
        block_local_adjs,
        def_counts,
        use_counts,
        borrowed_locals: borrowed,
    }
}

fn collect_indirectly_mutated_locals(work: &Function) -> BTreeSet<LocalId> {
    let mut borrowed = BTreeSet::new();
    let mut mut_refs = BTreeSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for bb in &work.blocks {
            for s in &bb.stmts {
                if let Statement::Assign { place, rvalue, .. } = s {
                    match rvalue {
                        Rvalue::Borrow { mutable: true, place: src }
                        | Rvalue::Subslice { mutable: true, place: src, .. } => {
                            if borrowed.insert(src.local) {
                                changed = true;
                            }
                            if mut_refs.insert(place.local) {
                                changed = true;
                            }
                        }
                        Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                            if mut_refs.contains(&src.local) =>
                        {
                            if mut_refs.insert(place.local) {
                                changed = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    borrowed
}

fn collect_saved_needs(
    module: &Module,
    work: &Function,
    cfg: &CfgInfo,
    active_locals: &BTreeSet<LocalId>,
    always_tape_loops: bool,
) -> BTreeMap<BlockId, BTreeMap<usize, SavedNeed>> {
    let indirectly_mutated = collect_indirectly_mutated_locals(work);
    let mut written_in_block = vec![BTreeSet::new(); work.blocks.len()];
    let mut written_anywhere = BTreeSet::new();
    for bb in &work.blocks {
        for s in &bb.stmts {
            record_stmt_defs(s, &mut written_in_block[bb.id.index()]);
            record_stmt_defs(s, &mut written_anywhere);
        }
        record_term_defs(&bb.terminator, &mut written_in_block[bb.id.index()]);
        record_term_defs(&bb.terminator, &mut written_anywhere);
    }
    let sctx = SaveCtx {
        work,
        cfg,
        written_in_block: &written_in_block,
        written_anywhere: &written_anywhere,
        indirectly_mutated: &indirectly_mutated,
        always_tape_loops,
    };

    let mut out: BTreeMap<BlockId, BTreeMap<usize, SavedNeed>> = BTreeMap::new();
    let mut next_slot = 0usize;

    let push_op_if_needed = |slots: &mut Vec<(usize, Type, SavedExpr)>,
                                 reused: &mut Vec<(SavedRole, usize)>,
                                 last_snap: &BTreeMap<LocalId, usize>,
                                 next_slot: &mut usize,
                                 bid: BlockId,
                                 si: usize,
                                 op: &Operand,
                                 role: SavedRole,
                                 make: fn(Operand) -> SavedExpr| -> Option<(LocalId, usize)> {
        if let Operand::Copy(p) | Operand::Move(p) = op {
            if p.is_plain_local() {
                if let Some(&existing) = last_snap.get(&p.local) {
                    reused.push((role, existing));
                    return None;
                }
            }
            let needs_save = !p.projections.is_empty()
                || sctx.may_overwrite(bid, si, p.local)
                // Acyclic branch-local temporaries become `MaybeMoved` at the join when
                // only one arm assigns them; save them to `init_bb`-initialized slots.
                || (!sctx.always_tape_loops
                    && bid != work.entry_block
                    && p.local.index() >= work.param_count);
            if needs_save {
                let ty = place_ty(module, work, p);
                if !ty.is_scoped_borrow() && ty != Type::Unit {
                    let sid = *next_slot;
                    slots.push((sid, ty, make(op.clone())));
                    *next_slot += 1;
                    return p.is_plain_local().then_some((p.local, sid));
                }
            }
        }
        None
    };

    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        let mut blk_needs = BTreeMap::new();
        let mut last_snap: BTreeMap<LocalId, usize> = BTreeMap::new();
        for (si, stmt) in bb.stmts.iter().enumerate() {
            let mut slots = Vec::new();
            let mut reused = Vec::new();
            let mut new_snaps: Vec<(LocalId, usize)> = Vec::new();
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if !active_locals.contains(&place.local) {
                        let mut defs = BTreeSet::new();
                        record_stmt_defs(stmt, &mut defs);
                        for d in defs {
                            last_snap.remove(&d);
                        }
                        if work.locals[place.local.index()].ty.is_scoped_borrow() && !place.projections.is_empty() {
                            for m in &indirectly_mutated {
                                last_snap.remove(m);
                            }
                        }
                        continue;
                    }
                    // Writes through a scoped borrow may mutate any indirectly borrowed root.
                    let writes_through_borrow = work.locals[place.local.index()].ty.is_scoped_borrow()
                        && !place.projections.is_empty();
                    // Save dynamic index locals used on LHS place if mutated later.
                    for proj in &place.projections {
                        if let Projection::Index(idx) = proj {
                            if let Some(&existing) = last_snap.get(idx) {
                                reused.push((SavedRole::IndexLocal(*idx), existing));
                            } else if sctx.may_overwrite(bb.id, si, *idx) {
                                let ity = work.locals[idx.index()].ty.clone();
                                let sid = next_slot;
                                slots.push((sid, ity, SavedExpr::IndexLocal(*idx)));
                                next_slot += 1;
                                new_snaps.push((*idx, sid));
                            }
                        }
                    }
                    match rvalue {
                        Rvalue::BinaryOp { op, lhs, rhs } => {
                            let l_act = op_is_active(lhs, active_locals);
                            let r_act = op_is_active(rhs, active_locals);
                            let need_l = match op {
                                BinOp::FMul | BinOp::VecMul | BinOp::VecDot | BinOp::VecCross | BinOp::MatVecMul | BinOp::MatMul | BinOp::VecScale | BinOp::FRem => r_act,
                                BinOp::FMin | BinOp::FMax | BinOp::FPow | BinOp::FAtan2 => l_act || r_act,
                                _ => false,
                            };
                            let need_r = match op {
                                BinOp::FMul | BinOp::VecMul | BinOp::VecDot | BinOp::VecCross | BinOp::MatVecMul | BinOp::MatMul | BinOp::VecScale => l_act,
                                BinOp::FDiv | BinOp::VecDiv | BinOp::FRem => l_act || r_act,
                                BinOp::FMin | BinOp::FMax | BinOp::FPow | BinOp::FAtan2 => l_act || r_act,
                                _ => false,
                            };
                            let need_y = match op {
                                BinOp::FDiv | BinOp::VecDiv => r_act,
                                BinOp::FPow => l_act || r_act,
                                _ => false,
                            };
                            if need_l {
                                if let Some(pair) = push_op_if_needed(&mut slots, &mut reused, &last_snap, &mut next_slot, bb.id, si, lhs, SavedRole::Lhs, SavedExpr::Lhs) {
                                    new_snaps.push(pair);
                                    last_snap.insert(pair.0, pair.1);
                                }
                            }
                            if need_r {
                                if let Some(pair) = push_op_if_needed(&mut slots, &mut reused, &last_snap, &mut next_slot, bb.id, si, rhs, SavedRole::Rhs, SavedExpr::Rhs) {
                                    new_snaps.push(pair);
                                }
                            }
                            let mut defs = BTreeSet::new();
                            record_stmt_defs(stmt, &mut defs);
                            for d in defs {
                                last_snap.remove(&d);
                            }
                            if need_y {
                                let rty = place_ty(module, work, place);
                                let sid = next_slot;
                                slots.push((sid, rty, SavedExpr::Result(place.clone())));
                                next_slot += 1;
                                if place.is_plain_local() {
                                    last_snap.insert(place.local, sid);
                                }
                            }
                            save_place_indices(lhs, &sctx, bb.id, si, &mut last_snap, &mut slots, &mut reused, &mut next_slot);
                            save_place_indices(rhs, &sctx, bb.id, si, &mut last_snap, &mut slots, &mut reused, &mut next_slot);
                        }
                        Rvalue::UnaryOp { op, operand } => {
                            if op_is_active(operand, active_locals) {
                                let need_x = matches!(
                                    op,
                                    UnOp::FLog | UnOp::FLog2 | UnOp::FSin | UnOp::FCos | UnOp::FAbs | UnOp::FFloor | UnOp::FCeil | UnOp::FRound | UnOp::VecLen | UnOp::VecNormalize
                                );
                                let need_y = matches!(
                                    op,
                                    UnOp::FExp | UnOp::FTan | UnOp::FSqrt | UnOp::VecLen | UnOp::VecNormalize
                                );
                                if need_x {
                                    if let Some(pair) = push_op_if_needed(&mut slots, &mut reused, &last_snap, &mut next_slot, bb.id, si, operand, SavedRole::Unary, SavedExpr::Unary) {
                                        new_snaps.push(pair);
                                    }
                                }
                                let mut defs = BTreeSet::new();
                                record_stmt_defs(stmt, &mut defs);
                                for d in defs {
                                    last_snap.remove(&d);
                                }
                                if need_y {
                                    let rty = place_ty(module, work, place);
                                    let sid = next_slot;
                                    slots.push((sid, rty, SavedExpr::Result(place.clone())));
                                    next_slot += 1;
                                    if place.is_plain_local() {
                                        last_snap.insert(place.local, sid);
                                    }
                                }
                                save_place_indices(operand, &sctx, bb.id, si, &mut last_snap, &mut slots, &mut reused, &mut next_slot);
                            }
                        }
                        Rvalue::Use(op) | Rvalue::Cast { operand: op, .. } => {
                            save_place_indices(op, &sctx, bb.id, si, &mut last_snap, &mut slots, &mut reused, &mut next_slot);
                            let mut defs = BTreeSet::new();
                            record_stmt_defs(stmt, &mut defs);
                            for d in defs {
                                last_snap.remove(&d);
                            }
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for op in operands {
                                save_place_indices(op, &sctx, bb.id, si, &mut last_snap, &mut slots, &mut reused, &mut next_slot);
                            }
                            let mut defs = BTreeSet::new();
                            record_stmt_defs(stmt, &mut defs);
                            for d in defs {
                                last_snap.remove(&d);
                            }
                        }
                        _ => {
                            let mut defs = BTreeSet::new();
                            record_stmt_defs(stmt, &mut defs);
                            for d in defs {
                                last_snap.remove(&d);
                            }
                        }
                    }
                    // Register pre-write snaps only if `stmt` did not overwrite that local.
                    let mut defs = BTreeSet::new();
                    record_stmt_defs(stmt, &mut defs);
                    if writes_through_borrow {
                        for m in &indirectly_mutated {
                            last_snap.remove(m);
                        }
                    }
                    for (l, sid) in new_snaps {
                        if !defs.contains(&l) && !(writes_through_borrow && indirectly_mutated.contains(&l)) {
                            last_snap.insert(l, sid);
                        } else {
                            last_snap.remove(&l);
                        }
                    }
                }
                Statement::Swap { a, b, .. } if active_locals.contains(&a.local) || active_locals.contains(&b.local) => {
                    for p in [a, b] {
                        for proj in &p.projections {
                            if let Projection::Index(idx) = proj {
                                if let Some(&existing) = last_snap.get(idx) {
                                    reused.push((SavedRole::IndexLocal(*idx), existing));
                                } else if sctx.may_overwrite(bb.id, si, *idx) {
                                    let ity = work.locals[idx.index()].ty.clone();
                                    let sid = next_slot;
                                    slots.push((sid, ity, SavedExpr::IndexLocal(*idx)));
                                    next_slot += 1;
                                    last_snap.insert(*idx, sid);
                                }
                            }
                        }
                    }
                    last_snap.remove(&a.local);
                    last_snap.remove(&b.local);
                    if (work.locals[a.local.index()].ty.is_scoped_borrow() && !a.projections.is_empty())
                        || (work.locals[b.local.index()].ty.is_scoped_borrow() && !b.projections.is_empty())
                    {
                        for m in &indirectly_mutated {
                            last_snap.remove(m);
                        }
                    }
                }
                _ => {
                    let mut defs = BTreeSet::new();
                    record_stmt_defs(stmt, &mut defs);
                    for d in defs {
                        last_snap.remove(&d);
                    }
                }
            }
            if !slots.is_empty() || !reused.is_empty() {
                blk_needs.insert(si, SavedNeed { slots, reused });
            }
        }
        // Also save input of math intrinsic calls (`FAsin`/`FAcos`).
        if let Terminator::Call { callee: Operand::FuncRef(fid), args, dst: Some(dst), .. } =
            &bb.terminator
        {
            if active_locals.contains(&dst.local)
                && module.functions.get(fid.index()).and_then(|f| f.intrinsic.as_ref()).is_some()
                && !args.is_empty()
            {
                let mut slots = Vec::new();
                let mut reused = Vec::new();
                push_op_if_needed(&mut slots, &mut reused, &last_snap, &mut next_slot, bb.id, bb.stmts.len(), &args[0], SavedRole::Unary, SavedExpr::Unary);
                if !slots.is_empty() || !reused.is_empty() {
                    blk_needs.insert(bb.stmts.len(), SavedNeed { slots, reused });
                }
            }
        }
        if !blk_needs.is_empty() {
            out.insert(bb.id, blk_needs);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn save_place_indices(
    op: &Operand,
    sctx: &SaveCtx<'_>,
    bid: BlockId,
    si: usize,
    last_snap: &mut BTreeMap<LocalId, usize>,
    slots: &mut Vec<(usize, Type, SavedExpr)>,
    reused: &mut Vec<(SavedRole, usize)>,
    next_slot: &mut usize,
) {
    if let Operand::Copy(p) | Operand::Move(p) = op {
        for proj in &p.projections {
            if let Projection::Index(idx) = proj {
                if let Some(&existing) = last_snap.get(idx) {
                    reused.push((SavedRole::IndexLocal(*idx), existing));
                } else if sctx.may_overwrite(bid, si, *idx) {
                    let ity = sctx.work.locals[idx.index()].ty.clone();
                    let sid = *next_slot;
                    slots.push((sid, ity, SavedExpr::IndexLocal(*idx)));
                    *next_slot += 1;
                    last_snap.insert(*idx, sid);
                }
            }
        }
    }
}

fn op_is_active(op: &Operand, active: &BTreeSet<LocalId>) -> bool {
    match op {
        Operand::Copy(p) | Operand::Move(p) => active.contains(&p.local),
        _ => false,
    }
}

fn place_ty(module: &Module, func: &Function, p: &Place) -> Type {
    crate::passes::verify::place_type(module, func, p)
        .map(|(t, _)| t)
        .unwrap_or(Type::Unit)
}

fn op_ty(module: &Module, func: &Function, op: &Operand) -> Type {
    match op {
        Operand::Copy(p) | Operand::Move(p) => place_ty(module, func, p),
        Operand::Const(c) => c.ty(),
        Operand::FuncRef(fid) => module
            .functions
            .get(fid.index())
            .map(|f| f.ret_ty.clone())
            .unwrap_or(Type::Unit),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BorrowAdj {
    local: LocalId,
    /// Owned tangent value local for immutable `&T` borrows; `adj_place` strips the leading `Deref`.
    is_owned_value: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotTarget {
    /// Pre-existing scoped-borrow parameter adjoint local.
    Param(LocalId),
    /// Active `ColumnsView` field adjoint slice.
    ColView(LocalId),
    /// Binding created at a reachable `(block, stmt_index)` site.
    Site(BlockId, usize),
    /// Conflicting incoming bindings merged at a CFG join.
    Ambiguous,
}

struct ShadowBind {
    def_bb: BlockId,
    def_si: usize,
    aid: LocalId,
    parent_aid: Option<LocalId>,
    rv: Rvalue,
}

struct ImmFlush {
    aid: LocalId,
    ty: Type,
    dst: Place,
    parent_aid: Option<LocalId>,
}

/// Resolves the scoped-borrow binding active for `local`, falling back to `adj_local` for value locals/params.
fn resolve_adj_entry(
    local: LocalId,
    adj_local: &BTreeMap<LocalId, LocalId>,
    borrow_env: Option<&BTreeMap<LocalId, BorrowAdj>>,
) -> Option<BorrowAdj> {
    if let Some(ba) = borrow_env.and_then(|env| env.get(&local)) {
        return Some(*ba);
    }
    adj_local.get(&local).map(|&local| BorrowAdj {
        local,
        is_owned_value: false,
    })
}

/// Maps a primal `Place` onto its adjoint `Place` using either live or saved index locals.
#[allow(clippy::too_many_arguments)]
fn adj_place(
    module: &Module,
    work: &Function,
    p: &Place,
    adj_local: &BTreeMap<LocalId, LocalId>,
    borrow_env: Option<&BTreeMap<LocalId, BorrowAdj>>,
    map_local: &impl Fn(LocalId) -> LocalId,
    saved_idx: &BTreeMap<LocalId, Operand>,
    ctx: &mut EmitCtx<'_>,
    tmap: &TangentMap,
) -> Option<Place> {
    let base = resolve_adj_entry(p.local, adj_local, borrow_env)?;
    let mut ty = work.locals[p.local.index()].ty.clone();
    let mut projs = Vec::with_capacity(p.projections.len());
    for (pi, pr) in p.projections.iter().enumerate() {
        match pr {
            Projection::Deref => {
                let Type::Ref { inner, .. } = ty else { return None };
                ty = *inner;
                if !(pi == 0 && base.is_owned_value) {
                    projs.push(Projection::Deref);
                }
            }
            Projection::Field(idx) => match ty {
                Type::Struct(sid) => {
                    let layout = tmap.struct_layout(sid)?;
                    let t_idx = (*layout.field_map.get(*idx as usize)?)?;
                    ty = module.structs[sid.index()].fields[*idx as usize].ty.clone();
                    projs.push(Projection::Field(t_idx));
                }
                Type::Tuple(ref elems) => {
                    let (fm, cnt) = tmap.tuple_field_map(module, elems);
                    let t_idx = (*fm.get(*idx as usize)?)?;
                    ty = elems[*idx as usize].clone();
                    if cnt > 1 {
                        projs.push(Projection::Field(t_idx));
                    }
                }
                Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                    ty = Type::F32;
                    projs.push(Projection::Field(*idx));
                }
                _ => return None,
            },
            Projection::Index(idx_l) => {
                let mapped_idx = if let Some(saved_op) = saved_idx.get(idx_l) {
                    let ity = work.locals[idx_l.index()].ty.clone();
                    ctx.ensure_local(saved_op.clone(), &ity)
                } else {
                    map_local(*idx_l)
                };
                match ty {
                    Type::Array(elem, _) | Type::Slice { elem, .. } => {
                        ty = *elem;
                        projs.push(Projection::Index(mapped_idx));
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                        ty = Type::F32;
                        projs.push(Projection::Index(mapped_idx));
                    }
                    _ => return None,
                }
            }
            Projection::Downcast(_) => return None,
        }
    }
    Some(Place {
        local: base.local,
        projections: projs,
    })
}

fn merge_slot_env(
    dst: &mut BTreeMap<LocalId, SlotTarget>,
    incoming: &BTreeMap<LocalId, SlotTarget>,
) -> bool {
    let mut changed = false;
    for (&local, &slot) in incoming {
        match dst.get_mut(&local) {
            None => {
                dst.insert(local, slot);
                changed = true;
            }
            Some(existing) if *existing != slot && *existing != SlotTarget::Ambiguous => {
                *existing = SlotTarget::Ambiguous;
                changed = true;
            }
            Some(_) => {}
        }
    }
    changed
}

type ShadowEntry = (usize, LocalId, Rvalue);

fn step_slot_binding(
    module: &Module,
    work: &Function,
    active_locals: &BTreeSet<LocalId>,
    col_view_adjs: &BTreeMap<(LocalId, u32), LocalId>,
    site: (BlockId, usize),
    stmt: &Statement,
    env: &mut BTreeMap<LocalId, SlotTarget>,
) {
    let Statement::Assign { place, rvalue, .. } = stmt else {
        return;
    };
    if !place.is_plain_local() {
        return;
    }
    let pty = place_ty(module, work, place);
    if !pty.is_scoped_borrow() || !active_locals.contains(&place.local) {
        return;
    }
    match rvalue {
        Rvalue::ColumnsViewField { view, field_pos } => {
            if let Some(&src_adj) = col_view_adjs.get(&(view.local, *field_pos)) {
                env.insert(place.local, SlotTarget::ColView(src_adj));
            } else {
                env.remove(&place.local);
            }
        }
        Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) if src.is_plain_local() => {
            if let Some(&slot) = env.get(&src.local) {
                env.insert(place.local, slot);
            } else {
                env.remove(&place.local);
            }
        }
        Rvalue::Borrow { place: src, .. } | Rvalue::Subslice { place: src, .. } => {
            if matches!(env.get(&src.local), Some(SlotTarget::Ambiguous)) {
                env.insert(place.local, SlotTarget::Ambiguous);
            } else {
                env.insert(place.local, SlotTarget::Site(site.0, site.1));
            }
        }
        _ => {
            env.insert(place.local, SlotTarget::Ambiguous);
        }
    }
}

fn compute_borrow_block_ins(
    module: &Module,
    work: &Function,
    cfg: &CfgInfo,
    active_locals: &BTreeSet<LocalId>,
    adj_local: &BTreeMap<LocalId, LocalId>,
    col_view_adjs: &BTreeMap<(LocalId, u32), LocalId>,
) -> BTreeMap<BlockId, BTreeMap<LocalId, SlotTarget>> {
    let mut initial = BTreeMap::new();
    for (&orig_l, &aid) in adj_local {
        if work.locals[orig_l.index()].ty.is_scoped_borrow() {
            initial.insert(orig_l, SlotTarget::Param(aid));
        }
    }
    let mut block_in: BTreeMap<BlockId, BTreeMap<LocalId, SlotTarget>> = BTreeMap::new();
    block_in.insert(work.entry_block, initial);
    let mut worklist: Vec<BlockId> = (0..work.blocks.len())
        .rev()
        .filter(|&i| cfg.reachable[i])
        .map(|i| BlockId(i as u32))
        .collect();
    while let Some(bid) = worklist.pop() {
        if !cfg.reachable[bid.index()] {
            continue;
        }
        let mut env = block_in.get(&bid).cloned().unwrap_or_default();
        let bb = &work.blocks[bid.index()];
        for (si, stmt) in bb.stmts.iter().enumerate() {
            step_slot_binding(module, work, active_locals, col_view_adjs, (bid, si), stmt, &mut env);
        }
        if env.is_empty() {
            continue;
        }
        for succ in bb.terminator.successors() {
            if succ.index() >= work.blocks.len() || !cfg.reachable[succ.index()] {
                continue;
            }
            let entry = block_in.entry(succ).or_default();
            if merge_slot_env(entry, &env) {
                worklist.push(succ);
            }
        }
    }
    block_in
}

fn collect_stmt_borrow_uses(stmt: &Statement) -> Vec<LocalId> {
    let mut locals = Vec::new();
    record_stmt_reads(stmt, &mut locals);
    match stmt {
        Statement::Assign { place, .. } if !place.is_plain_local() => locals.push(place.local),
        Statement::Swap { a, b, .. } => {
            if !a.is_plain_local() {
                locals.push(a.local);
            }
            if !b.is_plain_local() {
                locals.push(b.local);
            }
        }
        _ => {}
    }
    locals
}

#[allow(clippy::too_many_arguments)]
fn project_borrow_place(
    module: &Module,
    work: &Function,
    orig_name: &str,
    stmt_span: Span,
    bb_id: BlockId,
    si: usize,
    src: &Place,
    src_is_owned: bool,
    map_local: &impl Fn(LocalId) -> LocalId,
    out: &mut Function,
    tmap: &TangentMap,
    shadow_capture_locals: &mut Vec<LocalId>,
    shadow_captures: &mut BTreeMap<(BlockId, usize), Vec<(LocalId, Operand)>>,
) -> Result<Vec<Projection>, AutodiffError> {
    let mut projs = Vec::new();
    let mut cur_ty = work.locals[src.local.index()].ty.clone();
    for (pi, pr) in src.projections.iter().enumerate() {
        match pr {
            Projection::Deref => {
                let Type::Ref { inner, .. } = cur_ty else {
                    return Err(AutodiffError::new(
                        "E_AD_UNSUPPORTED_TYPE",
                        "cannot dereference non-Ref inside borrow projection",
                        orig_name,
                        stmt_span,
                    ));
                };
                cur_ty = *inner;
                if !(pi == 0 && src_is_owned) {
                    projs.push(Projection::Deref);
                }
            }
            Projection::Field(fi) => match cur_ty {
                Type::Struct(sid) => {
                    let Some(lay) = tmap.struct_layout(sid) else {
                        return Err(AutodiffError::new(
                            "E_AD_UNSUPPORTED_TYPE",
                            "borrowed struct has no differentiable layout",
                            orig_name,
                            stmt_span,
                        ));
                    };
                    let Some(ti) = lay.field_map.get(*fi as usize).copied().flatten() else {
                        return Err(AutodiffError::new(
                            "E_AD_UNSUPPORTED_TYPE",
                            "borrowed struct field is not differentiable",
                            orig_name,
                            stmt_span,
                        ));
                    };
                    cur_ty = module.structs[sid.index()].fields[*fi as usize].ty.clone();
                    projs.push(Projection::Field(ti));
                }
                Type::Tuple(ref elems) => {
                    let (fm, cnt) = tmap.tuple_field_map(module, elems);
                    let Some(ti) = fm.get(*fi as usize).copied().flatten() else {
                        return Err(AutodiffError::new(
                            "E_AD_UNSUPPORTED_TYPE",
                            "borrowed tuple field is not differentiable",
                            orig_name,
                            stmt_span,
                        ));
                    };
                    cur_ty = elems[*fi as usize].clone();
                    if cnt > 1 {
                        projs.push(Projection::Field(ti));
                    }
                }
                Type::Vec2 | Type::Vec3 | Type::Vec4 => {
                    cur_ty = Type::F32;
                    projs.push(Projection::Field(*fi));
                }
                _ => {
                    return Err(AutodiffError::new(
                        "E_AD_UNSUPPORTED_TYPE",
                        format!("unsupported field borrow projection on `{cur_ty:?}`"),
                        orig_name,
                        stmt_span,
                    ));
                }
            },
            Projection::Index(il) => {
                match cur_ty {
                    Type::Array(elem, _) | Type::Slice { elem, .. } => {
                        cur_ty = *elem;
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                        cur_ty = Type::F32;
                    }
                    _ => {
                        return Err(AutodiffError::new(
                            "E_AD_UNSUPPORTED_TYPE",
                            format!("unsupported index borrow projection on `{cur_ty:?}`"),
                            orig_name,
                            stmt_span,
                        ));
                    }
                }
                // Snapshot the index value at `si` so deferred reverse shadow borrows never read an overwritten local.
                let ity = work.locals[il.index()].ty.clone();
                let cap = out.add_local(format!("__ad_bidx_{}", il.0), ity, true, stmt_span);
                shadow_capture_locals.push(cap);
                shadow_captures
                    .entry((bb_id, si))
                    .or_default()
                    .push((cap, Operand::copy_local(map_local(*il))));
                projs.push(Projection::Index(cap));
            }
            Projection::Downcast(_) => {
                return Err(AutodiffError::new(
                    "E_AD_UNSUPPORTED_TYPE",
                    "enum downcast borrow projection is not differentiable",
                    orig_name,
                    stmt_span,
                ));
            }
        }
    }
    Ok(projs)
}

fn check_ambiguous_borrow_use(
    locals: &[LocalId],
    active_locals: &BTreeSet<LocalId>,
    env: &BTreeMap<LocalId, SlotTarget>,
    orig_name: &str,
    span: Span,
) -> Result<(), AutodiffError> {
    for l in locals {
        if active_locals.contains(l) && matches!(env.get(l), Some(SlotTarget::Ambiguous)) {
            return Err(AutodiffError::new(
                "E_AD_ALIASED_VIEW",
                "reassigned borrow local has ambiguous binding at merge point",
                orig_name,
                span,
            ));
        }
    }
    Ok(())
}

fn reachable_rpo(work: &Function, cfg: &CfgInfo) -> Vec<BlockId> {
    let mut visited = vec![false; work.blocks.len()];
    let mut post = Vec::new();
    let entry = work.entry_block;
    if entry.index() >= work.blocks.len() || !cfg.reachable[entry.index()] {
        return post;
    }
    visited[entry.index()] = true;
    let mut stack = vec![(entry, 0usize)];
    while let Some((bid, next_i)) = stack.pop() {
        let succs = work.blocks[bid.index()].terminator.successors();
        if let Some(&succ) = succs.get(next_i) {
            stack.push((bid, next_i + 1));
            if succ.index() < work.blocks.len()
                && cfg.reachable[succ.index()]
                && !visited[succ.index()]
            {
                visited[succ.index()] = true;
                stack.push((succ, 0));
            }
        } else {
            post.push(bid);
        }
    }
    post.reverse();
    post
}

fn resolve_src_adj(
    local: LocalId,
    env: &BTreeMap<LocalId, SlotTarget>,
    resolved_sites: &BTreeMap<(BlockId, usize), BorrowAdj>,
    adj_local: &BTreeMap<LocalId, LocalId>,
    orig_name: &str,
    span: Span,
) -> Result<Option<BorrowAdj>, AutodiffError> {
    match env.get(&local).copied() {
        Some(SlotTarget::Param(aid) | SlotTarget::ColView(aid)) => {
            Ok(Some(BorrowAdj { local: aid, is_owned_value: false }))
        }
        Some(SlotTarget::Site(db, dsi)) => resolved_sites.get(&(db, dsi)).copied().map(Some).ok_or_else(|| {
            AutodiffError::new(
                "E_AD_ALIASED_VIEW",
                "borrow binding could not be resolved before use",
                orig_name,
                span,
            )
        }),
        Some(SlotTarget::Ambiguous) => Ok(None),
        None => Ok(adj_local.get(&local).copied().map(|local| BorrowAdj {
            local,
            is_owned_value: false,
        })),
    }
}

fn snapshot_borrow_env(
    locals: &[LocalId],
    env: &BTreeMap<LocalId, SlotTarget>,
    resolved_sites: &BTreeMap<(BlockId, usize), BorrowAdj>,
    orig_name: &str,
    span: Span,
) -> Result<BTreeMap<LocalId, BorrowAdj>, AutodiffError> {
    let mut snap = BTreeMap::new();
    for l in locals {
        if let Some(slot) = env.get(l) {
            let ba = match *slot {
                SlotTarget::Param(aid) | SlotTarget::ColView(aid) => {
                    Some(BorrowAdj { local: aid, is_owned_value: false })
                }
                SlotTarget::Site(db, dsi) => Some(resolved_sites.get(&(db, dsi)).copied().ok_or_else(|| {
                    AutodiffError::new(
                        "E_AD_ALIASED_VIEW",
                        "borrow binding could not be resolved before use",
                        orig_name,
                        span,
                    )
                })?),
                SlotTarget::Ambiguous => None,
            };
            if let Some(ba) = ba {
                snap.insert(*l, ba);
            }
        }
    }
    Ok(snap)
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

#[allow(clippy::too_many_arguments)]
fn build_general_reverse(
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
    let has_loops = !cfg.loops.is_empty();
    let needs = collect_saved_needs(module, work, cfg, active_locals, has_loops);
    let stored_values: usize = needs.values().flat_map(|m| m.values()).map(|n| n.slots.len()).sum();

    let (combined_ret, grad_tys) = build_return_type(module, work, plan, tmap);
    let mut out = Function::new(gen_name.to_owned(), combined_ret.clone(), span);
    out.is_pub = orig.is_pub;
    out.is_fast_math = orig.is_fast_math;

    let RevSetup { seed_param, adj_local, col_view_adjs, local_offset, adj_to_zero } =
        setup_reverse_params_and_adjoints(module, work, options, plan, tmap, &mut out, active_locals);
    let map_local = |l: LocalId| -> LocalId {
        if l.index() < work.param_count {
            l
        } else {
            LocalId(l.0 + local_offset)
        }
    };

    // Track per-binding scoped borrow adjoints across reassignments and CFG joins.
    // Immutable `&T` borrows get owned value accumulators flushed at their binding site
    // so simultaneously live shared aliases never create overlapping `&mut` shadow loans.
    let borrow_block_ins = compute_borrow_block_ins(module, work, cfg, active_locals, &adj_local, &col_view_adjs);
    let mut resolved_sites: BTreeMap<(BlockId, usize), BorrowAdj> = BTreeMap::new();
    let mut stmt_borrow_env: BTreeMap<(BlockId, usize), BTreeMap<LocalId, BorrowAdj>> = BTreeMap::new();
    let mut term_borrow_env: BTreeMap<BlockId, BTreeMap<LocalId, BorrowAdj>> = BTreeMap::new();
    let mut shadow_binds: Vec<ShadowBind> = Vec::new();
    let mut shadow_aid_set: BTreeSet<LocalId> = BTreeSet::new();
    let mut imm_flushes: BTreeMap<(BlockId, usize), ImmFlush> = BTreeMap::new();
    let mut imm_borrow_flush_locals: Vec<LocalId> = Vec::new();
    let mut shadow_captures: BTreeMap<(BlockId, usize), Vec<(LocalId, Operand)>> = BTreeMap::new();
    let mut shadow_capture_locals: Vec<LocalId> = Vec::new();

    for bid in reachable_rpo(work, cfg) {
        let bb = &work.blocks[bid.index()];
        let mut env = borrow_block_ins.get(&bb.id).cloned().unwrap_or_default();
        for (si, stmt) in bb.stmts.iter().enumerate() {
            let uses = collect_stmt_borrow_uses(stmt);
            check_ambiguous_borrow_use(&uses, active_locals, &env, &orig.name, stmt.span())?;
            let snap = snapshot_borrow_env(&uses, &env, &resolved_sites, &orig.name, stmt.span())?;
            if !snap.is_empty() {
                stmt_borrow_env.insert((bb.id, si), snap);
            }
            if let Statement::Assign { place, rvalue, .. } = stmt {
                if place.is_plain_local() {
                    let pty = place_ty(module, work, place);
                    if pty.is_scoped_borrow() && active_locals.contains(&place.local) {
                        match rvalue {
                            Rvalue::Borrow { mutable, place: src } => {
                                if has_loops
                                    && cfg.in_loop.contains(&bb.id)
                                    && src.projections.iter().any(|p| matches!(p, Projection::Index(_)))
                                {
                                    return Err(AutodiffError::new(
                                        "E_AD_ALIASED_VIEW",
                                        "indexed borrow created inside a loop cannot be safely reversed",
                                        &orig.name,
                                        stmt.span(),
                                    ));
                                }
                                let src_adj = resolve_src_adj(src.local, &env, &resolved_sites, &adj_local, &orig.name, stmt.span())?;
                                if let Some(d_src) = src_adj {
                                    let projs = project_borrow_place(
                                        module,
                                        work,
                                        &orig.name,
                                        stmt.span(),
                                        bb.id,
                                        si,
                                        src,
                                        d_src.is_owned_value,
                                        &map_local,
                                        &mut out,
                                        tmap,
                                        &mut shadow_capture_locals,
                                        &mut shadow_captures,
                                    )?;
                                    let parent_aid = shadow_aid_set.contains(&d_src.local).then_some(d_src.local);
                                    let imm_inner_dty = if !*mutable {
                                        if let Type::Ref { mutable: false, inner } = &pty {
                                            tmap.value_tangent_type(module, inner)
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    };
                                    if let Some(d_inner) = imm_inner_dty {
                                        let aid = out.add_local(
                                            format!("adj_imm_{}_{}", place.local.0, si),
                                            d_inner.clone(),
                                            true,
                                            stmt.span(),
                                        );
                                        imm_borrow_flush_locals.push(aid);
                                        imm_flushes.insert(
                                            (bb.id, si),
                                            ImmFlush {
                                                aid,
                                                ty: d_inner,
                                                dst: Place { local: d_src.local, projections: projs },
                                                parent_aid,
                                            },
                                        );
                                        resolved_sites.insert(
                                            (bb.id, si),
                                            BorrowAdj { local: aid, is_owned_value: true },
                                        );
                                    } else {
                                        let dty = out.locals[d_src.local.index()].ty.clone();
                                        let target_ty = tmap.value_tangent_type(module, &pty).unwrap_or(Type::Ref {
                                            mutable: true,
                                            inner: Box::new(dty),
                                        });
                                        let target_ty = match target_ty {
                                            Type::Ref { inner, .. } => Type::Ref { mutable: true, inner },
                                            other => other,
                                        };
                                        let aid = out.add_local(
                                            format!("adj_ref_{}_{}", place.local.0, si),
                                            target_ty,
                                            true,
                                            stmt.span(),
                                        );
                                        shadow_aid_set.insert(aid);
                                        shadow_binds.push(ShadowBind {
                                            def_bb: bb.id,
                                            def_si: si,
                                            aid,
                                            parent_aid,
                                            rv: Rvalue::Borrow {
                                                mutable: true,
                                                place: Place { local: d_src.local, projections: projs },
                                            },
                                        });
                                        resolved_sites.insert(
                                            (bb.id, si),
                                            BorrowAdj { local: aid, is_owned_value: false },
                                        );
                                    }
                                }
                            }
                            Rvalue::Subslice { place: src, start, end, .. } => {
                                if has_loops && cfg.in_loop.contains(&bb.id) {
                                    return Err(AutodiffError::new(
                                        "E_AD_ALIASED_VIEW",
                                        "subslice created inside a loop cannot be safely reversed",
                                        &orig.name,
                                        stmt.span(),
                                    ));
                                }
                                let src_adj = resolve_src_adj(src.local, &env, &resolved_sites, &adj_local, &orig.name, stmt.span())?;
                                if let Some(d_src) = src_adj {
                                    let target_ty = tmap.value_tangent_type(module, &pty).unwrap_or(pty.clone());
                                    let target_ty = match target_ty {
                                        Type::Slice { elem, .. } => Type::Slice { mutable: true, elem },
                                        other => other,
                                    };
                                    let aid = out.add_local(
                                        format!("adj_sub_{}_{}", place.local.0, si),
                                        target_ty,
                                        true,
                                        stmt.span(),
                                    );
                                    let mut cap_bound = |op: &Operand, tag: &str| -> Operand {
                                        match op {
                                            Operand::Copy(_) | Operand::Move(_) => {
                                                let bty = op_ty(module, work, op);
                                                let cap = out.add_local(tag, bty, true, stmt.span());
                                                shadow_capture_locals.push(cap);
                                                shadow_captures
                                                    .entry((bb.id, si))
                                                    .or_default()
                                                    .push((cap, map_operand(op, &map_local)));
                                                Operand::copy_local(cap)
                                            }
                                            other => map_operand(other, &map_local),
                                        }
                                    };
                                    let cap_start = cap_bound(start, "__ad_sub_s");
                                    let cap_end = cap_bound(end, "__ad_sub_e");
                                    let parent_aid = shadow_aid_set.contains(&d_src.local).then_some(d_src.local);
                                    shadow_aid_set.insert(aid);
                                    shadow_binds.push(ShadowBind {
                                        def_bb: bb.id,
                                        def_si: si,
                                        aid,
                                        parent_aid,
                                        rv: Rvalue::Subslice {
                                            place: Place::local(d_src.local),
                                            start: cap_start,
                                            end: cap_end,
                                            mutable: true,
                                        },
                                    });
                                    resolved_sites.insert(
                                        (bb.id, si),
                                        BorrowAdj { local: aid, is_owned_value: false },
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            step_slot_binding(module, work, active_locals, &col_view_adjs, (bb.id, si), stmt, &mut env);
        }
        let mut t_reads = Vec::new();
        record_term_reads(&bb.terminator, &mut t_reads);
        check_ambiguous_borrow_use(&t_reads, active_locals, &env, &orig.name, bb.terminator.span())?;
        let tsnap = snapshot_borrow_env(&t_reads, &env, &resolved_sites, &orig.name, bb.terminator.span())?;
        if !tsnap.is_empty() {
            term_borrow_env.insert(bb.id, tsnap);
        }
    }

    // Allocate either scalar saved locals (acyclic) or bundled `Columns<Frame>` tapes (loops).
    let mut scalar_saved: BTreeMap<usize, LocalId> = BTreeMap::new();
    let mut block_tape: BTreeMap<BlockId, BlockTape> = BTreeMap::new();
    let mut tapes_to_drop: Vec<LocalId> = Vec::new();
    let mut tape_bytes_est = 0usize;

    for (&bid, bmap) in &needs {
        if has_loops && cfg.in_loop.contains(&bid) {
            let mut field_tys = Vec::new();
            let mut slot_to_field = BTreeMap::new();
            for need in bmap.values() {
                for (slot_id, ty, _) in &need.slots {
                    slot_to_field.insert(*slot_id, field_tys.len() as u32);
                    tape_bytes_est += storage_bytes(module, ty);
                    field_tys.push(ty.clone());
                }
            }
            let sid = add_frame_struct(module, format!("__ad_fr_{}_{}_{}", orig.id.0, bid.0, module.structs.len()), &field_tys, span);
            let etid = add_columns_type(module, &format!("__ad_tp_{}_{}_{}", orig.id.0, bid.0, module.table_types.len()), Type::Struct(sid));
            let tape_l = out.add_local(format!("__ad_tape_{}", bid.0), Type::Columns(etid), true, span);
            tapes_to_drop.push(tape_l);
            block_tape.insert(bid, (tape_l, sid, slot_to_field, field_tys));
        } else {
            for need in bmap.values() {
                for (slot_id, ty, _) in &need.slots {
                    let lid = out.add_local(format!("__ad_sv_{slot_id}"), ty.clone(), true, span);
                    tape_bytes_est += storage_bytes(module, ty);
                    scalar_saved.insert(*slot_id, lid);
                }
            }
        }
    }

    // Predecessor tracking only for reachable blocks with >= 2 reachable predecessors
    // (or `entry_block` itself when a back-edge targets entry!).
    let mut pred_tape: Option<LocalId> = None;
    let mut pred_local: BTreeMap<BlockId, LocalId> = BTreeMap::new();
    let mut multi_pred_blocks: BTreeSet<BlockId> = BTreeSet::new();
    let entry_has_loop_back = cfg.preds[work.entry_block.index()]
        .iter()
        .any(|p| cfg.reachable[p.index()]);
    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        let rpred_cnt = cfg.preds[bb.id.index()]
            .iter()
            .filter(|p| cfg.reachable[p.index()])
            .count();
        let needs_tag = if bb.id == work.entry_block {
            entry_has_loop_back
        } else {
            rpred_cnt >= 2
        };
        if needs_tag {
            multi_pred_blocks.insert(bb.id);
            if !has_loops {
                let pl = out.add_local(format!("__ad_pred_{}", bb.id.0), Type::U32, true, span);
                pred_local.insert(bb.id, pl);
            }
        }
    }
    if has_loops && !multi_pred_blocks.is_empty() {
        let etid = add_columns_type(module, &format!("__ad_pt_{}", module.table_types.len()), Type::U32);
        let pt = out.add_local("__ad_pred_tape", Type::Columns(etid), true, span);
        tapes_to_drop.push(pt);
        pred_tape = Some(pt);
    }

    // Compute per-block reverse analysis (block-local adjoints + def/use counts).
    let rev_info = analyze_rev_block_info(work, cfg, ret_local, active_locals, &adj_local);
    let empty_block_locals = BTreeSet::new();
    let single_block_fast = work.blocks.len() == 1 && !has_loops;
    let ret_adj_opt = if ret_local.index() >= work.param_count && !rev_info.borrowed_locals.contains(&ret_local) {
        adj_local.get(&ret_local).copied()
    } else {
        None
    };
    let used_single_block_adjs: BTreeSet<LocalId> = if single_block_fast {
        let bl = rev_info.block_local_adjs.get(&work.entry_block).unwrap_or(&empty_block_locals);
        adj_local
            .iter()
            .filter_map(|(&orig_l, &aid)| {
                (bl.contains(&aid) && rev_info.use_counts.get(&orig_l).copied().unwrap_or(0) > 0)
                    .then_some(aid)
            })
            .collect()
    } else {
        BTreeSet::new()
    };

    // Entry init block: allocate any Columns tapes, initialize scalar saved locals, and zero value adjoints.
    let init_bb = out.add_block();
    out.entry_block = init_bb;
    for (&_bid, &(tape_l, _, _, _)) in &block_tape {
        if let Type::Columns(etid) = out.locals[tape_l.index()].ty {
            out.blocks[init_bb.index()].push(Statement::Assign {
                place: Place::local(tape_l),
                rvalue: Rvalue::ColumnsNew { elem_type: etid, capacity: Operand::Const(ConstValue::U32(16)) },
                span,
            });
        }
    }
    if let Some(pt) = pred_tape {
        if let Type::Columns(etid) = out.locals[pt.index()].ty {
            out.blocks[init_bb.index()].push(Statement::Assign {
                place: Place::local(pt),
                rvalue: Rvalue::ColumnsNew { elem_type: etid, capacity: Operand::Const(ConstValue::U32(16)) },
                span,
            });
        }
    }
    for &lid in scalar_saved
        .values()
        .chain(shadow_capture_locals.iter())
        .chain(imm_borrow_flush_locals.iter())
    {
        let ty = out.locals[lid.index()].ty.clone();
        let z = emit_zero_value(module, &mut out, init_bb, &ty, span);
        out.blocks[init_bb.index()].push(Statement::Assign {
            place: Place::local(lid),
            rvalue: Rvalue::Use(z),
            span,
        });
    }
    for &aid in &adj_to_zero {
        if Some(aid) == ret_adj_opt || used_single_block_adjs.contains(&aid) {
            continue;
        }
        let dty = out.locals[aid.index()].ty.clone();
        let z = emit_zero_value(module, &mut out, init_bb, &dty, span);
        out.blocks[init_bb.index()].push(Statement::Assign {
            place: Place::local(aid),
            rvalue: Rvalue::Use(z),
            span,
        });
    }

    let fwd_blocks: Vec<BlockId> = (0..work.blocks.len()).map(|_| out.add_block()).collect();
    let rev_blocks: Vec<BlockId> = (0..work.blocks.len()).map(|_| out.add_block()).collect();
    let epilogue_bb = out.add_block();

    if entry_has_loop_back {
        if let Some(pt) = pred_tape {
            out.blocks[init_bb.index()].push(Statement::ColumnsPush {
                columns: Place::local(pt),
                value: Operand::Const(ConstValue::U32(u32::MAX)),
                span,
            });
        }
    }
    out.blocks[init_bb.index()].set_term(Terminator::Goto(fwd_blocks[work.entry_block.index()]));

    // Emit forward pass blocks.
    // Scope single-block non-loop shadow borrows per binding right before their first reverse use
    // (propagating to parent shadows so parents always initialize before children).
    let mut aid_blocks: BTreeMap<LocalId, BTreeSet<BlockId>> = BTreeMap::new();
    let mut aid_last_stmt: BTreeMap<(LocalId, BlockId), usize> = BTreeMap::new();
    let mut aid_in_term: BTreeSet<(LocalId, BlockId)> = BTreeSet::new();
    for (&(b, si), env) in &stmt_borrow_env {
        for ba in env.values() {
            if shadow_aid_set.contains(&ba.local) {
                aid_blocks.entry(ba.local).or_default().insert(b);
                let slot = aid_last_stmt.entry((ba.local, b)).or_insert(si);
                *slot = (*slot).max(si);
            }
        }
    }
    for (&b, env) in &term_borrow_env {
        for ba in env.values() {
            if shadow_aid_set.contains(&ba.local) {
                aid_blocks.entry(ba.local).or_default().insert(b);
                aid_in_term.insert((ba.local, b));
            }
        }
    }
    for (&(b, si), flush) in &imm_flushes {
        if let Some(pa) = flush.parent_aid {
            aid_blocks.entry(pa).or_default().insert(b);
            let slot = aid_last_stmt.entry((pa, b)).or_insert(si);
            *slot = (*slot).max(si);
        }
    }
    let def_bb_of: BTreeMap<LocalId, BlockId> = shadow_binds.iter().map(|sb| (sb.aid, sb.def_bb)).collect();
    let mut force_fwd: BTreeSet<LocalId> = BTreeSet::new();
    let is_local_shadow = |aid: LocalId, blocks: &BTreeMap<LocalId, BTreeSet<BlockId>>, fwd: &BTreeSet<LocalId>| {
        !has_loops
            && !fwd.contains(&aid)
            && def_bb_of
                .get(&aid)
                .is_some_and(|db| blocks.get(&aid).is_some_and(|bs| bs.len() == 1 && bs.contains(db)))
    };
    let mut changed = true;
    while changed {
        changed = false;
        for sb in &shadow_binds {
            let Some(pa) = sb.parent_aid else {
                continue;
            };
            if let Some(child_bs) = aid_blocks.get(&sb.aid).cloned() {
                let parent_bs = aid_blocks.entry(pa).or_default();
                for b in child_bs {
                    if parent_bs.insert(b) {
                        changed = true;
                    }
                }
            }
            if is_local_shadow(sb.aid, &aid_blocks, &force_fwd) {
                if aid_in_term.contains(&(sb.aid, sb.def_bb)) && aid_in_term.insert((pa, sb.def_bb)) {
                    changed = true;
                }
                if let Some(&csi) = aid_last_stmt.get(&(sb.aid, sb.def_bb)) {
                    let slot = aid_last_stmt.entry((pa, sb.def_bb)).or_insert(csi);
                    if csi > *slot {
                        *slot = csi;
                        changed = true;
                    }
                }
            } else if force_fwd.insert(pa) {
                changed = true;
            }
        }
    }

    let mut shadow_by_pos: BTreeMap<(BlockId, usize), (LocalId, Rvalue)> = BTreeMap::new();
    let mut rev_stmt_shadows_raw: BTreeMap<(BlockId, usize), Vec<ShadowEntry>> = BTreeMap::new();
    let mut rev_term_shadows_raw: BTreeMap<BlockId, Vec<ShadowEntry>> = BTreeMap::new();
    for sb in shadow_binds {
        if is_local_shadow(sb.aid, &aid_blocks, &force_fwd) {
            if aid_in_term.contains(&(sb.aid, sb.def_bb)) {
                rev_term_shadows_raw
                    .entry(sb.def_bb)
                    .or_default()
                    .push((sb.def_si, sb.aid, sb.rv));
            } else if let Some(&use_si) = aid_last_stmt.get(&(sb.aid, sb.def_bb)) {
                rev_stmt_shadows_raw
                    .entry((sb.def_bb, use_si))
                    .or_default()
                    .push((sb.def_si, sb.aid, sb.rv));
            }
        } else {
            shadow_by_pos.insert((sb.def_bb, sb.def_si), (sb.aid, sb.rv));
        }
    }
    let rev_stmt_shadows: BTreeMap<(BlockId, usize), Vec<(LocalId, Rvalue)>> = rev_stmt_shadows_raw
        .into_iter()
        .map(|(k, mut v)| {
            v.sort_by_key(|(def_si, _, _)| *def_si);
            (k, v.into_iter().map(|(_, aid, rv)| (aid, rv)).collect())
        })
        .collect();
    let rev_term_shadows: BTreeMap<BlockId, Vec<(LocalId, Rvalue)>> = rev_term_shadows_raw
        .into_iter()
        .map(|(k, mut v)| {
            v.sort_by_key(|(def_si, _, _)| *def_si);
            (k, v.into_iter().map(|(_, aid, rv)| (aid, rv)).collect())
        })
        .collect();

    let indirectly_mutated = collect_indirectly_mutated_locals(work);
    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        let mut cur_bb = fwd_blocks[bb.id.index()];
        let b_needs = needs.get(&bb.id);
        let b_tape = block_tape.get(&bb.id);
        let mut frame_ops: BTreeMap<usize, Operand> = BTreeMap::new();
        let mut written_after_cache: BTreeMap<(usize, LocalId), bool> = BTreeMap::new();
        let mut check_written_after = |si: usize, l: LocalId| -> bool {
            *written_after_cache.entry((si, l)).or_insert_with(|| {
                if indirectly_mutated.contains(&l) {
                    return true;
                }
                let in_stmts = bb.stmts.iter().skip(si).any(|s| {
                    let mut defs = BTreeSet::new();
                    record_stmt_defs(s, &mut defs);
                    defs.contains(&l)
                });
                if in_stmts {
                    return true;
                }
                let mut tdefs = BTreeSet::new();
                record_term_defs(&bb.terminator, &mut tdefs);
                tdefs.contains(&l)
            })
        };

        for (si, stmt) in bb.stmts.iter().enumerate() {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, stmt.span());
            // Save pre-write operands before executing `stmt`.
            if let Some(need) = b_needs.and_then(|m| m.get(&si)) {
                for (slot_id, ty, sexpr) in &need.slots {
                    let val_op = match sexpr {
                        SavedExpr::Lhs(op) | SavedExpr::Rhs(op) | SavedExpr::Unary(op) => copy_saved_operand(op, &map_local),
                        SavedExpr::IndexLocal(il) => Operand::copy_local(map_local(*il)),
                        SavedExpr::Result(_) => continue,
                    };
                    if b_tape.is_some() {
                        let orig_plain = match sexpr {
                            SavedExpr::Lhs(Operand::Copy(p) | Operand::Move(p))
                            | SavedExpr::Rhs(Operand::Copy(p) | Operand::Move(p))
                            | SavedExpr::Unary(Operand::Copy(p) | Operand::Move(p))
                                if p.is_plain_local() =>
                            {
                                Some(p.local)
                            }
                            SavedExpr::IndexLocal(il) => Some(*il),
                            _ => None,
                        };
                        if let Some(ol) = orig_plain {
                            if !check_written_after(si, ol) {
                                frame_ops.insert(*slot_id, val_op);
                                continue;
                            }
                        }
                        let tmp = ctx.assign_new("__ad_svt", ty.clone(), Rvalue::Use(val_op));
                        frame_ops.insert(*slot_id, Operand::copy_local(tmp));
                    } else if let Some(&lid) = scalar_saved.get(slot_id) {
                        ctx.assign(Place::local(lid), Rvalue::Use(val_op));
                    }
                }
            }
            // Snapshot borrow index / subslice bounds at `si` before statement execution.
            if let Some(caps) = shadow_captures.get(&(bb.id, si)) {
                for (cap_l, val_op) in caps {
                    ctx.assign(Place::local(*cap_l), Rvalue::Use(val_op.clone()));
                }
            }
            // Execute original primal statement.
            match stmt {
                Statement::Drop { .. } => {}
                other => ctx.push(remap_stmt_basic(module, work, other, &map_local)),
            }
            // Emit parallel borrow/subslice shadow binding right after the primal binding.
            if let Some((aid, rv)) = shadow_by_pos.get(&(bb.id, si)) {
                ctx.assign(Place::local(*aid), rv.clone());
            }
            // Save post-write result operands (`exp`, `div`, `sqrt`, `tan`, `pow`).
            if let Some(need) = b_needs.and_then(|m| m.get(&si)) {
                for (slot_id, ty, sexpr) in &need.slots {
                    if let SavedExpr::Result(p) = sexpr {
                        let val_op = Operand::Copy(map_place(p, &map_local));
                        if b_tape.is_some() {
                            if p.is_plain_local() && !check_written_after(si + 1, p.local) {
                                frame_ops.insert(*slot_id, val_op);
                            } else {
                                let tmp = ctx.assign_new("__ad_svr", ty.clone(), Rvalue::Use(val_op));
                                frame_ops.insert(*slot_id, Operand::copy_local(tmp));
                            }
                        } else if let Some(&lid) = scalar_saved.get(slot_id) {
                            ctx.assign(Place::local(lid), Rvalue::Use(val_op));
                        }
                    }
                }
            }
            cur_bb = ctx.cur_bb;
        }

        // Handle terminator (including intrinsic call input save and pred recording).
        if bb.id == exit_bb {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, span);
            if let Some(&ret_adj) = adj_local.get(&ret_local) {
                let seed_op = match seed_param {
                    Some(sp) => Operand::copy_local(sp),
                    None => Operand::Const(scalar_one(&work.ret_ty).unwrap_or(ConstValue::F64(1.0))),
                };
                ctx.assign(Place::local(ret_adj), Rvalue::Use(seed_op));
            }
            let end = ctx.cur_bb;
            ctx.func.blocks[end.index()].set_term(Terminator::Goto(rev_blocks[bb.id.index()]));
            continue;
        }

        let make_edge = |out: &mut Function, succ: BlockId, from: BlockId, s: Span| -> BlockId {
            if !multi_pred_blocks.contains(&succ) {
                return fwd_blocks[succ.index()];
            }
            let tramp = out.add_block();
            if let Some(pt) = pred_tape {
                out.blocks[tramp.index()].push(Statement::ColumnsPush {
                    columns: Place::local(pt),
                    value: Operand::Const(ConstValue::U32(from.0)),
                    span: s,
                });
            } else if let Some(&pl) = pred_local.get(&succ) {
                out.blocks[tramp.index()].push(Statement::Assign {
                    place: Place::local(pl),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(from.0))),
                    span: s,
                });
            }
            out.blocks[tramp.index()].set_term(Terminator::Goto(fwd_blocks[succ.index()]));
            tramp
        };

        // Save intrinsic call arg before pushing frame.
        let term_si = bb.stmts.len();
        if let Some(need) = b_needs.and_then(|m| m.get(&term_si)) {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, bb.terminator.span());
            for (slot_id, ty, sexpr) in &need.slots {
                if let SavedExpr::Unary(op) = sexpr {
                    let val_op = copy_saved_operand(op, &map_local);
                    if b_tape.is_some() {
                        let tmp = ctx.assign_new("__ad_svi", ty.clone(), Rvalue::Use(val_op));
                        frame_ops.insert(*slot_id, Operand::copy_local(tmp));
                    } else if let Some(&lid) = scalar_saved.get(slot_id) {
                        ctx.assign(Place::local(lid), Rvalue::Use(val_op));
                    }
                }
            }
            cur_bb = ctx.cur_bb;
        }

        // Flush bundled frame once per block right before leaving block.
        if let Some(&(tape_l, sid, ref slot_to_field, ref field_tys)) = b_tape {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, bb.terminator.span());
            let mut ops = vec![Operand::Const(ConstValue::Unit); field_tys.len()];
            for (&slot_id, &fidx) in slot_to_field {
                if let Some(op) = frame_ops.get(&slot_id) {
                    ops[fidx as usize] = op.clone();
                }
            }
            let frame_v = ctx.assign_new(
                "__ad_frv",
                Type::Struct(sid),
                Rvalue::Aggregate { kind: AggregateKind::Struct(sid), operands: ops },
            );
            ctx.push(Statement::ColumnsPush {
                columns: Place::local(tape_l),
                value: Operand::copy_local(frame_v),
                span: bb.terminator.span(),
            });
            cur_bb = ctx.cur_bb;
        }

        match &bb.terminator {
            Terminator::Goto(t) => {
                if multi_pred_blocks.contains(t) {
                    if let Some(pt) = pred_tape {
                        out.blocks[cur_bb.index()].push(Statement::ColumnsPush {
                            columns: Place::local(pt),
                            value: Operand::Const(ConstValue::U32(bb.id.0)),
                            span,
                        });
                    } else if let Some(&pl) = pred_local.get(t) {
                        out.blocks[cur_bb.index()].push(Statement::Assign {
                            place: Place::local(pl),
                            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(bb.id.0))),
                            span,
                        });
                    }
                }
                out.blocks[cur_bb.index()].set_term(Terminator::Goto(fwd_blocks[t.index()]));
            }
            Terminator::Branch { cond, then_block, else_block, span: bspan } => {
                let td = make_edge(&mut out, *then_block, bb.id, *bspan);
                let ed = make_edge(&mut out, *else_block, bb.id, *bspan);
                out.blocks[cur_bb.index()].set_term(Terminator::Branch {
                    cond: map_operand(cond, &map_local),
                    then_block: td,
                    else_block: ed,
                    span: *bspan,
                });
            }
            Terminator::SwitchInt { discr, targets, otherwise, span: sspan } => {
                let mapped_targets: Vec<(u64, BlockId)> = targets
                    .iter()
                    .map(|(v, b)| (*v, make_edge(&mut out, *b, bb.id, *sspan)))
                    .collect();
                let oth = make_edge(&mut out, *otherwise, bb.id, *sspan);
                out.blocks[cur_bb.index()].set_term(Terminator::SwitchInt {
                    discr: map_operand(discr, &map_local),
                    targets: mapped_targets,
                    otherwise: oth,
                    span: *sspan,
                });
            }
            Terminator::Call { callee, args, dst, next, span: cspan } => {
                let target = make_edge(&mut out, *next, bb.id, *cspan);
                out.blocks[cur_bb.index()].set_term(Terminator::Call {
                    callee: map_operand(callee, &map_local),
                    args: args.iter().map(|a| map_operand(a, &map_local)).collect(),
                    dst: dst.as_ref().map(|p| map_place(p, &map_local)),
                    next: target,
                    span: *cspan,
                });
            }
            Terminator::Trap { code, span: tspan } => {
                out.blocks[cur_bb.index()].set_term(Terminator::Trap { code: *code, span: *tspan });
            }
            Terminator::Unreachable { span: uspan } => {
                out.blocks[cur_bb.index()].set_term(Terminator::Unreachable { span: *uspan });
            }
            Terminator::Return { .. } => {}
        }
    }

    // Emit reverse pass blocks.
    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        let mut cur_bb = rev_blocks[bb.id.index()];
        let b_needs = needs.get(&bb.id);
        let mut frame_local: Option<(LocalId, &BTreeMap<usize, u32>)> = None;

        if let Some(&(tape_l, sid, ref slot_to_field, _)) = block_tape.get(&bb.id) {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, bb.terminator.span());
            let fl = ctx.func.add_local("__ad_pop", Type::Struct(sid), true, bb.terminator.span());
            ctx.push(Statement::ColumnsPop {
                columns: Place::local(tape_l),
                dst: Some(Place::local(fl)),
                span: bb.terminator.span(),
            });
            frame_local = Some((fl, slot_to_field));
            cur_bb = ctx.cur_bb;
        }

        let load_saved = |slot_id: usize| -> Option<Operand> {
            if let Some((fl, s2f)) = frame_local {
                let fidx = *s2f.get(&slot_id)?;
                Some(Operand::Copy(Place::local(fl).field(fidx)))
            } else {
                scalar_saved.get(&slot_id).copied().map(Operand::copy_local)
            }
        };

        // Reverse intrinsic call terminator (if any), emitting terminator-scoped shadows first.
        if let Some(shadows) = rev_term_shadows.get(&bb.id) {
            let tspan = bb.terminator.span();
            for (aid, rv) in shadows {
                out.blocks[cur_bb.index()].push(Statement::Assign {
                    place: Place::local(*aid),
                    rvalue: rv.clone(),
                    span: tspan,
                });
            }
        }
        {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, bb.terminator.span());
            emit_rev_intrinsic_call(
                module,
                work,
                bb,
                b_needs,
                &load_saved,
                active_locals,
                &adj_local,
                term_borrow_env.get(&bb.id),
                &map_local,
                tmap,
                &mut ctx,
            );
            cur_bb = ctx.cur_bb;
        }

        // Reverse statements from last to first.
        let cur_block_locals = rev_info.block_local_adjs.get(&bb.id).unwrap_or(&empty_block_locals);
        let mut rstate = RevBlockState {
            info: &rev_info,
            bb_stmts: &bb.stmts,
            cur_si: 0,
            cur_block_locals,
            zero_adjs: cur_block_locals.clone(),
            aliases: BTreeMap::new(),
        };
        for (si, stmt) in bb.stmts.iter().enumerate().rev() {
            rstate.cur_si = si;
            if let Some(shadows) = rev_stmt_shadows.get(&(bb.id, si)) {
                for (aid, rv) in shadows {
                    out.blocks[cur_bb.index()].push(Statement::Assign {
                        place: Place::local(*aid),
                        rvalue: rv.clone(),
                        span,
                    });
                }
            }
            let mut ctx = EmitCtx::new(&mut out, cur_bb, stmt.span());
            if let Some(flush) = imm_flushes.get(&(bb.id, si)) {
                emit_accum_into(
                    module,
                    ctx.func,
                    ctx.cur_bb,
                    flush.dst.clone(),
                    &flush.ty,
                    Operand::copy_local(flush.aid),
                    false,
                    stmt.span(),
                );
                let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &flush.ty, stmt.span());
                ctx.assign(Place::local(flush.aid), Rvalue::Use(z));
            } else {
                let saved = SavedBundle::from_need(b_needs.and_then(|m| m.get(&si)), &load_saved);
                emit_reverse_stmt(
                    module,
                    work,
                    stmt,
                    active_locals,
                    &adj_local,
                    stmt_borrow_env.get(&(bb.id, si)),
                    &map_local,
                    &saved,
                    tmap,
                    &mut rstate,
                    &mut ctx,
                );
            }
            cur_bb = ctx.cur_bb;
        }

        // Dispatch back to predecessor block (or epilogue at entry).
        let rpreds: Vec<BlockId> = cfg.preds[bb.id.index()]
            .iter()
            .copied()
            .filter(|p| cfg.reachable[p.index()])
            .collect();
        if bb.id == work.entry_block && !entry_has_loop_back {
            out.blocks[cur_bb.index()].set_term(Terminator::Goto(epilogue_bb));
        } else if bb.id == work.entry_block {
            let prev_id = out.add_local("__ad_pp_e", Type::U32, true, span);
            if let Some(pt) = pred_tape {
                out.blocks[cur_bb.index()].push(Statement::ColumnsPop {
                    columns: Place::local(pt),
                    dst: Some(Place::local(prev_id)),
                    span,
                });
            }
            let mut targets: Vec<(u64, BlockId)> = rpreds
                .iter()
                .map(|p| (p.0 as u64, rev_blocks[p.index()]))
                .collect();
            targets.sort_by_key(|(v, _)| *v);
            out.blocks[cur_bb.index()].set_term(Terminator::SwitchInt {
                discr: Operand::copy_local(prev_id),
                targets,
                otherwise: epilogue_bb,
                span,
            });
        } else {
            match rpreds.len() {
                0 => out.blocks[cur_bb.index()].set_term(Terminator::Goto(epilogue_bb)),
                1 => out.blocks[cur_bb.index()].set_term(Terminator::Goto(rev_blocks[rpreds[0].index()])),
                _ => {
                    let prev_id = if let Some(pt) = pred_tape {
                        let pl = out.add_local("__ad_pp", Type::U32, true, span);
                        out.blocks[cur_bb.index()].push(Statement::ColumnsPop {
                            columns: Place::local(pt),
                            dst: Some(Place::local(pl)),
                            span,
                        });
                        pl
                    } else {
                        pred_local[&bb.id]
                    };
                    let mut targets: Vec<(u64, BlockId)> = rpreds[..rpreds.len() - 1]
                        .iter()
                        .map(|p| (p.0 as u64, rev_blocks[p.index()]))
                        .collect();
                    let otherwise = rev_blocks[rpreds[rpreds.len() - 1].index()];
                    targets.sort_by_key(|(v, _)| *v);
                    out.blocks[cur_bb.index()].set_term(Terminator::SwitchInt {
                        discr: Operand::copy_local(prev_id),
                        targets,
                        otherwise,
                        span,
                    });
                }
            }
        }
    }

    // Epilogue: drop all Columns tapes and return `(ret_val, grads)`.
    let mut ctx = EmitCtx::new(&mut out, epilogue_bb, span);
    for tape_l in tapes_to_drop {
        ctx.push(Statement::Drop { place: Place::local(tape_l), span });
    }
    let ret_val = emit_pack_return(module, work, plan, ret_local, &adj_local, &map_local, &grad_tys, &mut ctx);
    let end = ctx.cur_bb;
    ctx.func.blocks[end.index()].set_term(Terminator::Return {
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
            estimated_tape_bytes: tape_bytes_est,
            checkpoint_slots: 0,
            window_iters: 0,
            checkpointed_loops: 0,
            taped_loops: cfg.loops.len(),
            recomputed_locals: 0,
            stored_values,
            active_params: plan.active_params.clone(),
            tape_is_stack_only: !has_loops,
        },
    })
}

/// Emits bounded-memory reverse-mode AD using fixed-size stack checkpoint + window arrays
/// with online stride-doubling checkpoint compaction (exact, zero heap allocation).
#[allow(clippy::too_many_arguments)]
fn build_checkpointed_reverse(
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
    cp: &super::budget::CheckpointPlan,
    tmap: &mut TangentMap,
) -> Result<AutodiffReport, AutodiffError> {
    let span = orig.span;
    let lp = &cfg.loops[0];
    let LoopStrategy::CheckpointRecompute { checkpoint_slots, window_iters } = cp.strategy else {
        return build_general_reverse(module, orig, work, ret_local, exit_bb, cfg, active_locals, gen_name, options, plan, tmap);
    };

    // Order `lp.body` blocks topologically ignoring back-edge to `lp.header`.
    let topo_body = topo_sort_subset(work, &lp.body, lp.header);
    // `post_blocks`: reachable from `lp.body` (outside `lp.body`).
    // `pre_blocks`: reachable from entry, outside `lp.body` and `post_blocks` (incl. bypass branches).
    let mut post_blocks: BTreeSet<BlockId> = BTreeSet::new();
    {
        let mut stack: Vec<BlockId> = lp
            .body
            .iter()
            .flat_map(|b| work.blocks[b.index()].terminator.successors())
            .filter(|s| s.index() < work.blocks.len() && cfg.reachable[s.index()] && !lp.body.contains(s))
            .collect();
        while let Some(b) = stack.pop() {
            if !post_blocks.insert(b) {
                continue;
            }
            for s in work.blocks[b.index()].terminator.successors() {
                if s.index() < work.blocks.len() && cfg.reachable[s.index()] && !lp.body.contains(&s) && !post_blocks.contains(&s) {
                    stack.push(s);
                }
            }
        }
    }
    if post_blocks.iter().any(|&b| can_reach(work, b, lp.header, &lp.body)) {
        return Err(AutodiffError::new(
            "E_AD_BUDGET_EXCEEDED",
            "post-loop path re-enters loop header; bounded checkpointing requires a single acyclic loop region",
            &orig.name,
            orig.span,
        ));
    }
    let pre_blocks: BTreeSet<BlockId> = (0..work.blocks.len())
        .map(|i| BlockId(i as u32))
        .filter(|b| cfg.reachable[b.index()] && !lp.body.contains(b) && !post_blocks.contains(b))
        .collect();
    if !post_blocks.contains(&exit_bb) {
        return Err(AutodiffError::new(
            "E_AD_BUDGET_EXCEEDED",
            "exit block is not dominated by loop exit; bounded checkpointing requires a post-loop exit",
            &orig.name,
            orig.span,
        ));
    }

    let needs = collect_saved_needs(module, work, cfg, active_locals, true);
    let live_state = loop_entry_live_locals(work, lp);

    // Build checkpoint state struct `{ iter: u32, s0, s1, ... }`.
    let mut cp_field_tys = vec![Type::U32];
    for &l in &live_state {
        cp_field_tys.push(work.locals[l.index()].ty.clone());
    }
    let cp_sid = add_frame_struct(module, format!("__ad_cp_{}_{}", orig.id.0, module.structs.len()), &cp_field_tys, span);

    // Build per-iteration frame struct `{ took_b: bool..., saved_slots... }`.
    let mut iter_field_tys = Vec::new();
    let mut took_field: BTreeMap<BlockId, u32> = BTreeMap::new();
    let mut slot_field: BTreeMap<usize, u32> = BTreeMap::new();
    let mut stored_values = 0usize;
    for &b in &topo_body {
        took_field.insert(b, iter_field_tys.len() as u32);
        iter_field_tys.push(Type::Bool);
        if let Some(bm) = needs.get(&b) {
            for need in bm.values() {
                for (slot_id, ty, _) in &need.slots {
                    slot_field.insert(*slot_id, iter_field_tys.len() as u32);
                    iter_field_tys.push(ty.clone());
                    stored_values += 1;
                }
            }
        }
    }
    let iter_sid = add_frame_struct(module, format!("__ad_if_{}_{}", orig.id.0, module.structs.len()), &iter_field_tys, span);

    let (combined_ret, grad_tys) = build_return_type(module, work, plan, tmap);
    let mut out = Function::new(gen_name.to_owned(), combined_ret, span);
    out.is_pub = orig.is_pub;
    out.is_fast_math = orig.is_fast_math;

    let RevSetup { seed_param, adj_local, col_view_adjs: _col_adjs, local_offset, adj_to_zero } =
        setup_reverse_params_and_adjoints(module, work, options, plan, tmap, &mut out, active_locals);
    let map_local = |l: LocalId| -> LocalId {
        if l.index() < work.param_count { l } else { LocalId(l.0 + local_offset) }
    };

    // Scalar saved locals for pre/post acyclic blocks.
    let mut scalar_saved: BTreeMap<usize, LocalId> = BTreeMap::new();
    for (&bid, bm) in &needs {
        if lp.body.contains(&bid) {
            continue;
        }
        for need in bm.values() {
            for (slot_id, ty, _) in &need.slots {
                scalar_saved.insert(*slot_id, out.add_local(format!("__ad_sv_{slot_id}"), ty.clone(), true, span));
                stored_values += 1;
            }
        }
    }

    // Predecessor locals for acyclic pre/post blocks.
    let mut pred_local: BTreeMap<BlockId, LocalId> = BTreeMap::new();
    for b in pre_blocks.iter().chain(post_blocks.iter()) {
        if *b == work.entry_block {
            continue;
        }
        let rcnt = cfg.preds[b.index()]
            .iter()
            .filter(|p| cfg.reachable[p.index()] && (pre_blocks.contains(p) || post_blocks.contains(p) || lp.body.contains(p)))
            .count();
        if rcnt >= 2 {
            pred_local.insert(*b, out.add_local(format!("__ad_pr_{}", b.0), Type::U32, true, span));
        }
    }

    // Fixed-size stack arrays for checkpoints & replay window + scalar `iter_frame`/`exit_frame` (ZERO heap allocation!).
    let cp_arr_ty = Type::Array(Box::new(Type::Struct(cp_sid)), checkpoint_slots as u32);
    let win_arr_ty = Type::Array(Box::new(Type::Struct(iter_sid)), window_iters as u32);
    let iter_fr_ty = Type::Struct(iter_sid);
    let actual_peak_bytes = storage_bytes(module, &cp_arr_ty)
        .saturating_add(storage_bytes(module, &win_arr_ty))
        .saturating_add(storage_bytes(module, &iter_fr_ty).saturating_mul(2));
    if let MemoryBudget::Bytes(limit) = options.memory_budget {
        if actual_peak_bytes > limit {
            return Err(AutodiffError::new(
                "E_AD_BUDGET_EXCEEDED",
                format!("actual ABI checkpoint + window + scalar frames ({actual_peak_bytes} B) exceed budget {limit} B"),
                &orig.name,
                orig.span,
            ));
        }
    }
    let cp_buf = out.add_local("__ad_cp_buf", cp_arr_ty.clone(), true, span);
    let win_buf = out.add_local("__ad_win_buf", win_arr_ty.clone(), true, span);
    // Dedicated return snapshot so checkpoint replay can never clobber `ret_local`!
    let saved_ret = out.add_local("__ad_ret_sv", work.ret_ty.clone(), true, span);
    let cp_len = out.add_local("__ad_cp_len", Type::U32, true, span);
    let cp_stride = out.add_local("__ad_cp_stride", Type::U32, true, span);
    let cur_iter = out.add_local("__ad_iter", Type::U32, true, span);
    let total_iters = out.add_local("__ad_total", Type::U32, true, span);
    let win_start = out.add_local("__ad_wstart", Type::U32, true, span);
    let win_end = out.add_local("__ad_wend", Type::U32, true, span);
    let exit_frame = out.add_local("__ad_exit_fr", Type::Struct(iter_sid), true, span);
    let iter_frame = out.add_local("__ad_cur_fr", Type::Struct(iter_sid), true, span);
    let rev_iter = out.add_local("__ad_riter", Type::U32, true, span);
    let replay_iter = out.add_local("__ad_rep_i", Type::U32, true, span);
    let seg_start = out.add_local("__ad_seg_s", Type::U32, true, span);

    // Initialize checkpoints, window, scalars, and adjoints in entry block.
    let init_bb = out.add_block();
    out.entry_block = init_bb;
    {
        let mut ctx = EmitCtx::new(&mut out, init_bb, span);
        let z_cp = emit_zero_struct(module, ctx.func, ctx.cur_bb, cp_sid, span);
        let cp_init: Vec<Operand> = (0..checkpoint_slots).map(|_| z_cp.clone()).collect();
        ctx.assign(Place::local(cp_buf), Rvalue::Aggregate { kind: AggregateKind::Array(Type::Struct(cp_sid)), operands: cp_init });
        let z_fr = emit_zero_struct(module, ctx.func, ctx.cur_bb, iter_sid, span);
        let win_init: Vec<Operand> = (0..window_iters).map(|_| z_fr.clone()).collect();
        ctx.assign(Place::local(win_buf), Rvalue::Aggregate { kind: AggregateKind::Array(Type::Struct(iter_sid)), operands: win_init });
        ctx.assign(Place::local(exit_frame), Rvalue::Use(z_fr.clone()));
        ctx.assign(Place::local(iter_frame), Rvalue::Use(z_fr));
        ctx.assign(Place::local(cp_len), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(cp_stride), Rvalue::Use(Operand::Const(ConstValue::U32(1))));
        ctx.assign(Place::local(cur_iter), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(total_iters), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(win_start), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(win_end), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        let z_ret = emit_zero_value(module, ctx.func, ctx.cur_bb, &work.ret_ty, span);
        ctx.assign(Place::local(saved_ret), Rvalue::Use(z_ret));
        for &lid in scalar_saved.values() {
            let ty = ctx.func.locals[lid.index()].ty.clone();
            let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &ty, span);
            ctx.assign(Place::local(lid), Rvalue::Use(z));
        }
        for &aid in &adj_to_zero {
            let dty = ctx.func.locals[aid.index()].ty.clone();
            let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &dty, span);
            ctx.assign(Place::local(aid), Rvalue::Use(z));
        }
        // Zero any original non-param locals in live_state so initial checkpoint snapshot never reads uninit.
        for &ll in &live_state {
            if ll.index() >= work.param_count {
                let lty = work.locals[ll.index()].ty.clone();
                let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &lty, span);
                ctx.assign(Place::local(map_local(ll)), Rvalue::Use(z));
            }
        }
    }

    let fwd_pre: BTreeMap<BlockId, BlockId> = pre_blocks.iter().map(|&b| (b, out.add_block())).collect();
    let fwd_post: BTreeMap<BlockId, BlockId> = post_blocks.iter().map(|&b| (b, out.add_block())).collect();
    let rev_pre: BTreeMap<BlockId, BlockId> = pre_blocks.iter().map(|&b| (b, out.add_block())).collect();
    let rev_post: BTreeMap<BlockId, BlockId> = post_blocks.iter().map(|&b| (b, out.add_block())).collect();
    let fwd_loop_hdr = out.add_block();
    let rev_exit_fr_bb = out.add_block();
    let rev_loop_hdr = out.add_block();
    let epilogue_bb = out.add_block();

    // Jump from init to entry block (which is either in `pre_blocks` or IS `lp.header`).
    let entry_dest = if work.entry_block == lp.header {
        fwd_loop_hdr
    } else {
        fwd_pre[&work.entry_block]
    };
    out.blocks[init_bb.index()].set_term(Terminator::Goto(entry_dest));

    // Emit pre-loop forward blocks (routing bypass edges directly to `fwd_post`).
    for &b in &pre_blocks {
        emit_acyclic_fwd_block(
            module, work, b, fwd_pre[&b], &needs, &scalar_saved, &pred_local,
            &map_local,
            &|t| {
                if t == lp.header {
                    fwd_loop_hdr
                } else if post_blocks.contains(&t) {
                    fwd_post[&t]
                } else {
                    fwd_pre[&t]
                }
            },
            &mut out,
        );
    }

    // Emit forward loop header with online checkpoint compaction.
    {
        let mut ctx = EmitCtx::new(&mut out, fwd_loop_hdr, span);
        // Save checkpoint if `cur_iter % cp_stride == 0` (always save iter=0 into cp_buf[0]).
        let rem = ctx.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(cur_iter), Operand::copy_local(cp_stride));
        let should_cp = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(rem), Operand::Const(ConstValue::U32(0)));
        let allow_more = if checkpoint_slots == 1 {
            ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(cp_len), Operand::Const(ConstValue::U32(0)))
        } else {
            ctx.assign_new("__ad_am", Type::Bool, Rvalue::Use(Operand::Const(ConstValue::Bool(true))))
        };
        let do_cp = ctx.binop(BinOp::And, Type::Bool, Operand::copy_local(should_cp), Operand::copy_local(allow_more));
        ctx.branch_if(
            Operand::copy_local(do_cp),
            |c| {
                if checkpoint_slots > 1 {
                    let is_full = c.binop(BinOp::Ge, Type::Bool, Operand::copy_local(cp_len), Operand::Const(ConstValue::U32(checkpoint_slots as u32)));
                    c.branch_if(
                        Operand::copy_local(is_full),
                        |c2| {
                            // Keep slot 0 pinned at iter 0; compact slots 2, 4, ... -> 1, 2, ...
                            let j = c2.assign_new("__ad_cj", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(1))));
                            let chdr = c2.func.add_block();
                            let cbody = c2.func.add_block();
                            let cend = c2.func.add_block();
                            let prev = c2.cur_bb;
                            c2.func.blocks[prev.index()].set_term(Terminator::Goto(chdr));
                            let mut hc = EmitCtx::new(c2.func, chdr, span);
                            let src_i = hc.binop(BinOp::CheckedMul, Type::U32, Operand::copy_local(j), Operand::Const(ConstValue::U32(2)));
                            let cont = hc.binop(BinOp::Lt, Type::Bool, Operand::copy_local(src_i), Operand::Const(ConstValue::U32(checkpoint_slots as u32)));
                            let hcur = hc.cur_bb;
                            hc.func.blocks[hcur.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cont), then_block: cbody, else_block: cend, span });
                            let mut bc = EmitCtx::new(c2.func, cbody, span);
                            let val = Operand::Copy(Place::local(cp_buf).index(src_i));
                            bc.assign(Place::local(cp_buf).index(j), Rvalue::Use(val));
                            let jnext = bc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(j), Operand::Const(ConstValue::U32(1)));
                            bc.assign(Place::local(j), Rvalue::Use(Operand::copy_local(jnext)));
                            let bcur = bc.cur_bb;
                            bc.func.blocks[bcur.index()].set_term(Terminator::Goto(chdr));
                            c2.cur_bb = cend;
                            c2.assign(Place::local(cp_len), Rvalue::Use(Operand::copy_local(j)));
                            let st2 = c2.binop(BinOp::CheckedMul, Type::U32, Operand::copy_local(cp_stride), Operand::Const(ConstValue::U32(2)));
                            c2.assign(Place::local(cp_stride), Rvalue::Use(Operand::copy_local(st2)));
                        },
                        |_| {},
                    );
                }
                // Re-check stride alignment after doubling so odd `checkpoint_slots` keep uniform 2^k spacing.
                let rem2 = c.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(cur_iter), Operand::copy_local(cp_stride));
                let still_aligned = c.binop(BinOp::Eq, Type::Bool, Operand::copy_local(rem2), Operand::Const(ConstValue::U32(0)));
                c.branch_if(
                    Operand::copy_local(still_aligned),
                    |wc| {
                        let mut ops = vec![Operand::copy_local(cur_iter)];
                        for &ll in &live_state {
                            ops.push(Operand::copy_local(map_local(ll)));
                        }
                        let snap = wc.assign_new("__ad_snap", Type::Struct(cp_sid), Rvalue::Aggregate { kind: AggregateKind::Struct(cp_sid), operands: ops });
                        wc.assign(Place::local(cp_buf).index(cp_len), Rvalue::Use(Operand::copy_local(snap)));
                        let nl = wc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(cp_len), Operand::Const(ConstValue::U32(1)));
                        wc.assign(Place::local(cp_len), Rvalue::Use(Operand::copy_local(nl)));
                    },
                    |_| {},
                );
            },
            |_| {},
        );
        // Zero `iter_frame` bools before running one body iteration.
        let z_fr = emit_zero_struct(module, ctx.func, ctx.cur_bb, iter_sid, span);
        ctx.assign(Place::local(iter_frame), Rvalue::Use(z_fr));

        let next_win_start = ctx.cur_bb;
        let body_bbs: BTreeMap<BlockId, BlockId> = topo_body.iter().map(|&b| (b, ctx.func.add_block())).collect();
        ctx.func.blocks[next_win_start.index()].set_term(Terminator::Goto(body_bbs[&lp.header]));

        // Emit forward iteration body (records into `iter_frame`; on latch writes `win_buf[iter % W]`; on exit writes `exit_frame`).
        emit_loop_body_forward(
            module, work, lp, &topo_body, &body_bbs, &needs, &took_field, &slot_field, iter_frame,
            &map_local,
            &mut |c, _from| {
                let slot = c.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(cur_iter), Operand::Const(ConstValue::U32(window_iters as u32)));
                c.assign(Place::local(win_buf).index(slot), Rvalue::Use(Operand::copy_local(iter_frame)));
                let ni = c.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(cur_iter), Operand::Const(ConstValue::U32(1)));
                c.assign(Place::local(cur_iter), Rvalue::Use(Operand::copy_local(ni)));
                // Update rolling window range `[win_start, win_end)`.
                c.assign(Place::local(win_end), Rvalue::Use(Operand::copy_local(cur_iter)));
                let gt_w = c.binop(BinOp::Gt, Type::Bool, Operand::copy_local(cur_iter), Operand::Const(ConstValue::U32(window_iters as u32)));
                let ws = c.select_val(
                    Operand::copy_local(gt_w),
                    Type::U32,
                    |c2| Operand::copy_local(c2.binop(BinOp::CheckedSub, Type::U32, Operand::copy_local(cur_iter), Operand::Const(ConstValue::U32(window_iters as u32)))),
                    |_| Operand::Const(ConstValue::U32(0)),
                );
                c.assign(Place::local(win_start), Rvalue::Use(Operand::copy_local(ws)));
                fwd_loop_hdr
            },
            &|c, target, from| {
                c.assign(Place::local(exit_frame), Rvalue::Use(Operand::copy_local(iter_frame)));
                c.assign(Place::local(total_iters), Rvalue::Use(Operand::copy_local(cur_iter)));
                if let Some(&pl) = pred_local.get(&target) {
                    c.assign(Place::local(pl), Rvalue::Use(Operand::Const(ConstValue::U32(from.0))));
                }
                fwd_post[&target]
            },
            ctx.func,
        );
    }

    // Emit post-loop forward blocks.
    for &b in &post_blocks {
        if b == exit_bb {
            let mut ctx = EmitCtx::new(&mut out, fwd_post[&b], span);
            let b_needs = needs.get(&b);
            emit_acyclic_block_stmts(module, work, b, b_needs, &scalar_saved, &map_local, &mut ctx);
            ctx.assign(Place::local(saved_ret), Rvalue::Use(Operand::copy_local(map_local(ret_local))));
            if let Some(&ret_adj) = adj_local.get(&ret_local) {
                let seed_op = match seed_param {
                    Some(sp) => Operand::copy_local(sp),
                    None => Operand::Const(scalar_one(&work.ret_ty).unwrap_or(ConstValue::F64(1.0))),
                };
                ctx.assign(Place::local(ret_adj), Rvalue::Use(seed_op));
            }
            let end = ctx.cur_bb;
            ctx.func.blocks[end.index()].set_term(Terminator::Goto(rev_post[&b]));
        } else {
            emit_acyclic_fwd_block(
                module, work, b, fwd_post[&b], &needs, &scalar_saved, &pred_local,
                &map_local, &|t| fwd_post[&t], &mut out,
            );
        }
    }

    let rev_info = analyze_rev_block_info(work, cfg, ret_local, active_locals, &adj_local);

    // Reverse post-loop blocks back to `rev_exit_fr_bb` (or bypass predecessor in `pre_blocks`).
    let mut rev_post_targets: BTreeMap<BlockId, BlockId> = BTreeMap::new();
    for (&b, &rb) in &rev_post {
        rev_post_targets.insert(b, rb);
    }
    for (&b, &rb) in &rev_pre {
        rev_post_targets.insert(b, rb);
    }
    for &b in &lp.body {
        rev_post_targets.insert(b, rev_exit_fr_bb);
    }
    for &b in &post_blocks {
        let mut ctx = EmitCtx::new(&mut out, rev_post[&b], span);
        emit_rev_block_body(module, work, b, &needs, &|sid| scalar_saved.get(&sid).copied().map(Operand::copy_local), active_locals, &adj_local, &map_local, tmap, &rev_info, &mut ctx);
        let rpreds: Vec<BlockId> = cfg.preds[b.index()]
            .iter()
            .copied()
            .filter(|p| cfg.reachable[p.index()])
            .collect();
        let all_from_loop = !rpreds.is_empty() && rpreds.iter().all(|p| lp.body.contains(p));
        let next_bb = if all_from_loop {
            rev_exit_fr_bb
        } else {
            dispatch_acyclic_preds(&mut ctx, b, &rpreds, &pred_local, &rev_post_targets, epilogue_bb, span)
        };
        let end = ctx.cur_bb;
        ctx.func.blocks[end.index()].set_term(Terminator::Goto(next_bb));
    }

    // Reverse the partial final header/exit iteration from `exit_frame`.
    {
        let mut ctx = EmitCtx::new(&mut out, rev_exit_fr_bb, span);
        emit_reverse_iter_frame(module, work, &topo_body, &needs, &took_field, &slot_field, exit_frame, active_locals, &adj_local, &map_local, tmap, &rev_info, &mut ctx);
        ctx.assign(Place::local(rev_iter), Rvalue::Use(Operand::copy_local(total_iters)));
        let end = ctx.cur_bb;
        ctx.func.blocks[end.index()].set_term(Terminator::Goto(rev_loop_hdr));
    }

    // Reverse loop `rev_iter = total_iters - 1 ..= 0` with replay-from-checkpoint on window miss!
    {
        let mut ctx = EmitCtx::new(&mut out, rev_loop_hdr, span);
        let done = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(rev_iter), Operand::Const(ConstValue::U32(0)));
        let pre_entry_rev = if work.entry_block == lp.header {
            epilogue_bb
        } else {
            let entry_preds: Vec<BlockId> = cfg.preds[lp.header.index()]
                .iter()
                .copied()
                .filter(|p| pre_blocks.contains(p))
                .collect();
            dispatch_acyclic_preds(&mut ctx, lp.header, &entry_preds, &pred_local, &rev_pre, epilogue_bb, span)
        };
        let step_bb = ctx.func.add_block();
        let cur = ctx.cur_bb;
        ctx.func.blocks[cur.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(done),
            then_block: pre_entry_rev,
            else_block: step_bb,
            span,
        });

        let mut sctx = EmitCtx::new(&mut out, step_bb, span);
        let ri1 = sctx.binop(BinOp::CheckedSub, Type::U32, Operand::copy_local(rev_iter), Operand::Const(ConstValue::U32(1)));
        sctx.assign(Place::local(rev_iter), Rvalue::Use(Operand::copy_local(ri1)));

        let ge_ws = sctx.binop(BinOp::Ge, Type::Bool, Operand::copy_local(rev_iter), Operand::copy_local(win_start));
        let lt_we = sctx.binop(BinOp::Lt, Type::Bool, Operand::copy_local(rev_iter), Operand::copy_local(win_end));
        let in_win = sctx.binop(BinOp::And, Type::Bool, Operand::copy_local(ge_ws), Operand::copy_local(lt_we));
        let miss = sctx.unop(UnOp::Not, Type::Bool, Operand::copy_local(in_win));

        sctx.branch_if(
            Operand::copy_local(miss),
            |mc| {
                // Find highest checkpoint `k` with `cp_buf[k].iter <= rev_iter`.
                let best_k = mc.assign_new("__ad_bk", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(0))));
                let scan_k = mc.assign_new("__ad_sk", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(1))));
                let shdr = mc.func.add_block();
                let sbody = mc.func.add_block();
                let sdone = mc.func.add_block();
                let scur = mc.cur_bb;
                mc.func.blocks[scur.index()].set_term(Terminator::Goto(shdr));
                let mut hc = EmitCtx::new(mc.func, shdr, span);
                let slt = hc.binop(BinOp::Lt, Type::Bool, Operand::copy_local(scan_k), Operand::copy_local(cp_len));
                let hcur = hc.cur_bb;
                hc.func.blocks[hcur.index()].set_term(Terminator::Branch { cond: Operand::copy_local(slt), then_block: sbody, else_block: sdone, span });
                let mut bc = EmitCtx::new(mc.func, sbody, span);
                let cp_it = Operand::Copy(Place::local(cp_buf).index(scan_k).field(0));
                let le_ri = bc.binop(BinOp::Le, Type::Bool, cp_it, Operand::copy_local(rev_iter));
                bc.branch_if(Operand::copy_local(le_ri), |u| u.assign(Place::local(best_k), Rvalue::Use(Operand::copy_local(scan_k))), |_| {});
                let knext = bc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(scan_k), Operand::Const(ConstValue::U32(1)));
                bc.assign(Place::local(scan_k), Rvalue::Use(Operand::copy_local(knext)));
                let bcur = bc.cur_bb;
                bc.func.blocks[bcur.index()].set_term(Terminator::Goto(shdr));

                mc.cur_bb = sdone;
                // Restore state from `cp_buf[best_k]`.
                let snap = mc.assign_new("__ad_rs", Type::Struct(cp_sid), Rvalue::Use(Operand::Copy(Place::local(cp_buf).index(best_k))));
                mc.assign(Place::local(replay_iter), Rvalue::Use(Operand::Copy(Place::local(snap).field(0))));
                for (fi, &ll) in live_state.iter().enumerate() {
                    mc.assign(Place::local(map_local(ll)), Rvalue::Use(Operand::Copy(Place::local(snap).field((fi + 1) as u32))));
                }
                // `seg_start = max(replay_iter, (rev_iter + 1).saturating_sub(window_iters))`.
                let target_end = mc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(rev_iter), Operand::Const(ConstValue::U32(1)));
                let gt_w = mc.binop(BinOp::Gt, Type::Bool, Operand::copy_local(target_end), Operand::Const(ConstValue::U32(window_iters as u32)));
                let cand = mc.select_val(
                    Operand::copy_local(gt_w),
                    Type::U32,
                    |c2| Operand::copy_local(c2.binop(BinOp::CheckedSub, Type::U32, Operand::copy_local(target_end), Operand::Const(ConstValue::U32(window_iters as u32)))),
                    |_| Operand::Const(ConstValue::U32(0)),
                );
                let use_cand = mc.binop(BinOp::Gt, Type::Bool, Operand::copy_local(cand), Operand::copy_local(replay_iter));
                let ss = mc.select_val(Operand::copy_local(use_cand), Type::U32, |_| Operand::copy_local(cand), |_| Operand::copy_local(replay_iter));
                mc.assign(Place::local(seg_start), Rvalue::Use(Operand::copy_local(ss)));

                // Replay forward `replay_iter ..= rev_iter`, caching `[seg_start, rev_iter]` into `win_buf`.
                let rhdr = mc.func.add_block();
                let rdone = mc.func.add_block();
                let rcur = mc.cur_bb;
                mc.func.blocks[rcur.index()].set_term(Terminator::Goto(rhdr));
                let mut rc = EmitCtx::new(mc.func, rhdr, span);
                let rle = rc.binop(BinOp::Le, Type::Bool, Operand::copy_local(replay_iter), Operand::copy_local(rev_iter));
                let rrun = rc.func.add_block();
                let rhc = rc.cur_bb;
                rc.func.blocks[rhc.index()].set_term(Terminator::Branch { cond: Operand::copy_local(rle), then_block: rrun, else_block: rdone, span });
                let mut rzc = EmitCtx::new(mc.func, rrun, span);
                let z_fr = emit_zero_struct(module, rzc.func, rzc.cur_bb, iter_sid, span);
                rzc.assign(Place::local(iter_frame), Rvalue::Use(z_fr));
                let rbody_bbs: BTreeMap<BlockId, BlockId> = topo_body.iter().map(|&b| (b, rzc.func.add_block())).collect();
                let rze = rzc.cur_bb;
                rzc.func.blocks[rze.index()].set_term(Terminator::Goto(rbody_bbs[&lp.header]));
                emit_loop_body_forward(
                    module, work, lp, &topo_body, &rbody_bbs, &needs, &took_field, &slot_field, iter_frame,
                    &map_local,
                    &mut |c, _from| {
                        let in_seg = c.binop(BinOp::Ge, Type::Bool, Operand::copy_local(replay_iter), Operand::copy_local(seg_start));
                        c.branch_if(
                            Operand::copy_local(in_seg),
                            |wc| {
                                let slot = wc.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(replay_iter), Operand::Const(ConstValue::U32(window_iters as u32)));
                                wc.assign(Place::local(win_buf).index(slot), Rvalue::Use(Operand::copy_local(iter_frame)));
                            },
                            |_| {},
                        );
                        let ri_n = c.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(replay_iter), Operand::Const(ConstValue::U32(1)));
                        c.assign(Place::local(replay_iter), Rvalue::Use(Operand::copy_local(ri_n)));
                        rhdr
                    },
                    &|_, _, _| rdone,
                    mc.func,
                );
                mc.cur_bb = rdone;
                mc.assign(Place::local(win_start), Rvalue::Use(Operand::copy_local(seg_start)));
                mc.assign(Place::local(win_end), Rvalue::Use(Operand::copy_local(target_end)));
            },
            |_| {},
        );

        let slot = sctx.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(rev_iter), Operand::Const(ConstValue::U32(window_iters as u32)));
        let loaded = sctx.assign_new("__ad_lf", Type::Struct(iter_sid), Rvalue::Use(Operand::Copy(Place::local(win_buf).index(slot))));
        emit_reverse_iter_frame(module, work, &topo_body, &needs, &took_field, &slot_field, loaded, active_locals, &adj_local, &map_local, tmap, &rev_info, &mut sctx);
        let se = sctx.cur_bb;
        sctx.func.blocks[se.index()].set_term(Terminator::Goto(rev_loop_hdr));
    }

    // Reverse pre-loop blocks back to epilogue.
    for &b in &pre_blocks {
        let mut ctx = EmitCtx::new(&mut out, rev_pre[&b], span);
        emit_rev_block_body(module, work, b, &needs, &|sid| scalar_saved.get(&sid).copied().map(Operand::copy_local), active_locals, &adj_local, &map_local, tmap, &rev_info, &mut ctx);
        let next_bb = if b == work.entry_block {
            epilogue_bb
        } else {
            let rpreds: Vec<BlockId> = cfg.preds[b.index()]
                .iter()
                .copied()
                .filter(|p| pre_blocks.contains(p))
                .collect();
            dispatch_acyclic_preds(&mut ctx, b, &rpreds, &pred_local, &rev_pre, epilogue_bb, span)
        };
        let end = ctx.cur_bb;
        ctx.func.blocks[end.index()].set_term(Terminator::Goto(next_bb));
    }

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
            estimated_tape_bytes: actual_peak_bytes,
            checkpoint_slots,
            window_iters,
            checkpointed_loops: 1,
            taped_loops: 0,
            recomputed_locals: live_state.len(),
            stored_values,
            active_params: plan.active_params.clone(),
            tape_is_stack_only: true,
        },
    })
}

fn emit_zero_struct(module: &Module, func: &mut Function, bb: BlockId, sid: StructId, span: Span) -> Operand {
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

fn topo_sort_subset(func: &Function, subset: &BTreeSet<BlockId>, header: BlockId) -> Vec<BlockId> {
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

fn can_reach(func: &Function, start: BlockId, target: BlockId, stop_set: &BTreeSet<BlockId>) -> bool {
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

fn emit_acyclic_block_stmts(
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
fn emit_acyclic_fwd_block(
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

#[allow(clippy::too_many_arguments)]
fn emit_loop_body_forward(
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
fn emit_reverse_iter_frame(
    module: &Module,
    work: &Function,
    topo_body: &[BlockId],
    needs: &BTreeMap<BlockId, BTreeMap<usize, SavedNeed>>,
    took_field: &BTreeMap<BlockId, u32>,
    slot_field: &BTreeMap<usize, u32>,
    frame_local: LocalId,
    active_locals: &BTreeSet<LocalId>,
    adj_local: &BTreeMap<LocalId, LocalId>,
    map_local: &impl Fn(LocalId) -> LocalId,
    tmap: &TangentMap,
    rev_info: &RevBlockInfo,
    ctx: &mut EmitCtx<'_>,
) {
    for &b in topo_body.iter().rev() {
        let tf = took_field[&b];
        let took = Operand::Copy(Place::local(frame_local).field(tf));
        ctx.branch_if(
            took,
            |c| {
                emit_rev_block_body(
                    module,
                    work,
                    b,
                    needs,
                    &|sid| slot_field.get(&sid).map(|&f| Operand::Copy(Place::local(frame_local).field(f))),
                    active_locals,
                    adj_local,
                    map_local,
                    tmap,
                    rev_info,
                    c,
                );
            },
            |_| {},
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_rev_block_body(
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
fn emit_rev_intrinsic_call(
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
                    emit_accum_into(module, ctx.func, ctx.cur_bb, a_adj, &dty, contrib, false, *cspan);
                }
            }
        }
    }
}

fn dispatch_acyclic_preds(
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
fn emit_reverse_stmt(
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
                emit_accum_into(module, ctx.func, ctx.cur_bb, a_adj, ty, delta, is_zero, sp);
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
                        AggregateKind::Enum { .. } => {}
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
fn emit_pack_return(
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

fn map_place(p: &Place, map_local: &impl Fn(LocalId) -> LocalId) -> Place {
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

fn copy_saved_operand(op: &Operand, map_local: &impl Fn(LocalId) -> LocalId) -> Operand {
    match op {
        Operand::Copy(p) | Operand::Move(p) => Operand::Copy(map_place(p, map_local)),
        other => other.clone(),
    }
}

fn map_operand(op: &Operand, map_local: &impl Fn(LocalId) -> LocalId) -> Operand {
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

fn remap_stmt_basic(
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
