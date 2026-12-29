//! T12 colorless concurrency checks: `AtomicU64`, `AtomicBool`, `Chan<T>`, `Lock<T>`,
//! structured `tasks { spawn { ... } }` scopes (data-race, `Send`/`Sync`, `MutPtr`, `@linear`),
//! and pure deterministic `par for` chunk-tree reductions.

use std::collections::HashSet;

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{HirBlock, HirCallArg, HirExpr, HirExprKind, HirModule, HirStmtKind, LocalId};
use slime_syntax::ast::{Literal, ParamMode, UnaryOp};

use crate::checker::{collect_expr_free_locals, collect_expr_mut_free_locals, collect_pat_locals, resolve_hir_type, Checker, PlacePath};
use crate::ty::{subst_ty, ClosureKind, InferKind, IntTy, Ty};

/// A spawn borrows its environment until the matching tasks scope joins.
/// Keep the sources from capture time, even if the parent later rebinds.
pub(super) struct TaskCapture {
    local: LocalId,
    sources: Vec<PlacePath>,
    span: Span,
    reported: bool,
}

/// A scoped task can borrow shared storage. Channel and lock payloads
/// may survive the join, including values nested inside aggregates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Boundary {
    Scoped,
    Transfer,
}

pub(super) fn transfer_error(
    hir: &HirModule,
    ty: &Ty,
    boundary: Boundary,
    visited: &mut HashSet<(slime_hir::DefId, Boundary)>,
    require: &mut dyn FnMut(u32, Boundary),
) -> Option<&'static str> {
    match ty {
        Ty::TypeParam(index, _) => {
            require(*index, boundary);
            None
        }
        Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::DynTrait(_) if boundary == Boundary::Transfer => {
            Some("borrowed view cannot cross a channel/lock boundary")
        }
        Ty::Chan(payload) | Ty::Lock(payload) => transfer_error(hir, payload, Boundary::Transfer, visited, require),
        Ty::RecvState(t) | Ty::SendOwnedResult(t) | Ty::RecvWaitResult(t) | Ty::SendWaitResult(t) => {
            transfer_error(hir, t, boundary, visited, require)
        }
        Ty::WaitEvent(_) => Some("`@linear` handle"),
        Ty::BuiltinHandle(hk) if !hk.is_send() => {
            Some("handle is not Send across threads or channels")
        }
        Ty::BuiltinHandle(_) if boundary == Boundary::Transfer => Some("`@linear` handle"),
        Ty::BuiltinHandle(_) => None,
        Ty::MutPtr(_) => Some("raw mutable pointer `MutPtr<T>`"),
        Ty::Ptr(_) => Some("raw pointer `Ptr<T>`"),
        Ty::MutView(_) => Some("exclusive mutable view `mut ...`"),
        Ty::Closure { kind: ClosureKind::FnMut, .. } => Some("mutable closure `FnMut`"),
        Ty::Closure { kind: ClosureKind::FnOnce, .. } => Some("consuming closure `FnOnce`"),
        Ty::BoxDyn(_) => Some("non-Send trait object `Box<dyn ...>`"),
        Ty::MapEntry(..) => Some("mutable map entry handle"),
        Ty::ColumnsView { .. } => Some("column projection view"),
        Ty::Fn { .. } => Some("unboxed closure"),
        Ty::Option(t) | Ty::Array(t, _) | Ty::Slice(t) | Ty::VecList(t) | Ty::Table(t)
        | Ty::Columns(t) | Ty::Set(t) | Ty::View(t) | Ty::Owned(t) | Ty::Shared(t) | Ty::Box(t) | Ty::Secret(t) => {
            transfer_error(hir, t, boundary, visited, require)
        }
        Ty::Result(a, b) | Ty::Map(a, b) => {
            transfer_error(hir, a, boundary, visited, require).or_else(|| transfer_error(hir, b, boundary, visited, require))
        }
        Ty::Tuple(ts) => ts.iter().find_map(|t| transfer_error(hir, t, boundary, visited, require)),
        Ty::Named(did, args) => {
            if hir.def(*did).is_some_and(|d| d.attrs.is_linear) {
                return Some("`@linear` handle");
            }
            if boundary == Boundary::Transfer && hir.structs.get(did).is_some_and(|s| s.is_view) {
                return Some("view struct cannot cross a channel/lock boundary");
            }
            if !visited.insert((*did, boundary)) {
                return None;
            }
            let found = hir.structs.get(did).and_then(|s| {
                s.fields.iter().find_map(|f| {
                    transfer_error(hir, &subst_ty(&resolve_hir_type(hir, &f.ty), args), boundary, visited, require)
                })
            }).or_else(|| {
                hir.enums.get(did).and_then(|e| {
                    e.variants.iter().find_map(|v| match &v.kind {
                        slime_hir::HirVariantKind::Unit => None,
                        slime_hir::HirVariantKind::Tuple(ts) => ts
                            .iter()
                            .find_map(|t| transfer_error(hir, &subst_ty(&resolve_hir_type(hir, t), args), boundary, visited, require)),
                        slime_hir::HirVariantKind::Struct(fs) => fs
                            .iter()
                            .find_map(|f| transfer_error(hir, &subst_ty(&resolve_hir_type(hir, &f.ty), args), boundary, visited, require)),
                    })
                })
            });
            visited.remove(&(*did, boundary));
            found.or_else(|| args.iter().find_map(|a| transfer_error(hir, a, boundary, visited, require)))
        }
        _ => None,
    }
}

impl Checker<'_> {
    /// Checks static constructors on `AtomicU64`, `AtomicBool`, `Chan`, and `Lock`.
    pub(super) fn check_t12_static_method(
        &mut self,
        inner: &Ty,
        method: &str,
        args: &[HirCallArg],
        expected: Option<&Ty>,
        call_span: Span,
    ) -> Option<Ty> {
        match (inner, method) {
            (Ty::AtomicU64, "new") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::U64)));
                if !self.tctx.unify_coerce(&got, &Ty::Int(IntTy::U64)) {
                    self.type_mismatch(args[0].span, &Ty::Int(IntTy::U64), &got);
                }
                Some(Ty::AtomicU64)
            }
            (Ty::AtomicBool, "new") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(&Ty::Bool));
                if !self.tctx.unify_coerce(&got, &Ty::Bool) {
                    self.type_mismatch(args[0].span, &Ty::Bool, &got);
                }
                Some(Ty::AtomicBool)
            }
            (Ty::Chan(elem), "bounded") if args.len() == 1 => {
                let _ = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::Usize)));
                let el = if self.tctx.resolve(elem) == Ty::Error {
                    match expected.map(|e| self.tctx.resolve(e)) {
                        Some(Ty::Chan(ee)) => *ee,
                        _ => self.tctx.fresh(InferKind::General),
                    }
                } else {
                    (**elem).clone()
                };
                let resolved_el = self.tctx.zonk(&el, true);
                if let Some(why) = self.check_boundary(&resolved_el, Boundary::Transfer, call_span) {
                    self.diagnostics.push(
                        Diagnostic::error(format!("`Chan<T>` element is not Send ({why})"))
                            .with_code("E0425")
                            .with_primary(call_span, "channel payload must be safe to transfer across threads"),
                    );
                }
                Some(Ty::Chan(Box::new(resolved_el)))
            }
            (Ty::Chan(elem), "rendezvous") if args.is_empty() => {
                let el = if self.tctx.resolve(elem) == Ty::Error {
                    match expected.map(|e| self.tctx.resolve(e)) {
                        Some(Ty::Chan(ee)) => *ee,
                        _ => self.tctx.fresh(InferKind::General),
                    }
                } else {
                    (**elem).clone()
                };
                let resolved_el = self.tctx.zonk(&el, true);
                if let Some(why) = self.check_boundary(&resolved_el, Boundary::Transfer, call_span) {
                    self.diagnostics.push(
                        Diagnostic::error(format!("`Chan<T>` element is not Send ({why})"))
                            .with_code("E0425")
                            .with_primary(call_span, "channel payload must be safe to transfer across threads"),
                    );
                }
                Some(Ty::Chan(Box::new(resolved_el)))
            }
            (Ty::Lock(_), "new") if args.len() == 1 => {
                let val_ty = self.check_expr(&args[0].value, None);
                let resolved_v = self.tctx.zonk(&val_ty, true);
                if let Some(why) = self.check_boundary(&resolved_v, Boundary::Transfer, call_span) {
                    self.diagnostics.push(
                        Diagnostic::error(format!("`Lock<T>` payload is not Send ({why})"))
                            .with_code("E0425")
                            .with_primary(args[0].span, "lock payload must be safe to share across threads"),
                    );
                }
                self.mark_moved_if_non_copy(&args[0].value, &resolved_v);
                Some(Ty::Lock(Box::new(resolved_v)))
            }
            _ => None,
        }
    }

    /// Checks instance methods on `AtomicU64`, `AtomicBool`, `Chan<T>`, and `Lock<T>`.
    pub(super) fn check_t12_instance_method(
        &mut self,
        recv: &Ty,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Option<Ty> {
        // Parameters may have been constructed outside this function.
        if let (
            Ty::Chan(payload),
            "send" | "recv" | "try_recv" | "recv_state" | "try_send_owned" | "recv_wait" | "send_wait",
        )
        | (Ty::Lock(payload), "with") = (recv, method)
        {
            if let Some(why) = self.check_boundary(&self.tctx.zonk(payload, true), Boundary::Transfer, call_span) {
                self.diagnostics.push(
                    Diagnostic::error(format!("payload is not Send ({why})"))
                        .with_code("E0425")
                        .with_primary(call_span, "payload can outlive the borrowed storage"),
                );
            }
        }
        match (recv, method) {
            (Ty::AtomicU64, "load") if args.is_empty() => Some(Ty::Int(IntTy::U64)),
            (Ty::AtomicU64, "store") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::U64)));
                if !self.tctx.unify_coerce(&got, &Ty::Int(IntTy::U64)) {
                    self.type_mismatch(args[0].span, &Ty::Int(IntTy::U64), &got);
                }
                Some(Ty::Unit)
            }
            (Ty::AtomicU64, "fetch_add") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::U64)));
                if !self.tctx.unify_coerce(&got, &Ty::Int(IntTy::U64)) {
                    self.type_mismatch(args[0].span, &Ty::Int(IntTy::U64), &got);
                }
                Some(Ty::Int(IntTy::U64))
            }
            (Ty::AtomicU64, "compare_exchange") if args.len() == 2 => {
                for a in args {
                    let got = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U64)));
                    if !self.tctx.unify_coerce(&got, &Ty::Int(IntTy::U64)) {
                        self.type_mismatch(a.span, &Ty::Int(IntTy::U64), &got);
                    }
                }
                Some(Ty::Int(IntTy::U64))
            }
            (Ty::AtomicBool, "load") if args.is_empty() => Some(Ty::Bool),
            (Ty::AtomicBool, "store") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(&Ty::Bool));
                if !self.tctx.unify_coerce(&got, &Ty::Bool) {
                    self.type_mismatch(args[0].span, &Ty::Bool, &got);
                }
                Some(Ty::Unit)
            }
            (Ty::AtomicBool, "swap") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(&Ty::Bool));
                if !self.tctx.unify_coerce(&got, &Ty::Bool) {
                    self.type_mismatch(args[0].span, &Ty::Bool, &got);
                }
                Some(Ty::Bool)
            }
            (Ty::Chan(elem), "send") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(elem));
                if !self.tctx.unify_coerce(&got, elem) {
                    self.type_mismatch(args[0].span, elem, &got);
                }
                self.mark_moved_if_non_copy(&args[0].value, elem);
                Some(Ty::Bool)
            }
            (Ty::Chan(elem), "recv") if args.is_empty() => {
                Some(Ty::Option(elem.clone()))
            }
            (Ty::Chan(elem), "try_recv") if args.is_empty() => {
                let _ = elem;
                Some(Ty::Int(IntTy::I32))
            }
            (Ty::Chan(elem), "recv_state") if args.is_empty() => {
                Some(Ty::RecvState(elem.clone()))
            }
            (Ty::Chan(elem), "try_send_owned") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(elem));
                if !self.tctx.unify_coerce(&got, elem) {
                    self.type_mismatch(args[0].span, elem, &got);
                }
                self.mark_moved_if_non_copy(&args[0].value, elem);
                Some(Ty::SendOwnedResult(elem.clone()))
            }
            (Ty::Chan(elem), "recv_wait") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::U64)));
                if !self.tctx.unify_coerce(&got, &Ty::Int(IntTy::U64)) {
                    self.type_mismatch(args[0].span, &Ty::Int(IntTy::U64), &got);
                }
                Some(Ty::RecvWaitResult(elem.clone()))
            }
            (Ty::Chan(elem), "send_wait") if args.len() == 2 => {
                let got = self.check_expr(&args[0].value, Some(elem));
                if !self.tctx.unify_coerce(&got, elem) {
                    self.type_mismatch(args[0].span, elem, &got);
                }
                self.mark_moved_if_non_copy(&args[0].value, elem);
                let dl = self.check_expr(&args[1].value, Some(&Ty::Int(IntTy::U64)));
                if !self.tctx.unify_coerce(&dl, &Ty::Int(IntTy::U64)) {
                    self.type_mismatch(args[1].span, &Ty::Int(IntTy::U64), &dl);
                }
                Some(Ty::SendWaitResult(elem.clone()))
            }
            (Ty::Chan(_), "close") if args.is_empty() => Some(Ty::Unit),
            (Ty::Lock(elem), "with") if args.len() == 1 => {
                let cb_ty = Ty::Fn {
                    params: vec![(ParamMode::Mut, (**elem).clone())],
                    ret: Box::new(Ty::Int(IntTy::I64)),
                    needs: Vec::new(),
                };
                if !matches!(args[0].value.kind, HirExprKind::Closure { .. }) {
                    self.diagnostics.push(
                        Diagnostic::error("`Lock.with` expects an inline closure `|mut x| ...`")
                            .with_code("E0422")
                            .with_primary(call_span, "write the lock body inline"),
                    );
                }
                let got = self.check_expr(&args[0].value, Some(&cb_ty));
                if !self.tctx.unify(&got, &cb_ty) {
                    self.type_mismatch(args[0].span, &cb_ty, &got);
                }
                Some(Ty::Int(IntTy::I64))
            }
            _ => None,
        }
    }

    pub(super) fn check_tasks_call(&mut self, args: &[HirCallArg]) -> Ty {
        let Some((body, limits)) = args.split_first() else {
            return Ty::Unit;
        };
        for limit in limits {
            let label = limit.label.as_deref().unwrap_or("max");
            let ty = self.check_expr(&limit.value, None);
            let ty = self.tctx.zonk(&ty, true);
            if !matches!(ty, Ty::Int(_) | Ty::Error) {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`tasks({label}: ...)` limit must be an integer, found `{}`",
                        ty.display(self.hir)
                    ))
                    .with_code("E0424")
                    .with_primary(limit.span, "expected positive integer limit"),
                );
            } else if matches!(
                &limit.value.kind,
                HirExprKind::Literal(Literal::Int { text, .. })
                    if text.bytes().all(|b| b == b'0' || b == b'_')
            ) || matches!(&limit.value.kind, HirExprKind::Unary { op: UnaryOp::Neg, .. }) {
                self.diagnostics.push(
                    Diagnostic::error(format!("`tasks({label}: ...)` limit must be at least 1"))
                        .with_code("E0424")
                        .with_primary(limit.span, "concurrency limit must be >= 1"),
                );
            }
        }
        match &body.value.kind {
            HirExprKind::Block(block) => self.check_tasks_scope(block, !limits.is_empty()),
            _ => Ty::Unit,
        }
    }

    pub(super) fn check_tasks_scope(&mut self, block: &HirBlock, bounded: bool) -> Ty {
        let prev_in_tasks = self.in_tasks_scope;
        let prev_bounded = self.in_bounded_tasks_scope;
        let saved_scope = self.in_scope_locals.len();
        let saved_captures = self.task_captures.len();
        self.in_bounded_tasks_scope = bounded;
        for stmt in &block.stmts {
            let expr = match &stmt.kind {
                HirStmtKind::Expr { expr, .. } | HirStmtKind::Let { init: expr, .. } => Some(expr),
                _ => None,
            };
            if bounded
                && expr.is_some_and(|e| matches!(e.kind, HirExprKind::For { .. } | HirExprKind::While { .. }))
            {
                self.check_tasks_for_stmt(stmt);
                continue;
            }
            self.in_tasks_scope = expr.and_then(unwrap_spawn).is_some();
            self.check_stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            if bounded && matches!(tail.kind, HirExprKind::For { .. } | HirExprKind::While { .. }) {
                self.check_tasks_for_expr(tail);
            } else {
                self.in_tasks_scope = unwrap_spawn(tail).is_some();
                let _ = self.check_expr(tail, None);
            }
        }
        self.task_captures.truncate(saved_captures);
        self.in_scope_locals.truncate(saved_scope);
        self.in_tasks_scope = prev_in_tasks;
        self.in_bounded_tasks_scope = prev_bounded;
        Ty::Unit
    }

    fn check_tasks_for_stmt(&mut self, stmt: &slime_hir::HirStmt) {
        if let HirStmtKind::Expr { expr, .. } = &stmt.kind {
            self.check_tasks_for_expr(expr);
        } else {
            self.in_tasks_scope = false;
            self.check_stmt(stmt);
        }
    }

    fn check_tasks_for_expr(&mut self, loop_expr: &HirExpr) {
        // Reuse normal loop checking by allowing `spawn` inside a bounded
        // `tasks(max: N)` loop body (including `if`/`match` branches inside
        // the loop, but never nested inside another `spawn`, closure, or `tasks`).
        let prev = self.in_tasks_scope;
        self.in_tasks_scope = false;
        let body = match &loop_expr.kind {
            HirExprKind::For { body, .. } | HirExprKind::While { body, .. } => body,
            _ => {
                let _ = self.check_expr(loop_expr, None);
                self.in_tasks_scope = prev;
                return;
            }
        };
        let mut allowed = std::collections::HashSet::new();
        collect_loop_spawns_block(body, &mut allowed);
        let saved = self.tasks_allowed_spawns.clone();
        self.tasks_allowed_spawns.extend(allowed);
        let _ = self.check_expr(loop_expr, None);
        self.tasks_allowed_spawns = saved;
        self.in_tasks_scope = prev;
    }

    pub(super) fn capture_task_inputs(&mut self, body: &HirExpr) -> Vec<TaskCapture> {
        let mut free = Vec::new();
        let mut deferred = Vec::new();
        collect_expr_free_locals(body, &HashSet::new(), &mut free);
        let mut seen = HashSet::new();
        for (lid, cap_sp) in &free {
            if !seen.insert(*lid) {
                continue;
            }
            let lty = self.local_types.get(lid).map(|t| self.tctx.zonk(t, true));
            let lname = self.hir.local(*lid).map_or("?", |l| l.name.as_str());
            let mut is_send_handle = false;
            if let Some(ref ty) = lty {
                if matches!(ty, Ty::MutPtr(_)) {
                    self.diagnostics.push(
                        Diagnostic::error(format!("spawned task cannot capture `MutPtr` `{lname}`"))
                            .with_code("E0420")
                            .with_primary(*cap_sp, "raw mutable pointers are forbidden inside `tasks`"),
                    );
                    continue;
                }
                if self.hir.def_is_linear(ty) && !self.cur_fn_has_on_cancel {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`@linear` handle `{lname}` captured by `spawn` requires `@on_cancel` cleanup"
                        ))
                        .with_code("E0423")
                        .with_primary(*cap_sp, "mark a cleanup handler `@on_cancel` or consume before `tasks`"),
                    );
                    continue;
                }
                if let Some(why) = self.check_boundary(ty, Boundary::Scoped, *cap_sp) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "spawned task cannot capture `{lname}` ({why})"
                        ))
                        .with_code("E0422")
                        .with_primary(*cap_sp, "not safe to share across threads"),
                    );
                    continue;
                }
                is_send_handle = matches!(ty, Ty::BuiltinHandle(hk) if hk.is_send());
            }
            let sources = self.borrowed_views.get(lid)
                .map(|info| info.sources.clone()).unwrap_or_default();
            let cap = TaskCapture {
                local: *lid,
                sources,
                span: *cap_sp,
                reported: false,
            };
            if is_send_handle {
                deferred.push(cap);
            } else {
                self.task_captures.push(cap);
            }
        }
        deferred
    }

    pub(super) fn check_task_write(&mut self, place: &PlacePath, span: Span) {
        if self.task_captures.is_empty() {
            return;
        }
        // A write through an exclusive alias also affects its backing
        // storage. Replacing a shared header leaves that storage untouched.
        let backing = self.borrowed_views.get(&place.root)
            .filter(|_| !self.is_shared_binding(place.root));
        for capture in &mut self.task_captures {
            let conflicts = |write: &PlacePath| {
                capture.local == write.root
                    || capture.sources.iter().any(|source| source.overlaps(write))
            };
            if capture.reported || !(conflicts(place)
                || backing.is_some_and(|info| info.sources.iter().any(conflicts)))
            {
                continue;
            }
            capture.reported = true;
            let name = self.hir.local(capture.local).map_or("?", |local| local.name.as_str());
            self.diagnostics.push(
                Diagnostic::error(format!("cannot modify `{}` while a task captures `{name}`", place.display(self.hir)))
                    .with_code("E0421")
                    .with_primary(span, "this access requires exclusive storage")
                    .with_secondary(capture.span, "borrowed by this task until the scope joins")
                    .with_help("move the write after the tasks scope or use a synchronized value"),
            );
        }
    }

    /// Checks a contextual `par for x in iter { body }` deterministic binary-tree reduction.
    pub(super) fn check_par_for(&mut self, for_expr: &HirExpr, call_span: Span) -> Ty {
        let HirExprKind::For { binders, iter, body, .. } = &for_expr.kind else {
            self.diagnostics.push(
                Diagnostic::error("`par` must be followed by a `for` loop")
                    .with_code("E0424")
                    .with_primary(call_span, "expected `par for x in slice { ... }`"),
            );
            return Ty::Error;
        };
        let elem_ty = if matches!(&iter.kind, HirExprKind::Range { start: Some(_), end: Some(_), .. }) {
            let HirExprKind::Range { start: Some(s), end: Some(e), .. } = &iter.kind else {
                unreachable!()
            };
            let sr = self.check_expr(s, None);
            let er = self.check_expr(e, None);
            let st = self.tctx.zonk(&sr, true);
            let et = self.tctx.zonk(&er, true);
            if matches!(st, Ty::Int(_)) { st } else { et }
        } else {
            let raw_iter_ty = self.check_expr(iter, None);
            let iter_ty = self.tctx.zonk(&raw_iter_ty, true);
            match iter_ty {
                Ty::Array(e, _) | Ty::Slice(e) | Ty::VecList(e) => *e,
                Ty::ColumnsView { elem, .. } => *elem,
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`par for` requires a range, slice, array, Vec, or columns view, found `{}`",
                            iter_ty.display(self.hir)
                        ))
                        .with_code("E0301")
                        .with_primary(iter.span, "expected parallelizable sequence"),
                    );
                    Ty::Error
                }
            }
        };
        let mut bound = HashSet::new();
        for (i, (_, pat)) in binders.iter().enumerate() {
            let pty = if binders.len() == 2 && i == 0 {
                Ty::Int(IntTy::Usize)
            } else {
                elem_ty.clone()
            };
            self.bind_pattern(pat, &pty);
            collect_pat_locals(pat, &mut bound);
        }
        let body_expr = HirExpr {
            id: for_expr.id,
            kind: HirExprKind::Block(body.clone()),
            span: body.span,
        };
        let mut muts = Vec::new();
        collect_expr_mut_free_locals(&body_expr, &bound, &mut muts);
        if let Some((lid, sp)) = muts.first() {
            let lname = self.hir.local(*lid).map_or("?", |l| l.name.as_str());
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`par for` body cannot mutate outer local `{lname}`"
                ))
                .with_code("E0421")
                .with_primary(*sp, "return the element contribution from the body for deterministic reduction"),
            );
        }
        let mut free = Vec::new();
        collect_expr_free_locals(&body_expr, &bound, &mut free);
        for (lid, sp) in free {
            if let Some(ty) = self.local_types.get(&lid).map(|t| self.tctx.zonk(t, true)) {
                if let Some(why) = self.check_boundary(&ty, Boundary::Scoped, sp) {
                    let lname = self.hir.local(lid).map_or("?", |l| l.name.as_str());
                    self.diagnostics.push(
                        Diagnostic::error(format!("`par for` cannot capture `{lname}` ({why})"))
                            .with_code("E0422")
                            .with_primary(sp, "not safe to share across worker threads"),
                    );
                }
            }
        }
        let saved_caps = std::mem::take(&mut self.active_caps);
        let res_ty = self.check_block(body, None);
        self.active_caps = saved_caps;
        let z = self.tctx.zonk(&res_ty, true);
        if z != Ty::Unit && !matches!(z, Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Error) {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`par for` reduction currently requires numeric or `bool` result, found `{}`",
                    z.display(self.hir)
                ))
                .with_code("E0301")
                .with_primary(body.span, "expected numeric reduction value"),
            );
        }
        z
    }
}

fn collect_loop_spawns_block(block: &HirBlock, out: &mut std::collections::HashSet<slime_hir::HirId>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Expr { expr, .. } | HirStmtKind::Let { init: expr, .. } => {
                collect_loop_spawns_expr(expr, out);
            }
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_loop_spawns_expr(tail, out);
    }
}

fn collect_loop_spawns_expr(e: &HirExpr, out: &mut std::collections::HashSet<slime_hir::HirId>) {
    if unwrap_spawn(e).is_some() {
        out.insert(e.id);
        return;
    }
    match &e.kind {
        HirExprKind::Block(b) => collect_loop_spawns_block(b, out),
        HirExprKind::If { then_branch, else_branch, .. } => {
            collect_loop_spawns_block(then_branch, out);
            if let Some(el) = else_branch {
                collect_loop_spawns_expr(el, out);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_loop_spawns_expr(&arm.body, out);
            }
        }
        HirExprKind::For { body, .. } | HirExprKind::While { body, .. } => {
            collect_loop_spawns_block(body, out);
        }
        _ => {}
    }
}

fn unwrap_spawn(e: &HirExpr) -> Option<&HirExpr> {
    if let HirExprKind::Call { callee, args, .. } = &e.kind {
        if matches!(&callee.kind, HirExprKind::Path { res: slime_hir::Resolution::Builtin(slime_hir::BuiltinSym::FnSpawn), .. }) {
            return args.first().map(|a| &a.value);
        }
    }
    None
}

trait HirLinearHelper {
    fn def_is_linear(&self, ty: &Ty) -> bool;
}

impl HirLinearHelper for HirModule {
    fn def_is_linear(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Named(did, _) => self.def(*did).is_some_and(|d| d.attrs.is_linear),
            Ty::BuiltinHandle(_) => true,
            _ => false,
        }
    }
}
