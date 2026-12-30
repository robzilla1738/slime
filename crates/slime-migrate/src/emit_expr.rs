//! Rust expression, statement, and pattern emitter targeting Slime Edition 0.5 syntax.

use crate::emit::Emitter;
use crate::keywords::escape_ident;
use crate::macros::{escape_slime_plain_string, eval_concat_args, parse_format_macro_args, render_slime_format_string};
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

    /// Renders a block `{ ... }`, shadowing any by-value Rust `mut` parameters locally.
    pub fn emit_block_with_prelude(&mut self, block: &Block, by_val_mut: &[String]) {
        self.out.push_str("{\n");
        self.indent += 1;
        for name in by_val_mut {
            self.write_indent();
            self.out.push_str(&format!("let mut {name} = {name}\n"));
        }
        let len = block.stmts.len();
        for (i, stmt) in block.stmts.iter().enumerate() {
            let line = stmt_start_line(stmt);
            self.flush_comments_before(line, false);
            self.emit_stmt(stmt, i + 1 == len);
        }
        let end_line = block.brace_token.span.close().start().line;
        self.flush_comments_before(end_line, false);
        self.indent = self.indent.saturating_sub(1);
        self.write_indent();
        self.out.push('}');
    }

    /// Renders a single statement inside a block.
    pub fn emit_stmt(&mut self, stmt: &Stmt, is_last: bool) {
        match stmt {
            Stmt::Local(local) => {
                let line = local.let_token.span.start().line;
                self.write_indent();
                let pat = self.render_pat(&local.pat);
                let (lhs, ty_ann) = match &local.pat {
                    Pat::Type(pt) => {
                        let p = self.render_pat(&pt.pat);
                        let t = translate_type(&pt.ty, self.self_ty_name.as_deref());
                        if let Some((code, msg)) = t.note {
                            self.flag(code, line, msg);
                        }
                        (p, Some(t.text))
                    }
                    _ => (pat, None),
                };
                self.out.push_str("let ");
                self.out.push_str(&lhs);
                if let Some(ty) = ty_ann {
                    self.out.push_str(": ");
                    self.out.push_str(&ty);
                }
                if let Some(init) = &local.init {
                    self.out.push_str(" = ");
                    let val = self.render_expr(&init.expr);
                    self.out.push_str(&val);
                    if let Some((_, diverge)) = &init.diverge {
                        self.out.push_str(" else ");
                        if let Expr::Block(eb) = diverge.as_ref() {
                            self.emit_block(&eb.block);
                        } else {
                            let d = self.render_expr(diverge);
                            self.out.push_str("{ ");
                            self.out.push_str(&d);
                            self.out.push_str(" }");
                        }
                    }
                } else {
                    self.flag("M_UNINIT_LET", line, "uninitialized `let` binding needs an explicit initializer in Slime");
                    self.out.push_str(" = /* uninitialized */ ()");
                }
                self.flush_trailing_comment(line);
                self.out.push('\n');
            }
            Stmt::Expr(expr, semi) => {
                let line = expr_start_line(expr);
                if let Expr::Unsafe(eu) = expr {
                    let owner = self.current_fn.clone().unwrap_or_else(|| "block".to_owned());
                    let obs = analyze_unsafe_block(&eu.block, &owner, &mut self.obligation_counter);
                    self.emit_obligations(obs);
                    self.flag("M_UNSAFE", line, "unsafe block converted to trusted obligation comments");
                    self.emit_block_stmts_inline(&eu.block);
                    return;
                }
                self.write_indent();
                let rendered = self.render_expr(expr);
                self.out.push_str(&rendered);
                if is_last && semi.is_some() && !is_void_like_stmt(expr) {
                    self.out.push(';');
                }
                self.flush_trailing_comment(line);
                self.out.push('\n');
            }
            Stmt::Item(item) => {
                self.emit_item(item);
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

    fn emit_block_stmts_inline(&mut self, block: &Block) {
        let len = block.stmts.len();
        for (i, stmt) in block.stmts.iter().enumerate() {
            let line = stmt_start_line(stmt);
            self.flush_comments_before(line, false);
            self.emit_stmt(stmt, i + 1 == len);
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
                    let bare_ty = crate::types::strip_generic_args(&ty);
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
                rendered
            }
            Expr::Binary(eb) => {
                let lhs = self.render_expr(&eb.left);
                let rhs = self.render_expr(&eb.right);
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
                        if looks_integer_not(&eu.expr) {
                            format!("~{inner}")
                        } else {
                            format!("!{inner}")
                        }
                    }
                    UnOp::Neg(_) => format!("-{}", self.render_expr(&eu.expr)),
                    UnOp::Deref(_) => {
                        // In Slime, Box<T> and borrowed views auto-deref on field/method access.
                        let inner = self.render_expr(&eu.expr);
                        if is_plain_ident_or_field(&eu.expr) {
                            self.flag("M_DEREF", line, "explicit `*` dereference dropped; verify value/Box semantics");
                            inner
                        } else {
                            self.flag("M_DEREF", line, "explicit `*` dereference dropped; verify pointer safety");
                            inner
                        }
                    }
                    _ => self.render_expr(&eu.expr),
                }
            }
            Expr::Reference(er) => self.render_expr(&er.expr),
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
                format!("{lhs} = {rhs}")
            }
            Expr::Call(ec) => self.render_call(ec),
            Expr::MethodCall(emc) => self.render_method_call(emc),
            Expr::Struct(es) => {
                let line = es.brace_token.span.open().start().line;
                let (path, note) = translate_expr_path(&es.path, self.self_ty_name.as_deref());
                if let Some((code, msg)) = note {
                    self.flag(code, line, msg);
                }
                let mut fields: Vec<String> = es
                    .fields
                    .iter()
                    .map(|fv| {
                        let name = match &fv.member {
                            Member::Named(id) => escape_ident(&id.to_string()),
                            Member::Unnamed(idx) => format!("_{}", idx.index),
                        };
                        let val = self.render_expr(&fv.expr);
                        if fv.colon_token.is_none() {
                            name
                        } else {
                            format!("{name}: {val}")
                        }
                    })
                    .collect();
                if let Some(rest) = &es.rest {
                    let rest_s = self.render_expr(rest);
                    self.flag("M_STRUCT_UPDATE", line, "struct update syntax `..base` needs explicit field copies in Slime");
                    fields.push(format!("/* ..{rest_s} */"));
                }
                if fields.is_empty() {
                    format!("{path} {{}}")
                } else {
                    format!("{path} {{ {} }}", fields.join(", "))
                }
            }
            Expr::Range(er) => {
                let start = er.start.as_ref().map(|e| self.render_expr(e)).unwrap_or_default();
                let end = er.end.as_ref().map(|e| self.render_expr(e)).unwrap_or_default();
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
                let saved = std::mem::take(&mut self.out);
                self.emit_block(&eb.block);
                std::mem::replace(&mut self.out, saved)
            }
            Expr::Unsafe(eu) => {
                let line = eu.unsafe_token.span.start().line;
                let owner = self.current_fn.clone().unwrap_or_else(|| "expr".to_owned());
                let obs = analyze_unsafe_block(&eu.block, &owner, &mut self.obligation_counter);
                self.flag("M_UNSAFE", line, "unsafe expression converted to trusted obligation comments");
                let mut prefix = String::new();
                let indent = self.indent_str();
                self.uses_trusted = true;
                for ob in obs {
                    prefix.push_str(&ob.to_slime_comment(&indent));
                    self.obligations.push(ob);
                }
                let saved = std::mem::take(&mut self.out);
                self.emit_block(&eu.block);
                let blk = std::mem::replace(&mut self.out, saved);
                format!("{prefix}{indent}{blk}")
            }
            Expr::Loop(el) => {
                let label = el
                    .label
                    .as_ref()
                    .map(|l| format!("'{}: ", l.name.ident))
                    .unwrap_or_default();
                let saved = std::mem::take(&mut self.out);
                self.emit_block(&el.body);
                let blk = std::mem::replace(&mut self.out, saved);
                format!("{label}loop {blk}")
            }
            Expr::While(ew) => {
                let label = ew
                    .label
                    .as_ref()
                    .map(|l| format!("'{}: ", l.name.ident))
                    .unwrap_or_default();
                let cond = self.render_no_struct_cond(&ew.cond);
                let saved = std::mem::take(&mut self.out);
                self.emit_block(&ew.body);
                let blk = std::mem::replace(&mut self.out, saved);
                format!("{label}while {cond} {blk}")
            }
            Expr::ForLoop(ef) => {
                let label = ef
                    .label
                    .as_ref()
                    .map(|l| format!("'{}: ", l.name.ident))
                    .unwrap_or_default();
                let pat = self.render_pat(&ef.pat);
                let iter = self.render_for_iter(&ef.expr);
                let saved = std::mem::take(&mut self.out);
                self.emit_block(&ef.body);
                let blk = std::mem::replace(&mut self.out, saved);
                format!("{label}for {pat} in {iter} {blk}")
            }
            Expr::Let(el) => {
                let pat = self.render_pat(&el.pat);
                let val = self.render_expr(&el.expr);
                format!("let {pat} = {val}")
            }
            Expr::Closure(ec) => {
                let params: Vec<String> = ec.inputs.iter().map(|p| self.render_closure_param(p)).collect();
                let ret = match &ec.output {
                    syn::ReturnType::Default => String::new(),
                    syn::ReturnType::Type(_, ty) => format!(" -> {}", translate_type(ty, self.self_ty_name.as_deref()).text),
                };
                let body = if matches!(ec.body.as_ref(), Expr::Assign(_)) || is_void_like_stmt(&ec.body) && !matches!(ec.body.as_ref(), Expr::Block(_) | Expr::Return(_) | Expr::Break(_) | Expr::Continue(_)) {
                    format!("{{ {} }}", self.render_expr(&ec.body))
                } else {
                    self.render_expr(&ec.body)
                };
                if params.is_empty() {
                    format!("||{ret} {body}")
                } else {
                    format!("|{}|{ret} {body}", params.join(", "))
                }
            }
            Expr::Macro(em) => self.render_macro(&em.mac, em.mac.bang_token.span.start().line),
            Expr::Await(ea) => {
                let line = ea.await_token.span.start().line;
                self.flag("M_ASYNC", line, "Rust `.await` needs explicit Slime task/spawn lowering");
                self.render_expr(&ea.base)
            }
            Expr::Async(ea) => {
                let line = ea.async_token.span.start().line;
                self.flag("M_ASYNC", line, "Rust `async` block needs explicit Slime task lowering");
                let saved = std::mem::take(&mut self.out);
                self.emit_block(&ea.block);
                std::mem::replace(&mut self.out, saved)
            }
            Expr::TryBlock(et) => {
                let line = et.try_token.span.start().line;
                self.flag("M_TRY_BLOCK", line, "nightly `try {}` block needs Result helper conversion");
                let saved = std::mem::take(&mut self.out);
                self.emit_block(&et.block);
                std::mem::replace(&mut self.out, saved)
            }
            Expr::Const(ec) => {
                let saved = std::mem::take(&mut self.out);
                self.emit_block(&ec.block);
                let blk = std::mem::replace(&mut self.out, saved);
                format!("comptime {blk}")
            }
            other => {
                let line = expr_start_line(other);
                self.flag("M_UNSUPPORTED_EXPR", line, "unhandled Rust expression form");
                other.to_token_stream().to_string()
            }
        }
    }

    fn render_if_expr(&mut self, ei: &ExprIf) -> String {
        let cond = self.render_no_struct_cond(&ei.cond);
        let saved = std::mem::take(&mut self.out);
        self.emit_block(&ei.then_branch);
        let then_s = std::mem::replace(&mut self.out, saved);
        let else_s = match &ei.else_branch {
            Some((_, eb)) => match eb.as_ref() {
                Expr::If(next_if) => format!(" else {}", self.render_if_expr(next_if)),
                Expr::Block(b) => {
                    let s = std::mem::take(&mut self.out);
                    self.emit_block(&b.block);
                    let blk = std::mem::replace(&mut self.out, s);
                    format!(" else {blk}")
                }
                other => format!(" else {{ {} }}", self.render_expr(other)),
            },
            None => String::new(),
        };
        format!("if {cond} {then_s}{else_s}")
    }

    fn render_match_expr(&mut self, em: &ExprMatch) -> String {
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
            if let Some((_, guard)) = &arm.guard {
                s.push_str(" if ");
                s.push_str(&self.render_expr(guard));
            }
            s.push_str(" => ");
            s.push_str(&self.render_expr(&arm.body));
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
            _ => self.render_expr(expr),
        }
    }

    fn render_for_iter(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::MethodCall(mc) if mc.args.is_empty() && matches!(mc.method.to_string().as_str(), "iter" | "into_iter" | "iter_mut") => {
                self.render_expr(&mc.receiver)
            }
            _ => self.render_no_struct_cond(expr),
        }
    }

    fn render_call(&mut self, ec: &syn::ExprCall) -> String {
        let line = ec.paren_token.span.open().start().line;
        let args: Vec<String> = ec.args.iter().map(|a| self.render_expr(a)).collect();

        if let Expr::Path(ep) = ec.func.as_ref() {
            let segs: Vec<String> = ep.path.segments.iter().map(|s| s.ident.to_string()).collect();
            let joined = segs.join("::");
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

    fn render_method_call(&mut self, emc: &syn::ExprMethodCall) -> String {
        let line = emc.method.span().start().line;
        let method = emc.method.to_string();
        let recv = self.render_expr(&emc.receiver);
        let args: Vec<String> = emc.args.iter().map(|a| self.render_expr(a)).collect();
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

        // Direct idiomatic method rewrites for everyday Rust -> Slime.
        if args.is_empty() && targs.is_empty() {
            match method.as_str() {
                "to_owned" | "into_string" => return format!("{recv}.to_string()"),
                "copied" | "cloned" => return recv,
                "into_boxed_str" => return format!("{recv}.to_string()"),
                "deref" => return recv,
                "as_mut" => return format!("{recv}.get_mut()"),
                "as_ref" => return recv,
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
        let inner = self.render_expr(expr);
        let wrapped = if needs_parens_for_postfix(expr) {
            format!("({inner})")
        } else {
            inner
        };
        let target = translate_type(ty, self.self_ty_name.as_deref()).text;
        match target.as_str() {
            "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64"
            | "u128" | "usize" | "f32" | "f64" | "char" => {
                if matches!(expr, Expr::Lit(el) if matches!(el.lit, Lit::Float(_))) && target == "i32" {
                    format!("{wrapped}.trunc_i32()")
                } else if matches!(expr, Expr::Lit(el) if matches!(el.lit, Lit::Float(_))) && target == "i64" {
                    format!("{wrapped}.trunc_i64()")
                } else {
                    format!("{wrapped}.to_{target}()")
                }
            }
            _ if target.starts_with("Ptr<") || target.starts_with("MutPtr<") => {
                self.flag("M_RAW_PTR", line, "raw pointer cast requires `trusted = true` boundary");
                format!("{wrapped} /* as {target} */")
            }
            _ => {
                self.flag("M_CAST", line, format!("non-primitive cast `as {target}` needs manual review"));
                format!("{wrapped}.to_{target}()")
            }
        }
    }

    pub(crate) fn render_macro(&mut self, mac: &syn::Macro, line: usize) -> String {
        let name = mac
            .path
            .segments
            .last()
            .map(|s| s.ident.to_string())
            .unwrap_or_default();

        match name.as_str() {
            "format" => {
                if let Some((fmt, pos, named)) = parse_format_macro_args(&mac.tokens) {
                    return render_slime_format_string(&fmt, &pos, &named, |e| self.render_expr(e));
                }
                self.flag("M_MACRO_ARGS", line, "could not parse `format!` arguments");
                format!("format({})", mac.tokens)
            }
            "println" | "print" | "eprintln" | "eprint" => {
                let target = if name.starts_with('e') { "eprintln" } else { name.as_str() };
                if mac.tokens.is_empty() {
                    return format!("{target}(\"\")");
                }
                if let Some((fmt, pos, named)) = parse_format_macro_args(&mac.tokens) {
                    let s = render_slime_format_string(&fmt, &pos, &named, |e| self.render_expr(e));
                    return format!("{target}({s})");
                }
                self.flag("M_MACRO_ARGS", line, format!("could not parse `{name}!` arguments"));
                format!("{target}({})", mac.tokens)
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
                format!("\"/* concat!({}) */\"", mac.tokens)
            }
            "stringify" => escape_slime_plain_string(&mac.tokens.to_string()),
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
                    render_slime_format_string(&fmt, &pos, &named, |e| self.render_expr(e))
                } else {
                    escape_slime_plain_string(&mac.tokens.to_string())
                };
                format!("assert false, {msg}")
            }
            "write" | "writeln" => {
                if let Ok(w) = syn::parse2::<WriteArgs>(mac.tokens.clone()) {
                    let dst = self.render_expr(&w.dst);
                    let suffix = if name == "writeln" { "\\n" } else { "" };
                    if let Some((fmt, pos, named)) = parse_format_macro_args(&w.rest) {
                        let fmt_with_nl = format!("{fmt}{suffix}");
                        let s = render_slime_format_string(&fmt_with_nl, &pos, &named, |e| self.render_expr(e));
                        return format!("{dst}.push_str({s})");
                    }
                }
                self.flag("M_MACRO_UNEXPANDED", line, format!("`{name}!` needs explicit formatter call"));
                format!("/* {name}!({}) */", mac.tokens)
            }
            "include_str" | "include_bytes" | "env" => {
                self.flag("M_MACRO_UNEXPANDED", line, format!("`{name}!` should become Slime `embed(...)` or config param"));
                format!("/* {name}!({}) */ \"\"", mac.tokens)
            }
            "asm" | "global_asm" => {
                self.uses_trusted = true;
                self.flag("M_INLINE_ASM", line, "inline assembly requires `trusted = true` C primitive shim");
                format!("/* trusted asm!({}) */ ()", mac.tokens)
            }
            _ => {
                self.flag("M_MACRO_UNEXPANDED", line, format!("unexpanded macro `{name}!`"));
                format!("/* {name}!({}) */ ()", mac.tokens)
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
                if let Some((_, sub)) = &pi.subpat {
                    format!("{mut_kw}{name} @ {}", self.render_pat(sub))
                } else {
                    format!("{mut_kw}{name}")
                }
            }
            Pat::Lit(pl) => self.render_lit(&pl.lit),
            Pat::Path(pp) => translate_expr_path(&pp.path, self.self_ty_name.as_deref()).0,
            Pat::Tuple(pt) => {
                let elems: Vec<String> = pt.elems.iter().map(|e| self.render_pat(e)).collect();
                format!("({})", elems.join(", "))
            }
            Pat::TupleStruct(pts) => {
                let path = translate_expr_path(&pts.path, self.self_ty_name.as_deref()).0;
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

struct MatchesArgs {
    expr: Expr,
    pat: Pat,
    guard: Option<Expr>,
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

struct WriteArgs {
    dst: Expr,
    rest: proc_macro2::TokenStream,
}

impl syn::parse::Parse for WriteArgs {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let dst: Expr = input.parse()?;
        let _comma: syn::Token![,] = input.parse()?;
        let rest: proc_macro2::TokenStream = input.parse()?;
        Ok(Self { dst, rest })
    }
}

fn looks_integer_not(expr: &Expr) -> bool {
    match expr {
        Expr::Lit(el) => matches!(el.lit, Lit::Int(_)),
        Expr::Paren(p) => looks_integer_not(&p.expr),
        Expr::Binary(b) => matches!(
            b.op,
            BinOp::BitAnd(_) | BinOp::BitOr(_) | BinOp::BitXor(_) | BinOp::Shl(_) | BinOp::Shr(_)
        ),
        _ => false,
    }
}

fn is_plain_ident_or_field(expr: &Expr) -> bool {
    matches!(expr, Expr::Path(_) | Expr::Field(_))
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
