//! Deterministic MIR cleanup lowering for user-written `impl Drop for T` destructors.
//!
//! Zero-cost when unused: if [`DropRegistry::is_empty`] is true, every function returns
//! immediately in O(1) without allocating, splitting blocks, or emitting instructions.
//!
//! ## Destruction order
//! 1. For a value of type `T` with a user `Drop::drop(&mut self)`, `Drop::drop` runs first.
//! 2. Owned fields of structs and tuples (and the active variant payload of enums) are then
//!    dropped in reverse declaration order (LIFO).
//! 3. Fixed-size arrays drop elements in reverse index order (`len - 1` down to `0`).
//! 4. Tables/columns with `Drop` elements drop live rows in increasing index order
//!    (`0..len`, matching `docs/spec/02-memory-and-tables.md`) before releasing storage.
//! 5. Locals leaving scope drop in reverse declaration order; `defer`/`errdefer` blocks run
//!    LIFO before enclosing scope locals are destroyed.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::ir::{
    ConstValue, Function, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
};
use crate::span::{MirDiagnostic, Span};
use crate::types::{BlockId, ElemTypeId, EnumId, FuncId, LocalId, StructId, Type};
use crate::verify::place_type;

/// Registry mapping nominal types with user-written `impl Drop` to their `fn drop(&mut self)` MIR function.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DropRegistry {
    /// Struct types implementing `Drop`.
    pub struct_drops: BTreeMap<StructId, FuncId>,
    /// Enum types implementing `Drop`.
    pub enum_drops: BTreeMap<EnumId, FuncId>,
}

impl DropRegistry {
    pub fn is_empty(&self) -> bool {
        self.struct_drops.is_empty() && self.enum_drops.is_empty()
    }

    pub fn direct_fn(&self, ty: &Type) -> Option<FuncId> {
        match ty {
            Type::Struct(sid) => self.struct_drops.get(sid).copied(),
            Type::Enum(eid) => self.enum_drops.get(eid).copied(),
            _ => None,
        }
    }
}

/// Statistics returned by [`lower_user_drops`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DropLoweringStats {
    pub glue_fns_created: usize,
    pub drop_sites_rewritten: usize,
    pub assert_cleanups_rewritten: usize,
    pub call_cleanups_added: usize,
}

/// Returns `true` when `ty` directly implements `Drop` or transitively owns a value that does.
/// Borrows (`Ref`, `Slice`, `ColumnsView`) and handles do not own their target and return `false`.
pub fn type_has_user_drop(module: &Module, registry: &DropRegistry, ty: &Type) -> bool {
    if registry.is_empty() {
        return false;
    }
    type_has_user_drop_inner(module, registry, ty, &mut Vec::new())
}

fn type_has_user_drop_inner(
    module: &Module,
    registry: &DropRegistry,
    ty: &Type,
    visiting: &mut Vec<(u8, u32)>,
) -> bool {
    match ty {
        Type::Struct(sid) => {
            if registry.struct_drops.contains_key(sid) {
                return true;
            }
            let key = (0, sid.0);
            if visiting.contains(&key) {
                return false;
            }
            let Some(def) = module.structs.get(sid.index()) else {
                return false;
            };
            visiting.push(key);
            let found = def
                .fields
                .iter()
                .any(|f| type_has_user_drop_inner(module, registry, &f.ty, visiting));
            visiting.pop();
            found
        }
        Type::Enum(eid) => {
            if registry.enum_drops.contains_key(eid) {
                return true;
            }
            let key = (1, eid.0);
            if visiting.contains(&key) {
                return false;
            }
            let Some(def) = module.enums.get(eid.index()) else {
                return false;
            };
            visiting.push(key);
            let found = def.variants.iter().any(|v| {
                v.payload
                    .iter()
                    .any(|p| type_has_user_drop_inner(module, registry, p, visiting))
            });
            visiting.pop();
            found
        }
        Type::Tuple(elems) => elems
            .iter()
            .any(|e| type_has_user_drop_inner(module, registry, e, visiting)),
        Type::Array(elem, _) => type_has_user_drop_inner(module, registry, elem, visiting),
        Type::Table(eid) | Type::Columns(eid) => {
            let key = (2, eid.0);
            if visiting.contains(&key) {
                return false;
            }
            let Some(tt) = module.table_types.get(eid.index()) else {
                return false;
            };
            visiting.push(key);
            let found = type_has_user_drop_inner(module, registry, &tt.elem_ty, visiting);
            visiting.pop();
            found
        }
        _ => false,
    }
}

/// Checks whether moving out of `place` would leave a value with a user-written `Drop` half-dropped.
pub fn check_no_move_out_of_drop(
    module: &Module,
    registry: &DropRegistry,
    func: &Function,
    place: &Place,
    span: Span,
) -> Option<MirDiagnostic> {
    if registry.is_empty() || place.projections.is_empty() {
        return None;
    }
    let mut prefix = Place::local(place.local);
    for proj in &place.projections {
        if matches!(proj, Projection::Field(_) | Projection::Index(_) | Projection::Downcast(_)) {
            if let Ok((cur_ty, _)) = place_type(module, func, &prefix) {
                let inner = match cur_ty {
                    Type::Ref { inner, .. } => *inner,
                    other => other,
                };
                if registry.direct_fn(&inner).is_some() {
                    let name = match inner {
                        Type::Struct(sid) => module
                            .structs
                            .get(sid.index())
                            .map(|s| s.name.as_str())
                            .unwrap_or("struct"),
                        Type::Enum(eid) => module
                            .enums
                            .get(eid.index())
                            .map(|e| e.name.as_str())
                            .unwrap_or("enum"),
                        _ => "type",
                    };
                    return Some(
                        MirDiagnostic::error(
                            "E_MOVE_OUT_OF_DROP",
                            format!(
                                "cannot move out of `{}` of type `{name}`, which implements `Drop`",
                                func.locals[place.local.index()].name
                            ),
                            span,
                        )
                        .with_func(&func.name),
                    );
                }
            }
        }
        prefix.projections.push(proj.clone());
    }
    None
}

/// Collects every `FuncId` referenced as a user destructor in `registry`.
pub fn registry_drop_fns(registry: &DropRegistry) -> BTreeSet<FuncId> {
    registry
        .struct_drops
        .values()
        .chain(registry.enum_drops.values())
        .copied()
        .collect()
}

/// Lowers every `Statement::Drop` whose type transitively contains a user-written `Drop`
/// into an explicit call to synthesized recursive drop glue `__slime_user_drop_*(&mut place)`.
///
/// When `registry` is empty, returns immediately without modifying `module`.
pub fn lower_user_drops(module: &mut Module, registry: &DropRegistry) -> DropLoweringStats {
    let mut stats = DropLoweringStats::default();
    if registry.is_empty() {
        return stats;
    }

    let mut glue_cache: HashMap<Type, FuncId> = HashMap::new();
    let mut glue_set: BTreeSet<FuncId> = registry_drop_fns(registry);

    // Collect every type needing glue across all non-glue functions before mutating blocks.
    let orig_fn_count = module.functions.len();
    for fi in 0..orig_fn_count {
        let fid = module.functions[fi].id;
        if glue_set.contains(&fid) {
            continue;
        }
        let drops_in_fn: Vec<Type> = module.functions[fi]
            .blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .filter_map(|stmt| match stmt {
                Statement::Drop { place, .. } => {
                    place_type(module, &module.functions[fi], place)
                        .ok()
                        .map(|(ty, _)| ty)
                        .filter(|ty| type_has_user_drop(module, registry, ty))
                }
                _ => None,
            })
            .collect();
        for ty in drops_in_fn {
            let gfid = ensure_glue_fn(module, registry, &ty, &mut glue_cache, &mut glue_set, &mut stats);
            let _ = gfid;
        }
    }

    // Rewrite `Statement::Drop` sites in reverse block/statement order so splitting stays clean.
    for fi in 0..orig_fn_count {
        let fid = module.functions[fi].id;
        if glue_set.contains(&fid) {
            continue;
        }
        let block_count = module.functions[fi].blocks.len();
        for bi in 0..block_count {
            let mut drop_positions: Vec<(usize, Place, Type, Span, FuncId)> = Vec::new();
            for (si, stmt) in module.functions[fi].blocks[bi].stmts.iter().enumerate() {
                if let Statement::Drop { place, span } = stmt {
                    if let Ok((ty, _)) = place_type(module, &module.functions[fi], place) {
                        if let Some(&gfid) = glue_cache.get(&ty) {
                            drop_positions.push((si, place.clone(), ty, *span, gfid));
                        }
                    }
                }
            }
            if drop_positions.is_empty() {
                continue;
            }
            // Rewrite from last statement to first, moving trailing stmts + terminator into a fresh block.
            for (si, place, ty, span, gfid) in drop_positions.into_iter().rev() {
                let tail_stmts = module.functions[fi].blocks[bi].stmts.split_off(si + 1);
                module.functions[fi].blocks[bi].stmts.pop(); // remove Statement::Drop
                let cont_bb = module.functions[fi].add_block();
                let orig_term = std::mem::replace(
                    &mut module.functions[fi].blocks[bi].terminator,
                    Terminator::Unreachable { span },
                );
                module.functions[fi].block_mut(cont_bb).stmts = tail_stmts;
                module.functions[fi].block_mut(cont_bb).set_term(orig_term);

                let ref_ty = Type::Ref {
                    mutable: true,
                    inner: Box::new(ty),
                };
                let ref_local = module.functions[fi].add_local("__drop_ref", ref_ty, true, span);
                if let Some(decl) = module.functions[fi].locals.get_mut(place.local.index()) {
                    decl.mutable = true;
                }
                let bb_id = BlockId(bi as u32);
                module.functions[fi].block_mut(bb_id).push(Statement::Assign {
                    place: Place::local(ref_local),
                    rvalue: Rvalue::Borrow {
                        mutable: true,
                        place,
                    },
                    span,
                });
                module.functions[fi].block_mut(bb_id).set_term(Terminator::Call {
                    callee: Operand::FuncRef(gfid),
                    args: vec![Operand::Move(Place::local(ref_local))],
                    dst: None,
                    next: cont_bb,
                    span,
                });
                stats.drop_sites_rewritten += 1;
            }
        }
    }

    // Snapshot live owning locals right before every assert using full CFG dataflow
    // so locals initialized in predecessor blocks are also cleaned up LIFO on trap.
    for fi in 0..orig_fn_count {
        let fid = module.functions[fi].id;
        if glue_set.contains(&fid) {
            continue;
        }
        if !module.functions[fi]
            .locals
            .iter()
            .any(|l| type_has_user_drop(module, registry, &l.ty))
        {
            continue;
        }
        let assert_plan = collect_assert_cleanups(module, registry, &module.functions[fi]);
        if assert_plan.is_empty() {
            continue;
        }
        for (bi, si, live) in assert_plan.into_iter().rev() {
            let glue_pairs: Vec<(LocalId, Type, FuncId)> = live
                .into_iter()
                .map(|(lid, ty)| {
                    let gfid = ensure_glue_fn(
                        module,
                        registry,
                        &ty,
                        &mut glue_cache,
                        &mut glue_set,
                        &mut stats,
                    );
                    (lid, ty, gfid)
                })
                .collect();
            let tail_stmts = module.functions[fi].blocks[bi].stmts.split_off(si + 1);
            let Some(Statement::Assert { cond, code, span }) =
                module.functions[fi].blocks[bi].stmts.pop()
            else {
                continue;
            };
            let ok_bb = module.functions[fi].add_block();
            let orig_term = std::mem::replace(
                &mut module.functions[fi].blocks[bi].terminator,
                Terminator::Unreachable { span },
            );
            module.functions[fi].block_mut(ok_bb).stmts = tail_stmts;
            module.functions[fi].block_mut(ok_bb).set_term(orig_term);

            let mut fail_bb = module.functions[fi].add_block();
            let first_fail = fail_bb;
            for (lid, ty, gfid) in glue_pairs {
                let next_fail = module.functions[fi].add_block();
                let ref_ty = Type::Ref {
                    mutable: true,
                    inner: Box::new(ty),
                };
                let ref_local =
                    module.functions[fi].add_local("__trap_drop_ref", ref_ty, true, span);
                if let Some(decl) = module.functions[fi].locals.get_mut(lid.index()) {
                    decl.mutable = true;
                }
                module.functions[fi].block_mut(fail_bb).push(Statement::Assign {
                    place: Place::local(ref_local),
                    rvalue: Rvalue::Borrow {
                        mutable: true,
                        place: Place::local(lid),
                    },
                    span,
                });
                module.functions[fi].block_mut(fail_bb).set_term(Terminator::Call {
                    callee: Operand::FuncRef(gfid),
                    args: vec![Operand::Move(Place::local(ref_local))],
                    dst: None,
                    next: next_fail,
                    span,
                });
                fail_bb = next_fail;
            }
            module.functions[fi]
                .block_mut(fail_bb)
                .set_term(Terminator::Trap { code, span });
            module.functions[fi].block_mut(BlockId(bi as u32)).set_term(Terminator::Branch {
                cond,
                then_block: ok_bb,
                else_block: first_fail,
                span,
            });
            stats.assert_cleanups_rewritten += 1;
        }
    }

    // Attach live user-drop glue to `func.call_cleanup` for callee traps/cancellation.
    for fi in 0..orig_fn_count {
        let fid = module.functions[fi].id;
        if glue_set.contains(&fid) {
            continue;
        }
        let call_blocks: BTreeSet<BlockId> = module.functions[fi]
            .blocks
            .iter()
            .filter(|b| matches!(b.terminator, Terminator::Call { .. }))
            .map(|b| b.id)
            .collect();
        if call_blocks.is_empty()
            || !module.functions[fi]
                .locals
                .iter()
                .any(|l| type_has_user_drop(module, registry, &l.ty))
        {
            continue;
        }
        let live_by_call =
            crate::borrow::call_failure_drops(module, &module.functions[fi], &call_blocks);
        for (bb, locals) in live_by_call {
            for lid in locals {
                let ty = module.functions[fi].locals[lid.index()].ty.clone();
                if !type_has_user_drop(module, registry, &ty) {
                    continue;
                }
                let already = module.functions[fi]
                    .call_cleanup
                    .get(&bb)
                    .is_some_and(|v| v.iter().any(|&(l, _)| l == lid));
                if already {
                    continue;
                }
                let gfid = ensure_glue_fn(
                    module,
                    registry,
                    &ty,
                    &mut glue_cache,
                    &mut glue_set,
                    &mut stats,
                );
                module.functions[fi]
                    .call_cleanup
                    .entry(bb)
                    .or_default()
                    .push((lid, gfid));
                stats.call_cleanups_added += 1;
            }
        }
    }

    stats
}

fn collect_assert_cleanups(
    module: &Module,
    registry: &DropRegistry,
    func: &Function,
) -> Vec<(usize, usize, Vec<(LocalId, Type)>)> {
    if func.blocks.is_empty() || func.entry_block.index() >= func.blocks.len() {
        return Vec::new();
    }
    let has_assert = func
        .blocks
        .iter()
        .any(|b| b.stmts.iter().any(|s| matches!(s, Statement::Assert { .. })));
    if !has_assert {
        return Vec::new();
    }
    let (rpo, in_cycle) = crate::borrow::order_and_cycles(func);
    let liveness = crate::borrow::compute_liveness(func, &rpo, &in_cycle);
    let entries = crate::borrow::entry_states(module, func, &rpo, &liveness);
    let mut out = Vec::new();
    let mut dummy_diags = Vec::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        if !block.stmts.iter().any(|s| matches!(s, Statement::Assert { .. })) {
            continue;
        }
        let Some(mut state) = entries[bi].clone() else {
            continue;
        };
        crate::borrow::prune_dead_borrows(&mut state, &liveness.live_in[bi]);
        for (si, stmt) in block.stmts.iter().enumerate() {
            if matches!(stmt, Statement::Assert { .. }) {
                let live: Vec<(LocalId, Type)> = crate::borrow::exit_drops(module, func, &state)
                    .filter(|p| p.is_plain_local())
                    .filter_map(|p| {
                        let ty = &func.locals[p.local.index()].ty;
                        type_has_user_drop(module, registry, ty).then(|| (p.local, ty.clone()))
                    })
                    .collect();
                if !live.is_empty() {
                    out.push((bi, si, live));
                }
            }
            dummy_diags.clear();
            crate::borrow::check_stmt(module, func, bi, si, stmt, &mut state, &mut dummy_diags, None);
        }
    }
    out
}

fn ensure_glue_fn(
    module: &mut Module,
    registry: &DropRegistry,
    ty: &Type,
    cache: &mut HashMap<Type, FuncId>,
    glue_set: &mut BTreeSet<FuncId>,
    stats: &mut DropLoweringStats,
) -> FuncId {
    if let Some(&fid) = cache.get(ty) {
        return fid;
    }
    let idx = cache.len();
    let span = Span::synthetic();
    let mut f = Function::new(format!("__slime_user_drop_{idx}"), Type::Unit, span);
    let ref_ty = Type::Ref {
        mutable: true,
        inner: Box::new(ty.clone()),
    };
    let p_local = f.add_param("p", ref_ty, true, span);
    let entry = f.add_block();
    f.entry_block = entry;
    let fid = module.add_function(f);
    cache.insert(ty.clone(), fid);
    glue_set.insert(fid);
    stats.glue_fns_created += 1;

    let mut cur_bb = entry;
    let base = Place::local(p_local).deref();

    // 1. User `Drop::drop(&mut self)` always runs FIRST before field/element cleanup.
    if let Some(user_fn) = registry.direct_fn(ty) {
        let next_bb = module.functions[fid.index()].add_block();
        module.functions[fid.index()].block_mut(cur_bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(user_fn),
            args: vec![Operand::Copy(Place::local(p_local))],
            dst: None,
            next: next_bb,
            span,
        });
        cur_bb = next_bb;
    }

    // 2. Recurse into owned children in defined order.
    match ty {
        Type::Struct(sid) => {
            let fields: Vec<Type> = module
                .structs
                .get(sid.index())
                .map(|s| s.fields.iter().map(|f| f.ty.clone()).collect())
                .unwrap_or_default();
            for (i, fty) in fields.into_iter().enumerate().rev() {
                cur_bb = emit_drop_child(
                    module,
                    registry,
                    fid,
                    cur_bb,
                    base.clone().field(i as u32),
                    &fty,
                    span,
                    cache,
                    glue_set,
                    stats,
                );
            }
        }
        Type::Tuple(elems) => {
            for (i, ety) in elems.iter().cloned().enumerate().rev() {
                cur_bb = emit_drop_child(
                    module,
                    registry,
                    fid,
                    cur_bb,
                    base.clone().field(i as u32),
                    &ety,
                    span,
                    cache,
                    glue_set,
                    stats,
                );
            }
        }
        Type::Array(elem, len) => {
            for i in (0..*len).rev() {
                let idx_local = module.functions[fid.index()].add_local("__drop_idx", Type::U32, true, span);
                module.functions[fid.index()].block_mut(cur_bb).push(Statement::Assign {
                    place: Place::local(idx_local),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i))),
                    span,
                });
                let mut elem_place = base.clone();
                elem_place.projections.push(Projection::Index(idx_local));
                cur_bb = emit_drop_child(
                    module,
                    registry,
                    fid,
                    cur_bb,
                    elem_place,
                    elem,
                    span,
                    cache,
                    glue_set,
                    stats,
                );
            }
        }
        Type::Enum(eid) => {
            let variants: Vec<Vec<Type>> = module
                .enums
                .get(eid.index())
                .map(|e| e.variants.iter().map(|v| v.payload.clone()).collect())
                .unwrap_or_default();
            let tag_local = module.functions[fid.index()].add_local("__drop_tag", Type::U32, true, span);
            module.functions[fid.index()].block_mut(cur_bb).push(Statement::Assign {
                place: Place::local(tag_local),
                rvalue: Rvalue::EnumTag(base.clone()),
                span,
            });
            let done_bb = module.functions[fid.index()].add_block();
            let mut targets = Vec::new();
            for (vi, payload) in variants.into_iter().enumerate() {
                if !payload
                    .iter()
                    .any(|p| type_has_user_drop(module, registry, p) || module.type_needs_drop(p))
                {
                    continue;
                }
                let mut vbb = module.functions[fid.index()].add_block();
                targets.push((vi as u64, vbb));
                for (pi, pty) in payload.into_iter().enumerate().rev() {
                    let mut p_place = base.clone();
                    p_place.projections.push(Projection::Downcast(vi as u32));
                    p_place.projections.push(Projection::Field(pi as u32));
                    vbb = emit_drop_child(
                        module,
                        registry,
                        fid,
                        vbb,
                        p_place,
                        &pty,
                        span,
                        cache,
                        glue_set,
                        stats,
                    );
                }
                module.functions[fid.index()]
                    .block_mut(vbb)
                    .set_term(Terminator::Goto(done_bb));
            }
            module.functions[fid.index()]
                .block_mut(cur_bb)
                .set_term(Terminator::SwitchInt {
                    discr: Operand::Copy(Place::local(tag_local)),
                    targets,
                    otherwise: done_bb,
                    span,
                });
            cur_bb = done_bb;
        }
        Type::Table(eid) | Type::Columns(eid) => {
            cur_bb = emit_collection_drop_loop(
                module,
                registry,
                fid,
                cur_bb,
                base.clone(),
                matches!(ty, Type::Columns(_)),
                *eid,
                span,
                cache,
                glue_set,
                stats,
            );
            module.functions[fid.index()].block_mut(cur_bb).push(Statement::Drop {
                place: base,
                span,
            });
        }
        _ => {}
    }

    module.functions[fid.index()]
        .block_mut(cur_bb)
        .set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span,
        });
    fid
}

#[allow(clippy::too_many_arguments)]
fn emit_drop_child(
    module: &mut Module,
    registry: &DropRegistry,
    fid: FuncId,
    cur_bb: BlockId,
    place: Place,
    ty: &Type,
    span: Span,
    cache: &mut HashMap<Type, FuncId>,
    glue_set: &mut BTreeSet<FuncId>,
    stats: &mut DropLoweringStats,
) -> BlockId {
    if type_has_user_drop(module, registry, ty) {
        let child_glue = ensure_glue_fn(module, registry, ty, cache, glue_set, stats);
        let ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(ty.clone()),
        };
        let ref_local = module.functions[fid.index()].add_local("__drop_child_ref", ref_ty, true, span);
        let next_bb = module.functions[fid.index()].add_block();
        module.functions[fid.index()].block_mut(cur_bb).push(Statement::Assign {
            place: Place::local(ref_local),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place,
            },
            span,
        });
        module.functions[fid.index()].block_mut(cur_bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(child_glue),
            args: vec![Operand::Move(Place::local(ref_local))],
            dst: None,
            next: next_bb,
            span,
        });
        next_bb
    } else if module.type_needs_drop(ty) {
        module.functions[fid.index()]
            .block_mut(cur_bb)
            .push(Statement::Drop { place, span });
        cur_bb
    } else {
        cur_bb
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_collection_drop_loop(
    module: &mut Module,
    registry: &DropRegistry,
    fid: FuncId,
    cur_bb: BlockId,
    coll_place: Place,
    is_columns: bool,
    elem_type: ElemTypeId,
    span: Span,
    cache: &mut HashMap<Type, FuncId>,
    glue_set: &mut BTreeSet<FuncId>,
    stats: &mut DropLoweringStats,
) -> BlockId {
    let elem_ty = match module.table_types.get(elem_type.index()) {
        Some(tt) => tt.elem_ty.clone(),
        None => return cur_bb,
    };
    if !type_has_user_drop(module, registry, &elem_ty) {
        return cur_bb;
    }
    let elem_glue = ensure_glue_fn(module, registry, &elem_ty, cache, glue_set, stats);
    let len_local = module.functions[fid.index()].add_local("__drop_len", Type::U32, true, span);
    let idx_local = module.functions[fid.index()].add_local("__drop_i", Type::U32, true, span);
    let cond_local = module.functions[fid.index()].add_local("__drop_cmp", Type::Bool, true, span);
    let row_ref_ty = Type::Ref {
        mutable: true,
        inner: Box::new(elem_ty.clone()),
    };
    let row_ref = module.functions[fid.index()].add_local("__drop_row_ref", row_ref_ty, true, span);

    let hdr_bb = module.functions[fid.index()].add_block();
    let body_bb = module.functions[fid.index()].add_block();
    let next_bb = module.functions[fid.index()].add_block();
    let done_bb = module.functions[fid.index()].add_block();

    let len_rv = if is_columns {
        Rvalue::ColumnsLen { columns: coll_place.clone() }
    } else {
        Rvalue::TableLen { table: coll_place.clone() }
    };
    module.functions[fid.index()].block_mut(cur_bb).push(Statement::Assign {
        place: Place::local(len_local),
        rvalue: len_rv,
        span,
    });
    module.functions[fid.index()].block_mut(cur_bb).push(Statement::Assign {
        place: Place::local(idx_local),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span,
    });
    module.functions[fid.index()]
        .block_mut(cur_bb)
        .set_term(Terminator::Goto(hdr_bb));

    module.functions[fid.index()].block_mut(hdr_bb).push(Statement::Assign {
        place: Place::local(cond_local),
        rvalue: Rvalue::BinaryOp {
            op: crate::ir::BinOp::Lt,
            lhs: Operand::Copy(Place::local(idx_local)),
            rhs: Operand::Copy(Place::local(len_local)),
        },
        span,
    });
    module.functions[fid.index()]
        .block_mut(hdr_bb)
        .set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(cond_local)),
            then_block: body_bb,
            else_block: done_bb,
            span,
        });

    if is_columns {
        module.functions[fid.index()].block_mut(body_bb).push(Statement::ColumnsWithAt {
            columns: coll_place,
            index: Operand::Copy(Place::local(idx_local)),
            mutable: true,
            callback: elem_glue,
            extra_args: Vec::new(),
            dst: None,
            span,
        });
        module.functions[fid.index()]
            .block_mut(body_bb)
            .set_term(Terminator::Goto(next_bb));
    } else if let Some(tid) = module
        .tables
        .iter()
        .find(|t| t.elem_type == elem_type)
        .map(|t| t.id)
    {
        let h_local =
            module.functions[fid.index()].add_local("__drop_handle", Type::Handle(tid), true, span);
        module.functions[fid.index()].block_mut(body_bb).push(Statement::Assign {
            place: Place::local(h_local),
            rvalue: Rvalue::TableHandleAt {
                table: coll_place.clone(),
                dense_index: Operand::Copy(Place::local(idx_local)),
            },
            span,
        });
        module.functions[fid.index()].block_mut(body_bb).push(Statement::Assign {
            place: Place::local(row_ref),
            rvalue: Rvalue::TableGetMut {
                table: coll_place,
                handle: Operand::Copy(Place::local(h_local)),
            },
            span,
        });
        module.functions[fid.index()].block_mut(body_bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(elem_glue),
            args: vec![Operand::Move(Place::local(row_ref))],
            dst: None,
            next: next_bb,
            span,
        });
    } else {
        module.functions[fid.index()]
            .block_mut(body_bb)
            .set_term(Terminator::Goto(next_bb));
    }

    module.functions[fid.index()].block_mut(next_bb).push(Statement::Assign {
        place: Place::local(idx_local),
        rvalue: Rvalue::BinaryOp {
            op: crate::ir::BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(idx_local)),
            rhs: Operand::Const(ConstValue::U32(1)),
        },
        span,
    });
    module.functions[fid.index()]
        .block_mut(next_bb)
        .set_term(Terminator::Goto(hdr_bb));

    done_bb
}
