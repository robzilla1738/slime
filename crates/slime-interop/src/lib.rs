//! Slime interop, ABI code generation, binary size analysis, and `@budget` enforcement.
//!
//! This crate powers:
//! - Drop-in TypeScript declarations (`.d.ts`) and zero-dependency ES module wrappers (`.mjs`)
//!   targeting `runtime/slime-rt-web/slime_host.mjs`.
//! - Self-contained C11 / C++17 headers (`.h`) matching `runtime/slime-rt-c/slime_rt.h`
//!   with compile-time size, alignment, and offset assertions.
//! - Pure-Rust WebAssembly, ELF and Mach-O binary section analyzers (`slime size`).
//! - Strict `@budget(binary_kb <= N)` and `@budget(wasm_gz_kb <= N)` enforcement.

pub mod abi;
pub mod audio_abi;
pub mod audit;
pub mod bind;
pub mod c_emit;
pub mod clap_emit;
pub mod coff_size;
pub mod cost_report;
pub mod elf_size;
pub mod fixtures;
mod macho_size;
pub mod rust_bind;
pub mod rust_emit;
pub mod size_report;
mod slime_wasm;
pub use slime_wasm::Passing;
pub mod swift_emit;
pub mod ts_emit;
pub mod wasm_size;
pub mod worklet_emit;

pub use abi::{
    check_abi_compatibility, c_symbol_name, pack_abi_version, AbiEnum, AbiEnumVariant, AbiError,
    AbiField, AbiFunc, AbiIncompatibility, AbiParam, AbiStruct, AbiType, BudgetDecl, EnumId,
    ExportModule, FieldLayout, HandleId, OpaqueHandle, StructId, TargetAbi, TrapCode, TypeLayout,
    VariantLayout, SLIME_ABI_VERSION, SLIME_ABI_VERSION_MAJOR, SLIME_ABI_VERSION_MINOR,
    SLIME_ABI_VERSION_PATCH,
};
pub use audio_abi::{
    emit_audio_manifest_json, extract_audio_contract, verify_audio_no_alloc, AudioAbiError,
    AudioContract, AudioFieldLayout, AudioParamKind, AudioParamSpec, AudioStructLayout,
    AUDIO_ABI_VERSION, DSP_CMD_ALL_NOTES_OFF, DSP_CMD_NOTE_OFF, DSP_CMD_NOTE_ON,
    DSP_CMD_SET_PARAM,
};
pub use audit::{
    build_audit_report, format_audit_human, format_audit_json, AuditFidelity, AuditPackage,
    AuditParam, AuditReport, AuditSymbol, PointerKind, AUDIT_SCHEMA_VERSION,
};
pub use bind::{
    bind_header, bind_header_to_package, parse_clang_ast_json, BindError, BindOptions,
    BoundConstant, BoundEnum, BoundField, BoundFunc, BoundHeader, BoundParam, BoundResult,
    BoundStruct, BoundTypedef, CType, LinearHandlePair, SkippedDecl, StructLayoutInfo,
};
pub use c_emit::{emit_c_header, emit_cpp_header, emit_slime_c_header, emit_slime_cpp_header, validate_c_names, CEmitOptions};
pub use clap_emit::{emit_clap_descriptor_header, ClapEmitOptions};
pub use coff_size::{
    is_coff_archive, is_coff_object, is_pe_executable, parse_coff_archive_size,
    parse_coff_function_symbols, parse_coff_size, CoffFunctionSymbol,
    parse_pe_size,
};
pub use cost_report::{
    build_enum_layout_report, build_html_bundle_why_report, build_size_why_report,
    build_struct_layout_report, format_allocation_report_human, format_allocation_report_json,
    format_size_why_human, format_size_why_json, format_type_layout_human, format_type_layout_json,
    suggested_alternative_for, AllocationChain, AllocationReport, ByteCategory, CallHop,
    CategoryBytes, ControlledRelinkDelta, ExportedAbiSummary, FieldCostEntry, GpuLayoutSummary,
    InclusionReason, InspectTarget, OwnershipCostEntry, OwnershipCostKind, SizeWhyReport,
    TypeLayoutReport, COST_REPORT_SCHEMA_VERSION,
};
pub use elf_size::{parse_elf_size, ElfSection, ElfSizeError, ElfSizeReport};
pub use macho_size::parse_macho_size;
pub use rust_bind::{
    bind_rust_crate_from_json, RustBindError, RustBindOptions, RustBindReport, RustBoundCrate,
    RustSkippedItem, R_BIND_CLOSURE_PARAM, R_BIND_CONST_GENERIC, R_BIND_C_VARIADIC,
    R_BIND_DECL_MACRO, R_BIND_DYN_TRAIT, R_BIND_EXTERN_TYPE, R_BIND_GAT, R_BIND_GENERIC_FN,
    R_BIND_GENERIC_TYPE, R_BIND_HRTB, R_BIND_I128, R_BIND_LIFETIME_RETURN, R_BIND_NO_PUBLIC_ITEMS,
    R_BIND_OPAQUE_IMPL_TRAIT, R_BIND_PROC_MACRO, R_BIND_RAW_PTR, R_BIND_TRAIT_FEATURE,
    R_BIND_UNSAFE_ITEM,
};
pub use rust_emit::{emit_rust_cartridge, RustCartridgeFiles, RustEmitOptions};
pub use size_report::{
    build_byte_ledger, diff_size_reports, evaluate_budgets, evaluate_byte_budgets,
    format_ledger_json, format_size_diff_human, format_size_diff_json, format_size_json,
    format_size_table, BudgetCheck, BudgetOutcome, ByteBudget, ByteBudgetCheck, ByteBudgetOutcome,
    ByteLedger, ByteLedgerEntry, SectionEntry, SizeDelta, SizeDiff, SizeChecks, SizeKind, SizeReport,
    SymbolSize, DECIMAL_MB_BYTES,
};
pub use swift_emit::{
    emit_module_map, emit_swift_wrapper, SwiftEmitOptions, SwiftMetalBinding, SwiftShaderEntry,
    SwiftShaderInfo, SwiftVertexColumn,
};
pub use ts_emit::{emit_mjs_wrapper, emit_slime_mjs_wrapper, emit_ts_declarations, TsEmitOptions};
pub use wasm_size::{
    gzip_len, measure_asset, parse_wasm_size, WasmFunctionSize, WasmSection, WasmSizeError, WasmSizeReport,
};
pub use worklet_emit::{emit_worklet_cartridge, WorkletFiles, SPSC_HEADER_BYTES};
