//! Typed lanes for math intrinsics, constructors and swizzles.
use super::*;

pub(super) fn lane(base: Place, ty: &Type, i: u32, bc: &mut BodyCtx, span: MirSpan) -> Place {
    if matches!(ty, Type::Array(..)) {
        let index = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(index),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i))),
            span,
        });
        base.index(index)
    } else {
        base.field(i)
    }
}

pub(super) fn shape(ty: &Type, width: usize) -> (AggregateKind, Type) {
    if let Type::Array(elem, _) = ty {
        (
            AggregateKind::Array(*elem.clone()),
            Type::Array(elem.clone(), width as u32),
        )
    } else {
        vector_shape(width)
    }
}

fn width(ty: &Type) -> Option<u32> {
    match ty {
        Type::Vec2 => Some(2),
        Type::Vec3 => Some(3),
        Type::Vec4 => Some(4),
        Type::Array(_, n) => Some(*n),
        _ => None,
    }
}

impl MirLowerCtx<'_> {
    // Evaluate each expression exactly once, before reading the next argument.
    fn components(&mut self, bc: &mut BodyCtx, arg: &HirExpr, span: MirSpan) -> Vec<Operand> {
        let value = self.lower_expr(bc, arg);
        let ty = self.operand_ty(&bc.func, &value);
        let tmp = bc.new_temp(ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(value),
            span,
        });
        match width(&ty) {
            None => vec![Operand::copy_local(tmp)],
            Some(n) => (0..n)
                .map(|i| Operand::Copy(lane(Place::local(tmp), &ty, i, bc, span)))
                .collect(),
        }
    }

    pub(super) fn construct_vector(
        &mut self,
        bc: &mut BodyCtx,
        ty: Type,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let n = width(&ty).expect("checked vector width") as usize;
        let (kind, ty) = shape(&ty, n);
        let mut operands: Vec<_> = args
            .iter()
            .flat_map(|a| self.components(bc, &a.value, span))
            .collect();
        if operands.len() == 1 {
            operands.resize(n, operands[0].clone());
        }
        bc.value(ty, Rvalue::Aggregate { kind, operands }, span)
    }

    pub(super) fn lower_math(
        &mut self,
        bc: &mut BodyCtx,
        sym: BuiltinSym,
        first: &HirExpr,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let values: Vec<_> = std::iter::once(first)
            .chain(args.iter().map(|a| &a.value))
            .map(|expr| self.components(bc, expr, span))
            .collect();
        let source = self.check.expr_types.get(&first.id);
        let elem = self.operand_ty(&bc.func, &values[0][0]);
        let n = values[0].len();
        let mut operands = Vec::with_capacity(n);
        for i in 0..n {
            let args: Vec<_> = values
                .iter()
                .map(|v| v[if v.len() == 1 { 0 } else { i }].clone())
                .collect();
            let val = if matches!(sym, BuiltinSym::FnAsin | BuiltinSym::FnAcos) && elem.is_float() {
                self.emit_asin_acos(bc, sym, &elem, args[0].clone(), span)
            } else {
                scalar_math(bc, sym, elem.clone(), source, &args, span)
            };
            operands.push(val);
        }
        if n == 1 {
            return operands.pop().expect("scalar result");
        }
        let (kind, ty) = if elem.is_int() {
            (
                AggregateKind::Array(elem.clone()),
                Type::Array(Box::new(elem), n as u32),
            )
        } else {
            vector_shape(n)
        };
        bc.value(ty, Rvalue::Aggregate { kind, operands }, span)
    }
}

pub(super) fn scalar_math_pub(
    bc: &mut BodyCtx,
    sym: BuiltinSym,
    ty: Type,
    args: &[Operand],
    span: MirSpan,
) -> Operand {
    scalar_math(bc, sym, ty, None, args, span)
}

fn scalar_math(
    bc: &mut BodyCtx,
    sym: BuiltinSym,
    ty: Type,
    source: Option<&Ty>,
    args: &[Operand],
    span: MirSpan,
) -> Operand {
    use BuiltinSym::{
        FnAcos, FnAsin, FnAtan2, FnClamp, FnExp2, FnLerp, FnMax, FnMin, FnPow, FnSign,
        FnSmoothstep, FnStep,
    };
    let x = args[0].clone();
    if sym == BuiltinSym::FnAtan {
        return bc.value(ty.clone(), Rvalue::BinaryOp {
            op: BinOp::FAtan2, lhs: x, rhs: float_const(&ty, 1.0),
        }, span);
    }
    if sym == BuiltinSym::FnHypot {
        let y = args[1].clone();
        let ax = bc.value(ty.clone(), Rvalue::UnaryOp { op: UnOp::FAbs, operand: x }, span);
        let ay = bc.value(ty.clone(), Rvalue::UnaryOp { op: UnOp::FAbs, operand: y }, span);
        let inf = float_const(&ty, f64::INFINITY);
        let ax_inf = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: ax.clone(), rhs: inf.clone() }, span);
        let ay_inf = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: ay.clone(), rhs: inf.clone() }, span);
        let any_inf = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Or, lhs: ax_inf, rhs: ay_inf }, span);
        return bc.select_operand(ty.clone(), any_inf, span, |_| inf, |bc| {
            let ax_nan = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Ne, lhs: ax.clone(), rhs: ax.clone() }, span);
            let ay_nan = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Ne, lhs: ay.clone(), rhs: ay.clone() }, span);
            let any_nan = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Or, lhs: ax_nan, rhs: ay_nan }, span);
            bc.select_operand(
                ty.clone(),
                any_nan,
                span,
                |bc| bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: ax.clone(), rhs: ay.clone() }, span),
                |bc| {
                    let hi = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::FMax, lhs: ax.clone(), rhs: ay.clone() }, span);
                    let lo = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::FMin, lhs: ax.clone(), rhs: ay.clone() }, span);
                    let zero = float_const(&ty, 0.0);
                    let is_zero = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: hi.clone(), rhs: zero.clone() }, span);
                    bc.select_operand(ty.clone(), is_zero, span, |_| zero, |bc| {
                        let r = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::FDiv, lhs: lo.clone(), rhs: hi.clone() }, span);
                        let r2 = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::FMul, lhs: r.clone(), rhs: r }, span);
                        let one_p = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: float_const(&ty, 1.0), rhs: r2 }, span);
                        let root = bc.value(ty.clone(), Rvalue::UnaryOp { op: UnOp::FSqrt, operand: one_p }, span);
                        bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::FMul, lhs: hi.clone(), rhs: root }, span)
                    })
                },
            )
        });
    }
    if sym == BuiltinSym::FnFract {
        let floor = bc.value(ty.clone(), Rvalue::UnaryOp {
            op: UnOp::FFloor, operand: x.clone(),
        }, span);
        return bc.value(ty, Rvalue::BinaryOp {
            op: BinOp::FSub, lhs: x, rhs: floor,
        }, span);
    }
    if sym == FnExp2 {
        return bc.value(ty.clone(), Rvalue::BinaryOp {
            op: BinOp::FPow, lhs: float_const(&ty, 2.0), rhs: x,
        }, span);
    }
    if sym == FnSign {
        let zero = float_const(&ty, 0.0);
        let gt = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: x.clone(), rhs: zero.clone() }, span);
        let lt = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: x, rhs: zero.clone() }, span);
        return bc.select_operand(ty.clone(), gt, span, |_| float_const(&ty, 1.0), |bc| {
            bc.select_operand(ty.clone(), lt, span, |_| float_const(&ty, -1.0), |_| zero.clone())
        });
    }
    if sym == FnAsin || sym == FnAcos {
        let sq = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::FMul, lhs: x.clone(), rhs: x.clone() }, span);
        let rem = bc.value(ty.clone(), Rvalue::BinaryOp { op: BinOp::FSub, lhs: float_const(&ty, 1.0), rhs: sq }, span);
        let root = bc.value(ty.clone(), Rvalue::UnaryOp { op: UnOp::FSqrt, operand: rem }, span);
        let (lhs, rhs) = if sym == FnAsin { (x, root) } else { (root, x) };
        return bc.value(ty, Rvalue::BinaryOp { op: BinOp::FAtan2, lhs, rhs }, span);
    }
    if let Some(op) = unary_float_op(sym) {
        if op == UnOp::FAbs && ty.is_int() {
            return emit_int_abs(bc, ty, source, x, span);
        }
        return bc.value(ty, Rvalue::UnaryOp { op, operand: x }, span);
    }
    let y = args[1].clone();
    let mut binary = |op, lhs, rhs| bc.value(ty.clone(), Rvalue::BinaryOp { op, lhs, rhs }, span);
    match sym {
        BuiltinSym::FnDivRn => binary(BinOp::FDiv, x, y),
        FnPow => binary(BinOp::FPow, x, y),
        FnAtan2 => binary(BinOp::FAtan2, x, y),
        FnMin if ty.is_float() => binary(BinOp::FMin, x, y),
        FnMax if ty.is_float() => binary(BinOp::FMax, x, y),
        FnMin | FnMax => {
            let op = if sym == FnMin { BinOp::Lt } else { BinOp::Gt };
            let cond = bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op,
                    lhs: x.clone(),
                    rhs: y.clone(),
                },
                span,
            );
            bc.select_operand(ty, cond, span, |_| x, |_| y)
        }
        FnLerp => {
            let delta = binary(BinOp::FSub, y, x.clone());
            let weighted = binary(BinOp::FMul, delta, args[2].clone());
            binary(BinOp::FAdd, x, weighted)
        }
        FnClamp => emit_clamp(bc, ty, x, y, args[2].clone(), span),
        FnSmoothstep => emit_smoothstep(bc, ty, x, y, args[2].clone(), span),
        FnStep => emit_step(bc, ty, x, y, span),
        _ => unreachable!("component-wise math builtin"),
    }
}

pub(super) fn splat(bc: &mut BodyCtx, scalar: Operand, ty: &Type, span: MirSpan) -> Operand {
    let n = width(ty).expect("checked vector width") as usize;
    let (kind, ty) = vector_shape(n);
    bc.value(ty, Rvalue::Aggregate { kind, operands: vec![scalar; n] }, span)
}

// Integer vectors are fixed arrays in MIR. Snapshot the operand once and
// use the scalar operation in lane order, retaining its overflow checks.
pub(super) fn unary(
    bc: &mut BodyCtx,
    elem: Type,
    n: u32,
    op: UnOp,
    value: Operand,
    span: MirSpan,
) -> Operand {
    let ty = Type::Array(Box::new(elem.clone()), n);
    let tmp = bc.new_temp(ty.clone(), span);
    bc.emit(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::Use(value),
        span,
    });
    let operands = (0..n)
        .map(|i| {
            let input = Operand::Copy(lane(Place::local(tmp), &ty, i, bc, span));
            scalar_unary(bc, elem.clone(), op, input, span)
        })
        .collect();
    bc.value(
        ty,
        Rvalue::Aggregate {
            kind: AggregateKind::Array(elem),
            operands,
        },
        span,
    )
}

pub(super) fn binary(
    bc: &mut BodyCtx,
    elem: Type,
    n: u32,
    op: BinOp,
    left: (Operand, Type),
    right: (Operand, Type),
    span: MirSpan,
) -> Operand {
    let mut snapshot = |(value, ty): (Operand, Type)| {
        let tmp = bc.new_temp(ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(value),
            span,
        });
        (tmp, ty)
    };
    let a = snapshot(left);
    let b = snapshot(right);
    let mut operands = Vec::with_capacity(n as usize);
    for i in 0..n {
        let mut read = |(tmp, ty): &(LocalId, Type)| {
            if ty.is_int() {
                Operand::copy_local(*tmp)
            } else {
                Operand::Copy(lane(Place::local(*tmp), ty, i, bc, span))
            }
        };
        let lhs = read(&a);
        let rhs = read(&b);
        operands.push(bc.value(elem.clone(), Rvalue::BinaryOp { op, lhs, rhs }, span));
    }
    bc.value(
        Type::Array(Box::new(elem.clone()), n),
        Rvalue::Aggregate {
            kind: AggregateKind::Array(elem),
            operands,
        },
        span,
    )
}

impl MirLowerCtx<'_> {
    pub(super) fn assign_swizzle(
        &self,
        bc: &mut BodyCtx,
        dst: Place,
        field: &str,
        op: AssignOp,
        rhs: Operand,
        span: MirSpan,
    ) {
        // Snapshot the whole RHS before writing any lane, including for v.yx = v.
        let ty = self.place_ty(&bc.func, &dst);
        let rhs_ty = self.operand_ty(&bc.func, &rhs);
        let tmp = bc.new_temp(rhs_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(rhs),
            span,
        });
        let mut writes = Vec::with_capacity(field.len());
        for (i, component) in field.chars().enumerate() {
            let place = lane(dst.clone(), &ty, swizzle_lane(component), bc, span);
            let mut value = if width(&rhs_ty).is_some() {
                Operand::Copy(lane(Place::local(tmp), &rhs_ty, i as u32, bc, span))
            } else {
                Operand::copy_local(tmp)
            };
            if op != AssignOp::Assign {
                let elem = self.place_ty(&bc.func, &place);
                let op = assign_op_to_binop(op, &elem, &elem);
                value = bc.value(
                    elem,
                    Rvalue::BinaryOp {
                        op,
                        lhs: Operand::Copy(place.clone()),
                        rhs: value,
                    },
                    span,
                );
            }
            writes.push(Statement::Assign {
                place,
                rvalue: Rvalue::Use(value),
                span,
            });
        }
        for write in writes {
            bc.emit(write);
        }
    }
}
