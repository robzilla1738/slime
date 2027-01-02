use std::fmt::Write as _;

#[path = "ops/mod.rs"]
pub mod ops;
#[path = "facts/mod.rs"]
pub mod facts;
#[path = "simd/mod.rs"]
pub mod simd;
#[path = "profile/mod.rs"]
pub mod profile;
#[path = "calls/mod.rs"]
pub mod calls;
#[path = "runtime/mod.rs"]
pub mod runtime;

use crate::app_adapter::{emit_app_adapter, AppAdapterSpec};
use crate::debug::DebugInfo;
use slime_mir::{
    align_up, check_release_invariants, clean_expr_label, is_internal_temp_name, place_type,
    refinement_operand_for_assert, release_roots, tree_shake, AggregateKind, BinOp, BuildProfile,
    CastKind, ConstValue, Function, LocalId, Module, NarrowShape, Operand, Place, Projection, Rvalue, Span,
    Statement, Terminator, TrapCode, TrapOperandKind, TrapTable, Type, UnOp,
};

pub use facts::layout::{storage_layout, llvm_type_size_align, uses_byval};
pub use simd::compute;
pub(crate) use calls::function::emit_function;
pub(crate) use calls::intrinsics::{emit_intrinsic_function, IntrinsicWorkers};
pub(crate) use calls::{abi, cap_symbols, native_coro, native_memory, task_failure, wasm_coro};
pub(crate) use facts::layout::{
    enum_max_payload_bytes, field_narrow_shape, fmt_f32, fmt_f64, is_large_copy_type, is_zst,
    llvm_const, llvm_type, math_symbol, native_slice_ref, shaped_storage_layout,
    shaped_storage_type, sroa_enum_ret_ty, sroa_enum_words, view_shapes,
};
pub(crate) use facts::types::{
    collect_columns_elem_types_in_ty, collect_funcrefs_in_operand, collect_funcrefs_in_stmt,
    collect_table_elem_types_in_ty, collect_used_columns_elem_types,
    collect_used_table_elem_types, module_mentions_columns_types, module_mentions_slice_types,
    module_mentions_table_types, module_uses_alloc, module_uses_columns, module_uses_tables,
};
pub(crate) use ops::emitter::resolve_site_loc;
pub(crate) use ops::module::emit_module_inner;
pub(crate) use ops::slow_loop::{
    analyze_slow_loop_outline, SlowLoopOutline,
};
pub(crate) use ops::{overflow_elide, view, wrapping_fold};
pub(crate) use profile::mcr::{instrument_default_pool, mcr_bridge_c, mcr_record_shim_c};
pub(crate) use profile::recording_ir;
pub(crate) use profile::record_sites;
pub(crate) use runtime::allocator::{
    emit_allocator, emit_native_allocator, emit_wasm32_libc_shims, HeapObservers,
};
pub(crate) use runtime::slice_checks::emit_slice_check_helpers;
pub(crate) use runtime::tables::{
    emit_drop_helpers, emit_helper_trap, emit_table_helpers_for_type, emit_table_runtime_common,
    table_storage_cols, SoaLayouts, TableCol,
};
pub(crate) use runtime::{buffer, columns, conc, print, table_retain, wasm_sched};


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CoroMode {
    Wasm,
    Native,
}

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
    /// Profile-guided optimization mode (`Off`, `Generate`, or `Use(ProfileData)`).
    pub pgo: profile::PgoMode,
    /// Optional Clang `.profdata` file applied to C runtime objects during `PgoMode::Use`.
    pub pgo_c_profile: Option<std::path::PathBuf>,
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
            pgo: profile::PgoMode::Off,
            pgo_c_profile: None,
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
pub(crate) struct TrapMsgs {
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

type InvLenTrampolineMap =
    std::collections::BTreeMap<(u32, u32), (String, Vec<(LocalId, LocalId)>)>;

pub(crate) struct FnEmitter<'a> {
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
    tracked_stack_bytes: u64,
    // Fixed-size operation scratch belongs in the entry block. An alloca
    // inside a loop would keep growing the stack until function return.
    scratch: String,
    out: String,
    tmp: u32,
    lbl: u32,
    /// Tracks locals that came from `Alloc` so `Drop` frees them (vs non-owning borrows).
    alloc_locals: Vec<bool>,
    /// Entry-block `i64` byte-size slots for `Alloc` locals in modules containing `Secret<T>`.
    alloc_bytes: Vec<Option<String>>,
    /// Byte count produced by the most recent `Rvalue::Alloc` when `m.contains_secrets` is true.
    last_alloc_bytes: Option<String>,
    view_shapes: Vec<Option<NarrowShape>>,
    direct_writes: Vec<view::Writeback>,
    borrow_writes: Vec<view::Writeback>,
    borrow_shapes: std::collections::HashMap<LocalId, Option<NarrowShape>>,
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
    pub(crate) pgo_gen: Option<&'a profile::instrument::PgoGenPlan>,
    pub(crate) pgo_use: Option<&'a profile::apply::PgoApply>,
    pub(crate) coro_mode: Option<CoroMode>,
    pub(crate) canonical_float_regs: std::collections::HashSet<String>,
    pub(crate) canonical_float_locals: std::collections::HashSet<LocalId>,
}

struct OutlineCtx {
    loop_blocks: std::collections::HashSet<u32>,
    exit_blocks: Vec<u32>,
    has_return: bool,
    live_out_len: usize,
    ret_lty: String,
    out_ty: String,
}
