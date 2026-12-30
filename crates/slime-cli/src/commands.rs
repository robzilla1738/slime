//! Implementation of all `slime` CLI subcommands wired directly to the
//! unified 15-crate Slime compiler workspace.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::time::Instant;

use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_db::SlimeDb;
use slime_diagnostics::{
    render_diagnostics_human, render_diagnostics_json, ColorMode, Diagnostic, FileId, RenderConfig,
    SourceMap,
};
use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_interop::{
    build_byte_ledger, diff_size_reports, emit_slime_c_header, emit_slime_mjs_wrapper, emit_ts_declarations,
    format_size_diff_human, validate_c_names, SizeChecks,
    BudgetDecl, ByteBudget, CEmitOptions, TsEmitOptions,
};
use slime_interop::size_report::{
    format_ledger_json_with_checks, format_size_diff_json_with_checks, format_size_json_with_checks,
    format_size_table_with_checks,
};
use slime_llvm::driver::{compile_native_with_units, NativeUnits};
use slime_llvm::{CodegenOptions, OptLevel, Target};
use slime_lower::{
    compile_source_with_edition, compile_to_mir_for_target_with_edition, BuildProfile,
};
use slime_lsp::LspServer;
use slime_mir::{ Module as MirModule, TrapCode, Type as MirType};
use slime_pkg::{compile_package_with_sources, AbiExports, CompilePkgOptions, Manifest, TargetKind};
use slime_syntax::format_source_with_edition;
use slime_vm::{Value, Vm, VmError};

use crate::args::{BuildTarget, RunBackend, TestBackend};
pub(crate) use crate::cartridge::cmd_why;
use crate::cartridge::{
    build_clap_cartridge, build_swift_cartridge, stage_rust_wrapper,
    build_web_worklet_cartridge, build_windows_msvc_cartridge, load_size_report_any,
    rewrite_weak_trap_ir,
};
use crate::templates::{ProjectTemplate, Scaffold};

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
    pub opt: Option<OptLevel>,
    pub codegen_units: Option<usize>,
    pub target_cpu: slime_llvm::TargetCpu,
    pub target_triple: Option<&'a str>,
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

fn append_json_escaped(out: &mut String, s: &str) {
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

fn compile_build_mir(
    file: &str,
    source: &str,
    profile: BuildProfile,
    target: TargetKind,
    json: bool,
) -> Result<MirModule, CompileError> {
    let stem = module_stem(file);
    let edition = Manifest::source_edition(Path::new(file))?;
    let mut mir = compile_to_mir_for_target_with_edition(&stem, source, profile, target.pointer_width(), edition)
        .map_err(|diags| CompileError::Diagnostics(render_diags(file, source, &diags, json)))?;
    slime_lower::verify_mir(&mut mir)
        .map_err(|diags| CompileError::Diagnostics(render_diags(file, source, &diags, json)))?;
    Ok(mir)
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
fn resource_root() -> Option<PathBuf> {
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

fn find_repo_runtime_dir() -> Option<PathBuf> {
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

fn adapter_descriptor_json(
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

fn format_value(val: &Value) -> String {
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

fn format_mir_value_for_main(mir: &MirModule, ty: &MirType, val: &Value, depth: u32) -> String {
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

fn build_result_main_harness(split_result: bool) -> String {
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

fn build_native_args_harness() -> String {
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

fn c_type_for_mir(ty: &MirType) -> Option<&'static str> {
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

fn format_c_f64(v: f64) -> String {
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

fn format_c_f32(v: f32) -> String {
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

fn build_native_harness(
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

fn inject_native_runtime_init(harness: String, llvm_ir: &str, record: bool) -> String {
    let uses_process = llvm_ir.contains("@slime_cap_process_");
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

fn is_llvm_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.'
}

/// Rename LLVM `@main` definition/calls to `@__slime_user_main` when wrapping
/// with a C `main(void)` harness that prints the result and returns 0.
fn rename_llvm_main(llvm_ir: &str) -> String {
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

fn find_repo_bundler() -> Option<PathBuf> {
    let path = resource_root()?.join("tools/bundle_web.mjs");
    path.is_file().then_some(path)
}

/// `slime new <name> [--template app|game|lib]`
pub fn cmd_new(name: &str, scaffold: Scaffold) -> Result<i32, String> {
    if name.trim().is_empty() || name.contains('/') || name.contains('\\') || name == ".." {
        return Err(format!("invalid project name `{name}`"));
    }
    let dir = Path::new(name);
    if dir.exists() {
        return Err(format!("directory `{name}` already exists"));
    }
    let Scaffold::Project(template) = scaffold else {
        let root = resource_root().ok_or("missing Dispatch resources, reinstall the matching SDK")?;
        let files = include_str!("../../../apps/dispatch/example.files");
        let sources = files.lines().map(|rel| {
            let content = fs::read(root.join(rel))
                .map_err(|e| format!("missing Dispatch resource {rel}: {e}"))?;
            Ok((dir.join(rel), content))
        }).collect::<Result<Vec<_>, String>>()?;
        fs::create_dir(dir).map_err(|e| format!("cannot create {name}: {e}"))?;
        for (path, bytes) in sources {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        fs::write(dir.join(".gitignore"), "/target/\n/apps/dispatch/compute/generated/\n")
            .map_err(|e| e.to_string())?;
        println!("Created {name}. Run bash apps/dispatch/start.sh from that directory.");
        return Ok(0);
    };
    fs::create_dir_all(dir).map_err(|e| format!("failed to create `{name}`: {e}"))?;
    fs::write(dir.join("slime.toml"), template.manifest(name))
        .map_err(|e| format!("failed to write slime.toml: {e}"))?;
    fs::write(dir.join(".gitignore"), ProjectTemplate::gitignore())
        .map_err(|e| format!("failed to write .gitignore: {e}"))?;
    let entry = template.entry_file();
    let entry_path = dir.join(entry);
    if let Some(parent) = entry_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    fs::write(&entry_path, template.source(name))
        .map_err(|e| format!("failed to write {entry}: {e}"))?;
    for (rel, content) in template.extra_files(name) {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
        }
        fs::write(&p, content).map_err(|e| format!("failed to write {rel}: {e}"))?;
    }
    println!("Created Slime project `{name}` ({entry}).");
    Ok(0)
}

/// `slime check <file|pkg> [--locked] [--offline] [--json]`
/// Keep structured labels and suggestions until publication. A resident
/// check may have relocated the source since the last complete analysis.
pub(crate) struct PackageCheck {
    name: String,
    count: usize,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

impl PackageCheck {
    pub(crate) fn new(pkg: &slime_pkg::CompiledPackage) -> Self {
        let mut diagnostics = pkg.graph.warnings.clone();
        diagnostics.extend_from_slice(pkg.hir.diagnostics.as_slice());
        diagnostics.extend_from_slice(pkg.check.diagnostics.as_slice());
        Self {
            name: pkg.graph.root_name.clone(),
            count: pkg.graph.packages.len(),
            diagnostics,
        }
    }

    pub(crate) fn render(&self, sources: &SourceMap, json: bool) -> String {
        // Preserve the one-shot success shape used by existing clients.
        // Watch events always include a diagnostics array to clear old warnings.
        if json && self.diagnostics.is_empty() {
            return format!(
                r#"{{"ok":true,"package":"{}","packages":{}}}"#,
                json_escape(&self.name), self.count
            );
        }
        self.watch_report(sources, json)
    }

    pub(crate) fn watch_report(&self, sources: &SourceMap, json: bool) -> String {
        let diagnostics = render_mapped_diags(sources, &self.diagnostics, json);
        if !json {
            return diagnostics;
        }
        format!(
            r#"{{"ok":true,"package":"{}","packages":{},"diagnostics":{diagnostics}}}"#,
            json_escape(&self.name),
            self.count
        )
    }
}

fn stale_lockfile_warning(
    pkg_dir: &Path,
    actual: &slime_pkg::Lockfile,
    target: TargetKind,
) -> Option<Diagnostic> {
    let lock_path = pkg_dir.join("slime.lock");
    if !lock_path.is_file() {
        return None;
    }
    let expected = match slime_pkg::Lockfile::load(&lock_path) {
        Ok(lock) => lock,
        Err(err) => {
            return Some(Diagnostic::warning(format!(
                "slime.lock is invalid or unreadable ({err}); run `slime build` to refresh it"
            )));
        }
    };
    let errs = slime_pkg::verify_lockfile_for_target(actual, &expected, target).err()?;
    Some(Diagnostic::warning(format!(
        "slime.lock is out of date: {} (run `slime build` to update or `slime check --locked` to enforce)",
        errs.join("; ")
    )))
}

fn lockfile_update_note(lock_path: &Path, next: &slime_pkg::Lockfile) -> Option<String> {
    let next_toml = next.to_toml();
    match fs::read_to_string(lock_path) {
        Ok(prev) if prev == next_toml => None,
        Ok(_) => Some(format!("note: updated stale {}", lock_path.display())),
        Err(_) => Some(format!("note: wrote {}", lock_path.display())),
    }
}

pub fn cmd_check(file: &str, locked: bool, offline: bool, json: bool) -> Result<i32, String> {
    if let Some(pkg_dir) = resolve_package_dir(file) {
        let opts = CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Dev,
            locked,
            offline,
            ..Default::default()
        };
        let mut sources = SourceMap::new();
        return match compile_package_with_sources(&pkg_dir, &opts, &mut sources) {
            Ok(pkg) => {
                let mut check = PackageCheck::new(&pkg);
                if !locked {
                    if let Some(warning) = stale_lockfile_warning(&pkg_dir, &pkg.lockfile, opts.target) {
                        check.diagnostics.push(warning);
                    }
                }
                let report = check.render(&sources, json);
                if json {
                    println!("{report}");
                } else {
                    eprint!("{report}");
                    println!(
                        "ok: package `{}` ({} package(s) checked, 0 errors)",
                        pkg.graph.root_name,
                        pkg.graph.packages.len()
                    );
                }
                Ok(0)
            }
            Err(diags) => {
                if json {
                    println!("{}", render_mapped_diags(&sources, &diags, true));
                } else {
                    eprint!("{}", render_mapped_diags(&sources, &diags, false));
                }
                Ok(1)
            }
        };
    }
    let source = read_source(file)?;
    let diags = SlimeDb::check_once(
        file, &source, TargetKind::Native, Manifest::source_edition(Path::new(file))?,
    );
    let has_errors = diags
        .iter()
        .any(|d| d.severity == slime_diagnostics::Severity::Error);
    if json {
        let mut sources = SourceMap::new();
        sources.add_file(file, source);
        slime_hir::register_std_sources(&mut sources);
        println!("{}", render_mapped_diags(&sources, &diags, true));
    } else if !diags.is_empty() {
        eprint!("{}", render_diags(file, &source, &diags, false));
    } else {
        println!("ok: {file} (0 errors, 0 warnings)");
    }
    Ok(if has_errors { 1 } else { 0 })
}

pub(crate) fn file_diagnostics(file: &str, source: &str, edition: slime_pkg::Edition) -> (Vec<Diagnostic>, SlimeDb, FileId) {
    let mut db = SlimeDb::new();
    let report = db.set_file_with_edition(file, source, TargetKind::Native, edition);
    let mut diags = db.diagnostics(report.file);
    if let Some(hir) = db.hir(report.file) {
        slime_hir::check_unresolved_imports(hir, &mut diags);
    }
    (diags, db, report.file)
}

/// Summary of formatting a single file or package directory.
#[derive(Clone, Debug)]
pub(crate) struct FmtReport {
    pub files: usize,
    pub changed: usize,
    pub errors: usize,
    pub modified_files: Vec<String>,
    pub error_messages: Vec<String>,
}

impl FmtReport {
    pub(crate) fn to_json(&self, check: bool) -> String {
        let modified = self
            .modified_files
            .iter()
            .map(|p| format!("\"{}\"", json_escape(p)))
            .collect::<Vec<_>>()
            .join(",");
        let errs = self
            .error_messages
            .iter()
            .map(|m| format!("\"{}\"", json_escape(m)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"schema_version":1,"check":{check},"files":{},"changed":{},"errors":{},"modified":[{modified}],"messages":[{errs}]}}"#,
            self.files, self.changed, self.errors
        )
    }
}

/// Formats or checks a single `.slime` file, directory, or `slime.toml` package canonically,
/// verifying idempotence (`fmt(fmt(src)) == fmt(src)`).
pub(crate) fn fmt_path(raw: &str, check: bool) -> Result<FmtReport, String> {
    let files = crate::fix::collect_target_files(raw)?;
    let mut rep = FmtReport {
        files: files.len(),
        changed: 0,
        errors: 0,
        modified_files: Vec::new(),
        error_messages: Vec::new(),
    };
    for file in &files {
        let label = file.display().to_string();
        let source = read_source(&label)?;
        let edition = Manifest::source_edition(file)?;
        let formatted = match format_source_with_edition(&source, edition) {
            Ok(s) => s,
            Err(diags) => {
                rep.errors += 1;
                rep.error_messages
                    .push(render_diags(&label, &source, &diags, false));
                continue;
            }
        };
        match format_source_with_edition(&formatted, edition) {
            Ok(twice) if twice != formatted => {
                rep.errors += 1;
                rep.error_messages
                    .push(format!("{label}: formatter is not idempotent"));
                continue;
            }
            Ok(_) => {}
            Err(diags) => {
                rep.errors += 1;
                rep.error_messages
                    .push(render_diags(&label, &formatted, &diags, false));
                continue;
            }
        }
        if formatted != source {
            rep.changed += 1;
            rep.modified_files.push(label.clone());
            if !check {
                fs::write(file, formatted)
                    .map_err(|e| format!("failed to write `{label}`: {e}"))?;
            }
        }
    }
    Ok(rep)
}

/// `slime fmt <file|dir|slime.toml> [--check] [--json]`
pub fn cmd_fmt(path: &str, check: bool, json: bool) -> Result<i32, String> {
    let rep = fmt_path(path, check)?;
    if json {
        println!("{}", rep.to_json(check));
        return Ok(if rep.errors > 0 || (check && rep.changed > 0) {
            1
        } else {
            0
        });
    }
    for msg in &rep.error_messages {
        eprint!("{msg}");
    }
    if check {
        for f in &rep.modified_files {
            eprintln!("diff: {f} requires formatting");
        }
        if rep.errors == 0 && rep.changed == 0 {
            if rep.files == 1 {
                println!("ok: {path} is formatted");
            } else {
                println!("ok: {} file(s) formatted", rep.files);
            }
            return Ok(0);
        }
        return Ok(1);
    }
    if rep.changed > 0 {
        for f in &rep.modified_files {
            println!("formatted: {f}");
        }
    } else if rep.errors == 0 {
        println!("unchanged: {path}");
    }
    Ok(if rep.errors > 0 { 1 } else { 0 })
}

/// Execute a function with the provider grants selected by `slime run`.
#[allow(clippy::too_many_arguments)]
pub fn cmd_run(
    record_clock: bool,
    record_mode_opt: Option<&str>,
    record_policy_opt: Option<&str>,
    record_out_opt: Option<&str>,
    io_cfg: &crate::cap_providers::RunIoConfig,
    file: &str,
    func_opt: Option<&str>,
    raw_args: &[String],
    backend: RunBackend,
    jit_verify: bool,
    save_run: Option<&str>,
    no_record: bool,
    json: bool,
) -> Result<i32, String> {
    let mut sources = SourceMap::new();
    let (lockfile, mir, _loaded_libs, native_links, source_bytes) = if let Some(pkg_dir) = resolve_package_dir(file) {
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked: false,
                offline: false,
                ..Default::default()
            },
            &mut sources,
        )
        .map_err(|diags| render_mapped_diags(&sources, &diags, json))?;
        if !pkg.graph.warnings.is_empty() {
            eprint!("{}", render_mapped_diags(&sources, &pkg.graph.warnings, false));
        }
        let links = crate::ffi_links::collect_trusted_links(&pkg.graph)?;
        #[cfg(any(unix, windows))]
        let libs = crate::ffi_links::preload_trusted_links_with_paths(&pkg.graph)?;
        #[cfg(not(any(unix, windows)))]
        let libs = crate::ffi_links::preload_trusted_links(&pkg.graph)?;
        let bytes = pkg.lockfile.to_toml().into_bytes();
        (Some(pkg.lockfile), pkg.mir, libs, links, bytes)
    } else {
        let source = read_source(file)?;
        let mir = compile_verified_mir(file, &source)?;
        let bytes = source.as_bytes().to_vec();
        sources.add_file(file, source);
        slime_hir::register_std_sources(&mut sources);
        (None, mir, Vec::new(), Vec::new(), bytes)
    };
    let explicit_record_mode = match record_mode_opt {
        Some(raw) => Some(slime_replay::policy::RecordMode::parse(raw)?),
        None => None,
    };
    // Default recording is strictly OFF unless explicitly requested via `--record failed|all`,
    // `--save-run`, or `--record-clock`.
    let legacy_trace_enabled = !no_record
        && explicit_record_mode != Some(slime_replay::policy::RecordMode::Off)
        && (save_run.is_some() || record_clock);
    let target_name = match func_opt {
        Some(n) => n.to_owned(),
        None => {
            if mir.func_by_name("main").is_some() {
                "main".to_owned()
            } else {
                mir.functions
                    .iter()
                    .find(|f| f.param_count == 0 && f.gpu_stage.is_none())
                    .map(|f| f.name.clone())
                    .ok_or_else(|| "no `main` or 0-arg function found (specify `--fn <name>`)".to_owned())?
            }
        }
    };
    let func = mir
        .func_by_name(&target_name)
        .ok_or_else(|| format!("function `{target_name}` not found in `{file}`"))?;
    if raw_args.len() != func.param_count {
        return Err(format!(
            "function `{target_name}` expects {} arg(s), got {}",
            func.param_count,
            raw_args.len()
        ));
    }
    let param_tys: Vec<MirType> = func
        .locals
        .iter()
        .take(func.param_count)
        .map(|l| l.ty.clone())
        .collect();
    let ret_ty = func.ret_ty.clone();
    let mut vals = Vec::with_capacity(raw_args.len());
    for (spec, ty) in raw_args.iter().zip(param_tys.iter()) {
        vals.push(parse_typed_arg(spec, ty)?);
    }

    let has_stdio = func.needs.contains("Stdio");
    let binary_stdout = has_stdio && io_cfg.mode == crate::cap_providers::IoMode::Os && mir.functions.iter().any(|f| {
        f.blocks.iter().any(|b| b.stmts.iter().any(|s| matches!(s,
            slime_mir::Statement::CapabilityCall { cap, method, .. }
                if cap == "Stdio" && method == "write_bytes")))
    });
    if binary_stdout && json {
        return Err("Stdio.write_bytes needs exclusive access to stdout. Remove --json".into());
    }
    let has_print = binary_stdout || mir.functions.iter().any(|f| {
        f.blocks
            .iter()
            .any(|b| b.stmts.iter().any(|s| matches!(s, slime_mir::Statement::Print { .. })))
    });
    let finish_run = |caps: &crate::cap_providers::HostCapabilities, value: &Value| -> Result<(), String> {
        caps.flush_io_log(io_cfg)?;
        if !json && matches!(ret_ty, MirType::Enum(id)
            if mir.enums[id.0 as usize].variants.get(1).is_some_and(|v| v.name == "Err"))
        {
            caps.report_denied_grants(value);
        }
        Ok(())
    };
    let result_eid = if target_name == "main" {
        slime_llvm::result_main::result_enum_id(&mir, &ret_ty)
    } else {
        None
    };
    let result_ok_is_unit = result_eid
        .map(|eid| slime_llvm::result_main::result_ok_type(&mir, eid) == MirType::Unit)
        .unwrap_or(false);
    let handle_main_result = |v: &Value, printed: &str| -> Result<Option<i32>, String> {
        let Some(eid) = result_eid else { return Ok(None) };
        if json || binary_stdout {
            return Ok(None);
        }
        let Value::Enum { variant, payload, .. } = v else { return Ok(None) };
        if !printed.is_empty() {
            print!("{printed}");
        }
        if *variant == 1 {
            let err_ty = slime_llvm::result_main::result_err_type(&mir, eid);
            let msg = if let Some(pv) = payload.first() {
                format_mir_value_for_main(&mir, &err_ty, pv, 0)
            } else {
                "()".to_owned()
            };
            eprintln!("error: {msg}");
            return Ok(Some(1));
        }
        let ok_ty = slime_llvm::result_main::result_ok_type(&mir, eid);
        if ok_ty != MirType::Unit {
            if let Some(pv) = payload.first() {
                println!("{}", format_mir_value_for_main(&mir, &ok_ty, pv, 0));
            }
        }
        Ok(Some(0))
    };
    // Only the target function's reachable call graph decides whether Net
    // needs the TLS RPC sidecar. Importing `std.http` for `serve` also pulls
    // client helpers carrying `Tls` calls into the MIR module; scanning every
    // function would route server-only sockets through the sidecar and lose
    // direct host descriptors for readiness parking.
    let (live_for_tls, _) = slime_mir::tree_shake(&mir, &[func.id]);
    let uses_tls = live_for_tls.functions.iter().any(|f| {
        f.blocks.iter().any(|b| {
            b.stmts.iter().any(|s| {
                matches!(s, slime_mir::Statement::CapabilityCall { cap, .. } if cap == "Tls")
            })
        })
    });
    let mut run_io_cfg = io_cfg.clone();
    run_io_cfg.use_native_net_tls = uses_tls && io_cfg.mode == crate::cap_providers::IoMode::Os;
    let start = Instant::now();
    let (backend_name, val_str, val_json, printed) = match backend {
        RunBackend::Vm => {
            let mut vm = Vm::new(&mir);
            // `slime run` should not truncate real-world programs (e.g. large HTTP bodies)
            // at the unit-test default step budget; JIT and native have no step limit.
            vm.config.max_steps = u64::MAX;
            #[cfg(any(unix, windows))]
            crate::ffi_links::register_mir_externs_for_vm(&mut vm, &mir, &_loaded_libs)?;
            let mut host_caps = crate::cap_providers::HostCapabilities::from_config(&run_io_cfg)?;
            let mut observed = crate::v05_cli::VmRecording::new(&mir, &sources, 0);
            observed.lockfile = lockfile.as_ref();
            observed.record_clock = record_clock;
            let hook = observed.trace.hook(legacy_trace_enabled);
            match vm.call_by_name_with_caps(&target_name, vals, &mut host_caps, hook) {
                Ok(v) => {
                    finish_run(&host_caps, &v)?;
                    let stdout = vm.take_stdout();
                    if let Some(code) = handle_main_result(&v, &stdout)? {
                        return Ok(code);
                    }
                    if legacy_trace_enabled {
                        if let Some(save_raw) = save_run {
                            let save_override = Some(save_raw).filter(|s| !s.is_empty());
                            if let Err(e) = crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
                                observed: Some(&observed),
                                save_path: save_override,
                                file,
                                func: &target_name,
                                args: raw_args,
                                is_trap: false,
                                trap_kind: slime_debug::TrapKind::Assertion,
                                trap_code: "OK",
                                message: "ok",
                                line: 1,
                                col: 1,
                                stdout: &stdout,
                                cap_trace: host_caps.recorded_calls(),
                            }) {
                                if !json {
                                    eprintln!("warning: failed to save .slimerun: {e}");
                                }
                            }
                        }
                    }
                    ("vm", format_value(&v), value_to_json(&v), stdout)
                }
                Err(VmError::Trap { code, message, span }) => {
                    let stdout = vm.take_stdout();
                    if !json && !stdout.is_empty() {
                        print!("{stdout}");
                    }
                    let mut saved_note = String::new();
                    if legacy_trace_enabled {
                        observed.trap(&vm, span, &target_name);
                        let save_override = save_run.filter(|s| !s.is_empty());
                        let trap_kind = recorded_trap_kind(code);
                        let code_s = format!("{code:?}");
                        match crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
                            observed: Some(&observed),
                            save_path: save_override,
                            file,
                            func: &target_name,
                            args: raw_args,
                            is_trap: true,
                            trap_kind,
                            trap_code: &code_s,
                            message: &message,
                            line: 0,
                            col: 0,
                            stdout: &stdout,
                            cap_trace: host_caps.recorded_calls(),
                        }) {
                            Ok(p) => saved_note = format!(" (saved .slimerun: {})", p.display()),
                            Err(e) => {
                                saved_note = format!(" (failed to save .slimerun: {e})");
                                if !json {
                                    eprintln!("warning: failed to save .slimerun: {e}");
                                }
                            }
                        }
                    } else if let Some(mode) = explicit_record_mode {
                        let handler_fn = if mir.func_by_name("handle_request").is_some() {
                            "handle_request"
                        } else {
                            &target_name
                        };
                        match crate::v05_cli::request::record_service_run_if_enabled(
                            crate::v05_cli::request::ServiceRecording {
                                mode,
                                policy_path: record_policy_opt,
                                out_path: record_out_opt,
                            },
                            file,
                            handler_fn,
                            &mir,
                            &source_bytes,
                            true,
                        ) {
                            Ok(Some(p)) => saved_note = format!(" (saved .slimerun: {p})"),
                            Ok(None) => {}
                            Err(e) => saved_note = format!(" (failed to save .slimerun: {e})"),
                        }
                    }
                    let loc = format_source_loc(&sources, span);
                    return Err(format!("vm trap {code:?} ({}): {message}{loc}{saved_note}", code as u32));
                }
                Err(e) => {
                    let stdout = vm.take_stdout();
                    if !json && !stdout.is_empty() {
                        print!("{stdout}");
                    }
                    return Err(format_trap_spans(&e.to_string(), &sources));
                }
            }
        }
        RunBackend::Jit => {
            let mut jit_opts = JitOptions {
                verify_mode: VerifyMode::Full,
                ..JitOptions::default()
            };
            if jit_verify {
                jit_opts = jit_opts.with_verify(true);
            }
            #[cfg(any(unix, windows))]
            let mut mir_jit = mir.clone();
            #[cfg(not(any(unix, windows)))]
            let mir_jit = mir.clone();
            #[cfg(any(unix, windows))]
            crate::ffi_links::assign_mir_extern_libs(&mut mir_jit, &_loaded_libs);
            let mut host_caps = crate::cap_providers::HostCapabilities::from_config(&run_io_cfg)?;
            let mut session = LiveSession::new(mir_jit, jit_opts).map_err(|e| e.to_string())?;
            match session.call_by_name_with_caps(&target_name, vals, &mut host_caps) {
                Ok(v) => {
                    finish_run(&host_caps, &v)?;
                    let stdout = session.take_stdout();
                    if let Some(code) = handle_main_result(&v, &stdout)? {
                        return Ok(code);
                    }
                    ("jit", format_value(&v), value_to_json(&v), stdout)
                }
                Err(e) => {
                    let stdout = session.take_stdout();
                    if !json && !stdout.is_empty() {
                        print!("{stdout}");
                    }
                    return Err(format_trap_spans(&e.to_string(), &sources));
                }
            }
        }
        RunBackend::Native => {
            let use_result_wrapper = result_eid.is_some() && !json && !binary_stdout;
            let opts = CodegenOptions {
                target: Target::Native,
                opt_level: OptLevel::O3,
                // The native harness calls this exact function, including a
                // private entry that the module's tests and exports never use.
                wasm_exports: vec![target_name.clone()],
                result_main: use_result_wrapper.then_some(!result_ok_is_unit),
                ..CodegenOptions::default()
            };
            let emitted = slime_llvm::emit::emit_module_with_trap_sources(&mir, &opts, None, Some(&sources))
                .map_err(|e| e.to_string())?;
            // The harness owns C main even when --fn reaches Slime main
            // indirectly through another function.
            let entry_sym = if target_name == "main" { "__slime_user_main" } else { &target_name };
            let ir_owned = if mir.func_by_name("main").is_some() {
                rename_llvm_main(&emitted.llvm_ir)
            } else {
                emitted.llvm_ir
            };
            let split_result = if use_result_wrapper {
                has_print && !result_ok_is_unit
            } else {
                has_print && ret_ty != MirType::Unit
            };
            let harness = if use_result_wrapper {
                build_result_main_harness(split_result)
            } else {
                build_native_harness(entry_sym, &param_tys, &ret_ty, &vals, has_print, split_result, false)?
            };
            let harness = inject_native_runtime_init(harness, &ir_owned, false);
            let bin = std::env::temp_dir().join(format!(
                "slime_run_{}_{}",
                module_stem(file),
                std::process::id()
            ));
            let res_file = std::env::temp_dir().join(format!(
                "slime_run_res_{}_{}.txt",
                module_stem(file),
                std::process::id()
            ));
            let _ = slime_llvm::driver::compile_native_with_links(&ir_owned, &bin, &opts, Some(&harness), false, &native_links)
                .map_err(|e| e.to_string())?;
            let mut proc = ProcessCommand::new(&bin);
            proc.stdin(std::process::Stdio::inherit());
            if binary_stdout {
                proc.stdout(std::process::Stdio::inherit());
            }
            io_cfg.apply_native_env(&mut proc);
            if split_result {
                proc.arg(&res_file);
            }
            let out_res = proc.output();
            let _ = fs::remove_file(&bin);
            let result_raw = if split_result {
                let text = fs::read_to_string(&res_file).ok();
                let _ = fs::remove_file(&res_file);
                text
            } else {
                None
            };
            let out = out_res.map_err(|e| format!("failed to execute native binary: {e}"))?;
            if !out.status.success() {
                let code = out.status.code().unwrap_or(1);
                let stdout = String::from_utf8_lossy(&out.stdout);
                if !json && !stdout.is_empty() {
                    print!("{stdout}");
                }
                if use_result_wrapper && code == 1 && !out.stderr.is_empty() {
                    let _ = std::io::Write::write_all(&mut std::io::stderr(), &out.stderr);
                    return Ok(1);
                }
                if code >= 100 {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    if !stderr.trim().is_empty() {
                        return Err(stderr.trim_end().to_owned());
                    }
                    return Err(format!(
                        "native trap code {} ({:?})",
                        code - 100,
                        TrapCode::from_u32((code - 100) as u32)
                    ));
                }
                return Err(format!(
                    "native run failed (exit {code}): {}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            if !out.stderr.is_empty() {
                let _ = std::io::Write::write_all(&mut std::io::stderr(), &out.stderr);
            }
            let raw = String::from_utf8_lossy(&out.stdout).into_owned();
            if use_result_wrapper {
                if !raw.is_empty() {
                    print!("{raw}");
                }
                if let Some(res_txt) = result_raw.filter(|_| !result_ok_is_unit) {
                    if !res_txt.is_empty() {
                        print!("{res_txt}");
                    }
                }
                return Ok(0);
            }
            if has_print && ret_ty == MirType::Unit {
                ("native", "()".to_owned(), "null".to_owned(), raw)
            } else {
                let (val_src, printed_out) = if split_result {
                    (result_raw.unwrap_or_default(), raw)
                } else {
                    (raw, String::new())
                };
                let s = val_src.trim().to_owned();
                let is_json_num = !s.starts_with('+') && s.parse::<f64>().is_ok_and(f64::is_finite);
                let js = if is_json_num || s == "true" || s == "false" || s == "null" {
                    s.clone()
                } else {
                    format!("\"{}\"", json_escape(&s))
                };
                ("native", s, js, printed_out)
            }
        }
    };
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let recorded_path = if let Some(mode) = explicit_record_mode {
        let handler_fn = if mir.func_by_name("handle_request").is_some() {
            "handle_request"
        } else {
            &target_name
        };
        let is_failed = val_str != "0" && target_name == "main" && ret_ty == MirType::I32;
        crate::v05_cli::request::record_service_run_if_enabled(
            crate::v05_cli::request::ServiceRecording {
                mode,
                policy_path: record_policy_opt,
                out_path: record_out_opt,
            },
            file,
            handler_fn,
            &mir,
            &source_bytes,
            is_failed,
        )?
    } else {
        None
    };
    if json {
        let extra = if let Some(mode) = explicit_record_mode {
            let rec_j = recorded_path
                .as_deref()
                .map(|p| format!("\"{}\"", json_escape(p)))
                .unwrap_or_else(|| "null".to_owned());
            format!(",\"schema_version\":1,\"command\":\"run\",\"record_mode\":\"{}\",\"recording\":{rec_j},\"error_code\":\"OK\"", mode.as_str())
        } else {
            String::new()
        };
        println!(
            "{{\"backend\":\"{backend_name}\",\"fn\":\"{}\",\"result\":{val_json},\"stdout\":\"{}\",\"elapsed_ms\":{elapsed_ms:.3}{extra}}}",
            json_escape(&target_name),
            json_escape(&printed)
        );
    } else if binary_stdout {
        // The stream belongs to the program. Appending a formatted return
        // value (including Unit) would silently corrupt a binary protocol.
        print!("{printed}");
    } else if !printed.is_empty() {
        print!("{printed}");
        if ret_ty != MirType::Unit {
            println!("{val_str}");
        }
    } else {
        println!("{val_str}");
    }
    Ok(0)
}

fn format_source_loc(sources: &slime_diagnostics::SourceMap, span: slime_mir::Span) -> String {
    if span.is_synthetic() {
        return String::new();
    }
    let Some(file) = sources.get(slime_diagnostics::FileId(span.file)) else {
        return String::new();
    };
    let pos = file.line_col(span.start);
    format!(" at {}:{}:{}", file.name(), pos.line, pos.column)
}

fn format_trap_spans(message: &str, sources: &slime_diagnostics::SourceMap) -> String {
    let Some(idx) = message.rfind(" at file#") else {
        return message.to_owned();
    };
    let tail = &message[idx + " at file#".len()..];
    let Some((file_s, rest)) = tail.split_once(':') else {
        return message.to_owned();
    };
    let Some((start_s, end_s)) = rest.split_once("..") else {
        return message.to_owned();
    };
    let (Ok(file_id), Ok(start), Ok(end)) = (
        file_s.parse::<u32>(),
        start_s.parse::<u32>(),
        end_s.trim_end().parse::<u32>(),
    ) else {
        return message.to_owned();
    };
    let loc = format_source_loc(sources, slime_mir::Span::new(file_id, start, end));
    if loc.is_empty() {
        message.to_owned()
    } else {
        format!("{}{loc}", &message[..idx])
    }
}

fn recorded_trap_kind(code: TrapCode) -> slime_debug::TrapKind {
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

/// Shared in-process `slime test --plan --json` entry point for CLI and MCP.
pub(crate) fn test_plan_render(file: &str, offline: bool) -> Result<(i32, String), String> {
    let start = Instant::now();
    let mut program = match compile_tests(file, false, offline, true, false, false) {
        Ok(program) => program,
        Err(CompileError::Diagnostics(diagnostics)) => return Ok((1, diagnostics)),
        Err(error) => return Err(error.into_message()),
    };
    let mut summary = String::new();
    let code = run_tests(
        0,
        &mut program,
        file,
        &[],
        None,
        1,
        TestBackend::Vm,
        false,
        false,
        64,
        0,
        None,
        true,
        crate::test_plan::Mode::Observe,
        true,
        start,
        &mut summary,
    )?;
    Ok((code, summary))
}

/// `slime test <file|pkg> [--filter PAT] [--backend vm|jit] [--jit-verify] [--gpu-oracle] [--fuzz-cases N] [--seed S] [--locked] [--offline] [--json]`
#[allow(clippy::too_many_arguments)]
pub fn cmd_test(
    sims: usize,
    file: &str,
    filter: &[String],
    max_steps: Option<u64>,
    jobs: usize,
    backend: TestBackend,
    jit_verify: bool,
    gpu_oracle: bool,
    fuzz_cases: usize,
    seed: u64,
    locked: bool,
    offline: bool,
    save_run: Option<&str>,
    no_record: bool,
    plan: crate::test_plan::Mode,
    watch: bool,
    json: bool,
) -> Result<i32, String> {
    let execute = |program: &mut TestProgram, start, summary: &mut String| {
        run_tests(sims, program, file, filter, max_steps, jobs, backend, jit_verify, gpu_oracle, fuzz_cases,
                  seed, save_run, no_record, plan, json, start, summary)
    };
    let compile = || compile_tests(file, locked, offline, json, watch, gpu_oracle);
    if watch {
        return crate::test_watch::run(
            file,
            json,
            crate::test_watch::Mode::Tests,
            || compile().map_err(CompileError::into_message),
            execute,
        );
    }
    let start = Instant::now();
    let mut program = match compile() {
        Ok(program) => program,
        Err(CompileError::Diagnostics(diagnostics)) if json => {
            println!("{diagnostics}");
            return Ok(1);
        }
        Err(error) => return Err(error.into_message()),
    };
    let mut summary = String::new();
    let code = execute(&mut program, start, &mut summary)?;
    if json { println!("{summary}"); }
    Ok(code)
}

pub(crate) struct TestProgram {
    pub mir: MirModule,
    pub sources: SourceMap,
    pub lockfile: Option<slime_pkg::Lockfile>,
    pub inputs: crate::source_watch::Inputs,
    pub bodies: crate::test_plan::BodyCache,
    // Valid across TestProgram::patch because closed_leaf and patch_release
    // never alter StaticBytes literals, is_step flags, or parking intrinsics.
    vm_cache: Option<slime_vm::VmImageCache>,
    pub(crate) pending_empty: Option<(u64, usize)>,
    ast_names: Vec<(String, Option<u64>)>,
    pub(crate) gpu: Option<slime_gpu::GpuModule>,
    #[cfg(any(unix, windows))]
    _loaded_libs: Vec<(String, std::sync::Arc<slime_cranelift::trampoline::DynamicLib>)>,
    #[cfg(not(any(unix, windows)))]
    _loaded_libs: Vec<()>,
}

enum CompileError {
    Diagnostics(String),
    Other(String),
}

impl CompileError {
    fn into_message(self) -> String {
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

#[cfg(test)]
pub(crate) fn compile_tests_for_watch(file: &str) -> Result<TestProgram, String> {
    compile_tests(file, false, true, true, true, false).map_err(CompileError::into_message)
}

fn compile_tests(
    file: &str,
    locked: bool,
    offline: bool,
    json: bool,
    watch: bool,
    gpu_oracle: bool,
) -> Result<TestProgram, CompileError> {
    let mut inputs = crate::source_watch::Inputs::default();
    let mut sources = SourceMap::new();
    let mut lockfile = None;
    let (ast_names, mir, gpu, _loaded_libs): (Vec<_>, _, _, Vec<_>) = if let Some(pkg_dir) = resolve_package_dir(file) {
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked,
                offline,
                ..Default::default()
            },
            &mut sources,
        )
        .map_err(|diags| CompileError::Diagnostics(render_mapped_diags(&sources, &diags, json)))?;
        if !pkg.graph.warnings.is_empty() {
            eprint!("{}", render_mapped_diags(&sources, &pkg.graph.warnings, false));
        }
        #[cfg(any(unix, windows))]
        let libs = crate::ffi_links::preload_trusted_links_with_paths(&pkg.graph)?;
        #[cfg(not(any(unix, windows)))]
        let libs = crate::ffi_links::preload_trusted_links(&pkg.graph)?;
        if watch {
            inputs = crate::source_watch::Inputs::package(&pkg, locked)?;
        }
        lockfile = Some(pkg.lockfile);
        (pkg.hir.tests.iter().map(|t| (t.name.clone(), pkg.hir.def(t.def_id).and_then(|d| d.attrs.max_steps))).collect(), pkg.mir, pkg.gpu, libs)
    } else {
        let source = if watch {
            crate::source_watch::read_watched_text(file)?
        } else {
            read_source(file)?
        };
        let edition = Manifest::source_edition(Path::new(file))?;
        let render = |diags: Vec<Diagnostic>| {
            CompileError::Diagnostics(render_diags(file, &source, &diags, json))
        };
        let (hir, check) = slime_lower::compile_source_for_target_with_edition(
            &source, TargetKind::Native.pointer_width(), edition,
        ).map_err(render)?;
        let mut mir = slime_lower::lower_to_mir_with_profile(
            &module_stem(file), &hir, &check, BuildProfile::Dev,
        ).map_err(render)?;
        slime_lower::verify_mir(&mut mir).map_err(render)?;
        if watch {
            inputs = crate::source_watch::Inputs::single(file, &source, edition, Some(&mir))?;
            inputs.track_requests(Some(&check));
        }
        let gpu = gpu_oracle.then(|| {
            slime_lower::lower_to_gpu(&module_stem(file), &hir, &check).map_err(render)
        }).transpose()?;
        let names = hir.tests.iter().map(|t| (t.name.clone(), hir.def(t.def_id).and_then(|d| d.attrs.max_steps))).collect();
        sources.add_file(file, source);
        slime_hir::register_std_sources(&mut sources);
        (names, mir, gpu, Vec::new())
    };
    Ok(TestProgram { bodies: Default::default(), vm_cache: None, pending_empty: None, mir, sources, lockfile, inputs, ast_names, gpu, _loaded_libs })
}

#[allow(clippy::too_many_arguments)]
fn run_tests(
    sims: usize,
    program: &mut TestProgram,
    file: &str,
    filter: &[String],
    max_steps: Option<u64>,
    jobs: usize,
    backend: TestBackend,
    jit_verify: bool,
    gpu_oracle: bool,
    fuzz_cases: usize,
    seed: u64,
    save_run: Option<&str>,
    no_record: bool,
    plan: crate::test_plan::Mode,
    json: bool,
    total_start: Instant,
    summary: &mut String,
) -> Result<i32, String> {
    let TestProgram { bodies, vm_cache, pending_empty, inputs, ast_names, mir, sources, lockfile, gpu, _loaded_libs } = program;
    let (ast_names, mir, sources, lockfile, _loaded_libs) = (&*ast_names, &*mir, &*sources, &*lockfile, &*_loaded_libs);
    let mut tests = Vec::new();
    let mut budgets = Vec::new();
    for f in &mir.functions {
        if !f.name.starts_with("__test_") {
            continue;
        }
        let idx = f
            .name
            .strip_prefix("__test_")
            .and_then(|s| s.split('_').next())
            .and_then(|n| n.parse::<usize>().ok());
        let (label, attr) = idx.and_then(|i| ast_names.get(i).cloned())
            .unwrap_or_else(|| (f.name.clone(), None));
        if !filter.is_empty() && !filter.iter().any(|pat| label.contains(pat)) {
            continue;
        }
        budgets.push(match max_steps.or(attr).unwrap_or(100_000_000) {
            0 => u64::MAX,
            n => n,
        });
        tests.push((label, f.name.clone(), f.id));
    }

    if sims > 0 {
        if mir.contains_secrets || !mir.extern_fns.is_empty() || mir.functions.iter().any(|f| f.is_fast_math) {
            return Err("--sims requires deterministic modules without secrets, fast math or foreign calls".into());
        }
        if tests.is_empty() {
            return Err("--sims selected no tests".into());
        }
        for (label, name, id) in &tests {
            if mir.forall_tests.contains_key(name) || !mir.functions[id.index()].needs.is_empty() {
                return Err(format!("--sims requires plain VM tests without capabilities: {label}"));
            }
        }
    }

    let backend_name = match backend {
        TestBackend::Vm => "vm",
        TestBackend::Jit => "jit",
    };
    let mut jit_opts = JitOptions {
        verify_mode: VerifyMode::Full,
        ..JitOptions::default()
    };
    if jit_verify {
        jit_opts = jit_opts.with_verify(true);
        jit_opts.opt_level = "none";
    }
    let effective_verify = backend == TestBackend::Jit && jit_opts.verify_memory;

    use crate::test_plan::{Mode, Plan};
    let can_plan = sims == 0 && plan != Mode::Full && backend == TestBackend::Vm
        && !gpu_oracle && filter.is_empty() && save_run.is_none();
    // Opening the store invalidates prior verdicts before execution. An
    // empty watched suite executes nothing, so defer eviction to publication.
    let mut cache = if can_plan && tests.is_empty() && !inputs.files.is_empty() {
        *pending_empty = Some((seed, fuzz_cases));
        None
    } else if can_plan {
        match Plan::open(file, seed, fuzz_cases) {
            Ok(mut store) => {
                store.functions = std::mem::take(bodies);
                Some(store)
            },
            Err(e) => {
                eprintln!("test plan unavailable, running full suite: {e}");
                None
            }
        }
    } else { None };
    if tests.is_empty() && !gpu_oracle && !json {
        println!("running 0 tests in {file}");
    }
    let mut reused = 0usize;
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut results_json = String::from("[");

    let image = std::cell::LazyCell::new(|| {
        let cache = vm_cache.get_or_insert_with(|| slime_vm::VmImageCache::new(mir));
        slime_vm::VmImage::from_cache(mir, cache)
    });
    // A package is lowered and compiled once, even for repeated --filter.
    // FFI may carry process-global state, so keep those suites serial.
    if backend == TestBackend::Jit && jobs > 1 && !mir.extern_fns.is_empty() {
        return Err("--jobs > 1 requires a module without foreign calls".into());
    }
    let jit_compile_ms = std::cell::Cell::new(None);
    let jit = std::cell::LazyCell::new(|| {
        let start = Instant::now();
        let compiled = {
            #[cfg(any(unix, windows))]
            {
                let mut mir_jit = mir.clone();
                crate::ffi_links::assign_mir_extern_libs(&mut mir_jit, _loaded_libs);
                crate::jit_tests::compile(&mir_jit, &tests, jit_opts)
            }
            #[cfg(not(any(unix, windows)))]
            {
                crate::jit_tests::compile(mir, &tests, jit_opts)
            }
        };
        jit_compile_ms.set(Some(start.elapsed().as_secs_f64() * 1000.0));
        compiled
    });
    let mut batch = std::collections::VecDeque::new();
    let mut run_ms = 0.0f64;
    for (i, (test_name, fn_name, fid)) in tests.iter().enumerate() {
        let t0 = Instant::now();
        let max_steps = budgets[i];
        let decision = cache.as_mut().map(|store| store.decide(mir, *fid, fn_name, max_steps));
        let predicted = decision.as_ref().is_some_and(|d| d.hit());
        let reuse = predicted && plan == Mode::Reuse;
        let mut observed = crate::v05_cli::VmRecording::new(mir, sources, seed);
        observed.lockfile = lockfile.as_ref();
        let mut test_output = String::new();
        let mut test_trap = None;
        let mut alternative_failed = false;
        let mut jit_ms = None;
        let is_jit = backend == TestBackend::Jit && !mir.forall_tests.contains_key(fn_name);
        let releases = (!is_jit).then(|| mir.release_tests.get(fn_name)).flatten()
            .map(|text| slime_replay::releases::ReleaseGuard::decode(text)).transpose();
        let (err_msg, mut extra_json) = if is_jit {
            if batch.is_empty() {
                let count = tests[i..].iter().take(jobs)
                    .take_while(|(_, name, _)| !mir.forall_tests.contains_key(name)).count();
                let _ = &*jit;
                let batch_start = Instant::now();
                batch = crate::jit_tests::batch(&jit, &image, sources, &tests[i..i + count])?;
                run_ms += batch_start.elapsed().as_secs_f64() * 1000.0;
            }
            let result = batch.pop_front().ok_or("missing JIT test result")?;
            jit_ms = Some(result.ms);
            if !json && !result.stdout.is_empty() {
                print!("{}", result.stdout);
            }
            test_trap = result.trap;
            test_output = result.stdout;
            (result.message, String::new())
        } else if let Err(message) = &releases {
            (Some(message.clone()), String::new())
        } else if reuse {
            reused += 1;
            (None, String::new())
        } else if let Some(params) = mir.forall_tests.get(fn_name) {
            let outcome = crate::prop_test::run_forall_test(
                &image, sources, file, test_name, fn_name, params, fuzz_cases, seed, max_steps,
            );
            let fields = crate::prop_test::forall_outcome_json_fields(&outcome);
            (outcome.error, fields)
        } else {
            let releases = releases?;
            let fixture = crate::jit_tests::fixture(mir, fn_name)?;
            let mut replay = fixture.as_ref().map(|tape| tape.replay());
            let mut sandbox = TestCaps {
                replay: slime_replay::ReplayCapabilityProvider::from_image(&image),
                host: crate::cap_providers::HostCapabilities::test_sandbox(),
            };
            let caps: &mut dyn slime_vm::CapabilityProvider = match &mut replay {
                Some(provider) => provider,
                None => &mut sandbox,
            };
            let mut simulation = (sims > 0).then(|| crate::v05_cli::Exploration::new(sims));
            let msg = {
                let mut vm = image.instantiate();
                #[cfg(any(unix, windows))]
                crate::ffi_links::register_mir_externs_for_vm(&mut vm, mir, _loaded_libs)?;
                vm.config.max_steps = max_steps;
                if releases.is_some() || simulation.is_some() {
                    vm.trace_collections();
                }
                let hook = observed.trace.hook(!no_record);
                let res = match simulation.as_mut().and_then(|s| s.reference()) {
                    Some(schedule) => {
                        vm.call_scheduled_with_caps(fn_name, Vec::new(), schedule, caps, hook)
                    }
                    None => vm.call(*fid, Vec::new(), caps, hook),
                };
                let stdout = vm.take_stdout();
                if !json && !stdout.is_empty() {
                    print!("{stdout}");
                }
                match res {
                    Ok(_) => {
                        let error = releases.as_ref().and_then(|guard| {
                            guard.check(vm.collection_releases()).err()
                        });
                        if error.is_some() {
                            test_output = stdout;
                            error
                        } else {
                            simulation.as_mut().and_then(|orders| {
                                let error = orders.check_test(&vm, fn_name, &stdout).err();
                                alternative_failed = error.is_some();
                                if !json { println!("  {test_name}{}", orders.summary()); }
                                error
                            })
                        }
                    }
                    Err(VmError::Trap { code, message, span }) => {
                        test_trap = Some(code);
                        observed.trap(&vm, span, fn_name);
                        test_output = stdout;
                        Some(format_located_trap(sources, span, code, &message))
                    }
                    Err(e) => Some(e.to_string()),
                }
            };
            let msg = replay.as_ref().and_then(|provider| provider.finish().err()).or(msg);
            let fields = simulation.map(|orders| format!(",{}", orders.fields())).unwrap_or_default();
            (msg, fields)
        };
        let ms = jit_ms.unwrap_or_else(|| t0.elapsed().as_secs_f64() * 1000.0);
        let ok = err_msg.is_none();
        if plan != Mode::Full {
            let reason = decision.as_ref().map_or("full_execution", |d| d.reason);
            let _ = write!(extra_json, r#","reason":"{reason}","would_reuse":{predicted},"reused":{reuse},"dependencies":["#);
            let start = extra_json.len();
            if let Some(d) = &decision {
                for (i, id) in d.dependencies.iter().enumerate() {
                    if i > 0 {
                        extra_json.push(',');
                    }
                    extra_json.push('"');
                    append_json_escaped(&mut extra_json, &mir.functions[id.index()].name);
                    extra_json.push('"');
                }
            }
            extra_json.push(']');
            let deps = start..extra_json.len() - 1;
            if let Some(blocker) = decision.as_ref().and_then(|d| d.blocker) {
                let _ = write!(extra_json, r#","blocker":"{blocker}""#);
                if !json { println!("  {reason} ({blocker}) [{}]", &extra_json[deps]); }
            } else if !json {
                println!("  {reason} [{}]", &extra_json[deps]);
            }
            if let (Some(store), Some(d)) = (&mut cache, decision) {
                store.record(d, ok);
            }
        }
        if ok {
            passed += 1;
        } else {
            failed += 1;
            // The ordinary trace cannot stand in for a failing alternative.
            if !no_record && !alternative_failed {
                // A single explicit file names the first failure. Subsequent
                // failures receive their own file in the same directory.
                let save_override = save_run.filter(|s| !s.is_empty()).map(|s| {
                    if failed == 1 {
                        return s.to_owned();
                    }
                    Path::new(s).with_extension(format!("{failed}.slimerun")).to_string_lossy().into_owned()
                });
                let msg = err_msg.as_deref().unwrap_or("test failed");
                match crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
                    observed: Some(&observed),
                    save_path: save_override.as_deref(),
                    file,
                    func: fn_name,
                    args: &[],
                    is_trap: true,
                    trap_kind: test_trap.map(recorded_trap_kind).unwrap_or(slime_debug::TrapKind::Assertion),
                    trap_code: &test_trap.map(|code| format!("{code:?}")).unwrap_or_else(|| "TEST_FAIL".into()),
                    message: msg,
                    line: 0,
                    col: 0,
                    stdout: &test_output,
                    cap_trace: &[],
                }) {
                    Ok(p) => {
                        let _ = write!(extra_json, r#","recording":"{}""#, json_escape(&p.to_string_lossy()));
                        if !json {
                            eprintln!("saved failure recording: {}", p.display());
                        }
                    }
                    Err(e) => {
                        if !json {
                            eprintln!("warning: failed to save failure recording: {e}");
                        }
                        if save_override.is_some() {
                            return Err(format!("failed to save `--save-run` recording: {e}"));
                        }
                    }
                }
            }
        }
        if !json {
            if ok {
                let status = if reuse { "reused" } else { "ok" };
                println!("test {test_name} ... {status} ({ms:.2} ms)");
            } else {
                println!("test {test_name} ... FAILED ({ms:.2} ms): {}", err_msg.as_deref().unwrap_or(""));
            }
        }
        if i > 0 {
            results_json.push(',');
        }
        let err_json = err_msg
            .as_deref()
            .map(|m| format!("\"{}\"", json_escape(m)))
            .unwrap_or_else(|| "null".to_owned());
        let _ = write!(
            results_json,
            "{{\"name\":\"{}\",\"passed\":{ok},\"elapsed_ms\":{ms:.3},\"error\":{err_json}{extra_json}}}",
            json_escape(test_name)
        );
    }
    if let Some(gpu) = gpu.as_ref().filter(|_| gpu_oracle) {
        run_gpu_oracle(
            gpu,
            &mut passed,
            &mut failed,
            filter,
            json,
            &mut results_json,
            !tests.is_empty(),
        )?;
    }
    if let Some(mut store) = cache {
        *bodies = std::mem::take(&mut store.functions);
        if let Err(e) = store.finish() { eprintln!("could not persist test verdicts: {e}"); }
    }
    let executed = passed + failed - reused;
    results_json.push(']');
    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;

    if json {
        let plan_extra = if plan != Mode::Full {
            let mode_s = if plan == Mode::Observe { "observe" } else { "reuse" };
            let (err_code, exit_code) = if failed == 0 { ("OK", 0) } else { ("E_TEST_FAILED", 1) };
            format!(",\"schema_version\":1,\"command\":\"test_plan\",\"mode\":\"{mode_s}\",\"error_code\":\"{err_code}\",\"exit_code\":{exit_code}")
        } else {
            String::new()
        };
        let timing_extra = match jit_compile_ms.get() {
            Some(compile_ms) => format!(r#","compile_ms":{compile_ms:.3},"run_ms":{run_ms:.3}"#),
            None => String::new(),
        };
        *summary = format!(
            "{{\"file\":\"{}\",\"backend\":\"{backend_name}\",\"jit_verify\":{effective_verify},\"gpu_oracle\":{gpu_oracle},\"passed\":{passed},\"failed\":{failed},\"executed\":{executed},\"reused\":{reused},\"elapsed_ms\":{total_ms:.3}{timing_extra}{plan_extra},\"tests\":{results_json}}}",
            json_escape(file)
        );
    } else if let Some(compile_ms) = jit_compile_ms.get() {
        let mode = if effective_verify { "; jit-verify enabled" } else { "" };
        println!("test result: {passed} passed; {failed} failed ({total_ms:.2} ms; compile {compile_ms:.2} ms, run {run_ms:.2} ms{mode})");
    } else {
        println!("test result: {passed} passed; {failed} failed ({total_ms:.2} ms)");
    }
    Ok(if failed == 0 { 0 } else { 1 })
}

fn run_gpu_oracle(
    gpu_mod: &slime_gpu::GpuModule,
    passed: &mut usize,
    failed: &mut usize,
    filter: &[String],
    json: bool,
    results_json: &mut String,
    need_comma_first: bool,
) -> Result<(), String> {
    use slime_gpu::{GpuAddressSpace, GpuStage, GpuType};
    use slime_vm::gpu_oracle::{run_compute, run_fragment, run_vertex, OracleValue};
    use std::collections::BTreeMap;

    let mut emitted_any = need_comma_first;
    for (index, func) in gpu_mod.functions.iter().enumerate() {
        let Some(stage) = func.stage else {
            continue;
        };
        let label = format!("gpu_oracle::{}", func.name);
        if !filter.is_empty() && !filter.iter().any(|pat| label.contains(pat)) {
            continue;
        }
        let t0 = Instant::now();
        let mut coverage = None;
        let err_msg = if gpu_mod.pointwise.contains_key(&(index as u32)) {
            match slime_vm::gpu_oracle::probe_pointwise(gpu_mod, slime_gpu::GpuFuncId(index as u32)) {
                Ok(observed) => {
                    coverage = Some(observed);
                    None
                }
                Err(error) => Some(error.to_string()),
            }
        } else {
            let mut globals = BTreeMap::new();
            let wg_total = func
                .workgroup_size
                .map(|[x, y, z]| (x as usize) * (y as usize) * (z as usize))
                .unwrap_or(1)
                .max(256);
            for (idx, g) in gpu_mod.globals.iter().enumerate() {
                if g.space == GpuAddressSpace::WorkGroup {
                    continue;
                }
                let val = match &g.ty {
                    GpuType::RuntimeArray { elem } => OracleValue::Array(
                        (0..wg_total)
                            .map(|_| OracleValue::zero_for(gpu_mod, elem))
                            .collect(),
                    ),
                    other => OracleValue::zero_for(gpu_mod, other),
                };
                globals.insert(idx as u32, val);
            }
            match stage {
                GpuStage::Compute => run_compute(gpu_mod, &func.name, [1, 1, 1], &mut globals)
                    .err()
                    .map(|e| e.to_string()),
                GpuStage::Vertex => {
                    let params = func
                        .params
                        .iter()
                        .map(|p| OracleValue::zero_for(gpu_mod, &p.ty))
                        .collect();
                    run_vertex(gpu_mod, &func.name, params, &globals)
                        .err()
                        .map(|e| e.to_string())
                }
                GpuStage::Fragment => {
                    let params = func
                        .params
                        .iter()
                        .map(|p| OracleValue::zero_for(gpu_mod, &p.ty))
                        .collect();
                    run_fragment(gpu_mod, &func.name, params, &globals)
                        .err()
                        .map(|e| e.to_string())
                }
            }
        };
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let ok = err_msg.is_none();
        if ok {
            *passed += 1;
        } else {
            *failed += 1;
        }
        if !json {
            if let Some(c) = coverage {
                println!("test {label} ... ok ({ms:.2} ms, {} records written, {} tail records unchanged)",
                    c.verified_records, c.untouched_tail);
            } else if ok {
                println!("test {label} ... ok ({ms:.2} ms)");
            } else {
                println!("test {label} ... FAILED ({ms:.2} ms): {}", err_msg.as_deref().unwrap_or(""));
            }
        }
        if emitted_any {
            results_json.push(',');
        }
        emitted_any = true;
        let err_json = err_msg
            .as_deref()
            .map(|m| format!("\"{}\"", json_escape(m)))
            .unwrap_or_else(|| "null".to_owned());
        let details = coverage.map(|c| format!(
            r#","verified_records":{},"untouched_tail":{}"#, c.verified_records, c.untouched_tail
        )).unwrap_or_default();
        let _ = write!(
            results_json,
            "{{\"name\":\"{}\",\"passed\":{ok},\"elapsed_ms\":{ms:.3},\"error\":{err_json},\"gpu_oracle\":true{details}}}",
            json_escape(&label)
        );
    }
    Ok(())
}

pub(crate) fn format_located_trap(
    sources: &SourceMap,
    span: slime_mir::Span,
    code: TrapCode,
    message: &str,
) -> String {
    let location = slime_diagnostics::Span::new(FileId(span.file), span.start, span.end);
    match sources.locate(location) {
        Some((src, start, _)) => format!("{}:{start}: {code:?}: {message}", src.name()),
        None => format!("trap {code:?} ({}): {message}", code as u32),
    }
}

pub(crate) fn compile_gpu_source(file: &str, source: &str, json: bool) -> Result<slime_gpu::GpuModule, String> {
    compile_shader_module(file, source, json).map_err(CompileError::into_message)
}

fn compile_shader_module(file: &str, source: &str, json: bool) -> Result<slime_gpu::GpuModule, CompileError> {
    let edition = Manifest::source_edition(Path::new(file))?;
    compile_source_with_edition(source, edition)
        .and_then(|(hir, check)| slime_lower::lower_to_gpu(&module_stem(file), &hir, &check))
        .map_err(|diags| CompileError::Diagnostics(render_diags(file, source, &diags, json)))
}

fn try_compile_shaders(file: &str, source: &str, options: &CompileOptions, json: bool) -> Result<Option<slime_gpu::CompiledGpuBundle>, CompileError> {
    let gpu_mod = compile_shader_module(file, source, json)?;
    if !gpu_mod.functions.iter().any(|f| f.stage.is_some()) {
        return Ok(None);
    }
    compile_gpu_module(&gpu_mod, &BackendLimits::default(), options)
        .map(Some)
        .map_err(|e| CompileError::Diagnostics(render_diags(file, source, &[slime_lower::gpu_diagnostic(e, None)], json)))
}

fn interop_module_name(stem: &str) -> String {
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
    let profile = if req.release {
        BuildProfile::Release
    } else {
        BuildProfile::Dev
    };
    let out_dir = PathBuf::from(req.out.unwrap_or("dist"));
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("failed to create `{}`: {e}", out_dir.display()))?;

    let mut artifacts: Vec<String> = Vec::new();
    let native_library = matches!(req.target, BuildTarget::C | BuildTarget::Rust)
        || (req.target == BuildTarget::Native && req.lib);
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

    let abi_exports = if req.lib || !matches!(req.target, BuildTarget::Native) {
        AbiExports::PublicFallback
    } else {
        AbiExports::ExplicitOnly
    };
    let mut sources = SourceMap::new();
    let pkg_dir_opt = resolve_package_dir(req.file);
    let (stem, source, package_gpu, mut mir, interop_opt, pkg_ifaces, pkg_links) =
        if let Some(ref pkg_dir) = pkg_dir_opt {
            let mut pkg = compile_package_with_sources(
                pkg_dir,
                &CompilePkgOptions {
                    target: target_kind,
                    profile,
                    locked: req.locked,
                    offline: req.offline,
                    abi_exports,
                },
                &mut sources,
            )
            .map_err(|diags| CompileError::Diagnostics(render_mapped_diags(&sources, &diags, req.json)))?;
            if !pkg.graph.warnings.is_empty() {
                eprint!("{}", render_mapped_diags(&sources, &pkg.graph.warnings, false));
            }
            if req.debug { sources = crate::debugging::package_sources(&sources, &pkg.graph); }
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
            let m = compile_build_mir(req.file, &src, profile, target_kind, req.json)?;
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
            c_entries = crate::handles::bind(&mut mir, em, &mut wasm_exports, &mut export_aliases, native)?;
        }
    } else if matches!(req.target, BuildTarget::Web | BuildTarget::WebWorklet) {
        for f in &mir.functions {
            if f.gpu_stage.is_none() && f.needs.is_empty() && !f.name.starts_with("__test_") {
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

    let default_triple = CodegenOptions::default().native_triple;
    let units = (req.target == BuildTarget::Native && !req.lib && !req.window && req.codegen_units != Some(1))
        .then(|| crate::native_reuse::Units::new(&req, &mir, default_triple.contains("windows")));
    let mut reuse_slot = None;
    let mut reused = false;
    let mut reused_ir = None;
    let mut c_header_sha256 = None;
    let mut debug_bytes = 0u64;
    let profile_name = if req.debug && !req.release { "debug" } else { profile.as_str() };
    let opt = req.opt.unwrap_or(match (req.target, req.window, req.release, req.debug) {
        (_, _, false, true) => OptLevel::O0,
        (BuildTarget::Web, _, _, _) | (BuildTarget::Native, true, true, _) => OptLevel::Oz,
        _ => OptLevel::O3,
    });
    let is_web = matches!(req.target, BuildTarget::Web | BuildTarget::WebWorklet);
    let mut wasm_backend = crate::native_reuse::WasmBackend::new(
        publication.as_ref().filter(|_| is_web && req.reuse), &stem,
    );
    let simd128 = req.simd128.unwrap_or(is_web && req.release && opt == OptLevel::O3);
    let default_opts = CodegenOptions::default();
    let effective_triple = match req.target {
        BuildTarget::WindowsX86_64Msvc => "x86_64-pc-windows-msvc",
        _ => req.target_triple.unwrap_or(default_opts.native_triple.as_str()),
    };
    let is_cross_target = slime_llvm::driver::is_cross_triple(effective_triple);
    let mut resolved_cpu_info: Option<slime_llvm::ResolvedCpu> = None;
    let mut costs = crate::specializations::BuildCosts::default();
    let compute = req.emit_compute.then(|| {
        crate::compute::prepare(shaders.as_ref(), &mir, &mut wasm_exports, &export_aliases, req.simd128 == Some(true), !is_web)
    }).transpose()?;
    let native_header = || -> Result<String, String> {
        let mut hdr = if let Some(ref em) = interop_opt {
            emit_slime_c_header(em, &CEmitOptions::default(), passing, |name| {
                mir.structs.iter().find(|s| s.name == name).map(|s| {
                    slime_llvm::emit::llvm_type_size_align(&mir, &MirType::Struct(s.id), Target::Native)
                })
            }).map_err(|e| e.to_string())?
        } else {
            String::new()
        };
        if let Some(ref compute) = compute {
            compute.append_native_header(&mut hdr);
        }
        Ok(hdr)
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
            Some(&sources),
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
                    const HOST: &[u8] = include_bytes!("../../../runtime/slime-rt-web/slime_host.mjs");
                    let host_file = format!("slime_host.{}.mjs", slime_pkg::sha256_hex(HOST));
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
                    fs::write(&host_path, HOST)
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
                    .ok_or_else(|| "could not locate tools/bundle_web.mjs".to_owned())?;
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
                .ok_or_else(|| "could not locate runtime/slime-rt-clap/slime_clap_shim.c".to_owned())?;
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
                let mut lib_ir = rewrite_weak_trap_ir(&emitted.llvm_ir);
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
                    let mut clang_cmd = ProcessCommand::new("clang");
                    if is_cross_target {
                        clang_cmd.args(["-target", &opts.native_triple]);
                    }
                    if let Some(flag) = opts.target_cpu.clang_flag(&opts.native_triple) {
                        clang_cmd.arg(flag);
                    }
                    if !slime_llvm::driver::is_windows_triple(&opts.native_triple) {
                        clang_cmd.arg("-fPIC");
                    }
                    let clang_result = clang_cmd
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
                    let pic_flags: &[&str] = if slime_llvm::driver::is_windows_triple(&opts.native_triple) {
                        &[]
                    } else {
                        &["-fPIC"]
                    };
                    let cr_objs = slime_llvm::compile_cr_math_objects(&cr_dir, &lib_ir, None, pic_flags)
                        .map_err(|e| {
                            let _ = fs::remove_dir_all(&cr_dir);
                            e.to_string()
                        })?;
                    let archive_out = out_dir.join(format!("lib{stem}.a"));
                    let ar_out = crate::native_output::archive(&archive_out, &obj_out, &cr_objs)
                        .map_err(|e| format!("failed to invoke `ar`: {e}"))?;
                    let _ = fs::remove_dir_all(&cr_dir);
                    if !ar_out.status.success() {
                        return Err(format!(
                            "`ar` failed:\n{}",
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
                .ok_or_else(|| "could not locate runtime/slime-rt-native/slime_native_host.c".to_owned())?;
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

            let mut cmd = ProcessCommand::new("clang");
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
            if cfg!(target_os = "macos") {
                cmd.args([
                    "-framework", "AppKit",
                    "-framework", "Foundation",
                    "-framework", "CoreGraphics",
                    "-lm", "-pthread",
                    "-Wl,-dead_strip",
                ]);
            } else if cfg!(target_os = "windows") {
                cmd.arg("-Wl,/OPT:REF");
            } else {
                cmd.args(["-lm", "-pthread", "-Wl,--gc-sections"]);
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
            if req.release && !req.debug && !req.record && !req.no_strip {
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
                    .ok_or_else(|| "could not locate runtime/slime-rt-native/slime_streams.c".to_owned())?;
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
                let mut cmd = ProcessCommand::new("clang");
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
                    cmd.arg("-lm");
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
                if req.release && !req.debug && !req.record && !req.no_strip {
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
                                        && emitted.llvm_ir.contains("@slime_cap_process_write_bytes("),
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
                let harness = inject_native_runtime_init(harness, &ir_for_link, req.record);
                let published = publication.as_ref().expect("native staging directory").root().join(&exe_name);
                let compiled = compile_native_with_units(
                    &ir_for_link, &bin_out, &opts, Some(&harness), req.record, &pkg_links, &published,
                    units.as_ref().map(|u| u as &dyn NativeUnits),
                ).map_err(|e| if pkg_links.is_empty() { e.to_string() } else { format!("native link failed:\n{e}") })?;
                if req.release
                    && !req.debug
                    && !req.record
                    && !req.no_strip
                    && !ir_for_link.contains("@slime_cap_db_barrier(")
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

    if req.debug && req.target == BuildTarget::Native && !req.lib && (req.release || cfg!(target_os = "macos")) {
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
        let record_json = if req.record { ",\"record\":true" } else { "" };
        let header_json = c_header_sha256.map_or_else(String::new, |digest| {
            format!(r#","c_header_sha256":"{digest}""#)
        });
        println!(
            "{{\"ok\":{all_passed},\"profile\":\"{}\",\"optimization\":\"{}\",\"target_cpu\":\"{}\",\"resolved_cpu\":\"{}\",\"target_features\":[{feat_json}],\"simd128\":{},\"host_allocator\":{}{record_json}{reuse_json}{header_json},\"artifacts\":[{arts}],\"raw_bytes\":{},\"debug_bytes\":{debug_bytes},\"specializations\":{specializations},\"size\":{size_json}}}",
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

/// Count an entire shipped file without claiming section-level attribution.
pub fn cmd_asset_size(path: &str, raw_limit: Option<u64>, gzip_limit: Option<u64>, json: bool) -> Result<i32, String> {
    let (raw, gzip) = if path == "-" {
        slime_interop::measure_asset(std::io::stdin().lock())
    } else {
        std::fs::File::open(path).and_then(slime_interop::measure_asset)
    }
    .map_err(|e| format!("cannot measure {path}: {e}"))?;
    let passed = !raw_limit.is_some_and(|n| raw > n) && !gzip_limit.is_some_and(|n| gzip > n);
    if json {
        println!(r#"{{"schema_version":1,"kind":"asset","raw_bytes":{raw},"gzip_bytes":{gzip},"compressor":"miniz_oxide-9","passed":{passed}}}"#);
    } else {
        println!("{path}  {raw} B raw  {gzip} B gzip (miniz_oxide level 9)");
        if let Some(n) = raw_limit.filter(|&n| raw > n) { println!("raw budget exceeded by {} B", raw - n); }
        if let Some(n) = gzip_limit.filter(|&n| gzip > n) { println!("gzip budget exceeded by {} B", gzip - n); }
    }
    Ok(i32::from(!passed))
}

/// `slime size <binary> [--ledger] [--diff OLD] [--budget-bytes N] [--gzip-budget-bytes N] [--budget-kib N] [--gzip-budget-kib N] [--json]`
#[allow(clippy::too_many_arguments)]
pub fn cmd_size(
    binary: &str,
    ledger: bool,
    diff: Option<&str>,
    budget_bytes: Option<u64>,
    gzip_budget_bytes: Option<u64>,
    budget_kb: Option<f64>,
    gzip_budget_kb: Option<f64>,
    json: bool,
) -> Result<i32, String> {
    let report = load_size_report_any(Path::new(binary))?;
    let budget = BudgetDecl {
        max_binary_kb: budget_kb,
        max_gzip_kb: gzip_budget_kb,
        max_code_kb: None,
    };
    let byte_budget = ByteBudget {
        max_binary_bytes: budget_bytes,
        max_gzip_bytes: gzip_budget_bytes,
        max_code_bytes: None,
    };
    let checks = SizeChecks::new(&report, &budget, &byte_budget);
    if let Some(old_path) = diff {
        let old_rep = load_size_report_any(Path::new(old_path))?;
        let d = diff_size_reports(&old_rep, &report);
        if json {
            println!("{}", format_size_diff_json_with_checks(&d, &checks));
        } else {
            print!("{}", format_size_diff_human(&d));
        }
    } else if ledger {
        let bl = build_byte_ledger(&report, &BTreeMap::new());
        if json {
            println!("{}", format_ledger_json_with_checks(&bl, &checks));
        } else {
            println!(
                "Byte ledger: {} ({}, {} B raw, {} B unassigned)",
                bl.artifact, bl.target, bl.raw_bytes, bl.unassigned_bytes
            );
            for e in &bl.entries {
                println!(
                    "  [{:<12}] {:<28} {:>8} B  consumer={}",
                    e.section, e.attribution, e.linked_bytes, e.consumer
                );
            }
        }
    } else if json {
        println!("{}", format_size_json_with_checks(&report, &checks));
    } else {
        print!("{}", format_size_table_with_checks(&report, &checks));
    }
    if !json && (ledger || diff.is_some()) {
        print!("{}", checks.human());
    }
    Ok(if checks.passed() { 0 } else { 1 })
}

/// `slime inspect draw <file> [--json]`
pub fn cmd_inspect_draw(file: &str, json: bool) -> Result<i32, String> {
    let source = read_source(file)?;
    let gpu_mod = compile_gpu_source(file, &source, json)?;
    let bundle = compile_gpu_module(&gpu_mod, &BackendLimits::default(), &CompileOptions::default())
        .map_err(|e| format!("GPU compile failed: {e}"))?;
    let manifest_json = bundle.manifest.to_json();
    let wgsl_bytes = bundle.shaders.wgsl.len();
    let spv_words = bundle.shaders.spirv_words.len();
    let msl_bytes = bundle.shaders.msl.len();
    let hlsl_bytes = bundle.shaders.hlsl.len();
    let upload_100k = bundle.manifest.logical_vertex_upload_bytes(100_000);

    if json {
        println!(
            "{{\"manifest\":{manifest_json},\"shaders\":{{\"wgsl_bytes\":{wgsl_bytes},\"spirv_words\":{spv_words},\"msl_bytes\":{msl_bytes},\"hlsl_bytes\":{hlsl_bytes}}},\"upload_100k_bytes\":{upload_100k}}}"
        );
    } else {
        println!("Draw Inspection: {} ({file})", bundle.manifest.module_name);
        println!(
            "  Shaders: WGSL {wgsl_bytes} B | SPIR-V {spv_words} words | MSL {msl_bytes} B | HLSL {hlsl_bytes} B"
        );
        println!(
            "  Active vertex row stride: {} B ({:.2} MB per 100k instances)",
            bundle.manifest.active_vertex_row_bytes(),
            upload_100k as f64 / 1_000_000.0
        );
        for u in &bundle.manifest.uniforms {
            println!(
                "  @uniform {} (@group({}) @binding({})): {} B (align {})",
                u.name, u.group, u.binding, u.byte_size, u.align
            );
        }
        for c in &bundle.manifest.vertex_columns {
            let state = if c.active { "active" } else { "PRUNED" };
            let loc = c
                .location
                .map(|l| format!("@location({l})"))
                .unwrap_or_else(|| "-".to_owned());
            println!(
                "  SoA {}.{} [{state}] {loc} {} ({} B)",
                c.table_name,
                c.column_name,
                c.format.unwrap_or("-"),
                c.stride_bytes
            );
        }
    }
    Ok(0)
}

/// `slime query <file> <kind> [--offset N] [--json]`
pub fn cmd_query(file: &str, query: &str, offset: Option<u32>, _json: bool) -> Result<i32, String> {
    let source = read_source(file)?;
    let mut db = SlimeDb::new();
    let report = db.set_file_with_edition(file, &source, TargetKind::Native, Manifest::source_edition(Path::new(file))?);
    let out = db
        .query_json(query, report.file, offset)
        .map_err(|e| format!("query failed: {e:?}"))?;
    println!("{out}");
    Ok(0)
}

fn dev_revision(
    db: &SlimeDb,
    id: FileId,
    file: &str,
    source: &str,
) -> Result<(MirModule, Option<slime_gpu::CompiledGpuBundle>), String> {
    let (Some(mir), Some(hir), Some(check)) = (db.verified_mir(id), db.hir(id), db.check_result(id)) else {
        return Ok((compile_verified_mir(file, source)?, try_compile_shaders(file, source, &CompileOptions::default(), false).map_err(CompileError::into_message)?));
    };
    let gpu = if hir.fns.values().any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu) {
        let module = slime_lower::lower_to_gpu(&module_stem(file), hir, check)
            .map_err(|diags| render_diags(file, source, &diags, false))?;
        Some(compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
            .map_err(|e| format!("shader compile failed: {e}"))?)
    } else {
        None
    };
    Ok((mir.clone(), gpu))
}

/// `slime dev <file> [--fn F] [--once|--watch] [--max-reloads N] [--allow-reset] [--json]`
pub fn cmd_dev(
    file: &str,
    func_opt: Option<&str>,
    once: bool,
    max_reloads: usize,
    allow_reset: bool,
    json: bool,
) -> Result<i32, String> {
    let init_t = Instant::now();
    use crate::source_watch::{Inputs, Notifications};
    use crate::dev_host::source_hash;
    let mut db = SlimeDb::new();
    let source = if once {
        read_source(file)?
    } else {
        crate::source_watch::read_watched_text(file)?
    };
    let edition = Manifest::source_edition(Path::new(file))?;
    let initial = db.set_file_with_edition(file, &source, TargetKind::Native, edition);
    let (mir, mut shaders) = dev_revision(&db, initial.file, file, &source)?;
    let hash = source_hash(&crate::program_inputs::identity(&mir, source.as_bytes()));
    let mut dev_host = crate::dev_host::DevHost::new(file, &source, hash)?;
    let mut inputs = Inputs::single(file, &source, edition, Some(&mir))?;
    inputs.track_requests(db.check_result(initial.file));
    let watch = (!once).then(|| Notifications::new(&inputs));
    if inputs.snapshot() != inputs.files {
        return Err("inputs changed while preparing initial session".into());
    }
    let options = JitOptions { verify_mode: VerifyMode::Full, ..JitOptions::default() };
    let mut session = LiveSession::new(mir, options.clone()).map_err(|e| e.to_string())?;
    let init_ms = init_t.elapsed().as_secs_f64() * 1000.0;
    let gpu_ok = shaders.is_some();

    let initial_val = if let Some(fn_name) = func_opt {
        let v = session
            .call_by_name(fn_name, Vec::new())
            .map_err(|e| e.to_string())?;
        Some(v)
    } else {
        None
    };

    if json {
        let v_json = initial_val
            .as_ref()
            .map(value_to_json)
            .unwrap_or_else(|| "null".to_owned());
        println!(
            "{{\"event\":\"ready\",\"file\":\"{}\",\"init_ms\":{init_ms:.3},\"gpu_shaders\":{gpu_ok},\"result\":{v_json}}}",
            json_escape(file)
        );
    } else {
        println!(
            "slime dev ready: {file} ({init_ms:.2} ms, gpu_shaders={gpu_ok}{})",
            initial_val
                .as_ref()
                .map(|v| format!(", result={}", format_value(v)))
                .unwrap_or_default()
        );
    }

    let Some(mut watch) = watch else { return Ok(0) };

    let mut reloads = 0usize;
    loop {
        inputs.files = watch.wait(&inputs, false).files;
        let t0 = Instant::now();
        let read = crate::source_watch::read_watched_text(file).and_then(|text|
            Manifest::source_edition(Path::new(file)).map(|edition| (text, edition)));
        let (source, edition) = match read {
            Ok(pair) => pair,
            Err(message) => {
                if json {
                    println!(r#"{{"event":"error","message":"{}"}}"#, json_escape(&message));
                } else {
                    eprintln!("{message}");
                }
                continue;
            }
        };
        let rep = db.set_file_with_edition(file, &source, TargetKind::Native, edition);
        let mut observed = match Inputs::single(file, &source, edition, db.verified_mir(rep.file)) {
            Ok(value) => value,
            Err(_) => continue, // A concurrent save changed the inputs. Reconcile again.
        };
        observed.track_requests(db.check_result(rep.file));
        if !inputs.files.keys().eq(observed.files.keys()) {
            watch = Notifications::new(&observed);
        }
        inputs = observed;
        if inputs.snapshot() != inputs.files {
            continue;
        }
        let diags = db.diagnostics(rep.file);
        if diags
            .iter()
            .any(|d| d.severity == slime_diagnostics::Severity::Error)
        {
            if json {
                println!(
                    "{{\"event\":\"error\",\"diagnostics\":{}}}",
                    db.diagnostics_json(rep.file)
                );
            } else {
                eprint!("{}", render_diags(file, &source, &diags, false));
            }
            continue;
        }

        let staged = dev_revision(&db, rep.file, file, &source).and_then(|(next, next_shaders)| {
            if let Some(name) = func_opt {
                if !next.func_by_name(name).is_some_and(|f| f.param_count == 0) {
                    return Err(format!("watched function {name} must exist and take zero arguments"));
                }
            }
            let hash = source_hash(&crate::program_inputs::identity(&next, source.as_bytes()));
            let mut outcome = None;
            let mut accept = || {
                if inputs.snapshot() != inputs.files {
                    return false;
                }
                let result = dev_host.apply_source_reload(&source, hash, u32::from(next_shaders.is_some()));
                let accepted = matches!(result, slime_app::ReloadOutcome::Committed { .. });
                outcome = Some(result);
                accepted
            };
            let (swapped, reset) = if session.can_swap_module(&next) {
                let count = session.hot_swap_module(next, accept).map_err(|e| e.to_string())?;
                (count.unwrap_or(0), false)
            } else {
                if !allow_reset {
                    return Err("live layout changed, keeping current state. Restart or use --allow-reset to permit a fresh session".into());
                }
                let fresh = LiveSession::new(next, options.clone()).map_err(|e| e.to_string())?;
                let accepted = accept();
                if accepted {
                    session = fresh;
                }
                (0, accepted)
            };
            let result = outcome.ok_or("inputs changed while staging reload")?;
            if matches!(result, slime_app::ReloadOutcome::Committed { .. }) {
                shaders = next_shaders;
            }
            Ok((swapped, reset, result))
        });
        let (swapped, fallback_reset, reload_outcome) = match staged {
            Ok(reload) => reload,
            Err(err) => {
                if json {
                    println!(r#"{{"event":"error","message":"{}"}}"#, json_escape(&err));
                } else {
                    eprintln!("reload rejected (keeping active version): {err}");
                }
                continue;
            }
        };
        let reload_gpu = shaders.is_some();
        let (reload_gen, state_bytes, rolled_back) = match &reload_outcome {
            slime_app::ReloadOutcome::Committed {
                to_gen,
                state_bytes,
                ..
            } => (*to_gen, *state_bytes, false),
            slime_app::ReloadOutcome::RolledBack {
                kept_gen, ..
            } => (*kept_gen, dev_host.coordinator.state.total_bytes(), true),
        };
        let call = func_opt.map(|n| session.call_by_name(n, Vec::new())).transpose();
        let reload_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let (val, failure) = match call {
            Ok(value) => (value, String::new()),
            Err(err) if json => (None, format!(r#","call_error":"{}""#, json_escape(&err.to_string()))),
            Err(err) => {
                eprintln!("watched function failed: {err}");
                (None, String::new())
            }
        };
        reloads += 1;

        if json {
            let v_json = val
                .as_ref()
                .map(value_to_json)
                .unwrap_or_else(|| "null".to_owned());
            println!(
                "{{\"event\":\"reload\",\"reload\":{reloads},\"swapped\":{swapped},\"fallback_reset\":{fallback_reset},\"reload_ms\":{reload_ms:.3},\"gpu_shaders\":{reload_gpu},\"gen\":{reload_gen},\"state_bytes\":{state_bytes},\"schema_rolled_back\":{rolled_back},\"result\":{v_json}{failure}}}"
            );
        } else {
            let reset_note = if fallback_reset { ", fallback_reset=true" } else { "" };
            let rb_note = if rolled_back { ", schema_rolled_back=true" } else { "" };
            println!(
                "reloaded #{reloads}: {swapped} fn(s) hot-swapped in {reload_ms:.2} ms (gen={reload_gen}, state_bytes={state_bytes}, gpu_shaders={reload_gpu}{reset_note}{rb_note}{})",
                val.as_ref()
                    .map(|v| format!(", result={}", format_value(v)))
                    .unwrap_or_default()
            );
        }
        if max_reloads > 0 && reloads >= max_reloads {
            break;
        }
    }
    Ok(0)
}

/// `slime lsp`
pub fn cmd_lsp() -> Result<i32, String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let mut server = LspServer::new();
    server
        .serve(&mut reader, &mut writer)
        .map_err(|e| format!("slime lsp error: {e}"))
}

pub(crate) struct TestCaps<'m> {
    pub(crate) replay: slime_replay::ReplayCapabilityProvider<'m>,
    pub(crate) host: crate::cap_providers::HostCapabilities,
}

impl slime_vm::CapabilityProvider for TestCaps<'_> {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        if cap == "Replay" {
            return self.replay.call(cap, method, args);
        }
        if cap == "Gpu" {
            return Ok(Value::Unit);
        }
        self.host.call(cap, method, args)
    }
}

