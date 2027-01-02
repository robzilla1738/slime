//! Forward-mode Jacobian-Vector Product (JVP) MIR transformer.
//!
//! Transforms a verified, effect-free Slime MIR function `f(x...) -> y` into
//! `__ad_fwd_<f>(x..., dx_active...) -> (y, dy)` carrying exact parallel tangents
//! through loops, branches, `SwitchInt`, structs, tuples, arrays, vectors, matrices,
//! references, slices, immutable `ColumnsView`s, and non-recursive direct calls.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    AggregateKind, ConstValue, Function, LocalDecl, Module, Operand, Place,
    Projection, Rvalue, Statement, Terminator,
};
use crate::span::Span;
use crate::types::{BlockId, FuncId, LocalId, Type};

use super::derivatives::{
    emit_forward_binop, emit_forward_cast, emit_forward_intrinsic, emit_forward_unop, fzero, EmitCtx,
};
use super::effects::{compute_activity, DiffPlan};
use super::types::{emit_zero_value, TangentMap};
use super::{AutodiffError, AutodiffOptions, AutodiffReport, AutodiffStats, DiffMode};

type CalleeTanSpec = Vec<(usize, Option<u32>)>;
type FwdCalleeInfo = (FuncId, CalleeTanSpec, Option<Type>);

/// Generates forward-mode JVP functions for `plan.root_func` and every active callee.
pub fn build_forward_jvp(
    module: &mut Module,
    root_id: FuncId,
    options: &AutodiffOptions,
    plan: &DiffPlan,
) -> Result<AutodiffReport, AutodiffError> {
    let mut tmap = TangentMap::new();
    let mut fwd_ids: BTreeMap<FuncId, FwdCalleeInfo> = BTreeMap::new();

    for &fid in &plan.call_order {
        let orig = module.functions[fid.index()].clone();
        let active_params: Vec<usize> = if fid == root_id {
            plan.active_params.clone()
        } else {
            (0..orig.param_count)
                .filter(|&i| tmap.is_differentiable(module, &orig.locals[i].ty))
                .collect()
        };
        let gen_name = if fid == root_id {
            options
                .generated_name
                .clone()
                .unwrap_or_else(|| format!("__ad_fwd_{}", orig.name))
        } else {
            format!("__ad_fwd_{}_{}", orig.name, fid.0)
        };
        let (new_id, tan_specs, ret_diff_ty) = transform_one_forward(
            module,
            &orig,
            &active_params,
            &gen_name,
            &mut tmap,
            &fwd_ids,
        )?;
        fwd_ids.insert(fid, (new_id, tan_specs, ret_diff_ty));
    }

    let (func_id, tan_specs, ret_diff_ty) = fwd_ids
        .remove(&root_id)
        .ok_or_else(|| AutodiffError::new("E_AD_INTERNAL", "root JVP missing", "<root>", Span::synthetic()))?;
    let mut active_params: Vec<usize> = tan_specs.into_iter().map(|(p, _)| p).collect();
    active_params.dedup();
    let func_name = module.functions[func_id.index()].name.clone();

    Ok(AutodiffReport {
        func_id,
        func_name,
        primal_func_id: root_id,
        ret_diff_ty,
        stats: AutodiffStats {
            mode: DiffMode::Forward,
            memory_budget: options.memory_budget,
            estimated_tape_bytes: 0,
            checkpoint_slots: 0,
            window_iters: 0,
            checkpointed_loops: 0,
            taped_loops: 0,
            recomputed_locals: 0,
            stored_values: 0,
            active_params,
            tape_is_stack_only: true,
        },
    })
}

fn transform_one_forward(
    module: &mut Module,
    orig: &Function,
    active_params: &[usize],
    gen_name: &str,
    tmap: &mut TangentMap,
    callees: &BTreeMap<FuncId, FwdCalleeInfo>,
) -> Result<(FuncId, CalleeTanSpec, Option<Type>), AutodiffError> {
    let span = orig.span;
    let ret_diff_ty = tmap.value_tangent_type(module, &orig.ret_ty);
    let combined_ret = match &ret_diff_ty {
        Some(dt) => Type::Tuple(vec![orig.ret_ty.clone(), dt.clone()]),
        None => orig.ret_ty.clone(),
    };

    let mut out = Function::new(gen_name.to_owned(), combined_ret, span);
    out.is_pub = orig.is_pub;
    out.is_no_alloc = orig.is_no_alloc;
    out.is_real_time = orig.is_real_time;
    out.is_fast_math = orig.is_fast_math;

    let param_active: Vec<bool> = (0..orig.param_count)
        .map(|i| active_params.contains(&i))
        .collect();
    let activity = compute_activity(module, orig, &param_active, tmap);

    // 1. Original parameters.
    let mut tan_local: BTreeMap<LocalId, LocalId> = BTreeMap::new();
    for p in orig.locals.iter().take(orig.param_count) {
        out.add_param(p.name.clone(), p.ty.clone(), p.mutable, p.span);
    }
    // 2. Tangent parameters for active params (must precede non-param locals!).
    // `ColumnsView` cannot be constructed directly, so pass one tangent slice per diff column.
    let mut extra_tan_params: Vec<(usize, LocalId)> = Vec::new();
    let mut tan_specs: CalleeTanSpec = Vec::new();
    let mut col_view_tangents: BTreeMap<(LocalId, u32), LocalId> = BTreeMap::new();
    for &pidx in active_params {
        let p = orig.locals[pidx].clone();
        if let Type::ColumnsView { mutable, elem_type, ref fields } = p.ty {
            if let Some(tt) = module.table_types.get(elem_type.index()).cloned() {
                let cols = module.soa_columns_for(&tt.elem_ty);
                for (pos, &fi) in fields.iter().enumerate() {
                    if let Some((cname, cty)) = cols.get(fi as usize) {
                        if let Some(dcol) = tmap.value_tangent_type(module, cty) {
                            let st = Type::Slice { mutable, elem: Box::new(dcol) };
                            let tid = out.add_param(format!("d_{}_{}", p.name, cname), st, true, p.span);
                            col_view_tangents.insert((p.id, pos as u32), tid);
                            extra_tan_params.push((pidx, tid));
                            tan_specs.push((pidx, Some(pos as u32)));
                        }
                    }
                }
            }
            continue;
        }
        if let Some(dty) = tmap.value_tangent_type(module, &p.ty) {
            let tid = out.add_param(format!("d_{}", p.name), dty, true, p.span);
            tan_local.insert(p.id, tid);
            extra_tan_params.push((pidx, tid));
            tan_specs.push((pidx, None));
        }
    }
    // 3. Original non-parameter locals.
    for l in orig.locals.iter().skip(orig.param_count) {
        out.locals.push(LocalDecl {
            id: LocalId(out.locals.len() as u32),
            is_temporary: l.is_temporary,
            name: l.name.clone(),
            ty: l.ty.clone(),
            mutable: l.mutable,
            span: l.span,
        });
    }
    let local_offset = extra_tan_params.len() as u32;
    let map_orig_local = |l: LocalId| -> LocalId {
        if l.index() < orig.param_count {
            l
        } else {
            LocalId(l.0 + local_offset)
        }
    };

    // 4. Shadow tangent locals for every active non-param local (including mutable init to zero).
    let mut active_non_param: BTreeSet<LocalId> = BTreeSet::new();
    for (i, l) in orig.locals.iter().enumerate().skip(orig.param_count) {
        let orig_l = LocalId(i as u32);
        if !activity.active_locals.contains(&orig_l) {
            continue;
        }
        if let Some(dty) = tmap.value_tangent_type(module, &l.ty) {
            let tid = out.add_local(format!("d_{}", l.name), dty, true, l.span);
            tan_local.insert(orig_l, tid);
            if !l.ty.is_scoped_borrow() {
                active_non_param.insert(orig_l);
            }
        }
    }

    // 5. Special case: pure math intrinsic stub (FAsin/FAcos).
    if let Some(intr) = &orig.intrinsic {
        let entry = out.add_block();
        let mut ctx = EmitCtx::new(&mut out, entry, span);
        let x = Operand::copy_local(LocalId(0));
        let dx = tan_local
            .get(&LocalId(0))
            .copied()
            .map(Operand::copy_local)
            .unwrap_or_else(|| fzero(&orig.ret_ty));
        let y = ctx.func.add_local("__ad_py", orig.ret_ty.clone(), true, span);
        let call_bb = ctx.func.add_block();
        let cur = ctx.cur_bb;
        ctx.func.blocks[cur.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(orig.id),
            args: vec![x.clone()],
            dst: Some(Place::local(y)),
            next: call_bb,
            span,
        });
        ctx.cur_bb = call_bb;
        let dy = emit_forward_intrinsic(&mut ctx, intr, &orig.ret_ty, x, dx).ok_or_else(|| {
            AutodiffError::new(
                "E_AD_UNSUPPORTED_OP",
                format!(
                    "intrinsic `{}` has no forward derivative rule",
                    crate::ops::table::intrinsic_spec(intr).id
                ),
                &orig.name,
                span,
            )
        })?;
        let pair = ctx.assign_new(
            "__ad_ret",
            Type::Tuple(vec![orig.ret_ty.clone(), orig.ret_ty.clone()]),
            Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: vec![Operand::copy_local(y), dy],
            },
        );
        let end = ctx.cur_bb;
        ctx.func.blocks[end.index()].set_term(Terminator::Return {
            value: Operand::copy_local(pair),
            span,
        });
        out.entry_block = entry;
        return Ok((module.add_function(out), tan_specs, ret_diff_ty));
    }

    // Pre-synthesize shadow struct types for all locals so block emission can read `tmap` immutably.
    for l in &orig.locals {
        let _ = tmap.value_tangent_type(module, &l.ty);
    }

    // 6. Allocate mirrored blocks plus one entry init block to zero non-param tangent locals.
    let init_bb = out.add_block();
    let mut block_map: Vec<BlockId> = Vec::with_capacity(orig.blocks.len());
    for _ in 0..orig.blocks.len() {
        block_map.push(out.add_block());
    }
    out.entry_block = init_bb;
    for &orig_l in &active_non_param {
        let tid = tan_local[&orig_l];
        let dty = out.locals[tid.index()].ty.clone();
        let z = emit_zero_value(module, &mut out, init_bb, &dty, span);
        out.blocks[init_bb.index()].push(Statement::Assign {
            place: Place::local(tid),
            rvalue: Rvalue::Use(z),
            span,
        });
    }
    out.blocks[init_bb.index()].set_term(Terminator::Goto(block_map[orig.entry_block.index()]));

    // 7. Transform each basic block.
    for bb in &orig.blocks {
        let mut cur_bb = block_map[bb.id.index()];
        for stmt in &bb.stmts {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, stmt.span());
            emit_fwd_stmt(module, orig, stmt, &map_orig_local, &tan_local, &col_view_tangents, tmap, &mut ctx)?;
            cur_bb = ctx.cur_bb;
        }
        let term = bb.terminator.clone();
        let mut ctx = EmitCtx::new(&mut out, cur_bb, term.span());
        emit_fwd_term(
            module,
            orig,
            &term,
            &block_map,
            &map_orig_local,
            &tan_local,
            &col_view_tangents,
            tmap,
            callees,
            &ret_diff_ty,
            &mut ctx,
        )?;
    }

    Ok((module.add_function(out), tan_specs, ret_diff_ty))
}

fn map_place(p: &Place, map_orig_local: &impl Fn(LocalId) -> LocalId) -> Place {
    Place {
        local: map_orig_local(p.local),
        projections: p
            .projections
            .iter()
            .map(|pr| match pr {
                Projection::Index(idx) => Projection::Index(map_orig_local(*idx)),
                other => other.clone(),
            })
            .collect(),
    }
}

fn map_operand(op: &Operand, map_orig_local: &impl Fn(LocalId) -> LocalId) -> Operand {
    match op {
        Operand::Copy(p) => Operand::Copy(map_place(p, map_orig_local)),
        Operand::Move(p) => Operand::Move(map_place(p, map_orig_local)),
        other => other.clone(),
    }
}

/// Maps a primal `Place` to its corresponding tangent `Place` (`None` if non-differentiable).
fn tangent_place(
    module: &Module,
    orig: &Function,
    p: &Place,
    tan_local: &BTreeMap<LocalId, LocalId>,
    map_orig_local: &impl Fn(LocalId) -> LocalId,
    tmap: &TangentMap,
) -> Option<(Place, Type)> {
    let base_tan = *tan_local.get(&p.local)?;
    let mut ty = orig.locals[p.local.index()].ty.clone();
    let mut tan_ty = match &ty {
        Type::Tuple(elems) => {
            let (fm, cnt) = tmap.tuple_field_map(module, elems);
            if cnt == 0 {
                return None;
            }
            if cnt == 1 {
                let idx = fm.iter().position(|x| x.is_some())?;
                elems[idx].clone()
            } else {
                ty.clone()
            }
        }
        _ => ty.clone(),
    };
    let mut projs = Vec::with_capacity(p.projections.len());
    let mut downcast_variant: Option<u32> = None;
    for pr in &p.projections {
        match pr {
            Projection::Deref => {
                let Type::Ref { inner, .. } = ty else { return None };
                ty = *inner;
                tan_ty = ty.clone();
                downcast_variant = None;
                projs.push(Projection::Deref);
            }
            Projection::Field(idx) => {
                if let Some(variant) = downcast_variant.take() {
                    let Type::Enum(eid) = ty else { return None };
                    let layout = tmap.enum_layout(eid)?;
                    let t_idx = (*layout.variant_field_maps.get(variant as usize)?.get(*idx as usize)?)?;
                    let pty = module.enums[eid.index()].variants[variant as usize].payload[*idx as usize].clone();
                    ty = pty;
                    tan_ty = layout.variant_fields[variant as usize][t_idx as usize].clone();
                    projs.push(Projection::Field(t_idx));
                    continue;
                }
                match ty {
                    Type::Struct(sid) => {
                        let layout = tmap.struct_layout(sid)?;
                        let t_idx = (*layout.field_map.get(*idx as usize)?)?;
                        let fty = module.structs[sid.index()].fields[*idx as usize].ty.clone();
                        ty = fty;
                        tan_ty = layout.tangent_fields[t_idx as usize].clone();
                        projs.push(Projection::Field(t_idx));
                    }
                    Type::Tuple(ref elems) => {
                        let (fm, cnt) = tmap.tuple_field_map(module, elems);
                        let t_idx = (*fm.get(*idx as usize)?)?;
                        let ety = elems[*idx as usize].clone();
                        ty = ety;
                        tan_ty = ty.clone();
                        if cnt > 1 {
                            projs.push(Projection::Field(t_idx));
                        }
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                        ty = Type::F32;
                        tan_ty = Type::F32;
                        projs.push(Projection::Field(*idx));
                    }
                    _ => return None,
                }
            }
            Projection::Index(idx_l) => {
                downcast_variant = None;
                match ty {
                    Type::Array(elem, _) | Type::Slice { elem, .. } => {
                        ty = *elem;
                        tan_ty = ty.clone();
                        projs.push(Projection::Index(map_orig_local(*idx_l)));
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                        ty = Type::F32;
                        tan_ty = Type::F32;
                        projs.push(Projection::Index(map_orig_local(*idx_l)));
                    }
                    _ => return None,
                }
            }
            Projection::Downcast(variant) => {
                let Type::Enum(eid) = ty else { return None };
                let _ = tmap.enum_layout(eid)?;
                downcast_variant = Some(*variant);
                projs.push(Projection::Downcast(*variant));
            }
        }
    }
    Some((
        Place {
            local: base_tan,
            projections: projs,
        },
        tan_ty,
    ))
}

fn place_ty(module: &Module, orig: &Function, p: &Place) -> Type {
    crate::passes::verify::place_type(module, orig, p)
        .map(|(t, _)| t)
        .unwrap_or(Type::Unit)
}

fn op_ty(module: &Module, orig: &Function, op: &Operand) -> Type {
    match op {
        Operand::Copy(p) | Operand::Move(p) => place_ty(module, orig, p),
        Operand::Const(c) => c.ty(),
        Operand::FuncRef(fid) => module
            .functions
            .get(fid.index())
            .map(|f| f.ret_ty.clone())
            .unwrap_or(Type::Unit),
    }
}

fn tan_operand(
    module: &Module,
    orig: &Function,
    op: &Operand,
    tan_local: &BTreeMap<LocalId, LocalId>,
    map_orig_local: &impl Fn(LocalId) -> LocalId,
    tmap: &TangentMap,
) -> Option<Operand> {
    match op {
        Operand::Copy(p) | Operand::Move(p) => {
            let (tp, dty) = tangent_place(module, orig, p, tan_local, map_orig_local, tmap)?;
            if matches!(op, Operand::Move(_)) && !module.is_type_copy(&dty) {
                Some(Operand::Move(tp))
            } else {
                Some(Operand::Copy(tp))
            }
        }
        Operand::Const(_) | Operand::FuncRef(_) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_fwd_stmt(
    module: &Module,
    orig: &Function,
    stmt: &Statement,
    map_orig_local: &impl Fn(LocalId) -> LocalId,
    tan_local: &BTreeMap<LocalId, LocalId>,
    col_view_tangents: &BTreeMap<(LocalId, u32), LocalId>,
    tmap: &mut TangentMap,
    ctx: &mut EmitCtx<'_>,
) -> Result<(), AutodiffError> {
    match stmt {
        Statement::Assign { place, rvalue, span } => {
            let p_dst = map_place(place, map_orig_local);
            let p_ty = place_ty(module, orig, place);
            let d_dst = tangent_place(module, orig, place, tan_local, map_orig_local, tmap);
            let mapped_rv = map_rvalue(rvalue, map_orig_local);

            // Scoped borrows (`Ref`/`Slice`/`ColumnsView`) are non-@copy: bind directly without temps.
            if p_ty.is_scoped_borrow() {
                ctx.assign(p_dst, mapped_rv);
                if let Some((dp, _)) = d_dst {
                    let d_rv = match rvalue {
                        Rvalue::Borrow { mutable, place: src } => {
                            tangent_place(module, orig, src, tan_local, map_orig_local, tmap)
                                .map(|(tp, _)| Rvalue::Borrow { mutable: *mutable, place: tp })
                        }
                        Rvalue::Subslice { place: src, start, end, mutable } => {
                            tangent_place(module, orig, src, tan_local, map_orig_local, tmap).map(|(tp, _)| {
                                Rvalue::Subslice {
                                    place: tp,
                                    start: map_operand(start, map_orig_local),
                                    end: map_operand(end, map_orig_local),
                                    mutable: *mutable,
                                }
                            })
                        }
                        Rvalue::ColumnsViewField { view, field_pos } => col_view_tangents
                            .get(&(view.local, *field_pos))
                            .copied()
                            .map(|lid| Rvalue::Use(Operand::copy_local(lid))),
                        Rvalue::Use(op) => tan_operand(module, orig, op, tan_local, map_orig_local, tmap)
                            .map(Rvalue::Use),
                        _ => None,
                    };
                    if let Some(rv) = d_rv {
                        ctx.assign(dp, rv);
                    }
                }
                return Ok(());
            }

            // Evaluate primal into temp first so self-updates (`x = x * x`) preserve pre-write operands.
            let tmp_p = ctx.assign_new("__ad_fp", p_ty.clone(), mapped_rv);
            let tmp_d: Option<Operand> = if d_dst.is_some() {
                match rvalue {
                    Rvalue::Use(op) => {
                        let d_op = tan_operand(module, orig, op, tan_local, map_orig_local, tmap);
                        Some(d_op.unwrap_or_else(|| {
                            let dty = tmap.value_tangent_type_ro(module, &p_ty).unwrap_or(p_ty.clone());
                            emit_zero_value(module, ctx.func, ctx.cur_bb, &dty, *span)
                        }))
                    }
                    Rvalue::Borrow { mutable, place: src } => {
                        tangent_place(module, orig, src, tan_local, map_orig_local, tmap)
                            .map(|(tp, _)| {
                                Operand::copy_local(ctx.assign_new(
                                    "__ad_fb",
                                    tmap.value_tangent_type_ro(module, &p_ty).unwrap_or(p_ty.clone()),
                                    Rvalue::Borrow { mutable: *mutable, place: tp },
                                ))
                            })
                    }
                    Rvalue::Subslice { place: src, start, end, mutable } => {
                        tangent_place(module, orig, src, tan_local, map_orig_local, tmap).map(|(tp, _)| {
                            let st = map_operand(start, map_orig_local);
                            let en = map_operand(end, map_orig_local);
                            Operand::copy_local(ctx.assign_new(
                                "__ad_fs",
                                tmap.value_tangent_type_ro(module, &p_ty).unwrap_or(p_ty.clone()),
                                Rvalue::Subslice { place: tp, start: st, end: en, mutable: *mutable },
                            ))
                        })
                    }
                    Rvalue::BinaryOp { op, lhs, rhs } => {
                        let l_ty = op_ty(module, orig, lhs);
                        let r_ty = op_ty(module, orig, rhs);
                        let ml = map_operand(lhs, map_orig_local);
                        let mr = map_operand(rhs, map_orig_local);
                        let dl = tan_operand(module, orig, lhs, tan_local, map_orig_local, tmap);
                        let dr = tan_operand(module, orig, rhs, tan_local, map_orig_local, tmap);
                        if dl.is_none() && dr.is_none() {
                            Some(fzero(&p_ty))
                        } else {
                            let l_tmp = ctx.ensure_local(ml, &l_ty);
                            let r_tmp = ctx.ensure_local(mr, &r_ty);
                            emit_forward_binop(
                                ctx,
                                *op,
                                &p_ty,
                                &l_ty,
                                &r_ty,
                                Operand::copy_local(l_tmp),
                                dl,
                                Operand::copy_local(r_tmp),
                                dr,
                                Operand::copy_local(tmp_p),
                            )
                        }
                    }
                    Rvalue::UnaryOp { op, operand } => {
                        let in_ty = op_ty(module, orig, operand);
                        let mo = map_operand(operand, map_orig_local);
                        let do_ = tan_operand(module, orig, operand, tan_local, map_orig_local, tmap);
                        match do_ {
                            Some(_) => {
                                let o_tmp = ctx.ensure_local(mo, &in_ty);
                                emit_forward_unop(
                                    ctx,
                                    *op,
                                    &p_ty,
                                    &in_ty,
                                    Operand::copy_local(o_tmp),
                                    do_,
                                    Operand::copy_local(tmp_p),
                                )
                            }
                            None => Some(fzero(&p_ty)),
                        }
                    }
                    Rvalue::Cast { kind, operand } => {
                        let do_ = tan_operand(module, orig, operand, tan_local, map_orig_local, tmap);
                        emit_forward_cast(ctx, *kind, do_).or_else(|| Some(fzero(&p_ty)))
                    }
                    Rvalue::Aggregate { kind, operands } => {
                        let mut d_ops = Vec::new();
                        let d_kind = match kind {
                            AggregateKind::Struct(sid) => {
                                let layout = tmap.struct_layout(*sid).cloned();
                                let Some(layout) = layout else {
                                    ctx.assign(p_dst, Rvalue::Use(Operand::copy_local(tmp_p)));
                                    return Ok(());
                                };
                                for (i, op) in operands.iter().enumerate() {
                                    if let Some(tidx) = layout.field_map[i] {
                                        let ft = &layout.tangent_fields[tidx as usize];
                                        let dop = tan_operand(module, orig, op, tan_local, map_orig_local, tmap)
                                            .unwrap_or_else(|| emit_zero_value(module, ctx.func, ctx.cur_bb, ft, *span));
                                        d_ops.push(dop);
                                    }
                                }
                                AggregateKind::Struct(layout.tangent_struct)
                            }
                            AggregateKind::Tuple => {
                                for op in operands {
                                    let ot = op_ty(module, orig, op);
                                    if let Some(dt) = tmap.value_tangent_type_ro(module, &ot) {
                                        let dop = tan_operand(module, orig, op, tan_local, map_orig_local, tmap)
                                            .unwrap_or_else(|| emit_zero_value(module, ctx.func, ctx.cur_bb, &dt, *span));
                                        d_ops.push(dop);
                                    }
                                }
                                if d_ops.len() == 1 {
                                    let only = d_ops.remove(0);
                                    ctx.assign(p_dst, Rvalue::Use(Operand::copy_local(tmp_p)));
                                    if let Some((dp, _)) = d_dst {
                                        ctx.assign(dp, Rvalue::Use(only));
                                    }
                                    return Ok(());
                                }
                                AggregateKind::Tuple
                            }
                            AggregateKind::Array(elem_ty) => {
                                let dt = tmap.value_tangent_type_ro(module, elem_ty).unwrap_or(elem_ty.clone());
                                for op in operands {
                                    let dop = tan_operand(module, orig, op, tan_local, map_orig_local, tmap)
                                        .unwrap_or_else(|| emit_zero_value(module, ctx.func, ctx.cur_bb, &dt, *span));
                                    d_ops.push(dop);
                                }
                                AggregateKind::Array(dt)
                            }
                            AggregateKind::Vec2 | AggregateKind::Vec3 | AggregateKind::Vec4 | AggregateKind::Mat4 => {
                                for op in operands {
                                    let dop = tan_operand(module, orig, op, tan_local, map_orig_local, tmap)
                                        .unwrap_or(Operand::Const(ConstValue::F32(0.0)));
                                    d_ops.push(dop);
                                }
                                kind.clone()
                            }
                            AggregateKind::Enum { enum_id, variant } => {
                                let layout = tmap.enum_layout(*enum_id).cloned();
                                let Some(layout) = layout else {
                                    ctx.assign(p_dst, Rvalue::Use(Operand::copy_local(tmp_p)));
                                    return Ok(());
                                };
                                let fmap = &layout.variant_field_maps[*variant as usize];
                                let ftypes = &layout.variant_fields[*variant as usize];
                                for (i, op) in operands.iter().enumerate() {
                                    if let Some(tidx) = fmap[i] {
                                        let ft = &ftypes[tidx as usize];
                                        let dop = tan_operand(module, orig, op, tan_local, map_orig_local, tmap)
                                            .unwrap_or_else(|| emit_zero_value(module, ctx.func, ctx.cur_bb, ft, *span));
                                        d_ops.push(dop);
                                    }
                                }
                                AggregateKind::Enum {
                                    enum_id: layout.tangent_enum,
                                    variant: *variant,
                                }
                            }
                        };
                        let dty = tmap.value_tangent_type_ro(module, &p_ty).unwrap_or(p_ty.clone());
                        Some(Operand::copy_local(ctx.assign_new(
                            "__ad_fa",
                            dty,
                            Rvalue::Aggregate { kind: d_kind, operands: d_ops },
                        )))
                    }
                    Rvalue::ColumnsViewField { view, field_pos } => {
                        col_view_tangents
                            .get(&(view.local, *field_pos))
                            .copied()
                            .map(Operand::copy_local)
                    }
                    Rvalue::ReadGlobal(_) => Some(emit_zero_value(
                        module,
                        ctx.func,
                        ctx.cur_bb,
                        &tmap.value_tangent_type_ro(module, &p_ty).unwrap_or(p_ty.clone()),
                        *span,
                    )),
                    _ => Some(emit_zero_value(
                        module,
                        ctx.func,
                        ctx.cur_bb,
                        &tmap.value_tangent_type_ro(module, &p_ty).unwrap_or(p_ty.clone()),
                        *span,
                    )),
                }
            } else {
                None
            };

            ctx.assign(p_dst, Rvalue::Use(Operand::copy_local(tmp_p)));
            if let (Some((dp, _)), Some(dv)) = (d_dst, tmp_d) {
                ctx.assign(dp, Rvalue::Use(dv));
            }
        }
        Statement::Swap { a, b, span } => {
            ctx.push(Statement::Swap {
                a: map_place(a, map_orig_local),
                b: map_place(b, map_orig_local),
                span: *span,
            });
            let da = tangent_place(module, orig, a, tan_local, map_orig_local, tmap);
            let db = tangent_place(module, orig, b, tan_local, map_orig_local, tmap);
            if let (Some((pa, _)), Some((pb, _))) = (da, db) {
                ctx.push(Statement::Swap { a: pa, b: pb, span: *span });
            }
        }
        Statement::Assert { cond, code, span } => {
            ctx.push(Statement::Assert {
                cond: map_operand(cond, map_orig_local),
                code: *code,
                span: *span,
            });
        }
        Statement::StorageLive { local, span } => {
            ctx.push(Statement::StorageLive {
                local: map_orig_local(*local),
                span: *span,
            });
        }
        Statement::StorageDead { local, span } => {
            ctx.push(Statement::StorageDead {
                local: map_orig_local(*local),
                span: *span,
            });
        }
        Statement::Nop { span } => ctx.push(Statement::Nop { span: *span }),
        Statement::Drop { .. } => {}
        other => {
            return Err(AutodiffError::new(
                "E_AD_UNSUPPORTED_OP",
                format!("statement `{other:?}` not supported in forward autodiff"),
                &orig.name,
                stmt.span(),
            ));
        }
    }
    Ok(())
}

fn map_rvalue(rv: &Rvalue, map_orig_local: &impl Fn(LocalId) -> LocalId) -> Rvalue {
    match rv {
        Rvalue::Use(op) => Rvalue::Use(map_operand(op, map_orig_local)),
        Rvalue::Borrow { mutable, place } => Rvalue::Borrow {
            mutable: *mutable,
            place: map_place(place, map_orig_local),
        },
        Rvalue::BinaryOp { op, lhs, rhs } => Rvalue::BinaryOp {
            op: *op,
            lhs: map_operand(lhs, map_orig_local),
            rhs: map_operand(rhs, map_orig_local),
        },
        Rvalue::UnaryOp { op, operand } => Rvalue::UnaryOp {
            op: *op,
            operand: map_operand(operand, map_orig_local),
        },
        Rvalue::Cast { kind, operand } => Rvalue::Cast {
            kind: *kind,
            operand: map_operand(operand, map_orig_local),
        },
        Rvalue::Aggregate { kind, operands } => Rvalue::Aggregate {
            kind: kind.clone(),
            operands: operands.iter().map(|o| map_operand(o, map_orig_local)).collect(),
        },
        Rvalue::EnumTag(p) => Rvalue::EnumTag(map_place(p, map_orig_local)),
        Rvalue::HandleParts(op) => Rvalue::HandleParts(map_operand(op, map_orig_local)),
        Rvalue::Subslice { place, start, end, mutable } => Rvalue::Subslice {
            place: map_place(place, map_orig_local),
            start: map_operand(start, map_orig_local),
            end: map_operand(end, map_orig_local),
            mutable: *mutable,
        },
        Rvalue::SliceOffset { base, sub } => Rvalue::SliceOffset {
            base: map_place(base, map_orig_local),
            sub: map_place(sub, map_orig_local),
        },
        Rvalue::Len(p) => Rvalue::Len(map_place(p, map_orig_local)),
        Rvalue::TableLen { table } => Rvalue::TableLen { table: map_place(table, map_orig_local) },
        Rvalue::BufferCapacity { table } => Rvalue::BufferCapacity { table: map_place(table, map_orig_local) },
        Rvalue::TableMetric { table, metric } => Rvalue::TableMetric { metric: *metric, table: map_place(table, map_orig_local) },
        Rvalue::BufferView { table, mutable } => Rvalue::BufferView {
            table: map_place(table, map_orig_local),
            mutable: *mutable,
        },
        Rvalue::FreezeBuffer { table } => Rvalue::FreezeBuffer { table: map_place(table, map_orig_local) },
        Rvalue::TableContains { table, handle } => Rvalue::TableContains {
            table: map_place(table, map_orig_local),
            handle: map_operand(handle, map_orig_local),
        },
        Rvalue::TableGet { table, handle } => Rvalue::TableGet {
            table: map_place(table, map_orig_local),
            handle: map_operand(handle, map_orig_local),
        },
        Rvalue::TableGetAt { table, dense_index } => Rvalue::TableGetAt {
            table: map_place(table, map_orig_local),
            dense_index: map_operand(dense_index, map_orig_local),
        },
        Rvalue::TableHandleAt { table, dense_index } => Rvalue::TableHandleAt {
            table: map_place(table, map_orig_local),
            dense_index: map_operand(dense_index, map_orig_local),
        },
        Rvalue::ColumnsLen { columns } => Rvalue::ColumnsLen { columns: map_place(columns, map_orig_local) },
        Rvalue::ColumnsCap { columns } => Rvalue::ColumnsCap { columns: map_place(columns, map_orig_local) },
        Rvalue::ColumnsGetAt { columns, index } => Rvalue::ColumnsGetAt {
            columns: map_place(columns, map_orig_local),
            index: map_operand(index, map_orig_local),
        },
        Rvalue::ColumnsProject { columns, fields, mutable } => Rvalue::ColumnsProject {
            columns: map_place(columns, map_orig_local),
            fields: fields.clone(),
            mutable: *mutable,
        },
        Rvalue::ColumnsViewLen { view } => Rvalue::ColumnsViewLen { view: map_place(view, map_orig_local) },
        Rvalue::ColumnsViewField { view, field_pos } => Rvalue::ColumnsViewField {
            view: map_place(view, map_orig_local),
            field_pos: *field_pos,
        },
        other => other.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_fwd_term(
    module: &Module,
    orig: &Function,
    term: &Terminator,
    block_map: &[BlockId],
    map_orig_local: &impl Fn(LocalId) -> LocalId,
    tan_local: &BTreeMap<LocalId, LocalId>,
    col_view_tangents: &BTreeMap<(LocalId, u32), LocalId>,
    tmap: &mut TangentMap,
    callees: &BTreeMap<FuncId, FwdCalleeInfo>,
    ret_diff_ty: &Option<Type>,
    ctx: &mut EmitCtx<'_>,
) -> Result<(), AutodiffError> {
    let cur = ctx.cur_bb;
    match term {
        Terminator::Goto(t) => ctx.func.blocks[cur.index()].set_term(Terminator::Goto(block_map[t.index()])),
        Terminator::Branch { cond, then_block, else_block, span } => {
            ctx.func.blocks[cur.index()].set_term(Terminator::Branch {
                cond: map_operand(cond, map_orig_local),
                then_block: block_map[then_block.index()],
                else_block: block_map[else_block.index()],
                span: *span,
            });
        }
        Terminator::SwitchInt { discr, targets, otherwise, span } => {
            ctx.func.blocks[cur.index()].set_term(Terminator::SwitchInt {
                discr: map_operand(discr, map_orig_local),
                targets: targets.iter().map(|(v, b)| (*v, block_map[b.index()])).collect(),
                otherwise: block_map[otherwise.index()],
                span: *span,
            });
        }
        Terminator::Call { callee: Operand::FuncRef(fid), args, dst, next, span } => {
            let (fwd_id, callee_tan_specs, callee_rdiff) = callees
                .get(fid)
                .ok_or_else(|| AutodiffError::new("E_AD_INTERNAL", "missing transformed callee", &orig.name, *span))?;
            let mut full_args: Vec<Operand> = args.iter().map(|a| map_operand(a, map_orig_local)).collect();
            for &(ap, col_pos) in callee_tan_specs {
                if let Some(pos) = col_pos {
                    let view_local = match &args[ap] {
                        Operand::Copy(p) | Operand::Move(p) => p.local,
                        _ => {
                            return Err(AutodiffError::new(
                                "E_AD_ALIASED_VIEW",
                                "ColumnsView callee argument must be a local view binding",
                                &orig.name,
                                *span,
                            ));
                        }
                    };
                    let tid = col_view_tangents.get(&(view_local, pos)).copied().ok_or_else(|| {
                        AutodiffError::new(
                            "E_AD_ALIASED_VIEW",
                            "cannot forward inactive ColumnsView argument to differentiated callee",
                            &orig.name,
                            *span,
                        )
                    })?;
                    full_args.push(Operand::copy_local(tid));
                    continue;
                }
                let aty = op_ty(module, orig, &args[ap]);
                let dop = match tan_operand(module, orig, &args[ap], tan_local, map_orig_local, tmap) {
                    Some(op) => op,
                    None if aty.is_scoped_borrow() => {
                        return Err(AutodiffError::new(
                            "E_AD_UNSUPPORTED_TYPE",
                            format!("cannot pass inactive scoped borrow `{aty:?}` to differentiated callee"),
                            &orig.name,
                            *span,
                        ));
                    }
                    None => {
                        let dt = tmap.value_tangent_type_ro(module, &aty).unwrap_or(aty);
                        emit_zero_value(module, ctx.func, ctx.cur_bb, &dt, *span)
                    }
                };
                full_args.push(dop);
            }
            let next_bb = block_map[next.index()];
            if let (Some(dst_p), Some(crdt)) = (dst, callee_rdiff) {
                let primal_ty = place_ty(module, orig, dst_p);
                let pair_ty = Type::Tuple(vec![primal_ty, crdt.clone()]);
                let pair_tmp = ctx.func.add_local("__ad_cpair", pair_ty, true, *span);
                let unpack_bb = ctx.func.add_block();
                let call_cur = ctx.cur_bb;
                ctx.func.blocks[call_cur.index()].set_term(Terminator::Call {
                    callee: Operand::FuncRef(*fwd_id),
                    args: full_args,
                    dst: Some(Place::local(pair_tmp)),
                    next: unpack_bb,
                    span: *span,
                });
                ctx.cur_bb = unpack_bb;
                ctx.assign(map_place(dst_p, map_orig_local), Rvalue::Use(Operand::Copy(Place::local(pair_tmp).field(0))));
                if let Some((dp, _)) = tangent_place(module, orig, dst_p, tan_local, map_orig_local, tmap) {
                    ctx.assign(dp, Rvalue::Use(Operand::Copy(Place::local(pair_tmp).field(1))));
                }
                let u_end = ctx.cur_bb;
                ctx.func.blocks[u_end.index()].set_term(Terminator::Goto(next_bb));
            } else {
                let call_cur = ctx.cur_bb;
                ctx.func.blocks[call_cur.index()].set_term(Terminator::Call {
                    callee: Operand::FuncRef(*fwd_id),
                    args: full_args,
                    dst: dst.as_ref().map(|p| map_place(p, map_orig_local)),
                    next: next_bb,
                    span: *span,
                });
            }
        }
        Terminator::Return { value, span } => {
            let mv = map_operand(value, map_orig_local);
            if let Some(rdt) = ret_diff_ty {
                let dv = tan_operand(module, orig, value, tan_local, map_orig_local, tmap)
                    .unwrap_or_else(|| emit_zero_value(module, ctx.func, ctx.cur_bb, rdt, *span));
                let pair = ctx.assign_new(
                    "__ad_ret",
                    Type::Tuple(vec![orig.ret_ty.clone(), rdt.clone()]),
                    Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: vec![mv, dv] },
                );
                let end = ctx.cur_bb;
                ctx.func.blocks[end.index()].set_term(Terminator::Return {
                    value: Operand::copy_local(pair),
                    span: *span,
                });
            } else {
                ctx.func.blocks[cur.index()].set_term(Terminator::Return { value: mv, span: *span });
            }
        }
        Terminator::Trap { code, span } => ctx.func.blocks[cur.index()].set_term(Terminator::Trap { code: *code, span: *span }),
        Terminator::Unreachable { span } => ctx.func.blocks[cur.index()].set_term(Terminator::Unreachable { span: *span }),
        Terminator::Call { span, .. } => {
            return Err(AutodiffError::new("E_AD_UNSUPPORTED_OP", "indirect call in forward AD", &orig.name, *span));
        }
    }
    Ok(())
}
