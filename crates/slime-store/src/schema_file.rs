//! Project `.sql` schema file loader, multi-statement DDL parser, schema drift diff,
//! and Slime row-struct type generator.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::migrate::{FieldType, SchemaField, SqlValue, StructSchema};
use crate::sql_check::{
    check_sql_dialect, CheckedQuery, ResultColumn, SqlCheckError, SqlDialect,
};

/// Secondary or unique index parsed from a `.sql` schema file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexDef {
    /// Index name.
    pub name: String,
    /// Target table name.
    pub table: String,
    /// Indexed column names in order.
    pub columns: Vec<String>,
    /// Whether the index enforces uniqueness.
    pub unique: bool,
}

/// Foreign key constraint parsed from a `.sql` schema file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignKeyDef {
    /// Source table name.
    pub table: String,
    /// Source column name(s).
    pub columns: Vec<String>,
    /// Referenced table name.
    pub ref_table: String,
    /// Referenced column name(s).
    pub ref_columns: Vec<String>,
}

/// Parsed multi-table project schema file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SchemaFile {
    /// Tables in declaration order.
    pub tables: Vec<StructSchema>,
    /// Primary key columns per table name.
    pub primary_keys: BTreeMap<String, Vec<String>>,
    /// Declared indexes.
    pub indexes: Vec<IndexDef>,
    /// Declared foreign keys.
    pub foreign_keys: Vec<ForeignKeyDef>,
}

impl SchemaFile {
    /// Looks up a table schema by name.
    pub fn table(&self, name: &str) -> Option<&StructSchema> {
        self.tables.iter().find(|t| t.name == name)
    }

    /// Checks a SQL query against every table in this schema file under `dialect`.
    pub fn check_query(&self, sql: &str, dialect: SqlDialect) -> Result<CheckedQuery, SqlCheckError> {
        check_sql_dialect(sql, &self.tables, dialect)
    }
}

/// Column-level difference between an expected and live schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnDiff {
    /// Table name.
    pub table: String,
    /// Column name.
    pub column: String,
    /// Human-readable mismatch description.
    pub reason: String,
}

/// Full diff report produced by [`diff_schemas`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchemaDiff {
    /// Tables present in `expected` but missing from `actual`.
    pub missing_tables: Vec<String>,
    /// Tables present in `actual` but absent from `expected`.
    pub extra_tables: Vec<String>,
    /// Column additions, removals, type mismatches, or nullability mismatches.
    pub column_diffs: Vec<ColumnDiff>,
}

impl SchemaDiff {
    /// Returns `true` when `expected` and `actual` match with zero differences.
    pub fn is_clean(&self) -> bool {
        self.missing_tables.is_empty()
            && self.extra_tables.is_empty()
            && self.column_diffs.is_empty()
    }
}

/// Loads and parses a `.sql` schema file kept in the project.
pub fn load_schema_file(path: impl AsRef<Path>) -> Result<SchemaFile, SqlCheckError> {
    let text = fs::read_to_string(path.as_ref()).map_err(|e| SqlCheckError {
        message: format!("failed to read schema file `{}`: {e}", path.as_ref().display()),
    })?;
    parse_schema_sql(&text)
}

/// Parses a multi-statement `.sql` schema file (`CREATE TABLE`, `ALTER TABLE`, `CREATE INDEX`, `DROP TABLE`).
pub fn parse_schema_sql(sql: &str) -> Result<SchemaFile, SqlCheckError> {
    let mut schema = SchemaFile::default();
    for stmt in crate::db_iface::split_sql_statements(sql) {
        let toks = crate::sql_check::tokenize_public(&stmt)?;
        let Some(kw1) = toks.first().map(|s| s.to_ascii_uppercase()) else {
            continue;
        };
        if kw1 == "CREATE" {
            let Some(kw2) = toks.get(1).map(|s| s.to_ascii_uppercase()) else {
                return Err(err("incomplete CREATE statement in schema file"));
            };
            if kw2 == "TABLE" || kw2 == "TEMP" || kw2 == "TEMPORARY" {
                let mut kw_idx = if kw2 == "TEMP" || kw2 == "TEMPORARY" { 3 } else { 2 };
                let if_not_exists = toks.get(kw_idx).is_some_and(|s| s.eq_ignore_ascii_case("IF"))
                    && toks.get(kw_idx + 1).is_some_and(|s| s.eq_ignore_ascii_case("NOT"))
                    && toks.get(kw_idx + 2).is_some_and(|s| s.eq_ignore_ascii_case("EXISTS"));
                if if_not_exists {
                    kw_idx += 3;
                }
                let _ = kw_idx;
                let (tbl, pks, fks) = parse_create_table_full(&stmt)?;
                if schema.tables.iter().any(|t| t.name == tbl.name) {
                    if !if_not_exists {
                        return Err(err(format!("duplicate table `{}` in schema file", tbl.name)));
                    }
                    continue;
                }
                if !pks.is_empty() {
                    schema.primary_keys.insert(tbl.name.clone(), pks);
                }
                schema.foreign_keys.extend(fks);
                schema.tables.push(tbl);
            } else if kw2 == "INDEX" || kw2 == "UNIQUE" {
                schema.indexes.push(parse_create_index(&stmt)?);
            } else {
                return Err(err(format!("unsupported CREATE target `{kw2}` in schema file")));
            }
        } else if kw1 == "ALTER" {
            apply_alter_table(&mut schema, &stmt)?;
        } else if kw1 == "DROP" {
            let target = toks.get(1).map(|s| s.to_ascii_uppercase()).unwrap_or_default();
            if target == "TABLE" {
                let mut idx = 2usize;
                if toks.get(idx).is_some_and(|s| s.eq_ignore_ascii_case("IF"))
                    && toks.get(idx + 1).is_some_and(|s| s.eq_ignore_ascii_case("EXISTS"))
                {
                    idx += 2;
                }
                let Some(tname) = toks.get(idx) else {
                    return Err(err("expected table name in DROP TABLE"));
                };
                let tname = strip_ident_quotes(tname);
                schema.tables.retain(|t| t.name != tname);
                schema.primary_keys.remove(&tname);
                schema.indexes.retain(|ix| ix.table != tname);
                schema.foreign_keys.retain(|fk| fk.table != tname);
            } else if target == "INDEX" {
                let mut idx = 2usize;
                if toks.get(idx).is_some_and(|s| s.eq_ignore_ascii_case("IF"))
                    && toks.get(idx + 1).is_some_and(|s| s.eq_ignore_ascii_case("EXISTS"))
                {
                    idx += 2;
                }
                let Some(iname) = toks.get(idx) else {
                    return Err(err("expected index name in DROP INDEX"));
                };
                let iname = strip_ident_quotes(iname);
                schema.indexes.retain(|ix| ix.name != iname);
            } else {
                return Err(err(format!("unsupported DROP target `{target}` in schema file")));
            }
        } else if kw1 == "PRAGMA" || kw1 == "SET" {
            // Allow dialect preamble lines inside project schema files.
        } else {
            return Err(err(format!(
                "unsupported statement in schema file: `{}`",
                stmt.chars().take(48).collect::<String>()
            )));
        }
    }
    Ok(schema)
}

/// Checks a SQL query against a `.sql` schema file on disk.
pub fn check_query_against_schema_file(
    sql: &str,
    schema_path: impl AsRef<Path>,
    dialect: SqlDialect,
) -> Result<CheckedQuery, SqlCheckError> {
    let schema = load_schema_file(schema_path)?;
    schema.check_query(sql, dialect)
}

/// Compares `expected` and `actual` schemas and returns every missing/extra table or column diff.
pub fn diff_schemas(expected: &[StructSchema], actual: &[StructSchema]) -> SchemaDiff {
    let exp_map: BTreeMap<&str, &StructSchema> =
        expected.iter().map(|t| (t.name.as_str(), t)).collect();
    let act_map: BTreeMap<&str, &StructSchema> =
        actual.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut diff = SchemaDiff::default();
    for (&tname, &et) in &exp_map {
        let Some(&at) = act_map.get(tname) else {
            diff.missing_tables.push(tname.to_owned());
            continue;
        };
        let act_cols: BTreeMap<&str, &SchemaField> =
            at.fields.iter().map(|f| (f.name.as_str(), f)).collect();
        let mut seen = BTreeSet::new();
        for ef in &et.fields {
            seen.insert(ef.name.as_str());
            let Some(&af) = act_cols.get(ef.name.as_str()) else {
                diff.column_diffs.push(ColumnDiff {
                    table: tname.to_owned(),
                    column: ef.name.clone(),
                    reason: "missing column in live schema".into(),
                });
                continue;
            };
            if af.ty != ef.ty {
                diff.column_diffs.push(ColumnDiff {
                    table: tname.to_owned(),
                    column: ef.name.clone(),
                    reason: format!("type mismatch: expected `{}`, live `{}`", ef.ty.as_str(), af.ty.as_str()),
                });
            }
            if af.nullable != ef.nullable {
                diff.column_diffs.push(ColumnDiff {
                    table: tname.to_owned(),
                    column: ef.name.clone(),
                    reason: format!(
                        "nullability mismatch: expected nullable={}, live nullable={}",
                        ef.nullable, af.nullable
                    ),
                });
            }
        }
        for af in &at.fields {
            if !seen.contains(af.name.as_str()) {
                diff.column_diffs.push(ColumnDiff {
                    table: tname.to_owned(),
                    column: af.name.clone(),
                    reason: "extra column in live schema".into(),
                });
            }
        }
    }
    for &tname in act_map.keys() {
        if !exp_map.contains_key(tname) {
            diff.extra_tables.push(tname.to_owned());
        }
    }
    diff
}

/// Renders an inferred Slime struct definition for a checked `SELECT` query's result rows.
pub fn slime_row_struct(query: &CheckedQuery, struct_name: &str) -> String {
    let mut out = format!("pub struct {struct_name} {{\n");
    for col in &query.columns {
        out.push_str("    pub ");
        out.push_str(&col.name);
        out.push_str(": ");
        out.push_str(&slime_field_type(col));
        out.push_str(",\n");
    }
    out.push('}');
    out
}

fn slime_field_type(col: &ResultColumn) -> String {
    let base = match col.ty {
        FieldType::Bool => "bool",
        FieldType::I64 => "i64",
        FieldType::F64 => "f64",
        FieldType::Text => "String",
        FieldType::Bytes => "Vec<u8>",
    };
    if col.nullable {
        format!("Option<{base}>")
    } else {
        base.to_owned()
    }
}

fn err(msg: impl Into<String>) -> SqlCheckError {
    SqlCheckError {
        message: msg.into(),
    }
}

fn strip_ident_quotes(s: &str) -> String {
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'`' && bytes[bytes.len() - 1] == b'`'))
    {
        s[1..s.len() - 1].to_owned()
    } else {
        s.to_owned()
    }
}

fn map_sql_type_name(raw: &str) -> Result<FieldType, SqlCheckError> {
    match raw.to_ascii_uppercase().as_str() {
        "BOOL" | "BOOLEAN" | "TINYINT" => Ok(FieldType::Bool),
        "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "MEDIUMINT" | "INT2" | "INT4" | "INT8"
        | "SERIAL" | "BIGSERIAL" | "SMALLSERIAL" | "I64" | "BIGINT_UNSIGNED" => Ok(FieldType::I64),
        "REAL" | "FLOAT" | "FLOAT4" | "FLOAT8" | "DOUBLE" | "DECIMAL" | "NUMERIC" | "F64" => {
            Ok(FieldType::F64)
        }
        "TEXT" | "VARCHAR" | "CHAR" | "CHARACTER" | "STRING" | "UUID" | "JSON" | "JSONB"
        | "TIMESTAMP" | "TIMESTAMPTZ" | "DATETIME" | "DATE" | "TIME" => Ok(FieldType::Text),
        "BLOB" | "BYTEA" | "BINARY" | "VARBINARY" | "BYTES" => Ok(FieldType::Bytes),
        other => Err(err(format!("unsupported SQL column type `{other}`"))),
    }
}

fn parse_default_literal(toks: &[String], pos: &mut usize) -> Result<Option<SqlValue>, SqlCheckError> {
    let Some(raw) = toks.get(*pos) else {
        return Err(err("expected value after DEFAULT"));
    };
    *pos += 1;
    let upper = raw.to_ascii_uppercase();
    if upper == "NULL" {
        return Ok(Some(SqlValue::Null));
    }
    if upper == "TRUE" {
        return Ok(Some(SqlValue::Bool(true)));
    }
    if upper == "FALSE" {
        return Ok(Some(SqlValue::Bool(false)));
    }
    if raw == "-" || raw == "+" {
        let sign = if raw == "-" { -1 } else { 1 };
        let Some(num) = toks.get(*pos) else {
            return Err(err("expected number after sign in DEFAULT"));
        };
        *pos += 1;
        if num.contains('.') {
            let v = num
                .parse::<f64>()
                .map_err(|_| err(format!("invalid float DEFAULT `{num}`")))?;
            return Ok(Some(SqlValue::F64(if sign < 0 { -v } else { v })));
        }
        let v = num
            .parse::<i64>()
            .map_err(|_| err(format!("invalid integer DEFAULT `{num}`")))?;
        return Ok(Some(SqlValue::I64(v.saturating_mul(sign))));
    }
    if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
        return Ok(Some(SqlValue::Text(raw[1..raw.len() - 1].replace("''", "'"))));
    }
    if raw.contains('.') {
        if let Ok(f) = raw.parse::<f64>() {
            return Ok(Some(SqlValue::F64(f)));
        }
    }
    if let Ok(i) = raw.parse::<i64>() {
        return Ok(Some(SqlValue::I64(i)));
    }
    // Function defaults such as CURRENT_TIMESTAMP / NOW() are treated as non-null text expressions.
    if toks.get(*pos).map(String::as_str) == Some("(") {
        let mut depth = 0usize;
        while let Some(t) = toks.get(*pos) {
            if t == "(" {
                depth += 1;
            } else if t == ")" {
                depth = depth.saturating_sub(1);
                *pos += 1;
                if depth == 0 {
                    break;
                }
                continue;
            }
            *pos += 1;
        }
    }
    Ok(Some(SqlValue::Text(raw.clone())))
}

fn parse_column_def(
    toks: &[String],
    pos: &mut usize,
    table_name: &str,
    pks: &mut Vec<String>,
    fks: &mut Vec<ForeignKeyDef>,
) -> Result<SchemaField, SqlCheckError> {
    let col = strip_ident_quotes(
        toks.get(*pos)
            .ok_or_else(|| err("expected column name in CREATE TABLE"))?,
    );
    *pos += 1;
    let ty_tok = toks
        .get(*pos)
        .ok_or_else(|| err(format!("expected column type for `{col}`")))?;
    *pos += 1;
    let ty = map_sql_type_name(ty_tok)?;
    // Handle multi-word types like `CHARACTER VARYING(100)` or `DOUBLE PRECISION`
    // before skipping the optional `(len)` / `(prec, scale)` modifier.
    if toks
        .get(*pos)
        .is_some_and(|s| s.eq_ignore_ascii_case("PRECISION") || s.eq_ignore_ascii_case("VARYING"))
    {
        *pos += 1;
    }
    if toks.get(*pos).map(String::as_str) == Some("(") {
        let mut depth = 0usize;
        while let Some(t) = toks.get(*pos) {
            *pos += 1;
            if t == "(" {
                depth += 1;
            } else if t == ")" {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
        }
    }
    if toks
        .get(*pos)
        .is_some_and(|s| s.eq_ignore_ascii_case("UNSIGNED"))
    {
        *pos += 1;
    }
    let mut nullable = true;
    let mut default_val = None;
    while let Some(t) = toks.get(*pos) {
        if t == "," || t == ")" {
            break;
        }
        let up = t.to_ascii_uppercase();
        if up == "NOT" {
            *pos += 1;
            if !toks.get(*pos).is_some_and(|s| s.eq_ignore_ascii_case("NULL")) {
                return Err(err(format!("expected NULL after NOT on column `{col}`")));
            }
            *pos += 1;
            nullable = false;
        } else if up == "NULL" {
            *pos += 1;
            nullable = true;
        } else if up == "PRIMARY" {
            *pos += 1;
            if !toks.get(*pos).is_some_and(|s| s.eq_ignore_ascii_case("KEY")) {
                return Err(err(format!("expected KEY after PRIMARY on column `{col}`")));
            }
            *pos += 1;
            nullable = false;
            pks.push(col.clone());
        } else if up == "AUTOINCREMENT" || up == "AUTO_INCREMENT" || up == "UNIQUE" {
            *pos += 1;
        } else if up == "DEFAULT" {
            *pos += 1;
            default_val = parse_default_literal(toks, pos)?;
        } else if up == "REFERENCES" {
            *pos += 1;
            let ref_table = strip_ident_quotes(
                toks.get(*pos)
                    .ok_or_else(|| err("expected table name after REFERENCES"))?,
            );
            *pos += 1;
            let mut ref_columns = Vec::new();
            if toks.get(*pos).map(String::as_str) == Some("(") {
                *pos += 1;
                while let Some(rt) = toks.get(*pos) {
                    if rt == ")" {
                        *pos += 1;
                        break;
                    }
                    if rt != "," {
                        ref_columns.push(strip_ident_quotes(rt));
                    }
                    *pos += 1;
                }
            }
            fks.push(ForeignKeyDef {
                table: table_name.to_owned(),
                columns: vec![col.clone()],
                ref_table,
                ref_columns,
            });
        } else if up == "CHECK" {
            *pos += 1;
            skip_balanced_parens(toks, pos)?;
        } else if up == "ON" {
            // ON DELETE / ON UPDATE CASCADE / SET NULL / RESTRICT
            *pos += 1;
            if toks.get(*pos).is_some() {
                *pos += 1;
            }
            if toks.get(*pos).is_some_and(|s| s.eq_ignore_ascii_case("SET") || s.eq_ignore_ascii_case("NO")) {
                *pos += 1;
            }
            if toks.get(*pos).is_some() {
                *pos += 1;
            }
        } else if up == "GENERATED" || up == "ALWAYS" || up == "AS" || up == "IDENTITY" || up == "STORED" || up == "VIRTUAL" || up == "COLLATE" {
            *pos += 1;
            if up == "COLLATE" && toks.get(*pos).is_some() {
                *pos += 1;
            }
        } else if up == "CONSTRAINT" {
            *pos += 1;
            if toks.get(*pos).is_some() {
                *pos += 1;
            }
        } else {
            return Err(err(format!("unexpected column constraint `{t}` on `{col}`")));
        }
    }
    Ok(SchemaField {
        name: col,
        ty,
        nullable,
        default_val,
    })
}

fn skip_balanced_parens(toks: &[String], pos: &mut usize) -> Result<(), SqlCheckError> {
    if toks.get(*pos).map(String::as_str) != Some("(") {
        return Err(err("expected `(`"));
    }
    let mut depth = 0usize;
    while let Some(t) = toks.get(*pos) {
        *pos += 1;
        if t == "(" {
            depth += 1;
        } else if t == ")" {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Ok(());
            }
        }
    }
    Err(err("unterminated `(` in schema file"))
}

fn parse_ident_list(toks: &[String], pos: &mut usize) -> Result<Vec<String>, SqlCheckError> {
    if toks.get(*pos).map(String::as_str) != Some("(") {
        return Err(err("expected `(` for column list"));
    }
    *pos += 1;
    let mut out = Vec::new();
    while let Some(t) = toks.get(*pos) {
        *pos += 1;
        if t == ")" {
            return Ok(out);
        }
        if t == "," {
            continue;
        }
        out.push(strip_ident_quotes(t));
    }
    Err(err("unterminated column list in schema file"))
}

fn parse_create_table_full(
    stmt: &str,
) -> Result<(StructSchema, Vec<String>, Vec<ForeignKeyDef>), SqlCheckError> {
    let toks = crate::sql_check::tokenize_public(stmt)?;
    let mut pos = 0usize;
    if !toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("CREATE")) {
        return Err(err("expected CREATE"));
    }
    pos += 1;
    if toks
        .get(pos)
        .is_some_and(|s| s.eq_ignore_ascii_case("TEMP") || s.eq_ignore_ascii_case("TEMPORARY"))
    {
        pos += 1;
    }
    if !toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("TABLE")) {
        return Err(err("expected TABLE"));
    }
    pos += 1;
    if toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("IF")) {
        pos += 1;
        if !toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("NOT")) {
            return Err(err("expected NOT after IF"));
        }
        pos += 1;
        if !toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("EXISTS")) {
            return Err(err("expected EXISTS after IF NOT"));
        }
        pos += 1;
    }
    let name = strip_ident_quotes(
        toks.get(pos)
            .ok_or_else(|| err("expected table name in CREATE TABLE"))?,
    );
    pos += 1;
    if toks.get(pos).map(String::as_str) != Some("(") {
        return Err(err("expected `(` in CREATE TABLE"));
    }
    pos += 1;

    let mut fields = Vec::new();
    let mut pks = Vec::new();
    let mut fks = Vec::new();
    let mut seen_cols = BTreeSet::new();

    while let Some(t) = toks.get(pos) {
        if t == ")" {
            break;
        }
        let up = t.to_ascii_uppercase();
        if up == "CONSTRAINT" {
            pos += 2;
            continue;
        }
        if up == "PRIMARY" {
            pos += 1;
            if !toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("KEY")) {
                return Err(err("expected KEY after PRIMARY"));
            }
            pos += 1;
            let cols = parse_ident_list(&toks, &mut pos)?;
            for pkc in &cols {
                if let Some(f) = fields.iter_mut().find(|f: &&mut SchemaField| f.name == *pkc) {
                    f.nullable = false;
                }
            }
            pks.extend(cols);
        } else if up == "UNIQUE" {
            pos += 1;
            let _ = parse_ident_list(&toks, &mut pos)?;
        } else if up == "CHECK" {
            pos += 1;
            skip_balanced_parens(&toks, &mut pos)?;
        } else if up == "FOREIGN" {
            pos += 1;
            if !toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("KEY")) {
                return Err(err("expected KEY after FOREIGN"));
            }
            pos += 1;
            let cols = parse_ident_list(&toks, &mut pos)?;
            if !toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("REFERENCES")) {
                return Err(err("expected REFERENCES after FOREIGN KEY (...)"));
            }
            pos += 1;
            let ref_table = strip_ident_quotes(
                toks.get(pos)
                    .ok_or_else(|| err("expected referenced table"))?,
            );
            pos += 1;
            let ref_columns = if toks.get(pos).map(String::as_str) == Some("(") {
                parse_ident_list(&toks, &mut pos)?
            } else {
                Vec::new()
            };
            while let Some(extra) = toks.get(pos) {
                if extra == "," || extra == ")" {
                    break;
                }
                pos += 1;
            }
            fks.push(ForeignKeyDef {
                table: name.clone(),
                columns: cols,
                ref_table,
                ref_columns,
            });
        } else {
            let field = parse_column_def(&toks, &mut pos, &name, &mut pks, &mut fks)?;
            if !seen_cols.insert(field.name.clone()) {
                return Err(err(format!(
                    "duplicate column `{}` in table `{name}`",
                    field.name
                )));
            }
            fields.push(field);
        }
        if toks.get(pos).map(String::as_str) == Some(",") {
            pos += 1;
        } else if toks.get(pos).map(String::as_str) != Some(")") {
            return Err(err(format!(
                "expected `,` or `)` in CREATE TABLE `{name}` near `{:?}`",
                toks.get(pos)
            )));
        }
    }
    Ok((StructSchema { name, fields }, pks, fks))
}

fn parse_create_index(stmt: &str) -> Result<IndexDef, SqlCheckError> {
    let toks = crate::sql_check::tokenize_public(stmt)?;
    let mut pos = 1usize;
    let unique = if toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("UNIQUE")) {
        pos += 1;
        true
    } else {
        false
    };
    if !toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("INDEX")) {
        return Err(err("expected INDEX in CREATE INDEX"));
    }
    pos += 1;
    if toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("IF")) {
        pos += 3;
    }
    let name = strip_ident_quotes(
        toks.get(pos)
            .ok_or_else(|| err("expected index name"))?,
    );
    pos += 1;
    if !toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("ON")) {
        return Err(err("expected ON in CREATE INDEX"));
    }
    pos += 1;
    let table = strip_ident_quotes(
        toks.get(pos)
            .ok_or_else(|| err("expected table name in CREATE INDEX"))?,
    );
    pos += 1;
    let columns = parse_ident_list(&toks, &mut pos)?;
    Ok(IndexDef {
        name,
        table,
        columns,
        unique,
    })
}

fn apply_alter_table(schema: &mut SchemaFile, stmt: &str) -> Result<(), SqlCheckError> {
    let toks = crate::sql_check::tokenize_public(stmt)?;
    let mut pos = 1usize;
    if !toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("TABLE")) {
        return Err(err("expected TABLE after ALTER"));
    }
    pos += 1;
    let tname = strip_ident_quotes(
        toks.get(pos)
            .ok_or_else(|| err("expected table name in ALTER TABLE"))?,
    );
    pos += 1;
    let Some(tidx) = schema.tables.iter().position(|t| t.name == tname) else {
        return Err(err(format!("ALTER TABLE targets unknown table `{tname}`")));
    };
    let action = toks
        .get(pos)
        .ok_or_else(|| err("expected ADD or DROP in ALTER TABLE"))?
        .to_ascii_uppercase();
    pos += 1;
    if toks.get(pos).is_some_and(|s| s.eq_ignore_ascii_case("COLUMN")) {
        pos += 1;
    }
    if action == "ADD" {
        let mut pks = Vec::new();
        let mut fks = Vec::new();
        let field = parse_column_def(&toks, &mut pos, &tname, &mut pks, &mut fks)?;
        if schema.tables[tidx].fields.iter().any(|f| f.name == field.name) {
            return Err(err(format!(
                "ALTER TABLE `{tname}` duplicate column `{}`",
                field.name
            )));
        }
        schema.tables[tidx].fields.push(field);
        if !pks.is_empty() {
            schema.primary_keys.entry(tname).or_default().extend(pks);
        }
        schema.foreign_keys.extend(fks);
        Ok(())
    } else if action == "DROP" {
        let col = strip_ident_quotes(
            toks.get(pos)
                .ok_or_else(|| err("expected column name in ALTER TABLE DROP"))?,
        );
        schema.tables[tidx].fields.retain(|f| f.name != col);
        Ok(())
    } else {
        Err(err(format!("unsupported ALTER TABLE action `{action}`")))
    }
}
