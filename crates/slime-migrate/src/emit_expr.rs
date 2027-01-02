//! Rust expression, statement, and pattern emitter targeting Slime Edition 0.5 syntax.

pub(crate) mod debug_fmt;
mod debug_fmt_unicode;
pub(crate) mod float_cast;
pub(crate) mod utf8;
mod mutable_iteration;
mod map_or;
mod ascii;

use crate::emit::Emitter;
use crate::keywords::escape_ident;
use crate::macros::{
    escape_slime_plain_string, eval_concat_args, parse_format_macro_args, render_format_with_spec,
    FormatSlot,
};
use crate::safety::analyze_unsafe_block;
use crate::types::{translate_expr_path, translate_path_args, translate_type};
use quote::ToTokens;
use syn::{
    BinOp, Block, Expr, ExprIf, ExprMatch, Lit, Member, Pat, RangeLimits, Stmt, UnOp,
};

/// Renders a simple constant/index expression without full comment/diagnostic state.
pub fn render_simple_expr(expr: &Expr, self_ty_name: Option<&str>) -> String {
    let mut em = Emitter::new("", false);
    em.self_ty_name = self_ty_name.map(str::to_owned);
    em.render_expr(expr)
}

impl Emitter {
    /// Renders a block `{ ... }` using `self.indent` as the outer indentation level.
    pub fn emit_block(&mut self, block: &Block) {
        self.emit_block_with_prelude(block, &[]);
    }

    /// Renders a block `{ ... }`, emitting any prelude bindings (by-value `mut` or destructured params).
    pub fn emit_block_with_prelude(&mut self, block: &Block, prelude_stmts: &[String]) {
        self.push_type_scope();
        let saved_once_inits = self.once_lock_inits.clone();
        let saved_once_rewrites = self.once_rewrites.clone();
        let saved_lazy_derefs = self.lazy_deref_names.clone();
        let mut outer_forbidden = std::collections::BTreeSet::new();
        for scope in &self.local_types {
            outer_forbidden.extend(scope.keys().cloned());
        }
        let block_once = crate::emit_item::once_static::collect_once_lock_inits_in_stmts(
            &block.stmts,
            &self.file_local_names,
            &outer_forbidden,
            &self.index,
        );
        for (k, v) in block_once {
            self.once_lock_inits.insert(k, v.clone());
        }
        self.out.push_str("{\n");
        self.indent += 1;
        for stmt_line in prelude_stmts {
            self.write_indent();
            self.out.push_str(stmt_line);
            self.out.push('\n');
        }
        let len = block.stmts.len();
        for (i, stmt) in block.stmts.iter().enumerate() {
            let line = stmt_start_line(stmt);
            self.flush_comments_before(line, true);
            self.emit_stmt(stmt, i + 1 == len);
        }
        let end_line = block.brace_token.span.close().start().line;
        self.flush_comments_before(end_line, true);
        self.indent = self.indent.saturating_sub(1);
        self.write_indent();
        self.out.push('}');
        self.once_lock_inits = saved_once_inits;
        self.once_rewrites = saved_once_rewrites;
        self.lazy_deref_names = saved_lazy_derefs;
        self.pop_type_scope();
    }

    /// Renders a single statement inside a block.
    pub fn emit_stmt(&mut self, stmt: &Stmt, is_last: bool) {
        match stmt {
            Stmt::Local(local) => {
                let line = local.let_token.span.start().line;
                if let Some(init) = &local.init {
                    if let Some((_, diverge)) = &init.diverge {
                        if self.try_emit_slice_let_else(local, init, diverge, line) {
                            return;
                        }
                    }
                }
                let mut line_buf = String::from("let ");
                if let Pat::Type(pt) = &local.pat {
                    line_buf.push_str(&self.render_pat(&pt.pat));
                    let ty = translate_type(&pt.ty, self.self_ty_name.as_deref());
                    if let Some((code, msg)) = ty.note {
                        self.flag(code, line, msg);
                    }
                    line_buf.push_str(": ");
                    line_buf.push_str(&ty.text);
                } else {
                    line_buf.push_str(&self.render_pat(&local.pat));
                }
                if let Some(init) = &local.init {
                    line_buf.push_str(" = ");
                    let val = self.render_expr(&init.expr);
                    line_buf.push_str(&val);
                    if let Some((_, diverge)) = &init.diverge {
                        line_buf.push_str(" else ");
                        if let Expr::Block(eb) = diverge.as_ref() {
                            line_buf.push_str(&self.render_block_isolated(&eb.block));
                        } else {
                            let saved_pending = std::mem::take(&mut self.pending_obligations);
                            let d = self.render_expr(diverge);
                            let leaked = std::mem::take(&mut self.pending_obligations);
                            self.pending_obligations = saved_pending;
                            self.pending_obligations.extend(leaked);
                            line_buf.push_str("{ ");
                            line_buf.push_str(&d);
                            line_buf.push_str(" }");
                        }
                    }
                } else {
                    self.flag("M_UNINIT_LET", line, "uninitialized `let` binding needs an explicit initializer in Slime");
                    line_buf.push_str(" = /* uninitialized */ ()");
                }
                // Neither the initializer nor its else branch sees the new bindings.
                self.bind_local_pattern(local);
                let ob_prefix = self.drain_pending_obligations();
                if !ob_prefix.is_empty() {
                    self.out.push_str(&ob_prefix);
                }
                self.write_indent();
                self.out.push_str(&line_buf);
                self.flush_trailing_comment(line);
                self.out.push('\n');
            }
            Stmt::Expr(expr, semi) => {
                let line = expr_start_line(expr);
                if let Expr::Unsafe(eu) = expr {
                    let owner = self.active_fn_name().unwrap_or("block").to_owned();
                    let obs = analyze_unsafe_block(&eu.block, &owner, &mut self.obligation_counter);
                    self.emit_obligations(obs);
                    self.flag("M_UNSAFE", line, "unsafe block converted to trusted obligation comments");
                    let prev_unsafe = self.in_unsafe;
                    self.in_unsafe = true;
                    self.write_indent();
                    self.emit_block(&eu.block);
                    self.in_unsafe = prev_unsafe;
                    self.flush_trailing_comment(line);
                    self.out.push('\n');
                    return;
                }
                if let Expr::While(ew) = expr {
                    if self.try_emit_guarded_branchless_while(ew) {
                        self.flush_trailing_comment(line);
                        self.out.push('\n');
                        return;
                    }
                }
                if let Expr::Match(em) = expr {
                    if let Some(rendered) = self.try_render_slice_match_expr(em, !is_last || semi.is_some()) {
                        let ob_prefix = self.drain_pending_obligations();
                        if !ob_prefix.is_empty() {
                            self.out.push_str(&ob_prefix);
                        }
                        self.write_indent();
                        self.out.push_str(&rendered);
                        self.flush_trailing_comment(line);
                        self.out.push('\n');
                        return;
                    }
                }
                let rendered = self.render_expr(expr);
                let ob_prefix = self.drain_pending_obligations();
                if !ob_prefix.is_empty() {
                    self.out.push_str(&ob_prefix);
                }
                self.write_indent();
                if rendered.starts_with('-') {
                    self.out.push('(');
                    self.out.push_str(&rendered);
                    self.out.push(')');
                } else {
                    self.out.push_str(&rendered);
                }
                if is_last && semi.is_some() && !is_void_like_stmt(expr) {
                    self.out.push(';');
                }
                self.flush_trailing_comment(line);
                self.out.push('\n');
            }
            Stmt::Item(item) => {
                if let syn::Item::Use(u) = item {
                    if !u.attrs.is_empty() || !crate::emit::is_collection_import(&u.tree) {
                        self.flag("M_BLOCK_IMPORT", u.use_token.span.start().line, "block import needs name resolution");
                    }
                }
                self.emit_scoped_item(item, true);
            }
            Stmt::Macro(sm) => {
                let line = sm.mac.bang_token.span.start().line;
                self.write_indent();
                let rendered = self.render_macro(&sm.mac, line);
                self.out.push_str(&rendered);
                self.flush_trailing_comment(line);
                self.out.push('\n');
            }
        }
    }

    fn infer_expr_type_with_pat(
        &self,
        body: &Expr,
        pat: &Pat,
        scrut_ty: Option<&str>,
    ) -> Option<String> {
        let scrut_ty = scrut_ty?;
        match unwrap_parens(body) {
            Expr::Path(ep) if ep.qself.is_none() && ep.path.segments.len() == 1 => {
                let target = escape_ident(&ep.path.segments[0].ident.to_string());
                self.lookup_pat_binding_type(pat, scrut_ty, &target)
            }
            Expr::Block(eb) => match eb.block.stmts.last() {
                Some(Stmt::Expr(tail, None)) => self.infer_expr_type_with_pat(tail, pat, Some(scrut_ty)),
                _ => None,
            },
            Expr::Field(ef) => {
                let base_ty = self.infer_expr_type_with_pat(&ef.base, pat, Some(scrut_ty))?;
                let resolved = self.index.resolve_type_alias(&base_ty);
                match &ef.member {
                    Member::Named(id) => self
                        .index
                        .field_type(resolved, &escape_ident(&id.to_string()))
                        .map(str::to_owned),
                    Member::Unnamed(idx) => self
                        .index
                        .tuple_field_type(resolved, idx.index as usize)
                        .map(str::to_owned),
                }
            }
            _ => None,
        }
    }

    fn lookup_pat_binding_type(&self, pat: &Pat, scrut_ty: &str, target: &str) -> Option<String> {
        let resolved = self.index.resolve_type_alias(scrut_ty);
        match pat {
            Pat::Ident(pi) => {
                let name = escape_ident(&pi.ident.to_string());
                if name == target {
                    return Some(resolved.to_owned());
                }
                pi.subpat
                    .as_ref()
                    .and_then(|(_, sub)| self.lookup_pat_binding_type(sub, resolved, target))
            }
            Pat::Paren(pp) => self.lookup_pat_binding_type(&pp.pat, resolved, target),
            Pat::Reference(pr) => self.lookup_pat_binding_type(&pr.pat, resolved, target),
            Pat::Or(po) => po
                .cases
                .first()
                .and_then(|c| self.lookup_pat_binding_type(c, resolved, target)),
            Pat::Tuple(pt) => {
                let parts = split_tuple_types(resolved)?;
                for (el, ty) in pt.elems.iter().zip(parts.iter()) {
                    if let Some(found) = self.lookup_pat_binding_type(el, ty, target) {
                        return Some(found);
                    }
                }
                None
            }
            Pat::TupleStruct(pts) => {
                let segs = pts.path.segments.len();
                let last = pts.path.segments.last()?.ident.to_string();
                let prev = (segs >= 2).then(|| pts.path.segments[segs - 2].ident.to_string());
                if pts.elems.len() == 1
                    && ((last == "Some"
                        && matches!(prev.as_deref(), None | Some("Option"))
                        && resolved.starts_with("Option<"))
                        || (last == "Ok"
                            && matches!(prev.as_deref(), None | Some("Result"))
                            && resolved.starts_with("Result<")))
                {
                    let inner = extract_option_or_result_ok(resolved)?;
                    return self.lookup_pat_binding_type(&pts.elems[0], inner, target);
                }
                let (owner, variant) = if segs >= 2 {
                    let p = pts.path.segments[segs - 2].ident.to_string();
                    let o = if p == "Self" {
                        self.self_ty_name.clone()?
                    } else {
                        p
                    };
                    (o, escape_ident(&last))
                } else {
                    let o = if last == "Self" {
                        self.self_ty_name.as_deref()?
                    } else {
                        last.as_str()
                    };
                    for (i, el) in pts.elems.iter().enumerate() {
                        if let Some(fty) = self.index.tuple_field_type(o, i) {
                            if let Some(found) = self.lookup_pat_binding_type(el, fty, target) {
                                return Some(found);
                            }
                        }
                    }
                    return None;
                };
                for (i, el) in pts.elems.iter().enumerate() {
                    if let Some(fty) = self.index.enum_variant_field(&owner, &variant, i) {
                        if let Some(found) = self.lookup_pat_binding_type(el, fty, target) {
                            return Some(found);
                        }
                    }
                }
                None
            }
            Pat::Struct(ps) => {
                let segs = ps.path.segments.len();
                let last = escape_ident(&ps.path.segments.last()?.ident.to_string());
                let prev = (segs >= 2).then(|| ps.path.segments[segs - 2].ident.to_string());
                for f in &ps.fields {
                    let Member::Named(id) = &f.member else { continue };
                    let fname = escape_ident(&id.to_string());
                    let fty = if segs >= 2 {
                        let o = if prev.as_deref() == Some("Self") {
                            self.self_ty_name.as_deref()
                        } else {
                            prev.as_deref()
                        };
                        o.and_then(|o| self.index.enum_struct_field(o, &last, &fname))
                            .or_else(|| self.index.field_type(&last, &fname))
                    } else {
                        let o = if last == "Self" {
                            self.self_ty_name.as_deref()
                        } else {
                            Some(last.as_str())
                        };
                        o.and_then(|o| self.index.field_type(o, &fname))
                    };
                    if let Some(fty) = fty {
                        if let Some(found) = self.lookup_pat_binding_type(&f.pat, fty, target) {
                            return Some(found);
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn infer_simple_expr_type(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Array(ea) => {
                let mut agreed: Option<String> = None;
                for elem in &ea.elems {
                    let ety = self.infer_simple_expr_type(elem)?;
                    agreed = match agreed {
                        None => Some(ety),
                        Some(prev) => Some(unify_simple_expr_type(&prev, &ety)?),
                    };
                }
                agreed.map(|t| format!("[{t}]"))
            }
            Expr::Repeat(er) => {
                let ety = self.infer_simple_expr_type(&er.expr)?;
                Some(format!("[{ety}]"))
            }
            Expr::Macro(em) if em.mac.path.is_ident("vec") => {
                self.infer_vec_macro_type(&em.mac.tokens)
            }
            Expr::Lit(el) => match &el.lit {
                Lit::Bool(_) => Some("bool".to_owned()),
                Lit::Char(_) => Some("char".to_owned()),
                Lit::Str(_) => Some("str".to_owned()),
                Lit::ByteStr(_) => Some("[u8]".to_owned()),
                Lit::Byte(_) => Some("u8".to_owned()),
                Lit::Int(li) => {
                    let suf = li.suffix();
                    if suf.is_empty() {
                        Some("int".to_owned())
                    } else {
                        Some(suf.to_owned())
                    }
                }
                Lit::Float(lf) => {
                    let suf = lf.suffix();
                    if suf.is_empty() {
                        Some("f64".to_owned())
                    } else {
                        Some(suf.to_owned())
                    }
                }
                _ => None,
            },
            Expr::Struct(es) if es.qself.is_none() => {
                if let Some(ident) = es.path.get_ident() {
                    let name = escape_ident(&ident.to_string());
                    return (self.index.display_types.contains_key(&name)
                        || self.owned_iter.handles(&name)
                        || self.index.struct_fields.contains_key(&name)
                        || self.index.copy_types.contains_key(&name))
                    .then_some(name);
                }
                if es.path.segments.len() == 2 {
                    let first = es.path.segments[0].ident.to_string();
                    let ename = if first == "Self" {
                        self.self_ty_name.as_deref()?
                    } else {
                        first.as_str()
                    };
                    let vname = escape_ident(&es.path.segments[1].ident.to_string());
                    if self.index.enum_struct_fields.contains_key(&(ename.to_owned(), vname)) {
                        return Some(ename.to_owned());
                    }
                }
                None
            }
            Expr::Path(ep) => {
                if ep.qself.is_none() {
                    if ep.path.segments.len() == 1 {
                        let name = escape_ident(&ep.path.segments[0].ident.to_string());
                        if name == "self" {
                            return self.self_ty_name.clone();
                        }
                        if let Some(ty) = self
                            .lookup_local_type(&name)
                            .or_else(|| self.index.const_type(&name))
                        {
                            return Some(ty.to_owned());
                        }
                        if self.index.struct_fields.contains_key(&name)
                            || self.index.tuple_struct_fields.contains_key(&name)
                            || self.index.debug_types.contains_key(&name)
                        {
                            return Some(name);
                        }
                        return (name == "None"
                            && !self.file_local_names.contains("None")
                            && !self.file_local_names.contains("Option"))
                        .then(|| "Option<unknown>".to_owned());
                    }
                    if !self.file_local_names.contains("Option") {
                        let joined = ep
                            .path
                            .segments
                            .iter()
                            .map(|s| s.ident.to_string())
                            .collect::<Vec<_>>()
                            .join("::");
                        if matches!(
                            joined.as_str(),
                            "Option::None" | "std::option::Option::None" | "core::option::Option::None"
                        ) {
                            return Some("Option<unknown>".to_owned());
                        }
                        if matches!(
                            joined.as_str(),
                            "std::env::consts::OS"
                                | "std::env::consts::ARCH"
                                | "std::env::consts::FAMILY"
                                | "std::env::consts::EXE_EXTENSION"
                                | "std::env::consts::EXE_SUFFIX"
                                | "std::env::consts::DLL_PREFIX"
                                | "std::env::consts::DLL_SUFFIX"
                                | "std::env::consts::DLL_EXTENSION"
                                | "env::consts::OS"
                                | "env::consts::ARCH"
                                | "env::consts::FAMILY"
                        ) {
                            return Some("str".to_owned());
                        }
                    }
                    if ep.path.segments.len() == 2 {
                        let first = ep.path.segments[0].ident.to_string();
                        let second = escape_ident(&ep.path.segments[1].ident.to_string());
                        if is_concrete_int_ty(&first) {
                            match second.as_str() {
                                "MIN" | "MAX" => return Some(first),
                                "BITS" => return Some("u32".to_owned()),
                                _ => {}
                            }
                        }
                        let owner = if first == "Self" {
                            self.self_ty_name.as_deref()
                        } else {
                            Some(first.as_str())
                        };
                        if let Some(ty) = owner.and_then(|o| self.index.assoc_const_type(o, &second)) {
                            return Some(ty.to_owned());
                        }
                        if let Some(o) = owner {
                            if self.index.debug_types.get(o).is_some_and(|d| {
                                matches!(d, Some(crate::index::DebugTypeDef::Enum(_)))
                            }) || self.index.unit_enum_discriminant(o, &second).is_some()
                            {
                                return Some(o.to_owned());
                            }
                        }
                    }
                }
                None
            }
            Expr::Field(ef) => {
                let base_ty = self.infer_simple_expr_type(&ef.base)?;
                let resolved = self.index.resolve_type_alias(&base_ty);
                match &ef.member {
                    Member::Named(id) => self
                        .index
                        .field_type(resolved, &escape_ident(&id.to_string()))
                        .map(str::to_owned),
                    Member::Unnamed(idx) => self
                        .index
                        .tuple_field_type(resolved, idx.index as usize)
                        .map(str::to_owned),
                }
            }
            Expr::Index(ei) => {
                let base_ty = self.infer_simple_expr_type(&ei.expr)?;
                if matches!(ei.index.as_ref(), Expr::Range(_)) {
                    if matches!(base_ty.as_str(), "str" | "String") {
                        return Some("str".to_owned());
                    }
                    if let Some(elem) = extract_elem_type(&base_ty) {
                        return Some(format!("[{elem}]"));
                    }
                    return None;
                }
                extract_elem_type(&base_ty).map(str::to_owned)
            }
            Expr::Reference(er) => self.infer_simple_expr_type(&er.expr),
            Expr::Paren(ep) => self.infer_simple_expr_type(&ep.expr),
            Expr::Group(eg) => self.infer_simple_expr_type(&eg.expr),
            Expr::Cast(ec) => Some(translate_type(&ec.ty, self.self_ty_name.as_deref()).text),
            Expr::Unary(eu) => match eu.op {
                UnOp::Not(_) => match self.classify_not_operand(&eu.expr) {
                    NotKind::Bool => Some("bool".to_owned()),
                    NotKind::Int => self.infer_simple_expr_type(&eu.expr),
                    NotKind::Unknown => None,
                },
                UnOp::Neg(_) => self.infer_simple_expr_type(&eu.expr),
                UnOp::Deref(_) => self.infer_simple_expr_type(&eu.expr),
                _ => None,
            },
            Expr::Binary(eb) => match eb.op {
                BinOp::Eq(_)
                | BinOp::Ne(_)
                | BinOp::Lt(_)
                | BinOp::Le(_)
                | BinOp::Gt(_)
                | BinOp::Ge(_)
                | BinOp::And(_)
                | BinOp::Or(_) => Some("bool".to_owned()),
                BinOp::BitAnd(_) | BinOp::BitOr(_) | BinOp::BitXor(_) => {
                    let lt = self.infer_simple_expr_type(&eb.left);
                    let rt = self.infer_simple_expr_type(&eb.right);
                    if lt.as_deref() == Some("bool") || rt.as_deref() == Some("bool") {
                        Some("bool".to_owned())
                    } else {
                        unify_int_type(lt, rt)
                    }
                }
                BinOp::Shl(_) | BinOp::Shr(_) => {
                    self.infer_simple_expr_type(&eb.left).filter(|t| is_int_ty_name(t))
                }
                _ => {
                    let lt = self.infer_simple_expr_type(&eb.left);
                    let rt = self.infer_simple_expr_type(&eb.right);
                    unify_int_type(lt.clone(), rt.clone())
                        .or_else(|| if lt == rt { lt } else { None })
                }
            },
            Expr::Call(ec) => {
                if let Expr::Path(ep) = ec.func.as_ref() {
                    if ep.qself.is_none() {
                        if ep.path.segments.len() == 1 {
                            let name = escape_ident(&ep.path.segments[0].ident.to_string());
                            if self.lookup_local_info(&name).is_some() {
                                return None;
                            }
                            if name == "Some"
                                && ec.args.len() == 1
                                && !self.file_local_names.contains("Some")
                                && !self.file_local_names.contains("Option")
                            {
                                let inner = self
                                    .infer_simple_expr_type(&ec.args[0])
                                    .unwrap_or_else(|| "unknown".to_owned());
                                return Some(format!("Option<{inner}>"));
                            }
                            if matches!(name.as_str(), "size_of" | "align_of" | "size_of_val" | "align_of_val") {
                                return Some("usize".to_owned());
                            }
                            if self.index.tuple_struct_fields.contains_key(&name) {
                                return Some(name);
                            }
                            return self.index.fn_ret(&name).map(str::to_owned);
                        }
                        if ec.args.len() == 1 && !self.file_local_names.contains("Option") {
                            let joined = ep
                                .path
                                .segments
                                .iter()
                                .map(|s| s.ident.to_string())
                                .collect::<Vec<_>>()
                                .join("::");
                            if matches!(
                                joined.as_str(),
                                "Option::Some" | "std::option::Option::Some" | "core::option::Option::Some"
                            ) {
                                let inner = self
                                    .infer_simple_expr_type(&ec.args[0])
                                    .unwrap_or_else(|| "unknown".to_owned());
                                return Some(format!("Option<{inner}>"));
                            }
                        }
                        if ep.path.segments.len() == 2 {
                            let first = ep.path.segments[0].ident.to_string();
                            let second = escape_ident(&ep.path.segments[1].ident.to_string());
                            if first == "String" && matches!(second.as_str(), "from" | "new") {
                                return Some("String".to_owned());
                            }
                            if first == "String"
                                && matches!(second.as_str(), "from_utf8_lossy")
                            {
                                return Some("Cow<str>".to_owned());
                            }
                            if matches!(first.as_str(), "HashSet" | "BTreeSet" | "IndexSet" | "FxHashSet")
                                && matches!(second.as_str(), "new" | "default" | "with_capacity")
                            {
                                return Some("Set<unknown>".to_owned());
                            }
                            if matches!(first.as_str(), "HashMap" | "BTreeMap" | "IndexMap" | "FxHashMap")
                                && matches!(second.as_str(), "new" | "default" | "with_capacity")
                            {
                                return Some("Map<unknown, unknown>".to_owned());
                            }
                            if (is_concrete_int_ty(&first) || matches!(first.as_str(), "f32" | "f64"))
                                && matches!(
                                    second.as_str(),
                                    "from" | "from_le_bytes" | "from_be_bytes" | "from_ne_bytes"
                                        | "from_le" | "from_be" | "from_bits"
                                )
                            {
                                return Some(first);
                            }
                            let owner = if first == "Self" {
                                self.self_ty_name.as_deref()
                            } else {
                                Some(first.as_str())
                            };
                            if let Some(o) = owner {
                                if self.index.enum_variant_fields.contains_key(&(o.to_owned(), second.clone())) {
                                    return Some(o.to_owned());
                                }
                            }
                            return owner
                                .and_then(|o| self.index.method_ret(o, &second))
                                .or_else(|| self.index.mod_fn_ret(&escape_ident(&first), &second))
                                .map(str::to_owned);
                        }
                        let n = ep.path.segments.len();
                        if n >= 3
                            && ep.path.segments[n - 2].ident == "mem"
                            && matches!(
                                ep.path.segments[n - 1].ident.to_string().as_str(),
                                "size_of" | "align_of" | "size_of_val" | "align_of_val"
                            )
                        {
                            return Some("usize".to_owned());
                        }
                        if n >= 3 {
                            let mod_leaf = escape_ident(&ep.path.segments[n - 2].ident.to_string());
                            let fn_name = escape_ident(&ep.path.segments[n - 1].ident.to_string());
                            if mod_leaf == "String" && matches!(fn_name.as_str(), "from" | "new") {
                                return Some("String".to_owned());
                            }
                            if let Some(ret) = self
                                .index
                                .method_ret(&ep.path.segments[n - 2].ident.to_string(), &fn_name)
                                .or_else(|| self.index.mod_fn_ret(&mod_leaf, &fn_name))
                            {
                                return Some(ret.to_owned());
                            }
                        }
                    }
                }
                None
            }
            Expr::MethodCall(mc) => {
                let m = mc.method.to_string();
                if let Some(ty) = self.first_text_type(mc) {
                    return Some(ty.to_owned());
                }
                if mc.method == "next" && mc.args.is_empty() && mc.turbofish.is_none() {
                    if let Expr::MethodCall(iter) = unwrap_parens(&mc.receiver) {
                        if matches!(
                            iter.method.to_string().as_str(),
                            "rsplit"
                                | "split_terminator"
                                | "rsplit_terminator"
                                | "split_inclusive"
                                | "split_whitespace"
                                | "split_ascii_whitespace"
                                | "lines"
                        ) && self
                            .infer_simple_expr_type(&iter.receiver)
                            .is_some_and(|t| {
                                matches!(self.index.resolve_type_alias(&t), "str" | "String")
                            })
                        {
                            return Some("Option<str>".to_owned());
                        }
                    }
                }
                if matches!(
                    m.as_str(),
                    "or_insert" | "or_insert_with" | "or_insert_with_key" | "or_default"
                ) {
                    if let Expr::MethodCall(entry_mc) = unwrap_parens(&mc.receiver) {
                        if entry_mc.method == "entry" && entry_mc.args.len() == 1 {
                            if let Some(raw_map_ty) = self.infer_simple_expr_type(&entry_mc.receiver)
                            {
                                let map_ty = self.index.resolve_type_alias(&raw_map_ty);
                                if is_known_safe_container(map_ty) {
                                    if let Some(val_ty) = extract_map_val_type(map_ty) {
                                        return Some(val_ty.to_owned());
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(raw_recv_ty) = self.infer_simple_expr_type(&mc.receiver) {
                    let recv_ty = self.index.resolve_type_alias(&raw_recv_ty).to_owned();
                    if let Some(ret) = self.index.method_ret(&recv_ty, &escape_ident(&m)) {
                        return Some(ret.to_owned());
                    }
                    if let Some(elem) = self.lookup_value_type(&recv_ty, mc) {
                        return Some(format!("Option<{elem}>"));
                    }
                    if recv_ty.starts_with("Set<") && matches!(m.as_str(), "insert" | "remove") && mc.args.len() == 1 {
                        return Some("bool".to_owned());
                    }
                    if recv_ty.starts_with("Map<") && m == "insert" && mc.args.len() == 2 {
                        return extract_map_val_type(&recv_ty).map(|v| format!("Option<{v}>"));
                    }
                    if recv_ty.starts_with("Map<") && m == "get_mut" && mc.args.len() == 1 {
                        return extract_map_val_type(&recv_ty).map(|v| format!("Option<{v}>"));
                    }
                    if matches!(recv_ty.as_str(), "str" | "String") {
                        if matches!(
                            m.as_str(),
                            "trim_matches" | "trim_start_matches" | "trim_end_matches"
                        ) && mc.args.len() == 1
                        {
                            return Some("str".to_owned());
                        }
                        if (matches!(m.as_str(), "to_lowercase" | "to_uppercase" | "to_owned")
                            && mc.args.is_empty())
                            || (m == "replace" && mc.args.len() == 2)
                            || (m == "replacen" && mc.args.len() == 3)
                            || (m == "repeat" && mc.args.len() == 1)
                        {
                            return Some("String".to_owned());
                        }
                        if matches!(m.as_str(), "find" | "rfind") && mc.args.len() == 1
                            && (recv_ty == "str" || !self.custom_string())
                        {
                            return Some("Option<usize>".to_owned());
                        }
                        if matches!(m.as_str(), "split_once" | "rsplit_once") && mc.args.len() == 1 {
                            return Some("Option<(str, str)>".to_owned());
                        }
                    }
                    if recv_ty == "f32" && m == "to_bits" && mc.args.is_empty() {
                        return Some("u32".to_owned());
                    }
                    if recv_ty == "f64" && m == "to_bits" && mc.args.is_empty() {
                        return Some("u64".to_owned());
                    }
                    if m == "unsigned_abs" && mc.args.is_empty() {
                        if let Some(u) = unsigned_counterpart(&recv_ty) {
                            return Some(u.to_owned());
                        }
                    }
                    if matches!(m.as_str(), "to_le_bytes" | "to_be_bytes" | "to_ne_bytes")
                        && mc.args.is_empty()
                        && (is_concrete_int_ty(&recv_ty) || matches!(recv_ty.as_str(), "f32" | "f64"))
                    {
                        return Some("[u8]".to_owned());
                    }
                    if matches!(m.as_str(), "ok_or" | "ok_or_else")
                        && mc.args.len() == 1
                        && recv_ty.starts_with("Option<")
                    {
                        if let Some(inner) = extract_option_or_result_ok(&recv_ty) {
                            return Some(format!("Result<{inner}, unknown>"));
                        }
                    }
                    if matches!(m.as_str(), "copied" | "cloned")
                        && mc.args.is_empty()
                        && recv_ty.starts_with("Option<")
                    {
                        return Some(recv_ty);
                    }
                    if m == "pop" && mc.args.is_empty() && recv_ty.starts_with("Vec<") {
                        return extract_elem_type(&recv_ty).map(|t| format!("Option<{t}>"));
                    }
                    if matches!(m.as_str(), "as_ref" | "as_mut")
                        && mc.args.is_empty()
                        && (recv_ty.starts_with("Option<") || recv_ty.starts_with("Result<"))
                    {
                        return Some(recv_ty);
                    }
                    if is_int_ty_name(&recv_ty)
                        && matches!(
                            m.as_str(),
                            "wrapping_add"
                                | "wrapping_sub"
                                | "wrapping_mul"
                                | "wrapping_div"
                                | "wrapping_rem"
                                | "wrapping_neg"
                                | "wrapping_shl"
                                | "wrapping_shr"
                                | "saturating_add"
                                | "saturating_sub"
                                | "saturating_mul"
                                | "saturating_neg"
                                | "saturating_pow"
                                | "abs"
                                | "min"
                                | "max"
                                | "clamp"
                                | "pow"
                                | "rotate_left"
                                | "rotate_right"
                                | "swap_bytes"
                                | "reverse_bits"
                                | "rem_euclid"
                                | "div_euclid"
                                | "div_ceil"
                                | "next_power_of_two"
                                | "to_be"
                                | "to_le"
                                | "from_be"
                                | "from_le"
                        )
                    {
                        return Some(recv_ty);
                    }
                    if is_concrete_int_ty(&recv_ty)
                        && matches!(
                            m.as_str(),
                            "checked_add" | "checked_sub" | "checked_mul" | "checked_div"
                                | "checked_rem" | "checked_neg" | "checked_shl" | "checked_shr"
                                | "checked_pow"
                        )
                    {
                        return Some(format!("Option<{recv_ty}>"));
                    }
                    if is_concrete_int_ty(&recv_ty)
                        && matches!(m.as_str(), "checked_ilog" | "checked_ilog2" | "checked_ilog10")
                    {
                        return Some("Option<u32>".to_owned());
                    }
                    if m == "abs_diff" && mc.args.len() == 1 {
                        if let Some(u) = unsigned_counterpart(&recv_ty) {
                            return Some(u.to_owned());
                        }
                    }
                    if matches!(m.as_str(), "to_ascii_lowercase" | "to_ascii_uppercase")
                        && mc.args.is_empty()
                        && matches!(recv_ty.as_str(), "u8" | "char")
                    {
                        return Some(recv_ty);
                    }
                    if matches!(m.as_str(), "ilog" | "ilog2" | "ilog10") && is_concrete_int_ty(&recv_ty) {
                        return Some("u32".to_owned());
                    }
                }
                if is_unambiguous_bool_method(&m)
                    || (matches!(m.as_str(), "all" | "any")
                        && mc.args.len() == 1
                        && matches!(mc.args[0], Expr::Closure(_)))
                {
                    Some("bool".to_owned())
                } else if matches!(m.as_str(), "as_secs" | "as_millis" | "as_micros" | "as_nanos" | "as_secs_f64" | "as_secs_f32")
                    && mc.args.is_empty()
                    && matches!(unwrap_parens(&mc.receiver), Expr::MethodCall(inner) if inner.method == "elapsed" && inner.args.is_empty())
                {
                    Some(match m.as_str() {
                        "as_secs" => "u64",
                        "as_secs_f64" => "f64",
                        "as_secs_f32" => "f32",
                        _ => "u128",
                    }.to_owned())
                } else if matches!(m.as_str(), "len" | "capacity" | "len_utf8" | "len_utf16") && mc.args.is_empty() {
                    Some("usize".to_owned())
                } else if matches!(m.as_str(), "subsec_nanos" | "subsec_millis" | "subsec_micros") && mc.args.is_empty() {
                    Some("u32".to_owned())
                } else if matches!(m.as_str(), "position" | "rposition")
                    && mc.args.len() == 1
                    && self.is_known_iterator_expr(&mc.receiver)
                {
                    Some("Option<usize>".to_owned())
                } else if m == "as_slice" && mc.args.is_empty() {
                    let recv_ty = self.infer_simple_expr_type(&mc.receiver)?;
                    extract_elem_type(&recv_ty).map(|e| format!("[{e}]"))
                } else if matches!(
                    m.as_str(),
                    "leading_zeros" | "trailing_zeros" | "count_ones" | "count_zeros" | "leading_ones" | "trailing_ones"
                ) && mc.args.is_empty()
                {
                    Some("u32".to_owned())
                } else if (m == "to_string" && mc.args.is_empty())
                    || (matches!(m.as_str(), "to_ascii_lowercase" | "to_ascii_uppercase")
                        && mc.args.is_empty()
                        && matches!(self.infer_simple_expr_type(&mc.receiver).as_deref(), Some("str" | "String")))
                {
                    Some("String".to_owned())
                } else if matches!(m.as_str(), "as_str" | "trim" | "trim_start" | "trim_end") && mc.args.is_empty() {
                    Some("str".to_owned())
                } else if m == "as_bytes" && mc.args.is_empty() {
                    Some("[u8]".to_owned())
                } else if m == "clone" && mc.args.is_empty() {
                    self.infer_simple_expr_type(&mc.receiver)
                } else if matches!(m.as_str(), "get" | "strip_prefix" | "strip_suffix")
                    && matches!(self.infer_simple_expr_type(&mc.receiver).as_deref(), Some("str" | "String"))
                {
                    Some("Option<str>".to_owned())
                } else if matches!(m.as_str(), "filter" | "or_else") && mc.args.len() == 1 {
                    let recv_ty = self.infer_simple_expr_type(&mc.receiver)?;
                    if recv_ty.starts_with("Option<") {
                        Some(recv_ty)
                    } else {
                        None
                    }
                } else if m == "ok" && mc.args.is_empty() {
                    let recv_ty = self.infer_simple_expr_type(&mc.receiver)?;
                    if recv_ty.starts_with("Result<") {
                        extract_option_or_result_ok(&recv_ty).map(|t| format!("Option<{t}>"))
                    } else {
                        None
                    }
                } else if m == "as_deref" && mc.args.is_empty() {
                    let recv_ty = self.infer_simple_expr_type(&mc.receiver)?;
                    if recv_ty == "Option<String>" {
                        Some("Option<str>".to_owned())
                    } else {
                        None
                    }
                } else if matches!(m.as_str(), "get" | "get_mut" | "first" | "first_mut" | "last" | "last_mut") {
                    let recv_ty = self.infer_simple_expr_type(&mc.receiver)?;
                    if matches!(m.as_str(), "get" | "get_mut") && mc.args.len() != 1 {
                        return None;
                    }
                    if !matches!(m.as_str(), "get" | "get_mut") && !mc.args.is_empty() {
                        return None;
                    }
                    extract_elem_type(&recv_ty).map(|t| format!("Option<{t}>"))
                } else if m == "count" && mc.args.is_empty() && self.is_known_iterator_expr(&mc.receiver) {
                    Some("usize".to_owned())
                } else if m == "unwrap_or" && mc.args.len() == 1 {
                    self.infer_simple_expr_type(&mc.receiver)
                        .and_then(|t| extract_option_or_result_ok(&t).map(str::to_owned))
                        .filter(|t| t != "unknown")
                        .or_else(|| self.infer_simple_expr_type(&mc.args[0]))
                } else if m == "unwrap_or_else" && mc.args.len() == 1 {
                    self.infer_simple_expr_type(&mc.receiver)
                        .and_then(|t| extract_option_or_result_ok(&t).map(str::to_owned))
                        .filter(|t| t != "unknown")
                        .or_else(|| {
                            if let Expr::Closure(cl) = &mc.args[0] {
                                self.infer_simple_expr_type(&cl.body)
                            } else {
                                None
                            }
                        })
                } else if matches!(m.as_str(), "unwrap" | "expect" | "unwrap_or_default") {
                    let recv_ty = self.infer_simple_expr_type(&mc.receiver)?;
                    extract_option_or_result_ok(&recv_ty).map(str::to_owned)
                } else if m == "and_then" && mc.args.len() == 1 {
                    let recv_ty = self.infer_simple_expr_type(&mc.receiver)?;
                    if recv_ty.starts_with("Option<") || recv_ty.starts_with("Result<") {
                        self.infer_option_fn_ret(&mc.args[0], None)
                    } else {
                        None
                    }
                } else if m == "map" && mc.args.len() == 1 {
                    let recv_ty = self.infer_simple_expr_type(&mc.receiver)?;
                    if recv_ty.starts_with("Option<") {
                        let inner = extract_option_or_result_ok(&recv_ty);
                        self.infer_option_fn_ret(&mc.args[0], inner)
                            .map(|t| format!("Option<{t}>"))
                    } else if recv_ty.starts_with("Result<") {
                        let inner = extract_option_or_result_ok(&recv_ty);
                        self.infer_option_fn_ret(&mc.args[0], inner)
                            .map(|t| format!("Result<{t}, unknown>"))
                    } else {
                        None
                    }
                } else if m == "map_or" && mc.args.len() == 2 {
                    self.infer_simple_expr_type(&mc.args[0])
                } else {
                    None
                }
            }
            Expr::Try(et) => {
                let inner = self.infer_simple_expr_type(&et.expr)?;
                extract_option_or_result_ok(&inner).map(str::to_owned)
            }
            Expr::Block(eb) => {
                if let Some(Stmt::Expr(tail, None)) = eb.block.stmts.last() {
                    self.infer_simple_expr_type(tail)
                } else {
                    None
                }
            }
            Expr::If(ei) => {
                let (_, else_expr) = ei.else_branch.as_ref()?;
                let then_div = ei.then_branch.stmts.last().is_some_and(is_diverging_stmt);
                let else_div = is_diverging_expr(else_expr);
                let t1 = if let Some(Stmt::Expr(tail, None)) = ei.then_branch.stmts.last() {
                    if then_div { None } else { Some(self.infer_simple_expr_type(tail)?) }
                } else if then_div {
                    None
                } else {
                    return None;
                };
                let t2 = if else_div { None } else { Some(self.infer_simple_expr_type(else_expr)?) };
                match (t1, t2) {
                    (Some(a), Some(b)) => unify_simple_expr_type(&a, &b),
                    (Some(a), None) | (None, Some(a)) => Some(a),
                    (None, None) => None,
                }
            }
            Expr::Match(em) => {
                let scrut_ty = self.infer_simple_expr_type(&em.expr);
                let mut agreed: Option<String> = None;
                for arm in &em.arms {
                    if is_diverging_expr(&arm.body) {
                        continue;
                    }
                    let ty = self
                        .infer_expr_type_with_pat(&arm.body, &arm.pat, scrut_ty.as_deref())
                        .or_else(|| self.infer_simple_expr_type(&arm.body))?;
                    agreed = match agreed {
                        None => Some(ty),
                        Some(prev) => Some(unify_simple_expr_type(&prev, &ty)?),
                    };
                }
                agreed
            }
            Expr::Tuple(et) if et.elems.len() >= 2 => {
                let mut parts = Vec::with_capacity(et.elems.len());
                for el in &et.elems {
                    parts.push(self.infer_simple_expr_type(el)?);
                }
                Some(format!("({})", parts.join(", ")))
            }
            Expr::Macro(em) => {
                let name = em.mac.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default();
                match name.as_str() {
                    "matches" => Some("bool".to_owned()),
                    "format" => Some("String".to_owned()),
                    "concat" | "stringify" | "module_path" => Some("str".to_owned()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn infer_range_elem_type(&self, expr: &Expr) -> Option<String> {
        let Expr::Range(er) = expr else {
            return None;
        };
        let st = er.start.as_deref().and_then(|e| self.infer_simple_expr_type(e));
        let en = er.end.as_deref().and_then(|e| self.infer_simple_expr_type(e));
        match (st, en) {
            (Some(a), Some(b)) => unify_int_type(Some(a), Some(b)),
            (Some(a), None) if is_int_ty_name(&a) => Some(a),
            (None, Some(b)) if is_int_ty_name(&b) => Some(b),
            _ => None,
        }
    }

    fn classify_not_operand(&self, expr: &Expr) -> NotKind {
        let Some(ty) = self.infer_simple_expr_type(expr) else {
            return NotKind::Unknown;
        };
        match self.index.resolve_type_alias(&ty) {
            "bool" => NotKind::Bool,
            t if is_int_ty_name(t) => NotKind::Int,
            _ => NotKind::Unknown,
        }
    }

    /// Renders a Rust expression into Slime syntax.
    pub fn render_expr(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Lit(el) => self.render_lit(&el.lit),
            Expr::Path(ep) => {
                let line = ep.path.segments.first().map_or(0, |s| s.ident.span().start().line);
                if ep.qself.is_some() {
                    let qself = ep.qself.as_ref();
                    let ty = qself
                        .map(|q| translate_type(&q.ty, self.self_ty_name.as_deref()).text)
                        .unwrap_or_default();
                    let bare_ty = match qself.map(|q| q.ty.as_ref()) {
                        Some(syn::Type::Slice(_) | syn::Type::Array(_)) => "Vec",
                        Some(syn::Type::Infer(_)) => "Self",
                        _ => crate::types::strip_generic_args(&ty),
                    };
                    let skip = qself.map_or(0, |q| q.position);
                    let rest: Vec<String> = ep
                        .path
                        .segments
                        .iter()
                        .skip(skip)
                        .map(|s| crate::keywords::escape_path_seg(&s.ident.to_string()))
                        .collect();
                    self.flag("M_QUALIFIED_PATH", line, "qualified associated path may need manual import");
                    return format!("{bare_ty}.{}", rest.join("."));
                }
                let (rendered, note) = translate_expr_path(&ep.path, self.self_ty_name.as_deref());
                if let Some((code, msg)) = note {
                    self.flag(code, line, msg);
                }
                if ep.path.segments.len() == 1 && self.lookup_local_info(&rendered).is_none() {
                    if let Some(qualified) = self.enum_glob_variants.get(&rendered) {
                        return qualified.clone();
                    }
                }
                rendered
            }
            Expr::Binary(eb) => {
                let (lhs, rhs) = if matches!(eb.op, BinOp::And(_) | BinOp::Or(_)) {
                    (self.render_bool_expr(&eb.left), self.render_bool_expr(&eb.right))
                } else {
                    (self.render_expr(&eb.left), self.render_expr(&eb.right))
                };
                let op = match eb.op {
                    BinOp::Add(_) => "+",
                    BinOp::Sub(_) => "-",
                    BinOp::Mul(_) => "*",
                    BinOp::Div(_) => "/",
                    BinOp::Rem(_) => "%",
                    BinOp::And(_) => "&&",
                    BinOp::Or(_) => "||",
                    BinOp::BitXor(_) => "^",
                    BinOp::BitAnd(_) => "&",
                    BinOp::BitOr(_) => "|",
                    BinOp::Shl(_) => "<<",
                    BinOp::Shr(_) => ">>",
                    BinOp::Eq(_) => "==",
                    BinOp::Lt(_) => "<",
                    BinOp::Le(_) => "<=",
                    BinOp::Ne(_) => "!=",
                    BinOp::Ge(_) => ">=",
                    BinOp::Gt(_) => ">",
                    BinOp::AddAssign(_) => "+=",
                    BinOp::SubAssign(_) => "-=",
                    BinOp::MulAssign(_) => "*=",
                    BinOp::DivAssign(_) => "/=",
                    BinOp::RemAssign(_) => "%=",
                    BinOp::BitXorAssign(_) => "^=",
                    BinOp::BitAndAssign(_) => "&=",
                    BinOp::BitOrAssign(_) => "|=",
                    BinOp::ShlAssign(_) => "<<=",
                    BinOp::ShrAssign(_) => ">>=",
                    _ => "?",
                };
                format!("{lhs} {op} {rhs}")
            }
            Expr::Unary(eu) => {
                let line = eu.op.to_token_stream().into_iter().next().map_or(0, |t| t.span().start().line);
                match eu.op {
                    UnOp::Not(_) => {
                        let inner = self.render_expr(&eu.expr);
                        match self.classify_not_operand(&eu.expr) {
                            NotKind::Int => format!("~{inner}"),
                            NotKind::Bool => format!("!{inner}"),
                            NotKind::Unknown => {
                                self.flag("M_AMBIGUOUS_NOT", line, "cannot prove `!` operand is bool vs int; verify `!` vs `~`");
                                format!("!{inner}")
                            }
                        }
                    }
                    UnOp::Neg(_) => format!("-{}", self.render_expr(&eu.expr)),
                    UnOp::Deref(_) => {
                        if let Expr::Path(ep) = unwrap_parens(&eu.expr) {
                            if ep.qself.is_none() && ep.path.segments.len() == 1 {
                                let name = escape_ident(&ep.path.segments[0].ident.to_string());
                                if !self.in_unsafe
                                    && self.lazy_deref_names.contains(&name)
                                    && self.lookup_local_info(&name).is_none()
                                {
                                    return name;
                                }
                            }
                        }
                        // Drop `*` cleanly only on proven safe non-raw Rust `&`/`&mut` bindings outside `unsafe`.
                        let is_safe_ref_deref = !self.in_unsafe && self.is_proven_safe_deref(expr);
                        let inner = self.render_expr(&eu.expr);
                        if !is_safe_ref_deref {
                            if is_plain_ident_or_field(&eu.expr) {
                                self.flag("M_DEREF", line, "explicit `*` dereference dropped; verify value/Box semantics");
                            } else {
                                self.flag("M_DEREF", line, "explicit `*` dereference dropped; verify pointer safety");
                            }
                        }
                        inner
                    }
                    _ => self.render_expr(&eu.expr),
                }
            }
            Expr::Reference(er) => self.render_expr(&er.expr),
            Expr::RawAddr(ra) => {
                let line = ra.and_token.span.start().line;
                self.uses_trusted = true;
                self.flag("M_RAW_PTR", line, "raw reference `&raw` requires `trusted = true` boundary");
                let kind = match ra.mutability {
                    syn::PointerMutability::Mut(_) => "mut",
                    syn::PointerMutability::Const(_) => "const",
                };
                format!("{} /* &raw {kind} */", self.render_expr(&ra.expr))
            }
            Expr::Paren(ep) => format!("({})", self.render_expr(&ep.expr)),
            Expr::Group(eg) => self.render_expr(&eg.expr),
            Expr::Tuple(et) => {
                let items: Vec<String> = et.elems.iter().map(|e| self.render_expr(e)).collect();
                if items.is_empty() {
                    "()".to_owned()
                } else if items.len() == 1 {
                    format!("({},)", items[0])
                } else {
                    format!("({})", items.join(", "))
                }
            }
            Expr::Array(ea) => {
                let items: Vec<String> = ea.elems.iter().map(|e| self.render_expr(e)).collect();
                format!("[{}]", items.join(", "))
            }
            Expr::Repeat(er) => {
                let val = self.render_expr(&er.expr);
                let len = self.render_expr(&er.len);
                format!("[{val}; {len}]")
            }
            Expr::Index(ei) => {
                let base = self.render_expr(&ei.expr);
                let idx = self.render_expr(&ei.index);
                format!("{base}[{idx}]")
            }
            Expr::Field(ef) => {
                let base = self.render_expr(&ef.base);
                let member = match &ef.member {
                    Member::Named(id) => escape_ident(&id.to_string()),
                    Member::Unnamed(idx) => {
                        if matches!(ef.base.as_ref(), Expr::Field(inner) if matches!(inner.member, Member::Unnamed(_))) {
                            return format!("({base}).{}", idx.index);
                        }
                        idx.index.to_string()
                    }
                };
                format!("{base}.{member}")
            }
            Expr::Cast(ec) => self.render_cast(&ec.expr, &ec.ty, ec.as_token.span.start().line),
            Expr::Assign(ea) => {
                let lhs = self.render_expr(&ea.left);
                let rhs = self.render_expr(&ea.right);
                if matches!(ea.left.as_ref(), Expr::Infer(_)) || lhs == "_" {
                    format!("let _ = {rhs}")
                } else {
                    format!("{lhs} = {rhs}")
                }
            }
            Expr::Call(ec) => self.render_call(ec),
            Expr::MethodCall(emc) => self.render_method_call(emc),
            Expr::Struct(es) => {
                let line = es.brace_token.span.open().start().line;
                let (raw_path, note) = translate_expr_path(&es.path, self.self_ty_name.as_deref());
                // Slime struct literals reject turbofish `.<T>` segments.
                let path = strip_turbofish_segments(&raw_path);
                if let Some((code, msg)) = note {
                    self.flag(code, line, msg);
                }
                let mut present = std::collections::BTreeSet::new();
                let mut fields = Vec::new();
                let mut prelude = String::new();
                let bare_name = path.rsplit('.').next().unwrap_or(&path);
                // Slime may elide the base when every field is explicit. Rust
                // evaluates it last even then. Freeze the inputs if we cannot
                // prove there is an inherited field, including opaque layouts.
                let freeze = es.rest.as_ref().is_some_and(|rest| {
                    !matches!(unwrap_parens(rest), Expr::Path(_))
                        && !self.index.struct_fields.get(bare_name).is_some_and(|all| all.len() > es.fields.len())
                });
                for (i, fv) in es.fields.iter().enumerate() {
                    let name = match &fv.member {
                        Member::Named(id) => escape_ident(&id.to_string()),
                        Member::Unnamed(idx) => format!("_{}", idx.index),
                    };
                    present.insert(name.clone());
                    let value = self.render_expr(&fv.expr);
                    fields.push(if freeze {
                        let tmp = self.fresh_slice_tmp(&format!("_update_{i}"), &[]);
                        prelude.push_str(&format!("let {tmp} = {value}; "));
                        format!("{name}: {tmp}")
                    } else if fv.colon_token.is_none() {
                        name
                    } else {
                        format!("{name}: {value}")
                    });
                }
                if let Some(rest) = &es.rest {
                    let base = if self.is_default_call(rest) {
                        format!("{path}.default()")
                    } else {
                        self.render_expr(rest)
                    };
                    // A field projection can itself contain a call or an index
                    // with side effects. Only expand a simple variable.
                    if let (Some(layout), Expr::Path(_)) = (self.index.struct_field_names(bare_name), unwrap_parens(rest)) {
                        for name in layout {
                            if !present.contains(name) {
                                fields.push(format!("{name}: {base}.{name}"));
                            }
                        }
                    } else if freeze {
                        let tmp = self.fresh_slice_tmp("_update_base", &[]);
                        fields.push(format!("..{tmp}"));
                        return format!("{{ {prelude}let {tmp} = {base}; {path} {{ {} }} }}", fields.join(", "));
                    } else {
                        fields.push(format!("..{base}"));
                    }
                }
                if fields.is_empty() {
                    format!("{path} {{}}")
                } else {
                    format!("{path} {{ {} }}", fields.join(", "))
                }
            }
            Expr::Range(er) => {
                let wrap_range_bound = |e: &Expr, s: String| {
                    if matches!(e, Expr::If(_) | Expr::Match(_) | Expr::Block(_) | Expr::Closure(_)) {
                        format!("({s})")
                    } else {
                        s
                    }
                };
                let start = er
                    .start
                    .as_ref()
                    .map(|e| {
                        let s = self.render_expr(e);
                        wrap_range_bound(e, s)
                    })
                    .unwrap_or_default();
                let end = er
                    .end
                    .as_ref()
                    .map(|e| {
                        let s = self.render_expr(e);
                        wrap_range_bound(e, s)
                    })
                    .unwrap_or_default();
                let op = match er.limits {
                    RangeLimits::HalfOpen(_) => "..",
                    RangeLimits::Closed(_) => "..=",
                };
                format!("{start}{op}{end}")
            }
            Expr::Try(et) => format!("{}?", self.render_expr(&et.expr)),
            Expr::Return(er) => match &er.expr {
                Some(v) => format!("return {}", self.render_expr(v)),
                None => "return".to_owned(),
            },
            Expr::Break(eb) => {
                let label = eb
                    .label
                    .as_ref()
                    .map(|l| format!(" '{}", l.ident))
                    .unwrap_or_default();
                let val = eb
                    .expr
                    .as_ref()
                    .map(|e| format!(" {}", self.render_expr(e)))
                    .unwrap_or_default();
                format!("break{label}{val}")
            }
            Expr::Continue(ec) => {
                let label = ec
                    .label
                    .as_ref()
                    .map(|l| format!(" '{}", l.ident))
                    .unwrap_or_default();
                format!("continue{label}")
            }
            Expr::If(ei) => self.render_if_expr(ei),
            Expr::Match(em) => self.render_match_expr(em),
            Expr::Block(eb) => {
                if let Some(label) = &eb.label {
                    let line = label.name.apostrophe.start().line;
                    self.flag("M_LABELED_BLOCK", line, format!("labeled block `'{} : {{ ... }}` is not supported directly in Slime", label.name.ident));
                    let blk = self.render_block_isolated(&eb.block);
                    return format!("'{}: {blk}", label.name.ident);
                }
                self.render_block_isolated(&eb.block)
            }
            Expr::Unsafe(eu) => {
                let line = eu.unsafe_token.span.start().line;
                let owner = self.active_fn_name().unwrap_or("expr").to_owned();
                let obs = analyze_unsafe_block(&eu.block, &owner, &mut self.obligation_counter);
                self.flag("M_UNSAFE", line, "unsafe expression converted to trusted obligation comments");
                self.uses_trusted = true;
                let prev_unsafe = self.in_unsafe;
                self.in_unsafe = true;
                let blk = self.render_block_isolated(&eu.block);
                self.in_unsafe = prev_unsafe;
                self.pending_obligations.extend(obs);
                blk
            }
            Expr::Loop(el) => {
                let label = el
                    .label
                    .as_ref()
                    .map(|l| format!("'{}: ", l.name.ident))
                    .unwrap_or_default();
                let blk = self.render_block_isolated(&el.body);
                format!("{label}loop {blk}")
            }
            Expr::While(ew) => {
                let label = ew
                    .label
                    .as_ref()
                    .map(|l| format!("'{}: ", l.name.ident))
                    .unwrap_or_default();
                let cond = self.render_no_struct_cond(&ew.cond);
                self.push_type_scope();
                self.bind_let_cond_shadows(&ew.cond);
                let blk = self.render_block_isolated(&ew.body);
                self.pop_type_scope();
                format!("{label}while {cond} {blk}")
            }
            Expr::ForLoop(ef) => {
                let label = ef
                    .label
                    .as_ref()
                    .map(|l| format!("'{}: ", l.name.ident))
                    .unwrap_or_default();
                if let Some(rendered) = self.mutable_iteration(ef, &label) {
                    return rendered;
                }
                let pat = self.render_pat(&ef.pat);
                let iter = self.render_for_iter(&ef.expr);
                self.push_type_scope();
                let info = self.infer_for_iter_info(&ef.expr);
                self.bind_for_pat(&ef.pat, &info);
                let blk = self.render_block_isolated(&ef.body);
                self.pop_type_scope();
                format!("{label}for {pat} in {iter} {blk}")
            }
            Expr::Let(el) => {
                let pat = self.render_pat(&el.pat);
                let val = self.render_expr(&el.expr);
                format!("let {pat} = {val}")
            }
            Expr::Closure(ec) => self.render_closure_with_hint(ec, None, false),
            Expr::Macro(em) => self.render_macro(&em.mac, em.mac.bang_token.span.start().line),
            Expr::Await(ea) => {
                let line = ea.await_token.span.start().line;
                self.flag("M_ASYNC", line, "Rust `.await` needs explicit Slime task/spawn lowering");
                self.render_expr(&ea.base)
            }
            Expr::Async(ea) => {
                let line = ea.async_token.span.start().line;
                self.flag("M_ASYNC", line, "Rust `async` block needs explicit Slime task lowering");
                self.render_block_isolated(&ea.block)
            }
            Expr::TryBlock(et) => {
                let line = et.try_token.span.start().line;
                self.flag("M_TRY_BLOCK", line, "nightly `try {}` block needs Result helper conversion");
                self.render_block_isolated(&et.block)
            }
            Expr::Const(ec) => {
                let blk = self.render_block_isolated(&ec.block);
                format!("comptime {blk}")
            }
            other => {
                let line = expr_start_line(other);
                self.flag("M_UNSUPPORTED_EXPR", line, "unhandled Rust expression form");
                other.to_token_stream().to_string()
            }
        }
    }

    fn render_block_isolated(&mut self, block: &Block) -> String {
        let saved_pending = std::mem::take(&mut self.pending_obligations);
        let saved_out = std::mem::take(&mut self.out);
        self.emit_block(block);
        let blk = std::mem::replace(&mut self.out, saved_out);
        let leaked = std::mem::take(&mut self.pending_obligations);
        self.pending_obligations = saved_pending;
        self.pending_obligations.extend(leaked);
        blk
    }

    fn bind_pat_shadow_types(&mut self, pat: &Pat) {
        match pat {
            Pat::Type(pt) => {
                if let Pat::Ident(pi) = pt.pat.as_ref() {
                    let ty = translate_type(&pt.ty, self.self_ty_name.as_deref()).text;
                    let depth = if self.in_unsafe || pi.mutability.is_some() || !self.is_safe_non_ptr_ty(&ty) {
                        0
                    } else if pi.by_ref.is_some() {
                        1
                    } else {
                        safe_ref_depth_of_type(&pt.ty)
                    };
                    self.bind_local_info(escape_ident(&pi.ident.to_string()), ty, depth);
                } else {
                    self.bind_pat_shadow_types(&pt.pat);
                }
            }
            Pat::Ident(pi) => {
                let name = escape_ident(&pi.ident.to_string());
                if name != "_" {
                    self.bind_local_type(name, "unknown");
                }
                if let Some((_, sub)) = &pi.subpat {
                    self.bind_pat_shadow_types(sub);
                }
            }
            Pat::Tuple(pt) => {
                for e in &pt.elems {
                    self.bind_pat_shadow_types(e);
                }
            }
            Pat::TupleStruct(pts) => {
                for e in &pts.elems {
                    self.bind_pat_shadow_types(e);
                }
            }
            Pat::Struct(ps) => {
                for f in &ps.fields {
                    self.bind_pat_shadow_types(&f.pat);
                }
            }
            Pat::Slice(ps) => {
                for e in &ps.elems {
                    self.bind_pat_shadow_types(e);
                }
            }
            Pat::Or(po) => {
                for c in &po.cases {
                    self.bind_pat_shadow_types(c);
                }
            }
            Pat::Reference(pr) => self.bind_pat_shadow_types(&pr.pat),
            Pat::Paren(pp) => self.bind_pat_shadow_types(&pp.pat),
            _ => {}
        }
    }

    fn bind_local_pattern(&mut self, local: &syn::Local) {
        let init = local.init.as_ref().map(|i| i.expr.as_ref());
        if let Pat::Ident(pi) = &local.pat {
            let name = escape_ident(&pi.ident.to_string());
            if name != "_" {
                let ty = init.and_then(|expr| self.infer_simple_expr_type(expr))
                    .unwrap_or_else(|| "unknown".to_owned());
                let depth = if self.in_unsafe || pi.mutability.is_some() {
                    0
                } else {
                    init.map_or(0, |expr| self.safe_ref_depth_of_expr(expr))
                };
                self.bind_local_info(name, ty, depth);
            }
            return;
        }
        let ty = init.and_then(|expr| self.infer_simple_expr_type(expr));
        if let Some(init_expr) = init {
            self.bind_match_pat_safe_refs(&local.pat, init_expr, ty.as_deref());
        } else {
            self.bind_pat_safe_refs_typed(&local.pat, false, ty.as_deref());
        }
    }

    fn bind_let_cond_shadows(&mut self, cond: &Expr) {
        match cond {
            Expr::Let(el) => {
                let scrut_ty = self.infer_simple_expr_type(&el.expr);
                let safe_ref = !self.in_unsafe && self.is_proven_safe_ref_scrutinee(&el.expr);
                self.bind_pat_safe_refs_typed(&el.pat, safe_ref, scrut_ty.as_deref());
            }
            Expr::Binary(eb) if matches!(eb.op, BinOp::And(_)) => {
                self.bind_let_cond_shadows(&eb.left);
                self.bind_let_cond_shadows(&eb.right);
            }
            Expr::Paren(ep) => self.bind_let_cond_shadows(&ep.expr),
            Expr::Group(eg) => self.bind_let_cond_shadows(&eg.expr),
            _ => {}
        }
    }

    fn bind_pat_safe_refs_typed(
        &mut self,
        pat: &Pat,
        scrut_is_safe_ref: bool,
        scrut_ty: Option<&str>,
    ) {
        match pat {
            Pat::Type(pt) => {
                if let Pat::Ident(pi) = pt.pat.as_ref() {
                    let ty = translate_type(&pt.ty, self.self_ty_name.as_deref()).text;
                    let depth = if self.in_unsafe || pi.mutability.is_some() {
                        0
                    } else if pi.by_ref.is_some() {
                        1
                    } else {
                        safe_ref_depth_of_type(&pt.ty)
                    };
                    self.bind_local_info(escape_ident(&pi.ident.to_string()), ty, depth);
                } else {
                    self.bind_pat_safe_refs_typed(&pt.pat, scrut_is_safe_ref, scrut_ty);
                }
            }
            Pat::Ident(pi) => {
                let name = escape_ident(&pi.ident.to_string());
                if name != "_" {
                    let ty = scrut_ty.unwrap_or("unknown");
                    let ty_safe = self.is_safe_non_ptr_ty(ty);
                    let depth = if !self.in_unsafe
                        && pi.mutability.is_none()
                        && ty_safe
                        && (scrut_is_safe_ref || pi.by_ref.is_some())
                    {
                        1
                    } else {
                        0
                    };
                    self.bind_local_info(name, ty.to_owned(), depth);
                }
                if let Some((_, sub)) = &pi.subpat {
                    self.bind_pat_safe_refs_typed(sub, scrut_is_safe_ref, scrut_ty);
                }
            }
            Pat::Tuple(pt) => {
                let elem_tys: Option<Vec<String>> = scrut_ty
                    .map(|t| self.index.resolve_type_alias(t))
                    .and_then(split_tuple_types)
                    .map(|v| v.into_iter().map(str::to_owned).collect());
                for (i, e) in pt.elems.iter().enumerate() {
                    let ety = elem_tys.as_ref().and_then(|v| v.get(i).map(String::as_str));
                    self.bind_pat_safe_refs_typed(e, scrut_is_safe_ref, ety);
                }
            }
            Pat::TupleStruct(pts) => {
                let segs = pts.path.segments.len();
                let last_seg = pts.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default();
                let prev_seg = (segs >= 2).then(|| pts.path.segments[segs - 2].ident.to_string());
                let resolved_scrut = scrut_ty.map(|t| self.index.resolve_type_alias(t).to_owned());
                let is_opt_or_res_ok = pts.elems.len() == 1
                    && ((last_seg == "Some"
                        && matches!(prev_seg.as_deref(), None | Some("Option"))
                        && resolved_scrut.as_deref().is_some_and(|t| t.starts_with("Option<")))
                        || (last_seg == "Ok"
                            && matches!(prev_seg.as_deref(), None | Some("Result"))
                            && resolved_scrut.as_deref().is_some_and(|t| t.starts_with("Result<"))));
                if is_opt_or_res_ok {
                    let payload_ty = resolved_scrut
                        .as_deref()
                        .and_then(extract_option_or_result_ok)
                        .map(str::to_owned);
                    let payload_safe = payload_ty
                        .as_deref()
                        .is_some_and(|t| self.is_safe_non_ptr_ty(t));
                    self.bind_pat_safe_refs_typed(
                        &pts.elems[0],
                        scrut_is_safe_ref && payload_safe,
                        payload_ty.as_deref(),
                    );
                    return;
                }
                let variant_owner = if segs >= 2 {
                    let first = pts.path.segments[segs - 2].ident.to_string();
                    let second = escape_ident(&pts.path.segments[segs - 1].ident.to_string());
                    let owner = if first == "Self" {
                        self.self_ty_name.clone()
                    } else {
                        Some(first)
                    };
                    owner.map(|o| (o, second))
                } else {
                    None
                };
                let tuple_struct_owner = (segs == 1).then(|| {
                    let first = pts.path.segments[0].ident.to_string();
                    if first == "Self" {
                        self.self_ty_name.clone().unwrap_or(first)
                    } else {
                        escape_ident(&first)
                    }
                });
                for (i, e) in pts.elems.iter().enumerate() {
                    let (fty, fdepth) = if let Some((o, v)) = variant_owner.as_ref() {
                        (
                            self.index.enum_variant_field(o, v, i).map(str::to_owned),
                            self.index.enum_variant_ref_depth(o, v, i),
                        )
                    } else if let Some(o) = tuple_struct_owner.as_deref() {
                        (
                            self.index.tuple_field_type(o, i).map(str::to_owned),
                            self.index.tuple_field_ref_depth(o, i),
                        )
                    } else {
                        (None, 0)
                    };
                    if let (Pat::Ident(pi), Some(ty)) = (e, fty.as_deref()) {
                        let name = escape_ident(&pi.ident.to_string());
                        if name != "_" {
                            let depth = if !self.in_unsafe
                                && pi.mutability.is_none()
                                && self.is_safe_non_ptr_ty(ty)
                            {
                                if scrut_is_safe_ref || pi.by_ref.is_some() {
                                    1.max(fdepth)
                                } else {
                                    fdepth
                                }
                            } else {
                                0
                            };
                            self.bind_local_info(name, ty.to_owned(), depth);
                            if let Some((_, sub)) = &pi.subpat {
                                self.bind_pat_safe_refs_typed(sub, scrut_is_safe_ref && depth > 0, Some(ty));
                            }
                            continue;
                        }
                    }
                    let nested_safe = !self.in_unsafe
                        && fty.as_deref().is_some_and(|t| self.is_safe_non_ptr_ty(t))
                        && (scrut_is_safe_ref || fdepth > 0);
                    self.bind_pat_safe_refs_typed(e, nested_safe, fty.as_deref());
                }
            }
            Pat::Struct(ps) => {
                let segs = ps.path.segments.len();
                for f in &ps.fields {
                    let (fty, fdepth): (Option<String>, usize) = match &f.member {
                        Member::Named(id) => {
                            let fname = escape_ident(&id.to_string());
                            if segs >= 2 {
                                let prev = ps.path.segments[segs - 2].ident.to_string();
                                let last = escape_ident(&ps.path.segments[segs - 1].ident.to_string());
                                let owner = if prev == "Self" {
                                    self.self_ty_name.as_deref()
                                } else {
                                    Some(prev.as_str())
                                };
                                if let Some(ety) = owner.and_then(|o| self.index.enum_struct_field(o, &last, &fname)) {
                                    let d = owner.map_or(0, |o| self.index.enum_struct_ref_depth(o, &last, &fname));
                                    (Some(ety.to_owned()), d)
                                } else {
                                    let sowner = if last == "Self" {
                                        self.self_ty_name.as_deref()
                                    } else {
                                        Some(last.as_str())
                                    };
                                    let sty = sowner.and_then(|o| self.index.field_type(o, &fname)).map(str::to_owned);
                                    let d = sowner.map_or(0, |o| self.index.field_ref_depth(o, &fname));
                                    (sty, d)
                                }
                            } else if segs == 1 {
                                let first = ps.path.segments[0].ident.to_string();
                                let owner = if first == "Self" {
                                    self.self_ty_name.as_deref()
                                } else {
                                    Some(first.as_str())
                                };
                                let sty = owner.and_then(|o| self.index.field_type(o, &fname)).map(str::to_owned);
                                let d = owner.map_or(0, |o| self.index.field_ref_depth(o, &fname));
                                (sty, d)
                            } else {
                                (None, 0)
                            }
                        }
                        Member::Unnamed(_) => (None, 0),
                    };
                    if let (Pat::Ident(pi), Some(ty)) = (f.pat.as_ref(), fty.as_deref()) {
                        let name = escape_ident(&pi.ident.to_string());
                        if name != "_" {
                            let depth = if !self.in_unsafe
                                && pi.mutability.is_none()
                                && self.is_safe_non_ptr_ty(ty)
                            {
                                if scrut_is_safe_ref || pi.by_ref.is_some() {
                                    1.max(fdepth)
                                } else {
                                    fdepth
                                }
                            } else {
                                0
                            };
                            self.bind_local_info(name, ty.to_owned(), depth);
                            if let Some((_, sub)) = &pi.subpat {
                                self.bind_pat_safe_refs_typed(sub, scrut_is_safe_ref && depth > 0, Some(ty));
                            }
                            continue;
                        }
                    }
                    let nested_safe = !self.in_unsafe
                        && fty.as_deref().is_some_and(|t| self.is_safe_non_ptr_ty(t))
                        && (scrut_is_safe_ref || fdepth > 0);
                    self.bind_pat_safe_refs_typed(&f.pat, nested_safe, fty.as_deref());
                }
            }
            Pat::Slice(ps) => {
                let elem_ty = scrut_ty
                    .map(|t| self.index.resolve_type_alias(t))
                    .and_then(extract_elem_type)
                    .map(str::to_owned);
                for e in &ps.elems {
                    self.bind_pat_safe_refs_typed(e, scrut_is_safe_ref, elem_ty.as_deref());
                }
            }
            Pat::Or(po) => {
                for c in &po.cases {
                    self.bind_pat_safe_refs_typed(c, scrut_is_safe_ref, scrut_ty);
                }
            }
            Pat::Reference(pr) => self.bind_pat_safe_refs_typed(&pr.pat, false, scrut_ty),
            Pat::Paren(pp) => self.bind_pat_safe_refs_typed(&pp.pat, scrut_is_safe_ref, scrut_ty),
            _ => {}
        }
    }

    fn is_proven_safe_ref_scrutinee(&self, expr: &Expr) -> bool {
        if self.in_unsafe {
            return false;
        }
        match unwrap_parens(expr) {
            Expr::Reference(er) => self.is_positively_non_raw(&er.expr),
            Expr::Path(ep) if ep.qself.is_none() && ep.path.segments.len() == 1 => {
                let name = escape_ident(&ep.path.segments[0].ident.to_string());
                self.lookup_local_info(&name)
                    .is_some_and(|i| i.safe_ref_depth > 0 && self.is_safe_non_ptr_ty(&i.ty))
            }
            Expr::Field(ef) => {
                let Some(base_ty) = self.infer_simple_expr_type(&ef.base) else {
                    return false;
                };
                let resolved = self.index.resolve_type_alias(&base_ty);
                if !self.is_safe_non_ptr_ty(resolved) {
                    return false;
                }
                match &ef.member {
                    Member::Named(id) => {
                        let fname = escape_ident(&id.to_string());
                        if self.index.field_ref_depth(resolved, &fname) > 0 {
                            return true;
                        }
                        self.safe_ref_depth_of_expr(&ef.base) > 0
                            && self
                                .index
                                .field_type(resolved, &fname)
                                .is_some_and(|t| self.is_safe_non_ptr_ty(t))
                    }
                    Member::Unnamed(idx) => {
                        if self.index.tuple_field_ref_depth(resolved, idx.index as usize) > 0 {
                            return true;
                        }
                        self.safe_ref_depth_of_expr(&ef.base) > 0
                            && self
                                .index
                                .tuple_field_type(resolved, idx.index as usize)
                                .is_some_and(|t| self.is_safe_non_ptr_ty(t))
                    }
                }
            }
            Expr::MethodCall(mc) => {
                let m = mc.method.to_string();
                let Some(raw_recv) = self.infer_simple_expr_type(&mc.receiver) else {
                    return false;
                };
                let recv = self.index.resolve_type_alias(&raw_recv);
                if matches!(m.as_str(), "get" | "get_mut" | "first" | "first_mut" | "last" | "last_mut")
                    && is_known_safe_container(recv)
                {
                    let elem = extract_map_val_type(recv).or_else(|| extract_elem_type(recv));
                    return elem.is_some_and(|e| self.is_safe_non_ptr_ty(e));
                }
                if matches!(m.as_str(), "as_ref" | "as_mut")
                    && mc.args.is_empty()
                    && (recv.starts_with("Option<") || recv.starts_with("Result<"))
                {
                    let inner = extract_option_or_result_ok(recv);
                    return inner.is_some_and(|e| self.is_safe_non_ptr_ty(e));
                }
                if matches!(m.as_str(), "ok_or" | "ok_or_else" | "filter") && mc.args.len() == 1 {
                    return self.option_or_result_safe_ref_depth(&mc.receiver) > 0;
                }
                false
            }
            _ => self.safe_ref_depth_of_expr(expr) > 0,
        }
    }

    fn bind_match_pat_safe_refs(
        &mut self,
        pat: &Pat,
        scrut: &Expr,
        scrut_ty: Option<&str>,
    ) {
        if let (Pat::Tuple(pt), Expr::Tuple(et)) = (pat, unwrap_parens(scrut)) {
            if pt.elems.len() == et.elems.len() {
                let elem_tys: Option<Vec<String>> = scrut_ty
                    .map(|t| self.index.resolve_type_alias(t))
                    .and_then(split_tuple_types)
                    .map(|v| v.into_iter().map(str::to_owned).collect());
                for (i, (pe, ee)) in pt.elems.iter().zip(et.elems.iter()).enumerate() {
                    let ety = elem_tys.as_ref().and_then(|v| v.get(i).map(String::as_str));
                    self.bind_match_pat_safe_refs(pe, ee, ety);
                }
                return;
            }
        }
        let scrut_safe_ref = !self.in_unsafe && self.is_proven_safe_ref_scrutinee(scrut);
        self.bind_pat_safe_refs_typed(pat, scrut_safe_ref, scrut_ty);
    }

    fn payload_closure_hint(&self, expr: &Expr) -> Option<ForIterInfo> {
        let ty = self.infer_simple_expr_type(expr)?;
        let ty = self.index.resolve_type_alias(&ty);
        if self.file_local_names.contains(ty.split('<').next()?) {
            return None;
        }
        let payload = extract_option_or_result_ok(ty)?;
        self.is_safe_non_ptr_ty(payload).then(|| {
            self.for_iter_info_from_ty(payload, self.option_or_result_safe_ref_depth(expr) > 0)
        })
    }

    fn method_closure_hint(&self, method: &str, receiver: &Expr) -> Option<ForIterInfo> {
        if self.in_unsafe {
            return None;
        }
        let hint = match method {
            "and_then" => return self.payload_closure_hint(receiver),
            "and_modify" => {
                if let Expr::MethodCall(entry_mc) = unwrap_parens(receiver) {
                    if entry_mc.method == "entry" && entry_mc.args.len() == 1 {
                        if let Some(raw) = self.infer_simple_expr_type(&entry_mc.receiver) {
                            let resolved = self.index.resolve_type_alias(&raw);
                            if is_known_safe_container(resolved) {
                                let val = extract_map_val_type(resolved)?;
                                return self
                                    .is_safe_non_ptr_ty(val)
                                    .then(|| self.for_iter_info_from_ty(val, true));
                            }
                        }
                    }
                }
                return None;
            }
            "map" => self.payload_closure_hint(receiver),
            "sort_by_key" | "dedup_by_key" | "retain" => {
                self.infer_simple_expr_type(receiver).and_then(|raw| {
                    let resolved = self.index.resolve_type_alias(&raw);
                    if !is_known_safe_container(resolved) {
                        return None;
                    }
                    let elem = extract_elem_type(resolved)?;
                    self.is_safe_non_ptr_ty(elem)
                        .then(|| self.for_iter_info_from_ty(elem, true))
                })
            }
            "any" | "all" | "find" | "filter" | "filter_map" | "position" | "rposition"
            | "for_each" | "flat_map" | "take_while" | "skip_while" | "partition"
            | "max_by_key" | "min_by_key" | "inspect" => None,
            _ => return None,
        };
        let resolved = hint.or_else(|| self.infer_iter_closure_hint(receiver))?;
        if matches!(
            method,
            "find" | "filter" | "take_while" | "skip_while" | "partition" | "inspect"
        ) {
            Some(self.add_safe_ref_layer(resolved))
        } else {
            Some(resolved)
        }
    }

    fn add_safe_ref_layer(&self, info: ForIterInfo) -> ForIterInfo {
        if self.in_unsafe {
            return info;
        }
        match info {
            ForIterInfo::Scalar { ty, safe_ref } => {
                let next_safe = safe_ref || ty.as_deref().is_some_and(|t| self.is_safe_non_ptr_ty(t));
                ForIterInfo::Scalar { ty, safe_ref: next_safe }
            }
            ForIterInfo::Tuple(items) => ForIterInfo::Tuple(
                items
                    .into_iter()
                    .map(|it| self.add_safe_ref_layer(it))
                    .collect(),
            ),
            ForIterInfo::Unknown => ForIterInfo::Unknown,
        }
    }

    fn infer_iter_closure_hint(&self, expr: &Expr) -> Option<ForIterInfo> {
        if self.in_unsafe {
            return None;
        }
        let info = self.infer_for_iter_info(expr);
        (!matches!(info, ForIterInfo::Unknown)).then_some(info)
    }

    fn render_closure_with_hint(
        &mut self,
        ec: &syn::ExprClosure,
        param_hint: Option<ForIterInfo>,
        bool_body: bool,
    ) -> String {
        self.push_type_scope();
        for (idx, p) in ec.inputs.iter().enumerate() {
            if idx == 0 && ec.inputs.len() == 1 {
                if let Some(ref hint) = param_hint {
                    self.bind_for_pat(p, hint);
                    continue;
                }
            }
            if matches!(p, Pat::Type(_)) {
                self.bind_pat_safe_refs_typed(p, false, None);
            } else {
                self.bind_pat_shadow_types(p);
            }
        }
        let params: Vec<String> = ec.inputs.iter().map(|p| self.render_closure_param(p)).collect();
        let ret = match &ec.output {
            syn::ReturnType::Default => String::new(),
            syn::ReturnType::Type(_, ty) => {
                format!(" -> {}", translate_type(ty, self.self_ty_name.as_deref()).text)
            }
        };
        let saved_pending = std::mem::take(&mut self.pending_obligations);
        let inner_body = if bool_body {
            self.render_bool_expr(&ec.body)
        } else {
            self.render_expr(&ec.body)
        };
        let body = if matches!(ec.body.as_ref(), Expr::Assign(_))
            || inner_body.starts_with("let _ = ")
            || inner_body.starts_with("assert ")
            || (is_void_like_stmt(&ec.body)
                && !matches!(
                    ec.body.as_ref(),
                    Expr::Block(_) | Expr::Return(_) | Expr::Break(_) | Expr::Continue(_)
                ))
        {
            format!("{{ {inner_body} }}")
        } else {
            inner_body
        };
        let leaked = std::mem::take(&mut self.pending_obligations);
        self.pending_obligations = saved_pending;
        self.pending_obligations.extend(leaked);
        self.pop_type_scope();
        if params.is_empty() {
            format!("||{ret} {body}")
        } else {
            format!("|{}|{ret} {body}", params.join(", "))
        }
    }

    fn is_positively_non_raw(&self, expr: &Expr) -> bool {
        let Some(ty) = self.infer_simple_expr_type(expr) else {
            return false;
        };
        self.is_safe_non_ptr_ty(&ty)
    }

    fn render_if_expr(&mut self, ei: &ExprIf) -> String {
        // Lower Rust 2024 `if cond && let pat = expr { body } [else { els }]` into nested
        // `if` / `if let` blocks preserving exact short-circuit left-to-right evaluation.
        if contains_let_chain(&ei.cond) {
            let mut parts = Vec::new();
            flatten_and_conjuncts(&ei.cond, &mut parts);
            if parts.len() > 1 {
                if ei.else_branch.is_none() {
                    return self.render_nested_let_chain(&parts, &ei.then_branch, None);
                }
                if block_is_diverging(&ei.then_branch) {
                    let then_chain = self.render_nested_let_chain(&parts, &ei.then_branch, None);
                    let saved_pending = std::mem::take(&mut self.pending_obligations);
                    let else_s = match &ei.else_branch {
                        Some((_, eb)) => match eb.as_ref() {
                            Expr::If(next_if) => self.render_if_expr(next_if),
                            Expr::Block(b) => self.render_block_isolated(&b.block),
                            other => self.render_expr(other),
                        },
                        None => unreachable!("checked else_branch.is_some()"),
                    };
                    let leaked = std::mem::take(&mut self.pending_obligations);
                    self.pending_obligations = saved_pending;
                    self.pending_obligations.extend(leaked);
                    return format!("{{ {then_chain}; {else_s} }}");
                }
                let res = self.fresh_let_chain_flag();
                let val_name = format!("{res}_v");
                let then_chain = self.render_nested_let_chain(&parts, &ei.then_branch, Some(&res));
                let saved_pending = std::mem::take(&mut self.pending_obligations);
                let else_s = match &ei.else_branch {
                    Some((_, eb)) => match eb.as_ref() {
                        Expr::If(next_if) => format!("{{ {} }}", self.render_if_expr(next_if)),
                        Expr::Block(b) => self.render_block_isolated(&b.block),
                        other => format!("{{ {} }}", self.render_expr(other)),
                    },
                    None => unreachable!("checked else_branch.is_some()"),
                };
                let leaked = std::mem::take(&mut self.pending_obligations);
                self.pending_obligations = saved_pending;
                self.pending_obligations.extend(leaked);
                return format!("{{ let mut {res} = None; {then_chain}; match {res} {{ Some({val_name}) => {val_name}, None => {else_s} }} }}");
            }
        }
        if let Expr::Let(el) = unwrap_parens(&ei.cond) {
            if pat_has_slice(&el.pat) && can_lower_slice_arm_pat(&el.pat) {
                let else_expr = match &ei.else_branch {
                    Some((_, eb)) => (**eb).clone(),
                    None => syn::parse_quote!(()),
                };
                let then_block = ei.then_branch.clone();
                let synth_match = ExprMatch {
                    attrs: Vec::new(),
                    match_token: syn::Token![match](ei.if_token.span),
                    expr: el.expr.clone(),
                    brace_token: syn::token::Brace(ei.then_branch.brace_token.span.join()),
                    arms: vec![
                        syn::Arm {
                            attrs: Vec::new(),
                            pat: (*el.pat).clone(),
                            guard: None,
                            fat_arrow_token: syn::Token![=>](ei.if_token.span),
                            body: Box::new(Expr::Block(syn::ExprBlock {
                                attrs: Vec::new(),
                                label: None,
                                block: then_block,
                            })),
                            comma: Some(syn::Token![,](ei.if_token.span)),
                        },
                        syn::Arm {
                            attrs: Vec::new(),
                            pat: Pat::Wild(syn::PatWild {
                                attrs: Vec::new(),
                                underscore_token: syn::Token![_](ei.if_token.span),
                            }),
                            guard: None,
                            fat_arrow_token: syn::Token![=>](ei.if_token.span),
                            body: Box::new(else_expr),
                            comma: None,
                        },
                    ],
                };
                if let Some(rendered) =
                    self.try_render_slice_match_expr(&synth_match, ei.else_branch.is_none())
                {
                    return rendered;
                }
            }
        }
        let cond = self.render_no_struct_cond(&ei.cond);
        self.push_type_scope();
        self.bind_let_cond_shadows(&ei.cond);
        let then_s = self.render_block_isolated(&ei.then_branch);
        self.pop_type_scope();
        let saved_pending = std::mem::take(&mut self.pending_obligations);
        let else_s = match &ei.else_branch {
            Some((_, eb)) => match eb.as_ref() {
                Expr::If(next_if) => format!(" else {}", self.render_if_expr(next_if)),
                Expr::Block(b) => format!(" else {}", self.render_block_isolated(&b.block)),
                other => format!(" else {{ {} }}", self.render_expr(other)),
            },
            None => String::new(),
        };
        let leaked = std::mem::take(&mut self.pending_obligations);
        self.pending_obligations = saved_pending;
        self.pending_obligations.extend(leaked);
        format!("if {cond} {then_s}{else_s}")
    }

    fn fresh_let_chain_flag(&self) -> String {
        let mut cand = "_lc_matched".to_owned();
        let mut n = 1usize;
        while self.lookup_local_info(&cand).is_some() {
            cand = format!("_lc_matched_{n}");
            n += 1;
        }
        cand
    }

    fn render_nested_let_chain(
        &mut self,
        parts: &[&Expr],
        then_branch: &Block,
        hit_flag: Option<&str>,
    ) -> String {
        let Some((head, tail)) = parts.split_first() else {
            return self.render_block_isolated(then_branch);
        };
        let cond = self.render_no_struct_cond(head);
        self.push_type_scope();
        self.bind_let_cond_shadows(head);
        let inner = if tail.is_empty() {
            let body = self.render_block_isolated(then_branch);
            match hit_flag {
                Some(res) => format!("{{ {res} = Some({body}) }}"),
                None => body,
            }
        } else {
            format!("{{ {} }}", self.render_nested_let_chain(tail, then_branch, hit_flag))
        };
        self.pop_type_scope();
        format!("if {cond} {inner}")
    }

    fn render_match_expr(&mut self, em: &ExprMatch) -> String {
        if let Some(rendered) = self.try_render_slice_match_expr(em, false) {
            return rendered;
        }
        let scrut_ty = self.infer_simple_expr_type(&em.expr);
        let scrut = self.render_no_struct_cond(&em.expr);
        let mut s = format!("match {scrut} {{\n");
        self.indent += 1;
        for arm in &em.arms {
            let line = pat_start_line(&arm.pat);
            let saved = std::mem::take(&mut self.out);
            self.flush_comments_before(line, false);
            let cmt = std::mem::replace(&mut self.out, saved);
            s.push_str(&cmt);
            s.push_str(&self.indent_str());
            s.push_str(&self.render_pat(&arm.pat));
            self.push_type_scope();
            self.bind_match_pat_safe_refs(&arm.pat, &em.expr, scrut_ty.as_deref());
            let saved_pending = std::mem::take(&mut self.pending_obligations);
            if let Some((_, guard)) = &arm.guard {
                s.push_str(" if ");
                s.push_str(&self.render_bool_expr(guard));
            }
            s.push_str(" => ");
            let arm_body = self.render_expr(&arm.body);
            if needs_block_in_match_arm(&arm.body, &arm_body) {
                s.push_str("{ ");
                s.push_str(&arm_body);
                s.push_str(" }");
            } else {
                s.push_str(&arm_body);
            }
            let leaked = std::mem::take(&mut self.pending_obligations);
            self.pending_obligations = saved_pending;
            self.pending_obligations.extend(leaked);
            self.pop_type_scope();
            s.push_str(",\n");
        }
        self.indent = self.indent.saturating_sub(1);
        s.push_str(&self.indent_str());
        s.push('}');
        s
    }

    fn render_no_struct_cond(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Struct(_) => format!("({})", self.render_expr(expr)),
            Expr::Path(ep)
                if ep.qself.is_none()
                    && ep.path.segments.len() == 1
                    && matches!(
                        ep.path.segments[0].ident.to_string().as_str(),
                        "tasks" | "spawn" | "comptime"
                    ) =>
            {
                format!("({})", self.render_expr(expr))
            }
            Expr::Field(ef)
                if matches!(
                    &ef.member,
                    Member::Named(id)
                        if matches!(id.to_string().as_str(), "tasks" | "spawn" | "comptime")
                ) =>
            {
                format!("({})", self.render_expr(expr))
            }
            _ => self.render_bool_expr(expr),
        }
    }

    fn render_bool_expr(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Paren(ep) => format!("({})", self.render_bool_expr(&ep.expr)),
            Expr::Group(eg) => self.render_bool_expr(&eg.expr),
            Expr::Unary(eu) if matches!(eu.op, UnOp::Not(_)) => {
                match self.classify_not_operand(&eu.expr) {
                    NotKind::Int => format!("~{}", self.render_expr(&eu.expr)),
                    _ => format!("!{}", self.render_bool_expr(&eu.expr)),
                }
            }
            Expr::Binary(eb) if matches!(eb.op, BinOp::And(_)) => format!(
                "{} && {}",
                self.render_bool_expr(&eb.left),
                self.render_bool_expr(&eb.right)
            ),
            Expr::Binary(eb) if matches!(eb.op, BinOp::Or(_)) => format!(
                "{} || {}",
                self.render_bool_expr(&eb.left),
                self.render_bool_expr(&eb.right)
            ),
            _ => self.render_expr(expr),
        }
    }

    fn render_for_iter(&mut self, expr: &Expr) -> String {
        let source = match expr {
            Expr::MethodCall(call) if call.method == "into_iter" && call.args.is_empty() => &*call.receiver,
            _ => expr,
        };
        if !self.owned_iter.is_empty() && self.safe_ref_depth_of_expr(source) == 0
            && self.infer_simple_expr_type(source).is_some_and(|ty| self.owned_iter.handles(&ty))
        {
            return format!("{}.into_iter()", self.render_no_struct_cond(source));
        }
        match expr {
            Expr::MethodCall(mc) if mc.args.is_empty() && matches!(mc.method.to_string().as_str(), "iter" | "into_iter" | "iter_mut") => {
                self.render_no_struct_cond(&mc.receiver)
            }
            _ => self.render_no_struct_cond(expr),
        }
    }

    fn render_call_args(&mut self, raw_args: &syn::punctuated::Punctuated<Expr, syn::Token![,]>) -> Vec<String> {
        raw_args
            .iter()
            .map(|arg| {
                if let Expr::Reference(er) = arg {
                    if er.mutability.is_some() {
                        return format!("mut {}", self.render_expr(&er.expr));
                    }
                }
                self.render_expr(arg)
            })
            .collect()
    }

    // Rust reborrows an existing mutable reference implicitly only when
    // the called signature calls for it. Shared and by-value uses differ.
    fn forward_reborrows(
        &self,
        key: (String, String),
        receiver: bool,
        raw: &syn::punctuated::Punctuated<Expr, syn::Token![,]>,
        args: &mut [String],
    ) {
        let skip = usize::from(receiver);
        if let Some(Some(modes)) = self.index.call_modes.get(&key) {
            if modes.len() == raw.len() + skip {
                for ((expr, arg), needs_mut) in raw.iter().zip(args.iter_mut()).zip(&modes[skip..]) {
                    if !needs_mut || arg.starts_with("mut ") {
                        continue;
                    }
                    let Expr::Path(path) = unwrap_parens(expr) else { continue };
                    let Some(id) = path.path.get_ident() else { continue };
                    if self
                        .lookup_local_info(&escape_ident(&id.to_string()))
                        .is_some_and(|local| local.mut_reference)
                    {
                        arg.insert_str(0, "mut ");
                    }
                }
            }
        }
        if let Some(Some(fn_muts)) = self.index.fn_mut_params.get(&key) {
            if fn_muts.len() == raw.len() + skip {
                for ((expr, arg), needs_fn_mut) in raw.iter().zip(args.iter_mut()).zip(&fn_muts[skip..]) {
                    if !needs_fn_mut || arg.starts_with("mut ") {
                        continue;
                    }
                    if matches!(unwrap_parens(expr), Expr::Closure(_)) {
                        arg.insert_str(0, "mut ");
                        continue;
                    }
                    if let Expr::Path(path) = unwrap_parens(expr) {
                        if path.path.get_ident().is_some() {
                            arg.insert_str(0, "mut ");
                        }
                    }
                }
            }
        }
    }

    fn is_default_call(&self, expr: &Expr) -> bool {
        let Expr::Call(call) = unwrap_parens(expr) else { return false };
        let Expr::Path(func) = call.func.as_ref() else { return false };
        if !call.args.is_empty() || func.qself.is_some() {
            return false;
        }
        let mut segments = func.path.segments.iter();
        segments.next_back().is_some_and(|s| s.ident == "default")
            && self.index.is_std_default(segments)
    }

    fn render_call(&mut self, ec: &syn::ExprCall) -> String {
        let line = ec.paren_token.span.open().start().line;
        let mut args = self.render_call_args(&ec.args);

        if let Expr::Path(ep) = ec.func.as_ref() {
            let segs: Vec<String> = ep.path.segments.iter().map(|s| s.ident.to_string()).collect();
            let joined = segs.join("::");
            if ep.qself.is_none() {
                if let Some((name, owners)) = segs.split_last() {
                    let name = escape_ident(name);
                    if !owners.is_empty() || self.lookup_local_info(&name).is_none() {
                        let owner = match owners.last().map(String::as_str) {
                            Some("Self") => self.self_ty_name.as_deref().unwrap_or("Self"),
                            other => other.unwrap_or_default(),
                        };
                        self.forward_reborrows((owner.to_owned(), name), false, &ec.args, &mut args);
                    }
                }
            }
            // Map well-known Rust constructors onto Slime idioms.
            match joined.as_str() {
                "String::from" | "std::string::String::from" => {
                    if let Some(arg) = args.first() {
                        return format!("{arg}.to_string()");
                    }
                }
                "String::new" | "std::string::String::new" => return "\"\".to_string()".to_owned(),
                "Vec::new" | "std::vec::Vec::new" => return "Vec.new()".to_owned(),
                "Vec::with_capacity" | "std::vec::Vec::with_capacity" => {
                    return format!("Vec.with_capacity({})", args.join(", "));
                }
                "HashMap::new" | "BTreeMap::new" | "std::collections::HashMap::new" | "std::collections::BTreeMap::new" => {
                    return "Map.new()".to_owned();
                }
                "HashSet::new" | "BTreeSet::new" | "std::collections::HashSet::new" | "std::collections::BTreeSet::new" => {
                    return "Set.new()".to_owned();
                }
                "Box::new" | "std::boxed::Box::new" => {
                    return format!("Box.new({})", args.join(", "));
                }
                "Some" | "Option::Some" | "std::option::Option::Some" | "core::option::Option::Some" => {
                    return format!("Some({})", args.join(", "));
                }
                "Ok" | "Result::Ok" | "std::result::Result::Ok" | "core::result::Result::Ok" => {
                    return format!("Ok({})", args.join(", "));
                }
                "Err" | "Result::Err" | "std::result::Result::Err" | "core::result::Result::Err" => {
                    return format!("Err({})", args.join(", "));
                }
                "std::mem::drop" | "core::mem::drop" | "drop" => {
                    return format!("let _ = {}", args.join(", "));
                }
                "std::mem::swap" | "core::mem::swap" => {
                    return format!("swap({})", args.join(", "));
                }
                "std::cmp::min" | "core::cmp::min" => return format!("min({})", args.join(", ")),
                "std::cmp::max" | "core::cmp::max" => return format!("max({})", args.join(", ")),
                "i8::from" | "i16::from" | "i32::from" | "i64::from" | "i128::from" | "isize::from"
                | "u8::from" | "u16::from" | "u32::from" | "u64::from" | "u128::from" | "usize::from"
                | "f32::from" | "f64::from" => {
                    if let (Some(ty), Some(arg)) = (joined.strip_suffix("::from"), args.first()) {
                        let wrapped = if ec.args.first().is_some_and(needs_parens_for_postfix) {
                            format!("({arg})")
                        } else {
                            arg.clone()
                        };
                        return format!("{wrapped}.to_{ty}()");
                    }
                }
                "char::from_u32" | "std::char::from_u32" | "core::char::from_u32" => {
                    self.flag("M_CHAR_API", line, "`char::from_u32` has no direct Slime stdlib equivalent yet");
                }
                _ => {}
            }
        }

        let callee = self.render_expr(&ec.func);
        format!("{callee}({})", args.join(", "))
    }

    /// Inference and rewriting share a dispatch check. In particular a
    /// range lookup returns a slice, not an element, and an imported trait
    /// can take precedence over a slice method reached via autoderef.
    fn lookup_value_type<'a>(&self, ty: &'a str, access: &syn::ExprMethodCall) -> Option<&'a str> {
        if self.in_unsafe || access.turbofish.is_some() || !self.dispatch.known(&access.method) {
            return None;
        }
        if ty.starts_with("Map<") && access.method == "get" && access.args.len() == 1 {
            return extract_map_val_type(ty);
        }
        let vector = ty.starts_with("Vec<")
            && !self.index.copy_types.contains_key("Vec")
            && !self.index.type_aliases.contains_key("Vec");
        if !vector && !ty.starts_with('[') {
            return None;
        }
        if access.args.is_empty() && (access.method == "first" || access.method == "last") {
            return extract_elem_type(ty);
        }
        if access.method != "get" || access.args.len() != 1 {
            return None;
        }
        let index = unwrap_parens(&access.args[0]);
        let literal = matches!(index, Expr::Lit(l) if matches!(&l.lit,
            Lit::Int(n) if n.suffix().is_empty() || n.suffix() == "usize"));
        if literal || self.infer_simple_expr_type(index)
            .is_some_and(|ty| self.index.resolve_type_alias(&ty) == "usize")
        {
            return extract_elem_type(ty);
        }
        None
    }

    /// Slime's checked access returns a value. A Copy record can still
    /// implement Clone with observable behavior, so require scalar clones.
    fn copied_lookup(&mut self, outer: &syn::ExprMethodCall) -> Option<String> {
        if outer.turbofish.is_some() || !outer.args.is_empty()
            || !(outer.method == "copied" || outer.method == "cloned")
        {
            return None;
        }
        let Expr::MethodCall(access) = unwrap_parens(&outer.receiver) else { return None };
        let ty = self.infer_simple_expr_type(&access.receiver)?;
        let element = self.lookup_value_type(self.index.resolve_type_alias(&ty), access)?;
        let element = self.index.resolve_type_alias(element);
        if !self.is_safe_copy_type(element)
            && !(outer.method == "copied" && element == "str")
            && !(outer.method == "cloned" && self.index.is_pure_derive_clone_lookup(element))
        {
            return None;
        }
        if outer.method == "cloned"
            && !is_copy_scalar(element)
            && !self.index.is_pure_derive_clone_lookup(element)
        {
            return None;
        }
        if access.method == "get" {
            return Some(self.render_expr(&outer.receiver));
        }
        let value = self.render_expr(&access.receiver);
        let value = if needs_parens_for_postfix(&access.receiver) { format!("({value})") } else { value };
        if access.method == "first" {
            return Some(format!("{value}.get(0usize)"));
        }
        if let Expr::Path(local) = access.receiver.as_ref() {
            if local.path.get_ident().is_some_and(|id| self.lookup_local_info(&escape_ident(&id.to_string())).is_some()) {
                return Some(format!("{value}.get({value}.len().saturating_sub(1usize))"));
            }
        }
        // Evaluate the receiver once, even for empty slices.
        let tmp = self.fresh_slice_tmp("_lookup", &[]);
        Some(format!("({{ let {tmp} = {value}; {tmp}.get({tmp}.len().saturating_sub(1usize)) }})"))
    }

    fn typed_text_parse(&self, call: &syn::ExprMethodCall, receiver: &str) -> Option<String> {
        if call.method != "parse" || !call.args.is_empty() || self.text_parsers.is_empty() {
            return None;
        }
        let args = &call.turbofish.as_ref()?.args;
        let syn::GenericArgument::Type(ty) = args.first()? else { return None };
        let target = translate_type(ty, self.self_ty_name.as_deref()).text;
        if args.len() != 1 || !self.text_parsers.contains_key(&target) {
            return None;
        }
        match self.infer_simple_expr_type(&call.receiver)?.as_str() {
            "str" => Some(format!("{target}.from_str({receiver})")),
            "String" if !self.file_local_names.contains("String") => {
                Some(format!("{target}.from_str({receiver}.as_str())"))
            }
            _ => None,
        }
    }

    fn custom_string(&self) -> bool {
        self.file_local_names.contains("String") || self.index.copy_types.contains_key("String")
    }

    fn text_pattern(&self, method: &str, call: &syn::ExprMethodCall, rendered: &str) -> Option<String> {
        if call.turbofish.is_some() || !matches!((method, call.args.len()),
            ("contains" | "starts_with" | "ends_with" | "find" | "rfind" | "split" | "split_once"
                | "strip_prefix" | "strip_suffix", 1) | ("replace", 2))
        {
            return None;
        }
        let receiver = self.infer_simple_expr_type(&call.receiver)?;
        let custom_string = self.custom_string();
        match self.index.resolve_type_alias(&receiver) {
            "str" => {}
            "String" if !custom_string => {}
            _ => return None,
        }
        let pattern = call.args.first()?;
        if let Expr::Lit(syn::ExprLit { lit: Lit::Char(c), .. }) = unwrap_parens(pattern) {
            return Some(escape_slime_plain_string(&c.value().to_string()));
        }
        // An iterator can retain the separator, so restrict temporary text
        // to calls that finish using the pattern before returning.
        let pat_ty = self.infer_simple_expr_type(pattern)?;
        if method == "split" || custom_string || self.index.resolve_type_alias(&pat_ty) != "char" {
            return None;
        }
        let text = self.fresh_slice_tmp("_pattern", &[]);
        Some(format!("({{ let mut {text} = String.new(); {text}.push({rendered}); {text} }}).as_str()"))
    }

    fn render_method_call(&mut self, emc: &syn::ExprMethodCall) -> String {
        if emc.method == "get_or_init" && emc.args.len() == 1 {
            if let Expr::Path(ep) = unwrap_parens(&emc.receiver) {
                if ep.qself.is_none() && ep.path.segments.len() == 1 {
                    let name = escape_ident(&ep.path.segments[0].ident.to_string());
                    if self.once_rewrites.contains(&name) && self.lookup_local_info(&name).is_none()
                    {
                        return name;
                    }
                }
            }
        }
        if let Some(first) = self.first_text_item(emc) {
            return first;
        }
        if let Some(mapped) = self.map_or(emc) {
            return mapped;
        }
        if let Some(value) = self.copied_lookup(emc) {
            return value;
        }
        let line = emc.method.span().start().line;
        let method = emc.method.to_string();
        let raw_recv = self.render_expr(&emc.receiver);
        let recv = if matches!(emc.receiver.as_ref(), Expr::Block(_) | Expr::Unsafe(_) | Expr::If(_) | Expr::Match(_)) {
            format!("({raw_recv})")
        } else {
            raw_recv
        };
        if let Some(search) = self.reverse_predicate(emc, &recv) {
            return search;
        }
        if let Some(parsed) = self.typed_text_parse(emc, &recv) {
            return parsed;
        }
        let is_bool_pred = emc.args.len() == 1
            && matches!(
                method.as_str(),
                "any" | "all" | "find" | "filter" | "position" | "rposition"
                    | "take_while" | "skip_while" | "partition" | "retain"
            );
        let mut args = if let Some(Expr::Closure(cl)) = emc.args.first().filter(|_| emc.args.len() == 1) {
            let hint = self.method_closure_hint(&method, &emc.receiver);
            if hint.is_some() || is_bool_pred {
                vec![self.render_closure_with_hint(cl, hint, is_bool_pred)]
            } else {
                self.render_call_args(&emc.args)
            }
        } else {
            self.render_call_args(&emc.args)
        };
        if let [argument] = args.as_slice() {
            if let Some(offset) = self.text_offset_call(&method, emc, &recv, argument) {
                return offset;
            }
        }
        if let Some(first) = args.first_mut() {
            if let Some(pattern) = self.text_pattern(&method, emc, first) {
                *first = pattern;
            }
            if let Some(ty) = self.infer_simple_expr_type(&emc.receiver) {
                let owner = self.index.resolve_type_alias(&ty).to_owned();
                self.forward_reborrows((owner, escape_ident(&method)), true, &emc.args, &mut args);
            }
        }
        let targs = match &emc.turbofish {
            Some(tf) => {
                let (rendered, note) = translate_path_args(
                    &syn::PathArguments::AngleBracketed(tf.clone()),
                    self.self_ty_name.as_deref(),
                    false,
                );
                if let Some((code, msg)) = note {
                    self.flag(code, line, msg);
                }
                rendered
            }
            None => String::new(),
        };

        if method == "unwrap_or"
            && targs.is_empty()
            && emc.args.len() == 1
            && matches!(&emc.args[0], Expr::Lit(syn::ExprLit { lit: Lit::Int(n), .. }) if n.suffix().is_empty())
        {
            let ty = self.infer_simple_expr_type(&emc.receiver);
            if let Some(inner) = ty.as_deref().and_then(extract_option_or_result_ok).filter(|t| is_concrete_int_ty(t)) {
                return format!("{recv}.unwrap_or({}{inner})", args[0]);
            }
        }

        // Direct idiomatic method rewrites for everyday Rust -> Slime (only when type-sound!).
        if args.is_empty() && targs.is_empty() {
            if let Some(test) = self.ascii_test(emc, &method, &recv) {
                return test;
            }
            match method.as_str() {
                "first" | "last" => {
                    if let Some(raw) = self.infer_simple_expr_type(&emc.receiver) {
                        let ty = self.index.resolve_type_alias(&raw);
                        if ty.starts_with('[') && self.lookup_value_type(ty, emc).is_some_and(|e| self.is_safe_copy_type(e)) {
                            if method == "first" {
                                return format!("{recv}.get(0usize)");
                            }
                            // Empty slices map to None via an out-of-bounds lookup.
                            // Snapshot the receiver so a call is evaluated only once.
                            let tmp = self.fresh_slice_tmp("_lookup", &[]);
                            return format!("({{ let {tmp} = {recv}; {tmp}.get({tmp}.len().wrapping_sub(1usize)) }})");
                        }
                    }
                }
                "to_owned" => {
                    let is_text = self
                        .infer_simple_expr_type(&emc.receiver)
                        .is_some_and(|t| {
                            matches!(self.index.resolve_type_alias(&t), "str" | "String")
                        });
                    if is_text {
                        return format!("{recv}.to_string()");
                    }
                    self.flag("M_TO_OWNED", line, "`to_owned()` on non-str/unknown receiver needs manual Slime conversion");
                }
                "into_string" => return format!("{recv}.to_string()"),
                "copied" => {
                    if self.is_safe_noop_copied_receiver(&emc.receiver) {
                        return recv;
                    }
                    self.flag("M_CLONED_COPIED", line, "`.copied()` requires verifying iterator/Option ownership semantics");
                }
                "cloned" => {
                    if self.is_safe_noop_cloned_receiver(&emc.receiver) {
                        return recv;
                    }
                    self.flag("M_CLONED_COPIED", line, "`.cloned()` requires verifying iterator/Option ownership semantics");
                }
                "into_boxed_str" => return format!("{recv}.to_string()"),
                "deref" => return recv,
                "as_mut" => return format!("{recv}.get_mut()"),
                "as_ref" => {
                    if self
                        .infer_simple_expr_type(&emc.receiver)
                        .is_some_and(|t| t.starts_with("RustAsTextArg"))
                    {
                        return format!("{recv}.as_ref()");
                    }
                    return recv;
                }
                _ => {}
            }
        }
        if args.len() == 1
            && targs.is_empty()
            && (method == "saturating_sub" || method == "saturating_add")
        {
            return format!("{recv}.{method}({})", args[0]);
        }
        let escaped_method = escape_ident(&method);
        format!("{recv}.{escaped_method}{targs}({})", args.join(", "))
    }

    fn render_cast(&mut self, expr: &Expr, ty: &syn::Type, line: usize) -> String {
        if let Some(folded) = self.try_fold_exact_cast(expr, ty) {
            return folded;
        }
        let inner = self.render_expr(expr);
        let wrapped = if needs_parens_for_postfix(expr) {
            format!("({inner})")
        } else {
            inner
        };
        let target = translate_type(ty, self.self_ty_name.as_deref()).text;
        let raw_src_ty = self.infer_simple_expr_type(expr);
        let src_ty = raw_src_ty
            .as_deref()
            .map(|s| self.index.resolve_type_alias(s).to_owned());
        match target.as_str() {
            "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64"
            | "u128" | "usize" | "f32" | "f64" | "char" => {
                if src_ty.as_deref() == Some("bool") && target != "char" && target != "f32" && target != "f64" {
                    if target == "u32" {
                        return format!("{wrapped}.to_u32()");
                    }
                    return format!("if {wrapped} {{ 1{target} }} else {{ 0{target} }}");
                }
                if let Some(source @ ("f32" | "f64")) = src_ty.as_deref() {
                    if is_concrete_int_ty(&target) {
                        self.flag("M_LOSSY_CAST", line, format!("Rust `as {target}` discards fractions, saturates at the limits and maps NaN to zero"));
                        return self.float_cast(&wrapped, source, &target);
                    }
                }
                if matches!(target.as_str(), "f32" | "f64") {
                    if let Some(val) = self.eval_exact_int_const(expr) {
                        let max_exact: u128 = if target == "f32" { 1 << 24 } else { 1 << 53 };
                        if val.unsigned_abs() <= max_exact {
                            return format!("{wrapped}.to_{target}()");
                        }
                    }
                }
                let widening_safe = int_lit_fits_target(expr, &target)
                    || src_ty.as_deref().is_some_and(|s| is_widening_cast_safe(s, &target));
                if widening_safe {
                    return format!("{wrapped}.to_{target}()");
                }
                // Slime's `.wrapping_to_<T>()` matches Rust's exact two's-complement `as`
                // semantics for all concrete integer-to-integer conversions across W32/W64.
                if is_concrete_int_ty(&target)
                    && src_ty.as_deref().is_some_and(is_concrete_int_ty)
                {
                    return format!("{wrapped}.wrapping_to_{target}()");
                }
                self.flag(
                    "M_LOSSY_CAST",
                    line,
                    format!("Rust `as {target}` may wrap/truncate, whereas Slime `.to_{target}()` traps on overflow"),
                );
                format!("{wrapped}.to_{target}()")
            }
            _ if target.starts_with("Ptr<") || target.starts_with("MutPtr<") => {
                self.flag("M_RAW_PTR", line, "raw pointer cast requires `trusted = true` boundary");
                format!("{wrapped} /* as {} */", sanitize_block_comment(&target))
            }
            _ if target.starts_with("fn(")
                || target.contains("dyn ")
                || target.contains("/*")
                || target.contains('<')
                || target.contains('[')
                || target.contains('(')
                || target == "_" =>
            {
                self.flag("M_CAST", line, format!("non-primitive cast `as {target}` needs manual review"));
                format!("{wrapped} /* as {} */", sanitize_block_comment(&target))
            }
            _ => {
                self.flag("M_CAST", line, format!("non-primitive cast `as {target}` needs manual review"));
                format!("{wrapped}.to_{target}()")
            }
        }
    }

    fn format_arg(&mut self, expr: Option<&Expr>, name: &str, spec: &str, line: usize) -> FormatSlot {
        let (value, ty) = if let Some(expr) = expr {
            (self.render_expr(expr), self.infer_simple_expr_type(expr))
        } else {
            let id = escape_ident(name);
            let ty = self.lookup_local_type(&id).map(str::to_owned);
            (id, ty)
        };
        let Some(ty) = ty else {
            return FormatSlot { prefix: "", expr: value, spec: None };
        };
        let resolved = self.index.resolve_type_alias(&ty).to_owned();
        if spec == "?" {
            if let Some(rendered) = self.render_debug_expr(&value, &resolved) {
                return FormatSlot { prefix: "", expr: rendered, spec: Some(String::new()) };
            }
        }
        if let Some((prefix, lowered_spec)) = lower_alt_radix_spec(spec, &resolved) {
            return FormatSlot {
                prefix,
                expr: value,
                spec: Some(lowered_spec),
            };
        }
        let key = crate::types::strip_generic_args(&resolved);
        if let Some(supported) = self.index.display_types.get(key) {
            if spec.is_empty() && *supported == Some(true)
                && !self.index.method_rets.contains_key(&(key.to_owned(), "to_string".into()))
            {
                return FormatSlot {
                    prefix: "",
                    expr: format!("({value}).to_string()"),
                    spec: None,
                };
            }
            if spec != "?" {
                self.flag("M_DISPLAY", line, "verify formatting mode and Display method resolution");
            }
        }
        FormatSlot { prefix: "", expr: value, spec: None }
    }

    pub(crate) fn render_macro(&mut self, mac: &syn::Macro, line: usize) -> String {
        let name = mac
            .path
            .segments
            .last()
            .map(|s| s.ident.to_string())
            .unwrap_or_default();

        match name.as_str() {
            "format" | "format_args" => {
                if let Some((fmt, pos, named)) = parse_format_macro_args(&mac.tokens) {
                    let formatted = render_format_with_spec(&fmt, &pos, &named, |e, name, spec| self.format_arg(e, name, spec, line));
                    for (code, msg) in formatted.flags {
                        self.flag(code, line, msg);
                    }
                    return formatted.text;
                }
                self.flag("M_MACRO_ARGS", line, format!("could not parse `{name}!` arguments"));
                format!("/* {name}!({}) */ \"\"", sanitize_block_comment(&mac.tokens.to_string()))
            }
            "println" | "print" | "eprintln" | "eprint" => {
                if name == "eprint" {
                    self.flag("M_EPRINT", line, "Slime has `eprintln` (with newline), not `eprint`");
                }
                if mac.tokens.is_empty() {
                    return format!("{name}(\"\")");
                }
                if let Some((fmt, pos, named)) = parse_format_macro_args(&mac.tokens) {
                    let formatted = render_format_with_spec(&fmt, &pos, &named, |e, name, spec| self.format_arg(e, name, spec, line));
                    for (code, msg) in formatted.flags {
                        self.flag(code, line, msg);
                    }
                    return format!("{name}({})", formatted.text);
                }
                self.flag("M_MACRO_ARGS", line, format!("could not parse `{name}!` arguments"));
                format!(
                    "{name}({})",
                    escape_slime_plain_string(&format!(
                        "/* {} */",
                        sanitize_block_comment(&mac.tokens.to_string())
                    ))
                )
            }
            "vec" => {
                let raw = mac.tokens.to_string();
                if raw.trim().is_empty() {
                    return "Vec.new()".to_owned();
                }
                if let Ok(rep) = syn::parse2::<VecRepeat>(mac.tokens.clone()) {
                    let v = self.render_expr(&rep.val);
                    let n = self.render_expr(&rep.len);
                    return format!("Vec.filled({v}, {n})");
                }
                if let Ok(elems) = syn::parse::Parser::parse2(
                    syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated,
                    mac.tokens.clone(),
                ) {
                    let rendered: Vec<String> = elems.iter().map(|e| self.render_expr(e)).collect();
                    return format!("[{}]", rendered.join(", "));
                }
                self.flag("M_MACRO_ARGS", line, "could not parse `vec!` arguments");
                format!("[{raw}]")
            }
            "assert" | "debug_assert" => {
                if let Ok(elems) = syn::parse::Parser::parse2(
                    syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated,
                    mac.tokens.clone(),
                ) {
                    let mut it = elems.iter();
                    if let Some(cond) = it.next() {
                        let c = self.render_expr(cond);
                        if let Some(msg) = it.next() {
                            return format!("assert {c}, {}", self.render_expr(msg));
                        }
                        return format!("assert {c}");
                    }
                }
                format!("assert {}", mac.tokens)
            }
            "assert_eq" | "debug_assert_eq" | "assert_ne" | "debug_assert_ne" => {
                let op = if name.ends_with("_ne") { "!=" } else { "==" };
                if let Ok(elems) = syn::parse::Parser::parse2(
                    syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated,
                    mac.tokens.clone(),
                ) {
                    let mut it = elems.iter();
                    if let (Some(lhs), Some(rhs)) = (it.next(), it.next()) {
                        let l = self.render_expr(lhs);
                        let r = self.render_expr(rhs);
                        if let Some(msg) = it.next() {
                            return format!("assert ({l}) {op} ({r}), {}", self.render_expr(msg));
                        }
                        return format!("assert ({l}) {op} ({r})");
                    }
                }
                self.flag("M_MACRO_ARGS", line, format!("could not parse `{name}!` arguments"));
                format!("assert {}", mac.tokens)
            }
            "matches" => {
                if let Ok(m) = syn::parse2::<MatchesArgs>(mac.tokens.clone()) {
                    if pat_has_slice(&m.pat) && can_lower_slice_arm_pat(&m.pat) {
                        let synth_span = mac.bang_token.span;
                        let synth_match = ExprMatch {
                            attrs: Vec::new(),
                            match_token: syn::Token![match](synth_span),
                            expr: Box::new(m.expr.clone()),
                            brace_token: syn::token::Brace(synth_span),
                            arms: vec![
                                syn::Arm {
                                    attrs: Vec::new(),
                                    pat: m.pat.clone(),
                                    guard: m.guard.clone().map(|g| (syn::Token![if](synth_span), Box::new(g))),
                                    fat_arrow_token: syn::Token![=>](synth_span),
                                    body: Box::new(syn::parse_quote!(true)),
                                    comma: Some(syn::Token![,](synth_span)),
                                },
                                syn::Arm {
                                    attrs: Vec::new(),
                                    pat: Pat::Wild(syn::PatWild {
                                        attrs: Vec::new(),
                                        underscore_token: syn::Token![_](synth_span),
                                    }),
                                    guard: None,
                                    fat_arrow_token: syn::Token![=>](synth_span),
                                    body: Box::new(syn::parse_quote!(false)),
                                    comma: None,
                                },
                            ],
                        };
                        if let Some(rendered) = self.try_render_slice_match_expr(&synth_match, false) {
                            return rendered;
                        }
                    }
                    let expr_s = self.render_no_struct_cond(&m.expr);
                    let pat_s = self.render_pat(&m.pat);
                    let guard_s = m
                        .guard
                        .as_ref()
                        .map(|g| format!(" if {}", self.render_expr(g)))
                        .unwrap_or_default();
                    return format!("match {expr_s} {{ {pat_s}{guard_s} => true, _ => false }}");
                }
                self.flag("M_MACRO_ARGS", line, "could not parse `matches!` arguments");
                format!("/* matches!({}) */ false", mac.tokens)
            }
            "dbg" => {
                if let Ok(e) = syn::parse2::<Expr>(mac.tokens.clone()) {
                    return format!("dbg({})", self.render_expr(&e));
                }
                format!("dbg({})", mac.tokens)
            }
            "concat" => {
                if let Some(s) = eval_concat_args(&mac.tokens) {
                    return escape_slime_plain_string(&s);
                }
                self.flag("M_MACRO_UNEXPANDED", line, "non-literal `concat!` requires manual expansion");
                escape_slime_plain_string(&format!("/* concat!({}) */", mac.tokens))
            }
            "stringify" => escape_slime_plain_string(&mac.tokens.to_string()),
            "module_path" => escape_slime_plain_string(&self.module_path),
            "cfg" => {
                let s = mac.tokens.to_string();
                let val = if s.contains("test") {
                    self.in_test_context
                } else {
                    false
                };
                self.flag("M_CFG_MACRO", line, format!("`cfg!({s})` evaluated statically; verify target condition"));
                val.to_string()
            }
            "panic" | "unreachable" | "todo" | "unimplemented" => {
                let msg = if mac.tokens.is_empty() {
                    escape_slime_plain_string(&name)
                } else if let Some((fmt, pos, named)) = parse_format_macro_args(&mac.tokens) {
                    let formatted = render_format_with_spec(&fmt, &pos, &named, |e, name, spec| self.format_arg(e, name, spec, line));
                    for (code, msg) in formatted.flags {
                        self.flag(code, line, msg);
                    }
                    formatted.text
                } else {
                    escape_slime_plain_string(&mac.tokens.to_string())
                };
                format!("assert false, {msg}")
            }
            "write" | "writeln" => {
                if let Ok(w) = syn::parse2::<WriteArgs>(mac.tokens.clone()) {
                    let dst = self.render_expr(&w.dst);
                    if w.rest.is_empty() {
                        if name == "writeln" {
                            return format!("{dst}.push_str(\"\\n\")");
                        }
                        return format!("{dst}.push_str(\"\")");
                    }
                    let suffix = if name == "writeln" { "\\n" } else { "" };
                    if let Some((fmt, pos, named)) = parse_format_macro_args(&w.rest) {
                        let fmt_with_nl = format!("{fmt}{suffix}");
                        let formatted = render_format_with_spec(&fmt_with_nl, &pos, &named, |e, name, spec| self.format_arg(e, name, spec, line));
                        for (code, msg) in formatted.flags {
                            self.flag(code, line, msg);
                        }
                        return format!("{dst}.push_str({})", formatted.text);
                    }
                } else if name == "writeln" {
                    if let Ok(dst_expr) = syn::parse2::<Expr>(mac.tokens.clone()) {
                        let dst = self.render_expr(&dst_expr);
                        return format!("{dst}.push_str(\"\\n\")");
                    }
                }
                self.flag("M_MACRO_UNEXPANDED", line, format!("`{name}!` needs explicit formatter call"));
                format!("/* {}!({}) */ ()", name, sanitize_block_comment(&mac.tokens.to_string()))
            }
            "include_str" | "include_bytes" | "env" => {
                self.flag("M_MACRO_UNEXPANDED", line, format!("`{name}!` should become Slime `embed(...)` or config param"));
                format!("/* {name}!({}) */ \"\"", sanitize_block_comment(&mac.tokens.to_string()))
            }
            "asm" | "global_asm" => {
                self.uses_trusted = true;
                self.flag("M_INLINE_ASM", line, "inline assembly requires `trusted = true` C primitive shim");
                format!("/* trusted asm!({}) */ ()", sanitize_block_comment(&mac.tokens.to_string()))
            }
            _ => {
                self.flag("M_MACRO_UNEXPANDED", line, format!("unexpanded macro `{name}!`"));
                format!("/* {name}!({}) */ ()", sanitize_block_comment(&mac.tokens.to_string()))
            }
        }
    }

    fn render_lit(&self, lit: &Lit) -> String {
        match lit {
            Lit::Str(s) => escape_slime_plain_string(&s.value()),
            Lit::ByteStr(bs) => {
                let bytes: Vec<String> = bs.value().iter().map(|b| format!("{b}u8")).collect();
                format!("[{}]", bytes.join(", "))
            }
            Lit::CStr(cs) => {
                let bytes: Vec<String> = cs
                    .value()
                    .to_bytes_with_nul()
                    .iter()
                    .map(|b| format!("{b}u8"))
                    .collect();
                format!("[{}]", bytes.join(", "))
            }
            Lit::Byte(b) => format!("{}u8", b.value()),
            Lit::Char(c) => {
                let ch = c.value();
                match ch {
                    '\'' => "'\\''".to_owned(),
                    '\\' => "'\\\\'".to_owned(),
                    '\n' => "'\\n'".to_owned(),
                    '\r' => "'\\r'".to_owned(),
                    '\t' => "'\\t'".to_owned(),
                    '\0' => "'\\0'".to_owned(),
                    other if (other as u32) < 0x20 || other == '\x7f' => {
                        format!("'\\x{:02x}'", other as u32)
                    }
                    other => format!("'{other}'"),
                }
            }
            Lit::Int(li) => {
                let suffix = li.suffix();
                let digits = li.base10_digits();
                if suffix.is_empty() {
                    li.to_string()
                } else {
                    format!("{digits}{suffix}")
                }
            }
            Lit::Float(lf) => {
                let suffix = lf.suffix();
                let mut digits = lf.base10_digits().to_owned();
                if digits.ends_with('.') {
                    digits.push('0');
                }
                if suffix.is_empty() {
                    digits
                } else {
                    format!("{digits}{suffix}")
                }
            }
            Lit::Bool(b) => b.value.to_string(),
            other => other.to_token_stream().to_string(),
        }
    }

    /// Renders a Rust pattern into Slime pattern syntax.
    pub fn render_pat(&mut self, pat: &Pat) -> String {
        match pat {
            Pat::Wild(_) => "_".to_owned(),
            Pat::Ident(pi) => {
                let mut_kw = if pi.mutability.is_some() { "mut " } else { "" };
                let name = escape_ident(&pi.ident.to_string());
                if pi.by_ref.is_none() && pi.mutability.is_none() && pi.subpat.is_none() {
                    if let Some(qualified) = self.enum_glob_variants.get(&name) {
                        return qualified.clone();
                    }
                }
                if let Some((_, sub)) = &pi.subpat {
                    format!("{mut_kw}{name} @ {}", self.render_pat(sub))
                } else {
                    format!("{mut_kw}{name}")
                }
            }
            Pat::Lit(pl) => self.render_lit(&pl.lit),
            Pat::Path(pp) => {
                let p = translate_expr_path(&pp.path, self.self_ty_name.as_deref()).0;
                if pp.path.segments.len() == 1 {
                    if let Some(qualified) = self.enum_glob_variants.get(&p) {
                        return qualified.clone();
                    }
                }
                p
            }
            Pat::Tuple(pt) => {
                let mut has_rest = false;
                let elems: Vec<String> = pt
                    .elems
                    .iter()
                    .map(|e| {
                        if matches!(e, Pat::Rest(_)) {
                            has_rest = true;
                            "_".to_owned()
                        } else {
                            self.render_pat(e)
                        }
                    })
                    .collect();
                if has_rest {
                    let line = pt.paren_token.span.open().start().line;
                    self.flag("M_UNSUPPORTED_PAT", line, "tuple rest pattern `..` mapped to `_`; verify tuple arity");
                }
                format!("({})", elems.join(", "))
            }
            Pat::TupleStruct(pts) => {
                let mut path = translate_expr_path(&pts.path, self.self_ty_name.as_deref()).0;
                if pts.path.segments.len() == 1 {
                    if let Some(qualified) = self.enum_glob_variants.get(&path) {
                        path = qualified.clone();
                    }
                }
                let elems: Vec<String> = pts
                    .elems
                    .iter()
                    .map(|e| {
                        if matches!(e, Pat::Rest(_)) {
                            "_".to_owned()
                        } else {
                            self.render_pat(e)
                        }
                    })
                    .collect();
                format!("{path}({})", elems.join(", "))
            }
            Pat::Struct(ps) => {
                let path = translate_expr_path(&ps.path, self.self_ty_name.as_deref()).0;
                let mut fields: Vec<String> = ps
                    .fields
                    .iter()
                    .map(|fp| {
                        let name = match &fp.member {
                            Member::Named(id) => escape_ident(&id.to_string()),
                            Member::Unnamed(idx) => format!("_{}", idx.index),
                        };
                        let p = self.render_pat(&fp.pat);
                        if fp.colon_token.is_none() {
                            p
                        } else {
                            format!("{name}: {p}")
                        }
                    })
                    .collect();
                if ps.rest.is_some() {
                    fields.push("..".to_owned());
                }
                format!("{path} {{ {} }}", fields.join(", "))
            }
            Pat::Slice(ps) => {
                let line = ps.bracket_token.span.open().start().line;
                self.flag("M_UNSUPPORTED_PAT", line, "slice pattern syntax is not directly supported in Slime");
                let elems: Vec<String> = ps.elems.iter().map(|e| self.render_pat(e)).collect();
                format!("[{}]", elems.join(", "))
            }
            Pat::Or(po) => {
                let cases: Vec<String> = po.cases.iter().map(|c| self.render_pat(c)).collect();
                cases.join(" | ")
            }
            Pat::Range(pr) => {
                let start = pr.start.as_ref().map(|e| self.render_expr(e)).unwrap_or_default();
                let end = pr.end.as_ref().map(|e| self.render_expr(e)).unwrap_or_default();
                let op = match pr.limits {
                    RangeLimits::HalfOpen(_) => "..",
                    RangeLimits::Closed(_) => "..=",
                };
                format!("{start}{op}{end}")
            }
            Pat::Reference(pr) => self.render_pat(&pr.pat),
            Pat::Paren(pp) => format!("({})", self.render_pat(&pp.pat)),
            Pat::Rest(_) => "..".to_owned(),
            Pat::Type(pt) => self.render_pat(&pt.pat),
            Pat::Macro(pm) => {
                let line = pm.mac.bang_token.span.start().line;
                let name = pm
                    .mac
                    .path
                    .segments
                    .last()
                    .map(|s| s.ident.to_string())
                    .unwrap_or_default();
                match name.as_str() {
                    "stringify" => escape_slime_plain_string(&pm.mac.tokens.to_string()),
                    "concat" => {
                        if let Some(s) = eval_concat_args(&pm.mac.tokens) {
                            escape_slime_plain_string(&s)
                        } else {
                            self.flag("M_MACRO_UNEXPANDED", line, "non-literal `concat!` pattern requires manual expansion");
                            escape_slime_plain_string(&format!("/* concat!({}) */", pm.mac.tokens))
                        }
                    }
                    _ => {
                        self.flag("M_UNSUPPORTED_PAT", line, format!("unexpanded pattern macro `{name}!`"));
                        pm.to_token_stream().to_string()
                    }
                }
            }
            other => {
                let line = pat_start_line(other);
                self.flag("M_UNSUPPORTED_PAT", line, "unhandled Rust pattern form");
                other.to_token_stream().to_string()
            }
        }
    }

    fn render_closure_param(&mut self, pat: &Pat) -> String {
        match pat {
            Pat::Type(pt) => {
                let p = self.render_pat(&pt.pat);
                let t = translate_type(&pt.ty, self.self_ty_name.as_deref()).text;
                format!("{p}: {t}")
            }
            other => self.render_pat(other),
        }
    }
}

struct VecRepeat {
    val: Expr,
    len: Expr,
}

impl syn::parse::Parse for VecRepeat {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let val: Expr = input.parse()?;
        let _semi: syn::Token![;] = input.parse()?;
        let len: Expr = input.parse()?;
        Ok(Self { val, len })
    }
}

pub(crate) struct MatchesArgs {
    pub(crate) expr: Expr,
    pub(crate) pat: Pat,
    pub(crate) guard: Option<Expr>,
}

impl syn::parse::Parse for MatchesArgs {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let expr: Expr = input.parse()?;
        let _comma: syn::Token![,] = input.parse()?;
        let pat = Pat::parse_multi_with_leading_vert(input)?;
        let guard = if input.peek(syn::Token![if]) {
            let _if: syn::Token![if] = input.parse()?;
            Some(input.parse()?)
        } else {
            None
        };
        let _trailing: Option<syn::Token![,]> = input.parse()?;
        Ok(Self { expr, pat, guard })
    }
}

pub(crate) struct WriteArgs {
    pub(crate) dst: Expr,
    pub(crate) rest: proc_macro2::TokenStream,
}

impl syn::parse::Parse for WriteArgs {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let dst: Expr = input.parse()?;
        let _comma: syn::Token![,] = input.parse()?;
        let rest: proc_macro2::TokenStream = input.parse()?;
        Ok(Self { dst, rest })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NotKind {
    Bool,
    Int,
    Unknown,
}

fn is_int_ty_name(t: &str) -> bool {
    matches!(
        t,
        "int"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
    )
}

fn unify_int_type(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) if x == y && is_int_ty_name(&x) => Some(x),
        (Some(x), Some(y)) if x == "int" && is_int_ty_name(&y) => Some(y),
        (Some(x), Some(y)) if is_int_ty_name(&x) && y == "int" => Some(x),
        _ => None,
    }
}

fn is_concrete_int_ty(ty: &str) -> bool {
    matches!(
        ty,
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize"
    )
}

fn unsigned_counterpart(ty: &str) -> Option<&'static str> {
    match ty {
        "i8" | "u8" => Some("u8"),
        "i16" | "u16" => Some("u16"),
        "i32" | "u32" => Some("u32"),
        "i64" | "u64" => Some("u64"),
        "i128" | "u128" => Some("u128"),
        "isize" | "usize" => Some("usize"),
        _ => None,
    }
}

fn pat_has_slice(pat: &Pat) -> bool {
    match pat {
        Pat::Slice(_) => true,
        Pat::Tuple(pt) => pt.elems.iter().any(pat_has_slice),
        Pat::TupleStruct(pts) => pts.elems.iter().any(pat_has_slice),
        Pat::Struct(ps) => ps.fields.iter().any(|f| pat_has_slice(&f.pat)),
        Pat::Or(po) => po.cases.iter().any(pat_has_slice),
        Pat::Reference(pr) => pat_has_slice(&pr.pat),
        Pat::Paren(pp) => pat_has_slice(&pp.pat),
        Pat::Type(pt) => pat_has_slice(&pt.pat),
        Pat::Ident(pi) => pi.subpat.as_ref().is_some_and(|(_, s)| pat_has_slice(s)),
        _ => false,
    }
}

fn unwrap_pat_wrappers(mut pat: &Pat) -> &Pat {
    loop {
        match pat {
            Pat::Reference(pr) => pat = &pr.pat,
            Pat::Paren(pp) => pat = &pp.pat,
            Pat::Type(pt) => pat = &pt.pat,
            _ => return pat,
        }
    }
}

struct SubIfLet {
    pat: String,
    access: String,
    binds: Vec<(bool, String)>,
}

struct SliceChecks {
    conds: Vec<String>,
    bindings: Vec<(bool, String, String)>,
    sub_if_lets: Vec<SubIfLet>,
}

struct SliceSplit<'a> {
    prefix: &'a [Pat],
    rest_binding: Option<(bool, String)>,
    suffix: &'a [Pat],
}

fn is_ident_rest_pat(pat: &Pat) -> Option<(bool, String)> {
    match unwrap_pat_wrappers(pat) {
        Pat::Ident(pi)
            if pi
                .subpat
                .as_ref()
                .is_some_and(|(_, s)| matches!(unwrap_pat_wrappers(s), Pat::Rest(_))) =>
        {
            Some((pi.mutability.is_some(), escape_ident(&pi.ident.to_string())))
        }
        _ => None,
    }
}

fn split_slice_elems<'a>(elems: &'a [Pat]) -> Option<SliceSplit<'a>> {
    let mut rest_idx = None;
    let mut rest_binding = None;
    for (i, el) in elems.iter().enumerate() {
        if matches!(unwrap_pat_wrappers(el), Pat::Rest(_)) {
            if rest_idx.is_some() {
                return None;
            }
            rest_idx = Some(i);
        } else if let Some((is_mut, name)) = is_ident_rest_pat(el) {
            if rest_idx.is_some() {
                return None;
            }
            rest_idx = Some(i);
            if name != "_" {
                rest_binding = Some((is_mut, name));
            }
        }
    }
    if let Some(ri) = rest_idx {
        Some(SliceSplit {
            prefix: &elems[..ri],
            rest_binding,
            suffix: &elems[ri + 1..],
        })
    } else {
        Some(SliceSplit {
            prefix: elems,
            rest_binding: None,
            suffix: &[],
        })
    }
}

fn is_supported_sub_pat_leaf(pat: &Pat) -> bool {
    match unwrap_pat_wrappers(pat) {
        Pat::Wild(_) | Pat::Rest(_) | Pat::Lit(_) | Pat::Path(_) => true,
        Pat::Ident(pi) => pi.subpat.is_none(),
        _ => false,
    }
}

fn is_supported_struct_or_tuple_struct_pat(pat: &Pat) -> bool {
    match unwrap_pat_wrappers(pat) {
        Pat::TupleStruct(pts) => {
            !pts.elems.iter().any(pat_has_slice) && pts.elems.iter().all(is_supported_sub_pat_leaf)
        }
        Pat::Struct(ps) => {
            !ps.fields.iter().any(|f| pat_has_slice(&f.pat))
                && ps.fields.iter().all(|f| is_supported_sub_pat_leaf(&f.pat))
        }
        _ => false,
    }
}

fn is_supported_slice_elem(pat: &Pat) -> bool {
    match unwrap_pat_wrappers(pat) {
        Pat::Wild(_) | Pat::Lit(_) | Pat::Path(_) => true,
        Pat::Ident(pi) => match &pi.subpat {
            None => true,
            Some((_, sub)) => is_supported_struct_or_tuple_struct_pat(sub),
        },
        Pat::TupleStruct(_) | Pat::Struct(_) => is_supported_struct_or_tuple_struct_pat(pat),
        _ => false,
    }
}

fn can_lower_slice_arm_pat(pat: &Pat) -> bool {
    match unwrap_pat_wrappers(pat) {
        Pat::Slice(ps) => {
            let elems: Vec<Pat> = ps.elems.iter().cloned().collect();
            split_slice_elems(&elems).is_some_and(|sp| {
                sp.prefix.iter().all(is_supported_slice_elem)
                    && sp.suffix.iter().all(is_supported_slice_elem)
            })
        }
        Pat::TupleStruct(pts) if pts.elems.len() == 1 && pat_has_slice(&pts.elems[0]) => {
            matches!(unwrap_pat_wrappers(&pts.elems[0]), Pat::Slice(_))
                && can_lower_slice_arm_pat(&pts.elems[0])
        }
        Pat::Tuple(pt) if pat_has_slice(pat) => pt.elems.iter().all(|el| {
            if pat_has_slice(el) {
                matches!(unwrap_pat_wrappers(el), Pat::Slice(_)) && can_lower_slice_arm_pat(el)
            } else {
                true
            }
        }),
        other if pat_has_slice(other) => false,
        _ => true,
    }
}

fn pat_has_duplicate_bindings(pat: &Pat) -> bool {
    fn walk(p: &Pat, seen: &mut std::collections::BTreeSet<String>) -> bool {
        match unwrap_pat_wrappers(p) {
            Pat::Ident(pi) => {
                let name = escape_ident(&pi.ident.to_string());
                if name != "_" && !seen.insert(name) {
                    return true;
                }
                pi.subpat.as_ref().is_some_and(|(_, s)| walk(s, seen))
            }
            Pat::Slice(ps) => ps.elems.iter().any(|e| walk(e, seen)),
            Pat::TupleStruct(pts) => pts.elems.iter().any(|e| walk(e, seen)),
            Pat::Struct(ps) => ps.fields.iter().any(|f| walk(&f.pat, seen)),
            Pat::Tuple(pt) => pt.elems.iter().any(|e| walk(e, seen)),
            _ => false,
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    walk(pat, &mut seen)
}

impl Emitter {
    fn is_plain_binding_ident(&self, pi: &syn::PatIdent) -> bool {
        if pi.subpat.is_some() {
            return false;
        }
        let raw = pi.ident.to_string();
        if raw == "_" {
            return true;
        }
        // Rust parses unit enum variants (`None`, `Foo`) and `const` items as
        // single-segment `Pat::Ident`; route them through `match` instead of `let`.
        if raw == "None" || raw.starts_with(|c: char| c.is_ascii_uppercase()) {
            return false;
        }
        let escaped = escape_ident(&raw);
        !self.index.const_types.contains_key(&escaped)
            && !self.index.const_types.contains_key(&raw)
    }

    fn fresh_slice_tmp(&self, base: &str, avoid: &[&str]) -> String {
        let mut cand = base.to_owned();
        let mut n = 1usize;
        while avoid.contains(&cand.as_str()) || self.lookup_local_info(&cand).is_some() {
            cand = format!("{base}_{n}");
            n += 1;
        }
        cand
    }

    fn collect_pat_bound_names(pat: &Pat, out: &mut Vec<String>) {
        match unwrap_pat_wrappers(pat) {
            Pat::Ident(pi) => {
                let name = escape_ident(&pi.ident.to_string());
                if name != "_" {
                    out.push(name);
                }
                if let Some((_, sub)) = &pi.subpat {
                    Self::collect_pat_bound_names(sub, out);
                }
            }
            Pat::Slice(ps) => {
                for e in &ps.elems {
                    Self::collect_pat_bound_names(e, out);
                }
            }
            Pat::TupleStruct(pts) => {
                for e in &pts.elems {
                    Self::collect_pat_bound_names(e, out);
                }
            }
            Pat::Struct(ps) => {
                for f in &ps.fields {
                    Self::collect_pat_bound_names(&f.pat, out);
                }
            }
            Pat::Tuple(pt) => {
                for e in &pt.elems {
                    Self::collect_pat_bound_names(e, out);
                }
            }
            _ => {}
        }
    }

    fn collect_pat_bound_ident_mut(pat: &Pat, out: &mut Vec<(bool, String)>) {
        match unwrap_pat_wrappers(pat) {
            Pat::Ident(pi) => {
                let name = escape_ident(&pi.ident.to_string());
                if name != "_" {
                    out.push((pi.mutability.is_some(), name));
                }
                if let Some((_, sub)) = &pi.subpat {
                    Self::collect_pat_bound_ident_mut(sub, out);
                }
            }
            Pat::Slice(ps) => {
                for e in &ps.elems {
                    Self::collect_pat_bound_ident_mut(e, out);
                }
            }
            Pat::TupleStruct(pts) => {
                for e in &pts.elems {
                    Self::collect_pat_bound_ident_mut(e, out);
                }
            }
            Pat::Struct(ps) => {
                for f in &ps.fields {
                    Self::collect_pat_bound_ident_mut(&f.pat, out);
                }
            }
            Pat::Tuple(pt) => {
                for e in &pt.elems {
                    Self::collect_pat_bound_ident_mut(e, out);
                }
            }
            _ => {}
        }
    }

    fn build_slice_checks(&mut self, scrut: &str, ps: &syn::PatSlice) -> Option<SliceChecks> {
        let elems: Vec<Pat> = ps.elems.iter().cloned().collect();
        let sp = split_slice_elems(&elems)?;
        if !sp.prefix.iter().all(is_supported_slice_elem)
            || !sp.suffix.iter().all(is_supported_slice_elem)
        {
            return None;
        }
        let has_rest = elems
            .iter()
            .any(|e| matches!(unwrap_pat_wrappers(e), Pat::Rest(_)) || is_ident_rest_pat(e).is_some());
        let mut conds = Vec::new();
        let plen = sp.prefix.len();
        let slen = sp.suffix.len();
        if has_rest {
            if plen + slen > 0 {
                conds.push(format!("{scrut}.len() >= {}usize", plen + slen));
            }
        } else {
            conds.push(format!("{scrut}.len() == {plen}usize"));
        }
        let mut bindings = Vec::new();
        let mut sub_if_lets = Vec::new();
        let mut push_elem = |this: &mut Self, elem: &Pat, access: String| match unwrap_pat_wrappers(elem) {
            Pat::Wild(_) => {}
            Pat::Lit(pl) => conds.push(format!("{access} == {}", this.render_lit(&pl.lit))),
            Pat::Path(pp) => {
                let p = translate_expr_path(&pp.path, this.self_ty_name.as_deref()).0;
                conds.push(format!("match {access} {{ {p} => true, _ => false }}"));
            }
            Pat::Ident(pi) if this.is_plain_binding_ident(pi) => {
                let name = escape_ident(&pi.ident.to_string());
                if name != "_" {
                    bindings.push((pi.mutability.is_some(), name, access));
                }
            }
            Pat::Ident(pi) if pi.subpat.is_some() => {
                let name = escape_ident(&pi.ident.to_string());
                let (_, sub) = pi.subpat.as_ref().expect("checked is_some");
                let p = this.render_pat(sub);
                let mut sub_binds = Vec::new();
                Self::collect_pat_bound_ident_mut(sub, &mut sub_binds);
                if name != "_" {
                    bindings.push((pi.mutability.is_some(), name.clone(), access));
                    sub_if_lets.push(SubIfLet {
                        pat: p,
                        access: name,
                        binds: sub_binds,
                    });
                } else {
                    sub_if_lets.push(SubIfLet {
                        pat: p,
                        access,
                        binds: sub_binds,
                    });
                }
            }
            Pat::Ident(_) | Pat::TupleStruct(_) | Pat::Struct(_) => {
                let p = this.render_pat(elem);
                let mut sub_binds = Vec::new();
                Self::collect_pat_bound_ident_mut(elem, &mut sub_binds);
                sub_if_lets.push(SubIfLet {
                    pat: p,
                    access,
                    binds: sub_binds,
                });
            }
            _ => {}
        };
        for (i, elem) in sp.prefix.iter().enumerate() {
            push_elem(self, elem, format!("{scrut}[{i}usize]"));
        }
        for (j, elem) in sp.suffix.iter().enumerate() {
            let off = slen - j;
            push_elem(self, elem, format!("{scrut}[{scrut}.len() - {off}usize]"));
        }
        drop(push_elem);
        if let Some((is_mut, rname)) = sp.rest_binding {
            let slice_expr = if slen == 0 {
                format!("{scrut}[{plen}usize..{scrut}.len()]")
            } else {
                format!("{scrut}[{plen}usize..({scrut}.len() - {slen}usize)]")
            };
            bindings.push((is_mut, rname, slice_expr));
        }
        Some(SliceChecks {
            conds,
            bindings,
            sub_if_lets,
        })
    }

    fn try_emit_slice_let_else(
        &mut self,
        local: &syn::Local,
        init: &syn::LocalInit,
        diverge: &Expr,
        line: usize,
    ) -> bool {
        if !pat_has_slice(&local.pat)
            || !can_lower_slice_arm_pat(&local.pat)
            || pat_has_duplicate_bindings(&local.pat)
        {
            return false;
        }
        let mut bound_names = Vec::new();
        Self::collect_pat_bound_names(&local.pat, &mut bound_names);
        let avoid: Vec<&str> = bound_names.iter().map(String::as_str).collect();
        let scrut_tmp = self.fresh_slice_tmp("_sl_scrut", &avoid);
        let (outer_ctor, slice_pat) = match unwrap_pat_wrappers(&local.pat) {
            Pat::Slice(ps) => (None, ps),
            Pat::TupleStruct(pts) if pts.elems.len() == 1 => match unwrap_pat_wrappers(&pts.elems[0]) {
                Pat::Slice(ps) => {
                    let path = translate_expr_path(&pts.path, self.self_ty_name.as_deref()).0;
                    (Some(path), ps)
                }
                _ => return false,
            },
            _ => return false,
        };
        let Some(checks) = self.build_slice_checks(&scrut_tmp, slice_pat) else {
            return false;
        };
        let SliceChecks {
            conds,
            bindings,
            sub_if_lets,
        } = checks;
        let saved_pending = std::mem::take(&mut self.pending_obligations);
        let val = self.render_expr(&init.expr);
        let div_s = if let Expr::Block(eb) = diverge {
            self.render_block_isolated(&eb.block)
        } else {
            format!("{{ {} }}", self.render_expr(diverge))
        };
        let leaked = std::mem::take(&mut self.pending_obligations);
        self.pending_obligations = saved_pending;
        self.pending_obligations.extend(leaked);
        let ob_prefix = self.drain_pending_obligations();
        if !ob_prefix.is_empty() {
            self.out.push_str(&ob_prefix);
        }
        if let Some(ctor) = outer_ctor {
            let wrap_tmp = self.fresh_slice_tmp("_sl_wrap", &avoid);
            let inner_tmp = self.fresh_slice_tmp(&format!("{scrut_tmp}_in"), &avoid);
            self.write_indent();
            self.out.push_str(&format!("let {wrap_tmp} = {val}"));
            self.flush_trailing_comment(line);
            self.out.push('\n');
            self.write_indent();
            self.out.push_str(&format!(
                "let {scrut_tmp} = match {wrap_tmp} {{ {ctor}({inner_tmp}) => {inner_tmp}, _ => {div_s} }}\n"
            ));
        } else {
            self.write_indent();
            self.out.push_str(&format!("let {scrut_tmp} = {val}"));
            self.flush_trailing_comment(line);
            self.out.push('\n');
        }
        if !conds.is_empty() {
            self.write_indent();
            self.out.push_str(&format!("if !({}) {div_s}\n", conds.join(" && ")));
        }
        for (is_mut, name, expr_s) in bindings {
            let mut_kw = if is_mut { "mut " } else { "" };
            self.write_indent();
            self.out.push_str(&format!("let {mut_kw}{name} = {expr_s}\n"));
        }
        for sub in sub_if_lets {
            let SubIfLet {
                pat: sub_pat,
                access,
                binds: sub_binds,
            } = sub;
            self.write_indent();
            if sub_binds.is_empty() {
                self.out.push_str(&format!(
                    "match {access} {{ {sub_pat} => (), _ => {div_s} }}\n"
                ));
            } else if sub_binds.len() == 1 {
                let (is_mut, bname) = &sub_binds[0];
                let mk = if *is_mut { "mut " } else { "" };
                self.out.push_str(&format!(
                    "let {mk}{bname} = match {access} {{ {sub_pat} => {bname}, _ => {div_s} }}\n"
                ));
            } else {
                let lhs_parts: Vec<String> = sub_binds
                    .iter()
                    .map(|(m, n)| if *m { format!("mut {n}") } else { n.clone() })
                    .collect();
                let rhs_parts: Vec<&str> = sub_binds.iter().map(|(_, n)| n.as_str()).collect();
                self.out.push_str(&format!(
                    "let ({}) = match {access} {{ {sub_pat} => ({}), _ => {div_s} }}\n",
                    lhs_parts.join(", "),
                    rhs_parts.join(", ")
                ));
            }
        }
        self.bind_pat_shadow_types(&local.pat);
        true
    }

    fn try_render_slice_match_expr(&mut self, em: &ExprMatch, is_stmt_void: bool) -> Option<String> {
        if !em.arms.iter().any(|a| pat_has_slice(&a.pat)) {
            return None;
        }
        if !em
            .arms
            .iter()
            .all(|a| can_lower_slice_arm_pat(&a.pat) && !pat_has_duplicate_bindings(&a.pat))
        {
            return None;
        }
        let mut avoid_owned = Vec::new();
        for arm in &em.arms {
            Self::collect_pat_bound_names(&arm.pat, &mut avoid_owned);
        }
        let avoid: Vec<&str> = avoid_owned.iter().map(String::as_str).collect();
        let scrut_tmp = self.fresh_slice_tmp("_m_scrut", &avoid);
        let done_tmp = self.fresh_slice_tmp("_m_done", &avoid);
        let res_tmp = self.fresh_slice_tmp("_m_res", &avoid);
        let all_diverging = em.arms.iter().all(|a| expr_is_diverging(&a.body));
        let needs_res = !is_stmt_void && !all_diverging;
        let last_catchall = em.arms.last().is_some_and(|a| {
            a.guard.is_none()
                && match unwrap_pat_wrappers(&a.pat) {
                    Pat::Wild(_) => true,
                    Pat::Ident(pi) => self.is_plain_binding_ident(pi),
                    _ => false,
                }
        });
        let arm_count = em.arms.len();
        let scrut = self.render_no_struct_cond(&em.expr);
        let mut s = String::from("{\n");
        self.indent += 1;
        s.push_str(&self.indent_str());
        s.push_str(&format!("let {scrut_tmp} = {scrut}\n"));
        s.push_str(&self.indent_str());
        s.push_str(&format!("let mut {done_tmp} = false\n"));
        if needs_res {
            s.push_str(&self.indent_str());
            s.push_str(&format!("let mut {res_tmp} = None\n"));
        }
        let mut catchall_tail = None;
        for (idx, arm) in em.arms.iter().enumerate() {
            let line = pat_start_line(&arm.pat);
            let saved = std::mem::take(&mut self.out);
            self.flush_comments_before(line, false);
            let cmt = std::mem::replace(&mut self.out, saved);
            s.push_str(&cmt);
            let is_last = idx + 1 == arm_count;
            if is_last && last_catchall && needs_res {
                self.push_type_scope();
                self.bind_pat_shadow_types(&arm.pat);
                let saved_pending = std::mem::take(&mut self.pending_obligations);
                let body = self.render_expr(&arm.body);
                let leaked = std::mem::take(&mut self.pending_obligations);
                self.pending_obligations = saved_pending;
                self.pending_obligations.extend(leaked);
                self.pop_type_scope();
                let bind = match unwrap_pat_wrappers(&arm.pat) {
                    Pat::Ident(pi) if pi.ident != "_" => {
                        let nm = escape_ident(&pi.ident.to_string());
                        let mk = if pi.mutability.is_some() { "mut " } else { "" };
                        format!("let {mk}{nm} = {scrut_tmp}; ")
                    }
                    _ => String::new(),
                };
                catchall_tail = Some(format!("{{ {bind}{body} }}"));
                break;
            }
            self.push_type_scope();
            self.bind_pat_shadow_types(&arm.pat);
            let saved_pending = std::mem::take(&mut self.pending_obligations);
            let action = if needs_res && !expr_is_diverging(&arm.body) {
                let body = self.render_expr(&arm.body);
                if is_void_like_stmt(&arm.body) || needs_block_in_match_arm(&arm.body, &body) {
                    format!("{body}; {res_tmp} = Some(()); {done_tmp} = true")
                } else {
                    format!("{res_tmp} = Some({body}); {done_tmp} = true")
                }
            } else {
                let body = self.render_expr(&arm.body);
                if expr_is_diverging(&arm.body) {
                    body
                } else {
                    format!("{body}; {done_tmp} = true")
                }
            };
            let guarded_action = if let Some((_, guard)) = &arm.guard {
                let g = self.render_expr(guard);
                format!("if {g} {{ {action} }}")
            } else {
                action
            };
            let arm_stmt = match unwrap_pat_wrappers(&arm.pat) {
                Pat::Slice(ps) => {
                    let SliceChecks {
                        conds,
                        bindings,
                        sub_if_lets,
                    } = self.build_slice_checks(&scrut_tmp, ps)?;
                    let mut inner = guarded_action;
                    for sub in sub_if_lets.into_iter().rev() {
                        inner = format!("if let {} = {} {{ {inner} }}", sub.pat, sub.access);
                    }
                    let mut bind_str = String::new();
                    for (is_mut, name, access) in bindings {
                        let mk = if is_mut { "mut " } else { "" };
                        bind_str.push_str(&format!("let {mk}{name} = {access}; "));
                    }
                    let body_with_binds = format!("{bind_str}{inner}");
                    if conds.is_empty() {
                        body_with_binds
                    } else {
                        format!("if {} {{ {body_with_binds} }}", conds.join(" && "))
                    }
                }
                Pat::TupleStruct(pts) if pts.elems.len() == 1 && pat_has_slice(&pts.elems[0]) => {
                    let ctor = translate_expr_path(&pts.path, self.self_ty_name.as_deref()).0;
                    let inner_tmp = self.fresh_slice_tmp(&format!("{scrut_tmp}_in"), &avoid);
                    let Pat::Slice(ps) = unwrap_pat_wrappers(&pts.elems[0]) else {
                        return None;
                    };
                    let SliceChecks {
                        conds,
                        bindings,
                        sub_if_lets,
                    } = self.build_slice_checks(&inner_tmp, ps)?;
                    let mut inner = guarded_action;
                    for sub in sub_if_lets.into_iter().rev() {
                        inner = format!("if let {} = {} {{ {inner} }}", sub.pat, sub.access);
                    }
                    let mut bind_str = String::new();
                    for (is_mut, name, access) in bindings {
                        let mk = if is_mut { "mut " } else { "" };
                        bind_str.push_str(&format!("let {mk}{name} = {access}; "));
                    }
                    let check = if conds.is_empty() {
                        format!("{bind_str}{inner}")
                    } else {
                        format!("if {} {{ {bind_str}{inner} }}", conds.join(" && "))
                    };
                    format!("if let {ctor}({inner_tmp}) = {scrut_tmp} {{ {check} }}")
                }
                Pat::Tuple(pt) if pat_has_slice(&arm.pat) => {
                    let mut conds = Vec::new();
                    let mut bindings = Vec::new();
                    let mut sub_if_lets = Vec::new();
                    for (k, el) in pt.elems.iter().enumerate() {
                        let access = format!("{scrut_tmp}.{k}");
                        match unwrap_pat_wrappers(el) {
                            Pat::Wild(_) => {}
                            Pat::Slice(ps) => {
                                let sc = self.build_slice_checks(&access, ps)?;
                                conds.extend(sc.conds);
                                bindings.extend(sc.bindings);
                                sub_if_lets.extend(sc.sub_if_lets);
                            }
                            Pat::Ident(pi) if self.is_plain_binding_ident(pi) => {
                                let nm = escape_ident(&pi.ident.to_string());
                                if nm != "_" {
                                    bindings.push((pi.mutability.is_some(), nm, access));
                                }
                            }
                            _ => {
                                let p = self.render_pat(el);
                                sub_if_lets.push(SubIfLet {
                                    pat: p,
                                    access,
                                    binds: Vec::new(),
                                });
                            }
                        }
                    }
                    let mut inner = guarded_action;
                    for sub in sub_if_lets.into_iter().rev() {
                        inner = format!("if let {} = {} {{ {inner} }}", sub.pat, sub.access);
                    }
                    let mut bind_str = String::new();
                    for (is_mut, name, access) in bindings {
                        let mk = if is_mut { "mut " } else { "" };
                        bind_str.push_str(&format!("let {mk}{name} = {access}; "));
                    }
                    let body_with_binds = format!("{bind_str}{inner}");
                    if conds.is_empty() {
                        body_with_binds
                    } else {
                        format!("if {} {{ {body_with_binds} }}", conds.join(" && "))
                    }
                }
                Pat::Wild(_) => format!("{{ {guarded_action} }}"),
                Pat::Ident(pi) if self.is_plain_binding_ident(pi) => {
                    let nm = escape_ident(&pi.ident.to_string());
                    if nm == "_" {
                        format!("{{ {guarded_action} }}")
                    } else {
                        let mk = if pi.mutability.is_some() { "mut " } else { "" };
                        format!("{{ let {mk}{nm} = {scrut_tmp}; {guarded_action} }}")
                    }
                }
                _ => {
                    let p = self.render_pat(&arm.pat);
                    format!("match {scrut_tmp} {{ {p} => {{ {guarded_action} }}, _ => () }}")
                }
            };
            let leaked = std::mem::take(&mut self.pending_obligations);
            self.pending_obligations = saved_pending;
            self.pending_obligations.extend(leaked);
            self.pop_type_scope();
            s.push_str(&self.indent_str());
            s.push_str(&format!("if !{done_tmp} {{ {arm_stmt} }}\n"));
        }
        if needs_res {
            let val_tmp = self.fresh_slice_tmp("_m_val", &avoid);
            let fallback = catchall_tail.unwrap_or_else(|| {
                "{ loop { assert false, \"unreachable match arm\" } }".to_owned()
            });
            s.push_str(&self.indent_str());
            s.push_str(&format!(
                "match {res_tmp} {{ Some({val_tmp}) => {val_tmp}, None => {fallback} }}\n"
            ));
        }
        self.indent = self.indent.saturating_sub(1);
        s.push_str(&self.indent_str());
        s.push('}');
        Some(s)
    }
}

fn wrap_fixed_int_const(val: i128, dst: &str) -> Option<String> {
    let lit = match dst {
        "i8" => format!("{}i8", val as i8),
        "i16" => format!("{}i16", val as i16),
        "i32" => format!("{}i32", val as i32),
        "i64" => format!("{}i64", val as i64),
        "i128" => format!("{val}i128"),
        "u8" => format!("{}u8", val as u8),
        "u16" => format!("{}u16", val as u16),
        "u32" => format!("{}u32", val as u32),
        "u64" => format!("{}u64", val as u64),
        "u128" => format!("{}u128", val as u128),
        _ => return None,
    };
    Some(lit)
}

fn int_val_fits_target(val: i128, dst: &str) -> bool {
    match dst {
        "i8" => (i8::MIN as i128..=i8::MAX as i128).contains(&val),
        "i16" => (i16::MIN as i128..=i16::MAX as i128).contains(&val),
        "i32" | "isize" => (i32::MIN as i128..=i32::MAX as i128).contains(&val),
        "i64" => (i64::MIN as i128..=i64::MAX as i128).contains(&val),
        "i128" => true,
        "u8" => (0..=u8::MAX as i128).contains(&val),
        "u16" => (0..=u16::MAX as i128).contains(&val),
        "u32" | "usize" => (0..=u32::MAX as i128).contains(&val),
        "u64" => (0..=u64::MAX as i128).contains(&val),
        "u128" => val >= 0,
        _ => false,
    }
}

fn is_widening_cast_safe(src: &str, dst: &str) -> bool {
    if src == dst {
        return true;
    }
    matches!(
        (src, dst),
        ("u8", "u16" | "u32" | "u64" | "u128" | "usize" | "i16" | "i32" | "i64" | "i128" | "isize" | "f32" | "f64")
            | ("u16", "u32" | "u64" | "u128" | "usize" | "i32" | "i64" | "i128" | "isize" | "f32" | "f64")
            | ("u32", "u64" | "u128" | "usize" | "i64" | "i128" | "f64")
            | ("i8", "i16" | "i32" | "i64" | "i128" | "isize" | "f32" | "f64")
            | ("i16", "i32" | "i64" | "i128" | "isize" | "f32" | "f64")
            | ("i32", "i64" | "i128" | "isize" | "f64")
            | ("usize", "u64" | "u128" | "i128")
            | ("isize", "i64" | "i128")
            | ("f32", "f64")
            | ("u8", "char")
            | ("char", "u32" | "u64" | "u128" | "i32" | "i64" | "i128")
            | ("bool", "u32")
    )
}

fn int_lit_fits_target(expr: &Expr, dst: &str) -> bool {
    let unwrapped = unwrap_parens(expr);
    if let Expr::Unary(eu) = unwrapped {
        if matches!(eu.op, UnOp::Neg(_)) {
            if let Expr::Lit(el) = unwrap_parens(&eu.expr) {
                if let Lit::Int(li) = &el.lit {
                    if let Ok(mag) = li.base10_parse::<u128>() {
                        let max_neg = match dst {
                            "i8" => (i8::MAX as u128) + 1,
                            "i16" => (i16::MAX as u128) + 1,
                            "i32" | "isize" => (i32::MAX as u128) + 1,
                            "i64" => (i64::MAX as u128) + 1,
                            "i128" => (i128::MAX as u128) + 1,
                            _ => return false,
                        };
                        return mag <= max_neg;
                    }
                }
            }
        }
        return false;
    }
    let Expr::Lit(el) = unwrapped else {
        return false;
    };
    let Lit::Int(li) = &el.lit else {
        return false;
    };
    let Ok(val) = li.base10_parse::<u128>() else {
        return false;
    };
    let max = match dst {
        "u8" => u8::MAX as u128,
        "u16" => u16::MAX as u128,
        "u32" | "usize" => u32::MAX as u128,
        "u64" => u64::MAX as u128,
        "u128" => u128::MAX,
        "i8" => i8::MAX as u128,
        "i16" => i16::MAX as u128,
        "i32" | "isize" => i32::MAX as u128,
        "i64" => i64::MAX as u128,
        "i128" => i128::MAX as u128,
        _ => return false,
    };
    val <= max
}

fn extract_option_or_result_ok(ty: &str) -> Option<&str> {
    if let Some(inner) = ty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
        return Some(inner.trim());
    }
    if let Some(inner) = ty.strip_prefix("Result<").and_then(|s| s.strip_suffix('>')) {
        let mut depth = 0usize;
        for (idx, ch) in inner.char_indices() {
            match ch {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => return Some(inner[..idx].trim()),
                _ => {}
            }
        }
        return Some(inner.trim());
    }
    None
}

fn contains_let_chain(cond: &Expr) -> bool {
    match unwrap_parens(cond) {
        Expr::Binary(eb) if matches!(eb.op, BinOp::And(_)) => {
            matches!(unwrap_parens(&eb.left), Expr::Let(_))
                || matches!(unwrap_parens(&eb.right), Expr::Let(_))
                || contains_let_chain(&eb.left)
                || contains_let_chain(&eb.right)
        }
        _ => false,
    }
}

fn flatten_and_conjuncts<'a>(cond: &'a Expr, out: &mut Vec<&'a Expr>) {
    match unwrap_parens(cond) {
        Expr::Binary(eb) if matches!(eb.op, BinOp::And(_)) => {
            flatten_and_conjuncts(&eb.left, out);
            flatten_and_conjuncts(&eb.right, out);
        }
        other => out.push(other),
    }
}

fn is_known_safe_container(ty: &str) -> bool {
    if ty.contains("Ptr<") || ty.contains("unknown") {
        return false;
    }
    ty.starts_with("Vec<")
        || ty.starts_with('[')
        || ty.starts_with("Map<")
        || ty.starts_with("Set<")
        || ty.starts_with("Option<")
        || ty.starts_with("Result<")
}

#[derive(Clone, Debug)]
enum ForIterInfo {
    Scalar { ty: Option<String>, safe_ref: bool },
    Tuple(Vec<ForIterInfo>),
    Unknown,
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(s[start..idx].trim());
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

fn extract_map_kv_types(ty: &str) -> Option<(&str, &str)> {
    let inner = ty.strip_prefix("Map<")?.strip_suffix('>')?;
    let parts = split_top_level_commas(inner);
    if parts.len() == 2 {
        Some((parts[0], parts[1]))
    } else {
        None
    }
}

fn extract_map_val_type(ty: &str) -> Option<&str> {
    extract_map_kv_types(ty).map(|(_, v)| v)
}

fn split_tuple_types(ty: &str) -> Option<Vec<&str>> {
    let inner = ty.strip_prefix('(')?.strip_suffix(')')?;
    if inner.trim().is_empty() {
        return None;
    }
    Some(split_top_level_commas(inner))
}

fn is_plain_ident_or_field(expr: &Expr) -> bool {
    matches!(expr, Expr::Path(_) | Expr::Field(_))
}

impl Emitter {
    /// Returns `true` only when `ty` and all identifier type tokens inside it resolve
    /// (following unambiguous `type` aliases) without naming `unknown`, `Ptr<`, `MutPtr<`,
    /// or `Box<`. Fails closed on aliases to raw pointers, boxes, or generic ptr aliases.
    fn is_safe_non_ptr_ty(&self, ty: &str) -> bool {
        let resolved = self.index.resolve_type_alias(ty);
        if resolved == "unknown"
            || resolved.contains("Ptr<")
            || resolved.contains("MutPtr<")
            || resolved.contains("Box<")
        {
            return false;
        }
        let mut start = None;
        for (i, b) in resolved.bytes().enumerate() {
            let is_ident = b.is_ascii_alphanumeric() || b == b'_';
            match (start, is_ident) {
                (None, true) => start = Some(i),
                (Some(s), false) => {
                    let target = self.index.resolve_type_alias(&resolved[s..i]);
                    if target == "unknown"
                        || target.contains("Ptr<")
                        || target.contains("MutPtr<")
                        || target.contains("Box<")
                    {
                        return false;
                    }
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            let target = self.index.resolve_type_alias(&resolved[s..]);
            if target == "unknown"
                || target.contains("Ptr<")
                || target.contains("MutPtr<")
                || target.contains("Box<")
            {
                return false;
            }
        }
        true
    }

    fn safe_ref_depth_of_expr(&self, expr: &Expr) -> usize {
        if self.in_unsafe {
            return 0;
        }
        match expr {
            Expr::Paren(ep) => self.safe_ref_depth_of_expr(&ep.expr),
            Expr::Group(eg) => self.safe_ref_depth_of_expr(&eg.expr),
            Expr::Lit(el) if matches!(el.lit, Lit::ByteStr(_)) => 1,
            Expr::Reference(er) => {
                // Only prove a reference safe when its referent is positively known non-raw.
                let inner_ty = self.infer_simple_expr_type(&er.expr);
                if !inner_ty.as_deref().is_some_and(|t| self.is_safe_non_ptr_ty(t)) {
                    return 0;
                }
                1 + self.safe_ref_depth_of_expr(&er.expr)
            }
            Expr::Path(ep) if ep.qself.is_none() => {
                if ep.path.segments.len() == 1 {
                    let name = escape_ident(&ep.path.segments[0].ident.to_string());
                    if let Some(info) = self.lookup_local_info(&name) {
                        return if !self.is_safe_non_ptr_ty(&info.ty) {
                            0
                        } else {
                            info.safe_ref_depth
                        };
                    }
                    self.index.const_ref_depth(&name)
                } else if ep.path.segments.len() == 2 {
                    let first = ep.path.segments[0].ident.to_string();
                    let second = escape_ident(&ep.path.segments[1].ident.to_string());
                    let owner = if first == "Self" {
                        self.self_ty_name.as_deref()
                    } else {
                        Some(first.as_str())
                    };
                    owner.map_or(0, |o| self.index.assoc_const_ref_depth(o, &second))
                } else {
                    0
                }
            }
            Expr::Field(ef) => {
                let Some(base_ty) = self.infer_simple_expr_type(&ef.base) else {
                    return 0;
                };
                let resolved = self.index.resolve_type_alias(&base_ty);
                if !self.is_safe_non_ptr_ty(resolved) {
                    return 0;
                }
                match &ef.member {
                    Member::Named(id) => self
                        .index
                        .field_ref_depth(resolved, &escape_ident(&id.to_string())),
                    Member::Unnamed(idx) => self
                        .index
                        .tuple_field_ref_depth(resolved, idx.index as usize),
                }
            }
            Expr::Call(ec) => {
                if let Expr::Path(ep) = ec.func.as_ref() {
                    if ep.qself.is_none() {
                        let n = ep.path.segments.len();
                        if n == 1 {
                            let name = escape_ident(&ep.path.segments[0].ident.to_string());
                            if self.lookup_local_info(&name).is_some() {
                                return 0;
                            }
                            return self.index.fn_ret_ref_depth(&name);
                        }
                        if n >= 2 {
                            let first = ep.path.segments[n - 2].ident.to_string();
                            let second = escape_ident(&ep.path.segments[n - 1].ident.to_string());
                            let owner = if n == 2 && first == "Self" {
                                self.self_ty_name.as_deref()
                            } else {
                                Some(first.as_str())
                            };
                            let m_depth = owner.map_or(0, |o| self.index.method_ret_ref_depth(o, &second));
                            if m_depth > 0 {
                                return m_depth;
                            }
                            return self.index.mod_fn_ret_ref_depth(&escape_ident(&first), &second);
                        }
                    }
                }
                0
            }
            Expr::MethodCall(mc) => {
                let m = mc.method.to_string();
                if matches!(
                    m.as_str(),
                    "or_insert" | "or_insert_with" | "or_insert_with_key" | "or_default"
                ) {
                    if let Expr::MethodCall(entry_mc) = unwrap_parens(&mc.receiver) {
                        if entry_mc.method == "entry" && entry_mc.args.len() == 1 {
                            if let Some(raw_map_ty) = self.infer_simple_expr_type(&entry_mc.receiver) {
                                let map_ty = self.index.resolve_type_alias(&raw_map_ty);
                                if is_known_safe_container(map_ty)
                                    && extract_map_val_type(map_ty).is_some_and(|v| self.is_safe_non_ptr_ty(v))
                                {
                                    return 1;
                                }
                            }
                        }
                    }
                }
                let Some(raw_recv_ty) = self.infer_simple_expr_type(&mc.receiver) else {
                    return 0;
                };
                let recv_ty = self.index.resolve_type_alias(&raw_recv_ty);
                if matches!(m.as_str(), "unwrap" | "expect") {
                    return self.option_or_result_safe_ref_depth(&mc.receiver);
                }
                if m == "unwrap_or" && mc.args.len() == 1 {
                    let recv_depth = self.option_or_result_safe_ref_depth(&mc.receiver);
                    let arg_depth = self.safe_ref_depth_of_expr(&mc.args[0]);
                    return recv_depth.min(arg_depth);
                }
                if !self.is_safe_non_ptr_ty(recv_ty) {
                    return 0;
                }
                self.index.method_ret_ref_depth(recv_ty, &escape_ident(&m))
            }
            Expr::Try(et) => self.option_or_result_safe_ref_depth(&et.expr),
            Expr::Unary(eu) if matches!(eu.op, UnOp::Deref(_)) => {
                self.safe_ref_depth_of_expr(&eu.expr).saturating_sub(1)
            }
            _ => 0,
        }
    }

    fn option_or_result_safe_ref_depth(&self, expr: &Expr) -> usize {
        if self.in_unsafe {
            return 0;
        }
        match unwrap_parens(expr) {
            Expr::MethodCall(mc) => {
                let m = mc.method.to_string();
                if matches!(m.as_str(), "ok_or" | "ok_or_else" | "filter") && mc.args.len() == 1 {
                    return self.option_or_result_safe_ref_depth(&mc.receiver);
                }
                let Some(raw_recv) = self.infer_simple_expr_type(&mc.receiver) else {
                    return 0;
                };
                let recv = self.index.resolve_type_alias(&raw_recv);
                if matches!(m.as_str(), "get" | "get_mut" | "first" | "first_mut" | "last" | "last_mut")
                    && is_known_safe_container(recv)
                {
                    let elem = extract_map_val_type(recv).or_else(|| extract_elem_type(recv));
                    return usize::from(elem.is_some_and(|e| self.is_safe_non_ptr_ty(e)));
                }
                if matches!(m.as_str(), "as_ref" | "as_mut")
                    && mc.args.is_empty()
                    && (recv.starts_with("Option<") || recv.starts_with("Result<"))
                {
                    let inner = extract_option_or_result_ok(recv);
                    return usize::from(inner.is_some_and(|e| self.is_safe_non_ptr_ty(e)));
                }
                0
            }
            _ => 0,
        }
    }

    fn infer_option_fn_ret(&self, arg: &Expr, recv_inner: Option<&str>) -> Option<String> {
        match unwrap_parens(arg) {
            Expr::Path(ep) if ep.qself.is_none() => {
                if ep.path.segments.len() == 1 {
                    let name = escape_ident(&ep.path.segments[0].ident.to_string());
                    return self.index.fn_ret(&name).map(str::to_owned);
                }
                if ep.path.segments.len() == 2 {
                    let first = ep.path.segments[0].ident.to_string();
                    let second = escape_ident(&ep.path.segments[1].ident.to_string());
                    if matches!(first.as_str(), "str" | "String") && second == "to_owned" {
                        return Some("String".to_owned());
                    }
                    if matches!(first.as_str(), "str" | "String") && second == "as_str" {
                        return Some("str".to_owned());
                    }
                    return self
                        .index
                        .method_ret(&first, &second)
                        .or_else(|| self.index.mod_fn_ret(&escape_ident(&first), &second))
                        .map(str::to_owned);
                }
                None
            }
            Expr::Closure(cl) => {
                if let syn::ReturnType::Type(_, ret_ty) = &cl.output {
                    return Some(translate_type(ret_ty, self.self_ty_name.as_deref()).text);
                }
                let mut shadowed = Vec::new();
                for inp in &cl.inputs {
                    Self::collect_pat_bound_names(inp, &mut shadowed);
                }
                if cl.inputs.len() == 1 {
                    if let Expr::Path(ep) = unwrap_parens(&cl.body) {
                        if ep.qself.is_none() && ep.path.segments.len() == 1 {
                            let body_name = escape_ident(&ep.path.segments[0].ident.to_string());
                            let (param_name, param_ty) = match &cl.inputs[0] {
                                Pat::Ident(pi) => (Some(escape_ident(&pi.ident.to_string())), None),
                                Pat::Type(pt) => {
                                    let pn = match pt.pat.as_ref() {
                                        Pat::Ident(pi) => Some(escape_ident(&pi.ident.to_string())),
                                        _ => None,
                                    };
                                    (
                                        pn,
                                        Some(
                                            translate_type(&pt.ty, self.self_ty_name.as_deref())
                                                .text,
                                        ),
                                    )
                                }
                                _ => (None, None),
                            };
                            if param_name.as_deref() == Some(body_name.as_str()) {
                                return param_ty.or_else(|| {
                                    recv_inner.filter(|t| *t != "unknown").map(str::to_owned)
                                });
                            }
                        }
                    }
                }
                if !shadowed.is_empty() && expr_mentions_any_ident(&cl.body, &shadowed) {
                    return None;
                }
                self.infer_simple_expr_type(&cl.body)
            }
            _ => None,
        }
    }

    fn infer_vec_macro_type(&self, tokens: &proc_macro2::TokenStream) -> Option<String> {
        use syn::parse::Parser;
        // Handle `vec![elem; count]` and `vec![e1, e2, ...]`.
        if let Ok(parsed) = syn::parse2::<syn::ExprRepeat>(quote::quote!([#tokens])) {
            let ety = self.infer_simple_expr_type(&parsed.expr)?;
            return Some(format!("Vec<{ety}>"));
        }
        let parser = syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated;
        if let Ok(elems) = parser.parse2(tokens.clone()) {
            let mut agreed: Option<String> = None;
            for elem in &elems {
                let ety = self.infer_simple_expr_type(elem)?;
                agreed = match agreed {
                    None => Some(ety),
                    Some(prev) => Some(unify_simple_expr_type(&prev, &ety)?),
                };
            }
            return agreed.map(|t| format!("Vec<{t}>"));
        }
        None
    }

    fn eval_exact_int_const(&self, expr: &Expr) -> Option<i128> {
        match unwrap_parens(expr) {
            Expr::Lit(el) => match &el.lit {
                Lit::Int(li) => li.base10_parse::<i128>().ok(),
                Lit::Byte(lb) => Some(i128::from(lb.value())),
                _ => None,
            },
            Expr::Unary(eu) if matches!(eu.op, UnOp::Neg(_)) => {
                self.eval_exact_int_const(&eu.expr).and_then(i128::checked_neg)
            }
            Expr::Cast(ec) => {
                let target = translate_type(&ec.ty, self.self_ty_name.as_deref()).text;
                let v = self.eval_exact_int_const(&ec.expr)?;
                (is_concrete_int_ty(&target) && int_val_fits_target(v, &target)).then_some(v)
            }
            Expr::Path(ep) if ep.qself.is_none() && ep.path.segments.len() == 2 => {
                let first = ep.path.segments[0].ident.to_string();
                let ename = if first == "Self" {
                    self.self_ty_name.as_deref()?
                } else {
                    first.as_str()
                };
                let vname = escape_ident(&ep.path.segments[1].ident.to_string());
                self.index.unit_enum_discriminant(ename, &vname)
            }
            _ => None,
        }
    }

    fn try_fold_exact_cast(&self, expr: &Expr, ty: &syn::Type) -> Option<String> {
        let target = translate_type(ty, self.self_ty_name.as_deref()).text;
        let unwrapped = unwrap_parens(expr);
        if self.in_const_expr
            && matches!(
                target.as_str(),
                "i8" | "i16" | "i32" | "i64" | "i128" | "u8" | "u16" | "u32" | "u64" | "u128"
            )
        {
            if let Some(val) = self.eval_exact_int_const(unwrapped) {
                if let Some(lit) = wrap_fixed_int_const(val, &target) {
                    return Some(lit);
                }
            }
        }
        if is_concrete_int_ty(&target) {
            if let Expr::Path(ep) = unwrapped {
                if ep.qself.is_none() && ep.path.segments.len() == 2 {
                    let first = ep.path.segments[0].ident.to_string();
                    let ename = if first == "Self" {
                        self.self_ty_name.as_deref()?
                    } else {
                        first.as_str()
                    };
                    let vname = escape_ident(&ep.path.segments[1].ident.to_string());
                    let disc = self.index.unit_enum_discriminant(ename, &vname)?;
                    if int_val_fits_target(disc, &target) {
                        return Some(format!("{disc}{target}"));
                    }
                }
            }
        }
        if matches!(target.as_str(), "f32" | "f64") {
            if let Expr::Cast(inner_cast) = unwrapped {
                let mid = translate_type(&inner_cast.ty, self.self_ty_name.as_deref()).text;
                if is_concrete_int_ty(&mid) {
                    if let Some(disc) = self.eval_exact_int_const(unwrapped) {
                        let max_exact: u128 = if target == "f32" { 1 << 24 } else { 1 << 53 };
                        if disc.unsigned_abs() <= max_exact {
                            return Some(format!("{disc}.0{target}"));
                        }
                    }
                }
            }
        }
        None
    }

    fn is_safe_copy_type(&self, ty: &str) -> bool {
        let resolved = self.index.resolve_type_alias(ty);
        if is_copy_scalar(resolved) {
            return true;
        }
        self.is_safe_non_ptr_ty(resolved) && self.index.is_known_copy_type(resolved)
    }

    // Slime collection lookups return Option<T> for Copy values, whereas
    // Rust returns Option<&T>. A user-defined Clone can still have effects.
    fn is_safe_noop_copied_receiver(&self, expr: &Expr) -> bool {
        // Only elide `.copied()` on positively proven Copy-element iterators; keep
        // `Option<&T>.copied()` flagged to preserve Wave 1/2 review contracts.
        matches!(
            self.infer_for_iter_info(expr),
            ForIterInfo::Scalar { ty: Some(t), .. }
                if self.is_safe_copy_type(&t) || self.index.resolve_type_alias(&t) == "str"
        )
    }

    fn is_safe_noop_cloned_receiver(&self, expr: &Expr) -> bool {
        // Primitives cannot override `Clone`, so `.cloned()` on a scalar iterator is a no-op.
        // Restrict to known iterators so `Option<&T>.cloned()` stays flagged.
        self.is_known_iterator_expr(expr)
            && matches!(
                self.infer_for_iter_info(expr),
                ForIterInfo::Scalar { ty: Some(t), .. }
                    if is_copy_scalar(self.index.resolve_type_alias(&t))
            )
    }

    fn for_iter_info_from_ty(&self, ty: &str, safe_ref: bool) -> ForIterInfo {
        let resolved = self.index.resolve_type_alias(ty);
        if let Some(parts) = split_tuple_types(resolved) {
            return ForIterInfo::Tuple(
                parts
                    .into_iter()
                    .map(|p| self.for_iter_info_from_ty(p, safe_ref))
                    .collect(),
            );
        }
        ForIterInfo::Scalar {
            ty: Some(ty.to_owned()),
            safe_ref: safe_ref && !self.in_unsafe && self.is_safe_non_ptr_ty(ty),
        }
    }

    fn is_proven_safe_deref(&self, expr: &Expr) -> bool {
        if self.in_unsafe {
            return false;
        }
        let mut depth = 0usize;
        let mut cur = expr;
        while let Expr::Unary(eu) = cur {
            if matches!(eu.op, UnOp::Deref(_)) {
                depth += 1;
                cur = &eu.expr;
            } else {
                return false;
            }
        }
        depth > 0 && self.safe_ref_depth_of_expr(cur) >= depth
    }

    fn is_known_iterator_expr(&self, expr: &Expr) -> bool {
        match unwrap_parens(expr) {
            Expr::MethodCall(mc) => {
                let m = mc.method.to_string();
                match m.as_str() {
                    "chars" | "bytes" | "lines" | "split_whitespace" | "split_ascii_whitespace"
                    | "split" | "rsplit" | "split_terminator" | "split_inclusive"
                        if self
                            .infer_simple_expr_type(&mc.receiver)
                            .is_some_and(|t| matches!(self.index.resolve_type_alias(&t), "str" | "String")) =>
                    {
                        true
                    }
                    "iter" | "iter_mut" | "into_iter" | "keys" | "values" | "values_mut" => self
                        .infer_simple_expr_type(&mc.receiver)
                        .is_some_and(|t| is_known_safe_container(self.index.resolve_type_alias(&t))),
                    "filter" | "map" | "filter_map" | "flat_map" | "take" | "skip" | "rev"
                    | "peekable" | "step_by" | "take_while" | "skip_while" | "enumerate"
                    | "copied" | "cloned" => self.is_known_iterator_expr(&mc.receiver),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn infer_for_iter_info(&self, expr: &Expr) -> ForIterInfo {
        if let Some(t) = self.infer_range_elem_type(expr) {
            return ForIterInfo::Scalar {
                ty: Some(t),
                safe_ref: false,
            };
        }
        match unwrap_parens(expr) {
            Expr::Reference(er) => match self.infer_for_iter_info(&er.expr) {
                ForIterInfo::Scalar { ty, .. } => {
                    let safe_ref =
                        !self.in_unsafe && ty.as_deref().is_some_and(|t| self.is_safe_non_ptr_ty(t));
                    ForIterInfo::Scalar { ty, safe_ref }
                }
                ForIterInfo::Tuple(items) => ForIterInfo::Tuple(
                    items
                        .into_iter()
                        .map(|it| match it {
                            ForIterInfo::Scalar { ty, .. } => {
                                let safe_ref = !self.in_unsafe
                                    && ty.as_deref().is_some_and(|t| self.is_safe_non_ptr_ty(t));
                                ForIterInfo::Scalar { ty, safe_ref }
                            }
                            other => other,
                        })
                        .collect(),
                ),
                ForIterInfo::Unknown => ForIterInfo::Unknown,
            },
            Expr::MethodCall(mc) => {
                let m = mc.method.to_string();
                match m.as_str() {
                    "as_bytes" | "bytes" if mc.args.is_empty() => ForIterInfo::Scalar {
                        ty: Some("u8".to_owned()),
                        safe_ref: false,
                    },
                    "chars" if mc.args.is_empty() => ForIterInfo::Scalar {
                        ty: Some("char".to_owned()),
                        safe_ref: false,
                    },
                    "lines" | "split_whitespace" | "split_ascii_whitespace"
                    | "split" | "rsplit" | "split_terminator" | "split_inclusive"
                        if self
                            .infer_simple_expr_type(&mc.receiver)
                            .is_some_and(|t| matches!(self.index.resolve_type_alias(&t), "str" | "String")) =>
                    {
                        ForIterInfo::Scalar {
                            ty: Some("str".to_owned()),
                            safe_ref: false,
                        }
                    }
                    "copied" | "cloned" if mc.args.is_empty() => match self.infer_for_iter_info(&mc.receiver) {
                        ForIterInfo::Scalar { ty, .. } => ForIterInfo::Scalar { ty, safe_ref: false },
                        other => other,
                    },
                    "union" | "intersection" | "difference" | "symmetric_difference"
                        if mc.args.len() == 1 =>
                    {
                        let Some(raw) = self.infer_simple_expr_type(&mc.receiver) else {
                            return ForIterInfo::Unknown;
                        };
                        let recv = self.index.resolve_type_alias(&raw);
                        if !recv.starts_with("Set<") || !is_known_safe_container(recv) {
                            return ForIterInfo::Unknown;
                        }
                        match extract_elem_type(recv) {
                            Some(e) => ForIterInfo::Scalar {
                                ty: Some(e.to_owned()),
                                safe_ref: !self.in_unsafe && self.is_safe_non_ptr_ty(e),
                            },
                            None => ForIterInfo::Unknown,
                        }
                    }
                    "filter" | "take" | "skip" | "rev" | "peekable" | "step_by"
                    | "take_while" | "skip_while" | "as_slice" => self.infer_for_iter_info(&mc.receiver),
                    "zip" if mc.args.len() == 1 => {
                        let left = self.infer_for_iter_info(&mc.receiver);
                        let right = self.infer_for_iter_info(&mc.args[0]);
                        match (&left, &right) {
                            (ForIterInfo::Unknown, ForIterInfo::Unknown) => ForIterInfo::Unknown,
                            _ => ForIterInfo::Tuple(vec![left, right]),
                        }
                    }
                    "enumerate" if mc.args.is_empty() => {
                        let inner = self.infer_for_iter_info(&mc.receiver);
                        ForIterInfo::Tuple(vec![
                            ForIterInfo::Scalar {
                                ty: Some("usize".to_owned()),
                                safe_ref: false,
                            },
                            inner,
                        ])
                    }
                    "keys" if mc.args.is_empty() => {
                        let Some(raw) = self.infer_simple_expr_type(&mc.receiver) else {
                            return ForIterInfo::Unknown;
                        };
                        let recv = self.index.resolve_type_alias(&raw);
                        if !is_known_safe_container(recv) {
                            return ForIterInfo::Unknown;
                        }
                        let Some((k, _)) = extract_map_kv_types(recv) else {
                            return ForIterInfo::Unknown;
                        };
                        ForIterInfo::Scalar {
                            ty: Some(k.to_owned()),
                            safe_ref: !self.in_unsafe && self.is_safe_non_ptr_ty(k),
                        }
                    }
                    "values" | "values_mut" if mc.args.is_empty() => {
                        let Some(raw) = self.infer_simple_expr_type(&mc.receiver) else {
                            return ForIterInfo::Unknown;
                        };
                        let recv = self.index.resolve_type_alias(&raw);
                        if !is_known_safe_container(recv) {
                            return ForIterInfo::Unknown;
                        }
                        let Some((_, v)) = extract_map_kv_types(recv) else {
                            return ForIterInfo::Unknown;
                        };
                        ForIterInfo::Scalar {
                            ty: Some(v.to_owned()),
                            safe_ref: !self.in_unsafe && self.is_safe_non_ptr_ty(v),
                        }
                    }
                    "iter" | "iter_mut" | "into_iter" if mc.args.is_empty() => {
                        let Some(raw) = self.infer_simple_expr_type(&mc.receiver) else {
                            return ForIterInfo::Unknown;
                        };
                        let recv = self.index.resolve_type_alias(&raw);
                        if !is_known_safe_container(recv) {
                            return ForIterInfo::Unknown;
                        }
                        let by_ref = m != "into_iter" && !self.in_unsafe;
                        if let Some((k, v)) = extract_map_kv_types(recv) {
                            return ForIterInfo::Tuple(vec![
                                ForIterInfo::Scalar {
                                    ty: Some(k.to_owned()),
                                    safe_ref: by_ref && self.is_safe_non_ptr_ty(k),
                                },
                                ForIterInfo::Scalar {
                                    ty: Some(v.to_owned()),
                                    safe_ref: by_ref && self.is_safe_non_ptr_ty(v),
                                },
                            ]);
                        }
                        let elem = extract_elem_type(recv).or_else(|| extract_option_or_result_ok(recv));
                        match elem {
                            Some(e) => self.for_iter_info_from_ty(e, by_ref),
                            None => ForIterInfo::Unknown,
                        }
                    }
                    _ => ForIterInfo::Unknown,
                }
            }
            other => {
                let Some(raw) = self.infer_simple_expr_type(other) else {
                    return ForIterInfo::Unknown;
                };
                let ty = self.index.resolve_type_alias(&raw);
                if !self.is_safe_non_ptr_ty(ty) {
                    return ForIterInfo::Unknown;
                }
                if let Some((k, v)) = extract_map_kv_types(ty) {
                    return ForIterInfo::Tuple(vec![
                        ForIterInfo::Scalar {
                            ty: Some(k.to_owned()),
                            safe_ref: false,
                        },
                        ForIterInfo::Scalar {
                            ty: Some(v.to_owned()),
                            safe_ref: false,
                        },
                    ]);
                }
                match extract_elem_type(ty) {
                    Some(e) => {
                        let borrowed = is_known_safe_container(ty) && self.safe_ref_depth_of_expr(other) > 0;
                        self.for_iter_info_from_ty(e, borrowed)
                    }
                    None => ForIterInfo::Unknown,
                }
            }
        }
    }

    fn bind_for_pat(&mut self, pat: &Pat, info: &ForIterInfo) {
        match (pat, info) {
            (Pat::Paren(pp), _) => self.bind_for_pat(&pp.pat, info),
            (Pat::Reference(pr), ForIterInfo::Scalar { ty, .. }) => {
                let inner = ForIterInfo::Scalar {
                    ty: ty.clone(),
                    safe_ref: false,
                };
                self.bind_for_pat(&pr.pat, &inner);
            }
            (Pat::Reference(pr), ForIterInfo::Tuple(items)) => {
                let inner = ForIterInfo::Tuple(
                    items
                        .iter()
                        .map(|it| match it {
                            ForIterInfo::Scalar { ty, .. } => ForIterInfo::Scalar {
                                ty: ty.clone(),
                                safe_ref: false,
                            },
                            other => other.clone(),
                        })
                        .collect(),
                );
                self.bind_for_pat(&pr.pat, &inner);
            }
            (Pat::Tuple(pt), ForIterInfo::Tuple(items)) => {
                for (el, item_info) in pt.elems.iter().zip(items.iter()) {
                    self.bind_for_pat(el, item_info);
                }
                for el in pt.elems.iter().skip(items.len()) {
                    self.bind_pat_shadow_types(el);
                }
            }
            (Pat::Ident(pi), ForIterInfo::Scalar { ty, safe_ref })
                if self.is_plain_binding_ident(pi) =>
            {
                let name = escape_ident(&pi.ident.to_string());
                if name != "_" {
                    let ty_s = ty.clone().unwrap_or_else(|| "unknown".to_owned());
                    let depth = if !self.in_unsafe
                        && *safe_ref
                        && pi.mutability.is_none()
                        && self.is_safe_non_ptr_ty(&ty_s)
                    {
                        1
                    } else {
                        0
                    };
                    self.bind_local_info(name, ty_s, depth);
                }
            }
            (_, ForIterInfo::Scalar { ty, safe_ref }) => {
                self.bind_pat_safe_refs_typed(pat, *safe_ref, ty.as_deref());
            }
            _ => self.bind_pat_shadow_types(pat),
        }
    }

    /// Emits a sound range-guarded branchless fast-path loop for loops matching:
    /// `while var > L { if var % P == 0 { var = var / P; } else { var = var * A + B; } [ctr += D;] }`
    /// where `P` is a power of two >= 2, `L >= 0`, `A >= 1`, `B >= 0`, `D >= 1`, and `var`/`ctr`
    /// are integer locals in `{i32, i64, u32, u64}`. Preserves exact checked overflow traps in the
    /// `else` fallback branch so semantics are identical for all inputs including `T::MAX`.
    fn try_emit_guarded_branchless_while(&mut self, ew: &syn::ExprWhile) -> bool {
        if ew.label.is_some() {
            return false;
        }
        let Some((var_name, lower_bound)) = match_gt_const(&ew.cond) else {
            return false;
        };
        let Some(var_ty) = self
            .lookup_local_type(&var_name)
            .filter(|t| is_bounded_int_ty(t))
            .map(str::to_owned)
        else {
            return false;
        };
        let Some((var_max, _is_signed)) = int_max_value(&var_ty) else {
            return false;
        };
        if lower_bound < 0 {
            return false;
        }
        let (if_stmt, ctr_update) = match ew.body.stmts.as_slice() {
            [Stmt::Expr(Expr::If(ei), _)] => (ei, None),
            [Stmt::Expr(Expr::If(ei), _), stmt2] => {
                let Some(upd) = match_counter_inc(stmt2, &var_name) else {
                    return false;
                };
                (ei, Some(upd))
            }
            _ => return false,
        };
        if if_stmt.else_branch.is_none() {
            return false;
        }
        let Some(divisor) = match_mod_eq_zero(&if_stmt.cond, &var_name) else {
            return false;
        };
        if divisor < 2 || !(divisor as u128).is_power_of_two() || (divisor as u128) > var_max {
            return false;
        }
        let shift = divisor.trailing_zeros();
        let var_bits = if var_ty.ends_with("32") { 32 } else { 64 };
        if shift >= var_bits {
            return false;
        }
        let mask = divisor - 1;
        let Some(then_div) = match_var_div_const(&if_stmt.then_branch, &var_name) else {
            return false;
        };
        if then_div != divisor {
            return false;
        }
        let Some((_, else_expr)) = &if_stmt.else_branch else {
            return false;
        };
        let Some((mul_a, add_b)) = match_var_affine(else_expr, &var_name) else {
            return false;
        };
        if mul_a < 1 || add_b < 0 || (add_b as u128) > var_max {
            return false;
        }
        let safe_max = (var_max - add_b as u128) / (mul_a as u128);
        if safe_max <= (lower_bound as u128) {
            return false;
        }
        let ctr_guard = if let Some((ref cname, step_d)) = ctr_update {
            let Some(cty) = self
                .lookup_local_type(cname)
                .filter(|t| is_bounded_int_ty(t))
                .map(str::to_owned)
            else {
                return false;
            };
            let Some((cmax, _)) = int_max_value(&cty) else {
                return false;
            };
            if step_d < 1 || (step_d as u128) > cmax {
                return false;
            }
            let climit = cmax - (step_d as u128) + 1;
            Some((cname.clone(), cty, step_d as u128, climit))
        } else {
            None
        };

        let ctr_name = ctr_guard.as_ref().map(|(c, _, _, _)| c.as_str());
        let even_tmp = self.fresh_loop_tmp("_fast_even", &var_name, ctr_name, None);
        let odd_tmp = self.fresh_loop_tmp("_fast_odd", &var_name, ctr_name, Some(&even_tmp));

        let ind = self.indent_str();
        let ind1 = format!("{ind}    ");
        let ind2 = format!("{ind}        ");
        let ind3 = format!("{ind}            ");
        let cond_guard = match &ctr_guard {
            Some((cname, cty, _, climit)) => {
                format!("{var_name} <= {safe_max}{var_ty} && {cname} < {climit}{cty}")
            }
            None => format!("{var_name} <= {safe_max}{var_ty}"),
        };
        let odd_expr = if add_b == 0 {
            format!("{var_name}.wrapping_mul({mul_a}{var_ty})")
        } else {
            format!("{var_name}.wrapping_mul({mul_a}{var_ty}).wrapping_add({add_b}{var_ty})")
        };
        self.out.push_str(&format!("{ind}while {var_name} > {lower_bound}{var_ty} {{\n"));
        self.out.push_str(&format!("{ind1}if {cond_guard} {{\n"));
        self.out.push_str(&format!(
            "{ind2}while {var_name} > {lower_bound}{var_ty} && {cond_guard} {{\n"
        ));
        self.out.push_str(&format!("{ind3}let {even_tmp} = {var_name} >> {shift}\n"));
        self.out.push_str(&format!("{ind3}let {odd_tmp} = {odd_expr}\n"));
        self.out.push_str(&format!(
            "{ind3}{var_name} = if ({var_name} & {mask}{var_ty}) == 0{var_ty} {{ {even_tmp} }} else {{ {odd_tmp} }}\n"
        ));
        if let Some((cname, cty, step_d, _)) = &ctr_guard {
            self.out.push_str(&format!(
                "{ind3}{cname} = {cname}.wrapping_add({step_d}{cty})\n"
            ));
        }
        self.out.push_str(&format!("{ind2}}}\n"));
        self.out.push_str(&format!("{ind1}}} else "));
        self.indent += 1;
        self.emit_block(&ew.body);
        self.indent = self.indent.saturating_sub(1);
        self.out.push('\n');
        self.out.push_str(&format!("{ind}}}"));
        true
    }

    fn fresh_loop_tmp(
        &self,
        base: &str,
        var_name: &str,
        ctr_name: Option<&str>,
        taken: Option<&str>,
    ) -> String {
        let mut cand = base.to_owned();
        let mut n = 1usize;
        while cand == var_name
            || ctr_name == Some(cand.as_str())
            || taken == Some(cand.as_str())
            || self.lookup_local_info(&cand).is_some()
        {
            cand = format!("{base}_{n}");
            n += 1;
        }
        cand
    }
}

pub(crate) fn safe_ref_depth_of_type(ty: &syn::Type) -> usize {
    match ty {
        syn::Type::Reference(tr) => {
            if is_raw_ptr_inner(&tr.elem) {
                0
            } else {
                1 + safe_ref_depth_of_type(&tr.elem)
            }
        }
        syn::Type::Paren(p) => safe_ref_depth_of_type(&p.elem),
        syn::Type::Group(g) => safe_ref_depth_of_type(&g.elem),
        _ => 0,
    }
}

fn is_raw_ptr_inner(ty: &syn::Type) -> bool {
    match ty {
        syn::Type::Ptr(_) => true,
        syn::Type::Reference(tr) => is_raw_ptr_inner(&tr.elem),
        syn::Type::Paren(p) => is_raw_ptr_inner(&p.elem),
        syn::Type::Group(g) => is_raw_ptr_inner(&g.elem),
        _ => false,
    }
}

fn is_diverging_expr(expr: &Expr) -> bool {
    match unwrap_parens(expr) {
        Expr::Return(_) | Expr::Break(_) | Expr::Continue(_) => true,
        Expr::Macro(em) => matches!(
            em.mac.path.segments.last().map(|s| s.ident.to_string()).as_deref(),
            Some("panic" | "unreachable" | "todo" | "unimplemented")
        ),
        Expr::Block(eb) => eb.block.stmts.last().is_some_and(is_diverging_stmt),
        _ => false,
    }
}

fn is_diverging_stmt(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Expr(e, _) => is_diverging_expr(e),
        Stmt::Macro(sm) => matches!(
            sm.mac.path.segments.last().map(|s| s.ident.to_string()).as_deref(),
            Some("panic" | "unreachable" | "todo" | "unimplemented")
        ),
        _ => false,
    }
}

fn lower_alt_radix_spec(spec: &str, ty: &str) -> Option<(&'static str, String)> {
    if !matches!(ty, "u8" | "u16" | "u32" | "u64" | "u128" | "usize") {
        return None;
    }
    let rest = spec.strip_prefix('#')?;
    let (prefix, radix) = if let Some(r) = rest.strip_suffix('x') {
        ("0x", ("x", r))
    } else if let Some(r) = rest.strip_suffix('X') {
        ("0x", ("X", r))
    } else {
        let r = rest.strip_suffix('b')?;
        ("0b", ("b", r))
    };
    let (rad_ch, pad_part) = radix;
    if pad_part.is_empty() {
        return Some((prefix, rad_ch.to_owned()));
    }
    let width_str = pad_part.strip_prefix('0')?;
    if width_str.is_empty() || !width_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let total_w = width_str.parse::<u32>().ok()?;
    if total_w == 0 || total_w > 1024 {
        return None;
    }
    let inner_w = total_w.saturating_sub(2);
    if inner_w == 0 {
        return Some((prefix, rad_ch.to_owned()));
    }
    Some((prefix, format!("0{inner_w}{rad_ch}")))
}

fn expr_mentions_any_ident(expr: &Expr, names: &[String]) -> bool {
    struct IdentFinder<'a> {
        names: &'a [String],
        found: bool,
    }
    impl<'ast> syn::visit::Visit<'ast> for IdentFinder<'_> {
        fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
            if self.found {
                return;
            }
            if node.qself.is_none() && node.path.segments.len() == 1 {
                let name = escape_ident(&node.path.segments[0].ident.to_string());
                if self.names.iter().any(|n| n == &name) {
                    self.found = true;
                    return;
                }
            }
            syn::visit::visit_expr_path(self, node);
        }
    }
    let mut finder = IdentFinder {
        names,
        found: false,
    };
    syn::visit::Visit::visit_expr(&mut finder, expr);
    finder.found
}

fn is_copy_scalar(ty: &str) -> bool {
    matches!(
        ty,
        "bool" | "char" | "f32" | "f64"
            | "i8" | "i16" | "i32" | "i64" | "i128" | "isize"
            | "u8" | "u16" | "u32" | "u64" | "u128" | "usize"
    )
}

fn extract_elem_type(ty: &str) -> Option<&str> {
    if let Some(inner) = ty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
        return Some(inner.trim());
    }
    if let Some(inner) = ty.strip_prefix("Set<").and_then(|s| s.strip_suffix('>')) {
        return Some(inner.trim());
    }
    if let Some(inner) = ty.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return Some(inner.split(';').next().unwrap_or(inner).trim());
    }
    None
}

fn is_unambiguous_bool_method(m: &str) -> bool {
    matches!(
        m,
        "is_empty"
            | "is_some"
            | "is_none"
            | "is_ok"
            | "is_err"
            | "is_some_and"
            | "is_none_or"
            | "is_ok_and"
            | "is_err_and"
            | "starts_with"
            | "ends_with"
            | "contains"
            | "contains_key"
            | "eq_ignore_ascii_case"
            | "is_ascii"
            | "is_ascii_alphabetic"
            | "is_ascii_alphanumeric"
            | "is_ascii_hexdigit"
            | "is_ascii_digit"
            | "is_ascii_whitespace"
            | "is_ascii_lowercase"
            | "is_ascii_uppercase"
            | "is_ascii_control"
            | "is_ascii_punctuation"
            | "is_ascii_graphic"
            | "is_alphabetic"
            | "is_alphanumeric"
            | "is_numeric"
            | "is_digit"
            | "is_whitespace"
            | "is_lowercase"
            | "is_uppercase"
            | "is_control"
            | "is_nan"
            | "is_infinite"
            | "is_finite"
            | "is_normal"
            | "is_sign_positive"
            | "is_sign_negative"
            | "is_power_of_two"
            | "is_char_boundary"
            | "is_multiple_of"
            | "is_sorted"
            | "is_dir"
            | "is_file"
            | "is_symlink"
            | "exists"
            | "is_absolute"
            | "is_relative"
            | "has_errors"
            | "has_warnings"
    )
}

fn strip_turbofish_segments(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let chars: Vec<char> = path.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '.' && chars.get(i + 1) == Some(&'<') {
            i += 2;
            let mut depth = 1usize;
            while i < chars.len() && depth > 0 {
                match chars[i] {
                    '<' => depth += 1,
                    '>' => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn sanitize_block_comment(s: &str) -> String {
    s.replace("*/", "* /").replace("/*", "/ *")
}

fn needs_block_in_match_arm(expr: &Expr, rendered: &str) -> bool {
    let t = rendered.trim_start();
    t.starts_with("assert ")
        || t.starts_with("let _ = ")
        || (matches!(expr, Expr::Assign(_)) && !t.starts_with('{'))
}

fn is_bounded_int_ty(t: &str) -> bool {
    matches!(t, "i32" | "i64" | "u32" | "u64")
}

fn int_max_value(t: &str) -> Option<(u128, bool)> {
    match t {
        "i32" => Some((i32::MAX as u128, true)),
        "i64" => Some((i64::MAX as u128, true)),
        "u32" => Some((u32::MAX as u128, false)),
        "u64" => Some((u64::MAX as u128, false)),
        _ => None,
    }
}

fn expr_single_ident(expr: &Expr) -> Option<String> {
    let Expr::Path(ep) = unwrap_parens(expr) else {
        return None;
    };
    if ep.qself.is_none() && ep.path.segments.len() == 1 {
        Some(escape_ident(&ep.path.segments[0].ident.to_string()))
    } else {
        None
    }
}

fn expr_int_const(expr: &Expr) -> Option<i128> {
    match unwrap_parens(expr) {
        Expr::Lit(el) => match &el.lit {
            Lit::Int(li) => li.base10_parse::<i128>().ok(),
            _ => None,
        },
        _ => None,
    }
}

fn unwrap_parens(mut expr: &Expr) -> &Expr {
    loop {
        match expr {
            Expr::Paren(p) => expr = &p.expr,
            Expr::Group(g) => expr = &g.expr,
            _ => return expr,
        }
    }
}

fn match_gt_const(cond: &Expr) -> Option<(String, i128)> {
    let Expr::Binary(eb) = unwrap_parens(cond) else {
        return None;
    };
    if !matches!(eb.op, BinOp::Gt(_)) {
        return None;
    }
    Some((expr_single_ident(&eb.left)?, expr_int_const(&eb.right)?))
}

fn match_mod_eq_zero(cond: &Expr, var_name: &str) -> Option<i128> {
    let Expr::Binary(eb) = unwrap_parens(cond) else {
        return None;
    };
    if !matches!(eb.op, BinOp::Eq(_)) {
        return None;
    }
    if expr_int_const(&eb.right)? != 0 {
        return None;
    }
    let Expr::Binary(rem) = unwrap_parens(&eb.left) else {
        return None;
    };
    if !matches!(rem.op, BinOp::Rem(_)) {
        return None;
    }
    if expr_single_ident(&rem.left)?.as_str() != var_name {
        return None;
    }
    expr_int_const(&rem.right)
}

fn single_stmt_expr(block: &Block) -> Option<&Expr> {
    match block.stmts.as_slice() {
        [Stmt::Expr(e, _)] => Some(e),
        _ => None,
    }
}

fn match_var_div_const(block: &Block, var_name: &str) -> Option<i128> {
    let Expr::Assign(ea) = single_stmt_expr(block)? else {
        return None;
    };
    if expr_single_ident(&ea.left)?.as_str() != var_name {
        return None;
    }
    let Expr::Binary(div) = unwrap_parens(&ea.right) else {
        return None;
    };
    if !matches!(div.op, BinOp::Div(_)) {
        return None;
    }
    if expr_single_ident(&div.left)?.as_str() != var_name {
        return None;
    }
    expr_int_const(&div.right)
}

fn match_var_affine(else_expr: &Expr, var_name: &str) -> Option<(i128, i128)> {
    let Expr::Block(eb) = unwrap_parens(else_expr) else {
        return None;
    };
    let Expr::Assign(ea) = single_stmt_expr(&eb.block)? else {
        return None;
    };
    if expr_single_ident(&ea.left)?.as_str() != var_name {
        return None;
    }
    match unwrap_parens(&ea.right) {
        Expr::Binary(add) if matches!(add.op, BinOp::Add(_)) => {
            if let Some(a) = match_var_mul_const(&add.left, var_name) {
                Some((a, expr_int_const(&add.right)?))
            } else if let Some(a) = match_var_mul_const(&add.right, var_name) {
                Some((a, expr_int_const(&add.left)?))
            } else {
                None
            }
        }
        other => match_var_mul_const(other, var_name).map(|a| (a, 0)),
    }
}

fn match_var_mul_const(expr: &Expr, var_name: &str) -> Option<i128> {
    let Expr::Binary(mul) = unwrap_parens(expr) else {
        return None;
    };
    if !matches!(mul.op, BinOp::Mul(_)) {
        return None;
    }
    if expr_single_ident(&mul.left).as_deref() == Some(var_name) {
        expr_int_const(&mul.right)
    } else if expr_single_ident(&mul.right).as_deref() == Some(var_name) {
        expr_int_const(&mul.left)
    } else {
        None
    }
}

fn match_counter_inc(stmt: &Stmt, var_name: &str) -> Option<(String, i128)> {
    let Stmt::Expr(expr, _) = stmt else {
        return None;
    };
    match unwrap_parens(expr) {
        Expr::Binary(eb) if matches!(eb.op, BinOp::AddAssign(_)) => {
            let cname = expr_single_ident(&eb.left)?;
            if cname == var_name {
                return None;
            }
            Some((cname, expr_int_const(&eb.right)?))
        }
        Expr::Assign(ea) => {
            let cname = expr_single_ident(&ea.left)?;
            if cname == var_name {
                return None;
            }
            let Expr::Binary(add) = unwrap_parens(&ea.right) else {
                return None;
            };
            if !matches!(add.op, BinOp::Add(_)) {
                return None;
            }
            if expr_single_ident(&add.left).as_deref() == Some(&cname) {
                Some((cname, expr_int_const(&add.right)?))
            } else if expr_single_ident(&add.right).as_deref() == Some(&cname) {
                Some((cname, expr_int_const(&add.left)?))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn unify_simple_expr_type(a: &str, b: &str) -> Option<String> {
    if a == b {
        return Some(a.to_owned());
    }
    if a == "Option<unknown>" && b.starts_with("Option<") {
        return Some(b.to_owned());
    }
    if b == "Option<unknown>" && a.starts_with("Option<") {
        return Some(a.to_owned());
    }
    None
}

fn needs_parens_for_postfix(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Binary(_)
            | Expr::Unary(_)
            | Expr::Cast(_)
            | Expr::Range(_)
            | Expr::Assign(_)
            | Expr::Closure(_)
            | Expr::If(_)
            | Expr::Match(_)
    )
}

fn block_is_diverging(block: &Block) -> bool {
    match block.stmts.last() {
        Some(Stmt::Expr(expr, _)) => expr_is_diverging(expr),
        Some(Stmt::Macro(sm)) => {
            matches!(
                sm.mac.path.segments.last().map(|s| s.ident.to_string()).as_deref(),
                Some("panic" | "unreachable" | "todo" | "unimplemented")
            )
        }
        _ => false,
    }
}

fn expr_is_diverging(expr: &Expr) -> bool {
    match unwrap_parens(expr) {
        Expr::Return(_) | Expr::Break(_) | Expr::Continue(_) => true,
        Expr::Block(eb) => block_is_diverging(&eb.block),
        Expr::If(ei) => {
            block_is_diverging(&ei.then_branch)
                && ei
                    .else_branch
                    .as_ref()
                    .is_some_and(|(_, eb)| expr_is_diverging(eb))
        }
        Expr::Macro(em) => matches!(
            em.mac.path.segments.last().map(|s| s.ident.to_string()).as_deref(),
            Some("panic" | "unreachable" | "todo" | "unimplemented")
        ),
        _ => false,
    }
}

fn is_void_like_stmt(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Assign(_)
            | Expr::Binary(syn::ExprBinary {
                op: BinOp::AddAssign(_)
                    | BinOp::SubAssign(_)
                    | BinOp::MulAssign(_)
                    | BinOp::DivAssign(_)
                    | BinOp::RemAssign(_)
                    | BinOp::BitAndAssign(_)
                    | BinOp::BitOrAssign(_)
                    | BinOp::BitXorAssign(_)
                    | BinOp::ShlAssign(_)
                    | BinOp::ShrAssign(_),
                ..
            })
            | Expr::Return(_)
            | Expr::Break(_)
            | Expr::Continue(_)
    )
}

/// Best-effort 1-based starting line of a `syn::Stmt`.
pub fn stmt_start_line(stmt: &Stmt) -> usize {
    stmt.to_token_stream()
        .into_iter()
        .next()
        .map_or(0, |t| t.span().start().line)
}

/// Best-effort 1-based starting line of a `syn::Expr`.
pub fn expr_start_line(expr: &Expr) -> usize {
    expr.to_token_stream()
        .into_iter()
        .next()
        .map_or(0, |t| t.span().start().line)
}

fn pat_start_line(pat: &Pat) -> usize {
    pat.to_token_stream()
        .into_iter()
        .next()
        .map_or(0, |t| t.span().start().line)
}
