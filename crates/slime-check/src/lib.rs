//! Static semantic checker for Slime v0.1.
//!
//! Performs bidirectional type inference, exhaustiveness checking, capability (`needs`/`provide`)
//! checking, `@copy`/`@world` closure validation, `where` refinement predicate and literal bounds
//! verification, move tracking, and Law of Exclusivity enforcement (including the teaching
//! diagnostic for structural mutation during mutable `table<T>` iteration).

mod checker;
mod exhaust;
pub mod ty;

pub use checker::{check_module, check_module_for_target, check_module_incremental, try_check_module_incremental_owned, try_check_module_incremental_rekeyed, resolve_hir_type, CheckResult, OwnedCheckOutcome, PointerWidth};
pub use ty::{FloatTy, InferKind, InferVar, IntTy, Ty, TypeCtx, VecElem};
