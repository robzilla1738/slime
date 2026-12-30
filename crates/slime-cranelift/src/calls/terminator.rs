//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    types, InstBuilder, MemFlagsData,
};
use slime_mir::{
    LocalId, Terminator, TrapCode,
};

use crate::layout::type_size_align_abi;
use crate::trampoline::{
    CTX_DISPATCH_LEN_OFF, CTX_DISPATCH_TABLE_OFF, CTX_FRAME_STACK_LEN_OFF,
    CTX_FRAME_STACK_PTR_OFF,
};


use crate::lower::*;

impl<'a, 'f> FnLowerer<'a, 'f> {
    pub(crate) fn lower_call_term(
        &mut self,
        block: &slime_mir::BasicBlock,
        drops: &[LocalId],
        term: &Terminator,
    ) -> Result<(), String> {
        match term {
            Terminator::Call { callee, args, dst, next, span } => {
                self.current_span = *span;
                let (fid_val, _) = self.eval_operand_scalar(callee, *span)?;
                let (args_ptr, _) = self.pack_args_buf(args, *span)?;
                let (ret_addr, dst_info) = if let Some(d) = dst {
                    let dty = place_ty(self.module, self.func, d)?;
                    let (sz, align) = type_size_align_abi(self.module, &dty)
                        .ok_or_else(|| format!("cannot compute ABI size for type {:?}", dty))?;
                    let (_, tmp) = self.temp_slot(sz.max(1));
                    (tmp, Some((d.clone(), sz, align)))
                } else {
                    (self.builder.ins().iconst(self.ptr_ty, 0), None)
                };

                // Indirect dispatch-table lookup (supports instant live hot-swapping!).
                let disp_len = self
                    .builder
                    .ins()
                    .load(types::I64, MemFlagsData::new(), self.ctx_ptr, CTX_DISPATCH_LEN_OFF);
                let oob = self
                    .builder
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, fid_val, disp_len);
                self.emit_trap_if(oob, TrapCode::Panic, *span)?;

                let disp_ptr = self
                    .builder
                    .ins()
                    .load(self.ptr_ty, MemFlagsData::new(), self.ctx_ptr, CTX_DISPATCH_TABLE_OFF);
                let slot_off = self.builder.ins().imul_imm_s(fid_val, 8);
                let slot_ptr = self.builder.ins().iadd(disp_ptr, slot_off);
                let code_ptr = self
                    .builder
                    .ins()
                    .load(self.ptr_ty, MemFlagsData::new(), slot_ptr, 0);
                let is_null = self.builder.ins().icmp_imm_s(IntCC::Equal, code_ptr, 0);
                self.emit_trap_if(is_null, TrapCode::Panic, *span)?;

                let fs_len = self.builder.ins().load(types::I32, MemFlagsData::new(), self.ctx_ptr, CTX_FRAME_STACK_LEN_OFF);
                let fs_ok = self.builder.ins().icmp(IntCC::UnsignedLessThan, self.saved_depth, fs_len);
                let fs_write = self.builder.create_block();
                let fs_done = self.builder.create_block();
                self.builder.ins().brif(fs_ok, fs_write, &[], fs_done, &[]);
                self.builder.switch_to_block(fs_write);
                let fs_ptr = self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), self.ctx_ptr, CTX_FRAME_STACK_PTR_OFF);
                let slot_idx64 = self.builder.ins().uextend(types::I64, self.saved_depth);
                let slot_off = self.builder.ins().imul_imm_s(slot_idx64, 16);
                let slot_addr = self.builder.ins().iadd(fs_ptr, slot_off);
                let cf = self.builder.ins().iconst(types::I32, i64::from(span.file));
                let cs = self.builder.ins().iconst(types::I32, i64::from(span.start));
                let ce = self.builder.ins().iconst(types::I32, i64::from(span.end));
                self.builder.ins().store(MemFlagsData::new(), cf, slot_addr, 4);
                self.builder.ins().store(MemFlagsData::new(), cs, slot_addr, 8);
                self.builder.ins().store(MemFlagsData::new(), ce, slot_addr, 12);
                self.builder.ins().jump(fs_done, &[]);
                self.builder.switch_to_block(fs_done);

                let call = self.builder.ins().call_indirect(
                    self.indirect_sig_ref,
                    code_ptr,
                    &[self.ctx_ptr, args_ptr, ret_addr],
                );
                let status = self.builder.inst_results(call)[0];
                let glue = self.func.call_cleanup.get(&block.id).map_or(&[][..], Vec::as_slice);
                self.emit_check_callee_status(status, glue, drops)?;

                if let Some((d, sz, align)) = dst_info {
                    let (dst_addr, _) = self.compute_place_addr(&d, *span)?;
                    if sz > 0 {
                        self.emit_memcpy(dst_addr, ret_addr, sz, align, align)?;
                    }
                }
                self.builder.ins().jump(self.mir_blocks[next.index()], &[]);
                Ok(())
            }

            _ => unreachable!("terminator routed to wrong lowering group"),
        }
    }
}
