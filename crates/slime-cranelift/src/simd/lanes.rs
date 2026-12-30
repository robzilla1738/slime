//! Cranelift IR lowering for arbitrary-lane-count SIMD vectors (chunked to native
//! 128-bit Cranelift vector types + scalar tail) and predicated `@lanes` kernels.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, InstBuilder, MemFlagsData, Type as ClType, Value as ClValue,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::JITModule;
use cranelift_module::{FuncId as ClFuncId, Linkage, Module as ClModule};
use slime_mir::{
    BinOp, BlockId, CastKind, ConstValue, Function, Operand, Rvalue, Statement, Terminator,
    TrapCode, Type, UnOp,
};

use crate::lower::unified_signature;
use crate::trampoline::CTX_TRAP_CODE_OFF;

/// Scalar element types supported by the Cranelift SIMD kernel compiler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CraneliftSimdElem {
    /// Signed 8-bit integer (`i8`).
    I8,
    /// Unsigned 8-bit integer (`u8`).
    U8,
    /// Signed 16-bit integer (`i16`).
    I16,
    /// Unsigned 16-bit integer (`u16`).
    U16,
    /// Signed 32-bit integer (`i32`).
    I32,
    /// Unsigned 32-bit integer (`u32`).
    U32,
    /// Signed 64-bit integer (`i64`).
    I64,
    /// Unsigned 64-bit integer (`u64`).
    U64,
    /// IEEE-754 binary32 (`f32`).
    F32,
    /// IEEE-754 binary64 (`f64`).
    F64,
}

impl CraneliftSimdElem {
    /// Maps a MIR scalar type to a [`CraneliftSimdElem`].
    pub fn from_mir(ty: &Type) -> Option<Self> {
        match ty {
            Type::I32 => Some(Self::I32),
            Type::U32 => Some(Self::U32),
            Type::I64 => Some(Self::I64),
            Type::U64 => Some(Self::U64),
            Type::F32 => Some(Self::F32),
            Type::F64 => Some(Self::F64),
            _ => None,
        }
    }

    /// Element width in bits.
    pub const fn bits(self) -> u32 {
        match self {
            Self::I8 | Self::U8 => 8,
            Self::I16 | Self::U16 => 16,
            Self::I32 | Self::U32 | Self::F32 => 32,
            Self::I64 | Self::U64 | Self::F64 => 64,
        }
    }

    /// Element size in bytes.
    pub const fn bytes(self) -> u32 {
        self.bits() / 8
    }

    /// Returns `true` for IEEE floating-point lanes.
    pub const fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    /// Returns `true` for integer lanes.
    pub const fn is_int(self) -> bool {
        !self.is_float()
    }

    /// Returns `true` for signed integer lanes.
    pub const fn is_signed(self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::I32 | Self::I64)
    }

    /// Native 128-bit Cranelift vector type for this element.
    pub const fn vec128_ty(self) -> ClType {
        match self {
            Self::I8 | Self::U8 => types::I8X16,
            Self::I16 | Self::U16 => types::I16X8,
            Self::I32 | Self::U32 => types::I32X4,
            Self::I64 | Self::U64 => types::I64X2,
            Self::F32 => types::F32X4,
            Self::F64 => types::F64X2,
        }
    }

    /// Matching integer bit-carrier 128-bit vector type (for masks and `bitselect`).
    pub const fn mask128_ty(self) -> ClType {
        match self.bits() {
            8 => types::I8X16,
            16 => types::I16X8,
            32 => types::I32X4,
            _ => types::I64X2,
        }
    }

    /// Scalar Cranelift type for tail lanes.
    pub const fn scalar_ty(self) -> ClType {
        match self {
            Self::I8 | Self::U8 => types::I8,
            Self::I16 | Self::U16 => types::I16,
            Self::I32 | Self::U32 => types::I32,
            Self::I64 | Self::U64 => types::I64,
            Self::F32 => types::F32,
            Self::F64 => types::F64,
        }
    }

    /// Matching scalar integer carrier type (`i8`/`i16`/`i32`/`i64`).
    pub const fn int_scalar_ty(self) -> ClType {
        match self.bits() {
            8 => types::I8,
            16 => types::I16,
            32 => types::I32,
            _ => types::I64,
        }
    }

    /// Number of lanes per native 128-bit SIMD register.
    pub const fn lanes_per_128(self) -> u32 {
        128 / self.bits()
    }
}

/// Arbitrary-lane-count vector descriptor for Cranelift SIMD compilation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CraneliftSimdTy {
    /// Element scalar type.
    pub elem: CraneliftSimdElem,
    /// Lane count (`>= 1`, including non-power-of-two widths).
    pub lanes: u32,
}

impl CraneliftSimdTy {
    /// Validates and constructs a [`CraneliftSimdTy`].
    pub fn new(elem: CraneliftSimdElem, lanes: u32) -> Result<Self, LanesKernelError> {
        if lanes == 0 {
            return Err(LanesKernelError(
                "vector lane count must be at least 1".to_owned(),
            ));
        }
        Ok(Self { elem, lanes })
    }
}

/// Vector binary operations supported by [`compile_vec_binop_kernel`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanesVecBinOp {
    /// Wrapping integer or IEEE-754 float addition.
    Add,
    /// Wrapping integer or IEEE-754 float subtraction.
    Sub,
    /// Wrapping integer or IEEE-754 float multiplication.
    Mul,
    /// IEEE-754 float division.
    Div,
    /// Bitwise AND (integers).
    BitAnd,
    /// Bitwise OR (integers).
    BitOr,
    /// Bitwise XOR (integers).
    BitXor,
    /// Minimum (IEEE-754 exact `-0.0 < +0.0` and canonical qNaN for floats).
    Min,
    /// Maximum (IEEE-754 exact `-0.0 < +0.0` and canonical qNaN for floats).
    Max,
}

/// Error returned when a MIR function or vector spec cannot be lowered to Cranelift SIMD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanesKernelError(pub String);

impl std::fmt::Display for LanesKernelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LanesKernelError {}

/// Compiles a fixed arbitrary-lane-count binary vector kernel `out[0..N] = a[0..N] op b[0..N]`.
///
/// Unified JIT argument slots (`args: *const u64`):
/// `[a_ptr, b_ptr, out_ptr]`. Returns `0` on success.
pub fn compile_vec_binop_kernel(
    jit: &mut JITModule,
    fb_ctx: &mut FunctionBuilderContext,
    name: &str,
    vty: CraneliftSimdTy,
    op: LanesVecBinOp,
) -> Result<ClFuncId, LanesKernelError> {
    if vty.lanes == 0 {
        return Err(LanesKernelError("lane count must be >= 1".to_owned()));
    }
    let sig = unified_signature(jit);
    let func_id = jit
        .declare_function(name, Linkage::Export, &sig)
        .map_err(|e| LanesKernelError(format!("declare `{name}` failed: {e}")))?;
    let mut ctx = jit.make_context();
    ctx.func.signature = sig;
    let ptr_ty = jit.target_config().pointer_type();
    let elem = vty.elem;
    let vec_n = elem.lanes_per_128();
    let v_cl = elem.vec128_ty();
    let s_cl = elem.scalar_ty();
    let stride = elem.bytes() as i32;

    {
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);
        let args_ptr = b.block_params(entry)[1];
        let mem = MemFlagsData::new();
        let a_ptr = b.ins().load(ptr_ty, mem, args_ptr, 0);
        let b_ptr = b.ins().load(ptr_ty, mem, args_ptr, 8);
        let o_ptr = b.ins().load(ptr_ty, mem, args_ptr, 16);

        let mut i = 0u32;
        while i + vec_n <= vty.lanes {
            let off = (i as i32) * stride;
            let va = b.ins().load(v_cl, mem, a_ptr, off);
            let vb = b.ins().load(v_cl, mem, b_ptr, off);
            let vr = emit_cl_vec_binop(&mut b, op, elem, v_cl, va, vb)?;
            b.ins().store(mem, vr, o_ptr, off);
            i += vec_n;
        }
        while i < vty.lanes {
            let off = (i as i32) * stride;
            let sa = b.ins().load(s_cl, mem, a_ptr, off);
            let sb = b.ins().load(s_cl, mem, b_ptr, off);
            let sr = emit_cl_scalar_binop(&mut b, op, elem, sa, sb)?;
            b.ins().store(mem, sr, o_ptr, off);
            i += 1;
        }
        let ok = b.ins().iconst(types::I32, 0);
        b.ins().return_(&[ok]);
        b.finalize(jit.target_config());
    }

    jit.define_function(func_id, &mut ctx).map_err(|e| {
        let mut msg = format!("define `{name}` failed: {e}");
        if let Err(ver) = cranelift_codegen::verify_function(&ctx.func, jit.isa().flags()) {
            msg.push_str(&format!("\n{ver}\n{}", ctx.func.display()));
        }
        LanesKernelError(msg)
    })?;
    jit.clear_context(&mut ctx);
    Ok(func_id)
}

/// Compiles a bounds-checked arbitrary-lane-count two-input shuffle or permute kernel.
///
/// Unified JIT argument slots (`args: *const u64`):
/// `[a_ptr, b_ptr, out_ptr]`.
pub fn compile_vec_shuffle_kernel(
    jit: &mut JITModule,
    fb_ctx: &mut FunctionBuilderContext,
    name: &str,
    vty: CraneliftSimdTy,
    indices: &[u32],
    two_input: bool,
) -> Result<ClFuncId, LanesKernelError> {
    if vty.lanes == 0 || indices.is_empty() {
        return Err(LanesKernelError(
            "shuffle requires non-zero input and output lanes".to_owned(),
        ));
    }
    let limit = if two_input {
        vty.lanes.saturating_mul(2)
    } else {
        vty.lanes
    };
    for (pos, &idx) in indices.iter().enumerate() {
        if idx >= limit {
            return Err(LanesKernelError(format!(
                "shuffle index {idx} at {pos} out of bounds for 0..{limit}"
            )));
        }
    }
    let sig = unified_signature(jit);
    let func_id = jit
        .declare_function(name, Linkage::Export, &sig)
        .map_err(|e| LanesKernelError(format!("declare `{name}` failed: {e}")))?;
    let mut ctx = jit.make_context();
    ctx.func.signature = sig;
    let ptr_ty = jit.target_config().pointer_type();
    let s_cl = vty.elem.scalar_ty();
    let stride = vty.elem.bytes() as i32;

    {
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);
        let args_ptr = b.block_params(entry)[1];
        let mem = MemFlagsData::new();
        let a_ptr = b.ins().load(ptr_ty, mem, args_ptr, 0);
        let b_ptr = b.ins().load(ptr_ty, mem, args_ptr, 8);
        let o_ptr = b.ins().load(ptr_ty, mem, args_ptr, 16);

        let mut loaded = Vec::with_capacity(indices.len());
        for &idx in indices {
            let (src, src_lane) = if idx < vty.lanes {
                (a_ptr, idx)
            } else {
                (b_ptr, idx - vty.lanes)
            };
            loaded.push(b.ins().load(s_cl, mem, src, (src_lane as i32) * stride));
        }
        for (out_i, v) in loaded.into_iter().enumerate() {
            b.ins().store(mem, v, o_ptr, (out_i as i32) * stride);
        }
        let ok = b.ins().iconst(types::I32, 0);
        b.ins().return_(&[ok]);
        b.finalize(jit.target_config());
    }

    jit.define_function(func_id, &mut ctx).map_err(|e| {
        let mut msg = format!("define `{name}` failed: {e}");
        if let Err(ver) = cranelift_codegen::verify_function(&ctx.func, jit.isa().flags()) {
            msg.push_str(&format!("\n{ver}\n{}", ctx.func.display()));
        }
        LanesKernelError(msg)
    })?;
    jit.clear_context(&mut ctx);
    Ok(func_id)
}

fn emit_cl_fminmax_vec(
    b: &mut FunctionBuilder<'_>,
    is_min: bool,
    elem: CraneliftSimdElem,
    lhs: ClValue,
    rhs: ClValue,
) -> ClValue {
    let v_cl = elem.vec128_ty();
    let i_cl = elem.mask128_ty();
    let s_i = elem.int_scalar_ty();
    let qnan_bits: i64 = if elem == CraneliftSimdElem::F32 {
        0x7fc0_0000_u32 as i64
    } else {
        0x7ff8_0000_0000_0000_u64 as i64
    };
    let qnan_s = b.ins().iconst(s_i, qnan_bits);
    let qnan_v = b.ins().splat(i_cl, qnan_s);
    let an = b.ins().fcmp(FloatCC::NotEqual, lhs, lhs);
    let bn = b.ins().fcmp(FloatCC::NotEqual, rhs, rhs);
    let both = b.ins().band(an, bn);
    let cmp_cc = if is_min {
        FloatCC::LessThan
    } else {
        FloatCC::GreaterThan
    };
    let cmp = b.ins().fcmp(cmp_cc, lhs, rhs);
    let eq = b.ins().fcmp(FloatCC::Equal, lhs, rhs);
    let li = b.ins().bitcast(i_cl, MemFlagsData::new(), lhs);
    let ri = b.ins().bitcast(i_cl, MemFlagsData::new(), rhs);
    let ti = if is_min {
        b.ins().bor(li, ri)
    } else {
        b.ins().band(li, ri)
    };
    let s1 = b.ins().bitselect(cmp, li, ri);
    let seq = b.ins().bitselect(eq, ti, s1);
    let s2 = b.ins().bitselect(an, ri, seq);
    let s3 = b.ins().bitselect(bn, li, s2);
    let res_i = b.ins().bitselect(both, qnan_v, s3);
    b.ins().bitcast(v_cl, MemFlagsData::new(), res_i)
}

fn emit_cl_fminmax_scalar(
    b: &mut FunctionBuilder<'_>,
    is_min: bool,
    elem: CraneliftSimdElem,
    lhs: ClValue,
    rhs: ClValue,
) -> ClValue {
    let s_cl = elem.scalar_ty();
    let s_i = elem.int_scalar_ty();
    let qnan_bits: i64 = if elem == CraneliftSimdElem::F32 {
        0x7fc0_0000_u32 as i64
    } else {
        0x7ff8_0000_0000_0000_u64 as i64
    };
    let qnan_i = b.ins().iconst(s_i, qnan_bits);
    let cf = b.ins().bitcast(s_cl, MemFlagsData::new(), qnan_i);
    let an = b.ins().fcmp(FloatCC::NotEqual, lhs, lhs);
    let bn = b.ins().fcmp(FloatCC::NotEqual, rhs, rhs);
    let both = b.ins().band(an, bn);
    let cmp_cc = if is_min {
        FloatCC::LessThan
    } else {
        FloatCC::GreaterThan
    };
    let cmp = b.ins().fcmp(cmp_cc, lhs, rhs);
    let eq = b.ins().fcmp(FloatCC::Equal, lhs, rhs);
    let li = b.ins().bitcast(s_i, MemFlagsData::new(), lhs);
    let ri = b.ins().bitcast(s_i, MemFlagsData::new(), rhs);
    let ti = if is_min {
        b.ins().bor(li, ri)
    } else {
        b.ins().band(li, ri)
    };
    let tf = b.ins().bitcast(s_cl, MemFlagsData::new(), ti);
    let s1 = b.ins().select(cmp, lhs, rhs);
    let seq = b.ins().select(eq, tf, s1);
    let s2 = b.ins().select(an, rhs, seq);
    let s3 = b.ins().select(bn, lhs, s2);
    b.ins().select(both, cf, s3)
}

fn emit_cl_vec_binop(
    b: &mut FunctionBuilder<'_>,
    op: LanesVecBinOp,
    elem: CraneliftSimdElem,
    v_cl: ClType,
    lhs: ClValue,
    rhs: ClValue,
) -> Result<ClValue, LanesKernelError> {
    let is_f = elem.is_float();
    Ok(match op {
        LanesVecBinOp::Add if is_f => b.ins().fadd(lhs, rhs),
        LanesVecBinOp::Sub if is_f => b.ins().fsub(lhs, rhs),
        LanesVecBinOp::Mul if is_f => b.ins().fmul(lhs, rhs),
        LanesVecBinOp::Div if is_f => b.ins().fdiv(lhs, rhs),
        LanesVecBinOp::Min if is_f => emit_cl_fminmax_vec(b, true, elem, lhs, rhs),
        LanesVecBinOp::Max if is_f => emit_cl_fminmax_vec(b, false, elem, lhs, rhs),
        LanesVecBinOp::Add if !is_f => b.ins().iadd(lhs, rhs),
        LanesVecBinOp::Sub if !is_f => b.ins().isub(lhs, rhs),
        LanesVecBinOp::Mul if !is_f => b.ins().imul(lhs, rhs),
        LanesVecBinOp::BitAnd if !is_f => b.ins().band(lhs, rhs),
        LanesVecBinOp::BitOr if !is_f => b.ins().bor(lhs, rhs),
        LanesVecBinOp::BitXor if !is_f => b.ins().bxor(lhs, rhs),
        LanesVecBinOp::Min | LanesVecBinOp::Max if !is_f => {
            let cc = match (op, elem.is_signed()) {
                (LanesVecBinOp::Min, true) => IntCC::SignedLessThan,
                (LanesVecBinOp::Min, false) => IntCC::UnsignedLessThan,
                (LanesVecBinOp::Max, true) => IntCC::SignedGreaterThan,
                (LanesVecBinOp::Max, false) => IntCC::UnsignedGreaterThan,
                _ => unreachable!(),
            };
            let mask = b.ins().icmp(cc, lhs, rhs);
            let _ = v_cl;
            b.ins().bitselect(mask, lhs, rhs)
        }
        other => {
            return Err(LanesKernelError(format!(
                "unsupported Cranelift vector op {other:?} on {elem:?}"
            )));
        }
    })
}

fn emit_cl_scalar_binop(
    b: &mut FunctionBuilder<'_>,
    op: LanesVecBinOp,
    elem: CraneliftSimdElem,
    lhs: ClValue,
    rhs: ClValue,
) -> Result<ClValue, LanesKernelError> {
    let is_f = elem.is_float();
    Ok(match op {
        LanesVecBinOp::Add if is_f => b.ins().fadd(lhs, rhs),
        LanesVecBinOp::Sub if is_f => b.ins().fsub(lhs, rhs),
        LanesVecBinOp::Mul if is_f => b.ins().fmul(lhs, rhs),
        LanesVecBinOp::Div if is_f => b.ins().fdiv(lhs, rhs),
        LanesVecBinOp::Min if is_f => emit_cl_fminmax_scalar(b, true, elem, lhs, rhs),
        LanesVecBinOp::Max if is_f => emit_cl_fminmax_scalar(b, false, elem, lhs, rhs),
        LanesVecBinOp::Add if !is_f => b.ins().iadd(lhs, rhs),
        LanesVecBinOp::Sub if !is_f => b.ins().isub(lhs, rhs),
        LanesVecBinOp::Mul if !is_f => b.ins().imul(lhs, rhs),
        LanesVecBinOp::BitAnd if !is_f => b.ins().band(lhs, rhs),
        LanesVecBinOp::BitOr if !is_f => b.ins().bor(lhs, rhs),
        LanesVecBinOp::BitXor if !is_f => b.ins().bxor(lhs, rhs),
        LanesVecBinOp::Min | LanesVecBinOp::Max if !is_f => {
            let cc = match (op, elem.is_signed()) {
                (LanesVecBinOp::Min, true) => IntCC::SignedLessThan,
                (LanesVecBinOp::Min, false) => IntCC::UnsignedLessThan,
                (LanesVecBinOp::Max, true) => IntCC::SignedGreaterThan,
                (LanesVecBinOp::Max, false) => IntCC::UnsignedGreaterThan,
                _ => unreachable!(),
            };
            let mask = b.ins().icmp(cc, lhs, rhs);
            b.ins().select(mask, lhs, rhs)
        }
        other => {
            return Err(LanesKernelError(format!(
                "unsupported Cranelift scalar op {other:?} on {elem:?}"
            )));
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClLaneTy {
    Bool,
    Val(CraneliftSimdElem),
}

impl ClLaneTy {
    fn from_mir(ty: &Type) -> Option<Self> {
        match ty {
            Type::Bool => Some(Self::Bool),
            other => CraneliftSimdElem::from_mir(other).map(Self::Val),
        }
    }

    fn mem_bytes(self) -> u32 {
        match self {
            Self::Bool => 1,
            Self::Val(v) => v.bytes(),
        }
    }
}

type LanesCfg = (Vec<BlockId>, BTreeMap<BlockId, Vec<BlockId>>);

fn topo_sort_cfg(func: &Function) -> Result<LanesCfg, LanesKernelError> {
    let n = func.blocks.len();
    let mut preds: BTreeMap<BlockId, Vec<BlockId>> = BTreeMap::new();
    let mut indeg = vec![0usize; n];
    for bb in &func.blocks {
        preds.entry(bb.id).or_default();
        let mut seen = BTreeSet::new();
        for s in bb.terminator.successors() {
            if s.index() >= n {
                return Err(LanesKernelError("successor block out of bounds".to_owned()));
            }
            if seen.insert(s) {
                preds.entry(s).or_default().push(bb.id);
                indeg[s.index()] += 1;
            }
        }
    }
    let mut q = VecDeque::new();
    for bb in &func.blocks {
        if indeg[bb.id.index()] == 0 {
            q.push_back(bb.id);
        }
    }
    let mut topo = Vec::with_capacity(n);
    while let Some(bid) = q.pop_front() {
        topo.push(bid);
        let mut seen = BTreeSet::new();
        for s in func.blocks[bid.index()].terminator.successors() {
            if seen.insert(s) {
                indeg[s.index()] -= 1;
                if indeg[s.index()] == 0 {
                    q.push_back(s);
                }
            }
        }
    }
    if topo.len() != n {
        return Err(LanesKernelError(
            "`@lanes` CFG contains a cycle; only acyclic branches are if-converted".to_owned(),
        ));
    }
    let mut reach = BTreeSet::new();
    let mut stack = vec![func.entry_block];
    while let Some(b) = stack.pop() {
        if reach.insert(b) {
            for s in func.blocks[b.index()].terminator.successors() {
                stack.push(s);
            }
        }
    }
    topo.retain(|b| reach.contains(b));
    for ps in preds.values_mut() {
        ps.retain(|p| reach.contains(p));
    }
    Ok((topo, preds))
}

/// Compiles a predicated `@lanes` kernel directly into Cranelift native JIT code
/// using 128-bit hardware vector instructions (`F32X4`/`I32X4` or `F64X2`/`I64X2`)
/// plus scalar tail handling for `count % lanes != 0`.
///
/// Unified JIT argument slots (`args: *const u64`):
/// `[count, in0_ptr, in1_ptr, ..., out_ptr]`.
/// Returns `0` on success, or a [`TrapCode`] value on active-lane trap.
pub fn compile_lanes_kernel(
    jit: &mut JITModule,
    _fb_ctx: &mut FunctionBuilderContext,
    name: &str,
    mir_func: &Function,
) -> Result<ClFuncId, LanesKernelError> {
    if mir_func.is_fast_math {
        return Err(LanesKernelError(
            "fast-math `@lanes` kernels are rejected to preserve scalar bit parity".to_owned(),
        ));
    }
    if mir_func.param_count == 0 || mir_func.param_count > 16 {
        return Err(LanesKernelError(format!(
            "`@lanes` arity {} outside 1..=16",
            mir_func.param_count
        )));
    }
    let ret_ty = ClLaneTy::from_mir(&mir_func.ret_ty)
        .ok_or_else(|| LanesKernelError(format!("unsupported return type {:?}", mir_func.ret_ty)))?;
    let mut local_tys = Vec::with_capacity(mir_func.locals.len());
    for l in &mir_func.locals {
        local_tys.push(
            ClLaneTy::from_mir(&l.ty)
                .ok_or_else(|| LanesKernelError(format!("unsupported local type {:?}", l.ty)))?,
        );
    }
    // Require uniform element bit-width (32-bit or 64-bit) for single-register vectorization.
    let width_bits = match ret_ty {
        ClLaneTy::Val(v) => v.bits(),
        ClLaneTy::Bool => 32,
    };
    for ty in &local_tys {
        if let ClLaneTy::Val(v) = ty {
            if v.bits() != width_bits {
                return Err(LanesKernelError(
                    "Cranelift `@lanes` requires uniform 32-bit or 64-bit value locals".to_owned(),
                ));
            }
        }
    }
    let (topo, preds) = topo_sort_cfg(mir_func)?;
    let (lanes, mask_vty, mask_sty) = if width_bits == 32 {
        (4u32, types::I32X4, types::I32)
    } else {
        (2u32, types::I64X2, types::I64)
    };
    let ret_elem = match ret_ty {
        ClLaneTy::Val(v) => v,
        ClLaneTy::Bool => {
            if width_bits == 32 {
                CraneliftSimdElem::I32
            } else {
                CraneliftSimdElem::I64
            }
        }
    };

    let sig = unified_signature(jit);
    let func_id = jit
        .declare_function(name, Linkage::Export, &sig)
        .map_err(|e| LanesKernelError(format!("declare `{name}` failed: {e}")))?;
    let mut ctx = jit.make_context();
    ctx.func.signature = sig;
    let ptr_ty = jit.target_config().pointer_type();

    {
        // Use a scoped builder context so an early `Err` never leaves the caller's
        // `FunctionBuilderContext` poisoned for subsequent compilations.
        let mut local_fb_ctx = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut local_fb_ctx);
        let entry = b.create_block();
        let vec_loop = b.create_block();
        let tail_hdr = b.create_block();
        let tail_loop = b.create_block();
        let trap_blk = b.create_block();
        let done = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.append_block_param(vec_loop, types::I32);
        b.append_block_param(tail_loop, types::I32);
        b.append_block_param(trap_blk, types::I32);

        b.switch_to_block(entry);
        b.seal_block(entry);
        let ctx_ptr = b.block_params(entry)[0];
        let args_ptr = b.block_params(entry)[1];
        let mem = MemFlagsData::new();
        let count_u64 = b.ins().load(types::I64, mem, args_ptr, 0);
        let max_i32 = b.ins().iconst(types::I64, i64::from(i32::MAX));
        let zero_u64 = b.ins().iconst(types::I64, 0);
        let too_big = b.ins().icmp(IntCC::UnsignedGreaterThan, count_u64, max_i32);
        let is_zero = b.ins().icmp(IntCC::Equal, count_u64, zero_u64);
        let invalid_count = b.ins().bor(too_big, is_zero);
        let run_entry = b.create_block();
        b.ins().brif(invalid_count, done, &[], run_entry, &[]);
        b.switch_to_block(run_entry);
        b.seal_block(run_entry);
        let count = b.ins().ireduce(types::I32, count_u64);
        let zero_i32 = b.ins().iconst(types::I32, 0);
        let mut in_ptrs = Vec::with_capacity(mir_func.param_count);
        for i in 0..mir_func.param_count {
            let off = ((i + 1) * 8) as i32;
            in_ptrs.push(b.ins().load(ptr_ty, mem, args_ptr, off));
        }
        let out_off = ((mir_func.param_count + 1) * 8) as i32;
        let out_ptr = b.ins().load(ptr_ty, mem, args_ptr, out_off);

        let rem = b.ins().urem_imm_u(count, i64::from(lanes));
        let vec_end = b.ins().isub(count, rem);
        let has_vec = b.ins().icmp(IntCC::UnsignedGreaterThan, vec_end, zero_i32);
        b.ins().brif(has_vec, vec_loop, &[zero_i32.into()], tail_hdr, &[]);

        // Vector main loop (processes `lanes` elements per iteration).
        b.switch_to_block(vec_loop);
        let vi = b.block_params(vec_loop)[0];
        let mut v_inputs = Vec::with_capacity(mir_func.param_count);
        for (pi, &pty) in local_tys[..mir_func.param_count].iter().enumerate() {
            let stride = b.ins().iconst(ptr_ty, i64::from(pty.mem_bytes()));
            let idx_p = b.ins().uextend(ptr_ty, vi);
            let off = b.ins().imul(idx_p, stride);
            let addr = b.ins().iadd(in_ptrs[pi], off);
            let val = match pty {
                ClLaneTy::Val(elem) => b.ins().load(elem.vec128_ty(), mem, addr, 0),
                ClLaneTy::Bool => load_bool_vec(&mut b, addr, lanes, mask_vty, mask_sty),
            };
            v_inputs.push(val);
        }
        let (v_res, v_traps) = emit_cl_pred_cfg(
            &mut b,
            mir_func,
            &local_tys,
            &topo,
            &preds,
            &v_inputs,
            ret_ty,
            true,
            lanes,
            mask_vty,
            mask_sty,
        )?;
        let out_stride = b.ins().iconst(ptr_ty, i64::from(ret_ty.mem_bytes()));
        let vi_p = b.ins().uextend(ptr_ty, vi);
        let o_off = b.ins().imul(vi_p, out_stride);
        let o_addr = b.ins().iadd(out_ptr, o_off);

        let v_commit = b.create_block();
        if let Some((_, first_mask)) = v_traps.first().copied() {
            // Check if any lane trapped; if so, replay `vi..count` in ascending scalar order.
            let mut merged = first_mask;
            for &(_, tm) in v_traps.iter().skip(1) {
                merged = b.ins().bor(merged, tm);
            }
            let any = any_lane_nonzero(&mut b, merged, lanes);
            b.ins().brif(any, tail_loop, &[vi.into()], v_commit, &[]);
        } else {
            b.ins().jump(v_commit, &[]);
        }
        b.switch_to_block(v_commit);
        match ret_ty {
            ClLaneTy::Val(_) => {
                b.ins().store(mem, v_res, o_addr, 0);
            }
            ClLaneTy::Bool => {
                store_bool_vec(&mut b, o_addr, v_res, lanes);
            }
        }
        let v_next = b.ins().iadd_imm_s(vi, i64::from(lanes));
        let v_more = b.ins().icmp(IntCC::UnsignedLessThan, v_next, vec_end);
        b.ins().brif(v_more, vec_loop, &[v_next.into()], tail_hdr, &[]);
        b.seal_block(v_commit);
        b.seal_block(vec_loop);

        // Tail header.
        b.switch_to_block(tail_hdr);
        let has_tail = b.ins().icmp(IntCC::UnsignedLessThan, vec_end, count);
        b.ins().brif(has_tail, tail_loop, &[vec_end.into()], done, &[]);
        b.seal_block(tail_hdr);

        // Scalar tail & cold ascending-lane trap replay loop.
        b.switch_to_block(tail_loop);
        let si = b.block_params(tail_loop)[0];
        let mut s_inputs = Vec::with_capacity(mir_func.param_count);
        for (pi, &pty) in local_tys[..mir_func.param_count].iter().enumerate() {
            let stride = b.ins().iconst(ptr_ty, i64::from(pty.mem_bytes()));
            let idx_p = b.ins().uextend(ptr_ty, si);
            let off = b.ins().imul(idx_p, stride);
            let addr = b.ins().iadd(in_ptrs[pi], off);
            let val = match pty {
                ClLaneTy::Val(elem) => b.ins().load(elem.scalar_ty(), mem, addr, 0),
                ClLaneTy::Bool => {
                    let byte = b.ins().load(types::I8, mem, addr, 0);
                    let z = b.ins().iconst(types::I8, 0);
                    let c = b.ins().icmp(IntCC::NotEqual, byte, z);
                    let neg1 = b.ins().iconst(mask_sty, -1);
                    let z_m = b.ins().iconst(mask_sty, 0);
                    b.ins().select(c, neg1, z_m)
                }
            };
            s_inputs.push(val);
        }
        let (s_res, s_traps) = emit_cl_pred_cfg(
            &mut b,
            mir_func,
            &local_tys,
            &topo,
            &preds,
            &s_inputs,
            ret_ty,
            false,
            1,
            mask_vty,
            mask_sty,
        )?;
        let s_store = b.create_block();
        if !s_traps.is_empty() {
            let z = b.ins().iconst(mask_sty, 0);
            for (tcode, tflag) in s_traps {
                let next_chk = b.create_block();
                let hit = b.ins().icmp(IntCC::NotEqual, tflag, z);
                let code = b.ins().iconst(types::I32, i64::from(tcode as u32));
                b.ins().brif(hit, trap_blk, &[code.into()], next_chk, &[]);
                b.switch_to_block(next_chk);
                b.seal_block(next_chk);
            }
            b.ins().jump(s_store, &[]);
        } else {
            b.ins().jump(s_store, &[]);
        }
        b.switch_to_block(s_store);
        let s_out_stride = b.ins().iconst(ptr_ty, i64::from(ret_ty.mem_bytes()));
        let si_p = b.ins().uextend(ptr_ty, si);
        let so_off = b.ins().imul(si_p, s_out_stride);
        let so_addr = b.ins().iadd(out_ptr, so_off);
        match ret_ty {
            ClLaneTy::Val(_) => {
                b.ins().store(mem, s_res, so_addr, 0);
            }
            ClLaneTy::Bool => {
                let z = b.ins().iconst(mask_sty, 0);
                let nz = b.ins().icmp(IntCC::NotEqual, s_res, z);
                let one = b.ins().iconst(types::I8, 1);
                let z8 = b.ins().iconst(types::I8, 0);
                let bv = b.ins().select(nz, one, z8);
                b.ins().store(mem, bv, so_addr, 0);
            }
        }
        let s_next = b.ins().iadd_imm_s(si, 1);
        let s_more = b.ins().icmp(IntCC::UnsignedLessThan, s_next, count);
        b.ins().brif(s_more, tail_loop, &[s_next.into()], done, &[]);
        b.seal_block(s_store);
        b.seal_block(tail_loop);

        b.switch_to_block(trap_blk);
        let tcode = b.block_params(trap_blk)[0];
        let _ = ret_elem;
        b.ins().store(mem, tcode, ctx_ptr, CTX_TRAP_CODE_OFF);
        b.ins().return_(&[tcode]);
        b.seal_block(trap_blk);

        b.switch_to_block(done);
        let ok = b.ins().iconst(types::I32, 0);
        b.ins().return_(&[ok]);
        b.seal_block(done);
        b.finalize(jit.target_config());
    }

    jit.define_function(func_id, &mut ctx).map_err(|e| {
        let mut msg = format!("define `{name}` failed: {e}");
        if let Err(ver) = cranelift_codegen::verify_function(&ctx.func, jit.isa().flags()) {
            msg.push_str(&format!("\n{ver}\n{}", ctx.func.display()));
        }
        LanesKernelError(msg)
    })?;
    jit.clear_context(&mut ctx);
    Ok(func_id)
}

fn load_bool_vec(
    b: &mut FunctionBuilder<'_>,
    addr: ClValue,
    lanes: u32,
    mask_vty: ClType,
    mask_sty: ClType,
) -> ClValue {
    let mem = MemFlagsData::new();
    let z = b.ins().iconst(types::I8, 0);
    let zm = b.ins().iconst(mask_sty, 0);
    let mut acc = b.ins().splat(mask_vty, zm);
    let neg1 = b.ins().iconst(mask_sty, -1);
    for l in 0..lanes {
        let bv = b.ins().load(types::I8, mem, addr, l as i32);
        let c = b.ins().icmp(IntCC::NotEqual, bv, z);
        let lane_v = b.ins().select(c, neg1, zm);
        acc = b.ins().insertlane(acc, lane_v, l as u8);
    }
    acc
}

fn store_bool_vec(b: &mut FunctionBuilder<'_>, addr: ClValue, val: ClValue, lanes: u32) {
    let mem = MemFlagsData::new();
    let one = b.ins().iconst(types::I8, 1);
    let z8 = b.ins().iconst(types::I8, 0);
    for l in 0..lanes {
        let lv = b.ins().extractlane(val, l as u8);
        let c = b.ins().icmp_imm_s(IntCC::NotEqual, lv, 0);
        let bv = b.ins().select(c, one, z8);
        b.ins().store(mem, bv, addr, l as i32);
    }
}

fn any_lane_nonzero(b: &mut FunctionBuilder<'_>, v: ClValue, lanes: u32) -> ClValue {
    let mut acc = b.ins().extractlane(v, 0);
    for l in 1..lanes {
        let next = b.ins().extractlane(v, l as u8);
        acc = b.ins().bor(acc, next);
    }
    b.ins().icmp_imm_s(IntCC::NotEqual, acc, 0)
}

fn emit_cl_canon_nan(
    b: &mut FunctionBuilder<'_>,
    elem: CraneliftSimdElem,
    val: ClValue,
    is_vec: bool,
) -> ClValue {
    if !elem.is_float() {
        return val;
    }
    let mem = MemFlagsData::new();
    let s_i = elem.int_scalar_ty();
    let qnan_bits: i64 = if elem == CraneliftSimdElem::F32 {
        0x7fc0_0000_u32 as i64
    } else {
        0x7ff8_0000_0000_0000_u64 as i64
    };
    let is_nan = b.ins().fcmp(FloatCC::NotEqual, val, val);
    let qnan_s = b.ins().iconst(s_i, qnan_bits);
    if is_vec {
        let i_cl = elem.mask128_ty();
        let qnan_v = b.ins().splat(i_cl, qnan_s);
        let vi = b.ins().bitcast(i_cl, mem, val);
        let ri = b.ins().bitselect(is_nan, qnan_v, vi);
        b.ins().bitcast(elem.vec128_ty(), mem, ri)
    } else {
        let qnan_f = b.ins().bitcast(elem.scalar_ty(), mem, qnan_s);
        b.ins().select(is_nan, qnan_f, val)
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_cl_pred_cfg(
    b: &mut FunctionBuilder<'_>,
    func: &Function,
    local_tys: &[ClLaneTy],
    topo: &[BlockId],
    preds: &BTreeMap<BlockId, Vec<BlockId>>,
    inputs: &[ClValue],
    ret_ty: ClLaneTy,
    is_vec: bool,
    lanes: u32,
    mask_vty: ClType,
    mask_sty: ClType,
) -> Result<(ClValue, Vec<(TrapCode, ClValue)>), LanesKernelError> {
    let all_true = if is_vec {
        let neg1 = b.ins().iconst(mask_sty, -1);
        b.ins().splat(mask_vty, neg1)
    } else {
        b.ins().iconst(mask_sty, -1)
    };
    let all_false = if is_vec {
        let z = b.ins().iconst(mask_sty, 0);
        b.ins().splat(mask_vty, z)
    } else {
        b.ins().iconst(mask_sty, 0)
    };

    let zero_val = |b: &mut FunctionBuilder<'_>, ty: ClLaneTy| -> ClValue {
        match ty {
            ClLaneTy::Bool => all_false,
            ClLaneTy::Val(e) => {
                if is_vec {
                    let s = match e {
                        CraneliftSimdElem::F32 => b.ins().f32const(0.0),
                        CraneliftSimdElem::F64 => b.ins().f64const(0.0),
                        _ => b.ins().iconst(e.int_scalar_ty(), 0),
                    };
                    b.ins().splat(e.vec128_ty(), s)
                } else {
                    match e {
                        CraneliftSimdElem::F32 => b.ins().f32const(0.0),
                        CraneliftSimdElem::F64 => b.ins().f64const(0.0),
                        _ => b.ins().iconst(e.int_scalar_ty(), 0),
                    }
                }
            }
        }
    };

    let sel = |b: &mut FunctionBuilder<'_>, ty: ClLaneTy, mask: ClValue, t: ClValue, f: ClValue| -> ClValue {
        if is_vec {
            match ty {
                ClLaneTy::Val(e) if e.is_float() => {
                    let i_cl = e.mask128_ty();
                    let mem = MemFlagsData::new();
                    let ti = b.ins().bitcast(i_cl, mem, t);
                    let fi = b.ins().bitcast(i_cl, mem, f);
                    let ri = b.ins().bitselect(mask, ti, fi);
                    b.ins().bitcast(e.vec128_ty(), mem, ri)
                }
                _ => b.ins().bitselect(mask, t, f),
            }
        } else {
            let cond = b.ins().icmp_imm_s(IntCC::NotEqual, mask, 0);
            b.ins().select(cond, t, f)
        }
    };

    let mut edge_mask: BTreeMap<(BlockId, BlockId), ClValue> = BTreeMap::new();
    let mut edge_state: BTreeMap<(BlockId, BlockId), Vec<Option<ClValue>>> = BTreeMap::new();
    let mut init_state = vec![None; func.locals.len()];
    for (i, &v) in inputs.iter().enumerate() {
        init_state[i] = Some(v);
    }
    let mut ret_val = zero_val(b, ret_ty);
    let mut returned = all_false;
    let mut trap_code_masks: Vec<(TrapCode, ClValue)> = Vec::new();
    let mut entry_state = Some(init_state);

    let push_trap = |b: &mut FunctionBuilder<'_>,
                     acc: &mut Vec<(TrapCode, ClValue)>,
                     code: TrapCode,
                     active: ClValue,
                     raw: ClValue| {
        let masked = b.ins().band(active, raw);
        acc.push((code, masked));
    };

    let merge_edge = |b: &mut FunctionBuilder<'_>,
                      edge_mask: &mut BTreeMap<(BlockId, BlockId), ClValue>,
                      edge_state: &mut BTreeMap<(BlockId, BlockId), Vec<Option<ClValue>>>,
                      from: BlockId,
                      to: BlockId,
                      mask: ClValue,
                      state: Vec<Option<ClValue>>| {
        let key = (from, to);
        let Some(prev_mask) = edge_mask.remove(&key) else {
            edge_mask.insert(key, mask);
            edge_state.insert(key, state);
            return;
        };
        let prev_state = edge_state.remove(&key).expect("prev edge state");
        let merged_mask = b.ins().bor(prev_mask, mask);
        let mut merged_state = Vec::with_capacity(state.len());
        for (li, (p_opt, n_opt)) in prev_state.into_iter().zip(state).enumerate() {
            let val = match (p_opt, n_opt) {
                (None, v) | (v, None) => v,
                (Some(p), Some(n)) if p == n => Some(p),
                (Some(p), Some(n)) => Some(sel(b, local_tys[li], mask, n, p)),
            };
            merged_state.push(val);
        }
        edge_mask.insert(key, merged_mask);
        edge_state.insert(key, merged_state);
    };

    for &bid in topo {
        let (cur_mask, mut state) = if bid == func.entry_block {
            (all_true, entry_state.take().ok_or_else(|| LanesKernelError("missing entry state".to_owned()))?)
        } else {
            let ps = &preds[&bid];
            let mut m_acc: Option<ClValue> = None;
            let mut st_acc: Vec<Option<ClValue>> = vec![None; func.locals.len()];
            for &p in ps {
                let Some(&em) = edge_mask.get(&(p, bid)) else { continue };
                let est = &edge_state[&(p, bid)];
                m_acc = Some(match m_acc {
                    None => em,
                    Some(prev) => b.ins().bor(prev, em),
                });
                for (li, opt_v) in est.iter().enumerate() {
                    let Some(&val) = opt_v.as_ref() else { continue };
                    st_acc[li] = Some(match st_acc[li] {
                        None => val,
                        Some(prev) if prev == val => prev,
                        Some(prev) => sel(b, local_tys[li], em, val, prev),
                    });
                }
            }
            let Some(m) = m_acc else { continue };
            (m, st_acc)
        };

        let bb = &func.blocks[bid.index()];
        for stmt in &bb.stmts {
            match stmt {
                Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. } => {}
                Statement::Assert { cond, code, .. } => {
                    let (cv, _) = read_cl_op(b, cond, local_tys, &state, is_vec, mask_vty, mask_sty, all_true, all_false)?;
                    let nc = b.ins().bnot(cv);
                    push_trap(b, &mut trap_code_masks, *code, cur_mask, nc);
                }
                Statement::Assign { place, rvalue, .. } if place.projections.is_empty() => {
                    let dst = place.local.index();
                    let dst_ty = local_tys[dst];
                    let val = match rvalue {
                        Rvalue::Use(op) => {
                            read_cl_op(b, op, local_tys, &state, is_vec, mask_vty, mask_sty, all_true, all_false)?.0
                        }
                        Rvalue::UnaryOp { op, operand } => {
                            let (v, ty) = read_cl_op(b, operand, local_tys, &state, is_vec, mask_vty, mask_sty, all_true, all_false)?;
                            emit_cl_unop(b, *op, ty, v, is_vec, lanes, mask_vty, mask_sty, &mut |b, code, raw| {
                                push_trap(b, &mut trap_code_masks, code, cur_mask, raw);
                            })?
                        }
                        Rvalue::BinaryOp { op, lhs, rhs } => {
                            let (lv, lty) = read_cl_op(b, lhs, local_tys, &state, is_vec, mask_vty, mask_sty, all_true, all_false)?;
                            let (rv, _) = read_cl_op(b, rhs, local_tys, &state, is_vec, mask_vty, mask_sty, all_true, all_false)?;
                            emit_cl_pred_binop(b, *op, lty, lv, rv, is_vec, lanes, mask_vty, mask_sty, &mut |b, code, raw| {
                                push_trap(b, &mut trap_code_masks, code, cur_mask, raw);
                            })?
                        }
                        Rvalue::Cast { kind, operand } => {
                            let (v, src_ty) = read_cl_op(b, operand, local_tys, &state, is_vec, mask_vty, mask_sty, all_true, all_false)?;
                            emit_cl_cast(b, *kind, src_ty, dst_ty, v, is_vec, lanes, mask_vty, mask_sty, &mut |b, code, raw| {
                                push_trap(b, &mut trap_code_masks, code, cur_mask, raw);
                            })?
                        }
                        other => return Err(LanesKernelError(format!("unsupported Cranelift `@lanes` rvalue {other:?}"))),
                    };
                    state[dst] = Some(val);
                }
                other => return Err(LanesKernelError(format!("unsupported Cranelift `@lanes` stmt {other:?}"))),
            }
        }

        match &bb.terminator {
            Terminator::Goto(t) => {
                merge_edge(b, &mut edge_mask, &mut edge_state, bid, *t, cur_mask, state);
            }
            Terminator::Branch { cond, then_block, else_block, .. } => {
                let (cv, _) = read_cl_op(b, cond, local_tys, &state, is_vec, mask_vty, mask_sty, all_true, all_false)?;
                let nc = b.ins().bnot(cv);
                let tm = b.ins().band(cur_mask, cv);
                let fm = b.ins().band(cur_mask, nc);
                merge_edge(b, &mut edge_mask, &mut edge_state, bid, *then_block, tm, state.clone());
                merge_edge(b, &mut edge_mask, &mut edge_state, bid, *else_block, fm, state);
            }
            Terminator::SwitchInt { discr, targets, otherwise, .. } => {
                let (dv, dty) = read_cl_op(b, discr, local_tys, &state, is_vec, mask_vty, mask_sty, all_true, all_false)?;
                let mut rem = cur_mask;
                for &(case_val, target) in targets {
                    let raw_eq = match dty {
                        ClLaneTy::Bool => {
                            let cv = if case_val != 0 { all_true } else { all_false };
                            let eq = b.ins().icmp(IntCC::Equal, dv, cv);
                            bool_to_mask(b, eq, is_vec, mask_sty)
                        }
                        ClLaneTy::Val(elem) => {
                            let cs = b.ins().iconst(elem.int_scalar_ty(), case_val as i64);
                            let cv = if is_vec {
                                b.ins().splat(elem.mask128_ty(), cs)
                            } else {
                                cs
                            };
                            let eq = b.ins().icmp(IntCC::Equal, dv, cv);
                            bool_to_mask(b, eq, is_vec, mask_sty)
                        }
                    };
                    let m = b.ins().band(rem, raw_eq);
                    let not_eq = b.ins().bnot(raw_eq);
                    rem = b.ins().band(rem, not_eq);
                    merge_edge(b, &mut edge_mask, &mut edge_state, bid, target, m, state.clone());
                }
                merge_edge(b, &mut edge_mask, &mut edge_state, bid, *otherwise, rem, state);
            }
            Terminator::Return { value, .. } => {
                let (rv, _) = read_cl_op(b, value, local_tys, &state, is_vec, mask_vty, mask_sty, all_true, all_false)?;
                let nr = b.ins().bnot(returned);
                let take = b.ins().band(cur_mask, nr);
                ret_val = sel(b, ret_ty, take, rv, ret_val);
                returned = b.ins().bor(returned, take);
            }
            Terminator::Trap { code, .. } => push_trap(b, &mut trap_code_masks, *code, cur_mask, all_true),
            Terminator::Unreachable { .. } => {}
            other => return Err(LanesKernelError(format!("unsupported Cranelift `@lanes` terminator {other:?}"))),
        }
    }
    if let ClLaneTy::Val(elem) = ret_ty {
        if elem.is_float() {
            ret_val = emit_cl_canon_nan(b, elem, ret_val, is_vec);
        }
    }
    Ok((ret_val, trap_code_masks))
}

#[allow(clippy::too_many_arguments)]
fn read_cl_op(
    b: &mut FunctionBuilder<'_>,
    op: &Operand,
    local_tys: &[ClLaneTy],
    state: &[Option<ClValue>],
    is_vec: bool,
    mask_vty: ClType,
    mask_sty: ClType,
    all_true: ClValue,
    all_false: ClValue,
) -> Result<(ClValue, ClLaneTy), LanesKernelError> {
    match op {
        Operand::Copy(p) | Operand::Move(p) if p.projections.is_empty() => {
            let li = p.local.index();
            let ty = local_tys[li];
            let v = match state[li] {
                Some(val) => val,
                None => match ty {
                    ClLaneTy::Bool => all_false,
                    ClLaneTy::Val(e) => {
                        let s = if e.is_float() {
                            if e == CraneliftSimdElem::F32 {
                                b.ins().f32const(0.0)
                            } else {
                                b.ins().f64const(0.0)
                            }
                        } else {
                            b.ins().iconst(e.int_scalar_ty(), 0)
                        };
                        if is_vec {
                            b.ins().splat(e.vec128_ty(), s)
                        } else {
                            s
                        }
                    }
                },
            };
            Ok((v, ty))
        }
        Operand::Const(c) => {
            let _ = (mask_vty, mask_sty);
            match c {
                ConstValue::Bool(flag) => Ok((if *flag { all_true } else { all_false }, ClLaneTy::Bool)),
                ConstValue::F32(v) => {
                    let s = b.ins().f32const(*v);
                    Ok((if is_vec { b.ins().splat(types::F32X4, s) } else { s }, ClLaneTy::Val(CraneliftSimdElem::F32)))
                }
                ConstValue::F64(v) => {
                    let s = b.ins().f64const(*v);
                    Ok((if is_vec { b.ins().splat(types::F64X2, s) } else { s }, ClLaneTy::Val(CraneliftSimdElem::F64)))
                }
                ConstValue::I32(v) => {
                    let s = b.ins().iconst(types::I32, i64::from(*v));
                    Ok((if is_vec { b.ins().splat(types::I32X4, s) } else { s }, ClLaneTy::Val(CraneliftSimdElem::I32)))
                }
                ConstValue::U32(v) => {
                    let s = b.ins().iconst(types::I32, i64::from(*v));
                    Ok((if is_vec { b.ins().splat(types::I32X4, s) } else { s }, ClLaneTy::Val(CraneliftSimdElem::U32)))
                }
                ConstValue::I64(v) => {
                    let s = b.ins().iconst(types::I64, *v);
                    Ok((if is_vec { b.ins().splat(types::I64X2, s) } else { s }, ClLaneTy::Val(CraneliftSimdElem::I64)))
                }
                ConstValue::U64(v) => {
                    let s = b.ins().iconst(types::I64, *v as i64);
                    Ok((if is_vec { b.ins().splat(types::I64X2, s) } else { s }, ClLaneTy::Val(CraneliftSimdElem::U64)))
                }
                other => Err(LanesKernelError(format!("unsupported const {other:?}"))),
            }
        }
        other => Err(LanesKernelError(format!("unsupported operand {other:?}"))),
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_cl_unop(
    b: &mut FunctionBuilder<'_>,
    op: UnOp,
    ty: ClLaneTy,
    v: ClValue,
    is_vec: bool,
    lanes: u32,
    mask_vty: ClType,
    mask_sty: ClType,
    on_trap: &mut dyn FnMut(&mut FunctionBuilder<'_>, TrapCode, ClValue),
) -> Result<ClValue, LanesKernelError> {
    let _ = (mask_vty, mask_sty);
    Ok(match (op, ty) {
        (UnOp::Not, ClLaneTy::Bool) | (UnOp::BitNot, ClLaneTy::Val(_)) => b.ins().bnot(v),
        (UnOp::FNeg, ClLaneTy::Val(e)) if e.is_float() => b.ins().fneg(v),
        (UnOp::FAbs, ClLaneTy::Val(e)) if e.is_float() => b.ins().fabs(v),
        (UnOp::FSqrt, ClLaneTy::Val(e)) if e.is_float() => {
            let r = b.ins().sqrt(v);
            emit_cl_canon_nan(b, e, r, is_vec)
        }
        (UnOp::FFloor, ClLaneTy::Val(e)) if e.is_float() => {
            let r = b.ins().floor(v);
            emit_cl_canon_nan(b, e, r, is_vec)
        }
        (UnOp::FCeil, ClLaneTy::Val(e)) if e.is_float() => {
            let r = b.ins().ceil(v);
            emit_cl_canon_nan(b, e, r, is_vec)
        }
        (UnOp::WrapNeg, ClLaneTy::Val(e)) if e.is_int() => b.ins().ineg(v),
        (UnOp::CheckedNeg, ClLaneTy::Val(e)) if e.is_signed() => {
            let min_i: i64 = if e.bits() == 32 { i32::MIN as i64 } else { i64::MIN };
            let ms = b.ins().iconst(e.int_scalar_ty(), min_i);
            let mv = if is_vec { b.ins().splat(e.vec128_ty(), ms) } else { ms };
            let ov = b.ins().icmp(IntCC::Equal, v, mv);
            let flag = bool_to_mask(b, ov, is_vec, mask_sty);
            on_trap(b, TrapCode::IntegerOverflow, flag);
            b.ins().ineg(v)
        }
        (UnOp::CountOnes | UnOp::LeadingZeros | UnOp::TrailingZeros, ClLaneTy::Val(e))
            if e.is_int() =>
        {
            if !is_vec {
                match op {
                    UnOp::CountOnes => b.ins().popcnt(v),
                    UnOp::LeadingZeros => b.ins().clz(v),
                    UnOp::TrailingZeros => b.ins().ctz(v),
                    _ => unreachable!(),
                }
            } else {
                let mut res_v = v;
                for li in 0..lanes {
                    let le = b.ins().extractlane(v, li as u8);
                    let r = match op {
                        UnOp::CountOnes => b.ins().popcnt(le),
                        UnOp::LeadingZeros => b.ins().clz(le),
                        UnOp::TrailingZeros => b.ins().ctz(le),
                        _ => unreachable!(),
                    };
                    res_v = b.ins().insertlane(res_v, r, li as u8);
                }
                res_v
            }
        }
        _ => return Err(LanesKernelError(format!("unsupported Cranelift `@lanes` unop {op:?} on {ty:?}"))),
    })
}

fn bool_to_mask(b: &mut FunctionBuilder<'_>, raw: ClValue, is_vec: bool, mask_sty: ClType) -> ClValue {
    if is_vec {
        raw
    } else {
        let neg1 = b.ins().iconst(mask_sty, -1);
        let z = b.ins().iconst(mask_sty, 0);
        b.ins().select(raw, neg1, z)
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_cl_pred_binop(
    b: &mut FunctionBuilder<'_>,
    op: BinOp,
    ty: ClLaneTy,
    l: ClValue,
    r: ClValue,
    is_vec: bool,
    lanes: u32,
    mask_vty: ClType,
    mask_sty: ClType,
    on_trap: &mut dyn FnMut(&mut FunctionBuilder<'_>, TrapCode, ClValue),
) -> Result<ClValue, LanesKernelError> {
    let _ = (lanes, mask_vty);
    Ok(match (op, ty) {
        (BinOp::And, ClLaneTy::Bool) => b.ins().band(l, r),
        (BinOp::Or, ClLaneTy::Bool) => b.ins().bor(l, r),
        (BinOp::Eq, ClLaneTy::Bool) => {
            let c = b.ins().icmp(IntCC::Equal, l, r);
            bool_to_mask(b, c, is_vec, mask_sty)
        }
        (BinOp::Ne, ClLaneTy::Bool) => {
            let c = b.ins().icmp(IntCC::NotEqual, l, r);
            bool_to_mask(b, c, is_vec, mask_sty)
        }
        (BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, ClLaneTy::Val(e)) => {
            let raw = if e.is_float() {
                let cc = match op {
                    BinOp::Eq => FloatCC::Equal,
                    BinOp::Ne => FloatCC::NotEqual,
                    BinOp::Lt => FloatCC::LessThan,
                    BinOp::Le => FloatCC::LessThanOrEqual,
                    BinOp::Gt => FloatCC::GreaterThan,
                    BinOp::Ge => FloatCC::GreaterThanOrEqual,
                    _ => unreachable!(),
                };
                b.ins().fcmp(cc, l, r)
            } else {
                let cc = match (op, e.is_signed()) {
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
                b.ins().icmp(cc, l, r)
            };
            bool_to_mask(b, raw, is_vec, mask_sty)
        }
        (BinOp::FAdd, ClLaneTy::Val(e)) if e.is_float() => b.ins().fadd(l, r),
        (BinOp::FSub, ClLaneTy::Val(e)) if e.is_float() => b.ins().fsub(l, r),
        (BinOp::FMul, ClLaneTy::Val(e)) if e.is_float() => b.ins().fmul(l, r),
        (BinOp::FDiv, ClLaneTy::Val(e)) if e.is_float() => b.ins().fdiv(l, r),
        (BinOp::FMin, ClLaneTy::Val(e)) if e.is_float() => {
            if is_vec {
                emit_cl_fminmax_vec(b, true, e, l, r)
            } else {
                emit_cl_fminmax_scalar(b, true, e, l, r)
            }
        }
        (BinOp::FMax, ClLaneTy::Val(e)) if e.is_float() => {
            if is_vec {
                emit_cl_fminmax_vec(b, false, e, l, r)
            } else {
                emit_cl_fminmax_scalar(b, false, e, l, r)
            }
        }
        (BinOp::WrapAdd, ClLaneTy::Val(_)) => b.ins().iadd(l, r),
        (BinOp::WrapSub, ClLaneTy::Val(_)) => b.ins().isub(l, r),
        (BinOp::WrapMul, ClLaneTy::Val(_)) => b.ins().imul(l, r),
        (BinOp::BitAnd, ClLaneTy::Val(_)) => b.ins().band(l, r),
        (BinOp::BitOr, ClLaneTy::Val(_)) => b.ins().bor(l, r),
        (BinOp::BitXor, ClLaneTy::Val(_)) => b.ins().bxor(l, r),
        (BinOp::CheckedAdd, ClLaneTy::Val(e)) if e.is_int() && !is_vec => {
            let (res, ov) = if e.is_signed() {
                b.ins().sadd_overflow(l, r)
            } else {
                b.ins().uadd_overflow(l, r)
            };
            let m = bool_to_mask(b, ov, false, mask_sty);
            on_trap(b, TrapCode::IntegerOverflow, m);
            res
        }
        (BinOp::CheckedSub, ClLaneTy::Val(e)) if e.is_int() && !is_vec => {
            let (res, ov) = if e.is_signed() {
                b.ins().ssub_overflow(l, r)
            } else {
                b.ins().usub_overflow(l, r)
            };
            let m = bool_to_mask(b, ov, false, mask_sty);
            on_trap(b, TrapCode::IntegerOverflow, m);
            res
        }
        (BinOp::CheckedMul, ClLaneTy::Val(e)) if e.is_int() && !is_vec => {
            let (res, ov) = if e.is_signed() {
                b.ins().smul_overflow(l, r)
            } else {
                b.ins().umul_overflow(l, r)
            };
            let m = bool_to_mask(b, ov, false, mask_sty);
            on_trap(b, TrapCode::IntegerOverflow, m);
            res
        }
        (BinOp::CheckedAdd | BinOp::CheckedSub | BinOp::CheckedMul, ClLaneTy::Val(e))
            if e.is_int() && is_vec =>
        {
            // Vector lane-by-lane exact overflow check using Cranelift scalar overflow ops.
            let mut res_v = l;
            let zm = b.ins().iconst(mask_sty, 0);
            let mut ovf_v = b.ins().splat(mask_vty, zm);
            let neg1 = b.ins().iconst(mask_sty, -1);
            for li in 0..lanes {
                let le = b.ins().extractlane(l, li as u8);
                let re = b.ins().extractlane(r, li as u8);
                let (rv, ov) = match (op, e.is_signed()) {
                    (BinOp::CheckedAdd, true) => b.ins().sadd_overflow(le, re),
                    (BinOp::CheckedAdd, false) => b.ins().uadd_overflow(le, re),
                    (BinOp::CheckedSub, true) => b.ins().ssub_overflow(le, re),
                    (BinOp::CheckedSub, false) => b.ins().usub_overflow(le, re),
                    (BinOp::CheckedMul, true) => b.ins().smul_overflow(le, re),
                    (BinOp::CheckedMul, false) => b.ins().umul_overflow(le, re),
                    _ => unreachable!(),
                };
                res_v = b.ins().insertlane(res_v, rv, li as u8);
                let ov_m = b.ins().select(ov, neg1, zm);
                ovf_v = b.ins().insertlane(ovf_v, ov_m, li as u8);
            }
            on_trap(b, TrapCode::IntegerOverflow, ovf_v);
            res_v
        }
        (BinOp::CheckedDiv | BinOp::CheckedRem, ClLaneTy::Val(e)) if e.is_int() => {
            let s_i = e.int_scalar_ty();
            let zero_s = b.ins().iconst(s_i, 0);
            let one_s = b.ins().iconst(s_i, 1);
            let min_s = b.ins().iconst(s_i, if e.bits() == 32 { i32::MIN as i64 } else { i64::MIN });
            let neg1_s = b.ins().iconst(s_i, -1);
            let lane_div = |b: &mut FunctionBuilder<'_>, le: ClValue, re: ClValue| -> (ClValue, ClValue, Option<ClValue>) {
                let dz = b.ins().icmp(IntCC::Equal, re, zero_s);
                let (safe_r, ov_opt) = if e.is_signed() {
                    let lm = b.ins().icmp(IntCC::Equal, le, min_s);
                    let rn = b.ins().icmp(IntCC::Equal, re, neg1_s);
                    let ov = b.ins().band(lm, rn);
                    let bad = b.ins().bor(dz, ov);
                    (b.ins().select(bad, one_s, re), Some(ov))
                } else {
                    (b.ins().select(dz, one_s, re), None)
                };
                let r = match (op, e.is_signed()) {
                    (BinOp::CheckedDiv, true) => b.ins().sdiv(le, safe_r),
                    (BinOp::CheckedDiv, false) => b.ins().udiv(le, safe_r),
                    (BinOp::CheckedRem, true) => b.ins().srem(le, safe_r),
                    (BinOp::CheckedRem, false) => b.ins().urem(le, safe_r),
                    _ => unreachable!(),
                };
                (r, dz, ov_opt)
            };
            if !is_vec {
                let (r, dz, ov_opt) = lane_div(b, l, r);
                let dz_m = bool_to_mask(b, dz, false, mask_sty);
                on_trap(b, TrapCode::DivideByZero, dz_m);
                if let Some(ov) = ov_opt {
                    let ov_m = bool_to_mask(b, ov, false, mask_sty);
                    on_trap(b, TrapCode::IntegerOverflow, ov_m);
                }
                r
            } else {
                let zm = b.ins().iconst(mask_sty, 0);
                let neg1 = b.ins().iconst(mask_sty, -1);
                let mut res_v = l;
                let mut dz_v = b.ins().splat(mask_vty, zm);
                let mut ov_v = b.ins().splat(mask_vty, zm);
                for li in 0..lanes {
                    let le = b.ins().extractlane(l, li as u8);
                    let re = b.ins().extractlane(r, li as u8);
                    let (rv, dz, ov_opt) = lane_div(b, le, re);
                    res_v = b.ins().insertlane(res_v, rv, li as u8);
                    let dz_m = b.ins().select(dz, neg1, zm);
                    dz_v = b.ins().insertlane(dz_v, dz_m, li as u8);
                    if let Some(ov) = ov_opt {
                        let ov_m = b.ins().select(ov, neg1, zm);
                        ov_v = b.ins().insertlane(ov_v, ov_m, li as u8);
                    }
                }
                on_trap(b, TrapCode::DivideByZero, dz_v);
                if e.is_signed() {
                    on_trap(b, TrapCode::IntegerOverflow, ov_v);
                }
                res_v
            }
        }
        (BinOp::Shl | BinOp::Shr, ClLaneTy::Val(e)) if e.is_int() => {
            let s_i = e.int_scalar_ty();
            let lim_s = b.ins().iconst(s_i, i64::from(e.bits()));
            let zero_s = b.ins().iconst(s_i, 0);
            let lane_sh = |b: &mut FunctionBuilder<'_>, le: ClValue, re: ClValue| -> (ClValue, ClValue) {
                let bad = b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, re, lim_s);
                let safe_r = b.ins().select(bad, zero_s, re);
                let rv = match (op, e.is_signed()) {
                    (BinOp::Shl, _) => b.ins().ishl(le, safe_r),
                    (BinOp::Shr, true) => b.ins().sshr(le, safe_r),
                    (BinOp::Shr, false) => b.ins().ushr(le, safe_r),
                    _ => unreachable!(),
                };
                (rv, bad)
            };
            if !is_vec {
                let (rv, bad) = lane_sh(b, l, r);
                let bad_m = bool_to_mask(b, bad, false, mask_sty);
                on_trap(b, TrapCode::IntegerOverflow, bad_m);
                rv
            } else {
                let zm = b.ins().iconst(mask_sty, 0);
                let neg1 = b.ins().iconst(mask_sty, -1);
                let mut res_v = l;
                let mut bad_v = b.ins().splat(mask_vty, zm);
                for li in 0..lanes {
                    let le = b.ins().extractlane(l, li as u8);
                    let re = b.ins().extractlane(r, li as u8);
                    let (rv, bad) = lane_sh(b, le, re);
                    res_v = b.ins().insertlane(res_v, rv, li as u8);
                    let bad_m = b.ins().select(bad, neg1, zm);
                    bad_v = b.ins().insertlane(bad_v, bad_m, li as u8);
                }
                on_trap(b, TrapCode::IntegerOverflow, bad_v);
                res_v
            }
        }
        (BinOp::SatAdd | BinOp::SatSub, ClLaneTy::Val(e)) if e.is_int() => {
            let s_i = e.int_scalar_ty();
            let smin = b.ins().iconst(s_i, if e.bits() == 32 { i32::MIN as i64 } else { i64::MIN });
            let smax = b.ins().iconst(s_i, if e.bits() == 32 { i32::MAX as i64 } else { i64::MAX });
            let umax = b.ins().iconst(s_i, if e.bits() == 32 { u32::MAX as i64 } else { u64::MAX as i64 });
            let zero_s = b.ins().iconst(s_i, 0);
            let lane_sat = |b: &mut FunctionBuilder<'_>, le: ClValue, re: ClValue| -> ClValue {
                match (op, e.is_signed()) {
                    (BinOp::SatAdd, true) => {
                        let (r, ov) = b.ins().sadd_overflow(le, re);
                        let rneg = b.ins().icmp(IntCC::SignedLessThan, re, zero_s);
                        let clamped = b.ins().select(rneg, smin, smax);
                        b.ins().select(ov, clamped, r)
                    }
                    (BinOp::SatAdd, false) => {
                        let (r, ov) = b.ins().uadd_overflow(le, re);
                        b.ins().select(ov, umax, r)
                    }
                    (BinOp::SatSub, true) => {
                        let (r, ov) = b.ins().ssub_overflow(le, re);
                        let rpos = b.ins().icmp(IntCC::SignedGreaterThan, re, zero_s);
                        let clamped = b.ins().select(rpos, smin, smax);
                        b.ins().select(ov, clamped, r)
                    }
                    (BinOp::SatSub, false) => {
                        let (r, ov) = b.ins().usub_overflow(le, re);
                        b.ins().select(ov, zero_s, r)
                    }
                    _ => unreachable!(),
                }
            };
            if !is_vec {
                lane_sat(b, l, r)
            } else {
                let mut res_v = l;
                for li in 0..lanes {
                    let le = b.ins().extractlane(l, li as u8);
                    let re = b.ins().extractlane(r, li as u8);
                    let rv = lane_sat(b, le, re);
                    res_v = b.ins().insertlane(res_v, rv, li as u8);
                }
                res_v
            }
        }
        _ => return Err(LanesKernelError(format!("unsupported Cranelift `@lanes` binop {op:?} on {ty:?}"))),
    })
}

#[allow(clippy::too_many_arguments)]
fn emit_cl_cast(
    b: &mut FunctionBuilder<'_>,
    kind: CastKind,
    src: ClLaneTy,
    dst: ClLaneTy,
    v: ClValue,
    is_vec: bool,
    lanes: u32,
    mask_vty: ClType,
    mask_sty: ClType,
    on_trap: &mut dyn FnMut(&mut FunctionBuilder<'_>, TrapCode, ClValue),
) -> Result<ClValue, LanesKernelError> {
    let mem = MemFlagsData::new();
    match (kind, dst) {
        (
            CastKind::I32ToU32Wrap
            | CastKind::U32ToI32Wrap
            | CastKind::I64ToU64Wrap
            | CastKind::U64ToI64Wrap,
            _,
        ) => Ok(v),
        (
            CastKind::I32ToU32Checked
            | CastKind::U32ToI32Checked
            | CastKind::I64ToU64Checked
            | CastKind::U64ToI64Checked,
            _,
        ) => {
            if let ClLaneTy::Val(e) = src {
                let zs = b.ins().iconst(e.int_scalar_ty(), 0);
                let zv = if is_vec { b.ins().splat(e.vec128_ty(), zs) } else { zs };
                let bad = b.ins().icmp(IntCC::SignedLessThan, v, zv);
                let m = bool_to_mask(b, bad, is_vec, mask_sty);
                on_trap(b, TrapCode::IntegerOverflow, m);
            }
            Ok(v)
        }
        (CastKind::BoolToU32, ClLaneTy::Val(d)) => {
            let one_s = b.ins().iconst(d.int_scalar_ty(), 1);
            let one_v = if is_vec { b.ins().splat(d.vec128_ty(), one_s) } else { one_s };
            Ok(b.ins().band(v, one_v))
        }
        (CastKind::U32ToBool, ClLaneTy::Bool) => {
            let zs = b.ins().iconst(types::I32, 0);
            let zv = if is_vec { b.ins().splat(types::I32X4, zs) } else { zs };
            let nz = b.ins().icmp(IntCC::NotEqual, v, zv);
            Ok(bool_to_mask(b, nz, is_vec, mask_sty))
        }
        (
            CastKind::F32ToBits | CastKind::F64ToBits,
            ClLaneTy::Val(d),
        ) => {
            let cv = match src {
                ClLaneTy::Val(se) if se.is_float() => emit_cl_canon_nan(b, se, v, is_vec),
                _ => v,
            };
            let target = if is_vec { d.vec128_ty() } else { d.scalar_ty() };
            Ok(b.ins().bitcast(target, mem, cv))
        }
        (CastKind::BitsToF32 | CastKind::BitsToF64, ClLaneTy::Val(d)) => {
            let target = if is_vec { d.vec128_ty() } else { d.scalar_ty() };
            Ok(b.ins().bitcast(target, mem, v))
        }
        (CastKind::I32ToF32 | CastKind::I64ToF64, ClLaneTy::Val(d)) => {
            let target = if is_vec { d.vec128_ty() } else { d.scalar_ty() };
            Ok(b.ins().fcvt_from_sint(target, v))
        }
        (CastKind::U32ToF32 | CastKind::U64ToF64, ClLaneTy::Val(d)) => {
            let target = if is_vec { d.vec128_ty() } else { d.scalar_ty() };
            Ok(b.ins().fcvt_from_uint(target, v))
        }
        (
            CastKind::F32ToI32Checked | CastKind::F32ToU32Checked | CastKind::F64ToI64Checked,
            ClLaneTy::Val(d),
        ) => {
            let (is_f32, is_signed, lo_f, hi_f) = match kind {
                CastKind::F32ToI32Checked => (true, true, -2147483648.0_f64, 2147483648.0_f64),
                CastKind::F32ToU32Checked => (true, false, 0.0_f64, 4294967296.0_f64),
                CastKind::F64ToI64Checked => (false, true, -9223372036854775808.0_f64, 9223372036854775808.0_f64),
                _ => unreachable!(),
            };
            let lo_s = if is_f32 { b.ins().f32const(lo_f as f32) } else { b.ins().f64const(lo_f) };
            let hi_s = if is_f32 { b.ins().f32const(hi_f as f32) } else { b.ins().f64const(hi_f) };
            let zf_s = if is_f32 { b.ins().f32const(0.0) } else { b.ins().f64const(0.0) };
            if !is_vec {
                let ok_lo = b.ins().fcmp(FloatCC::GreaterThanOrEqual, v, lo_s);
                let ok_hi = b.ins().fcmp(FloatCC::LessThan, v, hi_s);
                let ok = b.ins().band(ok_lo, ok_hi);
                let bad = b.ins().icmp_imm_s(IntCC::Equal, ok, 0);
                let bad_m = bool_to_mask(b, bad, false, mask_sty);
                on_trap(b, TrapCode::IntegerOverflow, bad_m);
                let safe = b.ins().select(ok, v, zf_s);
                Ok(if is_signed {
                    b.ins().fcvt_to_sint(d.scalar_ty(), safe)
                } else {
                    b.ins().fcvt_to_uint(d.scalar_ty(), safe)
                })
            } else {
                let zm = b.ins().iconst(mask_sty, 0);
                let neg1 = b.ins().iconst(mask_sty, -1);
                let zs = b.ins().iconst(d.int_scalar_ty(), 0);
                let mut res_v = b.ins().splat(d.vec128_ty(), zs);
                let mut bad_v = b.ins().splat(mask_vty, zm);
                for li in 0..lanes {
                    let le = b.ins().extractlane(v, li as u8);
                    let ok_lo = b.ins().fcmp(FloatCC::GreaterThanOrEqual, le, lo_s);
                    let ok_hi = b.ins().fcmp(FloatCC::LessThan, le, hi_s);
                    let ok = b.ins().band(ok_lo, ok_hi);
                    let bad = b.ins().icmp_imm_s(IntCC::Equal, ok, 0);
                    let safe = b.ins().select(ok, le, zf_s);
                    let rv = if is_signed {
                        b.ins().fcvt_to_sint(d.scalar_ty(), safe)
                    } else {
                        b.ins().fcvt_to_uint(d.scalar_ty(), safe)
                    };
                    res_v = b.ins().insertlane(res_v, rv, li as u8);
                    let bm = b.ins().select(bad, neg1, zm);
                    bad_v = b.ins().insertlane(bad_v, bm, li as u8);
                }
                on_trap(b, TrapCode::IntegerOverflow, bad_v);
                Ok(res_v)
            }
        }
        _ => Err(LanesKernelError(format!(
            "unsupported Cranelift `@lanes` cast {kind:?} -> {dst:?}"
        ))),
    }
}
