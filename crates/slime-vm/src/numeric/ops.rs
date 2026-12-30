
use slime_mir::*;

use crate::value::*;
use crate::vm::*;

pub(crate) fn eval_binop(op: BinOp, l: Value, r: Value, span: Span) -> Result<Value, StepErr> {
    Ok(match (op, l, r) {
        // Checked integer arithmetic
        (BinOp::CheckedAdd, Value::I32(a), Value::I32(b)) => Value::I32(
            a.checked_add(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::AddI32, a as i64 as u64, b as i64 as u64))?,
        ),
        (BinOp::CheckedAdd, Value::I64(a), Value::I64(b)) => Value::I64(
            a.checked_add(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::AddI64, a as u64, b as u64))?,
        ),
        (BinOp::CheckedAdd, Value::U32(a), Value::U32(b)) => Value::U32(
            a.checked_add(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::AddU32, a as u64, b as u64))?,
        ),
        (BinOp::CheckedAdd, Value::U64(a), Value::U64(b)) => Value::U64(
            a.checked_add(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::AddU64, a, b))?,
        ),
        (BinOp::CheckedSub, Value::I32(a), Value::I32(b)) => Value::I32(
            a.checked_sub(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::SubI32, a as i64 as u64, b as i64 as u64))?,
        ),
        (BinOp::CheckedSub, Value::I64(a), Value::I64(b)) => Value::I64(
            a.checked_sub(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::SubI64, a as u64, b as u64))?,
        ),
        (BinOp::CheckedSub, Value::U32(a), Value::U32(b)) => Value::U32(
            a.checked_sub(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::SubU32, a as u64, b as u64))?,
        ),
        (BinOp::CheckedSub, Value::U64(a), Value::U64(b)) => Value::U64(
            a.checked_sub(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::SubU64, a, b))?,
        ),
        (BinOp::CheckedMul, Value::I32(a), Value::I32(b)) => Value::I32(
            a.checked_mul(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::MulI32, a as i64 as u64, b as i64 as u64))?,
        ),
        (BinOp::CheckedMul, Value::I64(a), Value::I64(b)) => Value::I64(
            a.checked_mul(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::MulI64, a as u64, b as u64))?,
        ),
        (BinOp::CheckedMul, Value::U32(a), Value::U32(b)) => Value::U32(
            a.checked_mul(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::MulU32, a as u64, b as u64))?,
        ),
        (BinOp::CheckedMul, Value::U64(a), Value::U64(b)) => Value::U64(
            a.checked_mul(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::MulU64, a, b))?,
        ),
        (BinOp::CheckedDiv, Value::I32(a), Value::I32(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroI32, a as i64 as u64, 0));
            }
            Value::I32(
                a.checked_div(b)
                    .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::DivOverflowI32, a as i64 as u64, b as i64 as u64))?,
            )
        }
        (BinOp::CheckedDiv, Value::I64(a), Value::I64(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroI64, a as u64, 0));
            }
            Value::I64(
                a.checked_div(b)
                    .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::DivOverflowI64, a as u64, b as u64))?,
            )
        }
        (BinOp::CheckedDiv, Value::U32(a), Value::U32(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroU32, a as u64, 0));
            }
            Value::U32(a / b)
        }
        (BinOp::CheckedDiv, Value::U64(a), Value::U64(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroU64, a, 0));
            }
            Value::U64(a / b)
        }
        (BinOp::CheckedRem, Value::I32(a), Value::I32(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroI32, a as i64 as u64, 0));
            }
            Value::I32(
                a.checked_rem(b)
                    .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::RemOverflowI32, a as i64 as u64, b as i64 as u64))?,
            )
        }
        (BinOp::CheckedRem, Value::I64(a), Value::I64(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroI64, a as u64, 0));
            }
            Value::I64(
                a.checked_rem(b)
                    .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::RemOverflowI64, a as u64, b as u64))?,
            )
        }
        (BinOp::CheckedRem, Value::U32(a), Value::U32(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroU32, a as u64, 0));
            }
            Value::U32(a % b)
        }
        (BinOp::CheckedRem, Value::U64(a), Value::U64(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroU64, a, 0));
            }
            Value::U64(a % b)
        }
        // Wrapping arithmetic
        (BinOp::WrapAdd, Value::I32(a), Value::I32(b)) => Value::I32(a.wrapping_add(b)),
        (BinOp::WrapAdd, Value::I64(a), Value::I64(b)) => Value::I64(a.wrapping_add(b)),
        (BinOp::WrapAdd, Value::U32(a), Value::U32(b)) => Value::U32(a.wrapping_add(b)),
        (BinOp::WrapAdd, Value::U64(a), Value::U64(b)) => Value::U64(a.wrapping_add(b)),
        (BinOp::WrapSub, Value::I32(a), Value::I32(b)) => Value::I32(a.wrapping_sub(b)),
        (BinOp::WrapSub, Value::I64(a), Value::I64(b)) => Value::I64(a.wrapping_sub(b)),
        (BinOp::WrapSub, Value::U32(a), Value::U32(b)) => Value::U32(a.wrapping_sub(b)),
        (BinOp::WrapSub, Value::U64(a), Value::U64(b)) => Value::U64(a.wrapping_sub(b)),
        (BinOp::WrapMul, Value::I32(a), Value::I32(b)) => Value::I32(a.wrapping_mul(b)),
        (BinOp::WrapMul, Value::I64(a), Value::I64(b)) => Value::I64(a.wrapping_mul(b)),
        (BinOp::WrapMul, Value::U32(a), Value::U32(b)) => Value::U32(a.wrapping_mul(b)),
        (BinOp::WrapMul, Value::U64(a), Value::U64(b)) => Value::U64(a.wrapping_mul(b)),
        // Saturating arithmetic
        (BinOp::SatAdd, Value::I32(a), Value::I32(b)) => Value::I32(a.saturating_add(b)),
        (BinOp::SatAdd, Value::I64(a), Value::I64(b)) => Value::I64(a.saturating_add(b)),
        (BinOp::SatAdd, Value::U32(a), Value::U32(b)) => Value::U32(a.saturating_add(b)),
        (BinOp::SatAdd, Value::U64(a), Value::U64(b)) => Value::U64(a.saturating_add(b)),
        (BinOp::SatSub, Value::I32(a), Value::I32(b)) => Value::I32(a.saturating_sub(b)),
        (BinOp::SatSub, Value::I64(a), Value::I64(b)) => Value::I64(a.saturating_sub(b)),
        (BinOp::SatSub, Value::U32(a), Value::U32(b)) => Value::U32(a.saturating_sub(b)),
        (BinOp::SatSub, Value::U64(a), Value::U64(b)) => Value::U64(a.saturating_sub(b)),
        (BinOp::SatMul, Value::I32(a), Value::I32(b)) => Value::I32(a.saturating_mul(b)),
        (BinOp::SatMul, Value::I64(a), Value::I64(b)) => Value::I64(a.saturating_mul(b)),
        (BinOp::SatMul, Value::U32(a), Value::U32(b)) => Value::U32(a.saturating_mul(b)),
        (BinOp::SatMul, Value::U64(a), Value::U64(b)) => Value::U64(a.saturating_mul(b)),
        // Bitwise & checked shifts
        (BinOp::BitAnd, Value::I32(a), Value::I32(b)) => Value::I32(a & b),
        (BinOp::BitAnd, Value::I64(a), Value::I64(b)) => Value::I64(a & b),
        (BinOp::BitAnd, Value::U32(a), Value::U32(b)) => Value::U32(a & b),
        (BinOp::BitAnd, Value::U64(a), Value::U64(b)) => Value::U64(a & b),
        (BinOp::BitOr, Value::I32(a), Value::I32(b)) => Value::I32(a | b),
        (BinOp::BitOr, Value::I64(a), Value::I64(b)) => Value::I64(a | b),
        (BinOp::BitOr, Value::U32(a), Value::U32(b)) => Value::U32(a | b),
        (BinOp::BitOr, Value::U64(a), Value::U64(b)) => Value::U64(a | b),
        (BinOp::BitXor, Value::I32(a), Value::I32(b)) => Value::I32(a ^ b),
        (BinOp::BitXor, Value::I64(a), Value::I64(b)) => Value::I64(a ^ b),
        (BinOp::BitXor, Value::U32(a), Value::U32(b)) => Value::U32(a ^ b),
        (BinOp::BitXor, Value::U64(a), Value::U64(b)) => Value::U64(a ^ b),
        (BinOp::Shl, Value::I32(a), Value::U32(b)) => {
            if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 32)); }
            Value::I32(a << b)
        }
        (BinOp::Shl, Value::U32(a), Value::U32(b)) => {
            if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 32)); }
            Value::U32(a << b)
        }
        (BinOp::Shl, Value::I64(a), Value::U32(b)) => {
            if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 64)); }
            Value::I64(a << b)
        }
        (BinOp::Shl, Value::U64(a), Value::U32(b)) => {
            if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 64)); }
            Value::U64(a << b)
        }
        (BinOp::Shr, Value::I32(a), Value::U32(b)) => {
            if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 32)); }
            Value::I32(a >> b)
        }
        (BinOp::Shr, Value::U32(a), Value::U32(b)) => {
            if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 32)); }
            Value::U32(a >> b)
        }
        (BinOp::Shr, Value::I64(a), Value::U32(b)) => {
            if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 64)); }
            Value::I64(a >> b)
        }
        (BinOp::Shr, Value::U64(a), Value::U32(b)) => {
            if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 64)); }
            Value::U64(a >> b)
        }
        // Float ops
        (BinOp::FAdd, Value::F32(a), Value::F32(b)) => Value::F32(slime_math::canon_f32(a + b)),
        (BinOp::FAdd, Value::F64(a), Value::F64(b)) => Value::F64(slime_math::canon_f64(a + b)),
        (BinOp::FSub, Value::F32(a), Value::F32(b)) => Value::F32(slime_math::canon_f32(a - b)),
        (BinOp::FSub, Value::F64(a), Value::F64(b)) => Value::F64(slime_math::canon_f64(a - b)),
        (BinOp::FMul, Value::F32(a), Value::F32(b)) => Value::F32(slime_math::canon_f32(a * b)),
        (BinOp::FMul, Value::F64(a), Value::F64(b)) => Value::F64(slime_math::canon_f64(a * b)),
        (BinOp::FDiv, Value::F32(a), Value::F32(b)) => Value::F32(slime_math::canon_f32(a / b)),
        (BinOp::FDiv, Value::F64(a), Value::F64(b)) => Value::F64(slime_math::canon_f64(a / b)),
        (BinOp::FRem, Value::F32(a), Value::F32(b)) => Value::F32(slime_math::fmodf(a, b)),
        (BinOp::FRem, Value::F64(a), Value::F64(b)) => Value::F64(slime_math::fmod(a, b)),
        (BinOp::FMin, Value::F32(a), Value::F32(b)) => Value::F32(slime_mir::semantics::min_f32(a, b)),
        (BinOp::FMin, Value::F64(a), Value::F64(b)) => Value::F64(slime_mir::semantics::min_f64(a, b)),
        (BinOp::FAtan2, Value::F32(y), Value::F32(x)) => Value::F32(slime_math::atan2f(y, x)),
        (BinOp::FPow, Value::F32(a), Value::F32(b)) => Value::F32(slime_math::powf(a, b)),
        (BinOp::FAtan2, Value::F64(y), Value::F64(x)) => Value::F64(slime_math::atan2(y, x)),
        (BinOp::FPow, Value::F64(a), Value::F64(b)) => Value::F64(slime_math::pow(a, b)),
        (BinOp::FMax, Value::F32(a), Value::F32(b)) => Value::F32(slime_mir::semantics::max_f32(a, b)),
        (BinOp::FMax, Value::F64(a), Value::F64(b)) => Value::F64(slime_mir::semantics::max_f64(a, b)),
        // Vector & Matrix ops
        (BinOp::VecAdd, Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] + b[0], a[1] + b[1]]),
        (BinOp::VecAdd, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] + b[0], a[1] + b[1], a[2] + b[2]]),
        (BinOp::VecAdd, Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]]),
        (BinOp::VecSub, Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] - b[0], a[1] - b[1]]),
        (BinOp::VecSub, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] - b[0], a[1] - b[1], a[2] - b[2]]),
        (BinOp::VecSub, Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]]),
        (BinOp::VecMul, Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] * b[0], a[1] * b[1]]),
        (BinOp::VecMul, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] * b[0], a[1] * b[1], a[2] * b[2]]),
        (BinOp::VecMul, Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] * b[0], a[1] * b[1], a[2] * b[2], a[3] * b[3]]),
        (BinOp::VecDiv, Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] / b[0], a[1] / b[1]]),
        (BinOp::VecDiv, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] / b[0], a[1] / b[1], a[2] / b[2]]),
        (BinOp::VecDiv, Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] / b[0], a[1] / b[1], a[2] / b[2], a[3] / b[3]]),
        (BinOp::VecScale, Value::Vec2(a), Value::F32(s)) => Value::Vec2([a[0] * s, a[1] * s]),
        (BinOp::VecScale, Value::Vec3(a), Value::F32(s)) => Value::Vec3([a[0] * s, a[1] * s, a[2] * s]),
        (BinOp::VecScale, Value::Vec4(a), Value::F32(s)) => Value::Vec4([a[0] * s, a[1] * s, a[2] * s, a[3] * s]),
        (BinOp::VecDot, Value::Vec2(a), Value::Vec2(b)) => Value::F32(a[0] * b[0] + a[1] * b[1]),
        (BinOp::VecDot, Value::Vec3(a), Value::Vec3(b)) => Value::F32(a[0] * b[0] + a[1] * b[1] + a[2] * b[2]),
        (BinOp::VecDot, Value::Vec4(a), Value::Vec4(b)) => Value::F32(a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]),
        (BinOp::VecCross, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]),
        (BinOp::MatVecMul, Value::Mat4(m), Value::Vec4(v)) => {
            // Column-major mat4 * vec4
            let mut out = [0.0f32; 4];
            for row in 0..4 {
                out[row] = m[row] * v[0] + m[4 + row] * v[1] + m[8 + row] * v[2] + m[12 + row] * v[3];
            }
            Value::Vec4(out)
        }
        (BinOp::MatMul, Value::Mat4(a), Value::Mat4(b)) => {
            let mut out = [0.0f32; 16];
            for col in 0..4 {
                for row in 0..4 {
                    out[col * 4 + row] = a[row] * b[col * 4]
                        + a[4 + row] * b[col * 4 + 1]
                        + a[8 + row] * b[col * 4 + 2]
                        + a[12 + row] * b[col * 4 + 3];
                }
            }
            Value::Mat4(out)
        }
        // Comparisons
        (BinOp::Eq, a, b) => Value::Bool(a == b),
        (BinOp::Ne, a, b) => Value::Bool(a != b),
        (BinOp::Lt, Value::Bool(a), Value::Bool(b)) => Value::Bool(!a & b),
        (BinOp::Lt, Value::I32(a), Value::I32(b)) => Value::Bool(a < b),
        (BinOp::Lt, Value::I64(a), Value::I64(b)) => Value::Bool(a < b),
        (BinOp::Lt, Value::U32(a), Value::U32(b)) => Value::Bool(a < b),
        (BinOp::Lt, Value::U64(a), Value::U64(b)) => Value::Bool(a < b),
        (BinOp::Lt, Value::F32(a), Value::F32(b)) => Value::Bool(a < b),
        (BinOp::Lt, Value::F64(a), Value::F64(b)) => Value::Bool(a < b),
        (BinOp::Le, Value::Bool(a), Value::Bool(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::I32(a), Value::I32(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::I64(a), Value::I64(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::U32(a), Value::U32(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::U64(a), Value::U64(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::F32(a), Value::F32(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::F64(a), Value::F64(b)) => Value::Bool(a <= b),
        (BinOp::Gt, Value::Bool(a), Value::Bool(b)) => Value::Bool(a & !b),
        (BinOp::Gt, Value::I32(a), Value::I32(b)) => Value::Bool(a > b),
        (BinOp::Gt, Value::I64(a), Value::I64(b)) => Value::Bool(a > b),
        (BinOp::Gt, Value::U32(a), Value::U32(b)) => Value::Bool(a > b),
        (BinOp::Gt, Value::U64(a), Value::U64(b)) => Value::Bool(a > b),
        (BinOp::Gt, Value::F32(a), Value::F32(b)) => Value::Bool(a > b),
        (BinOp::Gt, Value::F64(a), Value::F64(b)) => Value::Bool(a > b),
        (BinOp::Ge, Value::Bool(a), Value::Bool(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::I32(a), Value::I32(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::I64(a), Value::I64(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::U32(a), Value::U32(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::U64(a), Value::U64(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::F32(a), Value::F32(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::F64(a), Value::F64(b)) => Value::Bool(a >= b),
        // Logical
        (BinOp::And, Value::Bool(a), Value::Bool(b)) => Value::Bool(a && b),
        (BinOp::Or, Value::Bool(a), Value::Bool(b)) => Value::Bool(a || b),
        _ => return Err(StepErr::Error(VmError::Runtime(format!("invalid binop {:?} at {}", op, span)))),
    })
}
pub(crate) fn eval_unop(op: UnOp, v: Value, span: Span) -> Result<Value, StepErr> {
    Ok(match (op, v) {
        (UnOp::CheckedNeg, Value::I32(x)) => Value::I32(
            x.checked_neg()
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::NegOverflowI32, x as i64 as u64, 0))?,
        ),
        (UnOp::CheckedNeg, Value::I64(x)) => Value::I64(
            x.checked_neg()
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::NegOverflowI64, x as u64, 0))?,
        ),
        (UnOp::WrapNeg, Value::I32(x)) => Value::I32(x.wrapping_neg()),
        (UnOp::WrapNeg, Value::I64(x)) => Value::I64(x.wrapping_neg()),
        (UnOp::WrapNeg, Value::U32(x)) => Value::U32(x.wrapping_neg()),
        (UnOp::WrapNeg, Value::U64(x)) => Value::U64(x.wrapping_neg()),
        (UnOp::FExp, Value::F32(x)) => Value::F32(slime_math::expf(x)),
        (UnOp::FLog, Value::F32(x)) => Value::F32(slime_math::logf(x)),
        (UnOp::FLog2, Value::F32(x)) => Value::F32(slime_math::log2f(x)),
        (UnOp::FTan, Value::F32(x)) => Value::F32(slime_math::tanf(x)),
        (UnOp::FAbs, Value::F32(x)) => Value::F32(x.abs()),
        (UnOp::FSqrt, Value::F32(x)) => Value::F32(slime_math::sqrtf(x)),
        (UnOp::FFloor, Value::F32(x)) => Value::F32(slime_math::canon_f32(x.floor())),
        (UnOp::FCeil, Value::F32(x)) => Value::F32(slime_math::canon_f32(x.ceil())),
        (UnOp::FRound, Value::F32(x)) => Value::F32(slime_math::canon_f32(x.round())),
        (UnOp::FSin, Value::F32(x)) => Value::F32(slime_math::sinf(x)),
        (UnOp::FCos, Value::F32(x)) => Value::F32(slime_math::cosf(x)),
        (UnOp::FNeg, Value::F32(x)) => Value::F32(-x),
        (UnOp::FExp, Value::F64(x)) => Value::F64(slime_math::exp(x)),
        (UnOp::FLog, Value::F64(x)) => Value::F64(slime_math::log(x)),
        (UnOp::FLog2, Value::F64(x)) => Value::F64(slime_math::log2(x)),
        (UnOp::FTan, Value::F64(x)) => Value::F64(slime_math::tan(x)),
        (UnOp::FAbs, Value::F64(x)) => Value::F64(x.abs()),
        (UnOp::FSqrt, Value::F64(x)) => Value::F64(slime_math::sqrt(x)),
        (UnOp::FFloor, Value::F64(x)) => Value::F64(slime_math::canon_f64(x.floor())),
        (UnOp::FCeil, Value::F64(x)) => Value::F64(slime_math::canon_f64(x.ceil())),
        (UnOp::FRound, Value::F64(x)) => Value::F64(slime_math::canon_f64(x.round())),
        (UnOp::FSin, Value::F64(x)) => Value::F64(slime_math::sin(x)),
        (UnOp::FCos, Value::F64(x)) => Value::F64(slime_math::cos(x)),
        (UnOp::FNeg, Value::F64(x)) => Value::F64(-x),
        (UnOp::Not, Value::Bool(b)) => Value::Bool(!b),
        (UnOp::CountOnes, Value::U32(x)) => Value::U32(x.count_ones()),
        (UnOp::LeadingZeros, Value::U32(x)) => Value::U32(x.leading_zeros()),
        (UnOp::TrailingZeros, Value::U32(x)) => Value::U32(x.trailing_zeros()),
        (UnOp::CountOnes, Value::U64(x)) => Value::U64(x.count_ones().into()),
        (UnOp::LeadingZeros, Value::U64(x)) => Value::U64(x.leading_zeros().into()),
        (UnOp::TrailingZeros, Value::U64(x)) => Value::U64(x.trailing_zeros().into()),
        (UnOp::BitNot, Value::I32(x)) => Value::I32(!x),
        (UnOp::BitNot, Value::I64(x)) => Value::I64(!x),
        (UnOp::BitNot, Value::U32(x)) => Value::U32(!x),
        (UnOp::BitNot, Value::U64(x)) => Value::U64(!x),
        (UnOp::VecNeg, Value::Vec2(a)) => Value::Vec2([-a[0], -a[1]]),
        (UnOp::VecNeg, Value::Vec3(a)) => Value::Vec3([-a[0], -a[1], -a[2]]),
        (UnOp::VecNeg, Value::Vec4(a)) => Value::Vec4([-a[0], -a[1], -a[2], -a[3]]),
        (UnOp::VecLen, Value::Vec2(a)) => Value::F32((a[0] * a[0] + a[1] * a[1]).sqrt()),
        (UnOp::VecLen, Value::Vec3(a)) => Value::F32((a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()),
        (UnOp::VecLen, Value::Vec4(a)) => Value::F32((a[0] * a[0] + a[1] * a[1] + a[2] * a[2] + a[3] * a[3]).sqrt()),
        (UnOp::VecNormalize, Value::Vec2(a)) => {
            let l = (a[0] * a[0] + a[1] * a[1]).sqrt();
            if l == 0.0 { Value::Vec2([0.0, 0.0]) } else { Value::Vec2([a[0] / l, a[1] / l]) }
        }
        (UnOp::VecNormalize, Value::Vec3(a)) => {
            let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
            if l == 0.0 { Value::Vec3([0.0, 0.0, 0.0]) } else { Value::Vec3([a[0] / l, a[1] / l, a[2] / l]) }
        }
        (UnOp::VecNormalize, Value::Vec4(a)) => {
            let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2] + a[3] * a[3]).sqrt();
            if l == 0.0 { Value::Vec4([0.0, 0.0, 0.0, 0.0]) } else { Value::Vec4([a[0] / l, a[1] / l, a[2] / l, a[3] / l]) }
        }
        _ => return Err(StepErr::Error(VmError::Runtime(format!("invalid unop {:?} at {}", op, span)))),
    })
}
pub(crate) fn eval_cast(kind: CastKind, v: Value, span: Span) -> Result<Value, StepErr> {
    Ok(match (kind, v) {
        (CastKind::I32ToI64, Value::I32(x)) => Value::I64(x as i64),
        (CastKind::I64ToI32Checked, Value::I64(x)) => Value::I32(
            i32::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, x as u64, 0))?,
        ),
        (CastKind::I64ToI32Trunc, Value::I64(x)) => Value::I32(x as i32),
        (CastKind::U32ToI64, Value::U32(x)) => Value::I64(i64::from(x)),
        (CastKind::U32ToU64, Value::U32(x)) => Value::U64(x as u64),
        (CastKind::I64ToU64Checked, Value::I64(x)) => Value::U64(
            u64::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, x as u64, 0))?,
        ),
        (CastKind::U64ToI64Checked, Value::U64(x)) => Value::I64(
            i64::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, x, 0))?,
        ),
        (CastKind::U64ToU32Checked, Value::U64(x)) => Value::U32(
            u32::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, x, 0))?,
        ),
        (CastKind::I32ToU32Checked, Value::I32(x)) => Value::U32(
            u32::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, x as i64 as u64, 0))?,
        ),
        (CastKind::U32ToI32Checked, Value::U32(x)) => Value::I32(
            i32::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, x as u64, 0))?,
        ),
        (CastKind::I32ToU32Wrap, Value::I32(x)) => Value::U32(x as u32),
        (CastKind::U32ToI32Wrap, Value::U32(x)) => Value::I32(x as i32),
        (CastKind::I32ToF32, Value::I32(x)) => Value::F32(x as f32),
        (CastKind::I32ToF64, Value::I32(x)) => Value::F64(x as f64),
        (CastKind::I64ToF32, Value::I64(x)) => Value::F32(x as f32),
        (CastKind::U64ToF32, Value::U64(x)) => Value::F32(x as f32),
        (CastKind::U64ToF64, Value::U64(x)) => Value::F64(x as f64),
        (CastKind::I64ToF64, Value::I64(x)) => Value::F64(x as f64),
        (CastKind::U32ToF32, Value::U32(x)) => Value::F32(x as f32),
        (CastKind::U32ToF64, Value::U32(x)) => Value::F64(x as f64),
        (CastKind::F32ToF64, Value::F32(x)) => Value::F64(x as f64),
        (CastKind::F64ToF32, Value::F64(x)) => Value::F32(x as f32),
        (CastKind::F32ToU32Checked, Value::F32(x)) => {
            checked_float_to_u32(f64::from(x), TrapOperandKind::CastF32, x.to_bits() as u64)?
        }
        (CastKind::F64ToU32Checked, Value::F64(x)) => {
            checked_float_to_u32(x, TrapOperandKind::CastF64, x.to_bits())?
        }
        (CastKind::F32ToI32Checked, Value::F32(x)) => {
            if !x.is_finite() || x < -2147483648.0f32 || x >= 2147483648.0f32 {
                return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastF32, x.to_bits() as u64, 0));
            }
            Value::I32(x.trunc() as i32)
        }
        (CastKind::F64ToI64Checked, Value::F64(x)) => {
            if !x.is_finite() || x < -9223372036854775808.0f64 || x >= 9223372036854775808.0f64 {
                return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastF64, x.to_bits(), 0));
            }
            Value::I64(x.trunc() as i64)
        }
        (CastKind::I64ToU64Wrap, Value::I64(x)) => Value::U64(x as u64),
        (CastKind::U64ToI64Wrap, Value::U64(x)) => Value::I64(x as i64),
        (CastKind::F32ToBits, Value::F32(x)) => Value::U32(x.to_bits()),
        (CastKind::F64ToBits, Value::F64(x)) => Value::U64(x.to_bits()),
        (CastKind::BitsToF32, Value::U32(x)) => Value::F32(f32::from_bits(x)),
        (CastKind::BitsToF64, Value::U64(x)) => Value::F64(f64::from_bits(x)),
        (CastKind::BoolToU32, Value::Bool(b)) => Value::U32(b as u32),
        (CastKind::U32ToBool, Value::U32(x)) => Value::Bool(x != 0),
        _ => return Err(StepErr::Error(VmError::Runtime(format!("invalid cast {:?} at {}", kind, span)))),
    })
}
pub(crate) fn checked_float_to_u32(x: f64, kind: TrapOperandKind, raw: u64) -> Result<Value, StepErr> {
    if !(0.0..4294967296.0).contains(&x) {
        return Err(step_trap(TrapCode::IntegerOverflow, kind, raw, 0));
    }
    Ok(Value::U32(x.trunc() as u32))
}
pub(crate) fn step_trap(code: TrapCode, kind: TrapOperandKind, val0: u64, val1: u64) -> StepErr {
    StepErr::Trap {
        code,
        kind,
        val0,
        val1,
        detail: "",
    }
}
pub(crate) enum StepErr {
    Trap {
        code: TrapCode,
        kind: TrapOperandKind,
        val0: u64,
        val1: u64,
        detail: &'static str,
    },
    Error(VmError),
}
