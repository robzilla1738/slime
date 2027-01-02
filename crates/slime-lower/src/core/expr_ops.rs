use super::*;

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn lower_shorthand(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        name: &str,
        args: Option<&[HirCallArg]>,
        span: MirSpan,
    ) -> Operand {
        let Some(chk_ty) = self.check.expr_types.get(&expr.id).cloned() else {
            return Operand::Const(ConstValue::Unit);
        };
        let (eid, vidx) = match chk_ty {
            Ty::Int(IntTy::U16) if args.is_none() => {
                return match slime_check::ty::input_key_code(name) {
                    Some(code) => Operand::Const(ConstValue::U32(u32::from(code))),
                    None => self.unsupported_value(span, "unknown input key"),
                };
            }
            Ty::Named(enum_did, args) => {
                let Some(eid) = self.enum_instance(enum_did, &args) else {
                    return self.unsupported_value(span, "missing concrete enum type");
                };
                let vidx = self.hir.enums[&enum_did]
                    .variants
                    .iter()
                    .position(|v| v.name == name)
                    .unwrap_or(0) as u32;
                (eid, vidx)
            }
            Ty::Option(inner) => {
                let inner_ty = self.lower_checked_ty(&inner);
                let eid = self.ensure_option_enum(inner_ty);
                let vidx = if name == "Some" { 1u32 } else { 0u32 };
                (eid, vidx)
            }
            Ty::Result(ok, err) => {
                let ok_ty = self.lower_checked_ty(&ok);
                let err_ty = self.lower_checked_ty(&err);
                let eid = self.ensure_result_enum(ok_ty, err_ty);
                let vidx = if name == "Err" { 1u32 } else { 0u32 };
                (eid, vidx)
            }
            _ => return Operand::Const(ConstValue::Unit),
        };
        self.lower_enum_payload(bc, eid, vidx, args.unwrap_or_default(), span)
    }

    // Shorthand and qualified constructors must coerce to the same
    // instantiated payload while retaining left-to-right evaluation.
    pub(crate) fn lower_enum_payload(
        &mut self,
        bc: &mut BodyCtx,
        eid: EnumId,
        vidx: u32,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let types = self.module.enums[eid.index()].variants[vidx as usize].payload.clone();
        if types.len() != args.len() {
            return self.unsupported_value(span, "enum constructor payload count mismatch");
        }
        let values = args.iter().map(|arg| &arg.value);
        let operands = self.lower_ordered_values(bc, values, Some(&types));
        let tmp = bc.new_temp(Type::Enum(eid), span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum {
                    enum_id: eid,
                    variant: vidx,
                },
                operands,
            },
            span,
        });
        self.read_place_op(&bc.func, Place::local(tmp))
    }

    pub(crate) fn lower_tuple_expr(
        &mut self,
        bc: &mut BodyCtx,
        elems: &[HirExpr],
        span: MirSpan,
    ) -> Operand {
        if elems.is_empty() {
            return Operand::Const(ConstValue::Unit);
        }
        let ops = self.lower_ordered_values(bc, elems.iter(), None);
        let tys: Vec<Type> = ops.iter().map(|o| self.operand_ty(&bc.func, o)).collect();
        let tmp = bc.new_temp(Type::Tuple(tys), span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: ops,
            },
            span,
        });
        self.read_place_op(&bc.func, Place::local(tmp))
    }

    pub(crate) fn lower_array_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        elems: &[HirExpr],
        span: MirSpan,
    ) -> Operand {
        if self.check.is_coerced_vec_literal(expr.id) {
            let elem_chk = match self.check.expr_types.get(&expr.id).cloned() {
                Some(Ty::VecList(inner)) => slime_check::ty::subst_ty(&inner, &self.type_args),
                _ => return Operand::Const(ConstValue::Unit),
            };
            let (etid, tid) = self.buffer_type(&Ty::VecList(Box::new(elem_chk)));
            let cap = Operand::Const(ConstValue::U32(elems.len().max(1) as u32));
            let tmp = bc.new_temp(Type::Table(etid), span);
            bc.emit(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::TableNew { table_id: tid, capacity: cap },
                span,
            });
            for e in elems {
                let v = self.lower_expr(bc, e);
                t10::mark_moved_expr(bc, e);
                let _ = bc.value(
                    Type::Handle(tid),
                    Rvalue::TableInsert { table: Place::local(tmp), value: v },
                    span,
                );
            }
            return Operand::Move(Place::local(tmp));
        }
        let ops = self.lower_ordered_values(bc, elems.iter(), None);
        let ety = if let Some(first) = ops.first() {
            self.operand_ty(&bc.func, first)
        } else if let Some(Ty::Array(inner, _) | Ty::Slice(inner)) =
            self.check.expr_types.get(&expr.id).cloned()
        {
            self.lower_checked_ty(&inner)
        } else {
            Type::I32
        };
        let arr_ty = Type::Array(Box::new(ety.clone()), ops.len() as u32);
        let tmp = bc.new_temp(arr_ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Array(ety),
                operands: ops,
            },
            span,
        });
        self.read_place_op(&bc.func, Place::local(tmp))
    }

    pub(crate) fn lower_array_repeat(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        value: &HirExpr,
        const_len: Option<usize>,
        span: MirSpan,
    ) -> Operand {
        let v = self.lower_expr(bc, value);
        let ety = self.operand_ty(&bc.func, &v);
        let len = const_len
            .or_else(|| {
                if let Some((idx, _)) = self.hir.array_const_params.get(&expr.id) {
                    return match self.type_args.get(*idx as usize) {
                        Some(Ty::ConstVal(k)) => Some(*k),
                        _ => None,
                    };
                }
                let cexpr = self.hir.array_const_exprs.get(&expr.id)?;
                match cexpr.eval(&|idx| match self.type_args.get(idx as usize) {
                    Some(Ty::ConstVal(k)) => Some(*k),
                    _ => None,
                }) {
                    Ok(Some(k)) => Some(k),
                    Ok(None) => None,
                    Err(reason) => {
                        self.diagnostics.push(
                            Diagnostic::error(format!("invalid array length `{}`: {reason}", cexpr.display()))
                                .with_code("E0320"),
                        );
                        None
                    }
                }
            })
            .unwrap_or(0);
        let ops = vec![v; len];
        let tmp = bc.new_temp(Type::Array(Box::new(ety.clone()), len as u32), span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Array(ety),
                operands: ops,
            },
            span,
        });
        self.read_place_op(&bc.func, Place::local(tmp))
    }

    pub(crate) fn lower_struct_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        res: &Resolution,
        fields: &[(String, HirExpr, SrcSpan)],
        rest: Option<&HirExpr>,
        span: MirSpan,
    ) -> Operand {
        match res {
            Resolution::Def(did) => {
                let sid = if let Some(&sid) = self.struct_map.get(did) {
                    sid
                } else if let Some(Ty::Named(id, args)) = self.check.expr_types.get(&expr.id) {
                    let Type::Struct(sid) = self.specialize_struct(*id, args) else {
                        return Operand::Const(ConstValue::Unit);
                    };
                    sid
                } else {
                    return self.unsupported_value(span, "missing concrete struct type");
                };
                let declared = self.hir.structs[did].fields.clone();
                let ops = self.named_operands(bc, &declared, fields, AggregateKind::Struct(sid), rest);
                if bc.terminated { return Operand::Const(ConstValue::Unit); }
                let tmp = bc.new_temp(Type::Struct(sid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Struct(sid),
                        operands: ops,
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            Resolution::Variant(enum_did, vidx) => {
                let Some(eid) = self.enum_for_expr(expr.id) else {
                    return self.unsupported_value(span, "missing concrete enum type");
                };
                let ops = match &self.hir.enums[enum_did].variants[*vidx].kind {
                    HirVariantKind::Struct(declared) => self.named_operands(
                        bc, &declared.clone(), fields, AggregateKind::Enum { enum_id: eid, variant: *vidx as u32 }, rest,
                    ),
                    _ => Vec::new(),
                };
                if bc.terminated { return Operand::Const(ConstValue::Unit); }
                let tmp = bc.new_temp(Type::Enum(eid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum {
                            enum_id: eid,
                            variant: *vidx as u32,
                        },
                        operands: ops,
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            _ => self.unsupported_value(span, "unsupported record constructor"),
        }
    }

    pub(crate) fn lower_unary_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        op: &UnaryOp,
        inner: &HirExpr,
        span: MirSpan,
    ) -> Operand {
        if *op == UnaryOp::Neg {
            if let Some(v) = self.lower_op_trait_call(bc, expr.id, inner, &[], "neg", span) {
                return v;
            }
        }
        if let (UnaryOp::Neg, HirExprKind::Literal(lit @ Literal::Int { text, base, suffix })) = (op, &inner.kind) {
            let ty = self.check.expr_types.get(&inner.id).cloned().unwrap_or(Ty::Error);
            if matches!(ty, Ty::Int(IntTy::I128 | IntTy::U128))
                || matches!(suffix.as_deref(), Some("i128" | "u128"))
            {
                let mag = u128::from_str_radix(&text.replace('_', ""), base.radix()).unwrap_or(0);
                let bits = 0u128.wrapping_sub(mag);
                return self.w128_const(bc, bits, span);
            }
            return Operand::Const(self.lower_literal(lit, inner.id, expr.span, true));
        }
        let operand = self.lower_expr(bc, inner);
        let source = self.check.expr_types.get(&inner.id);
        if *op == UnaryOp::Neg {
            if let Some(is_bf16) = numeric::half_float::is_half_ty(source) {
                return self.half_neg(bc, is_bf16, operand, span);
            }
            if let Some(signed) = numeric::wide128::is_wide128_ty(source) {
                return self.w128_neg(bc, operand, signed, span);
            }
            if let Some((is_wrap, inner_ty)) = numeric::wide128::unwrap_wrapper_ty(source) {
                let inner_ty = inner_ty.clone();
                return self.lower_wrapper_neg(bc, is_wrap, &inner_ty, operand, span);
            }
            if matches!(source, Some(Ty::Decimal)) {
                return self.lower_decimal_method(bc, "neg", operand, &[], span).expect("neg");
            }
            if matches!(source, Some(Ty::BigInt)) {
                let ip = self.materialize_place(bc, inner, false, span);
                return self.lower_bigint_method_p(bc, "neg", &ip, &[], span).expect("neg");
            }
        }
        if *op == UnaryOp::BitNot && numeric::wide128::is_wide128_ty(source).is_some() {
            let sid = self.ensure_wide128_struct();
            let (lo, hi) = numeric::wide128::unpack_w128(self, bc, sid, operand, span);
            let nlo = bc.value(Type::U64, Rvalue::UnaryOp { op: UnOp::BitNot, operand: lo }, span);
            let nhi = bc.value(Type::U64, Rvalue::UnaryOp { op: UnOp::BitNot, operand: hi }, span);
            return numeric::wide128::pack_w128(bc, sid, nlo, nhi, span);
        }
        let ty = self.operand_ty(&bc.func, &operand);
        let uop = match op {
            UnaryOp::Neg if ty.is_float() => UnOp::FNeg,
            UnaryOp::Neg if ty.is_vec() => UnOp::VecNeg,
            UnaryOp::Neg => UnOp::CheckedNeg,
            UnaryOp::Not => UnOp::Not,
            UnaryOp::BitNot => UnOp::BitNot,
        };
        if let (Some(Ty::Vec(..)), Type::Array(elem, n)) = (source, &ty) {
            return vectors::unary(bc, *elem.clone(), *n, uop, operand, span);
        }
        let result = scalar_unary(bc, ty, uop, operand, span);
        match uop {
            UnOp::CheckedNeg => check_source_width(bc, source, result, span),
            UnOp::BitNot => wrap_to_source_width(bc, source, result, span),
            _ => result,
        }
    }

    pub(crate) fn lower_path_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        res: &Resolution,
        span: MirSpan,
    ) -> Operand {
        match res {
            Resolution::Local(hl) => {
                if let Some(&ml) = bc.locals.get(hl) {
                    if matches!(bc.func.locals[ml.index()].ty, Type::Struct(id) if self.t12.projected_rows.contains_key(&id)) {
                        return self.unsupported_value(span, "select a field of the partial column row");
                    }
                    let is_view_expr = matches!(
                        self.check.expr_types.get(&expr.id),
                        Some(Ty::View(_) | Ty::MutView(_))
                    );
                    let mut p = Place::local(ml);
                    if !is_view_expr
                        && bc.is_ref_param.get(&ml).copied().unwrap_or(false)
                    {
                        p = p.deref();
                    }
                    self.read_place_op(&bc.func, p)
                } else if let Some(alias) = bc.template_aliases.get(hl) {
                    let Some(fid) = self.named_function_instance(alias.reference, alias.definition, false) else {
                        return self.unsupported_value(span, "cannot specialize this function value");
                    };
                    let ty = self.function_value_type(fid);
                    bc.value(ty, Rvalue::Use(Operand::FuncRef(fid)), span)
                } else if let Some((fid, captures)) = bc.callbacks.get(hl) {
                    if !captures.is_empty() {
                        return self.unsupported_value(span, "a callback with a captured environment cannot become a function pointer");
                    }
                    let fid = *fid;
                    let ty = self.function_value_type(fid);
                    bc.value(ty, Rvalue::Use(Operand::FuncRef(fid)), span)
                } else {
                    Operand::Const(ConstValue::Unit)
                }
            }
            Resolution::Def(did) if self.hir.consts.contains_key(did) => self.lower_constant(bc, *did),
            Resolution::Def(did) if matches!(self.check.expr_types.get(&expr.id), Some(Ty::Fn { .. })) => {
                let Some(fid) = self.named_function_value(expr, *did) else {
                    return self.unsupported_value(span, "cannot specialize this function value");
                };
                let ty = self.function_value_type(fid);
                bc.value(ty, Rvalue::Use(Operand::FuncRef(fid)), span)
            }
            Resolution::Def(_) => Operand::Const(ConstValue::Unit),
            Resolution::Variant(_, vidx) => {
                if let Some(eid) = self.enum_for_expr(expr.id) {
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: *vidx as u32,
                            },
                            operands: Vec::new(),
                        },
                        span,
                    });
                    self.read_place_op(&bc.func, Place::local(tmp))
                } else {
                    Operand::Const(ConstValue::Unit)
                }
            }
            Resolution::Builtin(BuiltinSym::None) => {
                let inner = self
                    .check
                    .expr_types
                    .get(&expr.id)
                    .and_then(|t| match t {
                        Ty::Option(i) => Some(self.lower_checked_ty(i)),
                        _ => None,
                    })
                    .unwrap_or(Type::I32);
                let eid = self.ensure_option_enum(inner);
                let tmp = bc.new_temp(Type::Enum(eid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum {
                            enum_id: eid,
                            variant: 0,
                        },
                        operands: Vec::new(),
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            Resolution::TypeParam(idx, _) => {
                if let Some(Ty::ConstVal(n)) = self.type_args.get(*idx as usize) {
                    if self.check.pointer_width == PointerWidth::W64 {
                        Operand::Const(ConstValue::U64(*n as u64))
                    } else {
                        Operand::Const(ConstValue::U32(*n as u32))
                    }
                } else {
                    self.unsupported_value(span, "unresolved const generic parameter")
                }
            }
            _ => self.unsupported_value(span, "unresolved value path"),
        }
    }

    pub(crate) fn lower_binary_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        op: &BinaryOp,
        lhs: &HirExpr,
        rhs: &HirExpr,
        span: MirSpan,
    ) -> Operand {
        if *op == BinaryOp::And || *op == BinaryOp::Or {
            return self.lower_short_circuit(bc, expr, span);
        }
        if let Some(mname) = match op {
            BinaryOp::Add => Some("add"),
            BinaryOp::Sub => Some("sub"),
            BinaryOp::Mul => Some("mul"),
            BinaryOp::Div => Some("div"),
            _ => None,
        } {
            if let Some(v) = self.lower_op_trait_call(bc, expr.id, lhs, &[rhs], mname, span) {
                return v;
            }
        }
        let l_chk = self.effective_expr_ty(lhs);
        let r_chk = self.effective_expr_ty(rhs);
        if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
            if let (Some(Ty::VecList(elem)), Some(Ty::VecList(_) | Ty::Array(..) | Ty::Slice(_)))
                | (Some(Ty::Array(..) | Ty::Slice(_)), Some(Ty::VecList(elem))) =
                (l_chk.as_ref(), r_chk.as_ref())
            {
                // Keep the first loan live across the second evaluation.
                // Never copy an owning header into an equality temporary.
                let slice = Ty::Slice(elem.clone());
                let view = self.lower_checked_ty(&slice);
                let operands = [lhs, rhs].map(|arg| {
                    let place = self.slice_source(bc, arg, span);
                    self.shared_slice_operand(bc, Operand::Copy(place), &view, span)
                });
                self.prepare_comparisons(&view, &mut Vec::new());
                return self.aggregate_eq(bc, operands, &view, Some(&slice), *op == BinaryOp::Eq, span);
            }
            // Comparing against None only observes the discriminant.
            // Never clone, move or compare the possibly owned payload.
            let none = |expr: &HirExpr| matches!(expr.kind, HirExprKind::Path {
                res: Resolution::Builtin(BuiltinSym::None), ..
            });
            let option = if none(rhs) && matches!(l_chk, Some(Ty::Option(_))) {
                Some(lhs)
            } else if none(lhs) && matches!(r_chk, Some(Ty::Option(_))) {
                Some(rhs)
            } else {
                None
            };
            if let Some(option) = option {
                let value = self.lower_expr(bc, option);
                return enum_tag_is(bc, value, u32::from(*op == BinaryOp::Ne), span);
            }
        }
        if matches!(op, BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge)
            && matches!(
                (l_chk.as_ref(), r_chk.as_ref()),
                (Some(Ty::String | Ty::Str), Some(Ty::Str | Ty::String))
            )
        {
            let l_view = self.as_view(bc, lhs, false, span);
            let r_view = self.as_view(bc, rhs, false, span);
            if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
                return self.aggregate_eq(
                    bc,
                    [Operand::Copy(l_view), Operand::Copy(r_view)],
                    &text_type(),
                    Some(&Ty::Str),
                    *op == BinaryOp::Eq,
                    span,
                );
            }
            let cmp = self.str_cmp_operand(bc, &l_view, &r_view, span);
            let bop = match op {
                BinaryOp::Lt => BinOp::Lt,
                BinaryOp::Le => BinOp::Le,
                BinaryOp::Gt => BinOp::Gt,
                _ => BinOp::Ge,
            };
            return bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: bop,
                    lhs: cmp,
                    rhs: Operand::Const(ConstValue::I32(0)),
                },
                span,
            );
        }
        if matches!(l_chk.as_ref(), Some(Ty::BigInt)) {
            let lp = self.materialize_place(bc, lhs, false, span);
            let rp = self.materialize_place(bc, rhs, false, span);
            return self.lower_bigint_binary_p(bc, *op, &lp, &rp, span);
        }
        let mut l = self.lower_expr(bc, lhs);
        if Self::may_change_place(rhs) && matches!(l, Operand::Copy(_)) {
            l = self.capture_value(bc, l, Self::mir_span(lhs.span));
        }
        let r = self.lower_expr(bc, rhs);
        if let Some(is_bf16) = numeric::half_float::is_half_ty(l_chk.as_ref()) {
            let bop = match op {
                BinaryOp::Add => BinOp::FAdd,
                BinaryOp::Sub => BinOp::FSub,
                BinaryOp::Mul => BinOp::FMul,
                BinaryOp::Div => BinOp::FDiv,
                BinaryOp::Rem => BinOp::FRem,
                BinaryOp::Eq => BinOp::Eq,
                BinaryOp::Ne => BinOp::Ne,
                BinaryOp::Lt => BinOp::Lt,
                BinaryOp::Le => BinOp::Le,
                BinaryOp::Gt => BinOp::Gt,
                BinaryOp::Ge => BinOp::Ge,
                _ => return self.unsupported_value(span, "unsupported operator on half float"),
            };
            return self.half_binary(bc, is_bf16, bop, l, r, span);
        }
        if let Some(signed) = numeric::wide128::is_wide128_ty(l_chk.as_ref()) {
            return self.w128_binary(bc, *op, l, r, signed, span);
        }
        if let Some((is_wrap, inner_ty)) = numeric::wide128::unwrap_wrapper_ty(l_chk.as_ref()) {
            let inner_ty = inner_ty.clone();
            return self.lower_wrapper_binary(bc, is_wrap, &inner_ty, *op, (l, r), span);
        }
        if matches!(l_chk.as_ref(), Some(Ty::Decimal)) {
            return self.lower_decimal_binary(bc, *op, l, r, span);
        }
        let lty = self.operand_ty(&bc.func, &l);
        let rty = self.operand_ty(&bc.func, &r);
        if *op == BinaryOp::Mul {
            if let Some(Ty::Mat(n @ (2 | 3))) = self.check.expr_types.get(&lhs.id) {
                if rty == vector_shape(*n as usize).1 || rty == lty {
                    return self.matrix_product(bc, *n as usize, l, r, span);
                }
            }
        }
        if !matches!(op, BinaryOp::Eq | BinaryOp::Ne) &&
            matches!(self.check.expr_types.get(&expr.id), Some(Ty::Vec(slime_check::VecElem::I32 | slime_check::VecElem::U32, _))) {
            let (elem, count) = match (&lty, &rty) {
                (Type::Array(elem, n), _) | (_, Type::Array(elem, n)) => (*elem.clone(), *n),
                _ => unreachable!("checked integer vector operands"),
            };
            return vectors::binary(bc, elem.clone(), count, binop_for_types(*op, &elem), (l, lty), (r, rty), span);
        }
        if *op == BinaryOp::BitXor && lty == Type::Bool && rty == Type::Bool {
            return bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Ne, lhs: l, rhs: r }, span);
        }
        let (bop, res_ty) = match op {
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                    && lty == rty
                    && matches!(lty, Type::Enum(_) | Type::Struct(_) | Type::Tuple(_) | Type::Array(..) | Type::Slice { mutable: false, .. })
                {
                    self.prepare_comparisons(&lty, &mut Vec::new());
                    return self.aggregate_eq(bc, [l, r], &lty, l_chk.as_ref(), *op == BinaryOp::Eq, span);
                }
                let b = match op {
                    BinaryOp::Eq => BinOp::Eq,
                    BinaryOp::Ne => BinOp::Ne,
                    BinaryOp::Lt => BinOp::Lt,
                    BinaryOp::Le => BinOp::Le,
                    BinaryOp::Gt => BinOp::Gt,
                    _ => BinOp::Ge,
                };
                (b, Type::Bool)
            }
            BinaryOp::Mul if lty == Type::Mat4 && rty == Type::Vec4 => {
                (BinOp::MatVecMul, Type::Vec4)
            }
            BinaryOp::Mul if lty == Type::Mat4 && rty == Type::Mat4 => {
                (BinOp::MatMul, Type::Mat4)
            }
            BinaryOp::Mul if lty.is_vec() && rty.is_float() => (BinOp::VecScale, lty.clone()),
            BinaryOp::Mul if lty.is_float() && rty.is_vec() => {
                let tmp = bc.new_temp(rty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::VecScale,
                        lhs: r,
                        rhs: l,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Div
                if (lty.is_vec() && rty == Type::F32) || (lty == Type::F32 && rty.is_vec()) =>
            {
                let (lhs, rhs, ty) = if lty.is_vec() {
                    (l, vectors::splat(bc, r, &lty, span), lty)
                } else {
                    (vectors::splat(bc, l, &rty, span), r, rty)
                };
                let op = binop_for_types(*op, &ty);
                return bc.value(ty, Rvalue::BinaryOp { op, lhs, rhs }, span);
            }
            _ => {
                let b = binop_for_types(*op, &lty);
                (b, lty.clone())
            }
        };
        emit_source_binary(bc, res_ty, self.check.expr_types.get(&lhs.id), bop, l, r, span)
    }

    pub(crate) fn lower_try_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        inner: &HirExpr,
        span: MirSpan,
    ) -> Operand {
        let op = self.lower_expr(bc, inner);
        let inner_ty = self.operand_ty(&bc.func, &op);
        let Type::Enum(eid) = inner_ty else {
            return op;
        };
        let tmp = bc.new_temp(inner_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(op),
            span,
        });
        let tag = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(tag),
            rvalue: Rvalue::EnumTag(Place::local(tmp)),
            span,
        });
        let is_result = self.module.enums[eid.index()]
            .variants
            .first()
            .is_some_and(|v| v.name == "Ok");
        let ok_tag = if is_result { 0u32 } else { 1u32 };
        let err_tag = if is_result { 1u32 } else { 0u32 };
        let ok_ty = self.module.enums[eid.index()].variants[ok_tag as usize]
            .payload
            .first()
            .cloned()
            .unwrap_or(Type::Unit);
        let ok_out = bc.new_temp(ok_ty, span);

        let ok_bb = bc.func.add_block();
        let err_bb = bc.func.add_block();
        let merge_bb = bc.func.add_block();

        bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
            discr: Operand::Copy(Place::local(tag)),
            targets: vec![(ok_tag as u64, ok_bb)],
            otherwise: err_bb,
            span,
        });

        // Error early-return path
        bc.cur_block = err_bb;
        let ret_ty = bc.func.ret_ty.clone();
        if let Type::Enum(ret_eid) = ret_ty {
            let mut err_ops = Vec::new();
            if is_result {
                let raw_err = self.read_place_op(
                    &bc.func,
                    Place::local(tmp).downcast(err_tag).field(0),
                );
                let converted_err = if let Some(&from_did) = self
                    .check
                    .try_from_impls
                    .as_deref()
                    .and_then(|m| m.get(&expr.id))
                {
                    let from_fid = if let Some(type_args) = self
                        .check
                        .call_type_args
                        .get(&expr.id)
                        .filter(|args| !args.is_empty())
                        .map(|args| {
                            args.iter()
                                .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
                                .collect::<Vec<_>>()
                        })
                    {
                        self.hir.fns.get(&from_did).map(|hfn| {
                            let raw_err_ty = self.module.enums[eid.index()].variants
                                [err_tag as usize]
                                .payload
                                .first()
                                .cloned()
                                .unwrap_or(Type::Unit);
                            let param_ty = match hfn.params.first().map(|p| p.mode) {
                                Some(ParamMode::Mut)
                                    if !matches!(raw_err_ty, Type::Ref { .. }) =>
                                {
                                    Type::Ref {
                                        mutable: true,
                                        inner: Box::new(raw_err_ty),
                                    }
                                }
                                Some(ParamMode::Read)
                                    if !self.module.is_type_copy(&raw_err_ty)
                                        && !matches!(raw_err_ty, Type::Ref { .. })
                                        && (matches!(raw_err_ty, Type::Struct(_))
                                            || self.module.is_type_linear(&raw_err_ty)
                                            || (matches!(raw_err_ty, Type::Enum(_))
                                                && self.module.type_needs_drop(&raw_err_ty))) =>
                                {
                                    Type::Ref {
                                        mutable: false,
                                        inner: Box::new(raw_err_ty),
                                    }
                                }
                                _ => raw_err_ty,
                            };
                            let dst_ty = self.module.enums[ret_eid.index()].variants
                                [err_tag as usize]
                                .payload
                                .first()
                                .cloned()
                                .unwrap_or(Type::Unit);
                            self.monomorphize_fn(hfn, &[param_ty], dst_ty, &[], type_args, false)
                        })
                    } else {
                        self.lookup_func(&from_did)
                    };
                    if let Some(from_fid) = from_fid {
                        let dst_ty = self.module.functions[from_fid.index()].ret_ty.clone();
                        let arg_op = if let Some(Type::Ref { mutable, inner }) = self
                            .module
                            .functions[from_fid.index()]
                            .locals
                            .first()
                            .map(|l| l.ty.clone())
                        {
                            let p = Place::local(tmp).downcast(err_tag).field(0);
                            bc.value(
                                Type::Ref { mutable, inner },
                                Rvalue::Borrow { mutable, place: p },
                                span,
                            )
                        } else {
                            raw_err
                        };
                        let c_tmp = bc.new_temp(dst_ty, span);
                        let c_next = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                            callee: Operand::FuncRef(from_fid),
                            args: vec![arg_op],
                            dst: Some(Place::local(c_tmp)),
                            next: c_next,
                            span,
                        });
                        bc.cur_block = c_next;
                        self.read_place_op(&bc.func, Place::local(c_tmp))
                    } else {
                        let src = SrcSpan::new(
                            slime_diagnostics::FileId(expr.span.file.0),
                            expr.span.start,
                            expr.span.end,
                        );
                        self.diagnostics.push(
                            Diagnostic::error("failed to lower `From` conversion for `?`")
                                .with_code("E0313")
                                .with_primary(src, "resolved `From::from` implementation is missing"),
                        );
                        raw_err
                    }
                } else {
                    raw_err
                };
                err_ops.push(converted_err);
            }
            let ret_tmp = bc.new_temp(Type::Enum(ret_eid), span);
            bc.emit(Statement::Assign {
                place: Place::local(ret_tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Enum {
                        enum_id: ret_eid,
                        variant: err_tag,
                    },
                    operands: err_ops,
                },
                span,
            });
            let cleanups = self.cleanup_snapshot_all(bc, true);
            if !cleanups.is_empty() {
                self.emit_cleanup_exprs(bc, &cleanups);
            }
            self.emit_all_owned_drops(bc, span);
            let ret_val = self.read_place_op(&bc.func, Place::local(ret_tmp));
            let ret_val = self
                .emit_secret_exit_zeroes(bc, Some(ret_val), true, span)
                .unwrap_or(Operand::Const(ConstValue::Unit));
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: ret_val,
                span,
            });
        } else {
            self.panic_with_cleanup(bc, span);
        }

        // Success path
        bc.cur_block = ok_bb;
        bc.emit(Statement::Assign {
            place: Place::local(ok_out),
            rvalue: Rvalue::Use(self.read_place_op(
                &bc.func,
                Place::local(tmp).downcast(ok_tag).field(0),
            )),
            span,
        });
        bc.func.block_mut(ok_bb).set_term(Terminator::Goto(merge_bb));

        bc.cur_block = merge_bb;
        bc.terminated = false;
        self.read_place_op(&bc.func, Place::local(ok_out))
    }

    pub(crate) fn lower_field_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        base: &HirExpr,
        field: &str,
        span: MirSpan,
    ) -> Operand {
        if let Some(v) = self.comptime_field_value(bc, base, field, span) {
            return v;
        }
        if field == "BufferTooSmall"
            && matches!(self.check.expr_types.get(&base.id), Some(Ty::TypeRef(t)) if **t == Ty::FmtError)
        {
            return Operand::Const(ConstValue::U32(0));
        }
        if let Some(Ty::TypeRef(t)) = self.check.expr_types.get(&base.id) {
            if let Some(code) = t.error_code(field) {
                return Operand::Const(ConstValue::U32(code));
            }
            match t.as_ref() {
                Ty::RecvState(inner) if matches!(field, "Empty" | "Closed") => {
                    let ty = self.lower_checked_ty(inner);
                    let eid = self.ensure_chan_enum(0, ty);
                    let variant = if field == "Empty" { 1 } else { 2 };
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant }, operands: Vec::new() },
                        span,
                    });
                    return Operand::Move(Place::local(tmp));
                }
                Ty::SendOwnedResult(inner) if field == "Ok" => {
                    let ty = self.lower_checked_ty(inner);
                    let eid = self.ensure_chan_enum(1, ty);
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                        span,
                    });
                    return Operand::Move(Place::local(tmp));
                }
                Ty::RecvWaitResult(inner) if matches!(field, "Closed" | "TimedOut" | "Cancelled") => {
                    let ty = self.lower_checked_ty(inner);
                    let eid = self.ensure_chan_enum(2, ty);
                    let variant = match field { "Closed" => 1, "TimedOut" => 2, _ => 3 };
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant }, operands: Vec::new() },
                        span,
                    });
                    return Operand::Move(Place::local(tmp));
                }
                Ty::SendWaitResult(inner) if field == "Ok" => {
                    let ty = self.lower_checked_ty(inner);
                    let eid = self.ensure_chan_enum(3, ty);
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                        span,
                    });
                    return Operand::Move(Place::local(tmp));
                }
                Ty::WaitEvent(inner) if field == "TimeUp" => {
                    let ty = self.lower_checked_ty(inner);
                    let eid = self.ensure_chan_enum(4, ty);
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 3 }, operands: Vec::new() },
                        span,
                    });
                    return Operand::Move(Place::local(tmp));
                }
                _ => {}
            }
            let mut concrete_t = slime_check::ty::subst_ty(t.as_ref(), &self.type_args);
            if let (Ty::Named(did, _), Some((ovr_tid, ref ovr_ty))) =
                (&concrete_t, &self.t10.trait_self_override)
            {
                if did == ovr_tid {
                    concrete_t = ovr_ty.clone();
                }
            }
            if let Ty::Named(did, _) = concrete_t {
                if !self.hir.enums.contains_key(&did) && !self.hir.traits.is_empty() {
                    let wanted_tid = self.check.call_trait_ids.get(&expr.id).copied();
                    let mut ac_found = None;
                    for imp in &self.hir.impls {
                        let Some(tid) = imp.trait_id else { continue };
                        if wanted_tid.is_some() && wanted_tid != Some(tid) {
                            continue;
                        }
                        if imp.target_def != Some(did) {
                            continue;
                        }
                        if let Some(ac) = imp.assoc_consts.iter().find(|c| c.name == field) {
                            ac_found = Some(ac.clone());
                            break;
                        }
                        if let Some(tr) = self.hir.traits.get(&tid) {
                            if let Some(ac) = tr.assoc_consts.iter().find(|c| c.name == field) {
                                ac_found = Some(ac.clone());
                                break;
                            }
                        }
                    }
                    if let Some(ac) = ac_found {
                        if let Some(n) = ac.integer {
                            let cty = slime_check::resolve_hir_type(self.hir, &ac.ty);
                            let cv = match cty {
                                Ty::Int(IntTy::I8 | IntTy::I16 | IntTy::I32) => ConstValue::I32(n as i32),
                                Ty::Int(IntTy::I64) => ConstValue::I64(n as i64),
                                Ty::Int(IntTy::U8 | IntTy::U16 | IntTy::U32) => ConstValue::U32(n as u32),
                                Ty::Int(IntTy::U64) => ConstValue::U64(n as u64),
                                Ty::Int(IntTy::Usize) => match self.check.pointer_width {
                                    PointerWidth::W32 => ConstValue::U32(n as u32),
                                    PointerWidth::W64 => ConstValue::U64(n as u64),
                                },
                                Ty::Int(IntTy::Isize) => match self.check.pointer_width {
                                    PointerWidth::W32 => ConstValue::I32(n as i32),
                                    PointerWidth::W64 => ConstValue::I64(n as i64),
                                },
                                _ => ConstValue::I32(n as i32),
                            };
                            return Operand::Const(cv);
                        }
                        if let Some(val_expr) = ac.value {
                            return self.lower_expr(bc, &val_expr);
                        }
                    }
                }
            }
        }
        let bty_chk = self
            .check
            .expr_types
            .get(&base.id)
            .cloned()
            .unwrap_or(Ty::Error);
        // Multi-component vector swizzle read (`c.rgb`, `p.xy`).
        if matches!(bty_chk, Ty::Vec(_, _)) && field.len() > 1 {
            let b_op = self.lower_expr(bc, base);
            let b_ty = self.operand_ty(&bc.func, &b_op);
            let tmp = bc.new_temp(b_ty.clone(), span);
            bc.emit(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::Use(b_op),
                span,
            });
            let lanes: Vec<Operand> = field
                .chars()
                .map(swizzle_lane)
                .map(|i| Operand::Copy(vectors::lane(Place::local(tmp), &b_ty, i, bc, span)))
                .collect();
            let (kind, out_ty) = vectors::shape(&b_ty, lanes.len());
            let out = bc.new_temp(out_ty, span);
            bc.emit(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate {
                    kind,
                    operands: lanes,
                },
                span,
            });
            return Operand::Copy(Place::local(out));
        }
        if matches!(bty_chk, Ty::ColumnsView { .. }) {
            let place = self.lower_place(bc, base).or_else(|| {
                let op = self.lower_expr(bc, base);
                let ty = self.operand_ty(&bc.func, &op);
                matches!(ty, Type::ColumnsView { .. }).then(|| {
                    let tmp = bc.new_temp(ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Use(op),
                        span,
                    });
                    Place::local(tmp)
                })
            });
            if let Some(place) = place {
                if let Type::ColumnsView { mutable, elem_type, fields } = self.place_ty(&bc.func, &place) {
                    let elem = self.module.table_types[elem_type.index()].elem_ty.clone();
                    let cols = self.module.soa_columns_for(&elem);
                    if let Some(pos) = fields.iter().position(|&fi| cols.get(fi as usize).is_some_and(|(n, _)| n == field)) {
                        let fi = fields[pos];
                        let col_ty = cols[fi as usize].1.clone();
                        let slice_ty = Type::Slice { mutable, elem: Box::new(col_ty) };
                        let tmp = bc.new_temp(slice_ty, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::ColumnsViewField { view: place, field_pos: pos as u32 },
                            span,
                        });
                        return Operand::Copy(Place::local(tmp));
                    }
                }
            }
        }
        let prior_diagnostics = self.diagnostics.len();
        if let Some(place) = self.lower_place(bc, expr) {
            return self.read_place_op(&bc.func, place);
        }
        if self.diagnostics.len() != prior_diagnostics {
            return Operand::Const(ConstValue::Unit);
        }
        let b_op = self.lower_expr(bc, base);
        let b_ty = self.operand_ty(&bc.func, &b_op);
        // Indexing a temporary collection already materialized its owner.
        // Project directly from the row so a copyable field does not move
        // the rest of a non-Copy record out through a shared slice.
        if let Operand::Move(place) | Operand::Copy(place) = &b_op {
            if !place.is_plain_local() && matches!(b_ty, Type::Struct(_) | Type::Tuple(_)) {
                if let Some(idx) = self.field_idx_for_ty(&bty_chk, field) {
                    return self.read_place_op(&bc.func, place.clone().field(idx as u32));
                }
            }
        }
        let tmp = bc.new_temp(b_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(b_op),
            span,
        });
        let (place, eff_ty) = if let Type::Ref { inner, .. } = &b_ty {
            (Place::local(tmp).deref(), inner.as_ref())
        } else {
            (Place::local(tmp), &b_ty)
        };
        let idx = self.field_idx_for_ty(&bty_chk, field).unwrap_or(0) as u32;
        let field = vectors::lane(place, eff_ty, idx, bc, span);
        self.read_place_op(&bc.func, field)
    }

    pub(crate) fn lower_index_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        base: &HirExpr,
        index: &HirExpr,
        span: MirSpan,
    ) -> Operand {
        if let Some(v) = self.lower_op_trait_call(bc, expr.id, base, &[index], "index", span) {
            return v;
        }
        if matches!(index.kind, HirExprKind::Range { .. }) {
            return self.lower_range_view(bc, base, index, span);
        }
        if matches!(self.check.expr_types.get(&base.id), Some(Ty::Columns(_))) {
            if let Some(cols_place) = self.lower_place(bc, base) {
                let raw_idx = self.lower_expr(bc, index);
                let idx = self.coerce_u32_index(bc, raw_idx, span);
                if let Type::ColumnsView { elem_type, fields, .. } = self.place_ty(&bc.func, &cols_place) {
                    let elem_ty = self.module.table_types[elem_type.index()].elem_ty.clone();
                    if let Type::Struct(sid) = elem_ty {
                        let sfields_len = self.module.structs[sid.index()].fields.len();
                        let positions: Option<Vec<(u32, usize)>> = (0..sfields_len as u32)
                            .map(|fi| fields.iter().position(|&f| f == fi).map(|pos| (fi, pos)))
                            .collect();
                        if let Some(positions) = positions {
                            let idx_ml = bc.value_local(idx, Type::U32, span);
                            let mut operands = Vec::with_capacity(positions.len());
                            for (fi, pos) in positions {
                                let col_ty = self.column_field_ty(elem_type, fi);
                                let slice_ty = Type::Slice { mutable: false, elem: Box::new(col_ty.clone()) };
                                let col = bc.new_temp(slice_ty, span);
                                bc.emit(Statement::Assign {
                                    place: Place::local(col),
                                    rvalue: Rvalue::ColumnsViewField {
                                        view: cols_place.clone(),
                                        field_pos: pos as u32,
                                    },
                                    span,
                                });
                                operands.push(bc.value(
                                    col_ty,
                                    Rvalue::Use(Operand::Copy(Place::local(col).index(idx_ml))),
                                    span,
                                ));
                            }
                            return bc.value(
                                Type::Struct(sid),
                                Rvalue::Aggregate { kind: AggregateKind::Struct(sid), operands },
                                span,
                            );
                        }
                    }
                }
                let elem_ty = self.columns_elem_ty(&bc.func, &cols_place);
                return bc.value(
                    elem_ty,
                    Rvalue::ColumnsGetAt {
                        columns: cols_place,
                        index: idx,
                    },
                    span,
                );
            }
        }
        if let Some(place) = self.lower_place(bc, expr) {
            return self.read_place_op(&bc.func, place);
        }
        let b_op = self.lower_expr(bc, base);
        let i_op = self.lower_expr(bc, index);
        let i_ty = self.operand_ty(&bc.func, &i_op);
        let owner = self.materialize_temporary(bc, base, b_op, span);
        let i_tmp = bc.new_temp(i_ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(i_tmp),
            rvalue: Rvalue::Use(i_op),
            span,
        });
        let storage = if matches!(self.check.expr_types.get(&base.id), Some(Ty::VecList(_))) {
            Place::local(self.buffer_view(bc, owner, false, span))
        } else { owner };
        if self.place_ty(&bc.func, &storage).is_slice() {
            slices::check_temporary_index(bc, &storage, i_tmp, span);
        }
        self.read_place_op(&bc.func, storage.index(i_tmp))
    }
}
