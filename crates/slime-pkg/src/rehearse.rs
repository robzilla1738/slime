//! Package author publication rehearsal: documentation coverage, trust/permission check,
//! semver & downstream consumer compatibility, and local staged registry verification.

use std::fmt::Write as _;
use std::path::PathBuf;

use slime_diagnostics::SourceMap;

use crate::catalog::{index_package_dir, CatalogEntry};
use crate::registry::json_escape;
use crate::{
    compare_upgrade, compile_package_with_sources, compute_trust_card, hash_package_dir,
    publish_registry_package, verify_registry_log, CompilePkgOptions, Ed25519Keypair,
    PublishedRelease, TargetKind, TrustCard,
};

/// Configuration for [`rehearse_publish`].
pub struct RehearseOptions {
    /// Local package directory to rehearse.
    pub package_dir: PathBuf,
    /// Optional previous version directory for semver and consumer compatibility checks.
    pub baseline_dir: Option<PathBuf>,
    /// Downstream consumer package directories checked against `package_dir`.
    pub consumers: Vec<PathBuf>,
    /// Compilation target used for type-checking and Trust Card computation.
    pub target: TargetKind,
    /// Optional local staging registry directory (no network upload ever occurs).
    pub stage_registry_dir: Option<PathBuf>,
    /// Owner Ed25519 key used when staging a signed release.
    pub owner_key: Option<Ed25519Keypair>,
    /// Registry log Ed25519 key used when staging a signed release.
    pub log_key: Option<Ed25519Keypair>,
    /// Require `README.md` and `///` doc comments on every public symbol.
    pub require_docs: bool,
    /// Require explicit `[package] license`.
    pub require_license: bool,
    /// Require explicit `[package] slime` compatibility range.
    pub require_slime_compat: bool,
}

/// Documentation coverage check across README and public symbols.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocCheck {
    /// Whether `README.md` exists.
    pub has_readme: bool,
    /// Line count of `README.md`.
    pub readme_lines: usize,
    /// Public symbols with `///` doc comments.
    pub documented_pub_items: usize,
    /// Total public symbols discovered.
    pub total_pub_items: usize,
    /// Public symbol names missing `///` documentation.
    pub missing_docs: Vec<String>,
}

/// Result of a complete local author publication rehearsal.
#[derive(Clone, Debug)]
pub struct RehearseReport {
    /// Package name.
    pub name: String,
    /// Package version.
    pub version: String,
    /// Deterministic SHA-256 content digest.
    pub digest: String,
    /// Computed Trust Card.
    pub trust_card: TrustCard,
    /// Documentation coverage results.
    pub docs: DocCheck,
    /// Whether semver or consumer checks reported any breaking change.
    pub breaking: bool,
    /// Count of contract changes detected against `baseline_dir`.
    pub changes_count: usize,
    /// Failing consumer packages mapped to compiler errors.
    pub consumer_failures: Vec<(String, Vec<String>)>,
    /// Signed local staged release if `stage_registry_dir` succeeded.
    pub staged_release: Option<PublishedRelease>,
    /// Indexed catalog entry for this package.
    pub catalog_entry: CatalogEntry,
    /// `true` only when zero blockers occurred.
    pub passed: bool,
    /// Explicit reasons rehearsal failed (empty when `passed` is `true`).
    pub blockers: Vec<String>,
}

impl RehearseReport {
    /// Renders a concise human-readable rehearsal report.
    pub fn to_human(&self) -> String {
        let mut out = String::new();
        let status = if self.passed { "PASS" } else { "BLOCKED" };
        let _ = writeln!(
            out,
            "publish rehearsal [{status}]: {}@{} (sha256: {})",
            self.name, self.version, self.digest
        );
        let _ = writeln!(
            out,
            "  docs: readme={} ({} lines), public items documented={}/{}",
            self.docs.has_readme,
            self.docs.readme_lines,
            self.docs.documented_pub_items,
            self.docs.total_pub_items
        );
        let _ = writeln!(
            out,
            "  compat: breaking={} changes={} failing_consumers={}",
            self.breaking,
            self.changes_count,
            self.consumer_failures.len()
        );
        if let Some(rel) = &self.staged_release {
            let _ = writeln!(
                out,
                "  staged: log_seq={} head_hash={}",
                rel.log_seq, rel.log_hash
            );
        }
        for b in &self.blockers {
            let _ = writeln!(out, "  BLOCKER: {b}");
        }
        out
    }

    /// Renders deterministic JSON output (`schema_version: 1`).
    pub fn to_json(&self) -> String {
        let missing: Vec<String> = self
            .docs
            .missing_docs
            .iter()
            .map(|s| format!("\"{}\"", json_escape(s)))
            .collect();
        let blockers: Vec<String> = self
            .blockers
            .iter()
            .map(|s| format!("\"{}\"", json_escape(s)))
            .collect();
        let consumers: Vec<String> = self
            .consumer_failures
            .iter()
            .map(|(name, errs)| {
                let err_json: Vec<String> = errs
                    .iter()
                    .map(|e| format!("\"{}\"", json_escape(e)))
                    .collect();
                format!(r#"{{"name":"{}","errors":[{}]}}"#, json_escape(name), err_json.join(","))
            })
            .collect();
        let staged = match &self.staged_release {
            Some(r) => format!(
                r#"{{"log_seq":{},"log_hash":"{}","log_pubkey":"{}","sha256":"{}"}}"#,
                r.log_seq,
                json_escape(&r.log_hash),
                json_escape(&r.log_pubkey),
                json_escape(&r.sha256)
            ),
            None => "null".to_owned(),
        };
        format!(
            r#"{{"schema_version":1,"name":"{}","version":"{}","sha256":"{}","passed":{},"breaking":{},"changes_count":{},"docs":{{"has_readme":{},"readme_lines":{},"documented_pub_items":{},"total_pub_items":{},"missing_docs":[{}]}},"consumer_failures":[{}],"staged_release":{staged},"trust_card":{},"blockers":[{}]}}"#,
            json_escape(&self.name),
            json_escape(&self.version),
            json_escape(&self.digest),
            self.passed,
            self.breaking,
            self.changes_count,
            self.docs.has_readme,
            self.docs.readme_lines,
            self.docs.documented_pub_items,
            self.docs.total_pub_items,
            missing.join(","),
            consumers.join(","),
            self.trust_card.to_json(),
            blockers.join(","),
        )
    }
}

/// Runs a complete offline package author rehearsal without performing any network upload.
pub fn rehearse_publish(options: &RehearseOptions) -> Result<RehearseReport, String> {
    let dir = &options.package_dir;
    let label = dir.file_name().and_then(|n| n.to_str()).unwrap_or(".");
    let entry = index_package_dir(dir, label, None, None, false, options.target)?
        .ok_or_else(|| "expected a package directory, found a virtual workspace".to_owned())?;

    let mut blockers = Vec::new();
    if !entry.install_actions.is_empty() {
        blockers.push(format!(
            "undeclared install actions forbidden: [{}]",
            entry.install_actions.join(", ")
        ));
    }
    if !entry.symlinks.is_empty() {
        blockers.push(format!("symlinks forbidden: [{}]", entry.symlinks.join(", ")));
    }
    if entry.native_input_count > 0 && !entry.trusted {
        blockers.push("native input files present without `trusted = true`".to_owned());
    }

    let mut sources = SourceMap::new();
    let compiled = compile_package_with_sources(
        dir,
        &CompilePkgOptions {
            target: options.target,
            offline: true,
            ..Default::default()
        },
        &mut sources,
    )
    .map_err(|diags| {
        diags
            .into_iter()
            .map(|d| d.message)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    let trust_card = compute_trust_card(&compiled, &compiled.graph.root_name)?;
    let digest = hash_package_dir(dir)?;

    let missing_docs: Vec<String> = entry
        .symbols
        .iter()
        .filter(|s| s.doc.is_none())
        .map(|s| s.name.clone())
        .collect();
    let docs = DocCheck {
        has_readme: entry.maintenance.has_readme,
        readme_lines: entry.maintenance.readme_lines,
        documented_pub_items: entry.maintenance.documented_symbols,
        total_pub_items: entry.symbols.len(),
        missing_docs,
    };
    if options.require_docs {
        if !docs.has_readme {
            blockers.push("missing README.md".to_owned());
        }
        if !docs.missing_docs.is_empty() {
            blockers.push(format!(
                "public items missing doc comments: [{}]",
                docs.missing_docs.join(", ")
            ));
        }
    }
    if options.require_license && !entry.maintenance.has_license {
        blockers.push("missing `[package] license` declaration".to_owned());
    }
    if options.require_slime_compat && !entry.maintenance.has_slime_compat {
        blockers.push("missing `[package] slime` compatibility range".to_owned());
    }

    let mut breaking = false;
    let mut changes_count = 0usize;
    let mut consumer_failures = Vec::new();
    if let Some(baseline) = &options.baseline_dir {
        let report = compare_upgrade(baseline, dir, &options.consumers)?;
        breaking = report.breaking();
        changes_count = report.changes.len();
        for c in report.consumers {
            if !c.errors.is_empty() {
                consumer_failures.push((c.name, c.errors));
            }
        }
        if breaking {
            blockers.push(format!(
                "breaking upgrade detected ({changes_count} change(s), {} failing consumer(s))",
                consumer_failures.len()
            ));
        }
    } else if !options.consumers.is_empty() {
        return Err("`consumers` compatibility check requires `baseline_dir`".to_owned());
    }

    let staged_release = match &options.stage_registry_dir {
        Some(stage_dir) => {
            let owner = options
                .owner_key
                .as_ref()
                .ok_or("`stage_registry_dir` requires `owner_key`")?;
            let log = options
                .log_key
                .as_ref()
                .ok_or("`stage_registry_dir` requires `log_key`")?;
            if !blockers.is_empty() {
                None
            } else {
                let rel = publish_registry_package(stage_dir, dir, owner, log)?;
                let status = verify_registry_log(stage_dir)?;
                if status.head_hash != rel.log_hash || status.seq < rel.log_seq {
                    return Err("staged registry verification disagrees with published release".to_owned());
                }
                Some(rel)
            }
        }
        None => None,
    };

    let passed = blockers.is_empty();
    Ok(RehearseReport {
        name: entry.name.clone(),
        version: entry.version.clone(),
        digest,
        trust_card,
        docs,
        breaking,
        changes_count,
        consumer_failures,
        staged_release,
        catalog_entry: entry,
        passed,
        blockers,
    })
}
