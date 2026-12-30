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
pub const TRUNCATED_SUFFIX: &str = "...<TRUNCATED>";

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureTier {
    /// Lightweight counters only (zero retained event payloads, non-replayable).
    Counters,
    /// Bounded ring buffer retaining newest events with explicit `uncovered_head`.
    FlightHistory,
    /// Lossless contiguous prefix capture; stops on saturation with explicit `uncovered_tail`.
    Complete,
}

impl CaptureTier {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "counters" => Ok(Self::Counters),
            "flight_history" | "flight-history" | "ring" => Ok(Self::FlightHistory),
            "complete" => Ok(Self::Complete),
            other => Err(format!(
                "invalid capture tier `{other}` (expected counters|flight_history|complete)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Counters => "counters",
            Self::FlightHistory => "flight_history",
            Self::Complete => "complete",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackpressurePolicy {
    /// Keep contiguous prefix and stop admitting once saturated (reports `uncovered_tail`).
    StopKeepPrefix,
    /// Evict oldest events so the ring retains the newest window (reports `uncovered_head`).
    DropOldest,
    /// Retain every `keep_every`-th event (marks recording incomplete/sampled).
    Sample { keep_every: u32 },
}

impl BackpressurePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StopKeepPrefix => "stop_keep_prefix",
            Self::DropOldest => "drop_oldest",
            Self::Sample { .. } => "sample",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionPolicy {
    pub tier: CaptureTier,
    pub backpressure: BackpressurePolicy,
    pub max_ring_events: usize,
    pub max_bytes: usize,
    pub max_retained: usize,
    pub max_age_ms: Option<u64>,
    pub max_field_bytes: Option<usize>,
    pub max_payload_bytes: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordPolicy {
    pub mode: RecordMode,
    pub tier: CaptureTier,
    pub backpressure: BackpressurePolicy,
    pub max_ring_events: usize,
    pub max_bytes: usize,
    pub max_retained: usize,
    pub max_age_ms: Option<u64>,
    pub max_field_bytes: Option<usize>,
    pub max_payload_bytes: Option<usize>,
    pub allow_fields: BTreeSet<String>,
    pub deny_fields: BTreeSet<String>,
    pub required_fields: BTreeSet<String>,
    pub capture_unrelated: bool,
    pub allow_share: bool,
    pub target_requests: BTreeSet<String>,
    pub compress_content: bool,
    pub compact_ids: bool,
    pub delta_timestamps: bool,
}

impl Default for RecordPolicy {
    fn default() -> Self {
        Self {
            mode: RecordMode::Off,
            tier: CaptureTier::Complete,
            backpressure: BackpressurePolicy::StopKeepPrefix,
            max_ring_events: 4096,
            max_bytes: 1024 * 1024,
            max_retained: 16,
            max_age_ms: None,
            max_field_bytes: None,
            max_payload_bytes: None,
            allow_fields: BTreeSet::new(),
            deny_fields: MANDATORY_DENY.iter().map(|s| (*s).to_owned()).collect(),
            required_fields: BTreeSet::new(),
            capture_unrelated: false,
            allow_share: false,
            target_requests: BTreeSet::new(),
            compress_content: false,
            compact_ids: false,
            delta_timestamps: false,
        }
    }
}

impl RecordPolicy {
    pub fn retention(&self) -> RetentionPolicy {
        RetentionPolicy {
            tier: self.tier,
            backpressure: self.backpressure,
            max_ring_events: self.max_ring_events,
            max_bytes: self.max_bytes,
            max_retained: self.max_retained,
            max_age_ms: self.max_age_ms,
            max_field_bytes: self.max_field_bytes,
            max_payload_bytes: self.max_payload_bytes,
        }
    }

    /// Parse a strict `record.toml` document (rejects unknown/duplicate keys and invalid values).
    pub fn parse_toml(src: &str) -> Result<Self, String> {
        let mut policy = Self::default();
        let mut seen = BTreeSet::new();
        let mut backpressure_kind: Option<String> = None;
        let mut sample_every: Option<u32> = None;
        for (idx, raw_line) in src.lines().enumerate() {
            let line_no = idx + 1;
            let line = strip_toml_comment(raw_line).trim();
            if line.is_empty()
                || matches!(line, "[record]" | "[redaction]" | "[limits]" | "[retention]")
            {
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
            if !seen.insert(key.to_owned()) {
                return Err(format!("record.toml:{line_no}: duplicate key `{key}`"));
            }
            match key {
                "mode" => policy.mode = RecordMode::parse(&parse_toml_str(val, line_no)?)?,
                "tier" => policy.tier = CaptureTier::parse(&parse_toml_str(val, line_no)?)?,
                "backpressure" => {
                    backpressure_kind = Some(parse_toml_str(val, line_no)?.trim().to_ascii_lowercase());
                }
                "sample_every" => {
                    let n = parse_toml_usize(val, line_no)?;
                    let v = u32::try_from(n)
                        .ok()
                        .filter(|&x| x > 0)
                        .ok_or_else(|| format!("record.toml:{line_no}: `sample_every` must be 1..=u32::MAX"))?;
                    sample_every = Some(v);
                }
                "max_ring_events" => policy.max_ring_events = parse_toml_usize(val, line_no)?,
                "max_bytes" => policy.max_bytes = parse_toml_usize(val, line_no)?,
                "max_retained" => policy.max_retained = parse_toml_usize(val, line_no)?,
                "max_age_ms" => {
                    let n = parse_toml_usize(val, line_no)?;
                    policy.max_age_ms = Some(u64::try_from(n).map_err(|_| {
                        format!("record.toml:{line_no}: `max_age_ms` exceeds u64::MAX")
                    })?);
                }
                "max_field_bytes" => policy.max_field_bytes = Some(parse_toml_usize(val, line_no)?),
                "max_payload_bytes" => policy.max_payload_bytes = Some(parse_toml_usize(val, line_no)?),
                "capture_unrelated" => policy.capture_unrelated = parse_toml_bool(val, line_no)?,
                "allow_share" => policy.allow_share = parse_toml_bool(val, line_no)?,
                "compress_content" => policy.compress_content = parse_toml_bool(val, line_no)?,
                "compact_ids" => policy.compact_ids = parse_toml_bool(val, line_no)?,
                "delta_timestamps" => policy.delta_timestamps = parse_toml_bool(val, line_no)?,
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
                "required_fields" => {
                    policy.required_fields = parse_toml_str_list(val, line_no)?
                        .into_iter()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                }
                "target_requests" => {
                    policy.target_requests = parse_toml_str_list(val, line_no)?.into_iter().collect();
                }
                other => {
                    return Err(format!("record.toml:{line_no}: unknown key `{other}`"));
                }
            }
        }
        policy.backpressure = match backpressure_kind.as_deref() {
            None if policy.tier == CaptureTier::FlightHistory => BackpressurePolicy::DropOldest,
            None => BackpressurePolicy::StopKeepPrefix,
            Some("stop_keep_prefix") | Some("stop") => BackpressurePolicy::StopKeepPrefix,
            Some("drop_oldest") | Some("overwrite") => BackpressurePolicy::DropOldest,
            Some("sample") => {
                let keep_every = sample_every.ok_or_else(|| {
                    "record.toml: `backpressure = \"sample\"` requires `sample_every >= 1`".to_owned()
                })?;
                BackpressurePolicy::Sample { keep_every }
            }
            Some(other) => {
                return Err(format!(
                    "record.toml: invalid backpressure `{other}` (expected stop_keep_prefix|drop_oldest|sample)"
                ));
            }
        };
        if sample_every.is_some() && !matches!(policy.backpressure, BackpressurePolicy::Sample { .. }) {
            return Err("record.toml: `sample_every` requires `backpressure = \"sample\"`".to_owned());
        }
        // Always enforce mandatory sensitive denylist regardless of user allow_fields.
        for &m in MANDATORY_DENY {
            policy.deny_fields.insert(m.to_owned());
        }
        Ok(policy)
    }

    /// Returns `true` if `field` matches mandatory sensitive denylist or user `deny_fields`.
    pub fn is_denied(&self, field: &str) -> bool {
        let trimmed = field.trim();
        let lower = trimmed.to_ascii_lowercase();
        let leaf = trimmed.rsplit('.').next().unwrap_or(trimmed);
        let leaf_lower = leaf.to_ascii_lowercase();
        self.deny_fields.contains(&lower)
            || self.deny_fields.contains(&leaf_lower)
            || MANDATORY_DENY
                .iter()
                .any(|m| matches_sensitive_token(trimmed, m) || matches_sensitive_token(leaf, m))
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
        let mut truncated = BTreeSet::new();
        self.redact_headers_bounded(headers, redacted_out, &mut truncated)
    }

    /// Redacts header pairs and reports truncated header keys at collection time.
    pub fn redact_headers_bounded(
        &self,
        headers: &[(String, String)],
        redacted_out: &mut BTreeSet<String>,
        truncated_out: &mut BTreeSet<String>,
    ) -> Vec<(String, String)> {
        headers
            .iter()
            .map(|(k, v)| {
                if self.should_redact(k) || looks_like_credential(v) {
                    redacted_out.insert(k.to_ascii_lowercase());
                    (k.clone(), REDACTED_MARKER.to_owned())
                } else {
                    (k.clone(), self.bound_string(k, v, truncated_out))
                }
            })
            .collect()
    }

    /// Recursively redacts a JSON body BEFORE persistence or export.
    pub fn redact_json(&self, val: &Json, prefix: &str, redacted_out: &mut BTreeSet<String>) -> Json {
        let mut truncated = BTreeSet::new();
        self.redact_json_bounded(val, prefix, true, redacted_out, &mut truncated)
    }

    /// Redacts mandatory/configured denied fields and credential values without dropping
    /// recorder envelope fields that are absent from `allow_fields`.
    pub fn redact_json_denylist_only(
        &self,
        val: &Json,
        prefix: &str,
        redacted_out: &mut BTreeSet<String>,
    ) -> Json {
        let mut truncated = BTreeSet::new();
        self.redact_json_bounded(val, prefix, false, redacted_out, &mut truncated)
    }

    /// Redacts and bounds string fields at collection time, reporting both sets.
    pub fn redact_json_bounded(
        &self,
        val: &Json,
        prefix: &str,
        enforce_allowlist: bool,
        redacted_out: &mut BTreeSet<String>,
        truncated_out: &mut BTreeSet<String>,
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
                        redacted_out.insert(path.to_ascii_lowercase());
                        out.insert(k.clone(), Json::s(REDACTED_MARKER));
                    } else {
                        out.insert(
                            k.clone(),
                            self.redact_json_bounded(
                                v,
                                &path,
                                enforce_allowlist,
                                redacted_out,
                                truncated_out,
                            ),
                        );
                    }
                }
                Json::Obj(out)
            }
            Json::Arr(items) => Json::Arr(
                items
                    .iter()
                    .map(|it| {
                        self.redact_json_bounded(
                            it,
                            prefix,
                            enforce_allowlist,
                            redacted_out,
                            truncated_out,
                        )
                    })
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
            Json::Str(s) => Json::s(self.bound_string(prefix, s, truncated_out)),
            other => other.clone(),
        }
    }

    fn bound_string(&self, key: &str, s: &str, truncated_out: &mut BTreeSet<String>) -> String {
        let Some(limit) = self.max_field_bytes else {
            return s.to_owned();
        };
        if s.len() <= limit {
            return s.to_owned();
        }
        let name = if key.is_empty() { "body" } else { key };
        truncated_out.insert(name.to_ascii_lowercase());
        if limit <= TRUNCATED_SUFFIX.len() {
            return TRUNCATED_SUFFIX[..limit].to_owned();
        }
        let mut end = limit - TRUNCATED_SUFFIX.len();
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        let mut out = String::with_capacity(end + TRUNCATED_SUFFIX.len());
        out.push_str(&s[..end]);
        out.push_str(TRUNCATED_SUFFIX);
        out
    }

    /// Sanitizes an HTTP request target (`path?query#frag`) before persistence.
    pub fn sanitize_request_target(
        &self,
        target: &str,
        redacted_out: &mut BTreeSet<String>,
    ) -> String {
        let (before_frag, frag) = match target.split_once('#') {
            Some((b, f)) => (b, Some(f)),
            None => (target, None),
        };
        let mut out = match before_frag.split_once('?') {
            None => before_frag.to_owned(),
            Some((path, query)) => {
                let mut q = String::with_capacity(query.len());
                self.redact_kv_pairs(query, redacted_out, &mut q);
                format!("{path}?{q}")
            }
        };
        if let Some(f) = frag {
            let decoded = percent_decode_lossy(f);
            if f.contains('=') {
                let mut f_out = String::with_capacity(f.len());
                self.redact_kv_pairs(f, redacted_out, &mut f_out);
                if looks_like_credential(&percent_decode_lossy(&f_out)) {
                    redacted_out.insert("fragment".to_owned());
                    out.push('#');
                    out.push_str(REDACTED_MARKER);
                } else {
                    out.push('#');
                    out.push_str(&f_out);
                }
            } else if looks_like_credential(&decoded) {
                redacted_out.insert("fragment".to_owned());
                out.push('#');
                out.push_str(REDACTED_MARKER);
            } else {
                out.push('#');
                out.push_str(f);
            }
        }
        out
    }

    fn redact_kv_pairs(
        &self,
        encoded: &str,
        redacted_out: &mut BTreeSet<String>,
        out: &mut String,
    ) {
        let mut truncated = BTreeSet::new();
        self.redact_kv_pairs_bounded(encoded, redacted_out, &mut truncated, out);
    }

    fn redact_kv_pairs_bounded(
        &self,
        encoded: &str,
        redacted_out: &mut BTreeSet<String>,
        truncated_out: &mut BTreeSet<String>,
        out: &mut String,
    ) {
        for (idx, part) in encoded.split('&').enumerate() {
            if idx > 0 {
                out.push('&');
            }
            let Some((raw_k, raw_v)) = part.split_once('=') else {
                if looks_like_credential(&percent_decode_lossy(part)) {
                    redacted_out.insert("body".to_owned());
                    out.push_str(REDACTED_MARKER);
                } else {
                    out.push_str(part);
                }
                continue;
            };
            let decoded_k = percent_decode_lossy(raw_k);
            let decoded_v = percent_decode_lossy(raw_v);
            if self.is_denied(&decoded_k) || looks_like_credential(&decoded_v) {
                redacted_out.insert(decoded_k.to_ascii_lowercase());
                out.push_str(raw_k);
                out.push('=');
                out.push_str(REDACTED_MARKER);
            } else {
                out.push_str(raw_k);
                out.push('=');
                out.push_str(&self.bound_string(&decoded_k, raw_v, truncated_out));
            }
        }
    }

    /// Sanitizes raw HTTP-like request bytes (request line, headers, JSON/form body) BEFORE persistence.
    pub fn sanitize_request_bytes(
        &self,
        raw: &[u8],
        redacted_out: &mut BTreeSet<String>,
    ) -> Vec<u8> {
        let mut truncated = BTreeSet::new();
        self.sanitize_request_bytes_bounded(raw, redacted_out, &mut truncated)
    }

    /// Sanitizes raw HTTP-like request bytes and records both redacted and truncated keys.
    pub fn sanitize_request_bytes_bounded(
        &self,
        raw: &[u8],
        redacted_out: &mut BTreeSet<String>,
        truncated_out: &mut BTreeSet<String>,
    ) -> Vec<u8> {
        let Ok(text) = std::str::from_utf8(raw) else {
            // Opaque binary bodies are redacted unless explicitly allowlisted.
            if self.allow_fields.contains("raw_body") {
                return raw.to_vec();
            }
            redacted_out.insert("raw_body".to_owned());
            return REDACTED_MARKER.as_bytes().to_vec();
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
        let mut lines = head.split(line_sep);
        let mut out = String::new();
        let mut is_form_urlencoded = false;
        if let Some(first) = lines.next() {
            let mut parts = first.splitn(3, ' ');
            match (parts.next(), parts.next(), parts.next()) {
                (Some(method), Some(target), Some(ver)) if ver.starts_with("HTTP/") => {
                    out.push_str(method);
                    out.push(' ');
                    out.push_str(&self.sanitize_request_target(target, redacted_out));
                    out.push(' ');
                    out.push_str(ver);
                }
                _ => out.push_str(first),
            }
        }
        for line in lines {
            out.push_str(line_sep);
            if let Some((name, val)) = line.split_once(':') {
                let k = name.trim();
                let v = val.trim();
                if k.eq_ignore_ascii_case("content-type")
                    && v.to_ascii_lowercase().contains("application/x-www-form-urlencoded")
                {
                    is_form_urlencoded = true;
                }
                if self.should_redact(k) || looks_like_credential(v) {
                    redacted_out.insert(k.to_ascii_lowercase());
                    out.push_str(k);
                    out.push_str(": ");
                    out.push_str(REDACTED_MARKER);
                    continue;
                }
                if let Some(limit) = self.max_field_bytes {
                    if v.len() > limit {
                        out.push_str(k);
                        out.push_str(": ");
                        out.push_str(&self.bound_string(k, v, truncated_out));
                        continue;
                    }
                }
            }
            out.push_str(line);
        }
        if let Some(b) = body {
            out.push_str(sep);
            let trimmed = b.trim();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                if let Ok(parsed) = crate::mini_json::parse(trimmed) {
                    let red = self.redact_json_bounded(
                        &parsed,
                        "",
                        true,
                        redacted_out,
                        truncated_out,
                    );
                    out.push_str(&red.to_compact());
                } else {
                    redacted_out.insert("body".to_owned());
                    out.push_str(REDACTED_MARKER);
                }
            } else if is_form_urlencoded || looks_like_form_body(trimmed) {
                self.redact_kv_pairs_bounded(trimmed, redacted_out, truncated_out, &mut out);
            } else if looks_like_credential(trimmed) {
                redacted_out.insert("body".to_owned());
                out.push_str(REDACTED_MARKER);
            } else {
                out.push_str(&self.bound_string("body", b, truncated_out));
            }
        }
        out.into_bytes()
    }

    pub fn summary_json(&self) -> Json {
        let mut fields = vec![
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
        ];
        if self.tier != CaptureTier::Complete {
            fields.push(("tier", Json::s(self.tier.as_str())));
        }
        if self.backpressure != BackpressurePolicy::StopKeepPrefix {
            fields.push(("backpressure", Json::s(self.backpressure.as_str())));
        }
        if let BackpressurePolicy::Sample { keep_every } = self.backpressure {
            fields.push(("sample_every", Json::Uint(u64::from(keep_every))));
        }
        if let Some(age) = self.max_age_ms {
            fields.push(("max_age_ms", Json::Uint(age)));
        }
        if let Some(cap) = self.max_field_bytes {
            fields.push(("max_field_bytes", Json::Uint(cap as u64)));
        }
        if let Some(cap) = self.max_payload_bytes {
            fields.push(("max_payload_bytes", Json::Uint(cap as u64)));
        }
        if !self.required_fields.is_empty() {
            fields.push((
                "required_fields",
                Json::Arr(self.required_fields.iter().map(Json::s).collect()),
            ));
        }
        if self.compress_content {
            fields.push(("compress_content", Json::Bool(true)));
        }
        if self.compact_ids {
            fields.push(("compact_ids", Json::Bool(true)));
        }
        if self.delta_timestamps {
            fields.push(("delta_timestamps", Json::Bool(true)));
        }
        Json::obj(fields)
    }
}

fn split_ident_tokens(field: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = field.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let prev_lower_or_digit = i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
        let next_lower = i + 1 < chars.len() && chars[i + 1].is_ascii_lowercase();
        let boundary = !cur.is_empty()
            && c.is_ascii_uppercase()
            && (prev_lower_or_digit || next_lower);
        if boundary {
            tokens.push(std::mem::take(&mut cur));
        }
        cur.push(c.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn matches_sensitive_token(field: &str, needle: &str) -> bool {
    let lower = field.to_ascii_lowercase();
    if lower == needle {
        return true;
    }
    let tokens = split_ident_tokens(field);
    if needle.contains('_') || needle.contains('-') {
        let want: Vec<&str> = needle
            .split(['_', '-'])
            .filter(|t| !t.is_empty())
            .collect();
        if !want.is_empty()
            && tokens.len() >= want.len()
            && tokens
                .windows(want.len())
                .any(|w| w.iter().zip(&want).all(|(a, b)| a == b))
        {
            return true;
        }
        return false;
    }
    tokens.iter().any(|tok| tok == needle)
}

fn percent_decode_lossy(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn looks_like_form_body(s: &str) -> bool {
    !s.is_empty()
        && !s.contains('\n')
        && !s.contains('\r')
        && s.contains('=')
        && s.split('&').all(|pair| {
            pair.split_once('=')
                .is_some_and(|(k, _)| !k.is_empty() && !k.contains(' '))
        })
}

fn looks_like_credential(val: &str) -> bool {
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
