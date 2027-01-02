//! Recursive-descent + Pratt parser for TypeScript source files.

use crate::ts::ast::{Expr, FnDecl, Item, Param, Stmt, SwitchCase, TsFile};
use crate::ts::lex::{TokKind, Token};

struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
}

/// Parses a TypeScript token stream into a `TsFile`.
pub fn parse(toks: &[Token]) -> Result<TsFile, (usize, String)> {
    let mut p = Parser { toks, pos: 0 };
    let mut file = TsFile::default();
    while !p.is_eof() {
        if p.eat_sym(";") {
            continue;
        }
        // Skip decorators `@foo(...)`.
        while p.eat_sym("@") {
            if matches!(p.cur().kind, TokKind::Ident(_)) {
                p.pos += 1;
            }
            if p.check_sym("(") {
                p.skip_balanced("(", ")");
            }
        }
        file.items.push(p.parse_item()?);
    }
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

    fn closing_angles(kind: &TokKind) -> usize {
        match kind {
            TokKind::Sym(">") => 1,
            TokKind::Sym(">>") => 2,
            TokKind::Sym(">>>") => 3,
            _ => 0,
        }
    }

    fn skip_angle_type_args(&mut self) {
        if !self.eat_sym("<") {
            return;
        }
        let mut angle = 1usize;
        let mut paren = 0usize;
        let mut bracket = 0usize;
        let mut brace = 0usize;
        while !self.is_eof() && angle > 0 {
            let close = Self::closing_angles(&self.cur().kind);
            if close > 0 && paren == 0 && bracket == 0 && brace == 0 {
                angle = angle.saturating_sub(close);
                self.pos += 1;
                continue;
            }
            if close > 0 {
                angle = angle.saturating_sub(close);
                self.pos += 1;
                continue;
            }
            match &self.cur().kind {
                TokKind::Sym("<") => angle += 1,
                TokKind::Sym("(") => paren += 1,
                TokKind::Sym(")") => paren = paren.saturating_sub(1),
                TokKind::Sym("[") => bracket += 1,
                TokKind::Sym("]") => bracket = bracket.saturating_sub(1),
                TokKind::Sym("{") => brace += 1,
                TokKind::Sym("}") => brace = brace.saturating_sub(1),
                _ => {}
            }
            self.pos += 1;
        }
    }

    fn is_object_type_before_body(&self) -> bool {
        let mut i = self.pos;
        // Skip type predicate prefix like `g is { ... }` or `asserts x is { ... }`.
        while i < self.toks.len() && matches!(self.toks[i].kind, TokKind::Ident(_)) {
            if matches!(self.toks[i].kind, TokKind::Ident(ref k) if k == "is" || k == "asserts") {
                i += 1;
                continue;
            }
            if matches!(self.toks.get(i + 1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "is") {
                i += 2;
                continue;
            }
            break;
        }
        if !matches!(self.toks.get(i).map(|t| &t.kind), Some(TokKind::Sym("{"))) {
            return false;
        }
        let mut depth = 0usize;
        while i < self.toks.len() {
            match &self.toks[i].kind {
                TokKind::Sym("{") => depth += 1,
                TokKind::Sym("}") => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let mut j = i + 1;
                        while matches!(self.toks.get(j).map(|t| &t.kind), Some(TokKind::Sym("[")))
                            && matches!(self.toks.get(j + 1).map(|t| &t.kind), Some(TokKind::Sym("]")))
                        {
                            j += 2;
                        }
                        return matches!(
                            self.toks.get(j).map(|t| &t.kind),
                            Some(TokKind::Sym("{" | "|" | "&" | ";"))
                        );
                    }
                }
                TokKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn collect_type_text(&mut self) -> String {
        self.collect_type_text_for(false, false)
    }

    fn collect_type_text_mode(&mut self, allow_top_brace: bool) -> String {
        self.collect_type_text_for(allow_top_brace, false)
    }

    fn collect_type_text_for(&mut self, allow_top_brace: bool, in_expr_as: bool) -> String {
        self.collect_type_text_opts(allow_top_brace, in_expr_as, false)
    }

    fn collect_type_text_opts(
        &mut self,
        allow_top_brace: bool,
        in_expr_as: bool,
        for_arrow_ret: bool,
    ) -> String {
        let mut out = String::new();
        let mut angle = 0usize;
        let mut paren = 0usize;
        let mut bracket = 0usize;
        let mut brace = 0usize;
        let mut prev_line = self.line();
        let mut prev_continues = true;
        let mut saw_extends = false;
        let starts_fn_type = if self.check_sym("(") {
            let mut i = self.pos;
            let mut d = 0usize;
            let mut matched = false;
            while i < self.toks.len() {
                match &self.toks[i].kind {
                    TokKind::Sym("(") => d += 1,
                    TokKind::Sym(")") => {
                        d = d.saturating_sub(1);
                        if d == 0 {
                            matched = matches!(self.toks.get(i + 1).map(|t| &t.kind), Some(TokKind::Sym("=>")));
                            break;
                        }
                    }
                    TokKind::Eof => break,
                    _ => {}
                }
                i += 1;
            }
            matched
        } else if self.check_sym("<") {
            let mut i = self.pos + 1;
            let mut angle = 1usize;
            while i < self.toks.len() && angle > 0 {
                let close = Self::closing_angles(&self.toks[i].kind);
                if close > 0 {
                    angle = angle.saturating_sub(close);
                    i += 1;
                    continue;
                }
                if matches!(self.toks[i].kind, TokKind::Sym("<")) {
                    angle += 1;
                } else if matches!(self.toks[i].kind, TokKind::Eof) {
                    break;
                }
                i += 1;
            }
            if angle == 0 && matches!(self.toks.get(i).map(|t| &t.kind), Some(TokKind::Sym("("))) {
                let mut d = 0usize;
                let mut matched = false;
                while i < self.toks.len() {
                    match &self.toks[i].kind {
                        TokKind::Sym("(") => d += 1,
                        TokKind::Sym(")") => {
                            d = d.saturating_sub(1);
                            if d == 0 {
                                matched = matches!(self.toks.get(i + 1).map(|t| &t.kind), Some(TokKind::Sym("=>")));
                                break;
                            }
                        }
                        TokKind::Eof => break,
                        _ => {}
                    }
                    i += 1;
                }
                matched
            } else {
                false
            }
        } else {
            false
        };
        while !self.is_eof() {
            let at_top = angle == 0 && paren == 0 && bracket == 0 && brace == 0;
            let cur_line = self.line();
            let cur_is_arrow_type = !for_arrow_ret
                && {
                    let s = out.trim_start();
                    s.starts_with('(')
                        || s.starts_with('<')
                        || s.starts_with("new(")
                        || s.starts_with("new ")
                        || s.starts_with("abstract ")
                        || out.ends_with(')')
                }
                || (for_arrow_ret && starts_fn_type && !out.contains("=>"));
            if at_top {
                let cur_continues = match &self.cur().kind {
                    TokKind::Sym("|" | "&" | "<" | "[" | "." | "=>") => true,
                    TokKind::Sym("?" | ":") => !in_expr_as || saw_extends,
                    TokKind::Ident(id) => matches!(id.as_str(), "extends" | "is"),
                    _ => false,
                };
                if !out.is_empty() && cur_line > prev_line && !prev_continues && !cur_continues {
                    break;
                }
                if !out.is_empty()
                    && cur_line > prev_line
                    && !in_expr_as
                    && self.check_sym("[")
                    && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_)))
                    && matches!(self.peek(2).map(|t| &t.kind), Some(TokKind::Sym(":")))
                {
                    break;
                }
                if self.check_sym("=")
                    || self.check_sym(",")
                    || self.check_sym(")")
                    || self.check_sym("}")
                    || self.check_sym(";")
                    || (in_expr_as
                        && (self.check_sym("]")
                            || (!saw_extends && (self.check_sym(":") || self.check_sym("?")))
                            || matches!(
                                self.cur().kind,
                                TokKind::Sym(
                                    "&&" | "||"
                                        | "??"
                                        | "==="
                                        | "!=="
                                        | "=="
                                        | "!="
                                        | "<="
                                        | ">="
                                        | "+"
                                        | "-"
                                        | "*"
                                        | "/"
                                        | "%"
                                        | "^"
                                        | "<<"
                                        | "**"
                                        | "+="
                                        | "-="
                                        | "*="
                                        | "/="
                                        | "%="
                                        | "&="
                                        | "|="
                                        | "^="
                                        | "<<="
                                        | ">>="
                                        | ">>>="
                                        | "??="
                                        | "&&="
                                        | "||="
                                        | "**="
                                )
                            )
                            || self.check_kw("in")
                            || self.check_kw("instanceof")
                            || self.check_kw("as")
                            || self.check_kw("satisfies")))
                    || (!allow_top_brace && self.check_sym("{"))
                    || (allow_top_brace && !prev_continues && !out.is_empty() && self.check_sym("{"))
                    || (self.check_sym("=>") && !cur_is_arrow_type)
                {
                    break;
                }
            }
            if in_expr_as && at_top && self.check_kw("extends") {
                saw_extends = true;
            }
            let close = Self::closing_angles(&self.cur().kind);
            if close > 0 {
                if angle == 0 {
                    break;
                }
                if close > angle {
                    break;
                }
                angle -= close;
                for _ in 0..close {
                    out.push('>');
                }
                prev_continues = false;
                prev_line = cur_line;
                self.pos += 1;
                continue;
            }
            match &self.cur().kind {
                TokKind::Sym("<") => {
                    angle += 1;
                    out.push('<');
                    prev_continues = true;
                }
                TokKind::Sym("(") => {
                    paren += 1;
                    out.push('(');
                    prev_continues = true;
                }
                TokKind::Sym(")") => {
                    paren = paren.saturating_sub(1);
                    out.push(')');
                    prev_continues = false;
                }
                TokKind::Sym("[") => {
                    bracket += 1;
                    out.push('[');
                    prev_continues = true;
                }
                TokKind::Sym("]") => {
                    bracket = bracket.saturating_sub(1);
                    out.push(']');
                    prev_continues = false;
                }
                TokKind::Sym("{") => {
                    brace += 1;
                    out.push('{');
                    prev_continues = true;
                }
                TokKind::Sym("}") => {
                    brace = brace.saturating_sub(1);
                    out.push('}');
                    prev_continues = false;
                }
                TokKind::Sym(s) => {
                    prev_continues = matches!(
                        *s,
                        "|" | "&" | "," | "." | ":" | "?" | "=>" | "..." | "-"
                    );
                    out.push_str(s);
                }
                TokKind::Ident(s) => {
                    if out.ends_with(|c: char| c.is_ascii_alphanumeric()) {
                        out.push(' ');
                    }
                    prev_continues = matches!(
                        s.as_str(),
                        "extends"
                            | "keyof"
                            | "typeof"
                            | "readonly"
                            | "infer"
                            | "is"
                            | "asserts"
                            | "unique"
                            | "new"
                            | "in"
                            | "out"
                            | "abstract"
                    );
                    out.push_str(s);
                }
                TokKind::Num(s) => {
                    if out.ends_with(|c: char| c.is_ascii_alphanumeric()) {
                        out.push(' ');
                    }
                    prev_continues = false;
                    out.push_str(s);
                }
                TokKind::Template(_) => {
                    out.push_str("string");
                    prev_continues = false;
                }
                TokKind::Str(s) => {
                    out.push('"');
                    out.push_str(s);
                    out.push('"');
                    prev_continues = false;
                }
                _ => prev_continues = false,
            }
            prev_line = cur_line;
            self.pos += 1;
        }
        out.trim().to_owned()
    }

    fn parse_named_import(&mut self, exported: bool, line: usize) -> Result<Item, (usize, String)> {
        self.expect_sym("{")?;
        let mut names = Vec::new();
        while !self.check_sym("}") {
            if self.check_kw("type") && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(id)) if id != "as") {
                self.pos += 1;
            }
            let name = self.expect_ident()?;
            let alias = if self.eat_kw("as") { Some(self.expect_ident()?) } else { None };
            names.push((name, alias));
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym("}")?;
        if exported && !self.check_kw("from") {
            return Ok(Item::Import("export".to_owned(), line));
        }
        if !self.eat_kw("from") {
            return Err((self.line(), "expected from after import list".to_owned()));
        }
        let TokKind::Str(from) = self.cur().kind.clone() else {
            return Err((self.line(), "expected module specifier".to_owned()));
        };
        self.pos += 1;
        self.skip_import_attrs();
        self.eat_sym(";");
        Ok(Item::NamedImport { from, names, exported, line })
    }

    fn skip_import_attrs(&mut self) {
        if (self.check_kw("with") || self.check_kw("assert"))
            && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("{")))
        {
            self.pos += 1;
            self.skip_balanced("{", "}");
        }
    }

    fn parse_item(&mut self) -> Result<Item, (usize, String)> {
        let line = self.line();
        if self.eat_kw("import") {
            if self.check_kw("type") && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("{"))) {
                self.pos += 1;
            }
            if self.check_sym("{") {
                return self.parse_named_import(false, line);
            }
            let mut summary = String::new();
            let mut brace_depth = 0usize;
            while !self.is_eof() && (brace_depth > 0 || !self.eat_sym(";")) {
                let cur_line = self.line();
                match &self.cur().kind {
                    TokKind::Ident(s) => {
                        summary.push_str(s);
                        summary.push(' ');
                    }
                    TokKind::Str(s) => {
                        summary.push('"');
                        summary.push_str(s);
                        summary.push('"');
                    }
                    TokKind::Sym("{") => {
                        brace_depth += 1;
                        summary.push('{');
                    }
                    TokKind::Sym("}") => {
                        brace_depth = brace_depth.saturating_sub(1);
                        summary.push('}');
                    }
                    TokKind::Sym(s) => summary.push_str(s),
                    _ => {}
                }
                self.pos += 1;
                if brace_depth == 0
                    && self.line() > cur_line
                    && !self.check_sym("from")
                    && !self.check_kw("from")
                    && !self.check_kw("with")
                    && !self.check_kw("assert")
                    && !self.check_sym(";")
                {
                    break;
                }
                if brace_depth == 0 && (self.check_kw("with") || self.check_kw("assert")) {
                    self.skip_import_attrs();
                    self.eat_sym(";");
                    break;
                }
            }
            return Ok(Item::Import(summary.trim().to_owned(), line));
        }

        let is_export = self.eat_kw("export");
        let is_default = is_export && self.eat_kw("default");
        if is_export && !is_default {
            if self.check_kw("type")
                && matches!(
                    self.peek(1).map(|t| &t.kind),
                    Some(TokKind::Sym("{" | "*"))
                )
            {
                self.pos += 1;
                if self.check_sym("{") {
                    return self.parse_named_import(true, line);
                }
            }
            if self.check_sym("{") {
                return self.parse_named_import(true, line);
            }
            if self.eat_sym("=") {
                let _ = self.parse_assign_expr()?;
                self.eat_sym(";");
                return Ok(Item::Import("export =".to_owned(), line));
            }
            if self.eat_sym("*") {
                let mut summary = String::from("export *");
                let mut prev_line = line;
                while !self.is_eof() && !self.eat_sym(";") {
                    if self.line() > prev_line
                        && !self.check_kw("from")
                        && !self.check_kw("as")
                        && !self.check_kw("with")
                        && !self.check_kw("assert")
                        && !matches!(self.cur().kind, TokKind::Str(_))
                    {
                        break;
                    }
                    match &self.cur().kind {
                        TokKind::Ident(s) => {
                            summary.push(' ');
                            summary.push_str(s);
                        }
                        TokKind::Str(s) => {
                            summary.push_str(" \"");
                            summary.push_str(s);
                            summary.push('"');
                        }
                        _ => {}
                    }
                    prev_line = self.line();
                    self.pos += 1;
                }
                return Ok(Item::Import(summary, line));
            }
        }
        let is_declare = self.eat_kw("declare");
        if is_declare && (self.eat_kw("module") || self.eat_kw("namespace") || self.eat_kw("global")) {
            while !self.is_eof() && !self.check_sym("{") && !self.check_sym(";") {
                self.pos += 1;
            }
            if self.check_sym("{") {
                self.skip_balanced("{", "}");
            } else {
                self.eat_sym(";");
            }
            return Ok(Item::Import("declare".to_owned(), line));
        }
        let is_async = self.eat_kw("async");

        if self.eat_kw("interface") {
            return self.parse_interface(is_export, line);
        }
        if self.eat_kw("type") {
            return self.parse_type_alias(is_export, line);
        }
        if self.check_kw("const") && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(name)) if name == "enum") {
            self.pos += 2;
            return self.parse_enum(is_export, line);
        }
        if self.eat_kw("enum") {
            return self.parse_enum(is_export, line);
        }
        if self.eat_kw("class") || (self.eat_kw("abstract") && self.eat_kw("class")) {
            let preset = if is_default && !matches!(self.cur().kind, TokKind::Ident(_)) {
                Some("DefaultExport".to_owned())
            } else {
                None
            };
            return self.parse_class(is_export, preset, line);
        }
        if self.eat_kw("function") {
            self.eat_sym("*");
            let preset = if is_default && !matches!(self.cur().kind, TokKind::Ident(_)) {
                Some("default_export".to_owned())
            } else {
                None
            };
            return Ok(Item::Fn(self.parse_fn_decl(is_export, is_async, false, preset, line)?));
        }
        if is_export && (self.check_kw("const") || self.check_kw("let") || self.check_kw("var")) {
            return Ok(Item::ExportBinding(self.parse_stmt()?));
        }
        if is_default {
            let expr = self.parse_assign_expr()?;
            self.eat_sym(";");
            return Ok(Item::Stmt(Stmt::Expr(expr, line)));
        }
        Ok(Item::Stmt(self.parse_stmt()?))
    }

    fn parse_type_params(&mut self) -> Vec<String> {
        let mut names = Vec::new();
        if !self.eat_sym("<") {
            return names;
        }
        let mut angle = 1usize;
        let mut paren = 0usize;
        let mut bracket = 0usize;
        let mut brace = 0usize;
        let mut expecting_name = true;
        while !self.is_eof() && angle > 0 {
            let close = Self::closing_angles(&self.cur().kind);
            if close > 0 {
                angle = angle.saturating_sub(close);
                self.pos += 1;
                continue;
            }
            let at_top = angle == 1 && paren == 0 && bracket == 0 && brace == 0;
            match &self.cur().kind {
                TokKind::Sym("<") => {
                    angle += 1;
                    self.pos += 1;
                }
                TokKind::Sym("(") => {
                    paren += 1;
                    self.pos += 1;
                }
                TokKind::Sym(")") => {
                    paren = paren.saturating_sub(1);
                    self.pos += 1;
                }
                TokKind::Sym("[") => {
                    bracket += 1;
                    self.pos += 1;
                }
                TokKind::Sym("]") => {
                    bracket = bracket.saturating_sub(1);
                    self.pos += 1;
                }
                TokKind::Sym("{") => {
                    brace += 1;
                    self.pos += 1;
                }
                TokKind::Sym("}") => {
                    brace = brace.saturating_sub(1);
                    self.pos += 1;
                }
                TokKind::Sym(",") if at_top => {
                    expecting_name = true;
                    self.pos += 1;
                }
                TokKind::Ident(n) if at_top && expecting_name => {
                    if !matches!(n.as_str(), "const" | "in" | "out") {
                        names.push(n.clone());
                        expecting_name = false;
                    }
                    self.pos += 1;
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
        names
    }

    fn parse_type_args(&mut self) -> Vec<String> {
        let mut args = Vec::new();
        if !self.eat_sym("<") {
            return args;
        }
        let mut angle = 1usize;
        let mut paren = 0usize;
        let mut bracket = 0usize;
        let mut brace = 0usize;
        let mut cur = String::new();
        while !self.is_eof() && angle > 0 {
            let close = Self::closing_angles(&self.cur().kind);
            if close > 0 {
                if close >= angle && paren == 0 && bracket == 0 && brace == 0 {
                    let t = cur.trim();
                    if !t.is_empty() {
                        args.push(t.to_owned());
                    }
                    self.pos += 1;
                    break;
                }
                angle = angle.saturating_sub(close);
                for _ in 0..close {
                    cur.push('>');
                }
                self.pos += 1;
                continue;
            }
            match &self.cur().kind {
                TokKind::Sym("<") => {
                    angle += 1;
                    cur.push('<');
                }
                TokKind::Sym("(") => {
                    paren += 1;
                    cur.push('(');
                }
                TokKind::Sym(")") => {
                    paren = paren.saturating_sub(1);
                    cur.push(')');
                }
                TokKind::Sym("[") => {
                    bracket += 1;
                    cur.push('[');
                }
                TokKind::Sym("]") => {
                    bracket = bracket.saturating_sub(1);
                    cur.push(']');
                }
                TokKind::Sym("{") => {
                    brace += 1;
                    cur.push('{');
                }
                TokKind::Sym("}") => {
                    brace = brace.saturating_sub(1);
                    cur.push('}');
                }
                TokKind::Sym(",") if angle == 1 && paren == 0 && bracket == 0 && brace == 0 => {
                    let t = cur.trim();
                    if !t.is_empty() {
                        args.push(t.to_owned());
                    }
                    cur.clear();
                }
                TokKind::Sym(s) => cur.push_str(s),
                TokKind::Ident(s) | TokKind::Num(s) => {
                    if cur.ends_with(|c: char| c.is_ascii_alphanumeric()) {
                        cur.push(' ');
                    }
                    cur.push_str(s);
                }
                _ => {}
            }
            self.pos += 1;
        }
        args
    }

    fn parse_interface(&mut self, is_export: bool, line: usize) -> Result<Item, (usize, String)> {
        let name = self.expect_ident()?;
        let type_params = if self.check_sym("<") {
            self.parse_type_params()
        } else {
            Vec::new()
        };
        if self.eat_kw("extends") {
            while !self.is_eof() && !self.check_sym("{") {
                if self.check_sym("<") {
                    self.skip_angle_type_args();
                } else {
                    self.pos += 1;
                }
            }
        }
        self.expect_sym("{")?;
        let mut fields = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            if self.eat_sym(";") || self.eat_sym(",") {
                continue;
            }
            if self.check_sym("[") {
                // Index signature `[key: string]: T` or mapped type `[K in ...]: T`.
                self.skip_balanced("[", "]");
                self.eat_sym("?");
                if self.eat_sym(":") {
                    let _ = self.collect_type_text_mode(true);
                }
                self.eat_sym(";");
                self.eat_sym(",");
                continue;
            }
            if self.check_sym("(")
                || self.check_sym("<")
                || (self.check_kw("new") && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("(" | "<"))))
            {
                self.eat_kw("new");
                if self.check_sym("<") {
                    self.skip_angle_type_args();
                }
                if self.check_sym("(") {
                    self.skip_balanced("(", ")");
                }
                if self.eat_sym(":") {
                    let _ = self.collect_type_text_mode(true);
                }
                self.eat_sym(";");
                self.eat_sym(",");
                continue;
            }
            if self.check_kw("readonly")
                && !matches!(
                    self.peek(1).map(|t| &t.kind),
                    Some(TokKind::Sym(":" | "?" | "(" | "<" | ";" | "," | "}"))
                )
            {
                self.pos += 1;
            }
            let fname = match &self.cur().kind {
                TokKind::Ident(s) | TokKind::Str(s) | TokKind::Num(s) => {
                    let s = s.clone();
                    self.pos += 1;
                    s
                }
                _ => {
                    self.pos += 1;
                    continue;
                }
            };
            let optional = self.eat_sym("?");
            if !self.eat_sym(":") {
                // Method signature in interface — skip balanced params/angles and return type.
                if self.check_sym("<") {
                    self.skip_angle_type_args();
                }
                if self.check_sym("(") {
                    self.skip_balanced("(", ")");
                }
                if self.eat_sym(":") {
                    let _ = self.collect_type_text_mode(true);
                }
                self.eat_sym(";");
                self.eat_sym(",");
                continue;
            }
            let fty = self.collect_type_text_mode(true);
            fields.push((fname, optional, fty));
            self.eat_sym(";");
            self.eat_sym(",");
        }
        self.expect_sym("}")?;
        Ok(Item::Interface {
            is_export,
            name,
            type_params,
            fields,
            line,
        })
    }

    fn parse_type_alias(&mut self, is_export: bool, line: usize) -> Result<Item, (usize, String)> {
        let name = self.expect_ident()?;
        let type_params = if self.check_sym("<") {
            self.parse_type_params()
        } else {
            Vec::new()
        };
        self.expect_sym("=")?;
        let rhs = self.collect_type_text_mode(true);
        self.eat_sym(";");
        let (union_tag, union_variants) = parse_discriminated_union(&rhs);
        Ok(Item::TypeAlias {
            is_export,
            name,
            type_params,
            rhs,
            union_variants,
            union_tag,
            line,
        })
    }

    fn parse_enum(&mut self, is_export: bool, line: usize) -> Result<Item, (usize, String)> {
        let name = self.expect_ident()?;
        self.expect_sym("{")?;
        let mut members = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            let mname = match &self.cur().kind {
                TokKind::Ident(s) | TokKind::Str(s) | TokKind::Num(s) => {
                    let s = s.clone();
                    self.pos += 1;
                    s
                }
                other => return Err((self.line(), format!("expected identifier, got {other:?}"))),
            };
            let val = if self.eat_sym("=") {
                Some(self.parse_assign_expr()?)
            } else {
                None
            };
            members.push((mname, val));
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym("}")?;
        Ok(Item::Enum {
            is_export,
            name,
            members,
            line,
        })
    }

    fn parse_class(
        &mut self,
        is_export: bool,
        preset_name: Option<String>,
        line: usize,
    ) -> Result<Item, (usize, String)> {
        let name = match preset_name {
            Some(n) => n,
            None => self.expect_ident()?,
        };
        let type_params = if self.check_sym("<") {
            self.parse_type_params()
        } else {
            Vec::new()
        };
        let mut extends = None;
        if self.eat_kw("extends") {
            if let TokKind::Ident(parent) = &self.cur().kind {
                extends = Some(parent.clone());
                self.pos += 1;
            }
            if self.check_sym("<") {
                self.skip_angle_type_args();
            }
        }
        while !self.is_eof() && !self.check_sym("{") {
            if self.check_sym("<") {
                self.skip_angle_type_args();
            } else {
                self.pos += 1;
            }
        }
        self.expect_sym("{")?;
        let mut fields = Vec::new();
        let mut methods = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            if self.eat_sym(";") {
                continue;
            }
            let mline = self.line();
            let mut is_static = false;
            let mut is_async = false;
            let mut is_getter = false;
            if self.check_kw("static") && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("{"))) {
                self.pos += 1;
                self.skip_balanced("{", "}");
                continue;
            }
            while self.eat_kw("public")
                || self.eat_kw("private")
                || self.eat_kw("protected")
                || self.eat_kw("readonly")
                || self.eat_kw("override")
                || self.eat_kw("abstract")
                || self.eat_kw("declare")
                || self.eat_kw("accessor")
                || self.eat_kw("static")
                || self.eat_kw("async")
                || self.eat_kw("get")
                || self.eat_kw("set")
            {
                if matches!(self.toks.get(self.pos - 1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "static") {
                    is_static = true;
                }
                if matches!(self.toks.get(self.pos - 1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "async") {
                    is_async = true;
                }
                if matches!(self.toks.get(self.pos - 1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "get") {
                    is_getter = true;
                }
                // Handle a field/method literally named after a modifier keyword.
                if self.check_sym("(")
                    || self.check_sym("<")
                    || self.check_sym(":")
                    || self.check_sym("=")
                    || self.check_sym(";")
                    || self.check_sym("?")
                    || self.check_sym("!")
                {
                    if matches!(self.toks.get(self.pos - 1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "static") {
                        is_static = false;
                    }
                    if matches!(self.toks.get(self.pos - 1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "async") {
                        is_async = false;
                    }
                    if matches!(self.toks.get(self.pos - 1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "get") {
                        is_getter = false;
                    }
                    self.pos -= 1;
                    break;
                }
            }
            if self.check_sym("[") {
                self.skip_balanced("[", "]");
                if self.check_sym("(") || self.check_sym("<") {
                    if self.check_sym("<") {
                        self.skip_angle_type_args();
                    }
                    if self.check_sym("(") {
                        self.skip_balanced("(", ")");
                    }
                    if self.eat_sym(":") {
                        let _ = self.collect_type_text_mode(self.is_object_type_before_body());
                    }
                    if self.check_sym("{") {
                        self.skip_balanced("{", "}");
                    }
                    self.eat_sym(";");
                    continue;
                }
                if self.eat_sym(":") {
                    let _ = self.collect_type_text_mode(true);
                }
                if self.eat_sym("=") {
                    let _ = self.parse_assign_expr();
                }
                self.eat_sym(";");
                continue;
            }
            let mname = match &self.cur().kind {
                TokKind::Ident(s) | TokKind::Str(s) | TokKind::Num(s) => {
                    let s = s.clone();
                    self.pos += 1;
                    s
                }
                other => return Err((self.line(), format!("expected class member name, got {other:?}"))),
            };
            let _ = self.eat_sym("?") || self.eat_sym("!");
            if self.check_sym("(") || self.check_sym("<") {
                let mut m = self.parse_fn_decl(false, is_async, is_static, Some(mname), mline)?;
                m.is_getter = is_getter;
                methods.push(m);
            } else {
                let fty = if self.eat_sym(":") {
                    self.collect_type_text_mode(true)
                } else if self.check_sym("=") {
                    let saved = self.pos;
                    self.pos += 1;
                    let inferred = self.parse_assign_expr().ok().and_then(|e| infer_ts_init_type(&e));
                    self.pos = saved;
                    inferred.unwrap_or_else(|| "any".to_owned())
                } else {
                    "any".to_owned()
                };
                if self.eat_sym("=") {
                    let _ = self.parse_assign_expr();
                }
                self.eat_sym(";");
                fields.push((mname, fty));
            }
        }
        self.expect_sym("}")?;
        Ok(Item::Class {
            is_export,
            name,
            type_params,
            extends,
            fields,
            methods,
            line,
        })
    }

    fn parse_fn_decl(
        &mut self,
        is_export: bool,
        is_async: bool,
        is_static: bool,
        preset_name: Option<String>,
        line: usize,
    ) -> Result<FnDecl, (usize, String)> {
        let name = match preset_name {
            Some(n) => n,
            None => self.expect_ident()?,
        };
        let type_params = if self.check_sym("<") {
            self.parse_type_params()
        } else {
            Vec::new()
        };
        let params = self.parse_params()?;
        let ret_ty = if self.eat_sym(":") {
            Some(self.collect_type_text_mode(self.is_object_type_before_body()))
        } else {
            None
        };
        let signature = !self.check_sym("{");
        let body = if !signature {
            self.parse_block()?
        } else {
            self.eat_sym(";");
            Vec::new()
        };
        Ok(FnDecl {
            signature,
            is_export,
            is_async,
            is_static,
            is_getter: false,
            type_params,
            name,
            params,
            ret_ty,
            body,
            line,
        })
    }

    fn parse_params(&mut self) -> Result<Vec<Param>, (usize, String)> {
        self.expect_sym("(")?;
        let mut params = Vec::new();
        while !self.is_eof() && !self.check_sym(")") {
            self.eat_kw("public");
            self.eat_kw("private");
            self.eat_kw("protected");
            self.eat_kw("readonly");
            let is_rest = self.eat_sym("...");
            let pname = if matches!(self.cur().kind, TokKind::Ident(_)) {
                self.expect_ident()?
            } else {
                // Skip simple destructured param cleanly.
                let start = self.pos;
                if self.check_sym("{") {
                    self.skip_balanced("{", "}");
                } else if self.check_sym("[") {
                    self.skip_balanced("[", "]");
                } else {
                    self.pos += 1;
                }
                format!("_arg{start}")
            };
            let optional = self.eat_sym("?");
            let ty = if self.eat_sym(":") {
                Some(self.collect_type_text_mode(true))
            } else {
                None
            };
            let default = if self.eat_sym("=") {
                Some(self.parse_assign_expr()?)
            } else {
                None
            };
            params.push(Param {
                name: pname,
                ty,
                optional,
                is_rest,
                default,
            });
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(")")?;
        Ok(params)
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, (usize, String)> {
        self.expect_sym("{")?;
        let mut stmts = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            if self.eat_sym(";") {
                continue;
            }
            stmts.push(self.parse_stmt()?);
        }
        self.expect_sym("}")?;
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, (usize, String)> {
        let line = self.line();
        if self.check_kw("type")
            && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_)))
            && matches!(self.peek(2).map(|t| &t.kind), Some(TokKind::Sym("=" | "<")))
        {
            self.pos += 1;
            let _ = self.parse_type_alias(false, line)?;
            return Ok(Stmt::Decls(Vec::new()));
        }
        if self.check_kw("interface")
            && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_)))
            && (matches!(self.peek(2).map(|t| &t.kind), Some(TokKind::Sym("{" | "<")))
                || matches!(self.peek(2).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "extends"))
        {
            self.pos += 1;
            let _ = self.parse_interface(false, line)?;
            return Ok(Stmt::Decls(Vec::new()));
        }
        if self.check_kw("enum")
            && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_)))
            && matches!(self.peek(2).map(|t| &t.kind), Some(TokKind::Sym("{")))
        {
            self.pos += 1;
            let _ = self.parse_enum(false, line)?;
            return Ok(Stmt::Decls(Vec::new()));
        }
        if self.check_kw("const")
            && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "enum")
            && matches!(self.peek(2).map(|t| &t.kind), Some(TokKind::Ident(_)))
            && matches!(self.peek(3).map(|t| &t.kind), Some(TokKind::Sym("{")))
        {
            self.pos += 2;
            let _ = self.parse_enum(false, line)?;
            return Ok(Stmt::Decls(Vec::new()));
        }
        if (self.check_kw("class")
            && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_))))
            || (self.check_kw("abstract")
                && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "class"))
        {
            self.eat_kw("abstract");
            self.eat_kw("class");
            let _ = self.parse_class(false, None, line)?;
            return Ok(Stmt::Decls(Vec::new()));
        }
        if (self.check_kw("function")
            && (matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_)))
                || matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("*")))))
            || (self.check_kw("async")
                && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "function")
                && (matches!(self.peek(2).map(|t| &t.kind), Some(TokKind::Ident(_)))
                    || matches!(self.peek(2).map(|t| &t.kind), Some(TokKind::Sym("*")))))
        {
            let is_async = self.eat_kw("async");
            self.eat_kw("function");
            self.eat_sym("*");
            let f = self.parse_fn_decl(false, is_async, false, None, line)?;
            return Ok(Stmt::Var {
                is_const: true,
                name: f.name,
                ty: None,
                init: Some(Expr::Arrow {
                    is_async: f.is_async,
                    params: f.params,
                    ret_ty: f.ret_ty,
                    body: f.body,
                    line: f.line,
                }),
                line,
            });
        }
        if matches!(self.cur().kind, TokKind::Ident(_))
            && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym(":")))
            && matches!(
                self.peek(2).map(|t| &t.kind),
                Some(TokKind::Ident(k)) if matches!(k.as_str(), "for" | "while" | "do" | "switch")
            )
        {
            self.pos += 2;
            return self.parse_stmt();
        }
        if matches!(self.cur().kind, TokKind::Ident(_))
            && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym(":")))
            && matches!(self.peek(2).map(|t| &t.kind), Some(TokKind::Sym("{")))
        {
            self.pos += 2;
            return self.parse_stmt();
        }
        if self.check_sym("{") {
            return Ok(Stmt::Block(self.parse_block()?, line));
        }
        if self.eat_kw("const") || self.eat_kw("let") || self.eat_kw("var") {
            let is_const = matches!(self.toks.get(self.pos - 1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "const");
            if self.eat_sym("{") {
                let mut fields = Vec::new();
                while !self.is_eof() && !self.check_sym("}") {
                    let is_rest = self.eat_sym("...");
                    let key = if self.check_sym("[") {
                        self.skip_balanced("[", "]");
                        "_computed".to_owned()
                    } else {
                        match &self.cur().kind {
                            TokKind::Ident(s) | TokKind::Str(s) | TokKind::Num(s) => {
                                let s = s.clone();
                                self.pos += 1;
                                s
                            }
                            _ => self.expect_ident()?,
                        }
                    };
                    let binding = if !is_rest && self.eat_sym(":") {
                        if self.check_sym("{") {
                            self.skip_balanced("{", "}");
                            key
                        } else if self.check_sym("[") {
                            self.skip_balanced("[", "]");
                            key
                        } else {
                            self.expect_ident()?
                        }
                    } else {
                        key
                    };
                    let default = if !is_rest && self.eat_sym("=") {
                        Some(self.parse_assign_expr()?)
                    } else {
                        None
                    };
                    fields.push((binding, default));
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym("}")?;
                if self.eat_sym(":") {
                    let _ = self.collect_type_text_mode(true);
                }
                self.expect_sym("=")?;
                let source = self.parse_assign_expr()?;
                self.eat_sym(";");
                return Ok(Stmt::ObjectBinding(fields, source, line));
            }
            if self.eat_sym("[") {
                let mut names = Vec::new();
                while !self.is_eof() && !self.check_sym("]") {
                    if self.eat_sym(",") {
                        names.push((None, false));
                        continue;
                    }
                    let is_rest = self.eat_sym("...");
                    let nm = if self.check_sym("[") {
                        self.skip_balanced("[", "]");
                        "_nested".to_owned()
                    } else if self.check_sym("{") {
                        self.skip_balanced("{", "}");
                        "_nested".to_owned()
                    } else {
                        self.expect_ident()?
                    };
                    names.push((Some(nm), is_rest));
                    if self.eat_sym("=") {
                        let _ = self.parse_assign_expr()?;
                    }
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym("]")?;
                if self.eat_sym(":") {
                    let _ = self.collect_type_text_mode(true);
                }
                self.expect_sym("=")?;
                let source = self.parse_assign_expr()?;
                self.eat_sym(";");
                return Ok(Stmt::ArrayBinding(names, source, line));
            }
            let mut decls = Vec::new();
            loop {
                let name = if matches!(self.cur().kind, TokKind::Ident(_)) {
                    self.expect_ident()?
                } else {
                    return Err((line, "expected a binding name or object pattern".into()));
                };
                let _ = self.eat_sym("!");
                let ty = if self.eat_sym(":") {
                    Some(self.collect_type_text_mode(true))
                } else {
                    None
                };
                let init = if self.eat_sym("=") {
                    Some(self.parse_assign_expr()?)
                } else {
                    None
                };
                decls.push(Stmt::Var {
                    is_const,
                    name,
                    ty,
                    init,
                    line,
                });
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.eat_sym(";");
            if decls.len() == 1 {
                return Ok(decls.pop().expect("one decl"));
            }
            return Ok(Stmt::Decls(decls));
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
            self.eat_kw("while");
            self.expect_sym("(")?;
            let cond = self.parse_expr()?;
            self.expect_sym(")")?;
            self.eat_sym(";");
            return Ok(Stmt::DoWhile { body, cond, line });
        }
        if self.eat_kw("for") {
            return self.parse_for(line);
        }
        if self.eat_kw("switch") {
            return self.parse_switch(line);
        }
        if self.eat_kw("try") {
            let try_body = self.parse_block()?;
            let mut catch_var = None;
            let mut catch_body = Vec::new();
            if self.eat_kw("catch") {
                if self.eat_sym("(") {
                    if matches!(self.cur().kind, TokKind::Ident(_)) {
                        catch_var = Some(self.expect_ident()?);
                    }
                    if self.eat_sym(":") {
                        let _ = self.collect_type_text();
                    }
                    self.expect_sym(")")?;
                }
                catch_body = self.parse_block()?;
            }
            let finally_body = if self.eat_kw("finally") {
                self.parse_block()?
            } else {
                Vec::new()
            };
            return Ok(Stmt::Try {
                try_body,
                catch_var,
                catch_body,
                finally_body,
                line,
            });
        }
        if self.eat_kw("throw") {
            let e = self.parse_expr()?;
            self.eat_sym(";");
            return Ok(Stmt::Throw(e, line));
        }
        if self.eat_kw("return") {
            let e = if self.check_sym(";") || self.check_sym("}") || self.cur().line > line {
                None
            } else {
                Some(self.parse_expr()?)
            };
            self.eat_sym(";");
            return Ok(Stmt::Return(e, line));
        }
        if self.eat_kw("break") {
            if self.cur().line == line && matches!(self.cur().kind, TokKind::Ident(_)) {
                self.pos += 1;
            }
            self.eat_sym(";");
            return Ok(Stmt::Break(line));
        }
        if self.eat_kw("continue") {
            if self.cur().line == line && matches!(self.cur().kind, TokKind::Ident(_)) {
                self.pos += 1;
            }
            self.eat_sym(";");
            return Ok(Stmt::Continue(line));
        }
        let expr = self.parse_expr()?;
        self.eat_sym(";");
        Ok(Stmt::Expr(expr, line))
    }

    fn parse_for(&mut self, line: usize) -> Result<Stmt, (usize, String)> {
        self.eat_kw("await");
        self.expect_sym("(")?;
        // Check `for (const/let/var <ident|[...]|{...}> of|in iter)`.
        let saved = self.pos;
        if self.eat_kw("const") || self.eat_kw("let") || self.eat_kw("var") {
            let var = if self.check_sym("[") {
                self.skip_balanced("[", "]");
                Some("_destructured".to_owned())
            } else if self.check_sym("{") {
                self.skip_balanced("{", "}");
                Some("_destructured".to_owned())
            } else if let TokKind::Ident(v) = &self.cur().kind {
                let v = v.clone();
                self.pos += 1;
                Some(v)
            } else {
                None
            };
            if let Some(var) = var {
                if self.check_kw("of") || self.check_kw("in") {
                    let is_in = self.eat_kw("in");
                    if !is_in {
                        self.eat_kw("of");
                    }
                    let iter = self.parse_expr()?;
                    self.expect_sym(")")?;
                    let body = Box::new(self.parse_stmt()?);
                    return Ok(Stmt::ForEach {
                        is_in,
                        var,
                        iter,
                        body,
                        line,
                    });
                }
            }
        }
        self.pos = saved;

        let init = if self.eat_sym(";") {
            None
        } else if self.check_kw("const") || self.check_kw("let") || self.check_kw("var") {
            Some(Box::new(self.parse_stmt()?))
        } else {
            let e = self.parse_expr()?;
            while self.eat_sym(",") {
                let _ = self.parse_expr()?;
            }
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
            let first = self.parse_expr()?;
            while self.eat_sym(",") {
                let _ = self.parse_expr()?;
            }
            Some(first)
        };
        self.expect_sym(")")?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::For {
            init,
            cond,
            step,
            body,
            line,
        })
    }

    fn parse_switch(&mut self, line: usize) -> Result<Stmt, (usize, String)> {
        self.expect_sym("(")?;
        let expr = self.parse_expr()?;
        self.expect_sym(")")?;
        self.expect_sym("{")?;
        let mut cases = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            let case_expr = if self.eat_kw("case") {
                let e = self.parse_expr()?;
                self.expect_sym(":")?;
                Some(e)
            } else if self.eat_kw("default") {
                self.expect_sym(":")?;
                None
            } else {
                break;
            };
            let mut body = Vec::new();
            while !self.is_eof()
                && !self.check_sym("}")
                && !self.check_kw("case")
                && !self.check_kw("default")
            {
                body.push(self.parse_stmt()?);
            }
            cases.push(SwitchCase {
                expr: case_expr,
                body,
            });
        }
        self.expect_sym("}")?;
        Ok(Stmt::Switch {
            expr,
            cases,
            line,
        })
    }

    fn parse_expr(&mut self) -> Result<Expr, (usize, String)> {
        self.parse_assign_expr()
    }

    fn parse_assign_expr(&mut self) -> Result<Expr, (usize, String)> {
        // Check arrow function `(a: T, b: U): R => ...`.
        if self.looks_like_arrow() {
            return self.parse_arrow();
        }
        let lhs = self.parse_ternary()?;
        if let TokKind::Sym(op) = self.cur().kind {
            if matches!(
                op,
                "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=" | ">>>=" | "??=" | "||=" | "&&=" | "**="
            ) {
                let line = self.line();
                self.pos += 1;
                let rhs = self.parse_assign_expr()?;
                return Ok(Expr::Binary(op, Box::new(lhs), Box::new(rhs), line));
            }
        }
        Ok(lhs)
    }

    fn looks_like_arrow(&self) -> bool {
        let mut i = self.pos;
        if matches!(self.toks.get(i).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "async") {
            i += 1;
        }
        if matches!(self.toks.get(i).map(|t| &t.kind), Some(TokKind::Sym("<"))) {
            let mut angle = 0usize;
            let mut brace = 0usize;
            let mut paren = 0usize;
            let mut bracket = 0usize;
            while i < self.toks.len() {
                let close = Self::closing_angles(&self.toks[i].kind);
                if close > 0 && brace == 0 && paren == 0 && bracket == 0 {
                    if angle == 0 || close > angle {
                        return false;
                    }
                    angle -= close;
                    if angle == 0 {
                        i += 1;
                        break;
                    }
                    i += 1;
                    continue;
                }
                if close > 0 {
                    angle = angle.saturating_sub(close);
                    i += 1;
                    continue;
                }
                match &self.toks[i].kind {
                    TokKind::Sym("<") => angle += 1,
                    TokKind::Sym("(") => paren += 1,
                    TokKind::Sym(")") => paren = paren.saturating_sub(1),
                    TokKind::Sym("[") => bracket += 1,
                    TokKind::Sym("]") => bracket = bracket.saturating_sub(1),
                    TokKind::Sym("{") => brace += 1,
                    TokKind::Sym("}") => {
                        if brace == 0 {
                            return false;
                        }
                        brace -= 1;
                    }
                    TokKind::Sym(";") if brace == 0 => return false,
                    TokKind::Eof => return false,
                    _ => {}
                }
                i += 1;
            }
        }
        if matches!(self.toks.get(i).map(|t| &t.kind), Some(TokKind::Ident(_)))
            && matches!(self.toks.get(i + 1).map(|t| &t.kind), Some(TokKind::Sym("=>")))
        {
            return true;
        }
        if !matches!(self.toks.get(i).map(|t| &t.kind), Some(TokKind::Sym("("))) {
            return false;
        }
        let mut depth = 0usize;
        while i < self.toks.len() {
            match &self.toks[i].kind {
                TokKind::Sym("(") => depth += 1,
                TokKind::Sym(")") => {
                    depth -= 1;
                    if depth == 0 {
                        let next = self.toks.get(i + 1).map(|t| &t.kind);
                        if matches!(next, Some(TokKind::Sym("=>"))) {
                            return true;
                        }
                        if matches!(next, Some(TokKind::Sym(":"))) {
                            // Scan return type (tracking nested braces/brackets/parens) to `=>`.
                            let mut j = i + 2;
                            let mut nested = 0usize;
                            while j < self.toks.len() {
                                let close = Self::closing_angles(&self.toks[j].kind);
                                if close > 0 && nested > 0 {
                                    nested = nested.saturating_sub(close);
                                    j += 1;
                                    continue;
                                }
                                match &self.toks[j].kind {
                                    TokKind::Sym("{" | "(" | "[" | "<") => nested += 1,
                                    TokKind::Sym("}" | ")" | "]") if nested == 0 => return false,
                                    TokKind::Sym("}" | ")" | "]") => nested = nested.saturating_sub(1),
                                    TokKind::Sym("=>") if nested == 0 => return true,
                                    TokKind::Sym(";" | "," | "=" | "?") | TokKind::Eof if nested == 0 => return false,
                                    TokKind::Eof => return false,
                                    _ => {}
                                }
                                j += 1;
                            }
                        }
                        return false;
                    }
                }
                TokKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn parse_arrow(&mut self) -> Result<Expr, (usize, String)> {
        let line = self.line();
        let is_async = self.eat_kw("async");
        if self.check_sym("<") {
            self.skip_angle_type_args();
        }
        let params = if self.check_sym("(") {
            self.parse_params()?
        } else {
            let name = self.expect_ident()?;
            vec![Param {
                name,
                ty: None,
                optional: false,
                is_rest: false,
                default: None,
            }]
        };
        let ret_ty = if self.eat_sym(":") {
            Some(self.collect_type_text_opts(true, false, true))
        } else {
            None
        };
        self.expect_sym("=>")?;
        let body = if self.check_sym("{") {
            self.parse_block()?
        } else {
            vec![Stmt::Return(Some(self.parse_assign_expr()?), line)]
        };
        Ok(Expr::Arrow {
            is_async,
            params,
            ret_ty,
            body,
            line,
        })
    }

    fn parse_ternary(&mut self) -> Result<Expr, (usize, String)> {
        let cond = self.parse_binop(0)?;
        if self.eat_sym("?") {
            let line = self.line();
            let t = self.parse_assign_expr()?;
            self.expect_sym(":")?;
            let f = self.parse_assign_expr()?;
            return Ok(Expr::Ternary(Box::new(cond), Box::new(t), Box::new(f), line));
        }
        Ok(cond)
    }

    fn parse_binop(&mut self, min_prec: u8) -> Result<Expr, (usize, String)> {
        let mut lhs = self.parse_unary()?;
        loop {
            if self.eat_kw("satisfies") {
                self.collect_type_text_for(true, true);
                continue;
            }
            if self.eat_kw("as") {
                let line = self.line();
                let ty = self.collect_type_text_for(true, true);
                lhs = Expr::As(Box::new(lhs), ty, line);
                continue;
            }
            if self.check_kw("in") || self.check_kw("instanceof") {
                let op = if self.eat_kw("in") { "in" } else { self.eat_kw("instanceof"); "instanceof" };
                let line = self.line();
                let rhs = self.parse_binop(9)?;
                lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs), line);
                continue;
            }
            let Some((op, prec)) = self.peek_binop() else {
                break;
            };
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
            "??" => 1,
            "||" => 2,
            "&&" => 3,
            "|" => 4,
            "^" => 5,
            "&" => 6,
            "===" | "!==" | "==" | "!=" => 7,
            "<" | "<=" | ">" | ">=" => 8,
            "<<" | ">>" | ">>>" => 9,
            "+" | "-" => 10,
            "*" | "/" | "%" => 11,
            "**" => 12,
            _ => return None,
        };
        Some((s, prec))
    }

    fn parse_unary(&mut self) -> Result<Expr, (usize, String)> {
        let line = self.line();
        if self.eat_kw("new") {
            if self.eat_sym(".") {
                let meta = self.expect_ident()?;
                return self.parse_postfix_from(Expr::Ident(format!("new_{meta}"), line));
            }
            let callee = self.parse_primary()?;
            let type_args = if self.check_sym("<") {
                self.parse_type_args()
            } else {
                Vec::new()
            };
            let args = if self.check_sym("(") {
                self.parse_call_args()?
            } else {
                Vec::new()
            };
            let expr = Expr::New(Box::new(callee), type_args, args, line);
            return self.parse_postfix_from(expr);
        }
        for kw in ["typeof", "await", "void", "delete"] {
            if self.eat_kw(kw) {
                let op = match kw {
                    "typeof" => "typeof",
                    "await" => "await",
                    "delete" => "delete",
                    _ => "void",
                };
                return Ok(Expr::Unary(op, Box::new(self.parse_unary()?), line));
            }
        }
        for (sym, op) in [
            ("++", "++pre"),
            ("--", "--pre"),
            ("-", "-"),
            ("+", "+"),
            ("!", "!"),
            ("~", "~"),
        ] {
            if self.eat_sym(sym) {
                return Ok(Expr::Unary(op, Box::new(self.parse_unary()?), line));
            }
        }
        self.parse_postfix()
    }

    fn looks_like_generic_call(&self) -> bool {
        let mut angle = 0usize;
        let mut paren = 0usize;
        let mut bracket = 0usize;
        let mut brace = 0usize;
        let mut i = self.pos;
        while i < self.toks.len() {
            let close = Self::closing_angles(&self.toks[i].kind);
            if close > 0 && paren == 0 && bracket == 0 && brace == 0 {
                if angle == 0 || close > angle {
                    return false;
                }
                angle -= close;
                if angle == 0 {
                    return matches!(self.toks.get(i + 1).map(|t| &t.kind), Some(TokKind::Sym("(")));
                }
                i += 1;
                continue;
            }
            if close > 0 {
                angle = angle.saturating_sub(close);
                i += 1;
                continue;
            }
            match &self.toks[i].kind {
                TokKind::Sym("<") => angle += 1,
                TokKind::Sym("(") => paren += 1,
                TokKind::Sym(")") => {
                    if paren == 0 {
                        return false;
                    }
                    paren -= 1;
                }
                TokKind::Sym("[") => bracket += 1,
                TokKind::Sym("]") => {
                    if bracket == 0 {
                        return false;
                    }
                    bracket -= 1;
                }
                TokKind::Sym("{") => brace += 1,
                TokKind::Sym("}") => {
                    if brace == 0 {
                        return false;
                    }
                    brace -= 1;
                }
                TokKind::Sym(";") if brace == 0 => return false,
                TokKind::Sym(
                    "&&" | "||" | "===" | "!==" | "==" | "!=" | "<=" | ">=" | "+=" | "-=" | "*="
                    | "/=",
                ) if brace == 0 && paren == 0 && bracket == 0 => return false,
                TokKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn parse_call_args(&mut self) -> Result<Vec<Expr>, (usize, String)> {
        self.expect_sym("(")?;
        let mut args = Vec::new();
        while !self.is_eof() && !self.check_sym(")") {
            self.eat_sym("...");
            args.push(self.parse_assign_expr()?);
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(")")?;
        Ok(args)
    }

    fn parse_postfix(&mut self) -> Result<Expr, (usize, String)> {
        let expr = self.parse_primary()?;
        self.parse_postfix_from(expr)
    }

    fn parse_postfix_from(&mut self, mut expr: Expr) -> Result<Expr, (usize, String)> {
        loop {
            let line = self.line();
            if self.check_sym("<") && self.looks_like_generic_call() {
                self.skip_angle_type_args();
                if self.check_sym("(") {
                    let args = self.parse_call_args()?;
                    expr = Expr::Call(Box::new(expr), args, false, line);
                    continue;
                }
            }
            if self.eat_sym("(") {
                self.pos -= 1;
                let args = self.parse_call_args()?;
                expr = Expr::Call(Box::new(expr), args, false, line);
                continue;
            }
            if self.eat_sym("[") {
                let idx = self.parse_expr()?;
                self.expect_sym("]")?;
                expr = Expr::Index(Box::new(expr), Box::new(idx), false, line);
                continue;
            }
            if self.eat_sym("?.") {
                if self.check_sym("(") {
                    let args = self.parse_call_args()?;
                    expr = Expr::Call(Box::new(expr), args, true, line);
                    continue;
                }
                if self.eat_sym("[") {
                    let idx = self.parse_expr()?;
                    self.expect_sym("]")?;
                    expr = Expr::Index(Box::new(expr), Box::new(idx), true, line);
                    continue;
                }
                let field = self.expect_ident()?;
                expr = Expr::Member {
                    base: Box::new(expr),
                    field,
                    optional: true,
                    line,
                };
                continue;
            }
            if self.eat_sym(".") {
                let field = self.expect_ident()?;
                expr = Expr::Member {
                    base: Box::new(expr),
                    field,
                    optional: false,
                    line,
                };
                continue;
            }
            if let TokKind::Template(parts) = self.cur().kind.clone() {
                self.pos += 1;
                expr = Expr::Call(Box::new(expr), vec![Expr::Template(parts, line)], false, line);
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
            if self.eat_sym("!") {
                expr = Expr::Postfix("!nonnull", Box::new(expr), line);
                continue;
            }
            break;
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, (usize, String)> {
        let line = self.line();
        if self.eat_sym("(") {
            let mut e = self.parse_expr()?;
            while self.eat_sym(",") {
                let rhs = self.parse_expr()?;
                e = Expr::Binary(",", Box::new(e), Box::new(rhs), line);
            }
            self.expect_sym(")")?;
            return Ok(e);
        }
        if self.eat_sym("[") {
            let mut elems = Vec::new();
            while !self.is_eof() && !self.check_sym("]") {
                if self.eat_sym(",") {
                    elems.push(Expr::Undefined(line));
                    continue;
                }
                self.eat_sym("...");
                elems.push(self.parse_assign_expr()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym("]")?;
            return Ok(Expr::Array(elems, line));
        }
        if self.eat_kw("class") {
            let preset = if matches!(self.cur().kind, TokKind::Ident(_)) {
                None
            } else {
                Some("_AnonClass".to_owned())
            };
            let _ = self.parse_class(false, preset, line)?;
            return Ok(Expr::Ident("_AnonClass".to_owned(), line));
        }
        if self.eat_kw("function") {
            self.eat_sym("*");
            if matches!(self.cur().kind, TokKind::Ident(_)) {
                self.pos += 1;
            }
            if self.check_sym("<") {
                self.skip_angle_type_args();
            }
            let params = self.parse_params()?;
            let ret_ty = if self.eat_sym(":") {
                Some(self.collect_type_text_mode(self.is_object_type_before_body()))
            } else {
                None
            };
            let body = self.parse_block()?;
            return Ok(Expr::Arrow {
                is_async: false,
                params,
                ret_ty,
                body,
                line,
            });
        }
        if self.check_kw("async")
            && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(k)) if k == "function")
        {
            self.pos += 2;
            self.eat_sym("*");
            if matches!(self.cur().kind, TokKind::Ident(_)) {
                self.pos += 1;
            }
            if self.check_sym("<") {
                self.skip_angle_type_args();
            }
            let params = self.parse_params()?;
            let ret_ty = if self.eat_sym(":") {
                Some(self.collect_type_text_mode(self.is_object_type_before_body()))
            } else {
                None
            };
            let body = self.parse_block()?;
            return Ok(Expr::Arrow {
                is_async: true,
                params,
                ret_ty,
                body,
                line,
            });
        }
        if self.eat_sym("{") {
            let mut props = Vec::new();
            while !self.is_eof() && !self.check_sym("}") {
                if self.eat_sym("...") {
                    let spread = self.parse_assign_expr()?;
                    props.push(("...".to_owned(), spread));
                    if !self.eat_sym(",") {
                        break;
                    }
                    continue;
                }
                let is_async_m = self.check_kw("async")
                    && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_) | TokKind::Str(_) | TokKind::Num(_) | TokKind::Sym("[")));
                let is_acc_m = !is_async_m
                    && (self.check_kw("get") || self.check_kw("set"))
                    && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_) | TokKind::Str(_) | TokKind::Num(_) | TokKind::Sym("[")));
                if is_async_m || is_acc_m {
                    self.pos += 1;
                }
                let key = if self.eat_sym("[") {
                    let _ = self.parse_assign_expr()?;
                    self.expect_sym("]")?;
                    "_computed".to_owned()
                } else {
                    match &self.cur().kind {
                        TokKind::Ident(s) | TokKind::Str(s) | TokKind::Num(s) => {
                            let s = s.clone();
                            self.pos += 1;
                            s
                        }
                        _ => break,
                    }
                };
                let val = if self.eat_sym(":") {
                    self.parse_assign_expr()?
                } else if self.check_sym("(") || self.check_sym("<") {
                    if self.check_sym("<") {
                        self.skip_angle_type_args();
                    }
                    let params = self.parse_params()?;
                    let ret_ty = if self.eat_sym(":") {
                        Some(self.collect_type_text_mode(self.is_object_type_before_body()))
                    } else {
                        None
                    };
                    let body = self.parse_block()?;
                    Expr::Arrow {
                        is_async: is_async_m,
                        params,
                        ret_ty,
                        body,
                        line,
                    }
                } else {
                    Expr::Ident(key.clone(), line)
                };
                props.push((key, val));
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym("}")?;
            return Ok(Expr::Object(props, line));
        }
        match self.cur().kind.clone() {
            TokKind::Num(s) => {
                self.pos += 1;
                Ok(Expr::Num(s, line))
            }
            TokKind::Str(s) => {
                self.pos += 1;
                Ok(Expr::Str(s, line))
            }
            TokKind::Template(parts) => {
                self.pos += 1;
                Ok(Expr::Template(parts, line))
            }
            TokKind::Regex(s) => {
                self.pos += 1;
                Ok(Expr::Regex(s, line))
            }
            TokKind::Ident(ref s) if s == "true" => {
                self.pos += 1;
                Ok(Expr::Bool(true, line))
            }
            TokKind::Ident(ref s) if s == "false" => {
                self.pos += 1;
                Ok(Expr::Bool(false, line))
            }
            TokKind::Ident(ref s) if s == "null" || s == "undefined" => {
                self.pos += 1;
                Ok(if s == "null" { Expr::Null(line) } else { Expr::Undefined(line) })
            }
            TokKind::Ident(s) => {
                self.pos += 1;
                Ok(Expr::Ident(s, line))
            }
            other => Err((line, format!("expected TS expression, got {other:?}"))),
        }
    }
}

type UnionVariant = (String, Vec<(String, String)>);

fn parse_discriminated_union(rhs: &str) -> (Option<String>, Vec<UnionVariant>) {
    if !rhs.contains('|') || !rhs.contains('{') {
        return (None, Vec::new());
    }
    let mut variants = Vec::new();
    let mut tag_field = None;
    for part in rhs.split('|') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let Some(inner) = p.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
            return (None, Vec::new());
        };
        let mut tag = None;
        let mut fields = Vec::new();
        for member in inner.split(';') {
            let m = member.trim();
            if m.is_empty() {
                continue;
            }
            let Some((k, v)) = m.split_once(':') else {
                continue;
            };
            let k = k.trim().trim_end_matches('?').to_owned();
            let v = v.trim();
            if matches!(k.as_str(), "kind" | "tag" | "type") && v.starts_with('"') && v.ends_with('"') {
                tag_field.get_or_insert_with(|| k.clone());
                tag = Some(v.trim_matches('"').to_owned());
            } else {
                fields.push((k, v.to_owned()));
            }
        }
        let Some(t) = tag else {
            return (None, Vec::new());
        };
        variants.push((t, fields));
    }
    (tag_field, variants)
}

fn infer_ts_init_type(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Num(s, _) => Some(if s.ends_with('n') { "bigint" } else { "number" }.to_owned()),
        Expr::Str(..) | Expr::Template(..) => Some("string".to_owned()),
        Expr::Bool(..) => Some("boolean".to_owned()),
        Expr::New(callee, targs, _, _) => {
            let Expr::Ident(name, _) = callee.as_ref() else {
                return None;
            };
            if targs.is_empty() {
                Some(name.clone())
            } else {
                Some(format!("{name}<{}>", targs.join(", ")))
            }
        }
        Expr::As(_, ty, _) => Some(ty.clone()),
        _ => None,
    }
}

/// Parse an interpolation with the same precedence as a normal TS expression.
pub(super) fn template_expression(src: &str) -> Result<Expr, (usize, String)> {
    let lexed = super::lex::tokenize(src)?;
    let mut p = Parser { toks: &lexed.tokens, pos: 0 };
    let expr = p.parse_assign_expr()?;
    if !p.is_eof() {
        return Err((p.line(), "unexpected template expression suffix".into()));
    }
    Ok(expr)
}
