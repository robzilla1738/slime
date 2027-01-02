//! Lowering from type-checked Slime HIR to:
//! - Typed CFG MIR ([`slime_mir::Module`]) via [`lower_to_mir`] / [`lower_to_mir_with_profile`],
//! - Unified CPU/GPU shader IR ([`slime_gpu::GpuModule`]) via [`lower_to_gpu`],
//! - Interop ABI specification ([`slime_interop::ExportModule`]) via [`lower_to_interop`],
//! - Application host contract ([`AppDescriptor`]) via [`generate_app_descriptor`].

mod app_descriptor;
pub mod comptime_eval;
mod comptime_layout;
pub mod compute_graph;
pub mod expand;
mod gpu;
pub mod gpu_from_mir;
mod interop_lower;
mod lower_embeds {
    include!(concat!(env!("OUT_DIR"), "/lower_embeds.rs"));
}
mod mir_lower;

pub use app_descriptor::{
    generate_app_descriptor, validate_against_wasm_exports, AppDescriptor, InputFieldDesc,
    ObserveExport, SoaColumnDesc, APP_DESCRIPTOR_ABI_VERSION,
};
pub use gpu::{gpu_diagnostic, lower_to_gpu, summarize_gpu_entries, GpuEntrySummary};
pub use compute_graph::{
    compile_mir_fn_to_gpu, compile_pipeline_from_source, compile_pipeline_from_source_for_target,
    lower_explicit_pipeline, CompiledPipeline, PipelineLowerError,
};
pub use gpu_from_mir::{line_col_for_offset, lower_mir_fn_to_gpu, GpuMirError, LoweredMirKernel};
pub use interop_lower::{inspect_type, lower_exports_to_interop, lower_to_interop};
pub use mir_lower::{
    build_mir_fn_index, has_unique_fn_keys, lower_to_mir, lower_to_mir_in_place_same_bindings,
    lower_to_mir_reusing, lower_to_mir_reusing_owned, lower_to_mir_reusing_same_bindings,
    lower_to_mir_reusing_same_bindings_indexed, lower_to_mir_with_embed_root,
    lower_to_mir_with_profile, lower_to_mir_with_sharing, snapshot_fn_meta, InPlaceMirOutcome,
    MirFnIndex, MirReuse, MirReuseOwned, MirSameBindings, PrevFnMeta,
};
pub use mir_lower::generic_sharing::{
    report_call_dispatch, share_generic_bodies, CallDispatchKind, CallDispatchSite, CopyReason,
    DispatchReport, SizeLedger, SizeLedgerEntry,
};

/// Controls how calls to user-declared capabilities bound by `with { Cap: p }`
/// lower to MIR (default `Direct`: zero-cost direct calls, zero host dispatch).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UserCapIoMode {
    /// Emit direct static calls to the concrete provider's methods (zero overhead).
    #[default]
    Direct,
    /// Emit direct calls plus a `RecordCap` hook so calls are replayable offline.
    Record,
    /// Replace calls with `Statement::CapabilityCall` for offline transcript replay.
    Replay,
}

thread_local! {
    static USER_CAP_IO_MODE: std::cell::Cell<UserCapIoMode> =
        const { std::cell::Cell::new(UserCapIoMode::Direct) };
}

/// Runs `f` with the selected [`UserCapIoMode`], restoring the previous mode on exit.
pub fn with_user_cap_io_mode<R>(mode: UserCapIoMode, f: impl FnOnce() -> R) -> R {
    struct ModeGuard(UserCapIoMode);
    impl Drop for ModeGuard {
        fn drop(&mut self) {
            USER_CAP_IO_MODE.with(|m| m.set(self.0));
        }
    }
    let prev = USER_CAP_IO_MODE.with(|m| {
        let old = m.get();
        m.set(mode);
        old
    });
    let _guard = ModeGuard(prev);
    f()
}

pub(crate) fn current_user_cap_io_mode() -> UserCapIoMode {
    USER_CAP_IO_MODE.with(std::cell::Cell::get)
}

#[derive(Clone, Default)]
struct DeclaredResources {
    default: Option<std::collections::BTreeSet<String>>,
    by_file: Vec<(FileId, std::collections::BTreeSet<String>)>,
}

thread_local! {
    static DECLARED_RESOURCES: std::cell::RefCell<DeclaredResources> =
        const { std::cell::RefCell::new(DeclaredResources {
            default: None,
            by_file: Vec::new(),
        }) };
}

/// Runs `f` with the manifest-declared `resources` allowlist active for `comptime { ... }`
/// evaluations, restoring the previous allowlist on exit.
pub fn with_declared_resources<R>(
    resources: Option<std::collections::BTreeSet<String>>,
    f: impl FnOnce() -> R,
) -> R {
    with_declared_resources_by_file(Vec::new(), resources, f)
}

/// Runs `f` with per-file (per-package) `resources` allowlists active for `comptime { ... }`
/// evaluations, falling back to `default` for files without an explicit entry.
pub fn with_declared_resources_by_file<R>(
    by_file: Vec<(FileId, std::collections::BTreeSet<String>)>,
    default: Option<std::collections::BTreeSet<String>>,
    f: impl FnOnce() -> R,
) -> R {
    struct Guard(DeclaredResources);
    impl Drop for Guard {
        fn drop(&mut self) {
            DECLARED_RESOURCES.with(|r| *r.borrow_mut() = std::mem::take(&mut self.0));
        }
    }
    let next = DeclaredResources { default, by_file };
    let prev = DECLARED_RESOURCES.with(|r| std::mem::replace(&mut *r.borrow_mut(), next));
    let _guard = Guard(prev);
    f()
}

pub(crate) fn current_declared_resources_for(
    file: FileId,
) -> Option<std::collections::BTreeSet<String>> {
    DECLARED_RESOURCES.with(|r| {
        let g = r.borrow();
        g.by_file
            .iter()
            .find(|(fid, _)| *fid == file)
            .map(|(_, s)| s.clone())
            .or_else(|| g.default.clone())
    })
}

use slime_check::{CheckResult, PointerWidth};
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module_for_target, HirModule, ModuleId};

/// Compiler build profile controlling release invariants and dev-only stripping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BuildProfile {
    /// Development build: lowers `test` blocks and permits opt-in `Replay.*` dev APIs.
    #[default]
    Dev,
    /// Shipping release build: omits all `test` blocks and rejects reachable dev-only `Replay.*` APIs.
    Release,
}

impl BuildProfile {
    /// Stable lowercase identifier for manifests and JSON descriptors.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Release => "release",
        }
    }
}

/// Parses, resolves to HIR, and type-checks a Slime source string.
pub fn compile_source(source: &str) -> Result<(HirModule, CheckResult), Vec<Diagnostic>> {
    compile_source_for_target(source, PointerWidth::W64)
}

/// Checks source with the pointer width of the selected build target.
pub fn compile_source_for_target(
    source: &str,
    pointer_width: PointerWidth,
) -> Result<(HirModule, CheckResult), Vec<Diagnostic>> {
    compile_source_for_target_with_edition(source, pointer_width, slime_syntax::Edition::V05)
}

/// Checks source with an explicit [`slime_syntax::Edition`] (`V04` or `V05`).
pub fn compile_source_with_edition(
    source: &str,
    edition: slime_syntax::Edition,
) -> Result<(HirModule, CheckResult), Vec<Diagnostic>> {
    compile_source_for_target_with_edition(source, PointerWidth::W64, edition)
}

/// Checks source with explicit pointer width and [`slime_syntax::Edition`].
pub fn compile_source_for_target_with_edition(
    source: &str,
    pointer_width: PointerWidth,
    edition: slime_syntax::Edition,
) -> Result<(HirModule, CheckResult), Vec<Diagnostic>> {
    compile_source_with_target_context(source, pointer_width, edition, None)
}

/// Checks source with an explicit target/capability/feature [`slime_syntax::targets::TargetContext`].
pub fn compile_source_with_target_context(
    source: &str,
    pointer_width: PointerWidth,
    edition: slime_syntax::Edition,
    target_context: Option<slime_syntax::targets::TargetContext>,
) -> Result<(HirModule, CheckResult), Vec<Diagnostic>> {
    compile_source_inner(source, pointer_width, edition, target_context, None)
}

/// Checks an embedded `std/<name>.slime` module under its own edition with built-in inherent
/// `impl` permission (matching `slime_hir::lower_std_module_for_target`).
pub fn compile_std_source_for_target_with_edition(
    name: &str,
    source: &str,
    pointer_width: PointerWidth,
    edition: slime_syntax::Edition,
) -> Result<(HirModule, CheckResult), Vec<Diagnostic>> {
    compile_source_inner(source, pointer_width, edition, None, Some(name))
}

fn compile_source_inner(
    source: &str,
    pointer_width: PointerWidth,
    edition: slime_syntax::Edition,
    target_context: Option<slime_syntax::targets::TargetContext>,
    std_module: Option<&str>,
) -> Result<(HirModule, CheckResult), Vec<Diagnostic>> {
    let expanded = expand::expand_source(
        source,
        pointer_width,
        edition,
        None,
        None,
        comptime_eval::ComptimeLimits::default(),
    )?;
    let parsed = slime_syntax::parse_with_edition(FileId(0), &expanded.source, edition);
    if parsed.diagnostics.has_errors() {
        return Err(expand::remap_expanded_diagnostics(
            &expanded,
            parsed.diagnostics.into_vec(),
        ));
    }
    let mut hir = match std_module {
        Some(name) => {
            slime_hir::lower_std_module_for_target(ModuleId(0), name, &parsed.module, pointer_width)
        }
        None => lower_module_for_target(ModuleId(0), &parsed.module, pointer_width),
    };
    hir.target_context = target_context;
    let mut hir_diags = hir.diagnostics.as_slice().to_vec();
    slime_hir::check_unresolved_imports(&hir, &mut hir_diags);
    if hir_diags.iter().any(|d| d.severity == slime_diagnostics::Severity::Error) {
        return Err(expand::remap_expanded_diagnostics(&expanded, hir_diags));
    }
    let check = slime_check::check_module_for_target_with_edition(&hir, pointer_width, edition);
    if check.diagnostics.has_errors() {
        return Err(expand::remap_expanded_diagnostics(
            &expanded,
            check.diagnostics.into_vec(),
        ));
    }
    Ok((hir, check))
}

/// One-shot compilation from Slime source text to a typed MIR module (`BuildProfile::Dev`).
pub fn compile_to_mir(name: &str, source: &str) -> Result<slime_mir::Module, Vec<Diagnostic>> {
    let (hir, check) = compile_source(source)?;
    lower_to_mir(name, &hir, &check)
}

/// One-shot compilation from Slime source text to a typed MIR module under an explicit profile.
pub fn compile_to_mir_with_profile(
    name: &str,
    source: &str,
    profile: BuildProfile,
) -> Result<slime_mir::Module, Vec<Diagnostic>> {
    compile_to_mir_for_target(name, source, profile, PointerWidth::W64)
}

/// Compiles for a concrete target before erasing pointer-sized types in MIR.
pub fn compile_to_mir_for_target(
    name: &str,
    source: &str,
    profile: BuildProfile,
    pointer_width: PointerWidth,
) -> Result<slime_mir::Module, Vec<Diagnostic>> {
    compile_to_mir_for_target_with_edition(name, source, profile, pointer_width, slime_syntax::Edition::V05)
}

/// Compiles with explicit profile, pointer width, and [`slime_syntax::Edition`].
pub fn compile_to_mir_for_target_with_edition(
    name: &str,
    source: &str,
    profile: BuildProfile,
    pointer_width: PointerWidth,
    edition: slime_syntax::Edition,
) -> Result<slime_mir::Module, Vec<Diagnostic>> {
    let (hir, check) = compile_source_for_target_with_edition(source, pointer_width, edition)?;
    lower_to_mir_with_profile(name, &hir, &check, profile)
}

/// Compiles with explicit profile, edition, and target/capability/feature context.
pub fn compile_to_mir_with_target_context(
    name: &str,
    source: &str,
    profile: BuildProfile,
    edition: slime_syntax::Edition,
    target_context: slime_syntax::targets::TargetContext,
) -> Result<slime_mir::Module, Vec<Diagnostic>> {
    let pointer_width = if target_context.profile.pointer_width == 32 {
        PointerWidth::W32
    } else {
        PointerWidth::W64
    };
    let (hir, check) =
        compile_source_with_target_context(source, pointer_width, edition, Some(target_context))?;
    lower_to_mir_with_profile(name, &hir, &check, profile)
}

/// One-shot compilation from Slime source text to a GPU shader module.
pub fn compile_to_gpu(name: &str, source: &str) -> Result<slime_gpu::GpuModule, Vec<Diagnostic>> {
    let (hir, check) = compile_source(source)?;
    lower_to_gpu(name, &hir, &check)
}

/// One-shot compilation from Slime source text to an interop ABI export module.
pub fn compile_to_interop(
    name: &str,
    source: &str,
) -> Result<slime_interop::ExportModule, Vec<Diagnostic>> {
    let (hir, check) = compile_source(source)?;
    lower_to_interop(name, &hir, &check)
}

fn map_mir_diagnostics(errors: Vec<slime_mir::MirDiagnostic>) -> Vec<Diagnostic> {
    errors
        .into_iter()
        .map(|error| {
            let span = error.span;
            let location = slime_diagnostics::Span::new(FileId(span.file), span.start, span.end);
            let context = error.func.map_or_else(
                || "in this expression".to_owned(),
                |name| format!("in function `{name}`"),
            );
            let mut diagnostic = Diagnostic::error(error.message)
                .with_code(error.code)
                .with_primary(location, context);
            for (span, label) in error.secondary {
                let location = slime_diagnostics::Span::new(FileId(span.file), span.start, span.end);
                diagnostic = diagnostic.with_secondary(location, label);
            }
            diagnostic.notes = error.notes;
            diagnostic
        })
        .collect()
}

/// Validates all `@gpu` and `@cpu_gpu` functions in `module` against `profile`.
pub fn check_gpu_mir_for_target(
    module: &slime_mir::Module,
    profile: slime_mir::GpuTargetProfile,
) -> Result<(), Vec<Diagnostic>> {
    slime_mir::check_gpu_for_target(module, profile)
        .map(|_| ())
        .map_err(map_mir_diagnostics)
}

/// Run the same ownership, effect and MIR checks for editor, CLI and package builds.
/// Successful verification also inserts the drops required for execution.
pub fn verify_mir(module: &mut slime_mir::Module) -> Result<(), Vec<Diagnostic>> {
    verify_mir_reusing(module, &[])
}

/// Target-parameterized counterpart to [`verify_mir`] enforcing `profile` for
/// `@gpu` and `@cpu_gpu` functions.
pub fn verify_mir_for_gpu_target(
    module: &mut slime_mir::Module,
    profile: slime_mir::GpuTargetProfile,
) -> Result<(), Vec<Diagnostic>> {
    verify_mir_reusing_for_gpu_target(module, &[], profile)
}

/// Verify a revision whose selected functions were already verified with
/// matching module contracts in the previous revision.
pub fn verify_mir_reusing(
    module: &mut slime_mir::Module,
    reused: &[slime_mir::FuncId],
) -> Result<(), Vec<Diagnostic>> {
    slime_mir::verify_all_reusing(module, reused)
        .map(|_| ())
        .map_err(map_mir_diagnostics)
}

/// Incremental counterpart to [`verify_mir_for_gpu_target`].
pub fn verify_mir_reusing_for_gpu_target(
    module: &mut slime_mir::Module,
    reused: &[slime_mir::FuncId],
    profile: slime_mir::GpuTargetProfile,
) -> Result<(), Vec<Diagnostic>> {
    slime_mir::verify_all_reusing_for_gpu_target(module, reused, profile)
        .map(|_| ())
        .map_err(map_mir_diagnostics)
}
