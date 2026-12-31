//! Zero-code-change observability derived directly from effect recordings (`Y05`).
//!
//! Converts `SLMRUN02` (`RequestArchive`) and `SLMRNG01` (`RecoveredRing`) recordings
//! into:
//! - Structured JSON logs (JSONL) with default sensitive-field redaction
//! - Distributed traces in OpenTelemetry OTLP/HTTP JSON format
//! - Chrome / Perfetto Trace Event Format JSON
//! - Prometheus / OpenMetrics text exposition format
//!
//! Every slow or failed request includes an explicit `recording_ref` linking back
//! to the exact recording path, request ID, sequence range, and trace ID.
//! Sensitive values are redacted by default using [`RecordPolicy::redact_json_denylist_only`],
//! [`crate::privacy::sanitize_log_line`], and inline SSN/PAN/email scrubbing, and
//! [`verify_telemetry_isolation`] scans every exported surface for both encoded
//! credential leaks and cross-tenant canary leaks.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::compact_ring::recover_ring;
use crate::mini_json::Json;
use crate::policy::{RecordPolicy, REDACTED_MARKER};
use crate::privacy::{
    scan_bytes_for_leaks, LeakFinding, PlantedValue, RecordingKey, SecretHandling,
    StandInGenerator, TypePrivacySchema,
};
use crate::request_run::{fnv1a64, RequestArchive, RequestEvent};
use crate::slimerun::RunEventKind;

/// Default latency threshold (ms) above which a request is tagged slow and linked to its recording.
pub const DEFAULT_SLOW_REQUEST_MS: f64 = 100.0;
/// Default cap on distinct tenant metric label values before bucketing to `"_other"`.
pub const DEFAULT_MAX_TENANT_CARDINALITY: usize = 64;

/// Configuration controlling telemetry derivation and default safety bounds.
#[derive(Clone, Debug, PartialEq)]
pub struct ObservabilityConfig {
    pub service_name: String,
    pub service_version: String,
    pub environment: String,
    pub slow_request_ms: f64,
    pub redact_sensitive: bool,
    pub max_tenant_cardinality: usize,
    pub recording_path: Option<String>,
}

impl Default for ObservabilityConfig {
    fn default() -> Self {
        Self {
            service_name: "slime-service".to_owned(),
            service_version: env!("CARGO_PKG_VERSION").to_owned(),
            environment: "local".to_owned(),
            slow_request_ms: DEFAULT_SLOW_REQUEST_MS,
            redact_sensitive: true,
            max_tenant_cardinality: DEFAULT_MAX_TENANT_CARDINALITY,
            recording_path: None,
        }
    }
}

/// Stable pointer linking a slow or failed telemetry record back to its recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordingRef {
    pub path: String,
    pub request_id: String,
    pub trace_id: String,
    pub first_seq: u64,
    pub last_seq: u64,
    pub reason: String,
}

impl RecordingRef {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("path", Json::s(&self.path)),
            ("request_id", Json::s(&self.request_id)),
            ("trace_id", Json::s(&self.trace_id)),
            ("first_seq", Json::Uint(self.first_seq)),
            ("last_seq", Json::Uint(self.last_seq)),
            ("reason", Json::s(&self.reason)),
        ])
    }
}

/// Span status aligned with OpenTelemetry status codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanStatus {
    Ok,
    Error,
    Unset,
}

impl SpanStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Unset => "unset",
        }
    }

    fn otlp_code(self) -> u64 {
        match self {
            Self::Unset => 0,
            Self::Ok => 1,
            Self::Error => 2,
        }
    }
}

/// Derived span produced from one request or effect event inside a recording.
#[derive(Clone, Debug, PartialEq)]
pub struct DerivedSpan {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: String,
    pub name: String,
    pub kind: String,
    pub request_id: String,
    pub tenant_id: Option<String>,
    pub start_ns: u64,
    pub end_ns: u64,
    pub status: SpanStatus,
    pub attributes: BTreeMap<String, String>,
    pub recording_ref: Option<RecordingRef>,
}

impl DerivedSpan {
    pub fn duration_ms(&self) -> f64 {
        self.end_ns.saturating_sub(self.start_ns) as f64 / 1_000_000.0
    }
}

/// Structured log entry derived from one recording event or request summary.
#[derive(Clone, Debug, PartialEq)]
pub struct DerivedLog {
    pub timestamp_ns: u64,
    pub level: String,
    pub service: String,
    pub version: String,
    pub event: String,
    pub request_id: String,
    pub trace_id: String,
    pub span_id: String,
    pub tenant_id: Option<String>,
    pub duration_ms: Option<f64>,
    pub status: String,
    pub message: String,
    pub fields: BTreeMap<String, String>,
    pub recording_ref: Option<RecordingRef>,
}

/// Histogram bucket upper bounds (ms) for OpenMetrics request latency exposition.
const LATENCY_BUCKETS_MS: &[f64] = &[1.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 5000.0];

/// Derived metrics snapshot across the analyzed recording.
#[derive(Clone, Debug, PartialEq)]
pub struct DerivedMetrics {
    pub service: String,
    pub version: String,
    pub requests_total: u64,
    pub request_errors_total: u64,
    pub request_slow_total: u64,
    pub storage_delay_events_total: u64,
    pub record_gap_events_total: u64,
    pub tenant_label_overflow_total: u64,
    pub per_effect_total: BTreeMap<String, u64>,
    pub per_effect_duration_ms_sum: BTreeMap<String, f64>,
    pub per_tenant_requests: BTreeMap<String, u64>,
    pub per_tenant_errors: BTreeMap<String, u64>,
    pub latency_bucket_counts: Vec<u64>,
    pub latency_ms_sum: f64,
    pub latency_count: u64,
}

/// Complete observability bundle derived without modifying service code.
#[derive(Clone, Debug, PartialEq)]
pub struct DerivedTelemetry {
    pub service_name: String,
    pub service_version: String,
    pub environment: String,
    pub recording_path: String,
    pub archive_complete: bool,
    pub spans: Vec<DerivedSpan>,
    pub logs: Vec<DerivedLog>,
    pub metrics: DerivedMetrics,
    pub failed_or_slow_refs: Vec<RecordingRef>,
    pub redacted_keys: BTreeSet<String>,
    // Private unbucketed tenant owners used only by isolation verification to avoid
    // false positives when distinct tenants overflow into the "_other" label bucket.
    span_raw_tenants: Vec<Option<String>>,
    log_raw_tenants: Vec<Option<String>>,
}

/// Decode either a `SLMRUN02` archive or a `SLMRNG01` crash-safe ring into a `RequestArchive`.
pub fn load_recording_archive(bytes: &[u8]) -> Result<RequestArchive, String> {
    if RequestArchive::is_slimerun02(bytes) {
        return RequestArchive::decode(bytes);
    }
    if bytes.starts_with(crate::compact_ring::SLMRNG01_MAGIC) {
        let recovered = recover_ring(bytes)?;
        return Ok(recovered.to_request_archive());
    }
    Err("unsupported recording format (expected SLMRUN02 or SLMRNG01)".to_owned())
}

fn parse_w3c_traceparent(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.len() != 55 {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if bytes[0] != b'0' || bytes[1] != b'0' || bytes[2] != b'-' || bytes[35] != b'-' || bytes[52] != b'-' {
        return None;
    }
    let is_hex = |slice: &[u8]| slice.iter().all(u8::is_ascii_hexdigit);
    let trace_slice = &bytes[3..35];
    let span_slice = &bytes[36..52];
    let flags_slice = &bytes[53..55];
    if !is_hex(trace_slice) || !is_hex(span_slice) || !is_hex(flags_slice) {
        return None;
    }
    if trace_slice.iter().all(|&b| b == b'0') || span_slice.iter().all(|&b| b == b'0') {
        return None;
    }
    let trace_id = String::from_utf8_lossy(trace_slice).to_ascii_lowercase();
    let parent_span_id = String::from_utf8_lossy(span_slice).to_ascii_lowercase();
    Some((trace_id, parent_span_id))
}

fn trace_id_and_parent(request_id: &str, existing: Option<&str>) -> (String, String) {
    if let Some(raw) = existing {
        if let Some((tid, psid)) = parse_w3c_traceparent(raw) {
            return (tid, psid);
        }
        let clean: String = raw
            .bytes()
            .filter(u8::is_ascii_hexdigit)
            .map(|b| b.to_ascii_lowercase() as char)
            .collect();
        if clean.len() == 32 && clean.bytes().any(|b| b != b'0') {
            return (clean, String::new());
        }
    }
    let lo = fnv1a64(request_id.as_bytes()).max(1);
    let hi = fnv1a64(format!("slime-trace:{request_id}").as_bytes()).max(1);
    (format!("{hi:016x}{lo:016x}"), String::new())
}

fn span_id_hex(seed: u64, tag: &str) -> String {
    let id = fnv1a64(format!("{seed}:{tag}").as_bytes()).max(1);
    format!("{id:016x}")
}

fn extract_str_field(payload: &Json, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(v) = payload.get(key).and_then(Json::as_str) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn extract_header_str(payload: &Json, header_name: &str) -> Option<String> {
    let headers = payload.get("headers")?.as_obj()?;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case(header_name) {
            if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() && trimmed != REDACTED_MARKER {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    None
}

fn extract_nonredacted_str(payload: &Json, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(v) = payload.get(key).and_then(Json::as_str) {
            let trimmed = v.trim();
            if !trimmed.is_empty() && trimmed != REDACTED_MARKER {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn extract_trace_ref(payload: &Json) -> Option<String> {
    extract_nonredacted_str(payload, &["traceparent", "trace_id"])
        .or_else(|| extract_header_str(payload, "traceparent"))
}

fn extract_tenant_ref(payload: &Json) -> Option<String> {
    if ["tenant_id", "tenant"].iter().any(|k| {
        payload
            .get(k)
            .and_then(Json::as_str)
            .is_some_and(|s| s.trim() == REDACTED_MARKER)
    }) {
        return None;
    }
    extract_nonredacted_str(payload, &["tenant_id", "tenant"])
        .or_else(|| extract_header_str(payload, "x-tenant-id"))
}

fn extract_u64_field(payload: &Json, keys: &[&str]) -> Option<u64> {
    for key in keys {
        if let Some(v) = payload.get(key).and_then(Json::as_u64) {
            return Some(v);
        }
    }
    None
}

fn has_error_token(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    low.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| {
            matches!(
                tok,
                "error" | "err" | "failed" | "fail" | "failure" | "rolled" | "rollback"
                    | "timeout" | "timed" | "ambiguous" | "cancelled" | "canceled" | "rejected"
            )
        })
        || low == "rolled_back"
        || low == "timed_out"
        || low == "ambiguous_commit"
}

fn is_error_event(ev: &RequestEvent) -> bool {
    if matches!(
        ev.kind,
        RunEventKind::Cancel | RunEventKind::ClientDisconnect | RunEventKind::RecordGap
    ) {
        return true;
    }
    if let Some(status) = extract_u64_field(&ev.payload, &["status", "http_status", "code"]) {
        if status >= 400 {
            return true;
        }
    }
    if let Some(ok) = ev.payload.get("ok").and_then(Json::as_bool) {
        if !ok {
            return true;
        }
    }
    if let Some(outcome) = extract_str_field(&ev.payload, &["outcome", "status_text"]) {
        if has_error_token(&outcome) {
            return true;
        }
    }
    match ev.payload.get("error") {
        None | Some(Json::Null) | Some(Json::Bool(false)) => false,
        Some(Json::Str(s)) => !s.trim().is_empty(),
        Some(_) => true,
    }
}

fn is_sensitive_attr_key(key: &str) -> bool {
    let low = key.to_ascii_lowercase();
    [
        "authorization",
        "proxy-authorization",
        "cookie",
        "set-cookie",
        "password",
        "passwd",
        "passphrase",
        "secret",
        "api_key",
        "api-key",
        "apikey",
        "token",
        "bearer",
        "credential",
        "private_key",
        "private-key",
        "card_number",
        "card-number",
        "cvv",
        "cvc",
        "iban",
        "ssn",
        "email",
        "payload",
        "body",
        "raw_body",
    ]
    .iter()
    .any(|needle| low.contains(needle))
}

fn scrub_credential_tokens(input: &str) -> String {
    const PREFIXES: &[&str] = &[
        "sk_live_", "sk_test_", "rk_live_", "rk_test_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_",
        "xoxb-", "xoxp-", "xoxa-", "xoxr-", "AKIA", "ASIA",
    ];
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &input[i..];
        let mut matched = false;
        for scheme in ["Bearer ", "bearer ", "BEARER ", "Basic ", "basic ", "BASIC "] {
            if rest.starts_with(scheme) {
                let mut end = i + scheme.len();
                while end < bytes.len() && bytes[end].is_ascii_whitespace() {
                    end += 1;
                }
                let tok_start = end;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || matches!(bytes[end], b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-'))
                {
                    end += 1;
                }
                if end > tok_start {
                    out.push_str(&input[i..tok_start]);
                    out.push_str(REDACTED_MARKER);
                    i = end;
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            continue;
        }
        for prefix in PREFIXES {
            if rest.starts_with(prefix) {
                let mut end = i + prefix.len();
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'-'))
                {
                    end += 1;
                }
                if end > i + prefix.len() {
                    out.push_str(REDACTED_MARKER);
                    i = end;
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            continue;
        }
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn scrub_ssn_pan_email(input: &str) -> String {
    let input = scrub_credential_tokens(input);
    // 1. Scrub SSNs (DDD-DD-DDDD), grouped/contiguous PANs (13..=19 digits), and emails.
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        // SSN check: DDD-DD-DDDD with non-digit boundaries.
        if i + 11 <= bytes.len()
            && (i == 0 || !bytes[i - 1].is_ascii_digit())
            && bytes[i..i + 3].iter().all(u8::is_ascii_digit)
            && bytes[i + 3] == b'-'
            && bytes[i + 4..i + 6].iter().all(u8::is_ascii_digit)
            && bytes[i + 6] == b'-'
            && bytes[i + 7..i + 11].iter().all(u8::is_ascii_digit)
            && (i + 11 == bytes.len() || !bytes[i + 11].is_ascii_digit())
        {
            out.push_str(REDACTED_MARKER);
            i += 11;
            continue;
        }
        // PAN check: 13..=19 digits separated optionally by '-' or ' '.
        if bytes[i].is_ascii_digit() && (i == 0 || !bytes[i - 1].is_ascii_digit()) {
            let mut j = i;
            let mut digits = 0usize;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'-' || bytes[j] == b' ') {
                if bytes[j].is_ascii_digit() {
                    digits += 1;
                }
                j += 1;
            }
            let mut end = j;
            while end > i && (bytes[end - 1] == b'-' || bytes[end - 1] == b' ') {
                end -= 1;
            }
            if (13..=19).contains(&digits) && end > i && bytes[end - 1].is_ascii_digit() {
                out.push_str(REDACTED_MARKER);
                i = end;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    // 2. Scrub email-like tokens (`local@domain.tld`).
    let mut final_out = String::with_capacity(out.len());
    let mut start = 0usize;
    let ob = out.as_bytes();
    while start < ob.len() {
        while start < ob.len() && (ob[start].is_ascii_whitespace() || matches!(ob[start], b'"' | b'\'' | b',' | b';' | b'=' | b':' | b'(' | b')' | b'<' | b'>')) {
            final_out.push(ob[start] as char);
            start += 1;
        }
        let mut end = start;
        while end < ob.len() && !(ob[end].is_ascii_whitespace() || matches!(ob[end], b'"' | b'\'' | b',' | b';' | b'=' | b':' | b'(' | b')' | b'<' | b'>')) {
            end += 1;
        }
        let tok = &out[start..end];
        if let Some((local, domain)) = tok.split_once('@') {
            if !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.') && !domain.contains('@') {
                final_out.push_str(REDACTED_MARKER);
            } else {
                final_out.push_str(tok);
            }
        } else {
            final_out.push_str(tok);
        }
        start = end;
    }
    final_out
}

fn default_standin_generator(service: &str, rec_path: &str) -> Option<StandInGenerator> {
    let mut seed = [0u8; 32];
    for i in 0..4 {
        let h = fnv1a64(format!("slime-observe-standin:{i}:{service}:{rec_path}").as_bytes());
        seed[i * 8..(i + 1) * 8].copy_from_slice(&h.to_le_bytes());
    }
    let key = RecordingKey::from_bytes(seed);
    StandInGenerator::from_key(&key).ok()
}

fn sanitize_string(
    raw: &str,
    cfg: &ObservabilityConfig,
    policy: &RecordPolicy,
    schema: &TypePrivacySchema,
    standins: Option<&StandInGenerator>,
) -> String {
    if !cfg.redact_sensitive {
        return raw.to_owned();
    }
    let Some(standin_gen) = standins else {
        return REDACTED_MARKER.to_owned();
    };
    let cleaned = match crate::privacy::sanitize_log_line(
        schema,
        standin_gen,
        Some(policy),
        raw,
        &[],
        SecretHandling::Redact,
    ) {
        Ok((c, _)) => c,
        Err(_) => return REDACTED_MARKER.to_owned(),
    };
    scrub_ssn_pan_email(&cleaned)
}

fn sanitize_attrs(
    payload: &Json,
    cfg: &ObservabilityConfig,
    policy: &RecordPolicy,
    schema: &TypePrivacySchema,
    standins: Option<&StandInGenerator>,
    redacted_keys: &mut BTreeSet<String>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(obj) = payload.as_obj() else {
        return out;
    };
    let cleaned = if cfg.redact_sensitive {
        policy.redact_json_denylist_only(payload, "", redacted_keys)
    } else {
        payload.clone()
    };
    let Some(cobj) = cleaned.as_obj() else {
        return out;
    };
    for (k, orig_v) in obj {
        if cfg.redact_sensitive && is_sensitive_attr_key(k) {
            redacted_keys.insert(k.clone());
            out.insert(k.clone(), REDACTED_MARKER.to_owned());
            continue;
        }
        let val = cobj.get(k).unwrap_or(orig_v);
        let rendered = match val {
            Json::Null => continue,
            Json::Bool(b) => b.to_string(),
            Json::Int(n) => n.to_string(),
            Json::Uint(n) => n.to_string(),
            Json::Float(f) => format!("{f:.3}"),
            Json::Str(s) => sanitize_string(s, cfg, policy, schema, standins),
            Json::Arr(_) | Json::Obj(_) => sanitize_string(&val.to_compact(), cfg, policy, schema, standins),
        };
        out.insert(k.clone(), rendered);
    }
    out
}

fn bucket_tenant(
    raw: Option<String>,
    seen: &mut BTreeSet<String>,
    limit: usize,
    overflow_total: &mut u64,
) -> Option<String> {
    let tenant = raw?;
    if seen.contains(&tenant) {
        return Some(tenant);
    }
    if seen.len() < limit {
        seen.insert(tenant.clone());
        return Some(tenant);
    }
    *overflow_total = overflow_total.saturating_add(1);
    Some("_other".to_owned())
}

/// Derive logs, distributed spans, and metrics purely from recorded effect events.
///
/// Requires zero code changes inside the traced service and links every slow or
/// failed request to its recording reference.
pub fn derive_telemetry(archive: &RequestArchive, cfg: &ObservabilityConfig) -> DerivedTelemetry {
    let policy = RecordPolicy::default();
    let schema = TypePrivacySchema::default();
    let raw_rec_path = cfg
        .recording_path
        .clone()
        .unwrap_or_else(|| "<in-memory.slimerun>".to_owned());
    let standins = default_standin_generator(&cfg.service_name, &raw_rec_path);
    let rec_path = sanitize_string(&raw_rec_path, cfg, &policy, &schema, standins.as_ref());
    let mut redacted_keys = BTreeSet::new();
    let mut grouped: BTreeMap<String, Vec<&RequestEvent>> = BTreeMap::new();
    for ev in &archive.events {
        let key = if ev.request_id.is_empty() {
            format!("__system_task_{}", ev.task_id)
        } else {
            ev.request_id.clone()
        };
        grouped.entry(key).or_default().push(ev);
    }

    let mut spans = Vec::new();
    let mut span_raw_tenants = Vec::new();
    let mut logs = Vec::new();
    let mut log_raw_tenants = Vec::new();
    let mut failed_or_slow_refs = Vec::new();
    let mut seen_tenants = BTreeSet::new();
    let mut metrics = DerivedMetrics {
        service: sanitize_string(&cfg.service_name, cfg, &policy, &schema, standins.as_ref()),
        version: sanitize_string(&cfg.service_version, cfg, &policy, &schema, standins.as_ref()),
        requests_total: 0,
        request_errors_total: 0,
        request_slow_total: 0,
        storage_delay_events_total: 0,
        record_gap_events_total: 0,
        tenant_label_overflow_total: 0,
        per_effect_total: BTreeMap::new(),
        per_effect_duration_ms_sum: BTreeMap::new(),
        per_tenant_requests: BTreeMap::new(),
        per_tenant_errors: BTreeMap::new(),
        latency_bucket_counts: vec![0; LATENCY_BUCKETS_MS.len()],
        latency_ms_sum: 0.0,
        latency_count: 0,
    };

    for (raw_req_key, events) in grouped {
        let first = events[0];
        let last = events[events.len() - 1];
        let first_seq = events.iter().map(|e| e.seq).min().unwrap_or(first.seq);
        let last_seq = events.iter().map(|e| e.seq).max().unwrap_or(last.seq);
        let is_request = !raw_req_key.starts_with("__system_task_");
        let req_key = sanitize_string(&raw_req_key, cfg, &policy, &schema, standins.as_ref());

        let explicit_trace = events.iter().find_map(|e| extract_trace_ref(&e.payload));
        let (trace_id, upstream_parent) = trace_id_and_parent(&raw_req_key, explicit_trace.as_deref());
        let root_span_id = span_id_hex(first_seq, &format!("root:{raw_req_key}"));

        let distinct_tenants: BTreeSet<String> = events
            .iter()
            .filter_map(|e| extract_tenant_ref(&e.payload))
            .collect();
        let req_raw_tenant = if distinct_tenants.len() == 1 {
            distinct_tenants.iter().next().cloned()
        } else {
            None
        };
        let req_tenant_id = bucket_tenant(
            req_raw_tenant
                .as_deref()
                .map(|t| sanitize_string(t, cfg, &policy, &schema, standins.as_ref())),
            &mut seen_tenants,
            cfg.max_tenant_cardinality,
            &mut metrics.tenant_label_overflow_total,
        );

        let start_ns = events.iter().filter_map(|e| e.monotonic_ns).min().unwrap_or(0);
        let max_ts = events.iter().filter_map(|e| e.monotonic_ns).max().unwrap_or(start_ns);
        let max_explicit_dur = events
            .iter()
            .filter_map(|e| {
                extract_u64_field(&e.payload, &["duration_ns"]).or_else(|| {
                    extract_u64_field(&e.payload, &["duration_ms"]).map(|m| m.saturating_mul(1_000_000))
                })
            })
            .max()
            .unwrap_or(0);
        // Avoid double-counting when the final event timestamp is already a completion timestamp.
        let ts_span = max_ts.saturating_sub(start_ns);
        let end_ns = if ts_span >= max_explicit_dur {
            max_ts
        } else {
            start_ns.saturating_add(max_explicit_dur)
        };
        let dur_ms = end_ns.saturating_sub(start_ns) as f64 / 1_000_000.0;

        let has_error = events.iter().any(|e| is_error_event(e));
        let is_slow = dur_ms >= cfg.slow_request_ms;
        let req_status = if has_error { SpanStatus::Error } else { SpanStatus::Ok };

        let rec_ref = if has_error || is_slow {
            let reason = match (has_error, is_slow) {
                (true, true) => "failed_and_slow",
                (true, false) => "failed",
                (false, true) => "slow",
                (false, false) => unreachable!(),
            };
            let rr = RecordingRef {
                path: rec_path.clone(),
                request_id: req_key.clone(),
                trace_id: trace_id.clone(),
                first_seq,
                last_seq,
                reason: reason.to_owned(),
            };
            failed_or_slow_refs.push(rr.clone());
            Some(rr)
        } else {
            None
        };

        if is_request {
            metrics.requests_total = metrics.requests_total.saturating_add(1);
            if has_error {
                metrics.request_errors_total = metrics.request_errors_total.saturating_add(1);
            }
            if is_slow {
                metrics.request_slow_total = metrics.request_slow_total.saturating_add(1);
            }
            metrics.latency_ms_sum += dur_ms;
            metrics.latency_count = metrics.latency_count.saturating_add(1);
            for (idx, bound) in LATENCY_BUCKETS_MS.iter().enumerate() {
                if dur_ms <= *bound {
                    metrics.latency_bucket_counts[idx] =
                        metrics.latency_bucket_counts[idx].saturating_add(1);
                }
            }
            if let Some(ref tid) = req_tenant_id {
                *metrics.per_tenant_requests.entry(tid.clone()).or_insert(0) += 1;
                if has_error {
                    *metrics.per_tenant_errors.entry(tid.clone()).or_insert(0) += 1;
                }
            }
        }

        let mut root_attrs = BTreeMap::new();
        root_attrs.insert("slime.event_count".to_owned(), events.len().to_string());
        root_attrs.insert("slime.request_id".to_owned(), req_key.clone());
        root_attrs.insert("slime.slow".to_owned(), is_slow.to_string());
        if distinct_tenants.len() > 1 {
            root_attrs.insert("slime.tenant_conflict".to_owned(), "true".to_owned());
        }
        if let Some(ref tid) = req_tenant_id {
            root_attrs.insert("slime.tenant_id".to_owned(), tid.clone());
        }
        if let Some(ref rr) = rec_ref {
            root_attrs.insert("slime.recording_path".to_owned(), rr.path.clone());
            root_attrs.insert("slime.recording_first_seq".to_owned(), rr.first_seq.to_string());
            root_attrs.insert("slime.recording_last_seq".to_owned(), rr.last_seq.to_string());
            root_attrs.insert("slime.recording_reason".to_owned(), rr.reason.clone());
        }

        spans.push(DerivedSpan {
            trace_id: trace_id.clone(),
            span_id: root_span_id.clone(),
            parent_span_id: upstream_parent,
            name: if is_request {
                format!("request {req_key}")
            } else {
                format!("task {}", first.task_id)
            },
            kind: "SERVER".to_owned(),
            request_id: req_key.clone(),
            tenant_id: req_tenant_id.clone(),
            start_ns,
            end_ns,
            status: req_status,
            attributes: root_attrs,
            recording_ref: rec_ref.clone(),
        });
        span_raw_tenants.push(req_raw_tenant.clone());

        for (idx, ev) in events.iter().enumerate() {
            let raw_eff = extract_str_field(&ev.payload, &["op", "effect", "cap", "method"])
                .unwrap_or_else(|| ev.kind.as_str().to_owned());
            let eff_name = sanitize_string(&raw_eff, cfg, &policy, &schema, standins.as_ref());
            let ev_raw_tenant = extract_tenant_ref(&ev.payload)
                .or_else(|| req_raw_tenant.clone());
            let ev_tenant_id = if ev_raw_tenant == req_raw_tenant {
                req_tenant_id.clone()
            } else {
                bucket_tenant(
                    ev_raw_tenant
                        .as_deref()
                        .map(|t| sanitize_string(t, cfg, &policy, &schema, standins.as_ref())),
                    &mut seen_tenants,
                    cfg.max_tenant_cardinality,
                    &mut metrics.tenant_label_overflow_total,
                )
            };

            let ev_start = ev.monotonic_ns.unwrap_or(start_ns);
            let explicit_dur_ns = extract_u64_field(&ev.payload, &["duration_ns"]).or_else(|| {
                extract_u64_field(&ev.payload, &["duration_ms"]).map(|m| m.saturating_mul(1_000_000))
            });
            let next_start = events
                .get(idx + 1)
                .and_then(|n| n.monotonic_ns)
                .filter(|t| *t >= ev_start);
            let ev_end = explicit_dur_ns
                .map(|d| ev_start.saturating_add(d))
                .or(next_start)
                .unwrap_or(ev_start);
            let ev_dur_ms = ev_end.saturating_sub(ev_start) as f64 / 1_000_000.0;

            *metrics.per_effect_total.entry(eff_name.clone()).or_insert(0) += 1;
            *metrics
                .per_effect_duration_ms_sum
                .entry(eff_name.clone())
                .or_insert(0.0) += ev_dur_ms;
            if ev.kind == RunEventKind::RecordGap {
                metrics.record_gap_events_total = metrics.record_gap_events_total.saturating_add(1);
            }
            if matches!(
                ev.kind,
                RunEventKind::TxPrestate | RunEventKind::TxCommitIntent | RunEventKind::TxOutcome
            ) && ev_dur_ms >= cfg.slow_request_ms
            {
                metrics.storage_delay_events_total =
                    metrics.storage_delay_events_total.saturating_add(1);
            }

            let ev_err = is_error_event(ev);
            let child_span_id = span_id_hex(ev.seq, ev.kind.as_str());
            let mut attrs = sanitize_attrs(
                &ev.payload,
                cfg,
                &policy,
                &schema,
                standins.as_ref(),
                &mut redacted_keys,
            );
            attrs.insert("slime.seq".to_owned(), ev.seq.to_string());
            attrs.insert("slime.event_kind".to_owned(), ev.kind.as_str().to_owned());
            if let Some(ref tid) = ev_tenant_id {
                attrs.insert("slime.tenant_id".to_owned(), tid.clone());
                if attrs.contains_key("tenant_id") {
                    attrs.insert("tenant_id".to_owned(), tid.clone());
                }
                if attrs.contains_key("tenant") {
                    attrs.insert("tenant".to_owned(), tid.clone());
                }
            }
            if let Some(ref sp) = ev.span {
                attrs.insert(
                    "code.filepath".to_owned(),
                    sanitize_string(&sp.file, cfg, &policy, &schema, standins.as_ref()),
                );
                attrs.insert("code.lineno".to_owned(), sp.line.to_string());
                attrs.insert(
                    "code.function".to_owned(),
                    sanitize_string(&sp.func, cfg, &policy, &schema, standins.as_ref()),
                );
            }
            let child_rec_ref = if ev_err || ev_dur_ms >= cfg.slow_request_ms {
                if let Some(ref rr) = rec_ref {
                    attrs.insert("slime.recording_path".to_owned(), rr.path.clone());
                    attrs.insert("slime.recording_first_seq".to_owned(), rr.first_seq.to_string());
                    attrs.insert("slime.recording_last_seq".to_owned(), rr.last_seq.to_string());
                    attrs.insert("slime.recording_reason".to_owned(), rr.reason.clone());
                }
                rec_ref.clone()
            } else {
                None
            };

            spans.push(DerivedSpan {
                trace_id: trace_id.clone(),
                span_id: child_span_id.clone(),
                parent_span_id: root_span_id.clone(),
                name: eff_name.clone(),
                kind: "INTERNAL".to_owned(),
                request_id: req_key.clone(),
                tenant_id: ev_tenant_id.clone(),
                start_ns: ev_start,
                end_ns: ev_end,
                status: if ev_err { SpanStatus::Error } else { SpanStatus::Ok },
                attributes: attrs.clone(),
                recording_ref: child_rec_ref.clone(),
            });
            span_raw_tenants.push(ev_raw_tenant.clone());

            if ev_err
                || ev_dur_ms >= cfg.slow_request_ms
                || matches!(
                    ev.kind,
                    RunEventKind::RequestStart
                        | RunEventKind::ResponseSent
                        | RunEventKind::TxOutcome
                        | RunEventKind::RecordGap
                )
            {
                let level = if ev_err {
                    "error"
                } else if ev_dur_ms >= cfg.slow_request_ms {
                    "warn"
                } else {
                    "info"
                };
                logs.push(DerivedLog {
                    timestamp_ns: ev_start,
                    level: level.to_owned(),
                    service: metrics.service.clone(),
                    version: metrics.version.clone(),
                    event: eff_name.clone(),
                    request_id: req_key.clone(),
                    trace_id: trace_id.clone(),
                    span_id: child_span_id,
                    tenant_id: ev_tenant_id,
                    duration_ms: Some(ev_dur_ms),
                    status: if ev_err { "error" } else { "ok" }.to_owned(),
                    message: sanitize_string(
                        &format!("{} {} seq={}", ev.kind.as_str(), eff_name, ev.seq),
                        cfg,
                        &policy,
                        &schema,
                        standins.as_ref(),
                    ),
                    fields: attrs,
                    recording_ref: child_rec_ref,
                });
                log_raw_tenants.push(ev_raw_tenant);
            }
        }
    }

    DerivedTelemetry {
        service_name: metrics.service.clone(),
        service_version: metrics.version.clone(),
        environment: sanitize_string(&cfg.environment, cfg, &policy, &schema, standins.as_ref()),
        recording_path: rec_path,
        archive_complete: archive.header.complete && !archive.truncated_tail,
        spans,
        logs,
        metrics,
        failed_or_slow_refs,
        redacted_keys,
        span_raw_tenants,
        log_raw_tenants,
    }
}

fn esc_prom_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

impl DerivedTelemetry {
    /// Export OpenTelemetry OTLP/HTTP JSON (`resourceSpans[].scopeSpans[].spans[]`).
    pub fn to_otlp_json(&self) -> String {
        let mut otlp_spans = Vec::with_capacity(self.spans.len());
        for sp in &self.spans {
            let attrs: Vec<Json> = sp
                .attributes
                .iter()
                .map(|(k, v)| {
                    Json::obj([
                        ("key", Json::s(k)),
                        ("value", Json::obj([("stringValue", Json::s(v))])),
                    ])
                })
                .collect();
            let mut fields = vec![
                ("traceId", Json::s(&sp.trace_id)),
                ("spanId", Json::s(&sp.span_id)),
                ("name", Json::s(&sp.name)),
                ("kind", Json::Uint(if sp.kind == "SERVER" { 2 } else { 1 })),
                ("startTimeUnixNano", Json::s(sp.start_ns.to_string())),
                ("endTimeUnixNano", Json::s(sp.end_ns.to_string())),
                ("attributes", Json::Arr(attrs)),
                (
                    "status",
                    Json::obj([("code", Json::Uint(sp.status.otlp_code()))]),
                ),
            ];
            if !sp.parent_span_id.is_empty() {
                fields.push(("parentSpanId", Json::s(&sp.parent_span_id)));
            }
            otlp_spans.push(Json::obj(fields));
        }
        let doc = Json::obj([(
            "resourceSpans",
            Json::Arr(vec![Json::obj([
                (
                    "resource",
                    Json::obj([(
                        "attributes",
                        Json::Arr(vec![
                            Json::obj([
                                ("key", Json::s("service.name")),
                                ("value", Json::obj([("stringValue", Json::s(&self.service_name))])),
                            ]),
                            Json::obj([
                                ("key", Json::s("service.version")),
                                ("value", Json::obj([("stringValue", Json::s(&self.service_version))])),
                            ]),
                            Json::obj([
                                ("key", Json::s("deployment.environment")),
                                ("value", Json::obj([("stringValue", Json::s(&self.environment))])),
                            ]),
                        ]),
                    )]),
                ),
                (
                    "scopeSpans",
                    Json::Arr(vec![Json::obj([
                        ("scope", Json::obj([("name", Json::s("slime.observe"))])),
                        ("spans", Json::Arr(otlp_spans)),
                    ])]),
                ),
            ])]),
        )]);
        doc.to_compact()
    }

    /// Export Chrome / Perfetto Trace Event Format JSON.
    pub fn to_chrome_trace_json(&self) -> String {
        let mut events = Vec::with_capacity(self.spans.len());
        for sp in &self.spans {
            let mut args_obj = BTreeMap::new();
            for (k, v) in &sp.attributes {
                args_obj.insert(k.clone(), Json::s(v));
            }
            if let Some(ref rr) = sp.recording_ref {
                args_obj.insert("recording_ref".to_owned(), rr.to_json());
            }
            events.push(Json::obj([
                ("name", Json::s(&sp.name)),
                ("cat", Json::s(&sp.kind)),
                ("ph", Json::s("X")),
                ("ts", Json::Float(sp.start_ns as f64 / 1000.0)),
                ("dur", Json::Float(sp.end_ns.saturating_sub(sp.start_ns) as f64 / 1000.0)),
                ("pid", Json::s(&self.service_name)),
                ("tid", Json::s(&sp.trace_id)),
                ("args", Json::Obj(args_obj)),
            ]));
        }
        Json::obj([("traceEvents", Json::Arr(events))]).to_compact()
    }

    /// Export structured JSONL logs (one RFC 8259 object per line).
    pub fn to_structured_logs_jsonl(&self) -> String {
        let mut out = String::new();
        for entry in &self.logs {
            let mut field_map = BTreeMap::new();
            for (k, v) in &entry.fields {
                field_map.insert(k.clone(), Json::s(v));
            }
            let mut pairs = vec![
                ("timestamp_ns", Json::Uint(entry.timestamp_ns)),
                ("level", Json::s(&entry.level)),
                ("service", Json::s(&entry.service)),
                ("version", Json::s(&entry.version)),
                ("event", Json::s(&entry.event)),
                ("request_id", Json::s(&entry.request_id)),
                ("trace_id", Json::s(&entry.trace_id)),
                ("span_id", Json::s(&entry.span_id)),
                ("status", Json::s(&entry.status)),
                ("message", Json::s(&entry.message)),
                ("fields", Json::Obj(field_map)),
            ];
            if let Some(ref tid) = entry.tenant_id {
                pairs.push(("tenant_id", Json::s(tid)));
            }
            if let Some(d) = entry.duration_ms {
                pairs.push(("duration_ms", Json::Float(d)));
            }
            if let Some(ref rr) = entry.recording_ref {
                pairs.push(("recording_ref", rr.to_json()));
            }
            out.push_str(&Json::obj(pairs).to_compact());
            out.push('\n');
        }
        out
    }

    /// Export Prometheus / OpenMetrics text exposition format.
    pub fn to_openmetrics(&self) -> String {
        let m = &self.metrics;
        let svc = esc_prom_label(&m.service);
        let ver = esc_prom_label(&m.version);
        let mut out = String::new();
        let _ = writeln!(out, "# HELP slime_requests_total Total requests observed in recording.");
        let _ = writeln!(out, "# TYPE slime_requests_total counter");
        let _ = writeln!(out, "slime_requests_total{{service=\"{svc}\",version=\"{ver}\"}} {}", m.requests_total);

        let _ = writeln!(out, "# HELP slime_request_errors_total Total failed requests observed.");
        let _ = writeln!(out, "# TYPE slime_request_errors_total counter");
        let _ = writeln!(out, "slime_request_errors_total{{service=\"{svc}\",version=\"{ver}\"}} {}", m.request_errors_total);

        let _ = writeln!(out, "# HELP slime_request_slow_total Total requests exceeding slow threshold.");
        let _ = writeln!(out, "# TYPE slime_request_slow_total counter");
        let _ = writeln!(out, "slime_request_slow_total{{service=\"{svc}\",version=\"{ver}\"}} {}", m.request_slow_total);

        let _ = writeln!(out, "# HELP slime_storage_delay_events_total Slow storage transaction events.");
        let _ = writeln!(out, "# TYPE slime_storage_delay_events_total counter");
        let _ = writeln!(out, "slime_storage_delay_events_total{{service=\"{svc}\"}} {}", m.storage_delay_events_total);

        let _ = writeln!(out, "# HELP slime_record_gap_events_total Recording gap events.");
        let _ = writeln!(out, "# TYPE slime_record_gap_events_total counter");
        let _ = writeln!(out, "slime_record_gap_events_total{{service=\"{svc}\"}} {}", m.record_gap_events_total);

        let _ = writeln!(out, "# HELP slime_tenant_label_overflow_total Tenant labels bucketed into _other.");
        let _ = writeln!(out, "# TYPE slime_tenant_label_overflow_total counter");
        let _ = writeln!(out, "slime_tenant_label_overflow_total{{service=\"{svc}\"}} {}", m.tenant_label_overflow_total);

        let _ = writeln!(out, "# HELP slime_request_duration_ms Request duration histogram in milliseconds.");
        let _ = writeln!(out, "# TYPE slime_request_duration_ms histogram");
        for (bound, count) in LATENCY_BUCKETS_MS.iter().zip(m.latency_bucket_counts.iter()) {
            let _ = writeln!(out, "slime_request_duration_ms_bucket{{service=\"{svc}\",le=\"{bound:.0}\"}} {count}");
        }
        let _ = writeln!(out, "slime_request_duration_ms_bucket{{service=\"{svc}\",le=\"+Inf\"}} {}", m.latency_count);
        let _ = writeln!(out, "slime_request_duration_ms_sum{{service=\"{svc}\"}} {:.3}", m.latency_ms_sum);
        let _ = writeln!(out, "slime_request_duration_ms_count{{service=\"{svc}\"}} {}", m.latency_count);

        let _ = writeln!(out, "# HELP slime_effect_calls_total Effect calls observed by operation.");
        let _ = writeln!(out, "# TYPE slime_effect_calls_total counter");
        for (eff, count) in &m.per_effect_total {
            let _ = writeln!(out, "slime_effect_calls_total{{service=\"{svc}\",effect=\"{}\"}} {count}", esc_prom_label(eff));
        }

        let _ = writeln!(out, "# HELP slime_effect_duration_ms_total Cumulative effect duration in ms.");
        let _ = writeln!(out, "# TYPE slime_effect_duration_ms_total counter");
        for (eff, sum) in &m.per_effect_duration_ms_sum {
            let _ = writeln!(out, "slime_effect_duration_ms_total{{service=\"{svc}\",effect=\"{}\"}} {sum:.3}", esc_prom_label(eff));
        }

        let _ = writeln!(out, "# HELP slime_tenant_requests_total Requests by bounded tenant label.");
        let _ = writeln!(out, "# TYPE slime_tenant_requests_total counter");
        for (tid, count) in &m.per_tenant_requests {
            let _ = writeln!(out, "slime_tenant_requests_total{{service=\"{svc}\",tenant=\"{}\"}} {count}", esc_prom_label(tid));
        }

        let _ = writeln!(out, "# HELP slime_tenant_errors_total Failed requests by bounded tenant label.");
        let _ = writeln!(out, "# TYPE slime_tenant_errors_total counter");
        for (tid, count) in &m.per_tenant_errors {
            let _ = writeln!(out, "slime_tenant_errors_total{{service=\"{svc}\",tenant=\"{}\"}} {count}", esc_prom_label(tid));
        }
        let _ = writeln!(out, "# EOF");
        out
    }

    /// Compact summary JSON describing derived telemetry counts and recording links.
    pub fn summary_json(&self) -> Json {
        Json::obj([
            ("service", Json::s(&self.service_name)),
            ("version", Json::s(&self.service_version)),
            ("recording_path", Json::s(&self.recording_path)),
            ("archive_complete", Json::Bool(self.archive_complete)),
            ("requests_total", Json::Uint(self.metrics.requests_total)),
            ("request_errors_total", Json::Uint(self.metrics.request_errors_total)),
            ("request_slow_total", Json::Uint(self.metrics.request_slow_total)),
            ("spans_total", Json::Uint(self.spans.len() as u64)),
            ("logs_total", Json::Uint(self.logs.len() as u64)),
            (
                "redacted_keys",
                Json::Arr(self.redacted_keys.iter().map(Json::s).collect()),
            ),
            (
                "failed_or_slow_refs",
                Json::Arr(self.failed_or_slow_refs.iter().map(RecordingRef::to_json).collect()),
            ),
        ])
    }
}

/// Finding from checking tenant isolation across exported telemetry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrossTenantLeak {
    pub record_tenant: String,
    pub leaked_tenant: String,
    pub surface: String,
    pub request_id: String,
}

/// Result of verifying zero secret leakage and tenant isolation across telemetry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsolationReport {
    pub ok: bool,
    pub secret_findings: Vec<LeakFinding>,
    pub cross_tenant_leaks: Vec<CrossTenantLeak>,
}

impl IsolationReport {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("ok", Json::Bool(self.ok)),
            ("secret_leak_count", Json::Uint(self.secret_findings.len() as u64)),
            ("cross_tenant_leak_count", Json::Uint(self.cross_tenant_leaks.len() as u64)),
            (
                "secret_leaks",
                Json::Arr(
                    self.secret_findings
                        .iter()
                        .map(|f| {
                            Json::obj([
                                ("label", Json::s(&f.label)),
                                ("encoding", Json::s(format!("{:?}", f.encoding))),
                                ("container_path", Json::s(&f.container_path)),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "cross_tenant_leaks",
                Json::Arr(
                    self.cross_tenant_leaks
                        .iter()
                        .map(|l| {
                            Json::obj([
                                ("record_tenant", Json::s(&l.record_tenant)),
                                ("leaked_tenant", Json::s(&l.leaked_tenant)),
                                ("surface", Json::s(&l.surface)),
                                ("request_id", Json::s(&l.request_id)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }
}

fn check_encoded_canaries(
    blob: &[u8],
    owner: Option<&str>,
    surface: &str,
    request_id: &str,
    tenant_canaries: &[(String, String)],
    out: &mut Vec<CrossTenantLeak>,
) {
    for (canary_tenant, canary) in tenant_canaries {
        if canary.is_empty() || owner == Some(canary_tenant.as_str()) {
            continue;
        }
        let planted = [PlantedValue::text(canary_tenant.clone(), canary.clone())];
        if !scan_bytes_for_leaks(blob, &planted).is_empty() {
            out.push(CrossTenantLeak {
                record_tenant: owner.unwrap_or("<untagged>").to_owned(),
                leaked_tenant: canary_tenant.clone(),
                surface: surface.to_owned(),
                request_id: request_id.to_owned(),
            });
        }
    }
}

/// Verify zero sensitive values across all exported telemetry surfaces and
/// zero cross-tenant canary contamination across spans, logs, metrics, and summaries.
pub fn verify_telemetry_isolation(
    telemetry: &DerivedTelemetry,
    tenant_canaries: &[(String, String)],
    secrets: &[String],
) -> IsolationReport {
    let planted_secrets: Vec<PlantedValue> = secrets
        .iter()
        .enumerate()
        .map(|(i, s)| PlantedValue::secret(format!("secret_{i}"), s.as_bytes().to_vec()))
        .collect();
    let otlp_text = telemetry.to_otlp_json();
    let metrics_text = telemetry.to_openmetrics();
    let logs_text = telemetry.to_structured_logs_jsonl();
    let chrome_text = telemetry.to_chrome_trace_json();
    let summary_text = telemetry.summary_json().to_compact();

    let mut secret_findings = Vec::new();
    if !planted_secrets.is_empty() {
        for (surface, text) in [
            ("otlp_json", &otlp_text),
            ("openmetrics", &metrics_text),
            ("logs_jsonl", &logs_text),
            ("chrome_trace", &chrome_text),
            ("summary_json", &summary_text),
        ] {
            for mut finding in scan_bytes_for_leaks(text.as_bytes(), &planted_secrets) {
                finding.container_path = format!("{surface}:{}", finding.container_path);
                secret_findings.push(finding);
            }
        }
    }

    let mut cross_tenant_leaks = Vec::new();
    for (idx, sp) in telemetry.spans.iter().enumerate() {
        let owner = telemetry
            .span_raw_tenants
            .get(idx)
            .and_then(Option::as_deref)
            .or(sp.tenant_id.as_deref());
        let blob = format!("{} {} {:?}", sp.name, sp.request_id, sp.attributes);
        check_encoded_canaries(
            blob.as_bytes(),
            owner,
            "span",
            &sp.request_id,
            tenant_canaries,
            &mut cross_tenant_leaks,
        );
    }
    for (idx, log) in telemetry.logs.iter().enumerate() {
        let owner = telemetry
            .log_raw_tenants
            .get(idx)
            .and_then(Option::as_deref)
            .or(log.tenant_id.as_deref());
        let blob = format!("{} {} {:?}", log.message, log.request_id, log.fields);
        check_encoded_canaries(
            blob.as_bytes(),
            owner,
            "log",
            &log.request_id,
            tenant_canaries,
            &mut cross_tenant_leaks,
        );
    }
    check_encoded_canaries(
        metrics_text.as_bytes(),
        None,
        "openmetrics",
        "",
        tenant_canaries,
        &mut cross_tenant_leaks,
    );
    check_encoded_canaries(
        summary_text.as_bytes(),
        None,
        "summary_json",
        "",
        tenant_canaries,
        &mut cross_tenant_leaks,
    );

    IsolationReport {
        ok: secret_findings.is_empty() && cross_tenant_leaks.is_empty(),
        secret_findings,
        cross_tenant_leaks,
    }
}

fn otlp_attr_str(span: &Json, target_key: &str) -> Option<String> {
    let attrs = span.get("attributes")?.as_arr()?;
    for item in attrs {
        if item.get("key").and_then(Json::as_str) == Some(target_key) {
            return item
                .get("value")
                .and_then(|v| v.get("stringValue"))
                .and_then(Json::as_str)
                .map(str::to_owned);
        }
    }
    None
}

fn json_owner_tenant(obj: &Json) -> Option<String> {
    extract_str_field(obj, &["tenant_id", "tenant"])
        .or_else(|| obj.get("fields").and_then(|f| extract_str_field(f, &["slime.tenant_id", "tenant_id", "tenant"])))
        .or_else(|| obj.get("args").and_then(|a| extract_str_field(a, &["slime.tenant_id", "tenant_id", "tenant"])))
        .or_else(|| otlp_attr_str(obj, "slime.tenant_id"))
}

/// Scan arbitrary raw telemetry text bytes (OTLP JSON, Chrome trace JSON, JSONL logs,
/// or OpenMetrics text) for leaked secrets and cross-tenant canary contamination.
pub fn scan_raw_telemetry_bytes(
    data: &[u8],
    secrets: &[String],
    tenant_canaries: &[(String, String)],
) -> IsolationReport {
    let planted: Vec<PlantedValue> = secrets
        .iter()
        .enumerate()
        .map(|(i, s)| PlantedValue::secret(format!("secret_{i}"), s.as_bytes().to_vec()))
        .collect();
    let secret_findings = if planted.is_empty() {
        Vec::new()
    } else {
        scan_bytes_for_leaks(data, &planted)
    };
    let mut cross_tenant_leaks = Vec::new();
    let text = String::from_utf8_lossy(data);
    let trimmed_doc = text.trim();

    if let Ok(doc) = crate::mini_json::parse(trimmed_doc) {
        if let Some(resource_spans) = doc.get("resourceSpans").and_then(Json::as_arr) {
            for rs in resource_spans {
                if let Some(scopes) = rs.get("scopeSpans").and_then(Json::as_arr) {
                    for sc in scopes {
                        if let Some(spans) = sc.get("spans").and_then(Json::as_arr) {
                            for sp in spans {
                                let owner = json_owner_tenant(sp);
                                let req_id = otlp_attr_str(sp, "slime.request_id")
                                    .or_else(|| extract_str_field(sp, &["name"]))
                                    .unwrap_or_default();
                                check_encoded_canaries(
                                    sp.to_compact().as_bytes(),
                                    owner.as_deref(),
                                    "otlp_span",
                                    &req_id,
                                    tenant_canaries,
                                    &mut cross_tenant_leaks,
                                );
                            }
                        }
                    }
                }
            }
            return IsolationReport {
                ok: secret_findings.is_empty() && cross_tenant_leaks.is_empty(),
                secret_findings,
                cross_tenant_leaks,
            };
        }
        if let Some(events) = doc.get("traceEvents").and_then(Json::as_arr) {
            for ev in events {
                let owner = json_owner_tenant(ev);
                let req_id = ev
                    .get("args")
                    .and_then(|a| extract_str_field(a, &["slime.request_id"]))
                    .or_else(|| extract_str_field(ev, &["name"]))
                    .unwrap_or_default();
                check_encoded_canaries(
                    ev.to_compact().as_bytes(),
                    owner.as_deref(),
                    "chrome_event",
                    &req_id,
                    tenant_canaries,
                    &mut cross_tenant_leaks,
                );
            }
            return IsolationReport {
                ok: secret_findings.is_empty() && cross_tenant_leaks.is_empty(),
                secret_findings,
                cross_tenant_leaks,
            };
        }
    }

    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('{') {
            if let Ok(parsed) = crate::mini_json::parse(trimmed) {
                let owner = json_owner_tenant(&parsed);
                let req_id = extract_str_field(&parsed, &["request_id"])
                    .unwrap_or_else(|| format!("line_{}", idx + 1));
                check_encoded_canaries(
                    trimmed.as_bytes(),
                    owner.as_deref(),
                    "raw_jsonl",
                    &req_id,
                    tenant_canaries,
                    &mut cross_tenant_leaks,
                );
                continue;
            }
        }
        // OpenMetrics or plain text lines carry no tenant payload isolation exemption.
        let mut line_findings = Vec::new();
        check_encoded_canaries(
            trimmed.as_bytes(),
            None,
            "raw_text",
            &format!("line_{}", idx + 1),
            tenant_canaries,
            &mut line_findings,
        );
        cross_tenant_leaks.extend(line_findings);
    }
    IsolationReport {
        ok: secret_findings.is_empty() && cross_tenant_leaks.is_empty(),
        secret_findings,
        cross_tenant_leaks,
    }
}
