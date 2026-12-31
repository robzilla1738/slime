//! Select the native linkage contract before staging the module and runtime.
use super::{
    compile_native_inner, lookup_target, CodegenError, CodegenOptions, CompileArtifact, Harness,
    LinkMode, NativeUnits,
};
use std::path::Path;

fn default_link_mode(options: &CodegenOptions) -> LinkMode {
    lookup_target(&options.native_triple).map_or(LinkMode::Dynamic, |desc| desc.default_link_mode)
}

/// Like [`super::compile_native_staged`], with optional parallel LLVM code generation.
#[allow(clippy::too_many_arguments)]
pub fn compile_native_with_units(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
    record_enabled: bool,
    extra_link_libs: &[String],
    published_path: &Path,
    units: Option<&dyn NativeUnits>,
) -> Result<CompileArtifact, CodegenError> {
    compile_native_with_link_mode(
        llvm_ir,
        out_path,
        options,
        harness_c,
        record_enabled,
        extra_link_libs,
        published_path,
        units,
        default_link_mode(options),
    )
}

/// Like [`compile_native_with_units`], explicitly selecting static or dynamic linking
/// and validating against Slime's target descriptor matrix.
#[allow(clippy::too_many_arguments)]
pub fn compile_native_with_link_mode(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
    record_enabled: bool,
    extra_link_libs: &[String],
    published_path: &Path,
    units: Option<&dyn NativeUnits>,
    link_mode: LinkMode,
) -> Result<CompileArtifact, CodegenError> {
    compile_native_inner(
        llvm_ir,
        out_path,
        options,
        Harness::Host(harness_c),
        record_enabled,
        extra_link_libs,
        published_path,
        units,
        link_mode,
    )
}

/// Compile the CLI's temporary native run with a compiler-owned entry point.
/// This entry is for closed programs with no foreign declarations, external
/// libraries or user harness. Use [`super::compile_native`] for an external C host.
pub fn compile_native_run(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness: &str,
) -> Result<CompileArtifact, CodegenError> {
    compile_native_inner(
        llvm_ir,
        out_path,
        options,
        Harness::Run(harness),
        false,
        &[],
        out_path,
        None,
        default_link_mode(options),
    )
}
