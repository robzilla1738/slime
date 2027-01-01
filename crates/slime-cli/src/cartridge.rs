//! Multi-host cartridge packaging helpers (Swift XCFramework, Safe Rust crate,
//! Windows x86-64 MSVC COFF `.lib`, and COFF-aware size reporting).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_gpu::CompiledGpuBundle;
use slime_interop::abi::to_pascal_case;
use slime_interop::swift_emit::{
    emit_module_map, emit_swift_wrapper, SwiftEmitOptions, SwiftMetalBinding, SwiftShaderEntry,
    SwiftShaderInfo, SwiftVertexColumn,
};
use slime_interop::{
    emit_audio_manifest_json, emit_clap_descriptor_header,
    emit_rust_cartridge, emit_slime_c_header, emit_worklet_cartridge,
    is_coff_archive, is_coff_object, is_pe_executable,
    parse_coff_archive_size, parse_coff_size, parse_pe_size, AudioContract, CEmitOptions, ClapEmitOptions,
    ExportModule, Passing, RustEmitOptions, SizeReport, TargetAbi,
};
use slime_llvm::{CodegenOptions, OptLevel, Target};
use slime_mir::{Module as MirModule, Type as MirType};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("{prefix}_{}_{nanos}_{seq}", std::process::id()))
}

/// Reads size report metadata for WASM, ELF, thin Mach-O, PE `.exe`, COFF `.obj`, or COFF `.lib`.
pub(crate) fn load_size_report_any(path: &Path) -> Result<SizeReport, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    let label = path.display().to_string();
    if is_pe_executable(&bytes) {
        return parse_pe_size(label, &bytes).map_err(|e| format!("PE size parse failed: {e}"));
    }
    if is_coff_archive(&bytes) {
        return parse_coff_archive_size(label, &bytes)
            .map_err(|e| format!("COFF archive size parse failed: {e}"));
    }
    if is_coff_object(&bytes) {
        return parse_coff_size(label, &bytes).map_err(|e| format!("COFF size parse failed: {e}"));
    }
    slime_db::costs::load_size_report(path)
}

/// Explains artifact size (`slime size --why`), adding COFF `.obj`/`.lib` support
/// while delegating WASM, ELF, and Mach-O to `slime_db::costs::explain_size`.
pub(crate) fn cmd_why(
    binary: &str,
    source: Option<&str>,
    target: Option<&str>,
    json: bool,
) -> Result<i32, String> {
    let out = slime_db::costs::explain_size(binary, source.map(|s| (s, None)), target, json)?;
    println!("{out}");
    Ok(0)
}

/// Replaces the external `__slime_trap(i32)` declaration with a weak `_exit` shim
/// suitable for standalone C/Rust/Swift/MSVC library archives.
pub(crate) fn rewrite_weak_trap_ir(llvm_ir: &str) -> String {
    let mut out = String::with_capacity(llvm_ir.len() + 128);
    let mut replaced = false;
    let mut coff = false;
    for line in llvm_ir.split_inclusive('\n') {
        if let Some(triple) = line.strip_prefix("target triple = \"") {
            coff = slime_llvm::driver::is_windows_triple(triple);
        }
        if !replaced && line.starts_with("declare void @__slime_trap(i32)") {
            out.push_str("declare void @_exit(i32) noreturn nounwind\n");
            replaced = true;
        } else {
            out.push_str(line);
        }
    }
    if replaced {
        // LLVM permits forward calls. Keep the small fallback after the code
        // it serves so the first aligned function needs no padding after it.
        if coff {
            // COFF weak definitions give each object a different default
            // symbol. LLD rejects two aliases with different defaults. A
            // shared COMDAT keeps the fallback unique while the public
            // weak alias still yields to a strong definition from the host.
            out.push_str(
                "\n$__slime.trap.fallback = comdat any\n\
                 @__slime_trap = weak alias void (i32), ptr @__slime.trap.fallback\n\
                 define weak_odr void @__slime.trap.fallback(i32 %code) noreturn nounwind comdat {\n",
            );
        } else {
            out.push_str("\ndefine weak void @__slime_trap(i32 %code) noreturn nounwind {\n");
        }
        out.push_str(
            "entry:\n\
               call void @_exit(i32 %code)\n\
               unreachable\n\
             }\n",
        );
    }
    out
}

#[test]
fn weak_trap_follows_native_functions_and_preserves_forward_calls() {
    let body = "define void @run() align 64 {\n  call void @__slime_trap(i32 7)\n  unreachable\n}\n";
    let ir = format!("declare void @__slime_trap(i32) noreturn nounwind\n{body}attributes #0 = {{ nounwind }}");
    let rewritten = rewrite_weak_trap_ir(&ir);
    assert!(rewritten.starts_with(&format!("declare void @_exit(i32) noreturn nounwind\n{body}")));
    assert!(!rewritten.contains("declare void @__slime_trap"));
    assert_eq!(rewritten.matches("define weak void @__slime_trap").count(), 1);
    assert!(rewritten.ends_with("call void @_exit(i32 %code)\nunreachable\n}\n"));
    assert_eq!(rewrite_weak_trap_ir(&rewritten), rewritten);
    assert_eq!(rewrite_weak_trap_ir("define void @run() { ret void }"), "define void @run() { ret void }");
}

/// Links C ABI entry wrappers (`exports.c`) against emitted Slime LLVM IR for an
/// explicit target triple and optional Apple SDK sysroot.
pub(crate) fn link_c_entries_for_target(
    ir: &str,
    source: &str,
    triple: Option<&str>,
    sysroot: Option<&str>,
    pic: bool,
    target_cpu: slime_llvm::TargetCpu,
) -> Result<String, String> {
    let eff_triple = triple
        .map(str::to_owned)
        .unwrap_or_else(|| CodegenOptions::default().native_triple);
    target_cpu.validate_for_triple(&eff_triple).map_err(|e| e.to_string())?;
    if triple.is_none() && sysroot.is_none() && pic {
        return slime_llvm::driver::link_c_entries_for_cpu(ir, source, target_cpu, &eff_triple)
            .map_err(|e| e.to_string());
    }
    let cpu_flag = target_cpu.clang_flag(&eff_triple);
    let tmp = unique_temp_dir("slime_c_target");
    fs::create_dir_all(&tmp).map_err(|e| format!("failed to create temp dir: {e}"))?;
    let ll = tmp.join("module.ll");
    let bc = tmp.join("module.bc");
    let c = tmp.join("exports.c");

    let run = |cmd: &mut ProcessCommand| -> Result<Vec<u8>, String> {
        let out = cmd
            .output()
            .map_err(|e| format!("cannot execute clang: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "C ABI compilation failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(out.stdout)
    };

    let result = (|| {
        fs::write(&ll, ir)
            .and_then(|_| fs::write(&c, source))
            .map_err(|e| format!("cannot stage C exports: {e}"))?;

        let mut bc_cmd = slime_llvm::compiler::command("clang")?;
        if let Some(t) = triple {
            bc_cmd.args(["-target", t, "-Wno-override-module"]);
        }
        if let Some(flag) = &cpu_flag {
            bc_cmd.arg(flag);
        }
        if let Some(sdk) = sysroot {
            bc_cmd.args(["-isysroot", sdk]);
        }
        if pic && !slime_llvm::driver::is_windows_triple(&eff_triple) {
            bc_cmd.arg("-fPIC");
        }
        bc_cmd
            .args(["-x", "ir", "-emit-llvm", "-c"])
            .arg(&ll)
            .arg("-o")
            .arg(&bc);
        run(&mut bc_cmd)?;

        let mut c_cmd = slime_llvm::compiler::command("clang")?;
        c_cmd.current_dir(&tmp).arg("-std=c11");
        if let Some(t) = triple {
            c_cmd.args(["-target", t]);
        }
        if let Some(flag) = &cpu_flag {
            c_cmd.arg(flag);
        }
        if let Some(sdk) = sysroot {
            c_cmd.args(["-isysroot", sdk]);
        }
        if pic && !slime_llvm::driver::is_windows_triple(&eff_triple) {
            c_cmd.arg("-fPIC");
        }
        c_cmd.args([
            "-S",
            "-emit-llvm",
            "-O1",
            "-Xclang",
            "-disable-llvm-passes",
            "-Xclang",
            "-mlink-bitcode-file",
            "-Xclang",
            "module.bc",
            "exports.c",
            "-o",
            "-",
        ]);
        let linked = run(&mut c_cmd)?;
        String::from_utf8(linked).map_err(|e| format!("invalid LLVM output: {e}"))
    })();
    let _ = fs::remove_dir_all(&tmp);
    result
}

/// Converts a compiled GPU shader bundle into metadata consumed by `swift_emit`.
pub(crate) fn shader_info_from_bundle(bundle: &CompiledGpuBundle) -> SwiftShaderInfo {
    SwiftShaderInfo {
        module_name: bundle.manifest.module_name.clone(),
        msl_source: bundle.shaders.msl.clone(),
        entries: bundle
            .manifest
            .entry_points
            .iter()
            .map(|e| SwiftShaderEntry {
                source_name: e.source_name.clone(),
                msl_name: e.msl_name.clone(),
                stage: e.stage.to_owned(),
            })
            .collect(),
        vertex_columns: bundle
            .manifest
            .vertex_columns
            .iter()
            .map(|c| SwiftVertexColumn {
                table_name: c.table_name.clone(),
                column_name: c.column_name.clone(),
                location: c.location,
                format: c.format.map(str::to_owned),
                stride_bytes: c.stride_bytes,
                active: c.active,
            })
            .collect(),
        metal_bindings: bundle
            .manifest
            .metal_bindings
            .iter()
            .map(|b| SwiftMetalBinding {
                entry: b.entry.clone(),
                group: b.group,
                binding: b.binding,
                namespace: b.namespace.to_owned(),
                slot: b.slot,
            })
            .collect(),
    }
}

struct AppleSlice {
    name: &'static str,
    triple: &'static str,
    sdk_path: String,
    is_host: bool,
}

fn apple_host_slice(is_x86_64: bool) -> (&'static str, &'static str, &'static str) {
    if is_x86_64 {
        ("macos-x86_64", "macosx", "x86_64-apple-macos14.0")
    } else {
        ("macos-arm64", "macosx", "arm64-apple-macos14.0")
    }
}

fn apple_slice_candidates(is_x86_64: bool) -> [(&'static str, &'static str, &'static str, bool); 3] {
    let (name, sdk, triple) = apple_host_slice(is_x86_64);
    [
        (name, sdk, triple, true),
        ("ios-arm64", "iphoneos", "arm64-apple-ios16.0", false),
        (
            "ios-arm64-simulator",
            "iphonesimulator",
            "arm64-apple-ios16.0-simulator",
            false,
        ),
    ]
}

fn detect_apple_slices() -> Vec<AppleSlice> {
    let mut slices = Vec::new();
    for (name, sdk, triple, is_host) in apple_slice_candidates(cfg!(target_arch = "x86_64")) {
        if let Ok(out) = ProcessCommand::new("xcrun")
            .args(["--sdk", sdk, "--show-sdk-path"])
            .output()
        {
            if out.status.success() {
                let sdk_path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !sdk_path.is_empty() {
                    slices.push(AppleSlice {
                        name,
                        triple,
                        sdk_path,
                        is_host,
                    });
                }
            }
        }
    }
    slices
}

#[test]
fn apple_slices_match_host_macos_arch() {
    let arm64 = apple_slice_candidates(false);
    assert_eq!(arm64[0], ("macos-arm64", "macosx", "arm64-apple-macos14.0", true));
    assert!(!arm64[1].3 && !arm64[2].3);
    let x86_64 = apple_slice_candidates(true);
    assert_eq!(x86_64[0], ("macos-x86_64", "macosx", "x86_64-apple-macos14.0", true));
    assert!(!x86_64[1].3 && !x86_64[2].3);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_swift_cartridge(
    stem: &str,
    out_dir: &Path,
    mir: &MirModule,
    interop: Option<&ExportModule>,
    passing: impl Fn(&str, usize) -> Passing,
    c_entries: &str,
    opt: OptLevel,
    target_cpu: slime_llvm::TargetCpu,
    mir_profile: slime_mir::BuildProfile,
    export_aliases: Vec<(String, String)>,
    emit_llvm: bool,
    shaders: Option<&CompiledGpuBundle>,
    emit_module_ir: &mut dyn FnMut(&CodegenOptions) -> Result<slime_llvm::EmittedModule, String>,
    artifacts: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let slices = detect_apple_slices();
    if slices.is_empty() {
        return Err(
            "--target swift requires macOS with Xcode Command Line Tools (`xcrun --show-sdk-path`)"
                .into(),
        );
    }
    let mod_pascal = to_pascal_case(stem);
    let c_mod_name = format!("{mod_pascal}C");
    let header_name = format!("{stem}.h");
    let modulemap = emit_module_map(&c_mod_name, &header_name);
    // Namespace the C header inside each XCFramework slice's Headers/ tree so
    // package names like `complex`, `math`, `time`, or `string` never shadow
    // Darwin / C standard library headers (`<complex.h>`, `<math.h>`, ...).
    let xcf_header_rel = format!("{c_mod_name}/{header_name}");
    let xcf_modulemap = emit_module_map(&c_mod_name, &xcf_header_rel);

    let hdr = if let Some(em) = interop {
        emit_slime_c_header(em, &CEmitOptions::default(), &passing, |name| {
            mir.structs.iter().find(|s| s.name == name).map(|s| {
                slime_llvm::emit::llvm_type_size_align(mir, &MirType::Struct(s.id), Target::Native)
            })
        })
        .map_err(|e| e.to_string())?
    } else {
        String::new()
    };

    let tmp_root = unique_temp_dir("slime_xcframework");
    fs::create_dir_all(&tmp_root).map_err(|e| format!("failed to create temp dir: {e}"))?;

    let mut xcf_cmd = ProcessCommand::new("xcodebuild");
    xcf_cmd.arg("-create-xcframework");
    let mut primary_obj = None;

    let build_res = (|| -> Result<(), String> {
        for slice in &slices {
            let sdir = tmp_root.join(slice.name);
            let hdir = sdir.join("headers");
            fs::create_dir_all(&hdir)
                .map_err(|e| format!("failed to create slice dir {}: {e}", hdir.display()))?;
            let slice_cpu = if target_cpu == slime_llvm::TargetCpu::Native && !slice.is_host {
                slime_llvm::TargetCpu::Generic
            } else {
                target_cpu
            };
            let opts = CodegenOptions {
                target: Target::Native,
                target_cpu: slice_cpu,
                opt_level: opt,
                profile: mir_profile,
                native_triple: slice.triple.to_owned(),
                export_aliases: export_aliases.clone(),
                ..CodegenOptions::default()
            };
            let emitted = emit_module_ir(&opts)?;
            let mut lib_ir = rewrite_weak_trap_ir(&emitted.llvm_ir);
            if !c_entries.is_empty() && !hdr.is_empty() {
                let source = format!("{hdr}\n{c_entries}");
                lib_ir = link_c_entries_for_target(
                    &lib_ir,
                    &source,
                    Some(slice.triple),
                    Some(&slice.sdk_path),
                    true,
                    slice_cpu,
                )?;
            }
            let ll = sdir.join(format!("{stem}.ll"));
            fs::write(&ll, &lib_ir)
                .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
            if emit_llvm && slice.is_host {
                let out_ll = out_dir.join(format!("{stem}.ll"));
                fs::write(&out_ll, &lib_ir)
                    .map_err(|e| format!("failed to write {}: {e}", out_ll.display()))?;
                artifacts.push(out_ll.display().to_string());
            }
            let obj = sdir.join(format!("lib{stem}.o"));
            let mut cc = slime_llvm::compiler::command("clang")?;
            if let Some(flag) = slice_cpu.clang_flag(slice.triple) {
                cc.arg(flag);
            }
            let compile = cc
                .args([
                    "-target",
                    slice.triple,
                    "-isysroot",
                    &slice.sdk_path,
                    "-Wno-override-module",
                    opt.as_flag(),
                    "-fPIC",
                    "-c",
                    "-x",
                    "ir",
                ])
                .arg(&ll)
                .arg("-o")
                .arg(&obj)
                .output()
                .map_err(|e| format!("failed to invoke clang for {}: {e}", slice.name))?;
            if !compile.status.success() {
                return Err(format!(
                    "clang failed for Swift slice {}:\n{}",
                    slice.name,
                    String::from_utf8_lossy(&compile.stderr)
                ));
            }
            let cr_objs = slime_llvm::compile_cr_math_objects(
                &sdir,
                &lib_ir,
                Some(slice.triple),
                &["-isysroot", &slice.sdk_path, "-fPIC"],
            )
            .map_err(|e| e.to_string())?;
            let lib_path = sdir.join(format!("lib{stem}.a"));
            let archiver = crate::native_output::archiver(slice.triple);
            let ar = crate::native_output::archive(&lib_path, &obj, &cr_objs, archiver)
                .map_err(|e| format!("failed to invoke ar for {}: {e}", slice.name))?;
            if !ar.status.success() {
                return Err(format!(
                    "ar failed for Swift slice {}:\n{}",
                    slice.name,
                    String::from_utf8_lossy(&ar.stderr)
                ));
            }
            let hmod_dir = hdir.join(&c_mod_name);
            fs::create_dir_all(&hmod_dir)
                .map_err(|e| format!("failed to create slice header dir {}: {e}", hmod_dir.display()))?;
            fs::write(hmod_dir.join(&header_name), &hdr)
                .map_err(|e| format!("failed to write slice header: {e}"))?;
            fs::write(hdir.join("module.modulemap"), &xcf_modulemap)
                .map_err(|e| format!("failed to write slice modulemap: {e}"))?;

            xcf_cmd
                .arg("-library")
                .arg(&lib_path)
                .arg("-headers")
                .arg(&hdir);

            if primary_obj.is_none() || slice.is_host {
                let saved = out_dir.join(format!("lib{stem}.o"));
                fs::copy(&obj, &saved)
                    .map_err(|e| format!("failed to copy {}: {e}", saved.display()))?;
                primary_obj = Some(saved);
            }
        }

        let xcf_out = out_dir.join(format!("{mod_pascal}.xcframework"));
        if xcf_out.exists() {
            fs::remove_dir_all(&xcf_out)
                .map_err(|e| format!("failed to clear existing {}: {e}", xcf_out.display()))?;
        }
        let xcf_res = xcf_cmd
            .arg("-output")
            .arg(&xcf_out)
            .output()
            .map_err(|e| format!("failed to invoke xcodebuild -create-xcframework: {e}"))?;
        if !xcf_res.status.success() {
            return Err(format!(
                "xcodebuild -create-xcframework failed:\n{}\n{}",
                String::from_utf8_lossy(&xcf_res.stdout),
                String::from_utf8_lossy(&xcf_res.stderr)
            ));
        }
        artifacts.push(xcf_out.display().to_string());
        Ok(())
    })();

    let _ = fs::remove_dir_all(&tmp_root);
    build_res?;

    if !hdr.is_empty() {
        let hdr_path = out_dir.join(&header_name);
        let mm_path = out_dir.join("module.modulemap");
        fs::write(&hdr_path, &hdr)
            .map_err(|e| format!("failed to write {}: {e}", hdr_path.display()))?;
        fs::write(&mm_path, &modulemap)
            .map_err(|e| format!("failed to write {}: {e}", mm_path.display()))?;
        artifacts.push(hdr_path.display().to_string());
        artifacts.push(mm_path.display().to_string());
    }
    if let Some(em) = interop {
        let swift_src = emit_swift_wrapper(
            em,
            &SwiftEmitOptions {
                c_module_name: c_mod_name,
                camel_case_functions: false,
                shaders: shaders.map(shader_info_from_bundle),
            },
            passing,
            |name| {
                mir.structs.iter().find(|s| s.name == name).map(|s| {
                    slime_llvm::emit::llvm_type_size_align(
                        mir,
                        &MirType::Struct(s.id),
                        Target::Native,
                    )
                })
            },
        )
        .map_err(|e| e.to_string())?;
        let swift_path = out_dir.join(format!("{mod_pascal}.swift"));
        fs::write(&swift_path, swift_src)
            .map_err(|e| format!("failed to write {}: {e}", swift_path.display()))?;
        artifacts.push(swift_path.display().to_string());
    }
    let obj_path = primary_obj.ok_or("no Swift slice built")?;
    artifacts.push(obj_path.display().to_string());
    Ok(obj_path)
}

/// Stage the safe Rust API before native reuse lookup. A changed wrapper is
/// a distinct build input even when the machine code would be identical.
pub(crate) fn stage_rust_wrapper(
    stem: &str,
    out_dir: &Path,
    mir: &MirModule,
    exports: &ExportModule,
    passing: impl Fn(&str, usize) -> Passing,
    artifacts: &mut Vec<String>,
) -> Result<(), String> {
    let files = emit_rust_cartridge(
        exports,
        &RustEmitOptions {
            link_lib_name: stem.to_owned(),
            target: TargetAbi::NATIVE64,
            emit_layout_asserts: true,
        },
        passing,
        |name| {
            mir.structs.iter().find(|s| s.name == name).map(|s| {
                slime_llvm::emit::llvm_type_size_align(mir, &MirType::Struct(s.id), Target::Native)
            })
        },
    )
    .map_err(|e| e.to_string())?;
    let src_dir = out_dir.join("src");
    fs::create_dir(&src_dir)
        .map_err(|e| format!("failed to create {}: {e}", src_dir.display()))?;
    for (name, contents) in [
        ("Cargo.toml", files.cargo_toml),
        ("build.rs", files.build_rs),
        ("src/lib.rs", files.lib_rs),
    ] {
        let path = out_dir.join(name);
        let marker = crate::native_output::rust_wrapper_marker(stem, name);
        fs::write(&path, marker + &contents)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        artifacts.push(path.display().to_string());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_windows_msvc_cartridge(
    stem: &str,
    out_dir: &Path,
    hdr: &str,
    simd128: bool,
    c_entries: &str,
    opt: OptLevel,
    target_cpu: slime_llvm::TargetCpu,
    mir_profile: slime_mir::BuildProfile,
    export_aliases: Vec<(String, String)>,
    emit_llvm: bool,
    emit_module_ir: &mut dyn FnMut(&CodegenOptions) -> Result<slime_llvm::EmittedModule, String>,
    artifacts: &mut Vec<String>,
) -> Result<PathBuf, String> {
    const TRIPLE: &str = "x86_64-pc-windows-msvc";
    let win_cpu = if target_cpu == slime_llvm::TargetCpu::X86_64V3 {
        target_cpu
    } else {
        slime_llvm::TargetCpu::Generic
    };
    let opts = CodegenOptions {
        target: Target::Native,
        target_cpu: win_cpu,
        simd128,
        opt_level: opt,
        profile: mir_profile,
        native_triple: TRIPLE.to_owned(),
        export_aliases,
        ..CodegenOptions::default()
    };
    let emitted = emit_module_ir(&opts)?;
    let mut lib_ir = rewrite_weak_trap_ir(&emitted.llvm_ir);
    if !hdr.is_empty() {
        if !c_entries.is_empty() {
            let source = format!("{hdr}\n{c_entries}");
            lib_ir = link_c_entries_for_target(&lib_ir, &source, Some(TRIPLE), None, false, win_cpu)?;
        }
        let hdr_path = out_dir.join(format!("{stem}.h"));
        fs::write(&hdr_path, hdr)
            .map_err(|e| format!("failed to write {}: {e}", hdr_path.display()))?;
        artifacts.push(hdr_path.display().to_string());
    }

    let ll = out_dir.join(format!("{stem}.ll"));
    fs::write(&ll, &lib_ir).map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
    let obj_out = out_dir.join(format!("{stem}.obj"));
    let mut win_cc = slime_llvm::compiler::command("clang")?;
    if let Some(flag) = win_cpu.clang_flag(TRIPLE) {
        win_cc.arg(flag);
    }
    let output = win_cc
        .args([
            "-target",
            TRIPLE,
            "-Wno-override-module",
            opt.as_flag(),
            "-c",
            "-x",
            "ir",
        ])
        .arg(&ll)
        .arg("-o")
        .arg(&obj_out)
        .output()
        .map_err(|e| format!("failed to invoke clang for {TRIPLE}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "clang COFF object build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    if !emit_llvm {
        let _ = fs::remove_file(&ll);
    } else {
        artifacts.push(ll.display().to_string());
    }
    artifacts.push(obj_out.display().to_string());

    let lib_out = out_dir.join(format!("{stem}.lib"));
    let archived = match slime_llvm::compiler::command("llvm-lib")?
        .arg("/nologo")
        .arg(format!("/out:{}", lib_out.display()))
        .arg(&obj_out)
        .output()
    {
        Ok(res) if res.status.success() => Ok(()),
        Ok(res) => Err(format!(
            "llvm-lib failed:\n{}",
            String::from_utf8_lossy(&res.stderr)
        )),
        Err(_) => slime_llvm::compiler::command("llvm-ar")?
            .args(["rcs"])
            .arg(&lib_out)
            .arg(&obj_out)
            .output()
            .map_err(|e| format!("failed to invoke llvm-lib or llvm-ar: {e}"))
            .and_then(|res| {
                if res.status.success() {
                    Ok(())
                } else {
                    Err(format!(
                        "llvm-ar failed:\n{}",
                        String::from_utf8_lossy(&res.stderr)
                    ))
                }
            }),
    };
    archived?;
    artifacts.push(lib_out.display().to_string());
    Ok(obj_out)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_web_worklet_cartridge(
    stem: &str,
    out_dir: &Path,
    interop: Option<&ExportModule>,
    contract: Option<&AudioContract>,
    passing: impl Fn(&str, usize) -> Passing,
    opt: OptLevel,
    mir_profile: slime_mir::BuildProfile,
    wasm_exports: Vec<String>,
    export_aliases: Vec<(String, String)>,
    simd128: bool,
    debug: bool,
    emit_llvm: bool,
    wasm_backend: &mut crate::native_reuse::WasmBackend,
    emit_module_ir: &mut dyn FnMut(&CodegenOptions) -> Result<slime_llvm::EmittedModule, String>,
    artifacts: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let em = interop.ok_or_else(|| {
        "audio worklet cartridge requires `@no_alloc @export(\"dsp_process\")` entrypoint"
            .to_owned()
    })?;
    let contract = contract.ok_or_else(|| {
        "audio worklet cartridge contract was not extracted".to_owned()
    })?;

    let opts = CodegenOptions {
        target: Target::Wasm32,
        simd128,
        opt_level: opt,
        strip_wasm: !debug,
        host_allocator: false,
        profile: mir_profile,
        wasm_exports,
        export_aliases,
        ..CodegenOptions::default()
    };
    let emitted = emit_module_ir(&opts)?;
    if emit_llvm {
        let ll = out_dir.join(format!("{stem}.ll"));
        fs::write(&ll, &emitted.llvm_ir)
            .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
        artifacts.push(ll.display().to_string());
    }
    let wasm_out = out_dir.join(format!("{stem}.wasm"));
    let symbols = wasm_backend.compile(&emitted.llvm_ir, &wasm_out, &opts)?;
    artifacts.push(wasm_out.display().to_string());
    let sidecar = slime_db::costs::write_wasm_symbols(
        &wasm_out,
        symbols.iter().map(|s| (s.offset, s.bytes, s.name.as_str())),
    )
    .map_err(|e| format!("cannot write Wasm symbol map: {e}"))?;
    artifacts.push(sidecar.display().to_string());

    let files = emit_worklet_cartridge(em, contract, passing).map_err(|e| e.to_string())?;
    let worklet_path = out_dir.join(format!("{stem}.worklet.mjs"));
    fs::write(&worklet_path, files.processor_mjs)
        .map_err(|e| format!("failed to write {}: {e}", worklet_path.display()))?;
    artifacts.push(worklet_path.display().to_string());

    for ext in ["worklet.d.ts", "worklet.d.mts"] {
        let dts_path = out_dir.join(format!("{stem}.{ext}"));
        fs::write(&dts_path, &files.declarations_dts)
            .map_err(|e| format!("failed to write {}: {e}", dts_path.display()))?;
        artifacts.push(dts_path.display().to_string());
    }

    let ring_rt = crate::runtime_helper::gunzip_bytes(
        crate::runtime_helper::embeds::SLIME_WORKLET_MJS_GZ,
    );
    let ring_path = out_dir.join("slime_worklet.mjs");
    fs::write(&ring_path, ring_rt)
        .map_err(|e| format!("failed to write {}: {e}", ring_path.display()))?;
    artifacts.push(ring_path.display().to_string());

    let manifest = emit_audio_manifest_json(contract, "web-worklet", simd128, None);
    let manifest_path = out_dir.join(format!("{stem}.worklet.manifest.json"));
    fs::write(&manifest_path, manifest)
        .map_err(|e| format!("failed to write {}: {e}", manifest_path.display()))?;
    artifacts.push(manifest_path.display().to_string());
    Ok(wasm_out)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_clap_cartridge(
    stem: &str,
    out_dir: &Path,
    rt_dir: &Path,
    mir: &MirModule,
    interop: Option<&ExportModule>,
    contract: Option<&AudioContract>,
    passing: impl Fn(&str, usize) -> Passing,
    c_entries: &str,
    opt: OptLevel,
    target_cpu: slime_llvm::TargetCpu,
    mir_profile: slime_mir::BuildProfile,
    export_aliases: Vec<(String, String)>,
    emit_llvm: bool,
    emit_module_ir: &mut dyn FnMut(&CodegenOptions) -> Result<slime_llvm::EmittedModule, String>,
    artifacts: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let em = interop.ok_or_else(|| {
        "CLAP audio plugin requires `@no_alloc @export(\"dsp_process\")` entrypoint".to_owned()
    })?;
    let contract = contract.ok_or_else(|| {
        "CLAP audio plugin contract was not extracted".to_owned()
    })?;
    let rt_clap = rt_dir.join("slime-rt-clap");
    if !rt_clap.join("slime_clap_shim.c").is_file() {
        return Err(format!(
            "could not locate CLAP runtime shim at {}",
            rt_clap.display()
        ));
    }

    let opts = CodegenOptions {
        target: Target::Native,
        target_cpu,
        opt_level: opt,
        profile: mir_profile,
        export_aliases: export_aliases.clone(),
        ..CodegenOptions::default()
    };
    let emitted = emit_module_ir(&opts)?;
    let mut lib_ir = rewrite_weak_trap_ir(&emitted.llvm_ir);
    let hdr = emit_slime_c_header(em, &CEmitOptions::default(), &passing, |name| {
        mir.structs.iter().find(|s| s.name == name).map(|s| {
            slime_llvm::emit::llvm_type_size_align(mir, &MirType::Struct(s.id), Target::Native)
        })
    })
    .map_err(|e| e.to_string())?;
    if !c_entries.is_empty() {
        let source = format!("{hdr}\n{c_entries}");
        lib_ir = link_c_entries_for_target(&lib_ir, &source, None, None, true, target_cpu)?;
    }

    let hdr_name = format!("{stem}.h");
    let hdr_path = out_dir.join(&hdr_name);
    fs::write(&hdr_path, &hdr)
        .map_err(|e| format!("failed to write {}: {e}", hdr_path.display()))?;
    artifacts.push(hdr_path.display().to_string());

    let plugin_id = format!("com.slime.{stem}");
    let plugin_name = to_pascal_case(stem);
    let desc_hdr = emit_clap_descriptor_header(
        contract,
        &ClapEmitOptions {
            plugin_id: plugin_id.clone(),
            plugin_name: plugin_name.clone(),
            vendor: "Slime".to_owned(),
            version: "0.4.0".to_owned(),
            c_header_name: hdr_name.clone(),
        },
    );
    let desc_name = format!("{stem}_clap_desc.h");
    let desc_path = out_dir.join(&desc_name);
    fs::write(&desc_path, &desc_hdr)
        .map_err(|e| format!("failed to write {}: {e}", desc_path.display()))?;
    artifacts.push(desc_path.display().to_string());

    let def_path = out_dir.join(format!("{stem}.clap.def"));
    fs::write(&def_path, "EXPORTS\n    clap_entry\n")
        .map_err(|e| format!("failed to write {}: {e}", def_path.display()))?;
    artifacts.push(def_path.display().to_string());

    let tmp = unique_temp_dir("slime_clap");
    fs::create_dir_all(&tmp).map_err(|e| format!("failed to create temp dir: {e}"))?;
    let build_res = (|| -> Result<PathBuf, String> {
        let ll = tmp.join(format!("{stem}.ll"));
        fs::write(&ll, &lib_ir)
            .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
        if emit_llvm {
            let out_ll = out_dir.join(format!("{stem}.ll"));
            fs::write(&out_ll, &lib_ir)
                .map_err(|e| format!("failed to write {}: {e}", out_ll.display()))?;
            artifacts.push(out_ll.display().to_string());
        }
        fs::write(tmp.join("slime_clap_desc.h"), &desc_hdr)
            .map_err(|e| format!("failed to stage slime_clap_desc.h: {e}"))?;

        let dsp_obj = tmp.join(format!("{stem}_dsp.o"));
        let mut dsp_cc = slime_llvm::compiler::command("clang")?;
        if let Some(flag) = target_cpu.clang_flag(&opts.native_triple) {
            dsp_cc.arg(flag);
        }
        if !slime_llvm::driver::is_windows_triple(&opts.native_triple) {
            dsp_cc.arg("-fPIC");
        }
        let compile_dsp = dsp_cc
            .args([opt.as_flag(), "-c", "-x", "ir"])
            .arg(&ll)
            .arg("-o")
            .arg(&dsp_obj)
            .output()
            .map_err(|e| format!("failed to invoke clang for CLAP DSP object: {e}"))?;
        if !compile_dsp.status.success() {
            return Err(format!(
                "clang CLAP DSP compilation failed:\n{}",
                String::from_utf8_lossy(&compile_dsp.stderr)
            ));
        }

        let shim_obj = tmp.join("slime_clap_shim.o");
        let mut shim_cc = slime_llvm::compiler::command("clang")?;
        if !slime_llvm::driver::is_windows_triple(&opts.native_triple) {
            shim_cc.arg("-fPIC");
        }
        let compile_shim = shim_cc
            .args([
                "-std=c11",
                opt.as_flag(),
                "-fvisibility=hidden",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-pedantic-errors",
                "-c",
            ])
            .arg(format!("-I{}", tmp.display()))
            .arg(format!("-I{}", out_dir.display()))
            .arg(format!("-I{}", rt_clap.display()))
            .arg(format!("-I{}", rt_clap.join("include").display()))
            .arg(rt_clap.join("slime_clap_shim.c"))
            .arg("-o")
            .arg(&shim_obj)
            .output()
            .map_err(|e| format!("failed to invoke clang for CLAP shim: {e}"))?;
        if !compile_shim.status.success() {
            return Err(format!(
                "clang CLAP shim compilation failed:\n{}",
                String::from_utf8_lossy(&compile_shim.stderr)
            ));
        }

        let pic_flags: &[&str] = if slime_llvm::driver::is_windows_triple(&opts.native_triple) {
            &[]
        } else {
            &["-fPIC"]
        };
        let cr_objs = slime_llvm::compile_cr_math_objects(&tmp, &lib_ir, None, pic_flags)
            .map_err(|e| e.to_string())?;
        let needs_libm = slime_llvm::llvm_ir_needs_libm(&lib_ir, &cr_objs, None);
        let clap_bundle = out_dir.join(format!("{stem}.clap"));
        let primary_bin = if cfg!(target_os = "macos") {
            if clap_bundle.exists() {
                fs::remove_dir_all(&clap_bundle)
                    .map_err(|e| format!("failed to clear {}: {e}", clap_bundle.display()))?;
            }
            let macos_dir = clap_bundle.join("Contents/MacOS");
            fs::create_dir_all(&macos_dir)
                .map_err(|e| format!("failed to create {}: {e}", macos_dir.display()))?;
            let bin = macos_dir.join(stem);
            let mut link_cmd = slime_llvm::compiler::command("clang")?;
            link_cmd
                .args([
                    "-bundle",
                    "-Wl,-exported_symbol,_clap_entry",
                    "-Wl,-dead_strip",
                ])
                .arg(&dsp_obj)
                .arg(&shim_obj);
            for cr in &cr_objs {
                link_cmd.arg(cr);
            }
            if needs_libm {
                link_cmd.arg("-lm");
            }
            let link = link_cmd
                .arg("-o")
                .arg(&bin)
                .output()
                .map_err(|e| format!("failed to link macOS CLAP bundle: {e}"))?;
            if !link.status.success() {
                return Err(format!(
                    "macOS CLAP link failed:\n{}",
                    String::from_utf8_lossy(&link.stderr)
                ));
            }
            let plist = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\"><dict>\n\
                 <key>CFBundleExecutable</key><string>{}</string>\n\
                 <key>CFBundleIdentifier</key><string>{}</string>\n\
                 <key>CFBundleName</key><string>{}</string>\n\
                 <key>CFBundlePackageType</key><string>BNDL</string>\n\
                 <key>CFBundleSignature</key><string>????</string>\n\
                 <key>CFBundleShortVersionString</key><string>0.4.0</string>\n\
                 <key>CFBundleVersion</key><string>0.4.0</string>\n\
                 </dict></plist>\n",
                xml_escape(stem),
                xml_escape(&plugin_id),
                xml_escape(&plugin_name),
            );
            fs::write(clap_bundle.join("Contents/Info.plist"), plist)
                .map_err(|e| format!("failed to write Info.plist: {e}"))?;
            fs::write(clap_bundle.join("Contents/PkgInfo"), "BNDL????")
                .map_err(|e| format!("failed to write PkgInfo: {e}"))?;
            artifacts.push(clap_bundle.display().to_string());
            bin
        } else if cfg!(target_os = "windows") {
            let mut link_cmd = slime_llvm::compiler::command("clang")?;
            link_cmd
                .args(["-shared", "-Wl,/OPT:REF", "-Wl,/EXPORT:clap_entry"])
                .arg(&dsp_obj)
                .arg(&shim_obj);
            for cr in &cr_objs {
                link_cmd.arg(cr);
            }
            let link = link_cmd
                .arg("-o")
                .arg(&clap_bundle)
                .output()
                .map_err(|e| format!("failed to link Windows CLAP plugin: {e}"))?;
            if !link.status.success() {
                return Err(format!(
                    "Windows CLAP link failed:\n{}",
                    String::from_utf8_lossy(&link.stderr)
                ));
            }
            artifacts.push(clap_bundle.display().to_string());
            clap_bundle
        } else {
            let map_path = tmp.join("clap.map");
            fs::write(&map_path, "{ global: clap_entry; local: *; };\n")
                .map_err(|e| format!("failed to write version script: {e}"))?;
            let mut link_cmd = slime_llvm::compiler::command("clang")?;
            link_cmd
                .args([
                    "-shared",
                    "-fPIC",
                    "-Wl,--no-undefined",
                    "-Wl,--gc-sections",
                ])
                .arg(format!("-Wl,--version-script={}", map_path.display()))
                .arg(&dsp_obj)
                .arg(&shim_obj);
            for cr in &cr_objs {
                link_cmd.arg(cr);
            }
            if needs_libm {
                link_cmd.arg("-lm");
            }
            let link = link_cmd
                .arg("-o")
                .arg(&clap_bundle)
                .output()
                .map_err(|e| format!("failed to link ELF CLAP plugin: {e}"))?;
            if !link.status.success() {
                return Err(format!(
                    "ELF CLAP link failed:\n{}",
                    String::from_utf8_lossy(&link.stderr)
                ));
            }
            artifacts.push(clap_bundle.display().to_string());
            clap_bundle
        };

        // Cross-emit Windows x86-64 MSVC COFF DSP object for Windows .clap DLL packaging.
        const WIN_TRIPLE: &str = "x86_64-pc-windows-msvc";
        let win_cpu = if target_cpu == slime_llvm::TargetCpu::X86_64V3 {
            target_cpu
        } else {
            slime_llvm::TargetCpu::Generic
        };
        let win_opts = CodegenOptions {
            target: Target::Native,
            target_cpu: win_cpu,
            opt_level: opt,
            profile: mir_profile,
            native_triple: WIN_TRIPLE.to_owned(),
            export_aliases: export_aliases.clone(),
            ..CodegenOptions::default()
        };
        let win_emitted = emit_module_ir(&win_opts)?;
        let mut win_ir = rewrite_weak_trap_ir(&win_emitted.llvm_ir);
        if !c_entries.is_empty() {
            let source = format!("{hdr}\n{c_entries}");
            win_ir = link_c_entries_for_target(&win_ir, &source, Some(WIN_TRIPLE), None, false, win_cpu)?;
        }
        let win_ll = tmp.join(format!("{stem}_win64.ll"));
        fs::write(&win_ll, &win_ir)
            .map_err(|e| format!("failed to write {}: {e}", win_ll.display()))?;
        let win_obj = out_dir.join(format!("{stem}.win64.obj"));
        let win_cc = slime_llvm::compiler::command("clang")?
            .args([
                "-target",
                WIN_TRIPLE,
                "-Wno-override-module",
                opt.as_flag(),
                "-c",
                "-x",
                "ir",
            ])
            .arg(&win_ll)
            .arg("-o")
            .arg(&win_obj)
            .output()
            .map_err(|e| format!("failed to invoke clang for {WIN_TRIPLE} COFF: {e}"))?;
        if !win_cc.status.success() {
            return Err(format!(
                "Windows COFF CLAP object build failed:\n{}",
                String::from_utf8_lossy(&win_cc.stderr)
            ));
        }
        artifacts.push(win_obj.display().to_string());
        Ok(primary_bin)
    })();
    let _ = fs::remove_dir_all(&tmp);
    let primary_bin = build_res?;

    let manifest = emit_audio_manifest_json(contract, "clap", false, Some(&plugin_id));
    let manifest_path = out_dir.join(format!("{stem}.clap.manifest.json"));
    fs::write(&manifest_path, manifest)
        .map_err(|e| format!("failed to write {}: {e}", manifest_path.display()))?;
    artifacts.push(manifest_path.display().to_string());

    Ok(primary_bin)
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}
