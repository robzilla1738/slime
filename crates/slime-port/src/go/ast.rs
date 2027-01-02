//! Typed AST for Go source files.

/// Parsed Go source file.
#[derive(Clone, Debug, Default)]
pub struct GoFile {
    /// Package name declared by `package foo`.
    pub package: String,
    /// Imported paths.
    pub imports: Vec<(Option<String>, String, usize)>,
    /// Top-level declarations.
    pub decls: Vec<Decl>,
}

/// Top-level Go declaration.
#[derive(Clone, Debug)]
pub enum Decl {
    /// `type Name ...`.
    Type(TypeDecl),
    /// `const name [Type] = expr`.
    Const {
        /// Constant name.
        name: String,
        /// Optional explicit type.
        ty: Option<GoType>,
        /// Constant value expression.
        value: Expr,
        /// Active `iota` value inside the `const` block.
        iota: i64,
        /// 1-based line number.
        line: usize,
    },
    /// `var name [Type] [= expr]`.
    Var {
        /// Variable name.
        name: String,
        /// Optional explicit type.
        ty: Option<GoType>,
        /// Optional initializer.
        init: Option<Expr>,
        /// 1-based line number.
        line: usize,
    },
    /// `func [(recv)] Name(params) (results) { body }`.
    Func(FuncDecl),
}

/// Go type declaration (`struct`, `interface`, or alias/defined type).
#[derive(Clone, Debug)]
pub struct TypeDecl {
    /// Declared name.
    pub name: String,
    /// Generic type parameter names (`[T any]`).
    pub type_params: Vec<String>,
    /// Underlying type.
    pub ty: GoType,
    /// 1-based line number.
    pub line: usize,
}

/// Method signature declared inside a Go interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceMethod {
    /// Method name.
    pub name: String,
    /// Parameter types.
    pub params: Vec<GoType>,
    /// Result types.
    pub results: Vec<GoType>,
}

/// Go type expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoType {
    /// Named or qualified type (e.g. `int`, `string`, `pkg.Foo`, `error`).
    Named(String),
    /// Pointer `*T`.
    Ptr(Box<GoType>),
    /// Slice `[]T`.
    Slice(Box<GoType>),
    /// Fixed array `[N]T`.
    Array(String, Box<GoType>),
    /// Map `map[K]V`.
    Map(Box<GoType>, Box<GoType>),
    /// Channel `chan T` / `<-chan T` / `chan<- T`.
    Chan(Box<GoType>),
    /// Struct type with `(field_name, field_type)`.
    Struct(Vec<(String, GoType)>),
    /// Interface type (`None` when a method signature could not be fully parsed).
    Interface(Vec<(String, Option<InterfaceMethod>)>),
    /// Function type `func(...) ...`.
    Func(Vec<GoType>, Vec<GoType>),
    /// Variadic `...T`.
    Variadic(Box<GoType>),
}

/// Function parameter or result field.
#[derive(Clone, Debug)]
pub struct Field {
    /// Parameter/field name (empty for unnamed result).
    pub name: String,
    /// Field type.
    pub ty: GoType,
}

/// Go function or method declaration.
#[derive(Clone, Debug)]
pub struct FuncDecl {
    /// Optional method receiver.
    pub receiver: Option<Field>,
    /// Function name.
    pub name: String,
    /// Generic type parameter names (`[T any]`).
    pub type_params: Vec<String>,
    /// Parameters.
    pub params: Vec<Field>,
    /// Return types (0, 1, or multiple).
    pub results: Vec<Field>,
    /// Function body (`None` for external assembly/forward decls).
    pub body: Option<Vec<Stmt>>,
    /// 1-based line number.
    pub line: usize,
}

/// Go switch case clause.
#[derive(Clone, Debug)]
pub struct SwitchCase {
    /// Empty for `default`.
    pub exprs: Vec<Expr>,
    /// Case body statements.
    pub body: Vec<Stmt>,
}

/// One Go var spec, whose initializers all run before its names enter scope.
#[derive(Clone, Debug)]
pub struct VarSpec {
    /// Identifiers in declaration order, including blank targets.
    pub names: Vec<String>,
    /// Explicit type shared by the declared variables.
    pub ty: Option<GoType>,
    /// Initializers or one tuple-returning call, empty for zero initialization.
    pub values: Vec<Expr>,
    /// Declaration line.
    pub line: usize,
}

/// Go statement node.
#[derive(Clone, Debug)]
pub enum Stmt {
    /// Short variable declaration `a, b := exprs`.
    ShortVar(Vec<String>, Vec<Expr>, usize),
    /// One or more local var specs in their enclosing scope.
    Var(Vec<VarSpec>),
    /// Local type declaration(s) inside a function body.
    Type(Vec<TypeDecl>),
    /// Assignment `lhs op= rhs`.
    Assign {
        /// Left-hand targets.
        lhs: Vec<Expr>,
        /// Assignment operator.
        op: &'static str,
        /// Right-hand values.
        rhs: Vec<Expr>,
        /// Line number.
        line: usize,
    },
    /// `x++` or `x--`.
    IncDec(Expr, bool, usize),
    /// `if [init;] cond { then } [else { else_ }]`.
    If {
        /// Optional init statement.
        init: Option<Box<Stmt>>,
        /// Condition expression.
        cond: Expr,
        /// Then body.
        then_body: Vec<Stmt>,
        /// Optional else body (block or nested `If`).
        else_body: Vec<Stmt>,
        /// Line number.
        line: usize,
    },
    /// `for [init;] [cond;] [post] { body }`.
    For {
        /// Optional init statement.
        init: Option<Box<Stmt>>,
        /// Optional condition.
        cond: Option<Expr>,
        /// Optional post statement.
        post: Option<Box<Stmt>>,
        /// Body statements.
        body: Vec<Stmt>,
        /// Line number.
        line: usize,
    },
    /// `for [k [, v]] := range expr { body }`.
    ForRange {
        /// Optional key binding.
        key: Option<String>,
        /// Optional value binding.
        val: Option<String>,
        /// Range target expression.
        expr: Expr,
        /// Body statements.
        body: Vec<Stmt>,
        /// Line number.
        line: usize,
    },
    /// `switch [init;] [expr] { cases }`.
    Switch {
        /// Optional init statement before `;`.
        init: Option<Box<Stmt>>,
        /// Optional scrutinee (`None` for tagless switch).
        tag: Option<Expr>,
        /// Bound variable in `switch x := v.(type)`.
        type_bind: Option<String>,
        /// True for `switch x := v.(type)` or `switch v.(type)`.
        is_type_switch: bool,
        /// Case clauses.
        cases: Vec<SwitchCase>,
        /// Line number.
        line: usize,
    },
    /// `return exprs`.
    Return(Vec<Expr>, usize),
    /// `defer call`.
    Defer(Expr, usize),
    /// `go call`.
    Go(Expr, usize),
    /// `select { ... }`.
    Select(usize),
    /// `break`.
    Break(usize),
    /// `continue`.
    Continue(usize),
    /// `fallthrough`.
    Fallthrough(usize),
    /// `goto label`.
    Goto(String, usize),
    /// Expression statement.
    Expr(Expr, usize),
    /// Nested block `{ ... }`.
    Block(Vec<Stmt>, usize),
}

/// Go expression node.
#[derive(Clone, Debug)]
pub enum Expr {
    /// Integer literal text.
    Int(String, usize),
    /// Float literal text.
    Float(String, usize),
    /// String literal.
    Str(String, usize),
    /// Raw byte string literal (non-UTF-8 Go `"..."`).
    ByteStr(Vec<u8>, usize),
    /// Rune literal.
    Rune(String, usize),
    /// Identifier.
    Ident(String, usize),
    /// Selector `base.name`.
    Selector(Box<Expr>, String, usize),
    /// Index `base[idx]`.
    Index(Box<Expr>, Box<Expr>, usize),
    /// Slice `base[lo:hi]` (last bool = true when 3-index cap equals `hi`, forcing detached copy on `append`).
    Slice(Box<Expr>, Option<Box<Expr>>, Option<Box<Expr>>, bool, usize),
    /// Call `callee(args)`.
    Call(Box<Expr>, Vec<Expr>, usize),
    /// Composite literal `Type{ elems }` (keyed or positional).
    CompositeLit {
        /// Literal type text.
        ty: GoType,
        /// Elements `(optional key, value)`.
        elems: Vec<(Option<Expr>, Expr)>,
        /// Line number.
        line: usize,
    },
    /// Anonymous function literal `func(...) ... { ... }`.
    FuncLit {
        /// Params.
        params: Vec<Field>,
        /// Results.
        results: Vec<Field>,
        /// Body.
        body: Vec<Stmt>,
        /// Line number.
        line: usize,
    },
    /// Unary operator (`-`, `+`, `!`, `^`, `*`, `&`, `<-`).
    Unary(&'static str, Box<Expr>, usize),
    /// Binary operator.
    Binary(&'static str, Box<Expr>, Box<Expr>, usize),
    /// Type assertion `x.(T)`.
    TypeAssert(Box<Expr>, String, usize),
    /// Type expression passed to `make`/`new`.
    TypeArg(GoType, usize),
}

impl Expr {
    /// Returns the 1-based starting line of this expression.
    pub fn line(&self) -> usize {
        match self {
            Self::Int(_, l)
            | Self::Float(_, l)
            | Self::Str(_, l)
            | Self::ByteStr(_, l)
            | Self::Rune(_, l)
            | Self::Ident(_, l)
            | Self::Selector(_, _, l)
            | Self::Index(_, _, l)
            | Self::Slice(_, _, _, _, l)
            | Self::Call(_, _, l)
            | Self::CompositeLit { line: l, .. }
            | Self::FuncLit { line: l, .. }
            | Self::Unary(_, _, l)
            | Self::Binary(_, _, _, l)
            | Self::TypeAssert(_, _, l)
            | Self::TypeArg(_, l) => *l,
        }
    }
}
