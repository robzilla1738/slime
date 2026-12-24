//! LLVM wasm32 conventions for modules generated from Slime MIR.
//! The generic C wrapper uses a different, indirect calling convention.
use crate::abi::{AbiType, ExportModule, FieldLayout, TargetAbi, TypeLayout};

/// The lowered MIR parameter mode, before LLVM flattens aggregate values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Passing {
    /// A by-value parameter, flattened into scalar lanes.
    Value,
    /// A by-value argument passed in caller-owned scratch storage.
    IndirectValue,
    /// A borrowed pointer to a read-only value.
    ReadRef,
    /// An exclusive pointer to a value with writeback.
    MutRef,
}

/// Narrow integers currently occupy full i32 lanes in MIR, including slices.
pub(crate) fn widen(ty: &mut AbiType) {
    use AbiType::*;
    match ty {
        I8 | I16 => *ty = I32,
        U8 | U16 => *ty = U32,
        Tuple(items) => items.iter_mut().for_each(widen),
        Slice { elem, .. } | Array(elem, _) | Option(elem) => widen(elem),
        Result { ok, err } => {
            widen(ok);
            widen(err);
        }
        _ => {}
    }
}

// Module validation at the emitter entry point rules out recursive value types.
pub(crate) fn layout(m: &ExportModule, ty: &AbiType) -> TypeLayout {
    use AbiType::*;
    let record = |fields: Vec<(String, &AbiType)>| {
        let mut size = 0;
        let mut align = 1;
        let fields = fields
            .into_iter()
            .map(|(name, ty)| {
                let l = layout(m, ty);
                let offset = round_up(size, l.align);
                size = offset + l.size;
                align = align.max(l.align);
                FieldLayout {
                    name,
                    offset,
                    size: l.size,
                    align: l.align,
                }
            })
            .collect();
        TypeLayout {
            size: round_up(size, align),
            align,
            fields,
            variants: vec![],
            payload_offset: None,
        }
    };
    let payload = match ty {
        Struct(id) => {
            return record(
                m.structs[id.0]
                    .fields
                    .iter()
                    .map(|f| (f.name.clone(), &f.ty))
                    .collect(),
            )
        }
        Array(elem, len) => {
            let l = layout(m, elem);
            return TypeLayout::scalar(l.size.saturating_mul(*len), l.align);
        }
        Tuple(items) => {
            return record(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (format!("_{i}"), t))
                    .collect(),
            )
        }
        Enum(id) => m.enums[id.0]
            .variants
            .iter()
            .filter_map(|v| v.payload.as_ref())
            .map(|t| layout(m, t).size)
            .max()
            .unwrap_or(0),
        Option(inner) => layout(m, inner).size,
        Result { ok, err } => layout(m, ok).size.max(layout(m, err).size),
        _ => return m.layout_unchecked(ty, TargetAbi::WASM32),
    };
    // Matches slime-llvm's { i32 tag, [N x i64] storage } or a lone i32.
    let align = if payload == 0 { 4 } else { 8 };
    TypeLayout {
        size: align + round_up(payload, align),
        align,
        fields: vec![],
        variants: vec![],
        payload_offset: Some(align),
    }
}

fn round_up(size: usize, align: usize) -> usize {
    size.div_ceil(align) * align
}

/// Pairs a linear-memory offset with the DataView accessor for each scalar
/// passed by value. Padding between fields is never passed as an argument.
pub(crate) fn lanes(
    m: &ExportModule,
    ty: &AbiType,
    offset: usize,
    out: &mut Vec<(usize, &'static str)>,
) {
    use AbiType::*;
    let l = layout(m, ty);
    match ty {
        Struct(id) => {
            for (f, field) in m.structs[id.0].fields.iter().zip(l.fields) {
                lanes(m, &f.ty, offset + field.offset, out);
            }
        }
        Array(elem, len) => {
            let stride = layout(m, elem).size;
            for i in 0..*len {
                lanes(m, elem, offset + i * stride, out);
            }
        }
        Tuple(types) => {
            for (t, field) in types.iter().zip(l.fields) {
                lanes(m, t, offset + field.offset, out);
            }
        }
        Vec2 | Vec3 | Vec4 | Mat4 => {
            for i in (0..l.size).step_by(4) {
                out.push((offset + i, "Float32"));
            }
        }
        Enum(_) | Option(_) | Result { .. } => {
            out.push((offset, "Int32"));
            for i in (8..l.size).step_by(8) {
                out.push((offset + i, "BigInt64"));
            }
        }
        F32 => out.push((offset, "Float32")),
        F64 => out.push((offset, "Float64")),
        I64 | U64 => out.push((offset, "BigInt64")),
        Bool => out.push((offset, "Uint8")),
        Void => {}
        _ => out.push((offset, "Int32")),
    }
}
