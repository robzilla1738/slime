//! Typed Abstract Syntax Tree (AST) for Slime v0.1 with preserved spans and doc comments.

use slime_diagnostics::Span;

use crate::token::IntBase;

/// Identifier paired with its exact source span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ident {
    /// Identifier text.
    pub name: String,
    /// Exact source span.
    pub span: Span,
}

impl Ident {
    /// Creates a new [`Ident`].
    pub fn new(name: impl Into<String>, span: Span) -> Self {
        Self {
            name: name.into(),
            span,
        }
    }
}

/// Complete parsed Slime source module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    /// Edition used for this source, including subsequent incremental parses.
    pub edition: crate::Edition,
    /// Module-level inner doc comments (`//! ...`).
    pub inner_docs: Vec<String>,
    /// Module-level attributes if present.
    pub attrs: Vec<Attribute>,
    /// Top-level items in source order.
    pub items: Vec<Item>,
    /// Full module span.
    pub span: Span,
}

/// Attribute annotation such as `@copy`, `@gpu(vertex)`, or `@budget(frame_ms <= 8.0)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribute {
    /// Attribute identifier (without `@`).
    pub name: Ident,
    /// Optional parenthesized argument list.
    pub args: Vec<AttrArg>,
    /// Whether parentheses were explicitly written (`@foo()` vs `@foo`).
    pub has_parens: bool,
    /// Full span including `@` and optional `(...)`.
    pub span: Span,
}

/// Operator inside a named attribute argument (`@budget(frame_ms <= 8.0)` or `@tag(name = "a")`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AttrArgOp {
    /// `=`
    Assign,
    /// `<=`
    Le,
    /// `>=`
    Ge,
    /// `<`
    Lt,
    /// `>`
    Gt,
    /// `==`
    Eq,
    /// `!=`
    Ne,
}

impl AttrArgOp {
    /// Canonical spelling of the operator.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Assign => "=",
            Self::Le => "<=",
            Self::Ge => ">=",
            Self::Lt => "<",
            Self::Gt => ">",
            Self::Eq => "==",
            Self::Ne => "!=",
        }
    }
}

/// Single argument inside an attribute's parentheses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttrArg {
    /// Optional left-hand identifier (`frame_ms`, `binary_kb`, `name`).
    pub name: Option<Ident>,
    /// Optional operator (`<=`, `=`, etc.) when `name` is set.
    pub op: Option<AttrArgOp>,
    /// Argument expression.
    pub value: Expr,
    /// Full span of this argument.
    pub span: Span,
}

/// Visibility modifier on items and struct fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// Public (`pub`).
    Public(Span),
    /// Module-private (default).
    Private,
}

impl Visibility {
    /// Returns `true` if visible outside the defining module.
    #[inline]
    pub fn is_pub(self) -> bool {
        matches!(self, Self::Public(_))
    }
}

/// Top-level or nested declaration item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Leading outer doc comments (`/// ...`).
    pub docs: Vec<String>,
    /// Leading attributes (`@copy`, `@gpu(...)`, etc.).
    pub attrs: Vec<Attribute>,
    /// Item visibility.
    pub vis: Visibility,
    /// Specific item form.
    pub kind: ItemKind,
    /// Full span covering the item (including attributes).
    pub span: Span,
}

/// Variant payload of an [`Item`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// `mod foo;` or `mod foo { ... }`
    Mod(ModItem),
    /// `use a.b.c` / `use a.b.{c, d}` / `use a.b.*`
    Use(UseItem),
    /// `fn name(...) -> T needs { ... } { ... }`
    Fn(FnItem),
    /// `struct Name { ... }`
    Struct(StructItem),
    /// `enum Name { A, B(T), C { x: T } }`
    Enum(EnumItem),
    /// `trait Name { ... }`
    Trait(TraitItem),
    /// `impl Trait for Type { ... }` or `impl Type { ... }`
    Impl(ImplItem),
    /// `capability Name { fn op(...); }`
    Capability(CapabilityItem),
    /// `type Alias<T> = Target`
    TypeAlias(TypeAliasItem),
    /// `const NAME: Type = expr`
    Const(ConstItem),
    /// `extern "c" fn ...`
    Extern(ExternItem),
    /// `test "description" { ... }`
    Test(TestItem),
    /// Recovered placeholder for malformed top-level syntax.
    Error(Span),
}

/// Module item (`mod foo;` or `mod foo { ... }`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModItem {
    /// Module name.
    pub name: Ident,
    /// Inline body items, or `None` for an external file declaration.
    pub body: Option<Vec<Item>>,
}

/// Import declaration (`use ...`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UseItem {
    /// Local binding introduced by an explicit `as` clause.
    pub alias: Option<Ident>,
    /// Base path segments (`a.b.c`).
    pub path: Path,
    /// Optional trailing import selector (`{x, y.z}` or `*`).
    pub suffix: Option<UseSuffix>,
}

/// Trailing selector on a `use` declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UseSuffix {
    /// Glob import (`.*`).
    Glob(Span),
    /// Grouped import list (`.{a, b.c}`).
    Group(Vec<UseTree>),
}

/// Entry inside a `use Path.{ ... }` group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UseTree {
    /// Local binding introduced by an explicit `as` clause.
    pub alias: Option<Ident>,
    /// Dotted segment chain inside the group.
    pub segments: Vec<Ident>,
    /// Optional nested suffix (`.{...}` or `.*`).
    pub suffix: Option<Box<UseSuffix>>,
    /// Span of this entry.
    pub span: Span,
}

/// Capability interface declaration (`capability Clock { fn delta_secs() -> f32 }`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityItem {
    /// Capability name.
    pub name: Ident,
    /// Capability operation signatures.
    pub items: Vec<Item>,
}

/// Function declaration or signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnItem {
    /// Function name.
    pub name: Ident,
    /// Generic parameters (`<T: Ord, const N: u32>`).
    pub generics: Vec<GenericParam>,
    /// Parameter list.
    pub params: Vec<Param>,
    /// Optional explicit return type (may carry attributes such as `@location(0)`).
    pub ret: Option<TypeExpr>,
    /// Optional contextual return-loan clause (`from a, b`).
    pub from_clause: Option<FromClause>,
    /// Optional capability clause (`uses { Input, Clock, Gpu }`).
    pub needs: Option<NeedsClause>,
    /// Optional `where` clause (trait bounds and/or refinement predicates).
    pub where_clause: Option<WhereClause>,
    /// Optional contract clauses (`requires`, `ensures`, `invariant`, `decreases`).
    pub contracts: Vec<crate::forms::contracts::ContractClause>,
    /// Body block, or `None` for trait/extern signatures.
    pub body: Option<Block>,
}

/// Generic parameter inside `<...>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenericParam {
    /// Type parameter (`T: Trait + Other = Default`).
    Type {
        /// Parameter name.
        name: Ident,
        /// Trait bounds.
        bounds: Vec<TypeExpr>,
        /// Optional default type.
        default: Option<TypeExpr>,
        /// Full parameter span.
        span: Span,
    },
    /// Const generic parameter (`const N: u32 = 16`).
    Const {
        /// Constant parameter name.
        name: Ident,
        /// Parameter type.
        ty: TypeExpr,
        /// Optional default expression.
        default: Option<Expr>,
        /// Full parameter span.
        span: Span,
    },
}

/// Parameter passing mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParamMode {
    /// Scoped, non-escaping read view (default).
    Read,
    /// Exclusive mutable inout reference (`mut`).
    Mut,
    /// Explicit ownership transfer (`take`).
    Take,
}

/// Single function parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    /// Parameter attributes (e.g., `@uniform`, `@location(0)`, `@builtin(vertex_index)`).
    pub attrs: Vec<Attribute>,
    /// Parameter passing mode.
    pub mode: ParamMode,
    /// Whether this is a `self` receiver parameter.
    pub is_self: bool,
    /// Parameter name (`self` when `is_self` is true).
    pub name: Ident,
    /// Explicit type annotation (optional only for `self`).
    pub ty: Option<TypeExpr>,
    /// Optional contextual loan-source clause (`from src`) for view-bearing parameters.
    pub from_clause: Option<FromClause>,
    /// Optional inline refinement predicate (`where self >= 0.0`).
    pub refinement: Option<Expr>,
    /// Optional default value expression.
    pub default: Option<Expr>,
    /// Full parameter span.
    pub span: Span,
}

/// Capability requirement clause: `uses { Input, Clock, Gpu }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedsClause {
    /// Required capability paths.
    pub capabilities: Vec<Path>,
    /// Full span including `uses` and `{ ... }`.
    pub span: Span,
}

/// Contextual return-loan disambiguation clause: `from a, b`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FromClause {
    /// Parameter names (including `self`) that a returned view may borrow from.
    pub sources: Vec<Ident>,
    /// Full span starting at `from`.
    pub span: Span,
}

/// `where` clause containing trait bounds and/or refinement expressions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhereClause {
    /// Predicates in source order.
    pub predicates: Vec<WherePredicate>,
    /// Full span starting at `where`.
    pub span: Span,
}

/// Single entry in a `where` clause.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WherePredicate {
    /// Trait bound (`T: Ord + Copy`).
    TypeBound {
        /// Bounded type.
        ty: TypeExpr,
        /// Required traits/bounds.
        bounds: Vec<TypeExpr>,
        /// Full span.
        span: Span,
    },
    /// Value refinement predicate (`self >= 0.0`, `count > 0`).
    Refinement {
        /// Boolean refinement expression.
        expr: Expr,
        /// Full span.
        span: Span,
    },
}

/// Struct declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructItem {
    /// Whether declared with contextual `view struct`.
    pub is_view: bool,
    /// Struct name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Vec<GenericParam>,
    /// Optional struct-level `where` clause.
    pub where_clause: Option<WhereClause>,
    /// Struct body shape.
    pub body: StructBody,
}

/// Struct field layout form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StructBody {
    /// Named fields `{ x: f32, y: f32 = 0.0 }`.
    Named(Vec<StructField>),
    /// Tuple fields `(f32, f32);`.
    Tuple(Vec<TupleField>),
    /// Unit struct (`struct Marker;`).
    Unit,
}

/// Named field in a struct or struct-enum variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructField {
    /// Outer doc comments.
    pub docs: Vec<String>,
    /// Field attributes (e.g., `@location(0)`).
    pub attrs: Vec<Attribute>,
    /// Field visibility.
    pub vis: Visibility,
    /// Field name.
    pub name: Ident,
    /// Field type.
    pub ty: TypeExpr,
    /// Optional inline refinement predicate (`where self >= 0.0`).
    pub refinement: Option<Expr>,
    /// Optional explicit default value (`= expr`).
    pub default: Option<Expr>,
    /// Full field span.
    pub span: Span,
}

/// Positional field in a tuple struct or tuple-enum variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TupleField {
    /// Field attributes.
    pub attrs: Vec<Attribute>,
    /// Field visibility.
    pub vis: Visibility,
    /// Field type.
    pub ty: TypeExpr,
    /// Full field span.
    pub span: Span,
}

/// Enum declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumItem {
    /// Enum name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Vec<GenericParam>,
    /// Optional `where` clause.
    pub where_clause: Option<WhereClause>,
    /// Variants in source order.
    pub variants: Vec<EnumVariant>,
}

/// Single enum variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumVariant {
    /// Outer doc comments.
    pub docs: Vec<String>,
    /// Variant attributes.
    pub attrs: Vec<Attribute>,
    /// Variant name.
    pub name: Ident,
    /// Variant payload form.
    pub kind: EnumVariantKind,
    /// Optional explicit discriminant expression (`= 1`).
    pub discriminant: Option<Expr>,
    /// Full variant span.
    pub span: Span,
}

/// Payload shape of an [`EnumVariant`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnumVariantKind {
    /// Unit variant (`Space`).
    Unit,
    /// Tuple variant (`Some(T)`).
    Tuple(Vec<TupleField>),
    /// Struct variant (`Move { x: i32, y: i32 }`).
    Struct(Vec<StructField>),
}

/// Trait declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraitItem {
    /// Trait name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Vec<GenericParam>,
    /// Supertrait bounds (`: Eq + Clone`).
    pub supertraits: Vec<TypeExpr>,
    /// Optional `where` clause.
    pub where_clause: Option<WhereClause>,
    /// Associated items inside `{ ... }`.
    pub items: Vec<Item>,
}

/// Inherent or trait `impl` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImplItem {
    /// Generic parameters.
    pub generics: Vec<GenericParam>,
    /// Optional implemented trait (`impl Trait for Target`).
    pub trait_ref: Option<TypeExpr>,
    /// Implementing target type.
    pub target: TypeExpr,
    /// Optional `where` clause.
    pub where_clause: Option<WhereClause>,
    /// Associated items inside `{ ... }`.
    pub items: Vec<Item>,
}

/// Type alias declaration (`type Name<T> = Target`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeAliasItem {
    /// Alias name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Vec<GenericParam>,
    /// Optional bounds (when inside a trait).
    pub bounds: Vec<TypeExpr>,
    /// Optional `where` clause.
    pub where_clause: Option<WhereClause>,
    /// Target type (optional for associated types in traits).
    pub ty: Option<TypeExpr>,
}

/// Constant declaration (`const NAME: Type = expr`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstItem {
    /// Constant name.
    pub name: Ident,
    /// Explicit constant type.
    pub ty: TypeExpr,
    /// Initializer expression (optional for trait associated constants).
    pub value: Option<Expr>,
}

/// Foreign function / ABI block (`extern "c" fn ...`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternItem {
    /// ABI string literal (e.g., `"c"` or `"C"`).
    pub abi: Option<String>,
    /// Externally declared function item(s).
    pub items: Vec<Item>,
    /// Whether the source used a braced `{ ... }` block form.
    pub is_block: bool,
}

/// Quantified property-test parameter inside `test "name" (forall x: T, ...) { ... }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestParam {
    /// Parameter binding name.
    pub name: Ident,
    /// Parameter type annotation.
    pub ty: TypeExpr,
    /// Full parameter span.
    pub span: Span,
}

/// Built-in behavioral or property test declaration (`test "name" [(forall x: T, ...)] { ... }`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestItem {
    /// Human-readable test name.
    pub name: String,
    /// Span of the name literal.
    pub name_span: Span,
    /// Quantified property-test parameters from `(forall ...)`, empty for plain tests.
    pub params: Vec<TestParam>,
    /// Optional capability clause (`needs { ... }`).
    pub needs: Option<NeedsClause>,
    /// Recorded provider inputs for this test, decoded by the replay runtime.
    pub replay: Option<String>,
    /// Expected automatic collection releases for this test.
    pub releases: Option<String>,
    /// Test body block.
    pub body: Block,
}

/// Dot-separated qualified or simple path (`World.new`, `Option<i32>`, `math.vec2`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    /// Path segments in order.
    pub segments: Vec<PathSegment>,
    /// Full path span.
    pub span: Span,
}

impl Path {
    /// Returns the simple name if this path has a single unparameterized segment.
    pub fn as_ident(&self) -> Option<&Ident> {
        if self.segments.len() == 1 && self.segments[0].generics.is_empty() {
            Some(&self.segments[0].ident)
        } else {
            None
        }
    }
}

/// Single segment of a [`Path`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathSegment {
    /// Segment identifier.
    pub ident: Ident,
    /// Optional generic arguments (`<T, U>`).
    pub generics: Vec<GenericArg>,
    /// Full segment span.
    pub span: Span,
}

/// Generic argument inside `<...>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenericArg {
    /// Type argument (`f32`, `Option<i32>`).
    Type(TypeExpr),
    /// Const expression argument (`16`, `N + 1`).
    Const(Expr),
}

/// Type expression node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeExpr {
    /// Specific type syntax.
    pub kind: TypeKind,
    /// Exact source span.
    pub span: Span,
}

/// Variant payload of a [`TypeExpr`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeKind {
    /// Named or generic type path (`i32`, `vec2`, `Option<T>`, `table<Particle>`).
    Path(Path),
    /// Tuple type (`()`, `(vec4, vec4)`).
    Tuple(Vec<TypeExpr>),
    /// Fixed-length array (`[f32; 4]`).
    Array {
        /// Element type.
        elem: Box<TypeExpr>,
        /// Length expression.
        len: Box<Expr>,
    },
    /// Slice view (`[T]`).
    Slice(Box<TypeExpr>),
    /// Function type (`fn(mut T, take U) -> V needs { Gpu }`).
    Fn {
        /// Parameter types with optional `mut`/`take` passing mode.
        params: Vec<FnTypeParam>,
        /// Optional return type.
        ret: Option<Box<TypeExpr>>,
        /// Optional capability clause.
        needs: Option<NeedsClause>,
    },
    /// Refinement type (`f32 where self >= 0.0`).
    Refined {
        /// Base type.
        base: Box<TypeExpr>,
        /// Boolean refinement predicate.
        predicate: Box<Expr>,
    },
    /// Attributed type (`@location(0) vec4`).
    Attributed {
        /// Leading attributes.
        attrs: Vec<Attribute>,
        /// Inner type.
        inner: Box<TypeExpr>,
    },
    /// Inferred placeholder (`_`).
    Infer,
    /// Recovered placeholder for malformed type syntax.
    Error,
}

/// Parameter entry inside a function type (`fn(mut T, take U) -> R`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnTypeParam {
    /// Passing mode (`Read`, `Mut`, or `Take`).
    pub mode: ParamMode,
    /// Parameter type.
    pub ty: TypeExpr,
    /// Full parameter span.
    pub span: Span,
}

/// Brace-delimited sequence of statements and optional trailing value expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Statements in source order.
    pub stmts: Vec<Stmt>,
    /// Optional trailing expression returned by the block (no semicolon).
    pub tail: Option<Box<Expr>>,
    /// Full span including `{` and `}`.
    pub span: Span,
}

/// Statement inside a [`Block`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stmt {
    /// Leading comments captured for formatting? Kept minimal; doc/item comments stay on items.
    pub kind: StmtKind,
    /// Statement span.
    pub span: Span,
}

/// Variant payload of a [`Stmt`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StmtKind {
    /// `let [mut] pattern [: Type] = expr`
    Let {
        /// Whether `mut` appeared directly after `let`.
        is_mut: bool,
        /// Binding pattern.
        pattern: Pattern,
        /// Optional explicit type annotation.
        ty: Option<Box<TypeExpr>>,
        /// Optional contextual loan-source clause (`from src`).
        from_clause: Option<FromClause>,
        /// Initializer expression.
        init: Expr,
        /// Diverging fallback on pattern mismatch.
        else_branch: Option<Box<Block>>,
    },
    /// Assignment or compound assignment (`target = value`, `p.pos += v * dt`).
    Assign {
        /// Assignment place expression.
        target: Expr,
        /// Assignment operator.
        op: AssignOp,
        /// Right-hand value expression.
        value: Expr,
    },
    /// Expression statement.
    Expr {
        /// Evaluated expression.
        expr: Expr,
        /// Whether an explicit `;` terminated the statement.
        has_semi: bool,
    },
    /// Compute workgroup shared memory declaration (`@workgroup_var var name: [T; N]`).
    WorkgroupVar {
        /// Variable identifier.
        name: Ident,
        /// Declared fixed-size or legal GPU type.
        ty: TypeExpr,
    },
    /// `defer <expr>` — runs on every exit from the enclosing block.
    Defer {
        /// Cleanup expression or block.
        body: Box<Expr>,
    },
    /// `errdefer <expr>` — runs on error exit from the enclosing block.
    ErrDefer {
        /// Cleanup expression or block.
        body: Box<Expr>,
    },
    /// Nested item declaration inside a block.
    Item(Box<Item>),
    /// Standalone `;`.
    Empty,
}

/// Assignment operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssignOp {
    /// `=`
    Assign,
    /// `+=`
    AddAssign,
    /// `-=`
    SubAssign,
    /// `*=`
    MulAssign,
    /// `/=`
    DivAssign,
    /// `%=`
    RemAssign,
    /// `&=`
    BitAndAssign,
    /// `|=`
    BitOrAssign,
    /// `^=`
    BitXorAssign,
    /// `<<=`
    ShlAssign,
    /// `>>=`
    ShrAssign,
}

impl AssignOp {
    /// Source operator spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Assign => "=",
            Self::AddAssign => "+=",
            Self::SubAssign => "-=",
            Self::MulAssign => "*=",
            Self::DivAssign => "/=",
            Self::RemAssign => "%=",
            Self::BitAndAssign => "&=",
            Self::BitOrAssign => "|=",
            Self::BitXorAssign => "^=",
            Self::ShlAssign => "<<=",
            Self::ShrAssign => ">>=",
        }
    }
}

/// Unary prefix operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    /// `-x`
    Neg,
    /// `!x`
    Not,
    /// `~x`
    BitNot,
}

impl UnaryOp {
    /// Source operator spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Neg => "-",
            Self::Not => "!",
            Self::BitNot => "~",
        }
    }
}

/// Binary infix operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    /// `||`
    Or,
    /// `&&`
    And,
    /// `|`
    BitOr,
    /// `^`
    BitXor,
    /// `&`
    BitAnd,
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`
    Rem,
}

impl BinaryOp {
    /// Comparisons cannot be chained without explicit grouping.
    pub(crate) const fn is_comparison(self) -> bool {
        matches!(self, Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge)
    }

    /// Source operator spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Or => "||",
            Self::And => "&&",
            Self::BitOr => "|",
            Self::BitXor => "^",
            Self::BitAnd => "&",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
        }
    }

    /// Binding power `(left_bp, right_bp)` matching spec §1.5 (high to low):
    /// `* / %` > `+ -` > `<< >>` > `&` > `^` > `|` > (`.. ..=`) > `== != < <= > >=` > `&&` > `||`.
    pub const fn binding_power(self) -> (u8, u8) {
        match self {
            Self::Or => (1, 2),
            Self::And => (3, 4),
            Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge => (5, 6),
            // Range (7, 8) sits between comparison and bitwise OR in spec §1.5.
            Self::BitOr => (9, 10),
            Self::BitXor => (11, 12),
            Self::BitAnd => (13, 14),
            Self::Shl | Self::Shr => (15, 16),
            Self::Add | Self::Sub => (17, 18),
            Self::Mul | Self::Div | Self::Rem => (19, 20),
        }
    }
}

/// Literal value node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Literal {
    /// Integer literal with radix, digit text, and optional suffix.
    Int {
        /// Numeric base.
        base: IntBase,
        /// Preserved digit text (without radix prefix).
        text: String,
        /// Optional numeric suffix (`u32`, `i64`, etc.).
        suffix: Option<String>,
    },
    /// Floating-point literal with text and optional suffix.
    Float {
        /// Preserved numeric text.
        text: String,
        /// Optional suffix (`f32`, `f64`).
        suffix: Option<String>,
    },
    /// Decoded string literal.
    String(String),
    /// Raw string literal (`r"..."` or `r#"..."#`).
    RawString {
        /// Number of `#` delimiters.
        hashes: u8,
        /// Unescaped text.
        value: String,
    },
    /// Decoded character literal.
    Char(char),
    /// Boolean literal.
    Bool(bool),
}

/// Expression AST node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr {
    /// Specific expression form.
    pub kind: ExprKind,
    /// Exact source span.
    pub span: Span,
}

/// Variant payload of an [`Expr`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    /// Literal constant.
    Literal(Literal),
    /// Simple or qualified path (`x`, `World.new`, `foo::bar`).
    Path(Path),
    /// Implicit enum shorthand (`.Space`, `.Fixed(dt: 1.0)`).
    EnumShorthand {
        /// Variant name after leading `.`.
        name: Ident,
        /// Optional call arguments for payload variants.
        args: Option<Vec<CallArg>>,
    },
    /// Tuple literal (`()`, `(a, b)`).
    Tuple(Vec<Expr>),
    /// Array literal (`[a, b, c]`).
    Array(Vec<Expr>),
    /// Repeat array literal (`[0; 16]`).
    ArrayRepeat {
        /// Element expression.
        value: Box<Expr>,
        /// Length expression.
        count: Box<Expr>,
    },
    /// Key-value map/event literal (`[0 => .Space, 1 => .Brake]`).
    MapLit(Vec<MapEntry>),
    /// Struct literal (`Particle { pos: vec2(0.0, 0.0), ..base }`).
    StructLit {
        /// Struct type path.
        path: Path,
        /// Initialized fields.
        fields: Vec<StructLitField>,
        /// Optional `..rest` spread base.
        rest: Option<Box<Expr>>,
    },
    /// Unary prefix operation.
    Unary {
        /// Operator.
        op: UnaryOp,
        /// Operand.
        expr: Box<Expr>,
    },
    /// Binary infix operation.
    Binary {
        /// Operator.
        op: BinaryOp,
        /// Left operand.
        lhs: Box<Expr>,
        /// Right operand.
        rhs: Box<Expr>,
    },
    /// Range expression (`0..10`, `12..=14`, `..10`, `10..`, `..`).
    Range {
        /// Optional start bound.
        start: Option<Box<Expr>>,
        /// Optional end bound.
        end: Option<Box<Expr>>,
        /// `true` for `..=`, `false` for `..`.
        inclusive: bool,
    },
    /// Error propagation postfix (`expr?`).
    Try {
        /// Fallible expression.
        expr: Box<Expr>,
    },
    /// Field or tuple-index projection (`p.pos`, `pair.0`).
    Field {
        /// Receiver expression.
        base: Box<Expr>,
        /// Field name or numeric index string.
        field: Ident,
    },
    /// Comptime field projection (`val.(field)`).
    FieldProject {
        /// Receiver expression.
        base: Box<Expr>,
        /// Bound `comptime for` field variable name.
        field_var: Ident,
    },
    /// Method call (`world.particles.remove(id)` or `x.parse::<i32>()`).
    MethodCall {
        /// Receiver expression.
        base: Box<Expr>,
        /// Method name.
        method: Ident,
        /// Optional turbofish type arguments.
        turbofish: Vec<GenericArg>,
        /// Call arguments.
        args: Vec<CallArg>,
    },
    /// Explicit type application (`table.<Particle>`, `Option.<i32>`).
    TypeApply {
        /// Base expression.
        expr: Box<Expr>,
        /// Explicit generic arguments.
        args: Vec<GenericArg>,
    },
    /// Function or callable invocation (`step_particles(mut world, dt)`).
    Call {
        /// Callee expression.
        callee: Box<Expr>,
        /// Optional turbofish type arguments.
        turbofish: Vec<GenericArg>,
        /// Call arguments.
        args: Vec<CallArg>,
    },
    /// Indexing expression (`quad[vi]`).
    Index {
        /// Base expression.
        base: Box<Expr>,
        /// Index expression.
        index: Box<Expr>,
    },
    /// Block expression (`{ ... }`).
    Block(Block),
    /// Conditional expression (`if cond { ... } else { ... }`).
    If {
        /// Pattern for a conditional binding, scoped to the successful branch.
        pattern: Option<Box<Pattern>>,
        /// Condition expression.
        cond: Box<Expr>,
        /// Then branch block.
        then_branch: Block,
        /// Optional `else` branch.
        else_branch: Option<ElseBranch>,
    },
    /// Exhaustive pattern match expression (`match x { ... }`).
    Match {
        /// Scrutinee expression.
        scrutinee: Box<Expr>,
        /// Match arms.
        arms: Vec<MatchArm>,
    },
    /// `for` loop (`for id, mut p in world.particles { ... }`).
    For {
        /// Optional loop label (`'outer: for ...`).
        label: Option<Ident>,
        /// One or more comma-separated loop binders.
        binders: Vec<ForBinder>,
        /// Iterable expression.
        iter: Box<Expr>,
        /// Loop body.
        body: Block,
    },
    /// `while` loop (`while cond { ... }`).
    While {
        /// Optional loop label (`'outer: while ...`).
        label: Option<Ident>,
        /// Pattern matched against each condition value in a while-let loop.
        pattern: Option<Box<Pattern>>,
        /// Loop condition.
        cond: Box<Expr>,
        /// Loop body.
        body: Block,
    },
    /// Infinite `loop { ... }`.
    Loop {
        /// Optional loop label (`'outer: loop ...`).
        label: Option<Ident>,
        /// Loop body.
        body: Block,
    },
    /// `break ['label] [value]`
    Break {
        /// Optional target loop label.
        label: Option<Ident>,
        /// Optional yielded loop value.
        value: Option<Box<Expr>>,
    },
    /// `continue ['label]`
    Continue {
        /// Optional target loop label.
        label: Option<Ident>,
    },
    /// Proposed generator yield expression (`yield expr`).
    Yield {
        /// Value yielded to the caller of `next()`.
        value: Box<Expr>,
    },
    /// `return [value]`
    Return {
        /// Optional returned value.
        value: Option<Box<Expr>>,
    },
    /// `assert cond [, msg]`
    Assert {
        /// Assertion condition.
        cond: Box<Expr>,
        /// Optional failure message expression.
        message: Option<Box<Expr>>,
    },
    /// Closure expression (`|mut p| ...`, `|| 42`).
    Closure {
        /// Closure parameters.
        params: Vec<ClosureParam>,
        /// Optional return type annotation.
        ret: Option<Box<TypeExpr>>,
        /// Closure body (block or single expression).
        body: Box<Expr>,
    },
    /// Scoped capability provider expression (`provide { Clock.Fixed(dt: 1.0) } { ... }`).
    Provide {
        /// Provider entries inside first `{ ... }`.
        providers: Vec<Expr>,
        /// Scoped body block.
        body: Block,
    },
    /// Edition 0.5 interpolated string literal (`"score = {total}, pct = {pct:.1}"`).
    FormatString {
        /// Alternating literal chunks and interpolated expressions.
        parts: Vec<FormatPart>,
    },
    /// Pure, fuel-bounded `comptime for field in T.fields { ... }` or `T.variants { ... }`.
    ComptimeFor {
        /// Loop variable bound to each field or variant descriptor.
        binder: Ident,
        /// Reflected schema type (`T`).
        target: Box<TypeExpr>,
        /// Whether iterating `T.fields` or `T.variants`.
        kind: ReflectKind,
        /// Loop body unrolled once per field or variant.
        body: Block,
    },
    /// Typed conditional expression `when <cond> { ... } [else when ... | else { ... }]`.
    When {
        /// Condition expression validated into a typed `targets::TargetCond`.
        cond: Box<Expr>,
        /// Branch compiled when `cond` holds (still parsed and type-checked otherwise).
        then_branch: Block,
        /// Optional `else { ... }` or chained `else when ...` branch.
        else_branch: Option<Box<Expr>>,
    },
    /// Recovered placeholder for malformed expression syntax.
    Error,
}

/// Segment inside an Edition 0.5 [`ExprKind::FormatString`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatPart {
    /// Unescaped literal text chunk (with `{{`/`}}` already decoded to `{`/`}`).
    Literal(String),
    /// Interpolated expression with optional format specifier (e.g. `".1"`, `"x"`).
    Expr {
        /// Parsed expression inside `{...}`.
        expr: Box<Expr>,
        /// Optional format specifier following `:`.
        spec: Option<String>,
        /// Source span of the `{...}` placeholder.
        span: Span,
    },
}

/// Schema reflection source for [`ExprKind::ComptimeFor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReflectKind {
    /// `T.fields` (struct fields in declaration order).
    Fields,
    /// `T.variants` (enum variants in declaration order).
    Variants,
    /// `comptime { ... }` pure compile-time block evaluated on `slime-vm`.
    Block,
}

/// Entry in a map/event literal (`0 => .Space`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapEntry {
    /// Key expression.
    pub key: Expr,
    /// Value expression.
    pub value: Expr,
    /// Full entry span.
    pub span: Span,
}

/// Single field in a struct literal (`pos: vec2(0.0, 0.0)` or shorthand `pos`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructLitField {
    /// Field name.
    pub name: Ident,
    /// Explicit value, or `None` when shorthand field punning is used.
    pub value: Option<Expr>,
    /// Full field span.
    pub span: Span,
}

/// Call-site passing mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArgMode {
    /// Default read/move argument.
    Normal,
    /// Explicit mutable inout argument (`mut world`).
    Mut,
    /// Explicit ownership-consuming argument (`take buf`).
    Take,
}

/// Single argument in a function/method call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallArg {
    /// Optional parameter label (`ticks:`, `after:`, `using:`).
    pub label: Option<Ident>,
    /// Call-site passing mode.
    pub mode: ArgMode,
    /// Argument value expression.
    pub value: Expr,
    /// Full argument span.
    pub span: Span,
}

/// `else` continuation on an `if` expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ElseBranch {
    /// `else { ... }`
    Block(Block),
    /// `else if ...`
    If(Box<Expr>),
}

/// Single arm inside a `match` expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchArm {
    /// Arm pattern (supports `|` or-patterns).
    pub pattern: Pattern,
    /// Optional guard expression (`if cond`).
    pub guard: Option<Expr>,
    /// Arm body expression.
    pub body: Expr,
    /// Full arm span.
    pub span: Span,
}

/// Binder in a `for` loop header (`id`, `mut p`, `(a, b)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForBinder {
    /// Whether `mut` precedes the binder.
    pub is_mut: bool,
    /// Bound pattern.
    pub pattern: Pattern,
    /// Full binder span.
    pub span: Span,
}

/// Parameter in a closure header (`|mut p: Particle|`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosureParam {
    /// Passing mode.
    pub mode: ParamMode,
    /// Binding pattern.
    pub pattern: Pattern,
    /// Optional type annotation.
    pub ty: Option<TypeExpr>,
    /// Full parameter span.
    pub span: Span,
}

/// Pattern node used in `let`, `for`, closures, and `match` arms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    /// Specific pattern form.
    pub kind: PatternKind,
    /// Exact source span.
    pub span: Span,
}

/// Variant payload of a [`Pattern`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatternKind {
    /// Wildcard pattern (`_`).
    Wildcard,
    /// Variable binding (`x`, `mut p`, `id @ 0..10`).
    Ident {
        /// Whether `mut` was specified.
        is_mut: bool,
        /// Bound name.
        name: Ident,
        /// Optional `@ subpattern` binding.
        subpattern: Option<Box<Pattern>>,
    },
    /// Literal pattern (`0`, `-1`, `"ok"`, `true`).
    Literal {
        /// Literal value.
        lit: Literal,
        /// Whether a unary `-` preceded a numeric literal.
        negated: bool,
    },
    /// Inclusive or half-open range pattern (`0..10`, `12..=14`).
    Range {
        /// Optional start bound.
        start: Option<Box<Pattern>>,
        /// Optional end bound.
        end: Option<Box<Pattern>>,
        /// `true` for `..=`, `false` for `..`.
        inclusive: bool,
    },
    /// Qualified unit variant or constant path (`None`, `Color::Red`, `Key.Space`).
    Path(Path),
    /// Implicit enum shorthand pattern (`.Space`, `.Move(dx, dy)`, `.Hit { speed }`).
    EnumShorthand {
        /// Variant name after `.`.
        name: Ident,
        /// Optional payload destructuring.
        payload: EnumPatPayload,
    },
    /// Tuple-struct or tuple-enum pattern (`Some(x)`, `Result::Ok(v)`).
    TupleStruct {
        /// Variant or struct path.
        path: Path,
        /// Positional subpatterns.
        fields: Vec<Pattern>,
    },
    /// Struct pattern (`Point { x, y: py, .. }`).
    Struct {
        /// Struct or variant path.
        path: Path,
        /// Named field subpatterns.
        fields: Vec<StructPatField>,
        /// Whether `..` ignored remaining fields.
        has_rest: bool,
    },
    /// Tuple pattern (`(a, b)`).
    Tuple(Vec<Pattern>),
    /// Slice pattern (`[first, second]`).
    Slice(Vec<Pattern>),
    /// Alternative pattern (`a | b | c`).
    Or(Vec<Pattern>),
    /// Recovered placeholder for malformed pattern syntax.
    Error,
}

/// Payload destructuring on an enum shorthand pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnumPatPayload {
    /// No payload (`.Space`).
    Unit,
    /// Tuple payload (`.Some(x)`).
    Tuple(Vec<Pattern>),
    /// Struct payload (`.Move { x, y }`).
    Struct {
        /// Field subpatterns.
        fields: Vec<StructPatField>,
        /// Whether `..` was present.
        has_rest: bool,
    },
}

/// Field entry inside a struct or struct-variant pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructPatField {
    /// Field name.
    pub name: Ident,
    /// Optional explicit subpattern (`y: py`); `None` means shorthand binding (`x`).
    pub pattern: Option<Pattern>,
    /// Whether `mut` preceded shorthand binding (`mut x`).
    pub is_mut: bool,
    /// Full field span.
    pub span: Span,
}
