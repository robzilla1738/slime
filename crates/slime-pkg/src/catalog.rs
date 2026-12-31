//! Searchable, deterministic local package catalog with symbol/doc/example indexing,
//! transitive grant and target preflight checks, registry provenance, and advisory status.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use slime_diagnostics::{FileId, SourceMap};
use slime_syntax::ast::{Item, ItemKind, UseSuffix, Visibility};
use slime_syntax::parse_ast_with_edition;

use crate::advisory::{match_package_advisories, AdvisoryFeed, AdvisoryMatch};
use crate::hash::{collect_slime_files, native_inputs_digest, scan_package_safety};
use crate::manifest::{DepSource, Edition, Manifest, TargetKind};
use crate::registry::{inspect_registry_catalog, json_escape, RegistryCatalogSnapshot};
use crate::{compile_package_with_sources, CompilePkgOptions};

/// Schema version for serialized [`PackageCatalog`] JSON.
pub const CATALOG_SCHEMA_VERSION: u32 = 1;

/// Configuration for building a local [`PackageCatalog`].
#[derive(Clone, Debug, Default)]
pub struct CatalogOptions {
    /// Local directories to scan recursively for `slime.toml` packages.
    pub roots: Vec<PathBuf>,
    /// Optional hardened local registry directory to verify and index.
    pub registry: Option<PathBuf>,
    /// Optional advisory feed to match against indexed package versions.
    pub advisory_feed: Option<AdvisoryFeed>,
    /// When `true`, type-checks packages to record MIR instruction counts.
    pub compile_interfaces: bool,
    /// Host target used when computing optional type-checked interfaces.
    pub host_target: TargetKind,
}

/// Public symbol category indexed in a catalog entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SymbolKind {
    /// Public function.
    Fn,
    /// Public struct.
    Struct,
    /// Public enum.
    Enum,
    /// Public trait.
    Trait,
    /// Public constant.
    Const,
    /// Public type alias.
    TypeAlias,
    /// Public capability interface.
    Capability,
    /// Public `pub use` re-export.
    Reexport,
}

impl SymbolKind {
    /// Canonical lowercase label.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fn => "fn",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Const => "const",
            Self::TypeAlias => "type",
            Self::Capability => "capability",
            Self::Reexport => "reexport",
        }
    }
}

/// One public symbol extracted from a package's source tree or interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogSymbol {
    /// Symbol name.
    pub name: String,
    /// Symbol kind.
    pub kind: SymbolKind,
    /// Concise signature text when available.
    pub signature: String,
    /// Joined outer doc comments (`///`), if present.
    pub doc: Option<String>,
    /// Direct `uses` capabilities declared on this symbol.
    pub needs: Vec<String>,
    /// Whether marked `@no_alloc`.
    pub no_alloc: bool,
}

/// Example category discovered in a package.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExampleKind {
    /// File under `examples/`.
    ExampleFile,
    /// Declared `[[bin]]` target.
    Bin,
    /// In-package `test` block or `[[test]]` target.
    Test,
}

impl ExampleKind {
    /// Canonical lowercase label.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExampleFile => "example",
            Self::Bin => "bin",
            Self::Test => "test",
        }
    }
}

/// Runnable example, binary, or test entry belonging to a package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogExample {
    /// Display name.
    pub name: String,
    /// Relative path inside the package.
    pub path: String,
    /// Entry category.
    pub kind: ExampleKind,
}

/// Published release version tracked in a hardened registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogVersion {
    /// Semantic version string.
    pub version: String,
    /// Content-addressed package tree SHA-256.
    pub sha256: String,
    /// Native input digest, if any native files are present.
    pub native_inputs_sha256: Option<String>,
    /// Signed public-log yank status.
    pub yanked: bool,
    /// Public log sequence number of this release.
    pub log_seq: u64,
    /// Lowercase hex Ed25519 key that signed this release.
    pub signer_pubkey: String,
}

/// Registry provenance and ownership state for a catalog entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogRegistryInfo {
    /// Whether the backing registry log verified cleanly.
    pub verified: bool,
    /// Current owner public key (lowercase hex).
    pub owner_pubkey: Option<String>,
    /// Keys revoked for this package name (lowercase hex).
    pub revoked_keys: Vec<String>,
    /// Registry log head sequence.
    pub log_seq: u64,
    /// Registry log head hash.
    pub log_head_hash: String,
    /// Registry log signing key.
    pub log_pubkey: String,
    /// All logged versions sorted by semver.
    pub versions: Vec<CatalogVersion>,
}

/// Honest documentation and maintenance indicators (never fabricated).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogMaintenance {
    /// Language edition declared in `slime.toml`.
    pub edition: Edition,
    /// Count of in-package `test` blocks and `[[test]]` entries.
    pub test_count: usize,
    /// Count of quantified `forall` property tests.
    pub forall_test_count: usize,
    /// Whether `README.md` exists in the package root.
    pub has_readme: bool,
    /// Whether `[package] license` is explicitly declared.
    pub has_license: bool,
    /// Whether `[package] slime` compatibility range is explicitly declared.
    pub has_slime_compat: bool,
    /// Whether any `examples/` or `[[bin]]` example exists.
    pub has_examples: bool,
    /// First non-heading summary paragraph from `README.md`, if present.
    pub readme_summary: Option<String>,
    /// Total lines in `README.md`.
    pub readme_lines: usize,
    /// Count of public symbols carrying `///` documentation.
    pub documented_symbols: usize,
}

/// Measured footprint of a package tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogSize {
    /// Total bytes across `slime.toml` and `.slime` files.
    pub source_bytes: usize,
    /// Total bytes across native source/header/object/archive files.
    pub native_bytes: usize,
    /// Count of non-blank lines across `.slime` files.
    pub non_blank_loc: usize,
    /// Count of `.slime` files (plus `slime.toml`).
    pub file_count: usize,
    /// Lowered MIR instruction count when `compile_interfaces` succeeded.
    pub mir_instructions: Option<usize>,
}

/// One discovered package inside a [`PackageCatalog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    /// Canonical package name.
    pub name: String,
    /// Version string.
    pub version: String,
    /// Sanitized relative path inside the scanned root (or `registry:<name>@<version>`).
    pub rel_path: String,
    /// Declared supported targets.
    pub targets: Vec<TargetKind>,
    /// Explicit `[package] license`, if declared.
    pub license: Option<String>,
    /// Explicit `[package] slime` compatibility range, if declared.
    pub slime_requirement: Option<String>,
    /// Whether `[package] trusted = true`.
    pub trusted: bool,
    /// Package names in the transitive closure declaring `trusted = true` or foreign native inputs.
    pub trusted_modules: Vec<String>,
    /// Direct capabilities declared by non-test items in this package.
    pub direct_capabilities: Vec<String>,
    /// Union of capabilities across this package and resolvable transitive path dependencies.
    pub transitive_capabilities: Vec<String>,
    /// Direct dependency names (`dep_name -> source_kind`).
    pub direct_deps: BTreeMap<String, String>,
    /// Transitive dependency names reached via local path manifests.
    pub transitive_deps: Vec<String>,
    /// Direct native link libraries.
    pub links: Vec<String>,
    /// Transitive native link libraries.
    pub transitive_links: Vec<String>,
    /// Direct host tools.
    pub host_tools: Vec<String>,
    /// Transitive host tools.
    pub transitive_host_tools: Vec<String>,
    /// Shortest dependency path introducing each transitive capability, link, host tool, or trust boundary.
    pub grant_paths: BTreeMap<String, Vec<String>>,
    /// Number of native input files inside this package.
    pub native_input_count: usize,
    /// Digest over sorted native input files, if any.
    pub native_inputs_sha256: Option<String>,
    /// Undeclared build/install hooks found inside the package.
    pub install_actions: Vec<String>,
    /// Forbidden symlinks found inside the package.
    pub symlinks: Vec<String>,
    /// Public symbols extracted from source files.
    pub symbols: Vec<CatalogSymbol>,
    /// Examples, binaries, and tests discovered in the package.
    pub examples: Vec<CatalogExample>,
    /// Documentation and maintenance indicators.
    pub maintenance: CatalogMaintenance,
    /// Measured source and native footprint.
    pub size: CatalogSize,
    /// Verified registry ownership/version/yank provenance when indexed from a registry.
    pub registry: Option<CatalogRegistryInfo>,
    /// Matching security advisories from the supplied feed.
    pub advisories: Vec<AdvisoryMatch>,
}

impl CatalogEntry {
    /// Returns `true` when this package or its transitive closure contains foreign code.
    pub fn is_foreign(&self) -> bool {
        self.trusted
            || !self.trusted_modules.is_empty()
            || !self.transitive_links.is_empty()
            || self.native_input_count > 0
    }

    /// Returns `true` when no capabilities, foreign trust boundaries, links, or host tools are required.
    pub fn is_grant_free(&self) -> bool {
        self.transitive_capabilities.is_empty()
            && !self.is_foreign()
            && self.transitive_host_tools.is_empty()
            && self.install_actions.is_empty()
            && self.symlinks.is_empty()
    }

    /// Returns `true` when `target` is declared in this package's supported target list.
    pub fn supports_target(&self, target: TargetKind) -> bool {
        self.targets.contains(&target)
    }
}

/// Summary status of an indexed hardened registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogRegistryStatus {
    /// Whether the registry log verified cleanly.
    pub verified: bool,
    /// Log head sequence number.
    pub seq: u64,
    /// Log head hash.
    pub head_hash: String,
    /// Log signing public key.
    pub log_pubkey: String,
    /// Total verified releases in the registry.
    pub release_count: usize,
    /// Total signed yanks in the registry.
    pub yanked_count: usize,
    /// Total revoked keys in the registry.
    pub revoked_key_count: usize,
}

/// Honest error recorded when a candidate package fails to load or verify.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogFailure {
    /// Sanitized relative path.
    pub rel_path: String,
    /// Failure description.
    pub error: String,
}

/// Complete deterministic local catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageCatalog {
    /// Always [`CATALOG_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Verified registry log status when a registry was inspected.
    pub registry_status: Option<CatalogRegistryStatus>,
    /// Excluded fixture manifests under `/tests/`.
    pub excluded_fixtures: Vec<String>,
    /// Indexed packages sorted lexicographically by `(name, version, rel_path)`.
    pub entries: Vec<CatalogEntry>,
    /// Packages that failed manifest/source/safety loading.
    pub failures: Vec<CatalogFailure>,
}

/// Query and filter specification for [`search_catalog`].
#[derive(Clone, Debug, Default)]
pub struct CatalogQuery {
    /// Free-text operation or symbol search terms (whitespace-separated).
    pub text: String,
    /// Require support for this compilation target.
    pub target: Option<TargetKind>,
    /// Keep only grant-free packages.
    pub grant_free_only: bool,
    /// Exclude `trusted = true` or foreign-code packages.
    pub exclude_trusted: bool,
    /// Optional capability ceiling (reject packages needing capabilities outside this set).
    pub max_capabilities: Option<BTreeSet<String>>,
    /// Filter by exact declared license string.
    pub license: Option<String>,
    /// Filter by declared language edition.
    pub edition: Option<Edition>,
    /// Exclude versions marked yanked in the registry log.
    pub exclude_yanked: bool,
    /// Exclude packages with `high` or `critical` advisories.
    pub exclude_blocking_advisories: bool,
}

/// One ranked match returned by [`search_catalog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogSearchHit {
    /// Matched package name.
    pub name: String,
    /// Matched package version.
    pub version: String,
    /// Deterministic relevance score (0 for empty query).
    pub score: u32,
    /// Short explanations of why the entry matched.
    pub reasons: Vec<String>,
    /// Matching public symbol names.
    pub matched_symbols: Vec<String>,
    /// Whether the entry supports the requested `target` (or `true` when unconstrained).
    pub supported_on_target: bool,
}

/// Pre-install safety, target, ownership, advisory, and grant decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallPreflight {
    /// Package name.
    pub package: String,
    /// Checked version string.
    pub version: String,
    /// Requested host target.
    pub host_target: TargetKind,
    /// Whether the package declares support for `host_target`.
    pub supported_target: bool,
    /// Whether the selected version is yanked in the signed public log.
    pub yanked: bool,
    /// Whether the release signer or current owner key is revoked.
    pub owner_revoked: bool,
    /// Blocking (`high` / `critical`) advisories affecting this version.
    pub blocking_advisories: Vec<String>,
    /// Ungranted capabilities mapped to shortest dependency path.
    pub missing_capabilities: BTreeMap<String, Vec<String>>,
    /// Foreign/`trusted` modules requiring `allow_trusted = true`.
    pub requires_trusted: Vec<String>,
    /// Ungranted host tools mapped to shortest dependency path.
    pub missing_host_tools: BTreeMap<String, Vec<String>>,
    /// Ungranted native links mapped to shortest dependency path.
    pub missing_links: BTreeMap<String, Vec<String>>,
    /// Undeclared install actions blocking passive install.
    pub install_actions: Vec<String>,
    /// Forbidden symlinks blocking install.
    pub symlinks: Vec<String>,
    /// `true` only when every check passed.
    pub allowed: bool,
    /// Clear human-readable reasons for any denial.
    pub reasons: Vec<String>,
}

/// Builds a deterministic, path-sanitized local catalog from package roots and/or a verified registry.
pub fn build_local_catalog(options: &CatalogOptions) -> Result<PackageCatalog, String> {
    let mut excluded_fixtures = Vec::new();
    let mut failures = Vec::new();
    let mut entries = Vec::new();

    let registry_snap = match &options.registry {
        Some(reg_dir) => Some(inspect_registry_catalog(reg_dir)?),
        None => None,
    };
    let registry_status = registry_snap.as_ref().map(|snap| CatalogRegistryStatus {
        verified: true,
        seq: snap.seq,
        head_hash: snap.head_hash.clone(),
        log_pubkey: snap.log_pubkey.clone(),
        release_count: snap.release_count,
        yanked_count: snap.yanked_count,
        revoked_key_count: snap.revoked.len(),
    });

    for root in &options.roots {
        let mut manifests = Vec::new();
        discover_manifests(root, root, &mut manifests, &mut excluded_fixtures)?;
        manifests.sort();
        for (rel_manifest, abs_dir) in manifests {
            let rel_dir = rel_manifest
                .strip_suffix("/slime.toml")
                .or_else(|| rel_manifest.strip_suffix("slime.toml"))
                .unwrap_or(&rel_manifest)
                .trim_end_matches('/')
                .to_owned();
            let display_path = if rel_dir.is_empty() {
                root.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(".")
                    .to_owned()
            } else {
                rel_dir
            };
            match index_package_dir(
                &abs_dir,
                &display_path,
                registry_snap.as_ref(),
                options.advisory_feed.as_ref(),
                options.compile_interfaces,
                options.host_target,
            ) {
                Ok(Some(entry)) => entries.push(entry),
                Ok(None) => {}
                Err(error) => failures.push(CatalogFailure {
                    rel_path: display_path,
                    error,
                }),
            }
        }
    }

    if let Some(snap) = &registry_snap {
        let indexed_names: BTreeSet<String> = entries.iter().map(|e| e.name.clone()).collect();
        for (name, versions) in &snap.releases {
            if indexed_names.contains(name) {
                continue;
            }
            let Some(latest) = versions.last() else { continue };
            let rel_path = format!("registry:{name}@{}", latest.version);
            match index_package_dir(
                &latest.content_path,
                &rel_path,
                Some(snap),
                options.advisory_feed.as_ref(),
                options.compile_interfaces,
                options.host_target,
            ) {
                Ok(Some(entry)) => entries.push(entry),
                Ok(None) => {}
                Err(error) => failures.push(CatalogFailure { rel_path, error }),
            }
        }
    }

    excluded_fixtures.sort();
    excluded_fixtures.dedup();
    entries.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.version.cmp(&b.version))
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
    failures.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

    Ok(PackageCatalog {
        schema_version: CATALOG_SCHEMA_VERSION,
        registry_status,
        excluded_fixtures,
        entries,
        failures,
    })
}

/// Deterministic, explainable search across catalog names, symbols, doc comments, examples, and deps.
pub fn search_catalog(catalog: &PackageCatalog, query: &CatalogQuery) -> Vec<CatalogSearchHit> {
    let tokens: Vec<String> = query
        .text
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|t| !t.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let full_query = query.text.trim().to_ascii_lowercase();

    let mut hits = Vec::new();
    for entry in &catalog.entries {
        if let Some(target) = query.target {
            if !entry.supports_target(target) {
                continue;
            }
        }
        if query.grant_free_only && !entry.is_grant_free() {
            continue;
        }
        if query.exclude_trusted && entry.is_foreign() {
            continue;
        }
        if let Some(allowed) = &query.max_capabilities {
            if entry
                .transitive_capabilities
                .iter()
                .any(|c| !allowed.contains(c))
            {
                continue;
            }
        }
        if let Some(license) = &query.license {
            if entry.license.as_deref() != Some(license.as_str()) {
                continue;
            }
        }
        if let Some(edition) = query.edition {
            if entry.maintenance.edition != edition {
                continue;
            }
        }
        if query.exclude_yanked && is_version_yanked(entry, &entry.version) {
            continue;
        }
        if query.exclude_blocking_advisories
            && entry.advisories.iter().any(|a| a.advisory.severity.is_blocking())
        {
            continue;
        }

        let (score, reasons, matched_symbols) = score_entry(entry, &full_query, &tokens);
        if !tokens.is_empty() && score == 0 {
            continue;
        }
        hits.push(CatalogSearchHit {
            name: entry.name.clone(),
            version: entry.version.clone(),
            score,
            reasons,
            matched_symbols,
            supported_on_target: query.target.map_or(true, |t| entry.supports_target(t)),
        });
    }

    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.version.cmp(&b.version))
    });
    hits
}

/// Evaluates whether installing `entry` on `host_target` with explicit grants is permitted.
pub fn check_install_eligibility(
    entry: &CatalogEntry,
    host_target: TargetKind,
    version: Option<&str>,
    granted_caps: &BTreeSet<String>,
    allow_trusted: bool,
    allow_host_tools: &BTreeSet<String>,
    allow_links: Option<&BTreeSet<String>>,
) -> InstallPreflight {
    let target_ver = version.unwrap_or(&entry.version);
    let supported_target = entry.supports_target(host_target);
    let mut yanked = false;
    let mut owner_revoked = false;
    if let Some(reg) = &entry.registry {
        if let Some(ver_info) = reg.versions.iter().find(|v| v.version == target_ver) {
            yanked = ver_info.yanked;
            owner_revoked = reg.revoked_keys.contains(&ver_info.signer_pubkey);
        }
        if let Some(owner) = &reg.owner_pubkey {
            if reg.revoked_keys.contains(owner) {
                owner_revoked = true;
            }
        }
    }

    let blocking_advisories: Vec<String> = entry
        .advisories
        .iter()
        .filter(|m| m.installed_version == target_ver && m.advisory.severity.is_blocking())
        .map(|m| m.advisory.id.clone())
        .collect();

    let mut missing_capabilities = BTreeMap::new();
    for cap in &entry.transitive_capabilities {
        if !granted_caps.contains(cap) {
            let path = entry
                .grant_paths
                .get(&format!("cap:{cap}"))
                .cloned()
                .unwrap_or_else(|| vec![entry.name.clone()]);
            missing_capabilities.insert(cap.clone(), path);
        }
    }
    let requires_trusted = if entry.is_foreign() && !allow_trusted {
        if entry.trusted_modules.is_empty() {
            vec![entry.name.clone()]
        } else {
            entry.trusted_modules.clone()
        }
    } else {
        Vec::new()
    };
    let mut missing_host_tools = BTreeMap::new();
    for tool in &entry.transitive_host_tools {
        if !allow_host_tools.contains(tool) {
            let path = entry
                .grant_paths
                .get(&format!("host_tool:{tool}"))
                .cloned()
                .unwrap_or_else(|| vec![entry.name.clone()]);
            missing_host_tools.insert(tool.clone(), path);
        }
    }
    let mut missing_links = BTreeMap::new();
    if let Some(allowed) = allow_links {
        for link in &entry.transitive_links {
            if !allowed.contains(link) {
                let path = entry
                    .grant_paths
                    .get(&format!("link:{link}"))
                    .cloned()
                    .unwrap_or_else(|| vec![entry.name.clone()]);
                missing_links.insert(link.clone(), path);
            }
        }
    }

    let mut reasons = Vec::new();
    if !supported_target {
        let supported: Vec<&str> = entry.targets.iter().map(|t| t.as_str()).collect();
        reasons.push(format!(
            "unsupported host target `{}` for `{}@{target_ver}` (supports [{}])",
            host_target.as_str(),
            entry.name,
            supported.join(", ")
        ));
    }
    if yanked {
        reasons.push(format!(
            "version `{}@{target_ver}` is yanked in the signed registry public log",
            entry.name
        ));
    }
    if owner_revoked {
        reasons.push(format!(
            "owner or release signing key for `{}@{target_ver}` is revoked",
            entry.name
        ));
    }
    for adv_id in &blocking_advisories {
        reasons.push(format!("blocking security advisory `{adv_id}` matches `{}@{target_ver}`", entry.name));
    }
    if !entry.install_actions.is_empty() {
        reasons.push(format!(
            "undeclared install actions forbidden: [{}]",
            entry.install_actions.join(", ")
        ));
    }
    if !entry.symlinks.is_empty() {
        reasons.push(format!("symlinks forbidden: [{}]", entry.symlinks.join(", ")));
    }
    for (cap, path) in &missing_capabilities {
        reasons.push(format!(
            "missing capability grant `{cap}` required via {}",
            path.join(" -> ")
        ));
    }
    if !requires_trusted.is_empty() {
        reasons.push(format!(
            "requires `allow_trusted = true` for foreign/trusted closure [{}]",
            requires_trusted.join(", ")
        ));
    }
    for (tool, path) in &missing_host_tools {
        reasons.push(format!(
            "missing host_tools grant `{tool}` required via {}",
            path.join(" -> ")
        ));
    }
    for (link, path) in &missing_links {
        reasons.push(format!(
            "native link `{link}` not in allow_links (via {})",
            path.join(" -> ")
        ));
    }

    InstallPreflight {
        package: entry.name.clone(),
        version: target_ver.to_owned(),
        host_target,
        supported_target,
        yanked,
        owner_revoked,
        blocking_advisories,
        missing_capabilities,
        requires_trusted,
        missing_host_tools,
        missing_links,
        install_actions: entry.install_actions.clone(),
        symlinks: entry.symlinks.clone(),
        allowed: reasons.is_empty(),
        reasons,
    }
}

impl PackageCatalog {
    /// Formats deterministic, path-sanitized JSON (`schema_version: 1`).
    pub fn to_json(&self) -> String {
        let reg = match &self.registry_status {
            Some(s) => format!(
                r#"{{"verified":{},"seq":{},"head_hash":"{}","log_pubkey":"{}","release_count":{},"yanked_count":{},"revoked_key_count":{}}}"#,
                s.verified,
                s.seq,
                json_escape(&s.head_hash),
                json_escape(&s.log_pubkey),
                s.release_count,
                s.yanked_count,
                s.revoked_key_count
            ),
            None => "null".to_owned(),
        };
        let entries: Vec<String> = self.entries.iter().map(entry_to_json).collect();
        let failures: Vec<String> = self
            .failures
            .iter()
            .map(|f| {
                format!(
                    r#"{{"rel_path":"{}","error":"{}"}}"#,
                    json_escape(&f.rel_path),
                    json_escape(&f.error)
                )
            })
            .collect();
        format!(
            r#"{{"schema_version":{},"registry_status":{reg},"excluded_fixtures":[{}],"entries":[{}],"failures":[{}]}}"#,
            self.schema_version,
            json_str_list(&self.excluded_fixtures),
            entries.join(","),
            failures.join(","),
        )
    }

    /// Formats a compact human-readable catalog summary.
    pub fn to_human(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Slime Local Catalog ({} package(s), {} excluded fixture(s), {} failure(s))",
            self.entries.len(),
            self.excluded_fixtures.len(),
            self.failures.len()
        );
        if let Some(s) = &self.registry_status {
            let _ = writeln!(
                out,
                "  registry: verified={} seq={} releases={} yanked={} revoked_keys={}",
                s.verified, s.seq, s.release_count, s.yanked_count, s.revoked_key_count
            );
        }
        for e in &self.entries {
            let targets: Vec<&str> = e.targets.iter().map(|t| t.as_str()).collect();
            let trust = if e.is_foreign() { "FOREIGN/TRUSTED" } else { "sandboxed" };
            let caps = if e.transitive_capabilities.is_empty() {
                "grant-free".to_owned()
            } else {
                format!("caps=[{}]", e.transitive_capabilities.join(", "))
            };
            let _ = writeln!(
                out,
                "  {}@{} [{}] ({trust}, {caps}, {} syms, {} B, {} loc)",
                e.name,
                e.version,
                targets.join(","),
                e.symbols.len(),
                e.size.source_bytes,
                e.size.non_blank_loc
            );
        }
        for f in &self.failures {
            let _ = writeln!(out, "  FAILED {}: {}", f.rel_path, f.error);
        }
        out
    }
}

impl CatalogEntry {
    /// Formats deterministic, path-sanitized JSON for a single catalog entry.
    pub fn to_json(&self) -> String {
        entry_to_json(self)
    }

    /// Formats a detailed human-readable package summary.
    pub fn to_human(&self) -> String {
        let mut out = String::new();
        let targets: Vec<&str> = self.targets.iter().map(|t| t.as_str()).collect();
        let _ = writeln!(out, "{}@{} [{}]", self.name, self.version, targets.join(", "));
        if let Some(summary) = &self.maintenance.readme_summary {
            let _ = writeln!(out, "  summary: {summary}");
        }
        let _ = writeln!(
            out,
            "  size: {} B source, {} non-blank loc, {} file(s)",
            self.size.source_bytes, self.size.non_blank_loc, self.size.file_count
        );
        let caps = if self.transitive_capabilities.is_empty() {
            "none (grant-free)".to_owned()
        } else {
            self.transitive_capabilities.join(", ")
        };
        let _ = writeln!(out, "  capabilities: {caps}");
        let _ = writeln!(
            out,
            "  trust: foreign={} trusted_modules=[{}] links=[{}] host_tools=[{}]",
            self.is_foreign(),
            self.trusted_modules.join(", "),
            self.transitive_links.join(", "),
            self.transitive_host_tools.join(", ")
        );
        if let Some(reg) = &self.registry {
            let owner_revoked = reg
                .owner_pubkey
                .as_deref()
                .is_some_and(|k| reg.revoked_keys.iter().any(|r| r == k));
            let _ = writeln!(
                out,
                "  registry: owner={} owner_revoked={} revoked_keys={} versions={}",
                reg.owner_pubkey.as_deref().unwrap_or("none"),
                owner_revoked,
                reg.revoked_keys.len(),
                reg.versions.len()
            );
        }
        if !self.advisories.is_empty() {
            let ids: Vec<&str> = self.advisories.iter().map(|a| a.advisory.id.as_str()).collect();
            let _ = writeln!(out, "  advisories: [{}]", ids.join(", "));
        }
        let _ = writeln!(out, "  symbols ({}):", self.symbols.len());
        for sym in &self.symbols {
            let doc = sym.doc.as_deref().unwrap_or("");
            if doc.is_empty() {
                let _ = writeln!(out, "    {}", sym.signature);
            } else {
                let _ = writeln!(out, "    {}  // {doc}", sym.signature);
            }
        }
        if !self.examples.is_empty() {
            let _ = writeln!(out, "  examples ({}):", self.examples.len());
            for ex in &self.examples {
                let _ = writeln!(out, "    {}", ex.path);
            }
        }
        out
    }
}

impl CatalogSearchHit {
    /// Formats deterministic JSON for a ranked catalog search hit.
    pub fn to_json(&self) -> String {
        format!(
            r#"{{"name":"{}","version":"{}","score":{},"supported_on_target":{},"reasons":[{}],"matched_symbols":[{}]}}"#,
            json_escape(&self.name),
            json_escape(&self.version),
            self.score,
            self.supported_on_target,
            json_str_list(&self.reasons),
            json_str_list(&self.matched_symbols),
        )
    }
}

impl InstallPreflight {
    /// Formats deterministic JSON for an install trust/preflight decision.
    pub fn to_json(&self) -> String {
        let fmt_paths = |map: &BTreeMap<String, Vec<String>>| -> String {
            let items: Vec<String> = map
                .iter()
                .map(|(k, path)| format!(r#""{}":[{}]"#, json_escape(k), json_str_list(path)))
                .collect();
            format!("{{{}}}", items.join(","))
        };
        format!(
            r#"{{"package":"{}","version":"{}","host_target":"{}","allowed":{},"supported_target":{},"yanked":{},"owner_revoked":{},"blocking_advisories":[{}],"missing_capabilities":{},"requires_trusted":[{}],"missing_host_tools":{},"missing_links":{},"install_actions":[{}],"symlinks":[{}],"reasons":[{}]}}"#,
            json_escape(&self.package),
            json_escape(&self.version),
            self.host_target.as_str(),
            self.allowed,
            self.supported_target,
            self.yanked,
            self.owner_revoked,
            json_str_list(&self.blocking_advisories),
            fmt_paths(&self.missing_capabilities),
            json_str_list(&self.requires_trusted),
            fmt_paths(&self.missing_host_tools),
            fmt_paths(&self.missing_links),
            json_str_list(&self.install_actions),
            json_str_list(&self.symlinks),
            json_str_list(&self.reasons),
        )
    }

    /// Formats a human-readable pre-install trust decision.
    pub fn to_human(&self) -> String {
        let mut out = String::new();
        let verdict = if self.allowed { "ALLOWED" } else { "BLOCKED" };
        let _ = writeln!(
            out,
            "trust {}@{} ({}): {verdict}",
            self.package,
            self.version,
            self.host_target.as_str()
        );
        for reason in &self.reasons {
            let _ = writeln!(out, "  - {reason}");
        }
        out
    }
}

fn is_version_yanked(entry: &CatalogEntry, version: &str) -> bool {
    entry
        .registry
        .as_ref()
        .is_some_and(|r| r.versions.iter().any(|v| v.version == version && v.yanked))
}

fn score_entry(entry: &CatalogEntry, full_query: &str, tokens: &[String]) -> (u32, Vec<String>, Vec<String>) {
    if tokens.is_empty() {
        return (0, Vec::new(), Vec::new());
    }
    let name_lc = entry.name.to_ascii_lowercase();
    let readme_lc = entry
        .maintenance
        .readme_summary
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut score = 0u32;
    let mut reasons = BTreeSet::new();
    let mut matched_symbols = BTreeSet::new();

    if name_lc == full_query {
        score += 100;
        reasons.insert("exact package name".to_owned());
    } else if !full_query.is_empty() && name_lc.starts_with(full_query) {
        score += 40;
        reasons.insert("package name prefix".to_owned());
    }

    for tok in tokens {
        let mut tok_hit = false;
        if name_lc.contains(tok) {
            score += 25;
            reasons.insert("package name".to_owned());
            tok_hit = true;
        }
        for sym in &entry.symbols {
            let sym_lc = sym.name.to_ascii_lowercase();
            let sig_lc = sym.signature.to_ascii_lowercase();
            let doc_lc = sym.doc.as_deref().unwrap_or_default().to_ascii_lowercase();
            if sym_lc == *tok {
                score += 60;
                matched_symbols.insert(sym.name.clone());
                reasons.insert("exact symbol".to_owned());
                tok_hit = true;
            } else if sym_lc.contains(tok) {
                score += 20;
                matched_symbols.insert(sym.name.clone());
                reasons.insert("symbol name".to_owned());
                tok_hit = true;
            } else if sig_lc.contains(tok) || doc_lc.contains(tok) {
                score += 12;
                matched_symbols.insert(sym.name.clone());
                reasons.insert("symbol doc/signature".to_owned());
                tok_hit = true;
            }
        }
        if readme_lc.contains(tok) {
            score += 10;
            reasons.insert("readme".to_owned());
            tok_hit = true;
        }
        if entry
            .examples
            .iter()
            .any(|ex| ex.name.to_ascii_lowercase().contains(tok) || ex.path.to_ascii_lowercase().contains(tok))
        {
            score += 6;
            reasons.insert("example".to_owned());
            tok_hit = true;
        }
        if entry.direct_deps.keys().any(|d| d.to_ascii_lowercase().contains(tok)) {
            score += 6;
            reasons.insert("dependency".to_owned());
            tok_hit = true;
        }
        if !tok_hit {
            return (0, Vec::new(), Vec::new());
        }
    }

    (
        score,
        reasons.into_iter().collect(),
        matched_symbols.into_iter().collect(),
    )
}

fn discover_manifests(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
    excluded: &mut Vec<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to scan directory {}: {e}", dir.display()))?;
    for item in entries {
        let item = item.map_err(|e| format!("failed to read directory entry: {e}"))?;
        let name = item.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), ".git" | ".slime" | "target") {
            continue;
        }
        let path = item.path();
        let ft = item
            .file_type()
            .map_err(|e| format!("failed to inspect {}: {e}", path.display()))?;
        if ft.is_dir() {
            discover_manifests(root, &path, out, excluded)?;
        } else if ft.is_file() && name_str == "slime.toml" {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if rel.split('/').any(|seg| seg == "tests") {
                excluded.push(rel);
            } else {
                out.push((rel, dir.to_path_buf()));
            }
        }
    }
    Ok(())
}

pub(crate) fn index_package_dir(
    pkg_dir: &Path,
    rel_path: &str,
    registry_snap: Option<&RegistryCatalogSnapshot>,
    advisory_feed: Option<&AdvisoryFeed>,
    compile_interfaces: bool,
    host_target: TargetKind,
) -> Result<Option<CatalogEntry>, String> {
    let manifest = Manifest::load(&pkg_dir.join("slime.toml"))?;
    let Some(meta) = &manifest.package else {
        return Ok(None);
    };

    let safety = scan_package_safety(pkg_dir)?;
    let native_bytes = safety
        .native_inputs
        .keys()
        .filter_map(|rel| fs::metadata(pkg_dir.join(rel)).ok().map(|m| m.len() as usize))
        .sum();
    let native_inputs_sha256 = native_inputs_digest(&safety.native_inputs);

    let mut slime_files = Vec::new();
    collect_slime_files(pkg_dir, pkg_dir, &mut slime_files)?;
    slime_files.sort();

    let manifest_bytes = fs::metadata(pkg_dir.join("slime.toml"))
        .map(|m| m.len() as usize)
        .unwrap_or(0);
    let mut source_bytes = manifest_bytes;
    let mut non_blank_loc = 0usize;
    let mut file_count = 1usize;
    let mut symbols = Vec::new();
    let mut examples = Vec::new();
    let mut direct_caps = BTreeSet::new();
    let mut test_count = manifest.tests.len();
    let mut forall_test_count = 0usize;

    for rel in &slime_files {
        let full = pkg_dir.join(rel);
        let text = match fs::read_to_string(&full) {
            Ok(t) => t,
            Err(e) => return Err(format!("failed to read `{rel}`: {e}")),
        };
        source_bytes += text.len();
        non_blank_loc += text.lines().filter(|l| !l.trim().is_empty()).count();
        file_count += 1;

        let is_example_file = rel.starts_with("examples/");
        let is_test_file = rel.split('/').any(|seg| seg == "tests");
        if is_example_file {
            examples.push(CatalogExample {
                name: Path::new(rel)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(rel)
                    .to_owned(),
                path: rel.clone(),
                kind: ExampleKind::ExampleFile,
            });
            continue;
        }
        if is_test_file {
            continue;
        }
        let parsed = parse_ast_with_edition(FileId(0), &text, meta.edition);
        let module_doc = join_docs(&parsed.module.inner_docs);
        extract_items(
            &parsed.module.items,
            module_doc.as_deref(),
            rel,
            &mut symbols,
            &mut examples,
            &mut direct_caps,
            &mut test_count,
            &mut forall_test_count,
        );
    }

    for bin in &manifest.bins {
        examples.push(CatalogExample {
            name: bin.name.clone(),
            path: bin.path.to_string_lossy().replace('\\', "/"),
            kind: ExampleKind::Bin,
        });
    }
    symbols.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.kind.cmp(&b.kind)));
    symbols.dedup_by(|a, b| a.name == b.name && a.kind == b.kind && a.signature == b.signature);
    examples.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });

    let readme_path = pkg_dir.join("README.md");
    let (has_readme, readme_lines, readme_summary) = if readme_path.is_file() {
        let text = fs::read_to_string(&readme_path)
            .map_err(|e| format!("failed to read README.md: {e}"))?;
        let lines = text.lines().count();
        (true, lines, first_readme_paragraph(&text))
    } else {
        (false, 0, None)
    };
    let has_examples = examples
        .iter()
        .any(|e| matches!(e.kind, ExampleKind::ExampleFile | ExampleKind::Bin));
    let documented_symbols = symbols.iter().filter(|s| s.doc.is_some()).count();

    let (
        direct_deps,
        transitive_deps,
        transitive_caps,
        trusted_modules,
        transitive_links,
        transitive_host_tools,
        grant_paths,
    ) = collect_transitive_facts(pkg_dir, &manifest, &direct_caps, !safety.native_inputs.is_empty());

    let mir_instructions = if compile_interfaces && meta.targets.contains(&host_target) {
        let mut sources = SourceMap::new();
        compile_package_with_sources(
            pkg_dir,
            &CompilePkgOptions {
                target: host_target,
                offline: true,
                ..Default::default()
            },
            &mut sources,
        )
        .ok()
        .map(|compiled| {
            compiled
                .mir
                .functions
                .iter()
                .map(|f| f.blocks.iter().map(|b| b.stmts.len()).sum::<usize>())
                .sum()
        })
    } else {
        None
    };

    let registry = registry_snap.and_then(|snap| build_registry_info(snap, &meta.name));
    let advisories = match advisory_feed {
        Some(feed) => match_package_advisories(feed, &meta.name, &meta.version.to_string())?,
        None => Vec::new(),
    };

    Ok(Some(CatalogEntry {
        name: meta.name.clone(),
        version: meta.version.to_string(),
        rel_path: rel_path.to_owned(),
        targets: meta.targets.clone(),
        license: meta.license.clone(),
        slime_requirement: meta.slime_requirement.clone(),
        trusted: meta.trusted,
        trusted_modules,
        direct_capabilities: direct_caps.into_iter().collect(),
        transitive_capabilities: transitive_caps,
        direct_deps,
        transitive_deps,
        links: meta.links.clone(),
        transitive_links,
        host_tools: meta.host_tools.clone(),
        transitive_host_tools,
        grant_paths,
        native_input_count: safety.native_inputs.len(),
        native_inputs_sha256,
        install_actions: safety.install_actions,
        symlinks: safety.symlinks,
        symbols,
        examples,
        maintenance: CatalogMaintenance {
            edition: meta.edition,
            test_count,
            forall_test_count,
            has_readme,
            has_license: meta.license.is_some(),
            has_slime_compat: meta.slime_requirement.is_some(),
            has_examples,
            readme_summary,
            readme_lines,
            documented_symbols,
        },
        size: CatalogSize {
            source_bytes,
            native_bytes,
            non_blank_loc,
            file_count,
            mir_instructions,
        },
        registry,
        advisories,
    }))
}

fn build_registry_info(snap: &RegistryCatalogSnapshot, name: &str) -> Option<CatalogRegistryInfo> {
    let owner_pubkey = snap.owners.get(name).cloned();
    let versions: Vec<CatalogVersion> = snap
        .releases
        .get(name)
        .map(|list| {
            list.iter()
                .map(|r| CatalogVersion {
                    version: r.version.clone(),
                    sha256: r.sha256.clone(),
                    native_inputs_sha256: r.native_inputs_sha256.clone(),
                    yanked: r.yanked,
                    log_seq: r.log_seq,
                    signer_pubkey: r.signer_pubkey.clone(),
                })
                .collect()
        })
        .unwrap_or_default();
    if owner_pubkey.is_none() && versions.is_empty() {
        return None;
    }
    let revoked_keys: Vec<String> = snap
        .revoked
        .iter()
        .filter(|(pkg, _)| pkg == name)
        .map(|(_, pk)| pk.clone())
        .collect();
    Some(CatalogRegistryInfo {
        verified: true,
        owner_pubkey,
        revoked_keys,
        log_seq: snap.seq,
        log_head_hash: snap.head_hash.clone(),
        log_pubkey: snap.log_pubkey.clone(),
        versions,
    })
}

fn first_readme_paragraph(text: &str) -> Option<String> {
    let mut parts = Vec::new();
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.is_empty() {
            if !parts.is_empty() {
                break;
            }
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        parts.push(trimmed);
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn join_docs(docs: &[String]) -> Option<String> {
    let cleaned: Vec<&str> = docs
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    (!cleaned.is_empty()).then(|| cleaned.join(" "))
}

#[allow(clippy::too_many_arguments)]
fn extract_items(
    items: &[Item],
    module_doc: Option<&str>,
    rel_path: &str,
    symbols: &mut Vec<CatalogSymbol>,
    examples: &mut Vec<CatalogExample>,
    direct_caps: &mut BTreeSet<String>,
    test_count: &mut usize,
    forall_test_count: &mut usize,
) {
    for item in items {
        let doc = join_docs(&item.docs).or_else(|| module_doc.map(str::to_owned));
        let no_alloc = item.attrs.iter().any(|a| a.name.name == "no_alloc");
        match &item.kind {
            ItemKind::Test(t) => {
                *test_count += 1;
                if !t.params.is_empty() {
                    *forall_test_count += 1;
                }
                examples.push(CatalogExample {
                    name: t.name.clone(),
                    path: rel_path.to_owned(),
                    kind: ExampleKind::Test,
                });
            }
            ItemKind::Mod(m) => {
                if let Some(body) = &m.body {
                    extract_items(
                        body,
                        None,
                        rel_path,
                        symbols,
                        examples,
                        direct_caps,
                        test_count,
                        forall_test_count,
                    );
                }
            }
            ItemKind::Fn(f) => {
                let needs = collect_needs(f.needs.as_ref());
                for cap in &needs {
                    direct_caps.insert(cap.clone());
                }
                if item.vis.is_pub() {
                    let params: Vec<String> = f.params.iter().map(|p| p.name.name.clone()).collect();
                    let ret = if f.ret.is_some() { " -> ..." } else { "" };
                    let sig = format!("fn {}({}){ret}", f.name.name, params.join(", "));
                    symbols.push(CatalogSymbol {
                        name: f.name.name.clone(),
                        kind: SymbolKind::Fn,
                        signature: sig,
                        doc,
                        needs,
                        no_alloc,
                    });
                }
            }
            ItemKind::Struct(s) if item.vis.is_pub() => {
                symbols.push(CatalogSymbol {
                    name: s.name.name.clone(),
                    kind: SymbolKind::Struct,
                    signature: format!("struct {}", s.name.name),
                    doc,
                    needs: Vec::new(),
                    no_alloc,
                });
            }
            ItemKind::Enum(e) if item.vis.is_pub() => {
                let variants: Vec<&str> = e.variants.iter().map(|v| v.name.name.as_str()).collect();
                symbols.push(CatalogSymbol {
                    name: e.name.name.clone(),
                    kind: SymbolKind::Enum,
                    signature: format!("enum {} {{{}}}", e.name.name, variants.join(", ")),
                    doc,
                    needs: Vec::new(),
                    no_alloc,
                });
            }
            ItemKind::Trait(t) if item.vis.is_pub() => {
                symbols.push(CatalogSymbol {
                    name: t.name.name.clone(),
                    kind: SymbolKind::Trait,
                    signature: format!("trait {}", t.name.name),
                    doc,
                    needs: Vec::new(),
                    no_alloc,
                });
            }
            ItemKind::TypeAlias(t) if item.vis.is_pub() => {
                symbols.push(CatalogSymbol {
                    name: t.name.name.clone(),
                    kind: SymbolKind::TypeAlias,
                    signature: format!("type {}", t.name.name),
                    doc,
                    needs: Vec::new(),
                    no_alloc,
                });
            }
            ItemKind::Const(c) if item.vis.is_pub() => {
                symbols.push(CatalogSymbol {
                    name: c.name.name.clone(),
                    kind: SymbolKind::Const,
                    signature: format!("const {}", c.name.name),
                    doc,
                    needs: Vec::new(),
                    no_alloc,
                });
            }
            ItemKind::Capability(cap) if item.vis.is_pub() => {
                symbols.push(CatalogSymbol {
                    name: cap.name.name.clone(),
                    kind: SymbolKind::Capability,
                    signature: format!("capability {}", cap.name.name),
                    doc,
                    needs: Vec::new(),
                    no_alloc,
                });
            }
            ItemKind::Use(u) if matches!(item.vis, Visibility::Public(_)) => {
                let base = u
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.name.as_str())
                    .collect::<Vec<_>>()
                    .join(".");
                match &u.suffix {
                    Some(UseSuffix::Group(trees)) => {
                        for tree in trees {
                            let label = tree
                                .alias
                                .as_ref()
                                .map(|a| a.name.clone())
                                .or_else(|| tree.segments.last().map(|s| s.name.clone()))
                                .unwrap_or_else(|| base.clone());
                            symbols.push(CatalogSymbol {
                                name: label.clone(),
                                kind: SymbolKind::Reexport,
                                signature: format!("pub use {base}.{label}"),
                                doc: doc.clone(),
                                needs: Vec::new(),
                                no_alloc: false,
                            });
                        }
                    }
                    _ => {
                        let label = u
                            .alias
                            .as_ref()
                            .map(|a| a.name.clone())
                            .or_else(|| u.path.segments.last().map(|s| s.ident.name.clone()))
                            .unwrap_or_else(|| base.clone());
                        symbols.push(CatalogSymbol {
                            name: label,
                            kind: SymbolKind::Reexport,
                            signature: format!("pub use {base}"),
                            doc,
                            needs: Vec::new(),
                            no_alloc: false,
                        });
                    }
                }
            }
            ItemKind::Impl(imp) => {
                for sub in &imp.items {
                    if let ItemKind::Fn(f) = &sub.kind {
                        for cap in collect_needs(f.needs.as_ref()) {
                            direct_caps.insert(cap);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_needs(needs: Option<&slime_syntax::ast::NeedsClause>) -> Vec<String> {
    let Some(needs) = needs else { return Vec::new() };
    needs
        .capabilities
        .iter()
        .map(|cap| {
            cap.segments
                .iter()
                .map(|s| s.ident.name.as_str())
                .collect::<Vec<_>>()
                .join(".")
        })
        .collect()
}

fn dep_source_label(src: &DepSource) -> &'static str {
    match src {
        DepSource::Path(_) => "path",
        DepSource::Vendor(_) | DepSource::VendorRange(_) => "vendor",
        DepSource::Git { .. } => "git",
        DepSource::Registry { .. } | DepSource::RegistryRange { .. } => "registry",
    }
}

type TransitiveFacts = (
    BTreeMap<String, String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    BTreeMap<String, Vec<String>>,
);

fn collect_transitive_facts(
    root_dir: &Path,
    root_manifest: &Manifest,
    root_caps: &BTreeSet<String>,
    root_has_native: bool,
) -> TransitiveFacts {
    let mut direct_deps = BTreeMap::new();
    for (name, dep) in root_manifest
        .dependencies
        .iter()
        .chain(root_manifest.target_dependencies.values().flat_map(|m| m.iter()))
    {
        direct_deps.insert(name.clone(), dep_source_label(&dep.source).to_owned());
    }

    let root_meta = match &root_manifest.package {
        Some(m) => m,
        None => {
            return (
                direct_deps,
                Vec::new(),
                root_caps.iter().cloned().collect(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                BTreeMap::new(),
            );
        }
    };

    let mut transitive_deps = BTreeSet::new();
    let mut caps = root_caps.clone();
    let mut trusted_modules = BTreeSet::new();
    let mut links: BTreeSet<String> = root_meta.links.iter().cloned().collect();
    let mut host_tools: BTreeSet<String> = root_meta.host_tools.iter().cloned().collect();
    let mut grant_paths: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for c in root_caps {
        grant_paths.insert(format!("cap:{c}"), vec![root_meta.name.clone()]);
    }
    for l in &root_meta.links {
        grant_paths.insert(format!("link:{l}"), vec![root_meta.name.clone()]);
    }
    for t in &root_meta.host_tools {
        grant_paths.insert(format!("host_tool:{t}"), vec![root_meta.name.clone()]);
    }
    if root_meta.trusted || root_has_native {
        trusted_modules.insert(root_meta.name.clone());
        grant_paths.insert("trusted".to_owned(), vec![root_meta.name.clone()]);
    }

    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    let root_canon = fs::canonicalize(root_dir).unwrap_or_else(|_| root_dir.to_path_buf());
    visited.insert(root_canon);
    for dep in root_manifest
        .dependencies
        .values()
        .chain(root_manifest.target_dependencies.values().flat_map(|m| m.values()))
    {
        if let DepSource::Path(rel) = &dep.source {
            queue.push_back((root_dir.join(rel), vec![root_meta.name.clone()]));
        }
    }

    while let Some((dep_dir, prefix)) = queue.pop_front() {
        let canon = fs::canonicalize(&dep_dir).unwrap_or_else(|_| dep_dir.clone());
        if !visited.insert(canon) {
            continue;
        }
        let Ok(dep_manifest) = Manifest::load(&dep_dir.join("slime.toml")) else {
            continue;
        };
        let Some(dep_meta) = &dep_manifest.package else {
            continue;
        };
        let mut path = prefix;
        path.push(dep_meta.name.clone());
        transitive_deps.insert(dep_meta.name.clone());
        for l in &dep_meta.links {
            links.insert(l.clone());
            grant_paths
                .entry(format!("link:{l}"))
                .or_insert_with(|| path.clone());
        }
        for t in &dep_meta.host_tools {
            host_tools.insert(t.clone());
            grant_paths
                .entry(format!("host_tool:{t}"))
                .or_insert_with(|| path.clone());
        }
        let dep_safety = scan_package_safety(&dep_dir).unwrap_or_default();
        if dep_meta.trusted || !dep_safety.native_inputs.is_empty() {
            trusted_modules.insert(dep_meta.name.clone());
            grant_paths
                .entry("trusted".to_owned())
                .or_insert_with(|| path.clone());
        }
        let mut files = Vec::new();
        if collect_slime_files(&dep_dir, &dep_dir, &mut files).is_ok() {
            for rel in files {
                if rel.starts_with("examples/") || rel.split('/').any(|s| s == "tests") {
                    continue;
                }
                let Ok(text) = fs::read_to_string(dep_dir.join(&rel)) else { continue };
                let parsed = parse_ast_with_edition(FileId(0), &text, dep_meta.edition);
                let mut dep_caps = BTreeSet::new();
                extract_items(
                    &parsed.module.items,
                    None,
                    &rel,
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut dep_caps,
                    &mut 0,
                    &mut 0,
                );
                for c in dep_caps {
                    caps.insert(c.clone());
                    grant_paths
                        .entry(format!("cap:{c}"))
                        .or_insert_with(|| path.clone());
                }
            }
        }
        for next_dep in dep_manifest
            .dependencies
            .values()
            .chain(dep_manifest.target_dependencies.values().flat_map(|m| m.values()))
        {
            if let DepSource::Path(rel) = &next_dep.source {
                queue.push_back((dep_dir.join(rel), path.clone()));
            }
        }
    }

    (
        direct_deps,
        transitive_deps.into_iter().collect(),
        caps.into_iter().collect(),
        trusted_modules.into_iter().collect(),
        links.into_iter().collect(),
        host_tools.into_iter().collect(),
        grant_paths,
    )
}

fn entry_to_json(e: &CatalogEntry) -> String {
    let targets: Vec<String> = e
        .targets
        .iter()
        .map(|t| format!("\"{}\"", t.as_str()))
        .collect();
    let license = opt_json_str(e.license.as_deref());
    let slime_req = opt_json_str(e.slime_requirement.as_deref());
    let native_sha = opt_json_str(e.native_inputs_sha256.as_deref());
    let summary = opt_json_str(e.maintenance.readme_summary.as_deref());
    let mir = match e.size.mir_instructions {
        Some(n) => n.to_string(),
        None => "null".to_owned(),
    };
    let syms: Vec<String> = e
        .symbols
        .iter()
        .map(|s| {
            format!(
                r#"{{"name":"{}","kind":"{}","signature":"{}","doc":{},"needs":[{}],"no_alloc":{}}}"#,
                json_escape(&s.name),
                s.kind.as_str(),
                json_escape(&s.signature),
                opt_json_str(s.doc.as_deref()),
                json_str_list(&s.needs),
                s.no_alloc
            )
        })
        .collect();
    let exs: Vec<String> = e
        .examples
        .iter()
        .map(|x| {
            format!(
                r#"{{"name":"{}","path":"{}","kind":"{}"}}"#,
                json_escape(&x.name),
                json_escape(&x.path),
                x.kind.as_str()
            )
        })
        .collect();
    let deps: Vec<String> = e
        .direct_deps
        .iter()
        .map(|(k, v)| format!(r#""{}":"{}""#, json_escape(k), json_escape(v)))
        .collect();
    let grant_paths: Vec<String> = e
        .grant_paths
        .iter()
        .map(|(k, v)| format!(r#""{}":[{}]"#, json_escape(k), json_str_list(v)))
        .collect();
    let reg = match &e.registry {
        Some(r) => {
            let vers: Vec<String> = r
                .versions
                .iter()
                .map(|v| {
                    format!(
                        r#"{{"version":"{}","sha256":"{}","native_inputs_sha256":{},"yanked":{},"log_seq":{},"signer_pubkey":"{}"}}"#,
                        json_escape(&v.version),
                        json_escape(&v.sha256),
                        opt_json_str(v.native_inputs_sha256.as_deref()),
                        v.yanked,
                        v.log_seq,
                        json_escape(&v.signer_pubkey)
                    )
                })
                .collect();
            format!(
                r#"{{"verified":{},"owner_pubkey":{},"revoked_keys":[{}],"log_seq":{},"log_head_hash":"{}","log_pubkey":"{}","versions":[{}]}}"#,
                r.verified,
                opt_json_str(r.owner_pubkey.as_deref()),
                json_str_list(&r.revoked_keys),
                r.log_seq,
                json_escape(&r.log_head_hash),
                json_escape(&r.log_pubkey),
                vers.join(",")
            )
        }
        None => "null".to_owned(),
    };
    let advs: Vec<String> = e
        .advisories
        .iter()
        .map(|a| {
            format!(
                r#"{{"id":"{}","severity":"{}","fixed":{}}}"#,
                json_escape(&a.advisory.id),
                a.advisory.severity.as_str(),
                opt_json_str(a.advisory.fixed.as_deref())
            )
        })
        .collect();

    format!(
        r#"{{"name":"{}","version":"{}","rel_path":"{}","targets":[{}],"license":{license},"slime_requirement":{slime_req},"trusted":{},"is_foreign":{},"grant_free":{},"trusted_modules":[{}],"direct_capabilities":[{}],"transitive_capabilities":[{}],"direct_deps":{{{}}},"transitive_deps":[{}],"links":[{}],"transitive_links":[{}],"host_tools":[{}],"transitive_host_tools":[{}],"grant_paths":{{{}}},"native_input_count":{},"native_inputs_sha256":{native_sha},"install_actions":[{}],"symlinks":[{}],"symbols":[{}],"examples":[{}],"maintenance":{{"edition":"{}","test_count":{},"forall_test_count":{},"has_readme":{},"has_license":{},"has_slime_compat":{},"has_examples":{},"readme_summary":{summary},"readme_lines":{},"documented_symbols":{}}},"size":{{"source_bytes":{},"native_bytes":{},"non_blank_loc":{},"file_count":{},"mir_instructions":{mir}}},"registry":{reg},"advisories":[{}]}}"#,
        json_escape(&e.name),
        json_escape(&e.version),
        json_escape(&e.rel_path),
        targets.join(","),
        e.trusted,
        e.is_foreign(),
        e.is_grant_free(),
        json_str_list(&e.trusted_modules),
        json_str_list(&e.direct_capabilities),
        json_str_list(&e.transitive_capabilities),
        deps.join(","),
        json_str_list(&e.transitive_deps),
        json_str_list(&e.links),
        json_str_list(&e.transitive_links),
        json_str_list(&e.host_tools),
        json_str_list(&e.transitive_host_tools),
        grant_paths.join(","),
        e.native_input_count,
        json_str_list(&e.install_actions),
        json_str_list(&e.symlinks),
        syms.join(","),
        exs.join(","),
        e.maintenance.edition.as_str(),
        e.maintenance.test_count,
        e.maintenance.forall_test_count,
        e.maintenance.has_readme,
        e.maintenance.has_license,
        e.maintenance.has_slime_compat,
        e.maintenance.has_examples,
        e.maintenance.readme_lines,
        e.maintenance.documented_symbols,
        e.size.source_bytes,
        e.size.native_bytes,
        e.size.non_blank_loc,
        e.size.file_count,
        advs.join(","),
    )
}

fn opt_json_str(value: Option<&str>) -> String {
    match value {
        Some(s) => format!("\"{}\"", json_escape(s)),
        None => "null".to_owned(),
    }
}

fn json_str_list(items: &[String]) -> String {
    items
        .iter()
        .map(|s| format!("\"{}\"", json_escape(s)))
        .collect::<Vec<_>>()
        .join(",")
}
