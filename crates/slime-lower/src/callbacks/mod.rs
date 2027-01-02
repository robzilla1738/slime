//! Non-escaping function arguments are specialized at the call site.
//! Executable code is shared. Captured values travel as ordinary MIR arguments.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Callback {
    pub index: usize,
    pub function: FuncId,
    pub captures: Vec<Type>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Specialization {
    pub definition: DefId,
    pub type_args: Vec<Ty>,
    pub parameters: Vec<Type>,
    pub result: Type,
    pub callbacks: Vec<Callback>,
    pub fixed_clock: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct TemplateAlias {
    pub definition: DefId,
    pub reference: HirId,
}

pub(crate) fn is_callback_param(function: &HirFn, param: &slime_hir::HirParam) -> bool {
    match param.ty.as_ref().map(|ty| &ty.kind) {
        Some(HirTypeKind::Fn { .. }) => true,
        Some(HirTypeKind::Named { res: Resolution::TypeParam(idx, _), .. }) => function
            .generics
            .get(*idx as usize)
            .is_some_and(|gp| !gp.fn_bounds.is_empty()),
        _ => false,
    }
}

fn has_callback_parameters(function: &HirFn) -> bool {
    function.params.iter().any(|param| is_callback_param(function, param))
}

pub(crate) fn is_template(f: &HirFn) -> bool {
    !f.generics.is_empty() || has_callback_parameters(f)
}

pub(crate) fn argument_mode(mode: ArgMode, expected: Option<&Type>) -> ParamMode {
    match mode {
        ArgMode::Take => ParamMode::Take,
        ArgMode::Mut => ParamMode::Mut,
        ArgMode::Normal if matches!(expected, Some(Type::Ref { mutable: true, .. })) => {
            ParamMode::Mut
        }
        ArgMode::Normal => ParamMode::Read,
    }
}

impl MirLowerCtx<'_> {
    pub(super) fn helper_needs(&self, function: &Function) -> CapabilitySet {
        let mut needs = CapabilitySet::new();
        for block in &function.blocks {
            if let Terminator::Call { callee, .. } = &block.terminator {
                match callee {
                    Operand::FuncRef(id) => needs.caps.extend(
                        self.module.functions[id.index()].needs.caps.iter().cloned()
                    ),
                    _ => needs.caps.extend(function.needs.caps.iter().cloned()),
                }
            }
            for statement in &block.stmts {
                let callback = match statement {
                    Statement::CapabilityCall { cap, .. } => {
                        needs.insert(cap);
                        continue;
                    }
                    Statement::TableRetainMut { callback, .. }
                    | Statement::TablePairMut { callback, .. }
                    | Statement::TableForEachPairMut { callback, .. }
                    | Statement::ColumnsRetainMut { callback, .. }
                    | Statement::ColumnsWithAt { callback, .. } => callback,
                    _ => continue,
                };
                needs.caps.extend(self.module.functions[callback.index()].needs.caps.iter().cloned());
            }
        }
        needs
    }

    pub(super) fn template_alias(&self, bc: &BodyCtx, expr: &HirExpr) -> Option<TemplateAlias> {
        match &expr.kind {
            HirExprKind::Path { res: Resolution::Def(id), .. } => {
                let function = self.hir.fns.get(id)?;
                if function.body.is_some() && has_callback_parameters(function) {
                    return Some(TemplateAlias { definition: *id, reference: expr.id });
                }
                None
            }
            HirExprKind::Path { res: Resolution::Local(id), .. } =>
                bc.template_aliases.get(id).copied(),
            _ => None,
        }
    }

    pub(super) fn named_function_value(&mut self, expr: &HirExpr, id: DefId) -> Option<FuncId> {
        self.named_function_instance(expr.id, id, false)
    }

    pub(super) fn named_function_instance(
        &mut self,
        reference: HirId,
        id: DefId,
        fixed_clock: bool,
    ) -> Option<FuncId> {
        if !fixed_clock {
            if let Some(function) = self.lookup_func(&id) {
                return Some(function);
            }
        }
        let function = self.hir.fns.get(&id)?;
        function.body.as_ref()?;
        // Runtime-selected helpers receive concrete callback pointers. Their
        // signature is shared across all targets of this selection.
        // The value's signature is instantiated at the path expression.
        // Preserve the semantic arguments as well as the lowered ABI types:
        // distinct source types can use the same MIR representation.
        if !function.generics.is_empty() {
            self.check.call_type_args.get(&reference)?;
        }
        let type_args = self.specialization_args(function, reference, None);
        if type_args
            .iter()
            .any(|ty| matches!(ty, Ty::Infer(_) | Ty::Error | Ty::TypeParam(..)))
        {
            return None;
        }
        let checked = slime_check::ty::subst_ty(self.check.expr_types.get(&reference)?, &self.type_args);
        let Ty::Fn { params, ret, .. } = checked else {
            return None;
        };
        let params: Vec<_> = params
            .iter()
            .map(|(mode, ty)| {
                let inner = self.lower_checked_ty(ty);
                t10::abi_param_ty(&self.module, *mode, inner)
            })
            .collect();
        let ret = self.lower_checked_ty(&ret);
        Some(self.monomorphize_fn(function, &params, ret, &[], type_args, fixed_clock))
    }

    pub(super) fn function_value_type(&mut self, id: FuncId) -> Type {
        let function = &self.module.functions[id.index()];
        Type::Func(self.module.intern_sig(slime_mir::FuncSig {
            params: function.locals[..function.param_count]
                .iter()
                .map(|param| param.ty.clone())
                .collect(),
            ret: function.ret_ty.clone(),
        }))
    }

    pub(super) fn resolve_callback(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
    ) -> Option<(FuncId, Vec<Operand>)> {
        match &expr.kind {
            HirExprKind::Path {
                res: Resolution::Def(id),
                ..
            } => {
                let clock = self.hir.fns.get(id).and_then(|function| self.clock_for(bc, function));
                let function = self.named_function_instance(expr.id, *id, clock.is_some())?;
                Some((function, clock.into_iter().map(Operand::copy_local).collect()))
            }
            HirExprKind::Path {
                res: Resolution::Local(id),
                ..
            } => bc.callbacks.get(id).cloned(),
            HirExprKind::Closure { params, body, .. } => {
                let (types, ret) = match self.check.expr_types.get(&expr.id)?.clone() {
                    Ty::Fn { params, ret, .. } | Ty::Closure { params, ret, .. } => (params, ret),
                    _ => return None,
                };
                if params.iter().any(|(_, pat, _)| {
                    !matches!(pat.kind, HirPatternKind::Binding { .. } | HirPatternKind::Wildcard)
                }) {
                    return None;
                }
                // Inline and let-bound closures use the same parameter ABI.
                // Borrowing a parameter is independent of capturing a local.
                let args: Vec<Type> = types
                    .iter()
                    .map(|(mode, t)| {
                        let inner = self.lower_checked_ty(t);
                        t10::abi_param_ty(&self.module, *mode, inner)
                    })
                    .collect();
                let by_refs: Vec<_> = args.iter().map(|ty| matches!(ty, Type::Ref { .. })).collect();
                let ret = self.lower_checked_ty(&ret);
                Some(self.synthesize_closure_callback(
                    bc, "closure", args, params, ret, body, Self::mir_span(expr.span),
                    &by_refs, false,
                ))
            }
            _ => None,
        }
    }

    pub(super) fn emit_direct_call(
        &mut self,
        bc: &mut BodyCtx,
        target_fid: FuncId,
        call_args: Vec<Operand>,
        span: MirSpan,
    ) -> Operand {
        let ret_ty = self.module.functions[target_fid.index()].ret_ty.clone();
        let dst = if ret_ty != Type::Unit {
            Some(bc.new_temp(ret_ty, span))
        } else {
            None
        };
        self.record_call_cleanup(bc, span);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(target_fid),
            args: call_args,
            dst: dst.map(Place::local),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        dst.map(|l| self.read_place_op(&bc.func, Place::local(l)))
            .unwrap_or(Operand::Const(ConstValue::Unit))
    }
}
