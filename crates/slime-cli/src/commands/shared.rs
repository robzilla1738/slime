//! Implementation of all `slime` CLI subcommands wired directly to the
//! unified 15-crate Slime compiler workspace.

pub(crate) use std::collections::BTreeMap;
pub(crate) use std::fmt::Write as _;
pub(crate) use std::fs;
pub(crate) use std::io;
pub(crate) use std::path::{Path, PathBuf};
pub(crate) use std::process::Command as ProcessCommand;
pub(crate) use std::time::Instant;

pub(crate) use slime_cranelift::{JitOptions, LiveSession, TieredOptions, TieredSession, VerifyMode};
pub(crate) use slime_db::SlimeDb;
pub(crate) use slime_diagnostics::{
    render_diagnostics_human, render_diagnostics_json, ColorMode, Diagnostic, FileId, RenderConfig,
    SourceMap,
};
pub(crate) use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
pub(crate) use slime_interop::{
    build_byte_ledger, diff_size_reports, emit_slime_c_header, emit_slime_mjs_wrapper, emit_ts_declarations,
    format_size_diff_human, validate_c_names, SizeChecks,
    BudgetDecl, ByteBudget, CEmitOptions, TsEmitOptions,
};
pub(crate) use slime_interop::size_report::{
    format_ledger_json_with_checks, format_size_diff_json_with_checks, format_size_json_with_checks,
    format_size_table_with_checks,
};
pub(crate) use slime_llvm::driver::NativeUnits;
pub(crate) use slime_llvm::{CodegenOptions, OptLevel, Target};
pub(crate) use slime_lower::{
    compile_source_with_edition, compile_to_mir_for_target_with_edition, BuildProfile,
};
pub(crate) use slime_lsp::LspServer;
pub(crate) use slime_mir::{ Module as MirModule, TrapCode, Type as MirType};
pub(crate) use slime_pkg::{compile_package_with_sources, AbiExports, CompilePkgOptions, Manifest, TargetKind};
pub(crate) use slime_syntax::format_source_with_edition;
pub(crate) use slime_vm::{Value, Vm, VmError};

pub(crate) use crate::cartridge::{
    build_clap_cartridge, build_swift_cartridge, stage_rust_wrapper,
    build_web_worklet_cartridge, build_windows_msvc_cartridge, load_size_report_any,
    rewrite_weak_trap_ir,
};
pub(crate) use crate::templates::{ProjectTemplate, Scaffold};

/// Parameters passed to [`cmd_build`].
pub struct BuildRequest<'a> {
    /// Input `.slime` source file or package directory / `slime.toml`.
    pub file: &'a str,
    /// Target platform (`native`, `web`, or `c`).
    pub target: BuildTarget,
    /// Build a reusable library with ABI bindings instead of an executable/app.
    pub lib: bool,
    /// Link a live X11 or AppKit window host (`--target native --window`).
    pub window: bool,
    /// Use shipping `--release` profile (strips dev/test/replay/HUD/scrubber).
    pub release: bool,
    /// Opt-in flight recording for `--release` builds (`0 B` linked when omitted).
    pub record: bool,
    /// Opt-in fault-injection barrier linking for `--target native` (`0 B` linked when omitted).
    pub fault_inject: bool,
    /// Instrument native build with race-free PGO counters writing `$SLIME_PGO_OUT`.
    pub pgo_generate: bool,
    /// Apply a verified `.pgo`, `.slimerun`, or `.slimering` profile (`--release --target native`).
    pub pgo_use: Option<&'a str>,
    pub opt: Option<OptLevel>,
    pub codegen_units: Option<usize>,
    pub target_cpu: slime_llvm::TargetCpu,
    pub target_triple: Option<&'a str>,
    pub link_mode: Option<slime_llvm::LinkMode>,
    pub features: &'a [String],
    pub simd128: Option<bool>,
    pub host_allocator: bool,
    /// Attach native symbols or emit a WebAssembly source map.
    pub debug: bool,
    /// Retain symbol tables in native `--release` executables.
    pub no_strip: bool,
    /// Verify `slime.lock` for package inputs.
    pub locked: bool,
    /// Forbid non-local package fetches.
    pub offline: bool,
    /// Emit `.slime.iface.json` package interface(s).
    pub emit_iface: bool,
    pub reuse: bool,
    /// Output directory or artifact path.
    pub out: Option<&'a str>,
    /// Write emitted LLVM IR `.ll`.
    pub emit_llvm: bool,
    /// Write Naga shaders (`.wgsl`, `.spv`, `.msl`, `.hlsl`, `.manifest.json`).
    pub emit_shaders: bool,
    pub emit_glsl_es: bool,
    /// Use Y-up with a positive-height Vulkan viewport.
    pub spirv_y_up: bool,
    /// Bind paired Vulkan textures and samplers as combined descriptors.
    pub spirv_combined_samplers: bool,
    /// Generate a WebGPU and batched Wasm runner for pointwise maps.
    pub emit_compute: bool,
    /// Bundle web output into a single self-contained `.html` app via `tools/bundle_web.mjs`.
    pub bundle_html: bool,
    /// Strict decimal raw binary byte budget (e.g. `1_000_000`).
    pub budget_bytes: Option<u64>,
    /// Strict decimal gzipped byte budget.
    pub gzip_budget_bytes: Option<u64>,
    /// Optional raw binary size budget override (KiB, 1024-byte units).
    pub budget_kb: Option<f64>,
    /// Optional gzipped binary size budget override (KiB, 1024-byte units).
    pub gzip_budget_kb: Option<f64>,
    /// Emit RFC 8259 JSON summary.
    pub json: bool,
}

pub(crate) fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    append_json_escaped(&mut out, s);
    out
}

pub(crate) fn append_json_escaped(out: &mut String, s: &str) {
    if !s.bytes().any(|b| matches!(b, 0..=31 | b'"' | b'\\')) {
        out.push_str(s);
        return;
    }
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
}

pub(crate) fn module_stem(file: &str) -> String {
    Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("module")
        .replace('-', "_")
}

pub(crate) fn read_source(file: &str) -> Result<String, String> {
    fs::read_to_string(file).map_err(|e| format!("failed to read `{file}`: {e}"))
}

pub(crate) fn render_diags(file: &str, source: &str, diags: &[Diagnostic], json: bool) -> String {
    let mut sm = SourceMap::new();
    sm.add_file(file, source);
    slime_hir::register_std_sources(&mut sm);
    render_mapped_diags(&sm, diags, json)
}

pub(crate) fn render_mapped_diags(sm: &SourceMap, diags: &[Diagnostic], json: bool) -> String {
    // Standalone builds and tests skip the incremental database's suggestion pass.
    let mut enriched = diags.to_vec();
    slime_diagnostics::synthesize_suggestions(&mut enriched, sm, &slime_diagnostics::FixContext::default());
    let diags = &enriched;
    if json {
        render_diagnostics_json(diags, sm)
    } else {
        render_diagnostics_human(
            diags,
            sm,
            RenderConfig {
                color: ColorMode::Never,
                tab_width: 4,
            },
        )
    }
}

pub(crate) fn compile_verified_mir(file: &str, source: &str) -> Result<MirModule, String> {
    compile_verified_mir_with_profile(file, source, BuildProfile::Dev, TargetKind::Native)
}

pub(crate) fn compile_verified_mir_with_profile(
    file: &str,
    source: &str,
    profile: BuildProfile,
    target: TargetKind,
) -> Result<MirModule, String> {
    compile_build_mir(file, source, profile, target, false).map_err(CompileError::into_message)
}

pub(crate) fn parse_feature_list(raw: &str, out: &mut Vec<String>) -> Result<(), String> {
    for part in raw.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return Err("empty feature name in `--features`".to_owned());
        }
        slime_pkg::validate_feature_token(token)?;
        if !out.iter().any(|existing| existing == token) {
            out.push(token.to_owned());
        }
    }
    Ok(())
}

pub(crate) fn compile_build_mir(
    file: &str,
    source: &str,
    profile: BuildProfile,
    target: TargetKind,
    json: bool,
) -> Result<MirModule, CompileError> {
    compile_build_mir_with_target(file, source, profile, target, None, &[], json)
}

pub(crate) fn compile_build_mir_with_target(
    file: &str,
    source: &str,
    profile: BuildProfile,
    target: TargetKind,
    target_id: Option<&str>,
    features: &[String],
    json: bool,
) -> Result<MirModule, CompileError> {
    let stem = module_stem(file);
    let edition = Manifest::source_edition(Path::new(file))?;
    let mut mir = if target_id.is_some() || !features.is_empty() {
        let profile_desc = match target_id {
            Some(id) => slime_syntax::targets::lookup_target_profile(id)
                .ok_or_else(|| format!("unknown target profile `{id}`"))?,
            None if target == TargetKind::Web => {
                slime_syntax::targets::lookup_target_profile("wasm32-browser")
                    .expect("wasm32-browser exists")
            }
            None => slime_syntax::targets::host_target_profile(),
        };
        let ctx = slime_syntax::targets::TargetContext::from_profile(
            profile_desc,
            features.iter().cloned().collect(),
        );
        slime_lower::compile_to_mir_with_target_context(&stem, source, profile, edition, ctx)
    } else {
        compile_to_mir_for_target_with_edition(
            &stem,
            source,
            profile,
            target.pointer_width(),
            edition,
        )
    }
    .map_err(|diags| CompileError::Diagnostics(render_diags(file, source, &diags, json)))?;
    slime_lower::verify_mir(&mut mir)
        .map_err(|diags| CompileError::Diagnostics(render_diags(file, source, &diags, json)))?;
    Ok(mir)
}

pub(crate) fn resolve_gpu_target_profile(
    raw: &str,
) -> Result<slime_mir::GpuTargetProfile, String> {
    match raw {
        "legacy" | "legacy-v0.1" => Ok(slime_mir::GpuTargetProfile::legacy_strict()),
        "portable" | "portable-emulated-64" | "webgpu" | "vulkan" => {
            Ok(slime_mir::GpuTargetProfile::portable_emulated_64())
        }
        "metal" | "apple-metal" => Ok(slime_mir::GpuTargetProfile::metal_apple()),
        other => Err(format!(
            "unknown `--gpu-target` `{other}` (expected legacy|portable|metal)"
        )),
    }
}

pub(crate) fn mir_has_effects(mir: &MirModule) -> bool {
    mir.functions.iter().any(|f| {
        f.blocks.iter().any(|b| {
            b.stmts.iter().any(|s| {
                matches!(
                    s,
                    slime_mir::Statement::CapabilityCall { .. } | slime_mir::Statement::Print { .. }
                )
            })
        })
    })
}

pub(crate) fn write_gpu_replay_envelope(
    out_path: &str,
    file: &str,
    source_bytes: &[u8],
    mir: &MirModule,
    bundle: &slime_gpu::CompiledGpuBundle,
) -> Result<String, String> {
    use slime_gpu::capabilities::{GpuBackendKind, GpuDeviceClass, GpuDeviceInfo};
    use slime_gpu::device_replay::{
        CaptureOverhead, DeviceReplayRecord, DispatchShape, ExecutionPlan, FenceOutcome,
        FenceOutcomeRecord, PlanStage, PlannedBuffer, PrecisionMode, RecordedDispatchMode,
        RecordedInput, ReplayBackend, ReplayPrecision,
    };
    let shader_sha = slime_pkg::sha256_hex(bundle.shaders.wgsl.as_bytes());
    let graph_sha = slime_pkg::sha256_hex(source_bytes);
    let dev_info = GpuDeviceInfo {
        backend: GpuBackendKind::CpuOracle,
        device_class: GpuDeviceClass::SoftwareCpu,
        vendor: "slime".to_owned(),
        vendor_id: 0,
        device_id: 0,
        architecture: "cpu-oracle".to_owned(),
        driver_version: env!("CARGO_PKG_VERSION").to_owned(),
        device_name: "slime-cpu-oracle".to_owned(),
        limits: slime_gpu::capabilities::GpuDeviceLimits::default(),
        features: slime_gpu::capabilities::GpuFeatureFlags::NONE,
    };
    let dev_fp = slime_gpu::exact::precision::device_fingerprint(&dev_info);
    let kernel_name = bundle
        .manifest
        .entry_points
        .first()
        .map(|ep| ep.shader_name.clone())
        .unwrap_or_else(|| module_stem(file));
    // Validate matching M01 `GPUM` metadata record through `slime-replay`.
    let mut archive = slime_replay::SlimerunArchive::new(slime_replay::SlimerunHeader::default());
    archive
        .record_gpu_math_mode(slime_replay::GpuMathModeRecord {
            kernel_name: kernel_name.clone(),
            backend: "cpu_oracle".to_owned(),
            mode: "exact".to_owned(),
            max_ulps: 0,
            device_fingerprint: dev_fp.clone(),
            shader_sha256: shader_sha.clone(),
            proof_sha256: None,
        })
        .map_err(|e| format!("invalid GPU math mode record: {e}"))?;
    let stages: Vec<PlanStage> = if bundle.manifest.entry_points.is_empty() {
        vec![PlanStage {
            index: 0,
            name: kernel_name.clone(),
            entry_name: kernel_name.clone(),
            shader_sha256: shader_sha.clone(),
            workgroup_size: [1, 1, 1],
            buffer_bindings: Vec::new(),
        }]
    } else {
        bundle
            .manifest
            .entry_points
            .iter()
            .enumerate()
            .map(|(idx, ep)| PlanStage {
                index: idx as u32,
                name: ep.shader_name.clone(),
                entry_name: ep.shader_name.clone(),
                shader_sha256: shader_sha.clone(),
                workgroup_size: [1, 1, 1],
                buffer_bindings: Vec::new(),
            })
            .collect()
    };
    let rec = DeviceReplayRecord {
        graph_name: module_stem(file),
        graph_sha256: graph_sha.clone(),
        build_id: env!("CARGO_PKG_VERSION").to_owned(),
        backend: ReplayBackend {
            kind: GpuBackendKind::CpuOracle,
            device_name: dev_info.device_name,
            vendor: dev_info.vendor,
            vendor_id: 0,
            device_id: 0,
            architecture: dev_info.architecture,
            driver_version: dev_info.driver_version,
            device_class: GpuDeviceClass::SoftwareCpu,
            device_fingerprint: dev_fp,
        },
        precision: ReplayPrecision {
            mode: PrecisionMode::ExactPortable,
            max_ulps: 0,
            math_mode: "safe".to_owned(),
            shader_sha256: shader_sha.clone(),
            fma_contract: false,
            ftz_risk: false,
            proof_sha256: None,
        },
        shape: DispatchShape {
            dispatch_mode: RecordedDispatchMode::Direct([1, 1, 1]),
            workgroup_size: [1, 1, 1],
            logical_dims: [1, 1, 1],
            total_lanes: 1,
            odd_tile_tail: 0,
        },
        plan: ExecutionPlan {
            stages,
            resident_buffers: vec![PlannedBuffer {
                label: "state".to_owned(),
                byte_size: (mir.functions.len().max(1) as u64) * 4,
                resident_only: true,
            }],
            normal_readback_bytes: 0,
            normal_sync_points: 0,
        },
        inputs: vec![RecordedInput::Inline {
            name: "source".to_owned(),
            byte_len: source_bytes.len() as u64,
            sha256: graph_sha,
            bytes_hex: source_bytes.iter().map(|b| format!("{b:02x}")).collect(),
        }],
        fence_outcomes: vec![FenceOutcomeRecord {
            submission_id: 0,
            queue_id: 0,
            epoch: 0,
            fence_value: 1,
            outcome: FenceOutcome::Completed,
            gpu_ns: None,
            sync_barrier_inserted: false,
            detail: "compile-time shader capture".to_owned(),
        }],
        checkpoints: Vec::new(),
        capture_overhead: CaptureOverhead {
            capture_enabled: false,
            normal_readback_bytes: 0,
            normal_sync_points: 0,
            capture_readback_bytes: 0,
            capture_staging_bytes: 0,
            capture_sync_barriers: 0,
            extra_readback_bytes: 0,
            extra_staging_bytes: 0,
            extra_sync_barriers: 0,
            restored_readback_bytes: Some(0),
            restored_sync_points: Some(0),
            no_readback_restored: true,
        },
    };
    let encoded = rec
        .encode_json()
        .map_err(|e| format!("failed to encode SLMDEVR1 record: {e}"))?;
    let dest = Path::new(out_path);
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    fs::write(dest, encoded.as_bytes())
        .map_err(|e| format!("failed to write GPU replay `{out_path}`: {e}"))?;
    Ok(shader_sha)
}

pub(crate) fn resolve_package_dir(input: &str) -> Option<PathBuf> {
    let p = Path::new(input);
    if p.is_dir() && p.join("slime.toml").is_file() {
        return Some(p.to_path_buf());
    }
    if p.file_name().and_then(|n| n.to_str()) == Some("slime.toml") && p.is_file() {
        return p.parent().map(Path::to_path_buf);
    }
    if p.extension().is_some_and(|ext| ext == "slime") && p.is_file() {
        let (root, manifest) = Manifest::for_source(p).ok()??;
        if manifest.primary_entry(&root)?.canonicalize().ok()? == p.canonicalize().ok()? {
            return Some(root);
        }
    }
    None
}

// Installed resources belong to the executable, never the caller's project.
// Source builds use the checked-out resources next to the CLI manifest.
pub(crate) fn resource_root() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(prefix) = exe.parent().and_then(Path::parent) {
            let installed = prefix.join("share/slime");
            if installed.is_dir() {
                return Some(installed);
            }
        }
    }
    // A packaged executable may outlive its installation. Never read the
    // build host's checkout when its matching installed resources are gone.
    if option_env!("SLIME_PACKAGED").is_some() {
        return None;
    }
    Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

pub(crate) fn find_repo_runtime_dir() -> Option<PathBuf> {
    let path = resource_root()?.join("runtime");
    path.join("slime-rt-native/slime_native_host.c").is_file().then_some(path)
}

pub(crate) fn detect_app_adapter(
    interop: Option<&slime_interop::ExportModule>,
    mir: &MirModule,
) -> Option<slime_llvm::AppAdapterSpec> {
    let em = interop?;
    let find_fn = |sym: &str| em.functions.iter().find(|f| f.export_symbol == sym);
    let init = find_fn("slime_app_init")?;
    let step = find_fn("slime_app_step")?;
    let dispose = find_fn("slime_app_dispose").map(|f| f.name.clone());
    let render_pack = find_fn("slime_app_render_pack").map(|f| f.name.clone());

    let mut observers = Vec::new();
    for f in &em.functions {
        if !f.export_symbol.starts_with("slime_app_") {
            continue;
        }
        if matches!(
            f.export_symbol.as_str(),
            "slime_app_init"
                | "slime_app_step"
                | "slime_app_dispose"
                | "slime_app_render_pack"
                | "slime_app_render_ptr"
                | "slime_app_render_count"
        ) {
            continue;
        }
        // Only single-world scalar observers become 0-arg host getters.
        if f.params.len() == 1 {
            if let Some(mfn) = mir.func_by_name(&f.name) {
                if matches!(
                    mfn.ret_ty,
                    MirType::I32
                        | MirType::I64
                        | MirType::U32
                        | MirType::U64
                        | MirType::F32
                        | MirType::F64
                        | MirType::Bool
                ) {
                    observers.push(slime_llvm::AppAdapterObserver {
                        mir_fn: f.name.clone(),
                        export_name: f.export_symbol.clone(),
                    });
                }
            }
        }
    }

    Some(slime_llvm::AppAdapterSpec {
        init_fn: init.name.clone(),
        step_fn: step.name.clone(),
        dispose_fn: dispose,
        render_pack_fn: render_pack,
        render_elem_bytes: 32,
        render_capacity: 256,
        observers,
    })
}

pub(crate) fn adapter_descriptor_json(
    app_name: &str,
    profile: BuildProfile,
    adapter: &slime_llvm::AppAdapterSpec,
    shaders: Option<&slime_gpu::CompiledGpuBundle>,
) -> String {
    let mut obs = String::from("[");
    for (i, o) in adapter.observers.iter().enumerate() {
        if i > 0 {
            obs.push(',');
        }
        let _ = write!(
            obs,
            "{{\"name\":\"{}\",\"export_symbol\":\"{}\",\"ret_ty\":\"scalar\"}}",
            json_escape(o.export_name.strip_prefix("slime_app_").unwrap_or(&o.export_name)),
            json_escape(&o.export_name)
        );
    }
    obs.push(']');

    let (vertex, fragment) = shaders.map(|s| s.draw_entries()).unwrap_or_default();
    let entry = |name: Option<&str>| name.map(|s| format!("\"{}\"", json_escape(s)))
        .unwrap_or_else(|| "null".to_owned());
    let (vs, fs) = (entry(vertex), entry(fragment));

    format!(
        "{{\"abi_version\":1,\"app_name\":\"{}\",\"profile\":\"{}\",\"init_export\":\"slime_app_init\",\"step_export\":\"slime_app_step\",\"dispose_export\":\"slime_app_dispose\",\"observe_exports\":{obs},\"render_buffer_export\":\"slime_app_render_ptr\",\"render_count_export\":\"slime_app_render_count\",\"vertex_shader_entry\":{vs},\"fragment_shader_entry\":{fs},\"soa_columns\":[],\"input_layout\":\"bitmask_u32\"}}",
        json_escape(app_name),
        profile.as_str()
    )
}

pub(crate) fn parse_typed_arg(spec: &str, expected: &MirType) -> Result<Value, String> {
    let (ty_hint, raw) = match spec.split_once(':') {
        Some((t, r)) => (Some(t.to_ascii_lowercase()), r),
        None => (None, spec),
    };
    let effective = ty_hint.as_deref().unwrap_or(match expected {
        MirType::Bool => "bool",
        MirType::I32 => "i32",
        MirType::I64 => "i64",
        MirType::U32 => "u32",
        MirType::U64 => "u64",
        MirType::F32 => "f32",
        MirType::F64 => "f64",
        _ => return Err(format!("unsupported CLI argument type `{expected:?}` for `{spec}`")),
    });
    match effective {
        "bool" => match raw {
            "true" | "1" => Ok(Value::Bool(true)),
            "false" | "0" => Ok(Value::Bool(false)),
            _ => Err(format!("invalid bool arg `{spec}`")),
        },
        "i32" => raw
            .parse::<i32>()
            .map(Value::I32)
            .map_err(|_| format!("invalid i32 arg `{spec}`")),
        "i64" => raw
            .parse::<i64>()
            .map(Value::I64)
            .map_err(|_| format!("invalid i64 arg `{spec}`")),
        "u32" => raw
            .parse::<u32>()
            .map(Value::U32)
            .map_err(|_| format!("invalid u32 arg `{spec}`")),
        "u64" => raw
            .parse::<u64>()
            .map(Value::U64)
            .map_err(|_| format!("invalid u64 arg `{spec}`")),
        "f32" => raw
            .parse::<f32>()
            .map(Value::F32)
            .map_err(|_| format!("invalid f32 arg `{spec}`")),
        "f64" => raw
            .parse::<f64>()
            .map(Value::F64)
            .map_err(|_| format!("invalid f64 arg `{spec}`")),
        other => Err(format!("unsupported arg type hint `{other}` in `{spec}`")),
    }
}

pub(crate) fn format_value(val: &Value) -> String {
    match val {
        Value::Unit => "()".to_owned(),
        Value::Bool(v) => v.to_string(),
        Value::I32(v) => v.to_string(),
        Value::I64(v) => v.to_string(),
        Value::U32(v) => v.to_string(),
        Value::U64(v) => v.to_string(),
        Value::F32(v) => format!("{v}"),
        Value::F64(v) => format!("{v}"),
        other => format!("{other:?}"),
    }
}

pub(crate) fn format_mir_value_for_main(mir: &MirModule, ty: &MirType, val: &Value, depth: u32) -> String {
    if depth > 4 {
        return "...".to_owned();
    }
    match (ty, val) {
        (MirType::Unit, _) | (_, Value::Unit) => "()".to_owned(),
        (_, Value::Bool(b)) => b.to_string(),
        (_, Value::I32(n)) => n.to_string(),
        (_, Value::I64(n)) => n.to_string(),
        (_, Value::U32(n)) => n.to_string(),
        (_, Value::U64(n)) => n.to_string(),
        (_, Value::F32(f)) => format!("{f}"),
        (_, Value::F64(f)) => format!("{f}"),
        (MirType::Table(etid), Value::Table(tbl))
            if slime_llvm::result_main::is_byte_table(mir, *etid) =>
        {
            let mut bytes = Vec::with_capacity(tbl.len() as usize);
            for i in 0..(tbl.len() as usize) {
                if let Value::U32(b) = tbl.read_row(i) {
                    bytes.push(b as u8);
                }
            }
            String::from_utf8_lossy(&bytes).into_owned()
        }
        (
            MirType::Slice { elem, .. },
            Value::Slice {
                target: slime_vm::RefTarget::StaticBytes { bytes, .. },
                start,
                len,
            },
        ) if **elem == MirType::U32 => {
            let end = start.saturating_add(*len).min(bytes.len());
            let slice = bytes.get((*start).min(end)..end).unwrap_or(&[]);
            String::from_utf8_lossy(slice).into_owned()
        }
        (MirType::Enum(eid), Value::Enum { variant, payload, .. }) => {
            let def = &mir.enums[eid.index()];
            let ename = slime_llvm::result_main::short_type_name(&def.name);
            let Some(vdef) = def.variants.get(*variant as usize) else {
                return ename.to_owned();
            };
            if vdef.payload.is_empty() {
                format!("{ename}.{}", vdef.name)
            } else {
                let args: Vec<String> = vdef
                    .payload
                    .iter()
                    .zip(payload.iter())
                    .map(|(pty, pv)| format_mir_value_for_main(mir, pty, pv, depth + 1))
                    .collect();
                format!("{ename}.{}({})", vdef.name, args.join(", "))
            }
        }
        (MirType::Struct(sid), Value::Struct { fields, .. }) => {
            let def = &mir.structs[sid.index()];
            let sname = slime_llvm::result_main::short_type_name(&def.name);
            if def.fields.is_empty() {
                sname.to_owned()
            } else {
                let parts: Vec<String> = def
                    .fields
                    .iter()
                    .zip(fields.iter())
                    .map(|(fdef, fv)| {
                        format!(
                            "{}: {}",
                            fdef.name,
                            format_mir_value_for_main(mir, &fdef.ty, fv, depth + 1)
                        )
                    })
                    .collect();
                format!("{sname} {{ {} }}", parts.join(", "))
            }
        }
        (MirType::Tuple(elems), Value::Tuple(items)) => {
            let parts: Vec<String> = elems
                .iter()
                .zip(items.iter())
                .map(|(ety, iv)| format_mir_value_for_main(mir, ety, iv, depth + 1))
                .collect();
            format!("({})", parts.join(", "))
        }
        _ => "<value>".to_owned(),
    }
}

const NATIVE_BINARY_STDIO: &str = "#if defined(_WIN32)\n#include <io.h>\n#include <fcntl.h>\nstatic void __slime_binary_stdio(void) {\n  (void)_setmode(_fileno(stdin), _O_BINARY);\n  (void)_setmode(_fileno(stdout), _O_BINARY);\n  (void)_setmode(_fileno(stderr), _O_BINARY);\n}\n#endif\n";

pub(crate) fn build_result_main_harness(split_result: bool) -> String {
    let helpers = slime_llvm::result_main::c_format_helpers_extern(split_result);
    if split_result {
        format!(
            "#include <stdint.h>\n#include <stdio.h>\n{helpers}{NATIVE_BINARY_STDIO}extern int32_t __slime_result_main(void);\nint main(int argc, char **argv) {{\n#if defined(_WIN32)\n  __slime_binary_stdio();\n#endif\n  FILE *rf = (argc > 1) ? fopen(argv[1], \"wb\") : NULL;\n  if (!rf) return 2;\n  __slime_cli_ok_fp = rf;\n  int32_t rc = __slime_result_main();\n  fclose(rf);\n  return (int)rc;\n}}\n"
        )
    } else {
        format!(
            "#include <stdint.h>\n#include <stdio.h>\n{helpers}{NATIVE_BINARY_STDIO}extern int32_t __slime_result_main(void);\nint main(void) {{\n#if defined(_WIN32)\n  __slime_binary_stdio();\n#endif\n  return (int)__slime_result_main();\n}}\n"
        )
    }
}

pub(crate) fn build_native_args_harness() -> String {
    format!(
        "#include <stdint.h>\n#include <stdio.h>\n{NATIVE_BINARY_STDIO}extern int32_t __slime_user_main(int32_t, uintptr_t);\nint main(int argc, char **argv) {{\n#if defined(_WIN32)\n  __slime_binary_stdio();\n#endif\n  return (int)__slime_user_main((int32_t)argc, (uintptr_t)argv);\n}}\n"
    )
}

pub(crate) fn value_to_json(val: &Value) -> String {
    match val {
        Value::Unit => "null".to_owned(),
        Value::Bool(v) => v.to_string(),
        Value::I32(v) => v.to_string(),
        Value::I64(v) => v.to_string(),
        Value::U32(v) => v.to_string(),
        Value::U64(v) => v.to_string(),
        Value::F32(v) if v.is_finite() => format!("{v}"),
        Value::F64(v) if v.is_finite() => format!("{v}"),
        other => format!("\"{}\"", json_escape(&format!("{other:?}"))),
    }
}

pub(crate) fn c_type_for_mir(ty: &MirType) -> Option<&'static str> {
    match ty {
        MirType::Unit => Some("void"),
        MirType::Bool => Some("int8_t"),
        MirType::I32 => Some("int32_t"),
        MirType::I64 => Some("int64_t"),
        MirType::U32 => Some("uint32_t"),
        MirType::U64 => Some("uint64_t"),
        MirType::F32 => Some("float"),
        MirType::F64 => Some("double"),
        _ => None,
    }
}

pub(crate) fn format_c_f64(v: f64) -> String {
    if v.is_nan() {
        return "(__builtin_nan(\"\"))".to_owned();
    }
    if v.is_infinite() {
        return if v.is_sign_negative() {
            "(-__builtin_inf())".to_owned()
        } else {
            "(__builtin_inf())".to_owned()
        };
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{s}.0")
    }
}

pub(crate) fn format_c_f32(v: f32) -> String {
    if v.is_nan() {
        return "(__builtin_nanf(\"\"))".to_owned();
    }
    if v.is_infinite() {
        return if v.is_sign_negative() {
            "(-__builtin_inff())".to_owned()
        } else {
            "(__builtin_inff())".to_owned()
        };
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        format!("{s}f")
    } else {
        format!("{s}.0f")
    }
}

pub(crate) fn build_native_harness(
    fn_name: &str,
    params: &[MirType],
    ret: &MirType,
    vals: &[Value],
    has_print: bool,
    split_result: bool,
    binary_main: bool,
) -> Result<String, String> {
    let ret_c = c_type_for_mir(ret)
        .ok_or_else(|| format!("native CLI harness does not yet print return type `{ret:?}`"))?;
    let mut sig_params = Vec::with_capacity(params.len());
    let mut call_args = Vec::with_capacity(vals.len());
    for (p, v) in params.iter().zip(vals.iter()) {
        let ct = c_type_for_mir(p)
            .ok_or_else(|| format!("native CLI harness does not yet pass param type `{p:?}`"))?;
        sig_params.push(ct);
        call_args.push(match v {
            Value::Bool(b) => if *b { "1".to_owned() } else { "0".to_owned() },
            Value::I32(n) if *n == i32::MIN => "(-2147483647 - 1)".to_owned(),
            Value::I32(n) => format!("{n}"),
            Value::I64(n) if *n == i64::MIN => "(-9223372036854775807LL - 1LL)".to_owned(),
            Value::I64(n) => format!("{n}LL"),
            Value::U32(n) => format!("{n}U"),
            Value::U64(n) => format!("{n}ULL"),
            Value::F32(f) => format_c_f32(*f),
            Value::F64(f) => format_c_f64(*f),
            _ => return Err(format!("unsupported native CLI arg value `{v:?}`")),
        });
    }
    let decl_args = if sig_params.is_empty() {
        "void".to_owned()
    } else {
        sig_params.join(", ")
    };
    let call_expr = format!("{fn_name}({})", call_args.join(", "));
    let out_stream = if split_result { "rf" } else { "stdout" };
    let body = match ret {
        MirType::I32 if binary_main => format!("  return (int)({call_expr});\n"),
        _ if binary_main => format!("  (void){call_expr};\n"),
        MirType::Unit if has_print => format!("  {call_expr};\n"),
        MirType::Unit => format!("  {call_expr};\n  puts(\"()\");\n"),
        MirType::Bool => format!("  fprintf({out_stream}, \"%s\\n\", {call_expr} ? \"true\" : \"false\");\n"),
        MirType::I32 => format!("  fprintf({out_stream}, \"%d\\n\", (int)({call_expr}));\n"),
        MirType::I64 => format!("  fprintf({out_stream}, \"%lld\\n\", (long long)({call_expr}));\n"),
        MirType::U32 => format!("  fprintf({out_stream}, \"%u\\n\", (unsigned)({call_expr}));\n"),
        MirType::U64 => format!("  fprintf({out_stream}, \"%llu\\n\", (unsigned long long)({call_expr}));\n"),
        MirType::F32 => format!("  fprintf({out_stream}, \"%.9g\\n\", (double)({call_expr}));\n"),
        MirType::F64 => format!("  fprintf({out_stream}, \"%.17g\\n\", {call_expr});\n"),
        _ => unreachable!(),
    };
    if split_result {
        Ok(format!(
            "#include <stdint.h>\n#include <stdio.h>\n{NATIVE_BINARY_STDIO}extern {ret_c} {fn_name}({decl_args});\nint main(int argc, char **argv) {{\n#if defined(_WIN32)\n  __slime_binary_stdio();\n#endif\n  FILE *rf = (argc > 1) ? fopen(argv[1], \"wb\") : NULL;\n  if (!rf) return 2;\n{body}  fclose(rf);\n  return 0;\n}}\n"
        ))
    } else {
        Ok(format!(
            "#include <stdint.h>\n#include <stdio.h>\n{NATIVE_BINARY_STDIO}extern {ret_c} {fn_name}({decl_args});\nint main(void) {{\n#if defined(_WIN32)\n  __slime_binary_stdio();\n#endif\n{body}  return 0;\n}}\n"
        ))
    }
}

pub(crate) fn inject_native_runtime_init(harness: String, llvm_ir: &str, record: bool) -> String {
    let record = record && slime_llvm::driver::should_enable_recording(llvm_ir, Some(&harness));
    let uses_process = slime_llvm::driver::ir_referenced_symbols(llvm_ir)
        .range("slime_cap_process_"..)
        .next()
        .is_some_and(|sym| sym.starts_with("slime_cap_process_"));
    if (!uses_process && !record) || harness.is_empty() {
        return harness;
    }
    let mut decls = String::new();
    let mut init_calls = String::new();
    if uses_process {
        decls.push_str("extern void slime_cap_process_init(int argc, char **argv);\n");
        init_calls.push_str("  slime_cap_process_init(argc, argv);\n");
    }
    if record {
        decls.push_str("extern void slime_runtime_record_init(int argc, char **argv);\n");
        decls.push_str("extern void slime_runtime_record_finish(int failed);\n");
        init_calls.push_str("  slime_runtime_record_init(argc, argv);\n");
    }
    let mut updated = if harness.contains("int main(void) {\n") {
        format!(
            "{decls}{}",
            harness.replace(
                "int main(void) {\n",
                &format!("int main(int argc, char **argv) {{\n{init_calls}"),
            )
        )
    } else if harness.contains("int main(int argc, char **argv) {\n") {
        format!(
            "{decls}{}",
            harness.replace(
                "int main(int argc, char **argv) {\n",
                &format!("int main(int argc, char **argv) {{\n{init_calls}"),
            )
        )
    } else {
        harness
    };
    if record {
        let orig = "  fprintf(stdout, \"%d\\n\", (int)(__slime_user_main()));\n";
        let repl = "  int __slime_ret = (int)(__slime_user_main());\n  fprintf(stdout, \"%d\\n\", __slime_ret);\n  slime_runtime_record_finish(__slime_ret != 0);\n";
        if updated.contains(orig) {
            updated = updated.replace(orig, repl);
        } else {
            let r_orig = "  return (int)__slime_result_main();\n";
            let r_repl = "  int __slime_ret = (int)__slime_result_main();\n  slime_runtime_record_finish(__slime_ret != 0);\n  return __slime_ret;\n";
            if updated.contains(r_orig) {
                updated = updated.replace(r_orig, r_repl);
            }
        }
    }
    updated
}

pub(crate) fn is_llvm_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.'
}

/// Rename LLVM `@main` definition/calls to `@__slime_user_main` when wrapping
/// with a C `main(void)` harness that prints the result and returns 0.
pub(crate) fn rename_llvm_main(llvm_ir: &str) -> String {
    let mut out = String::with_capacity(llvm_ir.len() + 32);
    let mut rest = llvm_ir;
    while let Some(pos) = rest.find("@main") {
        let prev_ok = rest[..pos]
            .chars()
            .next_back()
            .map(|c| !is_llvm_ident_char(c))
            .unwrap_or(true);
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 5..];
        let next_ok = after
            .chars()
            .next()
            .map(|c| !is_llvm_ident_char(c))
            .unwrap_or(true);
        if prev_ok && next_ok {
            out.push_str("@__slime_user_main");
        } else {
            out.push_str("@main");
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

pub(crate) fn find_repo_bundler() -> Option<PathBuf> {
    let path = resource_root()?.join("tools/bundle_web.mjs");
    path.is_file().then_some(path)
}

pub(crate) fn recorded_trap_kind(code: TrapCode) -> slime_debug::TrapKind {
    match code {
        slime_mir::TrapCode::IntegerOverflow => slime_debug::TrapKind::Overflow,
        slime_mir::TrapCode::OutOfBounds => slime_debug::TrapKind::Bounds,
        slime_mir::TrapCode::DivideByZero => slime_debug::TrapKind::DivZero,
        slime_mir::TrapCode::Panic | slime_mir::TrapCode::Unreachable => {
            slime_debug::TrapKind::Panic
        }
        _ => slime_debug::TrapKind::Assertion,
    }
}

pub(crate) enum CompileError {
    Diagnostics(String),
    Other(String),
}

impl CompileError {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Diagnostics(message) | Self::Other(message) => message,
        }
    }
}

impl From<&str> for CompileError {
    fn from(message: &str) -> Self {
        Self::Other(message.to_owned())
    }
}

impl From<String> for CompileError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

pub(crate) fn compile_gpu_source(file: &str, source: &str, json: bool) -> Result<slime_gpu::GpuModule, String> {
    compile_shader_module(file, source, json).map_err(CompileError::into_message)
}

pub(crate) fn compile_shader_module(file: &str, source: &str, json: bool) -> Result<slime_gpu::GpuModule, CompileError> {
    let edition = Manifest::source_edition(Path::new(file))?;
    compile_source_with_edition(source, edition)
        .and_then(|(hir, check)| slime_lower::lower_to_gpu(&module_stem(file), &hir, &check))
        .map_err(|diags| CompileError::Diagnostics(render_diags(file, source, &diags, json)))
}

pub(crate) fn try_compile_shaders(file: &str, source: &str, options: &CompileOptions, json: bool) -> Result<Option<slime_gpu::CompiledGpuBundle>, CompileError> {
    let gpu_mod = compile_shader_module(file, source, json)?;
    if !gpu_mod.functions.iter().any(|f| f.stage.is_some()) {
        return Ok(None);
    }
    compile_gpu_module(&gpu_mod, &BackendLimits::default(), options)
        .map(Some)
        .map_err(|e| CompileError::Diagnostics(render_diags(file, source, &[slime_lower::gpu_diagnostic(e, None)], json)))
}

pub(crate) fn interop_module_name(stem: &str) -> String {
    let mut cleaned: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if cleaned.is_empty() || cleaned.starts_with(|c: char| c.is_ascii_digit()) {
        cleaned.insert_str(0, "slime_");
    }
    cleaned
}

pub(crate) fn try_compile_interop(
    file: &str,
    source: &str,
    abi_exports: AbiExports,
) -> Result<Option<slime_interop::ExportModule>, String> {
    let name = interop_module_name(&module_stem(file));
    let edition = Manifest::source_edition(Path::new(file))?;
    let interop = match compile_source_with_edition(source, edition).and_then(|(hir, check)| {
        match abi_exports {
            AbiExports::ExplicitOnly => slime_lower::lower_exports_to_interop(&name, &hir, &check),
            AbiExports::PublicFallback => slime_lower::lower_to_interop(&name, &hir, &check),
        }
    }) {
        Ok(m) => m,
        Err(diags) => {
            if diags.is_empty() {
                return Ok(None);
            }
            return Err(render_diags(file, source, &diags, false));
        }
    };
    if interop.functions.is_empty() {
        Ok(None)
    } else {
        Ok(Some(interop))
    }
}

/// Execution backend selected for `slime run`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunBackend {
    /// Deterministic MIR Reference Oracle (`slime-vm`).
    Vm,
    /// Native Cranelift JIT (`slime-cranelift`).
    Jit,
    /// Instant-start tiered VM -> Cranelift JIT with parallel compile and mid-loop OSR.
    Tiered,
    /// Ahead-of-time LLVM `-O3` executable (`slime-llvm`).
    Native,
}

/// Execution backend selected for `slime test`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestBackend {
    /// Deterministic MIR Reference Oracle (`slime-vm`).
    Vm,
    /// Native Cranelift JIT (`slime-cranelift`).
    Jit,
}

/// Output target selected for `slime build`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildTarget {
    /// Host native executable (or `.o`/`.a` with `--lib`).
    Native,
    /// Freestanding `wasm32-unknown-unknown` module (or Web cartridge with `--lib`).
    Web,
    /// Zero-allocation browser `AudioWorklet` DSP cartridge (`--lib --target web-worklet`).
    WebWorklet,
    /// Native single-file CLAP 1.2 DSP plugin bundle (`--lib --target clap`).
    Clap,
    /// Native C-ABI library object/archive + `.h` header (`--lib --target c`).
    C,
    /// Apple Swift cartridge (`.xcframework` + `module.modulemap` + `.swift` + `.msl`).
    Swift,
    /// Safe Rust wrapper crate cartridge (`.a` + `Cargo.toml` + `build.rs` + `src/lib.rs`).
    Rust,
    /// Windows x86-64 MSVC COFF library cartridge (`.obj` + `.lib` + `.h` + `.hlsl`).
    WindowsX86_64Msvc,
}


pub(crate) fn next_arg(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("missing value for `{flag}`"))
}

pub(crate) fn parse_non_neg_f64(raw: &str, flag: &str) -> Result<f64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("invalid `{flag}`: empty value"));
    }
    let val: f64 = trimmed
        .parse()
        .map_err(|_| format!("invalid `{flag}` value `{raw}`"))?;
    if !val.is_finite() || val < 0.0 {
        return Err(format!("invalid `{flag}` value `{raw}` (must be finite >= 0)"));
    }
    Ok(val)
}

pub(crate) fn parse_u64_flag(raw: &str, flag: &str) -> Result<u64, String> {
    raw.trim()
        .parse::<u64>()
        .map_err(|_| format!("invalid `{flag}` value `{raw}` (expected non-negative integer bytes)"))
}

pub(crate) fn parse_sims(args: &[String], i: &mut usize) -> Result<usize, String> {
    let raw = next_arg(args, i, "--sims")?;
    raw.parse().map_err(|_| format!("invalid `--sims` value `{raw}`"))
}
