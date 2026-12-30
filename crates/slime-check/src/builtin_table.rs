//! Evaluates built-in operation signatures generated from `contracts/v007_ops.toml`.
use super::*;
use slime_diagnostics::builtins::{find_entry, BuiltinEntry, BuiltinKind};

/// Bound type variables extracted from a built-in receiver type.
pub(super) struct RecvBindings<'a> {
    pub(super) self_ty: &'a Ty,
    pub(super) t: Option<&'a Ty>,
    pub(super) e: Option<&'a Ty>,
    pub(super) k: Option<&'a Ty>,
    pub(super) v: Option<&'a Ty>,
}

impl<'a> RecvBindings<'a> {
    pub(super) fn for_option(self_ty: &'a Ty, inner: &'a Ty) -> Self {
        Self { self_ty, t: Some(inner), e: None, k: None, v: None }
    }

    pub(super) fn for_result(self_ty: &'a Ty, ok: &'a Ty, err: &'a Ty) -> Self {
        Self { self_ty, t: Some(ok), e: Some(err), k: None, v: None }
    }

    pub(super) fn plain(self_ty: &'a Ty) -> Self {
        Self { self_ty, t: None, e: None, k: None, v: None }
    }
}

fn split_top_level(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let piece = s[start..idx].trim();
                if !piece.is_empty() {
                    parts.push(piece);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn split_pair(s: &str) -> Option<(&str, &str)> {
    let parts = split_top_level(s);
    if parts.len() == 2 {
        Some((parts[0], parts[1]))
    } else {
        None
    }
}

impl Checker<'_> {
    /// Resolves a declarative contract type expression into a semantic [`Ty`].
    pub(super) fn resolve_builtin_spec_ty(&self, spec: &str, b: &RecvBindings<'_>) -> Option<Ty> {
        let s = spec.trim();
        if let Some(inner) = s.strip_prefix("OptRead(").and_then(|u| u.strip_suffix(')')) {
            let elem = self.resolve_builtin_spec_ty(inner, b)?;
            let resolved = self.tctx.zonk(&elem, true);
            return if !matches!(resolved, Ty::Infer(_) | Ty::TypeParam(..)) && !resolved.is_copy(self.hir) {
                Some(Ty::Option(Box::new(Ty::View(Box::new(elem)))))
            } else {
                Some(Ty::Option(Box::new(elem)))
            };
        }
        if let Some(inner) = s.strip_prefix("Option<").and_then(|u| u.strip_suffix('>')) {
            return Some(Ty::Option(Box::new(self.resolve_builtin_spec_ty(inner, b)?)));
        }
        if let Some(inner) = s.strip_prefix("Result<").and_then(|u| u.strip_suffix('>')) {
            let (ok, err) = split_pair(inner)?;
            return Some(Ty::Result(
                Box::new(self.resolve_builtin_spec_ty(ok, b)?),
                Box::new(self.resolve_builtin_spec_ty(err, b)?),
            ));
        }
        if let Some(inner) = s.strip_prefix("Vec<").and_then(|u| u.strip_suffix('>')) {
            return Some(Ty::VecList(Box::new(self.resolve_builtin_spec_ty(inner, b)?)));
        }
        if let Some(inner) = s.strip_prefix("Slice<").and_then(|u| u.strip_suffix('>')) {
            return Some(Ty::Slice(Box::new(self.resolve_builtin_spec_ty(inner, b)?)));
        }
        if let Some(inner) = s.strip_prefix('[').and_then(|u| u.strip_suffix(']')) {
            return Some(Ty::Slice(Box::new(self.resolve_builtin_spec_ty(inner, b)?)));
        }
        if let Some(inner) = s.strip_prefix("View<").and_then(|u| u.strip_suffix('>')) {
            return Some(Ty::View(Box::new(self.resolve_builtin_spec_ty(inner, b)?)));
        }
        if let Some(inner) = s.strip_prefix("MutView<").and_then(|u| u.strip_suffix('>')) {
            return Some(Ty::MutView(Box::new(self.resolve_builtin_spec_ty(inner, b)?)));
        }
        if let Some(inner) = s.strip_prefix("Id<").and_then(|u| u.strip_suffix('>')) {
            return Some(Ty::Id(Box::new(self.resolve_builtin_spec_ty(inner, b)?)));
        }
        if let Some(inner) = s.strip_prefix("Tuple<").and_then(|u| u.strip_suffix('>')) {
            let (a, c) = split_pair(inner)?;
            return Some(Ty::Tuple(vec![
                self.resolve_builtin_spec_ty(a, b)?,
                self.resolve_builtin_spec_ty(c, b)?,
            ]));
        }
        if let Some(inner) = s.strip_prefix('(').and_then(|u| u.strip_suffix(')')) {
            if inner.is_empty() {
                return Some(Ty::Unit);
            }
            let (a, c) = split_pair(inner)?;
            return Some(Ty::Tuple(vec![
                self.resolve_builtin_spec_ty(a, b)?,
                self.resolve_builtin_spec_ty(c, b)?,
            ]));
        }
        if let Some(rest) = s.strip_prefix("Fn(") {
            let (params_str, ret_str) = rest.split_once(")->")?;
            let mut params = Vec::new();
            for p in split_top_level(params_str) {
                let (mode, ty_str) = if let Some(m) = p.strip_prefix("mut ") {
                    (ParamMode::Mut, m)
                } else {
                    (ParamMode::Read, p)
                };
                params.push((mode, self.resolve_builtin_spec_ty(ty_str, b)?));
            }
            return Some(Ty::Fn {
                params,
                ret: Box::new(self.resolve_builtin_spec_ty(ret_str, b)?),
                needs: Vec::new(),
            });
        }
        Some(match s {
            "Unit" | "()" => Ty::Unit,
            "Bool" | "bool" => Ty::Bool,
            "Char" | "char" => Ty::Char,
            "Str" | "str" => Ty::Str,
            "String" => Ty::String,
            "I8" | "i8" => Ty::Int(IntTy::I8),
            "I16" | "i16" => Ty::Int(IntTy::I16),
            "I32" | "i32" => Ty::Int(IntTy::I32),
            "I64" | "i64" => Ty::Int(IntTy::I64),
            "I128" | "i128" => Ty::Int(IntTy::I128),
            "Isize" | "isize" => Ty::Int(IntTy::Isize),
            "U8" | "u8" => Ty::Int(IntTy::U8),
            "U16" | "u16" => Ty::Int(IntTy::U16),
            "U32" | "u32" => Ty::Int(IntTy::U32),
            "U64" | "u64" => Ty::Int(IntTy::U64),
            "U128" | "u128" => Ty::Int(IntTy::U128),
            "Usize" | "usize" => Ty::Int(IntTy::Usize),
            "Decimal" => Ty::Decimal,
            "BigInt" => Ty::BigInt,
            "F16" | "f16" => Ty::Float(FloatTy::F16),
            "Bf16" | "bf16" => Ty::Float(FloatTy::Bf16),
            "F32" | "f32" => Ty::Float(FloatTy::F32),
            "F64" | "f64" => Ty::Float(FloatTy::F64),
            "Self" => b.self_ty.clone(),
            "T" => b.t?.clone(),
            "E" => b.e?.clone(),
            "K" => b.k?.clone(),
            "V" => b.v?.clone(),
            "IoError" => Ty::IoError,
            "DbError" => Ty::DbError,
            "FmtError" => Ty::FmtError,
            "CapacityError" => Ty::CapacityError,
            "TapeError" => Ty::TapeError,
            "HistoryError" => Ty::HistoryError,
            "CheckError" => Ty::CheckError,
            "FsMeta" => Ty::FsMeta,
            "SockAddr" => Ty::SockAddr,
            "TableStats" => Ty::TableStats,
            "StrSpan" => Ty::StrSpan,
            "ByteSpan" => Ty::ByteSpan,
            "StrSpan64" => Ty::StrSpan64,
            "File" => Ty::BuiltinHandle(crate::ty::HandleKind::File),
            "TcpListener" => Ty::BuiltinHandle(crate::ty::HandleKind::TcpListener),
            "TcpStream" => Ty::BuiltinHandle(crate::ty::HandleKind::TcpStream),
            "DbConn" => Ty::BuiltinHandle(crate::ty::HandleKind::DbConn),
            "DbStmt" => Ty::BuiltinHandle(crate::ty::HandleKind::DbStmt),
            "DbTx" => Ty::BuiltinHandle(crate::ty::HandleKind::DbTx),
            "DbRows" => Ty::BuiltinHandle(crate::ty::HandleKind::DbRows),
            "HttpReq" => Ty::BuiltinHandle(crate::ty::HandleKind::HttpReq),
            "WsSession" => Ty::BuiltinHandle(crate::ty::HandleKind::WsSession),
            "WsFrame" => Ty::BuiltinHandle(crate::ty::HandleKind::WsFrame),
            "TlsServerCtx" => Ty::BuiltinHandle(crate::ty::HandleKind::TlsServerCtx),
            "TlsClientCtx" => Ty::BuiltinHandle(crate::ty::HandleKind::TlsClientCtx),
            "TlsStream" => Ty::BuiltinHandle(crate::ty::HandleKind::TlsStream),
            "DesktopWindow" => Ty::BuiltinHandle(crate::ty::HandleKind::DesktopWindow),
            "PickedFile" => Ty::BuiltinHandle(crate::ty::HandleKind::PickedFile),
            "vec2" => Ty::Vec(VecElem::F32, 2),
            "vec3" => Ty::Vec(VecElem::F32, 3),
            "vec4" => Ty::Vec(VecElem::F32, 4),
            _ => return None,
        })
    }

    pub(super) fn check_builtin_entry(
        &mut self,
        entry: &'static BuiltinEntry,
        bindings: &RecvBindings<'_>,
        args: &[HirCallArg],
        strict_arity: bool,
        call_span: Span,
    ) -> Option<Ty> {
        if strict_arity && (args.len() < entry.min_args || args.len() > entry.max_args) {
            let label = if entry.min_args == entry.max_args {
                format!("{} expects {} argument(s)", entry.method, entry.min_args)
            } else {
                format!(
                    "{} expects {}..={} argument(s)",
                    entry.method, entry.min_args, entry.max_args
                )
            };
            self.diagnostics.push(
                Diagnostic::error(label)
                    .with_code("E0309")
                    .with_primary(call_span, "incorrect argument count"),
            );
        }
        for (idx, arg) in args.iter().enumerate() {
            // Input accepts qualified user keys as well as the app shell's
            // built-in unit keys. Only an actual key in argument zero has
            // the shell's u16 representation. All other shorthands still
            // go through normal enum and payload checking.
            if idx == 0 && entry.receiver == "Input"
                && matches!(entry.method, "pressed" | "held" | "released")
                && matches!(&arg.value.kind, HirExprKind::EnumShorthand { name, args: None }
                    if crate::ty::input_key_code(name).is_some())
            {
                self.expr_types.insert(arg.value.id, Ty::Int(IntTy::U16));
                continue;
            }
            let expected = entry
                .params
                .get(idx)
                .and_then(|spec| self.resolve_builtin_spec_ty(spec, bindings));
            let got = self.check_expr(&arg.value, expected.as_ref());
            if strict_arity {
                if let Some(ref want) = expected {
                    if !self.tctx.unify_coerce(&got, want) {
                        self.type_mismatch(arg.span, want, &got);
                    }
                }
            }
        }
        self.resolve_builtin_spec_ty(entry.returns, bindings)
    }

    pub(super) fn contains_handle_ty(ty: &Ty) -> bool {
        match ty {
            Ty::BuiltinHandle(_) => true,
            Ty::Result(ok, err) => Self::contains_handle_ty(ok) || Self::contains_handle_ty(err),
            Ty::Option(inner) => Self::contains_handle_ty(inner),
            Ty::Tuple(items) => items.iter().any(Self::contains_handle_ty),
            _ => false,
        }
    }

    pub(super) fn check_table_method(
        &mut self,
        recv: &Ty,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Option<Ty> {
        let inner_recv = match recv {
            Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
            other => other,
        };
        match inner_recv {
            Ty::Option(inner) => {
                let entry = find_entry("Option", method, BuiltinKind::Method)?;
                if entry.max_args == 0 && !args.is_empty() {
                    return None;
                }
                let bindings = RecvBindings::for_option(inner_recv, inner);
                let strict = entry.method == "as_view";
                self.check_builtin_entry(entry, &bindings, args, strict, call_span)
            }
            Ty::Result(ok, err) => {
                let entry = find_entry("Result", method, BuiltinKind::Method)?;
                if entry.max_args == 0 && !args.is_empty() {
                    return None;
                }
                let bindings = RecvBindings::for_result(inner_recv, ok, err);
                self.check_builtin_entry(entry, &bindings, args, false, call_span)
            }
            Ty::Bool if method == "to_u32" && args.is_empty() => {
                let entry = find_entry("bool", method, BuiltinKind::Method)?;
                self.check_builtin_entry(entry, &RecvBindings::plain(inner_recv), args, true, call_span)
            }
            Ty::Char if method == "to_u32" && args.is_empty() => {
                let entry = find_entry("char", method, BuiltinKind::Method)?;
                self.check_builtin_entry(entry, &RecvBindings::plain(inner_recv), args, true, call_span)
            }
            Ty::SockAddr => {
                let entry = find_entry("SockAddr", method, BuiltinKind::Method)?;
                self.check_builtin_entry(entry, &RecvBindings::plain(inner_recv), args, true, call_span)
            }
            Ty::FsMeta => {
                let entry = find_entry("FsMeta", method, BuiltinKind::Method)?;
                self.check_builtin_entry(entry, &RecvBindings::plain(inner_recv), args, true, call_span)
            }
            _ => None,
        }
    }

    pub(super) fn check_table_cap_call(
        &mut self,
        cap_name: &str,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Option<Ty> {
        let entry = find_entry(cap_name, method, BuiltinKind::Cap)?;
        let ret = if cap_name == "Console" && method == "eprintln" {
            if args.len() != entry.min_args {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`{cap_name}.{method}` expects {} argument(s), found {}",
                        entry.min_args,
                        args.len()
                    ))
                    .with_code("E0309")
                    .with_primary(call_span, "incorrect argument count"),
                );
            }
            if let Some(a) = args.first() {
                let got = self.check_expr(&a.value, Some(&Ty::Str));
                let resolved = self.tctx.zonk(&got, true);
                self.reject_secret_output(&resolved, a.span);
                if !self.tctx.unify_coerce(&got, &Ty::Str) {
                    self.type_mismatch(a.span, &Ty::Str, &got);
                }
            }
            Ty::Unit
        } else {
            let dummy = Ty::Capability(cap_name.to_owned());
            let bindings = RecvBindings::plain(&dummy);
            let ret = self.check_builtin_entry(entry, &bindings, args, true, call_span)?;
            if Self::contains_handle_ty(&ret) {
                self.module_has_linear = true;
            }
            ret
        };
        Some(ret)
    }

    pub(super) fn check_table_handle_method(
        &mut self,
        hk: crate::ty::HandleKind,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Option<Ty> {
        let entry = find_entry(hk.name(), method, BuiltinKind::Handle)?;
        if args.len() < entry.min_args || args.len() > entry.max_args {
            return None;
        }
        let dummy = Ty::BuiltinHandle(hk);
        let bindings = RecvBindings::plain(&dummy);
        let ret = self.check_builtin_entry(entry, &bindings, args, true, call_span)?;
        if matches!(
            (hk, method),
            (crate::ty::HandleKind::TlsServerCtx, "accept")
                | (crate::ty::HandleKind::TlsClientCtx, "connect")
        ) {
            if let Some(a) = args.first() {
                self.mark_moved_if_non_copy(
                    &a.value,
                    &Ty::BuiltinHandle(crate::ty::HandleKind::TcpStream),
                );
            }
        }
        Some(ret)
    }
}
