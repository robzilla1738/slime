//! Implementation of all `slime` CLI subcommands wired directly to the
//! unified 15-crate Slime compiler workspace.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::time::{Duration, Instant};

use slime_cranelift::{CraneliftError, JitOptions, LiveSession, VerifyMode};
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
use slime_llvm::driver::compile_native_with_record;
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{
    compile_to_gpu, compile_to_interop, compile_to_mir_for_target, BuildProfile,
};
use slime_lsp::LspServer;
use slime_mir::{ Module as MirModule, TrapCode, Type as MirType};
use slime_pkg::{compile_package_with_sources, CompilePkgOptions, TargetKind};
use slime_syntax::ast::ItemKind;
use slime_syntax::{format_source, parse};
use slime_vm::{Value, Vm, VmError};

use crate::args::{BuildTarget, RunBackend, TestBackend};
pub(crate) use crate::cartridge::cmd_why;
use crate::cartridge::{
    build_clap_cartridge, build_rust_cartridge, build_swift_cartridge,
    build_web_worklet_cartridge, build_windows_msvc_cartridge, load_size_report_any,
    rewrite_weak_trap_ir,
};
use crate::templates::ProjectTemplate;

/// Parameters passed to [`cmd_build`].
pub struct BuildRequest<'a> {
    /// Input `.slime` source file or package directory / `slime.toml`.
    pub file: &'a str,
    /// Target platform (`native`, `web`, or `c`).
    pub target: BuildTarget,
    /// Build a reusable library with ABI bindings instead of an executable/app.
    pub lib: bool,
    /// Link a live Linux x86-64 X11 window host (`--target native --window`).
    pub window: bool,
    /// Use shipping `--release` profile (strips dev/test/replay/HUD/scrubber).
    pub release: bool,
    /// Opt-in flight recording for `--release` builds (`0 B` linked when omitted).
    pub record: bool,
    pub opt: Option<OptLevel>,
    pub target_cpu: slime_llvm::TargetCpu,
    pub simd128: Option<bool>,
    pub host_allocator: bool,
    /// Attach native symbols or emit a WebAssembly source map.
    pub debug: bool,
    /// Verify `slime.lock` for package inputs.
    pub locked: bool,
    /// Forbid non-local package fetches.
    pub offline: bool,
    /// Emit `.slime.iface.json` package interface(s).
    pub emit_iface: bool,
    /// Output directory or artifact path.
    pub out: Option<&'a str>,
    /// Write emitted LLVM IR `.ll`.
    pub emit_llvm: bool,
    /// Write Naga shaders (`.wgsl`, `.spv`, `.msl`, `.hlsl`, `.manifest.json`).
    pub emit_shaders: bool,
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
    out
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
    render_mapped_diags(&sm, diags, json)
}

pub(crate) fn render_mapped_diags(sm: &SourceMap, diags: &[Diagnostic], json: bool) -> String {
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
    let stem = module_stem(file);
    let mut mir = compile_to_mir_for_target(&stem, source, profile, target.pointer_width())
        .map_err(|diags| render_diags(file, source, &diags, false))?;
    slime_lower::verify_mir(&mut mir)
        .map_err(|diags| render_diags(file, source, &diags, false))?;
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
    None
}

// Installed resources belong to the executable, never the caller's project.
// Source builds use the checked-out resources next to the CLI manifest.
fn resource_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(prefix) = exe.parent().and_then(Path::parent) {
            let installed = prefix.join("share/slime");
            if installed.is_dir() {
                return installed;
            }
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn find_repo_runtime_dir() -> Option<PathBuf> {
    let path = resource_root().join("runtime");
    path.join("slime-rt-native/slime_window_x11.c").is_file().then_some(path)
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
            "#include <stdint.h>\n#include <stdio.h>\nextern {ret_c} {fn_name}({decl_args});\nint main(int argc, char **argv) {{\n  FILE *rf = (argc > 1) ? fopen(argv[1], \"w\") : NULL;\n  if (!rf) return 2;\n{body}  fclose(rf);\n  return 0;\n}}\n"
        ))
    } else {
        Ok(format!(
            "#include <stdint.h>\n#include <stdio.h>\nextern {ret_c} {fn_name}({decl_args});\nint main(void) {{\n{body}  return 0;\n}}\n"
        ))
    }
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
    let path = resource_root().join("tools/bundle_web.mjs");
    path.is_file().then_some(path)
}

/// `slime new <name> [--template app|game|lib]`
pub fn cmd_new(name: &str, template: ProjectTemplate) -> Result<i32, String> {
    if name.trim().is_empty() || name.contains('/') || name.contains('\\') || name == ".." {
        return Err(format!("invalid project name `{name}`"));
    }
    let dir = Path::new(name);
    if dir.exists() {
        return Err(format!("directory `{name}` already exists"));
    }
    fs::create_dir_all(dir).map_err(|e| format!("failed to create `{name}`: {e}"))?;
    fs::write(dir.join("slime.toml"), template.manifest(name))
        .map_err(|e| format!("failed to write slime.toml: {e}"))?;
    fs::write(dir.join(".gitignore"), ProjectTemplate::gitignore())
        .map_err(|e| format!("failed to write .gitignore: {e}"))?;
    let entry = template.entry_file();
    fs::write(dir.join(entry), template.source(name))
        .map_err(|e| format!("failed to write {entry}: {e}"))?;
    println!("Created Slime project `{name}` ({entry}).");
    Ok(0)
}

/// `slime check <file|pkg> [--locked] [--offline] [--json]`
pub fn cmd_check(file: &str, locked: bool, offline: bool, json: bool) -> Result<i32, String> {
    if let Some(pkg_dir) = resolve_package_dir(file) {
        let opts = CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Dev,
            locked,
            offline,
        };
        let mut sources = SourceMap::new();
        return match compile_package_with_sources(&pkg_dir, &opts, &mut sources) {
            Ok(pkg) => {
                if json {
                    println!(
                        "{{\"ok\":true,\"package\":\"{}\",\"packages\":{}}}",
                        json_escape(&pkg.graph.root_name),
                        pkg.graph.packages.len()
                    );
                } else {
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
    let mut db = SlimeDb::new();
    let report = db.set_file(file, &source);
    let mut diags = db.diagnostics(report.file);
    if let Some(hir) = db.hir(report.file) {
        slime_hir::check_unresolved_imports(hir, &mut diags);
    }
    let has_errors = diags
        .iter()
        .any(|d| d.severity == slime_diagnostics::Severity::Error);
    if json {
        let mut sources = SourceMap::new();
        sources.add_file(file, source);
        println!("{}", render_mapped_diags(&sources, &diags, true));
    } else if !diags.is_empty() {
        eprint!("{}", render_diags(file, &source, &diags, false));
    } else {
        println!("ok: {file} (0 errors, 0 warnings)");
    }
    Ok(if has_errors { 1 } else { 0 })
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
        let formatted = match format_source(&source) {
            Ok(s) => s,
            Err(diags) => {
                rep.errors += 1;
                rep.error_messages
                    .push(render_diags(&label, &source, &diags, false));
                continue;
            }
        };
        match format_source(&formatted) {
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

/// `slime run <file> [--fn F] [--arg T:V] [--backend vm|jit|native] [--jit-verify] [--json]`
#[allow(clippy::too_many_arguments)]
pub fn cmd_run(
    file: &str,
    func_opt: Option<&str>,
    raw_args: &[String],
    backend: RunBackend,
    jit_verify: bool,
    save_run: Option<&str>,
    no_record: bool,
    json: bool,
) -> Result<i32, String> {
    let (source, mir, _loaded_libs) = if let Some(pkg_dir) = resolve_package_dir(file) {
        let mut sources = SourceMap::new();
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked: false,
                offline: false,
            },
            &mut sources,
        )
        .map_err(|diags| render_mapped_diags(&sources, &diags, json))?;
        let libs = crate::ffi_links::preload_trusted_links(&pkg.graph)?;
        let src = pkg
            .graph
            .packages
            .get(&pkg.graph.root_name)
            .map(|p| p.entry_source.clone())
            .unwrap_or_default();
        (src, pkg.mir, libs)
    } else {
        let source = read_source(file)?;
        let mir = compile_verified_mir(file, &source)?;
        (source, mir, Vec::new())
    };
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

    let has_print = mir.functions.iter().any(|f| {
        f.blocks
            .iter()
            .any(|b| b.stmts.iter().any(|s| matches!(s, slime_mir::Statement::Print { .. })))
    });
    let start = Instant::now();
    let (backend_name, val_str, val_json, printed) = match backend {
        RunBackend::Vm => {
            let mut vm = Vm::new(&mir);
            let mut host_caps = crate::cap_providers::HostCapabilities::real_os();
            match vm.call_by_name_with_caps(&target_name, vals, &mut host_caps, None) {
                Ok(v) => {
                    let stdout = vm.take_stdout();
                    if !no_record {
                        if let Some(save_raw) = save_run {
                            let save_override = Some(save_raw).filter(|s| !s.is_empty());
                            if let Err(e) = crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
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
                    if !no_record {
                        let (line, col) = if span.start == 0 && span.end == 0 {
                            (1, 1)
                        } else {
                            let prefix = &source[..(span.start as usize).min(source.len())];
                            let l = prefix.bytes().filter(|&b| b == b'\n').count() as u32 + 1;
                            let c = prefix.rsplit('\n').next().map_or(0, str::len) as u32 + 1;
                            (l, c)
                        };
                        let save_override = save_run.filter(|s| !s.is_empty());
                        let trap_kind = match code {
                            slime_mir::TrapCode::IntegerOverflow => slime_debug::TrapKind::Overflow,
                            slime_mir::TrapCode::OutOfBounds => slime_debug::TrapKind::Bounds,
                            slime_mir::TrapCode::DivideByZero => slime_debug::TrapKind::DivZero,
                            slime_mir::TrapCode::Panic | slime_mir::TrapCode::Unreachable => {
                                slime_debug::TrapKind::Panic
                            }
                            _ => slime_debug::TrapKind::Assertion,
                        };
                        let code_s = format!("{code:?}");
                        match crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
                            save_path: save_override,
                            file,
                            func: &target_name,
                            args: raw_args,
                            is_trap: true,
                            trap_kind,
                            trap_code: &code_s,
                            message: &message,
                            line,
                            col,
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
                    }
                    return Err(format!("vm trap {code:?} ({}): {message}{saved_note}", code as u32));
                }
                Err(e) => {
                    let stdout = vm.take_stdout();
                    if !json && !stdout.is_empty() {
                        print!("{stdout}");
                    }
                    return Err(e.to_string());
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
            let mut session = LiveSession::new(mir, jit_opts).map_err(|e| e.to_string())?;
            match session.call_by_name(&target_name, vals) {
                Ok(v) => ("jit", format_value(&v), value_to_json(&v), session.take_stdout()),
                Err(e) => {
                    let stdout = session.take_stdout();
                    if !json && !stdout.is_empty() {
                        print!("{stdout}");
                    }
                    return Err(e.to_string());
                }
            }
        }
        RunBackend::Native => {
            let (entry_sym, ir_owned);
            let opts = CodegenOptions {
                target: Target::Native,
                opt_level: OptLevel::O3,
                ..CodegenOptions::default()
            };
            let emitted = emit_module(&mir, &opts).map_err(|e| e.to_string())?;
            if target_name == "main" {
                entry_sym = "__slime_user_main";
                ir_owned = rename_llvm_main(&emitted.llvm_ir);
            } else {
                entry_sym = target_name.as_str();
                ir_owned = emitted.llvm_ir;
            }
            let split_result = has_print && ret_ty != MirType::Unit;
            let harness = build_native_harness(entry_sym, &param_tys, &ret_ty, &vals, has_print, split_result)?;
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
            let _ = compile_native(&ir_owned, &bin, &opts, Some(&harness))
                .map_err(|e| e.to_string())?;
            let mut proc = ProcessCommand::new(&bin);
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
                if code >= 100 {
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
            let raw = String::from_utf8_lossy(&out.stdout).into_owned();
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
    if json {
        println!(
            "{{\"backend\":\"{backend_name}\",\"fn\":\"{}\",\"result\":{val_json},\"stdout\":\"{}\",\"elapsed_ms\":{elapsed_ms:.3}}}",
            json_escape(&target_name),
            json_escape(&printed)
        );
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

/// `slime test <file|pkg> [--filter PAT] [--backend vm|jit] [--jit-verify] [--gpu-oracle] [--fuzz-cases N] [--seed S] [--locked] [--offline] [--json]`
#[allow(clippy::too_many_arguments)]
pub fn cmd_test(
    file: &str,
    filter: Option<&str>,
    backend: TestBackend,
    jit_verify: bool,
    gpu_oracle: bool,
    fuzz_cases: usize,
    seed: u64,
    locked: bool,
    offline: bool,
    save_run: Option<&str>,
    no_record: bool,
    json: bool,
) -> Result<i32, String> {
    let mut sources = SourceMap::new();
    let (ast_names, mir, _loaded_libs): (Vec<String>, _, Vec<_>) = if let Some(pkg_dir) = resolve_package_dir(file) {
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked,
                offline,
            },
            &mut sources,
        )
        .map_err(|diags| render_mapped_diags(&sources, &diags, json))?;
        let libs = crate::ffi_links::preload_trusted_links(&pkg.graph)?;
        (pkg.hir.tests.into_iter().map(|t| t.name).collect(), pkg.mir, libs)
    } else {
        let source = read_source(file)?;
        let parsed = parse(FileId(0), &source);
        if parsed.diagnostics.has_errors() {
            eprint!("{}", render_diags(file, &source, parsed.diagnostics.as_slice(), json));
            return Ok(1);
        }
        let names = parsed.module.items.iter().filter_map(|item| match &item.kind {
            ItemKind::Test(t) => Some(t.name.clone()),
            _ => None,
        }).collect();
        let mir = compile_verified_mir(file, &source)?;
        sources.add_file(file, source);
        (names, mir, Vec::new())
    };
    let mut tests: Vec<(String, String)> = Vec::new();
    for f in &mir.functions {
        if !f.name.starts_with("__test_") {
            continue;
        }
        let idx = f
            .name
            .strip_prefix("__test_")
            .and_then(|s| s.split('_').next())
            .and_then(|n| n.parse::<usize>().ok());
        let label = idx
            .and_then(|i| ast_names.get(i).cloned())
            .unwrap_or_else(|| f.name.clone());
        if let Some(pat) = filter {
            if !label.contains(pat) {
                continue;
            }
        }
        tests.push((label, f.name.clone()));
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
    }
    let effective_verify = backend == TestBackend::Jit && jit_opts.verify_memory;

    if tests.is_empty() && !gpu_oracle {
        if json {
            println!(
                "{{\"file\":\"{}\",\"backend\":\"{backend_name}\",\"jit_verify\":{effective_verify},\"gpu_oracle\":false,\"passed\":0,\"failed\":0,\"tests\":[]}}",
                json_escape(file)
            );
        } else {
            println!("running 0 tests in {file}");
        }
        return Ok(0);
    }

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut results_json = String::from("[");
    let total_start = Instant::now();

    for (i, (test_name, fn_name)) in tests.iter().enumerate() {
        let t0 = Instant::now();
        let (err_msg, extra_json) = if let Some(params) = mir.forall_tests.get(fn_name) {
            let outcome = crate::prop_test::run_forall_test(
                &mir, &sources, file, test_name, fn_name, params, fuzz_cases, seed,
            );
            let fields = crate::prop_test::forall_outcome_json_fields(&outcome);
            (outcome.error, fields)
        } else {
            let mut caps = TestCaps {
                replay: slime_replay::ReplayCapabilityProvider::new(&mir),
                host: crate::cap_providers::HostCapabilities::test_sandbox(),
            };
            let msg = match backend {
                TestBackend::Vm => {
                    let mut vm = Vm::new(&mir);
                    let res = vm.call_by_name_with_caps(fn_name, Vec::new(), &mut caps, None);
                    let stdout = vm.take_stdout();
                    if !json && !stdout.is_empty() {
                        print!("{stdout}");
                    }
                    match res {
                        Ok(_) => None,
                        Err(VmError::Trap { code, message, span }) => {
                            Some(format_located_trap(&sources, span, code, &message))
                        }
                        Err(e) => Some(e.to_string()),
                    }
                }
                TestBackend::Jit => match LiveSession::new(mir.clone(), jit_opts.clone()) {
                    Ok(mut session) => {
                        let res = session.call_by_name_with_caps(fn_name, Vec::new(), &mut caps);
                        let stdout = session.take_stdout();
                        if !json && !stdout.is_empty() {
                            print!("{stdout}");
                        }
                        match res {
                            Ok(_) => None,
                            Err(CraneliftError::Trap { code, message, span }) => {
                                Some(format_located_trap(&sources, span, code, &message))
                            }
                            Err(e) => Some(e.to_string()),
                        }
                    }
                    Err(e) => Some(e.to_string()),
                },
            };
            (msg, String::new())
        };
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let ok = err_msg.is_none();
        if ok {
            passed += 1;
        } else {
            failed += 1;
            if !no_record {
                let save_override = save_run.filter(|s| !s.is_empty());
                let msg = err_msg.as_deref().unwrap_or("test failed");
                match crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
                    save_path: save_override,
                    file,
                    func: fn_name,
                    args: &[],
                    is_trap: true,
                    trap_kind: slime_debug::TrapKind::Assertion,
                    trap_code: "TEST_FAIL",
                    message: msg,
                    line: 1,
                    col: 1,
                    stdout: "",
                    cap_trace: &[],
                }) {
                    Ok(p) => {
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
                println!("test {test_name} ... ok ({ms:.2} ms)");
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
    if gpu_oracle {
        run_gpu_oracle_for_path(
            file,
            &mut passed,
            &mut failed,
            filter,
            json,
            &mut results_json,
            !tests.is_empty(),
        )?;
    }
    results_json.push(']');
    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;

    if json {
        println!(
            "{{\"file\":\"{}\",\"backend\":\"{backend_name}\",\"jit_verify\":{effective_verify},\"gpu_oracle\":{gpu_oracle},\"passed\":{passed},\"failed\":{failed},\"elapsed_ms\":{total_ms:.3},\"tests\":{results_json}}}",
            json_escape(file)
        );
    } else {
        println!("test result: {passed} passed; {failed} failed ({total_ms:.2} ms)");
    }
    Ok(if failed == 0 { 0 } else { 1 })
}

fn run_gpu_oracle_for_path(
    file: &str,
    passed: &mut usize,
    failed: &mut usize,
    filter: Option<&str>,
    json: bool,
    results_json: &mut String,
    need_comma_first: bool,
) -> Result<(), String> {
    use slime_gpu::{GpuAddressSpace, GpuStage, GpuType};
    use slime_vm::gpu_oracle::{run_compute, run_fragment, run_vertex, OracleValue};
    use std::collections::BTreeMap;

    let source_path = if let Some(pkg_dir) = resolve_package_dir(file) {
        let manifest = slime_pkg::Manifest::load(&pkg_dir.join("slime.toml"))?;
        if let Some(lib) = manifest.lib {
            pkg_dir.join(lib.path).to_string_lossy().into_owned()
        } else {
            pkg_dir.join("src/main.slime").to_string_lossy().into_owned()
        }
    } else {
        file.to_owned()
    };
    let source = read_source(&source_path)?;
    let gpu_mod = compile_to_gpu(&module_stem(&source_path), &source)
        .map_err(|diags| render_diags(&source_path, &source, &diags, json))?;

    let mut emitted_any = need_comma_first;
    for func in &gpu_mod.functions {
        let Some(stage) = func.stage else {
            continue;
        };
        let label = format!("gpu_oracle::{}", func.name);
        if let Some(pat) = filter {
            if !label.contains(pat) && !func.name.contains(pat) {
                continue;
            }
        }
        let t0 = Instant::now();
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
                        .map(|_| OracleValue::zero_for(&gpu_mod, elem))
                        .collect(),
                ),
                other => OracleValue::zero_for(&gpu_mod, other),
            };
            globals.insert(idx as u32, val);
        }
        let err_msg = match stage {
            GpuStage::Compute => run_compute(&gpu_mod, &func.name, [1, 1, 1], &mut globals)
                .err()
                .map(|e| e.to_string()),
            GpuStage::Vertex => {
                let params = func
                    .params
                    .iter()
                    .map(|p| OracleValue::zero_for(&gpu_mod, &p.ty))
                    .collect();
                run_vertex(&gpu_mod, &func.name, params, &globals)
                    .err()
                    .map(|e| e.to_string())
            }
            GpuStage::Fragment => {
                let params = func
                    .params
                    .iter()
                    .map(|p| OracleValue::zero_for(&gpu_mod, &p.ty))
                    .collect();
                run_fragment(&gpu_mod, &func.name, params, &globals)
                    .err()
                    .map(|e| e.to_string())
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
            if ok {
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
        let _ = write!(
            results_json,
            "{{\"name\":\"{}\",\"passed\":{ok},\"elapsed_ms\":{ms:.3},\"error\":{err_json},\"gpu_oracle\":true}}",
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

pub(crate) fn try_compile_shaders(file: &str, source: &str) -> Result<Option<slime_gpu::CompiledGpuBundle>, String> {
    let gpu_mod = match compile_to_gpu(&module_stem(file), source) {
        Ok(g) => g,
        Err(diags) => {
            if diags.is_empty() {
                return Ok(None);
            }
            return Err(render_diags(file, source, &diags, false));
        }
    };
    if !gpu_mod.functions.iter().any(|f| f.stage.is_some()) {
        return Ok(None);
    }
    compile_gpu_module(&gpu_mod, &BackendLimits::default(), &CompileOptions::default())
        .map(Some)
        .map_err(|e| format!("shader compile failed: {e}"))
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

pub(crate) fn try_compile_interop(file: &str, source: &str) -> Result<Option<slime_interop::ExportModule>, String> {
    let name = interop_module_name(&module_stem(file));
    let interop = match compile_to_interop(&name, source) {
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
    let profile = if req.release {
        BuildProfile::Release
    } else {
        BuildProfile::Dev
    };
    let out_dir = PathBuf::from(req.out.unwrap_or("dist"));
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("failed to create `{}`: {e}", out_dir.display()))?;

    let mut artifacts: Vec<String> = Vec::new();
    let target_kind = match req.target {
        BuildTarget::Web | BuildTarget::WebWorklet => TargetKind::Web,
        BuildTarget::Native
        | BuildTarget::Clap
        | BuildTarget::C
        | BuildTarget::Swift
        | BuildTarget::Rust
        | BuildTarget::WindowsX86_64Msvc => TargetKind::Native,
    };

    let mut sources = SourceMap::new();
    let pkg_dir_opt = resolve_package_dir(req.file);
    let (stem, source, package_gpu, mut mir, interop_opt, pkg_ifaces, pkg_links) =
        if let Some(ref pkg_dir) = pkg_dir_opt {
            let pkg = compile_package_with_sources(
                pkg_dir,
                &CompilePkgOptions {
                    target: target_kind,
                    profile,
                    locked: req.locked,
                    offline: req.offline,
                },
                &mut sources,
            )
            .map_err(|diags| render_mapped_diags(&sources, &diags, req.json))?;
            if req.debug { sources = crate::debugging::package_sources(&sources, &pkg.graph); }
            let pkg_links = if target_kind == TargetKind::Native {
                crate::ffi_links::collect_trusted_links(&pkg.graph)?
            } else {
                Vec::new()
            };
            let m = pkg.mir;
            if !req.locked {
                let lock_path = pkg_dir.join("slime.lock");
                if let Err(e) = pkg.lockfile.save(&lock_path) {
                    return Err(format!("failed to write {}: {e}", lock_path.display()));
                }
                artifacts.push(lock_path.display().to_string());
            }
            let stem = pkg.graph.root_name.replace('-', "_");
            let interop = if pkg.interop.functions.is_empty() {
                None
            } else {
                Some(pkg.interop)
            };
            (stem, None, pkg.gpu, m, interop, Some(pkg.interfaces), pkg_links)
        } else {
            let src = read_source(req.file)?;
            sources.add_file(req.file, src.clone());
            let stem = module_stem(req.file);
            let m = compile_verified_mir_with_profile(req.file, &src, profile, target_kind)?;
            let interop = try_compile_interop(req.file, &src)?;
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
                return Err(format!("parameter count mismatch for export `{}`", f.name));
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

    let shaders = if req.emit_shaders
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
            try_compile_shaders(req.file, src)?
        } else {
            package_gpu.as_ref().map(|gpu| {
                compile_gpu_module(gpu, &BackendLimits::default(), &CompileOptions::default())
                    .map_err(|e| format!("shader compile failed: {e}"))
            }).transpose()?
        }
    } else {
        None
    };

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

    let mut debug_bytes = 0u64;
    let profile_name = if req.debug && !req.release { "debug" } else { profile.as_str() };
    let opt = req.opt.unwrap_or(match (req.target, req.window, req.release, req.debug) {
        (_, _, false, true) => OptLevel::O0,
        (BuildTarget::Web, _, _, _) | (BuildTarget::Native, true, true, _) => OptLevel::Oz,
        _ => OptLevel::O3,
    });
    let is_web = matches!(req.target, BuildTarget::Web | BuildTarget::WebWorklet);
    let simd128 = is_web && req.simd128.unwrap_or(req.release && opt == OptLevel::O3);
    let mut resolved_cpu_info: Option<slime_llvm::ResolvedCpu> = None;
    let mut costs = crate::specializations::BuildCosts::default();
    let mut emit_build = |options: &CodegenOptions| {
        let mut emitted = slime_llvm::emit_module_with_sources(&mir, options, req.debug.then_some(&sources))
            .map_err(|error| error.to_string())?;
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
            resolved_cpu_info = Some(slime_llvm::resolve_target_cpu(
                Target::Wasm32,
                slime_llvm::TargetCpu::Generic,
                "wasm32-unknown-unknown",
                simd128,
            ));
            let emitted = emit_build(&opts)?;
            if req.emit_llvm {
                let ll = out_dir.join(format!("{stem}.ll"));
                fs::write(&ll, &emitted.llvm_ir)
                    .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
                artifacts.push(ll.display().to_string());
            }
            let wasm_out = out_dir.join(format!("{stem}.wasm"));
            let mut symbols = Vec::new();
            slime_llvm::driver::compile_wasm_with_symbols(
                &emitted.llvm_ir, &wasm_out, &opts, simd128, Some(&mut symbols),
            ).map_err(|e| e.to_string())?;
            if req.json && !mir.specializations.is_empty() {
                costs.wasm.extend(symbols.iter().map(|s| (s.name.clone(), s.bytes)));
            }
            if req.debug {
                debug_bytes = crate::debugging::web_map(&wasm_out, &mut artifacts, (!req.release).then_some(&sources))?;
            }
            artifacts.push(wasm_out.display().to_string());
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
                    ));
                }
                artifacts.push(html_out.display().to_string());
            }
            wasm_out
        }
        (BuildTarget::WebWorklet, _, _) => {
            let p = build_web_worklet_cartridge(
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
                &mut emit_build,
                &mut artifacts,
            )?;
            resolved_cpu_info = Some(slime_llvm::resolve_target_cpu(
                Target::Wasm32,
                slime_llvm::TargetCpu::Generic,
                "wasm32-unknown-unknown",
                simd128,
            ));
            p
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
        (BuildTarget::Rust, _, _) => {
            export_aliases.extend(wasm_exports.into_iter().map(|name| (name.clone(), name)));
            build_rust_cartridge(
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
                &mut emit_build,
                &mut artifacts,
            )?
        }
        (BuildTarget::WindowsX86_64Msvc, _, _) => {
            export_aliases.extend(wasm_exports.into_iter().map(|name| (name.clone(), name)));
            build_windows_msvc_cartridge(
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
                &mut emit_build,
                &mut artifacts,
            )?
        }
        (BuildTarget::C, _, _) | (BuildTarget::Native, true, _) => {
            // An explicit root list overrides implicit public roots. Include
            // ordinary names even when only one export requests a custom name.
            export_aliases.extend(wasm_exports.into_iter().map(|name| (name.clone(), name)));
            let opts = CodegenOptions {
                target: Target::Native,
                target_cpu: req.target_cpu,
                opt_level: opt,
                profile: mir_profile,
                export_aliases,
                ..CodegenOptions::default()
            };
            resolved_cpu_info = Some(slime_llvm::resolve_target_cpu(
                Target::Native,
                opts.target_cpu,
                &opts.native_triple,
                false,
            ));
            let emitted = emit_build(&opts)?;
            let mut lib_ir = rewrite_weak_trap_ir(&emitted.llvm_ir);
            if let Some(ref em) = interop_opt {
                let hdr = emit_slime_c_header(em, &CEmitOptions::default(), passing, |name| {
                    mir.structs.iter().find(|s| s.name == name).map(|s| {
                        slime_llvm::emit::llvm_type_size_align(&mir, &MirType::Struct(s.id), Target::Native)
                    })
                }).map_err(|e| e.to_string())?;
                let hdr_path = out_dir.join(format!("{stem}.h"));
                if !c_entries.is_empty() {
                    let source = format!("{hdr}\n{c_entries}");
                    lib_ir = slime_llvm::driver::link_c_entries_for_cpu(
                        &lib_ir,
                        &source,
                        opts.target_cpu,
                        &opts.native_triple,
                    ).map_err(|e| e.to_string())?;
                }
                fs::write(&hdr_path, hdr)
                    .map_err(|e| format!("failed to write {}: {e}", hdr_path.display()))?;
                artifacts.push(hdr_path.display().to_string());
            }
            let ll = out_dir.join(format!("{stem}.ll"));
            fs::write(&ll, &lib_ir)
                .map_err(|e| format!("failed to write {}: {e}", ll.display()))?;
            let obj_out = out_dir.join(format!("lib{stem}.o"));
            let mut clang_cmd = ProcessCommand::new("clang");
            if let Some(flag) = opts.target_cpu.clang_flag(&opts.native_triple) {
                clang_cmd.arg(flag);
            }
            let output = clang_cmd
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
            if !req.emit_llvm {
                let _ = fs::remove_file(&ll);
            } else {
                artifacts.push(ll.display().to_string());
            }
            artifacts.push(obj_out.display().to_string());

            if req.release && req.debug {
                debug_bytes = crate::debugging::split_symbols(&obj_out, &mut artifacts)?;
            }
            let cr_dir = out_dir.join(".slime_cr_tmp");
            let _ = fs::create_dir_all(&cr_dir);
            let cr_objs = slime_llvm::compile_cr_math_objects(&cr_dir, &lib_ir, None, &["-fPIC"])
                .map_err(|e| {
                    let _ = fs::remove_dir_all(&cr_dir);
                    e.to_string()
                })?;
            let archive_out = out_dir.join(format!("lib{stem}.a"));
            let mut ar_cmd = ProcessCommand::new("ar");
            ar_cmd.arg("rcs").arg(&archive_out).arg(&obj_out);
            for cr in &cr_objs {
                ar_cmd.arg(cr);
            }
            let ar_out = ar_cmd
                .output()
                .map_err(|e| format!("failed to invoke `ar`: {e}"))?;
            let _ = fs::remove_dir_all(&cr_dir);
            if !ar_out.status.success() {
                return Err(format!(
                    "`ar rcs` failed:\n{}",
                    String::from_utf8_lossy(&ar_out.stderr)
                ));
            }
            artifacts.push(archive_out.display().to_string());

            obj_out
        }
        (BuildTarget::Native, false, true) => {
            let ad = app_adapter.clone().ok_or_else(|| {
                "`--target native --window` requires `@export(\"slime_app_init\")` and `@export(\"slime_app_step\")`".to_owned()
            })?;
            let rt_dir = find_repo_runtime_dir()
                .ok_or_else(|| "could not locate runtime/slime-rt-native/slime_window_x11.c".to_owned())?;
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
            resolved_cpu_info = Some(slime_llvm::resolve_target_cpu(
                Target::Native,
                opts.target_cpu,
                &opts.native_triple,
                false,
            ));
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
            let bin_out = out_dir.join(&stem);

            let mut cmd = ProcessCommand::new("clang");
            if req.debug { cmd.arg("-g"); }
            if let Some(flag) = opts.target_cpu.clang_flag(&opts.native_triple) {
                cmd.arg(flag);
            }
            cmd.arg(if req.release { opt.as_flag() } else if req.debug { "-O0" } else { "-O2" })
                .args(["-ffunction-sections", "-fdata-sections", "-Wl,--gc-sections"])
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
                .arg(rt_dir.join("slime-rt-native/slime_window_x11.c"))
                .arg(rt_dir.join("slime-rt-native/slime_app_x11_main.c"))
                .args(["-lX11", "-lm", "-o"])
                .arg(&bin_out);
            let output = cmd
                .output()
                .map_err(|e| format!("failed to invoke clang for X11 window build: {e}"));
            let _ = fs::remove_dir_all(&cr_dir);
            let output = output?;
            if !output.status.success() {
                return Err(format!(
                    "native X11 build failed:\n{}",
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
            if req.release && !req.debug {
                let _ = ProcessCommand::new("strip").arg(&bin_out).output();
            }
            if !req.emit_llvm {
                let _ = fs::remove_file(&ll);
            } else {
                artifacts.push(ll.display().to_string());
            }
            artifacts.push(bin_out.display().to_string());
            bin_out
        }
        (BuildTarget::Native, false, false) => {
            // The C shim calls the language entry point even when the
            // module also defines explicitly named foreign exports.
            if mir.func_by_name("main").is_some() {
                wasm_exports.push("main".to_owned());
            }
            let opts = CodegenOptions {
                target: Target::Native,
                target_cpu: req.target_cpu,
                opt_level: opt,
                profile: mir_profile,
                wasm_exports,
                export_aliases,
                app_adapter,
                ..CodegenOptions::default()
            };
            resolved_cpu_info = Some(slime_llvm::resolve_target_cpu(
                Target::Native,
                opts.target_cpu,
                &opts.native_triple,
                false,
            ));
            let emitted = emit_build(&opts)?;
            let bin_out = out_dir.join(&stem);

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
                if req.debug { cmd.arg("-g"); }
                if let Some(flag) = opts.target_cpu.clang_flag(&opts.native_triple) {
                    cmd.arg(flag);
                }
                cmd.arg(if req.release { opt.as_flag() } else if req.debug { "-O0" } else { "-O2" })
                    .args(["-ffunction-sections", "-fdata-sections", "-Wl,--gc-sections"])
                    .arg(format!("-I{}", rt_dir.join("slime-rt-native").display()))
                    .arg(format!("-I{}", rt_dir.join("slime-rt-c").display()));
                let cr_dir = out_dir.join(".slime_cr_tmp");
                let _ = fs::create_dir_all(&cr_dir);
                let cr_objs = slime_llvm::compile_cr_math_objects(&cr_dir, &ir_final, None, &[])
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
                    .arg(rt_dir.join("slime-rt-native/slime_streams.c"))
                    .arg(&cli_main_path)
                    .arg("-lm");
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
                    ));
                }
                if req.release && !req.debug {
                    let _ = ProcessCommand::new("strip").arg(&bin_out).output();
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
                        (
                            rename_llvm_main(&emitted.llvm_ir),
                            build_native_harness("__slime_user_main", &ptys, &main_fn.ret_ty, &[], has_print, false)?,
                        )
                    } else {
                        (
                            rename_llvm_main(&emitted.llvm_ir),
                            "int main(void) { return 0; }\n".to_owned(),
                        )
                    }
                } else {
                    (emitted.llvm_ir, "int main(void) { return 0; }\n".to_owned())
                };
                if pkg_links.is_empty() {
                    let compiled = compile_native_with_record(&ir_for_link, &bin_out, &opts, Some(&harness), req.record)
                        .map_err(|e| e.to_string())?;
                    if let Some(source) = compiled.debug_harness {
                        debug_bytes += source.metadata().map_err(|e| e.to_string())?.len();
                        artifacts.push(source.display().to_string());
                    }
                } else {
                    crate::ffi_links::compile_native_with_links(
                        &ir_for_link,
                        &bin_out,
                        &opts,
                        Some(&harness),
                        req.record,
                        &pkg_links,
                    )?;
                }
            }
            artifacts.push(bin_out.display().to_string());
            bin_out
        }
    };

    if req.debug && req.target == BuildTarget::Native && !req.lib && (req.release || cfg!(target_os = "macos")) {
        debug_bytes += crate::debugging::split_symbols(&primary_path, &mut artifacts)?;
    }
    let size_rep = load_size_report_any(&primary_path)?;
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
    if req.json {
        let size_json = format_size_json_with_checks(&size_rep, &checks);
        let specializations = costs.json(&mir, &size_rep);
        let arts = artifacts
            .iter()
            .map(|a| format!("\"{}\"", json_escape(a)))
            .collect::<Vec<_>>()
            .join(",");
        let default_cpu = CodegenOptions::default();
        let cpu_info = resolved_cpu_info.unwrap_or_else(|| {
            slime_llvm::resolve_target_cpu(
                if is_web { Target::Wasm32 } else { Target::Native },
                if is_web { slime_llvm::TargetCpu::Generic } else { req.target_cpu },
                if is_web { "wasm32-unknown-unknown" } else { default_cpu.native_triple.as_str() },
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
        println!(
            "{{\"ok\":{all_passed},\"profile\":\"{}\",\"optimization\":\"{}\",\"target_cpu\":\"{}\",\"resolved_cpu\":\"{}\",\"target_features\":[{feat_json}],\"simd128\":{},\"host_allocator\":{}{record_json},\"artifacts\":[{arts}],\"raw_bytes\":{},\"debug_bytes\":{debug_bytes},\"specializations\":{specializations},\"size\":{size_json}}}",
            profile_name,
            opt.as_flag(),
            json_escape(&cpu_info.requested),
            json_escape(&cpu_info.cpu),
            simd128,
            req.host_allocator,
            size_rep.raw_bytes
        );
    } else {
        println!("Built {} artifact(s) ({}):", artifacts.len(), profile_name);
        for a in &artifacts {
            println!("  {a}");
        }
        println!();
        print!("{}", format_size_table_with_checks(&size_rep, &checks));
        if debug_bytes > 0 { println!("Debug sidecars: {debug_bytes} B"); }
    }
    Ok(if all_passed { 0 } else { 1 })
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
    let gpu_mod = compile_to_gpu(&module_stem(file), &source)
        .map_err(|diags| render_diags(file, &source, &diags, json))?;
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
    let report = db.set_file(file, &source);
    let out = db
        .query_json(query, report.file, offset)
        .map_err(|e| format!("query failed: {e:?}"))?;
    println!("{out}");
    Ok(0)
}

/// `slime dev <file> [--fn F] [--once|--watch] [--max-reloads N] [--json]`
pub fn cmd_dev(
    file: &str,
    func_opt: Option<&str>,
    once: bool,
    max_reloads: usize,
    json: bool,
) -> Result<i32, String> {
    let mut source = read_source(file)?;
    let mut db = SlimeDb::new();
    let _ = db.set_file(file, &source);
    let mut dev_host = crate::dev_host::DevHost::new(file, &source)?;

    let init_t = Instant::now();
    let mir = compile_verified_mir(file, &source)?;
    let mut session = LiveSession::new(
        mir.clone(),
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..JitOptions::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let init_ms = init_t.elapsed().as_secs_f64() * 1000.0;
    let gpu_ok = try_compile_shaders(file, &source)?.is_some();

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

    if once {
        return Ok(0);
    }

    let mut reloads = 0usize;
    loop {
        std::thread::sleep(Duration::from_millis(120));
        let Ok(next_src) = fs::read_to_string(file) else {
            continue;
        };
        if next_src == source {
            continue;
        }
        source = next_src;
        let rep = db.set_file(file, &source);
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

        let t0 = Instant::now();
        let next_mir = match compile_verified_mir(file, &source) {
            Ok(m) => m,
            Err(err) => {
                if json {
                    println!(
                        "{{\"event\":\"error\",\"message\":\"{}\"}}",
                        json_escape(&err)
                    );
                } else {
                    eprintln!("reload rejected (keeping active version): {err}");
                }
                continue;
            }
        };

        let mut swapped = 0usize;
        let mut swap_failed = false;
        for f in &next_mir.functions {
            if session
                .hot_swap_by_name(&f.name, f.clone())
                .is_ok()
            {
                swapped += 1;
            } else {
                swap_failed = true;
            }
        }
        let mut fallback_reset = false;
        if swap_failed {
            if let Ok(fresh) = LiveSession::new(
                next_mir,
                JitOptions {
                    verify_mode: VerifyMode::Full,
                    ..JitOptions::default()
                },
            ) {
                session = fresh;
                fallback_reset = true;
            }
        }
        let reload_gpu = matches!(try_compile_shaders(file, &source), Ok(Some(_)));
        let reload_outcome = dev_host.apply_source_reload(&source, u32::from(reload_gpu));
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
        let reload_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let val = func_opt.and_then(|n| session.call_by_name(n, Vec::new()).ok());
        reloads += 1;

        if json {
            let v_json = val
                .as_ref()
                .map(value_to_json)
                .unwrap_or_else(|| "null".to_owned());
            println!(
                "{{\"event\":\"reload\",\"reload\":{reloads},\"swapped\":{swapped},\"fallback_reset\":{fallback_reset},\"reload_ms\":{reload_ms:.3},\"gpu_shaders\":{reload_gpu},\"gen\":{reload_gen},\"state_bytes\":{state_bytes},\"schema_rolled_back\":{rolled_back},\"result\":{v_json}}}"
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

