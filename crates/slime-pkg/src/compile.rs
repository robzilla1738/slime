//! Multi-package compilation pipeline: resolves local workspace/package graphs, enforces
//! optional `--locked --offline` `slime.lock` verification, mangles non-root package symbols
//! canonically so duplicate public names (`dep_a.parse` vs `dep_b.parse`) coexist cleanly,
//! and lowers the linked graph into verified MIR, GPU IR, Interop ABI, and Package Interfaces.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use slime_check::CheckResult;
use slime_diagnostics::Diagnostic;
use slime_gpu::GpuModule;
use slime_hir::HirModule;
use slime_interop::ExportModule;
use slime_lower::{
    compile_source, lower_to_gpu, lower_to_interop, lower_to_mir_with_profile, BuildProfile,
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

    // Build per-package interfaces directly from each package's own checked source.
    let mut interfaces = BTreeMap::new();
    let mut linked_sections = Vec::new();
    for pkg_name in &graph.topo_order {
        let pkg = &graph.packages[pkg_name];
        let raw_src = fs::read_to_string(&pkg.entry_file).map_err(|e| {
            vec![Diagnostic::error(format!(
                "failed to read {}: {e}",
                pkg.entry_file.display()
            ))
            .with_code("E0201")]
        })?;
        let is_root = pkg_name == &graph.root_name;

        // Strip `use ...` lines (validated by graph resolver) and mangle non-root definitions
        // so multiple dependencies exporting the same symbol (`parse`) link with zero collision.
        let stripped = strip_use_lines(&raw_src);
        let section = if is_root {
            rewrite_imports_in_body(&stripped, pkg, &graph)
        } else {
            // Validate interface extraction on the standalone dependency source when it has no deps.
            if pkg.deps.is_empty() {
                if let Ok((phir, _)) = compile_source(&stripped) {
                    let targets = [options.target];
                    interfaces.insert(
                        pkg.name.clone(),
                        PackageInterface::from_hir(
                            &pkg.name,
                            &pkg.version,
                            &targets,
                            &phir,
                            &pkg.public_items,
                        ),
                    );
                }
            }
            let with_deps = rewrite_imports_in_body(&stripped, pkg, &graph);
            mangle_package_section(&pkg.name, &with_deps, pkg)
        };
        linked_sections.push(format!("// === package `{pkg_name}` ===\n{section}"));
    }

    let linked_source = linked_sections.join("\n\n");
    let located = |diags: Vec<Diagnostic>| locate_diagnostics(&linked_source, diags);
    let (hir, check) = compile_source(&linked_source).map_err(located)?;
    let root_pkg = &graph.packages[&graph.root_name];
    let targets = [options.target];
    interfaces
        .entry(root_pkg.name.clone())
        .or_insert_with(|| {
            PackageInterface::from_hir(
                &root_pkg.name,
                &root_pkg.version,
                &targets,
                &hir,
                &root_pkg.public_items,
            )
        });

    let mir = lower_to_mir_with_profile(&graph.root_name, &hir, &check, options.profile)
        .map_err(located)?;
    let has_gpu = hir.fns.values().any(|f| f.attrs.gpu_stage.is_some());
    let gpu = if has_gpu {
        Some(lower_to_gpu(&graph.root_name, &hir, &check).map_err(located)?)
    } else {
        None
    };
    let interop = lower_to_interop(&graph.root_name, &hir, &check).map_err(located)?;

    Ok(CompiledPackage {
        graph,
        linked_source,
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

/// Removes `use ...` declaration lines (already parsed & verified by [`resolve_package_graph`]).
/// Where byte `offset` of a linked package source came from: `package:line` and the line's text.
///
/// Sections keep their package's line numbering, because linking rewrites names but never lines.
pub fn locate_in_linked(linked: &str, offset: usize) -> Option<(String, String)> {
    let before = linked.get(..offset)?;
    let head = before.rfind("// === package `")?;
    let name = before[head..].split('`').nth(1)?;
    let line = before[head..].matches('\n').count();
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    let text = linked[start..].lines().next().unwrap_or("").trim();
    Some((format!("{name}:{line}"), text.to_owned()))
}

/// Puts each diagnostic's package, line and source text into its message: spans point into the
/// linked source, which the caller never sees when compilation fails.
fn locate_diagnostics(linked: &str, diags: Vec<Diagnostic>) -> Vec<Diagnostic> {
    diags
        .into_iter()
        .map(|mut d| {
            let at = d.labels.first().and_then(|l| locate_in_linked(linked, l.span.start as usize));
            if let Some((place, text)) = at {
                d.message = format!("{place}: {}\n    | {text}", d.message);
            }
            d
        })
        .collect()
}

fn strip_use_lines(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for raw in source.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("use ") {
            out.push_str("// ");
            out.push_str(raw);
            out.push('\n');
        } else {
            out.push_str(raw);
            out.push('\n');
        }
    }
    out
}

/// Rewrites imported local aliases in `source` to canonical `dep__item` mangled symbols.
fn rewrite_imports_in_body(source: &str, pkg: &ResolvedPackage, graph: &PackageGraph) -> String {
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
    if rewrites.is_empty() {
        return source.to_owned();
    }
    replace_identifiers(source, &rewrites, &BTreeSet::new())
}

/// Mangles every top-level public and private definition in a dependency package to `pkg__item`
/// and strips `test` blocks from dependencies (keeping dependencies lean and collision-free).
fn mangle_package_section(pkg_name: &str, source: &str, pkg: &ResolvedPackage) -> String {
    let mut rewrites: BTreeMap<String, String> = BTreeMap::new();
    for name in pkg.public_items.iter().chain(pkg.private_items.iter()) {
        rewrites.insert(name.clone(), mangle_sym(pkg_name, name));
    }
    let no_tests = strip_dep_test_blocks(source);
    // Do not rewrite field access `.name` (leading dot!) or string literals.
    replace_identifiers(&no_tests, &rewrites, &pkg.public_items)
}

fn strip_dep_test_blocks(source: &str) -> String {
    let mut out = String::new();
    let mut skip_depth = 0i32;
    let mut in_test = false;
    for raw in source.lines() {
        let trimmed = raw.trim_start();
        if !in_test && trimmed.starts_with("test \"") {
            in_test = true;
            skip_depth = count_braces(raw);
            if skip_depth <= 0 && raw.contains('}') {
                in_test = false;
            }
            continue;
        }
        if in_test {
            skip_depth += count_braces(raw);
            if skip_depth <= 0 {
                in_test = false;
            }
            continue;
        }
        out.push_str(raw);
        out.push('\n');
    }
    out
}

fn count_braces(line: &str) -> i32 {
    let mut delta = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for ch in line.chars() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == '{' {
            delta += 1;
        } else if ch == '}' {
            delta -= 1;
        }
    }
    delta
}

/// Canonical collision-free identifier for a package item.
pub fn mangle_sym(pkg_name: &str, item_name: &str) -> String {
    format!("__pkg_{pkg_name}__{item_name}")
}

/// Token-aware identifier replacer that skips string literals, line comments, attributes,
/// `.field` / `.Variant` member accesses, and the `field:` of a struct, its literals and
/// its patterns. The name after a range's `..` is a name like any other.
fn replace_identifiers(
    source: &str,
    rewrites: &BTreeMap<String, String>,
    _unused: &BTreeSet<String>,
) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + 64);
    let mut i = 0usize;
    let mut prev_non_ws: u8 = 0;
    // Whether `prev_non_ws` ends a range's `..`, the brackets open here, and the word before.
    let mut after_range = false;
    let mut open: Vec<u8> = Vec::new();
    let mut prev_word = "";

    while i < bytes.len() {
        let b = bytes[i];
        // Line comment (`// ... \n`) — slice as UTF-8 to preserve multi-byte chars.
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        // Nested block comment (`/* ... */`) — slice as UTF-8.
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            out.push_str(&source[start..i]);
            continue;
        }
        // Raw string literal (`r"..."` or `r#"..."#`).
        if b == b'r'
            && prev_non_ws != b'.'
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] == b'#' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let hashes = j - (i + 1);
                let start = i;
                i = j + 1;
                while i < bytes.len() {
                    if bytes[i] == b'"' {
                        let mut k = 0usize;
                        while k < hashes && i + 1 + k < bytes.len() && bytes[i + 1 + k] == b'#' {
                            k += 1;
                        }
                        if k == hashes {
                            i += 1 + hashes;
                            break;
                        }
                    }
                    i += 1;
                }
                out.push_str(&source[start..i]);
                prev_non_ws = b'"';
                continue;
            }
        }
        // Normal string literal (`"..."`) — slice as UTF-8 to preserve multi-byte chars.
        if b == b'"' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                let c = bytes[i];
                i += 1;
                if esc {
                    esc = false;
                } else if c == b'\\' {
                    esc = true;
                } else if c == b'"' {
                    break;
                }
            }
            out.push_str(&source[start..i]);
            prev_non_ws = b'"';
            continue;
        }
        // Identifier
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &source[start..i];
            let rest = source[i..].trim_start();
            let field = open.last() == Some(&b'{')
                && rest.starts_with(':')
                && !rest.starts_with("::")
                && !matches!(prev_word, "let" | "mut" | "const" | "static");
            let member = prev_non_ws == b'.' && !after_range;
            if !member && !field && prev_non_ws != b'@' {
                if let Some(repl) = rewrites.get(ident) {
                    out.push_str(repl);
                } else {
                    out.push_str(ident);
                }
            } else {
                out.push_str(ident);
            }
            prev_non_ws = bytes[i - 1];
            prev_word = ident;
            continue;
        }
        match b {
            b'(' | b'[' | b'{' => open.push(b),
            b')' | b']' | b'}' => {
                open.pop();
            }
            _ => {}
        }
        let ch = source[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        if !ch.is_ascii_whitespace() {
            after_range = b == b'.' && i > 0 && bytes[i - 1] == b'.';
            prev_non_ws = b;
            prev_word = "";
        }
        i += ch.len_utf8();
    }
    out
}
