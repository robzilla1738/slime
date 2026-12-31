//! Checked interactive REPL and cell evaluation engine with portable,
//! name-indexed value snapshots (`Y08`).

use std::collections::BTreeSet;
use std::time::Instant;

use slime_hir::HirStmtKind;
use slime_lsp::json::JsonValue;
use slime_lower::{compile_source_with_edition, compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_mir::{Module as MirModule, Type as MirType};
use slime_pkg::Edition;
use slime_vm::{ColumnData, RefTarget, TableInstance, Value, Vm};

use crate::cap_providers::{HostCapabilities, RunIoConfig};
use crate::commands::{json_escape, render_diags};
use crate::scripting::digest_str;

/// Portable, pointer-free value snapshot keyed by type name rather than module-local numeric IDs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TypedVal {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    F32(u32),
    F64(u64),
    Str(String),
    Bytes(Vec<u8>),
    Tuple(Vec<TypedVal>),
    Array(Vec<TypedVal>),
    Struct {
        name: String,
        fields: Vec<(String, TypedVal)>,
    },
    Enum {
        name: String,
        variant: String,
        payload: Vec<TypedVal>,
    },
    Table {
        struct_name: Option<String>,
        col_names: Vec<String>,
        rows: Vec<Vec<TypedVal>>,
    },
}

impl TypedVal {
    /// Captures a runtime VM value into a portable snapshot value.
    pub(crate) fn from_vm(mir: &MirModule, ty: &MirType, val: &Value) -> Result<Self, String> {
        Ok(match (ty, val) {
            (MirType::Unit, _) | (_, Value::Unit) => Self::Unit,
            (_, Value::Bool(b)) => Self::Bool(*b),
            (_, Value::I32(v)) => Self::I32(*v),
            (_, Value::I64(v)) => Self::I64(*v),
            (_, Value::U32(v)) => Self::U32(*v),
            (_, Value::U64(v)) => Self::U64(*v),
            (_, Value::F32(v)) => Self::F32(v.to_bits()),
            (_, Value::F64(v)) => Self::F64(v.to_bits()),
            (MirType::Table(etid), Value::Table(tbl))
                if slime_llvm::result_main::is_byte_table(mir, *etid) =>
            {
                let mut bytes = Vec::with_capacity(tbl.len() as usize);
                for i in 0..(tbl.len() as usize) {
                    if let Value::U32(b) = tbl.read_row(i) {
                        bytes.push(b as u8);
                    }
                }
                match String::from_utf8(bytes) {
                    Ok(s) => Self::Str(s),
                    Err(e) => Self::Bytes(e.into_bytes()),
                }
            }
            (
                MirType::Slice { elem, .. },
                Value::Slice {
                    target: RefTarget::StaticBytes { bytes, .. },
                    start,
                    len,
                },
            ) if **elem == MirType::U32 || **elem == MirType::I32 => {
                let end = start.saturating_add(*len).min(bytes.len());
                let slice = bytes.get((*start).min(end)..end).unwrap_or(&[]);
                match std::str::from_utf8(slice) {
                    Ok(s) => Self::Str(s.to_owned()),
                    Err(_) => Self::Bytes(slice.to_vec()),
                }
            }
            (MirType::Tuple(elems), Value::Tuple(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for (et, iv) in elems.iter().zip(items.iter()) {
                    out.push(Self::from_vm(mir, et, iv)?);
                }
                Self::Tuple(out)
            }
            (MirType::Array(elem_ty, _), Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for iv in items {
                    out.push(Self::from_vm(mir, elem_ty, iv)?);
                }
                Self::Array(out)
            }
            (MirType::Struct(sid), Value::Struct { fields, .. }) => {
                let def = &mir.structs[sid.index()];
                let mut out = Vec::with_capacity(fields.len());
                for (fd, fv) in def.fields.iter().zip(fields.iter()) {
                    out.push((fd.name.clone(), Self::from_vm(mir, &fd.ty, fv)?));
                }
                Self::Struct {
                    name: def.name.clone(),
                    fields: out,
                }
            }
            (MirType::Enum(eid), Value::Enum { variant, payload, .. }) => {
                let def = &mir.enums[eid.index()];
                let vdef = def
                    .variants
                    .get(*variant as usize)
                    .ok_or_else(|| format!("unknown variant index {variant} on {}", def.name))?;
                let mut out = Vec::with_capacity(payload.len());
                for (pt, pv) in vdef.payload.iter().zip(payload.iter()) {
                    out.push(Self::from_vm(mir, pt, pv)?);
                }
                Self::Enum {
                    name: def.name.clone(),
                    variant: vdef.name.clone(),
                    payload: out,
                }
            }
            (MirType::Table(etid), Value::Table(tbl)) => {
                let elem_ty = &mir.table_types[etid.0 as usize].elem_ty;
                let struct_name = tbl
                    .struct_id
                    .and_then(|sid| mir.structs.get(sid.index()))
                    .map(|s| s.name.clone());
                let mut rows = Vec::with_capacity(tbl.len() as usize);
                for i in 0..(tbl.len() as usize) {
                    let row = tbl.read_row(i);
                    match (elem_ty, row) {
                        (MirType::Struct(sid), Value::Struct { fields, .. }) => {
                            let def = &mir.structs[sid.index()];
                            let mut cells = Vec::with_capacity(fields.len());
                            for (fd, fv) in def.fields.iter().zip(fields.iter()) {
                                cells.push(Self::from_vm(mir, &fd.ty, fv)?);
                            }
                            rows.push(cells);
                        }
                        (_, other) => rows.push(vec![Self::from_vm(mir, elem_ty, &other)?]),
                    }
                }
                Self::Table {
                    struct_name,
                    col_names: tbl.col_names.to_vec(),
                    rows,
                }
            }
            _ => return Err(format!("value of type `{ty:?}` cannot be snapshotted across cells")),
        })
    }

    /// Rehydrates a portable snapshot value into a freshly compiled `MirModule`'s ID space.
    pub(crate) fn to_vm(&self, mir: &MirModule, expected: &MirType) -> Result<Value, String> {
        Ok(match (self, expected) {
            (Self::Unit, MirType::Unit) => Value::Unit,
            (Self::Bool(b), MirType::Bool) => Value::Bool(*b),
            (Self::I32(v), MirType::I32) => Value::I32(*v),
            (Self::I64(v), MirType::I64) => Value::I64(*v),
            (Self::U32(v), MirType::U32) => Value::U32(*v),
            (Self::U64(v), MirType::U64) => Value::U64(*v),
            (Self::F32(bits), MirType::F32) => Value::F32(f32::from_bits(*bits)),
            (Self::F64(bits), MirType::F64) => Value::F64(f64::from_bits(*bits)),
            (Self::Str(s), MirType::Slice { elem, .. }) if **elem == MirType::U32 => {
                Value::Slice {
                    target: RefTarget::StaticBytes {
                        bytes: std::sync::Arc::from(s.as_bytes()),
                        steps: Vec::new(),
                    },
                    start: 0,
                    len: s.len(),
                }
            }
            (Self::Str(s), MirType::Table(etid))
                if slime_llvm::result_main::is_byte_table(mir, *etid) =>
            {
                build_byte_table(etid.0, s.as_bytes())
            }
            (Self::Bytes(bs), MirType::Table(etid))
                if slime_llvm::result_main::is_byte_table(mir, *etid) =>
            {
                build_byte_table(etid.0, bs)
            }
            (Self::Bytes(bs), MirType::Slice { elem, .. }) if **elem == MirType::U32 => {
                Value::Slice {
                    target: RefTarget::StaticBytes {
                        bytes: std::sync::Arc::from(bs.as_slice()),
                        steps: Vec::new(),
                    },
                    start: 0,
                    len: bs.len(),
                }
            }
            (Self::Tuple(items), MirType::Tuple(tys)) => {
                if items.len() != tys.len() {
                    return Err("tuple arity mismatch restoring cell snapshot".into());
                }
                let mut out = Vec::with_capacity(items.len());
                for (iv, ty) in items.iter().zip(tys.iter()) {
                    out.push(iv.to_vm(mir, ty)?);
                }
                Value::Tuple(out)
            }
            (Self::Array(items), MirType::Array(elem_ty, _)) => {
                let mut out = Vec::with_capacity(items.len());
                for iv in items {
                    out.push(iv.to_vm(mir, elem_ty)?);
                }
                Value::Array(out)
            }
            (Self::Struct { name, fields }, MirType::Struct(sid)) => {
                let def = &mir.structs[sid.index()];
                if !names_match(&def.name, name) {
                    return Err(format!("struct mismatch: expected `{}`, snapshot has `{name}`", def.name));
                }
                let mut out = Vec::with_capacity(def.fields.len());
                for fd in &def.fields {
                    let (_, fv) = fields
                        .iter()
                        .find(|(fn_name, _)| fn_name == &fd.name)
                        .ok_or_else(|| format!("missing field `{}` restoring `{name}`", fd.name))?;
                    out.push(fv.to_vm(mir, &fd.ty)?);
                }
                Value::Struct {
                    id: *sid,
                    fields: out,
                }
            }
            (Self::Enum { name, variant, payload }, MirType::Enum(eid)) => {
                let def = &mir.enums[eid.index()];
                if !names_match(&def.name, name) {
                    return Err(format!("enum mismatch: expected `{}`, snapshot has `{name}`", def.name));
                }
                let (vidx, vdef) = def
                    .variants
                    .iter()
                    .enumerate()
                    .find(|(_, v)| &v.name == variant)
                    .ok_or_else(|| format!("missing variant `{variant}` on `{name}`"))?;
                let mut out = Vec::with_capacity(payload.len());
                for (pv, pt) in payload.iter().zip(vdef.payload.iter()) {
                    out.push(pv.to_vm(mir, pt)?);
                }
                Value::Enum {
                    id: *eid,
                    variant: vidx as u32,
                    payload: out,
                }
            }
            (Self::Table { col_names, rows, .. }, MirType::Table(etid)) => {
                let elem_ty = &mir.table_types[etid.0 as usize].elem_ty;
                let (struct_id, schema): (_, Vec<(String, MirType)>) = match elem_ty {
                    MirType::Struct(sid) => {
                        let def = &mir.structs[sid.index()];
                        (
                            Some(*sid),
                            def.fields
                                .iter()
                                .map(|f| (f.name.clone(), f.ty.clone()))
                                .collect(),
                        )
                    }
                    other => (None, vec![("value".to_owned(), other.clone())]),
                };
                let mut tbl = TableInstance::new(etid.0, struct_id, schema.clone(), rows.len() as u32);
                for row in rows {
                    let row_val = match elem_ty {
                        MirType::Struct(sid) => {
                            let mut fvals = Vec::with_capacity(schema.len());
                            for (cname, cty) in &schema {
                                let idx = col_names
                                    .iter()
                                    .position(|n| n == cname)
                                    .ok_or_else(|| format!("missing column `{cname}` in table snapshot"))?;
                                let cell = row
                                    .get(idx)
                                    .ok_or_else(|| "short row in table snapshot".to_owned())?;
                                fvals.push(cell.to_vm(mir, cty)?);
                            }
                            Value::Struct {
                                id: *sid,
                                fields: fvals,
                            }
                        }
                        other => row
                            .first()
                            .ok_or_else(|| "empty row in scalar table snapshot".to_owned())?
                            .to_vm(mir, other)?,
                    };
                    let _ = tbl.insert(row_val);
                }
                Value::Table(tbl)
            }
            _ => return Err(format!("cannot restore snapshot `{self:?}` as `{expected:?}`")),
        })
    }

    /// Formats a snapshot value for human display.
    pub(crate) fn display(&self) -> String {
        match self {
            Self::Unit => "()".to_owned(),
            Self::Bool(b) => b.to_string(),
            Self::I32(v) => v.to_string(),
            Self::I64(v) => v.to_string(),
            Self::U32(v) => v.to_string(),
            Self::U64(v) => v.to_string(),
            Self::F32(b) => format!("{}", f32::from_bits(*b)),
            Self::F64(b) => format!("{}", f64::from_bits(*b)),
            Self::Str(s) => format!("\"{s}\""),
            Self::Bytes(bs) => format!("bytes[{}]", bs.len()),
            Self::Tuple(items) => {
                let parts: Vec<String> = items.iter().map(Self::display).collect();
                format!("({})", parts.join(", "))
            }
            Self::Array(items) => {
                let parts: Vec<String> = items.iter().map(Self::display).collect();
                format!("[{}]", parts.join(", "))
            }
            Self::Struct { name, fields } => {
                let short = slime_llvm::result_main::short_type_name(name);
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", v.display()))
                    .collect();
                format!("{short} {{ {} }}", parts.join(", "))
            }
            Self::Enum {
                name,
                variant,
                payload,
            } => {
                let short = slime_llvm::result_main::short_type_name(name);
                if payload.is_empty() {
                    format!("{short}.{variant}")
                } else {
                    let parts: Vec<String> = payload.iter().map(Self::display).collect();
                    format!("{short}.{variant}({})", parts.join(", "))
                }
            }
            Self::Table { rows, .. } => format!("table[{} rows]", rows.len()),
        }
    }

    /// Canonical bit-exact JSON encoding used for cross-machine replay digests and `.nbstate`.
    pub(crate) fn to_canonical_json(&self) -> String {
        match self {
            Self::Unit => r#"{"t":"unit"}"#.to_owned(),
            Self::Bool(b) => format!(r#"{{"t":"bool","v":{b}}}"#),
            Self::I32(v) => format!(r#"{{"t":"i32","v":{v}}}"#),
            Self::I64(v) => format!(r#"{{"t":"i64","v":"{v}"}}"#),
            Self::U32(v) => format!(r#"{{"t":"u32","v":{v}}}"#),
            Self::U64(v) => format!(r#"{{"t":"u64","v":"{v}"}}"#),
            Self::F32(bits) => format!(r#"{{"t":"f32","bits":{bits}}}"#),
            Self::F64(bits) => format!(r#"{{"t":"f64","bits":"{bits}"}}"#),
            Self::Str(s) => format!(r#"{{"t":"str","v":"{}"}}"#, json_escape(s)),
            Self::Bytes(bs) => {
                let hex: String = bs.iter().map(|b| format!("{b:02x}")).collect();
                format!(r#"{{"t":"bytes","hex":"{hex}"}}"#)
            }
            Self::Tuple(items) => {
                let parts: Vec<String> = items.iter().map(Self::to_canonical_json).collect();
                format!(r#"{{"t":"tuple","v":[{}]}}"#, parts.join(","))
            }
            Self::Array(items) => {
                let parts: Vec<String> = items.iter().map(Self::to_canonical_json).collect();
                format!(r#"{{"t":"array","v":[{}]}}"#, parts.join(","))
            }
            Self::Struct { name, fields } => {
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!(r#"["{}",{}]"#, json_escape(k), v.to_canonical_json()))
                    .collect();
                format!(
                    r#"{{"t":"struct","name":"{}","fields":[{}]}}"#,
                    json_escape(name),
                    parts.join(",")
                )
            }
            Self::Enum {
                name,
                variant,
                payload,
            } => {
                let parts: Vec<String> = payload.iter().map(Self::to_canonical_json).collect();
                format!(
                    r#"{{"t":"enum","name":"{}","variant":"{}","payload":[{}]}}"#,
                    json_escape(name),
                    json_escape(variant),
                    parts.join(",")
                )
            }
            Self::Table {
                struct_name,
                col_names,
                rows,
            } => {
                let sn = struct_name
                    .as_deref()
                    .map(|s| format!("\"{}\"", json_escape(s)))
                    .unwrap_or_else(|| "null".to_owned());
                let cols: Vec<String> = col_names
                    .iter()
                    .map(|c| format!("\"{}\"", json_escape(c)))
                    .collect();
                let rs: Vec<String> = rows
                    .iter()
                    .map(|r| {
                        let cs: Vec<String> = r.iter().map(Self::to_canonical_json).collect();
                        format!("[{}]", cs.join(","))
                    })
                    .collect();
                format!(
                    r#"{{"t":"table","struct":{sn},"cols":[{}],"rows":[{}]}}"#,
                    cols.join(","),
                    rs.join(",")
                )
            }
        }
    }

    /// Parses a [`TypedVal`] from canonical snapshot JSON.
    pub(crate) fn from_json(jv: &JsonValue) -> Result<Self, String> {
        let tag = jv
            .get("t")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "snapshot value missing tag `t`".to_owned())?;
        Ok(match tag {
            "unit" => Self::Unit,
            "bool" => match jv.get("v") {
                Some(JsonValue::Bool(b)) => Self::Bool(*b),
                _ => return Err("invalid bool snapshot value".into()),
            },
            "i32" => {
                let n = jv
                    .get("v")
                    .and_then(|v| match v {
                        JsonValue::Number(n)
                            if n.is_finite()
                                && n.fract() == 0.0
                                && *n >= f64::from(i32::MIN)
                                && *n <= f64::from(i32::MAX) =>
                        {
                            Some(*n as i32)
                        }
                        _ => None,
                    })
                    .ok_or_else(|| "invalid i32 snapshot value".to_owned())?;
                Self::I32(n)
            }
            "i64" => {
                let s = jv
                    .get("v")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "invalid i64 snapshot value".to_owned())?;
                Self::I64(s.parse().map_err(|e| format!("bad i64: {e}"))?)
            }
            "u32" => {
                let n = jv
                    .get("v")
                    .and_then(JsonValue::as_u64)
                    .ok_or_else(|| "invalid u32 snapshot value".to_owned())?;
                Self::U32(u32::try_from(n).map_err(|_| "u32 out of range".to_owned())?)
            }
            "u64" => {
                let s = jv
                    .get("v")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "invalid u64 snapshot value".to_owned())?;
                Self::U64(s.parse().map_err(|e| format!("bad u64: {e}"))?)
            }
            "f32" => {
                let bits = jv
                    .get("bits")
                    .and_then(JsonValue::as_u64)
                    .ok_or_else(|| "invalid f32 snapshot value".to_owned())?;
                Self::F32(u32::try_from(bits).map_err(|_| "f32 bits out of range".to_owned())?)
            }
            "f64" => {
                let s = jv
                    .get("bits")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "invalid f64 snapshot value".to_owned())?;
                Self::F64(s.parse().map_err(|e| format!("bad f64 bits: {e}"))?)
            }
            "str" => Self::Str(
                jv.get("v")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "invalid str snapshot value".to_owned())?
                    .to_owned(),
            ),
            "bytes" => {
                let hex = jv
                    .get("hex")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "invalid bytes snapshot value".to_owned())?;
                if !hex.len().is_multiple_of(2) {
                    return Err("odd hex length in bytes snapshot".into());
                }
                let mut bs = Vec::with_capacity(hex.len() / 2);
                for i in (0..hex.len()).step_by(2) {
                    let b = u8::from_str_radix(&hex[i..i + 2], 16)
                        .map_err(|e| format!("bad hex byte: {e}"))?;
                    bs.push(b);
                }
                Self::Bytes(bs)
            }
            "tuple" => Self::Tuple(decode_val_array(jv.get("v"))?),
            "array" => Self::Array(decode_val_array(jv.get("v"))?),
            "struct" => {
                let name = jv
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "struct snapshot missing name".to_owned())?
                    .to_owned();
                let raw_fields = jv
                    .get("fields")
                    .and_then(JsonValue::as_array)
                    .ok_or_else(|| "struct snapshot missing fields".to_owned())?;
                let mut fields = Vec::with_capacity(raw_fields.len());
                for pair in raw_fields {
                    let items = pair
                        .as_array()
                        .ok_or_else(|| "struct field must be [name, value]".to_owned())?;
                    let fname = items
                        .first()
                        .and_then(JsonValue::as_str)
                        .ok_or_else(|| "struct field name must be string".to_owned())?
                        .to_owned();
                    let fval = items
                        .get(1)
                        .ok_or_else(|| "struct field missing value".to_owned())?;
                    fields.push((fname, Self::from_json(fval)?));
                }
                Self::Struct { name, fields }
            }
            "enum" => {
                let name = jv
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "enum snapshot missing name".to_owned())?
                    .to_owned();
                let variant = jv
                    .get("variant")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "enum snapshot missing variant".to_owned())?
                    .to_owned();
                let payload = decode_val_array(jv.get("payload"))?;
                Self::Enum {
                    name,
                    variant,
                    payload,
                }
            }
            "table" => {
                let struct_name = jv
                    .get("struct")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                let col_names = jv
                    .get("cols")
                    .and_then(JsonValue::as_array)
                    .ok_or_else(|| "table snapshot missing cols".to_owned())?
                    .iter()
                    .map(|c| {
                        c.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| "table col name must be string".to_owned())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let raw_rows = jv
                    .get("rows")
                    .and_then(JsonValue::as_array)
                    .ok_or_else(|| "table snapshot missing rows".to_owned())?;
                let mut rows = Vec::with_capacity(raw_rows.len());
                for r in raw_rows {
                    rows.push(decode_val_array(Some(r))?);
                }
                Self::Table {
                    struct_name,
                    col_names,
                    rows,
                }
            }
            other => return Err(format!("unknown snapshot value tag `{other}`")),
        })
    }

    pub(crate) fn digest(&self) -> String {
        digest_str(&self.to_canonical_json())
    }

    /// Attempts to extract a numeric series (`f64`) for plotting.
    pub(crate) fn as_number_series(&self) -> Option<Vec<f64>> {
        let Self::Array(items) = self else {
            return None;
        };
        if items.is_empty() {
            return None;
        }
        items.iter().map(Self::as_f64).collect()
    }

    pub(crate) fn as_f64(&self) -> Option<f64> {
        match self {
            Self::I32(v) => Some(f64::from(*v)),
            Self::I64(v) => Some(*v as f64),
            Self::U32(v) => Some(f64::from(*v)),
            Self::U64(v) => Some(*v as f64),
            Self::F32(b) => Some(f64::from(f32::from_bits(*b))),
            Self::F64(b) => Some(f64::from_bits(*b)),
            _ => None,
        }
    }
}

fn decode_val_array(val: Option<&JsonValue>) -> Result<Vec<TypedVal>, String> {
    let arr = val
        .and_then(JsonValue::as_array)
        .ok_or_else(|| "expected JSON array in snapshot".to_owned())?;
    arr.iter().map(TypedVal::from_json).collect()
}

fn names_match(a: &str, b: &str) -> bool {
    a == b || slime_llvm::result_main::short_type_name(a) == slime_llvm::result_main::short_type_name(b)
}

fn build_byte_table(table_id: u32, bytes: &[u8]) -> Value {
    let mut tbl = TableInstance::new(
        table_id,
        None,
        vec![("value".to_owned(), MirType::U32)],
        bytes.len() as u32,
    );
    for &b in bytes {
        let _ = tbl.insert(Value::U32(u32::from(b)));
    }
    let _ = ColumnData::U32;
    Value::Table(tbl)
}

/// Renders a `MirType` back into valid Slime source syntax for REPL/notebook parameter injection.
pub(crate) fn mir_type_to_slime(mir: &MirModule, ty: &MirType) -> Result<String, String> {
    Ok(match ty {
        MirType::Unit => "()".to_owned(),
        MirType::Bool => "bool".to_owned(),
        MirType::I32 => "i32".to_owned(),
        MirType::I64 => "i64".to_owned(),
        MirType::U32 => "u32".to_owned(),
        MirType::U64 => "u64".to_owned(),
        MirType::F32 => "f32".to_owned(),
        MirType::F64 => "f64".to_owned(),
        MirType::Vec2 => "Vec2".to_owned(),
        MirType::Vec3 => "Vec3".to_owned(),
        MirType::Vec4 => "Vec4".to_owned(),
        MirType::Mat4 => "Mat4".to_owned(),
        MirType::Struct(sid) => slime_llvm::result_main::short_type_name(&mir.structs[sid.index()].name).to_owned(),
        MirType::Enum(eid) => slime_llvm::result_main::short_type_name(&mir.enums[eid.index()].name).to_owned(),
        MirType::Tuple(elems) => {
            let parts = elems
                .iter()
                .map(|e| mir_type_to_slime(mir, e))
                .collect::<Result<Vec<_>, _>>()?;
            format!("({})", parts.join(", "))
        }
        MirType::Array(elem, len) => {
            format!("[{}; {len}]", mir_type_to_slime(mir, elem)?)
        }
        MirType::Table(etid) if slime_llvm::result_main::is_byte_table(mir, *etid) => {
            "String".to_owned()
        }
        MirType::Table(etid) => {
            let elem = &mir.table_types[etid.0 as usize].elem_ty;
            format!("table<{}>", mir_type_to_slime(mir, elem)?)
        }
        MirType::Slice { elem, mutable } if !*mutable && **elem == MirType::U32 => {
            "str".to_owned()
        }
        other => return Err(format!("type `{other:?}` cannot yet be carried across interactive cells")),
    })
}

/// Live binding carried across REPL/notebook cells.
#[derive(Clone, Debug)]
pub(crate) struct CellBinding {
    pub name: String,
    pub ty_src: String,
    pub value: TypedVal,
    pub digest: String,
}

impl CellBinding {
    pub(crate) fn to_json(&self) -> String {
        format!(
            "{{\"name\":\"{}\",\"ty\":\"{}\",\"value\":{},\"digest\":\"{}\"}}",
            json_escape(&self.name),
            json_escape(&self.ty_src),
            self.value.to_canonical_json(),
            json_escape(&self.digest)
        )
    }

    pub(crate) fn from_json(jv: &JsonValue) -> Result<Self, String> {
        let str_req = |k: &str| {
            jv.get(k)
                .and_then(JsonValue::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("cell binding missing `{k}`"))
        };
        Ok(Self {
            name: str_req("name")?,
            ty_src: str_req("ty")?,
            value: TypedVal::from_json(
                jv.get("value")
                    .ok_or_else(|| "cell binding missing `value`".to_owned())?,
            )?,
            digest: str_req("digest")?,
        })
    }
}

/// Snapshot of session state before/after a cell executes (supports `:undo` / `step-back`).
#[derive(Clone, Debug)]
pub(crate) struct SessionSnapshot {
    pub source: String,
    pub ty_src: String,
    pub items_len: usize,
    pub bindings: Vec<CellBinding>,
    pub value_text: String,
    pub digest: String,
}

/// Outcome of evaluating one interactive line or notebook cell.
#[derive(Clone, Debug)]
pub(crate) struct CellEvalOutput {
    pub ty_src: String,
    pub value: TypedVal,
    pub value_text: String,
    pub stdout: String,
    pub effects: Vec<String>,
    pub digest: String,
    pub elapsed_ms: f64,
    pub bound_name: Option<String>,
}

/// Stateful checked Slime session shared by `slime repl` and `slime notebook`.
pub(crate) struct ReplSession {
    pub edition: Edition,
    pub io_cfg: RunIoConfig,
    pub declared_caps: BTreeSet<String>,
    pub items: Vec<String>,
    pub bindings: Vec<CellBinding>,
    pub history: Vec<SessionSnapshot>,
    cell_counter: usize,
}

impl ReplSession {
    pub(crate) fn new(io_cfg: RunIoConfig, declared_caps: BTreeSet<String>) -> Self {
        Self {
            edition: Edition::V05,
            io_cfg,
            declared_caps,
            items: Vec::new(),
            bindings: Vec::new(),
            history: Vec::new(),
            cell_counter: 0,
        }
    }

    /// Formats the active `uses { ... }` clause for synthesized cell entrypoints.
    fn uses_clause(&self) -> String {
        if self.declared_caps.is_empty() {
            String::new()
        } else {
            let caps: Vec<&str> = self.declared_caps.iter().map(String::as_str).collect();
            format!(" uses {{ {} }}", caps.join(", "))
        }
    }

    fn push_snapshot(&mut self, source: &str, ty_src: &str, value_text: &str, digest: &str) {
        self.history.push(SessionSnapshot {
            source: source.to_owned(),
            ty_src: ty_src.to_owned(),
            items_len: self.items.len(),
            bindings: self.bindings.clone(),
            value_text: value_text.to_owned(),
            digest: digest.to_owned(),
        });
    }

    /// Reverts the session to the state immediately before the last executed cell.
    pub(crate) fn undo(&mut self) -> Option<SessionSnapshot> {
        let popped = self.history.pop()?;
        if let Some(prev) = self.history.last() {
            self.items.truncate(prev.items_len);
            self.bindings = prev.bindings.clone();
        } else {
            self.items.clear();
            self.bindings.clear();
        }
        Some(popped)
    }

    pub(crate) fn reset(&mut self) {
        self.items.clear();
        self.bindings.clear();
        self.history.clear();
        self.cell_counter = 0;
    }

    /// Infers the Slime type string and required capabilities of `body` via `slime-check`.
    fn probe_type(&self, params: &[String], body: &str) -> Result<(String, Vec<String>), String> {
        let probe_src = format!(
            "{}\npub fn __repl_probe({}){} {{\n    let __repl_val = {{\n        {body}\n    }}\n}}\n",
            self.items.join("\n"),
            params.join(", "),
            self.uses_clause()
        );
        let (hir, check) = compile_source_with_edition(&probe_src, self.edition)
            .map_err(|diags| render_diags("<repl>", &probe_src, &diags, false))?;
        let probe_fn = hir
            .fns
            .values()
            .find(|f| f.name == "__repl_probe")
            .ok_or_else(|| "internal: missing __repl_probe".to_owned())?;
        let body_block = probe_fn
            .body
            .as_ref()
            .ok_or_else(|| "internal: __repl_probe missing body".to_owned())?;
        let init_id = body_block
            .stmts
            .first()
            .and_then(|s| match &s.kind {
                HirStmtKind::Let { init, .. } => Some(init.id),
                _ => None,
            })
            .ok_or_else(|| "internal: __repl_probe missing binding".to_owned())?;
        let ty = check
            .expr_types
            .get(&init_id)
            .ok_or_else(|| "internal: missing inferred type for REPL expression".to_owned())?;
        let ty_src = ty.display(&hir);
        let effects = check
            .inferred_caps
            .get(&probe_fn.def_id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        Ok((ty_src, effects))
    }

    /// Checks an expression's type and required capabilities without executing it.
    pub(crate) fn type_of(&self, expr: &str) -> Result<(String, Vec<String>), String> {
        let used = self.referenced_bindings(expr);
        let params: Vec<String> = used
            .iter()
            .map(|b| format!("{}: {}", b.name, b.ty_src))
            .collect();
        self.probe_type(&params, expr)
    }

    fn referenced_bindings(&self, code: &str) -> Vec<&CellBinding> {
        let idents = collect_identifiers(code);
        self.bindings
            .iter()
            .filter(|b| idents.contains(&b.name))
            .collect()
    }

    /// Evaluates one checked item, `let` binding, statement, or expression.
    pub(crate) fn eval(&mut self, raw: &str) -> Result<CellEvalOutput, String> {
        let code = raw.trim();
        if code.is_empty() {
            return Ok(CellEvalOutput {
                ty_src: "()".to_owned(),
                value: TypedVal::Unit,
                value_text: "()".to_owned(),
                stdout: String::new(),
                effects: Vec::new(),
                digest: TypedVal::Unit.digest(),
                elapsed_ms: 0.0,
                bound_name: None,
            });
        }
        let start = Instant::now();
        if is_top_level_item(code) {
            let mut candidate_items = self.items.clone();
            candidate_items.push(code.to_owned());
            let src = format!("{}\npub fn __repl_check() {{}}\n", candidate_items.join("\n"));
            let mut mir = compile_to_mir_for_target_with_edition(
                "repl_item",
                &src,
                BuildProfile::Dev,
                slime_check::PointerWidth::W64,
                self.edition,
            )
            .map_err(|diags| render_diags("<repl>", &src, &diags, false))?;
            verify_mir(&mut mir).map_err(|diags| render_diags("<repl>", &src, &diags, false))?;
            self.items = candidate_items;
            let digest = digest_str(code);
            self.push_snapshot(code, "item", "defined", &digest);
            return Ok(CellEvalOutput {
                ty_src: "item".to_owned(),
                value: TypedVal::Unit,
                value_text: "defined".to_owned(),
                stdout: String::new(),
                effects: Vec::new(),
                digest,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                bound_name: None,
            });
        }

        let binding_decl = parse_let_binding(code);
        self.cell_counter += 1;
        let cell_id = self.cell_counter;
        let used = self.referenced_bindings(code);
        let params: Vec<String> = used
            .iter()
            .map(|b| format!("{}: {}", b.name, b.ty_src))
            .collect();
        let body = if let Some((bname, _)) = &binding_decl {
            format!("{code}\n    {bname}")
        } else {
            code.to_owned()
        };
        let (inferred_ty, _) = self.probe_type(&params, &body)?;
        // Materialize `str` cells to owned `String` so non-static slices snapshot cleanly
        // without changing the binding's Slime type (`str`).
        let materialize_str = inferred_ty == "str";
        let fn_name = format!("__repl_cell_{cell_id}");
        let ret_clause = if inferred_ty == "()" || inferred_ty == "unit" || inferred_ty == "<error>" {
            String::new()
        } else if materialize_str {
            " -> String".to_owned()
        } else {
            format!(" -> {inferred_ty}")
        };
        let eval_body = if materialize_str {
            format!("let __repl_s = {{\n        {body}\n    }}\n    __repl_s.to_string()")
        } else {
            body
        };
        let src = format!(
            "{}\npub fn {fn_name}({}){ret_clause}{} {{\n    {eval_body}\n}}\n",
            self.items.join("\n"),
            params.join(", "),
            self.uses_clause()
        );
        let mut mir = compile_to_mir_for_target_with_edition(
            "repl_cell",
            &src,
            BuildProfile::Dev,
            slime_check::PointerWidth::W64,
            self.edition,
        )
        .map_err(|diags| render_diags("<repl>", &src, &diags, false))?;
        verify_mir(&mut mir).map_err(|diags| render_diags("<repl>", &src, &diags, false))?;
        let f = mir
            .func_by_name(&fn_name)
            .ok_or_else(|| format!("internal: missing `{fn_name}`"))?;
        let ret_ty = f.ret_ty.clone();
        let param_tys: Vec<MirType> = f.locals.iter().take(f.param_count).map(|l| l.ty.clone()).collect();
        let effects: Vec<String> = f.needs.caps.iter().cloned().collect();

        let mut arg_vals = Vec::with_capacity(used.len());
        for (binding, pty) in used.iter().zip(param_tys.iter()) {
            arg_vals.push(binding.value.to_vm(&mir, pty)?);
        }

        let mut vm = Vm::new(&mir);
        vm.config.max_steps = u64::MAX;
        let mut host_caps = HostCapabilities::from_config(&self.io_cfg)?;
        let exec_res = vm.call_by_name_with_caps(&fn_name, arg_vals, &mut host_caps, None);
        crate::child_scope::cancel_all_scopes(50);
        let stdout = vm.take_stdout();
        let raw_val = exec_res.map_err(|e| format!("{e}"))?;
        host_caps.flush_io_log(&self.io_cfg)?;

        let ty_src = if materialize_str {
            "str".to_owned()
        } else {
            mir_type_to_slime(&mir, &ret_ty).unwrap_or_else(|_| format!("{ret_ty:?}"))
        };
        let value = TypedVal::from_vm(&mir, &ret_ty, &raw_val)?;
        let value_text = value.display();
        let digest = digest_str(&format!("{}\n{}", value.to_canonical_json(), stdout));

        let bound_name = if let Some((bname, _)) = binding_decl {
            if let Some(existing) = self.bindings.iter_mut().find(|b| b.name == bname) {
                existing.ty_src.clone_from(&ty_src);
                existing.value = value.clone();
                existing.digest.clone_from(&digest);
            } else {
                self.bindings.push(CellBinding {
                    name: bname.clone(),
                    ty_src: ty_src.clone(),
                    value: value.clone(),
                    digest: digest.clone(),
                });
            }
            Some(bname)
        } else {
            None
        };
        self.push_snapshot(code, &ty_src, &value_text, &digest);
        Ok(CellEvalOutput {
            ty_src,
            value,
            value_text,
            stdout,
            effects,
            digest,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            bound_name,
        })
    }

    /// Exports the current REPL session as a valid, runnable `.slime` file.
    pub(crate) fn export_slime(&self) -> String {
        let mut out = String::from("//! Exported Slime REPL session.\n");
        for item in &self.items {
            out.push_str(item);
            out.push_str("\n\n");
        }
        out.push_str(&format!("pub fn main(){} {{\n", self.uses_clause()));
        for (idx, snap) in self.history.iter().enumerate() {
            let s = snap.source.trim();
            if is_top_level_item(s) || s.is_empty() {
                continue;
            }
            out.push_str(&format!("    // @cell id=cell_{}\n", idx + 1));
            let is_stmt = s.starts_with("let ")
                || s.starts_with("return ")
                || matches!(snap.ty_src.as_str(), "()" | "unit" | "item");
            if is_stmt {
                for line in s.lines() {
                    out.push_str("    ");
                    out.push_str(line);
                    out.push('\n');
                }
            } else {
                out.push_str("    let _ = {\n");
                for line in s.lines() {
                    out.push_str("        ");
                    out.push_str(line);
                    out.push('\n');
                }
                out.push_str("    }\n");
            }
            out.push_str("    // @end-cell\n");
        }
        out.push_str("}\n");
        out
    }
}

/// Returns `true` when `code` begins with a top-level Slime declaration keyword.
pub(crate) fn is_top_level_item(code: &str) -> bool {
    let trimmed = code.trim_start();
    const PREFIXES: &[&str] = &[
        "fn ", "pub fn ", "struct ", "pub struct ", "enum ", "pub enum ", "trait ",
        "pub trait ", "impl ", "type ", "pub type ", "const ", "pub const ", "use ",
        "pub use ", "mod ", "pub mod ", "cap ", "@",
    ];
    PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

/// Extracts `(name, is_mut)` from a single top-level `let [mut] <ident> [: <ty>] = <expr>` statement.
pub(crate) fn parse_let_binding(code: &str) -> Option<(String, bool)> {
    // Reject multi-statement snippets with more than one `let` at delimiter depth 0,
    // while allowing nested block `let`s inside `let x = { let tmp = ...; tmp }`.
    if code.contains('\n') {
        let mut depth = 0i32;
        let mut top_lets = 0usize;
        for line in code.lines() {
            if depth == 0 && line.trim_start().starts_with("let ") {
                top_lets += 1;
            }
            depth += delimiter_balance(line);
        }
        if top_lets > 1 {
            return None;
        }
    }
    let rest = code.trim_start().strip_prefix("let ")?;
    let (is_mut, rest) = match rest.strip_prefix("mut ") {
        Some(after) => (true, after.trim_start()),
        None => (false, rest.trim_start()),
    };
    let ident_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    if ident_len == 0 {
        return None;
    }
    let name = &rest[..ident_len];
    let after = rest[ident_len..].trim_start();
    if after.starts_with('=') || after.starts_with(':') {
        return Some((name.to_owned(), is_mut));
    }
    None
}

/// Extracts the declared item name from a top-level `fn`/`struct`/`enum`/`trait`/`type`/`const` item.
pub(crate) fn parse_item_name(code: &str) -> Option<String> {
    let mut rest = code.trim_start();
    if let Some(after_pub) = rest.strip_prefix("pub ") {
        rest = after_pub.trim_start();
    }
    for kw in ["fn ", "struct ", "enum ", "trait ", "type ", "const "] {
        if let Some(after_kw) = rest.strip_prefix(kw) {
            let after_kw = after_kw.trim_start();
            let len = after_kw
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            if len > 0 {
                return Some(after_kw[..len].to_owned());
            }
        }
    }
    None
}

/// Advances `i` past a `//` line comment, nested `/* */` comment, or `"..."`/`'...'` literal.
/// Returns `true` when trivia or a literal was consumed.
fn skip_trivia_or_literal(bytes: &[u8], i: &mut usize) -> bool {
    let start = *i;
    if start + 1 < bytes.len() && bytes[start] == b'/' && bytes[start + 1] == b'/' {
        while *i < bytes.len() && bytes[*i] != b'\n' {
            *i += 1;
        }
        return true;
    }
    if start + 1 < bytes.len() && bytes[start] == b'/' && bytes[start + 1] == b'*' {
        let mut depth = 1usize;
        *i += 2;
        while *i < bytes.len() && depth > 0 {
            if *i + 1 < bytes.len() && bytes[*i] == b'/' && bytes[*i + 1] == b'*' {
                depth += 1;
                *i += 2;
            } else if *i + 1 < bytes.len() && bytes[*i] == b'*' && bytes[*i + 1] == b'/' {
                depth -= 1;
                *i += 2;
            } else {
                *i += 1;
            }
        }
        return true;
    }
    if bytes[start] == b'"' || bytes[start] == b'\'' {
        let quote = bytes[start];
        *i += 1;
        while *i < bytes.len() {
            if bytes[*i] == b'\\' {
                *i = (*i + 2).min(bytes.len());
                continue;
            }
            if bytes[*i] == quote {
                *i += 1;
                break;
            }
            *i += 1;
        }
        return true;
    }
    false
}

/// Lexer-aware identifier collector (ignores `//` line comments, nested `/* */` comments, and strings/chars).
pub(crate) fn collect_identifiers(code: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let bytes = code.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if skip_trivia_or_literal(bytes, &mut i) {
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &code[start..i];
            if !matches!(
                ident,
                "let" | "mut" | "fn" | "pub" | "if" | "else" | "match" | "for" | "while"
                    | "loop" | "in" | "return" | "break" | "continue" | "true" | "false"
                    | "struct" | "enum" | "trait" | "impl" | "uses" | "as"
            ) {
                out.insert(ident.to_owned());
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Counts unmatched `{`, `(`, `[` delimiters outside comments/strings/char literals.
pub(crate) fn delimiter_balance(code: &str) -> i32 {
    let bytes = code.as_bytes();
    let mut i = 0usize;
    let mut depth = 0i32;
    while i < bytes.len() {
        if skip_trivia_or_literal(bytes, &mut i) {
            continue;
        }
        match bytes[i] {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    depth
}
