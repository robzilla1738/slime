//! Private struct field reordering to eliminate internal and trailing padding.
//!
//! Only reorders structs proven completely unobservable outside the module:
//! unreachable from `is_pub` functions, `entry_points`, `extern_fns`, `@gpu`
//! functions, `table_types`, `adapted_slice_elements`, `globals`, `user_drops`,
//! `narrow_fields`, public/entry/extern enums, and `vtable` signatures.
//! Applies a permutation only when it strictly reduces struct size (or keeps
//! size identical while strictly reducing padding) without regressing either
//! 64-bit native ABI or 32-bit Wasm ABI.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    AggregateKind, Function, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
};
use crate::layout::type_size_align;
use crate::types::{LayoutRule, StructId, Type};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrivateLayoutStats {
    pub structs_reordered: usize,
    pub bytes_saved: usize,
}

fn mark_reachable_structs(module: &Module, ty: &Type, out: &mut BTreeSet<StructId>) {
    match ty {
        Type::Struct(sid) => {
            if out.insert(*sid) {
                if let Some(def) = module.structs.get(sid.index()) {
                    for f in &def.fields {
                        mark_reachable_structs(module, &f.ty, out);
                    }
                }
            }
        }
        Type::Enum(eid) => {
            if let Some(def) = module.enums.get(eid.index()) {
                for v in &def.variants {
                    for p in &v.payload {
                        mark_reachable_structs(module, p, out);
                    }
                }
            }
        }
        Type::Array(inner, _)
        | Type::Ref { inner, .. }
        | Type::Slice { elem: inner, .. } => {
            mark_reachable_structs(module, inner, out);
        }
        Type::Tuple(elems) => {
            for e in elems {
                mark_reachable_structs(module, e, out);
            }
        }
        Type::Func(sig_id) => {
            if let Some(sig) = module.func_sigs.get(sig_id.index()) {
                for p in &sig.params {
                    mark_reachable_structs(module, p, out);
                }
                mark_reachable_structs(module, &sig.ret, out);
            }
        }
        Type::Table(tid) | Type::Columns(tid) | Type::ColumnsView { elem_type: tid, .. } => {
            if let Some(tt) = module.table_types.get(tid.index()) {
                mark_reachable_structs(module, &tt.elem_ty, out);
            }
        }
        _ => {}
    }
}

fn external_structs(module: &Module) -> BTreeSet<StructId> {
    let mut blocked = BTreeSet::new();
    let entries: BTreeSet<_> = module.entry_points.iter().copied().collect();

    for f in &module.functions {
        let is_ext = f.is_pub
            || f.name == "main"
            || entries.contains(&f.id)
            || f.extern_c.is_some()
            || f.gpu_stage.is_some()
            || f.intrinsic.is_some();
        if is_ext {
            mark_reachable_structs(module, &f.ret_ty, &mut blocked);
            for p in f.param_locals() {
                mark_reachable_structs(module, &p.ty, &mut blocked);
            }
        }
        // Protect any struct passed to or returned from indirect function pointers
        // (vtables / callbacks could cross module boundaries).
        for l in &f.locals {
            if matches!(l.ty, Type::Func(_)) {
                mark_reachable_structs(module, &l.ty, &mut blocked);
            }
        }
    }
    for ext in &module.extern_fns {
        mark_reachable_structs(module, &ext.ret, &mut blocked);
        for p in &ext.params {
            mark_reachable_structs(module, p, &mut blocked);
        }
    }
    for g in &module.globals {
        mark_reachable_structs(module, &g.ty, &mut blocked);
    }
    for tt in &module.table_types {
        mark_reachable_structs(module, &tt.elem_ty, &mut blocked);
    }
    for el in &module.adapted_slice_elements {
        mark_reachable_structs(module, el, &mut blocked);
    }
    for &(sid, _) in module.narrow_fields.keys() {
        blocked.insert(sid);
    }
    for &(sid, _) in module.narrow_field_shapes.keys() {
        blocked.insert(sid);
    }
    for s in &module.structs {
        if s.is_world {
            blocked.insert(s.id);
        }
    }
    for sid in module.user_drops.struct_drops.keys() {
        blocked.insert(*sid);
    }
    for eid in module.user_drops.enum_drops.keys() {
        if let Some(ed) = module.enums.get(eid.index()) {
            for v in &ed.variants {
                for p in &v.payload {
                    mark_reachable_structs(module, p, &mut blocked);
                }
            }
        }
    }
    // Protect structs transitively owned by any struct with a user drop or narrow field.
    let initial: Vec<StructId> = blocked.iter().copied().collect();
    for sid in initial {
        if let Some(def) = module.structs.get(sid.index()) {
            for f in &def.fields {
                mark_reachable_structs(module, &f.ty, &mut blocked);
            }
        }
    }
    // Protect structs referenced by any vtable concrete type, drop fn, or method signature.
    for vt in &module.vtables {
        mark_reachable_structs(module, &vt.concrete_ty, &mut blocked);
        if let Some(df) = vt.drop_fn {
            if let Some(mf) = module.functions.get(df.index()) {
                mark_reachable_structs(module, &mf.ret_ty, &mut blocked);
                for p in mf.param_locals() {
                    mark_reachable_structs(module, &p.ty, &mut blocked);
                }
            }
        }
        for mid in &vt.methods {
            if let Some(mf) = module.functions.get(mid.index()) {
                mark_reachable_structs(module, &mf.ret_ty, &mut blocked);
                for p in mf.param_locals() {
                    mark_reachable_structs(module, &p.ty, &mut blocked);
                }
            }
        }
    }
    blocked
}

fn layout_size_and_pad(module: &Module, fields: &[Type], rule: LayoutRule) -> Option<(u32, u32)> {
    let mut off = 0u32;
    let mut max_align = 1u32;
    let mut payload = 0u32;
    for ty in fields {
        let (s, a) = type_size_align(module, ty, rule)?;
        let align_pad = if a <= 1 || off.is_multiple_of(a) {
            0
        } else {
            a - (off % a)
        };
        off = off.checked_add(align_pad)?.checked_add(s)?;
        payload = payload.checked_add(s)?;
        max_align = max_align.max(a);
    }
    let tail_pad = if max_align <= 1 || off.is_multiple_of(max_align) {
        0
    } else {
        max_align - (off % max_align)
    };
    let size = off.checked_add(tail_pad)?;
    Some((size, size.saturating_sub(payload)))
}

fn struct_is_self_referential(module: &Module, target: StructId, ty: &Type, seen: &mut BTreeSet<StructId>) -> bool {
    match ty {
        Type::Struct(sid) if *sid == target => true,
        Type::Struct(sid) => {
            if !seen.insert(*sid) {
                return false;
            }
            module.structs.get(sid.index()).is_some_and(|def| {
                def.fields
                    .iter()
                    .any(|f| struct_is_self_referential(module, target, &f.ty, seen))
            })
        }
        Type::Array(inner, _) | Type::Ref { inner, .. } | Type::Slice { elem: inner, .. } => {
            struct_is_self_referential(module, target, inner, seen)
        }
        Type::Tuple(elems) => elems
            .iter()
            .any(|e| struct_is_self_referential(module, target, e, seen)),
        _ => false,
    }
}

fn remap_place_fields(
    module: &Module,
    f: &Function,
    p: &mut Place,
    old_to_new: &BTreeMap<StructId, Vec<u32>>,
    orig_field_tys: &BTreeMap<StructId, Vec<Type>>,
) {
    let mut ty = f.locals[p.local.index()].ty.clone();
    let mut downcast: Option<u32> = None;
    for proj in &mut p.projections {
        match proj {
            Projection::Deref => {
                if let Type::Ref { inner, .. } = ty {
                    ty = *inner;
                } else {
                    return;
                }
                downcast = None;
            }
            Projection::Downcast(v) => {
                downcast = Some(*v);
            }
            Projection::Index(_) => {
                ty = match ty {
                    Type::Array(inner, _) | Type::Slice { elem: inner, .. } => *inner,
                    Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => Type::F32,
                    _ => return,
                };
                downcast = None;
            }
            Projection::Field(idx) => {
                let i = *idx as usize;
                match ty {
                    Type::Struct(sid) => {
                        let next_ty = orig_field_tys
                            .get(&sid)
                            .and_then(|tys| tys.get(i))
                            .or_else(|| {
                                module
                                    .structs
                                    .get(sid.index())
                                    .and_then(|def| def.fields.get(i).map(|fd| &fd.ty))
                            })
                            .cloned();
                        if let Some(perm) = old_to_new.get(&sid) {
                            if let Some(&new_idx) = perm.get(i) {
                                *idx = new_idx;
                            }
                        }
                        let Some(nt) = next_ty else { return };
                        ty = nt;
                        downcast = None;
                    }
                    Type::Tuple(elems) => {
                        let Some(nt) = elems.get(i).cloned() else { return };
                        ty = nt;
                        downcast = None;
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 => {
                        ty = Type::F32;
                        downcast = None;
                    }
                    Type::Enum(eid) => {
                        let Some(vi) = downcast else { return };
                        let Some(nt) = module
                            .enums
                            .get(eid.index())
                            .and_then(|e| e.variants.get(vi as usize))
                            .and_then(|v| v.payload.get(i))
                            .cloned()
                        else {
                            return;
                        };
                        ty = nt;
                        downcast = None;
                    }
                    _ => return,
                }
            }
        }
    }
}

fn remap_operand_fields(
    module: &Module,
    f: &Function,
    op: &mut Operand,
    old_to_new: &BTreeMap<StructId, Vec<u32>>,
    orig_field_tys: &BTreeMap<StructId, Vec<Type>>,
) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => {
            remap_place_fields(module, f, p, old_to_new, orig_field_tys);
        }
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

pub fn run(module: &mut Module) -> PrivateLayoutStats {
    let blocked = external_structs(module);
    let mut old_to_new: BTreeMap<StructId, Vec<u32>> = BTreeMap::new();
    let mut new_to_old: BTreeMap<StructId, Vec<usize>> = BTreeMap::new();
    let mut orig_field_tys: BTreeMap<StructId, Vec<Type>> = BTreeMap::new();
    let mut stats = PrivateLayoutStats::default();

    for idx in 0..module.structs.len() {
        let sid = module.structs[idx].id;
        if blocked.contains(&sid) || module.structs[idx].fields.len() <= 1 {
            continue;
        }
        let mut seen = BTreeSet::new();
        if module.structs[idx]
            .fields
            .iter()
            .any(|f| struct_is_self_referential(module, sid, &f.ty, &mut seen))
        {
            continue;
        }
        let field_tys: Vec<Type> = module.structs[idx].fields.iter().map(|f| f.ty.clone()).collect();
        let (Some((sz64_before, pad64_before)), Some((sz32_before, pad32_before))) = (
            layout_size_and_pad(module, &field_tys, LayoutRule::Abi),
            layout_size_and_pad(module, &field_tys, LayoutRule::Wasm32Abi),
        ) else {
            continue;
        };

        let mut order: Vec<usize> = (0..field_tys.len()).collect();
        let mut keys: Vec<(u32, u32, usize)> = Vec::with_capacity(field_tys.len());
        let mut ok = true;
        for (i, ty) in field_tys.iter().enumerate() {
            let Some((s, a)) = type_size_align(module, ty, LayoutRule::Abi) else {
                ok = false;
                break;
            };
            keys.push((a, s, i));
        }
        if !ok {
            continue;
        }
        order.sort_by(|&ia, &ib| {
            let (aa, sa, _) = keys[ia];
            let (ab, sb, _) = keys[ib];
            ab.cmp(&aa).then_with(|| sb.cmp(&sa)).then_with(|| ia.cmp(&ib))
        });
        if order.iter().enumerate().all(|(new_i, &old_i)| new_i == old_i) {
            continue;
        }
        let reordered_tys: Vec<Type> = order.iter().map(|&old_i| field_tys[old_i].clone()).collect();
        let (Some((sz64_after, pad64_after)), Some((sz32_after, pad32_after))) = (
            layout_size_and_pad(module, &reordered_tys, LayoutRule::Abi),
            layout_size_and_pad(module, &reordered_tys, LayoutRule::Wasm32Abi),
        ) else {
            continue;
        };
        let improved_64 =
            sz64_after < sz64_before || (sz64_after == sz64_before && pad64_after < pad64_before);
        let regressed_32 =
            sz32_after > sz32_before || (sz32_after == sz32_before && pad32_after > pad32_before);
        if !improved_64 || regressed_32 {
            continue;
        }
        let mut inv = vec![0u32; order.len()];
        for (new_i, &old_i) in order.iter().enumerate() {
            inv[old_i] = new_i as u32;
        }
        orig_field_tys.insert(sid, field_tys);
        old_to_new.insert(sid, inv);
        new_to_old.insert(sid, order);
        stats.structs_reordered += 1;
        stats.bytes_saved += sz64_before.saturating_sub(sz64_after) as usize;
    }

    if old_to_new.is_empty() {
        return stats;
    }

    // Apply permutations to struct defs, then rewrite every Projection::Field and Aggregate.
    for (sid, order) in &new_to_old {
        let orig = module.structs[sid.index()].fields.clone();
        module.structs[sid.index()].fields = order.iter().map(|&old_i| orig[old_i].clone()).collect();
    }

    let snapshot = module.clone();
    for fi in 0..module.functions.len() {
        let fref = &snapshot.functions[fi];
        for bi in 0..module.functions[fi].blocks.len() {
            for stmt in &mut module.functions[fi].blocks[bi].stmts {
                match stmt {
                    Statement::Assign { place, rvalue, .. } => {
                        remap_place_fields(&snapshot, fref, place, &old_to_new, &orig_field_tys);
                        match rvalue {
                            Rvalue::Use(op)
                            | Rvalue::UnaryOp { operand: op, .. }
                            | Rvalue::Cast { operand: op, .. }
                            | Rvalue::HandleParts(op) => {
                                remap_operand_fields(&snapshot, fref, op, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::BinaryOp { lhs, rhs, .. } => {
                                remap_operand_fields(&snapshot, fref, lhs, &old_to_new, &orig_field_tys);
                                remap_operand_fields(&snapshot, fref, rhs, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::Aggregate { kind, operands } => {
                                for op in operands.iter_mut() {
                                    remap_operand_fields(&snapshot, fref, op, &old_to_new, &orig_field_tys);
                                }
                                if let AggregateKind::Struct(sid) = kind {
                                    if let Some(order) = new_to_old.get(sid) {
                                        if operands.len() == order.len() {
                                            let orig = operands.clone();
                                            *operands = order.iter().map(|&oi| orig[oi].clone()).collect();
                                        }
                                    }
                                }
                            }
                            Rvalue::Borrow { place: p, .. }
                            | Rvalue::Subslice { place: p, .. }
                            | Rvalue::EnumTag(p)
                            | Rvalue::Len(p)
                            | Rvalue::TableLen { table: p }
                            | Rvalue::BufferView { table: p, .. }
                            | Rvalue::FreezeBuffer { table: p }
                            | Rvalue::ColumnsLen { columns: p }
                            | Rvalue::ColumnsCap { columns: p }
                            | Rvalue::ColumnsProject { columns: p, .. }
                            | Rvalue::ColumnsViewLen { view: p }
                            | Rvalue::ColumnsViewField { view: p, .. }
                            | Rvalue::TableIntoColumns { table: p }
                            | Rvalue::ColumnsIntoTable { columns: p, .. } => {
                                remap_place_fields(&snapshot, fref, p, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::SliceOffset { base, sub } => {
                                remap_place_fields(&snapshot, fref, base, &old_to_new, &orig_field_tys);
                                remap_place_fields(&snapshot, fref, sub, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::TableContains { table, handle }
                            | Rvalue::TableGet { table, handle }
                            | Rvalue::TableGetMut { table, handle } => {
                                remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                                remap_operand_fields(&snapshot, fref, handle, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::TableHandleAt { table, dense_index }
                            | Rvalue::TableGetAt { table, dense_index } => {
                                remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                                remap_operand_fields(&snapshot, fref, dense_index, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::TableInsert { table, value } => {
                                remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                                remap_operand_fields(&snapshot, fref, value, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::TableTryInsert { table, value, .. } => {
                                remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                                remap_operand_fields(&snapshot, fref, value, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::ColumnsGetAt { columns, index } => {
                                remap_place_fields(&snapshot, fref, columns, &old_to_new, &orig_field_tys);
                                remap_operand_fields(&snapshot, fref, index, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::ColumnsTryPush { columns, value, .. } => {
                                remap_place_fields(&snapshot, fref, columns, &old_to_new, &orig_field_tys);
                                remap_operand_fields(&snapshot, fref, value, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::Alloc { count, .. }
                            | Rvalue::TableNew { capacity: count, .. }
                            | Rvalue::ColumnsNew { capacity: count, .. } => {
                                remap_operand_fields(&snapshot, fref, count, &old_to_new, &orig_field_tys);
                            }
                            Rvalue::ReadGlobal(_) | Rvalue::StaticBytes(_) => {}
                        }
                    }
                    Statement::Swap { a, b, .. } => {
                        remap_place_fields(&snapshot, fref, a, &old_to_new, &orig_field_tys);
                        remap_place_fields(&snapshot, fref, b, &old_to_new, &orig_field_tys);
                    }
                    Statement::Drop { place, .. } => {
                        remap_place_fields(&snapshot, fref, place, &old_to_new, &orig_field_tys);
                    }
                    Statement::Print { value: Some(op), .. } => {
                        remap_operand_fields(&snapshot, fref, op, &old_to_new, &orig_field_tys);
                    }
                    Statement::Print { value: None, .. } => {}
                    Statement::WriteGlobal { value: op, .. }
                    | Statement::Assert { cond: op, .. } => {
                        remap_operand_fields(&snapshot, fref, op, &old_to_new, &orig_field_tys);
                    }
                    Statement::CapabilityCall { args, dst, .. } => {
                        for op in args.iter_mut() {
                            remap_operand_fields(&snapshot, fref, op, &old_to_new, &orig_field_tys);
                        }
                        if let Some(d) = dst {
                            remap_place_fields(&snapshot, fref, d, &old_to_new, &orig_field_tys);
                        }
                    }
                    Statement::TableSet { table, handle, value, .. } => {
                        remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, handle, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, value, &old_to_new, &orig_field_tys);
                    }
                    Statement::TableSetAt { table, dense_index, value, .. } => {
                        remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, dense_index, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, value, &old_to_new, &orig_field_tys);
                    }
                    Statement::TableTake { table, handle, dst, .. } => {
                        remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, handle, &old_to_new, &orig_field_tys);
                        remap_place_fields(&snapshot, fref, dst, &old_to_new, &orig_field_tys);
                    }
                    Statement::TableRemove { table, handle, dst, .. }
                    | Statement::TableSwapRemove { table, handle, dst, .. } => {
                        remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, handle, &old_to_new, &orig_field_tys);
                        if let Some(d) = dst {
                            remap_place_fields(&snapshot, fref, d, &old_to_new, &orig_field_tys);
                        }
                    }
                    Statement::ColumnsPush { columns, value, .. } => {
                        remap_place_fields(&snapshot, fref, columns, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, value, &old_to_new, &orig_field_tys);
                    }
                    Statement::ColumnsSetAt { columns, index, value, .. } => {
                        remap_place_fields(&snapshot, fref, columns, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, index, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, value, &old_to_new, &orig_field_tys);
                    }
                    Statement::ColumnsPop { columns, dst, .. } => {
                        remap_place_fields(&snapshot, fref, columns, &old_to_new, &orig_field_tys);
                        if let Some(d) = dst {
                            remap_place_fields(&snapshot, fref, d, &old_to_new, &orig_field_tys);
                        }
                    }
                    Statement::ColumnsRemove { columns, index, dst, .. }
                    | Statement::ColumnsSwapRemove { columns, index, dst, .. } => {
                        remap_place_fields(&snapshot, fref, columns, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, index, &old_to_new, &orig_field_tys);
                        if let Some(d) = dst {
                            remap_place_fields(&snapshot, fref, d, &old_to_new, &orig_field_tys);
                        }
                    }
                    Statement::TableReserve { table, additional, .. } => {
                        remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, additional, &old_to_new, &orig_field_tys);
                    }
                    Statement::ColumnsReserve { columns, additional, .. } => {
                        remap_place_fields(&snapshot, fref, columns, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, additional, &old_to_new, &orig_field_tys);
                    }
                    Statement::ColumnsClear { columns, .. } => {
                        remap_place_fields(&snapshot, fref, columns, &old_to_new, &orig_field_tys);
                    }
                    Statement::TableRetainMut { table, extra_args, .. }
                    | Statement::TableForEachPairMut { table, extra_args, .. } => {
                        remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                        for op in extra_args.iter_mut() {
                            remap_operand_fields(&snapshot, fref, op, &old_to_new, &orig_field_tys);
                        }
                    }
                    Statement::TablePairMut { table, handle_a, handle_b, extra_args, .. } => {
                        remap_place_fields(&snapshot, fref, table, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, handle_a, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, handle_b, &old_to_new, &orig_field_tys);
                        for op in extra_args.iter_mut() {
                            remap_operand_fields(&snapshot, fref, op, &old_to_new, &orig_field_tys);
                        }
                    }
                    Statement::ColumnsRetainMut { columns, extra_args, .. } => {
                        remap_place_fields(&snapshot, fref, columns, &old_to_new, &orig_field_tys);
                        for op in extra_args.iter_mut() {
                            remap_operand_fields(&snapshot, fref, op, &old_to_new, &orig_field_tys);
                        }
                    }
                    Statement::ColumnsWithAt { columns, index, extra_args, dst, .. } => {
                        remap_place_fields(&snapshot, fref, columns, &old_to_new, &orig_field_tys);
                        remap_operand_fields(&snapshot, fref, index, &old_to_new, &orig_field_tys);
                        for op in extra_args.iter_mut() {
                            remap_operand_fields(&snapshot, fref, op, &old_to_new, &orig_field_tys);
                        }
                        if let Some(d) = dst {
                            remap_place_fields(&snapshot, fref, d, &old_to_new, &orig_field_tys);
                        }
                    }
                    Statement::StorageLive { .. }
                    | Statement::StorageDead { .. }
                    | Statement::Nop { .. } => {}
                }
            }
            match &mut module.functions[fi].blocks[bi].terminator {
                Terminator::Call { callee, args, dst, .. } => {
                    remap_operand_fields(&snapshot, fref, callee, &old_to_new, &orig_field_tys);
                    for op in args.iter_mut() {
                        remap_operand_fields(&snapshot, fref, op, &old_to_new, &orig_field_tys);
                    }
                    if let Some(d) = dst {
                        remap_place_fields(&snapshot, fref, d, &old_to_new, &orig_field_tys);
                    }
                }
                Terminator::Branch { cond, .. } => {
                    remap_operand_fields(&snapshot, fref, cond, &old_to_new, &orig_field_tys);
                }
                Terminator::SwitchInt { discr, .. } => {
                    remap_operand_fields(&snapshot, fref, discr, &old_to_new, &orig_field_tys);
                }
                Terminator::Return { value, .. } => {
                    remap_operand_fields(&snapshot, fref, value, &old_to_new, &orig_field_tys);
                }
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
    }
    stats
}
