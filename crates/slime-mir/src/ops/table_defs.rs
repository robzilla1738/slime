//! Single-source-of-truth declarative operation macros for MIR `BinOp`, `UnOp`, and `CastKind`.
//!
//! Adding a simple operation in the corresponding `for_each_simple_*!` macro AND its
//! `for_each_*!` metadata macro automatically updates:
//! - the MIR enum definition (`crates/slime-mir/src/ops/rvalues.rs`),
//! - the authoritative `OpSpec` table (`crates/slime-mir/src/ops/table.rs`),
//! - the MIR type verifier (`crates/slime-mir/src/passes/verify/rvalues.rs`),
//! - the VM lowering (`crates/slime-vm/src/ops/mod.rs`),
//! - the Cranelift JIT lowering (`crates/slime-cranelift/src/ops/mod.rs`),
//! - the LLVM Native + Wasm32 lowering (`crates/slime-llvm/src/ops/table_gen.rs`), and
//! - the generated cross-backend conformance tests.
//!
//! Adding a complex operation to `for_each_*!` without marking it simple triggers
//! compile-time exhaustive match errors in the verifier and every backend that lacks it.

/// Defines the canonical list of simple scalar `BinOp` variants and their backend lowerings.
#[macro_export]
macro_rules! for_each_simple_binop {
    ($cb:ident $(, $($extra:tt)*)?) => {
        $cb! {
            $($($extra)*)?
            wrap_int: [
                (WrapAdd, wrapping_add, iadd, add),
                (WrapSub, wrapping_sub, isub, sub),
                (WrapMul, wrapping_mul, imul, mul),
            ],
            bitwise: [
                (BitAnd, &, band, and),
                (BitOr,  |, bor,  or),
                (BitXor, ^, bxor, xor),
            ],
            bool_logic: [
                (And, &&, band, and),
                (Or,  ||, bor,  or),
            ],
            checked_int: [
                (CheckedAdd, checked_add, sadd_overflow, uadd_overflow, "add", AddI32, AddI64, AddU32, AddU64),
                (CheckedSub, checked_sub, ssub_overflow, usub_overflow, "sub", SubI32, SubI64, SubU32, SubU64),
                (CheckedMul, checked_mul, smul_overflow, umul_overflow, "mul", MulI32, MulI64, MulU32, MulU64),
            ],
            sat_add_sub: [
                (SatAdd, saturating_add, sadd_overflow, uadd_overflow, "add", false),
                (SatSub, saturating_sub, ssub_overflow, usub_overflow, "sub", true),
            ],
            float_arith: [
                (FAdd, +, fadd, fadd),
                (FSub, -, fsub, fsub),
                (FMul, *, fmul, fmul),
                (FDiv, /, fdiv, fdiv),
            ],
            float_math: [
                (FRem,   "fmod",  fmodf,  fmod,  F32Fmod,  F64Fmod),
                (FPow,   "pow",   powf,   pow,   F32Pow,   F64Pow),
                (FAtan2, "atan2", atan2f, atan2, F32Atan2, F64Atan2),
            ],
            ordered_cmp: [
                (Lt, <,  FloatCC::LessThan,           IntCC::SignedLessThan,           IntCC::UnsignedLessThan,           "olt", "slt", "ult"),
                (Le, <=, FloatCC::LessThanOrEqual,    IntCC::SignedLessThanOrEqual,    IntCC::UnsignedLessThanOrEqual,    "ole", "sle", "ule"),
                (Gt, >,  FloatCC::GreaterThan,        IntCC::SignedGreaterThan,        IntCC::UnsignedGreaterThan,        "ogt", "sgt", "ugt"),
                (Ge, >=, FloatCC::GreaterThanOrEqual, IntCC::SignedGreaterThanOrEqual, IntCC::UnsignedGreaterThanOrEqual, "oge", "sge", "uge"),
            ],
        }
    };
}

/// Defines metadata for ALL 42 `BinOp` variants (single source of truth).
/// Tuple shape:
/// `(Variant, id, lowering, type_rule, traps, effects_bits, meaning, test_ref)`.
/// `effects_bits`: `(may_alloc, may_trap, may_suspend, writes_mem, cap_dispatch, dev_only)`.
#[macro_export]
macro_rules! for_each_binop {
    ($cb:ident $(, $($extra:tt)*)?) => {
        $cb! {
            $($($extra)*)?
            (CheckedAdd, "binop.checked_add", Simple, MatchingInt, [IntegerOverflow], (false, true, false, false, false, false), "Exact two's-complement addition; traps IntegerOverflow on wrap.", "v01_op_table_parity::binop_checked_arith"),
            (CheckedSub, "binop.checked_sub", Simple, MatchingInt, [IntegerOverflow], (false, true, false, false, false, false), "Exact two's-complement subtraction; traps IntegerOverflow on wrap.", "v01_op_table_parity::binop_checked_arith"),
            (CheckedMul, "binop.checked_mul", Simple, MatchingInt, [IntegerOverflow], (false, true, false, false, false, false), "Exact two's-complement multiplication; traps IntegerOverflow on wrap.", "v01_op_table_parity::binop_checked_arith"),
            (CheckedDiv, "binop.checked_div", Complex, MatchingInt, [DivideByZero, IntegerOverflow], (false, true, false, false, false, false), "Truncating integer division; traps DivideByZero on 0 and IntegerOverflow on signed MIN / -1.", "v01_op_table_parity::binop_div_rem_shifts"),
            (CheckedRem, "binop.checked_rem", Complex, MatchingInt, [DivideByZero, IntegerOverflow], (false, true, false, false, false, false), "Integer remainder matching dividend sign; traps DivideByZero on 0 and IntegerOverflow on signed MIN % -1.", "v01_op_table_parity::binop_div_rem_shifts"),
            (WrapAdd, "binop.wrap_add", Simple, MatchingInt, [], (false, false, false, false, false, false), "Modular two's-complement wrapping addition; never traps.", "v01_op_table_parity::binop_wrap_sat_bit"),
            (WrapSub, "binop.wrap_sub", Simple, MatchingInt, [], (false, false, false, false, false, false), "Modular two's-complement wrapping subtraction; never traps.", "v01_op_table_parity::binop_wrap_sat_bit"),
            (WrapMul, "binop.wrap_mul", Simple, MatchingInt, [], (false, false, false, false, false, false), "Modular two's-complement wrapping multiplication; never traps.", "v01_op_table_parity::binop_wrap_sat_bit"),
            (SatAdd, "binop.sat_add", Simple, MatchingInt, [], (false, false, false, false, false, false), "Saturating integer addition clamped to [MIN, MAX]; never traps.", "v01_op_table_parity::binop_wrap_sat_bit"),
            (SatSub, "binop.sat_sub", Simple, MatchingInt, [], (false, false, false, false, false, false), "Saturating integer subtraction clamped to [MIN, MAX]; never traps.", "v01_op_table_parity::binop_wrap_sat_bit"),
            (SatMul, "binop.sat_mul", Complex, MatchingInt, [], (false, false, false, false, false, false), "Saturating integer multiplication clamped to [MIN, MAX]; never traps.", "v01_op_table_parity::binop_wrap_sat_bit"),
            (BitAnd, "binop.bit_and", Simple, MatchingInt, [], (false, false, false, false, false, false), "Bitwise AND over matching integers.", "v01_op_table_parity::binop_wrap_sat_bit"),
            (BitOr, "binop.bit_or", Simple, MatchingInt, [], (false, false, false, false, false, false), "Bitwise OR over matching integers.", "v01_op_table_parity::binop_wrap_sat_bit"),
            (BitXor, "binop.bit_xor", Simple, MatchingInt, [], (false, false, false, false, false, false), "Bitwise XOR over matching integers.", "v01_op_table_parity::binop_wrap_sat_bit"),
            (Shl, "binop.shl", Complex, IntU32, [IntegerOverflow], (false, true, false, false, false, false), "Checked left shift; traps IntegerOverflow when rhs >= lhs bit width.", "v01_op_table_parity::binop_div_rem_shifts"),
            (Shr, "binop.shr", Complex, IntU32, [IntegerOverflow], (false, true, false, false, false, false), "Checked right shift (arithmetic for signed, logical for unsigned); traps IntegerOverflow when rhs >= lhs bit width.", "v01_op_table_parity::binop_div_rem_shifts"),
            (FAdd, "binop.fadd", Simple, MatchingFloat, [], (false, false, false, false, false, false), "IEEE-754 addition with canonical quiet NaN in strict mode.", "v01_op_table_parity::binop_float_ops"),
            (FSub, "binop.fsub", Simple, MatchingFloat, [], (false, false, false, false, false, false), "IEEE-754 subtraction with canonical quiet NaN in strict mode.", "v01_op_table_parity::binop_float_ops"),
            (FMul, "binop.fmul", Simple, MatchingFloat, [], (false, false, false, false, false, false), "IEEE-754 multiplication with canonical quiet NaN in strict mode.", "v01_op_table_parity::binop_float_ops"),
            (FDiv, "binop.fdiv", Simple, MatchingFloat, [], (false, false, false, false, false, false), "IEEE-754 division with canonical quiet NaN in strict mode.", "v01_op_table_parity::binop_float_ops"),
            (FRem, "binop.frem", Simple, MatchingFloat, [], (false, false, false, false, false, false), "Exact IEEE-754 fmod via shared pure-Rust/C math runtime.", "v01_op_table_parity::binop_float_ops"),
            (FMin, "binop.fmin", Complex, MatchingFloat, [], (false, false, false, false, false, false), "Number-preferred float minimum with -0.0 < +0.0 tie-break and canonical quiet NaN.", "v01_op_table_parity::binop_float_ops"),
            (FMax, "binop.fmax", Complex, MatchingFloat, [], (false, false, false, false, false, false), "Number-preferred float maximum with -0.0 < +0.0 tie-break and canonical quiet NaN.", "v01_op_table_parity::binop_float_ops"),
            (FPow, "binop.fpow", Simple, MatchingFloat, [], (false, false, false, false, false, false), "Correctly-rounded IEEE-754 pow via shared math runtime.", "v01_op_table_parity::binop_float_ops"),
            (FAtan2, "binop.fatan2", Simple, MatchingFloat, [], (false, false, false, false, false, false), "Correctly-rounded IEEE-754 atan2 via shared math runtime.", "v01_op_table_parity::binop_float_ops"),
            (VecAdd, "binop.vec_add", Complex, MatchingVec, [], (false, false, false, false, false, false), "Component-wise f32 vector addition.", "v01_op_table_parity::vec_mat_ops"),
            (VecSub, "binop.vec_sub", Complex, MatchingVec, [], (false, false, false, false, false, false), "Component-wise f32 vector subtraction.", "v01_op_table_parity::vec_mat_ops"),
            (VecMul, "binop.vec_mul", Complex, MatchingVec, [], (false, false, false, false, false, false), "Component-wise f32 vector multiplication.", "v01_op_table_parity::vec_mat_ops"),
            (VecDiv, "binop.vec_div", Complex, MatchingVec, [], (false, false, false, false, false, false), "Component-wise f32 vector division.", "v01_op_table_parity::vec_mat_ops"),
            (VecScale, "binop.vec_scale", Complex, VecScale, [], (false, false, false, false, false, false), "Multiply each f32 vector lane by scalar f32.", "v01_op_table_parity::vec_mat_ops"),
            (VecDot, "binop.vec_dot", Complex, VecDot, [], (false, false, false, false, false, false), "Ordered left-to-right f32 dot product.", "v01_op_table_parity::vec_mat_ops"),
            (VecCross, "binop.vec_cross", Complex, VecCross, [], (false, false, false, false, false, false), "Right-handed Vec3 cross product without implicit FMA.", "v01_op_table_parity::vec_mat_ops"),
            (MatVecMul, "binop.mat_vec_mul", Complex, MatVecMul, [], (false, false, false, false, false, false), "Column-major Mat4 times Vec4.", "v01_op_table_parity::vec_mat_ops"),
            (MatMul, "binop.mat_mul", Complex, MatMul, [], (false, false, false, false, false, false), "Column-major Mat4 times Mat4.", "v01_op_table_parity::vec_mat_ops"),
            (Eq, "binop.eq", Complex, EqComparable, [], (false, false, false, false, false, false), "Scalar, vector, unit, or handle equality (NaN != NaN).", "v01_op_table_parity::cmp_bool_ops"),
            (Ne, "binop.ne", Complex, EqComparable, [], (false, false, false, false, false, false), "Scalar, vector, unit, or handle inequality (NaN != NaN is true).", "v01_op_table_parity::cmp_bool_ops"),
            (Lt, "binop.lt", Simple, OrderedScalar, [], (false, false, false, false, false, false), "Ordered scalar less-than (false for NaN).", "v01_op_table_parity::cmp_bool_ops"),
            (Le, "binop.le", Simple, OrderedScalar, [], (false, false, false, false, false, false), "Ordered scalar less-or-equal (false for NaN).", "v01_op_table_parity::cmp_bool_ops"),
            (Gt, "binop.gt", Simple, OrderedScalar, [], (false, false, false, false, false, false), "Ordered scalar greater-than (false for NaN).", "v01_op_table_parity::cmp_bool_ops"),
            (Ge, "binop.ge", Simple, OrderedScalar, [], (false, false, false, false, false, false), "Ordered scalar greater-or-equal (false for NaN).", "v01_op_table_parity::cmp_bool_ops"),
            (And, "binop.and", Simple, BoolBool, [], (false, false, false, false, false, false), "Eager boolean conjunction.", "v01_op_table_parity::cmp_bool_ops"),
            (Or, "binop.or", Simple, BoolBool, [], (false, false, false, false, false, false), "Eager boolean disjunction.", "v01_op_table_parity::cmp_bool_ops"),
        }
    };
}

/// Exhaustively matches a `BinOp` against the generated `Simple` arms and explicit `Complex` arms (no wildcard).
#[doc(hidden)]
#[macro_export]
macro_rules! __slime_dispatch_binop_match {
    ($op:expr, $simple:expr, { $($arm:tt)* };
        wrap_int: [$(($wi:ident, $($wi_r:tt)*)),* $(,)?],
        bitwise: [$(($bw:ident, $($bw_r:tt)*)),* $(,)?],
        bool_logic: [$(($bl:ident, $($bl_r:tt)*)),* $(,)?],
        checked_int: [$(($ci:ident, $($ci_r:tt)*)),* $(,)?],
        sat_add_sub: [$(($sa:ident, $($sa_r:tt)*)),* $(,)?],
        float_arith: [$(($fa:ident, $($fa_r:tt)*)),* $(,)?],
        float_math: [$(($fm:ident, $($fm_r:tt)*)),* $(,)?],
        ordered_cmp: [$(($oc:ident, $($oc_r:tt)*)),* $(,)?],
    ) => {
        match $op {
            $($crate::BinOp::$wi)|*
            | $($crate::BinOp::$bw)|*
            | $($crate::BinOp::$bl)|*
            | $($crate::BinOp::$ci)|*
            | $($crate::BinOp::$sa)|*
            | $($crate::BinOp::$fa)|*
            | $($crate::BinOp::$fm)|*
            | $($crate::BinOp::$oc)|* => $simple,
            $($arm)*
        }
    };
}

#[macro_export]
macro_rules! dispatch_binop {
    ($op:expr, simple => $simple:expr, $($arm:tt)*) => {{
        use $crate::__slime_dispatch_binop_match as __slime_cb;
        $crate::for_each_simple_binop!(__slime_cb, $op, $simple, { $($arm)* };)
    }};
}

/// Defines the canonical list of simple scalar `UnOp` variants and their backend lowerings.
#[macro_export]
macro_rules! for_each_simple_unop {
    ($cb:ident $(, $($extra:tt)*)?) => {
        $cb! {
            $($($extra)*)?
            checked_neg: CheckedNeg,
            wrap_neg: WrapNeg,
            fneg: FNeg,
            not: Not,
            bit_not: BitNot,
            bit_count: [
                (CountOnes,     count_ones,     popcnt, "ctpop", ""),
                (LeadingZeros,  leading_zeros,  clz,    "ctlz",  ", i1 false"),
                (TrailingZeros, trailing_zeros, ctz,    "cttz",  ", i1 false"),
            ],
            float_intr: [
                (FAbs,   abs,   fabs,  "fabs",  false, false),
                (FSqrt,  sqrt,  sqrt,  "sqrt",  true,  true),
                (FFloor, floor, floor, "floor", true,  false),
                (FCeil,  ceil,  ceil,  "ceil",  true,  false),
            ],
            float_math: [
                (FExp,   "exp",   expf,   exp,   F32Exp,   F64Exp,   false),
                (FLog,   "log",   logf,   log,   F32Log,   F64Log,   false),
                (FLog2,  "log2",  log2f,  log2,  F32Log2,  F64Log2,  false),
                (FTan,   "tan",   tanf,   tan,   F32Tan,   F64Tan,   false),
                (FSin,   "sin",   sinf,   sin,   F32Sin,   F64Sin,   false),
                (FCos,   "cos",   cosf,   cos,   F32Cos,   F64Cos,   false),
                (FRound, "round", roundf, round, F32Round, F64Round, true),
            ],
        }
    };
}

/// Defines metadata for ALL 22 `UnOp` variants (single source of truth).
#[macro_export]
macro_rules! for_each_unop {
    ($cb:ident $(, $($extra:tt)*)?) => {
        $cb! {
            $($($extra)*)?
            (CheckedNeg, "unop.checked_neg", Simple, SignedInt, [IntegerOverflow], (false, true, false, false, false, false), "Checked signed negation; traps IntegerOverflow on MIN.", "v01_op_table_parity::unop_scalar_ops"),
            (WrapNeg, "unop.wrap_neg", Simple, Int, [], (false, false, false, false, false, false), "Two's-complement wrapping negation; never traps.", "v01_op_table_parity::unop_scalar_ops"),
            (FNeg, "unop.fneg", Simple, Float, [], (false, false, false, false, false, false), "IEEE-754 sign-bit negation.", "v01_op_table_parity::unop_scalar_ops"),
            (FExp, "unop.fexp", Simple, Float, [], (false, false, false, false, false, false), "Correctly-rounded exp via shared math runtime.", "v01_op_table_parity::unop_float_math"),
            (FLog, "unop.flog", Simple, Float, [], (false, false, false, false, false, false), "Correctly-rounded natural log via shared math runtime.", "v01_op_table_parity::unop_float_math"),
            (FLog2, "unop.flog2", Simple, Float, [], (false, false, false, false, false, false), "Correctly-rounded log2 via shared math runtime.", "v01_op_table_parity::unop_float_math"),
            (FTan, "unop.ftan", Simple, Float, [], (false, false, false, false, false, false), "Correctly-rounded tan via shared math runtime.", "v01_op_table_parity::unop_float_math"),
            (FAbs, "unop.fabs", Simple, Float, [], (false, false, false, false, false, false), "IEEE-754 absolute value clearing sign bit.", "v01_op_table_parity::unop_float_math"),
            (FSqrt, "unop.fsqrt", Simple, Float, [], (false, false, false, false, false, false), "IEEE-754 sqrt preserving -0.0 and canonicalizing negative/NaN to qNaN.", "v01_op_table_parity::unop_float_math"),
            (FFloor, "unop.ffloor", Simple, Float, [], (false, false, false, false, false, false), "Round toward -Inf with canonical qNaN in strict mode.", "v01_op_table_parity::unop_float_math"),
            (FCeil, "unop.fceil", Simple, Float, [], (false, false, false, false, false, false), "Round toward +Inf with canonical qNaN in strict mode.", "v01_op_table_parity::unop_float_math"),
            (FRound, "unop.fround", Simple, Float, [], (false, false, false, false, false, false), "Round to nearest, ties away from zero, with canonical qNaN.", "v01_op_table_parity::unop_float_math"),
            (FSin, "unop.fsin", Simple, Float, [], (false, false, false, false, false, false), "Correctly-rounded sin via shared math runtime.", "v01_op_table_parity::unop_float_math"),
            (FCos, "unop.fcos", Simple, Float, [], (false, false, false, false, false, false), "Correctly-rounded cos via shared math runtime.", "v01_op_table_parity::unop_float_math"),
            (Not, "unop.not", Simple, Bool, [], (false, false, false, false, false, false), "Logical boolean negation.", "v01_op_table_parity::unop_scalar_ops"),
            (BitNot, "unop.bit_not", Simple, Int, [], (false, false, false, false, false, false), "Bitwise one's-complement negation.", "v01_op_table_parity::unop_scalar_ops"),
            (CountOnes, "unop.count_ones", Simple, UnsignedInt, [], (false, false, false, false, false, false), "Population count of set bits.", "v01_op_table_parity::unop_scalar_ops"),
            (LeadingZeros, "unop.leading_zeros", Simple, UnsignedInt, [], (false, false, false, false, false, false), "Leading zero bits (returns bit width for 0).", "v01_op_table_parity::unop_scalar_ops"),
            (TrailingZeros, "unop.trailing_zeros", Simple, UnsignedInt, [], (false, false, false, false, false, false), "Trailing zero bits (returns bit width for 0).", "v01_op_table_parity::unop_scalar_ops"),
            (VecNeg, "unop.vec_neg", Complex, VecSame, [], (false, false, false, false, false, false), "Lane-wise f32 negation.", "v01_op_table_parity::vec_mat_ops"),
            (VecLen, "unop.vec_len", Complex, VecToF32, [], (false, false, false, false, false, false), "Euclidean length sqrt(dot(v, v)).", "v01_op_table_parity::vec_mat_ops"),
            (VecNormalize, "unop.vec_normalize", Complex, VecSame, [], (false, false, false, false, false, false), "Unit vector or zero vector when length == 0.0.", "v01_op_table_parity::vec_mat_ops"),
        }
    };
}

/// Exhaustively matches a `UnOp` against the generated `Simple` arms and explicit `Complex` arms (no wildcard).
#[doc(hidden)]
#[macro_export]
macro_rules! __slime_dispatch_unop_match {
    ($op:expr, $simple:expr, { $($arm:tt)* };
        checked_neg: $cn:ident,
        wrap_neg: $wn:ident,
        fneg: $fn_:ident,
        not: $not:ident,
        bit_not: $bn:ident,
        bit_count: [$(($bc:ident, $($bc_r:tt)*)),* $(,)?],
        float_intr: [$(($fi:ident, $($fi_r:tt)*)),* $(,)?],
        float_math: [$(($fm:ident, $($fm_r:tt)*)),* $(,)?],
    ) => {
        match $op {
            $crate::UnOp::$cn
            | $crate::UnOp::$wn
            | $crate::UnOp::$fn_
            | $crate::UnOp::$not
            | $crate::UnOp::$bn
            | $($crate::UnOp::$bc)|*
            | $($crate::UnOp::$fi)|*
            | $($crate::UnOp::$fm)|* => $simple,
            $($arm)*
        }
    };
}

#[macro_export]
macro_rules! dispatch_unop {
    ($op:expr, simple => $simple:expr, $($arm:tt)*) => {{
        use $crate::__slime_dispatch_unop_match as __slime_cb;
        $crate::for_each_simple_unop!(__slime_cb, $op, $simple, { $($arm)* };)
    }};
}

/// Defines the canonical list of simple scalar `CastKind` variants and their backend lowerings.
#[macro_export]
macro_rules! for_each_simple_cast {
    ($cb:ident $(, $($extra:tt)*)?) => {
        $cb! {
            $($($extra)*)?
            ext_trunc: [
                (I32ToI64, I32, i32, I64, i64, as, sextend, "sext i32", "i64"),
                (U32ToU64, U32, u32, U64, u64, as, uextend, "zext i32", "i64"),
                (U32ToI64, U32, u32, I64, i64, as, uextend, "zext i32", "i64"),
                (I64ToI32Trunc, I64, i64, I32, i32, as, ireduce, "trunc i64", "i32"),
            ],
            noop_wrap: [
                (I32ToU32Wrap, I32, i32, U32, u32),
                (U32ToI32Wrap, U32, u32, I32, i32),
                (I64ToU64Wrap, I64, i64, U64, u64),
                (U64ToI64Wrap, U64, u64, I64, i64),
            ],
            int_to_float: [
                (I32ToF32, I32, i32, F32, f32, fcvt_from_sint, "sitofp i32", "float"),
                (I32ToF64, I32, i32, F64, f64, fcvt_from_sint, "sitofp i32", "double"),
                (I64ToF32, I64, i64, F32, f32, fcvt_from_sint, "sitofp i64", "float"),
                (I64ToF64, I64, i64, F64, f64, fcvt_from_sint, "sitofp i64", "double"),
                (U32ToF32, U32, u32, F32, f32, fcvt_from_uint, "uitofp i32", "float"),
                (U32ToF64, U32, u32, F64, f64, fcvt_from_uint, "uitofp i32", "double"),
                (U64ToF32, U64, u64, F32, f32, fcvt_from_uint, "uitofp i64", "float"),
                (U64ToF64, U64, u64, F64, f64, fcvt_from_uint, "uitofp i64", "double"),
            ],
            float_to_float: [
                (F32ToF64, F32, f32, F64, f64, fpromote, "fpext float", "double"),
                (F64ToF32, F64, f64, F32, f32, fdemote,  "fptrunc double", "float"),
            ],
            bitcast: [
                (F32ToBits, F32, f32, U32, u32, to_bits,   I32, "float", "i32"),
                (F64ToBits, F64, f64, U64, u64, to_bits,   I64, "double", "i64"),
                (BitsToF32, U32, u32, F32, f32, from_bits, F32, "i32", "float"),
                (BitsToF64, U64, u64, F64, f64, from_bits, F64, "i64", "double"),
            ],
            bool_u32: {
                to_u32: BoolToU32,
                to_bool: U32ToBool,
            },
            checked_int: {
                i64_to_i32: I64ToI32Checked,
                u64_to_u32: U64ToU32Checked,
                i32_to_u32: I32ToU32Checked,
                u32_to_i32: U32ToI32Checked,
                i64_to_u64: I64ToU64Checked,
                u64_to_i64: U64ToI64Checked,
            },
        }
    };
}

/// Exhaustively matches a `CastKind` against the generated `Simple` arms and explicit `Complex` arms (no wildcard).
#[doc(hidden)]
#[macro_export]
macro_rules! __slime_dispatch_cast_match {
    ($kind:expr, $simple:expr, { $($arm:tt)* };
        ext_trunc: [$(($et:ident, $($et_r:tt)*)),* $(,)?],
        noop_wrap: [$(($nw:ident, $($nw_r:tt)*)),* $(,)?],
        int_to_float: [$(($itf:ident, $($itf_r:tt)*)),* $(,)?],
        float_to_float: [$(($ftf:ident, $($ftf_r:tt)*)),* $(,)?],
        bitcast: [$(($bc:ident, $($bc_r:tt)*)),* $(,)?],
        bool_u32: { to_u32: $b2u:ident, to_bool: $u2b:ident $(,)? },
        checked_int: {
            i64_to_i32: $c1:ident,
            u64_to_u32: $c2:ident,
            i32_to_u32: $c3:ident,
            u32_to_i32: $c4:ident,
            i64_to_u64: $c5:ident,
            u64_to_i64: $c6:ident $(,)?
        },
    ) => {
        match $kind {
            $($crate::CastKind::$et)|*
            | $($crate::CastKind::$nw)|*
            | $($crate::CastKind::$itf)|*
            | $($crate::CastKind::$ftf)|*
            | $($crate::CastKind::$bc)|*
            | $crate::CastKind::$b2u
            | $crate::CastKind::$u2b
            | $crate::CastKind::$c1
            | $crate::CastKind::$c2
            | $crate::CastKind::$c3
            | $crate::CastKind::$c4
            | $crate::CastKind::$c5
            | $crate::CastKind::$c6 => $simple,
            $($arm)*
        }
    };
}

#[macro_export]
macro_rules! dispatch_cast {
    ($kind:expr, simple => $simple:expr, $($arm:tt)*) => {{
        use $crate::__slime_dispatch_cast_match as __slime_cb;
        $crate::for_each_simple_cast!(__slime_cb, $kind, $simple, { $($arm)* };)
    }};
}

/// Defines metadata for ALL 34 `CastKind` variants (single source of truth).
#[macro_export]
macro_rules! for_each_cast {
    ($cb:ident $(, $($extra:tt)*)?) => {
        $cb! {
            $($($extra)*)?
            (I32ToI64, "cast.i32_to_i64", Simple, I32, I64, [], (false, false, false, false, false, false), "Sign-extend i32 to i64.", "v01_op_table_parity::cast_all_ops"),
            (I64ToI32Checked, "cast.i64_to_i32_checked", Simple, I64, I32, [IntegerOverflow], (false, true, false, false, false, false), "Checked narrow i64 to i32; traps IntegerOverflow outside [i32::MIN, i32::MAX].", "v01_op_table_parity::cast_all_ops"),
            (I64ToI32Trunc, "cast.i64_to_i32_trunc", Simple, I64, I32, [], (false, false, false, false, false, false), "Truncate low 32 bits of i64 to i32.", "v01_op_table_parity::cast_all_ops"),
            (U32ToU64, "cast.u32_to_u64", Simple, U32, U64, [], (false, false, false, false, false, false), "Zero-extend u32 to u64.", "v01_op_table_parity::cast_all_ops"),
            (U32ToI64, "cast.u32_to_i64", Simple, U32, I64, [], (false, false, false, false, false, false), "Zero-extend u32 to i64.", "v01_op_table_parity::cast_all_ops"),
            (U64ToU32Checked, "cast.u64_to_u32_checked", Simple, U64, U32, [IntegerOverflow], (false, true, false, false, false, false), "Checked narrow u64 to u32; traps IntegerOverflow above u32::MAX.", "v01_op_table_parity::cast_all_ops"),
            (I64ToU64Checked, "cast.i64_to_u64_checked", Simple, I64, U64, [IntegerOverflow], (false, true, false, false, false, false), "Checked signedness cast i64 to u64; traps IntegerOverflow on negative.", "v01_op_table_parity::cast_all_ops"),
            (U64ToI64Checked, "cast.u64_to_i64_checked", Simple, U64, I64, [IntegerOverflow], (false, true, false, false, false, false), "Checked signedness cast u64 to i64; traps IntegerOverflow above i64::MAX.", "v01_op_table_parity::cast_all_ops"),
            (I32ToU32Checked, "cast.i32_to_u32_checked", Simple, I32, U32, [IntegerOverflow], (false, true, false, false, false, false), "Checked signedness cast i32 to u32; traps IntegerOverflow on negative.", "v01_op_table_parity::cast_all_ops"),
            (U32ToI32Checked, "cast.u32_to_i32_checked", Simple, U32, I32, [IntegerOverflow], (false, true, false, false, false, false), "Checked signedness cast u32 to i32; traps IntegerOverflow above i32::MAX.", "v01_op_table_parity::cast_all_ops"),
            (I32ToU32Wrap, "cast.i32_to_u32_wrap", Simple, I32, U32, [], (false, false, false, false, false, false), "Bit-preserving reinterpret i32 as u32.", "v01_op_table_parity::cast_all_ops"),
            (U32ToI32Wrap, "cast.u32_to_i32_wrap", Simple, U32, I32, [], (false, false, false, false, false, false), "Bit-preserving reinterpret u32 as i32.", "v01_op_table_parity::cast_all_ops"),
            (I32ToF32, "cast.i32_to_f32", Simple, I32, F32, [], (false, false, false, false, false, false), "Round-to-nearest-even signed i32 to f32.", "v01_op_table_parity::cast_all_ops"),
            (I32ToF64, "cast.i32_to_f64", Simple, I32, F64, [], (false, false, false, false, false, false), "Exact signed i32 to f64.", "v01_op_table_parity::cast_all_ops"),
            (I64ToF32, "cast.i64_to_f32", Simple, I64, F32, [], (false, false, false, false, false, false), "Round-to-nearest-even signed i64 to f32.", "v01_op_table_parity::cast_all_ops"),
            (U64ToF32, "cast.u64_to_f32", Simple, U64, F32, [], (false, false, false, false, false, false), "Round-to-nearest-even unsigned u64 to f32.", "v01_op_table_parity::cast_all_ops"),
            (U64ToF64, "cast.u64_to_f64", Simple, U64, F64, [], (false, false, false, false, false, false), "Round-to-nearest-even unsigned u64 to f64.", "v01_op_table_parity::cast_all_ops"),
            (I64ToF64, "cast.i64_to_f64", Simple, I64, F64, [], (false, false, false, false, false, false), "Round-to-nearest-even signed i64 to f64.", "v01_op_table_parity::cast_all_ops"),
            (U32ToF32, "cast.u32_to_f32", Simple, U32, F32, [], (false, false, false, false, false, false), "Round-to-nearest-even unsigned u32 to f32.", "v01_op_table_parity::cast_all_ops"),
            (U32ToF64, "cast.u32_to_f64", Simple, U32, F64, [], (false, false, false, false, false, false), "Exact unsigned u32 to f64.", "v01_op_table_parity::cast_all_ops"),
            (F32ToF64, "cast.f32_to_f64", Simple, F32, F64, [], (false, false, false, false, false, false), "Exact widen f32 to f64.", "v01_op_table_parity::cast_all_ops"),
            (F64ToF32, "cast.f64_to_f32", Simple, F64, F32, [], (false, false, false, false, false, false), "Round-to-nearest-even narrow f64 to f32.", "v01_op_table_parity::cast_all_ops"),
            (F32ToI32Checked, "cast.f32_to_i32_checked", Complex, F32, I32, [IntegerOverflow], (false, true, false, false, false, false), "Truncate toward zero; traps IntegerOverflow on NaN, Inf, or outside [-2^31, 2^31).", "v01_op_table_parity::cast_float_to_int"),
            (F32ToU32Checked, "cast.f32_to_u32_checked", Complex, F32, U32, [IntegerOverflow], (false, true, false, false, false, false), "Truncate toward zero; traps IntegerOverflow on NaN, Inf, or outside [0, 2^32).", "v01_op_table_parity::cast_float_to_int"),
            (F64ToU32Checked, "cast.f64_to_u32_checked", Complex, F64, U32, [IntegerOverflow], (false, true, false, false, false, false), "Truncate toward zero; traps IntegerOverflow on NaN, Inf, or outside [0, 2^32).", "v01_op_table_parity::cast_float_to_int"),
            (F64ToI64Checked, "cast.f64_to_i64_checked", Complex, F64, I64, [IntegerOverflow], (false, true, false, false, false, false), "Truncate toward zero; traps IntegerOverflow on NaN, Inf, or outside [-2^63, 2^63).", "v01_op_table_parity::cast_float_to_int"),
            (I64ToU64Wrap, "cast.i64_to_u64_wrap", Simple, I64, U64, [], (false, false, false, false, false, false), "Bit-preserving reinterpret i64 as u64.", "v01_op_table_parity::cast_all_ops"),
            (U64ToI64Wrap, "cast.u64_to_i64_wrap", Simple, U64, I64, [], (false, false, false, false, false, false), "Bit-preserving reinterpret u64 as i64.", "v01_op_table_parity::cast_all_ops"),
            (F32ToBits, "cast.f32_to_bits", Simple, F32, U32, [], (false, false, false, false, false, false), "Exact IEEE-754 bit reinterpret f32 to u32.", "v01_op_table_parity::cast_all_ops"),
            (F64ToBits, "cast.f64_to_bits", Simple, F64, U64, [], (false, false, false, false, false, false), "Exact IEEE-754 bit reinterpret f64 to u64.", "v01_op_table_parity::cast_all_ops"),
            (BitsToF32, "cast.bits_to_f32", Simple, U32, F32, [], (false, false, false, false, false, false), "Exact IEEE-754 bit reinterpret u32 to f32.", "v01_op_table_parity::cast_all_ops"),
            (BitsToF64, "cast.bits_to_f64", Simple, U64, F64, [], (false, false, false, false, false, false), "Exact IEEE-754 bit reinterpret u64 to f64.", "v01_op_table_parity::cast_all_ops"),
            (BoolToU32, "cast.bool_to_u32", Simple, Bool, U32, [], (false, false, false, false, false, false), "Zero-extend canonical bool (0/1) to u32.", "v01_op_table_parity::cast_all_ops"),
            (U32ToBool, "cast.u32_to_bool", Simple, U32, Bool, [], (false, false, false, false, false, false), "Convert u32 to bool (nonzero -> true).", "v01_op_table_parity::cast_all_ops"),
        }
    };
}
