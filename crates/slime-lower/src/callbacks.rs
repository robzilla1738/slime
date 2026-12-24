//! Non-escaping function arguments are specialized at the call site.
//! Executable code is shared. Captured values travel as ordinary MIR arguments.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Callback {
    pub index: usize,
    pub function: FuncId,
    pub captures: Vec<Type>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Specialization {
    pub definition: DefId,
    pub type_args: Vec<Ty>,
    pub parameters: Vec<Type>,
    pub result: Type,
    pub callbacks: Vec<Callback>,
}

pub(super) fn is_template(f: &HirFn) -> bool {
    !f.generics.is_empty()
        || f.params
            .iter()
            .any(|p| matches!(p.ty.as_ref().map(|t| &t.kind), Some(HirTypeKind::Fn { .. })))
}

impl MirLowerCtx<'_> {
    pub(super) fn resolve_callback(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
    ) -> Option<(FuncId, Vec<Operand>)> {
        match &expr.kind {
            HirExprKind::Path {
                res: Resolution::Def(id),
                ..
            } => self.func_map.get(id).map(|id| (*id, vec![])),
            HirExprKind::Path {
                res: Resolution::Local(id),
                ..
            } => bc.callbacks.get(id).cloned(),
            HirExprKind::Closure { params, body, .. } => {
                let Ty::Fn {
                    params: types, ret, ..
                } = self.check.expr_types.get(&expr.id)?.clone()
                else {
                    return None;
                };
                if params.iter().any(|(mode, pat, _)| {
                    *mode == ParamMode::Mut
                        || !matches!(
                            pat.kind,
                            HirPatternKind::Binding { .. } | HirPatternKind::Wildcard
                        )
                }) {
                    return None;
                }
                let args = types
                    .iter()
                    .map(|(_, t)| self.lower_checked_ty(t))
                    .collect();
                let ret = self.lower_checked_ty(&ret);
                Some(self.synthesize_value_callback(
                    bc,
                    "closure",
                    args,
                    params,
                    ret,
                    body,
                    Self::mir_span(expr.span),
                ))
            }
            _ => None,
        }
    }

    pub(super) fn emit_direct_call(
        &self,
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
