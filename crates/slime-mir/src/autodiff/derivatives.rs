//! Strict IEEE-754 forward (JVP) and reverse (VJP) derivative emission helpers
//! for every differentiable MIR `BinOp`, `UnOp`, `CastKind`, and math `MirIntrinsic`.

use crate::ir::{
    AggregateKind, BinOp, CastKind, ConstValue, Function, MirIntrinsic, Operand, Place, Projection, Rvalue,
    Statement, Terminator, UnOp,
};
use crate::span::Span;
use crate::types::{BlockId, LocalId, Type};

use super::types::ensure_local;

/// Cursor emitting sequential MIR statements and clean inline CFG diamonds into `func`.
pub struct EmitCtx<'a> {
    pub func: &'a mut Function,
    pub cur_bb: BlockId,
    pub span: Span,
}

impl<'a> EmitCtx<'a> {
    pub fn new(func: &'a mut Function, cur_bb: BlockId, span: Span) -> Self {
        Self { func, cur_bb, span }
    }

    pub fn push(&mut self, stmt: Statement) {
        self.func.blocks[self.cur_bb.index()].push(stmt);
    }

    pub fn assign(&mut self, dst: Place, rvalue: Rvalue) {
        let span = self.span;
        self.push(Statement::Assign { place: dst, rvalue, span });
    }

    pub fn assign_new(&mut self, name: &str, ty: Type, rvalue: Rvalue) -> LocalId {
        let id = self.func.add_local(name, ty, true, self.span);
        self.assign(Place::local(id), rvalue);
        id
    }

    pub fn binop(&mut self, op: BinOp, ty: Type, lhs: Operand, rhs: Operand) -> LocalId {
        self.assign_new("__ad_op", ty, Rvalue::BinaryOp { op, lhs, rhs })
    }

    pub fn unop(&mut self, op: UnOp, ty: Type, operand: Operand) -> LocalId {
        self.assign_new("__ad_uop", ty, Rvalue::UnaryOp { op, operand })
    }

    pub fn cast(&mut self, kind: CastKind, ty: Type, operand: Operand) -> LocalId {
        self.assign_new("__ad_cst", ty, Rvalue::Cast { kind, operand })
    }

    pub fn ensure_local(&mut self, op: Operand, ty: &Type) -> LocalId {
        ensure_local(self.func, self.cur_bb, op, ty, self.span)
    }

    /// Emits `if cond { then_fn() } else { else_fn() }` returning a single merged value of `res_ty`.
    pub fn select_val<F1, F2>(
        &mut self,
        cond: Operand,
        res_ty: Type,
        then_fn: F1,
        else_fn: F2,
    ) -> LocalId
    where
        F1: FnOnce(&mut EmitCtx<'_>) -> Operand,
        F2: FnOnce(&mut EmitCtx<'_>) -> Operand,
    {
        let out = self.func.add_local("__ad_sel", res_ty, true, self.span);
        let then_bb = self.func.add_block();
        let else_bb = self.func.add_block();
        let merge_bb = self.func.add_block();
        let span = self.span;

        self.func.blocks[self.cur_bb.index()].set_term(Terminator::Branch {
            cond,
            then_block: then_bb,
            else_block: else_bb,
            span,
        });

        let mut tctx = EmitCtx::new(self.func, then_bb, span);
        let tv = then_fn(&mut tctx);
        tctx.assign(Place::local(out), Rvalue::Use(tv));
        let t_end = tctx.cur_bb;
        tctx.func.blocks[t_end.index()].set_term(Terminator::Goto(merge_bb));

        let mut ectx = EmitCtx::new(self.func, else_bb, span);
        let ev = else_fn(&mut ectx);
        ectx.assign(Place::local(out), Rvalue::Use(ev));
        let e_end = ectx.cur_bb;
        ectx.func.blocks[e_end.index()].set_term(Terminator::Goto(merge_bb));

        self.cur_bb = merge_bb;
        out
    }

    pub fn branch_if<F1, F2>(&mut self, cond: Operand, then_fn: F1, else_fn: F2)
    where
        F1: FnOnce(&mut EmitCtx<'_>),
        F2: FnOnce(&mut EmitCtx<'_>),
    {
        let then_bb = self.func.add_block();
        let else_bb = self.func.add_block();
        let merge_bb = self.func.add_block();
        let span = self.span;

        self.func.blocks[self.cur_bb.index()].set_term(Terminator::Branch {
            cond,
            then_block: then_bb,
            else_block: else_bb,
            span,
        });

        let mut tctx = EmitCtx::new(self.func, then_bb, span);
        then_fn(&mut tctx);
        let t_end = tctx.cur_bb;
        tctx.func.blocks[t_end.index()].set_term(Terminator::Goto(merge_bb));

        let mut ectx = EmitCtx::new(self.func, else_bb, span);
        else_fn(&mut ectx);
        let e_end = ectx.cur_bb;
        ectx.func.blocks[e_end.index()].set_term(Terminator::Goto(merge_bb));

        self.cur_bb = merge_bb;
    }
}

pub fn fconst(ty: &Type, val: f64) -> Operand {
    match ty {
        Type::F32 => Operand::Const(ConstValue::F32(val as f32)),
        Type::F64 => Operand::Const(ConstValue::F64(val)),
        _ => Operand::Const(ConstValue::Unit),
    }
}

pub fn fzero(ty: &Type) -> Operand {
    match ty {
        Type::F32 => Operand::Const(ConstValue::F32(0.0)),
        Type::F64 => Operand::Const(ConstValue::F64(0.0)),
        Type::Vec2 => Operand::Const(ConstValue::Vec2([0.0; 2])),
        Type::Vec3 => Operand::Const(ConstValue::Vec3([0.0; 3])),
        Type::Vec4 => Operand::Const(ConstValue::Vec4([0.0; 4])),
        Type::Mat4 => Operand::Const(ConstValue::Mat4([0.0; 16])),
        _ => Operand::Const(ConstValue::Unit),
    }
}

fn fqnan(ty: &Type) -> Operand {
    match ty {
        Type::F32 => Operand::Const(ConstValue::F32(f32::from_bits(0x7fc0_0000))),
        Type::F64 => Operand::Const(ConstValue::F64(f64::from_bits(0x7ff8_0000_0000_0000))),
        _ => fzero(ty),
    }
}

fn is_neg_zero(ctx: &mut EmitCtx<'_>, x: Operand, ty: &Type) -> LocalId {
    match ty {
        Type::F32 => {
            let bits = ctx.cast(CastKind::F32ToBits, Type::U32, x);
            ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(bits), Operand::Const(ConstValue::U32(0x8000_0000)))
        }
        _ => {
            let bits = ctx.cast(CastKind::F64ToBits, Type::U64, x);
            ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(bits), Operand::Const(ConstValue::U64(0x8000_0000_0000_0000)))
        }
    }
}

/// A nonzero numeric literal rules out opposite signed-zero ties and
/// double NaN. The active value wins an ordered comparison, including
/// equality only on the left. A dynamic NaN always loses to the literal.
fn ordered_nonzero_literal(value: &Operand) -> bool {
    match value {
        Operand::Const(ConstValue::F32(c)) => *c != 0.0 && !c.is_nan(),
        Operand::Const(ConstValue::F64(c)) => *c != 0.0 && !c.is_nan(),
        _ => false,
    }
}

/// Returns `(pick_b, both_nan)` matching `slime_mir::semantics::min_f32/max_f32/min_f64/max_f64`.
fn extrema_selector(
    ctx: &mut EmitCtx<'_>,
    a: Operand,
    b: Operand,
    ty: &Type,
    is_max: bool,
) -> (LocalId, LocalId) {
    let al = ctx.ensure_local(a, ty);
    let bl = ctx.ensure_local(b, ty);
    let a_nan = ctx.binop(BinOp::Ne, Type::Bool, Operand::copy_local(al), Operand::copy_local(al));
    let b_nan = ctx.binop(BinOp::Ne, Type::Bool, Operand::copy_local(bl), Operand::copy_local(bl));
    let both_nan = ctx.binop(BinOp::And, Type::Bool, Operand::copy_local(a_nan), Operand::copy_local(b_nan));

    let not_b_nan = ctx.unop(UnOp::Not, Type::Bool, Operand::copy_local(b_nan));
    let cmp_op = if is_max { BinOp::Gt } else { BinOp::Lt };
    let b_strict = ctx.binop(cmp_op, Type::Bool, Operand::copy_local(bl), Operand::copy_local(al));
    let eq = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(al), Operand::copy_local(bl));
    let a_nz = is_neg_zero(ctx, Operand::copy_local(al), ty);
    let b_nz = is_neg_zero(ctx, Operand::copy_local(bl), ty);
    let tie_b = if is_max {
        let not_b_nz = ctx.unop(UnOp::Not, Type::Bool, Operand::copy_local(b_nz));
        ctx.binop(BinOp::And, Type::Bool, Operand::copy_local(a_nz), Operand::copy_local(not_b_nz))
    } else {
        let not_a_nz = ctx.unop(UnOp::Not, Type::Bool, Operand::copy_local(a_nz));
        ctx.binop(BinOp::And, Type::Bool, Operand::copy_local(not_a_nz), Operand::copy_local(b_nz))
    };
    let eq_tie = ctx.binop(BinOp::And, Type::Bool, Operand::copy_local(eq), Operand::copy_local(tie_b));
    let b_beats_a = ctx.binop(BinOp::Or, Type::Bool, Operand::copy_local(b_strict), Operand::copy_local(eq_tie));
    let pick_b_non_nan = ctx.binop(BinOp::Or, Type::Bool, Operand::copy_local(a_nan), Operand::copy_local(b_beats_a));
    let pick_b = ctx.binop(BinOp::And, Type::Bool, Operand::copy_local(not_b_nan), Operand::copy_local(pick_b_non_nan));
    (pick_b, both_nan)
}

fn emit_trunc(ctx: &mut EmitCtx<'_>, x: Operand, ty: &Type) -> LocalId {
    let xl = ctx.ensure_local(x, ty);
    let is_nonneg = ctx.binop(BinOp::Ge, Type::Bool, Operand::copy_local(xl), fzero(ty));
    ctx.select_val(
        Operand::copy_local(is_nonneg),
        ty.clone(),
        |c| Operand::copy_local(c.unop(UnOp::FFloor, ty.clone(), Operand::copy_local(xl))),
        |c| Operand::copy_local(c.unop(UnOp::FCeil, ty.clone(), Operand::copy_local(xl))),
    )
}

fn emit_is_finite(ctx: &mut EmitCtx<'_>, x: Operand, ty: &Type) -> LocalId {
    let xl = ctx.ensure_local(x, ty);
    let diff = ctx.binop(BinOp::FSub, ty.clone(), Operand::copy_local(xl), Operand::copy_local(xl));
    ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(diff), fzero(ty))
}

/// Computes `dpow/dx` safely (zero when `p == 0`, uses `p * y / x` when `x != 0 && y.is_finite()`,
/// else `p * pow(x, p - 1)` so `pow(0, 1)` returns `1.0` and `pow(-2, 3)` returns `12.0`).
pub fn emit_pow_dx(
    ctx: &mut EmitCtx<'_>,
    x: Operand,
    p: Operand,
    y: Operand,
    ty: &Type,
) -> LocalId {
    let xl = ctx.ensure_local(x, ty);
    let pl = ctx.ensure_local(p, ty);
    let yl = ctx.ensure_local(y, ty);
    let p_zero = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(pl), fzero(ty));
    ctx.select_val(
        Operand::copy_local(p_zero),
        ty.clone(),
        |_| fzero(ty),
        |c| {
            let x_nz = c.binop(BinOp::Ne, Type::Bool, Operand::copy_local(xl), fzero(ty));
            let y_fin = emit_is_finite(c, Operand::copy_local(yl), ty);
            let fast_ok = c.binop(BinOp::And, Type::Bool, Operand::copy_local(x_nz), Operand::copy_local(y_fin));
            let res = c.select_val(
                Operand::copy_local(fast_ok),
                ty.clone(),
                |c2| {
                    let q = c2.binop(BinOp::FDiv, ty.clone(), Operand::copy_local(yl), Operand::copy_local(xl));
                    Operand::copy_local(c2.binop(BinOp::FMul, ty.clone(), Operand::copy_local(pl), Operand::copy_local(q)))
                },
                |c2| {
                    let pm1 = c2.binop(BinOp::FSub, ty.clone(), Operand::copy_local(pl), fconst(ty, 1.0));
                    let base = c2.binop(BinOp::FPow, ty.clone(), Operand::copy_local(xl), Operand::copy_local(pm1));
                    Operand::copy_local(c2.binop(BinOp::FMul, ty.clone(), Operand::copy_local(pl), Operand::copy_local(base)))
                },
            );
            Operand::copy_local(res)
        },
    )
}

/// Computes `dpow/dp` safely (`y * ln(x)` for `x > 0`, `0` for `x == 0 && p > 0`, else canonical qNaN).
pub fn emit_pow_dp(
    ctx: &mut EmitCtx<'_>,
    x: Operand,
    p: Operand,
    y: Operand,
    ty: &Type,
) -> LocalId {
    let xl = ctx.ensure_local(x, ty);
    let pl = ctx.ensure_local(p, ty);
    let yl = ctx.ensure_local(y, ty);
    let x_pos = ctx.binop(BinOp::Gt, Type::Bool, Operand::copy_local(xl), fzero(ty));
    ctx.select_val(
        Operand::copy_local(x_pos),
        ty.clone(),
        |c| {
            let lnx = c.unop(UnOp::FLog, ty.clone(), Operand::copy_local(xl));
            Operand::copy_local(c.binop(BinOp::FMul, ty.clone(), Operand::copy_local(yl), Operand::copy_local(lnx)))
        },
        |c| {
            let x_zero = c.binop(BinOp::Eq, Type::Bool, Operand::copy_local(xl), fzero(ty));
            let p_pos = c.binop(BinOp::Gt, Type::Bool, Operand::copy_local(pl), fzero(ty));
            let zero_ok = c.binop(BinOp::And, Type::Bool, Operand::copy_local(x_zero), Operand::copy_local(p_pos));
            let r = c.select_val(Operand::copy_local(zero_ok), ty.clone(), |_| fzero(ty), |_| fqnan(ty));
            Operand::copy_local(r)
        },
    )
}

/// Computes overflow/underflow-safe `(d_y, d_x)` partials for `atan2(y, x)`.
pub fn emit_atan2_partials(
    ctx: &mut EmitCtx<'_>,
    y: Operand,
    x: Operand,
    ty: &Type,
) -> (LocalId, LocalId) {
    let yl = ctx.ensure_local(y, ty);
    let xl = ctx.ensure_local(x, ty);
    let ay = ctx.unop(UnOp::FAbs, ty.clone(), Operand::copy_local(yl));
    let ax = ctx.unop(UnOp::FAbs, ty.clone(), Operand::copy_local(xl));
    let scale = ctx.binop(BinOp::FMax, ty.clone(), Operand::copy_local(ax), Operand::copy_local(ay));
    let sy = ctx.binop(BinOp::FDiv, ty.clone(), Operand::copy_local(yl), Operand::copy_local(scale));
    let sx = ctx.binop(BinOp::FDiv, ty.clone(), Operand::copy_local(xl), Operand::copy_local(scale));
    let sx2 = ctx.binop(BinOp::FMul, ty.clone(), Operand::copy_local(sx), Operand::copy_local(sx));
    let sy2 = ctx.binop(BinOp::FMul, ty.clone(), Operand::copy_local(sy), Operand::copy_local(sy));
    let d = ctx.binop(BinOp::FAdd, ty.clone(), Operand::copy_local(sx2), Operand::copy_local(sy2));
    let py0 = ctx.binop(BinOp::FDiv, ty.clone(), Operand::copy_local(sx), Operand::copy_local(d));
    let py = ctx.binop(BinOp::FDiv, ty.clone(), Operand::copy_local(py0), Operand::copy_local(scale));
    let nsy = ctx.unop(UnOp::FNeg, ty.clone(), Operand::copy_local(sy));
    let px0 = ctx.binop(BinOp::FDiv, ty.clone(), Operand::copy_local(nsy), Operand::copy_local(d));
    let px = ctx.binop(BinOp::FDiv, ty.clone(), Operand::copy_local(px0), Operand::copy_local(scale));
    (py, px)
}

fn vec_len_of(ty: &Type) -> usize {
    ty.vec_len().unwrap_or(0)
}

fn vec_agg_kind(ty: &Type) -> AggregateKind {
    match ty {
        Type::Vec2 => AggregateKind::Vec2,
        Type::Vec3 => AggregateKind::Vec3,
        Type::Vec4 => AggregateKind::Vec4,
        _ => AggregateKind::Mat4,
    }
}

fn emit_mat_transpose(ctx: &mut EmitCtx<'_>, m: LocalId) -> LocalId {
    let mut ops = Vec::with_capacity(16);
    for col in 0..4u32 {
        for row in 0..4u32 {
            // Transposed (row, col) = original (col, row) = flat index `row * 4 + col`.
            let idx = ctx.assign_new("__ad_mi", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(row * 4 + col))));
            ops.push(Operand::Copy(Place::local(m).index(idx)));
        }
    }
    ctx.assign_new("__ad_mt", Type::Mat4, Rvalue::Aggregate { kind: AggregateKind::Mat4, operands: ops })
}

fn emit_outer_mat4(ctx: &mut EmitCtx<'_>, g: LocalId, v: LocalId) -> LocalId {
    let mut ops = Vec::with_capacity(16);
    for col in 0..4u32 {
        for row in 0..4u32 {
            let elem = ctx.binop(
                BinOp::FMul,
                Type::F32,
                Operand::Copy(Place::local(g).field(row)),
                Operand::Copy(Place::local(v).field(col)),
            );
            ops.push(Operand::copy_local(elem));
        }
    }
    ctx.assign_new("__ad_outer", Type::Mat4, Rvalue::Aggregate { kind: AggregateKind::Mat4, operands: ops })
}

/// Emits the forward-mode tangent for `BinOp(lhs, rhs) = primal_out`.
#[allow(clippy::too_many_arguments)]
pub fn emit_forward_binop(
    ctx: &mut EmitCtx<'_>,
    op: BinOp,
    out_ty: &Type,
    lhs_ty: &Type,
    rhs_ty: &Type,
    lhs: Operand,
    dlhs: Option<Operand>,
    rhs: Operand,
    drhs: Option<Operand>,
    primal_out: Operand,
) -> Option<Operand> {
    let da = dlhs.unwrap_or_else(|| fzero(lhs_ty));
    let db = drhs.unwrap_or_else(|| fzero(rhs_ty));
    let a_act = !matches!(da, Operand::Const(ConstValue::F32(v)) if v == 0.0)
        && !matches!(da, Operand::Const(ConstValue::F64(v)) if v == 0.0);
    let b_act = !matches!(db, Operand::Const(ConstValue::F32(v)) if v == 0.0)
        && !matches!(db, Operand::Const(ConstValue::F64(v)) if v == 0.0);

    let res = match op {
        BinOp::FAdd => ctx.binop(BinOp::FAdd, out_ty.clone(), da, db),
        BinOp::FSub => ctx.binop(BinOp::FSub, out_ty.clone(), da, db),
        BinOp::FMul => {
            let t1 = ctx.binop(BinOp::FMul, out_ty.clone(), da, rhs);
            let t2 = ctx.binop(BinOp::FMul, out_ty.clone(), lhs, db);
            ctx.binop(BinOp::FAdd, out_ty.clone(), Operand::copy_local(t1), Operand::copy_local(t2))
        }
        BinOp::FDiv => {
            let yd = ctx.binop(BinOp::FMul, out_ty.clone(), primal_out, db);
            let num = ctx.binop(BinOp::FSub, out_ty.clone(), da, Operand::copy_local(yd));
            ctx.binop(BinOp::FDiv, out_ty.clone(), Operand::copy_local(num), rhs)
        }
        BinOp::FRem => {
            if !b_act {
                return Some(da);
            }
            let q = ctx.binop(BinOp::FDiv, out_ty.clone(), lhs, rhs);
            let tq = emit_trunc(ctx, Operand::copy_local(q), out_ty);
            let prod = ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(tq), db);
            ctx.binop(BinOp::FSub, out_ty.clone(), da, Operand::copy_local(prod))
        }
        BinOp::FMin | BinOp::FMax => {
            let is_max = op == BinOp::FMax;
            let (pick_b, both_nan) = extrema_selector(ctx, lhs, rhs, out_ty, is_max);
            let dal = ctx.ensure_local(da, out_ty);
            let dbl = ctx.ensure_local(db, out_ty);
            ctx.select_val(
                Operand::copy_local(both_nan),
                out_ty.clone(),
                |_| fqnan(out_ty),
                |c| {
                    let r = c.select_val(
                        Operand::copy_local(pick_b),
                        out_ty.clone(),
                        |_| Operand::copy_local(dbl),
                        |_| Operand::copy_local(dal),
                    );
                    Operand::copy_local(r)
                },
            )
        }
        BinOp::FPow => {
            let xl = ctx.ensure_local(lhs, out_ty);
            let pl = ctx.ensure_local(rhs, out_ty);
            let yl = ctx.ensure_local(primal_out, out_ty);
            let dal = ctx.ensure_local(da, out_ty);
            let dbl = ctx.ensure_local(db, out_ty);
            let mut acc: Option<LocalId> = None;
            if a_act {
                let da_nz = ctx.binop(BinOp::Ne, Type::Bool, Operand::copy_local(dal), fzero(out_ty));
                let t1 = ctx.select_val(
                    Operand::copy_local(da_nz),
                    out_ty.clone(),
                    |c| {
                        let px = emit_pow_dx(c, Operand::copy_local(xl), Operand::copy_local(pl), Operand::copy_local(yl), out_ty);
                        Operand::copy_local(c.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(px), Operand::copy_local(dal)))
                    },
                    |_| fzero(out_ty),
                );
                acc = Some(t1);
            }
            if b_act {
                let db_nz = ctx.binop(BinOp::Ne, Type::Bool, Operand::copy_local(dbl), fzero(out_ty));
                let t2 = ctx.select_val(
                    Operand::copy_local(db_nz),
                    out_ty.clone(),
                    |c| {
                        let pp = emit_pow_dp(c, Operand::copy_local(xl), Operand::copy_local(pl), Operand::copy_local(yl), out_ty);
                        Operand::copy_local(c.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(pp), Operand::copy_local(dbl)))
                    },
                    |_| fzero(out_ty),
                );
                acc = Some(match acc {
                    Some(prev) => ctx.binop(BinOp::FAdd, out_ty.clone(), Operand::copy_local(prev), Operand::copy_local(t2)),
                    None => t2,
                });
            }
            return Some(acc.map(Operand::copy_local).unwrap_or_else(|| fzero(out_ty)));
        }
        BinOp::FAtan2 => {
            let (py, px) = emit_atan2_partials(ctx, lhs, rhs, out_ty);
            let t1 = ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(py), da);
            let t2 = ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(px), db);
            ctx.binop(BinOp::FAdd, out_ty.clone(), Operand::copy_local(t1), Operand::copy_local(t2))
        }
        BinOp::VecAdd => ctx.binop(BinOp::VecAdd, out_ty.clone(), da, db),
        BinOp::VecSub => ctx.binop(BinOp::VecSub, out_ty.clone(), da, db),
        BinOp::VecMul => {
            let t1 = ctx.binop(BinOp::VecMul, out_ty.clone(), da, rhs);
            let t2 = ctx.binop(BinOp::VecMul, out_ty.clone(), lhs, db);
            ctx.binop(BinOp::VecAdd, out_ty.clone(), Operand::copy_local(t1), Operand::copy_local(t2))
        }
        BinOp::VecDiv => {
            let yd = ctx.binop(BinOp::VecMul, out_ty.clone(), primal_out, db);
            let num = ctx.binop(BinOp::VecSub, out_ty.clone(), da, Operand::copy_local(yd));
            ctx.binop(BinOp::VecDiv, out_ty.clone(), Operand::copy_local(num), rhs)
        }
        BinOp::VecScale => {
            let t1 = ctx.binop(BinOp::VecScale, out_ty.clone(), da, rhs);
            let t2 = ctx.binop(BinOp::VecScale, out_ty.clone(), lhs, db);
            ctx.binop(BinOp::VecAdd, out_ty.clone(), Operand::copy_local(t1), Operand::copy_local(t2))
        }
        BinOp::VecDot => {
            let t1 = ctx.binop(BinOp::VecDot, Type::F32, da, rhs);
            let t2 = ctx.binop(BinOp::VecDot, Type::F32, lhs, db);
            ctx.binop(BinOp::FAdd, Type::F32, Operand::copy_local(t1), Operand::copy_local(t2))
        }
        BinOp::VecCross => {
            let t1 = ctx.binop(BinOp::VecCross, Type::Vec3, da, rhs);
            let t2 = ctx.binop(BinOp::VecCross, Type::Vec3, lhs, db);
            ctx.binop(BinOp::VecAdd, Type::Vec3, Operand::copy_local(t1), Operand::copy_local(t2))
        }
        BinOp::MatVecMul => {
            let t1 = ctx.binop(BinOp::MatVecMul, Type::Vec4, da, rhs);
            let t2 = ctx.binop(BinOp::MatVecMul, Type::Vec4, lhs, db);
            ctx.binop(BinOp::VecAdd, Type::Vec4, Operand::copy_local(t1), Operand::copy_local(t2))
        }
        BinOp::MatMul => {
            let t1 = ctx.binop(BinOp::MatMul, Type::Mat4, da, rhs);
            let t2 = ctx.binop(BinOp::MatMul, Type::Mat4, lhs, db);
            let t1l = t1;
            let t2l = t2;
            let mut ops = Vec::with_capacity(16);
            for i in 0..16u32 {
                let idx = ctx.assign_new("__ad_mi", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(i))));
                let s = ctx.binop(
                    BinOp::FAdd,
                    Type::F32,
                    Operand::Copy(Place::local(t1l).index(idx)),
                    Operand::Copy(Place::local(t2l).index(idx)),
                );
                ops.push(Operand::copy_local(s));
            }
            ctx.assign_new("__ad_mm", Type::Mat4, Rvalue::Aggregate { kind: AggregateKind::Mat4, operands: ops })
        }
        _ => return None,
    };
    Some(Operand::copy_local(res))
}

// Only a completed read of the same element in this block proves its
// index safe. Stop at any move, indirect write or change of either local.
// A second checked load can then stay on the nonzero tangent branch.
fn checked_result_field(ctx: &EmitCtx<'_>, value: &Operand) -> bool {
    let Operand::Copy(p) = value else { return false };
    let ty = &ctx.func.locals[p.local.index()].ty;
    let [Projection::Index(index), Projection::Field(_)] = p.projections.as_slice() else {
        return matches!(p.projections.as_slice(), [Projection::Field(_)])
            && matches!(ty, Type::Struct(_));
    };
    if !matches!(ty, Type::Array(elem, _) if matches!(elem.as_ref(), Type::Struct(_))) {
        return false;
    }
    let pure = |op: &Operand| matches!(op, Operand::Copy(_) | Operand::Const(_));
    for stmt in ctx.func.blocks[ctx.cur_bb.index()].stmts.iter().rev() {
        let Statement::Assign { place, rvalue, .. } = stmt else { return false };
        if !place.is_plain_local() || place.local == *index || place.local == p.local {
            return false;
        }
        match rvalue {
            Rvalue::BinaryOp { lhs, rhs, .. } if pure(lhs) && pure(rhs) => {
                if lhs == value || rhs == value {
                    return true;
                }
            }
            Rvalue::Use(op) | Rvalue::UnaryOp { operand: op, .. } if pure(op) => {
                if op == value {
                    return true;
                }
            }
            _ => return false,
        }
    }
    false
}

fn sqrt_derivative(ctx: &mut EmitCtx<'_>, ty: &Type, seed: Operand, result: Operand) -> LocalId {
    let d = ctx.ensure_local(seed, ty);
    let y = if checked_result_field(ctx, &result) {
        result
    } else {
        Operand::copy_local(ctx.ensure_local(result, ty))
    };
    let zero = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(d), fzero(ty));
    let dst = ctx.func.add_local("__ad_sel", ty.clone(), true, ctx.span);
    ctx.branch_if(
        Operand::copy_local(zero),
        |c| c.assign(Place::local(dst), Rvalue::Use(fzero(ty))),
        |c| {
            let two_y = c.binop(BinOp::FMul, ty.clone(), fconst(ty, 2.0), y);
            c.assign(Place::local(dst), Rvalue::BinaryOp {
                op: BinOp::FDiv,
                lhs: Operand::copy_local(d),
                rhs: Operand::copy_local(two_y),
            });
        },
    );
    dst
}

/// Emits the forward-mode tangent for `UnOp(x) = primal_out`.
pub fn emit_forward_unop(
    ctx: &mut EmitCtx<'_>,
    op: UnOp,
    out_ty: &Type,
    in_ty: &Type,
    x: Operand,
    dx: Option<Operand>,
    primal_out: Operand,
) -> Option<Operand> {
    let d = dx?;
    let res = match op {
        UnOp::FNeg => ctx.unop(UnOp::FNeg, out_ty.clone(), d),
        UnOp::VecNeg => ctx.unop(UnOp::VecNeg, out_ty.clone(), d),
        UnOp::FExp => ctx.binop(BinOp::FMul, out_ty.clone(), primal_out, d),
        UnOp::FLog => ctx.binop(BinOp::FDiv, out_ty.clone(), d, x),
        UnOp::FLog2 => {
            let log2e = match out_ty {
                Type::F32 => Operand::Const(ConstValue::F32(std::f32::consts::LOG2_E)),
                _ => Operand::Const(ConstValue::F64(std::f64::consts::LOG2_E)),
            };
            let inv = ctx.binop(BinOp::FDiv, out_ty.clone(), d, x);
            ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(inv), log2e)
        }
        UnOp::FSin => {
            let c = ctx.unop(UnOp::FCos, out_ty.clone(), x);
            ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(c), d)
        }
        UnOp::FCos => {
            let s = ctx.unop(UnOp::FSin, out_ty.clone(), x);
            let ns = ctx.unop(UnOp::FNeg, out_ty.clone(), Operand::copy_local(s));
            ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(ns), d)
        }
        UnOp::FTan => {
            let yl = ctx.ensure_local(primal_out, out_ty);
            let y2 = ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(yl), Operand::copy_local(yl));
            let sec2 = ctx.binop(BinOp::FAdd, out_ty.clone(), fconst(out_ty, 1.0), Operand::copy_local(y2));
            ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(sec2), d)
        }
        UnOp::FSqrt => sqrt_derivative(ctx, out_ty, d, primal_out),
        UnOp::FAbs => {
            let xl = ctx.ensure_local(x, out_ty);
            let dl = ctx.ensure_local(d, out_ty);
            let gt = ctx.binop(BinOp::Gt, Type::Bool, Operand::copy_local(xl), fzero(out_ty));
            ctx.select_val(
                Operand::copy_local(gt),
                out_ty.clone(),
                |_| Operand::copy_local(dl),
                |c| {
                    let lt = c.binop(BinOp::Lt, Type::Bool, Operand::copy_local(xl), fzero(out_ty));
                    let r = c.select_val(
                        Operand::copy_local(lt),
                        out_ty.clone(),
                        |c2| Operand::copy_local(c2.unop(UnOp::FNeg, out_ty.clone(), Operand::copy_local(dl))),
                        |c2| {
                            let eq0 = c2.binop(BinOp::Eq, Type::Bool, Operand::copy_local(xl), fzero(out_ty));
                            let r2 = c2.select_val(
                                Operand::copy_local(eq0),
                                out_ty.clone(),
                                |_| fzero(out_ty),
                                |_| Operand::copy_local(xl),
                            );
                            Operand::copy_local(r2)
                        },
                    );
                    Operand::copy_local(r)
                },
            )
        }
        UnOp::FFloor | UnOp::FCeil | UnOp::FRound => {
            let xl = ctx.ensure_local(x, out_ty);
            let is_ok = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(xl), Operand::copy_local(xl));
            ctx.select_val(Operand::copy_local(is_ok), out_ty.clone(), |_| fzero(out_ty), |_| Operand::copy_local(xl))
        }
        UnOp::VecLen => {
            let xl = ctx.ensure_local(x, in_ty);
            let dl = ctx.ensure_local(d, in_ty);
            let ll = ctx.ensure_local(primal_out, &Type::F32);
            let is_z = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(ll), Operand::Const(ConstValue::F32(0.0)));
            ctx.select_val(
                Operand::copy_local(is_z),
                Type::F32,
                |_| Operand::Const(ConstValue::F32(0.0)),
                |c| {
                    let dp = c.binop(BinOp::VecDot, Type::F32, Operand::copy_local(xl), Operand::copy_local(dl));
                    Operand::copy_local(c.binop(BinOp::FDiv, Type::F32, Operand::copy_local(dp), Operand::copy_local(ll)))
                },
            )
        }
        UnOp::VecNormalize => {
            let xl = ctx.ensure_local(x, out_ty);
            let dl = ctx.ensure_local(d, out_ty);
            let ul = ctx.ensure_local(primal_out, out_ty);
            let l = ctx.unop(UnOp::VecLen, Type::F32, Operand::copy_local(xl));
            let is_z = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(l), Operand::Const(ConstValue::F32(0.0)));
            ctx.select_val(
                Operand::copy_local(is_z),
                out_ty.clone(),
                |_| fzero(out_ty),
                |c| {
                    let dot = c.binop(BinOp::VecDot, Type::F32, Operand::copy_local(ul), Operand::copy_local(dl));
                    let proj = c.binop(BinOp::VecScale, out_ty.clone(), Operand::copy_local(ul), Operand::copy_local(dot));
                    let num = c.binop(BinOp::VecSub, out_ty.clone(), Operand::copy_local(dl), Operand::copy_local(proj));
                    let inv = c.binop(BinOp::FDiv, Type::F32, Operand::Const(ConstValue::F32(1.0)), Operand::copy_local(l));
                    Operand::copy_local(c.binop(BinOp::VecScale, out_ty.clone(), Operand::copy_local(num), Operand::copy_local(inv)))
                },
            )
        }
        _ => return None,
    };
    Some(Operand::copy_local(res))
}

/// Emits the forward-mode tangent for a math intrinsic (`FAsin`/`FAcos`).
pub fn emit_forward_intrinsic(
    ctx: &mut EmitCtx<'_>,
    intr: &MirIntrinsic,
    ty: &Type,
    x: Operand,
    dx: Operand,
) -> Option<Operand> {
    let sign_neg = match intr {
        MirIntrinsic::FAsinF32 | MirIntrinsic::FAsinF64 => false,
        MirIntrinsic::FAcosF32 | MirIntrinsic::FAcosF64 => true,
        _ => return None,
    };
    let xl = ctx.ensure_local(x, ty);
    let x2 = ctx.binop(BinOp::FMul, ty.clone(), Operand::copy_local(xl), Operand::copy_local(xl));
    let one_minus = ctx.binop(BinOp::FSub, ty.clone(), fconst(ty, 1.0), Operand::copy_local(x2));
    let root = ctx.unop(UnOp::FSqrt, ty.clone(), Operand::copy_local(one_minus));
    let num = if sign_neg {
        Operand::copy_local(ctx.unop(UnOp::FNeg, ty.clone(), dx))
    } else {
        dx
    };
    Some(Operand::copy_local(ctx.binop(BinOp::FDiv, ty.clone(), num, Operand::copy_local(root))))
}

/// Emits forward-mode tangent for float-to-float casts.
pub fn emit_forward_cast(
    ctx: &mut EmitCtx<'_>,
    kind: CastKind,
    dx: Option<Operand>,
) -> Option<Operand> {
    let d = dx?;
    match kind {
        CastKind::F32ToF64 => Some(Operand::copy_local(ctx.cast(CastKind::F32ToF64, Type::F64, d))),
        CastKind::F64ToF32 => Some(Operand::copy_local(ctx.cast(CastKind::F64ToF32, Type::F32, d))),
        _ => None,
    }
}

/// Computes reverse-mode cotangent contributions `(d_lhs, d_rhs)` for `BinOp(lhs, rhs) = primal_out`
/// given output cotangent `g`. Only computes partials for active operands.
#[allow(clippy::too_many_arguments)]
pub fn emit_reverse_binop(
    ctx: &mut EmitCtx<'_>,
    op: BinOp,
    out_ty: &Type,
    lhs_ty: &Type,
    rhs_ty: &Type,
    lhs: Operand,
    rhs: Operand,
    primal_out: Operand,
    g: Operand,
    want_lhs: bool,
    want_rhs: bool,
) -> (Option<Operand>, Option<Operand>) {
    let gl = ctx.ensure_local(g, out_ty);
    match op {
        BinOp::FAdd => (
            want_lhs.then(|| Operand::copy_local(gl)),
            want_rhs.then(|| Operand::copy_local(gl)),
        ),
        BinOp::FSub => (
            want_lhs.then(|| Operand::copy_local(gl)),
            want_rhs.then(|| Operand::copy_local(ctx.unop(UnOp::FNeg, out_ty.clone(), Operand::copy_local(gl)))),
        ),
        BinOp::FMul => (
            want_lhs.then(|| Operand::copy_local(ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(gl), rhs))),
            want_rhs.then(|| Operand::copy_local(ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(gl), lhs))),
        ),
        BinOp::FDiv => {
            let t = ctx.binop(BinOp::FDiv, out_ty.clone(), Operand::copy_local(gl), rhs);
            let da = want_lhs.then(|| Operand::copy_local(t));
            let db = want_rhs.then(|| {
                let p = ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(t), primal_out);
                Operand::copy_local(ctx.unop(UnOp::FNeg, out_ty.clone(), Operand::copy_local(p)))
            });
            (da, db)
        }
        BinOp::FRem => {
            let da = want_lhs.then(|| Operand::copy_local(gl));
            let db = want_rhs.then(|| {
                let q = ctx.binop(BinOp::FDiv, out_ty.clone(), lhs, rhs);
                let tq = emit_trunc(ctx, Operand::copy_local(q), out_ty);
                let ntq = ctx.unop(UnOp::FNeg, out_ty.clone(), Operand::copy_local(tq));
                Operand::copy_local(ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(gl), Operand::copy_local(ntq)))
            });
            (da, db)
        }
        BinOp::FMin | BinOp::FMax => {
            let selector = match (want_lhs, want_rhs) {
                (true, false) if ordered_nonzero_literal(&rhs) => {
                    Some(if op == BinOp::FMax { BinOp::Ge } else { BinOp::Le })
                }
                (false, true) if ordered_nonzero_literal(&lhs) => {
                    Some(if op == BinOp::FMax { BinOp::Lt } else { BinOp::Gt })
                }
                _ => None,
            };
            if let Some(compare) = selector {
                let selected = ctx.binop(compare, Type::Bool, lhs, rhs);
                let partial = ctx.select_val(
                    Operand::copy_local(selected),
                    out_ty.clone(),
                    |_| Operand::copy_local(gl),
                    |_| fzero(out_ty),
                );
                return (
                    want_lhs.then(|| Operand::copy_local(partial)),
                    want_rhs.then(|| Operand::copy_local(partial)),
                );
            }
            let (pick_b, both_nan) = extrema_selector(ctx, lhs, rhs, out_ty, op == BinOp::FMax);
            let da = want_lhs.then(|| {
                let r = ctx.select_val(
                    Operand::copy_local(both_nan),
                    out_ty.clone(),
                    |_| fqnan(out_ty),
                    |c| {
                        let r2 = c.select_val(
                            Operand::copy_local(pick_b),
                            out_ty.clone(),
                            |_| fzero(out_ty),
                            |_| Operand::copy_local(gl),
                        );
                        Operand::copy_local(r2)
                    },
                );
                Operand::copy_local(r)
            });
            let db = want_rhs.then(|| {
                let r = ctx.select_val(
                    Operand::copy_local(both_nan),
                    out_ty.clone(),
                    |_| fqnan(out_ty),
                    |c| {
                        let r2 = c.select_val(
                            Operand::copy_local(pick_b),
                            out_ty.clone(),
                            |_| Operand::copy_local(gl),
                            |_| fzero(out_ty),
                        );
                        Operand::copy_local(r2)
                    },
                );
                Operand::copy_local(r)
            });
            (da, db)
        }
        BinOp::FPow => {
            let xl = ctx.ensure_local(lhs, out_ty);
            let pl = ctx.ensure_local(rhs, out_ty);
            let yl = ctx.ensure_local(primal_out, out_ty);
            let da = want_lhs.then(|| {
                let g_nz = ctx.binop(BinOp::Ne, Type::Bool, Operand::copy_local(gl), fzero(out_ty));
                let r = ctx.select_val(
                    Operand::copy_local(g_nz),
                    out_ty.clone(),
                    |c| {
                        let px = emit_pow_dx(c, Operand::copy_local(xl), Operand::copy_local(pl), Operand::copy_local(yl), out_ty);
                        Operand::copy_local(c.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(gl), Operand::copy_local(px)))
                    },
                    |_| fzero(out_ty),
                );
                Operand::copy_local(r)
            });
            let db = want_rhs.then(|| {
                let g_nz = ctx.binop(BinOp::Ne, Type::Bool, Operand::copy_local(gl), fzero(out_ty));
                let r = ctx.select_val(
                    Operand::copy_local(g_nz),
                    out_ty.clone(),
                    |c| {
                        let pp = emit_pow_dp(c, Operand::copy_local(xl), Operand::copy_local(pl), Operand::copy_local(yl), out_ty);
                        Operand::copy_local(c.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(gl), Operand::copy_local(pp)))
                    },
                    |_| fzero(out_ty),
                );
                Operand::copy_local(r)
            });
            (da, db)
        }
        BinOp::FAtan2 => {
            let (py, px) = emit_atan2_partials(ctx, lhs, rhs, out_ty);
            let da = want_lhs.then(|| Operand::copy_local(ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(gl), Operand::copy_local(py))));
            let db = want_rhs.then(|| Operand::copy_local(ctx.binop(BinOp::FMul, out_ty.clone(), Operand::copy_local(gl), Operand::copy_local(px))));
            (da, db)
        }
        BinOp::VecAdd => (
            want_lhs.then(|| Operand::copy_local(gl)),
            want_rhs.then(|| Operand::copy_local(gl)),
        ),
        BinOp::VecSub => (
            want_lhs.then(|| Operand::copy_local(gl)),
            want_rhs.then(|| Operand::copy_local(ctx.unop(UnOp::VecNeg, out_ty.clone(), Operand::copy_local(gl)))),
        ),
        BinOp::VecMul => (
            want_lhs.then(|| Operand::copy_local(ctx.binop(BinOp::VecMul, out_ty.clone(), Operand::copy_local(gl), rhs))),
            want_rhs.then(|| Operand::copy_local(ctx.binop(BinOp::VecMul, out_ty.clone(), Operand::copy_local(gl), lhs))),
        ),
        BinOp::VecDiv => {
            let t = ctx.binop(BinOp::VecDiv, out_ty.clone(), Operand::copy_local(gl), rhs);
            let da = want_lhs.then(|| Operand::copy_local(t));
            let db = want_rhs.then(|| {
                let p = ctx.binop(BinOp::VecMul, out_ty.clone(), Operand::copy_local(t), primal_out);
                Operand::copy_local(ctx.unop(UnOp::VecNeg, out_ty.clone(), Operand::copy_local(p)))
            });
            (da, db)
        }
        BinOp::VecScale => (
            want_lhs.then(|| Operand::copy_local(ctx.binop(BinOp::VecScale, lhs_ty.clone(), Operand::copy_local(gl), rhs))),
            want_rhs.then(|| Operand::copy_local(ctx.binop(BinOp::VecDot, Type::F32, Operand::copy_local(gl), lhs))),
        ),
        BinOp::VecDot => (
            want_lhs.then(|| Operand::copy_local(ctx.binop(BinOp::VecScale, lhs_ty.clone(), rhs, Operand::copy_local(gl)))),
            want_rhs.then(|| Operand::copy_local(ctx.binop(BinOp::VecScale, rhs_ty.clone(), lhs, Operand::copy_local(gl)))),
        ),
        BinOp::VecCross => (
            want_lhs.then(|| Operand::copy_local(ctx.binop(BinOp::VecCross, Type::Vec3, rhs, Operand::copy_local(gl)))),
            want_rhs.then(|| Operand::copy_local(ctx.binop(BinOp::VecCross, Type::Vec3, Operand::copy_local(gl), lhs))),
        ),
        BinOp::MatVecMul => {
            let da = want_lhs.then(|| {
                let vl = ctx.ensure_local(rhs, rhs_ty);
                Operand::copy_local(emit_outer_mat4(ctx, gl, vl))
            });
            let db = want_rhs.then(|| {
                let ml = ctx.ensure_local(lhs, lhs_ty);
                let mt = emit_mat_transpose(ctx, ml);
                Operand::copy_local(ctx.binop(BinOp::MatVecMul, Type::Vec4, Operand::copy_local(mt), Operand::copy_local(gl)))
            });
            (da, db)
        }
        BinOp::MatMul => {
            let da = want_lhs.then(|| {
                let bl = ctx.ensure_local(rhs, rhs_ty);
                let bt = emit_mat_transpose(ctx, bl);
                Operand::copy_local(ctx.binop(BinOp::MatMul, Type::Mat4, Operand::copy_local(gl), Operand::copy_local(bt)))
            });
            let db = want_rhs.then(|| {
                let al = ctx.ensure_local(lhs, lhs_ty);
                let at = emit_mat_transpose(ctx, al);
                Operand::copy_local(ctx.binop(BinOp::MatMul, Type::Mat4, Operand::copy_local(at), Operand::copy_local(gl)))
            });
            (da, db)
        }
        _ => (None, None),
    }
}

/// Computes reverse-mode cotangent contribution for `UnOp(x) = primal_out` given `g`.
pub fn emit_reverse_unop(
    ctx: &mut EmitCtx<'_>,
    op: UnOp,
    out_ty: &Type,
    in_ty: &Type,
    x: Operand,
    primal_out: Operand,
    g: Operand,
) -> Option<Operand> {
    // Reuse forward formulas for all self-adjoint unary ops!
    let res = match op {
        UnOp::FNeg | UnOp::VecNeg | UnOp::FExp | UnOp::FLog | UnOp::FLog2 | UnOp::FSin | UnOp::FCos | UnOp::FTan | UnOp::FSqrt | UnOp::FAbs | UnOp::FFloor | UnOp::FCeil | UnOp::FRound | UnOp::VecNormalize => {
            return emit_forward_unop(ctx, op, out_ty, in_ty, x, Some(g), primal_out);
        }
        UnOp::VecLen => {
            let xl = ctx.ensure_local(x, in_ty);
            let gl = ctx.ensure_local(g, &Type::F32);
            let ll = ctx.ensure_local(primal_out, &Type::F32);
            let is_z = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(ll), Operand::Const(ConstValue::F32(0.0)));
            ctx.select_val(
                Operand::copy_local(is_z),
                in_ty.clone(),
                |_| fzero(in_ty),
                |c| {
                    let s = c.binop(BinOp::FDiv, Type::F32, Operand::copy_local(gl), Operand::copy_local(ll));
                    Operand::copy_local(c.binop(BinOp::VecScale, in_ty.clone(), Operand::copy_local(xl), Operand::copy_local(s)))
                },
            )
        }
        _ => return None,
    };
    Some(Operand::copy_local(res))
}

/// Computes reverse-mode cotangent for a math intrinsic (`FAsin`/`FAcos`).
pub fn emit_reverse_intrinsic(
    ctx: &mut EmitCtx<'_>,
    intr: &MirIntrinsic,
    ty: &Type,
    x: Operand,
    g: Operand,
) -> Option<Operand> {
    emit_forward_intrinsic(ctx, intr, ty, x, g)
}

/// Computes reverse-mode cotangent for float-to-float casts.
pub fn emit_reverse_cast(ctx: &mut EmitCtx<'_>, kind: CastKind, g: Operand) -> Option<Operand> {
    match kind {
        CastKind::F32ToF64 => Some(Operand::copy_local(ctx.cast(CastKind::F64ToF32, Type::F32, g))),
        CastKind::F64ToF32 => Some(Operand::copy_local(ctx.cast(CastKind::F32ToF64, Type::F64, g))),
        _ => None,
    }
}

/// Extracts element `idx` from a vector/matrix type into a scalar `f32` operand.
pub fn emit_vec_update(
    ctx: &mut EmitCtx<'_>,
    vec_ty: &Type,
    base: LocalId,
    idx: u32,
    new_elem: Operand,
) -> LocalId {
    let n = vec_len_of(vec_ty);
    let mut ops = Vec::with_capacity(n);
    let is_mat = matches!(vec_ty, Type::Mat4);
    for i in 0..n as u32 {
        if i == idx {
            ops.push(new_elem.clone());
        } else if is_mat {
            let il = ctx.assign_new("__ad_mi", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(i))));
            ops.push(Operand::Copy(Place::local(base).index(il)));
        } else {
            ops.push(Operand::Copy(Place::local(base).field(i)));
        }
    }
    ctx.assign_new("__ad_vu", vec_ty.clone(), Rvalue::Aggregate { kind: vec_agg_kind(vec_ty), operands: ops })
}
