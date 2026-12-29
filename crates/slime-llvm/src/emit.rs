use std::fmt::Write as _;

#[path = "view.rs"]
mod view;
#[path = "native_memory.rs"]
mod native_memory;
#[path = "wrapping_fold.rs"]
mod wrapping_fold;
#[path = "abi.rs"]
pub(crate) mod abi;
#[path = "compute.rs"]
pub mod compute;
#[path = "conc.rs"]
mod conc;
#[path = "task_failure.rs"]
mod task_failure;
#[path = "cap_emit.rs"]
mod cap_emit;
use crate::debug::DebugInfo;

use crate::app_adapter::{emit_app_adapter, AppAdapterSpec};

use slime_mir::{
    align_up, check_release_invariants, clean_expr_label, is_internal_temp_name, place_type,
    refinement_operand_for_assert, release_roots, tree_shake, AggregateKind, BinOp, BuildProfile,
    CastKind, ConstValue, Function, LocalId, Module, Operand, Place, Projection, Rvalue, Span,
    Statement, Terminator, TrapCode, TrapOperandKind, TrapTable, Type, UnOp,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Native,
    Wasm32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptLevel {
    O0,
    O2,
    O3,
    Oz,
}

impl OptLevel {
    pub fn as_flag(self) -> &'static str {
        match self {
            OptLevel::O0 => "-O0",
            OptLevel::O2 => "-O2",
            OptLevel::O3 => "-O3",
            OptLevel::Oz => "-Oz",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrapMode {
    /// Emits minimal `call void @llvm.trap()` (single `unreachable` opcode in wasm32).
    Unreachable,
    /// Records exact `TrapCode` (`__slime_trap_code` global in wasm32, `__slime_trap(code)` call in native) before trapping.
    TrapCode,
    /// Emits dense `TrapSiteId` + runtime operand values + call-frame tracking backed by a sidecar `.traps.json`.
    TrapSite,
}

#[derive(Clone, Debug)]
pub struct CodegenOptions {
    pub target: Target,
    pub target_cpu: crate::target::TargetCpu,
    pub simd128: bool,
    pub opt_level: OptLevel,
    pub trap_mode: TrapMode,
    pub tree_shake: bool,
    pub strip_wasm: bool,
    /// Reserve shared buffers from JavaScript even if the Wasm kernel never allocates.
    pub host_allocator: bool,
    pub native_triple: String,
    pub wasm_exports: Vec<String>,
    /// Optional `(mir_fn_name, exported_symbol)` aliases for `@export("custom_sym")`.
    /// Emits external ABI symbols under `exported_symbol` on both native and `wasm32`
    /// while keeping internal MIR calls intact.
    pub export_aliases: Vec<(String, String)>,
    /// Hard §13 release invariant profile (default `BuildProfile::Dev`).
    /// `BuildProfile::Release` rejects reachable `Replay.*` / test functions and strips all dev items.
    pub profile: BuildProfile,
    /// Optional single-owner `@world` host adapter emitting flat `slime_app_*` entry points.
    pub app_adapter: Option<AppAdapterSpec>,
    /// When `Some(print_ok)` on `Target::Native` and `main` returns `Result<T, E>`,
    /// emits `@__slime_result_main() -> i32` using post-shake enum/struct IDs.
    pub result_main: Option<bool>,
}

/// Canonical default LLVM triple for the current host platform.
pub fn host_triple() -> &'static str {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("aarch64", "macos") => "arm64-apple-darwin",
        ("aarch64", "linux") => "aarch64-unknown-linux-gnu",
        ("x86_64", "macos") => "x86_64-apple-darwin",
        ("x86_64", "windows") => "x86_64-pc-windows-msvc",
        _ => "x86_64-pc-linux-gnu",
    }
}

impl Default for CodegenOptions {
    fn default() -> Self {
        Self {
            target: Target::Native,
            target_cpu: crate::target::TargetCpu::Generic,
            simd128: false,
            opt_level: OptLevel::O3,
            trap_mode: TrapMode::TrapCode,
            tree_shake: true,
            strip_wasm: true,
            host_allocator: false,
            native_triple: host_triple().to_string(),
            wasm_exports: Vec::new(),
            export_aliases: Vec::new(),
            profile: BuildProfile::Dev,
            app_adapter: None,
            result_main: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CodegenError {
    pub message: String,
}

impl CodegenError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
        }
    }
}

impl std::fmt::Display for CodegenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "codegen error: {}", self.message)
    }
}

impl std::error::Error for CodegenError {}

#[derive(Clone, Debug)]
pub struct EmissionCost {
    pub ir_bytes: usize,
    pub elapsed: std::time::Duration,
}

#[derive(Clone, Debug)]
pub struct EmittedModule {
    /// The target attributes used in this module, including the active Clang defaults.
    pub resolved_cpu: crate::target::ResolvedCpu,
    pub specializations: std::collections::BTreeMap<String, EmissionCost>,
    pub llvm_ir: String,
    pub target: Target,
    pub exported_functions: Vec<String>,
    pub uses_allocator: bool,
    pub uses_tables: bool,
    pub trap_table: TrapTable,
}

fn is_aarch64_native(options: &CodegenOptions) -> bool {
    options.target == Target::Native
        && (options.native_triple.starts_with("arm64")
            || options.native_triple.starts_with("aarch64"))
}

fn is_x86_64_native(options: &CodegenOptions) -> bool {
    options.target == Target::Native && options.native_triple.starts_with("x86_64-")
}

/// Emits self-contained, well-typed LLVM 18 IR (opaque pointers `ptr`) for `module`.
/// Runs whole-program reachability tree-shaking first when `options.tree_shake` is set.
pub fn emit_module(module: &Module, options: &CodegenOptions) -> Result<EmittedModule, CodegenError> {
    emit_module_with_sources(module, options, None)
}

/// Attaches debug metadata only when a matching compilation source map is supplied.
pub fn emit_module_with_sources(
    module: &Module,
    options: &CodegenOptions,
    sources: Option<&slime_diagnostics::SourceMap>,
) -> Result<EmittedModule, CodegenError> {
    emit_module_with_compute(module, options, sources, &[])
}

/// Include opt-in pointwise loops as roots and emit against the remapped MIR types.
pub fn emit_module_with_compute(
    module: &Module,
    options: &CodegenOptions,
    sources: Option<&slime_diagnostics::SourceMap>,
    batches: &[compute::Batch],
) -> Result<EmittedModule, CodegenError> {
    emit_module_with_compute_and_barriers(module, options, sources, batches, false)
}

/// Like [`emit_module_with_compute`], optionally emitting `@slime_cap_db_barrier` calls
/// when `fault_inject` is `true` (default `false` omits all barrier symbols completely).
pub fn emit_module_with_compute_and_barriers(
    module: &Module,
    options: &CodegenOptions,
    sources: Option<&slime_diagnostics::SourceMap>,
    batches: &[compute::Batch],
    fault_inject: bool,
) -> Result<EmittedModule, CodegenError> {
    emit_module_with_record_sites(module, options, sources, batches, fault_inject, None)
}

#[path = "record_sites.rs"]
mod record_sites;

/// The recording map is independent of debug info. Regular builds pass None.
pub fn emit_module_with_record_sites(
    module: &Module,
    options: &CodegenOptions,
    sources: Option<&slime_diagnostics::SourceMap>,
    batches: &[compute::Batch],
    fault_inject: bool,
    record_files: Option<&slime_diagnostics::SourceMap>,
) -> Result<EmittedModule, CodegenError> {
    emit_module_inner(module, options, sources, batches, fault_inject, record_files, sources)
}

/// Emits IR with trap-site source labels without enabling DWARF debug info.
pub fn emit_module_with_trap_sources(
    module: &Module,
    options: &CodegenOptions,
    sources: Option<&slime_diagnostics::SourceMap>,
    trap_sources: Option<&slime_diagnostics::SourceMap>,
) -> Result<EmittedModule, CodegenError> {
    emit_module_inner(module, options, sources, &[], false, None, trap_sources)
}

/// Full build emission keeping DWARF debug info separate from trap-site labels.
pub fn emit_module_with_build_sources(
    module: &Module,
    options: &CodegenOptions,
    sources: Option<&slime_diagnostics::SourceMap>,
    batches: &[compute::Batch],
    fault_inject: bool,
    record_files: Option<&slime_diagnostics::SourceMap>,
    trap_sources: Option<&slime_diagnostics::SourceMap>,
) -> Result<EmittedModule, CodegenError> {
    emit_module_inner(module, options, sources, batches, fault_inject, record_files, trap_sources)
}

#[derive(Default)]
struct TrapMsgs {
    msgs: Vec<String>,
    ids: std::collections::HashMap<String, usize>,
}

impl TrapMsgs {
    fn intern(&mut self, msg: String) -> (usize, usize) {
        let len = msg.len();
        if let Some(&id) = self.ids.get(&msg) {
            return (id, len);
        }
        let id = self.msgs.len();
        self.ids.insert(msg.clone(), id);
        self.msgs.push(msg);
        (id, len)
    }

    fn emit_ir(&self, out: &mut String) {
        if self.msgs.is_empty() {
            return;
        }
        if !out.contains("@write(") {
            let _ = writeln!(out, "declare i64 @write(i32, ptr, i64)");
        }
        for (id, msg) in self.msgs.iter().enumerate() {
            let bytes = msg.as_bytes();
            let mut esc = String::with_capacity(bytes.len());
            for &b in bytes {
                if (0x20..=0x7E).contains(&b) && b != b'"' && b != b'\\' {
                    esc.push(b as char);
                } else {
                    let _ = write!(esc, "\\{b:02X}");
                }
            }
            let _ = writeln!(
                out,
                "@.slime.trap.{id} = private unnamed_addr constant [{} x i8] c\"{esc}\", align 1",
                bytes.len()
            );
        }
        let _ = writeln!(
            out,
            "define internal void @__slime_trap_report(i32 %code, ptr %msg, i64 %len) cold noreturn nounwind #0 {{"
        );
        let _ = writeln!(out, "  %ignored = call i64 @write(i32 2, ptr %msg, i64 %len)");
        let _ = writeln!(out, "  call void @__slime_trap(i32 %code)");
        let _ = writeln!(out, "  unreachable");
        let _ = writeln!(out, "}}");
    }
}

fn emit_module_inner(
    module: &Module,
    options: &CodegenOptions,
    sources: Option<&slime_diagnostics::SourceMap>,
    batches: &[compute::Batch],
    fault_inject: bool,
    record_files: Option<&slime_diagnostics::SourceMap>,
    trap_sources: Option<&slime_diagnostics::SourceMap>,
) -> Result<EmittedModule, CodegenError> {
    let record_files = record_files.filter(|_| options.target == Target::Native);
    let trap_sources = trap_sources.or(sources);
    let emit_trap_reports = options.target == Target::Native
        && options.trap_mode == TrapMode::TrapCode;
    let mut trap_msgs = TrapMsgs::default();
    let mut explicit_roots: Vec<_> = options
        .wasm_exports
        .iter()
        .filter_map(|name| module.func_by_name(name).map(|f| f.id))
        .collect();
    let native_maps = options.target == Target::Native && !batches.is_empty();
    if native_maps && options.export_aliases.is_empty() && explicit_roots.is_empty() {
        explicit_roots = release_roots(module, &[]);
    }
    for batch in batches {
        let f = module.func_by_name(&batch.function)
            .ok_or_else(|| CodegenError::new(format!("missing compute function {}", batch.function)))?;
        if !explicit_roots.contains(&f.id) {
            explicit_roots.push(f.id);
        }
    }
    for (mir_name, _) in &options.export_aliases {
        if let Some(f) = module.func_by_name(mir_name) {
            if !explicit_roots.contains(&f.id) {
                explicit_roots.push(f.id);
            }
        }
    }
    let adapter_syms: Vec<String> = options
        .app_adapter
        .as_ref()
        .map(AppAdapterSpec::exported_symbols)
        .unwrap_or_default();
    if let Some(ref adapter) = options.app_adapter {
        for mir_name in adapter.required_mir_fns() {
            if let Some(f) = module.func_by_name(mir_name) {
                if !explicit_roots.contains(&f.id) {
                    explicit_roots.push(f.id);
                }
            }
        }
    }

    let shake = |roots: &[slime_mir::FuncId]| {
        let mut shaken = tree_shake(module, roots).0;
        if native_maps {
            // The scalar tail needs its helper reachable, but an internal map
            // such as "div" must never replace a C library symbol.
            shaken.entry_points.retain(|id| {
                let f = &shaken.functions[id.index()];
                f.is_pub || !batches.iter().any(|batch| batch.function == f.name)
                    || options.export_aliases.iter().any(|(name, _)| name == &f.name)
            });
        }
        shaken
    };
    let shaken_owned;
    let m: &Module = if options.profile == BuildProfile::Release {
        let rel_roots = release_roots(module, &explicit_roots);
        if let Err(diags) = check_release_invariants(module, &rel_roots) {
            let msgs: Vec<String> = diags
                .into_iter()
                .map(|d| format!("[{}] {}", d.code, d.message))
                .collect();
            return Err(CodegenError::new(format!(
                "release invariant violated:\n{}",
                msgs.join("\n")
            )));
        }
        shaken_owned = shake(&rel_roots);
        &shaken_owned
    } else if options.tree_shake {
        shaken_owned = shake(&explicit_roots);
        &shaken_owned
    } else {
        module
    };

    let uses_tasks = conc::module_uses_tasks(m);
    if options.target == Target::Wasm32 && uses_tasks {
        for f in &m.functions {
            if matches!(
                f.intrinsic,
                Some(
                    slime_mir::MirIntrinsic::ChanRecvWait { .. }
                        | slime_mir::MirIntrinsic::ChanSendWait { .. }
                )
            ) {
                return Err(CodegenError::new(
                    "[E0426] Chan.recv_wait / Chan.send_wait require parked-task resumption, which is unavailable on freestanding wasm32 (use Chan.recv_state / Chan.try_send_owned instead)",
                ));
            }
        }
    }
    let uses_tables = module_uses_tables(m);
    let uses_columns = module_uses_columns(m);
    let column_loops = uses_columns
        && options.opt_level == OptLevel::O3
        && is_aarch64_native(options)
        && !options.native_triple.starts_with("aarch64_be");
    let uses_alloc = uses_tables
        || uses_columns
        || module_uses_alloc(m)
        || (options.target == Target::Wasm32 && options.host_allocator);
    let uses_slices = module_mentions_slice_types(m);

    let mut out = String::with_capacity(4096);
    let triple = match options.target {
        Target::Native => options.native_triple.as_str(),
        Target::Wasm32 => "wasm32-unknown-unknown",
    };
    let _ = writeln!(out, "; Generated by slime-llvm (LLVM 18 opaque pointers)");
    let source_name = if options.target == Target::Wasm32 && options.strip_wasm {
        "slime_module"
    } else {
        m.name.as_str()
    };
    let _ = writeln!(out, "source_filename = \"{}\"", source_name);
    if let Some(layout) = crate::target::canonical_datalayout(options.target, triple) {
        let _ = writeln!(out, "target datalayout = \"{layout}\"");
    }
    let _ = writeln!(out, "target triple = \"{}\"", triple);
    if options.target == Target::Native {
        options.target_cpu.validate_for_triple(triple)?;
    }
    let resolved_cpu = crate::target::resolve_target_cpu(
        options.target,
        options.target_cpu,
        triple,
        options.simd128,
    );
    let _ = writeln!(out);

    // Emit target-specific slice ABI type:
    // - Native 64-bit: `{ ptr, i64 }` (16 B, align 8 — matches Cranelift & C11/C++17 `size_t`)
    // - Wasm32:        `{ ptr, i32 }` (8 B, align 4  — matches slime-interop WASM32 & slime_host.mjs)
    if uses_slices {
        match options.target {
            Target::Native => {
                let _ = writeln!(out, "%slime.Slice = type {{ ptr, i64 }}");
                if !m.adapted_slice_elements.is_empty() {
                    let _ = writeln!(out, "%slime.View = type {{ ptr, i64, i64, i64, ptr, ptr, ptr }}");
                }
            }
            Target::Wasm32 => {
                let _ = writeln!(out, "%slime.Slice = type {{ ptr, i32 }}");
            }
        }
    }

    // Emit struct types.
    for s in &m.structs {
        let fields: Vec<String> = s.fields.iter().enumerate().map(|(i, f)| {
            storage_type(m, &f.ty, field_width(m, s.id, i, options.target))
        }).collect();
        if fields.is_empty() {
            let _ = writeln!(out, "%struct.S{} = type {{}}", s.id.0);
        } else {
            let _ = writeln!(out, "%struct.S{} = type {{ {} }}", s.id.0, fields.join(", "));
        }
    }

    // Emit enum types: compact `{ i32 }` for unit-only enums, 8-byte aligned payload for others.
    for e in &m.enums {
        let max_bytes = enum_max_payload_bytes(m, e.id.0, options.target);
        if max_bytes == 0 {
            let _ = writeln!(out, "%enum.E{} = type {{ i32 }}", e.id.0);
        } else {
            let words = max_bytes.div_ceil(8);
            let _ = writeln!(out, "%enum.E{} = type {{ i32, [{} x i64] }}", e.id.0, words);
        }
    }

    if uses_tables || module_mentions_table_types(m) {
        let _ = writeln!(out, "%slime.Handle = type {{ i32, i32, i32 }}");
        let _ = writeln!(out, "%slime.Slot = type {{ i32, i32, i32 }}");
        let _ = writeln!(
            out,
            "%slime.Table = type {{ ptr, i32, i32, i32, i32, i32, ptr, ptr, ptr, i32, i32, i32 }}"
        );
    }
    if uses_columns || module_mentions_columns_types(m) {
        let _ = writeln!(out, "%slime.Columns = type {{ ptr, i32, i32 }}");
    }
    let _ = writeln!(out);

    // T13b extern "c" declarations (zero bytes when module has no extern_fns).
    for ext in &m.extern_fns {
        if native_memory::emit(&mut out, m, ext, options.target)? {
            continue;
        }
        let ext_ret = llvm_type(m, &ext.ret);
        let ext_ret = if ext_ret == "{}" { "void" } else { &ext_ret };
        let ext_params: Vec<String> = ext
            .params
            .iter()
            .filter(|t| !matches!(t, Type::Unit))
            .map(|t| llvm_type(m, t))
            .collect();
        let _ = writeln!(
            out,
            "declare {ext_ret} @{}({})",
            ext.symbol,
            ext_params.join(", ")
        );
    }

    // Trap declarations / globals.
    for t in ["i32", "i64"] {
        let _ = writeln!(out, "declare {t} @llvm.ctpop.{t}({t})");
        let _ = writeln!(out, "declare {t} @llvm.ctlz.{t}({t}, i1 immarg)");
        let _ = writeln!(out, "declare {t} @llvm.cttz.{t}({t}, i1 immarg)");
    }
    let _ = writeln!(out, "declare void @llvm.trap() noreturn nounwind");
    let _ = writeln!(out, "declare void @llvm.assume(i1) nounwind");
    match (options.target, options.trap_mode) {
        (Target::Wasm32, TrapMode::TrapCode) => {
            let _ = writeln!(out, "@__slime_trap_code = global i32 0, align 4");
            let _ = writeln!(
                out,
                "define hidden void @__slime_trap(i32 %code) cold noreturn nounwind #0 {{"
            );
            let _ = writeln!(out, "  store i32 %code, ptr @__slime_trap_code, align 4");
            let _ = writeln!(out, "  call void @llvm.trap()");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "}}");
        }
        (Target::Native, TrapMode::TrapCode) => {
            let _ = writeln!(out, "declare void @__slime_trap(i32) cold noreturn nounwind");
        }
        (Target::Wasm32, TrapMode::TrapSite) => {
            let _ = writeln!(out, "@__slime_trap_code = global i32 0, align 4");
            let _ = writeln!(out, "@__slime_trap_site_id = global i32 -1, align 4");
            let _ = writeln!(out, "@__slime_trap_val0 = global i64 0, align 8");
            let _ = writeln!(out, "@__slime_trap_val1 = global i64 0, align 8");
            let _ = writeln!(out, "@__slime_frame_depth = global i32 0, align 4");
            let _ = writeln!(out, "@__slime_frame_funcs = global [512 x i32] zeroinitializer, align 4");
            let _ = writeln!(out, "@__slime_frame_sites = global [512 x i32] zeroinitializer, align 4");
            let _ = writeln!(
                out,
                "define hidden void @__slime_trap_site(i32 %code, i32 %site, i64 %v0, i64 %v1) cold noreturn nounwind #0 {{"
            );
            let _ = writeln!(out, "  store i32 %code, ptr @__slime_trap_code, align 4");
            let _ = writeln!(out, "  %use_cur = icmp eq i32 %site, -1");
            let _ = writeln!(out, "  %old_site = load i32, ptr @__slime_trap_site_id, align 4");
            let _ = writeln!(out, "  %eff_site = select i1 %use_cur, i32 %old_site, i32 %site");
            let _ = writeln!(out, "  store i32 %eff_site, ptr @__slime_trap_site_id, align 4");
            let _ = writeln!(out, "  store i64 %v0, ptr @__slime_trap_val0, align 8");
            let _ = writeln!(out, "  store i64 %v1, ptr @__slime_trap_val1, align 8");
            let _ = writeln!(out, "  call void @llvm.trap()");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "}}");
            let _ = writeln!(
                out,
                "define hidden void @__slime_trap(i32 %code) cold noreturn nounwind #0 {{"
            );
            let _ = writeln!(out, "  call void @__slime_trap_site(i32 %code, i32 -1, i64 0, i64 0)");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "}}");
            let _ = writeln!(
                out,
                "define hidden void @__slime_set_trap_site_id(i32 %site) nounwind #0 {{"
            );
            let _ = writeln!(out, "  store i32 %site, ptr @__slime_trap_site_id, align 4");
            let _ = writeln!(out, "  ret void");
            let _ = writeln!(out, "}}");
            let _ = writeln!(
                out,
                "define hidden i32 @__slime_frame_push(i32 %func_id) nounwind #0 {{"
            );
            let _ = writeln!(out, "  %d = load i32, ptr @__slime_frame_depth, align 4");
            let _ = writeln!(out, "  %ok = icmp ult i32 %d, 512");
            let _ = writeln!(out, "  br i1 %ok, label %save, label %done");
            let _ = writeln!(out, "save:");
            let _ = writeln!(out, "  %fp = getelementptr [512 x i32], ptr @__slime_frame_funcs, i32 0, i32 %d");
            let _ = writeln!(out, "  store i32 %func_id, ptr %fp, align 4");
            let _ = writeln!(out, "  %sp = getelementptr [512 x i32], ptr @__slime_frame_sites, i32 0, i32 %d");
            let _ = writeln!(out, "  store i32 -1, ptr %sp, align 4");
            let _ = writeln!(out, "  br label %done");
            let _ = writeln!(out, "done:");
            let _ = writeln!(out, "  %nd = add i32 %d, 1");
            let _ = writeln!(out, "  store i32 %nd, ptr @__slime_frame_depth, align 4");
            let _ = writeln!(out, "  ret i32 %d");
            let _ = writeln!(out, "}}");
            let _ = writeln!(
                out,
                "define hidden void @__slime_frame_set_site(i32 %depth, i32 %site) nounwind #0 {{"
            );
            let _ = writeln!(out, "  %ok = icmp ult i32 %depth, 512");
            let _ = writeln!(out, "  br i1 %ok, label %save, label %done");
            let _ = writeln!(out, "save:");
            let _ = writeln!(out, "  %sp = getelementptr [512 x i32], ptr @__slime_frame_sites, i32 0, i32 %depth");
            let _ = writeln!(out, "  store i32 %site, ptr %sp, align 4");
            let _ = writeln!(out, "  br label %done");
            let _ = writeln!(out, "done:");
            let _ = writeln!(out, "  ret void");
            let _ = writeln!(out, "}}");
            let _ = writeln!(
                out,
                "define hidden void @__slime_frame_restore(i32 %depth) nounwind #0 {{"
            );
            let _ = writeln!(out, "  store i32 %depth, ptr @__slime_frame_depth, align 4");
            let _ = writeln!(out, "  ret void");
            let _ = writeln!(out, "}}");
        }
        (Target::Native, TrapMode::TrapSite) => {
            let _ = writeln!(out, "declare void @__slime_trap(i32) cold noreturn nounwind");
            let _ = writeln!(out, "declare void @__slime_trap_site(i32, i32, i64, i64) cold noreturn nounwind");
            let _ = writeln!(out, "declare void @__slime_set_trap_site_id(i32) nounwind");
            let _ = writeln!(out, "declare i32 @__slime_frame_push(i32) nounwind");
            let _ = writeln!(out, "declare void @__slime_frame_set_site(i32, i32) nounwind");
            let _ = writeln!(out, "declare void @__slime_frame_restore(i32) nounwind");
        }
        (_, TrapMode::Unreachable) => {
            let _ = writeln!(
                out,
                "define internal void @__slime_trap(i32 %code) cold noreturn nounwind alwaysinline #0 {{"
            );
            let _ = writeln!(out, "  call void @llvm.trap()");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "}}");
        }
    }
    let _ = writeln!(out);

    // Intrinsic declarations (collected lazily or standard llvm.*).
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.sadd.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.sadd.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.uadd.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.uadd.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.ssub.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.ssub.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.usub.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.usub.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.smul.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.smul.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare i32 @llvm.sadd.sat.i32(i32, i32)");
    let _ = writeln!(out, "declare i64 @llvm.sadd.sat.i64(i64, i64)");
    let _ = writeln!(out, "declare i32 @llvm.uadd.sat.i32(i32, i32)");
    let _ = writeln!(out, "declare i64 @llvm.uadd.sat.i64(i64, i64)");
    let _ = writeln!(out, "declare i32 @llvm.ssub.sat.i32(i32, i32)");
    let _ = writeln!(out, "declare i64 @llvm.ssub.sat.i64(i64, i64)");
    let _ = writeln!(out, "declare i32 @llvm.usub.sat.i32(i32, i32)");
    let _ = writeln!(out, "declare i64 @llvm.usub.sat.i64(i64, i64)");
    if uses_tables && table_retain::arm64_table_optimizations(options) {
        out.push_str(include_str!("retire_slots.ir"));
        out.push_str(include_str!("retain_pattern.ir"));
    }
    if is_aarch64_native(options) {
        let _ = writeln!(out, "declare i32 @llvm.fptosi.sat.i32.f32(float)");
        let _ = writeln!(out, "declare i64 @llvm.fptosi.sat.i64.f64(double)");
    } else if is_x86_64_native(options) {
        let _ = writeln!(out, "declare i32 @llvm.x86.sse.cvttss2si(<4 x float>)");
        let _ = writeln!(out, "declare i64 @llvm.x86.sse2.cvttsd2si64(<2 x double>)");
    }
    for op in ["sqrt", "fabs", "floor", "ceil"] {
        let _ = writeln!(out, "declare float @llvm.{op}.f32(float)");
        let _ = writeln!(out, "declare double @llvm.{op}.f64(double)");
    }
    let _ = writeln!(out, "declare float @llvm.trunc.f32(float)");
    let _ = writeln!(out, "declare double @llvm.trunc.f64(double)");
    let _ = writeln!(
        out,
        "declare void @llvm.memcpy.p0.p0.i64(ptr noalias writeonly, ptr noalias readonly, i64, i1 immarg)"
    );
    let _ = writeln!(
        out,
        "declare void @llvm.memmove.p0.p0.i64(ptr writeonly, ptr readonly, i64, i1 immarg)"
    );
    let _ = writeln!(
        out,
        "declare void @llvm.memset.p0.p0.i64(ptr writeonly, i8, i64, i1 immarg)"
    );
    if column_loops {
        let _ = writeln!(out, "declare <16 x i8> @llvm.aarch64.neon.addp.v16i8(<16 x i8>, <16 x i8>)");
    }
    cap_emit::emit_declarations(&mut out, m, options.target, fault_inject);
    if let Some(files) = record_files {
        record_sites::declare(&mut out, m, files);
    }
    let _ = writeln!(out);

    // Emit allocator ONLY if actually used (pure compute kernels stay tiny with zero allocator!).
    if uses_alloc {
        emit_allocator(&mut out, options.target);
    } else if options.target == Target::Wasm32 && uses_slices {
        let _ = writeln!(out, "declare i32 @llvm.wasm.memory.size.i32(i32)");
    }
    // LLVM may lower any aggregate initialization or copy to a libc call,
    // including allocation-free kernels on targets without bulk memory.
    if options.target == Target::Wasm32 {
        emit_wasm32_libc_shims(&mut out);
    }

    // Emit globals.
    for g in &m.globals {
        let gty = llvm_type(m, &g.ty);
        let init = llvm_const(&g.init);
        let _ = writeln!(out, "@global_{} = global {} {}", g.id.0, gty, init);
    }
    if !m.globals.is_empty() {
        let _ = writeln!(out);
    }

    // Emit SoA table runtime helpers ONLY if used.
    let mut table_conv_types = Vec::new();
    let mut layouts = SoaLayouts::default();
    for f in &m.functions {
        for b in &f.blocks {
            for s in &b.stmts {
                match s {
                    Statement::Assign {
                        rvalue: Rvalue::TableIntoColumns { table },
                        ..
                    } => {
                        if let Ok((Type::Table(etid), _)) = slime_mir::place_type(m, f, table) {
                            table_conv_types.push(etid.0);
                            layouts.packed_columns.insert(etid.0);
                            layouts.packed_tables.insert(etid.0);
                        }
                    }
                    Statement::Assign {
                        rvalue: Rvalue::ColumnsIntoTable { columns, .. },
                        ..
                    } => {
                        if let Ok((Type::Columns(etid), _)) = slime_mir::place_type(m, f, columns) {
                            table_conv_types.push(etid.0);
                            layouts.packed_columns.insert(etid.0);
                            layouts.packed_tables.insert(etid.0);
                        }
                    }
                    Statement::Assign { rvalue: Rvalue::ColumnsProject { columns, .. }, .. }
                    | Statement::ColumnsRetainMut { columns, .. } => {
                        if let Ok((Type::Columns(etid), _)) = slime_mir::place_type(m, f, columns) {
                            layouts.packed_columns.insert(etid.0);
                        }
                    }
                    Statement::TableRetainMut { table, .. }
                    | Statement::TablePairMut { table, .. }
                    | Statement::TableForEachPairMut { table, .. } => {
                        if let Ok((Type::Table(etid), _)) = slime_mir::place_type(m, f, table) {
                            layouts.packed_tables.insert(etid.0);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    table_conv_types.sort();
    table_conv_types.dedup();

    // Initialize debug + TBAA metadata pools before emitting table helpers.
    let mut debug = sources.map(|sources| DebugInfo::new(sources, options)).transpose()?;
    let max_cols = m
        .table_types
        .iter()
        .enumerate()
        .map(|(i, tt)| table_storage_cols(m, i as u32, &tt.elem_ty, options.target, &layouts).len().max(layouts.columns(m, i as u32, options.target).len()))
        .max()
        .unwrap_or(0);
    let mut tbaa = crate::tbaa::Tbaa::new(
        max_cols, uses_tables || uses_columns, column_loops, debug.as_mut(),
    );

    let mut drop_tbl_ids = table_conv_types.clone();
    let mut drop_col_ids = table_conv_types.clone();
    if uses_tables || uses_columns {
        for f in &m.functions {
            for b in &f.blocks {
                for stmt in &b.stmts {
                    if uses_tables {
                        collect_used_table_elem_types(m, f, stmt, &mut drop_tbl_ids);
                    }
                    if uses_columns {
                        collect_used_columns_elem_types(m, f, stmt, &mut drop_col_ids);
                    }
                }
            }
        }
        // Even a returned container with no local Drop gets a destructor.
        // Every nested owning buffer it visits needs its own row helpers.
        let mut roots = drop_tbl_ids.clone();
        roots.extend_from_slice(&drop_col_ids);
        roots.sort_unstable();
        roots.dedup();
        let mut tables_seen = Vec::new();
        let mut columns_seen = Vec::new();
        for id in roots {
            let row = &m.table_types[id as usize].elem_ty;
            if m.type_needs_drop(row) {
                collect_table_elem_types_in_ty(m, row, &mut drop_tbl_ids, &mut tables_seen);
                collect_columns_elem_types_in_ty(m, row, &mut drop_col_ids, &mut columns_seen);
            }
        }
    }
    if uses_tables {
        emit_table_runtime_common(&mut out, options.trap_mode);
        drop_tbl_ids.sort_unstable();
        drop_tbl_ids.dedup();
        for etid in &drop_tbl_ids {
            emit_table_helpers_for_type(&mut out, m, *etid, options.target, &tbaa, &layouts, options.trap_mode)?;
        }
    }

    if uses_columns {
        columns::emit_common(&mut out);
        drop_col_ids.sort_unstable();
        drop_col_ids.dedup();
        for etid in &drop_col_ids {
            let emit_conv = table_conv_types.binary_search(etid).is_ok();
            columns::emit_helpers_for_type(&mut out, m, *etid, options.target, &tbaa, emit_conv, options.trap_mode, &layouts.columns(m, *etid, options.target))?;
        }
    }

    emit_drop_helpers(&mut out, m, options.target, &drop_tbl_ids, &drop_col_ids, &layouts)?;

    // Collect `columns.retain_mut` callbacks so LLVM always inlines them into the
    // `noalias` bitmask compactor loop and auto-vectorizes the eval pass.
    let mut retain_callbacks = std::collections::HashSet::new();
    let mut addr_taken_fns = std::collections::HashSet::new();
    for f in &m.functions {
        for b in &f.blocks {
            for s in &b.stmts {
                if let Statement::ColumnsRetainMut { callback, .. }
                | Statement::ColumnsWithAt { callback, .. } = s
                {
                    retain_callbacks.insert(*callback);
                }
                collect_funcrefs_in_stmt(s, &mut addr_taken_fns);
            }
            match &b.terminator {
                Terminator::Call { callee, args, .. } => {
                    if !matches!(callee, Operand::FuncRef(_)) {
                        collect_funcrefs_in_operand(callee, &mut addr_taken_fns);
                    }
                    for a in args {
                        collect_funcrefs_in_operand(a, &mut addr_taken_fns);
                    }
                }
                Terminator::Branch { cond, .. } => {
                    collect_funcrefs_in_operand(cond, &mut addr_taken_fns);
                }
                Terminator::SwitchInt { discr, .. } => {
                    collect_funcrefs_in_operand(discr, &mut addr_taken_fns);
                }
                Terminator::Return { value, .. } => {
                    collect_funcrefs_in_operand(value, &mut addr_taken_fns);
                }
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
    }

    // Internal-only functions returning unit or <= 16 B enums use scalarized
    // register returns (`i32` / `{ i32, i64 }` / `{ i32, i64, i64 }`), preserving
    // `%enum.E*` memory layout strictly at public / `@export` / extern boundaries.
    let mut sroa_enum_rets = std::collections::HashMap::new();
    for func in &m.functions {
        let is_exported = func.is_pub
            || func.name == "main"
            || m.entry_points.contains(&func.id)
            || options.wasm_exports.contains(&func.name)
            || options.export_aliases.iter().any(|(mir_name, _)| mir_name == &func.name);
        if is_exported || addr_taken_fns.contains(&func.id) || retain_callbacks.contains(&func.id) {
            continue;
        }
        if let Type::Enum(eid) = func.ret_ty {
            if let Some(words) = sroa_enum_words(m, eid.0, options.target) {
                sroa_enum_rets.insert(func.id, (eid, words));
            }
        }
    }

    // Emit functions and populate sidecar trap metadata.
    let mut trap_table = TrapTable::new();
    let func_table_ids: Vec<u32> = m
        .functions
        .iter()
        .map(|func| {
            let (file, line, col, _) = resolve_site_loc(sources, func.span);
            trap_table.add_func(func.name.clone(), file, func.span.file, line, col)
        })
        .collect();
    let mut exported = Vec::new();
    let mut specializations = std::collections::BTreeMap::new();
    let mut slice_checks = std::collections::BTreeSet::new();
    let mut pending_retain_fns = Vec::new();
    conc::emit_task_decls(&mut out, m, options.target);
    let workers = task_failure::Workers::emit(&mut out, m, options, &addr_taken_fns);
    conc::emit_conc_helpers(&mut out, m, options, &workers);
    for (fi, func) in m.functions.iter().enumerate() {
        if func.is_pub || func.name == "main" || m.entry_points.contains(&func.id) {
            exported.push(func.name.clone());
        }
        let start = module.specializations.contains_key(&func.name).then(std::time::Instant::now);
        let offset = out.len();
        let force_inline = retain_callbacks.contains(&func.id);
        let specialized = workers.contains(func.id).then_some(&workers);
        for worker in std::iter::once(None).chain(specialized.map(Some)) {
            emit_function(
                &mut out,
                m,
                func,
                options,
                &tbaa,
                &mut slice_checks,
                &mut pending_retain_fns,
                &sroa_enum_rets,
                &layouts,
                force_inline,
                if worker.is_none() { debug.as_mut() } else { None },
                func_table_ids[fi],
                &mut trap_table,
                sources,
                trap_sources,
                emit_trap_reports.then_some(&mut trap_msgs),
                worker,
                &workers,
                fault_inject,
                record_files,
            )?;
        }
        if let Some(start) = start {
            specializations.insert(func.name.clone(), EmissionCost {
                elapsed: start.elapsed(),
                ir_bytes: out.len() - offset,
            });
        }
    }
    for helper in pending_retain_fns {
        out.push_str(&helper);
    }

    if let Some(print_ok) = options.result_main {
        if options.target == Target::Native {
            if let Some(main_fn) = m.func_by_name("main") {
                if let Some(eid) = crate::result_main::result_enum_id(m, &main_fn.ret_ty) {
                    crate::result_main::emit_result_main_wrapper(m, "main", eid, print_ok, &mut out)?;
                }
            }
        }
    }

    // Emit external symbol aliases for `@export("custom_sym")`, skipping any symbol owned by `app_adapter`.
    for (mir_name, export_sym) in &options.export_aliases {
        if adapter_syms.iter().any(|s| s == export_sym) {
            continue;
        }
        if export_sym == mir_name {
            if !exported.contains(export_sym) {
                exported.push(export_sym.clone());
            }
            continue;
        }
        let Some(func) = m.func_by_name(mir_name) else {
            return Err(CodegenError::new(format!(
                "export_aliases references missing MIR function `{}`",
                mir_name
            )));
        };
        let ret_lty = llvm_type(m, &func.ret_ty);
        let ret_hdr = if ret_lty == "{}" { "void" } else { &ret_lty };
        let sig_params = abi::signature(m, func, options);
        let call_args = sig_params.clone();
        let _ = writeln!(
            out,
            "define {} @{}({}) nounwind alwaysinline #0 {{",
            ret_hdr,
            export_sym,
            sig_params.join(", ")
        );
        if ret_lty == "{}" {
            let _ = writeln!(out, "  call void @{}({})", mir_name, call_args.join(", "));
            let _ = writeln!(out, "  ret void");
        } else {
            let _ = writeln!(
                out,
                "  %r = tail call {} @{}({})",
                ret_lty,
                mir_name,
                call_args.join(", ")
            );
            let _ = writeln!(out, "  ret {} %r", ret_lty);
        }
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
        if !exported.contains(export_sym) {
            exported.push(export_sym.clone());
        }
    }

    for batch in batches {
        let func = m.func_by_name(&batch.function)
            .ok_or_else(|| CodegenError::new(format!("compute function {} unavailable in this profile", batch.function)))?;
        if native_maps && !batch.simd {
            return Err(CodegenError::new("native compute requires a SIMD batch"));
        }
        let scalar_loop = native_maps.then(|| tbaa.scalar_loop(debug.as_mut()));
        compute::append_batch(&mut out, m, options, func, &batch.symbol, &batch.buffers, scalar_loop)
            .map_err(CodegenError::new)?;
        if options.target == Target::Wasm32 {
            exported.push(batch.symbol.clone());
        }
        if batch.simd {
            if !options.simd128 {
                return Err(CodegenError::new("forced SIMD batch requires simd128"));
            }
            let vector = format!("{}_simd", batch.symbol);
            let plan = compute::vector_plan(func, &batch.buffers, options.target)
                .ok_or_else(|| CodegenError::new("unsupported SIMD batch after lowering"))?;
            if native_maps {
                compute::append_scalar(&mut out, &batch.symbol);
                exported.push(format!("{}_scalar", batch.symbol));
            }
            compute::append_simd(&mut out, &batch.symbol, &plan, options.target);
            exported.push(vector);
            if native_maps {
                compute::append_auto(&mut out, &batch.symbol);
                exported.push(format!("{}_auto", batch.symbol));
            }
        }
    }

    if let Some(ref adapter) = options.app_adapter {
        let syms = emit_app_adapter(&mut out, m, adapter, options)?;
        for sym in syms {
            if !exported.contains(&sym) {
                exported.push(sym);
            }
        }
    }

    emit_slice_check_helpers(&mut out, &slice_checks, options.target, &tbaa, options.trap_mode);
    let print_usage = print::PrintUsage::scan(m);
    print::emit_helpers(&mut out, print_usage, options.target);

    // Only declare helpers referenced by this translation unit. Transcendentals
    // use the shared correctly-rounded freestanding C runtime across native and wasm32.
    for name in ["exp", "log", "log2", "tan", "atan2", "sin", "cos", "asin", "acos", "pow", "round"] {
        for (suffix, ty) in [("f", "float"), ("", "double")] {
            let symbol = math_symbol(options.target, name, suffix == "f");
            if out.contains(&format!(" {ty} @{symbol}(")) {
                let second = if matches!(name, "atan2" | "pow") { format!(", {ty}") } else { String::new() };
                let _ = writeln!(out, "declare {ty} @{symbol}({ty}{second})");
            }
        }
    }
    if let Some(debug) = debug {
        debug.finish(&mut out);
    } else {
        tbaa.finish(&mut out);
    }
    trap_msgs.emit_ir(&mut out);
    if options.target == Target::Native && triple.contains("windows-msvc") && out.contains("@write(") {
        let decl = "declare i64 @write(i32, ptr, i64)";
        let wrapper = "declare dllimport i32 @_write(i32, ptr, i32)\n\
define internal i64 @__slime_write(i32 %fd, ptr %buf, i64 %len) nounwind #0 {\n\
  %len32 = trunc i64 %len to i32\n\
  %n = call i32 @_write(i32 %fd, ptr %buf, i32 %len32)\n\
  %ext = sext i32 %n to i64\n\
  ret i64 %ext\n\
}";
        if out.contains(decl) {
            out = out.replacen(decl, wrapper, 1);
        }
        out = out.replace("@write(", "@__slime_write(");
    }
    let feat_attr = resolved_cpu.llvm_features_attr();
    let uwtable = if options.target == Target::Native && triple.contains("windows") {
        " uwtable(sync)"
    } else {
        ""
    };
    if feat_attr.is_empty() {
        let _ = writeln!(
            out,
            "attributes #0 = {{ \"target-cpu\"=\"{}\"{uwtable} }}",
            resolved_cpu.cpu
        );
    } else {
        let _ = writeln!(
            out,
            "attributes #0 = {{ \"target-cpu\"=\"{}\" \"target-features\"=\"{feat_attr}\"{uwtable} }}",
            resolved_cpu.cpu
        );
    }
    Ok(EmittedModule {
        resolved_cpu,
        specializations,
        llvm_ir: out,
        target: options.target,
        exported_functions: exported,
        uses_allocator: uses_alloc,
        uses_tables,
        trap_table,
    })
}

fn module_uses_tables(m: &Module) -> bool {
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for f in &m.functions {
        for l in &f.locals {
            found.clear();
            seen.clear();
            collect_table_elem_types_in_ty(m, &l.ty, &mut found, &mut seen);
            if !found.is_empty() {
                return true;
            }
        }
        for b in &f.blocks {
            for s in &b.stmts {
                match s {
                    Statement::Assign {
                        rvalue:
                            Rvalue::TableNew { .. }
                            | Rvalue::BufferView { .. }
                            | Rvalue::FreezeBuffer { .. }
                            | Rvalue::TableLen { .. }
                            | Rvalue::TableContains { .. }
                            | Rvalue::TableInsert { .. }
                            | Rvalue::TableTryInsert { .. }
                            | Rvalue::TableGet { .. }
                            | Rvalue::TableGetMut { .. }
                            | Rvalue::TableGetAt { .. }
                            | Rvalue::TableHandleAt { .. }
                            | Rvalue::TableIntoColumns { .. }
                            | Rvalue::ColumnsIntoTable { .. },
                        ..
                    }
                    | Statement::TableReserve { .. }
                    | Statement::TableSet { .. }
                    | Statement::TableSetAt { .. }
                    | Statement::TableRemove { .. }
                    | Statement::TableSwapRemove { .. }
                    | Statement::TableRetainMut { .. }
                    | Statement::TablePairMut { .. }
                    | Statement::TableForEachPairMut { .. } => return true,
                    _ => {}
                }
            }
        }
    }
    false
}

fn module_uses_columns(m: &Module) -> bool {
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for f in &m.functions {
        for l in &f.locals {
            found.clear();
            seen.clear();
            collect_columns_elem_types_in_ty(m, &l.ty, &mut found, &mut seen);
            if !found.is_empty() {
                return true;
            }
        }
        for b in &f.blocks {
            for s in &b.stmts {
                match s {
                    Statement::Assign {
                        rvalue:
                            Rvalue::ColumnsNew { .. }
                            | Rvalue::ColumnsLen { .. }
                            | Rvalue::ColumnsCap { .. }
                            | Rvalue::ColumnsTryPush { .. }
                            | Rvalue::ColumnsGetAt { .. }
                            | Rvalue::ColumnsProject { .. }
                            | Rvalue::ColumnsViewLen { .. }
                            | Rvalue::ColumnsViewField { .. }
                            | Rvalue::TableIntoColumns { .. }
                            | Rvalue::ColumnsIntoTable { .. },
                        ..
                    }
                    | Statement::ColumnsReserve { .. }
                    | Statement::ColumnsClear { .. }
                    | Statement::ColumnsPush { .. }
                    | Statement::ColumnsSetAt { .. }
                    | Statement::ColumnsPop { .. }
                    | Statement::ColumnsRemove { .. }
                    | Statement::ColumnsSwapRemove { .. }
                    | Statement::ColumnsRetainMut { .. }
                    | Statement::ColumnsWithAt { .. } => return true,
                    _ => {}
                }
            }
        }
    }
    false
}

fn type_mentions_columns(ty: &Type) -> bool {
    match ty {
        Type::Columns(_) | Type::ColumnsView { .. } => true,
        Type::Array(inner, _) | Type::Ref { inner, .. } => type_mentions_columns(inner),
        Type::Slice { elem, .. } => type_mentions_columns(elem),
        Type::Tuple(elems) => elems.iter().any(type_mentions_columns),
        _ => false,
    }
}

fn module_mentions_columns_types(m: &Module) -> bool {
    m.structs
        .iter()
        .any(|s| s.fields.iter().any(|f| type_mentions_columns(&f.ty)))
        || m.enums.iter().any(|e| {
            e.variants
                .iter()
                .any(|v| v.payload.iter().any(type_mentions_columns))
        })
        || m.globals.iter().any(|g| type_mentions_columns(&g.ty))
        || m.functions.iter().any(|f| {
            type_mentions_columns(&f.ret_ty)
                || f.locals.iter().any(|l| type_mentions_columns(&l.ty))
        })
}

fn type_mentions_table_or_handle(ty: &Type) -> bool {
    match ty {
        Type::Table(_) | Type::Handle(_) => true,
        Type::Array(inner, _) | Type::Ref { inner, .. } => type_mentions_table_or_handle(inner),
        Type::Slice { elem, .. } => type_mentions_table_or_handle(elem),
        Type::Tuple(elems) => elems.iter().any(type_mentions_table_or_handle),
        _ => false,
    }
}

fn module_mentions_table_types(m: &Module) -> bool {
    m.structs
        .iter()
        .any(|s| s.fields.iter().any(|f| type_mentions_table_or_handle(&f.ty)))
        || m.enums.iter().any(|e| {
            e.variants
                .iter()
                .any(|v| v.payload.iter().any(type_mentions_table_or_handle))
        })
        || m.globals
            .iter()
            .any(|g| type_mentions_table_or_handle(&g.ty))
        || m.functions.iter().any(|f| {
            type_mentions_table_or_handle(&f.ret_ty)
                || f.locals
                    .iter()
                    .any(|l| type_mentions_table_or_handle(&l.ty))
        })
}

fn type_mentions_slice(ty: &Type) -> bool {
    match ty {
        Type::Slice { .. } | Type::ColumnsView { .. } => true,
        Type::Array(inner, _) | Type::Ref { inner, .. } => type_mentions_slice(inner),
        Type::Tuple(elems) => elems.iter().any(type_mentions_slice),
        _ => false,
    }
}

fn module_mentions_slice_types(m: &Module) -> bool {
    m.structs
        .iter()
        .any(|s| s.fields.iter().any(|f| type_mentions_slice(&f.ty)))
        || m.enums.iter().any(|e| {
            e.variants
                .iter()
                .any(|v| v.payload.iter().any(type_mentions_slice))
        })
        || m.globals.iter().any(|g| type_mentions_slice(&g.ty))
        || m.functions.iter().any(|f| {
            type_mentions_slice(&f.ret_ty)
                || f.locals.iter().any(|l| type_mentions_slice(&l.ty))
        })
}

fn module_uses_alloc(m: &Module) -> bool {
    if m.has_runtime_objects() || conc::module_uses_conc_alloc(m) {
        return true;
    }
    for f in &m.functions {
        for b in &f.blocks {
            for s in &b.stmts {
                if matches!(
                    s,
                    Statement::Assign {
                        rvalue: Rvalue::Alloc { .. },
                        ..
                    }
                ) {
                    return true;
                }
            }
        }
    }
    false
}

fn collect_used_table_elem_types(
    m: &Module,
    f: &Function,
    s: &Statement,
    out: &mut Vec<u32>,
) {
    let mut push_place = |p: &Place| {
        if let Ok((Type::Table(etid), _)) = slime_mir::place_type(m, f, p) {
            out.push(etid.0);
        }
    };
    match s {
        Statement::Assign { rvalue, .. } => match rvalue {
            Rvalue::TableNew { table_id, .. } => {
                if let Some(td) = m.tables.get(table_id.index()) {
                    out.push(td.elem_type.0);
                }
            }
            Rvalue::BufferView { table, .. }
            | Rvalue::FreezeBuffer { table }
            | Rvalue::TableLen { table }
            | Rvalue::TableContains { table, .. }
            | Rvalue::TableInsert { table, .. }
            | Rvalue::TableTryInsert { table, .. }
            | Rvalue::TableGet { table, .. }
            | Rvalue::TableGetMut { table, .. }
            | Rvalue::TableGetAt { table, .. }
            | Rvalue::TableHandleAt { table, .. } => push_place(table),
            _ => {}
        },
        Statement::TableReserve { table, .. }
        | Statement::TableSet { table, .. }
        | Statement::TableSetAt { table, .. }
        | Statement::TableRemove { table, .. }
        | Statement::TableSwapRemove { table, .. }
        | Statement::TableRetainMut { table, .. }
        | Statement::TablePairMut { table, .. }
        | Statement::TableForEachPairMut { table, .. } => push_place(table),
        Statement::Drop { place, .. } => {
            if let Ok((ty, _)) = slime_mir::place_type(m, f, place) {
                collect_table_elem_types_in_ty(m, &ty, out, &mut Vec::new());
            }
        }
        _ => {}
    }
}

fn collect_table_elem_types_in_ty(
    m: &Module,
    ty: &Type,
    out: &mut Vec<u32>,
    seen: &mut Vec<Type>,
) {
    if seen.contains(ty) {
        return;
    }
    seen.push(ty.clone());
    match ty {
        Type::Table(etid) => {
            out.push(etid.0);
            if let Some(def) = m.table_types.get(etid.index()) {
                if m.type_needs_drop(&def.elem_ty) {
                    collect_table_elem_types_in_ty(m, &def.elem_ty, out, seen);
                }
            }
        }
        Type::Columns(etid) => {
            if let Some(def) = m.table_types.get(etid.index()) {
                if m.type_needs_drop(&def.elem_ty) {
                    collect_table_elem_types_in_ty(m, &def.elem_ty, out, seen);
                }
            }
        }
        Type::Array(elem, _) => collect_table_elem_types_in_ty(m, elem, out, seen),
        Type::Tuple(elems) => {
            for elem in elems {
                collect_table_elem_types_in_ty(m, elem, out, seen);
            }
        }
        Type::Struct(id) => {
            if let Some(def) = m.structs.get(id.index()) {
                for field in &def.fields {
                    collect_table_elem_types_in_ty(m, &field.ty, out, seen);
                }
            }
        }
        Type::Enum(id) => {
            if let Some(def) = m.enums.get(id.index()) {
                for variant in &def.variants {
                    for payload in &variant.payload {
                        collect_table_elem_types_in_ty(m, payload, out, seen);
                    }
                }
            }
        }
        _ => {}
    }
}

fn collect_used_columns_elem_types(
    m: &Module,
    f: &Function,
    s: &Statement,
    out: &mut Vec<u32>,
) {
    let mut push_place = |p: &Place| {
        if let Ok((Type::Columns(etid), _)) = slime_mir::place_type(m, f, p) {
            out.push(etid.0);
        }
    };
    match s {
        Statement::Assign { rvalue, .. } => match rvalue {
            Rvalue::ColumnsNew { elem_type, .. } => out.push(elem_type.0),
            Rvalue::ColumnsLen { columns }
            | Rvalue::ColumnsCap { columns }
            | Rvalue::ColumnsTryPush { columns, .. }
            | Rvalue::ColumnsGetAt { columns, .. }
            | Rvalue::ColumnsProject { columns, .. }
            | Rvalue::ColumnsIntoTable { columns, .. } => push_place(columns),
            Rvalue::TableIntoColumns { table } => {
                if let Ok((Type::Table(etid), _)) = slime_mir::place_type(m, f, table) {
                    out.push(etid.0);
                }
            }
            _ => {}
        },
        Statement::ColumnsReserve { columns, .. }
        | Statement::ColumnsClear { columns, .. }
        | Statement::ColumnsPush { columns, .. }
        | Statement::ColumnsSetAt { columns, .. }
        | Statement::ColumnsPop { columns, .. }
        | Statement::ColumnsRemove { columns, .. }
        | Statement::ColumnsSwapRemove { columns, .. }
        | Statement::ColumnsRetainMut { columns, .. }
        | Statement::ColumnsWithAt { columns, .. } => push_place(columns),
        Statement::Drop { place, .. } => {
            if let Ok((ty, _)) = slime_mir::place_type(m, f, place) {
                collect_columns_elem_types_in_ty(m, &ty, out, &mut Vec::new());
            }
        }
        _ => {}
    }
}

fn collect_columns_elem_types_in_ty(
    m: &Module,
    ty: &Type,
    out: &mut Vec<u32>,
    seen: &mut Vec<Type>,
) {
    if seen.contains(ty) {
        return;
    }
    seen.push(ty.clone());
    match ty {
        Type::Columns(etid) => {
            out.push(etid.0);
            if let Some(def) = m.table_types.get(etid.index()) {
                if m.type_needs_drop(&def.elem_ty) {
                    collect_columns_elem_types_in_ty(m, &def.elem_ty, out, seen);
                }
            }
        }
        Type::Table(etid) => {
            if let Some(def) = m.table_types.get(etid.index()) {
                if m.type_needs_drop(&def.elem_ty) {
                    collect_columns_elem_types_in_ty(m, &def.elem_ty, out, seen);
                }
            }
        }
        Type::Array(elem, _) => collect_columns_elem_types_in_ty(m, elem, out, seen),
        Type::Tuple(elems) => {
            for elem in elems {
                collect_columns_elem_types_in_ty(m, elem, out, seen);
            }
        }
        Type::Struct(id) => {
            if let Some(def) = m.structs.get(id.index()) {
                for field in &def.fields {
                    collect_columns_elem_types_in_ty(m, &field.ty, out, seen);
                }
            }
        }
        Type::Enum(id) => {
            if let Some(def) = m.enums.get(id.index()) {
                for variant in &def.variants {
                    for payload in &variant.payload {
                        collect_columns_elem_types_in_ty(m, payload, out, seen);
                    }
                }
            }
        }
        _ => {}
    }
}

fn emit_allocator(out: &mut String, target: Target) {
    match target {
        Target::Wasm32 => {
            // All heap users share one cursor. Compute the exclusive end in i64
            // so the final wasm32 page and alignment padding cannot wrap.
            let _ = writeln!(out, r#"
declare i32 @llvm.wasm.memory.size.i32(i32)
declare i32 @llvm.wasm.memory.grow.i32(i32, i32)
@__heap_base = external global i8
@__slime_heap_ptr = internal global i64 0, align 8

define ptr @__slime_bump_alloc(i32 %size, i32 %align) nounwind "wasm-export-name"="__slime_bump_alloc" {{
  %n = zext i32 %size to i64
  %p = call ptr @__slime_alloc_aligned(i64 %n, i32 %align)
  ret ptr %p
}}

define internal ptr @__slime_alloc_aligned(i64 %bytes, i32 %align) nounwind #0 {{
entry:
  %mask32 = sub i32 %align, 1
  %extra = and i32 %align, %mask32
  %notpow2 = icmp ne i32 %extra, 0
  %zeroalign = icmp eq i32 %align, 0
  %invalid = or i1 %notpow2, %zeroalign
  br i1 %invalid, label %badalign, label %check
badalign:
  call void @__slime_trap(i32 {alignment})
  unreachable
check:
  %too_big = icmp ugt i64 %bytes, 4294967295
  br i1 %too_big, label %oom, label %reserve
reserve:
  %cursor = load i64, ptr @__slime_heap_ptr, align 8
  %uninit = icmp eq i64 %cursor, 0
  %base32 = ptrtoint ptr @__heap_base to i32
  %base = zext i32 %base32 to i64
  %cur = select i1 %uninit, i64 %base, i64 %cursor
  %mask = zext i32 %mask32 to i64
  %inv = xor i64 %mask, -1
  %padded = add i64 %cur, %mask
  %start = and i64 %padded, %inv
  %empty = icmp eq i64 %bytes, 0
  %len = select i1 %empty, i64 1, i64 %bytes
  %end = add i64 %start, %len
  %overflow = icmp ugt i64 %end, 4294967296
  br i1 %overflow, label %oom, label %capacity
capacity:
  %rounded = add i64 %end, 65535
  %required64 = lshr i64 %rounded, 16
  %required = trunc i64 %required64 to i32
  %pages = call i32 @llvm.wasm.memory.size.i32(i32 0)
  %need_grow = icmp ugt i32 %required, %pages
  br i1 %need_grow, label %grow, label %commit
grow:
  %delta = sub i32 %required, %pages
  %old = call i32 @llvm.wasm.memory.grow.i32(i32 0, i32 %delta)
  %failed = icmp eq i32 %old, -1
  br i1 %failed, label %oom, label %commit
commit:
  store i64 %end, ptr @__slime_heap_ptr, align 8
  %ret = inttoptr i64 %start to ptr
  ret ptr %ret
oom:
  call void @__slime_trap(i32 {oom})
  unreachable
}}

"#, alignment = TrapCode::Alignment as u32, oom = TrapCode::OutOfMemory as u32);
            out.push_str(&include_str!("wasm_heap.ir").replace("OOM_CODE", &(TrapCode::OutOfMemory as u32).to_string()));
        }
        Target::Native => emit_native_allocator(out, false),
    }
}

pub(super) fn emit_native_allocator(out: &mut String, record: bool) {
    let _ = writeln!(out, "declare ptr @malloc(i64)");
    let _ = writeln!(out, "declare void @free(ptr)");
    if record {
        out.push_str("@slime_record_heap_active = external global i8\n");
        out.push_str("declare void @slime_runtime_record_alloc(ptr, i64)\n");
        out.push_str("declare void @slime_runtime_record_free_release(ptr)\n");
    }
    let attrs = if record { "nounwind noinline" } else { "nounwind #0" };
    let _ = writeln!(out, "define internal ptr @__slime_alloc(i64 %bytes) {attrs} {{");
    let _ = writeln!(out, "  %sz_is_z = icmp eq i64 %bytes, 0");
    let _ = writeln!(out, "  %sz = select i1 %sz_is_z, i64 8, i64 %bytes");
    let _ = writeln!(out, "  %p = call ptr @malloc(i64 %sz)");
    let _ = writeln!(out, "  %null = icmp eq ptr %p, null");
    let _ = writeln!(out, "  br i1 %null, label %oom, label %ok");
    let _ = writeln!(out, "ok:");
    if record {
        out.push_str("  %ra = load atomic i8, ptr @slime_record_heap_active monotonic, align 1\n");
        out.push_str("  %rn = icmp ne i8 %ra, 0\n");
        out.push_str("  br i1 %rn, label %rec_alloc, label %done\n");
        out.push_str("rec_alloc:\n");
        out.push_str("  call void @slime_runtime_record_alloc(ptr %p, i64 %bytes)\n");
        out.push_str("  br label %done\n");
        out.push_str("done:\n");
    }
    let _ = writeln!(out, "  ret ptr %p");
    let _ = writeln!(out, "oom:");
    let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfMemory as u32);
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "define internal void @__slime_free(ptr %p) {attrs} {{");
    let _ = writeln!(out, "  %null = icmp eq ptr %p, null");
    let _ = writeln!(out, "  br i1 %null, label %done, label %do_free");
    let _ = writeln!(out, "do_free:");
    if record {
        out.push_str("  %ra = load atomic i8, ptr @slime_record_heap_active monotonic, align 1\n");
        out.push_str("  %rn = icmp ne i8 %ra, 0\n");
        out.push_str("  br i1 %rn, label %rec_free, label %call_free\n");
        out.push_str("rec_free:\n");
        out.push_str("  call void @slime_runtime_record_free_release(ptr %p)\n");
        out.push_str("  br label %done\n");
        out.push_str("call_free:\n");
    }
    let _ = writeln!(out, "  call void @free(ptr %p)");
    let _ = writeln!(out, "  br label %done");
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
}

// Recording is selected at native link time, after the caller has obtained
// the ordinary IR. Substitute only our own complete allocator definition.
// Never instrument unrelated user/FFI malloc calls or report partial counts.
pub(crate) fn recording_ir(ir: &str) -> Result<std::borrow::Cow<'_, str>, CodegenError> {
    let has_allocator = ir.lines().any(|line| {
        let line = line.trim_start();
        (line.starts_with("define ") || line.starts_with("declare "))
            && (line.contains("@__slime_alloc(") || line.contains("@__slime_free("))
    });
    if !has_allocator {
        return Ok(ir.into());
    }
    let mut ordinary = String::new();
    emit_native_allocator(&mut ordinary, false);
    let (before, after) = ir.split_once(&ordinary).ok_or_else(|| {
        CodegenError::new("cannot instrument an unrecognized native Slime allocator")
    })?;
    let mut result = String::with_capacity(ir.len() + 256);
    result.push_str(before);
    emit_native_allocator(&mut result, true);
    result.push_str(after);
    Ok(result.into())
}

/// Self-contained `memset`/`memcpy` for freestanding `wasm32` (`-nostdlib`).
/// Uses LLVM's `"no-builtins"` + `nobuiltin` so `-O3`/`-Oz` loop-idiom recognition
/// never rewrites the body into a recursive call.
fn emit_wasm32_libc_shims(out: &mut String) {
    let _ = writeln!(
        out,
        "define weak ptr @memset(ptr %dst, i32 %val, i32 %len) nounwind nobuiltin \"no-builtins\" {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %vb = trunc i32 %val to i8");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %entry ], [ %ni, %body ]");
    let _ = writeln!(out, "  %done = icmp uge i32 %i, %len");
    let _ = writeln!(out, "  br i1 %done, label %exit, label %body");
    let _ = writeln!(out, "body:");
    let _ = writeln!(out, "  %dp = getelementptr i8, ptr %dst, i32 %i");
    let _ = writeln!(out, "  store i8 %vb, ptr %dp");
    let _ = writeln!(out, "  %ni = add nuw i32 %i, 1");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "exit:");
    let _ = writeln!(out, "  ret ptr %dst");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define weak ptr @memcpy(ptr %dst, ptr %src, i32 %len) nounwind nobuiltin \"no-builtins\" {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %entry ], [ %ni, %body ]");
    let _ = writeln!(out, "  %done = icmp uge i32 %i, %len");
    let _ = writeln!(out, "  br i1 %done, label %exit, label %body");
    let _ = writeln!(out, "body:");
    let _ = writeln!(out, "  %sp = getelementptr i8, ptr %src, i32 %i");
    let _ = writeln!(out, "  %b = load i8, ptr %sp");
    let _ = writeln!(out, "  %dp = getelementptr i8, ptr %dst, i32 %i");
    let _ = writeln!(out, "  store i8 %b, ptr %dp");
    let _ = writeln!(out, "  %ni = add nuw i32 %i, 1");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "exit:");
    let _ = writeln!(out, "  ret ptr %dst");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define weak ptr @memmove(ptr %dst, ptr %src, i32 %len) nounwind nobuiltin \"no-builtins\" {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %di = ptrtoint ptr %dst to i32");
    let _ = writeln!(out, "  %si = ptrtoint ptr %src to i32");
    let _ = writeln!(out, "  %fwd = icmp ule i32 %di, %si");
    let _ = writeln!(out, "  br i1 %fwd, label %fwd_loop, label %bwd_loop");
    let _ = writeln!(out, "fwd_loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %entry ], [ %ni, %fwd_body ]");
    let _ = writeln!(out, "  %fdone = icmp uge i32 %i, %len");
    let _ = writeln!(out, "  br i1 %fdone, label %exit, label %fwd_body");
    let _ = writeln!(out, "fwd_body:");
    let _ = writeln!(out, "  %fsp = getelementptr i8, ptr %src, i32 %i");
    let _ = writeln!(out, "  %fb = load i8, ptr %fsp");
    let _ = writeln!(out, "  %fdp = getelementptr i8, ptr %dst, i32 %i");
    let _ = writeln!(out, "  store i8 %fb, ptr %fdp");
    let _ = writeln!(out, "  %ni = add nuw i32 %i, 1");
    let _ = writeln!(out, "  br label %fwd_loop");
    let _ = writeln!(out, "bwd_loop:");
    let _ = writeln!(out, "  %rem = phi i32 [ %len, %entry ], [ %nrem, %bwd_body ]");
    let _ = writeln!(out, "  %bdone = icmp eq i32 %rem, 0");
    let _ = writeln!(out, "  br i1 %bdone, label %exit, label %bwd_body");
    let _ = writeln!(out, "bwd_body:");
    let _ = writeln!(out, "  %nrem = sub i32 %rem, 1");
    let _ = writeln!(out, "  %bsp = getelementptr i8, ptr %src, i32 %nrem");
    let _ = writeln!(out, "  %bb = load i8, ptr %bsp");
    let _ = writeln!(out, "  %bdp = getelementptr i8, ptr %dst, i32 %nrem");
    let _ = writeln!(out, "  store i8 %bb, ptr %bdp");
    let _ = writeln!(out, "  br label %bwd_loop");
    let _ = writeln!(out, "exit:");
    let _ = writeln!(out, "  ret ptr %dst");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
}

fn emit_helper_trap(out: &mut String, trap_mode: TrapMode, code: TrapCode, v0: &str, v1: &str) {
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(
            out,
            "  call void @__slime_trap_site(i32 {}, i32 -1, i64 {v0}, i64 {v1})",
            code as u32
        );
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", code as u32);
    }
}

fn emit_table_runtime_common(out: &mut String, trap_mode: TrapMode) {
    // Self-contained memcpy/memmove so freestanding wasm32 never emits undefined libc symbols.
    let _ = writeln!(
        out,
        "define internal void @__slime_memcpy(ptr %dst, ptr %src, i64 %len) nounwind nobuiltin #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "loop:");
    let _ = writeln!(out, "  %i = phi i64 [ 0, %entry ], [ %ni, %body ]");
    let _ = writeln!(out, "  %done = icmp uge i64 %i, %len");
    let _ = writeln!(out, "  br i1 %done, label %exit, label %body");
    let _ = writeln!(out, "body:");
    let _ = writeln!(out, "  %sp = getelementptr i8, ptr %src, i64 %i");
    let _ = writeln!(out, "  %b = load i8, ptr %sp");
    let _ = writeln!(out, "  %dp = getelementptr i8, ptr %dst, i64 %i");
    let _ = writeln!(out, "  store i8 %b, ptr %dp");
    let _ = writeln!(out, "  %ni = add nuw i64 %i, 1");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "exit:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define internal void @__slime_memmove(ptr %dst, ptr %src, i64 %len) nounwind nobuiltin #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %di = ptrtoint ptr %dst to i64");
    let _ = writeln!(out, "  %si = ptrtoint ptr %src to i64");
    let _ = writeln!(out, "  %fwd = icmp ule i64 %di, %si");
    let _ = writeln!(out, "  br i1 %fwd, label %fwd_call, label %bwd_loop");
    let _ = writeln!(out, "fwd_call:");
    let _ = writeln!(out, "  call void @__slime_memcpy(ptr %dst, ptr %src, i64 %len) nobuiltin");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "bwd_loop:");
    let _ = writeln!(out, "  %rem = phi i64 [ %len, %entry ], [ %nrem, %bwd_body ]");
    let _ = writeln!(out, "  %z = icmp eq i64 %rem, 0");
    let _ = writeln!(out, "  br i1 %z, label %exit, label %bwd_body");
    let _ = writeln!(out, "bwd_body:");
    let _ = writeln!(out, "  %nrem = sub i64 %rem, 1");
    let _ = writeln!(out, "  %sp = getelementptr i8, ptr %src, i64 %nrem");
    let _ = writeln!(out, "  %b = load i8, ptr %sp");
    let _ = writeln!(out, "  %dp = getelementptr i8, ptr %dst, i64 %nrem");
    let _ = writeln!(out, "  store i8 %b, ptr %dp");
    let _ = writeln!(out, "  br label %bwd_loop");
    let _ = writeln!(out, "exit:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // Common handle validation, slot retirement (FIFO free list + never wrap u32::MAX!), and drop.
    let _ = writeln!(
        out,
        "define internal i32 @__slime_tbl_resolve(ptr %t, %slime.Handle %h) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %htid = extractvalue %slime.Handle %h, 0");
    let _ = writeln!(out, "  %same_t = icmp eq i32 %tid, %htid");
    let _ = writeln!(out, "  br i1 %same_t, label %chk_gen, label %wrong_tbl");
    let _ = writeln!(out, "chk_gen:");
    let _ = writeln!(out, "  %hgen = extractvalue %slime.Handle %h, 2");
    let _ = writeln!(out, "  %gen_z = icmp eq i32 %hgen, 0");
    let _ = writeln!(out, "  br i1 %gen_z, label %stale, label %chk_slot");
    let _ = writeln!(out, "chk_slot:");
    let _ = writeln!(out, "  %hslot = extractvalue %slime.Handle %h, 1");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %in_b = icmp ult i32 %hslot, %slen");
    let _ = writeln!(out, "  br i1 %in_b, label %chk_entry, label %stale");
    let _ = writeln!(out, "chk_entry:");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %hslot");
    let _ = writeln!(out, "  %egen_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 0");
    let _ = writeln!(out, "  %egen = load i32, ptr %egen_p");
    let _ = writeln!(out, "  %eflg_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 2");
    let _ = writeln!(out, "  %eflg = load i32, ptr %eflg_p");
    let _ = writeln!(out, "  %alive_b = and i32 %eflg, 1");
    let _ = writeln!(out, "  %is_alive = icmp ne i32 %alive_b, 0");
    let _ = writeln!(out, "  %gen_eq = icmp eq i32 %egen, %hgen");
    let _ = writeln!(out, "  %ok = and i1 %is_alive, %gen_eq");
    let _ = writeln!(out, "  br i1 %ok, label %ret_ok, label %stale");
    let _ = writeln!(out, "ret_ok:");
    let _ = writeln!(out, "  %didx_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 1");
    let _ = writeln!(out, "  %didx = load i32, ptr %didx_p");
    let _ = writeln!(out, "  ret i32 %didx");
    let _ = writeln!(out, "wrong_tbl:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %wt_tid64 = zext i32 %tid to i64");
        let _ = writeln!(out, "  %wt_htid64 = zext i32 %htid to i64");
        emit_helper_trap(out, trap_mode, TrapCode::WrongTable, "%wt_tid64", "%wt_htid64");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::WrongTable as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "stale:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %st_egen = phi i32 [ 0, %chk_gen ], [ 0, %chk_slot ], [ %egen, %chk_entry ]");
        let _ = writeln!(out, "  %st_slot = extractvalue %slime.Handle %h, 1");
        let _ = writeln!(out, "  %st_hgen = extractvalue %slime.Handle %h, 2");
        let _ = writeln!(out, "  %st_tid64 = zext i32 %tid to i64");
        let _ = writeln!(out, "  %st_tid_hi = shl i64 %st_tid64, 32");
        let _ = writeln!(out, "  %st_slot64 = zext i32 %st_slot to i64");
        let _ = writeln!(out, "  %st_v0 = or i64 %st_tid_hi, %st_slot64");
        let _ = writeln!(out, "  %st_egen64 = zext i32 %st_egen to i64");
        let _ = writeln!(out, "  %st_egen_hi = shl i64 %st_egen64, 32");
        let _ = writeln!(out, "  %st_hgen64 = zext i32 %st_hgen to i64");
        let _ = writeln!(out, "  %st_v1 = or i64 %st_egen_hi, %st_hgen64");
        emit_helper_trap(out, trap_mode, TrapCode::StaleHandle, "%st_v0", "%st_v1");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::StaleHandle as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define internal i1 @__slime_tbl_contains(ptr %t, %slime.Handle %h) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %htid = extractvalue %slime.Handle %h, 0");
    let _ = writeln!(out, "  %hgen = extractvalue %slime.Handle %h, 2");
    let _ = writeln!(out, "  %same_t = icmp eq i32 %tid, %htid");
    let _ = writeln!(out, "  %gen_nz = icmp ne i32 %hgen, 0");
    let _ = writeln!(out, "  %ok0 = and i1 %same_t, %gen_nz");
    let _ = writeln!(out, "  br i1 %ok0, label %chk_slot, label %no");
    let _ = writeln!(out, "chk_slot:");
    let _ = writeln!(out, "  %hslot = extractvalue %slime.Handle %h, 1");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %in_b = icmp ult i32 %hslot, %slen");
    let _ = writeln!(out, "  br i1 %in_b, label %chk_entry, label %no");
    let _ = writeln!(out, "chk_entry:");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %hslot");
    let _ = writeln!(out, "  %egen_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 0");
    let _ = writeln!(out, "  %egen = load i32, ptr %egen_p");
    let _ = writeln!(out, "  %eflg_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 2");
    let _ = writeln!(out, "  %eflg = load i32, ptr %eflg_p");
    let _ = writeln!(out, "  %alive_b = and i32 %eflg, 1");
    let _ = writeln!(out, "  %is_alive = icmp ne i32 %alive_b, 0");
    let _ = writeln!(out, "  %gen_eq = icmp eq i32 %egen, %hgen");
    let _ = writeln!(out, "  %ok = and i1 %is_alive, %gen_eq");
    let _ = writeln!(out, "  ret i1 %ok");
    let _ = writeln!(out, "no:");
    let _ = writeln!(out, "  ret i1 false");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define internal void @__slime_tbl_retire(ptr %t, i32 %slot) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %slot");
    let _ = writeln!(out, "  %gen_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 0");
    let _ = writeln!(out, "  %flg_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 2");
    let _ = writeln!(out, "  %gen = load i32, ptr %gen_p");
    let _ = writeln!(out, "  %is_max = icmp eq i32 %gen, -1");
    let _ = writeln!(out, "  br i1 %is_max, label %exhaust, label %push_free");
    let _ = writeln!(out, "exhaust:");
    let _ = writeln!(out, "  store i32 2, ptr %flg_p"); // alive=0, exhausted=1
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "push_free:");
    let _ = writeln!(out, "  %ngen = add i32 %gen, 1");
    let _ = writeln!(out, "  store i32 %ngen, ptr %gen_p");
    let _ = writeln!(out, "  store i32 0, ptr %flg_p");
    let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
    let _ = writeln!(out, "  %fl = load ptr, ptr %fl_p");
    let _ = writeln!(out, "  %scap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap = load i32, ptr %scap_p");
    let _ = writeln!(out, "  %tail_p = getelementptr %slime.Table, ptr %t, i32 0, i32 10");
    let _ = writeln!(out, "  %tail = load i32, ptr %tail_p");
    let _ = writeln!(out, "  %flen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 11");
    let _ = writeln!(out, "  %flen = load i32, ptr %flen_p");
    let _ = writeln!(out, "  %dst = getelementptr i32, ptr %fl, i32 %tail");
    let _ = writeln!(out, "  store i32 %slot, ptr %dst");
    let _ = writeln!(out, "  %t1 = add i32 %tail, 1");
    let _ = writeln!(out, "  %wrap = icmp eq i32 %t1, %scap");
    let _ = writeln!(out, "  %ntail = select i1 %wrap, i32 0, i32 %t1");
    let _ = writeln!(out, "  store i32 %ntail, ptr %tail_p");
    let _ = writeln!(out, "  %nflen = add i32 %flen, 1");
    let _ = writeln!(out, "  store i32 %nflen, ptr %flen_p");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define internal %slime.Handle @__slime_tbl_handle_at(ptr %t, i32 %didx) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %oob = icmp uge i32 %didx, %len");
    let _ = writeln!(out, "  br i1 %oob, label %bad, label %ok");
    let _ = writeln!(out, "ok:");
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  %sp = getelementptr i32, ptr %d2s, i32 %didx");
    let _ = writeln!(out, "  %slot = load i32, ptr %sp");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %slot");
    let _ = writeln!(out, "  %gen_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 0");
    let _ = writeln!(out, "  %gen = load i32, ptr %gen_p");
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %h0 = insertvalue %slime.Handle undef, i32 %tid, 0");
    let _ = writeln!(out, "  %h1 = insertvalue %slime.Handle %h0, i32 %slot, 1");
    let _ = writeln!(out, "  %h2 = insertvalue %slime.Handle %h1, i32 %gen, 2");
    let _ = writeln!(out, "  ret %slime.Handle %h2");
    let _ = writeln!(out, "bad:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %b_idx64 = zext i32 %didx to i64");
        let _ = writeln!(out, "  %b_len64 = zext i32 %len to i64");
        emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%b_idx64", "%b_len64");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfBounds as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define internal void @__slime_tbl_drop(ptr %t, i32 %col_count) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p");
    let _ = writeln!(out, "  %null_c = icmp eq ptr %cols, null");
    let _ = writeln!(out, "  br i1 %null_c, label %free_meta, label %loop_init");
    let _ = writeln!(out, "loop_init:");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %loop_init ], [ %ni, %body ]");
    let _ = writeln!(out, "  %done = icmp uge i32 %i, %col_count");
    let _ = writeln!(out, "  br i1 %done, label %free_cols, label %body");
    let _ = writeln!(out, "body:");
    let _ = writeln!(out, "  %cp = getelementptr ptr, ptr %cols, i32 %i");
    let _ = writeln!(out, "  %c = load ptr, ptr %cp");
    let _ = writeln!(out, "  call void @__slime_free(ptr %c)");
    let _ = writeln!(out, "  %ni = add i32 %i, 1");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "free_cols:");
    let _ = writeln!(out, "  call void @__slime_free(ptr %cols)");
    let _ = writeln!(out, "  br label %free_meta");
    let _ = writeln!(out, "free_meta:");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  call void @__slime_free(ptr %slots)");
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  call void @__slime_free(ptr %d2s)");
    let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
    let _ = writeln!(out, "  %fl = load ptr, ptr %fl_p");
    let _ = writeln!(out, "  call void @__slime_free(ptr %fl)");
    let _ = writeln!(out, "  store %slime.Table zeroinitializer, ptr %t");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
}

fn emit_drop_helpers(
    out: &mut String,
    m: &Module,
    target: Target,
    tbl_ids: &[u32],
    col_ids: &[u32],
    layouts: &SoaLayouts,
) -> Result<(), CodegenError> {
    struct DropEmitter<'a> {
        m: &'a Module,
        target: Target,
        layouts: &'a SoaLayouts,
        out: String,
        tmp: usize,
        lbl: usize,
        pending: Vec<(bool, u32)>,
    }
    impl<'a> DropEmitter<'a> {
        fn nt(&mut self) -> String {
            let n = self.tmp;
            self.tmp += 1;
            format!("%d{n}")
        }
        fn nl(&mut self, p: &str) -> String {
            let n = self.lbl;
            self.lbl += 1;
            format!("{p}_{n}")
        }
        fn emit_ty(&mut self, ptr: &str, ty: &Type) {
            let fields: Vec<_> = match ty {
                Type::Table(id) => {
                    let def = &self.m.table_types[id.index()];
                    if def.buffer.is_some() && !self.m.type_needs_drop(&def.elem_ty) {
                        let data = self.nt();
                        let _ = writeln!(self.out, "  {data} = load ptr, ptr {ptr}");
                        let _ = writeln!(self.out, "  call void @__slime_free(ptr {data})");
                        let _ = writeln!(self.out, "  store %slime.Table zeroinitializer, ptr {ptr}");
                        return;
                    }
                    if self.m.type_needs_drop(&def.elem_ty) {
                        self.pending.push((false, id.0));
                        let _ = writeln!(self.out, "  call void @__slime_drop_tbl_{}(ptr {ptr})", id.0);
                        return;
                    }
                    let cols = table_storage_cols(self.m, id.0, &def.elem_ty, self.target, self.layouts).len();
                    let _ = writeln!(self.out, "  call void @__slime_tbl_drop(ptr {ptr}, i32 {cols})");
                    return;
                }
                Type::Columns(id) => {
                    let elem_ty = &self.m.table_types[id.index()].elem_ty;
                    if self.m.type_needs_drop(elem_ty) {
                        self.pending.push((true, id.0));
                        let _ = writeln!(self.out, "  call void @__slime_drop_col_{}(ptr {ptr})", id.0);
                        return;
                    }
                    let cols = self.layouts.columns(self.m, id.0, self.target).len();
                    let _ = writeln!(self.out, "  call void @__slime_col_drop(ptr {ptr}, i32 {cols})");
                    return;
                }
                Type::Array(elem, count) => {
                    if *count == 0 || !self.m.type_needs_drop(elem) {
                        return;
                    }
                    let init = self.nl("drop_init");
                    let body = self.nl("drop_elem");
                    let latch = self.nl("drop_latch");
                    let done = self.nl("drop_done");
                    let idx = self.nt();
                    let next = self.nt();
                    let child = self.nt();
                    let more = self.nt();
                    let layout = llvm_type(self.m, ty);
                    let _ = writeln!(self.out, "  br label %{init}\n{init}:\n  br label %{body}\n{body}:");
                    let _ = writeln!(self.out, "  {idx} = phi i32 [0, %{init}], [{next}, %{latch}]");
                    let _ = writeln!(self.out, "  {child} = getelementptr {layout}, ptr {ptr}, i32 0, i32 {idx}");
                    self.emit_ty(&child, elem);
                    let _ = writeln!(self.out, "  br label %{latch}\n{latch}:");
                    let _ = writeln!(self.out, "  {next} = add i32 {idx}, 1");
                    let _ = writeln!(self.out, "  {more} = icmp ult i32 {next}, {count}");
                    let _ = writeln!(self.out, "  br i1 {more}, label %{body}, label %{done}\n{done}:");
                    return;
                }
                Type::Enum(id) => {
                    let variants = &self.m.enums[id.index()].variants;
                    let invalid = self.nl("drop_inv");
                    let done = self.nl("drop_done");
                    let tag = self.nt();
                    let _ = writeln!(self.out, "  {tag} = load i32, ptr {ptr}");
                    let _ = writeln!(self.out, "  switch i32 {tag}, label %{invalid} [");
                    let mut arms = Vec::new();
                    for (i, v) in variants.iter().enumerate() {
                        let lbl = if v.payload.iter().any(|t| self.m.type_needs_drop(t)) {
                            let lbl = self.nl("drop_var");
                            arms.push((lbl.clone(), &v.payload));
                            lbl
                        } else {
                            done.clone()
                        };
                        let _ = writeln!(self.out, "    i32 {i}, label %{lbl}");
                    }
                    let _ = writeln!(self.out, "  ]\n{invalid}:");
                    let _ = writeln!(self.out, "  call void @__slime_trap(i32 {})\n  unreachable", TrapCode::InvalidEnumTag as u32);
                    for (lbl, payload_tys) in arms {
                        let payload = self.nt();
                        let _ = writeln!(self.out, "{lbl}:");
                        let _ = writeln!(self.out, "  {payload} = getelementptr %enum.E{}, ptr {ptr}, i32 0, i32 1", id.0);
                        let mut off = 0u32;
                        for fty in payload_tys {
                            let (sz, al) = llvm_type_size_align(self.m, fty, self.target);
                            if sz == 0 {
                                continue;
                            }
                            off = align_up(off, al);
                            if self.m.type_needs_drop(fty) {
                                let child = self.nt();
                                let _ = writeln!(self.out, "  {child} = getelementptr i8, ptr {payload}, i32 {off}");
                                self.emit_ty(&child, fty);
                            }
                            off += sz;
                        }
                        let _ = writeln!(self.out, "  br label %{done}");
                    }
                    let _ = writeln!(self.out, "{done}:");
                    return;
                }
                Type::Struct(id) => self.m.structs[id.index()].fields.iter().map(|f| &f.ty).collect(),
                Type::Tuple(elems) => elems.iter().collect(),
                _ => return,
            };
            let layout = llvm_type(self.m, ty);
            for (idx, field) in fields.into_iter().enumerate() {
                if self.m.type_needs_drop(field) {
                    let child = self.nt();
                    let _ = writeln!(self.out, "  {child} = getelementptr {layout}, ptr {ptr}, i32 0, i32 {idx}");
                    self.emit_ty(&child, field);
                }
            }
        }
    }

    let mut emitted = std::collections::BTreeSet::new();
    let mut worklist = Vec::new();
    for &id in tbl_ids {
        if m.type_needs_drop(&m.table_types[id as usize].elem_ty) {
            worklist.push((false, id));
        }
    }
    for &id in col_ids {
        if m.type_needs_drop(&m.table_types[id as usize].elem_ty) {
            worklist.push((true, id));
        }
    }
    while let Some((is_col, id)) = worklist.pop() {
        if !emitted.insert((is_col, id)) {
            continue;
        }
        let def = &m.table_types[id as usize];
        let elem_ty = def.elem_ty.clone();
        let row_lty = llvm_type(m, &elem_ty);
        let prefix = if is_col { "col" } else { "tbl" };
        let mut de = DropEmitter {
            m,
            target,
            layouts,
            out: String::new(),
            tmp: 0,
            lbl: 0,
            pending: Vec::new(),
        };
        let _ = writeln!(de.out, "define internal void @__slime_drop_elem_{prefix}_{id}(ptr %row) nounwind #0 {{");
        let _ = writeln!(de.out, "entry:");
        de.emit_ty("%row", &elem_ty);
        let _ = writeln!(de.out, "  ret void\n}}");

        let hdr_ty = if is_col { "%slime.Columns" } else { "%slime.Table" };
        let cols = if is_col {
            layouts.columns(m, id, target).len()
        } else {
            table_storage_cols(m, id, &elem_ty, target, layouts).len()
        };
        let _ = writeln!(de.out, "define internal void @__slime_drop_{prefix}_{id}(ptr %t) nounwind #0 {{");
        let _ = writeln!(de.out, "entry:");
        let _ = writeln!(de.out, "  %row_buf = alloca {row_lty}");
        let _ = writeln!(de.out, "  %len_p = getelementptr {hdr_ty}, ptr %t, i32 0, i32 1");
        let _ = writeln!(de.out, "  %len = load i32, ptr %len_p");
        let _ = writeln!(de.out, "  br label %chk\nchk:");
        let _ = writeln!(de.out, "  %idx = phi i32 [ 0, %entry ], [ %next, %latch ]");
        let _ = writeln!(de.out, "  %more = icmp ult i32 %idx, %len");
        let _ = writeln!(de.out, "  br i1 %more, label %body, label %done\nbody:");
        let _ = writeln!(de.out, "  %rv = call {row_lty} @__slime_{prefix}{id}_read_at(ptr %t, i32 %idx)");
        let _ = writeln!(de.out, "  store {row_lty} %rv, ptr %row_buf");
        let _ = writeln!(de.out, "  call void @__slime_drop_elem_{prefix}_{id}(ptr %row_buf)");
        let _ = writeln!(de.out, "  br label %latch\nlatch:");
        let _ = writeln!(de.out, "  %next = add i32 %idx, 1");
        let _ = writeln!(de.out, "  br label %chk\ndone:");
        if !is_col && def.buffer.is_some() {
            let _ = writeln!(de.out, "  %data = load ptr, ptr %t");
            let _ = writeln!(de.out, "  call void @__slime_free(ptr %data)");
            let _ = writeln!(de.out, "  store %slime.Table zeroinitializer, ptr %t");
        } else if is_col {
            let _ = writeln!(de.out, "  call void @__slime_col_drop(ptr %t, i32 {cols})");
        } else {
            let _ = writeln!(de.out, "  call void @__slime_tbl_drop(ptr %t, i32 {cols})");
        }
        let _ = writeln!(de.out, "  ret void\n}}");
        out.push_str(&de.out);
        worklist.extend(de.pending);
    }
    Ok(())
}

#[path = "buffer.rs"]
mod buffer;
#[path = "print.rs"]
mod print;
#[path = "columns.rs"]
mod columns;
#[path = "table_retain.rs"]
mod table_retain;

struct TableCol {
    field_idx: usize,
    vec_lane: Option<(usize, usize)>,
    ty: Type,
    width: Option<u32>,
}

fn vec_scalar_len(ty: &Type) -> Option<usize> {
    match ty {
        Type::Vec2 => Some(2),
        Type::Vec3 => Some(3),
        Type::Vec4 => Some(4),
        _ => None,
    }
}

/// Choose one physical layout per element type across every function,
/// including allocation, access, growth, conversions and destruction.
#[derive(Default)]
struct SoaLayouts {
    packed_tables: std::collections::HashSet<u32>,
    packed_columns: std::collections::HashSet<u32>,
}

impl SoaLayouts {
    fn columns(&self, m: &Module, id: u32, target: Target) -> Vec<TableCol> {
        let elem = &m.table_types[id as usize].elem_ty;
        let split = target == Target::Native && !self.packed_columns.contains(&id)
            && matches!(elem, Type::Struct(s) if m.structs[s.index()].is_copy)
            && !m.type_needs_drop(elem);
        physical_columns(m, elem, target, split)
    }
}

/// Expands `vec2`/`vec3`/`vec4` fields into separate unit-stride `f32` columns
/// for private `table<T>` storage that is never converted to `columns<T>` or
/// passed to `TableRetainMut`/`TablePairMut`/`TableForEachPairMut`.
fn table_storage_cols(
    m: &Module,
    etid: u32,
    elem_ty: &Type,
    target: Target,
    layouts: &SoaLayouts,
) -> Vec<TableCol> {
    let flatten = m
        .table_types
        .get(etid as usize)
        .is_some_and(|tt| tt.buffer.is_none())
        && !layouts.packed_tables.contains(&etid);
    physical_columns(m, elem_ty, target, flatten)
}

fn physical_columns(m: &Module, elem_ty: &Type, target: Target, flatten: bool) -> Vec<TableCol> {
    let specs = m.soa_columns_for(elem_ty);
    let mut cols = Vec::with_capacity(specs.len());
    for (fi, (_, ty)) in specs.into_iter().enumerate() {
        if flatten {
            if let Some(n) = vec_scalar_len(&ty) {
                for lane in 0..n {
                    cols.push(TableCol {
                        field_idx: fi,
                        vec_lane: Some((lane, n)),
                        ty: Type::F32,
                        width: None,
                    });
                }
                continue;
            }
        }
        let width = match elem_ty {
            Type::Struct(id) => field_width(m, *id, fi, target),
            _ => None,
        };
        cols.push(TableCol {
            field_idx: fi,
            vec_lane: None,
            ty,
            width,
        });
    }
    cols
}

fn emit_table_helpers_for_type(
    out: &mut String,
    m: &Module,
    etid: u32,
    target: Target,
    tbaa: &crate::tbaa::Tbaa,
    layouts: &SoaLayouts,
    trap_mode: TrapMode,
) -> Result<(), CodegenError> {
    let tt = &m.table_types[etid as usize];
    if let Some(layout) = &tt.buffer {
        buffer::emit(out, m, etid, target, layout.narrow_bits);
        return Ok(());
    }
    let hdr_tbaa = tbaa.hdr_suffix();
    let cols_tbaa = tbaa.cols_suffix();
    let col_specs = table_storage_cols(m, etid, &tt.elem_ty, target, layouts);
    let col_count = col_specs.len();
    let row_ty = llvm_type(m, &tt.elem_ty);
    let is_struct = matches!(tt.elem_ty, Type::Struct(_));
    let col_meta: Vec<(String, u64)> = col_specs
        .iter()
        .map(|col| {
            let (sz, _) = storage_layout(m, &col.ty, target, col.width);
            (storage_type(m, &col.ty, col.width), sz.max(1) as u64)
        })
        .collect();

    // 1. new(table_id, cap) -> %slime.Table
    let _ = writeln!(
        out,
        "define internal %slime.Table @__slime_tbl{}_new(i32 %tid, i32 %cap0) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %is_z = icmp eq i32 %cap0, 0");
    let _ = writeln!(out, "  %cap = select i1 %is_z, i32 4, i32 %cap0");
    let _ = writeln!(out, "  %cols = call ptr @__slime_alloc(i64 {})", col_count * 8);
    let _ = writeln!(out, "  %cap64 = zext i32 %cap to i64");
    for (ci, (_, sz)) in col_meta.iter().enumerate() {
        let _ = writeln!(out, "  %cb{} = mul i64 %cap64, {}", ci, sz);
        let _ = writeln!(out, "  %c{} = call ptr @__slime_alloc(i64 %cb{})", ci, ci);
        let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
        let _ = writeln!(out, "  store ptr %c{}, ptr %cp{}{}", ci, ci, cols_tbaa);
    }
    let _ = writeln!(out, "  %sb = mul i64 %cap64, 12");
    let _ = writeln!(out, "  %slots = call ptr @__slime_alloc(i64 %sb)");
    let _ = writeln!(out, "  %db = mul i64 %cap64, 4");
    let _ = writeln!(out, "  %d2s = call ptr @__slime_alloc(i64 %db)");
    let _ = writeln!(out, "  %fl = call ptr @__slime_alloc(i64 %db)");
    let _ = writeln!(out, "  %t0 = insertvalue %slime.Table undef, ptr %cols, 0");
    let _ = writeln!(out, "  %t1 = insertvalue %slime.Table %t0, i32 0, 1");
    let _ = writeln!(out, "  %t2 = insertvalue %slime.Table %t1, i32 %cap, 2");
    let _ = writeln!(out, "  %t3 = insertvalue %slime.Table %t2, i32 %tid, 3");
    let _ = writeln!(out, "  %t4 = insertvalue %slime.Table %t3, i32 0, 4");
    let _ = writeln!(out, "  %t5 = insertvalue %slime.Table %t4, i32 %cap, 5");
    let _ = writeln!(out, "  %t6 = insertvalue %slime.Table %t5, ptr %slots, 6");
    let _ = writeln!(out, "  %t7 = insertvalue %slime.Table %t6, ptr %d2s, 7");
    let _ = writeln!(out, "  %t8 = insertvalue %slime.Table %t7, ptr %fl, 8");
    let _ = writeln!(out, "  %t9 = insertvalue %slime.Table %t8, i32 0, 9");
    let _ = writeln!(out, "  %t10 = insertvalue %slime.Table %t9, i32 0, 10");
    let _ = writeln!(out, "  %t11 = insertvalue %slime.Table %t10, i32 0, 11");
    let _ = writeln!(out, "  ret %slime.Table %t11");
    let _ = writeln!(out, "}}");

    // 2. grow_cols(ptr %t, i32 %new_cap)
    let _ = writeln!(
        out,
        "define internal void @__slime_tbl{}_grow(ptr %t, i32 %ncap) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  %len64 = zext i32 %len to i64");
    let _ = writeln!(out, "  %ncap64 = zext i32 %ncap to i64");
    for (ci, (_, sz)) in col_meta.iter().enumerate() {
        let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
        let _ = writeln!(out, "  %old{} = load ptr, ptr %cp{}{}", ci, ci, cols_tbaa);
        let _ = writeln!(out, "  %nb{} = mul i64 %ncap64, {}", ci, sz);
        let _ = writeln!(out, "  %new{} = call ptr @__slime_alloc(i64 %nb{})", ci, ci);
        let _ = writeln!(out, "  %ob{} = mul i64 %len64, {}", ci, sz);
        let _ = writeln!(
            out,
            "  call void @__slime_memcpy(ptr %new{}, ptr %old{}, i64 %ob{})",
            ci, ci, ci
        );
        let _ = writeln!(out, "  call void @__slime_free(ptr %old{})", ci);
        let _ = writeln!(out, "  store ptr %new{}, ptr %cp{}{}", ci, ci, cols_tbaa);
    }
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %old_d2s = load ptr, ptr %d2s_p{hdr_tbaa}");
    let _ = writeln!(out, "  %ndb = mul i64 %ncap64, 4");
    let _ = writeln!(out, "  %new_d2s = call ptr @__slime_alloc(i64 %ndb)");
    let _ = writeln!(out, "  %odb = mul i64 %len64, 4");
    let _ = writeln!(
        out,
        "  call void @__slime_memcpy(ptr %new_d2s, ptr %old_d2s, i64 %odb)"
    );
    let _ = writeln!(out, "  call void @__slime_free(ptr %old_d2s)");
    let _ = writeln!(out, "  store ptr %new_d2s, ptr %d2s_p{hdr_tbaa}");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
    let _ = writeln!(out, "  store i32 %ncap, ptr %cap_p{hdr_tbaa}");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 3. grow_slots(ptr %t)
    let _ = writeln!(
        out,
        "define internal void @__slime_tbl{}_grow_slots(ptr %t) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %scap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap = load i32, ptr %scap_p");
    let _ = writeln!(out, "  %sc_res = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 %scap, i32 2)");
    let _ = writeln!(out, "  %nscap = extractvalue {{ i32, i1 }} %sc_res, 0");
    let _ = writeln!(out, "  %sc_ovf = extractvalue {{ i32, i1 }} %sc_res, 1");
    let _ = writeln!(out, "  br i1 %sc_ovf, label %gs_oom, label %gs_ok");
    let _ = writeln!(out, "gs_oom:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %gs_s64 = zext i32 %scap to i64");
        let _ = writeln!(out, "  %gs_req = mul i64 %gs_s64, 24");
        emit_helper_trap(out, trap_mode, TrapCode::OutOfMemory, "%gs_req", "0");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfMemory as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "gs_ok:");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %old_s = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %nscap64 = zext i32 %nscap to i64");
    let _ = writeln!(out, "  %slen64 = zext i32 %slen to i64");
    let _ = writeln!(out, "  %nsb = mul i64 %nscap64, 12");
    let _ = writeln!(out, "  %new_s = call ptr @__slime_alloc(i64 %nsb)");
    let _ = writeln!(out, "  %osb = mul i64 %slen64, 12");
    let _ = writeln!(
        out,
        "  call void @__slime_memcpy(ptr %new_s, ptr %old_s, i64 %osb)"
    );
    let _ = writeln!(out, "  call void @__slime_free(ptr %old_s)");
    let _ = writeln!(out, "  store ptr %new_s, ptr %slots_p");
    // Rebuild free list linearly from old ring buffer into new larger buffer.
    let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
    let _ = writeln!(out, "  %old_fl = load ptr, ptr %fl_p");
    let _ = writeln!(out, "  %nfb = mul i64 %nscap64, 4");
    let _ = writeln!(out, "  %new_fl = call ptr @__slime_alloc(i64 %nfb)");
    let _ = writeln!(out, "  %head_p = getelementptr %slime.Table, ptr %t, i32 0, i32 9");
    let _ = writeln!(out, "  %head = load i32, ptr %head_p");
    let _ = writeln!(out, "  %flen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 11");
    let _ = writeln!(out, "  %flen = load i32, ptr %flen_p");
    let _ = writeln!(out, "  br label %fl_loop");
    let _ = writeln!(out, "fl_loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %gs_ok ], [ %ni, %fl_body ]");
    let _ = writeln!(out, "  %done = icmp uge i32 %i, %flen");
    let _ = writeln!(out, "  br i1 %done, label %fl_done, label %fl_body");
    let _ = writeln!(out, "fl_body:");
    let _ = writeln!(out, "  %hi = add i32 %head, %i");
    let _ = writeln!(out, "  %src_i = urem i32 %hi, %scap");
    let _ = writeln!(out, "  %sp = getelementptr i32, ptr %old_fl, i32 %src_i");
    let _ = writeln!(out, "  %sv = load i32, ptr %sp");
    let _ = writeln!(out, "  %dp = getelementptr i32, ptr %new_fl, i32 %i");
    let _ = writeln!(out, "  store i32 %sv, ptr %dp");
    let _ = writeln!(out, "  %ni = add i32 %i, 1");
    let _ = writeln!(out, "  br label %fl_loop");
    let _ = writeln!(out, "fl_done:");
    let _ = writeln!(out, "  call void @__slime_free(ptr %old_fl)");
    let _ = writeln!(out, "  store ptr %new_fl, ptr %fl_p");
    let _ = writeln!(out, "  store i32 0, ptr %head_p");
    let _ = writeln!(out, "  %tail_p = getelementptr %slime.Table, ptr %t, i32 0, i32 10");
    let _ = writeln!(out, "  store i32 %flen, ptr %tail_p");
    let _ = writeln!(out, "  store i32 %nscap, ptr %scap_p");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 4. write_row(ptr %t, i32 %didx, row_ty %val)
    let _ = writeln!(
        out,
        "define internal void @__slime_tbl{}_write_at(ptr %t, i32 %didx, {} %val) nounwind #0 {{",
        etid, row_ty
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %didx64 = zext i32 %didx to i64");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
    for (ci, (cty, _)) in col_meta.iter().enumerate() {
        let col = &col_specs[ci];
        let col_tbaa = tbaa.col_suffix(ci, &col.ty);
        let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
        let _ = writeln!(out, "  %c{} = load ptr, ptr %cp{}{}", ci, ci, cols_tbaa);
        let _ = writeln!(out, "  %ep{} = getelementptr inbounds {}, ptr %c{}, i64 %didx64", ci, cty, ci);
        if is_struct {
            if let Some((lane, n)) = col.vec_lane {
                if lane == 0 {
                    let _ = writeln!(out, "  %vf{} = extractvalue {} %val, {}", col.field_idx, row_ty, col.field_idx);
                }
                let _ = writeln!(out, "  %fv{} = extractvalue [{} x float] %vf{}, {}", ci, n, col.field_idx, lane);
                let _ = writeln!(out, "  store {} %fv{}, ptr %ep{}{}", cty, ci, ci, col_tbaa);
            } else {
                let _ = writeln!(out, "  %fv{} = extractvalue {} %val, {}", ci, row_ty, col.field_idx);
                let _ = writeln!(out, "  store {} %fv{}, ptr %ep{}{}", cty, ci, ci, col_tbaa);
            }
        } else if let Some((lane, _)) = col.vec_lane {
            let _ = writeln!(out, "  %fv{} = extractvalue {} %val, {}", ci, row_ty, lane);
            let _ = writeln!(out, "  store {} %fv{}, ptr %ep{}{}", cty, ci, ci, col_tbaa);
        } else {
            let _ = writeln!(out, "  store {} %val, ptr %ep{}{}", cty, ci, col_tbaa);
        }
    }
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 5. read_row(ptr %t, i32 %didx) -> row_ty
    let _ = writeln!(
        out,
        "define internal {} @__slime_tbl{}_read_at(ptr %t, i32 %didx) nounwind #0 {{",
        row_ty, etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %didx64 = zext i32 %didx to i64");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
    if is_struct {
        let mut prev = "undef".to_string();
        let mut vec_prev = String::new();
        for (ci, (cty, _)) in col_meta.iter().enumerate() {
            let col = &col_specs[ci];
            let col_tbaa = tbaa.col_suffix(ci, &col.ty);
            let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
            let _ = writeln!(out, "  %c{} = load ptr, ptr %cp{}{}", ci, ci, cols_tbaa);
            let _ = writeln!(out, "  %ep{} = getelementptr inbounds {}, ptr %c{}, i64 %didx64", ci, cty, ci);
            let _ = writeln!(out, "  %fv{} = load {}, ptr %ep{}{}", ci, cty, ci, col_tbaa);
            if let Some((lane, n)) = col.vec_lane {
                let base = if lane == 0 { "undef" } else { &vec_prev };
                let vcur = format!("%vacc{}", ci);
                let _ = writeln!(out, "  {} = insertvalue [{} x float] {}, float %fv{}, {}", vcur, n, base, ci, lane);
                vec_prev = vcur;
                if lane + 1 == n {
                    let cur = format!("%acc{}", ci);
                    let _ = writeln!(out, "  {} = insertvalue {} {}, [{} x float] {}, {}", cur, row_ty, prev, n, vec_prev, col.field_idx);
                    prev = cur;
                }
            } else {
                let cur = format!("%acc{}", ci);
                let _ = writeln!(out, "  {} = insertvalue {} {}, {} %fv{}, {}", cur, row_ty, prev, cty, ci, col.field_idx);
                prev = cur;
            }
        }
        let _ = writeln!(out, "  ret {} {}", row_ty, prev);
    } else if col_specs.len() > 1 {
        let mut prev = "undef".to_string();
        for (ci, (cty, _)) in col_meta.iter().enumerate() {
            let col = &col_specs[ci];
            let col_tbaa = tbaa.col_suffix(ci, &col.ty);
            let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
            let _ = writeln!(out, "  %c{} = load ptr, ptr %cp{}{}", ci, ci, cols_tbaa);
            let _ = writeln!(out, "  %ep{} = getelementptr inbounds {}, ptr %c{}, i64 %didx64", ci, cty, ci);
            let _ = writeln!(out, "  %fv{} = load {}, ptr %ep{}{}", ci, cty, ci, col_tbaa);
            let cur = format!("%acc{}", ci);
            let _ = writeln!(out, "  {} = insertvalue {} {}, {} %fv{}, {}", cur, row_ty, prev, cty, ci, ci);
            prev = cur;
        }
        let _ = writeln!(out, "  ret {} {}", row_ty, prev);
    } else {
        let cty = &col_meta[0].0;
        let col_tbaa = tbaa.col_suffix(0, &col_specs[0].ty);
        let _ = writeln!(out, "  %cp0 = getelementptr ptr, ptr %cols, i32 0");
        let _ = writeln!(out, "  %c0 = load ptr, ptr %cp0{cols_tbaa}");
        let _ = writeln!(out, "  %ep0 = getelementptr inbounds {}, ptr %c0, i64 %didx64", cty);
        let _ = writeln!(out, "  %v = load {}, ptr %ep0{}", cty, col_tbaa);
        let _ = writeln!(out, "  ret {} %v", cty);
    }
    let _ = writeln!(out, "}}");

    // 6. insert(ptr %t, row_ty %val) -> %slime.Handle
    let _ = writeln!(
        out,
        "define internal %slime.Handle @__slime_tbl{}_insert(ptr %t, {} %val) nounwind #0 {{",
        etid, row_ty
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
    let _ = writeln!(out, "  %cap = load i32, ptr %cap_p");
    let _ = writeln!(out, "  %need_g = icmp uge i32 %len, %cap");
    let _ = writeln!(out, "  br i1 %need_g, label %do_grow, label %write");
    let _ = writeln!(out, "do_grow:");
    let _ = writeln!(out, "  %nc_res = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 %cap, i32 2)");
    let _ = writeln!(out, "  %ncap = extractvalue {{ i32, i1 }} %nc_res, 0");
    let _ = writeln!(out, "  %nc_ovf = extractvalue {{ i32, i1 }} %nc_res, 1");
    let _ = writeln!(out, "  br i1 %nc_ovf, label %ins_oom, label %ins_grow");
    let _ = writeln!(out, "ins_oom:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %ins_c64 = zext i32 %cap to i64");
        emit_helper_trap(out, trap_mode, TrapCode::OutOfMemory, "%ins_c64", "0");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfMemory as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "ins_grow:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_grow(ptr %t, i32 %ncap)", etid);
    let _ = writeln!(out, "  br label %write");
    let _ = writeln!(out, "write:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_write_at(ptr %t, i32 %len, {} %val)", etid, row_ty);
    let _ = writeln!(out, "  %flen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 11");
    let _ = writeln!(out, "  %flen = load i32, ptr %flen_p");
    let _ = writeln!(out, "  %has_free = icmp ne i32 %flen, 0");
    let _ = writeln!(out, "  br i1 %has_free, label %pop_free, label %new_slot");
    let _ = writeln!(out, "pop_free:");
    let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
    let _ = writeln!(out, "  %fl = load ptr, ptr %fl_p");
    let _ = writeln!(out, "  %head_p = getelementptr %slime.Table, ptr %t, i32 0, i32 9");
    let _ = writeln!(out, "  %head = load i32, ptr %head_p");
    let _ = writeln!(out, "  %scap_p0 = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap0 = load i32, ptr %scap_p0");
    let _ = writeln!(out, "  %fsp = getelementptr i32, ptr %fl, i32 %head");
    let _ = writeln!(out, "  %fslot = load i32, ptr %fsp");
    let _ = writeln!(out, "  %h1 = add i32 %head, 1");
    let _ = writeln!(out, "  %hwrap = icmp eq i32 %h1, %scap0");
    let _ = writeln!(out, "  %nhead = select i1 %hwrap, i32 0, i32 %h1");
    let _ = writeln!(out, "  store i32 %nhead, ptr %head_p");
    let _ = writeln!(out, "  %nflen = sub i32 %flen, 1");
    let _ = writeln!(out, "  store i32 %nflen, ptr %flen_p");
    let _ = writeln!(out, "  %slots_p0 = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots0 = load ptr, ptr %slots_p0");
    let _ = writeln!(out, "  %ep0 = getelementptr %slime.Slot, ptr %slots0, i32 %fslot");
    let _ = writeln!(out, "  %ep0_gen = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 0");
    let _ = writeln!(out, "  %fgen = load i32, ptr %ep0_gen");
    let _ = writeln!(out, "  %ep0_d = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %len, ptr %ep0_d");
    let _ = writeln!(out, "  %ep0_f = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 2");
    let _ = writeln!(out, "  store i32 1, ptr %ep0_f");
    let _ = writeln!(out, "  br label %finish");
    let _ = writeln!(out, "new_slot:");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %scap_p1 = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap1 = load i32, ptr %scap_p1");
    let _ = writeln!(out, "  %need_sg = icmp uge i32 %slen, %scap1");
    let _ = writeln!(out, "  br i1 %need_sg, label %gs, label %ns_ok");
    let _ = writeln!(out, "gs:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_grow_slots(ptr %t)", etid);
    let _ = writeln!(out, "  br label %ns_ok");
    let _ = writeln!(out, "ns_ok:");
    let _ = writeln!(out, "  %slots_p1 = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots1 = load ptr, ptr %slots_p1");
    let _ = writeln!(out, "  %ep1 = getelementptr %slime.Slot, ptr %slots1, i32 %slen");
    let _ = writeln!(out, "  %ep1_gen = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 0");
    let _ = writeln!(out, "  store i32 1, ptr %ep1_gen");
    let _ = writeln!(out, "  %ep1_d = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %len, ptr %ep1_d");
    let _ = writeln!(out, "  %ep1_f = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 2");
    let _ = writeln!(out, "  store i32 1, ptr %ep1_f");
    let _ = writeln!(out, "  %nslen = add i32 %slen, 1");
    let _ = writeln!(out, "  store i32 %nslen, ptr %slen_p");
    let _ = writeln!(out, "  br label %finish");
    let _ = writeln!(out, "finish:");
    let _ = writeln!(out, "  %out_slot = phi i32 [ %fslot, %pop_free ], [ %slen, %ns_ok ]");
    let _ = writeln!(out, "  %out_gen = phi i32 [ %fgen, %pop_free ], [ 1, %ns_ok ]");
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  %dp = getelementptr i32, ptr %d2s, i32 %len");
    let _ = writeln!(out, "  store i32 %out_slot, ptr %dp");
    let _ = writeln!(out, "  %nlen = add i32 %len, 1");
    let _ = writeln!(out, "  store i32 %nlen, ptr %len_p");
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %hr0 = insertvalue %slime.Handle undef, i32 %tid, 0");
    let _ = writeln!(out, "  %hr1 = insertvalue %slime.Handle %hr0, i32 %out_slot, 1");
    let _ = writeln!(out, "  %hr2 = insertvalue %slime.Handle %hr1, i32 %out_gen, 2");
    let _ = writeln!(out, "  ret %slime.Handle %hr2");
    let _ = writeln!(out, "}}");

    // 6b. try_insert(ptr %t, row_ty %val) -> { i1, %slime.Handle } (fixed capacity, zero allocation)
    let _ = writeln!(
        out,
        "define internal {{ i1, %slime.Handle }} @__slime_tbl{}_try_insert(ptr %t, {} %val) nounwind #0 {{",
        etid, row_ty
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
    let _ = writeln!(out, "  %cap = load i32, ptr %cap_p");
    let _ = writeln!(out, "  %full_dense = icmp uge i32 %len, %cap");
    let _ = writeln!(out, "  br i1 %full_dense, label %full, label %chk_slot_cap");
    let _ = writeln!(out, "chk_slot_cap:");
    let _ = writeln!(out, "  %flen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 11");
    let _ = writeln!(out, "  %flen = load i32, ptr %flen_p");
    let _ = writeln!(out, "  %has_free = icmp ne i32 %flen, 0");
    let _ = writeln!(out, "  br i1 %has_free, label %pop_free, label %chk_new_slot");
    let _ = writeln!(out, "chk_new_slot:");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %scap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap = load i32, ptr %scap_p");
    let _ = writeln!(out, "  %full_slots = icmp uge i32 %slen, %scap");
    let _ = writeln!(out, "  br i1 %full_slots, label %full, label %new_slot");
    let _ = writeln!(out, "pop_free:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_write_at(ptr %t, i32 %len, {} %val)", etid, row_ty);
    let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
    let _ = writeln!(out, "  %fl = load ptr, ptr %fl_p");
    let _ = writeln!(out, "  %head_p = getelementptr %slime.Table, ptr %t, i32 0, i32 9");
    let _ = writeln!(out, "  %head = load i32, ptr %head_p");
    let _ = writeln!(out, "  %scap_p0 = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap0 = load i32, ptr %scap_p0");
    let _ = writeln!(out, "  %fsp = getelementptr i32, ptr %fl, i32 %head");
    let _ = writeln!(out, "  %fslot = load i32, ptr %fsp");
    let _ = writeln!(out, "  %h1 = add i32 %head, 1");
    let _ = writeln!(out, "  %hwrap = icmp eq i32 %h1, %scap0");
    let _ = writeln!(out, "  %nhead = select i1 %hwrap, i32 0, i32 %h1");
    let _ = writeln!(out, "  store i32 %nhead, ptr %head_p");
    let _ = writeln!(out, "  %nflen = sub i32 %flen, 1");
    let _ = writeln!(out, "  store i32 %nflen, ptr %flen_p");
    let _ = writeln!(out, "  %slots_p0 = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots0 = load ptr, ptr %slots_p0");
    let _ = writeln!(out, "  %ep0 = getelementptr %slime.Slot, ptr %slots0, i32 %fslot");
    let _ = writeln!(out, "  %ep0_gen = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 0");
    let _ = writeln!(out, "  %fgen = load i32, ptr %ep0_gen");
    let _ = writeln!(out, "  %ep0_d = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %len, ptr %ep0_d");
    let _ = writeln!(out, "  %ep0_f = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 2");
    let _ = writeln!(out, "  store i32 1, ptr %ep0_f");
    let _ = writeln!(out, "  br label %finish");
    let _ = writeln!(out, "new_slot:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_write_at(ptr %t, i32 %len, {} %val)", etid, row_ty);
    let _ = writeln!(out, "  %slots_p1 = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots1 = load ptr, ptr %slots_p1");
    let _ = writeln!(out, "  %ep1 = getelementptr %slime.Slot, ptr %slots1, i32 %slen");
    let _ = writeln!(out, "  %ep1_gen = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 0");
    let _ = writeln!(out, "  store i32 1, ptr %ep1_gen");
    let _ = writeln!(out, "  %ep1_d = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %len, ptr %ep1_d");
    let _ = writeln!(out, "  %ep1_f = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 2");
    let _ = writeln!(out, "  store i32 1, ptr %ep1_f");
    let _ = writeln!(out, "  %nslen = add i32 %slen, 1");
    let _ = writeln!(out, "  store i32 %nslen, ptr %slen_p");
    let _ = writeln!(out, "  br label %finish");
    let _ = writeln!(out, "finish:");
    let _ = writeln!(out, "  %out_slot = phi i32 [ %fslot, %pop_free ], [ %slen, %new_slot ]");
    let _ = writeln!(out, "  %out_gen = phi i32 [ %fgen, %pop_free ], [ 1, %new_slot ]");
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  %dp = getelementptr i32, ptr %d2s, i32 %len");
    let _ = writeln!(out, "  store i32 %out_slot, ptr %dp");
    let _ = writeln!(out, "  %nlen = add i32 %len, 1");
    let _ = writeln!(out, "  store i32 %nlen, ptr %len_p");
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %hr0 = insertvalue %slime.Handle undef, i32 %tid, 0");
    let _ = writeln!(out, "  %hr1 = insertvalue %slime.Handle %hr0, i32 %out_slot, 1");
    let _ = writeln!(out, "  %hr2 = insertvalue %slime.Handle %hr1, i32 %out_gen, 2");
    let _ = writeln!(out, "  %ok0 = insertvalue {{ i1, %slime.Handle }} undef, i1 true, 0");
    let _ = writeln!(out, "  %ok1 = insertvalue {{ i1, %slime.Handle }} %ok0, %slime.Handle %hr2, 1");
    let _ = writeln!(out, "  ret {{ i1, %slime.Handle }} %ok1");
    let _ = writeln!(out, "full:");
    let _ = writeln!(out, "  ret {{ i1, %slime.Handle }} zeroinitializer");
    let _ = writeln!(out, "}}");

    let needs_drop = m.type_needs_drop(&tt.elem_ty);
    // 7. remove_stable(ptr %t, %slime.Handle %h) -> i1
    let _ = writeln!(
        out,
        "define internal i1 @__slime_tbl{}_remove(ptr %t, %slime.Handle %h) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    if needs_drop {
        let _ = writeln!(out, "  %rm_buf = alloca {row_ty}");
    }
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %htid = extractvalue %slime.Handle %h, 0");
    let _ = writeln!(out, "  %same_t = icmp eq i32 %tid, %htid");
    let _ = writeln!(out, "  br i1 %same_t, label %chk, label %wrong_tbl");
    let _ = writeln!(out, "chk:");
    let _ = writeln!(out, "  %has = call i1 @__slime_tbl_contains(ptr %t, %slime.Handle %h)");
    let _ = writeln!(out, "  br i1 %has, label %do_rm, label %ret_false");
    let _ = writeln!(out, "do_rm:");
    let _ = writeln!(out, "  %hslot = extractvalue %slime.Handle %h, 1");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %hslot");
    let _ = writeln!(out, "  %didx_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 1");
    let _ = writeln!(out, "  %didx = load i32, ptr %didx_p");
    if needs_drop {
        let _ = writeln!(out, "  %rm_val = call {row_ty} @__slime_tbl{etid}_read_at(ptr %t, i32 %didx)");
        let _ = writeln!(out, "  store {row_ty} %rm_val, ptr %rm_buf");
        let _ = writeln!(out, "  call void @__slime_drop_elem_tbl_{etid}(ptr %rm_buf)");
    }
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %nlen = sub i32 %len, 1");
    let _ = writeln!(out, "  %tail_cnt = sub i32 %nlen, %didx");
    let _ = writeln!(out, "  %has_tail = icmp ne i32 %tail_cnt, 0");
    let _ = writeln!(out, "  br i1 %has_tail, label %shift, label %finish");
    let _ = writeln!(out, "shift:");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p");
    let _ = writeln!(out, "  %tc64 = zext i32 %tail_cnt to i64");
    let _ = writeln!(out, "  %d1 = add i32 %didx, 1");
    for (ci, (cty, sz)) in col_meta.iter().enumerate() {
        let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
        let _ = writeln!(out, "  %c{} = load ptr, ptr %cp{}", ci, ci);
        let _ = writeln!(out, "  %dst{} = getelementptr {}, ptr %c{}, i32 %didx", ci, cty, ci);
        let _ = writeln!(out, "  %src{} = getelementptr {}, ptr %c{}, i32 %d1", ci, cty, ci);
        let _ = writeln!(out, "  %mb{} = mul i64 %tc64, {}", ci, sz);
        let _ = writeln!(
            out,
            "  call void @__slime_memmove(ptr %dst{}, ptr %src{}, i64 %mb{})",
            ci, ci, ci
        );
    }
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  %ddst = getelementptr i32, ptr %d2s, i32 %didx");
    let _ = writeln!(out, "  %dsrc = getelementptr i32, ptr %d2s, i32 %d1");
    let _ = writeln!(out, "  %dmb = mul i64 %tc64, 4");
    let _ = writeln!(
        out,
        "  call void @__slime_memmove(ptr %ddst, ptr %dsrc, i64 %dmb)"
    );
    let _ = writeln!(out, "  br label %fix_loop");
    let _ = writeln!(out, "fix_loop:");
    let _ = writeln!(out, "  %fi = phi i32 [ %didx, %shift ], [ %nfi, %fix_body ]");
    let _ = writeln!(out, "  %fdone = icmp uge i32 %fi, %nlen");
    let _ = writeln!(out, "  br i1 %fdone, label %finish, label %fix_body");
    let _ = writeln!(out, "fix_body:");
    let _ = writeln!(out, "  %fsp = getelementptr i32, ptr %d2s, i32 %fi");
    let _ = writeln!(out, "  %fs = load i32, ptr %fsp");
    let _ = writeln!(out, "  %fep = getelementptr %slime.Slot, ptr %slots, i32 %fs");
    let _ = writeln!(out, "  %fep_d = getelementptr %slime.Slot, ptr %fep, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %fi, ptr %fep_d");
    let _ = writeln!(out, "  %nfi = add i32 %fi, 1");
    let _ = writeln!(out, "  br label %fix_loop");
    let _ = writeln!(out, "finish:");
    let _ = writeln!(out, "  store i32 %nlen, ptr %len_p");
    let _ = writeln!(out, "  call void @__slime_tbl_retire(ptr %t, i32 %hslot)");
    let _ = writeln!(out, "  ret i1 true");
    let _ = writeln!(out, "ret_false:");
    let _ = writeln!(out, "  ret i1 false");
    let _ = writeln!(out, "wrong_tbl:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %wt_tid64 = zext i32 %tid to i64");
        let _ = writeln!(out, "  %wt_htid64 = zext i32 %htid to i64");
        emit_helper_trap(out, trap_mode, TrapCode::WrongTable, "%wt_tid64", "%wt_htid64");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::WrongTable as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "}}");

    // 8. swap_remove(ptr %t, %slime.Handle %h) -> i1
    let _ = writeln!(
        out,
        "define internal i1 @__slime_tbl{}_swap_remove(ptr %t, %slime.Handle %h) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    if needs_drop {
        let _ = writeln!(out, "  %rm_buf = alloca {row_ty}");
    }
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %htid = extractvalue %slime.Handle %h, 0");
    let _ = writeln!(out, "  %same_t = icmp eq i32 %tid, %htid");
    let _ = writeln!(out, "  br i1 %same_t, label %chk, label %wrong_tbl");
    let _ = writeln!(out, "chk:");
    let _ = writeln!(out, "  %has = call i1 @__slime_tbl_contains(ptr %t, %slime.Handle %h)");
    let _ = writeln!(out, "  br i1 %has, label %do_rm, label %ret_false");
    let _ = writeln!(out, "do_rm:");
    let _ = writeln!(out, "  %hslot = extractvalue %slime.Handle %h, 1");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %hslot");
    let _ = writeln!(out, "  %didx_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 1");
    let _ = writeln!(out, "  %didx = load i32, ptr %didx_p");
    if needs_drop {
        let _ = writeln!(out, "  %rm_val = call {row_ty} @__slime_tbl{etid}_read_at(ptr %t, i32 %didx)");
        let _ = writeln!(out, "  store {row_ty} %rm_val, ptr %rm_buf");
        let _ = writeln!(out, "  call void @__slime_drop_elem_tbl_{etid}(ptr %rm_buf)");
    }
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %last = sub i32 %len, 1");
    let _ = writeln!(out, "  %need_sw = icmp ne i32 %didx, %last");
    let _ = writeln!(out, "  br i1 %need_sw, label %sw, label %finish");
    let _ = writeln!(out, "sw:");
    let _ = writeln!(
        out,
        "  %lv = call {} @__slime_tbl{}_read_at(ptr %t, i32 %last)",
        row_ty, etid
    );
    let _ = writeln!(
        out,
        "  call void @__slime_tbl{}_write_at(ptr %t, i32 %didx, {} %lv)",
        etid, row_ty
    );
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  %lsp = getelementptr i32, ptr %d2s, i32 %last");
    let _ = writeln!(out, "  %ms = load i32, ptr %lsp");
    let _ = writeln!(out, "  %dsp = getelementptr i32, ptr %d2s, i32 %didx");
    let _ = writeln!(out, "  store i32 %ms, ptr %dsp");
    let _ = writeln!(out, "  %mep = getelementptr %slime.Slot, ptr %slots, i32 %ms");
    let _ = writeln!(out, "  %mep_d = getelementptr %slime.Slot, ptr %mep, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %didx, ptr %mep_d");
    let _ = writeln!(out, "  br label %finish");
    let _ = writeln!(out, "finish:");
    let _ = writeln!(out, "  store i32 %last, ptr %len_p");
    let _ = writeln!(out, "  call void @__slime_tbl_retire(ptr %t, i32 %hslot)");
    let _ = writeln!(out, "  ret i1 true");
    let _ = writeln!(out, "ret_false:");
    let _ = writeln!(out, "  ret i1 false");
    let _ = writeln!(out, "wrong_tbl:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %wt_tid64 = zext i32 %tid to i64");
        let _ = writeln!(out, "  %wt_htid64 = zext i32 %htid to i64");
        emit_helper_trap(out, trap_mode, TrapCode::WrongTable, "%wt_tid64", "%wt_htid64");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::WrongTable as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "}}");

    // 9. reserve(ptr %t, i32 %add)
    let _ = writeln!(
        out,
        "define internal void @__slime_tbl{}_reserve(ptr %t, i32 %add) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
    let _ = writeln!(out, "  %cap = load i32, ptr %cap_p");
    let _ = writeln!(out, "  %nr = call {{ i32, i1 }} @llvm.uadd.with.overflow.i32(i32 %len, i32 %add)");
    let _ = writeln!(out, "  %needed = extractvalue {{ i32, i1 }} %nr, 0");
    let _ = writeln!(out, "  %ovf = extractvalue {{ i32, i1 }} %nr, 1");
    let _ = writeln!(out, "  br i1 %ovf, label %oom, label %chk");
    let _ = writeln!(out, "chk:");
    let _ = writeln!(out, "  %need_g = icmp ugt i32 %needed, %cap");
    let _ = writeln!(out, "  br i1 %need_g, label %grow, label %done");
    let _ = writeln!(out, "grow:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_grow(ptr %t, i32 %needed)", etid);
    let _ = writeln!(out, "  br label %done");
    let _ = writeln!(out, "oom:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %r_l64 = zext i32 %len to i64");
        let _ = writeln!(out, "  %r_a64 = zext i32 %add to i64");
        let _ = writeln!(out, "  %r_req = add i64 %r_l64, %r_a64");
        emit_helper_trap(out, trap_mode, TrapCode::OutOfMemory, "%r_req", "0");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfMemory as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    Ok(())
}

fn math_symbol(target: Target, name: &str, single: bool) -> String {
    let suffix = if single { "f" } else { "" };
    if name == "round" {
        let prefix = if target == Target::Wasm32 { "__slime_" } else { "" };
        return format!("{prefix}{name}{suffix}");
    }
    format!("__slime_cr_{name}{suffix}")
}

pub(crate) fn field_width(m: &Module, id: slime_mir::StructId, i: usize, target: Target) -> Option<u32> {
    if target == Target::Native { m.narrow_fields.get(&(id, i)).copied() } else { None }
}

pub(crate) fn storage_type(m: &Module, ty: &Type, width: Option<u32>) -> String {
    match (width, ty) {
        (Some(bits), Type::Array(_, n)) => format!("[{n} x i{bits}]"),
        (Some(bits), ty) if ty.is_int() => format!("i{bits}"),
        _ => llvm_type(m, ty),
    }
}

pub fn storage_layout(m: &Module, ty: &Type, target: Target, width: Option<u32>) -> (u32, u32) {
    match (width, ty) {
        (Some(bits), Type::Array(_, n)) => (n.saturating_mul(bits / 8), bits / 8),
        (Some(bits), ty) if ty.is_int() => (bits / 8, bits / 8),
        _ => llvm_type_size_align(m, ty, target),
    }
}

// The descriptor is passed by value in C even for a writeable view. Only
// its pointee is mutable. Slime code still borrows the descriptor internally.
pub(crate) fn native_slice_ref(ty: &Type, target: Target) -> bool {
    target == Target::Native && matches!(ty, Type::Ref { inner, .. } if inner.is_slice())
}

pub fn llvm_type_size_align(m: &Module, ty: &Type, target: Target) -> (u32, u32) {
    match ty {
        Type::Unit => (0, 1),
        Type::Bool => (1, 1),
        Type::I32 | Type::U32 | Type::F32 => (4, 4),
        Type::I64 | Type::U64 | Type::F64 => (8, 8),
        Type::Vec2 => (8, 4),
        Type::Vec3 => (12, 4),
        Type::Vec4 => (16, 4),
        Type::Mat4 => (64, 4),
        Type::Handle(_) => (12, 4),
        Type::Ref { .. } | Type::Func(_) => match target {
            Target::Native => (8, 8),
            Target::Wasm32 => (4, 4),
        },
        Type::Slice { .. } => match target {
            Target::Native if m.adapted_slice(ty) => (56, 8),
            Target::Native => (16, 8), // %slime.Slice = { ptr, i64 }
            Target::Wasm32 => (8, 4),  // %slime.Slice = { ptr, i32 }
        },
        Type::Table(_) => match target {
            Target::Native => (72, 8),
            Target::Wasm32 => (48, 4),
        },
        Type::Columns(_) => match target {
            Target::Native => (16, 8),
            Target::Wasm32 => (12, 4),
        },
        Type::ColumnsView { fields, .. } => match target {
            Target::Native => (align_up((fields.len() as u32) * 8 + 4, 8), 8),
            Target::Wasm32 => ((fields.len() as u32) * 4 + 4, 4),
        },
        Type::Array(elem, len) => {
            let (es, ea) = llvm_type_size_align(m, elem, target);
            let stride = align_up(es, ea);
            (stride.saturating_mul(*len), ea)
        }
        Type::Tuple(elems) => {
            let mut off = 0u32;
            let mut max_a = 1u32;
            for e in elems {
                let (s, a) = llvm_type_size_align(m, e, target);
                off = align_up(off, a);
                off = off.saturating_add(s);
                max_a = max_a.max(a);
            }
            (align_up(off, max_a), max_a)
        }
        Type::Struct(sid) => {
            let Some(def) = m.structs.get(sid.index()) else {
                return (8, 8);
            };
            let mut off = 0u32;
            let mut max_a = 1u32;
            for (i, f) in def.fields.iter().enumerate() {
                let (s, a) = storage_layout(m, &f.ty, target, field_width(m, *sid, i, target));
                off = align_up(off, a);
                off = off.saturating_add(s);
                max_a = max_a.max(a);
            }
            (align_up(off, max_a), max_a)
        }
        Type::Enum(eid) => {
            let max_bytes = enum_max_payload_bytes(m, eid.0, target);
            if max_bytes == 0 {
                (4, 4)
            } else {
                let words = max_bytes.div_ceil(8);
                (8u32.saturating_add(words.saturating_mul(8)), 8)
            }
        }
    }
}

fn sroa_enum_words(m: &Module, enum_id: u32, target: Target) -> Option<u32> {
    let max_bytes = enum_max_payload_bytes(m, enum_id, target);
    if max_bytes == 0 {
        Some(0)
    } else if max_bytes <= 8 {
        Some(1)
    } else if max_bytes <= 16 {
        Some(2)
    } else {
        None
    }
}

fn sroa_enum_ret_ty(words: u32) -> &'static str {
    match words {
        0 => "i32",
        1 => "{ i32, i64 }",
        2 => "{ i32, i64, i64 }",
        _ => unreachable!("sroa_enum_words only produces 0..=2"),
    }
}

fn collect_funcrefs_in_operand(op: &Operand, out: &mut std::collections::HashSet<slime_mir::FuncId>) {
    if let Operand::FuncRef(fid) = op {
        out.insert(*fid);
    }
}

fn collect_funcrefs_in_stmt(stmt: &Statement, out: &mut std::collections::HashSet<slime_mir::FuncId>) {
    match stmt {
        Statement::Assign { rvalue, .. } => collect_funcrefs_in_rvalue(rvalue, out),
        Statement::TableRetainMut { callback, extra_args, .. }
        | Statement::TableForEachPairMut { callback, extra_args, .. }
        | Statement::ColumnsRetainMut { callback, extra_args, .. } => {
            out.insert(*callback);
            for op in extra_args {
                collect_funcrefs_in_operand(op, out);
            }
        }
        Statement::ColumnsWithAt { index, callback, extra_args, .. } => {
            out.insert(*callback);
            collect_funcrefs_in_operand(index, out);
            for op in extra_args {
                collect_funcrefs_in_operand(op, out);
            }
        }
        Statement::Swap { .. } => {}
        Statement::TablePairMut { callback, handle_a, handle_b, extra_args, .. } => {
            out.insert(*callback);
            collect_funcrefs_in_operand(handle_a, out);
            collect_funcrefs_in_operand(handle_b, out);
            for op in extra_args {
                collect_funcrefs_in_operand(op, out);
            }
        }
        Statement::WriteGlobal { value: op, .. }
        | Statement::TableReserve { additional: op, .. }
        | Statement::ColumnsReserve { additional: op, .. }
        | Statement::ColumnsPush { value: op, .. }
        | Statement::TableRemove { handle: op, .. }
        | Statement::TableSwapRemove { handle: op, .. }
        | Statement::ColumnsRemove { index: op, .. }
        | Statement::ColumnsSwapRemove { index: op, .. }
        | Statement::Assert { cond: op, .. } => collect_funcrefs_in_operand(op, out),
        Statement::TableSet { handle: a, value: b, .. }
        | Statement::TableSetAt { dense_index: a, value: b, .. }
        | Statement::ColumnsSetAt { index: a, value: b, .. } => {
            collect_funcrefs_in_operand(a, out);
            collect_funcrefs_in_operand(b, out);
        }
        Statement::CapabilityCall { args, .. } => {
            for op in args {
                collect_funcrefs_in_operand(op, out);
            }
        }
        Statement::Print { value: Some(op), .. } => collect_funcrefs_in_operand(op, out),
        Statement::Print { value: None, .. } => {}
        Statement::Drop { .. }
        | Statement::ColumnsClear { .. }
        | Statement::ColumnsPop { .. }
        | Statement::StorageLive { .. }
        | Statement::StorageDead { .. }
        | Statement::Nop { .. } => {}
    }
}

fn collect_funcrefs_in_rvalue(rv: &Rvalue, out: &mut std::collections::HashSet<slime_mir::FuncId>) {
    match rv {
        Rvalue::Use(op)
        | Rvalue::UnaryOp { operand: op, .. }
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::TableNew { capacity: op, .. }
        | Rvalue::TableContains { handle: op, .. }
        | Rvalue::TableInsert { value: op, .. }
        | Rvalue::TableTryInsert { value: op, .. }
        | Rvalue::TableGet { handle: op, .. }
        | Rvalue::TableGetMut { handle: op, .. }
        | Rvalue::TableGetAt { dense_index: op, .. }
        | Rvalue::TableHandleAt { dense_index: op, .. }
        | Rvalue::ColumnsNew { capacity: op, .. }
        | Rvalue::ColumnsTryPush { value: op, .. }
        | Rvalue::ColumnsGetAt { index: op, .. }
        | Rvalue::Alloc { count: op, .. } => collect_funcrefs_in_operand(op, out),
        Rvalue::BinaryOp { lhs, rhs, .. }
        | Rvalue::Subslice { start: lhs, end: rhs, .. } => {
            collect_funcrefs_in_operand(lhs, out);
            collect_funcrefs_in_operand(rhs, out);
        }
        Rvalue::Aggregate { operands, .. } => {
            for op in operands {
                collect_funcrefs_in_operand(op, out);
            }
        }
        Rvalue::Borrow { .. }
        | Rvalue::EnumTag(_)
        | Rvalue::StaticBytes(_)
        | Rvalue::Len(_)
        | Rvalue::SliceOffset { .. }
        | Rvalue::ReadGlobal(_)
        | Rvalue::TableLen { .. }
        | Rvalue::BufferView { .. }
        | Rvalue::FreezeBuffer { .. }
        | Rvalue::ColumnsLen { .. }
        | Rvalue::ColumnsCap { .. }
        | Rvalue::ColumnsProject { .. }
        | Rvalue::ColumnsViewLen { .. }
        | Rvalue::ColumnsViewField { .. }
        | Rvalue::TableIntoColumns { .. }
        | Rvalue::ColumnsIntoTable { .. } => {}
    }
}

pub(crate) fn enum_max_payload_bytes(m: &Module, enum_id: u32, target: Target) -> u32 {
    let e = &m.enums[enum_id as usize];
    let mut max_bytes = 0u32;
    for v in &e.variants {
        let mut off = 0u32;
        for p in &v.payload {
            let (sz, al) = llvm_type_size_align(m, p, target);
            off = align_up(off, al);
            off = off.saturating_add(sz);
        }
        max_bytes = max_bytes.max(off);
    }
    max_bytes
}

pub(crate) fn llvm_type(_m: &Module, ty: &Type) -> String {
    match ty {
        Type::Unit => "{}".into(),
        Type::Bool => "i1".into(),
        Type::I32 | Type::U32 => "i32".into(),
        Type::I64 | Type::U64 => "i64".into(),
        Type::F32 => "float".into(),
        Type::F64 => "double".into(),
        Type::Vec2 => "[2 x float]".into(),
        Type::Vec3 => "[3 x float]".into(),
        Type::Vec4 => "[4 x float]".into(),
        Type::Mat4 => "[16 x float]".into(),
        Type::Struct(sid) => format!("%struct.S{}", sid.0),
        Type::Enum(eid) => format!("%enum.E{}", eid.0),
        Type::Tuple(elems) => {
            if elems.is_empty() {
                "{}".into()
            } else {
                let parts: Vec<String> = elems.iter().map(|e| llvm_type(_m, e)).collect();
                format!("{{ {} }}", parts.join(", "))
            }
        }
        Type::Array(elem, len) => format!("[{} x {}]", len, llvm_type(_m, elem)),
        Type::Table(_) => "%slime.Table".into(),
        Type::Columns(_) => "%slime.Columns".into(),
        Type::ColumnsView { fields, .. } => {
            let mut parts: Vec<&str> = vec!["ptr"; fields.len()];
            parts.push("i32");
            format!("{{ {} }}", parts.join(", "))
        }
        Type::Handle(_) => "%slime.Handle".into(),
        Type::Ref { .. } | Type::Func(_) => "ptr".into(),
        Type::Slice { .. } => view::header(_m,ty).into(),
    }
}

/// Keep small wasm records register-friendly, but pass larger by-value
/// arguments indirectly. Flattening a parser state into one parameter per
/// field can exceed the WebAssembly engine's function signature limit.
pub fn uses_byval(m: &Module, ty: &Type, target: Target) -> bool {
    let limit = match target {
        Target::Native => 16,
        Target::Wasm32 => slime_mir::WASM_DIRECT_AGGREGATE_BYTES,
    };
    let aggregate = matches!(ty, Type::Struct(_) | Type::Tuple(_) | Type::Array(_, _))
        || (target == Target::Wasm32 && matches!(ty, Type::Enum(_)));
    aggregate && llvm_type_size_align(m, ty, target).0 > limit
}

/// Returns `true` when `ty` occupies zero bytes (e.g. `Unit`, empty struct/tuple, `[Unit; N]`).
fn is_zst(m: &Module, ty: &Type, target: Target) -> bool {
    llvm_type_size_align(m, ty, target).0 == 0
}

/// Large aggregates copy through memory intrinsics instead of by-value SSA
/// `load`/`store` so LLVM avoids expanding hundreds or thousands of fields.
fn is_large_copy_type(m: &Module, ty: &Type, target: Target) -> bool {
    matches!(ty, Type::Struct(_) | Type::Tuple(_) | Type::Array(_, _) | Type::Enum(_))
        && llvm_type_size_align(m, ty, target).0 > 64
}

fn fmt_f32(v: f32) -> String {
    let f = v as f64;
    format!("0x{:016X}", f.to_bits())
}

fn fmt_f64(v: f64) -> String {
    format!("0x{:016X}", v.to_bits())
}

fn llvm_const(c: &ConstValue) -> String {
    match c {
        ConstValue::Unit => "zeroinitializer".into(),
        ConstValue::Bool(b) => if *b { "true" } else { "false" }.into(),
        ConstValue::I32(x) => x.to_string(),
        ConstValue::I64(x) => x.to_string(),
        ConstValue::U32(x) => (*x as i32).to_string(),
        ConstValue::U64(x) => (*x as i64).to_string(),
        ConstValue::F32(x) => fmt_f32(*x),
        ConstValue::F64(x) => fmt_f64(*x),
        ConstValue::Vec2(v) => format!("[float {}, float {}]", fmt_f32(v[0]), fmt_f32(v[1])),
        ConstValue::Vec3(v) => format!(
            "[float {}, float {}, float {}]",
            fmt_f32(v[0]),
            fmt_f32(v[1]),
            fmt_f32(v[2])
        ),
        ConstValue::Vec4(v) => format!(
            "[float {}, float {}, float {}, float {}]",
            fmt_f32(v[0]),
            fmt_f32(v[1]),
            fmt_f32(v[2]),
            fmt_f32(v[3])
        ),
        ConstValue::Mat4(mat) => {
            let parts: Vec<String> = mat.iter().map(|x| format!("float {}", fmt_f32(*x))).collect();
            format!("[{}]", parts.join(", "))
        }
    }
}

// Subviews and reborrows preserve the stride of their originating slice.
fn view_widths(f: &Function, target: Target) -> Vec<Option<u32>> {
    let mut widths = vec![None; f.locals.len()];
    if target != Target::Native {
        return widths;
    }
    for (&local, &width) in &f.narrow_views {
        widths[local.index()] = Some(width);
    }
    loop {
        let mut changed = false;
        for stmt in f.blocks.iter().flat_map(|b| &b.stmts) {
            let Statement::Assign { place, rvalue, .. } = stmt else { continue };
            let dst = place.local.index();
            if !place.is_plain_local() || widths[dst].is_some() || !(f.locals[dst].ty.is_scoped_borrow() || matches!(f.locals[dst].ty, Type::Array(..))) {
                continue;
            }
            let src = match rvalue {
                Rvalue::StaticBytes(_) => {
                    widths[dst] = Some(8);
                    changed = true;
                    continue;
                }
                Rvalue::Use(Operand::Copy(p) | Operand::Move(p))
                | Rvalue::Borrow { place: p, .. }
                | Rvalue::BufferView { table: p, .. }
                | Rvalue::FreezeBuffer { table: p }
                | Rvalue::Subslice { place: p, .. } => p.local.index(),
                _ => continue,
            };
            widths[dst] = widths[src];
            changed |= widths[dst].is_some();
        }
        if !changed { return widths; }
    }
}

fn emit_slice_check_helpers(
    out: &mut String,
    checks: &std::collections::BTreeSet<(u32, u32)>,
    target: Target,
    tbaa: &crate::tbaa::Tbaa,
    trap_mode: TrapMode,
) {
    let cold_true = tbaa.cold_trap_true();
    for &(elem_sz, elem_align) in checks {
        let stride = align_up(elem_sz, elem_align);
        let len_ty = if target == Target::Native { "i64" } else { "i32" };
        let _ = writeln!(
            out,
            "define internal void @__slime_chk_slice_{elem_sz}_{elem_align}(ptr %data_p, {len_ty} %len) cold noinline noreturn nounwind #0 {{"
        );
        let _ = writeln!(out, "entry:");
        let bytes = match target {
            Target::Native => {
                let _ = writeln!(out, "  %ovf = icmp ugt i64 %len, 4294967295");
                let _ = writeln!(out, "  br i1 %ovf, label %len_bad, label %len_ok{cold_true}");
                let _ = writeln!(out, "len_bad:");
                emit_helper_trap(out, trap_mode, TrapCode::IntegerOverflow, "%len", "0");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "len_ok:");
                if stride > 1 {
                    let _ = writeln!(out, "  %pair = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 %len, i64 {stride})");
                    let _ = writeln!(out, "  %bytes = extractvalue {{ i64, i1 }} %pair, 0");
                    let _ = writeln!(out, "  %mul_ovf = extractvalue {{ i64, i1 }} %pair, 1");
                    let _ = writeln!(out, "  %too_big = icmp ugt i64 %bytes, 9223372036854775807");
                    let _ = writeln!(out, "  %sbad = or i1 %mul_ovf, %too_big");
                    let _ = writeln!(out, "  br i1 %sbad, label %span_bad, label %span_ok{cold_true}");
                    let _ = writeln!(out, "span_bad:");
                    if trap_mode == TrapMode::TrapSite && target == Target::Wasm32 {
                        let _ = writeln!(out, "  %sb_len64 = zext i32 %len to i64");
                        emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%sb_len64", "0");
                    } else {
                        emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%len", "0");
                    }
                    let _ = writeln!(out, "  unreachable");
                    let _ = writeln!(out, "span_ok:");
                    "%bytes"
                } else {
                    "%len"
                }
            }
            Target::Wasm32 => {
                if stride > 0 {
                    let _ = writeln!(out, "  %pair = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 %len, i32 {stride})");
                    let _ = writeln!(out, "  %bytes = extractvalue {{ i32, i1 }} %pair, 0");
                    let _ = writeln!(out, "  %mul_ovf = extractvalue {{ i32, i1 }} %pair, 1");
                    let _ = writeln!(out, "  %too_big = icmp ugt i32 %bytes, 2147483647");
                    let _ = writeln!(out, "  %sbad = or i1 %mul_ovf, %too_big");
                    let _ = writeln!(out, "  br i1 %sbad, label %span_bad, label %span_ok{cold_true}");
                    let _ = writeln!(out, "span_bad:");
                    if trap_mode == TrapMode::TrapSite && target == Target::Wasm32 {
                        let _ = writeln!(out, "  %sb_len64 = zext i32 %len to i64");
                        emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%sb_len64", "0");
                    } else {
                        emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%len", "0");
                    }
                    let _ = writeln!(out, "  unreachable");
                    let _ = writeln!(out, "span_ok:");
                    "%bytes"
                } else {
                    "0"
                }
            }
        };
        if elem_sz > 0 {
            let _ = writeln!(out, "  %is_null = icmp eq ptr %data_p, null");
            let _ = writeln!(out, "  br i1 %is_null, label %null_bad, label %null_ok{cold_true}");
            let _ = writeln!(out, "null_bad:");
            emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "0", "0");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "null_ok:");
            let _ = writeln!(out, "  %pi = ptrtoint ptr %data_p to {len_ty}");
            let _ = writeln!(out, "  %end = add {len_ty} %pi, {bytes}");
            let _ = writeln!(out, "  %wraps = icmp ult {len_ty} %end, %pi");
            let _ = writeln!(out, "  br i1 %wraps, label %wrap_bad, label %range_ok{cold_true}");
            let _ = writeln!(out, "wrap_bad:");
            if trap_mode == TrapMode::TrapSite && target == Target::Wasm32 {
                let _ = writeln!(out, "  %wb_pi64 = zext i32 %pi to i64");
                let _ = writeln!(out, "  %wb_len64 = zext i32 %len to i64");
                emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%wb_pi64", "%wb_len64");
            } else {
                emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%pi", "%len");
            }
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "range_ok:");
            if target == Target::Wasm32 {
                let _ = writeln!(out, "  %pages = call i32 @llvm.wasm.memory.size.i32(i32 0)");
                let _ = writeln!(out, "  %pages64 = zext i32 %pages to i64");
                let _ = writeln!(out, "  %cap = shl i64 %pages64, 16");
                let _ = writeln!(out, "  %end64 = zext i32 %end to i64");
                let _ = writeln!(out, "  %outside = icmp ugt i64 %end64, %cap");
                let _ = writeln!(out, "  br i1 %outside, label %mem_bad, label %mem_ok{cold_true}");
                let _ = writeln!(out, "mem_bad:");
                emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%end64", "%cap");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "mem_ok:");
            }
            if elem_align > 1 {
                let _ = writeln!(out, "  %rem = and {len_ty} %pi, {}", elem_align - 1);
                let _ = writeln!(out, "  %mis = icmp ne {len_ty} %rem, 0");
                let _ = writeln!(out, "  br i1 %mis, label %align_bad, label %unreach{cold_true}");
                let _ = writeln!(out, "align_bad:");
                if trap_mode == TrapMode::TrapSite && target == Target::Wasm32 {
                    let _ = writeln!(out, "  %ab_pi64 = zext i32 %pi to i64");
                    emit_helper_trap(out, trap_mode, TrapCode::Alignment, "%ab_pi64", &elem_align.to_string());
                } else {
                    emit_helper_trap(out, trap_mode, TrapCode::Alignment, "%pi", &elem_align.to_string());
                }
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "unreach:");
            }
        }
        let _ = writeln!(out, "  unreachable");
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
    }
}

type InvLenTrampolineMap =
    std::collections::BTreeMap<(u32, u32), (String, Vec<(LocalId, LocalId)>)>;

fn resolve_site_loc(
    sources: Option<&slime_diagnostics::SourceMap>,
    span: Span,
) -> (String, u32, u32, String) {
    if span.is_synthetic() {
        return (String::new(), 0, 0, String::new());
    }
    if let Some(src) = sources.and_then(|s| s.get(slime_diagnostics::FileId(span.file))) {
        let pos = src.line_col(span.start);
        let raw = src.slice(slime_diagnostics::Span::new(
            slime_diagnostics::FileId(span.file),
            span.start,
            span.end,
        ));
        let label = clean_expr_label(raw);
        let expr = if is_internal_temp_name(&label) {
            String::new()
        } else {
            label
        };
        return (src.name().to_string(), pos.line as u32, pos.column as u32, expr);
    }
    (format!("file#{}", span.file), 0, 0, String::new())
}

struct FnEmitter<'a> {
    worker: Option<&'a task_failure::Cleanup>,
    m: &'a Module,
    f: &'a Function,
    opts: &'a CodegenOptions,
    tbaa: &'a crate::tbaa::Tbaa,
    slice_checks: &'a mut std::collections::BTreeSet<(u32, u32)>,
    pending_retain_fns: &'a mut Vec<String>,
    sroa_enum_rets: &'a std::collections::HashMap<slime_mir::FuncId, (slime_mir::EnumId, u32)>,
    layouts: &'a SoaLayouts,
    trap_table: &'a mut TrapTable,
    sources: Option<&'a slime_diagnostics::SourceMap>,
    trap_sources: Option<&'a slime_diagnostics::SourceMap>,
    trap_msgs: Option<&'a mut TrapMsgs>,
    cur_span: Span,
    saved_depth: Option<String>,
    // Fixed-size operation scratch belongs in the entry block. An alloca
    // inside a loop would keep growing the stack until function return.
    scratch: String,
    out: String,
    tmp: u32,
    lbl: u32,
    /// Tracks locals that came from `Alloc` so `Drop` frees them (vs non-owning borrows).
    alloc_locals: Vec<bool>,
    view_widths: Vec<Option<u32>>,
    direct_writes: Vec<view::Writeback>,
    borrow_writes: Vec<view::Writeback>,
    borrow_widths: std::collections::HashMap<LocalId, Option<u32>>,
    literals: std::collections::BTreeMap<Vec<u8>, usize>,
    slice_dom: crate::slice_dom::SliceDom,
    cur_block: Option<u32>,
    cur_stmt: usize,
    in_fast_loop: bool,
    fast_loop_preheader: Option<u32>,
    fast_loop_header: Option<u32>,
    fast_loop_exit_lt: std::collections::HashMap<u32, Vec<LocalId>>,
    fast_loop_exit_le: std::collections::HashMap<u32, Vec<LocalId>>,
    fast_loop_exits: std::collections::BTreeMap<u32, String>,
    inv_len_trampolines: InvLenTrampolineMap,
    inv_len_enter_trampolines: std::collections::BTreeMap<(u32, u32), (String, Vec<String>)>,
    fast_loop_blocks: std::collections::HashSet<u32>,
    cloned_loop_blocks: std::collections::HashSet<u32>,
    fast_loop_sites: std::collections::HashSet<(u32, usize)>,
    fast_loop_slices: std::collections::HashMap<LocalId, (String, String, String)>,
    preheader_redirects: std::collections::HashSet<(u32, u32)>,
    outline_ctx: Option<OutlineCtx>,
    pub(crate) fault_inject: bool,
    record_files: Option<&'a slime_diagnostics::SourceMap>,
}

struct OutlineCtx {
    loop_blocks: std::collections::HashSet<u32>,
    exit_blocks: Vec<u32>,
    has_return: bool,
    live_out_len: usize,
    ret_lty: String,
    out_ty: String,
}

impl<'a> FnEmitter<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        m: &'a Module,
        f: &'a Function,
        opts: &'a CodegenOptions,
        tbaa: &'a crate::tbaa::Tbaa,
        slice_checks: &'a mut std::collections::BTreeSet<(u32, u32)>,
        pending_retain_fns: &'a mut Vec<String>,
        sroa_enum_rets: &'a std::collections::HashMap<slime_mir::FuncId, (slime_mir::EnumId, u32)>,
        layouts: &'a SoaLayouts,
        trap_table: &'a mut TrapTable,
        sources: Option<&'a slime_diagnostics::SourceMap>,
        trap_sources: Option<&'a slime_diagnostics::SourceMap>,
        trap_msgs: Option<&'a mut TrapMsgs>,
    ) -> Self {
        Self {
            worker: None,
            m,
            f,
            opts,
            tbaa,
            slice_checks,
            pending_retain_fns,
            sroa_enum_rets,
            layouts,
            trap_table,
            sources,
            trap_sources,
            trap_msgs,
            cur_span: f.span,
            saved_depth: None,
            scratch: String::new(),
            out: String::new(),
            tmp: 0,
            lbl: 0,
            alloc_locals: vec![false; f.locals.len()],
            view_widths: view_widths(f, opts.target),
            direct_writes: Vec::new(),
            borrow_writes: Vec::new(),
            borrow_widths: Default::default(),
            literals: Default::default(),
            slice_dom: crate::slice_dom::SliceDom::new(m, f),
            cur_block: None,
            cur_stmt: 0,
            in_fast_loop: false,
            fast_loop_preheader: None,
            fast_loop_header: None,
            fast_loop_exit_lt: std::collections::HashMap::new(),
            fast_loop_exit_le: std::collections::HashMap::new(),
            fast_loop_exits: std::collections::BTreeMap::new(),
            inv_len_trampolines: std::collections::BTreeMap::new(),
            inv_len_enter_trampolines: std::collections::BTreeMap::new(),
            fast_loop_blocks: std::collections::HashSet::new(),
            cloned_loop_blocks: std::collections::HashSet::new(),
            fast_loop_sites: std::collections::HashSet::new(),
            fast_loop_slices: std::collections::HashMap::new(),
            preheader_redirects: std::collections::HashSet::new(),
            outline_ctx: None,
            fault_inject: false,
            record_files: None,
        }
    }

    fn block_label(&self, target_bb: u32) -> String {
        if let Some(ref ctx) = self.outline_ctx {
            if !ctx.loop_blocks.contains(&target_bb) {
                let idx = ctx
                    .exit_blocks
                    .iter()
                    .position(|&b| b == target_bb)
                    .expect("external exit block recorded in outline_ctx");
                return format!("__slime_out_exit_{idx}");
            }
        }
        if !self.in_fast_loop {
            if let Some(cur) = self.cur_block {
                if self.preheader_redirects.contains(&(cur, target_bb)) {
                    return format!("lp_chk_{target_bb}");
                }
            }
        }
        if self.in_fast_loop && self.fast_loop_blocks.contains(&target_bb) {
            format!("bb{target_bb}_fast")
        } else {
            format!("bb{target_bb}")
        }
    }

    fn term_block_label(&mut self, target_bb: u32) -> String {
        if self.in_fast_loop && !self.fast_loop_blocks.contains(&target_bb) {
            let needs_assume = self.fast_loop_exit_lt.contains_key(&target_bb)
                || self.fast_loop_exit_le.contains_key(&target_bb);
            if needs_assume {
                let h = self.fast_loop_header.expect("fast_loop_header");
                return self
                    .fast_loop_exits
                    .entry(target_bb)
                    .or_insert_with(|| format!("lp_ex_{h}_{target_bb}"))
                    .clone();
            }
        }
        if !self.in_fast_loop && self.outline_ctx.is_none() {
            if let Some(cur) = self.cur_block {
                if !self.preheader_redirects.contains(&(cur, target_bb)) {
                    let mut pairs = Vec::new();
                    for plan in &self.slice_dom.inv_len_exits {
                        if plan.exit_edges.contains(&(cur, target_bb)) {
                            pairs.push((plan.idx_local, plan.slice_local));
                        }
                    }
                    if !pairs.is_empty() {
                        return self
                            .inv_len_trampolines
                            .entry((cur, target_bb))
                            .or_insert_with(|| (format!("inv_ex_{cur}_{target_bb}"), pairs))
                            .0
                            .clone();
                    }
                    let mut p_oks = Vec::new();
                    if let Some(slids) = self.slice_dom.len_nz_edges.get(&(cur, target_bb)) {
                        for &slid in slids {
                            if let Some(p_ok) = self.slice_dom.lookup_p_ok(slid, cur) {
                                if !p_oks.contains(&p_ok) {
                                    p_oks.push(p_ok);
                                }
                            }
                        }
                    }
                    if !p_oks.is_empty() {
                        return self
                            .inv_len_enter_trampolines
                            .entry((cur, target_bb))
                            .or_insert_with(|| (format!("inv_en_{cur}_{target_bb}"), p_oks))
                            .0
                            .clone();
                    }
                }
            }
        }
        self.block_label(target_bb)
    }

    fn next_tmp(&mut self) -> String {
        let id = self.tmp;
        self.tmp += 1;
        format!("%t{}", id)
    }

    fn next_lbl(&mut self, prefix: &str) -> String {
        let id = self.lbl;
        self.lbl += 1;
        format!("{}_{}", prefix, id)
    }

    fn register_site(
        &mut self,
        code: TrapCode,
        kind: TrapOperandKind,
        detail: &str,
        fallback_label: &str,
    ) -> u32 {
        let span = self.cur_span;
        let (file, line, col, expr) = resolve_site_loc(self.sources, span);
        let label = if expr.is_empty() {
            fallback_label.to_string()
        } else {
            expr
        };
        self.trap_table
            .add_site(file, span.file, line, col, self.f.name.clone(), code, label, kind, detail)
            .0
    }

    fn emit_set_site_id(
        &mut self,
        code: TrapCode,
        kind: TrapOperandKind,
        detail: &str,
        fallback_label: &str,
    ) {
        if self.opts.trap_mode == TrapMode::TrapSite {
            let id = self.register_site(code, kind, detail, fallback_label);
            let _ = writeln!(self.out, "  call void @__slime_set_trap_site_id(i32 {id})");
        }
    }

    fn as_i64_operand(&mut self, val: &str, lty: &str, signed: bool) -> String {
        match lty {
            "i64" => val.to_string(),
            "i32" => {
                let op = if signed { "sext" } else { "zext" };
                let t = self.next_tmp();
                let _ = writeln!(self.out, "  {t} = {op} i32 {val} to i64");
                t
            }
            "float" => {
                let bits = self.next_tmp();
                let ext = self.next_tmp();
                let _ = writeln!(self.out, "  {bits} = bitcast float {val} to i32");
                let _ = writeln!(self.out, "  {ext} = zext i32 {bits} to i64");
                ext
            }
            "double" => {
                let bits = self.next_tmp();
                let _ = writeln!(self.out, "  {bits} = bitcast double {val} to i64");
                bits
            }
            "ptr" => {
                let pi = self.next_tmp();
                let _ = writeln!(self.out, "  {pi} = ptrtoint ptr {val} to i64");
                pi
            }
            _ => "0".to_string(),
        }
    }

    fn emit_trap_call(&mut self, code: TrapCode) {
        if let Some(trap_msgs) = self.trap_msgs.as_deref_mut() {
            let loc_span = if self.cur_span.is_synthetic() { self.f.span } else { self.cur_span };
            let (file, line, col, _) = resolve_site_loc(self.trap_sources, loc_span);
            let msg = if line > 0 {
                format!("trap {code:?} ({}): {file}:{line}:{col}\n", code as u32)
            } else if !file.is_empty() {
                format!("trap {code:?} ({}): {file}\n", code as u32)
            } else {
                format!("trap {code:?} ({})\n", code as u32)
            };
            let (id, len) = trap_msgs.intern(msg);
            let _ = writeln!(
                self.out,
                "  call void @__slime_trap_report(i32 {}, ptr @.slime.trap.{id}, i64 {len})",
                code as u32
            );
        } else {
            let _ = writeln!(self.out, "  call void @__slime_trap(i32 {})", code as u32);
        }
    }

    fn emit_trap_ops(
        &mut self,
        code: TrapCode,
        kind: TrapOperandKind,
        v0_i64: &str,
        v1_i64: &str,
        detail: &str,
        fallback_label: &str,
    ) {
        if self.worker.is_some() {
            self.worker_failure(code);
            return;
        }
        if self.opts.trap_mode == TrapMode::TrapSite {
            let site_id = self.register_site(code, kind, detail, fallback_label);
            let _ = writeln!(
                self.out,
                "  call void @__slime_trap_site(i32 {}, i32 {site_id}, i64 {v0_i64}, i64 {v1_i64})",
                code as u32
            );
        } else {
            self.emit_trap_call(code);
        }
        let _ = writeln!(self.out, "  unreachable");
    }

    fn emit_trap(&mut self, code: TrapCode) {
        if self.worker.is_some() {
            self.worker_failure(code);
            return;
        }
        if self.opts.trap_mode == TrapMode::TrapSite {
            let detail = self
                .m
                .assertion_messages
                .get(&self.cur_span)
                .cloned()
                .unwrap_or_default();
            self.emit_trap_ops(code, TrapOperandKind::None, "0", "0", &detail, "");
        } else {
            self.emit_trap_call(code);
            let _ = writeln!(self.out, "  unreachable");
        }
    }

    fn emit_type_size_i64(&mut self, ty: &Type, width: Option<u32>) -> String {
        let lty = storage_type(self.m, ty, width);
        let sz_p = self.next_tmp();
        let sz = self.next_tmp();
        let _ = writeln!(self.out, "  {sz_p} = getelementptr {lty}, ptr null, i32 1");
        let _ = writeln!(self.out, "  {sz} = ptrtoint ptr {sz_p} to i64");
        sz
    }

    fn emit_copy_type(&mut self, dst: &str, src: &str, ty: &Type, width: Option<u32>, overlapping: bool) {
        let sz = self.emit_type_size_i64(ty, width);
        let intrinsic = if overlapping { "memmove" } else { "memcpy" };
        let _ = writeln!(
            self.out,
            "  call void @llvm.{intrinsic}.p0.p0.i64(ptr {dst}, ptr {src}, i64 {sz}, i1 false)"
        );
    }

    fn emit_zero_type(&mut self, ptr: &str, ty: &Type, width: Option<u32>) {
        let sz = self.emit_type_size_i64(ty, width);
        let _ = writeln!(
            self.out,
            "  call void @llvm.memset.p0.p0.i64(ptr {ptr}, i8 0, i64 {sz}, i1 false)"
        );
    }

    /// Validates a host-supplied or internal `%slime.Slice` header:
    /// - Native 64-bit: `len > u32::MAX` -> `TrapCode::IntegerOverflow`
    /// - `len * elem_stride` overflow / exceeds address-space limit -> `TrapCode::OutOfBounds`
    /// - `len > 0` (non-ZST elem) with `ptr == null` -> `TrapCode::OutOfBounds`
    /// - `len > 0` (non-ZST elem, align > 1) with `(ptr % align) != 0` -> `TrapCode::Alignment`
    ///
    /// Returns `(data_ptr, len_i64, len_i32)`.
    /// Computes `(data_p, len_i64, len_i32, len_ty, check_len, len_bad, nz_pbad)`
    /// without trapping so both `emit_validate_slice` and loop-preheader guards
    /// share the exact same check definition.
    #[allow(clippy::type_complexity)]
    fn emit_slice_header_conds(
        &mut self,
        slice_ptr: &str,
        elem_ty: &Type,
        width: Option<u32>,
    ) -> (String, String, String, &'static str, String, String, Option<(String, String)>) {
        let (elem_sz, elem_align) = storage_layout(self.m, elem_ty, self.opts.target, width);
        let stride = align_up(elem_sz, elem_align);
        let len_p = self.next_tmp();
        let data_pp = self.next_tmp();
        let data_p = self.next_tmp();
        let _ = writeln!(self.out, "  {len_p} = getelementptr %slime.Slice, ptr {slice_ptr}, i32 0, i32 1");
        let (len_i64, len_i32, len_ty, check_len, len_bad) = match self.opts.target {
            Target::Native => {
                let l64 = self.next_tmp();
                let l32 = self.next_tmp();
                let lb = self.next_tmp();
                let _ = writeln!(self.out, "  {l64} = load i64, ptr {len_p}");
                let _ = writeln!(self.out, "  {l32} = trunc i64 {l64} to i32");
                // `u32::MAX * stride <= i64::MAX` when `stride <= i32::MAX`.
                let _ = writeln!(self.out, "  {lb} = icmp ugt i64 {l64}, 4294967295");
                (l64.clone(), l32, "i64", l64, lb)
            }
            Target::Wasm32 => {
                let l32 = self.next_tmp();
                let l64 = self.next_tmp();
                let _ = writeln!(self.out, "  {l32} = load i32, ptr {len_p}");
                let _ = writeln!(self.out, "  {l64} = zext i32 {l32} to i64");
                let lb = if let Some(max_len) = (i32::MAX as u32).checked_div(stride) {
                    let lb = self.next_tmp();
                    let _ = writeln!(self.out, "  {lb} = icmp ugt i32 {l32}, {max_len}");
                    lb
                } else {
                    "false".to_owned()
                };
                (l64, l32.clone(), "i32", l32, lb)
            }
        };
        let _ = writeln!(self.out, "  {data_pp} = getelementptr %slime.Slice, ptr {slice_ptr}, i32 0, i32 0");
        let _ = writeln!(self.out, "  {data_p} = load ptr, ptr {data_pp}");
        let nz_pbad = if elem_sz > 0 {
            let nz = self.next_tmp();
            let pi = self.next_tmp();
            let bytes = if stride > 1 {
                let b = self.next_tmp();
                let _ = writeln!(self.out, "  {b} = mul {len_ty} {check_len}, {stride}");
                b
            } else {
                check_len.clone()
            };
            // For `1 <= bytes < 2^W - 1` (guaranteed when `!len_bad && nz`),
            // `pi == 0 || (pi + bytes) < pi` is equivalent to `(pi - 1) >= ~bytes`.
            let pm1 = self.next_tmp();
            let inv_b = self.next_tmp();
            let mut pbad = self.next_tmp();
            let _ = writeln!(self.out, "  {nz} = icmp ne {len_ty} {check_len}, 0");
            let _ = writeln!(self.out, "  {pi} = ptrtoint ptr {data_p} to {len_ty}");
            let _ = writeln!(self.out, "  {pm1} = sub {len_ty} {pi}, 1");
            let _ = writeln!(self.out, "  {inv_b} = xor {len_ty} {bytes}, -1");
            let _ = writeln!(self.out, "  {pbad} = icmp uge {len_ty} {pm1}, {inv_b}");
            if self.opts.target == Target::Wasm32 {
                let end = self.next_tmp();
                let pages = self.next_tmp();
                let pages64 = self.next_tmp();
                let cap = self.next_tmp();
                let end64 = self.next_tmp();
                let out_mem = self.next_tmp();
                let nb = self.next_tmp();
                let _ = writeln!(self.out, "  {end} = add {len_ty} {pi}, {bytes}");
                let _ = writeln!(self.out, "  {pages} = call i32 @llvm.wasm.memory.size.i32(i32 0)");
                let _ = writeln!(self.out, "  {pages64} = zext i32 {pages} to i64");
                let _ = writeln!(self.out, "  {cap} = shl i64 {pages64}, 16");
                let _ = writeln!(self.out, "  {end64} = zext i32 {end} to i64");
                let _ = writeln!(self.out, "  {out_mem} = icmp ugt i64 {end64}, {cap}");
                let _ = writeln!(self.out, "  {nb} = or i1 {pbad}, {out_mem}");
                pbad = nb;
            }
            if elem_align > 1 {
                let rem = self.next_tmp();
                let mis = self.next_tmp();
                let nb = self.next_tmp();
                let _ = writeln!(self.out, "  {rem} = and {len_ty} {pi}, {}", elem_align - 1);
                let _ = writeln!(self.out, "  {mis} = icmp ne {len_ty} {rem}, 0");
                let _ = writeln!(self.out, "  {nb} = or i1 {pbad}, {mis}");
                pbad = nb;
            }
            Some((nz, pbad))
        } else {
            None
        };
        (data_p, len_i64, len_i32, len_ty, check_len, len_bad, nz_pbad)
    }

    fn emit_validate_slice(
        &mut self,
        slice_ptr: &str,
        elem_ty: &Type,
        width: Option<u32>,
        cache_key: Option<LocalId>,
    ) -> (String, String, String) {
        let adapted = self.m.adapted_slice_elements.contains(elem_ty);
        let key = cache_key.filter(|_| !adapted);
        if self.in_fast_loop {
            if let Some(local) = key {
                if let Some(cached) = self.fast_loop_slices.get(&local) {
                    return cached.clone();
                }
                if let Some(pre) = self.fast_loop_preheader {
                    if let Some(cached) = self.slice_dom.lookup(local, pre) {
                        return cached;
                    }
                }
            }
        } else if let (Some(local), Some(cur_bb)) = (key, self.cur_block) {
            if let Some(cached) = self.slice_dom.lookup(local, cur_bb) {
                return cached;
            }
        }
        if !adapted {
            let (elem_sz, elem_align) = storage_layout(self.m, elem_ty, self.opts.target, width);
            let stride = align_up(elem_sz, elem_align);
            let fits_fast = match self.opts.target {
                Target::Native => stride <= 2_147_483_647,
                Target::Wasm32 => stride > 0 || elem_sz == 0,
            };
            if fits_fast {
                self.slice_checks.insert((elem_sz, elem_align));
                let (data_p, len_i64, len_i32, len_ty, check_len, len_bad, nz_pbad) =
                    self.emit_slice_header_conds(slice_ptr, elem_ty, width);
                let slow = self.next_lbl("slice_bad");
                let ok = self.next_lbl("slice_ok");
                // Branch sequentially rather than folding `len_bad | (nz & pbad)`
                // so LLVM never inserts `freeze` or clones hot loops into dead paths.
                let in_cloned_loop = self.cur_block.is_some_and(|bb| self.cloned_loop_blocks.contains(&bb));
                let need_p_ok = !self.in_fast_loop
                    && !in_cloned_loop
                    && key.is_some_and(|l| self.slice_dom.uses_len_nz(l));
                let p_ok_opt = if let Some((nz, pbad)) = nz_pbad {
                    let _ = writeln!(
                        self.out,
                        "  br i1 {len_bad}, label %{slow}, label %{}{}",
                        if need_p_ok { "slice_nz_p_" } else { "slice_nz_" },
                        self.lbl
                    );
                    if need_p_ok {
                        // Emit `p_ok` and fold `nz` with `pbad` via `select` (keeping
                        // `len_bad` separate so LLVM never inserts `freeze`) so
                        // `InstCombine` preserves dominated `p_ok` assumes before
                        // `SimplifyCFG` collapses sequential branches.
                        let chk_p = format!("slice_nz_p_{}", self.lbl);
                        self.lbl += 1;
                        let p_ok = self.next_tmp();
                        let nz_bad = self.next_tmp();
                        let _ = writeln!(self.out, "{chk_p}:");
                        let _ = writeln!(self.out, "  {p_ok} = xor i1 {pbad}, true");
                        let _ = writeln!(self.out, "  {nz_bad} = select i1 {nz}, i1 {pbad}, i1 false");
                        let _ = writeln!(
                            self.out,
                            "  br i1 {nz_bad}, label %{slow}, label %{ok}{}",
                            self.tbaa.cold_trap_true()
                        );
                        Some(p_ok)
                    } else {
                        let chk_nz = format!("slice_nz_{}", self.lbl);
                        self.lbl += 1;
                        let chk_p = self.next_lbl("slice_ptr");
                        let _ = writeln!(self.out, "{chk_nz}:");
                        let _ = writeln!(self.out, "  br i1 {nz}, label %{chk_p}, label %{ok}");
                        let _ = writeln!(self.out, "{chk_p}:");
                        let _ = writeln!(
                            self.out,
                            "  br i1 {pbad}, label %{slow}, label %{ok}{}",
                            self.tbaa.cold_trap_true()
                        );
                        None
                    }
                } else {
                    let _ = writeln!(
                        self.out,
                        "  br i1 {len_bad}, label %{slow}, label %{ok}{}",
                        self.tbaa.cold_trap_true()
                    );
                    None
                };
                let _ = writeln!(self.out, "{slow}:");
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_chk_slice_{elem_sz}_{elem_align}(ptr {data_p}, {len_ty} {check_len})"
                );
                let _ = writeln!(self.out, "  unreachable");
                let _ = writeln!(self.out, "{ok}:");
                if !self.in_fast_loop && !in_cloned_loop {
                    if let (Some(local), Some(cur_bb)) = (key, self.cur_block) {
                        self.slice_dom.record(local, cur_bb, (data_p.clone(), len_i64.clone(), len_i32.clone()));
                        if let Some(p_ok) = p_ok_opt {
                            self.slice_dom.record_p_ok(local, cur_bb, p_ok);
                        }
                    }
                }
                return (data_p, len_i64, len_i32);
            }
        }
        let header = if adapted { "%slime.View" } else { "%slime.Slice" };
        let len_p = self.next_tmp();
        let _ = writeln!(
            self.out,
            "  {} = getelementptr {header}, ptr {}, i32 0, i32 1",
            len_p, slice_ptr
        );
        let (len_i64, len_i32) = match self.opts.target {
            Target::Native => {
                let l64 = self.next_tmp();
                let ovf = self.next_tmp();
                let bad = self.next_lbl("slen_ovf");
                let ok = self.next_lbl("slen_ok");
                let l32 = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load i64, ptr {}", l64, len_p);
                let _ = writeln!(self.out, "  {} = icmp ugt i64 {}, 4294967295", ovf, l64);
                let _ = writeln!(
                    self.out,
                    "  br i1 {}, label %{}, label %{}{}",
                    ovf, bad, ok, self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, &l64, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let _ = writeln!(self.out, "  {} = trunc i64 {} to i32", l32, l64);
                (l64, l32)
            }
            Target::Wasm32 => {
                let l32 = self.next_tmp();
                let l64 = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load i32, ptr {}", l32, len_p);
                let _ = writeln!(self.out, "  {} = zext i32 {} to i64", l64, l32);
                (l64, l32)
            }
        };

        let (elem_sz, elem_align) = storage_layout(self.m, elem_ty, self.opts.target, width);
        let stride = align_up(elem_sz, elem_align);

        let mut bytes = self.next_tmp();
        if stride > 0 {
            match self.opts.target {
                Target::Native if !adapted && stride == 1 => {
                    // `len_i64 <= u32::MAX < i64::MAX` was just verified above.
                    bytes = len_i64.clone();
                }
                Target::Native => {
                    let stride = if adapted {
                        self.view_field(slice_ptr, 2, "i64")
                    } else { stride.to_string() };
                    let pair = self.next_tmp();
                    let mul_ovf = self.next_tmp();
                    let too_big = self.next_tmp();
                    let bad_c = self.next_tmp();
                    let bad = self.next_lbl("slice_span_bad");
                    let ok = self.next_lbl("slice_span_ok");
                    let _ = writeln!(
                        self.out,
                        "  {} = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 {}, i64 {})",
                        pair, len_i64, stride
                    );
                    let _ = writeln!(self.out, "  {} = extractvalue {{ i64, i1 }} {}, 0", bytes, pair);
                    let _ = writeln!(self.out, "  {} = extractvalue {{ i64, i1 }} {}, 1", mul_ovf, pair);
                    let _ = writeln!(
                        self.out,
                        "  {} = icmp ugt i64 {}, 9223372036854775807",
                        too_big, bytes
                    );
                    let _ = writeln!(self.out, "  {} = or i1 {}, {}", bad_c, mul_ovf, too_big);
                    let _ = writeln!(
                        self.out,
                        "  br i1 {}, label %{}, label %{}{}",
                        bad_c, bad, ok, self.tbaa.cold_trap_true()
                    );
                    let _ = writeln!(self.out, "{}:", bad);
                    if self.opts.trap_mode == TrapMode::TrapSite {
                        let v0 = if self.opts.target == Target::Wasm32 {
                            self.as_i64_operand(&len_i32, "i32", false)
                        } else {
                            len_i64.clone()
                        };
                        self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &v0, "0", "", "");
                    } else {
                        self.emit_trap(TrapCode::OutOfBounds);
                    }
                    let _ = writeln!(self.out, "{}:", ok);
                }
                Target::Wasm32 => {
                    let pair = self.next_tmp();
                    let mul_ovf = self.next_tmp();
                    let too_big = self.next_tmp();
                    let bad_c = self.next_tmp();
                    let bad = self.next_lbl("slice_span_bad");
                    let ok = self.next_lbl("slice_span_ok");
                    let _ = writeln!(
                        self.out,
                        "  {} = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 {}, i32 {})",
                        pair, len_i32, stride
                    );
                    let _ = writeln!(self.out, "  {} = extractvalue {{ i32, i1 }} {}, 0", bytes, pair);
                    let _ = writeln!(self.out, "  {} = extractvalue {{ i32, i1 }} {}, 1", mul_ovf, pair);
                    let _ = writeln!(
                        self.out,
                        "  {} = icmp ugt i32 {}, 2147483647",
                        too_big, bytes
                    );
                    let _ = writeln!(self.out, "  {} = or i1 {}, {}", bad_c, mul_ovf, too_big);
                    let _ = writeln!(
                        self.out,
                        "  br i1 {}, label %{}, label %{}{}",
                        bad_c, bad, ok, self.tbaa.cold_trap_true()
                    );
                    let _ = writeln!(self.out, "{}:", bad);
                    if self.opts.trap_mode == TrapMode::TrapSite {
                        let v0 = if self.opts.target == Target::Wasm32 {
                            self.as_i64_operand(&len_i32, "i32", false)
                        } else {
                            len_i64.clone()
                        };
                        self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &v0, "0", "", "");
                    } else {
                        self.emit_trap(TrapCode::OutOfBounds);
                    }
                    let _ = writeln!(self.out, "{}:", ok);
                }
            }
        }

        let data_pp = self.next_tmp();
        let data_p = self.next_tmp();
        let _ = writeln!(
            self.out,
            "  {} = getelementptr {header}, ptr {}, i32 0, i32 0",
            data_pp, slice_ptr
        );
        let _ = writeln!(self.out, "  {} = load ptr, ptr {}", data_p, data_pp);

        if elem_sz > 0 {
            let nz = self.next_tmp();
            let chk_ptr = self.next_lbl("slice_chk_ptr");
            let ptr_done = self.next_lbl("slice_ptr_ok");
            let _ = writeln!(self.out, "  {} = icmp ne i64 {}, 0", nz, len_i64);
            let _ = writeln!(
                self.out,
                "  br i1 {}, label %{}, label %{}",
                nz, chk_ptr, ptr_done
            );
            let _ = writeln!(self.out, "{}:", chk_ptr);

            // Null-pointer check on non-empty slice
            let is_null = self.next_tmp();
            let null_bad = self.next_lbl("slice_null");
            let null_ok = self.next_lbl("slice_nonnull");
            let _ = writeln!(self.out, "  {} = icmp eq ptr {}, null", is_null, data_p);
            let _ = writeln!(
                self.out,
                "  br i1 {}, label %{}, label %{}{}",
                is_null, null_bad, null_ok, self.tbaa.cold_trap_true()
            );
            let _ = writeln!(self.out, "{}:", null_bad);
            if self.opts.trap_mode == TrapMode::TrapSite {
                self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, "0", "0", "", "");
            } else {
                self.emit_trap(TrapCode::OutOfBounds);
            }
            let _ = writeln!(self.out, "{}:", null_ok);

            // A representable byte count can still wrap when added to the base.
            let p_int_ty = match self.opts.target {
                Target::Native => "i64",
                Target::Wasm32 => "i32",
            };
            let pi = self.next_tmp();
            let end = self.next_tmp();
            let wraps = self.next_tmp();
            let wrap_bad = self.next_lbl("slice_wrap");
            let range_ok = self.next_lbl("slice_range_ok");
            let _ = writeln!(self.out, "  {pi} = ptrtoint ptr {data_p} to {p_int_ty}");
            let _ = writeln!(self.out, "  {end} = add {p_int_ty} {pi}, {bytes}");
            let _ = writeln!(self.out, "  {wraps} = icmp ult {p_int_ty} {end}, {pi}");
            let _ = writeln!(
                self.out,
                "  br i1 {wraps}, label %{wrap_bad}, label %{range_ok}{}",
                self.tbaa.cold_trap_true()
            );
            let _ = writeln!(self.out, "{wrap_bad}:");
            if self.opts.trap_mode == TrapMode::TrapSite {
                let v0 = self.as_i64_operand(&pi, p_int_ty, false);
                self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &v0, &len_i64, "", "");
            } else {
                self.emit_trap(TrapCode::OutOfBounds);
            }
            let _ = writeln!(self.out, "{range_ok}:");

            if self.opts.target == Target::Wasm32 {
                // Representable addresses can still exceed the current memory.
                // Validate the entire span before reading any slice element.
                let pages = self.next_tmp();
                let pages64 = self.next_tmp();
                let capacity = self.next_tmp();
                let end64 = self.next_tmp();
                let outside = self.next_tmp();
                let memory_bad = self.next_lbl("slice_memory_bad");
                let memory_ok = self.next_lbl("slice_memory_ok");
                let _ = writeln!(self.out, "  {pages} = call i32 @llvm.wasm.memory.size.i32(i32 0)");
                let _ = writeln!(self.out, "  {pages64} = zext i32 {pages} to i64");
                let _ = writeln!(self.out, "  {capacity} = shl i64 {pages64}, 16");
                let _ = writeln!(self.out, "  {end64} = zext i32 {end} to i64");
                let _ = writeln!(self.out, "  {outside} = icmp ugt i64 {end64}, {capacity}");
                let _ = writeln!(
                    self.out,
                    "  br i1 {outside}, label %{memory_bad}, label %{memory_ok}{}",
                    self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{memory_bad}:");
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &end64, &capacity, "", "");
                } else {
                    self.emit_trap(TrapCode::OutOfBounds);
                }
                let _ = writeln!(self.out, "{memory_ok}:");
            }

            if adapted || elem_align > 1 {
                let mask = if adapted {
                    self.view_field(slice_ptr, 3, "i64")
                } else { (elem_align - 1).to_string() };
                let rem = self.next_tmp();
                let mis = self.next_tmp();
                let align_bad = self.next_lbl("slice_misaligned");
                let _ = writeln!(
                    self.out,
                    "  {} = and {} {}, {}",
                    rem,
                    p_int_ty,
                    pi,
                    mask
                );
                let _ = writeln!(self.out, "  {} = icmp ne {} {}, 0", mis, p_int_ty, rem);
                let _ = writeln!(
                    self.out,
                    "  br i1 {}, label %{}, label %{}{}",
                    mis, align_bad, ptr_done, self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{}:", align_bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let v0 = self.as_i64_operand(&pi, p_int_ty, false);
                    let v1 = if adapted {
                        let m64 = self.as_i64_operand(&mask, "i64", false);
                        let al = self.next_tmp();
                        let _ = writeln!(self.out, "  {al} = add i64 {m64}, 1");
                        al
                    } else {
                        elem_align.to_string()
                    };
                    self.emit_trap_ops(TrapCode::Alignment, TrapOperandKind::Alignment, &v0, &v1, "", "");
                } else {
                    self.emit_trap(TrapCode::Alignment);
                }
            } else {
                let _ = writeln!(self.out, "  br label %{}", ptr_done);
            }
            let _ = writeln!(self.out, "{}:", ptr_done);
        }

        if !self.in_fast_loop {
            if let (Some(local), Some(cur_bb)) = (key, self.cur_block) {
                self.slice_dom.record(local, cur_bb, (data_p.clone(), len_i64.clone(), len_i32.clone()));
            }
        }
        (data_p, len_i64, len_i32)
    }

    fn emit_place_ptr(&mut self, place: &Place) -> Result<(String, Type), CodegenError> {
        self.place_address(place, view::Access::Read)
    }

    fn place_address(&mut self, place: &Place, access: view::Access) -> Result<(String, Type), CodegenError> {
        self.resolve_place(place, access, &mut None)
    }

    fn resolve_place(&mut self, place: &Place, access: view::Access, path: &mut Option<view::ArrayPath>) -> Result<(String, Type), CodegenError> {
        let mut pending = None;
        let mut ptr = format!("%l{}", place.local.0);
        let mut ty = self.f.locals[place.local.index()].ty.clone();
        let mut downcast: Option<u32> = None;

        for (step, proj) in place.projections.iter().enumerate() {
            match proj {
                Projection::Deref => {
                    let Type::Ref { inner, .. } = ty else {
                        return Err(CodegenError::new("deref of non-ref"));
                    };
                    let loaded = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = load ptr, ptr {}", loaded, ptr);
                    ptr = loaded;
                    ty = *inner;
                    downcast = None;
                }
                Projection::Field(idx) => {
                    if let Some(projection) = path { projection.steps.push(idx.to_string()); }
                    let i = *idx as usize;
                    match ty {
                        Type::Struct(sid) => {
                            let s = &self.m.structs[sid.index()];
                            let next_ptr = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr %struct.S{}, ptr {}, i32 0, i32 {}",
                                next_ptr, sid.0, ptr, idx
                            );
                            ptr = next_ptr;
                            ty = s.fields[i].ty.clone();
                        }
                        Type::Tuple(ref elems) => {
                            let qty = llvm_type(self.m, &ty);
                            let next_ptr = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr {}, ptr {}, i32 0, i32 {}",
                                next_ptr, qty, ptr, idx
                            );
                            ptr = next_ptr;
                            ty = elems[i].clone();
                        }
                        Type::Vec2 | Type::Vec3 | Type::Vec4 => {
                            let qty = llvm_type(self.m, &ty);
                            let next_ptr = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr {}, ptr {}, i32 0, i32 {}",
                                next_ptr, qty, ptr, idx
                            );
                            ptr = next_ptr;
                            ty = Type::F32;
                        }
                        Type::Enum(eid) => {
                            let variant = downcast.ok_or_else(|| {
                                CodegenError::new("enum field projection missing downcast")
                            })?;
                            let e = &self.m.enums[eid.index()];
                            let v = &e.variants[variant as usize];
                            if is_zst(self.m, &v.payload[i], self.opts.target) {
                                ty = v.payload[i].clone();
                                downcast = None;
                            } else {
                                let mut off = 0u32;
                                for p_ty in v.payload.iter().take(i) {
                                    let (sz, al) = llvm_type_size_align(self.m, p_ty, self.opts.target);
                                    off = align_up(off, al);
                                    off += sz;
                                }
                                let (_, al) = llvm_type_size_align(self.m, &v.payload[i], self.opts.target);
                                off = align_up(off, al);
                                let pay_base = self.next_tmp();
                                let _ = writeln!(
                                    self.out,
                                    "  {} = getelementptr %enum.E{}, ptr {}, i32 0, i32 1",
                                    pay_base, eid.0, ptr
                                );
                                let fptr = self.next_tmp();
                                let _ = writeln!(
                                    self.out,
                                    "  {} = getelementptr i8, ptr {}, i32 {}",
                                    fptr, pay_base, off
                                );
                                ptr = fptr;
                                ty = v.payload[i].clone();
                                downcast = None;
                            }
                        }
                        other => {
                            return Err(CodegenError::new(format!(
                                "invalid field projection on {:?}",
                                other
                            )))
                        }
                    }
                }
                Projection::Index(idx_local) => {
                    let idx_ty = &self.f.locals[idx_local.index()].ty;
                    let idx_val = self.load_local(*idx_local);
                    let idx_i64 = if *idx_ty == Type::I64 || *idx_ty == Type::U64 {
                        idx_val
                    } else if idx_ty.is_signed_int() {
                        let t = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = sext i32 {} to i64", t, idx_val);
                        t
                    } else {
                        let t = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = zext i32 {} to i64", t, idx_val);
                        t
                    };
                    if let Some(projection) = path { projection.steps.push(idx_i64.clone()); }
                    match ty {
                        Type::Array(ref elem, len) => {
                            let oob = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = icmp uge i64 {}, {}",
                                oob, idx_i64, len
                            );
                            let bad = self.next_lbl("oob");
                            let ok = self.next_lbl("idx_ok");
                            let _ = writeln!(
                                self.out,
                                "  br i1 {}, label %{}, label %{}{}",
                                oob, bad, ok, self.tbaa.cold_trap_true()
                            );
                            let _ = writeln!(self.out, "{}:", bad);
                            if self.opts.trap_mode == TrapMode::TrapSite {
                                self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &idx_i64, &len.to_string(), "", "");
                            } else {
                                self.emit_trap(TrapCode::OutOfBounds);
                            }
                            let _ = writeln!(self.out, "{}:", ok);
                            let qty = storage_type(self.m, &ty, self.place_width(place));
                            let np = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr inbounds {}, ptr {}, i64 0, i64 {}",
                                np, qty, ptr, idx_i64
                            );
                            ptr = np;
                            ty = (**elem).clone();
                        }
                        Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                            let len = match ty {
                                Type::Vec2 => 2,
                                Type::Vec3 => 3,
                                Type::Vec4 => 4,
                                Type::Mat4 => 16,
                                _ => unreachable!(),
                            };
                            let oob = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = icmp uge i64 {}, {}",
                                oob, idx_i64, len
                            );
                            let bad = self.next_lbl("oob");
                            let ok = self.next_lbl("idx_ok");
                            let _ = writeln!(
                                self.out,
                                "  br i1 {}, label %{}, label %{}{}",
                                oob, bad, ok, self.tbaa.cold_trap_true()
                            );
                            let _ = writeln!(self.out, "{}:", bad);
                            if self.opts.trap_mode == TrapMode::TrapSite {
                                self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &idx_i64, &len.to_string(), "", "");
                            } else {
                                self.emit_trap(TrapCode::OutOfBounds);
                            }
                            let _ = writeln!(self.out, "{}:", ok);
                            let qty = llvm_type(self.m, &ty);
                            let np = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr inbounds {}, ptr {}, i64 0, i64 {}",
                                np, qty, ptr, idx_i64
                            );
                            ptr = np;
                            ty = Type::F32;
                        }
                        Type::Slice { ref elem, .. } => {
                            let cache_key = (step == 0
                                || (step == 1 && matches!(place.projections[0], Projection::Deref)))
                            .then_some(place.local);
                            let (data_p, len_i64, _) = self.emit_validate_slice(&ptr, elem, self.view_widths[place.local.index()], cache_key);
                            let skip_oob = self.in_fast_loop
                                && self.cur_block.is_some_and(|bb| self.fast_loop_sites.contains(&(bb, self.cur_stmt)))
                                && cache_key.is_some_and(|lid| self.fast_loop_slices.contains_key(&lid));
                            if !skip_oob {
                                let oob = self.next_tmp();
                                let _ = writeln!(
                                    self.out,
                                    "  {} = icmp uge i64 {}, {}",
                                    oob, idx_i64, len_i64
                                );
                                let bad = self.next_lbl("slice_oob");
                                let ok = self.next_lbl("slice_ok");
                                let _ = writeln!(
                                    self.out,
                                    "  br i1 {}, label %{}, label %{}{}",
                                    oob, bad, ok, self.tbaa.cold_trap_true()
                                );
                                let _ = writeln!(self.out, "{}:", bad);
                                if self.opts.trap_mode == TrapMode::TrapSite {
                                    self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &idx_i64, &len_i64, "", "");
                                } else {
                                    self.emit_trap(TrapCode::OutOfBounds);
                                }
                                let _ = writeln!(self.out, "{}:", ok);
                                // `idx < len` guarantees `len != 0`, so the dominating
                                // slice header validation guarantees `!pbad` here.
                                if let Some(local) = cache_key {
                                    let dom_bb = if self.in_fast_loop {
                                        self.fast_loop_preheader
                                    } else {
                                        self.cur_block
                                    };
                                    if let Some(p_ok) = dom_bb.and_then(|bb| self.slice_dom.lookup_p_ok(local, bb)) {
                                        let _ = writeln!(self.out, "  call void @llvm.assume(i1 {p_ok})");
                                    }
                                }
                            }
                            let adapted = self.m.adapted_slice_elements.contains(elem);
                            let address = self.index_address(elem, self.view_widths[place.local.index()],
                                adapted.then_some(ptr.as_str()), &data_p, &idx_i64);
                            if adapted {
                                if access == view::Access::Array && self.projects_final_view(place, step)? {
                                    *path = Some(view::ArrayPath {
                                        header: ptr, address: address.clone(), steps: Vec::new(),
                                    });
                                    ptr = address;
                                } else {
                                    let mode = if access == view::Access::Array { view::Access::Read } else { access };
                                    (ptr, pending) = self.view_element(&ptr, &address, elem, mode, step + 1 == place.projections.len());
                                }
                            } else {
                                ptr = address;
                                if self.needs_foreign_validation(elem) {
                                    self.validate_foreign_value(&ptr, elem);
                                }
                            }
                            ty = (**elem).clone();
                        }
                        other => {
                            return Err(CodegenError::new(format!(
                                "invalid index projection on {:?}",
                                other
                            )))
                        }
                    }
                }
                Projection::Downcast(variant) => {
                    let Type::Enum(eid) = ty else {
                        return Err(CodegenError::new("Downcast expects Enum"));
                    };
                    let tp = self.next_tmp();
                    let tv = self.next_tmp();
                    let mismatch = self.next_tmp();
                    let bad = self.next_lbl("downcast_bad");
                    let ok = self.next_lbl("downcast_ok");
                    let _ = writeln!(
                        self.out,
                        "  {} = getelementptr %enum.E{}, ptr {}, i32 0, i32 0",
                        tp, eid.0, ptr
                    );
                    let _ = writeln!(self.out, "  {} = load i32, ptr {}", tv, tp);
                    let _ = writeln!(
                        self.out,
                        "  {} = icmp ne i32 {}, {}",
                        mismatch, tv, variant
                    );
                    let _ = writeln!(
                        self.out,
                        "  br i1 {}, label %{}, label %{}{}",
                        mismatch, bad, ok, self.tbaa.cold_trap_true()
                    );
                    let _ = writeln!(self.out, "{}:", bad);
                    if self.opts.trap_mode == TrapMode::TrapSite {
                        let v0 = self.as_i64_operand(&tv, "i32", false);
                        self.emit_trap_ops(TrapCode::InvalidEnumTag, TrapOperandKind::InvalidEnumTag, &v0, &variant.to_string(), "", "");
                    } else {
                        self.emit_trap(TrapCode::InvalidEnumTag);
                    }
                    let _ = writeln!(self.out, "{}:", ok);
                    downcast = Some(*variant);
                }
            }
        }
        if let Some(write) = pending {
            self.defer_write(write, access, place, &ptr, &ty);
        }
        Ok((ptr, ty))
    }

    fn place_width(&self, place: &Place) -> Option<u32> {
        if self.opts.target != Target::Native { return None; }
        let Some(last) = place.projections.last() else { return self.view_widths[place.local.index()] };
        match last {
            Projection::Field(i) => {
                let mut base = place.clone();
                base.projections.pop();
                let (Type::Struct(sid), _) = place_type(self.m, self.f, &base).ok()? else { return None };
                field_width(self.m, sid, *i as usize, self.opts.target)
            }
            Projection::Index(_) => {
                let mut base = place.clone();
                base.projections.pop();
                self.place_width(&base)
            }
            Projection::Deref => self.view_widths[place.local.index()],
            _ => None,
        }
    }

    // A foreign view may contain malformed Boolean bytes. Validate only the
    // element actually projected, before a copy or borrow can carry invalid
    // bits into an LLVM i1. Nested records are checked at the same boundary.
    fn needs_foreign_validation(&self, ty: &Type) -> bool {
        match ty {
            Type::Bool => true,
            Type::Struct(id) => self.m.structs[id.index()]
                .fields.iter().any(|f| self.needs_foreign_validation(&f.ty)),
            Type::Tuple(fields) => fields.iter().any(|f| self.needs_foreign_validation(f)),
            Type::Array(elem, _) => self.needs_foreign_validation(elem),
            Type::Enum(_) => true,
            _ => false,
        }
    }

    fn validate_foreign_value(&mut self, ptr: &str, ty: &Type) {
        match ty {
            Type::Bool => {
                let raw = self.next_tmp();
                let invalid = self.next_tmp();
                let bad = self.next_lbl("bool_slice_invalid");
                let good = self.next_lbl("bool_slice_valid");
                let _ = writeln!(self.out, "  {raw} = load i8, ptr {ptr}");
                let _ = writeln!(self.out, "  {invalid} = icmp ugt i8 {raw}, 1");
                let _ = writeln!(self.out, "  br i1 {invalid}, label %{bad}, label %{good}{}", self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{bad}:");
                self.emit_trap(TrapCode::InvalidEnumTag);
                let _ = writeln!(self.out, "{good}:");
            }
            Type::Struct(id) => {
                let fields: Vec<Type> = self.m.structs[id.index()]
                    .fields.iter().map(|f| f.ty.clone()).collect();
                for (i, field) in fields.iter().enumerate() {
                    if !self.needs_foreign_validation(field) {
                        continue;
                    }
                    let field_ptr = self.next_tmp();
                    let _ = writeln!(self.out,
                        "  {field_ptr} = getelementptr %struct.S{}, ptr {ptr}, i32 0, i32 {i}", id.0);
                    self.validate_foreign_value(&field_ptr, field);
                }
            }
            Type::Tuple(fields) => {
                for (i, field) in fields.iter().enumerate() {
                    if !self.needs_foreign_validation(field) {
                        continue;
                    }
                    let field_ptr = self.next_tmp();
                    let _ = writeln!(self.out,
                        "  {field_ptr} = getelementptr {}, ptr {ptr}, i32 0, i32 {i}",
                        llvm_type(self.m, ty));
                    self.validate_foreign_value(&field_ptr, field);
                }
            }
            Type::Array(elem, len) => {
                let array_ty = llvm_type(self.m, ty);
                if *len <= 8 {
                    for i in 0..*len {
                        let field_ptr = self.next_tmp();
                        let _ = writeln!(self.out,
                            "  {field_ptr} = getelementptr {array_ty}, ptr {ptr}, i32 0, i32 {i}");
                        self.validate_foreign_value(&field_ptr, elem);
                    }
                } else {
                    let counter = self.next_tmp();
                    let loop_label = self.next_lbl("foreign_array_check");
                    let body_label = self.next_lbl("foreign_array_item");
                    let done_label = self.next_lbl("foreign_array_done");
                    let _ = writeln!(self.scratch, "  {counter} = alloca i64");
                    let _ = writeln!(self.out, "  store i64 0, ptr {counter}");
                    let _ = writeln!(self.out, "  br label %{loop_label}");
                    let _ = writeln!(self.out, "{loop_label}:");
                    let index = self.next_tmp();
                    let done = self.next_tmp();
                    let _ = writeln!(self.out, "  {index} = load i64, ptr {counter}");
                    let _ = writeln!(self.out, "  {done} = icmp uge i64 {index}, {len}");
                    let _ = writeln!(self.out,
                        "  br i1 {done}, label %{done_label}, label %{body_label}");
                    let _ = writeln!(self.out, "{body_label}:");
                    let field_ptr = self.next_tmp();
                    let _ = writeln!(self.out,
                        "  {field_ptr} = getelementptr {array_ty}, ptr {ptr}, i64 0, i64 {index}");
                    self.validate_foreign_value(&field_ptr, elem);
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {next} = add nuw i64 {index}, 1");
                    let _ = writeln!(self.out, "  store i64 {next}, ptr {counter}");
                    let _ = writeln!(self.out, "  br label %{loop_label}");
                    let _ = writeln!(self.out, "{done_label}:");
                }
            }
            Type::Enum(id) => {
                let variants: Vec<Vec<Type>> = self.m.enums[id.index()]
                    .variants.iter().map(|v| v.payload.clone()).collect();
                let tag_ptr = self.next_tmp();
                let tag = self.next_tmp();
                let done = self.next_lbl("foreign_enum_valid");
                let _ = writeln!(self.out,
                    "  {tag_ptr} = getelementptr %enum.E{}, ptr {ptr}, i32 0, i32 0", id.0);
                let _ = writeln!(self.out, "  {tag} = load i32, ptr {tag_ptr}");
                for (variant, payload) in variants.iter().enumerate() {
                    let same = self.next_tmp();
                    let hit = self.next_lbl("foreign_enum_case");
                    let miss = self.next_lbl("foreign_enum_next");
                    let _ = writeln!(self.out, "  {same} = icmp eq i32 {tag}, {variant}");
                    let _ = writeln!(self.out,
                        "  br i1 {same}, label %{hit}, label %{miss}");
                    let _ = writeln!(self.out, "{hit}:");
                    if !payload.is_empty() {
                        let base = self.next_tmp();
                        let _ = writeln!(self.out,
                            "  {base} = getelementptr %enum.E{}, ptr {ptr}, i32 0, i32 1", id.0);
                        let mut offset = 0u32;
                        for field in payload {
                            let (size, align) = llvm_type_size_align(self.m, field, self.opts.target);
                            offset = align_up(offset, align);
                            if self.needs_foreign_validation(field) {
                                let field_ptr = self.next_tmp();
                                let _ = writeln!(self.out,
                                    "  {field_ptr} = getelementptr i8, ptr {base}, i32 {offset}");
                                self.validate_foreign_value(&field_ptr, field);
                            }
                            offset += size;
                        }
                    }
                    let _ = writeln!(self.out, "  br label %{done}");
                    let _ = writeln!(self.out, "{miss}:");
                }
                self.emit_trap(TrapCode::InvalidEnumTag);
                let _ = writeln!(self.out, "{done}:");
            }
            _ => {}
        }
    }

    // MIR arithmetic and by-value calls use i32 carriers. Convert at the
    // storage boundary so array views and C slices agree on element stride.
    fn convert_storage(&mut self, val: &str, ty: &Type, bits: u32, load: bool) -> String {
        let wide = llvm_type(self.m, ty);
        let packed = storage_type(self.m, ty, Some(bits));
        let (src, dst) = if load { (packed, wide) } else { (wide, packed) };
        if let Type::Array(elem, n) = ty {
            let mut array = "zeroinitializer".to_owned();
            let item_ty = storage_type(self.m, elem, (!load).then_some(bits));
            for i in 0..*n {
                let item = self.next_tmp();
                let _ = writeln!(self.out, "  {item} = extractvalue {src} {val}, {i}");
                let converted = self.convert_storage(&item, elem, bits, load);
                let next = self.next_tmp();
                let _ = writeln!(self.out, "  {next} = insertvalue {dst} {array}, {item_ty} {converted}, {i}");
                array = next;
            }
            return array;
        }
        let result = self.next_tmp();
        let op = if !load { "trunc" } else if ty.is_signed_int() { "sext" } else { "zext" };
        let _ = writeln!(self.out, "  {result} = {op} {src} {val} to {dst}");
        result
    }

    fn load_local(&mut self, l: LocalId) -> String {
        let ty = &self.f.locals[l.index()].ty;
        if is_zst(self.m, ty, self.opts.target) {
            return "zeroinitializer".into();
        }
        let lty = llvm_type(self.m, ty);
        let t = self.next_tmp();
        let _ = writeln!(self.out, "  {} = load {}, ptr %l{}", t, lty, l.0);
        t
    }

    fn eval_operand(&mut self, op: &Operand) -> Result<(String, Type), CodegenError> {
        match op {
            Operand::Const(c) => Ok((llvm_const(c), c.ty())),
            Operand::FuncRef(fid) => {
                let target = &self.m.functions[fid.index()];
                let params: Vec<Type> = target.param_locals().iter().map(|l| l.ty.clone()).collect();
                let sig_id = self
                    .m
                    .func_sigs
                    .iter()
                    .position(|s| s.params == params && s.ret == target.ret_ty)
                    .map(|i| slime_mir::FuncSigId(i as u32))
                    .unwrap_or(slime_mir::FuncSigId(0));
                Ok((format!("@{}", target.name), Type::Func(sig_id)))
            }
            Operand::Copy(p) | Operand::Move(p) => {
                let (ptr, ty) = self.emit_place_ptr(p)?;
                if is_zst(self.m, &ty, self.opts.target) {
                    return Ok(("zeroinitializer".into(), ty));
                }
                let width = self.place_width(p).filter(|_| ty.is_int() || matches!(ty, Type::Array(..)));
                let lty = storage_type(self.m, &ty, width);
                let t = self.next_tmp();
                let _ = writeln!(self.out, "  {t} = load {lty}, ptr {ptr}");
                if let Some(bits) = width {
                    return Ok((self.convert_storage(&t, &ty, bits, true), ty));
                }
                if matches!(op, Operand::Move(_)) && self.m.type_needs_drop(&ty) {
                    let _ = writeln!(self.out, "  store {} zeroinitializer, ptr {}", lty, ptr);
                }
                Ok((t, ty))
            }
        }
    }

    fn store_place(&mut self, place: &Place, ptr: &str, ty: &Type, val: &str) {
        if let Some(bits) = self.place_width(place).filter(|_| ty.is_int() || matches!(ty, Type::Array(..))) {
            let v = self.convert_storage(val, ty, bits, false);
            let lty = storage_type(self.m, ty, Some(bits));
            let _ = writeln!(self.out, "  store {lty} {v}, ptr {ptr}");
        } else {
            self.store_value(ptr, ty, val);
        }
    }

    fn store_value(&mut self, ptr: &str, ty: &Type, val: &str) {
        if is_zst(self.m, ty, self.opts.target) {
            return;
        }
        let lty = llvm_type(self.m, ty);
        let _ = writeln!(self.out, "  store {} {}, ptr {}", lty, val, ptr);
    }

    // Only follow owned fields. References always leave destruction to the owner.
    // Delegate Table/Columns drops to named helper functions so recursive
    // heap-backed types (Vec<Rec<T>>, table<Rec<T>>, columns<Rec<T>>) emit
    // finite LLVM IR and destroy nested trees cleanly without compiler recursion.
    fn emit_table_drops(&mut self, ptr: &str, ty: &Type) {
        let fields: Vec<_> = match ty {
            Type::Table(id) => {
                let def = &self.m.table_types[id.index()];
                if def.buffer.is_some() && !self.m.type_needs_drop(&def.elem_ty) {
                    let data = self.next_tmp();
                    let _ = writeln!(self.out, "  {data} = load ptr, ptr {ptr}");
                    let _ = writeln!(self.out, "  call void @__slime_free(ptr {data})");
                    let _ = writeln!(self.out, "  store %slime.Table zeroinitializer, ptr {ptr}");
                    return;
                }
                if self.m.type_needs_drop(&def.elem_ty) {
                    let _ = writeln!(self.out, "  call void @__slime_drop_tbl_{}(ptr {ptr})", id.0);
                    return;
                }
                let columns = table_storage_cols(self.m, id.0, &def.elem_ty, self.opts.target, self.layouts).len();
                let _ = writeln!(self.out, "  call void @__slime_tbl_drop(ptr {ptr}, i32 {columns})");
                return;
            }
            Type::Columns(id) => {
                let elem_ty = &self.m.table_types[id.index()].elem_ty;
                if self.m.type_needs_drop(elem_ty) {
                    let _ = writeln!(self.out, "  call void @__slime_drop_col_{}(ptr {ptr})", id.0);
                    return;
                }
                let columns = self.layouts.columns(self.m, id.0, self.opts.target).len();
                let _ = writeln!(self.out, "  call void @__slime_col_drop(ptr {ptr}, i32 {columns})");
                return;
            }
            Type::Array(elem, count) => {
                // A dedicated latch keeps the phi predecessor stable even when an
                // element's drop branches (nested arrays and enum variants).
                if *count == 0 || !self.m.type_needs_drop(elem) {
                    return;
                }
                let init = self.next_lbl("drop_init");
                let body = self.next_lbl("drop_element");
                let latch = self.next_lbl("drop_latch");
                let done = self.next_lbl("drop_done");
                let index = self.next_tmp();
                let next = self.next_tmp();
                let child = self.next_tmp();
                let more = self.next_tmp();
                let layout = llvm_type(self.m, ty);
                let _ = writeln!(self.out, "  br label %{init}\n{init}:\n  br label %{body}\n{body}:");
                let _ = writeln!(self.out, "  {index} = phi i32 [0, %{init}], [{next}, %{latch}]");
                let _ = writeln!(self.out, "  {child} = getelementptr {layout}, ptr {ptr}, i32 0, i32 {index}");
                self.emit_table_drops(&child, elem);
                let _ = writeln!(self.out, "  br label %{latch}\n{latch}:");
                let _ = writeln!(self.out, "  {next} = add i32 {index}, 1");
                let _ = writeln!(self.out, "  {more} = icmp ult i32 {next}, {count}");
                let _ = writeln!(self.out, "  br i1 {more}, label %{body}, label %{done}\n{done}:");
                return;
            }
            Type::Enum(id) => {
                let variants = &self.m.enums[id.index()].variants;
                let invalid = self.next_lbl("drop_invalid");
                let done = self.next_lbl("drop_done");
                let tag = self.next_tmp();
                let _ = writeln!(self.out, "  {tag} = load i32, ptr {ptr}");
                let _ = writeln!(self.out, "  switch i32 {tag}, label %{invalid} [");
                let mut arms = Vec::new();
                for (i, variant) in variants.iter().enumerate() {
                    let label = if variant.payload.iter().any(|t| self.m.type_needs_drop(t)) {
                        let label = self.next_lbl("drop_variant");
                        arms.push((label.clone(), &variant.payload));
                        label
                    } else {
                        done.clone()
                    };
                    let _ = writeln!(self.out, "    i32 {i}, label %{label}");
                }
                let _ = writeln!(self.out, "  ]\n{invalid}:");
                self.emit_trap(TrapCode::InvalidEnumTag);
                for (label, fields) in arms {
                    let payload = self.next_tmp();
                    let _ = writeln!(self.out, "{label}:");
                    let _ = writeln!(self.out,
                        "  {payload} = getelementptr %enum.E{}, ptr {ptr}, i32 0, i32 1", id.0);
                    let mut offset = 0;
                    for field in fields {
                        let (size, align) = llvm_type_size_align(self.m, field, self.opts.target);
                        if size == 0 {
                            continue;
                        }
                        offset = align_up(offset, align);
                        if self.m.type_needs_drop(field) {
                            let child = self.next_tmp();
                            let _ = writeln!(self.out, "  {child} = getelementptr i8, ptr {payload}, i32 {offset}");
                            self.emit_table_drops(&child, field);
                        }
                        offset += size;
                    }
                    let _ = writeln!(self.out, "  br label %{done}");
                }
                let _ = writeln!(self.out, "{done}:");
                return;
            }
            Type::Struct(id) => self.m.structs[id.index()].fields.iter().map(|f| &f.ty).collect(),
            Type::Tuple(fields) => fields.iter().collect(),
            _ => return,
        };
        for (index, field) in fields.into_iter().enumerate() {
            if self.m.type_needs_drop(field) {
                let child = self.next_tmp();
                let layout = llvm_type(self.m, ty);
                let _ = writeln!(self.out,
                    "  {child} = getelementptr {layout}, ptr {ptr}, i32 0, i32 {index}");
                self.emit_table_drops(&child, field);
            }
        }
    }

    fn emit_stmt(&mut self, stmt: &Statement) -> Result<(), CodegenError> {
        match stmt {
            Statement::Assign { place, rvalue, .. } => {
                // Canonical cross-backend evaluation order (matches VM & Cranelift):
                // evaluate `rvalue` BEFORE resolving `place` so traps on the RHS precede LHS traps.
                let (lhs_ty, _) = place_type(self.m, self.f, place)
                    .map_err(CodegenError::new)?;
                // Initialize large zeroed buffers directly in their storage
                // width. Building one SSA insert per byte is quadratic in LLVM.
                if let Rvalue::Aggregate { kind: AggregateKind::Array(_), operands } = rvalue {
                    if self.opts.target == Target::Native
                        && is_large_copy_type(self.m, &lhs_ty, self.opts.target)
                        && operands.iter().all(|op| matches!(op, Operand::Const(
                            ConstValue::U32(0) | ConstValue::I32(0) | ConstValue::U64(0) | ConstValue::I64(0)
                        )))
                    {
                        let (ptr, ty) = self.place_address(place, view::Access::Write)?;
                        self.emit_zero_type(&ptr, &ty, self.place_width(place));
                        self.finish_writes(false);
                        return Ok(());
                    }
                }
                if let Rvalue::Use(op @ (Operand::Copy(src) | Operand::Move(src))) = rvalue {
                    if is_large_copy_type(self.m, &lhs_ty, self.opts.target)
                        && self.place_width(src) == self.place_width(place)
                        && place_type(self.m, self.f, src).ok().is_some_and(|(st, _)| st == lhs_ty)
                    {
                        let (src_ptr, actual_ty) = self.emit_place_ptr(src)?;
                        let (lhs_ptr, _) = self.place_address(place, view::Access::Write)?;
                        let disjoint = place.is_plain_local()
                            && src.is_plain_local()
                            && place.local != src.local;
                        self.emit_copy_type(&lhs_ptr, &src_ptr, &actual_ty, self.place_width(place), !disjoint);
                        if matches!(op, Operand::Move(_))
                            && self.m.type_needs_drop(&actual_ty)
                            && place != src
                        {
                            let ne = self.next_tmp();
                            let do_zero = self.next_lbl("mv_zero");
                            let done = self.next_lbl("mv_done");
                            let _ = writeln!(self.out, "  {ne} = icmp ne ptr {lhs_ptr}, {src_ptr}");
                            let _ = writeln!(self.out, "  br i1 {ne}, label %{do_zero}, label %{done}");
                            let _ = writeln!(self.out, "{do_zero}:");
                            self.emit_zero_type(&src_ptr, &actual_ty, self.place_width(src));
                            let _ = writeln!(self.out, "  br label %{done}");
                            let _ = writeln!(self.out, "{done}:");
                        }
                        self.finish_writes(false);
                        return Ok(());
                    }
                }
                if let Rvalue::Borrow { place: source, .. } = rvalue {
                    if self.opts.target == Target::Native && place.is_plain_local() {
                        self.borrow_widths.insert(place.local, self.place_width(source));
                    }
                }
                let val = self.emit_rvalue(rvalue, &lhs_ty)?;
                let (lhs_ptr, actual_ty) = self.place_address(place, view::Access::Write)?;
                if let Rvalue::Alloc { .. } = rvalue {
                    if place.is_plain_local() {
                        self.alloc_locals[place.local.index()] = true;
                    }
                }
                self.store_place(place, &lhs_ptr, &actual_ty, &val);
                self.finish_writes(false);
            }
            Statement::WriteGlobal { global, value, .. } => {
                let (v, ty) = self.eval_operand(value)?;
                self.store_value(&format!("@global_{}", global.0), &ty, &v);
            }
            Statement::TableReserve {
                table, additional, ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableReserve expects Table"));
                };
                let (add, _) = self.eval_operand(additional)?;
                self.emit_set_site_id(TrapCode::OutOfMemory, TrapOperandKind::Oom, "", "table reserve");
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_tbl{}_reserve(ptr {}, i32 {})",
                    etid.0, tptr, add
                );
            }
            Statement::TableSet {
                table,
                handle,
                value,
                ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableSet expects Table"));
                };
                let (h, _) = self.eval_operand(handle)?;
                let (v, vty) = self.eval_operand(value)?;
                self.emit_set_site_id(TrapCode::StaleHandle, TrapOperandKind::Generation, "", "table set");
                let didx = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                    didx, tptr, h
                );
                if self.m.type_needs_drop(&vty) {
                    let row_lty = llvm_type(self.m, &vty);
                    let old_buf = self.next_tmp();
                    let old_val = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {old_buf} = alloca {row_lty}");
                    let _ = writeln!(self.out, "  {old_val} = call {row_lty} @__slime_tbl{}_read_at(ptr {tptr}, i32 {didx})", etid.0);
                    let _ = writeln!(self.out, "  store {row_lty} {old_val}, ptr {old_buf}");
                    let _ = writeln!(self.out, "  call void @__slime_drop_elem_tbl_{}(ptr {old_buf})", etid.0);
                }
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})",
                    etid.0,
                    tptr,
                    didx,
                    llvm_type(self.m, &vty),
                    v
                );
            }
            Statement::TableSetAt {
                table,
                dense_index,
                value,
                ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableSetAt expects Table"));
                };
                let (idx, _) = self.eval_operand(dense_index)?;
                let (v, vty) = self.eval_operand(value)?;
                self.emit_table_bounds_check(&tptr, &idx);
                if self.m.type_needs_drop(&vty) {
                    let row_lty = llvm_type(self.m, &vty);
                    let old_buf = self.next_tmp();
                    let old_val = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {old_buf} = alloca {row_lty}");
                    let _ = writeln!(self.out, "  {old_val} = call {row_lty} @__slime_tbl{}_read_at(ptr {tptr}, i32 {idx})", etid.0);
                    let _ = writeln!(self.out, "  store {row_lty} {old_val}, ptr {old_buf}");
                    let _ = writeln!(self.out, "  call void @__slime_drop_elem_tbl_{}(ptr {old_buf})", etid.0);
                }
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})",
                    etid.0,
                    tptr,
                    idx,
                    llvm_type(self.m, &vty),
                    v
                );
            }
            Statement::TableRemove {
                table, handle, dst, ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableRemove expects Table"));
                };
                let (h, _) = self.eval_operand(handle)?;
                self.emit_set_site_id(TrapCode::WrongTable, TrapOperandKind::WrongTable, "", "table remove");
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i1 @__slime_tbl{}_remove(ptr {}, %slime.Handle {})",
                    res, etid.0, tptr, h
                );
                if let Some(d) = dst {
                    let (dp, dt) = self.emit_place_ptr(d)?;
                    self.store_place(d, &dp, &dt, &res);
                }
            }
            Statement::TableSwapRemove {
                table, handle, dst, ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableSwapRemove expects Table"));
                };
                let (h, _) = self.eval_operand(handle)?;
                self.emit_set_site_id(TrapCode::WrongTable, TrapOperandKind::WrongTable, "", "table swap_remove");
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i1 @__slime_tbl{}_swap_remove(ptr {}, %slime.Handle {})",
                    res, etid.0, tptr, h
                );
                if let Some(d) = dst {
                    let (dp, dt) = self.emit_place_ptr(d)?;
                    self.store_place(d, &dp, &dt, &res);
                }
            }
            Statement::TableRetainMut {
                table,
                callback,
                extra_args,
                ..
            } => {
                table_retain::emit_table_retain_mut(self, table, callback, extra_args)?;
            }
            Statement::ColumnsReserve {
                columns, additional, ..
            } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsReserve expects Columns"));
                };
                let (add, _) = self.eval_operand(additional)?;
                self.emit_set_site_id(TrapCode::IntegerOverflow, TrapOperandKind::AddU32, "", "columns reserve");
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_col{}_reserve(ptr {cptr}, i32 {add})",
                    etid.0
                );
            }
            Statement::ColumnsClear { columns, .. } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsClear expects Columns"));
                };
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let len_p = self.next_tmp();
                let _ = writeln!(self.out, "  {len_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
                if self.m.type_needs_drop(&elem_ty) {
                    let len = self.next_tmp();
                    let row_buf = self.next_tmp();
                    let row_lty = llvm_type(self.m, &elem_ty);
                    let init = self.next_lbl("col_clr_init");
                    let check = self.next_lbl("col_clr_chk");
                    let body = self.next_lbl("col_clr_body");
                    let latch = self.next_lbl("col_clr_latch");
                    let done = self.next_lbl("col_clr_done");
                    let idx = self.next_tmp();
                    let more = self.next_tmp();
                    let rv = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {row_buf} = alloca {row_lty}");
                    let _ = writeln!(self.out, "  {len} = load i32, ptr {len_p}{}", self.tbaa.hdr_suffix());
                    let _ = writeln!(self.out, "  br label %{init}\n{init}:\n  br label %{check}\n{check}:");
                    let _ = writeln!(self.out, "  {idx} = phi i32 [ 0, %{init} ], [ {next}, %{latch} ]");
                    let _ = writeln!(self.out, "  {more} = icmp ult i32 {idx}, {len}");
                    let _ = writeln!(self.out, "  br i1 {more}, label %{body}, label %{done}");
                    let _ = writeln!(self.out, "{body}:");
                    let _ = writeln!(
                        self.out,
                        "  {rv} = call {row_lty} @__slime_col{}_read_at(ptr {cptr}, i32 {idx})",
                        etid.0
                    );
                    let _ = writeln!(self.out, "  store {row_lty} {rv}, ptr {row_buf}");
                    self.emit_table_drops(&row_buf, &elem_ty);
                    let _ = writeln!(self.out, "  br label %{latch}\n{latch}:");
                    let _ = writeln!(self.out, "  {next} = add i32 {idx}, 1");
                    let _ = writeln!(self.out, "  br label %{check}\n{done}:");
                }
                let _ = writeln!(self.out, "  store i32 0, ptr {len_p}{}", self.tbaa.hdr_suffix());
            }
            Statement::ColumnsPush { columns, value, .. } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsPush expects Columns"));
                };
                let (v, vty) = self.eval_operand(value)?;
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_col{}_push(ptr {cptr}, {} {v})",
                    etid.0,
                    llvm_type(self.m, &vty)
                );
            }
            Statement::ColumnsSetAt {
                columns,
                index,
                value,
                ..
            } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsSetAt expects Columns"));
                };
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let (idx, _) = self.eval_operand(index)?;
                let (v, vty) = self.eval_operand(value)?;
                self.emit_columns_bounds_check(&cptr, &idx);
                if self.m.type_needs_drop(&elem_ty) {
                    let row_lty = llvm_type(self.m, &elem_ty);
                    let old = self.next_tmp();
                    let row_buf = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {row_buf} = alloca {row_lty}");
                    let _ = writeln!(
                        self.out,
                        "  {old} = call {row_lty} @__slime_col{}_read_at(ptr {cptr}, i32 {idx})",
                        etid.0
                    );
                    let _ = writeln!(self.out, "  store {row_lty} {old}, ptr {row_buf}");
                    self.emit_table_drops(&row_buf, &elem_ty);
                }
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_col{}_write_at(ptr {cptr}, i32 {idx}, {} {v})",
                    etid.0,
                    llvm_type(self.m, &vty)
                );
            }
            Statement::ColumnsPop { columns, dst, .. } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsPop expects Columns"));
                };
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let row_lty = llvm_type(self.m, &elem_ty);
                let len_p = self.next_tmp();
                let len = self.next_tmp();
                let empty = self.next_tmp();
                let bad = self.next_lbl("col_pop_oob");
                let ok = self.next_lbl("col_pop_ok");
                let _ = writeln!(self.out, "  {len_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {len} = load i32, ptr {len_p}{}", self.tbaa.hdr_suffix());
                let _ = writeln!(self.out, "  {empty} = icmp eq i32 {len}, 0");
                let _ = writeln!(self.out, "  br i1 {empty}, label %{bad}, label %{ok}{}", self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{bad}:");
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, "0", "0", "", "columns pop");
                } else {
                    self.emit_trap(TrapCode::OutOfBounds);
                }
                let _ = writeln!(self.out, "{ok}:");
                let nlen = self.next_tmp();
                let res = self.next_tmp();
                let _ = writeln!(self.out, "  {nlen} = sub i32 {len}, 1");
                let _ = writeln!(self.out, "  store i32 {nlen}, ptr {len_p}{}", self.tbaa.hdr_suffix());
                let _ = writeln!(self.out, "  {res} = call {row_lty} @__slime_col{}_read_at(ptr {cptr}, i32 {nlen})", etid.0);
                if let Some(d) = dst {
                    let (dp, dt) = self.emit_place_ptr(d)?;
                    self.store_place(d, &dp, &dt, &res);
                } else if self.m.type_needs_drop(&elem_ty) {
                    let row_buf = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {row_buf} = alloca {row_lty}");
                    let _ = writeln!(self.out, "  store {row_lty} {res}, ptr {row_buf}");
                    self.emit_table_drops(&row_buf, &elem_ty);
                }
            }
            Statement::ColumnsRemove {
                columns,
                index,
                dst,
                ..
            }
            | Statement::ColumnsSwapRemove {
                columns,
                index,
                dst,
                ..
            } => {
                let is_swap = matches!(stmt, Statement::ColumnsSwapRemove { .. });
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsRemove expects Columns"));
                };
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let row_lty = llvm_type(self.m, &elem_ty);
                let (idx, _) = self.eval_operand(index)?;
                let helper = if is_swap { "swap_remove" } else { "remove" };
                self.emit_set_site_id(TrapCode::OutOfBounds, TrapOperandKind::Bounds, "", "columns remove");
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {res} = call {row_lty} @__slime_col{}_{helper}(ptr {cptr}, i32 {idx})",
                    etid.0
                );
                if let Some(d) = dst {
                    let (dp, dt) = self.emit_place_ptr(d)?;
                    self.store_place(d, &dp, &dt, &res);
                } else if self.m.type_needs_drop(&elem_ty) {
                    let row_buf = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {row_buf} = alloca {row_lty}");
                    let _ = writeln!(self.out, "  store {row_lty} {res}, ptr {row_buf}");
                    self.emit_table_drops(&row_buf, &elem_ty);
                }
            }
            Statement::ColumnsRetainMut {
                columns,
                callback,
                extra_args,
                ..
            } => {
                let mut pending = std::mem::take(self.pending_retain_fns);
                let res = columns::emit_columns_retain_mut(
                    self,
                    columns,
                    callback,
                    extra_args,
                    &mut pending,
                );
                *self.pending_retain_fns = pending;
                res?;
            }
            Statement::ColumnsWithAt {
                columns,
                index,
                mutable,
                callback,
                extra_args,
                dst,
                ..
            } => {
                columns::emit_columns_with_at(
                    self,
                    columns,
                    index,
                    *mutable,
                    callback,
                    extra_args,
                    dst.as_ref(),
                )?;
            }
            Statement::Swap { a, b, .. } => {
                let (pa, ta) = self.emit_place_ptr(a)?;
                let (pb, _) = self.emit_place_ptr(b)?;
                let lty = llvm_type(self.m, &ta);
                let va = self.next_tmp();
                let vb = self.next_tmp();
                let _ = writeln!(self.out, "  {va} = load {lty}, ptr {pa}");
                let _ = writeln!(self.out, "  {vb} = load {lty}, ptr {pb}");
                let _ = writeln!(self.out, "  store {lty} {vb}, ptr {pa}");
                let _ = writeln!(self.out, "  store {lty} {va}, ptr {pb}");
            }
            Statement::TablePairMut {
                table,
                handle_a,
                handle_b,
                callback,
                extra_args,
                ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TablePairMut expects Table"));
                };
                let cb = &self.m.functions[callback.index()];
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let row_lty = llvm_type(self.m, &elem_ty);
                let (ha, _) = self.eval_operand(handle_a)?;
                let (hb, _) = self.eval_operand(handle_b)?;
                self.emit_set_site_id(TrapCode::StaleHandle, TrapOperandKind::Generation, "", "table pair_mut");
                let da = self.next_tmp();
                let db = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                    da, tptr, ha
                );
                let _ = writeln!(
                    self.out,
                    "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                    db, tptr, hb
                );
                let same = self.next_tmp();
                let _ = writeln!(self.out, "  {} = icmp eq i32 {}, {}", same, da, db);
                let bad = self.next_lbl("alias_bad");
                let ok = self.next_lbl("alias_ok");
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", same, bad, ok);
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let tid = self.next_tmp();
                    let slot = self.next_tmp();
                    let _ = writeln!(self.out, "  {tid} = extractvalue %slime.Handle {ha}, 0");
                    let _ = writeln!(self.out, "  {slot} = extractvalue %slime.Handle {ha}, 1");
                    let v0 = self.as_i64_operand(&tid, "i32", false);
                    let v1 = self.as_i64_operand(&slot, "i32", false);
                    self.emit_trap_ops(TrapCode::AliasedPairMut, TrapOperandKind::AliasedPairMut, &v0, &v1, "", "table pair_mut");
                } else {
                    self.emit_trap(TrapCode::AliasedPairMut);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let mut extra_vals = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    let (v, t) = self.eval_operand(ea)?;
                    extra_vals.push(format!("{} {}", llvm_type(self.m, &t), v));
                }
                let va = self.next_tmp();
                let vb = self.next_tmp();
                let ba = self.next_tmp();
                let bb = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})",
                    va, row_lty, etid.0, tptr, da
                );
                let _ = writeln!(
                    self.out,
                    "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})",
                    vb, row_lty, etid.0, tptr, db
                );
                let _ = writeln!(self.scratch, "  {} = alloca {}", ba, row_lty);
                let _ = writeln!(self.scratch, "  {} = alloca {}", bb, row_lty);
                let _ = writeln!(self.out, "  store {} {}, ptr {}", row_lty, va, ba);
                let _ = writeln!(self.out, "  store {} {}, ptr {}", row_lty, vb, bb);
                let mut call_args = vec![format!("ptr {}", ba), format!("ptr {}", bb)];
                call_args.extend(extra_vals);
                let _ = writeln!(
                    self.out,
                    "  call void @{}({})",
                    cb.name,
                    call_args.join(", ")
                );
                let ua = self.next_tmp();
                let ub = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load {}, ptr {}", ua, row_lty, ba);
                let _ = writeln!(self.out, "  {} = load {}, ptr {}", ub, row_lty, bb);
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})",
                    etid.0, tptr, da, row_lty, ua
                );
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})",
                    etid.0, tptr, db, row_lty, ub
                );
            }
            Statement::TableForEachPairMut {
                table,
                callback,
                extra_args,
                ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableForEachPairMut expects Table"));
                };
                let cb = &self.m.functions[callback.index()];
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let row_lty = llvm_type(self.m, &elem_ty);
                let mut extra_vals = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    let (v, t) = self.eval_operand(ea)?;
                    extra_vals.push(format!("{} {}", llvm_type(self.m, &t), v));
                }
                let len_p = self.next_tmp();
                let len = self.next_tmp();
                let ip = self.next_tmp();
                let jp = self.next_tmp();
                let ba = self.next_tmp();
                let bb = self.next_tmp();
                let _ = writeln!(self.out, "  {} = getelementptr %slime.Table, ptr {}, i32 0, i32 1", len_p, tptr);
                let _ = writeln!(self.out, "  {} = load i32, ptr {}{}", len, len_p, self.tbaa.hdr_suffix());
                let _ = writeln!(self.scratch, "  {} = alloca i32", ip);
                let _ = writeln!(self.scratch, "  {} = alloca i32", jp);
                let _ = writeln!(self.scratch, "  {} = alloca {}", ba, row_lty);
                let _ = writeln!(self.scratch, "  {} = alloca {}", bb, row_lty);
                let _ = writeln!(self.out, "  store i32 0, ptr {}", ip);

                let lo_h = self.next_lbl("fp_oh");
                let lo_b = self.next_lbl("fp_ob");
                let li_h = self.next_lbl("fp_ih");
                let li_b = self.next_lbl("fp_ib");
                let lo_n = self.next_lbl("fp_on");
                let l_done = self.next_lbl("fp_done");

                let _ = writeln!(self.out, "  br label %{}", lo_h);
                let _ = writeln!(self.out, "{}:", lo_h);
                let iv = self.next_tmp();
                let oc = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load i32, ptr {}", iv, ip);
                let _ = writeln!(self.out, "  {} = icmp ult i32 {}, {}", oc, iv, len);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", oc, lo_b, l_done);

                let _ = writeln!(self.out, "{}:", lo_b);
                let j0 = self.next_tmp();
                let _ = writeln!(self.out, "  {} = add i32 {}, 1", j0, iv);
                let _ = writeln!(self.out, "  store i32 {}, ptr {}", j0, jp);
                let _ = writeln!(self.out, "  br label %{}", li_h);

                let _ = writeln!(self.out, "{}:", li_h);
                let jv = self.next_tmp();
                let ic = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load i32, ptr {}", jv, jp);
                let _ = writeln!(self.out, "  {} = icmp ult i32 {}, {}", ic, jv, len);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", ic, li_b, lo_n);

                let _ = writeln!(self.out, "{}:", li_b);
                let va = self.next_tmp();
                let vb = self.next_tmp();
                let _ = writeln!(self.out, "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})", va, row_lty, etid.0, tptr, iv);
                let _ = writeln!(self.out, "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})", vb, row_lty, etid.0, tptr, jv);
                let _ = writeln!(self.out, "  store {} {}, ptr {}", row_lty, va, ba);
                let _ = writeln!(self.out, "  store {} {}, ptr {}", row_lty, vb, bb);
                let mut call_args = vec![format!("ptr {}", ba), format!("ptr {}", bb)];
                call_args.extend(extra_vals);
                let _ = writeln!(self.out, "  call void @{}({})", cb.name, call_args.join(", "));
                let ua = self.next_tmp();
                let ub = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load {}, ptr {}", ua, row_lty, ba);
                let _ = writeln!(self.out, "  {} = load {}, ptr {}", ub, row_lty, bb);
                let _ = writeln!(self.out, "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})", etid.0, tptr, iv, row_lty, ua);
                let _ = writeln!(self.out, "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})", etid.0, tptr, jv, row_lty, ub);
                let nj = self.next_tmp();
                let _ = writeln!(self.out, "  {} = add i32 {}, 1", nj, jv);
                let _ = writeln!(self.out, "  store i32 {}, ptr {}", nj, jp);
                let _ = writeln!(self.out, "  br label %{}", li_h);

                let _ = writeln!(self.out, "{}:", lo_n);
                let ni = self.next_tmp();
                let _ = writeln!(self.out, "  {} = add i32 {}, 1", ni, iv);
                let _ = writeln!(self.out, "  store i32 {}, ptr {}", ni, ip);
                let _ = writeln!(self.out, "  br label %{}", lo_h);

                let _ = writeln!(self.out, "{}:", l_done);
            }
            Statement::CapabilityCall { cap, method, args, dst, span, .. } => {
                if self.opts.target == Target::Native {
                    let emits_record = cap == "Db"
                        && (matches!(
                            method.as_str(),
                            "open"
                                | "dbconn_prepare"
                                | "dbconn_begin_tx"
                                | "dbconn_set_busy_deadline"
                                | "dbconn_schema_version"
                                | "dbconn_close"
                                | "dbstmt_query"
                                | "dbstmt_exec"
                                | "dbstmt_finalize"
                                | "dbtx_commit"
                                | "dbtx_rollback"
                        ) || (self.fault_inject && method == "barrier"));
                    let site = emits_record && self.begin_db_site(*span);
                    let emitted = self.emit_native_cap_call(cap, method, args, dst.as_ref())?;
                    if site { self.end_db_site(); }
                    if emitted { return Ok(()); }
                }
                // Unresolved capability call traps cleanly with MissingCapability.
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let detail = format!("capability call `{cap}.{method}` failed");
                    self.emit_trap_ops(
                        TrapCode::MissingCapability,
                        TrapOperandKind::None,
                        "0",
                        "0",
                        &detail,
                        &format!("{cap}.{method}"),
                    );
                } else {
                    self.emit_trap(TrapCode::MissingCapability);
                }
            }
            Statement::Print {
                format,
                value,
                newline,
                ..
            } => {
                let nl = if *newline { "true" } else { "false" };
                match format {
                    slime_mir::PrintFormat::Empty => {
                        let _ = writeln!(self.out, "  call void @__slime_print_nl()");
                    }
                    slime_mir::PrintFormat::Str => {
                        let op = value.as_ref().ok_or_else(|| CodegenError::new("missing print str operand"))?;
                        let (slice_val, op_ty) = self.eval_operand(op)?;
                        let header = self.next_tmp();
                        let _ = writeln!(self.out, "  {header} = alloca %slime.Slice, align 8");
                        let slice_ty = match &op_ty {
                            Type::Ref { inner, .. } => {
                                let loaded = self.next_tmp();
                                let _ = writeln!(self.out, "  {loaded} = load %slime.Slice, ptr {slice_val}");
                                let _ = writeln!(self.out, "  store %slime.Slice {loaded}, ptr {header}");
                                inner.as_ref()
                            }
                            _ => {
                                let _ = writeln!(self.out, "  store %slime.Slice {slice_val}, ptr {header}");
                                &op_ty
                            }
                        };
                        let data_ptr = self.next_tmp();
                        let _ = writeln!(self.out, "  {data_ptr} = load ptr, ptr {header}");
                        let len_slot = self.next_tmp();
                        let len_ty = if self.opts.target == Target::Wasm32 { "i32" } else { "i64" };
                        let _ = writeln!(self.out, "  {len_slot} = getelementptr %slime.Slice, ptr {header}, i32 0, i32 1");
                        let raw_len = self.next_tmp();
                        let _ = writeln!(self.out, "  {raw_len} = load {len_ty}, ptr {len_slot}");
                        let len64 = if self.opts.target == Target::Wasm32 {
                            let w = self.next_tmp();
                            let _ = writeln!(self.out, "  {w} = zext i32 {raw_len} to i64");
                            w
                        } else {
                            raw_len
                        };
                        let is_byte_str = self.opts.target == Target::Native
                            && match op {
                                Operand::Copy(p) | Operand::Move(p) => {
                                    self.view_widths.get(p.local.index()).copied().flatten() == Some(8)
                                }
                                _ => false,
                            }
                            && matches!(slice_ty, Type::Slice { elem, .. } if **elem == Type::U32);
                        if is_byte_str {
                            let _ = writeln!(self.out, "  call void @__slime_print_raw(ptr {data_ptr}, i64 {len64})");
                            if *newline {
                                let _ = writeln!(self.out, "  call void @__slime_print_nl()");
                            }
                        } else {
                            let _ = writeln!(
                                self.out,
                                "  call void @__slime_print_u32_bytes(ptr {data_ptr}, i64 {len64}, i1 {nl})"
                            );
                        }
                    }
                    slime_mir::PrintFormat::String => {
                        let op = value.as_ref().ok_or_else(|| CodegenError::new("missing print String operand"))?;
                        let (val, op_ty) = self.eval_operand(op)?;
                        let tbl_ptr = match op_ty {
                            Type::Ref { .. } => val,
                            Type::Table(_) => {
                                let slot = self.next_tmp();
                                let _ = writeln!(self.out, "  {slot} = alloca %slime.Table, align 8");
                                let _ = writeln!(self.out, "  store %slime.Table {val}, ptr {slot}");
                                slot
                            }
                            _ => return Err(CodegenError::new("expected String table for print")),
                        };
                        let data_ptr = self.next_tmp();
                        let _ = writeln!(self.out, "  {data_ptr} = load ptr, ptr {tbl_ptr}");
                        let len_slot = self.next_tmp();
                        let _ = writeln!(self.out, "  {len_slot} = getelementptr %slime.Table, ptr {tbl_ptr}, i32 0, i32 1");
                        let len32 = self.next_tmp();
                        let _ = writeln!(self.out, "  {len32} = load i32, ptr {len_slot}");
                        let len64 = self.next_tmp();
                        let _ = writeln!(self.out, "  {len64} = zext i32 {len32} to i64");
                        if self.opts.target == Target::Native {
                            let _ = writeln!(self.out, "  call void @__slime_print_raw(ptr {data_ptr}, i64 {len64})");
                            if *newline {
                                let _ = writeln!(self.out, "  call void @__slime_print_nl()");
                            }
                        } else {
                            let _ = writeln!(
                                self.out,
                                "  call void @__slime_print_u32_bytes(ptr {data_ptr}, i64 {len64}, i1 {nl})"
                            );
                        }
                    }
                    slime_mir::PrintFormat::Bool => {
                        let op = value.as_ref().ok_or_else(|| CodegenError::new("missing print bool operand"))?;
                        let (val, _) = self.eval_operand(op)?;
                        let _ = writeln!(self.out, "  call void @__slime_print_bool(i1 {val}, i1 {nl})");
                    }
                    slime_mir::PrintFormat::Signed => {
                        let op = value.as_ref().ok_or_else(|| CodegenError::new("missing print signed operand"))?;
                        let (val, op_ty) = self.eval_operand(op)?;
                        let wide = if op_ty == Type::I32 {
                            let w = self.next_tmp();
                            let _ = writeln!(self.out, "  {w} = sext i32 {val} to i64");
                            w
                        } else {
                            val
                        };
                        let _ = writeln!(self.out, "  call void @__slime_print_i64(i64 {wide}, i1 {nl})");
                    }
                    slime_mir::PrintFormat::Unsigned => {
                        let op = value.as_ref().ok_or_else(|| CodegenError::new("missing print unsigned operand"))?;
                        let (val, op_ty) = self.eval_operand(op)?;
                        let wide = if op_ty == Type::U32 {
                            let w = self.next_tmp();
                            let _ = writeln!(self.out, "  {w} = zext i32 {val} to i64");
                            w
                        } else {
                            val
                        };
                        let _ = writeln!(self.out, "  call void @__slime_print_u64(i64 {wide}, i1 {nl})");
                    }
                }
            }
            Statement::Drop { place, .. } => {
                let (ptr, ty) = self.emit_place_ptr(place)?;
                match ty {
                    _ if self.m.type_needs_drop(&ty) => {
                        self.emit_table_drops(&ptr, &ty);
                    }
                    Type::Ref { .. }
                        if place.is_plain_local() && self.alloc_locals[place.local.index()] =>
                    {
                        let p = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = load ptr, ptr {}", p, ptr);
                        let _ = writeln!(self.out, "  call void @__slime_free(ptr {})", p);
                        let _ = writeln!(self.out, "  store ptr null, ptr {}", ptr);
                        self.alloc_locals[place.local.index()] = false;
                    }
                    _ => {}
                }
            }
            Statement::Assert { cond, code, .. } => {
                let (c, _) = self.eval_operand(cond)?;
                let bad = self.next_lbl("assert_fail");
                let ok = self.next_lbl("assert_ok");
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", c, ok, bad);
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite && *code == TrapCode::Panic {
                    let status = self.cur_block
                        .and_then(|bb| self.f.blocks.get(bb as usize))
                        .and_then(|blk| slime_mir::trap::task_status_for_assert(self.m, self.f, blk, self.cur_stmt));
                    if let Some(op) = status {
                        let (value, _) = self.eval_operand(&op)?;
                        let child = self.as_i64_operand(&value, "i32", false);
                        self.emit_trap_ops(*code, TrapOperandKind::TaskFailure, &child, "0", "", "");
                    } else {
                        self.emit_trap(*code);
                    }
                } else if self.opts.trap_mode == TrapMode::TrapSite && *code == TrapCode::InvalidRefinement {
                    let refined = self
                        .cur_block
                        .and_then(|bb| self.f.blocks.iter().find(|b| b.id.0 == bb))
                        .and_then(|blk| refinement_operand_for_assert(self.f, blk, self.cur_stmt, cond));
                    if let Some((op, ty)) = refined {
                        let (rv, _) = self.eval_operand(&op)?;
                        let (kind, lty, signed) = match ty {
                            Type::I32 => (TrapOperandKind::RefinementI64, "i32", true),
                            Type::I64 => (TrapOperandKind::RefinementI64, "i64", true),
                            Type::U32 => (TrapOperandKind::RefinementU64, "i32", false),
                            Type::U64 => (TrapOperandKind::RefinementU64, "i64", false),
                            Type::F32 => (TrapOperandKind::RefinementF32, "float", false),
                            Type::F64 => (TrapOperandKind::RefinementF64, "double", false),
                            _ => (TrapOperandKind::None, "i64", false),
                        };
                        if kind != TrapOperandKind::None {
                            let v0 = self.as_i64_operand(&rv, lty, signed);
                            let detail = self
                                .m
                                .assertion_messages
                                .get(&self.cur_span)
                                .cloned()
                                .unwrap_or_default();
                            self.emit_trap_ops(*code, kind, &v0, "0", &detail, "");
                        } else {
                            self.emit_trap(*code);
                        }
                    } else {
                        self.emit_trap(*code);
                    }
                } else {
                    self.emit_trap(*code);
                }
                let _ = writeln!(self.out, "{}:", ok);
            }
            Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
        }
        Ok(())
    }

    fn emit_table_bounds_check(&mut self, tptr: &str, idx: &str) {
        let len_p = self.next_tmp();
        let len = self.next_tmp();
        let oob = self.next_tmp();
        let _ = writeln!(
            self.out,
            "  {} = getelementptr %slime.Table, ptr {}, i32 0, i32 1",
            len_p, tptr
        );
        let _ = writeln!(self.out, "  {} = load i32, ptr {}{}", len, len_p, self.tbaa.hdr_suffix());
        let _ = writeln!(self.out, "  {} = icmp uge i32 {}, {}", oob, idx, len);
        let bad = self.next_lbl("tbl_oob");
        let ok = self.next_lbl("tbl_ok");
        let _ = writeln!(
            self.out,
            "  br i1 {}, label %{}, label %{}{}",
            oob, bad, ok, self.tbaa.cold_trap_true()
        );
        let _ = writeln!(self.out, "{}:", bad);
        if self.opts.trap_mode == TrapMode::TrapSite {
            let v0 = self.as_i64_operand(idx, "i32", false);
            let v1 = self.as_i64_operand(&len, "i32", false);
            self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &v0, &v1, "", "");
        } else {
            self.emit_trap(TrapCode::OutOfBounds);
        }
        let _ = writeln!(self.out, "{}:", ok);
    }

    fn emit_columns_bounds_check(&mut self, cptr: &str, idx: &str) {
        let len_p = self.next_tmp();
        let len = self.next_tmp();
        let oob = self.next_tmp();
        let _ = writeln!(self.out, "  {len_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
        let _ = writeln!(self.out, "  {len} = load i32, ptr {len_p}{}", self.tbaa.hdr_suffix());
        let _ = writeln!(self.out, "  {oob} = icmp uge i32 {idx}, {len}");
        let bad = self.next_lbl("col_oob");
        let ok = self.next_lbl("col_ok");
        let _ = writeln!(
            self.out,
            "  br i1 {oob}, label %{bad}, label %{ok}{}",
            self.tbaa.cold_trap_true()
        );
        let _ = writeln!(self.out, "{bad}:");
        if self.opts.trap_mode == TrapMode::TrapSite {
            let v0 = self.as_i64_operand(idx, "i32", false);
            let v1 = self.as_i64_operand(&len, "i32", false);
            self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &v0, &v1, "", "");
        } else {
            self.emit_trap(TrapCode::OutOfBounds);
        }
        let _ = writeln!(self.out, "{ok}:");
    }

    fn emit_rvalue(&mut self, rv: &Rvalue, _dst_ty: &Type) -> Result<String, CodegenError> {
        match rv {
            Rvalue::Use(op) => Ok(self.eval_operand(op)?.0),
            Rvalue::Borrow { place, mutable } => {
                let access = if *mutable { view::Access::BorrowMut } else { view::Access::Read };
                Ok(self.place_address(place, access)?.0)
            }
            Rvalue::BinaryOp { op, lhs, rhs } => {
                let (l, lt) = self.eval_operand(lhs)?;
                let (r, _rt) = self.eval_operand(rhs)?;
                self.emit_binop(*op, &lt, &l, &r)
            }
            Rvalue::UnaryOp { op, operand } => {
                let (v, t) = self.eval_operand(operand)?;
                self.emit_unop(*op, &t, &v)
            }
            Rvalue::Cast { kind, operand } => {
                if is_aarch64_native(self.opts)
                    && matches!(kind, CastKind::F32ToI32Checked | CastKind::F64ToI64Checked)
                {
                    if let Some((base_op, lo_s, hi_s, fty, ity)) =
                        self.try_pow2_mul_range(operand, *kind == CastKind::F32ToI32Checked)
                    {
                        let (base_v, _) = self.eval_operand(&base_op)?;
                        let (v, _) = self.eval_operand(operand)?;
                        let out = self.next_tmp();
                        let ge_lo = self.next_tmp();
                        let lt_hi = self.next_tmp();
                        let valid = self.next_tmp();
                        let bl = self.next_lbl("f2i_bad");
                        let ok = self.next_lbl("f2i_ok");
                        let _ = writeln!(self.out, "  {ge_lo} = fcmp oge {fty} {base_v}, {lo_s}");
                        let _ = writeln!(self.out, "  {lt_hi} = fcmp olt {fty} {base_v}, {hi_s}");
                        let _ = writeln!(self.out, "  {valid} = and i1 {ge_lo}, {lt_hi}");
                        let _ = writeln!(
                            self.out,
                            "  {out} = call {ity} @llvm.fptosi.sat.{ity}.{fty}({fty} {v})"
                        );
                        let _ = writeln!(
                            self.out,
                            "  br i1 {valid}, label %{ok}, label %{bl}{}",
                            self.tbaa.cold_trap_false()
                        );
                        let _ = writeln!(self.out, "{bl}:");
                        if self.opts.trap_mode == TrapMode::TrapSite {
                            let v0 = self.as_i64_operand(&v, fty, false);
                            let kind = if fty == "float" {
                                TrapOperandKind::CastF32
                            } else {
                                TrapOperandKind::CastF64
                            };
                            self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, "0", "", "");
                        } else {
                            self.emit_trap(TrapCode::IntegerOverflow);
                        }
                        let _ = writeln!(self.out, "{ok}:");
                        return Ok(out);
                    }
                }
                let (v, _t) = self.eval_operand(operand)?;
                self.emit_cast(*kind, &v)
            }
            Rvalue::Aggregate { kind, operands } => {
                let mut vals = Vec::with_capacity(operands.len());
                for op in operands {
                    vals.push(self.eval_operand(op)?);
                }
                match kind {
                    AggregateKind::Struct(sid) => {
                        let sty = format!("%struct.S{}", sid.0);
                        let mut acc = "undef".to_string();
                        for (i, (v, vt)) in vals.iter().enumerate() {
                            let width = field_width(self.m, *sid, i, self.opts.target);
                            let lty = storage_type(self.m, vt, width);
                            let v = width.map_or_else(|| v.clone(), |bits| self.convert_storage(v, vt, bits, false));
                            let next = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = insertvalue {} {}, {} {}, {}",
                                next, sty, acc, lty, v, i
                            );
                            acc = next;
                        }
                        Ok(if vals.is_empty() { "zeroinitializer".into() } else { acc })
                    }
                    AggregateKind::Tuple => {
                        let elem_tys: Vec<String> =
                            vals.iter().map(|(_, vt)| llvm_type(self.m, vt)).collect();
                        let tty = format!("{{ {} }}", elem_tys.join(", "));
                        let mut acc = "undef".to_string();
                        for (i, (v, vt)) in vals.iter().enumerate() {
                            let lty = llvm_type(self.m, vt);
                            let next = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = insertvalue {} {}, {} {}, {}",
                                next, tty, acc, lty, v, i
                            );
                            acc = next;
                        }
                        Ok(if vals.is_empty() { "zeroinitializer".into() } else { acc })
                    }
                    AggregateKind::Array(elem_ty) => {
                        let aty = format!("[{} x {}]", vals.len(), llvm_type(self.m, elem_ty));
                        let elty = llvm_type(self.m, elem_ty);
                        let mut acc = "undef".to_string();
                        for (i, (v, _)) in vals.iter().enumerate() {
                            let next = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = insertvalue {} {}, {} {}, {}",
                                next, aty, acc, elty, v, i
                            );
                            acc = next;
                        }
                        Ok(if vals.is_empty() { "zeroinitializer".into() } else { acc })
                    }
                    AggregateKind::Vec2 | AggregateKind::Vec3 | AggregateKind::Vec4 | AggregateKind::Mat4 => {
                        let aty = format!("[{} x float]", vals.len());
                        let mut acc = "undef".to_string();
                        for (i, (v, _)) in vals.iter().enumerate() {
                            let next = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = insertvalue {} {}, float {}, {}",
                                next, aty, acc, v, i
                            );
                            acc = next;
                        }
                        Ok(acc)
                    }
                    AggregateKind::Enum { enum_id, variant } => {
                        let ety = format!("%enum.E{}", enum_id.0);
                        let max_pay = enum_max_payload_bytes(self.m, enum_id.0, self.opts.target);
                        if max_pay == 0 || vals.is_empty() {
                            let res = self.next_tmp();
                            let base = if max_pay == 0 { "undef" } else { "zeroinitializer" };
                            let _ = writeln!(self.out, "  {res} = insertvalue {ety} {base}, i32 {variant}, 0");
                            return Ok(res);
                        }
                        if vals.len() == 1 {
                            let (ref v, ref vt) = vals[0];
                            let words = max_pay.div_ceil(8);
                            let packed = match vt {
                                Type::I64 | Type::U64 => Some(v.clone()),
                                Type::I32 | Type::U32 => {
                                    let t = self.next_tmp();
                                    let _ = writeln!(self.out, "  {t} = zext i32 {v} to i64");
                                    Some(t)
                                }
                                Type::Bool => {
                                    let t = self.next_tmp();
                                    let _ = writeln!(self.out, "  {t} = zext i1 {v} to i64");
                                    Some(t)
                                }
                                Type::F32 => {
                                    let i = self.next_tmp();
                                    let t = self.next_tmp();
                                    let _ = writeln!(self.out, "  {i} = bitcast float {v} to i32");
                                    let _ = writeln!(self.out, "  {t} = zext i32 {i} to i64");
                                    Some(t)
                                }
                                Type::F64 => {
                                    let t = self.next_tmp();
                                    let _ = writeln!(self.out, "  {t} = bitcast double {v} to i64");
                                    Some(t)
                                }
                                Type::Ref { .. } | Type::Func(_) => {
                                    let t = self.next_tmp();
                                    let _ = writeln!(self.out, "  {t} = ptrtoint ptr {v} to i64");
                                    Some(t)
                                }
                                _ => None,
                            };
                            if let Some(word0) = packed {
                                let pty = format!("[{words} x i64]");
                                let pay_base = if words == 1 { "undef" } else { "zeroinitializer" };
                                let pay = self.next_tmp();
                                let e0 = self.next_tmp();
                                let e1 = self.next_tmp();
                                let _ = writeln!(self.out, "  {pay} = insertvalue {pty} {pay_base}, i64 {word0}, 0");
                                let _ = writeln!(self.out, "  {e0} = insertvalue {ety} undef, i32 {variant}, 0");
                                let _ = writeln!(self.out, "  {e1} = insertvalue {ety} {e0}, {pty} {pay}, 1");
                                return Ok(e1);
                            }
                        }
                        let buf = self.next_tmp();
                        let _ = writeln!(self.scratch, "  {} = alloca {}", buf, ety);
                        let _ = writeln!(self.out, "  store {} zeroinitializer, ptr {}", ety, buf);
                        let tag_p = self.next_tmp();
                        let _ = writeln!(
                            self.out,
                            "  {} = getelementptr {}, ptr {}, i32 0, i32 0",
                            tag_p, ety, buf
                        );
                        let _ = writeln!(self.out, "  store i32 {}, ptr {}", variant, tag_p);
                        if max_pay > 0 && !vals.is_empty() {
                            let pay_p = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr {}, ptr {}, i32 0, i32 1",
                                pay_p, ety, buf
                            );
                            let mut off = 0u32;
                            for (v, vt) in &vals {
                                let (sz, al) = llvm_type_size_align(self.m, vt, self.opts.target);
                                if sz == 0 {
                                    continue;
                                }
                                off = align_up(off, al);
                                let fp = self.next_tmp();
                                let _ = writeln!(
                                    self.out,
                                    "  {} = getelementptr i8, ptr {}, i32 {}",
                                    fp, pay_p, off
                                );
                                self.store_value(&fp, vt, v);
                                off += sz;
                            }
                        }
                        let loaded = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = load {}, ptr {}", loaded, ety, buf);
                        Ok(loaded)
                    }
                }
            }
            Rvalue::EnumTag(place) => {
                let (ptr, Type::Enum(eid)) = self.emit_place_ptr(place)? else {
                    return Err(CodegenError::new("EnumTag expects Enum"));
                };
                let n_vars = self.m.enums[eid.index()].variants.len() as u32;
                let tp = self.next_tmp();
                let tv = self.next_tmp();
                let bad_c = self.next_tmp();
                let bad = self.next_lbl("etag_bad");
                let ok = self.next_lbl("etag_ok");
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr %enum.E{}, ptr {}, i32 0, i32 0",
                    tp, eid.0, ptr
                );
                let _ = writeln!(self.out, "  {} = load i32, ptr {}", tv, tp);
                let _ = writeln!(self.out, "  {} = icmp uge i32 {}, {}", bad_c, tv, n_vars);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}{}", bad_c, bad, ok, self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let v0 = self.as_i64_operand(&tv, "i32", false);
                    self.emit_trap_ops(TrapCode::InvalidEnumTag, TrapOperandKind::InvalidEnumTagLt, &v0, &n_vars.to_string(), "", "");
                } else {
                    self.emit_trap(TrapCode::InvalidEnumTag);
                }
                let _ = writeln!(self.out, "{}:", ok);
                Ok(tv)
            }
            Rvalue::StaticBytes(bytes) => {
                let next = self.literals.len();
                let id = self.literals.entry(bytes.clone()).or_insert(next);
                let word = if self.opts.target == Target::Wasm32 { "i32" } else { "i64" };
                let suffix = if self.worker.is_some() { ".worker" } else { "" };
                Ok(format!("{{ ptr @.slime.str.{}.{id}{suffix}, {word} {} }}", self.f.id.0, bytes.len()))
            }
            Rvalue::Subslice { place, start, end, .. } => {
                let mut projection = None;
                let base_ty = place_type(self.m, self.f, place).map_err(CodegenError::new)?.0;
                let mode = if base_ty.is_slice() { view::Access::Read } else { view::Access::Array };
                let (ptr, ty) = self.resolve_place(place, mode, &mut projection)?;
                let projected = projection.is_some();
                let (data, len, elem, descriptor) = match ty {
                    Type::Array(elem, n) => if let Some(path) = projection {
                        let header = self.project_array(path, &ptr, &elem, n, self.place_width(place));
                        (self.view_field(&header, 0, "ptr"), n.to_string(), elem, Some(header))
                    } else { (ptr, n.to_string(), elem, None) },
                    Type::Slice { elem, .. } => {
                        let cache_key = (place.projections.is_empty()
                            || matches!(place.projections.as_slice(), [Projection::Deref]))
                        .then_some(place.local);
                        let (data, len, _) = self.emit_validate_slice(&ptr, &elem, self.view_widths[place.local.index()], cache_key);
                        (data, len, elem, Some(ptr))
                    }
                    _ => return Err(CodegenError::new("subslice requires contiguous storage")),
                };
                let (lo, _) = self.eval_operand(start)?;
                let (hi, _) = self.eval_operand(end)?;
                let reversed = self.next_tmp();
                let past_end = self.next_tmp();
                let ok = self.next_lbl("range_ok");
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let trap_rev = self.next_lbl("range_rev");
                    let chk_end = self.next_lbl("range_chk_end");
                    let trap_end = self.next_lbl("range_end");
                    let _ = writeln!(self.out, "  {reversed} = icmp ugt i64 {lo}, {hi}");
                    let _ = writeln!(self.out, "  br i1 {reversed}, label %{trap_rev}, label %{chk_end}{}", self.tbaa.cold_trap_true());
                    let _ = writeln!(self.out, "{trap_rev}:");
                    self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::SliceRange, &lo, &hi, "", "");
                    let _ = writeln!(self.out, "{chk_end}:");
                    let _ = writeln!(self.out, "  {past_end} = icmp ugt i64 {hi}, {len}");
                    let _ = writeln!(self.out, "  br i1 {past_end}, label %{trap_end}, label %{ok}{}", self.tbaa.cold_trap_true());
                    let _ = writeln!(self.out, "{trap_end}:");
                    self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &hi, &len, "", "");
                } else {
                    let invalid = self.next_tmp();
                    let trap = self.next_lbl("range_bad");
                    let _ = writeln!(self.out, "  {reversed} = icmp ugt i64 {lo}, {hi}");
                    let _ = writeln!(self.out, "  {past_end} = icmp ugt i64 {hi}, {len}");
                    let _ = writeln!(self.out, "  {invalid} = or i1 {reversed}, {past_end}");
                    let _ = writeln!(self.out, "  br i1 {invalid}, label %{trap}, label %{ok}{}\n{trap}:", self.tbaa.cold_trap_true());
                    self.emit_trap(TrapCode::OutOfBounds);
                }
                let _ = writeln!(self.out, "{ok}:");
                let width = self.place_width(place);
                let physical = descriptor.as_deref().filter(|_| projected || self.m.adapted_slice_elements.contains(&elem));
                let base = self.index_address(&elem, width, physical, &data, &lo);
                let count = self.next_tmp();
                let _ = writeln!(self.out, "  {count} = sub i64 {hi}, {lo}");
                let length = if self.opts.target == Target::Wasm32 {
                    let narrow = self.next_tmp();
                    let _ = writeln!(self.out, "  {narrow} = trunc i64 {count} to i32");
                    format!("i32 {narrow}")
                } else {
                    format!("i64 {count}")
                };
                Ok(self.make_view(&elem, width, descriptor.as_deref(), &base, &length))
            }
            Rvalue::Len(place) => {
                let (ptr, ty) = self.emit_place_ptr(place)?;
                match ty {
                    Type::Array(_, n) => Ok(n.to_string()),
                    Type::Table(_) => {
                        let lp = self.next_tmp();
                        let lv = self.next_tmp();
                        let _ = writeln!(
                            self.out,
                            "  {} = getelementptr %slime.Table, ptr {}, i32 0, i32 1",
                            lp, ptr
                        );
                        let _ = writeln!(self.out, "  {} = load i32, ptr {}{}", lv, lp, self.tbaa.hdr_suffix());
                        Ok(lv)
                    }
                    Type::Columns(_) => {
                        let lp = self.next_tmp();
                        let lv = self.next_tmp();
                        let _ = writeln!(self.out, "  {lp} = getelementptr %slime.Columns, ptr {ptr}, i32 0, i32 1");
                        let _ = writeln!(self.out, "  {lv} = load i32, ptr {lp}{}", self.tbaa.hdr_suffix());
                        Ok(lv)
                    }
                    Type::ColumnsView { ref fields, .. } => {
                        let vty = llvm_type(self.m, &ty);
                        let lp = self.next_tmp();
                        let lv = self.next_tmp();
                        let _ = writeln!(self.out, "  {lp} = getelementptr {vty}, ptr {ptr}, i32 0, i32 {}", fields.len());
                        let _ = writeln!(self.out, "  {lv} = load i32, ptr {lp}{}", self.tbaa.hdr_suffix());
                        Ok(lv)
                    }
                    Type::Slice { ref elem, .. } => {
                        let cache_key = (place.projections.is_empty()
                            || matches!(place.projections.as_slice(), [Projection::Deref]))
                        .then_some(place.local);
                        let (_, _, len_i32) = self.emit_validate_slice(&ptr, elem, self.view_widths[place.local.index()], cache_key);
                        Ok(len_i32)
                    }
                    _ => Err(CodegenError::new("Len on unsupported type")),
                }
            }
            Rvalue::ReadGlobal(gid) => {
                let ty = &self.m.globals[gid.index()].ty;
                let lty = llvm_type(self.m, ty);
                let t = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load {}, ptr @global_{}", t, lty, gid.0);
                Ok(t)
            }
            Rvalue::TableNew { table_id, capacity } => {
                let td = &self.m.tables[table_id.index()];
                let (cap, _) = self.eval_operand(capacity)?;
                let t = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call %slime.Table @__slime_tbl{}_new(i32 {}, i32 {})",
                    t, td.elem_type.0, table_id.0, cap
                );
                Ok(t)
            }
            Rvalue::SliceOffset { base, sub } => {
                let (b_ptr, b_ty) = self.emit_place_ptr(base)?;
                let (s_ptr, s_ty) = self.emit_place_ptr(sub)?;
                let resolve = |this: &mut Self, p: &Place, ptr: &str, ty: Type| -> Result<(String, String, Type, Option<String>), CodegenError> {
                    match ty {
                        Type::Array(elem, n) => Ok((ptr.to_owned(), n.to_string(), *elem, None)),
                        Type::Slice { elem, .. } => {
                            let cache_key = (p.projections.is_empty()
                                || matches!(p.projections.as_slice(), [Projection::Deref]))
                            .then_some(p.local);
                            let (data, len, _) = this.emit_validate_slice(ptr, &elem, this.view_widths[p.local.index()], cache_key);
                            Ok((data, len, *elem, Some(ptr.to_owned())))
                        }
                        _ => Err(CodegenError::new("SliceOffset requires slice or array")),
                    }
                };
                let (b_data, b_len, b_elem, b_desc) = resolve(self, base, &b_ptr, b_ty)?;
                let (s_data, s_len, _, _) = resolve(self, sub, &s_ptr, s_ty)?;
                let word = if self.opts.target == Target::Wasm32 { "i32" } else { "i64" };
                let bi_raw = self.next_tmp();
                let si_raw = self.next_tmp();
                let _ = writeln!(self.out, "  {bi_raw} = ptrtoint ptr {b_data} to {word}");
                let _ = writeln!(self.out, "  {si_raw} = ptrtoint ptr {s_data} to {word}");
                let (bi, si) = if self.opts.target == Target::Wasm32 {
                    let bz = self.next_tmp();
                    let sz = self.next_tmp();
                    let _ = writeln!(self.out, "  {bz} = zext i32 {bi_raw} to i64");
                    let _ = writeln!(self.out, "  {sz} = zext i32 {si_raw} to i64");
                    (bz, sz)
                } else {
                    (bi_raw, si_raw)
                };
                let before = self.next_tmp();
                let chk_div = self.next_lbl("soff_div");
                let bad = self.next_lbl("soff_bad");
                let _ = writeln!(self.out, "  {before} = icmp ult i64 {si}, {bi}");
                let _ = writeln!(self.out, "  br i1 {before}, label %{bad}, label %{chk_div}{}", self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{chk_div}:");
                let diff = self.next_tmp();
                let _ = writeln!(self.out, "  {diff} = sub i64 {si}, {bi}");
                let stride_val = if self.m.adapted_slice_elements.contains(&b_elem) {
                    b_desc.as_deref().map(|desc| self.view_field(desc, 2, "i64"))
                } else {
                    None
                };
                let static_step = u64::from(storage_layout(self.m, &b_elem, self.opts.target, self.place_width(base)).0.max(1));
                let off = if stride_val.is_none() && static_step == 1 {
                    diff
                } else {
                    let step_op = stride_val.unwrap_or_else(|| static_step.to_string());
                    let rem = self.next_tmp();
                    let unaligned = self.next_tmp();
                    let chk_rng = self.next_lbl("soff_rng");
                    let _ = writeln!(self.out, "  {rem} = urem i64 {diff}, {step_op}");
                    let _ = writeln!(self.out, "  {unaligned} = icmp ne i64 {rem}, 0");
                    let _ = writeln!(self.out, "  br i1 {unaligned}, label %{bad}, label %{chk_rng}{}", self.tbaa.cold_trap_true());
                    let _ = writeln!(self.out, "{chk_rng}:");
                    let q = self.next_tmp();
                    let _ = writeln!(self.out, "  {q} = udiv i64 {diff}, {step_op}");
                    q
                };
                let too_long = self.next_tmp();
                let max_off = self.next_tmp();
                let past = self.next_tmp();
                let oob = self.next_tmp();
                let ok = self.next_lbl("soff_ok");
                let _ = writeln!(self.out, "  {too_long} = icmp ugt i64 {s_len}, {b_len}");
                let _ = writeln!(self.out, "  {max_off} = sub i64 {b_len}, {s_len}");
                let _ = writeln!(self.out, "  {past} = icmp ugt i64 {off}, {max_off}");
                let _ = writeln!(self.out, "  {oob} = or i1 {too_long}, {past}");
                let _ = writeln!(self.out, "  br i1 {oob}, label %{bad}, label %{ok}{}\n{bad}:", self.tbaa.cold_trap_true());
                self.emit_trap(TrapCode::OutOfBounds);
                let _ = writeln!(self.out, "{ok}:");
                Ok(off)
            }
            Rvalue::FreezeBuffer { table }
            | Rvalue::BufferView { table, .. } => {
                let (tptr, _) = self.emit_place_ptr(table)?;
                let data = self.next_tmp();
                let lp = self.next_tmp();
                let len = self.next_tmp();
                let _ = writeln!(self.out, "  {data} = load ptr, ptr {tptr}");
                let _ = writeln!(self.out, "  {lp} = getelementptr %slime.Table, ptr {tptr}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {len} = load i32, ptr {lp}");
                let length = if self.opts.target == Target::Native {
                    let wide = self.next_tmp();
                    let _ = writeln!(self.out, "  {wide} = zext i32 {len} to i64");
                    format!("i64 {wide}")
                } else {
                    format!("i32 {len}")
                };
                let Type::Slice { elem, .. } = _dst_ty else {
                    return Err(CodegenError::new("buffer view requires slice destination"));
                };
                Ok(self.make_view(elem, self.place_width(table), None, &data, &length))
            }
            Rvalue::TableLen { table } => {
                let (tptr, _) = self.emit_place_ptr(table)?;
                let lp = self.next_tmp();
                let lv = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr %slime.Table, ptr {}, i32 0, i32 1",
                    lp, tptr
                );
                let _ = writeln!(self.out, "  {} = load i32, ptr {}{}", lv, lp, self.tbaa.hdr_suffix());
                Ok(lv)
            }
            Rvalue::TableContains { table, handle } => {
                let (tptr, _) = self.emit_place_ptr(table)?;
                let (h, _) = self.eval_operand(handle)?;
                let t = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i1 @__slime_tbl_contains(ptr {}, %slime.Handle {})",
                    t, tptr, h
                );
                Ok(t)
            }
            Rvalue::TableInsert { table, value } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableInsert expects Table"));
                };
                let (v, vty) = self.eval_operand(value)?;
                let t = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call %slime.Handle @__slime_tbl{}_insert(ptr {}, {} {})",
                    t,
                    etid.0,
                    tptr,
                    llvm_type(self.m, &vty),
                    v
                );
                Ok(t)
            }
            Rvalue::TableTryInsert {
                table,
                value,
                result_enum,
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableTryInsert expects Table"));
                };
                let (v, vty) = self.eval_operand(value)?;
                let pair = self.next_tmp();
                let ok = self.next_tmp();
                let h = self.next_tmp();
                let ety = format!("%enum.E{}", result_enum.0);
                let buf = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call {{ i1, %slime.Handle }} @__slime_tbl{}_try_insert(ptr {}, {} {})",
                    pair,
                    etid.0,
                    tptr,
                    llvm_type(self.m, &vty),
                    v
                );
                let _ = writeln!(
                    self.out,
                    "  {} = extractvalue {{ i1, %slime.Handle }} {}, 0",
                    ok, pair
                );
                let _ = writeln!(
                    self.out,
                    "  {} = extractvalue {{ i1, %slime.Handle }} {}, 1",
                    h, pair
                );
                let _ = writeln!(self.scratch, "  {} = alloca {}", buf, ety);
                let _ = writeln!(self.out, "  store {} zeroinitializer, ptr {}", ety, buf);
                let l_ok = self.next_lbl("tins_ok");
                let l_err = self.next_lbl("tins_err");
                let l_done = self.next_lbl("tins_done");
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", ok, l_ok, l_err);
                let _ = writeln!(self.out, "{}:", l_ok);
                let tag0 = self.next_tmp();
                let pay0 = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr {}, ptr {}, i32 0, i32 0",
                    tag0, ety, buf
                );
                let _ = writeln!(self.out, "  store i32 0, ptr {}", tag0);
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr {}, ptr {}, i32 0, i32 1",
                    pay0, ety, buf
                );
                let _ = writeln!(self.out, "  store %slime.Handle {}, ptr {}", h, pay0);
                let _ = writeln!(self.out, "  br label %{}", l_done);
                let _ = writeln!(self.out, "{}:", l_err);
                let tag1 = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr {}, ptr {}, i32 0, i32 0",
                    tag1, ety, buf
                );
                let _ = writeln!(self.out, "  store i32 1, ptr {}", tag1);
                let _ = writeln!(self.out, "  br label %{}", l_done);
                let _ = writeln!(self.out, "{}:", l_done);
                let loaded = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load {}, ptr {}", loaded, ety, buf);
                Ok(loaded)
            }
            Rvalue::TableGet { table, handle } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableGet expects Table"));
                };
                let elem_ty = &self.m.table_types[etid.index()].elem_ty;
                let (h, _) = self.eval_operand(handle)?;
                self.emit_set_site_id(TrapCode::StaleHandle, TrapOperandKind::Generation, "", "table get");
                let didx = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                    didx, tptr, h
                );
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})",
                    res,
                    llvm_type(self.m, elem_ty),
                    etid.0,
                    tptr,
                    didx
                );
                Ok(res)
            }
            Rvalue::TableGetMut { table, handle } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableGetMut expects Table"));
                };
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                if matches!(elem_ty, Type::Struct(_)) {
                    return Err(CodegenError::new(
                        "TableGetMut on multi-column SoA struct tables requires TableRetainMut or TablePairMut in v0.1 LLVM emitter",
                    ));
                }
                let (h, _) = self.eval_operand(handle)?;
                self.emit_set_site_id(TrapCode::StaleHandle, TrapOperandKind::Generation, "", "table get_mut");
                let didx = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                    didx, tptr, h
                );
                let cols_p = self.next_tmp();
                let cols = self.next_tmp();
                let cp = self.next_tmp();
                let c0 = self.next_tmp();
                let ep = self.next_tmp();
                let _ = writeln!(self.out, "  {} = getelementptr %slime.Table, ptr {}, i32 0, i32 0", cols_p, tptr);
                let _ = writeln!(self.out, "  {} = load ptr, ptr {}", cols, cols_p);
                let _ = writeln!(self.out, "  {} = getelementptr ptr, ptr {}, i32 0", cp, cols);
                let _ = writeln!(self.out, "  {} = load ptr, ptr {}", c0, cp);
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr {}, ptr {}, i32 {}",
                    ep,
                    llvm_type(self.m, &elem_ty),
                    c0,
                    didx
                );
                Ok(ep)
            }
            Rvalue::TableGetAt { table, dense_index } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableGetAt expects Table"));
                };
                let elem_ty = &self.m.table_types[etid.index()].elem_ty;
                let (idx, _) = self.eval_operand(dense_index)?;
                self.emit_table_bounds_check(&tptr, &idx);
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})",
                    res,
                    llvm_type(self.m, elem_ty),
                    etid.0,
                    tptr,
                    idx
                );
                Ok(res)
            }
            Rvalue::TableHandleAt { table, dense_index } => {
                let (tptr, ty) = self.emit_place_ptr(table)?;
                let (idx, _) = self.eval_operand(dense_index)?;
                let res = self.next_tmp();
                if let Type::Table(id) = ty {
                    if self.m.table_types[id.index()].buffer.is_some() {
                        self.emit_table_bounds_check(&tptr, &idx);
                        let _ = writeln!(self.out, "  {res} = call %slime.Handle @__slime_tbl{}_handle_at(ptr {tptr}, i32 {idx})", id.0);
                        return Ok(res);
                    }
                }
                self.emit_set_site_id(TrapCode::OutOfBounds, TrapOperandKind::Bounds, "", "table handle_at");
                let _ = writeln!(
                    self.out,
                    "  {} = call %slime.Handle @__slime_tbl_handle_at(ptr {}, i32 {})",
                    res, tptr, idx
                );
                Ok(res)
            }
            Rvalue::ColumnsNew { elem_type, capacity } => {
                let (cap, _) = self.eval_operand(capacity)?;
                let t = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {t} = call %slime.Columns @__slime_col{}_new(i32 {cap})",
                    elem_type.0
                );
                Ok(t)
            }
            Rvalue::ColumnsLen { columns } => {
                let (cptr, _) = self.emit_place_ptr(columns)?;
                let lp = self.next_tmp();
                let lv = self.next_tmp();
                let _ = writeln!(self.out, "  {lp} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {lv} = load i32, ptr {lp}{}", self.tbaa.hdr_suffix());
                Ok(lv)
            }
            Rvalue::ColumnsCap { columns } => {
                let (cptr, _) = self.emit_place_ptr(columns)?;
                let cp = self.next_tmp();
                let cv = self.next_tmp();
                let _ = writeln!(self.out, "  {cp} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 2");
                let _ = writeln!(self.out, "  {cv} = load i32, ptr {cp}{}", self.tbaa.hdr_suffix());
                Ok(cv)
            }
            Rvalue::ColumnsTryPush {
                columns,
                value,
                result_enum,
            } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsTryPush expects Columns"));
                };
                let (v, vty) = self.eval_operand(value)?;
                let ok = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {ok} = call i1 @__slime_col{}_try_push(ptr {cptr}, {} {v})",
                    etid.0,
                    llvm_type(self.m, &vty)
                );
                let ety = format!("%enum.E{}", result_enum.0);
                let tag = self.next_tmp();
                let e0 = self.next_tmp();
                let _ = writeln!(self.out, "  {tag} = select i1 {ok}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {e0} = insertvalue {ety} zeroinitializer, i32 {tag}, 0");
                Ok(e0)
            }
            Rvalue::ColumnsGetAt { columns, index } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsGetAt expects Columns"));
                };
                let elem_ty = &self.m.table_types[etid.index()].elem_ty;
                let (idx, _) = self.eval_operand(index)?;
                self.emit_columns_bounds_check(&cptr, &idx);
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {res} = call {} @__slime_col{}_read_at(ptr {cptr}, i32 {idx})",
                    llvm_type(self.m, elem_ty),
                    etid.0
                );
                Ok(res)
            }
            Rvalue::ColumnsProject {
                columns,
                fields,
                mutable,
            } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsProject expects Columns"));
                };
                let view_ty = llvm_type(
                    self.m,
                    &Type::ColumnsView {
                        mutable: *mutable,
                        elem_type: etid,
                        fields: fields.clone(),
                    },
                );
                let cols_p = self.next_tmp();
                let cols = self.next_tmp();
                let len_p = self.next_tmp();
                let len = self.next_tmp();
                let _ = writeln!(self.out, "  {cols_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 0");
                let _ = writeln!(self.out, "  {cols} = load ptr, ptr {cols_p}{}", self.tbaa.hdr_suffix());
                let _ = writeln!(self.out, "  {len_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {len} = load i32, ptr {len_p}{}", self.tbaa.hdr_suffix());
                let mut cur = "undef".to_owned();
                for (vi, &fi) in fields.iter().enumerate() {
                    let cp = self.next_tmp();
                    let col = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {cp} = getelementptr ptr, ptr {cols}, i32 {fi}");
                    let _ = writeln!(self.out, "  {col} = load ptr, ptr {cp}{}", self.tbaa.cols_suffix());
                    let _ = writeln!(self.out, "  {next} = insertvalue {view_ty} {cur}, ptr {col}, {vi}");
                    cur = next;
                }
                let out = self.next_tmp();
                let _ = writeln!(self.out, "  {out} = insertvalue {view_ty} {cur}, i32 {len}, {}", fields.len());
                Ok(out)
            }
            Rvalue::ColumnsViewLen { view } => {
                let (vptr, Type::ColumnsView { fields, .. }) = self.emit_place_ptr(view)? else {
                    return Err(CodegenError::new("ColumnsViewLen expects ColumnsView"));
                };
                let vty = llvm_type(
                    self.m,
                    &Type::ColumnsView {
                        mutable: false,
                        elem_type: slime_mir::ElemTypeId(0),
                        fields: fields.clone(),
                    },
                );
                let lp = self.next_tmp();
                let lv = self.next_tmp();
                let _ = writeln!(self.out, "  {lp} = getelementptr {vty}, ptr {vptr}, i32 0, i32 {}", fields.len());
                let _ = writeln!(self.out, "  {lv} = load i32, ptr {lp}{}", self.tbaa.hdr_suffix());
                Ok(lv)
            }
            Rvalue::ColumnsViewField { view, field_pos } => {
                let (vptr, Type::ColumnsView { elem_type, fields, mutable }) = self.emit_place_ptr(view)? else {
                    return Err(CodegenError::new("ColumnsViewField expects ColumnsView"));
                };
                let vty = llvm_type(
                    self.m,
                    &Type::ColumnsView {
                        mutable,
                        elem_type,
                        fields: fields.clone(),
                    },
                );
                let fi = fields[*field_pos as usize] as usize;
                let elem_struct = self.m.table_types[elem_type.index()].elem_ty.clone();
                let col_ty = self.m.soa_columns_for(&elem_struct)[fi].1.clone();
                let width = match elem_struct {
                    Type::Struct(id) => field_width(self.m, id, fi, self.opts.target),
                    _ => None,
                };
                let cp = self.next_tmp();
                let col = self.next_tmp();
                let lp = self.next_tmp();
                let len = self.next_tmp();
                let _ = writeln!(self.out, "  {cp} = getelementptr {vty}, ptr {vptr}, i32 0, i32 {field_pos}");
                let _ = writeln!(self.out, "  {col} = load ptr, ptr {cp}");
                let _ = writeln!(self.out, "  {lp} = getelementptr {vty}, ptr {vptr}, i32 0, i32 {}", fields.len());
                let _ = writeln!(self.out, "  {len} = load i32, ptr {lp}{}", self.tbaa.hdr_suffix());
                let length = if self.opts.target == Target::Native {
                    let wide = self.next_tmp();
                    let _ = writeln!(self.out, "  {wide} = zext i32 {len} to i64");
                    format!("i64 {wide}")
                } else {
                    format!("i32 {len}")
                };
                Ok(self.make_view(&col_ty, width, None, &col, &length))
            }
            Rvalue::TableIntoColumns { table } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableIntoColumns expects Table"));
                };
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {res} = call %slime.Columns @__slime_tbl{}_into_cols(ptr {tptr})",
                    etid.0
                );
                Ok(res)
            }
            Rvalue::ColumnsIntoTable { columns, table_id } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsIntoTable expects Columns"));
                };
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {res} = call %slime.Table @__slime_col{}_into_tbl(ptr {cptr}, i32 {})",
                    etid.0, table_id.0
                );
                Ok(res)
            }
            Rvalue::Alloc { ty, count } => {
                let (c, _) = self.eval_operand(count)?;
                let (sz, _) = llvm_type_size_align(self.m, ty, self.opts.target);
                let c64 = self.next_tmp();
                let pair = self.next_tmp();
                let bytes = self.next_tmp();
                let ovf = self.next_tmp();
                let bad = self.next_lbl("alloc_ovf");
                let ok = self.next_lbl("alloc_ok");
                let p = self.next_tmp();
                let _ = writeln!(self.out, "  {} = zext i32 {} to i64", c64, c);
                let _ = writeln!(
                    self.out,
                    "  {} = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 {}, i64 {})",
                    pair,
                    c64,
                    sz.max(1)
                );
                let _ = writeln!(self.out, "  {} = extractvalue {{ i64, i1 }} {}, 0", bytes, pair);
                let _ = writeln!(self.out, "  {} = extractvalue {{ i64, i1 }} {}, 1", ovf, pair);
                let _ = writeln!(
            self.out,
            "  br i1 {}, label %{}, label %{}{}",
            ovf, bad, ok, self.tbaa.cold_trap_true()
        );
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::OutOfMemory, TrapOperandKind::Oom, &c64, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::OutOfMemory);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let _ = writeln!(self.out, "  {} = call ptr @__slime_alloc(i64 {})", p, bytes);
                Ok(p)
            }
        }
    }

    fn emit_ovf_binop(
        &mut self,
        intrinsic: &str,
        lty: &str,
        l: &str,
        r: &str,
        kind: TrapOperandKind,
        signed: bool,
    ) -> String {
        let pair = self.next_tmp();
        let val = self.next_tmp();
        let ovf = self.next_tmp();
        let bad = self.next_lbl("ovf");
        let ok = self.next_lbl("ok");
        let _ = writeln!(
            self.out,
            "  {} = call {{ {}, i1 }} @{}({} {}, {} {})",
            pair, lty, intrinsic, lty, l, lty, r
        );
        let _ = writeln!(self.out, "  {} = extractvalue {{ {}, i1 }} {}, 0", val, lty, pair);
        let _ = writeln!(self.out, "  {} = extractvalue {{ {}, i1 }} {}, 1", ovf, lty, pair);
        let _ = writeln!(
            self.out,
            "  br i1 {}, label %{}, label %{}{}",
            ovf, bad, ok, self.tbaa.cold_trap_true()
        );
        let _ = writeln!(self.out, "{}:", bad);
        if self.opts.trap_mode == TrapMode::TrapSite {
            let v0 = self.as_i64_operand(l, lty, signed);
            let v1 = self.as_i64_operand(r, lty, signed);
            self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, &v1, "", "");
        } else {
            self.emit_trap(TrapCode::IntegerOverflow);
        }
        let _ = writeln!(self.out, "{}:", ok);
        val
    }

    fn fp_flags(&self) -> &'static str {
        if self.f.is_fast_math { " fast" } else { "" }
    }

    fn emit_binop(&mut self, op: BinOp, lt: &Type, l: &str, r: &str) -> Result<String, CodegenError> {
        let lty = llvm_type(self.m, lt);
        let signed = lt.is_signed_int();
        let out = self.next_tmp();
        Ok(match op {
            BinOp::CheckedAdd => {
                let intr = format!("llvm.{}add.with.overflow.{}", if signed { "s" } else { "u" }, lty);
                let kind = match (signed, lty.as_str()) {
                    (true, "i32") => TrapOperandKind::AddI32,
                    (true, _) => TrapOperandKind::AddI64,
                    (false, "i32") => TrapOperandKind::AddU32,
                    (false, _) => TrapOperandKind::AddU64,
                };
                return Ok(self.emit_ovf_binop(&intr, &lty, l, r, kind, signed));
            }
            BinOp::CheckedSub => {
                let intr = format!("llvm.{}sub.with.overflow.{}", if signed { "s" } else { "u" }, lty);
                let kind = match (signed, lty.as_str()) {
                    (true, "i32") => TrapOperandKind::SubI32,
                    (true, _) => TrapOperandKind::SubI64,
                    (false, "i32") => TrapOperandKind::SubU32,
                    (false, _) => TrapOperandKind::SubU64,
                };
                return Ok(self.emit_ovf_binop(&intr, &lty, l, r, kind, signed));
            }
            BinOp::CheckedMul => {
                let intr = format!("llvm.{}mul.with.overflow.{}", if signed { "s" } else { "u" }, lty);
                let kind = match (signed, lty.as_str()) {
                    (true, "i32") => TrapOperandKind::MulI32,
                    (true, _) => TrapOperandKind::MulI64,
                    (false, "i32") => TrapOperandKind::MulU32,
                    (false, _) => TrapOperandKind::MulU64,
                };
                return Ok(self.emit_ovf_binop(&intr, &lty, l, r, kind, signed));
            }
            BinOp::CheckedDiv | BinOp::CheckedRem => {
                let is_z = self.next_tmp();
                let bad_z = self.next_lbl("div0");
                let nz = self.next_lbl("div_nz");
                let _ = writeln!(self.out, "  {} = icmp eq {} {}, 0", is_z, lty, r);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}{}", is_z, bad_z, nz, self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{}:", bad_z);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let kind = match (op, signed, lty.as_str()) {
                        (BinOp::CheckedDiv, true, "i32") => TrapOperandKind::DivByZeroI32,
                        (BinOp::CheckedDiv, true, _) => TrapOperandKind::DivByZeroI64,
                        (BinOp::CheckedDiv, false, "i32") => TrapOperandKind::DivByZeroU32,
                        (BinOp::CheckedDiv, false, _) => TrapOperandKind::DivByZeroU64,
                        (BinOp::CheckedRem, true, "i32") => TrapOperandKind::RemByZeroI32,
                        (BinOp::CheckedRem, true, _) => TrapOperandKind::RemByZeroI64,
                        (BinOp::CheckedRem, false, "i32") => TrapOperandKind::RemByZeroU32,
                        (_, false, _) => TrapOperandKind::RemByZeroU64,
                        _ => unreachable!(),
                    };
                    let v0 = self.as_i64_operand(l, &lty, signed);
                    self.emit_trap_ops(TrapCode::DivideByZero, kind, &v0, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::DivideByZero);
                }
                let _ = writeln!(self.out, "{}:", nz);
                if signed {
                    let min_v = if *lt == Type::I32 {
                        "-2147483648"
                    } else {
                        "-9223372036854775808"
                    };
                    let is_min = self.next_tmp();
                    let is_m1 = self.next_tmp();
                    let ovf = self.next_tmp();
                    let bad_o = self.next_lbl("div_ovf");
                    let ok = self.next_lbl("div_ok");
                    let _ = writeln!(self.out, "  {} = icmp eq {} {}, {}", is_min, lty, l, min_v);
                    let _ = writeln!(self.out, "  {} = icmp eq {} {}, -1", is_m1, lty, r);
                    let _ = writeln!(self.out, "  {} = and i1 {}, {}", ovf, is_min, is_m1);
                    let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}{}", ovf, bad_o, ok, self.tbaa.cold_trap_true());
                    let _ = writeln!(self.out, "{}:", bad_o);
                    if self.opts.trap_mode == TrapMode::TrapSite {
                        let kind = match (op, lty.as_str()) {
                            (BinOp::CheckedDiv, "i32") => TrapOperandKind::DivOverflowI32,
                            (BinOp::CheckedDiv, _) => TrapOperandKind::DivOverflowI64,
                            (BinOp::CheckedRem, "i32") => TrapOperandKind::RemOverflowI32,
                            (_, _) => TrapOperandKind::RemOverflowI64,
                        };
                        let v0 = self.as_i64_operand(l, &lty, true);
                        let v1 = self.as_i64_operand(r, &lty, true);
                        self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, &v1, "", "");
                    } else {
                        self.emit_trap(TrapCode::IntegerOverflow);
                    }
                    let _ = writeln!(self.out, "{}:", ok);
                }
                let insn = match (op, signed) {
                    (BinOp::CheckedDiv, true) => "sdiv",
                    (BinOp::CheckedDiv, false) => "udiv",
                    (BinOp::CheckedRem, true) => "srem",
                    (BinOp::CheckedRem, false) => "urem",
                    _ => unreachable!(),
                };
                let _ = writeln!(self.out, "  {} = {} {} {}, {}", out, insn, lty, l, r);
                out
            }
            BinOp::WrapAdd => {
                let _ = writeln!(self.out, "  {} = add {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::WrapSub => {
                let _ = writeln!(self.out, "  {} = sub {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::WrapMul => {
                let _ = writeln!(self.out, "  {} = mul {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::SatAdd => {
                let intr = format!("llvm.{}add.sat.{}", if signed { "s" } else { "u" }, lty);
                let _ = writeln!(self.out, "  {} = call {} @{}({} {}, {} {})", out, lty, intr, lty, l, lty, r);
                out
            }
            BinOp::SatSub => {
                let intr = format!("llvm.{}sub.sat.{}", if signed { "s" } else { "u" }, lty);
                let _ = writeln!(self.out, "  {} = call {} @{}({} {}, {} {})", out, lty, intr, lty, l, lty, r);
                out
            }
            BinOp::SatMul => {
                let intr = format!("llvm.{}mul.with.overflow.{}", if signed { "s" } else { "u" }, lty);
                let pair = self.next_tmp();
                let val = self.next_tmp();
                let ovf = self.next_tmp();
                let _ = writeln!(self.out, "  {} = call {{ {}, i1 }} @{}({} {}, {} {})", pair, lty, intr, lty, l, lty, r);
                let _ = writeln!(self.out, "  {} = extractvalue {{ {}, i1 }} {}, 0", val, lty, pair);
                let _ = writeln!(self.out, "  {} = extractvalue {{ {}, i1 }} {}, 1", ovf, lty, pair);
                if signed {
                    let max_v = if *lt == Type::I32 { "2147483647" } else { "9223372036854775807" };
                    let min_v = if *lt == Type::I32 { "-2147483648" } else { "-9223372036854775808" };
                    let xr = self.next_tmp();
                    let neg = self.next_tmp();
                    let sat = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = xor {} {}, {}", xr, lty, l, r);
                    let _ = writeln!(self.out, "  {} = icmp slt {} {}, 0", neg, lty, xr);
                    let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", sat, neg, lty, min_v, lty, max_v);
                    let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", out, ovf, lty, sat, lty, val);
                } else {
                    let _ = writeln!(self.out, "  {} = select i1 {}, {} -1, {} {}", out, ovf, lty, lty, val);
                }
                out
            }
            BinOp::BitAnd => {
                let _ = writeln!(self.out, "  {} = and {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::BitOr => {
                let _ = writeln!(self.out, "  {} = or {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::BitXor => {
                let _ = writeln!(self.out, "  {} = xor {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::Shl | BinOp::Shr => {
                let width = lt.int_bit_width().unwrap_or(32);
                let bad_c = self.next_tmp();
                let bad = self.next_lbl("sh_bad");
                let ok = self.next_lbl("sh_ok");
                let _ = writeln!(self.out, "  {} = icmp uge i32 {}, {}", bad_c, r, width);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}{}", bad_c, bad, ok, self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let kind = if op == BinOp::Shl {
                        TrapOperandKind::ShlOverflow
                    } else {
                        TrapOperandKind::ShrOverflow
                    };
                    let v0 = self.as_i64_operand(r, "i32", false);
                    self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, &width.to_string(), "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let sh_amt = if *lt == Type::I64 || *lt == Type::U64 {
                    let t = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = zext i32 {} to i64", t, r);
                    t
                } else {
                    r.to_string()
                };
                let insn = match (op, signed) {
                    (BinOp::Shl, _) => "shl",
                    (BinOp::Shr, true) => "ashr",
                    (BinOp::Shr, false) => "lshr",
                    _ => unreachable!(),
                };
                let _ = writeln!(self.out, "  {} = {} {} {}, {}", out, insn, lty, l, sh_amt);
                out
            }
            BinOp::FAdd => {
                let ff = self.fp_flags();
                let _ = writeln!(self.out, "  {} = fadd{} {} {}, {}", out, ff, lty, l, r);
                out
            }
            BinOp::FSub => {
                let ff = self.fp_flags();
                let _ = writeln!(self.out, "  {} = fsub{} {} {}, {}", out, ff, lty, l, r);
                out
            }
            BinOp::FMul => {
                let ff = self.fp_flags();
                let _ = writeln!(self.out, "  {} = fmul{} {} {}, {}", out, ff, lty, l, r);
                out
            }
            BinOp::FDiv => {
                let ff = self.fp_flags();
                let _ = writeln!(self.out, "  {} = fdiv{} {} {}, {}", out, ff, lty, l, r);
                out
            }
            BinOp::FAtan2 => {
                let ff = self.fp_flags();
                let symbol = math_symbol(self.opts.target, "atan2", *lt == Type::F32);
                let _ = writeln!(self.out, "  {out} = call{ff} {lty} @{symbol}({lty} {l}, {lty} {r})");
                out
            }
            BinOp::FPow => {
                let ff = self.fp_flags();
                let symbol = math_symbol(self.opts.target, "pow", *lt == Type::F32);
                let _ = writeln!(
                    self.out,
                    "  {out} = call{ff} {lty} @{symbol}({lty} {l}, {lty} {r})"
                );
                out
            }
            BinOp::FRem => {
                let ff = self.fp_flags();
                let q = self.next_tmp();
                let tr = self.next_tmp();
                let p = self.next_tmp();
                let _ = writeln!(self.out, "  {} = fdiv{} {} {}, {}", q, ff, lty, l, r);
                let _ = writeln!(self.out, "  {} = call{} {} @llvm.trunc.{}({} {})", tr, ff, lty, lty, lty, q);
                let _ = writeln!(self.out, "  {} = fmul{} {} {}, {}", p, ff, lty, tr, r);
                let _ = writeln!(self.out, "  {} = fsub{} {} {}, {}", out, ff, lty, l, p);
                out
            }
            BinOp::FMin | BinOp::FMax => {
                let pred = if op == BinOp::FMin { "olt" } else { "ogt" };
                let ity = if *lt == Type::F32 { "i32" } else { "i64" };
                let tie_op = if op == BinOp::FMin { "or" } else { "and" };
                let a_nan = self.next_tmp();
                let b_nan = self.next_tmp();
                let cmp = self.next_tmp();
                let eq_v = self.next_tmp();
                let li = self.next_tmp();
                let ri = self.next_tmp();
                let ti = self.next_tmp();
                let tf = self.next_tmp();
                let s1 = self.next_tmp();
                let s_eq = self.next_tmp();
                let s2 = self.next_tmp();
                let _ = writeln!(self.out, "  {} = fcmp uno {} {}, {}", a_nan, lty, l, l);
                let _ = writeln!(self.out, "  {} = fcmp uno {} {}, {}", b_nan, lty, r, r);
                let _ = writeln!(self.out, "  {} = fcmp {} {} {}, {}", cmp, pred, lty, l, r);
                let _ = writeln!(self.out, "  {} = fcmp oeq {} {}, {}", eq_v, lty, l, r);
                let _ = writeln!(self.out, "  {} = bitcast {} {} to {}", li, lty, l, ity);
                let _ = writeln!(self.out, "  {} = bitcast {} {} to {}", ri, lty, r, ity);
                let _ = writeln!(self.out, "  {} = {} {} {}, {}", ti, tie_op, ity, li, ri);
                let _ = writeln!(self.out, "  {} = bitcast {} {} to {}", tf, ity, ti, lty);
                let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", s1, cmp, lty, l, lty, r);
                let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", s_eq, eq_v, lty, tf, lty, s1);
                let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", s2, a_nan, lty, r, lty, s_eq);
                let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", out, b_nan, lty, l, lty, s2);
                out
            }
            BinOp::VecAdd | BinOp::VecSub | BinOp::VecMul | BinOp::VecDiv => {
                let n = lt.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let fop = match op {
                    BinOp::VecAdd => "fadd",
                    BinOp::VecSub => "fsub",
                    BinOp::VecMul => "fmul",
                    BinOp::VecDiv => "fdiv",
                    _ => unreachable!(),
                };
                let mut acc = "undef".to_string();
                for i in 0..n {
                    let a = self.next_tmp();
                    let b = self.next_tmp();
                    let c = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", a, lty, l, i);
                    let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", b, lty, r, i);
                    let _ = writeln!(self.out, "  {} = {}{} float {}, {}", c, fop, self.fp_flags(), a, b);
                    let _ = writeln!(self.out, "  {} = insertvalue {} {}, float {}, {}", next, lty, acc, c, i);
                    acc = next;
                }
                acc
            }
            BinOp::VecScale => {
                let n = lt.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let mut acc = "undef".to_string();
                for i in 0..n {
                    let a = self.next_tmp();
                    let c = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", a, lty, l, i);
                    let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", c, self.fp_flags(), a, r);
                    let _ = writeln!(self.out, "  {} = insertvalue {} {}, float {}, {}", next, lty, acc, c, i);
                    acc = next;
                }
                acc
            }
            BinOp::VecDot => {
                let n = lt.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let mut sum = String::new();
                for i in 0..n {
                    let a = self.next_tmp();
                    let b = self.next_tmp();
                    let p = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", a, lty, l, i);
                    let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", b, lty, r, i);
                    let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", p, self.fp_flags(), a, b);
                    if i == 0 {
                        sum = p;
                    } else {
                        let ns = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = fadd{} float {}, {}", ns, self.fp_flags(), sum, p);
                        sum = ns;
                    }
                }
                sum
            }
            BinOp::VecCross => {
                let a = [self.ext_f32(&lty, l, 0), self.ext_f32(&lty, l, 1), self.ext_f32(&lty, l, 2)];
                let b = [self.ext_f32(&lty, r, 0), self.ext_f32(&lty, r, 1), self.ext_f32(&lty, r, 2)];
                let c0 = self.fsub_mul(&a[1], &b[2], &a[2], &b[1]);
                let c1 = self.fsub_mul(&a[2], &b[0], &a[0], &b[2]);
                let c2 = self.fsub_mul(&a[0], &b[1], &a[1], &b[0]);
                let v0 = self.next_tmp();
                let v1 = self.next_tmp();
                let v2 = self.next_tmp();
                let _ = writeln!(self.out, "  {} = insertvalue [3 x float] undef, float {}, 0", v0, c0);
                let _ = writeln!(self.out, "  {} = insertvalue [3 x float] {}, float {}, 1", v1, v0, c1);
                let _ = writeln!(self.out, "  {} = insertvalue [3 x float] {}, float {}, 2", v2, v1, c2);
                v2
            }
            BinOp::MatVecMul => {
                let mut acc = "undef".to_string();
                for row in 0..4 {
                    let mut sum = String::new();
                    for col in 0..4 {
                        let mv = self.ext_f32("[16 x float]", l, col * 4 + row);
                        let vv = self.ext_f32("[4 x float]", r, col);
                        let p = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", p, self.fp_flags(), mv, vv);
                        if col == 0 {
                            sum = p;
                        } else {
                            let ns = self.next_tmp();
                            let _ = writeln!(self.out, "  {} = fadd{} float {}, {}", ns, self.fp_flags(), sum, p);
                            sum = ns;
                        }
                    }
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = insertvalue [4 x float] {}, float {}, {}", next, acc, sum, row);
                    acc = next;
                }
                acc
            }
            BinOp::MatMul => {
                let mut acc = "undef".to_string();
                for col in 0..4 {
                    for row in 0..4 {
                        let mut sum = String::new();
                        for k in 0..4 {
                            let av = self.ext_f32("[16 x float]", l, k * 4 + row);
                            let bv = self.ext_f32("[16 x float]", r, col * 4 + k);
                            let p = self.next_tmp();
                            let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", p, self.fp_flags(), av, bv);
                            if k == 0 {
                                sum = p;
                            } else {
                                let ns = self.next_tmp();
                                let _ = writeln!(self.out, "  {} = fadd{} float {}, {}", ns, self.fp_flags(), sum, p);
                                sum = ns;
                            }
                        }
                        let next = self.next_tmp();
                        let _ = writeln!(
                            self.out,
                            "  {} = insertvalue [16 x float] {}, float {}, {}",
                            next,
                            acc,
                            sum,
                            col * 4 + row
                        );
                        acc = next;
                    }
                }
                acc
            }
            BinOp::Eq | BinOp::Ne => {
                if *lt == Type::Unit {
                    return Ok(if op == BinOp::Eq { "true" } else { "false" }.into());
                }
                if lt.is_float() {
                    let p = if op == BinOp::Eq { "oeq" } else { "une" };
                    let _ = writeln!(self.out, "  {} = fcmp {} {} {}, {}", out, p, lty, l, r);
                    return Ok(out);
                }
                if let Some(n) = lt.vec_len() {
                    let mut acc = if op == BinOp::Eq { "true" } else { "false" }.to_string();
                    for i in 0..n {
                        let a = self.ext_f32(&lty, l, i);
                        let b = self.ext_f32(&lty, r, i);
                        let c = self.next_tmp();
                        let nacc = self.next_tmp();
                        let p = if op == BinOp::Eq { "oeq" } else { "une" };
                        let _ = writeln!(self.out, "  {} = fcmp {} float {}, {}", c, p, a, b);
                        let comb = if op == BinOp::Eq { "and" } else { "or" };
                        let _ = writeln!(self.out, "  {} = {} i1 {}, {}", nacc, comb, acc, c);
                        acc = nacc;
                    }
                    return Ok(acc);
                }
                if matches!(lt, Type::Handle(_)) {
                    let mut acc = if op == BinOp::Eq { "true" } else { "false" }.to_string();
                    for i in 0..3 {
                        let a = self.next_tmp();
                        let b = self.next_tmp();
                        let c = self.next_tmp();
                        let nacc = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = extractvalue %slime.Handle {}, {}", a, l, i);
                        let _ = writeln!(self.out, "  {} = extractvalue %slime.Handle {}, {}", b, r, i);
                        let p = if op == BinOp::Eq { "eq" } else { "ne" };
                        let _ = writeln!(self.out, "  {} = icmp {} i32 {}, {}", c, p, a, b);
                        let comb = if op == BinOp::Eq { "and" } else { "or" };
                        let _ = writeln!(self.out, "  {} = {} i1 {}, {}", nacc, comb, acc, c);
                        acc = nacc;
                    }
                    return Ok(acc);
                }
                let p = if op == BinOp::Eq { "eq" } else { "ne" };
                let _ = writeln!(self.out, "  {} = icmp {} {} {}, {}", out, p, lty, l, r);
                out
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                if lt.is_float() {
                    let p = match op {
                        BinOp::Lt => "olt",
                        BinOp::Le => "ole",
                        BinOp::Gt => "ogt",
                        BinOp::Ge => "oge",
                        _ => unreachable!(),
                    };
                    let _ = writeln!(self.out, "  {} = fcmp {} {} {}, {}", out, p, lty, l, r);
                } else {
                    let p = match (op, signed) {
                        (BinOp::Lt, true) => "slt",
                        (BinOp::Lt, false) => "ult",
                        (BinOp::Le, true) => "sle",
                        (BinOp::Le, false) => "ule",
                        (BinOp::Gt, true) => "sgt",
                        (BinOp::Gt, false) => "ugt",
                        (BinOp::Ge, true) => "sge",
                        (BinOp::Ge, false) => "uge",
                        _ => unreachable!(),
                    };
                    let _ = writeln!(self.out, "  {} = icmp {} {} {}, {}", out, p, lty, l, r);
                }
                out
            }
            BinOp::And => {
                let _ = writeln!(self.out, "  {} = and i1 {}, {}", out, l, r);
                out
            }
            BinOp::Or => {
                let _ = writeln!(self.out, "  {} = or i1 {}, {}", out, l, r);
                out
            }
        })
    }

    fn ext_f32(&mut self, lty: &str, vec: &str, idx: usize) -> String {
        let t = self.next_tmp();
        let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", t, lty, vec, idx);
        t
    }

    fn fsub_mul(&mut self, a: &str, b: &str, c: &str, d: &str) -> String {
        let p1 = self.next_tmp();
        let p2 = self.next_tmp();
        let r = self.next_tmp();
        let ff = self.fp_flags();
        let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", p1, ff, a, b);
        let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", p2, ff, c, d);
        let _ = writeln!(self.out, "  {} = fsub{} float {}, {}", r, ff, p1, p2);
        r
    }

    fn emit_unop(&mut self, op: UnOp, t: &Type, v: &str) -> Result<String, CodegenError> {
        let lty = llvm_type(self.m, t);
        let out = self.next_tmp();
        Ok(match op {
            UnOp::CheckedNeg => {
                let min_v = if *t == Type::I32 {
                    "-2147483648"
                } else {
                    "-9223372036854775808"
                };
                let is_min = self.next_tmp();
                let bad = self.next_lbl("neg_ovf");
                let ok = self.next_lbl("neg_ok");
                let _ = writeln!(self.out, "  {} = icmp eq {} {}, {}", is_min, lty, v, min_v);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}{}", is_min, bad, ok, self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let kind = if *t == Type::I32 {
                        TrapOperandKind::NegOverflowI32
                    } else {
                        TrapOperandKind::NegOverflowI64
                    };
                    let v0 = self.as_i64_operand(v, &lty, true);
                    self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let _ = writeln!(self.out, "  {} = sub {} 0, {}", out, lty, v);
                out
            }
            UnOp::WrapNeg => {
                let _ = writeln!(self.out, "  {} = sub {} 0, {}", out, lty, v);
                out
            }
            UnOp::FSqrt | UnOp::FAbs | UnOp::FFloor | UnOp::FCeil => {
                let name = match op {
                    UnOp::FSqrt => "sqrt",
                    UnOp::FAbs => "fabs",
                    UnOp::FFloor => "floor",
                    _ => "ceil",
                };
                let width = if *t == Type::F32 { "f32" } else { "f64" };
                let _ = writeln!(self.out, "  {out} = call {lty} @llvm.{name}.{width}({lty} {v})");
                if op == UnOp::FSqrt {
                    let bits = self.next_tmp();
                    let abs_bits = self.next_tmp();
                    let is_nan = self.next_tmp();
                    let canon_bits = self.next_tmp();
                    let canon = self.next_tmp();
                    let (ity, abs_mask, inf_bits, canon_val) = if *t == Type::F32 {
                        ("i32", "2147483647", "2139095040", "2143289344")
                    } else {
                        ("i64", "9223372036854775807", "9218868437227405312", "9221120237041090560")
                    };
                    let _ = writeln!(self.out, "  {bits} = bitcast {lty} {out} to {ity}");
                    let _ = writeln!(self.out, "  {abs_bits} = and {ity} {bits}, {abs_mask}");
                    let _ = writeln!(self.out, "  {is_nan} = icmp ugt {ity} {abs_bits}, {inf_bits}");
                    let _ = writeln!(self.out, "  {canon_bits} = select i1 {is_nan}, {ity} {canon_val}, {ity} {bits}");
                    let _ = writeln!(self.out, "  {canon} = bitcast {ity} {canon_bits} to {lty}");
                    canon
                } else {
                    out
                }
            }
            UnOp::FExp | UnOp::FLog | UnOp::FLog2 | UnOp::FTan | UnOp::FSin | UnOp::FCos | UnOp::FRound => {
                let name = match op {
                    UnOp::FSin => "sin",
                    UnOp::FCos => "cos",
                    UnOp::FRound => "round",
                    UnOp::FExp => "exp",
                    UnOp::FLog => "log",
                    UnOp::FLog2 => "log2",
                    _ => "tan",
                };
                let symbol = math_symbol(self.opts.target, name, *t == Type::F32);
                let _ = writeln!(self.out, "  {out} = call {lty} @{symbol}({lty} {v})");
                out
            }
            UnOp::FNeg => {
                let _ = writeln!(self.out, "  {} = fneg{} {} {}", out, self.fp_flags(), lty, v);
                out
            }
            UnOp::Not => {
                let _ = writeln!(self.out, "  {} = xor i1 {}, true", out, v);
                out
            }
            UnOp::CountOnes | UnOp::LeadingZeros | UnOp::TrailingZeros => {
                let (name, extra) = match op {
                    UnOp::CountOnes => ("ctpop", ""),
                    UnOp::LeadingZeros => ("ctlz", ", i1 false"),
                    _ => ("cttz", ", i1 false"),
                };
                let _ = writeln!(self.out, "  {out} = call {lty} @llvm.{name}.{lty}({lty} {v}{extra})");
                out
            }
            UnOp::BitNot => {
                let _ = writeln!(self.out, "  {} = xor {} {}, -1", out, lty, v);
                out
            }
            UnOp::VecNeg => {
                let n = t.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let mut acc = "undef".to_string();
                for i in 0..n {
                    let a = self.ext_f32(&lty, v, i);
                    let neg = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = fneg{} float {}", neg, self.fp_flags(), a);
                    let _ = writeln!(self.out, "  {} = insertvalue {} {}, float {}, {}", next, lty, acc, neg, i);
                    acc = next;
                }
                acc
            }
            UnOp::VecLen => {
                let n = t.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let mut sum = String::new();
                for i in 0..n {
                    let a = self.ext_f32(&lty, v, i);
                    let sq = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", sq, self.fp_flags(), a, a);
                    if i == 0 {
                        sum = sq;
                    } else {
                        let ns = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = fadd{} float {}, {}", ns, self.fp_flags(), sum, sq);
                        sum = ns;
                    }
                }
                let _ = writeln!(self.out, "  {} = call{} float @llvm.sqrt.f32(float {})", out, self.fp_flags(), sum);
                out
            }
            UnOp::VecNormalize => {
                let len = self.emit_unop(UnOp::VecLen, t, v)?;
                let is_z = self.next_tmp();
                let l_z = self.next_lbl("norm_z");
                let l_nz = self.next_lbl("norm_nz");
                let l_done = self.next_lbl("norm_done");
                let _ = writeln!(self.out, "  {} = fcmp oeq float {}, 0.0", is_z, len);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", is_z, l_z, l_nz);
                let _ = writeln!(self.out, "{}:", l_z);
                let _ = writeln!(self.out, "  br label %{}", l_done);
                let _ = writeln!(self.out, "{}:", l_nz);
                let n = t.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let mut acc = "undef".to_string();
                for i in 0..n {
                    let a = self.ext_f32(&lty, v, i);
                    let q = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = fdiv{} float {}, {}", q, self.fp_flags(), a, len);
                    let _ = writeln!(self.out, "  {} = insertvalue {} {}, float {}, {}", next, lty, acc, q, i);
                    acc = next;
                }
                let _ = writeln!(self.out, "  br label %{}", l_done);
                let _ = writeln!(self.out, "{}:", l_done);
                let _ = writeln!(self.out, "  {} = phi {} [ zeroinitializer, %{} ], [ {}, %{} ]", out, lty, l_z, acc, l_nz);
                out
            }
        })
    }

    /// Exact IEEE-754 power-of-two scale fold for checked float->signed-int casts:
    /// when `operand` is a local defined in the current block as `x * 2^k` (`k >= 1`,
    /// exact normal power of 2, mantissa 0), `x * 2^k in [-2^B, 2^B)` is bit-identical
    /// to `x in [-2^(B-k), 2^(B-k))` for every float (including NaN, Inf, -0, subnormals).
    fn try_pow2_mul_range(
        &self,
        operand: &Operand,
        is_f32: bool,
    ) -> Option<(Operand, String, String, &'static str, &'static str)> {
        let (Operand::Copy(op_p) | Operand::Move(op_p)) = operand else {
            return None;
        };
        if !op_p.is_plain_local() {
            return None;
        }
        let cur_bb = self.cur_block?;
        let block = self.f.blocks.iter().find(|b| b.id.0 == cur_bb)?;
        let stmts = block.stmts.get(..self.cur_stmt)?;
        let mut mul_idx = None;
        let mut found: Option<(Operand, u32)> = None;
        for (i, s) in stmts.iter().enumerate().rev() {
            if let Statement::Assign { place, rvalue, .. } = s {
                if place.local == op_p.local && place.projections.is_empty() {
                    if let Rvalue::BinaryOp { op: BinOp::FMul, lhs, rhs } = rvalue {
                        let pow2_exp = |o: &Operand| -> Option<u32> {
                            match (is_f32, o) {
                                (true, Operand::Const(ConstValue::F32(c))) => {
                                    let bits = c.to_bits();
                                    let exp = ((bits >> 23) & 0xff) as i32 - 127;
                                    if (bits >> 31) == 0 && (bits & 0x007f_ffff) == 0 && (1..=23).contains(&exp) {
                                        Some(exp as u32)
                                    } else {
                                        None
                                    }
                                }
                                (false, Operand::Const(ConstValue::F64(c))) => {
                                    let bits = c.to_bits();
                                    let exp = ((bits >> 52) & 0x7ff) as i32 - 1023;
                                    if (bits >> 63) == 0 && (bits & 0x000f_ffff_ffff_ffff) == 0 && (1..=52).contains(&exp) {
                                        Some(exp as u32)
                                    } else {
                                        None
                                    }
                                }
                                _ => None,
                            }
                        };
                        if let Some(k) = pow2_exp(rhs) {
                            found = Some((lhs.clone(), k));
                        } else if let Some(k) = pow2_exp(lhs) {
                            found = Some((rhs.clone(), k));
                        }
                    }
                    mul_idx = Some(i);
                    break;
                }
            }
        }
        let (base_op, k) = found?;
        let base_local = match &base_op {
            Operand::Copy(p) | Operand::Move(p) => p.local,
            _ => return None,
        };
        let mi = mul_idx?;
        for s in &stmts[mi + 1..] {
            match s {
                Statement::Assign { place, rvalue, .. } => {
                    if place.local == base_local {
                        return None;
                    }
                    if matches!(rvalue, Rvalue::Borrow { place: bp, mutable: true } if bp.local == base_local) {
                        return None;
                    }
                }
                Statement::Drop { place, .. } if place.local == base_local => return None,
                _ => {}
            }
        }
        if is_f32 {
            let bound = (1u64 << (31 - k)) as f32;
            Some((base_op, fmt_f32(-bound), fmt_f32(bound), "float", "i32"))
        } else {
            let bound = (1u64 << (63 - k)) as f64;
            Some((base_op, fmt_f64(-bound), fmt_f64(bound), "double", "i64"))
        }
    }

    fn emit_cast(&mut self, kind: CastKind, v: &str) -> Result<String, CodegenError> {
        let out = self.next_tmp();
        Ok(match kind {
            CastKind::I32ToI64 => {
                let _ = writeln!(self.out, "  {} = sext i32 {} to i64", out, v);
                out
            }
            CastKind::I64ToI32Trunc => {
                let _ = writeln!(self.out, "  {} = trunc i64 {} to i32", out, v);
                out
            }
            CastKind::I64ToI32Checked => {
                let lo = self.next_tmp();
                let hi = self.next_tmp();
                let bad = self.next_tmp();
                let bl = self.next_lbl("cast_bad");
                let ok = self.next_lbl("cast_ok");
                let _ = writeln!(self.out, "  {} = icmp slt i64 {}, -2147483648", lo, v);
                let _ = writeln!(self.out, "  {} = icmp sgt i64 {}, 2147483647", hi, v);
                let _ = writeln!(self.out, "  {} = or i1 {}, {}", bad, lo, hi);
                let _ = writeln!(
                    self.out,
                    "  br i1 {}, label %{}, label %{}{}",
                    bad, bl, ok, self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{}:", bl);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, v, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let _ = writeln!(self.out, "  {} = trunc i64 {} to i32", out, v);
                out
            }
            CastKind::U32ToU64 | CastKind::U32ToI64 => {
                let _ = writeln!(self.out, "  {} = zext i32 {} to i64", out, v);
                out
            }
            CastKind::U64ToU32Checked => {
                let bad = self.next_tmp();
                let bl = self.next_lbl("cast_bad");
                let ok = self.next_lbl("cast_ok");
                let _ = writeln!(self.out, "  {} = icmp ugt i64 {}, 4294967295", bad, v);
                let _ = writeln!(
                    self.out,
                    "  br i1 {}, label %{}, label %{}{}",
                    bad, bl, ok, self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{}:", bl);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, v, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let _ = writeln!(self.out, "  {} = trunc i64 {} to i32", out, v);
                out
            }
            CastKind::I32ToU32Checked | CastKind::U32ToI32Checked
            | CastKind::I64ToU64Checked | CastKind::U64ToI64Checked => {
                let bits = if matches!(kind, CastKind::I64ToU64Checked | CastKind::U64ToI64Checked) { 64 } else { 32 };
                let bad = self.next_tmp();
                let bl = self.next_lbl("cast_bad");
                let ok = self.next_lbl("cast_ok");
                let _ = writeln!(self.out, "  {} = icmp slt i{bits} {}, 0", bad, v);
                let _ = writeln!(
                    self.out,
                    "  br i1 {}, label %{}, label %{}{}",
                    bad, bl, ok, self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{}:", bl);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let (op_kind, lty, signed) = match kind {
                        CastKind::I32ToU32Checked => (TrapOperandKind::CastI64, "i32", true),
                        CastKind::I64ToU64Checked => (TrapOperandKind::CastI64, "i64", true),
                        CastKind::U32ToI32Checked => (TrapOperandKind::CastU64, "i32", false),
                        _ => (TrapOperandKind::CastU64, "i64", false),
                    };
                    let v0 = self.as_i64_operand(v, lty, signed);
                    self.emit_trap_ops(TrapCode::IntegerOverflow, op_kind, &v0, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                v.to_string()
            }
            CastKind::I32ToU32Wrap | CastKind::U32ToI32Wrap => v.to_string(),
            CastKind::I32ToF32 => {
                let _ = writeln!(self.out, "  {} = sitofp i32 {} to float", out, v);
                out
            }
            CastKind::I32ToF64 => {
                let _ = writeln!(self.out, "  {} = sitofp i32 {} to double", out, v);
                out
            }
            CastKind::I64ToF32 | CastKind::I64ToF64 | CastKind::U64ToF32 | CastKind::U64ToF64 => {
                let op = if matches!(kind, CastKind::I64ToF32 | CastKind::I64ToF64) { "sitofp" } else { "uitofp" };
                let dest = if matches!(kind, CastKind::I64ToF32 | CastKind::U64ToF32) { "float" } else { "double" };
                let _ = writeln!(self.out, "  {out} = {op} i64 {v} to {dest}");
                out
            }
            CastKind::U32ToF32 => {
                let _ = writeln!(self.out, "  {} = uitofp i32 {} to float", out, v);
                out
            }
            CastKind::U32ToF64 => {
                let _ = writeln!(self.out, "  {} = uitofp i32 {} to double", out, v);
                out
            }
            CastKind::F32ToF64 => {
                let _ = writeln!(self.out, "  {} = fpext float {} to double", out, v);
                out
            }
            CastKind::F64ToF32 => {
                let _ = writeln!(self.out, "  {} = fptrunc double {} to float", out, v);
                out
            }
            CastKind::F32ToU32Checked | CastKind::F64ToU32Checked => {
                let ty = if kind == CastKind::F32ToU32Checked { "float" } else { "double" };
                let nonnegative = self.next_tmp();
                let fits = self.next_tmp();
                let valid = self.next_tmp();
                let trap = self.next_lbl("f2u_bad");
                let ok = self.next_lbl("f2u_ok");
                // Ordered comparisons exclude NaN. Branch before fptoui to avoid poison.
                let _ = writeln!(self.out, "  {nonnegative} = fcmp oge {ty} {v}, 0.0");
                let _ = writeln!(self.out, "  {fits} = fcmp olt {ty} {v}, 4294967296.0");
                let _ = writeln!(self.out, "  {valid} = and i1 {nonnegative}, {fits}");
                let _ = writeln!(
                    self.out,
                    "  br i1 {valid}, label %{ok}, label %{trap}{}",
                    self.tbaa.cold_trap_false()
                );
                let _ = writeln!(self.out, "{trap}:");
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let op_kind = if ty == "float" {
                        TrapOperandKind::CastF32
                    } else {
                        TrapOperandKind::CastF64
                    };
                    let v0 = self.as_i64_operand(v, ty, false);
                    self.emit_trap_ops(TrapCode::IntegerOverflow, op_kind, &v0, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{ok}:");
                let _ = writeln!(self.out, "  {out} = fptoui {ty} {v} to i32");
                out
            }
            CastKind::F32ToI32Checked | CastKind::F64ToI64Checked => {
                let (fty, ity, lo, hi) = if kind == CastKind::F32ToI32Checked {
                    ("float", "i32", fmt_f32(-2147483648.0), fmt_f32(2147483648.0))
                } else {
                    ("double", "i64", fmt_f64(-9223372036854775808.0), fmt_f64(9223372036854775808.0))
                };
                let valid = self.next_tmp();
                let bl = self.next_lbl("f2i_bad");
                let ok = self.next_lbl("f2i_ok");
                let x86 = is_x86_64_native(self.opts);
                if x86 {
                    // CVTT returns MIN for invalid inputs. Only the exact lower
                    // bound can legitimately truncate to MIN at these widths.
                    // Ordered equality on that cold path also rejects NaNs.
                    let (vector, intrinsic, min) = if kind == CastKind::F32ToI32Checked {
                        ("<4 x float>", "sse.cvttss2si", i64::from(i32::MIN))
                    } else {
                        ("<2 x double>", "sse2.cvttsd2si64", i64::MIN)
                    };
                    let packed = self.next_tmp();
                    let ordinary = self.next_tmp();
                    let check = self.next_lbl("f2i_min");
                    let _ = writeln!(self.out, "  {packed} = insertelement {vector} poison, {fty} {v}, i32 0");
                    let _ = writeln!(self.out, "  {out} = call {ity} @llvm.x86.{intrinsic}({vector} {packed})");
                    let _ = writeln!(self.out, "  {ordinary} = icmp ne {ity} {out}, {min}");
                    let _ = writeln!(self.out, "  br i1 {ordinary}, label %{ok}, label %{check}{}", self.tbaa.cold_trap_false());
                    let _ = writeln!(self.out, "{check}:");
                    let _ = writeln!(self.out, "  {valid} = fcmp oeq {fty} {v}, {lo}");
                } else {
                    let ge_lo = self.next_tmp();
                    let lt_hi = self.next_tmp();
                    let _ = writeln!(self.out, "  {ge_lo} = fcmp oge {fty} {v}, {lo}");
                    let _ = writeln!(self.out, "  {lt_hi} = fcmp olt {fty} {v}, {hi}");
                    let _ = writeln!(self.out, "  {valid} = and i1 {ge_lo}, {lt_hi}");
                }
                let use_sat = is_aarch64_native(self.opts);
                if use_sat {
                    let _ = writeln!(self.out, "  {out} = call {ity} @llvm.fptosi.sat.{ity}.{fty}({fty} {v})");
                }
                let _ = writeln!(
                    self.out,
                    "  br i1 {valid}, label %{ok}, label %{bl}{}",
                    self.tbaa.cold_trap_false()
                );
                let _ = writeln!(self.out, "{bl}:");
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let op_kind = if fty == "float" {
                        TrapOperandKind::CastF32
                    } else {
                        TrapOperandKind::CastF64
                    };
                    let v0 = self.as_i64_operand(v, fty, false);
                    self.emit_trap_ops(TrapCode::IntegerOverflow, op_kind, &v0, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{ok}:");
                if !use_sat && !x86 {
                    let _ = writeln!(self.out, "  {out} = fptosi {fty} {v} to {ity}");
                }
                out
            }
            CastKind::I64ToU64Wrap | CastKind::U64ToI64Wrap => v.to_string(),
            CastKind::F32ToBits | CastKind::F64ToBits => {
                let (from, to) = if kind == CastKind::F32ToBits { ("float", "i32") } else { ("double", "i64") };
                let _ = writeln!(self.out, "  {out} = bitcast {from} {v} to {to}");
                out
            }
            CastKind::BitsToF32 | CastKind::BitsToF64 => {
                let (from, to) = if kind == CastKind::BitsToF32 { ("i32", "float") } else { ("i64", "double") };
                let _ = writeln!(self.out, "  {out} = bitcast {from} {v} to {to}");
                out
            }
            CastKind::BoolToU32 => {
                let _ = writeln!(self.out, "  {} = zext i1 {} to i32", out, v);
                out
            }
            CastKind::U32ToBool => {
                let _ = writeln!(self.out, "  {} = icmp ne i32 {}, 0", out, v);
                out
            }
        })
    }

    fn emit_term(&mut self, term: &Terminator) -> Result<(), CodegenError> {
        match term {
            Terminator::Goto(b) => {
                let lbl = self.term_block_label(b.0);
                let _ = writeln!(self.out, "  br label %{lbl}");
            }
            Terminator::Branch {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let (c, _) = self.eval_operand(cond)?;
                let then_lbl = self.term_block_label(then_block.0);
                let else_lbl = self.term_block_label(else_block.0);
                let _ = writeln!(
                    self.out,
                    "  br i1 {c}, label %{then_lbl}, label %{else_lbl}"
                );
            }
            Terminator::SwitchInt {
                discr,
                targets,
                otherwise,
                ..
            } => {
                let (v, ty) = self.eval_operand(discr)?;
                let lty = llvm_type(self.m, &ty);
                let oth_lbl = self.term_block_label(otherwise.0);
                let _ = writeln!(
                    self.out,
                    "  switch {lty} {v}, label %{oth_lbl} ["
                );
                for (k, b) in targets {
                    let k_str = match ty {
                        Type::Bool => if *k != 0 { "true" } else { "false" }.to_string(),
                        Type::I32 | Type::U32 => (*k as i32).to_string(),
                        _ => (*k as i64).to_string(),
                    };
                    let t_lbl = self.term_block_label(b.0);
                    let _ = writeln!(self.out, "    {lty} {k_str}, label %{t_lbl}");
                }
                let _ = writeln!(self.out, "  ]");
            }
            Terminator::Call {
                callee,
                args,
                dst,
                next,
                ..
            } => {
                let direct_fid = match callee {
                    Operand::FuncRef(fid) => Some(*fid),
                    _ => None,
                };
                let cleanup = self.worker.and_then(|worker| worker.drops(self.cur_block));
                let mut dispatch = None;
                let (mut callee_str, ret_ty, param_tys): (_, _, Vec<&Type>) = match callee {
                    Operand::FuncRef(fid) => {
                        let target = &self.m.functions[fid.index()];
                        let params = target.param_locals().iter().map(|l| &l.ty).collect();
                        (format!("@{}", target.name), &target.ret_ty, params)
                    }
                    other => {
                        let (v, Type::Func(sid)) = self.eval_operand(other)? else {
                            return Err(CodegenError::new("indirect call expects Func type"));
                        };
                        let sig = &self.m.func_sigs[sid.index()];
                        dispatch = Some(sid);
                        (v, &sig.ret, sig.params.iter().collect())
                    }
                };
                let mut arg_strs = Vec::with_capacity(args.len());
                let mut params = abi::Parameters::new(self.m, self.opts, ret_ty);
                let mut writebacks = Vec::new();
                for (index, (a, ty)) in args.iter().zip(param_tys).enumerate() {
                    if params.stack_slice(self.m, ty) {
                        let ptr = match a {
                            Operand::Copy(p) | Operand::Move(p) if ty.is_slice() => self.emit_place_ptr(p)?.0,
                            _ => self.eval_operand(a)?.0,
                        };
                        arg_strs.push(format!("ptr byval(%slime.Slice) align 8 {ptr}"));
                        continue;
                    }
                    let indirect = abi::indirect(self.m, ty, self.opts);
                    // The callee receives a copy. Reuse the source address
                    // when no storage conversion or move cleanup is required.
                    if let (Some(prefix), Operand::Copy(p) | Operand::Move(p)) = (&indirect, a) {
                        if self.place_width(p).is_none() && !self.m.type_needs_drop(ty) {
                            let (ptr, _) = self.emit_place_ptr(p)?;
                            arg_strs.push(format!("{prefix} {ptr}"));
                            continue;
                        }
                        if self.place_width(p).is_none()
                            && is_large_copy_type(self.m, ty, self.opts.target)
                        {
                            let (src_ptr, src_ty) = self.emit_place_ptr(p)?;
                            let lty = llvm_type(self.m, &src_ty);
                            let (_, al) = llvm_type_size_align(self.m, &src_ty, self.opts.target);
                            let slot = self.next_tmp();
                            let _ = writeln!(self.scratch, "  {} = alloca {}, align {}", slot, lty, al);
                            self.emit_copy_type(&slot, &src_ptr, &src_ty, None, false);
                            if matches!(a, Operand::Move(_)) && self.m.type_needs_drop(&src_ty) {
                                self.emit_zero_type(&src_ptr, &src_ty, None);
                            }
                            arg_strs.push(format!("{prefix} {slot}"));
                            continue;
                        }
                    }
                    let (v, t) = self.eval_operand(a)?;
                    let v = self.borrow_argument(callee, index, a, &t, v, &mut writebacks);
                    let lty = llvm_type(self.m, &t);
                    if native_slice_ref(&t, self.opts.target) {
                        let header = self.next_tmp();
                        let descriptor = view::header(self.m, &t);
                        let _ = writeln!(self.out, "  {header} = load {descriptor}, ptr {v}");
                        arg_strs.push(format!("{descriptor} {header}"));
                    } else if let Some(prefix) = indirect {
                        let (_, al) = llvm_type_size_align(self.m, &t, self.opts.target);
                        let slot = self.next_tmp();
                        let _ = writeln!(self.scratch, "  {} = alloca {}, align {}", slot, lty, al);
                        let _ = writeln!(self.out, "  store {} {}, ptr {}", lty, v, slot);
                        arg_strs.push(format!("{prefix} {slot}"));
                    } else {
                        arg_strs.push(format!("{} {}", lty, v));
                    }
                }
                let sroa_ret = direct_fid.and_then(|fid| self.sroa_enum_rets.get(&fid).copied());
                let ret_lty = llvm_type(self.m, ret_ty);
                let result = (ret_lty != "{}" && dst.is_some()).then(|| self.next_tmp());
                let assign = result.as_ref().map_or(String::new(), |v| format!("{v} = "));
                let result_ty = match sroa_ret {
                    Some((_, words)) => sroa_enum_ret_ty(words),
                    None if ret_lty == "{}" => "void",
                    None => &ret_lty,
                };
                if self.outline_ctx.is_none() {
                    if let Some(depth) = self.saved_depth.clone() {
                        let site_id = self.register_site(TrapCode::Panic, TrapOperandKind::None, "", "");
                        let _ = writeln!(self.out, "  call void @__slime_frame_set_site(i32 {depth}, i32 {site_id})");
                    }
                }
                if cleanup.is_some() {
                    if let Some(sig) = dispatch {
                        arg_strs.push(format!("ptr {callee_str}"));
                        callee_str = format!("@__slime.dispatch.{sig}");
                    } else {
                        let id = direct_fid.expect("specialized worker call");
                        callee_str = format!("@__slime.worker.{id}");
                    }
                    arg_strs.push("ptr %worker_failed".to_owned());
                }
                // Release dummy owned buffers in write-only Chan out-slots before
                // the channel runtime overwrites them via memcpy.
                if let Some(fid) = direct_fid {
                    let chan_out = match &self.m.functions[fid.index()].intrinsic {
                        Some(
                            slime_mir::MirIntrinsic::ChanRecv { elem_ty }
                            | slime_mir::MirIntrinsic::ChanTryRecv { elem_ty }
                            | slime_mir::MirIntrinsic::ChanRecvState { elem_ty },
                        ) => Some((1usize, elem_ty)),
                        Some(
                            slime_mir::MirIntrinsic::ChanTrySendOwned { elem_ty }
                            | slime_mir::MirIntrinsic::ChanRecvWait { elem_ty },
                        ) => Some((2usize, elem_ty)),
                        Some(slime_mir::MirIntrinsic::ChanSendWait { elem_ty }) => {
                            Some((3usize, elem_ty))
                        }
                        Some(slime_mir::MirIntrinsic::NetWait { elem_ty }) => {
                            Some((6usize, elem_ty))
                        }
                        _ => None,
                    };
                    if let Some((out_idx, elem_ty)) = chan_out {
                        if self.m.type_needs_drop(elem_ty) {
                            if let Some(ptr) =
                                arg_strs.get(out_idx).and_then(|s| s.strip_prefix("ptr "))
                            {
                                let ptr = ptr.to_owned();
                                let elem_ty = elem_ty.clone();
                                self.emit_table_drops(&ptr, &elem_ty);
                            }
                        }
                    }
                }
                let _ = writeln!(self.out, "  {assign}call {result_ty} {callee_str}({})", arg_strs.join(", "));
                for borrow in writebacks {
                    self.transfer_borrow(&borrow, true);
                }
                self.finish_writes(true);
                if let Some(locals) = cleanup {
                    self.worker_check(locals)?;
                }
                if let (Some(d), Some(res)) = (dst, result) {
                    let store_val = if let Some((eid, words)) = sroa_ret {
                        self.unpack_sroa_enum(eid.0, words, &res)
                    } else {
                        res
                    };
                    let (dp, dt) = self.place_address(d, view::Access::Write)?;
                    self.store_place(d, &dp, &dt, &store_val);
                    self.finish_writes(false);
                }
                let next_lbl = self.term_block_label(next.0);
                let _ = writeln!(self.out, "  br label %{next_lbl}");
            }
            Terminator::Return { value, .. } => {
                let ret_lty = llvm_type(self.m, &self.f.ret_ty);
                let (v, _) = self.eval_operand(value)?;
                if let Some((out_ty, exit_len, need_tag, fi_ret, ctx_ret_lty)) =
                    self.outline_ctx.as_ref().map(|ctx| {
                        let nt = ctx.exit_blocks.len() + usize::from(ctx.has_return) > 1;
                        (
                            ctx.out_ty.clone(),
                            ctx.exit_blocks.len(),
                            nt,
                            usize::from(nt) + ctx.live_out_len,
                            ctx.ret_lty.clone(),
                        )
                    })
                {
                    if out_ty == "void" {
                        let _ = writeln!(self.out, "  ret void");
                    } else {
                        let mut cur = "undef".to_owned();
                        if need_tag {
                            let next = self.next_tmp();
                            let _ = writeln!(self.out, "  {next} = insertvalue {out_ty} {cur}, i32 {exit_len}, 0");
                            cur = next;
                        }
                        if !ctx_ret_lty.is_empty() {
                            let next = self.next_tmp();
                            let _ = writeln!(self.out, "  {next} = insertvalue {out_ty} {cur}, {ctx_ret_lty} {v}, {fi_ret}");
                            cur = next;
                        }
                        let _ = writeln!(self.out, "  ret {out_ty} {cur}");
                    }
                } else {
                    if let Some(ref depth) = self.saved_depth {
                        let _ = writeln!(self.out, "  call void @__slime_frame_restore(i32 {depth})");
                    }
                    if ret_lty == "{}" {
                        let _ = writeln!(self.out, "  ret void");
                    } else if let Some(&(eid, words)) = self.sroa_enum_rets.get(&self.f.id) {
                        let packed = self.pack_sroa_enum(eid.0, words, &v);
                        let _ = writeln!(self.out, "  ret {} {}", sroa_enum_ret_ty(words), packed);
                    } else {
                        let _ = writeln!(self.out, "  ret {} {}", ret_lty, v);
                    }
                }
            }
            Terminator::Trap { code, span } if self.worker.is_some() => {
                if *code == TrapCode::Panic {
                    if let Some(op) = slime_mir::trap::task_status_for_trap(self.m, self.f, *span) {
                        let (value, _) = self.eval_operand(&op)?;
                        self.worker_failure_value(&value);
                        return Ok(());
                    }
                }
                self.worker_failure(*code);
            }
            Terminator::Trap { code, span } => {
                if self.opts.trap_mode == TrapMode::TrapSite && *code == TrapCode::Panic {
                    if let Some(op) = slime_mir::trap::task_status_for_trap(self.m, self.f, *span) {
                        let (value, _) = self.eval_operand(&op)?;
                        let child = self.as_i64_operand(&value, "i32", false);
                        self.emit_trap_ops(*code, TrapOperandKind::TaskFailure, &child, "0", "", "");
                        return Ok(());
                    }
                }
                self.emit_trap(*code);
            }
            Terminator::Unreachable { .. } => {
                self.emit_trap(TrapCode::Unreachable);
            }
        }
        Ok(())
    }

    fn pack_sroa_enum(&mut self, eid: u32, words: u32, val: &str) -> String {
        let ety = format!("%enum.E{eid}");
        let tag = self.next_tmp();
        let _ = writeln!(self.out, "  {tag} = extractvalue {ety} {val}, 0");
        if words == 0 {
            return tag;
        }
        let pay = self.next_tmp();
        let _ = writeln!(self.out, "  {pay} = extractvalue {ety} {val}, 1");
        let w0 = self.next_tmp();
        let _ = writeln!(self.out, "  {w0} = extractvalue [{words} x i64] {pay}, 0");
        let sty = sroa_enum_ret_ty(words);
        let r0 = self.next_tmp();
        let r1 = self.next_tmp();
        let _ = writeln!(self.out, "  {r0} = insertvalue {sty} undef, i32 {tag}, 0");
        let _ = writeln!(self.out, "  {r1} = insertvalue {sty} {r0}, i64 {w0}, 1");
        if words == 1 {
            return r1;
        }
        let w1 = self.next_tmp();
        let r2 = self.next_tmp();
        let _ = writeln!(self.out, "  {w1} = extractvalue [{words} x i64] {pay}, 1");
        let _ = writeln!(self.out, "  {r2} = insertvalue {sty} {r1}, i64 {w1}, 2");
        r2
    }

    fn unpack_sroa_enum(&mut self, eid: u32, words: u32, val: &str) -> String {
        let ety = format!("%enum.E{eid}");
        if words == 0 {
            let e0 = self.next_tmp();
            let _ = writeln!(self.out, "  {e0} = insertvalue {ety} undef, i32 {val}, 0");
            return e0;
        }
        let sty = sroa_enum_ret_ty(words);
        let tag = self.next_tmp();
        let w0 = self.next_tmp();
        let p0 = self.next_tmp();
        let _ = writeln!(self.out, "  {tag} = extractvalue {sty} {val}, 0");
        let _ = writeln!(self.out, "  {w0} = extractvalue {sty} {val}, 1");
        let _ = writeln!(self.out, "  {p0} = insertvalue [{words} x i64] undef, i64 {w0}, 0");
        let pay = if words == 2 {
            let w1 = self.next_tmp();
            let p1 = self.next_tmp();
            let _ = writeln!(self.out, "  {w1} = extractvalue {sty} {val}, 2");
            let _ = writeln!(self.out, "  {p1} = insertvalue [{words} x i64] {p0}, i64 {w1}, 1");
            p1
        } else {
            p0
        };
        let e0 = self.next_tmp();
        let e1 = self.next_tmp();
        let _ = writeln!(self.out, "  {e0} = insertvalue {ety} undef, i32 {tag}, 0");
        let _ = writeln!(self.out, "  {e1} = insertvalue {ety} {e0}, [{words} x i64] {pay}, 1");
        e1
    }

    fn emit_loop_guard_and_clone(
        &mut self,
        plan: &crate::slice_dom::LoopBoundPlan,
        outlined: Option<&SlowLoopOutline>,
    ) -> Result<(), CodegenError> {
        let h = plan.header;
        let _ = writeln!(self.out, "lp_chk_{h}:");
        let limit_ty = self.f.locals[plan.limit_local.index()].ty.clone();
        let limit_raw = self.load_local(plan.limit_local);
        let limit_i64 = if limit_ty == Type::U32 {
            let w = self.next_tmp();
            let _ = writeln!(self.out, "  {w} = zext i32 {limit_raw} to i64");
            w
        } else {
            limit_raw
        };
        let slow_lbl = if outlined.is_some() {
            format!("lp_slow_{h}")
        } else {
            format!("bb{h}")
        };
        let mut cached_slices = std::collections::HashMap::new();
        for (i, &slid) in plan.slices.iter().enumerate() {
            let is_last = i + 1 == plan.slices.len();
            let next_lbl = if is_last {
                format!("bb{h}_fast")
            } else {
                self.next_lbl("lp_chk_next")
            };
            let (mut sptr, sty) = self.emit_place_ptr(&Place::local(slid))?;
            let elem = match sty {
                Type::Slice { elem, .. } => elem,
                Type::Ref { inner, .. } => match *inner {
                    Type::Slice { elem, .. } => {
                        let loaded = self.next_tmp();
                        let _ = writeln!(self.out, "  {loaded} = load ptr, ptr {sptr}");
                        sptr = loaded;
                        elem
                    }
                    _ => {
                        let _ = writeln!(self.out, "  br label %{slow_lbl}");
                        break;
                    }
                },
                _ => {
                    let _ = writeln!(self.out, "  br label %{slow_lbl}");
                    break;
                }
            };
            if let Some((data_p, len_i64, len_i32)) = self.slice_dom.lookup(slid, plan.preheader) {
                cached_slices.insert(slid, (data_p, len_i64.clone(), len_i32));
                let lim_ok = self.next_tmp();
                let _ = writeln!(self.out, "  {lim_ok} = icmp ule i64 {limit_i64}, {len_i64}");
                let _ = writeln!(
                    self.out,
                    "  br i1 {lim_ok}, label %{next_lbl}, label %{slow_lbl}{}",
                    self.tbaa.cold_trap_false()
                );
            } else {
                let (data_p, len_i64, len_i32, _, _, len_bad, nz_pbad) =
                    self.emit_slice_header_conds(&sptr, &elem, self.view_widths[slid.index()]);
                cached_slices.insert(slid, (data_p, len_i64.clone(), len_i32));
                let lim_lbl = self.next_lbl("lp_lim");
                let _ = writeln!(
                    self.out,
                    "  br i1 {len_bad}, label %{slow_lbl}, label %{lim_lbl}{}",
                    self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{lim_lbl}:");
                let lim_ok = self.next_tmp();
                let _ = writeln!(self.out, "  {lim_ok} = icmp ule i64 {limit_i64}, {len_i64}");
                if let Some((nz, pbad)) = nz_pbad {
                    let nz_lbl = self.next_lbl("lp_nz");
                    let p_lbl = self.next_lbl("lp_ptr");
                    let _ = writeln!(
                        self.out,
                        "  br i1 {lim_ok}, label %{nz_lbl}, label %{slow_lbl}{}",
                        self.tbaa.cold_trap_false()
                    );
                    let _ = writeln!(self.out, "{nz_lbl}:");
                    let _ = writeln!(self.out, "  br i1 {nz}, label %{p_lbl}, label %{next_lbl}");
                    let _ = writeln!(self.out, "{p_lbl}:");
                    let _ = writeln!(
                        self.out,
                        "  br i1 {pbad}, label %{slow_lbl}, label %{next_lbl}{}",
                        self.tbaa.cold_trap_true()
                    );
                } else {
                    let _ = writeln!(
                        self.out,
                        "  br i1 {lim_ok}, label %{next_lbl}, label %{slow_lbl}{}",
                        self.tbaa.cold_trap_false()
                    );
                }
            }
            if !is_last {
                let _ = writeln!(self.out, "{next_lbl}:");
            }
        }

        if let Some(info) = outlined {
            self.emit_slow_loop_call(plan, info)?;
        }

        self.in_fast_loop = true;
        self.fast_loop_preheader = Some(plan.preheader);
        self.fast_loop_header = Some(plan.header);
        self.fast_loop_exit_lt = plan.exit_bounded_locals.clone();
        self.fast_loop_exit_le = plan.exit_le_locals.clone();
        self.fast_loop_exits.clear();
        self.fast_loop_blocks = plan.blocks.clone();
        self.fast_loop_sites = plan.fast_sites.clone();
        self.fast_loop_slices = cached_slices;
        for block in &self.f.blocks {
            if !plan.blocks.contains(&block.id.0) {
                continue;
            }
            self.cur_block = Some(block.id.0);
            let _ = writeln!(self.out, "bb{}_fast:", block.id.0);
            for (si, stmt) in block.stmts.iter().enumerate() {
                self.cur_stmt = si;
                self.emit_stmt(stmt)?;
            }
            self.emit_term(&block.terminator)?;
            if !self.borrow_writes.is_empty() || !self.direct_writes.is_empty() {
                return Err(CodegenError::new("foreign element borrow must end at a call"));
            }
        }
        let exits = std::mem::take(&mut self.fast_loop_exits);
        if !exits.is_empty() {
            let lim_ty = llvm_type(self.m, &self.f.locals[plan.limit_local.index()].ty);
            let mut slice_lens: Vec<String> = Vec::with_capacity(plan.slices.len());
            for slid in &plan.slices {
                if let Some((_, len_i64, len_i32)) = self.fast_loop_slices.get(slid) {
                    slice_lens.push(if lim_ty == "i32" { len_i32.clone() } else { len_i64.clone() });
                }
            }
            for (ebb, lbl) in exits {
                let _ = writeln!(self.out, "{lbl}:");
                let lim_val = self.load_local(plan.limit_local);
                if let Some(lids) = plan.exit_bounded_locals.get(&ebb) {
                    for lid in lids {
                        let v = self.load_local(*lid);
                        let cmp = self.next_tmp();
                        let _ = writeln!(self.out, "  {cmp} = icmp ult {lim_ty} {v}, {lim_val}");
                        let _ = writeln!(self.out, "  call void @llvm.assume(i1 {cmp})");
                        for slen in &slice_lens {
                            let scmp = self.next_tmp();
                            let _ = writeln!(self.out, "  {scmp} = icmp ult {lim_ty} {v}, {slen}");
                            let _ = writeln!(self.out, "  call void @llvm.assume(i1 {scmp})");
                        }
                    }
                }
                if let Some(lids) = plan.exit_le_locals.get(&ebb) {
                    for lid in lids {
                        let v = self.load_local(*lid);
                        let cmp = self.next_tmp();
                        let _ = writeln!(self.out, "  {cmp} = icmp ule {lim_ty} {v}, {lim_val}");
                        let _ = writeln!(self.out, "  call void @llvm.assume(i1 {cmp})");
                        // Close transitivity `v <= limit && limit <= slice.len()` for LLVM CVP.
                        for slen in &slice_lens {
                            let scmp = self.next_tmp();
                            let _ = writeln!(self.out, "  {scmp} = icmp ule {lim_ty} {v}, {slen}");
                            let _ = writeln!(self.out, "  call void @llvm.assume(i1 {scmp})");
                        }
                    }
                }
                let _ = writeln!(self.out, "  br label %bb{ebb}");
            }
        }
        self.in_fast_loop = false;
        self.fast_loop_preheader = None;
        self.fast_loop_header = None;
        self.fast_loop_exit_lt.clear();
        self.fast_loop_exit_le.clear();
        self.fast_loop_blocks.clear();
        self.fast_loop_sites.clear();
        self.fast_loop_slices.clear();
        Ok(())
    }

    fn emit_ret_or_sroa(&mut self, ret_lty: &str, val: Option<&str>) {
        if ret_lty.is_empty() {
            let _ = writeln!(self.out, "  ret void");
        } else if let Some(&(eid, words)) = self.sroa_enum_rets.get(&self.f.id) {
            let packed = self.pack_sroa_enum(eid.0, words, val.expect("non-void return value"));
            let _ = writeln!(self.out, "  ret {} {packed}", sroa_enum_ret_ty(words));
        } else {
            let _ = writeln!(self.out, "  ret {ret_lty} {}", val.expect("non-void return value"));
        }
    }

    fn emit_slow_loop_call(
        &mut self,
        plan: &crate::slice_dom::LoopBoundPlan,
        info: &SlowLoopOutline,
    ) -> Result<(), CodegenError> {
        let h = plan.header;
        let _ = writeln!(self.out, "lp_slow_{h}:");
        let mut arg_strs = Vec::with_capacity(info.live_in.len());
        for (&lid, &is_slice_ref) in info.live_in.iter().zip(&info.slice_ref_in) {
            let val = self.load_local(lid);
            if is_slice_ref {
                let hdr = self.next_tmp();
                let _ = writeln!(self.out, "  {hdr} = load %slime.Slice, ptr {val}");
                arg_strs.push(format!("%slime.Slice {hdr}"));
            } else {
                let lty = llvm_type(self.m, &self.f.locals[lid.index()].ty);
                arg_strs.push(format!("{lty} {val}"));
            }
        }
        let call_res = (info.out_ty != "void").then(|| self.next_tmp());
        let assign = call_res.as_ref().map_or(String::new(), |v| format!("{v} = "));
        let _ = writeln!(self.out, "  {assign}call {} @{}({})", info.out_ty, info.name, arg_strs.join(", "));
        let need_tag = info.exit_blocks.len() + usize::from(info.has_return) > 1;
        let mut fi = 0usize;
        if let Some(ref res) = call_res {
            let tag = need_tag.then(|| {
                let t = self.next_tmp();
                let _ = writeln!(self.out, "  {t} = extractvalue {} {res}, 0", info.out_ty);
                fi += 1;
                t
            });
            let mut extracted = Vec::with_capacity(info.live_out.len());
            for &lid in &info.live_out {
                let v = self.next_tmp();
                let _ = writeln!(self.out, "  {v} = extractvalue {} {res}, {fi}", info.out_ty);
                extracted.push((lid, v));
                fi += 1;
            }
            let ret_val = (!info.ret_lty.is_empty()).then(|| {
                let rv = self.next_tmp();
                let _ = writeln!(self.out, "  {rv} = extractvalue {} {res}, {fi}", info.out_ty);
                rv
            });
            let store_live_outs = |em: &mut Self| {
                for (lid, v) in &extracted {
                    let ty = em.f.locals[lid.index()].ty.clone();
                    em.store_place(&Place::local(*lid), &format!("%l{}", lid.0), &ty, v);
                }
            };
            let emit_exit_assumes = |em: &mut Self, ebb: u32| {
                let has_lt = plan.exit_bounded_locals.contains_key(&ebb);
                let has_le = plan.exit_le_locals.contains_key(&ebb);
                if has_lt || has_le {
                    let lim_ty = llvm_type(em.m, &em.f.locals[plan.limit_local.index()].ty);
                    let lim_val = em.load_local(plan.limit_local);
                    if let Some(lids) = plan.exit_bounded_locals.get(&ebb) {
                        for lid in lids {
                            if let Some((_, v)) = extracted.iter().find(|(l, _)| l == lid) {
                                let cmp = em.next_tmp();
                                let _ = writeln!(em.out, "  {cmp} = icmp ult {lim_ty} {v}, {lim_val}");
                                let _ = writeln!(em.out, "  call void @llvm.assume(i1 {cmp})");
                            }
                        }
                    }
                    if let Some(lids) = plan.exit_le_locals.get(&ebb) {
                        for lid in lids {
                            if let Some((_, v)) = extracted.iter().find(|(l, _)| l == lid) {
                                let cmp = em.next_tmp();
                                let _ = writeln!(em.out, "  {cmp} = icmp ule {lim_ty} {v}, {lim_val}");
                                let _ = writeln!(em.out, "  call void @llvm.assume(i1 {cmp})");
                            }
                        }
                    }
                }
            };
            if let Some(tag) = tag {
                let exit_lbls: Vec<String> = (0..info.exit_blocks.len())
                    .map(|k| self.next_lbl(&format!("lp_slow_ex{k}")))
                    .collect();
                let ret_lbl = info.has_return.then(|| self.next_lbl("lp_slow_ret"));
                let unreach_lbl = self.next_lbl("lp_slow_unreach");
                let _ = writeln!(self.out, "  switch i32 {tag}, label %{unreach_lbl} [");
                for (k, lbl) in exit_lbls.iter().enumerate() {
                    let _ = writeln!(self.out, "    i32 {k}, label %{lbl}");
                }
                if let Some(ref rlbl) = ret_lbl {
                    let _ = writeln!(self.out, "    i32 {}, label %{rlbl}", info.exit_blocks.len());
                }
                let _ = writeln!(self.out, "  ]");
                let _ = writeln!(self.out, "{unreach_lbl}:");
                let _ = writeln!(self.out, "  unreachable");
                for (&ebb, lbl) in info.exit_blocks.iter().zip(&exit_lbls) {
                    let _ = writeln!(self.out, "{lbl}:");
                    emit_exit_assumes(self, ebb);
                    store_live_outs(self);
                    let _ = writeln!(self.out, "  br label %bb{ebb}");
                }
                if let Some(rlbl) = ret_lbl {
                    let _ = writeln!(self.out, "{rlbl}:");
                    self.emit_ret_or_sroa(&info.ret_lty, ret_val.as_deref());
                }
            } else if info.has_return {
                self.emit_ret_or_sroa(&info.ret_lty, ret_val.as_deref());
            } else {
                emit_exit_assumes(self, info.exit_blocks[0]);
                store_live_outs(self);
                let _ = writeln!(self.out, "  br label %bb{}", info.exit_blocks[0]);
            }
        } else if info.has_return {
            let _ = writeln!(self.out, "  ret void");
        } else {
            let _ = writeln!(self.out, "  br label %bb{}", info.exit_blocks[0]);
        }
        Ok(())
    }

    fn try_outline_slow_loop(
        &mut self,
        plan: &crate::slice_dom::LoopBoundPlan,
    ) -> Result<Option<SlowLoopOutline>, CodegenError> {
        let Some(info) = analyze_slow_loop_outline(
            self.m,
            self.f,
            self.opts.target,
            &self.view_widths,
            &self.preheader_redirects,
            plan,
        ) else {
            return Ok(None);
        };
        let mut params = Vec::with_capacity(info.live_in.len());
        for (i, (&lid, &is_slice_ref)) in info.live_in.iter().zip(&info.slice_ref_in).enumerate() {
            if is_slice_ref {
                params.push(format!("%slime.Slice %p{i}"));
            } else {
                let lty = llvm_type(self.m, &self.f.locals[lid.index()].ty);
                params.push(format!("{lty} %p{i}"));
            }
        }
        let mut body_out = String::new();
        let _ = writeln!(
            body_out,
            "define internal {} @{}({}) cold noinline nounwind #0 {{",
            info.out_ty,
            info.name,
            params.join(", ")
        );
        let _ = writeln!(body_out, "entry_allocas:");
        let mut helper = FnEmitter::new(
            self.m,
            self.f,
            self.opts,
            self.tbaa,
            self.slice_checks,
            self.pending_retain_fns,
            self.sroa_enum_rets,
            self.layouts,
            self.trap_table,
            self.sources,
            self.trap_sources,
            self.trap_msgs.as_deref_mut(),
        );
        helper.fault_inject = self.fault_inject;
        helper.record_files = self.record_files;
        helper.cloned_loop_blocks = plan.blocks.clone();
        helper.outline_ctx = Some(OutlineCtx {
            loop_blocks: plan.blocks.clone(),
            exit_blocks: info.exit_blocks.clone(),
            has_return: info.has_return,
            live_out_len: info.live_out.len(),
            ret_lty: info.ret_lty.clone(),
            out_ty: info.out_ty.clone(),
        });
        for l in &self.f.locals {
            let lty = storage_type(self.m, &l.ty, helper.view_widths[l.id.index()]);
            if lty != "{}" {
                let _ = writeln!(helper.out, "  %l{} = alloca {lty}", l.id.0);
            }
        }
        for (i, (&lid, &is_slice_ref)) in info.live_in.iter().zip(&info.slice_ref_in).enumerate() {
            if is_slice_ref {
                let _ = writeln!(helper.out, "  %slice{i} = alloca %slime.Slice");
                let _ = writeln!(helper.out, "  store %slime.Slice %p{i}, ptr %slice{i}");
                let _ = writeln!(helper.out, "  store ptr %slice{i}, ptr %l{}", lid.0);
            } else {
                let ty = self.f.locals[lid.index()].ty.clone();
                helper.store_place(&Place::local(lid), &format!("%l{}", lid.0), &ty, &format!("%p{i}"));
            }
        }
        let _ = writeln!(helper.out, "  br label %bb{}", plan.header);
        for block in &self.f.blocks {
            if !plan.blocks.contains(&block.id.0) {
                continue;
            }
            helper.cur_block = Some(block.id.0);
            let _ = writeln!(helper.out, "bb{}:", block.id.0);
            for (si, stmt) in block.stmts.iter().enumerate() {
                helper.cur_stmt = si;
                helper.emit_stmt(stmt)?;
            }
            helper.emit_term(&block.terminator)?;
        }
        let need_tag = info.exit_blocks.len() + usize::from(info.has_return) > 1;
        for k in 0..info.exit_blocks.len() {
            let _ = writeln!(helper.out, "__slime_out_exit_{k}:");
            if info.out_ty == "void" {
                let _ = writeln!(helper.out, "  ret void");
            } else {
                let mut cur = "undef".to_owned();
                let mut fi = 0usize;
                if need_tag {
                    let next = helper.next_tmp();
                    let _ = writeln!(helper.out, "  {next} = insertvalue {} {cur}, i32 {k}, {fi}", info.out_ty);
                    cur = next;
                    fi += 1;
                }
                for &lid in &info.live_out {
                    let v = helper.load_local(lid);
                    let lty = llvm_type(self.m, &self.f.locals[lid.index()].ty);
                    let next = helper.next_tmp();
                    let _ = writeln!(helper.out, "  {next} = insertvalue {} {cur}, {lty} {v}, {fi}", info.out_ty);
                    cur = next;
                    fi += 1;
                }
                let _ = writeln!(helper.out, "  ret {} {cur}", info.out_ty);
            }
        }
        body_out.push_str(&helper.scratch);
        body_out.push_str(&helper.out);
        let _ = writeln!(body_out, "}}\n");
        self.pending_retain_fns.push(body_out);
        Ok(Some(info))
    }
}

struct SlowLoopOutline {
    name: String,
    live_in: Vec<LocalId>,
    slice_ref_in: Vec<bool>,
    live_out: Vec<LocalId>,
    exit_blocks: Vec<u32>,
    has_return: bool,
    ret_lty: String,
    out_ty: String,
}

fn collect_locals_in_operand(op: &Operand, uses: &mut std::collections::HashSet<LocalId>) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => {
            uses.insert(p.local);
            for proj in &p.projections {
                if let Projection::Index(idx) = proj {
                    uses.insert(*idx);
                }
            }
        }
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

fn collect_locals_in_place(p: &Place, uses: &mut std::collections::HashSet<LocalId>) {
    uses.insert(p.local);
    for proj in &p.projections {
        if let Projection::Index(idx) = proj {
            uses.insert(*idx);
        }
    }
}

fn analyze_slow_loop_outline(
    m: &Module,
    f: &Function,
    target: Target,
    view_widths: &[Option<u32>],
    preheader_redirects: &std::collections::HashSet<(u32, u32)>,
    plan: &crate::slice_dom::LoopBoundPlan,
) -> Option<SlowLoopOutline> {
    if plan.blocks.contains(&f.entry_block.0) {
        return None;
    }
    if preheader_redirects.iter().any(|(p, _)| plan.blocks.contains(p)) {
        return None;
    }
    let mut exit_blocks = std::collections::BTreeSet::new();
    let mut has_return = false;
    let mut block_uses: std::collections::HashMap<u32, std::collections::HashSet<LocalId>> =
        std::collections::HashMap::new();
    let mut block_defs: std::collections::HashMap<u32, std::collections::HashSet<LocalId>> =
        std::collections::HashMap::new();
    let mut block_succs_in: std::collections::HashMap<u32, Vec<u32>> =
        std::collections::HashMap::new();
    let mut all_written = std::collections::HashSet::new();
    let mut all_touched = std::collections::HashSet::new();

    for b in &f.blocks {
        if !plan.blocks.contains(&b.id.0) {
            continue;
        }
        let mut succs = Vec::new();
        let mut record_edge = |tb: u32| {
            if plan.blocks.contains(&tb) {
                succs.push(tb);
            } else {
                exit_blocks.insert(tb);
            }
        };
        let mut up_uses = std::collections::HashSet::new();
        let mut seen_defs = std::collections::HashSet::new();
        for s in &b.stmts {
            match s {
                Statement::Assign { place, rvalue, .. } => {
                    let mut rhs_uses = std::collections::HashSet::new();
                    match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::UnaryOp { operand: op, .. }
                        | Rvalue::Cast { operand: op, .. } => collect_locals_in_operand(op, &mut rhs_uses),
                        Rvalue::BinaryOp { lhs, rhs, .. } => {
                            collect_locals_in_operand(lhs, &mut rhs_uses);
                            collect_locals_in_operand(rhs, &mut rhs_uses);
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for op in operands {
                                collect_locals_in_operand(op, &mut rhs_uses);
                            }
                        }
                        Rvalue::EnumTag(p) | Rvalue::Len(p) => collect_locals_in_place(p, &mut rhs_uses),
                        _ => return None,
                    }
                    for u in rhs_uses {
                        all_touched.insert(u);
                        if !seen_defs.contains(&u) {
                            up_uses.insert(u);
                        }
                    }
                    all_touched.insert(place.local);
                    if place.projections.is_empty() {
                        if matches!(f.locals[place.local.index()].ty, Type::Ref { .. }) {
                            return None;
                        }
                        seen_defs.insert(place.local);
                        all_written.insert(place.local);
                    } else {
                        if matches!(place.projections.as_slice(), [Projection::Deref])
                            && matches!(f.locals[place.local.index()].ty, Type::Ref { .. })
                        {
                            return None;
                        }
                        if !seen_defs.contains(&place.local) {
                            up_uses.insert(place.local);
                        }
                        if !matches!(
                            f.locals[place.local.index()].ty,
                            Type::Slice { .. } | Type::Ref { .. }
                        ) {
                            all_written.insert(place.local);
                        }
                        for proj in &place.projections {
                            if let Projection::Index(idx) = proj {
                                all_touched.insert(*idx);
                                if !seen_defs.contains(idx) {
                                    up_uses.insert(*idx);
                                }
                            }
                        }
                    }
                }
                Statement::Assert { cond, .. } => {
                    let mut cuses = std::collections::HashSet::new();
                    collect_locals_in_operand(cond, &mut cuses);
                    for u in cuses {
                        all_touched.insert(u);
                        if !seen_defs.contains(&u) {
                            up_uses.insert(u);
                        }
                    }
                }
                Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
                _ => return None,
            }
        }
        let mut tuses = std::collections::HashSet::new();
        match &b.terminator {
            Terminator::Goto(tb) => record_edge(tb.0),
            Terminator::Branch { cond, then_block, else_block, .. } => {
                collect_locals_in_operand(cond, &mut tuses);
                record_edge(then_block.0);
                record_edge(else_block.0);
            }
            Terminator::SwitchInt { discr, targets, otherwise, .. } => {
                collect_locals_in_operand(discr, &mut tuses);
                for (_, tb) in targets {
                    record_edge(tb.0);
                }
                record_edge(otherwise.0);
            }
            Terminator::Return { value, .. } => {
                collect_locals_in_operand(value, &mut tuses);
                has_return = true;
            }
            Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            Terminator::Call { .. } => return None,
        }
        for u in tuses {
            all_touched.insert(u);
            if !seen_defs.contains(&u) {
                up_uses.insert(u);
            }
        }
        block_uses.insert(b.id.0, up_uses);
        block_defs.insert(b.id.0, seen_defs);
        block_succs_in.insert(b.id.0, succs);
    }

    let mut read_outside = std::collections::HashSet::new();
    for b in &f.blocks {
        if plan.blocks.contains(&b.id.0) {
            continue;
        }
        for s in &b.stmts {
            match s {
                Statement::Assign { place, rvalue, .. } => {
                    if !place.projections.is_empty() {
                        collect_locals_in_place(place, &mut read_outside);
                    }
                    match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::UnaryOp { operand: op, .. }
                        | Rvalue::Cast { operand: op, .. }
                        | Rvalue::TableNew { capacity: op, .. }
                        | Rvalue::TableContains { handle: op, .. }
                        | Rvalue::TableInsert { value: op, .. }
                        | Rvalue::TableTryInsert { value: op, .. }
                        | Rvalue::TableGet { handle: op, .. }
                        | Rvalue::TableGetMut { handle: op, .. }
                        | Rvalue::TableGetAt { dense_index: op, .. }
                        | Rvalue::TableHandleAt { dense_index: op, .. }
                        | Rvalue::ColumnsNew { capacity: op, .. }
                        | Rvalue::ColumnsTryPush { value: op, .. }
                        | Rvalue::ColumnsGetAt { index: op, .. }
                        | Rvalue::Alloc { count: op, .. } => collect_locals_in_operand(op, &mut read_outside),
                        Rvalue::BinaryOp { lhs, rhs, .. }
                        | Rvalue::Subslice { start: lhs, end: rhs, .. } => {
                            collect_locals_in_operand(lhs, &mut read_outside);
                            collect_locals_in_operand(rhs, &mut read_outside);
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for op in operands {
                                collect_locals_in_operand(op, &mut read_outside);
                            }
                        }
                        Rvalue::SliceOffset { base, sub } => {
                            collect_locals_in_place(base, &mut read_outside);
                            collect_locals_in_place(sub, &mut read_outside);
                        }
                        Rvalue::Borrow { place: p, .. }
                        | Rvalue::EnumTag(p)
                        | Rvalue::Len(p)
                        | Rvalue::TableLen { table: p }
                        | Rvalue::BufferView { table: p, .. }
                        | Rvalue::FreezeBuffer { table: p }
                        | Rvalue::ColumnsLen { columns: p }
                        | Rvalue::ColumnsCap { columns: p }
                        | Rvalue::ColumnsProject { columns: p, .. }
                        | Rvalue::ColumnsViewLen { view: p }
                        | Rvalue::ColumnsViewField { view: p, .. }
                        | Rvalue::TableIntoColumns { table: p }
                        | Rvalue::ColumnsIntoTable { columns: p, .. } => collect_locals_in_place(p, &mut read_outside),
                        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
                    }
                }
                Statement::WriteGlobal { value: op, .. }
                | Statement::TableReserve { additional: op, .. }
                | Statement::ColumnsReserve { additional: op, .. }
                | Statement::ColumnsPush { value: op, .. }
                | Statement::TableRemove { handle: op, .. }
                | Statement::TableSwapRemove { handle: op, .. }
                | Statement::ColumnsRemove { index: op, .. }
                | Statement::ColumnsSwapRemove { index: op, .. }
                | Statement::Assert { cond: op, .. } => collect_locals_in_operand(op, &mut read_outside),
                Statement::TableSet { handle: a, value: b, .. }
                | Statement::TableSetAt { dense_index: a, value: b, .. }
                | Statement::ColumnsSetAt { index: a, value: b, .. } => {
                    collect_locals_in_operand(a, &mut read_outside);
                    collect_locals_in_operand(b, &mut read_outside);
                }
                Statement::TableRetainMut { extra_args, .. }
                | Statement::TableForEachPairMut { extra_args, .. }
                | Statement::ColumnsRetainMut { extra_args, .. }
                | Statement::CapabilityCall { args: extra_args, .. } => {
                    for op in extra_args {
                        collect_locals_in_operand(op, &mut read_outside);
                    }
                }
                Statement::ColumnsWithAt { index, extra_args, .. } => {
                    collect_locals_in_operand(index, &mut read_outside);
                    for op in extra_args {
                        collect_locals_in_operand(op, &mut read_outside);
                    }
                }
                Statement::Swap { a, b, .. } => {
                    collect_locals_in_place(a, &mut read_outside);
                    collect_locals_in_place(b, &mut read_outside);
                }
                Statement::Print { value: Some(op), .. } => {
                    collect_locals_in_operand(op, &mut read_outside);
                }
                Statement::Print { value: None, .. } => {}
                Statement::TablePairMut { handle_a, handle_b, extra_args, .. } => {
                    collect_locals_in_operand(handle_a, &mut read_outside);
                    collect_locals_in_operand(handle_b, &mut read_outside);
                    for op in extra_args {
                        collect_locals_in_operand(op, &mut read_outside);
                    }
                }
                Statement::Drop { place: p, .. } => collect_locals_in_place(p, &mut read_outside),
                Statement::ColumnsClear { .. }
                | Statement::ColumnsPop { .. }
                | Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. } => {}
            }
        }
        match &b.terminator {
            Terminator::Branch { cond, .. } => collect_locals_in_operand(cond, &mut read_outside),
            Terminator::SwitchInt { discr, .. } => collect_locals_in_operand(discr, &mut read_outside),
            Terminator::Return { value, .. } => collect_locals_in_operand(value, &mut read_outside),
            Terminator::Call { callee, args, .. } => {
                collect_locals_in_operand(callee, &mut read_outside);
                for a in args {
                    collect_locals_in_operand(a, &mut read_outside);
                }
            }
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }

    let mut live_out: Vec<LocalId> = all_written
        .into_iter()
        .filter(|lid| read_outside.contains(lid) && !is_zst(m, &f.locals[lid.index()].ty, target))
        .collect();
    live_out.sort_by_key(|l| l.0);
    if exit_blocks.is_empty() && !has_return {
        return None;
    }

    let live_out_set: std::collections::HashSet<LocalId> = live_out.iter().copied().collect();
    let mut live_in_map: std::collections::HashMap<u32, std::collections::HashSet<LocalId>> =
        plan.blocks.iter().map(|&bid| (bid, std::collections::HashSet::new())).collect();
    let mut changed = true;
    while changed {
        changed = false;
        for &bid in &plan.blocks {
            let mut out = std::collections::HashSet::new();
            for &s in &block_succs_in[&bid] {
                if let Some(lin) = live_in_map.get(&s) {
                    out.extend(lin.iter().copied());
                }
            }
            let b = &f.blocks[f.blocks.iter().position(|x| x.id.0 == bid)?];
            let exits_here = match &b.terminator {
                Terminator::Goto(t) => !plan.blocks.contains(&t.0),
                Terminator::Branch { then_block, else_block, .. } => {
                    !plan.blocks.contains(&then_block.0) || !plan.blocks.contains(&else_block.0)
                }
                Terminator::SwitchInt { targets, otherwise, .. } => {
                    !plan.blocks.contains(&otherwise.0) || targets.iter().any(|(_, t)| !plan.blocks.contains(&t.0))
                }
                _ => false,
            };
            if exits_here {
                out.extend(live_out_set.iter().copied());
            }
            let mut new_in = block_uses[&bid].clone();
            for x in out {
                if !block_defs[&bid].contains(&x) {
                    new_in.insert(x);
                }
            }
            let cur = live_in_map.get_mut(&bid)?;
            if new_in != *cur {
                *cur = new_in;
                changed = true;
            }
        }
    }

    let mut live_in: Vec<LocalId> = live_in_map[&plan.header]
        .iter()
        .copied()
        .filter(|lid| !is_zst(m, &f.locals[lid.index()].ty, target))
        .collect();
    live_in.sort_by_key(|l| l.0);

    // Avoid spilling large multi-slice live-in sets on a cold fallback call site
    // inside already-inlined kernels (e.g., 5-slice graph loops).
    if live_in.len() > 6 || live_out.len() > 6 {
        return None;
    }
    let mut slice_ref_in = Vec::with_capacity(live_in.len());
    let mut slice_args = 0usize;
    for &lid in &all_touched {
        let ty = &f.locals[lid.index()].ty;
        let is_slice_like = matches!(ty, Type::Slice { .. })
            || matches!(ty, Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Slice { .. }));
        if !is_slice_like && view_widths[lid.index()].is_some() {
            return None;
        }
        if m.type_needs_drop(ty)
            || matches!(ty, Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. } | Type::Func(_))
            || m.adapted_slice(ty)
        {
            return None;
        }
        if matches!(ty, Type::Ref { inner, .. } if !matches!(inner.as_ref(), Type::Slice { .. })) {
            return None;
        }
    }
    for &lid in &live_in {
        let ty = &f.locals[lid.index()].ty;
        let is_sref = matches!(ty, Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Slice { .. }));
        if is_sref || matches!(ty, Type::Slice { .. }) {
            slice_args += 1;
            if slice_args > 2 {
                return None;
            }
        } else if llvm_type_size_align(m, ty, target).0 > 64 {
            return None;
        }
        slice_ref_in.push(is_sref);
    }
    for &lid in &live_out {
        if llvm_type_size_align(m, &f.locals[lid.index()].ty, target).0 > 64 {
            return None;
        }
    }

    let exit_blocks: Vec<u32> = exit_blocks.into_iter().collect();
    let ret_lty = if has_return {
        let r = llvm_type(m, &f.ret_ty);
        if r == "{}" { String::new() } else { r }
    } else {
        String::new()
    };
    let need_tag = exit_blocks.len() + usize::from(has_return) > 1;
    let mut out_fields = Vec::new();
    if need_tag {
        out_fields.push("i32".to_owned());
    }
    for &lid in &live_out {
        out_fields.push(llvm_type(m, &f.locals[lid.index()].ty));
    }
    if !ret_lty.is_empty() {
        out_fields.push(ret_lty.clone());
    }
    let out_ty = if out_fields.is_empty() {
        "void".to_owned()
    } else {
        format!("{{ {} }}", out_fields.join(", "))
    };
    Some(SlowLoopOutline {
        name: format!("__slime_slow_lp_{}_{}", f.id.0, plan.header),
        live_in,
        slice_ref_in,
        live_out,
        exit_blocks,
        has_return,
        ret_lty,
        out_ty,
    })
}

fn is_small_inline_hint(f: &Function) -> bool {
    let mut stmts = 0usize;
    for b in &f.blocks {
        stmts += b.stmts.len();
        if matches!(b.terminator, Terminator::Call { .. }) {
            return false;
        }
    }
    f.blocks.len() <= 20 && stmts <= 80
}

#[allow(clippy::too_many_arguments)]
fn emit_function(
    out: &mut String,
    m: &Module,
    f: &Function,
    options: &CodegenOptions,
    tbaa: &crate::tbaa::Tbaa,
    slice_checks: &mut std::collections::BTreeSet<(u32, u32)>,
    pending_retain_fns: &mut Vec<String>,
    sroa_enum_rets: &std::collections::HashMap<slime_mir::FuncId, (slime_mir::EnumId, u32)>,
    layouts: &SoaLayouts,
    force_inline: bool,
    mut debug: Option<&mut DebugInfo<'_>>,
    func_table_id: u32,
    trap_table: &mut TrapTable,
    sources: Option<&slime_diagnostics::SourceMap>,
    trap_sources: Option<&slime_diagnostics::SourceMap>,
    trap_msgs: Option<&mut TrapMsgs>,
    worker: Option<&task_failure::Workers>,
    all_workers: &task_failure::Workers,
    fault_inject: bool,
    record_files: Option<&slime_diagnostics::SourceMap>,
) -> Result<(), CodegenError> {
    let ret_lty = llvm_type(m, &f.ret_ty);
    let ret_hdr = match sroa_enum_rets.get(&f.id) {
        Some(&(_, words)) => sroa_enum_ret_ty(words),
        None if ret_lty == "{}" => "void",
        None => &ret_lty,
    };
    let mut params = abi::signature(m, f, options);

    if let Some(eid) = f.extern_c {
        let ext = &m.extern_fns[eid.index()];
        if ext.symbol == f.name {
            return Ok(());
        }
        let ext_ret = llvm_type(m, &ext.ret);
        let ext_ret = if ext_ret == "{}" { "void" } else { &ext_ret };
        let call_args: Vec<String> = f
            .param_locals()
            .iter()
            .enumerate()
            .filter(|(_, l)| !matches!(l.ty, Type::Unit))
            .map(|(i, l)| format!("{} %p{i}", llvm_type(m, &l.ty)))
            .collect();
        let _ = writeln!(
            out,
            "define internal {ret_hdr} @{}({}) nounwind #0 {{",
            f.name,
            params.join(", ")
        );
        if ext_ret == "void" {
            let _ = writeln!(out, "  call void @{}({})", ext.symbol, call_args.join(", "));
            let _ = writeln!(out, "  ret void");
        } else {
            let _ = writeln!(
                out,
                "  %rv = call {ext_ret} @{}({})",
                ext.symbol,
                call_args.join(", ")
            );
            let _ = writeln!(out, "  ret {ext_ret} %rv");
        }
        let _ = writeln!(out, "}}\n");
        return Ok(());
    }
    let worker_name;
    let name = if worker.is_some() {
        params.push("ptr %worker_failed".to_owned());
        worker_name = format!("__slime.worker.{}", f.id.0);
        &worker_name
    } else {
        &f.name
    };
    if let Some(intr) = &f.intrinsic {
        let _ = writeln!(out, "define internal {ret_hdr} @{name}({}) nounwind #0 {{", params.join(", "));
        let workers = IntrinsicWorkers { current: worker, all: all_workers };
        emit_intrinsic_function(out, m, f, options, intr, ret_hdr, workers);
        return Ok(());
    }

    let is_exported = f.is_pub
        || f.name == "main"
        || m.entry_points.contains(&f.id)
        || options.wasm_exports.contains(&f.name);
    let linkage = if !is_exported || worker.is_some() {
        "internal "
    } else {
        ""
    };
    let annotation = match &mut debug {
        Some(info) => info.begin_function(f)?,
        None => String::new(),
    };
    let inline_attr = if force_inline {
        " alwaysinline"
    } else if f.name.starts_with("__slime.float_fmt.") {
        // One shared formatter body; keep it out of caller loops and call sites.
        " noinline"
    } else if !is_exported
        && debug.is_none()
        && matches!(options.opt_level, OptLevel::O2 | OptLevel::O3)
        && is_small_inline_hint(f)
    {
        " inlinehint"
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "define {}{} @{}({}) nounwind{inline_attr} #0{annotation} {{",
        linkage,
        ret_hdr,
        name,
        params.join(", ")
    );
    let _ = writeln!(out, "entry_allocas:");
    let folded = if debug.is_none()
        && options.trap_mode != TrapMode::TrapSite
        && options.opt_level == OptLevel::O3
        && is_aarch64_native(options)
    {
        wrapping_fold::rewrite(f)
    } else {
        None
    };
    let f = folded.as_ref().unwrap_or(f);
    let cleanup = worker.map(|w| w.cleanup(m, f));
    let mut em = FnEmitter::new(
        m,
        f,
        options,
        tbaa,
        slice_checks,
        pending_retain_fns,
        sroa_enum_rets,
        layouts,
        trap_table,
        sources,
        trap_sources,
        trap_msgs,
    );
    em.worker = cleanup.as_ref();
    em.fault_inject = fault_inject;
    em.record_files = record_files;
    let loop_plans = if worker.is_none() && debug.is_none() && matches!(options.opt_level, OptLevel::O2 | OptLevel::O3) {
        em.slice_dom.loop_plans.clone()
    } else {
        Vec::new()
    };
    for plan in &loop_plans {
        em.preheader_redirects.insert((plan.preheader, plan.header));
        em.cloned_loop_blocks.extend(plan.blocks.iter().copied());
    }
    for l in &f.locals {
        let lty = storage_type(m, &l.ty, em.view_widths[l.id.index()]);
        if lty != "{}" {
            let _ = writeln!(em.out, "  %l{} = alloca {}", l.id.0, lty);
        }
    }
    if let Some(info) = &mut debug { info.declare_locals(f, &mut em.out); }
    let mut params = abi::Parameters::new(m, options, &f.ret_ty);
    for (i, local) in f.param_locals().iter().enumerate() {
        let lty = llvm_type(m, &local.ty);
        let stack_slice = params.stack_slice(m, &local.ty);
        if lty != "{}" {
            if stack_slice && native_slice_ref(&local.ty, options.target) {
                let _ = writeln!(em.out, "  store ptr %p{i}, ptr %l{i}");
            } else if stack_slice {
                let _ = writeln!(em.out, "  %slice{i} = load %slime.Slice, ptr %p{i}");
                let _ = writeln!(em.out, "  store %slime.Slice %slice{i}, ptr %l{i}");
            } else if native_slice_ref(&local.ty, options.target) {
                let descriptor = view::header(m, &local.ty);
                let _ = writeln!(em.out, "  %slice{i} = alloca {descriptor}");
                let _ = writeln!(em.out, "  store {descriptor} %p{i}, ptr %slice{i}");
                let _ = writeln!(em.out, "  store ptr %slice{i}, ptr %l{i}");
            } else if abi::indirect(m, &local.ty, options).is_some() {
                if is_large_copy_type(m, &local.ty, options.target)
                    && em.place_width(&Place::local(local.id)).is_none()
                {
                    em.emit_copy_type(&format!("%l{i}"), &format!("%p{i}"), &local.ty, None, false);
                } else {
                    let loaded = em.next_tmp();
                    let _ = writeln!(em.out, "  {} = load {}, ptr %p{}", loaded, lty, i);
                    em.store_place(&Place::local(local.id), &format!("%l{i}"), &local.ty, &loaded);
                }
            } else {
                em.store_place(&Place::local(local.id), &format!("%l{i}"), &local.ty, &format!("%p{i}"));
            }
        }
    }
    if options.trap_mode == TrapMode::TrapSite {
        em.saved_depth = Some("%__slime_saved_depth".to_string());
        let _ = writeln!(em.out, "  %__slime_saved_depth = call i32 @__slime_frame_push(i32 {func_table_id})");
        let _ = writeln!(em.out, "  %__slime_depth_ok = icmp ult i32 %__slime_saved_depth, 512");
        let _ = writeln!(
            em.out,
            "  br i1 %__slime_depth_ok, label %__slime_entry_ok, label %__slime_depth_bad{}",
            tbaa.cold_trap_false()
        );
        let _ = writeln!(em.out, "__slime_depth_bad:");
        let _ = writeln!(em.out, "  %__slime_depth_64 = zext i32 %__slime_saved_depth to i64");
        em.cur_span = f.span;
        em.emit_trap_ops(
            TrapCode::OutOfMemory,
            TrapOperandKind::CallDepth,
            "%__slime_depth_64",
            "512",
            "",
            &f.name,
        );
        let _ = writeln!(em.out, "__slime_entry_ok:");
    }
    let _ = writeln!(em.out, "  br label %bb{}", f.entry_block.0);

    let mut outlined_plans = Vec::with_capacity(loop_plans.len());
    let mut outlined_blocks = std::collections::HashSet::new();
    for plan in &loop_plans {
        let info = em.try_outline_slow_loop(plan)?;
        if info.is_some() {
            outlined_blocks.extend(plan.blocks.iter().copied());
        }
        outlined_plans.push(info);
    }
    for block in &f.blocks {
        if outlined_blocks.contains(&block.id.0) {
            continue;
        }
        em.cur_block = Some(block.id.0);
        let _ = writeln!(em.out, "bb{}:", block.id.0);
        for (si, stmt) in block.stmts.iter().enumerate() {
            em.cur_stmt = si;
            em.cur_span = stmt.span();
            let start = em.out.len();
            em.emit_stmt(stmt)?;
            if let Some(info) = &mut debug { info.annotate(&mut em.out, start, stmt.span()); }
        }
        em.cur_span = block.terminator.span();
        let start = em.out.len();
        em.emit_term(&block.terminator)?;
        if !em.borrow_writes.is_empty() || !em.direct_writes.is_empty() {
            return Err(CodegenError::new("foreign element borrow must end at a call"));
        }
        if let Some(info) = &mut debug { info.annotate(&mut em.out, start, block.terminator.span()); }
    }
    for (plan, outlined) in loop_plans.iter().zip(outlined_plans.iter()) {
        em.emit_loop_guard_and_clone(plan, outlined.as_ref())?;
    }
    let inv_trampolines = std::mem::take(&mut em.inv_len_trampolines);
    for ((_src, ebb), (lbl, pairs)) in inv_trampolines {
        let _ = writeln!(em.out, "{lbl}:");
        for (idx_local, slice_local) in pairs {
            let idx_ty = llvm_type(em.m, &em.f.locals[idx_local.index()].ty);
            let idx_v = em.load_local(idx_local);
            let (sptr, sty) = em.emit_place_ptr(&Place::local(slice_local))?;
            let actual_ptr = match sty {
                Type::Ref { .. } => {
                    let p = em.next_tmp();
                    let _ = writeln!(em.out, "  {p} = load ptr, ptr {sptr}");
                    p
                }
                _ => sptr,
            };
            let len_p = em.next_tmp();
            let _ = writeln!(em.out, "  {len_p} = getelementptr %slime.Slice, ptr {actual_ptr}, i32 0, i32 1");
            let len_v = match em.opts.target {
                Target::Native => {
                    let l64 = em.next_tmp();
                    let _ = writeln!(em.out, "  {l64} = load i64, ptr {len_p}");
                    if idx_ty == "i32" {
                        let l32 = em.next_tmp();
                        let _ = writeln!(em.out, "  {l32} = trunc i64 {l64} to i32");
                        l32
                    } else {
                        l64
                    }
                }
                Target::Wasm32 => {
                    let l32 = em.next_tmp();
                    let _ = writeln!(em.out, "  {l32} = load i32, ptr {len_p}");
                    if idx_ty == "i64" {
                        let l64 = em.next_tmp();
                        let _ = writeln!(em.out, "  {l64} = zext i32 {l32} to i64");
                        l64
                    } else {
                        l32
                    }
                }
            };
            let cmp = em.next_tmp();
            let _ = writeln!(em.out, "  {cmp} = icmp ule {idx_ty} {idx_v}, {len_v}");
            let _ = writeln!(em.out, "  call void @llvm.assume(i1 {cmp})");
        }
        let _ = writeln!(em.out, "  br label %bb{ebb}");
    }
    let inv_enter_trampolines = std::mem::take(&mut em.inv_len_enter_trampolines);
    for ((_src, then_bb), (lbl, p_oks)) in inv_enter_trampolines {
        let _ = writeln!(em.out, "{lbl}:");
        for p_ok in p_oks {
            let _ = writeln!(em.out, "  call void @llvm.assume(i1 {p_ok})");
        }
        let _ = writeln!(em.out, "  br label %bb{then_bb}");
    }

    out.push_str(&em.scratch);
    out.push_str(&em.out);
    let _ = writeln!(out, "}}");
    for (bytes, id) in em.literals {
        let n = bytes.len().max(1);
        let (ty, align) = if options.target == Target::Native { ("i8", 1) } else { ("i32", 4) };
        let suffix = if worker.is_some() { ".worker" } else { "" };
        let _ = write!(out, "@.slime.str.{}.{id}{suffix} = private unnamed_addr constant [{n} x {ty}] [", f.id.0);
        if bytes.is_empty() { let _ = write!(out, "{ty} 0"); }
        for (i, byte) in bytes.iter().enumerate() {
            if i > 0 { out.push_str(", "); }
            let _ = write!(out, "{ty} {byte}");
        }
        let _ = writeln!(out, "], align {align}");
    }
    let _ = writeln!(out);
    Ok(())
}

// Worker-specialized calls use the active scope. Parallel reductions must
// also know which callbacks may enter a worker from an ordinary caller.
#[derive(Clone, Copy)]
struct IntrinsicWorkers<'a> {
    current: Option<&'a task_failure::Workers>,
    all: &'a task_failure::Workers,
}

fn emit_intrinsic_function(
    out: &mut String,
    m: &Module,
    f: &Function,
    options: &CodegenOptions,
    intr: &slime_mir::MirIntrinsic,
    ret_hdr: &str,
    workers: IntrinsicWorkers<'_>,
) {
    use slime_mir::MirIntrinsic;
    let target = options.target;
    let is_wasm = target == Target::Wasm32;
    if conc::emit_conc_intrinsic(out, m, f, options, intr, ret_hdr, workers) {
        let _ = writeln!(out, "}}\n");
        return;
    }
    match intr {
        MirIntrinsic::FAsinF32 | MirIntrinsic::FAcosF32 | MirIntrinsic::FAsinF64 | MirIntrinsic::FAcosF64 => {
            let (name, single, ty) = match intr {
                MirIntrinsic::FAsinF32 => ("asin", true, "float"),
                MirIntrinsic::FAcosF32 => ("acos", true, "float"),
                MirIntrinsic::FAsinF64 => ("asin", false, "double"),
                _ => ("acos", false, "double"),
            };
            let symbol = math_symbol(target, name, single);
            let ff = if f.is_fast_math { " fast" } else { "" };
            let _ = writeln!(out, "  %r = call{ff} {ty} @{symbol}({ty} %p0)");
            let _ = writeln!(out, "  ret {ty} %r");
        }
        MirIntrinsic::ExternCall { extern_id, args: ext_modes } => {
            let ext = &m.extern_fns[extern_id.index()];
            let mut call_args = Vec::with_capacity(ext_modes.len());
            let mut scalar_writebacks: Vec<(usize, u32, bool)> = Vec::new();
            for (i, (l, mode)) in f.param_locals().iter().zip(ext_modes.iter()).enumerate() {
                if matches!(l.ty, Type::Unit) {
                    continue;
                }
                let target_lty = llvm_type(m, &ext.params[i]);
                match mode {
                    slime_mir::ExternArgMode::Slice { .. } => {
                        let ptr_tmp = if abi::indirect(m, &l.ty, options).is_some() {
                            let hdr = format!("%ehdr{i}");
                            let _ = writeln!(out, "  {hdr} = load %slime.Slice, ptr %p{i}");
                            let p = format!("%eptr{i}");
                            let _ = writeln!(out, "  {p} = extractvalue %slime.Slice {hdr}, 0");
                            p
                        } else {
                            let p = format!("%eptr{i}");
                            let _ = writeln!(out, "  {p} = extractvalue %slime.Slice %p{i}, 0");
                            p
                        };
                        if target_lty == "ptr" {
                            call_args.push(format!("ptr {ptr_tmp}"));
                        } else {
                            let iv = format!("%eint{i}");
                            let _ = writeln!(out, "  {iv} = ptrtoint ptr {ptr_tmp} to {target_lty}");
                            call_args.push(format!("{target_lty} {iv}"));
                        }
                    }
                    slime_mir::ExternArgMode::ScalarRef { mutable, narrow_bits, signed, .. } => {
                        let pass_ptr = if let Some(bits) = narrow_bits {
                            let align = bits / 8;
                            let slot = format!("%eslot{i}");
                            let _ = writeln!(out, "  {slot} = alloca i{bits}, align {align}");
                            let _ = writeln!(out, "  %ew{i} = load i32, ptr %p{i}");
                            let _ = writeln!(out, "  %en{i} = trunc i32 %ew{i} to i{bits}");
                            let _ = writeln!(out, "  store i{bits} %en{i}, ptr {slot}, align {align}");
                            if *mutable {
                                scalar_writebacks.push((i, *bits, *signed));
                            }
                            slot
                        } else {
                            format!("%p{i}")
                        };
                        if target_lty == "ptr" {
                            call_args.push(format!("ptr {pass_ptr}"));
                        } else {
                            let iv = format!("%eint{i}");
                            let _ = writeln!(out, "  {iv} = ptrtoint ptr {pass_ptr} to {target_lty}");
                            call_args.push(format!("{target_lty} {iv}"));
                        }
                    }
                    slime_mir::ExternArgMode::Direct => {
                        call_args.push(format!("{} %p{i}", llvm_type(m, &l.ty)));
                    }
                }
            }
            let ext_ret = llvm_type(m, &ext.ret);
            if ext_ret == "{}" {
                let _ = writeln!(out, "  call void @{}({})", ext.symbol, call_args.join(", "));
            } else {
                let _ = writeln!(out, "  %rv = call {ext_ret} @{}({})", ext.symbol, call_args.join(", "));
            }
            for (i, bits, signed) in scalar_writebacks {
                let align = bits / 8;
                let ext_op = if signed { "sext" } else { "zext" };
                let _ = writeln!(out, "  %eo{i} = load i{bits}, ptr %eslot{i}, align {align}");
                let _ = writeln!(out, "  %ex{i} = {ext_op} i{bits} %eo{i} to i32");
                let _ = writeln!(out, "  store i32 %ex{i}, ptr %p{i}");
            }
            if ext_ret == "{}" {
                let _ = writeln!(out, "  ret void");
            } else {
                let _ = writeln!(out, "  ret {ext_ret} %rv");
            }
        }
        MirIntrinsic::SharedNew { inner_ty, .. } => {
            let (sz, al) = llvm_type_size_align(m, inner_ty, target);
            let pay_off = slime_mir::align_up(8, al.max(1));
            let total = pay_off.saturating_add(sz);
            let lty = llvm_type(m, inner_ty);
            let _ = writeln!(out, "  %blk = call ptr @__slime_alloc(i64 {total})");
            let _ = writeln!(out, "  store i64 1, ptr %blk, align 8");
            if sz > 0 {
                let _ = writeln!(out, "  %pay = getelementptr i8, ptr %blk, i64 {pay_off}");
                if abi::indirect(m, inner_ty, options).is_some() {
                    let _ = writeln!(out, "  %val = load {lty}, ptr %p0, align {al}");
                    let _ = writeln!(out, "  store {lty} %val, ptr %pay, align {al}");
                } else {
                    let _ = writeln!(out, "  store {lty} %p0, ptr %pay, align {al}");
                }
            }
            let _ = writeln!(out, "  %h = ptrtoint ptr %blk to i64");
            let _ = writeln!(out, "  %res = insertvalue {ret_hdr} undef, i64 %h, 0");
            let _ = writeln!(out, "  ret {ret_hdr} %res");
        }
        MirIntrinsic::SharedClone { .. } => {
            let _ = writeln!(out, "  %h = extractvalue {} %p0, 0", llvm_type(m, &f.locals[0].ty));
            let _ = writeln!(out, "  %blk = inttoptr i64 %h to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %c0 = load i64, ptr %blk, align 8");
                let _ = writeln!(out, "  %c1 = add i64 %c0, 1");
                let _ = writeln!(out, "  store i64 %c1, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  %old = atomicrmw add ptr %blk, i64 1 monotonic, align 8");
            }
            let _ = writeln!(out, "  ret {ret_hdr} %p0");
        }
        MirIntrinsic::SharedGet { inner_ty, .. } => {
            if ret_hdr == "void" {
                let _ = writeln!(out, "  ret void");
            } else {
                let (_, al) = llvm_type_size_align(m, inner_ty, target);
                let pay_off = slime_mir::align_up(8, al.max(1));
                let lty = llvm_type(m, inner_ty);
                let _ = writeln!(out, "  %h = extractvalue {} %p0, 0", llvm_type(m, &f.locals[0].ty));
                let _ = writeln!(out, "  %blk = inttoptr i64 %h to ptr");
                let _ = writeln!(out, "  %pay = getelementptr i8, ptr %blk, i64 {pay_off}");
                let _ = writeln!(out, "  %val = load {lty}, ptr %pay, align {al}");
                let _ = writeln!(out, "  ret {ret_hdr} %val");
            }
        }
        MirIntrinsic::SharedRefCount { .. } => {
            let _ = writeln!(out, "  %h = extractvalue {} %p0, 0", llvm_type(m, &f.locals[0].ty));
            let _ = writeln!(out, "  %blk = inttoptr i64 %h to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %rc = load i64, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  %rc = load atomic i64, ptr %blk acquire, align 8");
            }
            let _ = writeln!(out, "  ret i64 %rc");
        }
        MirIntrinsic::SharedDrop { inner_ty, drop_fn, .. } => {
            let (_, al) = llvm_type_size_align(m, inner_ty, target);
            let pay_off = slime_mir::align_up(8, al.max(1));
            let lty = llvm_type(m, inner_ty);
            let _ = writeln!(out, "  %h = extractvalue {} %p0, 0", llvm_type(m, &f.locals[0].ty));
            let _ = writeln!(out, "  %blk = inttoptr i64 %h to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %prev = load i64, ptr %blk, align 8");
                let _ = writeln!(out, "  %next = sub i64 %prev, 1");
                let _ = writeln!(out, "  store i64 %next, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  %prev = atomicrmw sub ptr %blk, i64 1 acq_rel, align 8");
            }
            let _ = writeln!(out, "  %last = icmp eq i64 %prev, 1");
            let _ = writeln!(out, "  br i1 %last, label %free_blk, label %done");
            let _ = writeln!(out, "free_blk:");
            if let Some(df) = *drop_fn {
                let df_fn = &m.functions[df.index()];
                let _ = writeln!(out, "  %pay = getelementptr i8, ptr %blk, i64 {pay_off}");
                if matches!(df_fn.locals.first().map(|l| &l.ty), Some(Type::Ref { .. }))
                    || abi::indirect(m, inner_ty, options).is_some()
                {
                    let _ = writeln!(out, "  call void @{}(ptr %pay)", df_fn.name);
                } else {
                    let _ = writeln!(out, "  %pval = load {lty}, ptr %pay, align {al}");
                    let _ = writeln!(out, "  call void @{}({lty} %pval)", df_fn.name);
                }
            }
            let _ = writeln!(out, "  call void @__slime_free(ptr %blk)");
            let _ = writeln!(out, "  br label %done");
            let _ = writeln!(out, "done:");
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::FatPtrMake { vtable, data_ty, owned, .. } => {
            let word = if *owned {
                let (sz, al) = llvm_type_size_align(m, data_ty, target);
                let alloc_sz = sz.max(8);
                let lty = llvm_type(m, data_ty);
                let _ = writeln!(out, "  %blk = call ptr @__slime_alloc(i64 {alloc_sz})");
                if sz > 0 {
                    if abi::indirect(m, data_ty, options).is_some() {
                        let _ = writeln!(out, "  %val = load {lty}, ptr %p0, align {al}");
                        let _ = writeln!(out, "  store {lty} %val, ptr %blk, align {al}");
                    } else {
                        let _ = writeln!(out, "  store {lty} %p0, ptr %blk, align {al}");
                    }
                }
                let _ = writeln!(out, "  %dw = ptrtoint ptr %blk to i64");
                "%dw"
            } else {
                let _ = writeln!(out, "  %dw = ptrtoint ptr %p0 to i64");
                "%dw"
            };
            let _ = writeln!(out, "  %f0 = insertvalue {ret_hdr} undef, i64 {word}, 0");
            let _ = writeln!(out, "  %f1 = insertvalue {ret_hdr} %f0, i64 {}, 1", vtable.0);
            let _ = writeln!(out, "  ret {ret_hdr} %f1");
        }
        MirIntrinsic::FatPtrCall { fat_struct, method_index, consumes } => {
            let owned = m.fat_ptr_structs.get(fat_struct).is_some_and(|d| d.owned);
            let fat_lty = llvm_type(m, &f.locals[0].ty);
            let _ = writeln!(out, "  %dw = extractvalue {fat_lty} %p0, 0");
            let _ = writeln!(out, "  %vt = extractvalue {fat_lty} %p0, 1");
            let _ = writeln!(out, "  %dptr = inttoptr i64 %dw to ptr");
            let candidates: Vec<_> = m
                .vtables
                .iter()
                .filter_map(|vt| vt.methods.get(*method_index as usize).map(|&mf| (vt, mf)))
                .collect();
            let _ = write!(out, "  switch i64 %vt, label %bad_vt [");
            for (vt, _) in &candidates {
                let _ = write!(out, " i64 {}, label %vt_{}", vt.id.0, vt.id.0);
            }
            let _ = writeln!(out, " ]");
            let mut phi_arms = Vec::new();
            for (vt, mf) in &candidates {
                let mf_fn = &m.functions[mf.index()];
                let wants_ref = matches!(mf_fn.locals.first().map(|l| &l.ty), Some(Type::Ref { .. }));
                let c_lty = llvm_type(m, &vt.concrete_ty);
                let (_, c_al) = llvm_type_size_align(m, &vt.concrete_ty, target);
                let _ = writeln!(out, "vt_{}:", vt.id.0);
                let mut call_args = Vec::with_capacity(f.param_count);
                if wants_ref || abi::indirect(m, &vt.concrete_ty, options).is_some() {
                    call_args.push("ptr %dptr".to_owned());
                } else {
                    let _ = writeln!(out, "  %dv_{} = load {c_lty}, ptr %dptr, align {c_al}", vt.id.0);
                    call_args.push(format!("{c_lty} %dv_{}", vt.id.0));
                }
                abi::method_arguments(out, m, options, f, mf_fn, vt.id.0, &mut call_args);
                // A consumed closure must release its environment on both paths.
                // Its caller checks the flag after this dispatch stub returns.
                let method = if workers.current.is_some_and(|w| w.contains(*mf)) {
                    call_args.push("ptr %worker_failed".to_owned());
                    format!("__slime.worker.{mf}")
                } else {
                    mf_fn.name.clone()
                };
                if ret_hdr == "void" {
                    let _ = writeln!(out, "  call void @{method}({})", call_args.join(", "));
                } else {
                    let _ = writeln!(
                        out,
                        "  %rv_{} = call {ret_hdr} @{method}({})",
                        vt.id.0,
                        call_args.join(", ")
                    );
                    phi_arms.push(format!("[ %rv_{}, %vt_{} ]", vt.id.0, vt.id.0));
                }
                if *consumes && owned {
                    if let Some(df) = vt.drop_fn {
                        let df_fn = &m.functions[df.index()];
                        let df_ref = matches!(df_fn.locals.first().map(|l| &l.ty), Some(Type::Ref { .. }));
                        if df_ref || abi::indirect(m, &vt.concrete_ty, options).is_some() {
                            let _ = writeln!(out, "  call void @{}(ptr %dptr)", df_fn.name);
                        } else {
                            let _ = writeln!(out, "  %dd_{} = load {c_lty}, ptr %dptr, align {c_al}", vt.id.0);
                            let _ = writeln!(out, "  call void @{}({c_lty} %dd_{})", df_fn.name, vt.id.0);
                        }
                    }
                    let _ = writeln!(out, "  call void @__slime_free(ptr %dptr)");
                }
                let _ = writeln!(out, "  br label %done");
            }
            let _ = writeln!(out, "bad_vt:");
            let _ = writeln!(out, "  call void @llvm.trap()");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "done:");
            if ret_hdr == "void" {
                let _ = writeln!(out, "  ret void");
            } else {
                let _ = writeln!(out, "  %out = phi {ret_hdr} {}", phi_arms.join(", "));
                let _ = writeln!(out, "  ret {ret_hdr} %out");
            }
        }
        MirIntrinsic::FatPtrDrop { fat_struct } => {
            let owned = m.fat_ptr_structs.get(fat_struct).is_some_and(|d| d.owned);
            if !owned {
                let _ = writeln!(out, "  ret void");
            } else {
                let fat_lty = llvm_type(m, &f.locals[0].ty);
                let _ = writeln!(out, "  %dw = extractvalue {fat_lty} %p0, 0");
                let _ = writeln!(out, "  %vt = extractvalue {fat_lty} %p0, 1");
                let _ = writeln!(out, "  %dptr = inttoptr i64 %dw to ptr");
                let drops: Vec<_> = m
                    .vtables
                    .iter()
                    .filter_map(|vt| vt.drop_fn.map(|df| (vt, df)))
                    .collect();
                let _ = write!(out, "  switch i64 %vt, label %do_free [");
                for (vt, _) in &drops {
                    let _ = write!(out, " i64 {}, label %vt_{}", vt.id.0, vt.id.0);
                }
                let _ = writeln!(out, " ]");
                for (vt, df) in &drops {
                    let df_fn = &m.functions[df.index()];
                    let c_lty = llvm_type(m, &vt.concrete_ty);
                    let (_, c_al) = llvm_type_size_align(m, &vt.concrete_ty, target);
                    let _ = writeln!(out, "vt_{}:", vt.id.0);
                    let df_ref = matches!(df_fn.locals.first().map(|l| &l.ty), Some(Type::Ref { .. }));
                    if df_ref || abi::indirect(m, &vt.concrete_ty, options).is_some() {
                        let _ = writeln!(out, "  call void @{}(ptr %dptr)", df_fn.name);
                    } else {
                        let _ = writeln!(out, "  %dv_{} = load {c_lty}, ptr %dptr, align {c_al}", vt.id.0);
                        let _ = writeln!(out, "  call void @{}({c_lty} %dv_{})", df_fn.name, vt.id.0);
                    }
                    let _ = writeln!(out, "  br label %do_free");
                }
                let _ = writeln!(out, "do_free:");
                let _ = writeln!(out, "  call void @__slime_free(ptr %dptr)");
                let _ = writeln!(out, "  ret void");
            }
        }
        _ => {}
    }
    let _ = writeln!(out, "}}\n");
}
