//! T13 (`extern "c"`, `Ptr<T>`, `MutPtr<T>`), T14 (`Secret<T>`), T20 (`stored`, `sql_check`),
//! and T21 (`embed("relative/path")`) semantic checks.

use std::collections::HashSet;
use std::path::{Component, Path};

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{DefId, HirCallArg, HirExprKind, HirId, HirModule};
use slime_syntax::ast::{ArgMode, Literal};

use crate::checker::{missing_argument, resolve_hir_type, Checker, ExternLend, FnSigInfo};
use crate::ty::{subst_ty, FloatTy, IntTy, Ty, TypeCtx};

/// Returns `true` if `ty` is or transitively contains a redacted `Secret<T>` value.
pub(super) fn contains_secret(hir: &HirModule, ty: &Ty) -> bool {
    let mut visited = HashSet::new();
    contains_secret_inner(hir, ty, &mut visited)
}

fn contains_secret_inner(hir: &HirModule, ty: &Ty, visited: &mut HashSet<DefId>) -> bool {
    match ty {
        Ty::Secret(_) => true,
        Ty::Option(t) | Ty::Array(t, _) | Ty::VecList(t) | Ty::Table(t) | Ty::Columns(t)
        | Ty::Set(t) | Ty::Slice(t) | Ty::View(t) | Ty::MutView(t) | Ty::Owned(t)
        | Ty::Shared(t) | Ty::Weak(t) | Ty::Box(t) | Ty::Chan(t) | Ty::Lock(t) | Ty::OnceLock(t)
        | Ty::RecvState(t) | Ty::SendOwnedResult(t) | Ty::RecvWaitResult(t) | Ty::SendWaitResult(t) | Ty::WaitEvent(t) => contains_secret_inner(hir, t, visited),
        Ty::Result(a, b) | Ty::Map(a, b) => {
            contains_secret_inner(hir, a, visited) || contains_secret_inner(hir, b, visited)
        }
        Ty::Tuple(ts) => ts.iter().any(|t| contains_secret_inner(hir, t, visited)),
        Ty::Named(did, args) => {
            if !visited.insert(*did) {
                return false;
            }
            let found = hir.structs.get(did).is_some_and(|s| {
                s.fields.iter().any(|f| {
                    contains_secret_inner(hir, &subst_ty(&resolve_hir_type(hir, &f.ty), args), visited)
                })
            }) || hir.enums.get(did).is_some_and(|e| {
                e.variants.iter().any(|v| match &v.kind {
                    slime_hir::HirVariantKind::Unit => false,
                    slime_hir::HirVariantKind::Tuple(ts) => ts
                        .iter()
                        .any(|t| contains_secret_inner(hir, &subst_ty(&resolve_hir_type(hir, t), args), visited)),
                    slime_hir::HirVariantKind::Struct(fs) => fs
                        .iter()
                        .any(|f| contains_secret_inner(hir, &subst_ty(&resolve_hir_type(hir, &f.ty), args), visited)),
                })
            });
            visited.remove(did);
            found || args.iter().any(|a| contains_secret_inner(hir, a, visited))
        }
        _ => false,
    }
}

/// Validates an `embed("relative/path")` string, returning the canonicalized path inside `root`.
pub fn validate_embed_path(raw: &str, root: Option<&Path>) -> Result<std::path::PathBuf, String> {
    if raw.is_empty() {
        return Err("embed path cannot be empty".to_owned());
    }
    let p = Path::new(raw);
    if p.is_absolute() {
        return Err(format!("embed path `{raw}` cannot be absolute"));
    }
    for comp in p.components() {
        if matches!(comp, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            return Err(format!("embed path `{raw}` cannot escape the package root with `..`"));
        }
    }
    let base = root
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .ok_or_else(|| "cannot resolve package root for `embed`".to_owned())?;
    let canon_base = std::fs::canonicalize(&base)
        .map_err(|e| format!("invalid package root `{}`: {e}", base.display()))?;
    let full = base.join(p);
    let canon_full = std::fs::canonicalize(&full)
        .map_err(|e| format!("cannot read embedded asset `{raw}`: {e}"))?;
    if !canon_full.starts_with(&canon_base) {
        return Err(format!("embed path `{raw}` escapes the package root via symlink"));
    }
    Ok(canon_full)
}

/// Extracts referenced column and `:param` identifiers from SQL statements for T20 checking.
pub(super) fn check_sql_columns(sql: &str, valid_cols: &[String]) -> Vec<String> {
    let mut referenced: Vec<String> = Vec::new();
    let cleaned = strip_sql_single_quoted(sql);
    let upper = cleaned.to_ascii_uppercase();

    // Multi-statement SQL tails are rejected during dev checking.
    let trimmed = cleaned.trim().trim_end_matches(';').trim();
    if trimmed.contains(';') {
        referenced.push(";".to_owned());
    }

    // SELECT <cols> FROM ...
    if let Some(sel_idx) = upper.find("SELECT ") {
        let after = &cleaned[sel_idx + 7..];
        let after_u = &upper[sel_idx + 7..];
        let end = after_u.find(" FROM ").unwrap_or(after.len());
        let mut seen_out = HashSet::new();
        for part in after[..end].split(',') {
            let trimmed_part = part.trim();
            let mut ws = trimmed_part.split_whitespace();
            let col = ws.next().unwrap_or("");
            if !col.is_empty()
                && col != "*"
                && col.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !matches!(
                    col.to_ascii_uppercase().as_str(),
                    "DISTINCT" | "COUNT" | "SUM" | "AVG" | "MIN" | "MAX" | "COALESCE" | "NULL" | "TRUE" | "FALSE"
                )
            {
                referenced.push(col.to_owned());
            }
            if let Some(alias) = ws.next().and_then(|kw| if kw.eq_ignore_ascii_case("AS") { ws.next() } else { None }) {
                if !seen_out.insert(alias.to_owned()) {
                    referenced.push(format!("duplicate:{alias}"));
                }
            }
        }
    }
    // INSERT INTO tbl (col1, col2) ...
    if let Some(ins_idx) = upper.find("INSERT INTO ") {
        let after = &cleaned[ins_idx + 12..];
        if let (Some(lp), Some(rp)) = (after.find('('), after.find(')')) {
            if rp > lp {
                let mut seen_ins = HashSet::new();
                for part in after[lp + 1..rp].split(',') {
                    let col = part.trim();
                    if !col.is_empty() && col.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                        if !seen_ins.insert(col.to_owned()) {
                            referenced.push(format!("duplicate:{col}"));
                        }
                        referenced.push(col.to_owned());
                    }
                }
            }
        }
    }
    // UPDATE tbl SET col = expr, ...
    if let Some(set_idx) = upper.find(" SET ") {
        let after = &cleaned[set_idx + 5..];
        let after_u = &upper[set_idx + 5..];
        let end = after_u.find(" WHERE ").unwrap_or(after.len());
        let mut seen_set = HashSet::new();
        for assign in after[..end].split(',') {
            if let Some((lhs, _)) = assign.split_once('=') {
                let col = lhs.trim();
                if !col.is_empty() && col.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    if !seen_set.insert(col.to_owned()) {
                        referenced.push(format!("duplicate:{col}"));
                    }
                    referenced.push(col.to_owned());
                }
            }
        }
    }
    // `:param` named parameters anywhere outside single-quoted literals.
    let bytes = cleaned.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b':' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            if end > start {
                referenced.push(cleaned[start..end].to_owned());
            }
            i = end;
        } else {
            i += 1;
        }
    }
    // WHERE <ident> <op> ... (already stripped of single-quoted SQL literals).
    if let Some(w_idx) = upper.find(" WHERE ") {
        let rest = &cleaned[w_idx + 7..];
        let tokens: Vec<&str> = rest
            .split(|c: char| c.is_whitespace() || matches!(c, '=' | '<' | '>' | '!' | ',' | ';' | '(' | ')'))
            .filter(|t| !t.is_empty())
            .collect();
        for tok in tokens {
            let up = tok.to_ascii_uppercase();
            if matches!(
                up.as_str(),
                "AND" | "OR" | "NOT" | "NULL" | "IS" | "IN" | "ORDER" | "GROUP" | "HAVING"
                    | "BY" | "LIMIT" | "OFFSET" | "ASC" | "DESC" | "TRUE" | "FALSE" | "LIKE"
                    | "BETWEEN" | "COUNT" | "SUM" | "AVG" | "MIN" | "MAX"
            ) {
                continue;
            }
            if tok.starts_with(':') || tok.starts_with('$') || tok.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            if tok == "?" {
                continue;
            }
            if tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                referenced.push(tok.to_owned());
            }
        }
    }

    referenced
        .into_iter()
        .filter(|c| c == ";" || c.starts_with("duplicate:") || !valid_cols.iter().any(|v| v == c))
        .collect()
}

fn strip_sql_single_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        if c == '\'' {
            if in_quote && chars.peek() == Some(&'\'') {
                let _ = chars.next();
            } else {
                in_quote = !in_quote;
                out.push(' ');
            }
        } else if in_quote {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

fn nearest_col<'a>(target: &str, candidates: &'a [String]) -> Option<&'a str> {
    candidates
        .iter()
        .map(|c| (c.as_str(), edit_dist(target, c)))
        .filter(|&(_, d)| d <= 3)
        .min_by_key(|&(_, d)| d)
        .map(|(c, _)| c)
}

fn edit_dist(a: &str, b: &str) -> usize {
    let ab: Vec<char> = a.chars().collect();
    let bb: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=bb.len()).collect();
    let mut cur = vec![0; bb.len() + 1];
    for (i, &ca) in ab.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in bb.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[bb.len()]
}

impl Checker<'_> {
    /// Emits `E0221` when `extern "c"` / `Ptr<T>` / `MutPtr<T>` is used in an untrusted package.
    pub(super) fn require_trusted_ffi(&mut self, what: &str, span: Span) {
        if self.hir.attrs.is_trusted || self.is_trusted {
            return;
        }
        self.diagnostics.push(
            Diagnostic::error(format!(
                "`{what}` is only permitted in `trusted = true` packages"
            ))
            .with_code("E0221")
            .with_primary(span, "untrusted FFI construct")
            .with_help("add `trusted = true` to `[package]` in `slime.toml` (or `@!trusted` for standalone modules)"),
        );
    }

    /// Reports `E0332` if the resolved output type contains a redacted `Secret<T>`.
    pub(super) fn reject_secret_output(&mut self, ty: &Ty, span: Span) -> bool {
        if contains_secret(self.hir, ty) {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "cannot print, log, or interpolate `Secret` value of type `{}`",
                    ty.display(self.hir)
                ))
                .with_code("E0332")
                .with_primary(span, "redacted secret cannot enter formatted output or logs")
                .with_help("call `.expose_secret()` explicitly only at the intended secret boundary"),
            );
            return true;
        }
        false
    }

    /// Checks `embed("relative/path")` (`T21`), rejecting absolute or escaping paths with `E0333`.
    pub(super) fn check_embed_call(&mut self, args: &[HirCallArg], call_span: Span) -> Ty {
        if args.len() != 1 {
            self.diagnostics.push(
                Diagnostic::error("`embed` expects 1 string literal path")
                    .with_code("E0309")
                    .with_primary(call_span, "expected `embed(\"relative/path\")`"),
            );
            return Ty::Slice(Box::new(Ty::Int(IntTy::U8)));
        }
        match &args[0].value.kind {
            HirExprKind::Literal(Literal::String(path) | Literal::RawString { value: path, .. }) => {
                let root = self.hir.source_roots.get(&args[0].span.file).or(self.embed_root.as_ref());
                let request = crate::EmbedRequest { root: root.cloned(), raw: path.clone() };
                let resolved = request.resolve();
                self.embed_requests.insert(request);
                if let Err(reason) = resolved {
                    self.diagnostics.push(
                        Diagnostic::error(reason)
                            .with_code("E0333")
                            .with_primary(args[0].span, "invalid embedded asset path"),
                    );
                }
            }
            _ => {
                self.diagnostics.push(
                    Diagnostic::error("`embed` path must be a compile-time string literal")
                        .with_code("E0333")
                        .with_primary(args[0].span, "expected string literal"),
                );
            }
        }
        Ty::Slice(Box::new(Ty::Int(IntTy::U8)))
    }

    /// Checks `sql_check.<T>("SELECT ...")` (`T20`) against struct `T`'s fields (`E0334`).
    pub(super) fn check_sql_check_call(
        &mut self,
        type_args: &[slime_hir::HirType],
        args: &[HirCallArg],
        call_span: Span,
    ) -> Ty {
        if type_args.len() != 1 || args.len() != 1 {
            self.diagnostics.push(
                Diagnostic::error("`sql_check` expects `sql_check.<T>(\"SELECT ...\")`")
                    .with_code("E0309")
                    .with_primary(call_span, "expected 1 type arg and 1 SQL string literal"),
            );
            return Ty::Str;
        }
        let schema_ty = self.lower_hir_type(&type_args[0]);
        let valid_cols: Vec<String> = match schema_ty {
            Ty::Named(did, _) => self
                .hir
                .structs
                .get(&did)
                .map(|s| s.fields.iter().map(|f| f.name.clone()).collect())
                .unwrap_or_default(),
            _ => {
                self.diagnostics.push(
                    Diagnostic::error("`sql_check.<T>` requires a struct type `T`")
                        .with_code("E0334")
                        .with_primary(type_args[0].span, "expected struct schema"),
                );
                return Ty::Str;
            }
        };
        match &args[0].value.kind {
            HirExprKind::Literal(Literal::String(sql) | Literal::RawString { value: sql, .. }) => {
                for bad in check_sql_columns(sql, &valid_cols) {
                    let mut diag = Diagnostic::error(format!(
                        "SQL references unknown column or parameter `{bad}` for schema `{}`",
                        schema_ty.display(self.hir)
                    ))
                    .with_code("E0334")
                    .with_primary(args[0].span, format!("unknown column `{bad}`"));
                    if let Some(hint) = nearest_col(&bad, &valid_cols) {
                        diag = diag.with_help(format!("did you mean `{hint}`?"));
                    }
                    self.diagnostics.push(diag);
                }
            }
            _ => {
                self.diagnostics.push(
                    Diagnostic::error("`sql_check` query must be a compile-time string literal")
                        .with_code("E0334")
                        .with_primary(args[0].span, "expected string literal"),
                );
            }
        }
        Ty::Str
    }

    /// Checks `extern "c"` declaration / call gating (`T13`).
    pub(super) fn check_extern_def(&mut self, did: DefId, span: Span) {
        if self.hir.def(did).is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn) {
            let name = self.hir.def(did).map_or("extern fn", |d| d.name.as_str()).to_owned();
            self.require_trusted_ffi(&format!("extern fn {name}"), span);
        }
    }

    // Check before lowering, which erases the distinction between u8,
    // u16 and u32 carriers and between read and mut extern slice arguments.
    pub(super) fn check_native_memory_signature(&mut self, f: &slime_hir::HirFn) {
        use slime_syntax::ast::ParamMode::{Mut, Read};
        let byte = Ty::Int(IntTy::U8);
        let address = Ty::Int(IntTy::Usize);
        let bytes = || Ty::Slice(Box::new(byte.clone()));
        let (parameters, result) = match f.name.as_str() {
            "slime_slice_address" => (vec![(Read, bytes())], address),
            "slime_mut_address" => (vec![(Mut, bytes())], address),
            "slime_load64" => (vec![(Read, bytes()), (Read, address)], Ty::Int(IntTy::U64)),
            "slime_eq_mask32" | "slime_lt_mask32" => (
                vec![(Read, bytes()), (Read, address), (Read, byte)],
                Ty::Int(IntTy::U32),
            ),
            "slime_peek8" => (vec![(Read, address)], byte),
            "slime_peek64" => (vec![(Read, address)], Ty::Int(IntTy::U64)),
            _ => return,
        };
        let Some(sig) = self.fn_sigs.get(&f.def_id) else { return };
        if sig.ret != result || sig.num_generics != 0
            || !sig.params.iter().map(|(_, mode, ty, _, _)| (mode, ty))
                .eq(parameters.iter().map(|(mode, ty)| (mode, ty)))
        {
            self.diagnostics.push(
                Diagnostic::error(format!("invalid native memory signature for `{}`", f.name))
                    .with_code("E0301")
                    .with_primary(f.span, "mismatched trusted byte-buffer declaration"),
            );
        }
    }

    /// Recursively rejects `Ptr<T>` / `MutPtr<T>` anywhere inside `ty` in untrusted packages (`E0221`).
    pub(super) fn check_ptr_ty_trusted(&mut self, ty: &Ty, span: Span) {
        match ty {
            Ty::Ptr(_) => self.require_trusted_ffi("Ptr<T>", span),
            Ty::MutPtr(_) => self.require_trusted_ffi("MutPtr<T>", span),
            Ty::Option(t)
            | Ty::Array(t, _)
            | Ty::Slice(t)
            | Ty::VecList(t)
            | Ty::Table(t)
            | Ty::Columns(t)
            | Ty::Set(t)
            | Ty::View(t)
            | Ty::MutView(t)
            | Ty::Owned(t)
            | Ty::Shared(t)
            | Ty::Weak(t)
            | Ty::Box(t)
            | Ty::Secret(t)
            | Ty::Chan(t)
            | Ty::RecvState(t)
            | Ty::SendOwnedResult(t)
            | Ty::RecvWaitResult(t)
            | Ty::SendWaitResult(t)
            | Ty::WaitEvent(t)
            | Ty::Lock(t) | Ty::OnceLock(t) => self.check_ptr_ty_trusted(t, span),
            Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) => {
                self.check_ptr_ty_trusted(a, span);
                self.check_ptr_ty_trusted(b, span);
            }
            Ty::Tuple(ts) | Ty::Named(_, ts) => {
                for t in ts {
                    self.check_ptr_ty_trusted(t, span);
                }
            }
            Ty::Fn { params, ret, .. } | Ty::Closure { params, ret, .. } => {
                for (_, p) in params {
                    self.check_ptr_ty_trusted(p, span);
                }
                self.check_ptr_ty_trusted(ret, span);
            }
            _ => {}
        }
    }

    /// Type-checks a call to a trusted `extern "c"` function, allowing scoped single-call
    /// buffer/slice/scalar lending into `Ptr<T>` and `MutPtr<T>` parameters.
    pub(super) fn check_extern_call_against_sig(
        &mut self,
        call_id: HirId,
        fn_name: &str,
        sig: &FnSigInfo,
        args: &[HirCallArg],
        call_span: Span,
    ) {
        let params = &sig.params;
        let mut pos_idx = 0usize;
        let mut satisfied = vec![false; params.len()];
        for arg in args {
            let slot = if let Some(ref label) = arg.label {
                params.iter().position(|(n, _, _, _, _)| n == label)
            } else {
                let s = pos_idx;
                pos_idx += 1;
                Some(s)
            };
            let Some(idx) = slot.filter(|&i| i < params.len()) else {
                let _ = self.check_expr(&arg.value, None);
                self.diagnostics.push(
                    Diagnostic::error(format!("unexpected argument passed to `{fn_name}`"))
                        .with_code("E0309")
                        .with_primary(arg.span, "no matching parameter"),
                );
                continue;
            };
            if satisfied[idx] {
                self.diagnostics.push(
                    Diagnostic::error(format!("parameter `{}` of `{fn_name}` was supplied more than once", params[idx].0))
                        .with_code("E0309")
                        .with_primary(arg.span, "duplicate call argument"),
                );
            }
            satisfied[idx] = true;
            let (ref pname, pmode, ref pty, _, _) = params[idx];
            if !matches!(self.tctx.resolve(pty), Ty::Ptr(_) | Ty::MutPtr(_)) {
                self.check_call_argument(arg, args, pmode, pty, Some((fn_name, pname)));
                continue;
            }
            let ptr_ty = self.tctx.resolve(pty);
            let mutable = matches!(ptr_ty, Ty::MutPtr(_));
            if mutable {
                self.mut_access_exprs.insert(arg.value.id);
            } else {
                self.borrowed_place_exprs.insert(arg.value.id);
            }
            let got = self.check_expr(&arg.value, None);
            let got_res = self.tctx.resolve(&got);
            if let Some(lend) = resolve_extern_lend(self.hir, &self.tctx, &ptr_ty, &got_res) {
                if mutable {
                    if arg.mode != ArgMode::Mut {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "parameter `{pname}` of `{fn_name}` is `MutPtr`; write `mut` at the call site"
                            ))
                            .with_code("E0406")
                            .with_primary(arg.span, "missing `mut` at call site"),
                        );
                    }
                    let writable_expr = match &arg.value.kind {
                        HirExprKind::MethodCall { base, method, args: margs, .. }
                            if method == "as_mut_slice" && margs.is_empty() =>
                        {
                            base.as_ref()
                        }
                        _ => &arg.value,
                    };
                    if let Some(root) = self.place_root_local(writable_expr) {
                        let root_ty = self.local_types.get(&root).map(|t| self.tctx.resolve(t));
                        if let Some(linfo) = self.hir.local(root) {
                            let is_read_view = matches!(root_ty, Some(Ty::View(_)));
                            let is_mut_view = matches!(root_ty, Some(Ty::MutView(_)));
                            if is_read_view || self.is_shared_view(writable_expr) || (!linfo.is_mut && !is_mut_view) {
                                let msg = if is_read_view {
                                    format!("cannot pass read-only view `{}` as `mut`", linfo.name)
                                } else {
                                    format!("cannot pass immutable binding `{}` as `mut`", linfo.name)
                                };
                                self.diagnostics.push(
                                    Diagnostic::error(msg)
                                        .with_code("E0405")
                                        .with_primary(arg.span, "binding is not mutable"),
                                );
                            }
                        }
                        let proj = self.expr_projected_fields(writable_expr);
                        self.invalidate_place_views(root, writable_expr, proj.as_deref(), arg.span);
                    } else {
                        self.diagnostics.push(
                            Diagnostic::error("mutable C pointer argument requires writable storage")
                                .with_code("E0405")
                                .with_primary(arg.span, "expected a mutable variable, buffer, or slice"),
                        );
                    }
                }
                self.extern_lends.insert((call_id, idx), lend);
            } else if !self.can_coerce_t10(&got, pty) && !self.tctx.unify_coerce(&got, pty) {
                self.type_mismatch(arg.span, pty, &got);
            }
        }
        for (i, (pname, _, _, has_default, _)) in params.iter().enumerate() {
            if !satisfied[i] && !*has_default {
                self.diagnostics.push(missing_argument(fn_name, pname, call_span));
            }
        }
    }
}

fn is_c_scalar(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Bool
            | Ty::Int(
                IntTy::I8
                    | IntTy::U8
                    | IntTy::I16
                    | IntTy::U16
                    | IntTy::I32
                    | IntTy::U32
                    | IntTy::I64
                    | IntTy::U64
                    | IntTy::Isize
                    | IntTy::Usize
            )
            | Ty::Float(FloatTy::F32 | FloatTy::F64)
    )
}

fn is_c_lend_type(
    hir: &HirModule,
    tctx: &TypeCtx,
    ty: &Ty,
    visiting: &mut std::collections::BTreeSet<DefId>,
) -> bool {
    let resolved = tctx.resolve(ty);
    if is_c_scalar(&resolved) {
        return true;
    }
    match resolved {
        Ty::Array(elem, _) => is_c_lend_type(hir, tctx, &elem, visiting),
        Ty::Named(did, args) => {
            if !visiting.insert(did) {
                return false;
            }
            let ok = hir.structs.get(&did).is_some_and(|st| {
                st.fields.iter().all(|f| {
                    let fty = crate::ty::subst_ty(&crate::resolve_hir_type(hir, &f.ty), &args);
                    is_c_lend_type(hir, tctx, &fty, visiting)
                })
            });
            visiting.remove(&did);
            ok
        }
        _ => false,
    }
}

fn c_elem_compat(ptr_inner: &Ty, elem: &Ty) -> bool {
    ptr_inner == elem
        || matches!(
            (ptr_inner, elem),
            (Ty::Int(IntTy::U8 | IntTy::I8), Ty::Int(IntTy::U8 | IntTy::I8))
        )
}

fn narrow_bits_for(ty: &Ty) -> Option<u32> {
    match ty {
        Ty::Int(IntTy::U8 | IntTy::I8) => Some(8),
        Ty::Int(IntTy::U16 | IntTy::I16) => Some(16),
        _ => None,
    }
}

fn is_signed_narrow(ty: &Ty) -> bool {
    matches!(ty, Ty::Int(IntTy::I8 | IntTy::I16))
}

fn resolve_extern_lend(
    hir: &HirModule,
    tctx: &TypeCtx,
    ptr_ty: &Ty,
    got: &Ty,
) -> Option<ExternLend> {
    let (mutable, raw_inner) = match ptr_ty {
        Ty::Ptr(t) => (false, t.as_ref()),
        Ty::MutPtr(t) => (true, t.as_ref()),
        _ => return None,
    };
    let inner = tctx.resolve(raw_inner);
    let mut visiting = std::collections::BTreeSet::new();
    let is_scalar = is_c_scalar(&inner);
    let is_struct = matches!(inner, Ty::Named(_, _))
        && is_c_lend_type(hir, tctx, &inner, &mut visiting);
    if !is_scalar && !is_struct {
        return None;
    }
    if matches!(got, Ty::Ptr(_) | Ty::MutPtr(_)) {
        return None;
    }
    let (is_read_view, bare) = match got {
        Ty::View(t) => (true, tctx.resolve(t)),
        Ty::MutView(t) => (false, tctx.resolve(t)),
        other => (false, other.clone()),
    };
    if mutable && is_read_view {
        return None;
    }
    match &bare {
        Ty::VecList(e) | Ty::Slice(e) | Ty::Array(e, _) => {
            let elem = tctx.resolve(e);
            if c_elem_compat(&inner, &elem)
                && (is_scalar && is_c_scalar(&elem) || is_struct && elem == inner)
            {
                return Some(ExternLend::Slice {
                    mutable,
                    narrow_bits: if is_scalar { narrow_bits_for(&elem) } else { None },
                    signed: is_scalar && is_signed_narrow(&elem),
                    elem,
                });
            }
            None
        }
        Ty::String if matches!(inner, Ty::Int(IntTy::U8 | IntTy::I8)) => Some(ExternLend::Slice {
            mutable,
            elem: Ty::Int(IntTy::U8),
            narrow_bits: Some(8),
            signed: false,
        }),
        Ty::Str if !mutable && matches!(inner, Ty::Int(IntTy::U8 | IntTy::I8)) => {
            Some(ExternLend::Slice {
                mutable: false,
                elem: Ty::Int(IntTy::U8),
                narrow_bits: Some(8),
                signed: false,
            })
        }
        other if is_scalar && is_c_scalar(other) && c_elem_compat(&inner, other) => {
            Some(ExternLend::ScalarRef {
                mutable,
                narrow_bits: narrow_bits_for(&inner),
                signed: is_signed_narrow(&inner),
                elem: inner,
            })
        }
        other if is_struct && *other == inner => Some(ExternLend::ScalarRef {
            mutable,
            narrow_bits: None,
            signed: false,
            elem: inner,
        }),
        _ => None,
    }
}
