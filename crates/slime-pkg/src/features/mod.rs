//! Additive-only package feature validation, monotonicity checking, and pair-matrix evaluation.
//!
//! Features in Slime only add capabilities, dependencies, items, or fallback branches:
//! disabling/negating tokens (`!feat`, `-feat`, `disable:...`) and disabling manifest keys
//! (`disables`, `removes`, `without`, `excludes`) are rejected with named diagnostics.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use slime_diagnostics::Diagnostic;
pub use slime_syntax::targets::{is_valid_feature_name, lookup_target_profile, TargetContext, TargetProfile};

use crate::compile::{compile_package_with_target_and_features, AbiExports, CompilePkgOptions};
use crate::graph::{plan_features_for_manifest, FeaturePlan};
use crate::manifest::{Manifest, TargetKind};
use slime_diagnostics::SourceMap;
use slime_lower::BuildProfile;

/// Manifest table keys forbidden under `[features.<name>]` because features only add.
pub const FORBIDDEN_FEATURE_KEYS: &[&str] = &[
    "disables",
    "disable",
    "removes",
    "remove",
    "without",
    "excludes",
    "exclude",
];

/// Validates that a single feature token is strictly additive and well-formed.
///
/// Accepts `feature`, `dep:optional_dep`, or `dep/feature`.
/// Rejects negations (`!foo`, `-foo`, `disable:foo`, `no:foo`, `without:foo`, `remove:foo`).
pub fn validate_feature_token(token: &str) -> Result<(), String> {
    if token.is_empty() {
        return Err("feature token cannot be empty".to_owned());
    }
    if token.starts_with('!')
        || token.starts_with('-')
        || token.starts_with("disable:")
        || token.starts_with("no:")
        || token.starts_with("without:")
        || token.starts_with("remove:")
    {
        return Err(format!(
            "features only add: disabling token `{token}` is forbidden"
        ));
    }
    if let Some(dep) = token.strip_prefix("dep:") {
        if !is_valid_feature_name(dep) {
            return Err(format!("invalid optional dependency feature token `{token}`"));
        }
        return Ok(());
    }
    if let Some((dep, child)) = token.split_once('/') {
        if child.contains('/') || !is_valid_feature_name(dep) || !is_valid_feature_name(child) {
            return Err(format!("invalid dependency feature token `{token}`"));
        }
        return Ok(());
    }
    if !is_valid_feature_name(token) {
        return Err(format!("invalid feature name `{token}`"));
    }
    Ok(())
}

/// Validates that every feature definition in `manifest` obeys additive-only rules.
pub fn validate_additive_manifest(manifest: &Manifest) -> Result<(), String> {
    for (feature, spec) in &manifest.features {
        if !is_valid_feature_name(feature) {
            return Err(format!("invalid feature name `{feature}`"));
        }
        for token in &spec.enables {
            validate_feature_token(token)
                .map_err(|e| format!("in `[features].{feature}`: {e}"))?;
        }
        for conflict in &spec.conflicts {
            if !is_valid_feature_name(conflict) {
                return Err(format!(
                    "invalid conflicting feature name `{conflict}` in `[features.{feature}]`"
                ));
            }
            if conflict == feature {
                return Err(format!(
                    "feature `{feature}` cannot declare a conflict with itself"
                ));
            }
        }
    }
    Ok(())
}

fn local_enables_closure(manifest: &Manifest) -> BTreeMap<String, BTreeSet<String>> {
    let mut closure: BTreeMap<String, BTreeSet<String>> = manifest
        .features
        .iter()
        .map(|(feat, spec)| {
            let direct = spec
                .enables
                .iter()
                .filter(|tok| manifest.features.contains_key(tok.as_str()))
                .cloned()
                .collect();
            (feat.clone(), direct)
        })
        .collect();
    let names: Vec<String> = closure.keys().cloned().collect();
    let mut changed = true;
    while changed {
        changed = false;
        for name in &names {
            let cur: Vec<String> = closure[name].iter().cloned().collect();
            for mid in cur {
                let Some(nexts) = closure.get(&mid).cloned() else {
                    continue;
                };
                let entry = closure.entry(name.clone()).or_default();
                for n in nexts {
                    if &n != name && entry.insert(n) {
                        changed = true;
                    }
                }
            }
        }
    }
    closure
}

/// Returns transitively closed `(from, to)` local feature enablement edges (`from != to`).
pub fn manifest_feature_enables(manifest: &Manifest) -> Vec<(String, String)> {
    let closure = local_enables_closure(manifest);
    let mut edges = Vec::new();
    for (from, targets) in closure {
        for to in targets {
            if from != to {
                edges.push((from.clone(), to));
            }
        }
    }
    edges
}

/// Returns normalized symmetric conflict pairs `(a, b)` with `a < b`, closed under
/// transitive local `enables` (so if `a` enables `x` and `x` conflicts with `y`,
/// `(a, y)` is also included).
pub fn manifest_feature_conflicts(manifest: &Manifest) -> Vec<(String, String)> {
    let closure = local_enables_closure(manifest);
    let mut enabled_by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (from, targets) in &closure {
        enabled_by.entry(from.clone()).or_default().push(from.clone());
        for to in targets {
            enabled_by.entry(to.clone()).or_default().push(from.clone());
        }
    }
    let mut pairs = BTreeSet::new();
    for (feature, spec) in &manifest.features {
        for other in &spec.conflicts {
            if other == feature {
                continue;
            }
            let lefts = enabled_by
                .get(feature)
                .map(Vec::as_slice)
                .unwrap_or(std::slice::from_ref(feature));
            let rights = enabled_by
                .get(other)
                .map(Vec::as_slice)
                .unwrap_or(std::slice::from_ref(other));
            for a in lefts {
                for b in rights {
                    if a == b {
                        continue;
                    }
                    let pair = if a < b {
                        (a.clone(), b.clone())
                    } else {
                        (b.clone(), a.clone())
                    };
                    pairs.insert(pair);
                }
            }
        }
    }
    pairs.into_iter().collect()
}

/// Returns all feature names declared under `[features]` in `manifest`.
pub fn declared_feature_names(manifest: &Manifest) -> BTreeSet<String> {
    manifest.features.keys().cloned().collect()
}

/// Expands `requested` features against `manifest` (including `default` and
/// transitive `enables` closure) for `target`.
pub fn resolve_enabled_features(
    manifest: &Manifest,
    target: TargetKind,
    requested: &[String],
) -> Result<BTreeSet<String>, Vec<Diagnostic>> {
    let pkg_name = manifest
        .package
        .as_ref()
        .map(|p| p.name.as_str())
        .unwrap_or("<package>");
    let mut with_default = requested.to_vec();
    if manifest.features.contains_key("default") && !with_default.iter().any(|f| f == "default") {
        with_default.push("default".to_owned());
    }
    let plan = plan_features_for_manifest(pkg_name, manifest, target, &with_default);
    if !plan.diagnostics.is_empty() {
        return Err(plan.diagnostics);
    }
    Ok(plan.enabled)
}

/// Builds the [`TargetContext`] for a compilation against a resolved root package.
pub fn build_target_context(
    target_kind: TargetKind,
    target_id: Option<&str>,
    enabled_features: &BTreeSet<String>,
    root_manifest: &Manifest,
) -> Result<TargetContext, Box<Diagnostic>> {
    let profile = match target_id {
        Some(raw) => {
            let Some(profile) = lookup_target_profile(raw) else {
                return Err(Box::new(
                    Diagnostic::error(format!(
                        "unknown target profile `{raw}` (expected a P08 target id, triple, or alias)"
                    ))
                    .with_code("E0218"),
                ));
            };
            let is_web = profile.kind() == slime_syntax::targets::TargetKindName::Web;
            let expected_kind = if is_web {
                TargetKind::Web
            } else {
                TargetKind::Native
            };
            if expected_kind != target_kind {
                return Err(Box::new(
                    Diagnostic::error(format!(
                        "target profile `{}` has kind `{}`, which conflicts with `--target {}`",
                        profile.id,
                        expected_kind.as_str(),
                        target_kind.as_str()
                    ))
                    .with_code("E0218"),
                ));
            }
            profile
        }
        None => match target_kind {
            TargetKind::Web => {
                lookup_target_profile("wasm32-browser").expect("wasm32-browser exists")
            }
            TargetKind::Native => slime_syntax::targets::host_target_profile(),
        },
    };

    Ok(TargetContext::from_profile(profile, enabled_features.clone())
        .with_declared_features(
            declared_feature_names(root_manifest),
            manifest_feature_conflicts(root_manifest),
        )
        .with_feature_enables(manifest_feature_enables(root_manifest)))
}

/// Outcome of enabling a pair of package features simultaneously.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeaturePairOutcome {
    /// Pair compiled (or resolved) cleanly with the resulting active feature closure.
    Enabled(BTreeSet<String>),
    /// Pair was refused with an explicit diagnostic code and named reason.
    Refused {
        /// Diagnostic code explaining why the pair was rejected.
        code: String,
        /// Human-readable refusal reason.
        reason: String,
    },
}

/// Result row for one unordered pair `(feature_a, feature_b)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeaturePairResult {
    /// First feature name in the pair.
    pub feature_a: String,
    /// Second feature name in the pair.
    pub feature_b: String,
    /// Build or refusal outcome for the pair.
    pub outcome: FeaturePairOutcome,
}

/// Checks manifest-level feature monotonicity ("features only add"):
/// for every pair `(a, b)` that does not trigger a declared conflict,
/// `plan(a) ⊆ plan(a, b)` and `plan(b) ⊆ plan(a, b)` for both enabled features
/// and activated optional dependencies.
pub fn check_feature_monotonicity(
    manifest: &Manifest,
    target: TargetKind,
) -> Result<(), Vec<Diagnostic>> {
    let pkg_name = manifest
        .package
        .as_ref()
        .map(|p| p.name.as_str())
        .unwrap_or("<package>");
    let names: Vec<String> = manifest.features.keys().cloned().collect();
    let single_plans: BTreeMap<&str, FeaturePlan> = names
        .iter()
        .map(|f| {
            let plan = plan_features_for_manifest(pkg_name, manifest, target, std::slice::from_ref(f));
            (f.as_str(), plan)
        })
        .collect();

    let mut errors = Vec::new();
    for i in 0..names.len() {
        for j in (i + 1)..names.len() {
            let a = &names[i];
            let b = &names[j];
            let pair = plan_features_for_manifest(pkg_name, manifest, target, &[a.clone(), b.clone()]);
            if !pair.diagnostics.is_empty() {
                continue;
            }
            for single_name in [a.as_str(), b.as_str()] {
                let single = &single_plans[single_name];
                if !single.diagnostics.is_empty() {
                    continue;
                }
                for feat in &single.enabled {
                    if !pair.enabled.contains(feat) {
                        errors.push(
                            Diagnostic::error(format!(
                                "non-additive feature pair `{a}` + `{b}` in `{pkg_name}` drops feature `{feat}`"
                            ))
                            .with_code("E0219"),
                        );
                    }
                }
                for dep in &single.activated_optional {
                    if !pair.activated_optional.contains(dep) {
                        errors.push(
                            Diagnostic::error(format!(
                                "non-additive feature pair `{a}` + `{b}` in `{pkg_name}` drops optional dependency `{dep}`"
                            ))
                            .with_code("E0219"),
                        );
                    }
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Evaluates every unordered pair `{f_i, f_j}` (including singletons `i == j`) of features
/// declared in `pkg_dir/slime.toml` through full package parsing, checking, and MIR lowering.
pub fn evaluate_all_feature_pairs(
    pkg_dir: &Path,
    target: TargetKind,
    target_id: Option<&str>,
) -> Result<Vec<FeaturePairResult>, Vec<Diagnostic>> {
    let manifest = Manifest::load(&pkg_dir.join("slime.toml"))
        .map_err(|e| vec![Diagnostic::error(e).with_code("E0201")])?;
    let names: Vec<String> = manifest.features.keys().cloned().collect();
    let mut results = Vec::new();
    for i in 0..names.len() {
        for j in i..names.len() {
            let feature_a = names[i].clone();
            let feature_b = names[j].clone();
            let selected = if i == j {
                vec![feature_a.clone()]
            } else {
                vec![feature_a.clone(), feature_b.clone()]
            };
            let opts = CompilePkgOptions {
                target,
                profile: BuildProfile::Dev,
                locked: false,
                offline: true,
                abi_exports: AbiExports::ExplicitOnly,
            };
            let outcome = match compile_package_with_target_and_features(
                pkg_dir,
                &opts,
                target_id,
                &selected,
                &mut SourceMap::new(),
            ) {
                Ok(compiled) => {
                    let enabled = compiled
                        .graph
                        .packages
                        .get(&compiled.graph.root_name)
                        .map(|p| p.enabled_features.clone())
                        .unwrap_or_default();
                    FeaturePairOutcome::Enabled(enabled)
                }
                Err(diags) => {
                    let first = diags.first();
                    let code = first
                        .and_then(|d| d.code.as_ref().map(|c| c.0.to_owned()))
                        .unwrap_or_else(|| "E0213".to_owned());
                    let reason = first
                        .map(|d| d.message.clone())
                        .unwrap_or_else(|| "feature pair refused".to_owned());
                    FeaturePairOutcome::Refused { code, reason }
                }
            };
            results.push(FeaturePairResult {
                feature_a,
                feature_b,
                outcome,
            });
        }
    }
    Ok(results)
}
