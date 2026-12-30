//! Capture-time privacy replacement and multi-encoding planted-value leak scanning (`W06`).

use std::collections::{BTreeMap, BTreeSet};

use slime_vm::Value;

use crate::codec::{decode_tape_bin, encode_tape_json};
use crate::compact_ring::recover_ring;
use crate::mini_json::{self, hex_decode, hex_encode, Json};
use crate::policy::{RecordPolicy, REDACTED_MARKER};
use crate::request_run::{
    decompress_bytes, RequestArchive, SLMCMP01_MAGIC, SLMRUN02_MAGIC,
};
use crate::slimerun::{decode_slimerun_bin, SlimerunArchive, SLMRUN_MAGIC};
use crate::snapshot::{
    decode_snapshot_bin, encode_snapshot_json, scrub_snapshot_secrets, ExternalEffectKind,
    PortableColumn, PortableValue, ProgramSnapshot, FLAG_SECRETS_SCRUBBED, SNAPSHOT_MAGIC,
    SNAPSHOT_PAGE_SIZE,
};
use crate::tape::Tape;

use super::classify::{FieldPrivacy, PrivateShape, SecretHandling, StandInGenerator, TypePrivacySchema};
use super::crypto::{base64_decode, base64url_decode, zeroize_bytes};
use super::PrivacyError;

const MAX_SCAN_DEPTH: u8 = 3;
const MAX_DECODED_BYTES: usize = 16 * 1024 * 1024;
const TAPE_MAGIC: &[u8; 8] = b"SLMTAPE1";

/// Summary of replacements and secret blocks performed during capture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureReport {
    pub standins_applied: usize,
    pub secrets_blocked: usize,
    pub fields_redacted: usize,
    pub standin_paths: BTreeSet<String>,
    pub redacted_paths: BTreeSet<String>,
}

impl CaptureReport {
    fn note_standin(&mut self, path: &str) {
        self.standins_applied += 1;
        if !path.is_empty() {
            self.standin_paths.insert(path.to_owned());
        }
    }

    fn note_redacted(&mut self, path: &str, is_secret: bool) {
        self.fields_redacted += 1;
        if is_secret {
            self.secrets_blocked += 1;
        }
        if !path.is_empty() {
            self.redacted_paths.insert(path.to_owned());
        }
    }
}

/// Applies type-based privacy rules and stand-in substitution recursively to a JSON value.
///
/// Understands typed `DbCell` objects (`{"t": "text"|"i64"|"f64"|"blob", "v": ...}`),
/// `RequestStart` `raw_hex` HTTP request payloads, and `Secret<T>` fields/wrappers.
pub fn apply_privacy_to_json(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    root_type: Option<&str>,
    val: &Json,
    policy: Option<&RecordPolicy>,
    handling: SecretHandling,
    report: &mut CaptureReport,
) -> Result<Json, PrivacyError> {
    if schema.module_contains_secrets() {
        return match handling {
            SecretHandling::Reject => Err(PrivacyError::SecretRejected {
                context: "module contains erased Secret<T> values".to_owned(),
            }),
            SecretHandling::Redact => {
                report.note_redacted("<module>", true);
                Ok(Json::s(REDACTED_MARKER))
            }
        };
    }
    transform_json(schema, standins, root_type, "", val, policy, handling, report)
}

#[allow(clippy::too_many_arguments)]
fn transform_json(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    struct_type: Option<&str>,
    path: &str,
    val: &Json,
    policy: Option<&RecordPolicy>,
    handling: SecretHandling,
    report: &mut CaptureReport,
) -> Result<Json, PrivacyError> {
    match val {
        Json::Obj(map) => {
            if map.contains_key("__secret") {
                return handle_secret_json(path, handling, report);
            }
            let declared_type = map.get("__type").and_then(Json::as_str).or(struct_type);
            let mut out = BTreeMap::new();
            for (k, v) in map {
                let child_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                if k == "raw_hex" {
                    if let Some(hex) = v.as_str() {
                        let sanitized = sanitize_raw_hex_http(
                            schema,
                            standins,
                            hex,
                            policy,
                            handling,
                            &child_path,
                            report,
                        )?;
                        out.insert(k.clone(), Json::s(sanitized));
                        continue;
                    }
                }
                if k == "path" && matches!(v, Json::Str(_)) {
                    let cls = schema.classify(declared_type, k, None, policy);
                    if cls == FieldPrivacy::Public {
                        if let Some(raw_path) = v.as_str() {
                            let sanitized = sanitize_url_target(
                                schema,
                                standins,
                                raw_path,
                                policy,
                                handling,
                                &child_path,
                                report,
                            )?;
                            out.insert(k.clone(), Json::s(sanitized));
                            continue;
                        }
                    }
                }
                let cls = schema.classify(declared_type, k, None, policy);
                let next_val = match cls {
                    FieldPrivacy::Secret => handle_secret_json(&child_path, handling, report)?,
                    FieldPrivacy::Private(shape) => {
                        replace_json_with_standin(standins, &shape, &child_path, v, report)?
                    }
                    FieldPrivacy::Public => {
                        // Preserve `table` context for `TxPrestate`/`TxCommitIntent` row columns.
                        let next_type = if k == "cols" {
                            map.get("table").and_then(Json::as_str).or(declared_type)
                        } else {
                            declared_type
                        };
                        transform_json(
                            schema,
                            standins,
                            next_type,
                            &child_path,
                            v,
                            policy,
                            handling,
                            report,
                        )?
                    }
                };
                out.insert(k.clone(), next_val);
            }
            // Keep `TablePrestate.rows[].pk` synchronized with a private/secret `pk_column`.
            if let (Some(tbl_name), Some(pk_col)) = (
                map.get("table").and_then(Json::as_str),
                map.get("pk_column").and_then(Json::as_str),
            ) {
                let pk_cls = schema.classify(Some(tbl_name), pk_col, None, policy);
                if let Some(Json::Arr(rows)) = out.get_mut("rows") {
                    for (ri, row) in rows.iter_mut().enumerate() {
                        if let Json::Obj(rmap) = row {
                            if let Some(pk_val) = rmap.get("pk").cloned() {
                                let pk_path = format!("{path}.rows[{ri}].pk");
                                let new_pk = match pk_cls {
                                    FieldPrivacy::Secret => {
                                        handle_secret_json(&pk_path, handling, report)?
                                    }
                                    FieldPrivacy::Private(ref shape) => replace_json_with_standin(
                                        standins, shape, &pk_path, &pk_val, report,
                                    )?,
                                    FieldPrivacy::Public => pk_val,
                                };
                                rmap.insert("pk".to_owned(), new_pk);
                            }
                        }
                    }
                }
            }
            Ok(Json::Obj(out))
        }
        Json::Arr(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let child_path = format!("{path}[{idx}]");
                let item_type = item
                    .get("table")
                    .and_then(Json::as_str)
                    .or(struct_type);
                out.push(transform_json(
                    schema, standins, item_type, &child_path, item, policy, handling, report,
                )?);
            }
            Ok(Json::Arr(out))
        }
        Json::Str(s) if looks_like_inline_secret(s) => handle_secret_json(path, handling, report),
        Json::Str(s) if (s.starts_with('{') || s.starts_with('[')) && s.len() >= 2 => {
            if let Ok(nested) = mini_json::parse(s) {
                let cleaned = transform_json(
                    schema,
                    standins,
                    struct_type,
                    path,
                    &nested,
                    policy,
                    handling,
                    report,
                )?;
                Ok(Json::s(cleaned.to_compact()))
            } else {
                Ok(val.clone())
            }
        }
        other => Ok(other.clone()),
    }
}

fn handle_secret_json(
    path: &str,
    handling: SecretHandling,
    report: &mut CaptureReport,
) -> Result<Json, PrivacyError> {
    match handling {
        SecretHandling::Reject => Err(PrivacyError::SecretRejected {
            context: format!("secret field `{path}`"),
        }),
        SecretHandling::Redact => {
            report.note_redacted(path, true);
            Ok(Json::s(REDACTED_MARKER))
        }
    }
}

fn replace_json_with_standin(
    standins: &StandInGenerator,
    shape: &PrivateShape,
    path: &str,
    val: &Json,
    report: &mut CaptureReport,
) -> Result<Json, PrivacyError> {
    // Handle `DbCell` typed wrappers: `{"t": "text"|"i64"|"f64"|"blob"|"null", "v": ...}`.
    if let Json::Obj(map) = val {
        if let Some(tag) = map.get("t").and_then(Json::as_str) {
            let mut out = map.clone();
            match tag {
                "text" => {
                    if let Some(orig) = map.get("v").and_then(Json::as_str) {
                        let repl = standins.stand_in_str(shape, "capture", orig);
                        out.insert("v".to_owned(), Json::s(repl));
                        report.note_standin(path);
                        return Ok(Json::Obj(out));
                    }
                }
                "i64" => {
                    if let Some(orig) = map.get("v").and_then(Json::as_i64) {
                        let repl = standins.stand_in_i64("capture", orig);
                        out.insert("v".to_owned(), Json::Int(repl));
                        report.note_standin(path);
                        return Ok(Json::Obj(out));
                    }
                }
                "f64" => {
                    if let Some(bits) = map.get("v").and_then(Json::as_u64) {
                        let orig = f64::from_bits(bits);
                        let repl = standins.stand_in_i64("capture", orig as i64) as f64;
                        out.insert("v".to_owned(), Json::Uint(repl.to_bits()));
                        report.note_standin(path);
                        return Ok(Json::Obj(out));
                    }
                }
                "blob" => {
                    if let Some(hx) = map.get("v").and_then(Json::as_str) {
                        if let Ok(raw) = hex_decode(hx) {
                            let repl = standins.stand_in_bytes("capture", &raw);
                            out.insert("v".to_owned(), Json::s(hex_encode(&repl)));
                            report.note_standin(path);
                            return Ok(Json::Obj(out));
                        }
                    }
                }
                "null" => return Ok(val.clone()),
                _ => {}
            }
        }
        // Nested object inside a private field: recurse per element to preserve shape.
        let mut out = BTreeMap::new();
        for (k, v) in map {
            let child = format!("{path}.{k}");
            out.insert(k.clone(), replace_json_with_standin(standins, shape, &child, v, report)?);
        }
        return Ok(Json::Obj(out));
    }
    match val {
        Json::Str(s) => {
            report.note_standin(path);
            if *shape == PrivateShape::NumericId {
                if let Ok(n) = s.parse::<i64>() {
                    return Ok(Json::s(standins.stand_in_i64("capture", n).to_string()));
                }
            }
            Ok(Json::s(standins.stand_in_str(shape, "capture", s)))
        }
        Json::Int(n) => {
            report.note_standin(path);
            Ok(Json::Int(standins.stand_in_i64("capture", *n)))
        }
        Json::Uint(n) => {
            report.note_standin(path);
            Ok(Json::Uint(standins.stand_in_u64("capture", *n)))
        }
        Json::Arr(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let child = format!("{path}[{i}]");
                out.push(replace_json_with_standin(standins, shape, &child, item, report)?);
            }
            Ok(Json::Arr(out))
        }
        other => Ok(other.clone()),
    }
}

fn sanitize_url_target(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    target: &str,
    policy: Option<&RecordPolicy>,
    handling: SecretHandling,
    path: &str,
    report: &mut CaptureReport,
) -> Result<String, PrivacyError> {
    let (before_frag, frag) = match target.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (target, None),
    };
    let mut out = match before_frag.split_once('?') {
        None => before_frag.to_owned(),
        Some((p, q)) => format!(
            "{p}?{}",
            sanitize_kv_query(schema, standins, q, policy, handling, path, report)?
        ),
    };
    if let Some(f) = frag {
        out.push('#');
        if f.contains('=') {
            out.push_str(&sanitize_kv_query(
                schema, standins, f, policy, handling, path, report,
            )?);
        } else if looks_like_inline_secret(&percent_decode(f)) {
            if handling == SecretHandling::Reject {
                return Err(PrivacyError::SecretRejected {
                    context: format!("secret fragment at `{path}`"),
                });
            }
            report.note_redacted(path, true);
            out.push_str(REDACTED_MARKER);
        } else {
            out.push_str(f);
        }
    }
    Ok(out)
}

fn sanitize_kv_query(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    encoded: &str,
    policy: Option<&RecordPolicy>,
    handling: SecretHandling,
    scope: &str,
    report: &mut CaptureReport,
) -> Result<String, PrivacyError> {
    let mut parts = Vec::new();
    for pair in encoded.split('&') {
        let Some((raw_k, raw_v)) = pair.split_once('=') else {
            parts.push(pair.to_owned());
            continue;
        };
        let key = percent_decode(raw_k);
        let val = percent_decode(raw_v);
        let fpath = format!("{scope}.{key}");
        match schema.classify(None, &key, None, policy) {
            FieldPrivacy::Secret => {
                if handling == SecretHandling::Reject {
                    return Err(PrivacyError::SecretRejected {
                        context: format!("secret query/form field `{fpath}`"),
                    });
                }
                report.note_redacted(&fpath, true);
                parts.push(format!("{raw_k}={REDACTED_MARKER}"));
            }
            FieldPrivacy::Private(shape) => {
                let repl = standins.stand_in_str(&shape, "capture", &val);
                report.note_standin(&fpath);
                parts.push(format!("{raw_k}={repl}"));
            }
            FieldPrivacy::Public => {
                if looks_like_inline_secret(&val) {
                    if handling == SecretHandling::Reject {
                        return Err(PrivacyError::SecretRejected {
                            context: format!("secret value in `{fpath}`"),
                        });
                    }
                    report.note_redacted(&fpath, true);
                    parts.push(format!("{raw_k}={REDACTED_MARKER}"));
                } else {
                    parts.push(pair.to_owned());
                }
            }
        }
    }
    Ok(parts.join("&"))
}

fn sanitize_raw_hex_http(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    hex: &str,
    policy: Option<&RecordPolicy>,
    handling: SecretHandling,
    path: &str,
    report: &mut CaptureReport,
) -> Result<String, PrivacyError> {
    let raw = hex_decode(hex).map_err(|e| PrivacyError::Codec(format!("bad raw_hex: {e}")))?;
    let Ok(text) = std::str::from_utf8(&raw) else {
        let repl = standins.stand_in_bytes(path, &raw);
        report.note_standin(path);
        return Ok(hex_encode(&repl));
    };
    let sep = match (text.find("\r\n\r\n"), text.find("\n\n")) {
        (Some(a), Some(b)) if a <= b => "\r\n\r\n",
        (Some(_), Some(_)) => "\n\n",
        (Some(_), None) => "\r\n\r\n",
        _ => "\n\n",
    };
    let (head, body) = match text.split_once(sep) {
        Some((h, b)) => (h, Some(b)),
        None => (text, None),
    };
    let line_sep = if head.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::new();
    let mut lines = head.split(line_sep);
    if let Some(first) = lines.next() {
        let mut parts = first.splitn(3, ' ');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(method), Some(target), Some(ver)) if ver.starts_with("HTTP/") => {
                let clean_t = sanitize_url_target(
                    schema, standins, target, policy, handling, path, report,
                )?;
                out.push_str(method);
                out.push(' ');
                out.push_str(&clean_t);
                out.push(' ');
                out.push_str(ver);
            }
            _ => out.push_str(first),
        }
    }
    let mut is_form = false;
    for line in lines {
        out.push_str(line_sep);
        if let Some((name, val)) = line.split_once(':') {
            let k = name.trim();
            let v = val.trim();
            if k.eq_ignore_ascii_case("content-type")
                && v.to_ascii_lowercase().contains("application/x-www-form-urlencoded")
            {
                is_form = true;
            }
            let hpath = format!("{path}.header.{k}");
            match schema.classify(None, k, None, policy) {
                FieldPrivacy::Secret => {
                    if handling == SecretHandling::Reject {
                        return Err(PrivacyError::SecretRejected {
                            context: format!("secret HTTP header `{k}`"),
                        });
                    }
                    report.note_redacted(&hpath, true);
                    out.push_str(&format!("{k}: {REDACTED_MARKER}"));
                    continue;
                }
                FieldPrivacy::Private(shape) => {
                    let repl = standins.stand_in_str(&shape, "capture", v);
                    report.note_standin(&hpath);
                    out.push_str(&format!("{k}: {repl}"));
                    continue;
                }
                FieldPrivacy::Public if looks_like_inline_secret(v) => {
                    if handling == SecretHandling::Reject {
                        return Err(PrivacyError::SecretRejected {
                            context: format!("credential value in HTTP header `{k}`"),
                        });
                    }
                    report.note_redacted(&hpath, true);
                    out.push_str(&format!("{k}: {REDACTED_MARKER}"));
                    continue;
                }
                FieldPrivacy::Public => {}
            }
        }
        out.push_str(line);
    }
    if let Some(b) = body {
        out.push_str(sep);
        let trimmed = b.trim();
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            let parsed = mini_json::parse(trimmed)
                .map_err(|e| PrivacyError::Codec(format!("invalid JSON HTTP body: {e}")))?;
            let cleaned = transform_json(
                schema,
                standins,
                None,
                &format!("{path}.body"),
                &parsed,
                policy,
                handling,
                report,
            )?;
            out.push_str(&cleaned.to_compact());
        } else if is_form || looks_like_form(trimmed) {
            out.push_str(&sanitize_kv_query(
                schema,
                standins,
                trimmed,
                policy,
                handling,
                &format!("{path}.body"),
                report,
            )?);
        } else if looks_like_inline_secret(trimmed) {
            if handling == SecretHandling::Reject {
                return Err(PrivacyError::SecretRejected {
                    context: format!("credential HTTP body at `{path}`"),
                });
            }
            report.note_redacted(path, true);
            out.push_str(REDACTED_MARKER);
        } else {
            out.push_str(b);
        }
    }
    Ok(hex_encode(out.as_bytes()))
}

/// Captures a privacy-transformed `SLMRUN02` `RequestArchive` where private typed fields
/// are replaced with deterministic stand-ins and `Secret` values are blocked or redacted.
pub fn capture_request_archive(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    archive: &RequestArchive,
    policy: Option<&RecordPolicy>,
    handling: SecretHandling,
) -> Result<(RequestArchive, CaptureReport), PrivacyError> {
    let mut report = CaptureReport::default();
    let default_policy = RecordPolicy::default();
    let eff_policy = policy.unwrap_or(&default_policy);
    let mut out = archive.clone();
    // Remember table -> pk_column mappings so `StagedWrite.pk` stays aligned if private.
    let mut pk_cols: BTreeMap<String, String> = BTreeMap::new();
    for ev in &out.events {
        if let Some(tables) = ev.payload.get("tables").and_then(Json::as_arr) {
            for t in tables {
                if let (Some(name), Some(pk_col)) = (
                    t.get("table").and_then(Json::as_str),
                    t.get("pk_column").and_then(Json::as_str),
                ) {
                    pk_cols.insert(name.to_owned(), pk_col.to_owned());
                }
            }
        }
    }
    for ev in &mut out.events {
        let ev_scope = if ev.request_id.is_empty() {
            ev.kind.as_str().to_owned()
        } else {
            format!("{}:{}", ev.kind.as_str(), ev.request_id)
        };
        ev.payload = apply_privacy_to_json(
            schema,
            standins,
            None,
            &ev.payload,
            Some(eff_policy),
            handling,
            &mut report,
        )?;
        // Also align `StagedWrite.pk` when its table's primary-key column is private/secret.
        if let Some(Json::Arr(writes)) = ev.payload.get("writes").cloned() {
            let mut updated = writes;
            for (wi, w) in updated.iter_mut().enumerate() {
                if let Json::Obj(wmap) = w {
                    if let Some(tbl) = wmap.get("table").and_then(Json::as_str).map(str::to_owned) {
                        if let Some(pk_col) = pk_cols.get(&tbl) {
                            let cls = schema.classify(Some(&tbl), pk_col, None, Some(eff_policy));
                            if let Some(pk_val) = wmap.get("pk").cloned() {
                                let pk_path = format!("{ev_scope}.writes[{wi}].pk");
                                let new_pk = match cls {
                                    FieldPrivacy::Secret => {
                                        handle_secret_json(&pk_path, handling, &mut report)?
                                    }
                                    FieldPrivacy::Private(ref shape) => replace_json_with_standin(
                                        standins, shape, &pk_path, &pk_val, &mut report,
                                    )?,
                                    FieldPrivacy::Public => pk_val,
                                };
                                wmap.insert("pk".to_owned(), new_pk);
                            }
                        }
                    }
                }
            }
            if let Json::Obj(pmap) = &mut ev.payload {
                pmap.insert("writes".to_owned(), Json::Arr(updated));
            }
        }
        // Also normalize top-level `RequestEvent::request_id` when typed private.
        if !ev.request_id.is_empty() {
            if let FieldPrivacy::Private(shape) =
                schema.classify(None, "request_id", None, Some(eff_policy))
            {
                ev.request_id = standins.stand_in_str(&shape, "capture", &ev.request_id);
                report.note_standin(&ev_scope);
            }
        }
    }
    for p in &report.redacted_paths {
        if !out.header.redacted_fields.contains(p) {
            out.header.redacted_fields.push(p.clone());
        }
    }
    out.header.redacted_fields.sort();
    Ok((out, report))
}

/// Captures a privacy-transformed `.tape` (`Tape<Value>`) using `TypePrivacySchema` struct metadata.
pub fn capture_tape(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    tape: &Tape<Value>,
    handling: SecretHandling,
) -> Result<(Tape<Value>, CaptureReport), PrivacyError> {
    let mut report = CaptureReport::default();
    if schema.module_contains_secrets() {
        if handling == SecretHandling::Reject {
            return Err(PrivacyError::SecretRejected {
                context: "tape captured from module containing erased Secret<T> values".to_owned(),
            });
        }
        report.note_redacted("tape", true);
    }
    let mut out = tape.clone();
    for (idx, val) in out.inputs.iter_mut().enumerate() {
        let path = format!("inputs[{idx}]");
        *val = transform_vm_value(schema, standins, &path, val, handling, &mut report)?;
    }
    Ok((out, report))
}

fn transform_vm_value(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    path: &str,
    val: &Value,
    handling: SecretHandling,
    report: &mut CaptureReport,
) -> Result<Value, PrivacyError> {
    if schema.module_contains_secrets() {
        return Ok(match val {
            Value::I32(_) => Value::I32(0),
            Value::I64(_) => Value::I64(0),
            Value::U32(_) => Value::U32(0),
            Value::U64(_) => Value::U64(0),
            Value::F32(_) => Value::F32(0.0),
            Value::F64(_) => Value::F64(0.0),
            Value::Bool(_) => Value::Bool(false),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|v| transform_vm_value(schema, standins, path, v, handling, report))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Value::Tuple(items) => Value::Tuple(
                items
                    .iter()
                    .map(|v| transform_vm_value(schema, standins, path, v, handling, report))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Value::Struct { id, fields } => Value::Struct {
                id: *id,
                fields: fields
                    .iter()
                    .map(|v| transform_vm_value(schema, standins, path, v, handling, report))
                    .collect::<Result<Vec<_>, _>>()?,
            },
            other => other.clone(),
        });
    }
    match val {
        Value::Struct { id, fields } => {
            let meta = schema.mir_struct_by_id(id.index() as u32);
            let mut out = Vec::with_capacity(fields.len());
            for (fi, fv) in fields.iter().enumerate() {
                let (fname, cls) = meta
                    .and_then(|m| m.fields.get(fi))
                    .map(|(n, c)| (n.as_str(), c.clone()))
                    .unwrap_or(("field", FieldPrivacy::Public));
                let fpath = format!("{path}.{fname}");
                let next = match cls {
                    FieldPrivacy::Secret => match handling {
                        SecretHandling::Reject => {
                            return Err(PrivacyError::SecretRejected {
                                context: format!("secret struct field `{fpath}`"),
                            });
                        }
                        SecretHandling::Redact => {
                            report.note_redacted(&fpath, true);
                            redact_vm_value(fv)
                        }
                    },
                    FieldPrivacy::Private(_shape) => {
                        standin_vm_value(standins, &fpath, fv, report)
                    }
                    FieldPrivacy::Public => {
                        transform_vm_value(schema, standins, &fpath, fv, handling, report)?
                    }
                };
                out.push(next);
            }
            Ok(Value::Struct { id: *id, fields: out })
        }
        Value::Tuple(items) => Ok(Value::Tuple(
            items
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    transform_vm_value(schema, standins, &format!("{path}.{i}"), v, handling, report)
                })
                .collect::<Result<Vec<_>, _>>()?,
        )),
        Value::Array(items) => Ok(Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    transform_vm_value(schema, standins, &format!("{path}[{i}]"), v, handling, report)
                })
                .collect::<Result<Vec<_>, _>>()?,
        )),
        other => Ok(other.clone()),
    }
}

fn redact_vm_value(val: &Value) -> Value {
    match val {
        Value::Bool(_) => Value::Bool(false),
        Value::I32(_) => Value::I32(0),
        Value::I64(_) => Value::I64(0),
        Value::U32(_) => Value::U32(0),
        Value::U64(_) => Value::U64(0),
        Value::F32(_) => Value::F32(0.0),
        Value::F64(_) => Value::F64(0.0),
        Value::Array(items) => Value::Array(items.iter().map(redact_vm_value).collect()),
        Value::Tuple(items) => Value::Tuple(items.iter().map(redact_vm_value).collect()),
        Value::Struct { id, fields } => Value::Struct {
            id: *id,
            fields: fields.iter().map(redact_vm_value).collect(),
        },
        other => other.clone(),
    }
}

fn standin_vm_value(
    standins: &StandInGenerator,
    path: &str,
    val: &Value,
    report: &mut CaptureReport,
) -> Value {
    match val {
        Value::I32(n) => {
            report.note_standin(path);
            let mapped = standins.stand_in_i64(path, i64::from(*n));
            Value::I32(mapped.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
        }
        Value::I64(n) => {
            report.note_standin(path);
            Value::I64(standins.stand_in_i64(path, *n))
        }
        Value::U32(n) => {
            report.note_standin(path);
            Value::U32(standins.stand_in_u64(path, u64::from(*n)) as u32)
        }
        Value::U64(n) => {
            report.note_standin(path);
            Value::U64(standins.stand_in_u64(path, *n))
        }
        Value::Array(items) => {
            // Byte arrays (`u8`-encoded `I32`/`U32` elements) preserve exact byte length.
            if !items.is_empty() && items.iter().all(|x| matches!(x, Value::U32(v) if *v <= 255)) {
                let raw: Vec<u8> = items
                    .iter()
                    .filter_map(|x| match x {
                        Value::U32(v) => Some(*v as u8),
                        _ => None,
                    })
                    .collect();
                let repl = standins.stand_in_bytes(path, &raw);
                report.note_standin(path);
                return Value::Array(repl.into_iter().map(|b| Value::U32(u32::from(b))).collect());
            }
            Value::Array(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, v)| standin_vm_value(standins, &format!("{path}[{i}]"), v, report))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

/// Captures a privacy-transformed `SLMRUN01` archive, scrubbing `fs_refs`, `snapshots`,
/// `payloads`, and embedded `.tape` bytes.
pub fn capture_slimerun(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    archive: &SlimerunArchive,
    secret_needles: &[&[u8]],
    handling: SecretHandling,
) -> Result<(SlimerunArchive, CaptureReport), PrivacyError> {
    let mut report = CaptureReport::default();
    if schema.module_contains_secrets() && handling == SecretHandling::Reject {
        return Err(PrivacyError::SecretRejected {
            context: "SLMRUN01 archive captured from module containing erased Secret<T> values"
                .to_owned(),
        });
    }
    let mut out = archive.clone();
    for (i, fs_ref) in out.fs_refs.iter_mut().enumerate() {
        if let Some(bytes) = &mut fs_ref.inline_bytes {
            scrub_buffer_needles(
                bytes,
                secret_needles,
                &format!("fs_refs[{i}].inline_bytes"),
                handling,
                &mut report,
            )?;
            fs_ref.content_sha256 = None;
        }
    }
    for (i, snap) in out.snapshots.iter_mut().enumerate() {
        scrub_buffer_needles(
            &mut snap.bytes,
            secret_needles,
            &format!("snapshots[{i}].bytes"),
            handling,
            &mut report,
        )?;
    }
    let default_policy = RecordPolicy::default();
    for (i, payload) in out.payloads.iter_mut().enumerate() {
        if let Ok(text) = std::str::from_utf8(payload) {
            if let Ok(j) = mini_json::parse(text) {
                let cleaned = apply_privacy_to_json(
                    schema,
                    standins,
                    None,
                    &j,
                    Some(&default_policy),
                    handling,
                    &mut report,
                )?;
                *payload = cleaned.to_compact().into_bytes();
            }
        }
        scrub_buffer_needles(
            payload,
            secret_needles,
            &format!("payloads[{i}]"),
            handling,
            &mut report,
        )?;
    }
    if let Some(tape_bytes) = &out.embedded_tape {
        let tape = decode_tape_bin(tape_bytes)
            .map_err(|e| PrivacyError::Codec(format!("decode embedded tape: {e}")))?;
        let (clean_tape, tape_report) = capture_tape(schema, standins, &tape, handling)?;
        merge_report(&mut report, tape_report);
        out.embedded_tape = Some(
            crate::codec::encode_tape_bin(&clean_tape)
                .map_err(|e| PrivacyError::Codec(format!("encode embedded tape: {e}")))?,
        );
    }
    Ok((out, report))
}

fn scrub_buffer_needles(
    buf: &mut [u8],
    needles: &[&[u8]],
    path: &str,
    handling: SecretHandling,
    report: &mut CaptureReport,
) -> Result<(), PrivacyError> {
    for &needle in needles {
        if needle.is_empty() || needle.len() > buf.len() {
            continue;
        }
        let mut pos = 0usize;
        while pos + needle.len() <= buf.len() {
            if &buf[pos..pos + needle.len()] == needle {
                if handling == SecretHandling::Reject {
                    return Err(PrivacyError::SecretRejected {
                        context: format!("secret bytes in `{path}` at offset {pos}"),
                    });
                }
                zeroize_bytes(&mut buf[pos..pos + needle.len()]);
                report.note_redacted(path, true);
                pos += needle.len();
            } else {
                pos += 1;
            }
        }
    }
    Ok(())
}

/// Captures a privacy-scrubbed `SLMSNP01` crash snapshot, including secret spans that cross
/// 4 KiB CoW dirty-page boundaries, typed `PortableValue` fields, symbolic external effects,
/// and `stdout`.
pub fn capture_crash_snapshot(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    snapshot: &ProgramSnapshot,
    heap_page_spans: &[(u32, Vec<(usize, usize)>)],
    effect_spans: &[(usize, Vec<(usize, usize)>)],
    secret_needles: &[&[u8]],
    handling: SecretHandling,
) -> Result<(ProgramSnapshot, CaptureReport), PrivacyError> {
    let mut report = CaptureReport::default();
    if schema.module_contains_secrets() && handling == SecretHandling::Reject {
        return Err(PrivacyError::SecretRejected {
            context: "crash snapshot from module containing erased Secret<T> values".to_owned(),
        });
    }
    let mut out = snapshot.clone();
    scrub_snapshot_secrets(&mut out, heap_page_spans, effect_spans);
    for (_, spans) in heap_page_spans {
        report.fields_redacted += spans.len();
        report.secrets_blocked += spans.len();
    }
    // Scrub needles across contiguous 4 KiB dirty-page runs so page-boundary secrets cannot survive.
    scrub_cross_page_dirty_pages(&mut out, secret_needles, handling, &mut report)?;

    for (i, eff) in out.effects.iter_mut().enumerate() {
        let p = format!("effects[{i}]");
        match &mut eff.kind {
            ExternalEffectKind::Custom { args_payload, .. } => {
                scrub_buffer_needles(args_payload, secret_needles, &p, handling, &mut report)?;
            }
            ExternalEffectKind::HttpRequest { target, .. } => {
                *target = sanitize_url_target(
                    schema, standins, target, None, handling, &p, &mut report,
                )?;
            }
            ExternalEffectKind::File { path_key, .. } => {
                let (clean, r) =
                    sanitize_log_line(schema, standins, None, path_key, secret_needles, handling)?;
                merge_report(&mut report, r);
                *path_key = clean;
            }
            ExternalEffectKind::DatabaseConn { dsn_key, .. } => {
                let (clean, r) =
                    sanitize_log_line(schema, standins, None, dsn_key, secret_needles, handling)?;
                merge_report(&mut report, r);
                *dsn_key = clean;
            }
            ExternalEffectKind::TcpStream {
                peer_key,
                local_key,
                tls_sni,
                ..
            } => {
                let (clean_peer, r) =
                    sanitize_log_line(schema, standins, None, peer_key, secret_needles, handling)?;
                merge_report(&mut report, r);
                *peer_key = clean_peer;
                if let Some(lk) = local_key {
                    let (clean_lk, r) =
                        sanitize_log_line(schema, standins, None, lk, secret_needles, handling)?;
                    merge_report(&mut report, r);
                    *lk = clean_lk;
                }
                if let Some(sni) = tls_sni {
                    let (clean_sni, r) =
                        sanitize_log_line(schema, standins, None, sni, secret_needles, handling)?;
                    merge_report(&mut report, r);
                    *sni = clean_sni;
                }
            }
            _ => {}
        }
    }
    for (i, gv) in out.globals.iter_mut().enumerate() {
        *gv = transform_portable_value(
            schema,
            standins,
            &format!("globals[{i}]"),
            gv,
            handling,
            &mut report,
        )?;
    }
    for (fi, frame) in out.frames.iter_mut().enumerate() {
        for (li, slot) in frame.locals.iter_mut().enumerate() {
            if let Some(v) = slot {
                *v = transform_portable_value(
                    schema,
                    standins,
                    &format!("frames[{fi}].locals[{li}]"),
                    v,
                    handling,
                    &mut report,
                )?;
            }
        }
    }
    for (k, v) in &mut out.temp_cells {
        *v = transform_portable_value(
            schema,
            standins,
            &format!("temp_cells[{k}]"),
            v,
            handling,
            &mut report,
        )?;
    }
    for (k, v) in &mut out.heap_cells {
        *v = transform_portable_value(
            schema,
            standins,
            &format!("heap_cells[{k}]"),
            v,
            handling,
            &mut report,
        )?;
    }
    for (k, (_, _, maybe_v)) in &mut out.shared_cells {
        if let Some(v) = maybe_v {
            *v = transform_portable_value(
                schema,
                standins,
                &format!("shared_cells[{k}]"),
                v,
                handling,
                &mut report,
            )?;
        }
    }
    for (ti, tbl) in out.tables.iter_mut().enumerate() {
        let mut tcols = Vec::with_capacity(tbl.columns.len());
        let struct_meta = tbl.struct_id.and_then(|id| schema.mir_struct_by_id(id));
        for (ci, col) in tbl.columns.iter().enumerate() {
            let cname = tbl.col_names.get(ci).map(String::as_str).unwrap_or("col");
            let cls = struct_meta
                .and_then(|m| m.fields.iter().find(|(n, _)| n == cname))
                .map(|(_, c)| c.clone())
                .unwrap_or_else(|| {
                    schema.classify(struct_meta.map(|m| m.name.as_str()), cname, None, None)
                });
            let cpath = format!("tables[{ti}].{cname}");
            tcols.push(transform_portable_col(
                schema, standins, &cpath, col, &cls, handling, &mut report,
            )?);
        }
        tbl.columns = tcols;
    }
    if !out.stdout.is_empty() {
        let mut lines = Vec::new();
        for line in out.stdout.split('\n') {
            let (clean, r) =
                sanitize_log_line(schema, standins, None, line, secret_needles, handling)?;
            merge_report(&mut report, r);
            lines.push(clean);
        }
        out.stdout = lines.join("\n");
    }
    out.header.flags |= FLAG_SECRETS_SCRUBBED;
    Ok((out, report))
}

fn scrub_cross_page_dirty_pages(
    snap: &mut ProgramSnapshot,
    secret_needles: &[&[u8]],
    handling: SecretHandling,
    report: &mut CaptureReport,
) -> Result<(), PrivacyError> {
    if secret_needles.is_empty() || snap.heap.dirty_pages.is_empty() {
        return Ok(());
    }
    let mut order: Vec<usize> = (0..snap.heap.dirty_pages.len()).collect();
    order.sort_by_key(|&i| snap.heap.dirty_pages[i].page_index);

    let mut run_start = 0usize;
    while run_start < order.len() {
        let mut run_end = run_start + 1;
        while run_end < order.len()
            && snap.heap.dirty_pages[order[run_end]].page_index
                == snap.heap.dirty_pages[order[run_end - 1]].page_index.saturating_add(1)
        {
            run_end += 1;
        }
        let mut flat = Vec::with_capacity((run_end - run_start) * SNAPSHOT_PAGE_SIZE);
        for &idx in &order[run_start..run_end] {
            flat.extend_from_slice(&snap.heap.dirty_pages[idx].bytes);
        }
        let before_redacted = report.fields_redacted;
        scrub_buffer_needles(
            &mut flat,
            secret_needles,
            "heap.dirty_pages",
            handling,
            report,
        )?;
        if report.fields_redacted != before_redacted {
            snap.heap.content_sha256 = None;
            for (k, &idx) in order[run_start..run_end].iter().enumerate() {
                let start = k * SNAPSHOT_PAGE_SIZE;
                snap.heap.dirty_pages[idx]
                    .bytes
                    .copy_from_slice(&flat[start..start + SNAPSHOT_PAGE_SIZE]);
            }
        }
        run_start = run_end;
    }
    Ok(())
}

fn transform_portable_col(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    path: &str,
    col: &PortableColumn,
    cls: &FieldPrivacy,
    handling: SecretHandling,
    report: &mut CaptureReport,
) -> Result<PortableColumn, PrivacyError> {
    if let FieldPrivacy::Secret = cls {
        if handling == SecretHandling::Reject {
            return Err(PrivacyError::SecretRejected {
                context: format!("secret snapshot column `{path}`"),
            });
        }
        report.note_redacted(path, true);
        return Ok(match col {
            PortableColumn::Unit(n) => PortableColumn::Unit(*n),
            PortableColumn::Bool(v) => PortableColumn::Bool(vec![false; v.len()]),
            PortableColumn::I32(v) => PortableColumn::I32(vec![0; v.len()]),
            PortableColumn::I64(v) => PortableColumn::I64(vec![0; v.len()]),
            PortableColumn::U32(v) => PortableColumn::U32(vec![0; v.len()]),
            PortableColumn::U64(v) => PortableColumn::U64(vec![0; v.len()]),
            PortableColumn::F32Bits(v) => PortableColumn::F32Bits(vec![0; v.len()]),
            PortableColumn::F64Bits(v) => PortableColumn::F64Bits(vec![0; v.len()]),
            PortableColumn::Vec2Bits(v) => PortableColumn::Vec2Bits(vec![[0; 2]; v.len()]),
            PortableColumn::Vec3Bits(v) => PortableColumn::Vec3Bits(vec![[0; 3]; v.len()]),
            PortableColumn::Vec4Bits(v) => PortableColumn::Vec4Bits(vec![[0; 4]; v.len()]),
            PortableColumn::Mat4Bits(v) => PortableColumn::Mat4Bits(vec![[0; 16]; v.len()]),
            PortableColumn::Generic(v) => {
                PortableColumn::Generic(vec![PortableValue::Unit; v.len()])
            }
        });
    }
    if let FieldPrivacy::Private(_shape) = cls {
        return Ok(match col {
            PortableColumn::I32(v) => {
                report.note_standin(path);
                PortableColumn::I32(
                    v.iter()
                        .map(|n| standins.stand_in_i64(path, i64::from(*n)) as i32)
                        .collect(),
                )
            }
            PortableColumn::I64(v) => {
                report.note_standin(path);
                PortableColumn::I64(v.iter().map(|n| standins.stand_in_i64(path, *n)).collect())
            }
            PortableColumn::U32(v) => {
                report.note_standin(path);
                PortableColumn::U32(
                    v.iter()
                        .map(|n| standins.stand_in_u64(path, u64::from(*n)) as u32)
                        .collect(),
                )
            }
            PortableColumn::U64(v) => {
                report.note_standin(path);
                PortableColumn::U64(v.iter().map(|n| standins.stand_in_u64(path, *n)).collect())
            }
            PortableColumn::Generic(v) => PortableColumn::Generic(
                v.iter()
                    .enumerate()
                    .map(|(i, pv)| {
                        standin_portable_value(standins, &format!("{path}[{i}]"), pv, report)
                    })
                    .collect(),
            ),
            other => other.clone(),
        });
    }
    match col {
        PortableColumn::Generic(v) => Ok(PortableColumn::Generic(
            v.iter()
                .enumerate()
                .map(|(i, pv)| {
                    transform_portable_value(
                        schema,
                        standins,
                        &format!("{path}[{i}]"),
                        pv,
                        handling,
                        report,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?,
        )),
        other => Ok(other.clone()),
    }
}

fn transform_portable_value(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    path: &str,
    val: &PortableValue,
    handling: SecretHandling,
    report: &mut CaptureReport,
) -> Result<PortableValue, PrivacyError> {
    match val {
        PortableValue::Struct { id, fields } => {
            let meta = schema.mir_struct_by_id(*id);
            let mut out = Vec::with_capacity(fields.len());
            for (fi, fv) in fields.iter().enumerate() {
                let (fname, cls) = meta
                    .and_then(|m| m.fields.get(fi))
                    .map(|(n, c)| (n.as_str(), c.clone()))
                    .unwrap_or(("field", FieldPrivacy::Public));
                let fpath = format!("{path}.{fname}");
                let next = match cls {
                    FieldPrivacy::Secret => match handling {
                        SecretHandling::Reject => {
                            return Err(PrivacyError::SecretRejected {
                                context: format!("secret snapshot field `{fpath}`"),
                            });
                        }
                        SecretHandling::Redact => {
                            report.note_redacted(&fpath, true);
                            PortableValue::Unit
                        }
                    },
                    FieldPrivacy::Private(_shape) => {
                        standin_portable_value(standins, &fpath, fv, report)
                    }
                    FieldPrivacy::Public => {
                        transform_portable_value(schema, standins, &fpath, fv, handling, report)?
                    }
                };
                out.push(next);
            }
            Ok(PortableValue::Struct { id: *id, fields: out })
        }
        PortableValue::Enum {
            id,
            variant,
            payload,
        } => Ok(PortableValue::Enum {
            id: *id,
            variant: *variant,
            payload: payload
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    transform_portable_value(
                        schema,
                        standins,
                        &format!("{path}::{variant}[{i}]"),
                        v,
                        handling,
                        report,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?,
        }),
        PortableValue::Table(tbl) => {
            let mut next_tbl = tbl.clone();
            let struct_meta = next_tbl.struct_id.and_then(|id| schema.mir_struct_by_id(id));
            let mut next_cols = Vec::with_capacity(next_tbl.columns.len());
            for (ci, col) in next_tbl.columns.iter().enumerate() {
                let cname = next_tbl.col_names.get(ci).map(String::as_str).unwrap_or("col");
                let cls = struct_meta
                    .and_then(|m| m.fields.iter().find(|(n, _)| n == cname))
                    .map(|(_, c)| c.clone())
                    .unwrap_or_else(|| {
                        schema.classify(struct_meta.map(|m| m.name.as_str()), cname, None, None)
                    });
                next_cols.push(transform_portable_col(
                    schema,
                    standins,
                    &format!("{path}.{cname}"),
                    col,
                    &cls,
                    handling,
                    report,
                )?);
            }
            next_tbl.columns = next_cols;
            Ok(PortableValue::Table(next_tbl))
        }
        PortableValue::Tuple(items) => Ok(PortableValue::Tuple(
            items
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    transform_portable_value(
                        schema,
                        standins,
                        &format!("{path}.{i}"),
                        v,
                        handling,
                        report,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?,
        )),
        PortableValue::Array(items) => Ok(PortableValue::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    transform_portable_value(
                        schema,
                        standins,
                        &format!("{path}[{i}]"),
                        v,
                        handling,
                        report,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?,
        )),
        other => Ok(other.clone()),
    }
}

fn standin_portable_value(
    standins: &StandInGenerator,
    path: &str,
    val: &PortableValue,
    report: &mut CaptureReport,
) -> PortableValue {
    match val {
        PortableValue::I32(n) => {
            report.note_standin(path);
            PortableValue::I32(standins.stand_in_i64(path, i64::from(*n)) as i32)
        }
        PortableValue::I64(n) => {
            report.note_standin(path);
            PortableValue::I64(standins.stand_in_i64(path, *n))
        }
        PortableValue::U32(n) => {
            report.note_standin(path);
            PortableValue::U32(standins.stand_in_u64(path, u64::from(*n)) as u32)
        }
        PortableValue::U64(n) => {
            report.note_standin(path);
            PortableValue::U64(standins.stand_in_u64(path, *n))
        }
        PortableValue::Array(items) => PortableValue::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    standin_portable_value(standins, &format!("{path}[{i}]"), v, report)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Sanitizes a single log line (JSON log, `key=value`, `Header: value`, URLs, credential
/// tokens, and explicit secret substrings).
pub fn sanitize_log_line(
    schema: &TypePrivacySchema,
    standins: &StandInGenerator,
    policy: Option<&RecordPolicy>,
    line: &str,
    secret_needles: &[&[u8]],
    handling: SecretHandling,
) -> Result<(String, CaptureReport), PrivacyError> {
    let mut report = CaptureReport::default();
    let trimmed = line.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        if let Ok(parsed) = mini_json::parse(trimmed) {
            let cleaned = apply_privacy_to_json(
                schema,
                standins,
                None,
                &parsed,
                policy,
                handling,
                &mut report,
            )?;
            let mut out = cleaned.to_compact();
            scrub_text_needles(&mut out, secret_needles, handling, &mut report)?;
            return Ok((out, report));
        }
    }
    let mut tokens = Vec::new();
    let mut iter = line.split(' ').peekable();
    while let Some(tok) = iter.next() {
        if let Some(hdr) = tok.strip_suffix(':') {
            let clean_k = hdr.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-' && c != '.');
            if !clean_k.is_empty() {
                match schema.classify(None, clean_k, None, policy) {
                    FieldPrivacy::Secret => {
                        if handling == SecretHandling::Reject {
                            return Err(PrivacyError::SecretRejected {
                                context: format!("secret log header `{clean_k}`"),
                            });
                        }
                        report.note_redacted(clean_k, true);
                        tokens.push(tok.to_owned());
                        if let Some(next_tok) = iter.next() {
                            if next_tok.eq_ignore_ascii_case("bearer")
                                || next_tok.eq_ignore_ascii_case("basic")
                            {
                                let _ = iter.next();
                            }
                            tokens.push(REDACTED_MARKER.to_owned());
                        }
                        continue;
                    }
                    FieldPrivacy::Private(shape) => {
                        if let Some(next_tok) = iter.next() {
                            let clean_v = next_tok.trim_matches(|c: char| c == '"' || c == '\'' || c == ',' || c == ';');
                            let repl = standins.stand_in_str(&shape, "capture", clean_v);
                            report.note_standin(clean_k);
                            tokens.push(tok.to_owned());
                            tokens.push(next_tok.replace(clean_v, &repl));
                            continue;
                        }
                    }
                    FieldPrivacy::Public => {}
                }
            }
        }
        if let Some((k, v)) = tok.split_once('=') {
            let clean_k = k.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-' && c != '.');
            let clean_v = v.trim_matches(|c: char| c == '"' || c == '\'' || c == ',' || c == ';');
            match schema.classify(None, clean_k, None, policy) {
                FieldPrivacy::Secret => {
                    if handling == SecretHandling::Reject {
                        return Err(PrivacyError::SecretRejected {
                            context: format!("secret log field `{clean_k}`"),
                        });
                    }
                    // Consume the remainder of a quoted value spanning spaces (`password="a b"`).
                    if let Some(q) = v.chars().next().filter(|&c| c == '"' || c == '\'') {
                        if !v[q.len_utf8()..].contains(q) {
                            for more in iter.by_ref() {
                                if more.contains(q) {
                                    break;
                                }
                            }
                        }
                    }
                    report.note_redacted(clean_k, true);
                    tokens.push(format!("{k}={REDACTED_MARKER}"));
                    continue;
                }
                FieldPrivacy::Private(shape) if !clean_v.is_empty() => {
                    let repl = standins.stand_in_str(&shape, "capture", clean_v);
                    report.note_standin(clean_k);
                    tokens.push(format!("{k}={}", v.replace(clean_v, &repl)));
                    continue;
                }
                FieldPrivacy::Public if looks_like_inline_secret(clean_v) => {
                    if handling == SecretHandling::Reject {
                        return Err(PrivacyError::SecretRejected {
                            context: format!("credential value in log field `{clean_k}`"),
                        });
                    }
                    report.note_redacted(clean_k, true);
                    tokens.push(format!("{k}={REDACTED_MARKER}"));
                    continue;
                }
                _ => {}
            }
        } else if looks_like_inline_secret(tok) {
            if handling == SecretHandling::Reject {
                return Err(PrivacyError::SecretRejected {
                    context: "credential token in log line".to_owned(),
                });
            }
            report.note_redacted("log", true);
            tokens.push(REDACTED_MARKER.to_owned());
            continue;
        } else if tok.contains('?') || tok.contains('#') {
            let cleaned = sanitize_url_target(
                schema, standins, tok, policy, handling, "log.url", &mut report,
            )?;
            tokens.push(cleaned);
            continue;
        }
        tokens.push(tok.to_owned());
    }
    let mut out = tokens.join(" ");
    scrub_text_needles(&mut out, secret_needles, handling, &mut report)?;
    Ok((out, report))
}

fn scrub_text_needles(
    text: &mut String,
    needles: &[&[u8]],
    handling: SecretHandling,
    report: &mut CaptureReport,
) -> Result<(), PrivacyError> {
    for &needle in needles {
        let Ok(s) = std::str::from_utf8(needle) else {
            continue;
        };
        if s.is_empty() {
            continue;
        }
        if text.contains(s) {
            if handling == SecretHandling::Reject {
                return Err(PrivacyError::SecretRejected {
                    context: "secret literal in log line".to_owned(),
                });
            }
            *text = text.replace(s, REDACTED_MARKER);
            report.note_redacted("log.literal", true);
        }
    }
    Ok(())
}

fn merge_report(dst: &mut CaptureReport, src: CaptureReport) {
    dst.standins_applied += src.standins_applied;
    dst.secrets_blocked += src.secrets_blocked;
    dst.fields_redacted += src.fields_redacted;
    dst.standin_paths.extend(src.standin_paths);
    dst.redacted_paths.extend(src.redacted_paths);
}

// ---------------------------------------------------------------------------
// Multi-encoding planted-value leak scanner
// ---------------------------------------------------------------------------

/// A planted private or secret value searched across recordings, crash files, and logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlantedValue {
    Text { label: String, value: String },
    Bytes { label: String, value: Vec<u8> },
    Secret { label: String, value: Vec<u8> },
    Int { label: String, value: i64 },
}

impl PlantedValue {
    pub fn text(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self::Text {
            label: label.into(),
            value: value.into(),
        }
    }

    pub fn secret(label: impl Into<String>, value: impl Into<Vec<u8>>) -> Self {
        Self::Secret {
            label: label.into(),
            value: value.into(),
        }
    }

    pub fn bytes(label: impl Into<String>, value: impl Into<Vec<u8>>) -> Self {
        Self::Bytes {
            label: label.into(),
            value: value.into(),
        }
    }

    pub fn int(label: impl Into<String>, value: i64) -> Self {
        Self::Int {
            label: label.into(),
            value,
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::Text { label, .. }
            | Self::Bytes { label, .. }
            | Self::Secret { label, .. }
            | Self::Int { label, .. } => label,
        }
    }
}

/// Encoding in which a planted value was detected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LeakEncoding {
    RawUtf8,
    CaseFoldedAscii,
    Utf16Le,
    Utf16Be,
    JsonEscaped,
    HexLower,
    HexUpper,
    HexDecoded,
    Base64,
    Base64Url,
    PercentEncoded,
    SeparatorStripped,
    IntLeBytes,
    IntBeBytes,
    Slmcmp01Decompressed,
    ContainerDecoded,
}

/// Concrete leak finding identifying where and in which encoding a planted value survived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeakFinding {
    pub value_index: usize,
    pub label: String,
    pub encoding: LeakEncoding,
    pub offset: usize,
    pub container_path: String,
}

/// Returns `Ok(())` when zero planted values appear in any supported encoding, or
/// `Err(findings)` listing every match.
pub fn assert_no_leaks(data: &[u8], planted: &[PlantedValue]) -> Result<(), Vec<LeakFinding>> {
    let findings = scan_bytes_for_leaks(data, planted);
    if findings.is_empty() {
        Ok(())
    } else {
        Err(findings)
    }
}

/// Scans arbitrary recording, crash-file, or log bytes for planted private/secret values
/// across every supported encoding (raw, case-folded, UTF-16LE/BE, JSON-escaped, hex,
/// Base64/Base64url across all alignments, percent-encoding, separator-stripped identifiers,
/// integer LE/BE bytes, embedded `SLMCMP01`, and Slime container formats).
pub fn scan_bytes_for_leaks(data: &[u8], planted: &[PlantedValue]) -> Vec<LeakFinding> {
    let mut findings = Vec::new();
    scan_bytes_inner(data, planted, "root", 0, None, &mut findings);
    findings
}

pub fn scan_request_archive(archive: &RequestArchive, planted: &[PlantedValue]) -> Vec<LeakFinding> {
    let mut findings = Vec::new();
    if let Ok(encoded) = archive.encode() {
        scan_bytes_inner(&encoded, planted, "slmrun02", 0, None, &mut findings);
    }
    findings
}

pub fn scan_slimerun(archive: &SlimerunArchive, planted: &[PlantedValue]) -> Vec<LeakFinding> {
    let mut findings = Vec::new();
    if let Ok(encoded) = crate::slimerun::encode_slimerun_bin(archive) {
        scan_bytes_inner(&encoded, planted, "slmrun01", 0, None, &mut findings);
    }
    findings
}

pub fn scan_tape(tape: &Tape<Value>, planted: &[PlantedValue]) -> Vec<LeakFinding> {
    let mut findings = Vec::new();
    if let Ok(json) = encode_tape_json(tape) {
        scan_bytes_inner(json.as_bytes(), planted, "tape_json", 0, None, &mut findings);
    }
    if let Ok(bin) = crate::codec::encode_tape_bin(tape) {
        scan_bytes_inner(&bin, planted, "tape_bin", 0, None, &mut findings);
    }
    findings
}

pub fn scan_crash_snapshot(snapshot: &ProgramSnapshot, planted: &[PlantedValue]) -> Vec<LeakFinding> {
    let mut findings = Vec::new();
    let json = encode_snapshot_json(snapshot);
    scan_bytes_inner(json.as_bytes(), planted, "snapshot_json", 0, None, &mut findings);
    for (i, dp) in snapshot.heap.dirty_pages.iter().enumerate() {
        scan_bytes_inner(
            &dp.bytes,
            planted,
            &format!("snapshot.dirty_page[{i}]"),
            0,
            None,
            &mut findings,
        );
    }
    // Also scan contiguous page runs so secrets spanning 4 KiB boundaries are caught.
    let mut order: Vec<usize> = (0..snapshot.heap.dirty_pages.len()).collect();
    order.sort_by_key(|&i| snapshot.heap.dirty_pages[i].page_index);
    let mut s = 0usize;
    while s < order.len() {
        let mut e = s + 1;
        while e < order.len()
            && snapshot.heap.dirty_pages[order[e]].page_index
                == snapshot.heap.dirty_pages[order[e - 1]].page_index.saturating_add(1)
        {
            e += 1;
        }
        if e - s > 1 {
            let mut flat = Vec::with_capacity((e - s) * SNAPSHOT_PAGE_SIZE);
            for &idx in &order[s..e] {
                flat.extend_from_slice(&snapshot.heap.dirty_pages[idx].bytes);
            }
            scan_bytes_inner(&flat, planted, "snapshot.contiguous_heap", 0, None, &mut findings);
        }
        s = e;
    }
    findings
}

pub fn scan_log(log_text: &str, planted: &[PlantedValue]) -> Vec<LeakFinding> {
    let mut findings = Vec::new();
    scan_bytes_inner(log_text.as_bytes(), planted, "log", 0, None, &mut findings);
    findings
}

fn scan_bytes_inner(
    data: &[u8],
    planted: &[PlantedValue],
    container_path: &str,
    depth: u8,
    forced_enc: Option<LeakEncoding>,
    findings: &mut Vec<LeakFinding>,
) {
    if data.is_empty() || planted.is_empty() {
        return;
    }
    let data_lower = data.iter().map(u8::to_ascii_lowercase).collect::<Vec<_>>();
    let text_opt = std::str::from_utf8(data).ok();

    for (idx, item) in planted.iter().enumerate() {
        let push = |findings: &mut Vec<LeakFinding>, enc: LeakEncoding, offset: usize| {
            findings.push(LeakFinding {
                value_index: idx,
                label: item.label().to_owned(),
                encoding: forced_enc.unwrap_or(enc),
                offset,
                container_path: container_path.to_owned(),
            });
        };
        match item {
            PlantedValue::Text { value, .. } => {
                if value.is_empty() {
                    continue;
                }
                let raw = value.as_bytes();
                if let Some(off) = find_subseq(data, raw) {
                    push(findings, LeakEncoding::RawUtf8, off);
                }
                if raw.len() >= 6 && raw.is_ascii() {
                    let needle_lower = raw.to_ascii_lowercase();
                    if needle_lower != raw {
                        if let Some(off) = find_subseq(&data_lower, &needle_lower) {
                            push(findings, LeakEncoding::CaseFoldedAscii, off);
                        }
                    } else if let Some(off) = find_subseq(&data_lower, &needle_lower) {
                        if &data[off..off + raw.len()] != raw {
                            push(findings, LeakEncoding::CaseFoldedAscii, off);
                        }
                    }
                }
                let u16le = encode_utf16(value, false);
                if let Some(off) = find_subseq(data, &u16le) {
                    push(findings, LeakEncoding::Utf16Le, off);
                }
                let u16be = encode_utf16(value, true);
                if let Some(off) = find_subseq(data, &u16be) {
                    push(findings, LeakEncoding::Utf16Be, off);
                }
                if let Some(off) = find_hex_match(&data_lower, raw) {
                    let enc = if data[off..off + raw.len() * 2]
                        .iter()
                        .any(|b| b.is_ascii_uppercase())
                    {
                        LeakEncoding::HexUpper
                    } else {
                        LeakEncoding::HexLower
                    };
                    push(findings, enc, off);
                }
                let json_esc = json_escape_all_u(value);
                if json_esc.as_bytes() != raw {
                    if let Some(off) = find_subseq(&data_lower, json_esc.to_ascii_lowercase().as_bytes()) {
                        push(findings, LeakEncoding::JsonEscaped, off);
                    }
                }
                let std_esc = json_escape_standard(value);
                if std_esc.as_bytes() != raw {
                    if let Some(off) = find_subseq(data, std_esc.as_bytes()) {
                        push(findings, LeakEncoding::JsonEscaped, off);
                    }
                }
                // Match separator-stripped structured values (card numbers, SSNs, phones, UUIDs).
                if has_ident_separator(value) {
                    let stripped_needle = strip_ident_separators(raw);
                    if stripped_needle.len() >= 8 {
                        let stripped_hay = strip_ident_separators(&data_lower);
                        if let Some(off) = find_subseq(&stripped_hay, &stripped_needle.to_ascii_lowercase()) {
                            push(findings, LeakEncoding::SeparatorStripped, off);
                        }
                    }
                }
            }
            PlantedValue::Bytes { value, .. } | PlantedValue::Secret { value, .. } => {
                if value.is_empty() {
                    continue;
                }
                if let Some(off) = find_subseq(data, value) {
                    push(findings, LeakEncoding::RawUtf8, off);
                }
                if value.len() >= 6 && value.is_ascii() {
                    let needle_lower = value.to_ascii_lowercase();
                    if let Some(off) = find_subseq(&data_lower, &needle_lower) {
                        if &data[off..off + value.len()] != value.as_slice() {
                            push(findings, LeakEncoding::CaseFoldedAscii, off);
                        }
                    }
                }
                if let Ok(s) = std::str::from_utf8(value) {
                    let u16le = encode_utf16(s, false);
                    if let Some(off) = find_subseq(data, &u16le) {
                        push(findings, LeakEncoding::Utf16Le, off);
                    }
                    let u16be = encode_utf16(s, true);
                    if let Some(off) = find_subseq(data, &u16be) {
                        push(findings, LeakEncoding::Utf16Be, off);
                    }
                    let json_esc = json_escape_all_u(s);
                    if let Some(off) = find_subseq(&data_lower, json_esc.to_ascii_lowercase().as_bytes()) {
                        push(findings, LeakEncoding::JsonEscaped, off);
                    }
                }
                if let Some(off) = find_hex_match(&data_lower, value) {
                    let enc = if data[off..off + value.len() * 2]
                        .iter()
                        .any(|b| b.is_ascii_uppercase())
                    {
                        LeakEncoding::HexUpper
                    } else {
                        LeakEncoding::HexLower
                    };
                    push(findings, enc, off);
                }
            }
            PlantedValue::Int { value, .. } => {
                let dec = value.to_string();
                if dec.len() >= 4 {
                    if let Some(off) = find_subseq(data, dec.as_bytes()) {
                        push(findings, LeakEncoding::RawUtf8, off);
                    }
                }
                if let Some(off) = find_subseq(data, &value.to_le_bytes()) {
                    push(findings, LeakEncoding::IntLeBytes, off);
                }
                if let Some(off) = find_subseq(data, &value.to_be_bytes()) {
                    push(findings, LeakEncoding::IntBeBytes, off);
                }
            }
        }
    }

    if depth >= MAX_SCAN_DEPTH {
        return;
    }

    // Decode JSON \uXXXX escapes (including surrogate pairs) and rescan.
    if let Some(text) = text_opt {
        if text.contains("\\u") || text.contains("\\\"") || text.contains("\\/") {
            if let Some(unescaped) = unescape_json_sequences(text) {
                if unescaped.as_bytes() != data && unescaped.len() <= MAX_DECODED_BYTES {
                    scan_bytes_inner(
                        unescaped.as_bytes(),
                        planted,
                        &format!("{container_path}:json_unesc"),
                        depth + 1,
                        Some(LeakEncoding::JsonEscaped),
                        findings,
                    );
                }
            }
        }
        // Decode percent-encoded substrings (`%XX`, `+` -> space) as raw bytes and rescan.
        if text.contains('%') {
            let decoded = percent_decode_bytes(text);
            if decoded.as_slice() != data && decoded.len() <= MAX_DECODED_BYTES {
                scan_bytes_inner(
                    &decoded,
                    planted,
                    &format!("{container_path}:percent"),
                    depth + 1,
                    Some(LeakEncoding::PercentEncoded),
                    findings,
                );
            }
        }
    }

    // Decode contiguous hex runs (>= 8 hex chars) and rescan.
    for (start, run) in extract_runs(data, |b| b.is_ascii_hexdigit(), 8) {
        if let Ok(s) = std::str::from_utf8(run) {
            for shift in [0usize, 1] {
                let slice = &s[shift..];
                let even_len = slice.len() & !1;
                if (8..=MAX_DECODED_BYTES * 2).contains(&even_len) {
                    if let Ok(decoded) = hex_decode(&slice[..even_len]) {
                        scan_bytes_inner(
                            &decoded,
                            planted,
                            &format!("{container_path}:hex@{start}"),
                            depth + 1,
                            Some(LeakEncoding::HexDecoded),
                            findings,
                        );
                    }
                }
            }
        }
    }

    // Decode contiguous Base64 & Base64url runs across all alignment phases and `=` prefixes.
    for (start, run) in extract_runs(
        data,
        |b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_' | b'='),
        8,
    ) {
        if let Ok(s) = std::str::from_utf8(run) {
            let mut candidates: Vec<(usize, &str)> = vec![(0, s)];
            for (eq_idx, b) in s.bytes().enumerate() {
                if b == b'=' && eq_idx + 1 < s.len() && s[eq_idx + 1..].len() >= 8 {
                    candidates.push((eq_idx + 1, &s[eq_idx + 1..]));
                }
            }
            'cand: for (base_off, cand) in candidates {
                let is_url = cand.contains('-') || cand.contains('_');
                for shift in 0..4usize {
                    if shift >= cand.len() {
                        break;
                    }
                    let sub = &cand[shift..];
                    if sub.len() < 8 {
                        break;
                    }
                    let decoded = if is_url {
                        base64url_decode(sub).ok().map(|b| (LeakEncoding::Base64Url, b))
                    } else {
                        base64_decode(sub)
                            .ok()
                            .map(|b| (LeakEncoding::Base64, b))
                            .or_else(|| base64url_decode(sub).ok().map(|b| (LeakEncoding::Base64Url, b)))
                    };
                    if let Some((enc, bytes)) = decoded {
                        if bytes.len() <= MAX_DECODED_BYTES && bytes.len() >= 4 {
                            let before = findings.len();
                            scan_bytes_inner(
                                &bytes,
                                planted,
                                &format!("{container_path}:b64@{}+{}", start + base_off, shift),
                                depth + 1,
                                Some(enc),
                                findings,
                            );
                            if findings.len() > before {
                                break 'cand;
                            }
                        }
                    }
                }
            }
        }
    }

    // Decompress and rescan any embedded `SLMCMP01` blocks.
    let mut pos = 0usize;
    while let Some(rel) = find_subseq(&data[pos..], SLMCMP01_MAGIC) {
        let abs = pos + rel;
        if let Ok(decompressed) = decompress_bytes(&data[abs..]) {
            scan_bytes_inner(
                &decompressed,
                planted,
                &format!("{container_path}:slmcmp01@{abs}"),
                depth + 1,
                Some(LeakEncoding::Slmcmp01Decompressed),
                findings,
            );
        } else if data.len() - abs >= 28 {
            let plen = u32::from_le_bytes([
                data[abs + 24],
                data[abs + 25],
                data[abs + 26],
                data[abs + 27],
            ]) as usize;
            if let Some(end) = abs.checked_add(28).and_then(|x| x.checked_add(plen)) {
                if end <= data.len() {
                    if let Ok(decompressed) = decompress_bytes(&data[abs..end]) {
                        scan_bytes_inner(
                            &decompressed,
                            planted,
                            &format!("{container_path}:slmcmp01@{abs}"),
                            depth + 1,
                            Some(LeakEncoding::Slmcmp01Decompressed),
                            findings,
                        );
                    }
                }
            }
        }
        pos = abs + SLMCMP01_MAGIC.len();
    }

    // Recursively decode known Slime recording & crash containers.
    if depth == 0 && data.starts_with(SLMRUN02_MAGIC) {
        if let Ok(arch) = RequestArchive::decode(data) {
            for ev in &arch.events {
                let s = ev.payload.to_compact();
                scan_bytes_inner(
                    s.as_bytes(),
                    planted,
                    &format!("{container_path}:slmrun02.ev[{}]", ev.seq),
                    depth + 1,
                    Some(LeakEncoding::ContainerDecoded),
                    findings,
                );
            }
        }
    } else if depth == 0 && data.starts_with(b"SLMRNG01") {
        if let Ok(ring) = recover_ring(data) {
            for ev in &ring.events {
                let s = ev.payload.to_compact();
                scan_bytes_inner(
                    s.as_bytes(),
                    planted,
                    &format!("{container_path}:slmrng01.ev[{}]", ev.seq),
                    depth + 1,
                    Some(LeakEncoding::ContainerDecoded),
                    findings,
                );
            }
        }
    } else if depth == 0 && data.starts_with(SLMRUN_MAGIC) {
        if let Ok(arch) = decode_slimerun_bin(data) {
            for (i, r) in arch.fs_refs.iter().enumerate() {
                if let Some(b) = &r.inline_bytes {
                    scan_bytes_inner(
                        b,
                        planted,
                        &format!("{container_path}:slmrun01.fs[{i}]"),
                        depth + 1,
                        Some(LeakEncoding::ContainerDecoded),
                        findings,
                    );
                }
            }
            for (i, snap) in arch.snapshots.iter().enumerate() {
                scan_bytes_inner(
                    &snap.bytes,
                    planted,
                    &format!("{container_path}:slmrun01.snap[{i}]"),
                    depth + 1,
                    Some(LeakEncoding::ContainerDecoded),
                    findings,
                );
            }
            for (i, p) in arch.payloads.iter().enumerate() {
                scan_bytes_inner(
                    p,
                    planted,
                    &format!("{container_path}:slmrun01.payload[{i}]"),
                    depth + 1,
                    Some(LeakEncoding::ContainerDecoded),
                    findings,
                );
            }
            if let Some(tb) = &arch.embedded_tape {
                scan_bytes_inner(
                    tb,
                    planted,
                    &format!("{container_path}:slmrun01.tape"),
                    depth + 1,
                    Some(LeakEncoding::ContainerDecoded),
                    findings,
                );
            }
        }
    } else if depth == 0 && data.starts_with(TAPE_MAGIC) {
        if let Ok(tape) = decode_tape_bin(data) {
            if let Ok(s) = encode_tape_json(&tape) {
                scan_bytes_inner(
                    s.as_bytes(),
                    planted,
                    &format!("{container_path}:tape"),
                    depth + 1,
                    Some(LeakEncoding::ContainerDecoded),
                    findings,
                );
            }
        }
    } else if depth == 0 && data.starts_with(SNAPSHOT_MAGIC) {
        if let Ok(snap) = decode_snapshot_bin(data) {
            let s = encode_snapshot_json(&snap);
            scan_bytes_inner(
                s.as_bytes(),
                planted,
                &format!("{container_path}:snapshot"),
                depth + 1,
                Some(LeakEncoding::ContainerDecoded),
                findings,
            );
        }
    }
}

fn find_subseq(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_hex_match(haystack_lower: &[u8], needle: &[u8]) -> Option<usize> {
    let hex_lower = hex_encode(needle);
    find_subseq(haystack_lower, hex_lower.as_bytes())
}

fn encode_utf16(s: &str, big_endian: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for unit in s.encode_utf16() {
        let bytes = if big_endian {
            unit.to_be_bytes()
        } else {
            unit.to_le_bytes()
        };
        out.extend_from_slice(&bytes);
    }
    out
}

fn json_escape_all_u(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 6);
    for unit in s.encode_utf16() {
        out.push_str(&format!("\\u{unit:04x}"));
    }
    out
}

fn json_escape_standard(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn unescape_json_sequences(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut changed = false;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'"' => { out.push('"'); i += 2; changed = true; continue; }
                b'\\' => { out.push('\\'); i += 2; changed = true; continue; }
                b'/' => { out.push('/'); i += 2; changed = true; continue; }
                b'n' => { out.push('\n'); i += 2; changed = true; continue; }
                b'r' => { out.push('\r'); i += 2; changed = true; continue; }
                b't' => { out.push('\t'); i += 2; changed = true; continue; }
                b'u' if i + 6 <= bytes.len() => {
                    if let Ok(code) = u16::from_str_radix(&input[i + 2..i + 6], 16) {
                        if (0xd800..=0xdbff).contains(&code)
                            && i + 12 <= bytes.len()
                            && &bytes[i + 6..i + 8] == b"\\u"
                        {
                            if let Ok(low) = u16::from_str_radix(&input[i + 8..i + 12], 16) {
                                if let Some(ch) = char::decode_utf16([code, low]).next().and_then(Result::ok) {
                                    out.push(ch);
                                    i += 12;
                                    changed = true;
                                    continue;
                                }
                            }
                        }
                        if let Some(ch) = char::from_u32(u32::from(code)) {
                            out.push(ch);
                            i += 6;
                            changed = true;
                            continue;
                        }
                    }
                }
                _ => {}
            }
        }
        let ch = input[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    changed.then_some(out)
}

fn has_ident_separator(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_digit())
        && s.bytes().any(|b| matches!(b, b'-' | b' ' | b'(' | b')' | b'.'))
}

fn strip_ident_separators(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .copied()
        .filter(|&b| !matches!(b, b'-' | b' ' | b'(' | b')' | b'.'))
        .collect()
}

fn extract_runs(data: &[u8], pred: fn(&u8) -> bool, min_len: usize) -> Vec<(usize, &[u8])> {
    let mut runs = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        if pred(&data[i]) {
            let start = i;
            while i < data.len() && pred(&data[i]) {
                i += 1;
            }
            if i - start >= min_len {
                runs.push((start, &data[start..i]));
            }
        } else {
            i += 1;
        }
    }
    runs
}

fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    out
}

fn percent_decode(s: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(s)).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn looks_like_form(s: &str) -> bool {
    !s.is_empty()
        && !s.contains('\n')
        && !s.contains('\r')
        && s.contains('=')
        && s.split('&').all(|pair| {
            pair.split_once('=')
                .is_some_and(|(k, _)| !k.is_empty() && !k.contains(' '))
        })
}

fn looks_like_inline_secret(val: &str) -> bool {
    let lower = val.trim().to_ascii_lowercase();
    lower.starts_with("bearer ")
        || lower.starts_with("basic ")
        || lower.starts_with("sk_live_")
        || lower.starts_with("sk_test_")
        || lower.starts_with("ghp_")
        || lower.starts_with("xoxb-")
        || (lower.starts_with("akia")
            && lower.len() >= 16
            && lower.bytes().all(|b| b.is_ascii_alphanumeric()))
        || lower.contains("password=")
        || lower.contains("api_key=")
}
