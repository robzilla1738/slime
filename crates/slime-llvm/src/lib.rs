//! Self-contained LLVM 18 IR codegen backend targeting native x86-64 (-O3) and freestanding wasm32.
#![allow(missing_docs)]

pub mod driver;
pub mod emit;

pub use driver::{compile_native, compile_wasm, CompileArtifact};
pub use emit::{emit_module, CodegenError, CodegenOptions, EmittedModule, OptLevel, Target, TrapMode};
