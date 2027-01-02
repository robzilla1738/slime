//! Scoped-borrow alias tracking, adjoint place projection, and RPO resolution.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    Function, Module, Operand, Place, Projection, Rvalue, Statement,
};
use crate::span::Span;
use crate::types::{BlockId, LocalId, Type};

use super::super::cfg::CfgInfo;
use super::super::derivatives::EmitCtx;
use super::super::types::TangentMap;
use super::super::AutodiffError;
use super::analysis::{place_ty, record_stmt_reads};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BorrowAdj {
    pub(super) local: LocalId,
    /// Owned tangent value local for immutable `&T` borrows; `adj_place` strips the leading `Deref`.
    pub(super) is_owned_value: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotTarget {
    /// Pre-existing scoped-borrow parameter adjoint local.
    Param(LocalId),
    /// Active `ColumnsView` field adjoint slice.
    ColView(LocalId),
    /// Binding created at a reachable `(block, stmt_index)` site.
    Site(BlockId, usize),
    /// Conflicting incoming bindings merged at a CFG join.
    Ambiguous,
}

pub(super) struct ShadowBind {
    pub(super) def_bb: BlockId,
    pub(super) def_si: usize,
    pub(super) aid: LocalId,
    pub(super) parent_aid: Option<LocalId>,
    pub(super) rv: Rvalue,
}

pub(super) struct ImmFlush {
    pub(super) aid: LocalId,
    pub(super) ty: Type,
    pub(super) dst: Place,
    pub(super) parent_aid: Option<LocalId>,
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
pub(super) fn adj_place(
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
    let mut downcast_variant: Option<u32> = None;
    for (pi, pr) in p.projections.iter().enumerate() {
        match pr {
            Projection::Deref => {
                let Type::Ref { inner, .. } = ty else { return None };
                ty = *inner;
                downcast_variant = None;
                if !(pi == 0 && base.is_owned_value) {
                    projs.push(Projection::Deref);
                }
            }
            Projection::Field(idx) => {
                if let Some(variant) = downcast_variant.take() {
                    let Type::Enum(eid) = ty else { return None };
                    let layout = tmap.enum_layout(eid)?;
                    let t_idx = (*layout.variant_field_maps.get(variant as usize)?.get(*idx as usize)?)?;
                    ty = module.enums[eid.index()].variants[variant as usize].payload[*idx as usize].clone();
                    projs.push(Projection::Field(t_idx));
                    continue;
                }
                match ty {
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
                }
            }
            Projection::Index(idx_l) => {
                downcast_variant = None;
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
            Projection::Downcast(variant) => {
                let Type::Enum(eid) = ty else { return None };
                let _ = tmap.enum_layout(eid)?;
                downcast_variant = Some(*variant);
                projs.push(Projection::Downcast(*variant));
            }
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

pub(super) type ShadowEntry = (usize, LocalId, Rvalue);

pub(super) fn step_slot_binding(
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

pub(super) fn compute_borrow_block_ins(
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

pub(super) fn collect_stmt_borrow_uses(stmt: &Statement) -> Vec<LocalId> {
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
pub(super) fn project_borrow_place(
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
    let mut downcast_variant: Option<u32> = None;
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
                downcast_variant = None;
                if !(pi == 0 && src_is_owned) {
                    projs.push(Projection::Deref);
                }
            }
            Projection::Field(fi) => {
                if let Some(variant) = downcast_variant.take() {
                    let Type::Enum(eid) = cur_ty else {
                        return Err(AutodiffError::new(
                            "E_AD_UNSUPPORTED_TYPE",
                            "downcast borrow target is not an enum",
                            orig_name,
                            stmt_span,
                        ));
                    };
                    let Some(lay) = tmap.enum_layout(eid) else {
                        return Err(AutodiffError::new(
                            "E_AD_UNSUPPORTED_TYPE",
                            "borrowed enum has no differentiable layout",
                            orig_name,
                            stmt_span,
                        ));
                    };
                    let Some(ti) = lay
                        .variant_field_maps
                        .get(variant as usize)
                        .and_then(|fm| fm.get(*fi as usize))
                        .copied()
                        .flatten()
                    else {
                        return Err(AutodiffError::new(
                            "E_AD_UNSUPPORTED_TYPE",
                            "borrowed enum payload field is not differentiable",
                            orig_name,
                            stmt_span,
                        ));
                    };
                    cur_ty = module.enums[eid.index()].variants[variant as usize].payload[*fi as usize].clone();
                    projs.push(Projection::Field(ti));
                    continue;
                }
                match cur_ty {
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
                }
            }
            Projection::Index(il) => {
                downcast_variant = None;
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
            Projection::Downcast(variant) => {
                let Type::Enum(eid) = cur_ty else {
                    return Err(AutodiffError::new(
                        "E_AD_UNSUPPORTED_TYPE",
                        "cannot downcast non-enum borrow projection",
                        orig_name,
                        stmt_span,
                    ));
                };
                if tmap.enum_layout(eid).is_none() {
                    return Err(AutodiffError::new(
                        "E_AD_UNSUPPORTED_TYPE",
                        "borrowed enum has no differentiable layout",
                        orig_name,
                        stmt_span,
                    ));
                }
                downcast_variant = Some(*variant);
                projs.push(Projection::Downcast(*variant));
            }
        }
    }
    Ok(projs)
}

pub(super) fn check_ambiguous_borrow_use(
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

pub(super) fn reachable_rpo(work: &Function, cfg: &CfgInfo) -> Vec<BlockId> {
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

pub(super) fn resolve_src_adj(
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

pub(super) fn snapshot_borrow_env(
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
