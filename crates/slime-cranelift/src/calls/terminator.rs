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
use crate::lower::imports::Helper;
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
        if let Some(&(state_id, resume_blk, kind)) = self.coro_suspend_blocks.get(&block.id) {
            return self.lower_coro_call_term(block, drops, term, state_id, resume_blk, kind);
        }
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

    fn lower_coro_call_term(
        &mut self,
        block: &slime_mir::BasicBlock,
        drops: &[LocalId],
        term: &Terminator,
        state_id: u32,
        resume_blk: cranelift_codegen::ir::Block,
        kind: crate::conc::coro::CoroSuspendKind,
    ) -> Result<(), String> {
        use crate::conc::coro::{CoroSuspendKind, CORO_PENDING};
        use crate::layout::{is_direct_arg_type, type_contains_table, type_size_abi};
        use crate::trampoline::CTX_CALL_DEPTH_OFF;
        use cranelift_codegen::ir::BlockArg;
        use slime_mir::{MirIntrinsic, Operand};

        let Terminator::Call {
            callee,
            args,
            dst,
            next,
            span,
        } = term
        else {
            unreachable!("coro call terminator expected");
        };
        self.current_span = *span;
        let (ret_slot, dst_info) = if let Some(d) = dst {
            let dty = place_ty(self.module, self.func, d)?;
            let (sz, align) = type_size_align_abi(self.module, &dty)
                .ok_or_else(|| format!("cannot compute ABI size for type {:?}", dty))?;
            let (slot, _) = self.temp_slot(sz.max(1));
            (Some(slot), Some((d.clone(), sz, align)))
        } else {
            (None, None)
        };
        let after_blk = self.builder.create_block();
        self.builder.append_block_param(after_blk, types::I32);

        let emit_poll = |this: &mut Self, is_resume: bool| -> Result<(), String> {
            // Re-evaluating a moved operand on resume must not zero its spilled
            // frame slot during the initial poll (e.g. `&mut` out-refs in NetWait,
            // ChanRecvWait, ChanSendWait). Consumed value args remain `!is_resume`.
            let read_arg = |this: &mut Self, op: &Operand| -> Result<cranelift_codegen::ir::Value, String> {
                let copy = match op {
                    Operand::Move(p) => Operand::Copy(p.clone()),
                    other => other.clone(),
                };
                Ok(this.eval_operand_scalar(&copy, *span)?.0)
            };
            let sid_v = this.builder.ins().iconst(types::I32, i64::from(state_id));
            let ret_addr = match ret_slot {
                Some(slot) => this.builder.ins().stack_addr(this.ptr_ty, slot, 0),
                None => this.builder.ins().iconst(this.ptr_ty, 0),
            };
            let status = match kind {
                CoroSuspendKind::Scope(id) => {
                    let [first, rest @ ..] = args.as_slice() else {
                        return Err("missing task scope argument".into());
                    };
                    let arg = read_arg(this, first)?;
                    let extra = if let Some(second) = rest.first() {
                        read_arg(this, second)?
                    } else {
                        this.builder.ins().iconst(types::I64, 0)
                    };
                    let fid = this.builder.ins().iconst(types::I32, i64::from(id.0));
                    let call = this.runtime_call(
                        Helper::CoroPollScope,
                        &[this.ctx_ptr, fid, arg, extra, sid_v, ret_addr],
                    )?;
                    this.builder.inst_results(call)[0]
                }
                CoroSuspendKind::LockWith(callback) => {
                    let handle = read_arg(this, &args[0])?;
                    let extra = read_arg(this, &args[1])?;
                    let fid = this.builder.ins().iconst(types::I32, i64::from(callback.0));
                    let call = this.runtime_call(
                        Helper::CoroPollLockWith,
                        &[this.ctx_ptr, handle, fid, extra, sid_v, ret_addr],
                    )?;
                    this.builder.inst_results(call)[0]
                }
                CoroSuspendKind::LockAcquire => {
                    let handle = read_arg(this, &args[0])?;
                    let call = this.runtime_call(
                        Helper::CoroPollLock, &[this.ctx_ptr, handle, sid_v],
                    )?;
                    this.builder.inst_results(call)[0]
                }
                CoroSuspendKind::Select { capacity } => {
                    let handles = read_arg(this, &args[0])?;
                    let count = read_arg(this, &args[1])?;
                    let dl = read_arg(this, &args[2])?;
                    let bound = this.builder.ins().iconst(types::I32, i64::from(capacity));
                    let call = this.runtime_call(
                        Helper::CoroPollSelectWait,
                        &[this.ctx_ptr, handles, count, bound, dl, sid_v, ret_addr],
                    )?;
                    this.builder.inst_results(call)[0]
                }
                CoroSuspendKind::NetWait => {
                    let Operand::FuncRef(fid) = callee else {
                        return Err("coro NetWait must be FuncRef".into());
                    };
                    let Some(MirIntrinsic::NetWait { elem_ty }) =
                        this.module.functions[fid.index()].intrinsic.clone()
                    else {
                        return Err("expected NetWait intrinsic".into());
                    };
                    let sz = type_size_abi(this.module, &elem_ty)?;
                    let listener = read_arg(this, &args[0])?;
                    let conns_ptr = read_arg(this, &args[1])?;
                    let chan = read_arg(this, &args[2])?;
                    let dl = read_arg(this, &args[3])?;
                    let out_stream = read_arg(this, &args[4])?;
                    let out_ready = read_arg(this, &args[5])?;
                    let out_msg = read_arg(this, &args[6])?;
                    let sz_v = this.builder.ins().iconst(types::I32, i64::from(sz));
                    let call = this.runtime_call(
                        Helper::CoroPollNetWait,
                        &[
                            this.ctx_ptr,
                            listener,
                            conns_ptr,
                            chan,
                            dl,
                            out_stream,
                            out_ready,
                            out_msg,
                            sz_v,
                            sid_v,
                            ret_addr,
                        ],
                    )?;
                    this.builder.inst_results(call)[0]
                }
                CoroSuspendKind::ChanRecvWait => {
                    let Operand::FuncRef(fid) = callee else {
                        return Err("coro ChanRecvWait must be FuncRef".into());
                    };
                    let Some(MirIntrinsic::ChanRecvWait { elem_ty }) =
                        this.module.functions[fid.index()].intrinsic.clone()
                    else {
                        return Err("expected ChanRecvWait intrinsic".into());
                    };
                    let sz = type_size_abi(this.module, &elem_ty)?;
                    let h = read_arg(this, &args[0])?;
                    let dl = read_arg(this, &args[1])?;
                    let dst_ptr = read_arg(this, &args[2])?;
                    let sz_v = this.builder.ins().iconst(types::I32, i64::from(sz));
                    let call = this.runtime_call(
                        Helper::CoroPollRecvWait,
                        &[this.ctx_ptr, h, dl, dst_ptr, sz_v, sid_v, ret_addr],
                    )?;
                    this.builder.inst_results(call)[0]
                }
                CoroSuspendKind::ChanSendWait => {
                    let Operand::FuncRef(fid) = callee else {
                        return Err("coro ChanSendWait must be FuncRef".into());
                    };
                    let Some(MirIntrinsic::ChanSendWait { elem_ty }) =
                        this.module.functions[fid.index()].intrinsic.clone()
                    else {
                        return Err("expected ChanSendWait intrinsic".into());
                    };
                    let sz = type_size_abi(this.module, &elem_ty)?;
                    let h = read_arg(this, &args[0])?;
                    let src_ptr = if is_resume {
                        this.builder.ins().iconst(this.ptr_ty, 0)
                    } else if is_direct_arg_type(&elem_ty) {
                        let (val, _) = this.eval_operand_scalar(&args[1], *span)?;
                        let (_, tmp) = this.temp_slot(8);
                        this.builder.ins().store(MemFlagsData::new(), val, tmp, 0);
                        tmp
                    } else {
                        this.eval_operand_scalar(&args[1], *span)?.0
                    };
                    let dl = read_arg(this, &args[2])?;
                    let rej_ptr = read_arg(this, &args[3])?;
                    let sz_v = this.builder.ins().iconst(types::I32, i64::from(sz));
                    let ty_fid = if type_contains_table(this.module, &elem_ty) {
                        fid.0
                    } else {
                        u32::MAX
                    };
                    let fid_v = this.builder.ins().iconst(types::I32, i64::from(ty_fid));
                    let call = this.runtime_call(
                        Helper::CoroPollSendWait,
                        &[
                            this.ctx_ptr,
                            h,
                            src_ptr,
                            sz_v,
                            fid_v,
                            dl,
                            rej_ptr,
                            sid_v,
                            ret_addr,
                        ],
                    )?;
                    this.builder.inst_results(call)[0]
                }
                CoroSuspendKind::CoroCall(child_fid) => {
                    let args_ptr = if is_resume {
                        this.builder.ins().iconst(this.ptr_ty, 0)
                    } else {
                        this.pack_args_buf(args, *span)?.0
                    };
                    let cf_v = this.builder.ins().iconst(types::I32, i64::from(child_fid.0));
                    let call = this.runtime_call(
                        Helper::CoroCallChild,
                        &[this.ctx_ptr, cf_v, args_ptr, ret_addr, sid_v],
                    )?;
                    this.builder.inst_results(call)[0]
                }
            };
            this.builder
                .ins()
                .jump(after_blk, &[BlockArg::Value(status)]);
            Ok(())
        };

        emit_poll(self, false)?;
        self.builder.switch_to_block(resume_blk);
        emit_poll(self, true)?;

        self.builder.switch_to_block(after_blk);
        let status = self.builder.block_params(after_blk)[0];
        let pend_v = self
            .builder
            .ins()
            .iconst(types::I32, i64::from(CORO_PENDING as i32));
        let is_pend = self.builder.ins().icmp(IntCC::Equal, status, pend_v);
        let pend_blk = self.builder.create_block();
        let done_blk = self.builder.create_block();
        self.builder.ins().brif(is_pend, pend_blk, &[], done_blk, &[]);

        self.builder.switch_to_block(pend_blk);
        self.builder
            .ins()
            .store(MemFlagsData::new(), self.saved_depth, self.ctx_ptr, CTX_CALL_DEPTH_OFF);
        self.builder.ins().return_(&[pend_v]);

        self.builder.switch_to_block(done_blk);
        let glue = self
            .func
            .call_cleanup
            .get(&block.id)
            .map_or(&[][..], Vec::as_slice);
        self.emit_check_callee_status(status, glue, drops)?;
        if let (Some(slot), Some((d, sz, align))) = (ret_slot, dst_info) {
            let (dst_addr, _) = self.compute_place_addr(&d, *span)?;
            if sz > 0 {
                let ret_addr = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                self.emit_memcpy(dst_addr, ret_addr, sz, align, align)?;
            }
        }
        self.builder
            .ins()
            .jump(self.mir_blocks[next.index()], &[]);
        Ok(())
    }
}
