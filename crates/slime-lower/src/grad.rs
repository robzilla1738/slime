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
        let deps: std::collections::BTreeMap<FuncId, std::collections::BTreeSet<FuncId>> = pending
            .iter()
            .map(|(stub_fid, primal_fid, _)| {
                (*stub_fid, reachable_grad_stubs(&self.module, *primal_fid, &stub_set))
            })
            .collect();
        let by_stub: std::collections::BTreeMap<FuncId, (FuncId, MirSpan)> = pending
            .iter()
            .map(|(stub_fid, primal_fid, span)| (*stub_fid, (*primal_fid, *span)))
            .collect();
        // Differentiate nested `grad(...)` targets bottom-up (callees before callers);
        // reject only recursive/mutually recursive `grad(...)` cycles.
        let mut ordered = Vec::with_capacity(pending.len());
        let mut remaining: std::collections::BTreeSet<FuncId> = stub_set.clone();
        while !remaining.is_empty() {
            let next = remaining
                .iter()
                .copied()
                .find(|sf| deps.get(sf).map_or(true, |ds| ds.iter().all(|d| !remaining.contains(d))));
            let Some(sf) = next else {
                for sf in remaining {
                    let (primal_fid, call_span) = by_stub[&sf];
                    let primal_name = self.module.functions[primal_fid.index()].name.clone();
                    let src = SrcSpan::new(
                        slime_diagnostics::FileId(call_span.file),
                        call_span.start,
                        call_span.end,
                    );
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "recursive nested `grad(...)` cycle involving `{primal_name}` is not supported"
                        ))
                        .with_code("E_AD_UNSUPPORTED_OP")
                        .with_primary(src, "break recursive `grad(...)` cycle"),
                    );
                }
                break;
            };
            remaining.remove(&sf);
            let (primal_fid, call_span) = by_stub[&sf];
            ordered.push((sf, primal_fid, call_span));
        }
        let mut failed_stubs = std::collections::BTreeSet::new();
        for (stub_fid, primal_fid, call_span) in ordered {
            let primal_name = self.module.functions[primal_fid.index()].name.clone();
            if deps.get(&stub_fid).is_some_and(|ds| ds.iter().any(|d| failed_stubs.contains(d))) {
                failed_stubs.insert(stub_fid);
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
                        if let Err(reason) = self.adapt_grad_stub(stub_fid, report.func_id) {
                            let src = SrcSpan::new(
                                slime_diagnostics::FileId(call_span.file),
                                call_span.start,
                                call_span.end,
                            );
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "`grad({primal_name})` return layout mismatch: expected `{expected_ret:?}`, got `{actual_ret:?}` ({reason})"
                                ))
                                .with_code("E_AD_INTERNAL")
                                .with_primary(src, "unsupported `grad` signature"),
                            );
                        }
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
                    failed_stubs.insert(stub_fid);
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

    /// MIR returns struct gradients as shadow structs holding only the differentiable
    /// fields. Rebuild the stub to call the generated gradient and return the surface
    /// types the checker promised, with every non-differentiable struct field zero.
    fn adapt_grad_stub(&mut self, stub_fid: FuncId, grad_fid: FuncId) -> Result<(), String> {
        let grad = &self.module.functions[grad_fid.index()];
        let from = grad.ret_ty.clone();
        let grad_params: Vec<Type> = grad.param_locals().iter().map(|l| l.ty.clone()).collect();
        let mut stub = self.module.functions[stub_fid.index()].clone();
        let stub_params: Vec<Type> = stub.param_locals().iter().map(|l| l.ty.clone()).collect();
        if grad_params != stub_params {
            return Err(format!("parameters differ: {grad_params:?} vs {stub_params:?}"));
        }
        let to = stub.ret_ty.clone();
        let span = stub.span;
        stub.blocks.clear();
        let entry = stub.add_block();
        stub.entry_block = entry;
        let raw = stub.add_local("__ad_tangent", from.clone(), false, span);
        let mut cur = stub.add_block();
        let args = stub
            .param_locals()
            .iter()
            .map(|l| Operand::move_local(l.id))
            .collect();
        stub.block_mut(entry).set_term(Terminator::Call {
            callee: Operand::FuncRef(grad_fid),
            args,
            dst: Some(Place::local(raw)),
            next: cur,
            span,
        });
        let mut tmap = slime_mir::autodiff::TangentMap::new();
        let value = convert_tangent(
            &mut self.module,
            &mut tmap,
            &mut stub,
            &mut cur,
            Place::local(raw),
            &from,
            &to,
            span,
        )?;
        stub.block_mut(cur).set_term(Terminator::Return { value, span });
        self.module.functions[grad_fid.index()].name.push_str("_tangent");
        self.module.functions[stub_fid.index()] = stub;
        Ok(())
    }
}

/// Rebuilds a surface-typed gradient from the MIR tangent value at `src`.
#[allow(clippy::too_many_arguments)]
fn convert_tangent(
    module: &mut Module,
    tmap: &mut slime_mir::autodiff::TangentMap,
    func: &mut Function,
    bb: &mut BlockId,
    src: Place,
    from: &Type,
    to: &Type,
    span: MirSpan,
) -> Result<Operand, String> {
    if from == to {
        return Ok(Operand::Copy(src));
    }
    match (from, to) {
        (Type::Tuple(parts), Type::Tuple(targets)) if parts.len() == targets.len() => {
            let mut operands = Vec::with_capacity(targets.len());
            for (i, (part, target)) in parts.iter().zip(targets).enumerate() {
                let field = src.clone().field(i as u32);
                operands.push(convert_tangent(module, tmap, func, bb, field, part, target, span)?);
            }
            Ok(aggregate(func, *bb, to, AggregateKind::Tuple, operands, span))
        }
        (Type::Struct(_), Type::Struct(sid)) => {
            if tmap.tangent_type(module, to).as_ref() != Some(from) {
                return Err(format!("{from:?} is not the tangent of {to:?}"));
            }
            let layout = tmap.struct_layout(*sid).ok_or("missing tangent layout")?.clone();
            let fields: Vec<Type> =
                module.structs[sid.index()].fields.iter().map(|f| f.ty.clone()).collect();
            let mut operands = Vec::with_capacity(fields.len());
            for (field_ty, slot) in fields.iter().zip(&layout.field_map) {
                operands.push(match slot {
                    Some(t) => {
                        let tangent_ty = &layout.tangent_fields[*t as usize];
                        let field = src.clone().field(*t);
                        convert_tangent(module, tmap, func, bb, field, tangent_ty, field_ty, span)?
                    }
                    None => slime_mir::autodiff::types::emit_zero_value(module, func, *bb, field_ty, span),
                });
            }
            Ok(aggregate(func, *bb, to, AggregateKind::Struct(*sid), operands, span))
        }
        (Type::Array(part, n), Type::Array(target, m)) if n == m => {
            let zero = slime_mir::autodiff::types::emit_zero_value(module, func, *bb, to, span);
            let out = func.add_local("__ad_grad", to.clone(), true, span);
            let index = func.add_local("__ad_grad_index", Type::U32, true, span);
            func.block_mut(*bb).push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Use(zero),
                span,
            });
            func.block_mut(*bb).push(Statement::Assign {
                place: Place::local(index),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                span,
            });
            let head = func.add_block();
            let body = func.add_block();
            let done = func.add_block();
            func.block_mut(*bb).set_term(Terminator::Goto(head));
            let more = func.add_local("__ad_grad_more", Type::Bool, true, span);
            func.block_mut(head).push(Statement::Assign {
                place: Place::local(more),
                rvalue: Rvalue::BinaryOp {
                    op: slime_mir::BinOp::Lt,
                    lhs: Operand::copy_local(index),
                    rhs: Operand::Const(ConstValue::U32(*n)),
                },
                span,
            });
            func.block_mut(head).set_term(Terminator::Branch {
                cond: Operand::copy_local(more),
                then_block: body,
                else_block: done,
                span,
            });
            *bb = body;
            let element = src.index(index);
            let value = convert_tangent(module, tmap, func, bb, element, part, target, span)?;
            func.block_mut(*bb).push(Statement::Assign {
                place: Place::local(out).index(index),
                rvalue: Rvalue::Use(value),
                span,
            });
            func.block_mut(*bb).push(Statement::Assign {
                place: Place::local(index),
                rvalue: Rvalue::BinaryOp {
                    op: slime_mir::BinOp::WrapAdd,
                    lhs: Operand::copy_local(index),
                    rhs: Operand::Const(ConstValue::U32(1)),
                },
                span,
            });
            func.block_mut(*bb).set_term(Terminator::Goto(head));
            *bb = done;
            Ok(Operand::Move(Place::local(out)))
        }
        _ => Err(format!("no conversion from {from:?} to {to:?}")),
    }
}

fn aggregate(
    func: &mut Function,
    bb: BlockId,
    ty: &Type,
    kind: AggregateKind,
    operands: Vec<Operand>,
    span: MirSpan,
) -> Operand {
    let out = func.add_local("__ad_grad", ty.clone(), true, span);
    func.block_mut(bb).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate { kind, operands },
        span,
    });
    Operand::Move(Place::local(out))
}

fn reachable_grad_stubs(
    module: &Module,
    root: FuncId,
    stubs: &std::collections::BTreeSet<FuncId>,
) -> std::collections::BTreeSet<FuncId> {
    let mut found = std::collections::BTreeSet::new();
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
                    found.insert(*callee);
                } else {
                    stack.push(*callee);
                }
            }
        }
    }
    found
}
