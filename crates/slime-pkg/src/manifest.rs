//! Typed `slime.toml` manifest model covering packages, workspaces, dependencies,
//! target-specific dependencies, binaries, libraries, tests, and declared resources.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::toml::{parse_toml, TomlValue};
pub use slime_syntax::Edition;

/// Compilation target selector used for target-specific dependencies and interfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetKind {
    /// 64-bit native desktop/CLI executable or C static/object library.
    #[default]
    Native,
    /// Freestanding `wasm32` browser app or ES module library.
    Web,
}

impl TargetKind {
    /// Integer width for target-dependent source types.
    pub fn pointer_width(self) -> slime_check::PointerWidth {
        match self {
            Self::Native => slime_check::PointerWidth::W64,
            Self::Web => slime_check::PointerWidth::W32,
        }
    }

    /// Canonical lowercase name (`"native"` or `"web"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Web => "web",
        }
    }
}

/// `[package]` metadata section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageMeta {
    /// Canonical package identifier.
    pub name: String,
    /// Semantic version string (e.g. `"0.1.0"`).
    pub version: semver::Version,
    /// Language edition (`0.4` or `0.5`; defaults to [`Edition::V04`], accepting legacy `"2026"` as `0.4`).
    pub edition: Edition,
    /// Platforms enabled by this package, defaulting to native and web.
    pub targets: Vec<TargetKind>,
    /// Whether this package explicitly contains audited `extern "c"` / unsafe FFI code.
    pub trusted: bool,
    /// Native libraries linked via `-l<name>` / dynamic preload (requires `trusted = true`).
    pub links: Vec<String>,
    /// Raw `[package] slime = "..."` language/compiler requirement, if declared.
    pub slime_requirement: Option<String>,
    /// Optional SPDX/printable license expression declared in `[package]`.
    pub license: Option<String>,
    /// Optional host tools declared under `[package] host_tools = [...]`.
    pub host_tools: Vec<String>,
}

/// Activation rules for one named package feature.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureSpec {
    /// Feature tokens this feature enables (`dep:name`, `dep/feature`, or another feature).
    pub enables: Vec<String>,
    /// Other features of this package that cannot be enabled at the same time.
    pub conflicts: Vec<String>,
}

/// Dependency origin (local path, versioned vendor cache, pinned Git commit, or static registry).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DepSource {
    /// Path relative to the declaring manifest or an absolute path.
    Path(PathBuf),
    /// Exact package version under `.slime/vendor/<name>/<version>`.
    Vendor(semver::Version),
    /// Pinned Git repository and commit hash, materialized under `.slime/vendor/<name>/<rev>`.
    Git {
        /// Local filesystem path or Git URL.
        url: String,
        /// Exact hex commit SHA.
        rev: String,
    },
    /// Static index registry URL/path and exact semantic version under `.slime/vendor/<name>/<version>`.
    Registry {
        /// Registry directory path or URL.
        registry: String,
        /// Exact semantic version.
        version: semver::Version,
    },
    /// Versioned vendor cache selected from a semantic version range.
    VendorRange(semver::VersionReq),
    /// Static index registry resolved from a semantic version range.
    RegistryRange {
        /// Registry directory path or URL.
        registry: String,
        /// Compatible semantic version range.
        req: semver::VersionReq,
    },
}

/// Dependency specification inside `[dependencies]` or `[target.<t>.dependencies]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DepSpec {
    /// Dependency alias/name as referenced in `use <name>...`.
    pub name: String,
    /// Dependency source selected by this manifest.
    pub source: DepSource,
    /// Optional expected version constraint.
    pub version: Option<semver::VersionReq>,
    /// Explicitly granted capabilities for this dependency (empty = pure library by default).
    pub capabilities: Vec<String>,
    /// Explicitly permits this dependency (or its transitive closure) to declare `trusted = true`.
    pub allow_trusted: bool,
    /// Optional allowlist of native link libraries permitted from this dependency.
    /// When `None`, `allow_trusted = true` covers foreign links (and `slime.lock` pins changes).
    pub allow_links: Option<Vec<String>>,
    /// Explicitly granted host tools permitted for this dependency (empty by default).
    pub allow_host_tools: Vec<String>,
    /// Features requested on this dependency.
    pub features: Vec<String>,
    /// Whether this dependency is only active when a feature enables it.
    pub optional: bool,
    /// Whether the dependency's `default` feature is enabled by default.
    pub default_features: bool,
}

/// `[lib]` target entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibTarget {
    /// Entry `.slime` path relative to package root.
    pub path: PathBuf,
}

/// `[[bin]]` target entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinTarget {
    /// Binary logical name.
    pub name: String,
    /// Entry `.slime` path relative to package root.
    pub path: PathBuf,
}

/// Role of a package entry or target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// Native executable or app entry: needs `main` or app exports.
    Executable,
    /// Reusable library entry: no `main` required.
    Library,
    /// Test target entry: no `main` required.
    Test,
}

/// `[[test]]` target entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestTarget {
    /// Test suite name.
    pub name: String,
    /// Test `.slime` path relative to package root.
    pub path: PathBuf,
}

/// Complete parsed `slime.toml` manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    /// Optional `[package]` section (absent for virtual workspace roots).
    pub package: Option<PackageMeta>,
    /// Optional `[workspace] members = [...]` relative paths.
    pub workspace_members: Vec<PathBuf>,
    /// When `true`, `[workspace] forbid_trusted = true` bans trusted/unchecked code.
    pub workspace_forbid_trusted: bool,
    /// Optional `[workspace] max_trusted = N` cap on total trusted boundaries.
    pub workspace_max_trusted: Option<usize>,
    /// Common `[dependencies]`.
    pub dependencies: BTreeMap<String, DepSpec>,
    /// Target-specific `[target.native.dependencies]` / `[target.web.dependencies]`.
    pub target_dependencies: BTreeMap<TargetKind, BTreeMap<String, DepSpec>>,
    /// Optional `[lib]` target.
    pub lib: Option<LibTarget>,
    /// Declared `[[bin]]` targets.
    pub bins: Vec<BinTarget>,
    /// Declared `[[test]]` targets.
    pub tests: Vec<TestTarget>,
    /// Declared static resource paths.
    pub resources: Vec<PathBuf>,
    /// Package feature definitions.
    pub features: BTreeMap<String, FeatureSpec>,
    /// Root-level dependency overrides (`[overrides]`).
    pub overrides: BTreeMap<String, DepSpec>,
}

impl Manifest {
    /// Find the manifest that owns a source path. A virtual workspace boundary
    /// stops discovery, so an enclosing package never supplies its edition.
    pub fn for_source(path: &Path) -> Result<Option<(PathBuf, Self)>, String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        for dir in path.ancestors().skip(1) {
            let manifest = dir.join("slime.toml");
            if manifest.is_file() {
                let package = Self::load(&manifest)?;
                return Ok(package.package.is_some().then(|| (dir.to_owned(), package)));
            }
        }
        Ok(None)
    }

    /// Standalone files outside any package use Edition 0.5.
    pub fn source_edition(path: &Path) -> Result<Edition, String> {
        Ok(Self::for_source(path)?
            .and_then(|(_, manifest)| manifest.package)
            .map(|pkg| pkg.edition)
            .unwrap_or(Edition::V05))
    }

    /// Loads and validates `slime.toml` from `manifest_path`.
    pub fn load(manifest_path: &Path) -> Result<Self, String> {
        Self::load_with_warnings(manifest_path).map(|(manifest, _)| manifest)
    }

    /// Loads and validates `slime.toml`, returning any warnings (such as unknown keys).
    pub fn load_with_warnings(manifest_path: &Path) -> Result<(Self, Vec<String>), String> {
        let text = fs::read_to_string(manifest_path)
            .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
        Self::parse_with_warnings(&text)
    }

    /// Parses and validates a `slime.toml` manifest string.
    pub fn parse(text: &str) -> Result<Self, String> {
        Self::parse_with_warnings(text).map(|(manifest, _)| manifest)
    }

    /// Parses and validates a `slime.toml` manifest string, returning any warnings.
    pub fn parse_with_warnings(text: &str) -> Result<(Self, Vec<String>), String> {
        let root = parse_toml(text)?;
        let mut m = Self::default();
        let mut warnings = Vec::new();
        reject_forbidden_install_keys_recursive(&TomlValue::Table(root.clone()), "slime.toml")?;
        warn_unknown_keys(
            &root,
            &[
                "workspace",
                "package",
                "dependencies",
                "target",
                "lib",
                "bin",
                "test",
                "resources",
                "native",
                "features",
                "overrides",
            ],
            "slime.toml",
            &mut warnings,
        );

        if let Some(ws) = root.get("workspace").and_then(TomlValue::as_table) {
            warn_unknown_keys(
                ws,
                &["members", "forbid_trusted", "max_trusted"],
                "[workspace]",
                &mut warnings,
            );
            if let Some(members) = ws.get("members").and_then(TomlValue::as_array) {
                for item in members {
                    let s = item
                        .as_str()
                        .ok_or_else(|| "workspace.members entries must be strings".to_owned())?;
                    m.workspace_members.push(PathBuf::from(s));
                }
            }
            if let Some(val) = ws.get("forbid_trusted") {
                m.workspace_forbid_trusted = val
                    .as_bool()
                    .ok_or_else(|| "[workspace] `forbid_trusted` must be a boolean".to_owned())?;
            }
            if let Some(val) = ws.get("max_trusted") {
                let raw = val
                    .as_int()
                    .ok_or_else(|| "[workspace] `max_trusted` must be a non-negative integer".to_owned())?;
                if raw < 0 {
                    return Err("[workspace] `max_trusted` must be a non-negative integer".to_owned());
                }
                m.workspace_max_trusted = Some(
                    usize::try_from(raw)
                        .map_err(|_| "[workspace] `max_trusted` exceeds platform limit".to_owned())?,
                );
            }
        }

        if let Some(pkg) = root.get("package").and_then(TomlValue::as_table) {
            // `entry` is accepted as a legacy key still present in existing manifests.
            warn_unknown_keys(
                pkg,
                &[
                    "name", "version", "edition", "slime", "targets", "trusted", "links",
                    "license", "host_tools", "entry",
                ],
                "[package]",
                &mut warnings,
            );
            let name = pkg
                .get("name")
                .and_then(TomlValue::as_str)
                .ok_or_else(|| "[package] missing required `name`".to_owned())?
                .to_owned();
            if !is_valid_pkg_ident(&name) {
                return Err(format!("invalid package name `{name}`"));
            }
            let mut slime_requirement = None;
            if let Some(value) = pkg.get("slime") {
                let raw = value
                    .as_str()
                    .ok_or_else(|| format!("package `{name}` `slime` version must be a string"))?;
                check_min_compiler_version(&name, raw)?;
                slime_requirement = Some(raw.to_owned());
            }
            let version = match pkg.get("version") {
                Some(value) => value
                    .as_str()
                    .ok_or_else(|| format!("package `{name}` version must be a string"))?
                    .parse()
                    .map_err(|e| format!("invalid package version for `{name}`: {e}"))?,
                None => semver::Version::new(0, 1, 0),
            };
            let edition = match pkg.get("edition") {
                None => {
                    warnings.push(format!(
                        "package `{name}` has no `edition` field; defaulting to `0.4` (add `edition = \"0.5\"` for current defaults)"
                    ));
                    Edition::V04
                }
                Some(value) => {
                    let raw = value
                        .as_str()
                        .ok_or_else(|| format!("package `{name}` edition must be a string"))?;
                    // Existing v0.4 packages use `"2026"` prior to semver edition numbering.
                    if raw == "2026" {
                        Edition::V04
                    } else {
                        Edition::parse(raw)
                            .map_err(|e| format!("invalid edition for package `{name}`: {e}"))?
                    }
                }
            };
            let targets = match pkg.get("targets") {
                None => vec![TargetKind::Native, TargetKind::Web],
                Some(value) => {
                    let entries = value.as_array().filter(|entries| !entries.is_empty())
                        .ok_or("package.targets must be a non-empty array of native or web")?;
                    let mut targets = Vec::new();
                    for entry in entries {
                        let target = match entry.as_str() {
                            Some("native") => TargetKind::Native,
                            Some("web") => TargetKind::Web,
                            _ => return Err("package.targets accepts only native or web".into()),
                        };
                        if targets.contains(&target) {
                            return Err(format!("duplicate package target `{}`", target.as_str()));
                        }
                        targets.push(target);
                    }
                    targets.sort();
                    targets
                }
            };
            let trusted = match pkg.get("trusted") {
                None => false,
                Some(value) => value
                    .as_bool()
                    .ok_or_else(|| format!("package `{name}` `trusted` must be a boolean"))?,
            };
            let mut links = match pkg.get("links") {
                None => Vec::new(),
                Some(value) => {
                    let entries = value
                        .as_array()
                        .ok_or_else(|| format!("package `{name}` `links` must be an array of library names"))?;
                    parse_link_libs(entries, &name)?
                }
            };
            if links.is_empty() {
                // Accept legacy `[native] link = [...]` emitted by older `slime bind` builds.
                if let Some(legacy) = root
                    .get("native")
                    .and_then(TomlValue::as_table)
                    .and_then(|t| t.get("link"))
                {
                    let entries = legacy
                        .as_array()
                        .ok_or_else(|| format!("package `{name}` `[native].link` must be an array of library names"))?;
                    links = parse_link_libs(entries, &name)?;
                }
            }
            let license = match pkg.get("license") {
                None => None,
                Some(value) => {
                    let raw = value
                        .as_str()
                        .ok_or_else(|| format!("package `{name}` `license` must be a string"))?;
                    let trimmed = raw.trim();
                    if trimmed.is_empty()
                        || trimmed.len() > 128
                        || !trimmed.bytes().all(|b| (0x20..=0x7e).contains(&b))
                    {
                        return Err(format!(
                            "package `{name}` has invalid `license` `{raw}` (expected non-empty printable ASCII up to 128 bytes)"
                        ));
                    }
                    Some(trimmed.to_owned())
                }
            };
            let host_tools = match pkg.get("host_tools") {
                None => Vec::new(),
                Some(value) => {
                    let entries = value.as_array().ok_or_else(|| {
                        format!("package `{name}` `host_tools` must be an array of tool names")
                    })?;
                    let mut tools =
                        parse_safe_names(entries, &name, "host_tools", "invalid host tool name")?;
                    tools.sort();
                    tools.dedup();
                    tools
                }
            };
            m.package = Some(PackageMeta {
                targets,
                name,
                version,
                edition,
                trusted,
                links,
                slime_requirement,
                license,
                host_tools,
            });
        }

        if let Some(native) = root.get("native").and_then(TomlValue::as_table) {
            warn_unknown_keys(native, &["link"], "[native]", &mut warnings);
        }

        if let Some(deps) = root.get("dependencies").and_then(TomlValue::as_table) {
            m.dependencies = parse_dep_table(deps, "[dependencies]", &mut warnings)?;
        }

        if let Some(targets) = root.get("target").and_then(TomlValue::as_table) {
            for (tname, tval) in targets {
                let kind = match tname.as_str() {
                    "native" => TargetKind::Native,
                    "web" => TargetKind::Web,
                    other => {
                        return Err(format!(
                            "unsupported target section `[target.{other}]` (expected `native` or `web`)"
                        ));
                    }
                };
                if let Some(ttbl) = tval.as_table() {
                    warn_unknown_keys(
                        ttbl,
                        &["dependencies"],
                        &format!("[target.{tname}]"),
                        &mut warnings,
                    );
                    if let Some(tdeps) = ttbl.get("dependencies").and_then(TomlValue::as_table) {
                        let scope = format!("[target.{tname}.dependencies]");
                        m.target_dependencies
                            .insert(kind, parse_dep_table(tdeps, &scope, &mut warnings)?);
                    }
                }
            }
        }

        if let Some(lib) = root.get("lib").and_then(TomlValue::as_table) {
            warn_unknown_keys(lib, &["path"], "[lib]", &mut warnings);
            let p = lib
                .get("path")
                .and_then(TomlValue::as_str)
                .unwrap_or("src/lib.slime");
            m.lib = Some(LibTarget {
                path: PathBuf::from(p),
            });
        }

        if let Some(bins) = root.get("bin").and_then(TomlValue::as_array) {
            for b in bins {
                let tbl = b
                    .as_table()
                    .ok_or_else(|| "[[bin]] entries must be tables".to_owned())?;
                warn_unknown_keys(tbl, &["name", "path"], "[[bin]]", &mut warnings);
                let name = tbl
                    .get("name")
                    .and_then(TomlValue::as_str)
                    .ok_or_else(|| "[[bin]] entry missing `name`".to_owned())?
                    .to_owned();
                let path = tbl
                    .get("path")
                    .and_then(TomlValue::as_str)
                    .unwrap_or("src/main.slime");
                m.bins.push(BinTarget {
                    name,
                    path: PathBuf::from(path),
                });
            }
        }

        if let Some(tests) = root.get("test").and_then(TomlValue::as_array) {
            for t in tests {
                let tbl = t
                    .as_table()
                    .ok_or_else(|| "[[test]] entries must be tables".to_owned())?;
                warn_unknown_keys(tbl, &["name", "path"], "[[test]]", &mut warnings);
                let name = tbl
                    .get("name")
                    .and_then(TomlValue::as_str)
                    .ok_or_else(|| "[[test]] entry missing `name`".to_owned())?
                    .to_owned();
                let path = tbl
                    .get("path")
                    .and_then(TomlValue::as_str)
                    .ok_or_else(|| format!("[[test]] `{name}` missing `path`"))?;
                m.tests.push(TestTarget {
                    name,
                    path: PathBuf::from(path),
                });
            }
        }

        if let Some(features) = root.get("features").and_then(TomlValue::as_table) {
            for (feature, value) in features {
                if !is_valid_feature_name(feature) {
                    return Err(format!("invalid feature name `{feature}`"));
                }
                let spec = match value {
                    TomlValue::Array(items) => FeatureSpec {
                        enables: parse_string_array(items, &format!("[features].{feature}"))?,
                        conflicts: Vec::new(),
                    },
                    TomlValue::Table(tbl) => {
                        for bad in crate::features::FORBIDDEN_FEATURE_KEYS {
                            if tbl.contains_key(*bad) {
                                return Err(format!(
                                    "features only add: disabling key `{bad}` is forbidden in [features.{feature}]"
                                ));
                            }
                        }
                        warn_unknown_keys(
                            tbl,
                            &["enables", "conflicts"],
                            &format!("[features.{feature}]"),
                            &mut warnings,
                        );
                        let enables = match tbl.get("enables") {
                            None => Vec::new(),
                            Some(TomlValue::Array(items)) => parse_string_array(
                                items,
                                &format!("[features.{feature}].enables"),
                            )?,
                            Some(_) => {
                                return Err(format!(
                                    "[features.{feature}].enables must be an array of strings"
                                ));
                            }
                        };
                        let conflicts = match tbl.get("conflicts") {
                            None => Vec::new(),
                            Some(TomlValue::Array(items)) => {
                                let mut out = parse_string_array(
                                    items,
                                    &format!("[features.{feature}].conflicts"),
                                )?;
                                for conflict in &out {
                                    if !is_valid_feature_name(conflict) {
                                        return Err(format!(
                                            "invalid conflicting feature name `{conflict}` in `{feature}`"
                                        ));
                                    }
                                }
                                out.sort();
                                out.dedup();
                                out
                            }
                            Some(_) => {
                                return Err(format!(
                                    "[features.{feature}].conflicts must be an array of strings"
                                ));
                            }
                        };
                        FeatureSpec { enables, conflicts }
                    }
                    _ => {
                        return Err(format!(
                            "feature `{feature}` must be an array or table"
                        ));
                    }
                };
                m.features.insert(feature.clone(), spec);
            }
        }

        if let Some(overrides) = root.get("overrides").and_then(TomlValue::as_table) {
            m.overrides = parse_dep_table(overrides, "[overrides]", &mut warnings)?;
        }

        if let Some(res) = root.get("resources").and_then(TomlValue::as_array) {
            for item in res {
                let s = item
                    .as_str()
                    .ok_or_else(|| "resources entries must be strings".to_owned())?;
                m.resources.push(PathBuf::from(s));
            }
        }

        if m.package.is_none() && m.workspace_members.is_empty() {
            return Err("slime.toml must declare `[package]` or `[workspace]`".to_owned());
        }

        crate::features::validate_additive_manifest(&m)?;

        Ok((m, warnings))
    }

    /// Returns all dependencies active for `target` (common + target-specific).
    pub fn deps_for_target(&self, target: TargetKind) -> BTreeMap<String, DepSpec> {
        let mut out = self.dependencies.clone();
        if let Some(extra) = self.target_dependencies.get(&target) {
            for (k, v) in extra {
                out.insert(k.clone(), v.clone());
            }
        }
        out
    }

    /// Resolves the primary entry `.slime` file relative to `pkg_root`.
    pub fn primary_entry(&self, pkg_root: &Path) -> Option<PathBuf> {
        if let Some(bin) = self.bins.first() {
            return Some(pkg_root.join(&bin.path));
        }
        if let Some(lib) = &self.lib {
            return Some(pkg_root.join(&lib.path));
        }
        let candidates = ["src/main.slime", "src/lib.slime", "main.slime", "lib.slime"];
        for rel in candidates {
            let p = pkg_root.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
        if let Some(test) = self.tests.first() {
            let p = pkg_root.join(&test.path);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    /// Classifies a resolved entry path as an executable, library, or test contract.
    pub fn entry_kind(&self, entry: &Path) -> EntryKind {
        if self.bins.iter().any(|b| entry.ends_with(&b.path)) {
            return EntryKind::Executable;
        }
        if self.lib.as_ref().is_some_and(|lib| entry.ends_with(&lib.path)) {
            return EntryKind::Library;
        }
        if self.bins.is_empty()
            && self.lib.is_none()
            && self.tests.iter().any(|t| entry.ends_with(&t.path))
        {
            return EntryKind::Test;
        }
        match entry.file_name().and_then(|name| name.to_str()) {
            Some("lib.slime") if self.bins.is_empty() => EntryKind::Library,
            Some("main.slime") => EntryKind::Executable,
            _ if self.bins.is_empty() && self.lib.is_some() => EntryKind::Library,
            _ if self.bins.is_empty() && self.lib.is_none() && !self.tests.is_empty() => {
                EntryKind::Test
            }
            _ => EntryKind::Executable,
        }
    }
}

fn reject_forbidden_install_keys_recursive(
    value: &TomlValue,
    section: &str,
) -> Result<(), String> {
    const FORBIDDEN: &[&str] = &[
        "build",
        "build_script",
        "build-script",
        "prebuild",
        "postbuild",
        "pre_build",
        "post_build",
        "install",
        "install_actions",
        "install-actions",
        "install_action",
        "install-action",
        "preinstall",
        "pre_install",
        "pre-install",
        "postinstall",
        "post_install",
        "post-install",
        "prepare",
        "prepublish",
        "prepublishonly",
        "scripts",
        "hook",
        "hooks",
        "exec",
        "cmd",
    ];
    match value {
        TomlValue::Table(table) => {
            for (key, child) in table {
                if FORBIDDEN.contains(&key.to_ascii_lowercase().as_str()) {
                    return Err(format!(
                        "undeclared install action / build script key `{key}` is forbidden in {section} (Slime installs are strictly passive)"
                    ));
                }
                let child_section = if section == "slime.toml" {
                    format!("[{key}]")
                } else {
                    format!("{section}.{key}")
                };
                reject_forbidden_install_keys_recursive(child, &child_section)?;
            }
        }
        TomlValue::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                reject_forbidden_install_keys_recursive(item, &format!("{section}[{idx}]"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn warn_unknown_keys(
    table: &BTreeMap<String, TomlValue>,
    allowed: &[&str],
    section: &str,
    warnings: &mut Vec<String>,
) {
    for key in table.keys() {
        if !allowed.contains(&key.as_str()) {
            warnings.push(format!("unknown key `{key}` in {section} of slime.toml"));
        }
    }
}

fn check_min_compiler_version(pkg_name: &str, raw: &str) -> Result<(), String> {
    let current_str = env!("CARGO_PKG_VERSION");
    let current = semver::Version::parse(current_str)
        .map_err(|e| format!("invalid compiler version `{current_str}`: {e}"))?;
    // A bare version like `"0.0.8"` or `"9.9.9"` specifies a minimum version, not a caret range.
    let satisfied = if let Ok(min) = semver::Version::parse(raw) {
        current >= min
    } else {
        let req = semver::VersionReq::parse(raw).map_err(|e| {
            format!("invalid `slime` version requirement `{raw}` for package `{pkg_name}`: {e}")
        })?;
        req.matches(&current)
    };
    if !satisfied {
        return Err(format!(
            "package `{pkg_name}` requires Slime {raw} (current compiler is {current_str})"
        ));
    }
    Ok(())
}

fn parse_dep_table(
    tbl: &BTreeMap<String, TomlValue>,
    section: &str,
    warnings: &mut Vec<String>,
) -> Result<BTreeMap<String, DepSpec>, String> {
    let mut out = BTreeMap::new();
    for (name, val) in tbl {
        if !is_valid_pkg_ident(name) {
            return Err(format!("invalid dependency name `{name}`"));
        }
        let spec = match val {
            TomlValue::Str(p) => DepSpec {
                name: name.clone(),
                source: DepSource::Path(PathBuf::from(p)),
                version: None,
                capabilities: Vec::new(),
                allow_trusted: false,
                allow_links: None,
                allow_host_tools: Vec::new(),
                features: Vec::new(),
                optional: false,
                default_features: true,
            },
            TomlValue::Table(sub) => {
                warn_unknown_keys(
                    sub,
                    &[
                        "path",
                        "vendor",
                        "git",
                        "rev",
                        "registry",
                        "version",
                        "capabilities",
                        "allow_trusted",
                        "allow_links",
                        "allow_host_tools",
                        "features",
                        "optional",
                        "default_features",
                        "default-features",
                    ],
                    &format!("{section}.{name}"),
                    warnings,
                );
                let path = sub.get("path").and_then(TomlValue::as_str);
                let vendor = sub.get("vendor").and_then(TomlValue::as_str);
                let git = sub.get("git").and_then(TomlValue::as_str);
                let rev = sub.get("rev").and_then(TomlValue::as_str);
                let registry = sub.get("registry").and_then(TomlValue::as_str);
                let ver_str = sub.get("version").and_then(TomlValue::as_str);
                if sub.get("path").is_some() && path.is_none()
                    || sub.get("vendor").is_some() && vendor.is_none()
                    || sub.get("git").is_some() && git.is_none()
                    || sub.get("rev").is_some() && rev.is_none()
                    || sub.get("registry").is_some() && registry.is_none()
                    || sub.get("version").is_some() && ver_str.is_none()
                {
                    return Err(format!("dependency `{name}` source fields must be strings"));
                }
                let (source, version) = match (path, vendor, git, registry) {
                    (Some(p), None, None, None) if !p.is_empty() && rev.is_none() => {
                        let req = ver_str
                            .map(|s| {
                                s.parse().map_err(|e| {
                                    format!("invalid version requirement for `{name}`: {e}")
                                })
                            })
                            .transpose()?;
                        (DepSource::Path(PathBuf::from(p)), req)
                    }
                    (None, Some(pin), None, None) if rev.is_none() => {
                        let req = ver_str
                            .map(|s| {
                                s.parse().map_err(|e| {
                                    format!("invalid version requirement for `{name}`: {e}")
                                })
                            })
                            .transpose()?;
                        match pin.parse::<semver::Version>() {
                            Ok(v) => (DepSource::Vendor(v), req),
                            Err(_) => {
                                let range: semver::VersionReq = pin.parse().map_err(|e| {
                                    format!("invalid vendor pin for `{name}`: {e}")
                                })?;
                                (DepSource::VendorRange(range), req)
                            }
                        }
                    }
                    (None, None, Some(url), None) if !url.is_empty() => {
                        let r = rev.ok_or_else(|| {
                            format!("git dependency `{name}` must pin a commit with `rev`")
                        })?;
                        if !is_safe_git_rev(r) {
                            return Err(format!(
                                "git dependency `{name}` has invalid `rev` `{r}` (expected 7..=64 hex chars)"
                            ));
                        }
                        let req = ver_str
                            .map(|s| {
                                s.parse().map_err(|e| {
                                    format!("invalid version requirement for `{name}`: {e}")
                                })
                            })
                            .transpose()?;
                        (
                            DepSource::Git {
                                url: url.to_owned(),
                                rev: r.to_ascii_lowercase(),
                            },
                            req,
                        )
                    }
                    (None, None, None, Some(reg)) if !reg.is_empty() && rev.is_none() => {
                        let v_raw = ver_str.ok_or_else(|| {
                            format!("registry dependency `{name}` must specify an exact `version`")
                        })?;
                        match v_raw.parse::<semver::Version>() {
                            Ok(v) => (
                                DepSource::Registry {
                                    registry: reg.to_owned(),
                                    version: v.clone(),
                                },
                                Some(
                                    semver::VersionReq::parse(&format!("={v}"))
                                        .expect("exact req"),
                                ),
                            ),
                            Err(_) => {
                                let req: semver::VersionReq = v_raw.parse().map_err(|e| {
                                    format!(
                                        "registry dependency `{name}` needs a version or range: {e}"
                                    )
                                })?;
                                (
                                    DepSource::RegistryRange {
                                        registry: reg.to_owned(),
                                        req,
                                    },
                                    None,
                                )
                            }
                        }
                    }
                    _ => {
                        return Err(format!(
                            "dependency `{name}` must specify exactly one of `path`, `vendor`, `git`+`rev`, or `registry`+`version`"
                        ));
                    }
                };
                let mut capabilities = match sub.get("capabilities") {
                    None => Vec::new(),
                    Some(TomlValue::Array(arr)) => {
                        let mut caps = Vec::with_capacity(arr.len());
                        for item in arr {
                            let c = item.as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
                                format!("dependency `{name}` capabilities must be non-empty strings")
                            })?;
                            caps.push(c.to_owned());
                        }
                        caps
                    }
                    Some(_) => {
                        return Err(format!(
                            "dependency `{name}` `capabilities` must be an array of strings"
                        ));
                    }
                };
                capabilities.sort();
                capabilities.dedup();
                let allow_trusted = match sub.get("allow_trusted") {
                    None => false,
                    Some(value) => value.as_bool().ok_or_else(|| {
                        format!("dependency `{name}` `allow_trusted` must be a boolean")
                    })?,
                };
                let allow_links = match sub.get("allow_links") {
                    None => None,
                    Some(TomlValue::Array(arr)) => {
                        let mut libs = parse_link_libs(arr, name)?;
                        libs.sort();
                        libs.dedup();
                        Some(libs)
                    }
                    Some(_) => {
                        return Err(format!(
                            "dependency `{name}` `allow_links` must be an array of library names"
                        ));
                    }
                };
                let mut allow_host_tools = match sub.get("allow_host_tools") {
                    None => Vec::new(),
                    Some(TomlValue::Array(arr)) => {
                        parse_safe_names(arr, name, "allow_host_tools", "invalid host tool name")?
                    }
                    Some(_) => {
                        return Err(format!(
                            "dependency `{name}` `allow_host_tools` must be an array of tool names"
                        ));
                    }
                };
                allow_host_tools.sort();
                allow_host_tools.dedup();
                let optional = match sub.get("optional") {
                    None => false,
                    Some(value) => value.as_bool().ok_or_else(|| {
                        format!("dependency `{name}` `optional` must be a boolean")
                    })?,
                };
                let default_features = match (sub.get("default_features"), sub.get("default-features")) {
                    (Some(_), Some(_)) => {
                        return Err(format!(
                            "dependency `{name}` must specify only one of `default_features` or `default-features`"
                        ));
                    }
                    (None, None) => true,
                    (Some(value), None) | (None, Some(value)) => value.as_bool().ok_or_else(|| {
                        format!("dependency `{name}` `default_features` must be a boolean")
                    })?,
                };
                let mut features = match sub.get("features") {
                    None => Vec::new(),
                    Some(TomlValue::Array(items)) => parse_string_array(
                        items,
                        &format!("{section}.{name}.features"),
                    )?,
                    Some(_) => {
                        return Err(format!(
                            "dependency `{name}` `features` must be an array of strings"
                        ));
                    }
                };
                for feature in &features {
                    if !is_valid_feature_name(feature) {
                        return Err(format!(
                            "dependency `{name}` has invalid feature name `{feature}`"
                        ));
                    }
                }
                features.sort();
                features.dedup();
                DepSpec {
                    name: name.clone(),
                    source,
                    version,
                    capabilities,
                    allow_trusted,
                    allow_links,
                    allow_host_tools,
                    features,
                    optional,
                    default_features,
                }
            }
            _ => return Err(format!("dependency `{name}` must be a path string or table")),
        };
        out.insert(name.clone(), spec);
    }
    Ok(out)
}

fn parse_string_array(items: &[TomlValue], where_: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let s = item
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("{where_} entries must be non-empty strings"))?;
        out.push(s.to_owned());
    }
    Ok(out)
}

pub(crate) use slime_syntax::targets::is_valid_feature_name;

pub(crate) fn is_valid_pkg_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(crate) fn is_safe_git_rev(rev: &str) -> bool {
    (7..=64).contains(&rev.len()) && rev.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validates a native link library name (`[A-Za-z0-9_.-]+`, no leading `-`/`.`, no `..`).
pub fn is_valid_link_lib(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 || name.contains("..") {
        return false;
    }
    let Some(first) = name.bytes().next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() && first != b'_' {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn parse_link_libs(entries: &[TomlValue], pkg_name: &str) -> Result<Vec<String>, String> {
    parse_safe_names(entries, pkg_name, "links", "invalid link library name")
}

fn parse_safe_names(
    entries: &[TomlValue],
    pkg_name: &str,
    field: &str,
    invalid_label: &str,
) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry
            .as_str()
            .ok_or_else(|| format!("package `{pkg_name}` `{field}` entries must be strings"))?;
        if !is_valid_link_lib(name) {
            return Err(format!(
                "package `{pkg_name}` has {invalid_label} `{name}` (expected `[A-Za-z0-9_.-]+`, no leading `-`/`.` or `..`)"
            ));
        }
        if !out.iter().any(|existing: &String| existing == name) {
            out.push(name.to_owned());
        }
    }
    Ok(out)
}
