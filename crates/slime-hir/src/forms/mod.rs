//! HIR lowering and name resolution split by language form.

pub(crate) mod item;
pub(crate) mod r#type;
pub(crate) mod pattern;
pub(crate) mod statement;
pub(crate) mod everyday;
pub(crate) mod expression;

#[allow(unused_imports)]
pub(crate) mod prelude {
    pub(crate) use std::collections::{BTreeSet, HashMap};
    pub(crate) use slime_diagnostics::{Diagnostic, DiagnosticBag, Span};
    pub(crate) use slime_syntax::ast::*;
    pub(crate) use crate::lower::aliases;
    pub(crate) use crate::method_names::{collect_method_names_in_block, collect_method_names_in_expr, collect_method_names_in_item};
    pub(crate) use crate::attrs::{validate_attrs, ValidatedAttrs};
    pub(crate) use crate::hash::{hash_block, hash_expr, hash_item, hash_type};
    pub(crate) use crate::hir::*;
    pub(crate) use crate::ids::{DefHash, DefId, Hasher, HirId, LocalId, ModuleId};
    pub(crate) use crate::lower::{LowerCtx, PointerWidth};
}
