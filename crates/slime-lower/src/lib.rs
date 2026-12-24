//! Lowering from type-checked Slime HIR to:
//! - Typed CFG MIR ([`slime_mir::Module`]) via [`lower_to_mir`],
//! - Unified CPU/GPU shader IR ([`slime_gpu::GpuModule`]) via [`lower_to_gpu`],
//! - Interop ABI specification ([`slime_interop::ExportModule`]) via [`lower_to_interop`].

mod gpu_lower;
mod interop_lower;
mod mir_lower;

pub use gpu_lower::lower_to_gpu;
pub use interop_lower::lower_to_interop;
pub use mir_lower::lower_to_mir;

use slime_check::{check_module, CheckResult};
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module, HirModule, ModuleId};
use slime_syntax::parse;

/// Parses, resolves to HIR, and type-checks a Slime source string.
pub fn compile_source(
    source: &str,
) -> Result<(HirModule, CheckResult), Vec<Diagnostic>> {
    let parsed = parse(FileId(0), source);
    if parsed.diagnostics.has_errors() {
        return Err(parsed.diagnostics.into_vec());
    }
    let hir = lower_module(ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return Err(hir.diagnostics.into_vec());
    }
    let check = check_module(&hir);
    if check.diagnostics.has_errors() {
        return Err(check.diagnostics.into_vec());
    }
    Ok((hir, check))
}

/// One-shot compilation from Slime source text to a typed MIR module.
pub fn compile_to_mir(name: &str, source: &str) -> Result<slime_mir::Module, Vec<Diagnostic>> {
    let (hir, check) = compile_source(source)?;
    lower_to_mir(name, &hir, &check)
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
