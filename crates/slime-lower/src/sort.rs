//! Stable ordering lives in std.collections. MIR supplies scoped access to
//! the two selected rows, including swaps that preserve non-Copy owners.
use super::*;

impl MirLowerCtx<'_> {
    // For a pure primitive integer comparison, ties are identical bit for bit.
    // Sorting the values directly preserves all observable order. Require both
    // resolved parameter IDs, excluding projections, captures and side effects.
    fn natural_integer_order(&self, cmp: &HirExpr) -> Option<Ty> {
        let HirExprKind::Closure { params, body, .. } = &cmp.kind else {
            return None;
        };
        let [(_, first, _), (_, second, _)] = params.as_slice() else {
            return None;
        };
        let HirExprKind::Binary {
            op: BinaryOp::Lt,
            lhs,
            rhs,
        } = &body.kind
        else {
            return None;
        };
        for (pattern, expr) in [(first, lhs), (second, rhs)] {
            let HirPatternKind::Binding { local, .. } = &pattern.kind else {
                return None;
            };
            if !matches!(expr.kind, HirExprKind::Path {res: Resolution::Local(id), ..} if &id == local)
            {
                return None;
            }
        }
        let ty = self.effective_expr_ty(lhs)?;
        matches!(
            ty,
            Ty::Int(IntTy::I32 | IntTy::U32 | IntTy::I64 | IntTy::U64)
        )
        .then_some(ty)
    }

    pub(super) fn lower_slice_sort_by(
        &mut self,
        bc: &mut BodyCtx,
        rows: Place,
        elem: Type,
        args: &[HirCallArg],
        span: MirSpan,
    ) {
        let cmp = &args[0].value;
        if let Some(ty) = self.natural_integer_order(cmp) {
            let Some(sort) = self.hir.embedded_fn("collections", "sort_unstable") else {
                self.unsupported_value(span, "missing standard integer sort");
                return;
            };
            let source = self.place_ty(&bc.func, &rows);
            let slice = self.full_slice(bc, rows, &source, true, span);
            let params = [self.operand_ty(&bc.func, &slice)];
            let id = self.monomorphize_fn(sort, &params, Type::Unit, &[], vec![ty], false);
            self.emit_direct_call(bc, id, vec![slice], span);
            return;
        }
        let Some(sort) = self.hir.embedded_fn("collections", "stable_order") else {
            self.unsupported_value(span, "missing standard stable sort");
            return;
        };
        let by_ref = !self.module.is_type_copy(&elem);
        let row_ty = if by_ref {
            Type::Ref {
                mutable: false,
                inner: Box::new(elem),
            }
        } else {
            elem
        };
        let (target, values) = if let HirExprKind::Closure { params, body, .. } = &cmp.kind {
            let (id, extras) = self.synthesize_closure_callback(
                bc,
                "sort_cmp",
                vec![row_ty.clone(); 2],
                params,
                Type::Bool,
                body,
                span,
                &[by_ref; 2],
                false,
            );
            (Some(id), extras)
        } else if let Some((id, extras)) = self.resolve_callback(bc, cmp) {
            (Some(id), extras)
        } else {
            // Evaluate a runtime choice once, before lending out the rows.
            let value = self.lower_expr(bc, cmp);
            if !matches!(self.operand_ty(&bc.func, &value), Type::Func(_)) {
                self.unsupported_value(span, "expected a sort comparator");
                return;
            }
            (None, vec![self.freeze_call_operand(bc, value, span)])
        };
        let index_ty = self.lower_checked_ty(&Ty::Int(IntTy::Usize));
        let len = bc.value(Type::U32, Rvalue::Len(rows.clone()), span);
        let len = if index_ty == Type::U64 {
            emit_cast(bc, CastKind::U32ToU64, len, Type::U64, span)
        } else {
            len
        };
        let owner_ty = Type::Ref {
            mutable: true,
            inner: Box::new(self.place_ty(&bc.func, &rows)),
        };
        let bits = bc.func.narrow_views.get(&rows.local).copied();
        let owner = bc.new_temp(owner_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(owner),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: rows,
            },
            span,
        });
        let extras = self.reborrow_callback_extras(bc, values, span);
        let mut captures = vec![owner_ty];
        captures.extend(extras.iter().map(|arg| self.operand_ty(&bc.func, arg)));
        let access = RowAccess {
            target,
            row_ty,
            by_ref,
            bits,
        };
        let function = self.sort_operation(bc, &index_ty, &captures, access, span);
        let callback = callbacks::Callback {
            index: 1,
            function,
            captures,
        };
        let id = self.monomorphize_fn(
            sort,
            &[index_ty, Type::Unit],
            Type::Unit,
            &[callback],
            vec![],
            false,
        );
        let mut args = vec![len, Operand::move_local(owner)];
        args.extend(extras);
        self.emit_direct_call(bc, id, args, span);
    }

    /// Lowers `slice.sort_by_key(key_fn)` onto `std.collections.stable_order`
    /// with zero extra buffer allocation, supporting capturing closures and
    /// scalar or `str`/`String` keys.
    #[allow(dead_code)]
    pub(super) fn lower_slice_sort_by_key(
        &mut self,
        bc: &mut BodyCtx,
        rows: Place,
        elem: Type,
        args: &[HirCallArg],
        span: MirSpan,
    ) {
        let Some(sort) = self.hir.embedded_fn("collections", "stable_order") else {
            self.unsupported_value(span, "missing standard stable sort");
            return;
        };
        let key_expr = &args[0].value;
        let key_chk = match self.check.expr_types.get(&key_expr.id) {
            Some(Ty::Fn { ret, .. }) => slime_check::ty::subst_ty(ret, &self.type_args),
            Some(Ty::Closure { ret, .. }) => slime_check::ty::subst_ty(ret, &self.type_args),
            _ => {
                self.unsupported_value(span, "expected a sort key function");
                return;
            }
        };
        let key_ty = self.lower_checked_ty(&key_chk);
        let key_is_text = matches!(key_chk, Ty::Str | Ty::StrSpan | Ty::StrSpan64 | Ty::String)
            || matches!(
                &key_chk,
                Ty::View(inner) | Ty::MutView(inner)
                    if matches!(inner.as_ref(), Ty::Str | Ty::StrSpan | Ty::StrSpan64 | Ty::String)
            );
        let by_ref = !self.module.is_type_copy(&elem);
        let row_ty = if by_ref {
            Type::Ref {
                mutable: false,
                inner: Box::new(elem),
            }
        } else {
            elem
        };
        let key_is_borrowed_str = key_is_text && !matches!(key_chk, Ty::String);
        let inline_str_closure = if key_is_borrowed_str {
            match &key_expr.kind {
                HirExprKind::Closure { params, body, .. } => Some((params.as_slice(), body.as_ref())),
                _ => None,
            }
        } else {
            None
        };
        let (target, values) = if inline_str_closure.is_some() {
            (None, Vec::new())
        } else if let HirExprKind::Closure { params, body, .. } = &key_expr.kind {
            let (id, extras) = self.synthesize_closure_callback(
                bc,
                "sort_key",
                vec![row_ty.clone()],
                params,
                key_ty.clone(),
                body,
                span,
                &[by_ref],
                false,
            );
            (Some(id), extras)
        } else if let Some((id, extras)) = self.resolve_callback(bc, key_expr) {
            (Some(id), extras)
        } else {
            let value = self.lower_expr(bc, key_expr);
            if !matches!(self.operand_ty(&bc.func, &value), Type::Func(_)) {
                self.unsupported_value(span, "expected a sort key function");
                return;
            }
            (None, vec![self.freeze_call_operand(bc, value, span)])
        };
        let index_ty = self.lower_checked_ty(&Ty::Int(IntTy::Usize));
        let len = bc.value(Type::U32, Rvalue::Len(rows.clone()), span);
        let len = if index_ty == Type::U64 {
            emit_cast(bc, CastKind::U32ToU64, len, Type::U64, span)
        } else {
            len
        };
        let owner_ty = Type::Ref {
            mutable: true,
            inner: Box::new(self.place_ty(&bc.func, &rows)),
        };
        let bits = bc.func.narrow_views.get(&rows.local).copied();
        let owner = bc.new_temp(owner_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(owner),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: rows,
            },
            span,
        });
        let extras = self.reborrow_callback_extras(bc, values, span);
        let mut captures = vec![owner_ty];
        captures.extend(extras.iter().map(|arg| self.operand_ty(&bc.func, arg)));
        let access = RowAccess {
            target,
            row_ty,
            by_ref,
            bits,
        };
        let function = self.sort_key_operation(
            bc,
            &index_ty,
            &captures,
            access,
            key_ty,
            key_chk,
            key_is_text,
            inline_str_closure,
            span,
        );
        let callback = callbacks::Callback {
            index: 1,
            function,
            captures,
        };
        let id = self.monomorphize_fn(
            sort,
            &[index_ty, Type::Unit],
            Type::Unit,
            &[callback],
            vec![],
            false,
        );
        let mut call_args = vec![len, Operand::move_local(owner)];
        call_args.extend(extras);
        self.emit_direct_call(bc, id, call_args, span);
    }

    #[allow(clippy::too_many_arguments)]
    fn sort_key_operation(
        &mut self,
        caller: &BodyCtx,
        index: &Type,
        captures: &[Type],
        access: RowAccess,
        key_ty: Type,
        key_chk: Ty,
        key_is_text: bool,
        inline_str_closure: Option<InlineKeyClosure<'_>>,
        span: MirSpan,
    ) -> FuncId {
        let name = format!("__sort_key_op_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut func = Function::new(name, Type::Bool, span);
        func.is_no_alloc = caller.func.is_no_alloc;
        func.needs = caller.func.needs.clone();
        let entry = func.add_block();
        func.entry_block = entry;
        let i = func.add_param("i", index.clone(), false, span);
        let j = func.add_param("j", index.clone(), false, span);
        let exchange = func.add_param("exchange", Type::Bool, false, span);
        let rows = func.add_param("rows", captures[0].clone(), false, span);
        if let Some(bits) = access.bits {
            func.narrow_views.insert(rows, bits);
        }
        let mut extras: Vec<_> = captures[1..]
            .iter()
            .enumerate()
            .map(|(n, ty)| {
                Operand::copy_local(func.add_param(format!("cap_{n}"), ty.clone(), false, span))
            })
            .collect();
        let mut bc = BodyCtx::empty(func, entry);
        let [a, b] = [i, j].map(|id| {
            let raw = self.coerce_u32_index(&mut bc, Operand::copy_local(id), span);
            Place::local(rows)
                .deref()
                .index(bc.value_local(raw, Type::U32, span))
        });
        let swap = bc.func.add_block();
        let compare = bc.func.add_block();
        bc.fork(Operand::copy_local(exchange), swap, compare, span);
        bc.cur_block = swap;
        if access.by_ref {
            bc.emit(Statement::Swap { a: a.clone(), b: b.clone(), span });
        } else {
            let value = bc.value(access.row_ty.clone(), Rvalue::Use(Operand::Copy(a.clone())), span);
            bc.emit(Statement::Assign { place: a.clone(), rvalue: Rvalue::Use(Operand::Copy(b.clone())), span });
            bc.emit(Statement::Assign { place: b.clone(), rvalue: Rvalue::Use(value), span });
        }
        bc.func.block_mut(swap).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Bool(false)),
            span,
        });
        bc.cur_block = compare;
        let callee_opt = if access.target.is_none() && inline_str_closure.is_none() {
            extras.pop()
        } else {
            None
        };
        let eval_key = |this: &mut Self, bc: &mut BodyCtx, place: Place| -> LocalId {
            if let Some((params, body)) = inline_str_closure {
                let saved = bc.locals.clone();
                let row_arg = if access.by_ref {
                    bc.value(access.row_ty.clone(), Rvalue::Borrow { mutable: false, place }, span)
                } else {
                    Operand::Copy(place)
                };
                let row_ml = bc.value_local(row_arg, access.row_ty.clone(), span);
                if access.by_ref {
                    bc.is_ref_param.insert(row_ml, true);
                }
                if let Some((_, pat, _)) = params.first() {
                    if let HirPatternKind::Binding { local, subpattern: None, .. } = &pat.kind {
                        bc.locals.insert(*local, row_ml);
                    } else {
                        this.bind_pattern_mir(bc, Place::local(row_ml), &access.row_ty, pat, span);
                    }
                }
                let op = this.lower_expr_coerced(bc, body, &key_ty, span);
                bc.locals = saved;
                return bc.value_local(op, key_ty.clone(), span);
            }
            let row_arg = if access.by_ref {
                bc.value(access.row_ty.clone(), Rvalue::Borrow { mutable: false, place }, span)
            } else {
                Operand::Copy(place)
            };
            let op = if let Some(id) = access.target {
                let mut call_args = vec![row_arg];
                call_args.extend(this.reborrow_callback_extras(bc, extras.clone(), span));
                this.emit_direct_call(bc, id, call_args, span)
            } else {
                let callee = callee_opt.clone().expect("captured runtime key function");
                let dst = bc.new_temp(key_ty.clone(), span);
                let next = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                    callee,
                    args: vec![row_arg],
                    dst: Some(Place::local(dst)),
                    next,
                    span,
                });
                bc.cur_block = next;
                this.read_place_op(&bc.func, Place::local(dst))
            };
            bc.value_local(op, key_ty.clone(), span)
        };
        let ka = eval_key(self, &mut bc, a);
        let kb = eval_key(self, &mut bc, b);
        let lt = if key_is_text {
            let to_view = |this: &mut Self, bc: &mut BodyCtx, k: LocalId| -> LocalId {
                if matches!(key_chk, Ty::String) {
                    this.buffer_view(bc, Place::local(k), false, span)
                } else if matches!(&key_chk, Ty::View(i) | Ty::MutView(i) if matches!(i.as_ref(), Ty::String)) {
                    this.buffer_view(bc, Place::local(k).deref(), false, span)
                } else {
                    bc.func.narrow_views.insert(k, 8);
                    k
                }
            };
            let l_view = to_view(self, &mut bc, ka);
            let r_view = to_view(self, &mut bc, kb);
            let cmp = self.str_cmp_operand(&mut bc, &Place::local(l_view), &Place::local(r_view), span);
            bc.value(
                Type::Bool,
                Rvalue::BinaryOp { op: BinOp::Lt, lhs: cmp, rhs: Operand::Const(ConstValue::I32(0)) },
                span,
            )
        } else {
            bc.value(
                Type::Bool,
                Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(ka), rhs: Operand::copy_local(kb) },
                span,
            )
        };
        let out = bc.value_local(lt, Type::Bool, span);
        if self.module.type_needs_drop(&key_ty) {
            bc.emit(Statement::Drop { place: Place::local(ka), span });
            bc.emit(Statement::Drop { place: Place::local(kb), span });
        }
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
            value: Operand::copy_local(out),
            span,
        });
        bc.func.needs = self.helper_needs(&bc.func);
        self.module.add_function(bc.func)
    }

    fn sort_operation(
        &mut self,
        caller: &BodyCtx,
        index: &Type,
        captures: &[Type],
        access: RowAccess,
        span: MirSpan,
    ) -> FuncId {
        let name = format!("__sort_op_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut func = Function::new(name, Type::Bool, span);
        func.is_no_alloc = caller.func.is_no_alloc;
        func.needs = caller.func.needs.clone();
        let entry = func.add_block();
        func.entry_block = entry;
        let i = func.add_param("i", index.clone(), false, span);
        let j = func.add_param("j", index.clone(), false, span);
        let exchange = func.add_param("exchange", Type::Bool, false, span);
        let rows = func.add_param("rows", captures[0].clone(), false, span);
        if let Some(bits) = access.bits {
            func.narrow_views.insert(rows, bits);
        }
        let mut extras: Vec<_> = captures[1..]
            .iter()
            .enumerate()
            .map(|(n, ty)| {
                Operand::copy_local(func.add_param(format!("cap_{n}"), ty.clone(), false, span))
            })
            .collect();
        let mut bc = BodyCtx::empty(func, entry);
        let [a, b] = [i, j].map(|id| {
            let raw = self.coerce_u32_index(&mut bc, Operand::copy_local(id), span);
            Place::local(rows)
                .deref()
                .index(bc.value_local(raw, Type::U32, span))
        });
        let swap = bc.func.add_block();
        let compare = bc.func.add_block();
        bc.fork(Operand::copy_local(exchange), swap, compare, span);
        bc.cur_block = swap;
        if access.by_ref {
            bc.emit(Statement::Swap {
                a: a.clone(),
                b: b.clone(),
                span,
            });
        } else {
            // Packed integer views use width-aware loads and stores.
            let value = bc.value(
                access.row_ty.clone(),
                Rvalue::Use(Operand::Copy(a.clone())),
                span,
            );
            bc.emit(Statement::Assign {
                place: a.clone(),
                rvalue: Rvalue::Use(Operand::Copy(b.clone())),
                span,
            });
            bc.emit(Statement::Assign {
                place: b.clone(),
                rvalue: Rvalue::Use(value),
                span,
            });
        }
        bc.func.block_mut(swap).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Bool(false)),
            span,
        });
        bc.cur_block = compare;
        let mut args: Vec<_> = [a, b]
            .into_iter()
            .map(|place| {
                if access.by_ref {
                    bc.value(
                        access.row_ty.clone(),
                        Rvalue::Borrow {
                            mutable: false,
                            place,
                        },
                        span,
                    )
                } else {
                    Operand::Copy(place)
                }
            })
            .collect();
        let value = if let Some(id) = access.target {
            args.extend(self.reborrow_callback_extras(&mut bc, extras, span));
            self.emit_direct_call(&mut bc, id, args, span)
        } else {
            let callee = extras.pop().expect("captured runtime comparator");
            let dst = bc.new_temp(Type::Bool, span);
            let next = bc.func.add_block();
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                callee,
                args,
                dst: Some(Place::local(dst)),
                next,
                span,
            });
            bc.cur_block = next;
            Operand::copy_local(dst)
        };
        bc.func
            .block_mut(bc.cur_block)
            .set_term(Terminator::Return { value, span });
        bc.func.needs = self.helper_needs(&bc.func);
        self.module.add_function(bc.func)
    }
}

type InlineKeyClosure<'h> = (&'h [(ParamMode, HirPattern, Option<HirType>)], &'h HirExpr);

struct RowAccess {
    target: Option<FuncId>,
    row_ty: Type,
    by_ref: bool,
    bits: Option<u32>,
}
