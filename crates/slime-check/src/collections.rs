//! Constructor inference and method signatures for owned collections.
use super::*;

fn is_ord_sort_key(ty: &Ty) -> bool {
    match ty {
        Ty::Bool
        | Ty::Char
        | Ty::Int(_)
        | Ty::Float(_)
        | Ty::Str
        | Ty::StrSpan
        | Ty::StrSpan64
        | Ty::String
        | Ty::Infer(_)
        | Ty::Error
        | Ty::TypeParam(..) => true,
        Ty::View(inner) | Ty::MutView(inner) => matches!(
            inner.as_ref(),
            Ty::Str | Ty::StrSpan | Ty::StrSpan64 | Ty::String
        ),
        _ => false,
    }
}

fn is_supported_collection_key(hir: &HirModule, ty: &Ty, visited: &mut HashSet<DefId>) -> bool {
    match ty {
        Ty::Bool | Ty::Char | Ty::Int(_) | Ty::String | Ty::Str | Ty::Id(_) | Ty::Infer(_) | Ty::Error => true,
        Ty::Tuple(elems) => elems
            .iter()
            .all(|elem| is_supported_collection_key(hir, elem, visited)),
        Ty::Array(elem, _) | Ty::Option(elem) => is_supported_collection_key(hir, elem, visited),
        Ty::Result(ok, err) => {
            is_supported_collection_key(hir, ok, visited)
                && is_supported_collection_key(hir, err, visited)
        }
        Ty::Named(did, args) => {
            let Some(def) = hir.def(*did) else {
                return false;
            };
            if def.attrs.is_linear || !visited.insert(*did) {
                return false;
            }
            let ok = if let Some(s) = hir.structs.get(did) {
                !s.is_view
                    && s.fields.iter().all(|f| {
                        let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                        is_supported_collection_key(hir, &fty, visited)
                    })
            } else if let Some(e) = hir.enums.get(did) {
                e.variants.iter().all(|v| match &v.kind {
                    HirVariantKind::Unit => true,
                    HirVariantKind::Tuple(ts) => ts.iter().all(|t| {
                        let pty = subst_ty(&resolve_hir_type(hir, t), args);
                        is_supported_collection_key(hir, &pty, visited)
                    }),
                    HirVariantKind::Struct(fs) => fs.iter().all(|f| {
                        let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                        is_supported_collection_key(hir, &fty, visited)
                    }),
                })
            } else {
                false
            };
            visited.remove(did);
            ok
        }
        _ => false,
    }
}

impl Checker<'_> {
    pub(super) fn validate_collection_keys_in_ty(&mut self, ty: &Ty, span: Span) {
        let resolved = self.tctx.zonk(ty, true);
        let std_generic = self
            .current_fn_id
            .and_then(|id| self.hir.fns.get(&id))
            .is_some_and(|f| f.builtin_owner.is_some());
        if std_generic {
            return;
        }
        match resolved {
            Ty::Map(k, v) => {
                let rk = self.tctx.zonk(&k, true);
                if !matches!(rk, Ty::Infer(_) | Ty::TypeParam(..) | Ty::Error)
                    && !is_supported_collection_key(self.hir, &rk, &mut HashSet::new())
                {
                    self.diagnostics.push(
                        Diagnostic::error("unsupported collection key")
                            .with_code("E0301")
                            .with_primary(
                                span,
                                "use a hashable key (integer, bool, char, String, str, Id<T>, or tuple/array/Option/Result/struct/enum of hashable fields)",
                            ),
                    );
                }
                self.validate_collection_keys_in_ty(&v, span);
            }
            Ty::Set(k) => {
                let rk = self.tctx.zonk(&k, true);
                if !matches!(rk, Ty::Infer(_) | Ty::TypeParam(..) | Ty::Error)
                    && !is_supported_collection_key(self.hir, &rk, &mut HashSet::new())
                {
                    self.diagnostics.push(
                        Diagnostic::error("unsupported collection key")
                            .with_code("E0301")
                            .with_primary(
                                span,
                                "use a hashable key (integer, bool, char, String, str, Id<T>, or tuple/array/Option/Result/struct/enum of hashable fields)",
                            ),
                    );
                }
            }
            Ty::Option(t)
            | Ty::VecList(t)
            | Ty::Array(t, _)
            | Ty::Box(t)
            | Ty::Shared(t)
            | Ty::Weak(t) => self.validate_collection_keys_in_ty(&t, span),
            Ty::Result(a, b) => {
                self.validate_collection_keys_in_ty(&a, span);
                self.validate_collection_keys_in_ty(&b, span);
            }
            Ty::Tuple(ts) => {
                for t in &ts {
                    self.validate_collection_keys_in_ty(t, span);
                }
            }
            _ => {}
        }
    }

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
        if matches!(inner_receiver, Ty::TypeRef(t) if matches!(t.as_ref(), Ty::Owned(_)))
            && method == "parse"
        {
            return Some(self.check_owned_parse(args, span));
        }
        let u8_ty = Ty::Int(IntTy::U8);
        let u32_ty = Ty::Int(IntTy::U32);
        let u64_ty = Ty::Int(IntTy::U64);
        let is_u8_seq = matches!(
            inner_receiver,
            Ty::VecList(e) | Ty::Slice(e) if self.tctx.resolve(e) == u8_ty
        );
        let (params, result, write) = match inner_receiver {
            Ty::TypeRef(ty) if matches!(ty.as_ref(), Ty::StrSpan | Ty::ByteSpan) && method == "new" => {
                (vec![u32_ty.clone(), u32_ty], ty.as_ref().clone(), false)
            }
            Ty::TypeRef(ty) if matches!(ty.as_ref(), Ty::StrSpan64) && method == "new" => {
                (vec![u64_ty.clone(), u64_ty], Ty::StrSpan64, false)
            }
            Ty::Owned(v) => match method {
                "view" => (vec![], Ty::View(v.clone()), false),
                "raw" => (vec![], Ty::Slice(Box::new(u8_ty)), false),
                "raw_str" => (vec![], Ty::Str, false),
                _ => return None,
            },
            Ty::Slice(e) if method == "as_utf8" && self.tctx.resolve(e) == u8_ty => {
                (vec![], Ty::Option(Box::new(Ty::Str)), false)
            }
            Ty::Str if method == "as_bytes" => (vec![], Ty::Slice(Box::new(u8_ty)), false),
            Ty::String | Ty::Str if method == "bytes" => (vec![], Ty::Slice(Box::new(u8_ty)), false),
            Ty::String | Ty::Str if method == "chars" => (vec![], Ty::VecList(Box::new(Ty::Char)), false),
            Ty::String | Ty::Str if method == "to_string" => (vec![], Ty::String, false),
            Ty::String | Ty::Str if method == "starts_with" || method == "ends_with" || method == "contains" => {
                (vec![Ty::Str], Ty::Bool, false)
            }
            Ty::String | Ty::Str if method == "find" => (vec![Ty::Str], Ty::Option(Box::new(index)), false),
            Ty::String | Ty::Str if method == "split" => (vec![Ty::Str], Ty::VecList(Box::new(Ty::Str)), false),
            Ty::String | Ty::Str if method == "split_once" => {
                (vec![Ty::Str], Ty::Option(Box::new(Ty::Tuple(vec![Ty::Str, Ty::Str]))), false)
            }
            Ty::String | Ty::Str if method == "lines" => (vec![], Ty::VecList(Box::new(Ty::Str)), false),
            Ty::String | Ty::Str if matches!(method, "trim" | "trim_start" | "trim_end") => {
                (vec![], Ty::Str, false)
            }
            Ty::String | Ty::Str if method == "replace" => (vec![Ty::Str, Ty::Str], Ty::String, false),
            Ty::String | Ty::Str if method == "span_of" => (vec![Ty::Str], Ty::StrSpan, false),
            Ty::String | Ty::Str if method == "span64_of" => (vec![Ty::Str], Ty::StrSpan64, false),
            Ty::String | Ty::Str if method == "slice" => {
                let want = if let Some(first) = args.first() {
                    let arg_ty = self.check_expr(&first.value, None);
                    match self.tctx.resolve(&arg_ty) {
                        Ty::StrSpan64 => Ty::StrSpan64,
                        Ty::StrSpan => Ty::StrSpan,
                        other => {
                            if !matches!(other, Ty::Error | Ty::Never) {
                                self.type_mismatch(first.span, &Ty::StrSpan, &other);
                            }
                            Ty::StrSpan
                        }
                    }
                } else {
                    self.diagnostics.push(
                        Diagnostic::error("slice expects 1 argument(s)")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    Ty::StrSpan
                };
                if args.len() > 1 {
                    self.diagnostics.push(
                        Diagnostic::error("slice expects 1 argument(s)")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                }
                let _ = want;
                return Some(Ty::Str);
            }
            _ if is_u8_seq && method == "span_of" => {
                (vec![Ty::Slice(Box::new(u8_ty))], Ty::ByteSpan, false)
            }
            _ if is_u8_seq && method == "slice" => {
                (vec![Ty::ByteSpan], Ty::Slice(Box::new(u8_ty)), false)
            }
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
                self.validate_collection_keys_in_ty(&ty, base.span);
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
            Ty::VecList(_) | Ty::String if method == "capacity" => (vec![], index, false),
            Ty::VecList(_) | Ty::String if method == "reserve" => (vec![index], Ty::Unit, true),
            Ty::Array(t, _) | Ty::Slice(t) | Ty::VecList(t) if method == "sort_by_key" => (
                vec![Ty::Fn {
                    params: vec![(ParamMode::Read, (**t).clone())],
                    ret: Box::new(self.tctx.fresh(crate::ty::InferKind::General)),
                    needs: Vec::new(),
                }],
                Ty::Unit,
                true,
            ),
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
                "pop" | "next" => (vec![], Ty::Option(t.clone()), true),
                "join" if matches!(self.tctx.resolve(t), Ty::String | Ty::Str) => {
                    (vec![Ty::Str], Ty::String, false)
                }
                "remove" | "swap_remove" => (vec![index], Ty::Option(t.clone()), true),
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
            Ty::String if method == "push" => (vec![Ty::Char], Ty::Unit, true),
            Ty::String if method == "push_scalar" => (vec![u32_ty], Ty::Bool, true),
            Ty::String if method == "push_str" => (vec![Ty::Str], Ty::Unit, true),
            Ty::Int(IntTy::U8) if method == "to_char" => (vec![], Ty::Char, false),
            Ty::Float(_)
            | Ty::Int(_)
            | Ty::Bool
            | Ty::Infer(crate::ty::InferVar {
                kind: InferKind::Int | InferKind::Float,
                ..
            }) if method == "to_string" => (vec![], Ty::String, false),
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
                let resolved_k = self.tctx.zonk(k, true);
                let std_generic_k = matches!(resolved_k, Ty::TypeParam(..))
                    && self
                        .current_fn_id
                        .and_then(|id| self.hir.fns.get(&id))
                        .is_some_and(|f| f.builtin_owner.is_some());
                if !std_generic_k
                    && !is_supported_collection_key(self.hir, &resolved_k, &mut HashSet::new())
                {
                    self.diagnostics.push(
                        Diagnostic::error("unsupported collection key")
                            .with_code("E0301")
                            .with_primary(
                                base.span,
                                "use a hashable key (integer, bool, char, String, str, or tuple/array/Option/Result/struct/enum of hashable fields)",
                            ),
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
        let allow_string_from_arg = matches!(inner_receiver, Ty::TypeRef(ty) if **ty == Ty::String)
            && method == "from";
        let allow_str_lookup = matches!(
            inner_receiver,
            Ty::Map(k, _) | Ty::Set(k) if self.tctx.resolve(k) == Ty::String
        ) && matches!(method, "get" | "get_mut" | "entry" | "contains_key" | "contains" | "remove" | "swap_remove");
        for (idx, (a, want)) in args.iter().zip(params).enumerate() {
            let open_arg = (allow_str_lookup || allow_string_from_arg) && idx == 0;
            let got = self.check_expr(&a.value, (!open_arg).then_some(&want));
            let ok = if open_arg {
                let rg = self.tctx.resolve(&got);
                matches!(rg, Ty::String | Ty::Str | Ty::Error | Ty::Never)
                    || (allow_string_from_arg
                        && matches!(rg, Ty::View(inner) | Ty::MutView(inner) if self.tctx.resolve(inner.as_ref()) == Ty::String))
                    || self.tctx.unify_coerce(&got, &want)
            } else {
                self.can_coerce_t10(&got, &want) || self.tctx.unify_coerce(&got, &want)
            };
            if !ok {
                self.type_mismatch(a.span, &want, &got);
            }
            if method == "sort_by_key" && idx == 0 {
                let key_caps = crate::checker::effects::providers::expr_callable_caps_with_env(
                    self,
                    &a.value,
                    &Default::default(),
                );
                if !key_caps.is_empty() {
                    let list: Vec<_> = key_caps.into_iter().collect();
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`sort_by_key` key closure must be pure (uses {{ {} }})",
                            list.join(", ")
                        ))
                        .with_code("E0315")
                        .with_primary(a.span, "effectful key closure is not allowed in `sort_by_key`"),
                    );
                }
                let ret_ty = match self.tctx.resolve(&got) {
                    Ty::Fn { ret, .. } | Ty::Closure { ret, .. } => Some(self.tctx.zonk(&ret, true)),
                    _ => None,
                };
                if let Some(rk) = ret_ty {
                    if !is_ord_sort_key(&rk) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`sort_by_key` key type `{}` is not orderable",
                                rk.display(self.hir)
                            ))
                            .with_code("E0301")
                            .with_primary(
                                a.span,
                                "return an integer, float, bool, char, `str`, or `String` key",
                            ),
                        );
                    }
                }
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
                    && !(matches!(inner_receiver, Ty::Array(..) | Ty::Slice(_)) && self.is_shared_view(base))
                    && self
                        .hir
                        .local(*id)
                        .is_some_and(|l| l.is_mut || root_is_mut_view)
            });
            if let Some(owner) = root_ok {
                self.mut_access_exprs.insert(base.id);
                self.check_receiver_mut_exclusivity(base, args, span);
                self.invalidate_place_views(owner, base, None, span);
                self.record_builtin_storage(base, inner_receiver, method, args, span);
            } else {
                let mut diag = Diagnostic::error(format!("{method} requires a mutable collection"))
                    .with_code("E0405")
                    .with_primary(base.span, "declare the collection with let mut");
                if method == "next" {
                    diag = diag.with_help("use `v.iter()` to read elements without removing them");
                }
                self.diagnostics.push(diag);
            }
        } else if matches!(inner_receiver, Ty::MapEntry(..))
            && matches!(method, "or_insert" | "or_insert_with")
        {
            self.record_builtin_storage(base, inner_receiver, method, args, span);
        }
        let elem = match inner_receiver {
            Ty::VecList(t) => Some((false, self.tctx.zonk(t, true))),
            Ty::Map(_, t) => Some((true, self.tctx.zonk(t, true))),
            _ => None,
        };
        if let Some((is_map, ty)) = elem {
            let forbidden = if is_map {
                contains_view(self.hir, &ty)
            } else {
                views::contains_mut_view_in(self.hir, &ty)
            };
            if !matches!(ty, Ty::Infer(_) | Ty::TypeParam(..)) && forbidden {
                self.diagnostics.push(
                    Diagnostic::error("collection rows cannot contain borrowed views")
                        .with_code("E0409")
                        .with_primary(base.span, "borrowed view cannot be stored in a collection"),
                );
            }
        }
        Some(result)
    }

    fn check_owned_parse(&mut self, args: &[HirCallArg], span: Span) -> Ty {
        if args.len() != 2 {
            self.diagnostics.push(
                Diagnostic::error("Owned.parse expects 2 arguments (raw buffer and parser closure)")
                    .with_code("E0309")
                    .with_primary(span, "incorrect argument count"),
            );
            return Ty::Error;
        }
        let raw_ty = self.check_expr(&args[0].value, None);
        let raw_inner = match self.tctx.resolve(&raw_ty) {
            Ty::View(inner) | Ty::MutView(inner) => *inner,
            other => other,
        };
        let src_ty = match &raw_inner {
            Ty::String | Ty::Str => Ty::Str,
            Ty::VecList(e) | Ty::Slice(e) if self.tctx.resolve(e) == Ty::Int(IntTy::U8) => {
                Ty::Slice(Box::new(Ty::Int(IntTy::U8)))
            }
            Ty::Error | Ty::Never => Ty::Error,
            other => {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "Owned.parse expects `String`, `str`, `Vec<u8>`, or `[u8]`, found `{}`",
                        other.display(self.hir)
                    ))
                    .with_code("E0301")
                    .with_primary(args[0].span, "unsupported backing buffer for Owned<V>"),
                );
                Ty::Error
            }
        };
        let ret_v = self.tctx.fresh(InferKind::General);
        let exp_fn = Ty::Fn {
            params: vec![(ParamMode::Read, src_ty)],
            ret: Box::new(ret_v.clone()),
            needs: Vec::new(),
        };
        let cb_ty = self.check_expr(&args[1].value, Some(&exp_fn));
        if !self.tctx.unify_coerce(&cb_ty, &exp_fn) {
            self.type_mismatch(args[1].span, &exp_fn, &cb_ty);
        }
        match &args[1].value.kind {
            HirExprKind::Closure { params, body, .. } => {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut free = Vec::new();
                collect_expr_free_locals(body, &bound, &mut free);
                for (lid, fspan) in free {
                    let lty = self
                        .local_types
                        .get(&lid)
                        .map(|t| self.tctx.zonk(t, true))
                        .unwrap_or(Ty::Error);
                    if !matches!(lty, Ty::Error)
                        && (views::contains_return_view_in(self.hir, &lty) || !lty.is_copy(self.hir))
                    {
                        let name = self.hir.local(lid).map_or("?", |l| l.name.as_str());
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "Owned.parse closure cannot capture borrowed or non-Copy local `{name}`"
                            ))
                            .with_code("E0409")
                            .with_primary(fspan, "external capture cannot live inside Owned<V>"),
                        );
                    }
                }
            }
            HirExprKind::Path {
                res: Resolution::Def(_),
                ..
            } => {}
            _ => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "Owned.parse requires an inline closure or top-level function with no borrowed captures",
                    )
                    .with_code("E0409")
                    .with_primary(args[1].span, "cannot verify captures of this callable"),
                );
            }
        }
        let resolved_ret = self.tctx.zonk(&ret_v, true);
        if views::contains_mut_view_in(self.hir, &resolved_ret) {
            self.diagnostics.push(
                Diagnostic::error("Owned<V> cannot wrap a mutable view (`mut T`)")
                    .with_code("E0405")
                    .with_primary(args[1].span, "Owned<V> backing storage is immutable")
                    .with_help("return a `view struct` holding immutable `str`, `[T]`, or `view U` fields"),
            );
        }
        match resolved_ret {
            Ty::Result(ok, err) => {
                if views::contains_return_view_in(self.hir, &err) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "Owned.parse error type `{}` cannot contain a borrowed view",
                            err.display(self.hir)
                        ))
                        .with_code("E0409")
                        .with_primary(args[1].span, "error value would outlive the dropped buffer"),
                    );
                }
                Ty::Result(Box::new(Ty::Owned(ok)), err)
            }
            _ => Ty::Owned(Box::new(ret_v)),
        }
    }
}
