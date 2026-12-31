//! Reproducible build provenance receipt (`schema_version = 1`).
//!
//! Unsigned payloads and recipe digests never include wall clocks, absolute
//! paths, usernames, hostnames, or PIDs. Platform code-signing variance is
//! recorded strictly separately from the unsigned payload digest.

use crate::commands::json_escape;
use slime_diagnostics::SourceMap;
use slime_llvm::targets::{LinkMode, TargetDescriptor};
use slime_pkg::{sha256_hex, sha256_reader};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnsignedPayload {
    /// Basename only — never an absolute or directory-qualified build path.
    pub(crate) name: String,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

impl UnsignedPayload {
    pub(crate) fn from_file(path: &Path) -> io::Result<Self> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::other("payload path has no UTF-8 basename"))?
            .to_owned();
        let (bytes, sha256) = sha256_reader(File::open(path)?)?;
        Ok(Self { name, bytes, sha256 })
    }
}

/// Code-signing delta tracked separately from the reproducible unsigned payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SigningVariance {
    pub(crate) platform: String,
    pub(crate) signed: bool,
    pub(crate) identity_owner: String,
    pub(crate) algorithm: Option<String>,
    pub(crate) signed_bytes: Option<u64>,
    pub(crate) signed_sha256: Option<String>,
    pub(crate) notes: String,
}

impl SigningVariance {
    pub(crate) fn unsigned(platform: &str, identity_owner: &str, notes: &str) -> Self {
        Self {
            platform: platform.to_owned(),
            signed: false,
            identity_owner: identity_owner.to_owned(),
            algorithm: None,
            signed_bytes: None,
            signed_sha256: None,
            notes: notes.to_owned(),
        }
    }
}

/// Deterministic SHA-256 over compiler crates, runtime sources, and stdlib
/// computed in `crates/slime-cli/build.rs` (works identically with or without `.git`).
pub(crate) const COMPILER_CONTENT_SHA256: &str = env!("SLIME_COMPILER_CONTENT_SHA256");

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecipeInput {
    pub(crate) compiler_digest: String,
    pub(crate) compiler_version: String,
    pub(crate) target: &'static TargetDescriptor,
    pub(crate) link_mode: LinkMode,
    pub(crate) profile: String,
    pub(crate) opt_level: String,
    pub(crate) target_cpu: String,
    pub(crate) features: BTreeSet<String>,
    pub(crate) source_tree_sha256: String,
}

impl RecipeInput {
    pub(crate) fn canonical_json(&self) -> String {
        let feats = self
            .features
            .iter()
            .map(|f| format!("\"{}\"", json_escape(f)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"compiler_digest\":\"{}\",\"compiler_version\":\"{}\",\"cpu_feature_min\":\"{}\",\"data_layout\":\"{}\",\"debug_format\":\"{}\",\"features\":[{feats}],\"link_mode\":\"{}\",\"linker\":\"{}\",\"opt_level\":\"{}\",\"profile\":\"{}\",\"runtime_id\":\"{}\",\"source_tree_sha256\":\"{}\",\"support_tier\":\"{}\",\"target_cpu\":\"{}\",\"target_id\":\"{}\",\"target_triple\":\"{}\",\"usize_rule_id\":\"{}\",\"usize_width_bits\":{}}}",
            json_escape(&self.compiler_digest),
            json_escape(&self.compiler_version),
            json_escape(self.target.cpu_feature_min),
            json_escape(self.target.data_layout),
            json_escape(self.target.debug_format.as_str()),
            json_escape(self.link_mode.as_str()),
            json_escape(self.target.linker),
            json_escape(&self.opt_level),
            json_escape(&self.profile),
            json_escape(self.target.runtime_id),
            json_escape(&self.source_tree_sha256),
            json_escape(self.target.tier.as_str()),
            json_escape(&self.target_cpu),
            json_escape(self.target.id),
            json_escape(self.target.triple),
            json_escape(self.target.usize_rule.rule_id),
            self.target.usize_rule.width_bits,
        )
    }

    pub(crate) fn digest(&self) -> String {
        sha256_hex(self.canonical_json().as_bytes())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BuildProvenance {
    pub(crate) schema_version: u32,
    pub(crate) recipe_sha256: String,
    pub(crate) graph_digest: Option<String>,
    pub(crate) recipe: RecipeInput,
    pub(crate) unsigned_payload: UnsignedPayload,
    pub(crate) signing_variance: SigningVariance,
}

impl BuildProvenance {
    pub(crate) fn new(
        recipe: RecipeInput,
        graph_digest: Option<String>,
        unsigned_payload: UnsignedPayload,
        signing_variance: SigningVariance,
    ) -> Self {
        let recipe_sha256 = recipe.digest();
        Self {
            schema_version: 1,
            recipe_sha256,
            graph_digest,
            recipe,
            unsigned_payload,
            signing_variance,
        }
    }

    pub(crate) fn to_canonical_json(&self) -> String {
        let s = &self.signing_variance;
        let opt_str = |v: &Option<String>| match v {
            Some(val) => format!("\"{}\"", json_escape(val)),
            None => "null".to_owned(),
        };
        let opt_u64 = |v: &Option<u64>| match v {
            Some(val) => val.to_string(),
            None => "null".to_owned(),
        };
        format!(
            "{{\n  \"schema_version\": {},\n  \"recipe_sha256\": \"{}\",\n  \"graph_digest\": {},\n  \"recipe\": {},\n  \"unsigned_payload\": {{\"name\":\"{}\",\"bytes\":{},\"sha256\":\"{}\"}},\n  \"signing_variance\": {{\"platform\":\"{}\",\"signed\":{},\"identity_owner\":\"{}\",\"algorithm\":{},\"signed_bytes\":{},\"signed_sha256\":{},\"notes\":\"{}\"}}\n}}\n",
            self.schema_version,
            json_escape(&self.recipe_sha256),
            opt_str(&self.graph_digest),
            self.recipe.canonical_json(),
            json_escape(&self.unsigned_payload.name),
            self.unsigned_payload.bytes,
            json_escape(&self.unsigned_payload.sha256),
            json_escape(&s.platform),
            s.signed,
            json_escape(&s.identity_owner),
            opt_str(&s.algorithm),
            opt_u64(&s.signed_bytes),
            opt_str(&s.signed_sha256),
            json_escape(&s.notes),
        )
    }
}

/// Normalizes a source file label to a relative POSIX path inside `pkg_root`
/// or its basename when standalone — never retaining host directories.
pub(crate) fn relative_source_name(raw_name: &str, pkg_root: Option<&Path>) -> String {
    let path = Path::new(raw_name);
    pkg_root
        .and_then(|root| path.strip_prefix(root).ok())
        .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| raw_name.replace('\\', "/"))
}

/// Returns a copy of `sources` whose file names omit host directories so
/// release trap messages never embed checkout paths, usernames, or temp dirs.
pub(crate) fn sanitize_trap_sources(sources: &SourceMap, pkg_root: Option<&Path>) -> SourceMap {
    let mut clean = SourceMap::new();
    for file in sources.files() {
        clean.add_file_with_id(
            file.id(),
            relative_source_name(file.name(), pkg_root),
            file.source().to_owned(),
        );
    }
    clean
}

/// Deterministic digest over all compiled source texts using normalized
/// relative paths (when inside `pkg_root`) or basenames only — never host paths.
pub(crate) fn source_tree_sha256(sources: &SourceMap, pkg_root: Option<&Path>) -> String {
    let mut entries: BTreeMap<String, &str> = BTreeMap::new();
    for file in sources.files() {
        entries.insert(relative_source_name(file.name(), pkg_root), file.source());
    }
    let mut buf = Vec::new();
    for (name, src) in entries {
        buf.extend_from_slice(&(name.len() as u64).to_le_bytes());
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(&(src.len() as u64).to_le_bytes());
        buf.extend_from_slice(src.as_bytes());
    }
    sha256_hex(&buf)
}

/// Rejects host paths, temporary staging roots, or caller-supplied ambient
/// tokens (usernames, hostnames, checkout paths, timestamps) in provenance JSON.
pub(crate) fn reject_ambient_leaks(
    provenance: &BuildProvenance,
    forbidden_tokens: &[&str],
) -> Result<(), String> {
    if provenance.unsigned_payload.name.contains('/')
        || provenance.unsigned_payload.name.contains('\\')
    {
        return Err(format!(
            "unsigned payload name must be a basename, got `{}`",
            provenance.unsigned_payload.name
        ));
    }
    let json = provenance.to_canonical_json();
    let defaults = [
        "/Users/",
        "/home/",
        "/tmp/",
        "C:\\Users\\",
        "C:\\\\Users\\\\",
        "/var/folders/",
    ];
    for tok in defaults.iter().chain(forbidden_tokens.iter()) {
        if !tok.is_empty() && json.contains(tok) {
            return Err(format!("provenance leaks ambient detail `{tok}`"));
        }
    }
    Ok(())
}

/// Validates and writes `.slime-native/<stem>.provenance.json`.
pub(crate) fn write_provenance(
    work_dir: &Path,
    stem: &str,
    provenance: &BuildProvenance,
    forbidden_tokens: &[&str],
) -> io::Result<()> {
    reject_ambient_leaks(provenance, forbidden_tokens).map_err(io::Error::other)?;
    fs::create_dir_all(work_dir)?;
    let path = work_dir.join(format!("{stem}.provenance.json"));
    fs::write(path, provenance.to_canonical_json())
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_llvm::targets::lookup_target;

    fn compare_unsigned_rebuilds(
        first: &BuildProvenance,
        second: &BuildProvenance,
    ) -> Result<Option<String>, String> {
        if first.recipe_sha256 != second.recipe_sha256 {
            return Err(format!(
                "recipe mismatch: {} != {}",
                first.recipe_sha256, second.recipe_sha256
            ));
        }
        if first.unsigned_payload.sha256 != second.unsigned_payload.sha256 {
            return Err(format!(
                "unsigned payload mismatch: {} != {}",
                first.unsigned_payload.sha256, second.unsigned_payload.sha256
            ));
        }
        if first.signing_variance.signed_sha256 != second.signing_variance.signed_sha256 {
            return Ok(Some("signing variance differs".to_owned()));
        }
        Ok(None)
    }

    fn sample_recipe(source_hash: &str) -> RecipeInput {
        RecipeInput {
            compiler_digest: COMPILER_CONTENT_SHA256.to_owned(),
            compiler_version: "0.1.0".to_owned(),
            target: lookup_target("x86_64-unknown-linux-gnu").expect("linux x64"),
            link_mode: LinkMode::Dynamic,
            profile: "release".to_owned(),
            opt_level: "-O3".to_owned(),
            target_cpu: "generic".to_owned(),
            features: ["+sse2", "+avx2"].into_iter().map(str::to_owned).collect(),
            source_tree_sha256: source_hash.to_owned(),
        }
    }

    #[test]
    fn compiler_content_digest_is_sha256_and_binds_recipe() {
        assert_eq!(COMPILER_CONTENT_SHA256.len(), 64);
        assert!(COMPILER_CONTENT_SHA256
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert_ne!(COMPILER_CONTENT_SHA256, env!("CARGO_PKG_VERSION"));
        let r1 = sample_recipe(&"a".repeat(64));
        let mut r2 = r1.clone();
        r2.compiler_digest = "0".repeat(64);
        assert_ne!(r1.digest(), r2.digest());
    }

    #[test]
    fn source_tree_digest_ignores_checkout_directory_paths() {
        let mut a = SourceMap::new();
        a.add_file("/opt/build-a/src/main.slime", "fn main() -> i32 { 0 }\n");
        let mut b = SourceMap::new();
        b.add_file("/srv/other-user/work/src/main.slime", "fn main() -> i32 { 0 }\n");
        assert_eq!(
            source_tree_sha256(&a, Some(Path::new("/opt/build-a"))),
            source_tree_sha256(&b, Some(Path::new("/srv/other-user/work")))
        );
    }

    #[test]
    fn reject_ambient_leaks_blocks_paths_and_host_tokens() {
        let prov = BuildProvenance::new(
            sample_recipe(&"a".repeat(64)),
            None,
            UnsignedPayload {
                name: "/opt/build/app".to_owned(),
                bytes: 42,
                sha256: "b".repeat(64),
            },
            SigningVariance::unsigned("linux", "none", "unsigned"),
        );
        assert!(reject_ambient_leaks(&prov, &[]).is_err());

        let clean = BuildProvenance::new(
            sample_recipe(&"a".repeat(64)),
            None,
            UnsignedPayload {
                name: "app".to_owned(),
                bytes: 42,
                sha256: "b".repeat(64),
            },
            SigningVariance::unsigned("macos", "project-owner", "builder-host-01"),
        );
        assert!(reject_ambient_leaks(&clean, &["builder-host-01"]).is_err());
        assert!(reject_ambient_leaks(&clean, &["unrelated-host"]).is_ok());
    }

    #[test]
    fn unsigned_rebuilds_match_while_signing_variance_is_separate() {
        let p1 = BuildProvenance::new(
            sample_recipe(&"c".repeat(64)),
            None,
            UnsignedPayload {
                name: "app".to_owned(),
                bytes: 1024,
                sha256: "d".repeat(64),
            },
            SigningVariance::unsigned("macos", "project-owner", "unsigned"),
        );
        let p2 = BuildProvenance::new(
            sample_recipe(&"c".repeat(64)),
            None,
            UnsignedPayload {
                name: "app".to_owned(),
                bytes: 1024,
                sha256: "d".repeat(64),
            },
            SigningVariance {
                platform: "macos".to_owned(),
                signed: true,
                identity_owner: "project-owner".to_owned(),
                algorithm: Some("Developer ID Application".to_owned()),
                signed_bytes: Some(4096),
                signed_sha256: Some("e".repeat(64)),
                notes: "signed copy".to_owned(),
            },
        );
        assert_eq!(compare_unsigned_rebuilds(&p1, &p2), Ok(Some("signing variance differs".to_owned())));
        let mut altered = p2.clone();
        altered.unsigned_payload.sha256 = "f".repeat(64);
        assert!(compare_unsigned_rebuilds(&p1, &altered).is_err());
    }
}
