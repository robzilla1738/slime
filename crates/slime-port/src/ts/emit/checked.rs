//! Guarded overloads keep their runtime type tests, including invalid inputs.
//! A Rust-side environment distinguishes TS locals from typed module constants.
use super::*;
use crate::ts::parse;

#[derive(Default, Clone)]
pub(super) struct Scope {
    locals: BTreeSet<String>,
    borrowed: BTreeSet<String>,
    groups: BTreeMap<String, BTreeMap<String, usize>>,
}

impl TsCtx {
    pub(super) fn checked_fn(&mut self, f: &FnDecl) {
        self.em.flush_comments_before(f.line);
        self.em.enter_fn(f.name.clone());
        self.scope = Scope::default();
        if ts_type_is_dynamic(f.ret_ty.as_deref()) {
            self.em
                .diag("M_TS_ANY", f.line, "dynamic guarded return type");
        }
        if f.is_async {
            self.em.diag(
                "M_TS_ASYNC",
                f.line,
                "async function requires structured tasks",
            );
        }
        let mut args = Vec::new();
        for p in &f.params {
            if p.default.is_some() || ts_type_is_dynamic(p.ty.as_deref()) {
                self.em
                    .diag("M_TS_DYNAMIC", f.line, "verify parameter default and type");
            }
            self.scope.locals.insert(p.name.clone());
            self.scope.borrowed.insert(p.name.clone());
            args.push(format!("{}: TsValue", safe_ident(&p.name)));
        }
        let vis = if f.is_export { "pub " } else { "" };
        self.em.writeln(&format!(
            "{vis}fn {}({}) -> Result<TsValue, String> {{",
            safe_ident(&f.name),
            args.join(", ")
        ));
        self.em.result_conversions += 1;
        self.em.indent += 1;
        for s in &f.body {
            self.checked_stmt(s);
        }
        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.exit_fn(f.line, false);
        self.scope = Scope::default();
    }

    fn checked_scope(&mut self, body: &[Stmt]) {
        let outer = self.scope.clone();
        self.local_types.push(BTreeMap::new());
        for stmt in body {
            self.checked_stmt(stmt);
        }
        self.local_types.pop();
        self.scope = outer;
    }

    // Branch syntax supplies its own braces. Explicit blocks need another
    // lexical boundary in both the output and the emitter's binding tables.
    fn checked_branch(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Block(body, _) => self.checked_scope(body),
            other => self.checked_scope(std::slice::from_ref(other)),
        }
    }

    fn checked_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Block(body, _) => {
                self.em.writeln("{");
                self.em.indent += 1;
                self.checked_scope(body);
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::Var {
                name,
                init: Some(expr),
                line,
                ..
            } => {
                self.em.flush_comments_before(*line);
                if let Stmt::Var { ty, .. } = stmt {
                    if ts_type_is_dynamic(ty.as_deref()) {
                        self.em
                            .diag("M_TS_ANY", *line, "dynamic guarded local type");
                    }
                }
                self.scope.borrowed.remove(name);
                self.scope.groups.remove(name);
                let value = self
                    .checked_match(name, expr)
                    .unwrap_or_else(|| self.value(expr));
                self.scope.locals.insert(name.clone());
                self.em
                    .writeln(&format!("let {} = {value}", safe_ident(name)));
            }
            Stmt::ObjectBinding(fields, source, line) => {
                let source = strip_cast(source);
                if let Expr::Member { base, field, .. } = source {
                    if let Expr::Ident(name, _) = base.as_ref() {
                        if field == "groups" && self.scope.groups.contains_key(name) {
                            for (key, default) in fields {
                                if !matches!(
                                    default,
                                    None | Some(Expr::Str(..) | Expr::Num(..) | Expr::Bool(..))
                                ) {
                                    self.em.diag(
                                        "M_TS_DYNAMIC",
                                        *line,
                                        "non-literal fallback needs lazy evaluation",
                                    );
                                }
                                let Some(&index) = self.scope.groups[name].get(key) else {
                                    self.em.diag(
                                        "M_TS_REGEX",
                                        *line,
                                        format!("unknown group {key}"),
                                    );
                                    continue;
                                };
                                let fallback = default
                                    .as_ref()
                                    .map(|d| self.value(d))
                                    .unwrap_or_else(|| "TsValue.Undefined".into());
                                self.em.writeln(&format!(
                                    "let {} = {}.capture({index}usize, {fallback})",
                                    safe_ident(key),
                                    safe_ident(name)
                                ));
                                self.scope.borrowed.remove(key);
                                self.scope.locals.insert(key.clone());
                            }
                            for (key, _) in fields {
                                self.scope.groups.remove(key);
                            }
                            return;
                        }
                    }
                }
                self.em
                    .diag("M_TS_DYNAMIC", *line, "unresolved destructuring");
            }
            Stmt::If {
                cond,
                then_s,
                else_s,
                ..
            } => {
                let code = self.value(cond);
                self.em.writeln(&format!("if ({code}).truthy() {{"));
                self.em.indent += 1;
                self.checked_branch(then_s);
                self.em.indent -= 1;
                if let Some(no) = else_s {
                    self.em.writeln("} else {");
                    self.em.indent += 1;
                    self.checked_branch(no);
                    self.em.indent -= 1;
                }
                self.em.writeln("}");
            }
            Stmt::Switch { expr, cases, line } => {
                let val = self.value(expr);
                let key = if matches!(expr, Expr::Ident(..)) {
                    val
                } else {
                    self.em.writeln(&format!("let ts_switch_{line} = {val}"));
                    format!("ts_switch_{line}")
                };
                let mut labels = Vec::new();
                for case in cases {
                    if let Some(e) = &case.expr {
                        labels.push(format!("{key}.same({})", self.value(e)));
                        if case.body.is_empty() {
                            continue;
                        }
                        self.em.writeln(&format!("if {} {{", labels.join(" || ")));
                        self.em.indent += 1;
                    }
                    if !matches!(case.body.last(), Some(Stmt::Return(..) | Stmt::Throw(..))) {
                        self.em
                            .diag("M_TS_FALLTHROUGH", *line, "switch arm must terminate");
                    }
                    self.checked_scope(&case.body);
                    if case.expr.is_some() {
                        self.em.indent -= 1;
                        self.em.writeln("}");
                    }
                    labels.clear();
                }
            }
            Stmt::Throw(Expr::New(class, _, args, _), _)
                if matches!(class.as_ref(),Expr::Ident(id,_) if id=="Error") && args.len() == 1 =>
            {
                let val = self.value(&args[0]);
                self.em.writeln(&format!("return Err(({val}).display())"));
            }
            Stmt::Return(Some(e), _) => {
                let mut val = self.value(e);
                if matches!(strip_cast(e),Expr::Ident(name,_) if self.scope.borrowed.contains(name))
                {
                    val.push_str(".owned()");
                }
                self.em.writeln(&format!("return Ok({val})"));
            }
            Stmt::Decls(ss) if ss.is_empty() => {}
            Stmt::Expr(Expr::Ident(..), _) => {}
            _ => {
                self.em
                    .diag("M_TS_DYNAMIC", 1, "unsupported guarded statement");
                self.emit_stmt(stmt);
            }
        }
    }

    fn value(&mut self, e: &Expr) -> String {
        match e {
            Expr::Num(..) => format!("TsValue.Num({})", self.render_expr(e, Some("f64"))),
            Expr::Str(s, _) => format!("TsValue.Text(String.from({}))", escape_slime_string(s)),
            Expr::Bool(b, _) => format!("TsValue.Flag({b})"),
            Expr::Null(_) => "TsValue.Null".into(),
            Expr::Undefined(_) => "TsValue.Undefined".into(),
            Expr::Array(v, _) if v.is_empty() => "TsValue.EmptyArray".into(),
            Expr::Object(fields, _) => {
                let mut text = "{ let mut props: Vec<TsFlag> = Vec.new(); ".to_owned();
                for (k, v) in fields {
                    if !matches!(v, Expr::Bool(..)) {
                        return self.unsupported(v.line(), "non-boolean option");
                    }
                    let value = self.value(v);
                    text.push_str(&format!("props.push(TsFlag {{ key: String.from({}), value: ({value}).truthy() }}); ",escape_slime_string(k)));
                }
                text.push_str("TsValue.Options(props) }");
                text
            }
            Expr::Ident(n, _) if n == "NaN" => "TsValue.Num(0.0f64 / 0.0f64)".into(),
            Expr::Ident(n, _) if n == "Infinity" => "TsValue.Num(1.0f64 / 0.0f64)".into(),
            Expr::Ident(n, _) => {
                let id = safe_ident(n);
                if self.scope.locals.contains(n) {
                    id
                } else if self.lookup_type(&id).as_deref() == Some("f64") {
                    format!("TsValue.Num({id})")
                } else {
                    id
                }
            }
            Expr::As(v, ty, line) => {
                if ts_type_is_dynamic(Some(ty)) {
                    self.em.diag("M_TS_ANY", *line, "dynamic type assertion");
                }
                self.value(v)
            }
            Expr::Unary("typeof", a, _) => {
                format!("TsValue.Text(String.from(({}).kind()))", self.value(a))
            }
            Expr::Unary("-", a, _) => format!("TsValue.Num(-({}).number())", self.value(a)),
            Expr::Unary("!", a, _) => format!("TsValue.Flag(!({}).truthy())", self.value(a)),
            Expr::Binary(op, l, r, line) => {
                let a = self.value(l);
                let b = self.value(r);
                match *op {
                    "===" => format!("TsValue.Flag(({a}).same({b}))"),
                    "!==" => format!("TsValue.Flag(!({a}).same({b}))"),
                    ">" | ">=" | "<" | "<=" => {
                        format!("TsValue.Flag(({a}).number() {op} ({b}).number())")
                    }
                    "&&" | "||" => format!("TsValue.Flag(({a}).truthy() {op} ({b}).truthy())"),
                    "+" => format!("({a}).add({b})"),
                    "-" | "*" | "/" => {
                        format!("TsValue.Num(({a}).number() {op} ({b}).number())")
                    }
                    _ => self.unsupported(*line, op),
                }
            }
            Expr::Ternary(c, t, f, _) => format!(
                "(if ({}).truthy() {{ {} }} else {{ {} }})",
                self.value(c),
                self.value(t),
                self.value(f)
            ),
            Expr::Member { base, field, .. } if field == "length" => {
                format!("TsValue.Num(({}).length())", self.value(base))
            }
            Expr::Member { base, field, .. } if field == "groups" => {
                format!("TsValue.Flag({}.spans.len() != 0usize)", self.value(base))
            }
            Expr::Member {
                base,
                field,
                optional: true,
                ..
            } => format!(
                "({}).get_flag({})",
                self.value(base),
                escape_slime_string(field)
            ),
            Expr::Template(parts, line) => {
                let mut out = "{ let mut text = String.new(); ".to_owned();
                for p in parts {
                    let code = match p {
                        TemplatePart::Text(t) => escape_slime_string(t),
                        TemplatePart::Expr(s) => match parse::template_expression(s) {
                            Ok(expr) => format!("({}).display().as_str()", self.value(&expr)),
                            Err(_) => return self.unsupported(*line, "template"),
                        },
                    };
                    out.push_str(&format!("text.push_str({code}); "));
                }
                out.push_str("TsValue.Text(text) }");
                out
            }
            Expr::Call(f, args, _, line) => self.checked_call(f, args, *line),
            _ => self.unsupported(e.line(), "expression"),
        }
    }

    fn unsupported(&mut self, line: usize, feature: &str) -> String {
        self.em.diag(
            "M_TS_DYNAMIC",
            line,
            format!("unsupported guarded {feature}"),
        );
        "unsupported_ts_value()".into()
    }

    fn checked_call(&mut self, f: &Expr, args: &[Expr], line: usize) -> String {
        if let Expr::Ident(name, _) = f {
            if name == "parseFloat" && args.len() == 1 {
                return format!("({}).parse_number()", self.value(&args[0]));
            }
            if let Some(&arity) = self.plan.signatures.get(name) {
                let mut values = args.iter().map(|arg| self.value(arg)).collect::<Vec<_>>();
                while values.len() < arity {
                    values.push("TsValue.Undefined".into());
                }
                return format!("{}({})?", safe_ident(name), values.join(", "));
            }
        }
        if let Expr::Member { base, field, .. } = f {
            if let (Expr::Ident(owner, _), [x]) = (base.as_ref(), args) {
                let a = self.value(x);
                match (owner.as_str(), field.as_str()) {
                    ("Math", "round") => return format!("({a}).rounded()"),
                    ("Math", "abs") => return format!("TsValue.Num(({a}).number().abs())"),
                    ("JSON", "stringify") => return format!("TsValue.Text(({a}).json())"),
                    ("Number", "isFinite") => return format!("TsValue.Flag(({a}).finite())"),
                    ("Number", "isNaN") => return format!("TsValue.Flag(({a}).nan())"),
                    _ => {}
                }
            }
            if field == "toLowerCase" && args.is_empty() {
                return format!(
                    "TsValue.Text(({}).display().to_lowercase())",
                    self.value(base)
                );
            }
            if field == "repeat" && args.len() == 1 {
                return format!(
                    "TsValue.Text(({}).display().repeat({}))",
                    self.value(base),
                    self.render_expr(&args[0], Some("usize"))
                );
            }
        }
        self.unsupported(line, "call")
    }

    fn checked_match(&mut self, name: &str, expr: &Expr) -> Option<String> {
        let Expr::Call(callee, args, _, _) = expr else {
            return None;
        };
        let Expr::Member { base, field, .. } = callee.as_ref() else {
            return None;
        };
        let Expr::Regex(pattern, _) = base.as_ref() else {
            return None;
        };
        if field != "exec" || args.len() != 1 {
            return None;
        }
        let (regex, groups) = named_groups(pattern)?;
        self.scope.groups.insert(name.into(), groups);
        Some(format!(
            "TsGroups.read({}, {})?",
            escape_slime_string(&regex),
            self.value(&args[0])
        ))
    }

    pub(super) fn checked_assertion(&mut self, s: &Stmt) -> bool {
        let Stmt::Expr(Expr::Call(f, args, _, _), line) = s else {
            return false;
        };
        let Expr::Member { base, field, .. } = f.as_ref() else {
            return false;
        };
        self.em.flush_comments_before(*line);
        let mut negate = false;
        let target = if let Expr::Member {
            base: b, field: op, ..
        } = base.as_ref()
        {
            if op == "not" {
                negate = true;
                b.as_ref()
            } else {
                return false;
            }
        } else {
            base.as_ref()
        };
        let (actual, expected) = match target {
            Expr::Call(c, params, _, _)
                if matches!(c.as_ref(),Expr::Ident(n,_) if n=="expect") && params.len() == 1 =>
            {
                (&params[0], args.first())
            }
            Expr::Ident(n, _) if n == "assert" && !args.is_empty() => (&args[0], args.get(1)),
            _ => return false,
        };
        let condition = match (field.as_str(), expected) {
            ("toBe" | "strictEqual", Some(other)) => {
                format!("({}).identical({})", self.value(actual), self.value(other))
            }
            ("toThrow" | "throws", None) => {
                let Expr::Arrow { body, .. } = actual else {
                    return false;
                };
                let [Stmt::Expr(call, _) | Stmt::Return(Some(call), _)] = body.as_slice() else {
                    return false;
                };
                let rendered = self.value(call);
                let Some(code) = rendered.strip_suffix('?') else {
                    return false;
                };
                format!("{code}.is_err()")
            }
            _ => return false,
        };
        self.em.writeln(&format!(
            "assert {}{condition}",
            if negate { "!" } else { "" }
        ));
        true
    }
}

fn strip_cast(expr: &Expr) -> &Expr {
    if let Expr::As(inner, _, _) = expr {
        return strip_cast(inner);
    }
    expr
}

/// The Slime text library indexes captures numerically. Preserve the numbering
/// of unnamed groups while replacing each named group opener with a plain one.
fn named_groups(pattern: &str) -> Option<(String, BTreeMap<String, usize>)> {
    let (body, flags) = pattern.strip_prefix('/')?.rsplit_once('/')?;
    let mut out = match flags {
        "" => String::new(),
        "i" => "(?i)".into(),
        _ => return None,
    };
    let mut chars = body.chars().peekable();
    let mut n = 0;
    let mut groups = BTreeMap::new();
    let mut class = false;
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '\\' => out.push(chars.next()?),
            '[' => class = true,
            ']' => class = false,
            '(' if !class => {
                n += 1;
                if chars.peek() == Some(&'?') {
                    chars.next();
                    if chars.next()? != '<' {
                        return None;
                    }
                    let mut key = String::new();
                    loop {
                        let ch = chars.next()?;
                        if ch == '>' {
                            break;
                        }
                        if !(ch.is_ascii_alphanumeric() || ch == '_') {
                            return None;
                        }
                        key.push(ch);
                    }
                    if groups.insert(key, n).is_some() {
                        return None;
                    }
                }
            }
            _ => {}
        }
    }
    if groups.is_empty() {
        return None;
    }
    Some((out, groups))
}
