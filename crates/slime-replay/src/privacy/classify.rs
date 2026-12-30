//! Type-based privacy classification and deterministic keyed shape-preserving stand-ins (`W06`).

use std::collections::{BTreeMap, BTreeSet};

use slime_mir::{Module, StructDef, StructId};

use crate::policy::RecordPolicy;
use crate::schema::struct_schema_hash;

use super::crypto::{hkdf_sha256, hmac_sha256, RecordingKey};
use super::PrivacyError;

/// Value shape preserved when replacing a `Private` field with a deterministic stand-in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PrivateShape {
    Email,
    Phone,
    Uuid,
    Identifier,
    Token,
    Name,
    Address,
    IpV4,
    IpV6,
    CardNumber,
    NumericId,
    Date,
    Bytes,
    PreservePattern,
}

impl PrivateShape {
    fn tag(&self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Phone => "phone",
            Self::Uuid => "uuid",
            Self::Identifier => "identifier",
            Self::Token => "token",
            Self::Name => "name",
            Self::Address => "address",
            Self::IpV4 => "ipv4",
            Self::IpV6 => "ipv6",
            Self::CardNumber => "card_number",
            Self::NumericId => "numeric_id",
            Self::Date => "date",
            Self::Bytes => "bytes",
            Self::PreservePattern => "preserve_pattern",
        }
    }
}

/// Privacy classification attached to a type or struct field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldPrivacy {
    /// Non-sensitive value recorded verbatim.
    Public,
    /// Sensitive value replaced on capture with a deterministic stand-in of the same shape.
    Private(PrivateShape),
    /// Secret value (`Secret<T>`): never enters any recording, crash file, log, or stand-in PRF.
    Secret,
}

/// Explicit policy for encountering a `Secret` field or value during capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretHandling {
    /// Refuse capture with `PrivacyError::SecretRejected`.
    Reject,
    /// Replace unconditionally with a constant non-secret sentinel (`<REDACTED>` / zero bytes).
    Redact,
}

/// Privacy metadata bound to a compiled `slime_mir::StructDef` and its schema hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirStructPrivacy {
    pub struct_id: StructId,
    pub name: String,
    pub schema_hash: u64,
    pub fields: Vec<(String, FieldPrivacy)>,
}

/// Registry marking fields and types private by type.
///
/// Invariant: any type matching `Secret<...>`, `Key32`, `SecretKey32`, or explicitly
/// marked `FieldPrivacy::Secret` can never be downgraded to `Public` or `Private`.
#[derive(Clone, Debug, Default)]
pub struct TypePrivacySchema {
    type_rules: BTreeMap<String, FieldPrivacy>,
    field_rules: BTreeMap<(String, String), FieldPrivacy>,
    global_field_rules: BTreeMap<String, FieldPrivacy>,
    mir_structs: BTreeMap<u32, MirStructPrivacy>,
    secret_types: BTreeSet<String>,
    module_contains_secrets: bool,
}

impl TypePrivacySchema {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks a named type (e.g., `"Email"`, `"CardNumber"`, `"ApiKey"`).
    /// Refuses downgrading built-in or previously registered secret types.
    pub fn mark_type(&mut self, type_name: &str, privacy: FieldPrivacy) -> Result<(), PrivacyError> {
        let key = norm(type_name);
        if (is_secret_type_name(type_name) || self.secret_types.contains(&key))
            && privacy != FieldPrivacy::Secret
        {
            return Err(PrivacyError::SecretRejected {
                context: format!("cannot downgrade secret type `{type_name}` to {privacy:?}"),
            });
        }
        if privacy == FieldPrivacy::Secret {
            self.secret_types.insert(key.clone());
        }
        self.type_rules.insert(key, privacy);
        Ok(())
    }

    /// Marks a field on a specific struct type (`User.email`).
    /// Refuses downgrading an existing struct-level or global `Secret` rule.
    pub fn mark_field(
        &mut self,
        struct_type: &str,
        field_name: &str,
        privacy: FieldPrivacy,
    ) -> Result<(), PrivacyError> {
        let k = (norm(struct_type), norm(field_name));
        if (matches!(self.field_rules.get(&k), Some(FieldPrivacy::Secret))
            || matches!(self.global_field_rules.get(&k.1), Some(FieldPrivacy::Secret)))
            && privacy != FieldPrivacy::Secret
        {
            return Err(PrivacyError::SecretRejected {
                context: format!(
                    "cannot downgrade secret field `{struct_type}.{field_name}` to {privacy:?}"
                ),
            });
        }
        self.field_rules.insert(k, privacy);
        Ok(())
    }

    /// Marks a field name across all struct types when no type-specific override applies.
    pub fn mark_field_global(
        &mut self,
        field_name: &str,
        privacy: FieldPrivacy,
    ) -> Result<(), PrivacyError> {
        let k = norm(field_name);
        if matches!(self.global_field_rules.get(&k), Some(FieldPrivacy::Secret))
            && privacy != FieldPrivacy::Secret
        {
            return Err(PrivacyError::SecretRejected {
                context: format!("cannot downgrade global secret field `{field_name}`"),
            });
        }
        self.global_field_rules.insert(k, privacy);
        Ok(())
    }

    /// Registers a `slime_mir::StructDef` together with field privacy annotations bound to
    /// its exact `struct_schema_hash`. Consults `RecordPolicy::default()` for mandatory denials.
    pub fn register_mir_struct(
        &mut self,
        def: &StructDef,
        field_rules: &[(&str, FieldPrivacy)],
    ) -> Result<u64, PrivacyError> {
        let default_policy = RecordPolicy::default();
        let mut by_name = BTreeMap::new();
        for (fname, priv_cls) in field_rules {
            self.mark_field(&def.name, fname, priv_cls.clone())?;
            by_name.insert(norm(fname), priv_cls.clone());
        }
        let mut resolved = Vec::with_capacity(def.fields.len());
        for f in &def.fields {
            let fn_norm = norm(&f.name);
            let cls = by_name
                .get(&fn_norm)
                .cloned()
                .unwrap_or_else(|| {
                    self.classify(Some(&def.name), &f.name, None, Some(&default_policy))
                });
            if cls == FieldPrivacy::Secret {
                self.field_rules
                    .insert((norm(&def.name), fn_norm), FieldPrivacy::Secret);
            }
            resolved.push((f.name.clone(), cls));
        }
        let hash = struct_schema_hash(def);
        self.mir_structs.insert(
            def.id.index() as u32,
            MirStructPrivacy {
                struct_id: def.id,
                name: def.name.clone(),
                schema_hash: hash,
                fields: resolved,
            },
        );
        Ok(hash)
    }

    /// Records whether a compiled MIR module contains erased `Secret<T>` values.
    pub fn register_mir_module(&mut self, module: &Module) {
        if module.contains_secrets {
            self.module_contains_secrets = true;
        }
    }

    /// Marks explicitly that the captured source module contains erased `Secret<T>` values.
    pub fn set_module_contains_secrets(&mut self, contains_secrets: bool) {
        if contains_secrets {
            self.module_contains_secrets = true;
        }
    }

    pub fn module_contains_secrets(&self) -> bool {
        self.module_contains_secrets
    }

    pub fn mir_struct_by_id(&self, struct_id: u32) -> Option<&MirStructPrivacy> {
        self.mir_structs.get(&struct_id)
    }

    pub fn mir_struct_by_name(&self, name: &str) -> Option<&MirStructPrivacy> {
        let want = norm(name);
        self.mir_structs.values().find(|s| norm(&s.name) == want)
    }

    /// Resolves privacy for a field using strict type precedence:
    /// 1. Any `Secret<T>` type, secret-registered type, or secret field rule always returns `Secret`.
    /// 2. Explicit `(struct_type, field_name)` rule.
    /// 3. Explicit `field_type` rule.
    /// 4. Explicit global `field_name` rule.
    /// 5. Fallback `RecordPolicy::is_denied(field_name)` maps to `Secret`.
    /// 6. Otherwise `Public`.
    pub fn classify(
        &self,
        struct_type: Option<&str>,
        field_name: &str,
        field_type: Option<&str>,
        policy: Option<&RecordPolicy>,
    ) -> FieldPrivacy {
        let fn_key = norm(field_name);
        let st_key = struct_type.map(norm);
        let ft_key = field_type.map(norm);

        if let Some(ft) = field_type {
            if is_secret_type_name(ft)
                || ft_key
                    .as_ref()
                    .is_some_and(|k| self.secret_types.contains(k))
            {
                return FieldPrivacy::Secret;
            }
        }
        if matches!(self.global_field_rules.get(&fn_key), Some(FieldPrivacy::Secret)) {
            return FieldPrivacy::Secret;
        }
        if let Some(st) = &st_key {
            if let Some(rule) = self.field_rules.get(&(st.clone(), fn_key.clone())) {
                return if *rule == FieldPrivacy::Public
                    && policy.is_some_and(|p| p.is_denied(field_name))
                {
                    FieldPrivacy::Secret
                } else {
                    rule.clone()
                };
            }
        }
        if let Some(ft) = &ft_key {
            if let Some(rule) = self.type_rules.get(ft) {
                return if *rule == FieldPrivacy::Public
                    && policy.is_some_and(|p| p.is_denied(field_name))
                {
                    FieldPrivacy::Secret
                } else {
                    rule.clone()
                };
            }
        }
        if let Some(rule) = self.global_field_rules.get(&fn_key) {
            return if *rule == FieldPrivacy::Public
                && policy.is_some_and(|p| p.is_denied(field_name))
            {
                FieldPrivacy::Secret
            } else {
                rule.clone()
            };
        }
        if policy.is_some_and(|p| p.is_denied(field_name)) {
            return FieldPrivacy::Secret;
        }
        FieldPrivacy::Public
    }
}

/// Returns `true` if `type_name` is or transitively wraps `Secret<T>`, `Key32`, or `SecretKey32`.
pub fn is_secret_type_name(type_name: &str) -> bool {
    let trimmed = type_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(inner) = trimmed.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        return split_top_level(inner).into_iter().any(is_secret_type_name);
    }
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let elem = inner.split_once(';').map_or(inner, |(e, _)| e);
        return is_secret_type_name(elem);
    }
    if let Some(rest) = trimmed.strip_prefix('&') {
        let mut rest = rest.trim_start();
        if let Some(after_tick) = rest.strip_prefix('\'') {
            let end = after_tick
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after_tick.len());
            rest = after_tick[end..].trim_start();
        }
        if let Some(after_mut) = rest.strip_prefix("mut") {
            if after_mut
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace())
            {
                rest = after_mut.trim_start();
            }
        }
        return is_secret_type_name(rest);
    }
    let (base, args) = match trimmed.find('<') {
        Some(idx) if trimmed.ends_with('>') => {
            (&trimmed[..idx], Some(&trimmed[idx + 1..trimmed.len() - 1]))
        }
        _ => (trimmed, None),
    };
    let leaf = base.rsplit("::").next().unwrap_or(base).trim();
    if matches!(leaf, "Secret" | "Key32" | "SecretKey32") {
        return true;
    }
    if let Some(inner) = args {
        return split_top_level(inner).into_iter().any(is_secret_type_name);
    }
    false
}

fn split_top_level(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '<' => angle += 1,
            '>' => angle = angle.saturating_sub(1),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            ',' if angle == 0 && paren == 0 && bracket == 0 => {
                parts.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn norm(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

/// Deterministic keyed pseudonymizer producing shape-preserving stand-ins for `Private` fields.
///
/// Uses an HKDF-derived subkey independent from the file encryption key. Never called on
/// `Secret<T>` values.
#[derive(Clone)]
pub struct StandInGenerator {
    subkey: [u8; 32],
}

impl StandInGenerator {
    /// Creates a generator using an independent subkey derived from `master`.
    pub fn from_key(master: &RecordingKey) -> Result<Self, PrivacyError> {
        Ok(Self {
            subkey: master.subkey(b"slime-standin-prf-v1")?,
        })
    }

    fn derive_bytes(&self, shape: &PrivateShape, scope: &str, original: &[u8], attempt: u32, out: &mut [u8]) {
        let mut msg = Vec::with_capacity(64 + scope.len() + original.len());
        msg.extend_from_slice(b"slime-standin-v1\0");
        msg.extend_from_slice(shape.tag().as_bytes());
        msg.push(0);
        msg.extend_from_slice(&(scope.len() as u64).to_le_bytes());
        msg.extend_from_slice(scope.as_bytes());
        msg.push(0);
        msg.extend_from_slice(&(original.len() as u64).to_le_bytes());
        msg.extend_from_slice(original);
        msg.extend_from_slice(&attempt.to_le_bytes());
        let prk = hmac_sha256(&self.subkey, &msg);
        // Output length is bounded by chunk expansion in case of large buffers.
        let mut offset = 0usize;
        let mut chunk_idx = 0u32;
        while offset < out.len() {
            let take = (out.len() - offset).min(8160);
            let info = chunk_idx.to_le_bytes();
            let _ = hkdf_sha256(&prk, &self.subkey, &info, &mut out[offset..offset + take]);
            offset += take;
            chunk_idx += 1;
        }
    }

    fn derive_digest(&self, shape: &PrivateShape, scope: &str, original: &[u8], attempt: u32) -> [u8; 32] {
        let mut out = [0u8; 32];
        self.derive_bytes(shape, scope, original, attempt, &mut out);
        out
    }

    /// Generates a deterministic stand-in string matching `shape`, guaranteed `!= original`
    /// for all non-empty inputs.
    pub fn stand_in_str(&self, shape: &PrivateShape, scope: &str, original: &str) -> String {
        if original.is_empty() {
            return String::new();
        }
        for attempt in 0..64u32 {
            let d = self.derive_digest(shape, scope, original.as_bytes(), attempt);
            let cand = match shape {
                PrivateShape::Email => gen_email(&d),
                PrivateShape::Phone => gen_pattern_digits(original, &d),
                PrivateShape::Uuid => gen_uuid(original, &d),
                PrivateShape::Identifier => gen_identifier(original, &d),
                PrivateShape::Token => gen_token(original.len(), &d),
                PrivateShape::Name | PrivateShape::Address | PrivateShape::PreservePattern => {
                    gen_preserve_pattern(original, &d)
                }
                PrivateShape::IpV4 => gen_ipv4(original, &d),
                PrivateShape::IpV6 => gen_ipv6(&d),
                PrivateShape::CardNumber => gen_card_number(original, &d),
                PrivateShape::NumericId => gen_numeric_str(original, &d),
                PrivateShape::Date => gen_date(original, &d),
                PrivateShape::Bytes => {
                    let mut raw = vec![0u8; original.len().div_ceil(2)];
                    self.derive_bytes(shape, scope, original.as_bytes(), attempt, &mut raw);
                    let mut hx = crate::mini_json::hex_encode(&raw);
                    hx.truncate(original.len());
                    hx
                }
            };
            if cand != original
                && !cand.eq_ignore_ascii_case(original)
                && !(original.len() >= 4 && cand.contains(original))
            {
                return cand;
            }
        }
        // Mathematical fallback: flip first ASCII alphanumeric character class safely.
        gen_preserve_pattern_forced(original, &self.derive_digest(shape, scope, original.as_bytes(), 255))
    }

    /// Generates a deterministic stand-in `i64` preserving sign and decimal digit count,
    /// guaranteed `!= original`.
    pub fn stand_in_i64(&self, scope: &str, original: i64) -> i64 {
        let orig_str = original.to_string();
        let d = self.derive_digest(&PrivateShape::NumericId, scope, orig_str.as_bytes(), 0);
        if original == 0 {
            return 1 + i64::from(d[0] % 9);
        }
        let neg = original < 0;
        let abs_u = original.unsigned_abs();
        let digits = abs_u.to_string().len();
        let mut mag = 0u64;
        for i in 0..digits {
            let byte = d[i % d.len()];
            let digit = if i == 0 && digits > 1 {
                1 + (byte % 9)
            } else {
                byte % 10
            };
            mag = mag.saturating_mul(10).saturating_add(u64::from(digit));
        }
        if digits == 19 {
            mag = (mag % 8_000_000_000_000_000_000) + 1_000_000_000_000_000_000;
        }
        if mag == abs_u {
            mag = if abs_u == 9 && digits == 1 {
                1
            } else if mag.to_string().len() == digits && mag < u64::MAX / 2 {
                let next = mag + 1;
                if next.to_string().len() == digits {
                    next
                } else {
                    mag - 1
                }
            } else {
                mag - 1
            };
        }
        let signed = if neg {
            -(mag.min(i64::MAX as u64) as i64)
        } else {
            mag.min(i64::MAX as u64) as i64
        };
        if signed == original {
            if neg { original + 1 } else { original - 1 }
        } else {
            signed
        }
    }

    /// Generates a deterministic stand-in `u64` preserving decimal digit count, guaranteed `!= original`.
    pub fn stand_in_u64(&self, scope: &str, original: u64) -> u64 {
        let orig_str = original.to_string();
        let d = self.derive_digest(&PrivateShape::NumericId, scope, orig_str.as_bytes(), 0);
        if original == 0 {
            return 1 + u64::from(d[0] % 9);
        }
        let digits = orig_str.len();
        let mut mag = 0u64;
        for i in 0..digits {
            let byte = d[i % d.len()];
            let digit = if i == 0 && digits > 1 {
                1 + (byte % 9)
            } else {
                byte % 10
            };
            mag = mag.saturating_mul(10).saturating_add(u64::from(digit));
        }
        if mag == original {
            let next = mag.saturating_add(1);
            mag = if next.to_string().len() == digits && next != original {
                next
            } else {
                mag.saturating_sub(1)
            };
        }
        mag
    }

    /// Generates a deterministic stand-in byte vector of exact length `original.len()`.
    pub fn stand_in_bytes(&self, scope: &str, original: &[u8]) -> Vec<u8> {
        if original.is_empty() {
            return Vec::new();
        }
        let mut out = vec![0u8; original.len()];
        self.derive_bytes(&PrivateShape::Bytes, scope, original, 0, &mut out);
        if out == original {
            out[0] ^= 0x5a;
        }
        out
    }
}

fn gen_email(d: &[u8; 32]) -> String {
    let local = crate::mini_json::hex_encode(&d[..5]);
    let host = crate::mini_json::hex_encode(&d[5..9]);
    format!("u{local}@p{host}.example")
}

fn gen_pattern_digits(original: &str, d: &[u8; 32]) -> String {
    let mut out = String::with_capacity(original.len());
    let mut k = 0usize;
    for ch in original.chars() {
        if ch.is_ascii_digit() {
            let orig_d = (ch as u8) - b'0';
            let shift = 1 + (d[k % d.len()] % 9);
            let mapped = (orig_d + shift) % 10;
            out.push((b'0' + mapped) as char);
            k += 1;
        } else {
            out.push(ch);
        }
    }
    out
}

fn gen_uuid(original: &str, d: &[u8; 32]) -> String {
    let upper = original.chars().any(|c| c.is_ascii_uppercase());
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[..16]);
    b[6] = (b[6] & 0x0f) | 0x40; // UUID version 4
    b[8] = (b[8] & 0x3f) | 0x80; // RFC 4122 variant
    let mut hex = crate::mini_json::hex_encode(&b);
    if upper {
        hex.make_ascii_uppercase();
    }
    if original.contains('-') {
        format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        )
    } else {
        hex
    }
}

fn gen_identifier(original: &str, d: &[u8; 32]) -> String {
    for sep in ['_', '-'] {
        if let Some((prefix, rest)) = original.split_once(sep) {
            if !prefix.is_empty()
                && prefix.len() <= 8
                && prefix.bytes().all(|b| b.is_ascii_alphabetic())
                && !rest.is_empty()
            {
                let suffix = gen_preserve_pattern(rest, d);
                return format!("{prefix}{sep}{suffix}");
            }
        }
    }
    gen_preserve_pattern(original, d)
}

fn gen_token(len: usize, d: &[u8; 32]) -> String {
    if len <= 4 {
        let mut s = String::with_capacity(len);
        for i in 0..len {
            let nibble = d[i % d.len()] & 0x0f;
            s.push(b"0123456789abcdef"[nibble as usize] as char);
        }
        return s;
    }
    let body_len = len - 4;
    let mut s = String::with_capacity(len);
    s.push_str("tok_");
    for i in 0..body_len {
        let idx = d[i % d.len()] as usize;
        let ch = if i < 16 {
            b"0123456789abcdef"[idx & 0x0f]
        } else {
            b"abcdefghijklmnopqrstuvwxyz0123456789"[idx % 36]
        };
        s.push(ch as char);
    }
    s
}

fn gen_preserve_pattern(original: &str, d: &[u8; 32]) -> String {
    let mut out = String::with_capacity(original.len());
    let mut k = 0usize;
    for ch in original.chars() {
        let byte = d[k % d.len()];
        let mapped = if ch.is_ascii_lowercase() {
            let shift = 1 + (byte % 25);
            let off = ((ch as u8) - b'a' + shift) % 26;
            k += 1;
            (b'a' + off) as char
        } else if ch.is_ascii_uppercase() {
            let shift = 1 + (byte % 25);
            let off = ((ch as u8) - b'A' + shift) % 26;
            k += 1;
            (b'A' + off) as char
        } else if ch.is_ascii_digit() {
            let shift = 1 + (byte % 9);
            let off = ((ch as u8) - b'0' + shift) % 10;
            k += 1;
            (b'0' + off) as char
        } else if ch.is_alphabetic() {
            k += 1;
            let shift = 1 + (byte % 25);
            if ch.is_uppercase() {
                (b'A' + (shift % 26)) as char
            } else {
                (b'a' + (shift % 26)) as char
            }
        } else if ch.is_numeric() {
            k += 1;
            (b'0' + (byte % 10)) as char
        } else {
            ch
        };
        out.push(mapped);
    }
    out
}

fn gen_preserve_pattern_forced(original: &str, d: &[u8; 32]) -> String {
    let mut out = gen_preserve_pattern(original, d);
    if out == original {
        out.clear();
        for (i, _) in original.chars().enumerate() {
            out.push((b'x' + ((d[i % d.len()] ^ 1) % 3)) as char);
        }
    }
    out
}

fn gen_ipv4(original: &str, d: &[u8; 32]) -> String {
    // RFC 5737 documentation blocks: 192.0.2.0/24, 198.51.100.0/24, 203.0.113.0/24.
    // Choose a block that differs from `original` to prevent prefix/substring overlap.
    const BLOCKS: [&str; 3] = ["192.0.2", "198.51.100", "203.0.113"];
    let mut idx = (d[0] % 3) as usize;
    if original.starts_with(BLOCKS[idx]) {
        idx = (idx + 1) % 3;
    }
    let host = 1 + (d[1] % 253);
    format!("{}.{host}", BLOCKS[idx])
}

fn gen_ipv6(d: &[u8; 32]) -> String {
    // RFC 3849 documentation prefix 2001:db8::/32.
    let g = |i: usize| u16::from_be_bytes([d[i], d[i + 1]]);
    format!(
        "2001:db8:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}",
        g(0),
        g(2),
        g(4),
        g(6),
        g(8),
        g(10)
    )
}

fn luhn_check_digit(body: &[u8]) -> u8 {
    let mut sum = 0u32;
    for (idx, &digit) in body.iter().rev().enumerate() {
        let mut v = u32::from(digit);
        if idx % 2 == 0 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    ((10 - (sum % 10)) % 10) as u8
}

fn gen_card_number(original: &str, d: &[u8; 32]) -> String {
    let orig_digits: Vec<u8> = original
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    if orig_digits.len() < 2 {
        return gen_pattern_digits(original, d);
    }
    let len = orig_digits.len();
    let mut digits = vec![0u8; len];
    if len >= 12 {
        let bin: &[u8] = if orig_digits.starts_with(&[4, 0, 0, 0, 0, 0]) {
            &[4, 1, 1, 1, 1, 1]
        } else {
            &[4, 0, 0, 0, 0, 0]
        };
        digits[..6].copy_from_slice(bin);
        for (i, slot) in digits.iter_mut().enumerate().take(len - 1).skip(6) {
            *slot = d[i % d.len()] % 10;
        }
    } else {
        for (i, slot) in digits.iter_mut().enumerate().take(len - 1) {
            *slot = d[i % d.len()] % 10;
        }
    }
    digits[len - 1] = luhn_check_digit(&digits[..len - 1]);
    if digits == orig_digits && len >= 8 {
        digits[len - 2] = (digits[len - 2] + 1) % 10;
        digits[len - 1] = luhn_check_digit(&digits[..len - 1]);
    }
    let mut out = String::with_capacity(original.len());
    let mut di = 0usize;
    for ch in original.chars() {
        if ch.is_ascii_digit() {
            out.push((b'0' + digits[di]) as char);
            di += 1;
        } else {
            out.push(ch);
        }
    }
    out
}

fn gen_numeric_str(original: &str, d: &[u8; 32]) -> String {
    let mut out = String::with_capacity(original.len());
    let digit_count = original.bytes().filter(u8::is_ascii_digit).count();
    let mut seen = 0usize;
    for ch in original.chars() {
        if ch.is_ascii_digit() {
            let orig_d = (ch as u8) - b'0';
            let mapped = if seen == 0 && digit_count > 1 {
                1 + ((orig_d + 1 + (d[seen % d.len()] % 8)) % 9)
            } else {
                (orig_d + 1 + (d[seen % d.len()] % 9)) % 10
            };
            out.push((b'0' + mapped) as char);
            seen += 1;
        } else {
            out.push(ch);
        }
    }
    out
}

fn gen_date(original: &str, d: &[u8; 32]) -> String {
    let sep = if original.contains('/') { '/' } else { '-' };
    let year = 2000 + u32::from(d[0] % 90);
    let month = 1 + u32::from(d[1] % 12);
    let day = 1 + u32::from(d[2] % 28);
    if original.len() > 10 && (original.as_bytes().get(10) == Some(&b'T') || original.as_bytes().get(10) == Some(&b' ')) {
        let hour = u32::from(d[3] % 24);
        let min = u32::from(d[4] % 60);
        let sec = u32::from(d[5] % 60);
        let mid = original.as_bytes()[10] as char;
        let tz = if original.ends_with('Z') { "Z" } else { "" };
        return format!("{year:04}{sep}{month:02}{sep}{day:02}{mid}{hour:02}:{min:02}:{sec:02}{tz}");
    }
    format!("{year:04}{sep}{month:02}{sep}{day:02}")
}
