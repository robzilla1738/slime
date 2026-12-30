//! Native Cranelift SIMD vector operations and `@lanes` if-converted JIT kernels.
//!
//! Compiles under `#![deny(unsafe_code)]` by reusing [`crate::lower::unified_signature`]
//! and [`crate::trampoline`] so SIMD kernels execute real hardware vector instructions
//! (`F32X4`, `F64X2`, `I32X4`, `I64X2`, `I16X8`, `I8X16`) with zero `unsafe` in this module.

pub mod lanes;

pub use lanes::{
    compile_lanes_kernel, compile_vec_binop_kernel, compile_vec_shuffle_kernel, CraneliftSimdElem,
    CraneliftSimdTy, LanesKernelError, LanesVecBinOp,
};
