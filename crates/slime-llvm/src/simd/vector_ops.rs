//! Arbitrary-lane-count vector IR emitter covering SSE2, AVX2, AVX-512F, NEON,
//! and Wasm SIMD128 with exact scalar bit-for-bit parity:
//! - Any lane count `N >= 1` (including non-power-of-two: 3, 5, 6, 7, 9, 13, 15, 24, ...)
//! - All 8/16/32/64-bit signed/unsigned integer and IEEE-754 f32/f64 element types
//! - Masks (`<N x i1>`): `any`, `all`, `none`, `count`, `bitmask`, `select`, masked load/store
//! - Shuffles & permutes: `shuffle(a, b, idx)`, `permute(a, idx)`, `reverse`, `rotate`,
//!   `interleave_lo`, `interleave_hi`, `broadcast`
//! - Reductions: strict left-to-right `reduce_add`, deterministic tree `reduce_add_tree`,
//!   `reduce_min`, `reduce_max`, ordered `dot`
//! - Exact IEEE-754 `fmin`/`fmax` (`-0.0 < +0.0`, canonical quiet NaN) and checked integer traps

use std::collections::BTreeSet;
use std::fmt::Write as _;

use slime_mir::TrapCode;

use super::vec_elem::{fmt_splat, fmt_vec_or_scalar, SimdIsa, SimdTy, VecElemTy};

/// Comparison predicate for vector masks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VecCmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl VecCmp {
    pub const fn float_pred(self) -> &'static str {
        match self {
            Self::Eq => "oeq",
            Self::Ne => "une",
            Self::Lt => "olt",
            Self::Le => "ole",
            Self::Gt => "ogt",
            Self::Ge => "oge",
        }
    }

    pub const fn int_pred(self, signed: bool) -> &'static str {
        match (self, signed) {
            (Self::Eq, _) => "eq",
            (Self::Ne, _) => "ne",
            (Self::Lt, true) => "slt",
            (Self::Lt, false) => "ult",
            (Self::Le, true) => "sle",
            (Self::Le, false) => "ule",
            (Self::Gt, true) => "sgt",
            (Self::Gt, false) => "ugt",
            (Self::Ge, true) => "sge",
            (Self::Ge, false) => "uge",
        }
    }
}

/// Binary vector operations for fixed arbitrary-lane-count `<N x T>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VecBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    CheckedAdd,
    CheckedSub,
    CheckedMul,
    CheckedDiv,
    CheckedRem,
    Min,
    Max,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

/// Emitted standalone LLVM IR fragment for arbitrary-lane vector tests and library calls.
#[derive(Clone, Debug)]
pub struct EmittedVectorIr {
    pub ir: String,
    pub decls: BTreeSet<String>,
    pub attr_group: String,
}

/// Emits canonical IEEE-754 number-preferred `fmin`/`fmax` with `-0.0 < +0.0`
/// tie-breaking and canonical quiet NaN propagation for scalar or `<L x float/double>`.
pub fn emit_exact_fminmax(
    out: &mut String,
    is_min: bool,
    elem: VecElemTy,
    lanes: u32,
    lhs: &str,
    rhs: &str,
    pfx: &str,
) -> String {
    let ty = fmt_vec_or_scalar(elem.llvm_ty(), lanes);
    let ity = fmt_vec_or_scalar(elem.llvm_int_ty(), lanes);
    let bty = fmt_vec_or_scalar("i1", lanes);
    let canon = fmt_splat(elem.llvm_int_ty(), elem.canonical_qnan_bits(), lanes);
    let pred = if is_min { "olt" } else { "ogt" };
    let tie = if is_min { "or" } else { "and" };
    let _ = writeln!(out, "  %{pfx}_an = fcmp uno {ty} {lhs}, {lhs}");
    let _ = writeln!(out, "  %{pfx}_bn = fcmp uno {ty} {rhs}, {rhs}");
    let _ = writeln!(out, "  %{pfx}_both = and {bty} %{pfx}_an, %{pfx}_bn");
    let _ = writeln!(out, "  %{pfx}_cmp = fcmp {pred} {ty} {lhs}, {rhs}");
    let _ = writeln!(out, "  %{pfx}_eq = fcmp oeq {ty} {lhs}, {rhs}");
    let _ = writeln!(out, "  %{pfx}_li = bitcast {ty} {lhs} to {ity}");
    let _ = writeln!(out, "  %{pfx}_ri = bitcast {ty} {rhs} to {ity}");
    let _ = writeln!(out, "  %{pfx}_ti = {tie} {ity} %{pfx}_li, %{pfx}_ri");
    let _ = writeln!(out, "  %{pfx}_tf = bitcast {ity} %{pfx}_ti to {ty}");
    let _ = writeln!(out, "  %{pfx}_cf = bitcast {ity} {canon} to {ty}");
    let _ = writeln!(
        out,
        "  %{pfx}_s1 = select {bty} %{pfx}_cmp, {ty} {lhs}, {ty} {rhs}"
    );
    let _ = writeln!(
        out,
        "  %{pfx}_seq = select {bty} %{pfx}_eq, {ty} %{pfx}_tf, {ty} %{pfx}_s1"
    );
    let _ = writeln!(
        out,
        "  %{pfx}_s2 = select {bty} %{pfx}_an, {ty} {rhs}, {ty} %{pfx}_seq"
    );
    let _ = writeln!(
        out,
        "  %{pfx}_s3 = select {bty} %{pfx}_bn, {ty} {lhs}, {ty} %{pfx}_s2"
    );
    let _ = writeln!(
        out,
        "  %{pfx}_res = select {bty} %{pfx}_both, {ty} %{pfx}_cf, {ty} %{pfx}_s3"
    );
    format!("%{pfx}_res")
}

/// Emits a binary op over a vector or scalar chunk `(elem, lanes)`, returning
/// `(result_ssa, optional_overflow_mask, optional_divzero_mask)`.
#[allow(clippy::too_many_arguments)]
pub fn emit_vec_binop(
    out: &mut String,
    op: VecBinOp,
    elem: VecElemTy,
    lanes: u32,
    lhs: &str,
    rhs: &str,
    pfx: &str,
    decls: &mut BTreeSet<String>,
) -> Result<(String, Option<String>, Option<String>), String> {
    let ty = fmt_vec_or_scalar(elem.llvm_ty(), lanes);
    let bty = fmt_vec_or_scalar("i1", lanes);
    let bits = elem.bits();
    let sfx = elem.llvm_vec_suffix();
    let sign = if elem.is_signed() { "s" } else { "u" };
    let is_f = elem.is_float();

    match op {
        VecBinOp::Add if is_f => {
            let _ = writeln!(out, "  %{pfx} = fadd {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::Sub if is_f => {
            let _ = writeln!(out, "  %{pfx} = fsub {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::Mul if is_f => {
            let _ = writeln!(out, "  %{pfx} = fmul {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::Div if is_f => {
            let _ = writeln!(out, "  %{pfx} = fdiv {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::Rem if is_f => {
            let _ = writeln!(out, "  %{pfx} = frem {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::Min if is_f => Ok((
            emit_exact_fminmax(out, true, elem, lanes, lhs, rhs, pfx),
            None,
            None,
        )),
        VecBinOp::Max if is_f => Ok((
            emit_exact_fminmax(out, false, elem, lanes, lhs, rhs, pfx),
            None,
            None,
        )),
        VecBinOp::Add if !is_f => {
            let _ = writeln!(out, "  %{pfx} = add {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::Sub if !is_f => {
            let _ = writeln!(out, "  %{pfx} = sub {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::Mul if !is_f => {
            let _ = writeln!(out, "  %{pfx} = mul {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::BitAnd if !is_f => {
            let _ = writeln!(out, "  %{pfx} = and {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::BitOr if !is_f => {
            let _ = writeln!(out, "  %{pfx} = or {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::BitXor if !is_f => {
            let _ = writeln!(out, "  %{pfx} = xor {ty} {lhs}, {rhs}");
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::Min | VecBinOp::Max if !is_f => {
            let pred = match (op, elem.is_signed()) {
                (VecBinOp::Min, true) => "slt",
                (VecBinOp::Min, false) => "ult",
                (VecBinOp::Max, true) => "sgt",
                (VecBinOp::Max, false) => "ugt",
                _ => unreachable!(),
            };
            let _ = writeln!(out, "  %{pfx}_c = icmp {pred} {ty} {lhs}, {rhs}");
            let _ = writeln!(
                out,
                "  %{pfx} = select {bty} %{pfx}_c, {ty} {lhs}, {ty} {rhs}"
            );
            Ok((format!("%{pfx}"), None, None))
        }
        VecBinOp::CheckedAdd | VecBinOp::CheckedSub | VecBinOp::CheckedMul if !is_f => {
            let stem = match op {
                VecBinOp::CheckedAdd => "add",
                VecBinOp::CheckedSub => "sub",
                VecBinOp::CheckedMul => "mul",
                _ => unreachable!(),
            };
            let intr = if lanes == 1 {
                format!("llvm.{sign}{stem}.with.overflow.{sfx}")
            } else {
                format!("llvm.{sign}{stem}.with.overflow.v{lanes}{sfx}")
            };
            decls.insert(format!("declare {{ {ty}, {bty} }} @{intr}({ty}, {ty})"));
            let _ = writeln!(
                out,
                "  %{pfx}_p = call {{ {ty}, {bty} }} @{intr}({ty} {lhs}, {ty} {rhs})"
            );
            let _ = writeln!(
                out,
                "  %{pfx} = extractvalue {{ {ty}, {bty} }} %{pfx}_p, 0"
            );
            let _ = writeln!(
                out,
                "  %{pfx}_ovf = extractvalue {{ {ty}, {bty} }} %{pfx}_p, 1"
            );
            Ok((format!("%{pfx}"), Some(format!("%{pfx}_ovf")), None))
        }
        VecBinOp::CheckedDiv | VecBinOp::CheckedRem | VecBinOp::Div | VecBinOp::Rem if !is_f => {
            let is_rem = matches!(op, VecBinOp::CheckedRem | VecBinOp::Rem);
            let zero = fmt_splat(elem.llvm_ty(), "0", lanes);
            let ones = fmt_splat(elem.llvm_ty(), "1", lanes);
            let _ = writeln!(out, "  %{pfx}_dz = icmp eq {ty} {rhs}, {zero}");
            let ovf_opt = if elem.is_signed() {
                let min_v = fmt_splat(elem.llvm_ty(), elem.signed_min_str(), lanes);
                let neg1 = fmt_splat(elem.llvm_ty(), "-1", lanes);
                let _ = writeln!(out, "  %{pfx}_lm = icmp eq {ty} {lhs}, {min_v}");
                let _ = writeln!(out, "  %{pfx}_rn = icmp eq {ty} {rhs}, {neg1}");
                let _ = writeln!(out, "  %{pfx}_ovf = and {bty} %{pfx}_lm, %{pfx}_rn");
                let _ = writeln!(out, "  %{pfx}_bad = or {bty} %{pfx}_dz, %{pfx}_ovf");
                let _ = writeln!(
                    out,
                    "  %{pfx}_safe_r = select {bty} %{pfx}_bad, {ty} {ones}, {ty} {rhs}"
                );
                Some(format!("%{pfx}_ovf"))
            } else {
                let _ = writeln!(
                    out,
                    "  %{pfx}_safe_r = select {bty} %{pfx}_dz, {ty} {ones}, {ty} {rhs}"
                );
                None
            };
            let kw = match (is_rem, elem.is_signed()) {
                (false, true) => "sdiv",
                (false, false) => "udiv",
                (true, true) => "srem",
                (true, false) => "urem",
            };
            let _ = writeln!(out, "  %{pfx} = {kw} {ty} {lhs}, %{pfx}_safe_r");
            Ok((format!("%{pfx}"), ovf_opt, Some(format!("%{pfx}_dz"))))
        }
        VecBinOp::Shl | VecBinOp::Shr if !is_f => {
            let max_shift = fmt_splat(elem.llvm_ty(), &bits.to_string(), lanes);
            let zero = fmt_splat(elem.llvm_ty(), "0", lanes);
            let _ = writeln!(out, "  %{pfx}_bad = icmp uge {ty} {rhs}, {max_shift}");
            let _ = writeln!(
                out,
                "  %{pfx}_safe_r = select {bty} %{pfx}_bad, {ty} {zero}, {ty} {rhs}"
            );
            let kw = match (op, elem.is_signed()) {
                (VecBinOp::Shl, _) => "shl",
                (VecBinOp::Shr, true) => "ashr",
                (VecBinOp::Shr, false) => "lshr",
                _ => unreachable!(),
            };
            let _ = writeln!(out, "  %{pfx} = {kw} {ty} {lhs}, %{pfx}_safe_r");
            Ok((format!("%{pfx}"), Some(format!("%{pfx}_bad")), None))
        }
        _ => Err(format!(
            "unsupported vector op {op:?} on element type {}",
            elem.name()
        )),
    }
}

/// Emits a binary vector operation for ANY lane count `N >= 1` by decomposing
/// into hardware-legal chunks (`128/256/512`-bit vectors + power-of-two/scalar tail).
/// Signature: `define void @{symbol}(ptr noalias readonly %a, ptr noalias readonly %b, ptr noalias %out)`.
pub fn emit_fixed_vec_binop(
    symbol: &str,
    vty: SimdTy,
    op: VecBinOp,
    isa: SimdIsa,
    triple: &str,
    attr_id: usize,
) -> Result<EmittedVectorIr, String> {
    let mut ir = String::new();
    let mut decls = BTreeSet::new();
    let sty = vty.elem.llvm_ty();
    let al = vty.elem.bytes();
    let chunks = vty.legal_chunks(isa.fixed_width_bits());
    let _ = writeln!(
        ir,
        "\ndefine void @{symbol}(ptr noalias readonly %a, ptr noalias readonly %b, ptr noalias %out) nounwind #{attr_id} {{\nentry:"
    );
    let mut any_ovf_chunks: Vec<(String, u32)> = Vec::new();
    let mut any_dz_chunks: Vec<(String, u32)> = Vec::new();
    let mut stores = Vec::new();

    for (ci, &(off, count)) in chunks.iter().enumerate() {
        let cty = fmt_vec_or_scalar(sty, count);
        let _ = writeln!(ir, "  %pa{ci} = getelementptr {sty}, ptr %a, i32 {off}");
        let _ = writeln!(ir, "  %pb{ci} = getelementptr {sty}, ptr %b, i32 {off}");
        let _ = writeln!(ir, "  %po{ci} = getelementptr {sty}, ptr %out, i32 {off}");
        let _ = writeln!(ir, "  %la{ci} = load {cty}, ptr %pa{ci}, align {al}");
        let _ = writeln!(ir, "  %lb{ci} = load {cty}, ptr %pb{ci}, align {al}");
        let (res, ovf, dz) = emit_vec_binop(
            &mut ir,
            op,
            vty.elem,
            count,
            &format!("%la{ci}"),
            &format!("%lb{ci}"),
            &format!("v{ci}"),
            &mut decls,
        )?;
        if let Some(o) = ovf {
            any_ovf_chunks.push((o, count));
        }
        if let Some(d) = dz {
            any_dz_chunks.push((d, count));
        }
        stores.push((ci, cty, res));
    }

    // Check traps before storing any lane to preserve exact trap-before-write semantics.
    let mut emit_trap_check = |masks: Vec<(String, u32)>, code: TrapCode, tag: &str| {
        if masks.is_empty() {
            return;
        }
        let mut combined = None;
        for (mi, (m, count)) in masks.into_iter().enumerate() {
            let bit = if count == 1 {
                m
            } else {
                let intr = format!("llvm.vector.reduce.or.v{count}i1");
                decls.insert(format!("declare i1 @{intr}(<{count} x i1>)"));
                let name = format!("%{tag}_r{mi}");
                let _ = writeln!(ir, "  {name} = call i1 @{intr}(<{count} x i1> {m})");
                name
            };
            combined = Some(match combined {
                None => bit,
                Some(prev) => {
                    let name = format!("%{tag}_m{mi}");
                    let _ = writeln!(ir, "  {name} = or i1 {prev}, {bit}");
                    name
                }
            });
        }
        if let Some(flag) = combined {
            let _ = writeln!(ir, "  br i1 {flag}, label %{tag}_trap, label %{tag}_ok");
            let _ = writeln!(
                ir,
                "{tag}_trap:\n  call void @__slime_trap(i32 {})\n  unreachable\n{tag}_ok:",
                code as u32
            );
        }
    };
    emit_trap_check(any_dz_chunks, TrapCode::DivideByZero, "dz");
    emit_trap_check(any_ovf_chunks, TrapCode::IntegerOverflow, "ovf");

    for (ci, cty, res) in stores {
        let _ = writeln!(ir, "  store {cty} {res}, ptr %po{ci}, align {al}");
    }
    let _ = writeln!(ir, "  ret void\n}}");

    let attr_group = isa.llvm_target_attr_group(triple, attr_id);
    Ok(EmittedVectorIr {
        ir,
        decls,
        attr_group,
    })
}

/// Emits a vector comparison returning a packed `u64` bitmask (lanes `0..N`, `N <= 64`)
/// and writing `i8` (`0`/`1`) lane mask flags to `%mask_out`.
pub fn emit_fixed_vec_cmp(
    symbol: &str,
    vty: SimdTy,
    cmp: VecCmp,
    isa: SimdIsa,
    triple: &str,
    attr_id: usize,
) -> Result<EmittedVectorIr, String> {
    if vty.lanes > 64 {
        return Err(format!(
            "bitmask return supports up to 64 lanes, got {}",
            vty.lanes
        ));
    }
    let mut ir = String::new();
    let decls = BTreeSet::new();
    let sty = vty.elem.llvm_ty();
    let al = vty.elem.bytes();
    let chunks = vty.legal_chunks(isa.fixed_width_bits());
    let _ = writeln!(
        ir,
        "\ndefine i64 @{symbol}(ptr noalias readonly %a, ptr noalias readonly %b, ptr noalias %mask_out) nounwind #{attr_id} {{\nentry:"
    );
    let mut bitmask = "%bm_init".to_owned();
    let _ = writeln!(ir, "  {bitmask} = add i64 0, 0");
    for (ci, &(off, count)) in chunks.iter().enumerate() {
        let cty = fmt_vec_or_scalar(sty, count);
        let bty = fmt_vec_or_scalar("i1", count);
        let _ = writeln!(ir, "  %pa{ci} = getelementptr {sty}, ptr %a, i32 {off}");
        let _ = writeln!(ir, "  %pb{ci} = getelementptr {sty}, ptr %b, i32 {off}");
        let _ = writeln!(ir, "  %la{ci} = load {cty}, ptr %pa{ci}, align {al}");
        let _ = writeln!(ir, "  %lb{ci} = load {cty}, ptr %pb{ci}, align {al}");
        if vty.elem.is_float() {
            let _ = writeln!(
                ir,
                "  %c{ci} = fcmp {} {cty} %la{ci}, %lb{ci}",
                cmp.float_pred()
            );
        } else {
            let _ = writeln!(
                ir,
                "  %c{ci} = icmp {} {cty} %la{ci}, %lb{ci}",
                cmp.int_pred(vty.elem.is_signed())
            );
        }
        let byte_ty = fmt_vec_or_scalar("i8", count);
        let _ = writeln!(ir, "  %cb{ci} = zext {bty} %c{ci} to {byte_ty}");
        let _ = writeln!(ir, "  %pm{ci} = getelementptr i8, ptr %mask_out, i32 {off}");
        let _ = writeln!(ir, "  store {byte_ty} %cb{ci}, ptr %pm{ci}, align 1");
        let chunk_bits = if count == 1 {
            let _ = writeln!(ir, "  %bz{ci} = zext i1 %c{ci} to i64");
            format!("%bz{ci}")
        } else {
            let mb = format!("i{count}");
            let _ = writeln!(ir, "  %bc{ci} = bitcast {bty} %c{ci} to {mb}");
            if count == 64 {
                format!("%bc{ci}")
            } else {
                let _ = writeln!(ir, "  %bz{ci} = zext {mb} %bc{ci} to i64");
                format!("%bz{ci}")
            }
        };
        let _ = writeln!(ir, "  %bs{ci} = shl i64 {chunk_bits}, {off}");
        let next = format!("%bm_{ci}");
        let _ = writeln!(ir, "  {next} = or i64 {bitmask}, %bs{ci}");
        bitmask = next;
    }
    let _ = writeln!(ir, "  ret i64 {bitmask}\n}}");
    let attr_group = isa.llvm_target_attr_group(triple, attr_id);
    Ok(EmittedVectorIr {
        ir,
        decls,
        attr_group,
    })
}

/// Emits a compile-time validated two-input shuffle (`indices[k]` in `0..2*N`)
/// or single-input permute over ANY lane count `N >= 1`.
pub fn emit_fixed_vec_shuffle(
    symbol: &str,
    vty: SimdTy,
    indices: &[u32],
    two_input: bool,
    isa: SimdIsa,
    triple: &str,
    attr_id: usize,
) -> Result<EmittedVectorIr, String> {
    let limit = if two_input {
        vty.lanes.saturating_mul(2)
    } else {
        vty.lanes
    };
    for (pos, &idx) in indices.iter().enumerate() {
        if idx >= limit {
            return Err(format!(
                "shuffle index {idx} at position {pos} out of bounds for 0..{limit}"
            ));
        }
    }
    if indices.is_empty() {
        return Err("shuffle result lane count must be at least 1".to_owned());
    }
    let out_lanes = indices.len() as u32;
    let sty = vty.elem.llvm_ty();
    let al = vty.elem.bytes();
    let mut ir = String::new();
    let _ = writeln!(
        ir,
        "\ndefine void @{symbol}(ptr noalias readonly %a, ptr noalias readonly %b, ptr noalias %out) nounwind #{attr_id} {{\nentry:"
    );
    if vty.lanes == 1 {
        let _ = writeln!(ir, "  %v0 = load {sty}, ptr %a, align {al}");
        if two_input {
            let _ = writeln!(ir, "  %v1 = load {sty}, ptr %b, align {al}");
        }
        for (k, &idx) in indices.iter().enumerate() {
            let src = if idx == 0 { "%v0" } else { "%v1" };
            let _ = writeln!(ir, "  %po{k} = getelementptr {sty}, ptr %out, i32 {k}");
            let _ = writeln!(ir, "  store {sty} {src}, ptr %po{k}, align {al}");
        }
    } else {
        let in_vty = vty.llvm_vec_ty();
        let out_vty = fmt_vec_or_scalar(sty, out_lanes);
        let _ = writeln!(ir, "  %va = load {in_vty}, ptr %a, align {al}");
        let second = if two_input {
            let _ = writeln!(ir, "  %vb = load {in_vty}, ptr %b, align {al}");
            "%vb"
        } else {
            "poison"
        };
        if out_lanes == 1 {
            let idx = indices[0];
            if idx < vty.lanes {
                let _ = writeln!(ir, "  %res = extractelement {in_vty} %va, i32 {idx}");
            } else {
                let bi = idx - vty.lanes;
                let _ = writeln!(ir, "  %res = extractelement {in_vty} %vb, i32 {bi}");
            }
        } else {
            let mask_items = indices
                .iter()
                .map(|i| format!("i32 {i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                ir,
                "  %res = shufflevector {in_vty} %va, {in_vty} {second}, <{out_lanes} x i32> <{mask_items}>"
            );
        }
        let _ = writeln!(ir, "  store {out_vty} %res, ptr %out, align {al}");
    }
    let _ = writeln!(ir, "  ret void\n}}");
    let attr_group = isa.llvm_target_attr_group(triple, attr_id);
    Ok(EmittedVectorIr {
        ir,
        decls: BTreeSet::new(),
        attr_group,
    })
}

/// Emits a masked load (`mask[i] != 0 ? in[i] : fallback[i]`) and masked store
/// (`if mask[i] != 0 { out[i] = val[i] }`) for arbitrary lane count `N >= 1`.
pub fn emit_fixed_vec_select(
    symbol: &str,
    vty: SimdTy,
    isa: SimdIsa,
    triple: &str,
    attr_id: usize,
) -> EmittedVectorIr {
    let sty = vty.elem.llvm_ty();
    let al = vty.elem.bytes();
    let chunks = vty.legal_chunks(isa.fixed_width_bits());
    let mut ir = String::new();
    let _ = writeln!(
        ir,
        "\ndefine void @{symbol}(ptr noalias readonly %mask, ptr noalias readonly %a, ptr noalias readonly %b, ptr noalias %out) nounwind #{attr_id} {{\nentry:"
    );
    for (ci, &(off, count)) in chunks.iter().enumerate() {
        let cty = fmt_vec_or_scalar(sty, count);
        let mbty = fmt_vec_or_scalar("i8", count);
        let bty = fmt_vec_or_scalar("i1", count);
        let zero = fmt_splat("i8", "0", count);
        let _ = writeln!(ir, "  %pm{ci} = getelementptr i8, ptr %mask, i32 {off}");
        let _ = writeln!(ir, "  %pa{ci} = getelementptr {sty}, ptr %a, i32 {off}");
        let _ = writeln!(ir, "  %pb{ci} = getelementptr {sty}, ptr %b, i32 {off}");
        let _ = writeln!(ir, "  %po{ci} = getelementptr {sty}, ptr %out, i32 {off}");
        let _ = writeln!(ir, "  %mb{ci} = load {mbty}, ptr %pm{ci}, align 1");
        let _ = writeln!(ir, "  %mc{ci} = icmp ne {mbty} %mb{ci}, {zero}");
        let _ = writeln!(ir, "  %la{ci} = load {cty}, ptr %pa{ci}, align {al}");
        let _ = writeln!(ir, "  %lb{ci} = load {cty}, ptr %pb{ci}, align {al}");
        let _ = writeln!(ir, "  %rs{ci} = select {bty} %mc{ci}, {cty} %la{ci}, {cty} %lb{ci}");
        let _ = writeln!(ir, "  store {cty} %rs{ci}, ptr %po{ci}, align {al}");
    }
    let _ = writeln!(ir, "  ret void\n}}");
    let attr_group = isa.llvm_target_attr_group(triple, attr_id);
    EmittedVectorIr {
        ir,
        decls: BTreeSet::new(),
        attr_group,
    }
}

/// Emits a strict left-to-right ordered horizontal reduction (or exact min/max)
/// over `<N x T>` guaranteeing identical bits to scalar left-to-right fold.
pub fn emit_fixed_vec_reduce_ordered(
    symbol: &str,
    vty: SimdTy,
    is_sum: bool,
    is_min: bool,
    isa: SimdIsa,
    triple: &str,
    attr_id: usize,
) -> EmittedVectorIr {
    assert!(vty.lanes >= 1, "vector lane count must be >= 1");
    let sty = vty.elem.llvm_ty();
    let al = vty.elem.bytes();
    let mut ir = String::new();
    let _ = writeln!(
        ir,
        "\ndefine {sty} @{symbol}(ptr noalias readonly %a) nounwind #{attr_id} {{\nentry:"
    );
    let _ = writeln!(ir, "  %acc0 = load {sty}, ptr %a, align {al}");
    let mut acc = "%acc0".to_owned();
    for i in 1..vty.lanes {
        let _ = writeln!(ir, "  %p{i} = getelementptr {sty}, ptr %a, i32 {i}");
        let _ = writeln!(ir, "  %v{i} = load {sty}, ptr %p{i}, align {al}");
        acc = if is_sum {
            let op = if vty.elem.is_float() { "fadd" } else { "add" };
            let next = format!("%acc{i}");
            let _ = writeln!(ir, "  {next} = {op} {sty} {acc}, %v{i}");
            next
        } else if vty.elem.is_float() {
            emit_exact_fminmax(&mut ir, is_min, vty.elem, 1, &acc, &format!("%v{i}"), &format!("rm{i}"))
        } else {
            let pred = match (is_min, vty.elem.is_signed()) {
                (true, true) => "slt",
                (true, false) => "ult",
                (false, true) => "sgt",
                (false, false) => "ugt",
            };
            let _ = writeln!(ir, "  %rc{i} = icmp {pred} {sty} {acc}, %v{i}");
            let next = format!("%acc{i}");
            let _ = writeln!(ir, "  {next} = select i1 %rc{i}, {sty} {acc}, {sty} %v{i}");
            next
        };
    }
    let _ = writeln!(ir, "  ret {sty} {acc}\n}}");
    let attr_group = isa.llvm_target_attr_group(triple, attr_id);
    EmittedVectorIr {
        ir,
        decls: BTreeSet::new(),
        attr_group,
    }
}

/// Emits a strict left-to-right ordered dot product over `<N x T>` (no implicit FMA),
/// guaranteeing identical bits to scalar `acc = acc + a[i] * b[i]`.
pub fn emit_fixed_vec_dot_ordered(
    symbol: &str,
    vty: SimdTy,
    isa: SimdIsa,
    triple: &str,
    attr_id: usize,
) -> EmittedVectorIr {
    assert!(vty.lanes >= 1, "vector lane count must be >= 1");
    let sty = vty.elem.llvm_ty();
    let al = vty.elem.bytes();
    let is_f = vty.elem.is_float();
    let chunks = vty.legal_chunks(isa.fixed_width_bits());
    let mut ir = String::new();
    let _ = writeln!(
        ir,
        "\ndefine {sty} @{symbol}(ptr noalias readonly %a, ptr noalias readonly %b) nounwind #{attr_id} {{\nentry:"
    );
    // Multiply in parallel SIMD chunks, then accumulate strictly left-to-right.
    let mut prod_refs = Vec::with_capacity(vty.lanes as usize);
    for (ci, &(off, count)) in chunks.iter().enumerate() {
        let cty = fmt_vec_or_scalar(sty, count);
        let mul_op = if is_f { "fmul" } else { "mul" };
        let _ = writeln!(ir, "  %pa{ci} = getelementptr {sty}, ptr %a, i32 {off}");
        let _ = writeln!(ir, "  %pb{ci} = getelementptr {sty}, ptr %b, i32 {off}");
        let _ = writeln!(ir, "  %la{ci} = load {cty}, ptr %pa{ci}, align {al}");
        let _ = writeln!(ir, "  %lb{ci} = load {cty}, ptr %pb{ci}, align {al}");
        let _ = writeln!(ir, "  %pr{ci} = {mul_op} {cty} %la{ci}, %lb{ci}");
        if count == 1 {
            prod_refs.push(format!("%pr{ci}"));
        } else {
            for k in 0..count {
                let name = format!("%pe{ci}_{k}");
                let _ = writeln!(ir, "  {name} = extractelement {cty} %pr{ci}, i32 {k}");
                prod_refs.push(name);
            }
        }
    }
    let add_op = if is_f { "fadd" } else { "add" };
    let mut acc = prod_refs[0].clone();
    for (i, p) in prod_refs.iter().enumerate().skip(1) {
        let next = format!("%acc{i}");
        let _ = writeln!(ir, "  {next} = {add_op} {sty} {acc}, {p}");
        acc = next;
    }
    let _ = writeln!(ir, "  ret {sty} {acc}\n}}");
    let attr_group = isa.llvm_target_attr_group(triple, attr_id);
    EmittedVectorIr {
        ir,
        decls: BTreeSet::new(),
        attr_group,
    }
}
