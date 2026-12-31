//! Lifetime-free returned views (`view T`, `mut T`, contextual `from`),
//! compact return-loan bitmasks, escape/mutability validation, and NLL caller loan checking.

use std::collections::{HashMap, HashSet};

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{
    BuiltinSym, DefId, HirBlock, HirCallArg, HirExpr, HirExprKind, HirFn, HirParam, HirPattern,
    HirPatternKind, HirStmt, HirStmtKind, LocalId, Resolution,
};
use slime_syntax::ast::{ArgMode, AssignOp, Literal, ParamMode};

use crate::checker::{
    loan_flow, resolve_hir_type, view_fields, BorrowedViewInfo, ClosureCaptures, FnSigInfo,
    PlacePath, PlaceProj, SharedSignature,
};
use crate::ty::{subst_ty, Ty};

mod analyzer;
mod loans;
mod return_loans;
mod storage;
mod walk;

pub use return_loans::{infer_fn_return_loans, ReturnLoanInfo};
pub(crate) use return_loans::*;
pub(crate) use storage::*;
pub(crate) use loans::*;

#[cfg(test)]
mod tests;
