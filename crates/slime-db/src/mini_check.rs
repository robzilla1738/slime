//! O(fn) semantic check fast path for a single self-contained free function body edit.
//!
//! When a `same_bindings` edit modifies exactly one non-generic free function whose
//! signature, attributes, locals, and body contain zero references to user definitions,
//! types, methods, generics, closures, or capabilities, checking a 1-function `HirModule`
//! avoids re-walking all other definitions in the file. Any precondition miss returns
//! `None` and falls through unchanged to `check_module_same_bindings_owned`.

use std::collections::HashMap;

use slime_check::{check_module_for_target, CheckResult};
use slime_diagnostics::DiagnosticBag;
use slime_hir::{
    BuiltinSym, DefId, DefInfo, DefKind, HirBlock, HirExpr, HirExprKind, HirFn, HirFormatPart,
    HirId, HirItem, HirModule, HirPattern, HirPatternKind, HirStmtKind, HirType, HirTypeKind,
    LocalId, ModuleId, Resolution,
};
use slime_syntax::ast::Visibility;

/// Checks `def_id` in isolation and splices its type maps into `previous`.
/// Returns `true` on clean match, or `false` leaving `previous` untouched on fallback.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_check_single_pure_fn(
    hir: &HirModule,
    previous: &mut CheckResult,
    def_id: DefId,
    old_range: (u32, u32),
    has_generic_fns: bool,
    has_hir_linear: bool,
    changed_sigs: bool,
) -> bool {
    if changed_sigs
        || has_generic_fns
        || has_hir_linear
        || hir.has_shader_operations
        || hir.has_secrets
        || !hir.consts.is_empty()
        || !hir.array_const_exprs.is_empty()
        || !hir.traits.is_empty()
        || !hir.impls.is_empty()
        || !hir.capabilities.is_empty()
        || !hir.type_aliases.is_empty()
        || !hir.trait_impls_by_pair.is_empty()
        || !hir.duplicate_inherent_methods.is_empty()
        || previous
            .inferred_caps
            .get(&def_id)
            .is_some_and(|c| !c.is_empty())
        || previous.shader_only.contains(&def_id)
    {
        return false;
    }
    let Some(f) = hir.fns.get(&def_id) else {
        return false;
    };
    if !fn_is_pure_sig(f)
        || f.body.is_none()
        || f.node_ids.start >= f.node_ids.end
        || f.node_ids.end - f.node_ids.start > 512
        || (f.node_ids.start, f.node_ids.end) != old_range
    {
        return false;
    }
    let Some(body) = &f.body else {
        return false;
    };
    let mut callee_map: HashMap<DefId, DefId> = HashMap::new();
    let mut callee_order: Vec<DefId> = Vec::new();
    if !block_is_pure(body, hir, previous, def_id, &mut callee_map, &mut callee_order) {
        return false;
    }
    let local_start = f.local_ids.start as usize;
    let local_end = f.local_ids.end as usize;
    let Some(locals_slice) = hir.locals.get(local_start..local_end) else {
        return false;
    };
    let hir_base = f.node_ids.start;
    let local_base = f.local_ids.start;
    let mini_fn_node_end = f.node_ids.end - hir_base;
    let mut mini_fn = f.clone();
    mini_fn.def_id = DefId(0);
    mini_fn.vis = Visibility::Private;
    mini_fn.node_ids = 0..mini_fn_node_end;
    mini_fn.local_ids = 0..(f.local_ids.end - local_base);
    rebase_fn(&mut mini_fn, hir_base, local_base, &callee_map);
    let mut mini_locals = Vec::with_capacity(locals_slice.len());
    for l in locals_slice {
        let Some(new_id) = l.id.0.checked_sub(local_base) else {
            return false;
        };
        let mut lc = l.clone();
        lc.id = LocalId(new_id);
        mini_locals.push(lc);
    }
    let mut symbols = HashMap::with_capacity(1 + callee_order.len());
    symbols.insert(mini_fn.name.clone(), DefId(0));
    let mut fns = HashMap::with_capacity(1 + callee_order.len());
    let mut items = Vec::with_capacity(1 + callee_order.len());
    let mut defs = Vec::with_capacity(1 + callee_order.len());
    items.push(HirItem::Fn(DefId(0)));
    defs.push(DefInfo {
        id: DefId(0),
        kind: DefKind::Fn,
        name: mini_fn.name.clone(),
        vis: Visibility::Private,
        attrs: Default::default(),
        from_std: false,
        span: mini_fn.span,
        hash: slime_hir::DefHash(0),
    });
    fns.insert(DefId(0), mini_fn);
    let mut next_node_id = mini_fn_node_end;
    let mut next_local_id = mini_locals.len() as u32;
    for &cid in &callee_order {
        let Some(cf) = hir.fns.get(&cid) else {
            return false;
        };
        let mini_id = callee_map[&cid];
        let mut stub = cf.clone();
        stub.def_id = mini_id;
        stub.vis = Visibility::Private;
        stub.body = None;
        let stub_hir_start = next_node_id;
        for p in &mut stub.params {
            p.local = LocalId(next_local_id);
            next_local_id += 1;
            if let Some(t) = &mut p.ty {
                assign_fresh_type_ids(t, &mut next_node_id);
            }
        }
        if let Some(ret) = &mut stub.ret {
            assign_fresh_type_ids(ret, &mut next_node_id);
        }
        stub.node_ids = stub_hir_start..next_node_id;
        stub.local_ids = stub.local_ids.start..stub.local_ids.start;
        symbols.insert(stub.name.clone(), mini_id);
        items.push(HirItem::Fn(mini_id));
        defs.push(DefInfo {
            id: mini_id,
            kind: DefKind::Fn,
            name: stub.name.clone(),
            vis: Visibility::Private,
            attrs: Default::default(),
            from_std: false,
            span: stub.span,
            hash: slime_hir::DefHash(0),
        });
        fns.insert(mini_id, stub);
    }
    let mini_hir = HirModule {
        std_module: None,
        edition: hir.edition,
        source_roots: HashMap::new(),
        source_editions: HashMap::new(),
        has_shader_operations: false,
        has_secrets: false,
        id: ModuleId(hir.id.0),
        attrs: Default::default(),
        items,
        defs,
        symbols,
        imports: Vec::new(),
        structs: HashMap::new(),
        enums: HashMap::new(),
        fns,
        traits: HashMap::new(),
        impls: Vec::new(),
        capabilities: HashMap::new(),
        type_aliases: HashMap::new(),
        consts: HashMap::new(),
        constant_scopes: Default::default(),
        tests: Vec::new(),
        inherent_methods: HashMap::new(),
        builtin_inherent_methods: HashMap::new(),
        trait_impl_methods: HashMap::new(),
        all_trait_impl_methods: HashMap::new(),
        trait_impls_by_pair: HashMap::new(),
        duplicate_inherent_methods: Vec::new(),
        locals: mini_locals,
        array_const_params: HashMap::new(),
        array_const_exprs: HashMap::new(),
        const_generic_args: HashMap::new(),
        cond_groups: HashMap::new(),
        target_context: None,
        file_target_contexts: HashMap::new(),
        diagnostics: DiagnosticBag::new(),
    };
    let mini = check_module_for_target(&mini_hir, previous.pointer_width);
    if !mini.diagnostics.is_empty()
        || !mini.shader_only.is_empty()
        || !mini.gpu_dispatches.is_empty()
        || !mini.embed_requests.is_empty()
        || mini
            .inferred_caps
            .get(&DefId(0))
            .is_some_and(|c| !c.is_empty())
        || mini
            .coerced_string_literals
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        || mini
            .coerced_vec_literals
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        || mini.try_from_impls.as_deref().is_some_and(|m| !m.is_empty())
        || mini.extern_lends.as_deref().is_some_and(|m| !m.is_empty())
        || mini.opaque_returns.as_deref().is_some_and(|m| !m.is_empty())
    {
        return false;
    }
    let (s, e) = old_range;
    for id in s..e {
        let hid = HirId(id);
        previous.expr_types.remove(&hid);
        previous.call_type_args.remove(&hid);
        previous.call_trait_ids.remove(&hid);
        if let Some(set) = previous.coerced_string_literals.as_deref_mut() {
            set.remove(&hid);
        }
        if let Some(set) = previous.coerced_vec_literals.as_deref_mut() {
            set.remove(&hid);
        }
        if let Some(map) = previous.try_from_impls.as_deref_mut() {
            map.remove(&hid);
        }
    }
    if let Some(map) = previous.extern_lends.as_deref_mut() {
        map.retain(|&(hid, _), _| hid.0 < s || hid.0 >= e);
    }
    for (id, ty) in mini.expr_types {
        if id.0 < mini_fn_node_end {
            previous.expr_types.insert(HirId(id.0 + hir_base), ty);
        }
    }
    for (id, args) in mini.call_type_args {
        if id.0 < mini_fn_node_end {
            previous.call_type_args.insert(HirId(id.0 + hir_base), args);
        }
    }
    for (id, tid) in mini.call_trait_ids {
        if id.0 < mini_fn_node_end {
            previous.call_trait_ids.insert(HirId(id.0 + hir_base), tid);
        }
    }
    previous.inferred_caps.remove(&def_id);
    true
}

fn type_is_builtin_pure(ty: &HirType) -> bool {
    match &ty.kind {
        HirTypeKind::Named {
            res: Resolution::Builtin(sym),
            args,
            ..
        } if args.is_empty() => matches!(
            sym,
            BuiltinSym::Bool
                | BuiltinSym::I8
                | BuiltinSym::I16
                | BuiltinSym::I32
                | BuiltinSym::I64
                | BuiltinSym::I128
                | BuiltinSym::Isize
                | BuiltinSym::U8
                | BuiltinSym::U16
                | BuiltinSym::U32
                | BuiltinSym::U64
                | BuiltinSym::U128
                | BuiltinSym::Usize
                | BuiltinSym::F16
                | BuiltinSym::Bf16
                | BuiltinSym::F32
                | BuiltinSym::F64
                | BuiltinSym::Char
        ),
        HirTypeKind::Tuple(ts) => ts.iter().all(type_is_builtin_pure),
        HirTypeKind::Array { elem, .. } => type_is_builtin_pure(elem),
        _ => false,
    }
}

fn params_and_ret_pure(f: &HirFn) -> bool {
    f.params.iter().all(|p| {
        !p.is_self
            && p.default.is_none()
            && p.refinement.is_none()
            && p.from_sources.is_empty()
            && p.ty.as_ref().is_some_and(type_is_builtin_pure)
    }) && f.ret.as_ref().map_or(true, type_is_builtin_pure)
}

fn pat_is_pure(pat: &HirPattern) -> bool {
    match &pat.kind {
        HirPatternKind::Wildcard | HirPatternKind::Literal { .. } => true,
        HirPatternKind::Binding { subpattern, .. } => {
            subpattern.as_deref().map_or(true, pat_is_pure)
        }
        HirPatternKind::Range { start, end, .. } => {
            start.as_deref().map_or(true, pat_is_pure) && end.as_deref().map_or(true, pat_is_pure)
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::Or(ps) => ps.iter().all(pat_is_pure),
        HirPatternKind::Path(..)
        | HirPatternKind::EnumShorthand { .. }
        | HirPatternKind::TupleStruct { .. }
        | HirPatternKind::Struct { .. }
        | HirPatternKind::Slice(_)
        | HirPatternKind::Error => false,
    }
}

fn fn_is_pure_sig(f: &HirFn) -> bool {
    !f.from_std
        && f.name != "main"
        && f.owner.is_none()
        && f.trait_id.is_none()
        && f.generics.is_empty()
        && f.needs.is_empty()
        && f.opaque_ret_bounds.is_none()
        && f.return_from.is_none()
        && f.attrs.gpu_stage.is_none()
        && !f.attrs.is_cpu_gpu
        && !f.attrs.is_step
        && !f.attrs.is_no_alloc
        && !f.attrs.is_render
        && !f.attrs.is_trusted
        && !f.attrs.is_real_time
        && !f.attrs.is_may_park
        && !f.attrs.is_worker_blocking
        && !f.attrs.is_on_cancel
        && !f.attrs.is_derive_fn
        && f.attrs.budgets.is_empty()
        && f.attrs.export.is_none()
        && params_and_ret_pure(f)
}

fn block_is_pure(
    block: &HirBlock,
    hir: &HirModule,
    previous: &CheckResult,
    self_id: DefId,
    callee_map: &mut HashMap<DefId, DefId>,
    callee_order: &mut Vec<DefId>,
) -> bool {
    block.stmts.iter().all(|s| match &s.kind {
        HirStmtKind::Let { pattern, ty, from_sources, init, else_branch, .. } => {
            from_sources.is_empty()
                && pat_is_pure(pattern)
                && ty.as_deref().map_or(true, type_is_builtin_pure)
                && expr_is_pure(init, hir, previous, self_id, callee_map, callee_order)
                && else_branch.as_deref().map_or(true, |b| {
                    block_is_pure(b, hir, previous, self_id, callee_map, callee_order)
                })
        }
        HirStmtKind::Assign { target, value, .. } => {
            expr_is_pure(target, hir, previous, self_id, callee_map, callee_order)
                && expr_is_pure(value, hir, previous, self_id, callee_map, callee_order)
        }
        HirStmtKind::Expr { expr, .. } => {
            expr_is_pure(expr, hir, previous, self_id, callee_map, callee_order)
        }
        HirStmtKind::Defer { .. }
        | HirStmtKind::ErrDefer { .. }
        | HirStmtKind::WorkgroupVar { .. }
        | HirStmtKind::Item => false,
    }) && block
        .tail
        .as_deref()
        .map_or(true, |e| expr_is_pure(e, hir, previous, self_id, callee_map, callee_order))
}

fn expr_is_pure(
    expr: &HirExpr,
    hir: &HirModule,
    previous: &CheckResult,
    self_id: DefId,
    callee_map: &mut HashMap<DefId, DefId>,
    callee_order: &mut Vec<DefId>,
) -> bool {
    match &expr.kind {
        HirExprKind::Literal(_) | HirExprKind::Continue { .. } => true,
        HirExprKind::Path { res: Resolution::Local(_), .. } => true,
        HirExprKind::Call { callee, type_args, args } if type_args.is_empty() => {
            let HirExprKind::Path { res: Resolution::Def(cid), .. } = callee.kind else {
                return false;
            };
            if cid == self_id {
                return false;
            }
            if let std::collections::hash_map::Entry::Vacant(slot) = callee_map.entry(cid) {
                if callee_order.len() >= 16
                    || previous
                        .inferred_caps
                        .get(&cid)
                        .is_some_and(|c| !c.is_empty())
                    || previous.shader_only.contains(&cid)
                {
                    return false;
                }
                let Some(cf) = hir.fns.get(&cid) else {
                    return false;
                };
                if !fn_is_pure_sig(cf) {
                    return false;
                }
                let mini_id = DefId(1 + callee_order.len() as u32);
                slot.insert(mini_id);
                callee_order.push(cid);
            }
            args.iter()
                .all(|a| expr_is_pure(&a.value, hir, previous, self_id, callee_map, callee_order))
        }
        HirExprKind::Unary { expr, .. } => {
            expr_is_pure(expr, hir, previous, self_id, callee_map, callee_order)
        }
        HirExprKind::Binary { lhs, rhs, .. } | HirExprKind::Index { base: lhs, index: rhs } => {
            expr_is_pure(lhs, hir, previous, self_id, callee_map, callee_order)
                && expr_is_pure(rhs, hir, previous, self_id, callee_map, callee_order)
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => es
            .iter()
            .all(|e| expr_is_pure(e, hir, previous, self_id, callee_map, callee_order)),
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            block_is_pure(b, hir, previous, self_id, callee_map, callee_order)
        }
        HirExprKind::If { cond, then_branch, else_branch } => {
            expr_is_pure(cond, hir, previous, self_id, callee_map, callee_order)
                && block_is_pure(then_branch, hir, previous, self_id, callee_map, callee_order)
                && else_branch.as_deref().map_or(true, |e| {
                    expr_is_pure(e, hir, previous, self_id, callee_map, callee_order)
                })
        }
        HirExprKind::While { cond, body, .. } => {
            expr_is_pure(cond, hir, previous, self_id, callee_map, callee_order)
                && block_is_pure(body, hir, previous, self_id, callee_map, callee_order)
        }
        HirExprKind::Match { scrutinee, arms } => {
            expr_is_pure(scrutinee, hir, previous, self_id, callee_map, callee_order)
                && arms.iter().all(|a| {
                    pat_is_pure(&a.pattern)
                        && a.guard.as_ref().map_or(true, |g| {
                            expr_is_pure(g, hir, previous, self_id, callee_map, callee_order)
                        })
                        && expr_is_pure(&a.body, hir, previous, self_id, callee_map, callee_order)
                })
        }
        HirExprKind::Break { value, .. } | HirExprKind::Return(value) => {
            value.as_deref().map_or(true, |v| {
                expr_is_pure(v, hir, previous, self_id, callee_map, callee_order)
            })
        }
        HirExprKind::Range { start, end, .. } => {
            start.as_deref().map_or(true, |s| {
                expr_is_pure(s, hir, previous, self_id, callee_map, callee_order)
            }) && end.as_deref().map_or(true, |e| {
                expr_is_pure(e, hir, previous, self_id, callee_map, callee_order)
            })
        }
        HirExprKind::FormatString { parts } => parts.iter().all(|p| match p {
            HirFormatPart::Literal(_) => true,
            HirFormatPart::Expr { expr, .. } => {
                expr_is_pure(expr, hir, previous, self_id, callee_map, callee_order)
            }
        }),
        _ => false,
    }
}

fn assign_fresh_type_ids(t: &mut HirType, next_id: &mut u32) {
    t.id = HirId(*next_id);
    *next_id += 1;
    match &mut t.kind {
        HirTypeKind::Named { args, .. } => {
            for a in args {
                assign_fresh_type_ids(a, next_id);
            }
        }
        HirTypeKind::Tuple(ts) => {
            for x in ts {
                assign_fresh_type_ids(x, next_id);
            }
        }
        HirTypeKind::Array { elem, .. } | HirTypeKind::Slice(elem) => {
            assign_fresh_type_ids(elem, next_id);
        }
        HirTypeKind::Fn { params, ret, .. } => {
            for (_, p) in params {
                assign_fresh_type_ids(p, next_id);
            }
            assign_fresh_type_ids(ret, next_id);
        }
        HirTypeKind::Infer | HirTypeKind::Error => {}
    }
}

fn rebase_fn(f: &mut HirFn, hir_base: u32, local_base: u32, callee_map: &HashMap<DefId, DefId>) {
    for p in &mut f.params {
        p.local.0 -= local_base;
        if let Some(t) = &mut p.ty {
            rebase_type(t, hir_base);
        }
    }
    if let Some(ret) = &mut f.ret {
        rebase_type(ret, hir_base);
    }
    if let Some(b) = &mut f.body {
        rebase_block(b, hir_base, local_base, callee_map);
    }
}

fn rebase_type(t: &mut HirType, hir_base: u32) {
    t.id.0 -= hir_base;
    match &mut t.kind {
        HirTypeKind::Named { args, .. } => {
            for a in args {
                rebase_type(a, hir_base);
            }
        }
        HirTypeKind::Tuple(ts) => {
            for x in ts {
                rebase_type(x, hir_base);
            }
        }
        HirTypeKind::Array { elem, .. } | HirTypeKind::Slice(elem) => rebase_type(elem, hir_base),
        HirTypeKind::Fn { params, ret, .. } => {
            for (_, p) in params {
                rebase_type(p, hir_base);
            }
            rebase_type(ret, hir_base);
        }
        HirTypeKind::Infer | HirTypeKind::Error => {}
    }
}

fn rebase_block(b: &mut HirBlock, hir_base: u32, local_base: u32, callee_map: &HashMap<DefId, DefId>) {
    b.id.0 -= hir_base;
    for s in &mut b.stmts {
        s.id.0 -= hir_base;
        match &mut s.kind {
            HirStmtKind::Let { pattern, ty, init, else_branch, .. } => {
                rebase_pat(pattern, hir_base, local_base);
                if let Some(t) = ty {
                    rebase_type(t, hir_base);
                }
                rebase_expr(init, hir_base, local_base, callee_map);
                if let Some(eb) = else_branch {
                    rebase_block(eb, hir_base, local_base, callee_map);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                rebase_expr(target, hir_base, local_base, callee_map);
                rebase_expr(value, hir_base, local_base, callee_map);
            }
            HirStmtKind::Expr { expr, .. } => rebase_expr(expr, hir_base, local_base, callee_map),
            _ => {}
        }
    }
    if let Some(t) = &mut b.tail {
        rebase_expr(t, hir_base, local_base, callee_map);
    }
}

fn rebase_pat(p: &mut HirPattern, hir_base: u32, local_base: u32) {
    p.id.0 -= hir_base;
    match &mut p.kind {
        HirPatternKind::Binding { local, subpattern, .. } => {
            local.0 -= local_base;
            if let Some(sp) = subpattern {
                rebase_pat(sp, hir_base, local_base);
            }
        }
        HirPatternKind::Range { start, end, .. } => {
            if let Some(s) = start {
                rebase_pat(s, hir_base, local_base);
            }
            if let Some(e) = end {
                rebase_pat(e, hir_base, local_base);
            }
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::Or(ps) => {
            for x in ps {
                rebase_pat(x, hir_base, local_base);
            }
        }
        _ => {}
    }
}

fn rebase_expr(e: &mut HirExpr, hir_base: u32, local_base: u32, callee_map: &HashMap<DefId, DefId>) {
    e.id.0 -= hir_base;
    match &mut e.kind {
        HirExprKind::Path { res: Resolution::Local(l), .. } => {
            l.0 -= local_base;
        }
        HirExprKind::Call { callee, args, .. } => {
            callee.id.0 -= hir_base;
            if let HirExprKind::Path { res: Resolution::Def(cid), .. } = &mut callee.kind {
                if let Some(&mini_id) = callee_map.get(cid) {
                    *cid = mini_id;
                }
            }
            for a in args {
                rebase_expr(&mut a.value, hir_base, local_base, callee_map);
            }
        }
        HirExprKind::Unary { expr, .. } => {
            rebase_expr(expr, hir_base, local_base, callee_map);
        }
        HirExprKind::Binary { lhs, rhs, .. } | HirExprKind::Index { base: lhs, index: rhs } => {
            rebase_expr(lhs, hir_base, local_base, callee_map);
            rebase_expr(rhs, hir_base, local_base, callee_map);
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for x in es {
                rebase_expr(x, hir_base, local_base, callee_map);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            rebase_block(b, hir_base, local_base, callee_map);
        }
        HirExprKind::If { cond, then_branch, else_branch } => {
            rebase_expr(cond, hir_base, local_base, callee_map);
            rebase_block(then_branch, hir_base, local_base, callee_map);
            if let Some(eb) = else_branch {
                rebase_expr(eb, hir_base, local_base, callee_map);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            rebase_expr(cond, hir_base, local_base, callee_map);
            rebase_block(body, hir_base, local_base, callee_map);
        }
        HirExprKind::Match { scrutinee, arms } => {
            rebase_expr(scrutinee, hir_base, local_base, callee_map);
            for a in arms {
                rebase_pat(&mut a.pattern, hir_base, local_base);
                if let Some(g) = &mut a.guard {
                    rebase_expr(g, hir_base, local_base, callee_map);
                }
                rebase_expr(&mut a.body, hir_base, local_base, callee_map);
            }
        }
        HirExprKind::Break { value, .. } | HirExprKind::Return(value) => {
            if let Some(v) = value {
                rebase_expr(v, hir_base, local_base, callee_map);
            }
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                rebase_expr(s, hir_base, local_base, callee_map);
            }
            if let Some(en) = end {
                rebase_expr(en, hir_base, local_base, callee_map);
            }
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let HirFormatPart::Expr { expr, .. } = p {
                    rebase_expr(expr, hir_base, local_base, callee_map);
                }
            }
        }
        _ => {}
    }
}
