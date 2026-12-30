//! Backend operation dispatch generated directly from `slime_mir::ops::table_defs`.
//!
//! Adding a simple `BinOp`, `UnOp`, or `CastKind` in `slime-mir/src/ops/table_defs.rs`
//! automatically reaches this backend with zero edits here.

use slime_mir::{BinOp, CastKind, TrapCode, TrapOperandKind, UnOp};

use crate::numeric::ops::{step_trap, StepErr};
use crate::value::Value;

macro_rules! vm_simple_binop {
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
        pub(crate) fn eval_simple_binop(op: BinOp, l: &Value, r: &Value) -> Result<Option<Value>, StepErr> {
            let out = match (op, l, r) {
                $(
                    (BinOp::$wv, Value::I32(a), Value::I32(b)) => Value::I32(a.$wfn(*b)),
                    (BinOp::$wv, Value::I64(a), Value::I64(b)) => Value::I64(a.$wfn(*b)),
                    (BinOp::$wv, Value::U32(a), Value::U32(b)) => Value::U32(a.$wfn(*b)),
                    (BinOp::$wv, Value::U64(a), Value::U64(b)) => Value::U64(a.$wfn(*b)),
                )*
                $(
                    (BinOp::$bv, Value::I32(a), Value::I32(b)) => Value::I32(*a $bop *b),
                    (BinOp::$bv, Value::I64(a), Value::I64(b)) => Value::I64(*a $bop *b),
                    (BinOp::$bv, Value::U32(a), Value::U32(b)) => Value::U32(*a $bop *b),
                    (BinOp::$bv, Value::U64(a), Value::U64(b)) => Value::U64(*a $bop *b),
                )*
                $(
                    (BinOp::$lv, Value::Bool(a), Value::Bool(b)) => Value::Bool(*a $lop *b),
                )*
                $(
                    (BinOp::$cv, Value::I32(a), Value::I32(b)) => Value::I32(
                        a.$cfn(*b).ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::$ti32, *a as i64 as u64, *b as i64 as u64))?,
                    ),
                    (BinOp::$cv, Value::I64(a), Value::I64(b)) => Value::I64(
                        a.$cfn(*b).ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::$ti64, *a as u64, *b as u64))?,
                    ),
                    (BinOp::$cv, Value::U32(a), Value::U32(b)) => Value::U32(
                        a.$cfn(*b).ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::$tu32, *a as u64, *b as u64))?,
                    ),
                    (BinOp::$cv, Value::U64(a), Value::U64(b)) => Value::U64(
                        a.$cfn(*b).ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::$tu64, *a, *b))?,
                    ),
                )*
                $(
                    (BinOp::$sv, Value::I32(a), Value::I32(b)) => Value::I32(a.$sfn(*b)),
                    (BinOp::$sv, Value::I64(a), Value::I64(b)) => Value::I64(a.$sfn(*b)),
                    (BinOp::$sv, Value::U32(a), Value::U32(b)) => Value::U32(a.$sfn(*b)),
                    (BinOp::$sv, Value::U64(a), Value::U64(b)) => Value::U64(a.$sfn(*b)),
                )*
                $(
                    (BinOp::$fv, Value::F32(a), Value::F32(b)) => Value::F32(slime_math::canon_f32(*a $fop *b)),
                    (BinOp::$fv, Value::F64(a), Value::F64(b)) => Value::F64(slime_math::canon_f64(*a $fop *b)),
                )*
                $(
                    (BinOp::$mv, Value::F32(a), Value::F32(b)) => Value::F32(slime_math::$m32(*a, *b)),
                    (BinOp::$mv, Value::F64(a), Value::F64(b)) => Value::F64(slime_math::$m64(*a, *b)),
                )*
                $(
                    (BinOp::$ov, Value::Bool(a), Value::Bool(b)) => Value::Bool(*a $oop *b),
                    (BinOp::$ov, Value::I32(a), Value::I32(b)) => Value::Bool(*a $oop *b),
                    (BinOp::$ov, Value::I64(a), Value::I64(b)) => Value::Bool(*a $oop *b),
                    (BinOp::$ov, Value::U32(a), Value::U32(b)) => Value::Bool(*a $oop *b),
                    (BinOp::$ov, Value::U64(a), Value::U64(b)) => Value::Bool(*a $oop *b),
                    (BinOp::$ov, Value::F32(a), Value::F32(b)) => Value::Bool(*a $oop *b),
                    (BinOp::$ov, Value::F64(a), Value::F64(b)) => Value::Bool(*a $oop *b),
                )*
                _ => return Ok(None),
            };
            Ok(Some(out))
        }
    };
}
slime_mir::for_each_simple_binop!(vm_simple_binop);

macro_rules! vm_simple_unop {
    (
        checked_neg: $cneg:ident,
        wrap_neg: $wneg:ident,
        fneg: $fneg:ident,
        not: $not:ident,
        bit_not: $bnot:ident,
        bit_count: [ $(($bcv:ident, $bcfn:ident, $bccl:ident, $bcll:literal, $bcextra:literal)),* $(,)? ],
        float_intr: [ $(($fiv:ident, $fifn:ident, $ficl:ident, $fill:literal, $ficanon:tt, $fism:tt)),* $(,)? ],
        float_math: [ $(($fmv:ident, $fmname:literal, $fm32:ident, $fm64:ident, $fmc32:ident, $fmc64:ident, $fmcanon:tt)),* $(,)? ],
    ) => {
        pub(crate) fn eval_simple_unop(op: UnOp, v: &Value) -> Result<Option<Value>, StepErr> {
            let out = match (op, v) {
                (UnOp::$cneg, Value::I32(x)) => Value::I32(
                    x.checked_neg().ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::NegOverflowI32, *x as i64 as u64, 0))?,
                ),
                (UnOp::$cneg, Value::I64(x)) => Value::I64(
                    x.checked_neg().ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::NegOverflowI64, *x as u64, 0))?,
                ),
                (UnOp::$wneg, Value::I32(x)) => Value::I32(x.wrapping_neg()),
                (UnOp::$wneg, Value::I64(x)) => Value::I64(x.wrapping_neg()),
                (UnOp::$wneg, Value::U32(x)) => Value::U32(x.wrapping_neg()),
                (UnOp::$wneg, Value::U64(x)) => Value::U64(x.wrapping_neg()),
                (UnOp::$fneg, Value::F32(x)) => Value::F32(-*x),
                (UnOp::$fneg, Value::F64(x)) => Value::F64(-*x),
                (UnOp::$not, Value::Bool(b)) => Value::Bool(!*b),
                (UnOp::$bnot, Value::I32(x)) => Value::I32(!*x),
                (UnOp::$bnot, Value::I64(x)) => Value::I64(!*x),
                (UnOp::$bnot, Value::U32(x)) => Value::U32(!*x),
                (UnOp::$bnot, Value::U64(x)) => Value::U64(!*x),
                $(
                    (UnOp::$bcv, Value::U32(x)) => Value::U32(x.$bcfn()),
                    (UnOp::$bcv, Value::U64(x)) => Value::U64(x.$bcfn().into()),
                )*
                $(
                    (UnOp::$fiv, Value::F32(x)) => Value::F32(vm_simple_unop!(@fintr_f32 $fifn, *x, $ficanon, $fism)),
                    (UnOp::$fiv, Value::F64(x)) => Value::F64(vm_simple_unop!(@fintr_f64 $fifn, *x, $ficanon, $fism)),
                )*
                $(
                    (UnOp::$fmv, Value::F32(x)) => Value::F32(vm_simple_unop!(@fmath_f32 $fm32, *x, $fmcanon)),
                    (UnOp::$fmv, Value::F64(x)) => Value::F64(vm_simple_unop!(@fmath_f64 $fm64, *x, $fmcanon)),
                )*
                _ => return Ok(None),
            };
            Ok(Some(out))
        }
    };
    (@fintr_f32 $fn:ident, $x:expr, $canon:tt, true) => { slime_math::sqrtf($x) };
    (@fintr_f32 $fn:ident, $x:expr, true, false) => { slime_math::canon_f32(($x).$fn()) };
    (@fintr_f32 $fn:ident, $x:expr, false, false) => { ($x).$fn() };
    (@fintr_f64 $fn:ident, $x:expr, $canon:tt, true) => { slime_math::sqrt($x) };
    (@fintr_f64 $fn:ident, $x:expr, true, false) => { slime_math::canon_f64(($x).$fn()) };
    (@fintr_f64 $fn:ident, $x:expr, false, false) => { ($x).$fn() };
    (@fmath_f32 $fn:ident, $x:expr, true) => { slime_math::canon_f32(($x).round()) };
    (@fmath_f32 $fn:ident, $x:expr, false) => { slime_math::$fn($x) };
    (@fmath_f64 $fn:ident, $x:expr, true) => { slime_math::canon_f64(($x).round()) };
    (@fmath_f64 $fn:ident, $x:expr, false) => { slime_math::$fn($x) };
}
slime_mir::for_each_simple_unop!(vm_simple_unop);

macro_rules! vm_simple_cast {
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
        pub(crate) fn eval_simple_cast(kind: CastKind, v: &Value) -> Result<Option<Value>, StepErr> {
            let out = match (kind, v) {
                $(
                    (CastKind::$ev, Value::$esrc(x)) => Value::$edst(*x as $edstt),
                )*
                $(
                    (CastKind::$nv, Value::$nsrc(x)) => Value::$ndst(*x as $ndstt),
                )*
                $(
                    (CastKind::$iv, Value::$isrc(x)) => Value::$idst(*x as $idstt),
                )*
                $(
                    (CastKind::$fv, Value::$fsrc(x)) => Value::$fdst(*x as $fdstt),
                )*
                $(
                    (CastKind::$bv, Value::$bsrc(x)) => Value::$bdst(vm_simple_cast!(@bit $bkind, *x, $bdstt)),
                )*
                (CastKind::$btu, Value::Bool(b)) => Value::U32(*b as u32),
                (CastKind::$utb, Value::U32(x)) => Value::Bool(*x != 0),
                (CastKind::$c64_32, Value::I64(x)) => Value::I32(
                    i32::try_from(*x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, *x as u64, 0))?,
                ),
                (CastKind::$cu64_32, Value::U64(x)) => Value::U32(
                    u32::try_from(*x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, *x, 0))?,
                ),
                (CastKind::$ci32_u32, Value::I32(x)) => Value::U32(
                    u32::try_from(*x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, *x as i64 as u64, 0))?,
                ),
                (CastKind::$cu32_i32, Value::U32(x)) => Value::I32(
                    i32::try_from(*x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, *x as u64, 0))?,
                ),
                (CastKind::$ci64_u64, Value::I64(x)) => Value::U64(
                    u64::try_from(*x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, *x as u64, 0))?,
                ),
                (CastKind::$cu64_i64, Value::U64(x)) => Value::I64(
                    i64::try_from(*x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, *x, 0))?,
                ),
                _ => return Ok(None),
            };
            Ok(Some(out))
        }
    };
    (@bit to_bits, $x:expr, $dst:ty) => { ($x).to_bits() };
    (@bit from_bits, $x:expr, $dst:ty) => { <$dst>::from_bits($x) };
}
slime_mir::for_each_simple_cast!(vm_simple_cast);
