//! T12 colorless concurrency checks: `AtomicU64`, `AtomicBool`, `Chan<T>`, `Lock<T>`,
//! structured `tasks { spawn { ... } }` scopes (data-race, `Send`/`Sync`, `MutPtr`, `@linear`),
//! and pure deterministic `par for` chunk-tree reductions.

use std::collections::{HashMap, HashSet};

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{HirBlock, HirCallArg, HirExpr, HirExprKind, HirModule, HirStmtKind, LocalId};
use slime_syntax::ast::ParamMode;

use crate::checker::{collect_expr_free_locals, collect_expr_mut_free_locals, collect_pat_locals, resolve_hir_type, Checker};
use crate::ty::{subst_ty, ClosureKind, InferKind, IntTy, Ty};

/// Returns a short label if `ty` cannot be shared across threads by immutable borrow in `tasks`.
pub(super) fn non_sync_reason(hir: &HirModule, ty: &Ty) -> Option<&'static str> {
    let mut visited = HashSet::new();
    non_sync_inner(hir, ty, &mut visited)
}

fn non_sync_inner(hir: &HirModule, ty: &Ty, visited: &mut HashSet<slime_hir::DefId>) -> Option<&'static str> {
    match ty {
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
        | Ty::Columns(t) | Ty::Set(t) | Ty::View(t) | Ty::Owned(t) | Ty::Shared(t) | Ty::Secret(t) => {
            non_sync_inner(hir, t, visited)
        }
        Ty::Result(a, b) | Ty::Map(a, b) => {
            non_sync_inner(hir, a, visited).or_else(|| non_sync_inner(hir, b, visited))
        }
        Ty::Tuple(ts) => ts.iter().find_map(|t| non_sync_inner(hir, t, visited)),
        Ty::Named(did, args) => {
            if hir.def(*did).is_some_and(|d| d.attrs.is_linear) {
                return Some("`@linear` handle");
            }
            if !visited.insert(*did) {
                return None;
            }
            let found = hir.structs.get(did).and_then(|s| {
                s.fields.iter().find_map(|f| {
                    non_sync_inner(hir, &subst_ty(&resolve_hir_type(hir, &f.ty), args), visited)
                })
            }).or_else(|| {
                hir.enums.get(did).and_then(|e| {
                    e.variants.iter().find_map(|v| match &v.kind {
                        slime_hir::HirVariantKind::Unit => None,
                        slime_hir::HirVariantKind::Tuple(ts) => ts
                            .iter()
                            .find_map(|t| non_sync_inner(hir, &subst_ty(&resolve_hir_type(hir, t), args), visited)),
                        slime_hir::HirVariantKind::Struct(fs) => fs
                            .iter()
                            .find_map(|f| non_sync_inner(hir, &subst_ty(&resolve_hir_type(hir, &f.ty), args), visited)),
                    })
                })
            });
            visited.remove(did);
            found.or_else(|| args.iter().find_map(|a| non_sync_inner(hir, a, visited)))
        }
        _ => None,
    }
}

/// Checks whether a channel/lock payload is `Send` (safe to transfer between threads).
fn non_send_reason(hir: &HirModule, ty: &Ty) -> Option<&'static str> {
    match ty {
        Ty::DynTrait(_) | Ty::View(_) | Ty::MutView(_) | Ty::Slice(_) | Ty::Str | Ty::MapEntry(..) => {
            Some("borrowed view cannot cross a channel/lock boundary")
        }
        _ => non_sync_reason(hir, ty),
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
                if let Some(why) = non_send_reason(self.hir, &resolved_el) {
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
                if let Some(why) = non_send_reason(self.hir, &resolved_v) {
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
            (Ty::Chan(_), "try_recv") if args.is_empty() => {
                Some(Ty::Int(IntTy::I32))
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

    /// Checks a contextual `tasks { spawn { ... }; ... }` scope for data races, `Send`/`Sync`,
    /// `MutPtr` captures, and `@linear` cleanup safety across cancellation.
    pub(super) fn check_tasks_scope(&mut self, block: &HirBlock, span: Span) -> Ty {
        let mut spawn_bodies: Vec<&HirExpr> = Vec::new();
        let mut parent_muts: HashSet<LocalId> = HashSet::new();
        let mut parent_reads: HashSet<LocalId> = HashSet::new();
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Expr { expr: e, .. } => {
                    if let Some(body) = unwrap_spawn(e) {
                        spawn_bodies.push(body);
                    } else {
                        collect_block_rw_expr(e, &mut parent_reads, &mut parent_muts);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    if let HirExprKind::Path { res: slime_hir::Resolution::Local(lid), .. } = &target.kind {
                        parent_muts.insert(*lid);
                    }
                    collect_block_rw_expr(value, &mut parent_reads, &mut parent_muts);
                }
                HirStmtKind::Let { init, .. } => {
                    if let Some(body) = unwrap_spawn(init) {
                        spawn_bodies.push(body);
                    } else {
                        collect_block_rw_expr(init, &mut parent_reads, &mut parent_muts);
                    }
                }
                _ => {}
            }
        }
        if let Some(tail) = &block.tail {
            if let Some(body) = unwrap_spawn(tail) {
                spawn_bodies.push(body);
            } else {
                collect_block_rw_expr(tail, &mut parent_reads, &mut parent_muts);
            }
        }

        // Check every non-spawn statement and every spawn body while forbidding races & unsafe captures.
        let prev_in_tasks = self.in_tasks_scope;
        self.in_tasks_scope = true;
        let _ = self.check_block(block, None);
        self.in_tasks_scope = prev_in_tasks;

        let mut local_readers: HashMap<LocalId, usize> = HashMap::new();
        let mut local_writers: HashMap<LocalId, usize> = HashMap::new();

        for (idx, body) in spawn_bodies.iter().enumerate() {
            let mut free = Vec::new();
            collect_expr_free_locals(body, &HashSet::new(), &mut free);
            let mut muts = Vec::new();
            collect_expr_mut_free_locals(body, &HashSet::new(), &mut muts);
            let mut_set: HashSet<LocalId> = muts.iter().map(|(l, _)| *l).collect();

            for (lid, cap_sp) in &free {
                let lty = self.local_types.get(lid).map(|t| self.tctx.zonk(t, true));
                let lname = self.hir.local(*lid).map_or("?", |l| l.name.as_str());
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
                    if let Some(why) = non_sync_reason(self.hir, ty) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "spawned task cannot capture `{lname}` ({why})"
                            ))
                            .with_code("E0422")
                            .with_primary(*cap_sp, "not safe to share across threads"),
                        );
                        continue;
                    }
                }
                if mut_set.contains(lid) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "spawned task cannot mutably capture `{lname}` (data race)"
                        ))
                        .with_code("E0421")
                        .with_primary(*cap_sp, "use `AtomicU64`, `AtomicBool`, `Lock<T>`, or `Chan<T>`"),
                    );
                    *local_writers.entry(*lid).or_insert(0) += 1;
                } else {
                    if parent_muts.contains(lid) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "local `{lname}` is mutated in parent scope while borrowed by task #{idx}"
                            ))
                            .with_code("E0421")
                            .with_primary(*cap_sp, "conflicting borrow inside `tasks` scope"),
                        );
                    }
                    *local_readers.entry(*lid).or_insert(0) += 1;
                }
            }
            for (lid, cap_sp) in &muts {
                if !mut_set.contains(lid)
                    && (local_readers.get(lid).copied().unwrap_or(0) > 0
                        || local_writers.get(lid).copied().unwrap_or(0) > 1)
                {
                    let lname = self.hir.local(*lid).map_or("?", |l| l.name.as_str());
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "mutable aliasing on `{lname}` across concurrent tasks"
                        ))
                        .with_code("E0421")
                        .with_primary(*cap_sp, "data race prevented at compile time"),
                    );
                }
            }
        }
        let _ = span;
        Ty::Unit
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
                if let Some(why) = non_sync_reason(self.hir, &ty) {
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

fn unwrap_spawn(e: &HirExpr) -> Option<&HirExpr> {
    if let HirExprKind::Call { callee, args, .. } = &e.kind {
        if matches!(&callee.kind, HirExprKind::Path { res: slime_hir::Resolution::Builtin(slime_hir::BuiltinSym::FnSpawn), .. }) {
            return args.first().map(|a| &a.value);
        }
    }
    None
}

fn collect_block_rw_expr(e: &HirExpr, reads: &mut HashSet<LocalId>, muts: &mut HashSet<LocalId>) {
    let mut r = Vec::new();
    collect_expr_free_locals(e, &HashSet::new(), &mut r);
    for (l, _) in r {
        reads.insert(l);
    }
    let mut m = Vec::new();
    collect_expr_mut_free_locals(e, &HashSet::new(), &mut m);
    for (l, _) in m {
        muts.insert(l);
    }
}

trait HirLinearHelper {
    fn def_is_linear(&self, ty: &Ty) -> bool;
}

impl HirLinearHelper for HirModule {
    fn def_is_linear(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Named(did, _) => self.def(*did).is_some_and(|d| d.attrs.is_linear),
            _ => false,
        }
    }
}
