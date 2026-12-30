//! Non-destructive schema evolution (additive defaulted fields & reordering by name)
//! with strict rejection of breaking field-type changes unless an explicit migrator is supplied.

use std::collections::BTreeMap;
use std::fmt;

/// Logical scalar/value type for Slime `stored` structs and SQL columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FieldType {
    /// Boolean value (`bool` / `BOOLEAN`).
    Bool,
    /// 64-bit signed integer (`i64` / `BIGINT` / `INTEGER`).
    I64,
    /// 64-bit IEEE-754 floating point (`f64` / `DOUBLE PRECISION` / `REAL`).
    F64,
    /// UTF-8 string (`String` / `TEXT`).
    Text,
    /// Raw byte buffer (`Vec<u8>` / `BYTEA` / `BLOB`).
    Bytes,
}

impl FieldType {
    /// Canonical human-readable name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::I64 => "i64",
            Self::F64 => "f64",
            Self::Text => "String",
            Self::Bytes => "Vec<u8>",
        }
    }
}

/// Typed value stored in a schema-checked row.
#[derive(Clone, Debug, PartialEq)]
pub enum SqlValue {
    /// SQL `NULL` / Slime `None`.
    Null,
    /// Boolean literal.
    Bool(bool),
    /// 64-bit integer literal.
    I64(i64),
    /// 64-bit float literal.
    F64(f64),
    /// UTF-8 text value.
    Text(String),
    /// Raw byte slice.
    Bytes(Vec<u8>),
}

impl SqlValue {
    /// Returns the runtime [`FieldType`], or `None` for [`SqlValue::Null`].
    pub fn field_type(&self) -> Option<FieldType> {
        match self {
            Self::Null => None,
            Self::Bool(_) => Some(FieldType::Bool),
            Self::I64(_) => Some(FieldType::I64),
            Self::F64(_) => Some(FieldType::F64),
            Self::Text(_) => Some(FieldType::Text),
            Self::Bytes(_) => Some(FieldType::Bytes),
        }
    }
}

/// Single named field in a [`StructSchema`].
#[derive(Clone, Debug, PartialEq)]
pub struct SchemaField {
    /// Column / struct field name.
    pub name: String,
    /// Declared logical type.
    pub ty: FieldType,
    /// Whether `NULL` / `Option::None` is allowed.
    pub nullable: bool,
    /// Optional default value applied when migrating older records lacking this field.
    pub default_val: Option<SqlValue>,
}

/// Named table / struct schema used by migration and `comptime` SQL verification.
#[derive(Clone, Debug, PartialEq)]
pub struct StructSchema {
    /// Table or struct name.
    pub name: String,
    /// Ordered field definitions.
    pub fields: Vec<SchemaField>,
}

impl StructSchema {
    /// Looks up a field and its positional index by name.
    pub fn field(&self, name: &str) -> Option<(usize, &SchemaField)> {
        self.fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == name)
    }
}

/// Compiled non-destructive mapping from an old [`StructSchema`] to a new [`StructSchema`].
#[derive(Clone, Debug, PartialEq)]
pub struct SchemaPlan {
    /// For each field index in `new`, `Some(old_idx)` copies from `old` or `None` fills `default`.
    pub slots: Vec<Option<usize>>,
    /// Default values aligned with `new.fields` (used when `slots[i]` is `None`).
    pub defaults: Vec<Option<SqlValue>>,
    /// Field names dropped from `old`.
    pub removed_fields: Vec<String>,
}

/// Schema evolution rejection error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MigrationError {
    /// A newly added non-nullable field lacks a default value.
    MissingDefault {
        /// Missing field name.
        field: String,
    },
    /// An existing field changed type or narrowed nullability without an explicit migrator.
    IncompatibleType {
        /// Field name.
        field: String,
        /// Previous type label.
        from: String,
        /// Requested type label.
        to: String,
    },
    /// Provided default value does not match the field's declared type or nullability.
    InvalidDefault {
        /// Field name.
        field: String,
    },
    /// Input row length does not match `old.fields.len()`.
    RowArityMismatch {
        /// Expected column count.
        expected: usize,
        /// Actual column count.
        actual: usize,
    },
}

impl fmt::Display for MigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingDefault { field } => {
                write!(f, "added non-nullable field `{field}` requires a default value")
            }
            Self::IncompatibleType { field, from, to } => write!(
                f,
                "breaking schema change on `{field}` ({from} -> {to}); provide an explicit migration function"
            ),
            Self::InvalidDefault { field } => {
                write!(f, "default value for field `{field}` does not match declared type")
            }
            Self::RowArityMismatch { expected, actual } => {
                write!(f, "row arity mismatch: expected {expected} fields, got {actual}")
            }
        }
    }
}

impl std::error::Error for MigrationError {}

/// Plans an automatic non-destructive schema evolution by matching field names.
pub fn plan_migration(old: &StructSchema, new: &StructSchema) -> Result<SchemaPlan, MigrationError> {
    let old_idx: BTreeMap<&str, (usize, &SchemaField)> = old
        .fields
        .iter()
        .enumerate()
        .map(|(i, f)| (f.name.as_str(), (i, f)))
        .collect();
    let mut kept = std::collections::BTreeSet::new();
    let mut slots = Vec::with_capacity(new.fields.len());
    let mut defaults = Vec::with_capacity(new.fields.len());

    for nf in &new.fields {
        if let Some(&(oi, of)) = old_idx.get(nf.name.as_str()) {
            kept.insert(of.name.as_str());
            if of.ty != nf.ty || (of.nullable && !nf.nullable) {
                return Err(MigrationError::IncompatibleType {
                    field: nf.name.clone(),
                    from: format!("{}{}", of.ty.as_str(), if of.nullable { "?" } else { "" }),
                    to: format!("{}{}", nf.ty.as_str(), if nf.nullable { "?" } else { "" }),
                });
            }
            slots.push(Some(oi));
            defaults.push(None);
        } else {
            let def = match &nf.default_val {
                Some(v) => {
                    match v.field_type() {
                        None if nf.nullable => {}
                        Some(vt) if vt == nf.ty => {}
                        _ => {
                            return Err(MigrationError::InvalidDefault {
                                field: nf.name.clone(),
                            });
                        }
                    }
                    v.clone()
                }
                None if nf.nullable => SqlValue::Null,
                None => {
                    return Err(MigrationError::MissingDefault {
                        field: nf.name.clone(),
                    });
                }
            };
            slots.push(None);
            defaults.push(Some(def));
        }
    }

    let removed_fields = old
        .fields
        .iter()
        .filter(|f| !kept.contains(f.name.as_str()))
        .map(|f| f.name.clone())
        .collect();

    Ok(SchemaPlan {
        slots,
        defaults,
        removed_fields,
    })
}

/// Automatically migrates a row under a non-destructive [`SchemaPlan`].
pub fn migrate_record(
    old: &StructSchema,
    new: &StructSchema,
    row: &[SqlValue],
) -> Result<Vec<SqlValue>, MigrationError> {
    let plan = plan_migration(old, new)?;
    if row.len() != old.fields.len() {
        return Err(MigrationError::RowArityMismatch {
            expected: old.fields.len(),
            actual: row.len(),
        });
    }
    let mut out = Vec::with_capacity(plan.slots.len());
    for (slot, default) in plan.slots.iter().zip(plan.defaults.iter()) {
        match slot {
            Some(i) => out.push(row[*i].clone()),
            None => out.push(default.clone().unwrap_or(SqlValue::Null)),
        }
    }
    Ok(out)
}

/// Migrates a row using an explicit user-supplied conversion function (for breaking changes).
pub fn migrate_record_with<F>(
    old: &StructSchema,
    new: &StructSchema,
    row: &[SqlValue],
    mut convert: F,
) -> Result<Vec<SqlValue>, MigrationError>
where
    F: FnMut(&[SqlValue]) -> Vec<SqlValue>,
{
    if row.len() != old.fields.len() {
        return Err(MigrationError::RowArityMismatch {
            expected: old.fields.len(),
            actual: row.len(),
        });
    }
    let converted = convert(row);
    if converted.len() != new.fields.len() {
        return Err(MigrationError::RowArityMismatch {
            expected: new.fields.len(),
            actual: converted.len(),
        });
    }
    for (val, field) in converted.iter().zip(&new.fields) {
        match val.field_type() {
            None if field.nullable => {}
            Some(vt) if vt == field.ty => {}
            _ => {
                return Err(MigrationError::IncompatibleType {
                    field: field.name.clone(),
                    from: val
                        .field_type()
                        .map_or("NULL", FieldType::as_str)
                        .to_owned(),
                    to: format!("{}{}", field.ty.as_str(), if field.nullable { "?" } else { "" }),
                });
            }
        }
    }
    Ok(converted)
}

fn encode_sql_value(buf: &mut Vec<u8>, v: &SqlValue) -> Result<(), MigrationError> {
    match v {
        SqlValue::Null => buf.push(0),
        SqlValue::Bool(b) => {
            buf.push(1);
            buf.push(u8::from(*b));
        }
        SqlValue::I64(i) => {
            buf.push(2);
            buf.extend_from_slice(&i.to_le_bytes());
        }
        SqlValue::F64(f) => {
            buf.push(3);
            buf.extend_from_slice(&f.to_bits().to_le_bytes());
        }
        SqlValue::Text(s) => {
            let len = u32::try_from(s.len()).map_err(|_| MigrationError::InvalidDefault {
                field: "text".into(),
            })?;
            buf.push(4);
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        }
        SqlValue::Bytes(b) => {
            let len = u32::try_from(b.len()).map_err(|_| MigrationError::InvalidDefault {
                field: "bytes".into(),
            })?;
            buf.push(5);
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(b);
        }
    }
    Ok(())
}

fn decode_sql_value(cur: &mut &[u8]) -> Option<SqlValue> {
    let tag = *cur.first()?;
    *cur = &cur[1..];
    match tag {
        0 => Some(SqlValue::Null),
        1 => {
            let b = *cur.first()?;
            *cur = &cur[1..];
            Some(SqlValue::Bool(b != 0))
        }
        2 => {
            let bytes = cur.get(..8)?.try_into().ok()?;
            *cur = &cur[8..];
            Some(SqlValue::I64(i64::from_le_bytes(bytes)))
        }
        3 => {
            let bytes = cur.get(..8)?.try_into().ok()?;
            *cur = &cur[8..];
            Some(SqlValue::F64(f64::from_bits(u64::from_le_bytes(bytes))))
        }
        4 => {
            let len = u32::from_le_bytes(cur.get(..4)?.try_into().ok()?) as usize;
            *cur = &cur[4..];
            let s = std::str::from_utf8(cur.get(..len)?).ok()?.to_owned();
            *cur = &cur[len..];
            Some(SqlValue::Text(s))
        }
        5 => {
            let len = u32::from_le_bytes(cur.get(..4)?.try_into().ok()?) as usize;
            *cur = &cur[4..];
            let b = cur.get(..len)?.to_vec();
            *cur = &cur[len..];
            Some(SqlValue::Bytes(b))
        }
        _ => None,
    }
}

/// Serializes a [`StructSchema`] deterministically for persistence in `__slime_schemas__`.
pub fn encode_schema(schema: &StructSchema) -> Result<Vec<u8>, MigrationError> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"SLMSCH01");
    let nlen = u16::try_from(schema.name.len()).map_err(|_| MigrationError::InvalidDefault {
        field: schema.name.clone(),
    })?;
    buf.extend_from_slice(&nlen.to_le_bytes());
    buf.extend_from_slice(schema.name.as_bytes());
    let fcount = u32::try_from(schema.fields.len()).map_err(|_| MigrationError::InvalidDefault {
        field: schema.name.clone(),
    })?;
    buf.extend_from_slice(&fcount.to_le_bytes());
    for f in &schema.fields {
        let flen = u16::try_from(f.name.len()).map_err(|_| MigrationError::InvalidDefault {
            field: f.name.clone(),
        })?;
        buf.extend_from_slice(&flen.to_le_bytes());
        buf.extend_from_slice(f.name.as_bytes());
        let ty_tag = match f.ty {
            FieldType::Bool => 1u8,
            FieldType::I64 => 2u8,
            FieldType::F64 => 3u8,
            FieldType::Text => 4u8,
            FieldType::Bytes => 5u8,
        };
        buf.push(ty_tag);
        buf.push(u8::from(f.nullable));
        match &f.default_val {
            None => buf.push(0),
            Some(v) => {
                buf.push(1);
                encode_sql_value(&mut buf, v)?;
            }
        }
    }
    Ok(buf)
}

/// Decodes a [`StructSchema`] previously written by [`encode_schema`].
pub fn decode_schema(bytes: &[u8]) -> Option<StructSchema> {
    if bytes.len() < 14 || &bytes[..8] != b"SLMSCH01" {
        return None;
    }
    let mut cur = &bytes[8..];
    let nlen = u16::from_le_bytes(cur.get(..2)?.try_into().ok()?) as usize;
    cur = &cur[2..];
    let name = std::str::from_utf8(cur.get(..nlen)?).ok()?.to_owned();
    cur = &cur[nlen..];
    let fcount = u32::from_le_bytes(cur.get(..4)?.try_into().ok()?) as usize;
    cur = &cur[4..];
    let mut fields = Vec::with_capacity(fcount.min(256));
    for _ in 0..fcount {
        let flen = u16::from_le_bytes(cur.get(..2)?.try_into().ok()?) as usize;
        cur = &cur[2..];
        let fname = std::str::from_utf8(cur.get(..flen)?).ok()?.to_owned();
        cur = &cur[flen..];
        let ty = match *cur.first()? {
            1 => FieldType::Bool,
            2 => FieldType::I64,
            3 => FieldType::F64,
            4 => FieldType::Text,
            5 => FieldType::Bytes,
            _ => return None,
        };
        cur = &cur[1..];
        let nullable = *cur.first()? != 0;
        cur = &cur[1..];
        let has_def = *cur.first()?;
        cur = &cur[1..];
        let default_val = match has_def {
            0 => None,
            1 => Some(decode_sql_value(&mut cur)?),
            _ => return None,
        };
        fields.push(SchemaField {
            name: fname,
            ty,
            nullable,
            default_val,
        });
    }
    if !cur.is_empty() {
        return None;
    }
    Some(StructSchema { name, fields })
}
