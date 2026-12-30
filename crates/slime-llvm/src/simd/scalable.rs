//! Scalable vector code generation for ARM64 SVE (`<vscale x K x T>`) and
//! RISC-V Vector Extension 1.0 (`<vscale x K x T>`).
//!
//! Uses predicated LLVM IR (`@llvm.vscale.i64`, `@llvm.get.active.lane.mask`,
//! `@llvm.masked.load`, `@llvm.masked.store`, `select` if-conversion, and
//! `@llvm.vector.reduce.fadd` without `reassoc` for strict lane-ordered FP sums).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use slime_mir::{
    BinOp, BlockId, CastKind, ConstValue, Function, Operand, Rvalue, Statement, Terminator, UnOp,
};

use super::lanes_ifconv::{
    emit_lanes_scalar_body, EmittedLanesVariant, LaneLocalTy, LanesOptions, LanesPlan,
};
use super::lanes_plan::emit_lanes_guard;
use super::vec_elem::{SimdIsa, VecElemTy};
use crate::emit::{fmt_f32, fmt_f64};

fn splat_expr(out: &mut String, ty: &str, scalar: &str, base_lanes: u32, pfx: &str) -> String {
    let vty = format!("<vscale x {base_lanes} x {ty}>");
    let _ = writeln!(out, "  %{pfx}_ins = insertelement {vty} poison, {ty} {scalar}, i64 0");
    let _ = writeln!(
        out,
        "  %{pfx} = shufflevector {vty} %{pfx}_ins, {vty} poison, <vscale x {base_lanes} x i32> zeroinitializer"
    );
    format!("%{pfx}")
}

fn scalable_const_lit(ty: LaneLocalTy, c: &ConstValue) -> Result<String, String> {
    match (ty, c) {
        (LaneLocalTy::Bool, ConstValue::Bool(b)) => Ok(if *b { "true" } else { "false" }.to_owned()),
        (LaneLocalTy::Val(VecElemTy::I32), ConstValue::I32(v)) => Ok(v.to_string()),
        (LaneLocalTy::Val(VecElemTy::U32), ConstValue::U32(v)) => Ok((*v as i32).to_string()),
        (LaneLocalTy::Val(VecElemTy::I64), ConstValue::I64(v)) => Ok(v.to_string()),
        (LaneLocalTy::Val(VecElemTy::U64), ConstValue::U64(v)) => Ok((*v as i64).to_string()),
        (LaneLocalTy::Val(VecElemTy::F32), ConstValue::F32(v)) => Ok(fmt_f32(*v)),
        (LaneLocalTy::Val(VecElemTy::F64), ConstValue::F64(v)) => Ok(fmt_f64(*v)),
        _ => Err(format!("scalable constant {c:?} mismatches {ty:?}")),
    }
}

struct ScalableBuilder<'a> {
    out: String,
    decls: &'a mut BTreeSet<String>,
    plan: &'a LanesPlan,
    k: u32,
    strict_nan: bool,
    tmp: usize,
    trap_mask: Option<String>,
}

impl<'a> ScalableBuilder<'a> {
    fn fresh(&mut self, pfx: &str) -> String {
        let id = self.tmp;
        self.tmp += 1;
        format!("%sv_{pfx}_{id}")
    }

    fn vty(&self, ty: LaneLocalTy) -> String {
        format!("<vscale x {} x {}>", self.k, ty.llvm_scalar_ty())
    }

    fn mty(&self) -> String {
        format!("<vscale x {} x i1>", self.k)
    }

    fn splat(&mut self, scalar_ty: &str, lit: &str) -> String {
        let name = self.fresh("sp");
        splat_expr(&mut self.out, scalar_ty, lit, self.k, name.trim_start_matches('%'))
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
        let mty = self.mty();
        let prev_state = edge_state.remove(&key).expect("prev edge state");
        let merged_mask = self.fresh("em");
        let _ = writeln!(self.out, "  {merged_mask} = or {mty} {prev_mask}, {mask}");
        let mut merged_state = Vec::with_capacity(state.len());
        for (li, (p_opt, n_opt)) in prev_state.into_iter().zip(state).enumerate() {
            let val = match (p_opt, n_opt) {
                (None, v) | (v, None) => v,
                (Some(p), Some(n)) if p == n => Some(p),
                (Some(p), Some(n)) => {
                    let lty = self.vty(self.plan.local_tys[li]);
                    let sel = self.fresh("es");
                    let _ = writeln!(
                        self.out,
                        "  {sel} = select {mty} {mask}, {lty} {n}, {lty} {p}"
                    );
                    Some(sel)
                }
            };
            merged_state.push(val);
        }
        edge_mask.insert(key, merged_mask);
        edge_state.insert(key, merged_state);
    }

    fn record_trap(&mut self, mask: &str, raw: &str) {
        let mty = self.mty();
        let masked = self.fresh("tm");
        let _ = writeln!(self.out, "  {masked} = and {mty} {mask}, {raw}");
        self.trap_mask = Some(match self.trap_mask.take() {
            None => masked,
            Some(prev) => {
                let merged = self.fresh("ta");
                let _ = writeln!(self.out, "  {merged} = or {mty} {prev}, {masked}");
                merged
            }
        });
    }

    fn maybe_canon_nan(&mut self, elem: VecElemTy, val: String) -> String {
        if !self.strict_nan || !elem.is_float() {
            return val;
        }
        let vty = format!("<vscale x {} x {}>", self.k, elem.llvm_ty());
        let ity = format!("<vscale x {} x {}>", self.k, elem.llvm_int_ty());
        let mty = self.mty();
        let qnan = self.splat(elem.llvm_int_ty(), elem.canonical_qnan_bits());
        let is_nan = self.fresh("isnan");
        let qf = self.fresh("qf");
        let res = self.fresh("cnan");
        let _ = writeln!(self.out, "  {is_nan} = fcmp uno {vty} {val}, {val}");
        let _ = writeln!(self.out, "  {qf} = bitcast {ity} {qnan} to {vty}");
        let _ = writeln!(self.out, "  {res} = select {mty} {is_nan}, {vty} {qf}, {vty} {val}");
        res
    }

    fn read_op(&mut self, op: &Operand, state: &[Option<String>]) -> Result<(String, LaneLocalTy), String> {
        match op {
            Operand::Copy(p) | Operand::Move(p) if p.projections.is_empty() => {
                let li = p.local.index();
                let ty = self.plan.local_tys[li];
                let val = match &state[li] {
                    Some(v) => v.clone(),
                    None => self.splat(ty.llvm_scalar_ty(), ty.zero_scalar()),
                };
                Ok((val, ty))
            }
            Operand::Const(c) => {
                let ty = match c {
                    ConstValue::Bool(_) => LaneLocalTy::Bool,
                    ConstValue::I32(_) => LaneLocalTy::Val(VecElemTy::I32),
                    ConstValue::U32(_) => LaneLocalTy::Val(VecElemTy::U32),
                    ConstValue::I64(_) => LaneLocalTy::Val(VecElemTy::I64),
                    ConstValue::U64(_) => LaneLocalTy::Val(VecElemTy::U64),
                    ConstValue::F32(_) => LaneLocalTy::Val(VecElemTy::F32),
                    ConstValue::F64(_) => LaneLocalTy::Val(VecElemTy::F64),
                    other => return Err(format!("unsupported scalable const {other:?}")),
                };
                let lit = scalable_const_lit(ty, c)?;
                Ok((self.splat(ty.llvm_scalar_ty(), &lit), ty))
            }
            other => Err(format!("unsupported scalable operand {other:?}")),
        }
    }

    fn emit_unary(&mut self, op: UnOp, ty: LaneLocalTy, v: &str, mask: &str) -> Result<String, String> {
        let vty = self.vty(ty);
        let mty = self.mty();
        match (op, ty) {
            (UnOp::Not, LaneLocalTy::Bool) => {
                let ones = self.splat("i1", "true");
                let out = self.fresh("not");
                let _ = writeln!(self.out, "  {out} = xor {mty} {v}, {ones}");
                Ok(out)
            }
            (UnOp::FNeg, LaneLocalTy::Val(elem)) if elem.is_float() => {
                let out = self.fresh("fneg");
                let _ = writeln!(self.out, "  {out} = fneg {vty} {v}");
                Ok(out)
            }
            (UnOp::FAbs, LaneLocalTy::Val(elem)) if elem.is_float() => {
                let ity = format!("<vscale x {} x {}>", self.k, elem.llvm_int_ty());
                let amask = self.splat(elem.llvm_int_ty(), elem.fabs_mask());
                let bi = self.fresh("abi");
                let masked = self.fresh("abm");
                let out = self.fresh("fabs");
                let _ = writeln!(self.out, "  {bi} = bitcast {vty} {v} to {ity}");
                let _ = writeln!(self.out, "  {masked} = and {ity} {bi}, {amask}");
                let _ = writeln!(self.out, "  {out} = bitcast {ity} {masked} to {vty}");
                Ok(out)
            }
            (UnOp::FSqrt | UnOp::FFloor | UnOp::FCeil, LaneLocalTy::Val(elem)) if elem.is_float() => {
                let stem = match op {
                    UnOp::FSqrt => "sqrt",
                    UnOp::FFloor => "floor",
                    UnOp::FCeil => "ceil",
                    _ => unreachable!(),
                };
                let intr = format!("llvm.{stem}.nxv{}{}", self.k, elem.llvm_vec_suffix());
                self.decls.insert(format!("declare {vty} @{intr}({vty})"));
                let out = self.fresh(stem);
                let _ = writeln!(self.out, "  {out} = call {vty} @{intr}({vty} {v})");
                Ok(self.maybe_canon_nan(elem, out))
            }
            (UnOp::WrapNeg, LaneLocalTy::Val(elem)) if elem.is_int() => {
                let zero = self.splat(elem.llvm_ty(), "0");
                let out = self.fresh("wneg");
                let _ = writeln!(self.out, "  {out} = sub {vty} {zero}, {v}");
                Ok(out)
            }
            (UnOp::CheckedNeg, LaneLocalTy::Val(elem)) if elem.is_signed() => {
                let zero = self.splat(elem.llvm_ty(), "0");
                let intr = format!("llvm.ssub.with.overflow.nxv{}{}", self.k, elem.llvm_vec_suffix());
                self.decls.insert(format!("declare {{ {vty}, {mty} }} @{intr}({vty}, {vty})"));
                let pair = self.fresh("cnegp");
                let out = self.fresh("cneg");
                let ovf = self.fresh("cnego");
                let _ = writeln!(self.out, "  {pair} = call {{ {vty}, {mty} }} @{intr}({vty} {zero}, {vty} {v})");
                let _ = writeln!(self.out, "  {out} = extractvalue {{ {vty}, {mty} }} {pair}, 0");
                let _ = writeln!(self.out, "  {ovf} = extractvalue {{ {vty}, {mty} }} {pair}, 1");
                self.record_trap(mask, &ovf);
                Ok(out)
            }
            (UnOp::BitNot, LaneLocalTy::Val(elem)) if elem.is_int() => {
                let ones = self.splat(elem.llvm_ty(), "-1");
                let out = self.fresh("bnot");
                let _ = writeln!(self.out, "  {out} = xor {vty} {v}, {ones}");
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
                let intr = format!("llvm.{stem}.nxv{}{}", self.k, elem.llvm_vec_suffix());
                self.decls.insert(format!("declare {vty} @{intr}({vty}{extra_sig})"));
                let out = self.fresh(stem);
                let _ = writeln!(self.out, "  {out} = call {vty} @{intr}({vty} {v}{extra_arg})");
                Ok(out)
            }
            _ => Err(format!("unsupported scalable unary op {op:?} on {ty:?}")),
        }
    }

    fn emit_binary(
        &mut self,
        op: BinOp,
        ty: LaneLocalTy,
        l: &str,
        r: &str,
        mask: &str,
    ) -> Result<String, String> {
        let vty = self.vty(ty);
        let mty = self.mty();
        match (op, ty) {
            (BinOp::And, LaneLocalTy::Bool) => {
                let out = self.fresh("and");
                let _ = writeln!(self.out, "  {out} = and {mty} {l}, {r}");
                Ok(out)
            }
            (BinOp::Or, LaneLocalTy::Bool) => {
                let out = self.fresh("or");
                let _ = writeln!(self.out, "  {out} = or {mty} {l}, {r}");
                Ok(out)
            }
            (BinOp::Eq | BinOp::Ne, LaneLocalTy::Bool) => {
                let p = if op == BinOp::Eq { "eq" } else { "ne" };
                let out = self.fresh("bcmp");
                let _ = writeln!(self.out, "  {out} = icmp {p} {mty} {l}, {r}");
                Ok(out)
            }
            (BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, LaneLocalTy::Val(elem)) => {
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
                    let _ = writeln!(self.out, "  {out} = fcmp {pred} {vty} {l}, {r}");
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
                    let _ = writeln!(self.out, "  {out} = icmp {pred} {vty} {l}, {r}");
                }
                Ok(out)
            }
            (BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv, LaneLocalTy::Val(elem)) if elem.is_float() => {
                let kw = match op {
                    BinOp::FAdd => "fadd",
                    BinOp::FSub => "fsub",
                    BinOp::FMul => "fmul",
                    BinOp::FDiv => "fdiv",
                    _ => unreachable!(),
                };
                let out = self.fresh(kw);
                let _ = writeln!(self.out, "  {out} = {kw} {vty} {l}, {r}");
                Ok(self.maybe_canon_nan(elem, out))
            }
            (BinOp::FMin | BinOp::FMax, LaneLocalTy::Val(elem)) if elem.is_float() => {
                let ity = format!("<vscale x {} x {}>", self.k, elem.llvm_int_ty());
                let canon = self.splat(elem.llvm_int_ty(), elem.canonical_qnan_bits());
                let pred = if op == BinOp::FMin { "olt" } else { "ogt" };
                let tie = if op == BinOp::FMin { "or" } else { "and" };
                let pfx = self.fresh("fmm");
                let _ = writeln!(self.out, "  {pfx}_an = fcmp uno {vty} {l}, {l}");
                let _ = writeln!(self.out, "  {pfx}_bn = fcmp uno {vty} {r}, {r}");
                let _ = writeln!(self.out, "  {pfx}_both = and {mty} {pfx}_an, {pfx}_bn");
                let _ = writeln!(self.out, "  {pfx}_cmp = fcmp {pred} {vty} {l}, {r}");
                let _ = writeln!(self.out, "  {pfx}_eq = fcmp oeq {vty} {l}, {r}");
                let _ = writeln!(self.out, "  {pfx}_li = bitcast {vty} {l} to {ity}");
                let _ = writeln!(self.out, "  {pfx}_ri = bitcast {vty} {r} to {ity}");
                let _ = writeln!(self.out, "  {pfx}_ti = {tie} {ity} {pfx}_li, {pfx}_ri");
                let _ = writeln!(self.out, "  {pfx}_tf = bitcast {ity} {pfx}_ti to {vty}");
                let _ = writeln!(self.out, "  {pfx}_cf = bitcast {ity} {canon} to {vty}");
                let _ = writeln!(self.out, "  {pfx}_s1 = select {mty} {pfx}_cmp, {vty} {l}, {vty} {r}");
                let _ = writeln!(self.out, "  {pfx}_seq = select {mty} {pfx}_eq, {vty} {pfx}_tf, {vty} {pfx}_s1");
                let _ = writeln!(self.out, "  {pfx}_s2 = select {mty} {pfx}_an, {vty} {r}, {vty} {pfx}_seq");
                let _ = writeln!(self.out, "  {pfx}_s3 = select {mty} {pfx}_bn, {vty} {l}, {vty} {pfx}_s2");
                let _ = writeln!(self.out, "  {pfx}_res = select {mty} {pfx}_both, {vty} {pfx}_cf, {vty} {pfx}_s3");
                Ok(format!("{pfx}_res"))
            }
            (BinOp::SatAdd | BinOp::SatSub, LaneLocalTy::Val(elem)) if elem.is_int() => {
                let sign = if elem.is_signed() { "s" } else { "u" };
                let stem = if op == BinOp::SatAdd { "add" } else { "sub" };
                let intr = format!("llvm.{sign}{stem}.sat.nxv{}{}", self.k, elem.llvm_vec_suffix());
                self.decls.insert(format!("declare {vty} @{intr}({vty}, {vty})"));
                let out = self.fresh("sat");
                let _ = writeln!(self.out, "  {out} = call {vty} @{intr}({vty} {l}, {vty} {r})");
                Ok(out)
            }
            (BinOp::WrapAdd | BinOp::WrapSub | BinOp::WrapMul | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor, LaneLocalTy::Val(_)) => {
                let kw = match op {
                    BinOp::WrapAdd => "add",
                    BinOp::WrapSub => "sub",
                    BinOp::WrapMul => "mul",
                    BinOp::BitAnd => "and",
                    BinOp::BitOr => "or",
                    BinOp::BitXor => "xor",
                    _ => unreachable!(),
                };
                let out = self.fresh(kw);
                let _ = writeln!(self.out, "  {out} = {kw} {vty} {l}, {r}");
                Ok(out)
            }
            (BinOp::CheckedAdd | BinOp::CheckedSub | BinOp::CheckedMul, LaneLocalTy::Val(elem)) if elem.is_int() => {
                let sign = if elem.is_signed() { "s" } else { "u" };
                let stem = match op {
                    BinOp::CheckedAdd => "add",
                    BinOp::CheckedSub => "sub",
                    BinOp::CheckedMul => "mul",
                    _ => unreachable!(),
                };
                let intr = format!("llvm.{sign}{stem}.with.overflow.nxv{}{}", self.k, elem.llvm_vec_suffix());
                self.decls.insert(format!("declare {{ {vty}, {mty} }} @{intr}({vty}, {vty})"));
                let pair = self.fresh("ovfp");
                let out = self.fresh("ovfr");
                let flag = self.fresh("ovff");
                let _ = writeln!(self.out, "  {pair} = call {{ {vty}, {mty} }} @{intr}({vty} {l}, {vty} {r})");
                let _ = writeln!(self.out, "  {out} = extractvalue {{ {vty}, {mty} }} {pair}, 0");
                let _ = writeln!(self.out, "  {flag} = extractvalue {{ {vty}, {mty} }} {pair}, 1");
                self.record_trap(mask, &flag);
                Ok(out)
            }
            (BinOp::CheckedDiv | BinOp::CheckedRem, LaneLocalTy::Val(elem)) if elem.is_int() => {
                let zero = self.splat(elem.llvm_ty(), "0");
                let ones = self.splat(elem.llvm_ty(), "1");
                let dz = self.fresh("dz");
                let _ = writeln!(self.out, "  {dz} = icmp eq {vty} {r}, {zero}");
                let safe_r = if elem.is_signed() {
                    let minv = self.splat(elem.llvm_ty(), elem.signed_min_str());
                    let neg1 = self.splat(elem.llvm_ty(), "-1");
                    let lm = self.fresh("lm");
                    let rn = self.fresh("rn");
                    let ov = self.fresh("dovf");
                    let bad = self.fresh("dbad");
                    let sr = self.fresh("dsr");
                    let _ = writeln!(self.out, "  {lm} = icmp eq {vty} {l}, {minv}");
                    let _ = writeln!(self.out, "  {rn} = icmp eq {vty} {r}, {neg1}");
                    let _ = writeln!(self.out, "  {ov} = and {mty} {lm}, {rn}");
                    let _ = writeln!(self.out, "  {bad} = or {mty} {dz}, {ov}");
                    let _ = writeln!(self.out, "  {sr} = select {mty} {bad}, {vty} {ones}, {vty} {r}");
                    self.record_trap(mask, &bad);
                    sr
                } else {
                    let sr = self.fresh("dsr");
                    let _ = writeln!(self.out, "  {sr} = select {mty} {dz}, {vty} {ones}, {vty} {r}");
                    self.record_trap(mask, &dz);
                    sr
                };
                let kw = match (op, elem.is_signed()) {
                    (BinOp::CheckedDiv, true) => "sdiv",
                    (BinOp::CheckedDiv, false) => "udiv",
                    (BinOp::CheckedRem, true) => "srem",
                    (BinOp::CheckedRem, false) => "urem",
                    _ => unreachable!(),
                };
                let out = self.fresh(kw);
                let _ = writeln!(self.out, "  {out} = {kw} {vty} {l}, {safe_r}");
                Ok(out)
            }
            (BinOp::Shl | BinOp::Shr, LaneLocalTy::Val(elem)) if elem.is_int() => {
                let lim = self.splat(elem.llvm_ty(), &elem.bits().to_string());
                let zero = self.splat(elem.llvm_ty(), "0");
                let bad = self.fresh("shbad");
                let sr = self.fresh("shsr");
                let _ = writeln!(self.out, "  {bad} = icmp uge {vty} {r}, {lim}");
                let _ = writeln!(self.out, "  {sr} = select {mty} {bad}, {vty} {zero}, {vty} {r}");
                self.record_trap(mask, &bad);
                let kw = match (op, elem.is_signed()) {
                    (BinOp::Shl, _) => "shl",
                    (BinOp::Shr, true) => "ashr",
                    (BinOp::Shr, false) => "lshr",
                    _ => unreachable!(),
                };
                let out = self.fresh(kw);
                let _ = writeln!(self.out, "  {out} = {kw} {vty} {l}, {sr}");
                Ok(out)
            }
            _ => Err(format!("unsupported scalable binop {op:?} on {ty:?}")),
        }
    }

    fn lower_cfg(&mut self, func: &Function, entry_mask: &str) -> Result<(String, Option<String>), String> {
        let mty = self.mty();
        let ret_ty = self.plan.ret_elem;
        let rty = self.vty(ret_ty);
        let mut edge_mask: BTreeMap<(BlockId, BlockId), String> = BTreeMap::new();
        let mut edge_state: BTreeMap<(BlockId, BlockId), Vec<Option<String>>> = BTreeMap::new();
        let mut init_state = vec![None; func.locals.len()];
        for (i, slot) in init_state.iter_mut().enumerate().take(func.param_count) {
            *slot = Some(format!("%sv_in{i}"));
        }
        let mut ret_val = self.splat(ret_ty.llvm_scalar_ty(), ret_ty.zero_scalar());
        let mut returned = self.splat("i1", "false");
        let ones = self.splat("i1", "true");
        let mut first_block_state = Some(init_state);

        for &bid in &self.plan.topo {
            let (cur_mask, mut state) = if bid == func.entry_block {
                (entry_mask.to_owned(), first_block_state.take().expect("entry state"))
            } else {
                let preds = &self.plan.preds[&bid];
                let mut m_acc: Option<String> = None;
                let mut st_acc: Vec<Option<String>> = vec![None; func.locals.len()];
                for &p in preds {
                    let Some(em) = edge_mask.get(&(p, bid)).cloned() else { continue };
                    let est = edge_state.get(&(p, bid)).expect("edge state");
                    m_acc = Some(match m_acc {
                        None => em.clone(),
                        Some(prev) => {
                            let m = self.fresh("pm");
                            let _ = writeln!(self.out, "  {m} = or {mty} {prev}, {em}");
                            m
                        }
                    });
                    for (li, opt_v) in est.iter().enumerate() {
                        let Some(val) = opt_v else { continue };
                        st_acc[li] = Some(match st_acc[li].take() {
                            None => val.clone(),
                            Some(prev) if prev == *val => prev,
                            Some(prev) => {
                                let lty = self.vty(self.plan.local_tys[li]);
                                let sel = self.fresh("phi");
                                let _ = writeln!(self.out, "  {sel} = select {mty} {em}, {lty} {val}, {lty} {prev}");
                                sel
                            }
                        });
                    }
                }
                let Some(mask) = m_acc else { continue };
                (mask, st_acc)
            };

            let bb = &func.blocks[bid.index()];
            for stmt in &bb.stmts {
                match stmt {
                    Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
                    Statement::Assert { cond, .. } => {
                        let (cv, _) = self.read_op(cond, &state)?;
                        let nc = self.fresh("anot");
                        let _ = writeln!(self.out, "  {nc} = xor {mty} {cv}, {ones}");
                        self.record_trap(&cur_mask, &nc);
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
                                let (v, st) = self.read_op(operand, &state)?;
                                let svty = self.vty(st);
                                let dvty = self.vty(dst_ty);
                                match kind {
                                    CastKind::I32ToU32Wrap
                                    | CastKind::U32ToI32Wrap
                                    | CastKind::I64ToU64Wrap
                                    | CastKind::U64ToI64Wrap => v,
                                    CastKind::I32ToI64 => {
                                        let o = self.fresh("sext");
                                        let _ = writeln!(self.out, "  {o} = sext {svty} {v} to {dvty}");
                                        o
                                    }
                                    CastKind::U32ToU64 | CastKind::U32ToI64 | CastKind::BoolToU32 => {
                                        let o = self.fresh("zext");
                                        let _ = writeln!(self.out, "  {o} = zext {svty} {v} to {dvty}");
                                        o
                                    }
                                    CastKind::I64ToI32Trunc => {
                                        let o = self.fresh("trunc");
                                        let _ = writeln!(self.out, "  {o} = trunc {svty} {v} to {dvty}");
                                        o
                                    }
                                    CastKind::U32ToBool => {
                                        let z = self.splat("i32", "0");
                                        let o = self.fresh("u2b");
                                        let _ = writeln!(self.out, "  {o} = icmp ne {svty} {v}, {z}");
                                        o
                                    }
                                    CastKind::I32ToF32 | CastKind::I32ToF64 | CastKind::I64ToF32 | CastKind::I64ToF64 => {
                                        let o = self.fresh("sitofp");
                                        let _ = writeln!(self.out, "  {o} = sitofp {svty} {v} to {dvty}");
                                        o
                                    }
                                    CastKind::U32ToF32 | CastKind::U32ToF64 | CastKind::U64ToF32 | CastKind::U64ToF64 => {
                                        let o = self.fresh("uitofp");
                                        let _ = writeln!(self.out, "  {o} = uitofp {svty} {v} to {dvty}");
                                        o
                                    }
                                    CastKind::F32ToF64 => {
                                        let o = self.fresh("fpext");
                                        let _ = writeln!(self.out, "  {o} = fpext {svty} {v} to {dvty}");
                                        o
                                    }
                                    CastKind::F64ToF32 => {
                                        let o = self.fresh("fptrunc");
                                        let _ = writeln!(self.out, "  {o} = fptrunc {svty} {v} to {dvty}");
                                        o
                                    }
                                    CastKind::F32ToBits | CastKind::F64ToBits | CastKind::BitsToF32 | CastKind::BitsToF64 => {
                                        let o = self.fresh("bc");
                                        let _ = writeln!(self.out, "  {o} = bitcast {svty} {v} to {dvty}");
                                        o
                                    }
                                    CastKind::I32ToU32Checked | CastKind::I64ToU64Checked => {
                                        let z = self.splat(st.llvm_scalar_ty(), "0");
                                        let bad = self.fresh("cneg");
                                        let _ = writeln!(self.out, "  {bad} = icmp slt {svty} {v}, {z}");
                                        self.record_trap(&cur_mask, &bad);
                                        v
                                    }
                                    CastKind::U32ToI32Checked | CastKind::U64ToI64Checked => {
                                        let z = self.splat(st.llvm_scalar_ty(), "0");
                                        let bad = self.fresh("cpos");
                                        let _ = writeln!(self.out, "  {bad} = icmp slt {svty} {v}, {z}");
                                        self.record_trap(&cur_mask, &bad);
                                        v
                                    }
                                    CastKind::I64ToI32Checked => {
                                        let lo = self.splat("i64", "-2147483648");
                                        let hi = self.splat("i64", "2147483647");
                                        let bl = self.fresh("clo");
                                        let bh = self.fresh("chi");
                                        let bad = self.fresh("cbad");
                                        let o = self.fresh("trunc");
                                        let _ = writeln!(self.out, "  {bl} = icmp slt {svty} {v}, {lo}");
                                        let _ = writeln!(self.out, "  {bh} = icmp sgt {svty} {v}, {hi}");
                                        let _ = writeln!(self.out, "  {bad} = or {mty} {bl}, {bh}");
                                        self.record_trap(&cur_mask, &bad);
                                        let _ = writeln!(self.out, "  {o} = trunc {svty} {v} to {dvty}");
                                        o
                                    }
                                    CastKind::U64ToU32Checked => {
                                        let hi = self.splat("i64", "4294967295");
                                        let bad = self.fresh("chi");
                                        let o = self.fresh("trunc");
                                        let _ = writeln!(self.out, "  {bad} = icmp ugt {svty} {v}, {hi}");
                                        self.record_trap(&cur_mask, &bad);
                                        let _ = writeln!(self.out, "  {o} = trunc {svty} {v} to {dvty}");
                                        o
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
                                        let lo = self.splat(st.llvm_scalar_ty(), lo_lit);
                                        let hi = self.splat(st.llvm_scalar_ty(), hi_lit);
                                        let zf = self.splat(st.llvm_scalar_ty(), "0.0");
                                        let ok_lo = self.fresh("flo");
                                        let ok_hi = self.fresh("fhi");
                                        let ok = self.fresh("fok");
                                        let bad = self.fresh("fbad");
                                        let safe = self.fresh("fsafe");
                                        let o = self.fresh("f2i");
                                        let _ = writeln!(self.out, "  {ok_lo} = fcmp oge {svty} {v}, {lo}");
                                        let _ = writeln!(self.out, "  {ok_hi} = fcmp olt {svty} {v}, {hi}");
                                        let _ = writeln!(self.out, "  {ok} = and {mty} {ok_lo}, {ok_hi}");
                                        let _ = writeln!(self.out, "  {bad} = xor {mty} {ok}, {ones}");
                                        self.record_trap(&cur_mask, &bad);
                                        let _ = writeln!(self.out, "  {safe} = select {mty} {ok}, {svty} {v}, {svty} {zf}");
                                        let _ = writeln!(self.out, "  {o} = {kw} {svty} {safe} to {dvty}");
                                        o
                                    }
                                }
                            }
                            other => return Err(format!("unsupported scalable rvalue {other:?}")),
                        };
                        state[dst] = Some(val);
                    }
                    other => return Err(format!("unsupported scalable stmt {other:?}")),
                }
            }

            match &bb.terminator {
                Terminator::Goto(t) => {
                    self.merge_edge(&mut edge_mask, &mut edge_state, bid, *t, cur_mask, state);
                }
                Terminator::Branch { cond, then_block, else_block, .. } => {
                    let (cv, _) = self.read_op(cond, &state)?;
                    let nc = self.fresh("nc");
                    let tm = self.fresh("bth");
                    let fm = self.fresh("bel");
                    let _ = writeln!(self.out, "  {nc} = xor {mty} {cv}, {ones}");
                    let _ = writeln!(self.out, "  {tm} = and {mty} {cur_mask}, {cv}");
                    let _ = writeln!(self.out, "  {fm} = and {mty} {cur_mask}, {nc}");
                    self.merge_edge(&mut edge_mask, &mut edge_state, bid, *then_block, tm, state.clone());
                    self.merge_edge(&mut edge_mask, &mut edge_state, bid, *else_block, fm, state);
                }
                Terminator::SwitchInt { discr, targets, otherwise, .. } => {
                    let (dv, dty) = self.read_op(discr, &state)?;
                    let lvty = self.vty(dty);
                    let mut rem = cur_mask.clone();
                    for &(case_val, target) in targets {
                        let lit = if dty == LaneLocalTy::Bool {
                            if case_val != 0 { "true" } else { "false" }.to_owned()
                        } else {
                            (case_val as i64).to_string()
                        };
                        let cv = self.splat(dty.llvm_scalar_ty(), &lit);
                        let eq = self.fresh("sweq");
                        let m = self.fresh("swm");
                        let nm = self.fresh("swnm");
                        let next_rem = self.fresh("swrem");
                        let _ = writeln!(self.out, "  {eq} = icmp eq {lvty} {dv}, {cv}");
                        let _ = writeln!(self.out, "  {m} = and {mty} {rem}, {eq}");
                        let _ = writeln!(self.out, "  {nm} = xor {mty} {eq}, {ones}");
                        let _ = writeln!(self.out, "  {next_rem} = and {mty} {rem}, {nm}");
                        self.merge_edge(&mut edge_mask, &mut edge_state, bid, target, m, state.clone());
                        rem = next_rem;
                    }
                    self.merge_edge(&mut edge_mask, &mut edge_state, bid, *otherwise, rem, state);
                }
                Terminator::Return { value, .. } => {
                    let (rv, _) = self.read_op(value, &state)?;
                    let nr = self.fresh("nr");
                    let tk = self.fresh("rtk");
                    let nv = self.fresh("rv");
                    let nm = self.fresh("rm");
                    let _ = writeln!(self.out, "  {nr} = xor {mty} {returned}, {ones}");
                    let _ = writeln!(self.out, "  {tk} = and {mty} {cur_mask}, {nr}");
                    let _ = writeln!(self.out, "  {nv} = select {mty} {tk}, {rty} {rv}, {rty} {ret_val}");
                    let _ = writeln!(self.out, "  {nm} = or {mty} {returned}, {tk}");
                    ret_val = nv;
                    returned = nm;
                }
                Terminator::Trap { .. } => self.record_trap(&cur_mask, &ones),
                Terminator::Unreachable { .. } => {}
                other => return Err(format!("unsupported scalable terminator {other:?}")),
            }
        }
        Ok((ret_val, self.trap_mask.take()))
    }
}

/// Emits a real scalable SVE (`aarch64` `+sve`) or RVV (`riscv64` `+v`)
/// predicated `@lanes` kernel using `@llvm.get.active.lane.mask`,
/// `@llvm.masked.load`, and `@llvm.masked.store` (tail lanes are natively
/// predicated with zero scalar tail loop and zero out-of-bounds memory access!).
#[allow(clippy::too_many_arguments)]
pub fn emit_lanes_scalable_variant(
    func: &Function,
    plan: &LanesPlan,
    symbol: &str,
    scalar_body_sym: &str,
    isa: SimdIsa,
    triple: &str,
    opts: LanesOptions,
    attr_id: usize,
    emit_scalar_body: bool,
) -> Result<EmittedLanesVariant, String> {
    if !isa.is_scalable() {
        return Err(format!("expected SVE or RVV ISA, got {}", isa.name()));
    }
    let ret_elem = match plan.ret_elem {
        LaneLocalTy::Bool => VecElemTy::I8,
        LaneLocalTy::Val(v) => v,
    };
    let k = isa.base_lanes(ret_elem);
    let mut decls = BTreeSet::new();
    decls.insert("declare i64 @llvm.vscale.i64()".to_owned());
    let mask_intr = format!("llvm.get.active.lane.mask.nxv{k}i1.i64");
    decls.insert(format!(
        "declare <vscale x {k} x i1> @{mask_intr}(i64, i64)"
    ));

    let mut ir = String::with_capacity(2048);
    if emit_scalar_body {
        let sb = emit_lanes_scalar_body(func, plan, symbol, opts, attr_id, &mut decls)?;
        ir.push_str(&sb);
    }

    let p_params = (0..plan.param_elems.len())
        .map(|i| format!("ptr %in{i}"))
        .chain(["ptr %out".to_owned()])
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(
        ir,
        "\ndefine i32 @{symbol}(i32 %count, {p_params}) nounwind #{attr_id} {{\nentry:"
    );
    ir.push_str(&emit_lanes_guard(&plan.param_elems, plan.ret_elem, 0));
    let _ = writeln!(ir, "  %empty = icmp eq i32 %count, 0\n  br i1 %empty, label %done, label %prep\nprep:");
    let _ = writeln!(ir, "  %vscale = call i64 @llvm.vscale.i64()");
    let _ = writeln!(ir, "  %step = mul i64 %vscale, {k}");
    let _ = writeln!(ir, "  br label %loop\nloop:");
    let _ = writeln!(ir, "  %i = phi i64 [0, %prep], [%next, %commit]");
    let _ = writeln!(
        ir,
        "  %active = call <vscale x {k} x i1> @{mask_intr}(i64 %i, i64 %len64)"
    );
    for (pi, ty) in plan.param_elems.iter().enumerate() {
        let sty = ty.storage_llvm_ty();
        let svty = format!("<vscale x {k} x {sty}>");
        let sfx = if *ty == LaneLocalTy::Bool {
            "i8"
        } else {
            match ty {
                LaneLocalTy::Val(v) => v.llvm_vec_suffix(),
                LaneLocalTy::Bool => unreachable!(),
            }
        };
        let ld = format!("llvm.masked.load.nxv{k}{sfx}.p0");
        decls.insert(format!(
            "declare {svty} @{ld}(ptr, i32 immarg, <vscale x {k} x i1>, {svty})"
        ));
        let _ = writeln!(ir, "  %lp{pi} = getelementptr {sty}, ptr %in{pi}, i64 %i");
        let _ = writeln!(
            ir,
            "  %raw{pi} = call {svty} @{ld}(ptr %lp{pi}, i32 1, <vscale x {k} x i1> %active, {svty} zeroinitializer)"
        );
        if *ty == LaneLocalTy::Bool {
            let _ = writeln!(
                ir,
                "  %sv_in{pi} = icmp ne {svty} %raw{pi}, zeroinitializer"
            );
        } else {
            let _ = writeln!(ir, "  %sv_in{pi} = bitcast {svty} %raw{pi} to {svty}");
        }
    }

    let mut builder = ScalableBuilder {
        out: String::new(),
        decls: &mut decls,
        plan,
        k,
        strict_nan: opts.strict_nan,
        tmp: 0,
        trap_mask: None,
    };
    let (res, trap) = builder.lower_cfg(func, "%active")?;
    ir.push_str(&builder.out);
    let has_trap = trap.is_some();
    if let Some(tmask) = trap {
        let r_intr = format!("llvm.vector.reduce.or.nxv{k}i1");
        decls.insert(format!("declare i1 @{r_intr}(<vscale x {k} x i1>)"));
        let _ = writeln!(ir, "  %any_trap = call i1 @{r_intr}(<vscale x {k} x i1> {tmask})");
        let _ = writeln!(ir, "  br i1 %any_trap, label %trap_replay, label %commit\ncommit:");
    } else {
        let _ = writeln!(ir, "  br label %commit\ncommit:");
    }
    let out_sty = plan.ret_elem.storage_llvm_ty();
    let out_vty = format!("<vscale x {k} x {out_sty}>");
    let out_sfx = if plan.ret_elem == LaneLocalTy::Bool {
        "i8"
    } else {
        match plan.ret_elem {
            LaneLocalTy::Val(v) => v.llvm_vec_suffix(),
            LaneLocalTy::Bool => unreachable!(),
        }
    };
    let st = format!("llvm.masked.store.nxv{k}{out_sfx}.p0");
    decls.insert(format!(
        "declare void @{st}({out_vty}, ptr, i32 immarg, <vscale x {k} x i1>)"
    ));
    let _ = writeln!(ir, "  %op = getelementptr {out_sty}, ptr %out, i64 %i");
    if plan.ret_elem == LaneLocalTy::Bool {
        let _ = writeln!(ir, "  %rz = zext <vscale x {k} x i1> {res} to {out_vty}");
        let _ = writeln!(ir, "  call void @{st}({out_vty} %rz, ptr %op, i32 1, <vscale x {k} x i1> %active)");
    } else {
        let _ = writeln!(ir, "  call void @{st}({out_vty} {res}, ptr %op, i32 1, <vscale x {k} x i1> %active)");
    }
    let _ = writeln!(ir, "  %next = add i64 %i, %step");
    let _ = writeln!(ir, "  %more = icmp ult i64 %next, %len64");
    let _ = writeln!(ir, "  br i1 %more, label %loop, label %done");
    if has_trap {
        let _ = writeln!(ir, "trap_replay:\n  %rem64 = sub i64 %len64, %i\n  %rem32 = trunc i64 %rem64 to i32");
        for (pi, ty) in plan.param_elems.iter().enumerate() {
            let sty = ty.storage_llvm_ty();
            let _ = writeln!(ir, "  %ti{pi} = getelementptr {sty}, ptr %in{pi}, i64 %i");
        }
        let _ = writeln!(ir, "  %to = getelementptr {out_sty}, ptr %out, i64 %i");
        let targs = (0..plan.param_elems.len())
            .map(|i| format!("ptr %ti{i}"))
            .chain(["ptr %to".to_owned()])
            .collect::<Vec<_>>()
            .join(", ");
        let sb_name = if emit_scalar_body {
            format!("{symbol}_scalar_body")
        } else {
            scalar_body_sym.to_owned()
        };
        let _ = writeln!(
            ir,
            "  call void @{sb_name}(i32 %rem32, {targs})\n  ret i32 %count"
        );
    }
    let _ = writeln!(ir, "done:\n  ret i32 %count\n}}");

    let attr_group = format!(
        "attributes #{attr_id} = {{ \"target-cpu\"=\"{}\" \"target-features\"=\"{}\" }}",
        isa.llvm_target_cpu(triple),
        isa.llvm_target_features(triple)
    );
    Ok(EmittedLanesVariant {
        symbol: symbol.to_owned(),
        isa,
        lanes: k,
        ir,
        decls,
        attr_group,
    })
}

/// Emits a scalable ordered floating-point or integer sum reduction (`SVE` / `RVV`)
/// using `@llvm.vector.reduce.fadd` WITHOUT `reassoc` so hardware executes exact
/// left-to-right ordered summation (`fadda` on SVE / `vfredosum.vs` on RVV).
pub fn emit_scalable_ordered_sum(
    symbol: &str,
    elem: VecElemTy,
    isa: SimdIsa,
    triple: &str,
    attr_id: usize,
) -> Result<EmittedLanesVariant, String> {
    if !isa.is_scalable() {
        return Err(format!("expected SVE or RVV ISA, got {}", isa.name()));
    }
    let k = isa.base_lanes(elem);
    let sty = elem.llvm_ty();
    let vty = format!("<vscale x {k} x {sty}>");
    let sfx = elem.llvm_vec_suffix();
    let mut decls = BTreeSet::new();
    decls.insert("declare i64 @llvm.vscale.i64()".to_owned());
    let mask_intr = format!("llvm.get.active.lane.mask.nxv{k}i1.i64");
    decls.insert(format!("declare <vscale x {k} x i1> @{mask_intr}(i64, i64)"));
    let ld = format!("llvm.masked.load.nxv{k}{sfx}.p0");
    decls.insert(format!(
        "declare {vty} @{ld}(ptr, i32 immarg, <vscale x {k} x i1>, {vty})"
    ));
    let mut ir = String::new();
    let _ = writeln!(
        ir,
        "\ndefine {sty} @{symbol}(i32 %count, ptr %in) nounwind #{attr_id} {{\nentry:"
    );
    let identity = if elem.is_float() { "-0.0" } else { "0" };
    let _ = writeln!(ir, "  %empty = icmp sle i32 %count, 0\n  br i1 %empty, label %ret0, label %prep");
    let _ = writeln!(ir, "ret0:\n  ret {sty} {}\nprep:", elem.zero_lit());
    let _ = writeln!(ir, "  %len64 = zext i32 %count to i64");
    let _ = writeln!(ir, "  %vscale = call i64 @llvm.vscale.i64()");
    let _ = writeln!(ir, "  %step = mul i64 %vscale, {k}");
    let passthru = if elem.is_float() {
        splat_expr(&mut ir, sty, identity, k, "id_vec")
    } else {
        "zeroinitializer".to_owned()
    };
    let _ = writeln!(ir, "  br label %loop\nloop:");
    let _ = writeln!(ir, "  %i = phi i64 [0, %prep], [%next, %loop]");
    let _ = writeln!(ir, "  %acc = phi {sty} [{identity}, %prep], [%nacc, %loop]");
    let _ = writeln!(ir, "  %mask = call <vscale x {k} x i1> @{mask_intr}(i64 %i, i64 %len64)");
    let _ = writeln!(ir, "  %p = getelementptr {sty}, ptr %in, i64 %i");
    let _ = writeln!(
        ir,
        "  %v = call {vty} @{ld}(ptr %p, i32 1, <vscale x {k} x i1> %mask, {vty} {passthru})"
    );
    if elem.is_float() {
        let red = format!("llvm.vector.reduce.fadd.nxv{k}{sfx}");
        decls.insert(format!("declare {sty} @{red}({sty}, {vty})"));
        let _ = writeln!(ir, "  %nacc = call {sty} @{red}({sty} %acc, {vty} %v)");
    } else {
        let red = format!("llvm.vector.reduce.add.nxv{k}{sfx}");
        decls.insert(format!("declare {sty} @{red}({vty})"));
        let _ = writeln!(ir, "  %chunk = call {sty} @{red}({vty} %v)");
        let _ = writeln!(ir, "  %nacc = add {sty} %acc, %chunk");
    }
    let _ = writeln!(ir, "  %next = add i64 %i, %step\n  %more = icmp ult i64 %next, %len64");
    let _ = writeln!(ir, "  br i1 %more, label %loop, label %done\ndone:\n  ret {sty} %nacc\n}}");

    let attr_group = format!(
        "attributes #{attr_id} = {{ \"target-cpu\"=\"{}\" \"target-features\"=\"{}\" }}",
        isa.llvm_target_cpu(triple),
        isa.llvm_target_features(triple)
    );
    Ok(EmittedLanesVariant {
        symbol: symbol.to_owned(),
        isa,
        lanes: k,
        ir,
        decls,
        attr_group,
    })
}
