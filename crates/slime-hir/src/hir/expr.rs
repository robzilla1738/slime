//! HIR blocks, statements, expressions and const lengths.

use super::*;

/// Resolved block of statements and optional tail expression.
#[derive(Clone, Debug)]
pub struct HirBlock {
    /// Unique HIR ID.
    pub id: HirId,
    /// Statements in order.
    pub stmts: Vec<HirStmt>,
    /// Optional trailing expression.
    pub tail: Option<Box<HirExpr>>,
    /// Span.
    pub span: Span,
}

/// Resolved statement.
#[derive(Clone, Debug)]
pub struct HirStmt {
    /// Unique HIR ID.
    pub id: HirId,
    /// Statement kind.
    pub kind: HirStmtKind,
    /// Span.
    pub span: Span,
}

/// Specific form of a [`HirStmt`].
#[derive(Clone, Debug)]
pub enum HirStmtKind {
    /// `let [mut] pat [: ty] = init`
    Let {
        /// Mutability flag.
        is_mut: bool,
        /// Binding pattern.
        pattern: HirPattern,
        /// Optional type annotation.
        ty: Option<Box<HirType>>,
        /// Optional contextual loan-source names (`from src`).
        from_sources: Vec<String>,
        /// Initializer expression.
        init: HirExpr,
        /// Diverging fallback on pattern mismatch.
        else_branch: Option<Box<HirBlock>>,
    },
    /// Assignment or compound assignment.
    Assign {
        /// Place expression.
        target: HirExpr,
        /// Assignment operator.
        op: AssignOp,
        /// Assigned value.
        value: HirExpr,
    },
    /// Expression statement.
    Expr {
        /// Evaluated expression.
        expr: HirExpr,
        /// Whether terminated by `;`.
        has_semi: bool,
    },
    /// Compute workgroup shared memory declaration (`@workgroup_var var name: [T; N]`).
    WorkgroupVar {
        /// Local binding ID.
        local: LocalId,
        /// Variable name.
        name: String,
        /// Declared type.
        ty: Box<HirType>,
    },
    /// `defer <expr>` — runs on every exit from the enclosing block.
    Defer {
        /// Cleanup expression.
        body: HirExpr,
    },
    /// `errdefer <expr>` — runs on error exit from the enclosing block.
    ErrDefer {
        /// Cleanup expression.
        body: HirExpr,
    },
    /// Nested item ignored/lowered separately.
    Item,
}

/// Resolved expression node.
#[derive(Clone, Debug)]
pub struct HirExpr {
    /// Unique HIR ID.
    pub id: HirId,
    /// Expression kind.
    pub kind: HirExprKind,
    /// Source span.
    pub span: Span,
}

/// Specific form of a [`HirExpr`].
#[derive(Clone, Debug)]
pub enum HirExprKind {
    /// Literal value.
    Literal(Literal),
    /// Resolved identifier or path.
    Path {
        /// Dotted segments as written.
        segments: Vec<String>,
        /// Resolved target of the path (or prefix if member access follows).
        res: Resolution,
    },
    /// Implicit enum shorthand (`.Space`, `.NegativeRadius`, `.NoteOn { ... }`).
    EnumShorthand {
        /// Variant name.
        name: String,
        /// Optional positional/named call arguments.
        args: Option<Vec<HirCallArg>>,
    },
    /// Tuple expression.
    Tuple(Vec<HirExpr>),
    /// Array literal.
    Array(Vec<HirExpr>),
    /// Repeat array `[val; count]`.
    ArrayRepeat {
        /// Element expression.
        value: Box<HirExpr>,
        /// Count expression.
        count: Box<HirExpr>,
        /// Evaluated constant length if literal.
        const_len: Option<usize>,
    },
    /// Map literal `[k => v]`.
    MapLit(Vec<(HirExpr, HirExpr)>),
    /// Struct literal.
    StructLit {
        /// Target struct resolution.
        res: Resolution,
        /// Type name as written.
        name: String,
        /// Field initializers `(field_name, value_expr, span)`.
        fields: Vec<(String, HirExpr, Span)>,
        /// Optional `..rest`.
        rest: Option<Box<HirExpr>>,
    },
    /// Unary prefix operation.
    Unary {
        /// Operator.
        op: UnaryOp,
        /// Operand.
        expr: Box<HirExpr>,
    },
    /// Binary infix operation.
    Binary {
        /// Operator.
        op: BinaryOp,
        /// Left operand.
        lhs: Box<HirExpr>,
        /// Right operand.
        rhs: Box<HirExpr>,
    },
    /// Range expression.
    Range {
        /// Optional start.
        start: Option<Box<HirExpr>>,
        /// Optional end.
        end: Option<Box<HirExpr>>,
        /// Inclusive `..=`.
        inclusive: bool,
    },
    /// `?` error/option propagation.
    Try(Box<HirExpr>),
    /// Field or tuple-index access.
    Field {
        /// Base expression.
        base: Box<HirExpr>,
        /// Field name or numeric index text.
        field: String,
        /// Field span.
        field_span: Span,
    },
    /// Comptime field projection (`val.(field)`).
    FieldProject {
        /// Base expression.
        base: Box<HirExpr>,
        /// Local ID of the bound `comptime for` descriptor variable.
        field_local: LocalId,
        /// Descriptor variable name.
        field_name: String,
        /// Span of the projection variable.
        field_span: Span,
    },
    /// Method call (`base.method.<T>(args)`).
    MethodCall {
        /// Base receiver.
        base: Box<HirExpr>,
        /// Method name.
        method: String,
        /// Method name span.
        method_span: Span,
        /// Explicit generic arguments if any.
        type_args: Vec<HirType>,
        /// Arguments.
        args: Vec<HirCallArg>,
    },
    /// Explicit generic type application (`table.<Particle>`).
    TypeApply {
        /// Base expression.
        expr: Box<HirExpr>,
        /// Type arguments.
        type_args: Vec<HirType>,
    },
    /// Function or constructor call.
    Call {
        /// Callee expression.
        callee: Box<HirExpr>,
        /// Explicit generic arguments if any.
        type_args: Vec<HirType>,
        /// Arguments.
        args: Vec<HirCallArg>,
    },
    /// Indexing expression `base[index]`.
    Index {
        /// Base expression.
        base: Box<HirExpr>,
        /// Index expression.
        index: Box<HirExpr>,
    },
    /// Block expression.
    Block(HirBlock),
    /// Conditional expression.
    If {
        /// Condition.
        cond: Box<HirExpr>,
        /// Then block.
        then_branch: HirBlock,
        /// Optional else expression (`Block` or nested `If`).
        else_branch: Option<Box<HirExpr>>,
    },
    /// Match expression.
    Match {
        /// Scrutinee.
        scrutinee: Box<HirExpr>,
        /// Arms.
        arms: Vec<HirMatchArm>,
    },
    /// `for` loop.
    For {
        /// Optional loop label.
        label: Option<String>,
        /// Binders `(is_mut, pattern)`.
        binders: Vec<(bool, HirPattern)>,
        /// Iterable.
        iter: Box<HirExpr>,
        /// Body block.
        body: HirBlock,
    },
    /// `while` loop.
    While {
        /// Optional loop label.
        label: Option<String>,
        /// Condition.
        cond: Box<HirExpr>,
        /// Body.
        body: HirBlock,
    },
    /// `loop` block.
    Loop {
        /// Optional loop label.
        label: Option<String>,
        /// Body block.
        body: HirBlock,
    },
    /// `break ['label] [expr]`.
    Break {
        /// Optional target loop label.
        label: Option<String>,
        /// Optional yielded loop value.
        value: Option<Box<HirExpr>>,
    },
    /// `continue ['label]`.
    Continue {
        /// Optional target loop label.
        label: Option<String>,
    },
    /// Proposed generator yield expression (`yield expr`).
    Yield(Box<HirExpr>),
    /// `return [expr]`.
    Return(Option<Box<HirExpr>>),
    /// `assert cond [, msg]`.
    Assert {
        /// Condition.
        cond: Box<HirExpr>,
        /// Optional message.
        message: Option<Box<HirExpr>>,
    },
    /// Closure expression.
    Closure {
        /// Closure parameters.
        params: Vec<(ParamMode, HirPattern, Option<HirType>)>,
        /// Optional explicit return type.
        ret: Option<Box<HirType>>,
        /// Body expression.
        body: Box<HirExpr>,
    },
    /// Capability provider scope (`provide { ... } { ... }`).
    Provide {
        /// Provider expressions.
        providers: Vec<HirExpr>,
        /// Scoped body block.
        body: HirBlock,
    },
    /// Edition 0.5 string interpolation (`"score = {total}, pct = {pct:.1}"`).
    FormatString {
        /// Alternating literal chunks and formatted expressions.
        parts: Vec<HirFormatPart>,
    },
    /// Pure, fuel-bounded `comptime for` schema reflection over `T.fields` or `T.variants`.
    ComptimeFor {
        /// Local ID of the field/variant descriptor variable.
        binder: LocalId,
        /// Name of the descriptor variable.
        binder_name: String,
        /// Reflected struct or enum type `T`.
        target: Box<HirType>,
        /// Whether iterating `T.fields` or `T.variants`.
        kind: slime_syntax::ast::ReflectKind,
        /// Unrolled body block.
        body: HirBlock,
    },
    /// Typed conditional expression `when <cond> { ... } [else ... ]`.
    When {
        /// Validated typed condition (or `Bool(true)` on recovery after `E0218`).
        cond: slime_syntax::targets::TargetCond,
        /// Source span of the condition expression.
        cond_span: Span,
        /// Active branch when `cond` evaluates to `true`.
        then_branch: HirBlock,
        /// Optional `else` block or chained `else when` expression.
        else_branch: Option<Box<HirExpr>>,
    },
    /// Recovered error expression.
    Error,
}

/// Segment inside a [`HirExprKind::FormatString`].
#[derive(Clone, Debug)]
pub enum HirFormatPart {
    /// Unescaped literal text.
    Literal(String),
    /// Formatted expression with optional format specifier (e.g. `".1"`, `"x"`).
    Expr {
        /// Expression to format.
        expr: Box<HirExpr>,
        /// Optional format specifier.
        spec: Option<String>,
        /// Placeholder span.
        span: Span,
    },
}

/// Arithmetic operator allowed in bounded const-generic array dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConstBinOp {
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

/// Bounded symbolic integer expression for const-generic array lengths (`[T; N + 1]`, `[T; N * 2]`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ConstLenExpr {
    /// Non-negative integer literal.
    Lit(usize),
    /// Const generic parameter `(param_index, name)`.
    Param(u32, String),
    /// Checked binary arithmetic expression.
    Binary {
        /// Arithmetic operator.
        op: ConstBinOp,
        /// Left operand.
        lhs: Box<ConstLenExpr>,
        /// Right operand.
        rhs: Box<ConstLenExpr>,
    },
}

impl ConstLenExpr {
    /// Evaluates this expression using `env(param_index)` if all referenced parameters are known.
    /// Returns `Ok(None)` when a parameter is still symbolic, or `Err(reason)` on overflow/invalid arithmetic.
    pub fn eval(&self, env: &dyn Fn(u32) -> Option<usize>) -> Result<Option<usize>, &'static str> {
        match self {
            Self::Lit(n) => Ok(Some(*n)),
            Self::Param(idx, _) => Ok(env(*idx)),
            Self::Binary { op, lhs, rhs } => {
                let (Some(a), Some(b)) = (lhs.eval(env)?, rhs.eval(env)?) else {
                    return Ok(None);
                };
                let (a, b) = (a as i128, b as i128);
                let out = match op {
                    ConstBinOp::Add => a.checked_add(b),
                    ConstBinOp::Sub => a.checked_sub(b),
                    ConstBinOp::Mul => a.checked_mul(b),
                    ConstBinOp::Div if b == 0 => return Err("division by zero in const array length"),
                    ConstBinOp::Div => a.checked_div(b),
                    ConstBinOp::Rem if b == 0 => return Err("remainder by zero in const array length"),
                    ConstBinOp::Rem => a.checked_rem(b),
                }
                .ok_or("integer overflow in const array length")?;
                if out < 0 {
                    return Err("negative const array length");
                }
                u32::try_from(out)
                    .map(|v| Some(v as usize))
                    .map_err(|_| "const array length must fit in u32")
            }
        }
    }

    /// Formats this expression for diagnostics.
    pub fn display(&self) -> String {
        match self {
            Self::Lit(n) => n.to_string(),
            Self::Param(_, name) => name.clone(),
            Self::Binary { op, lhs, rhs } => {
                let sym = match op {
                    ConstBinOp::Add => "+",
                    ConstBinOp::Sub => "-",
                    ConstBinOp::Mul => "*",
                    ConstBinOp::Div => "/",
                    ConstBinOp::Rem => "%",
                };
                format!("({} {sym} {})", lhs.display(), rhs.display())
            }
        }
    }
}

/// Resolved call argument.
#[derive(Clone, Debug)]
pub struct HirCallArg {
    /// Optional label (`ticks:`, `params:`, `after:`, `using:`).
    pub label: Option<String>,
    /// Call-site passing mode (`Normal`, `Mut`, `Take`).
    pub mode: ArgMode,
    /// Argument expression.
    pub value: HirExpr,
    /// Span.
    pub span: Span,
}

/// Resolved match arm.
#[derive(Clone, Debug)]
pub struct HirMatchArm {
    /// Arm pattern.
    pub pattern: HirPattern,
    /// Optional guard expression.
    pub guard: Option<HirExpr>,
    /// Arm body expression.
    pub body: HirExpr,
    /// Span.
    pub span: Span,
}
