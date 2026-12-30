//! Backend operation lowering generated directly from `slime_mir::ops::table_defs`.
//!
//! Adding a simple `BinOp`, `UnOp`, or `CastKind` in `slime-mir/src/ops/table_defs.rs`
//! automatically reaches Cranelift JIT with zero edits here.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{types, InstBuilder, MemFlagsData, Value as ClValue};
use slime_mir::{BinOp, CastKind, Span, TrapCode, TrapOperandKind, Type, UnOp};

use crate::lower::imports::Helper;
use crate::lower::{scalar_cl_ty, signed_min_max, FnLowerer};

impl<'a, 'f> FnLowerer<'a, 'f> {
    pub(crate) fn emit_canon_nan_op(&mut self, val: ClValue, ty: &Type) -> ClValue {
        let is_nan = self.builder.ins().fcmp(FloatCC::Unordered, val, val);
        let nan = if *ty == Type::F32 {
            let bits = self
                .builder
                .ins()
                .iconst(types::I32, i64::from(slime_math::CANON_NAN_F32_BITS));
            self.builder
                .ins()
                .bitcast(types::F32, MemFlagsData::new(), bits)
        } else {
            let bits = self
                .builder
                .ins()
                .iconst(types::I64, slime_math::CANON_NAN_F64_BITS as i64);
            self.builder
                .ins()
                .bitcast(types::F64, MemFlagsData::new(), bits)
        };
        self.builder.ins().select(is_nan, nan, val)
    }
}

macro_rules! cranelift_simple_binop {
    (
        wrap_int: [ $(($wv:ident, $wfn:ident, $wcl:ident, $wll:ident)),* $(,)? ],
        bitwise: [ $(($bv:ident, $bop:tt, $bcl:ident, $bll:ident)),* $(,)? ],
        bool_logic: [ $(($lv:ident, $lop:tt, $lcl:ident, $lll:ident)),* $(,)? ],
        checked_int: [ $(($cv:ident, $cfn:ident, $cs:ident, $cu:ident, $cll:literal, $ti32:ident, $ti64:ident, $tu32:ident, $tu64:ident)),* $(,)? ],
        sat_add_sub: [ $(($sv:ident, $sfn:ident, $ss:ident, $su:ident, $sll:literal, $sneg:expr)),* $(,)? ],
        float_arith: [ $(($fv:ident, $fop:tt, $fcl:ident, $fll:ident)),* $(,)? ],
        float_math: [ $(($mv:ident, $mname:literal, $m32:ident, $m64:ident, $mc32:ident, $mc64:ident)),* $(,)? ],
        ordered_cmp: [ $(($ov:ident, $oop:tt, $ofcc:path, $oscc:path, $oucc:path, $olf:literal, $ols:literal, $olu:literal)),* $(,)? ],
    ) => {
        impl<'a, 'f> FnLowerer<'a, 'f> {
            pub(crate) fn eval_simple_scalar_binop(
                &mut self,
                op: BinOp,
                ty: &Type,
                l: ClValue,
                r: ClValue,
                span: Span,
            ) -> Result<Option<(ClValue, Type)>, String> {
                let is_signed = ty.is_signed_int();
                let is_float = ty.is_float();
                let cl_ty = scalar_cl_ty(ty);
                let out = match op {
                    $(BinOp::$wv => (self.builder.ins().$wcl(l, r), ty.clone()),)*
                    $(BinOp::$bv => (self.builder.ins().$bcl(l, r), ty.clone()),)*
                    $(BinOp::$lv => (self.builder.ins().$lcl(l, r), ty.clone()),)*
                    $(
                        BinOp::$cv => {
                            let (res, ovf) = if is_signed {
                                self.builder.ins().$cs(l, r)
                            } else {
                                self.builder.ins().$cu(l, r)
                            };
                            let kind = match ty {
                                Type::I32 => TrapOperandKind::$ti32,
                                Type::I64 => TrapOperandKind::$ti64,
                                Type::U32 => TrapOperandKind::$tu32,
                                _ => TrapOperandKind::$tu64,
                            };
                            let l64 = self.value_as_u64(l, is_signed);
                            let r64 = self.value_as_u64(r, is_signed);
                            self.emit_trap_if_ops(ovf, TrapCode::IntegerOverflow, kind, l64, r64, span)?;
                            (res, ty.clone())
                        }
                    )*
                    $(
                        BinOp::$sv => {
                            if is_signed {
                                let (res, ovf) = self.builder.ins().$ss(l, r);
                                let (min_v, max_v) = signed_min_max(&mut self.builder, cl_ty);
                                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, l, 0);
                                let sat = self.builder.ins().select(neg, min_v, max_v);
                                (self.builder.ins().select(ovf, sat, res), ty.clone())
                            } else {
                                let (res, ovf) = self.builder.ins().$su(l, r);
                                let clamp = self.builder.ins().iconst(cl_ty, if $sneg { 0 } else { -1 });
                                (self.builder.ins().select(ovf, clamp, res), ty.clone())
                            }
                        }
                    )*
                    $(
                        BinOp::$fv => {
                            let res = self.builder.ins().$fcl(l, r);
                            (self.emit_canon_nan_op(res, ty), ty.clone())
                        }
                    )*
                    $(
                        BinOp::$mv => {
                            let fref = if *ty == Type::F32 { Helper::$mc32 } else { Helper::$mc64 };
                            let call = self.runtime_call(fref, &[l, r])?;
                            (self.builder.inst_results(call)[0], ty.clone())
                        }
                    )*
                    $(
                        BinOp::$ov => {
                            let b = if is_float {
                                self.builder.ins().fcmp($ofcc, l, r)
                            } else {
                                let cc = if is_signed { $oscc } else { $oucc };
                                self.builder.ins().icmp(cc, l, r)
                            };
                            (b, Type::Bool)
                        }
                    )*
                    _ => return Ok(None),
                };
                Ok(Some(out))
            }
        }
    };
}
slime_mir::for_each_simple_binop!(cranelift_simple_binop);

macro_rules! cranelift_simple_unop {
    (
        checked_neg: $cneg:ident,
        wrap_neg: $wneg:ident,
        fneg: $fneg:ident,
        not: $not:ident,
        bit_not: $bnot:ident,
        bit_count: [ $(($bcv:ident, $bcfn:ident, $bccl:ident, $bcll:literal, $bcextra:literal)),* $(,)? ],
        float_intr: [ $(($fiv:ident, $fifn:ident, $ficl:ident, $fill:literal, $ficanon:expr, $fism:expr)),* $(,)? ],
        float_math: [ $(($fmv:ident, $fmname:literal, $fm32:ident, $fm64:ident, $fmc32:ident, $fmc64:ident, $fmcanon:expr)),* $(,)? ],
    ) => {
        impl<'a, 'f> FnLowerer<'a, 'f> {
            pub(crate) fn eval_simple_scalar_unop(
                &mut self,
                op: UnOp,
                ty: &Type,
                v: ClValue,
                span: Span,
            ) -> Result<Option<ClValue>, String> {
                let out = match op {
                    UnOp::$cneg => {
                        let min_val = if *ty == Type::I32 { i32::MIN as i64 } else { i64::MIN };
                        let is_min = self.builder.ins().icmp_imm_s(IntCC::Equal, v, min_val);
                        let kind = if *ty == Type::I32 {
                            TrapOperandKind::NegOverflowI32
                        } else {
                            TrapOperandKind::NegOverflowI64
                        };
                        let v64 = self.value_as_u64(v, true);
                        let z = self.builder.ins().iconst(types::I64, 0);
                        self.emit_trap_if_ops(is_min, TrapCode::IntegerOverflow, kind, v64, z, span)?;
                        self.builder.ins().ineg(v)
                    }
                    UnOp::$wneg => self.builder.ins().ineg(v),
                    UnOp::$fneg => self.builder.ins().fneg(v),
                    UnOp::$not => self.builder.ins().bxor_imm_s(v, 1),
                    UnOp::$bnot => self.builder.ins().bnot(v),
                    $(UnOp::$bcv => self.builder.ins().$bccl(v),)*
                    $(
                        UnOp::$fiv => {
                            let res = self.builder.ins().$ficl(v);
                            if $ficanon { self.emit_canon_nan_op(res, ty) } else { res }
                        }
                    )*
                    $(
                        UnOp::$fmv => {
                            let fref = if *ty == Type::F32 { Helper::$fmc32 } else { Helper::$fmc64 };
                            let call = self.runtime_call(fref, &[v])?;
                            self.builder.inst_results(call)[0]
                        }
                    )*
                    _ => return Ok(None),
                };
                Ok(Some(out))
            }
        }
    };
}
slime_mir::for_each_simple_unop!(cranelift_simple_unop);

macro_rules! cranelift_simple_cast {
    (
        ext_trunc: [ $(($ev:ident, $esrc:ident, $esrct:ty, $edst:ident, $edstt:ty, $ekind:tt, $ecl:ident, $ellf:literal, $ellt:literal)),* $(,)? ],
        noop_wrap: [ $(($nv:ident, $nsrc:ident, $nsrct:ty, $ndst:ident, $ndstt:ty)),* $(,)? ],
        int_to_float: [ $(($iv:ident, $isrc:ident, $isrct:ty, $idst:ident, $idstt:ty, $icl:ident, $illf:literal, $illt:literal)),* $(,)? ],
        float_to_float: [ $(($fv:ident, $fsrc:ident, $fsrct:ty, $fdst:ident, $fdstt:ty, $fcl:ident, $fllf:literal, $fllt:literal)),* $(,)? ],
        bitcast: [ $(($bv:ident, $bsrc:ident, $bsrct:ty, $bdst:ident, $bdstt:ty, $bkind:tt, $bclty:ident, $bllf:literal, $bllt:literal)),* $(,)? ],
        bool_u32: { to_u32: $btu:ident, to_bool: $utb:ident, },
        checked_int: {
            i64_to_i32: $c64_32:ident,
            u64_to_u32: $cu64_32:ident,
            i32_to_u32: $ci32_u32:ident,
            u32_to_i32: $cu32_i32:ident,
            i64_to_u64: $ci64_u64:ident,
            u64_to_i64: $cu64_i64:ident,
        },
    ) => {
        impl<'a, 'f> FnLowerer<'a, 'f> {
            pub(crate) fn eval_simple_cast(
                &mut self,
                kind: CastKind,
                v: ClValue,
                span: Span,
            ) -> Result<Option<ClValue>, String> {
                let out = match kind {
                    $(CastKind::$ev => self.builder.ins().$ecl(scalar_cl_ty(&Type::$edst), v),)*
                    $(CastKind::$nv => v,)*
                    $(CastKind::$iv => self.builder.ins().$icl(types::$idst, v),)*
                    $(CastKind::$fv => self.builder.ins().$fcl(types::$fdst, v),)*
                    $(CastKind::$bv => self.builder.ins().bitcast(types::$bclty, MemFlagsData::new(), v),)*
                    CastKind::$btu => self.builder.ins().uextend(types::I32, v),
                    CastKind::$utb => self.builder.ins().icmp_imm_s(IntCC::NotEqual, v, 0),
                    CastKind::$c64_32 => {
                        let too_lo = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, i32::MIN as i64);
                        let too_hi = self.builder.ins().icmp_imm_s(IntCC::SignedGreaterThan, v, i32::MAX as i64);
                        let bad = self.builder.ins().bor(too_lo, too_hi);
                        let z = self.builder.ins().iconst(types::I64, 0);
                        self.emit_trap_if_ops(bad, TrapCode::IntegerOverflow, TrapOperandKind::CastI64, v, z, span)?;
                        self.builder.ins().ireduce(types::I32, v)
                    }
                    CastKind::$cu64_32 => {
                        let too_hi = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, v, u32::MAX as i64);
                        let z = self.builder.ins().iconst(types::I64, 0);
                        self.emit_trap_if_ops(too_hi, TrapCode::IntegerOverflow, TrapOperandKind::CastU64, v, z, span)?;
                        self.builder.ins().ireduce(types::I32, v)
                    }
                    CastKind::$ci32_u32 | CastKind::$ci64_u64 | CastKind::$cu64_i64 => {
                        let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                        let tkind = if kind == CastKind::$cu64_i64 {
                            TrapOperandKind::CastU64
                        } else {
                            TrapOperandKind::CastI64
                        };
                        let v64 = self.value_as_u64(v, tkind == TrapOperandKind::CastI64);
                        let z = self.builder.ins().iconst(types::I64, 0);
                        self.emit_trap_if_ops(neg, TrapCode::IntegerOverflow, tkind, v64, z, span)?;
                        v
                    }
                    CastKind::$cu32_i32 => {
                        let hi = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, v, i32::MAX as i64);
                        let v64 = self.value_as_u64(v, false);
                        let z = self.builder.ins().iconst(types::I64, 0);
                        self.emit_trap_if_ops(hi, TrapCode::IntegerOverflow, TrapOperandKind::CastU64, v64, z, span)?;
                        v
                    }
                    _ => return Ok(None),
                };
                Ok(Some(out))
            }
        }
    };
}
slime_mir::for_each_simple_cast!(cranelift_simple_cast);
