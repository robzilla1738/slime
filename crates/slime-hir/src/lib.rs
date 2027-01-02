//! Resolved High-Level IR (HIR) for Slime v0.1.
//!
//! Lowers [`slime_syntax::ast::Module`] into resolved definitions with canonical [`DefId`],
//! [`LocalId`], deterministic span-independent [`DefHash`] fingerprints, lexical scopes,
//! validated attributes, and path resolution.

pub mod attrs;
pub mod const_norm;
mod forms;
pub mod hir;
mod hash;
pub mod ids;
mod constants;
mod lower;
mod method_names;
mod relocate;
mod relower;
mod scopes;
mod std_imports;

pub use attrs::{validate_attrs, BudgetAttr, GpuStage, StorageAccess, ValidatedAttrs};
pub use const_norm::{const_len_equiv, normalize_const_len, solve_linear_const};
pub use hir::{
    BuiltinSym, ConstBinOp, ConstLenExpr, DefInfo, DefKind, GpuResource, HirAssocConst,
    HirAssocType, HirBlock, HirCallArg,
    HirCapability, HirConst, HirConstArg, HirEnum, HirEnumPatPayload, HirExpr, HirExprKind,
    HirField, HirFn, HirFormatPart, HirGenericParam, HirImpl, HirImport, HirItem, HirMatchArm,
    HirModule, HirParam, HirPattern, HirPatternKind, HirStmt, HirStmtKind, HirStruct,
    HirStructPatField, HirTest, HirTestParam, HirTrait, HirType, HirTypeAlias, HirTypeKind,
    HirVariant, HirVariantKind, LocalInfo, Resolution, TraitMethodCandidate,
};
pub use ids::{DefHash, DefId, Hasher, HirId, LocalId, ModuleId};
pub use lower::{
    lower_module, lower_module_for_target, lower_scoped_module, lower_std_module,
    lower_std_module_for_target, relower_module, PointerWidth, RelowerFallback, RelowerSummary,
};

pub use method_names::collect_method_names_in_item;
pub use relocate::shift_hir_spans_from;
pub use scopes::ModuleScopes;
pub use slime_syntax::Edition;
pub use std_imports::{
    attach_std_source_editions, check_unresolved_imports, parse_std_use, prune_std_items,
    register_std_sources, required_std_helpers, resolve_std_bindings, resolve_std_bindings_ast,
    resolve_std_import, resolve_std_module, resolve_std_module_with_sources, std_module_edition,
    std_reachable_methods,
    StdItemFilter, StdUseTarget,
};
