//! Typed AST for Blood modules, declarations, statements, and expressions.

/// A parsed Blood source file.
#[derive(Clone, Debug, Default)]
pub struct BloodFile {
    /// Optional `namespace a.b.c`.
    pub namespace: Option<Vec<String>>,
    /// Top-level items in source order.
    pub items: Vec<Item>,
    /// Package may enter asynchronous code while a step bound is active.
    pub uses_workers: bool,
    /// Explicit production and test-only Scheduler grants from package.blood.
    pub scheduler_grant: (bool, bool),
}

/// An attribute attached to a declaration (e.g. `@derive(Copy, std.SoA)`, `@overflow(wrap)`).
#[derive(Clone, Debug)]
pub struct Attr {
    /// Attribute name (without `@`).
    pub name: String,
    /// Raw argument tokens inside `(...)` when present.
    pub args: Vec<String>,
}

/// One leaf of a possibly nested Blood import tree.
#[derive(Clone, Debug)]
pub struct Import {
    /// Namespace segments followed by a name or a wildcard.
    pub path: Vec<String>,
    /// Local binding in the importing namespace.
    pub alias: Option<String>,
}

/// Top-level Blood item.
#[derive(Clone, Debug)]
pub enum Item {
    /// `struct` declaration.
    Struct(StructDecl),
    /// `enum` declaration.
    Enum(EnumDecl),
    /// `fn` declaration.
    Fn(FnDecl),
    /// `const` declaration.
    Const(ConstDecl),
    /// `use` / `import` declaration.
    Use {
        /// Public declarations also contribute to namespace exports.
        is_pub: bool,
        /// Leaves in source order.
        targets: Vec<Import>,
        /// Line of the declaration.
        line: usize,
    },
    /// `test "name" { ... }` block.
    Test(TestDecl),
    /// `property "name" { ... }` block.
    Property(TestDecl),
    /// Generic contract. Required methods have no body.
    Trait {
        /// Visibility at the package boundary.
        is_pub: bool,
        /// Local trait name.
        name: String,
        /// Type parameters, including bounds.
        generics: Vec<String>,
        /// Signatures in declaration order.
        methods: Vec<FnDecl>,
        /// Source location.
        line: usize,
    },
    /// `impl` block.
    Impl(ImplDecl),
    /// `layer` capability provider/wrapper declaration.
    Layer(LayerDecl),
    /// `service` / `shareable service` capability interface declaration.
    Service(ServiceDecl),
    /// `extern` / `handler` / `type` / unrecognized declaration preserved for honest diagnostics.
    Unsupported {
        /// Keyword introducing the item.
        kind: String,
        /// Optional item name.
        name: String,
        /// Raw summary text.
        raw: String,
        /// 1-based line number.
        line: usize,
        /// True when it crosses an unsafe/foreign trust boundary.
        is_trusted: bool,
    },
}

/// `layer` declaration implementing one or more capabilities/services.
#[derive(Clone, Debug)]
pub struct LayerDecl {
    /// Leading attributes.
    pub attrs: Vec<Attr>,
    /// True if `pub`.
    pub is_pub: bool,
    /// Dotted layer name (e.g. `FailingCrypto`, `Filter.By`).
    pub name: String,
    /// Constructor parameters (empty when unit layer).
    pub params: Vec<Param>,
    /// Capabilities provided by this layer (after `:`).
    pub provides: Vec<String>,
    /// Capabilities required by this layer (after `needs`).
    pub needs: Vec<String>,
    /// Error types declared by this layer (after `fails`).
    pub fails: Vec<String>,
    /// Leading setup statements (`let`/`defer`) before capability methods.
    pub setup: Vec<Stmt>,
    /// Implemented capability methods.
    pub methods: Vec<FnDecl>,
    /// True when the body ends with `..` forwarding remaining operations.
    pub has_rest: bool,
    /// 1-based line number.
    pub line: usize,
}

/// `service` / `shareable service` declaration.
#[derive(Clone, Debug)]
pub struct ServiceDecl {
    /// True if `pub`.
    pub is_pub: bool,
    /// True if marked `shareable`.
    pub is_shareable: bool,
    /// Service name.
    pub name: String,
    /// Declared method signatures.
    pub methods: Vec<FnDecl>,
    /// 1-based line number.
    pub line: usize,
}

/// Struct field declaration.
#[derive(Clone, Debug)]
pub struct FieldDecl {
    /// Field visibility.
    pub is_pub: bool,
    /// Field name.
    pub name: String,
    /// Field type.
    pub ty: TypeExpr,
    /// Value to insert when a record literal omits this field.
    pub default: Option<Expr>,
}

/// Struct declaration.
#[derive(Clone, Debug)]
pub struct StructDecl {
    /// Leading attributes.
    pub attrs: Vec<Attr>,
    /// True if `pub`.
    pub is_pub: bool,
    /// Struct name.
    pub name: String,
    /// Generic type parameter names.
    pub generics: Vec<String>,
    /// Struct fields.
    pub fields: Vec<FieldDecl>,
    /// 1-based line number.
    pub line: usize,
}

/// Enum variant declaration.
#[derive(Clone, Debug)]
pub struct VariantDecl {
    /// Variant name.
    pub name: String,
    /// Tuple payload types (empty for unit or struct variants).
    pub tuple_fields: Vec<TypeExpr>,
    /// Named struct payload fields (empty for unit or tuple variants).
    pub struct_fields: Vec<FieldDecl>,
}

/// Enum declaration.
#[derive(Clone, Debug)]
pub struct EnumDecl {
    /// Leading attributes.
    pub attrs: Vec<Attr>,
    /// True if `pub`.
    pub is_pub: bool,
    /// Enum name.
    pub name: String,
    /// Generic type parameter names.
    pub generics: Vec<String>,
    /// Enum variants.
    pub variants: Vec<VariantDecl>,
    /// 1-based line number.
    pub line: usize,
}

/// Function parameter.
#[derive(Clone, Debug)]
pub struct Param {
    /// True when marked `mut`.
    pub is_mut: bool,
    /// True when marked `take`.
    pub is_take: bool,
    /// Parameter name.
    pub name: String,
    /// Parameter type (omitted only for bare `self`).
    pub ty: Option<TypeExpr>,
    /// Default expression evaluated only when omitted.
    pub default: Option<Expr>,
}

/// Function declaration.
#[derive(Clone, Debug)]
pub struct FnDecl {
    /// Leading attributes.
    pub attrs: Vec<Attr>,
    /// True if `pub`.
    pub is_pub: bool,
    /// Function name.
    pub name: String,
    /// Generic type parameters.
    pub generics: Vec<String>,
    /// Parameter list.
    pub params: Vec<Param>,
    /// Optional explicit return type.
    pub ret_ty: Option<TypeExpr>,
    /// Borrowed return tied to the source receiver or parameter.
    pub ret_view: bool,
    /// Explicitly named owners of a returned view.
    pub origins: Vec<String>,
    /// Blood `needs { ... }` capability set.
    pub needs: Vec<String>,
    /// Blood `fails { ... }` error type set.
    pub fails: Vec<String>,
    /// Optional function body (`None` for extern/trait declarations).
    pub body: Option<Vec<Stmt>>,
    /// 1-based line number.
    pub line: usize,
}

/// Constant declaration.
#[derive(Clone, Debug)]
pub struct ConstDecl {
    /// True if `pub`.
    pub is_pub: bool,
    /// Constant name.
    pub name: String,
    /// Constant type.
    pub ty: TypeExpr,
    /// Constant initializer.
    pub value: Expr,
    /// 1-based line number.
    pub line: usize,
}

/// Test or property block.
#[derive(Clone, Debug)]
pub struct TestDecl {
    /// Test label.
    pub name: String,
    /// Generator attributes for `prop` campaigns. Ordinary tests use the seed ring.
    pub campaign: Option<Vec<Attr>>,
    /// A u64 test seed, or the first generated input for a property.
    pub seed: Option<String>,
    /// Blood `needs { ... }` capabilities.
    pub needs: Vec<String>,
    /// Body statements.
    pub body: Vec<Stmt>,
    /// 1-based line number.
    pub line: usize,
}

/// `impl` block.
#[derive(Clone, Debug)]
pub struct ImplDecl {
    /// Parameters bound by this implementation.
    pub generics: Vec<String>,
    /// Concrete or parametric arguments supplied to the trait.
    pub trait_args: Vec<TypeExpr>,
    /// Optional trait name (`impl Trait for Target`).
    pub trait_name: Option<String>,
    /// Target type.
    pub target: TypeExpr,
    /// Methods inside the `impl`.
    pub methods: Vec<FnDecl>,
    /// 1-based line number.
    pub line: usize,
}

/// Blood type expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeExpr {
    /// Named/qualified type path with optional generic arguments (e.g. `Vec<f32>`, `Particle.SoA.View`).
    Path {
        /// Dot-separated segments.
        segments: Vec<String>,
        /// Type arguments inside `<...>`.
        args: Vec<TypeExpr>,
    },
    /// Unsigned const generic argument.
    Number(String),
    /// Fixed-length array type.
    Array(Box<TypeExpr>, String),
    /// Slice type.
    Slice(Box<TypeExpr>),
    /// A borrowed value, including a nested Option payload.
    View(Box<TypeExpr>),
    /// Explicit mutable callback parameter.
    Mutable(Box<TypeExpr>),
    /// Tuple type `(A, B)`.
    Tuple(Vec<TypeExpr>),
    /// A non-escaping callback argument.
    Callback(Vec<TypeExpr>,Box<TypeExpr>),
    /// Unit type `()`.
    Unit,
}

/// Pattern in `let`, `match`, or `is`.
#[derive(Clone, Debug)]
pub enum Pattern {
    /// `_`.
    Wild,
    /// Binding name.
    Ident(String),
    /// Tuple pattern `(a, b)`.
    Tuple(Vec<Pattern>),
    /// Variant pattern `.Ok(x)` or `Foo.Bar(x)` or `.Insert`.
    Variant {
        /// Optional qualifier path before the variant name.
        prefix: Option<String>,
        /// Variant name.
        name: String,
        /// Optional payload patterns.
        args: Vec<Pattern>,
    },
    /// Record or enum payload matched by name, with optional rest.
    Record {
        /// A leading empty segment represents an inferred enum qualifier.
        path: Vec<String>,
        /// Bindings in source order.
        fields: Vec<(String, Pattern)>,
        /// True for a trailing rest pattern.
        rest: bool,
    },
    /// Require success and trap on an unmatched value.
    Assert(Box<Pattern>),
    /// Literal pattern.
    Lit(Expr),
}

/// Match arm.
#[derive(Clone, Debug)]
pub struct MatchArm {
    /// Arm pattern.
    pub pat: Pattern,
    /// Optional `if` guard expression.
    pub guard: Option<Expr>,
    /// Arm body expression or block.
    pub body: Expr,
}

/// Statement inside a block.
#[derive(Clone, Debug)]
pub enum Stmt {
    /// `let pat [: ty] = expr`.
    Let {
        /// Pattern bound.
        pat: Pattern,
        /// Optional explicit type annotation.
        ty: Option<TypeExpr>,
        /// Initializer expression.
        init: Expr,
        /// Diverging alternative of a checked binding.
        fallback: Option<Vec<Stmt>>,
        /// 1-based line number.
        line: usize,
    },
    /// Assignment or compound assignment (`lhs op= rhs`).
    Assign {
        /// Left-hand place expression.
        target: Expr,
        /// Operator (`=`, `+=`, `-=`, `*=`, `/=`, `%=`, `&=`, `|=`, `^=`).
        op: &'static str,
        /// Right-hand value expression.
        value: Expr,
        /// 1-based line number.
        line: usize,
    },
    /// `return [expr]`.
    Return(Option<Expr>, usize),
    /// `fail expr`.
    Fail(Expr, usize),
    /// `break`.
    Break(Option<Box<Expr>>, usize),
    /// `continue`.
    Continue(usize),
    /// `defer stmt_or_expr`.
    Defer(Box<Expr>, usize),
    /// Cleanup that executes only on failure.
    ErrDefer(Box<Expr>, usize),
    /// `assert expr [, msg]`.
    Assert(Expr, Option<Expr>, usize),
    /// `for var in iter { body }`.
    For {
        /// True for `for x in mut xs`.
        is_mut: bool,
        /// Iterate over owned elements rather than borrows.
        consuming: bool,
        /// Loop binding, potentially nested tuple or record pattern.
        var: Pattern,
        /// Optional explicit iteration element type.
        ty: Option<TypeExpr>,
        /// Iterator or range expression.
        iter: Expr,
        /// Value when the loop exhausts the range.
        exhausted: Option<Vec<Stmt>>,
        /// Loop body statements.
        body: Vec<Stmt>,
        /// 1-based line number.
        line: usize,
    },
    /// `while cond { body }`.
    While {
        /// Loop condition (including `expr is .Some(x)`).
        cond: Expr,
        /// Loop body statements.
        body: Vec<Stmt>,
        /// 1-based line number.
        line: usize,
    },
    /// Expression statement.
    Expr(Expr),
}

/// Expression node.
#[derive(Clone, Debug)]
pub enum Expr {
    /// Integer literal text.
    Int(String, usize),
    /// Float literal text.
    Float(String, usize),
    /// Boolean literal.
    Bool(bool, usize),
    /// String literal (unescaped).
    Str(String, usize),
    /// Prefixes paired with expressions, followed by a trailing literal.
    Format(Vec<(String, Expr)>, String, usize),
    /// Char literal (raw contents).
    Char(String, usize),
    /// Identifier.
    Ident(String, usize),
    /// Leading-dot variant constructor `.Ok(x)` or `.Insert`.
    DotVariant {
        /// Explicit built-in enum instantiation at the constructor site.
        owner: Option<TypeExpr>,
        /// Variant name.
        name: String,
        /// Arguments (if called with `(...)`).
        args: Option<Vec<Expr>>,
        /// Line number.
        line: usize,
    },
    /// Tuple literal `(a, b)` or unit `()`.
    Tuple(Vec<Expr>, usize),
    /// Array literal `[a, b]`.
    Array(Vec<Expr>, usize),
    /// Repeated element initialized once.
    Repeat(Box<Expr>, Box<Expr>, usize),
    /// List comprehension with one scoped input.
    Comprehension(Box<Expr>, String, Box<Expr>, usize),
    /// Struct literal `Name { field: expr, ... }`.
    StructLit {
        /// Type path segments.
        path: Vec<String>,
        /// Explicit source type arguments on a generic record constructor.
        type_args: Vec<TypeExpr>,
        /// Fields `(name, value)`.
        fields: Vec<(String, Expr)>,
        /// Optional base evaluated once after the supplied fields.
        base: Option<Box<Expr>>,
        /// Line number.
        line: usize,
    },
    /// Field access `base.field`.
    Field(Box<Expr>, String, usize),
    /// Index access `base[idx]`.
    Index(Box<Expr>, Box<Expr>, usize),
    /// Open-ended slice bounds, with either endpoint absent.
    OpenRange(Option<Box<Expr>>, Option<Box<Expr>>, usize),
    /// Function or method call.
    Call {
        /// Callee expression.
        callee: Box<Expr>,
        /// Optional explicit type args `<T>`.
        type_args: Vec<TypeExpr>,
        /// Call arguments `(is_mut, is_take, expr)`.
        args: Vec<(bool, bool, Expr)>,
        /// Line number.
        line: usize,
    },
    /// Unary op (`-`, `!`, `~`, `try`, `spawn`).
    Unary(&'static str, Box<Expr>, usize),
    /// Binary op (`+`, `-`, `*`, `/`, `%`, `<<`, `>>`, `&`, `|`, `^`, `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `..`, `..=`).
    Binary(&'static str, Box<Expr>, Box<Expr>, usize),
    /// Postfix `?`.
    TryQ(Box<Expr>, usize),
    /// Re-propagate a caught error from a catch arm.
    Rethrow(usize),
    /// Extract the payload of an asserted error, trapping on success.
    CheckedError(Box<Expr>, usize),
    /// `expr is pat`.
    Is(Box<Expr>, Box<Pattern>, usize),
    /// `expr catch { pat => body, ... }`.
    Catch(Box<Expr>, Vec<MatchArm>, usize),
    /// `if cond { then } [else { else_ }]`.
    If {
        /// Condition.
        cond: Box<Expr>,
        /// Then block.
        then_body: Vec<Stmt>,
        /// Optional else branch.
        else_body: Option<Box<Expr>>,
        /// Line number.
        line: usize,
    },
    /// `match scrut { arms }`.
    Match {
        /// Scrutinee expression.
        scrutinee: Box<Expr>,
        /// Match arms.
        arms: Vec<MatchArm>,
        /// Line number.
        line: usize,
    },
    /// Parenthesized expression preserving source precedence.
    Paren(Box<Expr>, usize),
    /// Block expression `{ stmts }`.
    Block(Vec<Stmt>, usize),
    /// Closure expression `|params| body`.
    Closure {
        /// Parameter patterns.
        params: Vec<Pattern>,
        /// Written parameter types including mutable slot modes.
        annotations: Vec<Option<TypeExpr>>,
        /// Closure body statements.
        body: Vec<Stmt>,
        /// Line number.
        line: usize,
    },
    /// `provide { P1(args), ... } { body }` capability binding block.
    Provide {
        /// Ordered `(provider_path, constructor_args)` list.
        providers: Vec<(String, Vec<Expr>)>,
        /// Scoped body statements.
        body: Vec<Stmt>,
        /// Line number.
        line: usize,
    },
    /// `handler` / `resume` / `unsafe` / `comptime` block preserved with diagnostic.
    SpecialBlock {
        /// Keyword (`handler`, `resume`, `unsafe`, `comptime`).
        kind: String,
        /// Raw body text approximation.
        body: Vec<Stmt>,
        /// Line number.
        line: usize,
    },
}

impl Expr {
    /// Returns the 1-based starting line of this expression.
    pub fn line(&self) -> usize {
        match self {
            Self::Int(_, l)
            | Self::Float(_, l)
            | Self::Bool(_, l)
            | Self::Str(_, l)
            | Self::Format(_,_,l)
            | Self::Char(_, l)
            | Self::Ident(_, l)
            | Self::DotVariant { line: l, .. }
            | Self::Tuple(_, l)
            | Self::Array(_, l)
            | Self::Repeat(_, _, l)
            | Self::Comprehension(_, _, _, l)
            | Self::StructLit { line: l, .. }
            | Self::Field(_, _, l)
            | Self::Index(_, _, l)
            | Self::OpenRange(_, _, l)
            | Self::Call { line: l, .. }
            | Self::Unary(_, _, l)
            | Self::Binary(_, _, _, l)
            | Self::TryQ(_, l)
            | Self::Rethrow(l)
            | Self::CheckedError(_, l)
            | Self::Is(_, _, l)
            | Self::Catch(_, _, l)
            | Self::If { line: l, .. }
            | Self::Match { line: l, .. }
            | Self::Paren(_, l)
            | Self::Block(_, l)
            | Self::Closure { line: l, .. }
            | Self::Provide { line: l, .. }
            | Self::SpecialBlock { line: l, .. } => *l,
        }
    }
}
