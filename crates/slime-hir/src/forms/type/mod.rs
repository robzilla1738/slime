//! Type and generic argument lowering.

use crate::forms::prelude::*;

mod paths;

fn const_len_has_param(expr: &ConstLenExpr) -> bool {
    match expr {
        ConstLenExpr::Param(_, _) => true,
        ConstLenExpr::Lit(_) => false,
        ConstLenExpr::Binary { lhs, rhs, .. } => {
            const_len_has_param(lhs) || const_len_has_param(rhs)
        }
    }
}

impl<'a> LowerCtx<'a> {
    pub(crate) fn array_length(&mut self, expr: &Expr) -> Option<usize> {
        let scopes = &self.scopes;
        match self.constants.length(expr, &|name| {
            matches!(
                scopes.iter().rev().find_map(|s| s.get(name)),
                Some(Resolution::Local(_))
            )
        }) {
            Ok(n) => Some(n),
            Err(reason) => {
                self.diagnostics.push(
                    Diagnostic::error(format!("invalid array length: {reason}"))
                        .with_code("E0320")
                        .with_primary(
                            expr.span,
                            "use a nonnegative integer constant that fits in u32",
                        ),
                );
                None
            }
        }
    }

    pub(crate) fn lower_type(&mut self, ty: &TypeExpr) -> HirType {
        self.lower_type_at(ty, false)
    }

    pub(crate) fn const_len_expr_from_ast(&mut self, expr: &Expr) -> Option<ConstLenExpr> {
        match &expr.kind {
            ExprKind::Literal(Literal::Int { text, base, suffix })
                if suffix.is_none() || suffix.as_deref() == Some("usize") =>
            {
                let val = usize::from_str_radix(&text.replace('_', ""), base.radix()).ok()?;
                Some(ConstLenExpr::Lit(val))
            }
            ExprKind::Path(p) if p.segments.len() == 1 && p.segments[0].generics.is_empty() => {
                let name = &p.segments[0].ident.name;
                if let Some((idx, pname)) = self.lookup_const_param(name) {
                    Some(ConstLenExpr::Param(idx, pname))
                } else if let Some(key) = self.names.symbol(expr.span, name) {
                    let key = key.to_owned();
                    let val = self.constants.declaration(&key).ok().flatten()?;
                    usize::try_from(val).ok().map(ConstLenExpr::Lit)
                } else {
                    None
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let cop = match op {
                    BinaryOp::Add => ConstBinOp::Add,
                    BinaryOp::Sub => ConstBinOp::Sub,
                    BinaryOp::Mul => ConstBinOp::Mul,
                    BinaryOp::Div => ConstBinOp::Div,
                    BinaryOp::Rem => ConstBinOp::Rem,
                    _ => return None,
                };
                let l = self.const_len_expr_from_ast(lhs)?;
                let r = self.const_len_expr_from_ast(rhs)?;
                Some(ConstLenExpr::Binary {
                    op: cop,
                    lhs: Box::new(l),
                    rhs: Box::new(r),
                })
            }
            _ => None,
        }
    }

    pub(crate) fn lower_const_array_len(&mut self, id: HirId, expr: &Expr) -> Option<usize> {
        if let Some((pidx, pname)) = self.const_param_from_expr(expr) {
            self.array_const_params.insert(id, (pidx, pname));
            return None;
        }
        if let Some(cexpr) = self.const_len_expr_from_ast(expr) {
            if const_len_has_param(&cexpr) {
                match crate::normalize_const_len(&cexpr) {
                    Ok(ConstLenExpr::Lit(n)) => return Some(n),
                    Ok(norm) => {
                        self.array_const_exprs.insert(id, norm);
                        return None;
                    }
                    Err(reason) => {
                        self.diagnostics.push(
                            Diagnostic::error(format!("invalid array length: {reason}"))
                                .with_code("E0320")
                                .with_primary(expr.span, "bounded const-generic arithmetic failed"),
                        );
                        return None;
                    }
                }
            }
        }
        self.array_length(expr)
    }

    pub(crate) fn const_param_from_expr(&self, expr: &Expr) -> Option<(u32, String)> {
        let ExprKind::Path(p) = &expr.kind else {
            return None;
        };
        if p.segments.len() != 1 || !p.segments[0].generics.is_empty() {
            return None;
        }
        self.lookup_const_param(&p.segments[0].ident.name)
    }

    pub(crate) fn lower_generic_args(&mut self, args: &[GenericArg], columns_proj: bool) -> Vec<HirType> {
        args.iter()
            .enumerate()
            .map(|(idx, g)| match g {
                GenericArg::Type(t) if columns_proj && idx > 0 => {
                    if let TypeKind::Path(fp) = &t.kind {
                        if fp.segments.len() == 1 && fp.segments[0].generics.is_empty() {
                            return HirType {
                                id: self.alloc_hir_id(),
                                kind: HirTypeKind::Named {
                                    res: Resolution::Error,
                                    name: fp.segments[0].ident.name.clone(),
                                    args: Vec::new(),
                                },
                                attrs: ValidatedAttrs::default(),
                                span: t.span,
                            };
                        }
                    }
                    self.diagnostics.push(
                        Diagnostic::error(
                            "column projection expects bare field names after the element type",
                        )
                        .with_code("E0302")
                        .with_primary(t.span, "expected field name"),
                    );
                    self.lower_type(t)
                }
                GenericArg::Type(t) => {
                    if let TypeKind::Path(p) = &t.kind {
                        if p.segments.len() == 1 && p.segments[0].generics.is_empty() {
                            if let Some((pidx, pname)) =
                                self.lookup_const_param(&p.segments[0].ident.name)
                            {
                                let aid = self.alloc_hir_id();
                                self.const_generic_args
                                    .insert(aid, HirConstArg::Param(pidx, pname.clone()));
                                return HirType {
                                    id: aid,
                                    kind: HirTypeKind::Named {
                                        res: Resolution::TypeParam(pidx, pname.clone()),
                                        name: pname,
                                        args: Vec::new(),
                                    },
                                    attrs: ValidatedAttrs::default(),
                                    span: t.span,
                                };
                            }
                        }
                    }
                    self.lower_type(t)
                }
                GenericArg::Const(e) => {
                    let aid = self.alloc_hir_id();
                    let label = if let Some((pidx, pname)) = self.const_param_from_expr(e) {
                        self.const_generic_args
                            .insert(aid, HirConstArg::Param(pidx, pname.clone()));
                        pname
                    } else if let Some(cexpr) =
                        self.const_len_expr_from_ast(e).filter(const_len_has_param)
                    {
                        match crate::normalize_const_len(&cexpr) {
                            Ok(ConstLenExpr::Lit(n)) => {
                                self.const_generic_args.insert(aid, HirConstArg::Literal(n));
                                n.to_string()
                            }
                            Ok(ConstLenExpr::Param(pidx, pname)) => {
                                self.const_generic_args
                                    .insert(aid, HirConstArg::Param(pidx, pname.clone()));
                                pname
                            }
                            Ok(norm) => {
                                let label = norm.display();
                                self.array_const_exprs.insert(aid, norm);
                                label
                            }
                            Err(reason) => {
                                self.diagnostics.push(
                                    Diagnostic::error(format!("invalid const generic argument: {reason}"))
                                        .with_code("E0320")
                                        .with_primary(e.span, reason),
                                );
                                "{error}".to_owned()
                            }
                        }
                    } else {
                        let scopes = &self.scopes;
                        match self.constants.length(e, &|name| {
                            matches!(
                                scopes.iter().rev().find_map(|s| s.get(name)),
                                Some(Resolution::Local(_))
                            )
                        }) {
                            Ok(n) => {
                                self.const_generic_args.insert(aid, HirConstArg::Literal(n));
                                n.to_string()
                            }
                            Err(reason) => {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "invalid const generic argument: {reason}"
                                    ))
                                    .with_code("E0320")
                                    .with_primary(
                                        e.span,
                                        "expected integer constant or const-generic arithmetic",
                                    ),
                                );
                                "{error}".to_owned()
                            }
                        }
                    };
                    HirType {
                        id: aid,
                        kind: HirTypeKind::Named {
                            res: Resolution::Error,
                            name: label,
                            args: Vec::new(),
                        },
                        attrs: ValidatedAttrs::default(),
                        span: e.span,
                    }
                }
            })
            .collect()
    }

    pub(crate) fn lower_type_at(&mut self, ty: &TypeExpr, parameter: bool) -> HirType {
        let id = self.alloc_hir_id();
        let (kind, attrs) = match &ty.kind {
            TypeKind::Attributed { attrs, inner } => {
                let va = validate_attrs(attrs, false, &mut self.diagnostics);
                let lowered = self.lower_type(inner);
                return HirType {
                    id,
                    kind: lowered.kind,
                    attrs: va,
                    span: ty.span,
                };
            }
            TypeKind::Path(path) => {
                let segments: Vec<String> =
                    path.segments.iter().map(|s| s.ident.name.clone()).collect();
                if segments.len() == 1
                    && segments[0] == "Self"
                    && path.segments[0].generics.is_empty()
                    && !self.in_self_builtin_expansion
                {
                    if let Some(target_ast) = self.self_builtin_target.last().and_then(|t| t.clone()) {
                        self.in_self_builtin_expansion = true;
                        let expanded = self.lower_type_at(&target_ast, parameter);
                        self.in_self_builtin_expansion = false;
                        return HirType {
                            id,
                            kind: expanded.kind,
                            attrs: expanded.attrs,
                            span: ty.span,
                        };
                    }
                }
                let res = if segments.len() == 1
                    && path.segments[0].generics.len() == 1
                    && segments[0] == "mut"
                {
                    Resolution::Builtin(BuiltinSym::MutView)
                } else if segments.len() == 1
                    && path.segments[0].generics.len() == 1
                    && segments[0] == "view"
                {
                    let user_res = self.resolve_type_path(&segments, path.span);
                    if user_res == Resolution::Error {
                        Resolution::Builtin(BuiltinSym::View)
                    } else {
                        user_res
                    }
                } else if segments.len() == 1
                    && path.segments[0].generics.len() == 1
                    && segments[0] == "dyn"
                {
                    let user_res = self.resolve_type_path(&segments, path.span);
                    if user_res == Resolution::Error {
                        Resolution::Builtin(BuiltinSym::DynTrait)
                    } else {
                        user_res
                    }
                } else if segments.len() == 1
                    && path.segments[0].generics.len() == 1
                    && segments[0] == "stored"
                {
                    let user_res = self.resolve_type_path(&segments, path.span);
                    if user_res == Resolution::Error {
                        Resolution::Builtin(BuiltinSym::Stored)
                    } else {
                        user_res
                    }
                } else if segments.len() == 1
                    && path.segments[0].generics.len() == 1
                    && matches!(segments[0].as_str(), "Fn" | "FnMut" | "FnOnce")
                {
                    let sym = match segments[0].as_str() {
                        "Fn" => BuiltinSym::ClosureFn,
                        "FnMut" => BuiltinSym::ClosureFnMut,
                        _ => BuiltinSym::ClosureFnOnce,
                    };
                    Resolution::Builtin(sym)
                } else {
                    self.resolve_type_path(&segments, path.span)
                };
                let args: Vec<HirType> = path
                    .segments
                    .last()
                    .map(|s| {
                        self.lower_generic_args(
                            &s.generics,
                            res == Resolution::Builtin(BuiltinSym::Columns),
                        )
                    })
                    .unwrap_or_default();
                if let Resolution::Def(id) = &res {
                    if let Some(&arity) = self.enum_arity.get(id) {
                        if args.len() != arity {
                            let name = &self.defs[id.0 as usize].name;
                            self.diagnostics.push(Diagnostic::error(format!(
                                "enum `{name}` expects {arity} type argument(s), found {}", args.len()))
                                .with_code("E0309").with_primary(ty.span, "incorrect type argument count"));
                        }
                    }
                }
                self.has_secrets |= res == Resolution::Builtin(BuiltinSym::Secret);
                if let Resolution::Builtin(BuiltinSym::GpuResource(resource)) = &res {
                    use crate::GpuResource::{Texture2d, TextureCube};
                    self.has_shader_operations = true;
                    let valid = match resource {
                        Texture2d | TextureCube => matches!(args.as_slice(), [HirType {
                            kind: HirTypeKind::Named {
                                res: Resolution::Builtin(BuiltinSym::F32), args, ..
                            }, ..
                        }] if args.is_empty()),
                        _ => args.is_empty(),
                    };
                    if !parameter || !valid || path.segments.last().is_some_and(|s| s.generics.len() != args.len()) {
                        self.diagnostics.push(Diagnostic::error(
                            "GPU resources require a direct shader parameter with a supported type")
                            .with_code("E0330").with_primary(ty.span, format!("expected `{}`", resource.spelling())));
                    }
                }
                if res == Resolution::Builtin(BuiltinSym::Range) && args.len() != 1 {
                    self.diagnostics.push(Diagnostic::error("Range expects one integer type")
                        .with_code("E0309").with_primary(ty.span, "write Range<T>"));
                }
                let name = match &res {
                    Resolution::Def(id) => self.defs[id.0 as usize].name.clone(),
                    _ => segments.join("."),
                };
                (HirTypeKind::Named { res, name, args }, ValidatedAttrs::default())
            }
            TypeKind::Tuple(elems) => (
                HirTypeKind::Tuple(elems.iter().map(|t| self.lower_type(t)).collect()),
                ValidatedAttrs::default(),
            ),
            TypeKind::Array { elem, len } => {
                let const_len = self.lower_const_array_len(id, len);
                (
                    HirTypeKind::Array {
                        elem: Box::new(self.lower_type(elem)),
                        len: const_len,
                    },
                    ValidatedAttrs::default(),
                )
            }
            TypeKind::Slice(elem) => (
                HirTypeKind::Slice(Box::new(self.lower_type(elem))),
                ValidatedAttrs::default(),
            ),
            TypeKind::Fn { params, ret, needs } => {
                let ps = params
                    .iter()
                    .map(|p| (p.mode, self.lower_type(&p.ty)))
                    .collect();
                let rt = ret
                    .as_ref()
                    .map(|r| self.lower_type(r))
                    .unwrap_or_else(|| HirType {
                        id: self.alloc_hir_id(),
                        kind: HirTypeKind::Tuple(Vec::new()),
                        attrs: ValidatedAttrs::default(),
                        span: ty.span,
                    });
                let ns = needs
                    .as_ref()
                    .map(|n| {
                        n.capabilities
                            .iter()
                            .filter_map(|p| p.segments.first().map(|s| s.ident.name.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                (
                    HirTypeKind::Fn {
                        params: ps,
                        ret: Box::new(rt),
                        needs: ns,
                    },
                    ValidatedAttrs::default(),
                )
            }
            TypeKind::Refined { base, .. } => {
                let lowered = self.lower_type(base);
                (lowered.kind, lowered.attrs)
            }
            TypeKind::Infer => (HirTypeKind::Infer, ValidatedAttrs::default()),
            TypeKind::Error => (HirTypeKind::Error, ValidatedAttrs::default()),
        };

        HirType {
            id,
            kind,
            attrs,
            span: ty.span,
        }
    }
}
