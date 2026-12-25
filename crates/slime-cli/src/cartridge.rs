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
    build_size_why_report, emit_rust_cartridge, emit_slime_c_header, format_size_why_human,
    format_size_why_json, is_coff_archive, is_coff_object, parse_coff_archive_size,
    parse_coff_size, CEmitOptions, ExportModule, InspectTarget, Passing, RustEmitOptions,
    SizeReport, TargetAbi,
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

/// Reads size report metadata for WASM, ELF, thin Mach-O, COFF `.obj`, or COFF `.lib`.
pub(crate) fn load_size_report_any(path: &Path) -> Result<SizeReport, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    let label = path.display().to_string();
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
    let path = Path::new(binary);
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{binary}`: {e}"))?;
    if is_coff_archive(&bytes) || is_coff_object(&bytes) {
        if let Some(t) = target {
            if InspectTarget::parse(t) != Some(InspectTarget::Native) {
                return Err("target does not match artifact format".into());
            }
        }
        let report = load_size_report_any(path)?;
        let r = build_size_why_report(
            &report,
            "unknown",
            None,
            Vec::new(),
            Vec::new(),
            &Default::default(),
        );
        r.verify_invariants()?;
        println!(
            "{}",
            if json {
                format_size_why_json(&r)
            } else {
                format_size_why_human(&r)
            }
        );
        return Ok(0);
    }
    let out = slime_db::costs::explain_size(binary, source.map(|s| (s, None)), target, json)?;
    println!("{out}");
    Ok(0)
}

/// Replaces the external `__slime_trap(i32)` declaration with a weak `_exit` shim
/// suitable for standalone C/Rust/Swift/MSVC library archives.
pub(crate) fn rewrite_weak_trap_ir(llvm_ir: &str) -> String {
    let mut out_ir = String::with_capacity(llvm_ir.len() + 128);
    let mut replaced = false;
    for line in llvm_ir.lines() {
        if !replaced && line.starts_with("declare void @__slime_trap(i32)") {
            out_ir.push_str(
                "declare void @_exit(i32) noreturn nounwind\n\
                 define weak void @__slime_trap(i32 %code) noreturn nounwind {\n\
                 entry:\n\
                   call void @_exit(i32 %code)\n\
                   unreachable\n\
                 }\n",
            );
            replaced = true;
        } else {
            out_ir.push_str(line);
            out_ir.push('\n');
        }
    }
    out_ir
}

/// Links C ABI entry wrappers (`exports.c`) against emitted Slime LLVM IR for an
/// explicit target triple and optional Apple SDK sysroot.
pub(crate) fn link_c_entries_for_target(
    ir: &str,
    source: &str,
    triple: Option<&str>,
    sysroot: Option<&str>,
    pic: bool,
) -> Result<String, String> {
    if triple.is_none() && sysroot.is_none() && pic {
        return slime_llvm::driver::link_c_entries(ir, source).map_err(|e| e.to_string());
    }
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

        let mut bc_cmd = ProcessCommand::new("clang");
        if let Some(t) = triple {
            bc_cmd.args(["-target", t, "-Wno-override-module"]);
        }
        if let Some(sdk) = sysroot {
            bc_cmd.args(["-isysroot", sdk]);
        }
        if pic {
            bc_cmd.arg("-fPIC");
        }
        bc_cmd
            .args(["-x", "ir", "-emit-llvm", "-c"])
            .arg(&ll)
            .arg("-o")
            .arg(&bc);
        run(&mut bc_cmd)?;

        let mut c_cmd = ProcessCommand::new("clang");
        c_cmd.current_dir(&tmp).arg("-std=c11");
        if let Some(t) = triple {
            c_cmd.args(["-target", t]);
        }
        if let Some(sdk) = sysroot {
            c_cmd.args(["-isysroot", sdk]);
        }
        if pic {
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
}

fn detect_apple_slices() -> Vec<AppleSlice> {
    let candidates = [
        ("macos-arm64", "macosx", "arm64-apple-macos14.0"),
        ("ios-arm64", "iphoneos", "arm64-apple-ios16.0"),
        (
            "ios-arm64-simulator",
            "iphonesimulator",
            "arm64-apple-ios16.0-simulator",
        ),
    ];
    let mut slices = Vec::new();
    for (name, sdk, triple) in candidates {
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
                    });
                }
            }
        }
    }
    slices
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
            let opts = CodegenOptions {
                target: Target::Native,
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
                )?;
            }
            let ll = sdir.join(format!("{stem}.ll"));
            fs::write(&ll, &lib_ir)
                .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
            if emit_llvm && slice.name == "macos-arm64" {
                let out_ll = out_dir.join(format!("{stem}.ll"));
                fs::write(&out_ll, &lib_ir)
                    .map_err(|e| format!("failed to write {}: {e}", out_ll.display()))?;
                artifacts.push(out_ll.display().to_string());
            }
            let obj = sdir.join(format!("lib{stem}.o"));
            let compile = ProcessCommand::new("clang")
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
            let lib_path = sdir.join(format!("lib{stem}.a"));
            let ar = ProcessCommand::new("ar")
                .args(["rcs"])
                .arg(&lib_path)
                .arg(&obj)
                .output()
                .map_err(|e| format!("failed to invoke ar for {}: {e}", slice.name))?;
            if !ar.status.success() {
                return Err(format!(
                    "ar failed for Swift slice {}:\n{}",
                    slice.name,
                    String::from_utf8_lossy(&ar.stderr)
                ));
            }
            fs::write(hdir.join(&header_name), &hdr)
                .map_err(|e| format!("failed to write slice header: {e}"))?;
            fs::write(hdir.join("module.modulemap"), &modulemap)
                .map_err(|e| format!("failed to write slice modulemap: {e}"))?;

            xcf_cmd
                .arg("-library")
                .arg(&lib_path)
                .arg("-headers")
                .arg(&hdir);

            if primary_obj.is_none() || slice.name == "macos-arm64" {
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_rust_cartridge(
    stem: &str,
    out_dir: &Path,
    mir: &MirModule,
    interop: Option<&ExportModule>,
    passing: impl Fn(&str, usize) -> Passing,
    c_entries: &str,
    opt: OptLevel,
    mir_profile: slime_mir::BuildProfile,
    export_aliases: Vec<(String, String)>,
    emit_llvm: bool,
    emit_module_ir: &mut dyn FnMut(&CodegenOptions) -> Result<slime_llvm::EmittedModule, String>,
    artifacts: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        profile: mir_profile,
        export_aliases,
        ..CodegenOptions::default()
    };
    let emitted = emit_module_ir(&opts)?;
    let mut lib_ir = rewrite_weak_trap_ir(&emitted.llvm_ir);
    if let Some(em) = interop {
        let hdr = emit_slime_c_header(em, &CEmitOptions::default(), &passing, |name| {
            mir.structs.iter().find(|s| s.name == name).map(|s| {
                slime_llvm::emit::llvm_type_size_align(mir, &MirType::Struct(s.id), Target::Native)
            })
        })
        .map_err(|e| e.to_string())?;
        if !c_entries.is_empty() {
            let source = format!("{hdr}\n{c_entries}");
            lib_ir = link_c_entries_for_target(&lib_ir, &source, None, None, true)?;
        }
        let hdr_path = out_dir.join(format!("{stem}.h"));
        fs::write(&hdr_path, &hdr)
            .map_err(|e| format!("failed to write {}: {e}", hdr_path.display()))?;
        artifacts.push(hdr_path.display().to_string());
    }

    let ll = out_dir.join(format!("{stem}.ll"));
    fs::write(&ll, &lib_ir).map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
    let obj_out = out_dir.join(format!("lib{stem}.o"));
    let output = ProcessCommand::new("clang")
        .args([opts.opt_level.as_flag(), "-fPIC", "-c", "-x", "ir"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj_out)
        .output()
        .map_err(|e| format!("failed to invoke clang: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "clang object build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    if !emit_llvm {
        let _ = fs::remove_file(&ll);
    } else {
        artifacts.push(ll.display().to_string());
    }
    let archive_out = out_dir.join(format!("lib{stem}.a"));
    let ar_out = ProcessCommand::new("ar")
        .arg("rcs")
        .arg(&archive_out)
        .arg(&obj_out)
        .output()
        .map_err(|e| format!("failed to invoke `ar`: {e}"))?;
    if !ar_out.status.success() {
        return Err(format!(
            "`ar rcs` failed:\n{}",
            String::from_utf8_lossy(&ar_out.stderr)
        ));
    }
    artifacts.push(obj_out.display().to_string());
    artifacts.push(archive_out.display().to_string());

    if let Some(em) = interop {
        let files = emit_rust_cartridge(
            em,
            &RustEmitOptions {
                link_lib_name: stem.to_owned(),
                target: TargetAbi::NATIVE64,
                emit_layout_asserts: true,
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
        let src_dir = out_dir.join("src");
        fs::create_dir_all(&src_dir)
            .map_err(|e| format!("failed to create {}: {e}", src_dir.display()))?;
        let cargo_path = out_dir.join("Cargo.toml");
        let build_path = out_dir.join("build.rs");
        let lib_path = src_dir.join("lib.rs");
        fs::write(&cargo_path, files.cargo_toml)
            .map_err(|e| format!("failed to write {}: {e}", cargo_path.display()))?;
        fs::write(&build_path, files.build_rs)
            .map_err(|e| format!("failed to write {}: {e}", build_path.display()))?;
        fs::write(&lib_path, files.lib_rs)
            .map_err(|e| format!("failed to write {}: {e}", lib_path.display()))?;
        artifacts.push(cargo_path.display().to_string());
        artifacts.push(build_path.display().to_string());
        artifacts.push(lib_path.display().to_string());
    }
    Ok(obj_out)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_windows_msvc_cartridge(
    stem: &str,
    out_dir: &Path,
    mir: &MirModule,
    interop: Option<&ExportModule>,
    passing: impl Fn(&str, usize) -> Passing,
    c_entries: &str,
    opt: OptLevel,
    mir_profile: slime_mir::BuildProfile,
    export_aliases: Vec<(String, String)>,
    emit_llvm: bool,
    emit_module_ir: &mut dyn FnMut(&CodegenOptions) -> Result<slime_llvm::EmittedModule, String>,
    artifacts: &mut Vec<String>,
) -> Result<PathBuf, String> {
    const TRIPLE: &str = "x86_64-pc-windows-msvc";
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        profile: mir_profile,
        native_triple: TRIPLE.to_owned(),
        export_aliases,
        ..CodegenOptions::default()
    };
    let emitted = emit_module_ir(&opts)?;
    let mut lib_ir = rewrite_weak_trap_ir(&emitted.llvm_ir);
    if let Some(em) = interop {
        let hdr = emit_slime_c_header(em, &CEmitOptions::default(), &passing, |name| {
            mir.structs.iter().find(|s| s.name == name).map(|s| {
                slime_llvm::emit::llvm_type_size_align(mir, &MirType::Struct(s.id), Target::Native)
            })
        })
        .map_err(|e| e.to_string())?;
        if !c_entries.is_empty() {
            let source = format!("{hdr}\n{c_entries}");
            lib_ir = link_c_entries_for_target(&lib_ir, &source, Some(TRIPLE), None, false)?;
        }
        let hdr_path = out_dir.join(format!("{stem}.h"));
        fs::write(&hdr_path, &hdr)
            .map_err(|e| format!("failed to write {}: {e}", hdr_path.display()))?;
        artifacts.push(hdr_path.display().to_string());
    }

    let ll = out_dir.join(format!("{stem}.ll"));
    fs::write(&ll, &lib_ir).map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
    let obj_out = out_dir.join(format!("{stem}.obj"));
    let output = ProcessCommand::new("clang")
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
    let archived = match ProcessCommand::new("llvm-lib")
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
        Err(_) => ProcessCommand::new("llvm-ar")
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
