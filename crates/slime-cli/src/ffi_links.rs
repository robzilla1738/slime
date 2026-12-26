//! Native `links = [...]` library resolution for `trusted = true` Slime packages (`T13b`).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command as ProcessCommand;

#[cfg(unix)]
use slime_cranelift::trampoline::DynamicLib;
use slime_llvm::driver::compile_cr_math_objects;
use slime_llvm::{CodegenOptions, Target, TrapMode};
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

/// Compiles `llvm_ir` + minimal trap shim + `harness_c` and links `-l<lib>` flags.
/// Used only when a trusted package declares non-empty `links = [...]` (default builds
/// go through `slime_llvm::driver::compile_native_with_record` with zero changes).
pub(crate) fn compile_native_with_links(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
    record_enabled: bool,
    link_libs: &[String],
) -> Result<(), String> {
    if options.target != Target::Native {
        return Err("linking native libraries requires --target native".to_owned());
    }
    options
        .target_cpu
        .validate_for_triple(&options.native_triple)
        .map_err(|e| e.to_string())?;
    let tmp = std::env::temp_dir().join(format!(
        "slime_link_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    fs::create_dir_all(&tmp)
        .map_err(|e| format!("failed to create `{}`: {e}", tmp.display()))?;
    let res = compile_native_with_links_inner(&tmp, llvm_ir, out_path, options, harness_c, record_enabled, link_libs);
    let _ = fs::remove_dir_all(&tmp);
    res
}

fn compile_native_with_links_inner(
    tmp: &Path,
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
    record_enabled: bool,
    link_libs: &[String],
) -> Result<(), String> {
    let ll_path = tmp.join("module.ll");
    let shim_path = tmp.join("shim.c");
    fs::write(&ll_path, llvm_ir)
        .map_err(|e| format!("failed to write {}: {e}", ll_path.display()))?;

    let mut shim = String::new();
    let uses_trap_site = options.trap_mode == TrapMode::TrapSite
        || llvm_ir.contains("@__slime_trap_site(");
    let rt_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime");
    if uses_trap_site {
        shim.push_str(
            "#include <stdint.h>\n\
             #include \"slime_rt.h\"\n\
             void __slime_trap_site(int32_t code, uint32_t site_id, uint64_t v0, uint64_t v1) { slime_trap_site(code, site_id, v0, v1); }\n\
             void __slime_trap(int32_t code) { slime_trap_site(code, 0xffffffffu, 0, 0); }\n\
             void __slime_set_trap_site_id(uint32_t site_id) { slime_set_trap_site_id(site_id); }\n\
             uint32_t __slime_frame_push(uint32_t func_id) { return slime_frame_push(func_id); }\n\
             void __slime_frame_set_site(uint32_t depth, uint32_t site_id) { slime_frame_set_site(depth, site_id); }\n\
             void __slime_frame_restore(uint32_t depth) { slime_frame_restore(depth); }\n",
        );
    } else if options.trap_mode == TrapMode::TrapCode {
        shim.push_str(
            "#include <stdlib.h>\n\
             #include <stdint.h>\n\
             void __slime_trap(int32_t code) { _Exit(100 + code); }\n",
        );
    }
    if let Some(h) = harness_c {
        shim.push('\n');
        shim.push_str(h);
    }
    fs::write(&shim_path, shim)
        .map_err(|e| format!("failed to write {}: {e}", shim_path.display()))?;

    let cr_objs = compile_cr_math_objects(tmp, llvm_ir, None, &[])
        .map_err(|e| e.to_string())?;
    let mut cmd = ProcessCommand::new("clang");
    if llvm_ir.contains("!llvm.dbg.cu = ") {
        cmd.arg("-g");
    }
    if let Some(cpu_flag) = options.target_cpu.clang_flag(&options.native_triple) {
        cmd.arg(cpu_flag);
    }
    cmd.arg("-ffp-contract=off")
        .arg(options.opt_level.as_flag())
        .arg("-x")
        .arg("ir")
        .arg(&ll_path);
    if !cr_objs.is_empty() {
        cmd.arg("-x").arg("none");
        for obj in &cr_objs {
            cmd.arg(obj);
        }
    }
    cmd.arg("-x").arg("c").arg(&shim_path);
    if uses_trap_site {
        cmd.arg("-I")
            .arg(rt_dir.join("slime-rt-c"))
            .arg(rt_dir.join("slime-rt-c/slime_rt.c"));
    }
    if record_enabled {
        cmd.arg("-std=c11")
            .arg("-I")
            .arg(rt_dir.join("slime-rt-record"))
            .arg("-I")
            .arg(rt_dir.join("slime-rt-checkpoint"))
            .arg(rt_dir.join("slime-rt-record/slime_record.c"))
            .arg(rt_dir.join("slime-rt-checkpoint/slime_checkpoint.c"));
    }
    cmd.arg("-x").arg("none").arg("-lm");
    for lib in link_libs {
        cmd.arg(format!("-l{lib}"));
    }
    cmd.arg("-o").arg(out_path);
    let output = cmd
        .output()
        .map_err(|e| format!("failed to invoke clang with linked libraries: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "native link failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}
