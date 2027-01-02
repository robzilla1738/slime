//! HIR item, type and declaration structures.

use super::*;

/// Top-level HIR item handle.
#[derive(Clone, Debug)]
pub enum HirItem {
    /// Function item.
    Fn(DefId),
    /// Struct item.
    Struct(DefId),
    /// Enum item.
    Enum(DefId),
    /// Trait item.
    Trait(DefId),
    /// Impl block index in `HirModule::impls`.
    Impl(usize),
    /// Capability item name.
    Capability(String),
    /// Type alias.
    TypeAlias(DefId),
    /// Constant.
    Const(DefId),
    /// Extern function.
    ExternFn(DefId),
    /// Test item index in `HirModule::tests`.
    Test(usize),
    /// Module declaration.
    Mod(DefId),
    /// Error placeholder.
    Error(Span),
}

/// Compile-time constant integer argument or forwarded const generic parameter.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum HirConstArg {
    /// Concrete nonnegative integer literal fitting in `usize`.
    Literal(usize),
    /// Forwarded `const N: usize` generic parameter `(index, name)`.
    Param(u32, String),
}

/// Generic type or const parameter declaration on an item.
#[derive(Clone, Debug)]
pub struct HirGenericParam {
    /// Index within the item's generic list.
    pub index: u32,
    /// Parameter name.
    pub name: String,
    /// Trait bound names (e.g., `Ord`, `Copy`).
    pub bounds: Vec<String>,
    /// Canonical trait `DefId`s parallel to `bounds` (`None` for built-in bounds like `Copy`/`Ord`/`Send`/`Sync`).
    pub bound_ids: Vec<Option<DefId>>,
    /// Explicit arguments of each declared bound, parallel to bound_ids.
    pub bound_args: Vec<Vec<HirType>>,
    /// Closure trait bounds (`Fn`/`FnMut`/`FnOnce`) preserving their full `HirTypeKind::Fn` signature.
    pub fn_bounds: Vec<(String, HirType)>,
    /// True for `const N: usize` generic parameters.
    pub is_const: bool,
    /// Declared type for a const generic parameter.
    pub const_ty: Option<Box<HirType>>,
    /// Optional default type for a type parameter (`U = i32`).
    pub default_ty: Option<Box<HirType>>,
    /// Optional default normalized expression for a const parameter (`const N: usize = 4`).
    pub default_const: Option<ConstLenExpr>,
    /// Span.
    pub span: Span,
}

/// Associated type (possibly generic, e.g. `type Slot<T> = Option<T>`) declared on a trait or impl.
#[derive(Clone, Debug)]
pub struct HirAssocType {
    /// Associated type name.
    pub name: String,
    /// Generic parameters (non-empty for GATs).
    pub generics: Vec<HirGenericParam>,
    /// Bound names (on trait declarations).
    pub bounds: Vec<String>,
    /// Canonical trait `DefId`s parallel to `bounds`.
    pub bound_ids: Vec<Option<DefId>>,
    /// Default type (in a trait) or concrete target type (in an impl).
    pub target: Option<HirType>,
    /// Span.
    pub span: Span,
}

/// Associated constant declared on a trait or impl (`const CAP: i32 = 16`).
#[derive(Clone, Debug)]
pub struct HirAssocConst {
    /// Constant name.
    pub name: String,
    /// Declared constant type.
    pub ty: HirType,
    /// Default initializer (in a trait) or concrete value (in an impl).
    pub value: Option<HirExpr>,
    /// Folded integer constant if evaluable at HIR lowering time.
    pub integer: Option<i128>,
    /// Span.
    pub span: Span,
}

/// Resolved type expression.
#[derive(Clone, Debug)]
pub struct HirType {
    /// Unique HIR node ID.
    pub id: HirId,
    /// Resolved kind.
    pub kind: HirTypeKind,
    /// Validated attributes (e.g., `@location(0)` on return types).
    pub attrs: ValidatedAttrs,
    /// Span.
    pub span: Span,
}

/// Specific form of a [`HirType`].
#[derive(Clone, Debug)]
pub enum HirTypeKind {
    /// Resolved nominal or built-in type with type arguments.
    Named {
        /// Target resolution.
        res: Resolution,
        /// Segment display name.
        name: String,
        /// Generic arguments.
        args: Vec<HirType>,
    },
    /// Tuple type (empty = unit `()`).
    Tuple(Vec<HirType>),
    /// Fixed-size array `[T; N]`.
    Array {
        /// Element type.
        elem: Box<HirType>,
        /// Optional evaluated constant length.
        len: Option<usize>,
    },
    /// Borrowed contiguous slice `[T]`.
    Slice(Box<HirType>),
    /// Function type `fn(mut T, U) -> R needs { ... }`.
    Fn {
        /// Parameter modes and types.
        params: Vec<(ParamMode, HirType)>,
        /// Return type.
        ret: Box<HirType>,
        /// Capability names.
        needs: Vec<String>,
    },
    /// Placeholder `_`.
    Infer,
    /// Error recovery type.
    Error,
}

/// Resolved struct definition.
#[derive(Clone, Debug)]
pub struct HirStruct {
    /// Whether declared with contextual `view struct`.
    pub is_view: bool,
    /// Struct definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Validated attributes (`@copy`, `@world`, `@params`, etc.).
    pub attrs: ValidatedAttrs,
    /// Generic parameters.
    pub generics: Vec<HirGenericParam>,
    /// Fields in declaration order.
    pub fields: Vec<HirField>,
    /// Span.
    pub span: Span,
}

/// Resolved struct field.
#[derive(Clone, Debug)]
pub struct HirField {
    /// Field name.
    pub name: String,
    /// Field visibility.
    pub vis: Visibility,
    /// Validated field attributes (`@location`, `@builtin`, etc.).
    pub attrs: ValidatedAttrs,
    /// Field type.
    pub ty: HirType,
    /// Optional inline refinement predicate (`where self >= 0.0`).
    pub refinement: Option<HirExpr>,
    /// Optional default value expression.
    pub default: Option<HirExpr>,
    /// Span.
    pub span: Span,
}

/// Resolved enum definition.
#[derive(Clone, Debug)]
pub struct HirEnum {
    /// Enum definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Validated attributes.
    pub attrs: ValidatedAttrs,
    /// Generic parameters.
    pub generics: Vec<HirGenericParam>,
    /// Variants in declaration order.
    pub variants: Vec<HirVariant>,
    /// Span.
    pub span: Span,
}

/// Resolved enum variant.
#[derive(Clone, Debug)]
pub struct HirVariant {
    /// Variant definition ID.
    pub def_id: DefId,
    /// Variant index within parent enum.
    pub index: usize,
    /// Variant name.
    pub name: String,
    /// Payload shape.
    pub kind: HirVariantKind,
    /// Validated variant attributes (e.g. `@copy`, `@doc(...)`).
    pub attrs: ValidatedAttrs,
    /// Span.
    pub span: Span,
}

/// Payload shape of an enum variant.
#[derive(Clone, Debug)]
pub enum HirVariantKind {
    /// Unit variant.
    Unit,
    /// Tuple payload types.
    Tuple(Vec<HirType>),
    /// Named struct fields.
    Struct(Vec<HirField>),
}

/// Resolved function, method, or extern signature/body.
#[derive(Clone, Debug)]
pub struct HirFn {
    /// Module-local node IDs allocated while lowering this definition.
    pub node_ids: std::ops::Range<u32>,
    /// Module-local bindings allocated within this function.
    pub local_ids: std::ops::Range<u32>,
    /// Function definition ID.
    pub def_id: DefId,
    /// Function name.
    pub name: String,
    /// Visibility.
    pub vis: Visibility,
    /// Validated attributes (`@no_alloc`, `@gpu(...)`, `@step`, `@render`, `@export`, etc.).
    pub attrs: ValidatedAttrs,
    /// Generic parameters (enclosing `impl` generics followed by the function's own generics).
    pub generics: Vec<HirGenericParam>,
    /// Number of leading entries in `generics` inherited from the enclosing `impl` block.
    pub impl_generics_count: usize,
    /// Parameters in declaration order.
    pub params: Vec<HirParam>,
    /// Explicit return type (defaults to unit `()` when omitted).
    pub ret: Option<HirType>,
    /// Opaque return bounds when the return type uses `-> impl Trait + Other`.
    pub opaque_ret_bounds: Option<Vec<(Option<DefId>, String, Span)>>,
    /// Explicit contextual `from a, b` return-loan parameter bindings (`None` if omitted).
    pub return_from: Option<Vec<(String, Option<LocalId>, Span)>>,
    /// Required capability names (`needs { Gpu, Clock }`).
    pub needs: Vec<String>,
    /// Owning struct/enum `DefId` if defined inside an `impl` block.
    pub owner: Option<DefId>,
    /// Owning built-in type if defined inside a `std/` inherent `impl` block.
    pub builtin_owner: Option<BuiltinSym>,
    /// True when defined inside an embedded `std/` module.
    pub from_std: bool,
    /// Owning trait `DefId` if part of a trait or trait `impl`.
    pub trait_id: Option<DefId>,
    /// Optional function body (`None` for extern/trait signatures).
    pub body: Option<HirBlock>,
    /// Span.
    pub span: Span,
}

/// Resolved function parameter.
#[derive(Clone, Debug)]
pub struct HirParam {
    /// Local binding ID.
    pub local: LocalId,
    /// Parameter name.
    pub name: String,
    /// Parameter attributes (`@uniform`, `@location`, `@builtin`, `@storage`).
    pub attrs: ValidatedAttrs,
    /// Passing mode (`Read`, `Mut`, `Take`).
    pub mode: ParamMode,
    /// Whether this is a `self` receiver parameter.
    pub is_self: bool,
    /// Declared type (`None` only for untyped `self`).
    pub ty: Option<HirType>,
    /// Optional contextual loan-source names (`from src`).
    pub from_sources: Vec<String>,
    /// Optional inline refinement expression (`where self >= 0.0`).
    pub refinement: Option<HirExpr>,
    /// Optional default expression.
    pub default: Option<HirExpr>,
    /// Span.
    pub span: Span,
}

/// Resolved trait definition.
#[derive(Clone, Debug)]
pub struct HirTrait {
    /// Trait definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Generic parameters.
    pub generics: Vec<HirGenericParam>,
    /// Direct supertrait names (e.g. `trait Sub: Super`).
    pub supertraits: Vec<String>,
    /// Canonical supertrait `DefId`s resolved via `resolve_type_path`.
    pub supertrait_ids: Vec<DefId>,
    /// Source spans parallel to `supertraits` (for diagnostics).
    pub supertrait_spans: Vec<Span>,
    /// Built-in marker supertraits (e.g. `Send`, `Sync`, `Copy`).
    pub builtin_supertraits: Vec<String>,
    /// Method `DefId`s declared on this trait.
    pub methods: Vec<DefId>,
    /// Associated types (including GATs and defaults) declared on this trait.
    pub assoc_types: Vec<HirAssocType>,
    /// Associated constants (including defaults) declared on this trait.
    pub assoc_consts: Vec<HirAssocConst>,
    /// Span.
    pub span: Span,
}

/// Resolved `impl` block.
#[derive(Clone, Debug)]
pub struct HirImpl {
    /// Generic parameters declared on the `impl<...>` block.
    pub generics: Vec<HirGenericParam>,
    /// Optional implemented trait `DefId`.
    pub trait_id: Option<DefId>,
    /// Type arguments on the implemented trait (e.g. `ErrA` in `impl From<ErrA> for AppErr`).
    pub trait_args: Vec<HirType>,
    /// Target type.
    pub target: HirType,
    /// Target nominal `DefId` if resolved.
    pub target_def: Option<DefId>,
    /// Method `DefId`s defined in this impl block.
    pub methods: Vec<DefId>,
    /// Associated types provided by this impl block.
    pub assoc_types: Vec<HirAssocType>,
    /// Associated constants provided by this impl block.
    pub assoc_consts: Vec<HirAssocConst>,
    /// Optional `@when(...)` guard on this impl block.
    pub when_cond: Option<slime_syntax::targets::TargetCond>,
    /// Span.
    pub span: Span,
}

/// Resolved capability interface declaration.
#[derive(Clone, Debug)]
pub struct HirCapability {
    /// Definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Operation signatures keyed by method name.
    pub ops: HashMap<String, DefId>,
    /// Span.
    pub span: Span,
}

/// Resolved type alias.
#[derive(Clone, Debug)]
pub struct HirTypeAlias {
    /// Definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Generic parameters.
    pub generics: Vec<HirGenericParam>,
    /// Target type.
    pub target: Option<HirType>,
    /// Immediate alias qualifier retained when a rename chain is compressed.
    pub namespace_parent: Option<DefId>,
    /// Span.
    pub span: Span,
}

/// Resolved constant declaration.
#[derive(Clone, Debug)]
pub struct HirConst {
    /// Folded integer initializer with checked intermediate values.
    pub integer: Option<i128>,
    /// True when declared with `@once` (thread-safe lazy once-initialized storage).
    pub is_once: bool,
    /// Definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Explicit type.
    pub ty: HirType,
    /// Initializer expression.
    pub value: Option<HirExpr>,
    /// Span.
    pub span: Span,
}

/// Resolved quantified property-test parameter (`forall x: T`).
#[derive(Clone, Debug)]
pub struct HirTestParam {
    /// Local binding ID.
    pub local: LocalId,
    /// Parameter name.
    pub name: String,
    /// Declared parameter type.
    pub ty: HirType,
    /// Source span.
    pub span: Span,
}

/// Resolved `test "name" [(forall x: T, ...)] { ... }` block.
#[derive(Clone, Debug)]
pub struct HirTest {
    /// Module-local node IDs allocated while lowering this definition.
    pub node_ids: std::ops::Range<u32>,
    /// Definition ID.
    pub def_id: DefId,
    /// Test display name.
    pub name: String,
    /// Quantified property-test parameters (empty for plain tests).
    pub params: Vec<HirTestParam>,
    /// Explicit `needs { ... }` capabilities on the test.
    pub needs: Vec<String>,
    /// Recorded provider inputs for this test, decoded by the replay runtime.
    pub replay: Option<String>,
    /// Expected automatic collection releases for this test.
    pub releases: Option<String>,
    /// Optional `@when(...)` guard on this test.
    pub when_cond: Option<slime_syntax::targets::TargetCond>,
    /// Test body block.
    pub body: HirBlock,
    /// Span.
    pub span: Span,
}
