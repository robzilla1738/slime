//! Shift untouched HIR spans, node IDs, local IDs, and remapped definition IDs in place.
//! Destructures every variant exhaustively so new HIR nodes require an explicit decision.

use std::collections::{HashMap, HashSet};

use slime_diagnostics::Span;

use crate::hir::*;
use crate::ids::{DefId, HirId, LocalId};

pub(crate) struct Relocator<'a> {
    pub byte_delta: i64,
    pub hir_delta: i64,
    pub local_delta: i64,
    pub def_remap: Option<&'a HashMap<DefId, DefId>>,
    /// Names newly introduced by an insertion. If an untouched suffix path
    /// matches one of these bare names, fall back to full lowering.
    pub added_names: &'a HashSet<String>,
    /// When set, shift only spans belonging to `file` with `start >= min_start`.
    pub min_start: Option<(slime_diagnostics::FileId, u32)>,
}

impl Relocator<'_> {
    #[inline]
    pub fn shift_span(&self, span: &mut Span) {
        if self.byte_delta == 0 || *span == Span::DUMMY {
            return;
        }
        if let Some((file, min_start)) = self.min_start {
            if span.file != file || span.start < min_start {
                return;
            }
        }
        span.start = (i64::from(span.start) + self.byte_delta) as u32;
        span.end = (i64::from(span.end) + self.byte_delta) as u32;
    }

    #[inline]
    fn shift_hir_id(&self, id: &mut HirId) {
        if self.hir_delta != 0 {
            id.0 = (i64::from(id.0) + self.hir_delta) as u32;
        }
    }

    #[inline]
    fn shift_local_id(&self, id: &mut LocalId) {
        if self.local_delta != 0 {
            id.0 = (i64::from(id.0) + self.local_delta) as u32;
        }
    }

    #[inline]
    fn shift_def_id(&self, id: &mut DefId) -> bool {
        let Some(remap) = self.def_remap else {
            return true;
        };
        let Some(&next) = remap.get(id) else {
            return false;
        };
        *id = next;
        true
    }

    fn shift_res(&self, res: &mut Resolution) -> bool {
        match res {
            Resolution::Def(id) => self.shift_def_id(id),
            Resolution::Local(id) => {
                self.shift_local_id(id);
                true
            }
            Resolution::Variant(id, _) => self.shift_def_id(id),
            Resolution::SelfType(Some(id)) => self.shift_def_id(id),
            Resolution::SelfType(None)
            | Resolution::TypeParam(_, _)
            | Resolution::Builtin(_)
            | Resolution::Error => true,
        }
    }

    pub fn relocate_fn(&self, f: &mut HirFn) -> bool {
        let HirFn {
            node_ids,
            local_ids,
            def_id,
            name: _,
            vis,
            attrs: _,
            generics,
            impl_generics_count: _,
            params,
            ret,
            opaque_ret_bounds,
            return_from,
            needs: _,
            owner,
            builtin_owner: _,
            from_std: _,
            trait_id,
            body,
            span,
        } = f;
        if let slime_syntax::ast::Visibility::Public(vis_span) = vis {
            self.shift_span(vis_span);
        }
        if self.hir_delta != 0 {
            node_ids.start = (i64::from(node_ids.start) + self.hir_delta) as u32;
            node_ids.end = (i64::from(node_ids.end) + self.hir_delta) as u32;
        }
        if self.local_delta != 0 {
            local_ids.start = (i64::from(local_ids.start) + self.local_delta) as u32;
            local_ids.end = (i64::from(local_ids.end) + self.local_delta) as u32;
        }
        if !self.shift_def_id(def_id) {
            return false;
        }
        if let Some(id) = owner {
            if !self.shift_def_id(id) {
                return false;
            }
        }
        if let Some(id) = trait_id {
            if !self.shift_def_id(id) {
                return false;
            }
        }
        for g in generics {
            if !self.relocate_generic_param(g) {
                return false;
            }
        }
        for p in params {
            let HirParam {
                local,
                name: _,
                attrs: _,
                mode: _,
                is_self: _,
                ty,
                from_sources: _,
                refinement,
                default,
                span,
            } = p;
            self.shift_local_id(local);
            self.shift_span(span);
            if let Some(t) = ty {
                if !self.relocate_type(t) {
                    return false;
                }
            }
            if let Some(r) = refinement {
                if !self.relocate_expr(r) {
                    return false;
                }
            }
            if let Some(d) = default {
                if !self.relocate_expr(d) {
                    return false;
                }
            }
        }
        if let Some(t) = ret {
            if !self.relocate_type(t) {
                return false;
            }
        }
        if let Some(bounds) = opaque_ret_bounds {
            for (tid, _, bspan) in bounds {
                if let Some(id) = tid {
                    if !self.shift_def_id(id) {
                        return false;
                    }
                }
                self.shift_span(bspan);
            }
        }
        if let Some(sources) = return_from {
            for (_, lid, sp) in sources {
                if let Some(id) = lid {
                    self.shift_local_id(id);
                }
                self.shift_span(sp);
            }
        }
        if let Some(b) = body {
            if !self.relocate_block(b) {
                return false;
            }
        }
        self.shift_span(span);
        true
    }

    pub fn relocate_test(&self, t: &mut HirTest) -> bool {
        let HirTest {
            node_ids,
            def_id,
            name: _,
            params,
            needs: _,
            replay: _,
            releases: _,
            when_cond: _,
            body,
            span,
        } = t;
        if self.hir_delta != 0 {
            node_ids.start = (i64::from(node_ids.start) + self.hir_delta) as u32;
            node_ids.end = (i64::from(node_ids.end) + self.hir_delta) as u32;
        }
        if !self.shift_def_id(def_id) {
            return false;
        }
        for p in params {
            self.shift_local_id(&mut p.local);
            if !self.relocate_type(&mut p.ty) {
                return false;
            }
            self.shift_span(&mut p.span);
        }
        self.shift_span(span);
        self.relocate_block(body)
    }

    fn relocate_type(&self, ty: &mut HirType) -> bool {
        let HirType { id, kind, attrs: _, span } = ty;
        self.shift_hir_id(id);
        self.shift_span(span);
        match kind {
            HirTypeKind::Named { res, name, args } => {
                if !self.added_names.is_empty() && self.added_names.contains(name) {
                    return false;
                }
                if !self.shift_res(res) {
                    return false;
                }
                args.iter_mut().all(|a| self.relocate_type(a))
            }
            HirTypeKind::Tuple(elems) => elems.iter_mut().all(|e| self.relocate_type(e)),
            HirTypeKind::Array { elem, len: _ } | HirTypeKind::Slice(elem) => {
                self.relocate_type(elem)
            }
            HirTypeKind::Fn { params, ret, needs: _ } => {
                params.iter_mut().all(|(_, p)| self.relocate_type(p)) && self.relocate_type(ret)
            }
            HirTypeKind::Infer | HirTypeKind::Error => true,
        }
    }

    fn relocate_block(&self, block: &mut HirBlock) -> bool {
        let HirBlock { id, stmts, tail, span } = block;
        self.shift_hir_id(id);
        self.shift_span(span);
        for s in stmts {
            if !self.relocate_stmt(s) {
                return false;
            }
        }
        if let Some(t) = tail {
            if !self.relocate_expr(t) {
                return false;
            }
        }
        true
    }

    fn relocate_stmt(&self, stmt: &mut HirStmt) -> bool {
        let HirStmt { id, kind, span } = stmt;
        self.shift_hir_id(id);
        self.shift_span(span);
        match kind {
            HirStmtKind::Let {
                is_mut: _,
                pattern,
                ty,
                from_sources: _,
                init,
                else_branch,
            } => {
                self.relocate_pattern(pattern)
                    && ty.as_mut().map_or(true, |t| self.relocate_type(t))
                    && self.relocate_expr(init)
                    && else_branch.as_mut().map_or(true, |b| self.relocate_block(b))
            }
            HirStmtKind::Assign { target, op: _, value } => {
                self.relocate_expr(target) && self.relocate_expr(value)
            }
            HirStmtKind::Expr { expr, has_semi: _ }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => self.relocate_expr(expr),
            HirStmtKind::WorkgroupVar { local, name: _, ty } => {
                self.shift_local_id(local);
                self.relocate_type(ty)
            }
            HirStmtKind::Item => false,
        }
    }

    fn relocate_expr(&self, expr: &mut HirExpr) -> bool {
        let HirExpr { id, kind, span } = expr;
        self.shift_hir_id(id);
        self.shift_span(span);
        match kind {
            HirExprKind::Literal(_) | HirExprKind::Continue { .. } | HirExprKind::Error => true,
            HirExprKind::Yield(v) => self.relocate_expr(v),
            HirExprKind::Path { segments, res } => {
                if !self.added_names.is_empty()
                    && segments.first().is_some_and(|s| self.added_names.contains(s))
                {
                    return false;
                }
                self.shift_res(res)
            }
            HirExprKind::EnumShorthand { name: _, args } => {
                args.as_mut().map_or(true, |as_| self.relocate_call_args(as_))
            }
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                es.iter_mut().all(|e| self.relocate_expr(e))
            }
            HirExprKind::ArrayRepeat { value, count, const_len: _ } => {
                self.relocate_expr(value) && self.relocate_expr(count)
            }
            HirExprKind::MapLit(pairs) => {
                pairs.iter_mut().all(|(k, v)| self.relocate_expr(k) && self.relocate_expr(v))
            }
            HirExprKind::StructLit { res, name, fields, rest } => {
                if !self.added_names.is_empty() && self.added_names.contains(name) {
                    return false;
                }
                if !self.shift_res(res) {
                    return false;
                }
                for (_, fe, fspan) in fields {
                    self.shift_span(fspan);
                    if !self.relocate_expr(fe) {
                        return false;
                    }
                }
                rest.as_mut().map_or(true, |r| self.relocate_expr(r))
            }
            HirExprKind::Unary { op: _, expr } | HirExprKind::Try(expr) => self.relocate_expr(expr),
            HirExprKind::Binary { op: _, lhs, rhs } => {
                self.relocate_expr(lhs) && self.relocate_expr(rhs)
            }
            HirExprKind::Range { start, end, inclusive: _ } => {
                start.as_mut().map_or(true, |s| self.relocate_expr(s))
                    && end.as_mut().map_or(true, |e| self.relocate_expr(e))
            }
            HirExprKind::Field { base, field: _, field_span } => {
                self.shift_span(field_span);
                self.relocate_expr(base)
            }
            HirExprKind::FieldProject { base, field_local: _, field_name: _, field_span } => {
                self.shift_span(field_span);
                self.relocate_expr(base)
            }
            HirExprKind::MethodCall {
                base,
                method: _,
                method_span,
                type_args,
                args,
            } => {
                self.shift_span(method_span);
                self.relocate_expr(base)
                    && type_args.iter_mut().all(|t| self.relocate_type(t))
                    && self.relocate_call_args(args)
            }
            HirExprKind::TypeApply { expr, type_args } => {
                self.relocate_expr(expr) && type_args.iter_mut().all(|t| self.relocate_type(t))
            }
            HirExprKind::Call { callee, type_args, args } => {
                self.relocate_expr(callee)
                    && type_args.iter_mut().all(|t| self.relocate_type(t))
                    && self.relocate_call_args(args)
            }
            HirExprKind::Index { base, index } => {
                self.relocate_expr(base) && self.relocate_expr(index)
            }
            HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => self.relocate_block(b),
            HirExprKind::If { cond, then_branch, else_branch } => {
                self.relocate_expr(cond)
                    && self.relocate_block(then_branch)
                    && else_branch.as_mut().map_or(true, |e| self.relocate_expr(e))
            }
            HirExprKind::Match { scrutinee, arms } => {
                if !self.relocate_expr(scrutinee) {
                    return false;
                }
                for arm in arms {
                    let HirMatchArm { pattern, guard, body, span } = arm;
                    self.shift_span(span);
                    if !self.relocate_pattern(pattern)
                        || !guard.as_mut().map_or(true, |g| self.relocate_expr(g))
                        || !self.relocate_expr(body)
                    {
                        return false;
                    }
                }
                true
            }
            HirExprKind::For { binders, iter, body, .. } => {
                binders.iter_mut().all(|(_, p)| self.relocate_pattern(p))
                    && self.relocate_expr(iter)
                    && self.relocate_block(body)
            }
            HirExprKind::While { cond, body, .. } => {
                self.relocate_expr(cond) && self.relocate_block(body)
            }
            HirExprKind::Break { value: v, .. } | HirExprKind::Return(v) => {
                v.as_mut().map_or(true, |x| self.relocate_expr(x))
            }
            HirExprKind::Assert { cond, message } => {
                self.relocate_expr(cond) && message.as_mut().map_or(true, |m| self.relocate_expr(m))
            }
            HirExprKind::Closure { params, ret, body } => {
                for (_, p, t) in params {
                    if !self.relocate_pattern(p) || !t.as_mut().map_or(true, |t| self.relocate_type(t))
                    {
                        return false;
                    }
                }
                ret.as_mut().map_or(true, |r| self.relocate_type(r)) && self.relocate_expr(body)
            }
            HirExprKind::Provide { providers, body } => {
                providers.iter_mut().all(|p| self.relocate_expr(p)) && self.relocate_block(body)
            }
            HirExprKind::FormatString { parts } => parts.iter_mut().all(|p| match p {
                HirFormatPart::Literal(_) => true,
                HirFormatPart::Expr { expr, spec: _, span } => {
                    self.shift_span(span);
                    self.relocate_expr(expr)
                }
            }),
            HirExprKind::ComptimeFor { binder: _, binder_name: _, target, kind: _, body } => {
                self.relocate_type(target) && self.relocate_block(body)
            }
            HirExprKind::When {
                cond: _,
                cond_span,
                then_branch,
                else_branch,
            } => {
                self.shift_span(cond_span);
                self.relocate_block(then_branch)
                    && match else_branch.as_deref_mut() {
                        Some(e) => self.relocate_expr(e),
                        None => true,
                    }
            }
        }
    }

    fn relocate_call_args(&self, args: &mut [HirCallArg]) -> bool {
        for a in args {
            let HirCallArg { label: _, mode: _, value, span } = a;
            self.shift_span(span);
            if !self.relocate_expr(value) {
                return false;
            }
        }
        true
    }

    fn relocate_pattern(&self, pat: &mut HirPattern) -> bool {
        let HirPattern { id, kind, span } = pat;
        self.shift_hir_id(id);
        self.shift_span(span);
        match kind {
            HirPatternKind::Wildcard | HirPatternKind::Literal { .. } | HirPatternKind::Error => {
                true
            }
            HirPatternKind::Binding { local, name, is_mut: _, subpattern } => {
                if !self.added_names.is_empty() && self.added_names.contains(name) {
                    return false;
                }
                self.shift_local_id(local);
                subpattern.as_mut().map_or(true, |sp| self.relocate_pattern(sp))
            }
            HirPatternKind::Range { start, end, inclusive: _ } => {
                start.as_mut().map_or(true, |s| self.relocate_pattern(s))
                    && end.as_mut().map_or(true, |e| self.relocate_pattern(e))
            }
            HirPatternKind::Path(res, segs) => {
                if !self.added_names.is_empty()
                    && segs.first().is_some_and(|s| self.added_names.contains(s))
                {
                    return false;
                }
                self.shift_res(res)
            }
            HirPatternKind::EnumShorthand { name: _, payload } => match payload {
                HirEnumPatPayload::Unit => true,
                HirEnumPatPayload::Tuple(ps) => ps.iter_mut().all(|p| self.relocate_pattern(p)),
                HirEnumPatPayload::Struct { fields, has_rest: _ } => {
                    self.relocate_struct_pat_fields(fields)
                }
            },
            HirPatternKind::TupleStruct { res, segments, fields } => {
                if !self.added_names.is_empty()
                    && segments.first().is_some_and(|s| self.added_names.contains(s))
                {
                    return false;
                }
                self.shift_res(res) && fields.iter_mut().all(|p| self.relocate_pattern(p))
            }
            HirPatternKind::Struct { res, segments, fields, has_rest: _ } => {
                if !self.added_names.is_empty()
                    && segments.first().is_some_and(|s| self.added_names.contains(s))
                {
                    return false;
                }
                self.shift_res(res) && self.relocate_struct_pat_fields(fields)
            }
            HirPatternKind::Tuple(ps) | HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) => {
                ps.iter_mut().all(|p| self.relocate_pattern(p))
            }
        }
    }

    fn relocate_struct_pat_fields(&self, fields: &mut [HirStructPatField]) -> bool {
        for f in fields {
            let HirStructPatField {
                name: _,
                is_mut: _,
                shorthand_local,
                pattern,
                span,
            } = f;
            self.shift_span(span);
            if let Some(local) = shorthand_local {
                self.shift_local_id(local);
            }
            if let Some(p) = pattern {
                if !self.relocate_pattern(p) {
                    return false;
                }
            }
        }
        true
    }

    fn relocate_field(&self, field: &mut HirField) -> bool {
        let HirField {
            name: _,
            vis,
            attrs: _,
            ty,
            refinement,
            default,
            span,
        } = field;
        if let slime_syntax::ast::Visibility::Public(vs) = vis {
            self.shift_span(vs);
        }
        self.shift_span(span);
        self.relocate_type(ty)
            && refinement.as_mut().map_or(true, |r| self.relocate_expr(r))
            && default.as_mut().map_or(true, |d| self.relocate_expr(d))
    }

    fn relocate_generic_param(&self, g: &mut HirGenericParam) -> bool {
        let HirGenericParam {
            index: _,
            name: _,
            bounds: _,
            bound_ids: _,
            bound_args,
            fn_bounds,
            is_const: _,
            const_ty,
            default_ty,
            default_const: _,
            span,
        } = g;
        self.shift_span(span);
        bound_args.iter_mut().flatten().all(|ty| self.relocate_type(ty))
            && fn_bounds.iter_mut().all(|(_, ty)| self.relocate_type(ty))
            && const_ty.as_mut().map_or(true, |ty| self.relocate_type(ty))
            && default_ty.as_mut().map_or(true, |ty| self.relocate_type(ty))
    }

    fn relocate_assoc_type(&self, a: &mut HirAssocType) -> bool {
        self.shift_span(&mut a.span);
        a.generics.iter_mut().all(|g| self.relocate_generic_param(g))
            && a.target.as_mut().map_or(true, |t| self.relocate_type(t))
    }

    fn relocate_assoc_const(&self, a: &mut HirAssocConst) -> bool {
        self.shift_span(&mut a.span);
        self.relocate_type(&mut a.ty)
            && a.value.as_mut().map_or(true, |v| self.relocate_expr(v))
    }
}

/// Shift all non-std source spans in `hir` belonging to `file` with `span.start >= old_end`
/// by `byte_delta`. Returns `false` without mutating `hir` when spans cannot be shifted safely.
pub fn shift_hir_spans_from(
    hir: &mut HirModule,
    file: slime_diagnostics::FileId,
    old_end: u32,
    byte_delta: i64,
) -> bool {
    if byte_delta == 0 {
        return true;
    }
    if !hir.constant_scopes.is_empty()
        || !hir.array_const_exprs.is_empty()
        || !hir.diagnostics.is_empty()
        || hir.defs.iter().any(|d| {
            !d.from_std
                && d.span != Span::DUMMY
                && d.span.file == file
                && d.span.start >= old_end
                && !(i64::from(d.span.start) + byte_delta >= 0
                    && i64::from(d.span.end) + byte_delta <= i64::from(u32::MAX))
        })
    {
        return false;
    }
    let span_ok = |sp: Span| -> bool {
        sp == Span::DUMMY
            || sp.file != file
            || sp.start < old_end
            || (i64::from(sp.start) + byte_delta >= 0
                && i64::from(sp.end) + byte_delta <= i64::from(u32::MAX))
    };
    if hir.imports.iter().any(|imp| !span_ok(imp.span))
        || hir.trait_impls_by_pair.values().flatten().any(|&sp| !span_ok(sp))
        || hir
            .duplicate_inherent_methods
            .iter()
            .any(|(_, _, a, b)| !span_ok(*a) || !span_ok(*b))
        || hir
            .all_trait_impl_methods
            .values()
            .flatten()
            .any(|c| !span_ok(c.span))
    {
        return false;
    }
    // Check item spans up front so a u32 overflow leaves `hir` untouched.
    for item in &hir.items {
        if let HirItem::Error(sp) = *item {
            if !span_ok(sp) {
                return false;
            }
        }
    }
    let mut std_local_ranges: Vec<std::ops::Range<u32>> = Vec::new();
    for f in hir.fns.values() {
        if f.from_std && f.local_ids.start < f.local_ids.end {
            std_local_ranges.push(f.local_ids.clone());
        } else if !f.from_std && !span_ok(f.span) {
            return false;
        }
    }
    for (&id, s) in &hir.structs {
        if !hir.is_std_def(id) && !span_ok(s.span) {
            return false;
        }
    }
    for (&id, e) in &hir.enums {
        if !hir.is_std_def(id) && !span_ok(e.span) {
            return false;
        }
    }
    for t in &hir.tests {
        if !span_ok(t.span) {
            return false;
        }
    }
    if hir
        .impls
        .iter()
        .any(|imp| imp.span.file == file && !span_ok(imp.span))
        || hir
            .traits
            .iter()
            .any(|(&id, tr)| !hir.is_std_def(id) && !span_ok(tr.span))
        || hir
            .capabilities
            .values()
            .any(|cap| !hir.is_std_def(cap.def_id) && !span_ok(cap.span))
        || hir
            .type_aliases
            .iter()
            .any(|(&id, ta)| !hir.is_std_def(id) && !span_ok(ta.span))
        || hir
            .consts
            .iter()
            .any(|(&id, c)| !hir.is_std_def(id) && !span_ok(c.span))
    {
        return false;
    }
    let empty_names = HashSet::new();
    let reloc = Relocator {
        byte_delta,
        hir_delta: 0,
        local_delta: 0,
        def_remap: None,
        added_names: &empty_names,
        min_start: Some((file, old_end)),
    };
    let mut std_def_flags = Vec::new();
    let has_std_defs = hir.defs.iter().any(|d| d.from_std);
    if has_std_defs {
        std_def_flags = hir.defs.iter().map(|d| d.from_std).collect();
    }
    let is_std_id = |id: DefId| -> bool {
        has_std_defs && std_def_flags.get(id.0 as usize).copied().unwrap_or(false)
    };
    let is_std_local = |lid: LocalId| -> bool {
        !std_local_ranges.is_empty() && std_local_ranges.iter().any(|r| r.contains(&lid.0))
    };

    for d in &mut hir.defs {
        if !d.from_std {
            reloc.shift_span(&mut d.span);
            if let slime_syntax::ast::Visibility::Public(vs) = &mut d.vis {
                reloc.shift_span(vs);
            }
        }
    }
    for item in &mut hir.items {
        if let HirItem::Error(sp) = item {
            reloc.shift_span(sp);
        }
    }
    for imp in &mut hir.imports {
        reloc.shift_span(&mut imp.span);
    }
    for (&id, s) in &mut hir.structs {
        if is_std_id(id) {
            continue;
        }
        reloc.shift_span(&mut s.span);
        for g in &mut s.generics {
            reloc.relocate_generic_param(g);
        }
        for f in &mut s.fields {
            reloc.relocate_field(f);
        }
    }
    for (&id, e) in &mut hir.enums {
        if is_std_id(id) {
            continue;
        }
        reloc.shift_span(&mut e.span);
        for g in &mut e.generics {
            reloc.relocate_generic_param(g);
        }
        for v in &mut e.variants {
            reloc.shift_span(&mut v.span);
            match &mut v.kind {
                HirVariantKind::Unit => {}
                HirVariantKind::Tuple(ts) => {
                    for t in ts {
                        reloc.relocate_type(t);
                    }
                }
                HirVariantKind::Struct(fs) => {
                    for f in fs {
                        reloc.relocate_field(f);
                    }
                }
            }
        }
    }
    for f in hir.fns.values_mut() {
        if f.from_std || is_std_id(f.def_id) {
            continue;
        }
        let ok = reloc.relocate_fn(f);
        debug_assert!(ok, "shift_hir_spans_from has def_remap=None");
    }
    for (&id, tr) in &mut hir.traits {
        if is_std_id(id) {
            continue;
        }
        reloc.shift_span(&mut tr.span);
        for sp in &mut tr.supertrait_spans {
            reloc.shift_span(sp);
        }
        for g in &mut tr.generics {
            reloc.relocate_generic_param(g);
        }
        for a in &mut tr.assoc_types {
            reloc.relocate_assoc_type(a);
        }
        for c in &mut tr.assoc_consts {
            reloc.relocate_assoc_const(c);
        }
    }
    for imp in &mut hir.impls {
        if imp.span.file != file {
            continue;
        }
        reloc.shift_span(&mut imp.span);
        for g in &mut imp.generics {
            reloc.relocate_generic_param(g);
        }
        for ta in &mut imp.trait_args {
            reloc.relocate_type(ta);
        }
        reloc.relocate_type(&mut imp.target);
        for a in &mut imp.assoc_types {
            reloc.relocate_assoc_type(a);
        }
        for c in &mut imp.assoc_consts {
            reloc.relocate_assoc_const(c);
        }
    }
    for cap in hir.capabilities.values_mut() {
        if !is_std_id(cap.def_id) {
            reloc.shift_span(&mut cap.span);
        }
    }
    for (&id, ta) in &mut hir.type_aliases {
        if is_std_id(id) {
            continue;
        }
        reloc.shift_span(&mut ta.span);
        for g in &mut ta.generics {
            reloc.relocate_generic_param(g);
        }
        if let Some(t) = &mut ta.target {
            reloc.relocate_type(t);
        }
    }
    for (&id, c) in &mut hir.consts {
        if is_std_id(id) {
            continue;
        }
        reloc.shift_span(&mut c.span);
        reloc.relocate_type(&mut c.ty);
        if let Some(v) = &mut c.value {
            reloc.relocate_expr(v);
        }
    }
    for t in &mut hir.tests {
        reloc.relocate_test(t);
    }
    for local in &mut hir.locals {
        if !is_std_local(local.id) {
            reloc.shift_span(&mut local.span);
        }
    }
    for spans in hir.trait_impls_by_pair.values_mut() {
        for sp in spans {
            reloc.shift_span(sp);
        }
    }
    for cands in hir.all_trait_impl_methods.values_mut() {
        for c in cands {
            if !is_std_id(c.fn_id) {
                reloc.shift_span(&mut c.span);
            }
        }
    }
    for (_, _, a, b) in &mut hir.duplicate_inherent_methods {
        reloc.shift_span(a);
        reloc.shift_span(b);
    }
    true
}
