//! Constructor inference and method signatures for owned collections.
use super::*;

impl Checker<'_> {
    pub(super) fn collection_method(
        &mut self,
        base: &HirExpr,
        receiver: &Ty,
        method: &str,
        args: &[HirCallArg],
        span: Span,
    ) -> Option<Ty> {
        let index = Ty::Int(IntTy::Usize);
        let opt_read = |checker: &Checker<'_>, elem: &Ty| -> Ty {
            let resolved = checker.tctx.zonk(elem, true);
            if !matches!(resolved, Ty::Infer(_) | Ty::TypeParam(..)) && !resolved.is_copy(checker.hir) {
                Ty::Option(Box::new(Ty::View(Box::new(elem.clone()))))
            } else {
                Ty::Option(Box::new(elem.clone()))
            }
        };
        let (inner_receiver, is_read_only_view) = match receiver {
            Ty::View(inner) => (inner.as_ref(), true),
            Ty::MutView(inner) => (inner.as_ref(), false),
            other => (other, false),
        };
        let (params, result, write) = match inner_receiver {
            Ty::TypeRef(ty)
                if matches!(
                    ty.as_ref(),
                    Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String
                ) =>
            {
                let mut infer = |arg: &Ty| {
                    if *arg == Ty::Error {
                        self.tctx.fresh(InferKind::General)
                    } else {
                        arg.clone()
                    }
                };
                let ty = match ty.as_ref() {
                    Ty::VecList(t) => Ty::VecList(Box::new(infer(t))),
                    Ty::Set(k) => Ty::Set(Box::new(infer(k))),
                    Ty::Map(k, v) => Ty::Map(Box::new(infer(k)), Box::new(infer(v))),
                    _ => Ty::String,
                };
                let params = match method {
                    "new" => vec![],
                    "with_capacity" => vec![index],
                    "from" if ty == Ty::String => vec![Ty::Str],
                    _ => return None,
                };
                (params, ty, false)
            }
            Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String if method == "len" => {
                (vec![], index, false)
            }
            Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String if method == "is_empty" => {
                (vec![], Ty::Bool, false)
            }
            Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String if method == "clear" => {
                (vec![], Ty::Unit, true)
            }
            Ty::VecList(_) | Ty::String if method == "reserve" => (vec![index], Ty::Unit, true),
            Ty::VecList(t) => match method {
                "as_slice" | "as_mut_slice" => {
                    (vec![], Ty::Slice(t.clone()), method == "as_mut_slice")
                }
                "push" => (vec![*t.clone()], Ty::Unit, true),
                "get" => (vec![index], opt_read(self, t), false),
                "get_mut" => (vec![index], Ty::Option(Box::new(Ty::MutView(t.clone()))), true),
                "first" | "last" => (vec![], opt_read(self, t), false),
                "first_mut" | "last_mut" => {
                    (vec![], Ty::Option(Box::new(Ty::MutView(t.clone()))), true)
                }
                "find" => (
                    vec![Ty::Fn {
                        params: vec![(ParamMode::Read, (**t).clone())],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    }],
                    opt_read(self, t),
                    false,
                ),
                "swap" => (vec![index.clone(), index], Ty::Unit, true),
                "split_at" | "split_at_mut" => (
                    vec![index],
                    Ty::Option(Box::new(Ty::Tuple(vec![Ty::Slice(t.clone()); 2]))),
                    method == "split_at_mut",
                ),
                "pop" => (vec![], Ty::Option(t.clone()), true),
                "retain_mut" => (
                    vec![Ty::Fn {
                        params: vec![(ParamMode::Mut, (**t).clone())],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    }],
                    Ty::Unit,
                    true,
                ),
                "sort_by" => (
                    vec![Ty::Fn {
                        params: vec![
                            (ParamMode::Read, (**t).clone()),
                            (ParamMode::Read, (**t).clone()),
                        ],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    }],
                    Ty::Unit,
                    true,
                ),
                _ => return None,
            },
            Ty::String if method == "as_str" => (vec![], Ty::Str, false),
            Ty::String if method == "as_bytes" => {
                (vec![], Ty::Slice(Box::new(Ty::Int(IntTy::U8))), false)
            }
            Ty::String if method == "push_str" => (vec![Ty::Str], Ty::Unit, true),
            Ty::MapEntry(_, v) => match method {
                "or_insert" => (vec![*v.clone()], Ty::MutView(v.clone()), false),
                "or_insert_with" => (
                    vec![Ty::Fn {
                        params: Vec::new(),
                        ret: v.clone(),
                        needs: Vec::new(),
                    }],
                    Ty::MutView(v.clone()),
                    false,
                ),
                _ => return None,
            },
            Ty::Map(k, _) | Ty::Set(k) => {
                let resolved_k = self.tctx.resolve(k);
                if !matches!(
                    resolved_k,
                    Ty::Bool | Ty::Char | Ty::Int(_) | Ty::String | Ty::Str | Ty::Infer(_) | Ty::Error
                ) {
                    self.diagnostics.push(
                        Diagnostic::error("unsupported collection key")
                            .with_code("E0301")
                            .with_primary(base.span, "use an integer, bool, char, String or str key"),
                    );
                }
                if let Ty::Map(_, v) = inner_receiver {
                    match method {
                        "insert" => (vec![*k.clone(), *v.clone()], Ty::Unit, true),
                        "get" => (vec![*k.clone()], opt_read(self, v), false),
                        "get_mut" => (
                            vec![*k.clone()],
                            Ty::Option(Box::new(Ty::MutView(v.clone()))),
                            true,
                        ),
                        "entry" => (
                            vec![*k.clone()],
                            Ty::MapEntry(k.clone(), v.clone()),
                            true,
                        ),
                        "contains_key" => (vec![*k.clone()], Ty::Bool, false),
                        "remove" | "swap_remove" => (vec![*k.clone()], Ty::Option(v.clone()), true),
                        _ => return None,
                    }
                } else {
                    match method {
                        "contains" => (vec![*k.clone()], Ty::Bool, false),
                        "insert" | "remove" | "swap_remove" => (vec![*k.clone()], Ty::Bool, true),
                        _ => return None,
                    }
                }
            }
            _ => return None,
        };
        if args.len() != params.len() {
            self.diagnostics.push(
                Diagnostic::error(format!("{method} expects {} argument(s)", params.len()))
                    .with_code("E0309")
                    .with_primary(span, "incorrect argument count"),
            );
        }
        let allow_str_lookup = matches!(
            inner_receiver,
            Ty::Map(k, _) | Ty::Set(k) if self.tctx.resolve(k) == Ty::String
        ) && matches!(method, "get" | "get_mut" | "entry" | "contains_key" | "contains" | "remove" | "swap_remove");
        for (idx, (a, want)) in args.iter().zip(params).enumerate() {
            let got = self.check_expr(&a.value, if allow_str_lookup && idx == 0 { None } else { Some(&want) });
            let ok = if allow_str_lookup && idx == 0 {
                let rg = self.tctx.resolve(&got);
                matches!(rg, Ty::String | Ty::Str | Ty::Error | Ty::Never)
                    || self.tctx.unify_coerce(&got, &want)
            } else {
                self.tctx.unify_coerce(&got, &want)
            };
            if !ok {
                self.type_mismatch(a.span, &want, &got);
            }
        }
        if matches!(inner_receiver, Ty::MapEntry(..))
            && matches!(method, "or_insert" | "or_insert_with")
        {
            if let Some(entry_local) = self.place_root_local(base) {
                self.moved_locals.insert(entry_local, span);
            }
        }
        if write {
            let root_ok = self.place_root_local(base).filter(|id| {
                let root_is_mut_view = self
                    .local_types
                    .get(id)
                    .is_some_and(|t| matches!(self.tctx.resolve(t), Ty::MutView(_)));
                !is_read_only_view
                    && self
                        .hir
                        .local(*id)
                        .is_some_and(|l| l.is_mut || root_is_mut_view)
            });
            if let Some(owner) = root_ok {
                self.mut_access_exprs.insert(base.id);
                self.check_receiver_mut_exclusivity(base, args, span);
                self.invalidate_borrowed_views(owner, span);
            } else {
                self.diagnostics.push(
                    Diagnostic::error(format!("{method} requires a mutable collection"))
                        .with_code("E0405")
                        .with_primary(base.span, "declare the collection with let mut"),
                );
            }
        }
        let elem = match inner_receiver {
            Ty::VecList(t) | Ty::Map(_, t) => Some(self.tctx.zonk(t, true)),
            _ => None,
        };
        if let Some(ty) = elem {
            if !matches!(ty, Ty::Infer(_) | Ty::TypeParam(..)) && contains_view(&ty) {
                self.diagnostics.push(
                    Diagnostic::error("collection rows cannot contain borrowed views")
                        .with_code("E0409")
                        .with_primary(base.span, "borrowed view cannot be stored in a collection"),
                );
            }
        }
        Some(result)
    }
}
