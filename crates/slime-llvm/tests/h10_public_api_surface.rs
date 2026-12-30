//! Independent H10 review guard: the native backend split must keep the legacy
//! public paths of `slime_llvm` reachable and must not leave a moved module
//! behind in the old monolithic file or duplicate it in another ownership folder.
use std::fs;
use std::path::{Path, PathBuf};

use slime_llvm::emit::Target;

#[allow(unused_imports)]
use slime_llvm::emit::{
    calls as emit_calls, facts as emit_facts, ops as emit_ops, profile as emit_profile,
    runtime as emit_runtime, simd as emit_simd,
};
#[allow(unused_imports)]
use slime_llvm::{calls, facts, ops, profile, runtime, simd};

fn visit(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            visit(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn legacy_public_api_paths_still_resolve() {
    let _ = std::any::type_name::<slime_llvm::app_adapter::AppAdapterSpec>();
    let _ = std::any::type_name::<slime_llvm::app_adapter::AppAdapterObserver>();
    let _ = std::any::type_name::<slime_llvm::AppAdapterSpec>();
    let _ = std::any::type_name::<slime_llvm::AppAdapterObserver>();
    let _ = std::any::type_name_of_val(&slime_llvm::result_main::result_enum_id);
    let _ = std::any::type_name_of_val(&slime_llvm::result_main::short_type_name);
    let _ = std::any::type_name_of_val(&slime_llvm::result_main::emit_result_main_wrapper);
    let _ = std::any::type_name_of_val(&slime_llvm::cgu::auto_codegen_units);
    let _ = std::any::type_name_of_val(&slime_llvm::cgu::partition_module_ir);
    let _ = std::any::type_name::<slime_llvm::target::TargetCpu>();
    let _ = std::any::type_name::<slime_llvm::target::ResolvedCpu>();
    let _ = std::any::type_name_of_val(&slime_llvm::target::canonical_datalayout);
    let _ = std::any::type_name_of_val(&slime_llvm::target::resolve_target_cpu);
    let _ = std::any::type_name::<slime_llvm::driver::CompileArtifact>();
    let _ = std::any::type_name::<slime_llvm::driver::WasmLinkSymbol>();
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_native);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_native_with_record);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_native_with_links);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_native_staged);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_native_with_units);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_cr_math_objects);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::strip_native_binary);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::write_trap_sidecar);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_wasm);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_wasm_with_simd);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_wasm_with_map);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_wasm_with_symbols);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::compile_wasm_for_inspection);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::link_c_entries);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::link_c_entries_for_cpu);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::find_openssl_prefix);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::find_openssl_libs);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::find_sqlite_dir);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::find_native_accesskit);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::is_windows_triple);
    let _ = std::any::type_name_of_val(&slime_llvm::driver::is_cross_triple);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::emit_module);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::emit_module_with_sources);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::emit_module_with_compute);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::emit_module_with_compute_and_barriers);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::emit_module_with_record_sites);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::emit_module_with_trap_sources);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::emit_module_with_build_sources);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::host_triple);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::storage_layout);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::llvm_type_size_align);
    let _ = std::any::type_name_of_val(&slime_llvm::emit::uses_byval);
    let _ = std::any::type_name::<slime_llvm::emit::CodegenOptions>();
    let _ = std::any::type_name::<slime_llvm::emit::EmittedModule>();
    let _ = std::any::type_name::<slime_llvm::emit::EmissionCost>();
    let _ = std::any::type_name::<slime_llvm::emit::compute::Batch>();
    let _ = std::any::type_name::<slime_llvm::emit::compute::Buffer>();
    let _ = std::any::type_name::<slime_llvm::simd::compute::Batch>();
    let _ = std::any::type_name_of_val(&slime_llvm::simd::compute::simd_op);
    let _ = std::any::type_name_of_val(&slime_llvm::simd::compute::supports_native_simd);
    let _ = std::any::type_name_of_val(&slime_llvm::calls::result_main::short_type_name);
    let _ = std::any::type_name::<slime_llvm::calls::app_adapter::AppAdapterSpec>();
    let _ = std::any::type_name::<slime_llvm::facts::target::TargetCpu>();
    let _ = std::any::type_name_of_val(&slime_llvm::calls::result_main::c_format_helpers);
    let _ = std::any::type_name_of_val(&slime_llvm::calls::result_main::c_format_helpers_extern);
}

#[test]
fn split_helpers_keep_their_behavior() {
    assert_eq!(slime_llvm::result_main::short_type_name("__pkg_demo__Counter"), "Counter");
    assert_eq!(slime_llvm::result_main::short_type_name("__module_math__Vec2"), "Vec2");
    assert_eq!(slime_llvm::result_main::short_type_name("String"), "String");
    assert_eq!(slime_llvm::cgu::auto_codegen_units("", 8), 1);
    assert!(slime_llvm::driver::is_windows_triple("x86_64-pc-windows-gnu"));
    assert!(slime_llvm::driver::is_windows_triple("x86_64-pc-windows-msvc"));
    assert!(!slime_llvm::driver::is_windows_triple("aarch64-unknown-linux-gnu"));
    assert_eq!(
        slime_llvm::driver::is_windows_triple(""),
        cfg!(target_os = "windows")
    );
    assert_eq!(
        slime_llvm::target::canonical_datalayout(Target::Wasm32, "wasm32-unknown-unknown"),
        Some("e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-i128:128-n32:64-S128-ni:1:10:20")
    );
    assert_eq!(
        slime_llvm::target::TargetCpu::parse("x86-64-v3")
            .expect("valid target cpu")
            .as_str(),
        "x86-64-v3"
    );
    assert!(slime_llvm::target::TargetCpu::parse("not-a-cpu").is_err());
}

#[test]
fn moved_code_lives_in_one_ownership_folder() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    visit(&root, &mut files);
    assert!(files.len() > 40, "expected split crate sources");

    let markers: &[(&str, &str)] = &[
        ("ops/module.rs", "fn emit_module_inner("),
        ("ops/emitter.rs", "fn resolve_site_loc("),
        ("facts/layout.rs", "fn llvm_type_size_align("),
        ("facts/types.rs", "fn module_uses_tables("),
        ("facts/slice_dom/mod.rs", "struct SliceDom"),
        ("facts/slice_dom/edges.rs", "fn compute_idom("),
        ("facts/slice_dom/plans.rs", "fn compute_loop_bound_plans("),
        ("simd/compute.rs", "fn vector_plan("),
        ("profile/mod.rs", "fn recording_ir("),
        ("calls/cap_call.rs", "fn emit_native_cap_call("),
        ("calls/cap_symbols.rs", "fn native_cap_symbol("),
        ("calls/cap_emit.rs", "fn cap_slice_parts("),
        ("calls/function.rs", "fn emit_function("),
        ("calls/intrinsics.rs", "fn emit_intrinsic_function("),
        ("runtime/allocator.rs", "fn emit_native_allocator("),
        ("runtime/tables.rs", "fn emit_drop_helpers("),
        ("runtime/slice_checks.rs", "fn emit_slice_check_helpers("),
        ("runtime/driver/wasm.rs", "fn link_wasm("),
        ("runtime/driver/discovery.rs", "fn is_windows_triple("),
        ("runtime/conc.rs", "fn emit_conc_intrinsic("),
    ];
    for (expected, marker) in markers {
        let mut hits = Vec::new();
        for path in &files {
            let text = fs::read_to_string(path).expect("read source");
            if text.contains(marker) {
                let rel = path
                    .strip_prefix(&root)
                    .expect("source under src")
                    .to_string_lossy()
                    .replace('\\', "/");
                hits.push(rel);
            }
        }
        assert_eq!(hits, vec![(*expected).to_string()], "marker {marker} ownership");
    }

    for (folder, minimum) in [
        ("ops", 2),
        ("facts", 2),
        ("simd", 1),
        ("profile", 1),
        ("calls", 2),
        ("runtime", 2),
    ] {
        let dir = root.join(folder);
        let count = files
            .iter()
            .filter(|path| path.starts_with(&dir) && path.file_name().and_then(|n| n.to_str()) != Some("mod.rs"))
            .count();
        assert!(
            count >= minimum,
            "src/{folder} must hold its split implementation files"
        );
    }
}
