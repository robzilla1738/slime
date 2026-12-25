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
}

/// Explicit local dependency origin. Vendored versions resolve from the client cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DepSource {
    /// Path relative to the declaring manifest or an absolute path.
    Path(PathBuf),
    /// Exact package version under `.slime/vendor/<name>/<version>`.
    Vendor(semver::Version),
}

/// Dependency specification inside `[dependencies]` or `[target.<t>.dependencies]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DepSpec {
    /// Dependency alias/name as referenced in `use <name>...`.
    pub name: String,
    /// Local source selected by this manifest.
    pub source: DepSource,
    /// Optional expected version constraint.
    pub version: Option<semver::VersionReq>,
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
}

impl Manifest {
    /// Loads and validates `slime.toml` from `manifest_path`.
    pub fn load(manifest_path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(manifest_path)
            .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
        Self::parse(&text)
    }

    /// Parses and validates a `slime.toml` manifest string.
    pub fn parse(text: &str) -> Result<Self, String> {
        let root = parse_toml(text)?;
        let mut m = Self::default();

        if let Some(ws) = root.get("workspace").and_then(TomlValue::as_table) {
            if let Some(members) = ws.get("members").and_then(TomlValue::as_array) {
                for item in members {
                    let s = item
                        .as_str()
                        .ok_or_else(|| "workspace.members entries must be strings".to_owned())?;
                    m.workspace_members.push(PathBuf::from(s));
                }
            }
        }

        if let Some(pkg) = root.get("package").and_then(TomlValue::as_table) {
            let name = pkg
                .get("name")
                .and_then(TomlValue::as_str)
                .ok_or_else(|| "[package] missing required `name`".to_owned())?
                .to_owned();
            if !is_valid_pkg_ident(&name) {
                return Err(format!("invalid package name `{name}`"));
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
                None => Edition::V04,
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
            m.package = Some(PackageMeta {
                targets,
                name,
                version,
                edition,
            });
        }

        if let Some(deps) = root.get("dependencies").and_then(TomlValue::as_table) {
            m.dependencies = parse_dep_table(deps)?;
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
                if let Some(tdeps) = tval
                    .as_table()
                    .and_then(|t| t.get("dependencies"))
                    .and_then(TomlValue::as_table)
                {
                    m.target_dependencies.insert(kind, parse_dep_table(tdeps)?);
                }
            }
        }

        if let Some(lib) = root.get("lib").and_then(TomlValue::as_table) {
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

        Ok(m)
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
        None
    }
}

fn parse_dep_table(tbl: &BTreeMap<String, TomlValue>) -> Result<BTreeMap<String, DepSpec>, String> {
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
            },
            TomlValue::Table(sub) => {
                let source = match (sub.get("path"), sub.get("vendor")) {
                    (Some(TomlValue::Str(path)), None) if !path.is_empty() => {
                        DepSource::Path(PathBuf::from(path))
                    }
                    (None, Some(TomlValue::Str(pin))) => DepSource::Vendor(
                        pin.parse().map_err(|e| format!("invalid vendor pin for `{name}`: {e}"))?
                    ),
                    _ => return Err(format!("dependency `{name}` needs either a local path or an exact vendor version")),
                };
                let version = sub.get("version").map(|value| {
                    value.as_str()
                        .ok_or_else(|| format!("dependency `{name}` version must be a string"))?
                        .parse()
                        .map_err(|e| format!("invalid version requirement for `{name}`: {e}"))
                }).transpose()?;
                DepSpec {
                    name: name.clone(),
                    source,
                    version,
                }
            }
            _ => return Err(format!("dependency `{name}` must be a path string or table")),
        };
        out.insert(name.clone(), spec);
    }
    Ok(out)
}

fn is_valid_pkg_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
