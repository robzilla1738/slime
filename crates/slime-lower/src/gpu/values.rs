//! Structured control flow for shader values. Branches must not eagerly
//! evaluate operations in the unselected arm.
use super::*;

fn assign(id: u32, value: GpuExpr) -> GpuStmt {
    GpuStmt::Assign {
        target: GpuPlace {
            root: GpuPlaceRoot::Local(id),
            projections: vec![],
        },
        value,
    }
}

impl GpuLowerer<'_> {
    pub(super) fn bind_value(
        &mut self,
        pat: &slime_hir::HirPattern,
        init: &HirExpr,
        mutable: bool,
        ctx: &mut FnCtx,
        out: &mut Vec<GpuStmt>,
    ) {
        if let (HirPatternKind::Tuple(pats), HirExprKind::Tuple(items)) = (&pat.kind, &init.kind) {
            if pats.len() != items.len() {
                return self.unsupported(pat.span, "tuple binding arity mismatch");
            }
            for (p, v) in pats.iter().zip(items) {
                self.bind_value(p, v, mutable, ctx, out)
            }
            return;
        }
        if matches!(pat.kind, HirPatternKind::Wildcard) {
            return self.lower_effect(init, ctx, out);
        }
        let HirPatternKind::Binding { local, name, .. } = &pat.kind else {
            return self.unsupported(pat.span, "unsupported shader binding pattern");
        };
        let Some(ty) = self
            .check
            .expr_types
            .get(&init.id)
            .and_then(|t| self.lower_checked_ty(t))
        else {
            return self.unsupported(init.span, "unsupported shader local type");
        };
        let id = ctx.alloc_local(*local);
        if matches!(
            init.kind,
            HirExprKind::If { .. } | HirExprKind::Match { .. } | HirExprKind::Block(_)
        ) {
            if !matches!(ty, GpuType::Scalar(_) | GpuType::Vector { .. }) {
                return self.unsupported(init.span, "unsupported shader branch result type");
            }
            out.push(GpuStmt::Let {
                id,
                name: name.clone(),
                init: zero_expr_for_type(&ty),
                ty,
                mutable: true,
            });
            self.lower_value_into(init, id, ctx, out);
        } else {
            let value = self.lower_expr(init, ctx);
            out.push(GpuStmt::Let {
                id,
                name: name.clone(),
                ty,
                init: value,
                mutable,
            });
        }
    }

    fn block_value(&mut self, b: &HirBlock, id: u32, ctx: &mut FnCtx, out: &mut Vec<GpuStmt>) {
        for s in &b.stmts {
            self.lower_stmt(s, ctx, out)
        }
        if let Some(t) = &b.tail {
            self.lower_value_into(t, id, ctx, out)
        } else if !matches!(
            b.stmts.last().map(|s| &s.kind),
            Some(HirStmtKind::Expr {
                expr: HirExpr {
                    kind: HirExprKind::Return(_) | HirExprKind::Break { .. } | HirExprKind::Continue { .. },
                    ..
                },
                ..
            })
        ) {
            self.unsupported(b.span, "missing branch value")
        }
    }

    pub(super) fn lower_value_into(&mut self, e: &HirExpr, id: u32, ctx: &mut FnCtx, out: &mut Vec<GpuStmt>) {
        match &e.kind {
            HirExprKind::Block(b) => self.block_value(b, id, ctx, out),
            HirExprKind::Return(_) | HirExprKind::Continue { .. } | HirExprKind::Break { .. } => {
                self.lower_effect(e, ctx, out)
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch: Some(other),
            } => {
                let cond = self.lower_expr(cond, ctx);
                let mut then_body = vec![];
                let mut else_body = vec![];
                self.block_value(then_branch, id, ctx, &mut then_body);
                self.lower_value_into(other, id, ctx, &mut else_body);
                out.push(GpuStmt::If {
                    cond,
                    then_body,
                    else_body,
                });
            }
            HirExprKind::Match { scrutinee, arms } => {
                let Some(ty @ GpuType::Scalar(_)) = self
                    .check
                    .expr_types
                    .get(&scrutinee.id)
                    .and_then(|t| self.lower_checked_ty(t))
                else {
                    return self.unsupported(e.span, "expected a scalar shader match");
                };
                let subject = ctx.alloc_synth_local();
                out.push(GpuStmt::Let {
                    id: subject,
                    name: "subject".into(),
                    ty,
                    init: self.lower_expr(scrutinee, ctx),
                    mutable: false,
                });
                let mut chain = vec![];
                for arm in arms.iter().rev() {
                    if arm.guard.is_some() {
                        return self.unsupported(arm.pattern.span, "guarded shader match");
                    }
                    let mut body = vec![];
                    self.lower_value_into(&arm.body, id, ctx, &mut body);
                    match &arm.pattern.kind {
                        HirPatternKind::Wildcard => chain = body,
                        HirPatternKind::Literal { lit, negated } => {
                            let mut rhs = self.lower_expr(
                                &HirExpr {
                                    id: arm.pattern.id,
                                    span: arm.pattern.span,
                                    kind: HirExprKind::Literal(lit.clone()),
                                },
                                ctx,
                            );
                            if *negated {
                                rhs = GpuExpr::Unary {
                                    op: GpuUnaryOp::Neg,
                                    expr: Box::new(rhs),
                                }
                            }
                            let cond = GpuExpr::Binary {
                                op: GpuBinaryOp::Eq,
                                lhs: Box::new(GpuExpr::Local(subject)),
                                rhs: Box::new(rhs),
                            };
                            chain = vec![GpuStmt::If {
                                cond,
                                then_body: body,
                                else_body: chain,
                            }];
                        }
                        _ => {
                            return self.unsupported(
                                arm.pattern.span,
                                "expected a literal or wildcard in shader match",
                            )
                        }
                    }
                }
                out.extend(chain);
            }
            _ => out.push(assign(id, self.lower_expr(e, ctx))),
        }
    }
}

impl GpuLowerer<'_> {
    /// Materialize the value before any component is changed (v.xy = v.yx).
    pub(super) fn write_swizzle(
        &mut self,
        target: &HirExpr,
        value: &HirExpr,
        ctx: &mut FnCtx,
        out: &mut Vec<GpuStmt>,
    ) -> bool {
        let HirExprKind::Field { base, field, .. } = &target.kind else {
            return false;
        };
        if field.len() < 2 || !matches!(self.check.expr_types.get(&base.id), Some(Ty::Vec(_, _))) {
            return false;
        }
        let Some(mut dest) = self.lower_place(base, ctx) else {
            return false;
        };
        let Some(ty @ GpuType::Vector { .. }) = self
            .check
            .expr_types
            .get(&value.id)
            .and_then(|t| self.lower_checked_ty(t))
        else {
            return false;
        };
        let id = ctx.alloc_synth_local();
        let init = self.lower_expr(value, ctx);
        out.push(GpuStmt::Let {
            id,
            name: "lanes".into(),
            ty,
            init,
            mutable: false,
        });
        for (i, c) in field.chars().enumerate() {
            let index = match c {
                'x' | 'r' => 0,
                'y' | 'g' => 1,
                'z' | 'b' => 2,
                'w' | 'a' => 3,
                _ => return false,
            };
            dest.projections.push(GpuPlaceProj::Field(index));
            out.push(GpuStmt::Assign {
                target: dest.clone(),
                value: GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Local(id)),
                    components: vec![i as u8],
                },
            });
            dest.projections.pop();
        }
        true
    }
}
