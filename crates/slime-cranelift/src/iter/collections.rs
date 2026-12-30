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
    Operand, Place, Span, TrapCode, TrapOperandKind, Type,
};

use crate::layout::{
    array_elem_stride, type_size_abi,
    type_size_align_abi, NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF,
};
use crate::shadow::AccessMode;


use crate::lower::imports::Helper;
use crate::lower::*;

impl<'a, 'f> FnLowerer<'a, 'f> {
    pub(crate) fn lower_table_remove(
        &mut self,
        is_swap: bool,
        table: &Place,
        handle: &Operand,
        dst: Option<&Place>,
        span: Span,
    ) -> Result<(), String> {
        let tbl_handle = self.load_table_handle(table, span)?;
        let (h_addr, _) = self.eval_operand_temp(handle, span)?;
        let (_, out_bool) = self.temp_slot(1);
        let func_ref = if is_swap {
            Helper::TableSwapRemove
        } else {
            Helper::TableRemove
        };
        let call = self.runtime_call(func_ref, &[self.ctx_ptr, tbl_handle, h_addr, out_bool])?;
        let status = self.builder.inst_results(call)[0];
        self.emit_check_status(status, span)?;
        if let Some(d) = dst {
            let (dst_addr, _) = self.compute_place_addr(d, span)?;
            self.emit_shadow_check(out_bool, 1, 1, AccessMode::ReadInit)?;
            let b = self.builder.ins().load(types::I8, MemFlagsData::new(), out_bool, 0);
            self.emit_shadow_check(dst_addr, 1, 1, AccessMode::Write)?;
            self.builder.ins().store(MemFlagsData::new(), b, dst_addr, 0);
        }
        Ok(())
    }
    pub(crate) fn load_table_handle(&mut self, table: &Place, span: Span) -> Result<ClValue, String> {
        let (addr, ty) = self.compute_place_addr(table, span)?;
        if !matches!(ty, Type::Table(_)) {
            return Err(format!("expected Table place, got {:?}", ty));
        }
        self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
        Ok(self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0))
    }
    pub(crate) fn load_columns_handle(&mut self, columns: &Place, span: Span) -> Result<ClValue, String> {
        let (addr, ty) = self.compute_place_addr(columns, span)?;
        if !matches!(ty, Type::Columns(_)) {
            return Err(format!("expected Columns place, got {:?}", ty));
        }
        self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
        Ok(self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0))
    }
    pub(crate) fn columns_removed_dst(&mut self, dst: Option<&Place>, span: Span) -> Result<(ClValue, ClValue), String> {
        if let Some(d) = dst {
            let (addr, dty) = self.compute_place_addr(d, span)?;
            let sz = type_size_abi(self.module, &dty)?;
            Ok((addr, self.builder.ins().iconst(types::I32, sz as i64)))
        } else {
            Ok((
                self.builder.ins().iconst(self.ptr_ty, 0),
                self.builder.ins().iconst(types::I32, 0),
            ))
        }
    }
    pub(crate) fn validate_slice(
        &mut self,
        addr: ClValue,
        elem: &Type,
        span: Span,
    ) -> Result<(ClValue, ClValue, u32), String> {
        self.emit_shadow_check_off(addr, NATIVE_SLICE_LEN_OFF as i32, 8, 8, AccessMode::ReadInit)?;
        let len = self.builder.ins().load(
            types::I64, MemFlagsData::new(), addr, NATIVE_SLICE_LEN_OFF as i32,
        );
        let oversized = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, len, u32::MAX as i64);
        self.emit_trap_if(oversized, TrapCode::IntegerOverflow, span)?;
        self.emit_shadow_check_off(addr, NATIVE_SLICE_PTR_OFF as i32, 8, 8, AccessMode::ReadInit)?;
        let base = self.builder.ins().load(
            self.ptr_ty, MemFlagsData::new(), addr, NATIVE_SLICE_PTR_OFF as i32,
        );
        let stride = array_elem_stride(self.module, elem).ok_or("slice stride")?;
        if stride != 0 {
            let limit = i64::MAX / i64::from(stride);
            if limit < i64::from(u32::MAX) {
                let too_big = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, len, limit);
                self.emit_trap_if(too_big, TrapCode::OutOfBounds, span)?;
            }
            let bytes = self.builder.ins().imul_imm_s(len, i64::from(stride));
            let (_, wraps) = self.builder.ins().uadd_overflow(base, bytes);
            self.emit_trap_if(wraps, TrapCode::OutOfBounds, span)?;
            let nonempty = self.builder.ins().icmp_imm_s(IntCC::NotEqual, len, 0);
            let null = self.builder.ins().icmp_imm_s(IntCC::Equal, base, 0);
            let invalid = self.builder.ins().band(nonempty, null);
            self.emit_trap_if(invalid, TrapCode::OutOfBounds, span)?;
            let (_, align) = type_size_align_abi(self.module, elem).ok_or("slice alignment")?;
            if align > 1 {
                let mask = self.builder.ins().iconst(self.ptr_ty, i64::from(align - 1));
                let bits = self.builder.ins().band(base, mask);
                let misaligned = self.builder.ins().icmp_imm_s(IntCC::NotEqual, bits, 0);
                let invalid = self.builder.ins().band(nonempty, misaligned);
                let al64 = self.builder.ins().iconst(types::I64, i64::from(align));
                self.emit_trap_if_ops(invalid, TrapCode::Alignment, TrapOperandKind::Alignment, base, al64, span)?;
            }
        }
        Ok((base, len, stride))
    }
}
