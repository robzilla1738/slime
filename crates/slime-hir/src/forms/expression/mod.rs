//! Expression lowering.

use crate::forms::prelude::*;
use crate::lower::expr_segments_with_field;

mod paths;

impl<'a> LowerCtx<'a> {
    pub(crate) fn lower_expr(&mut self, expr: &Expr) -> HirExpr {
        let id = self.alloc_hir_id();
        let kind = match &expr.kind {
            ExprKind::Literal(l) => HirExprKind::Literal(l.clone()),
            ExprKind::Path(p) => {
                let segments: Vec<String> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.resolve_value_path(&segments, p.span);
                self.has_secrets |= res == Resolution::Builtin(BuiltinSym::Secret);
                self.has_shader_operations |= matches!(res, Resolution::Builtin(
                    BuiltinSym::Dpdx | BuiltinSym::Dpdy | BuiltinSym::Fwidth | BuiltinSym::Discard | BuiltinSym::Fma
                ));
                HirExprKind::Path { segments, res }
            }
            ExprKind::EnumShorthand { name, args } => HirExprKind::EnumShorthand {
                name: name.name.clone(),
                args: args
                    .as_ref()
                    .map(|as_| as_.iter().map(|a| self.lower_call_arg(a)).collect()),
            },
            ExprKind::Tuple(elems) => {
                HirExprKind::Tuple(elems.iter().map(|e| self.lower_expr(e)).collect())
            }
            ExprKind::Array(elems) => {
                HirExprKind::Array(elems.iter().map(|e| self.lower_expr(e)).collect())
            }
            ExprKind::ArrayRepeat { value, count } => {
                let const_len = self.lower_const_array_len(id, count);
                HirExprKind::ArrayRepeat {
                    value: Box::new(self.lower_expr(value)),
                    const_len,
                    count: Box::new(self.lower_expr(count)),
                }
            }
            ExprKind::MapLit(entries) => HirExprKind::MapLit(
                entries
                    .iter()
                    .map(|e| (self.lower_expr(&e.key), self.lower_expr(&e.value)))
                    .collect(),
            ),
            ExprKind::StructLit { path, fields, rest } => {
                let segments: Vec<String> =
                    path.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.constructor_path(&segments, path.span);
                let lowered_fields = fields
                    .iter()
                    .map(|f| {
                        let val = if let Some(v) = &f.value {
                            self.lower_expr(v)
                        } else {
                            // Field shorthand punning `Particle { pos }` resolves local `pos`.
                            let segs = vec![f.name.name.clone()];
                            let fres = self.resolve_value_path(&segs, f.name.span);
                            HirExpr {
                                id: self.alloc_hir_id(),
                                kind: HirExprKind::Path {
                                    segments: segs,
                                    res: fres,
                                },
                                span: f.name.span,
                            }
                        };
                        (f.name.name.clone(), val, f.span)
                    })
                    .collect();
                HirExprKind::StructLit {
                    res,
                    name: segments.join("."),
                    fields: lowered_fields,
                    rest: rest.as_ref().map(|r| Box::new(self.lower_expr(r))),
                }
            }
            ExprKind::Unary { op, expr: inner } => HirExprKind::Unary {
                op: *op,
                expr: Box::new(self.lower_expr(inner)),
            },
            ExprKind::Binary { op, lhs, rhs } => HirExprKind::Binary {
                op: *op,
                lhs: Box::new(self.lower_expr(lhs)),
                rhs: Box::new(self.lower_expr(rhs)),
            },
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => HirExprKind::Range {
                start: start.as_ref().map(|s| Box::new(self.lower_expr(s))),
                end: end.as_ref().map(|e| Box::new(self.lower_expr(e))),
                inclusive: *inclusive,
            },
            ExprKind::Try { expr: inner } => HirExprKind::Try(Box::new(self.lower_expr(inner))),
            ExprKind::FieldProject { base, field_var } => {
                let field_local = match self.lexical(&field_var.name) {
                    Some((_, Resolution::Local(lid))) => lid,
                    _ => {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "unknown comptime field variable `{}`",
                                field_var.name
                            ))
                            .with_code("E0313")
                            .with_primary(field_var.span, "expected a `comptime for` field binder"),
                        );
                        LocalId(u32::MAX)
                    }
                };
                HirExprKind::FieldProject {
                    base: Box::new(self.lower_expr(base)),
                    field_local,
                    field_name: field_var.name.clone(),
                    field_span: field_var.span,
                }
            }
            ExprKind::Field { base, field } => {
                // If base is an enum name and field is a variant name (`Shape.Unit`),
                // resolve cleanly to `HirExprKind::Path(Variant)`.
                if let Some(segs) = expr_segments_with_field(base, &field.name) {
                    if self.lexical(&segs[0]).is_none() {
                        if let Some(name) = self.names.qualified(expr.span, &segs) {
                            if let Some(&did) = self.symbols.get(&name) {
                                return HirExpr {
                                    id,
                                    kind: HirExprKind::Path { segments: segs, res: Resolution::Def(self.constructor_def(did)) },
                                    span: expr.span,
                                };
                            }
                        }
                        if let Some(res) = self.variant_path(&segs, expr.span) {
                            return HirExpr {
                                id,
                                kind: HirExprKind::Path { segments: segs, res },
                                span: expr.span,
                            };
                        }
                    }
                }
                HirExprKind::Field {
                    base: Box::new(self.lower_expr(base)),
                    field: field.name.clone(),
                    field_span: field.span,
                }
            }
            ExprKind::MethodCall {
                base,
                method,
                turbofish,
                args,
            } => {
                let type_args = self.lower_generic_args(turbofish, false);
                if let Some(segs) = expr_segments_with_field(base, &method.name) {
                    if self.lexical(&segs[0]).is_none() {
                        let callee = self.names.qualified(expr.span, &segs)
                            .and_then(|name| self.symbols.get(&name).copied())
                            .or_else(|| self.alias_static(&segs, expr.span));
                        if let Some(did) = callee {
                            let callee = HirExpr {
                                id: self.alloc_hir_id(),
                                kind: HirExprKind::Path { segments: segs, res: Resolution::Def(self.constructor_def(did)) },
                                span: base.span.merge(method.span),
                            };
                            return HirExpr {
                                id,
                                kind: self.lower_call_or_constructor(callee, type_args, args),
                                span: expr.span,
                            };
                        }
                    }
                }
                HirExprKind::MethodCall {
                    base: Box::new(self.lower_expr(base)),
                    method: method.name.clone(),
                    method_span: method.span,
                    type_args,
                    args: args.iter().map(|a| self.lower_call_arg(a)).collect(),
                }
            }
            ExprKind::TypeApply { expr: inner, args } => HirExprKind::TypeApply {
                expr: Box::new(self.lower_expr(inner)),
                type_args: self.lower_generic_args(args, false),
            },
            ExprKind::Call {
                callee,
                turbofish,
                args,
            } => {
                let callee = self.lower_expr(callee);
                let type_args = self.lower_generic_args(turbofish, false);
                self.lower_call_or_constructor(callee, type_args, args)
            }
            ExprKind::Index { base, index } => HirExprKind::Index {
                base: Box::new(self.lower_expr(base)),
                index: Box::new(self.lower_expr(index)),
            },
            ExprKind::Block(b) => HirExprKind::Block(self.lower_block(b)),
            ExprKind::If {
                pattern,
                cond,
                then_branch,
                else_branch,
            } => {
                let c = Box::new(self.lower_expr(cond));
                self.push_scope();
                let binding = pattern.as_ref().map(|pat| self.lower_pattern_inner(pat, false, true));
                let tb = self.lower_block(then_branch);
                self.pop_scope();
                let eb = else_branch.as_ref().map(|e| match e {
                    slime_syntax::ast::ElseBranch::Block(b) => {
                        let hb = self.lower_block(b);
                        let sp = hb.span;
                        Box::new(HirExpr {
                            id: self.alloc_hir_id(),
                            kind: HirExprKind::Block(hb),
                            span: sp,
                        })
                    }
                    slime_syntax::ast::ElseBranch::If(ie) => Box::new(self.lower_expr(ie)),
                });
                if let Some(pattern) = binding {
                    let span = then_branch.span;
                    let success = HirExpr {
                        id: self.alloc_hir_id(),
                        kind: HirExprKind::Block(tb),
                        span,
                    };
                    let fallback = eb.map(|body| *body).unwrap_or_else(|| HirExpr {
                        id: self.alloc_hir_id(),
                        kind: HirExprKind::Block(HirBlock {
                            id: self.alloc_hir_id(), stmts: Vec::new(), tail: None, span,
                        }),
                        span,
                    });
                    HirExprKind::Match {
                        scrutinee: c,
                        arms: vec![
                            HirMatchArm { pattern, guard: None, body: success, span },
                            HirMatchArm {
                                pattern: HirPattern {
                                    id: self.alloc_hir_id(), kind: HirPatternKind::Wildcard, span,
                                },
                                guard: None, span: fallback.span, body: fallback,
                            },
                        ],
                    }
                } else {
                    HirExprKind::If { cond: c, then_branch: tb, else_branch: eb }
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let sc = Box::new(self.lower_expr(scrutinee));
                let mut h_arms = Vec::new();
                for arm in arms {
                    self.push_scope();
                    let pat = self.lower_pattern_inner(&arm.pattern, false, true);
                    let guard = arm.guard.as_ref().map(|g| self.lower_expr(g));
                    let body = self.lower_expr(&arm.body);
                    self.pop_scope();
                    h_arms.push(HirMatchArm {
                        pattern: pat,
                        guard,
                        body,
                        span: arm.span,
                    });
                }
                HirExprKind::Match {
                    scrutinee: sc,
                    arms: h_arms,
                }
            }
            ExprKind::For {
                label,
                binders,
                iter,
                body,
            } => {
                let h_iter = Box::new(self.lower_expr(iter));
                self.push_scope();
                let h_binders = binders
                    .iter()
                    .map(|b| (b.is_mut, self.lower_pattern(&b.pattern, b.is_mut)))
                    .collect();
                let h_body = self.lower_block(body);
                self.pop_scope();
                HirExprKind::For {
                    label: label.as_ref().map(|l| l.name.clone()),
                    binders: h_binders,
                    iter: h_iter,
                    body: h_body,
                }
            }
            ExprKind::While { label, pattern: Some(pat), cond, body } => {
                // Re-evaluate the scrutinee on every iteration. Bindings live
                // only in the success arm, including on continue and break.
                let span = expr.span;
                let scrutinee = Box::new(self.lower_expr(cond));
                self.push_scope();
                let pattern = self.lower_pattern_inner(pat, false, true);
                let success = HirExpr {
                    id: self.alloc_hir_id(), kind: HirExprKind::Block(self.lower_block(body)), span: body.span,
                };
                self.pop_scope();
                let arms = vec![
                    HirMatchArm { pattern, guard: None, body: success, span },
                    HirMatchArm {
                        pattern: HirPattern { id: self.alloc_hir_id(), kind: HirPatternKind::Wildcard, span },
                        guard: None,
                        body: HirExpr {
                            id: self.alloc_hir_id(),
                            kind: HirExprKind::Break { label: None, value: None },
                            span,
                        },
                        span,
                    },
                ];
                let tail = HirExpr { id: self.alloc_hir_id(), kind: HirExprKind::Match { scrutinee, arms }, span };
                HirExprKind::While {
                    label: label.as_ref().map(|l| l.name.clone()),
                    cond: Box::new(HirExpr {
                        id: self.alloc_hir_id(),
                        kind: HirExprKind::Literal(slime_syntax::ast::Literal::Bool(true)), span,
                    }),
                    body: HirBlock { id: self.alloc_hir_id(), stmts: Vec::new(), tail: Some(Box::new(tail)), span },
                }
            }
            ExprKind::While { label, pattern: None, cond, body } => HirExprKind::While {
                label: label.as_ref().map(|l| l.name.clone()),
                cond: Box::new(self.lower_expr(cond)),
                body: self.lower_block(body),
            },
            ExprKind::Loop { label, body } => HirExprKind::Loop {
                label: label.as_ref().map(|l| l.name.clone()),
                body: self.lower_block(body),
            },
            ExprKind::Break { label, value } => HirExprKind::Break {
                label: label.as_ref().map(|l| l.name.clone()),
                value: value.as_ref().map(|v| Box::new(self.lower_expr(v))),
            },
            ExprKind::Continue { label } => HirExprKind::Continue {
                label: label.as_ref().map(|l| l.name.clone()),
            },
            ExprKind::Yield { value } => HirExprKind::Yield(Box::new(self.lower_expr(value))),
            ExprKind::Return { value } => {
                HirExprKind::Return(value.as_ref().map(|v| Box::new(self.lower_expr(v))))
            }
            ExprKind::Assert { cond, message } => HirExprKind::Assert {
                cond: Box::new(self.lower_expr(cond)),
                message: message.as_ref().map(|m| Box::new(self.lower_expr(m))),
            },
            ExprKind::Closure { params, ret, body } => {
                self.push_scope();
                let h_params = params
                    .iter()
                    .map(|p| {
                        let is_mut = p.mode == ParamMode::Mut;
                        let hp = self.lower_pattern(&p.pattern, is_mut);
                        let ht = p.ty.as_ref().map(|t| self.lower_type(t));
                        (p.mode, hp, ht)
                    })
                    .collect();
                let h_ret = ret.as_ref().map(|t| self.lower_type(t));
                let h_body = Box::new(self.lower_expr(body));
                self.pop_scope();
                HirExprKind::Closure {
                    params: h_params,
                    ret: h_ret.map(Box::new),
                    body: h_body,
                }
            }
            ExprKind::Provide { providers, body } => HirExprKind::Provide {
                providers: providers.iter().map(|p| self.lower_expr(p)).collect(),
                body: self.lower_block(body),
            },
            ExprKind::FormatString { parts } => HirExprKind::FormatString {
                parts: parts
                    .iter()
                    .map(|p| match p {
                        slime_syntax::ast::FormatPart::Literal(s) => HirFormatPart::Literal(s.clone()),
                        slime_syntax::ast::FormatPart::Expr { expr, spec, span } => {
                            HirFormatPart::Expr {
                                expr: Box::new(self.lower_expr(expr)),
                                spec: spec.clone(),
                                span: *span,
                            }
                        }
                    })
                    .collect(),
            },
            ExprKind::ComptimeFor {
                binder,
                target,
                kind,
                body,
            } => {
                if *kind == slime_syntax::ast::ReflectKind::Block {
                    let hbody = self.lower_block(body);
                    HirExprKind::ComptimeFor {
                        binder: LocalId(0),
                        binder_name: String::new(),
                        target: Box::new(HirType {
                            id: self.alloc_hir_id(),
                            kind: HirTypeKind::Tuple(Vec::new()),
                            attrs: ValidatedAttrs::default(),
                            span: target.span,
                        }),
                        kind: slime_syntax::ast::ReflectKind::Block,
                        body: hbody,
                    }
                } else {
                    let target_hir = if *kind == slime_syntax::ast::ReflectKind::Fields {
                        if let TypeKind::Path(path) = &target.kind {
                            if path.segments.len() == 1 && path.segments[0].generics.is_empty() {
                                let name = &path.segments[0].ident.name;
                                if let Some((_, Resolution::Local(lid))) = self.lexical(name) {
                                    HirType {
                                        id: self.alloc_hir_id(),
                                        kind: HirTypeKind::Named {
                                            name: name.clone(),
                                            res: Resolution::Local(lid),
                                            args: Vec::new(),
                                        },
                                        attrs: ValidatedAttrs::default(),
                                        span: target.span,
                                    }
                                } else {
                                    self.lower_type(target)
                                }
                            } else {
                                self.lower_type(target)
                            }
                        } else {
                            self.lower_type(target)
                        }
                    } else {
                        self.lower_type(target)
                    };
                    self.push_scope();
                    let binder_lid = self.alloc_local(
                        binder.name.clone(),
                        false,
                        ParamMode::Read,
                        binder.span,
                    );
                    let hbody = self.lower_block(body);
                    self.pop_scope();
                    HirExprKind::ComptimeFor {
                        binder: binder_lid,
                        binder_name: binder.name.clone(),
                        target: Box::new(target_hir),
                        kind: *kind,
                        body: hbody,
                    }
                }
            }
            ExprKind::When {
                cond,
                then_branch,
                else_branch,
            } => {
                let parsed_cond = match slime_syntax::targets::parse_cond_expr(cond) {
                    Ok(c) => c,
                    Err(diag) => {
                        self.diagnostics.push(*diag);
                        slime_syntax::targets::TargetCond::Bool(true)
                    }
                };
                // Lower both branches so inactive targets are always name- and type-checked.
                let hthen = self.lower_block(then_branch);
                let helse = else_branch.as_deref().map(|e| Box::new(self.lower_expr(e)));
                HirExprKind::When {
                    cond: parsed_cond,
                    cond_span: cond.span,
                    then_branch: hthen,
                    else_branch: helse,
                }
            }
            ExprKind::Error => HirExprKind::Error,
        };

        HirExpr {
            id,
            kind,
            span: expr.span,
        }
    }

    // Normalize only resolved tuple constructors. Ordinary functions, enum
    // variants and shadowing locals retain their normal call semantics.
    fn lower_call_or_constructor(
        &mut self,
        callee: HirExpr,
        type_args: Vec<HirType>,
        args: &[CallArg],
    ) -> HirExprKind {
        if let HirExprKind::Path { segments, res } = &callee.kind {
            if let Some((owner, _)) = self.tuple_owner(res) {
                if type_args.is_empty() && args.iter().all(|a| a.label.is_none() && a.mode == ArgMode::Normal) {
                    return HirExprKind::StructLit {
                        res: Resolution::Def(owner),
                        name: segments.join("."),
                        fields: args.iter().enumerate().map(|(i, arg)| {
                            (i.to_string(), self.lower_expr(&arg.value), arg.span)
                        }).collect(),
                        rest: None,
                    };
                }
            }
        }
        HirExprKind::Call {
            callee: Box::new(callee),
            type_args,
            args: args.iter().map(|a| self.lower_call_arg(a)).collect(),
        }
    }

    pub(crate) fn lower_call_arg(&mut self, arg: &slime_syntax::ast::CallArg) -> HirCallArg {
        HirCallArg {
            label: arg.label.as_ref().map(|l| l.name.clone()),
            mode: arg.mode,
            value: self.lower_expr(&arg.value),
            span: arg.span,
        }
    }
}
