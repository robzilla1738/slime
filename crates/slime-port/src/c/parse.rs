//! Recursive-descent + Pratt parser for C11 source files.

use crate::c::ast::{CType, CUnit, Expr, FnDecl, Item, Param, Stmt, SwitchCase};
use crate::c::lex::{CDefine, TokKind, Token};
use std::collections::BTreeSet;

type ParseErr = (usize, String);
type EnumVariant = (String, Option<Expr>);

struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
    typedef_names: BTreeSet<String>,
    pending_items: Vec<Item>,
}

/// Parses a C token stream and `#define` list into a `CUnit`.
pub fn parse(toks: &[Token], defines: Vec<CDefine>) -> Result<CUnit, (usize, String)> {
    let mut typedef_names = BTreeSet::new();
    for builtin in [
        "size_t", "ssize_t", "ptrdiff_t", "intptr_t", "uintptr_t",
        "int8_t", "int16_t", "int32_t", "int64_t",
        "uint8_t", "uint16_t", "uint32_t", "uint64_t",
        "bool", "FILE", "va_list",
    ] {
        typedef_names.insert(builtin.to_owned());
    }
    let mut p = Parser {
        toks,
        pos: 0,
        typedef_names,
        pending_items: Vec::new(),
    };
    let mut items = Vec::new();
    while !p.is_eof() {
        if p.eat_sym(";") {
            continue;
        }
        // Skip compiler attributes like `__attribute__((...))`.
        p.skip_gnu_attrs();
        if p.eat_kw("extern") && matches!(p.cur().kind, TokKind::Str(_)) {
            p.pos += 1;
            if p.eat_sym("{") {
                while !p.is_eof() && !p.check_sym("}") {
                    if let Some(it) = p.parse_top_item()? {
                        items.append(&mut p.pending_items);
                        items.push(it);
                    }
                }
                p.eat_sym("}");
                continue;
            }
        }
        if let Some(it) = p.parse_top_item()? {
            items.append(&mut p.pending_items);
            items.push(it);
        } else {
            items.append(&mut p.pending_items);
        }
    }
    Ok(CUnit { defines, items })
}

impl<'a> Parser<'a> {
    fn cur(&self) -> &'a Token {
        self.toks.get(self.pos).unwrap_or(&self.toks[self.toks.len() - 1])
    }

    fn peek(&self, offset: usize) -> Option<&'a Token> {
        self.toks.get(self.pos + offset)
    }

    fn line(&self) -> usize {
        self.cur().line
    }

    fn is_eof(&self) -> bool {
        matches!(self.cur().kind, TokKind::Eof)
    }

    fn check_sym(&self, s: &str) -> bool {
        matches!(&self.cur().kind, TokKind::Sym(k) if *k == s)
    }

    fn eat_sym(&mut self, s: &str) -> bool {
        if self.check_sym(s) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_sym(&mut self, s: &str) -> Result<(), (usize, String)> {
        if self.eat_sym(s) {
            Ok(())
        } else {
            Err((self.line(), format!("expected `{s}`, got {:?}", self.cur().kind)))
        }
    }

    fn check_kw(&self, kw: &str) -> bool {
        matches!(&self.cur().kind, TokKind::Ident(k) if k == kw)
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.check_kw(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_ident(&mut self) -> Result<String, (usize, String)> {
        match &self.cur().kind {
            TokKind::Ident(s) => {
                let s = s.clone();
                self.pos += 1;
                Ok(s)
            }
            other => Err((self.line(), format!("expected identifier, got {other:?}"))),
        }
    }

    fn skip_gnu_attrs(&mut self) {
        while self.eat_kw("__attribute__")
            || self.eat_kw("__attribute")
            || self.eat_kw("__declspec")
            || self.eat_kw("__extension__")
        {
            if self.check_sym("(") {
                self.skip_balanced("(", ")");
            }
        }
    }

    fn skip_balanced(&mut self, open: &str, close: &str) {
        if !self.eat_sym(open) {
            return;
        }
        let mut depth = 1usize;
        while !self.is_eof() && depth > 0 {
            if self.eat_sym(open) {
                depth += 1;
            } else if self.eat_sym(close) {
                depth -= 1;
            } else {
                self.pos += 1;
            }
        }
    }

    fn parse_top_item(&mut self) -> Result<Option<Item>, (usize, String)> {
        self.skip_gnu_attrs();
        let line = self.line();

        // Handle `typedef`.
        if self.eat_kw("typedef") {
            if self.eat_kw("struct") || self.eat_kw("union") {
                let is_union = matches!(self.toks.get(self.pos - 1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "union");
                let tag = if let TokKind::Ident(s) = &self.cur().kind {
                    let s = s.clone();
                    self.pos += 1;
                    s
                } else {
                    String::new()
                };
                if self.check_sym("{") {
                    let fields = self.parse_struct_body(&tag)?;
                    let alias = if let TokKind::Ident(_) = &self.cur().kind {
                        self.expect_ident()?
                    } else {
                        tag.clone()
                    };
                    let mut ptr_depth = 0;
                    let mut name = alias;
                    if name.is_empty() {
                        name = format!("anon_struct_{line}");
                    }
                    if self.eat_sym("*") {
                        ptr_depth = 1;
                    }
                    self.typedef_names.insert(name.clone());
                    self.skip_to_semi();
                    if ptr_depth == 0 {
                        return Ok(Some(Item::Struct {
                            is_union,
                            name,
                            fields,
                            line,
                        }));
                    }
                    return Ok(Some(Item::Typedef {
                        name,
                        ty: CType {
                            base: tag,
                            ptr_depth,
                            is_const: false,
                            is_unsigned: false,
                            array_dims: Vec::new(),
                            is_struct: !is_union,
                            is_enum: false,
                            is_union,
                            fn_sig: None,
                        },
                        line,
                    }));
                }
                let ty = CType {
                    base: tag,
                    ptr_depth: self.parse_ptr_stars(),
                    is_const: false,
                    is_unsigned: false,
                    array_dims: Vec::new(),
                    is_struct: !is_union,
                    is_enum: false,
                    is_union,
                    fn_sig: None,
                };
                let alias = self.parse_typedef_name();
                if let Some(a) = alias {
                    self.typedef_names.insert(a.clone());
                    self.skip_to_semi();
                    return Ok(Some(Item::Typedef {
                        name: a,
                        ty,
                        line,
                    }));
                }
                self.skip_to_semi();
                return Ok(None);
            }
            if self.eat_kw("enum") {
                let tag = if let TokKind::Ident(s) = &self.cur().kind {
                    let s = s.clone();
                    self.pos += 1;
                    s
                } else {
                    String::new()
                };
                let variants = if self.check_sym("{") {
                    self.parse_enum_body()?
                } else {
                    Vec::new()
                };
                let name = if let TokKind::Ident(_) = &self.cur().kind {
                    self.expect_ident()?
                } else {
                    tag
                };
                self.typedef_names.insert(name.clone());
                self.skip_to_semi();
                return Ok(Some(Item::Enum {
                    name,
                    variants,
                    line,
                }));
            }
            let (mut ty, _, _) = self.parse_decl_specs()?;
            ty.ptr_depth += self.parse_ptr_stars();
            // Parse typed function-pointer typedef `typedef ret (*name)(args);`.
            if self.check_sym("(") && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("*"))) {
                let ret_ty = ty;
                self.pos += 2;
                let name = self.expect_ident().unwrap_or_default();
                self.eat_sym(")");
                let mut fn_sig = None;
                if self.check_sym("(") {
                    if let Ok((ps, is_var)) = self.parse_param_list() {
                        if !is_var {
                            fn_sig = Some((Box::new(ret_ty), ps.into_iter().map(|p| p.ty).collect()));
                        }
                    }
                }
                if !name.is_empty() {
                    self.typedef_names.insert(name.clone());
                }
                self.skip_to_semi();
                if let Some(sig) = fn_sig {
                    return Ok(Some(Item::Typedef {
                        name,
                        ty: CType {
                            base: "fn_ptr".to_owned(),
                            ptr_depth: 0,
                            is_const: false,
                            is_unsigned: false,
                            array_dims: Vec::new(),
                            is_struct: false,
                            is_enum: false,
                            is_union: false,
                            fn_sig: Some(sig),
                        },
                        line,
                    }));
                }
                return Ok(None);
            }
            ty.ptr_depth += self.parse_ptr_stars();
            let alias = self.expect_ident().unwrap_or_default();
            if !alias.is_empty() {
                self.typedef_names.insert(alias.clone());
            }
            ty.array_dims = self.parse_array_dims();
            self.skip_to_semi();
            return Ok(Some(Item::Typedef {
                name: alias,
                ty,
                line,
            }));
        }

        // Parse declaration specifiers.
        let (mut base_ty, is_static, is_inline) = self.parse_decl_specs()?;

        // Bare `struct Foo { ... };` or `enum E { ... };`.
        if (base_ty.is_struct || base_ty.is_union) && self.check_sym("{") {
            let fields = self.parse_struct_body(&base_ty.base)?;
            if self.eat_sym(";") {
                return Ok(Some(Item::Struct {
                    is_union: base_ty.is_union,
                    name: base_ty.base,
                    fields,
                    line,
                }));
            }
        }
        if base_ty.is_enum && self.check_sym("{") {
            let variants = self.parse_enum_body()?;
            if self.eat_sym(";") {
                return Ok(Some(Item::Enum {
                    name: base_ty.base,
                    variants,
                    line,
                }));
            }
        }

        base_ty.ptr_depth += self.parse_ptr_stars();
        self.skip_gnu_attrs();
        if self.check_sym(";") {
            self.pos += 1;
            return Ok(None);
        }
        let Ok(name) = self.expect_ident() else {
            self.skip_to_semi();
            return Ok(None);
        };
        if self.check_sym("(") {
            let (params, is_variadic) = self.parse_param_list()?;
            self.skip_gnu_attrs();
            let body = if self.check_sym("{") {
                Some(self.parse_block()?)
            } else {
                self.eat_sym(";");
                None
            };
            return Ok(Some(Item::Fn(FnDecl {
                is_static,
                is_inline,
                is_variadic,
                name,
                ret_ty: base_ty,
                params,
                body,
                line,
            })));
        }

        base_ty.array_dims = self.parse_array_dims();
        let init = if self.eat_sym("=") {
            Some(self.parse_assign_expr()?)
        } else {
            None
        };
        self.skip_to_semi();
        Ok(Some(Item::Global {
            is_static,
            name,
            ty: base_ty,
            init,
            line,
        }))
    }

    fn parse_typedef_name(&mut self) -> Option<String> {
        if let TokKind::Ident(s) = &self.cur().kind {
            let s = s.clone();
            self.pos += 1;
            Some(s)
        } else {
            None
        }
    }

    fn skip_to_semi(&mut self) {
        let mut depth = 0usize;
        while !self.is_eof() {
            if self.check_sym("{") || self.check_sym("(") {
                depth += 1;
            } else if self.check_sym("}") || self.check_sym(")") {
                depth = depth.saturating_sub(1);
            } else if depth == 0 && self.eat_sym(";") {
                break;
            }
            self.pos += 1;
        }
    }

    fn parse_decl_specs(&mut self) -> Result<(CType, bool, bool), (usize, String)> {
        let mut is_static = false;
        let mut is_inline = false;
        let mut is_const = false;
        let mut is_unsigned = false;
        let mut is_struct = false;
        let mut is_enum = false;
        let mut is_union = false;
        let mut parts: Vec<String> = Vec::new();
        loop {
            self.skip_gnu_attrs();
            let TokKind::Ident(word) = self.cur().kind.clone() else {
                break;
            };
            match word.as_str() {
                "static" => {
                    is_static = true;
                    self.pos += 1;
                }
                "inline" | "__inline" | "__inline__" => {
                    is_inline = true;
                    self.pos += 1;
                }
                "extern" | "register" | "volatile" | "restrict" | "__restrict" | "__restrict__" | "_Atomic" => {
                    self.pos += 1;
                }
                "const" => {
                    is_const = true;
                    self.pos += 1;
                }
                "unsigned" => {
                    is_unsigned = true;
                    self.pos += 1;
                }
                "signed" => {
                    self.pos += 1;
                }
                // Unwrap C export-visibility macro wrappers like `CJSON_PUBLIC(const char *)`.
                macro_name
                    if parts.is_empty()
                        && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("(")))
                        && macro_name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') =>
                {
                    self.pos += 2;
                    let (inner_ty, _, _) = self.parse_decl_specs()?;
                    let inner_ptr = self.parse_ptr_stars();
                    self.eat_sym(")");
                    let mut unwrapped = inner_ty;
                    unwrapped.ptr_depth += inner_ptr;
                    unwrapped.is_const |= is_const;
                    return Ok((unwrapped, is_static, is_inline));
                }
                // Allow unknown typedef names in decl position when followed by `*`, `const`, or an ident.
                other
                    if parts.is_empty()
                        && matches!(
                            self.peek(1).map(|t| &t.kind),
                            Some(TokKind::Sym("*") | TokKind::Ident(_))
                        )
                        && !matches!(
                            other,
                            "struct" | "union" | "enum" | "typedef" | "static" | "inline"
                                | "__inline" | "__inline__" | "extern" | "register" | "volatile"
                                | "restrict" | "__restrict" | "__restrict__" | "_Atomic"
                                | "const" | "unsigned" | "signed" | "void" | "char" | "short"
                                | "int" | "long" | "float" | "double" | "_Bool"
                                | "return" | "if" | "while" | "for" | "switch" | "case" | "default"
                                | "do" | "goto" | "else" | "break" | "continue" | "sizeof"
                        ) =>
                {
                    parts.push(word);
                    self.pos += 1;
                    break;
                }
                "struct" => {
                    is_struct = true;
                    self.pos += 1;
                    if let TokKind::Ident(tag) = &self.cur().kind {
                        parts.push(tag.clone());
                        self.pos += 1;
                    }
                    break;
                }
                "union" => {
                    is_union = true;
                    self.pos += 1;
                    if let TokKind::Ident(tag) = &self.cur().kind {
                        parts.push(tag.clone());
                        self.pos += 1;
                    }
                    break;
                }
                "enum" => {
                    is_enum = true;
                    self.pos += 1;
                    if let TokKind::Ident(tag) = &self.cur().kind {
                        parts.push(tag.clone());
                        self.pos += 1;
                    }
                    break;
                }
                "void" | "char" | "short" | "int" | "long" | "float" | "double" | "_Bool" => {
                    parts.push(word);
                    self.pos += 1;
                }
                other if parts.is_empty() && self.typedef_names.contains(other) => {
                    parts.push(word);
                    self.pos += 1;
                    break;
                }
                _ => break,
            }
        }
        let base = if parts.is_empty() {
            if is_struct || is_union || is_enum {
                String::new()
            } else if is_unsigned {
                "unsigned int".to_owned()
            } else {
                "int".to_owned()
            }
        } else {
            parts.join(" ")
        };
        Ok((
            CType {
                base,
                ptr_depth: 0,
                is_const,
                is_unsigned,
                array_dims: Vec::new(),
                is_struct,
                is_enum,
                is_union,
                fn_sig: None,
            },
            is_static,
            is_inline,
        ))
    }

    fn parse_ptr_stars(&mut self) -> usize {
        let mut depth = 0usize;
        while self.eat_sym("*") {
            depth += 1;
            while self.eat_kw("const") || self.eat_kw("volatile") || self.eat_kw("restrict") || self.eat_kw("__restrict") {}
        }
        depth
    }

    fn parse_array_dims(&mut self) -> Vec<Option<String>> {
        let mut dims = Vec::new();
        while self.eat_sym("[") {
            let mut text = String::new();
            while !self.is_eof() && !self.check_sym("]") {
                match &self.cur().kind {
                    TokKind::Int(s) | TokKind::Ident(s) => text.push_str(s),
                    TokKind::Sym(s) => text.push_str(s),
                    _ => {}
                }
                self.pos += 1;
            }
            self.eat_sym("]");
            let t = text.trim();
            dims.push(if t.is_empty() { None } else { Some(t.to_owned()) });
        }
        dims
    }

    fn parse_struct_body(&mut self, parent: &str) -> Result<Vec<(String, CType)>, (usize, String)> {
        self.expect_sym("{")?;
        let mut fields = Vec::new();
        let mut anon_idx = 0usize;
        while !self.is_eof() && !self.check_sym("}") {
            if self.eat_sym(";") {
                continue;
            }
            let (base_ty, _, _) = self.parse_decl_specs()?;
            if (base_ty.is_struct || base_ty.is_union) && self.check_sym("{") {
                let nested_line = self.line();
                let nested_parent = if base_ty.base.is_empty() {
                    anon_idx += 1;
                    format!("{parent}_{anon_idx}")
                } else {
                    base_ty.base.clone()
                };
                let nested = self.parse_struct_body(&nested_parent)?;
                let ptr_depth = self.parse_ptr_stars();
                if let TokKind::Ident(fname) = &self.cur().kind {
                    let fname = fname.clone();
                    self.pos += 1;
                    let mut fty = base_ty;
                    if fty.base.is_empty() {
                        let prefix = if fty.is_union { "AnonUnion" } else { "AnonStruct" };
                        fty.base = if parent.is_empty() {
                            format!("{prefix}_{fname}_{anon_idx}")
                        } else {
                            format!("{prefix}_{parent}_{fname}")
                        };
                    }
                    self.pending_items.push(Item::Struct {
                        is_union: fty.is_union,
                        name: fty.base.clone(),
                        fields: nested,
                        line: nested_line,
                    });
                    fty.ptr_depth += ptr_depth;
                    fty.array_dims = self.parse_array_dims();
                    fields.push((fname, fty));
                } else {
                    for (n, mut fty) in nested {
                        fty.is_union |= base_ty.is_union;
                        fields.push((n, fty));
                    }
                }
                self.skip_to_semi();
                continue;
            }
            loop {
                let mut fty = base_ty.clone();
                fty.ptr_depth += self.parse_ptr_stars();
                if self.check_sym("(") && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("*"))) {
                    let ret_ty = fty;
                    self.pos += 2;
                    let fname = self.expect_ident().unwrap_or_default();
                    self.eat_sym(")");
                    let fn_sig = if self.check_sym("(") {
                        self.parse_param_list()
                            .ok()
                            .filter(|(_, is_var)| !*is_var)
                            .map(|(ps, _)| (Box::new(ret_ty), ps.into_iter().map(|p| p.ty).collect()))
                    } else {
                        None
                    };
                    if !fname.is_empty() {
                        fields.push((
                            fname,
                            CType {
                                base: "fn_ptr".to_owned(),
                                ptr_depth: 0,
                                is_const: false,
                                is_unsigned: false,
                                array_dims: Vec::new(),
                                is_struct: false,
                                is_enum: false,
                                is_union: false,
                                fn_sig,
                            },
                        ));
                    }
                    if !self.eat_sym(",") {
                        break;
                    }
                    continue;
                }
                let fname = match &self.cur().kind {
                    TokKind::Ident(s) => {
                        let s = s.clone();
                        self.pos += 1;
                        s
                    }
                    _ => break,
                };
                fty.array_dims = self.parse_array_dims();
                if self.eat_sym(":") {
                    // Bitfield width skipped.
                    let _ = self.parse_assign_expr();
                }
                fields.push((fname, fty));
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.skip_to_semi();
        }
        self.expect_sym("}")?;
        Ok(fields)
    }

    fn parse_enum_body(&mut self) -> Result<Vec<EnumVariant>, ParseErr> {
        self.expect_sym("{")?;
        let mut vars = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            let vname = self.expect_ident()?;
            let val = if self.eat_sym("=") {
                Some(self.parse_assign_expr()?)
            } else {
                None
            };
            vars.push((vname, val));
            if !self.eat_sym(",") {
                break;
            }
            if self.check_sym("}") {
                break;
            }
        }
        self.expect_sym("}")?;
        Ok(vars)
    }

    fn parse_param_list(&mut self) -> Result<(Vec<Param>, bool), (usize, String)> {
        self.expect_sym("(")?;
        let mut params = Vec::new();
        let mut is_variadic = false;
        if self.check_kw("void") && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym(")"))) {
            self.pos += 2;
            return Ok((params, false));
        }
        while !self.is_eof() && !self.check_sym(")") {
            if self.eat_sym("...") {
                is_variadic = true;
                break;
            }
            let (mut ty, _, _) = self.parse_decl_specs()?;
            ty.ptr_depth += self.parse_ptr_stars();
            // Function pointer parameter `ret (*fn)(args)`.
            if self.check_sym("(") && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("*"))) {
                let ret_ty = ty.clone();
                self.pos += 2;
                let fname = self.expect_ident().unwrap_or_else(|_| "cb".to_owned());
                self.eat_sym(")");
                let fn_sig = if self.check_sym("(") {
                    self.parse_param_list()
                        .ok()
                        .filter(|(_, is_var)| !*is_var)
                        .map(|(ps, _)| (Box::new(ret_ty), ps.into_iter().map(|p| p.ty).collect()))
                } else {
                    None
                };
                ty.base = "fn_ptr".to_owned();
                ty.ptr_depth = 0;
                ty.fn_sig = fn_sig;
                params.push(Param { name: fname, ty });
            } else {
                let name = if let TokKind::Ident(s) = &self.cur().kind {
                    let s = s.clone();
                    self.pos += 1;
                    s
                } else {
                    String::new()
                };
                ty.array_dims = self.parse_array_dims();
                params.push(Param { name, ty });
            }
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(")")?;
        Ok((params, is_variadic))
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, (usize, String)> {
        self.expect_sym("{")?;
        let mut stmts = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            stmts.push(self.parse_stmt()?);
        }
        self.expect_sym("}")?;
        Ok(stmts)
    }

    fn looks_like_type_start(&self) -> bool {
        let TokKind::Ident(w) = &self.cur().kind else {
            return false;
        };
        matches!(
            w.as_str(),
            "const" | "static" | "register" | "volatile" | "unsigned" | "signed"
                | "void" | "char" | "short" | "int" | "long" | "float" | "double"
                | "_Bool" | "struct" | "enum" | "union" | "restrict"
        ) || (self.typedef_names.contains(w)
            && !matches!(
                self.peek(1).map(|t| &t.kind),
                Some(TokKind::Sym("(") | TokKind::Sym("=") | TokKind::Sym("."))
            ))
    }

    fn parse_stmt(&mut self) -> Result<Stmt, (usize, String)> {
        let line = self.line();
        if self.eat_sym(";") {
            return Ok(Stmt::Empty(line));
        }
        if self.check_sym("{") {
            return Ok(Stmt::Block(self.parse_block()?, line));
        }
        if self.eat_kw("if") {
            self.expect_sym("(")?;
            let cond = self.parse_expr()?;
            self.expect_sym(")")?;
            let then_s = Box::new(self.parse_stmt()?);
            let else_s = if self.eat_kw("else") {
                Some(Box::new(self.parse_stmt()?))
            } else {
                None
            };
            return Ok(Stmt::If {
                cond,
                then_s,
                else_s,
                line,
            });
        }
        if self.eat_kw("while") {
            self.expect_sym("(")?;
            let cond = self.parse_expr()?;
            self.expect_sym(")")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::While { cond, body, line });
        }
        if self.eat_kw("do") {
            let body = Box::new(self.parse_stmt()?);
            if !self.eat_kw("while") {
                return Err((self.line(), "expected `while` after `do` body".to_owned()));
            }
            self.expect_sym("(")?;
            let cond = self.parse_expr()?;
            self.expect_sym(")")?;
            self.eat_sym(";");
            return Ok(Stmt::DoWhile { body, cond, line });
        }
        if self.eat_kw("for") {
            self.expect_sym("(")?;
            let init = if self.eat_sym(";") {
                None
            } else if self.looks_like_type_start() {
                Some(Box::new(self.parse_local_decl(line)?))
            } else {
                let e = self.parse_expr()?;
                self.expect_sym(";")?;
                Some(Box::new(Stmt::Expr(e, line)))
            };
            let cond = if self.eat_sym(";") {
                None
            } else {
                let c = self.parse_expr()?;
                self.expect_sym(";")?;
                Some(c)
            };
            let step = if self.check_sym(")") {
                None
            } else {
                Some(self.parse_expr()?)
            };
            self.expect_sym(")")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::For {
                init,
                cond,
                step,
                body,
                line,
            });
        }
        if self.eat_kw("switch") {
            return self.parse_switch(line);
        }
        if self.eat_kw("return") {
            let expr = if self.check_sym(";") {
                None
            } else {
                Some(self.parse_expr()?)
            };
            self.eat_sym(";");
            return Ok(Stmt::Return(expr, line));
        }
        if self.eat_kw("break") {
            self.eat_sym(";");
            return Ok(Stmt::Break(line));
        }
        if self.eat_kw("continue") {
            self.eat_sym(";");
            return Ok(Stmt::Continue(line));
        }
        if self.eat_kw("goto") {
            let label = self.expect_ident()?;
            self.eat_sym(";");
            return Ok(Stmt::Goto(label, line));
        }
        if self.eat_kw("asm") || self.eat_kw("__asm__") || self.eat_kw("__asm") {
            self.eat_kw("volatile");
            self.eat_kw("__volatile__");
            let mut raw = String::new();
            if self.check_sym("(") {
                let start = self.pos;
                self.skip_balanced("(", ")");
                for t in &self.toks[start..self.pos] {
                    match &t.kind {
                        TokKind::Str(s) | TokKind::Ident(s) | TokKind::Int(s) => raw.push_str(s),
                        TokKind::Sym(s) => raw.push_str(s),
                        _ => {}
                    }
                    raw.push(' ');
                }
            }
            self.eat_sym(";");
            return Ok(Stmt::Asm(raw.trim().to_owned(), line));
        }
        if self.looks_like_type_start() {
            return self.parse_local_decl(line);
        }
        // Label statement `ident: stmt`.
        if let TokKind::Ident(lbl) = &self.cur().kind {
            if matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym(":"))) {
                let lbl = lbl.clone();
                self.pos += 2;
                let inner = Box::new(self.parse_stmt()?);
                return Ok(Stmt::Label(lbl, inner, line));
            }
        }
        let expr = self.parse_expr()?;
        self.eat_sym(";");
        Ok(Stmt::Expr(expr, line))
    }

    fn parse_local_decl(&mut self, line: usize) -> Result<Stmt, (usize, String)> {
        let (mut base_ty, is_static, _) = self.parse_decl_specs()?;
        if base_ty.is_enum && self.check_sym("{") {
            let variants = self.parse_enum_body()?;
            if self.eat_sym(";") {
                return Ok(Stmt::Enum(variants, line));
            }
            let mut decls = vec![Stmt::Enum(variants, line)];
            base_ty.base = "int".to_owned();
            base_ty.is_enum = false;
            loop {
                let mut ty = base_ty.clone();
                ty.ptr_depth += self.parse_ptr_stars();
                let name = self.expect_ident()?;
                ty.array_dims = self.parse_array_dims();
                let init = if self.eat_sym("=") {
                    Some(self.parse_assign_expr()?)
                } else {
                    None
                };
                decls.push(Stmt::VarDecl {
                    is_static,
                    ty,
                    name,
                    init,
                    line,
                });
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.eat_sym(";");
            return Ok(Stmt::Declarations(decls));
        }
        if (base_ty.is_struct || base_ty.is_union) && self.check_sym("{") {
            let fields = self.parse_struct_body(&base_ty.base)?;
            if base_ty.base.is_empty() {
                base_ty.base = if base_ty.is_union {
                    format!("AnonUnion{line}")
                } else {
                    format!("AnonStruct{line}")
                };
            }
            if !base_ty.is_union {
                self.pending_items.push(Item::Struct {
                    is_union: false,
                    name: base_ty.base.clone(),
                    fields,
                    line,
                });
            }
            if self.eat_sym(";") {
                return if base_ty.is_union {
                    Ok(Stmt::VarDecl {
                        is_static,
                        ty: base_ty,
                        name: "_anon_union".to_owned(),
                        init: None,
                        line,
                    })
                } else {
                    Ok(Stmt::Empty(line))
                };
            }
        }
        let mut decls = Vec::new();
        loop {
            let mut ty = base_ty.clone();
            ty.ptr_depth += self.parse_ptr_stars();
            let name = self.expect_ident()?;
            ty.array_dims = self.parse_array_dims();
            let init = if self.eat_sym("=") {
                Some(self.parse_assign_expr()?)
            } else {
                None
            };
            decls.push(Stmt::VarDecl {
                is_static,
                ty,
                name,
                init,
                line,
            });
            if !self.eat_sym(",") {
                break;
            }
        }
        self.eat_sym(";");
        if decls.len() == 1 {
            Ok(decls.into_iter().next().unwrap_or(Stmt::Empty(line)))
        } else {
            Ok(Stmt::Declarations(decls))
        }
    }

    fn parse_switch(&mut self, line: usize) -> Result<Stmt, (usize, String)> {
        self.expect_sym("(")?;
        let expr = self.parse_expr()?;
        self.expect_sym(")")?;
        self.expect_sym("{")?;
        let mut cases: Vec<SwitchCase> = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            let mut labels = Vec::new();
            while self.check_kw("case") || self.check_kw("default") {
                if self.eat_kw("case") {
                    let e = self.parse_assign_expr()?;
                    self.expect_sym(":")?;
                    labels.push(Some(e));
                } else {
                    self.eat_kw("default");
                    self.expect_sym(":")?;
                    labels.push(None);
                }
            }
            let mut body = Vec::new();
            while !self.is_eof()
                && !self.check_sym("}")
                && !self.check_kw("case")
                && !self.check_kw("default")
            {
                body.push(self.parse_stmt()?);
            }
            let terminated = body.last().is_some_and(|s| {
                matches!(
                    s,
                    Stmt::Break(_) | Stmt::Return(_, _) | Stmt::Continue(_) | Stmt::Goto(_, _)
                )
            });
            cases.push(SwitchCase {
                labels,
                body,
                falls_through: !terminated,
            });
        }
        self.expect_sym("}")?;
        Ok(Stmt::Switch { expr, cases, line })
    }

    fn parse_expr(&mut self) -> Result<Expr, (usize, String)> {
        let mut lhs = self.parse_assign_expr()?;
        while self.eat_sym(",") {
            let line = self.line();
            let rhs = self.parse_assign_expr()?;
            lhs = Expr::Binary(",", Box::new(lhs), Box::new(rhs), line);
        }
        Ok(lhs)
    }

    fn parse_assign_expr(&mut self) -> Result<Expr, (usize, String)> {
        let lhs = self.parse_ternary()?;
        if let TokKind::Sym(op) = self.cur().kind {
            if matches!(
                op,
                "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>="
            ) {
                let line = self.line();
                self.pos += 1;
                let rhs = self.parse_assign_expr()?;
                return Ok(Expr::Binary(op, Box::new(lhs), Box::new(rhs), line));
            }
        }
        Ok(lhs)
    }

    fn parse_ternary(&mut self) -> Result<Expr, (usize, String)> {
        let cond = self.parse_binop(0)?;
        if self.eat_sym("?") {
            let line = self.line();
            let t = self.parse_expr()?;
            self.expect_sym(":")?;
            let f = self.parse_ternary()?;
            return Ok(Expr::Ternary(Box::new(cond), Box::new(t), Box::new(f), line));
        }
        Ok(cond)
    }

    fn parse_binop(&mut self, min_prec: u8) -> Result<Expr, (usize, String)> {
        let mut lhs = self.parse_unary()?;
        while let Some((op, prec)) = self.peek_binop() {
            if prec < min_prec {
                break;
            }
            let line = self.line();
            self.pos += 1;
            let rhs = self.parse_binop(prec + 1)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs), line);
        }
        Ok(lhs)
    }

    fn peek_binop(&self) -> Option<(&'static str, u8)> {
        let TokKind::Sym(s) = self.cur().kind else {
            return None;
        };
        let prec = match s {
            "||" => 1,
            "&&" => 2,
            "|" => 3,
            "^" => 4,
            "&" => 5,
            "==" | "!=" => 6,
            "<" | "<=" | ">" | ">=" => 7,
            "<<" | ">>" => 8,
            "+" | "-" => 9,
            "*" | "/" | "%" => 10,
            _ => return None,
        };
        Some((s, prec))
    }

    fn parse_unary(&mut self) -> Result<Expr, (usize, String)> {
        let line = self.line();
        if self.eat_kw("sizeof") {
            let start = self.pos;
            if self.check_sym("(") {
                self.skip_balanced("(", ")");
            } else {
                let _ = self.parse_unary()?;
            }
            return Ok(Expr::Sizeof(format_sizeof_tokens(&self.toks[start..self.pos]), line));
        }
        // C cast `(type)expr`.
        if self.check_sym("(") && self.looks_like_cast() {
            self.pos += 1;
            let (mut ty, _, _) = self.parse_decl_specs()?;
            ty.ptr_depth += self.parse_ptr_stars();
            self.expect_sym(")")?;
            let inner = self.parse_unary()?;
            return Ok(Expr::Cast(ty, Box::new(inner), line));
        }
        for (sym, op) in [
            ("++", "++pre"),
            ("--", "--pre"),
            ("-", "-"),
            ("+", "+"),
            ("!", "!"),
            ("~", "~"),
            ("*", "*"),
            ("&", "&"),
        ] {
            if self.eat_sym(sym) {
                let inner = self.parse_unary()?;
                return Ok(Expr::Unary(op, Box::new(inner), line));
            }
        }
        self.parse_postfix()
    }

    fn looks_like_cast(&self) -> bool {
        let Some(next) = self.peek(1) else {
            return false;
        };
        let TokKind::Ident(w) = &next.kind else {
            return false;
        };
        let is_ty = matches!(
            w.as_str(),
            "const" | "volatile" | "restrict" | "unsigned" | "signed" | "void" | "char" | "short"
                | "int" | "long" | "float" | "double" | "_Bool" | "struct" | "enum" | "union"
        ) || self.typedef_names.contains(w);
        // Scan to matching `)` and ensure the token after is not a binary terminator (`;`, `,`, `)`).
        let mut depth = 0usize;
        let mut saw_ptr_cast = false;
        let mut ptr_phase = false;
        let mut i = self.pos;
        while i < self.toks.len() {
            match &self.toks[i].kind {
                TokKind::Sym("(") => depth += 1,
                TokKind::Sym(")") => {
                    depth -= 1;
                    if depth == 0 {
                        if !is_ty && !saw_ptr_cast {
                            return false;
                        }
                        let after = self.toks.get(i + 1).map(|t| &t.kind);
                        return matches!(
                            after,
                            Some(
                                TokKind::Ident(_)
                                    | TokKind::Int(_)
                                    | TokKind::Float(_)
                                    | TokKind::Char(_)
                                    | TokKind::Str(_)
                                    | TokKind::Sym("(" | "{" | "-" | "+" | "!" | "~" | "*" | "&")
                            )
                        );
                    }
                }
                TokKind::Sym("*") if depth == 1 && i > self.pos + 1 => {
                    if i == self.pos + 2 {
                        saw_ptr_cast = true;
                        ptr_phase = true;
                    } else if !ptr_phase {
                        saw_ptr_cast = false;
                    }
                }
                TokKind::Ident(q)
                    if depth == 1
                        && ptr_phase
                        && matches!(q.as_str(), "const" | "volatile" | "restrict") => {}
                TokKind::Eof => return false,
                _ if depth == 1 && ptr_phase => {
                    saw_ptr_cast = false;
                    ptr_phase = false;
                }
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn parse_postfix(&mut self) -> Result<Expr, (usize, String)> {
        let mut expr = self.parse_primary()?;
        loop {
            let line = self.line();
            if self.eat_sym("(") {
                let is_va_arg = matches!(expr, Expr::Ident(ref n, _) if n == "va_arg");
                let mut args = Vec::new();
                while !self.is_eof() && !self.check_sym(")") {
                    if is_va_arg && args.len() == 1 {
                        let start = self.pos;
                        let mut depth = 0usize;
                        while !self.is_eof() && !(depth == 0 && self.check_sym(")")) {
                            if self.check_sym("(") { depth += 1; }
                            else if self.check_sym(")") { depth -= 1; }
                            self.pos += 1;
                        }
                        args.push(Expr::Sizeof(format_sizeof_tokens(&self.toks[start..self.pos]), line));
                        break;
                    }
                    args.push(self.parse_assign_expr()?);
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym(")")?;
                expr = Expr::Call(Box::new(expr), args, line);
                continue;
            }
            if self.eat_sym("[") {
                let idx = self.parse_expr()?;
                self.expect_sym("]")?;
                expr = Expr::Index(Box::new(expr), Box::new(idx), line);
                continue;
            }
            if self.eat_sym(".") {
                let field = self.expect_ident()?;
                expr = Expr::Member {
                    base: Box::new(expr),
                    field,
                    is_arrow: false,
                    line,
                };
                continue;
            }
            if self.eat_sym("->") {
                let field = self.expect_ident()?;
                expr = Expr::Member {
                    base: Box::new(expr),
                    field,
                    is_arrow: true,
                    line,
                };
                continue;
            }
            if self.eat_sym("++") {
                expr = Expr::Postfix("++post", Box::new(expr), line);
                continue;
            }
            if self.eat_sym("--") {
                expr = Expr::Postfix("--post", Box::new(expr), line);
                continue;
            }
            break;
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, (usize, String)> {
        let line = self.line();
        if self.eat_sym("(") {
            let e = self.parse_expr()?;
            self.expect_sym(")")?;
            return Ok(e);
        }
        if self.eat_sym("{") {
            let mut elems = Vec::new();
            while !self.is_eof() && !self.check_sym("}") {
                if self.eat_sym(".") {
                    let line = self.line();
                    let name = self.expect_ident()?;
                    self.expect_sym("=")?;
                    elems.push(Expr::Designated(name, Box::new(self.parse_assign_expr()?), line));
                } else if self.eat_sym("[") {
                    let line = self.line();
                    let idx = self.parse_expr()?;
                    self.expect_sym("]")?;
                    self.expect_sym("=")?;
                    elems.push(Expr::ArrayDesignated(
                        Box::new(idx),
                        Box::new(self.parse_assign_expr()?),
                        line,
                    ));
                } else {
                    elems.push(self.parse_assign_expr()?);
                }
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym("}")?;
            return Ok(Expr::InitList(elems, line));
        }
        match self.cur().kind.clone() {
            TokKind::Int(s) => {
                self.pos += 1;
                Ok(Expr::Int(s, line))
            }
            TokKind::Float(s) => {
                self.pos += 1;
                Ok(Expr::Float(s, line))
            }
            TokKind::Str(mut s) => {
                self.pos += 1;
                // Concatenate adjacent C string literals.
                while let TokKind::Str(more) = &self.cur().kind {
                    s.push_str(more);
                    self.pos += 1;
                }
                Ok(Expr::Str(s, line))
            }
            TokKind::Char(s) => {
                self.pos += 1;
                Ok(Expr::Char(s, line))
            }
            TokKind::Ident(s) => {
                self.pos += 1;
                Ok(Expr::Ident(s, line))
            }
            other => Err((line, format!("expected C expression, got {other:?}"))),
        }
    }
}

/// Parse a complete brace macro as an initializer, never a source file.
pub(super) fn initializer(body: &str) -> Option<Vec<Expr>> {
    let lexed = super::lex::tokenize(body).ok()?;
    let mut parser = Parser { toks: &lexed.tokens, pos: 0, typedef_names: BTreeSet::new(), pending_items: Vec::new() };
    let Expr::InitList(values, _) = parser.parse_assign_expr().ok()? else { return None };
    parser.is_eof().then_some(values)
}

/// Parse a `sizeof(...)` operand as a C expression for LP64 layout evaluation.
pub(super) fn parse_sizeof_expr(raw: &str) -> Option<Expr> {
    let lexed = super::lex::tokenize(raw).ok()?;
    let mut parser = Parser { toks: &lexed.tokens, pos: 0, typedef_names: BTreeSet::new(), pending_items: Vec::new() };
    let expr = parser.parse_unary().ok()?;
    parser.is_eof().then_some(expr)
}

fn format_sizeof_tokens(toks: &[Token]) -> String {
    let mut raw = String::new();
    let mut prev_word = false;
    for t in toks {
        match &t.kind {
            TokKind::Ident(s) | TokKind::Int(s) | TokKind::Float(s) => {
                if prev_word {
                    raw.push(' ');
                }
                raw.push_str(s);
                prev_word = true;
            }
            TokKind::Str(s) => {
                raw.push('"');
                for ch in s.chars() {
                    match ch {
                        '"' => raw.push_str("\\\""),
                        '\\' => raw.push_str("\\\\"),
                        '\n' => raw.push_str("\\n"),
                        '\r' => raw.push_str("\\r"),
                        '\t' => raw.push_str("\\t"),
                        '\0' => raw.push_str("\\0"),
                        c => raw.push(c),
                    }
                }
                raw.push('"');
                prev_word = false;
            }
            TokKind::Char(s) => {
                raw.push('\'');
                raw.push_str(s);
                raw.push('\'');
                prev_word = false;
            }
            TokKind::Sym(s) => {
                if *s == "*" && prev_word {
                    raw.push(' ');
                }
                raw.push_str(s);
                prev_word = false;
            }
            TokKind::Eof => {}
        }
    }
    raw
}
