//! `slime build` command declaration and implementation.

use crate::cli::*;
use super::shared::*;
use super::check::lockfile_update_note;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"build"##,
    about: r##"Build native (AppKit/X11), Web, AudioWorklet, CLAP, C/MSVC, Swift, or Rust cartridge"##,
    help: &[
        HelpBlock { order: 69, text: r##"  build <file|pkg> [--target native|web|web-worklet|clap|c|swift|rust|windows-x86_64-msvc] [--lib] [--window]
                   [--release|--dev] [--debug] [--no-strip] [--opt size|speed] [--codegen-units auto|N]
                   [--target-cpu generic|x86-64-v3|apple-m1|native] [--target-triple TRIPLE] [--link static|dynamic]
                   [--simd128|--no-simd128 (web|web-worklet)] [--simd128 (native|c|windows-x86_64-msvc with --emit-compute)]
                   [--host-allocator (web)] [--record-runtime|--record=on|off|auto|flight|--no-record] [--fault-inject] [--locked] [--offline] [--emit-iface] [--reuse] [--out DIR]
                   [--pgo-generate|--pgo-use PATH (native)]
                   [--emit-llvm] [--emit-shaders [--emit-glsl-es]] [--emit-compute] [--bundle-html] [--budget-bytes N]
                   [--spirv-y-up|--spirv-y-down] [--spirv-combined-samplers]
                   [--gzip-budget-bytes N] [--budget-kib N] [--gzip-budget-kib N] [--json]
                                                 Build native (AppKit/X11), Web, AudioWorklet, CLAP, C/MSVC, Swift, or Rust cartridge
                                                 --emit-glsl-es adds WebGL2 GLSL ES 3.00 and manifest bindings to --emit-shaders
                                                 --host-allocator raw exports take read-only slices as (ptr, len) and mut slices by reference
                                                 See docs/v0.3-wasm-memory.md for the ABI and __slime_trap_code
                                                 --reuse verifies local native, C, Rust or Wasm backend results
                                                 --emit-compute adds WebGPU/Wasm map bindings for --lib --target web
                                                 --emit-compute --simd128 adds native f32 maps for --lib --target native|c|windows-x86_64-msvc"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"TARGET"##), help: r##"Target native|web|web-worklet|clap|c|swift|rust|windows-x86_64-msvc"## },
        OptionSpec { flags: &[r##"--backend"##], value: Some(r##"TARGET"##), help: r##"Alias for --target"## },
        OptionSpec { flags: &[r##"--lib"##], value: None, help: r##"Build reusable library with ABI bindings"## },
        OptionSpec { flags: &[r##"--window"##], value: None, help: r##"Link live native window host"## },
        OptionSpec { flags: &[r##"--release"##], value: None, help: r##"Shipping profile"## },
        OptionSpec { flags: &[r##"--dev"##], value: None, help: r##"Development profile"## },
        OptionSpec { flags: &[r##"--debug"##], value: None, help: r##"Emit native DWARF or wasm source map"## },
        OptionSpec { flags: &[r##"--no-strip"##], value: None, help: r##"Retain release symbol tables"## },
        OptionSpec { flags: &[r##"--opt"##], value: Some(r##"size|speed"##), help: r##"Optimization level"## },
        OptionSpec { flags: &[r##"--codegen-units"##], value: Some(r##"auto|N"##), help: r##"Native codegen units"## },
        OptionSpec { flags: &[r##"--target-cpu"##], value: Some(r##"CPU"##), help: r##"Target CPU"## },
        OptionSpec { flags: &[r##"--target-triple"##], value: Some(r##"TRIPLE"##), help: r##"Cross target triple"## },
        OptionSpec { flags: &[r##"--link"##], value: Some(r##"static|dynamic"##), help: r##"Executable link mode (static|dynamic)"## },
        OptionSpec { flags: &[r##"--features"##], value: Some(r##"LIST"##), help: r##"Comma-separated additive package features to enable"## },
        OptionSpec { flags: &[r##"--simd128"##], value: None, help: r##"Enable Web SIMD128"## },
        OptionSpec { flags: &[r##"--no-simd128"##], value: None, help: r##"Disable Web SIMD128"## },
        OptionSpec { flags: &[r##"--host-allocator"##], value: None, help: r##"Expose Web host allocator ABI"## },
        OptionSpec { flags: &[r##"--record-runtime"##], value: None, help: r##"Link flight recording runtime (default on for native)"## },
        OptionSpec { flags: &[r##"--record"##], value: None, help: r##"Alias for --record-runtime (also supports --record=on|off|auto|flight)"## },
        OptionSpec { flags: &[r##"--no-record"##], value: None, help: r##"Disable native flight and MCR recording runtime"## },
        OptionSpec { flags: &[r##"--fault-inject"##], value: None, help: r##"Link fault injection barriers"## },
        OptionSpec { flags: &[r##"--pgo-generate"##], value: None, help: r##"Instrument native build to write $SLIME_PGO_OUT"## },
        OptionSpec { flags: &[r##"--pgo-use"##], value: Some(r##"PATH"##), help: r##"Tune release with a .pgo, .slimerun, or .slimering file"## },
        OptionSpec { flags: &[r##"--locked"##], value: None, help: r##"Enforce slime.lock verification"## },
        OptionSpec { flags: &[r##"--offline"##], value: None, help: r##"Forbid non-local fetches"## },
        OptionSpec { flags: &[r##"--emit-iface"##], value: None, help: r##"Emit .slime.iface.json interfaces"## },
        OptionSpec { flags: &[r##"--reuse"##], value: None, help: r##"Verify local backend reuse"## },
        OptionSpec { flags: &[r##"--out"##], value: Some(r##"DIR"##), help: r##"Output directory or artifact path"## },
        OptionSpec { flags: &[r##"-o"##], value: Some(r##"DIR"##), help: r##"Alias for --out"## },
        OptionSpec { flags: &[r##"--emit-llvm"##], value: None, help: r##"Emit LLVM IR .ll"## },
        OptionSpec { flags: &[r##"--emit-shaders"##], value: None, help: r##"Emit Naga shaders"## },
        OptionSpec { flags: &[r##"--emit-glsl-es"##], value: None, help: r##"Add WebGL2 GLSL ES shaders"## },
        OptionSpec { flags: &[r##"--emit-compute"##], value: None, help: r##"Emit WebGPU/Wasm map bindings"## },
        OptionSpec { flags: &[r##"--bundle-html"##], value: None, help: r##"Bundle web output into one HTML app"## },
        OptionSpec { flags: &[r##"--budget-bytes"##], value: Some(r##"N"##), help: r##"Strict raw byte budget"## },
        OptionSpec { flags: &[r##"--gzip-budget-bytes"##], value: Some(r##"N"##), help: r##"Strict gzip byte budget"## },
        OptionSpec { flags: &[r##"--budget-kib"##], value: Some(r##"N"##), help: r##"Raw KiB budget"## },
        OptionSpec { flags: &[r##"--budget-kb"##], value: Some(r##"N"##), help: r##"Alias for --budget-kib"## },
        OptionSpec { flags: &[r##"--gzip-budget-kib"##], value: Some(r##"N"##), help: r##"Gzip KiB budget"## },
        OptionSpec { flags: &[r##"--gzip-budget-kb"##], value: Some(r##"N"##), help: r##"Alias for --gzip-budget-kib"## },
        OptionSpec { flags: &[r##"--spirv-y-up"##], value: None, help: r##"Y-up Vulkan viewport"## },
        OptionSpec { flags: &[r##"--spirv-y-down"##], value: None, help: r##"Y-down Vulkan viewport"## },
        OptionSpec { flags: &[r##"--spirv-combined-samplers"##], value: None, help: r##"Emit combined Vulkan samplers"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON build & size report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "ok,profile,optimization,target_cpu,resolved_cpu,target_features,simd128,host_allocator,artifacts,raw_bytes,debug_bytes,specializations,size" },
    agent: None,
    run,
};

/// `slime build <file|pkg> ...`
pub fn cmd_build(req: BuildRequest<'_>) -> Result<i32, String> {
    let json = req.json;
    match build(req, BuildMode::Command) {
        Err(CompileError::Diagnostics(diagnostics)) => {
            if json {
                // Build stdout is reserved for the artifact and size report.
                eprintln!("{diagnostics}");
            } else {
                eprint!("{diagnostics}");
            }
            Ok(1)
        }
        result => result.map(|(code, _)| code).map_err(CompileError::into_message),
    }
}

enum BuildMode {
    Command,
    Package,
}

/// Return the published executable directly, keeping stdout for the package report.
pub(crate) fn build_for_package(req: BuildRequest<'_>) -> Result<PathBuf, String> {
    let (code, path) = build(req, BuildMode::Package).map_err(CompileError::into_message)?;
    if code != 0 {
        return Err("native executable exceeded its build budget".into());
    }
    Ok(path)
}

fn build(mut req: BuildRequest<'_>, mode: BuildMode) -> Result<(i32, PathBuf), CompileError> {
    if matches!(mode, BuildMode::Command)
        && Path::new(req.file)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "slime.graph.json")
    {
        let out_dir = PathBuf::from(req.out.unwrap_or("dist"));
        let code = crate::native_output::build_graph::cmd_build_graph(
            Path::new(req.file),
            &out_dir,
            req.json,
            req.offline,
            req.locked,
        )?;
        return Ok((code, out_dir));
    }
    let profile = if req.release {
        BuildProfile::Release
    } else {
        BuildProfile::Dev
    };
    let is_web = matches!(req.target, BuildTarget::Web | BuildTarget::WebWorklet);
    let native_library = matches!(req.target, BuildTarget::C | BuildTarget::Rust)
        || (req.target == BuildTarget::Native && req.lib);
    if req.link_mode.is_some()
        && (req.lib
            || !matches!(
                req.target,
                BuildTarget::Native | BuildTarget::Web | BuildTarget::WindowsX86_64Msvc
            ))
    {
        return Err("--link applies only to native or web executables (omit --lib)".into());
    }
    let default_triple = CodegenOptions::default().native_triple;
    let effective_triple = match req.target {
        BuildTarget::WindowsX86_64Msvc => "x86_64-pc-windows-msvc",
        _ => req.target_triple.unwrap_or(default_triple.as_str()),
    };
    let prov_triple = if is_web {
        req.target_triple.unwrap_or("wasm32-unknown-unknown")
    } else {
        effective_triple
    };
    let effective_link_mode = if is_web {
        req.link_mode.unwrap_or(slime_llvm::LinkMode::Static)
    } else if let Some(mode) = req.link_mode {
        mode
    } else {
        slime_llvm::lookup_target(effective_triple)
            .map_or(slime_llvm::LinkMode::Dynamic, |desc| desc.default_link_mode)
    };
    if !native_library
        && !req.lib
        && matches!(
            req.target,
            BuildTarget::Native | BuildTarget::Web | BuildTarget::WindowsX86_64Msvc
        )
    {
        if let Some(desc) = slime_llvm::lookup_target(prov_triple) {
            slime_llvm::targets::validate_link_mode(desc, effective_link_mode)
                .map_err(|e| e.message)?;
        }
    }
    let out_dir = PathBuf::from(req.out.unwrap_or("dist"));
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("failed to create `{}`: {e}", out_dir.display()))?;

    let mut artifacts: Vec<String> = Vec::new();
    use crate::native_output::{BuildOutput, Product};
    let product = match req.target {
        BuildTarget::Web | BuildTarget::WebWorklet => Some(Product::Wasm),
        _ if native_library => Some(Product::Library),
        BuildTarget::Native => Some(Product::Executable),
        BuildTarget::WindowsX86_64Msvc if !req.lib => Some(Product::Executable),
        _ => None,
    };
    let mut pending_lock = None;
    let mut pending_lock_note = None;
    let target_kind = match req.target {
        BuildTarget::Web | BuildTarget::WebWorklet => TargetKind::Web,
        BuildTarget::Native
        | BuildTarget::Clap
        | BuildTarget::C
        | BuildTarget::Swift
        | BuildTarget::Rust
        | BuildTarget::WindowsX86_64Msvc => TargetKind::Native,
    };

    let pkg_dir_opt = resolve_package_dir(req.file);
    // Binary-only packages built with `--target c` keep ordinary internal `pub fn`
    // helpers out of the foreign C ABI surface while still enforcing E0611 on `@export`
    // functions and on `[lib]` / `--lib` library builds.
    let c_bin_package = req.target == BuildTarget::C
        && !req.lib
        && pkg_dir_opt.as_ref().is_some_and(|dir| {
            Manifest::load(&dir.join("slime.toml"))
                .ok()
                .is_some_and(|m| !m.bins.is_empty() && m.lib.is_none())
        });
    let abi_exports = if req.lib || (!matches!(req.target, BuildTarget::Native) && !c_bin_package) {
        AbiExports::PublicFallback
    } else {
        AbiExports::ExplicitOnly
    };
    let condition_target_id = match req.target {
        BuildTarget::Web | BuildTarget::WebWorklet => req.target_triple.or(Some("wasm32-browser")),
        BuildTarget::WindowsX86_64Msvc => req.target_triple.or(Some("windows-x86_64-msvc")),
        _ => req.target_triple,
    };
    let mut sources = SourceMap::new();
    let (stem, source, package_gpu, mut mir, interop_opt, pkg_ifaces, pkg_links) =
        if let Some(ref pkg_dir) = pkg_dir_opt {
            let mut pkg = slime_pkg::compile_package_with_target_and_features(
                pkg_dir,
                &CompilePkgOptions {
                    target: target_kind,
                    profile,
                    locked: req.locked,
                    offline: req.offline,
                    abi_exports,
                },
                condition_target_id,
                req.features,
                &mut sources,
            )
            .map_err(|diags| CompileError::Diagnostics(render_mapped_diags(&sources, &diags, req.json)))?;
            if !pkg.graph.warnings.is_empty() {
                eprint!("{}", render_mapped_diags(&sources, &pkg.graph.warnings, false));
            }
            if req.debug {
                sources = crate::debugging::package_sources(&sources, &pkg.graph);
                slime_hir::register_std_sources(&mut sources);
            }
            let pkg_links = if target_kind == TargetKind::Native {
                crate::ffi_links::collect_trusted_links(&pkg.graph)?
            } else {
                Vec::new()
            };
            // Direct entry-file builds share package semantics but retain
            // their historical artifact names and never write a lockfile.
            let input = Path::new(req.file);
            let entry = input.is_file() && input.extension().is_some_and(|ext| ext == "slime");
            let stem = if entry {
                let stem = module_stem(req.file);
                pkg.mir.name.clone_from(&stem);
                pkg.interop.name = interop_module_name(&stem);
                if let Some(gpu) = &mut pkg.gpu {
                    gpu.name.clone_from(&stem);
                }
                stem
            } else {
                pkg.graph.root_name.replace('-', "_")
            };
            if !entry && !req.locked {
                let lock_path = pkg_dir.join("slime.lock");
                let note = lockfile_update_note(&lock_path, &pkg.lockfile);
                if product.is_some() {
                    pending_lock = Some((lock_path, pkg.lockfile));
                    pending_lock_note = note;
                } else {
                    pkg.lockfile.save(&lock_path)?;
                    if let Some(note) = note {
                        eprintln!("{note}");
                    }
                    artifacts.push(lock_path.display().to_string());
                }
            }
            let interop = if pkg.interop.functions.is_empty() {
                None
            } else {
                Some(pkg.interop)
            };
            (stem, None, pkg.gpu, pkg.mir, interop, Some(pkg.interfaces), pkg_links)
        } else {
            let src = read_source(req.file)?;
            sources.add_file(req.file, src.clone());
            slime_hir::register_std_sources(&mut sources);
            let stem = module_stem(req.file);
            let m = compile_build_mir_with_target(
                req.file,
                &src,
                profile,
                target_kind,
                condition_target_id,
                req.features,
                req.json,
            )?;
            let interop = try_compile_interop(req.file, &src, abi_exports)?;
            (stem, Some(src), None, m, interop, None, Vec::new())
        };

    // Validate public native identifiers before writing interfaces or shader files.
    if matches!(
        req.target,
        BuildTarget::Clap
            | BuildTarget::C
            | BuildTarget::Swift
            | BuildTarget::Rust
            | BuildTarget::WindowsX86_64Msvc
    ) || (req.target == BuildTarget::Native && req.lib)
    {
        if let Some(ref interop) = interop_opt {
            validate_c_names(interop).map_err(|error| {
                if let slime_interop::AbiError::InvalidIdent { kind, name }
                | slime_interop::AbiError::DuplicateName { kind, name } = &error {
                    if let Some(span) = interop.c_name_spans.get(&(*kind, name.clone())) {
                        if let Some((file, start, _)) = sources.locate(*span) {
                            return format!("{}:{start}: {error}", file.name());
                        }
                    }
                }
                format!("{}: {error}", req.file)
            })?;
        }
    }

    let publication = product.map(|kind| BuildOutput::new(&out_dir, kind))
        .transpose().map_err(|e| format!("cannot stage build output: {e}"))?;
    let out_dir = publication.as_ref().map_or(out_dir, |p| p.path().to_owned());

    if req.emit_iface {
        if let Some(ref ifaces) = pkg_ifaces {
            for (name, iface) in ifaces {
                let p = out_dir.join(format!("{name}.slime.iface.json"));
                fs::write(&p, iface.to_json())
                    .map_err(|e| format!("failed to write {}: {e}", p.display()))?;
                artifacts.push(p.display().to_string());
            }
        }
    }

    let app_adapter = if !req.lib {
        detect_app_adapter(interop_opt.as_ref(), &mir)
    } else {
        None
    };
    if matches!(mode, BuildMode::Package) {
        // Desktop programs own their main loop. Only exported init/step apps need the shell.
        req.window &= app_adapter.is_some();
    }

    if req.bundle_html && app_adapter.is_none() {
        return Err("--bundle-html requires a runnable Slime app with init and step exports".into());
    }

    let mut c_entries = String::new();
    let mut modes = BTreeMap::new();
    let mut export_aliases = Vec::new();
    let mut wasm_exports = Vec::new();
    let mut audio_contract = None;
    if let Some(ref em) = interop_opt {
        for f in &em.functions {
            let lowered = mir.functions.iter().find(|func| func.name == f.name)
                .ok_or_else(|| format!("missing lowered export `{}`", f.name))?;
            if lowered.param_locals().len() != f.params.len() {
                return Err(format!("parameter count mismatch for export `{}`", f.name).into());
            }
            let parameters: Vec<_> = lowered.param_locals().iter().zip(&f.params).map(|(p, abi)| match &p.ty {
                MirType::Ref { mutable: true, .. } => slime_interop::Passing::MutRef,
                MirType::Ref { .. } => slime_interop::Passing::ReadRef,
                ty if matches!(req.target, BuildTarget::Web | BuildTarget::WebWorklet)
                    && !matches!(abi.ty, slime_interop::AbiType::Handle(_))
                    && slime_llvm::emit::uses_byval(&mir, ty, Target::Wasm32) => slime_interop::Passing::IndirectValue,
                _ => slime_interop::Passing::Value,
            }).collect();
            modes.insert(f.name.as_str(), parameters);
            if f.export_symbol != f.name {
                export_aliases.push((f.name.clone(), f.export_symbol.clone()));
            } else {
                wasm_exports.push(f.name.clone());
            }
        }
        // Validate audio `@no_alloc` proofs and extract ABI contract before `handles::bind`
        // renames original MIR functions into `__slime_take_*` wrappers.
        if matches!(req.target, BuildTarget::WebWorklet | BuildTarget::Clap) {
            let abi_target = if req.target == BuildTarget::WebWorklet {
                slime_interop::TargetAbi::WASM32
            } else {
                slime_interop::TargetAbi::NATIVE64
            };
            audio_contract = Some(
                slime_interop::extract_audio_contract(em, &mir, abi_target)
                    .map_err(|e| format!("audio cartridge validation failed:\n{e}"))?,
            );
        }
        if req.lib
            || matches!(
                req.target,
                BuildTarget::Clap
                    | BuildTarget::C
                    | BuildTarget::Swift
                    | BuildTarget::Rust
                    | BuildTarget::WindowsX86_64Msvc
            )
        {
            let native = !matches!(req.target, BuildTarget::Web | BuildTarget::WebWorklet);
            c_entries = crate::handles::bind(
                &mut mir, em, &mut wasm_exports, &mut export_aliases,
                native.then_some(effective_triple),
            )?;
        }
    } else if matches!(req.target, BuildTarget::Web | BuildTarget::WebWorklet) {
        for f in &mir.functions {
            if f.gpu_stage.is_none()
                && f.needs.is_empty()
                && f.intrinsic.is_none()
                && f.extern_c.is_none()
                && !f.name.starts_with("__test_")
                && (f.is_pub || !f.name.starts_with("__"))
            {
                wasm_exports.push(f.name.clone());
            }
        }
    }

    let passing = |name: &str, index: usize| modes[name][index];

    // Never collide with exports generated by AppAdapterSpec.
    if let Some(ref ad) = app_adapter {
        let owned: std::collections::BTreeSet<String> = ad.exported_symbols().into_iter().collect();
        export_aliases.retain(|(_, sym)| !owned.contains(sym));
        wasm_exports.retain(|sym| !owned.contains(sym));
    }

    let mut budget = interop_opt
        .as_ref()
        .map(|em| em.budget.clone())
        .unwrap_or_default();
    if let Some(b) = req.budget_kb {
        budget.max_binary_kb = Some(b);
    } else if budget.max_binary_kb.is_none() && req.budget_bytes.is_none() {
        budget.max_binary_kb = mir.budget_binary_kb.map(f64::from);
    }
    if let Some(g) = req.gzip_budget_kb {
        budget.max_gzip_kb = Some(g);
    }

    let shader_options = CompileOptions {
        spv_adjust_coordinate_space: req.spirv_y_up,
        spv_combined_samplers: req.spirv_combined_samplers,
        ..CompileOptions::default()
    };
    let mut shaders = if req.emit_shaders
        || req.emit_compute
        || req.bundle_html
        || matches!(
            req.target,
            BuildTarget::Web
                | BuildTarget::C
                | BuildTarget::Swift
                | BuildTarget::Rust
                | BuildTarget::WindowsX86_64Msvc
        )
    {
        if let Some(src) = &source {
            try_compile_shaders(req.file, src, &shader_options, req.json)?
        } else {
            package_gpu.as_ref().map(|gpu| {
                compile_gpu_module(gpu, &BackendLimits::default(), &shader_options)
                    .map_err(|e| CompileError::Diagnostics(render_mapped_diags(&sources, &[slime_lower::gpu_diagnostic(e, None)], req.json)))
            }).transpose()?
        }
    } else {
        None
    };

    if req.emit_glsl_es {
        let bundle = shaders.as_mut().ok_or("--emit-glsl-es requires a vertex or fragment shader")?;
        let entries = bundle.emit_glsl_es(&stem)
            .map_err(|e| CompileError::Diagnostics(render_mapped_diags(&sources, &[slime_lower::gpu_diagnostic(e, None)], req.json)))?;
        for shader in entries {
            let path = out_dir.join(&shader.file);
            fs::write(&path, shader.source)
                .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
            artifacts.push(path.display().to_string());
        }
    }

    let mut wgsl_path: Option<PathBuf> = None;
    let mut manifest_path: Option<PathBuf> = None;
    if let Some(ref bundle) = shaders {
        let mp = out_dir.join(format!("{stem}.manifest.json"));
        fs::write(&mp, bundle.manifest.to_json())
            .map_err(|e| format!("failed to write {}: {e}", mp.display()))?;
        artifacts.push(mp.display().to_string());
        manifest_path = Some(mp);

        if req.emit_shaders || req.bundle_html || matches!(req.target, BuildTarget::Web | BuildTarget::Rust) {
            let wp = out_dir.join(format!("{stem}.wgsl"));
            fs::write(&wp, &bundle.shaders.wgsl)
                .map_err(|e| format!("failed to write {}: {e}", wp.display()))?;
            artifacts.push(wp.display().to_string());
            wgsl_path = Some(wp);
        }
        if req.emit_shaders || req.target == BuildTarget::Swift {
            let msl = out_dir.join(format!("{stem}.msl"));
            fs::write(&msl, &bundle.shaders.msl)
                .map_err(|e| format!("failed to write {}: {e}", msl.display()))?;
            artifacts.push(msl.display().to_string());
        }
        if req.emit_shaders
            || matches!(req.target, BuildTarget::C | BuildTarget::WindowsX86_64Msvc)
        {
            let hlsl = out_dir.join(format!("{stem}.hlsl"));
            fs::write(&hlsl, &bundle.shaders.hlsl)
                .map_err(|e| format!("failed to write {}: {e}", hlsl.display()))?;
            artifacts.push(hlsl.display().to_string());
        }
        if req.emit_shaders {
            let spv = out_dir.join(format!("{stem}.spv"));
            fs::write(&spv, bundle.shaders.spirv_bytes())
                .map_err(|e| format!("failed to write {}: {e}", spv.display()))?;
            artifacts.push(spv.display().to_string());
        }
    }

    let mir_profile = if req.release {
        slime_mir::BuildProfile::Release
    } else {
        slime_mir::BuildProfile::Dev
    };

    // Write generated AppDescriptor JSON when an app adapter is active.
    let descriptor_path = if let Some(ref ad) = app_adapter {
        let desc_json = adapter_descriptor_json(&stem, profile, ad, shaders.as_ref());
        let dp = out_dir.join(format!("{stem}.descriptor.json"));
        fs::write(&dp, desc_json)
            .map_err(|e| format!("failed to write {}: {e}", dp.display()))?;
        artifacts.push(dp.display().to_string());
        Some(dp)
    } else {
        None
    };

    // Keep MIR unused warnings quiet for mut.
    let _ = &mut mir;

    let units = (req.target == BuildTarget::Native
        && !req.lib
        && !req.window
        && !req.pgo_generate
        && req.codegen_units != Some(1))
        .then(|| crate::native_reuse::Units::new(&req, &mir, default_triple.contains("windows")));
    let mut reuse_slot = None;
    let mut reused = false;
    let mut reused_ir = None;
    let mut c_header_sha256 = None;
    let mut debug_bytes = 0u64;
    let mut record_linked = false;
    let profile_name = if req.debug && !req.release { "debug" } else { profile.as_str() };
    let opt = req.opt.unwrap_or(match (req.target, req.window, req.release, req.debug) {
        (_, _, false, true) => OptLevel::O0,
        (BuildTarget::Web, _, _, _) | (BuildTarget::Native, true, true, _) => OptLevel::Oz,
        _ => OptLevel::O3,
    });
    let mut wasm_backend = crate::native_reuse::WasmBackend::new(
        publication.as_ref().filter(|_| is_web && req.reuse), &stem,
    );
    let simd128 = req.simd128.unwrap_or(is_web && req.release && opt == OptLevel::O3);
    let (pgo_mode, pgo_sha256, pgo_c_profile) = if req.pgo_generate {
        (slime_llvm::profile::PgoMode::Generate, None, None)
    } else if let Some(pgo_path) = req.pgo_use {
        let raw = fs::read(pgo_path)
            .map_err(|e| format!("failed to read PGO profile `{pgo_path}`: {e}"))?;
        let prof_bytes = if raw.starts_with(slime_replay::SLMRNG01_MAGIC) {
            let rec = slime_replay::recover_ring(&raw)
                .map_err(|e| format!("failed to recover SLMRNG01 ring `{pgo_path}`: {e}"))?;
            if !rec.complete || rec.corrupt_tail_bytes > 0 {
                return Err(format!(
                    "incomplete or corrupted SLMRNG01 ring `{pgo_path}` (complete={}, corrupt_tail_bytes={}); refusing PGO profile",
                    rec.complete, rec.corrupt_tail_bytes
                ).into());
            }
            rec.to_request_archive()
                .encode()
                .map_err(|e| format!("failed to encode recovered ring `{pgo_path}`: {e}"))?
        } else {
            raw
        };
        let prof = slime_llvm::profile::parse_profile_or_recording(
            &prof_bytes,
            effective_triple,
            env!("CARGO_PKG_VERSION"),
        )
        .map_err(|e| format!("invalid PGO profile `{pgo_path}`: {e}"))?;
        slime_llvm::profile::validate_profile_for_target(&prof, effective_triple)
            .map_err(|e| format!("incompatible PGO profile `{pgo_path}`: {e}"))?;
        let sha = prof.identity().sha256;
        let sibling_profdata = PathBuf::from(format!("{pgo_path}.profdata"));
        let c_prof = sibling_profdata.is_file().then_some(sibling_profdata);
        (slime_llvm::profile::PgoMode::Use(prof), Some(sha), c_prof)
    } else {
        (slime_llvm::profile::PgoMode::Off, None, None)
    };
    let is_cross_target = slime_llvm::driver::is_cross_triple(effective_triple);
    let mut resolved_cpu_info: Option<slime_llvm::ResolvedCpu> = None;
    let mut costs = crate::specializations::BuildCosts::default();
    let compute = req.emit_compute.then(|| {
        crate::compute::prepare(shaders.as_ref(), &mir, &mut wasm_exports, &export_aliases, req.simd128 == Some(true), !is_web)
    }).transpose()?;
    let native_header = || -> Result<String, String> {
        let mut hdr = if let Some(ref em) = interop_opt {
            let mut header_options = CEmitOptions::default();
            if let Some(desc) = slime_llvm::lookup_target(effective_triple) {
                header_options.target.ptr_bytes = usize::from(desc.usize_rule.pointer_size_bytes);
            }
            emit_slime_c_header(em, &header_options, passing, |name| {
                mir.structs.iter().find(|s| s.name == name).map(|s| {
                    slime_llvm::emit::llvm_type_size_align(&mir, &MirType::Struct(s.id), Target::Native)
                })
            }).map_err(|e| e.to_string())?
        } else {
            String::new()
        };
        if let Some(ref compute) = compute {
            let resolved =
                slime_llvm::resolve_target_cpu(Target::Native, req.target_cpu, effective_triple, simd128);
            let widths = resolved.legal_vector_widths_bits(effective_triple);
            compute.append_native_header(&mut hdr, &widths);
        }
        Ok(hdr)
    };
    let trap_sources = if req.debug && !req.release {
        None
    } else {
        Some(crate::native_output::provenance::sanitize_trap_sources(
            &sources,
            pkg_dir_opt.as_deref(),
        ))
    };
    let mut emit_build = |options: &CodegenOptions| {
        let batches = compute.as_ref().map_or(&[][..], |c| c.batches.as_slice());
        let mut emitted = slime_llvm::emit::emit_module_with_build_sources(
            &mir,
            options,
            req.debug.then_some(&sources),
            batches,
            req.fault_inject,
            req.record.then_some(&sources),
            Some(trap_sources.as_ref().unwrap_or(&sources)),
        )
            .map_err(|error| error.to_string())?;
        // Multi-slice cartridges emit the primary object first. A secondary
        // target must not change the CPU reported for the primary artifact.
        if (req.json || req.reuse) && resolved_cpu_info.is_none() {
            resolved_cpu_info = Some(emitted.resolved_cpu.clone());
        }
        costs.emission = std::mem::take(&mut emitted.specializations);
        Ok::<_, String>(emitted)
    };
    let primary_path = match (req.target, req.lib, req.window) {
        (BuildTarget::Web, _, _) => {
            let opts = CodegenOptions {
                target: Target::Wasm32,
                simd128,
                opt_level: opt,
                strip_wasm: !req.debug,
                host_allocator: req.host_allocator,
                profile: mir_profile,
                wasm_exports,
                export_aliases,
                app_adapter: app_adapter.clone(),
                ..CodegenOptions::default()
            };
            let emitted = emit_build(&opts)?;
            if req.emit_llvm {
                let ll = out_dir.join(format!("{stem}.ll"));
                fs::write(&ll, &emitted.llvm_ir)
                    .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
                artifacts.push(ll.display().to_string());
            }
            let wasm_out = out_dir.join(format!("{stem}.wasm"));
            let symbols = wasm_backend.compile(&emitted.llvm_ir, &wasm_out, &opts)?;
            if req.json && !mir.specializations.is_empty() {
                costs.wasm.extend(symbols.iter().map(|s| (s.name.clone(), s.bytes)));
            }
            if req.debug {
                debug_bytes = crate::debugging::web_map(&wasm_out, &mut artifacts, (!req.release).then_some(&sources))?;
            }
            artifacts.push(wasm_out.display().to_string());
            if let Some(ref compute) = compute {
                compute.write(&out_dir, &stem, req.release && !req.debug, &mut artifacts)?;
            }
            let sidecar = slime_db::costs::write_wasm_symbols(
                &wasm_out,
                symbols.iter().map(|s| (s.offset, s.bytes, s.name.as_str())),
            ).map_err(|e| format!("cannot write Wasm symbol map: {e}"))?;
            artifacts.push(sidecar.display().to_string());

            if req.lib {
                if let Some(ref em) = interop_opt {
                    // Pin the matching JS runtime and share it between libraries in one
                    // directory, even if different compiler versions build into it.
                    let host = crate::runtime_helper::gunzip_bytes(
                        crate::runtime_helper::embeds::SLIME_HOST_MJS_GZ,
                    );
                    let host_file = format!("slime_host.{}.mjs", slime_pkg::sha256_hex(&host));
                    let host_path = out_dir.join(&host_file);
                    let ts_opts = TsEmitOptions {
                        host_import_path: format!("./{host_file}"),
                        ..TsEmitOptions::default()
                    };
                    let dts = emit_ts_declarations(em, &ts_opts).map_err(|e| e.to_string())?;
                    let mjs = emit_slime_mjs_wrapper(em, &ts_opts, passing, |name| {
                        mir.structs.iter().find(|s| s.name == name).map(|s| {
                            slime_llvm::emit::llvm_type_size_align(&mir, &MirType::Struct(s.id), Target::Wasm32)
                        })
                    }).map_err(|e| e.to_string())?;

                    let mjs_path = out_dir.join(format!("{stem}.mjs"));
                    fs::write(&host_path, host)
                        .map_err(|e| format!("failed to write {}: {e}", host_path.display()))?;
                    artifacts.push(host_path.display().to_string());
                    // NodeNext resolves explicit .mjs imports via .d.mts. Keep the
                    // .d.ts entry point for projects using extensionless resolution.
                    for ext in ["d.ts", "d.mts"] {
                        let path = out_dir.join(format!("{stem}.{ext}"));
                        fs::write(&path, &dts)
                            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
                        artifacts.push(path.display().to_string());
                    }
                    fs::write(&mjs_path, mjs)
                        .map_err(|e| format!("failed to write {}: {e}", mjs_path.display()))?;
                    artifacts.push(mjs_path.display().to_string());
                }
            }

            if req.bundle_html {
                let bundler = find_repo_bundler()
                    .ok_or_else(|| {
                        "could not locate `<sdk>/share/slime/tools/bundle_web.mjs`. Re-extract the matching Slime SDK archive (keeping `bin/` and `share/slime/` together), or build without `--bundle-html`.".to_owned()
                    })?;
                let html_out = out_dir.join(format!("{stem}.html"));
                let mut cmd = ProcessCommand::new("node");
                cmd.arg(bundler)
                    .arg("--wasm")
                    .arg(&wasm_out)
                    .arg("--bundle-html")
                    .arg(&html_out)
                    .arg("--title")
                    .arg(&stem)
                    .arg(if req.release { "--release" } else { "--dev" });
                if let Some(ref wp) = wgsl_path {
                    cmd.arg("--wgsl").arg(wp);
                }
                if let Some(ref mp) = manifest_path {
                    cmd.arg("--manifest").arg(mp);
                }
                if let Some(ref dp) = descriptor_path {
                    cmd.arg("--descriptor").arg(dp);
                }
                if let Some(bb) = req.budget_bytes {
                    cmd.arg("--budget-bytes").arg(bb.to_string());
                }
                let status = cmd
                    .output()
                    .map_err(|e| format!("failed to run tools/bundle_web.mjs: {e}"))?;
                if !status.status.success() {
                    return Err(format!(
                        "bundle_web.mjs failed:\n{}",
                        String::from_utf8_lossy(&status.stderr)
                    ).into());
                }
                artifacts.push(html_out.display().to_string());
            }
            wasm_out
        }
        (BuildTarget::WebWorklet, _, _) => {
            build_web_worklet_cartridge(
                &stem,
                &out_dir,
                interop_opt.as_ref(),
                audio_contract.as_ref(),
                passing,
                opt,
                mir_profile,
                wasm_exports,
                export_aliases,
                simd128,
                req.debug,
                req.emit_llvm,
                &mut wasm_backend,
                &mut emit_build,
                &mut artifacts,
            )?
        }
        (BuildTarget::Clap, _, _) => {
            let rt_dir = find_repo_runtime_dir()
                .ok_or_else(|| {
                    "could not locate `<sdk>/share/slime/runtime/slime-rt-clap/slime_clap_shim.c`. Re-extract the matching Slime SDK archive with the `clap` runtime feature (keeping `bin/` and `share/slime/` together).".to_owned()
                })?;
            export_aliases.extend(wasm_exports.into_iter().map(|name| (name.clone(), name)));
            build_clap_cartridge(
                &stem,
                &out_dir,
                &rt_dir,
                &mir,
                interop_opt.as_ref(),
                audio_contract.as_ref(),
                passing,
                &c_entries,
                opt,
                req.target_cpu,
                mir_profile,
                export_aliases,
                req.emit_llvm,
                &mut emit_build,
                &mut artifacts,
            )?
        }
        (BuildTarget::Swift, _, _) => {
            export_aliases.extend(wasm_exports.into_iter().map(|name| (name.clone(), name)));
            build_swift_cartridge(
                &stem,
                &out_dir,
                &mir,
                interop_opt.as_ref(),
                passing,
                &c_entries,
                opt,
                req.target_cpu,
                mir_profile,
                export_aliases,
                req.emit_llvm,
                shaders.as_ref(),
                &mut emit_build,
                &mut artifacts,
            )?
        }
        (BuildTarget::WindowsX86_64Msvc, true, _) => {
            export_aliases.extend(wasm_exports.into_iter().map(|name| (name.clone(), name)));
            build_windows_msvc_cartridge(
                &stem,
                &out_dir,
                &native_header()?,
                simd128,
                &c_entries,
                opt,
                req.target_cpu,
                mir_profile,
                export_aliases,
                req.emit_llvm,
                &mut emit_build,
                &mut artifacts,
            )?
        }
        (BuildTarget::C | BuildTarget::Rust, _, _) | (BuildTarget::Native, true, _) => {
            // An explicit root list overrides implicit public roots. Include
            // ordinary names even when only one export requests a custom name.
            export_aliases.extend(wasm_exports.into_iter().map(|name| (name.clone(), name)));
            let opts = CodegenOptions {
                target: Target::Native,
                target_cpu: req.target_cpu,
                opt_level: opt,
                profile: mir_profile,
                native_triple: effective_triple.to_owned(),
                export_aliases,
                simd128,
                ..CodegenOptions::default()
            };
            let hdr = native_header()?;
            let adapter_source = if !hdr.is_empty() {
                let hdr_path = out_dir.join(format!("{stem}.h"));
                fs::write(&hdr_path, &hdr)
                    .map_err(|e| format!("failed to write {}: {e}", hdr_path.display()))?;
                if req.json {
                    c_header_sha256 = Some(slime_pkg::sha256_hex(hdr.as_bytes()));
                }
                artifacts.push(hdr_path.display().to_string());
                (!c_entries.is_empty()).then(|| format!("{hdr}\n{c_entries}"))
            } else {
                None
            };
            if let (BuildTarget::Rust, Some(em)) = (req.target, &interop_opt) {
                stage_rust_wrapper(&stem, &out_dir, &mir, em, passing, &mut artifacts)?;
            }
            let output = publication.as_ref().expect("native library has staging directory");
            output.check_library_destination(&stem, &artifacts)
                .map_err(|e| format!("cannot publish native library: {e}"))?;
            if req.reuse {
                reuse_slot = crate::native_reuse::Slot::new(output, &req, &opts, &mir,
                    &artifacts, &c_entries, &stem).ok();
            }
            let lookup = |slot: &crate::native_reuse::Slot| {
                if let Some((path, lock)) = &pending_lock {
                    let meta = path.symlink_metadata().ok()?;
                    if !meta.is_file() || meta.permissions().readonly() || fs::read_to_string(path).ok()? != lock.to_toml() {
                        return None;
                    }
                }
                slot.lookup(output.root(), &stem)
            };
            if let Some(hit) = reuse_slot.as_ref().and_then(lookup) {
                reused = true;
                resolved_cpu_info = Some(hit.cpu);
                costs.emission = hit.emission;
                artifacts = hit.paths;
                output.root().join(format!("lib{stem}.o"))
            } else {
                let emitted = emit_build(&opts)?;
                let mut lib_ir = if slime_llvm::freestanding::is_device(&opts) {
                    emitted.llvm_ir
                } else {
                    rewrite_weak_trap_ir(&emitted.llvm_ir)
                };
                if let Some(source) = adapter_source {
                    lib_ir = slime_llvm::driver::link_c_entries_for_cpu(
                        &lib_ir,
                        &source,
                        opts.target_cpu,
                        &opts.native_triple,
                    ).map_err(|e| e.to_string())?;
                }
                if let Some(slot) = &mut reuse_slot {
                    slot.bind_ir(&lib_ir);
                }
                if let Some(hit) = reuse_slot.as_ref().and_then(lookup) {
                    // The source changed. Keep this emission's CPU and costs,
                    // and promote the checked MIR for the next exact lookup.
                    reused = true;
                    reused_ir = Some(hit.receipt);
                    artifacts = hit.paths;
                    output.root().join(format!("lib{stem}.o"))
                } else {
                    let ll = out_dir.join(format!("{stem}.ll"));
                    fs::write(&ll, &lib_ir)
                        .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
                    let obj_out = out_dir.join(format!("lib{stem}.o"));
                    let mut clang_cmd = slime_llvm::compiler::command("clang")?;
                    clang_cmd
                        .envs(slime_llvm::targets::sanitize_env_for_repro())
                        .args(slime_llvm::targets::repro_c_flags(&out_dir, req.debug));
                    if is_cross_target {
                        clang_cmd.args(["-target", &opts.native_triple]);
                    }
                    if let Some(flag) = opts.target_cpu.clang_flag(&opts.native_triple) {
                        clang_cmd.arg(flag);
                    }
                    // Clang's MSVC-compatible incremental linking mode stamps
                    // COFF objects with the wall clock, even under SOURCE_DATE_EPOCH.
                    // Use the same object policy for every member of the archive.
                    let object_flags: &[&str] = if slime_llvm::driver::is_windows_triple(&opts.native_triple) {
                        &["-mno-incremental-linker-compatible"]
                    } else {
                        &["-fPIC"]
                    };
                    let clang_result = clang_cmd
                        .args(object_flags)
                        .args([opts.opt_level.as_flag(), "-c", "-x", "ir"])
                        .arg(&ll)
                        .arg("-o")
                        .arg(&obj_out)
                        .output()
                        .map_err(|e| format!("failed to invoke clang: {e}"))?;
                    if !clang_result.status.success() {
                        return Err(format!(
                            "clang object build failed:\n{}",
                            String::from_utf8_lossy(&clang_result.stderr)
                        ).into());
                    }
                    if !req.emit_llvm {
                        let _ = fs::remove_file(&ll);
                    } else {
                        artifacts.push(ll.display().to_string());
                    }
                    artifacts.push(obj_out.display().to_string());

                    if req.release && req.debug {
                        debug_bytes = crate::debugging::split_object_symbols(output, &obj_out, &mut artifacts)?;
                    }
                    let cr_dir = out_dir.join(".slime_cr_tmp");
                    let _ = fs::create_dir_all(&cr_dir);
                    let cr_objs = slime_llvm::compile_cr_math_objects(
                        &cr_dir,
                        &lib_ir,
                        is_cross_target.then_some(opts.native_triple.as_str()),
                        object_flags,
                    )
                        .map_err(|e| {
                            let _ = fs::remove_dir_all(&cr_dir);
                            e.to_string()
                        })?;
                    let archive_out = out_dir.join(format!("lib{stem}.a"));
                    let archiver = crate::native_output::archiver(&opts.native_triple);
                    let ar_out = crate::native_output::archive(&archive_out, &obj_out, &cr_objs, archiver)
                        .map_err(|e| format!("failed to invoke `{archiver}`: {e}"))?;
                    let _ = fs::remove_dir_all(&cr_dir);
                    if !ar_out.status.success() {
                        return Err(format!(
                            "`{archiver}` failed:\n{}",
                            String::from_utf8_lossy(&ar_out.stderr)
                        ).into());
                    }
                    artifacts.push(archive_out.display().to_string());

                    obj_out
                }
            }
        }
        (BuildTarget::Native, false, true) => {
            let ad = app_adapter.clone().ok_or_else(|| {
                "`--target native --window` requires `@export(\"slime_app_init\")` and `@export(\"slime_app_step\")`".to_owned()
            })?;
            let rt_dir = find_repo_runtime_dir()
                .ok_or_else(|| {
                    "could not locate `<sdk>/share/slime/runtime/slime-rt-native/slime_native_host.c`. Re-extract the matching Slime SDK archive with the `desktop` runtime feature (keeping `bin/` and `share/slime/` together).".to_owned()
                })?;
            let has_obs = ad
                .observers
                .iter()
                .any(|o| o.export_name == "slime_app_ship_x")
                && ad
                    .observers
                    .iter()
                    .any(|o| o.export_name == "slime_app_ship_y")
                && ad
                    .observers
                    .iter()
                    .any(|o| o.export_name == "slime_app_ship_angle")
                && ad
                    .observers
                    .iter()
                    .any(|o| o.export_name == "slime_app_score");

            let opts = CodegenOptions {
                target: Target::Native,
                target_cpu: req.target_cpu,
                opt_level: opt,
                profile: mir_profile,
                export_aliases,
                app_adapter: Some(ad),
                ..CodegenOptions::default()
            };
            let emitted = emit_build(&opts)?;
            let lib_ir = {
                let mut out_ir = String::with_capacity(emitted.llvm_ir.len() + 128);
                let mut replaced = false;
                for line in emitted.llvm_ir.lines() {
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
            };
            let ll = out_dir.join(format!("{stem}.ll"));
            fs::write(&ll, &lib_ir)
                .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
            let bin_out = out_dir.join(if cfg!(target_os = "windows") {
                format!("{stem}.exe")
            } else {
                stem.clone()
            });

                    let mut cmd = slime_llvm::compiler::command("clang")?;
            cmd.envs(slime_llvm::targets::sanitize_env_for_repro())
                .args(slime_llvm::targets::repro_c_flags(&out_dir, req.debug));
            if req.debug { cmd.arg("-g"); }
            if let Some(flag) = opts.target_cpu.clang_flag(&opts.native_triple) {
                cmd.arg(flag);
            }
            cmd.arg(if req.release || req.opt.is_some() || req.debug { opt.as_flag() } else { "-O2" })
                .args(["-ffunction-sections", "-fdata-sections"])
                .arg(format!("-I{}", rt_dir.join("slime-rt-native").display()));
            if has_obs {
                cmd.arg("-DSLIME_APP_HAS_OBSERVERS");
            }
            let cr_dir = out_dir.join(".slime_cr_tmp");
            let _ = fs::create_dir_all(&cr_dir);
            let cr_objs = slime_llvm::compile_cr_math_objects(&cr_dir, &lib_ir, None, &[])
                .map_err(|e| {
                    let _ = fs::remove_dir_all(&cr_dir);
                    e.to_string()
                })?;
            cmd.args(["-x", "ir"]).arg(&ll);
            if !cr_objs.is_empty() {
                cmd.args(["-x", "none"]);
                for cr in &cr_objs {
                    cmd.arg(cr);
                }
            }
            cmd.args(["-x", "c"])
                .arg(rt_dir.join("slime-rt-c/slime_rt.c"))
                .arg(rt_dir.join("slime-rt-native/slime_native_host.c"))
                .arg(rt_dir.join("slime-rt-native/slime_app_x11_main.c"));
            cmd.arg(format!("-I{}", rt_dir.join("slime-rt-desktop").display()))
                .arg("-DSLIME_HAS_A11Y");
            if cfg!(target_os = "macos") {
                cmd.arg("-DSLIME_HAS_MACOS_MENU");
            }
            cmd.arg(rt_dir.join("slime-rt-desktop/slime_desktop_v1.c"))
                .arg(rt_dir.join("slime-rt-desktop/slime_window_sdl.c"))
                .arg(rt_dir.join("slime-rt-desktop/slime_a11y_v1.c"));
            if cfg!(target_os = "macos") {
                cmd.args(["-x", "objective-c", "-fobjc-arc"])
                    .arg(rt_dir.join("slime-rt-desktop/slime_menu_macos.m"))
                    .args(["-x", "none"]);
            }
            let mut windows_sdl_bundle = None;
            if cfg!(target_os = "windows") {
                let root = std::env::var_os("SLIME_WINDOWS_SDL3_DIR")
                    .map(PathBuf::from)
                    .ok_or("native --window build requires SLIME_WINDOWS_SDL3_DIR pointing to the SDL3 MSVC development kit")?;
                let include = root.join("include/SDL3/SDL.h");
                let library = root.join("lib/x64/SDL3.lib");
                let dll = root.join("lib/x64/SDL3.dll");
                let license = root.join("LICENSE.txt");
                for required in [&include, &library, &dll, &license] {
                    if !required.is_file() {
                        return Err(format!(
                            "SDL3 MSVC development kit is missing {}",
                            required.display()
                        ).into());
                    }
                }
                cmd.arg("-DSLIME_HAS_SDL3")
                    .arg(format!("-I{}", root.join("include").display()))
                    .args(["-x", "none"])
                    .arg(&library);
                windows_sdl_bundle = Some((dll, license));
            } else {
                let mut pc = ProcessCommand::new("pkg-config");
                let mut pc_ttf = ProcessCommand::new("pkg-config");
                if std::env::var_os("PKG_CONFIG_PATH").is_none() {
                    let extra = if cfg!(target_os = "macos") {
                        let parts = [
                            "/opt/homebrew/lib/pkgconfig",
                            "/opt/homebrew/opt/sdl3/lib/pkgconfig",
                            "/opt/homebrew/opt/sdl3_ttf/lib/pkgconfig",
                        ];
                        let found: Vec<&str> = parts
                            .into_iter()
                            .filter(|p| Path::new(p).is_dir())
                            .collect();
                        if found.is_empty() { None } else { Some(found.join(":")) }
                    } else if Path::new("/opt/slime-desktop/prefix/lib/pkgconfig").is_dir() {
                        Some("/opt/slime-desktop/prefix/lib/pkgconfig".to_owned())
                    } else {
                        None
                    };
                    if let Some(p) = extra {
                        pc.env("PKG_CONFIG_PATH", &p);
                        pc_ttf.env("PKG_CONFIG_PATH", &p);
                    }
                }
                let (pc_out, has_ttf) = match pc_ttf.args(["--cflags", "--libs", "sdl3", "sdl3-ttf"]).output() {
                    Ok(o) if o.status.success() => (Ok(o), true),
                    _ => (pc.args(["--cflags", "--libs", "sdl3"]).output(), false),
                };
                match pc_out {
                    Ok(o) if o.status.success() => {
                        cmd.arg("-DSLIME_HAS_SDL3");
                        if has_ttf {
                            cmd.arg("-DSLIME_HAS_SDL3_TTF");
                        }
                        let pc_stdout = String::from_utf8_lossy(&o.stdout);
                        let mut rpaths = Vec::new();
                        for tok in pc_stdout.split_whitespace() {
                            cmd.arg(tok);
                            if let Some(dir) = tok.strip_prefix("-L") {
                                if Path::new(dir).is_absolute() && !rpaths.contains(&dir) {
                                    rpaths.push(dir);
                                }
                            }
                        }
                        for dir in rpaths {
                            cmd.arg(format!("-Wl,-rpath,{dir}"));
                        }
                    }
                    _ => {
                        return Err(
                            "native --window build requires SDL3 (install libsdl3-dev / brew install sdl3 or set PKG_CONFIG_PATH)"
                                .to_owned()
                                .into(),
                        );
                    }
                }
            }
            let ak_candidates: Vec<(std::path::PathBuf, std::path::PathBuf)> = {
                let mut v = Vec::new();
                if let Some(dir) = std::env::var_os("SLIME_ACCESSKIT_DIR") {
                    let root = std::path::PathBuf::from(dir);
                    v.push((root.join("include"), root.join("lib")));
                    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                        v.push((root.join("include"), root.join("lib/macos/arm64/static")));
                    }
                }
                if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                    if let Some(home) = std::env::var_os("HOME") {
                        let root = std::path::PathBuf::from(home).join(".cache/slime-desktop/accesskit-c-0.24.0");
                        v.push((root.join("include"), root.join("lib/macos/arm64/static")));
                    }
                }
                v.push((
                    std::path::PathBuf::from("/opt/slime-desktop/prefix/include"),
                    std::path::PathBuf::from("/opt/slime-desktop/prefix/lib"),
                ));
                v
            };
            if let Some((ak_inc, ak_lib)) = ak_candidates.into_iter().find(|(inc, lib)| {
                inc.join("accesskit.h").is_file()
                    && (lib.join("libaccesskit.a").is_file() || lib.join("libaccesskit.so").is_file())
            }) {
                cmd.arg("-DSLIME_HAS_ACCESSKIT")
                    .arg(format!("-I{}", ak_inc.display()));
                if cfg!(target_os = "macos") && ak_lib.join("libaccesskit.a").is_file() {
                    cmd.arg(ak_lib.join("libaccesskit.a"));
                } else {
                    cmd.arg(format!("-L{}", ak_lib.display()))
                        .arg(format!("-Wl,-rpath,{}", ak_lib.display()))
                        .arg("-laccesskit");
                }
            }
            // `slime_desktop_v1.c` and `slime_app_x11_main.c` call `<math.h>` (floorf/ceilf/fabsf/sin/cos).
            if cfg!(target_os = "macos") {
                cmd.args([
                    "-framework", "AppKit",
                    "-framework", "Foundation",
                    "-framework", "CoreGraphics",
                    "-lm", "-pthread",
                    "-Wl,-dead_strip",
                ]);
            } else if cfg!(target_os = "windows") {
                cmd.args(["-Wl,/OPT:REF", "-ladvapi32"]);
            } else {
                cmd.args(["-lm", "-pthread", "-Wl,--gc-sections"]);
            }
            if req.link_mode.is_some() {
                if let Some(desc) = slime_llvm::lookup_target(&opts.native_triple) {
                    cmd.args(slime_llvm::targets::repro_link_flags(
                        desc,
                        effective_link_mode,
                        req.release,
                        req.debug || req.no_strip,
                    ));
                }
            }
            let output = cmd.arg("-o").arg(&bin_out)
                .output()
                .map_err(|e| format!("failed to invoke clang for native window build: {e}"));
            let _ = fs::remove_dir_all(&cr_dir);
            let output = output?;
            if !output.status.success() {
                return Err(format!(
                    "native window build failed:\n{}",
                    String::from_utf8_lossy(&output.stderr)
                ).into());
            }
            if req.release && !req.debug && !(req.record && slime_llvm::driver::should_enable_recording(&emitted.llvm_ir, None)) && !req.no_strip {
                slime_llvm::driver::strip_native_binary(&bin_out, &opts.native_triple)
                    .map_err(|e| e.to_string())?;
            }
            if let Some((dll, license)) = windows_sdl_bundle {
                let bundled_dll = out_dir.join("SDL3.dll");
                let bundled_license = out_dir.join("SDL3.dll.LICENSE");
                fs::copy(&dll, &bundled_dll).map_err(|e| format!(
                    "failed to bundle {}: {e}", dll.display()
                ))?;
                fs::copy(&license, &bundled_license).map_err(|e| format!(
                    "failed to bundle {}: {e}", license.display()
                ))?;
                artifacts.push(bundled_dll.display().to_string());
                artifacts.push(bundled_license.display().to_string());
            }
            if !req.emit_llvm {
                let _ = fs::remove_file(&ll);
            } else {
                artifacts.push(ll.display().to_string());
            }
            artifacts.push(bin_out.display().to_string());
            bin_out
        }
        (BuildTarget::WindowsX86_64Msvc, false, true) => {
            return Err("--window requires --target native".to_owned().into());
        }
        (BuildTarget::Native | BuildTarget::WindowsX86_64Msvc, false, false) => {
            // The C shim calls the language entry point even when the
            // module also defines explicitly named foreign exports.
            if mir.func_by_name("main").is_some() {
                wasm_exports.push("main".to_owned());
            }
            let build_is_result_main = mir
                .func_by_name("main")
                .is_some_and(|f| f.param_count == 0 && slime_llvm::result_main::result_enum_id(&mir, &f.ret_ty).is_some());
            let opts = CodegenOptions {
                target: Target::Native,
                target_cpu: req.target_cpu,
                opt_level: opt,
                profile: mir_profile,
                native_triple: effective_triple.to_owned(),
                wasm_exports,
                export_aliases,
                app_adapter,
                result_main: build_is_result_main.then_some(false),
                pgo: pgo_mode.clone(),
                pgo_c_profile: pgo_c_profile.clone(),
                ..CodegenOptions::default()
            };
            let emitted = emit_build(&opts)?;
            let exe_name = if slime_llvm::driver::is_windows_triple(effective_triple) {
                format!("{stem}.exe")
            } else {
                stem.clone()
            };
            let bin_out = out_dir.join(&exe_name);

            let cli_main = pkg_dir_opt
                .as_ref()
                .map(|d| d.join("src/cli_main.c"))
                .filter(|p| p.is_file());

            if let Some(cli_main_path) = cli_main {
                let rt_dir = find_repo_runtime_dir()
                    .ok_or_else(|| {
                        "could not locate `<sdk>/share/slime/runtime/slime-rt-native/slime_streams.c`. Re-extract the matching Slime SDK archive (keeping `bin/` and `share/slime/` together).".to_owned()
                    })?;
                let mut lib_ir = String::with_capacity(emitted.llvm_ir.len() + 128);
                let mut replaced = false;
                for line in emitted.llvm_ir.lines() {
                    if !replaced && line.starts_with("declare void @__slime_trap(i32)") {
                        lib_ir.push_str(
                            "declare void @_exit(i32) noreturn nounwind\n\
                             define weak void @__slime_trap(i32 %code) noreturn nounwind {\n\
                             entry:\n\
                               call void @_exit(i32 %code)\n\
                               unreachable\n\
                             }\n",
                        );
                        replaced = true;
                    } else {
                        lib_ir.push_str(line);
                        lib_ir.push('\n');
                    }
                }
                let ir_final = if mir.func_by_name("main").is_some() {
                    rename_llvm_main(&lib_ir)
                } else {
                    lib_ir
                };
                let ll = out_dir.join(format!("{stem}.ll"));
                fs::write(&ll, &ir_final)
                    .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
                let mut cmd = slime_llvm::compiler::command("clang")?;
                cmd.envs(slime_llvm::targets::sanitize_env_for_repro())
                    .args(slime_llvm::targets::repro_c_flags(&out_dir, req.debug));
                if is_cross_target {
                    cmd.args(["-target", &opts.native_triple]);
                }
                if req.debug { cmd.arg("-g"); }
                if let Some(flag) = opts.target_cpu.clang_flag(&opts.native_triple) {
                    cmd.arg(flag);
                }
                let host_windows = slime_llvm::driver::is_windows_triple(&opts.native_triple);
                cmd.arg(if req.release || req.opt.is_some() || req.debug { opt.as_flag() } else { "-O2" });
                if host_windows {
                    cmd.args(["-D_CRT_SECURE_NO_WARNINGS", "-I"])
                        .arg(rt_dir.join("win32-compat"));
                } else {
                    cmd.args(["-ffunction-sections", "-fdata-sections", "-Wl,--gc-sections"]);
                }
                cmd.arg(format!("-I{}", rt_dir.join("slime-rt-native").display()))
                    .arg(format!("-I{}", rt_dir.join("slime-rt-c").display()));
                let cr_dir = out_dir.join(".slime_cr_tmp");
                let _ = fs::create_dir_all(&cr_dir);
                let cr_objs = slime_llvm::compile_cr_math_objects(
                    &cr_dir,
                    &ir_final,
                    is_cross_target.then_some(opts.native_triple.as_str()),
                    &[],
                )
                    .map_err(|e| {
                        let _ = fs::remove_dir_all(&cr_dir);
                        e.to_string()
                    })?;
                if let Some(units) = &units {
                    let objects = units.compile(&cmd, &ll, &cr_dir).map_err(|e| e.to_string())?;
                    cmd.args(["-x", "none"]).args(objects);
                } else {
                    cmd.args(["-x", "ir"]).arg(&ll);
                }
                if !cr_objs.is_empty() {
                    cmd.args(["-x", "none"]);
                    for cr in &cr_objs {
                        cmd.arg(cr);
                    }
                }
                cmd.args(["-x", "c"])
                    .arg(rt_dir.join("slime-rt-c/slime_rt.c"))
                    .arg(rt_dir.join("slime-rt-native/slime_streams.c"))
                    .arg(&cli_main_path);
                if host_windows {
                    cmd.args(["-lpsapi", "-lws2_32"]);
                } else {
                    let cli_main_src = fs::read_to_string(&cli_main_path).ok();
                    if slime_llvm::llvm_ir_needs_libm(&ir_final, &cr_objs, cli_main_src.as_deref()) {
                        cmd.arg("-lm");
                    }
                }
                if let Some(desc) = slime_llvm::lookup_target(&opts.native_triple) {
                    cmd.args(slime_llvm::targets::repro_link_flags(
                        desc,
                        effective_link_mode,
                        req.release,
                        req.debug || req.no_strip,
                    ));
                }
                for lib in &pkg_links {
                    cmd.arg(format!("-l{lib}"));
                }
                cmd.arg("-o").arg(&bin_out);
                let output = cmd
                    .output()
                    .map_err(|e| {
                        if !req.emit_llvm {
                            let _ = fs::remove_file(&ll);
                        }
                        format!("failed to invoke clang for CLI host build: {e}")
                    });
                let _ = fs::remove_dir_all(&cr_dir);
                let output = output?;
                if !output.status.success() {
                    if !req.emit_llvm {
                        let _ = fs::remove_file(&ll);
                    }
                    return Err(format!(
                        "native CLI host build failed:\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    ).into());
                }
                if req.release && !req.debug && !(req.record && slime_llvm::driver::should_enable_recording(&emitted.llvm_ir, None)) && !req.no_strip {
                    slime_llvm::driver::strip_native_binary(&bin_out, &opts.native_triple)
                        .map_err(|e| e.to_string())?;
                }
                if !req.emit_llvm {
                    let _ = fs::remove_file(&ll);
                } else {
                    artifacts.push(ll.display().to_string());
                }
            } else {
                if req.emit_llvm {
                    let ll = out_dir.join(format!("{stem}.ll"));
                    fs::write(&ll, &emitted.llvm_ir)
                        .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
                    artifacts.push(ll.display().to_string());
                }
                let (ir_for_link, harness) = if let Some(main_fn) = mir.func_by_name("main") {
                    if main_fn.param_count == 0 {
                        let ptys: Vec<MirType> = Vec::new();
                        let has_print = mir.functions.iter().any(|f| {
                            f.blocks.iter().any(|b| {
                                b.stmts
                                    .iter()
                                    .any(|s| matches!(s, slime_mir::Statement::Print { .. }))
                            })
                        });
                        if build_is_result_main {
                            (rename_llvm_main(&emitted.llvm_ir), build_result_main_harness(false))
                        } else {
                            (
                                rename_llvm_main(&emitted.llvm_ir),
                                build_native_harness(
                                    "__slime_user_main", &ptys, &main_fn.ret_ty, &[], has_print, false,
                                    main_fn.needs.contains("Stdio")
                                        && slime_llvm::driver::ir_referenced_symbols(&emitted.llvm_ir)
                                            .contains("slime_cap_process_write_bytes"),
                                )?,
                            )
                        }
                    } else if main_fn.ret_ty == MirType::I32
                        && main_fn.param_locals().iter().map(|p| &p.ty)
                            .eq([&MirType::I32, &MirType::U64])
                    {
                        if slime_llvm::driver::is_windows_triple(&opts.native_triple) {
                            // Windows text-mode stdio would rewrite newlines in
                            // printed and binary output; wrap the entry so the
                            // process switches stdout/stderr to binary first.
                            (rename_llvm_main(&emitted.llvm_ir), build_native_args_harness())
                        } else {
                            // On the native 64-bit ABI, argc and argv arrive in
                            // the same registers as Slime's (i32, usize).
                            (emitted.llvm_ir, String::new())
                        }
                    } else {
                        return Err(
                            "invalid `main` signature: expected `fn main()`, `fn main() -> T`, or `fn main(argc: i32, argv: usize) -> i32`"
                                .to_owned()
                                .into(),
                        );
                    }
                } else {
                    (emitted.llvm_ir, "int main(void) { return 0; }\n".to_owned())
                };
                let record_active =
                    req.record && slime_llvm::driver::should_enable_recording(&ir_for_link, Some(&harness));
                record_linked = record_active;
                let harness = inject_native_runtime_init(harness, &ir_for_link, req.record);
                let published = publication.as_ref().expect("native staging directory").root().join(&exe_name);
                let compiled = slime_llvm::driver::compile_native_with_link_mode(
                    &ir_for_link, &bin_out, &opts, Some(&harness), req.record, &pkg_links, &published,
                    units.as_ref().map(|u| u as &dyn NativeUnits),
                    effective_link_mode,
                ).map_err(|e| if pkg_links.is_empty() { e.to_string() } else { format!("native link failed:\n{e}") })?;
                if req.release
                    && !req.debug
                    && !record_active
                    && !req.no_strip
                    && !slime_llvm::driver::ir_referenced_symbols(&ir_for_link)
                        .contains("slime_cap_db_barrier")
                {
                    slime_llvm::driver::strip_native_binary(&bin_out, &opts.native_triple)
                        .map_err(|e| e.to_string())?;
                }
                if let Some(source) = compiled.debug_harness {
                    debug_bytes += source.metadata().map_err(|e| e.to_string())?.len();
                    artifacts.push(source.display().to_string());
                }
            }
            artifacts.push(bin_out.display().to_string());
            bin_out
        }
    };

    if req.debug
        && req.target == BuildTarget::Native
        && !req.lib
        && (req.release
            || cfg!(target_os = "macos")
            || (cfg!(target_os = "windows") && effective_triple.contains("msvc")))
    {
        let output = publication.as_ref().expect("native staging directory");
        debug_bytes += crate::debugging::split_symbols(output, &primary_path, &mut artifacts)?;
    }
    let mut size_rep = load_size_report_any(&primary_path)?;
    if let Some(output) = publication.as_ref().filter(|_| !reused) {
        size_rep.artifact = output.public_path(&primary_path).map_err(|e| e.to_string())?.display().to_string();
    }
    if size_rep.gzip_bytes.is_none() && req.gzip_budget_kb.is_none() {
        budget.max_gzip_kb = None;
    }
    let byte_budget = ByteBudget {
        max_binary_bytes: req.budget_bytes,
        max_gzip_bytes: req.gzip_budget_bytes,
        max_code_bytes: None,
    };
    let checks = SizeChecks::new(&size_rep, &budget, &byte_budget);
    let all_passed = checks.passed();
    if let Some(output) = &publication {
        if !native_library {
            output.publish_binary(&primary_path, &mut artifacts, pending_lock.as_ref())
                .map_err(|e| format!("cannot publish binary: {e}"))?;
            wasm_backend.commit();
        } else {
            let save = |receipt: &[u8]| {
                if let (Some(slot), Some(cpu)) = (&reuse_slot, &resolved_cpu_info) {
                    if let Err(e) = slot.save(output.path(), receipt, cpu, &costs.emission) {
                        eprintln!("warning: cannot save native reuse record: {e}");
                    }
                }
            };
            if let Some(receipt) = &reused_ir {
                save(receipt.as_bytes());
            } else if !reused {
                output.publish(&stem, &mut artifacts, pending_lock.as_ref(), save)
                    .map_err(|e| format!("cannot publish native library: {e}"))?;
            }
        }
        if let Some((path, _)) = pending_lock {
            if let Some(note) = pending_lock_note {
                eprintln!("{note}");
            }
            artifacts.insert(0, path.display().to_string());
        }
        if let Some(desc) = slime_llvm::lookup_target(prov_triple) {
            let compiler_digest = crate::native_output::provenance::COMPILER_CONTENT_SHA256;
            let graph_digest = if let Some(ref pkg_dir) = pkg_dir_opt {
                let graph_path = pkg_dir.join("slime.graph.json");
                if graph_path.is_file() {
                    let text = fs::read_to_string(&graph_path)
                        .map_err(|e| format!("failed to read {}: {e}", graph_path.display()))?;
                    let graph = crate::native_output::build_graph::WorkspaceGraph::from_json(&text)?;
                    Some(graph.graph_digest(compiler_digest)?)
                } else {
                    None
                }
            } else {
                None
            };
            let published_primary = PathBuf::from(&size_rep.artifact);
            if published_primary.is_file() {
                let payload = crate::native_output::provenance::UnsignedPayload::from_file(
                    &published_primary,
                )
                .map_err(|e| format!("cannot hash unsigned output: {e}"))?;
                let mut features: std::collections::BTreeSet<String> = resolved_cpu_info
                    .as_ref()
                    .map(|c| c.features.iter().cloned().collect())
                    .unwrap_or_default();
                for feat in req.features {
                    features.insert(format!("feature:{feat}"));
                }
                let link_mode = if native_library || is_web {
                    slime_llvm::LinkMode::Static
                } else {
                    effective_link_mode
                };
                let recipe = crate::native_output::provenance::RecipeInput {
                    compiler_digest: compiler_digest.to_owned(),
                    compiler_version: env!("CARGO_PKG_VERSION").to_owned(),
                    target: desc,
                    link_mode,
                    profile: profile_name.to_owned(),
                    opt_level: opt.as_flag().to_owned(),
                    target_cpu: req.target_cpu.as_str().to_owned(),
                    features,
                    source_tree_sha256: crate::native_output::provenance::source_tree_sha256(
                        &sources,
                        pkg_dir_opt.as_deref(),
                    ),
                };
                let sign_platform = match desc.os {
                    slime_llvm::targets::Os::Macos | slime_llvm::targets::Os::Ios => "macos",
                    slime_llvm::targets::Os::Windows => "windows",
                    _ => "none",
                };
                let prov = crate::native_output::provenance::BuildProvenance::new(
                    recipe,
                    graph_digest,
                    payload,
                    crate::native_output::provenance::SigningVariance::unsigned(
                        sign_platform,
                        "project-owner",
                        "unsigned payload; signing identity belongs to project owner",
                    ),
                );
                let home = std::env::var("HOME").unwrap_or_default();
                let cwd = std::env::current_dir()
                    .ok()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let mut forbid = Vec::new();
                if home.len() >= 4 {
                    forbid.push(home.as_str());
                }
                if cwd.len() >= 4 {
                    forbid.push(cwd.as_str());
                }
                crate::native_output::provenance::write_provenance(
                    &output.root().join(".slime-native"),
                    &stem,
                    &prov,
                    &forbid,
                )
                .map_err(|e| format!("cannot write build provenance: {e}"))?;
            }
        }
    }
    let exit_code = i32::from(!all_passed);
    if matches!(mode, BuildMode::Package) {
        return Ok((exit_code, PathBuf::from(size_rep.artifact)));
    }
    let reuse = if reused { "hit" } else if reuse_slot.is_some() { "miss" } else { "bypass" };
    if req.json {
        let reuse_json = if let Some(units) = units.as_ref().filter(|u| u.effective_count() > 1 || req.codegen_units.is_some()) {
            format!(r#","codegen_units":{},"reused_units":{}"#, units.effective_count(), units.hits())
        } else if req.reuse && is_web {
            format!(r#","wasm_reuse":"{}""#, wasm_backend.status)
        } else if req.reuse {
            let basis = match (reused, reused_ir.is_some()) {
                (true, true) => r#","native_reuse_basis":"llvm""#,
                (true, false) => r#","native_reuse_basis":"mir""#,
                _ => "",
            };
            format!(r#","native_reuse":"{reuse}"{basis}"#)
        } else { String::new() };
        let size_json = format_size_json_with_checks(&size_rep, &checks);
        let specializations = costs.json(&mir, &size_rep);
        let arts = artifacts
            .iter()
            .map(|a| format!("\"{}\"", json_escape(a)))
            .collect::<Vec<_>>()
            .join(",");
        let cpu_info = resolved_cpu_info.unwrap_or_else(|| {
            slime_llvm::resolve_target_cpu(
                if is_web { Target::Wasm32 } else { Target::Native },
                if is_web { slime_llvm::TargetCpu::Generic } else { req.target_cpu },
                if is_web { "wasm32-unknown-unknown" } else { effective_triple },
                simd128,
            )
        });
        let feat_json = cpu_info
            .features
            .iter()
            .map(|f| format!("\"{}\"", json_escape(f)))
            .collect::<Vec<_>>()
            .join(",");
        let record_json = if record_linked { ",\"record\":true" } else { "" };
        let pgo_json = if req.pgo_generate {
            ",\"pgo_mode\":\"generate\"".to_owned()
        } else if let Some(ref sha) = pgo_sha256 {
            format!(r#","pgo_mode":"use","pgo_sha256":"{sha}""#)
        } else {
            String::new()
        };
        let header_json = c_header_sha256.map_or_else(String::new, |digest| {
            format!(r#","c_header_sha256":"{digest}""#)
        });
        println!(
            "{{\"ok\":{all_passed},\"profile\":\"{}\",\"optimization\":\"{}\",\"target_cpu\":\"{}\",\"resolved_cpu\":\"{}\",\"target_features\":[{feat_json}],\"simd128\":{},\"host_allocator\":{}{record_json}{pgo_json}{reuse_json}{header_json},\"artifacts\":[{arts}],\"raw_bytes\":{},\"debug_bytes\":{debug_bytes},\"specializations\":{specializations},\"size\":{size_json}}}",
            profile_name,
            opt.as_flag(),
            json_escape(&cpu_info.requested),
            json_escape(&cpu_info.cpu),
            simd128,
            req.host_allocator,
            size_rep.raw_bytes
        );
    } else {
        if let Some(units) = units.as_ref().filter(|u| u.effective_count() > 1 || req.codegen_units.is_some()) {
            println!("{} LLVM units ({} reused)", units.effective_count(), units.hits());
        } else if req.reuse && is_web {
            println!("Wasm backend reuse: {}", wasm_backend.status);
        } else if req.reuse { println!("Native library reuse: {reuse}"); }
        println!("Built {} artifact(s) ({}):", artifacts.len(), profile_name);
        for a in &artifacts {
            println!("  {a}");
        }
        println!();
        print!("{}", format_size_table_with_checks(&size_rep, &checks));
        if debug_bytes > 0 { println!("Debug sidecars: {debug_bytes} B"); }
    }
    Ok((exit_code, PathBuf::from(size_rep.artifact)))
}

fn parse_build(args: &[String]) -> Result<BuildArgs, String> {
    let mut file = None;
    let mut target = BuildTarget::Native;
    let mut lib = false;
    let mut window = false;
    let mut release = false;
    let mut dev = false;
    let mut record_opt: Option<bool> = None;
    let mut fault_inject = false;
    let mut pgo_generate = false;
    let mut pgo_use: Option<String> = None;
    let mut opt = None;
    let mut codegen_units: Option<Option<usize>> = None;
    let mut target_cpu = None;
    let mut target_triple: Option<String> = None;
    let mut link_mode: Option<slime_llvm::LinkMode> = None;
    let mut features: Vec<String> = Vec::new();
    let mut simd128 = None;
    let mut host_allocator = false;
    let mut debug = false;
    let mut no_strip = false;
    let mut locked = false;
    let mut offline = false;
    let mut emit_iface = false;
    let mut reuse = false;
    let mut out = None;
    let mut emit_llvm = false;
    let mut emit_shaders = false;
    let mut emit_glsl_es = false;
    let mut spirv_y_up = None;
    let mut spirv_combined_samplers = false;
    let mut emit_compute = false;
    let mut bundle_html = false;
    let mut budget_bytes = None;
    let mut gzip_budget_bytes = None;
    let mut budget_kb = None;
    let mut gzip_budget_kb = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target" | "--backend" => {
                let flag = args[i].clone();
                let t = next_arg(args, &mut i, &flag)?;
                target = match t.as_str() {
                    "native" => BuildTarget::Native,
                    "web" | "wasm" => BuildTarget::Web,
                    "web-worklet" | "worklet" => BuildTarget::WebWorklet,
                    "clap" => BuildTarget::Clap,
                    "c" => BuildTarget::C,
                    "swift" => BuildTarget::Swift,
                    "rust" => BuildTarget::Rust,
                    "windows-x86_64-msvc" | "msvc" => BuildTarget::WindowsX86_64Msvc,
                    _ => {
                        return Err(format!(
                            "unknown target `{t}` (expected native|web|web-worklet|clap|c|swift|rust|windows-x86_64-msvc)"
                        ))
                    }
                };
            }
            "--lib" => lib = true,
            "--window" => window = true,
            "--release" => release = true,
            "--record" | "--record-runtime" => record_opt = Some(true),
            "--no-record" => record_opt = Some(false),
            flag if flag.starts_with("--record=") => {
                let val = &flag["--record=".len()..];
                record_opt = Some(match val {
                    "on" | "1" | "true" | "flight" | "auto" => true,
                    "off" | "0" | "false" => false,
                    _ => return Err(format!("invalid --record value `{val}` (expected on|off|auto|flight)")),
                });
            }
            "--fault-inject" => fault_inject = true,
            "--pgo-generate" => pgo_generate = true,
            "--pgo-use" => pgo_use = Some(next_arg(args, &mut i, "--pgo-use")?),
            "--codegen-units" => {
                let raw = next_arg(args, &mut i, "--codegen-units")?;
                codegen_units = Some(match raw.as_str() {
                    "auto" => None,
                    _ => Some(
                        raw.parse::<usize>()
                            .ok()
                            .filter(|n| (1..=64).contains(n))
                            .ok_or("--codegen-units must be auto or 1..=64")?,
                    ),
                });
            }
            "--target-cpu" => {
                let value = next_arg(args, &mut i, "--target-cpu")?;
                target_cpu = Some(slime_llvm::TargetCpu::parse(&value).map_err(|e| e.message)?);
            }
            "--target-triple" => {
                let value = next_arg(args, &mut i, "--target-triple")?;
                let valid_syntax = !value.is_empty()
                    && value.contains('-')
                    && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
                if slime_llvm::lookup_target(&value).is_none() && !valid_syntax {
                    return Err(format!("invalid target triple `{value}`"));
                }
                target_triple = Some(value);
            }
            "--link" => {
                let value = next_arg(args, &mut i, "--link")?;
                link_mode = Some(slime_llvm::LinkMode::parse(&value).map_err(|e| e.message)?);
            }
            "--features" => {
                let value = next_arg(args, &mut i, "--features")?;
                parse_feature_list(&value, &mut features)?;
            }
            "--simd128" => simd128 = Some(true),
            "--no-simd128" => simd128 = Some(false),
            "--host-allocator" => host_allocator = true,
            "--opt" => {
                let value = next_arg(args, &mut i, "--opt")?;
                opt = Some(match value.as_str() {
                    "size" => slime_llvm::OptLevel::Oz,
                    "speed" => slime_llvm::OptLevel::O3,
                    _ => return Err(format!("unknown optimization `{value}` (expected size|speed)")),
                });
            }
            "--debug" => debug = true,
            "--no-strip" => no_strip = true,
            "--dev" => dev = true,
            "--locked" => locked = true,
            "--offline" => offline = true,
            "--emit-iface" => emit_iface = true,
            "--reuse" => reuse = true,
            "--out" | "-o" => out = Some(next_arg(args, &mut i, "--out")?),
            "--emit-llvm" => emit_llvm = true,
            "--emit-shaders" => emit_shaders = true,
            "--emit-glsl-es" => emit_glsl_es = true,
            "--spirv-y-up" | "--spirv-y-down" => {
                let up = args[i] == "--spirv-y-up";
                if spirv_y_up.replace(up).is_some_and(|old| old != up) {
                    return Err("--spirv-y-up and --spirv-y-down are mutually exclusive".into());
                }
            }
            "--spirv-combined-samplers" => spirv_combined_samplers = true,
            "--emit-compute" => emit_compute = true,
            "--bundle-html" => bundle_html = true,
            "--budget-bytes" => {
                let raw = next_arg(args, &mut i, "--budget-bytes")?;
                budget_bytes = Some(parse_u64_flag(&raw, "--budget-bytes")?);
            }
            "--gzip-budget-bytes" => {
                let raw = next_arg(args, &mut i, "--gzip-budget-bytes")?;
                gzip_budget_bytes = Some(parse_u64_flag(&raw, "--gzip-budget-bytes")?);
            }
            "--budget-kb" | "--budget-kib" => {
                let raw = next_arg(args, &mut i, "--budget-kib")?;
                budget_kb = Some(parse_non_neg_f64(&raw, "--budget-kib")?);
            }
            "--gzip-budget-kb" | "--gzip-budget-kib" => {
                let raw = next_arg(args, &mut i, "--gzip-budget-kib")?;
                gzip_budget_kb = Some(parse_non_neg_f64(&raw, "--gzip-budget-kib")?);
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime build`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    let native_map = emit_compute && lib && simd128 == Some(true)
        && matches!(target, BuildTarget::Native | BuildTarget::C | BuildTarget::WindowsX86_64Msvc);
    if emit_glsl_es && !emit_shaders {
        return Err("--emit-glsl-es requires --emit-shaders".into());
    }
    if !emit_shaders && (spirv_y_up.is_some() || spirv_combined_samplers) {
        return Err("SPIR-V options require --emit-shaders".into());
    }
    if emit_compute && !native_map && (!lib || target != BuildTarget::Web) {
        return Err("--emit-compute requires --lib --target web or --lib --target native|c|windows-x86_64-msvc --simd128".into());
    }
    if host_allocator && target != BuildTarget::Web {
        return Err("--host-allocator requires --target web".into());
    }
    if simd128.is_some() && !native_map && !matches!(target, BuildTarget::Web | BuildTarget::WebWorklet) {
        return Err("--simd128/--no-simd128 requires --target web or web-worklet, or use --simd128 with --lib --emit-compute on native, c or windows-x86_64-msvc".into());
    }
    if target_cpu.is_some() && matches!(target, BuildTarget::Web | BuildTarget::WebWorklet) {
        return Err("--target-cpu is only supported on native targets (use --simd128 for web)".into());
    }
    let target_cpu = target_cpu.unwrap_or_default();
    if link_mode.is_some()
        && (lib
            || !matches!(
                target,
                BuildTarget::Native | BuildTarget::Web | BuildTarget::WindowsX86_64Msvc
            ))
    {
        return Err("--link applies only to native or web executables (omit --lib)".into());
    }
    if window && target != BuildTarget::Native {
        return Err("--window requires --target native".into());
    }
    if let Some(ref triple) = target_triple {
        let is_web_target = matches!(target, BuildTarget::Web | BuildTarget::WebWorklet);
        let desc = slime_llvm::resolve_target(triple).map_err(|e| e.message)?;
        let is_web_triple = slime_syntax::targets::lookup_target_profile(desc.triple)
            .is_some_and(|p| p.kind() == slime_syntax::targets::TargetKindName::Web);
        if is_web_target && !is_web_triple {
            return Err("--target-triple requires --target native (or a WebAssembly triple with --target web)".into());
        }
        if !is_web_target && target != BuildTarget::Native {
            return Err("--target-triple requires --target native".into());
        }
        if !is_web_target && is_web_triple {
            return Err(format!("WebAssembly target `{triple}` requires --target web"));
        }
        if window && slime_llvm::driver::is_cross_triple(desc.triple) {
            return Err("--window requires the host target triple".into());
        }
        if !is_web_target {
            target_cpu.validate_for_triple(desc.triple).map_err(|e| e.message)?;
        }
        target_triple = Some(desc.triple.to_owned());
    }
    if native_map && target == BuildTarget::WindowsX86_64Msvc
        && !matches!(target_cpu, slime_llvm::TargetCpu::Generic | slime_llvm::TargetCpu::X86_64V3)
    {
        return Err("Windows SIMD requires --target-cpu generic or x86-64-v3".into());
    }
    if bundle_html && target == BuildTarget::WebWorklet {
        return Err("--bundle-html is not supported with --target web-worklet".into());
    }
    if codegen_units.is_some() && (target != BuildTarget::Native || lib || window) {
        return Err("--codegen-units requires a native executable without --window".into());
    }
    let codegen_units = codegen_units.flatten();
    if dev && release {
        return Err("choose either --dev or --release".into());
    }
    if dev && target == BuildTarget::Native && opt.is_none() {
        opt = Some(slime_llvm::OptLevel::O0);
    } else if opt.is_some() && !release {
        return Err("--opt requires --release".into());
    }
    if record_opt == Some(true) && target != BuildTarget::Native {
        return Err("--record requires --target native".into());
    }
    let record = record_opt.unwrap_or(target == BuildTarget::Native);
    if no_strip && target != BuildTarget::Native {
        return Err("--no-strip requires --target native".into());
    }
    if fault_inject && target != BuildTarget::Native {
        return Err("--fault-inject requires --target native".into());
    }
    if pgo_generate && pgo_use.is_some() {
        return Err("--pgo-generate and --pgo-use are mutually exclusive".into());
    }
    if (pgo_generate || pgo_use.is_some()) && target != BuildTarget::Native {
        return Err("--pgo-generate/--pgo-use require --target native".into());
    }
    if pgo_use.is_some() && !release {
        return Err("--pgo-use requires --release".into());
    }
    if (pgo_generate || pgo_use.is_some()) && (lib || window) {
        return Err("--pgo-generate/--pgo-use require a native executable without --lib/--window".into());
    }
    if reuse && !(matches!(target, BuildTarget::C | BuildTarget::Rust | BuildTarget::Web | BuildTarget::WebWorklet) || (target == BuildTarget::Native && (lib || codegen_units != Some(1)))) {
        return Err("build --reuse requires --target web, web-worklet, c, rust or native --lib or --codegen-units > 1".into());
    }
    Ok(BuildArgs {
        opt,
        codegen_units,
        target_cpu,
        target_triple,
        link_mode,
        features,
        simd128,
        host_allocator,
        file: file.ok_or_else(|| "missing <file|pkg> for `slime build`".to_owned())?,
        target,
        lib,
        window,
        release,
        record,
        fault_inject,
        pgo_generate,
        pgo_use,
        debug,
        no_strip,
        locked,
        offline,
        emit_iface,
        reuse,
        out,
        emit_llvm,
        emit_shaders,
        emit_glsl_es,
        spirv_y_up: spirv_y_up.unwrap_or(true),
        spirv_combined_samplers,
        emit_compute,
        bundle_html,
        budget_bytes,
        gzip_budget_bytes,
        budget_kb,
        gzip_budget_kb,
        json,
    })
}

struct BuildArgs {
    opt: Option<OptLevel>,
    codegen_units: Option<usize>,
    target_cpu: slime_llvm::TargetCpu,
    target_triple: Option<String>,
    link_mode: Option<slime_llvm::LinkMode>,
    features: Vec<String>,
    simd128: Option<bool>,
    host_allocator: bool,
    file: String,
    target: BuildTarget,
    lib: bool,
    window: bool,
    release: bool,
    record: bool,
    fault_inject: bool,
    pgo_generate: bool,
    pgo_use: Option<String>,
    debug: bool,
    no_strip: bool,
    locked: bool,
    offline: bool,
    emit_iface: bool,
    reuse: bool,
    out: Option<String>,
    emit_llvm: bool,
    emit_shaders: bool,
    emit_glsl_es: bool,
    spirv_y_up: bool,
    spirv_combined_samplers: bool,
    emit_compute: bool,
    bundle_html: bool,
    budget_bytes: Option<u64>,
    gzip_budget_bytes: Option<u64>,
    budget_kb: Option<f64>,
    gzip_budget_kb: Option<f64>,
    json: bool,
}

pub(crate) fn run(raw: &[String]) -> Result<i32, CliError> {
    let a = parse_build(raw).map_err(CliError::usage)?;
    if let Some(result) = crate::entry_contract::build_precheck(&a.file, a.target, a.lib, a.window, a.locked, a.offline) {
        return result.map_err(CliError::runtime);
    }
    cmd_build(BuildRequest {
        file: &a.file, target: a.target, lib: a.lib, window: a.window, release: a.release,
        record: a.record, fault_inject: a.fault_inject, pgo_generate: a.pgo_generate, pgo_use: a.pgo_use.as_deref(), opt: a.opt, codegen_units: a.codegen_units,
        target_cpu: a.target_cpu, target_triple: a.target_triple.as_deref(), link_mode: a.link_mode, features: &a.features, simd128: a.simd128,
        host_allocator: a.host_allocator, debug: a.debug, no_strip: a.no_strip, locked: a.locked,
        offline: a.offline, emit_iface: a.emit_iface, reuse: a.reuse, out: a.out.as_deref(),
        emit_llvm: a.emit_llvm, emit_shaders: a.emit_shaders, emit_glsl_es: a.emit_glsl_es,
        spirv_y_up: a.spirv_y_up, spirv_combined_samplers: a.spirv_combined_samplers,
        emit_compute: a.emit_compute, bundle_html: a.bundle_html, budget_bytes: a.budget_bytes,
        gzip_budget_bytes: a.gzip_budget_bytes, budget_kb: a.budget_kb, gzip_budget_kb: a.gzip_budget_kb, json: a.json,
    }).map_err(CliError::runtime)
}
