//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, InstBuilder, MemFlagsData, Value as ClValue,
};
use slime_mir::{
    BinOp, CastKind, Operand, Span, TrapCode, TrapOperandKind, Type, UnOp,
};

use crate::shadow::AccessMode;


use crate::lower::imports::Helper;
use crate::lower::*;

impl<'a, 'f> FnLowerer<'a, 'f> {
    fn emit_canon_nan(&mut self, val: ClValue, ty: &Type) -> ClValue {
        let is_nan = self.builder.ins().fcmp(FloatCC::Unordered, val, val);
        let nan = if *ty == Type::F32 {
            let bits = self.builder.ins().iconst(types::I32, i64::from(slime_math::CANON_NAN_F32_BITS));
            self.builder.ins().bitcast(types::F32, MemFlagsData::new(), bits)
        } else {
            let bits = self.builder.ins().iconst(types::I64, slime_math::CANON_NAN_F64_BITS as i64);
            self.builder.ins().bitcast(types::F64, MemFlagsData::new(), bits)
        };
        self.builder.ins().select(is_nan, nan, val)
    }

    pub(crate) fn eval_binop_into(
        &mut self,
        op: BinOp,
        lhs: &Operand,
        rhs: &Operand,
        dst_addr: ClValue,
        span: Span,
    ) -> Result<(), String> {
        let lty = operand_type(self.module, self.func, lhs)?;
        match op {
            // Vector and matrix operations
            BinOp::VecAdd | BinOp::VecSub | BinOp::VecMul | BinOp::VecDiv => {
                let (la, _) = self.eval_operand_temp(lhs, span)?;
                let (ra, _) = self.eval_operand_temp(rhs, span)?;
                let len = vec_or_mat_len(&lty);
                let total = (len as u32) * 4;
                self.emit_shadow_check(la, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(ra, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, total, 4, AccessMode::Write)?;
                for i in 0..len {
                    let off = (i as i32) * 4;
                    let a = self.builder.ins().load(types::F32, MemFlagsData::new(), la, off);
                    let b = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, off);
                    let r = match op {
                        BinOp::VecAdd => self.builder.ins().fadd(a, b),
                        BinOp::VecSub => self.builder.ins().fsub(a, b),
                        BinOp::VecMul => self.builder.ins().fmul(a, b),
                        BinOp::VecDiv => self.builder.ins().fdiv(a, b),
                        _ => unreachable!(),
                    };
                    self.builder.ins().store(MemFlagsData::new(), r, dst_addr, off);
                }
                Ok(())
            }
            BinOp::VecScale => {
                let (la, _) = self.eval_operand_temp(lhs, span)?;
                let (s, _) = self.eval_operand_scalar(rhs, span)?;
                let len = vec_or_mat_len(&lty);
                let total = (len as u32) * 4;
                self.emit_shadow_check(la, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, total, 4, AccessMode::Write)?;
                for i in 0..len {
                    let off = (i as i32) * 4;
                    let a = self.builder.ins().load(types::F32, MemFlagsData::new(), la, off);
                    let r = self.builder.ins().fmul(a, s);
                    self.builder.ins().store(MemFlagsData::new(), r, dst_addr, off);
                }
                Ok(())
            }
            BinOp::VecDot => {
                let (la, _) = self.eval_operand_temp(lhs, span)?;
                let (ra, _) = self.eval_operand_temp(rhs, span)?;
                let len = vec_or_mat_len(&lty);
                let total = (len as u32) * 4;
                self.emit_shadow_check(la, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(ra, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                let mut acc = None;
                for i in 0..len {
                    let off = (i as i32) * 4;
                    let a = self.builder.ins().load(types::F32, MemFlagsData::new(), la, off);
                    let b = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, off);
                    let prod = self.builder.ins().fmul(a, b);
                    acc = Some(match acc {
                        None => prod,
                        Some(prev) => self.builder.ins().fadd(prev, prod),
                    });
                }
                let out = acc.unwrap_or_else(|| self.builder.ins().f32const(0.0));
                self.builder.ins().store(MemFlagsData::new(), out, dst_addr, 0);
                Ok(())
            }
            BinOp::VecCross => {
                let (la, _) = self.eval_operand_temp(lhs, span)?;
                let (ra, _) = self.eval_operand_temp(rhs, span)?;
                self.emit_shadow_check(la, 12, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(ra, 12, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 12, 4, AccessMode::Write)?;
                let ax = self.builder.ins().load(types::F32, MemFlagsData::new(), la, 0);
                let ay = self.builder.ins().load(types::F32, MemFlagsData::new(), la, 4);
                let az = self.builder.ins().load(types::F32, MemFlagsData::new(), la, 8);
                let bx = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, 0);
                let by = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, 4);
                let bz = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, 8);
                let p0 = self.builder.ins().fmul(ay, bz);
                let p1 = self.builder.ins().fmul(az, by);
                let cx = self.builder.ins().fsub(p0, p1);
                let p2 = self.builder.ins().fmul(az, bx);
                let p3 = self.builder.ins().fmul(ax, bz);
                let cy = self.builder.ins().fsub(p2, p3);
                let p4 = self.builder.ins().fmul(ax, by);
                let p5 = self.builder.ins().fmul(ay, bx);
                let cz = self.builder.ins().fsub(p4, p5);
                self.builder.ins().store(MemFlagsData::new(), cx, dst_addr, 0);
                self.builder.ins().store(MemFlagsData::new(), cy, dst_addr, 4);
                self.builder.ins().store(MemFlagsData::new(), cz, dst_addr, 8);
                Ok(())
            }
            BinOp::MatVecMul => {
                let (ma, _) = self.eval_operand_temp(lhs, span)?;
                let (va, _) = self.eval_operand_temp(rhs, span)?;
                self.emit_shadow_check(ma, 64, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(va, 16, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 16, 4, AccessMode::Write)?;
                let v = [
                    self.builder.ins().load(types::F32, MemFlagsData::new(), va, 0),
                    self.builder.ins().load(types::F32, MemFlagsData::new(), va, 4),
                    self.builder.ins().load(types::F32, MemFlagsData::new(), va, 8),
                    self.builder.ins().load(types::F32, MemFlagsData::new(), va, 12),
                ];
                for row in 0..4usize {
                    let m0 = self.builder.ins().load(types::F32, MemFlagsData::new(), ma, (row * 4) as i32);
                    let m1 = self.builder.ins().load(types::F32, MemFlagsData::new(), ma, ((4 + row) * 4) as i32);
                    let m2 = self.builder.ins().load(types::F32, MemFlagsData::new(), ma, ((8 + row) * 4) as i32);
                    let m3 = self.builder.ins().load(types::F32, MemFlagsData::new(), ma, ((12 + row) * 4) as i32);
                    let t0 = self.builder.ins().fmul(m0, v[0]);
                    let t1 = self.builder.ins().fmul(m1, v[1]);
                    let t2 = self.builder.ins().fmul(m2, v[2]);
                    let t3 = self.builder.ins().fmul(m3, v[3]);
                    let s01 = self.builder.ins().fadd(t0, t1);
                    let s012 = self.builder.ins().fadd(s01, t2);
                    let s = self.builder.ins().fadd(s012, t3);
                    self.builder.ins().store(MemFlagsData::new(), s, dst_addr, (row * 4) as i32);
                }
                Ok(())
            }
            BinOp::MatMul => {
                let (aa, _) = self.eval_operand_temp(lhs, span)?;
                let (ba, _) = self.eval_operand_temp(rhs, span)?;
                self.emit_shadow_check(aa, 64, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(ba, 64, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 64, 4, AccessMode::Write)?;
                for col in 0..4usize {
                    let b0 = self.builder.ins().load(types::F32, MemFlagsData::new(), ba, ((col * 4) * 4) as i32);
                    let b1 = self.builder.ins().load(types::F32, MemFlagsData::new(), ba, ((col * 4 + 1) * 4) as i32);
                    let b2 = self.builder.ins().load(types::F32, MemFlagsData::new(), ba, ((col * 4 + 2) * 4) as i32);
                    let b3 = self.builder.ins().load(types::F32, MemFlagsData::new(), ba, ((col * 4 + 3) * 4) as i32);
                    for row in 0..4usize {
                        let a0 = self.builder.ins().load(types::F32, MemFlagsData::new(), aa, (row * 4) as i32);
                        let a1 = self.builder.ins().load(types::F32, MemFlagsData::new(), aa, ((4 + row) * 4) as i32);
                        let a2 = self.builder.ins().load(types::F32, MemFlagsData::new(), aa, ((8 + row) * 4) as i32);
                        let a3 = self.builder.ins().load(types::F32, MemFlagsData::new(), aa, ((12 + row) * 4) as i32);
                        let t0 = self.builder.ins().fmul(a0, b0);
                        let t1 = self.builder.ins().fmul(a1, b1);
                        let t2 = self.builder.ins().fmul(a2, b2);
                        let t3 = self.builder.ins().fmul(a3, b3);
                        let s01 = self.builder.ins().fadd(t0, t1);
                        let s012 = self.builder.ins().fadd(s01, t2);
                        let s = self.builder.ins().fadd(s012, t3);
                        self.builder
                            .ins()
                            .store(MemFlagsData::new(), s, dst_addr, ((col * 4 + row) * 4) as i32);
                    }
                }
                Ok(())
            }
            BinOp::Eq | BinOp::Ne if lty.is_vec() || matches!(lty, Type::Handle(_) | Type::Unit) => {
                let res = self.eval_aggregate_eq(op == BinOp::Ne, &lty, lhs, rhs, span)?;
                self.emit_shadow_check(dst_addr, 1, 1, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), res, dst_addr, 0);
                Ok(())
            }
            _ => {
                let (lv, _) = self.eval_operand_scalar(lhs, span)?;
                let (rv, _) = self.eval_operand_scalar(rhs, span)?;
                let (out, out_ty) = self.eval_scalar_binop(op, &lty, lv, rv, span)?;
                self.store_scalar(dst_addr, &out_ty, out)?;
                Ok(())
            }
        }
    }
    pub(crate) fn eval_scalar_binop(
        &mut self,
        op: BinOp,
        ty: &Type,
        l: ClValue,
        r: ClValue,
        span: Span,
    ) -> Result<(ClValue, Type), String> {
        let is_signed = ty.is_signed_int();
        let is_float = ty.is_float();
        let cl_ty = scalar_cl_ty(ty);

        Ok(match op {
            BinOp::CheckedAdd => {
                let (res, ovf) = if is_signed {
                    self.builder.ins().sadd_overflow(l, r)
                } else {
                    self.builder.ins().uadd_overflow(l, r)
                };
                let kind = match ty {
                    Type::I32 => TrapOperandKind::AddI32,
                    Type::I64 => TrapOperandKind::AddI64,
                    Type::U32 => TrapOperandKind::AddU32,
                    _ => TrapOperandKind::AddU64,
                };
                let l64 = self.value_as_u64(l, is_signed);
                let r64 = self.value_as_u64(r, is_signed);
                self.emit_trap_if_ops(ovf, TrapCode::IntegerOverflow, kind, l64, r64, span)?;
                (res, ty.clone())
            }
            BinOp::CheckedSub => {
                let (res, ovf) = if is_signed {
                    self.builder.ins().ssub_overflow(l, r)
                } else {
                    self.builder.ins().usub_overflow(l, r)
                };
                let kind = match ty {
                    Type::I32 => TrapOperandKind::SubI32,
                    Type::I64 => TrapOperandKind::SubI64,
                    Type::U32 => TrapOperandKind::SubU32,
                    _ => TrapOperandKind::SubU64,
                };
                let l64 = self.value_as_u64(l, is_signed);
                let r64 = self.value_as_u64(r, is_signed);
                self.emit_trap_if_ops(ovf, TrapCode::IntegerOverflow, kind, l64, r64, span)?;
                (res, ty.clone())
            }
            BinOp::CheckedMul => {
                let (res, ovf) = if is_signed {
                    self.builder.ins().smul_overflow(l, r)
                } else {
                    self.builder.ins().umul_overflow(l, r)
                };
                let kind = match ty {
                    Type::I32 => TrapOperandKind::MulI32,
                    Type::I64 => TrapOperandKind::MulI64,
                    Type::U32 => TrapOperandKind::MulU32,
                    _ => TrapOperandKind::MulU64,
                };
                let l64 = self.value_as_u64(l, is_signed);
                let r64 = self.value_as_u64(r, is_signed);
                self.emit_trap_if_ops(ovf, TrapCode::IntegerOverflow, kind, l64, r64, span)?;
                (res, ty.clone())
            }
            BinOp::CheckedDiv | BinOp::CheckedRem => {
                let l64 = self.value_as_u64(l, is_signed);
                let r64 = self.value_as_u64(r, is_signed);
                let z = self.builder.ins().iconst(types::I64, 0);
                let is_zero = self.builder.ins().icmp_imm_s(IntCC::Equal, r, 0);
                let zkind = match (op, ty) {
                    (BinOp::CheckedDiv, Type::I32) => TrapOperandKind::DivByZeroI32,
                    (BinOp::CheckedDiv, Type::I64) => TrapOperandKind::DivByZeroI64,
                    (BinOp::CheckedDiv, Type::U32) => TrapOperandKind::DivByZeroU32,
                    (BinOp::CheckedDiv, _) => TrapOperandKind::DivByZeroU64,
                    (BinOp::CheckedRem, Type::I32) => TrapOperandKind::RemByZeroI32,
                    (BinOp::CheckedRem, Type::I64) => TrapOperandKind::RemByZeroI64,
                    (BinOp::CheckedRem, Type::U32) => TrapOperandKind::RemByZeroU32,
                    _ => TrapOperandKind::RemByZeroU64,
                };
                self.emit_trap_if_ops(is_zero, TrapCode::DivideByZero, zkind, l64, z, span)?;
                if is_signed {
                    let min_val = if *ty == Type::I32 {
                        i32::MIN as i64
                    } else {
                        i64::MIN
                    };
                    let is_min = self.builder.ins().icmp_imm_s(IntCC::Equal, l, min_val);
                    let is_neg1 = self.builder.ins().icmp_imm_s(IntCC::Equal, r, -1);
                    let ovf = self.builder.ins().band(is_min, is_neg1);
                    let okind = match (op, ty) {
                        (BinOp::CheckedDiv, Type::I32) => TrapOperandKind::DivOverflowI32,
                        (BinOp::CheckedDiv, _) => TrapOperandKind::DivOverflowI64,
                        (_, Type::I32) => TrapOperandKind::RemOverflowI32,
                        _ => TrapOperandKind::RemOverflowI64,
                    };
                    self.emit_trap_if_ops(ovf, TrapCode::IntegerOverflow, okind, l64, r64, span)?;
                }
                let res = match (op, is_signed) {
                    (BinOp::CheckedDiv, true) => self.builder.ins().sdiv(l, r),
                    (BinOp::CheckedDiv, false) => self.builder.ins().udiv(l, r),
                    (BinOp::CheckedRem, true) => self.builder.ins().srem(l, r),
                    (BinOp::CheckedRem, false) => self.builder.ins().urem(l, r),
                    _ => unreachable!(),
                };
                (res, ty.clone())
            }
            BinOp::WrapAdd => (self.builder.ins().iadd(l, r), ty.clone()),
            BinOp::WrapSub => (self.builder.ins().isub(l, r), ty.clone()),
            BinOp::WrapMul => (self.builder.ins().imul(l, r), ty.clone()),
            BinOp::SatAdd => {
                if is_signed {
                    let (res, ovf) = self.builder.ins().sadd_overflow(l, r);
                    let (min_v, max_v) = signed_min_max(&mut self.builder, cl_ty);
                    let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, l, 0);
                    let sat = self.builder.ins().select(neg, min_v, max_v);
                    (self.builder.ins().select(ovf, sat, res), ty.clone())
                } else {
                    let (res, ovf) = self.builder.ins().uadd_overflow(l, r);
                    let max_v = self.builder.ins().iconst(cl_ty, -1);
                    (self.builder.ins().select(ovf, max_v, res), ty.clone())
                }
            }
            BinOp::SatSub => {
                if is_signed {
                    let (res, ovf) = self.builder.ins().ssub_overflow(l, r);
                    let (min_v, max_v) = signed_min_max(&mut self.builder, cl_ty);
                    let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, l, 0);
                    let sat = self.builder.ins().select(neg, min_v, max_v);
                    (self.builder.ins().select(ovf, sat, res), ty.clone())
                } else {
                    let (res, ovf) = self.builder.ins().usub_overflow(l, r);
                    let zero_v = self.builder.ins().iconst(cl_ty, 0);
                    (self.builder.ins().select(ovf, zero_v, res), ty.clone())
                }
            }
            BinOp::SatMul => {
                if is_signed {
                    let (res, ovf) = self.builder.ins().smul_overflow(l, r);
                    let (min_v, max_v) = signed_min_max(&mut self.builder, cl_ty);
                    let sign = self.builder.ins().bxor(l, r);
                    let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, sign, 0);
                    let sat = self.builder.ins().select(neg, min_v, max_v);
                    (self.builder.ins().select(ovf, sat, res), ty.clone())
                } else {
                    let (res, ovf) = self.builder.ins().umul_overflow(l, r);
                    let max_v = self.builder.ins().iconst(cl_ty, -1);
                    (self.builder.ins().select(ovf, max_v, res), ty.clone())
                }
            }
            BinOp::BitAnd | BinOp::And => (self.builder.ins().band(l, r), ty.clone()),
            BinOp::BitOr | BinOp::Or => (self.builder.ins().bor(l, r), ty.clone()),
            BinOp::BitXor => (self.builder.ins().bxor(l, r), ty.clone()),
            BinOp::Shl | BinOp::Shr => {
                let width = ty.int_bit_width().ok_or("shift on non-int")?;
                let oob = self
                    .builder
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, r, width as i64);
                let kind = if op == BinOp::Shl {
                    TrapOperandKind::ShlOverflow
                } else {
                    TrapOperandKind::ShrOverflow
                };
                let r64 = self.value_as_u64(r, false);
                let w64 = self.builder.ins().iconst(types::I64, width as i64);
                self.emit_trap_if_ops(oob, TrapCode::IntegerOverflow, kind, r64, w64, span)?;
                let res = match (op, is_signed) {
                    (BinOp::Shl, _) => self.builder.ins().ishl(l, r),
                    (BinOp::Shr, true) => self.builder.ins().sshr(l, r),
                    (BinOp::Shr, false) => self.builder.ins().ushr(l, r),
                    _ => unreachable!(),
                };
                (res, ty.clone())
            }
            BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv => {
                let res = match op {
                    BinOp::FAdd => self.builder.ins().fadd(l, r),
                    BinOp::FSub => self.builder.ins().fsub(l, r),
                    BinOp::FMul => self.builder.ins().fmul(l, r),
                    _ => self.builder.ins().fdiv(l, r),
                };
                (self.emit_canon_nan(res, ty), ty.clone())
            }
            BinOp::FRem => {
                let fref = if *ty == Type::F32 { Helper::F32Fmod } else { Helper::F64Fmod };
                let call = self.runtime_call(fref, &[l, r])?;
                (self.builder.inst_results(call)[0], ty.clone())
            }
            BinOp::FMin | BinOp::FMax => {
                // Cranelift preserves signed-zero ties but propagates NaNs.
                // Use the shared number-preferred semantics for unordered pairs.
                let nan = self.builder.create_block();
                self.builder.set_cold_block(nan);
                let ordered = self.builder.create_block();
                let done = self.builder.create_block();
                let result = self.builder.append_block_param(done, scalar_cl_ty(ty));
                let unordered = self.builder.ins().fcmp(FloatCC::Unordered, l, r);
                self.builder.ins().brif(unordered, nan, &[], ordered, &[]);

                self.builder.switch_to_block(ordered);
                let value = if op == BinOp::FMin {
                    self.builder.ins().fmin(l, r)
                } else {
                    self.builder.ins().fmax(l, r)
                };
                self.builder.ins().jump(done, &[value.into()]);

                self.builder.switch_to_block(nan);
                let fref = match (op, ty) {
                    (BinOp::FMin, Type::F32) => Helper::F32Min,
                    (BinOp::FMin, _) => Helper::F64Min,
                    (BinOp::FMax, Type::F32) => Helper::F32Max,
                    _ => Helper::F64Max,
                };
                let call = self.runtime_call(fref, &[l, r])?;
                let value = self.builder.inst_results(call)[0];
                self.builder.ins().jump(done, &[value.into()]);
                self.builder.switch_to_block(done);
                (result, ty.clone())
            }
            BinOp::FAtan2 => {
                let fref = if *ty == Type::F32 { Helper::F32Atan2 } else { Helper::F64Atan2 };
                let call = self.runtime_call(fref, &[l, r])?;
                (self.builder.inst_results(call)[0], ty.clone())
            }
            BinOp::FPow => {
                let fref = if *ty == Type::F32 {
                    Helper::F32Pow
                } else {
                    Helper::F64Pow
                };
                let call = self.runtime_call(fref, &[l, r])?;
                (self.builder.inst_results(call)[0], ty.clone())
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let b = if is_float {
                    let cc = match op {
                        BinOp::Eq => FloatCC::Equal,
                        BinOp::Ne => FloatCC::NotEqual,
                        BinOp::Lt => FloatCC::LessThan,
                        BinOp::Le => FloatCC::LessThanOrEqual,
                        BinOp::Gt => FloatCC::GreaterThan,
                        BinOp::Ge => FloatCC::GreaterThanOrEqual,
                        _ => unreachable!(),
                    };
                    self.builder.ins().fcmp(cc, l, r)
                } else {
                    let cc = match (op, is_signed) {
                        (BinOp::Eq, _) => IntCC::Equal,
                        (BinOp::Ne, _) => IntCC::NotEqual,
                        (BinOp::Lt, true) => IntCC::SignedLessThan,
                        (BinOp::Lt, false) => IntCC::UnsignedLessThan,
                        (BinOp::Le, true) => IntCC::SignedLessThanOrEqual,
                        (BinOp::Le, false) => IntCC::UnsignedLessThanOrEqual,
                        (BinOp::Gt, true) => IntCC::SignedGreaterThan,
                        (BinOp::Gt, false) => IntCC::UnsignedGreaterThan,
                        (BinOp::Ge, true) => IntCC::SignedGreaterThanOrEqual,
                        (BinOp::Ge, false) => IntCC::UnsignedGreaterThanOrEqual,
                        _ => unreachable!(),
                    };
                    self.builder.ins().icmp(cc, l, r)
                };
                (b, Type::Bool)
            }
            _ => return Err(format!("unsupported scalar binop {:?}", op)),
        })
    }
    pub(crate) fn eval_unop_into(
        &mut self,
        op: UnOp,
        operand: &Operand,
        dst_addr: ClValue,
        span: Span,
    ) -> Result<(), String> {
        let ty = operand_type(self.module, self.func, operand)?;
        match op {
            UnOp::VecNeg => {
                let (addr, _) = self.eval_operand_temp(operand, span)?;
                let len = vec_or_mat_len(&ty);
                let total = (len as u32) * 4;
                self.emit_shadow_check(addr, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, total, 4, AccessMode::Write)?;
                for i in 0..len {
                    let off = (i as i32) * 4;
                    let a = self.builder.ins().load(types::F32, MemFlagsData::new(), addr, off);
                    let r = self.builder.ins().fneg(a);
                    self.builder.ins().store(MemFlagsData::new(), r, dst_addr, off);
                }
                Ok(())
            }
            UnOp::VecLen => {
                let (addr, _) = self.eval_operand_temp(operand, span)?;
                let len = vec_or_mat_len(&ty);
                self.emit_shadow_check(addr, (len as u32) * 4, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                let sum = self.emit_vec_sq_len(addr, len);
                let r = self.builder.ins().sqrt(sum);
                self.builder.ins().store(MemFlagsData::new(), r, dst_addr, 0);
                Ok(())
            }
            UnOp::VecNormalize => {
                let (addr, _) = self.eval_operand_temp(operand, span)?;
                let len = vec_or_mat_len(&ty);
                let total = (len as u32) * 4;
                self.emit_shadow_check(addr, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, total, 4, AccessMode::Write)?;
                let sum = self.emit_vec_sq_len(addr, len);
                let mag = self.builder.ins().sqrt(sum);
                let zero = self.builder.ins().f32const(0.0);
                let is_zero = self.builder.ins().fcmp(FloatCC::Equal, mag, zero);
                for i in 0..len {
                    let off = (i as i32) * 4;
                    let a = self.builder.ins().load(types::F32, MemFlagsData::new(), addr, off);
                    let norm = self.builder.ins().fdiv(a, mag);
                    let out = self.builder.ins().select(is_zero, zero, norm);
                    self.builder.ins().store(MemFlagsData::new(), out, dst_addr, off);
                }
                Ok(())
            }
            _ => {
                let (v, _) = self.eval_operand_scalar(operand, span)?;
                let r = match op {
                    UnOp::CheckedNeg => {
                        let min_val = if ty == Type::I32 {
                            i32::MIN as i64
                        } else {
                            i64::MIN
                        };
                        let is_min = self.builder.ins().icmp_imm_s(IntCC::Equal, v, min_val);
                        let kind = if ty == Type::I32 {
                            TrapOperandKind::NegOverflowI32
                        } else {
                            TrapOperandKind::NegOverflowI64
                        };
                        let v64 = self.value_as_u64(v, true);
                        let z = self.builder.ins().iconst(types::I64, 0);
                        self.emit_trap_if_ops(is_min, TrapCode::IntegerOverflow, kind, v64, z, span)?;
                        self.builder.ins().ineg(v)
                    }
                    UnOp::WrapNeg => self.builder.ins().ineg(v),
                    UnOp::FNeg => self.builder.ins().fneg(v),
                    UnOp::FSqrt => {
                        let res = self.builder.ins().sqrt(v);
                        self.emit_canon_nan(res, &ty)
                    }
                    UnOp::FAbs => self.builder.ins().fabs(v),
                    UnOp::FFloor => {
                        let res = self.builder.ins().floor(v);
                        self.emit_canon_nan(res, &ty)
                    }
                    UnOp::FCeil => {
                        let res = self.builder.ins().ceil(v);
                        self.emit_canon_nan(res, &ty)
                    }
                    UnOp::FExp | UnOp::FLog | UnOp::FLog2 | UnOp::FTan | UnOp::FSin | UnOp::FCos | UnOp::FRound => {
                        let fref = match (op, &ty) {
                            (UnOp::FExp, Type::F32) => Helper::F32Exp,
                            (UnOp::FExp, Type::F64) => Helper::F64Exp,
                            (UnOp::FLog, Type::F32) => Helper::F32Log,
                            (UnOp::FLog2, Type::F32) => Helper::F32Log2,
                            (UnOp::FLog, Type::F64) => Helper::F64Log,
                            (UnOp::FLog2, Type::F64) => Helper::F64Log2,
                            (UnOp::FTan, Type::F32) => Helper::F32Tan,
                            (UnOp::FTan, Type::F64) => Helper::F64Tan,
                            (UnOp::FRound, Type::F32) => Helper::F32Round,
                            (UnOp::FRound, Type::F64) => Helper::F64Round,
                            (UnOp::FSin, Type::F32) => Helper::F32Sin,
                            (UnOp::FSin, Type::F64) => Helper::F64Sin,
                            (UnOp::FCos, Type::F32) => Helper::F32Cos,
                            (UnOp::FCos, Type::F64) => Helper::F64Cos,
                            _ => unreachable!("verified float operand"),
                        };
                        let call = self.runtime_call(fref, &[v])?;
                        self.builder.inst_results(call)[0]
                    }
                    UnOp::Not => self.builder.ins().bxor_imm_s(v, 1),
                    UnOp::CountOnes => self.builder.ins().popcnt(v),
                    UnOp::LeadingZeros => self.builder.ins().clz(v),
                    UnOp::TrailingZeros => self.builder.ins().ctz(v),
                    UnOp::BitNot => self.builder.ins().bnot(v),
                    _ => unreachable!(),
                };
                self.store_scalar(dst_addr, &ty, r)?;
                Ok(())
            }
        }
    }
    pub(crate) fn eval_cast(&mut self, kind: CastKind, operand: &Operand, span: Span) -> Result<ClValue, String> {
        let (v, _) = self.eval_operand_scalar(operand, span)?;
        Ok(match kind {
            CastKind::I32ToI64 => self.builder.ins().sextend(types::I64, v),
            CastKind::I64ToI32Checked => {
                let too_lo = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, i32::MIN as i64);
                let too_hi = self.builder.ins().icmp_imm_s(IntCC::SignedGreaterThan, v, i32::MAX as i64);
                let bad = self.builder.ins().bor(too_lo, too_hi);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(bad, TrapCode::IntegerOverflow, TrapOperandKind::CastI64, v, z, span)?;
                self.builder.ins().ireduce(types::I32, v)
            }
            CastKind::I64ToI32Trunc => self.builder.ins().ireduce(types::I32, v),
            CastKind::U32ToU64 | CastKind::U32ToI64 => self.builder.ins().uextend(types::I64, v),
            CastKind::U64ToU32Checked => {
                let too_hi = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, v, u32::MAX as i64);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(too_hi, TrapCode::IntegerOverflow, TrapOperandKind::CastU64, v, z, span)?;
                self.builder.ins().ireduce(types::I32, v)
            }
            CastKind::I32ToU32Checked | CastKind::I64ToU64Checked | CastKind::U64ToI64Checked => {
                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                let kind = if kind == CastKind::U64ToI64Checked {
                    TrapOperandKind::CastU64
                } else {
                    TrapOperandKind::CastI64
                };
                let v64 = self.value_as_u64(v, kind == TrapOperandKind::CastI64);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(neg, TrapCode::IntegerOverflow, kind, v64, z, span)?;
                v
            }
            CastKind::U32ToI32Checked => {
                let hi = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, v, i32::MAX as i64);
                let v64 = self.value_as_u64(v, false);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(hi, TrapCode::IntegerOverflow, TrapOperandKind::CastU64, v64, z, span)?;
                v
            }
            CastKind::I32ToU32Wrap | CastKind::U32ToI32Wrap => v,
            CastKind::I32ToF32 | CastKind::I64ToF32 => self.builder.ins().fcvt_from_sint(types::F32, v),
            CastKind::I32ToF64 => self.builder.ins().fcvt_from_sint(types::F64, v),
            CastKind::I64ToF64 => self.builder.ins().fcvt_from_sint(types::F64, v),
            CastKind::U32ToF32 | CastKind::U64ToF32 => self.builder.ins().fcvt_from_uint(types::F32, v),
            CastKind::U32ToF64 | CastKind::U64ToF64 => self.builder.ins().fcvt_from_uint(types::F64, v),
            CastKind::F32ToF64 => self.builder.ins().fpromote(types::F64, v),
            CastKind::F64ToF32 => self.builder.ins().fdemote(types::F32, v),
            CastKind::F32ToU32Checked | CastKind::F64ToU32Checked => {
                let (lo, hi, ckind) = if kind == CastKind::F32ToU32Checked {
                    (self.builder.ins().f32const(0.0f32), self.builder.ins().f32const(4294967296.0f32), TrapOperandKind::CastF32)
                } else {
                    (self.builder.ins().f64const(0.0f64), self.builder.ins().f64const(4294967296.0f64), TrapOperandKind::CastF64)
                };
                let nonnegative = self.builder.ins().fcmp(FloatCC::GreaterThanOrEqual, v, lo);
                let fits = self.builder.ins().fcmp(FloatCC::LessThan, v, hi);
                let in_range = self.builder.ins().band(nonnegative, fits);
                let bad = self.builder.ins().bxor_imm_s(in_range, 1);
                let v64 = self.value_as_u64(v, false);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(bad, TrapCode::IntegerOverflow, ckind, v64, z, span)?;
                self.builder.ins().fcvt_to_uint(types::I32, v)
            }
            CastKind::F32ToI32Checked => {
                let lo = self.builder.ins().f32const(-2147483648.0f32);
                let hi = self.builder.ins().f32const(2147483648.0f32);
                let ge_lo = self.builder.ins().fcmp(FloatCC::GreaterThanOrEqual, v, lo);
                let lt_hi = self.builder.ins().fcmp(FloatCC::LessThan, v, hi);
                let in_range = self.builder.ins().band(ge_lo, lt_hi);
                let bad = self.builder.ins().bxor_imm_s(in_range, 1);
                let v64 = self.value_as_u64(v, false);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(bad, TrapCode::IntegerOverflow, TrapOperandKind::CastF32, v64, z, span)?;
                self.builder.ins().fcvt_to_sint(types::I32, v)
            }
            CastKind::F64ToI64Checked => {
                let lo = self.builder.ins().f64const(-9223372036854775808.0f64);
                let hi = self.builder.ins().f64const(9223372036854775808.0f64);
                let ge_lo = self.builder.ins().fcmp(FloatCC::GreaterThanOrEqual, v, lo);
                let lt_hi = self.builder.ins().fcmp(FloatCC::LessThan, v, hi);
                let in_range = self.builder.ins().band(ge_lo, lt_hi);
                let bad = self.builder.ins().bxor_imm_s(in_range, 1);
                let v64 = self.value_as_u64(v, false);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(bad, TrapCode::IntegerOverflow, TrapOperandKind::CastF64, v64, z, span)?;
                self.builder.ins().fcvt_to_sint(types::I64, v)
            }
            CastKind::I64ToU64Wrap | CastKind::U64ToI64Wrap => v,
            CastKind::F32ToBits => self.builder.ins().bitcast(types::I32, MemFlagsData::new(), v),
            CastKind::F64ToBits => self.builder.ins().bitcast(types::I64, MemFlagsData::new(), v),
            CastKind::BitsToF32 => self.builder.ins().bitcast(types::F32, MemFlagsData::new(), v),
            CastKind::BitsToF64 => self.builder.ins().bitcast(types::F64, MemFlagsData::new(), v),
            CastKind::BoolToU32 => self.builder.ins().uextend(types::I32, v),
            CastKind::U32ToBool => self.builder.ins().icmp_imm_s(IntCC::NotEqual, v, 0),
        })
    }
    pub(crate) fn emit_vec_sq_len(&mut self, addr: ClValue, len: usize) -> ClValue {
        let mut acc = None;
        for i in 0..len {
            let a = self.builder.ins().load(types::F32, MemFlagsData::new(), addr, (i as i32) * 4);
            let sq = self.builder.ins().fmul(a, a);
            acc = Some(match acc {
                None => sq,
                Some(prev) => self.builder.ins().fadd(prev, sq),
            });
        }
        acc.unwrap_or_else(|| self.builder.ins().f32const(0.0))
    }
}
