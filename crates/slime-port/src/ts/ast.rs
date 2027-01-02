//! Typed AST for TypeScript modules.

use crate::ts::lex::TemplatePart;

/// Parsed TypeScript source file.
#[derive(Clone, Debug, Default)]
pub struct TsFile {
    /// Top-level items in source order.
    pub items: Vec<Item>,
}

/// Top-level TypeScript item.
#[derive(Clone, Debug)]
pub enum Item {
    /// `import ...` (summary text + line).
    Import(String, usize),
    /// A named import or re-export from another module.
    NamedImport {
        /// Source module specifier.
        from: String,
        /// Original name and optional local alias.
        names: Vec<(String, Option<String>)>,
        /// Public re-export.
        exported: bool,
        /// Source line.
        line: usize,
    },
    /// Interface name.
    Interface {
        /// Exported flag.
        is_export: bool,
        /// Interface name.
        name: String,
        /// Generic type parameter names.
        type_params: Vec<String>,
        /// Fields `(name, optional, type)`.
        fields: Vec<(String, bool, String)>,
        /// 1-based line number.
        line: usize,
    },
    /// `type Name = rhs`.
    TypeAlias {
        /// Exported flag.
        is_export: bool,
        /// Alias name.
        name: String,
        /// Generic type parameter names.
        type_params: Vec<String>,
        /// Raw type string.
        rhs: String,
        /// Parsed discriminated union variants when `rhs` is `{ kind: "a"; ... } | ...`.
        union_variants: Vec<(String, Vec<(String, String)>)>,
        /// Discriminant field name (e.g. `"kind"`, `"tag"`, `"type"`).
        union_tag: Option<String>,
        /// 1-based line number.
        line: usize,
    },
    /// `enum Name { A = 0, B = "b" }`.
    Enum {
        /// Exported flag.
        is_export: bool,
        /// Enum name.
        name: String,
        /// Members `(name, optional value expr)`.
        members: Vec<(String, Option<Expr>)>,
        /// 1-based line number.
        line: usize,
    },
    /// `class Name { fields; methods }`.
    Class {
        /// Exported flag.
        is_export: bool,
        /// Class name.
        name: String,
        /// Generic type parameter names.
        type_params: Vec<String>,
        /// Optional parent class name from `extends`.
        extends: Option<String>,
        /// Fields `(name, type)`.
        fields: Vec<(String, String)>,
        /// Methods (including `constructor`).
        methods: Vec<FnDecl>,
        /// 1-based line number.
        line: usize,
    },
    /// `function name(...) { ... }`.
    Fn(FnDecl),
    /// Named export of a module-level binding.
    ExportBinding(Stmt),
    /// Top-level statement (`const`, `let`, `test(...)`, etc.).
    Stmt(Stmt),
}

/// TypeScript parameter.
#[derive(Clone, Debug)]
pub struct Param {
    /// Parameter name.
    pub name: String,
    /// Optional TS type annotation string.
    pub ty: Option<String>,
    /// True if optional (`?`).
    pub optional: bool,
    /// True if rest parameter (`...args`).
    pub is_rest: bool,
    /// Optional default expression.
    pub default: Option<Expr>,
}

/// Function or method declaration.
#[derive(Clone, Debug)]
pub struct FnDecl {
    /// Exported flag.
    pub is_export: bool,
    /// Async flag.
    pub is_async: bool,
    /// Static method flag.
    pub is_static: bool,
    /// True for ES class getter `get prop()`.
    pub is_getter: bool,
    /// Generic type parameter names.
    pub type_params: Vec<String>,
    /// Name (`constructor` for class constructor).
    pub name: String,
    /// Signature without a body, e.g. an overload declaration.
    pub signature: bool,
    /// Parameters.
    pub params: Vec<Param>,
    /// Optional return type annotation.
    pub ret_ty: Option<String>,
    /// Body statements.
    pub body: Vec<Stmt>,
    /// 1-based line number.
    pub line: usize,
}

/// Switch case clause.
#[derive(Clone, Debug)]
pub struct SwitchCase {
    /// `None` for `default`.
    pub expr: Option<Expr>,
    /// Case body statements.
    pub body: Vec<Stmt>,
}

/// Statement node.
#[derive(Clone, Debug)]
pub enum Stmt {
    /// Object binding, with fields, optional defaults, source, and line.
    ObjectBinding(Vec<(String, Option<Expr>)>, Expr, usize),
    /// Array destructuring binding `const [a, , ...rest] = expr`.
    ArrayBinding(Vec<(Option<String>, bool)>, Expr, usize),
    /// Multiple comma-separated variable declarators in one statement.
    Decls(Vec<Stmt>),
    /// `const`/`let`/`var` declaration.
    Var {
        /// True if `const`.
        is_const: bool,
        /// Binding name.
        name: String,
        /// Optional TS type annotation.
        ty: Option<String>,
        /// Optional initializer.
        init: Option<Expr>,
        /// 1-based line number.
        line: usize,
    },
    /// Block `{ ... }`.
    Block(Vec<Stmt>, usize),
    /// `if (cond) then_s [else else_s]`.
    If {
        /// Condition.
        cond: Expr,
        /// Then statement.
        then_s: Box<Stmt>,
        /// Optional else statement.
        else_s: Option<Box<Stmt>>,
        /// Line number.
        line: usize,
    },
    /// `while (cond) body`.
    While {
        /// Condition.
        cond: Expr,
        /// Loop body.
        body: Box<Stmt>,
        /// Line number.
        line: usize,
    },
    /// `do body while (cond)`.
    DoWhile {
        /// Loop body.
        body: Box<Stmt>,
        /// Condition.
        cond: Expr,
        /// Line number.
        line: usize,
    },
    /// `for (init; cond; step) body`.
    For {
        /// Optional init stmt.
        init: Option<Box<Stmt>>,
        /// Optional condition.
        cond: Option<Expr>,
        /// Optional step expression.
        step: Option<Expr>,
        /// Body.
        body: Box<Stmt>,
        /// Line number.
        line: usize,
    },
    /// `for (const x of iter) body` or `for..in`.
    ForEach {
        /// True for `for..in`, false for `for..of`.
        is_in: bool,
        /// Binding name.
        var: String,
        /// Target expression.
        iter: Expr,
        /// Body.
        body: Box<Stmt>,
        /// Line number.
        line: usize,
    },
    /// `switch (expr) { cases }`.
    Switch {
        /// Scrutinee expression.
        expr: Expr,
        /// Cases.
        cases: Vec<SwitchCase>,
        /// Line number.
        line: usize,
    },
    /// `try { ... } catch (e) { ... } [finally { ... }]`.
    Try {
        /// Try body.
        try_body: Vec<Stmt>,
        /// Catch binding name.
        catch_var: Option<String>,
        /// Catch body.
        catch_body: Vec<Stmt>,
        /// Optional `finally` body.
        finally_body: Vec<Stmt>,
        /// Line number.
        line: usize,
    },
    /// `throw expr`.
    Throw(Expr, usize),
    /// `return [expr]`.
    Return(Option<Expr>, usize),
    /// `break`.
    Break(usize),
    /// `continue`.
    Continue(usize),
    /// Expression statement.
    Expr(Expr, usize),
}

/// Expression node.
#[derive(Clone, Debug)]
pub enum Expr {
    /// Numeric literal (possibly ending in `n` for BigInt).
    Num(String, usize),
    /// String literal.
    Str(String, usize),
    /// Template literal.
    Template(Vec<TemplatePart>, usize),
    /// Regex literal.
    Regex(String, usize),
    /// Boolean literal.
    Bool(bool, usize),
    /// Missing argument.
    Undefined(usize),
    /// Null value.
    Null(usize),
    /// Identifier (`this` mapped cleanly).
    Ident(String, usize),
    /// Array literal `[a, b]`.
    Array(Vec<Expr>, usize),
    /// Object literal `{ a: 1, b }`.
    Object(Vec<(String, Expr)>, usize),
    /// Arrow or function expression `(params) => body`.
    Arrow {
        /// True when declared `async`.
        is_async: bool,
        /// Parameters.
        params: Vec<Param>,
        /// Optional return type.
        ret_ty: Option<String>,
        /// Body statements (single return expr wrapped).
        body: Vec<Stmt>,
        /// Line number.
        line: usize,
    },
    /// Unary op (`-`, `+`, `!`, `~`, `typeof`, `await`, `void`, `++pre`, `--pre`).
    Unary(&'static str, Box<Expr>, usize),
    /// Postfix op (`++post`, `--post`, `!nonnull`).
    Postfix(&'static str, Box<Expr>, usize),
    /// Binary or assignment op.
    Binary(&'static str, Box<Expr>, Box<Expr>, usize),
    /// Ternary `cond ? t : f`.
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>, usize),
    /// Type assertion `expr as T`.
    As(Box<Expr>, String, usize),
    /// Function call (with optional-chaining flag for `fn?.(args)`).
    Call(Box<Expr>, Vec<Expr>, bool, usize),
    /// `new Ctor<T...>(args)`.
    New(Box<Expr>, Vec<String>, Vec<Expr>, usize),
    /// Index access `base[idx]` (with optional-chaining flag for `base?.[idx]`).
    Index(Box<Expr>, Box<Expr>, bool, usize),
    /// Member access `base.field` (or `base?.field`).
    Member {
        /// Base expression.
        base: Box<Expr>,
        /// Field name.
        field: String,
        /// True when optional chaining `?.`.
        optional: bool,
        /// Line number.
        line: usize,
    },
}

impl Expr {
    /// Returns the 1-based starting line of this expression.
    pub fn line(&self) -> usize {
        match self {
            Self::Num(_, l)
            | Self::Str(_, l)
            | Self::Template(_, l)
            | Self::Regex(_, l)
            | Self::Bool(_, l)
            | Self::Undefined(l)
            | Self::Null(l)
            | Self::Ident(_, l)
            | Self::Array(_, l)
            | Self::Object(_, l)
            | Self::Arrow { line: l, .. }
            | Self::Unary(_, _, l)
            | Self::Postfix(_, _, l)
            | Self::Binary(_, _, _, l)
            | Self::Ternary(_, _, _, l)
            | Self::As(_, _, l)
            | Self::Call(_, _, _, l)
            | Self::New(_, _, _, l)
            | Self::Index(_, _, _, l)
            | Self::Member { line: l, .. } => *l,
        }
    }
}
