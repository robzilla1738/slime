//! LLVM wasm32 conventions for modules generated from Slime MIR.
//! The generic C wrapper uses a different, indirect calling convention.
use crate::abi::{AbiError, AbiType, ExportModule, FieldLayout, TargetAbi, TypeLayout};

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
pub(crate) fn checked_layout(m: &ExportModule, ty: &AbiType) -> Result<TypeLayout, AbiError> {
    use AbiType::*;
    let ov = |detail: String| crate::abi::AbiError::LayoutOverflow { detail };
    let record = |fields: Vec<(String, &AbiType)>| -> std::result::Result<TypeLayout, crate::abi::AbiError> {
        let mut size = 0usize;
        let mut align = 1usize;
        let mut out_fields = Vec::with_capacity(fields.len());
        for (name, ty) in fields {
            let l = checked_layout(m, ty)?;
            let offset = checked_round_up(size, l.align)
                .ok_or_else(|| ov(format!("wasm32 record field `{name}` alignment overflow")))?;
            size = offset
                .checked_add(l.size)
                .ok_or_else(|| ov(format!("wasm32 record field `{name}` size overflow")))?;
            align = align.max(l.align);
            out_fields.push(FieldLayout {
                name,
                offset,
                size: l.size,
                align: l.align,
            });
        }
        let total = checked_round_up(size, align)
            .ok_or_else(|| ov("wasm32 record total size overflow".to_owned()))?;
        if u32::try_from(total).is_err() {
            return Err(ov(format!("wasm32 record size {total} exceeds u32::MAX")));
        }
        Ok(TypeLayout {
            size: total,
            align,
            fields: out_fields,
            variants: vec![],
            payload_offset: None,
        })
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
            let l = checked_layout(m, elem)?;
            let total = l
                .size
                .checked_mul(*len)
                .ok_or_else(|| ov(format!("wasm32 array of {len} x {} bytes overflows", l.size)))?;
            if u32::try_from(total).is_err() {
                return Err(ov(format!("wasm32 array size {total} exceeds u32::MAX")));
            }
            return Ok(TypeLayout::scalar(total, l.align));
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
        Enum(id) => {
            let mut max_p = 0usize;
            for v in &m.enums[id.0].variants {
                if let Some(t) = &v.payload {
                    max_p = max_p.max(checked_layout(m, t)?.size);
                }
            }
            max_p
        }
        Option(inner) => checked_layout(m, inner)?.size,
        Result { ok, err } => checked_layout(m, ok)?.size.max(checked_layout(m, err)?.size),
        _ => return m.layout_of(ty, TargetAbi::WASM32),
    };
    // Matches slime-llvm's { i32 tag, [N x i64] storage } or a lone i32.
    let align = if payload == 0 { 4 } else { 8 };
    let padded = checked_round_up(payload, align)
        .ok_or_else(|| ov("wasm32 enum payload rounding overflow".to_owned()))?;
    let total = align
        .checked_add(padded)
        .ok_or_else(|| ov("wasm32 enum total size overflow".to_owned()))?;
    if u32::try_from(total).is_err() {
        return Err(ov(format!("wasm32 enum size {total} exceeds u32::MAX")));
    }
    Ok(TypeLayout {
        size: total,
        align,
        fields: vec![],
        variants: vec![],
        payload_offset: Some(align),
    })
}

pub(crate) fn layout(m: &ExportModule, ty: &AbiType) -> TypeLayout {
    checked_layout(m, ty).unwrap_or_else(|e| panic!("invalid wasm32 layout: {e}"))
}

fn checked_round_up(size: usize, align: usize) -> Option<usize> {
    if align == 0 || !align.is_power_of_two() {
        return None;
    }
    size.checked_add(align - 1).map(|v| v & !(align - 1))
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
