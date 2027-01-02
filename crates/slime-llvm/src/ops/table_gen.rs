//! LLVM Native + Wasm32 simple-op lowering generated directly from `slime_mir::ops::table_defs`.
//!
//! Adding a simple `BinOp`, `UnOp`, or `CastKind` in `slime-mir/src/ops/table_defs.rs`
//! automatically reaches both native LLVM and freestanding Wasm32 with zero edits here.

use super::super::*;

macro_rules! llvm_simple_binop {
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
        impl<'a> FnEmitter<'a> {
            pub(crate) fn emit_simple_binop(
                &mut self,
                op: BinOp,
                lt: &Type,
                l: &str,
                r: &str,
            ) -> Option<String> {
                let lty = llvm_type(self.m, lt);
                let signed = lt.is_signed_int();
                let out = self.next_tmp();
                let res = match op {
                    $(
                        BinOp::$wv => {
                            let _ = writeln!(self.out, "  {out} = {} {lty} {l}, {r}", stringify!($wll));
                            out
                        }
                    )*
                    $(
                        BinOp::$bv => {
                            let _ = writeln!(self.out, "  {out} = {} {lty} {l}, {r}", stringify!($bll));
                            out
                        }
                    )*
                    $(
                        BinOp::$lv => {
                            let _ = writeln!(self.out, "  {out} = {} i1 {l}, {r}", stringify!($lll));
                            out
                        }
                    )*
                    $(
                        BinOp::$cv => {
                            let intr = format!("llvm.{}{}.with.overflow.{lty}", if signed { "s" } else { "u" }, $cll);
                            let kind = match (signed, lty.as_str()) {
                                (true, "i32") => TrapOperandKind::$ti32,
                                (true, _) => TrapOperandKind::$ti64,
                                (false, "i32") => TrapOperandKind::$tu32,
                                (false, _) => TrapOperandKind::$tu64,
                            };
                            self.emit_ovf_binop(&intr, &lty, l, r, kind, signed)
                        }
                    )*
                    $(
                        BinOp::$sv => {
                            let intr = format!("llvm.{}{}.sat.{lty}", if signed { "s" } else { "u" }, $sll);
                            let _ = writeln!(self.out, "  {out} = call {lty} @{intr}({lty} {l}, {lty} {r})");
                            out
                        }
                    )*
                    $(
                        BinOp::$fv => {
                            let ff = self.fp_flags();
                            let _ = writeln!(self.out, "  {out} = {}{ff} {lty} {l}, {r}", stringify!($fll));
                            if self.f.is_fast_math || self.tbaa.defer_canon_nan() {
                                out
                            } else {
                                self.emit_canon_nan_arith(&lty, *lt == Type::F32, &out)
                            }
                        }
                    )*
                    $(
                        BinOp::$mv => {
                            let ff = self.fp_flags();
                            let symbol = math_symbol(self.opts.target, $mname, *lt == Type::F32);
                            let _ = writeln!(self.out, "  {out} = call{ff} {lty} @{symbol}({lty} {l}, {lty} {r})");
                            out
                        }
                    )*
                    $(
                        BinOp::$ov => {
                            if lt.is_float() {
                                let _ = writeln!(self.out, "  {out} = fcmp {} {lty} {l}, {r}", $olf);
                            } else {
                                let p = if signed { $ols } else { $olu };
                                let _ = writeln!(self.out, "  {out} = icmp {p} {lty} {l}, {r}");
                            }
                            out
                        }
                    )*
                    _ => return None,
                };
                Some(res)
            }
        }
    };
}
slime_mir::for_each_simple_binop!(llvm_simple_binop);

macro_rules! llvm_simple_unop {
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
        impl<'a> FnEmitter<'a> {
            pub(crate) fn emit_simple_unop(&mut self, op: UnOp, t: &Type, v: &str) -> Option<String> {
                let lty = llvm_type(self.m, t);
                let out = self.next_tmp();
                let res = match op {
                    UnOp::$cneg => {
                        let min_v = if *t == Type::I32 { "-2147483648" } else { "-9223372036854775808" };
                        let is_min = self.next_tmp();
                        let bad = self.next_lbl("neg_ovf");
                        let ok = self.next_lbl("neg_ok");
                        let _ = writeln!(self.out, "  {is_min} = icmp eq {lty} {v}, {min_v}");
                        let _ = writeln!(self.out, "  br i1 {is_min}, label %{bad}, label %{ok}{}", self.tbaa.cold_trap_true());
                        let _ = writeln!(self.out, "{bad}:");
                        if self.opts.trap_mode == TrapMode::TrapSite {
                            let kind = if *t == Type::I32 {
                                TrapOperandKind::NegOverflowI32
                            } else {
                                TrapOperandKind::NegOverflowI64
                            };
                            let v0 = self.as_i64_operand(v, &lty, true);
                            self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, "0", "", "");
                        } else {
                            self.emit_trap(TrapCode::IntegerOverflow);
                        }
                        let _ = writeln!(self.out, "{ok}:");
                        let _ = writeln!(self.out, "  {out} = sub {lty} 0, {v}");
                        out
                    }
                    UnOp::$wneg => {
                        let _ = writeln!(self.out, "  {out} = sub {lty} 0, {v}");
                        out
                    }
                    UnOp::$fneg => {
                        let _ = writeln!(self.out, "  {out} = fneg{} {lty} {v}", self.fp_flags());
                        out
                    }
                    UnOp::$not => {
                        let _ = writeln!(self.out, "  {out} = xor i1 {v}, true");
                        out
                    }
                    UnOp::$bnot => {
                        let _ = writeln!(self.out, "  {out} = xor {lty} {v}, -1");
                        out
                    }
                    $(
                        UnOp::$bcv => {
                            let _ = writeln!(self.out, "  {out} = call {lty} @llvm.{}.{lty}({lty} {v}{})", $bcll, $bcextra);
                            out
                        }
                    )*
                    $(
                        UnOp::$fiv => {
                            let width = if *t == Type::F32 { "f32" } else { "f64" };
                            let _ = writeln!(self.out, "  {out} = call {lty} @llvm.{}.{width}({lty} {v})", $fill);
                            if ($fism || ($ficanon && !self.f.is_fast_math))
                                && !self.tbaa.defer_canon_nan()
                            {
                                if op == UnOp::FSqrt {
                                    self.emit_canon_nan_bits(&lty, *t == Type::F32, &out)
                                } else {
                                    self.emit_canon_nan_arith(&lty, *t == Type::F32, &out)
                                }
                            } else {
                                out
                            }
                        }
                    )*
                    $(
                        UnOp::$fmv => {
                            let symbol = math_symbol(self.opts.target, $fmname, *t == Type::F32);
                            let _ = writeln!(self.out, "  {out} = call {lty} @{symbol}({lty} {v})");
                            if $fmcanon {
                                self.emit_canon_nan_arith(&lty, *t == Type::F32, &out)
                            } else {
                                out
                            }
                        }
                    )*
                    _ => return None,
                };
                Some(res)
            }
        }
    };
}
slime_mir::for_each_simple_unop!(llvm_simple_unop);

macro_rules! llvm_simple_cast {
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
        impl<'a> FnEmitter<'a> {
            pub(crate) fn emit_simple_cast(&mut self, kind: CastKind, v: &str) -> Option<String> {
                let out = self.next_tmp();
                let res = match kind {
                    $(
                        CastKind::$ev => {
                            let _ = writeln!(self.out, "  {out} = {} {v} to {}", $ellf, $ellt);
                            out
                        }
                    )*
                    $(CastKind::$nv => v.to_string(),)*
                    $(
                        CastKind::$iv => {
                            let _ = writeln!(self.out, "  {out} = {} {v} to {}", $illf, $illt);
                            self.canonical_float_regs.insert(out.clone());
                            out
                        }
                    )*
                    $(
                        CastKind::$fv => {
                            let _ = writeln!(self.out, "  {out} = {} {v} to {}", $fllf, $fllt);
                            out
                        }
                    )*
                    $(
                        CastKind::$bv => {
                            let _ = writeln!(self.out, "  {out} = bitcast {} {v} to {}", $bllf, $bllt);
                            out
                        }
                    )*
                    CastKind::$btu => {
                        let _ = writeln!(self.out, "  {out} = zext i1 {v} to i32");
                        out
                    }
                    CastKind::$utb => {
                        let _ = writeln!(self.out, "  {out} = icmp ne i32 {v}, 0");
                        out
                    }
                    CastKind::$c64_32 => {
                        let lo = self.next_tmp();
                        let hi = self.next_tmp();
                        let bad = self.next_tmp();
                        let bl = self.next_lbl("cast_bad");
                        let ok = self.next_lbl("cast_ok");
                        let _ = writeln!(self.out, "  {lo} = icmp slt i64 {v}, -2147483648");
                        let _ = writeln!(self.out, "  {hi} = icmp sgt i64 {v}, 2147483647");
                        let _ = writeln!(self.out, "  {bad} = or i1 {lo}, {hi}");
                        let _ = writeln!(self.out, "  br i1 {bad}, label %{bl}, label %{ok}{}", self.tbaa.cold_trap_true());
                        let _ = writeln!(self.out, "{bl}:");
                        if self.opts.trap_mode == TrapMode::TrapSite {
                            self.emit_trap_ops(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, v, "0", "", "");
                        } else {
                            self.emit_trap(TrapCode::IntegerOverflow);
                        }
                        let _ = writeln!(self.out, "{ok}:");
                        let _ = writeln!(self.out, "  {out} = trunc i64 {v} to i32");
                        out
                    }
                    CastKind::$cu64_32 => {
                        let bad = self.next_tmp();
                        let bl = self.next_lbl("cast_bad");
                        let ok = self.next_lbl("cast_ok");
                        let _ = writeln!(self.out, "  {bad} = icmp ugt i64 {v}, 4294967295");
                        let _ = writeln!(self.out, "  br i1 {bad}, label %{bl}, label %{ok}{}", self.tbaa.cold_trap_true());
                        let _ = writeln!(self.out, "{bl}:");
                        if self.opts.trap_mode == TrapMode::TrapSite {
                            self.emit_trap_ops(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, v, "0", "", "");
                        } else {
                            self.emit_trap(TrapCode::IntegerOverflow);
                        }
                        let _ = writeln!(self.out, "{ok}:");
                        let _ = writeln!(self.out, "  {out} = trunc i64 {v} to i32");
                        out
                    }
                    CastKind::$ci32_u32 | CastKind::$cu32_i32 | CastKind::$ci64_u64 | CastKind::$cu64_i64 => {
                        let bits = if matches!(kind, CastKind::$ci64_u64 | CastKind::$cu64_i64) { 64 } else { 32 };
                        let bad = self.next_tmp();
                        let bl = self.next_lbl("cast_bad");
                        let ok = self.next_lbl("cast_ok");
                        let _ = writeln!(self.out, "  {bad} = icmp slt i{bits} {v}, 0");
                        let _ = writeln!(self.out, "  br i1 {bad}, label %{bl}, label %{ok}{}", self.tbaa.cold_trap_true());
                        let _ = writeln!(self.out, "{bl}:");
                        if self.opts.trap_mode == TrapMode::TrapSite {
                            let (op_kind, lty, signed) = match kind {
                                CastKind::$ci32_u32 => (TrapOperandKind::CastI64, "i32", true),
                                CastKind::$ci64_u64 => (TrapOperandKind::CastI64, "i64", true),
                                CastKind::$cu32_i32 => (TrapOperandKind::CastU64, "i32", false),
                                _ => (TrapOperandKind::CastU64, "i64", false),
                            };
                            let v0 = self.as_i64_operand(v, lty, signed);
                            self.emit_trap_ops(TrapCode::IntegerOverflow, op_kind, &v0, "0", "", "");
                        } else {
                            self.emit_trap(TrapCode::IntegerOverflow);
                        }
                        let _ = writeln!(self.out, "{ok}:");
                        v.to_string()
                    }
                    _ => return None,
                };
                Some(res)
            }
        }
    };
}
slime_mir::for_each_simple_cast!(llvm_simple_cast);
