//! Self-contained LLVM 18 IR codegen backend targeting native x86-64 (-O3) and freestanding wasm32.
#![allow(missing_docs)]

pub mod app_adapter;
pub mod cgu;
mod debug;
pub mod driver;
pub mod emit;
pub mod result_main;
mod slice_dom;
pub mod target;
mod tbaa;
mod wasm_math;

pub use app_adapter::{AppAdapterObserver, AppAdapterSpec};
pub use driver::{compile_cr_math_objects, compile_native, compile_wasm, write_trap_sidecar, CompileArtifact};
pub use emit::{emit_module, emit_module_with_sources, CodegenError, CodegenOptions, EmittedModule, OptLevel, Target, TrapMode};
pub use target::{resolve_target_cpu, ResolvedCpu, TargetCpu};
