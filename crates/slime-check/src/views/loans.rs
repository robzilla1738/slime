use super::*;

/// Qualified variant constructors carry the loans of their arguments.
/// The receiver in `Kind.Data(bytes)` names a type, never the storage.
pub(crate) fn variant_inputs<'a>(
    hir: &slime_hir::HirModule,
    types: &crate::checker::HirIdMap<Ty>,
    expr: &'a HirExpr,
) -> Option<&'a [HirCallArg]> {
    match &expr.kind {
        HirExprKind::Call { callee, args, .. }
            if matches!(callee_resolution(callee), Some(Resolution::Variant(..))) => Some(args),
        HirExprKind::MethodCall { base, method, args, .. } => {
            let Ty::TypeRef(receiver) = types.get(&base.id)? else { return None };
            let Ty::Named(id, _) = receiver.as_ref() else { return None };
            hir.enums.get(id)?.variants.iter().any(|v| v.name == *method).then_some(args)
        }
        _ => None,
    }
}

// An array expression keeps its own type in HIR even when a constructor
// borrows it as a slice. Inspect the destination slot before deciding that
// the argument cannot carry a loan. Other fields might own their arrays.
fn constructor_slot(
    hir: &slime_hir::HirModule,
    expr: &HirExpr,
    owner: Option<&Ty>,
    index: usize,
    label: Option<&str>,
) -> Option<Ty> {
    let name = match &expr.kind {
        HirExprKind::EnumShorthand { name, .. } => Some(name),
        HirExprKind::MethodCall { method, .. } => Some(method),
        _ => None,
    };
    let (id, args) = match owner? {
        Ty::Option(t) => return Some(t.as_ref().clone()),
        Ty::Result(ok, err) => return match name?.as_str() {
            "Ok" => Some(ok.as_ref().clone()),
            "Err" => Some(err.as_ref().clone()),
            _ => None,
        },
        Ty::Named(id, args) => (id, args),
        _ => return None,
    };
    let named = |fields: &[slime_hir::HirField]| {
        let label = label?;
        fields.iter().find(|field| field.name == label).map(|f| resolve_hir_type(hir, &f.ty))
    };
    let ty = if let Some(record) = hir.structs.get(id) {
        named(&record.fields)?
    } else {
        let variants = &hir.enums.get(id)?.variants;
        let variant = match &expr.kind {
            HirExprKind::StructLit { res: Resolution::Variant(_, i), .. } => variants.get(*i)?,
            HirExprKind::Call { callee, .. } => {
                let Resolution::Variant(_, i) = callee_resolution(callee)? else { return None };
                variants.get(*i)?
            }
            _ => variants.iter().find(|v| Some(&v.name) == name)?,
        };
        match &variant.kind {
            slime_hir::HirVariantKind::Tuple(types) => resolve_hir_type(hir, types.get(index)?),
            slime_hir::HirVariantKind::Struct(fields) => named(fields)?,
            slime_hir::HirVariantKind::Unit => return None,
        }
    };
    Some(subst_ty(&ty, args))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_expr_view_origins(
    hir: &slime_hir::HirModule,
    expr: &HirExpr,
    expected_ty: Option<&Ty>,
    expr_types: &crate::checker::HirIdMap<Ty>,
    fn_sigs: &HashMap<DefId, SharedSignature>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
    borrowed_views: &HashMap<LocalId, BorrowedViewInfo>,
    out: &mut Vec<(LocalId, Span)>,
    temps: &mut Vec<Span>,
) {
    if expected_ty.is_some_and(|t| !contains_return_view_in(hir, t)) {
        return;
    }
    // A loan reaching an owned collection returned by a call ends at this
    // temporary. Its inputs do not give the returned allocation a lifetime.
    if matches!(expr.kind, HirExprKind::Call { .. } | HirExprKind::MethodCall { .. })
        && matches!(expr_types.get(&expr.id), Some(Ty::String | Ty::VecList(_) | Ty::Map(..) | Ty::Box(_)))
    {
        temps.push(expr.span);
        return;
    }
    let owner = expected_ty.or_else(|| expr_types.get(&expr.id));
    let constructor = match &expr.kind {
        HirExprKind::EnumShorthand { args: Some(args), .. } => Some(args.as_slice()),
        _ => variant_inputs(hir, expr_types, expr),
    };
    if let Some(args) = constructor {
        for (index, arg) in args.iter().enumerate() {
            let slot = constructor_slot(hir, expr, owner, index, arg.label.as_deref());
            let ty = slot.as_ref().or_else(|| expr_types.get(&arg.value.id));
            if ty.map_or(true, |t| contains_return_view_in(hir, t)) {
                collect_expr_view_origins(hir, &arg.value, slot.as_ref(), expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        return;
    }
    match &expr.kind {
        // String literals are static storage with no local owner.
        HirExprKind::Literal(Literal::String(_) | Literal::RawString { .. }) => {}
        HirExprKind::Array(_) | HirExprKind::ArrayRepeat { .. } => {
            if expected_ty.is_some_and(|t| contains_return_view_in(hir, t))
                || expr_types.get(&expr.id).is_some_and(|t| matches!(t, Ty::Slice(_)))
            {
                temps.push(expr.span);
            }
        }
        HirExprKind::Loop { label, body } => {
            let mut values = Vec::new();
            for_each_loop_break_block_for(body, label.as_deref(), &mut |value| values.push(value));
            for value in values {
                collect_expr_view_origins(hir, value, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        HirExprKind::Break { value: Some(value), .. } => {
            collect_expr_view_origins(hir, value, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
        }
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => {
            if let Some(owners) = borrowed_views.get(lid) {
                for source in &owners.sources {
                    out.push((source.root, expr.span));
                }
            } else {
                out.push((*lid, expr.span));
            }
        }
        HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => {
            if let Some((local, path)) = view_fields::field_path(expr) {
                if let Some(view) = borrowed_views.get(&local).filter(|v| !v.fields.is_empty()) {
                    for field in &view.fields {
                        if view_fields::overlaps(&field.path, &path) {
                            out.extend(field.sources.iter().map(|s| (s.root, expr.span)));
                        }
                    }
                    return;
                }
            }
            collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
        }
        HirExprKind::Try(base)
        | HirExprKind::TypeApply { expr: base, .. } => {
            collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
        }
        HirExprKind::Block(b) => {
            if let Some(tail) = &b.tail {
                collect_expr_view_origins(hir, tail, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            if let Some(tail) = &then_branch.tail {
                collect_expr_view_origins(hir, tail, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
            if let Some(e) = else_branch {
                collect_expr_view_origins(hir, e, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_expr_view_origins(hir, &arm.body, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        HirExprKind::Tuple(elems) => {
            let slot_tys = match expected_ty {
                Some(Ty::Tuple(ts)) => Some(ts.as_slice()),
                _ => None,
            };
            for (i, e) in elems.iter().enumerate() {
                let slot_ty = slot_tys.and_then(|ts| ts.get(i));
                if slot_ty.is_some_and(|t| contains_return_view_in(hir, t))
                    || (slot_ty.is_none() && expr_types.get(&e.id).map_or(true, |t| contains_return_view_in(hir, t)))
                {
                    collect_expr_view_origins(hir, e, slot_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                }
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            if let Some(resolution) = callee_resolution(callee) {
                match resolution {
                    Resolution::Builtin(
                        sym @ (BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err),
                    ) => {
                        if let Some(arg) = args.first() {
                            let inner_ty = match (sym, expected_ty) {
                                (BuiltinSym::Some, Some(Ty::Option(t))) => Some(t.as_ref()),
                                (BuiltinSym::Ok, Some(Ty::Result(ok, _))) => Some(ok.as_ref()),
                                (BuiltinSym::Err, Some(Ty::Result(_, err))) => Some(err.as_ref()),
                                _ => None,
                            };
                            if inner_ty.is_some_and(|t| contains_return_view_in(hir, t))
                                || (inner_ty.is_none()
                                    && expr_types
                                        .get(&arg.value.id)
                                        .map_or(true, |t| contains_return_view_in(hir, t)))
                            {
                                collect_expr_view_origins(hir, &arg.value, inner_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                            }
                        }
                        return;
                    }
                    Resolution::Def(did) => {
                        if let Some(sig) = fn_sigs.get(did) {
                            let slots = call_arg_param_indices(sig, false, args);
                            let gen = if sig.return_loans.is_empty() {
                                let arg_exprs: Vec<_> = slots
                                    .iter()
                                    .map(|&(ai, pi)| (pi, &args[ai].value))
                                    .collect();
                                generic_ret_borrowed_params(
                                    hir,
                                    sig,
                                    expr_types.get(&expr.id),
                                    expected_ty,
                                    &arg_exprs,
                                    expr_types,
                                )
                            } else {
                                Vec::new()
                            };
                            for (arg_index, param_index) in slots {
                                if sig.return_loans.borrows_param(param_index)
                                    || gen.contains(&param_index)
                                {
                                    collect_expr_view_origins(hir, &args[arg_index].value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                                }
                            }
                            return;
                        }
                    }
                    _ => {}
                }
            }
            for arg in args {
                if expr_types.get(&arg.value.id).map_or(true, |t| contains_return_view_in(hir, t)) {
                    collect_expr_view_origins(hir, &arg.value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                }
            }
        }
        HirExprKind::MethodCall {
            base,
            method,
            args,
            ..
        } => {
            if let Some(mid) = resolve_method_def(hir, base, method, expr.id, expr_types, call_trait_ids) {
                if let Some(sig) = fn_sigs.get(&mid) {
                    let is_generic_std = sig.return_loans.is_empty()
                        && hir.fns.get(&mid).is_some_and(|f| f.builtin_owner.is_some());
                    if !is_generic_std {
                        let slots = call_arg_param_indices(sig, true, args);
                        let gen = if sig.return_loans.is_empty() {
                            let mut arg_exprs = if sig.has_receiver { vec![(0, base.as_ref())] } else { Vec::new() };
                            arg_exprs.extend(slots.iter().map(|&(ai, pi)| (pi, &args[ai].value)));
                            generic_ret_borrowed_params(
                                hir,
                                sig,
                                expr_types.get(&expr.id),
                                expected_ty,
                                &arg_exprs,
                                expr_types,
                            )
                        } else {
                            Vec::new()
                        };
                        if sig.has_receiver && (sig.return_loans.borrows_param(0) || gen.contains(&0)) {
                            collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                        }
                        for (arg_index, param_index) in slots {
                            if sig.return_loans.borrows_param(param_index)
                                || gen.contains(&param_index)
                            {
                                collect_expr_view_origins(hir, &args[arg_index].value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                            }
                        }
                        return;
                    }
                }
            }
            if collection_return_loan(hir, expr_types, base, method, expr_types.get(&expr.id)).is_some() {
                collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                return;
            }
            collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            for arg in args {
                if expr_types.get(&arg.value.id).map_or(true, |t| contains_return_view_in(hir, t)) {
                    collect_expr_view_origins(hir, &arg.value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                }
            }
        }
        HirExprKind::Provide { body, .. } => {
            if let Some(tail) = &body.tail {
                collect_expr_view_origins(hir, tail, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            if matches!(expected_ty, Some(Ty::View(_) | Ty::MutView(_))) {
                temps.push(expr.span);
            } else {
                for (index, (name, fexpr, _)) in fields.iter().enumerate() {
                    let slot = constructor_slot(hir, expr, owner, index, Some(name));
                    let ty = slot.as_ref().or_else(|| expr_types.get(&fexpr.id));
                    if ty.map_or(true, |t| contains_return_view_in(hir, t)) {
                        collect_expr_view_origins(hir, fexpr, slot.as_ref(), expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                    }
                }
                if let Some(r) = rest {
                    collect_expr_view_origins(hir, r, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn collection_return_loan(
    hir: &slime_hir::HirModule,
    expr_types: &crate::checker::HirIdMap<Ty>,
    base: &HirExpr,
    method: &str,
    ret_ty: Option<&Ty>,
) -> Option<bool> {
    let base_ty = match expr_types.get(&base.id)? {
        Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
        other => other,
    };
    let ret_has_view = ret_ty.is_some_and(|t| contains_return_view_in(hir, t));
    match (base_ty, method) {
        (Ty::Array(..) | Ty::VecList(_) | Ty::Slice(_), "as_mut_slice")
        | (Ty::VecList(_), "get_mut" | "first_mut" | "last_mut")
        | (Ty::Map(..), "get_mut" | "entry")
        | (Ty::Box(_), "get_mut")
        | (Ty::MapEntry(..), "or_insert" | "or_insert_with") => Some(true),
        (Ty::Option(_), "as_view")
        | (Ty::Array(..) | Ty::VecList(_) | Ty::Slice(_), "as_slice")
        | (Ty::Slice(_), "as_utf8")
        | (Ty::String, "as_str")
        | (Ty::Owned(_), "view" | "raw" | "raw_str")
        | (Ty::String | Ty::Str | Ty::VecList(_) | Ty::Slice(_), "slice")
        | (Ty::String | Ty::Str, "trim" | "trim_start" | "trim_end" | "split_once" | "split" | "lines" | "bytes")
        | (Ty::Str | Ty::String, "as_bytes") => Some(false),
        (Ty::VecList(_), "get" | "first" | "last" | "find")
        | (Ty::Box(_) | Ty::Shared(_) | Ty::OnceLock(_), "get")
        | (Ty::OnceLock(_), "get_or_init")
        | (Ty::Map(..), "get")
            if ret_has_view =>
        {
            Some(false)
        }
        _ => None,
    }
}

pub(crate) fn resolve_method_def(
    hir: &slime_hir::HirModule,
    base: &HirExpr,
    method: &str,
    call_id: slime_hir::HirId,
    expr_types: &crate::checker::HirIdMap<Ty>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
) -> Option<DefId> {
    let base_ty = match expr_types.get(&base.id)? {
        Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
        other => other,
    };
    if let Some((sym, _)) = crate::ty::builtin_method_owner(base_ty) {
        if let Some(&mid) = hir.builtin_inherent_methods.get(&(sym, method.to_owned())) {
            return Some(mid);
        }
    }
    if let Ty::DynTrait(tid) | Ty::BoxDyn(tid) = base_ty {
        return hir.traits.get(tid).and_then(|tr| {
            tr.methods
                .iter()
                .copied()
                .find(|mid| hir.fns.get(mid).is_some_and(|f| f.name == method))
        });
    }
    let owner = match base_ty {
        Ty::Named(did, _) => Some(*did),
        Ty::View(inner) | Ty::MutView(inner) => match inner.as_ref() {
            Ty::Named(did, _) => Some(*did),
            _ => None,
        },
        Ty::TypeRef(inner) => match inner.as_ref() {
            Ty::Named(did, _) => Some(*did),
            _ => None,
        },
        _ => None,
    }?;
    if let Some(&tid) = call_trait_ids.get(&call_id) {
        if let Some(cands) = hir.all_trait_impl_methods.get(&(owner, method.to_owned())) {
            return cands.iter().find(|c| c.trait_id == tid).map(|c| c.fn_id);
        }
    }
    hir.inherent_methods
        .get(&(owner, method.to_owned()))
        .copied()
        .or_else(|| {
            hir.all_trait_impl_methods
                .get(&(owner, method.to_owned()))
                .and_then(|cs| cs.first().map(|c| c.fn_id))
        })
        .or_else(|| {
            hir.trait_impl_methods
                .get(&(owner, method.to_owned()))
                .map(|&(_, mid)| mid)
        })
}

/// Each branch can coerce different storage into the same slice type.
/// Inspect the original values before their types and origins are joined.
pub(crate) fn for_each_view_result(expr: &HirExpr, visit: &mut impl FnMut(&HirExpr)) {
    match &expr.kind {
        HirExprKind::If { then_branch, else_branch, .. } => {
            if let Some(tail) = &then_branch.tail {
                for_each_view_result(tail, visit);
            }
            if let Some(other) = else_branch {
                for_each_view_result(other, visit);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                for_each_view_result(&arm.body, visit);
            }
        }
        HirExprKind::Block(block) => {
            if let Some(tail) = &block.tail {
                for_each_view_result(tail, visit);
            }
        }
        _ => visit(expr),
    }
}

pub(crate) fn extract_place_path(expr: &HirExpr) -> Option<(LocalId, Vec<String>)> {
    match &expr.kind {
        HirExprKind::Path {
            segments,
            res: Resolution::Local(lid),
        } if segments.len() == 1 => Some((*lid, Vec::new())),
        HirExprKind::Field { base, field, .. } => {
            let (root, mut fields) = extract_place_path(base)?;
            fields.push(field.clone());
            Some((root, fields))
        }
        HirExprKind::Index { base, .. } => extract_place_path(base),
        _ => None,
    }
}

pub(crate) fn paths_overlap(a: &[String], b: &[String]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Loan {
    // Zero denotes a whole binding. Named shared fields use their one-based
    // declaration order, which is stable across branches and reassignments.
    pub(crate) slot: u32,
    pub(crate) owner: LocalId,
    pub(crate) fields: Vec<String>,
    pub(crate) mutable: bool,
    pub(crate) origin: Span,
}

pub(crate) fn may_repeat(expr: &HirExpr) -> bool {
    matches!(expr.kind,
        HirExprKind::Loop { .. } | HirExprKind::While { .. } | HirExprKind::For { .. }
        | HirExprKind::ComptimeFor { .. } | HirExprKind::Closure { .. }
    )
}

// In these contexts an assignment may not execute, or its effects may
// reach an earlier access on the next iteration. Retain all possible loans.
pub(crate) fn may_skip_or_repeat(expr: &HirExpr) -> bool {
    use slime_syntax::ast::BinaryOp;
    match &expr.kind {
        HirExprKind::Binary { op: BinaryOp::And | BinaryOp::Or, .. }
        | HirExprKind::Assert { .. } => true,
        HirExprKind::Match { arms, .. } => arms.iter().any(|a| a.guard.is_some()),
        _ => may_repeat(expr),
    }
}

/// Retain just the view transfers in a repeated region. An early copy may
/// observe a later assignment on the next iteration, including across nested
/// loops. Both passes add sources monotonically until no slot gains a loan.
#[derive(Default)]
pub(crate) struct LoopBindings {
    pub(crate) active: bool,
    writes: Vec<(LocalId, Vec<PlaceProj>, HirExpr)>,
    dependents: HashMap<Option<LocalId>, Vec<usize>>,
}

impl LoopBindings {
    pub(crate) fn begin(&mut self, expr: &HirExpr) -> bool {
        if self.active || !may_repeat(expr) {
            return false;
        }
        self.active = true;
        true
    }

    pub(crate) fn record(
        &mut self,
        local: LocalId,
        path: &[PlaceProj],
        value: &HirExpr,
        types: &HashMap<LocalId, Ty>,
    ) {
        if !self.active {
            return;
        }
        // A direct reborrow depends on one binding. Multi-input expressions
        // conservatively depend on every changed binding (the None bucket).
        let mut input = value;
        let source = loop {
            match &input.kind {
                HirExprKind::Field { base, .. } => input = base,
                HirExprKind::MethodCall { base, args, .. } if args.is_empty() => input = base,
                HirExprKind::Path { res: Resolution::Local(id), .. } => {
                    // A string owns its storage. Its identity cannot gain loans.
                    if matches!(types.get(id), Some(Ty::String)) {
                        return;
                    }
                    break Some(*id);
                }
                HirExprKind::Literal(_) => return,
                _ => break None,
            }
        };
        self.dependents.entry(source).or_default().push(self.writes.len());
        self.writes.push((local, path.to_vec(), value.clone()));
    }

    pub(crate) fn finish(&mut self) -> Option<Self> {
        self.active = false;
        (!self.writes.is_empty()).then(|| std::mem::take(self))
    }

    pub(crate) fn solve(self, mut propagate: impl FnMut(LocalId, &[PlaceProj], &HirExpr) -> bool) {
        let mut pending: Vec<_> = (0..self.writes.len()).collect();
        let mut queued = vec![true; pending.len()];
        while let Some(index) = pending.pop() {
            queued[index] = false;
            let (local, path, value) = &self.writes[index];
            if !propagate(*local, path, value) {
                continue;
            }
            for source in [Some(*local), None] {
                if let Some(readers) = self.dependents.get(&source) {
                    for &reader in readers {
                        if !queued[reader] {
                            queued[reader] = true;
                            pending.push(reader);
                        }
                    }
                }
            }
        }
    }
}

impl loan_flow::Join for Vec<Loan> {
    fn join(&mut self, other: &Self) {
        for loan in other {
            LoanAnalyzer::push_loan(self, loan.clone());
        }
    }
}

pub(crate) type Live = HashSet<(LocalId, u32)>;
pub(crate) type LoanSnapshot = loan_flow::Changes<Vec<Loan>>;

/// Runs NLL caller-side loan checking across `body` so calling any view-returning function or
/// method holds shared/exclusive loans on its `from` source arguments until the returned view's
/// last read or write.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_caller_loans(
    tctx: &crate::ty::TypeCtx,
    hir: &slime_hir::HirModule,
    params: &[HirParam],
    local_types: &HashMap<LocalId, Ty>,
    expr_types: &crate::checker::HirIdMap<Ty>,
    fn_sigs: &HashMap<DefId, SharedSignature>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
    mut_access_exprs: &HashSet<slime_hir::HirId>,
    move_access_exprs: &HashSet<slime_hir::HirId>,
    views: &HashMap<LocalId, BorrowedViewInfo>,
    closure_captures: &HashMap<LocalId, ClosureCaptures>,
    body: &HirBlock,
    diags: &mut Vec<Diagnostic>,
) {
    let mut name_to_local = LoanNames::default();
    for p in params {
        name_to_local.insert(&p.name, p.local);
    }
    let mut from_constraints = HashMap::new();
    let mut loans_by_local: HashMap<LocalId, Vec<Loan>> = HashMap::new();
    for p in params {
        if !p.from_sources.is_empty() {
            let mut allowed = Vec::new();
            for src_name in &p.from_sources {
                let Some(&src_lid) = name_to_local.get(src_name) else {
                    diags.push(
                        Diagnostic::error(format!(
                            "unknown binding `{src_name}` in `from` clause of parameter `{}`",
                            p.name
                        ))
                        .with_code("E0409")
                        .with_primary(p.span, "no parameter with this name"),
                    );
                    continue;
                };
                allowed.push(src_lid);
                let entry = loans_by_local.entry(p.local).or_default();
                LoanAnalyzer::push_loan(
                    entry,
                    Loan {
                        slot: 0,
                        owner: src_lid,
                        fields: Vec::new(),
                        mutable: false,
                        origin: p.span,
                    },
                );
            }
            from_constraints.insert(p.local, allowed);
        }
    }
    let mut analyzer = LoanAnalyzer {
        tctx,
        hir,
        local_types,
        expr_types,
        fn_sigs,
        call_trait_ids,
        mut_access_exprs,
        move_access_exprs,
        views,
        closure_captures,
        name_to_local,
        from_constraints,
        loans_by_local,
        loan_owners: HashSet::new(),
        tuple_loans_by_local: HashMap::new(),
        conditional_writes: false,
        branch_depth: 0,
        closure_depth: 0,
        loops: LoopBindings::default(),
        branches: loan_flow::Branches::new(),
        joins: HashMap::new(),
        rewind: HashMap::new(),
        emitted: HashSet::new(),
        diags,
    };
    analyzer.collect_block(body);
    if analyzer.loans_by_local.is_empty() {
        return;
    }
    // Include states restored during the backward walk. A retired owner may
    // still need protection at a point before its slot was overwritten.
    let saved = analyzer.rewind.values().chain(analyzer.joins.values())
        .flatten().map(|(_, loans)| loans);
    for loans in analyzer.loans_by_local.values().chain(saved) {
        analyzer.loan_owners.extend(loans.iter().map(|loan| loan.owner));
    }
    let mut live = HashSet::new();
    analyzer.walk_block(body, &mut live, true);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Read,
    Mutate,
    Move,
}

/// Bindings used by explicit `from` clauses. A pattern can shadow another
/// name in the same scope, so undo writes in reverse insertion order.
#[derive(Default)]
pub(crate) struct LoanNames<'a> {
    current: HashMap<&'a str, LocalId>,
    writes: Vec<(&'a str, Option<LocalId>)>,
}

impl<'a> LoanNames<'a> {
    pub(crate) fn insert(&mut self, name: &'a str, local: LocalId) {
        self.writes.push((name, self.current.insert(name, local)));
    }

    pub(crate) fn get(&self, name: &str) -> Option<&LocalId> {
        self.current.get(name)
    }

    pub(crate) fn mark(&self) -> usize {
        self.writes.len()
    }

    pub(crate) fn restore(&mut self, mark: usize) {
        for (name, previous) in self.writes.drain(mark..).rev() {
            if let Some(local) = previous {
                self.current.insert(name, local);
            } else {
                self.current.remove(name);
            }
        }
    }
}

pub(crate) struct LoanAnalyzer<'a> {
    pub(crate) tctx: &'a crate::ty::TypeCtx,
    pub(crate) hir: &'a slime_hir::HirModule,
    pub(crate) local_types: &'a HashMap<LocalId, Ty>,
    pub(crate) expr_types: &'a crate::checker::HirIdMap<Ty>,
    pub(crate) fn_sigs: &'a HashMap<DefId, SharedSignature>,
    pub(crate) call_trait_ids: &'a crate::checker::HirIdMap<DefId>,
    pub(crate) mut_access_exprs: &'a HashSet<slime_hir::HirId>,
    pub(crate) move_access_exprs: &'a HashSet<slime_hir::HirId>,
    pub(crate) views: &'a HashMap<LocalId, BorrowedViewInfo>,
    pub(crate) closure_captures: &'a HashMap<LocalId, ClosureCaptures>,
    pub(crate) name_to_local: LoanNames<'a>,
    pub(crate) from_constraints: HashMap<LocalId, Vec<LocalId>>,
    pub(crate) loans_by_local: HashMap<LocalId, Vec<Loan>>,
    pub(crate) loan_owners: HashSet<LocalId>,
    pub(crate) tuple_loans_by_local: HashMap<LocalId, Vec<Vec<Loan>>>,
    pub(crate) conditional_writes: bool,
    pub(crate) branch_depth: usize,
    pub(crate) closure_depth: usize,
    pub(crate) loops: LoopBindings,
    pub(crate) branches: loan_flow::Branches<Vec<Loan>>,
    pub(crate) joins: HashMap<slime_hir::HirId, LoanSnapshot>,
    pub(crate) rewind: HashMap<slime_hir::HirId, LoanSnapshot>,
    pub(crate) emitted: HashSet<(u32, u32, u32)>,
    pub(crate) diags: &'a mut Vec<Diagnostic>,
}

impl<'a> LoanAnalyzer<'a> {
    pub(crate) fn expr_loans(&self, expr: &HirExpr) -> Vec<Loan> {
        let mut out = Vec::new();
        self.collect_expr_loans(expr, &mut out, true);
        out
    }

    pub(crate) fn push_loan(out: &mut Vec<Loan>, loan: Loan) {
        if let Some(existing) = out
            .iter_mut()
            .find(|l| l.slot == loan.slot && l.owner == loan.owner && l.fields == loan.fields)
        {
            existing.mutable |= loan.mutable;
            return;
        }
        out.push(loan);
    }

    pub(crate) fn add_place_loan(&self, expr: &HirExpr, mutable: bool, origin: Span, out: &mut Vec<Loan>) {
        // Reborrowing a shared header keeps its backing owner alive. The
        // containing record and its siblings can still be updated.
        if !mutable && matches!(self.expr_types.get(&expr.id), Some(Ty::Str | Ty::Slice(_)))
            && self.projected_loans(expr, &[], out)
        {
            return;
        }
        if let Some((root, fields)) = extract_place_path(expr) {
            // Record the direct parent local loan as well as all transitive ancestor loans
            // so mutating/reading an intermediate view (`v`) while a sub-view (`c`) is live is caught.
            Self::push_loan(
                out,
                Loan {
                    slot: 0,
                    owner: root,
                    fields,
                    mutable,
                    origin,
                },
            );
            if let Some(existing) = self.loans_by_local.get(&root) {
                for l in existing {
                    let mut merged = l.clone();
                    merged.slot = 0;
                    merged.mutable |= mutable;
                    merged.origin = origin;
                    Self::push_loan(out, merged);
                }
            }
        } else {
            let mut inner = Vec::new();
            self.collect_expr_loans(expr, &mut inner, true);
            for mut l in inner {
                l.mutable |= mutable;
                l.origin = origin;
                Self::push_loan(out, l);
            }
        }
    }

    pub(crate) fn view_projection(&self, expr: &HirExpr, rest: &[PlaceProj]) -> Option<(LocalId, Vec<PlaceProj>)> {
        let (local, mut path) = view_fields::field_path(expr)?;
        let view = self.views.get(&local)?;
        path.extend_from_slice(rest);
        view.fields.iter().any(|field| view_fields::overlaps(&field.path, &path)).then_some((local, path))
    }

    pub(crate) fn projected_loans(&self, expr: &HirExpr, rest: &[PlaceProj], out: &mut Vec<Loan>) -> bool {
        let Some((local, path)) = self.view_projection(expr, rest) else { return false };
        let view = &self.views[&local];
        if let Some(existing) = self.loans_by_local.get(&local) {
            for loan in existing {
                if loan.slot == 0 || view_fields::overlaps(&view.fields[loan.slot as usize - 1].path, &path) {
                    let mut source = loan.clone();
                    source.slot = 0;
                    Self::push_loan(out, source);
                }
            }
        }
        true
    }

    pub(crate) fn add_alias_place_loan(
        &self,
        place: &PlacePath,
        mutable: bool,
        origin: Span,
        out: &mut Vec<Loan>,
    ) {
        Self::push_loan(
            out,
            Loan {
                slot: 0,
                owner: place.root,
                // Keep the collection's field path. A borrow of an element
                // covers its storage, including operations that can move it,
                // but does not borrow sibling collections of the same owner.
                fields: place.projs.iter().map_while(|proj| match proj {
                    PlaceProj::Field(name) => Some(name.clone()),
                    PlaceProj::Temporary | PlaceProj::Index(_) | PlaceProj::Range { .. } => None,
                }).collect(),
                mutable,
                origin,
            },
        );
        if let Some(existing) = self.loans_by_local.get(&place.root) {
            for loan in existing {
                let mut merged = loan.clone();
                merged.slot = 0;
                merged.mutable |= mutable;
                merged.origin = origin;
                Self::push_loan(out, merged);
            }
        }
    }

    pub(crate) fn collect_expr_loans(&self, expr: &HirExpr, out: &mut Vec<Loan>, include_self_view: bool) {
        if let Some(args) = variant_inputs(self.hir, self.expr_types, expr) {
            for arg in args {
                self.collect_expr_loans(&arg.value, out, include_self_view);
            }
            return;
        }
        if self.projected_loans(expr, &[], out) {
            return;
        }
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } if segments.len() == 1 => {
                if let Some(existing) = self.loans_by_local.get(lid) {
                    for l in existing {
                        Self::push_loan(out, l.clone());
                    }
                } else if include_self_view
                    && self
                        .local_types
                        .get(lid)
                        .is_some_and(|t| contains_return_view_in(self.hir, t))
                {
                    Self::push_loan(
                        out,
                        Loan {
                            slot: 0,
                            owner: *lid,
                            fields: Vec::new(),
                            mutable: false,
                            origin: expr.span,
                        },
                    );
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, fexpr, _) in fields {
                    self.collect_expr_loans(fexpr, out, include_self_view);
                }
                if let Some(rest) = rest {
                    self.collect_expr_loans(rest, out, include_self_view);
                }
            }
            HirExprKind::Loop { label, body } => {
                let mut values = Vec::new();
                for_each_loop_break_block_for(body, label.as_deref(), &mut |value| values.push(value));
                for value in values {
                    self.collect_expr_loans(value, out, include_self_view);
                }
            }
            HirExprKind::Break { value: Some(value), .. } => {
                self.collect_expr_loans(value, out, include_self_view);
            }
            HirExprKind::Index { base, index } => {
                if matches!(index.kind, HirExprKind::Range { .. })
                    && matches!(self.expr_types.get(&expr.id), Some(Ty::MutView(inner)) if matches!(**inner, Ty::Slice(_)))
                {
                    self.add_place_loan(base, true, expr.span, out);
                } else if matches!(index.kind, HirExprKind::Range { .. })
                    && matches!(self.expr_types.get(&base.id), Some(Ty::String))
                {
                    self.add_place_loan(base, false, expr.span, out);
                } else {
                    let keep_self = include_self_view
                        && self
                            .expr_types
                            .get(&expr.id)
                            .is_some_and(|t| contains_return_view_in(self.hir, t));
                    self.collect_expr_loans(base, out, keep_self);
                }
            }
            HirExprKind::Field { base, .. } => {
                let keep_self = include_self_view
                    && self
                        .expr_types
                        .get(&expr.id)
                        .is_some_and(|t| contains_return_view_in(self.hir, t));
                // A parameter can supply its own backing storage without
                // a recorded upstream loan. Borrow only the selected field.
                // Reborrowed records must still follow their original owners.
                if keep_self
                    && matches!(self.expr_types.get(&expr.id), Some(Ty::Str | Ty::Slice(_)))
                    && extract_place_path(expr).is_some_and(|(root, _)| !self.loans_by_local.contains_key(&root))
                {
                    self.add_place_loan(expr, false, expr.span, out);
                } else {
                    self.collect_expr_loans(base, out, keep_self);
                }
            }
            HirExprKind::Try(base) | HirExprKind::TypeApply { expr: base, .. } => {
                self.collect_expr_loans(base, out, include_self_view);
            }
            HirExprKind::Block(b) => {
                if let Some(t) = &b.tail {
                    self.collect_expr_loans(t, out, include_self_view);
                }
            }
            HirExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                if let Some(t) = &then_branch.tail {
                    self.collect_expr_loans(t, out, include_self_view);
                }
                if let Some(e) = else_branch {
                    self.collect_expr_loans(e, out, include_self_view);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.collect_expr_loans(&arm.body, out, include_self_view);
                }
            }
            HirExprKind::Tuple(elems) | HirExprKind::Array(elems) => {
                for e in elems {
                    self.collect_expr_loans(e, out, include_self_view);
                }
            }
            HirExprKind::ArrayRepeat { value, .. } => {
                self.collect_expr_loans(value, out, include_self_view);
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.collect_expr_loans(k, out, include_self_view);
                    self.collect_expr_loans(v, out, include_self_view);
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for arg in args {
                    self.collect_expr_loans(&arg.value, out, include_self_view);
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                match callee_resolution(callee) {
                    Some(Resolution::Builtin(
                        BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err,
                    )) => {
                        if let Some(arg) = args.first() {
                            self.collect_expr_loans(&arg.value, out, include_self_view);
                        }
                    }
                    Some(Resolution::Builtin(BuiltinSym::FnFmtInto)) => {
                        if let Some(arg) = args.first() {
                            self.add_place_loan(&arg.value, false, expr.span, out);
                        }
                    }
                    Some(Resolution::Def(did)) => {
                        if let Some(sig) = self.fn_sigs.get(did) {
                            if !sig.return_loans.is_empty() {
                                for (arg_index, param_index) in
                                    call_arg_param_indices(sig, false, args)
                                {
                                    if sig.return_loans.borrows_param(param_index) {
                                        self.add_place_loan(
                                            &args[arg_index].value,
                                            sig.return_loans.borrows_mut(param_index),
                                            expr.span,
                                            out,
                                        );
                                    }
                                }
                            } else {
                                let slots = call_arg_param_indices(sig, false, args);
                                let arg_exprs: Vec<_> = slots
                                    .iter()
                                    .map(|&(ai, pi)| (pi, &args[ai].value))
                                    .collect();
                                let gen = generic_ret_borrowed_params(
                                    self.hir,
                                    sig,
                                    self.expr_types.get(&expr.id),
                                    None,
                                    &arg_exprs,
                                    self.expr_types,
                                );
                                let ret_mut = self
                                    .expr_types
                                    .get(&expr.id)
                                    .is_some_and(|t| contains_mut_view_in(self.hir, t));
                                for (arg_index, param_index) in slots {
                                    if gen.contains(&param_index) {
                                        let is_mut = ret_mut
                                            && (sig.params[param_index].1 == ParamMode::Mut
                                                || contains_mut_view_in(
                                                    self.hir,
                                                    &sig.params[param_index].2,
                                                ));
                                        self.add_place_loan(
                                            &args[arg_index].value,
                                            is_mut,
                                            expr.span,
                                            out,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Some(Resolution::Variant(..)) => {
                        for arg in args {
                            self.collect_expr_loans(&arg.value, out, include_self_view);
                        }
                    }
                    _ => {}
                }
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => {
                if method == "iter" && args.is_empty() {
                    self.collect_expr_loans(base, out, false);
                    return;
                }
                if method == "clone"
                    && args.is_empty()
                    && self
                        .expr_types
                        .get(&expr.id)
                        .is_some_and(|t| contains_return_view_in(self.hir, t))
                {
                    self.collect_expr_loans(base, out, false);
                    return;
                }
                let mut loans_from_sig = false;
                if let Some(mid) = resolve_method_def(
                    self.hir,
                    base,
                    method,
                    expr.id,
                    self.expr_types,
                    self.call_trait_ids,
                ) {
                    if let Some(sig) = self.fn_sigs.get(&mid) {
                        if !sig.return_loans.is_empty() {
                            loans_from_sig = true;
                            if sig.has_receiver && sig.return_loans.borrows_param(0) {
                                self.add_place_loan(
                                    base,
                                    sig.return_loans.borrows_mut(0),
                                    expr.span,
                                    out,
                                );
                            }
                            for (arg_index, param_index) in call_arg_param_indices(sig, true, args) {
                                if sig.return_loans.borrows_param(param_index) {
                                    self.add_place_loan(
                                        &args[arg_index].value,
                                        sig.return_loans.borrows_mut(param_index),
                                        expr.span,
                                        out,
                                    );
                                }
                            }
                        } else {
                            let slots = call_arg_param_indices(sig, true, args);
                            let mut arg_exprs = if sig.has_receiver { vec![(0, base.as_ref())] } else { Vec::new() };
                            arg_exprs.extend(slots.iter().map(|&(ai, pi)| (pi, &args[ai].value)));
                            let gen = generic_ret_borrowed_params(
                                self.hir,
                                sig,
                                self.expr_types.get(&expr.id),
                                None,
                                &arg_exprs,
                                self.expr_types,
                            );
                            if !gen.is_empty() {
                                loans_from_sig = true;
                                let ret_mut = self
                                    .expr_types
                                    .get(&expr.id)
                                    .is_some_and(|t| contains_mut_view_in(self.hir, t));
                                if sig.has_receiver && gen.contains(&0) {
                                    let is_mut = ret_mut
                                        && (sig.params[0].1 == ParamMode::Mut
                                            || contains_mut_view_in(self.hir, &sig.params[0].2));
                                    self.add_place_loan(base, is_mut, expr.span, out);
                                }
                                for (arg_index, param_index) in slots {
                                    if gen.contains(&param_index) {
                                        let is_mut = ret_mut
                                            && (sig.params[param_index].1 == ParamMode::Mut
                                                || contains_mut_view_in(
                                                    self.hir,
                                                    &sig.params[param_index].2,
                                                ));
                                        self.add_place_loan(
                                            &args[arg_index].value,
                                            is_mut,
                                            expr.span,
                                            out,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                if !loans_from_sig {
                    if matches!(
                        self.expr_types.get(&base.id),
                        Some(Ty::TypeRef(inner)) if matches!(
                            inner.as_ref(),
                            Ty::Named(id, _) if self.hir.enums.contains_key(id)
                        )
                    ) {
                        for arg in args {
                            self.collect_expr_loans(&arg.value, out, include_self_view);
                        }
                    } else if matches!(method.as_str(), "pop" | "next" | "remove" | "swap_remove")
                        && self.expr_types.get(&base.id).is_some_and(|base_ty| {
                            let base_ty = match base_ty {
                                Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
                                other => other,
                            };
                            match base_ty {
                                Ty::VecList(elem) | Ty::Table(elem) => {
                                    contains_return_view_in(self.hir, elem)
                                }
                                Ty::Map(_, elem) => contains_return_view_in(self.hir, elem),
                                _ => false,
                            }
                        })
                    {
                        // The element has left the collection. Keep its backing
                        // loans, without borrowing the vacated slot.
                        self.collect_expr_loans(base, out, false);
                    } else if self
                        .expr_types
                        .get(&expr.id)
                        .is_some_and(type_is_view_alias)
                    {
                        let places = storage_place_paths(
                            self.hir,
                            expr,
                            self.expr_types,
                            self.fn_sigs,
                            self.call_trait_ids,
                            self.views,
                        );
                        if !places.is_empty() {
                            let mutable = self
                                .expr_types
                                .get(&expr.id)
                                .is_some_and(contains_mut_view)
                                || matches!(
                                    method.as_str(),
                                    "as_mut_slice"
                                        | "get_mut"
                                        | "first_mut"
                                        | "last_mut"
                                        | "entry"
                                        | "or_insert"
                                        | "or_insert_with"
                                );
                            for place in places {
                                self.add_alias_place_loan(
                                    &place,
                                    mutable,
                                    expr.span,
                                    out,
                                );
                            }
                        } else if let Some(is_mut) = collection_return_loan(
                            self.hir,
                            self.expr_types,
                            base,
                            method,
                            self.expr_types.get(&expr.id),
                        ) {
                            if matches!(self.expr_types.get(&base.id), Some(Ty::MapEntry(..))) {
                                self.collect_expr_loans(base, out, include_self_view);
                            } else {
                                self.add_place_loan(base, is_mut, expr.span, out);
                            }
                        }
                    } else if let Some(is_mut) = collection_return_loan(
                        self.hir,
                        self.expr_types,
                        base,
                        method,
                        self.expr_types.get(&expr.id),
                    ) {
                        if matches!(self.expr_types.get(&base.id), Some(Ty::MapEntry(..))) {
                            self.collect_expr_loans(base, out, include_self_view);
                        } else {
                            self.add_place_loan(base, is_mut, expr.span, out);
                        }
                    }
                }
            }
            HirExprKind::Provide { body, .. } => {
                if let Some(t) = &body.tail {
                    self.collect_expr_loans(t, out, include_self_view);
                }
            }
            _ => {}
        }
    }



}
