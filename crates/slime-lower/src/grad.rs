//! Surface lowering for `grad(f)(args...)` onto `slime_mir::autodiff::build_reverse_grad`.

use super::*;

impl<'a> MirLowerCtx<'a> {
    pub(crate) fn lower_grad_call(
        &mut self,
        bc: &mut BodyCtx,
        grad_args: &[HirCallArg],
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Operand {
        let Some(target_arg) = grad_args.first() else {
            return self.unsupported_value(span, "expected function argument to `grad`");
        };
        let HirExprKind::Path {
            res: Resolution::Def(raw_did),
            ..
        } = &target_arg.value.kind
        else {
            return self.unsupported_value(span, "`grad` requires a direct function name");
        };
        let target_did = self.cond_redirects.get(raw_did).copied().unwrap_or(*raw_did);
        let Some(hfn) = self.hir.fns.get(&target_did) else {
            return self.unsupported_value(span, "`grad` target is not a function");
        };
        let Some(primal_fid) = self.lookup_func(&target_did) else {
            return self.unsupported_value(span, "`grad` target function was not lowered");
        };
        let mut slots = Vec::with_capacity(args.len());
        let mut next_positional = 0usize;
        for a in args {
            let i = if let Some(label) = &a.label {
                hfn.params.iter().position(|p| p.name == *label)
            } else {
                let i = next_positional;
                next_positional += 1;
                Some(i)
            };
            let Some(i) = i.filter(|&i| i < hfn.params.len()) else {
                return self.unsupported_value(Self::mir_span(a.span), "unmatched call argument");
            };
            slots.push(i);
        }
        let mut evaluated: Vec<Option<Operand>> = vec![None; hfn.params.len()];
        for (a, i) in args.iter().zip(slots) {
            let expected = self.module.functions[primal_fid.index()]
                .locals
                .get(i)
                .map(|l| l.ty.clone());
            let val = match expected {
                Some(ty) => self.lower_expr_coerced(bc, &a.value, &ty, Self::mir_span(a.span)),
                None => self.lower_expr(bc, &a.value),
            };
            evaluated[i] = Some(self.freeze_call_operand(bc, val, Self::mir_span(a.span)));
        }
        let mut call_args = Vec::with_capacity(hfn.params.len());
        let mut saved_locals = Vec::new();
        for (i, p) in hfn.params.iter().enumerate() {
            let op = if let Some(op) = evaluated[i].take() {
                op
            } else if let Some(ref def_expr) = p.default {
                let expected = self.module.functions[primal_fid.index()]
                    .locals
                    .get(i)
                    .map(|l| l.ty.clone());
                let val = match expected {
                    Some(ty) => self.lower_expr_coerced(bc, def_expr, &ty, Self::mir_span(def_expr.span)),
                    None => self.lower_expr(bc, def_expr),
                };
                self.freeze_call_operand(bc, val, Self::mir_span(def_expr.span))
            } else {
                return self.unsupported_value(span, "missing argument in `grad` call");
            };
            if hfn.params[i + 1..].iter().any(|later| later.default.is_some()) {
                let ty = self.operand_ty(&bc.func, &op);
                let tmp = bc.value_local(op.clone(), ty, span);
                saved_locals.push((p.local, bc.locals.insert(p.local, tmp)));
            }
            call_args.push(op);
        }
        for (hl, prev) in saved_locals.into_iter().rev() {
            match prev {
                Some(v) => { bc.locals.insert(hl, v); }
                None => { bc.locals.remove(&hl); }
            }
        }
        let ret_ty = self
            .check
            .expr_types
            .get(&call_hir_id)
            .map(|ty| self.lower_checked_ty(&slime_check::ty::subst_ty(ty, &self.type_args)))
            .unwrap_or(Type::Unit);
        let stub_fid = self.get_or_create_grad_stub(primal_fid, ret_ty, span);
        self.emit_direct_call(bc, stub_fid, call_args, span)
    }

    fn get_or_create_grad_stub(&mut self, primal_fid: FuncId, ret_ty: Type, span: MirSpan) -> FuncId {
        if let Some(&stub_fid) = self.grad_stubs.get(&primal_fid) {
            return stub_fid;
        }
        let primal = &self.module.functions[primal_fid.index()];
        let name = format!("__ad_grad_{}_{}", primal.name, primal_fid.0);
        let mut stub = Function::new(name, ret_ty, span);
        for p in primal.locals.iter().take(primal.param_count) {
            stub.add_param(p.name.clone(), p.ty.clone(), p.mutable, p.span);
        }
        // Replaced in `finish_grads()` once all primal bodies are lowered.
        let entry = stub.add_block();
        stub.block_mut(entry).set_term(Terminator::Trap {
            code: TrapCode::Unreachable,
            span,
        });
        let stub_fid = self.module.add_function(stub);
        self.grad_stubs.insert(primal_fid, stub_fid);
        self.pending_grads.push((stub_fid, primal_fid, span));
        stub_fid
    }

    pub(super) fn finish_grads(&mut self) {
        let pending = std::mem::take(&mut self.pending_grads);
        let stub_set: std::collections::BTreeSet<FuncId> =
            pending.iter().map(|(stub_fid, _, _)| *stub_fid).collect();
        for (stub_fid, primal_fid, call_span) in pending {
            let primal_name = self.module.functions[primal_fid.index()].name.clone();
            if calls_any_grad_stub(&self.module, primal_fid, &stub_set) {
                let src = SrcSpan::new(
                    slime_diagnostics::FileId(call_span.file),
                    call_span.start,
                    call_span.end,
                );
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "nested `grad(...)` inside `{primal_name}` is not yet supported"
                    ))
                    .with_code("E_AD_UNSUPPORTED_OP")
                    .with_primary(src, "remove nested `grad(...)` call from differentiated target"),
                );
                continue;
            }
            let opts = slime_mir::autodiff::AutodiffOptions {
                mode: slime_mir::autodiff::DiffMode::ReverseGrad,
                memory_budget: slime_mir::autodiff::MemoryBudget::Unlimited,
                active_params: None,
                allow_piecewise: true,
                strict_ieee: true,
                generated_name: Some(format!("__ad_grad_{primal_name}_{}", primal_fid.0)),
            };
            match slime_mir::autodiff::build_reverse_grad(&mut self.module, primal_fid, &opts) {
                Ok(report) => {
                    let expected_ret = self.module.functions[stub_fid.index()].ret_ty.clone();
                    let actual_ret = self.module.functions[report.func_id.index()].ret_ty.clone();
                    if actual_ret != expected_ret {
                        let src = SrcSpan::new(
                            slime_diagnostics::FileId(call_span.file),
                            call_span.start,
                            call_span.end,
                        );
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`grad({primal_name})` return layout mismatch: expected `{expected_ret:?}`, got `{actual_ret:?}`"
                            ))
                            .with_code("E_AD_INTERNAL")
                            .with_primary(src, "unsupported `grad` signature"),
                        );
                        continue;
                    }
                    if report.func_id.index() + 1 == self.module.functions.len() {
                        let mut generated = self.module.functions.pop().expect("appended grad fn");
                        generated.id = stub_fid;
                        self.module.functions[stub_fid.index()] = generated;
                    } else {
                        for func in &mut self.module.functions {
                            for block in &mut func.blocks {
                                if let Terminator::Call { callee: Operand::FuncRef(fid), .. } =
                                    &mut block.terminator
                                {
                                    if *fid == stub_fid {
                                        *fid = report.func_id;
                                    }
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    let mir_span = if err.span.is_synthetic() { call_span } else { err.span };
                    let src = SrcSpan::new(
                        slime_diagnostics::FileId(mir_span.file),
                        mir_span.start,
                        mir_span.end,
                    );
                    self.diagnostics.push(
                        Diagnostic::error(err.message)
                            .with_code(err.code)
                            .with_primary(src, format!("cannot differentiate `{}`", err.func)),
                    );
                }
            }
        }
    }
}

fn calls_any_grad_stub(
    module: &Module,
    root: FuncId,
    stubs: &std::collections::BTreeSet<FuncId>,
) -> bool {
    let mut visited = std::collections::BTreeSet::new();
    let mut stack = vec![root];
    while let Some(fid) = stack.pop() {
        if !visited.insert(fid) {
            continue;
        }
        let Some(func) = module.functions.get(fid.index()) else {
            continue;
        };
        for block in &func.blocks {
            if let Terminator::Call { callee: Operand::FuncRef(callee), .. } = &block.terminator {
                if stubs.contains(callee) {
                    return true;
                }
                stack.push(*callee);
            }
        }
    }
    false
}
