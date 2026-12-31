//! Compare checked source contracts and replay known consumers without touching their locks.
mod semantic;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use slime_diagnostics::{Diagnostic, SourceMap};
use slime_interop::{AbiType, EnumId, StructId, TargetAbi};

use crate::compile::compile_graph;
use crate::graph::{resolve_with_replacement, Replacement};
use crate::iface::{format_generics, format_hir_ty};
use crate::{
    compile_package_with_sources, CompilePkgOptions, CompiledPackage, Manifest, PackageMeta,
    TargetKind,
};

/// A single changed public contract on a specific target.
#[derive(Debug, PartialEq, Eq)]
pub struct ContractChange {
    /// Platform on which the change was observed.
    pub target: TargetKind,
    /// Public name, or package name for target changes.
    pub item: String,
    /// Contract dimension, such as signature, failure type or layout.
    pub aspect: &'static str,
    /// Previous contract, absent for an addition.
    pub before: Option<String>,
    /// Candidate contract, absent for a removal.
    pub after: Option<String>,
    /// Whether a previously valid caller may need to change.
    pub breaking: bool,
}

/// Recheck of an existing dependency edge with the candidate substituted.
#[derive(Debug)]
pub struct ConsumerImpact {
    /// Consumer package.
    pub name: String,
    /// Platform under test.
    pub target: TargetKind,
    /// Candidate compilation failures. Empty if the consumer still builds.
    pub errors: Vec<String>,
}

/// Public differences and observed consumer compatibility.
#[derive(Debug)]
pub struct UpgradeReport {
    /// Canonical package being upgraded.
    pub name: String,
    /// Baseline version.
    pub from: String,
    /// Candidate version.
    pub to: String,
    /// Deterministic, target-specific changes.
    pub changes: Vec<ContractChange>,
    /// Results for supplied downstream packages.
    pub consumers: Vec<ConsumerImpact>,
    /// Total Slime source bytes before the upgrade.
    pub source_bytes_before: usize,
    /// Total Slime source bytes after the upgrade.
    pub source_bytes_after: usize,
    /// Total native input bytes before the upgrade.
    pub native_bytes_before: usize,
    /// Total native input bytes after the upgrade.
    pub native_bytes_after: usize,
    /// Previous declared `[package] license`, if any.
    pub license_before: Option<String>,
    /// Candidate declared `[package] license`, if any.
    pub license_after: Option<String>,
    /// Previous transitive `host_tools`.
    pub host_tools_before: Vec<String>,
    /// Candidate transitive `host_tools`.
    pub host_tools_after: Vec<String>,
    /// Previous transitive native `links`.
    pub links_before: Vec<String>,
    /// Candidate transitive native `links`.
    pub links_after: Vec<String>,
}

impl UpgradeReport {
    /// True if the public contract may break callers or a consumer actually failed.
    pub fn breaking(&self) -> bool {
        self.changes.iter().any(|c| c.breaking)
            || self.consumers.iter().any(|c| !c.errors.is_empty())
    }
}

fn metadata(root: &Path) -> Result<PackageMeta, String> {
    Manifest::load(&root.join("slime.toml"))?
        .package
        .ok_or_else(|| "expected a package directory, found a virtual workspace".to_owned())
}

fn messages(errors: Vec<Diagnostic>, sources: &SourceMap) -> Vec<String> {
    errors
        .into_iter()
        .map(|d| {
            let location = d
                .primary_span()
                .and_then(|span| sources.locate(span))
                .map(|(file, start, _)| format!("{}:{start} ", file.name()))
                .unwrap_or_default();
            let code = d.code.map(|code| format!("{code} ")).unwrap_or_default();
            format!("{location}{code}{}", d.message)
        })
        .collect()
}

fn checked(root: &Path, options: &CompilePkgOptions) -> Result<CompiledPackage, String> {
    let mut sources = SourceMap::new();
    compile_package_with_sources(root, options, &mut sources).map_err(|errors| {
        format!(
            "{} check failed for {}\n{}",
            options.target.as_str(),
            root.display(),
            messages(errors, &sources).join("\n")
        )
    })
}

/// Compare two package directories and compile each supplied consumer with both revisions.
/// Consumer baselines must resolve the same package contents as `old`.
pub fn compare_upgrade(
    old: &Path,
    new: &Path,
    consumers: &[PathBuf],
) -> Result<UpgradeReport, String> {
    compare_upgrade_with_repin(old, new, consumers, false)
}

/// Preview a candidate with the consumer's exact vendor pin updated in memory.
/// Separate semantic version requirements always remain in force.
pub fn compare_upgrade_with_repin(
    old: &Path,
    new: &Path,
    consumers: &[PathBuf],
    repin: bool,
) -> Result<UpgradeReport, String> {
    compare_upgrade_with_checks(old, new, consumers, repin, |_, _| Ok(Vec::new()))
}

/// Check the exact package graphs used in the comparison. Called once for
/// each common target, then for every successfully substituted consumer.
/// The caller can replay against both verified images before changing any pins.
pub fn compare_upgrade_with_checks(
    old: &Path,
    new: &Path,
    consumers: &[PathBuf],
    repin: bool,
    mut observe: impl FnMut(&CompiledPackage, &CompiledPackage) -> Result<Vec<ContractChange>, String>,
) -> Result<UpgradeReport, String> {
    let baseline = metadata(old)?;
    let candidate = metadata(new)?;
    if baseline.name != candidate.name {
        return Err(format!(
            "cannot compare different packages `{}` and `{}`",
            baseline.name, candidate.name
        ));
    }
    let old_size = package_size_bytes(old)?;
    let new_size = package_size_bytes(new)?;
    let mut report = UpgradeReport {
        name: baseline.name,
        from: baseline.version.to_string(),
        to: candidate.version.to_string(),
        changes: Vec::new(),
        consumers: Vec::new(),
        source_bytes_before: old_size.0,
        source_bytes_after: new_size.0,
        native_bytes_before: old_size.1,
        native_bytes_after: new_size.1,
        license_before: baseline.license.clone(),
        license_after: candidate.license.clone(),
        host_tools_before: baseline.host_tools.clone(),
        host_tools_after: candidate.host_tools.clone(),
        links_before: baseline.links.clone(),
        links_after: candidate.links.clone(),
    };
    let mut digests = BTreeMap::new();
    for target in [TargetKind::Native, TargetKind::Web] {
        let options = CompilePkgOptions {
            target,
            offline: true,
            ..Default::default()
        };
        let before = baseline
            .targets
            .contains(&target)
            .then(|| checked(old, &options))
            .transpose()?;
        let after = candidate
            .targets
            .contains(&target)
            .then(|| checked(new, &options))
            .transpose()?;
        if let Some(pkg) = &before {
            digests.insert(target, pkg.graph.packages[&report.name].sha256.clone());
        }
        if let (Some(old), Some(new)) = (&before, &after) {
            semantic::compare(
                target,
                &old.interfaces[&report.name],
                &new.interfaces[&report.name],
                &mut report.changes,
            );
            report.changes.extend(observe(old, new)?);
            let previous = contracts(old)?;
            let current = contracts(new)?;
            let keys: BTreeSet<_> = previous.keys().chain(current.keys()).collect();
            for key in keys {
                let before = previous.get(key);
                let after = current.get(key);
                if before == after {
                    continue;
                }
                // Removing a required capability or adding a guarantee relaxes a contract.
                let breaking = match key.1 {
                    "requires" => {
                        let function = |pkg: &CompiledPackage| {
                            pkg.interfaces[&report.name]
                                .functions
                                .iter()
                                .find(|f| f.name == key.0)
                                .map(|f| f.needs.clone())
                        };
                        match (function(old), function(new)) {
                            (Some(a), Some(b)) => b.iter().any(|need| !a.contains(need)),
                            _ => false,
                        }
                    }
                    "trait method" => key.0.split_once('.').is_some_and(|(owner, _)| {
                        previous.contains_key(&(owner.to_owned(), "trait"))
                    }),
                    "capabilities" | "host_tools" | "links" => {
                        fn split_caps(opt: Option<&String>) -> BTreeSet<&str> {
                            opt.into_iter()
                                .flat_map(|s| s.split(", ").filter(|c| !c.is_empty()))
                                .collect()
                        }
                        let old_caps = split_caps(before);
                        let new_caps = split_caps(after);
                        new_caps.iter().any(|c| !old_caps.contains(c))
                    }
                    "trusted" => before.is_none() && after.is_some_and(|v| v == "true"),
                    "license" | "native inputs" => true,
                    _ => before.is_some(),
                };
                report.changes.push(ContractChange {
                    target,
                    item: key.0.clone(),
                    aspect: key.1,
                    before: before.cloned(),
                    after: after.cloned(),
                    breaking,
                });
            }
        } else if before.is_some() != after.is_some() {
            report.changes.push(ContractChange {
                target,
                item: report.name.clone(),
                aspect: "target",
                breaking: before.is_some(),
                before: before.map(|_| "enabled".into()),
                after: after.map(|_| "enabled".into()),
            });
        }
    }

    let replacement = new.canonicalize().map_err(|e| e.to_string())?;
    for root in consumers {
        let consumer = metadata(root)?;
        let mut matched = false;
        for target in consumer.targets {
            let options = CompilePkgOptions {
                target,
                offline: true,
                ..Default::default()
            };
            let original = checked(root, &options)?;
            let Some(dep) = original.graph.packages.get(&report.name) else {
                continue;
            };
            if dep.name == consumer.name || digests.get(&target) != Some(&dep.sha256) {
                return Err(format!(
                    "consumer `{}` does not resolve the supplied baseline for `{}` on {}",
                    consumer.name,
                    report.name,
                    target.as_str()
                ));
            }
            matched = true;
            let mut sources = SourceMap::new();
            let edge = Replacement {
                installed: &dep.root,
                candidate: &replacement,
                proposed_pin: repin.then_some(&candidate.version),
            };
            let result = resolve_with_replacement(root, target, Some(edge), &mut sources)
                .and_then(|(graph, linked)| compile_graph(graph, linked, &options, &sources));
            if let Ok(candidate) = &result {
                report.changes.extend(observe(&original, candidate)?);
            }
            report.consumers.push(ConsumerImpact {
                name: consumer.name.clone(),
                target,
                errors: result
                    .err()
                    .map(|errors| messages(errors, &sources))
                    .unwrap_or_default(),
            });
        }
        if !matched {
            return Err(format!(
                "consumer `{}` does not depend on `{}`",
                consumer.name, report.name
            ));
        }
    }
    Ok(report)
}

type Contracts = BTreeMap<(String, &'static str), String>;

fn contracts(pkg: &CompiledPackage) -> Result<Contracts, String> {
    let root = &pkg.graph.packages[&pkg.graph.root_name];
    let iface = &pkg.interfaces[&root.name];
    let mut out = Contracts::new();
    let caps: Vec<String> = pkg
        .graph
        .transitive_capabilities(&root.name)
        .into_iter()
        .collect();
    if !caps.is_empty() {
        out.insert((root.name.clone(), "capabilities"), caps.join(", "));
    }
    if !pkg.graph.trusted_closure(&root.name).is_empty() || !root.native_inputs.is_empty() {
        out.insert((root.name.clone(), "trusted"), "true".to_owned());
    }
    if let Some(license) = root
        .manifest
        .package
        .as_ref()
        .and_then(|m| m.license.as_ref())
    {
        out.insert((root.name.clone(), "license"), license.clone());
    }
    let host_tools: Vec<String> = pkg
        .graph
        .transitive_host_tools(&root.name)
        .into_iter()
        .collect();
    if !host_tools.is_empty() {
        out.insert((root.name.clone(), "host_tools"), host_tools.join(", "));
    }
    let links: Vec<String> = pkg.graph.transitive_links(&root.name).into_iter().collect();
    if !links.is_empty() {
        out.insert((root.name.clone(), "links"), links.join(", "));
    }
    let mut transitive_native = BTreeMap::new();
    let mut visited = BTreeSet::new();
    let mut stack = vec![root.name.clone()];
    while let Some(name) = stack.pop() {
        if !visited.insert(name.clone()) {
            continue;
        }
        if let Some(p) = pkg.graph.packages.get(&name) {
            for (rel, digest) in &p.native_inputs {
                let key = if name == root.name {
                    rel.clone()
                } else {
                    format!("{name}:{rel}")
                };
                transitive_native.insert(key, digest.clone());
            }
            for dep in p.deps.values() {
                stack.push(dep.clone());
            }
        }
    }
    if let Some(native_digest) = crate::hash::native_inputs_digest(&transitive_native) {
        let files: Vec<&str> = transitive_native.keys().map(String::as_str).collect();
        out.insert(
            (root.name.clone(), "native inputs"),
            format!("{native_digest} ({})", files.join(", ")),
        );
    }
    for f in &iface.functions {
        let args = f
            .params
            .iter()
            .map(|(name, ty)| format!("{name}: {ty}"))
            .collect::<Vec<_>>();
        let aspect = match f.name.split_once('.') {
            Some((owner, _)) if pkg.hir.traits.values().any(|t| t.name == owner) => "trait method",
            _ => "signature",
        };
        out.insert(
            (f.name.clone(), aspect),
            format!("{}({}) -> {}", f.generics, args.join(", "), f.ret),
        );
        if let Some(failure) = &f.failure {
            out.insert((f.name.clone(), "failure type"), failure.clone());
        }
        if f.no_alloc {
            out.insert((f.name.clone(), "effect"), "@no_alloc".into());
        }
        if !f.needs.is_empty() {
            out.insert((f.name.clone(), "requires"), f.needs.join(", "));
        }
    }
    for ty in &iface.types {
        out.insert(
            (ty.name.clone(), "layout promise"),
            ty.layout_promise.clone(),
        );
        let mut members = ty
            .fields
            .iter()
            .map(|f| format!("{}: {}", f.name, f.ty))
            .collect::<Vec<_>>();
        members.extend(
            ty.variants
                .iter()
                .map(|v| format!("{}({})", v.name, v.payload.join(", "))),
        );
        out.insert(
            (ty.name.clone(), "type"),
            format!("{}{} {{ {} }}", ty.kind, ty.generics, members.join(", ")),
        );
    }
    // Check each public spelling separately. Re-exports can rename a
    // dependency item or expose the same declaration along multiple paths.
    for (path, symbol) in &root.public_symbols {
        let Some(id) = pkg.hir.symbols.get(symbol) else {
            continue;
        };
        if let Some(alias) = pkg.hir.type_aliases.get(id) {
            let ty = alias
                .target
                .as_ref()
                .map(format_hir_ty)
                .unwrap_or_else(|| "opaque".into());
            out.insert(
                (path.clone(), "alias"),
                format!("{} = {ty}", format_generics(&alias.generics)),
            );
        } else if let Some(tr) = pkg.hir.traits.get(id) {
            out.insert(
                (path.clone(), "trait"),
                format!("trait {}", format_generics(&tr.generics)),
            );
        } else if let Some(c) = pkg.hir.consts.get(id) {
            let value = c
                .value
                .as_ref()
                .and_then(|v| {
                    pkg.sources
                        .get(v.span.file)?
                        .source()
                        .get(v.span.start as usize..v.span.end as usize)
                })
                .unwrap_or("");
            out.insert(
                (path.clone(), "constant"),
                format!("{} = {value}", format_hir_ty(&c.ty)),
            );
        }
    }

    // Physical layouts come from the ABI emitter, including private fields observable via FFI.
    // `checked` already rejected invalid `@export` items; fall back to explicit exports when a
    // Slime-only library exposes non-C-ABI `pub` items such as `Vec`.
    let fallback = slime_lower::lower_to_interop(&pkg.graph.root_name, &pkg.hir, &pkg.check);
    let abi = fallback.as_ref().unwrap_or(&pkg.interop);
    let target = match pkg.graph.target {
        TargetKind::Native => TargetAbi::NATIVE64,
        TargetKind::Web => TargetAbi::WASM32,
    };
    for func in &abi.functions {
        let args = func
            .params
            .iter()
            .map(|p| abi.mangle_type_name(&p.ty))
            .collect::<Vec<_>>();
        out.insert(
            (func.name.clone(), "export"),
            format!(
                "{}({}) -> {}",
                func.export_symbol,
                args.join(", "),
                abi.mangle_type_name(&func.ret)
            ),
        );
    }
    for (i, ty) in abi.structs.iter().enumerate() {
        let layout = abi
            .layout_of(&AbiType::Struct(StructId(i)), target)
            .map_err(|e| e.to_string())?;
        let fields = ty
            .fields
            .iter()
            .zip(layout.fields)
            .map(|(f, l)| {
                format!(
                    "{}: {} at {}",
                    f.name,
                    abi.mangle_type_name(&f.ty),
                    l.offset
                )
            })
            .collect::<Vec<_>>();
        out.insert(
            (ty.name.clone(), "ABI layout"),
            format!(
                "{} bytes, align {}, {}",
                layout.size,
                layout.align,
                fields.join(", ")
            ),
        );
    }
    for (i, ty) in abi.enums.iter().enumerate() {
        let layout = abi
            .layout_of(&AbiType::Enum(EnumId(i)), target)
            .map_err(|e| e.to_string())?;
        let variants = ty
            .variants
            .iter()
            .map(|v| {
                let payload = v
                    .payload
                    .as_ref()
                    .map(|p| abi.mangle_type_name(p))
                    .unwrap_or_default();
                format!("{}({payload}) = {}", v.name, v.tag)
            })
            .collect::<Vec<_>>();
        let payload = layout
            .payload_offset
            .map(|offset| format!(", payload at {offset}"))
            .unwrap_or_default();
        out.insert(
            (ty.name.clone(), "ABI layout"),
            format!(
                "{} bytes, align {}{payload}, {}",
                layout.size,
                layout.align,
                variants.join(", ")
            ),
        );
    }
    Ok(out)
}

fn package_size_bytes(root: &Path) -> Result<(usize, usize), String> {
    let mut slime_files = Vec::new();
    crate::hash::collect_slime_files(root, root, &mut slime_files)?;
    let mut source_bytes = 0usize;
    for rel in slime_files {
        source_bytes += std::fs::metadata(root.join(rel))
            .map_err(|e| format!("failed to stat source file: {e}"))?
            .len() as usize;
    }
    let scan = crate::hash::scan_package_safety(root)?;
    let mut native_bytes = 0usize;
    for rel in scan.native_inputs.keys() {
        native_bytes += std::fs::metadata(root.join(rel))
            .map_err(|e| format!("failed to stat native input: {e}"))?
            .len() as usize;
    }
    Ok((source_bytes, native_bytes))
}

impl CompiledPackage {
    /// Recheck a direct path upgrade and any 0.5 source migration in memory.
    /// Only the path already resolved by substitution and the edition may change.
    pub fn preview_upgrade(
        &self,
        dependency: &str,
        manifest: &str,
        sources: &BTreeMap<PathBuf, String>,
    ) -> Result<Self, String> {
        use crate::{hash_package_sources, DepSource, Edition};
        let mut graph = self.graph.clone();
        let candidate = graph
            .packages
            .get(dependency)
            .ok_or("unknown dependency")?
            .root
            .clone();
        let root = graph
            .packages
            .get_mut(&graph.root_name)
            .ok_or("missing consumer")?;
        let parsed = Manifest::parse(manifest)?;
        let mut expected = root.manifest.clone();
        let dep = expected
            .dependencies
            .get_mut(dependency)
            .ok_or("expected a direct dependency")?;
        if !matches!(dep.source, DepSource::Path(_)) {
            return Err("applying an upgrade requires a direct path dependency".into());
        }
        let proposed = parsed
            .dependencies
            .get(dependency)
            .ok_or("missing dependency")?;
        let DepSource::Path(path) = &proposed.source else {
            return Err("expected a path".into());
        };
        if root
            .root
            .join(path)
            .canonicalize()
            .map_err(|e| e.to_string())?
            != candidate
        {
            return Err("proposed path differs from the checked candidate".into());
        }
        dep.source = proposed.source.clone();
        if parsed
            .package
            .as_ref()
            .is_some_and(|p| p.edition == Edition::V05)
        {
            expected.package.as_mut().ok_or("missing package")?.edition = Edition::V05;
        }
        if parsed != expected {
            return Err("upgrade would alter unrelated manifest settings".into());
        }
        root.manifest = parsed;
        root.manifest_source = manifest.into();
        for (path, text) in sources {
            if path == &root.entry_file {
                root.entry_source.clone_from(text);
            } else {
                std::sync::Arc::make_mut(&mut root.sources)
                    .get_mut(path)
                    .ok_or_else(|| format!("{} is outside the package snapshot", path.display()))?
                    .clone_from(text);
            }
        }
        let files = root.source_snapshot().collect::<BTreeMap<_, _>>();
        root.sha256 = hash_package_sources(&root.root, Some(manifest.as_bytes()), |path| {
            files
                .get(path)
                .map(|s| std::borrow::Cow::Borrowed(s.as_bytes()))
                .ok_or_else(|| format!("unexpected source {}", path.display()))
        })?;
        graph
            .recheck_overlay(CompilePkgOptions::default().abi_exports)
            .map_err(|errors| {
                errors
                    .into_iter()
                    .map(|e| e.message)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
    }
}
