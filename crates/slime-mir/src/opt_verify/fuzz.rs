//! Independent concrete bounded MIR executor and deterministic differential fuzzer.
//!
//! Captures exact bit-level return values (distinguishing `+0.0` vs `-0.0` and
//! NaN bit patterns), exact `TrapCode` and trap order, `Print` events,
//! `WriteGlobal` events, `Drop` order, `CapabilityCall` events, and `Alloc` events.

use std::collections::BTreeMap;

use crate::ir::{
    AggregateKind, BinOp, CastKind, ConstValue, Function, Module, Operand, Place, PrintFormat,
    Projection, Rvalue, Statement, Terminator, UnOp,
};
use crate::semantics::{max_f32, max_f64, min_f32, min_f64};
use crate::types::{LocalId, TrapCode, Type};

/// Bit-exact runtime value used exclusively by the independent differential fuzzer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FVal {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    F32Bits(u32),
    F64Bits(u64),
    Vec2([u32; 2]),
    Vec3([u32; 3]),
    Vec4([u32; 4]),
    Mat4([u32; 16]),
    Bytes(Vec<u8>),
    Aggregate { tag: String, elems: Vec<FVal> },
    RefLocal(u32),
    RefHeap(u32),
    FuncRef(u32),
}

impl FVal {
    pub fn from_const(c: &ConstValue) -> Self {
        match c {
            ConstValue::Unit => Self::Unit,
            ConstValue::Bool(v) => Self::Bool(*v),
            ConstValue::I32(v) => Self::I32(*v),
            ConstValue::I64(v) => Self::I64(*v),
            ConstValue::U32(v) => Self::U32(*v),
            ConstValue::U64(v) => Self::U64(*v),
            ConstValue::F32(v) => Self::F32Bits(v.to_bits()),
            ConstValue::F64(v) => Self::F64Bits(v.to_bits()),
            ConstValue::Vec2(v) => Self::Vec2(v.map(f32::to_bits)),
            ConstValue::Vec3(v) => Self::Vec3(v.map(f32::to_bits)),
            ConstValue::Vec4(v) => Self::Vec4(v.map(f32::to_bits)),
            ConstValue::Mat4(v) => Self::Mat4(v.map(f32::to_bits)),
        }
    }

    pub fn default_for(ty: &Type) -> Option<Self> {
        Some(match ty {
            Type::Unit => Self::Unit,
            Type::Bool => Self::Bool(false),
            Type::I32 => Self::I32(0),
            Type::I64 => Self::I64(0),
            Type::U32 => Self::U32(0),
            Type::U64 => Self::U64(0),
            Type::F32 => Self::F32Bits(0.0f32.to_bits()),
            Type::F64 => Self::F64Bits(0.0f64.to_bits()),
            Type::Vec2 => Self::Vec2([0; 2]),
            Type::Vec3 => Self::Vec3([0; 3]),
            Type::Vec4 => Self::Vec4([0; 4]),
            Type::Mat4 => Self::Mat4([0; 16]),
            _ => return None,
        })
    }
}

/// Ordered observable side-effect event recorded during concrete execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FEvent {
    Print { format: u8, newline: bool, value: Option<FVal> },
    WriteGlobal { global: u32, value: FVal },
    Drop { local_ty: String, value: FVal },
    CapCall { cap: String, method: String, args: Vec<FVal> },
    Alloc { count: FVal },
}

/// Concrete execution outcome of a single test input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FOutcome {
    Return { value: FVal, events: Vec<FEvent> },
    Trap { code: TrapCode, events: Vec<FEvent> },
    StepLimit,
    Unsupported(String),
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Generates boundary-biased + randomized inputs for a function's scalar/vector parameters.
pub fn generate_inputs(f: &Function, samples: usize, seed: u64) -> Option<Vec<Vec<FVal>>> {
    let mut rng = SplitMix64(seed);
    let mut out = Vec::with_capacity(samples);
    let param_tys: Vec<&Type> = f.locals.iter().take(f.param_count).map(|l| &l.ty).collect();
    if param_tys.iter().any(|t| !is_fuzzable_type(t)) {
        return None;
    }

    const I32_EDGES: [i32; 9] = [0, 1, -1, 2, -2, i32::MAX, i32::MIN, i32::MAX - 1, i32::MIN + 1];
    const U32_EDGES: [u32; 7] = [0, 1, 2, 31, 32, 64, u32::MAX];
    const I64_EDGES: [i64; 9] = [0, 1, -1, 2, -2, i64::MAX, i64::MIN, i64::MAX - 1, i64::MIN + 1];
    const U64_EDGES: [u64; 7] = [0, 1, 2, 63, 64, 255, u64::MAX];
    const F32_EDGES: [u32; 11] = [
        0x0000_0000, // +0.0
        0x8000_0000, // -0.0
        0x3f80_0000, // +1.0
        0xbf80_0000, // -1.0
        0x3f00_0000, // +0.5
        0x7f80_0000, // +Inf
        0xff80_0000, // -Inf
        0x7fc0_0000, // qNaN
        0xffc0_0000, // -qNaN
        0x0000_0001, // min subnormal
        0x7f7f_ffff, // max finite
    ];
    const F64_EDGES: [u64; 11] = [
        0x0000_0000_0000_0000, // +0.0
        0x8000_0000_0000_0000, // -0.0
        0x3ff0_0000_0000_0000, // +1.0
        0xbff0_0000_0000_0000, // -1.0
        0x3fe0_0000_0000_0000, // +0.5
        0x7ff0_0000_0000_0000, // +Inf
        0xfff0_0000_0000_0000, // -Inf
        0x7ff8_0000_0000_0000, // qNaN
        0xfff8_0000_0000_0000, // -qNaN
        0x0000_0000_0000_0001, // min subnormal
        0x7fef_ffff_ffff_ffff, // max finite
    ];

    for si in 0..samples {
        let mut args = Vec::with_capacity(param_tys.len());
        let use_edge = si < 160 || (si & 7) == 0;
        let mut mixed = si;
        for ty in &param_tys {
            let v = match ty {
                Type::Unit => FVal::Unit,
                Type::Bool => {
                    let b = if use_edge { (mixed & 1) != 0 } else { (rng.next_u64() & 1) != 0 };
                    mixed /= 2;
                    FVal::Bool(b)
                }
                Type::I32 => {
                    if use_edge {
                        let pick = I32_EDGES[mixed % I32_EDGES.len()];
                        mixed /= I32_EDGES.len();
                        FVal::I32(pick)
                    } else {
                        FVal::I32(rng.next_u64() as i32)
                    }
                }
                Type::U32 => {
                    if use_edge {
                        let pick = U32_EDGES[mixed % U32_EDGES.len()];
                        mixed /= U32_EDGES.len();
                        FVal::U32(pick)
                    } else {
                        FVal::U32(rng.next_u64() as u32)
                    }
                }
                Type::I64 => {
                    if use_edge {
                        let pick = I64_EDGES[mixed % I64_EDGES.len()];
                        mixed /= I64_EDGES.len();
                        FVal::I64(pick)
                    } else {
                        FVal::I64(rng.next_u64() as i64)
                    }
                }
                Type::U64 => {
                    if use_edge {
                        let pick = U64_EDGES[mixed % U64_EDGES.len()];
                        mixed /= U64_EDGES.len();
                        FVal::U64(pick)
                    } else {
                        FVal::U64(rng.next_u64())
                    }
                }
                Type::F32 => {
                    if use_edge {
                        let pick = F32_EDGES[mixed % F32_EDGES.len()];
                        mixed /= F32_EDGES.len();
                        FVal::F32Bits(pick)
                    } else {
                        FVal::F32Bits(rng.next_u64() as u32)
                    }
                }
                Type::F64 => {
                    if use_edge {
                        let pick = F64_EDGES[mixed % F64_EDGES.len()];
                        mixed /= F64_EDGES.len();
                        FVal::F64Bits(pick)
                    } else {
                        FVal::F64Bits(rng.next_u64())
                    }
                }
                Type::Vec2 => FVal::Vec2([
                    if use_edge { let p = F32_EDGES[mixed % F32_EDGES.len()]; mixed /= F32_EDGES.len(); p } else { rng.next_u64() as u32 },
                    if use_edge { let p = F32_EDGES[mixed % F32_EDGES.len()]; mixed /= F32_EDGES.len(); p } else { rng.next_u64() as u32 },
                ]),
                Type::Vec3 => FVal::Vec3([
                    if use_edge { let p = F32_EDGES[mixed % F32_EDGES.len()]; mixed /= F32_EDGES.len(); p } else { rng.next_u64() as u32 },
                    if use_edge { let p = F32_EDGES[mixed % F32_EDGES.len()]; mixed /= F32_EDGES.len(); p } else { rng.next_u64() as u32 },
                    if use_edge { let p = F32_EDGES[mixed % F32_EDGES.len()]; mixed /= F32_EDGES.len(); p } else { rng.next_u64() as u32 },
                ]),
                Type::Vec4 => FVal::Vec4([
                    if use_edge { let p = F32_EDGES[mixed % F32_EDGES.len()]; mixed /= F32_EDGES.len(); p } else { rng.next_u64() as u32 },
                    if use_edge { let p = F32_EDGES[mixed % F32_EDGES.len()]; mixed /= F32_EDGES.len(); p } else { rng.next_u64() as u32 },
                    if use_edge { let p = F32_EDGES[mixed % F32_EDGES.len()]; mixed /= F32_EDGES.len(); p } else { rng.next_u64() as u32 },
                    if use_edge { let p = F32_EDGES[mixed % F32_EDGES.len()]; mixed /= F32_EDGES.len(); p } else { rng.next_u64() as u32 },
                ]),
                _ => return None,
            };
            args.push(v);
        }
        out.push(args);
        if param_tys.is_empty() && si == 0 {
            break;
        }
    }
    Some(out)
}

fn is_fuzzable_type(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Unit
            | Type::Bool
            | Type::I32
            | Type::I64
            | Type::U32
            | Type::U64
            | Type::F32
            | Type::F64
            | Type::Vec2
            | Type::Vec3
            | Type::Vec4
    )
}

struct ExecCtx {
    globals: BTreeMap<u32, FVal>,
    heap: BTreeMap<u32, FVal>,
    next_heap: u32,
    events: Vec<FEvent>,
    steps: u64,
    max_steps: u64,
}

fn read_place(locals: &BTreeMap<LocalId, FVal>, heap: &BTreeMap<u32, FVal>, p: &Place) -> Option<FVal> {
    let mut cur = locals.get(&p.local)?.clone();
    for proj in &p.projections {
        match proj {
            Projection::Deref => {
                cur = match cur {
                    FVal::RefLocal(id) => locals.get(&LocalId(id))?.clone(),
                    FVal::RefHeap(id) => heap.get(&id)?.clone(),
                    _ => return None,
                };
            }
            Projection::Field(idx) => {
                cur = match cur {
                    FVal::Vec2(v) => FVal::F32Bits(*v.get(*idx as usize)?),
                    FVal::Vec3(v) => FVal::F32Bits(*v.get(*idx as usize)?),
                    FVal::Vec4(v) => FVal::F32Bits(*v.get(*idx as usize)?),
                    FVal::Mat4(v) => FVal::F32Bits(*v.get(*idx as usize)?),
                    FVal::Aggregate { elems, .. } => elems.get(*idx as usize)?.clone(),
                    _ => return None,
                };
            }
            Projection::Index(idx_local) => {
                let idx = match locals.get(idx_local)? {
                    FVal::U32(n) => *n as usize,
                    FVal::U64(n) => usize::try_from(*n).ok()?,
                    FVal::I32(n) if *n >= 0 => *n as usize,
                    FVal::I64(n) if *n >= 0 => usize::try_from(*n).ok()?,
                    _ => return None,
                };
                cur = match cur {
                    FVal::Aggregate { elems, .. } => elems.get(idx)?.clone(),
                    _ => return None,
                };
            }
            Projection::Downcast(_) => {}
        }
    }
    Some(cur)
}

fn write_place(locals: &mut BTreeMap<LocalId, FVal>, heap: &mut BTreeMap<u32, FVal>, p: &Place, v: FVal) -> bool {
    if p.projections.is_empty() {
        locals.insert(p.local, v);
        return true;
    }
    if matches!(p.projections.as_slice(), [Projection::Deref]) {
        match locals.get(&p.local).cloned() {
            Some(FVal::RefLocal(id)) => {
                locals.insert(LocalId(id), v);
                return true;
            }
            Some(FVal::RefHeap(id)) => {
                heap.insert(id, v);
                return true;
            }
            _ => return false,
        }
    }
    false
}

fn read_op(locals: &BTreeMap<LocalId, FVal>, heap: &BTreeMap<u32, FVal>, op: &Operand) -> Option<FVal> {
    match op {
        Operand::Copy(p) | Operand::Move(p) => read_place(locals, heap, p),
        Operand::Const(c) => Some(FVal::from_const(c)),
        Operand::FuncRef(id) => Some(FVal::FuncRef(id.0)),
    }
}

fn eval_binop(op: BinOp, l: FVal, r: FVal) -> Result<FVal, TrapCode> {
    match (op, l, r) {
        (BinOp::CheckedAdd, FVal::I32(a), FVal::I32(b)) => a.checked_add(b).map(FVal::I32).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedAdd, FVal::U32(a), FVal::U32(b)) => a.checked_add(b).map(FVal::U32).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedAdd, FVal::I64(a), FVal::I64(b)) => a.checked_add(b).map(FVal::I64).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedAdd, FVal::U64(a), FVal::U64(b)) => a.checked_add(b).map(FVal::U64).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedSub, FVal::I32(a), FVal::I32(b)) => a.checked_sub(b).map(FVal::I32).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedSub, FVal::U32(a), FVal::U32(b)) => a.checked_sub(b).map(FVal::U32).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedSub, FVal::I64(a), FVal::I64(b)) => a.checked_sub(b).map(FVal::I64).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedSub, FVal::U64(a), FVal::U64(b)) => a.checked_sub(b).map(FVal::U64).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedMul, FVal::I32(a), FVal::I32(b)) => a.checked_mul(b).map(FVal::I32).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedMul, FVal::U32(a), FVal::U32(b)) => a.checked_mul(b).map(FVal::U32).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedMul, FVal::I64(a), FVal::I64(b)) => a.checked_mul(b).map(FVal::I64).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedMul, FVal::U64(a), FVal::U64(b)) => a.checked_mul(b).map(FVal::U64).ok_or(TrapCode::IntegerOverflow),
        (BinOp::CheckedDiv, FVal::I32(a), FVal::I32(b)) => {
            if b == 0 { return Err(TrapCode::DivideByZero); }
            a.checked_div(b).map(FVal::I32).ok_or(TrapCode::IntegerOverflow)
        }
        (BinOp::CheckedDiv, FVal::I64(a), FVal::I64(b)) => {
            if b == 0 { return Err(TrapCode::DivideByZero); }
            a.checked_div(b).map(FVal::I64).ok_or(TrapCode::IntegerOverflow)
        }
        (BinOp::CheckedDiv, FVal::U32(a), FVal::U32(b)) => {
            if b == 0 { return Err(TrapCode::DivideByZero); }
            Ok(FVal::U32(a / b))
        }
        (BinOp::CheckedDiv, FVal::U64(a), FVal::U64(b)) => {
            if b == 0 { return Err(TrapCode::DivideByZero); }
            Ok(FVal::U64(a / b))
        }
        (BinOp::CheckedRem, FVal::I32(a), FVal::I32(b)) => {
            if b == 0 { return Err(TrapCode::DivideByZero); }
            a.checked_rem(b).map(FVal::I32).ok_or(TrapCode::IntegerOverflow)
        }
        (BinOp::CheckedRem, FVal::I64(a), FVal::I64(b)) => {
            if b == 0 { return Err(TrapCode::DivideByZero); }
            a.checked_rem(b).map(FVal::I64).ok_or(TrapCode::IntegerOverflow)
        }
        (BinOp::CheckedRem, FVal::U32(a), FVal::U32(b)) => {
            if b == 0 { return Err(TrapCode::DivideByZero); }
            Ok(FVal::U32(a % b))
        }
        (BinOp::CheckedRem, FVal::U64(a), FVal::U64(b)) => {
            if b == 0 { return Err(TrapCode::DivideByZero); }
            Ok(FVal::U64(a % b))
        }
        (BinOp::WrapAdd, FVal::I32(a), FVal::I32(b)) => Ok(FVal::I32(a.wrapping_add(b))),
        (BinOp::WrapAdd, FVal::U32(a), FVal::U32(b)) => Ok(FVal::U32(a.wrapping_add(b))),
        (BinOp::WrapAdd, FVal::I64(a), FVal::I64(b)) => Ok(FVal::I64(a.wrapping_add(b))),
        (BinOp::WrapAdd, FVal::U64(a), FVal::U64(b)) => Ok(FVal::U64(a.wrapping_add(b))),
        (BinOp::WrapSub, FVal::I32(a), FVal::I32(b)) => Ok(FVal::I32(a.wrapping_sub(b))),
        (BinOp::WrapSub, FVal::U32(a), FVal::U32(b)) => Ok(FVal::U32(a.wrapping_sub(b))),
        (BinOp::WrapSub, FVal::I64(a), FVal::I64(b)) => Ok(FVal::I64(a.wrapping_sub(b))),
        (BinOp::WrapSub, FVal::U64(a), FVal::U64(b)) => Ok(FVal::U64(a.wrapping_sub(b))),
        (BinOp::WrapMul, FVal::I32(a), FVal::I32(b)) => Ok(FVal::I32(a.wrapping_mul(b))),
        (BinOp::WrapMul, FVal::U32(a), FVal::U32(b)) => Ok(FVal::U32(a.wrapping_mul(b))),
        (BinOp::WrapMul, FVal::I64(a), FVal::I64(b)) => Ok(FVal::I64(a.wrapping_mul(b))),
        (BinOp::WrapMul, FVal::U64(a), FVal::U64(b)) => Ok(FVal::U64(a.wrapping_mul(b))),
        (BinOp::BitAnd, FVal::I32(a), FVal::I32(b)) => Ok(FVal::I32(a & b)),
        (BinOp::BitAnd, FVal::U32(a), FVal::U32(b)) => Ok(FVal::U32(a & b)),
        (BinOp::BitAnd, FVal::I64(a), FVal::I64(b)) => Ok(FVal::I64(a & b)),
        (BinOp::BitAnd, FVal::U64(a), FVal::U64(b)) => Ok(FVal::U64(a & b)),
        (BinOp::BitOr, FVal::I32(a), FVal::I32(b)) => Ok(FVal::I32(a | b)),
        (BinOp::BitOr, FVal::U32(a), FVal::U32(b)) => Ok(FVal::U32(a | b)),
        (BinOp::BitOr, FVal::I64(a), FVal::I64(b)) => Ok(FVal::I64(a | b)),
        (BinOp::BitOr, FVal::U64(a), FVal::U64(b)) => Ok(FVal::U64(a | b)),
        (BinOp::BitXor, FVal::I32(a), FVal::I32(b)) => Ok(FVal::I32(a ^ b)),
        (BinOp::BitXor, FVal::U32(a), FVal::U32(b)) => Ok(FVal::U32(a ^ b)),
        (BinOp::BitXor, FVal::I64(a), FVal::I64(b)) => Ok(FVal::I64(a ^ b)),
        (BinOp::BitXor, FVal::U64(a), FVal::U64(b)) => Ok(FVal::U64(a ^ b)),
        (BinOp::Shl, FVal::I32(a), FVal::U32(b)) if b < 32 => Ok(FVal::I32(a << b)),
        (BinOp::Shl, FVal::U32(a), FVal::U32(b)) if b < 32 => Ok(FVal::U32(a << b)),
        (BinOp::Shl, FVal::I64(a), FVal::U32(b)) if b < 64 => Ok(FVal::I64(a << b)),
        (BinOp::Shl, FVal::U64(a), FVal::U32(b)) if b < 64 => Ok(FVal::U64(a << b)),
        (BinOp::Shl, _, _) => Err(TrapCode::IntegerOverflow),
        (BinOp::Shr, FVal::I32(a), FVal::U32(b)) if b < 32 => Ok(FVal::I32(a >> b)),
        (BinOp::Shr, FVal::U32(a), FVal::U32(b)) if b < 32 => Ok(FVal::U32(a >> b)),
        (BinOp::Shr, FVal::I64(a), FVal::U32(b)) if b < 64 => Ok(FVal::I64(a >> b)),
        (BinOp::Shr, FVal::U64(a), FVal::U32(b)) if b < 64 => Ok(FVal::U64(a >> b)),
        (BinOp::Shr, _, _) => Err(TrapCode::IntegerOverflow),
        (BinOp::FAdd, FVal::F32Bits(a), FVal::F32Bits(b)) => Ok(FVal::F32Bits((f32::from_bits(a) + f32::from_bits(b)).to_bits())),
        (BinOp::FSub, FVal::F32Bits(a), FVal::F32Bits(b)) => Ok(FVal::F32Bits((f32::from_bits(a) - f32::from_bits(b)).to_bits())),
        (BinOp::FMul, FVal::F32Bits(a), FVal::F32Bits(b)) => Ok(FVal::F32Bits((f32::from_bits(a) * f32::from_bits(b)).to_bits())),
        (BinOp::FDiv, FVal::F32Bits(a), FVal::F32Bits(b)) => Ok(FVal::F32Bits((f32::from_bits(a) / f32::from_bits(b)).to_bits())),
        (BinOp::FMin, FVal::F32Bits(a), FVal::F32Bits(b)) => Ok(FVal::F32Bits(min_f32(f32::from_bits(a), f32::from_bits(b)).to_bits())),
        (BinOp::FMax, FVal::F32Bits(a), FVal::F32Bits(b)) => Ok(FVal::F32Bits(max_f32(f32::from_bits(a), f32::from_bits(b)).to_bits())),
        (BinOp::FAdd, FVal::F64Bits(a), FVal::F64Bits(b)) => Ok(FVal::F64Bits((f64::from_bits(a) + f64::from_bits(b)).to_bits())),
        (BinOp::FSub, FVal::F64Bits(a), FVal::F64Bits(b)) => Ok(FVal::F64Bits((f64::from_bits(a) - f64::from_bits(b)).to_bits())),
        (BinOp::FMul, FVal::F64Bits(a), FVal::F64Bits(b)) => Ok(FVal::F64Bits((f64::from_bits(a) * f64::from_bits(b)).to_bits())),
        (BinOp::FDiv, FVal::F64Bits(a), FVal::F64Bits(b)) => Ok(FVal::F64Bits((f64::from_bits(a) / f64::from_bits(b)).to_bits())),
        (BinOp::FMin, FVal::F64Bits(a), FVal::F64Bits(b)) => Ok(FVal::F64Bits(min_f64(f64::from_bits(a), f64::from_bits(b)).to_bits())),
        (BinOp::FMax, FVal::F64Bits(a), FVal::F64Bits(b)) => Ok(FVal::F64Bits(max_f64(f64::from_bits(a), f64::from_bits(b)).to_bits())),
        (BinOp::VecAdd, FVal::Vec2(a), FVal::Vec2(b)) => Ok(FVal::Vec2(std::array::from_fn(|i| (f32::from_bits(a[i]) + f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecAdd, FVal::Vec3(a), FVal::Vec3(b)) => Ok(FVal::Vec3(std::array::from_fn(|i| (f32::from_bits(a[i]) + f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecAdd, FVal::Vec4(a), FVal::Vec4(b)) => Ok(FVal::Vec4(std::array::from_fn(|i| (f32::from_bits(a[i]) + f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecSub, FVal::Vec2(a), FVal::Vec2(b)) => Ok(FVal::Vec2(std::array::from_fn(|i| (f32::from_bits(a[i]) - f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecSub, FVal::Vec3(a), FVal::Vec3(b)) => Ok(FVal::Vec3(std::array::from_fn(|i| (f32::from_bits(a[i]) - f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecSub, FVal::Vec4(a), FVal::Vec4(b)) => Ok(FVal::Vec4(std::array::from_fn(|i| (f32::from_bits(a[i]) - f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecMul, FVal::Vec2(a), FVal::Vec2(b)) => Ok(FVal::Vec2(std::array::from_fn(|i| (f32::from_bits(a[i]) * f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecMul, FVal::Vec3(a), FVal::Vec3(b)) => Ok(FVal::Vec3(std::array::from_fn(|i| (f32::from_bits(a[i]) * f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecMul, FVal::Vec4(a), FVal::Vec4(b)) => Ok(FVal::Vec4(std::array::from_fn(|i| (f32::from_bits(a[i]) * f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecDiv, FVal::Vec2(a), FVal::Vec2(b)) => Ok(FVal::Vec2(std::array::from_fn(|i| (f32::from_bits(a[i]) / f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecDiv, FVal::Vec3(a), FVal::Vec3(b)) => Ok(FVal::Vec3(std::array::from_fn(|i| (f32::from_bits(a[i]) / f32::from_bits(b[i])).to_bits()))),
        (BinOp::VecDiv, FVal::Vec4(a), FVal::Vec4(b)) => Ok(FVal::Vec4(std::array::from_fn(|i| (f32::from_bits(a[i]) / f32::from_bits(b[i])).to_bits()))),
        (BinOp::And, FVal::Bool(a), FVal::Bool(b)) => Ok(FVal::Bool(a && b)),
        (BinOp::Or, FVal::Bool(a), FVal::Bool(b)) => Ok(FVal::Bool(a || b)),
        (BinOp::Eq, FVal::I32(a), FVal::I32(b)) => Ok(FVal::Bool(a == b)),
        (BinOp::Eq, FVal::U32(a), FVal::U32(b)) => Ok(FVal::Bool(a == b)),
        (BinOp::Eq, FVal::I64(a), FVal::I64(b)) => Ok(FVal::Bool(a == b)),
        (BinOp::Eq, FVal::U64(a), FVal::U64(b)) => Ok(FVal::Bool(a == b)),
        (BinOp::Eq, FVal::Bool(a), FVal::Bool(b)) => Ok(FVal::Bool(a == b)),
        (BinOp::Eq, FVal::F32Bits(a), FVal::F32Bits(b)) => Ok(FVal::Bool(f32::from_bits(a) == f32::from_bits(b))),
        (BinOp::Eq, FVal::F64Bits(a), FVal::F64Bits(b)) => Ok(FVal::Bool(f64::from_bits(a) == f64::from_bits(b))),
        (BinOp::Ne, FVal::I32(a), FVal::I32(b)) => Ok(FVal::Bool(a != b)),
        (BinOp::Ne, FVal::U32(a), FVal::U32(b)) => Ok(FVal::Bool(a != b)),
        (BinOp::Ne, FVal::I64(a), FVal::I64(b)) => Ok(FVal::Bool(a != b)),
        (BinOp::Ne, FVal::U64(a), FVal::U64(b)) => Ok(FVal::Bool(a != b)),
        (BinOp::Ne, FVal::Bool(a), FVal::Bool(b)) => Ok(FVal::Bool(a != b)),
        (BinOp::Ne, FVal::F32Bits(a), FVal::F32Bits(b)) => Ok(FVal::Bool(f32::from_bits(a) != f32::from_bits(b))),
        (BinOp::Ne, FVal::F64Bits(a), FVal::F64Bits(b)) => Ok(FVal::Bool(f64::from_bits(a) != f64::from_bits(b))),
        (BinOp::Lt, FVal::I32(a), FVal::I32(b)) => Ok(FVal::Bool(a < b)),
        (BinOp::Lt, FVal::U32(a), FVal::U32(b)) => Ok(FVal::Bool(a < b)),
        (BinOp::Lt, FVal::I64(a), FVal::I64(b)) => Ok(FVal::Bool(a < b)),
        (BinOp::Lt, FVal::U64(a), FVal::U64(b)) => Ok(FVal::Bool(a < b)),
        (BinOp::Le, FVal::I32(a), FVal::I32(b)) => Ok(FVal::Bool(a <= b)),
        (BinOp::Le, FVal::U32(a), FVal::U32(b)) => Ok(FVal::Bool(a <= b)),
        (BinOp::Le, FVal::I64(a), FVal::I64(b)) => Ok(FVal::Bool(a <= b)),
        (BinOp::Le, FVal::U64(a), FVal::U64(b)) => Ok(FVal::Bool(a <= b)),
        (BinOp::Gt, FVal::I32(a), FVal::I32(b)) => Ok(FVal::Bool(a > b)),
        (BinOp::Gt, FVal::U32(a), FVal::U32(b)) => Ok(FVal::Bool(a > b)),
        (BinOp::Gt, FVal::I64(a), FVal::I64(b)) => Ok(FVal::Bool(a > b)),
        (BinOp::Gt, FVal::U64(a), FVal::U64(b)) => Ok(FVal::Bool(a > b)),
        (BinOp::Ge, FVal::I32(a), FVal::I32(b)) => Ok(FVal::Bool(a >= b)),
        (BinOp::Ge, FVal::U32(a), FVal::U32(b)) => Ok(FVal::Bool(a >= b)),
        (BinOp::Ge, FVal::I64(a), FVal::I64(b)) => Ok(FVal::Bool(a >= b)),
        (BinOp::Ge, FVal::U64(a), FVal::U64(b)) => Ok(FVal::Bool(a >= b)),
        _ => Err(TrapCode::Unreachable),
    }
}

fn eval_unop(op: UnOp, v: FVal) -> Result<FVal, TrapCode> {
    match (op, v) {
        (UnOp::Not, FVal::Bool(b)) => Ok(FVal::Bool(!b)),
        (UnOp::CheckedNeg, FVal::I32(x)) => x.checked_neg().map(FVal::I32).ok_or(TrapCode::IntegerOverflow),
        (UnOp::CheckedNeg, FVal::I64(x)) => x.checked_neg().map(FVal::I64).ok_or(TrapCode::IntegerOverflow),
        (UnOp::WrapNeg, FVal::I32(x)) => Ok(FVal::I32(x.wrapping_neg())),
        (UnOp::WrapNeg, FVal::I64(x)) => Ok(FVal::I64(x.wrapping_neg())),
        (UnOp::WrapNeg, FVal::U32(x)) => Ok(FVal::U32(x.wrapping_neg())),
        (UnOp::WrapNeg, FVal::U64(x)) => Ok(FVal::U64(x.wrapping_neg())),
        (UnOp::FNeg, FVal::F32Bits(b)) => Ok(FVal::F32Bits(b ^ 0x8000_0000)),
        (UnOp::FNeg, FVal::F64Bits(b)) => Ok(FVal::F64Bits(b ^ 0x8000_0000_0000_0000)),
        (UnOp::FAbs, FVal::F32Bits(b)) => Ok(FVal::F32Bits(b & 0x7fff_ffff)),
        (UnOp::FAbs, FVal::F64Bits(b)) => Ok(FVal::F64Bits(b & 0x7fff_ffff_ffff_ffff)),
        (UnOp::BitNot, FVal::I32(x)) => Ok(FVal::I32(!x)),
        (UnOp::BitNot, FVal::U32(x)) => Ok(FVal::U32(!x)),
        (UnOp::BitNot, FVal::I64(x)) => Ok(FVal::I64(!x)),
        (UnOp::BitNot, FVal::U64(x)) => Ok(FVal::U64(!x)),
        _ => Err(TrapCode::Unreachable),
    }
}

fn eval_cast(kind: CastKind, v: FVal) -> Result<FVal, TrapCode> {
    match (kind, v) {
        (CastKind::I32ToI64, FVal::I32(x)) => Ok(FVal::I64(x as i64)),
        (CastKind::U32ToU64, FVal::U32(x)) => Ok(FVal::U64(x as u64)),
        (CastKind::U32ToI64, FVal::U32(x)) => Ok(FVal::I64(x as i64)),
        (CastKind::I64ToI32Trunc, FVal::I64(x)) => Ok(FVal::I32(x as i32)),
        (CastKind::I64ToI32Checked, FVal::I64(x)) => i32::try_from(x).map(FVal::I32).map_err(|_| TrapCode::IntegerOverflow),
        (CastKind::U64ToU32Checked, FVal::U64(x)) => u32::try_from(x).map(FVal::U32).map_err(|_| TrapCode::IntegerOverflow),
        (CastKind::I32ToU32Wrap, FVal::I32(x)) => Ok(FVal::U32(x as u32)),
        (CastKind::U32ToI32Wrap, FVal::U32(x)) => Ok(FVal::I32(x as i32)),
        (CastKind::I64ToU64Wrap, FVal::I64(x)) => Ok(FVal::U64(x as u64)),
        (CastKind::U64ToI64Wrap, FVal::U64(x)) => Ok(FVal::I64(x as i64)),
        (CastKind::F32ToBits, FVal::F32Bits(b)) => Ok(FVal::U32(b)),
        (CastKind::F64ToBits, FVal::F64Bits(b)) => Ok(FVal::U64(b)),
        (CastKind::BitsToF32, FVal::U32(b)) => Ok(FVal::F32Bits(b)),
        (CastKind::BitsToF64, FVal::U64(b)) => Ok(FVal::F64Bits(b)),
        (CastKind::BoolToU32, FVal::Bool(b)) => Ok(FVal::U32(u32::from(b))),
        (CastKind::U32ToBool, FVal::U32(x)) => Ok(FVal::Bool(x != 0)),
        _ => Err(TrapCode::Unreachable),
    }
}

fn format_code(fmt: PrintFormat) -> u8 {
    match fmt {
        PrintFormat::Empty => 0,
        PrintFormat::Str => 1,
        PrintFormat::String => 2,
        PrintFormat::Bool => 3,
        PrintFormat::Signed => 4,
        PrintFormat::Unsigned => 5,
    }
}

fn exec_fn(
    module: &Module,
    f: &Function,
    args: &[FVal],
    ctx: &mut ExecCtx,
    depth: usize,
) -> FOutcome {
    if depth > 16 {
        return FOutcome::Unsupported("call depth exceeded".into());
    }
    let mut locals: BTreeMap<LocalId, FVal> = BTreeMap::new();
    for (i, v) in args.iter().enumerate() {
        locals.insert(LocalId(i as u32), v.clone());
    }
    let mut bid = f.entry_block;
    loop {
        ctx.steps += 1;
        if ctx.steps > ctx.max_steps {
            return FOutcome::StepLimit;
        }
        let Some(bb) = f.blocks.get(bid.index()) else {
            return FOutcome::Unsupported("invalid block id".into());
        };
        for stmt in &bb.stmts {
            match stmt {
                Statement::Nop { .. }
                | Statement::StorageLive { .. }
                | Statement::StorageDead { .. } => {}
                Statement::Assert { cond, code, .. } => {
                    match read_op(&locals, &ctx.heap, cond) {
                        Some(FVal::Bool(true)) => {}
                        Some(FVal::Bool(false)) => {
                            return FOutcome::Trap {
                                code: *code,
                                events: ctx.events.clone(),
                            };
                        }
                        _ => return FOutcome::Unsupported("non-bool assert".into()),
                    }
                }
                Statement::Print { format, value, newline, .. } => {
                    let v = match value {
                        Some(op) => match read_op(&locals, &ctx.heap, op) {
                            Some(val) => Some(val),
                            None => return FOutcome::Unsupported("unreadable print operand".into()),
                        },
                        None => None,
                    };
                    ctx.events.push(FEvent::Print {
                        format: format_code(*format),
                        newline: *newline,
                        value: v,
                    });
                }
                Statement::WriteGlobal { global, value, .. } => {
                    let Some(v) = read_op(&locals, &ctx.heap, value) else {
                        return FOutcome::Unsupported("unreadable global write".into());
                    };
                    ctx.globals.insert(global.0, v.clone());
                    ctx.events.push(FEvent::WriteGlobal {
                        global: global.0,
                        value: v,
                    });
                }
                Statement::Drop { place, .. } => {
                    let v = read_place(&locals, &ctx.heap, place).unwrap_or(FVal::Unit);
                    let ty_str = f
                        .locals
                        .get(place.local.index())
                        .map(|l| format!("{:?}", l.ty))
                        .unwrap_or_default();
                    ctx.events.push(FEvent::Drop { local_ty: ty_str, value: v });
                }
                Statement::CapabilityCall { cap, method, args, dst, .. } => {
                    let mut fv = Vec::with_capacity(args.len());
                    for a in args {
                        match read_op(&locals, &ctx.heap, a) {
                            Some(v) => fv.push(v),
                            None => return FOutcome::Unsupported("cap arg".into()),
                        }
                    }
                    ctx.events.push(FEvent::CapCall {
                        cap: cap.clone(),
                        method: method.clone(),
                        args: fv,
                    });
                    if let Some(d) = dst {
                        if let Some(ty) = f.locals.get(d.local.index()).map(|l| &l.ty) {
                            let def = FVal::default_for(ty).unwrap_or(FVal::Unit);
                            write_place(&mut locals, &mut ctx.heap, d, def);
                        }
                    }
                }
                Statement::Swap { a, b, .. } => {
                    let (Some(va), Some(vb)) = (
                        read_place(&locals, &ctx.heap, a),
                        read_place(&locals, &ctx.heap, b),
                    ) else {
                        return FOutcome::Unsupported("swap place".into());
                    };
                    write_place(&mut locals, &mut ctx.heap, a, vb);
                    write_place(&mut locals, &mut ctx.heap, b, va);
                }
                Statement::Assign { place, rvalue, .. } => {
                    let val = match rvalue {
                        Rvalue::Use(op) => match read_op(&locals, &ctx.heap, op) {
                            Some(v) => v,
                            None => return FOutcome::Unsupported("use op".into()),
                        },
                        Rvalue::Borrow { place: src, .. } if src.is_plain_local() => {
                            FVal::RefLocal(src.local.0)
                        }
                        Rvalue::Alloc { ty, count } => {
                            let Some(cv) = read_op(&locals, &ctx.heap, count) else {
                                return FOutcome::Unsupported("alloc count".into());
                            };
                            ctx.events.push(FEvent::Alloc { count: cv });
                            let hid = ctx.next_heap;
                            ctx.next_heap += 1;
                            ctx.heap.insert(hid, FVal::default_for(ty).unwrap_or(FVal::Unit));
                            FVal::RefHeap(hid)
                        }
                        Rvalue::BinaryOp { op, lhs, rhs } => {
                            let (Some(lv), Some(rv)) = (
                                read_op(&locals, &ctx.heap, lhs),
                                read_op(&locals, &ctx.heap, rhs),
                            ) else {
                                return FOutcome::Unsupported("binop op".into());
                            };
                            match eval_binop(*op, lv, rv) {
                                Ok(v) => v,
                                Err(code) => {
                                    return FOutcome::Trap {
                                        code,
                                        events: ctx.events.clone(),
                                    };
                                }
                            }
                        }
                        Rvalue::UnaryOp { op, operand } => {
                            let Some(ov) = read_op(&locals, &ctx.heap, operand) else {
                                return FOutcome::Unsupported("unop op".into());
                            };
                            match eval_unop(*op, ov) {
                                Ok(v) => v,
                                Err(code) => {
                                    return FOutcome::Trap {
                                        code,
                                        events: ctx.events.clone(),
                                    };
                                }
                            }
                        }
                        Rvalue::Cast { kind, operand } => {
                            let Some(ov) = read_op(&locals, &ctx.heap, operand) else {
                                return FOutcome::Unsupported("cast op".into());
                            };
                            match eval_cast(*kind, ov) {
                                Ok(v) => v,
                                Err(code) => {
                                    return FOutcome::Trap {
                                        code,
                                        events: ctx.events.clone(),
                                    };
                                }
                            }
                        }
                        Rvalue::Aggregate { kind, operands } => {
                            let mut elems = Vec::with_capacity(operands.len());
                            for o in operands {
                                match read_op(&locals, &ctx.heap, o) {
                                    Some(v) => elems.push(v),
                                    None => return FOutcome::Unsupported("agg op".into()),
                                }
                            }
                            match (kind, elems.as_slice()) {
                                (AggregateKind::Vec2, [FVal::F32Bits(a), FVal::F32Bits(b)]) => FVal::Vec2([*a, *b]),
                                (AggregateKind::Vec3, [FVal::F32Bits(a), FVal::F32Bits(b), FVal::F32Bits(c)]) => FVal::Vec3([*a, *b, *c]),
                                (AggregateKind::Vec4, [FVal::F32Bits(a), FVal::F32Bits(b), FVal::F32Bits(c), FVal::F32Bits(d)]) => FVal::Vec4([*a, *b, *c, *d]),
                                _ => FVal::Aggregate {
                                    tag: format!("{kind:?}"),
                                    elems,
                                },
                            }
                        }
                        Rvalue::StaticBytes(b) => FVal::Bytes(b.clone()),
                        Rvalue::ReadGlobal(gid) => {
                            if let Some(v) = ctx.globals.get(&gid.0) {
                                v.clone()
                            } else if let Some(g) = module.globals.get(gid.index()) {
                                FVal::from_const(&g.init)
                            } else {
                                return FOutcome::Unsupported("missing global".into());
                            }
                        }
                        _ => return FOutcome::Unsupported("rvalue".into()),
                    };
                    if !write_place(&mut locals, &mut ctx.heap, place, val) {
                        return FOutcome::Unsupported("complex place write".into());
                    }
                }
                _ => return FOutcome::Unsupported("statement".into()),
            }
        }
        match &bb.terminator {
            Terminator::Goto(t) => bid = *t,
            Terminator::Branch { cond, then_block, else_block, .. } => {
                match read_op(&locals, &ctx.heap, cond) {
                    Some(FVal::Bool(true)) => bid = *then_block,
                    Some(FVal::Bool(false)) => bid = *else_block,
                    _ => return FOutcome::Unsupported("branch cond".into()),
                }
            }
            Terminator::SwitchInt { discr, targets, otherwise, .. } => {
                let dval = match read_op(&locals, &ctx.heap, discr) {
                    Some(FVal::I32(v)) => v as u64,
                    Some(FVal::U32(v)) => v as u64,
                    Some(FVal::I64(v)) => v as u64,
                    Some(FVal::U64(v)) => v,
                    Some(FVal::Bool(b)) => u64::from(b),
                    _ => return FOutcome::Unsupported("switch discr".into()),
                };
                bid = targets
                    .iter()
                    .find(|(k, _)| *k == dval)
                    .map(|(_, t)| *t)
                    .unwrap_or(*otherwise);
            }
            Terminator::Call { callee, args, dst, next, .. } => {
                let Operand::FuncRef(cid) = callee else {
                    return FOutcome::Unsupported("indirect call".into());
                };
                let Some(cf) = module.functions.get(cid.index()) else {
                    return FOutcome::Unsupported("missing callee".into());
                };
                let mut cargs = Vec::with_capacity(args.len());
                for a in args {
                    match read_op(&locals, &ctx.heap, a) {
                        Some(v) => cargs.push(v),
                        None => return FOutcome::Unsupported("call arg".into()),
                    }
                }
                match exec_fn(module, cf, &cargs, ctx, depth + 1) {
                    FOutcome::Return { value, .. } => {
                        if let Some(d) = dst {
                            if !write_place(&mut locals, &mut ctx.heap, d, value) {
                                return FOutcome::Unsupported("call dst".into());
                            }
                        }
                        bid = *next;
                    }
                    other => return other,
                }
            }
            Terminator::Return { value, .. } => {
                let Some(v) = read_op(&locals, &ctx.heap, value) else {
                    return FOutcome::Unsupported("return op".into());
                };
                return FOutcome::Return {
                    value: v,
                    events: ctx.events.clone(),
                };
            }
            Terminator::Trap { code, .. } => {
                return FOutcome::Trap {
                    code: *code,
                    events: ctx.events.clone(),
                };
            }
            Terminator::Unreachable { .. } => {
                return FOutcome::Trap {
                    code: TrapCode::Unreachable,
                    events: ctx.events.clone(),
                };
            }
        }
    }
}

/// Outcome of running deterministic differential fuzzing on one `(before, after)` pair.
#[derive(Clone, Debug)]
pub enum FuzzResult {
    NoDiff { samples_run: usize },
    Diff {
        input: Vec<FVal>,
        before: FOutcome,
        after: FOutcome,
    },
    Unsupported(String),
}

pub fn run_differential_fuzz(
    before_mod: &Module,
    before_fn: &Function,
    after_mod: &Module,
    after_fn: &Function,
    samples: usize,
    seed: u64,
) -> FuzzResult {
    let Some(inputs) = generate_inputs(before_fn, samples.max(1), seed) else {
        return FuzzResult::Unsupported("parameter types outside concrete fuzzer domain".into());
    };
    let mut ran = 0usize;
    for inp in inputs {
        let mut bctx = ExecCtx {
            globals: BTreeMap::new(),
            heap: BTreeMap::new(),
            next_heap: 0,
            events: Vec::new(),
            steps: 0,
            max_steps: 20_000,
        };
        let mut actx = ExecCtx {
            globals: BTreeMap::new(),
            heap: BTreeMap::new(),
            next_heap: 0,
            events: Vec::new(),
            steps: 0,
            max_steps: 20_000,
        };
        let bo = exec_fn(before_mod, before_fn, &inp, &mut bctx, 0);
        let ao = exec_fn(after_mod, after_fn, &inp, &mut actx, 0);
        if matches!(bo, FOutcome::Unsupported(_)) || matches!(ao, FOutcome::Unsupported(_)) {
            return FuzzResult::Unsupported("body operation outside concrete fuzzer domain".into());
        }
        if matches!(bo, FOutcome::StepLimit) && matches!(ao, FOutcome::StepLimit) {
            ran += 1;
            continue;
        }
        if !outcomes_match_ignoring_promotable_alloc(&bo, &ao) {
            return FuzzResult::Diff {
                input: inp,
                before: bo,
                after: ao,
            };
        }
        ran += 1;
    }
    FuzzResult::NoDiff { samples_run: ran }
}

fn outcomes_match_ignoring_promotable_alloc(b: &FOutcome, a: &FOutcome) -> bool {
    if b == a {
        return true;
    }
    // Note: FixedSizeAlloc converts `Alloc(1)` into stack borrow; do NOT blindly
    // ignore Alloc events here so planted wrong FixedSizeAlloc drops/changes still fail!
    false
}
