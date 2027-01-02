//! Recursive-descent + Pratt parser for Blood source files.

use crate::blood::ast::{
    Attr, BloodFile, ConstDecl, EnumDecl, Expr, FieldDecl, FnDecl, ImplDecl, Import, Item, MatchArm, Param,
    Pattern, Stmt, StructDecl, TestDecl, TypeExpr, VariantDecl,
};
use crate::blood::lex::{TokKind, Token};

type ParseErr = (usize, String);
type CallArg = (bool, bool, Expr);

fn standard_container(expr:&Expr)->Option<&str>{
    let name=match expr{
        Expr::Ident(name,_)=>name,
        Expr::Field(base,name,_) if matches!(base.as_ref(),Expr::Ident(root,_) if root=="std")=>name,
        _=>return None,
    };
    matches!(name.as_str(), "Option" | "Result").then_some(name)
}

fn variant_field(path: &[String]) -> Option<(&str, &'static str)> {
    let path = match path {
        [root, owner, variant] if root == "std" => (owner, variant),
        [owner, variant] => (owner, variant),
        _ => return None,
    };
    match (path.0.as_str(), path.1.as_str()) {
        ("Result", "Ok") | ("Option", "Some") => Some((path.1, "value")),
        ("Result", "Err") => Some((path.1, "error")),
        _ => None,
    }
}

struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
    pending_symbol: Option<&'static str>,
    loop_params: Vec<(String, TypeExpr)>,
    in_let_rhs: bool,
}

/// Parses a Blood token stream into a `BloodFile`.
pub fn parse(toks: &[Token]) -> Result<BloodFile, (usize, String)> {
    let mut p = Parser {
        toks,
        pos: 0,
        pending_symbol: None,
        loop_params: Vec::new(),
        in_let_rhs: false,
    };
    let mut file = BloodFile {
        uses_workers: may_start_worker(toks),
        ..BloodFile::default()
    };
    while !p.is_eof() {
        if p.eat_sym(";") {
            continue;
        }
        if p.eat_kw("namespace") {
            let mut segs = vec![p.expect_ident()?];
            while p.eat_sym(".") {
                segs.push(p.expect_ident()?);
            }
            p.eat_sym(";");
            file.namespace = Some(segs);
            continue;
        }
        file.items.push(p.parse_item()?);
    }
    Ok(file)
}

/// Only a literal top-level grant authorizes a pool provider. Unknown
/// manifest syntax or duplicate grant fields cannot confer authority.
pub(super) fn scheduler_grants(src:&str)->Option<(bool,bool)> {
    let tokens=super::lex::tokenize(src).ok()?;
    let mut p=Parser{toks:&tokens.tokens,pos:0,pending_symbol:None,loop_params:Vec::new(),in_let_rhs:false};
    if !p.eat_kw("Package"){return None}
    let Expr::StructLit{fields,base:None,..}=p.parse_struct_lit(vec!["Package".into()],1).ok()? else{return None};
    if !p.is_eof(){return None}
    let grant=|key:&str|{
        let mut values=fields.iter().filter_map(|(name,value)|(name==key).then_some(value));
        let Some(Expr::Array(items,_))=values.next() else{return false};
        values.next().is_none() && items.iter().any(|e|matches!(e,Expr::DotVariant{name,args:None,..} if name=="Scheduler"))
    };
    Some((grant("caps"),grant("test_caps")))
}

// Keep the obligation if a callee, callback or interpolated expression
// may start a worker. String contents and comments are not executable.
fn may_start_worker(tokens: &[Token]) -> bool {
    tokens.iter().any(|token| match &token.kind {
        TokKind::Ident(name) => matches!(name.as_str(),
            "spawn" | "async" | "await" | "parallel" | "fiber" | "fibers"
            | "worker" | "workers" | "thread" | "threads" | "task" | "tasks")
            || name.starts_with("fiber_"),
        TokKind::Format(parts, _) => parts.iter().any(|(_, expr)| may_start_worker(expr)),
        _ => false,
    })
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

    // In type position a closing angle may abut another angle or
    // assignment. Preserve the suffix as the next symbol only when
    // consuming a type delimiter, leaving expression operators intact.
    fn symbol(&self) -> Option<&'static str> {
        self.pending_symbol.or_else(|| match self.cur().kind {
            TokKind::Sym(s) => Some(s),
            _ => None,
        })
    }

    fn check_sym(&self, s: &str) -> bool {
        self.symbol()
            .is_some_and(|symbol| symbol == s || s == ">" && symbol.starts_with('>'))
    }

    fn eat_sym(&mut self, s: &str) -> bool {
        let Some(rest) = self.symbol().and_then(|sym| sym.strip_prefix(s)) else { return false };
        if !rest.is_empty() && s != ">" { return false; }
        if self.pending_symbol.is_none() { self.pos += 1; }
        self.pending_symbol = (!rest.is_empty()).then_some(rest);
        true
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
                let s = s.strip_prefix("r#").unwrap_or(s).to_owned();
                self.pos += 1;
                Ok(s)
            }
            other => Err((self.line(), format!("expected identifier, got {other:?}"))),
        }
    }

    fn parse_attrs(&mut self) -> Result<Vec<Attr>, (usize, String)> {
        let mut attrs = Vec::new();
        loop {
            if self.eat_sym("@") {
                let name = self.expect_ident()?;
                let mut args = Vec::new();
                if self.eat_sym("(") {
                    let mut depth = 1usize;
                    let mut cur_arg = String::new();
                    while !self.is_eof() && depth > 0 {
                        if self.check_sym("(") {
                            depth += 1;
                            cur_arg.push('(');
                            self.pos += 1;
                        } else if self.check_sym(")") {
                            depth -= 1;
                            self.pos += 1;
                            if depth == 0 {
                                let t = cur_arg.trim();
                                if !t.is_empty() {
                                    args.push(t.to_owned());
                                }
                                break;
                            }
                            cur_arg.push(')');
                        } else if depth == 1 && self.eat_sym(",") {
                            let t = cur_arg.trim();
                            if !t.is_empty() {
                                args.push(t.to_owned());
                            }
                            cur_arg.clear();
                        } else {
                            match &self.cur().kind {
                                TokKind::Ident(s) | TokKind::Int(s) | TokKind::Float(s) | TokKind::Char(s) => {
                                    cur_arg.push_str(s);
                                }
                                TokKind::Str(s) => cur_arg.push_str(s),
                                TokKind::Format(..)=>return Err((self.line(),"interpolated attribute".into())),
                                TokKind::Sym(s) => cur_arg.push_str(s),
                                TokKind::Bytes(v) => cur_arg.push_str(&format!("{v:?}")),
                                TokKind::Eof => break,
                            }
                            self.pos += 1;
                        }
                    }
                }
                attrs.push(Attr { name, args });
            } else if self.eat_sym("#") {
                let _ = self.eat_sym("!");
                if self.eat_sym("[") {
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
                }
                attrs.push(Attr {
                    name: "attr".to_owned(),
                    args: Vec::new(),
                });
            } else {
                break;
            }
        }
        Ok(attrs)
    }

    fn eat_visibility(&mut self) -> bool {
        if self.eat_kw("pub") {
            if self.eat_sym("(") {
                let mut depth = 1usize;
                while !self.is_eof() && depth > 0 {
                    if self.eat_sym("(") {
                        depth += 1;
                    } else if self.eat_sym(")") {
                        depth -= 1;
                    } else {
                        self.pos += 1;
                    }
                }
            }
            true
        } else {
            self.eat_kw("priv");
            false
        }
    }

    fn skip_where_clause(&mut self) {
        if !self.eat_kw("where") {
            return;
        }
        while !self.is_eof() && !self.check_sym("{") && !self.check_sym(";") {
            self.pos += 1;
        }
    }

    fn import_tree(&mut self, mut path: Vec<String>, targets: &mut Vec<Import>) -> Result<(), ParseErr> {
        loop {
            if self.eat_sym("{") {
                loop {
                    self.import_tree(path.clone(), targets)?;
                    if !self.eat_sym(",") || self.check_sym("}") { break; }
                }
                return self.expect_sym("}");
            }
            if self.eat_sym("*") {
                path.push("*".to_owned());
                targets.push(Import { path, alias: None });
                return Ok(());
            }
            path.push(self.expect_ident()?);
            if !(self.eat_sym(".") || self.eat_sym("::")) { break; }
        }
        let alias = if self.eat_kw("as") { Some(self.expect_ident()?) } else { None };
        targets.push(Import { path, alias });
        Ok(())
    }

    fn parse_methods(&mut self) -> Result<Vec<FnDecl>, ParseErr> {
            self.expect_sym("{")?;
            let mut methods = Vec::new();
            while !self.is_eof() && !self.check_sym("}") {
                if self.eat_sym(";") {
                    continue;
                }
                let mattrs = self.parse_attrs()?;
                let mline = self.line();
                let mpub = self.eat_visibility();
                if self.eat_kw("fn") {
                    methods.push(self.parse_fn(mattrs, mpub, mline)?);
                } else {
                    return Err((mline, "expected trait or impl method".into()));
                }
            }
            self.expect_sym("}")?;
        Ok(methods)
    }

    fn parse_item(&mut self) -> Result<Item, (usize, String)> {
        let mut attrs = self.parse_attrs()?;
        let line = self.line();
        let is_pub = self.eat_visibility();

        if self.eat_kw("linear") && self.eat_kw("struct") {
            attrs.push(Attr { name: "linear".into(), args: Vec::new() });
            return Ok(Item::Struct(self.parse_struct(attrs, is_pub, line)?));
        }
        if self.eat_kw("struct") {
            return Ok(Item::Struct(self.parse_struct(attrs, is_pub, line)?));
        }
        if self.eat_kw("enum") {
            return Ok(Item::Enum(self.parse_enum(attrs, is_pub, line)?));
        }
        if self.eat_kw("fn") {
            return Ok(Item::Fn(self.parse_fn(attrs, is_pub, line)?));
        }
        if self.eat_kw("const") {
            let name = self.parse_dotted_name()?;
            self.expect_sym(":")?;
            let ty = self.parse_type()?;
            self.expect_sym("=")?;
            let value = self.parse_expr(true)?;
            self.eat_sym(";");
            return Ok(Item::Const(ConstDecl {
                is_pub,
                name,
                ty,
                value,
                line,
            }));
        }
        if self.eat_kw("use") || self.eat_kw("import") {
            let mut targets = Vec::new();
            self.import_tree(Vec::new(), &mut targets)?;
            self.eat_sym(";");
            return Ok(Item::Use { is_pub, targets, line });
        }
        let generated = self.eat_kw("prop");
        if generated || self.eat_kw("test") {
            let name = self.parse_test_name()?;
            let seed = if self.eat_sym("(") {
                let seed = self.expect_ident()?;
                self.expect_sym(":")?;
                if !self.eat_kw("u64") {
                    return Err((line, "expected a u64 test seed".into()));
                }
                self.expect_sym(")")?;
                Some(seed)
            } else { None };
            let needs = self.parse_cap_clause("needs")?;
            let body = self.parse_block()?;
            return Ok(Item::Test(TestDecl {
                campaign: generated.then_some(attrs),
                seed,
                name,
                needs,
                body,
                line,
            }));
        }
        if self.eat_kw("property") {
            let name = self.parse_test_name()?;
            let needs = self.parse_cap_clause("needs")?;
            let body = self.parse_block()?;
            return Ok(Item::Property(TestDecl {
                campaign: None,
                seed: None,
                name,
                needs,
                body,
                line,
            }));
        }
        if self.eat_kw("trait") {
            let name = self.expect_ident()?;
            let generics = self.parse_generics()?;
            let methods = self.parse_methods()?;
            return Ok(Item::Trait {
                is_pub,
                name,
                generics,
                methods,
                line,
            });
        }
        if self.eat_kw("impl") {
            let generics = self.parse_generics()?;
            let first = self.parse_type()?;
            let (trait_name, trait_args, target) = if self.eat_kw("for") {
                let TypeExpr::Path { segments, args } = first else {
                    return Err((line, "expected named trait".into()));
                };
                (Some(segments.join(".")), args, self.parse_type()?)
            } else {
                (None, Vec::new(), first)
            };
            self.skip_where_clause();
            let methods = self.parse_methods()?;
            return Ok(Item::Impl(ImplDecl {
                generics,
                trait_args,
                trait_name,
                target,
                methods,
                line,
            }));
        }

        if self.eat_kw("layer") {
            return Ok(Item::Layer(self.parse_layer(attrs, is_pub, line)?));
        }
        let is_shareable = self.eat_kw("shareable");
        if self.eat_kw("service") {
            let name = self.parse_dotted_name()?;
            let methods = self.parse_service_methods()?;
            return Ok(Item::Service(crate::blood::ast::ServiceDecl {
                is_pub,
                is_shareable,
                name,
                methods,
                line,
            }));
        }
        if is_shareable {
            let kind = "shareable".to_owned();
            let name = if let TokKind::Ident(s) = &self.cur().kind { s.clone() } else { String::new() };
            let raw = self.skip_item_tail();
            return Ok(Item::Unsupported { kind, name, raw, line, is_trusted: false });
        }

        // Preserve unsupported items (`extern`, `handler`, `unsafe`, `comptime`, `type`) honestly.
        let kind = match &self.cur().kind {
            TokKind::Ident(s) => {
                let s = s.clone();
                self.pos += 1;
                s
            }
            other => {
                return Err((
                    line,
                    format!("expected top-level item, got {other:?}"),
                ));
            }
        };
        let is_trusted = matches!(kind.as_str(), "extern" | "unsafe");
        let name = if let TokKind::Ident(s) = &self.cur().kind {
            s.clone()
        } else {
            String::new()
        };
        let raw = self.skip_item_tail();
        Ok(Item::Unsupported {
            kind,
            name,
            raw,
            line,
            is_trusted,
        })
    }

    fn parse_service_methods(&mut self) -> Result<Vec<FnDecl>, ParseErr> {
        self.expect_sym("{")?;
        let mut methods = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            if self.eat_sym(";") {
                continue;
            }
            let mattrs = self.parse_attrs()?;
            let mline = self.line();
            let mpub = self.eat_visibility();
            if self.eat_kw("fn") {
                methods.push(self.parse_fn(mattrs, mpub, mline)?);
            } else {
                return Err((mline, "expected service method".into()));
            }
        }
        self.expect_sym("}")?;
        Ok(methods)
    }

    fn parse_layer(
        &mut self,
        attrs: Vec<Attr>,
        is_pub: bool,
        line: usize,
    ) -> Result<crate::blood::ast::LayerDecl, ParseErr> {
        let name = self.parse_dotted_name()?;
        let params = if self.check_sym("(") {
            let mut dummy_generics = Vec::new();
            self.parse_params(line, &mut dummy_generics)?
        } else {
            Vec::new()
        };
        let mut provides = Vec::new();
        if self.eat_sym(":") {
            while !self.is_eof() && !self.check_sym("{") && !self.check_kw("needs") && !self.check_kw("fails") {
                provides.push(self.parse_dotted_name()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
        }
        let needs = self.parse_cap_clause("needs")?;
        let fails = self.parse_cap_clause("fails")?;
        self.expect_sym("{")?;
        let mut setup = Vec::new();
        let mut methods = Vec::new();
        let mut has_rest = false;
        while !self.is_eof() && !self.check_sym("}") {
            if self.eat_sym(";") {
                continue;
            }
            if self.eat_sym("..") {
                has_rest = true;
                self.eat_sym(",");
                self.eat_sym(";");
                continue;
            }
            if self.check_kw("let") || self.check_kw("defer") || self.check_kw("errdefer") {
                setup.push(self.parse_stmt()?);
                continue;
            }
            let mattrs = self.parse_attrs()?;
            let mline = self.line();
            let mpub = self.eat_visibility();
            if self.eat_kw("fn") {
                methods.push(self.parse_fn(mattrs, mpub, mline)?);
            } else {
                return Err((mline, "expected layer method or `..`".into()));
            }
        }
        self.expect_sym("}")?;
        Ok(crate::blood::ast::LayerDecl {
            attrs,
            is_pub,
            name,
            params,
            provides,
            needs,
            fails,
            setup,
            methods,
            has_rest,
            line,
        })
    }

    fn parse_test_name(&mut self) -> Result<String, (usize, String)> {
        match &self.cur().kind {
            TokKind::Str(s) | TokKind::Ident(s) => {
                let s = s.clone();
                self.pos += 1;
                Ok(s)
            }
            other => Err((self.line(), format!("expected test name, got {other:?}"))),
        }
    }

    fn skip_item_tail(&mut self) -> String {
        let mut out = String::new();
        let mut depth = 0usize;
        while !self.is_eof() {
            if self.check_sym("{") {
                depth += 1;
                out.push('{');
                self.pos += 1;
                continue;
            }
            if self.check_sym("}") {
                if depth == 0
                    && !self.check_sym("{")
                    && !matches!(&self.cur().kind, TokKind::Ident(s) if matches!(s.as_str(), "fails" | "needs"))
                {
                    break;
                }
                depth -= 1;
                out.push('}');
                self.pos += 1;
                if depth == 0
                    && !self.check_sym("{")
                    && !matches!(&self.cur().kind, TokKind::Ident(s) if matches!(s.as_str(), "fails" | "needs"))
                {
                    break;
                }
                continue;
            }
            if depth == 0 && self.eat_sym(";") {
                break;
            }
            match &self.cur().kind {
                TokKind::Ident(s) | TokKind::Int(s) | TokKind::Float(s) | TokKind::Char(s) => {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(s);
                }
                TokKind::Str(s) => {
                    out.push_str(&format!(" \"{s}\""));
                }
                TokKind::Format(items,tail) => out.push_str(&format!("{items:?}{tail}")),
                TokKind::Bytes(v) => out.push_str(&format!("{v:?}")),
                TokKind::Sym(s) => out.push_str(s),
                TokKind::Eof => break,
            }
            self.pos += 1;
        }
        out
    }

    fn parse_bound(&mut self) -> Result<String, ParseErr> {
        let path = self.parse_dotted_name()?;
        let mut name = match path.as_str() {
            "std.Shareable" => "Sync",
            "std.Portable" => "Send",
            _ => path.strip_prefix("std.").unwrap_or(&path),
        }
        .to_owned();
        if self.eat_sym("<") {
            let mut args = vec![self.parse_bound()?];
            while self.eat_sym(",") {
                args.push(self.parse_bound()?);
            }
            self.expect_sym(">")?;
            name = format!("{name}<{}>", args.join(", "));
        }
        Ok(name)
    }

    fn parse_generics(&mut self) -> Result<Vec<String>, (usize, String)> {
        let mut out = Vec::new();
        if !self.eat_sym("<") {
            return Ok(out);
        }
        while !self.is_eof() && !self.check_sym(">") {
            let mut param = self.expect_ident()?;
            if self.eat_sym(":") {
                let mut bounds = vec![self.parse_bound()?];
                while self.eat_sym("+") {
                    bounds.push(self.parse_bound()?);
                }
                param.push_str(": ");
                param.push_str(&bounds.join(" + "));
            }
            out.push(param);
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(">")?;
        Ok(out)
    }

    fn parse_struct(
        &mut self,
        attrs: Vec<Attr>,
        is_pub: bool,
        line: usize,
    ) -> Result<StructDecl, (usize, String)> {
        let name = self.parse_dotted_name()?;
        let generics = self.parse_generics()?;
        self.skip_where_clause();
        let mut fields = Vec::new();
        if self.eat_sym("(") {
            let mut idx = 0usize;
            while !self.is_eof() && !self.check_sym(")") {
                let _fattrs = self.parse_attrs()?;
                let fpub = self.eat_visibility();
                let ty = self.parse_type()?;
                fields.push(FieldDecl {
                    is_pub: fpub,
                    name: format!("f{idx}"),
                    default: None,
                    ty,
                });
                idx += 1;
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
            self.eat_sym(";");
        } else if self.eat_sym(";") || !self.check_sym("{") {
            let _ = self.eat_sym(";");
        } else {
            self.expect_sym("{")?;
            while !self.is_eof() && !self.check_sym("}") {
                let _fattrs = self.parse_attrs()?;
                let fpub = self.eat_visibility();
                let fname = self.expect_ident()?;
                self.expect_sym(":")?;
                let ty = self.parse_type()?;
                fields.push(FieldDecl {
                    is_pub: fpub,
                    name: fname,
                    default: if self.eat_sym("=") { Some(self.parse_expr(true)?) } else { None },
                    ty,
                });
                self.eat_sym(",");
                self.eat_sym(";");
            }
            self.expect_sym("}")?;
        }
        Ok(StructDecl {
            attrs,
            is_pub,
            name,
            generics,
            fields,
            line,
        })
    }

    fn parse_enum(
        &mut self,
        attrs: Vec<Attr>,
        is_pub: bool,
        line: usize,
    ) -> Result<EnumDecl, (usize, String)> {
        let name = self.parse_dotted_name()?;
        let generics = self.parse_generics()?;
        self.skip_where_clause();
        self.expect_sym("{")?;
        let mut variants = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            let _vattrs = self.parse_attrs()?;
            let vname = self.expect_ident()?;
            let mut tuple_fields = Vec::new();
            let mut struct_fields = Vec::new();
            if self.eat_sym("(") {
                while !self.is_eof() && !self.check_sym(")") {
                    tuple_fields.push(self.parse_type()?);
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym(")")?;
            } else if self.eat_sym("{") {
                while !self.is_eof() && !self.check_sym("}") {
                    let fpub = self.eat_kw("pub");
                    let fname = self.expect_ident()?;
                    self.expect_sym(":")?;
                    let ty = self.parse_type()?;
                    let default = if self.eat_sym("=") {
                        Some(self.parse_expr(true)?)
                    } else {
                        None
                    };
                    struct_fields.push(FieldDecl {
                        is_pub: fpub,
                        name: fname,
                        default,
                        ty,
                    });
                    self.eat_sym(",");
                }
                self.expect_sym("}")?;
            }
            variants.push(VariantDecl {
                name: vname,
                tuple_fields,
                struct_fields,
            });
            self.eat_sym(",");
            self.eat_sym(";");
        }
        self.expect_sym("}")?;
        Ok(EnumDecl {
            attrs,
            is_pub,
            name,
            generics,
            variants,
            line,
        })
    }

    fn parse_params(
        &mut self,
        line: usize,
        generics: &mut Vec<String>,
    ) -> Result<Vec<Param>, (usize, String)> {
        self.expect_sym("(")?;
        let mut params = Vec::new();
        while !self.is_eof() && !self.check_sym(")") {
            let _pattrs = self.parse_attrs()?;
            let _is_ref = self.eat_sym("&") || self.eat_kw("ref");
            let has_colon = matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym(":")));
            let is_mut = !has_colon && self.eat_kw("mut");
            let is_take = !has_colon && (self.eat_kw("take") || self.eat_kw("move"));
            let pname = self.expect_ident()?;
            let ty = if self.eat_sym(":") {
                let mut parsed = if self.eat_sym("|") {
                    let mut params = vec![self.parse_type()?];
                    while self.eat_sym(",") {
                        params.push(self.parse_type()?);
                    }
                    self.expect_sym("|")?;
                    TypeExpr::Tuple(params)
                } else {
                    self.parse_type()?
                };
                if self.eat_sym("->") {
                    let args=match parsed {
                        TypeExpr::Tuple(fields)=>fields,
                        TypeExpr::Unit=>Vec::new(),
                        arg=>vec![arg],
                    };
                    let mut ret = self.parse_type()?;
                    if self.check_kw("fails") {
                        let implicit =
                            matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_)));
                        let failures = self.parse_cap_clause("fails")?;
                        let [effect] = failures.as_slice() else {
                            return Err((line, "callback requires a single error channel".into()));
                        };
                        if implicit && !generics.contains(effect) {
                            generics.push(effect.clone());
                        }
                        ret = TypeExpr::Path {
                            segments: vec!["Result".into()],
                            args: vec![
                                ret,
                                TypeExpr::Path {
                                    segments: effect.split('.').map(str::to_owned).collect(),
                                    args: vec![],
                                },
                            ],
                        };
                    }
                    let sources=self.parse_cap_clause("from")?;
                    if !sources.is_empty() && sources.as_slice()!=[pname.as_str()] {
                        return Err((line,"callback with borrowed result requires explicit capture support".into()));
                    }
                    parsed=TypeExpr::Callback(args,Box::new(ret));
                }
                Some(parsed)
            } else {
                None
            };
            let default = if self.eat_sym("=") { Some(self.parse_expr(true)?) } else { None };
            params.push(Param {
                default,
                is_mut,
                is_take,
                name: pname,
                ty,
            });
            self.eat_sym(",");
        }
        self.expect_sym(")")?;
        Ok(params)
    }

    fn parse_fn(
        &mut self,
        attrs: Vec<Attr>,
        is_pub: bool,
        line: usize,
    ) -> Result<FnDecl, (usize, String)> {
        let mut name = self.expect_ident()?;
        while self.eat_sym(".") {
            name.push('.');
            name.push_str(&self.expect_ident()?);
        }
        let mut generics = self.parse_generics()?;
        let params = self.parse_params(line, &mut generics)?;
        let mut ret_view = false;
        let ret_ty = if self.eat_sym("->") {
            ret_view = self.eat_kw("view");
            let ty = self.parse_type()?;
            if let TypeExpr::Path { segments, args } = &ty {
                ret_view |= segments.last().is_some_and(|s| s == "Option")
                    && matches!(args.as_slice(), [TypeExpr::View(_)]);
            }
            Some(ty)
        } else {
            None
        };
        let origins=self.parse_cap_clause("from")?;
        ret_view |= !origins.is_empty();
        let mut needs = Vec::new();
        let mut fails = Vec::new();
        loop {
            if self.check_kw("needs") {
                needs.extend(self.parse_cap_clause("needs")?);
            } else if self.check_kw("fails") {
                fails.extend(self.parse_cap_clause("fails")?);
            } else if self.eat_sym("/") {
                if self.eat_sym("{") {
                    while !self.is_eof() && !self.check_sym("}") {
                        needs.push(self.parse_dotted_name()?);
                        self.eat_sym(",");
                    }
                    self.expect_sym("}")?;
                } else {
                    needs.push(self.parse_dotted_name()?);
                }
            } else if self.check_kw("where") {
                self.skip_where_clause();
            } else {
                break;
            }
        }
        let mut requirements = Vec::new();
        while self.eat_kw("requires") || self.eat_kw("ensures") {
            if self.check_sym("{") {
                let mut depth = 0usize;
                while !self.is_eof() {
                    if self.eat_sym("{") {
                        depth += 1;
                    } else if self.eat_sym("}") {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        self.pos += 1;
                    }
                }
            } else {
                requirements.push(Stmt::Assert(self.parse_expr(false)?, None, line));
            }
        }
        let body = if self.check_sym("{") {
            requirements.extend(self.parse_block()?);
            Some(requirements)
        } else {
            self.eat_sym(";");
            None
        };
        Ok(FnDecl {
            attrs,
            is_pub,
            name,
            generics,
            params,
            ret_ty,
            ret_view,
            origins,
            needs,
            fails,
            body,
            line,
        })
    }

    fn parse_cap_clause(&mut self, kw: &str) -> Result<Vec<String>, (usize, String)> {
        if !self.eat_kw(kw) {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        if self.eat_sym("{") {
            while !self.is_eof() && !self.check_sym("}") {
                out.push(self.parse_dotted_name()?);
                self.eat_sym(",");
            }
            self.expect_sym("}")?;
        } else {
            out.push(self.parse_dotted_name()?);
        }
        Ok(out)
    }

    fn parse_dotted_name(&mut self) -> Result<String, (usize, String)> {
        let mut s = self.expect_ident()?;
        while self.eat_sym(".") {
            s.push('.');
            s.push_str(&self.expect_ident()?);
        }
        Ok(s)
    }

    fn parse_type(&mut self) -> Result<TypeExpr, (usize, String)> {
        if self.eat_kw("view") {
            return Ok(TypeExpr::View(Box::new(self.parse_type()?)));
        }
        if self.eat_kw("mut") {
            return Ok(TypeExpr::Mutable(Box::new(self.parse_type()?)));
        }
        if self.eat_kw("move") || self.eat_kw("take") {
            return self.parse_type();
        }
        if self.eat_sym("&") {
            let _ = self.eat_kw("mut");
            return self.parse_type();
        }
        if self.eat_sym("*") {
            let _ = self.eat_kw("const") || self.eat_kw("mut");
            return self.parse_type();
        }
        if self.eat_sym("!") {
            return Ok(TypeExpr::Path {
                segments: vec!["never".to_owned()],
                args: Vec::new(),
            });
        }
        if self.eat_sym("?") {
            let inner = self.parse_type()?;
            return Ok(TypeExpr::Path {
                segments: vec!["Option".to_owned()],
                args: vec![inner],
            });
        }
        if self.eat_kw("dyn") || self.eat_kw("impl") {
            return self.parse_type();
        }
        if self.eat_sym("[") {
            let elem = self.parse_type()?;
            if self.eat_sym(";") {
                if matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("]"))) {
                    if let TokKind::Int(n) | TokKind::Ident(n) = self.cur().kind.clone() {
                        self.pos += 2;
                        return Ok(TypeExpr::Array(Box::new(elem), n));
                    }
                }
                return Err((self.line(), "unsupported Blood array length expression".into()));
            }
            self.expect_sym("]")?;
            return Ok(TypeExpr::Slice(Box::new(elem)));
        }
        if self.eat_sym("(") {
            if self.eat_sym(")") {
                return Ok(TypeExpr::Unit);
            }
            let mut elems = Vec::new();
            while !self.is_eof() && !self.check_sym(")") {
                elems.push(self.parse_type()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
            return Ok(if elems.len() == 1 {
                elems.into_iter().next().unwrap_or(TypeExpr::Unit)
            } else {
                TypeExpr::Tuple(elems)
            });
        }
        let mut segments = vec![self.expect_ident()?];
        while self.eat_sym(".") || self.eat_sym("::") {
            segments.push(self.expect_ident()?);
        }
        let mut args = Vec::new();
        if self.eat_sym("<") {
            while !self.is_eof() && !self.check_sym(">") {
                if let TokKind::Int(n) = self.cur().kind.clone() {
                    self.pos += 1;
                    args.push(TypeExpr::Number(n));
                } else {
                    args.push(self.parse_type()?);
                }
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(">")?;
        }
        // Blood v0.0.27 function type syntax `fn(A, B) -> R` (and `/ { Eff }`).
        if segments.len() == 1 && segments[0] == "fn" && self.eat_sym("(") {
            let mut depth = 1usize;
            while !self.is_eof() && depth > 0 {
                if self.eat_sym("(") {
                    depth += 1;
                } else if self.eat_sym(")") {
                    depth -= 1;
                } else {
                    self.pos += 1;
                }
            }
            if self.eat_sym("->") {
                let _ = self.parse_type()?;
            }
        }
        let mut ty = TypeExpr::Path { segments, args };
        if self.eat_sym("?") {
            ty = TypeExpr::Path {
                segments: vec!["Option".to_owned()],
                args: vec![ty],
            };
        }
        Ok(ty)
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
        if self.eat_kw("let") {
            self.eat_kw("mut");
            let asserted = self.eat_kw("assert");
            let pat = self.parse_pattern()?;
            let ty = if self.eat_sym(":") {
                Some(self.parse_type()?)
            } else {
                None
            };
            self.expect_sym("=")?;
            let prev_let = self.in_let_rhs;
            self.in_let_rhs = true;
            let init = self.parse_expr(true)?;
            self.in_let_rhs = prev_let;
            let ty = ty.or_else(|| match (&pat, &init) {
                (Pattern::Ident(_), Expr::DotVariant { owner, .. }) => owner.clone(),
                _ => None,
            });
            let (pat, init) = if asserted
                && !matches!(&pat,Pattern::Variant{name,args,..} if args.len()==1 && matches!(name.as_str(),"Some"|"Ok"|"Err"))
            {
                (Pattern::Assert(Box::new(pat)), init)
            } else if asserted {
                let Pattern::Variant { name, mut args, .. } = pat else {
                    return Err((line, "expected a checked optional binding".into()));
                };
                if args.len() != 1 || !matches!(name.as_str(), "Some" | "Ok" | "Err") {
                    return Err((line, "unsupported checked binding".into()));
                }
                let unwrap = if name=="Err" {
                    Expr::CheckedError(Box::new(init),line)
                } else { Expr::Call {
                    callee: Box::new(Expr::Field(Box::new(init), "unwrap".into(), line)),
                    args: Vec::new(), type_args: Vec::new(), line,
                }};
                (args.remove(0), unwrap)
            } else { (pat, init) };
            let (pat, fallback) = if self.eat_kw("else") {
                (pat, Some(self.parse_block()?))
            } else if self.eat_sym("??") {
                let fallback = if self.check_sym("{") { self.parse_block()? } else { vec![self.parse_stmt()?] };
                let pat = Pattern::Variant { prefix: None, name: "Ok".into(), args: vec![pat] };
                (pat, Some(fallback))
            } else { (pat, None) };
            self.eat_sym(";");
            return Ok(Stmt::Let {
                pat,
                ty,
                init,
                fallback,
                line,
            });
        }
        if self.eat_kw("return") {
            let expr = if self.check_sym("}") || self.check_sym(",") || self.check_sym(";") || self.cur().line > line {
                None
            } else {
                Some(self.parse_expr(true)?)
            };
            self.eat_sym(";");
            return Ok(Stmt::Return(expr, line));
        }
        if self.eat_kw("fail") {
            let expr = self.parse_expr(true)?;
            self.eat_sym(";");
            return Ok(Stmt::Fail(expr, line));
        }
        if self.eat_kw("break") {
            let value = if !self.check_sym(";") && !self.check_sym("}") && !self.check_sym(",") && self.cur().line == line {
                Some(self.parse_expr(true)?)
            } else {
                None
            };
            self.eat_sym(";");
            return Ok(Stmt::Break(value.map(Box::new),line));
        }
        if self.eat_kw("continue") {
            if !self.loop_params.is_empty() && self.line() == line && self.check_sym("(") {
                return self.parse_loop_step(line);
            }
            self.eat_sym(";");
            return Ok(Stmt::Continue(line));
        }
        if self.eat_kw("errdefer") {
            let mut expr = self.parse_expr(true)?;
            if let Some(op)=self.eat_assign_op(){
                let value=self.parse_expr(true)?;
                expr=Expr::Block(vec![Stmt::Assign{target:expr,op,value,line}],line);
            }
            self.eat_sym(";");
            return Ok(Stmt::ErrDefer(Box::new(expr), line));
        }
        if self.eat_kw("defer") {
            let expr = self.parse_expr(true)?;
            self.eat_sym(";");
            return Ok(Stmt::Defer(Box::new(expr), line));
        }
        if self.eat_kw("assert") {
            let cond = self.parse_expr(true)?;
            let arm_end=self.check_sym(",") && (self.peek(1).is_some_and(|next|next.line>self.line() || matches!(next.kind,TokKind::Sym("}"))) ||
                self.followed_by_match_arm());
            let msg = if !arm_end && self.eat_sym(",") {
                Some(self.parse_expr(true)?)
            } else {
                None
            };
            self.eat_sym(";");
            return Ok(Stmt::Assert(cond, msg, line));
        }
        if self.eat_kw("for") {
            let var = self.parse_pattern()?;
            let ty = if self.eat_sym(":") { Some(self.parse_type()?) } else { None };
            if !self.eat_kw("in") {
                return Err((self.line(), "expected `in` after `for` variable".to_owned()));
            }
            let is_mut = self.eat_kw("mut");
            let consuming = !is_mut && self.eat_kw("move");
            let iter = self.parse_expr(false)?;
            let body = self.parse_block()?;
            let exhausted = if self.eat_kw("else") { Some(self.parse_block()?) } else { None };
            return Ok(Stmt::For {
                exhausted,
                consuming,
                ty,
                is_mut,
                var,
                iter,
                body,
                line,
            });
        }
        if self.check_kw("loop")
            && !self
                .peek(1)
                .is_some_and(|t| matches!(t.kind, TokKind::Sym("(")))
        {
            self.pos += 1;
            let body = self.parse_block()?;
            return Ok(Stmt::While {
                cond: Expr::Bool(true, line),
                body,
                line,
            });
        }
        if self.is_if_let() {
            return Ok(Stmt::Expr(self.parse_if_let_expr(line, false)?));
        }
        if self.eat_kw("while") {
            if self.eat_kw("let") {
                let pat = self.parse_pattern()?;
                self.expect_sym("=")?;
                let scrut = self.parse_expr(false)?;
                let body = self.parse_block()?;
                let loop_body = vec![Stmt::Expr(Expr::Match {
                    scrutinee: Box::new(scrut),
                    arms: vec![
                        MatchArm {
                            pat,
                            guard: None,
                            body: Expr::Block(body, line),
                        },
                        MatchArm {
                            pat: Pattern::Wild,
                            guard: None,
                            body: Expr::Block(vec![Stmt::Break(None,line)], line),
                        },
                    ],
                    line,
                })];
                return Ok(Stmt::While {
                    cond: Expr::Bool(true, line),
                    body: loop_body,
                    line,
                });
            }
            let cond = self.parse_expr(false)?;
            let body = self.parse_block()?;
            return Ok(Stmt::While { cond, body, line });
        }

        let expr = self.parse_expr(true)?;
        if let Some(op) = self.eat_assign_op() {
            let rhs = self.parse_expr(true)?;
            self.eat_sym(";");
            return Ok(Stmt::Assign {
                target: expr,
                op,
                value: rhs,
                line,
            });
        }
        self.eat_sym(";");
        Ok(Stmt::Expr(expr))
    }

    fn eat_assign_op(&mut self) -> Option<&'static str> {
        let TokKind::Sym(s) = self.cur().kind else {
            return None;
        };
        if matches!(s, "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=") {
            self.pos += 1;
            Some(s)
        } else {
            None
        }
    }

    fn record_pattern(&mut self, path: Vec<String>) -> Result<Pattern, ParseErr> {
        self.expect_sym("{")?;
        let mut fields = Vec::new();
        let mut rest = false;
        while !self.check_sym("}") {
            if self.eat_sym("..") {
                rest = true;
                self.eat_sym(",");
                break;
            }
            let field = self.expect_ident()?;
            let value = if self.eat_sym(":") {
                self.parse_pattern()?
            } else {
                Pattern::Ident(field.clone())
            };
            fields.push((field, value));
            self.eat_sym(",");
        }
        self.expect_sym("}")?;
        if let Some((name,field))=variant_field(&path){
            let payload=match fields.as_slice(){
                [(key,value)] if key==field=>value.clone(),
                [] if rest=>Pattern::Wild,
                _=>return Err((self.line(),format!("expected one {field} field for {name}"))),
            };
            return Ok(Pattern::Variant {
                prefix: None,
                name: name.into(),
                args: vec![payload],
            });
        }
        Ok(Pattern::Record { path, fields, rest })
    }

    fn looks_like_record_pattern(&self) -> bool {
        if !self.check_sym("{") || !self.looks_like_struct_lit() {return false}
        if matches!(self.peek(1).map(|t|&t.kind),Some(TokKind::Ident(name)) if matches!(name.as_str(),"return"|"continue"|"break")){return false;}
        // A one-name branch body in 'if value is .Tag { name } else'
        // is not a shorthand field binding.
        !(matches!(self.peek(2).map(|t|&t.kind),Some(TokKind::Sym("}"))) &&
          matches!(self.peek(3).map(|t|&t.kind),Some(TokKind::Ident(name)) if name=="else"))
    }

    fn parse_pattern(&mut self) -> Result<Pattern, (usize, String)> {
        if self.eat_sym(".") {
            let name = self.expect_ident()?;
            if self.looks_like_record_pattern() {
                return self.record_pattern(vec![String::new(), name]);
            }
            let args = if self.eat_sym("(") {
                let mut list = Vec::new();
                while !self.is_eof() && !self.check_sym(")") {
                    list.push(self.parse_pattern()?);
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym(")")?;
                list
            } else {
                Vec::new()
            };
            return Ok(Pattern::Variant {
                prefix: None,
                name,
                args,
            });
        }
        if self.eat_sym("(") {
            let mut elems = Vec::new();
            while !self.is_eof() && !self.check_sym(")") {
                elems.push(self.parse_pattern()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
            return Ok(Pattern::Tuple(elems));
        }
        match &self.cur().kind {
            TokKind::Ident(s) if s == "_" => {
                self.pos += 1;
                Ok(Pattern::Wild)
            }
            TokKind::Ident(s) => {
                let mut segs = vec![s.strip_prefix("r#").unwrap_or(s).to_owned()];
                self.pos += 1;
                while self.eat_sym(".") || self.eat_sym("::") {
                    segs.push(self.expect_ident()?);
                }
                if self.looks_like_record_pattern() {
                    return self.record_pattern(segs);
                }
                if self.eat_sym("(") {
                    let mut args = Vec::new();
                    while !self.is_eof() && !self.check_sym(")") {
                        args.push(self.parse_pattern()?);
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    self.expect_sym(")")?;
                    let name = segs.pop().unwrap_or_default();
                    let prefix = if segs.is_empty() {
                        None
                    } else {
                        Some(segs.join("."))
                    };
                    Ok(Pattern::Variant { prefix, name, args })
                } else if segs.len() > 1 {
                    let name = segs.pop().unwrap_or_default();
                    Ok(Pattern::Variant {
                        prefix: Some(segs.join(".")),
                        name,
                        args: Vec::new(),
                    })
                } else {
                    Ok(Pattern::Ident(segs.into_iter().next().unwrap_or_default()))
                }
            }
            TokKind::Sym("-") => {
                let l = self.line();
                self.pos += 1;
                match &self.cur().kind {
                    TokKind::Int(s) => {
                        let s = s.clone();
                        self.pos += 1;
                        Ok(Pattern::Lit(Expr::Unary("-", Box::new(Expr::Int(s, l)), l)))
                    }
                    TokKind::Float(s) => {
                        let s = s.clone();
                        self.pos += 1;
                        Ok(Pattern::Lit(Expr::Unary("-", Box::new(Expr::Float(s, l)), l)))
                    }
                    other => Err((l, format!("expected numeric literal after `-` in pattern, got {other:?}"))),
                }
            }
            TokKind::Int(s) => {
                let l = self.line();
                let s = s.clone();
                self.pos += 1;
                Ok(Pattern::Lit(Expr::Int(s, l)))
            }
            TokKind::Char(s) => {
                let l = self.line();
                let s = s.clone();
                self.pos += 1;
                Ok(Pattern::Lit(Expr::Char(s, l)))
            }
            TokKind::Str(s) => {
                let l = self.line();
                let s = s.clone();
                self.pos += 1;
                Ok(Pattern::Lit(Expr::Str(s, l)))
            }
            other => Err((self.line(), format!("expected pattern, got {other:?}"))),
        }
    }

    fn parse_expr(&mut self, allow_struct: bool) -> Result<Expr, (usize, String)> {
        self.parse_binop(0, allow_struct)
    }

    fn parse_binop(&mut self, min_prec: u8, allow_struct: bool) -> Result<Expr, (usize, String)> {
        let mut lhs = self.parse_unary(allow_struct)?;
        loop {
            if min_prec <= 1 && self.eat_kw("catch") {
                let line = self.line();
                let arms = self.parse_match_arms(true)?;
                lhs = Expr::Catch(Box::new(lhs), arms, line);
                continue;
            }
            if min_prec <= 1 && self.check_sym("??") {
                let early_exit = matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(s))
                    if matches!(s.as_str(), "return" | "fail" | "continue" | "break"));
                // A let with an early exit binds the success pattern in the outer scope.
                if early_exit && self.in_let_rhs {
                    break;
                }
                let line = self.line();
                self.pos += 1;
                let prev_let = self.in_let_rhs;
                self.in_let_rhs = false;
                let body = if early_exit {
                    Expr::Block(vec![self.parse_stmt()?], line)
                } else {
                    self.parse_binop(1, allow_struct)?
                };
                self.in_let_rhs = prev_let;
                lhs = Expr::Catch(Box::new(lhs), vec![MatchArm { pat: Pattern::Wild, guard: None, body }], line);
                continue;
            }
            if min_prec <= 7 && self.eat_kw("is") {
                let line = self.line();
                let pat = self.parse_pattern()?;
                lhs = Expr::Is(Box::new(lhs), Box::new(pat), line);
                continue;
            }
            if min_prec <= 13 && self.eat_kw("as") {
                let _ty = self.parse_type()?;
                continue;
            }
            let Some((op, prec)) = self.peek_binop() else {
                break;
            };
            if prec < min_prec || (op == ".." && matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("]")))) {
                break;
            }
            let line = self.line();
            self.pos += 1;
            let rhs = self.parse_binop(prec + 1, allow_struct)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs), line);
        }
        Ok(lhs)
    }

    fn peek_binop(&self) -> Option<(&'static str, u8)> {
        let TokKind::Sym(s) = self.cur().kind else {
            return None;
        };
        let prec = match s {
            "||" => 2,
            "&&" => 3,
            "|" => 4,
            "^" => 5,
            "&" => 6,
            "==" | "!=" => 7,
            "<" | "<=" | ">" | ">=" => 8,
            ".." | "..=" => 9,
            "<<" | ">>" => 10,
            "+" | "-" => 11,
            "*" | "/" | "%" => 12,
            _ => return None,
        };
        Some((s, prec))
    }

    fn parse_unary(&mut self, allow_struct: bool) -> Result<Expr, (usize, String)> {
        let line = self.line();
        if self.check_kw("move") && !matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("|" | "||"))) {
            // A value in a let initializer, tuple or record already moves in Slime.
            self.pos += 1;
            return self.parse_unary(allow_struct);
        }
        if self.eat_sym("-") {
            return Ok(Expr::Unary("-", Box::new(self.parse_unary(allow_struct)?), line));
        }
        if self.eat_sym("&") {
            let _ = self.eat_kw("mut");
            return self.parse_unary(allow_struct);
        }
        if self.eat_sym("*") {
            return self.parse_unary(allow_struct);
        }
        if self.eat_sym("..") || self.eat_sym("..=") {
            return self.parse_unary(allow_struct);
        }
        if self.eat_sym("!") {
            return Ok(Expr::Unary("!", Box::new(self.parse_unary(allow_struct)?), line));
        }
        if self.eat_sym("~") {
            return Ok(Expr::Unary("~", Box::new(self.parse_unary(allow_struct)?), line));
        }
        if self.eat_kw("try") {
            if self.check_sym("{") {
                return Ok(Expr::Unary("try", Box::new(Expr::Block(self.parse_block()?, line)), line));
            }
            return Ok(Expr::Unary("try", Box::new(self.parse_unary(allow_struct)?), line));
        }
        if self.eat_kw("spawn") {
            return Ok(Expr::Unary("spawn", Box::new(self.parse_unary(allow_struct)?), line));
        }
        self.parse_postfix(allow_struct)
    }

    fn parse_postfix(&mut self, allow_struct: bool) -> Result<Expr, (usize, String)> {
        let mut expr = self.parse_primary(allow_struct)?;
        loop {
            let line = self.line();
            if self.check_sym("<")
                && standard_container(&expr).is_some()
            {
                let saved = (self.pos, self.pending_symbol);
                let qualified = self.parse_call_type_args();
                if let Ok(generics) = qualified {
                    if !self.eat_sym(".") {
                        (self.pos, self.pending_symbol) = saved;
                        break;
                    }
                    let owner = standard_container(&expr).map(|name| TypeExpr::Path {
                        segments: vec![name.into()],
                        args: generics,
                    });
                    let name = self.expect_ident()?;
                    if allow_struct && self.check_sym("{") && self.looks_like_struct_lit() {
                        let parent = standard_container(&expr)
                            .ok_or((line, "missing enum owner".to_owned()))?;
                        expr = self.parse_struct_lit(vec![parent.to_owned(), name], line)?;
                        if let Expr::DotVariant { owner: target, .. } = &mut expr {
                            *target = owner
                        }
                        continue;
                    }
                    let args = if self.check_sym("(") {
                        Some(self.parse_call_args()?.into_iter().map(|(_, _, arg)| arg).collect())
                    } else { None };
                    expr = Expr::DotVariant { owner,name, args, line };
                    continue;
                }
                (self.pos, self.pending_symbol) = saved;
            }
            if self.check_sym(".") {
                // Do not glue a leading-dot enum variant arm on the next line (e.g. `.Err(_) =>`)
                // onto the previous expression as a field access.
                if self.cur().line > expr.line()
                    && self.peek(1).is_some_and(|t| {
                        matches!(&t.kind, TokKind::Ident(s) if s.bytes().next().is_some_and(|b| b.is_ascii_uppercase()))
                    })
                {
                    break;
                }
                self.pos += 1;
                let field = if let TokKind::Int(number) = &self.cur().kind {
                    let field = number.clone();
                    self.pos += 1;
                    field
                } else { self.expect_ident()? };
                if allow_struct && field.starts_with(char::is_uppercase)
                    && self.check_sym("{") && self.looks_like_struct_lit() {
                    let mut path = vec![field];
                    let mut parent = &expr;
                    while let Expr::Field(base, name, _) = parent {
                        path.push(name.clone());
                        parent = base;
                    }
                    let Expr::Ident(root, _) = parent else {
                        return Err((line, "expected a record path before named fields".into()));
                    };
                    path.push(root.clone());
                    path.reverse();
                    expr = self.parse_struct_lit(path, line)?;
                    continue;
                }
                expr = Expr::Field(Box::new(expr), field, line);
                // Check generic call `foo.bar<T>(...)` conservatively via lookahead.
                if self.check_sym("<") && self.looks_like_turbo_call() {
                    let type_args = self.parse_call_type_args()?;
                    let args = self.parse_call_args()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        type_args,
                        args,
                        line,
                    };
                }
                continue;
            }
            if self.check_sym("<") && self.looks_like_turbo_call() {
                let type_args = self.parse_call_type_args()?;
                let args = self.parse_call_args()?;
                expr = Expr::Call {
                    callee: Box::new(expr),
                    type_args,
                    args,
                    line,
                };
                continue;
            }
            if self.check_sym("(") && self.cur().line == expr.line() {
                let args = self.parse_call_args()?;
                expr = Expr::Call {
                    callee: Box::new(expr),
                    type_args: Vec::new(),
                    args,
                    line,
                };
                continue;
            }
            if allow_struct
                && matches!(&expr, Expr::Field(..) | Expr::Call { .. })
                && self.is_brace_callback()
            {
                let cb = self.parse_brace_callback()?;
                if let Expr::Call { args, .. } = &mut expr {
                    args.push(cb);
                } else {
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args: vec![cb],
                        type_args: vec![],
                        line,
                    };
                }
                continue;
            }
            if self.eat_sym("[") {
                let idx = if self.eat_sym("..") {
                    let hi = if self.check_sym("]") { None } else { Some(Box::new(self.parse_expr(true)?)) };
                    Expr::OpenRange(None, hi, line)
                } else {
                    let lo = self.parse_expr(true)?;
                    if self.eat_sym("..") {
                        Expr::OpenRange(Some(Box::new(lo)), None, line)
                    } else { lo }
                };
                self.expect_sym("]")?;
                expr = Expr::Index(Box::new(expr), Box::new(idx), line);
                continue;
            }
            if self.eat_sym("?") {
                expr = Expr::TryQ(Box::new(expr), line);
                continue;
            }
            break;
        }
        Ok(expr)
    }

    fn looks_like_turbo_call(&self) -> bool {
        self.type_args_before("(")
    }
    fn type_args_before(&self, next: &str) -> bool {
        let mut depth = 0usize;
        let mut i = self.pos;
        while i < self.toks.len() {
            match &self.toks[i].kind {
                TokKind::Sym("<") => depth += 1,
                TokKind::Sym(">") => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                    if depth == 0 {
                        return matches!(
                            self.toks.get(i + 1).map(|t| &t.kind),
                            Some(TokKind::Sym(sym)) if *sym == next
                        );
                    }
                }
                TokKind::Sym(">>") => {
                    if depth < 2 {
                        return false;
                    }
                    depth -= 2;
                    if depth == 0 {
                        return matches!(
                            self.toks.get(i + 1).map(|t| &t.kind),
                            Some(TokKind::Sym(sym)) if *sym == next
                        );
                    }
                }
                TokKind::Sym(";") | TokKind::Sym("{") | TokKind::Sym("}") | TokKind::Eof => {
                    return false;
                }
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn parse_call_type_args(&mut self) -> Result<Vec<TypeExpr>, (usize, String)> {
        self.expect_sym("<")?;
        let mut args = Vec::new();
        while !self.is_eof() && !self.check_sym(">") {
            args.push(self.parse_type()?);
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(">")?;
        Ok(args)
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>, ParseErr> {
        self.expect_sym("(")?;
        let mut args = Vec::new();
        let mut fields = Vec::new();
        let line = self.line();
        while !self.is_eof() && !self.check_sym(")") {
            if matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym(":"))) {
                let key = self.expect_ident()?;
                self.expect_sym(":")?;
                fields.push((key, self.parse_expr(true)?));
                if self.eat_sym(",") { continue; }
                break;
            }
            if !fields.is_empty() { return Err((line, "positional argument after record fields".into())); }
            let is_mut = self.eat_kw("mut");
            let modifier = matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_) | TokKind::Sym("(" | "[")));
            let is_take = modifier && (self.eat_kw("take") || self.eat_kw("move"));
            let arg = self.parse_expr(true)?;
            args.push((is_mut, is_take, arg));
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(")")?;
        if !fields.is_empty() {
            args.push((
                false,
                false,
                Expr::StructLit {
                    path: Vec::new(),
                    type_args: Vec::new(),
                    fields,
                    base: None,
                    line,
                },
            ));
        }
        Ok(args)
    }

    fn is_if_let(&self) -> bool {
        self.check_kw("if")
            && self
                .peek(1)
                .is_some_and(|t| matches!(&t.kind, TokKind::Ident(s) if s == "let"))
    }

    fn parse_if_let_expr(&mut self, line: usize, allow_struct: bool) -> Result<Expr, ParseErr> {
        self.pos += 2;
        let pat = self.parse_pattern()?;
        self.expect_sym("=")?;
        let scrut = self.parse_expr(false)?;
        let then_body = self.parse_block()?;
        let else_expr = if self.eat_kw("else") {
            if self.check_sym("{") {
                Expr::Block(self.parse_block()?, self.line())
            } else if self.check_kw("if") {
                self.parse_primary(allow_struct)?
            } else {
                return Err((self.line(), "expected `{` or `if` after `else`".to_owned()));
            }
        } else {
            Expr::Block(Vec::new(), line)
        };
        Ok(Expr::Match {
            scrutinee: Box::new(scrut),
            arms: vec![
                MatchArm {
                    pat,
                    guard: None,
                    body: Expr::Block(then_body, line),
                },
                MatchArm {
                    pat: Pattern::Wild,
                    guard: None,
                    body: else_expr,
                },
            ],
            line,
        })
    }

    fn is_brace_callback(&self) -> bool {
        if !self.check_sym("{") {
            return false;
        }
        if matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("=>"))) {
            return true;
        }
        if !matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_))) {
            return false;
        }
        let mut probe = Parser {
            toks: self.toks,
            pos: self.pos,
            pending_symbol: None,
            loop_params: Vec::new(),
            in_let_rhs: false,
        };
        probe.callback_header().is_ok()
    }

    fn callback_header(&mut self) -> Result<Vec<(Pattern, Option<TypeExpr>)>, ParseErr> {
        self.expect_sym("{")?;
        if self.eat_sym("=>") {
            return Ok(Vec::new());
        }
        let mut inputs = Vec::new();
        loop {
            let mutable = self.eat_kw("mut");
            let _is_move = self.eat_kw("move") || self.eat_kw("take");
            let binder = self.parse_pattern()?;
            let annotation = if self.eat_sym(":") {
                let ty = self.parse_type()?;
                Some(if mutable {
                    TypeExpr::Mutable(Box::new(ty))
                } else {
                    ty
                })
            } else {
                None
            };
            inputs.push((binder, annotation));
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym("=>")?;
        Ok(inputs)
    }

    fn parse_brace_callback(&mut self) -> Result<CallArg, ParseErr> {
        let line = self.line();
        let is_mut = matches!(self.peek(1).map(|t|&t.kind),Some(TokKind::Ident(n)) if n=="mut");
        let (params, annotations) = self.callback_header()?.into_iter().unzip();
        let mut body = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            body.push(self.parse_stmt()?);
        }
        self.expect_sym("}")?;
        Ok((
            is_mut,
            false,
            Expr::Closure {
                params,
                annotations,
                body,
                line,
            },
        ))
    }

    // Blood's loop parameters are fresh state at each iteration. A
    // value-returning Slime loop and scoped locals preserve the break
    // result without introducing a default value or extra allocation.
    fn parse_state_loop(&mut self, line: usize) -> Result<Expr, ParseErr> {
        self.expect_sym("(")?;
        let mut bindings = Vec::new();
        let mut params = Vec::new();
        while !self.check_sym(")") {
            let at = self.line();
            let name = self.expect_ident()?;
            self.expect_sym(":")?;
            let ty = self.parse_type()?;
            self.expect_sym("=")?;
            let init=self.parse_expr(true)?;
            params.push((name.clone(),ty.clone()));
            bindings.push(Stmt::Let{pat:Pattern::Ident(name),ty:Some(ty),init,fallback:None,line:at});
            if !self.eat_sym(","){break}
        }
        self.expect_sym(")")?;
        let outer = std::mem::replace(&mut self.loop_params, params);
        let body = self.parse_block();
        self.loop_params = outer;
        bindings.push(Stmt::While {
            cond: Expr::Bool(true, line),
            body: body?,
            line,
        });
        Ok(Expr::Block(bindings, line))
    }

    fn parse_loop_step(&mut self, line: usize) -> Result<Stmt, ParseErr> {
        let args = self.parse_call_args()?;
        self.eat_sym(";");
        if args.len() != self.loop_params.len() {
            return Err((line, "continue expects one value per loop parameter".into()));
        }
        // Every next value sees the old state, even in a cycle such as
        // continue(b,a). Evaluate each once before writing any parameter.
        let mut prefix = format!("_blood_next_{}_", self.pos);
        while self
            .toks
            .iter()
            .any(|tok| matches!(&tok.kind,TokKind::Ident(name) if name.starts_with(&prefix)))
        {
            prefix.push('_');
        }
        let mut steps = Vec::new();
        let mut updates = Vec::new();
        for (i, ((name, ty), (_, _, init))) in self.loop_params.iter().zip(args).enumerate() {
            let tmp = format!("{prefix}{i}");
            steps.push(Stmt::Let {
                pat: Pattern::Ident(tmp.clone()),
                ty: Some(ty.clone()),
                init,
                fallback: None,
                line,
            });
            updates.push(Stmt::Assign {
                target: Expr::Ident(name.clone(), line),
                op: "=",
                value: Expr::Ident(tmp, line),
                line,
            });
        }
        steps.extend(updates);
        steps.push(Stmt::Continue(line));
        Ok(Stmt::Expr(Expr::Block(steps, line)))
    }

    fn parse_primary(&mut self, allow_struct: bool) -> Result<Expr, (usize, String)> {
        if self.check_kw("loop") {
            let line=self.line();
            self.pos+=1;
            if self.check_sym("(") {return self.parse_state_loop(line)}
            let outer=std::mem::take(&mut self.loop_params);
            let body=self.parse_block();
            self.loop_params=outer;
            return Ok(Expr::Block(vec![Stmt::While{cond:Expr::Bool(true,line),body:body?,line}],line));
        }
        if self.eat_kw("for") {
            let line = self.line();
            let var = self.parse_pattern()?;
            let ty = if self.eat_sym(":") { Some(self.parse_type()?) } else { None };
            if !self.eat_kw("in") {
                return Err((self.line(), "expected `in` after `for` variable".to_owned()));
            }
            let is_mut = self.eat_kw("mut");
            let consuming = !is_mut && self.eat_kw("move");
            let iter = self.parse_expr(false)?;
            let body = self.parse_block()?;
            let exhausted = if self.eat_kw("else") { Some(self.parse_block()?) } else { None };
            return Ok(Expr::Block(
                vec![Stmt::For {
                    exhausted,
                    consuming,
                    ty,
                    is_mut,
                    var,
                    iter,
                    body,
                    line,
                }],
                line,
            ));
        }
        if self.check_kw("provide")
            && self
                .peek(1)
                .is_some_and(|t| matches!(t.kind, TokKind::Sym("{")))
        {
            let saved = self.pos;
            let line = self.line();
            self.pos += 2;
            let mut providers = Vec::new();
            let mut ok = true;
            while !self.is_eof() && !self.check_sym("}") {
                let mut segs = Vec::new();
                match &self.cur().kind {
                    TokKind::Ident(s) => {
                        segs.push(s.clone());
                        self.pos += 1;
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                }
                while self.eat_sym(".") {
                    match &self.cur().kind {
                        TokKind::Ident(s) => {
                            segs.push(s.clone());
                            self.pos += 1;
                        }
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    break;
                }
                let mut args = Vec::new();
                if self.eat_sym("(") {
                    while !self.is_eof() && !self.check_sym(")") {
                        match self.parse_expr(true) {
                            Ok(arg) => args.push(arg),
                            Err(_) => {
                                ok = false;
                                break;
                            }
                        }
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    if !ok || !self.eat_sym(")") {
                        ok = false;
                        break;
                    }
                }
                providers.push((segs.join("."), args));
                if !self.eat_sym(",") {
                    break;
                }
            }
            if ok && !providers.is_empty() && self.eat_sym("}") && self.check_sym("{") {
                return Ok(Expr::Provide {
                    providers,
                    body: self.parse_block()?,
                    line,
                });
            }
            self.pos = saved;
        }
        if self.is_brace_callback() {
            return Ok(self.parse_brace_callback()?.2);
        }
        let line = self.line();
        if self.is_if_let() {
            return self.parse_if_let_expr(line, allow_struct);
        }
        if self.eat_kw("if") {
            let cond = self.parse_expr(false)?;
            let then_body = self.parse_block()?;
            let else_body = if self.eat_kw("else") {
                if self.check_kw("if") {
                    Some(Box::new(self.parse_primary(allow_struct)?))
                } else {
                    Some(Box::new(Expr::Block(self.parse_block()?, self.line())))
                }
            } else {
                None
            };
            return Ok(Expr::If {
                cond: Box::new(cond),
                then_body,
                else_body,
                line,
            });
        }
        if self.eat_kw("match") {
            let scrutinee = self.parse_expr(false)?;
            let arms = self.parse_match_arms(false)?;
            return Ok(Expr::Match {
                scrutinee: Box::new(scrutinee),
                arms,
                line,
            });
        }
        if self.check_sym("||") || self.check_sym("|") || (self.check_kw("move") && self.peek(1).is_some_and(|t| matches!(t.kind, TokKind::Sym("|") | TokKind::Sym("||")))) {
            let _ = self.eat_kw("move");
            let mut params = Vec::new();
            let mut body_stmts = Vec::new();
            if self.eat_sym("||") {
                // zero-arg closure
            } else {
                self.expect_sym("|")?;
                while !self.is_eof() && !self.check_sym("|") {
                    let _ = self.eat_kw("mut");
                    params.push(self.parse_pattern()?);
                    if self.eat_sym(":") {
                        let _ = self.parse_type()?;
                    }
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym("|")?;
            }
            if self.eat_sym("->") {
                let _ = self.parse_type()?;
            }
            if self.check_sym("{") {
                body_stmts = self.parse_block()?;
            } else {
                body_stmts.push(Stmt::Expr(self.parse_expr(allow_struct)?));
            }
            return Ok(Expr::Closure {
                annotations: Vec::new(),
                params,
                body: body_stmts,
                line,
            });
        }
        for kw in ["handler", "resume", "unsafe", "comptime", "perform"] {
            if matches!(kw, "handler" | "resume") && !matches!(self.peek(1).map(|t|&t.kind),Some(TokKind::Sym("{" | "("))) {continue}
            if self.eat_kw(kw) {
                let body = if self.check_sym("{") {
                    self.parse_block()?
                } else {
                    Vec::new()
                };
                return Ok(Expr::SpecialBlock {
                    kind: kw.to_owned(),
                    body,
                    line,
                });
            }
        }
        if self.check_sym("{") {
            return Ok(Expr::Block(self.parse_block()?, line));
        }
        if self.eat_sym(".") {
            let name = self.expect_ident()?;
            if allow_struct && self.check_sym("{") && self.looks_like_struct_lit() {
                return self.parse_struct_lit(vec![String::new(), name], line);
            }
            let args = if self.check_sym("(") {
                let raw_args = self.parse_call_args()?;
                Some(raw_args.into_iter().map(|(_, _, e)| e).collect())
            } else {
                None
            };
            return Ok(Expr::DotVariant {
                owner: None,
                name,
                args,
                line,
            });
        }
        if self.eat_sym("(") {
            let prev_let = self.in_let_rhs;
            self.in_let_rhs = false;
            if self.eat_sym(")") {
                self.in_let_rhs = prev_let;
                return Ok(Expr::Tuple(Vec::new(), line));
            }
            let first = self.parse_expr(true)?;
            self.in_let_rhs = prev_let;
            if self.eat_sym(",") {
                let mut elems = vec![first];
                while !self.is_eof() && !self.check_sym(")") {
                    elems.push(self.parse_expr(true)?);
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym(")")?;
                return Ok(Expr::Tuple(elems, line));
            }
            self.expect_sym(")")?;
            return Ok(Expr::Paren(Box::new(first), line));
        }
        if self.eat_sym("[") {
            let mut elems = Vec::new();
            while !self.is_eof() && !self.check_sym("]") {
                let elem = self.parse_expr(true)?;
                if elems.is_empty() && self.eat_kw("for") {
                    let name = self.expect_ident()?;
                    if !self.eat_kw("in") {
                        return Err((line, "expected in after comprehension variable".into()));
                    }
                    let input = self.parse_expr(true)?;
                    self.expect_sym("]")?;
                    return Ok(Expr::Comprehension(
                        Box::new(elem),
                        name,
                        Box::new(input),
                        line,
                    ));
                }
                if elems.is_empty() && self.eat_sym(";") {
                    let count = self.parse_expr(true)?;
                    self.expect_sym("]")?;
                    return Ok(Expr::Repeat(Box::new(elem), Box::new(count), line));
                }
                elems.push(elem);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym("]")?;
            return Ok(Expr::Array(elems, line));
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
            TokKind::Format(values,tail) => {
                self.pos+=1;
                let mut items=Vec::new();
                for (prefix,tokens) in values {
                    let mut nested=Parser{toks:&tokens,pos:0,pending_symbol:None,loop_params:Vec::new(),in_let_rhs:false};
                    let expr=nested.parse_expr(true)?;
                    if !nested.is_eof() {return Err((nested.line(),"trailing tokens in interpolation".into()))}
                    items.push((prefix,expr));
                }
                Ok(Expr::Format(items,tail,line))
            }
            TokKind::Bytes(bytes) => {
                self.pos += 1;
                Ok(Expr::Array(bytes.into_iter().map(|b| Expr::Int(format!("{b}u8"), line)).collect(), line))
            }
            TokKind::Char(s) => {
                self.pos += 1;
                Ok(Expr::Char(s, line))
            }
            TokKind::Ident(ref s) if s == "true" => {
                self.pos += 1;
                Ok(Expr::Bool(true, line))
            }
            TokKind::Ident(ref s) if s == "false" => {
                self.pos += 1;
                Ok(Expr::Bool(false, line))
            }
            TokKind::Ident(s) => {
                let s = s.strip_prefix("r#").unwrap_or(&s).to_owned();
                self.pos += 1;
                if allow_struct
                    && s.starts_with(char::is_uppercase)
                    && self.check_sym("<")
                    && self.type_args_before("{")
                {
                    let args = self.parse_call_type_args()?;
                    let mut record = self.parse_struct_lit(vec![s], line)?;
                    if let Expr::StructLit { type_args, .. } = &mut record {
                        *type_args = args;
                    }
                    return Ok(record);
                }
                if allow_struct
                    && s.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
                    && self.check_sym("{")
                    && self.looks_like_struct_lit()
                {
                    return self.parse_struct_lit(vec![s], line);
                }
                Ok(Expr::Ident(s, line))
            }
            other => Err((line, format!("expected expression, got {other:?}"))),
        }
    }

    fn looks_like_struct_lit(&self) -> bool {
        matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Sym("}" | "..")))
            || (matches!(self.peek(1).map(|t| &t.kind), Some(TokKind::Ident(_)))
                && matches!(
                    self.peek(2).map(|t| &t.kind),
                    Some(TokKind::Sym(":") | TokKind::Sym(",") | TokKind::Sym("}"))
                ))
    }

    fn parse_struct_lit(&mut self, path: Vec<String>, line: usize) -> Result<Expr, (usize, String)> {
        self.expect_sym("{")?;
        let mut fields = Vec::new();
        let mut base = None;
        while !self.is_eof() && !self.check_sym("}") {
            if self.eat_sym("..") {
                base = Some(Box::new(self.parse_expr(true)?));
                self.eat_sym(",");
                break;
            }
            let fname = self.expect_ident()?;
            let val = if self.eat_sym(":") {
                self.parse_expr(true)?
            } else {
                Expr::Ident(fname.clone(), self.line())
            };
            fields.push((fname, val));
            self.eat_sym(",");
        }
        self.expect_sym("}")?;
        if let Some((name, field)) = variant_field(&path) {
            if base.is_none() {
                if let [(key,value)]=fields.as_slice() {
                    if key==field{return Ok(Expr::DotVariant{owner:None,name:name.into(),args:Some(vec![value.clone()]),line})}
                }
            }
            return Err((line, format!("expected one {field} field for {name}")));
        }
        Ok(Expr::StructLit {
            path,
            fields,
            type_args: Vec::new(),
            base,
            line,
        })
    }

    fn followed_by_match_arm(&self) -> bool {
        let mut next = Parser {
            toks: self.toks,
            pos: self.pos + 1,
            pending_symbol: None,
            loop_params: Vec::new(),
            in_let_rhs: false,
        };
        loop {
            if next.parse_pattern().is_err() {
                return false;
            }
            if !next.eat_sym("|") {
                return next.check_sym("=>") || next.check_kw("if");
            }
        }
    }

    fn parse_tuple_or_patterns(&mut self) -> Result<Vec<Pattern>, (usize, String)> {
        if !self.eat_sym("(") {
            return Ok(vec![self.parse_pattern()?]);
        }
        let mut combos: Vec<Vec<Pattern>> = vec![Vec::new()];
        while !self.is_eof() && !self.check_sym(")") {
            let mut alts = vec![self.parse_pattern()?];
            while self.eat_sym("|") {
                alts.push(self.parse_pattern()?);
            }
            let mut next = Vec::with_capacity(combos.len() * alts.len());
            for prefix in &combos {
                for alt in &alts {
                    let mut row = prefix.clone();
                    row.push(alt.clone());
                    next.push(row);
                }
            }
            combos = next;
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(")")?;
        Ok(combos.into_iter().map(Pattern::Tuple).collect())
    }

    fn parse_match_arms(&mut self, catch: bool) -> Result<Vec<MatchArm>, (usize, String)> {
        self.expect_sym("{")?;
        let mut arms = Vec::new();
        while !self.is_eof() && !self.check_sym("}") {
            let mut patterns = self.parse_tuple_or_patterns()?;
            while self.eat_sym("|") {
                patterns.extend(self.parse_tuple_or_patterns()?);
            }
            let guard = if self.eat_kw("if") {
                Some(self.parse_expr(false)?)
            } else {
                None
            };
            self.expect_sym("=>")?;
            let line = self.line();
            let body = if catch && self.eat_sym("?") {
                Expr::Rethrow(line)
            } else if self.check_sym("{") {
                Expr::Block(self.parse_block()?, line)
            } else if matches!(&self.cur().kind, TokKind::Ident(s) if matches!(
                s.as_str(), "fail" | "return" | "assert" | "break" | "continue" | "for" | "while" | "loop" | "if"
            )) {
                Expr::Block(vec![self.parse_stmt()?], line)
            } else {
                let first = self.parse_expr(true)?;
                if let Some(op) = self.eat_assign_op() {
                    let rhs = self.parse_expr(true)?;
                    Expr::Block(
                        vec![Stmt::Assign {
                            target: first,
                            op,
                            value: rhs,
                            line,
                        }],
                        line,
                    )
                } else {
                    first
                }
            };
            arms.extend(patterns.into_iter().map(|pat| MatchArm {
                pat, guard: guard.clone(), body: body.clone(),
            }));
            self.eat_sym(",");
            self.eat_sym(";");
        }
        self.expect_sym("}")?;
        Ok(arms)
    }
}
