//! Request recording & redaction policy (`record.toml`) for v0.0.7 `.slimerun` captures.
//!
//! Security defaults:
//! - `mode = Off` (zero recording overhead, zero persisted events when disabled).
//! - Mandatory denylist excludes credentials, cookies, auth headers, and payment data
//!   BEFORE persistence or export, even if a caller attempts to allowlist them.
//! - `capture_unrelated = false` drops unrelated requests before persistence.
//! - `allow_share = false` requires an explicit local decision before export.

use std::collections::BTreeSet;

use crate::mini_json::Json;

pub const REDACTED_MARKER: &str = "<REDACTED>";

/// Built-in mandatory sensitive field/header names that are ALWAYS stripped before persistence.
const MANDATORY_DENY: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "password",
    "passwd",
    "passphrase",
    "secret",
    "client_secret",
    "api_key",
    "apikey",
    "x-api-key",
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "bearer",
    "credential",
    "credentials",
    "payment",
    "payment_method",
    "card_number",
    "card",
    "pan",
    "cvv",
    "cvc",
    "expiry",
    "iban",
    "routing_number",
    "account_number",
    "ssn",
    "private_key",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordMode {
    Off,
    Failed,
    All,
}

impl RecordMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "failed" => Ok(Self::Failed),
            "all" => Ok(Self::All),
            other => Err(format!("invalid record mode `{other}` (expected off|failed|all)")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Failed => "failed",
            Self::All => "all",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordPolicy {
    pub mode: RecordMode,
    pub max_ring_events: usize,
    pub max_bytes: usize,
    pub max_retained: usize,
    pub allow_fields: BTreeSet<String>,
    pub deny_fields: BTreeSet<String>,
    pub capture_unrelated: bool,
    pub allow_share: bool,
    pub target_requests: BTreeSet<String>,
}

impl Default for RecordPolicy {
    fn default() -> Self {
        Self {
            mode: RecordMode::Off,
            max_ring_events: 4096,
            max_bytes: 1024 * 1024,
            max_retained: 16,
            allow_fields: BTreeSet::new(),
            deny_fields: MANDATORY_DENY.iter().map(|s| (*s).to_owned()).collect(),
            capture_unrelated: false,
            allow_share: false,
            target_requests: BTreeSet::new(),
        }
    }
}

impl RecordPolicy {
    /// Parse a strict `record.toml` document (rejects unknown keys and invalid values).
    pub fn parse_toml(src: &str) -> Result<Self, String> {
        let mut policy = Self::default();
        for (idx, raw_line) in src.lines().enumerate() {
            let line_no = idx + 1;
            let line = strip_toml_comment(raw_line).trim();
            if line.is_empty() || line == "[record]" || line == "[redaction]" || line == "[limits]" {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                return Err(format!("record.toml:{line_no}: unknown section `{line}`"));
            }
            let Some((lhs, rhs)) = line.split_once('=') else {
                return Err(format!("record.toml:{line_no}: expected `key = value`"));
            };
            let key = lhs.trim();
            let val = rhs.trim();
            match key {
                "mode" => policy.mode = RecordMode::parse(&parse_toml_str(val, line_no)?)?,
                "max_ring_events" => policy.max_ring_events = parse_toml_usize(val, line_no)?,
                "max_bytes" => policy.max_bytes = parse_toml_usize(val, line_no)?,
                "max_retained" => policy.max_retained = parse_toml_usize(val, line_no)?,
                "capture_unrelated" => policy.capture_unrelated = parse_toml_bool(val, line_no)?,
                "allow_share" => policy.allow_share = parse_toml_bool(val, line_no)?,
                "allow_fields" => {
                    policy.allow_fields = parse_toml_str_list(val, line_no)?
                        .into_iter()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                }
                "deny_fields" => {
                    for item in parse_toml_str_list(val, line_no)? {
                        policy.deny_fields.insert(item.to_ascii_lowercase());
                    }
                }
                "target_requests" => {
                    policy.target_requests = parse_toml_str_list(val, line_no)?.into_iter().collect();
                }
                other => {
                    return Err(format!("record.toml:{line_no}: unknown key `{other}`"));
                }
            }
        }
        // Always enforce mandatory sensitive denylist regardless of user allow_fields.
        for &m in MANDATORY_DENY {
            policy.deny_fields.insert(m.to_owned());
        }
        Ok(policy)
    }

    /// Returns `true` if `field` matches mandatory sensitive denylist or user `deny_fields`.
    pub fn is_denied(&self, field: &str) -> bool {
        let lower = field.trim().to_ascii_lowercase();
        let leaf = lower.rsplit('.').next().unwrap_or(&lower);
        self.deny_fields.contains(&lower)
            || self.deny_fields.contains(leaf)
            || MANDATORY_DENY
                .iter()
                .any(|m| matches_sensitive_token(&lower, m) || matches_sensitive_token(leaf, m))
    }

    /// Returns `true` if `field` must be redacted prior to persistence/export.
    pub fn should_redact(&self, field: &str) -> bool {
        if self.is_denied(field) {
            return true;
        }
        let lower = field.trim().to_ascii_lowercase();
        let leaf = lower.rsplit('.').next().unwrap_or(&lower);
        !self.allow_fields.is_empty()
            && !self.allow_fields.contains(&lower)
            && !self.allow_fields.contains(leaf)
    }

    /// Returns `false` if this request is unrelated and excluded by policy.
    pub fn should_capture_request(&self, request_id: &str) -> bool {
        if self.mode == RecordMode::Off {
            return false;
        }
        if self.capture_unrelated || self.target_requests.is_empty() {
            return true;
        }
        self.target_requests.contains(request_id)
    }

    /// Redacts header pairs in-place before persistence, recording every redacted key.
    pub fn redact_headers(
        &self,
        headers: &[(String, String)],
        redacted_out: &mut BTreeSet<String>,
    ) -> Vec<(String, String)> {
        headers
            .iter()
            .map(|(k, v)| {
                if self.should_redact(k) || looks_like_credential(v) {
                    redacted_out.insert(k.to_ascii_lowercase());
                    (k.clone(), REDACTED_MARKER.to_owned())
                } else {
                    (k.clone(), v.clone())
                }
            })
            .collect()
    }

    /// Recursively redacts a JSON body BEFORE persistence or export.
    pub fn redact_json(&self, val: &Json, prefix: &str, redacted_out: &mut BTreeSet<String>) -> Json {
        self.redact_json_inner(val, prefix, redacted_out, true)
    }

    /// Redacts mandatory/configured denied fields and credential values without dropping
    /// recorder envelope fields that are absent from `allow_fields`.
    pub fn redact_json_denylist_only(
        &self,
        val: &Json,
        prefix: &str,
        redacted_out: &mut BTreeSet<String>,
    ) -> Json {
        self.redact_json_inner(val, prefix, redacted_out, false)
    }

    fn redact_json_inner(
        &self,
        val: &Json,
        prefix: &str,
        redacted_out: &mut BTreeSet<String>,
        enforce_allowlist: bool,
    ) -> Json {
        match val {
            Json::Obj(map) => {
                let mut out = std::collections::BTreeMap::new();
                for (k, v) in map {
                    let path = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    let blocked = if enforce_allowlist {
                        self.should_redact(k) || self.should_redact(&path)
                    } else {
                        self.is_denied(k) || self.is_denied(&path)
                    };
                    if blocked {
                        redacted_out.insert(k.to_ascii_lowercase());
                        out.insert(k.clone(), Json::s(REDACTED_MARKER));
                    } else {
                        out.insert(
                            k.clone(),
                            self.redact_json_inner(v, &path, redacted_out, enforce_allowlist),
                        );
                    }
                }
                Json::Obj(out)
            }
            Json::Arr(items) => Json::Arr(
                items
                    .iter()
                    .map(|it| self.redact_json_inner(it, prefix, redacted_out, enforce_allowlist))
                    .collect(),
            ),
            Json::Str(s) if looks_like_credential(s) => {
                redacted_out.insert(if prefix.is_empty() {
                    "body".to_owned()
                } else {
                    prefix.to_ascii_lowercase()
                });
                Json::s(REDACTED_MARKER)
            }
            other => other.clone(),
        }
    }

    /// Sanitizes raw HTTP-like request bytes (headers + optional JSON body) BEFORE persistence.
    pub fn sanitize_request_bytes(
        &self,
        raw: &[u8],
        redacted_out: &mut BTreeSet<String>,
    ) -> Vec<u8> {
        let Ok(text) = std::str::from_utf8(raw) else {
            // Opaque binary bodies are redacted unless explicitly allowlisted.
            if self.allow_fields.contains("raw_body") {
                return raw.to_vec();
            }
            redacted_out.insert("raw_body".to_owned());
            return REDACTED_MARKER.as_bytes().to_vec();
        };
        let sep = if text.contains("\r\n\r\n") { "\r\n\r\n" } else { "\n\n" };
        let line_sep = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let (head, body) = match text.split_once(sep) {
            Some((h, b)) => (h, Some(b)),
            None => (text, None),
        };
        let mut lines = head.split(line_sep);
        let mut out = String::new();
        if let Some(first) = lines.next() {
            out.push_str(first);
        }
        for line in lines {
            out.push_str(line_sep);
            if let Some((name, val)) = line.split_once(':') {
                let k = name.trim();
                let v = val.trim();
                if self.should_redact(k) || looks_like_credential(v) {
                    redacted_out.insert(k.to_ascii_lowercase());
                    out.push_str(k);
                    out.push_str(": ");
                    out.push_str(REDACTED_MARKER);
                    continue;
                }
            }
            out.push_str(line);
        }
        if let Some(b) = body {
            out.push_str(sep);
            let trimmed = b.trim();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                if let Ok(parsed) = crate::mini_json::parse(trimmed) {
                    let red = self.redact_json(&parsed, "", redacted_out);
                    out.push_str(&red.to_compact());
                } else {
                    redacted_out.insert("body".to_owned());
                    out.push_str(REDACTED_MARKER);
                }
            } else if looks_like_credential(trimmed) {
                redacted_out.insert("body".to_owned());
                out.push_str(REDACTED_MARKER);
            } else {
                out.push_str(b);
            }
        }
        out.into_bytes()
    }

    pub fn summary_json(&self) -> Json {
        Json::obj([
            ("mode", Json::s(self.mode.as_str())),
            ("max_ring_events", Json::Uint(self.max_ring_events as u64)),
            ("max_bytes", Json::Uint(self.max_bytes as u64)),
            ("max_retained", Json::Uint(self.max_retained as u64)),
            ("capture_unrelated", Json::Bool(self.capture_unrelated)),
            ("allow_share", Json::Bool(self.allow_share)),
            (
                "allow_fields",
                Json::Arr(self.allow_fields.iter().map(Json::s).collect()),
            ),
            (
                "deny_fields_count",
                Json::Uint(self.deny_fields.len() as u64),
            ),
        ])
    }
}

fn matches_sensitive_token(field: &str, needle: &str) -> bool {
    if field == needle {
        return true;
    }
    if needle.contains('_') || needle.contains('-') {
        // Multi-word entries (e.g. `set-cookie`, `card_number`, `x-api-key`) match only on
        // non-alphanumeric boundaries so benign substrings never false-positive.
        let mut start = 0usize;
        while let Some(rel) = field[start..].find(needle) {
            let pos = start + rel;
            let before_ok = pos == 0
                || !field[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            let end = pos + needle.len();
            let after_ok = end == field.len()
                || !field[end..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            if before_ok && after_ok {
                return true;
            }
            start = pos + 1;
        }
        return false;
    }
    field
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == needle)
}

fn looks_like_credential(val: &str) -> bool {
    let lower = val.trim().to_ascii_lowercase();
    lower.starts_with("bearer ")
        || lower.starts_with("basic ")
        || lower.starts_with("sk_live_")
        || lower.starts_with("sk_test_")
        || lower.contains("password=")
}

pub(crate) fn strip_toml_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == '#' {
            return &line[..i];
        }
    }
    line
}

pub(crate) fn parse_toml_str(raw: &str, line_no: usize) -> Result<String, String> {
    let s = raw.trim();
    if let Some(inner) = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    other => {
                        return Err(format!("line {line_no}: unsupported escape {other:?}"));
                    }
                }
            } else if c == '"' || (c.is_control() && c != '\t') {
                return Err(format!("line {line_no}: invalid character in quoted string"));
            } else {
                out.push(c);
            }
        }
        return Ok(out);
    }
    Err(format!("line {line_no}: expected quoted string, got `{raw}`"))
}

pub(crate) fn parse_toml_bool(raw: &str, line_no: usize) -> Result<bool, String> {
    match raw.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!("line {line_no}: expected bool, got `{other}`")),
    }
}

pub(crate) fn parse_toml_usize(raw: &str, line_no: usize) -> Result<usize, String> {
    raw.trim()
        .replace('_', "")
        .parse::<usize>()
        .map_err(|_| format!("line {line_no}: expected integer, got `{raw}`"))
}

pub(crate) fn parse_toml_str_list(raw: &str, line_no: usize) -> Result<Vec<String>, String> {
    let inner = raw
        .trim()
        .strip_prefix('[')
        .and_then(|x| x.strip_suffix(']'))
        .ok_or_else(|| format!("line {line_no}: expected string array, got `{raw}`"))?;
    let mut out = Vec::new();
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return Ok(out);
    }
    let items = split_top_level_commas(trimmed);
    for (index, part) in items.iter().enumerate() {
        if part.trim().is_empty() && index + 1 == items.len() {
            break;
        }
        out.push(parse_toml_str(part, line_no)?);
    }
    Ok(out)
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (i, ch) in s.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == ',' {
            parts.push(&s[start..i]);
            start = i + 1;
        }
    }
    parts.push(&s[start..]);
    parts
}
