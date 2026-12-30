//! Zero-dependency `comptime` multi-dialect SQL DDL & query typechecker against
//! Slime struct schemas and project `.sql` schema files.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::migrate::{FieldType, SchemaField, StructSchema};

/// SQL dialect rules enforced during static query checking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SqlDialect {
    /// SQLite (`?`, `?1`, `:name`, supports `RETURNING`).
    Sqlite,
    /// PostgreSQL (`$1`, supports `RETURNING` and `::type` casts).
    Postgres,
    /// MySQL / MariaDB (`?`, `#` comments, no `RETURNING`).
    Mysql,
}

/// Category of checked SQL statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryKind {
    /// `SELECT ...`
    Select,
    /// `INSERT INTO ...`
    Insert,
    /// `UPDATE ...`
    Update,
    /// `DELETE FROM ...`
    Delete,
}

/// Output column metadata inferred for a `SELECT` or `RETURNING` query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultColumn {
    /// Column name or alias.
    pub name: String,
    /// Static logical type.
    pub ty: FieldType,
    /// Whether the result column may be `NULL` (`Option<T>` in Slime).
    pub nullable: bool,
}

/// Statically verified SQL query signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedQuery {
    /// Statement kind.
    pub kind: QueryKind,
    /// Inferred types of positional parameters (`$1`/`?1`/`?`/`:name`).
    pub params: Vec<FieldType>,
    /// Result columns (non-empty for `SELECT` or `RETURNING`).
    pub columns: Vec<ResultColumn>,
}

/// Diagnostic returned when SQL syntax, table/column names, dialect rules, or types fail checking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlCheckError {
    /// Actionable human-readable message (including "did you mean" hints on typos).
    pub message: String,
}

impl fmt::Display for SqlCheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SqlCheckError {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Ident(String),
    Int(i64),
    Float(String),
    Str(String),
    ParamPos(usize),
    ParamAnon,
    ParamNamed(String),
    Star,
    Slash,
    Percent,
    PipePipe,
    DoubleColon,
    Comma,
    Dot,
    LParen,
    RParen,
    Semi,
    Eq,
    Neq,
    Lt,
    Le,
    Gt,
    Ge,
    Plus,
    Minus,
}

fn err(msg: impl Into<String>) -> SqlCheckError {
    SqlCheckError {
        message: msg.into(),
    }
}

pub(crate) fn tokenize_public(sql: &str) -> Result<Vec<String>, SqlCheckError> {
    let toks = tokenize(sql, true)?;
    Ok(toks
        .into_iter()
        .map(|t| match t {
            Tok::Ident(s) => s,
            Tok::Int(i) => i.to_string(),
            Tok::Float(s) => s,
            Tok::Str(s) => format!("'{}'", s.replace('\'', "''")),
            Tok::ParamPos(n) => format!("${n}"),
            Tok::ParamAnon => "?".into(),
            Tok::ParamNamed(s) => format!(":{s}"),
            Tok::Star => "*".into(),
            Tok::Slash => "/".into(),
            Tok::Percent => "%".into(),
            Tok::PipePipe => "||".into(),
            Tok::DoubleColon => "::".into(),
            Tok::Comma => ",".into(),
            Tok::Dot => ".".into(),
            Tok::LParen => "(".into(),
            Tok::RParen => ")".into(),
            Tok::Semi => ";".into(),
            Tok::Eq => "=".into(),
            Tok::Neq => "!=".into(),
            Tok::Lt => "<".into(),
            Tok::Le => "<=".into(),
            Tok::Gt => ">".into(),
            Tok::Ge => ">=".into(),
            Tok::Plus => "+".into(),
            Tok::Minus => "-".into(),
        })
        .collect())
}

fn tokenize(sql: &str, allow_hash_comment: bool) -> Result<Vec<Tok>, SqlCheckError> {
    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if allow_hash_comment && b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(err("unterminated block comment `/* ...` in SQL"));
            }
            continue;
        }
        match b {
            b'*' => {
                out.push(Tok::Star);
                i += 1;
            }
            b'/' => {
                out.push(Tok::Slash);
                i += 1;
            }
            b'%' => {
                out.push(Tok::Percent);
                i += 1;
            }
            b'|' if bytes.get(i + 1) == Some(&b'|') => {
                out.push(Tok::PipePipe);
                i += 2;
            }
            b':' if bytes.get(i + 1) == Some(&b':') => {
                out.push(Tok::DoubleColon);
                i += 2;
            }
            b':' => {
                i += 1;
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                if i == start {
                    return Err(err("named SQL parameter `:` requires an identifier"));
                }
                out.push(Tok::ParamNamed(sql[start..i].to_owned()));
            }
            b',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            b'.' => {
                out.push(Tok::Dot);
                i += 1;
            }
            b'(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            b';' => {
                out.push(Tok::Semi);
                i += 1;
            }
            b'+' => {
                out.push(Tok::Plus);
                i += 1;
            }
            b'-' => {
                out.push(Tok::Minus);
                i += 1;
            }
            b'=' => {
                out.push(Tok::Eq);
                i += 1;
            }
            b'!' if bytes.get(i + 1) == Some(&b'=') => {
                out.push(Tok::Neq);
                i += 2;
            }
            b'<' if bytes.get(i + 1) == Some(&b'>') => {
                out.push(Tok::Neq);
                i += 2;
            }
            b'<' if bytes.get(i + 1) == Some(&b'=') => {
                out.push(Tok::Le);
                i += 2;
            }
            b'<' => {
                out.push(Tok::Lt);
                i += 1;
            }
            b'>' if bytes.get(i + 1) == Some(&b'=') => {
                out.push(Tok::Ge);
                i += 2;
            }
            b'>' => {
                out.push(Tok::Gt);
                i += 1;
            }
            b'$' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let idx: usize = sql[start..i]
                    .parse()
                    .ok()
                    .filter(|&n| n >= 1)
                    .ok_or_else(|| err("SQL parameter must be `$1`.."))?;
                out.push(Tok::ParamPos(idx));
            }
            b'?' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i == start {
                    out.push(Tok::ParamAnon);
                } else {
                    let idx: usize = sql[start..i]
                        .parse()
                        .ok()
                        .filter(|&n| n >= 1)
                        .ok_or_else(|| err("SQL parameter must be `?` or `?1`.."))?;
                    out.push(Tok::ParamPos(idx));
                }
            }
            b'"' | b'`' => {
                let q = b;
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                if i >= bytes.len() {
                    return Err(err("unterminated quoted SQL identifier"));
                }
                let name = sql[start..i].to_owned();
                if name.is_empty() {
                    return Err(err("empty quoted SQL identifier"));
                }
                i += 1;
                out.push(Tok::Ident(name));
            }
            b'\'' => {
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'\'' {
                        if bytes.get(i + 1) == Some(&b'\'') {
                            s.push('\'');
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        let ch = sql[i..]
                            .chars()
                            .next()
                            .ok_or_else(|| err("invalid UTF-8 in SQL"))?;
                        s.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed {
                    return Err(err("unterminated SQL string literal"));
                }
                out.push(Tok::Str(s));
            }
            b'0'..=b'9' => {
                let start = i;
                let mut is_float = false;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    is_float = true;
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let raw = &sql[start..i];
                if is_float {
                    out.push(Tok::Float(raw.to_owned()));
                } else {
                    let v = raw
                        .parse::<i64>()
                        .map_err(|_| err(format!("integer literal out of range: `{raw}`")))?;
                    out.push(Tok::Int(v));
                }
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                out.push(Tok::Ident(sql[start..i].to_owned()));
            }
            _ => {
                let ch = sql[i..].chars().next().unwrap_or('?');
                return Err(err(format!("unexpected character `{ch}` in SQL")));
            }
        }
    }
    Ok(out)
}

/// Parses a single SQL `CREATE TABLE` DDL statement into a [`StructSchema`].
pub fn parse_create_table(ddl: &str) -> Result<StructSchema, SqlCheckError> {
    let parsed = crate::schema_file::parse_schema_sql(ddl)?;
    parsed
        .tables
        .into_iter()
        .next()
        .ok_or_else(|| err("expected CREATE TABLE statement"))
}

struct CheckCtx<'a> {
    schemas: BTreeMap<&'a str, &'a StructSchema>,
    dialect: SqlDialect,
    param_types: BTreeMap<usize, FieldType>,
    named_params: BTreeMap<String, usize>,
    next_anon_param: usize,
    saw_positional: bool,
    saw_anon: bool,
    saw_named: bool,
}

impl<'a> CheckCtx<'a> {
    fn new(schemas: &'a [StructSchema], dialect: SqlDialect) -> Self {
        Self {
            schemas: schemas.iter().map(|s| (s.name.as_str(), s)).collect(),
            dialect,
            param_types: BTreeMap::new(),
            named_params: BTreeMap::new(),
            next_anon_param: 1,
            saw_positional: false,
            saw_anon: false,
            saw_named: false,
        }
    }

    fn record_param(&mut self, key: ParamKey, ty: FieldType) -> Result<(), SqlCheckError> {
        let idx = match key {
            ParamKey::Pos(n) => {
                if self.saw_anon || self.saw_named {
                    return Err(err("cannot mix positional `$1`/`?1` with `?` or `:name` parameters"));
                }
                if self.dialect == SqlDialect::Mysql {
                    return Err(err("MySQL dialect requires `?` placeholders, not `$1`/`?1`"));
                }
                self.saw_positional = true;
                n
            }
            ParamKey::Anon => {
                if self.saw_positional || self.saw_named {
                    return Err(err("cannot mix `?` placeholders with `$1` or `:name` parameters"));
                }
                if self.dialect == SqlDialect::Postgres {
                    return Err(err("PostgreSQL dialect requires `$1` placeholders, not `?`"));
                }
                self.saw_anon = true;
                let idx = self.next_anon_param;
                self.next_anon_param += 1;
                idx
            }
            ParamKey::Named(name) => {
                if self.saw_positional || self.saw_anon {
                    return Err(err("cannot mix `:name` with positional parameters"));
                }
                self.saw_named = true;
                if let Some(&existing) = self.named_params.get(&name) {
                    existing
                } else {
                    let idx = self.next_anon_param;
                    self.next_anon_param += 1;
                    self.named_params.insert(name, idx);
                    idx
                }
            }
        };
        if let Some(&prev) = self.param_types.get(&idx) {
            if prev != ty {
                return Err(err(format!(
                    "parameter `${idx}` used with conflicting types `{}` and `{}`",
                    prev.as_str(),
                    ty.as_str()
                )));
            }
        } else {
            self.param_types.insert(idx, ty);
        }
        Ok(())
    }

    fn param_ty(&self, key: &ParamKey) -> Option<FieldType> {
        match key {
            ParamKey::Pos(n) => self.param_types.get(n).copied(),
            ParamKey::Anon => None,
            ParamKey::Named(name) => self
                .named_params
                .get(name)
                .and_then(|idx| self.param_types.get(idx).copied()),
        }
    }
}

#[derive(Clone, Debug)]
enum ParamKey {
    Pos(usize),
    Anon,
    Named(String),
}

fn tok_as_param(t: &Tok) -> Option<ParamKey> {
    match t {
        Tok::ParamPos(n) => Some(ParamKey::Pos(*n)),
        Tok::ParamAnon => Some(ParamKey::Anon),
        Tok::ParamNamed(s) => Some(ParamKey::Named(s.clone())),
        _ => None,
    }
}

/// Statically typechecks a SQL query against `schemas` using Postgres-compatible default rules.
pub fn check_sql(sql: &str, schemas: &[StructSchema]) -> Result<CheckedQuery, SqlCheckError> {
    check_sql_dialect(sql, schemas, SqlDialect::Postgres)
}

/// Statically typechecks a SQL query against `schemas` under explicit dialect rules.
pub fn check_sql_dialect(
    sql: &str,
    schemas: &[StructSchema],
    dialect: SqlDialect,
) -> Result<CheckedQuery, SqlCheckError> {
    let toks = tokenize(sql, dialect == SqlDialect::Mysql)?;
    if toks.is_empty() {
        return Err(err("SQL query cannot be empty"));
    }
    let mut p = Parser::new(&toks);
    let mut ctx = CheckCtx::new(schemas, dialect);

    let result = if p.peek_kw("SELECT") {
        check_select_with_union(&mut p, &mut ctx)?
    } else if p.peek_kw("INSERT") {
        check_insert(&mut p, &mut ctx)?
    } else if p.peek_kw("UPDATE") {
        check_update(&mut p, &mut ctx)?
    } else if p.peek_kw("DELETE") {
        check_delete(&mut p, &mut ctx)?
    } else {
        return Err(err("expected SELECT, INSERT, UPDATE, or DELETE statement"));
    };

    if p.peek_is(&Tok::Semi) {
        p.pos += 1;
    }
    if p.pos < p.toks.len() {
        return Err(err(format!(
            "unexpected trailing SQL token `{:?}` (multi-statement SQL refused)",
            p.peek()
        )));
    }

    let max_param = ctx.param_types.keys().copied().max().unwrap_or(0);
    let mut params = Vec::with_capacity(max_param);
    for idx in 1..=max_param {
        let ty = ctx.param_types.get(&idx).copied().ok_or_else(|| {
            err(format!("SQL parameter `${idx}` is skipped or has no inferable type"))
        })?;
        params.push(ty);
    }

    Ok(CheckedQuery {
        kind: result.0,
        params,
        columns: result.1,
    })
}

fn check_select_with_union(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
) -> Result<(QueryKind, Vec<ResultColumn>), SqlCheckError> {
    let (_, mut cols) = check_select(p, ctx)?;
    while p.peek_kw("UNION") {
        p.pos += 1;
        if p.peek_kw("ALL") {
            p.pos += 1;
        }
        let (_, rhs_cols) = check_select(p, ctx)?;
        if cols.len() != rhs_cols.len() {
            return Err(err(format!(
                "UNION branch column count mismatch: {} vs {}",
                cols.len(),
                rhs_cols.len()
            )));
        }
        for (lc, rc) in cols.iter_mut().zip(rhs_cols.iter()) {
            if lc.ty != rc.ty {
                return Err(err(format!(
                    "UNION column `{}` type mismatch: `{}` vs `{}`",
                    lc.name,
                    lc.ty.as_str(),
                    rc.ty.as_str()
                )));
            }
            lc.nullable |= rc.nullable;
        }
    }
    Ok((QueryKind::Select, cols))
}

#[derive(Default)]
struct ExprFlags {
    saw_agg: bool,
    in_agg: bool,
    non_agg_cols: Vec<(String, String)>,
}

struct PendingOnClause {
    start: usize,
    end: usize,
    scope: BTreeMap<String, StructSchema>,
    nullable_aliases: BTreeSet<String>,
}

fn check_select(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
) -> Result<(QueryKind, Vec<ResultColumn>), SqlCheckError> {
    p.expect_kw("SELECT")?;
    if p.peek_kw("DISTINCT") {
        p.pos += 1;
    }
    // Capture projection slice (tracking paren depth so subqueries inside SELECT don't stop at inner FROM).
    let proj_start = p.pos;
    let mut depth = 0usize;
    while p.pos < p.toks.len() {
        match p.peek() {
            Some(Tok::LParen) => depth += 1,
            Some(Tok::RParen) if depth > 0 => depth -= 1,
            Some(Tok::Ident(s)) if depth == 0 && s.eq_ignore_ascii_case("FROM") => break,
            _ => {}
        }
        p.pos += 1;
    }
    let proj_end = p.pos;
    p.expect_kw("FROM")?;

    let mut scope: BTreeMap<String, StructSchema> = BTreeMap::new();
    let mut ordered_tables: Vec<(String, StructSchema, bool)> = Vec::new();
    let mut nullable_aliases: BTreeSet<String> = BTreeSet::new();
    let mut on_clauses: Vec<PendingOnClause> = Vec::new();

    parse_table_source(p, ctx, &mut scope, &mut ordered_tables, &mut nullable_aliases, false, &["JOIN", "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "WHERE", "GROUP", "HAVING", "ORDER", "LIMIT", "OFFSET", "UNION"])?;

    let on_stop_kws = [
        "JOIN", "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "WHERE", "GROUP", "HAVING", "ORDER",
        "LIMIT", "OFFSET", "UNION",
    ];
    while p.peek_kw("JOIN")
        || p.peek_kw("INNER")
        || p.peek_kw("LEFT")
        || p.peek_kw("RIGHT")
        || p.peek_kw("FULL")
        || p.peek_kw("CROSS")
    {
        let is_left = p.peek_kw("LEFT") || p.peek_kw("FULL");
        let is_right_or_full = p.peek_kw("RIGHT") || p.peek_kw("FULL");
        let is_cross = p.peek_kw("CROSS");
        if is_left || is_right_or_full || p.peek_kw("INNER") || is_cross {
            p.pos += 1;
            if p.peek_kw("OUTER") {
                p.pos += 1;
            }
        }
        p.expect_kw("JOIN")?;
        if is_right_or_full {
            for existing in scope.keys() {
                nullable_aliases.insert(existing.clone());
            }
            for (_, _, nul) in &mut ordered_tables {
                *nul = true;
            }
        }
        parse_table_source(
            p,
            ctx,
            &mut scope,
            &mut ordered_tables,
            &mut nullable_aliases,
            is_left,
            &["ON", "JOIN", "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "WHERE", "GROUP", "HAVING", "ORDER", "LIMIT", "OFFSET", "UNION"],
        )?;
        if p.peek_kw("ON") {
            p.pos += 1;
            let on_start = p.pos;
            let mut on_depth = 0usize;
            while p.pos < p.toks.len() {
                match p.peek() {
                    Some(Tok::LParen) => on_depth += 1,
                    Some(Tok::RParen) if on_depth > 0 => on_depth -= 1,
                    Some(Tok::RParen | Tok::Semi) if on_depth == 0 => break,
                    Some(Tok::Ident(s))
                        if on_depth == 0
                            && on_stop_kws.iter().any(|kw| s.eq_ignore_ascii_case(kw)) =>
                    {
                        break;
                    }
                    _ => {}
                }
                p.pos += 1;
            }
            let on_end = p.pos;
            on_clauses.push(PendingOnClause {
                start: on_start,
                end: on_end,
                scope: scope.clone(),
                nullable_aliases: nullable_aliases.clone(),
            });
        } else if !is_cross {
            return Err(err("JOIN requires an ON predicate (use CROSS JOIN for cartesian product)"));
        }
    }

    // Typecheck projection BEFORE ON/WHERE/GROUP BY/HAVING/ORDER BY/LIMIT/OFFSET
    // so anonymous `?` parameters are inferred strictly left-to-right.
    let mut pp = Parser::new(&p.toks[proj_start..proj_end]);
    let mut columns = Vec::new();
    let mut star_cols = BTreeSet::new();
    let mut explicit_cols = BTreeSet::new();
    let mut saw_any_agg = false;
    let mut non_agg_selected: Vec<(String, String)> = Vec::new();

    while pp.pos < pp.toks.len() {
        if pp.peek_is(&Tok::Star) {
            pp.pos += 1;
            for (alias, t, is_left) in &ordered_tables {
                for f in &t.fields {
                    if explicit_cols.contains(&f.name) {
                        return Err(err(format!(
                            "duplicate SELECT output column `{}`; add distinct AS aliases",
                            f.name
                        )));
                    }
                    star_cols.insert(f.name.clone());
                    columns.push(ResultColumn {
                        name: f.name.clone(),
                        ty: f.ty,
                        nullable: f.nullable || *is_left,
                    });
                    non_agg_selected.push((alias.clone(), f.name.clone()));
                }
            }
        } else {
            let default_name = match (pp.peek(), pp.toks.get(pp.pos + 1), pp.toks.get(pp.pos + 2)) {
                (Some(Tok::Ident(_)), Some(Tok::Dot), Some(Tok::Ident(col))) => col.clone(),
                (Some(Tok::Ident(s)), _, _) => s.clone(),
                _ => format!("col_{}", columns.len()),
            };
            let mut flags = ExprFlags::default();
            let (ty, nullable, _) =
                check_expr(&mut pp, ctx, &scope, &nullable_aliases, None, &mut flags)?;
            let name = if pp.peek_kw("AS") {
                pp.pos += 1;
                let alias = pp.expect_ident()?;
                if star_cols.contains(&alias) || !explicit_cols.insert(alias.clone()) {
                    return Err(err(format!("duplicate SELECT output alias `{alias}`")));
                }
                alias
            } else {
                if !default_name.starts_with("col_")
                    && (star_cols.contains(&default_name)
                        || !explicit_cols.insert(default_name.clone()))
                {
                    return Err(err(format!(
                        "duplicate SELECT output column `{default_name}`; add distinct AS aliases"
                    )));
                }
                default_name
            };
            if flags.saw_agg {
                saw_any_agg = true;
            }
            non_agg_selected.extend(flags.non_agg_cols);
            columns.push(ResultColumn { name, ty, nullable });
        }
        if pp.peek_is(&Tok::Comma) {
            pp.pos += 1;
            if pp.pos >= pp.toks.len() {
                return Err(err("trailing comma in SELECT projection"));
            }
        } else if pp.pos < pp.toks.len() {
            return Err(err(format!(
                "expected `,` or `FROM` in SELECT list near `{:?}`",
                pp.peek()
            )));
        }
    }
    if columns.is_empty() {
        return Err(err("SELECT projection cannot be empty"));
    }

    for on in on_clauses {
        let mut op = Parser::new(&p.toks[on.start..on.end]);
        let mut flags = ExprFlags::default();
        check_bool_expr(&mut op, ctx, &on.scope, &on.nullable_aliases, &mut flags)?;
        if flags.saw_agg {
            return Err(err("aggregate function not allowed in JOIN ON clause"));
        }
        if op.pos < op.toks.len() {
            return Err(err(format!(
                "unexpected trailing token `{:?}` in JOIN ON clause",
                op.peek()
            )));
        }
    }

    if p.peek_kw("WHERE") {
        p.pos += 1;
        let mut flags = ExprFlags::default();
        check_bool_expr(p, ctx, &scope, &nullable_aliases, &mut flags)?;
        if flags.saw_agg {
            return Err(err("aggregate function not allowed in WHERE clause"));
        }
    }

    let mut grouped_cols: BTreeSet<(String, String)> = BTreeSet::new();
    let mut has_group_by = false;
    if p.peek_kw("GROUP") {
        has_group_by = true;
        p.pos += 1;
        p.expect_kw("BY")?;
        loop {
            let mut flags = ExprFlags::default();
            let _ = check_expr(p, ctx, &scope, &nullable_aliases, None, &mut flags)?;
            if flags.saw_agg {
                return Err(err("aggregate function not allowed in GROUP BY"));
            }
            for c in flags.non_agg_cols {
                grouped_cols.insert(c);
            }
            if p.peek_is(&Tok::Comma) {
                p.pos += 1;
            } else {
                break;
            }
        }
    }

    if p.peek_kw("HAVING") {
        p.pos += 1;
        let mut flags = ExprFlags::default();
        check_bool_expr(p, ctx, &scope, &nullable_aliases, &mut flags)?;
        for col in flags.non_agg_cols {
            if !has_group_by || !grouped_cols.contains(&col) {
                return Err(err(format!(
                    "column `{}.{}` in HAVING must appear in GROUP BY or inside an aggregate function",
                    col.0, col.1
                )));
            }
        }
    }

    if p.peek_kw("ORDER") {
        p.pos += 1;
        p.expect_kw("BY")?;
        loop {
            let mut flags = ExprFlags::default();
            let _ = check_expr(p, ctx, &scope, &nullable_aliases, None, &mut flags)?;
            if p.peek_kw("ASC") || p.peek_kw("DESC") {
                p.pos += 1;
            }
            if p.peek_is(&Tok::Comma) {
                p.pos += 1;
            } else {
                break;
            }
        }
    }

    if p.peek_kw("LIMIT") {
        p.pos += 1;
        check_non_negative_int_clause(p, ctx, &scope, &nullable_aliases, "LIMIT")?;
    }
    if p.peek_kw("OFFSET") {
        p.pos += 1;
        check_non_negative_int_clause(p, ctx, &scope, &nullable_aliases, "OFFSET")?;
    }

    if saw_any_agg {
        for col in non_agg_selected {
            if !has_group_by || !grouped_cols.contains(&col) {
                return Err(err(format!(
                    "column `{}.{}` must appear in GROUP BY or inside an aggregate function",
                    col.0, col.1
                )));
            }
        }
    }
    Ok((QueryKind::Select, columns))
}

fn check_non_negative_int_clause(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &BTreeMap<String, StructSchema>,
    nullable_aliases: &BTreeSet<String>,
    kw: &str,
) -> Result<(), SqlCheckError> {
    if p.peek_is(&Tok::Minus) {
        return Err(err(format!("{kw} cannot be negative")));
    }
    let mut flags = ExprFlags::default();
    let (lty, _, _) = check_expr(p, ctx, scope, nullable_aliases, Some(FieldType::I64), &mut flags)?;
    if lty != FieldType::I64 {
        return Err(err(format!("{kw} expects integer, got `{}`", lty.as_str())));
    }
    Ok(())
}

fn parse_table_source(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &mut BTreeMap<String, StructSchema>,
    ordered_tables: &mut Vec<(String, StructSchema, bool)>,
    nullable_aliases: &mut BTreeSet<String>,
    is_nullable: bool,
    stop_kws: &[&str],
) -> Result<(), SqlCheckError> {
    let (schema, default_alias) = if p.peek_is(&Tok::LParen) {
        p.pos += 1;
        let (_, sub_cols) = check_select_with_union(p, ctx)?;
        p.expect_tok(&Tok::RParen)?;
        let alias = parse_optional_alias(p, stop_kws)
            .ok_or_else(|| err("subquery in FROM/JOIN requires an alias"))?;
        let s = StructSchema {
            name: alias.clone(),
            fields: sub_cols
                .into_iter()
                .map(|c| SchemaField {
                    name: c.name,
                    ty: c.ty,
                    nullable: c.nullable,
                    default_val: None,
                })
                .collect(),
        };
        (s, alias)
    } else {
        let tname = p.expect_ident()?;
        let s = lookup_table(&ctx.schemas, &tname)?.clone();
        let alias = parse_optional_alias(p, stop_kws).unwrap_or(tname);
        (s, alias)
    };
    if scope.contains_key(&default_alias) {
        return Err(err(format!("duplicate table alias `{default_alias}` in FROM/JOIN")));
    }
    if is_nullable {
        nullable_aliases.insert(default_alias.clone());
    }
    ordered_tables.push((default_alias.clone(), schema.clone(), is_nullable));
    scope.insert(default_alias, schema);
    Ok(())
}

fn check_insert(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
) -> Result<(QueryKind, Vec<ResultColumn>), SqlCheckError> {
    p.expect_kw("INSERT")?;
    p.expect_kw("INTO")?;
    let tname = p.expect_ident()?;
    let schema = lookup_table(&ctx.schemas, &tname)?.clone();
    p.expect_tok(&Tok::LParen)?;
    let mut cols = Vec::new();
    let mut seen = BTreeSet::new();
    while !p.peek_is(&Tok::RParen) {
        let cname = p.expect_ident()?;
        if !seen.insert(cname.clone()) {
            return Err(err(format!("duplicate column `{cname}` in INSERT into `{tname}`")));
        }
        let (_, field) = lookup_column(&schema, &cname)?;
        cols.push(field.clone());
        if p.peek_is(&Tok::Comma) {
            p.pos += 1;
        } else if !p.peek_is(&Tok::RParen) {
            return Err(err(format!(
                "expected `,` or `)` in INSERT column list near `{:?}`",
                p.peek()
            )));
        }
    }
    p.expect_tok(&Tok::RParen)?;
    for f in &schema.fields {
        if !f.nullable && f.default_val.is_none() && !seen.contains(&f.name) {
            return Err(err(format!(
                "INSERT into `{tname}` omits required NOT NULL column `{}`",
                f.name
            )));
        }
    }
    p.expect_kw("VALUES")?;
    let empty_scope = BTreeMap::new();
    let empty_null = BTreeSet::new();
    loop {
        p.expect_tok(&Tok::LParen)?;
        let mut val_idx = 0;
        while !p.peek_is(&Tok::RParen) {
            let Some(field) = cols.get(val_idx) else {
                return Err(err(format!("INSERT into `{tname}` supplies too many VALUES")));
            };
            let mut flags = ExprFlags::default();
            let (vty, vnull, _) =
                check_expr(p, ctx, &empty_scope, &empty_null, Some(field.ty), &mut flags)?;
            if vnull && !field.nullable {
                return Err(err(format!("column `{}` is NOT NULL", field.name)));
            }
            if !vnull && vty != field.ty {
                return Err(err(format!(
                    "INSERT column `{}` expects `{}`, got `{}`",
                    field.name,
                    field.ty.as_str(),
                    vty.as_str()
                )));
            }
            val_idx += 1;
            if p.peek_is(&Tok::Comma) {
                p.pos += 1;
            } else if !p.peek_is(&Tok::RParen) {
                return Err(err(format!(
                    "expected `,` or `)` in INSERT VALUES near `{:?}`",
                    p.peek()
                )));
            }
        }
        p.expect_tok(&Tok::RParen)?;
        if val_idx != cols.len() {
            return Err(err(format!(
                "INSERT into `{tname}` expects {} VALUES, got {val_idx}",
                cols.len()
            )));
        }
        if p.peek_is(&Tok::Comma) {
            p.pos += 1;
        } else {
            break;
        }
    }

    if p.peek_kw("ON") {
        p.pos += 1;
        p.expect_kw("CONFLICT")?;
        if p.peek_is(&Tok::LParen) {
            p.pos += 1;
            while !p.peek_is(&Tok::RParen) {
                let c = p.expect_ident()?;
                let _ = lookup_column(&schema, &c)?;
                if p.peek_is(&Tok::Comma) {
                    p.pos += 1;
                } else {
                    break;
                }
            }
            p.expect_tok(&Tok::RParen)?;
        }
        p.expect_kw("DO")?;
        if p.peek_kw("NOTHING") {
            p.pos += 1;
        } else {
            p.expect_kw("UPDATE")?;
            p.expect_kw("SET")?;
            let mut scope = BTreeMap::new();
            scope.insert(tname.clone(), schema.clone());
            scope.insert("excluded".into(), schema.clone());
            check_set_assignments(p, ctx, &schema, &scope)?;
        }
    }

    let mut scope = BTreeMap::new();
    scope.insert(tname, schema);
    let ret = parse_optional_returning(p, ctx, &scope)?;
    Ok((QueryKind::Insert, ret))
}

fn check_set_assignments(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    schema: &StructSchema,
    scope: &BTreeMap<String, StructSchema>,
) -> Result<(), SqlCheckError> {
    let empty_null = BTreeSet::new();
    let mut seen = BTreeSet::new();
    loop {
        let cname = p.expect_ident()?;
        if !seen.insert(cname.clone()) {
            return Err(err(format!("duplicate column `{cname}` in SET clause")));
        }
        let (_, field) = lookup_column(schema, &cname)?;
        p.expect_tok(&Tok::Eq)?;
        let mut flags = ExprFlags::default();
        let (vty, vnull, _) =
            check_expr(p, ctx, scope, &empty_null, Some(field.ty), &mut flags)?;
        if vnull && !field.nullable {
            return Err(err(format!("column `{}` is NOT NULL", field.name)));
        }
        if !vnull && vty != field.ty {
            return Err(err(format!(
                "UPDATE column `{}` expects `{}`, got `{}`",
                field.name,
                field.ty.as_str(),
                vty.as_str()
            )));
        }
        if p.peek_is(&Tok::Comma) {
            p.pos += 1;
        } else {
            break;
        }
    }
    Ok(())
}

fn check_update(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
) -> Result<(QueryKind, Vec<ResultColumn>), SqlCheckError> {
    p.expect_kw("UPDATE")?;
    let tname = p.expect_ident()?;
    let schema = lookup_table(&ctx.schemas, &tname)?.clone();
    let alias = parse_optional_alias(p, &["SET"]).unwrap_or(tname);
    let mut scope = BTreeMap::new();
    scope.insert(alias, schema.clone());
    let empty_null = BTreeSet::new();
    p.expect_kw("SET")?;
    check_set_assignments(p, ctx, &schema, &scope)?;
    if p.peek_kw("WHERE") {
        p.pos += 1;
        let mut flags = ExprFlags::default();
        check_bool_expr(p, ctx, &scope, &empty_null, &mut flags)?;
        if flags.saw_agg {
            return Err(err("aggregate function not allowed in WHERE clause"));
        }
    }
    let ret = parse_optional_returning(p, ctx, &scope)?;
    Ok((QueryKind::Update, ret))
}

fn check_delete(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
) -> Result<(QueryKind, Vec<ResultColumn>), SqlCheckError> {
    p.expect_kw("DELETE")?;
    p.expect_kw("FROM")?;
    let tname = p.expect_ident()?;
    let schema = lookup_table(&ctx.schemas, &tname)?.clone();
    let alias = parse_optional_alias(p, &["WHERE", "RETURNING"]).unwrap_or(tname);
    let mut scope = BTreeMap::new();
    scope.insert(alias, schema);
    let empty_null = BTreeSet::new();
    if p.peek_kw("WHERE") {
        p.pos += 1;
        let mut flags = ExprFlags::default();
        check_bool_expr(p, ctx, &scope, &empty_null, &mut flags)?;
        if flags.saw_agg {
            return Err(err("aggregate function not allowed in WHERE clause"));
        }
    }
    let ret = parse_optional_returning(p, ctx, &scope)?;
    Ok((QueryKind::Delete, ret))
}

fn parse_optional_returning(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &BTreeMap<String, StructSchema>,
) -> Result<Vec<ResultColumn>, SqlCheckError> {
    if !p.peek_kw("RETURNING") {
        return Ok(Vec::new());
    }
    if ctx.dialect == SqlDialect::Mysql {
        return Err(err("MySQL dialect does not support RETURNING clause"));
    }
    p.pos += 1;
    let empty_null = BTreeSet::new();
    let mut cols = Vec::new();
    loop {
        if p.peek_is(&Tok::Star) {
            p.pos += 1;
            if let Some(s) = scope.values().next() {
                for f in &s.fields {
                    cols.push(ResultColumn {
                        name: f.name.clone(),
                        ty: f.ty,
                        nullable: f.nullable,
                    });
                }
            }
        } else {
            let def = match p.peek() {
                Some(Tok::Ident(s)) => s.clone(),
                _ => format!("col_{}", cols.len()),
            };
            let mut flags = ExprFlags::default();
            let (ty, nullable, _) = check_expr(p, ctx, scope, &empty_null, None, &mut flags)?;
            let name = if p.peek_kw("AS") {
                p.pos += 1;
                p.expect_ident()?
            } else {
                def
            };
            cols.push(ResultColumn { name, ty, nullable });
        }
        if p.peek_is(&Tok::Comma) {
            p.pos += 1;
        } else {
            break;
        }
    }
    Ok(cols)
}

fn check_bool_expr(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &BTreeMap<String, StructSchema>,
    nullable_aliases: &BTreeSet<String>,
    flags: &mut ExprFlags,
) -> Result<(), SqlCheckError> {
    let (ty, _, _) = check_expr(p, ctx, scope, nullable_aliases, Some(FieldType::Bool), flags)?;
    if ty != FieldType::Bool {
        return Err(err(format!(
            "expected boolean predicate, got `{}`",
            ty.as_str()
        )));
    }
    Ok(())
}

fn check_expr(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &BTreeMap<String, StructSchema>,
    nullable_aliases: &BTreeSet<String>,
    expected: Option<FieldType>,
    flags: &mut ExprFlags,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    let (mut lhs_ty, mut lhs_null, mut lhs_lit_null) =
        check_and(p, ctx, scope, nullable_aliases, expected, flags)?;
    while p.peek_kw("OR") {
        p.pos += 1;
        let (rhs_ty, rhs_null, _) =
            check_and(p, ctx, scope, nullable_aliases, Some(FieldType::Bool), flags)?;
        if lhs_ty != FieldType::Bool || rhs_ty != FieldType::Bool {
            return Err(err("OR operands must be bool"));
        }
        lhs_ty = FieldType::Bool;
        lhs_null |= rhs_null;
        lhs_lit_null = false;
    }
    Ok((lhs_ty, lhs_null, lhs_lit_null))
}

fn check_and(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &BTreeMap<String, StructSchema>,
    nullable_aliases: &BTreeSet<String>,
    expected: Option<FieldType>,
    flags: &mut ExprFlags,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    let (mut lhs_ty, mut lhs_null, mut lhs_lit_null) =
        check_not(p, ctx, scope, nullable_aliases, expected, flags)?;
    while p.peek_kw("AND") {
        p.pos += 1;
        let (rhs_ty, rhs_null, _) =
            check_not(p, ctx, scope, nullable_aliases, Some(FieldType::Bool), flags)?;
        if lhs_ty != FieldType::Bool || rhs_ty != FieldType::Bool {
            return Err(err("AND operands must be bool"));
        }
        lhs_ty = FieldType::Bool;
        lhs_null |= rhs_null;
        lhs_lit_null = false;
    }
    Ok((lhs_ty, lhs_null, lhs_lit_null))
}

fn check_not(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &BTreeMap<String, StructSchema>,
    nullable_aliases: &BTreeSet<String>,
    expected: Option<FieldType>,
    flags: &mut ExprFlags,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    if p.peek_kw("NOT") {
        p.pos += 1;
        let (ty, nul, _) =
            check_not(p, ctx, scope, nullable_aliases, Some(FieldType::Bool), flags)?;
        if ty != FieldType::Bool {
            return Err(err("NOT operand must be bool"));
        }
        return Ok((FieldType::Bool, nul, false));
    }
    check_cmp(p, ctx, scope, nullable_aliases, expected, flags)
}

fn check_cmp(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &BTreeMap<String, StructSchema>,
    nullable_aliases: &BTreeSet<String>,
    expected: Option<FieldType>,
    flags: &mut ExprFlags,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    // Avoid leaking `Bool` into a leading parameter in `WHERE $1 = col`.
    if let Some(pk) = p.peek().and_then(tok_as_param) {
        if matches!(
            p.toks.get(p.pos + 1),
            Some(Tok::Eq | Tok::Neq | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge)
        ) {
            p.pos += 2;
            let (rhs_ty, _, _) = check_add(p, ctx, scope, nullable_aliases, None, flags)?;
            ctx.record_param(pk, rhs_ty)?;
            return Ok((FieldType::Bool, false, false));
        }
    }
    let (lhs_ty, lhs_null, lhs_lit_null) =
        check_add(p, ctx, scope, nullable_aliases, expected, flags)?;
    if p.peek_kw("IS") {
        p.pos += 1;
        if p.peek_kw("NOT") {
            p.pos += 1;
        }
        p.expect_kw("NULL")?;
        return Ok((FieldType::Bool, false, false));
    }
    let negated = if p.peek_kw("NOT")
        && (p.toks.get(p.pos + 1).is_some_and(|t| matches!(t, Tok::Ident(s) if s.eq_ignore_ascii_case("IN") || s.eq_ignore_ascii_case("LIKE") || s.eq_ignore_ascii_case("BETWEEN"))))
    {
        p.pos += 1;
        true
    } else {
        false
    };
    let _ = negated;
    if p.peek_kw("LIKE") {
        p.pos += 1;
        let (rty, _, _) =
            check_add(p, ctx, scope, nullable_aliases, Some(FieldType::Text), flags)?;
        if lhs_ty != FieldType::Text || rty != FieldType::Text {
            return Err(err("LIKE expects text operands"));
        }
        return Ok((FieldType::Bool, false, false));
    }
    if p.peek_kw("BETWEEN") {
        p.pos += 1;
        let (lo_ty, _, _) = check_add(p, ctx, scope, nullable_aliases, Some(lhs_ty), flags)?;
        p.expect_kw("AND")?;
        let (hi_ty, _, _) = check_add(p, ctx, scope, nullable_aliases, Some(lhs_ty), flags)?;
        if lo_ty != lhs_ty || hi_ty != lhs_ty {
            return Err(err("BETWEEN operand type mismatch"));
        }
        return Ok((FieldType::Bool, false, false));
    }
    if p.peek_kw("IN") {
        p.pos += 1;
        p.expect_tok(&Tok::LParen)?;
        if p.peek_kw("SELECT") {
            let (_, cols) = check_select_with_union(p, ctx)?;
            if cols.len() != 1 || cols[0].ty != lhs_ty {
                return Err(err("IN subquery must return one column matching left operand type"));
            }
        } else {
            loop {
                let (vty, _, vnull) =
                    check_expr(p, ctx, scope, nullable_aliases, Some(lhs_ty), flags)?;
                if !vnull && vty != lhs_ty {
                    return Err(err(format!(
                        "IN list type mismatch: expected `{}`, got `{}`",
                        lhs_ty.as_str(),
                        vty.as_str()
                    )));
                }
                if p.peek_is(&Tok::Comma) {
                    p.pos += 1;
                } else {
                    break;
                }
            }
        }
        p.expect_tok(&Tok::RParen)?;
        return Ok((FieldType::Bool, false, false));
    }
    if matches!(
        p.peek(),
        Some(Tok::Eq | Tok::Neq | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge)
    ) {
        p.pos += 1;
        let (rhs_ty, _, rhs_lit_null) =
            check_add(p, ctx, scope, nullable_aliases, Some(lhs_ty), flags)?;
        if lhs_ty != rhs_ty && !lhs_lit_null && !rhs_lit_null {
            return Err(err(format!(
                "comparison type mismatch: `{}` vs `{}`",
                lhs_ty.as_str(),
                rhs_ty.as_str()
            )));
        }
        return Ok((FieldType::Bool, false, false));
    }
    Ok((lhs_ty, lhs_null, lhs_lit_null))
}

fn check_add(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &BTreeMap<String, StructSchema>,
    nullable_aliases: &BTreeSet<String>,
    expected: Option<FieldType>,
    flags: &mut ExprFlags,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    let (mut ty, mut null, mut lit_null) =
        check_mul(p, ctx, scope, nullable_aliases, expected, flags)?;
    while matches!(p.peek(), Some(Tok::Plus | Tok::Minus | Tok::PipePipe)) {
        let is_concat = p.peek_is(&Tok::PipePipe);
        p.pos += 1;
        let (rty, rnull, _) = check_mul(
            p,
            ctx,
            scope,
            nullable_aliases,
            Some(if is_concat { FieldType::Text } else { ty }),
            flags,
        )?;
        if is_concat {
            if ty != FieldType::Text || rty != FieldType::Text {
                return Err(err("string concatenation `||` expects text operands"));
            }
            ty = FieldType::Text;
        } else if ty != rty || !matches!(ty, FieldType::I64 | FieldType::F64) {
            return Err(err(format!(
                "arithmetic expects matching numeric operands, got `{}` and `{}`",
                ty.as_str(),
                rty.as_str()
            )));
        }
        null |= rnull;
        lit_null = false;
    }
    Ok((ty, null, lit_null))
}

fn check_mul(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &BTreeMap<String, StructSchema>,
    nullable_aliases: &BTreeSet<String>,
    expected: Option<FieldType>,
    flags: &mut ExprFlags,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    let (mut ty, mut null, mut lit_null) =
        check_primary(p, ctx, scope, nullable_aliases, expected, flags)?;
    while matches!(p.peek(), Some(Tok::Star | Tok::Slash | Tok::Percent)) {
        p.pos += 1;
        let (rty, rnull, _) = check_primary(p, ctx, scope, nullable_aliases, Some(ty), flags)?;
        if ty != rty || !matches!(ty, FieldType::I64 | FieldType::F64) {
            return Err(err(format!(
                "arithmetic expects matching numeric operands, got `{}` and `{}`",
                ty.as_str(),
                rty.as_str()
            )));
        }
        null |= rnull;
        lit_null = false;
    }
    if p.peek_is(&Tok::DoubleColon) {
        if ctx.dialect != SqlDialect::Postgres {
            return Err(err("`::type` cast syntax is only supported in PostgreSQL dialect"));
        }
        p.pos += 1;
        let target = p.expect_ident()?;
        ty = parse_cast_type(&target)?;
        lit_null = false;
    }
    Ok((ty, null, lit_null))
}

fn parse_cast_type(raw: &str) -> Result<FieldType, SqlCheckError> {
    match raw.to_ascii_uppercase().as_str() {
        "BOOL" | "BOOLEAN" => Ok(FieldType::Bool),
        "INT" | "INTEGER" | "BIGINT" | "INT8" | "INT4" => Ok(FieldType::I64),
        "REAL" | "FLOAT" | "DOUBLE" | "NUMERIC" | "DECIMAL" | "FLOAT8" => Ok(FieldType::F64),
        "TEXT" | "VARCHAR" | "CHAR" => Ok(FieldType::Text),
        "BYTEA" | "BLOB" => Ok(FieldType::Bytes),
        other => Err(err(format!("unsupported CAST target type `{other}`"))),
    }
}

fn check_primary(
    p: &mut Parser<'_>,
    ctx: &mut CheckCtx<'_>,
    scope: &BTreeMap<String, StructSchema>,
    nullable_aliases: &BTreeSet<String>,
    expected: Option<FieldType>,
    flags: &mut ExprFlags,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    if p.peek_is(&Tok::Minus) {
        p.pos += 1;
        let (ty, nul, _) = check_primary(p, ctx, scope, nullable_aliases, expected, flags)?;
        if !matches!(ty, FieldType::I64 | FieldType::F64) {
            return Err(err("unary `-` expects numeric operand"));
        }
        return Ok((ty, nul, false));
    }
    match p.next() {
        Some(Tok::Int(_)) => Ok((FieldType::I64, false, false)),
        Some(Tok::Float(_)) => Ok((FieldType::F64, false, false)),
        Some(Tok::Str(_)) => Ok((FieldType::Text, false, false)),
        Some(t) if tok_as_param(t).is_some() => {
            let pk = tok_as_param(t).ok_or_else(|| err("invalid parameter"))?;
            if let Some(exp) = expected {
                ctx.record_param(pk, exp)?;
                Ok((exp, false, false))
            } else if let Some(prev) = ctx.param_ty(&pk) {
                Ok((prev, false, false))
            } else {
                Err(err(format!("cannot infer type for SQL parameter `{pk:?}`")))
            }
        }
        Some(Tok::LParen) => {
            let res = if p.peek_kw("SELECT") {
                let (_, cols) = check_select_with_union(p, ctx)?;
                if cols.len() != 1 {
                    return Err(err("scalar subquery must return exactly one column"));
                }
                (cols[0].ty, true, false)
            } else {
                check_expr(p, ctx, scope, nullable_aliases, expected, flags)?
            };
            p.expect_tok(&Tok::RParen)?;
            Ok(res)
        }
        Some(Tok::Ident(name)) => {
            let upper = name.to_ascii_uppercase();
            if upper == "TRUE" || upper == "FALSE" {
                return Ok((FieldType::Bool, false, false));
            }
            if upper == "NULL" {
                return Ok((expected.unwrap_or(FieldType::Text), true, true));
            }
            if upper == "EXISTS" {
                p.expect_tok(&Tok::LParen)?;
                let _ = check_select_with_union(p, ctx)?;
                p.expect_tok(&Tok::RParen)?;
                return Ok((FieldType::Bool, false, false));
            }
            if upper == "CASE" {
                let mut res_ty: Option<FieldType> = None;
                let mut res_null = false;
                let mut saw_when = false;
                while p.peek_kw("WHEN") {
                    saw_when = true;
                    p.pos += 1;
                    check_bool_expr(p, ctx, scope, nullable_aliases, flags)?;
                    p.expect_kw("THEN")?;
                    let (tty, tnul, tlit_null) =
                        check_expr(p, ctx, scope, nullable_aliases, res_ty.or(expected), flags)?;
                    if !tlit_null {
                        if let Some(prev) = res_ty {
                            if prev != tty {
                                return Err(err("CASE branch result type mismatch"));
                            }
                        } else {
                            res_ty = Some(tty);
                        }
                    }
                    res_null |= tnul;
                }
                if !saw_when {
                    return Err(err("CASE expression requires at least one WHEN branch"));
                }
                if p.peek_kw("ELSE") {
                    p.pos += 1;
                    let (ety, enul, elit_null) =
                        check_expr(p, ctx, scope, nullable_aliases, res_ty.or(expected), flags)?;
                    if !elit_null {
                        if let Some(prev) = res_ty {
                            if prev != ety {
                                return Err(err("CASE ELSE result type mismatch"));
                            }
                        } else {
                            res_ty = Some(ety);
                        }
                    }
                    res_null |= enul;
                } else {
                    res_null = true;
                }
                p.expect_kw("END")?;
                return Ok((res_ty.unwrap_or(FieldType::Text), res_null, false));
            }
            if upper == "CAST" {
                p.expect_tok(&Tok::LParen)?;
                let _ = check_expr(p, ctx, scope, nullable_aliases, None, flags)?;
                p.expect_kw("AS")?;
                let target = p.expect_ident()?;
                let ty = parse_cast_type(&target)?;
                p.expect_tok(&Tok::RParen)?;
                return Ok((ty, false, false));
            }
            if p.peek_is(&Tok::LParen) {
                p.pos += 1;
                let res = match upper.as_str() {
                    "COUNT" => {
                        if flags.in_agg {
                            return Err(err("nested aggregate function calls are not allowed"));
                        }
                        flags.saw_agg = true;
                        let prev = flags.in_agg;
                        flags.in_agg = true;
                        if p.peek_is(&Tok::Star) {
                            p.pos += 1;
                        } else {
                            if p.peek_kw("DISTINCT") {
                                p.pos += 1;
                            }
                            let _ = check_expr(p, ctx, scope, nullable_aliases, None, flags)?;
                        }
                        flags.in_agg = prev;
                        (FieldType::I64, false, false)
                    }
                    "SUM" | "MIN" | "MAX" => {
                        if flags.in_agg {
                            return Err(err("nested aggregate function calls are not allowed"));
                        }
                        flags.saw_agg = true;
                        let prev = flags.in_agg;
                        flags.in_agg = true;
                        let (ty, _, _) = check_expr(p, ctx, scope, nullable_aliases, None, flags)?;
                        flags.in_agg = prev;
                        if upper == "SUM" && !matches!(ty, FieldType::I64 | FieldType::F64) {
                            return Err(err("SUM expects numeric argument"));
                        }
                        (ty, true, false)
                    }
                    "AVG" => {
                        if flags.in_agg {
                            return Err(err("nested aggregate function calls are not allowed"));
                        }
                        flags.saw_agg = true;
                        let prev = flags.in_agg;
                        flags.in_agg = true;
                        let (ty, _, _) = check_expr(p, ctx, scope, nullable_aliases, None, flags)?;
                        flags.in_agg = prev;
                        if !matches!(ty, FieldType::I64 | FieldType::F64) {
                            return Err(err("AVG expects numeric argument"));
                        }
                        (FieldType::F64, true, false)
                    }
                    "COALESCE" => {
                        let mut cty = None;
                        let mut all_null = true;
                        loop {
                            let (aty, anul, alit_null) =
                                check_expr(p, ctx, scope, nullable_aliases, cty.or(expected), flags)?;
                            if !alit_null {
                                if let Some(prev) = cty {
                                    if prev != aty {
                                        return Err(err("COALESCE argument type mismatch"));
                                    }
                                } else {
                                    cty = Some(aty);
                                }
                            }
                            all_null &= anul;
                            if p.peek_is(&Tok::Comma) {
                                p.pos += 1;
                            } else {
                                break;
                            }
                        }
                        (cty.unwrap_or(FieldType::Text), all_null, false)
                    }
                    "LOWER" | "UPPER" => {
                        let (ty, nul, _) =
                            check_expr(p, ctx, scope, nullable_aliases, Some(FieldType::Text), flags)?;
                        if ty != FieldType::Text {
                            return Err(err(format!("{upper} expects text argument")));
                        }
                        (FieldType::Text, nul, false)
                    }
                    "LENGTH" => {
                        let (ty, nul, _) =
                            check_expr(p, ctx, scope, nullable_aliases, Some(FieldType::Text), flags)?;
                        if ty != FieldType::Text && ty != FieldType::Bytes {
                            return Err(err("LENGTH expects text or bytes argument"));
                        }
                        (FieldType::I64, nul, false)
                    }
                    "ABS" => {
                        let (ty, nul, _) = check_expr(p, ctx, scope, nullable_aliases, None, flags)?;
                        if !matches!(ty, FieldType::I64 | FieldType::F64) {
                            return Err(err("ABS expects numeric argument"));
                        }
                        (ty, nul, false)
                    }
                    other => return Err(err(format!("unsupported SQL function `{other}`"))),
                };
                p.expect_tok(&Tok::RParen)?;
                return Ok(res);
            }
            if p.peek_is(&Tok::Dot) {
                p.pos += 1;
                let col = p.expect_ident()?;
                let Some(schema) = scope.get(name.as_str()) else {
                    return Err(unknown_table_err(name, scope.keys().map(String::as_str)));
                };
                let (_, field) = lookup_column(schema, &col)?;
                let nullable = field.nullable || nullable_aliases.contains(name.as_str());
                if !flags.in_agg {
                    flags.non_agg_cols.push((name.clone(), field.name.clone()));
                }
                return Ok((field.ty, nullable, false));
            }
            let mut found = None;
            for (alias, schema) in scope {
                if let Some((_, field)) = schema.field(name) {
                    if found.is_some() {
                        return Err(err(format!(
                            "ambiguous column `{name}`; qualify with table alias"
                        )));
                    }
                    found = Some((
                        field.ty,
                        field.nullable || nullable_aliases.contains(alias.as_str()),
                        false,
                        alias.clone(),
                        field.name.clone(),
                    ));
                }
            }
            if let Some((ty, nul, lit_null, alias, cname)) = found {
                if !flags.in_agg {
                    flags.non_agg_cols.push((alias, cname));
                }
                Ok((ty, nul, lit_null))
            } else {
                let candidates: Vec<&str> = scope
                    .values()
                    .flat_map(|s| s.fields.iter().map(|f| f.name.as_str()))
                    .collect();
                Err(unknown_col_err(name, &candidates))
            }
        }
        other => Err(err(format!("unexpected token in SQL expression: `{other:?}`"))),
    }
}

fn lookup_table<'a>(
    schemas: &'a BTreeMap<&str, &'a StructSchema>,
    name: &str,
) -> Result<&'a StructSchema, SqlCheckError> {
    schemas
        .get(name)
        .copied()
        .ok_or_else(|| unknown_table_err(name, schemas.keys().copied()))
}

fn lookup_column<'a>(
    schema: &'a StructSchema,
    col: &str,
) -> Result<(usize, &'a SchemaField), SqlCheckError> {
    schema.field(col).ok_or_else(|| {
        let names: Vec<&str> = schema.fields.iter().map(|f| f.name.as_str()).collect();
        unknown_col_err(col, &names)
    })
}

fn unknown_table_err<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> SqlCheckError {
    let list: Vec<&str> = candidates.collect();
    if let Some(best) = nearest(name, &list) {
        err(format!("unknown table `{name}`; did you mean `{best}`?"))
    } else {
        err(format!("unknown table `{name}`"))
    }
}

fn unknown_col_err(name: &str, candidates: &[&str]) -> SqlCheckError {
    if let Some(best) = nearest(name, candidates) {
        err(format!("unknown column `{name}`; did you mean `{best}`?"))
    } else {
        err(format!("unknown column `{name}`"))
    }
}

fn nearest<'a>(query: &str, candidates: &[&'a str]) -> Option<&'a str> {
    candidates
        .iter()
        .copied()
        .map(|c| (levenshtein(query, c), c))
        .filter(|(d, _)| *d <= 3)
        .min_by_key(|(d, c)| (*d, *c))
        .map(|(_, c)| c)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut cur = vec![0; b_chars.len() + 1];
    for (i, ac) in a.chars().enumerate() {
        cur[0] = i + 1;
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = usize::from(!ac.eq_ignore_ascii_case(&bc));
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b_chars.len()]
}

fn parse_optional_alias(p: &mut Parser<'_>, stop_kws: &[&str]) -> Option<String> {
    if p.peek_kw("AS") {
        p.pos += 1;
        return p.expect_ident().ok();
    }
    if let Some(Tok::Ident(s)) = p.peek() {
        let up = s.to_ascii_uppercase();
        if !stop_kws.contains(&up.as_str()) {
            let alias = s.clone();
            p.pos += 1;
            return Some(alias);
        }
    }
    None
}

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(toks: &'a [Tok]) -> Self {
        Self { toks, pos: 0 }
    }
    fn peek(&self) -> Option<&'a Tok> {
        self.toks.get(self.pos)
    }
    fn next(&mut self) -> Option<&'a Tok> {
        let t = self.toks.get(self.pos)?;
        self.pos += 1;
        Some(t)
    }
    fn peek_is(&self, tok: &Tok) -> bool {
        self.peek() == Some(tok)
    }
    fn peek_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(s)) if s.eq_ignore_ascii_case(kw))
    }
    fn expect_kw(&mut self, kw: &str) -> Result<(), SqlCheckError> {
        if self.peek_kw(kw) {
            self.pos += 1;
            Ok(())
        } else {
            Err(err(format!("expected keyword `{kw}`, found `{:?}`", self.peek())))
        }
    }
    fn expect_tok(&mut self, tok: &Tok) -> Result<(), SqlCheckError> {
        if self.peek_is(tok) {
            self.pos += 1;
            Ok(())
        } else {
            Err(err(format!("expected `{tok:?}`, found `{:?}`", self.peek())))
        }
    }
    fn expect_ident(&mut self) -> Result<String, SqlCheckError> {
        match self.next() {
            Some(Tok::Ident(s)) => Ok(s.clone()),
            other => Err(err(format!("expected identifier, found `{other:?}`"))),
        }
    }
}
