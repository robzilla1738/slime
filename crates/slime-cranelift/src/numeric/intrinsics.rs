//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::{
    types, InstBuilder, MemFlagsData,
};
use slime_mir::MirIntrinsic;



use crate::calls::ffi::emit_stub_check_status;
use crate::lower::imports::Helper;
use crate::lower::*;

impl<'a, 'b, 'f> IntrinsicStub<'a, 'b, 'f> {
    pub(crate) fn lower_numeric_intrinsic(&mut self, intr: &MirIntrinsic) -> Result<(), String> {
        match intr {
        MirIntrinsic::FAsinF32 | MirIntrinsic::FAcosF32 => {
            let helper = if matches!(intr, MirIntrinsic::FAsinF32) { Helper::F32Asin } else { Helper::F32Acos };
            let x = self.fb.ins().load(types::F32, MemFlagsData::new(), self.args_ptr, 0);
            let y = self.call_helper(helper, &[x])?;
            self.fb.ins().store(MemFlagsData::new(), y, self.ret_ptr, 0);
        }

        MirIntrinsic::FAsinF64 | MirIntrinsic::FAcosF64 => {
            let helper = if matches!(intr, MirIntrinsic::FAsinF64) { Helper::F64Asin } else { Helper::F64Acos };
            let x = self.fb.ins().load(types::F64, MemFlagsData::new(), self.args_ptr, 0);
            let y = self.call_helper(helper, &[x])?;
            self.fb.ins().store(MemFlagsData::new(), y, self.ret_ptr, 0);
        }

        MirIntrinsic::SecretMarkBuf => {
            let buf_ptr = self.fb.ins().load(self.ptr_ty, MemFlagsData::new(), self.args_ptr, 0);
            let handle = self.fb.ins().load(types::I64, MemFlagsData::new(), buf_ptr, 0);
            let status = self.call_helper(Helper::SecretMarkBuf, &[self.ctx_ptr, handle])?;
            emit_stub_check_status(self.fb, status);
        }

            _ => unreachable!("intrinsic routed to wrong operation group"),
        }
        Ok(())
    }
}
