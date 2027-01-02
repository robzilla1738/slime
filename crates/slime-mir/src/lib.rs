//! Typed CFG Mid-Level IR and static safety verification passes for Slime.
#![allow(missing_docs)]

pub mod autodiff;
pub mod borrow;
pub mod bounds;
pub mod cleanup;
pub mod containment;
pub mod limits;
pub use limits::{
    analyze_call_depth, checked_alloc_bytes, AllocError, AllocErrorKind, CallDepthPlan,
    MemoryBudget, MemoryBudgetStats, MemoryScopeToken, DEFAULT_MAX_CALL_DEPTH,
    DEFAULT_MAX_STACK_BYTES, DEFAULT_TASK_STACK_INITIAL_BYTES, DEFAULT_TASK_STACK_MAX_BYTES,
    STACK_FRAME_TRACK_THRESHOLD_BYTES, UNLIMITED_MEMORY_BYTES,
};
pub mod ops;
pub mod passes;
pub mod gpu;
pub mod graph;
pub mod handles;
pub mod ir;
pub mod layout;
pub mod layout_facts;
pub mod no_alloc;
pub mod opt;
pub mod opt_verify;
pub mod ownership;
pub mod release;
pub mod semantics;
pub mod shake;
pub mod simd;
pub mod span;
pub mod trap;
pub mod trusted;
pub mod types;
pub mod verify;

pub use gpu::{
    check_gpu, check_gpu_for_target, check_gpu_roots_for_target, GpuEntryReport, GpuReport,
    GpuTargetProfile,
};
pub use ir::{
    AggregateKind, BasicBlock, BinOp, CastKind, ConstValue, ExternArgMode, ExternFnDef, FatPtrDef,
    ForallParam, ForallType, ForallVariantDef, ForkGpuKernel, Function, GlobalDef, LocalDecl, MirIntrinsic, HandleOp,
    Module, Operand, ParIndexBase, ParWriteMeta, Place, PrintFormat, Projection, Rvalue, Statement, TableMetric,
    Terminator, UnOp, VtableDef,
};
pub use layout::{
    check_external_layout_stability, compute_struct_layout, compute_table_soa_layout,
    derive_layout_observability, describe_layout, describe_table_layout, type_size_align,
    validate_private_rep_change, FieldDescriptor, LayoutDescriptor, LayoutDiagnostic,
    LayoutObservability, LayoutVisibility, PaddingRegion, StorageLayoutKind,
};
pub use layout_facts::{
    analyze_field_usage, check_stable_slot, derive_graph_nonalias_facts, derive_layout_facts,
    derive_nonalias_facts, derive_range_facts, derive_stable_index_range_facts,
    derive_tiled_range_facts, FieldUsage, FieldUsageSummary, LayoutFacts, NonaliasFact,
    NonaliasKind, RangeFact, RangeOrigin,
};
pub use no_alloc::check_no_alloc;
pub use ownership::{check_and_insert_drops, places_conflict, OwnershipReport};
pub use release::{check_release_invariants, is_test_or_dev_fn, release_roots};
pub use semantics::{
    contract_widens, format_matrix_markdown, infer_mir_contract,
    infer_mir_contracts, verify_semantic_contracts, AllocationFact, BackendKind, Certainty,
    ContractVisibility, DisjointFact, Fact, FactOrigin, FunctionContract, SemanticsMatrixEntry,
    SupportLevel, SuspensionFact, TargetFact, TransferObligation, TransferRequirement,
    TransferStatus, SEMANTIC_CONTRACT_VERSION, CROSS_BACKEND_SEMANTICS_MATRIX,
};
pub use shake::{tree_shake, ShakeStats};
pub use simd::{lane_scalar_type_bits, lanes_metadata_for, validate_lanes_metadata, LanesMetadata};
pub use span::{DiagSeverity, MirDiagnostic, Span};
pub use trap::{
    clean_expr_label, default_trap_message, format_trap_detail, format_trap_float,
    format_trap_report, is_internal_temp_name, pack_pair_u32, refinement_operand_for_assert,
    TrapFrame, TrapFuncEntry, TrapOperandKind, TrapSiteEntry, TrapSiteId, TrapTable,
    TRAP_SITE_NONE,
};
pub use types::{
    align_up, BlockId, BuildProfile, CapabilitySet, ElemTypeId, EnumDef, EnumId, FieldDef,
    FieldLayout, FuncId, FuncSig, FuncSigId, GlobalId, GpuParamAttr, GpuStage, LayoutRule, LocalId,
    ExternFnId, NarrowShape, SoaColumnLayout, StructDef, StructId, StructLayout, TableDef, TableId,
    TableSoaLayout, BufferLayout, TableTypeDef, TrapCode, Type, VariantDef, VtableId,
};
pub use verify::{place_type, verify_module};

fn check_execution_classes(module: &Module) -> Result<(), Vec<MirDiagnostic>> {
    let rt: Vec<FuncId> = module
        .functions
        .iter()
        .filter(|f| f.is_real_time)
        .map(|f| f.id)
        .collect();
    let park: Vec<FuncId> = module
        .functions
        .iter()
        .filter(|f| f.is_may_park)
        .map(|f| f.id)
        .collect();
    if !rt.is_empty() {
        no_alloc::check_real_time_roots(module, &rt)?;
    }
    if !park.is_empty() {
        no_alloc::check_may_park_roots(module, &park)?;
    }
    if !module.lanes_metadata.is_empty() {
        simd::check_lanes_metadata(module)?;
    }
    Ok(())
}

/// Runs all static safety and verification passes in canonical order:
/// 1. `verify_module` (types, CFG, capabilities, `@copy`, `@world`, non-escaping borrows)
/// 2. `check_and_insert_drops` (move tracking, Law of Exclusivity, deterministic RAII drops)
/// 3. `check_no_alloc` (transitive `@no_alloc` / `@real_time` call-graph closure)
/// 4. `check_execution_classes` (`@real_time` and `@may_park` suspension verification)
/// 5. `check_gpu` (`@gpu` purity, recursion, type legality, std140/std430 layouts)
fn verify_all_inner(
    module: &mut Module,
    reused: Option<&[FuncId]>,
    profile: GpuTargetProfile,
    legacy_gpu_only: bool,
) -> Result<(OwnershipReport, GpuReport), Vec<MirDiagnostic>> {
    let own = match reused {
        Some(ids) => {
            verify::verify_module_reusing(module, ids)?;
            ownership::check_and_insert_drops_reusing(module, ids)?
        }
        None => {
            verify_module(module)?;
            check_and_insert_drops(module)?
        }
    };
    if !module.user_drops.is_empty() {
        let drops = module.user_drops.clone();
        cleanup::lower_user_drops(module, &drops);
    }
    check_no_alloc(module)?;
    check_execution_classes(module)?;
    let gpu = if legacy_gpu_only {
        check_gpu(module)?
    } else {
        check_gpu_for_target(module, profile)?
    };
    Ok((own, gpu))
}

pub fn verify_all(module: &mut Module) -> Result<(OwnershipReport, GpuReport), Vec<MirDiagnostic>> {
    verify_all_inner(module, None, GpuTargetProfile::legacy_strict(), true)
}

/// Runs all static safety and verification passes using `profile` for `@gpu` /
/// `@cpu_gpu` target validation.
pub fn verify_all_for_gpu_target(
    module: &mut Module,
    profile: GpuTargetProfile,
) -> Result<(OwnershipReport, GpuReport), Vec<MirDiagnostic>> {
    verify_all_inner(module, None, profile, false)
}

/// Verify a revision with selected functions already verified in an earlier
/// revision. Global contracts and transitive effect checks always run.
/// The lowering caller must prove stable IDs, types, and function contracts.
pub fn verify_all_reusing(
    module: &mut Module,
    reused: &[FuncId],
) -> Result<(OwnershipReport, GpuReport), Vec<MirDiagnostic>> {
    verify_all_inner(module, Some(reused), GpuTargetProfile::legacy_strict(), true)
}

/// Incremental counterpart to [`verify_all_for_gpu_target`].
pub fn verify_all_reusing_for_gpu_target(
    module: &mut Module,
    reused: &[FuncId],
    profile: GpuTargetProfile,
) -> Result<(OwnershipReport, GpuReport), Vec<MirDiagnostic>> {
    verify_all_inner(module, Some(reused), profile, false)
}

/// Maximum record size passed as flattened lanes in the Slime web ABI.
pub const WASM_DIRECT_AGGREGATE_BYTES: u32 = 64;
