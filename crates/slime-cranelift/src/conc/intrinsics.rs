//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::{
    types, InstBuilder, MemFlagsData, StackSlotData,
    StackSlotKind,
};
use slime_mir::MirIntrinsic;

use crate::layout::{
    is_direct_arg_type, type_contains_table, type_size_abi,
};


use crate::lower::imports::Helper;
use crate::lower::*;
use crate::calls::ffi::emit_stub_check_status;

impl<'a, 'b, 'f> IntrinsicStub<'a, 'b, 'f> {
    pub(crate) fn lower_conc_intrinsic(&mut self, intr: &MirIntrinsic) -> Result<(), String> {
        match intr {
        MirIntrinsic::AtomicU64New => {
            let init = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::AtomicU64New, &[self.ctx_ptr, init, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::AtomicU64Load => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::AtomicU64Load, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::AtomicU64Store => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let v = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let st = self.call_helper(Helper::AtomicU64Store, &[self.ctx_ptr, h, v])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::AtomicU64FetchAdd => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let d = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let st = self.call_helper(Helper::AtomicU64FetchAdd, &[self.ctx_ptr, h, d, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::AtomicU64CompareExchange => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let e = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let nv = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 16);
            let st = self.call_helper(Helper::AtomicU64Cas, &[self.ctx_ptr, h, e, nv, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::AtomicU64Drop => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::AtomicU64Drop, &[self.ctx_ptr, h])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::AtomicBoolNew => {
            let raw = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let b = self.fb.ins().ireduce(types::I32, raw);
            let st = self.call_helper(Helper::AtomicBoolNew, &[self.ctx_ptr, b, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::AtomicBoolLoad => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::AtomicBoolLoad, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::AtomicBoolStore => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let raw = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let b = self.fb.ins().ireduce(types::I32, raw);
            let st = self.call_helper(Helper::AtomicBoolStore, &[self.ctx_ptr, h, b])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::AtomicBoolSwap => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let raw = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let b = self.fb.ins().ireduce(types::I32, raw);
            let st = self.call_helper(Helper::AtomicBoolSwap, &[self.ctx_ptr, h, b, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::AtomicBoolDrop => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::AtomicBoolDrop, &[self.ctx_ptr, h])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanNew { elem_ty } => {
            let size = type_size_abi(self.mir_module, elem_ty)?;
            let width = self.fb.ins().iconst(types::I32, i64::from(size));
            let cap = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::ChanNew, &[self.ctx_ptr, cap, width, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanNewRendezvous { .. } => {
            let st = self.call_helper(Helper::ChanNewRendezvous, &[self.ctx_ptr, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanSend { elem_ty } => {
            let sz = type_size_abi(self.mir_module, elem_ty)?;
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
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
            let fid = if type_contains_table(self.mir_module, elem_ty) { self.mir_func.id.0 } else { u32::MAX };
            let fid_v = self.fb.ins().iconst(types::I32, i64::from(fid));
            let st = self.call_helper(Helper::ChanSend, &[self.ctx_ptr, h, src_ptr, sz_v, fid_v, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanTrySendOwned { elem_ty } => {
            let sz = type_size_abi(self.mir_module, elem_ty)?;
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let src_ptr = if is_direct_arg_type(elem_ty) {
                let ss = self.fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                let raw = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
                let sp = self.fb.ins().stack_addr(self.ptr_ty, ss, 0);
                self.fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 8)
            };
            let rej_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 16);
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let fid = if type_contains_table(self.mir_module, elem_ty) { self.mir_func.id.0 } else { u32::MAX };
            let fid_v = self.fb.ins().iconst(types::I32, i64::from(fid));
            let st = self.call_helper(Helper::ChanTrySendOwned, &[self.ctx_ptr, h, src_ptr, sz_v, fid_v, rej_ptr, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanRecv { elem_ty } => {
            let sz = type_size_abi(self.mir_module, elem_ty)?;
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let dst_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 8);
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let st = self.call_helper(Helper::ChanRecv, &[self.ctx_ptr, h, dst_ptr, sz_v, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanTryRecv { elem_ty } | MirIntrinsic::ChanRecvState { elem_ty } => {
            let helper = if matches!(intr, MirIntrinsic::ChanTryRecv { .. }) {
                Helper::ChanTryRecv
            } else {
                Helper::ChanRecvState
            };
            let sz = type_size_abi(self.mir_module, elem_ty)?;
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let dst_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 8);
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let st = self.call_helper(helper, &[self.ctx_ptr, h, dst_ptr, sz_v, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanRecvWait { elem_ty } => {
            let sz = type_size_abi(self.mir_module, elem_ty)?;
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let dl = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let dst_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 16);
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let st = self.call_helper(Helper::ChanRecvWait, &[self.ctx_ptr, h, dl, dst_ptr, sz_v, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanSelectWait => {
            let chans_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let count = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let dl = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 16);
            let st = self.call_helper(Helper::ChanSelectWait, &[self.ctx_ptr, chans_ptr, count, dl, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::NetWait { elem_ty } => {
            let sz = type_size_abi(self.mir_module, elem_ty)?;
            let listener = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let conns_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 8);
            let chan = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 16);
            let dl = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 24);
            let out_stream = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 32);
            let out_ready = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 40);
            let out_msg = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 48);
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let st = self.call_helper(Helper::NetWait,
                &[self.ctx_ptr, listener, conns_ptr, chan, dl, out_stream, out_ready, out_msg, sz_v, self.ret_ptr],
            )?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanSendWait { elem_ty } => {
            let sz = type_size_abi(self.mir_module, elem_ty)?;
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let src_ptr = if is_direct_arg_type(elem_ty) {
                let ss = self.fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                let raw = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
                let sp = self.fb.ins().stack_addr(self.ptr_ty, ss, 0);
                self.fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 8)
            };
            let dl = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 16);
            let rej_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 24);
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let fid = if type_contains_table(self.mir_module, elem_ty) { self.mir_func.id.0 } else { u32::MAX };
            let fid_v = self.fb.ins().iconst(types::I32, i64::from(fid));
            let st = self.call_helper(Helper::ChanSendWait, &[self.ctx_ptr, h, src_ptr, sz_v, fid_v, dl, rej_ptr, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanClose => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::ChanClose, &[self.ctx_ptr, h])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanStat => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let field = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let st = self.call_helper(Helper::ChanStat, &[self.ctx_ptr, h, field, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::ChanDrop => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::ChanDrop, &[self.ctx_ptr, h])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::HandleSlot { .. } => {
            let fid = self.fb.ins().iconst(types::I32, i64::from(self.mir_func.id.0));
            let key = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let slot = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 8);
            let status = self.call_helper(Helper::HandleSlot, &[self.ctx_ptr, fid, key, slot, self.ret_ptr])?;
            emit_stub_check_status(self.fb, status);
        }
        MirIntrinsic::LockNew { elem_ty } => {
            let sz = type_size_abi(self.mir_module, elem_ty)?;
            let src_ptr = if is_direct_arg_type(elem_ty) {
                let ss = self.fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                let raw = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
                let sp = self.fb.ins().stack_addr(self.ptr_ty, ss, 0);
                self.fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0)
            };
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let st = self.call_helper(Helper::LockNew, &[self.ctx_ptr, src_ptr, sz_v, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::LockAcquire => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::LockAcquire, &[self.ctx_ptr, h])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::LockRelease => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::LockRelease, &[self.ctx_ptr, h])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::LockWith { callback, .. } => {
            let ret_sz = type_size_abi(self.mir_module, &self.mir_func.ret_ty)?;
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let extra = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let cb_v = self.fb.ins().iconst(types::I32, i64::from(callback.0));
            let rsz_v = self.fb.ins().iconst(types::I32, i64::from(ret_sz));
            let st = self.call_helper(Helper::LockWith, &[self.ctx_ptr, h, cb_v, extra, rsz_v, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::LockClone => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::LockClone, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::LockRefCount => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::LockRefCount, &[self.ctx_ptr, h, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::LockSet { elem_ty, drop_fn } => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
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
            let df_v = self.fb.ins().iconst(types::I32, i64::from(drop_fn.map_or(u32::MAX, |f| f.0)));
            let st = self.call_helper(Helper::LockSet, &[self.ctx_ptr, h, src_ptr, sz_v, df_v])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::LockDrop { drop_fn, .. } => {
            let h = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let df_v = self.fb.ins().iconst(types::I32, i64::from(drop_fn.map_or(u32::MAX, |f| f.0)));
            let st = self.call_helper(Helper::LockDrop, &[self.ctx_ptr, h, df_v])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::TaskScopeNew => {
            let st = self.call_helper(Helper::TaskScopeNew, &[self.ctx_ptr, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::TaskScopeSetLimit => {
            let sid = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let lim = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let flag = self.fb.ins().load(types::I8, MemFlagsData::new(), self.args_ptr, 16);
            let running = self.fb.ins().uextend(types::I32, flag);
            let st = self.call_helper(Helper::TaskScopeSetLimit, &[self.ctx_ptr, sid, lim, running])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::TaskScopeSetDeadline => {
            let sid = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let dl = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let st = self.call_helper(Helper::TaskScopeSetDeadline, &[self.ctx_ptr, sid, dl])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::TaskScopeCancel => {
            let sid = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::TaskScopeCancel, &[self.ctx_ptr, sid])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::TaskScopeStat => {
            let sid = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let field = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let st = self.call_helper(Helper::TaskScopeStat, &[self.ctx_ptr, sid, field, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
            let sid = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let c_arg = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let tf_v = self.fb.ins().iconst(types::I32, i64::from(task_fn.0));
            let cf_v = self.fb.ins().iconst(types::I32, on_cancel.map_or(-1, |c| i64::from(c.0)));
            let discard_v = self.fb.ins().iconst(types::I32, discard.map_or(-1, |c| i64::from(c.0)));
            let st = self.call_helper(Helper::TaskSpawn, &[self.ctx_ptr, sid, tf_v, cf_v, discard_v, c_arg, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::TaskScopeJoin => {
            let sid = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let st = self.call_helper(Helper::TaskScopeJoin, &[self.ctx_ptr, sid, self.ret_ptr])?;
            emit_stub_check_status(self.fb, st);
        }

        MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
            let c_arg = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let sc_slot = self.fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
            let sc_ptr = self.fb.ins().stack_addr(self.ptr_ty, sc_slot, 0);
            let st = self.call_helper(Helper::TaskScopeNew, &[self.ctx_ptr, sc_ptr])?;
            emit_stub_check_status(self.fb, st);
            let sid = self.fb.ins().load(types::I64, MemFlagsData::new(), sc_ptr, 0);
            let tid_slot = self.fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
            let tid_ptr = self.fb.ins().stack_addr(self.ptr_ty, tid_slot, 0);
            for (i, &tf) in tasks.iter().enumerate() {
                let tf_v = self.fb.ins().iconst(types::I32, i64::from(tf.0));
                let cf_v = self.fb.ins().iconst(types::I32, on_cancel.get(i).map_or(-1, |c| i64::from(c.0)));
                // A static scope registers each cancellation hook at admission.
                // Its shared context already exists even if another child traps
                // before this worker first runs. Finalization picks only one path.
                let spst = self.call_helper(Helper::TaskSpawn, &[self.ctx_ptr, sid, tf_v, cf_v, cf_v, c_arg, tid_ptr])?;
                emit_stub_check_status(self.fb, spst);
            }
            let jst = self.call_helper(Helper::TaskScopeJoin, &[self.ctx_ptr, sid, self.ret_ptr])?;
            emit_stub_check_status(self.fb, jst);
        }

        MirIntrinsic::ParForReduce { elem_ty, map_leaf, merge, .. } => {
            let sz = type_size_abi(self.mir_module, elem_ty)?;
            let threads = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 0);
            let len = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 8);
            let leaf = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 16);
            let id_ptr = if is_direct_arg_type(elem_ty) {
                let ss = self.fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                let raw = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 24);
                let sp = self.fb.ins().stack_addr(self.ptr_ty, ss, 0);
                self.fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 24)
            };
            let user_ctx = self.fb.ins().load(types::I64, MemFlagsData::new(), self.args_ptr, 32);
            let sz_v = self.fb.ins().iconst(types::I32, i64::from(sz));
            let mf_v = self.fb.ins().iconst(types::I32, i64::from(map_leaf.0));
            let rg_v = self.fb.ins().iconst(types::I32, i64::from(merge.0));
            let st = self.call_helper(Helper::ParForReduce,
                &[self.ctx_ptr, threads, len, leaf, id_ptr, sz_v, mf_v, rg_v, user_ctx, self.ret_ptr],
            )?;
            emit_stub_check_status(self.fb, st);
        }

            _ => unreachable!("intrinsic routed to wrong operation group"),
        }
        Ok(())
    }
}
