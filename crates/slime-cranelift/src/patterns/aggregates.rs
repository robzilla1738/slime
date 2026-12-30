//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, InstBuilder, MemFlagsData, Value as ClValue,
};
use cranelift_frontend::Switch;
use slime_mir::{
    align_up, compute_struct_layout, AggregateKind, LayoutRule, Operand, Span, Type,
};

use crate::layout::{
    array_elem_stride, compute_enum_layout,
    struct_field_offset, tuple_field_offset, type_contains_table, type_size_abi,
    type_size_align_abi,
};
use crate::shadow::AccessMode;


use crate::lower::imports::Helper;
use crate::lower::*;

impl<'a, 'f> FnLowerer<'a, 'f> {
    pub(crate) fn eval_aggregate_into(
        &mut self,
        kind: &AggregateKind,
        operands: &[Operand],
        dst_addr: ClValue,
        span: Span,
    ) -> Result<(), String> {
        match kind {
            AggregateKind::Struct(sid) => {
                let (sz, align) = type_size_align_abi(self.module, &Type::Struct(*sid))
                    .ok_or("invalid struct layout")?;
                if sz > 0 {
                    self.emit_memzero(dst_addr, sz, align)?;
                }
                for (i, op) in operands.iter().enumerate() {
                    let (off, fty) = struct_field_offset(self.module, *sid, i as u32)
                        .ok_or("invalid struct aggregate field")?;
                    let fsz = type_size_abi(self.module, &fty)?;
                    if fsz > 0 {
                        let faddr = if off == 0 {
                            dst_addr
                        } else {
                            self.builder.ins().iadd_imm_s(dst_addr, off as i64)
                        };
                        self.eval_operand_into(op, faddr, span)?;
                    }
                }
                Ok(())
            }
            AggregateKind::Enum { enum_id, variant } => {
                let elay = compute_enum_layout(self.module, *enum_id).ok_or("enum layout")?;
                self.emit_memzero(dst_addr, elay.size, elay.align)?;
                let tag = self.builder.ins().iconst(types::I32, *variant as i64);
                self.builder.ins().store(MemFlagsData::new(), tag, dst_addr, 0);
                let vlay = elay.variants.get(*variant as usize).ok_or("enum variant layout")?;
                let vdef = self
                    .module
                    .enums
                    .get(enum_id.index())
                    .and_then(|e| e.variants.get(*variant as usize))
                    .ok_or("enum variant def")?;
                for ((op, &off), pty) in operands
                    .iter()
                    .zip(vlay.field_offsets.iter())
                    .zip(vdef.payload.iter())
                {
                    let psz = type_size_abi(self.module, pty)?;
                    if psz > 0 {
                        let paddr = self.builder.ins().iadd_imm_s(dst_addr, off as i64);
                        self.eval_operand_into(op, paddr, span)?;
                    }
                }
                Ok(())
            }
            AggregateKind::Tuple => {
                let mut elem_tys = Vec::with_capacity(operands.len());
                for op in operands {
                    elem_tys.push(operand_type(self.module, self.func, op)?);
                }
                let (sz, align) = type_size_align_abi(self.module, &Type::Tuple(elem_tys.clone()))
                    .ok_or("invalid tuple layout")?;
                if sz > 0 {
                    self.emit_memzero(dst_addr, sz, align)?;
                }
                for (i, op) in operands.iter().enumerate() {
                    let (off, ety) = tuple_field_offset(self.module, &elem_tys, i as u32)
                        .ok_or("tuple field offset")?;
                    let esz = type_size_abi(self.module, &ety)?;
                    if esz > 0 {
                        let eaddr = if off == 0 {
                            dst_addr
                        } else {
                            self.builder.ins().iadd_imm_s(dst_addr, off as i64)
                        };
                        self.eval_operand_into(op, eaddr, span)?;
                    }
                }
                Ok(())
            }
            AggregateKind::Array(elem_ty) => {
                let stride = array_elem_stride(self.module, elem_ty).ok_or("array stride")?;
                let (esz, ealign) = type_size_align_abi(self.module, elem_ty)
                    .ok_or("invalid array elem layout")?;
                let total = stride * (operands.len() as u32);
                if total > 0 {
                    self.emit_memzero(dst_addr, total, ealign)?;
                }
                if esz > 0 {
                    for (i, op) in operands.iter().enumerate() {
                        let eaddr = if i == 0 {
                            dst_addr
                        } else {
                            self.builder.ins().iadd_imm_s(dst_addr, (i as i64) * (stride as i64))
                        };
                        self.eval_operand_into(op, eaddr, span)?;
                    }
                }
                Ok(())
            }
            AggregateKind::Vec2
            | AggregateKind::Vec3
            | AggregateKind::Vec4
            | AggregateKind::Mat4 => {
                let total = (operands.len() as u32) * 4;
                self.emit_shadow_check(dst_addr, total, 4, AccessMode::Write)?;
                for (i, op) in operands.iter().enumerate() {
                    let (v, _) = self.eval_operand_scalar(op, span)?;
                    self.builder
                        .ins()
                        .store(MemFlagsData::new(), v, dst_addr, (i as i32) * 4);
                }
                Ok(())
            }
        }
    }
    pub(crate) fn eval_aggregate_eq(
        &mut self,
        negate: bool,
        ty: &Type,
        lhs: &Operand,
        rhs: &Operand,
        span: Span,
    ) -> Result<ClValue, String> {
        let mut eq = if matches!(ty, Type::Unit) {
            self.builder.ins().iconst(types::I8, 1)
        } else {
            let (la, _) = self.eval_operand_temp(lhs, span)?;
            let (ra, _) = self.eval_operand_temp(rhs, span)?;
            match ty {
                Type::Vec2 | Type::Vec3 | Type::Vec4 => {
                    let len = vec_or_mat_len(ty);
                    let total = (len as u32) * 4;
                    self.emit_shadow_check(la, total, 4, AccessMode::ReadInit)?;
                    self.emit_shadow_check(ra, total, 4, AccessMode::ReadInit)?;
                    let mut acc = self.builder.ins().iconst(types::I8, 1);
                    for i in 0..len {
                        let off = (i as i32) * 4;
                        let a = self.builder.ins().load(types::F32, MemFlagsData::new(), la, off);
                        let b = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, off);
                        let lane = self.builder.ins().fcmp(FloatCC::Equal, a, b);
                        acc = self.builder.ins().band(acc, lane);
                    }
                    acc
                }
                Type::Handle(_) => {
                    self.emit_shadow_check(la, 12, 4, AccessMode::ReadInit)?;
                    self.emit_shadow_check(ra, 12, 4, AccessMode::ReadInit)?;
                    let mut acc = self.builder.ins().iconst(types::I8, 1);
                    for i in 0..3 {
                        let off = i * 4;
                        let a = self.builder.ins().load(types::I32, MemFlagsData::new(), la, off);
                        let b = self.builder.ins().load(types::I32, MemFlagsData::new(), ra, off);
                        let part = self.builder.ins().icmp(IntCC::Equal, a, b);
                        acc = self.builder.ins().band(acc, part);
                    }
                    acc
                }
                _ => return Err(format!("unsupported aggregate eq for {:?}", ty)),
            }
        };
        if negate {
            eq = self.builder.ins().bxor_imm_s(eq, 1);
        }
        Ok(eq)
    }
    /// Clears owned `Table` handles and mutable `Ref` slots at `addr` after a move.
    pub(crate) fn emit_zero_moved_at(&mut self, addr: ClValue, ty: &Type) -> Result<(), String> {
        self.emit_table_action_at(addr, ty, None)
    }
    pub(crate) fn emit_drop_at(&mut self, addr: ClValue, ty: &Type, span: Span) -> Result<(), String> {
        self.emit_table_action_at(addr, ty, Some(span))
    }
    /// Recursively clears (`drop_span == None`) or drops (`drop_span == Some(span)`)
    /// owned `Table` handles (including arbitrarily nested `Struct`/`Tuple`/`Array`/`Enum`
    /// fields) and mutable `Ref` slots at `addr`.
    pub(crate) fn emit_table_action_at(&mut self, addr: ClValue, ty: &Type, drop_span: Option<Span>) -> Result<(), String> {
        if matches!(ty, Type::Ref { mutable: true, .. }) {
            let zero = self.builder.ins().iconst(types::I64, 0);
            if let Some(span) = drop_span {
                self.emit_shadow_check(addr, 8, 8, AccessMode::ReadDropSentinel)?;
                let ptr_val = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                let call = self.runtime_call(Helper::DropHeapPtr, &[self.ctx_ptr, ptr_val])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
            } else {
                self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
            }
            return Ok(());
        }
        if !type_contains_table(self.module, ty) {
            return Ok(());
        }
        match ty {
            Type::Table(_) => {
                let zero = self.builder.ins().iconst(types::I64, 0);
                if let Some(span) = drop_span {
                    self.emit_shadow_check(addr, 8, 8, AccessMode::ReadDropSentinel)?;
                    let h = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                    self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                    self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                    let call = self.runtime_call(Helper::DropTable, &[self.ctx_ptr, h])?;
                    let status = self.builder.inst_results(call)[0];
                    self.emit_check_status(status, span)?;
                } else {
                    self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                    self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                }
            }
            Type::Columns(_) => {
                let zero = self.builder.ins().iconst(types::I64, 0);
                if let Some(span) = drop_span {
                    self.emit_shadow_check(addr, 8, 8, AccessMode::ReadDropSentinel)?;
                    let h = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                    self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                    self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                    let call = self.runtime_call(Helper::DropColumns, &[self.ctx_ptr, h])?;
                    let status = self.builder.inst_results(call)[0];
                    self.emit_check_status(status, span)?;
                } else {
                    self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                    self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                }
            }
            Type::Struct(sid) => {
                let (Some(def), Some(layout)) = (
                    self.module.structs.get(sid.index()).cloned(),
                    compute_struct_layout(self.module, *sid, LayoutRule::Abi),
                ) else {
                    return Ok(());
                };
                for (field, fl) in def.fields.iter().zip(layout.fields.iter()) {
                    if type_contains_table(self.module, &field.ty) {
                        let faddr = if fl.offset == 0 {
                            addr
                        } else {
                            self.builder.ins().iadd_imm_s(addr, fl.offset as i64)
                        };
                        self.emit_table_action_at(faddr, &field.ty, drop_span)?;
                    }
                }
            }
            Type::Tuple(elems) => {
                let mut off = 0u32;
                for elem in elems {
                    if let Some((s, a)) = type_size_align_abi(self.module, elem) {
                        off = align_up(off, a);
                        if type_contains_table(self.module, elem) {
                            let eaddr = if off == 0 {
                                addr
                            } else {
                                self.builder.ins().iadd_imm_s(addr, off as i64)
                            };
                            self.emit_table_action_at(eaddr, elem, drop_span)?;
                        }
                        off = off.saturating_add(s);
                    }
                }
            }
            Type::Array(elem, len) => {
                if let Some(stride) = array_elem_stride(self.module, elem) {
                    for i in 0..*len {
                        let off = i.saturating_mul(stride);
                        let eaddr = if off == 0 {
                            addr
                        } else {
                            self.builder.ins().iadd_imm_s(addr, off as i64)
                        };
                        self.emit_table_action_at(eaddr, elem, drop_span)?;
                    }
                }
            }
            Type::Enum(eid) => {
                let (Some(edef), Some(elay)) = (
                    self.module.enums.get(eid.index()).cloned(),
                    compute_enum_layout(self.module, *eid),
                ) else {
                    return Ok(());
                };
                self.emit_shadow_check(addr, 4, 4, AccessMode::ReadDropSentinel)?;
                let tag = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                let tag64 = self.builder.ins().uextend(types::I64, tag);
                let done_blk = self.builder.create_block();
                let mut sw = Switch::new();
                let mut arms = Vec::new();
                for (vi, (vdef, vlay)) in edef.variants.iter().zip(elay.variants.iter()).enumerate() {
                    if vdef.payload.iter().any(|p| type_contains_table(self.module, p)) {
                        let arm_blk = self.builder.create_block();
                        sw.set_entry(vi as u128, arm_blk);
                        arms.push((arm_blk, vdef.payload.clone(), vlay.field_offsets.clone()));
                    }
                }
                sw.emit(&mut self.builder, tag64, done_blk);
                for (arm_blk, payload, offsets) in arms {
                    self.builder.switch_to_block(arm_blk);
                    for (pty, off) in payload.iter().zip(offsets.iter()) {
                        if type_contains_table(self.module, pty) {
                            let paddr = self.builder.ins().iadd_imm_s(addr, *off as i64);
                            self.emit_table_action_at(paddr, pty, drop_span)?;
                        }
                    }
                    self.builder.ins().jump(done_blk, &[]);
                }
                self.builder.switch_to_block(done_blk);
            }
            _ => {}
        }
        Ok(())
    }
}
