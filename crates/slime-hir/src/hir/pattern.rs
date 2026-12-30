//! HIR pattern structures.

use super::*;

/// Resolved pattern.
#[derive(Clone, Debug)]
pub struct HirPattern {
    /// Unique HIR ID.
    pub id: HirId,
    /// Pattern kind.
    pub kind: HirPatternKind,
    /// Span.
    pub span: Span,
}

/// Specific form of a [`HirPattern`].
#[derive(Clone, Debug)]
pub enum HirPatternKind {
    /// `_`
    Wildcard,
    /// Variable binding.
    Binding {
        /// Bound local ID.
        local: LocalId,
        /// Variable name.
        name: String,
        /// Mutability flag.
        is_mut: bool,
        /// Optional `@ subpattern`.
        subpattern: Option<Box<HirPattern>>,
    },
    /// Literal pattern.
    Literal {
        /// Literal value.
        lit: Literal,
        /// Whether preceded by unary `-`.
        negated: bool,
    },
    /// Range pattern.
    Range {
        /// Start pattern.
        start: Option<Box<HirPattern>>,
        /// End pattern.
        end: Option<Box<HirPattern>>,
        /// Inclusive `..=`.
        inclusive: bool,
    },
    /// Resolved unit variant / constant path.
    Path(Resolution, Vec<String>),
    /// Leading-dot enum shorthand pattern (`.Unit`, `.Circle(r)`, `.NoteOn { voice, .. }`).
    EnumShorthand {
        /// Variant name.
        name: String,
        /// Payload form.
        payload: HirEnumPatPayload,
    },
    /// Tuple struct / variant pattern (`Some(x)`, `Shape.Circle(r)`).
    TupleStruct {
        /// Target resolution.
        res: Resolution,
        /// Path segments.
        segments: Vec<String>,
        /// Positional subpatterns.
        fields: Vec<HirPattern>,
    },
    /// Struct / struct-variant pattern.
    Struct {
        /// Target resolution.
        res: Resolution,
        /// Path segments.
        segments: Vec<String>,
        /// Named fields `(name, is_mut, explicit_subpat, binding_local_if_shorthand, span)`.
        fields: Vec<HirStructPatField>,
        /// Whether `..` was present.
        has_rest: bool,
    },
    /// Tuple pattern.
    Tuple(Vec<HirPattern>),
    /// Slice pattern.
    Slice(Vec<HirPattern>),
    /// Or pattern (`a | b`).
    Or(Vec<HirPattern>),
    /// Error placeholder.
    Error,
}

/// Payload shape on a leading-dot enum shorthand pattern.
#[derive(Clone, Debug)]
pub enum HirEnumPatPayload {
    /// Unit variant.
    Unit,
    /// Tuple payload.
    Tuple(Vec<HirPattern>),
    /// Struct payload.
    Struct {
        /// Field subpatterns.
        fields: Vec<HirStructPatField>,
        /// Whether `..` was present.
        has_rest: bool,
    },
}

/// Single field entry in a struct or struct-variant pattern.
#[derive(Clone, Debug)]
pub struct HirStructPatField {
    /// Field name.
    pub name: String,
    /// Whether `mut` preceded shorthand binding.
    pub is_mut: bool,
    /// Bound local when shorthand field punning is used.
    pub shorthand_local: Option<LocalId>,
    /// Explicit subpattern if `: pat` was provided.
    pub pattern: Option<HirPattern>,
    /// Span.
    pub span: Span,
}
