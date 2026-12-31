//! Independent hash-consed bit-precise symbolic terms and interval/SMT solver.
//!
//! Zero code is shared with `crate::opt`. Integer operations model exact
//! two's-complement wrap and explicit overflow/div-zero/shift trap predicates.
//! Floating-point operations are strictly bit-preserving with ZERO unsound
//! algebraic shortcuts (`x + 0.0`, `x - x`, `x * 0.0`, `x == x`, reassociation,
//! and FMA contraction are never folded symbolically).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::ir::{BinOp, CastKind, ConstValue, UnOp};
use crate::types::{TrapCode, Type};

/// Hash-consed symbolic expression identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymId(pub u32);

/// Canonical bit-exact constant stored inside symbolic expressions.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SymConst {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    F32Bits(u32),
    F64Bits(u64),
    Bytes(Vec<u8>),
    FuncRef(u32),
}

impl SymConst {
    pub fn from_mir(c: &ConstValue) -> SymExpr {
        match c {
            ConstValue::Unit => SymExpr::Const(Self::Unit),
            ConstValue::Bool(v) => SymExpr::Const(Self::Bool(*v)),
            ConstValue::I32(v) => SymExpr::Const(Self::I32(*v)),
            ConstValue::I64(v) => SymExpr::Const(Self::I64(*v)),
            ConstValue::U32(v) => SymExpr::Const(Self::U32(*v)),
            ConstValue::U64(v) => SymExpr::Const(Self::U64(*v)),
            ConstValue::F32(v) => SymExpr::Const(Self::F32Bits(v.to_bits())),
            ConstValue::F64(v) => SymExpr::Const(Self::F64Bits(v.to_bits())),
            _ => SymExpr::Const(Self::Unit),
        }
    }

    pub fn as_i128(&self) -> Option<(i128, Type)> {
        match *self {
            Self::I32(v) => Some((v as i128, Type::I32)),
            Self::U32(v) => Some((v as i128, Type::U32)),
            Self::I64(v) => Some((v as i128, Type::I64)),
            Self::U64(v) => Some((v as i128, Type::U64)),
            _ => None,
        }
    }
}

/// Pure, immutable symbolic expression node.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SymExpr {
    Const(SymConst),
    Param { index: usize, name: String, ty_key: String },
    Global { id: u32, epoch: u32, ty_key: String },
    /// Opaque effect/call return token indexed by call identity, callee, args, and effect epoch.
    CallResult {
        callee_id: u32,
        callee_name: String,
        args: Vec<SymId>,
        epoch: u32,
        ty_key: String,
    },
    /// Fresh unmodeled symbolic value tagged with explicit uniqueness key.
    Opaque { id: u32, label: String },
    Bin { op: BinOp, ty_key: String, lhs: SymId, rhs: SymId },
    Un { op: UnOp, ty_key: String, operand: SymId },
    Cast { kind: CastKind, operand: SymId },
    /// Exact overflow predicate for checked integer ops (`true` iff op traps).
    Overflow { op: BinOp, ty_key: String, lhs: SymId, rhs: SymId },
    /// Exact checked-negation overflow predicate (`x == MIN`).
    NegOverflow { ty_key: String, operand: SymId },
    Aggregate { tag: String, elems: Vec<SymId> },
    Extract { base: SymId, idx: u32 },
    Index { base: SymId, idx: SymId },
    /// Conditional expression (`ite(cond, t, e)`).
    Ite { cond: SymId, then_v: SymId, else_v: SymId },
}

/// Exact integer interval in `i128` for sound arithmetic/overflow proofs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval {
    pub lo: i128,
    pub hi: i128,
}

impl Interval {
    pub fn for_type_key(ty_key: &str) -> Option<Self> {
        match ty_key {
            "i32" => Some(Self { lo: i32::MIN as i128, hi: i32::MAX as i128 }),
            "u32" => Some(Self { lo: 0, hi: u32::MAX as i128 }),
            "i64" => Some(Self { lo: i64::MIN as i128, hi: i64::MAX as i128 }),
            "u64" => Some(Self { lo: 0, hi: u64::MAX as i128 }),
            _ => None,
        }
    }

    pub fn exact(v: i128) -> Self {
        Self { lo: v, hi: v }
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let lo = self.lo.max(other.lo);
        let hi = self.hi.min(other.hi);
        (lo <= hi).then_some(Self { lo, hi })
    }

    pub fn contains_bounds(self, outer: Self) -> bool {
        self.lo >= outer.lo && self.hi <= outer.hi
    }
}

pub fn type_key(ty: &Type) -> String {
    match ty {
        Type::Unit => "unit".into(),
        Type::Bool => "bool".into(),
        Type::I32 => "i32".into(),
        Type::I64 => "i64".into(),
        Type::U32 => "u32".into(),
        Type::U64 => "u64".into(),
        Type::F32 => "f32".into(),
        Type::F64 => "f64".into(),
        Type::Vec2 => "vec2".into(),
        Type::Vec3 => "vec3".into(),
        Type::Vec4 => "vec4".into(),
        Type::Mat4 => "mat4".into(),
        Type::Struct(id) => format!("struct:{}", id.0),
        Type::Enum(id) => format!("enum:{}", id.0),
        Type::Tuple(ts) => {
            let parts: Vec<String> = ts.iter().map(type_key).collect();
            format!("tuple({})", parts.join(","))
        }
        Type::Array(t, n) => format!("arr({};{n})", type_key(t)),
        Type::Table(id) => format!("table:{}", id.0),
        Type::Columns(id) => format!("cols:{}", id.0),
        Type::ColumnsView { mutable, elem_type, fields } => {
            format!("cview:{mutable}:{}:{fields:?}", elem_type.0)
        }
        Type::Handle(id) => format!("handle:{}", id.0),
        Type::Ref { mutable, inner } => format!("ref:{mutable}:{}", type_key(inner)),
        Type::Slice { mutable, elem } => format!("slice:{mutable}:{}", type_key(elem)),
        Type::Func(id) => format!("fn:{}", id.0),
    }
}

/// Hash-consed symbolic DAG arena with sound simplification rules.
#[derive(Clone, Debug, Default)]
pub struct SymArena {
    nodes: Vec<SymExpr>,
    intern: HashMap<SymExpr, SymId>,
}

fn cmp_definitely_false(op: BinOp, l: Interval, r: Interval) -> bool {
    match op {
        BinOp::Lt => l.lo >= r.hi,
        BinOp::Le => l.lo > r.hi,
        BinOp::Gt => l.hi <= r.lo,
        BinOp::Ge => l.hi < r.lo,
        BinOp::Eq => l.hi < r.lo || l.lo > r.hi,
        BinOp::Ne => l.lo == l.hi && r.lo == r.hi && l.lo == r.lo,
        _ => false,
    }
}

fn flip_ordered_cmp(op: BinOp) -> Option<BinOp> {
    match op {
        BinOp::Lt => Some(BinOp::Ge),
        BinOp::Le => Some(BinOp::Gt),
        BinOp::Gt => Some(BinOp::Le),
        BinOp::Ge => Some(BinOp::Lt),
        BinOp::Eq => Some(BinOp::Ne),
        BinOp::Ne => Some(BinOp::Eq),
        _ => None,
    }
}

fn is_int_ty_key(ty_key: &str) -> bool {
    matches!(ty_key, "i32" | "u32" | "i64" | "u64")
}

impl SymArena {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, id: SymId) -> &SymExpr {
        &self.nodes[id.0 as usize]
    }

    pub fn intern(&mut self, expr: SymExpr) -> SymId {
        if let Some(&id) = self.intern.get(&expr) {
            return id;
        }
        let id = SymId(self.nodes.len() as u32);
        self.nodes.push(expr.clone());
        self.intern.insert(expr, id);
        id
    }

    pub fn bool_const(&mut self, v: bool) -> SymId {
        self.intern(SymExpr::Const(SymConst::Bool(v)))
    }

    pub fn unit(&mut self) -> SymId {
        self.intern(SymExpr::Const(SymConst::Unit))
    }

    pub fn from_mir_const(&mut self, c: &ConstValue) -> SymId {
        match c {
            ConstValue::Vec2(v) => {
                let e0 = self.intern(SymExpr::Const(SymConst::F32Bits(v[0].to_bits())));
                let e1 = self.intern(SymExpr::Const(SymConst::F32Bits(v[1].to_bits())));
                self.intern(SymExpr::Aggregate { tag: "vec2".into(), elems: vec![e0, e1] })
            }
            ConstValue::Vec3(v) => {
                let elems = v
                    .iter()
                    .map(|x| self.intern(SymExpr::Const(SymConst::F32Bits(x.to_bits()))))
                    .collect();
                self.intern(SymExpr::Aggregate { tag: "vec3".into(), elems })
            }
            ConstValue::Vec4(v) => {
                let elems = v
                    .iter()
                    .map(|x| self.intern(SymExpr::Const(SymConst::F32Bits(x.to_bits()))))
                    .collect();
                self.intern(SymExpr::Aggregate { tag: "vec4".into(), elems })
            }
            ConstValue::Mat4(v) => {
                let elems = v
                    .iter()
                    .map(|x| self.intern(SymExpr::Const(SymConst::F32Bits(x.to_bits()))))
                    .collect();
                self.intern(SymExpr::Aggregate { tag: "mat4".into(), elems })
            }
            other => {
                let node = SymConst::from_mir(other);
                self.intern(node)
            }
        }
    }

    pub fn make_not(&mut self, x: SymId) -> SymId {
        match self.get(x).clone() {
            SymExpr::Const(SymConst::Bool(b)) => self.bool_const(!b),
            SymExpr::Un { op: UnOp::Not, operand, .. } => operand,
            _ => self.intern(SymExpr::Un {
                op: UnOp::Not,
                ty_key: "bool".into(),
                operand: x,
            }),
        }
    }

    pub fn make_and(&mut self, a: SymId, b: SymId) -> SymId {
        if a == b {
            return a;
        }
        match (self.get(a).clone(), self.get(b).clone()) {
            (SymExpr::Const(SymConst::Bool(false)), _) | (_, SymExpr::Const(SymConst::Bool(false))) => {
                self.bool_const(false)
            }
            (SymExpr::Const(SymConst::Bool(true)), _) => b,
            (_, SymExpr::Const(SymConst::Bool(true))) => a,
            _ => {
                // Canonical order only for pure boolean conjunction.
                let (l, r) = if a <= b { (a, b) } else { (b, a) };
                self.intern(SymExpr::Bin {
                    op: BinOp::And,
                    ty_key: "bool".into(),
                    lhs: l,
                    rhs: r,
                })
            }
        }
    }

    pub fn make_or(&mut self, a: SymId, b: SymId) -> SymId {
        if a == b {
            return a;
        }
        match (self.get(a).clone(), self.get(b).clone()) {
            (SymExpr::Const(SymConst::Bool(true)), _) | (_, SymExpr::Const(SymConst::Bool(true))) => {
                self.bool_const(true)
            }
            (SymExpr::Const(SymConst::Bool(false)), _) => b,
            (_, SymExpr::Const(SymConst::Bool(false))) => a,
            _ => {
                let (l, r) = if a <= b { (a, b) } else { (b, a) };
                self.intern(SymExpr::Bin {
                    op: BinOp::Or,
                    ty_key: "bool".into(),
                    lhs: l,
                    rhs: r,
                })
            }
        }
    }

    pub fn make_extract(&mut self, base: SymId, idx: u32) -> SymId {
        // Sound projection through exact Aggregate construction (never reorders lanes).
        if let SymExpr::Aggregate { elems, .. } = self.get(base).clone() {
            if let Some(&elem) = elems.get(idx as usize) {
                return elem;
            }
        }
        // Sound projection through exact lane-wise vector arithmetic (VecAdd/VecSub/VecMul/VecDiv).
        // Each lane computes strictly `a[i] op b[i]` with zero reassociation or FMA.
        if let SymExpr::Bin { op, lhs, rhs, .. } = self.get(base).clone() {
            let scalar_op = match op {
                BinOp::VecAdd => Some(BinOp::FAdd),
                BinOp::VecSub => Some(BinOp::FSub),
                BinOp::VecMul => Some(BinOp::FMul),
                BinOp::VecDiv => Some(BinOp::FDiv),
                _ => None,
            };
            if let Some(sop) = scalar_op {
                let l_lane = self.make_extract(lhs, idx);
                let r_lane = self.make_extract(rhs, idx);
                return self.make_binop(sop, "f32", l_lane, r_lane);
            }
        }
        self.intern(SymExpr::Extract { base, idx })
    }

    pub fn make_binop(&mut self, op: BinOp, ty: &str, lhs: SymId, rhs: SymId) -> SymId {
        // Normalize CheckedAdd/Sub/Mul value node to WrapAdd/Sub/Mul because the
        // explicit trap guard is tracked separately by the symbolic executor!
        let val_op = match op {
            BinOp::CheckedAdd => BinOp::WrapAdd,
            BinOp::CheckedSub => BinOp::WrapSub,
            BinOp::CheckedMul => BinOp::WrapMul,
            other => other,
        };
        if matches!(val_op, BinOp::And) {
            return self.make_and(lhs, rhs);
        }
        if matches!(val_op, BinOp::Or) {
            return self.make_or(lhs, rhs);
        }
        // Sound integer constant folding only (NO float algebraic shortcuts!).
        if let (SymExpr::Const(a), SymExpr::Const(b)) = (self.get(lhs).clone(), self.get(rhs).clone()) {
            if let Some(folded) = fold_exact_int_or_bool(val_op, &a, &b) {
                return self.intern(SymExpr::Const(folded));
            }
        }
        // Exact lane-wise vector binop simplification when both operands are Aggregates.
        if let Some(sop) = match val_op {
            BinOp::VecAdd => Some(BinOp::FAdd),
            BinOp::VecSub => Some(BinOp::FSub),
            BinOp::VecMul => Some(BinOp::FMul),
            BinOp::VecDiv => Some(BinOp::FDiv),
            _ => None,
        } {
            if let (
                SymExpr::Aggregate { tag: lt, elems: le },
                SymExpr::Aggregate { tag: rt, elems: re },
            ) = (self.get(lhs).clone(), self.get(rhs).clone())
            {
                if lt == rt && le.len() == re.len() {
                    let mut out = Vec::with_capacity(le.len());
                    for (la, rb) in le.into_iter().zip(re) {
                        out.push(self.make_binop(sop, "f32", la, rb));
                    }
                    return self.intern(SymExpr::Aggregate { tag: lt, elems: out });
                }
            }
        }
        // Sound exact integer identities (verified two's-complement, never floats!).
        if matches!(ty, "i32" | "u32" | "i64" | "u64") {
            match (val_op, self.get(lhs).clone(), self.get(rhs).clone()) {
                (BinOp::WrapAdd, _, SymExpr::Const(c)) if c.as_i128().is_some_and(|(v, _)| v == 0) => {
                    return lhs;
                }
                (BinOp::WrapAdd, SymExpr::Const(c), _) if c.as_i128().is_some_and(|(v, _)| v == 0) => {
                    return rhs;
                }
                (BinOp::WrapSub, _, SymExpr::Const(c)) if c.as_i128().is_some_and(|(v, _)| v == 0) => {
                    return lhs;
                }
                (BinOp::WrapMul, _, SymExpr::Const(c)) if c.as_i128().is_some_and(|(v, _)| v == 1) => {
                    return lhs;
                }
                (BinOp::WrapMul, SymExpr::Const(c), _) if c.as_i128().is_some_and(|(v, _)| v == 1) => {
                    return rhs;
                }
                (BinOp::BitAnd, _, SymExpr::Const(c)) if c.as_i128().is_some_and(|(v, _)| v == 0) => {
                    return rhs;
                }
                (BinOp::BitOr, _, SymExpr::Const(c)) if c.as_i128().is_some_and(|(v, _)| v == 0) => {
                    return lhs;
                }
                (BinOp::BitXor, _, SymExpr::Const(c)) if c.as_i128().is_some_and(|(v, _)| v == 0) => {
                    return lhs;
                }
                (BinOp::BitXor, _, _) if lhs == rhs => {
                    return self.intern(SymExpr::Const(zero_for_ty(ty)));
                }
                _ => {}
            }
        }
        // Sound exact equality on identical integer/bool terms (NEVER floats: NaN != NaN!).
        if matches!(val_op, BinOp::Eq) && lhs == rhs && matches!(ty, "i32" | "u32" | "i64" | "u64" | "bool" | "unit") {
            return self.bool_const(true);
        }
        if matches!(val_op, BinOp::Ne) && lhs == rhs && matches!(ty, "i32" | "u32" | "i64" | "u64" | "bool" | "unit") {
            return self.bool_const(false);
        }
        self.intern(SymExpr::Bin {
            op: val_op,
            ty_key: ty.to_owned(),
            lhs,
            rhs,
        })
    }

    pub fn make_ite(&mut self, cond: SymId, then_v: SymId, else_v: SymId) -> SymId {
        if then_v == else_v {
            return then_v;
        }
        match self.get(cond).clone() {
            SymExpr::Const(SymConst::Bool(true)) => then_v,
            SymExpr::Const(SymConst::Bool(false)) => else_v,
            _ => self.intern(SymExpr::Ite { cond, then_v, else_v }),
        }
    }

    pub fn make_overflow(&mut self, op: BinOp, ty: &str, lhs: SymId, rhs: SymId) -> SymId {
        if let (Some(li), Some(ri), Some(bounds)) = (
            self.eval_interval(lhs, &HashMap::new()),
            self.eval_interval(rhs, &HashMap::new()),
            Interval::for_type_key(ty),
        ) {
            if let Some(res) = eval_exact_overflow_range(op, li, ri) {
                if res.contains_bounds(bounds) {
                    return self.bool_const(false);
                }
                if res.hi < bounds.lo || res.lo > bounds.hi {
                    return self.bool_const(true);
                }
            }
        }
        self.intern(SymExpr::Overflow {
            op,
            ty_key: ty.to_owned(),
            lhs,
            rhs,
        })
    }

    pub fn make_neg_overflow(&mut self, ty: &str, operand: SymId) -> SymId {
        if let (Some(iv), Some(bounds)) = (
            self.eval_interval(operand, &HashMap::new()),
            Interval::for_type_key(ty),
        ) {
            if iv.lo > bounds.lo {
                return self.bool_const(false);
            }
            if iv.lo == bounds.lo && iv.hi == bounds.lo {
                return self.bool_const(true);
            }
        }
        self.intern(SymExpr::NegOverflow {
            ty_key: ty.to_owned(),
            operand,
        })
    }

    /// Evaluates a conservative exact `i128` interval under assumed path facts.
    pub fn eval_interval(&self, id: SymId, env: &HashMap<SymId, Interval>) -> Option<Interval> {
        if let Some(&iv) = env.get(&id) {
            return Some(iv);
        }
        match self.get(id) {
            SymExpr::Const(c) => c.as_i128().map(|(v, _)| Interval::exact(v)),
            SymExpr::Param { ty_key, .. }
            | SymExpr::Global { ty_key, .. }
            | SymExpr::CallResult { ty_key, .. } => Interval::for_type_key(ty_key),
            SymExpr::Bin { op, ty_key, lhs, rhs } => {
                let bounds = Interval::for_type_key(ty_key)?;
                let l = self.eval_interval(*lhs, env).unwrap_or(bounds);
                let r = self.eval_interval(*rhs, env).unwrap_or(bounds);
                match op {
                    BinOp::WrapAdd => {
                        let raw = Interval {
                            lo: l.lo.checked_add(r.lo)?,
                            hi: l.hi.checked_add(r.hi)?,
                        };
                        if raw.contains_bounds(bounds) { Some(raw) } else { Some(bounds) }
                    }
                    BinOp::WrapSub => {
                        let raw = Interval {
                            lo: l.lo.checked_sub(r.hi)?,
                            hi: l.hi.checked_sub(r.lo)?,
                        };
                        if raw.contains_bounds(bounds) { Some(raw) } else { Some(bounds) }
                    }
                    BinOp::WrapMul => {
                        let raw = eval_exact_overflow_range(BinOp::CheckedMul, l, r)?;
                        if raw.contains_bounds(bounds) { Some(raw) } else { Some(bounds) }
                    }
                    BinOp::BitAnd => {
                        if r.lo == r.hi && r.lo >= 0 {
                            Interval { lo: 0, hi: r.hi }.intersect(bounds)
                        } else if l.lo == l.hi && l.lo >= 0 {
                            Interval { lo: 0, hi: l.hi }.intersect(bounds)
                        } else {
                            Some(bounds)
                        }
                    }
                    BinOp::CheckedRem => {
                        if r.lo == r.hi && r.lo > 0 {
                            let d = r.lo;
                            let iv = if l.lo >= 0 {
                                Interval { lo: 0, hi: d - 1 }
                            } else {
                                Interval { lo: -(d - 1), hi: d - 1 }
                            };
                            iv.intersect(bounds)
                        } else {
                            Some(bounds)
                        }
                    }
                    _ => Some(bounds),
                }
            }
            SymExpr::Ite { then_v, else_v, .. } => {
                let a = self.eval_interval(*then_v, env)?;
                let b = self.eval_interval(*else_v, env)?;
                Some(Interval { lo: a.lo.min(b.lo), hi: a.hi.max(b.hi) })
            }
            SymExpr::Cast { kind, operand } => {
                let inner = self.eval_interval(*operand, env);
                match kind {
                    CastKind::U32ToU64 | CastKind::U32ToI64 => {
                        let b = Interval { lo: 0, hi: u32::MAX as i128 };
                        Some(inner.and_then(|iv| iv.intersect(b)).unwrap_or(b))
                    }
                    CastKind::I32ToI64 => {
                        let b = Interval { lo: i32::MIN as i128, hi: i32::MAX as i128 };
                        Some(inner.and_then(|iv| iv.intersect(b)).unwrap_or(b))
                    }
                    CastKind::I64ToI32Trunc | CastKind::I64ToI32Checked | CastKind::U32ToI32Checked => {
                        Some(Interval { lo: i32::MIN as i128, hi: i32::MAX as i128 })
                    }
                    CastKind::I32ToU32Wrap | CastKind::U64ToU32Checked | CastKind::I32ToU32Checked => {
                        Some(Interval { lo: 0, hi: u32::MAX as i128 })
                    }
                    CastKind::U32ToI32Wrap => Some(Interval { lo: i32::MIN as i128, hi: i32::MAX as i128 }),
                    CastKind::I64ToU64Wrap | CastKind::I64ToU64Checked => Some(Interval { lo: 0, hi: u64::MAX as i128 }),
                    CastKind::U64ToI64Wrap | CastKind::U64ToI64Checked => Some(Interval { lo: i64::MIN as i128, hi: i64::MAX as i128 }),
                    CastKind::BoolToU32 => Some(Interval { lo: 0, hi: 1 }),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Collects integer intervals implied by a conjunction of path predicates.
    pub fn refine_intervals(&self, path: SymId) -> HashMap<SymId, Interval> {
        let mut env = HashMap::new();
        let mut stack = vec![path];
        let mut seen = BTreeSet::new();
        while let Some(cur) = stack.pop() {
            if !seen.insert(cur) {
                continue;
            }
            match self.get(cur) {
                SymExpr::Bin { op: BinOp::And, lhs, rhs, .. } => {
                    stack.push(*lhs);
                    stack.push(*rhs);
                }
                SymExpr::Un { op: UnOp::Not, operand, .. } => {
                    // Negate simple ordered integer comparisons only.
                    if let SymExpr::Bin { op, ty_key, lhs, rhs } = self.get(*operand) {
                        let flipped = match op {
                            BinOp::Lt => Some(BinOp::Ge),
                            BinOp::Le => Some(BinOp::Gt),
                            BinOp::Gt => Some(BinOp::Le),
                            BinOp::Ge => Some(BinOp::Lt),
                            _ => None,
                        };
                        if let Some(fop) = flipped {
                            apply_cmp_bound(self, fop, ty_key, *lhs, *rhs, &mut env);
                        }
                    }
                }
                SymExpr::Bin { op, ty_key, lhs, rhs } => {
                    apply_cmp_bound(self, *op, ty_key, *lhs, *rhs, &mut env);
                }
                _ => {}
            }
        }
        env
    }

    /// Returns `true` when `pred` is soundly proved `false` under `path`.
    pub fn is_unsat_under(&self, path: SymId, pred: SymId) -> bool {
        if let SymExpr::Const(SymConst::Bool(false)) = self.get(pred) {
            return true;
        }
        if let SymExpr::Const(SymConst::Bool(false)) = self.get(path) {
            return true;
        }
        let iv_env = self.refine_intervals(path);
        match self.get(pred) {
            SymExpr::Overflow { op, ty_key, lhs, rhs } => {
                if let (Some(li), Some(ri), Some(bounds)) = (
                    self.eval_interval(*lhs, &iv_env),
                    self.eval_interval(*rhs, &iv_env),
                    Interval::for_type_key(ty_key),
                ) {
                    if let Some(res) = eval_exact_overflow_range(*op, li, ri) {
                        return res.contains_bounds(bounds);
                    }
                }
                false
            }
            SymExpr::NegOverflow { ty_key, operand } => {
                if let (Some(iv), Some(bounds)) = (
                    self.eval_interval(*operand, &iv_env),
                    Interval::for_type_key(ty_key),
                ) {
                    return iv.lo > bounds.lo;
                }
                false
            }
            SymExpr::Bin { op, ty_key, lhs, rhs } if is_int_ty_key(ty_key) => {
                if let (Some(li), Some(ri)) = (
                    self.eval_interval(*lhs, &iv_env),
                    self.eval_interval(*rhs, &iv_env),
                ) {
                    return cmp_definitely_false(*op, li, ri);
                }
                false
            }
            SymExpr::Un { op: UnOp::Not, operand, .. } => {
                if let SymExpr::Bin { op, ty_key, lhs, rhs } = self.get(*operand) {
                    if is_int_ty_key(ty_key) {
                        if let Some(fop) = flip_ordered_cmp(*op) {
                            if let (Some(li), Some(ri)) = (
                                self.eval_interval(*lhs, &iv_env),
                                self.eval_interval(*rhs, &iv_env),
                            ) {
                                if cmp_definitely_false(fop, li, ri) {
                                    return true;
                                }
                            }
                        }
                    }
                }
                let mut stack = vec![path];
                let mut seen = BTreeSet::new();
                while let Some(cur) = stack.pop() {
                    if !seen.insert(cur) {
                        continue;
                    }
                    if *operand == cur {
                        return true;
                    }
                    if let SymExpr::Bin { op: BinOp::And, lhs, rhs, .. } = self.get(cur) {
                        stack.push(*lhs);
                        stack.push(*rhs);
                    }
                }
                false
            }
            _ => {
                // Check direct contradiction `pred == !conjunct` or `path => !pred`.
                let mut stack = vec![path];
                let mut seen = BTreeSet::new();
                while let Some(cur) = stack.pop() {
                    if !seen.insert(cur) {
                        continue;
                    }
                    if let SymExpr::Un { op: UnOp::Not, operand, .. } = self.get(cur) {
                        if *operand == pred {
                            return true;
                        }
                    }
                    if let SymExpr::Un { op: UnOp::Not, operand, .. } = self.get(pred) {
                        if *operand == cur {
                            return true;
                        }
                    }
                    if let SymExpr::Bin { op: BinOp::And, lhs, rhs, .. } = self.get(cur) {
                        stack.push(*lhs);
                        stack.push(*rhs);
                    }
                }
                false
            }
        }
    }

    /// Returns `true` when `path => a == b` holds soundly.
    pub fn proves_equal_under(&self, path: SymId, a: SymId, b: SymId) -> bool {
        if a == b {
            return true;
        }
        if let SymExpr::Const(SymConst::Bool(false)) = self.get(path) {
            return true;
        }
        match (self.get(a), self.get(b)) {
            (
                SymExpr::Aggregate { tag: ta, elems: ea },
                SymExpr::Aggregate { tag: tb, elems: eb },
            ) if ta == tb && ea.len() == eb.len() => {
                ea.iter().zip(eb).all(|(&x, &y)| self.proves_equal_under(path, x, y))
            }
            (SymExpr::Ite { cond, then_v, else_v }, _) => {
                self.proves_equal_under(path, *then_v, b)
                    && self.proves_equal_under(path, *else_v, b)
                    || (self.is_unsat_under(path, *cond) && self.proves_equal_under(path, *else_v, b))
            }
            (_, SymExpr::Ite { cond, then_v, else_v }) => {
                self.proves_equal_under(path, a, *then_v)
                    && self.proves_equal_under(path, a, *else_v)
                    || (self.is_unsat_under(path, *cond) && self.proves_equal_under(path, a, *else_v))
            }
            _ => false,
        }
    }

    /// Renders a valid SMT-LIB2 refutation query for `(assert (and path (not (= a b))))`
    /// over exact bit-vectors when all nodes lie inside the supported SMT-LIB2 fragment.
    pub fn render_smt2_equiv_query(&self, path: SymId, a: SymId, b: SymId) -> Option<String> {
        let mut decls = BTreeMap::new();
        let mut body_cache = HashMap::new();
        let p_s = self.to_smt2(path, &mut decls, &mut body_cache)?;
        let a_s = self.to_smt2(a, &mut decls, &mut body_cache)?;
        let b_s = self.to_smt2(b, &mut decls, &mut body_cache)?;
        let mut q = String::new();
        q.push_str("(set-logic ALL)\n");
        for (name, sort) in decls {
            let _ = writeln!(q, "(declare-const {name} {sort})");
        }
        let _ = writeln!(q, "(assert {p_s})");
        let _ = writeln!(q, "(assert (not (= {a_s} {b_s})))");
        q.push_str("(check-sat)\n");
        Some(q)
    }

    fn to_smt2(
        &self,
        id: SymId,
        decls: &mut BTreeMap<String, String>,
        cache: &mut HashMap<SymId, String>,
    ) -> Option<String> {
        if let Some(s) = cache.get(&id) {
            return Some(s.clone());
        }
        let expr = match self.get(id) {
            SymExpr::Const(c) => match c {
                SymConst::Bool(b) => b.to_string(),
                SymConst::I32(v) => format!("(_ bv{} 32)", *v as u32),
                SymConst::U32(v) => format!("(_ bv{v} 32)"),
                SymConst::I64(v) => format!("(_ bv{} 64)", *v as u64),
                SymConst::U64(v) => format!("(_ bv{v} 64)"),
                _ => return None,
            },
            SymExpr::Param { index, ty_key, .. } => {
                let sort = smt2_sort(ty_key)?;
                let name = format!("p_{index}");
                decls.insert(name.clone(), sort.to_owned());
                name
            }
            SymExpr::Global { id, epoch, ty_key } => {
                let sort = smt2_sort(ty_key)?;
                let name = format!("g_{id}_{epoch}");
                decls.insert(name.clone(), sort.to_owned());
                name
            }
            SymExpr::Un { op, operand, .. } => {
                let x = self.to_smt2(*operand, decls, cache)?;
                match op {
                    UnOp::Not => format!("(not {x})"),
                    UnOp::BitNot => format!("(bvnot {x})"),
                    UnOp::WrapNeg | UnOp::CheckedNeg => format!("(bvneg {x})"),
                    _ => return None,
                }
            }
            SymExpr::Bin { op, ty_key, lhs, rhs } => {
                let l = self.to_smt2(*lhs, decls, cache)?;
                let r = self.to_smt2(*rhs, decls, cache)?;
                let signed = matches!(ty_key.as_str(), "i32" | "i64");
                match op {
                    BinOp::And => format!("(and {l} {r})"),
                    BinOp::Or => format!("(or {l} {r})"),
                    BinOp::WrapAdd | BinOp::CheckedAdd => format!("(bvadd {l} {r})"),
                    BinOp::WrapSub | BinOp::CheckedSub => format!("(bvsub {l} {r})"),
                    BinOp::WrapMul | BinOp::CheckedMul => format!("(bvmul {l} {r})"),
                    BinOp::BitAnd => format!("(bvand {l} {r})"),
                    BinOp::BitOr => format!("(bvor {l} {r})"),
                    BinOp::BitXor => format!("(bvxor {l} {r})"),
                    BinOp::Eq => format!("(= {l} {r})"),
                    BinOp::Ne => format!("(not (= {l} {r}))"),
                    BinOp::Lt if signed => format!("(bvslt {l} {r})"),
                    BinOp::Lt => format!("(bvult {l} {r})"),
                    BinOp::Le if signed => format!("(bvsle {l} {r})"),
                    BinOp::Le => format!("(bvule {l} {r})"),
                    BinOp::Gt if signed => format!("(bvsgt {l} {r})"),
                    BinOp::Gt => format!("(bvugt {l} {r})"),
                    BinOp::Ge if signed => format!("(bvsge {l} {r})"),
                    BinOp::Ge => format!("(bvuge {l} {r})"),
                    _ => return None,
                }
            }
            SymExpr::Overflow { op, ty_key, lhs, rhs } => {
                let l = self.to_smt2(*lhs, decls, cache)?;
                let r = self.to_smt2(*rhs, decls, cache)?;
                let signed = matches!(ty_key.as_str(), "i32" | "i64");
                let bits = match ty_key.as_str() {
                    "i64" | "u64" => 64usize,
                    "i32" | "u32" => 32usize,
                    _ => return None,
                };
                let uid = id.0;
                // Portable core SMT-LIB2 BitVec overflow encodings (Z3 4.8+ compatible).
                match (op, signed) {
                    (BinOp::CheckedAdd, true) => format!(
                        "(let ((_bov_{uid} (bvadd ((_ sign_extend 1) {l}) ((_ sign_extend 1) {r})))) (not (= ((_ extract {bits} {bits}) _bov_{uid}) ((_ extract {} {}) _bov_{uid}))))",
                        bits - 1,
                        bits - 1
                    ),
                    (BinOp::CheckedAdd, false) => format!(
                        "(= ((_ extract {bits} {bits}) (bvadd ((_ zero_extend 1) {l}) ((_ zero_extend 1) {r}))) #b1)"
                    ),
                    (BinOp::CheckedSub, true) => format!(
                        "(let ((_bov_{uid} (bvsub ((_ sign_extend 1) {l}) ((_ sign_extend 1) {r})))) (not (= ((_ extract {bits} {bits}) _bov_{uid}) ((_ extract {} {}) _bov_{uid}))))",
                        bits - 1,
                        bits - 1
                    ),
                    (BinOp::CheckedSub, false) => format!("(bvult {l} {r})"),
                    (BinOp::CheckedMul, true) => format!(
                        "(let ((_bov_{uid} (bvmul ((_ sign_extend {bits}) {l}) ((_ sign_extend {bits}) {r})))) (not (= _bov_{uid} ((_ sign_extend {bits}) ((_ extract {} 0) _bov_{uid})))))",
                        bits - 1
                    ),
                    (BinOp::CheckedMul, false) => format!(
                        "(not (= ((_ extract {} {bits}) (bvmul ((_ zero_extend {bits}) {l}) ((_ zero_extend {bits}) {r}))) (_ bv0 {bits})))",
                        2 * bits - 1
                    ),
                    _ => return None,
                }
            }
            SymExpr::Ite { cond, then_v, else_v } => {
                let c = self.to_smt2(*cond, decls, cache)?;
                let t = self.to_smt2(*then_v, decls, cache)?;
                let e = self.to_smt2(*else_v, decls, cache)?;
                format!("(ite {c} {t} {e})")
            }
            _ => return None,
        };
        cache.insert(id, expr.clone());
        Some(expr)
    }
}

fn smt2_sort(ty_key: &str) -> Option<&'static str> {
    match ty_key {
        "bool" => Some("Bool"),
        "i32" | "u32" => Some("(_ BitVec 32)"),
        "i64" | "u64" => Some("(_ BitVec 64)"),
        _ => None,
    }
}

fn zero_for_ty(ty: &str) -> SymConst {
    match ty {
        "i32" => SymConst::I32(0),
        "u32" => SymConst::U32(0),
        "i64" => SymConst::I64(0),
        "u64" => SymConst::U64(0),
        _ => SymConst::Unit,
    }
}

fn eval_exact_overflow_range(op: BinOp, l: Interval, r: Interval) -> Option<Interval> {
    match op {
        BinOp::CheckedAdd => Some(Interval {
            lo: l.lo.checked_add(r.lo)?,
            hi: l.hi.checked_add(r.hi)?,
        }),
        BinOp::CheckedSub => Some(Interval {
            lo: l.lo.checked_sub(r.hi)?,
            hi: l.hi.checked_sub(r.lo)?,
        }),
        BinOp::CheckedMul => {
            let p0 = l.lo.checked_mul(r.lo)?;
            let p1 = l.lo.checked_mul(r.hi)?;
            let p2 = l.hi.checked_mul(r.lo)?;
            let p3 = l.hi.checked_mul(r.hi)?;
            Some(Interval {
                lo: p0.min(p1).min(p2).min(p3),
                hi: p0.max(p1).max(p2).max(p3),
            })
        }
        _ => None,
    }
}

fn apply_cmp_bound(
    arena: &SymArena,
    op: BinOp,
    ty_key: &str,
    lhs: SymId,
    rhs: SymId,
    env: &mut HashMap<SymId, Interval>,
) {
    let Some(bounds) = Interval::for_type_key(ty_key) else {
        return;
    };
    let Some(rr) = arena.eval_interval(rhs, env) else {
        return;
    };
    let cur = env.get(&lhs).copied().unwrap_or(bounds);
    let next = match op {
        BinOp::Lt => Interval { lo: cur.lo, hi: cur.hi.min(rr.hi.saturating_sub(1)) },
        BinOp::Le => Interval { lo: cur.lo, hi: cur.hi.min(rr.hi) },
        BinOp::Gt => Interval { lo: cur.lo.max(rr.lo.saturating_add(1)), hi: cur.hi },
        BinOp::Ge => Interval { lo: cur.lo.max(rr.lo), hi: cur.hi },
        BinOp::Eq => Interval { lo: cur.lo.max(rr.lo), hi: cur.hi.min(rr.hi) },
        _ => cur,
    };
    if let Some(inter) = cur.intersect(next) {
        env.insert(lhs, inter);
    }
}

fn fold_exact_int_or_bool(op: BinOp, a: &SymConst, b: &SymConst) -> Option<SymConst> {
    match (op, a, b) {
        (BinOp::WrapAdd, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::I32(x.wrapping_add(*y))),
        (BinOp::WrapAdd, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::U32(x.wrapping_add(*y))),
        (BinOp::WrapAdd, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::I64(x.wrapping_add(*y))),
        (BinOp::WrapAdd, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::U64(x.wrapping_add(*y))),
        (BinOp::WrapSub, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::I32(x.wrapping_sub(*y))),
        (BinOp::WrapSub, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::U32(x.wrapping_sub(*y))),
        (BinOp::WrapSub, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::I64(x.wrapping_sub(*y))),
        (BinOp::WrapSub, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::U64(x.wrapping_sub(*y))),
        (BinOp::WrapMul, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::I32(x.wrapping_mul(*y))),
        (BinOp::WrapMul, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::U32(x.wrapping_mul(*y))),
        (BinOp::WrapMul, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::I64(x.wrapping_mul(*y))),
        (BinOp::WrapMul, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::U64(x.wrapping_mul(*y))),
        (BinOp::BitAnd, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::I32(x & y)),
        (BinOp::BitAnd, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::U32(x & y)),
        (BinOp::BitAnd, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::I64(x & y)),
        (BinOp::BitAnd, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::U64(x & y)),
        (BinOp::BitOr, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::I32(x | y)),
        (BinOp::BitOr, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::U32(x | y)),
        (BinOp::BitOr, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::I64(x | y)),
        (BinOp::BitOr, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::U64(x | y)),
        (BinOp::BitXor, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::I32(x ^ y)),
        (BinOp::BitXor, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::U32(x ^ y)),
        (BinOp::BitXor, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::I64(x ^ y)),
        (BinOp::BitXor, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::U64(x ^ y)),
        (BinOp::And, SymConst::Bool(x), SymConst::Bool(y)) => Some(SymConst::Bool(*x && *y)),
        (BinOp::Or, SymConst::Bool(x), SymConst::Bool(y)) => Some(SymConst::Bool(*x || *y)),
        (BinOp::Eq, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::Bool(x == y)),
        (BinOp::Eq, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::Bool(x == y)),
        (BinOp::Eq, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::Bool(x == y)),
        (BinOp::Eq, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::Bool(x == y)),
        (BinOp::Eq, SymConst::Bool(x), SymConst::Bool(y)) => Some(SymConst::Bool(x == y)),
        (BinOp::Ne, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::Bool(x != y)),
        (BinOp::Ne, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::Bool(x != y)),
        (BinOp::Ne, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::Bool(x != y)),
        (BinOp::Ne, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::Bool(x != y)),
        (BinOp::Ne, SymConst::Bool(x), SymConst::Bool(y)) => Some(SymConst::Bool(x != y)),
        (BinOp::Lt, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::Bool(x < y)),
        (BinOp::Lt, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::Bool(x < y)),
        (BinOp::Lt, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::Bool(x < y)),
        (BinOp::Lt, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::Bool(x < y)),
        (BinOp::Le, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::Bool(x <= y)),
        (BinOp::Le, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::Bool(x <= y)),
        (BinOp::Le, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::Bool(x <= y)),
        (BinOp::Le, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::Bool(x <= y)),
        (BinOp::Gt, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::Bool(x > y)),
        (BinOp::Gt, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::Bool(x > y)),
        (BinOp::Gt, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::Bool(x > y)),
        (BinOp::Gt, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::Bool(x > y)),
        (BinOp::Ge, SymConst::I32(x), SymConst::I32(y)) => Some(SymConst::Bool(x >= y)),
        (BinOp::Ge, SymConst::U32(x), SymConst::U32(y)) => Some(SymConst::Bool(x >= y)),
        (BinOp::Ge, SymConst::I64(x), SymConst::I64(y)) => Some(SymConst::Bool(x >= y)),
        (BinOp::Ge, SymConst::U64(x), SymConst::U64(y)) => Some(SymConst::Bool(x >= y)),
        _ => None,
    }
}

/// Ordered observable side-effect event captured in symbolic traces.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SymEvent {
    Print { format: u8, newline: bool, value: Option<SymId> },
    WriteGlobal { global: u32, value: SymId },
    Drop { ty_key: String, value: SymId },
    CapCall { cap: String, method: String, args: Vec<SymId> },
    Alloc { ty_key: String, count: SymId },
    Call { callee_name: String, args: Vec<SymId> },
    MemEffect { kind: String, args: Vec<SymId> },
}

/// Terminal outcome of one symbolic execution path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SymOutcome {
    Return { value: SymId, events: Vec<SymEvent> },
    Trap { code: TrapCode, events: Vec<SymEvent> },
    Unreachable { events: Vec<SymEvent> },
}

/// Result of querying an optional external Z3 solver binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Z3Verdict {
    Unsat,
    Sat,
    Unavailable,
    Unknown(String),
}

pub fn resolve_z3_bin(explicit: Option<&str>) -> Option<String> {
    if let Some(p) = explicit {
        return std::path::Path::new(p).is_file().then(|| p.to_owned());
    }
    if let Ok(env_p) = std::env::var("SLIME_Z3_BIN") {
        if !env_p.is_empty() && std::path::Path::new(&env_p).is_file() {
            return Some(env_p);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(if cfg!(windows) { "z3.exe" } else { "z3" });
        if cand.is_file() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    None
}

pub fn run_z3_query(z3_bin: Option<&str>, script: &str, timeout_ms: u64) -> Z3Verdict {
    let Some(z3_path) = resolve_z3_bin(z3_bin) else {
        return Z3Verdict::Unavailable;
    };
    let z3_secs = timeout_ms.div_ceil(1000).max(1);
    let mut child = match Command::new(z3_path)
        .args(["-in", "-smt2", &format!("-T:{z3_secs}")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return Z3Verdict::Unknown(format!("spawn failed: {e}")),
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(script.as_bytes()).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Z3Verdict::Unknown("stdin write failed".into());
        }
    }
    let out_h = child.stdout.take().map(|mut out| {
        thread::spawn(move || {
            let mut s = String::new();
            let _ = out.read_to_string(&mut s);
            s
        })
    });
    let err_h = child.stderr.take().map(|mut err| {
        thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            s
        })
    });
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.saturating_add(500));
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_h.and_then(|h| h.join().ok());
                    let _ = err_h.and_then(|h| h.join().ok());
                    return Z3Verdict::Unknown("timeout".into());
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Z3Verdict::Unknown(format!("wait failed: {e}"));
            }
        }
    }
    let stdout = out_h.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = err_h.and_then(|h| h.join().ok()).unwrap_or_default();
    match stdout.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("") {
        "unsat" => Z3Verdict::Unsat,
        "sat" if !stdout.contains("(error ") => Z3Verdict::Sat,
        other => Z3Verdict::Unknown(format!("{other} {stderr}").trim().to_owned()),
    }
}
