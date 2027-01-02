//! Typed AST for C11 translation units.

use crate::c::lex::CDefine;

/// Parsed C translation unit.
#[derive(Clone, Debug, Default)]
pub struct CUnit {
    /// `#define` macros captured during lexing.
    pub defines: Vec<CDefine>,
    /// Top-level items in source order.
    pub items: Vec<Item>,
}

/// C type representation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CType {
    /// Base type name (e.g. `int`, `uint32_t`, `struct Foo`, `void`).
    pub base: String,
    /// Pointer indirection count (`0` = value, `1` = `T*`, etc.).
    pub ptr_depth: usize,
    /// True if `const` qualified.
    pub is_const: bool,
    /// True if `unsigned` modifier was present.
    pub is_unsigned: bool,
    /// Array dimensions when declared as `T x[N]` or `T x[]` (`None` = unsized `[]`).
    pub array_dims: Vec<Option<String>>,
    /// True when declared as `struct` tag.
    pub is_struct: bool,
    /// True when declared as `enum` tag.
    pub is_enum: bool,
    /// True when declared as `union` tag.
    pub is_union: bool,
    /// Typed function-pointer signature `(ret_ty, param_tys)` when fully parsed.
    pub fn_sig: Option<(Box<CType>, Vec<CType>)>,
}

impl CType {
    /// Simple value type constructor.
    pub fn simple(base: impl Into<String>) -> Self {
        Self {
            base: base.into(),
            ptr_depth: 0,
            is_const: false,
            is_unsigned: false,
            array_dims: Vec::new(),
            is_struct: false,
            is_enum: false,
            is_union: false,
            fn_sig: None,
        }
    }
}

/// Top-level C item.
#[derive(Clone, Debug)]
pub enum Item {
    /// `struct` or `union` definition.
    Struct {
        /// True when declared as `union`.
        is_union: bool,
        /// Tag or typedef name.
        name: String,
        /// Fields `(name, type)`.
        fields: Vec<(String, CType)>,
        /// 1-based line number.
        line: usize,
    },
    /// `enum` definition.
    Enum {
        /// Enum name (empty if anonymous).
        name: String,
        /// Variants `(name, optional explicit value)`.
        variants: Vec<(String, Option<Expr>)>,
        /// 1-based line number.
        line: usize,
    },
    /// `typedef Base Alias`.
    Typedef {
        /// Alias name.
        name: String,
        /// Target type.
        ty: CType,
        /// 1-based line number.
        line: usize,
    },
    /// Function definition or prototype.
    Fn(FnDecl),
    /// Global variable or constant declaration.
    Global {
        /// Storage is private to this translation unit.
        is_static: bool,
        /// Variable name.
        name: String,
        /// Variable type.
        ty: CType,
        /// Optional initializer.
        init: Option<Expr>,
        /// 1-based line number.
        line: usize,
    },
}

/// Function parameter.
#[derive(Clone, Debug)]
pub struct Param {
    /// Parameter name (may be empty in prototypes).
    pub name: String,
    /// Parameter type.
    pub ty: CType,
}

/// Function declaration/definition.
#[derive(Clone, Debug)]
pub struct FnDecl {
    /// True if `static`.
    pub is_static: bool,
    /// True if `inline`.
    pub is_inline: bool,
    /// True if variadic (`...`).
    pub is_variadic: bool,
    /// Function name.
    pub name: String,
    /// Return type.
    pub ret_ty: CType,
    /// Parameters.
    pub params: Vec<Param>,
    /// Body (`None` for forward declarations).
    pub body: Option<Vec<Stmt>>,
    /// 1-based line number.
    pub line: usize,
}

/// Switch case group.
#[derive(Clone, Debug)]
pub struct SwitchCase {
    /// Case labels (`None` denotes `default`).
    pub labels: Vec<Option<Expr>>,
    /// Statements in this case body.
    pub body: Vec<Stmt>,
    /// True when the case ended without `break`/`return`/`goto`.
    pub falls_through: bool,
}

/// Statement node.
#[derive(Clone, Debug)]
pub enum Stmt {
    /// Local variable declaration(s).
    VarDecl {
        /// True when declared with `static` storage duration.
        is_static: bool,
        /// Declared type.
        ty: CType,
        /// Variable name.
        name: String,
        /// Optional initializer.
        init: Option<Expr>,
        /// 1-based line number.
        line: usize,
    },
    /// A comma-separated declaration introduces no new lexical scope.
    Declarations(Vec<Stmt>),
    /// Integer constants visible until the end of the containing block.
    Enum(Vec<(String, Option<Expr>)>, usize),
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
        /// 1-based line number.
        line: usize,
    },
    /// `while (cond) body`.
    While {
        /// Condition.
        cond: Expr,
        /// Loop body.
        body: Box<Stmt>,
        /// 1-based line number.
        line: usize,
    },
    /// `do body while (cond);`.
    DoWhile {
        /// Loop body.
        body: Box<Stmt>,
        /// Loop condition.
        cond: Expr,
        /// 1-based line number.
        line: usize,
    },
    /// `for (init; cond; step) body`.
    For {
        /// Optional initializer statements (var decl or expr).
        init: Option<Box<Stmt>>,
        /// Optional loop condition.
        cond: Option<Expr>,
        /// Optional step expression.
        step: Option<Expr>,
        /// Loop body.
        body: Box<Stmt>,
        /// 1-based line number.
        line: usize,
    },
    /// `switch (expr) { cases }`.
    Switch {
        /// Scrutinee expression.
        expr: Expr,
        /// Cases.
        cases: Vec<SwitchCase>,
        /// 1-based line number.
        line: usize,
    },
    /// `return [expr];`.
    Return(Option<Expr>, usize),
    /// `break;`.
    Break(usize),
    /// `continue;`.
    Continue(usize),
    /// `goto label;`.
    Goto(String, usize),
    /// `label: stmt`.
    Label(String, Box<Stmt>, usize),
    /// Inline assembly (`__asm__` / `asm`).
    Asm(String, usize),
    /// Expression statement.
    Expr(Expr, usize),
    /// Empty `;`.
    Empty(usize),
}

/// Expression node.
#[derive(Clone, Debug)]
pub enum Expr {
    /// Integer literal text.
    Int(String, usize),
    /// Float literal text.
    Float(String, usize),
    /// String literal (unescaped).
    Str(String, usize),
    /// Char literal (raw).
    Char(String, usize),
    /// Identifier.
    Ident(String, usize),
    /// Brace initializer `{ a, b, ... }`.
    InitList(Vec<Expr>, usize),
    /// Struct initializer with an explicit field designator.
    Designated(String, Box<Expr>, usize),
    /// Array initializer with an explicit index designator `[idx] = val`.
    ArrayDesignated(Box<Expr>, Box<Expr>, usize),
    /// C cast `(T)expr`.
    Cast(CType, Box<Expr>, usize),
    /// `sizeof(T)` or `sizeof expr`.
    Sizeof(String, usize),
    /// Unary op (`-`, `+`, `!`, `~`, `*`, `&`, `++pre`, `--pre`).
    Unary(&'static str, Box<Expr>, usize),
    /// Postfix op (`++post`, `--post`).
    Postfix(&'static str, Box<Expr>, usize),
    /// Binary or assignment op.
    Binary(&'static str, Box<Expr>, Box<Expr>, usize),
    /// Ternary `cond ? t : f`.
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>, usize),
    /// Function call.
    Call(Box<Expr>, Vec<Expr>, usize),
    /// Array indexing `base[idx]`.
    Index(Box<Expr>, Box<Expr>, usize),
    /// Member access `base.field` or `base->field`.
    Member {
        /// Base expression.
        base: Box<Expr>,
        /// Field name.
        field: String,
        /// True when `->`.
        is_arrow: bool,
        /// 1-based line number.
        line: usize,
    },
}

impl Expr {
    /// Returns the 1-based line number of this expression.
    pub fn line(&self) -> usize {
        match self {
            Self::Int(_, l)
            | Self::Float(_, l)
            | Self::Str(_, l)
            | Self::Char(_, l)
            | Self::Ident(_, l)
            | Self::InitList(_, l)
            | Self::Designated(_, _, l)
            | Self::ArrayDesignated(_, _, l)
            | Self::Cast(_, _, l)
            | Self::Sizeof(_, l)
            | Self::Unary(_, _, l)
            | Self::Postfix(_, _, l)
            | Self::Binary(_, _, _, l)
            | Self::Ternary(_, _, _, l)
            | Self::Call(_, _, l)
            | Self::Index(_, _, l)
            | Self::Member { line: l, .. } => *l,
        }
    }
}
