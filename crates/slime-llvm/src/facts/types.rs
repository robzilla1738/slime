use super::super::*;

pub(crate) fn module_uses_tables(m: &Module) -> bool {
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for f in &m.functions {
        for l in &f.locals {
            found.clear();
            seen.clear();
            collect_table_elem_types_in_ty(m, &l.ty, &mut found, &mut seen);
            if !found.is_empty() {
                return true;
            }
        }
        for b in &f.blocks {
            for s in &b.stmts {
                match s {
                    Statement::Assign {
                        rvalue:
                            Rvalue::TableNew { .. }
                            | Rvalue::BufferView { .. }
                            | Rvalue::FreezeBuffer { .. }
                            | Rvalue::TableLen { .. }
                            | Rvalue::BufferCapacity { .. }
                            | Rvalue::TableMetric { .. }
                            | Rvalue::TableContains { .. }
                            | Rvalue::TableInsert { .. }
                            | Rvalue::TableTryInsert { .. }
                            | Rvalue::TableGet { .. }
                            | Rvalue::TableGetMut { .. }
                            | Rvalue::TableGetAt { .. }
                            | Rvalue::TableHandleAt { .. }
                            | Rvalue::TableIntoColumns { .. }
                            | Rvalue::ColumnsIntoTable { .. },
                        ..
                    }
                    | Statement::TableReserve { .. }
                    | Statement::TableSet { .. }
                    | Statement::TableSetAt { .. }
                    | Statement::TableRemove { .. }
                    | Statement::TableSwapRemove { .. }
                    | Statement::TableTake { .. }
                    | Statement::TableRetainMut { .. }
                    | Statement::TablePairMut { .. }
                    | Statement::TableForEachPairMut { .. } => return true,
                    _ => {}
                }
            }
        }
    }
    false
}

pub(crate) fn module_uses_columns(m: &Module) -> bool {
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for f in &m.functions {
        for l in &f.locals {
            found.clear();
            seen.clear();
            collect_columns_elem_types_in_ty(m, &l.ty, &mut found, &mut seen);
            if !found.is_empty() {
                return true;
            }
        }
        for b in &f.blocks {
            for s in &b.stmts {
                match s {
                    Statement::Assign {
                        rvalue:
                            Rvalue::ColumnsNew { .. }
                            | Rvalue::ColumnsLen { .. }
                            | Rvalue::ColumnsCap { .. }
                            | Rvalue::ColumnsTryPush { .. }
                            | Rvalue::ColumnsGetAt { .. }
                            | Rvalue::ColumnsProject { .. }
                            | Rvalue::ColumnsViewLen { .. }
                            | Rvalue::ColumnsViewField { .. }
                            | Rvalue::TableIntoColumns { .. }
                            | Rvalue::ColumnsIntoTable { .. },
                        ..
                    }
                    | Statement::ColumnsReserve { .. }
                    | Statement::ColumnsClear { .. }
                    | Statement::ColumnsPush { .. }
                    | Statement::ColumnsSetAt { .. }
                    | Statement::ColumnsPop { .. }
                    | Statement::ColumnsRemove { .. }
                    | Statement::ColumnsSwapRemove { .. }
                    | Statement::ColumnsRetainMut { .. }
                    | Statement::ColumnsWithAt { .. } => return true,
                    _ => {}
                }
            }
        }
    }
    false
}

pub(crate) fn type_mentions_columns(ty: &Type) -> bool {
    match ty {
        Type::Columns(_) | Type::ColumnsView { .. } => true,
        Type::Array(inner, _) | Type::Ref { inner, .. } => type_mentions_columns(inner),
        Type::Slice { elem, .. } => type_mentions_columns(elem),
        Type::Tuple(elems) => elems.iter().any(type_mentions_columns),
        _ => false,
    }
}

pub(crate) fn module_mentions_columns_types(m: &Module) -> bool {
    m.structs
        .iter()
        .any(|s| s.fields.iter().any(|f| type_mentions_columns(&f.ty)))
        || m.enums.iter().any(|e| {
            e.variants
                .iter()
                .any(|v| v.payload.iter().any(type_mentions_columns))
        })
        || m.globals.iter().any(|g| type_mentions_columns(&g.ty))
        || m.functions.iter().any(|f| {
            type_mentions_columns(&f.ret_ty)
                || f.locals.iter().any(|l| type_mentions_columns(&l.ty))
        })
}

pub(crate) fn type_mentions_table_or_handle(ty: &Type) -> bool {
    match ty {
        Type::Table(_) | Type::Handle(_) => true,
        Type::Array(inner, _) | Type::Ref { inner, .. } => type_mentions_table_or_handle(inner),
        Type::Slice { elem, .. } => type_mentions_table_or_handle(elem),
        Type::Tuple(elems) => elems.iter().any(type_mentions_table_or_handle),
        _ => false,
    }
}

pub(crate) fn module_mentions_table_types(m: &Module) -> bool {
    m.structs
        .iter()
        .any(|s| s.fields.iter().any(|f| type_mentions_table_or_handle(&f.ty)))
        || m.enums.iter().any(|e| {
            e.variants
                .iter()
                .any(|v| v.payload.iter().any(type_mentions_table_or_handle))
        })
        || m.globals
            .iter()
            .any(|g| type_mentions_table_or_handle(&g.ty))
        || m.functions.iter().any(|f| {
            type_mentions_table_or_handle(&f.ret_ty)
                || f.locals
                    .iter()
                    .any(|l| type_mentions_table_or_handle(&l.ty))
        })
}

pub(crate) fn type_mentions_slice(ty: &Type) -> bool {
    match ty {
        Type::Slice { .. } | Type::ColumnsView { .. } => true,
        Type::Array(inner, _) | Type::Ref { inner, .. } => type_mentions_slice(inner),
        Type::Tuple(elems) => elems.iter().any(type_mentions_slice),
        _ => false,
    }
}

pub(crate) fn module_mentions_slice_types(m: &Module) -> bool {
    m.structs
        .iter()
        .any(|s| s.fields.iter().any(|f| type_mentions_slice(&f.ty)))
        || m.enums.iter().any(|e| {
            e.variants
                .iter()
                .any(|v| v.payload.iter().any(type_mentions_slice))
        })
        || m.globals.iter().any(|g| type_mentions_slice(&g.ty))
        || m.functions.iter().any(|f| {
            type_mentions_slice(&f.ret_ty)
                || f.locals.iter().any(|l| type_mentions_slice(&l.ty))
        })
}

pub(crate) fn module_uses_alloc(m: &Module) -> bool {
    if m.has_runtime_objects() || conc::module_uses_conc_alloc(m) {
        return true;
    }
    for f in &m.functions {
        for b in &f.blocks {
            for s in &b.stmts {
                if matches!(
                    s,
                    Statement::Assign {
                        rvalue: Rvalue::Alloc { .. },
                        ..
                    }
                ) {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn collect_used_table_elem_types(
    m: &Module,
    f: &Function,
    s: &Statement,
    out: &mut Vec<u32>,
) {
    let mut push_place = |p: &Place| {
        if let Ok((Type::Table(etid), _)) = slime_mir::place_type(m, f, p) {
            out.push(etid.0);
        }
    };
    match s {
        Statement::Assign { rvalue, .. } => match rvalue {
            Rvalue::TableNew { table_id, .. } => {
                if let Some(td) = m.tables.get(table_id.index()) {
                    out.push(td.elem_type.0);
                }
            }
            Rvalue::BufferView { table, .. }
            | Rvalue::FreezeBuffer { table }
            | Rvalue::TableLen { table }
            | Rvalue::BufferCapacity { table }
            | Rvalue::TableMetric { table, .. }
            | Rvalue::TableContains { table, .. }
            | Rvalue::TableInsert { table, .. }
            | Rvalue::TableTryInsert { table, .. }
            | Rvalue::TableGet { table, .. }
            | Rvalue::TableGetMut { table, .. }
            | Rvalue::TableGetAt { table, .. }
            | Rvalue::TableHandleAt { table, .. } => push_place(table),
            _ => {}
        },
        Statement::TableReserve { table, .. }
        | Statement::TableSet { table, .. }
        | Statement::TableSetAt { table, .. }
        | Statement::TableRemove { table, .. }
        | Statement::TableSwapRemove { table, .. }
        | Statement::TableTake { table, .. }
        | Statement::TableRetainMut { table, .. }
        | Statement::TablePairMut { table, .. }
        | Statement::TableForEachPairMut { table, .. } => push_place(table),
        Statement::Drop { place, .. } => {
            if let Ok((ty, _)) = slime_mir::place_type(m, f, place) {
                collect_table_elem_types_in_ty(m, &ty, out, &mut Vec::new());
            }
        }
        _ => {}
    }
}

pub(crate) fn collect_table_elem_types_in_ty(
    m: &Module,
    ty: &Type,
    out: &mut Vec<u32>,
    seen: &mut Vec<Type>,
) {
    if seen.contains(ty) {
        return;
    }
    seen.push(ty.clone());
    match ty {
        Type::Table(etid) => {
            out.push(etid.0);
            if let Some(def) = m.table_types.get(etid.index()) {
                if m.type_needs_drop(&def.elem_ty) {
                    collect_table_elem_types_in_ty(m, &def.elem_ty, out, seen);
                }
            }
        }
        Type::Columns(etid) => {
            if let Some(def) = m.table_types.get(etid.index()) {
                if m.type_needs_drop(&def.elem_ty) {
                    collect_table_elem_types_in_ty(m, &def.elem_ty, out, seen);
                }
            }
        }
        Type::Array(elem, _) => collect_table_elem_types_in_ty(m, elem, out, seen),
        Type::Tuple(elems) => {
            for elem in elems {
                collect_table_elem_types_in_ty(m, elem, out, seen);
            }
        }
        Type::Struct(id) => {
            if let Some(def) = m.structs.get(id.index()) {
                for field in &def.fields {
                    collect_table_elem_types_in_ty(m, &field.ty, out, seen);
                }
            }
        }
        Type::Enum(id) => {
            if let Some(def) = m.enums.get(id.index()) {
                for variant in &def.variants {
                    for payload in &variant.payload {
                        collect_table_elem_types_in_ty(m, payload, out, seen);
                    }
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn collect_used_columns_elem_types(
    m: &Module,
    f: &Function,
    s: &Statement,
    out: &mut Vec<u32>,
) {
    let mut push_place = |p: &Place| {
        if let Ok((Type::Columns(etid), _)) = slime_mir::place_type(m, f, p) {
            out.push(etid.0);
        }
    };
    match s {
        Statement::Assign { rvalue, .. } => match rvalue {
            Rvalue::ColumnsNew { elem_type, .. } => out.push(elem_type.0),
            Rvalue::ColumnsLen { columns }
            | Rvalue::ColumnsCap { columns }
            | Rvalue::ColumnsTryPush { columns, .. }
            | Rvalue::ColumnsGetAt { columns, .. }
            | Rvalue::ColumnsProject { columns, .. }
            | Rvalue::ColumnsIntoTable { columns, .. } => push_place(columns),
            Rvalue::TableIntoColumns { table } => {
                if let Ok((Type::Table(etid), _)) = slime_mir::place_type(m, f, table) {
                    out.push(etid.0);
                }
            }
            _ => {}
        },
        Statement::ColumnsReserve { columns, .. }
        | Statement::ColumnsClear { columns, .. }
        | Statement::ColumnsPush { columns, .. }
        | Statement::ColumnsSetAt { columns, .. }
        | Statement::ColumnsPop { columns, .. }
        | Statement::ColumnsRemove { columns, .. }
        | Statement::ColumnsSwapRemove { columns, .. }
        | Statement::ColumnsRetainMut { columns, .. }
        | Statement::ColumnsWithAt { columns, .. } => push_place(columns),
        Statement::Drop { place, .. } => {
            if let Ok((ty, _)) = slime_mir::place_type(m, f, place) {
                collect_columns_elem_types_in_ty(m, &ty, out, &mut Vec::new());
            }
        }
        _ => {}
    }
}

pub(crate) fn collect_columns_elem_types_in_ty(
    m: &Module,
    ty: &Type,
    out: &mut Vec<u32>,
    seen: &mut Vec<Type>,
) {
    if seen.contains(ty) {
        return;
    }
    seen.push(ty.clone());
    match ty {
        Type::Columns(etid) => {
            out.push(etid.0);
            if let Some(def) = m.table_types.get(etid.index()) {
                if m.type_needs_drop(&def.elem_ty) {
                    collect_columns_elem_types_in_ty(m, &def.elem_ty, out, seen);
                }
            }
        }
        Type::Table(etid) => {
            if let Some(def) = m.table_types.get(etid.index()) {
                if m.type_needs_drop(&def.elem_ty) {
                    collect_columns_elem_types_in_ty(m, &def.elem_ty, out, seen);
                }
            }
        }
        Type::Array(elem, _) => collect_columns_elem_types_in_ty(m, elem, out, seen),
        Type::Tuple(elems) => {
            for elem in elems {
                collect_columns_elem_types_in_ty(m, elem, out, seen);
            }
        }
        Type::Struct(id) => {
            if let Some(def) = m.structs.get(id.index()) {
                for field in &def.fields {
                    collect_columns_elem_types_in_ty(m, &field.ty, out, seen);
                }
            }
        }
        Type::Enum(id) => {
            if let Some(def) = m.enums.get(id.index()) {
                for variant in &def.variants {
                    for payload in &variant.payload {
                        collect_columns_elem_types_in_ty(m, payload, out, seen);
                    }
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn collect_funcrefs_in_operand(op: &Operand, out: &mut std::collections::HashSet<slime_mir::FuncId>) {
    if let Operand::FuncRef(fid) = op {
        out.insert(*fid);
    }
}

pub(crate) fn collect_funcrefs_in_stmt(stmt: &Statement, out: &mut std::collections::HashSet<slime_mir::FuncId>) {
    match stmt {
        Statement::Assign { rvalue, .. } => collect_funcrefs_in_rvalue(rvalue, out),
        Statement::TableRetainMut { callback, extra_args, .. }
        | Statement::TableForEachPairMut { callback, extra_args, .. }
        | Statement::ColumnsRetainMut { callback, extra_args, .. } => {
            out.insert(*callback);
            for op in extra_args {
                collect_funcrefs_in_operand(op, out);
            }
        }
        Statement::ColumnsWithAt { index, callback, extra_args, .. } => {
            out.insert(*callback);
            collect_funcrefs_in_operand(index, out);
            for op in extra_args {
                collect_funcrefs_in_operand(op, out);
            }
        }
        Statement::Swap { .. } => {}
        Statement::TablePairMut { callback, handle_a, handle_b, extra_args, .. } => {
            out.insert(*callback);
            collect_funcrefs_in_operand(handle_a, out);
            collect_funcrefs_in_operand(handle_b, out);
            for op in extra_args {
                collect_funcrefs_in_operand(op, out);
            }
        }
        Statement::WriteGlobal { value: op, .. }
        | Statement::TableReserve { additional: op, .. }
        | Statement::ColumnsReserve { additional: op, .. }
        | Statement::ColumnsPush { value: op, .. }
        | Statement::TableRemove { handle: op, .. }
        | Statement::TableSwapRemove { handle: op, .. }
        | Statement::TableTake { handle: op, .. }
        | Statement::ColumnsRemove { index: op, .. }
        | Statement::ColumnsSwapRemove { index: op, .. }
        | Statement::Assert { cond: op, .. } => collect_funcrefs_in_operand(op, out),
        Statement::TableSet { handle: a, value: b, .. }
        | Statement::TableSetAt { dense_index: a, value: b, .. }
        | Statement::ColumnsSetAt { index: a, value: b, .. } => {
            collect_funcrefs_in_operand(a, out);
            collect_funcrefs_in_operand(b, out);
        }
        Statement::CapabilityCall { args, .. } => {
            for op in args {
                collect_funcrefs_in_operand(op, out);
            }
        }
        Statement::Print { value: Some(op), .. } => collect_funcrefs_in_operand(op, out),
        Statement::Print { value: None, .. } => {}
        Statement::Drop { .. }
        | Statement::ColumnsClear { .. }
        | Statement::ColumnsPop { .. }
        | Statement::StorageLive { .. }
        | Statement::StorageDead { .. }
        | Statement::Nop { .. } => {}
    }
}

pub(crate) fn collect_funcrefs_in_rvalue(rv: &Rvalue, out: &mut std::collections::HashSet<slime_mir::FuncId>) {
    match rv {
        Rvalue::Use(op)
        | Rvalue::UnaryOp { operand: op, .. }
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::TableNew { capacity: op, .. }
        | Rvalue::TableContains { handle: op, .. }
        | Rvalue::TableInsert { value: op, .. }
        | Rvalue::TableTryInsert { value: op, .. }
        | Rvalue::TableGet { handle: op, .. }
        | Rvalue::TableGetMut { handle: op, .. }
        | Rvalue::TableGetAt { dense_index: op, .. }
        | Rvalue::TableHandleAt { dense_index: op, .. }
        | Rvalue::ColumnsNew { capacity: op, .. }
        | Rvalue::ColumnsTryPush { value: op, .. }
        | Rvalue::ColumnsGetAt { index: op, .. }
        | Rvalue::Alloc { count: op, .. } => collect_funcrefs_in_operand(op, out),
        Rvalue::BinaryOp { lhs, rhs, .. }
        | Rvalue::Subslice { start: lhs, end: rhs, .. } => {
            collect_funcrefs_in_operand(lhs, out);
            collect_funcrefs_in_operand(rhs, out);
        }
        Rvalue::Aggregate { operands, .. } => {
            for op in operands {
                collect_funcrefs_in_operand(op, out);
            }
        }
        Rvalue::Borrow { .. }
        | Rvalue::EnumTag(_)
        | Rvalue::HandleParts(_)
        | Rvalue::StaticBytes(_)
        | Rvalue::Len(_)
        | Rvalue::SliceOffset { .. }
        | Rvalue::ReadGlobal(_)
        | Rvalue::TableLen { .. }
        | Rvalue::BufferCapacity { .. }
        | Rvalue::TableMetric { .. }
        | Rvalue::BufferView { .. }
        | Rvalue::FreezeBuffer { .. }
        | Rvalue::ColumnsLen { .. }
        | Rvalue::ColumnsCap { .. }
        | Rvalue::ColumnsProject { .. }
        | Rvalue::ColumnsViewLen { .. }
        | Rvalue::ColumnsViewField { .. }
        | Rvalue::TableIntoColumns { .. }
        | Rvalue::ColumnsIntoTable { .. } => {}
    }
}
