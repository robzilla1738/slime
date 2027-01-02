use super::*;

pub(crate) fn op_to_bin(op: AssignOp) -> BinaryOp {
    match op {
        AssignOp::AddAssign => BinaryOp::Add,
        AssignOp::SubAssign => BinaryOp::Sub,
        AssignOp::MulAssign => BinaryOp::Mul,
        AssignOp::DivAssign => BinaryOp::Div,
        AssignOp::RemAssign => BinaryOp::Rem,
        AssignOp::BitAndAssign => BinaryOp::BitAnd,
        AssignOp::BitOrAssign => BinaryOp::BitOr,
        AssignOp::BitXorAssign => BinaryOp::BitXor,
        AssignOp::ShlAssign => BinaryOp::Shl,
        AssignOp::ShrAssign => BinaryOp::Shr,
        AssignOp::Assign => BinaryOp::Eq,
    }
}

pub(crate) fn is_swizzle_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 4
        && (s.chars().all(|c| matches!(c, 'w'..='z'))
            || s.chars().all(|c| matches!(c, 'r' | 'g' | 'b' | 'a')))
}

pub(crate) fn has_duplicate_chars(s: &str) -> bool {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        for j in (i + 1)..bytes.len() {
            if bytes[i] == bytes[j] {
                return true;
            }
        }
    }
    false
}

pub(crate) fn check_swizzle(el: VecElem, dim: u8, s: &str) -> Option<Ty> {
    if !is_swizzle_name(s) {
        return None;
    }
    for ch in s.chars() {
        let idx = match ch {
            'x' | 'r' => 0u8,
            'y' | 'g' => 1u8,
            'z' | 'b' => 2u8,
            'w' | 'a' => 3u8,
            _ => return None,
        };
        if idx >= dim {
            return None;
        }
    }
    if s.len() == 1 {
        Some(el.scalar_ty())
    } else {
        Some(Ty::Vec(el, s.len() as u8))
    }
}

pub(crate) fn eval_const_f64(expr: &HirExpr) -> Option<f64> {
    match &expr.kind {
        HirExprKind::Literal(Literal::Int { text, base, .. }) => {
            u64::from_str_radix(&text.replace('_', ""), base.radix()).ok().map(|n| n as f64)
        }
        HirExprKind::Literal(Literal::Float { text, .. }) => text.replace('_', "").parse::<f64>().ok(),
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            expr,
        } => eval_const_f64(expr).map(|v| -v),
        _ => None,
    }
}

pub(crate) fn eval_refinement_on_f64(pred: &HirExpr, val: f64) -> Option<bool> {
    match &pred.kind {
        HirExprKind::Binary { op, lhs, rhs } => {
            if *op == BinaryOp::And {
                let l = eval_refinement_on_f64(lhs, val)?;
                let r = eval_refinement_on_f64(rhs, val)?;
                return Some(l && r);
            }
            if *op == BinaryOp::Or {
                let l = eval_refinement_on_f64(lhs, val)?;
                let r = eval_refinement_on_f64(rhs, val)?;
                return Some(l || r);
            }
            let l = if is_self_expr(lhs) {
                val
            } else {
                eval_const_f64(lhs)?
            };
            let r = if is_self_expr(rhs) {
                val
            } else {
                eval_const_f64(rhs)?
            };
            Some(match op {
                BinaryOp::Lt => l < r,
                BinaryOp::Le => l <= r,
                BinaryOp::Gt => l > r,
                BinaryOp::Ge => l >= r,
                BinaryOp::Eq => (l - r).abs() == 0.0,
                BinaryOp::Ne => (l - r).abs() != 0.0,
                _ => return None,
            })
        }
        _ => None,
    }
}

pub(crate) fn is_self_expr(expr: &HirExpr) -> bool {
    matches!(
        &expr.kind,
        HirExprKind::Path { segments, .. } if segments.len() == 1 && segments[0] == "self"
    )
}

pub(crate) fn eval_const_i64(expr: &HirExpr) -> Option<i64> {
    match &expr.kind {
        HirExprKind::Literal(Literal::Int { text, base, .. }) => {
            i64::from_str_radix(&text.replace('_', ""), base.radix()).ok()
        }
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            expr,
        } => eval_const_i64(expr).and_then(i64::checked_neg),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct IntegerLiteral {
    pub(crate) id: HirId,
    pub(crate) span: Span,
    pub(crate) magnitude: Option<u128>,
    pub(crate) negated: bool,
}

impl IntegerLiteral {
    pub(crate) fn fits(&self, ty: IntTy, pointer_width: PointerWidth) -> bool {
        let Some(value) = self.magnitude else { return false };
        let bits = ty.bits(pointer_width);
        if ty.is_signed() {
            let limit = 1u128 << (bits - 1);
            value < limit || (self.negated && value == limit)
        } else {
            (!self.negated || value == 0) && (bits == 128 || value < (1u128 << bits))
        }
    }
}


impl Checker<'_> {
    pub(crate) fn check_refinement_pred(&mut self, pred: &HirExpr, field_ty: &Ty) {
        // Bind `self` local introduced during lowering.
        self.bind_self_in_expr(pred, field_ty);
        let pty = self.check_expr(pred, Some(&Ty::Bool));
        if !self.tctx.unify(&pty, &Ty::Bool) {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`where` refinement predicate must have type `bool`, found `{}`",
                    self.tctx.zonk(&pty, true).display(self.hir)
                ))
                .with_code("E0501")
                .with_primary(pred.span, "expected boolean predicate"),
            );
        }
    }

    pub(crate) fn bind_self_in_expr(&mut self, expr: &HirExpr, ty: &Ty) {
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } if segments.len() == 1 && segments[0] == "self" => {
                self.local_types.insert(*lid, ty.clone());
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.bind_self_in_expr(lhs, ty);
                self.bind_self_in_expr(rhs, ty);
            }
            HirExprKind::Unary { expr, .. } | HirExprKind::Try(expr) => {
                self.bind_self_in_expr(expr, ty);
            }
            HirExprKind::Call { callee, args, .. } => {
                self.bind_self_in_expr(callee, ty);
                for a in args {
                    self.bind_self_in_expr(&a.value, ty);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn check_literal_refinement(&mut self, pred: &HirExpr, value: &HirExpr, target_name: &str) {
        let Some(num) = eval_const_f64(value) else {
            return;
        };
        if let Some(false) = eval_refinement_on_f64(pred, num) {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "refinement violation for `{target_name}`: literal value `{num}` violates `where` predicate"
                ))
                .with_code("E0501")
                .with_primary(value.span, "violates refinement constraint")
                .with_secondary(pred.span, "declared `where` invariant"),
            );
        }
    }

    pub(crate) fn record_integer(&mut self, id: HirId, span: Span, literal: &Literal, negated: bool) {
        if let Literal::Int { base, text, .. } = literal {
            let magnitude = u128::from_str_radix(&text.replace('_', ""), base.radix()).ok();
            self.integers.push(IntegerLiteral { id, span, magnitude, negated });
        }
    }

    pub(crate) fn check_signed_expr(&mut self, expr: &HirExpr, expected: Option<&Ty>, negated: bool) -> Ty {
        if let HirExprKind::Literal(lit) = &expr.kind {
            self.record_integer(expr.id, expr.span, lit, negated);
        }
        let outer = self.conditional_writes;
        self.conditional_writes |= views::may_skip_or_repeat(expr);
        let outer_loop = self.view_loops.begin(expr);
        let ty = self.check_expr_inner(expr, expected);
        if outer_loop {
            if let Some(bindings) = self.view_loops.finish() {
                bindings.solve(|id, path, value| self.propagate_loop_view(id, path, value));
            }
        }
        self.conditional_writes = outer;
        if self.non_copy_index_ids.contains(&expr.id)
            && !self.borrowed_place_exprs.contains(&expr.id)
            && !matches!(expected, Some(Ty::View(_) | Ty::MutView(_)))
        {
            let resolved = self.tctx.zonk(&ty, true);
            if !matches!(
                resolved,
                Ty::Infer(_) | Ty::TypeParam(..) | Ty::Error | Ty::Str | Ty::Slice(_) | Ty::View(_)
            ) && !resolved.is_copy(self.hir)
            {
                self.diagnostics.push(
                    Diagnostic::error("cannot copy non-Copy element out of collection")
                        .with_code("E0401")
                        .with_primary(
                            expr.span,
                            "use `pop`, `remove`, `swap_remove`, or `retain_mut` instead",
                        ),
                );
                self.expr_types.insert(expr.id, Ty::Error);
                return Ty::Error;
            }
        }
        self.expr_types.insert(expr.id, ty.clone());
        ty
    }

    pub(crate) fn check_binary_rhs(&mut self, op: BinaryOp, lhs: &Ty, rhs: &HirExpr) -> Ty {
        // A match unifies all arms with its expected type. Infer the RHS
        // independently for vector broadcasts and matrix products, then
        // let check_binary_types enforce the element type and dimensions.
        let broadcast = match lhs {
            Ty::Vec(..) => true,
            Ty::Int(_) | Ty::Float(_) | Ty::Infer(_) => matches!(rhs.kind, HirExprKind::Match { .. }),
            _ => false,
        };
        let count = Ty::Int(IntTy::U32);
        let expected = match op {
            BinaryOp::Shl | BinaryOp::Shr => Some(&count),
            BinaryOp::Mul if matches!(lhs, Ty::Mat(_)) => None,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div if broadcast => None,
            _ => Some(lhs),
        };
        self.check_expr(rhs, expected)
    }

    pub(crate) fn check_binary_types(&mut self, op: BinaryOp, lhs: &Ty, rhs: &Ty, span: Span) -> Ty {
        let l = self.tctx.resolve(lhs);
        let r = self.tctx.resolve(rhs);
        // Operator traits have already been dispatched by the caller. A
        // matching pair of nominal types alone does not authorize arithmetic.
        if let Ty::Named(id, _) = &l {
            let equality = matches!(op, BinaryOp::Eq | BinaryOp::Ne);
            let is_struct = self.hir.structs.contains_key(id);
            let unsupported = if equality {
                is_struct && !derive::supports_partial_eq(self.hir, &l)
            } else {
                is_struct || self.hir.enums.contains_key(id)
            };
            if unsupported {
                let name = l.display(self.hir);
                let op = op.as_str();
                let help = if equality {
                    "add `@derive(PartialEq)` when all fields support equality, or compare the relevant fields"
                } else {
                    "apply the operator to the relevant fields or define a method for this type"
                };
                self.diagnostics.push(
                    Diagnostic::error(format!("cannot apply `{op}` to type `{name}`"))
                        .with_code("E0302")
                        .with_primary(span, format!("`{name}` does not support `{op}`"))
                        .with_help(help),
                );
                return Ty::Error;
            }
        }
        if matches!(op, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div) {
            match (&l, &r) {
                (Ty::Vec(elem, width), scalar) | (scalar, Ty::Vec(elem, width))
                    if matches!(scalar, Ty::Int(_) | Ty::Float(_) | Ty::Infer(_)) =>
                {
                    if !self.tctx.unify(&elem.scalar_ty(), scalar) {
                        self.type_mismatch(span, &elem.scalar_ty(), scalar);
                    }
                    return Ty::Vec(*elem, *width);
                }
                _ => {}
            }
        }
        match op {
            BinaryOp::And | BinaryOp::Or => {
                let _ = self.tctx.unify(&l, &Ty::Bool);
                let _ = self.tctx.unify(&r, &Ty::Bool);
                Ty::Bool
            }
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
                    if let (Ty::VecList(a), Ty::VecList(b) | Ty::Array(b, _) | Ty::Slice(b))
                        | (Ty::Array(a, _) | Ty::Slice(a), Ty::VecList(b)) = (&l, &r)
                    {
                        if !self.tctx.unify(a, b) {
                            self.type_mismatch(span, a, b);
                        } else if !derive::supports_partial_eq(self.hir, &self.tctx.resolve(a)) {
                            self.diagnostics.push(
                                Diagnostic::error("vector elements must support equality")
                                    .with_code("E0302")
                                    .with_primary(span, "element type does not implement PartialEq"),
                            );
                        }
                        return Ty::Bool;
                    }
                }
                if matches!(
                    (&l, &r),
                    (Ty::String, Ty::Str) | (Ty::Str, Ty::String) | (Ty::String, Ty::String)
                ) {
                    return Ty::Bool;
                }
                if !self.tctx.unify(&l, &r) {
                    self.type_mismatch(span, &l, &r);
                }
                Ty::Bool
            }
            BinaryOp::Mul if matches!((&l, &r), (Ty::Mat(m), Ty::Vec(VecElem::F32, n)) if m == n) => r,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div
            | BinaryOp::Rem
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor => {
                if !self.tctx.unify(&l, &r) {
                    self.type_mismatch(span, &l, &r);
                }
                self.tctx.resolve(&l)
            }
            BinaryOp::Shl | BinaryOp::Shr => {
                // Smaller unsigned integers and usize also lower to MIR U32.
                let count = Ty::Int(IntTy::U32);
                if !matches!(r, Ty::Int(IntTy::U8 | IntTy::U16 | IntTy::Usize))
                    && !self.tctx.unify(&r, &count)
                {
                    self.type_mismatch(span, &count, &r);
                }
                match l {
                    Ty::Int(_) | Ty::Wrapping(_) | Ty::Saturating(_) | Ty::Never | Ty::Error => l,
                    Ty::Infer(v) if matches!(v.kind, InferKind::Int | InferKind::General) => l,
                    _ => {
                        self.diagnostics.push(
                            Diagnostic::error(format!("cannot shift type `{}`", l.display(self.hir)))
                                .with_code("E0302")
                                .with_primary(span, "expected an integer left operand"),
                        );
                        Ty::Error
                    }
                }
            }
        }
    }

}

#[cfg(test)]
mod tests;
