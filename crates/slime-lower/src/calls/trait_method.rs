//! Trait, generic-impl, blanket-impl, and default trait method lowering for specialized receivers.

use super::*;

impl MirLowerCtx<'_> {
    // Direct and trait-bounded calls both use the checked implementation.
    // Keep an explicit bound's type argument intact, including view types.
    pub(crate) fn lower_builtin_bound(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call: HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        // A static T.method(...) selects an implementation using T, but
        // never passes a runtime receiver to that function.
        if !self.check.call_trait_ids.contains_key(&call)
            || matches!(base.kind, HirExprKind::Path { res: Resolution::TypeParam(..), .. })
        {
            return None;
        }
        let concrete = self.effective_expr_ty(base)?;
        let receiver = match (&concrete, self.check.expr_types.get(&base.id)) {
            (_, Some(Ty::TypeParam(..))) => &concrete,
            (Ty::View(t) | Ty::MutView(t), _) => t.as_ref(),
            _ => &concrete,
        };
        if matches!(receiver, Ty::Named(..)) {
            return None;
        }
        let (mid, impl_args) = self.check.concrete_bound_method(
            self.hir, call, receiver, method, &self.type_args,
        )?;
        let hfn = self.hir.fns.get(&mid)?;
        let mut actual = Vec::with_capacity(args.len() + 1);
        actual.push(HirCallArg {
            label: None,
            mode: ArgMode::Normal,
            value: base.clone(),
            span: base.span,
        });
        actual.extend_from_slice(args);
        Some(self.lower_known_call_with_recv(bc, hfn, &actual, call, Some(&impl_args), span))
    }

    fn resolve_named_overload(
        &self,
        call_hir_id: HirId,
        did: DefId,
        method: &str,
        args: &[HirCallArg],
    ) -> Option<DefId> {
        self.check
            .call_trait_ids
            .get(&call_hir_id)
            .and_then(|&tid| {
                let cands = self
                    .hir
                    .all_trait_impl_methods
                    .get(&(did, method.to_owned()))?;
                let matching: Vec<_> = cands.iter().filter(|c| c.trait_id == tid).collect();
                if matching.len() > 1 {
                    matching
                        .iter()
                        .find(|c| {
                            let Some(hfn) = self.hir.fns.get(&c.fn_id) else {
                                return false;
                            };
                            hfn.params.iter().skip(1).zip(args).all(|(p, a)| {
                                let Some(pty) = p.ty.as_ref() else {
                                    return false;
                                };
                                let expected = slime_check::resolve_hir_type(self.hir, pty);
                                let got = self
                                    .check
                                    .expr_types
                                    .get(&a.value.id)
                                    .map(|t| slime_check::ty::subst_ty(t, &self.type_args));
                                got.as_ref() == Some(&expected)
                            })
                        })
                        .map(|c| &c.fn_id)
                } else {
                    matching.first().map(|c| &c.fn_id)
                }
            })
            .or_else(|| self.resolve_method_def_id(did, method, call_hir_id))
            .copied()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lower_named_method_call(
        &mut self,
        bc: &mut BodyCtx,
        call_hir_id: HirId,
        did: DefId,
        recv_args: &[Ty],
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        // Distinct specializations of one nominal receiver share its DefId.
        // Select using the full instantiated type before considering method
        // arguments (which may be identical or absent).
        let concrete = Ty::Named(did, recv_args.to_vec());
        let bound = self.check.concrete_bound_method(self.hir, call_hir_id, &concrete, method, &self.type_args);
        let impl_args = bound.as_ref().map_or(recv_args, |(_, args)| args.as_slice());
        let resolved_mid = bound.as_ref().map(|(id, _)| *id).or_else(|| {
            self.resolve_named_overload(call_hir_id, did, method, args)
        });
        if let Some(mid) = resolved_mid {
            if let Some(hfn) = self.hir.fns.get(&mid) {
                if self.lookup_func(&mid).is_some()
                    || (callbacks::is_template(hfn) && hfn.body.is_some())
                {
                    let mut actual = Vec::with_capacity(args.len() + 1);
                    actual.push(HirCallArg {
                        label: None,
                        mode: ArgMode::Normal,
                        value: base.clone(),
                        span: base.span,
                    });
                    actual.extend_from_slice(args);
                    return Some(self.lower_known_call_with_recv(
                        bc,
                        hfn,
                        &actual,
                        call_hir_id,
                        Some(impl_args),
                        span,
                    ));
                }
            }
            return None;
        }
        let &trait_id = self.check.call_trait_ids.get(&call_hir_id)?;
        let conc_ty = concrete;
        let blanket_fn = self.hir.impls.iter().find_map(|imp| {
            if imp.trait_id != Some(trait_id) {
                return None;
            }
            let target = slime_check::resolve_hir_type(self.hir, &imp.target);
            if !matches!(target, Ty::TypeParam(..)) {
                return None;
            }
            imp.methods.iter().find_map(|m| {
                self.hir
                    .fns
                    .get(m)
                    .filter(|f| f.name == method && f.body.is_some())
                    .cloned()
            })
        });
        if let Some(bfn) = blanket_fn {
            let mut actual = Vec::with_capacity(args.len() + 1);
            actual.push(HirCallArg {
                label: None,
                mode: ArgMode::Normal,
                value: base.clone(),
                span: base.span,
            });
            actual.extend_from_slice(args);
            let mut targs = vec![conc_ty];
            if targs.len() < bfn.generics.len() {
                if let Some(extra) = self.check.call_type_args.get(&call_hir_id) {
                    targs.extend(extra.iter().cloned());
                }
                targs.resize(bfn.generics.len(), Ty::Error);
            }
            return Some(self.lower_known_call_instance(
                bc, &bfn, &actual, call_hir_id, targs, span,
            ));
        }
        let tfn = self.hir.traits.get(&trait_id).and_then(|tr| {
            tr.methods
                .iter()
                .filter_map(|m| self.hir.fns.get(m))
                .find(|f| f.name == method && f.body.is_some())
                .cloned()
        })?;
        let fid = self.lower_default_trait_method(trait_id, &tfn, &conc_ty);
        let fparams: Vec<(Type, bool)> = self.module.functions[fid.index()]
            .locals
            .iter()
            .take(self.module.functions[fid.index()].param_count)
            .map(|l| (l.ty.clone(), l.mutable))
            .collect();
        let fret = self.module.functions[fid.index()].ret_ty.clone();
        let mut call_args = Vec::with_capacity(args.len() + 1);
        if let Some((self_ty, self_mut)) = fparams.first() {
            let self_op = match self_ty {
                Type::Ref { mutable, .. } => {
                    let p = self.materialize_place(bc, base, *mutable || *self_mut, span);
                    let rty = self_ty.clone();
                    let tmp = bc.new_temp(rty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Borrow { mutable: *mutable, place: p },
                        span,
                    });
                    if *mutable {
                        Operand::Move(Place::local(tmp))
                    } else {
                        Operand::Copy(Place::local(tmp))
                    }
                }
                _ => self.lower_expr_coerced(bc, base, self_ty, span),
            };
            call_args.push(self_op);
        }
        let arg_ops_start = call_args.len();
        for (a, (pty, _)) in args.iter().zip(fparams.iter().skip(1)) {
            call_args.push(self.lower_expr_coerced(bc, &a.value, pty, span));
        }
        let mut secret_temps = self.collect_secret_arg_temps(bc, &call_args[arg_ops_start..], args);
        if arg_ops_start == 1 {
            self.note_secret_arg_temp(bc, &call_args[0], base.id, &mut secret_temps);
        }
        let dst = (fret != Type::Unit).then(|| bc.new_temp(fret, span));
        let next = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(fid),
            args: call_args,
            dst: dst.map(Place::local),
            next,
            span,
        });
        bc.cur_block = next;
        Self::emit_secret_temp_dead(bc, secret_temps, span);
        Some(
            dst.map(|d| self.read_place_op(&bc.func, Place::local(d)))
                .unwrap_or(Operand::Const(ConstValue::Unit)),
        )
    }
}
