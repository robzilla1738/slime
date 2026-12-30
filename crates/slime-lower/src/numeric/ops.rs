use super::*;

pub(crate) fn emit_cast(bc: &mut BodyCtx, kind: CastKind, operand: Operand, out_ty: Type, span: MirSpan) -> Operand {
    let tmp = bc.new_temp(out_ty, span);
    bc.emit(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::Cast { kind, operand },
        span,
    });
    Operand::Copy(Place::local(tmp))
}

pub(crate) fn unary_float_op(sym: BuiltinSym) -> Option<UnOp> {
    Some(match sym {
        BuiltinSym::FnSqrt => UnOp::FSqrt,
        BuiltinSym::FnAbs => UnOp::FAbs,
        BuiltinSym::FnFloor => UnOp::FFloor,
        BuiltinSym::FnCeil => UnOp::FCeil,
        BuiltinSym::FnRound => UnOp::FRound,
        BuiltinSym::FnExp => UnOp::FExp,
        BuiltinSym::FnLog => UnOp::FLog,
        BuiltinSym::FnLog2 => UnOp::FLog2,
        BuiltinSym::FnTan => UnOp::FTan,
        BuiltinSym::FnCos => UnOp::FCos,
        BuiltinSym::FnSin => UnOp::FSin,
        _ => return None,
    })
}

pub(crate) fn float_const(ty: &Type, n: f64) -> Operand {
    Operand::Const(if *ty == Type::F64 { ConstValue::F64(n) } else { ConstValue::F32(n as f32) })
}

pub(crate) fn emit_step(bc: &mut BodyCtx, ty: Type, edge: Operand, x: Operand, span: MirSpan) -> Operand {
    let test = Rvalue::BinaryOp { op: BinOp::Ge, lhs: x, rhs: edge };
    let cond = bc.value(Type::Bool, test, span);
    bc.select_operand(ty.clone(), cond, span, |_| float_const(&ty, 1.0), |_| float_const(&ty, 0.0))
}

pub(crate) fn emit_smoothstep(
    bc: &mut BodyCtx, ty: Type, low: Operand, high: Operand, x: Operand, span: MirSpan,
) -> Operand {
    let test = Rvalue::BinaryOp { op: BinOp::Eq, lhs: low.clone(), rhs: high.clone() };
    let equal = bc.value(Type::Bool, test, span);
    bc.select_operand(ty.clone(), equal, span,
        |bc| emit_step(bc, ty.clone(), high.clone(), x.clone(), span),
        |bc| {
            let bin = |bc: &mut BodyCtx, op, lhs, rhs| {
                bc.value(ty.clone(), Rvalue::BinaryOp { op, lhs, rhs }, span)
            };
            let width = bin(bc, BinOp::FSub, high.clone(), low.clone());
            let delta = bin(bc, BinOp::FSub, x.clone(), low.clone());
            let ratio = bin(bc, BinOp::FDiv, delta, width);
            let t = emit_clamp(bc, ty.clone(), ratio, float_const(&ty, 0.0), float_const(&ty, 1.0), span);
            let square = bin(bc, BinOp::FMul, t.clone(), t.clone());
            let twice = bin(bc, BinOp::FMul, float_const(&ty, 2.0), t);
            let slope = bin(bc, BinOp::FSub, float_const(&ty, 3.0), twice);
            bin(bc, BinOp::FMul, square, slope)
        })
}

// Narrow words use 32-bit MIR carriers. The declared width still governs
// overflow, the maximum shift count and which bits survive a left shift.
pub(crate) fn narrow_width(source: Option<&Ty>) -> Option<u32> {
    match source {
        Some(Ty::Int(IntTy::I8 | IntTy::U8)) => Some(8),
        Some(Ty::Int(IntTy::I16 | IntTy::U16)) => Some(16),
        _ => None,
    }
}

pub(crate) fn trap_on_overflow(bc: &mut BodyCtx, cond: Operand, span: MirSpan) {
    let fail = bc.func.add_block();
    let ok = bc.func.add_block();
    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
        cond, then_block: fail, else_block: ok, span,
    });
    bc.func.trap_cleanup.insert(fail, fail);
    bc.func.block_mut(fail).set_term(Terminator::Trap { code: TrapCode::IntegerOverflow, span });
    bc.cur_block = ok;
}

pub(crate) fn check_source_width(bc: &mut BodyCtx, source: Option<&Ty>, value: Operand, span: MirSpan) -> Operand {
    if narrow_width(source).is_some() {
        let narrow = wrap_to_source_width(bc, source, value.clone(), span);
        let overflow = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Ne, lhs: value.clone(), rhs: narrow,
        }, span);
        trap_on_overflow(bc, overflow, span);
    }
    value
}

pub(crate) fn emit_source_binary(
    bc: &mut BodyCtx, ty: Type, source: Option<&Ty>, op: BinOp, lhs: Operand, rhs: Operand, span: MirSpan,
) -> Operand {
    if let (Type::Array(elem, n), Some(Ty::Vec(..))) = (&ty, source) {
        return vectors::binary(bc, *elem.clone(), *n, op, (lhs, ty.clone()), (rhs, ty), span);
    }
    let Some(bits) = narrow_width(source) else {
        return bc.value(ty, Rvalue::BinaryOp { op, lhs, rhs }, span);
    };
    if matches!(op, BinOp::Shl | BinOp::Shr) {
        let invalid = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Ge, lhs: rhs.clone(), rhs: Operand::Const(ConstValue::U32(bits)),
        }, span);
        trap_on_overflow(bc, invalid, span);
    } else if op == BinOp::CheckedRem && ty.is_signed_int() {
        // MIN % -1 yields zero on the wider carrier. Checking only the
        // result would miss the overflow of the corresponding quotient.
        let min = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Eq, lhs: lhs.clone(), rhs: Operand::Const(ConstValue::I32(-(1 << (bits - 1)))),
        }, span);
        let neg_one = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Eq, lhs: rhs.clone(), rhs: Operand::Const(ConstValue::I32(-1)),
        }, span);
        let overflow = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::And, lhs: min, rhs: neg_one,
        }, span);
        trap_on_overflow(bc, overflow, span);
    }
    let result = bc.value(ty, Rvalue::BinaryOp { op, lhs, rhs }, span);
    match op {
        BinOp::CheckedAdd | BinOp::CheckedSub | BinOp::CheckedMul | BinOp::CheckedDiv =>
            check_source_width(bc, source, result, span),
        BinOp::Shl => wrap_to_source_width(bc, source, result, span),
        _ => result,
    }
}

// Mask unsigned results, and sign-extend signed results from the declared width.
pub(crate) fn wrap_to_source_width(bc: &mut BodyCtx, ty: Option<&Ty>, x: Operand, span: MirSpan) -> Operand {
    let Some(bits) = narrow_width(ty) else { return x };
    let signed = matches!(ty, Some(Ty::Int(IntTy::I8 | IntTy::I16)));
    if signed {
        let rhs = Operand::Const(ConstValue::U32(32 - bits));
        let lhs = bc.value(Type::I32, Rvalue::BinaryOp {
            op: BinOp::Shl, lhs: x, rhs: rhs.clone(),
        }, span);
        bc.value(Type::I32, Rvalue::BinaryOp { op: BinOp::Shr, lhs, rhs }, span)
    } else {
        bc.value(Type::U32, Rvalue::BinaryOp {
            op: BinOp::BitAnd, lhs: x, rhs: Operand::Const(ConstValue::U32((1 << bits) - 1)),
        }, span)
    }
}

// Return (candidate, invalid). Division must be guarded before execution:
// both division by zero and signed MIN / -1 trap, even for remainder.
pub(crate) fn emit_fallible_integer(
    bc: &mut BodyCtx, method: &str, ty: Type, source: Option<&Ty>, x: Operand, y: Operand, span: MirSpan,
) -> (Operand, Operand) {
    let binary = |bc: &mut BodyCtx, ty, op, lhs, rhs| {
        bc.value(ty, Rvalue::BinaryOp { op, lhs, rhs }, span)
    };
    let zero = default_const_for_type(&ty);
    if matches!(method, "checked_add" | "checked_sub") {
        // For addition and subtraction only, a wrapped overflow always
        // lands on the opposite side of the saturated endpoint.
        let (wrap, sat) = if method == "checked_add" {
            (BinOp::WrapAdd, BinOp::SatAdd)
        } else {
            (BinOp::WrapSub, BinOp::SatSub)
        };
        let result = binary(bc, ty.clone(), wrap, x.clone(), y.clone());
        let clamped = binary(bc, ty, sat, x, y);
        let invalid = binary(bc, Type::Bool, BinOp::Ne, result.clone(), clamped);
        return (result, invalid);
    }

    let mul = method == "checked_mul";
    let (dividend, divisor) = if mul {
        // For nonzero x, x*y fits iff dividing the wrapped product by x
        // recovers y. The division itself can overflow for -1 * MIN.
        (binary(bc, ty.clone(), BinOp::WrapMul, x.clone(), y.clone()), x)
    } else {
        (x, y.clone())
    };
    let by_zero = binary(bc, Type::Bool, BinOp::Eq, divisor.clone(), zero.clone());
    let overflow = if ty.is_signed_int() {
        // MIN % -1 must yield None even though the remainder fits. Use
        // the source minimum for division and the carrier for the product check.
        let (min, neg_one) = match (source, mul) {
            (Some(Ty::Int(IntTy::I8)), false) => (ConstValue::I32(i8::MIN.into()), ConstValue::I32(-1)),
            (Some(Ty::Int(IntTy::I16)), false) => (ConstValue::I32(i16::MIN.into()), ConstValue::I32(-1)),
            _ if ty == Type::I64 => (ConstValue::I64(i64::MIN), ConstValue::I64(-1)),
            _ => (ConstValue::I32(i32::MIN), ConstValue::I32(-1)),
        };
        let neg = binary(bc, Type::Bool, BinOp::Eq, divisor.clone(), Operand::Const(neg_one));
        bc.select_operand(Type::Bool, neg, span,
            |bc| binary(bc, Type::Bool, BinOp::Eq, dividend.clone(), Operand::Const(min)),
            |_| Operand::Const(ConstValue::Bool(false)))
    } else {
        Operand::Const(ConstValue::Bool(false))
    };
    let unsafe_division = bc.select_operand(Type::Bool, by_zero, span,
        |_| Operand::Const(ConstValue::Bool(true)), |_| overflow.clone());
    let op = if method == "checked_rem" { BinOp::CheckedRem } else { BinOp::CheckedDiv };
    if mul {
        let invalid = bc.select_operand(Type::Bool, unsafe_division, span,
            |_| overflow,
            |bc| {
                let quotient = binary(bc, ty, op, dividend.clone(), divisor);
                binary(bc, Type::Bool, BinOp::Ne, quotient, y)
            });
        (dividend, invalid)
    } else {
        let result = bc.select_operand(ty.clone(), unsafe_division.clone(), span,
            |_| zero, |bc| binary(bc, ty, op, dividend, divisor));
        (result, unsafe_division)
    }
}

pub(crate) fn scalar_unary(bc: &mut BodyCtx, ty: Type, op: UnOp, operand: Operand, span: MirSpan) -> Operand {
    if op == UnOp::CheckedNeg && ty.is_unsigned_int() {
        // CheckedNeg is signed only. Unsigned negation is checked 0 - x.
        let lhs = default_const_for_type(&ty);
        return bc.value(
            ty,
            Rvalue::BinaryOp {
                op: BinOp::CheckedSub,
                lhs,
                rhs: operand,
            },
            span,
        );
    }
    bc.value(ty, Rvalue::UnaryOp { op, operand }, span)
}

pub(crate) fn emit_int_abs(bc: &mut BodyCtx, ty: Type, source: Option<&Ty>, x: Operand, span: MirSpan) -> Operand {
    if matches!(ty, Type::U32 | Type::U64) {
        return x;
    }
    let zero = if ty == Type::I64 {
        ConstValue::I64(0)
    } else {
        ConstValue::I32(0)
    };
    let cond = bc.new_temp(Type::Bool, span);
    bc.emit(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: x.clone(), rhs: Operand::Const(zero) },
        span,
    });
    let out = bc.new_temp(ty, span);
    let neg_bb = bc.func.add_block();
    let pos_bb = bc.func.add_block();
    let join_bb = bc.func.add_block();
    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(cond)),
        then_block: neg_bb,
        else_block: pos_bb,
        span,
    });
    bc.cur_block = neg_bb;
    bc.emit(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::UnaryOp {
            op: UnOp::CheckedNeg,
            operand: x.clone(),
        },
        span,
    });
    bc.func.block_mut(neg_bb).set_term(Terminator::Goto(join_bb));
    bc.cur_block = pos_bb;
    bc.emit(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(x),
        span,
    });
    bc.func.block_mut(pos_bb).set_term(Terminator::Goto(join_bb));
    bc.cur_block = join_bb;
    check_source_width(bc, source, Operand::copy_local(out), span)
}

pub(crate) fn enum_tag_is(bc: &mut BodyCtx, value: Operand, expected: u32, span: MirSpan) -> Operand {
    let place = match value {
        Operand::Copy(place) | Operand::Move(place) => place,
        other => {
            let tmp = bc.new_temp(Type::Unit, span);
            bc.emit(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::Use(other),
                span,
            });
            Place::local(tmp)
        }
    };
    let lhs = bc.value(Type::U32, Rvalue::EnumTag(place), span);
    bc.value(Type::Bool, Rvalue::BinaryOp {
        lhs, op: BinOp::Eq, rhs: Operand::Const(ConstValue::U32(expected)),
    }, span)
}

pub(crate) fn emit_clamp(bc: &mut BodyCtx, ty: Type, x: Operand, lo: Operand, hi: Operand, span: MirSpan) -> Operand {
    if ty.is_float() {
        let t1 = bc.new_temp(ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(t1),
            rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: x, rhs: lo },
            span,
        });
        let t2 = bc.new_temp(ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(t2),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FMin,
                lhs: Operand::Copy(Place::local(t1)),
                rhs: hi,
            },
            span,
        });
        Operand::Copy(Place::local(t2))
    } else {
        let out = bc.new_temp(ty, span);
        let c_lo = bc.new_temp(Type::Bool, span);
        bc.emit(Statement::Assign {
            place: Place::local(c_lo),
            rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: x.clone(), rhs: lo.clone() },
            span,
        });
        let lo_bb = bc.func.add_block();
        let chk_hi_bb = bc.func.add_block();
        let hi_bb = bc.func.add_block();
        let ok_bb = bc.func.add_block();
        let join_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(c_lo)),
            then_block: lo_bb,
            else_block: chk_hi_bb,
            span,
        });
        bc.cur_block = lo_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(lo), span });
        bc.func.block_mut(lo_bb).set_term(Terminator::Goto(join_bb));
        bc.cur_block = chk_hi_bb;
        let c_hi = bc.new_temp(Type::Bool, span);
        bc.emit(Statement::Assign {
            place: Place::local(c_hi),
            rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: x.clone(), rhs: hi.clone() },
            span,
        });
        bc.func.block_mut(chk_hi_bb).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(c_hi)),
            then_block: hi_bb,
            else_block: ok_bb,
            span,
        });
        bc.cur_block = hi_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(hi), span });
        bc.func.block_mut(hi_bb).set_term(Terminator::Goto(join_bb));
        bc.cur_block = ok_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(x), span });
        bc.func.block_mut(ok_bb).set_term(Terminator::Goto(join_bb));
        bc.cur_block = join_bb;
        Operand::Copy(Place::local(out))
    }
}

pub(crate) fn short_ty_name(ty: &Type) -> String {
    match ty {
        Type::Unit => "unit".to_owned(),
        Type::Bool => "bool".to_owned(),
        Type::I32 => "i32".to_owned(),
        Type::I64 => "i64".to_owned(),
        Type::U32 => "u32".to_owned(),
        Type::U64 => "u64".to_owned(),
        Type::F32 => "f32".to_owned(),
        Type::F64 => "f64".to_owned(),
        Type::Vec2 => "vec2".to_owned(),
        Type::Vec3 => "vec3".to_owned(),
        Type::Vec4 => "vec4".to_owned(),
        Type::Mat4 => "mat4".to_owned(),
        Type::Struct(s) => format!("s{}", s.0),
        Type::Enum(e) => format!("e{}", e.0),
        Type::Ref { mutable: false, inner } => format!("view_{}", short_ty_name(inner)),
        Type::Ref { mutable: true, inner } => format!("mut_{}", short_ty_name(inner)),
        Type::Slice { mutable: false, elem } => format!("slice_{}", short_ty_name(elem)),
        Type::Slice { mutable: true, elem } => format!("mutslice_{}", short_ty_name(elem)),
        Type::Tuple(ts) => {
            let parts: Vec<String> = ts.iter().map(short_ty_name).collect();
            format!("tup_{}", parts.join("_"))
        }
        _ => "t".to_owned(),
    }
}

pub(crate) fn default_const_for_type(ty: &Type) -> Operand {
    Operand::Const(match ty {
        Type::Bool => ConstValue::Bool(false),
        Type::I32 => ConstValue::I32(0),
        Type::I64 => ConstValue::I64(0),
        Type::U32 => ConstValue::U32(0),
        Type::U64 => ConstValue::U64(0),
        Type::F32 => ConstValue::F32(0.0),
        Type::F64 => ConstValue::F64(0.0),
        Type::Vec2 => ConstValue::Vec2([0.0; 2]),
        Type::Vec3 => ConstValue::Vec3([0.0; 3]),
        Type::Vec4 => ConstValue::Vec4([0.0; 4]),
        _ => ConstValue::Unit,
    })
}

pub(crate) fn binop_for_types(op: BinaryOp, lty: &Type) -> BinOp {
    match op {
        BinaryOp::Add if lty.is_float() => BinOp::FAdd,
        BinaryOp::Add if lty.is_vec() => BinOp::VecAdd,
        BinaryOp::Add => BinOp::CheckedAdd,
        BinaryOp::Sub if lty.is_float() => BinOp::FSub,
        BinaryOp::Sub if lty.is_vec() => BinOp::VecSub,
        BinaryOp::Sub => BinOp::CheckedSub,
        BinaryOp::Mul if lty.is_float() => BinOp::FMul,
        BinaryOp::Mul if lty.is_vec() => BinOp::VecMul,
        BinaryOp::Mul => BinOp::CheckedMul,
        BinaryOp::Div if lty.is_float() => BinOp::FDiv,
        BinaryOp::Div if lty.is_vec() => BinOp::VecDiv,
        BinaryOp::Div => BinOp::CheckedDiv,
        BinaryOp::Rem if lty.is_float() => BinOp::FRem,
        BinaryOp::Rem => BinOp::CheckedRem,
        BinaryOp::BitAnd => BinOp::BitAnd,
        BinaryOp::BitOr => BinOp::BitOr,
        BinaryOp::BitXor => BinOp::BitXor,
        BinaryOp::Shl => BinOp::Shl,
        BinaryOp::Shr => BinOp::Shr,
        BinaryOp::And => BinOp::And,
        BinaryOp::Or => BinOp::Or,
        BinaryOp::Eq => BinOp::Eq,
        BinaryOp::Ne => BinOp::Ne,
        BinaryOp::Lt => BinOp::Lt,
        BinaryOp::Le => BinOp::Le,
        BinaryOp::Gt => BinOp::Gt,
        BinaryOp::Ge => BinOp::Ge,
    }
}

pub(crate) fn swizzle_lane(component: char) -> u32 {
    match component {
        'x' | 'r' => 0,
        'y' | 'g' => 1,
        'z' | 'b' => 2,
        'w' | 'a' => 3,
        _ => unreachable!("checked swizzle component"),
    }
}

pub(crate) fn text_type() -> Type {
    Type::Slice { mutable: false, elem: Box::new(Type::U32) }
}

pub(crate) fn vector_shape(n: usize) -> (AggregateKind, Type) {
    match n {
        2 => (AggregateKind::Vec2, Type::Vec2),
        3 => (AggregateKind::Vec3, Type::Vec3),
        4 => (AggregateKind::Vec4, Type::Vec4),
        _ => unreachable!("checked vector width"),
    }
}

pub(crate) fn assign_op_to_binop(op: AssignOp, lty: &Type, rty: &Type) -> BinOp {
    if op == AssignOp::MulAssign && lty.is_vec() && rty.is_float() {
        return BinOp::VecScale;
    }
    match op {
        AssignOp::AddAssign => binop_for_types(BinaryOp::Add, lty),
        AssignOp::SubAssign => binop_for_types(BinaryOp::Sub, lty),
        AssignOp::MulAssign => binop_for_types(BinaryOp::Mul, lty),
        AssignOp::DivAssign => binop_for_types(BinaryOp::Div, lty),
        AssignOp::RemAssign => binop_for_types(BinaryOp::Rem, lty),
        AssignOp::BitAndAssign => BinOp::BitAnd,
        AssignOp::BitOrAssign => BinOp::BitOr,
        AssignOp::BitXorAssign => BinOp::BitXor,
        AssignOp::ShlAssign => BinOp::Shl,
        AssignOp::ShrAssign => BinOp::Shr,
        AssignOp::Assign => BinOp::Eq,
    }
}
