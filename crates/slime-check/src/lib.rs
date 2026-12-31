//! Static semantic checker for Slime.
//!
//! Performs bidirectional type inference, exhaustiveness checking, capability (`uses`/`with`)
//! checking, `@copy`/`@world` closure validation, `where` refinement predicate and literal bounds
//! verification, move tracking, and Law of Exclusivity enforcement (including the teaching
//! diagnostic for structural mutation during mutable `table<T>` iteration).

mod checker;
mod console_rewrite;
mod exhaust;
mod gpu_exclusivity;
mod secret;
pub mod ty;

pub use console_rewrite::{console_reaching_fns, rewrite_console_uses, ConsoleRewriteEdit};

pub use checker::{check_module_tracking_calls, infer_hir_contract, infer_hir_contracts, infer_hir_contracts_with_check, infer_type_transfer, missing_argument, transfer_obligations_for_hir_fn, validate_embed_path, DirectCalls, DirectSites, EmbedRequest};
pub use checker::{build_sig_cache, check_module, check_module_for_target, check_module_for_target_with_edition, check_module_incremental, check_module_same_bindings_owned, check_module_with_edition, check_module_with_options, infer_fn_return_loans, try_check_module_incremental_owned, try_check_module_incremental_rekeyed, resolve_hir_type, CheckResult, CheckSigCache, Edition, ExternLend, HirIdHasher, HirIdMap, OwnedCheckOutcome, PointerWidth, ReturnLoanInfo};
pub use gpu_exclusivity::{check_gpu_dispatches, GpuDispatchSchedule};
pub use secret::ty_contains_secret;
pub use ty::{ClosureKind, ConstLen, FloatTy, InferKind, InferVar, IntTy, Ty, TypeCtx, VecElem};
