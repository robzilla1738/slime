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
use slime_diagnostics::{Diagnostic, SourceMap};
use crate::linked_source::LinkedSource;
use slime_gpu::GpuModule;
use slime_hir::HirModule;
use slime_interop::ExportModule;
use slime_lower::{
    lower_exports_to_interop, lower_to_gpu, lower_to_interop, lower_to_mir_with_profile,
    BuildProfile,
};
use slime_mir::Module as MirModule;

use crate::graph::{resolve_with_replacement, PackageGraph};
use crate::iface::PackageInterface;
use crate::lockfile::{verify_lockfile_for_target, Lockfile};
use crate::manifest::{Manifest, TargetKind};
use crate::trust::verify_package_permissions;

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
    let (graph,linked) = resolve_with_replacement(pkg_dir, options.target, None, sources)?;
    compile_graph(graph, linked, options, sources)
}

/// Compile a resident diagnostic snapshot with resolved direct-call bindings.
pub fn compile_package_tracking_calls(
    pkg_dir: &Path,
    options: &CompilePkgOptions,
    sources: &mut SourceMap,
    calls: &mut slime_check::DirectCalls,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    let (graph, linked) = resolve_with_replacement(pkg_dir, options.target, None, sources)?;
    compile_graph_inner(graph, linked, options, sources, Some(calls))
}

impl PackageGraph {
    /// Check a generated test against an in-memory snapshot without writing a
    /// package, publishing an interface or issuing a lockfile for the overlay.
    pub fn compile_test_overlay(mut self, test: &str) -> Result<MirModule, Vec<Diagnostic>> {
        let entry = self.packages.get_mut(&self.root_name).expect("resolved root");
        entry.entry_source.push('\n');
        entry.entry_source.push_str(test);
        for pkg in self.packages.values_mut() {
            pkg.public_items.clear();
            pkg.private_items.clear();
            pkg.direct_capabilities.clear();
            pkg.extern_c_symbols = 0;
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
            abi_exports: AbiExports::ExplicitOnly,
        };
        compile_graph(self, linked, &options, &sources).map(|pkg| pkg.mir)
    }
}

pub(crate) fn compile_graph(
    graph: PackageGraph,
    linked: LinkedSource,
    options: &CompilePkgOptions,
    sources: &SourceMap,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    compile_graph_inner(graph, linked, options, sources, None)
}

fn compile_graph_inner(
    graph: PackageGraph,
    linked: LinkedSource,
    options: &CompilePkgOptions,
    sources: &SourceMap,
    calls: Option<&mut slime_check::DirectCalls>,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    let mut lockfile = graph.to_lockfile();
    let mut registry = std::collections::BTreeSet::new();
    for package in graph.packages.values() {
        let manifest = &package.manifest;
        for (alias, name) in &package.deps {
            let spec = manifest.target_dependencies.get(&graph.target)
                .and_then(|deps| deps.get(alias))
                .or_else(|| manifest.dependencies.get(alias));
            if spec.is_some_and(|dep| matches!(dep.source, crate::DepSource::Registry { .. })) {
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
            let Some((key, sig)) = pin.filter(|p| p.version == package.version
                && p.sha256 == package.sha256 && p.source == package.source)
                .and_then(|p| p.ed25519_pubkey.as_ref().zip(p.ed25519_sig.as_ref()))
            else {
                return Err(vec![Diagnostic::error(format!(
                    "missing matching signed lock entry for registry dependency `{}`; use `slime add`",
                    package.name
                )).with_code("E0221")]);
            };
            if !options.locked {
                crate::verify_package_signature(key, &package.name, &package.version, &package.sha256, sig)
                    .map_err(|error| vec![Diagnostic::error(error).with_code("E0221")])?;
            }
            package.ed25519_pubkey = Some(key.clone());
            package.ed25519_sig = Some(sig.clone());
        }
    }

    let CheckedGraph { mut hir, check, dependency_files, text } = check_graph(&graph, linked, calls)?;
    let interfaces = PackageInterface::from_graph(&graph, &hir);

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
        diagnostics
    };
    let mut mir = lower_to_mir_with_profile(&graph.root_name, &hir, &check, options.profile)
        .map_err(present)?;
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

    Ok(CompiledPackage {
        graph,
        linked_source: text,
        sources: sources.clone(),
        lockfile,
        hir,
        check,
        mir,
        gpu,
        interop,
        interfaces,
    })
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
        out.push(compile_package(&member_dir, options)?);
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
    text: String,
}

fn check_graph(
    graph: &PackageGraph,
    linked: LinkedSource,
    calls: Option<&mut slime_check::DirectCalls>,
) -> Result<CheckedGraph, Vec<Diagnostic>> {
    let width = graph.target.pointer_width();
    let mut hir = slime_hir::lower_scoped_module(slime_hir::ModuleId(0), &linked.module, width, &linked.scopes);
    // HIR owns the resolved names and original spans. Release syntax before
    // allocating inference tables and MIR for the same package graph.
    drop(linked.module);
    drop(linked.scopes);
    hir.source_editions = linked.source_editions;
    hir.source_roots = linked.source_roots;
    names::present(graph, hir.diagnostics.as_mut_slice());
    if hir.diagnostics.has_errors() {
        return Err(hir.diagnostics.into_vec());
    }
    // Enforce capability/`trusted` sandboxing before target-provider or body checks.
    let perm_diags = verify_package_permissions(graph, Some(&hir));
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
    Ok(CheckedGraph { hir, check, dependency_files: linked.dependency_files, text: linked.text })
}
