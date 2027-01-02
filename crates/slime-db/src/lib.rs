//! Definition-addressed incremental query engine and semantic index for Slime.
//!
//! `slime-db` sits directly above `slime-diagnostics`, `slime-syntax`, `slime-hir`,
//! and `slime-check` to power both `slime lsp` and `slime query --json` with:
//! - Separate span-independent **signature hashes** and **body hashes** per definition.
//! - Exact invalidation reporting (`cache_hit`, `changed_sigs`, `changed_bodies`,
//!   `rechecked_defs`, `reused_callers`, and transitive `affected_tests`).
//! - Semantic queries: `diagnostics`, `hover`, `goto_definition`, `references`,
//!   `document_symbols`, `completions`, `affected_tests`, and `format_file`.

pub mod codelens;
pub mod costs;
pub mod db;
mod fix_ctx;
pub mod hash;
pub mod index;
mod mini_check;
mod mir_gc;
mod patch;
pub mod queries;
pub mod refactor;
pub mod workspace;

pub use codelens::{
    CodeLensInfo, KernelBindingInfo, KernelFieldInfo, KernelInfo, KernelParamInfo,
    KernelPointwiseInfo, KernelSoaColumnInfo, KernelStructInfo,
};
pub use db::{QueryError, SlimeDb, UpdateReport};
pub use hash::{compute_def_fingerprints, DefFingerprint, FileFingerprints};
pub use index::{
    CompletionItem, CompletionKind, DocumentSymbol, FileIndex, HoverInfo, Location,
    SymbolKind, SymbolOccurrence,
};
pub use queries::{
    std_source_map, CapabilityPath, ExpansionOrigin, InlayHintInfo, InlayHintKind,
    LegalNextCalls, MinimalRebuildInfo, NextCallInfo, OwnerChain, PlannedEdit, RenamePlan,
    RenameTarget, SignatureHelpInfo, SignatureParam, TypeAtPoint, WorkspaceSymbolInfo,
};
pub use refactor::{
    apply_refactor_plan_checked, has_placeholder_trap_call, parse_max_control_nesting,
    render_unified_diff, FileChange, FileChangeKind, InferredTypeExplanation, MigrationStep,
    ProfileFunctionSummary, RefactorEdit, RefactorPlan, TestExplorerEntry,
};
pub use workspace::{LoadedPackage, PackageDiagnostics, PackageUpdateReport, WorkspaceState};
