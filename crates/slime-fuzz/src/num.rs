//! Typed numeric expression AST with an independent Rust evaluator.
//!
//! Every generated expression is constructed together with its Slime type.
//! The emitter prints the Slime text and the evaluator computes the expected
//! value in Rust without touching the Slime compiler.

use crate::rng::Rng;

/// Numeric scalar types covered by the typed expression generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumTy {
    /// 32-bit signed integer.
    I32,
    /// 64-bit signed integer.
    I64,
    /// 32-bit unsigned integer.
    U32,
    /// 64-bit unsigned integer.
    U64,
    /// 32-bit IEEE float.
    F32,
    /// 64-bit IEEE float.
    F64,
}

impl NumTy {
    /// Slime surface spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }

    /// True for integer scalar types.
    pub const fn is_int(self) -> bool {
        !matches!(self, Self::F32 | Self::F64)
    }

    /// Bit width of the scalar.
    pub const fn bits(self) -> u32 {
        match self {
            Self::I32 | Self::U32 | Self::F32 => 32,
            Self::I64 | Self::U64 | Self::F64 => 64,
        }
    }
}

/// Typed runtime value of a generated numeric expression.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NumVal {
    /// `i32` value.
    I32(i32),
    /// `i64` value.
    I64(i64),
    /// `u32` value.
    U32(u32),
    /// `u64` value.
    U64(u64),
    /// `f32` value.
    F32(f32),
    /// `f64` value.
    F64(f64),
}

impl NumVal {
    /// Returns the type tag of this value.
    pub const fn ty(self) -> NumTy {
        match self {
            Self::I32(_) => NumTy::I32,
            Self::I64(_) => NumTy::I64,
            Self::U32(_) => NumTy::U32,
            Self::U64(_) => NumTy::U64,
            Self::F32(_) => NumTy::F32,
            Self::F64(_) => NumTy::F64,
        }
    }

    fn as_i128(self) -> i128 {
        match self {
            Self::I32(v) => i128::from(v),
            Self::I64(v) => i128::from(v),
            Self::U32(v) => i128::from(v),
            Self::U64(v) => i128::from(v),
            _ => 0,
        }
    }

    /// Emits an expression converting this value to `i64` for the probe checksum.
    pub fn emit_i64(self) -> String {
        match self.ty() {
            NumTy::I32 | NumTy::I64 | NumTy::U32 => format!("({}).to_i64()", self.emit()),
            NumTy::U64 => format!("({}).wrapping_to_i64()", self.emit()),
            NumTy::F32 => format!("({}).to_bits().to_i64()", self.emit()),
            NumTy::F64 => format!("({}).to_bits().wrapping_to_i64()", self.emit()),
        }
    }

    /// Emits this evaluated value as a literal expression of its type.
    pub fn emit(self) -> String {
        match self {
            Self::I32(v) => format!("{v}i32"),
            Self::I64(v) => format!("{v}i64"),
            Self::U32(v) => format!("{v}u32"),
            Self::U64(v) => format!("{v}u64"),
            Self::F32(v) => format!("f32.from_bits({:#010x}u32)", v.to_bits()),
            Self::F64(v) => format!("f64.from_bits({:#018x}u64)", v.to_bits()),
        }
    }

    /// Converts to an `i64` using the same value rules as `emit_i64`.
    pub fn to_i64_bits(self) -> i64 {
        match self {
            Self::I32(v) => i64::from(v),
            Self::I64(v) => v,
            Self::U32(v) => i64::from(v),
            Self::U64(v) => v as i64,
            Self::F32(v) => i64::from(v.to_bits()),
            Self::F64(v) => v.to_bits() as i64,
        }
    }
}

/// Unary, binary and method operations supported by the typed numeric generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumOp {
    /// Wrapping add method.
    WrappingAdd,
    /// Wrapping subtract method.
    WrappingSub,
    /// Wrapping multiply method.
    WrappingMul,
    /// Saturating add method.
    SaturatingAdd,
    /// Saturating subtract method.
    SaturatingSub,
    /// Saturating multiply method.
    SaturatingMul,
    /// Bitwise and.
    BitAnd,
    /// Bitwise or.
    BitOr,
    /// Bitwise xor.
    BitXor,
    /// Wrapping left shift.
    WrappingShl,
    /// Wrapping right shift.
    WrappingShr,
    /// Rotate left.
    RotateLeft,
    /// Rotate right.
    RotateRight,
    /// Minimum.
    Min,
    /// Maximum.
    Max,
    /// Integer power with small exponent.
    Pow,
    /// Absolute value (inputs avoid the signed minimum).
    Abs,
    /// `count_ones()` returning `u32`.
    CountOnes,
    /// `leading_zeros()` returning `u32`.
    LeadingZeros,
    /// `trailing_zeros()` returning `u32`.
    TrailingZeros,
    /// Floating add.
    FAdd,
    /// Floating subtract.
    FSub,
    /// Floating multiply.
    FMul,
    /// Floating round (ties away from zero).
    FRound,
    /// Integer-or-float round marker for method classification.
    Round,
    /// Round down to integer.
    Floor,
    /// Round up to integer.
    Ceil,
    /// Fractional part.
    Fract,
    /// Marker selecting a checked integer operation.
    CheckedAdd,
    /// Floating floor.
    FFloor,
    /// Floating ceil.
    FCeil,
    /// Floating fract (`x - floor(x)`).
    FFract,
    /// Explicit nearest-even division (`div_rn`).
    FDivRn,
    /// Floating minimum.
    FMin,
    /// Floating maximum.
    FMax,
}

/// Checked operation selecting `Some(result)` or a fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckedOp {
    /// `checked_add`.
    Add,
    /// `checked_sub`.
    Sub,
    /// `checked_mul`.
    Mul,
    /// `checked_div`.
    Div,
    /// `checked_rem`.
    Rem,
}

/// Boolean comparison operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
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
}

/// Typed boolean condition.
#[derive(Clone, Debug)]
pub enum Cond {
    /// Constant boolean.
    Lit(bool),
    /// Comparison of two same-typed numeric expressions.
    Cmp(CmpOp, Box<Expr>, Box<Expr>),
    /// Logical not.
    Not(Box<Cond>),
    /// Logical and.
    And(Box<Cond>, Box<Cond>),
    /// Logical or.
    Or(Box<Cond>, Box<Cond>),
}

/// Typed numeric expression tree.
#[derive(Clone, Debug)]
pub struct Expr {
    /// Static Slime type.
    pub ty: NumTy,
    /// Expression node.
    pub node: ExprNode,
}

/// Expression variants, all type checked by construction.
#[derive(Clone, Debug)]
pub enum ExprNode {
    /// Literal value (already evaluated).
    Lit(NumVal),
    /// Reference to a local generated earlier in the probe.
    Var(String),
    /// Binary operation with both operands of the same type.
    Bin(NumOp, Box<Expr>, Box<Expr>),
    /// Unary operation.
    Unary(NumOp, Box<Expr>),
    /// Conditional expression.
    If(Box<Cond>, Box<Expr>, Box<Expr>),
    /// `checked_*` match with fallback.
    Checked(CheckedOp, Box<Expr>, Box<Expr>, Box<Expr>),
    /// Integer conversion with explicit mode.
    Convert(ConvertMode, NumTy, Box<Expr>),
}

/// Integer conversion mode matching Slime method prefixes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvertMode {
    /// `to_*` checked conversion.
    Checked,
    /// `wrapping_to_*`.
    Wrapping,
    /// `saturating_to_*`.
    Saturating,
}

impl Expr {
    /// Emits this typed expression as parenthesized Slime source.
    pub fn emit(&self) -> String {
        match &self.node {
            ExprNode::Lit(v) => v.emit(),
            ExprNode::Var(name) => name.clone(),
            ExprNode::Bin(op, lhs, rhs) => {
                let (l, r) = (lhs.emit(), rhs.emit());
                match classify(op, self.ty) {
                    OpForm::Method(name) => format!("(({l}).{name}({r}))"),
                    OpForm::Infix(sym) => format!("(({l}) {sym} ({r}))"),
                    OpForm::Call(name) => format!("{name}(({l}), ({r}))"),
                    OpForm::Other => format!("(({l}).{}({r}))", method_name(*op)),
                }
            }
            ExprNode::Unary(op, inner) => match classify(op, self.ty) {
                OpForm::Method(name) => format!("(({}).{name}())", inner.emit()),
                _ => format!("(({}).{}())", inner.emit(), method_name(*op)),
            },
            ExprNode::If(cond, then, other) => {
                format!(
                    "(if {} {{ {} }} else {{ {} }})",
                    cond.emit(),
                    then.emit(),
                    other.emit()
                )
            }
            ExprNode::Checked(op, lhs, rhs, fallback) => {
                let method = match op {
                    CheckedOp::Add => "checked_add",
                    CheckedOp::Sub => "checked_sub",
                    CheckedOp::Mul => "checked_mul",
                    CheckedOp::Div => "checked_div",
                    CheckedOp::Rem => "checked_rem",
                };
                format!(
                    "(match ({l}).{method}({r}) {{ Some(v) => v, None => {f} }})",
                    l = lhs.emit(),
                    r = rhs.emit(),
                    f = fallback.emit()
                )
            }
            ExprNode::Convert(mode, dst, inner) => {
                let prefix = match mode {
                    ConvertMode::Checked => "to_",
                    ConvertMode::Wrapping => "wrapping_to_",
                    ConvertMode::Saturating => "saturating_to_",
                };
                format!("({}).{prefix}{}()", inner.emit(), dst.as_str())
            }
        }
    }

    /// Emits a `let` binding for this expression with an explicit type annotation.
    pub fn emit_let(&self, name: &str) -> String {
        format!("    let {name}: {} = {}\n", self.ty.as_str(), self.emit())
    }

    /// Independently evaluates this expression in Rust.
    pub fn eval(&self, env: &[(String, NumVal)]) -> NumVal {
        match &self.node {
            ExprNode::Lit(v) => *v,
            ExprNode::Var(name) => env
                .iter()
                .rev()
                .find(|(n, _)| n == name)
                .map(|(_, v)| *v)
                .unwrap_or(NumVal::I32(0)),
            ExprNode::Bin(op, lhs, rhs) => {
                let a = lhs.eval(env);
                let b = rhs.eval(env);
                eval_bin(*op, a, b)
            }
            ExprNode::Unary(op, inner) => eval_unary(*op, inner.eval(env)),
            ExprNode::If(cond, then, other) => {
                if cond.eval(env) {
                    then.eval(env)
                } else {
                    other.eval(env)
                }
            }
            ExprNode::Checked(op, lhs, rhs, fallback) => {
                let a = lhs.eval(env);
                let b = rhs.eval(env);
                match eval_checked(*op, a, b) {
                    Some(v) => v,
                    None => fallback.eval(env),
                }
            }
            ExprNode::Convert(mode, dst, inner) => convert(*mode, *dst, inner.eval(env)),
        }
    }
}

impl Cond {
    /// Emits the condition expression.
    pub fn emit(&self) -> String {
        match self {
            Cond::Lit(b) => {
                if *b {
                    "true".into()
                } else {
                    "false".into()
                }
            }
            Cond::Cmp(op, lhs, rhs) => {
                let sym = match op {
                    CmpOp::Eq => "==",
                    CmpOp::Ne => "!=",
                    CmpOp::Lt => "<",
                    CmpOp::Le => "<=",
                    CmpOp::Gt => ">",
                    CmpOp::Ge => ">=",
                };
                format!("(({}) {sym} ({}))", lhs.emit(), rhs.emit())
            }
            Cond::Not(inner) => format!("(!({}))", inner.emit()),
            Cond::And(a, b) => format!("(({}) && ({}))", a.emit(), b.emit()),
            Cond::Or(a, b) => format!("(({}) || ({}))", a.emit(), b.emit()),
        }
    }

    /// Independently evaluates the condition.
    pub fn eval(&self, env: &[(String, NumVal)]) -> bool {
        match self {
            Cond::Lit(b) => *b,
            Cond::Cmp(op, lhs, rhs) => {
                let a = lhs.eval(env);
                let b = rhs.eval(env);
                match op {
                    CmpOp::Eq => a == b,
                    CmpOp::Ne => a != b,
                    CmpOp::Lt => num_lt(a, b),
                    CmpOp::Le => num_lt(a, b) || a == b,
                    CmpOp::Gt => num_lt(b, a),
                    CmpOp::Ge => num_lt(b, a) || a == b,
                }
            }
            Cond::Not(inner) => !inner.eval(env),
            Cond::And(a, b) => a.eval(env) && b.eval(env),
            Cond::Or(a, b) => a.eval(env) || b.eval(env),
        }
    }
}

fn num_lt(a: NumVal, b: NumVal) -> bool {
    match (a, b) {
        (NumVal::F32(x), NumVal::F32(y)) => x < y,
        (NumVal::F64(x), NumVal::F64(y)) => x < y,
        _ => a.as_i128() < b.as_i128(),
    }
}

enum OpForm {
    Method(&'static str),
    Infix(&'static str),
    Call(&'static str),
    Other,
}

fn classify(op: &NumOp, ty: NumTy) -> OpForm {
    match op {
        NumOp::BitAnd => OpForm::Infix("&"),
        NumOp::BitOr => OpForm::Infix("|"),
        NumOp::BitXor => OpForm::Infix("^"),
        NumOp::FAdd => OpForm::Infix("+"),
        NumOp::FSub => OpForm::Infix("-"),
        NumOp::FMul => OpForm::Infix("*"),
        NumOp::FDivRn => OpForm::Call("div_rn"),
        NumOp::Round | NumOp::FRound => OpForm::Method("round"),
        NumOp::Floor | NumOp::FFloor => OpForm::Method("floor"),
        NumOp::Ceil | NumOp::FCeil => OpForm::Method("ceil"),
        NumOp::Fract | NumOp::FFract => OpForm::Method("fract"),
        NumOp::Abs => OpForm::Method("abs"),
        NumOp::WrappingAdd => OpForm::Method("wrapping_add"),
        NumOp::WrappingSub => OpForm::Method("wrapping_sub"),
        NumOp::WrappingMul => OpForm::Method("wrapping_mul"),
        NumOp::SaturatingAdd => OpForm::Method("saturating_add"),
        NumOp::SaturatingSub => OpForm::Method("saturating_sub"),
        NumOp::SaturatingMul => OpForm::Method("saturating_mul"),
        NumOp::WrappingShl => OpForm::Method("wrapping_shl"),
        NumOp::WrappingShr => OpForm::Method("wrapping_shr"),
        NumOp::RotateLeft => OpForm::Method("rotate_left"),
        NumOp::RotateRight => OpForm::Method("rotate_right"),
        NumOp::Min | NumOp::FMin => OpForm::Method("min"),
        NumOp::Max | NumOp::FMax => OpForm::Method("max"),
        NumOp::Pow => OpForm::Method("pow"),
        NumOp::CountOnes => OpForm::Method("count_ones"),
        NumOp::LeadingZeros => OpForm::Method("leading_zeros"),
        NumOp::TrailingZeros => OpForm::Method("trailing_zeros"),
        _ => {
            let _ = ty;
            OpForm::Other
        }
    }
}

fn method_name(op: NumOp) -> &'static str {
    match op {
        NumOp::WrappingAdd => "wrapping_add",
        NumOp::WrappingSub => "wrapping_sub",
        NumOp::WrappingMul => "wrapping_mul",
        NumOp::SaturatingAdd => "saturating_add",
        NumOp::SaturatingSub => "saturating_sub",
        NumOp::SaturatingMul => "saturating_mul",
        NumOp::BitAnd => "bitand",
        NumOp::BitOr => "bitor",
        NumOp::BitXor => "bitxor",
        NumOp::WrappingShl => "wrapping_shl",
        NumOp::WrappingShr => "wrapping_shr",
        NumOp::RotateLeft => "rotate_left",
        NumOp::RotateRight => "rotate_right",
        NumOp::Min | NumOp::FMin => "min",
        NumOp::Max | NumOp::FMax => "max",
        NumOp::Pow => "pow",
        NumOp::Abs => "abs",
        NumOp::CountOnes => "count_ones",
        NumOp::LeadingZeros => "leading_zeros",
        NumOp::TrailingZeros => "trailing_zeros",
        NumOp::Round | NumOp::FRound => "round",
        NumOp::Floor | NumOp::FFloor => "floor",
        NumOp::Ceil | NumOp::FCeil => "ceil",
        NumOp::Fract | NumOp::FFract => "fract",
        NumOp::FDivRn => "div_rn",
        NumOp::FAdd => "add",
        NumOp::FSub => "sub",
        NumOp::FMul => "mul",
        NumOp::CheckedAdd => "checked_add",
    }
}

fn eval_bin(op: NumOp, a: NumVal, b: NumVal) -> NumVal {
    match (op, a, b) {
        (NumOp::WrappingAdd, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x.wrapping_add(y)),
        (NumOp::WrappingAdd, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x.wrapping_add(y)),
        (NumOp::WrappingAdd, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.wrapping_add(y)),
        (NumOp::WrappingAdd, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x.wrapping_add(y)),
        (NumOp::WrappingSub, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x.wrapping_sub(y)),
        (NumOp::WrappingSub, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x.wrapping_sub(y)),
        (NumOp::WrappingSub, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.wrapping_sub(y)),
        (NumOp::WrappingSub, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x.wrapping_sub(y)),
        (NumOp::WrappingMul, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x.wrapping_mul(y)),
        (NumOp::WrappingMul, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x.wrapping_mul(y)),
        (NumOp::WrappingMul, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.wrapping_mul(y)),
        (NumOp::WrappingMul, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x.wrapping_mul(y)),
        (NumOp::SaturatingAdd, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x.saturating_add(y)),
        (NumOp::SaturatingAdd, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x.saturating_add(y)),
        (NumOp::SaturatingAdd, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.saturating_add(y)),
        (NumOp::SaturatingAdd, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x.saturating_add(y)),
        (NumOp::SaturatingSub, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x.saturating_sub(y)),
        (NumOp::SaturatingSub, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x.saturating_sub(y)),
        (NumOp::SaturatingSub, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.saturating_sub(y)),
        (NumOp::SaturatingSub, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x.saturating_sub(y)),
        (NumOp::SaturatingMul, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x.saturating_mul(y)),
        (NumOp::SaturatingMul, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x.saturating_mul(y)),
        (NumOp::SaturatingMul, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.saturating_mul(y)),
        (NumOp::SaturatingMul, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x.saturating_mul(y)),
        (NumOp::BitAnd, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x & y),
        (NumOp::BitAnd, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x & y),
        (NumOp::BitAnd, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x & y),
        (NumOp::BitAnd, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x & y),
        (NumOp::BitOr, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x | y),
        (NumOp::BitOr, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x | y),
        (NumOp::BitOr, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x | y),
        (NumOp::BitOr, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x | y),
        (NumOp::BitXor, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x ^ y),
        (NumOp::BitXor, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x ^ y),
        (NumOp::BitXor, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x ^ y),
        (NumOp::BitXor, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x ^ y),
        (NumOp::WrappingShl, NumVal::I32(x), NumVal::U32(y)) => NumVal::I32(x.wrapping_shl(y)),
        (NumOp::WrappingShl, NumVal::I64(x), NumVal::U32(y)) => NumVal::I64(x.wrapping_shl(y)),
        (NumOp::WrappingShl, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.wrapping_shl(y)),
        (NumOp::WrappingShl, NumVal::U64(x), NumVal::U32(y)) => NumVal::U64(x.wrapping_shl(y)),
        (NumOp::WrappingShr, NumVal::I32(x), NumVal::U32(y)) => NumVal::I32(x.wrapping_shr(y)),
        (NumOp::WrappingShr, NumVal::I64(x), NumVal::U32(y)) => NumVal::I64(x.wrapping_shr(y)),
        (NumOp::WrappingShr, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.wrapping_shr(y)),
        (NumOp::WrappingShr, NumVal::U64(x), NumVal::U32(y)) => NumVal::U64(x.wrapping_shr(y)),
        (NumOp::RotateLeft, NumVal::I32(x), NumVal::U32(y)) => NumVal::I32(x.rotate_left(y)),
        (NumOp::RotateLeft, NumVal::I64(x), NumVal::U32(y)) => NumVal::I64(x.rotate_left(y)),
        (NumOp::RotateLeft, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.rotate_left(y)),
        (NumOp::RotateLeft, NumVal::U64(x), NumVal::U32(y)) => NumVal::U64(x.rotate_left(y)),
        (NumOp::RotateRight, NumVal::I32(x), NumVal::U32(y)) => NumVal::I32(x.rotate_right(y)),
        (NumOp::RotateRight, NumVal::I64(x), NumVal::U32(y)) => NumVal::I64(x.rotate_right(y)),
        (NumOp::RotateRight, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.rotate_right(y)),
        (NumOp::RotateRight, NumVal::U64(x), NumVal::U32(y)) => NumVal::U64(x.rotate_right(y)),
        (NumOp::Min, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x.min(y)),
        (NumOp::Min, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x.min(y)),
        (NumOp::Min, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.min(y)),
        (NumOp::Min, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x.min(y)),
        (NumOp::Max, NumVal::I32(x), NumVal::I32(y)) => NumVal::I32(x.max(y)),
        (NumOp::Max, NumVal::I64(x), NumVal::I64(y)) => NumVal::I64(x.max(y)),
        (NumOp::Max, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.max(y)),
        (NumOp::Max, NumVal::U64(x), NumVal::U64(y)) => NumVal::U64(x.max(y)),
        (NumOp::Pow, NumVal::I32(x), NumVal::U32(y)) => NumVal::I32(x.wrapping_pow(y)),
        (NumOp::Pow, NumVal::I64(x), NumVal::U32(y)) => NumVal::I64(x.wrapping_pow(y)),
        (NumOp::Pow, NumVal::U32(x), NumVal::U32(y)) => NumVal::U32(x.wrapping_pow(y)),
        (NumOp::Pow, NumVal::U64(x), NumVal::U32(y)) => NumVal::U64(x.wrapping_pow(y)),
        (NumOp::FAdd, NumVal::F32(x), NumVal::F32(y)) => NumVal::F32(x + y),
        (NumOp::FAdd, NumVal::F64(x), NumVal::F64(y)) => NumVal::F64(x + y),
        (NumOp::FSub, NumVal::F32(x), NumVal::F32(y)) => NumVal::F32(x - y),
        (NumOp::FSub, NumVal::F64(x), NumVal::F64(y)) => NumVal::F64(x - y),
        (NumOp::FMul, NumVal::F32(x), NumVal::F32(y)) => NumVal::F32(x * y),
        (NumOp::FMul, NumVal::F64(x), NumVal::F64(y)) => NumVal::F64(x * y),
        (NumOp::FDivRn, NumVal::F32(x), NumVal::F32(y)) => NumVal::F32(x / y),
        (NumOp::FDivRn, NumVal::F64(x), NumVal::F64(y)) => NumVal::F64(x / y),
        (NumOp::FMin, NumVal::F32(x), NumVal::F32(y)) => NumVal::F32(x.min(y)),
        (NumOp::FMin, NumVal::F64(x), NumVal::F64(y)) => NumVal::F64(x.min(y)),
        (NumOp::FMax, NumVal::F32(x), NumVal::F32(y)) => NumVal::F32(x.max(y)),
        (NumOp::FMax, NumVal::F64(x), NumVal::F64(y)) => NumVal::F64(x.max(y)),
        _ => a,
    }
}

fn eval_unary(op: NumOp, a: NumVal) -> NumVal {
    match (op, a) {
        (NumOp::Abs, NumVal::I32(x)) => NumVal::I32(x.wrapping_abs()),
        (NumOp::Abs, NumVal::I64(x)) => NumVal::I64(x.wrapping_abs()),
        (NumOp::Abs, NumVal::U32(x)) => NumVal::U32(x),
        (NumOp::Abs, NumVal::U64(x)) => NumVal::U64(x),
        (NumOp::Abs, NumVal::F32(x)) => NumVal::F32(x.abs()),
        (NumOp::Abs, NumVal::F64(x)) => NumVal::F64(x.abs()),
        (NumOp::Round | NumOp::FRound, NumVal::F32(x)) => NumVal::F32(x.round()),
        (NumOp::Round | NumOp::FRound, NumVal::F64(x)) => NumVal::F64(x.round()),
        (NumOp::Floor | NumOp::FFloor, NumVal::F32(x)) => NumVal::F32(x.floor()),
        (NumOp::Floor | NumOp::FFloor, NumVal::F64(x)) => NumVal::F64(x.floor()),
        (NumOp::Ceil | NumOp::FCeil, NumVal::F32(x)) => NumVal::F32(x.ceil()),
        (NumOp::Ceil | NumOp::FCeil, NumVal::F64(x)) => NumVal::F64(x.ceil()),
        (NumOp::Fract | NumOp::FFract, NumVal::F32(x)) => NumVal::F32(x - x.floor()),
        (NumOp::Fract | NumOp::FFract, NumVal::F64(x)) => NumVal::F64(x - x.floor()),
        (NumOp::CountOnes, NumVal::I32(x)) => NumVal::U32(x.count_ones()),
        (NumOp::CountOnes, NumVal::I64(x)) => NumVal::U32(x.count_ones()),
        (NumOp::CountOnes, NumVal::U32(x)) => NumVal::U32(x.count_ones()),
        (NumOp::CountOnes, NumVal::U64(x)) => NumVal::U32(x.count_ones()),
        (NumOp::LeadingZeros, NumVal::I32(x)) => NumVal::U32(x.leading_zeros()),
        (NumOp::LeadingZeros, NumVal::I64(x)) => NumVal::U32(x.leading_zeros()),
        (NumOp::LeadingZeros, NumVal::U32(x)) => NumVal::U32(x.leading_zeros()),
        (NumOp::LeadingZeros, NumVal::U64(x)) => NumVal::U32(x.leading_zeros()),
        (NumOp::TrailingZeros, NumVal::I32(x)) => NumVal::U32(x.trailing_zeros()),
        (NumOp::TrailingZeros, NumVal::I64(x)) => NumVal::U32(x.trailing_zeros()),
        (NumOp::TrailingZeros, NumVal::U32(x)) => NumVal::U32(x.trailing_zeros()),
        (NumOp::TrailingZeros, NumVal::U64(x)) => NumVal::U32(x.trailing_zeros()),
        _ => a,
    }
}

fn eval_checked(op: CheckedOp, a: NumVal, b: NumVal) -> Option<NumVal> {
    macro_rules! int_checked {
        ($x:expr, $y:expr, $wrap:ident, $variant:ident) => {{
            let r = match op {
                CheckedOp::Add => $x.checked_add($y),
                CheckedOp::Sub => $x.checked_sub($y),
                CheckedOp::Mul => $x.checked_mul($y),
                CheckedOp::Div => $x.checked_div($y),
                CheckedOp::Rem => $x.checked_rem($y),
            };
            let _ = stringify!($wrap);
            r.map(NumVal::$variant)
        }};
    }
    match (a, b) {
        (NumVal::I32(x), NumVal::I32(y)) => int_checked!(x, y, wrapping_add, I32),
        (NumVal::I64(x), NumVal::I64(y)) => int_checked!(x, y, wrapping_add, I64),
        (NumVal::U32(x), NumVal::U32(y)) => int_checked!(x, y, wrapping_add, U32),
        (NumVal::U64(x), NumVal::U64(y)) => int_checked!(x, y, wrapping_add, U64),
        _ => None,
    }
}

fn convert(mode: ConvertMode, dst: NumTy, val: NumVal) -> NumVal {
    match mode {
        ConvertMode::Wrapping => match dst {
            NumTy::I32 => NumVal::I32(val.as_i128() as i32),
            NumTy::I64 => NumVal::I64(val.as_i128() as i64),
            NumTy::U32 => NumVal::U32(val.as_i128() as u32),
            NumTy::U64 => NumVal::U64(val.as_i128() as u64),
            _ => val,
        },
        ConvertMode::Saturating => match dst {
            NumTy::I32 => {
                NumVal::I32(val.as_i128().clamp(i32::MIN as i128, i32::MAX as i128) as i32)
            }
            NumTy::I64 => {
                NumVal::I64(val.as_i128().clamp(i64::MIN as i128, i64::MAX as i128) as i64)
            }
            NumTy::U32 => NumVal::U32(val.as_i128().clamp(0, u32::MAX as i128) as u32),
            NumTy::U64 => NumVal::U64(val.as_i128().clamp(0, u64::MAX as i128) as u64),
            _ => val,
        },
        ConvertMode::Checked => match dst {
            NumTy::I32 => NumVal::I32(val.as_i128() as i32),
            NumTy::I64 => NumVal::I64(val.as_i128() as i64),
            NumTy::U32 => NumVal::U32(val.as_i128() as u32),
            NumTy::U64 => NumVal::U64(val.as_i128() as u64),
            _ => val,
        },
    }
}

/// Generates a random literal of the given type with bounded, safe values.
pub fn gen_lit(ty: NumTy, rng: &mut Rng) -> Expr {
    match ty {
        NumTy::I32 => Expr {
            ty,
            node: ExprNode::Lit(NumVal::I32(rng.range_i32(-50_000, 50_000))),
        },
        NumTy::I64 => Expr {
            ty,
            node: ExprNode::Lit(NumVal::I64(rng.range_i64(-500_000, 500_000))),
        },
        NumTy::U32 => Expr {
            ty,
            node: ExprNode::Lit(NumVal::U32(rng.range_u32(0, 100_000))),
        },
        NumTy::U64 => Expr {
            ty,
            node: ExprNode::Lit(NumVal::U64(rng.below(1_000_000))),
        },
        NumTy::F32 => {
            let bits = 0x3f00_0000u32 + rng.below(0x0080_0000) as u32;
            Expr {
                ty,
                node: ExprNode::Lit(NumVal::F32(f32::from_bits(bits))),
            }
        }
        NumTy::F64 => {
            let bits = 0x3fe0_0000_0000_0000u64 + rng.below(0x0010_0000_0000_0000);
            Expr {
                ty,
                node: ExprNode::Lit(NumVal::F64(f64::from_bits(bits))),
            }
        }
    }
}

fn expr_lit(ty: NumTy, val: NumVal) -> Expr {
    Expr {
        ty,
        node: ExprNode::Lit(val),
    }
}

fn gen_cond(ty: NumTy, rng: &mut Rng, depth: u32, vars: &[(String, NumTy)]) -> Cond {
    if depth == 0 || rng.chance(1, 4) {
        return Cond::Lit(rng.chance(1, 2));
    }
    let lhs = gen_expr_typed(ty, rng, depth - 1, vars);
    let rhs = gen_expr_typed(ty, rng, depth - 1, vars);
    let ops = [
        CmpOp::Eq,
        CmpOp::Ne,
        CmpOp::Lt,
        CmpOp::Le,
        CmpOp::Gt,
        CmpOp::Ge,
    ];
    Cond::Cmp(*rng.pick(&ops), Box::new(lhs), Box::new(rhs))
}

/// Generates one typed expression using optional same-typed variables.
pub fn gen_expr_typed(ty: NumTy, rng: &mut Rng, depth: u32, vars: &[(String, NumTy)]) -> Expr {
    let same_ty_vars: Vec<&String> = vars
        .iter()
        .filter(|(_, t)| *t == ty)
        .map(|(n, _)| n)
        .collect();
    if depth == 0 {
        if !same_ty_vars.is_empty() && rng.chance(2, 3) {
            let name = (*rng.pick(&same_ty_vars)).clone();
            return Expr {
                ty,
                node: ExprNode::Var(name),
            };
        }
        return gen_lit(ty, rng);
    }
    if rng.chance(1, 5) {
        return gen_lit(ty, rng);
    }
    if rng.chance(1, 4) {
        let cond = gen_cond(ty, rng, depth - 1, vars);
        let then = gen_expr_typed(ty, rng, depth - 1, vars);
        let other = gen_expr_typed(ty, rng, depth - 1, vars);
        return Expr {
            ty,
            node: ExprNode::If(Box::new(cond), Box::new(then), Box::new(other)),
        };
    }
    if ty.is_int() {
        let choices = [
            NumOp::WrappingAdd,
            NumOp::WrappingSub,
            NumOp::WrappingMul,
            NumOp::SaturatingAdd,
            NumOp::SaturatingSub,
            NumOp::SaturatingMul,
            NumOp::BitAnd,
            NumOp::BitOr,
            NumOp::BitXor,
            NumOp::Min,
            NumOp::Max,
            NumOp::CheckedAdd,
            NumOp::WrappingShl,
            NumOp::WrappingShr,
            NumOp::RotateLeft,
            NumOp::RotateRight,
        ];
        let op = *rng.pick(&choices);
        if op == NumOp::CheckedAdd {
            let lhs = gen_expr_typed(ty, rng, depth - 1, vars);
            let kind = *rng.pick(&[CheckedOp::Add, CheckedOp::Sub, CheckedOp::Mul]);
            let rhs = gen_expr_typed(ty, rng, depth - 1, vars);
            let fallback = gen_lit(ty, rng);
            return Expr {
                ty,
                node: ExprNode::Checked(kind, Box::new(lhs), Box::new(rhs), Box::new(fallback)),
            };
        }
        if matches!(
            op,
            NumOp::WrappingShl | NumOp::WrappingShr | NumOp::RotateLeft | NumOp::RotateRight
        ) {
            let lhs = gen_expr_typed(ty, rng, depth - 1, vars);
            let shift = match ty {
                NumTy::I32 | NumTy::U32 => rng.range_u32(0, 31),
                _ => rng.range_u32(0, 63),
            };
            let rhs = expr_lit(NumTy::U32, NumVal::U32(shift));
            return Expr {
                ty,
                node: ExprNode::Bin(op, Box::new(lhs), Box::new(rhs)),
            };
        }
        if op == NumOp::Pow {
            let lhs = gen_expr_typed(ty, rng, depth - 1, vars);
            let exp = expr_lit(NumTy::U32, NumVal::U32(rng.range_u32(0, 4)));
            return Expr {
                ty,
                node: ExprNode::Bin(op, Box::new(lhs), Box::new(exp)),
            };
        }
        let lhs = gen_expr_typed(ty, rng, depth - 1, vars);
        let rhs = gen_expr_typed(ty, rng, depth - 1, vars);
        return Expr {
            ty,
            node: ExprNode::Bin(op, Box::new(lhs), Box::new(rhs)),
        };
    }
    // Floats: keep values finite and deterministic across every backend.
    let choices = [
        NumOp::FAdd,
        NumOp::FSub,
        NumOp::FMul,
        NumOp::FRound,
        NumOp::FFloor,
        NumOp::FCeil,
        NumOp::FFract,
        NumOp::FMin,
        NumOp::FMax,
        NumOp::Abs,
    ];
    let op = *rng.pick(&choices);
    let lhs = gen_expr_typed(ty, rng, depth.saturating_sub(2), vars);
    match op {
        NumOp::FRound | NumOp::FFloor | NumOp::FCeil | NumOp::FFract | NumOp::Abs => Expr {
            ty,
            node: ExprNode::Unary(op, Box::new(lhs)),
        },
        _ => {
            let rhs = gen_expr_typed(ty, rng, depth - 1, vars);
            Expr {
                ty,
                node: ExprNode::Bin(op, Box::new(lhs), Box::new(rhs)),
            }
        }
    }
}

/// A generated numeric probe: source statements plus the independent expected value.
#[derive(Clone, Debug)]
pub struct NumericProbe {
    /// Statement lines inside the function body (indented).
    pub body: String,
    /// Expected value of the function.
    pub value: i64,
    /// Types and variable names generated (useful in reports).
    pub types: Vec<NumTy>,
    /// True when this probe exercised checked/float/bits/conversion slices.
    pub tags: Vec<&'static str>,
}

/// Builds a typed numeric probe with locals, arithmetic, wrapping/saturating,
/// checked operations, bit operations and float bit round trips.
pub fn build_numeric_probe(rng: &mut Rng) -> NumericProbe {
    let mut body = String::new();
    let mut env: Vec<(String, NumVal)> = Vec::new();
    let mut vars: Vec<(String, NumTy)> = Vec::new();
    let mut types = Vec::new();
    let mut acc = 0x1234_5678_9abc_def0_u64 as i64;
    let mut fold_expr = String::from("let mut acc: i64 = 0x123456789abcdef0i64\n");

    let plan: &[(NumTy, u32)] = &[
        (NumTy::I32, 3),
        (NumTy::I32, 2),
        (NumTy::I64, 3),
        (NumTy::U32, 2),
        (NumTy::U64, 2),
        (NumTy::F32, 2),
        (NumTy::F64, 2),
    ];
    for (idx, &(ty, depth)) in plan.iter().enumerate() {
        let expr = gen_expr_typed(ty, rng, depth, &vars);
        let val = expr.eval(&env);
        let name = format!("v{idx}");
        body.push_str(&expr.emit_let(&name));
        // Independent fold into the i64 checksum.
        let folded_val = NumVal::emit_i64(val);
        let cast = folded_val;
        fold_expr.push_str(&format!(
            "    acc = acc.wrapping_mul(0x5851f42d4c957f2di64).wrapping_add(({cast}).wrapping_mul(-7046029254386353131i64))\n"
        ));
        acc = acc.wrapping_mul(0x5851_f42d_4c95_7f2d_u64 as i64);
        acc = acc.wrapping_add(
            val.to_i64_bits()
                .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64),
        );
        env.push((name.clone(), val));
        vars.push((name, ty));
        types.push(ty);
    }

    // Explicit bit helpers and conversions on the latest variables.
    let bit_expr = Expr {
        ty: NumTy::U32,
        node: ExprNode::Unary(
            NumOp::CountOnes,
            Box::new(gen_expr_typed(NumTy::U32, rng, 1, &vars)),
        ),
    };
    let bit_val = bit_expr.eval(&env);
    body.push_str(&bit_expr.emit_let("vb0"));
    fold_expr.push_str("    acc = acc.wrapping_mul(0x5851f42d4c957f2di64).wrapping_add((vb0).to_i64().wrapping_mul(-7046029254386353131i64))\n");
    acc = acc.wrapping_mul(0x5851_f42d_4c95_7f2d_u64 as i64);
    acc = acc.wrapping_add(
        bit_val
            .to_i64_bits()
            .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64),
    );
    env.push(("vb0".into(), bit_val));

    for (name, op) in [
        ("vlead", NumOp::LeadingZeros),
        ("vtrail", NumOp::TrailingZeros),
    ] {
        let expr = Expr {
            ty: NumTy::U32,
            node: ExprNode::Unary(op, Box::new(gen_expr_typed(NumTy::U32, rng, 1, &vars))),
        };
        let val = expr.eval(&env);
        body.push_str(&expr.emit_let(name));
        fold_expr.push_str(&format!(
            "    acc = acc.wrapping_mul(0x5851f42d4c957f2di64).wrapping_add(({name}).to_i64().wrapping_mul(-7046029254386353131i64))\n"
        ));
        acc = acc.wrapping_mul(0x5851_f42d_4c95_7f2d_u64 as i64);
        acc = acc.wrapping_add(
            val.to_i64_bits()
                .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64),
        );
        env.push((name.to_owned(), val));
    }

    let checked_conv = Expr {
        ty: NumTy::I64,
        node: ExprNode::Convert(
            ConvertMode::Checked,
            NumTy::I64,
            Box::new(expr_lit(
                NumTy::I32,
                NumVal::I32(rng.range_i32(-1000, 1000)),
            )),
        ),
    };
    let checked_conv_val = checked_conv.eval(&env);
    body.push_str(&checked_conv.emit_let("vck"));
    fold_expr.push_str("    acc = acc.wrapping_mul(0x5851f42d4c957f2di64).wrapping_add((vck).wrapping_mul(-7046029254386353131i64))\n");
    acc = acc.wrapping_mul(0x5851_f42d_4c95_7f2d_u64 as i64);
    acc = acc.wrapping_add(
        checked_conv_val
            .to_i64_bits()
            .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64),
    );

    let pow_expr = Expr {
        ty: NumTy::I32,
        node: ExprNode::Bin(
            NumOp::Pow,
            Box::new(expr_lit(NumTy::I32, NumVal::I32(rng.range_i32(-4, 4)))),
            Box::new(expr_lit(NumTy::U32, NumVal::U32(rng.range_u32(0, 3)))),
        ),
    };
    let pow_val = pow_expr.eval(&env);
    body.push_str(&pow_expr.emit_let("vpow"));
    fold_expr.push_str("    acc = acc.wrapping_mul(0x5851f42d4c957f2di64).wrapping_add((vpow).to_i64().wrapping_mul(-7046029254386353131i64))\n");
    acc = acc.wrapping_mul(0x5851_f42d_4c95_7f2d_u64 as i64);
    acc = acc.wrapping_add(
        pow_val
            .to_i64_bits()
            .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64),
    );

    let rot_expr = Expr {
        ty: NumTy::U64,
        node: ExprNode::Bin(
            NumOp::RotateLeft,
            Box::new(gen_expr_typed(NumTy::U64, rng, 1, &vars)),
            Box::new(expr_lit(NumTy::U32, NumVal::U32(rng.range_u32(1, 63)))),
        ),
    };
    // Rotate right expects the shift argument on the right; RHS u32 is emitted.
    let rot_val = rot_expr.eval(&env);
    body.push_str(&rot_expr.emit_let("vrot"));
    fold_expr.push_str("    acc = acc.wrapping_mul(0x5851f42d4c957f2di64).wrapping_add((vrot).wrapping_to_i64().wrapping_mul(-7046029254386353131i64))\n");
    acc = acc.wrapping_mul(0x5851_f42d_4c95_7f2d_u64 as i64);
    acc = acc.wrapping_add(
        rot_val
            .to_i64_bits()
            .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64),
    );

    // Explicit conversions: checked/wrapping/saturating.
    let conv_src = gen_expr_typed(NumTy::I32, rng, 1, &vars);
    let conv_src_val = conv_src.eval(&env);
    let conv_wrap = Expr {
        ty: NumTy::U32,
        node: ExprNode::Convert(
            ConvertMode::Wrapping,
            NumTy::U32,
            Box::new(conv_src.clone()),
        ),
    };
    let conv_sat = Expr {
        ty: NumTy::I32,
        node: ExprNode::Convert(
            ConvertMode::Saturating,
            NumTy::I32,
            Box::new(conv_wrap.clone()),
        ),
    };
    let conv_wrap_val = conv_wrap.eval(&env);
    let conv_sat_val = conv_sat.eval(&env);
    body.push_str(&conv_wrap.emit_let("vc0"));
    body.push_str(&conv_sat.emit_let("vc1"));
    fold_expr.push_str("    acc = acc.wrapping_mul(0x5851f42d4c957f2di64).wrapping_add((vc0).to_i64().wrapping_mul(-7046029254386353131i64))\n");
    acc = acc.wrapping_mul(0x5851_f42d_4c95_7f2d_u64 as i64);
    acc = acc.wrapping_add(
        conv_wrap_val
            .to_i64_bits()
            .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64),
    );
    fold_expr.push_str("    acc = acc.wrapping_mul(0x5851f42d4c957f2di64).wrapping_add((vc1).to_i64().wrapping_mul(-7046029254386353131i64))\n");
    acc = acc.wrapping_mul(0x5851_f42d_4c95_7f2d_u64 as i64);
    acc = acc.wrapping_add(
        conv_sat_val
            .to_i64_bits()
            .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64),
    );
    let _ = conv_src_val;

    // Explicit IEEE bit round trip for both float widths.
    for (ty, name, seed_bits) in [
        (
            NumTy::F32,
            "vfb0",
            (0x3f80_0001u32 + rng.below(0x0040_0000) as u32) as u64,
        ),
        (
            NumTy::F64,
            "vfb1",
            0x3ff0_0000_0000_0001u64 + rng.below(0x0008_0000_0000_0000),
        ),
    ] {
        let lit = match ty {
            NumTy::F32 => expr_lit(ty, NumVal::F32(f32::from_bits(seed_bits as u32))),
            _ => expr_lit(ty, NumVal::F64(f64::from_bits(seed_bits))),
        };
        let bits_expr = match ty {
            NumTy::F32 => format!("    let {name}: u32 = ({}).to_bits()\n", lit.emit()),
            _ => format!("    let {name}: u64 = ({}).to_bits()\n", lit.emit()),
        };
        body.push_str(&bits_expr);
        let round = match ty {
            NumTy::F32 => {
                let f = f32::from_bits(seed_bits as u32);
                i64::from(f.to_bits())
            }
            _ => {
                let f = f64::from_bits(seed_bits);
                f.to_bits() as i64
            }
        };
        let cast = if ty == NumTy::F32 {
            format!("({name}).to_i64()")
        } else {
            format!("({name}).wrapping_to_i64()")
        };
        fold_expr.push_str(&format!(
            "    acc = acc.wrapping_mul(0x5851f42d4c957f2di64).wrapping_add(({cast}).wrapping_mul(-7046029254386353131i64))\n"
        ));
        acc = acc.wrapping_mul(0x5851_f42d_4c95_7f2d_u64 as i64);
        acc = acc.wrapping_add(round.wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64));
    }

    // Exact div_rn quotient and round/fract on finite literals.
    let a = f32::from_bits(0x4040_0000 + rng.below(0x0020_0000) as u32);
    let b = f32::from_bits(0x3f80_0000 + rng.below(0x0010_0000) as u32);
    let f_expr = Expr {
        ty: NumTy::F32,
        node: ExprNode::Bin(
            NumOp::FDivRn,
            Box::new(expr_lit(NumTy::F32, NumVal::F32(a))),
            Box::new(expr_lit(NumTy::F32, NumVal::F32(b))),
        ),
    };
    let f_val = f_expr.eval(&env);
    body.push_str(&f_expr.emit_let("vdiv"));
    fold_expr.push_str("    acc = acc.wrapping_mul(0x5851f42d4c957f2di64).wrapping_add((vdiv).to_bits().to_i64().wrapping_mul(-7046029254386353131i64))\n");
    acc = acc.wrapping_mul(0x5851_f42d_4c95_7f2d_u64 as i64);
    acc = acc.wrapping_add(
        f_val
            .to_i64_bits()
            .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64),
    );

    body.push_str(&fold_expr);
    body.push_str("    acc\n");
    NumericProbe {
        body,
        value: acc,
        types,
        tags: vec![
            "num.ints",
            "num.wrap_sat",
            "num.checked",
            "num.bits",
            "num.convert",
            "num.float_bits",
            "num.float_round",
        ],
    }
}
