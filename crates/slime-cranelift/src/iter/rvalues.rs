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
    Rvalue, Span, TrapCode, TrapOperandKind, Type,
};

use crate::layout::{
    array_elem_stride, type_size_abi, NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF, NATIVE_SLICE_SIZE,
};
use crate::shadow::AccessMode;


use crate::lower::imports::Helper;
use crate::lower::*;

impl<'a, 'f> FnLowerer<'a, 'f> {
    pub(crate) fn eval_collection_rvalue_into(
        &mut self,
        rv: &Rvalue,
        dst_addr: ClValue,
        dst_ty: &Type,
        span: Span,
    ) -> Result<(), String> {
        match rv {
            Rvalue::Subslice { place, start, end, .. } => {
                let (addr, ty) = self.compute_place_addr(place, span)?;
                let (base, len, stride) = match ty {
                    Type::Slice { elem, .. } => self.validate_slice(addr, &elem, span)?,
                    Type::Array(elem, n) => (
                        addr,
                        self.builder.ins().iconst(types::I64, i64::from(n)),
                        array_elem_stride(self.module, &elem).ok_or("array stride")?,
                    ),
                    _ => return Err("subslice requires contiguous storage".into()),
                };
                let (lo, _) = self.eval_operand_scalar(start, span)?;
                let (hi, _) = self.eval_operand_scalar(end, span)?;
                let reversed = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, lo, hi);
                self.emit_trap_if_ops(reversed, TrapCode::OutOfBounds, TrapOperandKind::SliceRange, lo, hi, span)?;
                let past_end = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, hi, len);
                self.emit_trap_if_ops(past_end, TrapCode::OutOfBounds, TrapOperandKind::Bounds, hi, len, span)?;
                let offset = self.builder.ins().imul_imm_s(lo, i64::from(stride));
                let ptr = self.builder.ins().iadd(base, offset);
                let count = self.builder.ins().isub(hi, lo);
                self.emit_shadow_check(dst_addr, NATIVE_SLICE_SIZE, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), ptr, dst_addr, NATIVE_SLICE_PTR_OFF as i32);
                self.builder.ins().store(MemFlagsData::new(), count, dst_addr, NATIVE_SLICE_LEN_OFF as i32);
                Ok(())
            }

            Rvalue::Len(place) => {
                let (addr, ty) = self.compute_place_addr(place, span)?;
                match ty {
                    Type::Array(_, n) => {
                        let v = self.builder.ins().iconst(types::I32, n as i64);
                        self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                        self.builder.ins().store(MemFlagsData::new(), v, dst_addr, 0);
                    }
                    Type::Slice { elem, .. } => {
                        let (_, len64, _) = self.validate_slice(addr, &elem, span)?;
                        let len32 = self.builder.ins().ireduce(types::I32, len64);
                        self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                        self.builder.ins().store(MemFlagsData::new(), len32, dst_addr, 0);
                    }
                    Type::Table(_) => {
                        self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
                        let th = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                        let call = self.runtime_call(Helper::TableLen, &[self.ctx_ptr, th, dst_addr])?;
                        let status = self.builder.inst_results(call)[0];
                        self.emit_check_status(status, span)?;
                    }
                    Type::Columns(_) => {
                        self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
                        let ch = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                        let call = self.runtime_call(Helper::ColumnsLen, &[self.ctx_ptr, ch, dst_addr])?;
                        let status = self.builder.inst_results(call)[0];
                        self.emit_check_status(status, span)?;
                    }
                    Type::ColumnsView { fields, .. } => {
                        let off = (fields.len() * 8) as i32;
                        self.emit_shadow_check_off(addr, off, 8, 8, AccessMode::ReadInit)?;
                        let len64 = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, off);
                        let len32 = self.builder.ins().ireduce(types::I32, len64);
                        self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                        self.builder.ins().store(MemFlagsData::new(), len32, dst_addr, 0);
                    }
                    _ => return Err(format!("Len on unsupported type {:?}", ty)),
                }
                Ok(())
            }

            Rvalue::TableNew { table_id, capacity } => {
                self.emit_memzero(dst_addr, type_size_abi(self.module, dst_ty)?, 8)?;
                let (cap_val, _) = self.eval_operand_scalar(capacity, span)?;
                let tid_val = self.builder.ins().iconst(types::I32, table_id.0 as i64);
                let call = self.runtime_call(
                    Helper::TableNew,
                    &[self.ctx_ptr, tid_val, cap_val, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::SliceOffset { base, sub } => {
                let (b_addr, b_ty) = self.compute_place_addr(base, span)?;
                let (s_addr, s_ty) = self.compute_place_addr(sub, span)?;
                let (b_ptr, b_len, stride) = match b_ty {
                    Type::Slice { elem, .. } => self.validate_slice(b_addr, &elem, span)?,
                    Type::Array(elem, n) => (
                        b_addr,
                        self.builder.ins().iconst(types::I64, i64::from(n)),
                        array_elem_stride(self.module, &elem).ok_or("array stride")?,
                    ),
                    _ => return Err("SliceOffset base requires contiguous storage".into()),
                };
                let (s_ptr, s_len, _) = match s_ty {
                    Type::Slice { elem, .. } => self.validate_slice(s_addr, &elem, span)?,
                    Type::Array(elem, n) => (
                        s_addr,
                        self.builder.ins().iconst(types::I64, i64::from(n)),
                        array_elem_stride(self.module, &elem).ok_or("array stride")?,
                    ),
                    _ => return Err("SliceOffset sub requires contiguous storage".into()),
                };
                let b_int = if self.ptr_ty == types::I64 { b_ptr } else { self.builder.ins().uextend(types::I64, b_ptr) };
                let s_int = if self.ptr_ty == types::I64 { s_ptr } else { self.builder.ins().uextend(types::I64, s_ptr) };
                let before = self.builder.ins().icmp(IntCC::UnsignedLessThan, s_int, b_int);
                self.emit_trap_if(before, TrapCode::OutOfBounds, span)?;
                let diff_bytes = self.builder.ins().isub(s_int, b_int);
                let step = i64::from(stride.max(1));
                let off = if step == 1 {
                    diff_bytes
                } else {
                    let rem = self.builder.ins().urem_imm_u(diff_bytes, step);
                    let unaligned = self.builder.ins().icmp_imm_s(IntCC::NotEqual, rem, 0);
                    self.emit_trap_if(unaligned, TrapCode::OutOfBounds, span)?;
                    self.builder.ins().udiv_imm_u(diff_bytes, step)
                };
                let len_too_big = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, s_len, b_len);
                self.emit_trap_if(len_too_big, TrapCode::OutOfBounds, span)?;
                let max_off = self.builder.ins().isub(b_len, s_len);
                let past = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, off, max_off);
                self.emit_trap_if_ops(past, TrapCode::OutOfBounds, TrapOperandKind::Bounds, off, max_off, span)?;
                self.emit_shadow_check(dst_addr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), off, dst_addr, 0);
                Ok(())
            }

            Rvalue::FreezeBuffer { table }
            | Rvalue::BufferView { table, .. } => {
                let th = self.load_table_handle(table, span)?;
                let mutable = matches!(rv, Rvalue::BufferView { mutable: true, .. });
                let write = self.builder.ins().iconst(types::I32, i64::from(mutable));
                let call = self.runtime_call(Helper::BufferView, &[self.ctx_ptr, th, write, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::TableMetric { table, metric } => {
                let th = self.load_table_handle(table, span)?;
                let kind = self.builder.ins().iconst(types::I32, *metric as i64);
                let call = self.runtime_call(Helper::TableMetric, &[self.ctx_ptr, th, kind, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::TableLen { table } | Rvalue::BufferCapacity { table } => {
                let th = self.load_table_handle(table, span)?;
                let helper = if matches!(rv, Rvalue::BufferCapacity { .. }) {
                    Helper::BufferCapacity
                } else {
                    Helper::TableLen
                };
                let call = self.runtime_call(helper, &[self.ctx_ptr, th, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::TableContains { table, handle } => {
                let th = self.load_table_handle(table, span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, span)?;
                let call = self.runtime_call(Helper::TableContains, &[self.ctx_ptr, th, h_addr, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::TableInsert { table, value } => {
                let th = self.load_table_handle(table, span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableInsert,
                    &[self.ctx_ptr, th, v_addr, v_len, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::TableTryInsert { table, value, result_enum } => {
                let th = self.load_table_handle(table, span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let eid = self.builder.ins().iconst(types::I32, result_enum.0 as i64);
                let out_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, dst_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableTryInsert,
                    &[self.ctx_ptr, th, v_addr, v_len, eid, dst_addr, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::TableGet { table, handle } => {
                let th = self.load_table_handle(table, span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, span)?;
                let (row, ty) = if let Type::Ref { mutable: false, inner } = dst_ty {
                    let (_, row) = self.stack_storage(type_size_abi(self.module, inner)?, false);
                    self.builder.ins().store(MemFlagsData::new(), row, dst_addr, 0);
                    (row, inner.as_ref())
                } else {
                    (dst_addr, dst_ty)
                };
                let out_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableGet,
                    &[self.ctx_ptr, th, h_addr, row, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::TableGetMut { table, handle } => {
                let th = self.load_table_handle(table, span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, span)?;
                let call = self.runtime_call(
                    Helper::TableGetMut,
                    &[self.ctx_ptr, th, h_addr, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::TableGetAt { table, dense_index } => {
                let th = self.load_table_handle(table, span)?;
                let (idx_val, _) = self.eval_operand_scalar(dense_index, span)?;
                let out_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, dst_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableGetAt,
                    &[self.ctx_ptr, th, idx_val, dst_addr, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::TableHandleAt { table, dense_index } => {
                let th = self.load_table_handle(table, span)?;
                let (idx_val, _) = self.eval_operand_scalar(dense_index, span)?;
                let call = self.runtime_call(
                    Helper::TableHandleAt,
                    &[self.ctx_ptr, th, idx_val, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::ColumnsNew { elem_type, capacity } => {
                self.emit_memzero(dst_addr, type_size_abi(self.module, dst_ty)?, 8)?;
                let (cap_val, _) = self.eval_operand_scalar(capacity, span)?;
                let etid_val = self.builder.ins().iconst(types::I32, elem_type.0 as i64);
                let call = self.runtime_call(
                    Helper::ColumnsNew,
                    &[self.ctx_ptr, etid_val, cap_val, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::ColumnsLen { columns } => {
                let ch = self.load_columns_handle(columns, span)?;
                let call = self.runtime_call(Helper::ColumnsLen, &[self.ctx_ptr, ch, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::ColumnsCap { columns } => {
                let ch = self.load_columns_handle(columns, span)?;
                let call = self.runtime_call(Helper::ColumnsCap, &[self.ctx_ptr, ch, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::ColumnsTryPush { columns, value, result_enum } => {
                let ch = self.load_columns_handle(columns, span)?;
                let (vaddr, vty) = self.eval_operand_temp(value, span)?;
                let vsz = type_size_abi(self.module, &vty)?;
                let vlen = self.builder.ins().iconst(types::I32, vsz as i64);
                let eid = self.builder.ins().iconst(types::I32, result_enum.0 as i64);
                let out_sz = type_size_abi(self.module, &Type::Enum(*result_enum))?;
                let out_len = self.builder.ins().iconst(types::I32, out_sz as i64);
                let call = self.runtime_call(
                    Helper::ColumnsTryPush,
                    &[self.ctx_ptr, ch, vaddr, vlen, eid, dst_addr, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::ColumnsGetAt { columns, index } => {
                let ch = self.load_columns_handle(columns, span)?;
                let (idx_val, _) = self.eval_operand_scalar(index, span)?;
                let out_sz = type_size_abi(self.module, dst_ty)?;
                let out_len = self.builder.ins().iconst(types::I32, out_sz as i64);
                let call = self.runtime_call(
                    Helper::ColumnsGetAt,
                    &[self.ctx_ptr, ch, idx_val, dst_addr, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::ColumnsProject { columns, fields, mutable } => {
                let ch = self.load_columns_handle(columns, span)?;
                let (_, fbuf) = self.temp_slot((fields.len() as u32).max(1) * 4);
                if !fields.is_empty() {
                    self.emit_shadow_check(fbuf, (fields.len() * 4) as u32, 4, AccessMode::Write)?;
                }
                for (i, &fi) in fields.iter().enumerate() {
                    let v = self.builder.ins().iconst(types::I32, fi as i64);
                    self.builder.ins().store(MemFlagsData::new(), v, fbuf, (i * 4) as i32);
                }
                let flen = self.builder.ins().iconst(types::I32, fields.len() as i64);
                let mut_v = self.builder.ins().iconst(types::I32, i64::from(*mutable));
                let call = self.runtime_call(
                    Helper::ColumnsProject,
                    &[self.ctx_ptr, ch, fbuf, flen, mut_v, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::ColumnsViewLen { view } => {
                let (vaddr, vty) = self.compute_place_addr(view, span)?;
                let Type::ColumnsView { fields, .. } = vty else {
                    return Err(format!("ColumnsViewLen expects ColumnsView, got {:?}", vty));
                };
                let off = (fields.len() * 8) as i32;
                self.emit_shadow_check_off(vaddr, off, 8, 8, AccessMode::ReadInit)?;
                let len64 = self.builder.ins().load(types::I64, MemFlagsData::new(), vaddr, off);
                let len32 = self.builder.ins().ireduce(types::I32, len64);
                self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), len32, dst_addr, 0);
                Ok(())
            }

            Rvalue::ColumnsViewField { view, field_pos } => {
                let (vaddr, vty) = self.compute_place_addr(view, span)?;
                let Type::ColumnsView { fields, .. } = vty else {
                    return Err(format!("ColumnsViewField expects ColumnsView, got {:?}", vty));
                };
                let col_off = (*field_pos as usize * 8) as i32;
                let len_off = (fields.len() * 8) as i32;
                self.emit_shadow_check_off(vaddr, col_off, 8, 8, AccessMode::ReadInit)?;
                let col_ptr = self.builder.ins().load(types::I64, MemFlagsData::new(), vaddr, col_off);
                self.emit_shadow_check_off(vaddr, len_off, 8, 8, AccessMode::ReadInit)?;
                let len64 = self.builder.ins().load(types::I64, MemFlagsData::new(), vaddr, len_off);
                self.emit_shadow_check(dst_addr, NATIVE_SLICE_SIZE, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), col_ptr, dst_addr, NATIVE_SLICE_PTR_OFF as i32);
                self.builder.ins().store(MemFlagsData::new(), len64, dst_addr, NATIVE_SLICE_LEN_OFF as i32);
                Ok(())
            }

            Rvalue::TableIntoColumns { table } => {
                self.emit_memzero(dst_addr, type_size_abi(self.module, dst_ty)?, 8)?;
                let (taddr, _) = self.compute_place_addr(table, span)?;
                self.emit_shadow_check(taddr, 8, 8, AccessMode::ReadInit)?;
                let th = self.builder.ins().load(types::I64, MemFlagsData::new(), taddr, 0);
                let zero = self.builder.ins().iconst(types::I64, 0);
                self.emit_shadow_check(taddr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), zero, taddr, 0);
                let call = self.runtime_call(
                    Helper::TableIntoColumns,
                    &[self.ctx_ptr, th, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            Rvalue::ColumnsIntoTable { columns, table_id } => {
                self.emit_memzero(dst_addr, type_size_abi(self.module, dst_ty)?, 8)?;
                let (caddr, _) = self.compute_place_addr(columns, span)?;
                self.emit_shadow_check(caddr, 8, 8, AccessMode::ReadInit)?;
                let ch = self.builder.ins().load(types::I64, MemFlagsData::new(), caddr, 0);
                let zero = self.builder.ins().iconst(types::I64, 0);
                self.emit_shadow_check(caddr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), zero, caddr, 0);
                let tid = self.builder.ins().iconst(types::I32, table_id.0 as i64);
                let call = self.runtime_call(
                    Helper::ColumnsIntoTable,
                    &[self.ctx_ptr, ch, tid, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }

            _ => unreachable!("rvalue routed to wrong lowering group"),
        }
    }
}
