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
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct DropRegistry {
    /// Struct types implementing `Drop`.
    pub struct_drops: BTreeMap<StructId, FuncId>,
    /// Enum types implementing `Drop`.
    pub enum_drops: BTreeMap<EnumId, FuncId>,
    /// Live places with user-written `Drop` destructors to run if a non-`Assert`
    /// statement traps on VM (keyed by `(func, block, stmt_idx)`). Empty when unused.
    pub stmt_trap_cleanup: BTreeMap<(FuncId, BlockId, usize), Vec<(Place, FuncId)>>,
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

type DropSite = (usize, Place, Type, Span, FuncId);
type DropPlan = (usize, usize, Vec<DropSite>);
type AssertSite = (usize, usize, Vec<(Place, Type, FuncId)>);
type AssertLiveSite = (usize, usize, Vec<(Place, Type)>);
type AssertPlan = (usize, Vec<AssertSite>);
type CallCleanupPlan = (usize, BTreeMap<BlockId, Vec<(LocalId, FuncId)>>);
type StmtTrapPlan = (FuncId, BlockId, usize, Vec<(Place, FuncId)>);

/// Lowers every `Statement::Drop` whose type transitively contains a user-written `Drop`
/// into an explicit call to synthesized recursive drop glue `__slime_user_drop_*(&mut place)`.
///
/// When `registry` is empty, returns immediately without modifying `module`.
pub fn lower_user_drops(module: &mut Module, registry: &DropRegistry) -> DropLoweringStats {
    let mut stats = DropLoweringStats::default();
    if registry.is_empty() {
        return stats;
    }

    let mut glue_cache: HashMap<(Type, bool), FuncId> = HashMap::new();
    let mut glue_set: BTreeSet<FuncId> = registry_drop_fns(registry);

    // Pass 1 (read-only over unmodified CFG): snapshot every `Statement::Drop`,
    // `Statement::Assert` cleanup set, non-`Assert` trapping statement cleanup set,
    // and `call_cleanup` live set BEFORE rewriting any block, so removed `Statement::Drop`
    // nodes never look "still live" to later analyses and drop-glue calls never attach
    // themselves to `call_cleanup`.
    let orig_fn_count = module.functions.len();
    let mut drop_plans: Vec<DropPlan> = Vec::new();
    let mut assert_plans: Vec<AssertPlan> = Vec::new();
    let mut stmt_trap_plans: Vec<StmtTrapPlan> = Vec::new();
    let mut call_plans: Vec<CallCleanupPlan> = Vec::new();

    for fi in 0..orig_fn_count {
        let fid = module.functions[fi].id;
        if glue_set.contains(&fid) {
            continue;
        }
        let has_any = module.functions[fi]
            .locals
            .iter()
            .any(|l| type_has_user_drop(module, registry, &l.ty));
        let mut fn_drops = false;
        let block_count = module.functions[fi].blocks.len();
        for bi in 0..block_count {
            let mut positions = Vec::new();
            for (si, stmt) in module.functions[fi].blocks[bi].stmts.iter().enumerate() {
                if let Statement::Drop { place, span } = stmt {
                    if let Ok((ty, _)) = place_type(module, &module.functions[fi], place) {
                        if type_has_user_drop(module, registry, &ty) {
                            positions.push((si, place.clone(), ty, *span));
                        }
                    }
                }
            }
            if !positions.is_empty() {
                fn_drops = true;
                let mut resolved = Vec::with_capacity(positions.len());
                for (si, place, ty, span) in positions {
                    let gfid = ensure_glue_fn(
                        module,
                        registry,
                        &ty,
                        false,
                        &mut glue_cache,
                        &mut glue_set,
                        &mut stats,
                    );
                    resolved.push((si, place, ty, span, gfid));
                }
                drop_plans.push((fi, bi, resolved));
            }
        }
        if !has_any && !fn_drops {
            continue;
        }
        let (asserts, stmt_traps) = collect_trap_cleanups(module, registry, &module.functions[fi]);
        if !asserts.is_empty() {
            let mut resolved = Vec::with_capacity(asserts.len());
            for (bi, si, live) in asserts {
                let mut pairs = Vec::with_capacity(live.len());
                for (place, ty) in live {
                    let gfid = ensure_glue_fn(
                        module,
                        registry,
                        &ty,
                        false,
                        &mut glue_cache,
                        &mut glue_set,
                        &mut stats,
                    );
                    pairs.push((place, ty, gfid));
                }
                resolved.push((bi, si, pairs));
            }
            assert_plans.push((fi, resolved));
        }
        for (bi, si, live) in stmt_traps {
            let mut pairs = Vec::with_capacity(live.len());
            for (place, ty) in live {
                let gfid = ensure_glue_fn(
                    module,
                    registry,
                    &ty,
                    false,
                    &mut glue_cache,
                    &mut glue_set,
                    &mut stats,
                );
                pairs.push((place, gfid));
            }
            stmt_trap_plans.push((fid, BlockId(bi as u32), si, pairs));
        }
        let call_blocks: BTreeSet<BlockId> = module.functions[fi]
            .blocks
            .iter()
            .filter(|b| matches!(b.terminator, Terminator::Call { .. }))
            .map(|b| b.id)
            .collect();
        if !call_blocks.is_empty() {
            let live_by_call =
                crate::borrow::call_failure_drops(module, &module.functions[fi], &call_blocks);
            let mut resolved: BTreeMap<BlockId, Vec<(LocalId, FuncId)>> = BTreeMap::new();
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
                        false,
                        &mut glue_cache,
                        &mut glue_set,
                        &mut stats,
                    );
                    resolved.entry(bb).or_default().push((lid, gfid));
                }
            }
            if !resolved.is_empty() {
                call_plans.push((fi, resolved));
            }
        }
    }

    // Pass 2: attach `call_cleanup` entries onto original call blocks and record
    // initial `stmt_trap_cleanup` entries before block splits adjust their coordinates.
    for (fi, resolved) in call_plans {
        for (bb, pairs) in resolved {
            for (lid, gfid) in pairs {
                module.functions[fi]
                    .call_cleanup
                    .entry(bb)
                    .or_default()
                    .push((lid, gfid));
                stats.call_cleanups_added += 1;
            }
        }
    }
    let mut trap_map: BTreeMap<(FuncId, BlockId, usize), Vec<(Place, FuncId)>> = BTreeMap::new();
    for (fid, bb, si, pairs) in stmt_trap_plans {
        trap_map.insert((fid, bb, si), pairs);
    }

    // Pass 3: rewrite `Statement::Assert` and `Statement::Drop` in reverse `(bi, si)` order
    // per function so block splitting preserves all earlier statement indices and `call_cleanup`.
    let mut splits_by_fn: BTreeMap<usize, Vec<(usize, usize, SplitKind)>> = BTreeMap::new();
    for (fi, bi, drops) in drop_plans {
        for (si, place, ty, span, gfid) in drops {
            splits_by_fn
                .entry(fi)
                .or_default()
                .push((bi, si, SplitKind::Drop { place, ty, span, gfid }));
        }
    }
    for (fi, asserts) in assert_plans {
        for (bi, si, glue_pairs) in asserts {
            splits_by_fn
                .entry(fi)
                .or_default()
                .push((bi, si, SplitKind::Assert { glue_pairs }));
        }
    }
    for (fi, mut items) in splits_by_fn {
        let fid = module.functions[fi].id;
        items.sort_by_key(|&(bi, si, _)| std::cmp::Reverse((bi, si)));
        for (bi, si, kind) in items {
            let tail_stmts = module.functions[fi].blocks[bi].stmts.split_off(si + 1);
            let orig_stmt = module.functions[fi].blocks[bi].stmts.pop();
            let span = orig_stmt.as_ref().map_or_else(Span::synthetic, Statement::span);
            let cont_bb = module.functions[fi].add_block();
            let orig_term = std::mem::replace(
                &mut module.functions[fi].blocks[bi].terminator,
                Terminator::Unreachable { span },
            );
            module.functions[fi].block_mut(cont_bb).stmts = tail_stmts;
            module.functions[fi].block_mut(cont_bb).set_term(orig_term);
            // If `orig_term` carried `call_cleanup`, move it to `cont_bb` where the call now lives.
            if let Some(entries) = module.functions[fi].call_cleanup.remove(&BlockId(bi as u32)) {
                module.functions[fi].call_cleanup.insert(cont_bb, entries);
            }
            // Shift any `stmt_trap_cleanup` entries past `si` into `cont_bb`.
            let src_bb = BlockId(bi as u32);
            let moved: Vec<(usize, Vec<(Place, FuncId)>)> = trap_map
                .range((fid, src_bb, si + 1)..=(fid, src_bb, usize::MAX))
                .map(|(&(_, _, idx), v)| (idx, v.clone()))
                .collect();
            for (idx, v) in moved {
                trap_map.remove(&(fid, src_bb, idx));
                trap_map.insert((fid, cont_bb, idx - (si + 1)), v);
            }
            match kind {
                SplitKind::Drop { place, ty, span, gfid } => {
                    let ref_ty = Type::Ref {
                        mutable: true,
                        inner: Box::new(ty),
                    };
                    let ref_local =
                        module.functions[fi].add_local("__drop_ref", ref_ty, true, span);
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
                SplitKind::Assert { glue_pairs } => {
                    let Some(Statement::Assert { cond, code, span }) = orig_stmt else {
                        continue;
                    };
                    let mut fail_bb = module.functions[fi].add_block();
                    let first_fail = fail_bb;
                    for (place, ty, gfid) in glue_pairs {
                        let next_fail = module.functions[fi].add_block();
                        let ref_ty = Type::Ref {
                            mutable: true,
                            inner: Box::new(ty),
                        };
                        let ref_local =
                            module.functions[fi].add_local("__trap_drop_ref", ref_ty, true, span);
                        if let Some(decl) = module.functions[fi].locals.get_mut(place.local.index()) {
                            decl.mutable = true;
                        }
                        module.functions[fi].block_mut(fail_bb).push(Statement::Assign {
                            place: Place::local(ref_local),
                            rvalue: Rvalue::Borrow {
                                mutable: true,
                                place,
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
                    module.functions[fi]
                        .block_mut(BlockId(bi as u32))
                        .set_term(Terminator::Branch {
                            cond,
                            then_block: cont_bb,
                            else_block: first_fail,
                            span,
                        });
                    stats.assert_cleanups_rewritten += 1;
                }
            }
        }
    }

    if !trap_map.is_empty() {
        module.user_drops.stmt_trap_cleanup.extend(trap_map);
    }
    propagate_glue_capabilities(module, orig_fn_count);
    stats
}

fn propagate_glue_capabilities(module: &mut Module, first_glue_idx: usize) {
    if first_glue_idx >= module.functions.len() {
        return;
    }
    loop {
        let mut changed = false;
        for fi in 0..module.functions.len() {
            if fi < first_glue_idx && !module.functions[fi].name.starts_with("__t10_drop_") {
                continue;
            }
            let mut needed: Vec<String> = Vec::new();
            for block in &module.functions[fi].blocks {
                for stmt in &block.stmts {
                    let cb_opt = match stmt {
                        Statement::ColumnsWithAt { callback, .. }
                        | Statement::ColumnsRetainMut { callback, .. }
                        | Statement::TableRetainMut { callback, .. }
                        | Statement::TablePairMut { callback, .. }
                        | Statement::TableForEachPairMut { callback, .. } => Some(*callback),
                        _ => None,
                    };
                    if let Some(callback) = cb_opt {
                        if let Some(callee) = module.functions.get(callback.index()) {
                            for cap in &callee.needs.caps {
                                if !module.functions[fi].needs.contains(cap) {
                                    needed.push(cap.clone());
                                }
                            }
                        }
                    }
                }
                if let Terminator::Call {
                    callee: Operand::FuncRef(fid),
                    ..
                } = &block.terminator
                {
                    if let Some(callee) = module.functions.get(fid.index()) {
                        for cap in &callee.needs.caps {
                            if !module.functions[fi].needs.contains(cap) {
                                needed.push(cap.clone());
                            }
                        }
                    }
                }
            }
            for cap in needed {
                if !module.functions[fi].needs.contains(&cap) {
                    module.functions[fi].needs.insert(cap);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
}

enum SplitKind {
    Drop {
        place: Place,
        ty: Type,
        span: Span,
        gfid: FuncId,
    },
    Assert {
        glue_pairs: Vec<(Place, Type, FuncId)>,
    },
}

fn stmt_may_trap(stmt: &Statement) -> bool {
    match stmt {
        Statement::Assert { .. }
        | Statement::Drop { .. }
        | Statement::Nop { .. }
        | Statement::StorageLive { .. }
        | Statement::StorageDead { .. }
        | Statement::Print { .. } => false,
        Statement::Assign { place, rvalue, .. } => {
            place
                .projections
                .iter()
                .any(|p| matches!(p, Projection::Index(_) | Projection::Deref | Projection::Downcast(_)))
                || matches!(
                    rvalue,
                    Rvalue::BinaryOp {
                        op: crate::ir::BinOp::CheckedAdd
                            | crate::ir::BinOp::CheckedSub
                            | crate::ir::BinOp::CheckedMul
                            | crate::ir::BinOp::CheckedDiv
                            | crate::ir::BinOp::CheckedRem
                            | crate::ir::BinOp::Shl
                            | crate::ir::BinOp::Shr,
                        ..
                    } | Rvalue::UnaryOp {
                        op: crate::ir::UnOp::CheckedNeg,
                        ..
                    } | Rvalue::Cast { .. }
                        | Rvalue::Subslice { .. }
                        | Rvalue::SliceOffset { .. }
                        | Rvalue::TableGet { .. }
                        | Rvalue::TableGetMut { .. }
                        | Rvalue::TableGetAt { .. }
                        | Rvalue::TableHandleAt { .. }
                        | Rvalue::TableInsert { .. }
                        | Rvalue::TableTryInsert { .. }
                        | Rvalue::TableLen { .. }
                        | Rvalue::BufferCapacity { .. }
                        | Rvalue::TableMetric { .. }
                        | Rvalue::TableContains { .. }
                        | Rvalue::TableNew { .. }
                        | Rvalue::TableIntoColumns { .. }
                        | Rvalue::ColumnsGetAt { .. }
                        | Rvalue::ColumnsLen { .. }
                        | Rvalue::ColumnsCap { .. }
                        | Rvalue::ColumnsNew { .. }
                        | Rvalue::ColumnsTryPush { .. }
                        | Rvalue::ColumnsIntoTable { .. }
                        | Rvalue::ColumnsProject { .. }
                        | Rvalue::ColumnsViewField { .. }
                        | Rvalue::ColumnsViewLen { .. }
                        | Rvalue::FreezeBuffer { .. }
                        | Rvalue::BufferView { .. }
                        | Rvalue::Len(_)
                )
                || rvalue.uses_index_or_deref()
        }
        _ => true,
    }
}

trait RvalueTrapCheck {
    fn uses_index_or_deref(&self) -> bool;
}

impl RvalueTrapCheck for Rvalue {
    fn uses_index_or_deref(&self) -> bool {
        match self {
            Rvalue::Use(Operand::Copy(p) | Operand::Move(p))
            | Rvalue::Borrow { place: p, .. }
            | Rvalue::EnumTag(p) => p
                .projections
                .iter()
                .any(|pr| matches!(pr, Projection::Index(_) | Projection::Deref | Projection::Downcast(_))),
            _ => false,
        }
    }
}

fn collect_trap_cleanups(
    module: &Module,
    registry: &DropRegistry,
    func: &Function,
) -> (Vec<AssertLiveSite>, Vec<AssertLiveSite>) {
    if func.blocks.is_empty() || func.entry_block.index() >= func.blocks.len() {
        return (Vec::new(), Vec::new());
    }
    let has_any = func.blocks.iter().any(|b| {
        b.stmts
            .iter()
            .any(|s| matches!(s, Statement::Assert { .. }) || stmt_may_trap(s))
    });
    if !has_any {
        return (Vec::new(), Vec::new());
    }
    let (rpo, in_cycle) = crate::borrow::order_and_cycles(func);
    let liveness = crate::borrow::compute_liveness(func, &rpo, &in_cycle);
    let entries = crate::borrow::entry_states(module, func, &rpo, &liveness);
    let mut asserts = Vec::new();
    let mut stmt_traps = Vec::new();
    let mut dummy_diags = Vec::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        if !block
            .stmts
            .iter()
            .any(|s| matches!(s, Statement::Assert { .. }) || stmt_may_trap(s))
        {
            continue;
        }
        let Some(mut state) = entries[bi].clone() else {
            continue;
        };
        crate::borrow::prune_dead_borrows(&mut state, &liveness.live_in[bi]);
        for (si, stmt) in block.stmts.iter().enumerate() {
            let is_assert = matches!(stmt, Statement::Assert { .. });
            if is_assert || stmt_may_trap(stmt) {
                let live: Vec<(Place, Type)> = crate::borrow::exit_drops(module, func, &state)
                    .filter_map(|p| {
                        let (ty, _) = place_type(module, func, &p).ok()?;
                        type_has_user_drop(module, registry, &ty).then_some((p, ty))
                    })
                    .collect();
                if !live.is_empty() {
                    if is_assert {
                        asserts.push((bi, si, live));
                    } else {
                        stmt_traps.push((bi, si, live));
                    }
                }
            }
            dummy_diags.clear();
            crate::borrow::check_stmt(module, func, bi, si, stmt, &mut state, &mut dummy_diags, None);
        }
    }
    (asserts, stmt_traps)
}

fn ensure_glue_fn(
    module: &mut Module,
    registry: &DropRegistry,
    ty: &Type,
    skip_collection_drops: bool,
    cache: &mut HashMap<(Type, bool), FuncId>,
    glue_set: &mut BTreeSet<FuncId>,
    stats: &mut DropLoweringStats,
) -> FuncId {
    let key = (ty.clone(), skip_collection_drops);
    if let Some(&fid) = cache.get(&key) {
        return fid;
    }
    let idx = cache.len();
    let span = Span::synthetic();
    let suffix = if skip_collection_drops { "_row" } else { "" };
    let mut f = Function::new(format!("__slime_user_drop_{idx}{suffix}"), Type::Unit, span);
    let ref_ty = Type::Ref {
        mutable: true,
        inner: Box::new(ty.clone()),
    };
    let p_local = f.add_param("p", ref_ty, true, span);
    let entry = f.add_block();
    f.entry_block = entry;
    let fid = module.add_function(f);
    cache.insert(key, fid);
    glue_set.insert(fid);
    stats.glue_fns_created += 1;

    let mut cur_bb = entry;
    let base = Place::local(p_local).deref();

    // 1. User `Drop::drop(&mut self)` always runs FIRST before field/element cleanup.
    if let Some(user_fn) = registry.direct_fn(ty) {
        let ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(ty.clone()),
        };
        let self_ref = module.functions[fid.index()].add_local("__drop_self_ref", ref_ty, true, span);
        let next_bb = module.functions[fid.index()].add_block();
        module.functions[fid.index()].block_mut(cur_bb).push(Statement::Assign {
            place: Place::local(self_ref),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: base.clone(),
            },
            span,
        });
        module.functions[fid.index()].block_mut(cur_bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(user_fn),
            args: vec![Operand::Move(Place::local(self_ref))],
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
                    skip_collection_drops,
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
                    skip_collection_drops,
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
                    skip_collection_drops,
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
                    .any(|p| type_has_user_drop(module, registry, p) || (!skip_collection_drops && module.type_needs_drop(p)))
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
                        skip_collection_drops,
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
            if !skip_collection_drops {
                module.functions[fid.index()].block_mut(cur_bb).push(Statement::Drop {
                    place: base,
                    span,
                });
            }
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
    skip_collection_drops: bool,
    span: Span,
    cache: &mut HashMap<(Type, bool), FuncId>,
    glue_set: &mut BTreeSet<FuncId>,
    stats: &mut DropLoweringStats,
) -> BlockId {
    if type_has_user_drop(module, registry, ty) {
        let child_glue =
            ensure_glue_fn(module, registry, ty, skip_collection_drops, cache, glue_set, stats);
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
    } else if !skip_collection_drops && module.type_needs_drop(ty) {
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
    cache: &mut HashMap<(Type, bool), FuncId>,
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
    // Rows inside `TableRetainMut` / `ColumnsWithAt` keep their raw collection
    // handles alive so the outer `TableRetainMut(false)` / `Columns` drop frees
    // them exactly once without writing back zeroed handles (avoids StaleHandle).
    let elem_glue = ensure_glue_fn(module, registry, &elem_ty, true, cache, glue_set, stats);
    if !is_columns {
        let cb_idx = module.functions.len();
        let mut cb = Function::new(format!("__slime_user_drop_row_{cb_idx}"), Type::Bool, span);
        let row_ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(elem_ty),
        };
        let p_local = cb.add_param("p", row_ref_ty, true, span);
        let cb_entry = cb.add_block();
        let cb_done = cb.add_block();
        cb.entry_block = cb_entry;
        cb.block_mut(cb_entry).set_term(Terminator::Call {
            callee: Operand::FuncRef(elem_glue),
            args: vec![Operand::Move(Place::local(p_local))],
            dst: None,
            next: cb_done,
            span,
        });
        cb.block_mut(cb_done).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Bool(false)),
            span,
        });
        let row_cb = module.add_function(cb);
        glue_set.insert(row_cb);
        module.functions[fid.index()]
            .block_mut(cur_bb)
            .push(Statement::TableRetainMut {
                table: coll_place,
                callback: row_cb,
                extra_args: Vec::new(),
                span,
            });
        return cur_bb;
    }

    let len_local = module.functions[fid.index()].add_local("__drop_len", Type::U32, true, span);
    let idx_local = module.functions[fid.index()].add_local("__drop_i", Type::U32, true, span);
    let cond_local = module.functions[fid.index()].add_local("__drop_cmp", Type::Bool, true, span);

    let hdr_bb = module.functions[fid.index()].add_block();
    let body_bb = module.functions[fid.index()].add_block();
    let next_bb = module.functions[fid.index()].add_block();
    let done_bb = module.functions[fid.index()].add_block();

    module.functions[fid.index()].block_mut(cur_bb).push(Statement::Assign {
        place: Place::local(len_local),
        rvalue: Rvalue::ColumnsLen { columns: coll_place.clone() },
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
