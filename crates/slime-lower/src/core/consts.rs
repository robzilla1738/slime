use super::*;

impl<'a> MirLowerCtx<'a> {
    pub(crate) fn lower_literal(&mut self, lit: &Literal, id: HirId, span: SrcSpan, negated: bool) -> ConstValue {
        let ty = self.check.expr_types.get(&id).unwrap_or(&Ty::Error);
        match lit {
            Literal::Bool(b) => ConstValue::Bool(*b),
            Literal::Int { text, suffix, base } => {
                let kind = match ty {
                    Ty::Int(t) => *t,
                    _ => suffix.as_deref().and_then(IntTy::from_suffix).unwrap_or(IntTy::I32),
                };
                // Parse the unsigned magnitude and apply the sign before
                // conversion, so -2^63 never needs a positive i64 temporary.
                let magnitude = u64::from_str_radix(&text.replace('_', ""), base.radix()).ok();
                if magnitude == Some(0) {
                    match ty {
                        Ty::Float(FloatTy::F16) => return ConstValue::U32(if negated { 0x8000 } else { 0 }),
                        Ty::Float(FloatTy::Bf16) => return ConstValue::U32(if negated { 0x8000 } else { 0 }),
                        Ty::Float(FloatTy::F32) => return ConstValue::F32(if negated { -0.0 } else { 0.0 }),
                        Ty::Float(FloatTy::F64) => return ConstValue::F64(if negated { -0.0 } else { 0.0 }),
                        _ => {}
                    }
                }
                let value = magnitude.and_then(|m| {
                    let n = if negated { -i128::from(m) } else { i128::from(m) };
                    Some(match kind {
                        IntTy::Isize if self.check.pointer_width == PointerWidth::W64 => ConstValue::I64(i64::try_from(n).ok()?),
                        IntTy::Usize if self.check.pointer_width == PointerWidth::W64 => ConstValue::U64(u64::try_from(n).ok()?),
                        IntTy::I8 => ConstValue::I32(i8::try_from(n).ok()?.into()),
                        IntTy::I16 => ConstValue::I32(i16::try_from(n).ok()?.into()),
                        IntTy::I32 | IntTy::Isize => ConstValue::I32(i32::try_from(n).ok()?),
                        IntTy::I64 => ConstValue::I64(i64::try_from(n).ok()?),
                        IntTy::U8 => ConstValue::U32(u8::try_from(n).ok()?.into()),
                        IntTy::U16 => ConstValue::U32(u16::try_from(n).ok()?.into()),
                        IntTy::U32 | IntTy::Usize => ConstValue::U32(u32::try_from(n).ok()?),
                        IntTy::U64 => ConstValue::U64(u64::try_from(n).ok()?),
                        IntTy::I128 | IntTy::U128 => return None,
                    })
                });
                value.unwrap_or_else(|| {
                    self.diagnostics.push(
                        Diagnostic::error(format!("integer literal out of range for `{}`", kind.as_str()))
                            .with_code("E0319").with_primary(span, "cannot lower integer literal"),
                    );
                    ConstValue::Unit
                })
            }
            Literal::Float { text, suffix } => {
                let clean = text.replace('_', "");
                if matches!(suffix.as_deref(), Some("f16" | "bf16"))
                    || matches!(ty, Ty::Float(FloatTy::F16 | FloatTy::Bf16))
                {
                    let is_bf16 = suffix.as_deref() == Some("bf16")
                        || matches!(ty, Ty::Float(FloatTy::Bf16));
                    let value = clean.parse::<f64>().unwrap_or(0.0);
                    let signed = if negated { -value } else { value };
                    ConstValue::U32(numeric::half_float::f64_to_half_bits(signed, is_bf16))
                } else if suffix.as_deref() == Some("f64") || matches!(ty, Ty::Float(FloatTy::F64)) {
                    let value = clean.parse::<f64>().unwrap_or(0.0);
                    ConstValue::F64(if negated { -value } else { value })
                } else {
                    let value = clean.parse::<f32>().unwrap_or(0.0);
                    ConstValue::F32(if negated { -value } else { value })
                }
            }
            Literal::Char(c) => ConstValue::U32(*c as u32),
            Literal::String(_) | Literal::RawString { .. } => {
                self.diagnostics.push(Diagnostic::error("a string cannot be used as a scalar bound")
                    .with_code("E0323").with_primary(span, "expected a scalar"));
                ConstValue::Unit
            }
        }
    }

    pub(crate) fn integer_constant(&mut self, did: DefId) -> Option<ConstValue> {
        let did = self.resolve_active_def(did);
        let c = self.hir.consts.get(&did)?;
        let n = c.integer?;
        Some(match self.lower_hir_type(&c.ty) {
            Type::I32 => ConstValue::I32(n as i32),
            Type::I64 => ConstValue::I64(n as i64),
            Type::U32 => ConstValue::U32(n as u32),
            Type::U64 => ConstValue::U64(n as u64),
            _ => return None,
        })
    }

    pub(crate) fn lower_constant(&mut self, bc: &mut BodyCtx, did: DefId) -> Operand {
        let did = self.resolve_active_def(did);
        if self.hir.consts.get(&did).is_some_and(|c| c.is_once) {
            let getter = self.ensure_once_getter(did);
            let span = Self::mir_span(self.hir.consts[&did].span);
            return self.emit_direct_call(bc, getter, Vec::new(), span);
        }
        if let Some(value) = self.integer_constant(did) {
            return Operand::Const(value);
        }
        let value = self.hir.consts[&did].value.as_ref().expect("validated constant initializer");
        self.lower_expr(bc, value)
    }

    pub(crate) fn pattern_bound(&mut self, bc: &mut BodyCtx, bound: &HirPattern) -> Operand {
        match &bound.kind {
            HirPatternKind::Literal { lit, negated } => {
                Operand::Const(self.lower_literal(lit, bound.id, bound.span, *negated))
            }
            HirPatternKind::Path(Resolution::Def(did), _) if self.hir.consts.contains_key(did) => {
                self.lower_constant(bc, *did)
            }
            _ => {
                self.diagnostics.push(
                    Diagnostic::error("range patterns require numeric bounds")
                        .with_code("E0301").with_primary(bound.span, "expected a numeric constant"),
                );
                Operand::Const(ConstValue::Unit)
            }
        }
    }

    pub(crate) fn eval_const_value(&mut self, expr: &HirExpr) -> Option<ConstValue> {
        match &expr.kind {
            HirExprKind::Literal(l) => Some(self.lower_literal(l, expr.id, expr.span, false)),
            HirExprKind::Path { res: Resolution::Def(did), .. } => self.integer_constant(*did)
                .or_else(|| {
                    let active = self.resolve_active_def(*did);
                    let c = self.hir.consts.get(&active)?;
                    if c.is_once {
                        return None;
                    }
                    self.eval_const_value(c.value.as_ref()?)
                }),
            HirExprKind::Unary { op: UnaryOp::Neg, expr: inner } => {
                if let HirExprKind::Literal(l @ Literal::Int { .. }) = &inner.kind {
                    return Some(self.lower_literal(l, inner.id, expr.span, true));
                }
                match self.eval_const_value(inner)? {
                    ConstValue::I32(v) => v.checked_neg().map(ConstValue::I32),
                    ConstValue::I64(v) => v.checked_neg().map(ConstValue::I64),
                    ConstValue::F32(v) => Some(ConstValue::F32(-v)),
                    ConstValue::F64(v) => Some(ConstValue::F64(-v)),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}
