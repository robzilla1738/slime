//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    types, AbiParam, InstBuilder, MemFlagsData, StackSlotData,
    StackSlotKind, Type as ClType, Value as ClValue,
};
use cranelift_module::{Linkage, Module as ClModule};
use slime_mir::{
    MirIntrinsic, TrapCode, Type,
};

use crate::layout::{
    is_direct_arg_type, type_size_abi,
    type_size_align_abi, NATIVE_SLICE_PTR_OFF,
};


use crate::lower::imports::Helper;
use crate::lower::*;
use crate::calls::ffi::{c_abi_cl_type, emit_stub_check_status, emit_stub_dispatch_fid, load_direct_word};

impl<'a, 'b, 'f> IntrinsicStub<'a, 'b, 'f> {
    pub(crate) fn lower_calls_intrinsic(&mut self, intr: &MirIntrinsic) -> Result<(), String> {
        match intr {
        MirIntrinsic::SharedNew { inner_ty, .. } => {
            let (sz, align) = type_size_align_abi(self.mir_module, inner_ty)
                .ok_or_else(|| format!("cannot lay out Shared inner type {inner_ty:?}"))?;
            let src_ptr = if is_direct_arg_type(inner_ty) {
                let ss = self.fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let raw = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
                let sp = self.fb.ins().stack_addr(self.ptr_ty, ss, 0);
                self.fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0)
            };
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let al_v = self.fb.ins().iconst(types::I32, i64::from(align));
            let st = self.call_helper(Helper::SharedNew, &[self.ctx_ptr, src_ptr, sz_v, al_v, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::SharedClone { .. } => {
            let s_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let st = self.call_helper(Helper::SharedClone, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::SharedGet { inner_ty, .. } => {
            let sz = if matches!(self.mir_func.ret_ty, Type::Ref { .. }) {
                u32::MAX
            } else {
                type_size_abi(self.mir_module, inner_ty)?
            };
            let s_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let st = self.call_helper(Helper::SharedGet, &[self.ctx_ptr, h, self.ret_ptr, sz_v])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::OnceGet { id, init_fn, elem_ty, .. } => {
            let elem_sz = type_size_abi(self.mir_module, elem_ty)?;
            let out_len = if matches!(self.mir_func.ret_ty, Type::Ref { .. }) {
                u32::MAX
            } else {
                elem_sz
            };
            let id_v = self.fb.ins().iconst(types::I32, i64::from(*id));
            let out_len_v = self.fb.ins().iconst(types::I32, i64::from(out_len));
            let st = self.call_helper(Helper::OnceBegin, &[self.ctx_ptr, id_v, self.ret_ptr, out_len_v])?;
            let need_init = self.fb.ins().icmp_imm_u(IntCC::Equal, st, i64::from(u32::MAX));
            let init_b = self.fb.create_block();
            let check_b = self.fb.create_block();
            let abort_b = self.fb.create_block();
            let done_b = self.fb.create_block();
            self.fb.ins().brif(need_init, init_b, &[], check_b, &[]);
            self.fb.switch_to_block(check_b);
            self.fb.seal_block(check_b);
            emit_stub_check_status(self.fb, st);
            self.fb.ins().jump(done_b, &[]);

            self.fb.switch_to_block(init_b);
            self.fb.seal_block(init_b);
            let val_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                elem_sz.max(8),
                3,
            ));
            let val_ptr = self.fb.ins().stack_addr(self.ptr_ty, val_slot, 0);
            let null_args = self.fb.ins().iconst(self.ptr_ty, 0);
            if self.verify_memory {
                let al8 = self.fb.ins().iconst(types::I32, 8);
                let m_uninit = self.fb.ins().iconst(types::I32, 0);
                let v_sz = self.fb.ins().iconst(types::I32, i64::from(elem_sz.max(8)));
                let _ = self.call_helper(Helper::ShadowRegisterSlot, &[self.ctx_ptr, val_ptr, v_sz, al8, m_uninit])?;
            }
            let sig_ref = self.fb.import_signature(self.sig.clone());
            let dst_st = emit_stub_dispatch_fid(self.fb, self.ptr_ty, sig_ref, self.ctx_ptr, *init_fn, null_args, val_ptr);
            let ok_init = self.fb.ins().icmp_imm_s(IntCC::Equal, dst_st, 0);
            let commit_b = self.fb.create_block();
            self.fb.ins().brif(ok_init, commit_b, &[], abort_b, &[]);

            self.fb.switch_to_block(abort_b);
            self.fb.seal_block(abort_b);
            let _ = self.call_helper(Helper::OnceAbort, &[self.ctx_ptr, id_v])?;
            emit_stub_check_status(self.fb, dst_st);
            self.fb.ins().jump(done_b, &[]);

            self.fb.switch_to_block(commit_b);
            self.fb.seal_block(commit_b);
            let esz_v = self.fb.ins().iconst(types::I32, i64::from(elem_sz));
            let cst = self.call_helper(Helper::OnceCommit, &[self.ctx_ptr, id_v, val_ptr, esz_v, self.ret_ptr, out_len_v])?;
            emit_stub_check_status(self.fb, cst);
            self.fb.ins().jump(done_b, &[]);

            self.fb.switch_to_block(done_b);
            self.fb.seal_block(done_b);
        }

        MirIntrinsic::VmSteps => {
            let zero = self.fb.ins().iconst(types::I64, 0);
            self.fb.ins().store(MemFlagsData::new(), zero, self.ret_ptr, 0);
        }
        MirIntrinsic::BufferCopies => {
            let st = self.call_helper(Helper::BufferCopies, &[self.ctx_ptr, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }
        MirIntrinsic::HeapBytes => {
            let st = self.call_helper(Helper::HeapBytes, &[self.ctx_ptr, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }
        MirIntrinsic::HeapAllocs => {
            let st = self.call_helper(Helper::HeapAllocs, &[self.ctx_ptr, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }
        MirIntrinsic::SharedRefCount { .. } => {
            let s_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let st = self.call_helper(Helper::SharedRc, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::SharedDrop { inner_ty, drop_fn, .. } => {
            let sz = type_size_abi(self.mir_module, inner_ty)?;
            let s_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let p_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                sz.max(8),
                3,
            ));
            let l_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                4,
                2,
            ));
            let p_ptr = self.fb.ins().stack_addr(self.ptr_ty, p_slot, 0);
            let l_ptr = self.fb.ins().stack_addr(self.ptr_ty, l_slot, 0);
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let st = self.call_helper(Helper::SharedDropTake,
                &[self.ctx_ptr, h, p_ptr, sz_v, l_ptr],
            )?;
            emit_stub_check_status(self.fb, st);
            if let Some(df) = *drop_fn {
                let is_last = self.fb.ins().load(types::I32, MemFlagsData::new(), l_ptr, 0);
                let run_b = self.fb.create_block();
                let done_b = self.fb.create_block();
                let cmp = self.fb.ins().icmp_imm_s(IntCC::NotEqual, is_last, 0);
                self.fb.ins().brif(cmp, run_b, &[], done_b, &[]);
                self.fb.switch_to_block(run_b);
                let ca_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let ca_ptr = self.fb.ins().stack_addr(self.ptr_ty, ca_slot, 0);
                let arg0 = if is_direct_arg_type(inner_ty) {
                    self.fb.ins().load(types::I64, MemFlagsData::new(), p_ptr, 0)
                } else {
                    p_ptr
                };
                self.fb.ins().store(MemFlagsData::new(), arg0, ca_ptr, 0);
                let dret_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let dret_ptr = self.fb.ins().stack_addr(self.ptr_ty, dret_slot, 0);
                let sig_ref = self.fb.import_signature(self.sig.clone());
                if self.verify_memory {
                    let al8 = self.fb.ins().iconst(types::I32, 8);
                    let m_init = self.fb.ins().iconst(types::I32, 1);
                    let m_uninit = self.fb.ins().iconst(types::I32, 0);
                    let c_sz = self.fb.ins().iconst(types::I32, 8);
                    let p_sz = self.fb.ins().iconst(types::I32, i64::from(sz.max(8)));
                    let _ = self.call_helper(Helper::ShadowRegisterSlot, &[self.ctx_ptr, ca_ptr, c_sz, al8, m_init])?;
                    let _ = self.call_helper(Helper::ShadowRegisterSlot, &[self.ctx_ptr, p_ptr, p_sz, al8, m_init])?;
                    let _ = self.call_helper(Helper::ShadowRegisterSlot, &[self.ctx_ptr, dret_ptr, c_sz, al8, m_uninit])?;
                }
                let dst = emit_stub_dispatch_fid(self.fb, self.ptr_ty, sig_ref, self.ctx_ptr, df, ca_ptr, dret_ptr);
                emit_stub_check_status(self.fb, dst);
                self.fb.ins().jump(done_b, &[]);
                self.fb.seal_block(run_b);
                self.fb.switch_to_block(done_b);
                self.fb.seal_block(done_b);
            }
        }

        MirIntrinsic::WeakDowngrade { .. } => {
            let s_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let st = self.call_helper(Helper::WeakDowngrade, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::WeakClone { .. } => {
            let s_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let st = self.call_helper(Helper::WeakClone, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::WeakUpgrade { .. } => {
            let s_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let st = self.call_helper(Helper::WeakUpgrade, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::WeakStrongCount { .. } => {
            let s_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let st = self.call_helper(Helper::WeakStrongRc, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::WeakWeakCount { .. } => {
            let s_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let st = self.call_helper(Helper::WeakWeakRc, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::WeakDrop { .. } => {
            let s_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let st = self.call_helper(Helper::WeakDrop, &[self.ctx_ptr, h])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::FatPtrMake {
            vtable,
            data_ty,
            owned,
            ..
        } => {
            let is_zst_nodrop = matches!(data_ty, Type::Struct(sid) if self.mir_module.structs[sid.index()].fields.is_empty())
                && self.mir_module.vtables.get(vtable.index()).is_some_and(|v| v.drop_fn.is_none());
            let data_word = if *owned && is_zst_nodrop {
                self.fb.ins().iconst(types::I64, 0)
            } else if *owned {
                let sz = type_size_abi(self.mir_module, data_ty)?;
                let src_ptr = if is_direct_arg_type(data_ty) {
                    let ss = self.fb.create_sized_stack_slot(StackSlotData::new(
                        StackSlotKind::ExplicitSlot,
                        8,
                        3,
                    ));
                    let raw = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
                    let sp = self.fb.ins().stack_addr(self.ptr_ty, ss, 0);
                    self.fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                    sp
                } else {
                    self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0)
                };
                let out_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let out_ptr = self.fb.ins().stack_addr(self.ptr_ty, out_slot, 0);
                let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
                let vt_v = self.fb.ins().iconst(types::I32, i64::from(vtable.0));
                let st = self.call_helper(Helper::FatAlloc,
                    &[self.ctx_ptr, src_ptr, sz_v, vt_v, out_ptr],
                )?;
                emit_stub_check_status(self.fb, st);
                self.fb.ins().load(types::I64, MemFlagsData::new(), out_ptr, 0)
            } else {
                self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0)
            };
            let vt_word = self.fb.ins().iconst(types::I64, i64::from(vtable.0));
            self.fb.ins().store(MemFlagsData::new(), data_word, self.ret_ptr, 0);
            self.fb.ins().store(MemFlagsData::new(), vt_word, self.ret_ptr, 8);
        }

        MirIntrinsic::FatPtrCall {
            fat_struct,
            method_index,
            consumes,
        } => {
            let owned = self.mir_module
                .fat_ptr_structs
                .get(fat_struct)
                .is_some_and(|d| d.owned);
            let fat_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let data_id = self.fb.ins().load(types::I64, MemFlagsData::new(), fat_ptr, 0);
            let vt_id = self.fb.ins().load(types::I64, MemFlagsData::new(), fat_ptr, 8);
            let res_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                8,
                3,
            ));
            let res_ptr = self.fb.ins().stack_addr(self.ptr_ty, res_slot, 0);
            let owned_v = self.fb.ins().iconst(types::I32, i64::from(owned));
            let st = self.call_helper(Helper::FatResolve,
                &[self.ctx_ptr, data_id, owned_v, res_ptr],
            )?;
            emit_stub_check_status(self.fb, st);
            let data_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), res_ptr, 0);

            let n_params = self.mir_func.param_count.max(1);
            let ca_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                (n_params * 8) as u32,
                3,
            ));
            let ca_ptr = self.fb.ins().stack_addr(self.ptr_ty, ca_slot, 0);
            for k in 1..n_params {
                let off = (k as i32) * 8;
                let v = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, off);
                self.fb.ins().store(MemFlagsData::new(), v, ca_ptr, off);
            }
            let dret_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                8,
                3,
            ));
            let dret_ptr = self.fb.ins().stack_addr(self.ptr_ty, dret_slot, 0);
            let sig_ref = self.fb.import_signature(self.sig.clone());
            if self.verify_memory {
                let al8 = self.fb.ins().iconst(types::I32, 8);
                let m_init = self.fb.ins().iconst(types::I32, 1);
                let m_uninit = self.fb.ins().iconst(types::I32, 0);
                let c_sz = self.fb.ins().iconst(types::I32, (n_params * 8) as i64);
                let r_sz = self.fb.ins().iconst(types::I32, 8);
                let _ = self.call_helper(Helper::ShadowRegisterSlot, &[self.ctx_ptr, ca_ptr, c_sz, al8, m_init])?;
                let _ = self.call_helper(Helper::ShadowRegisterSlot, &[self.ctx_ptr, dret_ptr, r_sz, al8, m_uninit])?;
            }
            let done_b = self.fb.create_block();
            let trap_b = self.fb.create_block();
            for vt in &self.mir_module.vtables {
                let Some(&mf) = vt.methods.get(*method_index as usize) else {
                    continue;
                };
                let match_b = self.fb.create_block();
                let next_b = self.fb.create_block();
                let eq = self.fb.ins().icmp_imm_s(IntCC::Equal, vt_id, i64::from(vt.id.0));
                self.fb.ins().brif(eq, match_b, &[], next_b, &[]);
                self.fb.switch_to_block(match_b);
                let wants_ref = matches!(
                    self.mir_module.functions[mf.index()].locals.first().map(|l| &l.ty),
                    Some(Type::Ref { .. })
                );
                let recv = if wants_ref || !is_direct_arg_type(&vt.concrete_ty) {
                    data_ptr
                } else {
                    load_direct_word(self.fb, data_ptr, &vt.concrete_ty)
                };
                self.fb.ins().store(MemFlagsData::new(), recv, ca_ptr, 0);
                let cst = emit_stub_dispatch_fid(self.fb, self.ptr_ty, sig_ref, self.ctx_ptr, mf, ca_ptr, self.ret_ptr);
                emit_stub_check_status(self.fb, cst);
                if *consumes && owned {
                    if wants_ref {
                        // Re-resolve `data_id` in case `mf` freed it re-entrantly.
                        let rst = self.call_helper(Helper::FatResolve,
                            &[self.ctx_ptr, data_id, owned_v, res_ptr],
                        )?;
                        emit_stub_check_status(self.fb, rst);
                        let live_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), res_ptr, 0);
                        if let Some(df) = vt.drop_fn {
                            let df_ref = matches!(
                                self.mir_module.functions[df.index()].locals.first().map(|l| &l.ty),
                                Some(Type::Ref { .. })
                            );
                            let darg = if df_ref || !is_direct_arg_type(&vt.concrete_ty) {
                                live_ptr
                            } else {
                                load_direct_word(self.fb, live_ptr, &vt.concrete_ty)
                            };
                            self.fb.ins().store(MemFlagsData::new(), darg, ca_ptr, 0);
                            let dst = emit_stub_dispatch_fid(self.fb, self.ptr_ty, sig_ref, self.ctx_ptr, df, ca_ptr, dret_ptr);
                            emit_stub_check_status(self.fb, dst);
                        }
                    }
                    let fst = self.call_helper(Helper::FatFree, &[self.ctx_ptr, data_id, owned_v])?;
                    emit_stub_check_status(self.fb, fst);
                }
                self.fb.ins().jump(done_b, &[]);
                self.fb.seal_block(match_b);
                self.fb.switch_to_block(next_b);
                self.fb.seal_block(next_b);
            }
            self.fb.ins().jump(trap_b, &[]);
            self.fb.switch_to_block(trap_b);
            let bad = self.fb.ins().iconst(types::I32, i64::from(TrapCode::InvalidEnumTag as u32));
            self.fb.ins().return_(&[bad]);
            self.fb.seal_block(trap_b);
            self.fb.switch_to_block(done_b);
            self.fb.seal_block(done_b);
        }

        MirIntrinsic::FatPtrDrop { fat_struct } => {
            let owned = self.mir_module
                .fat_ptr_structs
                .get(fat_struct)
                .is_some_and(|d| d.owned);
            if owned {
                let fat_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
                let data_id = self.fb.ins().load(types::I64, MemFlagsData::new(), fat_ptr, 0);
                let vt_id = self.fb.ins().load(types::I64, MemFlagsData::new(), fat_ptr, 8);
                let res_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let res_ptr = self.fb.ins().stack_addr(self.ptr_ty, res_slot, 0);
                let owned_v = self.fb.ins().iconst(types::I32, 1);
                let st = self.call_helper(Helper::FatResolve,
                    &[self.ctx_ptr, data_id, owned_v, res_ptr],
                )?;
                emit_stub_check_status(self.fb, st);
                let data_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), res_ptr, 0);
                let ca_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let ca_ptr = self.fb.ins().stack_addr(self.ptr_ty, ca_slot, 0);
                let dret_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let dret_ptr = self.fb.ins().stack_addr(self.ptr_ty, dret_slot, 0);
                let sig_ref = self.fb.import_signature(self.sig.clone());
                if self.verify_memory {
                    let al8 = self.fb.ins().iconst(types::I32, 8);
                    let m_init = self.fb.ins().iconst(types::I32, 1);
                    let m_uninit = self.fb.ins().iconst(types::I32, 0);
                    let c_sz = self.fb.ins().iconst(types::I32, 8);
                    let _ = self.call_helper(Helper::ShadowRegisterSlot, &[self.ctx_ptr, ca_ptr, c_sz, al8, m_init])?;
                    let _ = self.call_helper(Helper::ShadowRegisterSlot, &[self.ctx_ptr, dret_ptr, c_sz, al8, m_uninit])?;
                }
                let done_b = self.fb.create_block();
                let non_null_b = self.fb.create_block();
                let is_null = self.fb.ins().icmp_imm_s(IntCC::Equal, data_id, 0);
                self.fb.ins().brif(is_null, done_b, &[], non_null_b, &[]);
                self.fb.switch_to_block(non_null_b);
                self.fb.seal_block(non_null_b);
                for vt in &self.mir_module.vtables {
                    let Some(df) = vt.drop_fn else { continue };
                    let match_b = self.fb.create_block();
                    let next_b = self.fb.create_block();
                    let eq = self.fb.ins().icmp_imm_s(IntCC::Equal, vt_id, i64::from(vt.id.0));
                    self.fb.ins().brif(eq, match_b, &[], next_b, &[]);
                    self.fb.switch_to_block(match_b);
                    let df_ref = matches!(
                        self.mir_module.functions[df.index()].locals.first().map(|l| &l.ty),
                        Some(Type::Ref { .. })
                    );
                    let darg = if df_ref || !is_direct_arg_type(&vt.concrete_ty) {
                        data_ptr
                    } else {
                        load_direct_word(self.fb, data_ptr, &vt.concrete_ty)
                    };
                    self.fb.ins().store(MemFlagsData::new(), darg, ca_ptr, 0);
                    let dst = emit_stub_dispatch_fid(self.fb, self.ptr_ty, sig_ref, self.ctx_ptr, df, ca_ptr, dret_ptr);
                    emit_stub_check_status(self.fb, dst);
                    self.fb.ins().jump(done_b, &[]);
                    self.fb.seal_block(match_b);
                    self.fb.switch_to_block(next_b);
                    self.fb.seal_block(next_b);
                }
                self.fb.ins().jump(done_b, &[]);
                self.fb.switch_to_block(done_b);
                self.fb.seal_block(done_b);
                let fst = self.call_helper(Helper::FatFree, &[self.ctx_ptr, data_id, owned_v])?;
                emit_stub_check_status(self.fb, fst);
            }
        }

        MirIntrinsic::ExternCall { extern_id, args: ext_modes } => {
            let ext = self.mir_module
                .extern_fns
                .get(extern_id.index())
                .ok_or_else(|| format!("missing extern_fn {extern_id:?}"))?;
            let mut ext_sig = self.jit.make_signature();
            for p in &ext.params {
                if let Some(ct) = c_abi_cl_type(p, self.ptr_ty)? {
                    ext_sig.params.push(AbiParam::new(ct));
                }
            }
            let ret_cl = c_abi_cl_type(&ext.ret, self.ptr_ty)?;
            if let Some(rt) = ret_cl {
                ext_sig.returns.push(AbiParam::new(rt));
            }
            let ext_fid = self.jit
                .declare_function(&format!("__slime_ext_{}", ext.id.0), Linkage::Import, &ext_sig)
                .map_err(|e| format!("declare extern `{}` failed: {e}", ext.symbol))?;
            if ext.has_mut_ptr() || ext_modes.iter().any(slime_mir::ExternArgMode::is_mut) {
                let st = self.call_helper(Helper::MarkTainted, &[self.ctx_ptr])?;
                emit_stub_check_status(self.fb, st);
            }
            let mut call_args = Vec::with_capacity(ext.params.len());
            let mut slice_unpacks: Vec<(ClValue, ClValue, ClValue, ClValue, ClValue)> = Vec::new();
            let mut scalar_writebacks: Vec<(ClValue, ClValue, ClType, bool)> = Vec::new();
            for (i, (p, mode)) in ext.params.iter().zip(ext_modes.iter()).enumerate() {
                let raw = self.fb
                    .ins()
                    .load(types::I64, MemFlagsData::new(), self.args_ptr, (i as i32) * 8);
                match mode {
                    slime_mir::ExternArgMode::Direct => match p {
                        Type::Unit => {}
                        Type::Bool | Type::I32 | Type::U32 => {
                            call_args.push(self.fb.ins().ireduce(types::I32, raw));
                        }
                        Type::I64 | Type::U64 | Type::Ref { .. } => call_args.push(raw),
                        Type::F32 => {
                            let b = self.fb.ins().ireduce(types::I32, raw);
                            call_args.push(self.fb.ins().bitcast(types::F32, MemFlagsData::new(), b));
                        }
                        Type::F64 => {
                            call_args.push(self.fb.ins().bitcast(types::F64, MemFlagsData::new(), raw));
                        }
                        other => return Err(format!("unsupported extern arg {other:?}")),
                    },
                    slime_mir::ExternArgMode::ScalarRef { mutable, narrow_bits, signed, .. } => {
                        if let Some(bits) = narrow_bits {
                            let c_ty = match bits {
                                8 => types::I8,
                                16 => types::I16,
                                _ => return Err(format!("unsupported narrow scalar width {bits}")),
                            };
                            let slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                                StackSlotKind::ExplicitSlot, 4, 2,
                            ));
                            let slot_ptr = self.fb.ins().stack_addr(self.ptr_ty, slot, 0);
                            let init_w = self.fb.ins().load(types::I32, MemFlagsData::new(), raw, 0);
                            let init_n = self.fb.ins().ireduce(c_ty, init_w);
                            self.fb.ins().store(MemFlagsData::new(), init_n, slot_ptr, 0);
                            call_args.push(slot_ptr);
                            if *mutable {
                                scalar_writebacks.push((raw, slot_ptr, c_ty, *signed));
                            }
                        } else {
                            call_args.push(raw);
                        }
                    }
                    slime_mir::ExternArgMode::Slice { mutable, narrow_bits, signed, .. } => {
                        if let Some(bits) = narrow_bits {
                            let id_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                                StackSlotKind::ExplicitSlot, 8, 3,
                            ));
                            let ptr_slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                                StackSlotKind::ExplicitSlot, 8, 3,
                            ));
                            let id_out = self.fb.ins().stack_addr(self.ptr_ty, id_slot, 0);
                            let ptr_out = self.fb.ins().stack_addr(self.ptr_ty, ptr_slot, 0);
                            let bits_v = self.fb.ins().iconst(types::I32, i64::from(*bits));
                            let st = self.call_helper(Helper::ExternPackSlice,
                                &[self.ctx_ptr, raw, bits_v, id_out, ptr_out],
                            )?;
                            emit_stub_check_status(self.fb, st);
                            let sid = self.fb.ins().load(types::I64, MemFlagsData::new(), id_out, 0);
                            let buf_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), ptr_out, 0);
                            let wb = self.fb.ins().iconst(types::I32, i64::from(*mutable));
                            let sg = self.fb.ins().iconst(types::I32, i64::from(*signed));
                            call_args.push(buf_ptr);
                            slice_unpacks.push((sid, raw, bits_v, wb, sg));
                        } else {
                            let data_ptr = self.fb.ins().load(
                                self.ptr_ty, MemFlagsData::new(), raw, NATIVE_SLICE_PTR_OFF as i32,
                            );
                            call_args.push(data_ptr);
                        }
                    }
                }
            }
            let ext_ref = self.jit.declare_func_in_func(ext_fid, self.fb.func);
            let call = self.fb.ins().call(ext_ref, &call_args);
            let ret_val = ret_cl.map(|_| self.fb.inst_results(call)[0]);
            for (sid, slice_hdr, bits_v, wb, sg) in slice_unpacks {
                let st = self.call_helper(Helper::ExternUnpackSlice,
                    &[self.ctx_ptr, sid, slice_hdr, bits_v, wb, sg],
                )?;
                emit_stub_check_status(self.fb, st);
            }
            for (dst_ptr, slot_ptr, c_ty, is_signed) in scalar_writebacks {
                let narrowed = self.fb.ins().load(c_ty, MemFlagsData::new(), slot_ptr, 0);
                let widened = if is_signed {
                    self.fb.ins().sextend(types::I32, narrowed)
                } else {
                    self.fb.ins().uextend(types::I32, narrowed)
                };
                self.fb.ins().store(MemFlagsData::new(), widened, dst_ptr, 0);
            }
            if let (Some(rt), Some(rv)) = (ret_cl, ret_val) {
                let store_val = if rt == types::F32 {
                    self.fb.ins().bitcast(types::I32, MemFlagsData::new(), rv)
                } else if rt == types::F64 {
                    self.fb.ins().bitcast(types::I64, MemFlagsData::new(), rv)
                } else {
                    rv
                };
                self.fb.ins().store(MemFlagsData::new(), store_val, self.ret_ptr, 0);
            }
        }

            MirIntrinsic::FatPtrClone { .. } => {
                let fat_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
                let data_id = self.fb.ins().load(types::I64, MemFlagsData::new(), fat_ptr, 0);
                let vt_id = self.fb.ins().load(types::I64, MemFlagsData::new(), fat_ptr, 8);
                let st = self.call_helper(Helper::FatClone, &[self.ctx_ptr, data_id, vt_id, self.ret_ptr])?;
                emit_stub_check_status(self.fb, st);
            }
            MirIntrinsic::OnceLockNew { .. } => {
                let fid_v = self.fb.ins().iconst(types::I32, i64::from(self.mir_func.id.0));
                let st = self.call_helper(Helper::OnceLockNew, &[self.ctx_ptr, fid_v, self.ret_ptr])?;
                emit_stub_check_status(self.fb, st);
            }
            MirIntrinsic::OnceLockClone { .. } => {
                let cp = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
                let h = self.fb.ins().load(types::I64, MemFlagsData::new(), cp, 0);
                let st = self.call_helper(Helper::OnceLockClone, &[self.ctx_ptr, h, self.ret_ptr])?;
                emit_stub_check_status(self.fb, st);
            }
            MirIntrinsic::OnceLockDrop { drop_fn, .. } => {
                let cp = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
                let h = self.fb.ins().load(types::I64, MemFlagsData::new(), cp, 0);
                let df_v = self.fb.ins().iconst(types::I32, i64::from(drop_fn.map_or(u32::MAX, |f| f.0)));
                let st = self.call_helper(Helper::OnceLockDrop, &[self.ctx_ptr, h, df_v])?;
                emit_stub_check_status(self.fb, st);
            }
            MirIntrinsic::OnceLockIsInit { .. } => {
                let cp = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
                let h = self.fb.ins().load(types::I64, MemFlagsData::new(), cp, 0);
                let st = self.call_helper(Helper::OnceLockIsInit, &[self.ctx_ptr, h, self.ret_ptr])?;
                emit_stub_check_status(self.fb, st);
            }
            MirIntrinsic::OnceLockBegin { .. } => {
                let cp = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
                let h = self.fb.ins().load(types::I64, MemFlagsData::new(), cp, 0);
                let st = self.call_helper(Helper::OnceLockBegin, &[self.ctx_ptr, h, self.ret_ptr])?;
                emit_stub_check_status(self.fb, st);
            }
            MirIntrinsic::OnceLockCommit { elem_ty, .. } => {
                let cp = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
                let h = self.fb.ins().load(types::I64, MemFlagsData::new(), cp, 0);
                let sz = type_size_abi(self.mir_module, elem_ty)?;
                let src_ptr = if is_direct_arg_type(elem_ty) {
                    let ss = self.fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                    let raw = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
                    let sp = self.fb.ins().stack_addr(self.ptr_ty, ss, 0);
                    self.fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                    sp
                } else {
                    self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 8)
                };
                let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
                let st = self.call_helper(Helper::OnceLockCommit, &[self.ctx_ptr, h, src_ptr, sz_v])?;
                emit_stub_check_status(self.fb, st);
            }
            MirIntrinsic::OnceLockAbort { .. } => {
                let cp = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
                let h = self.fb.ins().load(types::I64, MemFlagsData::new(), cp, 0);
                let st = self.call_helper(Helper::OnceLockAbort, &[self.ctx_ptr, h])?;
                emit_stub_check_status(self.fb, st);
            }
            MirIntrinsic::OnceLockRead { elem_ty, .. } => {
                let cp = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
                let h = self.fb.ins().load(types::I64, MemFlagsData::new(), cp, 0);
                let ret_is_ref = matches!(self.mir_func.ret_ty, Type::Ref { .. });
                let sz_v = self.fb.ins().iconst(
                    types::I32,
                    if ret_is_ref { i64::from(u32::MAX) } else { i64::from(type_size_abi(self.mir_module, elem_ty)?) },
                );
                let st = self.call_helper(Helper::OnceLockRead, &[self.ctx_ptr, h, self.ret_ptr, sz_v])?;
                emit_stub_check_status(self.fb, st);
            }
            _ => unreachable!("intrinsic routed to wrong operation group"),
        }
        Ok(())
    }
}
