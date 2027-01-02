//! T12 colorless concurrency checks: `AtomicU64`, `AtomicBool`, `Chan<T>`, `Lock<T>`,
//! structured `tasks { spawn { ... } }` scopes (data-race, `Send`/`Sync`, `MutPtr`, `@linear`),
//! and pure deterministic `par for` chunk-tree reductions.

use std::collections::HashSet;

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{HirBlock, HirCallArg, HirExpr, HirExprKind, HirModule, HirStmtKind, LocalId};
use slime_syntax::ast::{Literal, ParamMode, UnaryOp};

use crate::checker::{collect_expr_free_locals, collect_expr_mut_free_locals, collect_pat_locals, is_builtin_mutating_method, resolve_hir_type, Checker, PlacePath};
use crate::checker::closures::place_root_in_expr;
use crate::ty::{subst_ty, InferKind, IntTy, Ty};

#[path = "t12/par_for.rs"]
mod par_for;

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
) -> Option<String> {
    transfer_error_inner(hir, ty, boundary, visited, require)
}

fn named_field(owner_kind: &str, owner: &str, field: &str, reason: String) -> String {
    format!("{owner_kind} `{field}` of `{owner}`: {reason}")
}

fn transfer_error_inner(
    hir: &HirModule,
    ty: &Ty,
    boundary: Boundary,
    visited: &mut HashSet<(slime_hir::DefId, Boundary)>,
    require: &mut dyn FnMut(u32, Boundary),
) -> Option<String> {
    match ty {
        Ty::TypeParam(index, _) => {
            require(*index, boundary);
            None
        }
        Ty::Str | Ty::Slice(_) | Ty::View(_) if boundary == Boundary::Transfer => {
            Some("borrowed view cannot cross a channel/lock boundary".to_owned())
        }
        Ty::Chan(payload) | Ty::Lock(payload) => {
            transfer_error_inner(hir, payload, Boundary::Transfer, visited, require)
        }
        Ty::OnceLock(payload) => {
            transfer_error_inner(hir, payload, Boundary::Transfer, visited, require)
                .or_else(|| transfer_error_inner(hir, payload, Boundary::Scoped, visited, require))
        }
        Ty::RecvState(t) | Ty::SendOwnedResult(t) | Ty::RecvWaitResult(t) | Ty::SendWaitResult(t) => {
            transfer_error_inner(hir, t, boundary, visited, require)
        }
        Ty::WaitEvent(_) => Some("`@linear` handle `WaitEvent`".to_owned()),
        Ty::BuiltinHandle(hk) if !hk.is_send() => Some(format!(
            "foreign handle `{}` is not Send across threads or channels",
            hk.name()
        )),
        Ty::BuiltinHandle(hk) if boundary == Boundary::Transfer => Some(format!(
            "`@linear` handle `{}` cannot cross a channel/lock boundary",
            hk.name()
        )),
        Ty::BuiltinHandle(_) => None,
        Ty::MutPtr(_) => Some("raw mutable pointer `MutPtr<T>`".to_owned()),
        Ty::Ptr(_) => Some("raw pointer `Ptr<T>`".to_owned()),
        Ty::MutView(_) => Some("exclusive mutable view `mut ...`".to_owned()),
        Ty::Closure { kind, .. } => Some(format!(
            "erased closure `{}` hides its captured environment",
            kind.as_str()
        )),
        Ty::BoxDyn(_) => Some("erased heap trait object `Box<dyn ...>`".to_owned()),
        Ty::DynTrait(_) => Some("erased trait object `dyn ...` hides its concrete type".to_owned()),
        Ty::GpuResource(_) => {
            Some("GPU resource handle is device-only and not Send or Sync".to_owned())
        }
        Ty::Iter(_) => Some("iterator state is single-task and not Send or Sync".to_owned()),
        Ty::Tape(_) | Ty::Run(..) | Ty::Branch(..) | Ty::DiffWitness(_) => {
            Some("replay state is single-task and not Send or Sync".to_owned())
        }
        Ty::MapEntry(..) => Some("mutable map entry handle".to_owned()),
        Ty::ColumnsView { .. } => Some("column projection view".to_owned()),
        Ty::Fn { .. } => Some("unboxed closure".to_owned()),
        Ty::Option(t) | Ty::Array(t, _) | Ty::Slice(t) | Ty::VecList(t) | Ty::Table(t)
        | Ty::Columns(t) | Ty::Set(t) | Ty::View(t) | Ty::Owned(t) | Ty::Box(t)
        | Ty::Secret(t) | Ty::Range(t) => {
            transfer_error_inner(hir, t, boundary, visited, require)
        }
        Ty::Shared(t) | Ty::Weak(t) => transfer_error_inner(hir, t, Boundary::Transfer, visited, require)
            .or_else(|| transfer_error_inner(hir, t, Boundary::Scoped, visited, require))
            .map(|reason| format!("Shared<T>/Weak<T> value must be Send and Sync: {reason}")),
        Ty::Result(a, b) | Ty::Map(a, b) => {
            transfer_error_inner(hir, a, boundary, visited, require)
                .or_else(|| transfer_error_inner(hir, b, boundary, visited, require))
        }
        Ty::Tuple(ts) => ts.iter().enumerate().find_map(|(i, t)| {
            transfer_error_inner(hir, t, boundary, visited, require)
                .map(|reason| format!("field {i} of tuple: {reason}"))
        }),
        Ty::Named(did, args) => {
            let name = hir
                .def(*did)
                .map(|d| d.name.clone())
                .or_else(|| hir.structs.get(did).map(|s| s.name.clone()))
                .or_else(|| hir.enums.get(did).map(|e| e.name.clone()))
                .unwrap_or_else(|| "?".to_owned());
            if hir.def(*did).is_some_and(|d| d.attrs.is_linear) {
                return Some(format!("`@linear` handle `{name}`"));
            }
            if boundary == Boundary::Transfer {
                if let Some(view) = hir.structs.get(did).filter(|s| s.is_view) {
                    let mut probe_visited = HashSet::from([(*did, Boundary::Transfer)]);
                    let field = view
                        .fields
                        .iter()
                        .find(|f| {
                            let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                            transfer_error_inner(
                                hir,
                                &fty,
                                Boundary::Transfer,
                                &mut probe_visited,
                                &mut |_, _| {},
                            )
                            .is_some()
                        })
                        .map(|f| format!(", field `{}`", f.name))
                        .unwrap_or_default();
                    return Some(format!(
                        "view struct `{name}`{field} cannot cross a channel/lock boundary"
                    ));
                }
            }
            if !visited.insert((*did, boundary)) {
                return None;
            }
            let found = hir.structs.get(did).and_then(|s| {
                s.fields.iter().find_map(|f| {
                    transfer_error_inner(
                        hir,
                        &subst_ty(&resolve_hir_type(hir, &f.ty), args),
                        boundary,
                        visited,
                        require,
                    )
                    .map(|reason| named_field("field", &s.name, &f.name, reason))
                })
            }).or_else(|| {
                hir.enums.get(did).and_then(|e| {
                    e.variants.iter().find_map(|v| match &v.kind {
                        slime_hir::HirVariantKind::Unit => None,
                        slime_hir::HirVariantKind::Tuple(ts) => ts
                            .iter()
                            .enumerate()
                            .find_map(|(i, t)| {
                                transfer_error_inner(
                                    hir,
                                    &subst_ty(&resolve_hir_type(hir, t), args),
                                    boundary,
                                    visited,
                                    require,
                                )
                                .map(|reason| {
                                    format!(
                                        "variant `{}`, field `{i}` of `{}`: {reason}",
                                        v.name, e.name
                                    )
                                })
                            }),
                        slime_hir::HirVariantKind::Struct(fs) => fs
                            .iter()
                            .find_map(|f| {
                                transfer_error_inner(
                                    hir,
                                    &subst_ty(&resolve_hir_type(hir, &f.ty), args),
                                    boundary,
                                    visited,
                                    require,
                                )
                                .map(|reason| {
                                    format!(
                                        "variant `{}`, field `{}` of `{}`: {reason}",
                                        v.name, f.name, e.name
                                    )
                                })
                            }),
                    })
                })
            });
            visited.remove(&(*did, boundary));
            found.or_else(|| {
                args.iter().enumerate().find_map(|(i, a)| {
                    transfer_error_inner(hir, a, boundary, visited, require).map(|reason| {
                        format!("type argument {} of `{name}`: {reason}", i + 1)
                    })
                })
            })
        }
        _ => None,
    }
}

impl Checker<'_> {
    /// A provider bound in a `with` scope that contains spawned tasks is shared
    /// by the parent and every child in that scope. Require the value itself to
    /// be safe to move and share before allowing a task to use it.
    pub(super) fn check_provider_cross_task(&mut self, ty: &Ty, cap_name: &str, span: Span) {
        if let Some(why) = self.check_boundary(ty, Boundary::Transfer, span) {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "provider state for `{cap_name}` is not Send ({why})"
                ))
                .with_code("E0425")
                .with_primary(span, "provider value must be safe to share with spawned tasks"),
            );
        } else if let Some(why) = self.check_boundary(ty, Boundary::Scoped, span) {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "provider state for `{cap_name}` is not Sync ({why})"
                ))
                .with_code("E0422")
                .with_primary(span, "provider value must be safe to share with spawned tasks"),
            );
        }
    }

    /// Checks static inspection methods on the `TaskScope` namespace.
    pub(super) fn check_task_scope_method(
        &mut self,
        method: &str,
        type_args: &[slime_hir::HirType],
        args: &[HirCallArg],
        call_span: Span,
    ) -> Ty {
        let ret = match method {
            "active" | "parked" | "completed" | "cancelled" | "limit" => Ty::Int(IntTy::Usize),
            "is_cancelled" | "is_timed_out" => Ty::Bool,
            "deadline_ns" => Ty::Int(IntTy::U64),
            _ => {
                self.diagnostics.push(
                    Diagnostic::error(format!("unknown `TaskScope` method `{method}`"))
                        .with_code("E0422")
                        .with_primary(
                            call_span,
                            "expected active, parked, completed, cancelled, is_cancelled, is_timed_out, limit, or deadline_ns",
                        ),
                );
                return Ty::Error;
            }
        };
        if !type_args.is_empty() || !args.is_empty() {
            self.diagnostics.push(
                Diagnostic::error(format!("`TaskScope.{method}` takes no arguments or type arguments"))
                    .with_code("E0422")
                    .with_primary(call_span, "remove arguments"),
            );
            return Ty::Error;
        }
        ret
    }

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
            (Ty::BoxDyn(_), "publish" | "lease" | "restore" | "retire") => {
                let key = Ty::Int(IntTy::U64);
                let payload = self.tctx.fresh(InferKind::General);
                let mut params = Vec::new();
                if method != "publish" {
                    params.push(("key".into(), ParamMode::Read, key.clone(), false, None));
                }
                params.push(("slot".into(), ParamMode::Mut, Ty::Option(Box::new(payload.clone())), false, None));
                let sig = crate::checker::FnSigInfo {
                    has_receiver: false,
                    params,
                    ret: if method == "publish" { key } else { Ty::Bool },
                    return_loans: Default::default(),
                    needs: Vec::new(),
                    num_generics: 0,
                    impl_generics_count: 0,
                    generic_bounds: Vec::new(),
                };
                if args.iter().any(|a| a.label.is_some()) {
                    self.diagnostics.push(Diagnostic::error("typed handle operations require positional arguments")
                        .with_code("E0309").with_primary(call_span, "pass the key before the slot"));
                }
                self.check_call_against_sig(method, &sig, &[], args, false, None, call_span);
                let payload = self.tctx.zonk(&payload, true);
                if let Some(why) = self.check_boundary(&payload, Boundary::Transfer, call_span) {
                    self.diagnostics.push(Diagnostic::error(format!("typed handle payload is not Send ({why})"))
                        .with_code("E0425").with_primary(call_span, "a handle requires an owned, transferable value"));
                }
                Some(sig.ret)
            }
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
            (Ty::OnceLock(elem), "new") if args.is_empty() => {
                let el = if self.tctx.resolve(elem) == Ty::Error {
                    match expected.map(|e| self.tctx.resolve(e)) {
                        Some(Ty::OnceLock(ee)) => *ee,
                        _ => self.tctx.fresh(InferKind::General),
                    }
                } else {
                    (**elem).clone()
                };
                let resolved_el = self.tctx.zonk(&el, true);
                if let Some(why) = self.check_boundary(&resolved_el, Boundary::Transfer, call_span) {
                    self.diagnostics.push(
                        Diagnostic::error(format!("`OnceLock<T>` payload is not Send ({why})"))
                            .with_code("E0425")
                            .with_primary(call_span, "OnceLock payload must be safe to transfer across threads"),
                    );
                } else if let Some(why) = self.check_boundary(&resolved_el, Boundary::Scoped, call_span) {
                    self.diagnostics.push(
                        Diagnostic::error(format!("`OnceLock<T>` payload is not Sync ({why})"))
                            .with_code("E0422")
                            .with_primary(call_span, "OnceLock payload must be safe to share across threads"),
                    );
                }
                Some(Ty::OnceLock(Box::new(resolved_el)))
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
        let recv = match recv {
            Ty::View(inner) | Ty::MutView(inner)
                if matches!(inner.as_ref(), Ty::Lock(_) | Ty::OnceLock(_)) =>
            {
                inner.as_ref()
            }
            other => other,
        };
        // Parameters may have been constructed outside this function.
        if let (
            Ty::Chan(payload),
            "send" | "recv" | "try_recv" | "recv_state" | "try_send_owned" | "recv_wait" | "send_wait",
        )
        | (Ty::Lock(payload), "with" | "get" | "set")
        | (Ty::OnceLock(payload), "get" | "set" | "get_or_init") = (recv, method)
        {
            if let Some(why) = self.check_boundary(&self.tctx.zonk(payload, true), Boundary::Transfer, call_span) {
                self.diagnostics.push(
                    Diagnostic::error(format!("payload is not Send ({why})"))
                        .with_code("E0425")
                        .with_primary(call_span, "payload can outlive the borrowed storage"),
                );
            } else if matches!(recv, Ty::OnceLock(_)) {
                if let Some(why) = self.check_boundary(&self.tctx.zonk(payload, true), Boundary::Scoped, call_span) {
                    self.diagnostics.push(
                        Diagnostic::error(format!("`OnceLock<T>` payload is not Sync ({why})"))
                            .with_code("E0422")
                            .with_primary(call_span, "OnceLock payload must be safe to share across threads"),
                    );
                }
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
            (Ty::Chan(_), "len" | "cap" | "send_waiters" | "recv_waiters") if args.is_empty() => {
                Some(Ty::Int(IntTy::Usize))
            }
            (Ty::Chan(_), "is_closed") if args.is_empty() => Some(Ty::Bool),
            (Ty::Lock(elem), "with") if args.len() == 1 => {
                let ret_ty = self.tctx.fresh(InferKind::General);
                let cb_ty = Ty::Fn {
                    params: vec![(ParamMode::Mut, (**elem).clone())],
                    ret: Box::new(ret_ty.clone()),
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
                Some(self.tctx.zonk(&ret_ty, true))
            }
            (Ty::Lock(elem), "clone") if args.is_empty() => Some(Ty::Lock(elem.clone())),
            (Ty::Lock(_), "ref_count") if args.is_empty() => Some(Ty::Int(IntTy::U64)),
            (Ty::Lock(elem), "get") if args.is_empty() => {
                let resolved = self.tctx.zonk(elem, true);
                if !resolved.is_copy(self.hir) && !matches!(resolved, Ty::Error | Ty::Infer(_)) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`Lock.get()` requires a `@copy` payload, found `{}`",
                            resolved.display(self.hir)
                        ))
                        .with_code("E0301")
                        .with_primary(call_span, "use `lock.with(|mut v| ...)` for non-Copy payloads"),
                    );
                }
                Some(resolved)
            }
            (Ty::Lock(elem), "set") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(elem));
                if !self.tctx.unify_coerce(&got, elem) {
                    self.type_mismatch(args[0].span, elem, &got);
                }
                self.mark_moved_if_non_copy(&args[0].value, &self.tctx.zonk(elem, true));
                Some(Ty::Unit)
            }
            (Ty::OnceLock(elem), "clone") if args.is_empty() => Some(Ty::OnceLock(elem.clone())),
            (Ty::OnceLock(elem), "get") if args.is_empty() => {
                let resolved = self.tctx.zonk(elem, true);
                let out_elem = if resolved.is_copy(self.hir) {
                    resolved
                } else {
                    Ty::View(Box::new(resolved))
                };
                Some(Ty::Option(Box::new(out_elem)))
            }
            (Ty::OnceLock(elem), "set") if args.len() == 1 => {
                let got = self.check_expr(&args[0].value, Some(elem));
                if !self.tctx.unify_coerce(&got, elem) {
                    self.type_mismatch(args[0].span, elem, &got);
                }
                let resolved = self.tctx.zonk(elem, true);
                self.mark_moved_if_non_copy(&args[0].value, &resolved);
                Some(Ty::Result(Box::new(Ty::Unit), Box::new(resolved)))
            }
            (Ty::OnceLock(elem), "get_or_init") if args.len() == 1 => {
                let init_hint = Ty::Closure {
                    kind: crate::ty::ClosureKind::FnOnce,
                    params: Vec::new(),
                    ret: elem.clone(),
                    needs: Vec::new(),
                };
                let is_inline = matches!(args[0].value.kind, HirExprKind::Closure { .. });
                if is_inline {
                    self.borrowed_place_exprs.insert(args[0].value.id);
                    let got = self.check_expr(&args[0].value, Some(&Ty::Fn {
                        params: Vec::new(),
                        ret: elem.clone(),
                        needs: Vec::new(),
                    }));
                    if !self.can_coerce_t10(&got, &init_hint) && !self.tctx.unify_coerce(&got, &init_hint) {
                        self.type_mismatch(args[0].span, &init_hint, &got);
                    }
                } else {
                    let got = self.check_expr(&args[0].value, Some(&init_hint));
                    if !self.can_coerce_t10(&got, &init_hint) && !self.tctx.unify_coerce(&got, &init_hint) {
                        self.type_mismatch(args[0].span, &init_hint, &got);
                    }
                    self.mark_moved_if_non_copy(&args[0].value, &self.tctx.zonk(&got, true));
                }
                let resolved = self.tctx.zonk(elem, true);
                if resolved.is_copy(self.hir) {
                    Some(resolved)
                } else {
                    Some(Ty::View(Box::new(resolved)))
                }
            }
            _ => None,
        }
    }

    fn current_fn_holds_gpu_buffer(&self) -> bool {
        self.current_fn_id
            .and_then(|id| self.hir.fns.get(&id))
            .is_some_and(|f| {
                f.params.iter().any(|p| {
                    p.ty.as_ref()
                        .is_some_and(|ty| hir_type_has_gpu_buffer(self.hir, ty, &mut HashSet::new()))
                })
            })
    }

    fn reject_tasks_with_gpu_state(&mut self, span: Span) {
        if self.current_gpu_stage.is_some() {
            self.diagnostics.push(
                Diagnostic::error("`tasks` are not legal in a GPU shader; use `@workgroup_size`")
                    .with_code("E0331")
                    .with_primary(span, "GPU work has no task runtime"),
            );
        } else if self.current_fn_holds_gpu_buffer() {
            self.diagnostics.push(
                Diagnostic::error(
                    "`tasks` cannot hold a GPU buffer handle; submit device work through a device submission",
                )
                .with_code("E0331")
                .with_primary(span, "GPU buffers are device-owned and not Send or Sync"),
            );
        }
    }

    pub(super) fn check_tasks_call(&mut self, args: &[HirCallArg]) -> Ty {
        let Some((body, limits)) = args.split_first() else {
            return Ty::Unit;
        };
        self.reject_tasks_with_gpu_state(body.span);
        for limit in limits {
            let label = limit.label.as_deref().unwrap_or("max");
            let ty = self.check_expr(&limit.value, None);
            let ty = self.tctx.zonk(&ty, true);
            if !matches!(ty, Ty::Int(_) | Ty::Error) {
                let kind = if label == "deadline" { "deadline (ns)" } else { "limit" };
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`tasks({label}: ...)` {kind} must be an integer, found `{}`",
                        ty.display(self.hir)
                    ))
                    .with_code("E0424")
                    .with_primary(limit.span, format!("expected integer {kind}")),
                );
            } else if label != "deadline"
                && (matches!(
                    &limit.value.kind,
                    HirExprKind::Literal(Literal::Int { text, .. })
                        if text.bytes().all(|b| b == b'0' || b == b'_')
                ) || matches!(&limit.value.kind, HirExprKind::Unary { op: UnaryOp::Neg, .. }))
            {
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

    pub(super) fn check_race_call(
        &mut self,
        args: &[HirCallArg],
        expected: Option<&Ty>,
        call_span: Span,
    ) -> Ty {
        let Some((body, opts)) = args.split_first() else {
            return Ty::Error;
        };
        self.reject_tasks_with_gpu_state(body.span);
        for opt in opts {
            let ty = self.check_expr(&opt.value, None);
            let ty = self.tctx.zonk(&ty, true);
            if !matches!(ty, Ty::Int(_) | Ty::Error) {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`race(deadline: ...)` deadline (ns) must be an integer, found `{}`",
                        ty.display(self.hir)
                    ))
                    .with_code("E0424")
                    .with_primary(opt.span, "expected integer deadline (ns)"),
                );
            }
        }
        let HirExprKind::Block(block) = &body.value.kind else {
            return Ty::Error;
        };
        let mut arm_closures: Vec<(&HirExpr, &HirExpr)> = Vec::new();
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Expr { expr, .. } => {
                    if let Some(c) = unwrap_spawn(expr) {
                        if let HirExprKind::Closure { body: cb, .. } = &c.kind {
                            arm_closures.push((c, cb.as_ref()));
                            continue;
                        }
                    }
                    self.diagnostics.push(
                        Diagnostic::error("`race { ... }` arms must be `spawn { ... }` blocks")
                            .with_code("E0424")
                            .with_primary(stmt.span, "expected `spawn { ... }`"),
                    );
                }
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error("`race { ... }` arms must be `spawn { ... }` blocks")
                            .with_code("E0424")
                            .with_primary(stmt.span, "expected `spawn { ... }`"),
                    );
                }
            }
        }
        if let Some(tail) = &block.tail {
            if let Some(c) = unwrap_spawn(tail) {
                if let HirExprKind::Closure { body: cb, .. } = &c.kind {
                    arm_closures.push((c, cb.as_ref()));
                }
            } else {
                self.diagnostics.push(
                    Diagnostic::error("`race { ... }` arms must be `spawn { ... }` blocks")
                        .with_code("E0424")
                        .with_primary(tail.span, "expected `spawn { ... }`"),
                );
            }
        }
        if arm_closures.is_empty() {
            self.diagnostics.push(
                Diagnostic::error("`race { ... }` requires at least one `spawn { ... }` arm")
                    .with_code("E0424")
                    .with_primary(call_span, "add at least one `spawn { ... }` arm"),
            );
            return Ty::Error;
        }
        let mut result_ty = expected.cloned();
        let saved_scope = self.in_scope_locals.len();
        let saved_captures = self.task_captures.len();
        for (closure, arm_body) in arm_closures {
            let prev_in_tasks = self.in_tasks_scope;
            let prev_bounded = self.in_bounded_tasks_scope;
            let prev_allowed = std::mem::take(&mut self.tasks_allowed_spawns);
            let deferred = self.capture_task_inputs(closure);
            self.in_tasks_scope = false;
            self.in_bounded_tasks_scope = false;
            let outer_body = self.task_body;
            self.task_body = Some(arm_body.id);
            let ty = self.check_expr(arm_body, result_ty.as_ref());
            let ty = self.tctx.zonk(&ty, true);
            if let Some(ref want) = result_ty {
                if !matches!(ty, Ty::Error) && !matches!(want, Ty::Error) && !self.tctx.unify(&ty, want) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`race` arm type mismatch: expected `{}`, found `{}`",
                            want.display(self.hir),
                            ty.display(self.hir)
                        ))
                        .with_code("E0308")
                        .with_primary(arm_body.span, "all `race` arms must return the same type"),
                    );
                }
            } else {
                result_ty = Some(ty);
            }
            self.task_captures.extend(deferred);
            self.task_body = outer_body;
            self.in_tasks_scope = prev_in_tasks;
            self.in_bounded_tasks_scope = prev_bounded;
            self.tasks_allowed_spawns = prev_allowed;
        }
        self.task_captures.truncate(saved_captures);
        self.in_scope_locals.truncate(saved_scope);
        result_ty
            .map(|t| self.tctx.zonk(&t, true))
            .unwrap_or(Ty::Unit)
    }

    fn unify_select_arm_ty(&mut self, result_ty: &mut Option<Ty>, body_ty: Ty, span: Span) {
        let ty = self.tctx.zonk(&body_ty, true);
        if let Some(ref want) = *result_ty {
            if !matches!(ty, Ty::Error) && !matches!(want, Ty::Error) && !self.tctx.unify(&ty, want) {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`select` arm type mismatch: expected `{}`, found `{}`",
                        want.display(self.hir),
                        ty.display(self.hir)
                    ))
                    .with_code("E0308")
                    .with_primary(span, "all `select` arms must return the same type"),
                );
            }
        } else {
            *result_ty = Some(ty);
        }
    }

    pub(super) fn check_select_call(
        &mut self,
        args: &[HirCallArg],
        expected: Option<&Ty>,
        call_span: Span,
    ) -> Ty {
        let mut recv_count = 0usize;
        let mut has_timeout = false;
        let mut has_default = false;
        let mut result_ty = expected.cloned();
        for arg in args {
            match arg.label.as_deref() {
                Some("recv") => {
                    let HirExprKind::Tuple(items) = &arg.value.kind else {
                        return Ty::Error;
                    };
                    if items.len() != 2 {
                        return Ty::Error;
                    }
                    let elem_ty = match &items[0].kind {
                        HirExprKind::MethodCall { base, method, args: margs, .. }
                            if method == "recv" && margs.is_empty() =>
                        {
                            let rty = self.check_expr(base, None);
                            let rty = self.tctx.zonk(&rty, true);
                            match rty {
                                Ty::Chan(elem) => *elem,
                                Ty::Error => Ty::Error,
                                other => {
                                    self.diagnostics.push(
                                        Diagnostic::error(format!(
                                            "`select` arm requires `Chan<T>.recv()`, found `{}`",
                                            other.display(self.hir)
                                        ))
                                        .with_code("E0424")
                                        .with_primary(items[0].span, "expected `Chan<T>.recv()`"),
                                    );
                                    Ty::Error
                                }
                            }
                        }
                        _ => {
                            self.diagnostics.push(
                                Diagnostic::error("`select` receive arm must have the form `ch.recv() => |v| ...`")
                                    .with_code("E0424")
                                    .with_primary(items[0].span, "expected `ch.recv()`"),
                            );
                            Ty::Error
                        }
                    };
                    recv_count += 1;
                    if let HirExprKind::Closure { params, body, .. } = &items[1].kind {
                        let saved_scope = self.in_scope_locals.len();
                        if let Some((_, pat, _)) = params.first() {
                            self.bind_pattern(pat, &elem_ty);
                        }
                        let ty = self.check_expr(body, result_ty.as_ref());
                        self.in_scope_locals.truncate(saved_scope);
                        self.unify_select_arm_ty(&mut result_ty, ty, body.span);
                    }
                }
                Some("timeout") => {
                    if has_timeout {
                        self.diagnostics.push(
                            Diagnostic::error("`select { ... }` allows at most one `timeout(...)` arm")
                                .with_code("E0424")
                                .with_primary(arg.span, "duplicate `timeout` arm"),
                        );
                    }
                    has_timeout = true;
                    let HirExprKind::Tuple(items) = &arg.value.kind else {
                        return Ty::Error;
                    };
                    if items.len() != 2 {
                        return Ty::Error;
                    }
                    let dl_ty = self.check_expr(&items[0], Some(&Ty::Int(IntTy::U64)));
                    let dl_ty = self.tctx.zonk(&dl_ty, true);
                    if !matches!(dl_ty, Ty::Int(_) | Ty::Error) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`select` `timeout(...)` deadline (ns) must be an integer, found `{}`",
                                dl_ty.display(self.hir)
                            ))
                            .with_code("E0424")
                            .with_primary(items[0].span, "expected integer deadline (ns)"),
                        );
                    }
                    let ty = self.check_expr(&items[1], result_ty.as_ref());
                    self.unify_select_arm_ty(&mut result_ty, ty, items[1].span);
                }
                Some("default") => {
                    if has_default {
                        self.diagnostics.push(
                            Diagnostic::error("`select { ... }` allows at most one `default` arm")
                                .with_code("E0424")
                                .with_primary(arg.span, "duplicate `default` arm"),
                        );
                    }
                    has_default = true;
                    let ty = self.check_expr(&arg.value, result_ty.as_ref());
                    self.unify_select_arm_ty(&mut result_ty, ty, arg.value.span);
                }
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error("invalid `select` arm")
                            .with_code("E0424")
                            .with_primary(arg.span, "expected `ch.recv() => ...`, `timeout(ns) => ...`, or `default => ...`"),
                    );
                }
            }
        }
        if recv_count == 0 {
            self.diagnostics.push(
                Diagnostic::error("`select { ... }` requires at least one `ch.recv()` arm")
                    .with_code("E0424")
                    .with_primary(call_span, "add at least one `ch.recv() => |v| ...` arm"),
            );
            return Ty::Error;
        }
        if has_timeout && has_default {
            self.diagnostics.push(
                Diagnostic::error("`select { ... }` cannot combine `timeout(...)` and `default`")
                    .with_code("E0424")
                    .with_primary(call_span, "remove either `timeout(...)` or `default`"),
            );
        }
        result_ty
            .map(|t| self.tctx.zonk(&t, true))
            .unwrap_or(Ty::Unit)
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
                let direct_linear_def = matches!(
                    ty,
                    Ty::Named(did, _) if self.hir.def(*did).is_some_and(|d| d.attrs.is_linear)
                );
                if let Some(why) = self.check_boundary(ty, Boundary::Scoped, *cap_sp) {
                    if direct_linear_def && !self.cur_fn_has_on_cancel {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`@linear` handle `{lname}` captured by `spawn` requires `@on_cancel` cleanup ({why})"
                            ))
                            .with_code("E0423")
                            .with_primary(*cap_sp, "mark a cleanup handler `@on_cancel` or consume before `tasks`"),
                        );
                    } else {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "spawned task cannot capture `{lname}` ({why})"
                            ))
                            .with_code("E0422")
                            .with_primary(*cap_sp, "not safe to share across threads"),
                        );
                    }
                    continue;
                }
                if let Some(linear_why) = self.hir.linear_handle_reason(ty) {
                    if !self.cur_fn_has_on_cancel {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`@linear` handle `{lname}` captured by `spawn` requires `@on_cancel` cleanup ({linear_why})"
                            ))
                            .with_code("E0423")
                            .with_primary(*cap_sp, "mark a cleanup handler `@on_cancel` or consume before `tasks`"),
                        );
                        continue;
                    }
                    if self.task_captures.iter().any(|c| c.local == *lid) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "spawned task cannot share non-Sync handle `{lname}` across tasks ({linear_why})"
                            ))
                            .with_code("E0422")
                            .with_primary(*cap_sp, "move this handle into a single task instead of sharing it"),
                        );
                        continue;
                    }
                    is_send_handle = true;
                }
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

    pub(super) fn check_captured_write(&mut self, place: &PlacePath, span: Span) {
        if self.fork_scope.is_some() {
            self.check_fork_write(place, span);
        }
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


fn hir_type_has_gpu_buffer(
    hir: &HirModule,
    ty: &slime_hir::HirType,
    visited: &mut HashSet<slime_hir::DefId>,
) -> bool {
    match &ty.kind {
        slime_hir::HirTypeKind::Named { res, args, .. } => {
            if matches!(
                res,
                slime_hir::Resolution::Builtin(
                    slime_hir::BuiltinSym::GpuBuf | slime_hir::BuiltinSym::GpuColumns
                )
            ) || args.iter().any(|a| hir_type_has_gpu_buffer(hir, a, visited))
            {
                return true;
            }
            if let slime_hir::Resolution::Def(did) = res {
                if !visited.insert(*did) {
                    return false;
                }
                if let Some(s) = hir.structs.get(did) {
                    if s.fields
                        .iter()
                        .any(|f| hir_type_has_gpu_buffer(hir, &f.ty, visited))
                    {
                        return true;
                    }
                }
                if let Some(e) = hir.enums.get(did) {
                    if e.variants.iter().any(|v| match &v.kind {
                        slime_hir::HirVariantKind::Unit => false,
                        slime_hir::HirVariantKind::Tuple(ts) => {
                            ts.iter().any(|t| hir_type_has_gpu_buffer(hir, t, visited))
                        }
                        slime_hir::HirVariantKind::Struct(fs) => fs
                            .iter()
                            .any(|f| hir_type_has_gpu_buffer(hir, &f.ty, visited)),
                    }) {
                        return true;
                    }
                }
            }
            false
        }
        slime_hir::HirTypeKind::Tuple(items) => {
            items.iter().any(|t| hir_type_has_gpu_buffer(hir, t, visited))
        }
        slime_hir::HirTypeKind::Array { elem, .. } | slime_hir::HirTypeKind::Slice(elem) => {
            hir_type_has_gpu_buffer(hir, elem, visited)
        }
        slime_hir::HirTypeKind::Fn { params, ret, .. } => {
            params
                .iter()
                .any(|(_, p)| hir_type_has_gpu_buffer(hir, p, visited))
                || hir_type_has_gpu_buffer(hir, ret, visited)
        }
        slime_hir::HirTypeKind::Infer | slime_hir::HirTypeKind::Error => false,
    }
}

pub(crate) fn block_contains_spawn(block: &HirBlock) -> bool {
    block.stmts.iter().any(|stmt| match &stmt.kind {
        HirStmtKind::Expr { expr, .. }
        | HirStmtKind::Defer { body: expr }
        | HirStmtKind::ErrDefer { body: expr } => expr_contains_spawn(expr),
        HirStmtKind::Let {
            init, else_branch, ..
        } => expr_contains_spawn(init) || else_branch.as_deref().is_some_and(block_contains_spawn),
        HirStmtKind::Assign { target, value, .. } => {
            expr_contains_spawn(target) || expr_contains_spawn(value)
        }
        HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => false,
    }) || block.tail.as_deref().is_some_and(expr_contains_spawn)
}

fn expr_contains_spawn(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Call { callee, args, .. } => {
            matches!(
                &callee.kind,
                HirExprKind::Path {
                    res: slime_hir::Resolution::Builtin(
                        slime_hir::BuiltinSym::FnSpawn | slime_hir::BuiltinSym::FnParFor
                    ),
                    ..
                }
            ) || expr_contains_spawn(callee)
                || args.iter().any(|arg| expr_contains_spawn(&arg.value))
        }
        HirExprKind::Path { .. }
        | HirExprKind::Literal(_)
        | HirExprKind::Continue { .. }
        | HirExprKind::Error => false,
        HirExprKind::Unary { expr: inner, .. }
        | HirExprKind::Try(inner)
        | HirExprKind::Field { base: inner, .. }
        | HirExprKind::FieldProject { base: inner, .. }
        | HirExprKind::TypeApply { expr: inner, .. }
        | HirExprKind::Return(Some(inner))
        | HirExprKind::Break { value: Some(inner), .. }
        | HirExprKind::Yield(inner) => expr_contains_spawn(inner),
        HirExprKind::Range { start, end, .. } => {
            start.as_deref().is_some_and(expr_contains_spawn)
                || end.as_deref().is_some_and(expr_contains_spawn)
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            expr_contains_spawn(value) || expr_contains_spawn(count)
        }
        HirExprKind::EnumShorthand { args, .. } => args
            .as_ref()
            .is_some_and(|args| args.iter().any(|arg| expr_contains_spawn(&arg.value))),
        HirExprKind::MapLit(entries) => entries
            .iter()
            .any(|(k, v)| expr_contains_spawn(k) || expr_contains_spawn(v)),
        HirExprKind::Provide { providers, body } => {
            providers.iter().any(expr_contains_spawn) || block_contains_spawn(body)
        }
        HirExprKind::FormatString { parts } => parts.iter().any(|part| match part {
            slime_hir::HirFormatPart::Literal(_) => false,
            slime_hir::HirFormatPart::Expr { expr, .. } => expr_contains_spawn(expr),
        }),
        HirExprKind::ComptimeFor { body, .. } => block_contains_spawn(body),
        HirExprKind::When { then_branch, else_branch, .. } => {
            block_contains_spawn(then_branch)
                || else_branch.as_deref().is_some_and(expr_contains_spawn)
        }
        HirExprKind::Binary { lhs, rhs, .. } => expr_contains_spawn(lhs) || expr_contains_spawn(rhs),
        HirExprKind::Index { base, index } => {
            expr_contains_spawn(base) || expr_contains_spawn(index)
        }
        HirExprKind::MethodCall { base, args, .. } => {
            expr_contains_spawn(base) || args.iter().any(|arg| expr_contains_spawn(&arg.value))
        }
        HirExprKind::Tuple(items) | HirExprKind::Array(items) => {
            items.iter().any(expr_contains_spawn)
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            fields.iter().any(|(_, e, _)| expr_contains_spawn(e))
                || rest.as_deref().is_some_and(expr_contains_spawn)
        }
        HirExprKind::Block(block) | HirExprKind::Loop { body: block, .. } => block_contains_spawn(block),
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_contains_spawn(cond)
                || block_contains_spawn(then_branch)
                || else_branch.as_deref().is_some_and(expr_contains_spawn)
        }
        HirExprKind::While { cond, body, .. } => {
            expr_contains_spawn(cond) || block_contains_spawn(body)
        }
        HirExprKind::For { iter, body, .. } => {
            expr_contains_spawn(iter) || block_contains_spawn(body)
        }
        HirExprKind::Match { scrutinee, arms } => {
            expr_contains_spawn(scrutinee)
                || arms.iter().any(|arm| {
                    arm.guard.as_ref().is_some_and(expr_contains_spawn)
                        || expr_contains_spawn(&arm.body)
                })
        }
        HirExprKind::Assert { cond, message } => {
            expr_contains_spawn(cond) || message.as_deref().is_some_and(expr_contains_spawn)
        }
        HirExprKind::Closure { body, .. } => expr_contains_spawn(body),
        HirExprKind::Return(None) | HirExprKind::Break { value: None, .. } => false,
    }
}

trait HirLinearHelper {
    fn linear_handle_reason(&self, ty: &Ty) -> Option<String>;
}

impl HirLinearHelper for HirModule {
    fn linear_handle_reason(&self, ty: &Ty) -> Option<String> {
        linear_handle_reason_inner(self, ty, &mut HashSet::new())
    }
}

fn linear_handle_reason_inner(
    hir: &HirModule,
    ty: &Ty,
    visited: &mut HashSet<slime_hir::DefId>,
) -> Option<String> {
    match ty {
        Ty::WaitEvent(_) => Some("`@linear` handle `WaitEvent` is not Sync".to_owned()),
        Ty::BuiltinHandle(hk) => Some(format!(
            "`@linear` handle `{}` is not Sync",
            hk.name()
        )),
        Ty::Option(t)
        | Ty::Array(t, _)
        | Ty::Slice(t)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t)
        | Ty::View(t)
        | Ty::Owned(t)
        | Ty::Shared(t)
        | Ty::Weak(t)
        | Ty::Box(t)
        | Ty::Secret(t)
        | Ty::Range(t) => linear_handle_reason_inner(hir, t, visited),
        Ty::Result(a, b) | Ty::Map(a, b) => linear_handle_reason_inner(hir, a, visited)
            .or_else(|| linear_handle_reason_inner(hir, b, visited)),
        Ty::Tuple(ts) => ts.iter().enumerate().find_map(|(i, t)| {
            linear_handle_reason_inner(hir, t, visited)
                .map(|reason| format!("field {i} of tuple: {reason}"))
        }),
        Ty::Named(did, args) => {
            let name = hir
                .def(*did)
                .map(|d| d.name.clone())
                .or_else(|| hir.structs.get(did).map(|s| s.name.clone()))
                .or_else(|| hir.enums.get(did).map(|e| e.name.clone()))
                .unwrap_or_else(|| "?".to_owned());
            if hir.def(*did).is_some_and(|d| d.attrs.is_linear) {
                return Some(format!("`@linear` handle `{name}` is not Sync"));
            }
            if !visited.insert(*did) {
                return None;
            }
            let found = hir
                .structs
                .get(did)
                .and_then(|s| {
                    s.fields.iter().find_map(|f| {
                        linear_handle_reason_inner(
                            hir,
                            &subst_ty(&resolve_hir_type(hir, &f.ty), args),
                            visited,
                        )
                        .map(|reason| named_field("field", &s.name, &f.name, reason))
                    })
                })
                .or_else(|| {
                    hir.enums.get(did).and_then(|e| {
                        e.variants.iter().find_map(|v| match &v.kind {
                            slime_hir::HirVariantKind::Unit => None,
                            slime_hir::HirVariantKind::Tuple(ts) => {
                                ts.iter().enumerate().find_map(|(i, t)| {
                                    linear_handle_reason_inner(
                                        hir,
                                        &subst_ty(&resolve_hir_type(hir, t), args),
                                        visited,
                                    )
                                    .map(|reason| {
                                        format!(
                                            "variant `{}`, field `{i}` of `{}`: {reason}",
                                            v.name, e.name
                                        )
                                    })
                                })
                            }
                            slime_hir::HirVariantKind::Struct(fs) => fs.iter().find_map(|f| {
                                linear_handle_reason_inner(
                                    hir,
                                    &subst_ty(&resolve_hir_type(hir, &f.ty), args),
                                    visited,
                                )
                                .map(|reason| {
                                    format!(
                                        "variant `{}`, field `{}` of `{}`: {reason}",
                                        v.name, f.name, e.name
                                    )
                                })
                            }),
                        })
                    })
                });
            visited.remove(did);
            found.or_else(|| {
                args.iter().enumerate().find_map(|(i, a)| {
                    linear_handle_reason_inner(hir, a, visited)
                        .map(|reason| format!("type argument {} of `{name}`: {reason}", i + 1))
                })
            })
        }
        _ => None,
    }
}
