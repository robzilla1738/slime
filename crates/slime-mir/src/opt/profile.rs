//! Reproducible execution profile data and cryptographic SHA-256 profile identity.
//!
//! Profile serialization is canonical, deterministic across platforms and hash
//! seeds, free of timestamps or absolute host paths, and verified strictly on
//! decode so any single-bit tampering fails closed.

use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Schema version for serialized execution profile files.
pub const PROFILE_SCHEMA_VERSION: u32 = 1;

/// Reproducible content identity derived from canonical [`ProfileData`] bytes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProfileIdentity {
    pub schema_version: u32,
    pub sha256: String,
    pub target_triple: String,
    pub compiler_version: String,
    pub func_count: usize,
    pub block_count: usize,
    pub edge_count: usize,
    pub const_arg_count: usize,
    pub total_samples: u64,
}

impl ProfileIdentity {
    /// Returns a compact deterministic summary suitable for build manifests and logs.
    pub fn short_digest(&self) -> &str {
        let end = self.sha256.len().min(16);
        &self.sha256[..end]
    }
}

/// Deterministic, host-independent profile-guided optimization input.
///
/// All maps are ordered (`BTreeMap`) and float constants are keyed by exact
/// IEEE-754 bit patterns (e.g. `f32:0x80000000` vs `f32:0x00000000`) so `-0.0`,
/// `+0.0`, and distinct NaN payloads never collide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileData {
    pub schema_version: u32,
    pub target_triple: String,
    pub compiler_version: String,
    pub func_hits: BTreeMap<String, u64>,
    pub block_hits: BTreeMap<(String, u32), u64>,
    pub edge_hits: BTreeMap<(String, u32, u32), u64>,
    pub const_arg_hits: BTreeMap<(String, usize, String), u64>,
}

impl ProfileData {
    /// Creates an empty profile bound to a target triple and compiler version.
    pub fn new(target_triple: impl Into<String>, compiler_version: impl Into<String>) -> Self {
        Self {
            schema_version: PROFILE_SCHEMA_VERSION,
            target_triple: target_triple.into(),
            compiler_version: compiler_version.into(),
            func_hits: BTreeMap::new(),
            block_hits: BTreeMap::new(),
            edge_hits: BTreeMap::new(),
            const_arg_hits: BTreeMap::new(),
        }
    }

    pub fn record_func(&mut self, func: impl Into<String>, count: u64) {
        let entry = self.func_hits.entry(func.into()).or_insert(0);
        *entry = entry.saturating_add(count);
    }

    pub fn record_block(&mut self, func: impl Into<String>, block: u32, count: u64) {
        let entry = self.block_hits.entry((func.into(), block)).or_insert(0);
        *entry = entry.saturating_add(count);
    }

    pub fn record_edge(&mut self, func: impl Into<String>, from: u32, to: u32, count: u64) {
        let entry = self.edge_hits.entry((func.into(), from, to)).or_insert(0);
        *entry = entry.saturating_add(count);
    }

    pub fn record_const_arg(
        &mut self,
        callee: impl Into<String>,
        param_idx: usize,
        const_key: impl Into<String>,
        count: u64,
    ) {
        let entry = self
            .const_arg_hits
            .entry((callee.into(), param_idx, const_key.into()))
            .or_insert(0);
        *entry = entry.saturating_add(count);
    }

    pub fn func_count(&self, name: &str) -> u64 {
        self.func_hits.get(name).copied().unwrap_or(0)
    }

    pub fn block_count(&self, func: &str, block: u32) -> u64 {
        self.block_hits
            .get(&(func.to_owned(), block))
            .copied()
            .unwrap_or(0)
    }

    pub fn edge_count(&self, func: &str, from: u32, to: u32) -> u64 {
        self.edge_hits
            .get(&(func.to_owned(), from, to))
            .copied()
            .unwrap_or(0)
    }

    /// Returns the hottest observed constant argument key for `(callee, param_idx)`
    /// when it meets `min_hits`.
    pub fn hot_const_arg(&self, callee: &str, param_idx: usize, min_hits: u64) -> Option<(&str, u64)> {
        let mut best: Option<(&str, u64)> = None;
        for ((name, idx, key), &hits) in &self.const_arg_hits {
            if name == callee && *idx == param_idx && hits >= min_hits {
                match best {
                    None => best = Some((key.as_str(), hits)),
                    Some((prev_key, prev_hits))
                        if hits > prev_hits || (hits == prev_hits && key.as_str() < prev_key) =>
                    {
                        best = Some((key.as_str(), hits));
                    }
                    Some(_) => {}
                }
            }
        }
        best
    }

    pub fn total_samples(&self) -> u64 {
        let mut total = 0u64;
        for &v in self.func_hits.values() {
            total = total.saturating_add(v);
        }
        for &v in self.block_hits.values() {
            total = total.saturating_add(v);
        }
        for &v in self.edge_hits.values() {
            total = total.saturating_add(v);
        }
        for &v in self.const_arg_hits.values() {
            total = total.saturating_add(v);
        }
        total
    }

    /// Produces canonical length-prefixed bytes with zero ambiguity across field boundaries.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"SLIME_PGO_PROFILE_V1\0");
        push_u32(&mut out, self.schema_version);
        push_str(&mut out, &self.target_triple);
        push_str(&mut out, &self.compiler_version);

        push_u64(&mut out, self.func_hits.len() as u64);
        for (name, &hits) in &self.func_hits {
            push_str(&mut out, name);
            push_u64(&mut out, hits);
        }
        push_u64(&mut out, self.block_hits.len() as u64);
        for ((name, bid), &hits) in &self.block_hits {
            push_str(&mut out, name);
            push_u32(&mut out, *bid);
            push_u64(&mut out, hits);
        }
        push_u64(&mut out, self.edge_hits.len() as u64);
        for ((name, from, to), &hits) in &self.edge_hits {
            push_str(&mut out, name);
            push_u32(&mut out, *from);
            push_u32(&mut out, *to);
            push_u64(&mut out, hits);
        }
        push_u64(&mut out, self.const_arg_hits.len() as u64);
        for ((name, idx, key), &hits) in &self.const_arg_hits {
            push_str(&mut out, name);
            push_u64(&mut out, *idx as u64);
            push_str(&mut out, key);
            push_u64(&mut out, hits);
        }
        out
    }

    /// Computes the reproducible cryptographic identity of this profile.
    pub fn identity(&self) -> ProfileIdentity {
        let bytes = self.canonical_bytes();
        ProfileIdentity {
            schema_version: self.schema_version,
            sha256: sha256_hex(&bytes),
            target_triple: self.target_triple.clone(),
            compiler_version: self.compiler_version.clone(),
            func_count: self.func_hits.len(),
            block_count: self.block_hits.len(),
            edge_count: self.edge_hits.len(),
            const_arg_count: self.const_arg_hits.len(),
            total_samples: self.total_samples(),
        }
    }

    /// Verifies that this profile still matches `expected` across digest and metadata.
    pub fn verify_identity(&self, expected: &ProfileIdentity) -> bool {
        self.identity() == *expected
    }

    /// Encodes this profile into a canonical UTF-8 text format with embedded SHA-256 identity.
    pub fn encode_text(&self) -> String {
        let id = self.identity();
        let mut s = String::new();
        let _ = writeln!(s, "slime-pgo-profile v{}", self.schema_version);
        let _ = writeln!(s, "sha256 {}", id.sha256);
        let _ = writeln!(s, "target {}", escape_field(&self.target_triple));
        let _ = writeln!(s, "compiler {}", escape_field(&self.compiler_version));
        for (name, &hits) in &self.func_hits {
            let _ = writeln!(s, "fn {} {hits}", escape_field(name));
        }
        for ((name, bid), &hits) in &self.block_hits {
            let _ = writeln!(s, "bb {} {bid} {hits}", escape_field(name));
        }
        for ((name, from, to), &hits) in &self.edge_hits {
            let _ = writeln!(s, "edge {} {from} {to} {hits}", escape_field(name));
        }
        for ((name, idx, key), &hits) in &self.const_arg_hits {
            let _ = writeln!(s, "carg {} {idx} {} {hits}", escape_field(name), escape_field(key));
        }
        s
    }

    /// Decodes canonical text format, rejecting unknown versions, duplicates, malformed fields,
    /// and any SHA-256 mismatch against the decoded payload.
    pub fn decode_text(input: &str) -> Result<Self, String> {
        let mut lines = input.lines();
        let header = lines
            .next()
            .ok_or_else(|| "empty profile text".to_owned())?;
        let ver_str = header
            .strip_prefix("slime-pgo-profile v")
            .ok_or_else(|| format!("invalid profile header: `{header}`"))?;
        let schema_version: u32 = ver_str
            .parse()
            .map_err(|_| format!("invalid profile version: `{ver_str}`"))?;
        if schema_version != PROFILE_SCHEMA_VERSION {
            return Err(format!(
                "unsupported profile schema version {schema_version} (expected {PROFILE_SCHEMA_VERSION})"
            ));
        }
        let sha_line = lines
            .next()
            .ok_or_else(|| "missing sha256 header line".to_owned())?;
        let expected_sha = sha_line
            .strip_prefix("sha256 ")
            .ok_or_else(|| format!("invalid sha256 line: `{sha_line}`"))?;
        if expected_sha.len() != 64 || !expected_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("invalid sha256 digest: `{expected_sha}`"));
        }
        let target_line = lines
            .next()
            .ok_or_else(|| "missing target header line".to_owned())?;
        let target_triple = unescape_field(
            target_line
                .strip_prefix("target ")
                .ok_or_else(|| format!("invalid target line: `{target_line}`"))?,
        )?;
        let compiler_line = lines
            .next()
            .ok_or_else(|| "missing compiler header line".to_owned())?;
        let compiler_version = unescape_field(
            compiler_line
                .strip_prefix("compiler ")
                .ok_or_else(|| format!("invalid compiler line: `{compiler_line}`"))?,
        )?;

        let mut profile = Self {
            schema_version,
            target_triple,
            compiler_version,
            func_hits: BTreeMap::new(),
            block_hits: BTreeMap::new(),
            edge_hits: BTreeMap::new(),
            const_arg_hits: BTreeMap::new(),
        };

        for (line_idx, raw) in lines.enumerate() {
            if raw.is_empty() {
                continue;
            }
            let parts: Vec<&str> = raw.split(' ').collect();
            let line_no = line_idx + 5;
            match parts.as_slice() {
                ["fn", name, hits] => {
                    let k = unescape_field(name)?;
                    let v = parse_u64(hits, line_no)?;
                    if profile.func_hits.insert(k, v).is_some() {
                        return Err(format!("line {line_no}: duplicate fn profile entry"));
                    }
                }
                ["bb", name, bid, hits] => {
                    let k = (unescape_field(name)?, parse_u32(bid, line_no)?);
                    let v = parse_u64(hits, line_no)?;
                    if profile.block_hits.insert(k, v).is_some() {
                        return Err(format!("line {line_no}: duplicate bb profile entry"));
                    }
                }
                ["edge", name, from, to, hits] => {
                    let k = (
                        unescape_field(name)?,
                        parse_u32(from, line_no)?,
                        parse_u32(to, line_no)?,
                    );
                    let v = parse_u64(hits, line_no)?;
                    if profile.edge_hits.insert(k, v).is_some() {
                        return Err(format!("line {line_no}: duplicate edge profile entry"));
                    }
                }
                ["carg", name, idx, key, hits] => {
                    let p_idx: usize = idx
                        .parse()
                        .map_err(|_| format!("line {line_no}: invalid param index `{idx}`"))?;
                    let k = (unescape_field(name)?, p_idx, unescape_field(key)?);
                    let v = parse_u64(hits, line_no)?;
                    if profile.const_arg_hits.insert(k, v).is_some() {
                        return Err(format!("line {line_no}: duplicate carg profile entry"));
                    }
                }
                _ => {
                    return Err(format!("line {line_no}: malformed profile entry `{raw}`"));
                }
            }
        }

        let actual_sha = profile.identity().sha256;
        if actual_sha != expected_sha.to_ascii_lowercase() {
            return Err(format!(
                "profile identity mismatch: header sha256 `{expected_sha}` != computed `{actual_sha}`"
            ));
        }
        Ok(profile)
    }
}

/// Canonical bit-exact key for scalar constant values used by PGO specialization.
pub fn const_arg_key(c: &crate::ir::ConstValue) -> Option<String> {
    use crate::ir::ConstValue;
    Some(match *c {
        ConstValue::Bool(v) => format!("bool:{v}"),
        ConstValue::I32(v) => format!("i32:{v}"),
        ConstValue::I64(v) => format!("i64:{v}"),
        ConstValue::U32(v) => format!("u32:{v}"),
        ConstValue::U64(v) => format!("u64:{v}"),
        ConstValue::F32(v) => format!("f32:0x{:08x}", v.to_bits()),
        ConstValue::F64(v) => format!("f64:0x{:016x}", v.to_bits()),
        _ => return None,
    })
}

/// Parses a canonical constant key back into a bit-exact [`crate::ir::ConstValue`].
pub fn parse_const_arg_key(key: &str) -> Option<crate::ir::ConstValue> {
    use crate::ir::ConstValue;
    let (ty, val) = key.split_once(':')?;
    match ty {
        "bool" => val.parse::<bool>().ok().map(ConstValue::Bool),
        "i32" => val.parse::<i32>().ok().map(ConstValue::I32),
        "i64" => val.parse::<i64>().ok().map(ConstValue::I64),
        "u32" => val.parse::<u32>().ok().map(ConstValue::U32),
        "u64" => val.parse::<u64>().ok().map(ConstValue::U64),
        "f32" => {
            let hex = val.strip_prefix("0x")?;
            if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                return None;
            }
            let bits = u32::from_str_radix(hex, 16).ok()?;
            Some(ConstValue::F32(f32::from_bits(bits)))
        }
        "f64" => {
            let hex = val.strip_prefix("0x")?;
            if hex.len() != 16 || !hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                return None;
            }
            let bits = u64::from_str_radix(hex, 16).ok()?;
            Some(ConstValue::F64(f64::from_bits(bits)))
        }
        _ => None,
    }
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    push_u64(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

fn parse_u32(s: &str, line_no: usize) -> Result<u32, String> {
    s.parse::<u32>()
        .map_err(|_| format!("line {line_no}: invalid u32 `{s}`"))
}

fn parse_u64(s: &str, line_no: usize) -> Result<u64, String> {
    s.parse::<u64>()
        .map_err(|_| format!("line {line_no}: invalid u64 `{s}`"))
}

fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':' | b'/') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02x}");
        }
    }
    if out.is_empty() {
        "%empty".to_owned()
    } else {
        out
    }
}

fn unescape_field(s: &str) -> Result<String, String> {
    if s == "%empty" {
        return Ok(String::new());
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(format!("truncated percent escape in `{s}`"));
            }
            let hi = from_hex(bytes[i + 1])
                .ok_or_else(|| format!("invalid hex escape in `{s}`"))?;
            let lo = from_hex(bytes[i + 2])
                .ok_or_else(|| format!("invalid hex escape in `{s}`"))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("non-utf8 profile field `{s}`"))
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// FIPS 180-4 SHA-256 returning lowercase 64-char hex digest (zero external deps).
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut buf = Vec::with_capacity(data.len() + 72);
    buf.extend_from_slice(data);
    buf.push(0x80);
    while (buf.len() % 64) != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    let mut off = 0;
    while off + 64 <= buf.len() {
        let chunk = &buf[off..off + 64];
        off += 64;
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let j = i * 4;
            *slot = u32::from_be_bytes([chunk[j], chunk[j + 1], chunk[j + 2], chunk[j + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        let _ = write!(hex, "{word:08x}");
    }
    hex
}
