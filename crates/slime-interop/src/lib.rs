//! Slime interop, ABI code generation, binary size analysis, and `@budget` enforcement.
//!
//! This crate powers:
//! - Drop-in TypeScript declarations (`.d.ts`) and zero-dependency ES module wrappers (`.mjs`)
//!   targeting `runtime/slime-rt-web/slime_host.mjs`.
//! - Self-contained C11 / C++17 headers (`.h`) matching `runtime/slime-rt-c/slime_rt.h`
//!   with compile-time size, alignment, and offset assertions.
//! - Pure-Rust WebAssembly and ELF binary section analyzers (`slime size`).
//! - Strict `@budget(binary_kb <= N)` and `@budget(wasm_gz_kb <= N)` enforcement.

pub mod abi;
pub mod c_emit;
pub mod elf_size;
pub mod fixtures;
pub mod size_report;
pub mod ts_emit;
pub mod wasm_size;

pub use abi::{
    AbiEnum, AbiEnumVariant, AbiError, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType,
    BudgetDecl, EnumId, ExportModule, FieldLayout, HandleId, OpaqueHandle, StructId,
    TargetAbi, TrapCode, TypeLayout, VariantLayout,
};
pub use c_emit::{emit_c_header, CEmitOptions};
pub use elf_size::{parse_elf_size, ElfSection, ElfSizeError, ElfSizeReport};
pub use size_report::{
    evaluate_budgets, format_size_json, format_size_table, BudgetCheck, BudgetOutcome,
    SectionEntry, SizeKind, SizeReport, SymbolSize,
};
pub use ts_emit::{emit_mjs_wrapper, emit_ts_declarations, TsEmitOptions};
pub use wasm_size::{
    gzip_len, parse_wasm_size, WasmFunctionSize, WasmSection, WasmSizeError, WasmSizeReport,
};
