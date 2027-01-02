//! Ownership-derived nonalias facts, integer/index range facts, untouched-field
//! pruning analysis, and stable-index slot validation.

use std::collections::{BTreeMap, BTreeSet};

use crate::graph::{BufferHandle, ComputeGraph};
use crate::ir::{
    BinOp, ConstValue, Function, MirIntrinsic, Module, Operand, Place, Projection, Rvalue,
    Statement, Terminator,
};
use crate::layout::{LayoutDescriptor, LayoutDiagnostic};
use crate::span::Span;
use crate::types::{BlockId, LocalId, Type};

/// Read/write usage for one field or column across a set of kernels/callbacks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FieldUsage {
    pub read: bool,
    pub written: bool,
}

/// Aggregated per-field liveness summary used to prune cold unused columns and
/// guard dirty-column writeback against lost updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldUsageSummary {
    pub fields: Vec<FieldUsage>,
    pub whole_row_escape: bool,
}

impl FieldUsageSummary {
    pub fn cold_unused_fields(&self) -> Vec<usize> {
        self.fields
            .iter()
            .enumerate()
            .filter_map(|(i, f)| (!f.read && !f.written).then_some(i))
            .collect()
    }

    pub fn dirty_fields(&self) -> Vec<bool> {
        self.fields.iter().map(|f| f.written).collect()
    }

    pub fn touched_fields(&self) -> Vec<bool> {
        self.fields.iter().map(|f| f.read || f.written).collect()
    }

    /// Reject any dirty-column mask that omits a field proven written.
    pub fn validate_dirty_plan(&self, dirty: &[bool]) -> Result<(), Vec<LayoutDiagnostic>> {
        let mut diags = Vec::new();
        if dirty.len() != self.fields.len() {
            diags.push(LayoutDiagnostic::new(
                "E_LAYOUT_LOST_UPDATE",
                format!(
                    "dirty column mask length ({}) does not match field count ({})",
                    dirty.len(),
                    self.fields.len()
                ),
                Span::synthetic(),
            ));
            return Err(diags);
        }
        for (i, (u, &is_dirty)) in self.fields.iter().zip(dirty).enumerate() {
            if u.written && !is_dirty {
                diags.push(LayoutDiagnostic::new(
                    "E_LAYOUT_LOST_UPDATE",
                    format!("dirty plan omits written field index {i}"),
                    Span::synthetic(),
                ));
            }
        }
        if diags.is_empty() {
            Ok(())
        } else {
            Err(diags)
        }
    }

    /// Reject steady upload plans that either ship cold unused fields or omit live fields.
    pub fn validate_upload_plan(
        &self,
        descriptor: &LayoutDescriptor,
        upload_mask: &[bool],
    ) -> Result<(), Vec<LayoutDiagnostic>> {
        let mut diags = Vec::new();
        if upload_mask.len() != self.fields.len() || descriptor.fields.len() != self.fields.len() {
            diags.push(LayoutDiagnostic::new(
                "E_LAYOUT_INVALID",
                format!(
                    "upload mask length ({}) mismatches fields ({}) / descriptor ({})",
                    upload_mask.len(),
                    self.fields.len(),
                    descriptor.fields.len()
                ),
                Span::synthetic(),
            ));
            return Err(diags);
        }
        for (i, ((u, df), &uploaded)) in self
            .fields
            .iter()
            .zip(&descriptor.fields)
            .zip(upload_mask)
            .enumerate()
        {
            if !u.read && !u.written && uploaded && df.size > 0 {
                diags.push(
                    LayoutDiagnostic::new(
                        "E_LAYOUT_UNUSED_UPLOAD",
                        format!("cold unused field `{}` (index {i}) scheduled for steady upload ({} B/row)", df.name, df.size),
                        Span::synthetic(),
                    )
                    .with_field(df.name.clone()),
                );
            }
            if (u.read || u.written) && !uploaded && df.size > 0 {
                diags.push(
                    LayoutDiagnostic::new(
                        "E_LAYOUT_LOST_UPDATE",
                        format!("active field `{}` (index {i}) omitted from upload/writeback plan", df.name),
                        Span::synthetic(),
                    )
                    .with_field(df.name.clone()),
                );
            }
        }
        if diags.is_empty() {
            Ok(())
        } else {
            Err(diags)
        }
    }
}

/// Analyze which fields of `elem_ty` are read or written through the first
/// parameter (`T`, `&T`, or `&mut T`) of each function in `funcs`.
/// Conservatively widens every field to `(read=true, written=true)` if the row
/// escapes, is indexed dynamically, is borrowed as a whole, or is passed to a call.
pub fn analyze_field_usage(module: &Module, elem_ty: &Type, funcs: &[&Function]) -> FieldUsageSummary {
    let col_count = module.soa_columns_for(elem_ty).len();
    let mut fields = vec![FieldUsage::default(); col_count];
    if !matches!(elem_ty, Type::Struct(_)) || col_count == 0 {
        return FieldUsageSummary {
            fields: vec![FieldUsage { read: true, written: true }; col_count],
            whole_row_escape: true,
        };
    }

    let mut whole_row_escape = false;
    let widen_all = |fields: &mut [FieldUsage], esc: &mut bool| {
        *esc = true;
        for f in fields {
            f.read = true;
            f.written = true;
        }
    };

    for func in funcs {
        let Some(row_param) = func.param_locals().first() else {
            continue;
        };
        let row_local = row_param.id;
        let is_ref = matches!(row_param.ty, Type::Ref { .. });
        let extract_field = |p: &Place| -> Option<usize> {
            if p.local != row_local {
                return None;
            }
            let fi = if is_ref {
                match p.projections.as_slice() {
                    [Projection::Deref, Projection::Field(fi), rest @ ..]
                        if !rest.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local)) =>
                    {
                        Some(*fi as usize)
                    }
                    _ => None,
                }
            } else {
                match p.projections.as_slice() {
                    [Projection::Field(fi), rest @ ..]
                        if !rest.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local)) =>
                    {
                        Some(*fi as usize)
                    }
                    _ => None,
                }
            };
            fi.filter(|&i| i < col_count)
        };
        let touch_read_op = |op: &Operand, fields: &mut [FieldUsage], esc: &mut bool| {
            let (Operand::Copy(p) | Operand::Move(p)) = op else {
                return;
            };
            if p.local == row_local {
                if let Some(fi) = extract_field(p) {
                    fields[fi].read = true;
                } else {
                    widen_all(fields, esc);
                }
            } else if p.projections.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local)) {
                widen_all(fields, esc);
            }
        };

        for bb in &func.blocks {
            for stmt in &bb.stmts {
                match stmt {
                    Statement::Assign { place, rvalue, .. } => {
                        if place.local == row_local {
                            if let Some(fi) = extract_field(place) {
                                fields[fi].written = true;
                            } else {
                                widen_all(&mut fields, &mut whole_row_escape);
                                break;
                            }
                        } else if place.projections.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local)) {
                            widen_all(&mut fields, &mut whole_row_escape);
                            break;
                        }
                        match rvalue {
                            Rvalue::Use(op) | Rvalue::UnaryOp { operand: op, .. } | Rvalue::Cast { operand: op, .. } | Rvalue::HandleParts(op) => {
                                touch_read_op(op, &mut fields, &mut whole_row_escape);
                            }
                            Rvalue::BinaryOp { lhs, rhs, .. } => {
                                touch_read_op(lhs, &mut fields, &mut whole_row_escape);
                                touch_read_op(rhs, &mut fields, &mut whole_row_escape);
                            }
                            Rvalue::Aggregate { operands, .. } => {
                                for op in operands {
                                    touch_read_op(op, &mut fields, &mut whole_row_escape);
                                }
                            }
                            Rvalue::EnumTag(p) | Rvalue::Len(p) => {
                                if p.local == row_local {
                                    if let Some(fi) = extract_field(p) {
                                        fields[fi].read = true;
                                    } else {
                                        widen_all(&mut fields, &mut whole_row_escape);
                                    }
                                }
                            }
                            Rvalue::Borrow { place: p, .. }
                            | Rvalue::Subslice { place: p, .. }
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
                                if p.local == row_local || p.projections.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local)) {
                                    widen_all(&mut fields, &mut whole_row_escape);
                                }
                            }
                            Rvalue::SliceOffset { base, sub } => {
                                if base.local == row_local || sub.local == row_local {
                                    widen_all(&mut fields, &mut whole_row_escape);
                                }
                            }
                            Rvalue::TableContains { table, handle: op }
                            | Rvalue::TableInsert { table, value: op }
                            | Rvalue::TableTryInsert { table, value: op, .. }
                            | Rvalue::TableGet { table, handle: op }
                            | Rvalue::TableGetMut { table, handle: op }
                            | Rvalue::TableGetAt { table, dense_index: op }
                            | Rvalue::TableHandleAt { table, dense_index: op }
                            | Rvalue::ColumnsTryPush { columns: table, value: op, .. }
                            | Rvalue::ColumnsGetAt { columns: table, index: op } => {
                                if table.local == row_local {
                                    widen_all(&mut fields, &mut whole_row_escape);
                                }
                                touch_read_op(op, &mut fields, &mut whole_row_escape);
                            }
                            Rvalue::TableNew { capacity: op, .. }
                            | Rvalue::ColumnsNew { capacity: op, .. }
                            | Rvalue::Alloc { count: op, .. } => {
                                touch_read_op(op, &mut fields, &mut whole_row_escape);
                            }
                            Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
                        }
                    }
                    Statement::WriteGlobal { value, .. } | Statement::Assert { cond: value, .. } => {
                        touch_read_op(value, &mut fields, &mut whole_row_escape);
                    }
                    Statement::Print { value: Some(op), .. } => {
                        touch_read_op(op, &mut fields, &mut whole_row_escape);
                    }
                    Statement::Swap { a, b, .. } => {
                        if a.local == row_local || b.local == row_local {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                    }
                    Statement::Drop { place, .. } => {
                        if place.local == row_local {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                    }
                    Statement::TableReserve { table: place, additional: op, .. }
                    | Statement::TableRemove { table: place, handle: op, .. }
                    | Statement::TableSwapRemove { table: place, handle: op, .. }
                    | Statement::TableTake { table: place, handle: op, .. }
                    | Statement::ColumnsReserve { columns: place, additional: op, .. }
                    | Statement::ColumnsPush { columns: place, value: op, .. }
                    | Statement::ColumnsRemove { columns: place, index: op, .. }
                    | Statement::ColumnsSwapRemove { columns: place, index: op, .. } => {
                        if place.local == row_local {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                        touch_read_op(op, &mut fields, &mut whole_row_escape);
                        let dst = match stmt {
                            Statement::TableRemove { dst, .. }
                            | Statement::TableSwapRemove { dst, .. }
                            | Statement::ColumnsRemove { dst, .. }
                            | Statement::ColumnsSwapRemove { dst, .. } => dst.as_ref(),
                            Statement::TableTake { dst, .. } => Some(dst),
                            _ => None,
                        };
                        if dst.is_some_and(|p| p.local == row_local) {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                    }
                    Statement::TableSet { table: place, handle: a, value: b, .. }
                    | Statement::TableSetAt { table: place, dense_index: a, value: b, .. }
                    | Statement::ColumnsSetAt { columns: place, index: a, value: b, .. } => {
                        if place.local == row_local {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                        touch_read_op(a, &mut fields, &mut whole_row_escape);
                        touch_read_op(b, &mut fields, &mut whole_row_escape);
                    }
                    Statement::ColumnsClear { columns: place, .. } => {
                        if place.local == row_local {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                    }
                    Statement::ColumnsPop { columns: place, dst, .. } => {
                        if place.local == row_local || dst.as_ref().is_some_and(|p| p.local == row_local) {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                    }
                    Statement::TableRetainMut { table: place, extra_args, .. }
                    | Statement::TableForEachPairMut { table: place, extra_args, .. }
                    | Statement::ColumnsRetainMut { columns: place, extra_args, .. } => {
                        if place.local == row_local {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                        for op in extra_args {
                            touch_read_op(op, &mut fields, &mut whole_row_escape);
                        }
                    }
                    Statement::TablePairMut { table: place, handle_a, handle_b, extra_args, .. } => {
                        if place.local == row_local {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                        touch_read_op(handle_a, &mut fields, &mut whole_row_escape);
                        touch_read_op(handle_b, &mut fields, &mut whole_row_escape);
                        for op in extra_args {
                            touch_read_op(op, &mut fields, &mut whole_row_escape);
                        }
                    }
                    Statement::ColumnsWithAt { columns: place, index, extra_args, dst, .. } => {
                        if place.local == row_local || dst.as_ref().is_some_and(|p| p.local == row_local) {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                        touch_read_op(index, &mut fields, &mut whole_row_escape);
                        for op in extra_args {
                            touch_read_op(op, &mut fields, &mut whole_row_escape);
                        }
                    }
                    Statement::CapabilityCall { args, dst, .. } => {
                        for op in args {
                            touch_read_op(op, &mut fields, &mut whole_row_escape);
                        }
                        if dst.as_ref().is_some_and(|p| p.local == row_local) {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                    }
                    Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                        if *local == row_local {
                            widen_all(&mut fields, &mut whole_row_escape);
                        }
                    }
                    Statement::Print { value: None, .. } | Statement::Nop { .. } => {}
                }
            }
            match &bb.terminator {
                Terminator::Branch { cond: op, .. }
                | Terminator::SwitchInt { discr: op, .. }
                | Terminator::Return { value: op, .. } => {
                    touch_read_op(op, &mut fields, &mut whole_row_escape);
                }
                Terminator::Call { callee, args, dst, .. } => {
                    touch_read_op(callee, &mut fields, &mut whole_row_escape);
                    for a in args {
                        touch_read_op(a, &mut fields, &mut whole_row_escape);
                    }
                    if dst.as_ref().is_some_and(|p| p.local == row_local) {
                        widen_all(&mut fields, &mut whole_row_escape);
                    }
                }
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
            if whole_row_escape {
                return FieldUsageSummary { fields, whole_row_escape: true };
            }
        }
    }

    FieldUsageSummary {
        fields,
        whole_row_escape,
    }
}

/// Kind of proven nonaliasing relation derived from Slime ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NonaliasKind {
    DistinctColumnBuffers,
    DistinctLocalMut,
    DistinctTablePairMut,
    DistinctProjectedFields,
    DisjointGraphBuffers,
}

/// Provably disjoint memory regions suitable for `noalias` / distinct TBAA metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NonaliasFact {
    pub kind: NonaliasKind,
    pub lhs: String,
    pub rhs: String,
    pub reason: String,
    pub span: Span,
}

/// Origin of a proven integer/index range fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RangeOrigin {
    Constant,
    MaskBound,
    ModuloBound,
    NarrowField,
    AssertGuard,
    BranchGuard,
    TileLane,
    StableSlotInvariant,
}

/// Proven closed inclusive integer range `[min, max]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeFact {
    pub subject: String,
    pub local: Option<LocalId>,
    pub min: i128,
    pub max: i128,
    pub origin: RangeOrigin,
    pub proves_inbounds: bool,
    pub valid_block: Option<BlockId>,
    pub span: Span,
}

/// Combined ownership-derived nonalias and range facts for one function.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutFacts {
    pub nonalias: Vec<NonaliasFact>,
    pub ranges: Vec<RangeFact>,
}

fn is_plain_leaf_col(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool
            | Type::I32
            | Type::I64
            | Type::U32
            | Type::U64
            | Type::F32
            | Type::F64
            | Type::Vec2
            | Type::Vec3
            | Type::Vec4
            | Type::Mat4
            | Type::Handle(_)
    )
}

fn callee_may_be_extern(module: &Module, fid: crate::types::FuncId) -> bool {
    let mut visited = BTreeSet::new();
    let mut stack = vec![fid];
    while let Some(cur) = stack.pop() {
        if !visited.insert(cur) {
            continue;
        }
        let Some(f) = module.functions.get(cur.index()) else {
            return true;
        };
        if f.extern_c.is_some() || matches!(f.intrinsic, Some(MirIntrinsic::ExternCall { .. })) {
            return true;
        }
        for bb in &f.blocks {
            if let Terminator::Call { callee, .. } = &bb.terminator {
                match callee {
                    Operand::FuncRef(next) => stack.push(*next),
                    _ => return true,
                }
            }
        }
    }
    false
}

fn fn_may_call_extern(module: &Module, func: &Function) -> bool {
    if func.extern_c.is_some() || matches!(func.intrinsic, Some(MirIntrinsic::ExternCall { .. })) {
        return true;
    }
    func.blocks.iter().any(|bb| match &bb.terminator {
        Terminator::Call { callee: Operand::FuncRef(fid), .. } => callee_may_be_extern(module, *fid),
        Terminator::Call { .. } => true,
        _ => false,
    })
}

fn escaped_or_aliased_locals(module: &Module, func: &Function) -> BTreeSet<LocalId> {
    let mut escaped = BTreeSet::new();
    let is_aliasable = |lid: LocalId| {
        func.locals
            .get(lid.index())
            .is_some_and(|l| matches!(l.ty, Type::Ref { .. } | Type::Columns(_) | Type::Table(_)))
    };
    for bb in &func.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => match rvalue {
                    Rvalue::Borrow { place: src, .. }
                    | Rvalue::BufferView { table: src, .. }
                    | Rvalue::FreezeBuffer { table: src } => {
                        escaped.insert(src.local);
                        if is_aliasable(place.local) {
                            escaped.insert(place.local);
                        }
                    }
                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                    | Rvalue::Cast { operand: Operand::Copy(src) | Operand::Move(src), .. }
                        if src.projections.is_empty() && (is_aliasable(src.local) || is_aliasable(place.local)) =>
                    {
                        escaped.insert(src.local);
                        escaped.insert(place.local);
                    }
                    _ => {}
                },
                Statement::CapabilityCall { args, .. } => {
                    for a in args {
                        if let Operand::Copy(p) | Operand::Move(p) = a {
                            escaped.insert(p.local);
                        }
                    }
                }
                Statement::Swap { a, b, .. } if is_aliasable(a.local) || is_aliasable(b.local) => {
                    escaped.insert(a.local);
                    escaped.insert(b.local);
                }
                _ => {}
            }
        }
        if let Terminator::Call { callee, args, .. } = &bb.terminator {
            let may_extern = match callee {
                Operand::FuncRef(fid) => callee_may_be_extern(module, *fid),
                _ => true,
            };
            if may_extern {
                for a in args {
                    if let Operand::Copy(p) | Operand::Move(p) = a {
                        escaped.insert(p.local);
                    }
                }
            }
        }
    }
    escaped
}

/// Derive strictly legal nonalias facts from ownership rules in `func`.
pub fn derive_nonalias_facts(module: &Module, func: &Function) -> Vec<NonaliasFact> {
    let mut facts = Vec::new();
    let has_extern_call = fn_may_call_extern(module, func);
    let escaped = escaped_or_aliased_locals(module, func);

    // 1. Distinct `&mut` parameters are exclusive under Slime's Law of Exclusivity.
    let mut_params: Vec<_> = func
        .param_locals()
        .iter()
        .filter(|l| matches!(l.ty, Type::Ref { mutable: true, .. }) && !escaped.contains(&l.id))
        .collect();
    if !has_extern_call {
        for i in 0..mut_params.len() {
            for j in (i + 1)..mut_params.len() {
                facts.push(NonaliasFact {
                    kind: NonaliasKind::DistinctLocalMut,
                    lhs: mut_params[i].name.clone(),
                    rhs: mut_params[j].name.clone(),
                    reason: "Law of Exclusivity guarantees distinct &mut parameters do not alias".into(),
                    span: mut_params[j].span,
                });
            }
        }
    }

    // 2. Separate compiler-owned SoA columns, projections, and checked TablePairMut pairs.
    for bb in &func.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::TablePairMut { table, handle_a, handle_b, span, .. } => {
                    facts.push(NonaliasFact {
                        kind: NonaliasKind::DistinctTablePairMut,
                        lhs: format!("{table:?}:{handle_a:?}"),
                        rhs: format!("{table:?}:{handle_b:?}"),
                        reason: "runtime AliasedPairMut check guarantees distinct dense row slots".into(),
                        span: *span,
                    });
                }
                Statement::TableForEachPairMut { table, span, .. } => {
                    facts.push(NonaliasFact {
                        kind: NonaliasKind::DistinctTablePairMut,
                        lhs: format!("{table:?}:i"),
                        rhs: format!("{table:?}:j"),
                        reason: "unordered distinct-pair loop enforces i < j".into(),
                        span: *span,
                    });
                }
                Statement::Assign {
                    rvalue: Rvalue::ColumnsProject { columns, fields, .. },
                    span,
                    ..
                } => {
                    let unique: BTreeSet<u32> = fields.iter().copied().collect();
                    if unique.len() == fields.len() && !escaped.contains(&columns.local) {
                        let list: Vec<u32> = unique.into_iter().collect();
                        for i in 0..list.len() {
                            for j in (i + 1)..list.len() {
                                facts.push(NonaliasFact {
                                    kind: NonaliasKind::DistinctProjectedFields,
                                    lhs: format!("{columns:?}.col{}", list[i]),
                                    rhs: format!("{columns:?}.col{}", list[j]),
                                    reason: "projected SoA columns occupy distinct allocations".into(),
                                    span: *span,
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // 3. Distinct plain-leaf column buffers for non-escaping `Table`/`Columns` locals.
    for local in &func.locals {
        let etid = match local.ty {
            Type::Columns(id) | Type::Table(id) => Some(id),
            _ => None,
        };
        let Some(id) = etid else { continue };
        if escaped.contains(&local.id) {
            continue;
        }
        let Some(tt) = module.table_types.get(id.index()) else { continue };
        if tt.buffer.is_some() {
            continue;
        }
        let cols = module.soa_columns_for(&tt.elem_ty);
        if cols.len() >= 2 && cols.iter().all(|(_, ty)| is_plain_leaf_col(ty)) {
            for i in 0..cols.len() {
                for j in (i + 1)..cols.len() {
                    facts.push(NonaliasFact {
                        kind: NonaliasKind::DistinctColumnBuffers,
                        lhs: format!("{}.{}", local.name, cols[i].0),
                        rhs: format!("{}.{}", local.name, cols[j].0),
                        reason: "compiler-owned plain-leaf SoA columns are separate allocations".into(),
                        span: local.span,
                    });
                }
            }
        }
    }

    facts
}

/// Derive disjoint buffer/column nonalias facts from a versioned [`ComputeGraph`].
pub fn derive_graph_nonalias_facts(graph: &ComputeGraph) -> Vec<NonaliasFact> {
    let mut facts = Vec::new();
    for node in &graph.nodes {
        for out in &node.outputs {
            for inp in &node.inputs {
                let disjoint_buf = out.buffer.id != inp.buffer.id;
                let disjoint_col = matches!((out.column, inp.column), (Some(a), Some(b)) if a != b);
                if disjoint_buf || disjoint_col {
                    let key = |h: BufferHandle, col: Option<u32>| match col {
                        Some(c) => format!("buf{}_v{}.col{c}", h.id.0, h.version.0),
                        None => format!("buf{}_v{}", h.id.0, h.version.0),
                    };
                    facts.push(NonaliasFact {
                        kind: NonaliasKind::DisjointGraphBuffers,
                        lhs: key(inp.buffer, inp.column),
                        rhs: key(out.buffer, out.column),
                        reason: "graph version/column ownership proves disjoint read and write buffers".into(),
                        span: node.span,
                    });
                }
            }
        }
    }
    facts
}

fn const_int(op: &Operand) -> Option<i128> {
    match op {
        Operand::Const(ConstValue::I32(v)) => Some(i128::from(*v)),
        Operand::Const(ConstValue::I64(v)) => Some(i128::from(*v)),
        Operand::Const(ConstValue::U32(v)) => Some(i128::from(*v)),
        Operand::Const(ConstValue::U64(v)) => Some(i128::from(*v)),
        _ => None,
    }
}

/// Derive conservative integer/index range facts from constants, masks, modulo,
/// narrow fields, and explicit `Assert`/`Branch` bounds checks in `func`.
pub fn derive_range_facts(module: &Module, func: &Function) -> Vec<RangeFact> {
    let mut facts = Vec::new();
    let mut write_counts: BTreeMap<LocalId, usize> = BTreeMap::new();
    let mut mut_borrowed: BTreeSet<LocalId> = BTreeSet::new();
    let mut pred_counts: BTreeMap<BlockId, usize> = BTreeMap::new();
    if let Some(entry) = func.blocks.get(func.entry_block.index()) {
        *pred_counts.entry(entry.id).or_insert(0) += 1;
    }
    for bb in &func.blocks {
        for succ in bb.terminator.successors() {
            *pred_counts.entry(succ).or_insert(0) += 1;
        }
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    *write_counts.entry(place.local).or_insert(0) += 1;
                    if let Rvalue::Borrow { mutable: true, place: src } = rvalue {
                        mut_borrowed.insert(src.local);
                    }
                }
                Statement::Swap { a, b, .. } => {
                    *write_counts.entry(a.local).or_insert(0) += 1;
                    *write_counts.entry(b.local).or_insert(0) += 1;
                }
                Statement::CapabilityCall { dst: Some(p), .. }
                | Statement::TableRemove { dst: Some(p), .. }
                | Statement::TableSwapRemove { dst: Some(p), .. }
                | Statement::TableTake { dst: p, .. }
                | Statement::ColumnsPop { dst: Some(p), .. }
                | Statement::ColumnsRemove { dst: Some(p), .. }
                | Statement::ColumnsSwapRemove { dst: Some(p), .. }
                | Statement::ColumnsWithAt { dst: Some(p), .. } => {
                    *write_counts.entry(p.local).or_insert(0) += 1;
                }
                _ => {}
            }
        }
        if let Terminator::Call { dst: Some(p), .. } = &bb.terminator {
            *write_counts.entry(p.local).or_insert(0) += 1;
        }
    }
    let is_immutable_ssa = |lid: LocalId| {
        write_counts.get(&lid).copied().unwrap_or(0) == 1 && !mut_borrowed.contains(&lid)
    };

    for local in &func.locals {
        if let Type::Struct(sid) = local.ty {
            if let Some(def) = module.structs.get(sid.index()) {
                for (fi, f) in def.fields.iter().enumerate() {
                    if let Some(&bits) = module.narrow_fields.get(&(sid, fi)) {
                        if (1..=63).contains(&bits) {
                            let elem_ty = match &f.ty {
                                Type::Array(inner, _) => inner.as_ref(),
                                other => other,
                            };
                            let (min, max) = if elem_ty.is_signed_int() {
                                (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
                            } else {
                                (0, (1i128 << bits) - 1)
                            };
                            facts.push(RangeFact {
                                subject: format!("{}.{}", local.name, f.name),
                                local: Some(local.id),
                                min,
                                max,
                                origin: RangeOrigin::NarrowField,
                                proves_inbounds: false,
                                valid_block: None,
                                span: f.span,
                            });
                        }
                    }
                }
            }
        }
    }

    for bb in &func.blocks {
        let mut cond_bounds: BTreeMap<LocalId, (String, LocalId, i128, bool)> = BTreeMap::new();
        let invalidate = |map: &mut BTreeMap<LocalId, (String, LocalId, i128, bool)>, lid: LocalId| {
            map.retain(|&cond, (_, target, _, _)| cond != lid && *target != lid);
        };
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, span } => {
                    if place.projections.iter().any(|pr| matches!(pr, Projection::Deref)) {
                        // Writing through any live reference may mutate any borrowed target.
                        cond_bounds.clear();
                        continue;
                    }
                    invalidate(&mut cond_bounds, place.local);
                    if let Rvalue::Borrow { mutable: true, place: src } = rvalue {
                        invalidate(&mut cond_bounds, src.local);
                    }
                    if !place.is_plain_local() {
                        continue;
                    }
                    let lid = place.local;
                    let name = func.locals.get(lid.index()).map_or_else(|| format!("l{}", lid.0), |l| l.name.clone());
                    let is_unsigned = func.locals.get(lid.index()).is_some_and(|l| l.ty.is_unsigned_int());
                    match rvalue {
                        Rvalue::Use(op) if is_immutable_ssa(lid) => {
                            if let Some(v) = const_int(op) {
                                facts.push(RangeFact {
                                    subject: name,
                                    local: Some(lid),
                                    min: v,
                                    max: v,
                                    origin: RangeOrigin::Constant,
                                    proves_inbounds: false,
                                    valid_block: None,
                                    span: *span,
                                });
                            }
                        }
                        Rvalue::BinaryOp { op: BinOp::BitAnd, lhs, rhs } if is_unsigned && is_immutable_ssa(lid) => {
                            if let Some(mask) = const_int(rhs).or_else(|| const_int(lhs)).filter(|&m| m >= 0) {
                                facts.push(RangeFact {
                                    subject: name,
                                    local: Some(lid),
                                    min: 0,
                                    max: mask,
                                    origin: RangeOrigin::MaskBound,
                                    proves_inbounds: false,
                                    valid_block: None,
                                    span: *span,
                                });
                            }
                        }
                        Rvalue::BinaryOp { op: BinOp::CheckedRem, rhs, .. } if is_unsigned && is_immutable_ssa(lid) => {
                            if let Some(d) = const_int(rhs).filter(|&d| d > 0) {
                                facts.push(RangeFact {
                                    subject: name,
                                    local: Some(lid),
                                    min: 0,
                                    max: d - 1,
                                    origin: RangeOrigin::ModuloBound,
                                    proves_inbounds: true,
                                    valid_block: None,
                                    span: *span,
                                });
                            }
                        }
                        Rvalue::BinaryOp { op: BinOp::Lt | BinOp::Le, lhs, rhs } => {
                            let strict = matches!(rvalue, Rvalue::BinaryOp { op: BinOp::Lt, .. });
                            if let (Operand::Copy(p) | Operand::Move(p), Some(bound)) = (lhs, const_int(rhs)) {
                                if p.is_plain_local() {
                                    let target_unsigned = func.locals.get(p.local.index()).is_some_and(|l| l.ty.is_unsigned_int());
                                    if strict && target_unsigned && bound <= 0 {
                                        continue;
                                    }
                                    let max = if strict { bound - 1 } else { bound };
                                    let sname = func.locals.get(p.local.index()).map_or_else(|| format!("l{}", p.local.0), |l| l.name.clone());
                                    cond_bounds.insert(lid, (sname, p.local, max, strict));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Statement::Swap { a, b, .. } => {
                    invalidate(&mut cond_bounds, a.local);
                    invalidate(&mut cond_bounds, b.local);
                }
                Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                    invalidate(&mut cond_bounds, *local);
                }
                Statement::CapabilityCall { dst, .. } => {
                    cond_bounds.clear();
                    if let Some(p) = dst {
                        invalidate(&mut cond_bounds, p.local);
                    }
                }
                Statement::TableRemove { dst: Some(p), .. }
                | Statement::TableSwapRemove { dst: Some(p), .. }
                | Statement::TableTake { dst: p, .. }
                | Statement::ColumnsPop { dst: Some(p), .. }
                | Statement::ColumnsRemove { dst: Some(p), .. }
                | Statement::ColumnsSwapRemove { dst: Some(p), .. }
                | Statement::ColumnsWithAt { dst: Some(p), .. } => {
                    invalidate(&mut cond_bounds, p.local);
                }
                Statement::Assert { cond: Operand::Copy(p) | Operand::Move(p), span, .. } => {
                    if let Some((sname, target, max, inbounds)) = cond_bounds.get(&p.local) {
                        let min = if func.locals.get(target.index()).is_some_and(|l| l.ty.is_unsigned_int()) {
                            0
                        } else {
                            i128::from(i64::MIN)
                        };
                        facts.push(RangeFact {
                            subject: sname.clone(),
                            local: Some(*target),
                            min,
                            max: *max,
                            origin: RangeOrigin::AssertGuard,
                            proves_inbounds: *inbounds && min >= 0,
                            valid_block: Some(bb.id),
                            span: *span,
                        });
                    }
                }
                _ => {}
            }
        }
        if let Terminator::Branch { cond: Operand::Copy(p) | Operand::Move(p), then_block, span, .. } = &bb.terminator {
            if pred_counts.get(then_block).copied().unwrap_or(0) == 1 {
                if let Some((sname, target, max, inbounds)) = cond_bounds.get(&p.local) {
                    let min = if func.locals.get(target.index()).is_some_and(|l| l.ty.is_unsigned_int()) {
                        0
                    } else {
                        i128::from(i64::MIN)
                    };
                    facts.push(RangeFact {
                        subject: sname.clone(),
                        local: Some(*target),
                        min,
                        max: *max,
                        origin: RangeOrigin::BranchGuard,
                        proves_inbounds: *inbounds && min >= 0,
                        valid_block: Some(*then_block),
                        span: *span,
                    });
                }
            }
        }
    }

    facts
}

/// Derive exact coordinate and lane range facts for a 2D tiled dispatch.
pub fn derive_tiled_range_facts(
    width: u32,
    height: u32,
    tile_x: u32,
    tile_y: u32,
) -> Result<Vec<RangeFact>, LayoutDiagnostic> {
    if tile_x == 0 || tile_y == 0 {
        return Err(LayoutDiagnostic::new(
            "E_LAYOUT_INVALID",
            format!("tiled range requires positive tile dimensions ({tile_x}x{tile_y})"),
            Span::synthetic(),
        ));
    }
    let tiles_x = width.div_ceil(tile_x);
    let tiles_y = height.div_ceil(tile_y);
    let mut facts = vec![
        RangeFact {
            subject: "local_x".into(),
            local: None,
            min: 0,
            max: i128::from(tile_x - 1),
            origin: RangeOrigin::TileLane,
            proves_inbounds: true,
            valid_block: None,
            span: Span::synthetic(),
        },
        RangeFact {
            subject: "local_y".into(),
            local: None,
            min: 0,
            max: i128::from(tile_y - 1),
            origin: RangeOrigin::TileLane,
            proves_inbounds: true,
            valid_block: None,
            span: Span::synthetic(),
        },
        RangeFact {
            subject: "tile_x".into(),
            local: None,
            min: 0,
            max: i128::from(tiles_x.saturating_sub(1)),
            origin: RangeOrigin::TileLane,
            proves_inbounds: tiles_x > 0,
            valid_block: None,
            span: Span::synthetic(),
        },
        RangeFact {
            subject: "tile_y".into(),
            local: None,
            min: 0,
            max: i128::from(tiles_y.saturating_sub(1)),
            origin: RangeOrigin::TileLane,
            proves_inbounds: tiles_y > 0,
            valid_block: None,
            span: Span::synthetic(),
        },
    ];
    if width > 0 && height > 0 {
        facts.push(RangeFact {
            subject: "global_x".into(),
            local: None,
            min: 0,
            max: i128::from(width - 1),
            origin: RangeOrigin::TileLane,
            proves_inbounds: width.is_multiple_of(tile_x),
            valid_block: None,
            span: Span::synthetic(),
        });
        facts.push(RangeFact {
            subject: "global_y".into(),
            local: None,
            min: 0,
            max: i128::from(height - 1),
            origin: RangeOrigin::TileLane,
            proves_inbounds: height.is_multiple_of(tile_y),
            valid_block: None,
            span: Span::synthetic(),
        });
    }
    Ok(facts)
}

/// Derive canonical bounds invariants for a `StableIndex` generational table.
pub fn derive_stable_index_range_facts(
    len: u32,
    cap: u32,
    slot_len: u32,
    slot_cap: u32,
) -> Vec<RangeFact> {
    let mut facts = vec![
        RangeFact {
            subject: "live_handle.gen".into(),
            local: None,
            min: 1,
            max: i128::from(u32::MAX),
            origin: RangeOrigin::StableSlotInvariant,
            proves_inbounds: true,
            valid_block: None,
            span: Span::synthetic(),
        },
        RangeFact {
            subject: "len".into(),
            local: None,
            min: 0,
            max: i128::from(cap),
            origin: RangeOrigin::StableSlotInvariant,
            proves_inbounds: len <= cap,
            valid_block: None,
            span: Span::synthetic(),
        },
        RangeFact {
            subject: "slot_len".into(),
            local: None,
            min: 0,
            max: i128::from(slot_cap),
            origin: RangeOrigin::StableSlotInvariant,
            proves_inbounds: slot_len <= slot_cap,
            valid_block: None,
            span: Span::synthetic(),
        },
    ];
    if len > 0 {
        facts.push(RangeFact {
            subject: "dense_idx".into(),
            local: None,
            min: 0,
            max: i128::from(len - 1),
            origin: RangeOrigin::StableSlotInvariant,
            proves_inbounds: len <= cap,
            valid_block: None,
            span: Span::synthetic(),
        });
    }
    facts
}

/// Derive both nonalias and range facts for `func`.
pub fn derive_layout_facts(module: &Module, func: &Function) -> LayoutFacts {
    LayoutFacts {
        nonalias: derive_nonalias_facts(module, func),
        ranges: derive_range_facts(module, func),
    }
}

/// Validate a generational handle `(handle_table_id, handle_slot, handle_gen)`
/// against a `StableIndex` slot table entry `(slot_gen, slot_dense, slot_flags)`.
/// Rejects wrong table IDs, generation 0, out-of-range slots, dead/exhausted slots,
/// and generation mismatches with `E_LAYOUT_STALE_ID`.
pub fn check_stable_slot(
    table_id: u32,
    handle: (u32, u32, u32),
    slot_len: u32,
    slot_entry: Option<(u32, u32, u32)>,
) -> Result<u32, LayoutDiagnostic> {
    let (htid, hslot, hgen) = handle;
    if htid != table_id {
        return Err(LayoutDiagnostic::new(
            "E_LAYOUT_STALE_ID",
            format!("handle belongs to table {htid}, expected table {table_id}"),
            Span::synthetic(),
        ));
    }
    if hgen == 0 || hslot >= slot_len {
        return Err(LayoutDiagnostic::new(
            "E_LAYOUT_STALE_ID",
            format!("stale handle (slot={hslot}, gen={hgen}) outside live slot table len={slot_len}"),
            Span::synthetic(),
        ));
    }
    let Some((egen, dense_idx, flags)) = slot_entry else {
        return Err(LayoutDiagnostic::new(
            "E_LAYOUT_STALE_ID",
            format!("missing slot entry for handle (slot={hslot}, gen={hgen})"),
            Span::synthetic(),
        ));
    };
    if (flags & 1) == 0 || egen != hgen {
        return Err(LayoutDiagnostic::new(
            "E_LAYOUT_STALE_ID",
            format!("stale handle (slot={hslot}, gen={hgen}; slot has gen={egen}, flags={flags})"),
            Span::synthetic(),
        ));
    }
    Ok(dense_idx)
}
