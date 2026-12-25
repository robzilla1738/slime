//! Zero-dependency `comptime` SQL DDL & query typechecker against Slime struct schemas.

use std::collections::BTreeMap;
use std::fmt;

use crate::migrate::{FieldType, SchemaField, StructSchema};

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

/// Output column metadata inferred for a `SELECT` query.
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
    /// Inferred types of positional parameters (`$1`/`?1`, `$2`/`?2`, ...).
    pub params: Vec<FieldType>,
    /// Result columns (non-empty for `SELECT`).
    pub columns: Vec<ResultColumn>,
}

/// Diagnostic returned when SQL syntax, table/column names, or types fail checking.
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
    Param(usize),
    Star,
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

fn tokenize(sql: &str) -> Result<Vec<Tok>, SqlCheckError> {
    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'*' => {
                out.push(Tok::Star);
                i += 1;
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
            b'$' | b'?' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let idx: usize = sql[start..i]
                    .parse()
                    .ok()
                    .filter(|&n| n >= 1)
                    .ok_or_else(|| err("SQL parameter must be `$1`.. or `?1`.."))?;
                out.push(Tok::Param(idx));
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
                        let ch = sql[i..].chars().next().ok_or_else(|| err("invalid UTF-8 in SQL"))?;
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

fn err(msg: impl Into<String>) -> SqlCheckError {
    SqlCheckError { message: msg.into() }
}

/// Parses a SQL `CREATE TABLE` DDL statement into a [`StructSchema`].
pub fn parse_create_table(ddl: &str) -> Result<StructSchema, SqlCheckError> {
    let toks = tokenize(ddl)?;
    let mut p = Parser::new(&toks);
    p.expect_kw("CREATE")?;
    p.expect_kw("TABLE")?;
    let name = p.expect_ident()?;
    p.expect_tok(&Tok::LParen)?;
    let mut fields = Vec::new();
    while !p.peek_is(&Tok::RParen) {
        let col = p.expect_ident()?;
        let ty_kw = p.expect_ident()?.to_ascii_uppercase();
        let ty = match ty_kw.as_str() {
            "BOOL" | "BOOLEAN" => FieldType::Bool,
            "INT" | "INTEGER" | "BIGINT" | "I64" => FieldType::I64,
            "REAL" | "FLOAT" | "DOUBLE" | "F64" => {
                if p.peek_kw("PRECISION") {
                    p.pos += 1;
                }
                FieldType::F64
            }
            "TEXT" | "VARCHAR" | "STRING" => {
                if p.peek_is(&Tok::LParen) {
                    p.pos += 1;
                    let _ = p.next();
                    p.expect_tok(&Tok::RParen)?;
                }
                FieldType::Text
            }
            "BLOB" | "BYTEA" | "BYTES" => FieldType::Bytes,
            other => return Err(err(format!("unsupported SQL column type `{other}` on `{col}`"))),
        };
        let mut nullable = true;
        while !p.peek_is(&Tok::Comma) && !p.peek_is(&Tok::RParen) {
            if p.peek_kw("NOT") {
                p.pos += 1;
                p.expect_kw("NULL")?;
                nullable = false;
            } else if p.peek_kw("PRIMARY") {
                p.pos += 1;
                p.expect_kw("KEY")?;
                nullable = false;
            } else if p.peek_kw("UNIQUE") {
                p.pos += 1;
            } else {
                return Err(err(format!("unexpected column constraint near `{:?}`", p.peek())));
            }
        }
        fields.push(SchemaField {
            name: col,
            ty,
            nullable,
            default_val: None,
        });
        if p.peek_is(&Tok::Comma) {
            p.pos += 1;
        } else if !p.peek_is(&Tok::RParen) {
            return Err(err(format!("expected `,` or `)` in CREATE TABLE near `{:?}`", p.peek())));
        }
    }
    p.expect_tok(&Tok::RParen)?;
    Ok(StructSchema { name, fields })
}

/// Statically typechecks a SQL query (`SELECT`/`INSERT`/`UPDATE`/`DELETE`) against `schemas`.
pub fn check_sql(sql: &str, schemas: &[StructSchema]) -> Result<CheckedQuery, SqlCheckError> {
    let toks = tokenize(sql)?;
    let mut p = Parser::new(&toks);
    let schema_map: BTreeMap<&str, &StructSchema> =
        schemas.iter().map(|s| (s.name.as_str(), s)).collect();
    let mut param_types: BTreeMap<usize, FieldType> = BTreeMap::new();

    let result = if p.peek_kw("SELECT") {
        check_select(&mut p, &schema_map, &mut param_types)?
    } else if p.peek_kw("INSERT") {
        check_insert(&mut p, &schema_map, &mut param_types)?
    } else if p.peek_kw("UPDATE") {
        check_update(&mut p, &schema_map, &mut param_types)?
    } else if p.peek_kw("DELETE") {
        check_delete(&mut p, &schema_map, &mut param_types)?
    } else {
        return Err(err("expected SELECT, INSERT, UPDATE, or DELETE statement"));
    };

    if p.peek_is(&Tok::Semi) {
        p.pos += 1;
    }
    if p.pos < p.toks.len() {
        return Err(err(format!("unexpected trailing SQL token `{:?}`", p.peek())));
    }

    let max_param = param_types.keys().copied().max().unwrap_or(0);
    let mut params = Vec::with_capacity(max_param);
    for idx in 1..=max_param {
        let ty = param_types.get(&idx).copied().ok_or_else(|| {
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

fn check_select(
    p: &mut Parser<'_>,
    schemas: &BTreeMap<&str, &StructSchema>,
    params: &mut BTreeMap<usize, FieldType>,
) -> Result<(QueryKind, Vec<ResultColumn>), SqlCheckError> {
    p.expect_kw("SELECT")?;
    // Capture select projection token slice first so FROM/JOIN aliases are resolved before checking.
    let proj_start = p.pos;
    while p.pos < p.toks.len() && !p.peek_kw("FROM") {
        p.pos += 1;
    }
    let proj_end = p.pos;
    p.expect_kw("FROM")?;

    let mut scope: BTreeMap<String, &StructSchema> = BTreeMap::new();
    let mut ordered_tables: Vec<(&StructSchema, bool)> = Vec::new();
    let mut nullable_aliases: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    let base_name = p.expect_ident()?;
    let base_schema = lookup_table(schemas, &base_name)?;
    let base_alias = parse_optional_alias(p, &["JOIN", "LEFT", "INNER", "WHERE", "GROUP", "ORDER", "LIMIT"])
        .unwrap_or_else(|| base_name.clone());
    scope.insert(base_alias, base_schema);
    ordered_tables.push((base_schema, false));

    while p.peek_kw("JOIN") || p.peek_kw("INNER") || p.peek_kw("LEFT") {
        let is_left = p.peek_kw("LEFT");
        if p.peek_kw("LEFT") || p.peek_kw("INNER") {
            p.pos += 1;
        }
        p.expect_kw("JOIN")?;
        let jname = p.expect_ident()?;
        let jschema = lookup_table(schemas, &jname)?;
        let jalias = parse_optional_alias(p, &["ON", "JOIN", "LEFT", "INNER", "WHERE", "GROUP", "ORDER", "LIMIT"])
            .unwrap_or_else(|| jname.clone());
        if is_left {
            nullable_aliases.insert(jalias.clone());
        }
        scope.insert(jalias, jschema);
        ordered_tables.push((jschema, is_left));
        if p.peek_kw("ON") {
            p.pos += 1;
            check_bool_expr(p, &scope, &nullable_aliases, params)?;
        }
    }

    if p.peek_kw("WHERE") {
        p.pos += 1;
        check_bool_expr(p, &scope, &nullable_aliases, params)?;
    }
    if p.peek_kw("GROUP") {
        p.pos += 1;
        p.expect_kw("BY")?;
        loop {
            let _ = check_expr(p, &scope, &nullable_aliases, params, None)?;
            if p.peek_is(&Tok::Comma) {
                p.pos += 1;
            } else {
                break;
            }
        }
    }
    if p.peek_kw("ORDER") {
        p.pos += 1;
        p.expect_kw("BY")?;
        loop {
            let _ = check_expr(p, &scope, &nullable_aliases, params, None)?;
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
        let (lty, _, _) = check_expr(p, &scope, &nullable_aliases, params, Some(FieldType::I64))?;
        if lty != FieldType::I64 {
            return Err(err(format!("LIMIT expects integer, got `{}`", lty.as_str())));
        }
    }

    // Now typecheck projection expressions against resolved scope.
    let mut pp = Parser::new(&p.toks[proj_start..proj_end]);
    let mut columns = Vec::new();
    while pp.pos < pp.toks.len() {
        if pp.peek_is(&Tok::Star) {
            pp.pos += 1;
            for (t, is_left) in &ordered_tables {
                for f in &t.fields {
                    columns.push(ResultColumn {
                        name: f.name.clone(),
                        ty: f.ty,
                        nullable: f.nullable || *is_left,
                    });
                }
            }
        } else {
            let default_name = match (pp.peek(), pp.toks.get(pp.pos + 1), pp.toks.get(pp.pos + 2)) {
                (Some(Tok::Ident(_)), Some(Tok::Dot), Some(Tok::Ident(col))) => col.clone(),
                (Some(Tok::Ident(s)), _, _) => s.clone(),
                _ => format!("col_{}", columns.len()),
            };
            let (ty, nullable, _) = check_expr(&mut pp, &scope, &nullable_aliases, params, None)?;
            let name = if pp.peek_kw("AS") {
                pp.pos += 1;
                pp.expect_ident()?
            } else {
                default_name
            };
            columns.push(ResultColumn { name, ty, nullable });
        }
        if pp.peek_is(&Tok::Comma) {
            pp.pos += 1;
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
    Ok((QueryKind::Select, columns))
}

fn check_insert(
    p: &mut Parser<'_>,
    schemas: &BTreeMap<&str, &StructSchema>,
    params: &mut BTreeMap<usize, FieldType>,
) -> Result<(QueryKind, Vec<ResultColumn>), SqlCheckError> {
    p.expect_kw("INSERT")?;
    p.expect_kw("INTO")?;
    let tname = p.expect_ident()?;
    let schema = lookup_table(schemas, &tname)?;
    p.expect_tok(&Tok::LParen)?;
    let mut cols = Vec::new();
    while !p.peek_is(&Tok::RParen) {
        let cname = p.expect_ident()?;
        let (_, field) = lookup_column(schema, &cname)?;
        cols.push(field);
        if p.peek_is(&Tok::Comma) {
            p.pos += 1;
        } else if !p.peek_is(&Tok::RParen) {
            return Err(err(format!("expected `,` or `)` in INSERT column list near `{:?}`", p.peek())));
        }
    }
    p.expect_tok(&Tok::RParen)?;
    for f in &schema.fields {
        if !f.nullable && f.default_val.is_none() && !cols.iter().any(|c| c.name == f.name) {
            return Err(err(format!(
                "INSERT into `{tname}` omits required NOT NULL column `{}`",
                f.name
            )));
        }
    }
    p.expect_kw("VALUES")?;
    p.expect_tok(&Tok::LParen)?;
    let empty_scope = BTreeMap::new();
    let empty_null = std::collections::BTreeSet::new();
    let mut val_idx = 0;
    while !p.peek_is(&Tok::RParen) {
        let Some(field) = cols.get(val_idx) else {
            return Err(err(format!("INSERT into `{tname}` supplies too many VALUES")));
        };
        let (vty, vnull, _) = check_expr(p, &empty_scope, &empty_null, params, Some(field.ty))?;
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
            return Err(err(format!("expected `,` or `)` in INSERT VALUES near `{:?}`", p.peek())));
        }
    }
    p.expect_tok(&Tok::RParen)?;
    if val_idx != cols.len() {
        return Err(err(format!(
            "INSERT into `{tname}` expects {} VALUES, got {val_idx}",
            cols.len()
        )));
    }
    Ok((QueryKind::Insert, Vec::new()))
}

fn check_update(
    p: &mut Parser<'_>,
    schemas: &BTreeMap<&str, &StructSchema>,
    params: &mut BTreeMap<usize, FieldType>,
) -> Result<(QueryKind, Vec<ResultColumn>), SqlCheckError> {
    p.expect_kw("UPDATE")?;
    let tname = p.expect_ident()?;
    let schema = lookup_table(schemas, &tname)?;
    let alias = parse_optional_alias(p, &["SET"]).unwrap_or_else(|| tname.clone());
    let mut scope = BTreeMap::new();
    scope.insert(alias, schema);
    let empty_null = std::collections::BTreeSet::new();
    p.expect_kw("SET")?;
    loop {
        let cname = p.expect_ident()?;
        let (_, field) = lookup_column(schema, &cname)?;
        p.expect_tok(&Tok::Eq)?;
        let (vty, vnull, _) = check_expr(p, &scope, &empty_null, params, Some(field.ty))?;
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
    if p.peek_kw("WHERE") {
        p.pos += 1;
        check_bool_expr(p, &scope, &empty_null, params)?;
    }
    Ok((QueryKind::Update, Vec::new()))
}

fn check_delete(
    p: &mut Parser<'_>,
    schemas: &BTreeMap<&str, &StructSchema>,
    params: &mut BTreeMap<usize, FieldType>,
) -> Result<(QueryKind, Vec<ResultColumn>), SqlCheckError> {
    p.expect_kw("DELETE")?;
    p.expect_kw("FROM")?;
    let tname = p.expect_ident()?;
    let schema = lookup_table(schemas, &tname)?;
    let alias = parse_optional_alias(p, &["WHERE"]).unwrap_or_else(|| tname.clone());
    let mut scope = BTreeMap::new();
    scope.insert(alias, schema);
    let empty_null = std::collections::BTreeSet::new();
    if p.peek_kw("WHERE") {
        p.pos += 1;
        check_bool_expr(p, &scope, &empty_null, params)?;
    }
    Ok((QueryKind::Delete, Vec::new()))
}

fn check_bool_expr(
    p: &mut Parser<'_>,
    scope: &BTreeMap<String, &StructSchema>,
    nullable_aliases: &std::collections::BTreeSet<String>,
    params: &mut BTreeMap<usize, FieldType>,
) -> Result<(), SqlCheckError> {
    let (ty, _, _) = check_expr(p, scope, nullable_aliases, params, Some(FieldType::Bool))?;
    if ty != FieldType::Bool {
        return Err(err(format!("expected boolean predicate, got `{}`", ty.as_str())));
    }
    Ok(())
}

fn check_expr(
    p: &mut Parser<'_>,
    scope: &BTreeMap<String, &StructSchema>,
    nullable_aliases: &std::collections::BTreeSet<String>,
    params: &mut BTreeMap<usize, FieldType>,
    expected: Option<FieldType>,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    let (mut lhs_ty, mut lhs_null, mut lhs_lit_null) =
        check_and(p, scope, nullable_aliases, params, expected)?;
    while p.peek_kw("OR") {
        p.pos += 1;
        let (rhs_ty, rhs_null, _) =
            check_and(p, scope, nullable_aliases, params, Some(FieldType::Bool))?;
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
    scope: &BTreeMap<String, &StructSchema>,
    nullable_aliases: &std::collections::BTreeSet<String>,
    params: &mut BTreeMap<usize, FieldType>,
    expected: Option<FieldType>,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    let (mut lhs_ty, mut lhs_null, mut lhs_lit_null) =
        check_cmp(p, scope, nullable_aliases, params, expected)?;
    while p.peek_kw("AND") {
        p.pos += 1;
        let (rhs_ty, rhs_null, _) =
            check_cmp(p, scope, nullable_aliases, params, Some(FieldType::Bool))?;
        if lhs_ty != FieldType::Bool || rhs_ty != FieldType::Bool {
            return Err(err("AND operands must be bool"));
        }
        lhs_ty = FieldType::Bool;
        lhs_null |= rhs_null;
        lhs_lit_null = false;
    }
    Ok((lhs_ty, lhs_null, lhs_lit_null))
}

fn check_cmp(
    p: &mut Parser<'_>,
    scope: &BTreeMap<String, &StructSchema>,
    nullable_aliases: &std::collections::BTreeSet<String>,
    params: &mut BTreeMap<usize, FieldType>,
    expected: Option<FieldType>,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    // Avoid leaking `Bool` from WHERE/ON/AND/OR into a leading parameter in `WHERE $1 = col`.
    let deferred_param = matches!(p.peek(), Some(Tok::Param(_)))
        && matches!(
            p.toks.get(p.pos + 1),
            Some(Tok::Eq | Tok::Neq | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge)
        );
    if deferred_param {
        let Some(Tok::Param(idx)) = p.next() else {
            unreachable!()
        };
        p.pos += 1; // comparison operator
        let (rhs_ty, _, _) = check_add(p, scope, nullable_aliases, params, None)?;
        if let Some(&prev) = params.get(idx) {
            if prev != rhs_ty {
                return Err(err(format!(
                    "parameter `${idx}` used with conflicting types `{}` and `{}`",
                    prev.as_str(),
                    rhs_ty.as_str()
                )));
            }
        } else {
            params.insert(*idx, rhs_ty);
        }
        return Ok((FieldType::Bool, false, false));
    }
    let (lhs_ty, lhs_null, lhs_lit_null) = check_add(p, scope, nullable_aliases, params, expected)?;
    if p.peek_kw("IS") {
        p.pos += 1;
        if p.peek_kw("NOT") {
            p.pos += 1;
        }
        p.expect_kw("NULL")?;
        return Ok((FieldType::Bool, false, false));
    }
    let is_cmp = matches!(
        p.peek(),
        Some(Tok::Eq | Tok::Neq | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge)
    );
    if is_cmp {
        p.pos += 1;
        let (rhs_ty, _, rhs_lit_null) =
            check_add(p, scope, nullable_aliases, params, Some(lhs_ty))?;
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
    scope: &BTreeMap<String, &StructSchema>,
    nullable_aliases: &std::collections::BTreeSet<String>,
    params: &mut BTreeMap<usize, FieldType>,
    expected: Option<FieldType>,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    let (mut ty, mut null, mut lit_null) =
        check_primary(p, scope, nullable_aliases, params, expected)?;
    while matches!(p.peek(), Some(Tok::Plus | Tok::Minus)) {
        p.pos += 1;
        let (rty, rnull, _) = check_primary(p, scope, nullable_aliases, params, Some(ty))?;
        if ty != rty || !matches!(ty, FieldType::I64 | FieldType::F64) {
            return Err(err(format!(
                "arithmetic expects matching numeric operands, got `{}` and `{}`",
                ty.as_str(),
                rty.as_str()
            )));
        }
        ty = rty;
        null |= rnull;
        lit_null = false;
    }
    Ok((ty, null, lit_null))
}

fn check_primary(
    p: &mut Parser<'_>,
    scope: &BTreeMap<String, &StructSchema>,
    nullable_aliases: &std::collections::BTreeSet<String>,
    params: &mut BTreeMap<usize, FieldType>,
    expected: Option<FieldType>,
) -> Result<(FieldType, bool, bool), SqlCheckError> {
    match p.next() {
        Some(Tok::Int(_)) => Ok((FieldType::I64, false, false)),
        Some(Tok::Float(_)) => Ok((FieldType::F64, false, false)),
        Some(Tok::Str(_)) => Ok((FieldType::Text, false, false)),
        Some(Tok::Param(idx)) => {
            if let Some(exp) = expected {
                if let Some(&prev) = params.get(idx) {
                    if prev != exp {
                        return Err(err(format!(
                            "parameter `${idx}` used with conflicting types `{}` and `{}`",
                            prev.as_str(),
                            exp.as_str()
                        )));
                    }
                } else {
                    params.insert(*idx, exp);
                }
                Ok((exp, false, false))
            } else if let Some(&prev) = params.get(idx) {
                Ok((prev, false, false))
            } else {
                Err(err(format!("cannot infer type for SQL parameter `${idx}`")))
            }
        }
        Some(Tok::LParen) => {
            let res = check_expr(p, scope, nullable_aliases, params, expected)?;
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
            if p.peek_is(&Tok::LParen) {
                // Aggregate call: COUNT(*), COUNT(col), SUM(col), AVG(col), MIN(col), MAX(col).
                p.pos += 1;
                let res = match upper.as_str() {
                    "COUNT" => {
                        if p.peek_is(&Tok::Star) {
                            p.pos += 1;
                        } else {
                            let _ = check_expr(p, scope, nullable_aliases, params, None)?;
                        }
                        (FieldType::I64, false, false)
                    }
                    "SUM" | "MIN" | "MAX" => {
                        let (ty, _, _) = check_expr(p, scope, nullable_aliases, params, None)?;
                        (ty, true, false)
                    }
                    "AVG" => {
                        let (ty, _, _) = check_expr(p, scope, nullable_aliases, params, None)?;
                        if !matches!(ty, FieldType::I64 | FieldType::F64) {
                            return Err(err("AVG expects numeric argument"));
                        }
                        (FieldType::F64, true, false)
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
                return Ok((field.ty, nullable, false));
            }
            // Unqualified column lookup across tables in scope.
            let mut found = None;
            for (alias, schema) in scope {
                if let Some((_, field)) = schema.field(name) {
                    if found.is_some() {
                        return Err(err(format!("ambiguous column `{name}`; qualify with table alias")));
                    }
                    found = Some((field.ty, field.nullable || nullable_aliases.contains(alias.as_str()), false));
                }
            }
            if let Some(hit) = found {
                Ok(hit)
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
