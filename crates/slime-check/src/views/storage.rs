use super::*;

pub(crate) fn expand_storage_place(
    place: PlacePath,
    views: &HashMap<LocalId, BorrowedViewInfo>,
    visited: &mut HashSet<LocalId>,
    out: &mut Vec<PlacePath>,
) {
    if !out
        .iter()
        .any(|p| p.root == place.root && p.projs == place.projs)
    {
        out.push(place.clone());
    }
    let root = place.root;
    let alias_sources = views
        .get(&root)
        .map(|view| view.view_aliases.clone())
        .unwrap_or_default();
    if alias_sources.is_empty() || !visited.insert(root) {
        return;
    }
    for source in alias_sources {
        if source.root == root {
            continue;
        }
        let mut backing = source;
        backing.projs.extend(place.projs.iter().cloned());
        expand_storage_place(backing, views, visited, out);
    }
    visited.remove(&root);
}

pub(crate) fn peel_field_index_projections(expr: &HirExpr) -> (Vec<PlaceProj>, &HirExpr) {
    let mut projs = Vec::new();
    let mut base = expr;
    loop {
        match &base.kind {
            HirExprKind::Field {
                base: inner, field, ..
            } => {
                projs.push(PlaceProj::Field(field.clone()));
                base = inner;
            }
            HirExprKind::Index {
                base: inner, index, ..
            } => {
                projs.push(PlaceProj::from_index(index));
                base = inner;
            }
            _ => break,
        }
    }
    projs.reverse();
    (projs, base)
}

pub(crate) fn append_projected(
    places: Vec<PlacePath>,
    projections: &[PlaceProj],
    out: &mut Vec<PlacePath>,
) {
    for mut place in places {
        place.projs.extend(projections.iter().cloned());
        if !out.contains(&place) {
            out.push(place);
        }
    }
}

pub(crate) fn callee_resolution(mut callee: &HirExpr) -> Option<&Resolution> {
    loop {
        match &callee.kind {
            HirExprKind::TypeApply { expr, .. } => callee = expr,
            HirExprKind::Path { res, .. } => return Some(res),
            _ => return None,
        }
    }
}

pub(crate) struct StoragePlaceCtx<'a> {
    hir: &'a slime_hir::HirModule,
    expr_types: &'a crate::checker::HirIdMap<Ty>,
    fn_sigs: &'a HashMap<DefId, SharedSignature>,
    call_trait_ids: &'a crate::checker::HirIdMap<DefId>,
    views: &'a HashMap<LocalId, BorrowedViewInfo>,
}

pub(crate) fn collect_loop_break_values(
    ctx: &StoragePlaceCtx<'_>,
    block: &HirBlock,
    projections: &[PlaceProj],
    out: &mut Vec<PlacePath>,
) {
    for stmt in &block.stmts {
        if let HirStmtKind::Expr { expr, .. } = &stmt.kind {
            collect_break_expr(ctx, expr, projections, out);
        }
    }
    if let Some(tail) = &block.tail {
        collect_break_expr(ctx, tail, projections, out);
    }
}

pub(crate) fn collect_break_expr(
    ctx: &StoragePlaceCtx<'_>,
    expr: &HirExpr,
    projections: &[PlaceProj],
    out: &mut Vec<PlacePath>,
) {
    match &expr.kind {
        HirExprKind::Break { value: Some(value), .. } => {
            collect_storage_place_paths(ctx, value, projections, out);
        }
        HirExprKind::Block(block) => collect_loop_break_values(ctx, block, projections, out),
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_loop_break_values(ctx, then_branch, projections, out);
            if let Some(other) = else_branch {
                collect_break_expr(ctx, other, projections, out);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_break_expr(ctx, &arm.body, projections, out);
            }
        }
        // Nested loops and closures own their break/return edges.
        HirExprKind::Loop { .. }
        | HirExprKind::For { .. }
        | HirExprKind::While { .. }
        | HirExprKind::Closure { .. } => {}
        _ => {}
    }
}

pub(crate) fn collect_storage_place_paths(
    ctx: &StoragePlaceCtx<'_>,
    expr: &HirExpr,
    trailing: &[PlaceProj],
    out: &mut Vec<PlacePath>,
) {
    let (mut projections, base) = peel_field_index_projections(expr);
    projections.extend_from_slice(trailing);
    match &base.kind {
        HirExprKind::Path {
            segments,
            res: Resolution::Local(lid),
        } if segments.len() == 1 => {
            let mut place = PlacePath::local(*lid);
            place.projs = projections;
            expand_storage_place(place, ctx.views, &mut HashSet::new(), out);
        }
        HirExprKind::Call { callee, args, .. } => {
            let mut places = Vec::new();
            match callee_resolution(callee) {
                Some(Resolution::Builtin(
                    BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err,
                )) => {
                    if let Some(arg) = args.first() {
                        collect_storage_place_paths(ctx, &arg.value, &[], &mut places);
                    }
                }
                Some(Resolution::Def(did)) => {
                    if let Some(sig) = ctx.fn_sigs.get(did) {
                        let slots = call_arg_param_indices(sig, false, args);
                        let gen = if sig.return_loans.is_empty() {
                            let arg_exprs: Vec<_> = slots
                                .iter()
                                .map(|&(ai, pi)| (pi, &args[ai].value))
                                .collect();
                            generic_ret_borrowed_params(
                                ctx.hir,
                                sig,
                                ctx.expr_types.get(&base.id),
                                None,
                                &arg_exprs,
                                ctx.expr_types,
                            )
                        } else {
                            Vec::new()
                        };
                        for (arg_index, param_index) in slots {
                            if sig.return_loans.borrows_param(param_index)
                                || gen.contains(&param_index)
                            {
                                collect_storage_place_paths(
                                    ctx,
                                    &args[arg_index].value,
                                    &[],
                                    &mut places,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
            append_projected(places, &projections, out);
        }
        HirExprKind::MethodCall {
            base: receiver,
            method,
            args,
            ..
        } => {
            if matches!(
                method.as_str(),
                "get_mut" | "get" | "first_mut" | "first" | "last_mut" | "last"
            ) {
                let projection = match method.as_str() {
                    "get_mut" | "get" => args
                        .first()
                        .map(|arg| PlaceProj::from_index(&arg.value)),
                    "first_mut" | "first" => Some(PlaceProj::Index(Some(0))),
                    "last_mut" | "last" => Some(PlaceProj::Index(None)),
                    _ => None,
                };
                let mut places = Vec::new();
                collect_storage_place_paths(ctx, receiver, &[], &mut places);
                if let Some(projection) = projection {
                    for place in &mut places {
                        place.projs.push(projection.clone());
                    }
                }
                append_projected(places, &projections, out);
            } else if matches!(
                method.as_str(),
                "entry" | "or_insert" | "or_insert_with" | "as_mut_slice"
            ) {
                let mut places = Vec::new();
                collect_storage_place_paths(ctx, receiver, &[], &mut places);
                append_projected(places, &projections, out);
            } else {
                let mut places = Vec::new();
                let sig = resolve_method_def(
                    ctx.hir,
                    receiver,
                    method,
                    base.id,
                    ctx.expr_types,
                    ctx.call_trait_ids,
                )
                .and_then(|mid| ctx.fn_sigs.get(&mid));
                let slots = sig
                    .map(|sig| call_arg_param_indices(sig, true, args))
                    .unwrap_or_default();
                let gen = sig
                    .filter(|sig| sig.return_loans.is_empty())
                    .map(|sig| {
                        let mut arg_exprs = if sig.has_receiver { vec![(0, receiver.as_ref())] } else { Vec::new() };
                        arg_exprs.extend(slots.iter().map(|&(ai, pi)| (pi, &args[ai].value)));
                        generic_ret_borrowed_params(
                            ctx.hir,
                            sig,
                            ctx.expr_types.get(&base.id),
                            None,
                            &arg_exprs,
                            ctx.expr_types,
                        )
                    })
                    .unwrap_or_default();
                if let Some(sig) = sig.filter(|sig| !sig.return_loans.is_empty() || !gen.is_empty()) {
                    if sig.has_receiver && (sig.return_loans.borrows_param(0) || gen.contains(&0)) {
                        collect_storage_place_paths(ctx, receiver, &[], &mut places);
                    }
                    for (arg_index, param_index) in slots {
                        if sig.return_loans.borrows_param(param_index)
                            || gen.contains(&param_index)
                        {
                            collect_storage_place_paths(
                                ctx,
                                &args[arg_index].value,
                                &[],
                                &mut places,
                            );
                        }
                    }
                } else if ctx
                    .expr_types
                    .get(&base.id)
                    .is_some_and(type_is_view_alias)
                {
                    collect_storage_place_paths(ctx, receiver, &[], &mut places);
                }
                append_projected(places, &projections, out);
            }
        }
        HirExprKind::Try(inner) | HirExprKind::TypeApply { expr: inner, .. } => {
            collect_storage_place_paths(ctx, inner, &projections, out);
        }
        HirExprKind::Block(block) => {
            if let Some(tail) = &block.tail {
                collect_storage_place_paths(ctx, tail, &projections, out);
            }
        }
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            if let Some(tail) = &then_branch.tail {
                collect_storage_place_paths(ctx, tail, &projections, out);
            }
            if let Some(other) = else_branch {
                collect_storage_place_paths(ctx, other, &projections, out);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_storage_place_paths(ctx, &arm.body, &projections, out);
            }
        }
        HirExprKind::Loop { body: block, .. } => {
            collect_loop_break_values(ctx, block, &projections, out);
        }
        HirExprKind::ComptimeFor { body, .. } => {
            if let Some(tail) = &body.tail {
                collect_storage_place_paths(ctx, tail, &projections, out);
            }
        }
        HirExprKind::When { then_branch, else_branch, .. } => {
            if let Some(tail) = &then_branch.tail {
                collect_storage_place_paths(ctx, tail, &projections, out);
            }
            if let Some(other) = else_branch {
                collect_storage_place_paths(ctx, other, &projections, out);
            }
        }
        HirExprKind::Provide { body, .. } => {
            if let Some(tail) = &body.tail {
                collect_storage_place_paths(ctx, tail, &projections, out);
            }
        }
        _ => {}
    }
}

/// Resolve every storage destination a store operation writes through,
/// including backing containers reached through mutable view/view-slice aliases,
/// projections over method- or helper-returned views, and map-entry receivers.
pub(crate) fn storage_place_paths(
    hir: &slime_hir::HirModule,
    expr: &HirExpr,
    expr_types: &crate::checker::HirIdMap<Ty>,
    fn_sigs: &HashMap<DefId, SharedSignature>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
    views: &HashMap<LocalId, BorrowedViewInfo>,
) -> Vec<PlacePath> {
    let ctx = StoragePlaceCtx {
        hir,
        expr_types,
        fn_sigs,
        call_trait_ids,
        views,
    };
    let mut out = Vec::new();
    collect_storage_place_paths(&ctx, expr, &[], &mut out);
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StorageValueRef {
    Receiver,
    Arg(usize),
}

#[derive(Clone, Debug)]
pub(crate) struct StorageEffect {
    pub target: StorageValueRef,
    pub target_known_store: bool,
    pub sources: Vec<StorageValueRef>,
}

/// Derive storage effects from a call signature: a mutable parameter whose
/// type can keep views receives the loans carried by view arguments.
pub(crate) fn signature_storage_effects(
    hir: &slime_hir::HirModule,
    sig: &FnSigInfo,
    skip_self: bool,
    receiver: Option<&HirExpr>,
    args: &[HirCallArg],
    expr_types: &crate::checker::HirIdMap<Ty>,
) -> Vec<StorageEffect> {
    let bound: Vec<(usize, usize, ParamMode)> = call_arg_param_indices(sig, skip_self, args)
        .into_iter()
        .map(|(ai, pidx)| (ai, pidx, sig.params[pidx].1))
        .collect();
    let mut targets: Vec<(StorageValueRef, bool)> = Vec::new();
    if skip_self && !sig.params.is_empty() && sig.params[0].1 == ParamMode::Mut {
        if let Some(base) = receiver {
            let sig_stores = type_stores_view_loans(hir, &sig.params[0].2);
            if sig_stores
                || expr_types
                    .get(&base.id)
                    .is_some_and(|ty| type_stores_view_loans(hir, ty))
            {
                targets.push((StorageValueRef::Receiver, sig_stores));
            }
        }
    }
    for &(ai, pidx, mode) in &bound {
        if mode == ParamMode::Mut {
            let sig_stores = type_stores_view_loans(hir, &sig.params[pidx].2);
            if sig_stores
                || expr_types
                    .get(&args[ai].value.id)
                    .is_some_and(|ty| type_stores_view_loans(hir, ty))
            {
                targets.push((StorageValueRef::Arg(ai), sig_stores));
            }
        }
    }
    if targets.is_empty() {
        return Vec::new();
    }
    let carries_loan = |ty: &Ty| {
        contains_return_view_in(hir, ty) || (!ty.is_copy(hir) && !matches!(ty, Ty::Error | Ty::Never))
    };
    let mut sources: Vec<StorageValueRef> = Vec::new();
    if skip_self {
        if let Some(base) = receiver {
            if expr_types.get(&base.id).is_some_and(carries_loan) {
                sources.push(StorageValueRef::Receiver);
            }
        }
    }
    for (ai, arg) in args.iter().enumerate() {
        if expr_types
            .get(&arg.value.id)
            .is_some_and(carries_loan)
        {
            sources.push(StorageValueRef::Arg(ai));
        }
    }
    let mut effects = Vec::new();
    for (target, target_known_store) in targets {
        let sources: Vec<_> = sources
            .iter()
            .filter(|source| **source != target)
            .cloned()
            .collect();
        if !sources.is_empty() {
            effects.push(StorageEffect {
                target,
                target_known_store,
                sources,
            });
        }
    }
    effects
}

/// Arguments written into the receiver's storage by built-in methods.
pub(crate) fn builtin_stored_args(receiver: &Ty, method: &str, arity: usize) -> Vec<usize> {
    let receiver = match receiver {
        Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
        other => other,
    };
    let slots: &[usize] = match (receiver, method) {
        (Ty::VecList(_), "push") => &[0],
        (Ty::VecList(_), "insert") => &[1],
        (Ty::Map(..), "insert") => &[0, 1],
        (Ty::Map(..), "entry") => &[0],
        (Ty::Set(_), "insert") => &[0],
        (Ty::MapEntry(..), "or_insert") => &[0],
        (Ty::Columns(_), "push" | "try_push") => &[0],
        (Ty::Columns(_), "set") => &[1],
        (Ty::Table(_), "insert" | "try_insert") => &[0],
        _ => &[],
    };
    slots.iter().copied().filter(|&i| i < arity).collect()
}

pub(crate) fn for_each_loop_break_block_for<'a>(
    block: &'a HirBlock,
    target_label: Option<&str>,
    visit: &mut impl FnMut(&'a HirExpr),
) {
    for stmt in &block.stmts {
        if let HirStmtKind::Expr { expr, .. } = &stmt.kind {
            for_each_loop_break_expr_for(expr, target_label, false, visit);
        } else if let HirStmtKind::Let { init, else_branch, .. } = &stmt.kind {
            for_each_loop_break_expr_for(init, target_label, false, visit);
            if let Some(eb) = else_branch {
                for_each_loop_break_block_for(eb, target_label, visit);
            }
        }
    }
    if let Some(tail) = &block.tail {
        for_each_loop_break_expr_for(tail, target_label, false, visit);
    }
}

fn for_each_loop_break_expr_for<'a>(
    expr: &'a HirExpr,
    target_label: Option<&str>,
    nested: bool,
    visit: &mut impl FnMut(&'a HirExpr),
) {
    match &expr.kind {
        HirExprKind::Break { label, value: Some(value) } => {
            let matches = match (label.as_deref(), target_label) {
                (None, _) => !nested,
                (Some(bl), Some(tl)) => bl == tl,
                (Some(_), None) => false,
            };
            if matches {
                visit(value);
            }
        }
        HirExprKind::Block(b) | HirExprKind::ComptimeFor { body: b, .. } => {
            for stmt in &b.stmts {
                if let HirStmtKind::Expr { expr, .. } | HirStmtKind::Assign { value: expr, .. } = &stmt.kind {
                    for_each_loop_break_expr_for(expr, target_label, nested, visit);
                } else if let HirStmtKind::Let { init, else_branch, .. } = &stmt.kind {
                    for_each_loop_break_expr_for(init, target_label, nested, visit);
                    if let Some(eb) = else_branch {
                        for stmt in &eb.stmts {
                            if let HirStmtKind::Expr { expr, .. } | HirStmtKind::Assign { value: expr, .. } = &stmt.kind {
                                for_each_loop_break_expr_for(expr, target_label, nested, visit);
                            }
                        }
                        if let Some(t) = &eb.tail {
                            for_each_loop_break_expr_for(t, target_label, nested, visit);
                        }
                    }
                }
            }
            if let Some(t) = &b.tail {
                for_each_loop_break_expr_for(t, target_label, nested, visit);
            }
        }
        HirExprKind::When { then_branch, else_branch, .. } => {
            for stmt in &then_branch.stmts {
                if let HirStmtKind::Expr { expr, .. } | HirStmtKind::Assign { value: expr, .. } = &stmt.kind {
                    for_each_loop_break_expr_for(expr, target_label, nested, visit);
                } else if let HirStmtKind::Let { init, .. } = &stmt.kind {
                    for_each_loop_break_expr_for(init, target_label, nested, visit);
                }
            }
            if let Some(t) = &then_branch.tail {
                for_each_loop_break_expr_for(t, target_label, nested, visit);
            }
            if let Some(other) = else_branch {
                for_each_loop_break_expr_for(other, target_label, nested, visit);
            }
        }
        // Closures cannot break across calls. Nested loops still scan for matching outer label.
        HirExprKind::Closure { .. } => {}
        HirExprKind::Loop { label, body } => {
            if target_label.is_some() && label.as_deref() != target_label {
                if let Some(t) = &body.tail {
                    for_each_loop_break_expr_for(t, target_label, true, visit);
                }
                for stmt in &body.stmts {
                    if let HirStmtKind::Expr { expr, .. } | HirStmtKind::Assign { value: expr, .. } = &stmt.kind {
                        for_each_loop_break_expr_for(expr, target_label, true, visit);
                    }
                }
            }
        }
        HirExprKind::While { label, body, .. } | HirExprKind::For { label, body, .. } => {
            if target_label.is_some() && label.as_deref() != target_label {
                if let Some(t) = &body.tail {
                    for_each_loop_break_expr_for(t, target_label, true, visit);
                }
                for stmt in &body.stmts {
                    if let HirStmtKind::Expr { expr, .. } | HirStmtKind::Assign { value: expr, .. } = &stmt.kind {
                        for_each_loop_break_expr_for(expr, target_label, true, visit);
                    }
                }
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            for_each_loop_break_expr_for(cond, target_label, nested, visit);
            for stmt in &then_branch.stmts {
                if let HirStmtKind::Expr { expr, .. } | HirStmtKind::Assign { value: expr, .. } = &stmt.kind {
                    for_each_loop_break_expr_for(expr, target_label, nested, visit);
                }
            }
            if let Some(t) = &then_branch.tail {
                for_each_loop_break_expr_for(t, target_label, nested, visit);
            }
            if let Some(e) = else_branch {
                for_each_loop_break_expr_for(e, target_label, nested, visit);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            for_each_loop_break_expr_for(scrutinee, target_label, nested, visit);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    for_each_loop_break_expr_for(g, target_label, nested, visit);
                }
                for_each_loop_break_expr_for(&arm.body, target_label, nested, visit);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            for_each_loop_break_expr_for(callee, target_label, nested, visit);
            for arg in args {
                for_each_loop_break_expr_for(&arg.value, target_label, nested, visit);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            for_each_loop_break_expr_for(base, target_label, nested, visit);
            for arg in args {
                for_each_loop_break_expr_for(&arg.value, target_label, nested, visit);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            for_each_loop_break_expr_for(lhs, target_label, nested, visit);
            for_each_loop_break_expr_for(rhs, target_label, nested, visit);
        }
        HirExprKind::Unary { expr, .. }
        | HirExprKind::Try(expr)
        | HirExprKind::Field { base: expr, .. }
        | HirExprKind::FieldProject { base: expr, .. }
        | HirExprKind::TypeApply { expr, .. }
        | HirExprKind::Return(Some(expr))
        | HirExprKind::Yield(expr) => for_each_loop_break_expr_for(expr, target_label, nested, visit),
        HirExprKind::Index { base, index } => {
            for_each_loop_break_expr_for(base, target_label, nested, visit);
            for_each_loop_break_expr_for(index, target_label, nested, visit);
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                for_each_loop_break_expr_for(e, target_label, nested, visit);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                for_each_loop_break_expr_for(e, target_label, nested, visit);
            }
            if let Some(r) = rest {
                for_each_loop_break_expr_for(r, target_label, nested, visit);
            }
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                for_each_loop_break_expr_for(k, target_label, nested, visit);
                for_each_loop_break_expr_for(v, target_label, nested, visit);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            for_each_loop_break_expr_for(value, target_label, nested, visit);
            for_each_loop_break_expr_for(count, target_label, nested, visit);
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                for_each_loop_break_expr_for(p, target_label, nested, visit);
            }
            for stmt in &body.stmts {
                if let HirStmtKind::Expr { expr, .. } = &stmt.kind {
                    for_each_loop_break_expr_for(expr, target_label, nested, visit);
                }
            }
            if let Some(t) = &body.tail {
                for_each_loop_break_expr_for(t, target_label, nested, visit);
            }
        }
        HirExprKind::Assert { cond, message } => {
            for_each_loop_break_expr_for(cond, target_label, nested, visit);
            if let Some(m) = message {
                for_each_loop_break_expr_for(m, target_label, nested, visit);
            }
        }
        HirExprKind::FormatString { parts } => {
            for part in parts {
                if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                    for_each_loop_break_expr_for(expr, target_label, nested, visit);
                }
            }
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                for_each_loop_break_expr_for(s, target_label, nested, visit);
            }
            if let Some(e) = end {
                for_each_loop_break_expr_for(e, target_label, nested, visit);
            }
        }
        HirExprKind::EnumShorthand { args, .. } => {
            if let Some(args) = args {
                for arg in args {
                    for_each_loop_break_expr_for(&arg.value, target_label, nested, visit);
                }
            }
        }
        HirExprKind::Literal(_)
        | HirExprKind::Path { .. }
        | HirExprKind::Return(None)
        | HirExprKind::Break { value: None, .. }
        | HirExprKind::Continue { .. }
        | HirExprKind::Error => {}
    }
}
