
use slime_mir::*;

use crate::value::*;
use crate::vm::*;

pub(crate) fn eval_binop(op: BinOp, l: Value, r: Value, span: Span) -> Result<Value, StepErr> {
    let bad = |op: BinOp| Err(StepErr::Error(VmError::Runtime(format!("invalid binop {:?} at {}", op, span))));
    Ok(slime_mir::dispatch_binop!(
        op,
        simple => {
            return crate::ops::eval_simple_binop(op, &l, &r)?
                .ok_or_else(|| StepErr::Error(VmError::Runtime(format!("invalid binop {:?} at {}", op, span))));
        },
        BinOp::CheckedDiv => match (l, r) {
            (Value::I32(a), Value::I32(b)) => {
                if b == 0 {
                    return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroI32, a as i64 as u64, 0));
                }
                Value::I32(
                    a.checked_div(b)
                        .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::DivOverflowI32, a as i64 as u64, b as i64 as u64))?,
                )
            }
            (Value::I64(a), Value::I64(b)) => {
                if b == 0 {
                    return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroI64, a as u64, 0));
                }
                Value::I64(
                    a.checked_div(b)
                        .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::DivOverflowI64, a as u64, b as u64))?,
                )
            }
            (Value::U32(a), Value::U32(b)) => {
                if b == 0 {
                    return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroU32, a as u64, 0));
                }
                Value::U32(a / b)
            }
            (Value::U64(a), Value::U64(b)) => {
                if b == 0 {
                    return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroU64, a, 0));
                }
                Value::U64(a / b)
            }
            _ => return bad(op),
        },
        BinOp::CheckedRem => match (l, r) {
            (Value::I32(a), Value::I32(b)) => {
                if b == 0 {
                    return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroI32, a as i64 as u64, 0));
                }
                Value::I32(
                    a.checked_rem(b)
                        .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::RemOverflowI32, a as i64 as u64, b as i64 as u64))?,
                )
            }
            (Value::I64(a), Value::I64(b)) => {
                if b == 0 {
                    return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroI64, a as u64, 0));
                }
                Value::I64(
                    a.checked_rem(b)
                        .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::RemOverflowI64, a as u64, b as u64))?,
                )
            }
            (Value::U32(a), Value::U32(b)) => {
                if b == 0 {
                    return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroU32, a as u64, 0));
                }
                Value::U32(a % b)
            }
            (Value::U64(a), Value::U64(b)) => {
                if b == 0 {
                    return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroU64, a, 0));
                }
                Value::U64(a % b)
            }
            _ => return bad(op),
        },
        BinOp::SatMul => match (l, r) {
            (Value::I32(a), Value::I32(b)) => Value::I32(a.saturating_mul(b)),
            (Value::I64(a), Value::I64(b)) => Value::I64(a.saturating_mul(b)),
            (Value::U32(a), Value::U32(b)) => Value::U32(a.saturating_mul(b)),
            (Value::U64(a), Value::U64(b)) => Value::U64(a.saturating_mul(b)),
            _ => return bad(op),
        },
        BinOp::Shl => match (l, r) {
            (Value::I32(a), Value::U32(b)) => {
                if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 32)); }
                Value::I32(a << b)
            }
            (Value::U32(a), Value::U32(b)) => {
                if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 32)); }
                Value::U32(a << b)
            }
            (Value::I64(a), Value::U32(b)) => {
                if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 64)); }
                Value::I64(a << b)
            }
            (Value::U64(a), Value::U32(b)) => {
                if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 64)); }
                Value::U64(a << b)
            }
            _ => return bad(op),
        },
        BinOp::Shr => match (l, r) {
            (Value::I32(a), Value::U32(b)) => {
                if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 32)); }
                Value::I32(a >> b)
            }
            (Value::U32(a), Value::U32(b)) => {
                if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 32)); }
                Value::U32(a >> b)
            }
            (Value::I64(a), Value::U32(b)) => {
                if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 64)); }
                Value::I64(a >> b)
            }
            (Value::U64(a), Value::U32(b)) => {
                if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 64)); }
                Value::U64(a >> b)
            }
            _ => return bad(op),
        },
        BinOp::FMin => match (l, r) {
            (Value::F32(a), Value::F32(b)) => Value::F32(slime_mir::semantics::min_f32(a, b)),
            (Value::F64(a), Value::F64(b)) => Value::F64(slime_mir::semantics::min_f64(a, b)),
            _ => return bad(op),
        },
        BinOp::FMax => match (l, r) {
            (Value::F32(a), Value::F32(b)) => Value::F32(slime_mir::semantics::max_f32(a, b)),
            (Value::F64(a), Value::F64(b)) => Value::F64(slime_mir::semantics::max_f64(a, b)),
            _ => return bad(op),
        },
        BinOp::VecAdd => match (l, r) {
            (Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] + b[0], a[1] + b[1]]),
            (Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] + b[0], a[1] + b[1], a[2] + b[2]]),
            (Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]]),
            _ => return bad(op),
        },
        BinOp::VecSub => match (l, r) {
            (Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] - b[0], a[1] - b[1]]),
            (Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] - b[0], a[1] - b[1], a[2] - b[2]]),
            (Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]]),
            _ => return bad(op),
        },
        BinOp::VecMul => match (l, r) {
            (Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] * b[0], a[1] * b[1]]),
            (Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] * b[0], a[1] * b[1], a[2] * b[2]]),
            (Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] * b[0], a[1] * b[1], a[2] * b[2], a[3] * b[3]]),
            _ => return bad(op),
        },
        BinOp::VecDiv => match (l, r) {
            (Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] / b[0], a[1] / b[1]]),
            (Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] / b[0], a[1] / b[1], a[2] / b[2]]),
            (Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] / b[0], a[1] / b[1], a[2] / b[2], a[3] / b[3]]),
            _ => return bad(op),
        },
        BinOp::VecScale => match (l, r) {
            (Value::Vec2(a), Value::F32(s)) => Value::Vec2([a[0] * s, a[1] * s]),
            (Value::Vec3(a), Value::F32(s)) => Value::Vec3([a[0] * s, a[1] * s, a[2] * s]),
            (Value::Vec4(a), Value::F32(s)) => Value::Vec4([a[0] * s, a[1] * s, a[2] * s, a[3] * s]),
            _ => return bad(op),
        },
        BinOp::VecDot => match (l, r) {
            (Value::Vec2(a), Value::Vec2(b)) => Value::F32(a[0] * b[0] + a[1] * b[1]),
            (Value::Vec3(a), Value::Vec3(b)) => Value::F32(a[0] * b[0] + a[1] * b[1] + a[2] * b[2]),
            (Value::Vec4(a), Value::Vec4(b)) => Value::F32(a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]),
            _ => return bad(op),
        },
        BinOp::VecCross => match (l, r) {
            (Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]),
            _ => return bad(op),
        },
        BinOp::MatVecMul => match (l, r) {
            (Value::Mat4(m), Value::Vec4(v)) => {
                // Column-major mat4 * vec4
                let mut out = [0.0f32; 4];
                for row in 0..4 {
                    out[row] = m[row] * v[0] + m[4 + row] * v[1] + m[8 + row] * v[2] + m[12 + row] * v[3];
                }
                Value::Vec4(out)
            }
            _ => return bad(op),
        },
        BinOp::MatMul => match (l, r) {
            (Value::Mat4(a), Value::Mat4(b)) => {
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
            _ => return bad(op),
        },
        BinOp::Eq => Value::Bool(l == r),
        BinOp::Ne => Value::Bool(l != r),
    ))
}
pub(crate) fn eval_unop(op: UnOp, v: Value, span: Span) -> Result<Value, StepErr> {
    let bad = |op: UnOp| Err(StepErr::Error(VmError::Runtime(format!("invalid unop {:?} at {}", op, span))));
    Ok(slime_mir::dispatch_unop!(
        op,
        simple => {
            return crate::ops::eval_simple_unop(op, &v)?
                .ok_or_else(|| StepErr::Error(VmError::Runtime(format!("invalid unop {:?} at {}", op, span))));
        },
        UnOp::VecNeg => match v {
            Value::Vec2(a) => Value::Vec2([-a[0], -a[1]]),
            Value::Vec3(a) => Value::Vec3([-a[0], -a[1], -a[2]]),
            Value::Vec4(a) => Value::Vec4([-a[0], -a[1], -a[2], -a[3]]),
            _ => return bad(op),
        },
        UnOp::VecLen => match v {
            Value::Vec2(a) => Value::F32((a[0] * a[0] + a[1] * a[1]).sqrt()),
            Value::Vec3(a) => Value::F32((a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()),
            Value::Vec4(a) => Value::F32((a[0] * a[0] + a[1] * a[1] + a[2] * a[2] + a[3] * a[3]).sqrt()),
            _ => return bad(op),
        },
        UnOp::VecNormalize => match v {
            Value::Vec2(a) => {
                let l = (a[0] * a[0] + a[1] * a[1]).sqrt();
                if l == 0.0 { Value::Vec2([0.0, 0.0]) } else { Value::Vec2([a[0] / l, a[1] / l]) }
            }
            Value::Vec3(a) => {
                let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
                if l == 0.0 { Value::Vec3([0.0, 0.0, 0.0]) } else { Value::Vec3([a[0] / l, a[1] / l, a[2] / l]) }
            }
            Value::Vec4(a) => {
                let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2] + a[3] * a[3]).sqrt();
                if l == 0.0 { Value::Vec4([0.0, 0.0, 0.0, 0.0]) } else { Value::Vec4([a[0] / l, a[1] / l, a[2] / l, a[3] / l]) }
            }
            _ => return bad(op),
        },
    ))
}
pub(crate) fn eval_cast(kind: CastKind, v: Value, span: Span) -> Result<Value, StepErr> {
    let bad = |kind: CastKind| Err(StepErr::Error(VmError::Runtime(format!("invalid cast {:?} at {}", kind, span))));
    Ok(slime_mir::dispatch_cast!(
        kind,
        simple => {
            return crate::ops::eval_simple_cast(kind, &v)?
                .ok_or_else(|| StepErr::Error(VmError::Runtime(format!("invalid cast {:?} at {}", kind, span))));
        },
        CastKind::F32ToU32Checked => match v {
            Value::F32(x) => checked_float_to_u32(f64::from(x), TrapOperandKind::CastF32, x.to_bits() as u64)?,
            _ => return bad(kind),
        },
        CastKind::F64ToU32Checked => match v {
            Value::F64(x) => checked_float_to_u32(x, TrapOperandKind::CastF64, x.to_bits())?,
            _ => return bad(kind),
        },
        CastKind::F32ToI32Checked => match v {
            Value::F32(x) => {
                if !x.is_finite() || x < -2147483648.0f32 || x >= 2147483648.0f32 {
                    return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastF32, x.to_bits() as u64, 0));
                }
                Value::I32(x.trunc() as i32)
            }
            _ => return bad(kind),
        },
        CastKind::F64ToI64Checked => match v {
            Value::F64(x) => {
                if !x.is_finite() || x < -9223372036854775808.0f64 || x >= 9223372036854775808.0f64 {
                    return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastF64, x.to_bits(), 0));
                }
                Value::I64(x.trunc() as i64)
            }
            _ => return bad(kind),
        },
    ))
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
