//! Self-contained LLVM 18 IR codegen backend targeting native x86-64 (-O3) and freestanding wasm32.
#![allow(missing_docs)]

#[path = "../../../tools/toolchain/compiler.rs"]
pub mod compiler;
mod debug;
pub mod containment;
mod limits;
#[path = "runtime/cgu.rs"]
pub mod cgu;
pub mod driver;
pub mod emit;
pub mod freestanding;
pub mod runtime_embeds;
pub mod targets;
mod wasm_math;

pub use emit::calls::{app_adapter, result_main};
pub use emit::{calls, facts, ops, profile, runtime, simd};
pub(crate) use emit::facts::{slice_dom, tbaa};
pub use emit::facts::target;

pub use app_adapter::{AppAdapterObserver, AppAdapterSpec};
pub use driver::{compile_cr_math_objects, compile_native, compile_wasm, llvm_ir_needs_libm, write_trap_sidecar, CompileArtifact};
pub use emit::{emit_module, emit_module_with_sources, CodegenError, CodegenOptions, EmittedModule, OptLevel, Target, TrapMode};
pub use target::{resolve_target_cpu, ResolvedCpu, TargetCpu};
pub use targets::{lookup_target, resolve_target, LinkMode, SupportTier, TargetDescriptor, UsizeRule};
