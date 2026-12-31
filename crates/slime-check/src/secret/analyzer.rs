//! Statement, pattern, and expression taint propagation for `Secret<T>`.

use std::collections::{HashMap, HashSet};

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{
    DefId, HirBlock, HirEnumPatPayload, HirExpr, HirExprKind, HirFormatPart, HirId,
    HirMatchArm, HirModule, HirPattern, HirPatternKind, HirStmt, HirStmtKind, LocalId,
    Resolution,
};
use slime_syntax::ast::{AssignOp, BinaryOp};

use crate::checker::{resolve_hir_type, HirIdMap};
use crate::ty::Ty;

use super::{binary_op_str, place_root_and_field, place_root_local, seed_taint_for_ty, FnSummary, SinkInfo, Taint};

#[derive(Clone)]
pub(super) struct ClosureInfo {
    pub(super) params: Vec<(slime_syntax::ast::ParamMode, slime_hir::HirPattern, Option<slime_hir::HirType>)>,
    pub(super) body: Box<HirExpr>,
    pub(super) captured_locals: HashMap<LocalId, Taint>,
}

pub(super) struct Analyzer<'a> {
    pub(super) hir: &'a HirModule,
    pub(super) expr_types: &'a HirIdMap<Ty>,
    pub(super) summaries: &'a HashMap<DefId, FnSummary>,
    pub(super) locals: HashMap<LocalId, Taint>,
    pub(super) field_taint: HashMap<(LocalId, String), Taint>,
    pub(super) local_types: HashMap<LocalId, Ty>,
    pub(super) closures: HashMap<LocalId, ClosureInfo>,
    pub(super) diagnostics: Option<&'a mut slime_diagnostics::DiagnosticBag>,
    pub(super) reported: HashSet<(u32, u32, u32, &'static str)>,
    pub(super) ret_taint: Taint,
    pub(super) param_sinks_hit: Vec<SinkInfo>,
    pub(super) active_param: Option<usize>,
    pub(super) branch_depth: u32,
    pub(super) enclosing_fn_name: &'a str,
}

impl<'a> Analyzer<'a> {
    pub(super) fn copy_fields_from(&mut self, src: LocalId, dst: LocalId) {
        if src == dst {
            return;
        }
        let entries: Vec<(String, Taint)> = self
            .field_taint
            .iter()
            .filter(|((loc, _), t)| *loc == src && t.any())
            .map(|((_, field), &t)| (field.clone(), t))
            .collect();
        for (field, t) in entries {
            let entry = self.field_taint.entry((dst, field)).or_default();
            *entry = entry.join(t);
        }
    }

    pub(super) fn copy_elem_taint_from(&mut self, src: LocalId, dst: LocalId) {
        if src == dst {
            return;
        }
        if let Some(&t) = self.field_taint.get(&(src, "[]".to_owned())) {
            if t.any() {
                let entry = self.field_taint.entry((dst, "[]".to_owned())).or_default();
                *entry = entry.join(t);
            }
        }
    }

    pub(super) fn propagate_container_fields(&mut self, dst: LocalId, init: &HirExpr) {
        if let Some((src, None)) = place_root_and_field(init) {
            self.copy_fields_from(src, dst);
            return;
        }
        match &init.kind {
            HirExprKind::Index { base, index }
                if matches!(&index.kind, HirExprKind::Range { .. }) =>
            {
                if let Some(src) = place_root_local(base) {
                    self.copy_elem_taint_from(src, dst);
                }
            }
            HirExprKind::MethodCall { base, method, .. }
                if matches!(
                    method.as_str(),
                    "as_slice" | "as_mut_slice" | "slice" | "clone" | "to_vec" | "split_at"
                ) =>
            {
                if let Some(src) = place_root_local(base) {
                    self.copy_elem_taint_from(src, dst);
                }
            }
            _ => {}
        }
    }

    pub(super) fn resolve_container_elem_taint(&self, expr: &HirExpr) -> Taint {
        match &expr.kind {
            HirExprKind::Index { base, index }
                if matches!(&index.kind, HirExprKind::Range { .. }) =>
            {
                self.resolve_container_elem_taint(base)
            }
            HirExprKind::MethodCall { base, method, .. }
                if matches!(
                    method.as_str(),
                    "as_slice" | "as_mut_slice" | "slice" | "clone" | "to_vec" | "split_at"
                ) =>
            {
                self.resolve_container_elem_taint(base)
            }
            _ => match place_root_and_field(expr) {
                Some((root, Some(field))) => self
                    .field_taint
                    .get(&(root, field))
                    .copied()
                    .unwrap_or_default(),
                Some((root, None)) => self
                    .field_taint
                    .get(&(root, "[]".to_owned()))
                    .copied()
                    .unwrap_or_default(),
                None => Taint::PUBLIC,
            },
        }
    }

    pub(super) fn restore_after_closure(
        &mut self,
        saved_locals: HashMap<LocalId, Taint>,
        saved_fields: HashMap<(LocalId, String), Taint>,
        saved_types: HashMap<LocalId, Ty>,
    ) {
        let mut merged_locals = saved_locals;
        for (loc, t) in std::mem::take(&mut self.locals) {
            if saved_types.contains_key(&loc) && t.any() {
                let entry = merged_locals.entry(loc).or_default();
                *entry = entry.join(t);
            }
        }
        let mut merged_fields = saved_fields;
        for ((loc, field), t) in std::mem::take(&mut self.field_taint) {
            if saved_types.contains_key(&loc) && t.any() {
                let entry = merged_fields.entry((loc, field)).or_default();
                *entry = entry.join(t);
            }
        }
        self.locals = merged_locals;
        self.field_taint = merged_fields;
        self.local_types = saved_types;
    }
    pub(super) fn expr_ty(&self, id: HirId) -> Option<&Ty> {
        self.expr_types.get(&id)
    }

    pub(super) fn ty_taint(&self, id: HirId) -> Taint {
        match self.expr_ty(id) {
            Some(Ty::TypeRef(_)) | None => Taint::PUBLIC,
            Some(ty) => seed_taint_for_ty(self.hir, ty),
        }
    }

    fn record_param_sink(&mut self, sink: &SinkInfo) {
        if self.active_param.is_some()
            && !self.param_sinks_hit.iter().any(|s| s.code == sink.code)
            && self.param_sinks_hit.len() < 4
        {
            self.param_sinks_hit.push(sink.clone());
        }
    }

    pub(super) fn emit(&mut self, sink: SinkInfo) {
        self.record_param_sink(&sink);
        let key = (sink.span.file.0, sink.span.start, sink.span.end, sink.code);
        if let Some(bag) = self.diagnostics.as_deref_mut() {
            if self.reported.insert(key) {
                bag.push(
                    Diagnostic::error(sink.message)
                        .with_code(sink.code)
                        .with_primary(sink.span, sink.label)
                        .with_help(sink.help),
                );
            }
        }
    }

    pub(super) fn emit_call_sink(&mut self, call_span: Span, arg_span: Span, callee: &str, inner: &SinkInfo) {
        self.record_param_sink(inner);
        let key = (arg_span.file.0, arg_span.start, arg_span.end, inner.code);
        if let Some(bag) = self.diagnostics.as_deref_mut() {
            if self.reported.insert(key) {
                bag.push(
                    Diagnostic::error(format!(
                        "secret value flows into `{callee}`, which performs a non-constant-time or prohibited operation ({})",
                        inner.message
                    ))
                    .with_code(inner.code)
                    .with_primary(arg_span, "secret argument passed to sensitive callee")
                    .with_secondary(inner.span, format!("sensitive operation inside `{callee}`"))
                    .with_secondary(call_span, format!("called from `{}`", self.enclosing_fn_name))
                    .with_help(inner.help),
                );
            }
        }
    }

    pub(super) fn eval_block_fixed(&mut self, block: &HirBlock) -> Taint {
        for _ in 0..8 {
            let before = self.locals.clone();
            let before_fields = self.field_taint.clone();
            let before_ret = self.ret_taint;
            // Suppress diagnostics during non-final convergence passes; emit only once stable.
            let saved_diags = self.diagnostics.take();
            let _ = self.eval_block(block);
            self.diagnostics = saved_diags;
            if self.locals == before && self.field_taint == before_fields && self.ret_taint == before_ret {
                break;
            }
        }
        self.eval_block(block)
    }

    fn eval_block(&mut self, block: &HirBlock) -> Taint {
        for stmt in &block.stmts {
            self.eval_stmt(stmt);
        }
        match &block.tail {
            Some(expr) => self.eval_expr(expr),
            None => Taint::PUBLIC,
        }
    }

    fn eval_stmt(&mut self, stmt: &HirStmt) {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                ty,
                init,
                else_branch,
                ..
            } => {
                if let HirExprKind::Closure { params, body, .. } = &init.kind {
                    let closure_info = ClosureInfo {
                        params: params.clone(),
                        body: body.clone(),
                        captured_locals: self.locals.clone(),
                    };
                    if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                        self.closures.insert(*local, closure_info);
                    }
                    let saved_locals = self.locals.clone();
                    let saved_fields = self.field_taint.clone();
                    let saved_types = self.local_types.clone();
                    self.branch_depth += 1;
                    for (_, p, pty) in params {
                        if let Some(ht) = pty {
                            let resolved = resolve_hir_type(self.hir, ht);
                            self.bind_pattern(p, seed_taint_for_ty(self.hir, &resolved));
                        }
                    }
                    let _ = self.eval_expr(body);
                    self.branch_depth -= 1;
                    self.restore_after_closure(saved_locals, saved_fields, saved_types);
                    return;
                }
                let mut init_taint = self.eval_expr(init);
                if let Some(ann) = ty {
                    let ann_ty = resolve_hir_type(self.hir, ann);
                    init_taint = init_taint.join(seed_taint_for_ty(self.hir, &ann_ty));
                    if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                        self.local_types.insert(*local, ann_ty);
                    }
                } else if let (HirPatternKind::Binding { local, .. }, Some(et)) =
                    (&pattern.kind, self.expr_ty(init.id))
                {
                    self.local_types.insert(*local, et.clone());
                }
                if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                    self.propagate_container_fields(*local, init);
                }
                self.bind_pattern(pattern, init_taint);
                if let Some(eb) = else_branch {
                    if init_taint.direct {
                        self.emit(SinkInfo {
                            code: "E0336",
                            message: "pattern match branch (`let ... else`) depends on a secret value".to_owned(),
                            label: "secret-dependent branch",
                            help: "do not branch on `Secret<T>` or values derived from `.expose_secret()`",
                            span: init.span,
                        });
                    }
                    self.branch_depth += 1;
                    let _ = self.eval_block(eb);
                    self.branch_depth -= 1;
                }
            }
            HirStmtKind::Assign { target, op, value } => {
                let val_taint = self.eval_expr(value);
                let tgt_taint = self.eval_expr(target);
                match op {
                    AssignOp::DivAssign | AssignOp::RemAssign => {
                        if tgt_taint.direct || val_taint.direct {
                            self.emit(SinkInfo {
                                code: "E0336",
                                message: "division or remainder on a secret value can leak timing".to_owned(),
                                label: "variable-time division/remainder on secret",
                                help: "use constant-time bitwise/wrapping arithmetic instead of `/` or `%`",
                                span: stmt.span,
                            });
                        }
                    }
                    AssignOp::ShlAssign | AssignOp::ShrAssign if val_taint.direct => {
                        self.emit(SinkInfo {
                            code: "E0336",
                            message: "shift amount depends on a secret value".to_owned(),
                            label: "secret-dependent shift amount",
                            help: "use only public shift counts on secret data",
                            span: value.span,
                        });
                    }
                    _ => {}
                }
                if let Some((root, opt_field)) = place_root_and_field(target) {
                    let combined = tgt_taint.join(val_taint);
                    if combined.any() {
                        if let Some(field_name) = opt_field {
                            let fentry = self.field_taint.entry((root, field_name)).or_default();
                            *fentry = fentry.join(combined);
                            // Keep aggregate local taint at CONTAINS so `st == other` and
                            // `Record.emit(st)` remain caught without tainting sibling public fields.
                            let entry = self.locals.entry(root).or_default();
                            *entry = entry.join(Taint::CONTAINS);
                        } else {
                            if matches!(op, AssignOp::Assign) {
                                self.propagate_container_fields(root, value);
                            }
                            let entry = self.locals.entry(root).or_default();
                            *entry = entry.join(combined);
                        }
                    }
                }
            }
            HirStmtKind::Expr { expr, .. } => {
                let _ = self.eval_expr(expr);
            }
            HirStmtKind::Defer { body } | HirStmtKind::ErrDefer { body } => {
                let _ = self.eval_expr(body);
            }
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }

    pub(super) fn bind_pattern(&mut self, pat: &HirPattern, taint: Taint) {
        match &pat.kind {
            HirPatternKind::Binding {
                local, subpattern, ..
            } => {
                self.local_types.entry(*local).or_insert(Ty::Error);
                if taint.any() {
                    let entry = self.locals.entry(*local).or_default();
                    *entry = entry.join(taint);
                }
                if let Some(sub) = subpattern {
                    self.bind_pattern(sub, taint);
                }
            }
            HirPatternKind::Tuple(ps) | HirPatternKind::Slice(ps) => {
                for p in ps {
                    self.bind_pattern(p, taint);
                }
            }
            HirPatternKind::TupleStruct { fields, .. } => {
                // Destructuring an Option<Key32> / Result<Key32, E> binds secret inner payloads
                // while allowing matching on the outer variant tag if taint is only `CONTAINS`.
                let inner_taint = if taint.direct {
                    Taint::DIRECT
                } else {
                    Taint::PUBLIC
                };
                for f in fields {
                    let ft = self
                        .expr_ty(f.id)
                        .map(|t| seed_taint_for_ty(self.hir, t))
                        .unwrap_or(Taint::PUBLIC);
                    self.bind_pattern(f, inner_taint.join(ft));
                }
            }
            HirPatternKind::Struct { res, fields, .. } => {
                let inner_taint = if taint.direct {
                    Taint::DIRECT
                } else {
                    Taint::PUBLIC
                };
                let struct_did = match res {
                    Resolution::Def(did) => Some(*did),
                    _ => None,
                };
                for f in fields {
                    let ft = struct_did
                        .and_then(|did| self.hir.structs.get(&did))
                        .and_then(|s| s.fields.iter().find(|sf| sf.name == f.name))
                        .map(|sf| seed_taint_for_ty(self.hir, &resolve_hir_type(self.hir, &sf.ty)))
                        .unwrap_or(Taint::PUBLIC);
                    let joined = inner_taint.join(ft);
                    if let Some(loc) = f.shorthand_local {
                        if joined.any() {
                            let entry = self.locals.entry(loc).or_default();
                            *entry = entry.join(joined);
                        }
                    }
                    if let Some(sub) = &f.pattern {
                        self.bind_pattern(sub, joined);
                    }
                }
            }
            HirPatternKind::EnumShorthand { payload, .. } => {
                let inner_taint = if taint.direct {
                    Taint::DIRECT
                } else {
                    Taint::PUBLIC
                };
                match payload {
                    HirEnumPatPayload::Unit => {}
                    HirEnumPatPayload::Tuple(ps) => {
                        for p in ps {
                            let ft = self
                                .expr_ty(p.id)
                                .map(|t| seed_taint_for_ty(self.hir, t))
                                .unwrap_or(Taint::PUBLIC);
                            self.bind_pattern(p, inner_taint.join(ft));
                        }
                    }
                    HirEnumPatPayload::Struct { fields, .. } => {
                        for f in fields {
                            if let Some(loc) = f.shorthand_local {
                                if inner_taint.any() {
                                    let entry = self.locals.entry(loc).or_default();
                                    *entry = entry.join(inner_taint);
                                }
                            }
                            if let Some(sub) = &f.pattern {
                                self.bind_pattern(sub, inner_taint);
                            }
                        }
                    }
                }
            }
            HirPatternKind::Or(ps) => {
                for p in ps {
                    self.bind_pattern(p, taint);
                }
            }
            HirPatternKind::Wildcard
            | HirPatternKind::Literal { .. }
            | HirPatternKind::Range { .. }
            | HirPatternKind::Path(..)
            | HirPatternKind::Error => {}
        }
    }

    pub(super) fn eval_expr(&mut self, expr: &HirExpr) -> Taint {
        let base_ty_taint = self.ty_taint(expr.id);
        let computed = match &expr.kind {
            HirExprKind::Literal(_) | HirExprKind::Error | HirExprKind::Continue { .. } => {
                Taint::PUBLIC
            }
            HirExprKind::Path { res, .. } => match res {
                Resolution::Local(loc) => self
                    .locals
                    .get(loc)
                    .copied()
                    .unwrap_or_default()
                    .join(base_ty_taint),
                _ => Taint::PUBLIC,
            },
            HirExprKind::EnumShorthand { args, .. } => {
                let mut t = Taint::PUBLIC;
                if let Some(list) = args {
                    for a in list {
                        t = t.join(self.eval_expr(&a.value));
                    }
                }
                t
            }
            HirExprKind::Tuple(elems) | HirExprKind::Array(elems) => {
                let mut t = Taint::PUBLIC;
                for e in elems {
                    t = t.join(self.eval_expr(e));
                }
                t
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                let vt = self.eval_expr(value);
                let ct = self.eval_expr(count);
                if ct.direct {
                    self.emit(SinkInfo {
                        code: "E0336",
                        message: "array repeat length depends on a secret value".to_owned(),
                        label: "secret-dependent array length",
                        help: "array dimensions must be public compile-time constants",
                        span: count.span,
                    });
                }
                vt
            }
            HirExprKind::MapLit(pairs) => {
                let mut t = Taint::PUBLIC;
                for (k, v) in pairs {
                    let kt = self.eval_expr(k);
                    let vt = self.eval_expr(v);
                    if kt.any() {
                        self.emit(SinkInfo {
                            code: "E0337",
                            message: "cannot use a secret value as a map key".to_owned(),
                            label: "secret key leaks through hashing/probing",
                            help: "do not store or look up secrets as `Map` keys",
                            span: k.span,
                        });
                    }
                    t = t.join(kt).join(vt);
                }
                t
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                let mut t = Taint::PUBLIC;
                for (_, fe, _) in fields {
                    let ft = self.eval_expr(fe);
                    // A field whose own type is `Secret<T>` wraps the secret safely inside the struct
                    // (aggregate `CONTAINS`), while reading that field or calling `.expose_secret()`
                    // restores `DIRECT`. Mixing an exposed secret into a non-Secret field stays `DIRECT`.
                    if matches!(self.expr_ty(fe.id), Some(Ty::Secret(_))) {
                        t = t.join(Taint::CONTAINS);
                    } else {
                        t = t.join(ft);
                    }
                }
                if let Some(r) = rest {
                    t = t.join(self.eval_expr(r));
                }
                if base_ty_taint.contains && !t.direct {
                    Taint::CONTAINS
                } else {
                    t
                }
            }
            HirExprKind::Unary { expr: inner, .. } => self.eval_expr(inner),
            HirExprKind::Binary { op, lhs, rhs } => {
                let lt = self.eval_expr(lhs);
                let rt = self.eval_expr(rhs);
                match op {
                    BinaryOp::Eq
                    | BinaryOp::Ne
                    | BinaryOp::Lt
                    | BinaryOp::Le
                    | BinaryOp::Gt
                    | BinaryOp::Ge => {
                        if lt.any() || rt.any() {
                            self.emit(SinkInfo {
                                code: "E0335",
                                message: format!(
                                    "cannot compare secret value with `{}` (comparisons can exit early and leak timing)",
                                    binary_op_str(*op)
                                ),
                                label: "non-constant-time comparison on secret",
                                help: "use constant-time equality (`ct_eq_16`, `ct_eq_32`, or `ct_eq_bytes` from `std/crypto`)",
                                span: expr.span,
                            });
                            Taint::DIRECT
                        } else {
                            Taint::PUBLIC
                        }
                    }
                    BinaryOp::And | BinaryOp::Or => {
                        if lt.direct || rt.direct {
                            self.emit(SinkInfo {
                                code: "E0336",
                                message: format!(
                                    "short-circuit operator `{}` depends on a secret value",
                                    binary_op_str(*op)
                                ),
                                label: "secret-dependent short-circuit branch",
                                help: "use bitwise `&` / `|` on masks instead of short-circuit `&&` / `||`",
                                span: expr.span,
                            });
                        }
                        lt.join(rt)
                    }
                    BinaryOp::Div | BinaryOp::Rem => {
                        if lt.direct || rt.direct {
                            self.emit(SinkInfo {
                                code: "E0336",
                                message: format!(
                                    "variable-time operator `{}` used on a secret value",
                                    binary_op_str(*op)
                                ),
                                label: "hardware division/remainder leaks operand timing",
                                help: "replace `/` or `%` on secrets with constant-time arithmetic or masks",
                                span: expr.span,
                            });
                        }
                        lt.join(rt)
                    }
                    BinaryOp::Shl | BinaryOp::Shr => {
                        if rt.direct {
                            self.emit(SinkInfo {
                                code: "E0336",
                                message: "shift amount depends on a secret value".to_owned(),
                                label: "secret-dependent shift count",
                                help: "shift secret data only by public compile-time/non-secret counts",
                                span: rhs.span,
                            });
                        }
                        lt.join(rt)
                    }
                    _ => lt.join(rt),
                }
            }
            HirExprKind::Range { start, end, .. } => {
                let mut t = Taint::PUBLIC;
                if let Some(s) = start {
                    t = t.join(self.eval_expr(s));
                }
                if let Some(e) = end {
                    t = t.join(self.eval_expr(e));
                }
                t
            }
            HirExprKind::Try(inner) => {
                let t = self.eval_expr(inner);
                if t.direct {
                    self.emit(SinkInfo {
                        code: "E0336",
                        message: "early return via `?` depends on a secret value".to_owned(),
                        label: "secret-dependent early exit",
                        help: "do not propagate secret errors/options with `?` inside constant-time code",
                        span: expr.span,
                    });
                }
                t
            }
            HirExprKind::Field { base, field, .. } => {
                let bt = self.eval_expr(base);
                if matches!(self.expr_ty(expr.id), Some(Ty::Secret(_))) {
                    Taint::DIRECT
                } else if let Some(root) = place_root_local(base) {
                    let ft = self
                        .field_taint
                        .get(&(root, field.clone()))
                        .copied()
                        .unwrap_or_default();
                    let whole = self.locals.get(&root).copied().unwrap_or_default();
                    if ft.any() {
                        ft.join(base_ty_taint)
                    } else if whole.direct {
                        Taint::DIRECT
                    } else {
                        base_ty_taint
                    }
                } else if bt.direct {
                    Taint::DIRECT
                } else {
                    base_ty_taint
                }
            }
            HirExprKind::FieldProject { base, .. } => {
                let bt = self.eval_expr(base);
                if matches!(self.expr_ty(expr.id), Some(Ty::Secret(_))) || bt.direct {
                    Taint::DIRECT
                } else {
                    base_ty_taint
                }
            }
            HirExprKind::TypeApply { expr: inner, .. } => self.eval_expr(inner),
            HirExprKind::Index { base, index } => {
                let bt = self.eval_expr(base);
                let it = self.eval_expr(index);
                if it.any() {
                    self.emit(SinkInfo {
                        code: "E0337",
                        message: "cannot index or slice with a secret value (memory access patterns leak secrets through caches)".to_owned(),
                        label: "secret-dependent index or slice bound",
                        help: "scan the full table with branchless `ct_select` instead of indexing by a secret",
                        span: index.span,
                    });
                }
                let elem_taint = self.resolve_container_elem_taint(base);
                match &index.kind {
                    HirExprKind::Range { .. } => {
                        if elem_taint.any() {
                            Taint::CONTAINS
                        } else {
                            bt
                        }
                    }
                    _ => bt.join(elem_taint),
                }
            }
            HirExprKind::Block(b) => self.eval_block(b),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let ct = self.eval_expr(cond);
                if ct.direct {
                    self.emit(SinkInfo {
                        code: "E0336",
                        message: "branch condition depends on a secret value; secret code must take the same time on every path".to_owned(),
                        label: "secret-dependent branch",
                        help: "use branchless masked selection (`ct_select_u8`/`u32`/`u64` from `std/crypto`)",
                        span: cond.span,
                    });
                }
                self.branch_depth += 1;
                let tt = self.eval_block(then_branch);
                let et = else_branch
                    .as_ref()
                    .map(|e| self.eval_expr(e))
                    .unwrap_or(Taint::PUBLIC);
                self.branch_depth -= 1;
                tt.join(et)
            }
            HirExprKind::Match { scrutinee, arms } => {
                let st = self.eval_expr(scrutinee);
                if st.direct {
                    self.emit(SinkInfo {
                        code: "E0336",
                        message: "`match` scrutinee depends on a secret value; secret code must take the same time on every path".to_owned(),
                        label: "secret-dependent match",
                        help: "do not match on `Secret<T>` or values derived from `.expose_secret()`",
                        span: scrutinee.span,
                    });
                }
                let mut out = Taint::PUBLIC;
                self.branch_depth += 1;
                for arm in arms {
                    out = out.join(self.eval_match_arm(arm, st));
                }
                self.branch_depth -= 1;
                out
            }
            HirExprKind::For {
                binders,
                iter,
                body,
                ..
            } => {
                let it = self.eval_expr(iter);
                let is_fixed_array = matches!(self.expr_ty(iter.id), Some(Ty::Array(_, _)));
                if !is_fixed_array && it.direct {
                    self.emit(SinkInfo {
                        code: "E0336",
                        message: "loop bound or iterator depends on a secret value".to_owned(),
                        label: "secret-dependent loop trip count",
                        help: "loop only over public bounds or fixed-size arrays",
                        span: iter.span,
                    });
                }
                let binder_taint = if it.any() { Taint::DIRECT } else { Taint::PUBLIC };
                for (_, p) in binders {
                    self.bind_pattern(p, binder_taint);
                }
                self.branch_depth += 1;
                let bt = self.eval_block(body);
                self.branch_depth -= 1;
                bt
            }
            HirExprKind::While { cond, body, .. } => {
                let ct = self.eval_expr(cond);
                if ct.direct {
                    self.emit(SinkInfo {
                        code: "E0336",
                        message: "`while` loop condition depends on a secret value".to_owned(),
                        label: "secret-dependent loop",
                        help: "use a public fixed iteration count with branchless masking",
                        span: cond.span,
                    });
                }
                self.branch_depth += 1;
                let bt = self.eval_block(body);
                self.branch_depth -= 1;
                bt
            }
            HirExprKind::Loop { body, .. } => {
                self.branch_depth += 1;
                let bt = self.eval_block(body);
                self.branch_depth -= 1;
                bt
            }
            HirExprKind::Break { value, .. } => value
                .as_ref()
                .map(|v| self.eval_expr(v))
                .unwrap_or(Taint::PUBLIC),
            HirExprKind::Yield(v) => self.eval_expr(v),
            HirExprKind::Return(value) => {
                let t = value
                    .as_ref()
                    .map(|v| self.eval_expr(v))
                    .unwrap_or(Taint::PUBLIC);
                self.ret_taint = self.ret_taint.join(t);
                Taint::PUBLIC
            }
            HirExprKind::Assert { cond, message } => {
                let ct = self.eval_expr(cond);
                if ct.direct {
                    self.emit(SinkInfo {
                        code: "E0336",
                        message: "`assert` condition depends on a secret value".to_owned(),
                        label: "secret-dependent trap/assert",
                        help: "avoid asserting directly on secrets; return a constant-time status instead",
                        span: cond.span,
                    });
                }
                if let Some(msg) = message {
                    let _ = self.eval_expr(msg);
                }
                Taint::PUBLIC
            }
            HirExprKind::Closure { params, body, .. } => {
                let saved_locals = self.locals.clone();
                let saved_fields = self.field_taint.clone();
                let saved_types = self.local_types.clone();
                self.branch_depth += 1;
                for (_, p, pty) in params {
                    if let Some(ht) = pty {
                        let resolved = resolve_hir_type(self.hir, ht);
                        self.bind_pattern(p, seed_taint_for_ty(self.hir, &resolved));
                    }
                }
                let t = self.eval_expr(body);
                self.branch_depth -= 1;
                self.restore_after_closure(saved_locals, saved_fields, saved_types);
                t
            }
            HirExprKind::Provide { providers, body } => {
                for p in providers {
                    let _ = self.eval_expr(p);
                }
                self.eval_block(body)
            }
            HirExprKind::FormatString { parts } => {
                let mut t = Taint::PUBLIC;
                for part in parts {
                    if let HirFormatPart::Expr { expr: inner, .. } = part {
                        t = t.join(self.eval_expr(inner));
                    }
                }
                t
            }
            HirExprKind::ComptimeFor { body, .. } => self.eval_block(body),
            HirExprKind::When { then_branch, else_branch, .. } => {
                let a = self.eval_block(then_branch);
                match else_branch {
                    Some(other) => {
                        let b = self.eval_expr(other);
                        a.join(b)
                    }
                    None => a,
                }
            }
            HirExprKind::Call { callee, args, .. } => self.eval_call(expr.span, callee, args),
            HirExprKind::MethodCall {
                base, method, args, ..
            } => self.eval_method_call(expr.span, base, method, args),
        };
        computed.join(base_ty_taint)
    }

    fn eval_match_arm(&mut self, arm: &HirMatchArm, scrut_taint: Taint) -> Taint {
        let saved = self.locals.clone();
        self.bind_pattern(&arm.pattern, scrut_taint);
        if let Some(guard) = &arm.guard {
            let gt = self.eval_expr(guard);
            if gt.direct {
                self.emit(SinkInfo {
                    code: "E0336",
                    message: "match guard depends on a secret value".to_owned(),
                    label: "secret-dependent match guard",
                    help: "remove secret-dependent conditions from match guards",
                    span: guard.span,
                });
            }
        }
        let bt = self.eval_expr(&arm.body);
        self.locals = saved;
        bt
    }

}
