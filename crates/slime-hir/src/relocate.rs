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
}

impl Relocator<'_> {
    #[inline]
    pub fn shift_span(&self, span: &mut Span) {
        if self.byte_delta != 0 && *span != Span::DUMMY {
            span.start = (i64::from(span.start) + self.byte_delta) as u32;
            span.end = (i64::from(span.end) + self.byte_delta) as u32;
        }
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
            self.shift_span(&mut g.span);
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
}
