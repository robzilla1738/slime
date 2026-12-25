use crate::ir::Module;
use crate::types::{
    align_up, ElemTypeId, FieldLayout, LayoutRule, SoaColumnLayout, StructId, StructLayout,
    TableSoaLayout, Type,
};

/// Returns `(size, align)` for a type under the specified layout rule.
/// Returns `None` if the type contains an invalid/recursive definition or
/// is unsized/non-GPU-representable under `Std140`/`Std430`.
pub fn type_size_align(module: &Module, ty: &Type, rule: LayoutRule) -> Option<(u32, u32)> {
    type_size_align_inner(module, ty, rule, &mut Vec::new())
}

fn type_size_align_inner(
    module: &Module,
    ty: &Type,
    rule: LayoutRule,
    visiting: &mut Vec<(bool, u32)>,
) -> Option<(u32, u32)> {
    match ty {
        Type::Unit => Some((0, 1)),
        Type::Bool => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((1, 1)),
            LayoutRule::Std140 | LayoutRule::Std430 => Some((4, 4)),
        },
        Type::I32 | Type::U32 | Type::F32 => Some((4, 4)),
        Type::I64 | Type::U64 | Type::F64 => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((8, 8)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Vec2 => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((8, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => Some((8, 8)),
        },
        Type::Vec3 => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((12, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => Some((12, 16)),
        },
        Type::Vec4 => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((16, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => Some((16, 16)),
        },
        Type::Mat4 => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((64, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => Some((64, 16)),
        },
        Type::Handle(_) => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((12, 4)), // { table_id: u32, slot: u32, gen: u32 }
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Ref { .. } | Type::Func(_) => match rule {
            LayoutRule::Abi => Some((8, 8)),
            LayoutRule::Wasm32Abi => Some((4, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Slice { .. } => match rule {
            LayoutRule::Abi => Some((16, 8)),       // { ptr (8B), len: u64 (8B) }
            LayoutRule::Wasm32Abi => Some((8, 4)),  // { ptr (4B), len: u32 (4B) }
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Table(_) => match rule {
            LayoutRule::Abi => Some((72, 8)),
            LayoutRule::Wasm32Abi => Some((48, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Columns(_) => match rule {
            LayoutRule::Abi => Some((16, 8)),
            LayoutRule::Wasm32Abi => Some((12, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::ColumnsView { fields, .. } => match rule {
            LayoutRule::Abi => Some((u32::try_from(fields.len()).ok()?.checked_add(1)?.checked_mul(8)?, 8)),
            LayoutRule::Wasm32Abi => Some((u32::try_from(fields.len()).ok()?.checked_add(1)?.checked_mul(4)?, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Array(elem, len) => {
            let (elem_size, elem_align) = type_size_align_inner(module, elem, rule, visiting)?;
            let (stride, align) = match rule {
                LayoutRule::Std140 => {
                    let a = elem_align.max(16);
                    (align_up(elem_size, a), a)
                }
                LayoutRule::Std430 | LayoutRule::Abi | LayoutRule::Wasm32Abi => {
                    (align_up(elem_size, elem_align), elem_align)
                }
            };
            Some((stride.checked_mul(*len)?, align))
        }
        Type::Tuple(elems) => {
            let mut offset = 0u32;
            let mut max_align = 1u32;
            for elem in elems {
                let (s, a) = type_size_align_inner(module, elem, rule, visiting)?;
                offset = align_up(offset, a);
                offset = offset.checked_add(s)?;
                max_align = max_align.max(a);
            }
            if rule == LayoutRule::Std140 {
                max_align = max_align.max(16);
            }
            Some((align_up(offset, max_align), max_align))
        }
        Type::Struct(sid) => {
            let key = (false, sid.0);
            if visiting.contains(&key) {
                return None;
            }
            let def = module.structs.get(sid.index())?;
            visiting.push(key);
            let mut offset = 0u32;
            let mut max_align = 1u32;
            for field in &def.fields {
                let Some((s, a)) = type_size_align_inner(module, &field.ty, rule, visiting) else {
                    visiting.pop();
                    return None;
                };
                offset = align_up(offset, a);
                offset = match offset.checked_add(s) {
                    Some(v) => v,
                    None => {
                        visiting.pop();
                        return None;
                    }
                };
                max_align = max_align.max(a);
            }
            visiting.pop();
            if rule == LayoutRule::Std140 {
                max_align = max_align.max(16);
            }
            Some((align_up(offset, max_align), max_align))
        }
        Type::Enum(eid) => {
            if !matches!(rule, LayoutRule::Abi | LayoutRule::Wasm32Abi) {
                return None;
            }
            let key = (true, eid.0);
            if visiting.contains(&key) {
                return None;
            }
            let def = module.enums.get(eid.index())?;
            visiting.push(key);
            let mut max_payload_size = 0u32;
            let mut max_payload_align = 1u32;
            for v in &def.variants {
                let mut offset = 0u32;
                let mut va = 1u32;
                for p in &v.payload {
                    let Some((s, a)) = type_size_align_inner(module, p, rule, visiting) else {
                        visiting.pop();
                        return None;
                    };
                    offset = align_up(offset, a);
                    offset = offset.saturating_add(s);
                    va = va.max(a);
                }
                max_payload_size = max_payload_size.max(align_up(offset, va));
                max_payload_align = max_payload_align.max(va);
            }
            visiting.pop();
            let align = max_payload_align.max(4);
            let payload_off = align_up(4, align);
            let total = align_up(payload_off.checked_add(max_payload_size)?, align);
            Some((total, align))
        }
    }
}

/// Computes exact field offsets, size, and alignment for a struct under `rule`.
pub fn compute_struct_layout(
    module: &Module,
    struct_id: StructId,
    rule: LayoutRule,
) -> Option<StructLayout> {
    let def = module.structs.get(struct_id.index())?;
    let mut offset = 0u32;
    let mut max_align = 1u32;
    let mut fields = Vec::with_capacity(def.fields.len());

    for field in &def.fields {
        let (size, align) = type_size_align(module, &field.ty, rule)?;
        offset = align_up(offset, align);
        fields.push(FieldLayout {
            name: field.name.clone(),
            offset,
            size,
            align,
        });
        offset = offset.checked_add(size)?;
        max_align = max_align.max(align);
    }

    if rule == LayoutRule::Std140 {
        max_align = max_align.max(16);
    }
    let size = align_up(offset, max_align);

    Some(StructLayout {
        struct_id,
        name: def.name.clone(),
        rule,
        size,
        align: max_align,
        fields,
    })
}

/// Computes the SoA column layout for a registered table element type.
pub fn compute_table_soa_layout(
    module: &Module,
    elem_type: ElemTypeId,
) -> Option<TableSoaLayout> {
    let def = module.table_types.get(elem_type.index())?;
    let cols = module.soa_columns_for(&def.elem_ty);
    let mut columns = Vec::with_capacity(cols.len());
    let mut row_logical_bytes = 0u32;
    for (idx, (name, ty)) in cols.into_iter().enumerate() {
        let (size, align) = type_size_align(module, &ty, LayoutRule::Abi)?;
        row_logical_bytes = row_logical_bytes.checked_add(size)?;
        columns.push(SoaColumnLayout {
            index: idx,
            name,
            ty,
            elem_size: size,
            elem_align: align,
        });
    }
    Some(TableSoaLayout {
        elem_type,
        name: def.name.clone(),
        columns,
        row_logical_bytes,
    })
}
