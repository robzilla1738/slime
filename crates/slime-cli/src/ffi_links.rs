//! Native `links = [...]` library resolution for `trusted = true` Slime packages (`T13b`).

use std::collections::BTreeSet;
use std::path::Path;

#[cfg(unix)]
use slime_cranelift::trampoline::DynamicLib;
use slime_llvm::CodegenOptions;
use slime_pkg::{verify_package_permissions, PackageGraph};

/// Collects deduplicated sorted native link libraries declared across `graph`
/// (including untrusted packages, for `slime audit` inspection).
pub(crate) fn collect_declared_links(graph: &PackageGraph) -> Vec<String> {
    let mut libs = BTreeSet::new();
    for name in &graph.topo_order {
        if let Some(pkg) = graph.packages.get(name) {
            if let Some(meta) = &pkg.manifest.package {
                for lib in &meta.links {
                    libs.insert(lib.clone());
                }
            }
        }
    }
    libs.into_iter().collect()
}

/// Collects deduplicated sorted native link libraries from trusted packages in `graph`.
/// Rejects untrusted packages declaring `links` with `E0221`.
pub(crate) fn collect_trusted_links(graph: &PackageGraph) -> Result<Vec<String>, String> {
    let diags = verify_package_permissions(graph, None);
    let link_errs: Vec<String> = diags
        .into_iter()
        .filter(|d| {
            d.code.as_ref().is_some_and(|c| c.0 == "E0221")
                && d.message.contains("native library linking")
        })
        .map(|d| format!("error[E0221]: {}", d.message))
        .collect();
    if !link_errs.is_empty() {
        return Err(link_errs.join("\n"));
    }
    Ok(collect_declared_links(graph))
}

/// Preloads declared dynamic libraries for `slime run` and `slime test`.
/// Returns owned handles that must stay alive for the duration of execution.
#[cfg(unix)]
pub(crate) fn preload_trusted_links(graph: &PackageGraph) -> Result<Vec<DynamicLib>, String> {
    let libs = collect_trusted_links(graph)?;
    let mut loaded = Vec::with_capacity(libs.len());
    for lib in &libs {
        loaded.push(open_dynamic_lib(lib)?);
    }
    Ok(loaded)
}

#[cfg(not(unix))]
pub(crate) fn preload_trusted_links(graph: &PackageGraph) -> Result<Vec<()>, String> {
    let libs = collect_trusted_links(graph)?;
    if !libs.is_empty() {
        return Err("dynamic library preloading is currently supported only on Unix targets".to_owned());
    }
    Ok(Vec::new())
}

#[cfg(unix)]
fn open_dynamic_lib(name: &str) -> Result<DynamicLib, String> {
    let candidates = platform_lib_candidates(name);
    let mut last_err = String::new();
    for cand in &candidates {
        match DynamicLib::open(cand) {
            Ok(lib) => return Ok(lib),
            Err(e) => last_err = e,
        }
    }
    Err(format!(
        "failed to preload linked library `{name}` (tried {}): {last_err}",
        candidates.join(", ")
    ))
}

#[cfg(unix)]
fn platform_lib_candidates(name: &str) -> Vec<String> {
    if cfg!(target_os = "macos") {
        vec![
            format!("lib{name}.dylib"),
            format!("/usr/lib/lib{name}.dylib"),
            format!("/opt/homebrew/lib/lib{name}.dylib"),
            name.to_owned(),
        ]
    } else {
        vec![format!("lib{name}.so"), name.to_owned()]
    }
}

/// Delegates to `slime_llvm::driver::compile_native_with_links` so standalone packaged
/// `slime` binaries reuse the embedded `include_str!`-staged C runtime shims.
pub(crate) fn compile_native_with_links(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
    record_enabled: bool,
    link_libs: &[String],
) -> Result<(), String> {
    slime_llvm::driver::compile_native_with_links(
        llvm_ir,
        out_path,
        options,
        harness_c,
        record_enabled,
        link_libs,
    )
    .map(|_| ())
    .map_err(|e| format!("native link failed:\n{e}"))
}
