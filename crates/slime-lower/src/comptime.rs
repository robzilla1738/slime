//! Pure, fuel-bounded `comptime for` schema reflection unroller (`T09`).
//! Unrolls `T.fields` and `T.variants` directly during monomorphization into ordinary MIR.
use super::*;

pub(super) const COMPTIME_FUEL: usize = 1024;

#[derive(Clone, Debug)]
pub(super) enum ComptimeValue {
    Field {
        name: String,
        ty_name: String,
        element_ty: String,
        index: usize,
        attrs: Vec<String>,
        is_copy: bool,
        is_struct: bool,
        is_enum: bool,
        is_option: bool,
        is_vector: bool,
        is_array: bool,
    },
    Variant {
        ty: Ty,
        name: String,
        index: u32,
        field_count: usize,
        attrs: Vec<String>,
    },
}

fn collect_attrs(attrs: &slime_hir::ValidatedAttrs) -> Vec<String> {
    let mut out = Vec::new();
    if attrs.is_copy { out.push("copy".to_owned()); }
    if attrs.is_linear { out.push("linear".to_owned()); }
    if attrs.is_world { out.push("world".to_owned()); }
    if attrs.is_no_alloc { out.push("no_alloc".to_owned()); }
    if attrs.is_fast_math { out.push("fast_math".to_owned()); }
    if attrs.is_on_cancel { out.push("on_cancel".to_owned()); }
    if attrs.is_uniform { out.push("uniform".to_owned()); }
    for d in &attrs.derives {
        out.push(format!("derive({d})"));
    }
    out
}

impl MirLowerCtx<'_> {
    pub(super) fn lower_comptime_for(
        &mut self,
        bc: &mut BodyCtx,
        binder: slime_hir::LocalId,
        target: &HirType,
        kind: slime_syntax::ast::ReflectKind,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        let raw_target = slime_check::resolve_hir_type(self.hir, target);
        let concrete_target = slime_check::ty::subst_ty(&raw_target, &self.type_args);
        let Ty::Named(did, ref t_args) = concrete_target else {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "comptime reflection requires a concrete struct or enum, found `{}`",
                    concrete_target.display(self.hir)
                ))
                .with_code("E0313")
                .with_primary(target.span, "cannot reflect this type"),
            );
            return Operand::Const(ConstValue::Unit);
        };

        let items: Vec<ComptimeValue> = match kind {
            slime_syntax::ast::ReflectKind::Fields => {
                let Some(s) = self.hir.structs.get(&did) else {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`.fields` requires a struct, found `{}`",
                            concrete_target.display(self.hir)
                        ))
                        .with_code("E0313")
                        .with_primary(target.span, "not a struct"),
                    );
                    return Operand::Const(ConstValue::Unit);
                };
                s.fields
                    .iter()
                    .enumerate()
                    .map(|(index, f)| {
                        let fty = slime_check::ty::subst_ty(
                            &slime_check::resolve_hir_type(self.hir, &f.ty),
                            t_args,
                        );
                        let (is_struct, is_enum) = match &fty {
                            Ty::Named(fd, _) => (
                                self.hir.structs.contains_key(fd),
                                self.hir.enums.contains_key(fd),
                            ),
                            _ => (false, false),
                        };
                        ComptimeValue::Field {
                            name: f.name.clone(),
                            ty_name: fty.display(self.hir),
                            element_ty: match &fty {
                                Ty::VecList(t) | Ty::Option(t) | Ty::Array(t, _) | Ty::Slice(t) => t.display(self.hir),
                                _ => String::new(),
                            },
                            is_option: matches!(fty, Ty::Option(_)),
                            is_vector: matches!(fty, Ty::VecList(_)),
                            is_array: matches!(fty, Ty::Array(..)),
                            is_copy: fty.is_copy(self.hir),
                            is_struct,
                            is_enum,
                            index,
                            attrs: collect_attrs(&f.attrs),
                        }
                    })
                    .collect()
            }
            slime_syntax::ast::ReflectKind::Variants => {
                let Some(e) = self.hir.enums.get(&did) else {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`.variants` requires an enum, found `{}`",
                            concrete_target.display(self.hir)
                        ))
                        .with_code("E0313")
                        .with_primary(target.span, "not an enum"),
                    );
                    return Operand::Const(ConstValue::Unit);
                };
                e.variants
                    .iter()
                    .enumerate()
                    .map(|(index, v)| {
                        let field_count = match &v.kind {
                            HirVariantKind::Unit => 0,
                            HirVariantKind::Tuple(ts) => ts.len(),
                            HirVariantKind::Struct(fs) => fs.len(),
                        };
                        ComptimeValue::Variant {
                            ty: concrete_target.clone(),
                            name: v.name.clone(),
                            index: index as u32,
                            field_count,
                            attrs: Vec::new(),
                        }
                    })
                    .collect()
            }
        };

        self.comptime_fuel_used = self.comptime_fuel_used.saturating_add(items.len());
        if self.comptime_fuel_used > COMPTIME_FUEL {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "comptime reflection exceeded fuel limit ({COMPTIME_FUEL} steps)"
                ))
                .with_code("E0313")
                .with_primary(target.span, "too many reflected fields/variants"),
            );
            return Operand::Const(ConstValue::Unit);
        }

        let _ = span;
        let prev = self.comptime_bindings.remove(&binder);
        for item in items {
            self.comptime_bindings.insert(binder, item);
            let _ = self.lower_block(bc, body);
            if bc.terminated {
                break;
            }
        }
        if let Some(old) = prev {
            self.comptime_bindings.insert(binder, old);
        } else {
            self.comptime_bindings.remove(&binder);
        }
        Operand::Const(ConstValue::Unit)
    }

    pub(super) fn comptime_field_value(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        prop: &str,
        span: MirSpan,
    ) -> Option<Operand> {
        let HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } = &base.kind
        else {
            return None;
        };
        let info = self.comptime_bindings.get(lid)?.clone();
        match (info, prop) {
            (ComptimeValue::Field { name, .. }, "name")
            | (ComptimeValue::Variant { name, .. }, "name") => {
                Some(bc.value(text_type(), Rvalue::StaticBytes(name.into_bytes()), span))
            }
            (ComptimeValue::Field { element_ty, .. }, "element_ty") => {
                Some(bc.value(text_type(), Rvalue::StaticBytes(element_ty.into_bytes()), span))
            }
            (ComptimeValue::Field { ty_name, .. }, "ty") => {
                Some(bc.value(text_type(), Rvalue::StaticBytes(ty_name.into_bytes()), span))
            }
            (ComptimeValue::Field { index, .. }, "index") => Some(Operand::Const(self.usize_const(index))),
            (ComptimeValue::Variant { index, .. }, "index") => Some(Operand::Const(ConstValue::U32(index))),
            (ComptimeValue::Variant { field_count, .. }, "field_count") => {
                Some(Operand::Const(self.usize_const(field_count)))
            }
            (ComptimeValue::Field { is_copy, .. }, "is_copy") => Some(Operand::Const(ConstValue::Bool(is_copy))),
            (ComptimeValue::Field { is_struct, .. }, "is_struct") => Some(Operand::Const(ConstValue::Bool(is_struct))),
            (ComptimeValue::Field { is_enum, .. }, "is_enum") => Some(Operand::Const(ConstValue::Bool(is_enum))),
            (ComptimeValue::Field { is_option, .. }, "is_option") => Some(Operand::Const(ConstValue::Bool(is_option))),
            (ComptimeValue::Field { is_vector, .. }, "is_vector") => Some(Operand::Const(ConstValue::Bool(is_vector))),
            (ComptimeValue::Field { is_array, .. }, "is_array") => Some(Operand::Const(ConstValue::Bool(is_array))),
            (ComptimeValue::Field { attrs, .. }, "attrs") => {
                let ops: Vec<Operand> = attrs
                    .into_iter()
                    .map(|a| bc.value(text_type(), Rvalue::StaticBytes(a.into_bytes()), span))
                    .collect();
                let n = ops.len() as u32;
                let arr_ty = Type::Array(Box::new(text_type()), n);
                let arr = bc.new_temp(arr_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(arr),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Array(text_type()),
                        operands: ops,
                    },
                    span,
                });
                let slice_ty = Type::Slice {
                    mutable: false,
                    elem: Box::new(text_type()),
                };
                Some(bc.value(
                    slice_ty,
                    Rvalue::Subslice {
                        place: Place::local(arr),
                        start: Operand::Const(ConstValue::U64(0)),
                        end: Operand::Const(ConstValue::U64(u64::from(n))),
                        mutable: false,
                    },
                    span,
                ))
            }
            _ => None,
        }
    }

    pub(super) fn comptime_variant_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        let HirExprKind::Path { res: Resolution::Local(lid), .. } = &base.kind else {
            return None;
        };
        let ComptimeValue::Variant { ty, index, field_count, .. } =
            self.comptime_bindings.get(lid)?.clone() else { return None };
        match method {
            "matches" if args.len() == 1 => {
                let value = &args[0].value;
                if self.effective_expr_ty(value).as_ref() != Some(&ty) {
                    self.diagnostics.push(
                        Diagnostic::error("variant descriptor and value must have the same enum type")
                            .with_code("E0313")
                            .with_primary(value.span, "different enum"),
                    );
                    return Some(Operand::Const(ConstValue::Bool(false)));
                }
                let place = self.place_for_access(bc, value, false).unwrap_or_else(|| {
                    let op = self.lower_expr(bc, value);
                    let tmp = bc.new_temp(self.lower_checked_ty(&ty), span);
                    bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(op), span });
                    Place::local(tmp)
                });
                let tag = bc.value(Type::U32, Rvalue::EnumTag(place), span);
                Some(bc.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Eq, lhs: tag, rhs: Operand::Const(ConstValue::U32(index)),
                }, span))
            }
            "make_unit" if args.is_empty() => {
                let Type::Enum(id) = self.lower_checked_ty(&ty) else { return None };
                let Type::Enum(option) = self.lower_checked_ty(&Ty::Option(Box::new(ty))) else { return None };
                let mut operands = Vec::new();
                if field_count == 0 {
                    let unit = bc.new_temp(Type::Enum(id), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(unit),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: id, variant: index },
                            operands: vec![],
                        },
                        span,
                    });
                    operands.push(self.read_place_op(&bc.func, Place::local(unit)));
                }
                let result = bc.new_temp(Type::Enum(option), span);
                bc.emit(Statement::Assign {
                    place: Place::local(result),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: option, variant: u32::from(field_count == 0) },
                        operands,
                    },
                    span,
                });
                Some(self.read_place_op(&bc.func, Place::local(result)))
            }
            _ => None,
        }
    }

    pub(super) fn comptime_has_attr(
        &mut self,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
    ) -> Option<Operand> {
        if method != "has_attr" || args.len() != 1 {
            return None;
        }
        let HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } = &base.kind
        else {
            return None;
        };
        let attrs = match self.comptime_bindings.get(lid)? {
            ComptimeValue::Field { attrs, .. } | ComptimeValue::Variant { attrs, .. } => attrs,
        };
        let want = match &args[0].value.kind {
            HirExprKind::Literal(Literal::String(s) | Literal::RawString { value: s, .. }) => {
                s.as_str()
            }
            _ => return Some(Operand::Const(ConstValue::Bool(false))),
        };
        Some(Operand::Const(ConstValue::Bool(
            attrs.iter().any(|a| a == want),
        )))
    }

    // Field projections acquire concrete types only during unrolling. Check
    // the bounds skipped when inference still had a projection placeholder.
    pub(super) fn reflected_bounds_ok(
        &mut self,
        param: &slime_hir::HirGenericParam,
        ty: &Ty,
        span: SrcSpan,
    ) -> bool {
        for bound in &param.bounds {
            let trait_id = self.hir.symbols.get(bound).filter(|id| self.hir.traits.contains_key(id));
            let satisfied = if let Some(id) = trait_id {
                matches!(ty, Ty::Named(target, _) if self.hir.trait_impls_by_pair.contains_key(&(*target, *id)))
            } else {
                match bound.as_str() {
                    "Copy" => ty.is_copy(self.hir),
                    "Ord" => matches!(ty, Ty::Int(_) | Ty::Bool),
                    _ => true,
                }
            };
            if !satisfied {
                let name = ty.display(self.hir);
                self.diagnostics.push(
                    Diagnostic::error(format!("reflected type `{name}` does not implement `{bound}`"))
                        .with_code("E0318")
                        .with_primary(span, format!("requires `{bound}` for `{name}`"))
                        .with_secondary(param.span, "bound required here"),
                );
                return false;
            }
        }
        true
    }

    pub(super) fn resolve_comptime_proj(
        &self,
        base: &HirExpr,
        field_local: slime_hir::LocalId,
    ) -> Option<(usize, Ty)> {
        let ComptimeValue::Field { name, .. } = self.comptime_bindings.get(&field_local)? else {
            return None;
        };
        let raw_base = self.check.expr_types.get(&base.id)?;
        let base_ty = slime_check::ty::subst_ty(raw_base, &self.type_args);
        let unwrapped = match &base_ty {
            Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
            other => other,
        };
        let Ty::Named(did, args) = unwrapped else {
            return None;
        };
        let s = self.hir.structs.get(did)?;
        let idx = s.fields.iter().position(|f| f.name == *name)?;
        let fty = slime_check::ty::subst_ty(
            &slime_check::resolve_hir_type(self.hir, &s.fields[idx].ty),
            args,
        );
        Some((idx, fty))
    }

    pub(super) fn lower_comptime_proj_read(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        field_local: slime_hir::LocalId,
        span: MirSpan,
    ) -> Operand {
        let Some((idx, _)) = self.resolve_comptime_proj(base, field_local) else {
            return Operand::Const(ConstValue::Unit);
        };
        let Some(place) = self.place_for_access(bc, base, false) else {
            let val = self.lower_expr(bc, base);
            let ty = self.operand_ty(&bc.func, &val);
            let tmp = bc.new_temp(ty, span);
            bc.emit(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::Use(val),
                span,
            });
            return self.read_place_op(&bc.func, Place::local(tmp).field(idx as u32));
        };
        self.read_place_op(&bc.func, place.field(idx as u32))
    }

    pub(super) fn eval_comptime_bool(&self, expr: &HirExpr) -> Option<bool> {
        if self.comptime_bindings.is_empty() {
            return None;
        }
        match &expr.kind {
            HirExprKind::Literal(Literal::Bool(b)) => Some(*b),
            HirExprKind::Unary {
                op: UnaryOp::Not,
                expr: inner,
            } => self.eval_comptime_bool(inner).map(|b| !b),
            HirExprKind::Binary {
                op: BinaryOp::And,
                lhs,
                rhs,
            } => Some(self.eval_comptime_bool(lhs)? && self.eval_comptime_bool(rhs)?),
            HirExprKind::Binary {
                op: BinaryOp::Or,
                lhs,
                rhs,
            } => Some(self.eval_comptime_bool(lhs)? || self.eval_comptime_bool(rhs)?),
            HirExprKind::Binary {
                op: op @ (BinaryOp::Eq | BinaryOp::Ne),
                lhs,
                rhs,
            } => {
                let l = self.eval_comptime_str(lhs)?;
                let r = self.eval_comptime_str(rhs)?;
                Some(if *op == BinaryOp::Eq { l == r } else { l != r })
            }
            HirExprKind::Field { base, field, .. } => {
                let HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } = &base.kind
                else {
                    return None;
                };
                match (self.comptime_bindings.get(lid)?, field.as_str()) {
                    (ComptimeValue::Field { is_copy, .. }, "is_copy") => Some(*is_copy),
                    (ComptimeValue::Field { is_struct, .. }, "is_struct") => Some(*is_struct),
                    (ComptimeValue::Field { is_enum, .. }, "is_enum") => Some(*is_enum),
                    (ComptimeValue::Field { is_option, .. }, "is_option") => Some(*is_option),
                    (ComptimeValue::Field { is_vector, .. }, "is_vector") => Some(*is_vector),
                    (ComptimeValue::Field { is_array, .. }, "is_array") => Some(*is_array),
                    _ => None,
                }
            }
            HirExprKind::MethodCall {
                base, method, args, ..
            } if method == "has_attr" && args.len() == 1 => {
                let HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } = &base.kind
                else {
                    return None;
                };
                let want = self.eval_comptime_str(&args[0].value)?;
                let attrs = match self.comptime_bindings.get(lid)? {
                    ComptimeValue::Field { attrs, .. } | ComptimeValue::Variant { attrs, .. } => attrs,
                };
                Some(attrs.iter().any(|a| a == &want))
            }
            _ => None,
        }
    }

    fn eval_comptime_str(&self, expr: &HirExpr) -> Option<String> {
        match &expr.kind {
            HirExprKind::Literal(Literal::String(s) | Literal::RawString { value: s, .. }) => {
                Some(s.clone())
            }
            HirExprKind::Field { base, field, .. } => {
                let HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } = &base.kind
                else {
                    return None;
                };
                match (self.comptime_bindings.get(lid)?, field.as_str()) {
                    (ComptimeValue::Field { name, .. }, "name")
                    | (ComptimeValue::Variant { name, .. }, "name") => Some(name.clone()),
                    (ComptimeValue::Field { element_ty, .. }, "element_ty") => Some(element_ty.clone()),
                    (ComptimeValue::Field { ty_name, .. }, "ty") => Some(ty_name.clone()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(super) fn effective_expr_ty(&self, expr: &HirExpr) -> Option<Ty> {
        let raw = self.check.expr_types.get(&expr.id)?;
        let ty = slime_check::ty::subst_ty(raw, &self.type_args);
        if ty == Ty::ComptimeProj {
            if let HirExprKind::FieldProject {
                base, field_local, ..
            } = &expr.kind
            {
                return self.resolve_comptime_proj(base, *field_local).map(|(_, t)| t);
            }
        }
        Some(ty)
    }

    pub(super) fn usize_const(&self, n: usize) -> ConstValue {
        match self.check.pointer_width {
            PointerWidth::W32 => ConstValue::U32(n as u32),
            PointerWidth::W64 => ConstValue::U64(n as u64),
        }
    }
}
