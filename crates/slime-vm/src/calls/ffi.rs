use crate::patterns::{step_mut, step_ref};

use slime_mir::*;

use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn exec_extern_c_call(
        &mut self,
        eid: ExternFnId,
        args: Vec<Value>,
    ) -> Result<Value, VmError> {
        let ext = self
            .module
            .extern_fns
            .get(eid.index())
            .ok_or_else(|| VmError::Runtime(format!("invalid ExternFnId {:?}", eid)))?;
        if ext.has_mut_ptr() {
            self.extern_c_tainted = true;
        }
        let sym = ext.symbol.clone();
        self.extern_c.call(&sym, &args).map_err(VmError::Runtime)
    }
    pub(crate) fn exec_extern_call_intrinsic(
        &mut self,
        extern_id: ExternFnId,
        ext_modes: &[slime_mir::ExternArgMode],
        args: Vec<Value>,
        span: Span,
    ) -> Result<Value, VmError> {
        let ext = self
            .module
            .extern_fns
            .get(extern_id.index())
            .ok_or_else(|| VmError::Runtime(format!("invalid ExternFnId {extern_id:?}")))?
            .clone();
        if ext.has_mut_ptr() || ext_modes.iter().any(slime_mir::ExternArgMode::is_mut) {
            self.extern_c_tainted = true;
        }
        if args.len() != ext_modes.len() {
            return Err(VmError::Runtime(format!(
                "extern \"c\" `{}` expects {} arg(s), got {}",
                ext.symbol,
                ext_modes.len(),
                args.len()
            )));
        }
        let mut bufs: Vec<Option<Vec<u8>>> = Vec::with_capacity(ext_modes.len());
        for (val, mode) in args.iter().zip(ext_modes) {
            match mode {
                slime_mir::ExternArgMode::Direct => bufs.push(None),
                slime_mir::ExternArgMode::Slice { elem, narrow_bits, .. } => {
                    bufs.push(Some(self.pack_extern_slice(val, elem, *narrow_bits, span)?));
                }
                slime_mir::ExternArgMode::ScalarRef { elem, narrow_bits, .. } => {
                    let inner = match val {
                        Value::Ref(rt) => self.read_ref_target(rt, span)?,
                        other => return Err(VmError::Runtime(format!("expected ref for extern ScalarRef, got {other:?}"))),
                    };
                    bufs.push(Some(encode_extern_value(self.module, &inner, elem, *narrow_bits)?));
                }
            }
        }
        let mut call_vals = Vec::with_capacity(ext_modes.len());
        for (val, slot) in args.iter().zip(bufs.iter_mut()) {
            if let Some(buf) = slot.as_mut() {
                call_vals.push(Value::U64(buf.as_mut_ptr() as usize as u64));
            } else {
                call_vals.push(val.clone());
            }
        }
        let ret = self.extern_c.call(&ext.symbol, &call_vals).map_err(VmError::Runtime)?;
        for ((val, mode), slot) in args.iter().zip(ext_modes).zip(bufs.iter()) {
            let Some(buf) = slot.as_ref() else { continue };
            match mode {
                slime_mir::ExternArgMode::Slice { mutable: true, elem, narrow_bits, .. } => {
                    self.unpack_extern_slice(val, elem, *narrow_bits, buf, span)?;
                }
                slime_mir::ExternArgMode::ScalarRef { mutable: true, elem, narrow_bits, .. } => {
                    let Value::Ref(rt) = val else {
                        return Err(VmError::Runtime("expected ref for mutable extern ScalarRef".into()));
                    };
                    let decoded = decode_extern_value(self.module, buf, elem, *narrow_bits)?;
                    self.mutate_target(rt, span, |root, steps| {
                        *step_mut(root, steps, span)? = decoded;
                        Ok(())
                    })?;
                }
                _ => {}
            }
        }
        Ok(ret)
    }
    pub(crate) fn pack_extern_slice(
        &self,
        val: &Value,
        elem: &Type,
        narrow_bits: Option<u32>,
        span: Span,
    ) -> Result<Vec<u8>, VmError> {
        let (target, start, len) = match val {
            Value::Slice { target, start, len } => (target.clone(), *start, *len),
            Value::Ref(rt) => match self.read_ref_target(rt, span)? {
                Value::Slice { target, start, len } => (target, start, len),
                other => return Err(VmError::Runtime(format!("expected slice for extern call, got {other:?}"))),
            },
            other => return Err(VmError::Runtime(format!("expected slice for extern call, got {other:?}"))),
        };
        let stride = extern_value_byte_size(self.module, elem, narrow_bits)?;
        let mut out = Vec::with_capacity(len.saturating_mul(stride));
        match &target {
            RefTarget::StaticBytes { bytes, .. } => {
                let end = start.checked_add(len).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern slice overflow", span))?;
                let slice = bytes.get(start..end).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern slice out of bounds", span))?;
                out.extend_from_slice(slice);
            }
            other => {
                self.inspect_target(other, span, |root, steps| {
                    let base = step_ref(root, steps, span)?;
                    let end = start.checked_add(len).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern slice overflow", span))?;
                    match base {
                        Value::Table(tbl) => {
                            if end > tbl.len() as usize {
                                return Err(trap(TrapCode::OutOfBounds, "extern buffer slice out of bounds", span));
                            }
                            for i in start..end {
                                out.extend_from_slice(&encode_extern_value(self.module, &tbl.read_row(i), elem, narrow_bits)?);
                            }
                            Ok(())
                        }
                        Value::Array(items) => {
                            let slice = items.get(start..end).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern array slice out of bounds", span))?;
                            for item in slice {
                                out.extend_from_slice(&encode_extern_value(self.module, item, elem, narrow_bits)?);
                            }
                            Ok(())
                        }
                        bad => Err(VmError::Runtime(format!("unsupported extern slice backing {bad:?}"))),
                    }
                })?;
            }
        }
        Ok(out)
    }
    pub(crate) fn unpack_extern_slice(
        &mut self,
        val: &Value,
        elem: &Type,
        narrow_bits: Option<u32>,
        buf: &[u8],
        span: Span,
    ) -> Result<(), VmError> {
        let (target, start, len) = match val {
            Value::Slice { target, start, len } => (target.clone(), *start, *len),
            Value::Ref(rt) => match self.read_ref_target(rt, span)? {
                Value::Slice { target, start, len } => (target, start, len),
                other => return Err(VmError::Runtime(format!("expected mutable slice for extern call, got {other:?}"))),
            },
            other => return Err(VmError::Runtime(format!("expected mutable slice for extern call, got {other:?}"))),
        };
        let stride = extern_value_byte_size(self.module, elem, narrow_bits)?;
        self.mutate_target(&target, span, |root, steps| {
            let base = step_mut(root, steps, span)?;
            let end = start.checked_add(len).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern slice overflow", span))?;
            match base {
                Value::Table(tbl) => {
                    if end > tbl.len() as usize {
                        return Err(trap(TrapCode::OutOfBounds, "extern buffer slice out of bounds", span));
                    }
                    for i in 0..len {
                        let off = i * stride;
                        let v = decode_extern_value(self.module, &buf[off..off + stride], elem, narrow_bits)?;
                        tbl.write_row(start + i, v).map_err(|code| trap(code, "extern buffer writeback", span))?;
                    }
                    Ok(())
                }
                Value::Array(items) => {
                    let slice = items.get_mut(start..end).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern array slice out of bounds", span))?;
                    for (i, slot) in slice.iter_mut().enumerate() {
                        let off = i * stride;
                        *slot = decode_extern_value(self.module, &buf[off..off + stride], elem, narrow_bits)?;
                    }
                    Ok(())
                }
                bad => Err(VmError::Runtime(format!("unsupported mutable extern slice backing {bad:?}"))),
            }
        })
    }
}
pub(crate) fn extern_value_byte_size(module: &Module, elem: &Type, narrow_bits: Option<u32>) -> Result<usize, VmError> {
    match (elem, narrow_bits) {
        (Type::Struct(_), None) | (Type::Array(_, _), None) => {
            slime_mir::layout::type_size_align(module, elem, LayoutRule::Abi)
                .map(|(sz, _)| sz as usize)
                .ok_or_else(|| VmError::Runtime(format!("unsupported extern struct/array layout {elem:?}")))
        }
        _ => extern_elem_byte_size(elem, narrow_bits),
    }
}
pub(crate) fn extern_elem_byte_size(elem: &Type, narrow_bits: Option<u32>) -> Result<usize, VmError> {
    match (elem, narrow_bits) {
        (_, Some(8)) | (Type::Bool, None) => Ok(1),
        (_, Some(16)) => Ok(2),
        (Type::I32 | Type::U32 | Type::F32, None) => Ok(4),
        (Type::I64 | Type::U64 | Type::F64, None) => Ok(8),
        _ => Err(VmError::Runtime(format!("unsupported extern element type {elem:?} (narrow={narrow_bits:?})"))),
    }
}
pub(crate) fn encode_extern_value(module: &Module, val: &Value, elem: &Type, narrow_bits: Option<u32>) -> Result<Vec<u8>, VmError> {
    match (elem, narrow_bits, val) {
        (Type::Struct(sid), None, Value::Struct { fields, .. }) => {
            let layout = slime_mir::layout::compute_struct_layout(module, *sid, LayoutRule::Abi)
                .ok_or_else(|| VmError::Runtime(format!("missing ABI layout for struct {sid:?}")))?;
            let def = &module.structs[sid.index()];
            let mut out = vec![0u8; layout.size as usize];
            for ((fdef, fval), fl) in def.fields.iter().zip(fields.iter()).zip(layout.fields.iter()) {
                let bytes = encode_extern_value(module, fval, &fdef.ty, None)?;
                let off = fl.offset as usize;
                let end = off.checked_add(bytes.len()).filter(|&e| e <= out.len())
                    .ok_or_else(|| VmError::Runtime("extern struct field overflow".into()))?;
                out[off..end].copy_from_slice(&bytes);
            }
            Ok(out)
        }
        (Type::Array(inner, n), None, Value::Array(items)) => {
            let stride = extern_value_byte_size(module, inner, None)?;
            if items.len() != *n as usize {
                return Err(VmError::Runtime("extern array length mismatch".into()));
            }
            let mut out = Vec::with_capacity(stride.saturating_mul(items.len()));
            for item in items {
                out.extend_from_slice(&encode_extern_value(module, item, inner, None)?);
            }
            Ok(out)
        }
        _ => encode_extern_scalar(val, elem, narrow_bits),
    }
}
pub(crate) fn decode_extern_value(module: &Module, bytes: &[u8], elem: &Type, narrow_bits: Option<u32>) -> Result<Value, VmError> {
    match (elem, narrow_bits) {
        (Type::Struct(sid), None) => {
            let layout = slime_mir::layout::compute_struct_layout(module, *sid, LayoutRule::Abi)
                .ok_or_else(|| VmError::Runtime(format!("missing ABI layout for struct {sid:?}")))?;
            if bytes.len() < layout.size as usize {
                return Err(VmError::Runtime(format!("extern struct buffer too short: {} < {}", bytes.len(), layout.size)));
            }
            let def = &module.structs[sid.index()];
            let mut fields = Vec::with_capacity(def.fields.len());
            for (fdef, fl) in def.fields.iter().zip(layout.fields.iter()) {
                let off = fl.offset as usize;
                let end = off.checked_add(fl.size as usize).filter(|&e| e <= bytes.len())
                    .ok_or_else(|| VmError::Runtime("extern struct decode overflow".into()))?;
                fields.push(decode_extern_value(module, &bytes[off..end], &fdef.ty, None)?);
            }
            Ok(Value::Struct { id: *sid, fields })
        }
        (Type::Array(inner, n), None) => {
            let stride = extern_value_byte_size(module, inner, None)?;
            let mut items = Vec::with_capacity(*n as usize);
            for i in 0..*n as usize {
                let off = i.checked_mul(stride).ok_or_else(|| VmError::Runtime("extern array decode overflow".into()))?;
                let end = off.checked_add(stride).filter(|&e| e <= bytes.len())
                    .ok_or_else(|| VmError::Runtime("extern array buffer too short".into()))?;
                items.push(decode_extern_value(module, &bytes[off..end], inner, None)?);
            }
            Ok(Value::Array(items))
        }
        _ => decode_extern_scalar(bytes, elem, narrow_bits),
    }
}
pub(crate) fn encode_extern_scalar(val: &Value, elem: &Type, narrow_bits: Option<u32>) -> Result<Vec<u8>, VmError> {
    match (elem, narrow_bits, val) {
        (Type::U32, Some(8), Value::U32(x)) => Ok(vec![*x as u8]),
        (Type::I32, Some(8), Value::I32(x)) => Ok(vec![*x as i8 as u8]),
        (Type::U32, Some(16), Value::U32(x)) => Ok((*x as u16).to_le_bytes().to_vec()),
        (Type::I32, Some(16), Value::I32(x)) => Ok((*x as i16).to_le_bytes().to_vec()),
        (Type::Bool, None, Value::Bool(b)) => Ok(vec![u8::from(*b)]),
        (Type::I32, None, Value::I32(x)) => Ok(x.to_le_bytes().to_vec()),
        (Type::U32, None, Value::U32(x)) => Ok(x.to_le_bytes().to_vec()),
        (Type::I64, None, Value::I64(x)) => Ok(x.to_le_bytes().to_vec()),
        (Type::U64, None, Value::U64(x)) => Ok(x.to_le_bytes().to_vec()),
        (Type::F32, None, Value::F32(x)) => Ok(x.to_le_bytes().to_vec()),
        (Type::F64, None, Value::F64(x)) => Ok(x.to_le_bytes().to_vec()),
        _ => Err(VmError::Runtime(format!("extern scalar encode mismatch: {elem:?} (narrow={narrow_bits:?}) vs {val:?}"))),
    }
}
pub(crate) fn decode_extern_scalar(bytes: &[u8], elem: &Type, narrow_bits: Option<u32>) -> Result<Value, VmError> {
    let bad = || VmError::Runtime(format!("extern scalar decode mismatch: {elem:?} (narrow={narrow_bits:?}), len={}", bytes.len()));
    match (elem, narrow_bits) {
        (Type::U32, Some(8)) => Ok(Value::U32(u32::from(*bytes.first().ok_or_else(bad)?))),
        (Type::I32, Some(8)) => Ok(Value::I32(i32::from(*bytes.first().ok_or_else(bad)? as i8))),
        (Type::U32, Some(16)) => Ok(Value::U32(u32::from(u16::from_le_bytes(bytes.try_into().map_err(|_| bad())?)))),
        (Type::I32, Some(16)) => Ok(Value::I32(i32::from(i16::from_le_bytes(bytes.try_into().map_err(|_| bad())?)))),
        (Type::Bool, None) => Ok(Value::Bool(*bytes.first().ok_or_else(bad)? != 0)),
        (Type::I32, None) => Ok(Value::I32(i32::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        (Type::U32, None) => Ok(Value::U32(u32::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        (Type::I64, None) => Ok(Value::I64(i64::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        (Type::U64, None) => Ok(Value::U64(u64::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        (Type::F32, None) => Ok(Value::F32(f32::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        (Type::F64, None) => Ok(Value::F64(f64::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        _ => Err(bad()),
    }
}
