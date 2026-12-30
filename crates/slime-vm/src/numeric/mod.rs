//! Numeric, cast and math operations.

mod intrinsics;
pub(crate) mod ops;
pub(crate) use ops::{eval_binop, eval_cast, eval_unop, StepErr};
