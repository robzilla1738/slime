//! Tamper-evident static package registry: content-addressed package storage,
//! an append-only public hash-chained log with signed checkpoints, package name
//! ownership, key revocation/transfer and easy offline mirrors.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::add::{parse_index_json, IndexEntry};
use crate::ed25519::{decode_hex_exact, ed25519_verify, encode_hex, verify_package_signature, Ed25519Keypair};
use crate::hash::{collect_slime_files, hash_package_dir, scan_package_safety, sha256_hex};
use crate::lockfile::LockedPackage;
use crate::manifest::Manifest;

/// Result of publishing one immutable package release into a registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedRelease {
    /// Package name.
    pub name: String,
    /// Package version.
    pub version: String,
    /// Package tree SHA-256 digest.
    pub sha256: String,
    /// Content-addressed directory holding the immutable package files.
    pub content_path: PathBuf,
    /// Public log sequence of the release entry.
    pub log_seq: u64,
    /// Public log checkpoint head hash after publishing.
    pub log_hash: String,
    /// Public log signing key.
    pub log_pubkey: String,
}

/// Verified public log summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryLogStatus {
    /// Number of entries in the append-only log.
    pub seq: u64,
    /// Checkpoint hash of the final entry.
    pub head_hash: String,
    /// Signing public key of the log checkpoint.
    pub log_pubkey: String,
    /// Number of verified releases.
    pub releases: usize,
    /// Current owner public key for every package name.
    pub owners: BTreeMap<String, String>,
    /// Versions yanked via signed public-log entries.
    pub yanked: BTreeSet<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RegistryPin {
    pub(crate) seq: u64,
    pub(crate) hash: String,
    pub(crate) log_pubkey: String,
    pub(crate) owner_pubkey: String,
    pub(crate) yanked: bool,
}

#[derive(Clone, Debug, Default)]
struct LogEntry {
    seq: u64,
    prev: String,
    kind: String,
    name: String,
    version: Option<String>,
    sha256: Option<String>,
    native_inputs_sha256: Option<String>,
    path: Option<String>,
    ed25519_pubkey: Option<String>,
    ed25519_sig: Option<String>,
}

struct VerifiedLog {
    status: RegistryLogStatus,
    hashes: Vec<String>,
    entries: Vec<LogEntry>,
    revoked: BTreeSet<(String, String)>,
    yanked: BTreeSet<(String, String)>,
}

pub(crate) fn is_hardened_registry(registry: &Path) -> bool {
    registry_marker_path(registry).exists()
        || log_entries_path(registry).exists()
        || log_checkpoint_path(registry).exists()
}

/// Canonical lowercase registry package name policy.
pub(crate) fn validate_registry_name(name: &str) -> Result<(), String> {
    if !crate::manifest::is_valid_pkg_ident(name) {
        return Err(format!("invalid package name `{name}`"));
    }
    if name != name.to_ascii_lowercase() {
        return Err(format!(
            "registry package name `{name}` must be canonical lowercase (look-alike names are rejected)"
        ));
    }
    if name.starts_with('_') || name.ends_with('_') || name.contains("__") {
        return Err(format!(
            "registry package name `{name}` has ambiguous underscores (look-alike names are rejected)"
        ));
    }
    Ok(())
}

fn normalized_name(name: &str) -> String {
    let folded: String = name
        .chars()
        .filter(|c| *c != '_')
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            '1' | 'l' => 'i',
            '0' => 'o',
            other => other,
        })
        .collect();
    folded.replace("rn", "m").replace("vv", "w")
}

fn check_lookalike_name(registry: &Path, name: &str) -> Result<(), String> {
    validate_registry_name(name)?;
    let normalized = normalized_name(name);
    let index = registry.join("index");
    if let Ok(entries) = fs::read_dir(&index) {
        for entry in entries.flatten() {
            let file = entry.file_name();
            let Some(file) = file.to_str() else { continue };
            let Some(stem) = file.strip_suffix(".json") else { continue };
            if stem != name && normalized_name(stem) == normalized {
                return Err(format!(
                    "look-alike package name `{name}` collides with existing registry name `{stem}`"
                ));
            }
        }
    }
    Ok(())
}

fn index_path(registry: &Path, name: &str) -> PathBuf {
    registry.join("index").join(format!("{name}.json"))
}

fn log_entries_path(registry: &Path) -> PathBuf {
    registry.join("log").join("entries.jsonl")
}

fn log_checkpoint_path(registry: &Path) -> PathBuf {
    registry.join("log").join("checkpoint.json")
}

fn registry_marker_path(registry: &Path) -> PathBuf {
    registry.join("registry.json")
}

fn render_entry(entry: &LogEntry) -> String {
    let mut fields = vec![
        ("seq", entry.seq.to_string()),
        ("prev", entry.prev.clone()),
        ("kind", entry.kind.clone()),
        ("name", entry.name.clone()),
    ];
    if let Some(version) = &entry.version {
        fields.push(("version", version.clone()));
    }
    if let Some(sha256) = &entry.sha256 {
        fields.push(("sha256", sha256.clone()));
    }
    if let Some(native_sha) = &entry.native_inputs_sha256 {
        fields.push(("native_inputs_sha256", native_sha.clone()));
    }
    if let Some(path) = &entry.path {
        fields.push(("path", path.clone()));
    }
    if let Some(pk) = &entry.ed25519_pubkey {
        fields.push(("ed25519_pubkey", pk.clone()));
    }
    if let Some(sig) = &entry.ed25519_sig {
        fields.push(("ed25519_sig", sig.clone()));
    }
    let mut out = String::from("{");
    for (i, (key, value)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("\"{}\":", json_escape(key)));
        if *key == "seq" {
            out.push_str(value);
        } else {
            out.push('"');
            out.push_str(&json_escape(value));
            out.push('"');
        }
    }
    out.push('}');
    out
}

fn render_checkpoint(seq: u64, head_hash: &str, log_pubkey: &str, sig: &str) -> String {
    format!(
        "{{\"seq\":{seq},\"head_hash\":\"{}\",\"log_pubkey\":\"{}\",\"ed25519_sig\":\"{}\"}}",
        json_escape(head_hash),
        json_escape(log_pubkey),
        json_escape(sig)
    )
}

fn render_marker(format: &str, seq: u64, head_hash: &str, log_pubkey: &str) -> String {
    format!(
        "{{\"format\":\"{}\",\"seq\":{seq},\"head_hash\":\"{}\",\"log_pubkey\":\"{}\"}}",
        json_escape(format),
        json_escape(head_hash),
        json_escape(log_pubkey)
    )
}

fn render_index(name: &str, entries: &[IndexEntry]) -> String {
    let mut out = format!("{{\"name\":\"{}\",\"versions\":[", json_escape(name));
    for (i, entry) in entries.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let native_field = match &entry.native_inputs_sha256 {
            Some(nat) => format!(",\"native_inputs_sha256\":\"{}\"", json_escape(nat)),
            None => String::new(),
        };
        out.push_str(&format!(
            "{{\"version\":\"{}\",\"path\":\"{}\",\"sha256\":\"{}\",\"ed25519_pubkey\":\"{}\",\"ed25519_sig\":\"{}\"{native_field}}}",
            json_escape(&entry.version),
            json_escape(&entry.path),
            json_escape(&entry.sha256),
            json_escape(&entry.ed25519_pubkey),
            json_escape(&entry.ed25519_sig)
        ));
    }
    out.push_str("]}");
    out
}

pub(crate) fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn parse_flat_json(input: &str) -> Result<BTreeMap<String, String>, String> {
    let value = parse_json_value(input)?;
    let JsonValue::Object(map) = value else {
        return Err("expected flat JSON object".to_owned());
    };
    out_strings(map)
}

fn out_strings(map: BTreeMap<String, JsonValue>) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for (k, v) in map {
        match v {
            JsonValue::String(s) => {
                out.insert(k, s);
            }
            JsonValue::Number(n) => {
                out.insert(k, n);
            }
            _ => return Err(format!("unsupported nested value for `{k}` in flat JSON")),
        }
    }
    Ok(out)
}

#[allow(dead_code)]
pub(crate) enum JsonValue {
    String(String),
    Number(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
    Bool,
    Null,
}

/// Maximum allowed nesting depth for JSON arrays and objects in package/registry metadata.
pub(crate) const MAX_JSON_DEPTH: usize = 64;

pub(crate) fn parse_json_value(input: &str) -> Result<JsonValue, String> {
    let mut cur = input.trim();
    let value = parse_json_inner(&mut cur, 0)?;
    if !cur.trim().is_empty() {
        return Err("trailing characters in JSON".to_owned());
    }
    Ok(value)
}

fn parse_json_inner(s: &mut &str, depth: usize) -> Result<JsonValue, String> {
    if depth > MAX_JSON_DEPTH {
        return Err(format!("JSON nesting depth exceeds limit ({MAX_JSON_DEPTH})"));
    }
    *s = s.trim_start();
    let first = s
        .as_bytes()
        .first()
        .copied()
        .ok_or_else(|| "unexpected EOF in JSON".to_owned())?;
    match first {
        b'"' => Ok(JsonValue::String(parse_json_str(s)?)),
        b'[' => {
            *s = &s[1..];
            let mut items = Vec::new();
            loop {
                *s = s.trim_start();
                if let Some(rest) = s.strip_prefix(']') {
                    *s = rest;
                    return Ok(JsonValue::Array(items));
                }
                items.push(parse_json_inner(s, depth + 1)?);
                *s = s.trim_start();
                if let Some(rest) = s.strip_prefix(',') {
                    *s = rest;
                } else if let Some(rest) = s.strip_prefix(']') {
                    *s = rest;
                    return Ok(JsonValue::Array(items));
                } else {
                    return Err("expected `,` or `]` in JSON array".to_owned());
                }
            }
        }
        b'{' => {
            *s = &s[1..];
            let mut map = BTreeMap::new();
            loop {
                *s = s.trim_start();
                if let Some(rest) = s.strip_prefix('}') {
                    *s = rest;
                    return Ok(JsonValue::Object(map));
                }
                let key = parse_json_str(s)?;
                if map.contains_key(&key) {
                    return Err(format!("duplicate JSON key `{key}`"));
                }
                *s = s.trim_start();
                let Some(after_colon) = s.strip_prefix(':') else {
                    return Err("expected `:` in JSON object".to_owned());
                };
                *s = after_colon;
                let val = parse_json_inner(s, depth + 1)?;
                map.insert(key, val);
                *s = s.trim_start();
                if let Some(rest) = s.strip_prefix(',') {
                    *s = rest;
                } else if let Some(rest) = s.strip_prefix('}') {
                    *s = rest;
                    return Ok(JsonValue::Object(map));
                } else {
                    return Err("expected `,` or `}` in JSON object".to_owned());
                }
            }
        }
        _ => {
            let end = s
                .find([',', ']', '}', ' ', '\t', '\r', '\n'])
                .unwrap_or(s.len());
            let token = &s[..end];
            *s = &s[end..];
            match token {
                "true" | "false" => Ok(JsonValue::Bool),
                "null" => Ok(JsonValue::Null),
                other => {
                    if !is_valid_json_number(other) {
                        return Err(format!("invalid JSON token `{other}`"));
                    }
                    Ok(JsonValue::Number(other.to_owned()))
                }
            }
        }
    }
}

/// Strict RFC 8259 JSON number validation (rejects `+5`, `01`, `.5`, `1.`, `NaN`, etc.).
fn is_valid_json_number(tok: &str) -> bool {
    let b = tok.as_bytes();
    if b.is_empty() {
        return false;
    }
    let mut i = 0;
    if b[i] == b'-' {
        i += 1;
        if i >= b.len() {
            return false;
        }
    }
    if b[i] == b'0' {
        i += 1;
    } else if b[i].is_ascii_digit() {
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    } else {
        return false;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return false;
        }
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == b.len()
}

fn parse_json_str(s: &mut &str) -> Result<String, String> {
    let Some(rest) = s.strip_prefix('"') else {
        return Err("expected JSON string".to_owned());
    };
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((i, ch)) = chars.next() {
        match ch {
            '"' => {
                *s = &rest[i + 1..];
                return Ok(out);
            }
            '\\' => match chars.next() {
                Some((_, '"')) => out.push('"'),
                Some((_, '\\')) => out.push('\\'),
                Some((_, '/')) => out.push('/'),
                Some((_, 'n')) => out.push('\n'),
                Some((_, 'r')) => out.push('\r'),
                Some((_, 't')) => out.push('\t'),
                Some((_, 'u')) => {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        let Some((_, h)) = chars.next() else {
                            return Err("truncated unicode escape".to_owned());
                        };
                        hex.push(h);
                    }
                    let code = u32::from_str_radix(&hex, 16)
                        .map_err(|_| "invalid unicode escape".to_owned())?;
                    let ch = char::from_u32(code)
                        .ok_or_else(|| "invalid unicode scalar".to_owned())?;
                    out.push(ch);
                }
                _ => return Err("unsupported JSON escape".to_owned()),
            },
            c => out.push(c),
        }
    }
    Err("unterminated JSON string".to_owned())
}

fn parse_entry(line: &str) -> Result<LogEntry, String> {
    let map = parse_flat_json(line)?;
    let req = |key: &str| -> Result<String, String> {
        map.get(key)
            .cloned()
            .ok_or_else(|| format!("log entry missing `{key}`"))
    };
    let seq: u64 = req("seq")?
        .parse()
        .map_err(|_| "log entry `seq` is not a number".to_owned())?;
    Ok(LogEntry {
        seq,
        prev: req("prev")?,
        kind: req("kind")?,
        name: req("name")?,
        version: map.get("version").cloned(),
        sha256: map.get("sha256").cloned(),
        native_inputs_sha256: map.get("native_inputs_sha256").cloned(),
        path: map.get("path").cloned(),
        ed25519_pubkey: map.get("ed25519_pubkey").cloned(),
        ed25519_sig: map.get("ed25519_sig").cloned(),
    })
}

fn checkpoint_message(seq: u64, head_hash: &str, log_pubkey: &str) -> Vec<u8> {
    format!("slime-registry-log-v1\n{seq}\n{head_hash}\n{log_pubkey}").into_bytes()
}

fn owner_change_message(name: &str, old_pk: &str, new_pk: &str, seq: u64) -> Vec<u8> {
    format!("slime-registry-owner-change-v1\n{name}\n{old_pk}\n{new_pk}\n{seq}").into_bytes()
}

fn yank_message(name: &str, version: &str, seq: u64) -> Vec<u8> {
    format!("slime-registry-yank-v1\n{name}\n{version}\n{seq}").into_bytes()
}

pub(crate) fn native_package_signature_message(
    name: &str,
    version: &str,
    sha256_hex: &str,
    native_sha256_hex: &str,
) -> Vec<u8> {
    format!("slime-pkg-native-v1\n{name}\n{version}\n{sha256_hex}\n{native_sha256_hex}").into_bytes()
}

/// Verifies a release signature over either pure package bytes (`slime-pkg-sig-v1`)
/// or package + native inputs (`slime-pkg-native-v1` when `native_sha256_hex` is `Some`).
pub(crate) fn verify_package_release_signature(
    pubkey_hex: &str,
    name: &str,
    version: &str,
    sha256_hex: &str,
    native_sha256_hex: Option<&str>,
    sig_hex: &str,
) -> Result<(), String> {
    if name.chars().any(char::is_control)
        || version.chars().any(char::is_control)
        || sha256_hex.chars().any(char::is_control)
        || native_sha256_hex.is_some_and(|n| n.chars().any(char::is_control))
    {
        return Err(format!(
            "invalid control character in release signature metadata for `{name}@{version}`"
        ));
    }
    match native_sha256_hex {
        None => verify_package_signature(pubkey_hex, name, version, sha256_hex, sig_hex),
        Some(nat_sha) => {
            let pk = decode_hex_exact::<32>(pubkey_hex)
                .map_err(|e| format!("invalid Ed25519 public key for `{name}@{version}`: {e}"))?;
            let sig = decode_hex_exact::<64>(sig_hex)
                .map_err(|e| format!("invalid Ed25519 signature for `{name}@{version}`: {e}"))?;
            let msg = native_package_signature_message(name, version, sha256_hex, nat_sha);
            if ed25519_verify(&pk, &msg, &sig) {
                Ok(())
            } else {
                Err(format!(
                    "Ed25519 signature verification failed for `{name}@{version}` (digest `{sha256_hex}`, native `{nat_sha}`)"
                ))
            }
        }
    }
}

fn read_entries(registry: &Path) -> Result<Vec<(LogEntry, String, String)>, String> {
    let path = log_entries_path(registry);
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read registry public log {}: {e}", path.display()))?;
    let mut out = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let entry = parse_entry(line)?;
        let hash = sha256_hex(line.as_bytes());
        out.push((entry, line.to_owned(), hash));
    }
    Ok(out)
}

fn verify_log_internal(registry: &Path) -> Result<VerifiedLog, String> {
    let marker_path = registry_marker_path(registry);
    let marker_text = fs::read_to_string(&marker_path)
        .map_err(|e| format!("registry is missing signed registry.json: {e}"))?;
    let marker = parse_flat_json(&marker_text)?;
    if marker.get("format").map(String::as_str) != Some("slime-registry-v1") {
        return Err("unsupported registry format marker".to_owned());
    }
    let marker_seq: u64 = marker
        .get("seq")
        .ok_or("registry.json missing `seq`")?
        .parse()
        .map_err(|_| "registry.json `seq` is not a number".to_owned())?;
    let marker_hash = marker
        .get("head_hash")
        .ok_or("registry.json missing `head_hash`")?
        .clone();
    let marker_key = marker
        .get("log_pubkey")
        .ok_or("registry.json missing `log_pubkey`")?
        .clone();

    let raw = read_entries(registry)?;
    let mut revoked: BTreeSet<(String, String)> = BTreeSet::new();
    let mut yanked: BTreeSet<(String, String)> = BTreeSet::new();
    let mut releases: BTreeMap<(String, String), LogEntry> = BTreeMap::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    let mut hashes = Vec::new();
    let mut entries = Vec::new();
    let mut prev = "0".repeat(64);
    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    let mut last_seq = 0u64;
    for (idx, (entry, line, hash)) in raw.into_iter().enumerate() {
        let expected_seq = idx as u64 + 1;
        if entry.seq != expected_seq {
            return Err(format!(
                "registry log sequence gap: expected {expected_seq}, found {}",
                entry.seq
            ));
        }
        if entry.prev != prev {
            return Err(format!(
                "registry log hash chain broken at sequence {}",
                entry.seq
            ));
        }
        let _ = line;
        match entry.kind.as_str() {
            "owner" => {
                validate_registry_name(&entry.name)?;
                let pk = entry
                    .ed25519_pubkey
                    .clone()
                    .ok_or("owner entry missing public key")?
                    .to_ascii_lowercase();
                decode_hex_exact::<32>(&pk)?;
                let norm = normalized_name(&entry.name);
                for existing in owners.keys() {
                    if existing != &entry.name && normalized_name(existing) == norm {
                        return Err(format!(
                            "look-alike package names `{existing}` and `{}` in registry log",
                            entry.name
                        ));
                    }
                }
                if owners.insert(entry.name.clone(), pk).is_some() {
                    return Err(format!(
                        "registry log claims owner twice for `{}`",
                        entry.name
                    ));
                }
                names.insert(entry.name.clone());
            }
            "owner_change" => {
                let old_pk = owners
                    .get(&entry.name)
                    .cloned()
                    .ok_or_else(|| format!("owner change for unowned package `{}`", entry.name))?;
                let new_pk = entry
                    .ed25519_pubkey
                    .clone()
                    .ok_or("owner change missing new public key")?
                    .to_ascii_lowercase();
                let sig = entry
                    .ed25519_sig
                    .clone()
                    .ok_or("owner change missing signature")?;
                let msg = owner_change_message(&entry.name, &old_pk, &new_pk, entry.seq);
                let old_key = decode_hex_exact::<32>(&old_pk)?;
                let sig_bytes = decode_hex_exact::<64>(&sig)?;
                if !ed25519_verify(&old_key, &msg, &sig_bytes) {
                    return Err(format!(
                        "owner change for `{}` is not signed by the previous owner key",
                        entry.name
                    ));
                }
                if revoked.contains(&(entry.name.clone(), old_pk)) {
                    return Err(format!(
                        "owner change for `{}` uses a revoked key",
                        entry.name
                    ));
                }
                decode_hex_exact::<32>(&new_pk)?;
                owners.insert(entry.name.clone(), new_pk);
            }
            "release" => {
                let version = entry
                    .version
                    .clone()
                    .ok_or("release entry missing version")?;
                let sha = entry
                    .sha256
                    .clone()
                    .ok_or("release entry missing sha256")?
                    .to_ascii_lowercase();
                let path = entry
                    .path
                    .clone()
                    .ok_or("release entry missing content path")?;
                let pk = entry
                    .ed25519_pubkey
                    .clone()
                    .ok_or("release entry missing public key")?
                    .to_ascii_lowercase();
                let sig = entry
                    .ed25519_sig
                    .clone()
                    .ok_or("release entry missing signature")?;
                if owners.get(&entry.name) != Some(&pk) {
                    return Err(format!(
                        "registry release `{}@{version}` is signed by `{pk}`, which is not the owner",
                        entry.name
                    ));
                }
                if revoked.contains(&(entry.name.clone(), pk.clone())) {
                    return Err(format!(
                        "registry release `{}@{version}` uses revoked key `{pk}`",
                        entry.name
                    ));
                }
                if path != format!("content/sha256/{sha}") {
                    return Err(format!(
                        "registry release `{}@{version}` path is not content-addressed",
                        entry.name
                    ));
                }
                verify_package_release_signature(
                    &pk,
                    &entry.name,
                    &version,
                    &sha,
                    entry.native_inputs_sha256.as_deref(),
                    &sig,
                )?;
                let key = (entry.name.clone(), version);
                if releases.contains_key(&key) {
                    return Err(format!(
                        "registry log republishes deleted version `{}@{}`",
                        key.0, key.1
                    ));
                }
                releases.insert(key, entry.clone());
                names.insert(entry.name.clone());
            }
            "yank" => {
                let version = entry
                    .version
                    .clone()
                    .ok_or("yank entry missing version")?;
                let pk = entry
                    .ed25519_pubkey
                    .clone()
                    .ok_or("yank entry missing signer public key")?
                    .to_ascii_lowercase();
                let sig = entry
                    .ed25519_sig
                    .clone()
                    .ok_or("yank entry missing signature")?;
                let is_log_key = pk == marker_key.to_ascii_lowercase();
                let is_owner = owners.get(&entry.name) == Some(&pk)
                    && !revoked.contains(&(entry.name.clone(), pk.clone()));
                if !is_log_key && !is_owner {
                    return Err(format!(
                        "yank for `{}@{version}` is signed by `{pk}`, which is neither the current owner nor the registry log key",
                        entry.name
                    ));
                }
                if !releases.contains_key(&(entry.name.clone(), version.clone())) {
                    return Err(format!(
                        "yank for unknown release `{}@{version}`",
                        entry.name
                    ));
                }
                let signer = decode_hex_exact::<32>(&pk)?;
                let sig_bytes = decode_hex_exact::<64>(&sig)?;
                let msg = yank_message(&entry.name, &version, entry.seq);
                if !ed25519_verify(&signer, &msg, &sig_bytes) {
                    return Err(format!(
                        "yank signature verification failed for `{}@{version}`",
                        entry.name
                    ));
                }
                yanked.insert((entry.name.clone(), version));
                names.insert(entry.name.clone());
            }
            "revoke_key" => {
                let pk = entry
                    .ed25519_pubkey
                    .clone()
                    .ok_or("revoke entry missing public key")?
                    .to_ascii_lowercase();
                decode_hex_exact::<32>(&pk)?;
                revoked.insert((entry.name.clone(), pk));
                names.insert(entry.name.clone());
            }
            other => return Err(format!("unknown registry log entry kind `{other}`")),
        }
        prev = hash.clone();
        hashes.push(hash);
        entries.push(entry);
        last_seq = expected_seq;
    }

    let checkpoint_text = fs::read_to_string(log_checkpoint_path(registry)).map_err(|e| {
        format!(
            "registry is missing signed log checkpoint {}: {e}",
            log_checkpoint_path(registry).display()
        )
    })?;
    let checkpoint = parse_flat_json(&checkpoint_text)?;
    let cp_seq: u64 = checkpoint
        .get("seq")
        .ok_or("log checkpoint missing `seq`")?
        .parse()
        .map_err(|_| "log checkpoint `seq` is not a number".to_owned())?;
    let cp_hash = checkpoint
        .get("head_hash")
        .ok_or("log checkpoint missing `head_hash`")?
        .clone();
    let cp_key = checkpoint
        .get("log_pubkey")
        .ok_or("log checkpoint missing `log_pubkey`")?
        .clone();
    let cp_sig = checkpoint
        .get("ed25519_sig")
        .ok_or("log checkpoint missing signature")?
        .clone();
    if cp_seq != last_seq || cp_hash != prev {
        return Err(format!(
            "registry log checkpoint does not match log head (checkpoint seq {cp_seq}, log seq {last_seq})"
        ));
    }
    if cp_key != marker_key || marker_seq != cp_seq || marker_hash != cp_hash {
        return Err("registry.json disagrees with the signed log checkpoint".to_owned());
    }
    let log_key = decode_hex_exact::<32>(&cp_key)?;
    let sig = decode_hex_exact::<64>(&cp_sig)?;
    if !ed25519_verify(
        &log_key,
        &checkpoint_message(cp_seq, &cp_hash, &cp_key),
        &sig,
    ) {
        return Err("registry log checkpoint signature verification failed".to_owned());
    }

    // Every index entry must exactly match the logged releases, and every
    // logged release must still be present (deleted versions stay blocked).
    let index_dir = registry.join("index");
    let mut index_names: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&index_dir) {
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot read registry index: {e}"))?;
            let file = entry.file_name();
            let Some(file) = file.to_str() else { continue };
            if let Some(stem) = file.strip_suffix(".yanked") {
                let Some((pkg_name, ver)) = stem.split_once('@') else {
                    return Err(format!("malformed `.yanked` marker `{file}` in hardened registry"));
                };
                if !yanked.contains(&(pkg_name.to_owned(), ver.to_owned())) {
                    return Err(format!(
                        "unsigned `.yanked` marker `{file}` is not backed by the signed public log"
                    ));
                }
                continue;
            }
            if !file.ends_with(".json") {
                return Err(format!("unexpected registry index file `{file}`"));
            }
            let name = file.trim_end_matches(".json").to_owned();
            validate_registry_name(&name)?;
            index_names.push(name);
        }
    }
    index_names.sort();
    let mut normalized: BTreeMap<String, String> = BTreeMap::new();
    for name in &index_names {
        if let Some(previous) = normalized.insert(normalized_name(name), name.clone()) {
            if &previous != name {
                return Err(format!(
                    "look-alike package names `{previous}` and `{name}` in registry index"
                ));
            }
        }
    }
    let mut index_versions: BTreeMap<String, Vec<IndexEntry>> = BTreeMap::new();
    for name in &index_names {
        let path = index_path(registry, name);
        let text = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read registry index {}: {e}", path.display()))?;
        let entries = parse_index_json(&text)?;
        let mut seen_versions = BTreeSet::new();
        for entry in &entries {
            if !seen_versions.insert(entry.version.clone()) {
                return Err(format!(
                    "registry index `{name}` duplicates version `{}`",
                    entry.version
                ));
            }
            let Some(logged) = releases.get(&(name.clone(), entry.version.clone())) else {
                return Err(format!(
                    "registry index `{name}` has version `{}` not present in the public log",
                    entry.version
                ));
            };
            if entry.sha256.to_ascii_lowercase() != logged.sha256.clone().unwrap_or_default()
                || entry.native_inputs_sha256.as_deref().map(str::to_ascii_lowercase)
                    != logged.native_inputs_sha256.as_deref().map(str::to_ascii_lowercase)
                || entry.ed25519_pubkey.to_ascii_lowercase()
                    != logged.ed25519_pubkey.clone().unwrap_or_default()
                || entry.ed25519_sig.to_ascii_lowercase()
                    != logged.ed25519_sig.clone().unwrap_or_default()
                || entry.path != logged.path.clone().unwrap_or_default()
            {
                return Err(format!(
                    "registry index `{name}@{}` changed since it was written to the public log",
                    entry.version
                ));
            }
        }
        index_versions.insert(name.clone(), entries);
    }
    for ((name, version), logged) in &releases {
        let Some(entries) = index_versions.get(name) else {
            return Err(format!(
                "registry index for `{name}` is missing (rolled back or deleted)"
            ));
        };
        if !entries.iter().any(|entry| &entry.version == version) {
            return Err(format!(
                "registry index for `{name}` is missing logged release `{version}` (rolled back index)"
            ));
        }
        let _ = logged;
    }
    // Content-addressed package storage must match both path digest and bytes.
    for ((name, version), logged) in &releases {
        let sha = logged.sha256.clone().unwrap_or_default();
        let content = registry.join("content/sha256").join(&sha);
        if !content.is_dir() {
            return Err(format!(
                "registry content for `{name}@{version}` is missing at `{}`",
                content.display()
            ));
        }
        let digest = hash_package_dir(&content)?;
        if digest != sha {
            return Err(format!(
                "registry content for `{name}@{version}` changed: expected `{sha}`, found `{digest}`"
            ));
        }
        let safety = scan_package_safety(&content)?;
        if !safety.install_actions.is_empty() {
            return Err(format!(
                "registry content for `{name}@{version}` contains forbidden install action: [{}]",
                safety.install_actions.join(", ")
            ));
        }
        if !safety.symlinks.is_empty() {
            return Err(format!(
                "registry content for `{name}@{version}` contains forbidden symlink: [{}]",
                safety.symlinks.join(", ")
            ));
        }
        let actual_native = crate::hash::native_inputs_digest(&safety.native_inputs);
        let expected_native = logged
            .native_inputs_sha256
            .as_deref()
            .map(str::to_ascii_lowercase);
        if actual_native != expected_native {
            return Err(format!(
                "registry content native inputs for `{name}@{version}` changed: expected {expected_native:?}, found {actual_native:?}"
            ));
        }
        if !safety.native_inputs.is_empty() {
            let manifest = Manifest::load(&content.join("slime.toml"))?;
            if !manifest.package.as_ref().is_some_and(|m| m.trusted) {
                return Err(format!(
                    "registry content for `{name}@{version}` contains undeclared native inputs without `trusted = true`"
                ));
            }
        }
    }
    let _ = names;
    Ok(VerifiedLog {
        status: RegistryLogStatus {
            seq: cp_seq,
            head_hash: cp_hash,
            log_pubkey: cp_key,
            releases: releases.len(),
            owners,
            yanked: yanked.clone(),
        },
        hashes,
        entries,
        revoked,
        yanked,
    })
}

/// Verified registry release metadata exposed to the local catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RegistryReleaseInfo {
    pub(crate) version: String,
    pub(crate) sha256: String,
    pub(crate) native_inputs_sha256: Option<String>,
    pub(crate) signer_pubkey: String,
    pub(crate) log_seq: u64,
    pub(crate) yanked: bool,
    pub(crate) content_path: PathBuf,
}

/// Verified snapshot of a hardened local registry for catalog discovery.
#[derive(Clone, Debug)]
pub(crate) struct RegistryCatalogSnapshot {
    pub(crate) seq: u64,
    pub(crate) head_hash: String,
    pub(crate) log_pubkey: String,
    pub(crate) owners: BTreeMap<String, String>,
    pub(crate) revoked: BTreeSet<(String, String)>,
    pub(crate) yanked_count: usize,
    pub(crate) release_count: usize,
    pub(crate) releases: BTreeMap<String, Vec<RegistryReleaseInfo>>,
}

/// Verifies a hardened registry and extracts release, owner, yank, and revocation facts.
pub(crate) fn inspect_registry_catalog(registry: &Path) -> Result<RegistryCatalogSnapshot, String> {
    let verified = verify_log_internal(registry)?;
    let mut releases: BTreeMap<String, Vec<RegistryReleaseInfo>> = BTreeMap::new();
    let mut release_count = 0usize;
    for entry in &verified.entries {
        if entry.kind != "release" {
            continue;
        }
        let Some(version) = &entry.version else { continue };
        let Some(sha) = &entry.sha256 else { continue };
        let sha_lower = sha.to_ascii_lowercase();
        let signer = entry
            .ed25519_pubkey
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let yanked = verified
            .yanked
            .contains(&(entry.name.clone(), version.clone()));
        releases.entry(entry.name.clone()).or_default().push(RegistryReleaseInfo {
            version: version.clone(),
            sha256: sha_lower.clone(),
            native_inputs_sha256: entry
                .native_inputs_sha256
                .as_deref()
                .map(str::to_ascii_lowercase),
            signer_pubkey: signer,
            log_seq: entry.seq,
            yanked,
            content_path: registry.join("content/sha256").join(sha_lower),
        });
        release_count += 1;
    }
    for list in releases.values_mut() {
        list.sort_by(|a, b| {
            let av = a.version.parse::<semver::Version>().ok();
            let bv = b.version.parse::<semver::Version>().ok();
            av.cmp(&bv).then_with(|| a.version.cmp(&b.version))
        });
    }
    Ok(RegistryCatalogSnapshot {
        seq: verified.status.seq,
        head_hash: verified.status.head_hash,
        log_pubkey: verified.status.log_pubkey,
        owners: verified.status.owners,
        revoked: verified.revoked,
        yanked_count: verified.yanked.len(),
        release_count,
        releases,
    })
}

/// Verifies the registry public log, signed checkpoint, owners, index integrity,
/// look-alike name policy and content-addressed package storage.
pub fn verify_registry_log(registry: &Path) -> Result<RegistryLogStatus, String> {
    verify_log_internal(registry).map(|v| v.status)
}

fn write_checkpoint(registry: &Path, log_key: &Ed25519Keypair, seq: u64, head_hash: &str) -> Result<(), String> {
    let pk = log_key.public_key_hex();
    let sig = encode_hex(&log_key.sign(&checkpoint_message(seq, head_hash, &pk)));
    let dir = registry.join("log");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create registry log directory: {e}"))?;
    fs::write(log_checkpoint_path(registry), render_checkpoint(seq, head_hash, &pk, &sig))
        .map_err(|e| format!("cannot write registry checkpoint: {e}"))?;
    fs::write(
        registry_marker_path(registry),
        render_marker("slime-registry-v1", seq, head_hash, &pk),
    )
    .map_err(|e| format!("cannot write registry marker: {e}"))?;
    Ok(())
}

fn append_entries(
    registry: &Path,
    log_key: &Ed25519Keypair,
    mut new_entries: Vec<LogEntry>,
) -> Result<(u64, String), String> {
    let dir = registry.join("log");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create registry log directory: {e}"))?;
    let existing = if log_entries_path(registry).exists() {
        read_entries(registry)?
    } else {
        Vec::new()
    };
    let mut prev = existing
        .last()
        .map(|(_, _, hash)| hash.clone())
        .unwrap_or_else(|| "0".repeat(64));
    let mut seq = existing.len() as u64;
    let mut lines = String::new();
    for entry in &mut new_entries {
        seq += 1;
        entry.seq = seq;
        entry.prev = prev.clone();
        let line = render_entry(entry);
        let hash = sha256_hex(line.as_bytes());
        lines.push_str(&line);
        lines.push('\n');
        prev = hash;
    }
    if log_entries_path(registry).exists() {
        use std::io::Write as _;
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(log_entries_path(registry))
            .map_err(|e| format!("cannot open registry log for append: {e}"))?;
        file.write_all(lines.as_bytes())
            .map_err(|e| format!("cannot append registry log: {e}"))?;
    } else {
        fs::write(log_entries_path(registry), lines)
            .map_err(|e| format!("cannot write registry log: {e}"))?;
    }
    write_checkpoint(registry, log_key, seq, &prev)?;
    Ok((seq, prev))
}

fn copy_package_files(source: &Path, destination: &Path, manifest: &Manifest) -> Result<(), String> {
    let safety = scan_package_safety(source)?;
    let mut files = vec!["slime.toml".to_owned()];
    collect_slime_files(source, source, &mut files)?;
    for rel in safety.native_inputs.keys() {
        files.push(rel.clone());
    }
    files.sort();
    files.dedup();
    let entry = manifest
        .primary_entry(source)
        .ok_or("package has no entry file")?;
    if !files
        .iter()
        .any(|path| path.ends_with(".slime") && source.join(path) == entry)
    {
        return Err("entry must be a local .slime file in the package digest".into());
    }
    let parent = destination
        .parent()
        .ok_or_else(|| format!("invalid content destination `{}`", destination.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("cannot create content store: {e}"))?;
    let stage = parent.join(format!(
        ".stage-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let result = (|| -> Result<(), String> {
        fs::create_dir(&stage).map_err(|e| format!("cannot stage registry content: {e}"))?;
        for path in files {
            let to = stage.join(&path);
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("cannot stage {path}: {e}"))?;
            }
            fs::copy(source.join(&path), to).map_err(|e| format!("cannot copy {path}: {e}"))?;
        }
        fs::rename(&stage, destination).map_err(|e| format!("cannot publish content: {e}"))
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

fn load_index(registry: &Path, name: &str) -> Result<Vec<IndexEntry>, String> {
    let path = index_path(registry, name);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read registry index {}: {e}", path.display()))?;
    parse_index_json(&text)
}

fn write_index(registry: &Path, name: &str, mut entries: Vec<IndexEntry>) -> Result<(), String> {
    entries.sort_by(|a, b| {
        let av = a.version.parse::<semver::Version>().ok();
        let bv = b.version.parse::<semver::Version>().ok();
        av.cmp(&bv).then_with(|| a.version.cmp(&b.version))
    });
    let dir = registry.join("index");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create registry index: {e}"))?;
    fs::write(index_path(registry, name), render_index(name, &entries))
        .map_err(|e| format!("cannot write registry index for `{name}`: {e}"))
}

/// Publishes an immutable, signed, content-addressed package release to a registry
/// with an append-only public log and package ownership.
pub fn publish_registry_package(
    registry: &Path,
    package_dir: &Path,
    owner_key: &Ed25519Keypair,
    log_key: &Ed25519Keypair,
) -> Result<PublishedRelease, String> {
    let manifest = Manifest::load(&package_dir.join("slime.toml"))?;
    let meta = manifest
        .package
        .as_ref()
        .ok_or("registry publish expects a package, not a workspace")?;
    let name = meta.name.clone();
    validate_registry_name(&name)?;
    check_lookalike_name(registry, &name)?;
    let safety = scan_package_safety(package_dir)?;
    if !safety.install_actions.is_empty() {
        return Err(format!(
            "undeclared install action in `{name}`: [{}] (Slime installs are strictly passive)",
            safety.install_actions.join(", ")
        ));
    }
    if !safety.symlinks.is_empty() {
        return Err(format!(
            "symlink not permitted in `{name}`: [{}]",
            safety.symlinks.join(", ")
        ));
    }
    if !safety.native_inputs.is_empty() && !meta.trusted {
        let files: Vec<&str> = safety.native_inputs.keys().map(String::as_str).collect();
        return Err(format!(
            "undeclared native input in `{name}`: [{}] requires `trusted = true`",
            files.join(", ")
        ));
    }

    let digest = hash_package_dir(package_dir)?;
    let version = meta.version.to_string();
    let owner_pk = owner_key.public_key_hex();
    let log_pk = log_key.public_key_hex();

    let hardened = registry_marker_path(registry).exists() || log_entries_path(registry).exists();
    if !hardened {
        let index_empty = !registry.join("index").exists()
            || fs::read_dir(registry.join("index"))
                .map(|mut it| it.next().is_none())
                .unwrap_or(false);
        if !index_empty {
            return Err("registry already contains a legacy index without a public log".to_owned());
        }
    } else {
        let verified = verify_log_internal(registry)?;
        if verified.status.log_pubkey != log_pk {
            return Err(format!(
                "log signing key `{log_pk}` does not match registry log key `{}`",
                verified.status.log_pubkey
            ));
        }
        if let Some(current) = verified.status.owners.get(&name) {
            if current != &owner_pk {
                return Err(format!(
                    "package `{name}` is owned by `{current}`; key `{owner_pk}` cannot publish"
                ));
            }
        }
        // Reject revoked owner keys, deleted versions, and look-alike names in log.
        for entry in verified.entries.iter().rev() {
            if entry.kind == "revoke_key"
                && entry.name == name
                && entry.ed25519_pubkey.as_deref() == Some(owner_pk.as_str())
            {
                return Err(format!("owner key `{owner_pk}` is revoked for `{name}`"));
            }
            if entry.kind == "release"
                && entry.name == name
                && entry.version.as_deref() == Some(version.as_str())
            {
                return Err(format!(
                    "registry version `{name}@{version}` was already published and stays blocked"
                ));
            }
        }
        for existing in verified.status.owners.keys() {
            if existing != &name && normalized_name(existing) == normalized_name(&name) {
                return Err(format!(
                    "look-alike package name `{name}` collides with owned name `{existing}`"
                ));
            }
        }
    }

    let native_inputs_sha256 = crate::hash::native_inputs_digest(&safety.native_inputs);
    let content_rel = format!("content/sha256/{digest}");
    let content_dir = registry.join(&content_rel);
    if content_dir.exists() {
        let existing = hash_package_dir(&content_dir)?;
        let existing_native =
            crate::hash::native_inputs_digest(&scan_package_safety(&content_dir)?.native_inputs);
        if existing != digest || existing_native != native_inputs_sha256 {
            return Err(format!(
                "registry content store already holds different bytes or native inputs at `{content_rel}`"
            ));
        }
    } else {
        copy_package_files(package_dir, &content_dir, &manifest)?;
    }
    let staged = hash_package_dir(&content_dir)?;
    let staged_native =
        crate::hash::native_inputs_digest(&scan_package_safety(&content_dir)?.native_inputs);
    if staged != digest || staged_native != native_inputs_sha256 {
        return Err(format!(
            "registry content store digest mismatch for `{name}@{version}`"
        ));
    }

    let sig = match &native_inputs_sha256 {
        Some(nat_sha) => encode_hex(&owner_key.sign(&native_package_signature_message(
            &name, &version, &digest, nat_sha,
        ))),
        None => owner_key.sign_package(&name, &version, &digest),
    };
    let mut append = Vec::new();
    if !hardened || !verify_log_internal(registry)
        .map(|v| v.status.owners.contains_key(&name))
        .unwrap_or(false)
    {
        append.push(LogEntry {
            kind: "owner".to_owned(),
            name: name.clone(),
            ed25519_pubkey: Some(owner_pk.clone()),
            ..Default::default()
        });
    }
    append.push(LogEntry {
        kind: "release".to_owned(),
        name: name.clone(),
        version: Some(version.clone()),
        sha256: Some(digest.clone()),
        native_inputs_sha256: native_inputs_sha256.clone(),
        path: Some(content_rel.clone()),
        ed25519_pubkey: Some(owner_pk.clone()),
        ed25519_sig: Some(sig.clone()),
        ..Default::default()
    });
    let (release_seq, head_hash) = append_entries(registry, log_key, append)?;
    let mut index = load_index(registry, &name)?;
    index.push(IndexEntry {
        version: version.clone(),
        path: content_rel.clone(),
        sha256: digest.clone(),
        native_inputs_sha256,
        ed25519_pubkey: owner_pk.clone(),
        ed25519_sig: sig.clone(),
    });
    write_index(registry, &name, index)?;
    verify_log_internal(registry)?;
    Ok(PublishedRelease {
        name,
        version,
        sha256: digest,
        content_path: content_dir,
        log_seq: release_seq,
        log_hash: head_hash,
        log_pubkey: log_pk,
    })
}

/// Transfers package name ownership with a signature from the previous owner key.
pub fn transfer_registry_owner(
    registry: &Path,
    name: &str,
    old_key: &Ed25519Keypair,
    new_key: &Ed25519Keypair,
    log_key: &Ed25519Keypair,
) -> Result<u64, String> {
    let verified = verify_log_internal(registry)?;
    if verified.status.log_pubkey != log_key.public_key_hex() {
        return Err(format!(
            "log signing key `{}` does not match registry log key `{}`",
            log_key.public_key_hex(),
            verified.status.log_pubkey
        ));
    }
    let old_pk = old_key.public_key_hex();
    let new_pk = new_key.public_key_hex();
    if verified.status.owners.get(name) != Some(&old_pk) {
        return Err(format!(
            "key `{old_pk}` is not the current owner of `{name}`"
        ));
    }
    if verified.revoked.contains(&(name.to_owned(), old_pk.clone())) {
        return Err(format!("owner key `{old_pk}` is revoked for `{name}`"));
    }
    if verified.revoked.contains(&(name.to_owned(), new_pk.clone())) {
        return Err(format!("new owner key `{new_pk}` is revoked for `{name}`"));
    }
    let next_seq = verified.status.seq + 1;
    let sig = encode_hex(&old_key.sign(&owner_change_message(name, &old_pk, &new_pk, next_seq)));
    let entry = LogEntry {
        kind: "owner_change".to_owned(),
        name: name.to_owned(),
        ed25519_pubkey: Some(new_pk),
        ed25519_sig: Some(sig),
        ..Default::default()
    };
    let (seq, _) = append_entries(registry, log_key, vec![entry])?;
    verify_log_internal(registry)?;
    Ok(seq)
}

/// Records a signed yank in a hardened registry's append-only public log.
/// Deleting the convenience `.yanked` marker file cannot un-yank a logged version.
pub fn yank_registry_package(
    registry: &Path,
    name: &str,
    version: &semver::Version,
    signer_key: &Ed25519Keypair,
    log_key: &Ed25519Keypair,
) -> Result<u64, String> {
    validate_registry_name(name)?;
    let verified = verify_log_internal(registry)?;
    if verified.status.log_pubkey != log_key.public_key_hex() {
        return Err("yank requires the registry log signing key".to_owned());
    }
    let ver_str = version.to_string();
    let release_exists = verified.entries.iter().any(|e| {
        e.kind == "release" && e.name == name && e.version.as_deref() == Some(ver_str.as_str())
    });
    if !release_exists {
        return Err(format!("package `{name}@{ver_str}` not found in registry public log"));
    }
    let signer_pk = signer_key.public_key_hex();
    let is_log_key = signer_pk == verified.status.log_pubkey;
    let is_owner = verified.status.owners.get(name) == Some(&signer_pk)
        && !verified.revoked.contains(&(name.to_owned(), signer_pk.clone()));
    if !is_log_key && !is_owner {
        return Err(format!(
            "key `{signer_pk}` is not authorized to yank `{name}@{ver_str}`"
        ));
    }
    if verified.yanked.contains(&(name.to_owned(), ver_str.clone())) {
        return Ok(verified.status.seq);
    }
    let next_seq = verified.status.seq + 1;
    let sig = encode_hex(&signer_key.sign(&yank_message(name, &ver_str, next_seq)));
    let entry = LogEntry {
        kind: "yank".to_owned(),
        name: name.to_owned(),
        version: Some(ver_str.clone()),
        ed25519_pubkey: Some(signer_pk),
        ed25519_sig: Some(sig),
        ..Default::default()
    };
    let (seq, _) = append_entries(registry, log_key, vec![entry])?;
    let marker = registry.join("index").join(format!("{name}@{ver_str}.yanked"));
    if !marker.exists() {
        let _ = fs::File::create_new(&marker);
    }
    verify_log_internal(registry)?;
    Ok(seq)
}

/// Revokes a package signing key in the public log so future releases and
/// ownership changes using it are rejected.
pub fn revoke_registry_key(
    registry: &Path,
    name: &str,
    revoked_pubkey_hex: &str,
    log_key: &Ed25519Keypair,
) -> Result<u64, String> {
    validate_registry_name(name)?;
    let verified = verify_log_internal(registry)?;
    if verified.status.log_pubkey != log_key.public_key_hex() {
        return Err("revocation requires the registry log signing key".to_owned());
    }
    let revoked = revoked_pubkey_hex.to_ascii_lowercase();
    decode_hex_exact::<32>(&revoked)?;
    let entry = LogEntry {
        kind: "revoke_key".to_owned(),
        name: name.to_owned(),
        ed25519_pubkey: Some(revoked),
        ..Default::default()
    };
    let (seq, _) = append_entries(registry, log_key, vec![entry])?;
    verify_log_internal(registry)?;
    Ok(seq)
}

/// Copies a verified registry into an offline mirror. The mirror is a complete
/// registry that can be used without the original registry.
pub fn mirror_registry(source: &Path, mirror: &Path) -> Result<u64, String> {
    verify_log_internal(source)?;
    if mirror.exists() {
        fs::remove_dir_all(mirror)
            .map_err(|e| format!("cannot replace mirror {}: {e}", mirror.display()))?;
    }
    let mut files = 0u64;
    copy_dir(source, mirror, &mut files)?;
    verify_log_internal(mirror)?;
    Ok(files)
}

fn copy_dir(from: &Path, to: &Path, files: &mut u64) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("cannot create {}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("cannot read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| format!("cannot read mirror entry: {e}"))?;
        let file_type = entry.file_type().map_err(|e| format!("cannot inspect mirror entry: {e}"))?;
        let dest = to.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir(&entry.path(), &dest, files)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &dest).map_err(|e| format!("cannot copy mirror file: {e}"))?;
            *files += 1;
        } else {
            return Err(format!(
                "registry mirror supports regular files and directories only: {}",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

/// Verifies that a registry index entry belongs to a verified public log, checks
/// yank status, enforces explicit owner changes, and extends any pinned lockfile checkpoint.
pub(crate) fn verify_registry_entry(
    registry: &Path,
    name: &str,
    version: &str,
    entry_path: &str,
    entry_pubkey: &str,
    approved_pubkey_hex: Option<&str>,
    prior: Option<&LockedPackage>,
) -> Result<Option<RegistryPin>, String> {
    let hardened = is_hardened_registry(registry) || entry_path.starts_with("content/sha256/");
    if !hardened {
        if let Some(pin) = prior {
            if pin.registry_log_seq.is_some() {
                return Err(
                    "registry public log is missing; refusing rollback to a mutable registry"
                        .to_owned(),
                );
            }
        }
        return Ok(None);
    }
    let verified = verify_log_internal(registry)?;
    let release = verified
        .entries
        .iter()
        .find(|e| {
            e.kind == "release"
                && e.name == name
                && e.version.as_deref() == Some(version)
        })
        .ok_or_else(|| format!("registry log has no release `{name}@{version}`"))?;
    let current_owner = verified
        .status
        .owners
        .get(name)
        .cloned()
        .unwrap_or_else(|| entry_pubkey.to_ascii_lowercase());
    let release_pk = release
        .ed25519_pubkey
        .as_deref()
        .unwrap_or(entry_pubkey)
        .to_ascii_lowercase();
    let yanked = verified.yanked.contains(&(name.to_owned(), version.to_owned()));
    let pin = RegistryPin {
        seq: verified.status.seq,
        hash: verified.status.head_hash.clone(),
        log_pubkey: verified.status.log_pubkey.clone(),
        owner_pubkey: current_owner.clone(),
        yanked,
    };
    if let Some(prior) = prior {
        if let Some(prior_seq) = prior.registry_log_seq {
            if pin.seq < prior_seq {
                return Err(format!(
                    "registry log rolled back from pinned sequence {prior_seq} to {}",
                    pin.seq
                ));
            }
            let prior_hash = prior.registry_log_hash.as_deref().unwrap_or_default();
            if prior_seq == 0 || verified.hashes.len() < prior_seq as usize {
                return Err("registry log is shorter than the pinned checkpoint".to_owned());
            }
            if verified.hashes[prior_seq as usize - 1] != prior_hash {
                return Err(
                    "registry log does not extend the pinned checkpoint hash".to_owned(),
                );
            }
            if let Some(prior_pk) = &prior.registry_log_pubkey {
                if prior_pk != &pin.log_pubkey {
                    return Err(format!(
                        "registry log signing key changed from pinned `{prior_pk}` to `{}`",
                        pin.log_pubkey
                    ));
                }
            }
        }
        let prior_owner = prior
            .owner_pubkey
            .as_deref()
            .or(prior.ed25519_pubkey.as_deref())
            .map(str::to_ascii_lowercase);
        if let Some(old_pk) = prior_owner {
            if old_pk != release_pk {
                let change_seq = verified
                    .entries
                    .iter()
                    .rev()
                    .find(|e| {
                        e.kind == "owner_change"
                            && e.name == name
                            && e.ed25519_pubkey.as_deref().map(str::to_ascii_lowercase).as_deref()
                                == Some(release_pk.as_str())
                    })
                    .map(|e| e.seq);
                let approved = approved_pubkey_hex
                    .is_some_and(|pk| pk.eq_ignore_ascii_case(&release_pk));
                if !approved {
                    let detail = match change_seq {
                        Some(seq) => format!("owner_change logged at seq {seq}"),
                        None => "no signed owner_change entry links these keys".to_owned(),
                    };
                    return Err(format!(
                        "explicit owner change required for `{name}`: pinned owner `{old_pk}`, release key `{release_pk}` ({detail}); pass `--pubkey {release_pk}` to approve"
                    ));
                }
                if change_seq.is_none() {
                    return Err(format!(
                        "unverified owner key swap for `{name}`: pinned `{old_pk}`, release `{release_pk}` with no signed `owner_change` entry"
                    ));
                }
            }
        }
    }
    Ok(Some(pin))
}
