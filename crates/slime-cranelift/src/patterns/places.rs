//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    types, InstBuilder, MemFlagsData, Value as ClValue,
};
use slime_mir::{
    LocalId, Operand, Place, Projection, Span, TrapCode, TrapOperandKind, Type,
};

use crate::layout::{
    array_elem_stride, compute_enum_layout, stack_slot_size,
    struct_field_offset, tuple_field_offset,
    type_size_align_abi,
};
use crate::shadow::{AccessMode, SlotAction};


use crate::lower::*;

impl<'a, 'f> FnLowerer<'a, 'f> {
    /// Computes address and MIR type of `place`, emitting bounds/tag/null-deref checks.
    pub(crate) fn compute_place_addr(&mut self, place: &Place, span: Span) -> Result<(ClValue, Type), String> {
        let local_decl = self
            .func
            .locals
            .get(place.local.index())
            .ok_or_else(|| format!("invalid local {:?}", place.local))?;
        let mut cur_ty = local_decl.ty.clone();
        if let Some(index) = place.local.index().checked_sub(self.local_slots.len()) {
            let base = self.edit_base.ok_or("missing edit input block")?;
            let offset = (index as i64) * 8;
            let addr = self.builder.ins().iadd_imm_s(base, offset);
            return Ok((addr, cur_ty));
        }
        let mut addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[place.local.index()], 0);
        let mut active_variant: Option<u32> = None;

        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    let inner = match cur_ty {
                        Type::Ref { inner, .. } => *inner,
                        _ => return Err(format!("Deref on non-ref type {:?}", cur_ty)),
                    };
                    let loaded = self.load_ptr_checked(addr, 0)?;
                    let is_null = self.builder.ins().icmp_imm_s(IntCC::Equal, loaded, 0);
                    self.emit_trap_if(is_null, TrapCode::StaleHandle, span)?;
                    addr = loaded;
                    cur_ty = inner;
                    active_variant = None;
                }
                Projection::Downcast(v) => {
                    let eid = match cur_ty {
                        Type::Enum(eid) => eid,
                        _ => return Err(format!("Downcast on non-enum {:?}", cur_ty)),
                    };
                    self.emit_shadow_check(addr, 4, 4, AccessMode::ReadInit)?;
                    let tag = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                    let bad = self.builder.ins().icmp_imm_s(IntCC::NotEqual, tag, *v as i64);
                    let tag64 = self.builder.ins().uextend(types::I64, tag);
                    let exp64 = self.builder.ins().iconst(types::I64, *v as i64);
                    self.emit_trap_if_ops(bad, TrapCode::InvalidEnumTag, TrapOperandKind::InvalidEnumTag, tag64, exp64, span)?;
                    let _ = eid;
                    active_variant = Some(*v);
                }
                Projection::Field(idx) => match &cur_ty {
                    Type::Struct(sid) => {
                        let (off, fty) = struct_field_offset(self.module, *sid, *idx)
                            .ok_or_else(|| format!("invalid struct field {}.{}", sid, idx))?;
                        if off > 0 {
                            addr = self.builder.ins().iadd_imm_s(addr, off as i64);
                        }
                        cur_ty = fty;
                        active_variant = None;
                    }
                    Type::Tuple(elems) => {
                        let (off, ety) = tuple_field_offset(self.module, elems, *idx)
                            .ok_or_else(|| format!("invalid tuple field {}", idx))?;
                        if off > 0 {
                            addr = self.builder.ins().iadd_imm_s(addr, off as i64);
                        }
                        cur_ty = ety;
                        active_variant = None;
                    }
                    Type::Enum(eid) => {
                        let v = active_variant.ok_or_else(|| "Enum Field without Downcast".to_string())?;
                        let edef = self.module.enums.get(eid.index()).ok_or("invalid enum")?;
                        let elay = compute_enum_layout(self.module, *eid).ok_or("invalid enum layout")?;
                        let vdef = edef.variants.get(v as usize).ok_or("invalid variant")?;
                        let vlay = elay.variants.get(v as usize).ok_or("invalid variant layout")?;
                        let pty = vdef.payload.get(*idx as usize).ok_or("invalid payload field")?.clone();
                        let off = *vlay.field_offsets.get(*idx as usize).ok_or("invalid payload offset")?;
                        addr = self.builder.ins().iadd_imm_s(addr, off as i64);
                        cur_ty = pty;
                        active_variant = None;
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                        let len = vec_or_mat_len(&cur_ty);
                        if (*idx as usize) >= len {
                            self.emit_trap_now(TrapCode::OutOfBounds, span)?;
                            let dead = self.builder.create_block();
                            self.builder.switch_to_block(dead);
                        } else if *idx > 0 {
                            addr = self.builder.ins().iadd_imm_s(addr, (*idx as i64) * 4);
                        }
                        cur_ty = Type::F32;
                        active_variant = None;
                    }
                    _ => return Err(format!("Field({}) on unsupported type {:?}", idx, cur_ty)),
                },
                Projection::Index(idx_local) => {
                    let idx_val = self.load_index_u64(*idx_local, span)?;
                    match cur_ty.clone() {
                        Type::Array(elem, len) => {
                            let oob = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, idx_val, len as i64);
                            let len_v = self.builder.ins().iconst(types::I64, len as i64);
                            self.emit_trap_if_ops(oob, TrapCode::OutOfBounds, TrapOperandKind::Bounds, idx_val, len_v, span)?;
                            let stride = array_elem_stride(self.module, &elem).ok_or("array stride")?;
                            let byte_off = self.builder.ins().imul_imm_s(idx_val, stride as i64);
                            addr = self.builder.ins().iadd(addr, byte_off);
                            cur_ty = *elem;
                        }
                        Type::Slice { elem, .. } => {
                            let (base, len, stride) = self.validate_slice(addr, &elem, span)?;
                            let oob = self.builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, idx_val, len);
                            self.emit_trap_if_ops(oob, TrapCode::OutOfBounds, TrapOperandKind::Bounds, idx_val, len, span)?;
                            // The complete byte range was checked before computing the offset.
                            let byte_off = self.builder.ins().imul_imm_s(idx_val, stride as i64);
                            addr = self.builder.ins().iadd(base, byte_off);
                            cur_ty = *elem;
                        }
                        Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                            let len = vec_or_mat_len(&cur_ty);
                            let oob = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, idx_val, len as i64);
                            let len_v = self.builder.ins().iconst(types::I64, len as i64);
                            self.emit_trap_if_ops(oob, TrapCode::OutOfBounds, TrapOperandKind::Bounds, idx_val, len_v, span)?;
                            let byte_off = self.builder.ins().imul_imm_s(idx_val, 4);
                            addr = self.builder.ins().iadd(addr, byte_off);
                            cur_ty = Type::F32;
                        }
                        _ => return Err(format!("Index on unsupported type {:?}", cur_ty)),
                    }
                    active_variant = None;
                }
            }
        }
        Ok((addr, cur_ty))
    }
    pub(crate) fn load_index_u64(&mut self, idx_local: LocalId, span: Span) -> Result<ClValue, String> {
        let ty = self
            .func
            .locals
            .get(idx_local.index())
            .ok_or("invalid index local")?
            .ty
            .clone();
        let addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[idx_local.index()], 0);
        match ty {
            Type::U32 => {
                self.emit_shadow_check(addr, 4, 4, AccessMode::ReadInit)?;
                let v = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                Ok(self.builder.ins().uextend(types::I64, v))
            }
            Type::U64 => {
                self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
                Ok(self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0))
            }
            Type::I32 => {
                self.emit_shadow_check(addr, 4, 4, AccessMode::ReadInit)?;
                let v = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                self.emit_trap_if(neg, TrapCode::OutOfBounds, span)?;
                Ok(self.builder.ins().sextend(types::I64, v))
            }
            Type::I64 => {
                self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
                let v = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                self.emit_trap_if(neg, TrapCode::OutOfBounds, span)?;
                Ok(v)
            }
            _ => Err(format!("invalid index local type {:?}", ty)),
        }
    }
    pub(crate) fn load_scalar(&mut self, addr: ClValue, ty: &Type) -> Result<ClValue, String> {
        if !matches!(ty, Type::Unit) {
            if let Some((sz, align)) = type_size_align_abi(self.module, ty) {
                self.emit_shadow_check(addr, sz, align, AccessMode::ReadInit)?;
            }
        }
        Ok(match ty {
            Type::Unit => self.builder.ins().iconst(types::I64, 0),
            Type::Bool => self.builder.ins().load(types::I8, MemFlagsData::new(), addr, 0),
            Type::I32 | Type::U32 => self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0),
            Type::I64 | Type::U64 | Type::Func(_) | Type::Table(_) | Type::Columns(_) => {
                self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0)
            }
            Type::Ref { .. } => self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), addr, 0),
            Type::F32 => self.builder.ins().load(types::F32, MemFlagsData::new(), addr, 0),
            Type::F64 => self.builder.ins().load(types::F64, MemFlagsData::new(), addr, 0),
            _ => addr,
        })
    }
    pub(crate) fn store_scalar(&mut self, addr: ClValue, ty: &Type, val: ClValue) -> Result<(), String> {
        match ty {
            Type::Unit => {}
            Type::Bool
            | Type::I32
            | Type::U32
            | Type::I64
            | Type::U64
            | Type::F32
            | Type::F64
            | Type::Ref { .. }
            | Type::Func(_)
            | Type::Table(_)
            | Type::Columns(_) => {
                if let Some((sz, align)) = type_size_align_abi(self.module, ty) {
                    self.emit_shadow_check(addr, sz, align, AccessMode::Write)?;
                }
                self.builder.ins().store(MemFlagsData::new(), val, addr, 0);
            }
            _ => {}
        }
        Ok(())
    }
    /// Evaluates `op` and writes its ABI bytes into `dst_addr`, returning its MIR type.
    pub(crate) fn eval_operand_into(&mut self, op: &Operand, dst_addr: ClValue, span: Span) -> Result<Type, String> {
        match op {
            Operand::Const(c) => {
                let ty = c.ty();
                if let Some((sz, align)) = type_size_align_abi(self.module, &ty) {
                    self.emit_shadow_check(dst_addr, sz, align, AccessMode::Write)?;
                }
                write_const_ir(&mut self.builder, c, dst_addr);
                Ok(ty)
            }
            Operand::FuncRef(fid) => {
                self.emit_shadow_check(dst_addr, 8, 8, AccessMode::Write)?;
                let v = self.builder.ins().iconst(types::I64, fid.0 as i64);
                self.builder.ins().store(MemFlagsData::new(), v, dst_addr, 0);
                let sig = self
                    .module
                    .func_sig(*fid)
                    .ok_or_else(|| format!("unknown FuncRef {:?}", fid))?;
                let sig_id = self
                    .module
                    .func_sigs
                    .iter()
                    .position(|s| s == &sig)
                    .unwrap_or(0);
                Ok(Type::Func(slime_mir::FuncSigId(sig_id as u32)))
            }
            Operand::Copy(p) | Operand::Move(p) => {
                let (src_addr, ty) = self.compute_place_addr(p, span)?;
                let (sz, align) = type_size_align_abi(self.module, &ty)
                    .ok_or_else(|| format!("cannot compute ABI size for type {:?}", ty))?;
                if sz > 0 {
                    self.emit_memcpy(dst_addr, src_addr, sz, align, align)?;
                }
                if matches!(op, Operand::Move(_)) {
                    self.emit_zero_moved_at(src_addr, &ty)?;
                    if sz > 0 {
                        self.emit_shadow_mark(src_addr, sz, SlotAction::MarkUninit)?;
                    }
                }
                Ok(ty)
            }
        }
    }
    /// Evaluates `op` into a temporary stack slot and returns `(slot_addr, ty)`.
    pub(crate) fn eval_operand_temp(&mut self, op: &Operand, span: Span) -> Result<(ClValue, Type), String> {
        let ty = operand_type(self.module, self.func, op)?;
        let sz = stack_slot_size(self.module, &ty)?;
        let (_, addr) = self.temp_slot(sz);
        self.eval_operand_into(op, addr, span)?;
        Ok((addr, ty))
    }
    /// Evaluates a scalar operand directly into a Cranelift SSA value.
    pub(crate) fn eval_operand_scalar(&mut self, op: &Operand, span: Span) -> Result<(ClValue, Type), String> {
        match op {
            Operand::Const(c) => {
                let ty = c.ty();
                let v = const_to_cl_scalar(&mut self.builder, c);
                Ok((v, ty))
            }
            Operand::FuncRef(fid) => {
                let v = self.builder.ins().iconst(types::I64, fid.0 as i64);
                Ok((v, Type::U64))
            }
            Operand::Copy(p) | Operand::Move(p) => {
                let (addr, ty) = self.compute_place_addr(p, span)?;
                let v = self.load_scalar(addr, &ty)?;
                if matches!(op, Operand::Move(_)) {
                    self.emit_zero_moved_at(addr, &ty)?;
                    if let Some((sz, _)) = type_size_align_abi(self.module, &ty) {
                        if sz > 0 {
                            self.emit_shadow_mark(addr, sz, SlotAction::MarkUninit)?;
                        }
                    }
                }
                Ok((v, ty))
            }
        }
    }
}
