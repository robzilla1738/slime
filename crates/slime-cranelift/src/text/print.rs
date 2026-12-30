//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::{
    types, InstBuilder, MemFlagsData,
};
use slime_mir::{
    Statement, Type,
};



use crate::lower::imports::Helper;
use crate::lower::*;

impl<'a, 'f> FnLowerer<'a, 'f> {
    pub(crate) fn lower_print_stmt(
        &mut self,
        stmt: &Statement,
    ) -> Result<bool, String> {
        match stmt {
            Statement::Print {
                format,
                value,
                newline,
                span,
            } => {
                use slime_mir::PrintFormat;
                self.current_span = *span;
                let nl = self.builder.ins().iconst(types::I32, i64::from(*newline));
                let call = match format {
                    PrintFormat::Empty => self.runtime_call(Helper::PrintEmpty, &[self.ctx_ptr])?,
                    PrintFormat::Str => {
                        let op = value.as_ref().ok_or("missing print str operand")?;
                        let (addr, ty) = self.eval_operand_temp(op, *span)?;
                        let (data_ptr, len, _stride) = match ty {
                            Type::Slice { elem, .. } => self.validate_slice(addr, &elem, *span)?,
                            Type::Ref { inner, .. } => match *inner {
                                Type::Slice { elem, .. } => {
                                    let inner_ptr = self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), addr, 0);
                                    self.validate_slice(inner_ptr, &elem, *span)?
                                }
                                _ => return Err("expected str slice".into()),
                            },
                            _ => return Err("expected str slice".into()),
                        };
                        self.runtime_call(Helper::PrintStr, &[self.ctx_ptr, data_ptr, len, nl])?
                    }
                    PrintFormat::String => {
                        let op = value.as_ref().ok_or("missing print String operand")?;
                        let (addr, ty) = self.eval_operand_temp(op, *span)?;
                        let th = match ty {
                            Type::Table(_) => {
                                self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0)
                            }
                            Type::Ref { .. } => {
                                let inner_ptr = self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), addr, 0);
                                self.builder.ins().load(types::I64, MemFlagsData::new(), inner_ptr, 0)
                            }
                            _ => return Err("expected String table".into()),
                        };
                        self.runtime_call(Helper::PrintString, &[self.ctx_ptr, th, nl])?
                    }
                    PrintFormat::Bool => {
                        let op = value.as_ref().ok_or("missing print bool operand")?;
                        let (v, _) = self.eval_operand_scalar(op, *span)?;
                        let flag = self.builder.ins().uextend(types::I32, v);
                        self.runtime_call(Helper::PrintBool, &[self.ctx_ptr, flag, nl])?
                    }
                    PrintFormat::Signed => {
                        let op = value.as_ref().ok_or("missing print signed operand")?;
                        let (v, ty) = self.eval_operand_scalar(op, *span)?;
                        let wide = if ty == Type::I32 {
                            self.builder.ins().sextend(types::I64, v)
                        } else {
                            v
                        };
                        self.runtime_call(Helper::PrintSigned, &[self.ctx_ptr, wide, nl])?
                    }
                    PrintFormat::Unsigned => {
                        let op = value.as_ref().ok_or("missing print unsigned operand")?;
                        let (v, ty) = self.eval_operand_scalar(op, *span)?;
                        let wide = if ty == Type::U32 {
                            self.builder.ins().uextend(types::I64, v)
                        } else {
                            v
                        };
                        self.runtime_call(Helper::PrintUnsigned, &[self.ctx_ptr, wide, nl])?
                    }
                };
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            _ => unreachable!("statement routed to wrong operation group"),
        }
    }
}
