use super::*;


impl Checker<'_> {
    pub(crate) fn check_builtin_call(
        &mut self,
        sym: BuiltinSym,
        args: &[HirCallArg],
        expected: Option<&Ty>,
        span: Span,
    ) -> Option<Ty> {
        if let Some(Ty::Vec(elem, width)) = Ty::from_builtin(sym, vec![]) {
            let component = elem.scalar_ty();
            let mut lanes = 0;
            for arg in args {
                let got = self.check_expr(&arg.value, None);
                match self.tctx.resolve(&got) {
                    Ty::Vec(e, n) => {
                        if e != elem {
                            self.type_mismatch(arg.span, &component, &e.scalar_ty());
                        }
                        lanes += usize::from(n);
                    }
                    _ => {
                        if !self.tctx.unify(&component, &got) {
                            self.type_mismatch(arg.span, &component, &got);
                        }
                        lanes += 1;
                    }
                }
            }
            if lanes != 1 && lanes != usize::from(width) {
                self.diagnostics.push(Diagnostic::error(format!("expected one scalar or {width} components, found {lanes}"))
                    .with_code("E0309").with_primary(span, "incorrect vector width"));
            }
            return Some(Ty::Vec(elem, width));
        }
        match sym {
            BuiltinSym::FnReflect => {
                if args.len() != 2 {
                    self.diagnostics.push(Diagnostic::error("reflect expects two floating-point vectors")
                        .with_code("E0309").with_primary(span, "incorrect argument count"));
                    return Some(Ty::Error);
                }
                let incident = self.check_expr(&args[0].value, None);
                let normal = self.check_expr(&args[1].value, Some(&incident));
                if !matches!(self.tctx.resolve(&incident), Ty::Vec(VecElem::F32, _))
                    || !self.tctx.unify(&incident, &normal) {
                    self.diagnostics.push(Diagnostic::error("reflect expects matching floating-point vectors")
                        .with_code("E0301").with_primary(span, "expected two vec2, vec3 or vec4 values"));
                }
                Some(incident)
            }
            BuiltinSym::FnRefract => {
                if args.len() != 3 {
                    self.diagnostics.push(Diagnostic::error("refract expects (incident, normal, eta)")
                        .with_code("E0309").with_primary(span, "expected 3 arguments"));
                    return Some(Ty::Error);
                }
                let incident = self.check_expr(&args[0].value, None);
                let normal = self.check_expr(&args[1].value, Some(&incident));
                let eta = self.check_expr(&args[2].value, Some(&Ty::Float(FloatTy::F32)));
                if !matches!(self.tctx.resolve(&incident), Ty::Vec(VecElem::F32, _))
                    || !self.tctx.unify(&incident, &normal)
                {
                    self.diagnostics.push(Diagnostic::error("refract expects matching floating-point vectors")
                        .with_code("E0301").with_primary(span, "expected two vec2, vec3 or vec4 values"));
                }
                if !self.tctx.unify(&eta, &Ty::Float(FloatTy::F32)) {
                    self.type_mismatch(args[2].span, &Ty::Float(FloatTy::F32), &eta);
                }
                Some(incident)
            }
            BuiltinSym::FnNormalize | BuiltinSym::FnLength => {
                let name = if sym == BuiltinSym::FnLength { "length" } else { "normalize" };
                let ty = args.first().map(|a| self.check_expr(&a.value, None)).unwrap_or(Ty::Error);
                if args.len() != 1 || !matches!(self.tctx.resolve(&ty), Ty::Vec(VecElem::F32, _)) {
                    let mut diag = Diagnostic::error(format!("{name} expects a single floating-point vector"))
                        .with_code("E0309")
                        .with_primary(span, "expected vec2, vec3 or vec4");
                    if sym == BuiltinSym::FnLength {
                        diag = diag.with_help("for a collection, slice, or text length, use `.len()`");
                    }
                    self.diagnostics.push(diag);
                    return Some(Ty::Error);
                }
                Some(if sym == BuiltinSym::FnLength { Ty::Float(FloatTy::F32) } else { ty })
            }
            BuiltinSym::FnDistance => {
                if args.len() != 2 {
                    self.diagnostics.push(
                        Diagnostic::error("distance expects two floating-point vectors")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let a = self.check_expr(&args[0].value, None);
                let b = self.check_expr(&args[1].value, Some(&a));
                if !matches!(self.tctx.resolve(&a), Ty::Vec(VecElem::F32, _) | Ty::Error)
                    || !self.tctx.unify(&a, &b)
                {
                    self.diagnostics.push(
                        Diagnostic::error("distance expects two matching floating-point vectors")
                            .with_code("E0301")
                            .with_primary(span, "expected two matching vec2, vec3 or vec4 values"),
                    );
                }
                Some(Ty::Float(FloatTy::F32))
            }
            BuiltinSym::Some => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        Diagnostic::error("Some expects 1 argument")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let inner_exp = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Option(t) => Some(*t),
                    _ => None,
                });
                let inner = args
                    .first()
                    .map(|a| {
                        let got = self.check_expr(&a.value, inner_exp.as_ref());
                        if let Some(exp) = &inner_exp {
                            if matches!(self.tctx.resolve(exp), Ty::View(_) | Ty::MutView(_) | Ty::Str | Ty::Slice(_))
                                && self.tctx.unify_coerce(&got, exp)
                            {
                                return exp.clone();
                            }
                        }
                        self.record_move(&a.value, &got);
                        got
                    })
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                Some(Ty::Option(Box::new(inner)))
            }
            BuiltinSym::Ok => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        Diagnostic::error("Ok expects 1 argument")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let ok_exp = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Result(t, _) => Some(*t),
                    _ => None,
                });
                let ok = args
                    .first()
                    .map(|a| {
                        let got = self.check_expr(&a.value, ok_exp.as_ref());
                        if let Some(exp) = &ok_exp {
                            if matches!(self.tctx.resolve(exp), Ty::View(_) | Ty::MutView(_) | Ty::Str | Ty::Slice(_))
                                && self.tctx.unify_coerce(&got, exp)
                            {
                                return exp.clone();
                            }
                        }
                        self.record_move(&a.value, &got);
                        got
                    })
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                let err = expected
                    .and_then(|e| match self.tctx.resolve(e) {
                        Ty::Result(_, er) => Some(*er),
                        _ => None,
                    })
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                Some(Ty::Result(Box::new(ok), Box::new(err)))
            }
            BuiltinSym::Err => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        Diagnostic::error("Err expects 1 argument")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let err_exp = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Result(_, er) => Some(*er),
                    _ => None,
                });
                let err = args
                    .first()
                    .map(|a| {
                        let got = self.check_expr(&a.value, err_exp.as_ref());
                        if let Some(exp) = &err_exp {
                            if matches!(self.tctx.resolve(exp), Ty::View(_) | Ty::MutView(_) | Ty::Str | Ty::Slice(_))
                                && self.tctx.unify_coerce(&got, exp)
                            {
                                return exp.clone();
                            }
                        }
                        self.record_move(&a.value, &got);
                        got
                    })
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                let ok = expected
                    .and_then(|e| match self.tctx.resolve(e) {
                        Ty::Result(o, _) => Some(*o),
                        _ => None,
                    })
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                Some(Ty::Result(Box::new(ok), Box::new(err)))
            }
            BuiltinSym::FnMin | BuiltinSym::FnMax | BuiltinSym::FnClamp | BuiltinSym::FnLerp => {
                let arity = if matches!(sym, BuiltinSym::FnMin | BuiltinSym::FnMax) { 2 } else { 3 };
                if args.len() != arity {
                    self.diagnostics.push(Diagnostic::error(format!("expected {arity} operands"))
                        .with_code("E0309").with_primary(span, "incorrect argument count"));
                }
                let first_ty = args.first().map(|a| self.check_expr(&a.value, None)).unwrap_or(Ty::Error);
                let first = self.tctx.resolve(&first_ty);
                let lerp = sym == BuiltinSym::FnLerp;
                let valid = match self.tctx.zonk(&first, true) {
                    Ty::Float(_) | Ty::Vec(VecElem::F32, _) | Ty::Error => true,
                    Ty::Int(_) | Ty::Vec(..) => !lerp,
                    _ => false,
                };
                if !valid {
                    self.diagnostics.push(Diagnostic::error("invalid math operand")
                        .with_code("E0301").with_primary(span, if lerp { "expected floating-point values" } else { "expected numeric values" }));
                }
                for (i, a) in args.iter().enumerate().skip(1) {
                    let got = self.check_expr(&a.value, Some(&first_ty));
                    let scalar_weight = i == 2 && lerp && matches!(first, Ty::Vec(..))
                        && !matches!(self.tctx.resolve(&got), Ty::Vec(..));
                    let want = if scalar_weight { &Ty::Float(FloatTy::F32) } else { &first_ty };
                    if !self.tctx.unify(&got, want) {
                        self.type_mismatch(a.span, want, &got);
                    }
                }
                Some(first_ty)
            }
            BuiltinSym::FnDivRn | BuiltinSym::FnPow | BuiltinSym::FnExp | BuiltinSym::FnExp2 | BuiltinSym::FnLog | BuiltinSym::FnLog2 | BuiltinSym::FnTan
            | BuiltinSym::FnSqrt | BuiltinSym::FnFloor | BuiltinSym::FnCeil | BuiltinSym::FnRound
            | BuiltinSym::FnSin | BuiltinSym::FnCos | BuiltinSym::FnAsin | BuiltinSym::FnAcos | BuiltinSym::FnAtan | BuiltinSym::FnSign | BuiltinSym::FnFract
            | BuiltinSym::FnAtan2 | BuiltinSym::FnHypot | BuiltinSym::FnSmoothstep | BuiltinSym::FnStep => {
                let (name, arity) = match sym {
                    BuiltinSym::FnDivRn => ("div_rn", 2),
                    BuiltinSym::FnPow => ("pow", 2),
                    BuiltinSym::FnExp => ("exp", 1),
                    BuiltinSym::FnExp2 => ("exp2", 1),
                    BuiltinSym::FnLog => ("log", 1),
                    BuiltinSym::FnLog2 => ("log2", 1),
                    BuiltinSym::FnTan => ("tan", 1),
                    BuiltinSym::FnSqrt => ("sqrt", 1),
                    BuiltinSym::FnCeil => ("ceil", 1),
                    BuiltinSym::FnFloor => ("floor", 1),
                    BuiltinSym::FnFract => ("fract", 1),
                    BuiltinSym::FnRound => ("round", 1),
                    BuiltinSym::FnSin => ("sin", 1),
                    BuiltinSym::FnCos => ("cos", 1),
                    BuiltinSym::FnAsin => ("asin", 1),
                    BuiltinSym::FnAcos => ("acos", 1),
                    BuiltinSym::FnAtan => ("atan", 1),
                    BuiltinSym::FnSign => ("sign", 1),
                    BuiltinSym::FnAtan2 => ("atan2", 2),
                    BuiltinSym::FnHypot => ("hypot", 2),
                    BuiltinSym::FnSmoothstep => ("smoothstep", 3),
                    _ => ("step", 2),
                };
                if args.len() != arity {
                    self.diagnostics.push(Diagnostic::error(format!("{name} expects {arity} floating-point operands"))
                        .with_code("E0309").with_primary(span, "incorrect argument count"));
                }
                let mut ty = self.tctx.fresh(InferKind::Float);
                for (index, a) in args.iter().enumerate() {
                    let got = self.check_expr(&a.value, Some(&ty));
                    // GPU built-ins also accept matching vector arguments.
                    if index == 0 && matches!(self.tctx.resolve(&got), Ty::Vec(VecElem::F32, _)) {
                        ty = got;
                    } else if !self.tctx.unify(&got, &ty) {
                        self.type_mismatch(a.span, &ty, &got);
                    }
                }
                Some(ty)
            }
            BuiltinSym::FnAbs => {
                if args.len() != 1 {
                    self.diagnostics.push(Diagnostic::error("abs expects one operand")
                        .with_code("E0309").with_primary(span, "incorrect argument count"));
                }
                let ty = args.first().map(|a| self.check_expr(&a.value, expected)).unwrap_or(Ty::Error);
                if !matches!(self.tctx.resolve(&ty), Ty::Int(_) | Ty::Float(_) | Ty::Vec(..) | Ty::Infer(_) | Ty::Error) {
                    self.diagnostics.push(Diagnostic::error("type mismatch in abs")
                        .with_code("E0301").with_primary(span, "expected a numeric operand"));
                }
                Some(ty)
            }
            BuiltinSym::FnDot => {
                if args.len() != 2 {
                    self.diagnostics.push(
                        Diagnostic::error("dot expects two floating-point vectors")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let a = self.check_expr(&args[0].value, None);
                let b = self.check_expr(&args[1].value, Some(&a));
                if !matches!(self.tctx.resolve(&a), Ty::Vec(VecElem::F32, _) | Ty::Error)
                    || !self.tctx.unify(&a, &b)
                {
                    self.diagnostics.push(
                        Diagnostic::error("dot expects matching floating-point vectors")
                            .with_code("E0301")
                            .with_primary(span, "expected two vec2, vec3 or vec4 values"),
                    );
                }
                Some(Ty::Float(FloatTy::F32))
            }
            BuiltinSym::FnCross => {
                if args.len() != 2 {
                    self.diagnostics.push(
                        Diagnostic::error("cross expects two vec3 operands")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let vec3 = Ty::Vec(VecElem::F32, 3);
                for a in args {
                    let got = self.check_expr(&a.value, Some(&vec3));
                    if !self.tctx.unify(&got, &vec3) {
                        self.type_mismatch(a.span, &vec3, &got);
                    }
                }
                Some(vec3)
            }
            BuiltinSym::FnSimulate => {
                if args.len() < 2 {
                    self.diagnostics.push(
                        Diagnostic::error("simulate expects (init, tape, ...)")
                            .with_code("E0309")
                            .with_primary(span, "expected at least 2 arguments"),
                    );
                    return Some(Ty::Error);
                }
                let w_ty = args
                    .first()
                    .map(|a| self.check_expr(&a.value, None))
                    .unwrap_or(Ty::Error);
                let i_ty = if let Some(tape_arg) = args.get(1) {
                    let tt = self.check_expr(&tape_arg.value, None);
                    match self.tctx.resolve(&tt) {
                        Ty::Tape(i) => *i,
                        _ => self.tctx.fresh(InferKind::General),
                    }
                } else {
                    self.tctx.fresh(InferKind::General)
                };
                for a in args.iter().skip(2) {
                    let _ = self.check_expr(&a.value, None);
                }
                let _ = span;
                Some(Ty::Run(Box::new(w_ty), Box::new(i_ty)))
            }
            BuiltinSym::FnHeapAllocs => {
                if self.current_gpu_stage.is_some() {
                    self.diagnostics.push(
                        Diagnostic::error("heap allocation counters are unavailable in shaders")
                            .with_code("E_GPU_EFFECT")
                            .with_primary(span, "unsupported inside @gpu"),
                    );
                }
                if !args.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("heap_allocs() takes no arguments")
                            .with_code("E0309")
                            .with_primary(span, "expected no arguments"),
                    );
                    return Some(Ty::Error);
                }
                Some(Ty::Int(IntTy::U64))
            }
            BuiltinSym::FnPrint | BuiltinSym::FnPrintln => {
                if self.current_gpu_stage.is_some() {
                    self.diagnostics.push(
                        Diagnostic::error("@gpu code cannot perform host I/O (`print`/`println`)")
                            .with_code("E_GPU_EFFECT")
                            .with_primary(span, "forbidden host I/O inside `@gpu` function"),
                    );
                }
                let is_println = sym == BuiltinSym::FnPrintln;
                let max_args = 1usize;
                let min_args = usize::from(!is_println);
                if args.len() < min_args || args.len() > max_args {
                    let msg = if is_println {
                        "println expects 0 or 1 argument".to_owned()
                    } else {
                        "print expects 1 argument".to_owned()
                    };
                    self.diagnostics.push(
                        Diagnostic::error(msg)
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                }
                for a in args {
                    self.borrowed_place_exprs.insert(a.value.id);
                    let got = self.check_expr(&a.value, None);
                    self.check_output(&got, a.span, "print");
                }
                Some(Ty::Unit)
            }
            BuiltinSym::FnForks => {
                if self.current_gpu_stage.is_some() {
                    self.diagnostics.push(
                        Diagnostic::error("`forks(...)` is not supported inside `@gpu` functions")
                            .with_code("E_GPU_EFFECT")
                            .with_primary(span, "unsupported inside `@gpu`"),
                    );
                }
                if args.len() != 3 {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "`forks` expects `(start, count) |mut world, i| { ... }`",
                        )
                        .with_code("E0309")
                        .with_primary(span, "expected snapshot, count, and step body"),
                    );
                    return Some(Ty::Error);
                }
                let start_ty = self.check_expr(&args[0].value, None);
                let world_ty = self.tctx.zonk(&start_ty, true);
                if !matches!(world_ty, Ty::Error) && !world_ty.is_copy(self.hir) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "`forks` snapshot value must be `@copy` so copies cannot alias",
                        )
                        .with_code("E0304")
                        .with_primary(args[0].span, format!("type `{world_ty:?}` is not `@copy`")),
                    );
                }
                let count_ty = self.check_expr(&args[1].value, None);
                let count_resolved = self.tctx.zonk(&count_ty, true);
                if !matches!(count_resolved, Ty::Int(_) | Ty::Error) {
                    self.diagnostics.push(
                        Diagnostic::error("`forks` count must be an integer")
                            .with_code("E0304")
                            .with_primary(args[1].span, "expected integer count"),
                    );
                }
                let HirExprKind::Closure {
                    params,
                    ret,
                    body,
                } = &args[2].value.kind
                else {
                    self.diagnostics.push(
                        Diagnostic::error("`forks` requires `|mut world, i| { ... }` step body")
                            .with_code("E0309")
                            .with_primary(args[2].span, "expected step closure"),
                    );
                    return Some(Ty::Error);
                };
                if params.len() != 2 {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "`forks` step body must bind exactly two parameters `|mut world, i|`",
                        )
                        .with_code("E0309")
                        .with_primary(args[2].span, format!("found {} parameters", params.len())),
                    );
                    return Some(Ty::Error);
                }
                let saved_scope = self.in_scope_locals.len();
                let mut param_tys = [world_ty.clone(), Ty::Int(IntTy::U64)];
                for (idx, (_mode, pat, ann)) in params.iter().enumerate() {
                    if let Some(ty_expr) = ann {
                        let explicit = self.lower_hir_type(ty_expr);
                        if !self.tctx.unify(&explicit, &param_tys[idx]) {
                            self.type_mismatch(ty_expr.span, &param_tys[idx], &explicit);
                        }
                        param_tys[idx] = self.tctx.zonk(&explicit, true);
                    }
                    self.bind_pattern(pat, &param_tys[idx]);
                }
                let prev_caps = std::mem::take(&mut self.active_caps);
                let outer_loops = std::mem::take(&mut self.loops);
                let outer_fork = self.fork_scope.replace((saved_scope, self.closure_depth));
                let body_ty = self.check_expr(body, None);
                self.fork_scope = outer_fork;
                self.loops = outer_loops;
                self.active_caps = prev_caps;
                self.in_scope_locals.truncate(saved_scope);
                let resolved_body = self.tctx.zonk(&body_ty, true);
                if let Some(ret_ann) = ret.as_deref() {
                    let expected_ret = self.lower_hir_type(ret_ann);
                    if !self.tctx.unify(&resolved_body, &expected_ret) {
                        self.type_mismatch(ret_ann.span, &expected_ret, &resolved_body);
                    }
                }
                let elem_ty = if matches!(resolved_body, Ty::Unit) {
                    world_ty
                } else {
                    resolved_body
                };
                Some(Ty::VecList(Box::new(elem_ty)))
            }
            BuiltinSym::FnDbg => {
                if self.current_gpu_stage.is_some() {
                    self.diagnostics.push(
                        Diagnostic::error("@gpu code cannot perform host I/O (`dbg`)")
                            .with_code("E_GPU_EFFECT")
                            .with_primary(span, "forbidden host I/O inside `@gpu` function"),
                    );
                }
                if args.len() != 1 {
                    self.diagnostics.push(
                        Diagnostic::error("dbg expects 1 argument")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let val = self.check_expr(&args[0].value, expected);
                self.check_output(&val, args[0].span, "print");
                Some(val)
            }
            BuiltinSym::FnFmtInto => {
                if self.current_gpu_stage.is_some() {
                    self.diagnostics.push(
                        Diagnostic::error("fmt_into is not supported inside `@gpu` functions")
                            .with_code("E_GPU_EFFECT")
                            .with_primary(span, "unsupported inside `@gpu`"),
                    );
                }
                if args.len() != 2 {
                    self.diagnostics.push(
                        Diagnostic::error("fmt_into expects (mut buf: [u8], format_string)")
                            .with_code("E0309")
                            .with_primary(span, "expected 2 arguments"),
                    );
                    return Some(Ty::Result(Box::new(Ty::Str), Box::new(Ty::FmtError)));
                }
                let buf_exp = Ty::Slice(Box::new(Ty::Int(IntTy::U8)));
                let buf_ty = self.check_expr(&args[0].value, None);
                if !self.tctx.unify_coerce(&buf_ty, &buf_exp) {
                    self.type_mismatch(args[0].span, &buf_exp, &buf_ty);
                }
                self.mut_access_exprs.insert(args[0].value.id);
                if self.fork_scope.is_some() {
                    if let Some(place) = self.extract_place_path(&args[0].value) {
                        self.check_fork_write(&place, args[0].span);
                    }
                }
                if let HirExprKind::FormatString { parts } = &args[1].value.kind {
                    for p in parts {
                        if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                            self.borrowed_place_exprs.insert(inner.id);
                            let got = self.check_expr(inner, None);
                            self.check_output(&got, inner.span, "format");
                        }
                    }
                    self.expr_types.insert(args[1].value.id, Ty::Str);
                } else {
                    let ft = self.check_expr(&args[1].value, Some(&Ty::Str));
                    if !self.tctx.unify_coerce(&ft, &Ty::Str) {
                        self.type_mismatch(args[1].span, &Ty::Str, &ft);
                    }
                }
                Some(Ty::Result(Box::new(Ty::Str), Box::new(Ty::FmtError)))
            }
            BuiltinSym::FnReplay | BuiltinSym::FnLoadTape => {
                for a in args {
                    let _ = self.check_expr(&a.value, None);
                }
                Some(Ty::Result(
                    Box::new(self.tctx.fresh(InferKind::General)),
                    Box::new(Ty::HistoryError),
                ))
            }
            _ => None,
        }
    }

    pub(crate) fn check_builtin_method(&mut self, recv: &Ty, method: &str, args: &[HirCallArg], call_span: Span) -> Option<Ty> {
        if let Some(ret) = self.check_table_method(recv, method, args, call_span) {
            return Some(ret);
        }
        match (recv, method) {
            (Ty::Named(id, _), "to_u32") if args.is_empty() && self.hir.enums.get(id)
                .is_some_and(|e| e.variants.iter().all(|v| matches!(v.kind, HirVariantKind::Unit))) =>
                Some(Ty::Int(IntTy::U32)),
            (Ty::Int(_), "count_ones" | "leading_zeros" | "trailing_zeros") if args.is_empty() =>
                Some(Ty::Int(IntTy::U32)),
            (Ty::Float(FloatTy::F16 | FloatTy::Bf16), "to_bits") if args.is_empty() => Some(Ty::Int(IntTy::U16)),
            (Ty::Float(FloatTy::F32), "to_bits") if args.is_empty() => Some(Ty::Int(IntTy::U32)),
            (Ty::Float(FloatTy::F64), "to_bits") if args.is_empty() => Some(Ty::Int(IntTy::U64)),

            (Ty::Float(_), "trunc_i64" | "to_i64") if args.is_empty() => Some(Ty::Int(IntTy::I64)),
            (Ty::Int(_) | Ty::Float(_), "clamp_u8" | "wrap_u8") if args.is_empty() => Some(Ty::Int(IntTy::U8)),

            // Vector methods
            (Ty::Vec(VecElem::F32, _), "len" | "length" | "len_sq") => Some(Ty::Float(FloatTy::F32)),
            (Ty::Vec(el, n), "normalize") => Some(Ty::Vec(*el, *n)),
            (Ty::Vec(VecElem::F32, _), "dot" | "distance") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(recv));
                }
                Some(Ty::Float(FloatTy::F32))
            }

            // SoA table<T> methods
            (Ty::Table(_), "len") => Some(Ty::Int(IntTy::Usize)),
            (Ty::Table(_), "is_empty") => Some(Ty::Bool),
            (Ty::Table(_), "reserve" | "clear") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::Usize)));
                }
                Some(Ty::Unit)
            }
            (Ty::Table(elem), "insert") => {
                if let Some(v) = args.first() {
                    let vt = self.check_expr(&v.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                Some(Ty::Id(elem.clone()))
            }
            (Ty::Table(elem), "try_insert") => {
                if let Some(v) = args.first() {
                    let vt = self.check_expr(&v.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                Some(Ty::Result(
                    Box::new(Ty::Id(elem.clone())),
                    Box::new(Ty::CapacityError),
                ))
            }
            (Ty::Table(elem), "get" | "remove" | "swap_remove") => {
                if let Some(id_arg) = args.first() {
                    let it = self.check_expr(&id_arg.value, Some(&Ty::Id(elem.clone())));
                    let _ = self.tctx.unify(&it, &Ty::Id(elem.clone()));
                }
                Some(Ty::Option(elem.clone()))
            }
            (Ty::Table(elem), "set") => {
                if let Some(id_arg) = args.first() {
                    let it = self.check_expr(&id_arg.value, Some(&Ty::Id(elem.clone())));
                    let _ = self.tctx.unify(&it, &Ty::Id(elem.clone()));
                }
                if let Some(v_arg) = args.get(1) {
                    let vt = self.check_expr(&v_arg.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                Some(Ty::Bool)
            }
            (Ty::Table(elem), "retain_mut") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![(ParamMode::Mut, (**elem).clone())],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let ct = self.check_expr(&cb.value, Some(&exp_cb));
                    let _ = self.tctx.unify(&ct, &exp_cb);
                }
                Some(Ty::Unit)
            }
            (Ty::Table(elem), "retain_id_mut") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![
                            (ParamMode::Read, Ty::Id(elem.clone())),
                            (ParamMode::Mut, (**elem).clone()),
                        ],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let ct = self.check_expr(&cb.value, Some(&exp_cb));
                    let _ = self.tctx.unify(&ct, &exp_cb);
                }
                Some(Ty::Unit)
            }
            (Ty::Table(elem), "for_each_pair_mut") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![
                            (ParamMode::Mut, (**elem).clone()),
                            (ParamMode::Mut, (**elem).clone()),
                        ],
                        ret: Box::new(Ty::Unit),
                        needs: Vec::new(),
                    };
                    let ct = self.check_expr(&cb.value, Some(&exp_cb));
                    let _ = self.tctx.unify(&ct, &exp_cb);
                }
                Some(Ty::Unit)
            }
            (Ty::Table(elem), "pair_mut") => {
                let r_ty = self.tctx.fresh(InferKind::General);
                if let Some(a) = args.first() {
                    let _ = self.check_expr(&a.value, Some(&Ty::Id(elem.clone())));
                }
                if let Some(b) = args.get(1) {
                    let _ = self.check_expr(&b.value, Some(&Ty::Id(elem.clone())));
                }
                if let Some(cb) = args.get(2) {
                    let exp_cb = Ty::Fn {
                        params: vec![
                            (ParamMode::Mut, (**elem).clone()),
                            (ParamMode::Mut, (**elem).clone()),
                        ],
                        ret: Box::new(r_ty.clone()),
                        needs: Vec::new(),
                    };
                    let _ = self.check_expr(&cb.value, Some(&exp_cb));
                }
                Some(Ty::Option(Box::new(r_ty)))
            }
            (Ty::Table(_), "stats") => Some(Ty::TableStats),

            // Arrays, Slices, Vec<T>, String/str
            (Ty::Str, "as_bytes") if args.is_empty() => Some(Ty::Slice(Box::new(Ty::Int(IntTy::U8)))),
            (Ty::Array(_, _) | Ty::Slice(_) | Ty::VecList(_) | Ty::String | Ty::Str, "len") => {
                Some(Ty::Int(IntTy::Usize))
            }
            (Ty::Array(_, _) | Ty::Slice(_) | Ty::VecList(_) | Ty::String | Ty::Str, "is_empty") => {
                Some(Ty::Bool)
            }
            (Ty::Array(elem, _) | Ty::Slice(elem) | Ty::VecList(elem), "sort_by") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![
                            (ParamMode::Read, (**elem).clone()),
                            (ParamMode::Read, (**elem).clone()),
                        ],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let ct = self.check_expr(&cb.value, Some(&exp_cb));
                    if !self.tctx.unify(&ct, &exp_cb) {
                        self.type_mismatch(cb.span, &exp_cb, &ct);
                    }
                }
                Some(Ty::Unit)
            }
            // Tape<I>, Run<W, I>, Branch<W, I, P>
            (Ty::Tape(_), "len") => Some(Ty::Int(IntTy::Usize)),
            (Ty::Tape(i), "get") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                }
                Some(Ty::Option(i.clone()))
            }
            (Ty::Tape(i), "shift") => {
                for a in args {
                    let _ = self.check_expr(&a.value, None);
                }
                Some(Ty::Result(
                    Box::new(Ty::Tape(i.clone())),
                    Box::new(Ty::TapeError),
                ))
            }
            (Ty::Run(w, _), "at") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                }
                Some(Ty::Result(w.clone(), Box::new(Ty::HistoryError)))
            }
            (Ty::Run(w, _), "final_state") => Some((**w).clone()),
            (Ty::Run(w, i), "branch") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                }
                let p = self.tctx.fresh(InferKind::General);
                Some(Ty::Result(
                    Box::new(Ty::Branch(w.clone(), i.clone(), Box::new(p))),
                    Box::new(Ty::HistoryError),
                ))
            }
            (Ty::Run(w, _), "first") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![(ParamMode::Read, (**w).clone())],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let _ = self.check_expr(&cb.value, Some(&exp_cb));
                }
                Some(Ty::Option(Box::new(Ty::Tuple(vec![
                    Ty::Int(IntTy::U32),
                    (**w).clone(),
                ]))))
            }
            (Ty::Run(w, _), "contains") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![(ParamMode::Read, (**w).clone())],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let _ = self.check_expr(&cb.value, Some(&exp_cb));
                }
                Some(Ty::Bool)
            }
            (Ty::Run(w, i), "diff") => {
                let obs_ty = self.tctx.fresh(InferKind::General);
                if let Some(other) = args.first() {
                    let _ = self.check_expr(&other.value, Some(&Ty::Run(w.clone(), i.clone())));
                }
                if let Some(cb) = args.get(1) {
                    let exp_cb = Ty::Fn {
                        params: vec![(ParamMode::Read, (**w).clone())],
                        ret: Box::new(obs_ty.clone()),
                        needs: Vec::new(),
                    };
                    let _ = self.check_expr(&cb.value, Some(&exp_cb));
                }
                Some(Ty::Result(
                    Box::new(Ty::Option(Box::new(Ty::DiffWitness(Box::new(obs_ty))))),
                    Box::new(Ty::HistoryError),
                ))
            }
            (Ty::Branch(_, _, p), "set_params") => {
                if let Some(arg) = args.first() {
                    let pt = self.check_expr(&arg.value, Some(p));
                    let _ = self.tctx.unify(&pt, p);
                }
                Some(Ty::Result(Box::new(Ty::Unit), Box::new(Ty::HistoryError)))
            }
            (Ty::Branch(_, _, _), "set_step") => {
                for a in args {
                    let _ = self.check_expr(&a.value, None);
                }
                Some(Ty::Result(Box::new(Ty::Unit), Box::new(Ty::HistoryError)))
            }
            (Ty::Branch(w, i, _), "run") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                }
                Some(Ty::Result(
                    Box::new(Ty::Run(w.clone(), i.clone())),
                    Box::new(Ty::HistoryError),
                ))
            }
            _ => None,
        }
    }

    pub(crate) fn check_builtin_enum_ctor(
        &mut self,
        inner: &Ty,
        method: &str,
        args: &[HirCallArg],
        expected: Option<&Ty>,
        call_span: Span,
    ) -> Option<Ty> {
        let mk = |this: &mut Self, wrap: fn(Box<Ty>) -> Ty, fallback: Option<&Ty>| -> Ty {
            let elem = match fallback.map(|e| this.tctx.resolve(e)) {
                Some(Ty::RecvState(e))
                | Some(Ty::SendOwnedResult(e))
                | Some(Ty::RecvWaitResult(e))
                | Some(Ty::SendWaitResult(e))
                | Some(Ty::WaitEvent(e)) => *e,
                _ => this.tctx.fresh(InferKind::General),
            };
            if let Some(a) = args.first() {
                let got = this.check_expr(&a.value, Some(&elem));
                if !this.tctx.unify_coerce(&got, &elem) {
                    this.type_mismatch(a.span, &elem, &got);
                }
                this.mark_moved_if_non_copy(&a.value, &elem);
            }
            wrap(Box::new(elem))
        };
        match (inner, method) {
            (Ty::RecvState(_), "Item") if args.len() == 1 => Some(mk(self, Ty::RecvState, expected)),
            (Ty::SendOwnedResult(_), "Full" | "Closed") if args.len() == 1 => {
                Some(mk(self, Ty::SendOwnedResult, expected))
            }
            (Ty::RecvWaitResult(_), "Item") if args.len() == 1 => {
                Some(mk(self, Ty::RecvWaitResult, expected))
            }
            (Ty::SendWaitResult(_), "Closed" | "TimedOut" | "Cancelled") if args.len() == 1 => {
                Some(mk(self, Ty::SendWaitResult, expected))
            }
            (Ty::WaitEvent(_), "Message") if args.len() == 1 => {
                Some(mk(self, Ty::WaitEvent, expected))
            }
            (Ty::WaitEvent(_), "Visitor" | "Ready") if args.len() == 1 => {
                let elem = match expected.map(|e| self.tctx.resolve(e)) {
                    Some(Ty::WaitEvent(e)) => *e,
                    _ => self.tctx.fresh(InferKind::General),
                };
                let payload_ty = if method == "Visitor" {
                    Ty::BuiltinHandle(crate::ty::HandleKind::TcpStream)
                } else {
                    Ty::VecList(Box::new(Ty::Int(IntTy::Usize)))
                };
                let a = &args[0];
                let got = self.check_expr(&a.value, Some(&payload_ty));
                if !self.tctx.unify_coerce(&got, &payload_ty) {
                    self.type_mismatch(a.span, &payload_ty, &got);
                }
                self.mark_moved_if_non_copy(&a.value, &payload_ty);
                Some(Ty::WaitEvent(Box::new(elem)))
            }
            _ => {
                let _ = call_span;
                None
            }
        }
    }

}
