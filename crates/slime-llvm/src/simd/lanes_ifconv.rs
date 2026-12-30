//! `@lanes` CFG mask-driven if-conversion compiler for fixed-width SIMD ISAs
//! (SSE2, AVX2, AVX-512F, NEON, Wasm SIMD128, and scalar fallback).
//!
//! Lowers any pure acyclic `slime_mir::Function` — including `if`/`else`,
//! nested `else if`, diamond merges, `SwitchInt`, early `return`, `let`
//! temporaries, comparisons, IEEE-754 `fmin`/`fmax`/`sqrt`/`floor`/`ceil`,
//! and checked integer ops/div/rem/shifts — into a predicated vector kernel
//! with:
//! - exact masked trap suppression (inactive lanes in untaken branches NEVER trap),
//! - cold scalar replay in ascending lane order when an active lane traps,
//! - strict safe scalar tail handling for `count % lanes != 0`, and
//! - zero-partial-write pointer/null/alignment/alias guards matching `native_cpu`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use slime_mir::{
    BinOp, BlockId, CastKind, Function, Operand, Rvalue, Statement, Terminator, TrapCode, UnOp,
};

pub use super::lanes_plan::{
    plan_lanes_func, EmittedLanesVariant, LaneLocalTy, LanesOptions, LanesPlan,
};
use super::lanes_plan::{emit_lanes_guard, fmt_const_scalar, operand_local_ty, ptr_param_list};
use super::vec_elem::{fmt_splat, fmt_vec_or_scalar, SimdIsa, VecElemTy};
use super::vector_ops::{emit_exact_fminmax, emit_vec_binop, VecBinOp};

struct PredBuilder<'a> {
    out: String,
    decls: &'a mut BTreeSet<String>,
    plan: &'a LanesPlan,
    lanes: u32,
    strict_nan: bool,
    prefix: &'static str,
    tmp: usize,
    trap_mask: Option<String>,
    trap_code_masks: Vec<(TrapCode, String)>,
}

impl<'a> PredBuilder<'a> {
    fn fresh(&mut self, pfx: &str) -> String {
        let id = self.tmp;
        self.tmp += 1;
        format!("%{}{pfx}_{id}", self.prefix)
    }

    fn merge_edge(
        &mut self,
        edge_mask: &mut BTreeMap<(BlockId, BlockId), String>,
        edge_state: &mut BTreeMap<(BlockId, BlockId), Vec<Option<String>>>,
        from: BlockId,
        to: BlockId,
        mask: String,
        state: Vec<Option<String>>,
    ) {
        let key = (from, to);
        let Some(prev_mask) = edge_mask.remove(&key) else {
            edge_mask.insert(key, mask);
            edge_state.insert(key, state);
            return;
        };
        let bty = self.mask_ty();
        let prev_state = edge_state.remove(&key).expect("prev edge state");
        let merged_mask = self.fresh("em");
        let _ = writeln!(self.out, "  {merged_mask} = or {bty} {prev_mask}, {mask}");
        let mut merged_state = Vec::with_capacity(state.len());
        for (li, (p_opt, n_opt)) in prev_state.into_iter().zip(state).enumerate() {
            let val = match (p_opt, n_opt) {
                (None, v) | (v, None) => v,
                (Some(p), Some(n)) if p == n => Some(p),
                (Some(p), Some(n)) => {
                    let lty = self.plan.local_tys[li].llvm_ty(self.lanes);
                    let sel = self.fresh("es");
                    let _ = writeln!(
                        self.out,
                        "  {sel} = select {bty} {mask}, {lty} {n}, {lty} {p}"
                    );
                    Some(sel)
                }
            };
            merged_state.push(val);
        }
        edge_mask.insert(key, merged_mask);
        edge_state.insert(key, merged_state);
    }

    fn mask_ty(&self) -> String {
        fmt_vec_or_scalar("i1", self.lanes)
    }

    fn record_trap(&mut self, active_mask: &str, raw_cond: &str, code: TrapCode) {
        let bty = self.mask_ty();
        let masked = self.fresh("tm");
        let _ = writeln!(self.out, "  {masked} = and {bty} {active_mask}, {raw_cond}");
        self.trap_mask = Some(match self.trap_mask.take() {
            None => masked.clone(),
            Some(prev) => {
                let merged = self.fresh("ta");
                let _ = writeln!(self.out, "  {merged} = or {bty} {prev}, {masked}");
                merged
            }
        });
        if self.lanes == 1 {
            self.trap_code_masks.push((code, masked));
        }
    }

    fn maybe_canon_nan(&mut self, elem: VecElemTy, val: String) -> String {
        if !self.strict_nan || !elem.is_float() {
            return val;
        }
        self.emit_canon_nan(elem, val)
    }

    fn emit_canon_nan(&mut self, elem: VecElemTy, val: String) -> String {
        let ty = fmt_vec_or_scalar(elem.llvm_ty(), self.lanes);
        let ity = fmt_vec_or_scalar(elem.llvm_int_ty(), self.lanes);
        let bty = self.mask_ty();
        let qnan = fmt_splat(elem.llvm_int_ty(), elem.canonical_qnan_bits(), self.lanes);
        let is_nan = self.fresh("isnan");
        let qf = self.fresh("qnan");
        let res = self.fresh("cnan");
        let _ = writeln!(self.out, "  {is_nan} = fcmp uno {ty} {val}, {val}");
        let _ = writeln!(self.out, "  {qf} = bitcast {ity} {qnan} to {ty}");
        let _ = writeln!(
            self.out,
            "  {res} = select {bty} {is_nan}, {ty} {qf}, {ty} {val}"
        );
        res
    }

    fn read_op(&self, op: &Operand, state: &[Option<String>]) -> Result<(String, LaneLocalTy), String> {
        match op {
            Operand::Copy(p) | Operand::Move(p) if p.projections.is_empty() => {
                let li = p.local.index();
                let ty = self.plan.local_tys[li];
                let val = state[li].clone().unwrap_or_else(|| {
                    fmt_splat(ty.llvm_scalar_ty(), ty.zero_scalar(), self.lanes)
                });
                Ok((val, ty))
            }
            Operand::Const(c) => {
                let ty = operand_local_ty(self.plan, op)?;
                let lit = fmt_const_scalar(ty, c)?;
                Ok((fmt_splat(ty.llvm_scalar_ty(), &lit, self.lanes), ty))
            }
            other => Err(format!("unsupported operand {other:?}")),
        }
    }

    fn emit_unary(&mut self, op: UnOp, ty: LaneLocalTy, v: &str, mask: &str) -> Result<String, String> {
        let l = self.lanes;
        let sty = ty.llvm_ty(l);
        let bty = self.mask_ty();
        match (op, ty) {
            (UnOp::Not, LaneLocalTy::Bool) => {
                let ones = fmt_splat("i1", "true", l);
                let out = self.fresh("not");
                let _ = writeln!(self.out, "  {out} = xor {bty} {v}, {ones}");
                Ok(out)
            }
            (UnOp::FNeg, LaneLocalTy::Val(elem)) if elem.is_float() => {
                let out = self.fresh("fneg");
                let _ = writeln!(self.out, "  {out} = fneg {sty} {v}");
                Ok(out)
            }
            (UnOp::FAbs, LaneLocalTy::Val(elem)) if elem.is_float() => {
                let ity = fmt_vec_or_scalar(elem.llvm_int_ty(), l);
                let amask = fmt_splat(elem.llvm_int_ty(), elem.fabs_mask(), l);
                let bi = self.fresh("abi");
                let masked = self.fresh("abm");
                let out = self.fresh("fabs");
                let _ = writeln!(self.out, "  {bi} = bitcast {sty} {v} to {ity}");
                let _ = writeln!(self.out, "  {masked} = and {ity} {bi}, {amask}");
                let _ = writeln!(self.out, "  {out} = bitcast {ity} {masked} to {sty}");
                Ok(out)
            }
            (UnOp::FSqrt | UnOp::FFloor | UnOp::FCeil, LaneLocalTy::Val(elem)) if elem.is_float() => {
                let stem = match op {
                    UnOp::FSqrt => "sqrt",
                    UnOp::FFloor => "floor",
                    UnOp::FCeil => "ceil",
                    _ => unreachable!(),
                };
                let intr = if l == 1 {
                    format!("llvm.{stem}.{}", elem.llvm_vec_suffix())
                } else {
                    format!("llvm.{stem}.v{l}{}", elem.llvm_vec_suffix())
                };
                self.decls.insert(format!("declare {sty} @{intr}({sty})"));
                let out = self.fresh(stem);
                let _ = writeln!(self.out, "  {out} = call {sty} @{intr}({sty} {v})");
                Ok(self.maybe_canon_nan(elem, out))
            }
            (UnOp::WrapNeg, LaneLocalTy::Val(elem)) if elem.is_int() => {
                let zero = fmt_splat(elem.llvm_ty(), "0", l);
                let out = self.fresh("wneg");
                let _ = writeln!(self.out, "  {out} = sub {sty} {zero}, {v}");
                Ok(out)
            }
            (UnOp::CheckedNeg, LaneLocalTy::Val(elem)) if elem.is_signed() => {
                let zero = fmt_splat(elem.llvm_ty(), "0", l);
                let intr = if l == 1 {
                    format!("llvm.ssub.with.overflow.{}", elem.llvm_vec_suffix())
                } else {
                    format!("llvm.ssub.with.overflow.v{l}{}", elem.llvm_vec_suffix())
                };
                self.decls
                    .insert(format!("declare {{ {sty}, {bty} }} @{intr}({sty}, {sty})"));
                let pair = self.fresh("cnegp");
                let out = self.fresh("cneg");
                let ovf = self.fresh("cnego");
                let _ = writeln!(
                    self.out,
                    "  {pair} = call {{ {sty}, {bty} }} @{intr}({sty} {zero}, {sty} {v})"
                );
                let _ = writeln!(self.out, "  {out} = extractvalue {{ {sty}, {bty} }} {pair}, 0");
                let _ = writeln!(self.out, "  {ovf} = extractvalue {{ {sty}, {bty} }} {pair}, 1");
                self.record_trap(mask, &ovf, TrapCode::IntegerOverflow);
                Ok(out)
            }
            (UnOp::BitNot, LaneLocalTy::Val(elem)) if elem.is_int() => {
                let ones = fmt_splat(elem.llvm_ty(), "-1", l);
                let out = self.fresh("bnot");
                let _ = writeln!(self.out, "  {out} = xor {sty} {v}, {ones}");
                Ok(out)
            }
            (UnOp::CountOnes | UnOp::LeadingZeros | UnOp::TrailingZeros, LaneLocalTy::Val(elem))
                if elem.is_int() =>
            {
                let (stem, extra_sig, extra_arg) = match op {
                    UnOp::CountOnes => ("ctpop", "", ""),
                    UnOp::LeadingZeros => ("ctlz", ", i1 immarg", ", i1 false"),
                    UnOp::TrailingZeros => ("cttz", ", i1 immarg", ", i1 false"),
                    _ => unreachable!(),
                };
                let intr = if l == 1 {
                    format!("llvm.{stem}.{}", elem.llvm_vec_suffix())
                } else {
                    format!("llvm.{stem}.v{l}{}", elem.llvm_vec_suffix())
                };
                self.decls.insert(format!("declare {sty} @{intr}({sty}{extra_sig})"));
                let out = self.fresh(stem);
                let _ = writeln!(self.out, "  {out} = call {sty} @{intr}({sty} {v}{extra_arg})");
                Ok(out)
            }
            _ => Err(format!("unsupported unary op {op:?} on {ty:?}")),
        }
    }

    fn emit_binary(
        &mut self,
        op: BinOp,
        lty: LaneLocalTy,
        l_val: &str,
        r_val: &str,
        mask: &str,
    ) -> Result<String, String> {
        let lanes = self.lanes;
        let bty = self.mask_ty();
        match (op, lty) {
            (BinOp::And, LaneLocalTy::Bool) => {
                let out = self.fresh("and");
                let _ = writeln!(self.out, "  {out} = and {bty} {l_val}, {r_val}");
                Ok(out)
            }
            (BinOp::Or, LaneLocalTy::Bool) => {
                let out = self.fresh("or");
                let _ = writeln!(self.out, "  {out} = or {bty} {l_val}, {r_val}");
                Ok(out)
            }
            (BinOp::Eq | BinOp::Ne, LaneLocalTy::Bool) => {
                let p = if op == BinOp::Eq { "eq" } else { "ne" };
                let out = self.fresh("bcmp");
                let _ = writeln!(self.out, "  {out} = icmp {p} {bty} {l_val}, {r_val}");
                Ok(out)
            }
            (BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, LaneLocalTy::Val(elem)) => {
                let ty = fmt_vec_or_scalar(elem.llvm_ty(), lanes);
                let out = self.fresh("cmp");
                if elem.is_float() {
                    let pred = match op {
                        BinOp::Eq => "oeq",
                        BinOp::Ne => "une",
                        BinOp::Lt => "olt",
                        BinOp::Le => "ole",
                        BinOp::Gt => "ogt",
                        BinOp::Ge => "oge",
                        _ => unreachable!(),
                    };
                    let _ = writeln!(self.out, "  {out} = fcmp {pred} {ty} {l_val}, {r_val}");
                } else {
                    let pred = match (op, elem.is_signed()) {
                        (BinOp::Eq, _) => "eq",
                        (BinOp::Ne, _) => "ne",
                        (BinOp::Lt, true) => "slt",
                        (BinOp::Lt, false) => "ult",
                        (BinOp::Le, true) => "sle",
                        (BinOp::Le, false) => "ule",
                        (BinOp::Gt, true) => "sgt",
                        (BinOp::Gt, false) => "ugt",
                        (BinOp::Ge, true) => "sge",
                        (BinOp::Ge, false) => "uge",
                        _ => unreachable!(),
                    };
                    let _ = writeln!(self.out, "  {out} = icmp {pred} {ty} {l_val}, {r_val}");
                }
                Ok(out)
            }
            (BinOp::SatAdd | BinOp::SatSub, LaneLocalTy::Val(elem)) if elem.is_int() => {
                let ty = fmt_vec_or_scalar(elem.llvm_ty(), lanes);
                let sign = if elem.is_signed() { "s" } else { "u" };
                let stem = if op == BinOp::SatAdd { "add" } else { "sub" };
                let intr = if lanes == 1 {
                    format!("llvm.{sign}{stem}.sat.{}", elem.llvm_vec_suffix())
                } else {
                    format!("llvm.{sign}{stem}.sat.v{lanes}{}", elem.llvm_vec_suffix())
                };
                self.decls.insert(format!("declare {ty} @{intr}({ty}, {ty})"));
                let out = self.fresh("sat");
                let _ = writeln!(self.out, "  {out} = call {ty} @{intr}({ty} {l_val}, {ty} {r_val})");
                Ok(out)
            }
            (_, LaneLocalTy::Val(elem)) => {
                let vop = match op {
                    BinOp::FAdd | BinOp::WrapAdd => VecBinOp::Add,
                    BinOp::FSub | BinOp::WrapSub => VecBinOp::Sub,
                    BinOp::FMul | BinOp::WrapMul => VecBinOp::Mul,
                    BinOp::FDiv => VecBinOp::Div,
                    BinOp::CheckedAdd => VecBinOp::CheckedAdd,
                    BinOp::CheckedSub => VecBinOp::CheckedSub,
                    BinOp::CheckedMul => VecBinOp::CheckedMul,
                    BinOp::CheckedDiv => VecBinOp::CheckedDiv,
                    BinOp::CheckedRem => VecBinOp::CheckedRem,
                    BinOp::FMin => VecBinOp::Min,
                    BinOp::FMax => VecBinOp::Max,
                    BinOp::BitAnd => VecBinOp::BitAnd,
                    BinOp::BitOr => VecBinOp::BitOr,
                    BinOp::BitXor => VecBinOp::BitXor,
                    BinOp::Shl => VecBinOp::Shl,
                    BinOp::Shr => VecBinOp::Shr,
                    other => return Err(format!("unsupported `@lanes` binop {other:?}")),
                };
                if matches!(vop, VecBinOp::Min | VecBinOp::Max) && elem.is_float() {
                    let pfx = self.fresh("fmm");
                    let pfx_name = pfx.trim_start_matches('%');
                    return Ok(emit_exact_fminmax(
                        &mut self.out,
                        vop == VecBinOp::Min,
                        elem,
                        lanes,
                        l_val,
                        r_val,
                        pfx_name,
                    ));
                }
                let pfx = self.fresh("op");
                let pfx_name = pfx.trim_start_matches('%').to_owned();
                let (res, ovf, dz) = emit_vec_binop(
                    &mut self.out,
                    vop,
                    elem,
                    lanes,
                    l_val,
                    r_val,
                    &pfx_name,
                    self.decls,
                )?;
                if let Some(o) = ovf {
                    self.record_trap(mask, &o, TrapCode::IntegerOverflow);
                }
                if let Some(d) = dz {
                    self.record_trap(mask, &d, TrapCode::DivideByZero);
                }
                if elem.is_float()
                    && matches!(vop, VecBinOp::Add | VecBinOp::Sub | VecBinOp::Mul | VecBinOp::Div)
                {
                    Ok(self.maybe_canon_nan(elem, res))
                } else {
                    Ok(res)
                }
            }
            _ => Err(format!("unsupported `@lanes` binop {op:?} on {lty:?}")),
        }
    }

    fn emit_cast(
        &mut self,
        kind: CastKind,
        src_ty: LaneLocalTy,
        dst_ty: LaneLocalTy,
        val: &str,
        mask: &str,
    ) -> Result<String, String> {
        let l = self.lanes;
        let sty = src_ty.llvm_ty(l);
        let dty = dst_ty.llvm_ty(l);
        let bty = self.mask_ty();
        match kind {
            CastKind::I32ToU32Wrap
            | CastKind::U32ToI32Wrap
            | CastKind::I64ToU64Wrap
            | CastKind::U64ToI64Wrap => Ok(val.to_owned()),
            CastKind::I32ToI64 => {
                let out = self.fresh("sext");
                let _ = writeln!(self.out, "  {out} = sext {sty} {val} to {dty}");
                Ok(out)
            }
            CastKind::U32ToU64 | CastKind::U32ToI64 | CastKind::BoolToU32 => {
                let out = self.fresh("zext");
                let _ = writeln!(self.out, "  {out} = zext {sty} {val} to {dty}");
                Ok(out)
            }
            CastKind::I64ToI32Trunc => {
                let out = self.fresh("trunc");
                let _ = writeln!(self.out, "  {out} = trunc {sty} {val} to {dty}");
                Ok(out)
            }
            CastKind::U32ToBool => {
                let z = fmt_splat("i32", "0", l);
                let out = self.fresh("u2b");
                let _ = writeln!(self.out, "  {out} = icmp ne {sty} {val}, {z}");
                Ok(out)
            }
            CastKind::I32ToF32 | CastKind::I32ToF64 | CastKind::I64ToF32 | CastKind::I64ToF64 => {
                let out = self.fresh("sitofp");
                let _ = writeln!(self.out, "  {out} = sitofp {sty} {val} to {dty}");
                Ok(out)
            }
            CastKind::U32ToF32 | CastKind::U32ToF64 | CastKind::U64ToF32 | CastKind::U64ToF64 => {
                let out = self.fresh("uitofp");
                let _ = writeln!(self.out, "  {out} = uitofp {sty} {val} to {dty}");
                Ok(out)
            }
            CastKind::F32ToF64 => {
                let out = self.fresh("fpext");
                let _ = writeln!(self.out, "  {out} = fpext {sty} {val} to {dty}");
                Ok(out)
            }
            CastKind::F64ToF32 => {
                let out = self.fresh("fptrunc");
                let _ = writeln!(self.out, "  {out} = fptrunc {sty} {val} to {dty}");
                Ok(out)
            }
            CastKind::F32ToBits | CastKind::F64ToBits | CastKind::BitsToF32 | CastKind::BitsToF64 => {
                let out = self.fresh("bc");
                let _ = writeln!(self.out, "  {out} = bitcast {sty} {val} to {dty}");
                Ok(out)
            }
            CastKind::I32ToU32Checked | CastKind::I64ToU64Checked => {
                let z = fmt_splat(src_ty.llvm_scalar_ty(), "0", l);
                let bad = self.fresh("cneg");
                let _ = writeln!(self.out, "  {bad} = icmp slt {sty} {val}, {z}");
                self.record_trap(mask, &bad, TrapCode::IntegerOverflow);
                Ok(val.to_owned())
            }
            CastKind::U32ToI32Checked | CastKind::U64ToI64Checked => {
                let z = fmt_splat(src_ty.llvm_scalar_ty(), "0", l);
                let bad = self.fresh("cpos");
                let _ = writeln!(self.out, "  {bad} = icmp slt {sty} {val}, {z}");
                self.record_trap(mask, &bad, TrapCode::IntegerOverflow);
                Ok(val.to_owned())
            }
            CastKind::I64ToI32Checked => {
                let lo = fmt_splat("i64", "-2147483648", l);
                let hi = fmt_splat("i64", "2147483647", l);
                let bl = self.fresh("c_lo");
                let bh = self.fresh("c_hi");
                let bad = self.fresh("c_bad");
                let out = self.fresh("trunc");
                let _ = writeln!(self.out, "  {bl} = icmp slt {sty} {val}, {lo}");
                let _ = writeln!(self.out, "  {bh} = icmp sgt {sty} {val}, {hi}");
                let _ = writeln!(self.out, "  {bad} = or {bty} {bl}, {bh}");
                self.record_trap(mask, &bad, TrapCode::IntegerOverflow);
                let _ = writeln!(self.out, "  {out} = trunc {sty} {val} to {dty}");
                Ok(out)
            }
            CastKind::U64ToU32Checked => {
                let hi = fmt_splat("i64", "4294967295", l);
                let bad = self.fresh("c_hi");
                let out = self.fresh("trunc");
                let _ = writeln!(self.out, "  {bad} = icmp ugt {sty} {val}, {hi}");
                self.record_trap(mask, &bad, TrapCode::IntegerOverflow);
                let _ = writeln!(self.out, "  {out} = trunc {sty} {val} to {dty}");
                Ok(out)
            }
            CastKind::F32ToI32Checked
            | CastKind::F32ToU32Checked
            | CastKind::F64ToU32Checked
            | CastKind::F64ToI64Checked => {
                let (lo_lit, hi_lit, kw) = match kind {
                    CastKind::F32ToI32Checked => ("-2147483648.0", "2147483648.0", "fptosi"),
                    CastKind::F32ToU32Checked => ("0.0", "4294967296.0", "fptoui"),
                    CastKind::F64ToU32Checked => ("0.0", "4294967296.0", "fptoui"),
                    CastKind::F64ToI64Checked => ("-9223372036854775808.0", "9223372036854775808.0", "fptosi"),
                    _ => unreachable!(),
                };
                let lo = fmt_splat(src_ty.llvm_scalar_ty(), lo_lit, l);
                let hi = fmt_splat(src_ty.llvm_scalar_ty(), hi_lit, l);
                let zf = fmt_splat(src_ty.llvm_scalar_ty(), "0.0", l);
                let ok_lo = self.fresh("flo");
                let ok_hi = self.fresh("fhi");
                let ok = self.fresh("fok");
                let bad = self.fresh("fbad");
                let ones = fmt_splat("i1", "true", l);
                let safe = self.fresh("fsafe");
                let out = self.fresh("f2i");
                let _ = writeln!(self.out, "  {ok_lo} = fcmp oge {sty} {val}, {lo}");
                let _ = writeln!(self.out, "  {ok_hi} = fcmp olt {sty} {val}, {hi}");
                let _ = writeln!(self.out, "  {ok} = and {bty} {ok_lo}, {ok_hi}");
                let _ = writeln!(self.out, "  {bad} = xor {bty} {ok}, {ones}");
                self.record_trap(mask, &bad, TrapCode::IntegerOverflow);
                let _ = writeln!(self.out, "  {safe} = select {bty} {ok}, {sty} {val}, {sty} {zf}");
                let _ = writeln!(self.out, "  {out} = {kw} {sty} {safe} to {dty}");
                Ok(out)
            }
        }
    }

    fn lower_cfg(&mut self, func: &Function) -> Result<(String, Option<String>), String> {
        let l = self.lanes;
        let bty = self.mask_ty();
        let ret_ty = self.plan.ret_elem;
        let rty = ret_ty.llvm_ty(l);
        let mut block_mask: BTreeMap<BlockId, String> = BTreeMap::new();
        let mut block_state: BTreeMap<BlockId, Vec<Option<String>>> = BTreeMap::new();
        let mut edge_mask: BTreeMap<(BlockId, BlockId), String> = BTreeMap::new();
        let mut edge_state: BTreeMap<(BlockId, BlockId), Vec<Option<String>>> = BTreeMap::new();

        let mut init_state = vec![None; func.locals.len()];
        for (i, slot) in init_state.iter_mut().enumerate().take(func.param_count) {
            *slot = Some(format!("%in_v{i}"));
        }
        let all_true = fmt_splat("i1", "true", l);
        let all_false = fmt_splat("i1", "false", l);
        let zero_ret = fmt_splat(ret_ty.llvm_scalar_ty(), ret_ty.zero_scalar(), l);

        block_mask.insert(func.entry_block, all_true.clone());
        block_state.insert(func.entry_block, init_state);
        let mut ret_val = zero_ret;
        let mut returned = all_false.clone();

        for &bid in &self.plan.topo {
            let cur_mask = if bid == func.entry_block {
                block_mask.remove(&bid).expect("entry mask")
            } else {
                let preds = &self.plan.preds[&bid];
                let mut m_acc: Option<String> = None;
                let mut st_acc: Vec<Option<String>> = vec![None; func.locals.len()];
                for &p in preds {
                    let Some(em) = edge_mask.get(&(p, bid)).cloned() else {
                        continue;
                    };
                    let est = edge_state.get(&(p, bid)).expect("edge state");
                    m_acc = Some(match m_acc {
                        None => em.clone(),
                        Some(prev) => {
                            let m = self.fresh("pm");
                            let _ = writeln!(self.out, "  {m} = or {bty} {prev}, {em}");
                            m
                        }
                    });
                    for (li, opt_v) in est.iter().enumerate() {
                        let Some(val) = opt_v else { continue };
                        st_acc[li] = Some(match st_acc[li].take() {
                            None => val.clone(),
                            Some(prev) if prev == *val => prev,
                            Some(prev) => {
                                let lty = self.plan.local_tys[li].llvm_ty(l);
                                let sel = self.fresh("phi");
                                let _ = writeln!(
                                    self.out,
                                    "  {sel} = select {bty} {em}, {lty} {val}, {lty} {prev}"
                                );
                                sel
                            }
                        });
                    }
                }
                let Some(mask) = m_acc else { continue };
                block_state.insert(bid, st_acc);
                mask
            };

            let mut state = block_state.remove(&bid).expect("block state");
            let bb = &func.blocks[bid.index()];
            for stmt in &bb.stmts {
                match stmt {
                    Statement::StorageLive { .. }
                    | Statement::StorageDead { .. }
                    | Statement::Nop { .. } => {}
                    Statement::Assert { cond, code, .. } => {
                        let (cv, _) = self.read_op(cond, &state)?;
                        let not_c = self.fresh("anot");
                        let ones = fmt_splat("i1", "true", l);
                        let _ = writeln!(self.out, "  {not_c} = xor {bty} {cv}, {ones}");
                        self.record_trap(&cur_mask, &not_c, *code);
                    }
                    Statement::Assign { place, rvalue, .. } => {
                        let dst = place.local.index();
                        let dst_ty = self.plan.local_tys[dst];
                        let val = match rvalue {
                            Rvalue::Use(op) => self.read_op(op, &state)?.0,
                            Rvalue::UnaryOp { op, operand } => {
                                let (v, ty) = self.read_op(operand, &state)?;
                                self.emit_unary(*op, ty, &v, &cur_mask)?
                            }
                            Rvalue::BinaryOp { op, lhs, rhs } => {
                                let (lv, lty) = self.read_op(lhs, &state)?;
                                let (rv, _) = self.read_op(rhs, &state)?;
                                self.emit_binary(*op, lty, &lv, &rv, &cur_mask)?
                            }
                            Rvalue::Cast { kind, operand } => {
                                let (v, src_ty) = self.read_op(operand, &state)?;
                                self.emit_cast(*kind, src_ty, dst_ty, &v, &cur_mask)?
                            }
                            other => return Err(format!("unsupported rvalue {other:?}")),
                        };
                        state[dst] = Some(val);
                    }
                    other => return Err(format!("unsupported statement {other:?}")),
                }
            }

            match &bb.terminator {
                Terminator::Goto(target) => {
                    self.merge_edge(&mut edge_mask, &mut edge_state, bid, *target, cur_mask, state);
                }
                Terminator::Branch {
                    cond,
                    then_block,
                    else_block,
                    ..
                } => {
                    let (cv, _) = self.read_op(cond, &state)?;
                    let ones = fmt_splat("i1", "true", l);
                    let nc = self.fresh("nc");
                    let tm = self.fresh("bth");
                    let fm = self.fresh("bel");
                    let _ = writeln!(self.out, "  {nc} = xor {bty} {cv}, {ones}");
                    let _ = writeln!(self.out, "  {tm} = and {bty} {cur_mask}, {cv}");
                    let _ = writeln!(self.out, "  {fm} = and {bty} {cur_mask}, {nc}");
                    self.merge_edge(
                        &mut edge_mask,
                        &mut edge_state,
                        bid,
                        *then_block,
                        tm,
                        state.clone(),
                    );
                    self.merge_edge(
                        &mut edge_mask,
                        &mut edge_state,
                        bid,
                        *else_block,
                        fm,
                        state,
                    );
                }
                Terminator::SwitchInt {
                    discr,
                    targets,
                    otherwise,
                    ..
                } => {
                    let (dv, dty) = self.read_op(discr, &state)?;
                    let l_ty = dty.llvm_ty(l);
                    let ones = fmt_splat("i1", "true", l);
                    let mut rem = cur_mask.clone();
                    for &(case_val, target) in targets {
                        let lit = if dty == LaneLocalTy::Bool {
                            if case_val != 0 { "true" } else { "false" }.to_owned()
                        } else {
                            (case_val as i64).to_string()
                        };
                        let cv = fmt_splat(dty.llvm_scalar_ty(), &lit, l);
                        let eq = self.fresh("sw_eq");
                        let m = self.fresh("sw_m");
                        let nm = self.fresh("sw_nm");
                        let next_rem = self.fresh("sw_rem");
                        let _ = writeln!(self.out, "  {eq} = icmp eq {l_ty} {dv}, {cv}");
                        let _ = writeln!(self.out, "  {m} = and {bty} {rem}, {eq}");
                        let _ = writeln!(self.out, "  {nm} = xor {bty} {eq}, {ones}");
                        let _ = writeln!(self.out, "  {next_rem} = and {bty} {rem}, {nm}");
                        self.merge_edge(
                            &mut edge_mask,
                            &mut edge_state,
                            bid,
                            target,
                            m,
                            state.clone(),
                        );
                        rem = next_rem;
                    }
                    self.merge_edge(&mut edge_mask, &mut edge_state, bid, *otherwise, rem, state);
                }
                Terminator::Return { value, .. } => {
                    let (rv, _) = self.read_op(value, &state)?;
                    let ones = fmt_splat("i1", "true", l);
                    let not_ret = self.fresh("nret");
                    let take = self.fresh("rtk");
                    let next_val = self.fresh("rval");
                    let next_ret = self.fresh("rmask");
                    let _ = writeln!(self.out, "  {not_ret} = xor {bty} {returned}, {ones}");
                    let _ = writeln!(self.out, "  {take} = and {bty} {cur_mask}, {not_ret}");
                    let _ = writeln!(
                        self.out,
                        "  {next_val} = select {bty} {take}, {rty} {rv}, {rty} {ret_val}"
                    );
                    let _ = writeln!(self.out, "  {next_ret} = or {bty} {returned}, {take}");
                    ret_val = next_val;
                    returned = next_ret;
                }
                Terminator::Trap { code, .. } => {
                    self.record_trap(&cur_mask, &all_true, *code);
                }
                Terminator::Unreachable { .. } => {}
                Terminator::Call { .. } => return Err("unexpected Call terminator".to_owned()),
            }
        }
        Ok((ret_val, self.trap_mask.take()))
    }
}

fn needs_per_op_nan_canon(func: &Function) -> bool {
    func.blocks.iter().any(|bb| {
        bb.stmts.iter().any(|s| {
            matches!(
                s,
                Statement::Assign {
                    rvalue: Rvalue::Cast {
                        kind: CastKind::F32ToBits
                            | CastKind::F64ToBits
                            | CastKind::F32ToF64
                            | CastKind::F64ToF32,
                        ..
                    },
                    ..
                }
            )
        })
    })
}

/// Emits a strictly scalar, non-vectorized oracle body `@{symbol}_scalar_body`
/// executing the exact same if-converted semantics lane-by-lane (`lanes = 1`).
pub fn emit_lanes_scalar_body(
    func: &Function,
    plan: &LanesPlan,
    symbol: &str,
    opts: LanesOptions,
    attr_id: usize,
    decls: &mut BTreeSet<String>,
) -> Result<String, String> {
    let mut out = String::new();
    let p_params = ptr_param_list(plan.param_elems.len(), false);
    let _ = writeln!(
        out,
        "\ndefine internal void @{symbol}_scalar_body(i32 %count, {p_params}) nounwind #{attr_id} {{\nentry:"
    );
    let _ = writeln!(
        out,
        "  %empty = icmp eq i32 %count, 0\n  br i1 %empty, label %done, label %loop\nloop:"
    );
    let _ = writeln!(out, "  %i = phi i32 [0, %entry], [%next, %cont]");
    for (pi, ty) in plan.param_elems.iter().enumerate() {
        let sty = ty.storage_llvm_ty();
        let al = ty.mem_bytes();
        let _ = writeln!(out, "  %p{pi} = getelementptr {sty}, ptr %in{pi}, i32 %i");
        let _ = writeln!(out, "  %raw{pi} = load {sty}, ptr %p{pi}, align {al}");
        if *ty == LaneLocalTy::Bool {
            let _ = writeln!(out, "  %in_v{pi} = icmp ne i8 %raw{pi}, 0");
        } else {
            let _ = writeln!(out, "  %in_v{pi} = bitcast {sty} %raw{pi} to {sty}");
        }
    }
    let defer_canon = opts.strict_nan && !needs_per_op_nan_canon(func);
    let mut builder = PredBuilder {
        out: String::new(),
        decls,
        plan,
        lanes: 1,
        strict_nan: opts.strict_nan && !defer_canon,
        prefix: "",
        tmp: 0,
        trap_mask: None,
        trap_code_masks: Vec::new(),
    };
    let (mut res, _trap) = builder.lower_cfg(func)?;
    if defer_canon {
        if let LaneLocalTy::Val(elem) = plan.ret_elem {
            if elem.is_float() {
                res = builder.emit_canon_nan(elem, res);
            }
        }
    }
    out.push_str(&builder.out);
    let cold = opts
        .cold_true_md
        .map_or_else(String::new, |id| format!(", !prof !{id}"));
    if !builder.trap_code_masks.is_empty() {
        for (ti, (code, cond)) in builder.trap_code_masks.iter().enumerate() {
            let _ = writeln!(out, "  br i1 {cond}, label %trap_{ti}, label %ok_{ti}{cold}");
            let _ = writeln!(
                out,
                "trap_{ti}:\n  call void @__slime_trap(i32 {})\n  unreachable\nok_{ti}:",
                *code as u32
            );
        }
        let _ = writeln!(out, "  br label %cont\ncont:");
    } else {
        let _ = writeln!(out, "  br label %cont\ncont:");
    }
    let out_sty = plan.ret_elem.storage_llvm_ty();
    let out_al = plan.ret_elem.mem_bytes();
    let _ = writeln!(out, "  %po = getelementptr {out_sty}, ptr %out, i32 %i");
    if plan.ret_elem == LaneLocalTy::Bool {
        let _ = writeln!(out, "  %rz = zext i1 {res} to i8");
        let _ = writeln!(out, "  store i8 %rz, ptr %po, align 1");
    } else {
        let _ = writeln!(out, "  store {out_sty} {res}, ptr %po, align {out_al}");
    }
    let _ = writeln!(
        out,
        "  %next = add i32 %i, 1\n  %more = icmp ult i32 %next, %count\n  br i1 %more, label %loop, label %done, !llvm.loop !{}\ndone:\n  ret void\n}}",
        opts.scalar_loop_md
    );
    Ok(out)
}

/// Emits a single fixed-ISA `@lanes` kernel variant (`Scalar`, `Sse2`, `Avx2`,
/// `Avx512F`, `Neon`, or `WasmSimd128`) referencing `@{scalar_body_sym}` for
/// tails and cold ascending-lane trap replay.
#[allow(clippy::too_many_arguments)]
pub fn emit_lanes_fixed_variant(
    func: &Function,
    plan: &LanesPlan,
    symbol: &str,
    scalar_body_sym: &str,
    isa: SimdIsa,
    triple: &str,
    opts: LanesOptions,
    attr_id: usize,
) -> Result<EmittedLanesVariant, String> {
    if isa.is_scalable() {
        return Err(format!("use scalable::emit_lanes_scalable_variant for {}", isa.name()));
    }
    let ret_elem_for_width = match plan.ret_elem {
        LaneLocalTy::Bool => VecElemTy::I8,
        LaneLocalTy::Val(v) => v,
    };
    let lanes = opts
        .explicit_lanes
        .unwrap_or_else(|| isa.base_lanes(ret_elem_for_width));
    if lanes == 0 {
        return Err("lanes must be >= 1".to_owned());
    }
    let mut decls = BTreeSet::new();
    let mut ir = String::with_capacity(2048);
    let p_params = ptr_param_list(plan.param_elems.len(), false);
    let call_ptrs = (0..plan.param_elems.len())
        .map(|i| format!("ptr %in{i}"))
        .chain(["ptr %out".to_owned()])
        .collect::<Vec<_>>()
        .join(", ");

    let _ = writeln!(
        ir,
        "\ndefine i32 @{symbol}(i32 %count, {p_params}) nounwind #{attr_id} {{\nentry:"
    );
    ir.push_str(&emit_lanes_guard(&plan.param_elems, plan.ret_elem, 1));
    if lanes == 1 || isa == SimdIsa::Scalar {
        let _ = writeln!(
            ir,
            "  call void @{scalar_body_sym}(i32 %count, {call_ptrs})\n  ret i32 %count\n}}"
        );
    } else {
        let _ = writeln!(ir, "  %rem_n = urem i32 %count, {lanes}");
        let _ = writeln!(ir, "  %end = sub i32 %count, %rem_n");
        let defer_canon = opts.strict_nan && !needs_per_op_nan_canon(func);
        let cold = opts
            .cold_true_md
            .map_or_else(String::new, |id| format!(", !prof !{id}"));
        let has_trap = plan.topo.iter().any(|&bid| {
            let bb = &func.blocks[bid.index()];
            matches!(bb.terminator, Terminator::Trap { .. })
                || bb.stmts.iter().any(|s| match s {
                    Statement::Assert { .. } => true,
                    Statement::Assign { rvalue: Rvalue::BinaryOp { op, .. }, .. } => matches!(
                        op,
                        BinOp::CheckedAdd
                            | BinOp::CheckedSub
                            | BinOp::CheckedMul
                            | BinOp::CheckedDiv
                            | BinOp::CheckedRem
                            | BinOp::Shl
                            | BinOp::Shr
                    ),
                    Statement::Assign { rvalue: Rvalue::UnaryOp { op: UnOp::CheckedNeg, .. }, .. } => true,
                    Statement::Assign { rvalue: Rvalue::Cast { kind, .. }, .. } => matches!(
                        kind,
                        CastKind::I64ToI32Checked
                            | CastKind::U64ToU32Checked
                            | CastKind::I64ToU64Checked
                            | CastKind::U64ToI64Checked
                            | CastKind::I32ToU32Checked
                            | CastKind::U32ToI32Checked
                            | CastKind::F32ToI32Checked
                            | CastKind::F32ToU32Checked
                            | CastKind::F64ToU32Checked
                            | CastKind::F64ToI64Checked
                    ),
                    _ => false,
                })
        }) && !plan.param_elems.contains(&LaneLocalTy::Bool);
        if has_trap && lanes >= 2 {
            // Fast 4x-unrolled overflow-batched loop: cuts horizontal NEON/AVX
            // reduction stalls by 4x while preserving exact trap-before-write
            // semantics and ascending-lane cold scalar replay.
            let step4 = lanes * 4;
            let _ = writeln!(ir, "  %rem4 = urem i32 %count, {step4}");
            let _ = writeln!(ir, "  %end4 = sub i32 %count, %rem4");
            let _ = writeln!(
                ir,
                "  %has4 = icmp ne i32 %end4, 0\n  br i1 %has4, label %vec4, label %vec1_chk\nvec4:"
            );
            let _ = writeln!(ir, "  %i4 = phi i32 [0, %start], [%next4, %commit4]");
            let mut res_names = Vec::with_capacity(4);
            let mut trap_names = Vec::with_capacity(4);
            let out_sty = plan.ret_elem.storage_llvm_ty();
            let out_vty = fmt_vec_or_scalar(out_sty, lanes);
            for k in 0..4u32 {
                let off = k * lanes;
                let _ = writeln!(ir, "  %i4_{k} = add i32 %i4, {off}");
                for (pi, ty) in plan.param_elems.iter().enumerate() {
                    let sty = ty.storage_llvm_ty();
                    let vty = fmt_vec_or_scalar(sty, lanes);
                    let _ = writeln!(ir, "  %p4_{k}_{pi} = getelementptr {sty}, ptr %in{pi}, i32 %i4_{k}");
                    let _ = writeln!(ir, "  %raw4_{k}_{pi} = load {vty}, ptr %p4_{k}_{pi}, align 1");
                    if *ty == LaneLocalTy::Bool {
                        let z = fmt_splat("i8", "0", lanes);
                        let _ = writeln!(ir, "  %in_v{pi} = icmp ne {vty} %raw4_{k}_{pi}, {z}");
                    } else {
                        // Reuse unique prefix via fresh builder tmp renaming by wrapping in sub-prefix.
                        let _ = writeln!(ir, "  %in4_{k}_{pi} = bitcast {vty} %raw4_{k}_{pi} to {vty}");
                    }
                }
                const CHUNK_PFX: [&str; 4] = ["c0_", "c1_", "c2_", "c3_"];
                let mut b4 = PredBuilder {
                    out: String::new(),
                    decls: &mut decls,
                    plan,
                    lanes,
                    strict_nan: opts.strict_nan && !defer_canon,
                    prefix: CHUNK_PFX[k as usize],
                    tmp: 0,
                    trap_mask: None,
                    trap_code_masks: Vec::new(),
                };
                // Remap `%in_v{pi}` to chunk-specific SSA names so 4 chunks coexist in registers.
                let (mut r4, t4) = b4.lower_cfg(func)?;
                if defer_canon {
                    if let LaneLocalTy::Val(elem) = plan.ret_elem {
                        if elem.is_float() {
                            r4 = b4.emit_canon_nan(elem, r4);
                        }
                    }
                }
                let mut chunk_ir = b4.out;
                for pi in (0..plan.param_elems.len()).rev() {
                    let from = format!("%in_v{pi}");
                    let to = format!("%in4_{k}_{pi}");
                    if plan.param_elems[pi] != LaneLocalTy::Bool {
                        chunk_ir = chunk_ir.replace(&from, &to);
                        if r4 == from {
                            r4 = to;
                        }
                    }
                }
                ir.push_str(&chunk_ir);
                res_names.push(r4);
                if let Some(tm) = t4 {
                    trap_names.push(tm);
                }
            }
            let mut merged_t = trap_names[0].clone();
            for (ti, tm) in trap_names.iter().enumerate().skip(1) {
                let m = format!("%tm4_{ti}");
                let _ = writeln!(ir, "  {m} = or <{lanes} x i1> {merged_t}, {tm}");
                merged_t = m;
            }
            let intr = format!("llvm.vector.reduce.or.v{lanes}i1");
            decls.insert(format!("declare i1 @{intr}(<{lanes} x i1>)"));
            let _ = writeln!(ir, "  %any_trap4 = call i1 @{intr}(<{lanes} x i1> {merged_t})");
            let _ = writeln!(
                ir,
                "  br i1 %any_trap4, label %trap_replay4, label %commit4{cold}\ncommit4:"
            );
            for (k, r4) in res_names.iter().enumerate() {
                let _ = writeln!(ir, "  %po4_{k} = getelementptr {out_sty}, ptr %out, i32 %i4_{k}");
                if plan.ret_elem == LaneLocalTy::Bool {
                    let _ = writeln!(ir, "  %rz4_{k} = zext <{lanes} x i1> {r4} to {out_vty}");
                    let _ = writeln!(ir, "  store {out_vty} %rz4_{k}, ptr %po4_{k}, align 1");
                } else {
                    let _ = writeln!(ir, "  store {out_vty} {r4}, ptr %po4_{k}, align 1");
                }
            }
            let _ = writeln!(
                ir,
                "  %next4 = add i32 %i4, {step4}\n  %more4 = icmp ult i32 %next4, %end4\n  br i1 %more4, label %vec4, label %vec1_chk"
            );
            let _ = writeln!(ir, "trap_replay4:\n  %tr4_rem = sub i32 %count, %i4");
            for (pi, ty) in plan.param_elems.iter().enumerate() {
                let sty = ty.storage_llvm_ty();
                let _ = writeln!(ir, "  %ti4_{pi} = getelementptr {sty}, ptr %in{pi}, i32 %i4");
            }
            let _ = writeln!(ir, "  %to4 = getelementptr {out_sty}, ptr %out, i32 %i4");
            let targs4 = (0..plan.param_elems.len())
                .map(|i| format!("ptr %ti4_{i}"))
                .chain(["ptr %to4".to_owned()])
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                ir,
                "  call void @{scalar_body_sym}(i32 %tr4_rem, {targs4})\n  ret i32 %count"
            );
            let _ = writeln!(ir, "vec1_chk:");
            let _ = writeln!(ir, "  %v1_start = phi i32 [0, %start], [%end4, %commit4]");
            let _ = writeln!(ir, "  %short = icmp uge i32 %v1_start, %end\n  br i1 %short, label %tail, label %vector\nvector:");
            let _ = writeln!(ir, "  %i = phi i32 [%v1_start, %vec1_chk], [%next, %commit]");
        } else {
            let _ = writeln!(
                ir,
                "  %short = icmp eq i32 %end, 0\n  br i1 %short, label %tail, label %vector\nvector:"
            );
            let _ = writeln!(ir, "  %i = phi i32 [0, %start], [%next, %commit]");
        }
        for (pi, ty) in plan.param_elems.iter().enumerate() {
            let sty = ty.storage_llvm_ty();
            let vty = fmt_vec_or_scalar(sty, lanes);
            let _ = writeln!(ir, "  %p{pi} = getelementptr {sty}, ptr %in{pi}, i32 %i");
            let _ = writeln!(ir, "  %raw{pi} = load {vty}, ptr %p{pi}, align 1");
            if *ty == LaneLocalTy::Bool {
                let z = fmt_splat("i8", "0", lanes);
                let _ = writeln!(ir, "  %in_v{pi} = icmp ne {vty} %raw{pi}, {z}");
            } else {
                // Keep direct SSA name `%in_v{pi}` via zero-cost vector bitcast (eliminated by LLVM).
                let _ = writeln!(ir, "  %in_v{pi} = bitcast {vty} %raw{pi} to {vty}");
            }
        }
        let mut builder = PredBuilder {
            out: String::new(),
            decls: &mut decls,
            plan,
            lanes,
            strict_nan: opts.strict_nan && !defer_canon,
            prefix: "",
            tmp: 0,
            trap_mask: None,
            trap_code_masks: Vec::new(),
        };
        let (mut res, trap) = builder.lower_cfg(func)?;
        if defer_canon {
            if let LaneLocalTy::Val(elem) = plan.ret_elem {
                if elem.is_float() {
                    res = builder.emit_canon_nan(elem, res);
                }
            }
        }
        ir.push_str(&builder.out);
        let has_trap_v1 = trap.is_some();
        if let Some(tmask) = trap {
            let intr = format!("llvm.vector.reduce.or.v{lanes}i1");
            decls.insert(format!("declare i1 @{intr}(<{lanes} x i1>)"));
            let _ = writeln!(ir, "  %any_trap = call i1 @{intr}(<{lanes} x i1> {tmask})");
            let _ = writeln!(
                ir,
                "  br i1 %any_trap, label %trap_replay, label %commit{cold}\ncommit:"
            );
        } else {
            let _ = writeln!(ir, "  br label %commit\ncommit:");
        }
        let out_sty = plan.ret_elem.storage_llvm_ty();
        let out_vty = fmt_vec_or_scalar(out_sty, lanes);
        let _ = writeln!(ir, "  %po = getelementptr {out_sty}, ptr %out, i32 %i");
        if plan.ret_elem == LaneLocalTy::Bool {
            let _ = writeln!(ir, "  %rz = zext <{lanes} x i1> {res} to {out_vty}");
            let _ = writeln!(ir, "  store {out_vty} %rz, ptr %po, align 1");
        } else {
            let _ = writeln!(ir, "  store {out_vty} {res}, ptr %po, align 1");
        }
        let _ = writeln!(
            ir,
            "  %next = add i32 %i, {lanes}\n  %more = icmp ult i32 %next, %end\n  br i1 %more, label %vector, label %tail"
        );
        if has_trap_v1 {
            let _ = writeln!(ir, "trap_replay:\n  %tr_rem = sub i32 %count, %i");
            for (pi, ty) in plan.param_elems.iter().enumerate() {
                let sty = ty.storage_llvm_ty();
                let _ = writeln!(ir, "  %ti{pi} = getelementptr {sty}, ptr %in{pi}, i32 %i");
            }
            let _ = writeln!(ir, "  %to = getelementptr {out_sty}, ptr %out, i32 %i");
            let targs = (0..plan.param_elems.len())
                .map(|i| format!("ptr %ti{i}"))
                .chain(["ptr %to".to_owned()])
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                ir,
                "  call void @{scalar_body_sym}(i32 %tr_rem, {targs})\n  ret i32 %count"
            );
        }
        let _ = writeln!(ir, "tail:\n  %tail_rem = sub i32 %count, %end");
        for (pi, ty) in plan.param_elems.iter().enumerate() {
            let sty = ty.storage_llvm_ty();
            let _ = writeln!(ir, "  %li{pi} = getelementptr {sty}, ptr %in{pi}, i32 %end");
        }
        let _ = writeln!(ir, "  %lo = getelementptr {out_sty}, ptr %out, i32 %end");
        let largs = (0..plan.param_elems.len())
            .map(|i| format!("ptr %li{i}"))
            .chain(["ptr %lo".to_owned()])
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            ir,
            "  call void @{scalar_body_sym}(i32 %tail_rem, {largs})\n  ret i32 %count\n}}"
        );
    }

    let attr_group = isa.llvm_target_attr_group(triple, attr_id);
    Ok(EmittedLanesVariant {
        symbol: symbol.to_owned(),
        isa,
        lanes,
        ir,
        decls,
        attr_group,
    })
}
