//! Machine-readable security advisory feed parsing, Ed25519 signature verification,
//! anti-rollback sequence checks, and compiler/dependency matching for `slime upgrade`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use semver::{Op, Version, VersionReq};

use crate::ed25519::{decode_hex_exact, ed25519_verify};
use crate::hash::sha256_hex;
use crate::lockfile::Lockfile;
use crate::registry::{parse_json_value, JsonValue};

/// Advisory feed schema version.
pub const ADVISORY_SCHEMA_VERSION: u32 = 1;
/// Domain separation prefix for detached advisory feed Ed25519 signatures.
pub const ADVISORY_SIG_DOMAIN: &str = "slime-advisory-feed-v1";

/// Severity level for one security advisory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AdvisorySeverity {
    /// Low-severity informational advisory.
    Low,
    /// Medium-severity hardening advisory.
    Medium,
    /// High-severity blocking advisory.
    High,
    /// Critical-severity blocking advisory.
    Critical,
}

impl AdvisorySeverity {
    /// Parses a lowercase canonical severity label.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "critical" => Ok(Self::Critical),
            other => Err(format!("invalid advisory severity `{other}`")),
        }
    }

    /// Canonical lowercase label.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    /// Returns `true` for severities that fail `slime upgrade --check`.
    pub fn is_blocking(self) -> bool {
        matches!(self, Self::High | Self::Critical)
    }
}

/// One advisory entry inside an advisory feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecurityAdvisory {
    /// Stable advisory identifier (for example `SLIME-SA-2026-0001`).
    pub id: String,
    /// Affected package name (`"slime"` for the compiler toolchain itself).
    pub package: String,
    /// Severity level governing blocking behavior.
    pub severity: AdvisorySeverity,
    /// Short advisory headline.
    pub title: String,
    /// Semver range matching affected versions.
    pub affected: String,
    /// First fixed semver version, if released.
    pub fixed: Option<String>,
    /// Advisory status label (for example `"fixed"` or `"open"`).
    pub status: String,
    /// Technical summary of the issue and mitigation.
    pub summary: String,
    /// Repository-relative regression test path, if present.
    pub regression_test: Option<String>,
}

/// Parsed advisory feed document (`schema_version: 1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdvisoryFeed {
    /// Always [`ADVISORY_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Strictly monotonic feed sequence used for anti-rollback checks.
    pub seq: u64,
    /// RFC 3339 generation timestamp recorded in the feed.
    pub generated_at: String,
    /// Lowercase hex SHA-256 of the exact raw feed bytes.
    pub feed_sha256: String,
    /// Verified signer public key when validated via [`verify_advisory_signature`].
    pub verified_pubkey: Option<String>,
    /// Advisories listed in this feed.
    pub advisories: Vec<SecurityAdvisory>,
}

/// Detached Ed25519 signature envelope (`<feed>.sig.json`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdvisorySignature {
    /// Always [`ADVISORY_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Signed feed sequence number.
    pub seq: u64,
    /// Lowercase hex SHA-256 of the exact feed bytes.
    pub feed_sha256: String,
    /// Signer Ed25519 public key (64 hex chars).
    pub ed25519_pubkey: String,
    /// Ed25519 signature (128 hex chars).
    pub ed25519_sig: String,
}

/// One advisory matching either the active compiler toolchain or a locked package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdvisoryMatch {
    /// Either `"compiler"` or `"package"`.
    pub target_kind: String,
    /// Matched package or toolchain name.
    pub package: String,
    /// Installed semver version that matched the advisory range.
    pub installed_version: String,
    /// Matching advisory metadata.
    pub advisory: SecurityAdvisory,
}

/// Result of checking a compiler version and optional lockfile against an advisory feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdvisoryReport {
    /// Always [`ADVISORY_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Sequence number of the checked advisory feed.
    pub feed_seq: u64,
    /// Lowercase hex SHA-256 of the checked advisory feed bytes.
    pub feed_sha256: String,
    /// Whether an Ed25519 signature envelope was verified against a pinned key.
    pub signature_verified: bool,
    /// Verified signer public key hex, if verified.
    pub verified_pubkey: Option<String>,
    /// Active Slime compiler version checked.
    pub compiler_version: String,
    /// Number of locked packages evaluated.
    pub packages_checked: usize,
    /// Advisories matching the compiler or any locked package.
    pub matches: Vec<AdvisoryMatch>,
}

impl AdvisoryReport {
    /// Returns `true` when any matching advisory is `high` or `critical`.
    pub fn has_blocking(&self) -> bool {
        self.matches.iter().any(|m| m.advisory.severity.is_blocking())
    }
}

/// Canonical domain-separated bytes signed for an advisory feed release.
pub fn advisory_signature_message(seq: u64, feed_sha256_hex: &str) -> Vec<u8> {
    format!("{ADVISORY_SIG_DOMAIN}\n{seq}\n{feed_sha256_hex}").into_bytes()
}

fn req_str(obj: &BTreeMap<String, JsonValue>, key: &str, ctx: &str) -> Result<String, String> {
    match obj.get(key) {
        Some(JsonValue::String(s)) => Ok(s.clone()),
        _ => Err(format!("{ctx} missing string field `{key}`")),
    }
}

fn opt_str(obj: &BTreeMap<String, JsonValue>, key: &str, ctx: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(s)) => Ok(Some(s.clone())),
        _ => Err(format!("{ctx} field `{key}` must be a string or null")),
    }
}

fn req_u64(obj: &BTreeMap<String, JsonValue>, key: &str, ctx: &str) -> Result<u64, String> {
    match obj.get(key) {
        Some(JsonValue::Number(n)) => n
            .parse::<u64>()
            .map_err(|_| format!("{ctx} field `{key}` is not an unsigned integer")),
        _ => Err(format!("{ctx} missing integer field `{key}`")),
    }
}

/// Parses raw advisory feed JSON bytes, enforcing duplicate-key and nesting-depth limits.
pub fn parse_advisory_feed(raw: &[u8]) -> Result<AdvisoryFeed, String> {
    let text = std::str::from_utf8(raw).map_err(|e| format!("advisory feed is not UTF-8: {e}"))?;
    let JsonValue::Object(root) = parse_json_value(text)? else {
        return Err("advisory feed must be a JSON object".to_owned());
    };
    let schema = req_u64(&root, "schema_version", "advisory feed")?;
    if schema != u64::from(ADVISORY_SCHEMA_VERSION) {
        return Err(format!(
            "unsupported advisory feed schema_version {schema} (expected {ADVISORY_SCHEMA_VERSION})"
        ));
    }
    let seq = req_u64(&root, "seq", "advisory feed")?;
    let generated_at = req_str(&root, "generated_at", "advisory feed")?;
    let Some(JsonValue::Array(items)) = root.get("advisories") else {
        return Err("advisory feed missing array field `advisories`".to_owned());
    };
    let mut advisories = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let ctx = format!("advisory[{idx}]");
        let JsonValue::Object(obj) = item else {
            return Err(format!("{ctx} must be a JSON object"));
        };
        let affected = req_str(obj, "affected", &ctx)?;
        VersionReq::parse(&affected)
            .map_err(|e| format!("{ctx} invalid semver range `{affected}`: {e}"))?;
        let fixed = opt_str(obj, "fixed", &ctx)?;
        if let Some(ref fx) = fixed {
            Version::parse(fx).map_err(|e| format!("{ctx} invalid fixed version `{fx}`: {e}"))?;
        }
        let severity = AdvisorySeverity::parse(&req_str(obj, "severity", &ctx)?)?;
        advisories.push(SecurityAdvisory {
            id: req_str(obj, "id", &ctx)?,
            package: req_str(obj, "package", &ctx)?,
            severity,
            title: req_str(obj, "title", &ctx)?,
            affected,
            fixed,
            status: req_str(obj, "status", &ctx)?,
            summary: req_str(obj, "summary", &ctx)?,
            regression_test: opt_str(obj, "regression_test", &ctx)?,
        });
    }
    Ok(AdvisoryFeed {
        schema_version: ADVISORY_SCHEMA_VERSION,
        seq,
        generated_at,
        feed_sha256: sha256_hex(raw),
        verified_pubkey: None,
        advisories,
    })
}

/// Parses and verifies a detached Ed25519 signature envelope against `feed`.
pub fn verify_advisory_signature(
    feed: &mut AdvisoryFeed,
    sig_json: &[u8],
    expected_pubkey_hex: &str,
) -> Result<(), String> {
    let text = std::str::from_utf8(sig_json)
        .map_err(|e| format!("advisory signature is not UTF-8: {e}"))?;
    let JsonValue::Object(obj) = parse_json_value(text)? else {
        return Err("advisory signature must be a JSON object".to_owned());
    };
    let schema = req_u64(&obj, "schema_version", "advisory signature")?;
    if schema != u64::from(ADVISORY_SCHEMA_VERSION) {
        return Err(format!("unsupported advisory signature schema_version {schema}"));
    }
    let domain = req_str(&obj, "domain", "advisory signature")?;
    if domain != ADVISORY_SIG_DOMAIN {
        return Err(format!(
            "invalid advisory signature domain `{domain}` (expected `{ADVISORY_SIG_DOMAIN}`)"
        ));
    }
    let seq = req_u64(&obj, "seq", "advisory signature")?;
    let feed_sha256 = req_str(&obj, "feed_sha256", "advisory signature")?;
    let pubkey_hex = req_str(&obj, "ed25519_pubkey", "advisory signature")?;
    let sig_hex = req_str(&obj, "ed25519_sig", "advisory signature")?;

    if seq != feed.seq {
        return Err(format!(
            "advisory signature seq mismatch: envelope={seq}, feed={}",
            feed.seq
        ));
    }
    if !feed_sha256.eq_ignore_ascii_case(&feed.feed_sha256) {
        return Err(format!(
            "advisory feed SHA-256 mismatch: expected `{feed_sha256}`, got `{}`",
            feed.feed_sha256
        ));
    }
    if !pubkey_hex.eq_ignore_ascii_case(expected_pubkey_hex) {
        return Err("advisory signature public key does not match pinned --advisory-pubkey".to_owned());
    }
    let pk = decode_hex_exact::<32>(expected_pubkey_hex)
        .map_err(|e| format!("invalid pinned advisory Ed25519 public key: {e}"))?;
    let sig = decode_hex_exact::<64>(&sig_hex)
        .map_err(|e| format!("invalid advisory Ed25519 signature: {e}"))?;
    let msg = advisory_signature_message(feed.seq, &feed.feed_sha256);
    if !ed25519_verify(&pk, &msg, &sig) {
        return Err("advisory feed Ed25519 signature verification failed".to_owned());
    }
    feed.verified_pubkey = Some(expected_pubkey_hex.to_ascii_lowercase());
    Ok(())
}

/// Loads, optionally signature-verifies, and anti-rollback-checks an advisory feed file.
pub fn load_advisory_feed(
    feed_path: &Path,
    sig_path: Option<&Path>,
    pubkey_hex: Option<&str>,
    min_seq: Option<u64>,
) -> Result<AdvisoryFeed, String> {
    let raw = fs::read(feed_path)
        .map_err(|e| format!("failed to read advisory feed {}: {e}", feed_path.display()))?;
    let mut feed = parse_advisory_feed(&raw)?;
    match (sig_path, pubkey_hex) {
        (Some(sp), Some(pk)) => {
            let sig_raw = fs::read(sp).map_err(|e| {
                format!("failed to read advisory signature {}: {e}", sp.display())
            })?;
            verify_advisory_signature(&mut feed, &sig_raw, pk)?;
        }
        (None, Some(_)) => {
            return Err("`--advisory-pubkey` requires `--advisory-sig <path>`".to_owned());
        }
        (Some(_), None) => {
            return Err("`--advisory-sig` requires `--advisory-pubkey <hex>`".to_owned());
        }
        (None, None) => {}
    }
    if let Some(floor) = min_seq {
        if feed.seq < floor {
            return Err(format!(
                "advisory feed rollback rejected: feed seq {} < required min_seq {floor}",
                feed.seq
            ));
        }
    }
    Ok(feed)
}

/// Conservatively matches `ver` against `req`, ensuring prereleases such as
/// `0.1.0-rc.1` still match upper-bound advisories like `<0.1.0`.
fn matches_version_conservative(req: &VersionReq, ver: &Version) -> bool {
    if req.matches(ver) {
        return true;
    }
    if ver.pre.is_empty() || req.comparators.is_empty() {
        return false;
    }
    let base = Version::new(ver.major, ver.minor, ver.patch);
    req.comparators.iter().all(|c| {
        if !c.pre.is_empty() {
            return c.matches(ver);
        }
        let target = Version::new(c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0));
        match c.op {
            Op::Less => match (c.minor, c.patch) {
                (Some(_), Some(_)) => ver < &target,
                (Some(m), None) => (ver.major, ver.minor) < (c.major, m),
                (None, _) => ver.major < c.major,
            },
            Op::LessEq => match (c.minor, c.patch) {
                (Some(_), Some(_)) => ver <= &target,
                (Some(m), None) => (ver.major, ver.minor) <= (c.major, m),
                (None, _) => ver.major <= c.major,
            },
            Op::Greater => match (c.minor, c.patch) {
                (Some(_), Some(_)) => ver > &target,
                (Some(m), None) => (ver.major, ver.minor) > (c.major, m),
                (None, _) => ver.major > c.major,
            },
            Op::GreaterEq => match (c.minor, c.patch) {
                (Some(_), Some(_)) => ver >= &target,
                (Some(m), None) => (ver.major, ver.minor) >= (c.major, m),
                (None, _) => ver.major >= c.major,
            },
            Op::Exact => c.matches(ver),
            Op::Tilde | Op::Caret | Op::Wildcard => c.matches(&base),
            _ => c.matches(&base),
        }
    })
}

/// Strips/escapes terminal control characters (including ESC, CR, LF, BEL, DEL)
/// from untrusted advisory fields before human terminal display.
fn sanitize_terminal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_control() {
            let _ = write!(out, "\\u{{{:04x}}}", ch as u32);
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) fn match_package_advisories(
    feed: &AdvisoryFeed,
    name: &str,
    version: &str,
) -> Result<Vec<AdvisoryMatch>, String> {
    let ver = Version::parse(version)
        .map_err(|e| format!("package `{name}` has invalid semver version `{version}`: {e}"))?;
    let mut matches = Vec::new();
    for adv in &feed.advisories {
        if adv.package == name {
            let req = VersionReq::parse(&adv.affected)
                .map_err(|e| format!("invalid affected range for {}: {e}", adv.id))?;
            if matches_version_conservative(&req, &ver) {
                matches.push(AdvisoryMatch {
                    target_kind: "package".to_owned(),
                    package: name.to_owned(),
                    installed_version: version.to_owned(),
                    advisory: adv.clone(),
                });
            }
        }
    }
    Ok(matches)
}

/// Evaluates `compiler_version` and every package in `lockfile` against `feed`.
pub fn check_advisories(
    feed: &AdvisoryFeed,
    compiler_version: &str,
    lockfile: Option<&Lockfile>,
) -> Result<AdvisoryReport, String> {
    let cmp_ver = Version::parse(compiler_version)
        .map_err(|e| format!("invalid compiler version `{compiler_version}`: {e}"))?;
    let mut matches = Vec::new();
    for adv in &feed.advisories {
        if adv.package == "slime" {
            let req = VersionReq::parse(&adv.affected)
                .map_err(|e| format!("invalid affected range for {}: {e}", adv.id))?;
            if matches_version_conservative(&req, &cmp_ver) {
                matches.push(AdvisoryMatch {
                    target_kind: "compiler".to_owned(),
                    package: "slime".to_owned(),
                    installed_version: compiler_version.to_owned(),
                    advisory: adv.clone(),
                });
            }
        }
    }
    let mut packages_checked = 0usize;
    if let Some(lf) = lockfile {
        for pkg in &lf.packages {
            packages_checked += 1;
            let ver = Version::parse(&pkg.version).map_err(|e| {
                format!(
                    "locked package `{}` has invalid semver version `{}`: {e}",
                    pkg.name, pkg.version
                )
            })?;
            for adv in &feed.advisories {
                if adv.package == pkg.name {
                    let req = VersionReq::parse(&adv.affected)
                        .map_err(|e| format!("invalid affected range for {}: {e}", adv.id))?;
                    if matches_version_conservative(&req, &ver) {
                        matches.push(AdvisoryMatch {
                            target_kind: "package".to_owned(),
                            package: pkg.name.clone(),
                            installed_version: pkg.version.clone(),
                            advisory: adv.clone(),
                        });
                    }
                }
            }
        }
    }
    Ok(AdvisoryReport {
        schema_version: ADVISORY_SCHEMA_VERSION,
        feed_seq: feed.seq,
        feed_sha256: feed.feed_sha256.clone(),
        signature_verified: feed.verified_pubkey.is_some(),
        verified_pubkey: feed.verified_pubkey.clone(),
        compiler_version: compiler_version.to_owned(),
        packages_checked,
        matches,
    })
}

/// Renders a human-readable `slime upgrade` advisory report.
pub fn format_advisory_human(report: &AdvisoryReport) -> String {
    let mut out = String::new();
    let sig = if report.signature_verified { "verified" } else { "unverified" };
    let _ = writeln!(
        out,
        "Slime Advisory Check (compiler={}, packages={}, feed_seq={}, signature={sig})",
        sanitize_terminal(&report.compiler_version),
        report.packages_checked,
        report.feed_seq
    );
    if report.matches.is_empty() {
        let _ = writeln!(out, "  no matching advisories");
        return out;
    }
    for m in &report.matches {
        let fix = m.advisory.fixed.as_deref().unwrap_or("unreleased");
        let _ = writeln!(
            out,
            "  [{}] {} ({} {}@{}, affected={}, fixed={}, status={}): {}",
            m.advisory.severity.as_str(),
            sanitize_terminal(&m.advisory.id),
            sanitize_terminal(&m.target_kind),
            sanitize_terminal(&m.package),
            sanitize_terminal(&m.installed_version),
            sanitize_terminal(&m.advisory.affected),
            sanitize_terminal(fix),
            sanitize_terminal(&m.advisory.status),
            sanitize_terminal(&m.advisory.title)
        );
    }
    out
}

/// Renders a deterministic JSON `slime upgrade` advisory report.
pub fn format_advisory_json(report: &AdvisoryReport) -> String {
    let mut out = String::from("{\n");
    let _ = writeln!(out, "  \"schema_version\": {},", report.schema_version);
    let _ = writeln!(out, "  \"feed_seq\": {},", report.feed_seq);
    let _ = writeln!(out, "  \"feed_sha256\": \"{}\",", json_escape(&report.feed_sha256));
    let _ = writeln!(out, "  \"signature_verified\": {},", report.signature_verified);
    match &report.verified_pubkey {
        Some(pk) => {
            let _ = writeln!(out, "  \"verified_pubkey\": \"{}\",", json_escape(pk));
        }
        None => {
            let _ = writeln!(out, "  \"verified_pubkey\": null,");
        }
    }
    let _ = writeln!(
        out,
        "  \"compiler_version\": \"{}\",",
        json_escape(&report.compiler_version)
    );
    let _ = writeln!(out, "  \"packages_checked\": {},", report.packages_checked);
    let _ = writeln!(out, "  \"blocking\": {},", report.has_blocking());
    out.push_str("  \"matches\": [");
    for (i, m) in report.matches.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("\n    {\n");
        let _ = writeln!(out, "      \"target_kind\": \"{}\",", json_escape(&m.target_kind));
        let _ = writeln!(out, "      \"package\": \"{}\",", json_escape(&m.package));
        let _ = writeln!(
            out,
            "      \"installed_version\": \"{}\",",
            json_escape(&m.installed_version)
        );
        let _ = writeln!(out, "      \"id\": \"{}\",", json_escape(&m.advisory.id));
        let _ = writeln!(out, "      \"severity\": \"{}\",", m.advisory.severity.as_str());
        let _ = writeln!(out, "      \"affected\": \"{}\",", json_escape(&m.advisory.affected));
        match &m.advisory.fixed {
            Some(fx) => {
                let _ = writeln!(out, "      \"fixed\": \"{}\",", json_escape(fx));
            }
            None => {
                let _ = writeln!(out, "      \"fixed\": null,");
            }
        }
        let _ = writeln!(out, "      \"status\": \"{}\",", json_escape(&m.advisory.status));
        let _ = writeln!(out, "      \"title\": \"{}\"", json_escape(&m.advisory.title));
        out.push_str("    }");
    }
    if !report.matches.is_empty() {
        out.push_str("\n  ");
    }
    out.push_str("]\n}\n");
    out
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}
