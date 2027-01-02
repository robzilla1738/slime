//! Recursive-descent + Pratt parser for Go source files.

use crate::go::ast::{
    Decl, Expr, Field, FuncDecl, GoFile, GoType, InterfaceMethod, Stmt, SwitchCase, TypeDecl,
    VarSpec,
};
use crate::go::lex::{TokKind, Token};

type ParseErr = (usize, String);
type CompElem = (Option<Expr>, Expr);

struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
    records: Vec<Decl>,
}

/// Parses a Go token stream (with automatic semicolons already inserted) into a `GoFile`.
pub fn parse(toks: &[Token]) -> Result<GoFile, (usize, String)> {
    let mut p = Parser { toks, pos: 0, records: Vec::new() };
    let mut file = GoFile::default();
    p.skip_semis();
    if p.eat_kw("package") {
        file.package = p.expect_ident()?;
        p.skip_semis();
    }
    while !p.is_eof() {
        p.skip_semis();
        if p.is_eof() {
            break;
        }
        if p.eat_kw("import") {
            p.parse_imports(&mut file.imports)?;
        } else if p.eat_kw("type") {
            p.parse_type_decl(&mut file.decls)?;
        } else if p.eat_kw("const") {
            p.parse_const_decl(&mut file.decls)?;
        } else if p.eat_kw("var") {
            for spec in p.parse_var_decl()? {
                for (i, name) in spec.names.into_iter().enumerate() {
                    file.decls.push(Decl::Var {
                        name, ty: spec.ty.clone(), init: spec.values.get(i).cloned(), line: spec.line,
                    });
                }
            }
        } else if p.eat_kw("func") {
            file.decls.push(Decl::Func(p.parse_func()?));
        } else {
            return Err((
                p.line(),
                format!("unexpected top-level Go token {:?}", p.cur().kind),
            ));
        }
    }
    p.records.append(&mut file.decls);
    file.decls = p.records;
    Ok(file)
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

    fn skip_semis(&mut self) {
        while self.eat_sym(";") {}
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

    fn parse_imports(
        &mut self,
        out: &mut Vec<(Option<String>, String, usize)>,
    ) -> Result<(), (usize, String)> {
        if self.eat_sym("(") {
            while !self.is_eof() && !self.check_sym(")") {
                self.skip_semis();
                if self.check_sym(")") {
                    break;
                }
                self.parse_one_import(out)?;
                self.skip_semis();
            }
            self.expect_sym(")")?;
        } else {
            self.parse_one_import(out)?;
        }
        Ok(())
    }

    fn parse_one_import(
        &mut self,
        out: &mut Vec<(Option<String>, String, usize)>,
    ) -> Result<(), (usize, String)> {
        let line = self.line();
        let alias = if self.eat_sym(".") {
            Some(".".to_owned())
        } else if let TokKind::Ident(s) = &self.cur().kind {
            let s = s.clone();
            self.pos += 1;
            Some(s)
        } else {
            None
        };
        let path = match &self.cur().kind {
            TokKind::Str(s) => {
                let s = s.clone();
                self.pos += 1;
                s
            }
            other => return Err((line, format!("expected import string, got {other:?}"))),
        };
        out.push((alias, path, line));
        Ok(())
    }

    fn parse_type_decl(&mut self, out: &mut Vec<Decl>) -> Result<(), (usize, String)> {
        if self.eat_sym("(") {
            while !self.is_eof() && !self.check_sym(")") {
                self.skip_semis();
                if self.check_sym(")") {
                    break;
                }
                let line = self.line();
                let name = self.expect_ident()?;
                let type_params = self.parse_type_params();
                self.eat_sym("=");
                let ty = self.parse_type()?;
                out.push(Decl::Type(TypeDecl { name, type_params, ty, line }));
                self.skip_semis();
            }
            self.expect_sym(")")?;
        } else {
            let line = self.line();
            let name = self.expect_ident()?;
            let type_params = self.parse_type_params();
            self.eat_sym("=");
            let ty = self.parse_type()?;
            out.push(Decl::Type(TypeDecl { name, type_params, ty, line }));
        }
        Ok(())
    }

    fn parse_type_params(&mut self) -> Vec<String> {
        let mut names = Vec::new();
        if !self.check_sym("[") || !self.looks_like_type_params() {
            return names;
        }
        self.pos += 1;
        let mut depth = 1usize;
        let mut expecting_name = true;
        while !self.is_eof() && depth > 0 {
            if self.eat_sym("[") {
                depth += 1;
            } else if self.eat_sym("]") {
                depth -= 1;
            } else if depth == 1 && self.eat_sym(",") {
                if !expecting_name {
                    expecting_name = true;
                }
            } else if depth == 1 && expecting_name {
                if let TokKind::Ident(n) = &self.cur().kind {
                    names.push(n.clone());
                    self.pos += 1;
                    // Handle grouped params like `[K, V any]`: comma keeps expecting_name.
                    if !self.check_sym(",") {
                        expecting_name = false;
                    }
                } else {
                    self.pos += 1;
                }
            } else {
                self.pos += 1;
            }
        }
        names
    }

    fn looks_like_type_params(&self) -> bool {
        // `[T any]` / `[K comparable, V any]` — contains an ident followed by constraint ident/sym before `]`.
        matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_)))
            && matches!(
                self.peek(2).map(|t| &t.kind),
                Some(TokKind::Ident(_) | TokKind::Sym("," | "~"))
            )
    }

    fn parse_const_decl(&mut self, out: &mut Vec<Decl>) -> Result<(), (usize, String)> {
        let mut prev_expr: Option<Expr> = None;
        let mut prev_ty: Option<GoType> = None;
        if self.eat_sym("(") {
            let mut iota = 0i64;
            while !self.is_eof() && !self.check_sym(")") {
                self.skip_semis();
                if self.check_sym(")") {
                    break;
                }
                let line = self.line();
                let mut names = vec![self.expect_ident()?];
                while self.eat_sym(",") {
                    names.push(self.expect_ident()?);
                }
                let ty = if !self.check_sym("=") && !self.check_sym(";") && !self.check_sym(")") {
                    let t = self.parse_type()?;
                    prev_ty = Some(t.clone());
                    Some(t)
                } else {
                    prev_ty.clone()
                };
                let exprs = if self.eat_sym("=") {
                    let list = self.parse_expr_list(true)?;
                    prev_expr = list.first().cloned();
                    list
                } else if let Some(pe) = &prev_expr {
                    vec![pe.clone()]
                } else {
                    vec![Expr::Int(iota.to_string(), line)]
                };
                for (idx, name) in names.into_iter().enumerate() {
                    let value = exprs
                        .get(idx)
                        .or_else(|| exprs.first())
                        .cloned()
                        .unwrap_or_else(|| Expr::Int(iota.to_string(), line));
                    out.push(Decl::Const {
                        name,
                        ty: ty.clone(),
                        value,
                        iota,
                        line,
                    });
                }
                iota += 1;
                self.skip_semis();
            }
            self.expect_sym(")")?;
        } else {
            let line = self.line();
            let mut names = vec![self.expect_ident()?];
            while self.eat_sym(",") {
                names.push(self.expect_ident()?);
            }
            let ty = if !self.check_sym("=") {
                Some(self.parse_type()?)
            } else {
                None
            };
            self.expect_sym("=")?;
            let exprs = self.parse_expr_list(true)?;
            for (idx, name) in names.into_iter().enumerate() {
                let value = exprs
                    .get(idx)
                    .or_else(|| exprs.first())
                    .cloned()
                    .unwrap_or_else(|| Expr::Int("0".to_owned(), line));
                out.push(Decl::Const {
                    name,
                    ty: ty.clone(),
                    value,
                    iota: 0,
                    line,
                });
            }
        }
        Ok(())
    }

    fn parse_var_decl(&mut self) -> Result<Vec<VarSpec>, ParseErr> {
        let mut out = Vec::new();
        if self.eat_sym("(") {
            while !self.is_eof() && !self.check_sym(")") {
                self.skip_semis();
                if self.check_sym(")") {
                    break;
                }
                out.push(self.parse_one_var()?);
                self.skip_semis();
            }
            self.expect_sym(")")?;
        } else {
            out.push(self.parse_one_var()?);
        }
        Ok(out)
    }

    fn parse_one_var(&mut self) -> Result<VarSpec, ParseErr> {
        let line = self.line();
        let mut names = vec![self.expect_ident()?];
        while self.eat_sym(",") {
            names.push(self.expect_ident()?);
        }
        let ty = if !self.check_sym("=") && !self.check_sym(";") && !self.check_sym(")") {
            Some(self.parse_type()?)
        } else {
            None
        };
        let inits = if self.eat_sym("=") {
            self.parse_expr_list(true)?
        } else {
            Vec::new()
        };
        if ty.is_none() && inits.is_empty() {
            return Err((line, "expected variable type or initializer".to_owned()));
        }
        if inits.len() > 1 && inits.len() != names.len() {
            return Err((line, "variable initializer count mismatch".to_owned()));
        }
        Ok(VarSpec { names, ty, values: inits, line })
    }

    fn parse_func(&mut self) -> Result<FuncDecl, (usize, String)> {
        let line = self.line();
        let receiver = if self.check_sym("(") {
            let fields = self.parse_field_list()?;
            fields.into_iter().next()
        } else {
            None
        };
        let name = self.expect_ident()?;
        let type_params = self.parse_type_params();
        let params = self.parse_field_list()?;
        let results = if self.check_sym("(") {
            self.parse_field_list()?
        } else if !self.check_sym("{") && !self.check_sym(";") && !self.is_eof() {
            vec![Field {
                name: String::new(),
                ty: self.parse_type()?,
            }]
        } else {
            Vec::new()
        };
        let body = if self.check_sym("{") {
            Some(self.parse_block()?)
        } else {
            None
        };
        Ok(FuncDecl {
            receiver,
            name,
            type_params,
            params,
            results,
            body,
            line,
        })
    }

    fn parse_field_list(&mut self) -> Result<Vec<Field>, (usize, String)> {
        self.expect_sym("(")?;
        let mut fields = Vec::new();
        while !self.is_eof() && !self.check_sym(")") {
            let mut names = Vec::new();
            // Disambiguate `(a, b int)` vs `(int, string)`.
            if matches!(self.cur().kind, TokKind::Ident(_)) {
                let first_is_name = matches!(
                    self.peek(1).map(|t| &t.kind),
                    Some(TokKind::Sym("," | "*" | "[" | "...") | TokKind::Ident(_))
                );
                if first_is_name {
                    names.push(self.expect_ident()?);
                    while self.eat_sym(",") {
                        if !matches!(self.cur().kind, TokKind::Ident(_)) {
                            break;
                        }
                        if matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("." | "("))) {
                            break;
                        }
                        names.push(self.expect_ident()?);
                    }
                    if self.check_sym(")") || self.check_sym(",") {
                        // Actually those were unnamed types!
                        for n in names {
                            fields.push(Field {
                                name: String::new(),
                                ty: GoType::Named(n),
                            });
                        }
                        self.eat_sym(",");
                        continue;
                    }
                    let ty = self.parse_type()?;
                    for n in names {
                        fields.push(Field {
                            name: n,
                            ty: ty.clone(),
                        });
                    }
                    if !self.eat_sym(",") {
                        break;
                    }
                    continue;
                }
            }
            let ty = self.parse_type()?;
            fields.push(Field {
                name: String::new(),
                ty,
            });
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(")")?;
        Ok(fields)
    }

    fn parse_type(&mut self) -> Result<GoType, (usize, String)> {
        if self.eat_sym("...") {
            return Ok(GoType::Variadic(Box::new(self.parse_type()?)));
        }
        if self.eat_sym("*") {
            return Ok(GoType::Ptr(Box::new(self.parse_type()?)));
        }
        if self.eat_sym("<-") {
            self.eat_kw("chan");
            return Ok(GoType::Chan(Box::new(self.parse_type()?)));
        }
        if self.eat_kw("chan") {
            self.eat_sym("<-");
            return Ok(GoType::Chan(Box::new(self.parse_type()?)));
        }
        if self.eat_sym("[") {
            if self.eat_sym("]") {
                return Ok(GoType::Slice(Box::new(self.parse_type()?)));
            }
            let mut len_text = String::new();
            while !self.is_eof() && !self.check_sym("]") {
                match &self.cur().kind {
                    TokKind::Int(s) | TokKind::Ident(s) => len_text.push_str(s),
                    TokKind::Sym(s) => len_text.push_str(s),
                    _ => {}
                }
                self.pos += 1;
            }
            self.expect_sym("]")?;
            return Ok(GoType::Array(len_text, Box::new(self.parse_type()?)));
        }
        if self.eat_kw("map") {
            self.expect_sym("[")?;
            let k = self.parse_type()?;
            self.expect_sym("]")?;
            let v = self.parse_type()?;
            return Ok(GoType::Map(Box::new(k), Box::new(v)));
        }
        if self.eat_kw("struct") {
            self.expect_sym("{")?;
            let mut fields = Vec::new();
            while !self.is_eof() && !self.check_sym("}") {
                self.skip_semis();
                if self.check_sym("}") {
                    break;
                }
                let (mut names, embedded_ty) = if self.eat_sym("*") {
                    let embedded = self.parse_type()?;
                    let ename = match &embedded {
                        GoType::Named(n) => n.rsplit('.').next().unwrap_or(n).to_owned(),
                        _ => String::new(),
                    };
                    (vec![ename], Some(GoType::Ptr(Box::new(embedded))))
                } else {
                    let mut names = vec![self.expect_ident()?];
                    while self.eat_sym(",") {
                        names.push(self.expect_ident()?);
                    }
                    (names, None)
                };
                if let Some(ety) = embedded_ty {
                    let n = names.pop().unwrap_or_default();
                    fields.push((n, ety));
                    if matches!(self.cur().kind, TokKind::Str(_)) {
                        self.pos += 1;
                    }
                    self.skip_semis();
                    continue;
                }
                let fty = if self.check_sym(".") && names.len() == 1 {
                    let mut full = names.pop().unwrap_or_default();
                    while self.eat_sym(".") {
                        full.push('.');
                        full.push_str(&self.expect_ident()?);
                    }
                    if self.check_sym("[") && self.looks_like_type_inst() {
                        self.skip_balanced_brackets();
                    }
                    let leaf = full.rsplit('.').next().unwrap_or(&full).to_owned();
                    fields.push((leaf, GoType::Named(full)));
                    if matches!(self.cur().kind, TokKind::Str(_)) {
                        self.pos += 1;
                    }
                    self.skip_semis();
                    continue;
                } else if self.check_sym("[")
                    && names.len() == 1
                    && self.looks_like_embedded_generic()
                {
                    let full = names.pop().unwrap_or_default();
                    self.skip_balanced_brackets();
                    fields.push((full.clone(), GoType::Named(full)));
                    if matches!(self.cur().kind, TokKind::Str(_)) {
                        self.pos += 1;
                    }
                    self.skip_semis();
                    continue;
                } else if self.check_sym(";") || self.check_sym("}") || matches!(self.cur().kind, TokKind::Str(_)) {
                    // Embedded field.
                    let n = names.pop().unwrap_or_default();
                    fields.push((n.clone(), GoType::Named(n)));
                    if matches!(self.cur().kind, TokKind::Str(_)) {
                        self.pos += 1;
                    }
                    self.skip_semis();
                    continue;
                } else {
                    self.parse_type()?
                };
                if matches!(self.cur().kind, TokKind::Str(_)) {
                    self.pos += 1;
                }
                for n in names {
                    fields.push((n, fty.clone()));
                }
                self.skip_semis();
            }
            self.expect_sym("}")?;
            return Ok(GoType::Struct(fields));
        }
        if self.eat_kw("interface") {
            self.expect_sym("{")?;
            let mut methods = Vec::new();
            while !self.is_eof() && !self.check_sym("}") {
                self.skip_semis();
                if self.check_sym("}") {
                    break;
                }
                if let TokKind::Ident(m) = &self.cur().kind {
                    if matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("("))) {
                        let mname = m.clone();
                        let saved = self.pos;
                        self.pos += 1;
                        let sig = (|| -> Result<InterfaceMethod, ParseErr> {
                            let params = self.parse_field_list()?.into_iter().map(|f| f.ty).collect();
                            let results = if self.check_sym("(") {
                                self.parse_field_list()?.into_iter().map(|f| f.ty).collect()
                            } else if !self.check_sym(";") && !self.check_sym("}") && !self.is_eof() {
                                vec![self.parse_type()?]
                            } else {
                                Vec::new()
                            };
                            Ok(InterfaceMethod {
                                name: mname.clone(),
                                params,
                                results,
                            })
                        })();
                        match sig {
                            Ok(info) => {
                                methods.push((mname, Some(info)));
                                self.skip_semis();
                                continue;
                            }
                            Err(_) => {
                                self.pos = saved;
                                methods.push((mname, None));
                            }
                        }
                    }
                }
                // Skip embedded interface or unparsed constraint line.
                let mut depth = 0usize;
                while !self.is_eof() {
                    if depth == 0 && (self.check_sym(";") || self.check_sym("}")) {
                        break;
                    }
                    if self.eat_sym("{") || self.eat_sym("(") || self.eat_sym("[") {
                        depth += 1;
                    } else if self.eat_sym("}") || self.eat_sym(")") || self.eat_sym("]") {
                        depth = depth.saturating_sub(1);
                    } else {
                        self.pos += 1;
                    }
                }
                self.skip_semis();
            }
            self.expect_sym("}")?;
            return Ok(GoType::Interface(methods));
        }
        if self.eat_kw("func") {
            let params = self
                .parse_field_list()?
                .into_iter()
                .map(|f| f.ty)
                .collect();
            let results = if self.check_sym("(") {
                self.parse_field_list()?
                    .into_iter()
                    .map(|f| f.ty)
                    .collect()
            } else if !self.check_sym(",")
                && !self.check_sym(")")
                && !self.check_sym("{")
                && !self.check_sym(";")
                && !self.is_eof()
            {
                vec![self.parse_type()?]
            } else {
                Vec::new()
            };
            return Ok(GoType::Func(params, results));
        }
        let mut name = self.expect_ident()?;
        while self.eat_sym(".") {
            name.push('.');
            name.push_str(&self.expect_ident()?);
        }
        if self.check_sym("[") && self.looks_like_type_inst() {
            self.skip_balanced_brackets();
        }
        Ok(GoType::Named(name))
    }

    fn skip_balanced_brackets(&mut self) {
        let mut depth = 0usize;
        while !self.is_eof() {
            if self.eat_sym("[") {
                depth += 1;
            } else if self.eat_sym("]") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            } else {
                self.pos += 1;
            }
        }
    }

    fn looks_like_embedded_generic(&self) -> bool {
        let mut depth = 0usize;
        let mut i = self.pos;
        while i < self.toks.len() {
            match &self.toks[i].kind {
                TokKind::Sym("[") => depth += 1,
                TokKind::Sym("]") => {
                    depth -= 1;
                    if depth == 0 {
                        return i > self.pos + 1
                            && matches!(
                                self.toks.get(i + 1).map(|t| &t.kind),
                                Some(TokKind::Sym(";" | "}") | TokKind::Str(_))
                            );
                    }
                }
                TokKind::Sym(";" | "{" | "}" | "=") | TokKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn looks_like_type_inst(&self) -> bool {
        let mut depth = 0usize;
        let mut braces = 0usize;
        let mut i = self.pos;
        while i < self.toks.len() {
            match &self.toks[i].kind {
                TokKind::Sym("[") => depth += 1,
                TokKind::Sym("]") => {
                    depth -= 1;
                    if depth == 0 {
                        return i > self.pos + 1;
                    }
                }
                TokKind::Sym("{") => braces += 1,
                TokKind::Sym("}") => {
                    if braces == 0 {
                        return false;
                    }
                    braces -= 1;
                }
                TokKind::Sym(";" | "=") | TokKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, (usize, String)> {
        self.expect_sym("{")?;
        let mut stmts = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            self.skip_semis();
            if self.check_sym("}") {
                break;
            }
            stmts.push(self.parse_stmt()?);
            self.skip_semis();
        }
        self.expect_sym("}")?;
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, (usize, String)> {
        let line = self.line();
        if self.check_sym("{") {
            return Ok(Stmt::Block(self.parse_block()?, line));
        }
        if self.eat_kw("var") {
            return self.parse_var_decl().map(Stmt::Var);
        }
        if self.eat_kw("const") {
            let mut decls = Vec::new();
            self.parse_const_decl(&mut decls)?;
            let specs = decls
                .into_iter()
                .filter_map(|d| match d {
                    Decl::Const { name, ty, value, line, .. } => {
                        Some(VarSpec { names: vec![name], ty, values: vec![value], line })
                    }
                    _ => None,
                })
                .collect();
            return Ok(Stmt::Var(specs));
        }
        if self.eat_kw("type") {
            let mut decls = Vec::new();
            self.parse_type_decl(&mut decls)?;
            let tds = decls
                .into_iter()
                .filter_map(|d| match d {
                    Decl::Type(td) => Some(td),
                    _ => None,
                })
                .collect();
            return Ok(Stmt::Type(tds));
        }
        if self.eat_kw("if") {
            return self.parse_if(line);
        }
        if self.eat_kw("for") {
            return self.parse_for(line);
        }
        if self.eat_kw("switch") {
            return self.parse_switch(line);
        }
        if self.eat_kw("select") {
            if self.check_sym("{") {
                self.skip_balanced_braces();
            }
            return Ok(Stmt::Select(line));
        }
        if self.eat_kw("return") {
            let exprs = if self.check_sym(";") || self.check_sym("}") {
                Vec::new()
            } else {
                self.parse_expr_list(true)?
            };
            return Ok(Stmt::Return(exprs, line));
        }
        if self.eat_kw("defer") {
            return Ok(Stmt::Defer(self.parse_expr(true)?, line));
        }
        if self.eat_kw("go") {
            return Ok(Stmt::Go(self.parse_expr(true)?, line));
        }
        if self.eat_kw("break") {
            if matches!(self.cur().kind, TokKind::Ident(_)) {
                self.pos += 1;
            }
            return Ok(Stmt::Break(line));
        }
        if self.eat_kw("continue") {
            if matches!(self.cur().kind, TokKind::Ident(_)) {
                self.pos += 1;
            }
            return Ok(Stmt::Continue(line));
        }
        if self.eat_kw("fallthrough") {
            return Ok(Stmt::Fallthrough(line));
        }
        if self.eat_kw("goto") {
            return Ok(Stmt::Goto(self.expect_ident()?, line));
        }
        // Label statement `lbl: stmt`.
        if let TokKind::Ident(_) = &self.cur().kind {
            if matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym(":"))) {
                self.pos += 2;
                self.skip_semis();
                return self.parse_stmt();
            }
        }
        self.parse_simple_stmt(true)
    }

    fn skip_balanced_braces(&mut self) {
        if !self.eat_sym("{") {
            return;
        }
        let mut depth = 1usize;
        while !self.is_eof() && depth > 0 {
            if self.eat_sym("{") {
                depth += 1;
            } else if self.eat_sym("}") {
                depth -= 1;
            } else {
                self.pos += 1;
            }
        }
    }

    fn parse_simple_stmt(&mut self, allow_lit: bool) -> Result<Stmt, (usize, String)> {
        let line = self.line();
        let lhs = self.parse_expr_list(allow_lit)?;
        if self.eat_sym(":=") {
            let names: Vec<String> = lhs
                .into_iter()
                .map(|e| match e {
                    Expr::Ident(s, _) => s,
                    _ => "_".to_owned(),
                })
                .collect();
            let rhs = self.parse_expr_list(allow_lit)?;
            return Ok(Stmt::ShortVar(names, rhs, line));
        }
        if self.eat_sym("++") {
            return Ok(Stmt::IncDec(
                lhs.into_iter().next().unwrap_or(Expr::Ident("_".to_owned(), line)),
                true,
                line,
            ));
        }
        if self.eat_sym("--") {
            return Ok(Stmt::IncDec(
                lhs.into_iter().next().unwrap_or(Expr::Ident("_".to_owned(), line)),
                false,
                line,
            ));
        }
        if let TokKind::Sym(op) = self.cur().kind {
            if matches!(
                op,
                "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=" | "&^="
            ) {
                self.pos += 1;
                let rhs = self.parse_expr_list(allow_lit)?;
                return Ok(Stmt::Assign { lhs, op, rhs, line });
            }
        }
        Ok(Stmt::Expr(
            lhs.into_iter().next().unwrap_or(Expr::Ident("_".to_owned(), line)),
            line,
        ))
    }

    fn parse_if(&mut self, line: usize) -> Result<Stmt, (usize, String)> {
        let first = self.parse_simple_stmt(false)?;
        let (init, cond) = if self.eat_sym(";") {
            (Some(Box::new(first)), self.parse_expr(false)?)
        } else {
            let c = match first {
                Stmt::Expr(e, _) => e,
                other => return Err((line, format!("expected condition in `if`, got {other:?}"))),
            };
            (None, c)
        };
        let then_body = self.parse_block()?;
        let else_body = if self.eat_kw("else") {
            if self.eat_kw("type") {
            let mut decls = Vec::new();
            self.parse_type_decl(&mut decls)?;
            let tds = decls
                .into_iter()
                .filter_map(|d| match d {
                    Decl::Type(td) => Some(td),
                    _ => None,
                })
                .collect();
            return Ok(Stmt::Type(tds));
        }
        if self.eat_kw("if") {
                vec![self.parse_if(self.line())?]
            } else {
                self.parse_block()?
            }
        } else {
            Vec::new()
        };
        Ok(Stmt::If {
            init,
            cond,
            then_body,
            else_body,
            line,
        })
    }

    fn parse_for(&mut self, line: usize) -> Result<Stmt, (usize, String)> {
        if self.check_sym("{") {
            return Ok(Stmt::For {
                init: None,
                cond: None,
                post: None,
                body: self.parse_block()?,
                line,
            });
        }
        // `for range expr { ... }`.
        if self.eat_kw("range") {
            let expr = self.parse_expr(false)?;
            let body = self.parse_block()?;
            return Ok(Stmt::ForRange {
                key: None,
                val: None,
                expr,
                body,
                line,
            });
        }
        // Look ahead for `for k [, v] := range expr` or `for k [, v] = range expr`.
        let saved = self.pos;
        if let Ok(Some(stmt)) = self.parse_for_range_header(line) {
            return Ok(stmt);
        }
        self.pos = saved;

        let init = if self.check_sym(";") {
            None
        } else {
            Some(Box::new(self.parse_simple_stmt(false)?))
        };
        if self.check_sym("{") {
            let cond = match init {
                Some(b) => match *b {
                    Stmt::Expr(e, _) => Some(e),
                    _ => None,
                },
                None => None,
            };
            let body = self.parse_block()?;
            return Ok(Stmt::For {
                init: None,
                cond,
                post: None,
                body,
                line,
            });
        }
        self.expect_sym(";")?;
        let cond = if self.check_sym(";") {
            None
        } else {
            Some(self.parse_expr(false)?)
        };
        self.expect_sym(";")?;
        let post = if self.check_sym("{") {
            None
        } else {
            Some(Box::new(self.parse_simple_stmt(false)?))
        };
        let body = self.parse_block()?;
        Ok(Stmt::For {
            init,
            cond,
            post,
            body,
            line,
        })
    }

    fn parse_for_range_header(&mut self, line: usize) -> Result<Option<Stmt>, (usize, String)> {
        let mut names = vec![self.expect_ident()?];
        if self.eat_sym(",") {
            names.push(self.expect_ident()?);
        }
        if !self.eat_sym(":=") && !self.eat_sym("=") {
            return Ok(None);
        }
        if !self.eat_kw("range") {
            return Ok(None);
        }
        let expr = self.parse_expr(false)?;
        let body = self.parse_block()?;
        Ok(Some(Stmt::ForRange {
            key: names.first().cloned(),
            val: names.get(1).cloned(),
            expr,
            body,
            line,
        }))
    }

    fn parse_switch(&mut self, line: usize) -> Result<Stmt, (usize, String)> {
        let mut init = None;
        let mut tag = None;
        let mut type_bind = None;
        let mut is_type_switch = false;
        if !self.check_sym("{") {
            let saved = self.pos;
            let stmt = self.parse_simple_stmt(false)?;
            if self.eat_sym(";") {
                init = Some(Box::new(stmt));
                if !self.check_sym("{") {
                    let next = self.parse_simple_stmt(false)?;
                    match next {
                        Stmt::Expr(e, _) => {
                            if matches!(&e, Expr::TypeAssert(_, t, _) if t == "type") {
                                is_type_switch = true;
                            }
                            tag = Some(e);
                        }
                        Stmt::ShortVar(names, rhs, _) => {
                            if let Some(e @ Expr::TypeAssert(_, t, _)) = rhs.first() {
                                if t == "type" {
                                    is_type_switch = true;
                                    type_bind = names.first().cloned();
                                    tag = Some(e.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            } else {
                match stmt {
                    Stmt::Expr(e, _) => {
                        if matches!(&e, Expr::TypeAssert(_, t, _) if t == "type") {
                            is_type_switch = true;
                        }
                        tag = Some(e);
                    }
                    Stmt::ShortVar(names, rhs, _) => {
                        if let Some(e @ Expr::TypeAssert(_, t, _)) = rhs.first() {
                            if t == "type" {
                                is_type_switch = true;
                                type_bind = names.first().cloned();
                                tag = Some(e.clone());
                            }
                        }
                    }
                    _ => self.pos = saved,
                }
            }
        }
        self.expect_sym("{")?;
        let mut cases = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            self.skip_semis();
            if self.check_sym("}") {
                break;
            }
            let exprs = if self.eat_kw("case") {
                let list = self.parse_expr_list(true)?;
                self.expect_sym(":")?;
                list
            } else if self.eat_kw("default") {
                self.expect_sym(":")?;
                Vec::new()
            } else {
                break;
            };
            let mut body = Vec::new();
            while !self.is_eof()
                && !self.check_sym("}")
                && !self.check_kw("case")
                && !self.check_kw("default")
            {
                self.skip_semis();
                if self.check_sym("}") || self.check_kw("case") || self.check_kw("default") {
                    break;
                }
                body.push(self.parse_stmt()?);
                self.skip_semis();
            }
            cases.push(SwitchCase { exprs, body });
        }
        self.expect_sym("}")?;
        Ok(Stmt::Switch {
            init,
            tag,
            type_bind,
            is_type_switch,
            cases,
            line,
        })
    }

    fn parse_expr_list(&mut self, allow_lit: bool) -> Result<Vec<Expr>, (usize, String)> {
        let mut list = vec![self.parse_expr(allow_lit)?];
        while self.eat_sym(",") {
            list.push(self.parse_expr(allow_lit)?);
        }
        Ok(list)
    }

    fn parse_expr(&mut self, allow_lit: bool) -> Result<Expr, (usize, String)> {
        self.parse_binop(0, allow_lit)
    }

    fn parse_binop(&mut self, min_prec: u8, allow_lit: bool) -> Result<Expr, (usize, String)> {
        let mut lhs = self.parse_unary(allow_lit)?;
        while let Some((op, prec)) = self.peek_binop() {
            if prec < min_prec {
                break;
            }
            let line = self.line();
            self.pos += 1;
            let rhs = self.parse_binop(prec + 1, allow_lit)?;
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
            "==" | "!=" | "<" | "<=" | ">" | ">=" => 3,
            "+" | "-" | "|" | "^" => 4,
            "*" | "/" | "%" | "<<" | ">>" | "&" | "&^" => 5,
            _ => return None,
        };
        Some((s, prec))
    }

    fn parse_unary(&mut self, allow_lit: bool) -> Result<Expr, (usize, String)> {
        let line = self.line();
        for op in ["+", "-", "!", "^", "*", "&", "<-"] {
            if self.eat_sym(op) {
                return Ok(Expr::Unary(op, Box::new(self.parse_unary(allow_lit)?), line));
            }
        }
        self.parse_postfix(allow_lit)
    }

    fn parse_postfix(&mut self, allow_lit: bool) -> Result<Expr, (usize, String)> {
        let mut expr = self.parse_primary(allow_lit)?;
        loop {
            let line = self.line();
            if self.eat_sym(".") {
                if self.eat_sym("(") {
                    let ty_name = if self.eat_kw("type") {
                        "type".to_owned()
                    } else {
                        fmt_go_type_short(&self.parse_type()?)
                    };
                    self.expect_sym(")")?;
                    expr = Expr::TypeAssert(Box::new(expr), ty_name, line);
                } else {
                    let sel = self.expect_ident()?;
                    expr = Expr::Selector(Box::new(expr), sel, line);
                }
                continue;
            }
            if self.eat_sym("[") {
                // Handle generic instantiation `fn[T1, T2](args)` / `fn[map[int]int, int](args)`
                // or `T[A, B]{...}` without breaking slice indexing `a[i]` or slicing `a[i:j:k]`.
                let saved_br = self.pos;
                if self.looks_like_generic_call_args() {
                    let mut depth = 1usize;
                    while !self.is_eof() && depth > 0 {
                        if self.eat_sym("[") {
                            depth += 1;
                        } else if self.eat_sym("]") {
                            depth -= 1;
                        } else {
                            self.pos += 1;
                        }
                    }
                    continue;
                }
                self.pos = saved_br;
                if self.eat_sym(":") {
                    let hi = if self.check_sym("]") {
                        None
                    } else {
                        Some(Box::new(self.parse_expr(true)?))
                    };
                    let cap_eq_hi = if self.eat_sym(":") {
                        let cap = self.parse_expr(true)?;
                        hi.as_deref().is_some_and(|h| same_simple_expr(h, &cap))
                    } else {
                        false
                    };
                    self.expect_sym("]")?;
                    expr = Expr::Slice(Box::new(expr), None, hi, cap_eq_hi, line);
                } else {
                    let lo = self.parse_expr(true)?;
                    if self.eat_sym(":") {
                        let hi = if self.check_sym("]") {
                            None
                        } else {
                            Some(Box::new(self.parse_expr(true)?))
                        };
                        let cap_eq_hi = if self.eat_sym(":") {
                            let cap = self.parse_expr(true)?;
                            hi.as_deref().is_some_and(|h| same_simple_expr(h, &cap))
                        } else {
                            false
                        };
                        self.expect_sym("]")?;
                        expr = Expr::Slice(Box::new(expr), Some(Box::new(lo)), hi, cap_eq_hi, line);
                    } else {
                        self.expect_sym("]")?;
                        expr = Expr::Index(Box::new(expr), Box::new(lo), line);
                    }
                }
                continue;
            }
            if self.eat_sym("(") {
                let mut args = Vec::new();
                while !self.is_eof() && !self.check_sym(")") {
                    // Special-case `make(T, ...)` and `new(T)` first type argument.
                    if args.is_empty()
                        && (matches!(&expr, Expr::Ident(n, _) if n == "new")
                            || (matches!(&expr, Expr::Ident(n, _) if n == "make")
                                && (self.check_kw("map")
                                    || self.check_kw("chan")
                                    || self.check_sym("["))))
                    {
                        let ty = self.parse_type()?;
                        args.push(Expr::TypeArg(ty, self.line()));
                    } else {
                        let arg = self.parse_expr(true)?;
                        if self.eat_sym("...") {
                            args.push(Expr::Unary("...", Box::new(arg), line));
                        } else {
                            args.push(arg);
                        }
                    }
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym(")")?;
                expr = Expr::Call(Box::new(expr), args, line);
                continue;
            }
            if allow_lit && self.check_sym("{") {
                if let Some(ty) = expr_as_lit_type(&expr) {
                    let elems = self.parse_comp_lit_elems()?;
                    expr = Expr::CompositeLit { ty, elems, line };
                    continue;
                }
            }
            break;
        }
        Ok(expr)
    }

    fn parse_comp_lit_elems(&mut self) -> Result<Vec<CompElem>, ParseErr> {
        self.expect_sym("{")?;
        let mut elems = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            self.skip_semis();
            if self.check_sym("}") {
                break;
            }
            if self.check_sym("{") {
                let nested = self.parse_comp_lit_elems()?;
                let lit = Expr::CompositeLit {
                    ty: GoType::Named(String::new()),
                    elems: nested,
                    line: self.line(),
                };
                if self.eat_sym(":") {
                    let val = if self.check_sym("{") {
                        let nested_v = self.parse_comp_lit_elems()?;
                        Expr::CompositeLit {
                            ty: GoType::Named(String::new()),
                            elems: nested_v,
                            line: self.line(),
                        }
                    } else {
                        self.parse_expr(true)?
                    };
                    elems.push((Some(lit), val));
                } else {
                    elems.push((None, lit));
                }
                if !self.eat_sym(",") {
                    self.skip_semis();
                    break;
                }
                continue;
            }
            let first = self.parse_expr(true)?;
            if self.eat_sym(":") {
                let val = if self.check_sym("{") {
                    let nested = self.parse_comp_lit_elems()?;
                    Expr::CompositeLit {
                        ty: GoType::Named(String::new()),
                        elems: nested,
                        line: self.line(),
                    }
                } else {
                    self.parse_expr(true)?
                };
                elems.push((Some(first), val));
            } else {
                elems.push((None, first));
            }
            if !self.eat_sym(",") {
                self.skip_semis();
                break;
            }
        }
        self.expect_sym("}")?;
        Ok(elems)
    }

    fn looks_like_generic_call_args(&self) -> bool {
        // Called immediately after consuming `[`. Matches multi-arg `[T1, T2]` or
        // unmistakable compound type args like `[map[K]V]`, `[[]T]`, `[chan T]`, `[*T]`.
        if self.check_sym("]") || self.check_sym(":") {
            return false;
        }
        let starts_type = self.check_kw("map")
            || self.check_kw("chan")
            || self.check_kw("func")
            || self.check_kw("struct")
            || self.check_kw("interface")
            || self.check_sym("<-")
            || self.check_sym("[");
        let mut depth = 1usize;
        let mut has_top_comma = false;
        let mut i = self.pos;
        while i < self.toks.len() && depth > 0 {
            match &self.toks[i].kind {
                TokKind::Sym("[") => depth += 1,
                TokKind::Sym("]") => depth -= 1,
                TokKind::Sym(",") if depth == 1 => has_top_comma = true,
                TokKind::Sym(";" | "=" | ":") if depth == 1 => return false,
                TokKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        if depth != 0 {
            return false;
        }
        let after = self.toks.get(i).map(|t| &t.kind);
        (has_top_comma && matches!(after, Some(TokKind::Sym("(" | ")" | "{" | "," | ";" | ":"))))
            || (starts_type && matches!(after, Some(TokKind::Sym("("))))
    }

    fn parse_primary(&mut self, allow_lit: bool) -> Result<Expr, (usize, String)> {
        let line = self.line();
        if self.eat_kw("func") {
            let params = self.parse_field_list()?;
            let results = if self.check_sym("(") {
                self.parse_field_list()?
            } else if !self.check_sym("{")
                && !self.check_sym(",")
                && !self.check_sym(")")
                && !self.check_sym(":")
                && !self.check_sym(";")
                && !self.is_eof()
            {
                vec![Field {
                    name: String::new(),
                    ty: self.parse_type()?,
                }]
            } else {
                Vec::new()
            };
            if self.check_sym("{") {
                let body = self.parse_block()?;
                return Ok(Expr::FuncLit {
                    params,
                    results,
                    body,
                    line,
                });
            }
            return Ok(Expr::TypeArg(
                GoType::Func(
                    params.into_iter().map(|f| f.ty).collect(),
                    results.into_iter().map(|f| f.ty).collect(),
                ),
                line,
            ));
        }
        if self.check_sym("[")
            || self.check_kw("map")
            || self.check_kw("chan")
            || self.check_kw("struct")
            || self.check_kw("interface")
        {
            let mut ty = self.parse_type()?;
            if self.check_sym("{") {
                let elem = match &mut ty {
                    GoType::Array(_, elem) | GoType::Slice(elem) => elem.as_mut(),
                    other => other,
                };
                if matches!(elem, GoType::Struct(_)) {
                    let name = format!("_GoRecord_{line}_{}", self.records.len());
                    let ty = std::mem::replace(elem, GoType::Named(name.clone()));
                    self.records.push(Decl::Type(TypeDecl { name, type_params: Vec::new(), ty, line }));
                }
                let elems = self.parse_comp_lit_elems()?;
                return Ok(Expr::CompositeLit { ty, elems, line });
            }
            return Ok(Expr::TypeArg(ty, line));
        }
        if self.eat_sym("(") {
            if self.check_sym("*")
                || self.check_kw("chan")
                || self.check_kw("map")
                || self.check_kw("func")
                || self.check_kw("struct")
                || self.check_kw("interface")
                || self.check_sym("[")
                || self.check_sym("<-")
            {
                let saved = self.pos;
                if let Ok(ty) = self.parse_type() {
                    if self.eat_sym(")") && self.check_sym("(") {
                        return Ok(Expr::TypeArg(ty, line));
                    }
                }
                self.pos = saved;
            } else {
                let saved = self.pos;
                if let Ok(ty) = self.parse_type() {
                    // Only treat `(Name[T1, T2])(expr)` as a type conversion when generic args were consumed.
                    let had_brackets = self.toks[saved..self.pos]
                        .iter()
                        .any(|t| matches!(t.kind, TokKind::Sym("[")));
                    if had_brackets && self.eat_sym(")") && self.check_sym("(") {
                        return Ok(Expr::TypeArg(ty, line));
                    }
                }
                self.pos = saved;
            }
            let e = self.parse_expr(true)?;
            self.expect_sym(")")?;
            return Ok(e);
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
            TokKind::Str(s) => {
                self.pos += 1;
                Ok(Expr::Str(s, line))
            }
            TokKind::ByteStr(bs) => {
                self.pos += 1;
                Ok(Expr::ByteStr(bs, line))
            }
            TokKind::Rune(s) => {
                self.pos += 1;
                Ok(Expr::Rune(s, line))
            }
            TokKind::Ident(s) => {
                self.pos += 1;
                if allow_lit && self.check_sym("{") && !matches!(s.as_str(), "true" | "false" | "nil") {
                    let elems = self.parse_comp_lit_elems()?;
                    return Ok(Expr::CompositeLit {
                        ty: GoType::Named(s),
                        elems,
                        line,
                    });
                }
                Ok(Expr::Ident(s, line))
            }
            other => Err((line, format!("expected Go expression, got {other:?}"))),
        }
    }
}

fn same_simple_expr(a: &Expr, b: &Expr) -> bool {
    match (a, b) {
        (Expr::Ident(x, _), Expr::Ident(y, _)) => x == y,
        (Expr::Int(x, _), Expr::Int(y, _)) => x == y,
        _ => false,
    }
}

fn expr_as_lit_type(expr: &Expr) -> Option<GoType> {
    match expr {
        Expr::Ident(s, _) => Some(GoType::Named(s.clone())),
        Expr::Index(base, _, _) => expr_as_lit_type(base),
        Expr::Selector(base, sel, _) => {
            if let Expr::Ident(pkg, _) = base.as_ref() {
                Some(GoType::Named(format!("{pkg}.{sel}")))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn fmt_go_type_short(ty: &GoType) -> String {
    match ty {
        GoType::Named(n) => n.clone(),
        GoType::Ptr(inner) => format!("*{}", fmt_go_type_short(inner)),
        GoType::Slice(inner) => format!("[]{}", fmt_go_type_short(inner)),
        GoType::Array(n, inner) => format!("[{n}]{}", fmt_go_type_short(inner)),
        GoType::Map(k, v) => format!("map[{}]{}", fmt_go_type_short(k), fmt_go_type_short(v)),
        GoType::Chan(inner) => format!("chan {}", fmt_go_type_short(inner)),
        _ => "interface".to_owned(),
    }
}
