//! Syntactic helpers for user-written type cleanup (`impl Drop for T { fn drop(mut self) ... }`).
//!
//! Zero-cost when unused: modules without a `Drop` trait or `Drop` impl bypass all
//! cleanup checks and lowering.

use crate::ast::{FnItem, ImplItem, ParamMode, TypeExpr, TypeKind};

/// Returns `true` if a trait path refers to the `Drop` cleanup trait
/// (including package- or module-mangled names like `__pkg_foo__Drop` or `__module_foo__Drop`).
pub fn is_drop_trait_name(name: &str) -> bool {
    name == "Drop"
        || ((name.starts_with("__pkg_") || name.starts_with("__module_"))
            && name.ends_with("__Drop"))
}

/// Returns `true` if an `impl` item header targets the `Drop` trait.
pub fn is_drop_impl(imp: &ImplItem) -> bool {
    imp.trait_ref
        .as_ref()
        .is_some_and(is_drop_trait_type)
}

/// Returns `true` if a type AST node names the `Drop` trait.
pub fn is_drop_trait_type(ty: &TypeExpr) -> bool {
    match &ty.kind {
        TypeKind::Path(path) => path
            .segments
            .last()
            .is_some_and(|seg| is_drop_trait_name(&seg.ident.name)),
        _ => false,
    }
}

/// Syntactic validation issues for a `Drop` impl method (`fn drop(mut self) [uses { ... }]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropMethodIssue {
    /// Method name inside `impl Drop` is not `drop`.
    NotNamedDrop,
    /// `fn drop` declares its own generic parameters.
    HasGenerics,
    /// `fn drop` does not accept exactly one parameter.
    WrongArity,
    /// Receiver parameter is not `mut self`.
    ReceiverNotMutSelf,
    /// `fn drop` specifies a non-unit return type.
    HasReturnType,
}

/// Checks the signature shape of a method inside `impl Drop for T`.
pub fn check_drop_method_syntax(f: &FnItem) -> Result<(), DropMethodIssue> {
    if f.name.name != "drop" {
        return Err(DropMethodIssue::NotNamedDrop);
    }
    if !f.generics.is_empty() {
        return Err(DropMethodIssue::HasGenerics);
    }
    if f.params.len() != 1 {
        return Err(DropMethodIssue::WrongArity);
    }
    let self_param = &f.params[0];
    if self_param.name.name != "self" || self_param.mode != ParamMode::Mut {
        return Err(DropMethodIssue::ReceiverNotMutSelf);
    }
    if let Some(ret) = &f.ret {
        if !matches!(&ret.kind, TypeKind::Tuple(elems) if elems.is_empty()) {
            return Err(DropMethodIssue::HasReturnType);
        }
    }
    Ok(())
}
