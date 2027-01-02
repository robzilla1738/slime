//! Deterministic ABI byte layout calculations and `Value` <-> byte marshalling.
//!
//! Layout rules mirror `slime_mir::layout::type_size_align` under `LayoutRule::Abi`:
//! - `Unit`: size 0, align 1
//! - `Bool`: size 1, align 1 (`0` = false, `1` = true)
//! - `I32`, `U32`, `F32`: size 4, align 4
//! - `I64`, `U64`, `F64`: size 8, align 8
//! - `Vec2`/`Vec3`/`Vec4`: `[f32; N]`, align 4
//! - `Mat4`: column-major `[f32; 16]`, align 4
//! - `Handle(_)`: `{ table_id: u32, slot: u32, gen: u32 }`, size 12, align 4
//! - `Ref`: raw pointer `*mut u8`, size 8, align 8
//! - `Slice`: `{ ptr: *mut u8, len: u64 }`, size 16, align 8
//! - `Func(_)`: `u64` holding `FuncId.0`, size 8, align 8
//! - `Table(_)`: size 24 for dense buffers, 72 for generational tables, align 8 (`u64` opaque runtime table ID at offset 0)
//! - `Struct(id)`: exact `compute_struct_layout(module, id, LayoutRule::Abi)`
//! - `Enum(id)`: `u32` tag at offset 0, aligned variant payload at `align_up(4, max_align.max(4))`

use slime_mir::{
    align_up, compute_struct_layout, ConstValue, EnumId, FuncId, LayoutRule, Module, StructId,
    TrapCode, Type,
};
use slime_vm::{HandleValue, Value};

/// Byte size of a native 64-bit `Type::Slice` header (`{ ptr: *mut T, len: u64 }`).
pub const NATIVE_SLICE_SIZE: u32 = 16;
/// Alignment in bytes of a native 64-bit `Type::Slice` header.
pub const NATIVE_SLICE_ALIGN: u32 = 8;
/// Byte offset of the element base pointer inside a native 64-bit `Type::Slice` header.
pub const NATIVE_SLICE_PTR_OFF: u32 = 0;
/// Byte offset of the `u64` element length inside a native 64-bit `Type::Slice` header.
pub const NATIVE_SLICE_LEN_OFF: u32 = 8;

/// Computed layout information for one enum variant payload.
#[derive(Clone, Debug)]
pub struct EnumVariantLayout {
    /// Byte offsets for each payload field relative to the start of the enum value.
    pub field_offsets: Vec<u32>,
}

/// Complete ABI layout for an enum.
#[derive(Clone, Debug)]
pub struct EnumLayout {
    /// Total enum byte size.
    pub size: u32,
    /// Enum alignment in bytes (at least 4 for the `u32` tag).
    pub align: u32,
    /// Byte offset where variant payload data begins.
    pub payload_offset: u32,
    /// Per-variant payload field layouts.
    pub variants: Vec<EnumVariantLayout>,
}

/// Precomputed layout query helpers for a MIR `Module`.
pub fn type_size_align_abi(module: &Module, ty: &Type) -> Option<(u32, u32)> {
    slime_mir::type_size_align(module, ty, LayoutRule::Abi)
}

/// Returns byte size for a type under `LayoutRule::Abi`, or an error string if invalid.
pub fn type_size_abi(module: &Module, ty: &Type) -> Result<u32, String> {
    type_size_align_abi(module, ty)
        .map(|(s, _)| s)
        .ok_or_else(|| format!("cannot compute ABI size for type {:?}", ty))
}

/// Computes ABI field offsets for a struct.
pub fn struct_field_offset(module: &Module, sid: StructId, field_idx: u32) -> Option<(u32, Type)> {
    let def = module.structs.get(sid.index())?;
    let field = def.fields.get(field_idx as usize)?;
    let layout = compute_struct_layout(module, sid, LayoutRule::Abi)?;
    let fl = layout.fields.get(field_idx as usize)?;
    Some((fl.offset, field.ty.clone()))
}

/// Computes ABI field offset for a tuple element.
pub fn tuple_field_offset(module: &Module, elems: &[Type], field_idx: u32) -> Option<(u32, Type)> {
    let target = field_idx as usize;
    if target >= elems.len() {
        return None;
    }
    let mut offset = 0u32;
    for (idx, ty) in elems.iter().enumerate() {
        let (size, align) = type_size_align_abi(module, ty)?;
        offset = align_up(offset, align);
        if idx == target {
            return Some((offset, ty.clone()));
        }
        offset = offset.checked_add(size)?;
    }
    None
}

/// Computes exact ABI layout for an enum (tag + aligned variant payloads).
pub fn compute_enum_layout(module: &Module, eid: EnumId) -> Option<EnumLayout> {
    let def = module.enums.get(eid.index())?;
    let (size, align) = type_size_align_abi(module, &Type::Enum(eid))?;
    let payload_offset = align_up(4, align);
    let mut variants = Vec::with_capacity(def.variants.len());
    for v in &def.variants {
        let mut off = payload_offset;
        let mut field_offsets = Vec::with_capacity(v.payload.len());
        for p in &v.payload {
            let (ps, pa) = type_size_align_abi(module, p)?;
            off = align_up(off, pa);
            field_offsets.push(off);
            off = off.checked_add(ps)?;
        }
        variants.push(EnumVariantLayout { field_offsets });
    }
    Some(EnumLayout {
        size,
        align,
        payload_offset,
        variants,
    })
}

/// Returns the ABI element stride for `Array(elem, _)`.
pub fn array_elem_stride(module: &Module, elem: &Type) -> Option<u32> {
    let (size, align) = type_size_align_abi(module, elem)?;
    Some(align_up(size, align))
}

/// Returns `true` if values of `ty` are passed directly in a single `u64` argument slot
/// rather than by pointer to a caller-allocated copy.
pub fn is_direct_arg_type(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Unit
            | Type::Bool
            | Type::I32
            | Type::I64
            | Type::U32
            | Type::U64
            | Type::F32
            | Type::F64
            | Type::Ref { .. }
            | Type::Func(_)
            | Type::Table(_)
            | Type::Columns(_)
    )
}

/// Returns the minimum non-zero stack slot size needed to hold `ty`.
pub fn stack_slot_size(module: &Module, ty: &Type) -> Result<u32, String> {
    let sz = type_size_abi(module, ty)?;
    Ok(sz.max(1))
}

/// Returns `true` if `ty` directly or transitively contains a `Type::Table` handle.
pub fn type_contains_table(module: &Module, ty: &Type) -> bool {
    type_contains_table_inner(module, ty, &mut Vec::new())
}

fn type_contains_table_inner(module: &Module, ty: &Type, visiting: &mut Vec<(bool, u32)>) -> bool {
    match ty {
        Type::Table(_) | Type::Columns(_) => true,
        Type::Tuple(elems) => elems
            .iter()
            .any(|e| type_contains_table_inner(module, e, visiting)),
        Type::Array(elem, _) => type_contains_table_inner(module, elem, visiting),
        Type::Struct(sid) => {
            let key = (false, sid.0);
            if visiting.contains(&key) {
                return false;
            }
            let Some(def) = module.structs.get(sid.index()) else {
                return false;
            };
            visiting.push(key);
            let res = def
                .fields
                .iter()
                .any(|f| type_contains_table_inner(module, &f.ty, visiting));
            visiting.pop();
            res
        }
        Type::Enum(eid) => {
            let key = (true, eid.0);
            if visiting.contains(&key) {
                return false;
            }
            let Some(def) = module.enums.get(eid.index()) else {
                return false;
            };
            visiting.push(key);
            let res = def.variants.iter().any(|v| {
                v.payload
                    .iter()
                    .any(|p| type_contains_table_inner(module, p, visiting))
            });
            visiting.pop();
            res
        }
        _ => false,
    }
}

/// Owned collection handles occupy separate host namespaces. References, slices
/// and user-visible row handles never confer ownership of a collection.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CollectionHandle {
    Table(u64),
    Columns(u64),
}

// Compute offsets once for all rows. Only the active variant of a given row
// owns its payload. A different variant can have an integer in the same slot.
pub(crate) enum CollectionSlot {
    Table(u32),
    Columns(u32),
    Variant(u32, Vec<Vec<CollectionSlot>>),
}

impl CollectionSlot {
    pub(crate) fn collect(&self, row: &[u8], out: &mut Vec<CollectionHandle>) -> Result<(), TrapCode> {
        match self {
            Self::Table(offset) => out.push(CollectionHandle::Table(read_u64(row, *offset as usize)?)),
            Self::Columns(offset) => out.push(CollectionHandle::Columns(read_u64(row, *offset as usize)?)),
            Self::Variant(offset, variants) => {
                let tag = read_u32(row, *offset as usize)?;
                for slot in variants.get(tag as usize).ok_or(TrapCode::InvalidEnumTag)? {
                    slot.collect(row, out)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn rewrite(
        &self,
        row: &mut [u8],
        remap: &std::collections::HashMap<CollectionHandle, u64>,
    ) -> Result<(), TrapCode> {
        match self {
            Self::Table(offset) | Self::Columns(offset) => {
                let off = *offset as usize;
                let id = read_u64(row, off)?;
                if id == 0 {
                    return Ok(());
                }
                let key = if matches!(self, Self::Table(_)) {
                    CollectionHandle::Table(id)
                } else {
                    CollectionHandle::Columns(id)
                };
                let new_id = remap.get(&key).copied().ok_or(TrapCode::StaleHandle)?;
                write_slice(row, off, &new_id.to_ne_bytes()).map_err(|_| TrapCode::Panic)
            }
            Self::Variant(offset, variants) => {
                let tag = read_u32(row, *offset as usize)?;
                for slot in variants.get(tag as usize).ok_or(TrapCode::InvalidEnumTag)? {
                    slot.rewrite(row, remap)?;
                }
                Ok(())
            }
        }
    }
}

/// Recursively collects byte offsets of all `Type::Table` handles embedded in non-enum `ty`.
pub fn collect_table_offsets(module: &Module, ty: &Type, base: u32, out: &mut Vec<u32>) {
    let mut slots = Vec::new();
    collection_slots(module, ty, base, &mut slots);
    out.extend(slots.into_iter().filter_map(|slot| match slot {
        CollectionSlot::Table(offset) => Some(offset),
        _ => None,
    }));
}

pub(crate) fn collection_slots(module: &Module, ty: &Type, base: u32, out: &mut Vec<CollectionSlot>) {
    match ty {
        Type::Table(_) => out.push(CollectionSlot::Table(base)),
        Type::Columns(_) => out.push(CollectionSlot::Columns(base)),
        Type::Enum(eid) if type_contains_table(module, ty) => {
            if let (Some(def), Some(layout)) = (
                module.enums.get(eid.index()),
                compute_enum_layout(module, *eid),
            ) {
                let mut variants = Vec::with_capacity(def.variants.len());
                for (variant, offsets) in def.variants.iter().zip(layout.variants) {
                    let mut slots = Vec::new();
                    for (field, off) in variant.payload.iter().zip(offsets.field_offsets) {
                        collection_slots(module, field, base + off, &mut slots);
                    }
                    variants.push(slots);
                }
                out.push(CollectionSlot::Variant(base, variants));
            }
        }
        Type::Struct(sid) => {
            if let (Some(def), Some(layout)) = (
                module.structs.get(sid.index()),
                compute_struct_layout(module, *sid, LayoutRule::Abi),
            ) {
                for (f, fl) in def.fields.iter().zip(layout.fields.iter()) {
                    collection_slots(module, &f.ty, base + fl.offset, out);
                }
            }
        }
        Type::Tuple(elems) => {
            let mut off = 0u32;
            for elem in elems {
                if let Some((s, a)) = type_size_align_abi(module, elem) {
                    off = align_up(off, a);
                    collection_slots(module, elem, base + off, out);
                    off = off.saturating_add(s);
                }
            }
        }
        Type::Array(elem, len) if type_contains_table(module, elem) => {
            if let Some(stride) = array_elem_stride(module, elem) {
                for i in 0..*len {
                    collection_slots(module, elem, base + i * stride, out);
                }
            }
        }
        _ => {}
    }
}

/// Encodes a `ConstValue` into ABI bytes of exact size `type_size_abi(module, &c.ty())`.
pub fn write_const_bytes(c: &ConstValue, dst: &mut [u8]) -> Result<(), String> {
    match c {
        ConstValue::Unit => Ok(()),
        ConstValue::Bool(b) => write_slice(dst, 0, &[u8::from(*b)]),
        ConstValue::I32(x) => write_slice(dst, 0, &x.to_ne_bytes()),
        ConstValue::I64(x) => write_slice(dst, 0, &x.to_ne_bytes()),
        ConstValue::U32(x) => write_slice(dst, 0, &x.to_ne_bytes()),
        ConstValue::U64(x) => write_slice(dst, 0, &x.to_ne_bytes()),
        ConstValue::F32(x) => write_slice(dst, 0, &x.to_bits().to_ne_bytes()),
        ConstValue::F64(x) => write_slice(dst, 0, &x.to_bits().to_ne_bytes()),
        ConstValue::Vec2(v) => write_f32_array(dst, v),
        ConstValue::Vec3(v) => write_f32_array(dst, v),
        ConstValue::Vec4(v) => write_f32_array(dst, v),
        ConstValue::Mat4(m) => write_f32_array(dst, m),
    }
}

/// Writes the default zero/struct-default representation of `ty` into `dst`,
/// matching `slime_vm`'s `default_value` behavior.
pub fn write_default_bytes(module: &Module, ty: &Type, dst: &mut [u8]) -> Result<(), String> {
    dst.fill(0);
    if let Type::Struct(sid) = ty {
        let def = module
            .structs
            .get(sid.index())
            .ok_or_else(|| format!("unknown struct {:?}", sid))?;
        let layout = compute_struct_layout(module, *sid, LayoutRule::Abi)
            .ok_or_else(|| format!("cannot lay out struct {:?}", sid))?;
        for (f, fl) in def.fields.iter().zip(layout.fields.iter()) {
            let start = fl.offset as usize;
            let end = start + fl.size as usize;
            let slice = dst
                .get_mut(start..end)
                .ok_or_else(|| "default bytes slice out of bounds".to_string())?;
            if let Some(ref dv) = f.default_value {
                write_const_bytes(dv, slice)?;
            } else {
                write_default_bytes(module, &f.ty, slice)?;
            }
        }
    } else if let Type::Array(elem, len) = ty {
        let stride = array_elem_stride(module, elem)
            .ok_or_else(|| format!("cannot compute array stride for {:?}", elem))?
            as usize;
        let esize = type_size_abi(module, elem)? as usize;
        for i in 0..(*len as usize) {
            let start = i * stride;
            let end = start + esize;
            let slice = dst
                .get_mut(start..end)
                .ok_or_else(|| "array default slice out of bounds".to_string())?;
            write_default_bytes(module, elem, slice)?;
        }
    } else if let Type::Tuple(elems) = ty {
        let mut off = 0u32;
        for elem in elems {
            let (s, a) = type_size_align_abi(module, elem)
                .ok_or_else(|| format!("cannot lay out tuple element {:?}", elem))?;
            off = align_up(off, a);
            let start = off as usize;
            let end = start + s as usize;
            let slice = dst
                .get_mut(start..end)
                .ok_or_else(|| "tuple default slice out of bounds".to_string())?;
            write_default_bytes(module, elem, slice)?;
            off = off.checked_add(s).ok_or_else(|| "tuple offset overflow".to_string())?;
        }
    }
    Ok(())
}

/// Encodes a `slime_vm::Value` into ABI bytes in `dst`, registering any embedded
/// `Value::Table` instances via `register_table`.
pub fn marshal_value(
    module: &Module,
    ty: &Type,
    val: &Value,
    dst: &mut [u8],
    register_table: &mut impl FnMut(&slime_vm::TableInstance) -> Result<u64, TrapCode>,
) -> Result<(), TrapCode> {
    marshal_value_with_cols(
        module,
        ty,
        val,
        dst,
        register_table,
        &mut |_, _| Err(TrapCode::Panic),
    )
}

pub(crate) fn marshal_value_with_cols(
    module: &Module,
    ty: &Type,
    val: &Value,
    dst: &mut [u8],
    register_table: &mut impl FnMut(&slime_vm::TableInstance) -> Result<u64, TrapCode>,
    register_columns: &mut impl FnMut(&Type, &slime_vm::ColumnsInstance) -> Result<u64, TrapCode>,
) -> Result<(), TrapCode> {
    marshal_fields(module, ty, val, dst, register_table, register_columns, false)
}

/// Program-owned rows store nested collections as opaque handles, never
/// cloned VM buffers. Keep the handle representation private to JIT rows.
pub(crate) fn encode_row(module: &Module, ty: &Type, val: &Value, dst: &mut [u8]) -> Result<(), TrapCode> {
    marshal_fields(module, ty, val, dst, &mut |_| Err(TrapCode::Panic), &mut |_, _| Err(TrapCode::Panic), true)
}

fn marshal_fields(
    module: &Module,
    ty: &Type,
    val: &Value,
    dst: &mut [u8],
    register_table: &mut impl FnMut(&slime_vm::TableInstance) -> Result<u64, TrapCode>,
    register_columns: &mut impl FnMut(&Type, &slime_vm::ColumnsInstance) -> Result<u64, TrapCode>,
    handles: bool,
) -> Result<(), TrapCode> {
    match (ty, val) {
        (Type::Unit, Value::Unit) => Ok(()),
        (Type::Bool, Value::Bool(b)) => write_slice(dst, 0, &[u8::from(*b)]).map_err(|_| TrapCode::Panic),
        (Type::I32, Value::I32(x)) => write_slice(dst, 0, &x.to_ne_bytes()).map_err(|_| TrapCode::Panic),
        (Type::I64, Value::I64(x)) => write_slice(dst, 0, &x.to_ne_bytes()).map_err(|_| TrapCode::Panic),
        (Type::U32, Value::U32(x)) => write_slice(dst, 0, &x.to_ne_bytes()).map_err(|_| TrapCode::Panic),
        (Type::U64, Value::U64(x)) => write_slice(dst, 0, &x.to_ne_bytes()).map_err(|_| TrapCode::Panic),
        (Type::F32, Value::F32(x)) => {
            write_slice(dst, 0, &x.to_bits().to_ne_bytes()).map_err(|_| TrapCode::Panic)
        }
        (Type::F64, Value::F64(x)) => {
            write_slice(dst, 0, &x.to_bits().to_ne_bytes()).map_err(|_| TrapCode::Panic)
        }
        (Type::Vec2, Value::Vec2(v)) => write_f32_array(dst, v).map_err(|_| TrapCode::Panic),
        (Type::Vec3, Value::Vec3(v)) => write_f32_array(dst, v).map_err(|_| TrapCode::Panic),
        (Type::Vec4, Value::Vec4(v)) => write_f32_array(dst, v).map_err(|_| TrapCode::Panic),
        (Type::Mat4, Value::Mat4(m)) => write_f32_array(dst, m).map_err(|_| TrapCode::Panic),
        (Type::Handle(_), Value::Handle(h)) => {
            write_slice(dst, 0, &h.table_id.to_ne_bytes()).map_err(|_| TrapCode::Panic)?;
            write_slice(dst, 4, &h.slot.to_ne_bytes()).map_err(|_| TrapCode::Panic)?;
            write_slice(dst, 8, &h.gen.to_ne_bytes()).map_err(|_| TrapCode::Panic)
        }
        (Type::Func(_), Value::Func(fid)) => {
            write_slice(dst, 0, &(fid.0 as u64).to_ne_bytes()).map_err(|_| TrapCode::Panic)
        }
        (Type::Table(_) | Type::Columns(_), Value::U64(id)) if handles => {
            dst.fill(0);
            write_slice(dst, 0, &id.to_ne_bytes()).map_err(|_| TrapCode::Panic)
        }
        (Type::Table(_), Value::Table(tbl)) => {
            dst.fill(0);
            let id = register_table(tbl)?;
            write_slice(dst, 0, &id.to_ne_bytes()).map_err(|_| TrapCode::Panic)
        }
        (Type::Columns(etid), Value::Columns(cols)) => {
            dst.fill(0);
            let elem_ty = module
                .table_types
                .get(etid.index())
                .map(|d| d.elem_ty.clone())
                .ok_or(TrapCode::Panic)?;
            let id = register_columns(&elem_ty, cols)?;
            write_slice(dst, 0, &id.to_ne_bytes()).map_err(|_| TrapCode::Panic)
        }
        (Type::Struct(sid), Value::Struct { id, fields }) if sid == id => {
            let def = module.structs.get(sid.index()).ok_or(TrapCode::Panic)?;
            let layout = compute_struct_layout(module, *sid, LayoutRule::Abi).ok_or(TrapCode::Panic)?;
            if fields.len() != def.fields.len() {
                return Err(TrapCode::Panic);
            }
            dst.fill(0);
            for ((fv, fd), fl) in fields.iter().zip(def.fields.iter()).zip(layout.fields.iter()) {
                let start = fl.offset as usize;
                let end = start + fl.size as usize;
                let slice = dst.get_mut(start..end).ok_or(TrapCode::Panic)?;
                marshal_fields(module, &fd.ty, fv, slice, register_table, register_columns, handles)?;
            }
            Ok(())
        }
        (Type::Enum(eid), Value::Enum { id, variant, payload }) if eid == id => {
            let def = module.enums.get(eid.index()).ok_or(TrapCode::Panic)?;
            let layout = compute_enum_layout(module, *eid).ok_or(TrapCode::InvalidEnumTag)?;
            let vdef = def.variants.get(*variant as usize).ok_or(TrapCode::InvalidEnumTag)?;
            let vlay = layout.variants.get(*variant as usize).ok_or(TrapCode::InvalidEnumTag)?;
            if payload.len() != vdef.payload.len() {
                return Err(TrapCode::Panic);
            }
            dst.fill(0);
            write_slice(dst, 0, &variant.to_ne_bytes()).map_err(|_| TrapCode::Panic)?;
            for ((pv, pty), &off) in payload
                .iter()
                .zip(vdef.payload.iter())
                .zip(vlay.field_offsets.iter())
            {
                let psize = type_size_abi(module, pty).map_err(|_| TrapCode::Panic)? as usize;
                let start = off as usize;
                let end = start + psize;
                let slice = dst.get_mut(start..end).ok_or(TrapCode::Panic)?;
                marshal_fields(module, pty, pv, slice, register_table, register_columns, handles)?;
            }
            Ok(())
        }
        (Type::Tuple(elems), Value::Tuple(vals)) if elems.len() == vals.len() => {
            dst.fill(0);
            let mut off = 0u32;
            for (ety, ev) in elems.iter().zip(vals.iter()) {
                let (s, a) = type_size_align_abi(module, ety).ok_or(TrapCode::Panic)?;
                off = align_up(off, a);
                let start = off as usize;
                let end = start + s as usize;
                let slice = dst.get_mut(start..end).ok_or(TrapCode::Panic)?;
                marshal_fields(module, ety, ev, slice, register_table, register_columns, handles)?;
                off = off.checked_add(s).ok_or(TrapCode::OutOfMemory)?;
            }
            Ok(())
        }
        (Type::Array(elem, len), Value::Array(vals)) if vals.len() == *len as usize => {
            dst.fill(0);
            let stride = array_elem_stride(module, elem).ok_or(TrapCode::Panic)? as usize;
            let esize = type_size_abi(module, elem).map_err(|_| TrapCode::Panic)? as usize;
            for (i, ev) in vals.iter().enumerate() {
                let start = i * stride;
                let end = start + esize;
                let slice = dst.get_mut(start..end).ok_or(TrapCode::Panic)?;
                marshal_fields(module, elem, ev, slice, register_table, register_columns, handles)?;
            }
            Ok(())
        }
        _ => Err(TrapCode::Panic),
    }
}

/// Decodes ABI bytes in `src` into a `slime_vm::Value`, resolving any embedded
/// `Type::Table` handles via `fetch_table`.
pub fn unmarshal_value(
    module: &Module,
    ty: &Type,
    src: &[u8],
    fetch_table: &impl Fn(u64) -> Option<slime_vm::TableInstance>,
) -> Result<Value, TrapCode> {
    unmarshal_value_with_slices(module, ty, src, fetch_table, &|_| None, &|_, _| None)
}

pub(crate) fn unmarshal_value_with_cols(
    module: &Module,
    ty: &Type,
    src: &[u8],
    fetch_table: &impl Fn(u64) -> Option<slime_vm::TableInstance>,
    fetch_columns: &impl Fn(u64) -> Option<slime_vm::ColumnsInstance>,
) -> Result<Value, TrapCode> {
    unmarshal_value_with_slices(module, ty, src, fetch_table, fetch_columns, &|_, _| None)
}

pub(crate) fn unmarshal_value_with_slices(
    module: &Module,
    ty: &Type,
    src: &[u8],
    fetch_table: &impl Fn(u64) -> Option<slime_vm::TableInstance>,
    fetch_columns: &impl Fn(u64) -> Option<slime_vm::ColumnsInstance>,
    fetch_slice: &impl Fn(u64, u64) -> Option<Value>,
) -> Result<Value, TrapCode> {
    decode_fields(module, ty, src, &|id| fetch_table(id).map(Value::Table),
        &|id| fetch_columns(id).map(Value::Columns), fetch_slice)
}

/// Decode the shallow ABI representation; backing storage stays registered
/// with the same host until moved out, compacted away, or dropped.
pub(crate) fn decode_row(module: &Module, ty: &Type, src: &[u8]) -> Result<Value, TrapCode> {
    decode_fields(module, ty, src, &|id| Some(Value::U64(id)), &|id| Some(Value::U64(id)), &|_, _| None)
}

fn decode_fields(
    module: &Module,
    ty: &Type,
    src: &[u8],
    fetch_table: &impl Fn(u64) -> Option<Value>,
    fetch_columns: &impl Fn(u64) -> Option<Value>,
    fetch_slice: &impl Fn(u64, u64) -> Option<Value>,
) -> Result<Value, TrapCode> {
    match ty {
        Type::Unit => Ok(Value::Unit),
        Type::Bool => Ok(Value::Bool(*src.first().ok_or(TrapCode::Panic)? != 0)),
        Type::I32 => Ok(Value::I32(read_i32(src, 0)?)),
        Type::I64 => Ok(Value::I64(read_i64(src, 0)?)),
        Type::U32 => Ok(Value::U32(read_u32(src, 0)?)),
        Type::U64 => Ok(Value::U64(read_u64(src, 0)?)),
        Type::F32 => Ok(Value::F32(f32::from_bits(read_u32(src, 0)?))),
        Type::F64 => Ok(Value::F64(f64::from_bits(read_u64(src, 0)?))),
        Type::Vec2 => Ok(Value::Vec2([read_f32(src, 0)?, read_f32(src, 4)?])),
        Type::Vec3 => Ok(Value::Vec3([
            read_f32(src, 0)?,
            read_f32(src, 4)?,
            read_f32(src, 8)?,
        ])),
        Type::Vec4 => Ok(Value::Vec4([
            read_f32(src, 0)?,
            read_f32(src, 4)?,
            read_f32(src, 8)?,
            read_f32(src, 12)?,
        ])),
        Type::Mat4 => {
            let mut m = [0.0f32; 16];
            for (i, slot) in m.iter_mut().enumerate() {
                *slot = read_f32(src, i * 4)?;
            }
            Ok(Value::Mat4(m))
        }
        Type::Handle(_) => Ok(Value::Handle(HandleValue {
            table_id: read_u32(src, 0)?,
            slot: read_u32(src, 4)?,
            gen: read_u32(src, 8)?,
        })),
        Type::Func(_) => Ok(Value::Func(FuncId(read_u64(src, 0)? as u32))),
        Type::Table(_) => fetch_table(read_u64(src, 0)?).ok_or(TrapCode::StaleHandle),
        Type::Columns(_) => fetch_columns(read_u64(src, 0)?).ok_or(TrapCode::StaleHandle),
        Type::Struct(sid) => {
            let def = module.structs.get(sid.index()).ok_or(TrapCode::Panic)?;
            let layout = compute_struct_layout(module, *sid, LayoutRule::Abi).ok_or(TrapCode::Panic)?;
            let mut fields = Vec::with_capacity(def.fields.len());
            for (fd, fl) in def.fields.iter().zip(layout.fields.iter()) {
                let start = fl.offset as usize;
                let end = start + fl.size as usize;
                let slice = src.get(start..end).ok_or(TrapCode::Panic)?;
                fields.push(decode_fields(module, &fd.ty, slice, fetch_table, fetch_columns, fetch_slice)?);
            }
            Ok(Value::Struct { id: *sid, fields })
        }
        Type::Enum(eid) => {
            let def = module.enums.get(eid.index()).ok_or(TrapCode::Panic)?;
            let layout = compute_enum_layout(module, *eid).ok_or(TrapCode::InvalidEnumTag)?;
            let variant = read_u32(src, 0)?;
            let vdef = def
                .variants
                .get(variant as usize)
                .ok_or(TrapCode::InvalidEnumTag)?;
            let vlay = layout
                .variants
                .get(variant as usize)
                .ok_or(TrapCode::InvalidEnumTag)?;
            let mut payload = Vec::with_capacity(vdef.payload.len());
            for (pty, &off) in vdef.payload.iter().zip(vlay.field_offsets.iter()) {
                let psize = type_size_abi(module, pty).map_err(|_| TrapCode::Panic)? as usize;
                let start = off as usize;
                let end = start + psize;
                let slice = src.get(start..end).ok_or(TrapCode::Panic)?;
                payload.push(decode_fields(module, pty, slice, fetch_table, fetch_columns, fetch_slice)?);
            }
            Ok(Value::Enum {
                id: *eid,
                variant,
                payload,
            })
        }
        Type::Tuple(elems) => {
            let mut vals = Vec::with_capacity(elems.len());
            let mut off = 0u32;
            for ety in elems {
                let (s, a) = type_size_align_abi(module, ety).ok_or(TrapCode::Panic)?;
                off = align_up(off, a);
                let start = off as usize;
                let end = start + s as usize;
                let slice = src.get(start..end).ok_or(TrapCode::Panic)?;
                vals.push(decode_fields(module, ety, slice, fetch_table, fetch_columns, fetch_slice)?);
                off = off.checked_add(s).ok_or(TrapCode::OutOfMemory)?;
            }
            Ok(Value::Tuple(vals))
        }
        Type::Array(elem, len) => {
            let stride = array_elem_stride(module, elem).ok_or(TrapCode::Panic)? as usize;
            let esize = type_size_abi(module, elem).map_err(|_| TrapCode::Panic)? as usize;
            let mut vals = Vec::with_capacity(*len as usize);
            for i in 0..(*len as usize) {
                let start = i * stride;
                let end = start + esize;
                let slice = src.get(start..end).ok_or(TrapCode::Panic)?;
                vals.push(decode_fields(module, elem, slice, fetch_table, fetch_columns, fetch_slice)?);
            }
            Ok(Value::Array(vals))
        }
        Type::Slice { mutable: false, elem } if **elem == Type::U32 => {
            let ptr = read_u64(src, NATIVE_SLICE_PTR_OFF as usize)?;
            let len = read_u64(src, NATIVE_SLICE_LEN_OFF as usize)?;
            fetch_slice(ptr, len).ok_or(TrapCode::OutOfBounds)
        }
        Type::Ref { .. } | Type::Slice { .. } | Type::ColumnsView { .. } => Err(TrapCode::Panic),
    }
}

/// Encodes a scalar `Value` into a single `u64` argument slot for the uniform JIT ABI.
pub fn encode_direct_arg(ty: &Type, val: &Value) -> Result<u64, TrapCode> {
    match (ty, val) {
        (Type::Unit, Value::Unit) => Ok(0),
        (Type::Bool, Value::Bool(b)) => Ok(u64::from(*b)),
        (Type::I32, Value::I32(x)) => Ok((*x as u32) as u64),
        (Type::U32, Value::U32(x)) => Ok(*x as u64),
        (Type::I64, Value::I64(x)) => Ok(*x as u64),
        (Type::U64, Value::U64(x)) => Ok(*x),
        (Type::F32, Value::F32(x)) => Ok(x.to_bits() as u64),
        (Type::F64, Value::F64(x)) => Ok(x.to_bits()),
        (Type::Func(_), Value::Func(fid)) => Ok(fid.0 as u64),
        _ => Err(TrapCode::Panic),
    }
}

fn write_slice(dst: &mut [u8], off: usize, bytes: &[u8]) -> Result<(), String> {
    let dst_len = dst.len();
    let end = off.checked_add(bytes.len()).ok_or_else(|| "offset overflow".to_string())?;
    let slot = dst
        .get_mut(off..end)
        .ok_or_else(|| format!("write out of bounds ({}..{} in {})", off, end, dst_len))?;
    slot.copy_from_slice(bytes);
    Ok(())
}

fn write_f32_array(dst: &mut [u8], vals: &[f32]) -> Result<(), String> {
    for (i, &f) in vals.iter().enumerate() {
        write_slice(dst, i * 4, &f.to_bits().to_ne_bytes())?;
    }
    Ok(())
}

fn read_bytes<const N: usize>(src: &[u8], off: usize) -> Result<[u8; N], TrapCode> {
    let end = off.checked_add(N).ok_or(TrapCode::Panic)?;
    let slice = src.get(off..end).ok_or(TrapCode::Panic)?;
    let mut out = [0u8; N];
    out.copy_from_slice(slice);
    Ok(out)
}

fn read_u32(src: &[u8], off: usize) -> Result<u32, TrapCode> {
    Ok(u32::from_ne_bytes(read_bytes::<4>(src, off)?))
}

fn read_i32(src: &[u8], off: usize) -> Result<i32, TrapCode> {
    Ok(i32::from_ne_bytes(read_bytes::<4>(src, off)?))
}

fn read_u64(src: &[u8], off: usize) -> Result<u64, TrapCode> {
    Ok(u64::from_ne_bytes(read_bytes::<8>(src, off)?))
}

fn read_i64(src: &[u8], off: usize) -> Result<i64, TrapCode> {
    Ok(i64::from_ne_bytes(read_bytes::<8>(src, off)?))
}

fn read_f32(src: &[u8], off: usize) -> Result<f32, TrapCode> {
    Ok(f32::from_bits(read_u32(src, off)?))
}
