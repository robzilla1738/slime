//! Independent B03 translation validation for private struct field permutations.
//!
//! Shares zero helper code with `crate::passes::proved_opt::private_layout`.
//! Independently verifies that every reordered struct is unobservable outside the
//! module and forms an exact `(name, ty, default_value)` field bijection, then
//! restores `before`'s field order in a cloned `after` module and verifies every
//! function pair through [`super::check_function_equivalence`].

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    AggregateKind, Function, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
};
use crate::opt::PassId;
use crate::types::{StructId, Type};

use super::{
    check_function_equivalence, EquivStatus, FunctionEquivReport, MismatchKind, PassVerifyReport,
    VerifyConfig,
};

fn mismatch(name: String, kind: MismatchKind, detail: String) -> FunctionEquivReport {
    FunctionEquivReport {
        name,
        changed: true,
        status: EquivStatus::Mismatch {
            kind,
            detail,
            witness: None,
            before_outcome: None,
            after_outcome: None,
        },
    }
}

fn collect_exposed_structs(module: &Module) -> BTreeSet<StructId> {
    let mut blocked = BTreeSet::new();
    let mut pending = Vec::new();
    let entries: BTreeSet<_> = module.entry_points.iter().copied().collect();

    for f in &module.functions {
        if f.is_pub
            || f.name == "main"
            || entries.contains(&f.id)
            || f.extern_c.is_some()
            || f.gpu_stage.is_some()
            || f.intrinsic.is_some()
        {
            pending.push(&f.ret_ty);
            for p in f.param_locals() {
                pending.push(&p.ty);
            }
        }
        for l in &f.locals {
            if matches!(l.ty, Type::Func(_)) {
                pending.push(&l.ty);
            }
        }
    }
    for ext in &module.extern_fns {
        pending.push(&ext.ret);
        pending.extend(&ext.params);
    }
    for g in &module.globals {
        pending.push(&g.ty);
    }
    for tt in &module.table_types {
        pending.push(&tt.elem_ty);
    }
    pending.extend(&module.adapted_slice_elements);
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
                pending.extend(&v.payload);
            }
        }
    }
    for sid in &blocked {
        if let Some(def) = module.structs.get(sid.index()) {
            pending.extend(def.fields.iter().map(|f| &f.ty));
        }
    }
    for vt in &module.vtables {
        pending.push(&vt.concrete_ty);
        for mid in vt.drop_fn.into_iter().chain(vt.methods.iter().copied()) {
            if let Some(mf) = module.functions.get(mid.index()) {
                pending.push(&mf.ret_ty);
                for p in mf.param_locals() {
                    pending.push(&p.ty);
                }
            }
        }
    }

    let mut seen_enums = BTreeSet::new();
    let mut seen_sigs = BTreeSet::new();
    let mut seen_tables = BTreeSet::new();
    while let Some(ty) = pending.pop() {
        match ty {
            Type::Struct(sid) if blocked.insert(*sid) => {
                if let Some(def) = module.structs.get(sid.index()) {
                    pending.extend(def.fields.iter().map(|f| &f.ty));
                }
            }
            Type::Enum(eid) if seen_enums.insert(*eid) => {
                if let Some(def) = module.enums.get(eid.index()) {
                    for v in &def.variants {
                        pending.extend(&v.payload);
                    }
                }
            }
            Type::Array(inner, _)
            | Type::Ref { inner, .. }
            | Type::Slice { elem: inner, .. } => pending.push(inner),
            Type::Tuple(elems) => pending.extend(elems),
            Type::Func(fid) if seen_sigs.insert(*fid) => {
                if let Some(sig) = module.func_sigs.get(fid.index()) {
                    pending.extend(&sig.params);
                    pending.push(&sig.ret);
                }
            }
            Type::Table(tid) | Type::Columns(tid) | Type::ColumnsView { elem_type: tid, .. }
                if seen_tables.insert(*tid) =>
            {
                if let Some(tt) = module.table_types.get(tid.index()) {
                    pending.push(&tt.elem_ty);
                }
            }
            _ => {}
        }
    }
    blocked
}

fn is_self_referential(module: &Module, target: StructId, ty: &Type, seen: &mut BTreeSet<StructId>) -> bool {
    match ty {
        Type::Struct(sid) if *sid == target => true,
        Type::Struct(sid) => {
            if !seen.insert(*sid) {
                return false;
            }
            module.structs.get(sid.index()).is_some_and(|def| {
                def.fields
                    .iter()
                    .any(|f| is_self_referential(module, target, &f.ty, seen))
            })
        }
        Type::Array(inner, _) | Type::Ref { inner, .. } | Type::Slice { elem: inner, .. } => {
            is_self_referential(module, target, inner, seen)
        }
        Type::Tuple(elems) => elems
            .iter()
            .any(|e| is_self_referential(module, target, e, seen)),
        _ => false,
    }
}

fn unmap_place(
    after_snap: &Module,
    f: &Function,
    p: &mut Place,
    after_to_before: &BTreeMap<StructId, Vec<u32>>,
) {
    let mut ty = f.locals[p.local.index()].ty.clone();
    let mut downcast: Option<u32> = None;
    for proj in &mut p.projections {
        match proj {
            Projection::Deref => {
                let Type::Ref { inner, .. } = ty else { return };
                ty = *inner;
                downcast = None;
            }
            Projection::Downcast(v) => downcast = Some(*v),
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
                        let next_ty = after_snap
                            .structs
                            .get(sid.index())
                            .and_then(|def| def.fields.get(i).map(|fd| fd.ty.clone()));
                        if let Some(inv) = after_to_before.get(&sid) {
                            if let Some(&orig_idx) = inv.get(i) {
                                *idx = orig_idx;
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
                        let Some(nt) = after_snap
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

fn unmap_op(
    after_snap: &Module,
    f: &Function,
    op: &mut Operand,
    after_to_before: &BTreeMap<StructId, Vec<u32>>,
) {
    if let Operand::Copy(p) | Operand::Move(p) = op {
        unmap_place(after_snap, f, p, after_to_before);
    }
}

/// Independently verifies that `after` is semantically equivalent to `before`
/// under a strictly private struct field permutation.
pub fn verify_private_layout_equivalence(
    before: &Module,
    after: &Module,
    cfg: &VerifyConfig,
) -> PassVerifyReport {
    let pass = PassId::FixedSizeAlloc;
    if before.structs.len() != after.structs.len() {
        return PassVerifyReport {
            pass,
            functions: vec![mismatch(
                "<module>".into(),
                MismatchKind::SignatureOrEffect,
                format!(
                    "struct count changed ({} -> {})",
                    before.structs.len(),
                    after.structs.len()
                ),
            )],
        };
    }

    let mut exposed = collect_exposed_structs(before);
    exposed.extend(collect_exposed_structs(after));

    // Map each changed StructId: `after_idx -> before_idx` and `before_idx -> after_idx`.
    let mut after_to_before: BTreeMap<StructId, Vec<u32>> = BTreeMap::new();
    let mut before_to_after: BTreeMap<StructId, Vec<usize>> = BTreeMap::new();
    let mut seen_seen = BTreeSet::new();
    for (bs, as_) in before.structs.iter().zip(&after.structs) {
        if bs.id != as_.id || bs.name != as_.name || bs.is_copy != as_.is_copy || bs.is_world != as_.is_world {
            return PassVerifyReport {
                pass,
                functions: vec![mismatch(
                    bs.name.clone(),
                    MismatchKind::SignatureOrEffect,
                    format!("struct metadata changed for `{}`", bs.name),
                )],
            };
        }
        if bs.fields == as_.fields {
            continue;
        }
        if exposed.contains(&bs.id) {
            return PassVerifyReport {
                pass,
                functions: vec![mismatch(
                    bs.name.clone(),
                    MismatchKind::SignatureOrEffect,
                    format!("exposed/protected struct `{}` was reordered", bs.name),
                )],
            };
        }
        seen_seen.clear();
        if bs
            .fields
            .iter()
            .any(|f| is_self_referential(before, bs.id, &f.ty, &mut seen_seen))
        {
            return PassVerifyReport {
                pass,
                functions: vec![mismatch(
                    bs.name.clone(),
                    MismatchKind::SignatureOrEffect,
                    format!("self-referential struct `{}` was reordered", bs.name),
                )],
            };
        }
        if bs.fields.len() != as_.fields.len() {
            return PassVerifyReport {
                pass,
                functions: vec![mismatch(
                    bs.name.clone(),
                    MismatchKind::SignatureOrEffect,
                    format!("struct `{}` field count changed", bs.name),
                )],
            };
        }
        let mut by_name = BTreeMap::new();
        for (bi, bf) in bs.fields.iter().enumerate() {
            if by_name.insert(bf.name.as_str(), (bi, bf)).is_some() {
                return PassVerifyReport {
                    pass,
                    functions: vec![mismatch(
                        bs.name.clone(),
                        MismatchKind::SignatureOrEffect,
                        format!("struct `{}` has duplicate field name `{}`", bs.name, bf.name),
                    )],
                };
            }
        }
        let mut a2b = Vec::with_capacity(as_.fields.len());
        let mut b2a = vec![usize::MAX; bs.fields.len()];
        for (ai, af) in as_.fields.iter().enumerate() {
            let Some(&(bi, bf)) = by_name.get(af.name.as_str()) else {
                return PassVerifyReport {
                    pass,
                    functions: vec![mismatch(
                        bs.name.clone(),
                        MismatchKind::SignatureOrEffect,
                        format!("struct `{}` introduced unknown field `{}`", bs.name, af.name),
                    )],
                };
            };
            if af.ty != bf.ty || af.default_value != bf.default_value {
                return PassVerifyReport {
                    pass,
                    functions: vec![mismatch(
                        bs.name.clone(),
                        MismatchKind::SignatureOrEffect,
                        format!("struct `{}` field `{}` type/default changed", bs.name, af.name),
                    )],
                };
            }
            if b2a[bi] != usize::MAX {
                return PassVerifyReport {
                    pass,
                    functions: vec![mismatch(
                        bs.name.clone(),
                        MismatchKind::SignatureOrEffect,
                        format!("struct `{}` permutation is not bijective", bs.name),
                    )],
                };
            }
            b2a[bi] = ai;
            a2b.push(bi as u32);
        }
        after_to_before.insert(bs.id, a2b);
        before_to_after.insert(bs.id, b2a);
    }

    // Independently invert the field permutation back into `before`'s field order.
    let mut canon = after.clone();
    let snap = after.clone();
    for sid in after_to_before.keys() {
        canon.structs[sid.index()].fields = before.structs[sid.index()].fields.clone();
    }
    for fi in 0..canon.functions.len() {
        let fref = &snap.functions[fi];
        for bi in 0..canon.functions[fi].blocks.len() {
            for stmt in &mut canon.functions[fi].blocks[bi].stmts {
                match stmt {
                    Statement::Assign { place, rvalue, .. } => {
                        unmap_place(&snap, fref, place, &after_to_before);
                        match rvalue {
                            Rvalue::Use(op)
                            | Rvalue::UnaryOp { operand: op, .. }
                            | Rvalue::Cast { operand: op, .. }
                            | Rvalue::HandleParts(op) => unmap_op(&snap, fref, op, &after_to_before),
                            Rvalue::BinaryOp { lhs, rhs, .. } => {
                                unmap_op(&snap, fref, lhs, &after_to_before);
                                unmap_op(&snap, fref, rhs, &after_to_before);
                            }
                            Rvalue::Aggregate { kind, operands } => {
                                for op in operands.iter_mut() {
                                    unmap_op(&snap, fref, op, &after_to_before);
                                }
                                if let AggregateKind::Struct(sid) = kind {
                                    if let Some(b2a) = before_to_after.get(sid) {
                                        if operands.len() == b2a.len() {
                                            let orig = operands.clone();
                                            *operands = b2a.iter().map(|&ai| orig[ai].clone()).collect();
                                        }
                                    }
                                }
                            }
                            Rvalue::Borrow { place: p, .. }
                            | Rvalue::Subslice { place: p, .. }
                            | Rvalue::EnumTag(p)
                            | Rvalue::Len(p)
                            | Rvalue::TableLen { table: p }
                            | Rvalue::BufferCapacity { table: p }
                            | Rvalue::TableMetric { table: p, .. }
                            | Rvalue::BufferView { table: p, .. }
                            | Rvalue::FreezeBuffer { table: p }
                            | Rvalue::ColumnsLen { columns: p }
                            | Rvalue::ColumnsCap { columns: p }
                            | Rvalue::ColumnsProject { columns: p, .. }
                            | Rvalue::ColumnsViewLen { view: p }
                            | Rvalue::ColumnsViewField { view: p, .. }
                            | Rvalue::TableIntoColumns { table: p }
                            | Rvalue::ColumnsIntoTable { columns: p, .. } => {
                                unmap_place(&snap, fref, p, &after_to_before);
                            }
                            Rvalue::SliceOffset { base, sub } => {
                                unmap_place(&snap, fref, base, &after_to_before);
                                unmap_place(&snap, fref, sub, &after_to_before);
                            }
                            Rvalue::TableContains { table, handle }
                            | Rvalue::TableGet { table, handle }
                            | Rvalue::TableGetMut { table, handle } => {
                                unmap_place(&snap, fref, table, &after_to_before);
                                unmap_op(&snap, fref, handle, &after_to_before);
                            }
                            Rvalue::TableHandleAt { table, dense_index }
                            | Rvalue::TableGetAt { table, dense_index } => {
                                unmap_place(&snap, fref, table, &after_to_before);
                                unmap_op(&snap, fref, dense_index, &after_to_before);
                            }
                            Rvalue::TableInsert { table, value }
                            | Rvalue::TableTryInsert { table, value, .. } => {
                                unmap_place(&snap, fref, table, &after_to_before);
                                unmap_op(&snap, fref, value, &after_to_before);
                            }
                            Rvalue::ColumnsGetAt { columns, index } => {
                                unmap_place(&snap, fref, columns, &after_to_before);
                                unmap_op(&snap, fref, index, &after_to_before);
                            }
                            Rvalue::ColumnsTryPush { columns, value, .. } => {
                                unmap_place(&snap, fref, columns, &after_to_before);
                                unmap_op(&snap, fref, value, &after_to_before);
                            }
                            Rvalue::Alloc { count, .. }
                            | Rvalue::TableNew { capacity: count, .. }
                            | Rvalue::ColumnsNew { capacity: count, .. } => {
                                unmap_op(&snap, fref, count, &after_to_before);
                            }
                            Rvalue::ReadGlobal(_) | Rvalue::StaticBytes(_) => {}
                        }
                    }
                    Statement::Swap { a, b, .. } => {
                        unmap_place(&snap, fref, a, &after_to_before);
                        unmap_place(&snap, fref, b, &after_to_before);
                    }
                    Statement::Drop { place, .. } => {
                        unmap_place(&snap, fref, place, &after_to_before);
                    }
                    Statement::Print { value: Some(op), .. }
                    | Statement::WriteGlobal { value: op, .. }
                    | Statement::Assert { cond: op, .. } => {
                        unmap_op(&snap, fref, op, &after_to_before);
                    }
                    Statement::CapabilityCall { args, dst, .. } => {
                        for op in args.iter_mut() {
                            unmap_op(&snap, fref, op, &after_to_before);
                        }
                        if let Some(d) = dst {
                            unmap_place(&snap, fref, d, &after_to_before);
                        }
                    }
                    Statement::TableSet { table, handle, value, .. } => {
                        unmap_place(&snap, fref, table, &after_to_before);
                        unmap_op(&snap, fref, handle, &after_to_before);
                        unmap_op(&snap, fref, value, &after_to_before);
                    }
                    Statement::TableSetAt { table, dense_index, value, .. } => {
                        unmap_place(&snap, fref, table, &after_to_before);
                        unmap_op(&snap, fref, dense_index, &after_to_before);
                        unmap_op(&snap, fref, value, &after_to_before);
                    }
                    Statement::TableTake { table, handle, dst, .. } => {
                        unmap_place(&snap, fref, table, &after_to_before);
                        unmap_op(&snap, fref, handle, &after_to_before);
                        unmap_place(&snap, fref, dst, &after_to_before);
                    }
                    Statement::TableRemove { table, handle, dst, .. }
                    | Statement::TableSwapRemove { table, handle, dst, .. } => {
                        unmap_place(&snap, fref, table, &after_to_before);
                        unmap_op(&snap, fref, handle, &after_to_before);
                        if let Some(d) = dst {
                            unmap_place(&snap, fref, d, &after_to_before);
                        }
                    }
                    Statement::ColumnsPush { columns, value, .. } => {
                        unmap_place(&snap, fref, columns, &after_to_before);
                        unmap_op(&snap, fref, value, &after_to_before);
                    }
                    Statement::ColumnsSetAt { columns, index, value, .. } => {
                        unmap_place(&snap, fref, columns, &after_to_before);
                        unmap_op(&snap, fref, index, &after_to_before);
                        unmap_op(&snap, fref, value, &after_to_before);
                    }
                    Statement::ColumnsPop { columns, dst, .. } => {
                        unmap_place(&snap, fref, columns, &after_to_before);
                        if let Some(d) = dst {
                            unmap_place(&snap, fref, d, &after_to_before);
                        }
                    }
                    Statement::ColumnsRemove { columns, index, dst, .. }
                    | Statement::ColumnsSwapRemove { columns, index, dst, .. } => {
                        unmap_place(&snap, fref, columns, &after_to_before);
                        unmap_op(&snap, fref, index, &after_to_before);
                        if let Some(d) = dst {
                            unmap_place(&snap, fref, d, &after_to_before);
                        }
                    }
                    Statement::TableReserve { table, additional, .. } => {
                        unmap_place(&snap, fref, table, &after_to_before);
                        unmap_op(&snap, fref, additional, &after_to_before);
                    }
                    Statement::ColumnsReserve { columns, additional, .. } => {
                        unmap_place(&snap, fref, columns, &after_to_before);
                        unmap_op(&snap, fref, additional, &after_to_before);
                    }
                    Statement::ColumnsClear { columns, .. } => {
                        unmap_place(&snap, fref, columns, &after_to_before);
                    }
                    Statement::TableRetainMut { table, extra_args, .. }
                    | Statement::TableForEachPairMut { table, extra_args, .. } => {
                        unmap_place(&snap, fref, table, &after_to_before);
                        for op in extra_args.iter_mut() {
                            unmap_op(&snap, fref, op, &after_to_before);
                        }
                    }
                    Statement::TablePairMut { table, handle_a, handle_b, extra_args, .. } => {
                        unmap_place(&snap, fref, table, &after_to_before);
                        unmap_op(&snap, fref, handle_a, &after_to_before);
                        unmap_op(&snap, fref, handle_b, &after_to_before);
                        for op in extra_args.iter_mut() {
                            unmap_op(&snap, fref, op, &after_to_before);
                        }
                    }
                    Statement::ColumnsRetainMut { columns, extra_args, .. } => {
                        unmap_place(&snap, fref, columns, &after_to_before);
                        for op in extra_args.iter_mut() {
                            unmap_op(&snap, fref, op, &after_to_before);
                        }
                    }
                    Statement::ColumnsWithAt { columns, index, extra_args, dst, .. } => {
                        unmap_place(&snap, fref, columns, &after_to_before);
                        unmap_op(&snap, fref, index, &after_to_before);
                        for op in extra_args.iter_mut() {
                            unmap_op(&snap, fref, op, &after_to_before);
                        }
                        if let Some(d) = dst {
                            unmap_place(&snap, fref, d, &after_to_before);
                        }
                    }
                    Statement::Print { value: None, .. }
                    | Statement::StorageLive { .. }
                    | Statement::StorageDead { .. }
                    | Statement::Nop { .. } => {}
                }
            }
            match &mut canon.functions[fi].blocks[bi].terminator {
                Terminator::Call { callee, args, dst, .. } => {
                    unmap_op(&snap, fref, callee, &after_to_before);
                    for op in args.iter_mut() {
                        unmap_op(&snap, fref, op, &after_to_before);
                    }
                    if let Some(d) = dst {
                        unmap_place(&snap, fref, d, &after_to_before);
                    }
                }
                Terminator::Branch { cond, .. } => unmap_op(&snap, fref, cond, &after_to_before),
                Terminator::SwitchInt { discr, .. } => unmap_op(&snap, fref, discr, &after_to_before),
                Terminator::Return { value, .. } => unmap_op(&snap, fref, value, &after_to_before),
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
    }

    if let Err(diags) = crate::verify::verify_module(&canon) {
        return PassVerifyReport {
            pass,
            functions: vec![mismatch(
                "<module>".into(),
                MismatchKind::MalformedMir,
                format!("canonicalized layout module failed MIR verification ({} diags)", diags.len()),
            )],
        };
    }

    let after_map: BTreeMap<&str, &Function> = canon
        .functions
        .iter()
        .map(|f| (f.name.as_str(), f))
        .collect();
    let mut reports = Vec::with_capacity(before.functions.len());
    for bf in &before.functions {
        let Some(&af) = after_map.get(bf.name.as_str()) else {
            reports.push(mismatch(
                bf.name.clone(),
                MismatchKind::SignatureOrEffect,
                "function disappeared across private_layout".into(),
            ));
            continue;
        };
        reports.push(check_function_equivalence(before, bf, &canon, af, cfg));
    }
    PassVerifyReport {
        pass,
        functions: reports,
    }
}
