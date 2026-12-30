//! Native `links = [...]` library resolution for `trusted = true` Slime packages (`T13b`).

use std::collections::BTreeSet;
#[cfg(any(unix, windows))]
use std::collections::HashSet;
#[cfg(unix)]
use std::process::Command as ProcessCommand;

#[cfg(any(unix, windows))]
use slime_cranelift::trampoline::DynamicLib;
#[cfg(any(unix, windows))]
use slime_mir::Module as MirModule;
use slime_pkg::{verify_package_permissions, PackageGraph};
#[cfg(any(unix, windows))]
use slime_vm::Vm;

/// LLVM-only native memory intrinsics (not resolved via `dlopen`/`dlsym`).
#[cfg(any(unix, windows))]
pub(crate) fn is_native_memory_intrinsic(sym: &str) -> bool {
    matches!(
        sym,
        "slime_slice_address"
            | "slime_mut_address"
            | "slime_load64"
            | "slime_eq_mask32"
            | "slime_lt_mask32"
            | "slime_peek8"
            | "slime_peek64"
    )
}

#[cfg(any(unix, windows))]
fn used_extern_ids(mir: &MirModule) -> HashSet<slime_mir::ExternFnId> {
    let mut used = HashSet::new();
    for f in &mir.functions {
        if let Some(eid) = f.extern_c {
            used.insert(eid);
        }
        if let Some(slime_mir::MirIntrinsic::ExternCall { extern_id, .. }) = &f.intrinsic {
            used.insert(*extern_id);
        }
    }
    used
}

/// Preloads declared dynamic libraries for `slime run` and `slime test`.
/// Returns owned `(path, handle)` pairs that must stay alive for the duration of execution.
#[cfg(any(unix, windows))]
pub(crate) fn preload_trusted_links_with_paths(
    graph: &PackageGraph,
) -> Result<Vec<(String, std::sync::Arc<DynamicLib>)>, String> {
    let libs = collect_trusted_links(graph)?;
    let mut loaded = Vec::with_capacity(libs.len());
    for lib in &libs {
        let (path, handle) = open_dynamic_lib_with_path(lib)?;
        loaded.push((path, std::sync::Arc::new(handle)));
    }
    Ok(loaded)
}

/// Assigns `ext.library` on every referenced `extern "c"` declaration in `mir` found in `libs`
/// so Cranelift JIT resolves it via `dlopen`/`dlsym`.
#[cfg(any(unix, windows))]
pub(crate) fn assign_mir_extern_libs(mir: &mut MirModule, libs: &[(String, std::sync::Arc<DynamicLib>)]) {
    let used = used_extern_ids(mir);
    for ext in &mut mir.extern_fns {
        if !used.contains(&ext.id) || ext.library.is_some() || is_native_memory_intrinsic(&ext.symbol) {
            continue;
        }
        if let Some((path, _)) = libs.iter().find(|(_, lib)| lib.symbol_addr(&ext.symbol).is_ok()) {
            ext.library = Some(path.clone());
        }
    }
}

/// Preloads declared dynamic libraries for `slime run` and `slime test`.
/// Returns owned handles that must stay alive for the duration of execution.
#[cfg(not(any(unix, windows)))]
pub(crate) fn preload_trusted_links(graph: &PackageGraph) -> Result<Vec<()>, String> {
    let libs = collect_trusted_links(graph)?;
    if !libs.is_empty() {
        return Err("dynamic library preloading is not supported on this target".to_owned());
    }
    Ok(Vec::new())
}

/// Registers real C-ABI Cranelift thunks for every referenced `extern "c"` symbol into
/// `vm.extern_c_mut()` (keeping both `slime-vm` and `slime-cli` free of `unsafe`).
#[cfg(any(unix, windows))]
pub(crate) fn register_mir_externs_for_vm(
    vm: &mut Vm<'_>,
    mir: &MirModule,
    libs: &[(String, std::sync::Arc<DynamicLib>)],
) -> Result<(), String> {
    let used = used_extern_ids(mir);
    let exts: Vec<&slime_mir::ExternFnDef> = mir
        .extern_fns
        .iter()
        .filter(|ext| used.contains(&ext.id) && !is_native_memory_intrinsic(&ext.symbol))
        .collect();
    if exts.is_empty() {
        return Ok(());
    }
    let lib_arcs: Vec<std::sync::Arc<DynamicLib>> = libs.iter().map(|(_, l)| std::sync::Arc::clone(l)).collect();
    let thunks = slime_cranelift::trampoline::build_extern_c_thunks_from_libs(&exts, &lib_arcs)?;
    let reg = vm.extern_c_mut();
    for (sym, cb) in thunks {
        let fidelity = if exts.iter().find(|e| e.symbol == sym).is_some_and(|e| e.has_mut_ptr()) {
            slime_vm::ffi::FfiFidelity::BoundaryTainted
        } else {
            slime_vm::ffi::FfiFidelity::ValueLogged
        };
        reg.register(sym, fidelity, move |args| cb(args));
    }
    Ok(())
}

#[cfg(any(unix, windows))]
fn open_dynamic_lib_with_path(name: &str) -> Result<(String, DynamicLib), String> {
    let candidates = platform_lib_candidates(name);
    let mut last_err = String::new();
    for cand in &candidates {
        match DynamicLib::open(cand) {
            Ok(lib) => return Ok((cand.clone(), lib)),
            Err(e) => last_err = e,
        }
    }
    Err(format!(
        "failed to preload linked library `{name}` (tried {}): {last_err}",
        candidates.join(", ")
    ))
}

#[cfg(unix)]
fn pkg_config_lib_dirs(name: &str) -> Vec<String> {
    let mut dirs = Vec::new();
    if name.is_empty() || name.starts_with('-') {
        return dirs;
    }
    let mut candidates = vec![name];
    if name == "z" {
        candidates.push("zlib");
    }
    for pkg in candidates {
        let Ok(out) = ProcessCommand::new("pkg-config")
            .args(["--libs-only-L", "--", pkg])
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        for tok in String::from_utf8_lossy(&out.stdout).split_whitespace() {
            if let Some(dir) = tok.strip_prefix("-L") {
                if !dir.is_empty() && !dirs.iter().any(|d| d == dir) {
                    dirs.push(dir.to_owned());
                }
            }
        }
        if !dirs.is_empty() {
            break;
        }
    }
    dirs
}

#[cfg(windows)]
fn platform_lib_candidates(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    if name.ends_with(".dll") || name.ends_with(".DLL") {
        push(name.to_owned());
    } else {
        push(format!("{name}.dll"));
        push(format!("lib{name}.dll"));
        push(name.to_owned());
    }
    out
}

#[cfg(unix)]
fn platform_lib_candidates(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    if cfg!(target_os = "macos") {
        push(format!("lib{name}.dylib"));
        push(format!("/usr/lib/lib{name}.dylib"));
        push(format!("/opt/homebrew/lib/lib{name}.dylib"));
        push(format!("/usr/local/lib/lib{name}.dylib"));
        for dir in pkg_config_lib_dirs(name) {
            push(format!("{dir}/lib{name}.dylib"));
        }
        push(name.to_owned());
    } else {
        push(format!("lib{name}.so"));
        push(format!("lib{name}.so.1"));
        push(format!("lib{name}.so.0"));
        for dir in pkg_config_lib_dirs(name) {
            push(format!("{dir}/lib{name}.so"));
            push(format!("{dir}/lib{name}.so.1"));
        }
        push(name.to_owned());
    }
    out
}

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
