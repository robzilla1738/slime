//! Multi-package compilation pipeline: resolves local workspace/package graphs, enforces
//! optional `--locked --offline` `slime.lock` verification, mangles non-root package symbols
//! canonically so duplicate public names (`dep_a.parse` vs `dep_b.parse`) coexist cleanly,
//! and lowers the linked graph into verified MIR, GPU IR, Interop ABI, and Package Interfaces.

use std::collections::BTreeMap;
use std::path::Path;

use slime_check::CheckResult;
use slime_diagnostics::{Diagnostic, FileId, SourceMap};
use slime_syntax::{ast::ItemKind, parse};
use crate::linked_source::LinkedSource;
use slime_gpu::GpuModule;
use slime_hir::HirModule;
use slime_interop::ExportModule;
use slime_lower::{
    compile_source_for_target, lower_to_gpu, lower_to_interop, lower_to_mir_with_profile, BuildProfile,
};
use slime_mir::Module as MirModule;

use crate::graph::{resolve_package_graph, PackageGraph, ResolvedPackage};
use crate::iface::PackageInterface;
use crate::lockfile::{verify_lockfile, Lockfile};
use crate::manifest::{Manifest, TargetKind};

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
}

/// Complete output of compiling a local multi-package Slime graph.
#[derive(Clone, Debug)]
pub struct CompiledPackage {
    /// Validated topological package graph.
    pub graph: PackageGraph,
    /// Linked source text passed to the frontend.
    pub linked_source: String,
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
    let graph = resolve_package_graph(pkg_dir, options.target)?;
    compile_graph(graph, options, None)
}

/// Compile with diagnostics mapped back to the original source files.
pub fn compile_package_with_sources(
    pkg_dir: &Path,
    options: &CompilePkgOptions,
    sources: &mut SourceMap,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    let graph = resolve_package_graph(pkg_dir, options.target)?;
    compile_graph(graph, options, Some(sources))
}

pub(crate) fn compile_graph(
    graph: PackageGraph,
    options: &CompilePkgOptions,
    mut sources: Option<&mut SourceMap>,
) -> Result<CompiledPackage, Vec<Diagnostic>> {
    let lockfile = graph.to_lockfile();

    if options.locked {
        let lock_path = graph.packages[&graph.root_name].root.join("slime.lock");
        if !lock_path.is_file() {
            return Err(vec![Diagnostic::error(format!(
                "`--locked` requested but `{}` does not exist",
                lock_path.display()
            ))
            .with_code("E0220")]);
        }
        let expected = Lockfile::load(&lock_path)
            .map_err(|e| vec![Diagnostic::error(e).with_code("E0220")])?;
        if let Err(errs) = verify_lockfile(&lockfile, &expected) {
            return Err(errs
                .into_iter()
                .map(|m| Diagnostic::error(m).with_code("E0221"))
                .collect());
        }
    }

    let mut linked = LinkedSource::default();
    for pkg_name in &graph.topo_order {
        let pkg = &graph.packages[pkg_name];
        let is_root = pkg_name == &graph.root_name;

        let mut stripped = pkg.entry_source.clone();
        for item in parse(FileId(0), &pkg.entry_source).module.items {
            if matches!(item.kind, ItemKind::Use(_)) || (!is_root && matches!(item.kind, ItemKind::Test(_))) {
                let range = item.span.start as usize..item.span.end as usize;
                stripped.replace_range(range.clone(), &" ".repeat(range.len()));
            }
        }
        let mut names = import_names(pkg, &graph);
        if !is_root {
            for name in pkg.public_items.iter().chain(&pkg.private_items) {
                names.entry(name.clone()).or_insert_with(|| mangle_sym(pkg_name, name));
            }
        }
        linked.append(pkg, &stripped, &names, sources.as_deref_mut());
    }

    let remap = |errors| linked.remap(errors);
    let (hir, check) = compile_source_for_target(&linked.text, options.target.pointer_width()).map_err(remap)?;
    let interfaces = PackageInterface::from_graph(&graph, &hir);

    let mir = lower_to_mir_with_profile(&graph.root_name, &hir, &check, options.profile).map_err(remap)?;
    let has_gpu = hir.fns.values().any(|f| f.attrs.gpu_stage.is_some());
    let gpu = if has_gpu {
        Some(lower_to_gpu(&graph.root_name, &hir, &check).map_err(remap)?)
    } else {
        None
    };
    let interop = lower_to_interop(&graph.root_name, &hir, &check).map_err(remap)?;

    Ok(CompiledPackage {
        graph,
        linked_source: linked.text,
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

fn import_names(pkg: &ResolvedPackage, graph: &PackageGraph) -> BTreeMap<String, String> {
    let mut rewrites: BTreeMap<String, String> = BTreeMap::new();
    for imp in &pkg.imports {
        let Some(dep_alias) = imp.path.first() else {
            continue;
        };
        let Some(target_name) = pkg.deps.get(dep_alias) else {
            continue;
        };
        let Some(target_pkg) = graph.packages.get(target_name) else {
            continue;
        };
        if imp.item == "*" {
            for pub_sym in &target_pkg.public_items {
                rewrites.insert(pub_sym.clone(), mangle_sym(target_name, pub_sym));
            }
        } else {
            rewrites.insert(imp.alias.clone(), mangle_sym(target_name, &imp.item));
        }
    }
    rewrites
}

/// Canonical collision-free identifier for a package item.
pub fn mangle_sym(pkg_name: &str, item_name: &str) -> String {
    format!("__pkg_{pkg_name}__{item_name}")
}
