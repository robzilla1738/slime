//! Multi-package compilation pipeline: resolves local workspace/package graphs, enforces
//! optional `--locked --offline` `slime.lock` verification, mangles non-root package symbols
//! canonically so duplicate public names (`dep_a.parse` vs `dep_b.parse`) coexist cleanly,
//! and lowers the linked graph into verified MIR, GPU IR, Interop ABI, and Package Interfaces.

pub(crate) mod buffer;
pub(crate) mod linked;
mod names;

use std::collections::BTreeMap;
use std::path::Path;

use slime_check::CheckResult;
use slime_diagnostics::{Diagnostic, FileId, SourceMap};
use crate::linked_source::LinkedSource;
use slime_gpu::GpuModule;
use slime_hir::HirModule;
use slime_interop::ExportModule;
use slime_lower::{
    lower_exports_to_interop, lower_to_gpu, lower_to_interop, lower_to_mir_with_profile,
    BuildProfile,
};
use slime_mir::Module as MirModule;

use crate::graph::{resolve_with_options, PackageGraph};
use crate::iface::PackageInterface;
use crate::lockfile::{verify_lockfile_for_target, Lockfile};
use crate::manifest::{EntryKind, Manifest, TargetKind};
use crate::trust::verify_package_permissions_with_files;

/// Controls which root functions must satisfy foreign C/WASM ABI rules (`E0611`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AbiExports {
    /// Export and ABI-check only functions annotated with `@export`.
    #[default]
    ExplicitOnly,
    /// Export `@export` functions, or fall back to all `pub` non-`@gpu` functions.
    PublicFallback,
}

/// Options controlling [`compile_package`] and [`compile_workspace`].
#[derive(Clone, Debug, Default)]
pub struct CompilePkgOptions {
    /// Target platform (`Native` or `Web`).
    pub target: TargetKind,
    /// Compiler build profile (`Dev` or `Release`).
    pub profile: BuildProfile,
    /// If `true`, verify resolved dependency graph and SHA-256 hashes against `slime.lock`.
    pub locked: bool,
    /// If `true`, forbid non-local fetches (local cache/path only).
    pub offline: bool,
    /// Controls which root functions cross the foreign ABI boundary.
    pub abi_exports: AbiExports,
}

/// Entry contract enforced for a compiled package root.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EntryContract {
    /// No entry contract is enforced.
    #[default]
    Unchecked,
    /// `check`/test contract: executable entries need `main`, an app adapter,
    /// or a `src/cli_main.c` host; libraries/tests and implicit test-only
    /// entries are valid.
    CheckOrTest,
    /// Default `run`: a package needs a top-level `main`.
    Run,
    /// Native executable build: needs `main` or a `src/cli_main.c` host.
    Executable,
    /// Native window/package entry: also accepts an app adapter export pair.
    ExecutableOrApp,
}

/// Entry facts read from a lowered package graph (or a parsed entry file).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryFacts {
    /// Manifest entry kind.
    pub kind: EntryKind,
    /// True when `[[bin]]` explicitly declared an executable target.
    pub explicit_bin: bool,
    /// Top-level `main` function exists.
    pub has_main: bool,
    /// At least one test exists in the linked root package (including modules).
    pub has_tests: bool,
    /// Both `slime_app_init` and `slime_app_step` are exported.
    pub has_app_exports: bool,
    /// `src/cli_main.c` exists in the package root.
    pub has_cli_main: bool,
}

impl EntryFacts {
    /// Whether this entry satisfies `contract`.
    pub fn satisfies(&self, contract: EntryContract) -> bool {
        match contract {
            EntryContract::Unchecked => true,
            EntryContract::CheckOrTest => {
                self.kind != EntryKind::Executable
                    || self.has_main
                    || self.has_app_exports
                    || self.has_cli_main
                    || (!self.explicit_bin && self.has_tests)
            }
            EntryContract::Run => self.has_main,
            EntryContract::Executable => self.has_main || self.has_cli_main,
            EntryContract::ExecutableOrApp => {
                self.has_main || self.has_app_exports || self.has_cli_main
            }
        }
    }

    fn missing_detail(&self, pkg_name: Option<&str>, label: &str) -> String {
        match pkg_name {
            Some(name) => format!(
                "missing `main` in executable entry `{label}` for package `{name}`"
            ),
            None => format!("missing `main` in executable `{label}`"),
        }
    }

    /// Human-readable missing-entry message for command errors.
    pub fn missing_message(
        &self,
        pkg_name: Option<&str>,
        label: &str,
        contract: EntryContract,
    ) -> String {
        let detail = self.missing_detail(pkg_name, label);
        match contract {
            EntryContract::Run => {
                if self.kind == EntryKind::Executable {
                    format!("{detail}; pass `--fn <name>` to run a specific function")
                } else {
                    format!(
                        "package `{}` is a library/test target with no `main`; pass `--fn <name>` to run a function",
                        pkg_name.unwrap_or(label)
                    )
                }
            }
            EntryContract::Executable => format!(
                "{detail}; add `fn main() -> i32 {{ 0 }}`, build a library with `--lib`, or link a native window app with `--window`"
            ),
            EntryContract::ExecutableOrApp => format!(
                "{detail}; add `fn main() -> i32 {{ 0 }}`, export an app, build a library with `--lib`, or provide `src/cli_main.c`"
            ),
            EntryContract::CheckOrTest => {
                format!("{detail}; add `fn main() -> i32` or declare a library/test target")
            }
            EntryContract::Unchecked => detail,
        }
    }

    /// Missing-entry diagnostic with actionable help.
    pub fn diagnostic(
        &self,
        pkg_name: Option<&str>,
        label: &str,
        contract: EntryContract,
    ) -> Diagnostic {
        let help = match contract {
            EntryContract::Run => {
                "pass `--fn <name>` to run a function, or add `fn main() -> i32 { 0 }`"
            }
            _ => "add `fn main() -> i32 { 0 }`, export an app with `@export(\"slime_app_init\")` and `@export(\"slime_app_step\")`, declare a library with `--lib`, or provide `src/cli_main.c`",
        };
        Diagnostic::error(self.missing_detail(pkg_name, label))
            .with_code("E0201")
            .with_help(help)
    }
}

/// Complete output of compiling a local multi-package Slime graph.
#[derive(Clone, Debug)]
pub struct CompiledPackage {
    /// Validated topological package graph.
    pub graph: PackageGraph,
    /// Diagnostic listing with canonical declaration names. Compilation uses the AST directly.
    pub linked_source: String,
    /// Original source files for HIR spans.
    pub sources: SourceMap,
    /// Resolved lockfile matching the compiled graph.
    pub lockfile: Lockfile,
    /// Checked HIR of the linked program.
    pub hir: HirModule,
    /// Type-checker result of the linked program.
    pub check: CheckResult,
    /// Lowered MIR module (under requested [`BuildProfile`]).
    pub mir: MirModule,
    /// Optional GPU shader module (present when `@gpu` entry points exist).
    pub gpu: Option<GpuModule>,
    /// Interop ABI export module.
    pub interop: ExportModule,
    /// Machine-readable interfaces and §8 type projections keyed by package name.
    pub interfaces: BTreeMap<String, PackageInterface>,
}

impl CompiledPackage {
    /// Read entry facts from the lowered root package graph.
    pub fn entry_facts(&self) -> EntryFacts {
        let Some(root) = self.graph.packages.get(&self.graph.root_name) else {
            return EntryFacts {
                kind: EntryKind::Executable,
                explicit_bin: false,
                has_main: false,
                has_tests: false,
                has_app_exports: false,
                has_cli_main: false,
            };
        };
        let has_main = self
            .hir
            .symbols
            .get("main")
            .and_then(|id| self.hir.fns.get(id))
            .is_some_and(|f| f.owner.is_none() && f.trait_id.is_none() && !f.from_std)
            || self.mir.func_by_name("main").is_some();
        let has_export =
            |sym: &str| self.interop.functions.iter().any(|f| f.export_symbol == sym);
        EntryFacts {
            kind: root.manifest.entry_kind(&root.entry_file),
            explicit_bin: !root.manifest.bins.is_empty(),
            has_main,
            has_tests: !self.hir.tests.is_empty(),
            has_app_exports: has_export("slime_app_init") && has_export("slime_app_step"),
            has_cli_main: root.root.join("src/cli_main.c").is_file(),
        }
    }

    /// Root entry path relative to the package root.
    pub fn root_entry_label(&self) -> String {
        self.graph
            .packages
            .get(&self.graph.root_name)
            .map(|root| {
                root.entry_file
                    .strip_prefix(&root.root)
                    .unwrap_or(&root.entry_file)
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .unwrap_or_else(|| "<entry>".to_owned())
    }

    /// Root package display name.
    pub fn root_package_name(&self) -> String {
        self.graph
            .packages
            .get(&self.graph.root_name)
            .and_then(|root| root.manifest.package.as_ref().map(|pkg| pkg.name.clone()))
            .unwrap_or_else(|| self.graph.root_name.clone())
    }

    /// Validate this package against `contract`.
    pub fn validate_entry(&self, contract: EntryContract) -> Result<(), Vec<Diagnostic>> {
        let facts = self.entry_facts();
        if facts.satisfies(contract) {
            Ok(())
        } else {
            let label = self.root_entry_label();
            let name = self.root_package_name();
            Err(vec![facts.diagnostic(Some(&name), &label, contract)])
        }
    }
}

/// Compiles a single package (and all transitive local dependencies) at `pkg_dir`.
pub fn compile_package(
    pkg_dir: &Path,
    options: &CompilePkgOptions,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    compile_package_with_sources(pkg_dir, options, &mut SourceMap::new())
}

/// Compile with diagnostics mapped back to the original source files.
pub fn compile_package_with_sources(
    pkg_dir: &Path,
    options: &CompilePkgOptions,
    sources: &mut SourceMap,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    compile_package_with_target_and_features(pkg_dir, options, None, &[], sources)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompileMode {
    Full,
    Check,
}

/// Compiles a package with explicit root feature selections enabled.
pub fn compile_package_with_features(
    pkg_dir: &Path,
    options: &CompilePkgOptions,
    features: &[String],
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    let mut sources = SourceMap::new();
    let (graph, linked) = resolve_with_options(
        pkg_dir,
        options.target,
        None,
        &mut sources,
        features,
        &BTreeMap::new(),
        None,
    )?;
    compile_graph_inner(graph, linked, options, None, &mut sources, None, false, CompileMode::Full)
}

/// Compiles a package for an explicit P08 target profile ID/triple and root features.
pub fn compile_package_with_target_and_features(
    pkg_dir: &Path,
    options: &CompilePkgOptions,
    target_id: Option<&str>,
    features: &[String],
    sources: &mut SourceMap,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    let (graph, linked) = resolve_with_options(
        pkg_dir,
        options.target,
        None,
        sources,
        features,
        &BTreeMap::new(),
        None,
    )?;
    compile_graph_inner(graph, linked, options, target_id, sources, None, true, CompileMode::Full)
}

/// Checks a package for an explicit P08 target profile ID/triple and root features
/// without building package interfaces (`CompiledPackage::interfaces` is empty).
pub fn check_package_with_target_and_features(
    pkg_dir: &Path,
    options: &CompilePkgOptions,
    target_id: Option<&str>,
    features: &[String],
    sources: &mut SourceMap,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    let (graph, linked) = resolve_with_options(
        pkg_dir,
        options.target,
        None,
        sources,
        features,
        &BTreeMap::new(),
        None,
    )?;
    compile_graph_inner(graph, linked, options, target_id, sources, None, true, CompileMode::Check)
}

/// Compile a resident diagnostic snapshot with resolved direct-call bindings.
pub fn compile_package_tracking_calls(
    pkg_dir: &Path,
    options: &CompilePkgOptions,
    sources: &mut SourceMap,
    calls: &mut slime_check::DirectCalls,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    let (graph, linked) = resolve_with_options(
        pkg_dir,
        options.target,
        None,
        sources,
        &[],
        &BTreeMap::new(),
        None,
    )?;
    let pkg = compile_graph_inner(graph, linked, options, None, sources, Some(calls), true, CompileMode::Full)?;
    pkg.validate_entry(EntryContract::CheckOrTest)?;
    Ok(pkg)
}

impl PackageGraph {
    /// Check a generated test against an in-memory snapshot without writing a
    /// package, publishing an interface or issuing a lockfile for the overlay.
    pub fn compile_test_overlay(mut self, test: &str) -> Result<MirModule, Vec<Diagnostic>> {
        let entry = self.packages.get_mut(&self.root_name).expect("resolved root");
        entry.entry_source.push('\n');
        entry.entry_source.push_str(test);
        self.recheck_overlay(AbiExports::ExplicitOnly).map(|pkg| pkg.mir)
    }

    pub(crate) fn recheck_overlay(mut self, abi_exports: AbiExports) -> Result<CompiledPackage, Vec<Diagnostic>> {
        for pkg in self.packages.values_mut() {
            pkg.public_items.clear();
            pkg.private_items.clear();
            pkg.direct_capabilities.clear();
            pkg.extern_c_symbols = 0;
            pkg.raw_ptr_uses = 0;
            pkg.forall_test_count = 0;
            pkg.imports.clear();
        }
        let mut sources = SourceMap::new();
        let linked = LinkedSource::resolve(&mut self, &mut sources)?;
        let options = CompilePkgOptions {
            target: self.target,
            profile: BuildProfile::Dev,
            locked: false,
            offline: true,
            abi_exports,
        };
        compile_graph(self, linked, &options, &sources)
    }
}

pub(crate) fn compile_graph(
    graph: PackageGraph,
    linked: LinkedSource,
    options: &CompilePkgOptions,
    sources: &SourceMap,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    let mut owned = sources.clone();
    compile_graph_inner(graph, linked, options, None, &mut owned, None, false, CompileMode::Full)
}

struct ExpandedPkg {
    expanded: slime_lower::expand::ExpandedSource,
    orig_file: Option<FileId>,
    expanded_file: Option<FileId>,
}

fn pkg_entry_label(pkg_name: &str, pkg: &crate::graph::ResolvedPackage) -> String {
    let rel = pkg.entry_file.strip_prefix(&pkg.root).unwrap_or(&pkg.entry_file);
    format!("{pkg_name}/{}", rel.display())
}

fn file_id_by_name(sources: &SourceMap, label: &str) -> Option<FileId> {
    sources.files().find(|f| f.name() == label).map(|f| f.id())
}

type ExpandedPackages = (BTreeMap<String, ExpandedPkg>, Option<SourceMap>);

#[inline(never)]
fn expand_packages_if_needed(
    graph: &mut PackageGraph,
    linked: &mut LinkedSource,
    orig_sources: &SourceMap,
) -> Result<ExpandedPackages, Vec<Diagnostic>> {
    if !graph
        .packages
        .values()
        .any(|p| slime_lower::expand::source_may_use_custom_derives(&p.entry_source))
    {
        return Ok((BTreeMap::new(), None));
    }
    let width = graph.target.pointer_width();
    let mut expanded_map = BTreeMap::new();
    for name in &graph.topo_order {
        let pkg = graph.packages.get_mut(name).expect("resolved package");
        if !slime_lower::expand::source_may_use_custom_derives(&pkg.entry_source) {
            continue;
        }
        let label = pkg_entry_label(name, pkg);
        let orig_file = file_id_by_name(orig_sources, &label);
        let declared_resources: std::collections::BTreeSet<String> = pkg
            .manifest
            .resources
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        let expanded = slime_lower::expand::expand_source(
            &pkg.entry_source,
            width,
            pkg.edition(),
            Some(&pkg.root),
            Some(&declared_resources),
            slime_lower::comptime_eval::ComptimeLimits::default(),
        )
        .map_err(|mut diags| {
            if let Some(fid) = orig_file {
                for d in &mut diags {
                    for l in &mut d.labels {
                        if l.span.file == FileId(0) {
                            l.span.file = fid;
                        }
                    }
                }
            }
            diags
        })?;
        if expanded.expanded {
            pkg.entry_source = expanded.source.clone();
            expanded_map.insert(
                name.clone(),
                ExpandedPkg { expanded, orig_file, expanded_file: None },
            );
        }
    }
    if expanded_map.is_empty() {
        return Ok((BTreeMap::new(), None));
    }
    for pkg in graph.packages.values_mut() {
        pkg.public_items.clear();
        pkg.private_items.clear();
        pkg.direct_capabilities.clear();
        pkg.extern_c_symbols = 0;
        pkg.raw_ptr_uses = 0;
        pkg.forall_test_count = 0;
        pkg.imports.clear();
    }
    let mut local_sources = SourceMap::new();
    *linked = LinkedSource::resolve(graph, &mut local_sources)?;
    for (name, ep) in &mut expanded_map {
        let pkg = &graph.packages[name];
        let label = pkg_entry_label(name, pkg);
        ep.expanded_file = file_id_by_name(&local_sources, &label);
    }
    Ok((expanded_map, Some(local_sources)))
}

#[inline(never)]
fn remap_pkg_diagnostics(
    expanded_map: &BTreeMap<String, ExpandedPkg>,
    diags: Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    if expanded_map.is_empty() {
        return diags;
    }
    diags
        .into_iter()
        .flat_map(|d| {
            let matched = expanded_map.values().find(|ep| {
                let Some(ef) = ep.expanded_file else {
                    return false;
                };
                d.labels.iter().any(|l| {
                    l.span.file == ef
                        && ep
                            .expanded
                            .origins
                            .iter()
                            .any(|o| l.span.start >= o.expanded_start && l.span.start < o.expanded_end)
                })
            });
            let Some(ep) = matched else {
                return vec![d];
            };
            let mut remapped = slime_lower::expand::remap_expanded_diagnostics(&ep.expanded, vec![d]);
            if let Some(orig_file) = ep.orig_file {
                for rd in &mut remapped {
                    for l in &mut rd.labels {
                        l.span.file = orig_file;
                    }
                }
            }
            remapped
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn compile_graph_inner(
    mut graph: PackageGraph,
    mut linked: LinkedSource,
    options: &CompilePkgOptions,
    target_id: Option<&str>,
    sources: &mut SourceMap,
    calls: Option<&mut slime_check::DirectCalls>,
    sync_caller_sources: bool,
    mode: CompileMode,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    let mut lockfile = graph.to_lockfile();
    let mut registry = std::collections::BTreeSet::new();
    for package in graph.packages.values() {
        let manifest = &package.manifest;
        for (alias, name) in &package.deps {
            let spec = manifest.target_dependencies.get(&graph.target)
                .and_then(|deps| deps.get(alias))
                .or_else(|| manifest.dependencies.get(alias));
            if spec.is_some_and(|dep| {
                matches!(
                    dep.source,
                    crate::DepSource::Registry { .. } | crate::DepSource::RegistryRange { .. }
                )
            }) {
                registry.insert(name.as_str());
            }
        }
    }

    if options.locked || !registry.is_empty() {
        let lock_path = graph.packages[&graph.root_name].root.join("slime.lock");
        if !lock_path.is_file() {
            return Err(vec![Diagnostic::error(format!(
                "{} requires `{}` but it does not exist",
                if options.locked { "`--locked`" } else { "signed registry dependency" },
                lock_path.display()
            ))
            .with_code("E0220")]);
        }
        let expected = Lockfile::load(&lock_path)
            .map_err(|e| vec![Diagnostic::error(e).with_code("E0220")])?;
        if options.locked {
            if let Err(errs) = verify_lockfile_for_target(&lockfile, &expected, options.target) {
                return Err(errs.into_iter().map(|m| Diagnostic::error(m).with_code("E0221")).collect());
            }
        }
        // An unlocked rebuild may update the client, but cannot turn a
        // cache copy into a new registry resolution or discard the signature.
        for package in &mut lockfile.packages {
            if !registry.contains(package.name.as_str()) {
                continue;
            }
            let pin = expected.packages.iter().find(|p| p.name == package.name);
            let legacy_source = pin.is_some_and(|p| {
                (p.source.starts_with("path:") || p.source.starts_with("git:"))
                    && p.sha256 == package.sha256
                    && package.source == format!("sha256:{}", package.sha256)
            });
            let Some((key, sig)) = pin.filter(|p| p.version == package.version
                && p.sha256 == package.sha256
                && p.native_inputs_sha256 == package.native_inputs_sha256
                && (p.source == package.source || legacy_source))
                .and_then(|p| p.ed25519_pubkey.as_ref().zip(p.ed25519_sig.as_ref()))
            else {
                return Err(vec![Diagnostic::error(format!(
                    "missing matching signed lock entry or changed native input for registry dependency `{}`; use `slime add`",
                    package.name
                )).with_code("E0221")]);
            };
            if !options.locked {
                crate::registry::verify_package_release_signature(
                    key,
                    &package.name,
                    &package.version,
                    &package.sha256,
                    package.native_inputs_sha256.as_deref(),
                    sig,
                )
                .map_err(|error| vec![Diagnostic::error(error).with_code("E0221")])?;
            }
            package.ed25519_pubkey = Some(key.clone());
            package.ed25519_sig = Some(sig.clone());
            if let Some(pin) = pin {
                package.registry_log_seq = pin.registry_log_seq;
                package.registry_log_hash = pin.registry_log_hash.clone();
                package.registry_log_pubkey = pin.registry_log_pubkey.clone();
                package.owner_pubkey = pin.owner_pubkey.clone();
            }
        }
    }

    let (expanded_map, expanded_sources) =
        expand_packages_if_needed(&mut graph, &mut linked, sources)?;
    let CheckedGraph { mut hir, check, dependency_files, package_files, text } =
        check_graph(&graph, linked, target_id, calls)
            .map_err(|diags| remap_pkg_diagnostics(&expanded_map, diags))?;
    let interfaces = match mode {
        CompileMode::Full => PackageInterface::from_graph(&graph, &hir, &check, &package_files),
        CompileMode::Check => BTreeMap::new(),
    };

    // Public names in dependencies participate in source imports and their
    // package interfaces. Only the root defines this artifact's ABI.
    for f in hir.fns.values_mut() {
        if dependency_files.contains(&f.span.file) {
            f.vis = slime_syntax::ast::Visibility::Private;
            f.attrs.export = None;
        }
    }
    let present = |mut diagnostics: Vec<Diagnostic>| {
        names::present(&graph, &mut diagnostics);
        remap_pkg_diagnostics(&expanded_map, diagnostics)
    };
    let normalize_resources = |pkg: &crate::ResolvedPackage| -> std::collections::BTreeSet<String> {
        pkg.manifest
            .resources
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect()
    };
    let root_resources = normalize_resources(&graph.packages[&graph.root_name]);
    let mut resources_by_file = Vec::new();
    for (pkg_name, files) in &package_files {
        if let Some(pkg) = graph.packages.get(pkg_name) {
            let set = normalize_resources(pkg);
            for &fid in files {
                resources_by_file.push((fid, set.clone()));
            }
        }
    }
    let mut mir = slime_lower::with_declared_resources_by_file(
        resources_by_file,
        Some(root_resources),
        || lower_to_mir_with_profile(&graph.root_name, &hir, &check, options.profile),
    )
    .map_err(present)?;
    mir.target = Some(graph.target.as_str().to_owned());
    let root_targets = graph.packages[&graph.root_name]
        .manifest
        .package
        .as_ref()
        .map(|meta| meta.targets.iter().map(|t| t.as_str().to_owned()).collect::<Vec<_>>())
        .filter(|targets| !targets.is_empty())
        .unwrap_or_else(|| vec!["native".to_owned(), "web".to_owned()]);
    mir.declared_targets = Some(root_targets);
    slime_lower::verify_mir(&mut mir).map_err(present)?;
    let has_gpu = hir.fns.values().any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu);
    let gpu = if has_gpu {
        Some(lower_to_gpu(&graph.root_name, &hir, &check).map_err(present)?)
    } else {
        None
    };
    let interop = match options.abi_exports {
        AbiExports::ExplicitOnly => lower_exports_to_interop(&graph.root_name, &hir, &check),
        AbiExports::PublicFallback => lower_to_interop(&graph.root_name, &hir, &check),
    }
    .map_err(present)?;

    let final_sources = match expanded_sources {
        Some(local_sources) => {
            if sync_caller_sources {
                *sources = local_sources.clone();
            }
            local_sources
        }
        None => sources.clone(),
    };
    let pkg = CompiledPackage {
        graph,
        linked_source: text,
        sources: final_sources,
        lockfile,
        hir,
        check,
        mir,
        gpu,
        interop,
        interfaces,
    };
    // Shared dev/check/test compile path: unless the caller is building a
    // library/web artifact (PublicFallback ABI), enforce the entry contract
    // from the lowered graph. Release builds also run this through their CLI
    // entry checks; library and web builds stay unchecked here.
    if matches!(options.profile, BuildProfile::Dev)
        && options.abi_exports == AbiExports::ExplicitOnly
    {
        pkg.validate_entry(EntryContract::CheckOrTest)?;
    }
    Ok(pkg)
}

/// Compiles every member declared in a `[workspace]` `slime.toml` at `workspace_dir`.
pub fn compile_workspace(
    workspace_dir: &Path,
    options: &CompilePkgOptions,
) -> Result<Vec<CompiledPackage>, Vec<Diagnostic>> {
    let manifest_path = workspace_dir.join("slime.toml");
    let manifest = Manifest::load(&manifest_path)
        .map_err(|e| vec![Diagnostic::error(e).with_code("E0201")])?;
    if manifest.workspace_members.is_empty() {
        return Ok(vec![compile_package(workspace_dir, options)?]);
    }
    let mut out = Vec::new();
    for member in &manifest.workspace_members {
        let member_dir = workspace_dir.join(member);
        let sources = &mut SourceMap::new();
        let (graph, linked) = resolve_with_options(
            &member_dir,
            options.target,
            None,
            sources,
            &[],
            &manifest.overrides,
            Some(workspace_dir),
        )?;
        out.push(compile_graph(graph, linked, options, sources)?);
    }
    Ok(out)
}

/// Canonical collision-free identifier for a package item.
pub fn mangle_sym(pkg_name: &str, item_name: &str) -> String {
    if !item_name.contains('.') {
        return format!("__pkg_{pkg_name}__{item_name}");
    }
    // Length prefixes distinguish "a.b" from identifiers containing delimiters.
    let mut name = format!("__module_{}_{pkg_name}", pkg_name.len());
    for part in item_name.split('.') {
        name.push_str(&format!("_{}_{part}", part.len()));
    }
    name
}

struct CheckedGraph {
    hir: HirModule,
    check: CheckResult,
    dependency_files: std::collections::BTreeSet<slime_diagnostics::FileId>,
    package_files: std::collections::BTreeMap<String, std::collections::BTreeSet<slime_diagnostics::FileId>>,
    text: String,
}

fn check_graph(
    graph: &PackageGraph,
    linked: LinkedSource,
    target_id: Option<&str>,
    calls: Option<&mut slime_check::DirectCalls>,
) -> Result<CheckedGraph, Vec<Diagnostic>> {
    let root_pkg = &graph.packages[&graph.root_name];
    let target_ctx = crate::features::build_target_context(
        graph.target,
        target_id,
        &root_pkg.enabled_features,
        &root_pkg.manifest,
    )
    .map_err(|d| vec![*d])?;
    let width = if target_ctx.profile.pointer_width == 32 {
        slime_hir::PointerWidth::W32
    } else {
        slime_hir::PointerWidth::W64
    };
    let mut hir = slime_hir::lower_scoped_module(slime_hir::ModuleId(0), &linked.module, width, &linked.scopes);
    let mut file_target_contexts = std::collections::HashMap::new();
    for (pkg_name, files) in &linked.package_files {
        if let Some(pkg) = graph.packages.get(pkg_name) {
            let pkg_ctx = crate::features::build_target_context(
                graph.target,
                Some(target_ctx.profile.id),
                &pkg.enabled_features,
                &pkg.manifest,
            )
            .map_err(|d| vec![*d])?;
            for &fid in files {
                file_target_contexts.insert(fid, pkg_ctx.clone());
            }
        }
    }
    hir.target_context = Some(target_ctx);
    hir.file_target_contexts = file_target_contexts;
    // HIR owns the resolved names and original spans. Release syntax before
    // allocating inference tables and MIR for the same package graph.
    drop(linked.module);
    drop(linked.scopes);
    // Implicit standard methods can come from files outside the package graph.
    hir.source_editions.extend(linked.source_editions);
    hir.source_roots = linked.source_roots;
    names::present(graph, hir.diagnostics.as_mut_slice());
    if hir.diagnostics.has_errors() {
        return Err(hir.diagnostics.into_vec());
    }
    // Enforce capability/`trusted`/passive-install sandboxing before target-provider or body checks.
    let perm_diags = verify_package_permissions_with_files(
        graph,
        Some(&hir),
        Some(&linked.package_files),
    );
    if !perm_diags.is_empty() {
        return Err(perm_diags);
    }
    // Per-package `trusted` and `allow_trusted` edges are already enforced by
    // `verify_package_permissions` above (including root `extern "c"` and `links`).
    let any_trusted = graph
        .packages
        .values()
        .any(|p| p.manifest.package.as_ref().is_some_and(|m| m.trusted));
    let embed_root = graph.packages[&graph.root_name].root.clone();
    let mut check = slime_check::check_module_tracking_calls(
        &hir,
        width,
        hir.edition,
        Some(embed_root),
        any_trusted,
        calls,
    );
    names::present(graph, check.diagnostics.as_mut_slice());
    if check.diagnostics.has_errors() {
        let mut diagnostics = hir.diagnostics.into_vec();
        diagnostics.extend(check.diagnostics.into_vec());
        return Err(diagnostics);
    }
    Ok(CheckedGraph {
        hir,
        check,
        dependency_files: linked.dependency_files,
        package_files: linked.package_files,
        text: linked.text,
    })
}
