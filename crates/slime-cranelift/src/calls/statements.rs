//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::{
    types, InstBuilder, MemFlagsData, Value as ClValue,
};
use slime_mir::{
    Operand, Span,
    Statement,
};

use crate::layout::{
    is_direct_arg_type,
    type_size_align_abi,
};
use crate::shadow::AccessMode;


use crate::lower::imports::Helper;
use crate::lower::*;

impl<'a, 'f> FnLowerer<'a, 'f> {
    pub(crate) fn lower_capability_call_stmt(
        &mut self,
        stmt: &Statement,
    ) -> Result<bool, String> {
        match stmt {
            Statement::CapabilityCall { cap, method, args, dst, span } => {
                self.current_span = *span;
                let cap_gv = self.ro_globals[cap];
                let cap_ptr = self.builder.ins().symbol_value(self.ptr_ty, cap_gv);
                let cap_len = self.builder.ins().iconst(types::I32, cap.len() as i64);
                let method_gv = self.ro_globals[method];
                let method_ptr = self.builder.ins().symbol_value(self.ptr_ty, method_gv);
                let method_len = self.builder.ins().iconst(types::I32, method.len() as i64);
                let types_gv = self.cap_type_globals[self.cap_call_idx];
                self.cap_call_idx += 1;
                let types_ptr = self.builder.ins().symbol_value(self.ptr_ty, types_gv);
                let (args_ptr, args_len) = self.pack_args_buf(args, *span)?;

                let (ret_type_idx, out_ptr, out_len, dst_info) = if let Some(d) = dst {
                    let dty = place_ty(self.module, self.func, d)?;
                    let tid = *self.alloc_type_ids.get(&dty).ok_or("missing cap ret type id")?;
                    let (sz, align) = type_size_align_abi(self.module, &dty)
                        .ok_or_else(|| format!("cannot compute ABI size for type {:?}", dty))?;
                    let (_, tmp) = self.temp_slot(sz.max(1));
                    (
                        self.builder.ins().iconst(types::I32, tid as i64),
                        tmp,
                        self.builder.ins().iconst(types::I32, sz as i64),
                        Some((d.clone(), tmp, sz, align)),
                    )
                } else {
                    (
                        self.builder.ins().iconst(types::I32, u32::MAX as i64),
                        self.builder.ins().iconst(self.ptr_ty, 0),
                        self.builder.ins().iconst(types::I32, 0),
                        None,
                    )
                };

                let call = self.runtime_call(
                    Helper::CapabilityCall,
                    &[
                        self.ctx_ptr,
                        cap_ptr,
                        cap_len,
                        method_ptr,
                        method_len,
                        types_ptr,
                        args_ptr,
                        args_len,
                        ret_type_idx,
                        out_ptr,
                        out_len,
                    ],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;

                if let Some((d, tmp, sz, align)) = dst_info {
                    let (dst_addr, _) = self.compute_place_addr(&d, *span)?;
                    if sz > 0 {
                        self.emit_memcpy(dst_addr, tmp, sz, align, align)?;
                    }
                }
                Ok(false)
            }
        
            _ => unreachable!("statement routed to wrong operation group"),
        }
    }
}

impl<'a, 'f> FnLowerer<'a, 'f> {
    pub(crate) fn pack_args_buf(&mut self, args: &[Operand], span: Span) -> Result<(ClValue, ClValue), String> {
        if args.is_empty() {
            let zero = self.builder.ins().iconst(self.ptr_ty, 0);
            let len = self.builder.ins().iconst(types::I32, 0);
            return Ok((zero, len));
        }
        let (_, buf_addr) = self.temp_slot((args.len() as u32) * 8);
        for (i, arg) in args.iter().enumerate() {
            let ty = operand_type(self.module, self.func, arg)?;
            let slot_val = if is_direct_arg_type(&ty) {
                let (v, _) = self.eval_operand_scalar(arg, span)?;
                scalar_to_u64(&mut self.builder, &ty, v)
            } else {
                let (tmp_addr, _) = self.eval_operand_temp(arg, span)?;
                tmp_addr
            };
            self.emit_shadow_check_off(buf_addr, (i as i32) * 8, 8, 8, AccessMode::Write)?;
            self.builder
                .ins()
                .store(MemFlagsData::new(), slot_val, buf_addr, (i as i32) * 8);
        }
        let len = self.builder.ins().iconst(types::I32, args.len() as i64);
        Ok((buf_addr, len))
    }
}
