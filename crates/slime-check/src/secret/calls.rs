//! Call, method, capability, IO, and interprocedural summary checks for `Secret<T>`.

use slime_diagnostics::Span;
use slime_hir::{BuiltinSym, DefId, HirCallArg, HirExpr, HirExprKind, Resolution};

use crate::ty::{HandleKind, Ty};

use super::analyzer::Analyzer;
use super::{
    cap_prefix_name, is_recording_or_io_cap, place_root_and_field, place_root_local, FnSummary,
    SinkInfo, Taint,
};

impl Analyzer<'_> {
    pub(super) fn eval_call(&mut self, call_span: Span, callee: &HirExpr, args: &[HirCallArg]) -> Taint {
        // Check capability calls such as Record.emit(...), Trace.event(...), Log.info(...),
        // Replay.*, Store.*, Audit.*, Fs.*, Net.*, Db.*
        if let HirExprKind::Field { base, field, .. } = &callee.kind {
            if let Some(cap) = cap_prefix_name(base) {
                let arg_taints: Vec<Taint> = args.iter().map(|a| self.eval_expr(&a.value)).collect();
                if is_recording_or_io_cap(cap) {
                    for (a, &t) in args.iter().zip(&arg_taints) {
                        if t.any() {
                            self.emit(SinkInfo {
                                code: "E0338",
                                message: format!(
                                    "cannot pass secret value to `{cap}.{field}` (secrets must not be recorded, logged, or sent to I/O)"
                                ),
                                label: "secret value sent to recording/IO sink",
                                help: "remove the secret from recording/logging/I/O or encrypt it before transmission",
                                span: a.span,
                            });
                        }
                    }
                }
                return Taint::PUBLIC;
            }
            // Also check static type methods like `Secret.new(...)`, `Secret.declassify_ct_bit(...)`,
            // and `Secret.declassify_ciphertext(...)` invoked as `Call(Field(...))`.
            if let Some(Ty::TypeRef(inner)) = self.expr_ty(base.id) {
                if matches!(inner.as_ref(), Ty::Secret(_)) {
                    if field == "new" {
                        for a in args {
                            let _ = self.eval_expr(&a.value);
                        }
                        return Taint::DIRECT;
                    }
                    if field == "declassify_ct_bit" {
                        return self.eval_declassify_ct_bit(call_span, args);
                    }
                    if field == "declassify_ciphertext" {
                        return self.eval_declassify_ciphertext(call_span, args);
                    }
                }
            }
        }

        let arg_taints: Vec<Taint> = args.iter().map(|a| self.eval_expr(&a.value)).collect();

        // Check direct function calls via DefId (and handle extern "c" + enum/tuple-struct constructors).
        if let HirExprKind::Path {
            res: Resolution::Def(fid),
            ..
        } = &callee.kind
        {
            if self.hir.def(*fid).is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn) {
                let name = self
                    .hir
                    .fns
                    .get(fid)
                    .map(|f| f.name.as_str())
                    .unwrap_or("extern");
                for (a, &t) in args.iter().zip(&arg_taints) {
                    if t.any() {
                        self.emit(SinkInfo {
                            code: "E0336",
                            message: format!(
                                "cannot pass secret value to `extern \"c\"` function `{name}` whose constant-time behavior cannot be checked"
                            ),
                            label: "secret passed to unchecked extern function",
                            help: "keep secret handling inside checked constant-time Slime code or audited `std/crypto` wrappers",
                            span: a.span,
                        });
                    }
                }
                return Taint::PUBLIC;
            }
            if let Some(summary) = self.summaries.get(fid).cloned() {
                let name = self
                    .hir
                    .fns
                    .get(fid)
                    .map(|f| f.name.as_str())
                    .unwrap_or("callee");
                return self.apply_summary(call_span, name, &summary, args, &arg_taints);
            }
            if self.hir.def(*fid).is_some_and(|d| {
                matches!(
                    d.kind,
                    slime_hir::DefKind::Variant | slime_hir::DefKind::Struct
                )
            }) {
                let mut out = Taint::PUBLIC;
                for (a, &t) in args.iter().zip(&arg_taints) {
                    if matches!(self.expr_ty(a.value.id), Some(Ty::Secret(_))) {
                        out = out.join(Taint::CONTAINS);
                    } else {
                        out = out.join(t);
                    }
                }
                return out;
            }
        }

        // Check local closure invocation.
        if let HirExprKind::Path {
            res: Resolution::Local(loc),
            ..
        } = &callee.kind
        {
            if let Some(closure) = self.closures.get(loc).cloned() {
                let saved_locals = self.locals.clone();
                let saved_fields = self.field_taint.clone();
                let saved_types = self.local_types.clone();
                for (k, v) in closure.captured_locals {
                    let entry = self.locals.entry(k).or_default();
                    *entry = entry.join(v);
                }
                self.branch_depth += 1;
                for ((_, p, _), &at) in closure.params.iter().zip(&arg_taints) {
                    self.bind_pattern(p, at);
                }
                let t = self.eval_expr(&closure.body);
                self.branch_depth -= 1;
                self.restore_after_closure(saved_locals, saved_fields, saved_types);
                return t;
            }
        }

        // Unchecked indirect function-pointer call with a direct secret argument.
        let callee_is_builtin_output = matches!(
            &callee.kind,
            HirExprKind::Path {
                res: Resolution::Builtin(
                    BuiltinSym::FnPrint | BuiltinSym::FnPrintln | BuiltinSym::FnDbg
                ),
                ..
            }
        );
        if callee_is_builtin_output {
            // Unexposed Secret<T> is already rejected with E0332 in t13_t14_t20_t21.rs;
            // explicit `.expose_secret()` stays permitted here for t14b_cli_record_e2e.rs.
            return Taint::PUBLIC;
        }
        let callee_is_known_builtin = matches!(
            &callee.kind,
            HirExprKind::Path {
                res: Resolution::Builtin(_),
                ..
            }
        );
        if !callee_is_known_builtin {
            for (a, &t) in args.iter().zip(&arg_taints) {
                if t.direct {
                    self.emit(SinkInfo {
                        code: "E0336",
                        message: "cannot pass secret value to an indirect function pointer whose constant-time behavior cannot be checked".to_owned(),
                        label: "secret passed to unchecked indirect callee",
                        help: "call a statically known constant-time function directly",
                        span: a.span,
                    });
                }
            }
        }
        Taint::PUBLIC
    }

    pub(super) fn eval_method_call(
        &mut self,
        call_span: Span,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
    ) -> Taint {
        let base_taint = self.eval_expr(base);
        let arg_taints: Vec<Taint> = args.iter().map(|a| self.eval_expr(&a.value)).collect();
        let base_ty = self.expr_ty(base.id).cloned();

        // Capability calls parsed as `MethodCall` (e.g., `Record.emit(x)`).
        if let Some(cap) = cap_prefix_name(base) {
            if is_recording_or_io_cap(cap) {
                for (a, &t) in args.iter().zip(&arg_taints) {
                    if t.any() {
                        self.emit(SinkInfo {
                            code: "E0338",
                            message: format!(
                                "cannot pass secret value to `{cap}.{method}` (secrets must not be recorded, logged, or sent to I/O)"
                            ),
                            label: "secret value sent to recording/IO sink",
                            help: "remove the secret from recording/logging/I/O or encrypt it before transmission",
                            span: a.span,
                        });
                    }
                }
                return Taint::PUBLIC;
            }
        }

        // `Secret.new(v)`, `Secret.declassify_ct_bit(v)`, `Secret.declassify_ciphertext(buf)`,
        // and `.expose_secret()`
        if matches!(&base_ty, Some(Ty::TypeRef(inner)) if matches!(inner.as_ref(), Ty::Secret(_))) {
            if method == "new" {
                return Taint::DIRECT;
            }
            if method == "declassify_ct_bit" {
                return self.eval_declassify_ct_bit(call_span, args);
            }
            if method == "declassify_ciphertext" {
                return self.eval_declassify_ciphertext(call_span, args);
            }
        }
        if matches!(&base_ty, Some(Ty::Secret(_))) && method == "expose_secret" {
            return Taint::DIRECT;
        }

        // IO / DB handle sinks.
        if let Some(Ty::BuiltinHandle(hk)) = &base_ty {
            let is_plaintext_sink = matches!(
                hk,
                HandleKind::File
                    | HandleKind::TcpStream
                    | HandleKind::DbConn
                    | HandleKind::DbStmt
                    | HandleKind::DbTx
                    | HandleKind::HttpReq
                    | HandleKind::WsSession
            );
            let is_any_io_sink = is_plaintext_sink || matches!(hk, HandleKind::TlsStream);
            if is_any_io_sink
                && matches!(
                    method,
                    "write" | "write_all" | "send" | "send_text" | "send_bytes" | "exec" | "query" | "bind" | "prepare" | "respond"
                )
            {
                for (a, &t) in args.iter().zip(&arg_taints) {
                    let bad = if is_plaintext_sink {
                        t.any()
                    } else {
                        // On TLS streams, reject unexposed Secret<T> directly; allow intentionally exposed bytes.
                        self.ty_taint(a.value.id).contains
                    };
                    if bad {
                        self.emit(SinkInfo {
                            code: "E0338",
                            message: format!(
                                "cannot write secret value via `{}.{method}`",
                                hk.name()
                            ),
                            label: "secret value sent to recording/IO sink",
                            help: "encrypt secrets with `std/crypto` AEAD before writing to storage or plaintext streams",
                            span: a.span,
                        });
                    }
                }
                return Taint::PUBLIC;
            }
        }

        // Map/Set key lookup & insertion sinks (cache/hash timing).
        if matches!(&base_ty, Some(Ty::Map(_, _)))
            && matches!(method, "get" | "get_mut" | "contains_key" | "insert" | "remove" | "entry")
        {
            if let Some((a, &kt)) = args.first().zip(arg_taints.first()) {
                if kt.any() {
                    self.emit(SinkInfo {
                        code: "E0337",
                        message: format!("cannot pass secret key to `Map.{method}` (hash lookups leak key timing)"),
                        label: "secret used as Map lookup/insert key",
                        help: "avoid indexing `Map` by secrets; scan fixed entries with constant-time selection",
                        span: a.span,
                    });
                }
            }
            return base_taint
                .join(arg_taints.get(1).copied().unwrap_or(Taint::PUBLIC));
        }
        if matches!(&base_ty, Some(Ty::Set(_)))
            && matches!(method, "contains" | "insert" | "remove")
        {
            if let Some((a, &kt)) = args.first().zip(arg_taints.first()) {
                if kt.any() {
                    self.emit(SinkInfo {
                        code: "E0337",
                        message: format!("cannot pass secret value to `Set.{method}` (hash lookups leak key timing)"),
                        label: "secret used as Set lookup/insert key",
                        help: "avoid storing or probing secrets in `Set`",
                        span: a.span,
                    });
                }
            }
            return Taint::PUBLIC;
        }

        // Indexing / slicing methods on slices, Vec, Array, Table, String, str.
        if matches!(method, "get" | "get_mut" | "set" | "slice" | "split_at" | "swap" | "remove" | "insert" | "insert_str")
            && matches!(
                &base_ty,
                Some(
                    Ty::Slice(_)
                        | Ty::VecList(_)
                        | Ty::Array(_, _)
                        | Ty::Table(_)
                        | Ty::Columns(_)
                        | Ty::View(_)
                        | Ty::MutView(_)
                        | Ty::String
                        | Ty::Str
                )
            )
        {
            let index_count = if matches!(method, "set" | "insert" | "insert_str") { 1 } else { args.len() };
            for (a, &t) in args.iter().zip(&arg_taints).take(index_count) {
                if t.any() {
                    self.emit(SinkInfo {
                        code: "E0337",
                        message: format!("cannot pass secret index/bound to `.{method}`"),
                        label: "secret-dependent index or slice bound",
                        help: "scan the full buffer with branchless `ct_select` instead of indexing by a secret",
                        span: a.span,
                    });
                }
            }
            if matches!(method, "set" | "insert" | "insert_str") {
                if let (Some(root), Some(&vt)) = (place_root_local(base), arg_taints.get(1)) {
                    if vt.any() {
                        if matches!(&base_ty, Some(Ty::String)) {
                            let le = self.locals.entry(root).or_default();
                            *le = le.join(vt);
                        } else {
                            let fe = self.field_taint.entry((root, "[]".to_owned())).or_default();
                            *fe = fe.join(vt);
                            let le = self.locals.entry(root).or_default();
                            *le = le.join(Taint::CONTAINS);
                        }
                    }
                }
            }
            return base_taint;
        }

        // Mutating collection/string methods propagate taint into elements or whole String.
        if matches!(
            method,
            "push" | "push_str" | "push_char" | "push_back" | "push_front" | "fill" | "extend" | "extend_from_slice" | "append" | "resize"
        ) && matches!(
            &base_ty,
            Some(Ty::String | Ty::VecList(_) | Ty::Slice(_) | Ty::Array(_, _) | Ty::Table(_) | Ty::Columns(_))
        ) {
            let mut elem_t = Taint::PUBLIC;
            for &t in &arg_taints {
                elem_t = elem_t.join(t);
            }
            if let Some(root) = place_root_local(base) {
                if elem_t.any() {
                    if matches!(&base_ty, Some(Ty::String)) {
                        let le = self.locals.entry(root).or_default();
                        *le = le.join(elem_t);
                    } else {
                        let fe = self.field_taint.entry((root, "[]".to_owned())).or_default();
                        *fe = fe.join(elem_t);
                        let le = self.locals.entry(root).or_default();
                        *le = le.join(Taint::CONTAINS);
                    }
                }
            }
            return Taint::PUBLIC;
        }

        // Option / Result methods that branch on the discriminant of a directly tainted value.
        if matches!(&base_ty, Some(Ty::Option(_) | Ty::Result(_, _)))
            && matches!(
                method,
                "unwrap"
                    | "expect"
                    | "unwrap_or"
                    | "unwrap_or_else"
                    | "unwrap_or_default"
                    | "is_some"
                    | "is_none"
                    | "is_ok"
                    | "is_err"
                    | "ok"
                    | "err"
                    | "map"
                    | "and_then"
                    | "or_else"
                    | "filter"
                    | "flatten"
                    | "transpose"
            )
        {
            if base_taint.direct {
                self.emit(SinkInfo {
                    code: "E0336",
                    message: format!(
                        "method `.{method}` branches on a secret `Option`/`Result` value"
                    ),
                    label: "secret-dependent branch via Option/Result method",
                    help: "handle secret presence/results with branchless masking instead of `.unwrap*`/`.is_*`/combinators",
                    span: call_span,
                });
            }
            let mut out = base_taint;
            for &t in &arg_taints {
                out = out.join(t);
            }
            return out;
        }

        // Early-exit comparison/search methods.
        if matches!(
            method,
            "starts_with" | "ends_with" | "contains" | "find" | "index_of" | "eq_ignore_ascii_case" | "cmp" | "binary_search"
        ) && !matches!(&base_ty, Some(Ty::Set(_) | Ty::Map(_, _)))
        {
            let any_arg = arg_taints.iter().any(|t| t.any());
            if base_taint.any() || any_arg {
                self.emit(SinkInfo {
                    code: "E0335",
                    message: format!("method `.{method}` can exit early on secret data and leak timing"),
                    label: "non-constant-time comparison/search on secret",
                    help: "use constant-time equality (`ct_eq_16`, `ct_eq_32`, or `ct_eq_bytes` from `std/crypto`)",
                    span: call_span,
                });
                return Taint::DIRECT;
            }
            return Taint::PUBLIC;
        }

        // Variable-time integer div/rem and shift/rotate methods.
        if matches!(
            method,
            "div" | "rem" | "div_euclid" | "rem_euclid" | "wrapping_div" | "wrapping_rem" | "checked_div" | "checked_rem" | "saturating_div"
        ) {
            if base_taint.direct || arg_taints.iter().any(|t| t.direct) {
                self.emit(SinkInfo {
                    code: "E0336",
                    message: format!("variable-time method `.{method}` used on a secret value"),
                    label: "hardware division/remainder leaks operand timing",
                    help: "replace division/remainder on secrets with constant-time arithmetic or masks",
                    span: call_span,
                });
            }
            return base_taint;
        }
        if matches!(
            method,
            "shl" | "shr" | "wrapping_shl" | "wrapping_shr" | "checked_shl" | "checked_shr" | "rotate_left" | "rotate_right"
        ) {
            if arg_taints.first().is_some_and(|t| t.direct) {
                self.emit(SinkInfo {
                    code: "E0336",
                    message: format!("shift/rotate amount in `.{method}` depends on a secret value"),
                    label: "secret-dependent shift/rotate count",
                    help: "shift or rotate secret values only by public counts",
                    span: args.first().map_or(call_span, |a| a.span),
                });
            }
            return base_taint;
        }

        // Resolve user-defined inherent or trait methods to propagate summaries.
        let mut candidates: Vec<DefId> = Vec::new();
        if let Some(ref bty) = base_ty {
            let target_def = match bty {
                Ty::Named(did, _) => Some(*did),
                Ty::TypeRef(inner) => match inner.as_ref() {
                    Ty::Named(did, _) => Some(*did),
                    _ => None,
                },
                _ => None,
            };
            if let Some(did) = target_def {
                if let Some(&mid) = self.hir.inherent_methods.get(&(did, method.to_owned())) {
                    candidates.push(mid);
                } else if let Some(&(_, mid)) =
                    self.hir.trait_impl_methods.get(&(did, method.to_owned()))
                {
                    candidates.push(mid);
                }
            }
        }
        if !candidates.is_empty() {
            let mut full_args: Vec<(Span, Taint)> = Vec::with_capacity(args.len() + 1);
            let is_type_ref = matches!(base_ty, Some(Ty::TypeRef(_)));
            if !is_type_ref {
                full_args.push((base.span, base_taint));
            }
            for (a, &t) in args.iter().zip(&arg_taints) {
                full_args.push((a.span, t));
            }
            let mut out = Taint::PUBLIC;
            for mid in candidates {
                if let Some(summary) = self.summaries.get(&mid).cloned() {
                    let name = self
                        .hir
                        .fns
                        .get(&mid)
                        .map(|f| f.name.as_str())
                        .unwrap_or(method);
                    out = out.join(self.apply_summary_pairs(call_span, name, &summary, &full_args, base, args, is_type_ref));
                }
            }
            return out;
        }

        // Compile-time fixed array length reveals zero information about secret elements.
        // For slices, length is public unless the slice binding itself was directly secret-tainted
        // (element writes through `mut out: [u8]` record element taint on `field_taint["[]"]`).
        if method == "len" && args.is_empty() {
            if matches!(&base_ty, Some(Ty::Array(_, _))) {
                return Taint::PUBLIC;
            }
            if matches!(&base_ty, Some(Ty::Slice(_) | Ty::VecList(_))) && !base_taint.direct {
                return Taint::PUBLIC;
            }
        }

        // Pure built-in scalar/conversion/wrapping methods preserve taint conservatively.
        let mut out = base_taint;
        for &t in &arg_taints {
            out = out.join(t);
        }
        out
    }

    fn eval_declassify_ct_bit(&mut self, call_span: Span, args: &[HirCallArg]) -> Taint {
        for a in args {
            let _ = self.eval_expr(&a.value);
        }
        if self.branch_depth > 0 {
            self.emit(SinkInfo {
                code: "E0336",
                message: "cannot call `Secret.declassify_ct_bit` inside a conditional branch or loop".to_owned(),
                label: "conditional declassification is forbidden",
                help: "call `Secret.declassify_ct_bit` unconditionally on a 1-bit constant-time verdict (`& 1u8` enforced at runtime)",
                span: call_span,
            });
            return Taint::DIRECT;
        }
        Taint::PUBLIC
    }

    fn eval_declassify_ciphertext(&mut self, call_span: Span, args: &[HirCallArg]) -> Taint {
        if self.branch_depth > 0 {
            self.emit(SinkInfo {
                code: "E0336",
                message: "cannot call `Secret.declassify_ciphertext` inside a conditional branch or loop".to_owned(),
                label: "conditional declassification is forbidden",
                help: "call `Secret.declassify_ciphertext` unconditionally on the completed ciphertext buffer",
                span: call_span,
            });
            return Taint::DIRECT;
        }
        if let Some(a) = args.first() {
            let _ = self.eval_expr(&a.value);
            let mut target = &a.value;
            loop {
                match &target.kind {
                    HirExprKind::Index { base, index }
                        if matches!(&index.kind, HirExprKind::Range { .. }) =>
                    {
                        target = base;
                    }
                    HirExprKind::MethodCall { base, method, .. }
                        if matches!(method.as_str(), "as_slice" | "as_mut_slice") =>
                    {
                        target = base;
                    }
                    _ => break,
                }
            }
            if let Some((root, opt_field)) = place_root_and_field(target) {
                if let Some(field) = opt_field {
                    // Only clear the targeted field/element; preserve sibling secret fields and whole-struct taint.
                    self.field_taint.remove(&(root, field));
                } else {
                    self.locals.remove(&root);
                    self.field_taint.retain(|(loc, _), _| *loc != root);
                }
            }
        }
        Taint::PUBLIC
    }

    fn apply_summary(
        &mut self,
        call_span: Span,
        callee: &str,
        summary: &FnSummary,
        args: &[HirCallArg],
        arg_taints: &[Taint],
    ) -> Taint {
        let mut out = summary.returns_taint;
        for (i, (a, &at)) in args.iter().zip(arg_taints).enumerate() {
            if at.any() {
                let use_elem = !at.direct
                    && matches!(
                        self.expr_ty(a.value.id),
                        Some(Ty::Slice(_) | Ty::Array(_, _) | Ty::VecList(_))
                    );
                let sinks = if use_elem {
                    summary.param_elem_sinks.get(i)
                } else {
                    summary.param_sinks.get(i)
                };
                if let Some(sinks) = sinks {
                    for sink in sinks {
                        self.emit_call_sink(call_span, a.span, callee, sink);
                    }
                }
                if use_elem {
                    if let Some(&er) = summary.param_elem_ret.get(i) {
                        out = out.join(er);
                    }
                } else if summary.param_to_ret.get(i).copied().unwrap_or(false) {
                    out = out.join(at);
                }
            }
        }
        // Propagate taint into `mut` arguments from other tainted arguments.
        for (dst_i, row) in summary.param_to_mut.iter().enumerate() {
            let Some(dst_arg) = args.get(dst_i) else { continue };
            let Some(dst_loc) = place_root_local(&dst_arg.value) else { continue };
            let is_buf_slice = matches!(
                self.expr_ty(dst_arg.value.id),
                Some(Ty::Slice(_) | Ty::Array(_, _) | Ty::VecList(_))
            );
            for (src_j, &flows) in row.iter().enumerate() {
                if flows {
                    if let Some(&src_t) = arg_taints.get(src_j) {
                        if src_t.any() {
                            if is_buf_slice {
                                let fe = self.field_taint.entry((dst_loc, "[]".to_owned())).or_default();
                                *fe = fe.join(src_t);
                                let entry = self.locals.entry(dst_loc).or_default();
                                *entry = entry.join(Taint::CONTAINS);
                            } else {
                                let entry = self.locals.entry(dst_loc).or_default();
                                *entry = entry.join(src_t);
                            }
                        }
                    }
                }
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_summary_pairs(
        &mut self,
        call_span: Span,
        callee: &str,
        summary: &FnSummary,
        full_args: &[(Span, Taint)],
        base: &HirExpr,
        args: &[HirCallArg],
        is_type_ref: bool,
    ) -> Taint {
        let mut out = summary.returns_taint;
        for (i, &(aspan, at)) in full_args.iter().enumerate() {
            if at.any() {
                let arg_ty = if !is_type_ref {
                    if i == 0 {
                        self.expr_ty(base.id)
                    } else {
                        args.get(i - 1).and_then(|a| self.expr_ty(a.value.id))
                    }
                } else {
                    args.get(i).and_then(|a| self.expr_ty(a.value.id))
                };
                let use_elem = !at.direct
                    && matches!(arg_ty, Some(Ty::Slice(_) | Ty::Array(_, _) | Ty::VecList(_)));
                let sinks = if use_elem {
                    summary.param_elem_sinks.get(i)
                } else {
                    summary.param_sinks.get(i)
                };
                if let Some(sinks) = sinks {
                    for sink in sinks {
                        self.emit_call_sink(call_span, aspan, callee, sink);
                    }
                }
                if use_elem {
                    if let Some(&er) = summary.param_elem_ret.get(i) {
                        out = out.join(er);
                    }
                } else if summary.param_to_ret.get(i).copied().unwrap_or(false) {
                    out = out.join(at);
                }
            }
        }
        for (dst_i, row) in summary.param_to_mut.iter().enumerate() {
            let dst_expr = if !is_type_ref {
                if dst_i == 0 {
                    Some(base)
                } else {
                    args.get(dst_i - 1).map(|a| &a.value)
                }
            } else {
                args.get(dst_i).map(|a| &a.value)
            };
            let Some(dst_loc) = dst_expr.and_then(place_root_local) else {
                continue;
            };
            let is_buf_slice = dst_expr.is_some_and(|e| {
                matches!(
                    self.expr_ty(e.id),
                    Some(Ty::Slice(_) | Ty::Array(_, _) | Ty::VecList(_))
                )
            });
            for (src_j, &flows) in row.iter().enumerate() {
                if flows {
                    if let Some(&(_, src_t)) = full_args.get(src_j) {
                        if src_t.any() {
                            if is_buf_slice {
                                let fe = self.field_taint.entry((dst_loc, "[]".to_owned())).or_default();
                                *fe = fe.join(src_t);
                                let entry = self.locals.entry(dst_loc).or_default();
                                *entry = entry.join(Taint::CONTAINS);
                            } else {
                                let entry = self.locals.entry(dst_loc).or_default();
                                *entry = entry.join(src_t);
                            }
                        }
                    }
                }
            }
        }
        out
    }
}
