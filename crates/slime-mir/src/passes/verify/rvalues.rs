use super::*;


pub(crate) fn rvalue_type(module: &Module, func: &Function, rv: &Rvalue, span: crate::span::Span) -> Result<Type, String> {
    match rv {
        Rvalue::Use(op) => operand_type(module, func, op),
        Rvalue::Borrow { mutable, place } => {
            let (ty, place_mut) = place_type(module, func, place)?;
            if *mutable && !place_mut {
                return Err(format!(
                    "cannot take mutable borrow of immutable place {:?}",
                    place
                ));
            }
            Ok(Type::Ref {
                mutable: *mutable,
                inner: Box::new(ty),
            })
        }
        Rvalue::BinaryOp { op, lhs, rhs } => {
            let lt = operand_type(module, func, lhs)?;
            let rt = operand_type(module, func, rhs)?;
            check_binop(module, *op, &lt, &rt)
        }
        Rvalue::UnaryOp { op, operand } => {
            let t = operand_type(module, func, operand)?;
            check_unop(module, *op, &t)
        }
        Rvalue::Cast { kind, operand } => {
            let t = operand_type(module, func, operand)?;
            check_cast(module, *kind, &t)
        }
        Rvalue::Aggregate { kind, operands } => match kind {
            AggregateKind::Struct(sid) => {
                let s = module
                    .structs
                    .get(sid.index())
                    .ok_or_else(|| format!("invalid struct {:?}", sid))?;
                if operands.len() != s.fields.len() {
                    return Err(format!(
                        "struct `{}` expects {} fields, got {}",
                        s.name,
                        s.fields.len(),
                        operands.len()
                    ));
                }
                for (i, (op, f)) in operands.iter().zip(&s.fields).enumerate() {
                    let ot = operand_type(module, func, op)?;
                    if ot != f.ty {
                        return Err(format!(
                            "struct `{}` field {} (`{}`) expects {}, got {}",
                            s.name, i, f.name, type_name(module, &f.ty), type_name(module, &ot)
                        ));
                    }
                }
                Ok(Type::Struct(*sid))
            }
            AggregateKind::Enum { enum_id, variant } => {
                let e = module
                    .enums
                    .get(enum_id.index())
                    .ok_or_else(|| format!("invalid enum {:?}", enum_id))?;
                let v = e
                    .variants
                    .get(*variant as usize)
                    .ok_or_else(|| format!("enum `{}` has no variant {}", e.name, variant))?;
                if operands.len() != v.payload.len() {
                    return Err(format!(
                        "enum `{}::{}` expects {} args, got {}",
                        e.name,
                        v.name,
                        v.payload.len(),
                        operands.len()
                    ));
                }
                for (op, expected) in operands.iter().zip(&v.payload) {
                    let ot = operand_type(module, func, op)?;
                    if ot != *expected {
                        return Err(format!(
                            "enum `{}::{}` expects {}, got {}",
                            e.name, v.name, type_name(module, expected), type_name(module, &ot)
                        ));
                    }
                }
                Ok(Type::Enum(*enum_id))
            }
            AggregateKind::Tuple => {
                let mut tys = Vec::with_capacity(operands.len());
                for op in operands {
                    tys.push(operand_type(module, func, op)?);
                }
                Ok(Type::Tuple(tys))
            }
            AggregateKind::Array(elem_ty) => {
                for op in operands {
                    let ot = operand_type(module, func, op)?;
                    if ot != *elem_ty {
                        return Err(format!(
                            "array element expects {}, got {}",
                            type_name(module, elem_ty), type_name(module, &ot)
                        ));
                    }
                }
                Ok(Type::Array(Box::new(elem_ty.clone()), operands.len() as u32))
            }
            AggregateKind::Vec2 | AggregateKind::Vec3 | AggregateKind::Vec4 | AggregateKind::Mat4 => {
                let (expected_len, out_ty) = match kind {
                    AggregateKind::Vec2 => (2, Type::Vec2),
                    AggregateKind::Vec3 => (3, Type::Vec3),
                    AggregateKind::Vec4 => (4, Type::Vec4),
                    AggregateKind::Mat4 => (16, Type::Mat4),
                    _ => unreachable!(),
                };
                if operands.len() != expected_len {
                    return Err(format!(
                        "{:?} expects {} f32 components, got {}",
                        out_ty,
                        expected_len,
                        operands.len()
                    ));
                }
                for op in operands {
                    let ot = operand_type(module, func, op)?;
                    if ot != Type::F32 {
                        return Err(format!(
                            "{:?} component expects F32, got {:?}",
                            out_ty, ot
                        ));
                    }
                }
                Ok(out_ty)
            }
        },
        Rvalue::EnumTag(place) => {
            let (ty, _) = place_type(module, func, place)?;
            if matches!(ty, Type::Enum(_)) {
                Ok(Type::U32)
            } else {
                Err(format!("EnumTag expects Enum, got {:?}", ty))
            }
        }
        Rvalue::HandleParts(op) => {
            let ty = operand_type(module, func, op)?;
            if matches!(ty, Type::Handle(_)) {
                Ok(Type::Tuple(vec![Type::U32, Type::U32, Type::U32]))
            } else {
                Err(format!("HandleParts expects Handle, got {:?}", ty))
            }
        }
        Rvalue::StaticBytes(bytes) => {
            if bytes.len() > u32::MAX as usize {
                return Err("static bytes exceed the slice length limit".into());
            }
            // Both str and [u8] use a slice of U32 carriers. Only embed
            // assignments have binary provenance in the module's asset map.
            if !module.embedded_assets.contains_key(&span) && std::str::from_utf8(bytes).is_err() {
                return Err("expected valid UTF-8 for static text".into());
            }
            Ok(Type::Slice { mutable: false, elem: Box::new(Type::U32) })
        }
        Rvalue::Subslice { place, start, end, mutable } => {
            let (ty, writable) = place_type(module, func, place)?;
            if *mutable && (!writable || matches!(ty, Type::Slice { mutable: false, .. })) {
                return Err("cannot split immutable storage mutably".into());
            }
            for bound in [start, end] {
                if operand_type(module, func, bound)? != Type::U64 {
                    return Err("subslice bounds must be u64".into());
                }
            }
            match ty {
                Type::Array(elem, _) | Type::Slice { elem, .. } => Ok(Type::Slice { elem, mutable: *mutable }),
                _ => Err("subslice expects array or slice".into()),
            }
        }
        Rvalue::Len(place) => {
            let (ty, _) = place_type(module, func, place)?;
            if matches!(ty, Type::Array(..) | Type::Slice { .. } | Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. }) {
                Ok(Type::U32)
            } else {
                Err(format!("Len expects Array/Slice/Table/Columns, got {:?}", ty))
            }
        }
        Rvalue::ReadGlobal(gid) => {
            let g = module
                .globals
                .get(gid.index())
                .ok_or_else(|| format!("invalid global {:?}", gid))?;
            Ok(g.ty.clone())
        }
        Rvalue::TableNew { table_id, capacity } => {
            let tdef = module
                .tables
                .get(table_id.index())
                .ok_or_else(|| format!("invalid table id {:?}", table_id))?;
            let ct = operand_type(module, func, capacity)?;
            if ct != Type::U32 {
                return Err(format!("TableNew capacity expects U32, got {:?}", ct));
            }
            Ok(Type::Table(tdef.elem_type))
        }
        Rvalue::SliceOffset { base, sub } => {
            let bty = place_type(module, func, base)?;
            let sty = place_type(module, func, sub)?;
            pub(crate) fn elem_of(t: &Type) -> Result<&Type, String> {
                match t {
                    Type::Slice { elem, .. } | Type::Array(elem, _) => Ok(elem.as_ref()),
                    other => Err(format!("SliceOffset expects slice or array, got {:?}", other)),
                }
            }
            let be = elem_of(&bty.0)?;
            let se = elem_of(&sty.0)?;
            if be != se {
                return Err(format!("SliceOffset element mismatch: {:?} vs {:?}", be, se));
            }
            Ok(Type::U64)
        }
        Rvalue::FreezeBuffer { table } => {
            let (id, elem) = check_table_place(module, func, table, false)?;
            if module.table_types[id.index()].buffer.is_none() {
                return Err("FreezeBuffer requires contiguous buffer elements".into());
            }
            Ok(Type::Slice { mutable: false, elem: Box::new(elem) })
        }
        Rvalue::BufferView { table, mutable } => {
            let (id, elem) = check_table_place(module, func, table, *mutable)?;
            if module.table_types[id.index()].buffer.is_none() {
                return Err("a slice requires contiguous buffer elements".into());
            }
            Ok(Type::Slice { mutable: *mutable, elem: Box::new(elem) })
        }
        Rvalue::TableLen { table } => {
            check_table_place(module, func, table, false)?;
            Ok(Type::U32)
        }
        Rvalue::TableContains { table, handle } => {
            let (etid, _) = check_table_place(module, func, table, false)?;
            check_handle_matches(module, handle, func, etid)?;
            Ok(Type::Bool)
        }
        Rvalue::TableInsert { table, value } => {
            let (etid, elem_ty) = check_table_place(module, func, table, true)?;
            let vt = operand_type(module, func, value)?;
            if vt != elem_ty {
                return Err(format!("TableInsert expects {:?}, got {:?}", elem_ty, vt));
            }
            let tid = module
                .tables
                .iter()
                .find(|t| t.elem_type == etid)
                .map(|t| t.id)
                .ok_or_else(|| format!("no TableDef registered for elem type {:?}", etid))?;
            Ok(Type::Handle(tid))
        }
        Rvalue::TableTryInsert {
            table,
            value,
            result_enum,
        } => {
            let (etid, elem_ty) = check_table_place(module, func, table, true)?;
            let vt = operand_type(module, func, value)?;
            if vt != elem_ty {
                return Err(format!("TableTryInsert expects {:?}, got {:?}", elem_ty, vt));
            }
            let tid = module
                .tables
                .iter()
                .find(|t| t.elem_type == etid)
                .map(|t| t.id)
                .ok_or_else(|| format!("no TableDef registered for elem type {:?}", etid))?;
            let edef = module
                .enums
                .get(result_enum.index())
                .ok_or_else(|| format!("invalid result_enum {:?}", result_enum))?;
            if edef.variants.len() < 2
                || edef.variants[0].payload.as_slice() != [Type::Handle(tid)]
            {
                return Err(format!(
                    "TableTryInsert result_enum `{}` must have variant 0 payload [Handle({:?})] and variant 1 for capacity error",
                    edef.name, tid
                ));
            }
            Ok(Type::Enum(*result_enum))
        }
        Rvalue::TableGet { table, handle } => {
            let (etid, elem_ty) = check_table_place(module, func, table, false)?;
            check_handle_matches(module, handle, func, etid)?;
            Ok(elem_ty)
        }
        Rvalue::TableGetMut { table, handle } => {
            let (etid, elem_ty) = check_table_place(module, func, table, true)?;
            check_handle_matches(module, handle, func, etid)?;
            Ok(Type::Ref {
                mutable: true,
                inner: Box::new(elem_ty),
            })
        }
        Rvalue::TableGetAt { table, dense_index } => {
            let (_, elem_ty) = check_table_place(module, func, table, false)?;
            let it = operand_type(module, func, dense_index)?;
            if it != Type::U32 {
                return Err(format!("TableGetAt index expects U32, got {:?}", it));
            }
            Ok(elem_ty)
        }
        Rvalue::TableHandleAt { table, dense_index } => {
            let (etid, _) = check_table_place(module, func, table, false)?;
            let it = operand_type(module, func, dense_index)?;
            if it != Type::U32 {
                return Err(format!("TableHandleAt index expects U32, got {:?}", it));
            }
            let tid = module
                .tables
                .iter()
                .find(|t| t.elem_type == etid)
                .map(|t| t.id)
                .ok_or_else(|| format!("no TableDef registered for elem type {:?}", etid))?;
            Ok(Type::Handle(tid))
        }
        Rvalue::ColumnsNew { elem_type, capacity } => {
            let Some(tt) = module.table_types.get(elem_type.index()) else {
                return Err(format!("invalid columns elem type {:?}", elem_type));
            };
            if tt.buffer.is_some() {
                return Err(format!("columns elem type {:?} cannot be a contiguous buffer", elem_type));
            }
            let ct = operand_type(module, func, capacity)?;
            if ct != Type::U32 {
                return Err(format!("ColumnsNew capacity expects U32, got {:?}", ct));
            }
            Ok(Type::Columns(*elem_type))
        }
        Rvalue::ColumnsLen { columns } | Rvalue::ColumnsCap { columns } => {
            check_columns_place(module, func, columns, false)?;
            Ok(Type::U32)
        }
        Rvalue::ColumnsTryPush { columns, value, result_enum } => {
            let (_, elem_ty) = check_columns_place(module, func, columns, true)?;
            let vt = operand_type(module, func, value)?;
            if vt != elem_ty {
                return Err(format!("ColumnsTryPush expects {:?}, got {:?}", elem_ty, vt));
            }
            let edef = module
                .enums
                .get(result_enum.index())
                .ok_or_else(|| format!("invalid result_enum {:?}", result_enum))?;
            if edef.variants.len() < 2 || edef.variants[0].payload.as_slice() != [Type::Unit] {
                return Err(format!(
                    "ColumnsTryPush result_enum `{}` must have variant 0 payload [Unit] and variant 1 for capacity error",
                    edef.name
                ));
            }
            Ok(Type::Enum(*result_enum))
        }
        Rvalue::ColumnsGetAt { columns, index } => {
            let (_, elem_ty) = check_columns_place(module, func, columns, false)?;
            let it = operand_type(module, func, index)?;
            if it != Type::U32 {
                return Err(format!("ColumnsGetAt index expects U32, got {:?}", it));
            }
            Ok(elem_ty)
        }
        Rvalue::ColumnsProject { columns, fields, mutable } => {
            let (etid, elem_ty) = check_columns_place(module, func, columns, *mutable)?;
            let cols = module.soa_columns_for(&elem_ty);
            let mut seen = HashSet::new();
            for &fi in fields {
                if (fi as usize) >= cols.len() {
                    return Err(format!("ColumnsProject field index {} out of range ({})", fi, cols.len()));
                }
                if !seen.insert(fi) {
                    return Err(format!("ColumnsProject duplicate field index {}", fi));
                }
            }
            Ok(Type::ColumnsView {
                mutable: *mutable,
                elem_type: etid,
                fields: fields.clone(),
            })
        }
        Rvalue::ColumnsViewLen { view } => {
            let (ty, _) = place_type(module, func, view)?;
            if matches!(ty, Type::ColumnsView { .. }) {
                Ok(Type::U32)
            } else {
                Err(format!("ColumnsViewLen expects ColumnsView, got {:?}", ty))
            }
        }
        Rvalue::ColumnsViewField { view, field_pos } => {
            let (ty, _) = place_type(module, func, view)?;
            let Type::ColumnsView { mutable, elem_type, fields } = ty else {
                return Err(format!("ColumnsViewField expects ColumnsView, got {:?}", ty));
            };
            let Some(&fi) = fields.get(*field_pos as usize) else {
                return Err(format!("ColumnsViewField pos {} out of range ({})", field_pos, fields.len()));
            };
            let elem_ty = &module.table_types[elem_type.index()].elem_ty;
            let cols = module.soa_columns_for(elem_ty);
            let Some((_, col_ty)) = cols.get(fi as usize) else {
                return Err(format!("ColumnsViewField column {} out of range", fi));
            };
            Ok(Type::Slice {
                mutable,
                elem: Box::new(col_ty.clone()),
            })
        }
        Rvalue::TableIntoColumns { table } => {
            let (etid, _) = check_table_place(module, func, table, false)?;
            if module.table_types[etid.index()].buffer.is_some() {
                return Err("TableIntoColumns cannot convert a contiguous buffer".into());
            }
            Ok(Type::Columns(etid))
        }
        Rvalue::ColumnsIntoTable { columns, table_id } => {
            let (etid, _) = check_columns_place(module, func, columns, false)?;
            let tdef = module
                .tables
                .get(table_id.index())
                .ok_or_else(|| format!("invalid table id {:?}", table_id))?;
            if tdef.elem_type != etid {
                return Err(format!(
                    "ColumnsIntoTable table {:?} (elem {:?}) does not match columns elem {:?}",
                    table_id, tdef.elem_type, etid
                ));
            }
            Ok(Type::Table(etid))
        }
        Rvalue::Alloc { ty, count } => {
            let ct = operand_type(module, func, count)?;
            if ct != Type::U32 {
                return Err(format!("Alloc count expects U32, got {:?}", ct));
            }
            if ty.is_scoped_borrow() {
                return Err(format!("cannot Alloc non-escaping borrow type {:?}", ty));
            }
            Ok(Type::Ref {
                mutable: true,
                inner: Box::new(ty.clone()),
            })
        }
    }
}

pub(crate) fn check_handle_matches(
    module: &Module,
    handle: &Operand,
    func: &Function,
    etid: crate::types::ElemTypeId,
) -> Result<(), String> {
    let ht = operand_type(module, func, handle)?;
    match ht {
        Type::Handle(tid) => {
            let tdef = module
                .tables
                .get(tid.index())
                .ok_or_else(|| format!("invalid handle table id {:?}", tid))?;
            if tdef.elem_type != etid {
                return Err(format!(
                    "handle for table {:?} (elem {:?}) cannot access table of elem {:?}",
                    tid, tdef.elem_type, etid
                ));
            }
            Ok(())
        }
        other => Err(format!("expected Handle, got {:?}", other)),
    }
}

// Keep internal slot numbers out of source-facing operand diagnostics.
// Limit expansion because a malformed table definition may reference itself.
pub(crate) fn type_name(module: &Module, ty: &Type) -> String {
    pub(crate) fn label(module: &Module, ty: &Type, depth: usize) -> String {
        if depth == 0 {
            return "…".to_owned();
        }
        let nested = |ty: &Type| label(module, ty, depth - 1);
        match ty {
            Type::Unit => "()".to_owned(),
            Type::Struct(id) => module
                .structs
                .get(id.index())
                .map_or_else(|| "struct".to_owned(), |s| s.name.clone()),
            Type::Enum(id) => module
                .enums
                .get(id.index())
                .map_or_else(|| "enum".to_owned(), |e| e.name.clone()),
            Type::Table(id) | Type::Columns(id) | Type::ColumnsView { elem_type: id, .. } => {
                let Some(def) = module.table_types.get(id.index()) else {
                    return "collection".to_owned();
                };
                let kind = match ty {
                    Type::Table(_) if def.buffer.is_some() => "Vec",
                    Type::Table(_) => "table",
                    Type::Columns(_) => "columns",
                    _ => "columns view",
                };
                format!("{kind}<{}>", nested(&def.elem_ty))
            }
            Type::Array(elem, n) => format!("[{}; {n}]", nested(elem)),
            Type::Tuple(items) => format!(
                "({})",
                items.iter().map(nested).collect::<Vec<_>>().join(", ")
            ),
            Type::Slice { mutable, elem } => {
                format!("{}[{}]", if *mutable { "mut " } else { "" }, nested(elem))
            }
            Type::Ref { mutable, inner } => format!(
                "{} {}",
                if *mutable { "mut" } else { "view" },
                nested(inner)
            ),
            Type::Handle(_) => "handle".to_owned(),
            Type::Func(_) => "fn".to_owned(),
            _ => format!("{ty:?}").to_lowercase(),
        }
    }
    label(module, ty, 8)
}

pub(crate) fn check_binop(module: &Module, op: BinOp, lt: &Type, rt: &Type) -> Result<Type, String> {
    let mismatch = |expected: &str| Err(format!(
        "{op:?} expects {expected}, got {} and {}",
        type_name(module, lt), type_name(module, rt),
    ));
    match op {
        BinOp::CheckedAdd
        | BinOp::CheckedSub
        | BinOp::CheckedMul
        | BinOp::CheckedDiv
        | BinOp::CheckedRem
        | BinOp::WrapAdd
        | BinOp::WrapSub
        | BinOp::WrapMul
        | BinOp::SatAdd
        | BinOp::SatSub
        | BinOp::SatMul
        | BinOp::BitAnd
        | BinOp::BitOr
        | BinOp::BitXor => {
            if lt == rt && lt.is_int() {
                Ok(lt.clone())
            } else {
                mismatch("matching integer operands")
            }
        }
        BinOp::Shl | BinOp::Shr => {
            if lt.is_int() && *rt == Type::U32 {
                Ok(lt.clone())
            } else {
                mismatch("(int, U32)")
            }
        }
        BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv | BinOp::FRem | BinOp::FMin | BinOp::FMax | BinOp::FPow | BinOp::FAtan2 => {
            if lt == rt && lt.is_float() {
                Ok(lt.clone())
            } else {
                mismatch("matching float operands")
            }
        }
        BinOp::VecAdd | BinOp::VecSub | BinOp::VecMul | BinOp::VecDiv => {
            if lt == rt && lt.is_vec() {
                Ok(lt.clone())
            } else {
                mismatch("matching vec operands")
            }
        }
        BinOp::VecScale => {
            if lt.is_vec() && *rt == Type::F32 {
                Ok(lt.clone())
            } else {
                mismatch("(VecN, F32)")
            }
        }
        BinOp::VecDot => {
            if lt == rt && lt.is_vec() {
                Ok(Type::F32)
            } else {
                mismatch("matching vec operands")
            }
        }
        BinOp::VecCross => {
            if *lt == Type::Vec3 && *rt == Type::Vec3 {
                Ok(Type::Vec3)
            } else {
                mismatch("(Vec3, Vec3)")
            }
        }
        BinOp::MatVecMul => {
            if *lt == Type::Mat4 && *rt == Type::Vec4 {
                Ok(Type::Vec4)
            } else {
                mismatch("(Mat4, Vec4)")
            }
        }
        BinOp::MatMul => {
            if *lt == Type::Mat4 && *rt == Type::Mat4 {
                Ok(Type::Mat4)
            } else {
                mismatch("(Mat4, Mat4)")
            }
        }
        BinOp::Eq | BinOp::Ne => {
            if lt == rt && lt.is_scalar_comparable() {
                Ok(Type::Bool)
            } else {
                mismatch("two matching comparable values")
            }
        }
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            if lt == rt && lt.is_ordered_scalar() {
                Ok(Type::Bool)
            } else {
                mismatch("two matching numbers")
            }
        }
        BinOp::And | BinOp::Or => {
            if *lt == Type::Bool && *rt == Type::Bool {
                Ok(Type::Bool)
            } else {
                mismatch("two `bool` values")
            }
        }
    }
}

pub(crate) fn check_unop(module: &Module, op: UnOp, t: &Type) -> Result<Type, String> {
    match op {
        UnOp::CheckedNeg | UnOp::WrapNeg => {
            if t.is_signed_int() || (op == UnOp::WrapNeg && t.is_int()) {
                Ok(t.clone())
            } else {
                Err(format!("{:?} expects integer type, got {}", op, type_name(module, t)))
            }
        }
        UnOp::FNeg | UnOp::FExp | UnOp::FLog | UnOp::FLog2 | UnOp::FTan
        | UnOp::FAbs | UnOp::FSqrt | UnOp::FFloor | UnOp::FCeil | UnOp::FRound | UnOp::FSin | UnOp::FCos => {
            if t.is_float() {
                Ok(t.clone())
            } else {
                Err(format!("{op:?} expects float, got {}", type_name(module, t)))
            }
        }
        UnOp::Not => {
            if *t == Type::Bool {
                Ok(Type::Bool)
            } else {
                Err(format!("`!` expects `bool`, got {}", type_name(module, t)))
            }
        }
        UnOp::CountOnes | UnOp::LeadingZeros | UnOp::TrailingZeros => {
            if t.is_unsigned_int() {
                Ok(t.clone())
            } else {
                Err(format!("{op:?} expects unsigned bits, got {}", type_name(module, t)))
            }
        }
        UnOp::BitNot => {
            if t.is_int() {
                Ok(t.clone())
            } else {
                Err(format!("BitNot expects integer, got {}", type_name(module, t)))
            }
        }
        UnOp::VecNeg | UnOp::VecNormalize => {
            if t.is_vec() {
                Ok(t.clone())
            } else {
                Err(format!("{:?} expects VecN, got {}", op, type_name(module, t)))
            }
        }
        UnOp::VecLen => {
            if t.is_vec() {
                Ok(Type::F32)
            } else {
                Err(format!("VecLen expects VecN, got {}", type_name(module, t)))
            }
        }
    }
}

pub(crate) fn check_cast(module: &Module, kind: CastKind, t: &Type) -> Result<Type, String> {
    let (src, dst) = match kind {
        CastKind::I32ToI64 => (Type::I32, Type::I64),
        CastKind::I64ToI32Checked | CastKind::I64ToI32Trunc => (Type::I64, Type::I32),
        CastKind::U32ToI64 => (Type::U32, Type::I64),
        CastKind::U32ToU64 => (Type::U32, Type::U64),
        CastKind::I64ToU64Checked => (Type::I64, Type::U64),
        CastKind::U64ToI64Checked => (Type::U64, Type::I64),
        CastKind::U64ToU32Checked => (Type::U64, Type::U32),
        CastKind::I32ToU32Checked | CastKind::I32ToU32Wrap => (Type::I32, Type::U32),
        CastKind::U32ToI32Checked | CastKind::U32ToI32Wrap => (Type::U32, Type::I32),
        CastKind::I32ToF32 => (Type::I32, Type::F32),
        CastKind::I32ToF64 => (Type::I32, Type::F64),
        CastKind::I64ToF32 => (Type::I64, Type::F32),
        CastKind::U64ToF32 => (Type::U64, Type::F32),
        CastKind::U64ToF64 => (Type::U64, Type::F64),
        CastKind::I64ToF64 => (Type::I64, Type::F64),
        CastKind::U32ToF32 => (Type::U32, Type::F32),
        CastKind::U32ToF64 => (Type::U32, Type::F64),
        CastKind::F32ToF64 => (Type::F32, Type::F64),
        CastKind::F64ToF32 => (Type::F64, Type::F32),
        CastKind::F32ToU32Checked => (Type::F32, Type::U32),
        CastKind::F64ToU32Checked => (Type::F64, Type::U32),
        CastKind::F32ToI32Checked => (Type::F32, Type::I32),
        CastKind::F64ToI64Checked => (Type::F64, Type::I64),
        CastKind::I64ToU64Wrap => (Type::I64, Type::U64),
        CastKind::U64ToI64Wrap => (Type::U64, Type::I64),
        CastKind::F32ToBits => (Type::F32, Type::U32),
        CastKind::F64ToBits => (Type::F64, Type::U64),
        CastKind::BitsToF32 => (Type::U32, Type::F32),
        CastKind::BitsToF64 => (Type::U64, Type::F64),
        CastKind::BoolToU32 => (Type::Bool, Type::U32),
        CastKind::U32ToBool => (Type::U32, Type::Bool),
    };
    if *t == src {
        Ok(dst)
    } else {
        Err(format!("cast {:?} expects {}, got {}", kind, type_name(module, &src), type_name(module, t)))
    }
}
