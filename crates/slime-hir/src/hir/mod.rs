//! Resolved High-Level IR (HIR) data structures for Slime v0.1.

use std::collections::HashMap;

use slime_diagnostics::{DiagnosticBag, Span};
use slime_syntax::ast::{ArgMode, AssignOp, BinaryOp, Literal, ParamMode, UnaryOp, Visibility};

use crate::attrs::ValidatedAttrs;
use crate::ids::{DefHash, DefId, HirId, LocalId, ModuleId};

mod builtin;
mod expr;
mod items;
mod module;
mod pattern;
mod providers;

pub use builtin::*;
pub use expr::*;
pub use items::*;
pub use module::*;
pub use pattern::*;
