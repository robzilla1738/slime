//! AST-to-Verification-IR lowering with explicit bit-width, overflow, and mut-state semantics.

use std::collections::{BTreeMap, BTreeSet};

use slime_diagnostics::FileId;
use slime_syntax::ast::{
    AssignOp, BinaryOp, Block, ElseBranch, Expr, ExprKind, FnItem, Item, ItemKind, Literal,
    MatchArm, ParamMode, Path, PatternKind, Stmt, StmtKind, TypeExpr, TypeKind, UnaryOp,
};
use slime_syntax::contracts::ContractKind;
use slime_syntax::parse;

use crate::types::{PointerBits, Ty, Value};

/// Struct definition extracted from a parsed Slime module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructDef {
    /// Struct name.
    pub name: String,
    /// Ordered field `(name, type)` list.
    pub fields: Vec<(String, Ty)>,
    /// Fields originally declared as `usize` / `isize`.
    pub field_is_size: BTreeMap<String, bool>,
}

/// Enum variant definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantDef {
    /// Variant name.
    pub name: String,
    /// Positional payload types (empty for unit variants).
    pub payload: Vec<Ty>,
}

/// Enum definition extracted from a parsed Slime module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumDef {
    /// Enum name.
    pub name: String,
    /// Variants in declaration order.
    pub variants: Vec<VariantDef>,
}

/// Function parameter in the verification IR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VParam {
    /// Parameter name.
    pub name: String,
    /// Resolved type.
    pub ty: Ty,
    /// Whether parameter is mutable inout (`mut`).
    pub is_mut: bool,
    /// Original surface was `usize`/`isize`.
    pub is_size: bool,
    /// Original surface was `Vec<T>` (rather than a slice `[T]`).
    pub is_vec: bool,
    /// Original surface used `take` ownership transfer semantics.
    pub is_take: bool,
}

/// Verification-level binary operators distinguishing trapping vs wrapping/saturating arithmetic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VBinOp {
    /// Trapping addition.
    Add,
    /// Trapping subtraction.
    Sub,
    /// Trapping multiplication.
    Mul,
    /// Trapping division (divisor 0 or signed `MIN / -1`).
    Div,
    /// Trapping remainder (divisor 0 or signed `MIN % -1`).
    Rem,
    /// Wrapping addition modulo `2^bits`.
    WrappingAdd,
    /// Wrapping subtraction modulo `2^bits`.
    WrappingSub,
    /// Wrapping multiplication modulo `2^bits`.
    WrappingMul,
    /// Saturating addition.
    SaturatingAdd,
    /// Saturating subtraction.
    SaturatingSub,
    /// Bitwise AND.
    BitAnd,
    /// Bitwise OR.
    BitOr,
    /// Bitwise XOR.
    BitXor,
    /// Trapping shift left (shift amount `< bits`).
    Shl,
    /// Trapping logical/arithmetic shift right (shift amount `< bits`).
    Shr,
    /// Equality.
    Eq,
    /// Inequality.
    Ne,
    /// Less than.
    Lt,
    /// Less than or equal.
    Le,
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Ge,
    /// Short-circuit logical AND.
    And,
    /// Short-circuit logical OR.
    Or,
    /// Logical implication (`!a || b`).
    Implies,
}

/// Verification-level unary operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VUnaryOp {
    /// Trapping signed negation.
    Neg,
    /// Logical boolean negation.
    Not,
    /// Bitwise complement.
    BitNot,
}

/// Typed verification expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VExpr {
    /// Expression form.
    pub kind: VExprKind,
    /// Resolved static type.
    pub ty: Ty,
}

impl VExpr {
    /// Convenience constructor.
    pub fn new(kind: VExprKind, ty: Ty) -> Self {
        Self { kind, ty }
    }
}

/// Payload of a [`VExpr`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VExprKind {
    /// Constant concrete value.
    Lit(Value),
    /// Variable lookup.
    Var(String),
    /// Pre-state value snapshot (`old(expr)`) inside `ensures`.
    Old(Box<VExpr>),
    /// Binary operation.
    Binary {
        /// Operator.
        op: VBinOp,
        /// Left operand.
        lhs: Box<VExpr>,
        /// Right operand.
        rhs: Box<VExpr>,
    },
    /// Unary operation.
    Unary {
        /// Operator.
        op: VUnaryOp,
        /// Operand.
        expr: Box<VExpr>,
    },
    /// Checked integer cast (`.to_u64()`, `.to_usize()`, etc.).
    Cast {
        /// Source expression.
        expr: Box<VExpr>,
        /// Target type.
        to_ty: Ty,
        /// True if target surface was `usize`/`isize`.
        to_is_size: bool,
    },
    /// Struct or tuple field read.
    Field {
        /// Receiver.
        base: Box<VExpr>,
        /// Field name or tuple index string (`"0"`, `"1"`, ...).
        name: String,
    },
    /// Functional struct field update (used internally for assignments and contracts).
    FieldSet {
        /// Base struct/tuple value.
        base: Box<VExpr>,
        /// Field name or tuple index string.
        name: String,
        /// Replacement value.
        value: Box<VExpr>,
    },
    /// Slice element read (traps if `index >= len(base)`).
    Index {
        /// Base slice.
        base: Box<VExpr>,
        /// Index expression (unsigned).
        index: Box<VExpr>,
    },
    /// Functional slice update (`base` with `base[index] = value`; traps if OOB).
    IndexSet {
        /// Base slice.
        base: Box<VExpr>,
        /// Index expression.
        index: Box<VExpr>,
        /// New element value.
        value: Box<VExpr>,
    },
    /// Slice length (`usize`).
    Len(Box<VExpr>),
    /// Empty check (`len == 0`).
    IsEmpty(Box<VExpr>),
    /// Mathematical non-wrapping sum of integer slice (ghost spec helper).
    Sum(Box<VExpr>),
    /// `Option::Some(x)`.
    OptionSome(Box<VExpr>),
    /// `Option::None`.
    OptionNone,
    /// `Result::Ok(x)`.
    ResultOk(Box<VExpr>),
    /// `Result::Err(x)`.
    ResultErr(Box<VExpr>),
    /// `opt.is_some()`.
    IsSome(Box<VExpr>),
    /// `opt.is_none()`.
    IsNone(Box<VExpr>),
    /// `res.is_ok()`.
    IsOk(Box<VExpr>),
    /// `res.is_err()`.
    IsErr(Box<VExpr>),
    /// Trapping `opt.unwrap()` or `res.unwrap()`.
    Unwrap(Box<VExpr>),
    /// Struct literal.
    StructLit {
        /// Struct name.
        name: String,
        /// Ordered field values.
        fields: Vec<(String, VExpr)>,
    },
    /// Tuple literal.
    TupleLit(Vec<VExpr>),
    /// Enum variant literal.
    EnumLit {
        /// Enum name.
        name: String,
        /// Variant name.
        variant: String,
        /// Positional payload expressions.
        payload: Vec<VExpr>,
    },
    /// Slice literal `[e0, e1, ...]`.
    SliceLit(Vec<VExpr>),
    /// Empty `Vec.new()`.
    VecNew,
    /// Functional `vec.push(value)` producing a slice one element longer.
    VecPush {
        /// Base vector/slice expression.
        base: Box<VExpr>,
        /// Appended element value.
        value: Box<VExpr>,
    },
    /// Ghost specification helper: smallest cyclic offset `k < slots.len()` where `slots[(pos + k) % len].0 == target`.
    ProbeDist0 {
        /// Slice of `u32` or tuples whose field `.0` is `u32`.
        slots: Box<VExpr>,
        /// Starting index (`usize`).
        pos: Box<VExpr>,
        /// Target value (`u32`).
        target: Box<VExpr>,
    },
    /// Conditional expression.
    If {
        /// Boolean condition.
        cond: Box<VExpr>,
        /// Then branch.
        then_expr: Box<VExpr>,
        /// Else branch.
        else_expr: Box<VExpr>,
    },
    /// Pure match expression returning a value.
    Match {
        /// Scrutinee.
        scrutinee: Box<VExpr>,
        /// Arms in order.
        arms: Vec<VMatchArm>,
    },
    /// Pure helper call (inlined during SMT encoding; executed directly in evaluator).
    Call {
        /// Function key in `VProgram.functions`.
        name: String,
        /// Argument expressions.
        args: Vec<VExpr>,
    },
    /// Bounded universal quantifier `forall i in lo..hi. body`.
    Forall {
        /// Quantified variable (`usize`).
        var: String,
        /// Inclusive lower bound (`usize`).
        lo: Box<VExpr>,
        /// Exclusive upper bound (`usize`).
        hi: Box<VExpr>,
        /// Body predicate (`bool`).
        body: Box<VExpr>,
    },
    /// Bounded existential quantifier `exists i in lo..hi. body`.
    Exists {
        /// Quantified variable (`usize`).
        var: String,
        /// Inclusive lower bound (`usize`).
        lo: Box<VExpr>,
        /// Exclusive upper bound (`usize`).
        hi: Box<VExpr>,
        /// Body predicate (`bool`).
        body: Box<VExpr>,
    },
    /// Ghost specification predicate: slice is sorted non-decreasing.
    Sorted(Box<VExpr>),
    /// Ghost specification predicate: `bytes[start..end]` are all ASCII digits `'0'..='9'`.
    AllDigits {
        /// Byte slice.
        bytes: Box<VExpr>,
        /// Inclusive start index.
        start: Box<VExpr>,
        /// Exclusive end index.
        end: Box<VExpr>,
    },
    /// Ghost mathematical predicate: does `bytes[start..end]` represent a decimal value `<= u64::MAX`?
    /// Evaluates exact arbitrary-precision decimal arithmetic (never overflows).
    DecFitsU64 {
        /// Byte slice.
        bytes: Box<VExpr>,
        /// Inclusive start index.
        start: Box<VExpr>,
        /// Exclusive end index.
        end: Box<VExpr>,
    },
    /// Ghost comparison: `dec_val(bytes[start..end]) == target.to_int()` (exact mathematical equality).
    DecEq {
        /// Byte slice.
        bytes: Box<VExpr>,
        /// Inclusive start index.
        start: Box<VExpr>,
        /// Exclusive end index.
        end: Box<VExpr>,
        /// Expected `u64` value.
        target: Box<VExpr>,
    },
    /// Ghost predicate comparing `dec_val(bytes[start..end])` with `target` in exact unbounded `Int`.
    DecCmp {
        /// Comparison (`Lt`, `Le`, `Gt`, `Ge`, `Eq`).
        op: VBinOp,
        /// Byte slice.
        bytes: Box<VExpr>,
        /// Inclusive start index.
        start: Box<VExpr>,
        /// Exclusive end index.
        end: Box<VExpr>,
        /// Unsigned integer value.
        target: Box<VExpr>,
    },
    /// Statement block evaluated as an expression.
    Block {
        /// Statements executed sequentially.
        stmts: Vec<VStmt>,
        /// Optional tail expression.
        tail: Option<Box<VExpr>>,
    },
}

/// Match arm in the verification IR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VMatchArm {
    /// Arm pattern.
    pub pattern: VPattern,
    /// Optional guard expression.
    pub guard: Option<VExpr>,
    /// Arm body expression.
    pub body: VExpr,
}

/// Pattern in the verification IR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VPattern {
    /// Wildcard `_`.
    Wildcard,
    /// Binding identifier.
    Bind(String),
    /// Constant literal.
    Lit(Value),
    /// `Option::Some(inner)`.
    OptionSome(Box<VPattern>),
    /// `Option::None`.
    OptionNone,
    /// `Result::Ok(inner)`.
    ResultOk(Box<VPattern>),
    /// `Result::Err(inner)`.
    ResultErr(Box<VPattern>),
    /// Enum variant pattern.
    Enum {
        /// Enum name (empty for shorthand `.Variant` resolved from scrutinee).
        enum_name: String,
        /// Variant name.
        variant: String,
        /// Payload patterns.
        payload: Vec<VPattern>,
    },
    /// Struct destructuring pattern.
    Struct {
        /// Struct name.
        name: String,
        /// Field bindings.
        fields: Vec<(String, VPattern)>,
    },
    /// Tuple pattern.
    Tuple(Vec<VPattern>),
}

/// Target path for assignment statements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssignTarget {
    /// Local variable or `mut` parameter.
    Var(String),
    /// Field update (`s.field = v`).
    Field {
        /// Root target.
        base: Box<AssignTarget>,
        /// Field name or tuple index.
        name: String,
    },
    /// Slice element update (`s[i] = v`).
    Index {
        /// Root target.
        base: Box<AssignTarget>,
        /// Index expression.
        index: VExpr,
    },
}

impl AssignTarget {
    /// Returns the root variable name mutated by this target.
    pub fn root_var(&self) -> &str {
        match self {
            Self::Var(name) => name,
            Self::Field { base, .. } | Self::Index { base, .. } => base.root_var(),
        }
    }
}

/// Statement in the verification IR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VStmt {
    /// `let [mut] name: ty = init`.
    Let {
        /// Variable name.
        name: String,
        /// Resolved type.
        ty: Ty,
        /// Initializer.
        init: VExpr,
    },
    /// Assignment (already desugared from `+=`, `-=`, etc.).
    Assign {
        /// Mutation target.
        target: AssignTarget,
        /// Assigned value expression.
        value: VExpr,
    },
    /// Conditional branch.
    If {
        /// Guard.
        cond: VExpr,
        /// Then statements.
        then_body: Vec<VStmt>,
        /// Else statements.
        else_body: Vec<VStmt>,
    },
    /// `while` loop with optional invariants and termination variant.
    While {
        /// Loop condition.
        cond: VExpr,
        /// Loop invariants (checked at entry, preserved across body, assumed after exit).
        invariants: Vec<VExpr>,
        /// Termination measure (`>= 0` and strictly decreasing).
        decreases: Option<VExpr>,
        /// Loop body statements.
        body: Vec<VStmt>,
    },
    /// `for var in start..end` (or `start..=end`) loop.
    ForRange {
        /// Loop variable (`usize` or matching bound type).
        var: String,
        /// Bound type.
        ty: Ty,
        /// Inclusive start.
        start: VExpr,
        /// End bound (exclusive unless `inclusive` is true).
        end: VExpr,
        /// Whether the upper bound is inclusive (`..=`).
        inclusive: bool,
        /// Loop invariants.
        invariants: Vec<VExpr>,
        /// Termination measure (defaults to `end - var` when provable).
        decreases: Option<VExpr>,
        /// Loop body.
        body: Vec<VStmt>,
    },
    /// Early return statement.
    Return(Option<VExpr>),
    /// Assertion statement (traps when false).
    Assert(VExpr),
    /// Loop `break`.
    Break,
    /// Loop `continue`.
    Continue,
    /// Standalone expression statement.
    Expr(VExpr),
}

/// Lowered contract attached to a [`VFunction`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VContract {
    /// Preconditions (`requires`).
    pub requires: Vec<VExpr>,
    /// Optional return binder for `ensures` (defaults to `"out"`).
    pub ensures_binder: String,
    /// Per-clause return binder aligned with `ensures` (falls back to `ensures_binder`).
    pub ensures_binders: Vec<String>,
    /// Postconditions (`ensures`).
    pub ensures: Vec<VExpr>,
    /// Function-header loop invariants (`invariant`), attached when unambiguous.
    pub header_invariants: Vec<VExpr>,
    /// Function-header termination measure (`decreases`).
    pub header_decreases: Option<VExpr>,
}

/// Complete lowered function ready for concrete evaluation and SMT verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VFunction {
    /// Function name (or `Struct::method` for impl methods).
    pub name: String,
    /// Parameters in declaration order.
    pub params: Vec<VParam>,
    /// Return type.
    pub ret_ty: Ty,
    /// Return type surface was `usize`/`isize`.
    pub ret_is_size: bool,
    /// Body statements.
    pub body: Vec<VStmt>,
    /// Optional tail return expression.
    pub tail: Option<VExpr>,
    /// Attached contract.
    pub contract: VContract,
}

/// Lowered module context holding types, helper functions, and the target function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VProgram {
    /// Pointer width used for `usize`/`isize`.
    pub ptr_bits: PointerBits,
    /// Known structs.
    pub structs: BTreeMap<String, StructDef>,
    /// Known enums.
    pub enums: BTreeMap<String, EnumDef>,
    /// Helper functions available for calls.
    pub helpers: BTreeMap<String, VFunction>,
    /// Target function being verified.
    pub target: VFunction,
}

/// Extra or overriding contract specifications (used for verifying unmodified stdlib/app sources).
#[derive(Clone, Debug, Default)]
pub struct ContractOverride {
    /// Optional generic type substitutions (e.g. `T -> i64`).
    pub type_subs: Vec<(String, Ty)>,
    /// Extra `requires` clause sources (Slime expression syntax).
    pub requires: Vec<String>,
    /// Return binder name for `ensures` (e.g. `"out"`).
    pub ensures_binder: Option<String>,
    /// Extra `ensures` clause sources.
    pub ensures: Vec<String>,
    /// Loop annotations indexed by loop encounter order (0-based preorder).
    pub loops: BTreeMap<usize, LoopSpec>,
    /// Replace source contracts entirely if true; otherwise append.
    pub replace: bool,
}

/// Loop invariant and termination variant sources for one loop inside a function.
#[derive(Clone, Debug, Default)]
pub struct LoopSpec {
    /// Invariant expression strings.
    pub invariants: Vec<String>,
    /// Optional decreases expression string.
    pub decreases: Option<String>,
}

/// Parses a standalone Slime expression string using `slime_syntax`.
pub fn parse_expr_str(src: &str) -> Result<Expr, String> {
    let wrapped = format!("fn __c() {{ {src} }}");
    let parsed = parse(FileId(0), &wrapped);
    if parsed.diagnostics.has_errors() {
        return Err(format!("invalid contract expression `{src}`: {:?}", parsed.diagnostics));
    }
    let Some(Item {
        kind: ItemKind::Fn(f),
        ..
    }) = parsed.module.items.first()
    else {
        return Err(format!("failed to parse contract expression `{src}`"));
    };
    let Some(body) = &f.body else {
        return Err(format!("missing wrapper body for `{src}`"));
    };
    if let Some(tail) = &body.tail {
        return Ok((**tail).clone());
    }
    if let Some(Stmt {
        kind: StmtKind::Expr { expr, .. },
        ..
    }) = body.stmts.first()
    {
        return Ok(expr.clone());
    }
    Err(format!("expected expression in `{src}`"))
}

/// Lowers a target function from Slime source text into a [`VProgram`].
pub fn lower_source(
    source: &str,
    fn_name: &str,
    ptr_bits: PointerBits,
    override_spec: Option<&ContractOverride>,
) -> Result<VProgram, String> {
    let parsed = parse(FileId(0), source);
    if parsed.diagnostics.has_errors() {
        return Err(format!(
            "parse error in source: {:?}",
            parsed.diagnostics
        ));
    }
    let mut ctx = LowerCtx::new(ptr_bits, override_spec);
    ctx.collect_items(&parsed.module.items);

    let (target_key, target_item, self_ty) = ctx.find_fn(fn_name)?;
    let target = ctx.lower_fn(&target_key, &target_item, self_ty.as_deref(), true)?;

    // Lower any helper functions referenced transitively by target or contracts.
    let mut needed: Vec<String> = Vec::new();
    collect_calls_in_fn(&target, &mut needed);
    let mut seen = BTreeSet::new();
    seen.insert(target.name.clone());
    let mut helpers = BTreeMap::new();
    while let Some(callee) = needed.pop() {
        if !seen.insert(callee.clone()) {
            continue;
        }
        if let Some((item, sty)) = ctx.raw_fns.get(&callee).cloned() {
            let lowered = ctx.lower_fn(&callee, &item, sty.as_deref(), false)?;
            collect_calls_in_fn(&lowered, &mut needed);
            helpers.insert(callee, lowered);
        }
    }

    Ok(VProgram {
        ptr_bits,
        structs: ctx.structs,
        enums: ctx.enums,
        helpers,
        target,
    })
}

/// Lists all function names (including `Struct::method`) in a parsed Slime module.
pub fn list_functions(source: &str) -> Result<Vec<String>, String> {
    let parsed = parse(FileId(0), source);
    if parsed.diagnostics.has_errors() {
        return Err(format!("parse error: {:?}", parsed.diagnostics));
    }
    let mut out = Vec::new();
    for item in &parsed.module.items {
        match &item.kind {
            ItemKind::Fn(f) => out.push(f.name.name.clone()),
            ItemKind::Impl(imp) => {
                if let TypeKind::Path(p) = &imp.target.kind {
                    if let Some(seg) = p.segments.last() {
                        for sub in &imp.items {
                            if let ItemKind::Fn(f) = &sub.kind {
                                out.push(format!("{}::{}", seg.ident.name, f.name.name));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

struct LowerCtx<'a> {
    ptr_bits: PointerBits,
    type_subs: BTreeMap<String, Ty>,
    override_spec: Option<&'a ContractOverride>,
    structs: BTreeMap<String, StructDef>,
    enums: BTreeMap<String, EnumDef>,
    raw_structs: Vec<slime_syntax::ast::StructItem>,
    raw_enums: Vec<slime_syntax::ast::EnumItem>,
    raw_fns: BTreeMap<String, (FnItem, Option<String>)>,
    raw_methods: BTreeMap<String, Vec<String>>,
    /// Counter for loop specs inside the target function.
    loop_counter: usize,
    in_ensures: bool,
    in_loop_inv: bool,
    in_target_header: bool,
    header_invariants: Vec<VExpr>,
    header_decreases: Option<VExpr>,
    header_loops_seen: usize,
}

impl<'a> LowerCtx<'a> {
    fn new(ptr_bits: PointerBits, override_spec: Option<&'a ContractOverride>) -> Self {
        let mut type_subs = BTreeMap::new();
        if let Some(spec) = override_spec {
            for (k, v) in &spec.type_subs {
                type_subs.insert(k.clone(), v.clone());
            }
        }
        Self {
            ptr_bits,
            type_subs,
            override_spec,
            structs: BTreeMap::new(),
            enums: BTreeMap::new(),
            raw_structs: Vec::new(),
            raw_enums: Vec::new(),
            raw_fns: BTreeMap::new(),
            raw_methods: BTreeMap::new(),
            loop_counter: 0,
            in_ensures: false,
            in_loop_inv: false,
            in_target_header: false,
            header_invariants: Vec::new(),
            header_decreases: None,
            header_loops_seen: 0,
        }
    }

    fn collect_items(&mut self, items: &[Item]) {
        for item in items {
            match &item.kind {
                ItemKind::Struct(s) => self.raw_structs.push(s.clone()),
                ItemKind::Enum(e) => self.raw_enums.push(e.clone()),
                ItemKind::Fn(f) => {
                    self.raw_fns
                        .insert(f.name.name.clone(), (f.clone(), None));
                }
                ItemKind::Impl(imp) => {
                    if let TypeKind::Path(p) = &imp.target.kind {
                        if let Some(seg) = p.segments.last() {
                            let sname = seg.ident.name.clone();
                            for sub in &imp.items {
                                if let ItemKind::Fn(f) = &sub.kind {
                                    let key = format!("{sname}::{}", f.name.name);
                                    self.raw_methods
                                        .entry(sname.clone())
                                        .or_default()
                                        .push(f.name.name.clone());
                                    self.raw_fns
                                        .insert(key, (f.clone(), Some(sname.clone())));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let raw_structs = self.raw_structs.clone();
        let raw_enums = self.raw_enums.clone();
        // Resolve enums first so struct fields referencing enums work cleanly.
        for e in &raw_enums {
            if let Ok(def) = self.resolve_enum_def(e) {
                self.enums.insert(def.name.clone(), def);
            }
        }
        for _ in 0..4 {
            for s in &raw_structs {
                if self.structs.contains_key(&s.name.name) {
                    continue;
                }
                if let Ok(def) = self.resolve_struct_def(s) {
                    self.structs.insert(def.name.clone(), def);
                }
            }
        }
    }

    fn resolve_enum_def(&self, e: &slime_syntax::ast::EnumItem) -> Result<EnumDef, String> {
        let mut variants = Vec::new();
        for v in &e.variants {
            let payload = match &v.kind {
                slime_syntax::ast::EnumVariantKind::Unit => Vec::new(),
                slime_syntax::ast::EnumVariantKind::Tuple(fields) => fields
                    .iter()
                    .map(|f| self.resolve_type(&f.ty).map(|(t, _)| t))
                    .collect::<Result<Vec<_>, _>>()?,
                slime_syntax::ast::EnumVariantKind::Struct(fields) => fields
                    .iter()
                    .map(|f| self.resolve_type(&f.ty).map(|(t, _)| t))
                    .collect::<Result<Vec<_>, _>>()?,
            };
            variants.push(VariantDef {
                name: v.name.name.clone(),
                payload,
            });
        }
        Ok(EnumDef {
            name: e.name.name.clone(),
            variants,
        })
    }

    fn resolve_struct_def(&self, s: &slime_syntax::ast::StructItem) -> Result<StructDef, String> {
        let mut fields = Vec::new();
        let mut field_is_size = BTreeMap::new();
        match &s.body {
            slime_syntax::ast::StructBody::Named(named) => {
                for f in named {
                    let (ty, is_sz) = self.resolve_type(&f.ty)?;
                    field_is_size.insert(f.name.name.clone(), is_sz);
                    fields.push((f.name.name.clone(), ty));
                }
            }
            slime_syntax::ast::StructBody::Tuple(tup) => {
                for (i, f) in tup.iter().enumerate() {
                    let (ty, is_sz) = self.resolve_type(&f.ty)?;
                    field_is_size.insert(i.to_string(), is_sz);
                    fields.push((i.to_string(), ty));
                }
            }
            slime_syntax::ast::StructBody::Unit => {}
        }
        Ok(StructDef {
            name: s.name.name.clone(),
            fields,
            field_is_size,
        })
    }

    fn find_fn(&self, name: &str) -> Result<(String, FnItem, Option<String>), String> {
        if let Some((f, sty)) = self.raw_fns.get(name) {
            return Ok((name.to_owned(), f.clone(), sty.clone()));
        }
        let matches: Vec<_> = self
            .raw_fns
            .iter()
            .filter(|(k, _)| k.ends_with(&format!("::{name}")))
            .collect();
        if matches.len() == 1 {
            let (k, (f, sty)) = matches[0];
            return Ok((k.clone(), f.clone(), sty.clone()));
        }
        Err(format!("function `{name}` not found in module"))
    }

    fn resolve_type(&self, ty: &TypeExpr) -> Result<(Ty, bool), String> {
        match &ty.kind {
            TypeKind::Tuple(elems) if elems.is_empty() => Ok((Ty::Unit, false)),
            TypeKind::Tuple(elems) => {
                let resolved = elems
                    .iter()
                    .map(|e| self.resolve_type(e).map(|(t, _)| t))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((Ty::Tuple(resolved), false))
            }
            TypeKind::Slice(inner) => {
                let (it, _) = self.resolve_type(inner)?;
                Ok((Ty::Slice(Box::new(it)), false))
            }
            TypeKind::Array { elem, .. } => {
                let (it, _) = self.resolve_type(elem)?;
                Ok((Ty::Slice(Box::new(it)), false))
            }
            TypeKind::Attributed { inner, .. } => self.resolve_type(inner),
            TypeKind::Refined { .. } => {
                Err("refined type predicates are not yet supported in verifier".to_owned())
            }
            TypeKind::Path(path) => {
                let seg = path
                    .segments
                    .last()
                    .ok_or_else(|| "empty type path".to_owned())?;
                let name = seg.ident.name.as_str();
                if let Some(sub) = self.type_subs.get(name) {
                    return Ok((sub.clone(), false));
                }
                match name {
                    "bool" => Ok((Ty::Bool, false)),
                    "i8" => Ok((Ty::sint(8), false)),
                    "i16" => Ok((Ty::sint(16), false)),
                    "i32" => Ok((Ty::sint(32), false)),
                    "i64" => Ok((Ty::sint(64), false)),
                    "isize" => Ok((Ty::sint(self.ptr_bits.bits()), true)),
                    "u8" => Ok((Ty::uint(8), false)),
                    "u16" => Ok((Ty::uint(16), false)),
                    "u32" => Ok((Ty::uint(32), false)),
                    "u64" => Ok((Ty::uint(64), false)),
                    "usize" => Ok((Ty::uint(self.ptr_bits.bits()), true)),
                    "Vec" => {
                        let arg = seg
                            .generics
                            .first()
                            .ok_or_else(|| "Vec requires element type argument".to_owned())?;
                        let slime_syntax::ast::GenericArg::Type(t) = arg else {
                            return Err("Vec expects a type argument".to_owned());
                        };
                        let (it, _) = self.resolve_type(t)?;
                        Ok((Ty::Slice(Box::new(it)), false))
                    }
                    "Option" => {
                        let arg = seg
                            .generics
                            .first()
                            .ok_or_else(|| "Option requires type argument".to_owned())?;
                        let slime_syntax::ast::GenericArg::Type(t) = arg else {
                            return Err("Option expects a type argument".to_owned());
                        };
                        let (it, _) = self.resolve_type(t)?;
                        Ok((Ty::Option(Box::new(it)), false))
                    }
                    "Result" => {
                        if seg.generics.len() != 2 {
                            return Err("Result requires two type arguments".to_owned());
                        }
                        let (slime_syntax::ast::GenericArg::Type(ok_t), slime_syntax::ast::GenericArg::Type(err_t)) =
                            (&seg.generics[0], &seg.generics[1])
                        else {
                            return Err("Result expects type arguments".to_owned());
                        };
                        let (ok, _) = self.resolve_type(ok_t)?;
                        let (err, _) = self.resolve_type(err_t)?;
                        Ok((Ty::Result(Box::new(ok), Box::new(err)), false))
                    }
                    other => {
                        if self.structs.contains_key(other)
                            || self.raw_structs.iter().any(|s| s.name.name == other)
                        {
                            Ok((Ty::Struct(other.to_owned()), false))
                        } else if self.enums.contains_key(other)
                            || self.raw_enums.iter().any(|e| e.name.name == other)
                        {
                            Ok((Ty::Enum(other.to_owned()), false))
                        } else {
                            Err(format!("unsupported type `{other}` in verifier"))
                        }
                    }
                }
            }
            other => Err(format!("unsupported type form `{other:?}` in verifier")),
        }
    }

    fn lower_fn(
        &mut self,
        key: &str,
        f: &FnItem,
        self_ty: Option<&str>,
        is_target: bool,
    ) -> Result<VFunction, String> {
        let mut params = Vec::new();
        let mut env: BTreeMap<String, (Ty, bool)> = BTreeMap::new();
        for p in &f.params {
            let (ty, is_size, is_vec) = if p.is_self && p.ty.is_none() {
                let sname = self_ty
                    .ok_or_else(|| "`self` parameter without enclosing impl type".to_owned())?;
                (Ty::Struct(sname.to_owned()), false, false)
            } else {
                let pty = p
                    .ty
                    .as_ref()
                    .ok_or_else(|| format!("parameter `{}` missing type annotation", p.name.name))?;
                let (t, sz) = self.resolve_type(pty)?;
                (t, sz, type_expr_is_vec(pty))
            };
            let is_mut = p.mode == ParamMode::Mut;
            let is_take = p.mode == ParamMode::Take;
            env.insert(p.name.name.clone(), (ty.clone(), is_size));
            params.push(VParam {
                name: p.name.name.clone(),
                ty,
                is_mut,
                is_size,
                is_vec,
                is_take,
            });
        }

        let (ret_ty, ret_is_size) = match &f.ret {
            Some(rt) => self.resolve_type(rt)?,
            None => (Ty::Unit, false),
        };

        let body_block = f
            .body
            .as_ref()
            .ok_or_else(|| format!("function `{key}` has no body"))?;

        // Lower contracts (only for target function).
        let mut contract = VContract {
            ensures_binder: "out".to_owned(),
            ..VContract::default()
        };
        if is_target {
            self.in_target_header = true;
            self.header_invariants.clear();
            self.header_decreases = None;
            self.header_loops_seen = 0;

            let use_source = !self.override_spec.is_some_and(|s| s.replace);
            if use_source {
                for clause in &f.contracts {
                    match clause.kind {
                        ContractKind::Requires => {
                            let e = self.lower_expr(&clause.expr, &mut env, Some(&Ty::Bool), false)?;
                            ensure_bool(&e, "requires")?;
                            contract.requires.push(e);
                        }
                        ContractKind::Ensures => {
                            let binder = clause
                                .binder
                                .as_ref()
                                .map(|b| b.name.clone())
                                .unwrap_or_else(|| contract.ensures_binder.clone());
                            let mut post_env = env.clone();
                            post_env.insert(binder.clone(), (ret_ty.clone(), ret_is_size));
                            self.in_ensures = true;
                            let e = self.lower_expr(
                                &clause.expr,
                                &mut post_env,
                                Some(&Ty::Bool),
                                false,
                            );
                            self.in_ensures = false;
                            let e = e?;
                            ensure_bool(&e, "ensures")?;
                            contract.ensures_binders.push(binder);
                            contract.ensures.push(e);
                        }
                        ContractKind::Invariant => {
                            let e = self.lower_expr(&clause.expr, &mut env, Some(&Ty::Bool), false)?;
                            ensure_bool(&e, "invariant")?;
                            contract.header_invariants.push(e.clone());
                            self.header_invariants.push(e);
                        }
                        ContractKind::Decreases => {
                            let e = self.lower_expr(&clause.expr, &mut env, None, false)?;
                            contract.header_decreases = Some(e.clone());
                            self.header_decreases = Some(e);
                        }
                    }
                }
            }
            if let Some(spec) = self.override_spec {
                if let Some(b) = &spec.ensures_binder {
                    contract.ensures_binder = b.clone();
                }
                for req in &spec.requires {
                    let ast = parse_expr_str(req)?;
                    let e = self.lower_expr(&ast, &mut env, Some(&Ty::Bool), false)?;
                    ensure_bool(&e, "requires")?;
                    contract.requires.push(e);
                }
                for ens in &spec.ensures {
                    let ast = parse_expr_str(ens)?;
                    let mut post_env = env.clone();
                    post_env.insert(
                        contract.ensures_binder.clone(),
                        (ret_ty.clone(), ret_is_size),
                    );
                    self.in_ensures = true;
                    let e = self.lower_expr(&ast, &mut post_env, Some(&Ty::Bool), false);
                    self.in_ensures = false;
                    let e = e?;
                    ensure_bool(&e, "ensures")?;
                    contract.ensures_binders.push(contract.ensures_binder.clone());
                    contract.ensures.push(e);
                }
            }
            self.in_target_header = false;
        }

        self.loop_counter = 0;
        let saved_env = env.clone();
        let (body, tail) =
            self.lower_block(body_block, &mut env, Some(&ret_ty), ret_is_size, is_target, false)?;

        // Also re-lower function-header invariants if they mention loop-local variables declared in body.
        if is_target && !self.header_invariants.is_empty() && self.header_loops_seen > 1 {
            // Multiple loops with unindexed header invariants would be ambiguous.
            let _ = saved_env;
        }

        Ok(VFunction {
            name: key.to_owned(),
            params,
            ret_ty,
            ret_is_size,
            body,
            tail,
            contract,
        })
    }

    fn lower_block(
        &mut self,
        block: &Block,
        env: &mut BTreeMap<String, (Ty, bool)>,
        expected_ret: Option<&Ty>,
        expected_ret_size: bool,
        is_target: bool,
        is_stmt_block: bool,
    ) -> Result<(Vec<VStmt>, Option<VExpr>), String> {
        let mut stmts = Vec::new();
        for stmt in &block.stmts {
            self.lower_stmt(stmt, env, expected_ret, expected_ret_size, is_target, &mut stmts)?;
        }
        let tail = match &block.tail {
            Some(expr) => match &expr.kind {
                ExprKind::Return { value } => {
                    let v = match value {
                        Some(e) => Some(self.lower_expr(e, env, expected_ret, expected_ret_size)?),
                        None => None,
                    };
                    stmts.push(VStmt::Return(v));
                    None
                }
                ExprKind::Assert { cond, .. } => {
                    let c = self.lower_expr(cond, env, Some(&Ty::Bool), false)?;
                    ensure_bool(&c, "assert")?;
                    stmts.push(VStmt::Assert(c));
                    None
                }
                ExprKind::Break { value: None, label: None } => {
                    stmts.push(VStmt::Break);
                    None
                }
                ExprKind::Continue { label: None } => {
                    stmts.push(VStmt::Continue);
                    None
                }
                ExprKind::Loop { label: None, body } => {
                    self.lower_while_stmt(
                        None,
                        body,
                        env,
                        expected_ret,
                        expected_ret_size,
                        is_target,
                        &mut stmts,
                    )?;
                    None
                }
                ExprKind::While {
                    label: None,
                    pattern: None,
                    cond,
                    body,
                } => {
                    self.lower_while_stmt(
                        Some(cond),
                        body,
                        env,
                        expected_ret,
                        expected_ret_size,
                        is_target,
                        &mut stmts,
                    )?;
                    None
                }
                ExprKind::MethodCall {
                    base,
                    method,
                    args,
                    ..
                } if method.name == "push" && args.len() == 1 => {
                    stmts.push(self.lower_vec_push_stmt(base, &args[0].value, env)?);
                    None
                }
                ExprKind::If { pattern: None, .. }
                    if is_stmt_block
                        || expected_ret.is_none()
                        || matches!(expected_ret, Some(Ty::Unit))
                        || matches!(expr.kind, ExprKind::If { else_branch: None, .. }) =>
                {
                    let fake = Stmt {
                        kind: StmtKind::Expr {
                            expr: (**expr).clone(),
                            has_semi: false,
                        },
                        span: expr.span,
                    };
                    self.lower_stmt(&fake, env, expected_ret, expected_ret_size, is_target, &mut stmts)?;
                    None
                }
                _ => Some(self.lower_expr(expr, env, expected_ret, expected_ret_size)?),
            },
            None => None,
        };
        Ok((stmts, tail))
    }

    fn lower_stmt(
        &mut self,
        stmt: &Stmt,
        env: &mut BTreeMap<String, (Ty, bool)>,
        expected_ret: Option<&Ty>,
        expected_ret_size: bool,
        is_target: bool,
        out: &mut Vec<VStmt>,
    ) -> Result<(), String> {
        match &stmt.kind {
            StmtKind::Empty => Ok(()),
            StmtKind::Let {
                pattern,
                ty: ann_ty,
                init,
                else_branch,
                ..
            } => {
                let (hint, hint_sz) = match ann_ty {
                    Some(t) => {
                        let (rt, sz) = self.resolve_type(t)?;
                        (Some(rt), sz)
                    }
                    None => (None, false),
                };
                if let Some(eb) = else_branch {
                    // `let Some(x) = expr else { ... }` desugars to if-is-some / return.
                    let init_v = self.lower_expr(init, env, hint.as_ref(), hint_sz)?;
                    let (else_stmts, else_tail) =
                        self.lower_block(eb, &mut env.clone(), expected_ret, expected_ret_size, is_target, true)?;
                    let mut else_all = else_stmts;
                    if let Some(t) = else_tail {
                        else_all.push(VStmt::Expr(t));
                    }
                    match &pattern.kind {
                        PatternKind::TupleStruct { path, fields }
                            if path.segments.last().is_some_and(|s| s.ident.name == "Some")
                                && fields.len() == 1 =>
                        {
                            let tmp = format!("__let_else_{}", out.len());
                            let inner_ty = match &init_v.ty {
                                Ty::Option(t) => (**t).clone(),
                                _ => return Err("`let Some(...) else` expects Option".to_owned()),
                            };
                            let bind_name = match &fields[0].kind {
                                PatternKind::Ident { name, .. } => name.name.clone(),
                                _ => return Err("unsupported pattern in let-else".to_owned()),
                            };
                            out.push(VStmt::Let {
                                name: tmp.clone(),
                                ty: init_v.ty.clone(),
                                init: init_v.clone(),
                            });
                            let cond = VExpr::new(
                                VExprKind::IsNone(Box::new(VExpr::new(
                                    VExprKind::Var(tmp.clone()),
                                    init_v.ty,
                                ))),
                                Ty::Bool,
                            );
                            out.push(VStmt::If {
                                cond,
                                then_body: else_all,
                                else_body: Vec::new(),
                            });
                            env.insert(bind_name.clone(), (inner_ty.clone(), false));
                            out.push(VStmt::Let {
                                name: bind_name,
                                ty: inner_ty.clone(),
                                init: VExpr::new(
                                    VExprKind::Unwrap(Box::new(VExpr::new(
                                        VExprKind::Var(tmp),
                                        Ty::Option(Box::new(inner_ty)),
                                    ))),
                                    hint.unwrap_or(Ty::Unit),
                                ),
                            });
                            return Ok(());
                        }
                        PatternKind::TupleStruct { path, fields }
                            if path.segments.last().is_some_and(|s| s.ident.name == "Ok")
                                && fields.len() == 1 =>
                        {
                            let tmp = format!("__let_else_{}", out.len());
                            let ok_ty = match &init_v.ty {
                                Ty::Result(ok, _) => (**ok).clone(),
                                _ => return Err("`let Ok(...) else` expects Result".to_owned()),
                            };
                            let bind_name = match &fields[0].kind {
                                PatternKind::Ident { name, .. } => name.name.clone(),
                                _ => return Err("unsupported Ok pattern in let-else".to_owned()),
                            };
                            out.push(VStmt::Let {
                                name: tmp.clone(),
                                ty: init_v.ty.clone(),
                                init: init_v.clone(),
                            });
                            let cond = VExpr::new(
                                VExprKind::IsErr(Box::new(VExpr::new(
                                    VExprKind::Var(tmp.clone()),
                                    init_v.ty.clone(),
                                ))),
                                Ty::Bool,
                            );
                            out.push(VStmt::If {
                                cond,
                                then_body: else_all,
                                else_body: Vec::new(),
                            });
                            env.insert(bind_name.clone(), (ok_ty.clone(), false));
                            out.push(VStmt::Let {
                                name: bind_name,
                                ty: ok_ty.clone(),
                                init: VExpr::new(
                                    VExprKind::Unwrap(Box::new(VExpr::new(
                                        VExprKind::Var(tmp),
                                        init_v.ty,
                                    ))),
                                    ok_ty,
                                ),
                            });
                            return Ok(());
                        }
                        _ => return Err("unsupported `let ... else` pattern in verifier".to_owned()),
                    }
                }
                if let PatternKind::Ident { name, .. } = &pattern.kind {
                    if let ExprKind::If { pattern: None, else_branch: Some(_), .. } = &init.kind {
                        if let Some((bind_ty, bind_sz, branch_stmt)) = self.try_lower_let_if_with_return(
                            &name.name,
                            init,
                            env,
                            hint.as_ref(),
                            hint_sz,
                            expected_ret,
                            expected_ret_size,
                        )? {
                            let default_val = match &bind_ty {
                                Ty::Bool => Value::Bool(false),
                                Ty::Unit => Value::Unit,
                                Ty::Int { signed, bits } => Value::Int {
                                    signed: *signed,
                                    bits: *bits,
                                    val: 0,
                                    is_size: bind_sz,
                                },
                                _ => {
                                    return Err(
                                        "unsupported diverging `if` binding type in verifier"
                                            .to_owned(),
                                    );
                                }
                            };
                            env.insert(name.name.clone(), (bind_ty.clone(), bind_sz));
                            out.push(VStmt::Let {
                                name: name.name.clone(),
                                ty: bind_ty,
                                init: VExpr::new(VExprKind::Lit(default_val), env[&name.name].0.clone()),
                            });
                            out.push(branch_stmt);
                            return Ok(());
                        }
                    }
                }
                let init_v = self.lower_expr(init, env, hint.as_ref(), hint_sz)?;
                let bind_ty = hint.unwrap_or_else(|| init_v.ty.clone());
                let bind_sz = if ann_ty.is_some() {
                    hint_sz
                } else {
                    expr_is_size(init, env)
                };
                match &pattern.kind {
                    PatternKind::Ident { name, .. } => {
                        env.insert(name.name.clone(), (bind_ty.clone(), bind_sz));
                        out.push(VStmt::Let {
                            name: name.name.clone(),
                            ty: bind_ty,
                            init: init_v,
                        });
                    }
                    PatternKind::Wildcard => {
                        out.push(VStmt::Expr(init_v));
                    }
                    PatternKind::Struct { fields, .. } => {
                        let tmp = format!("__destruct_{}", out.len());
                        out.push(VStmt::Let {
                            name: tmp.clone(),
                            ty: bind_ty.clone(),
                            init: init_v,
                        });
                        let Ty::Struct(sname) = &bind_ty else {
                            return Err("struct pattern on non-struct value".to_owned());
                        };
                        let sdef = self
                            .structs
                            .get(sname)
                            .cloned()
                            .ok_or_else(|| format!("unknown struct `{sname}`"))?;
                        for f in fields {
                            let fty = sdef
                                .fields
                                .iter()
                                .find(|(n, _)| n == &f.name.name)
                                .map(|(_, t)| t.clone())
                                .ok_or_else(|| {
                                    format!("unknown field `{}` on `{sname}`", f.name.name)
                                })?;
                            let bind_name = match &f.pattern {
                                None => f.name.name.clone(),
                                Some(p) => match &p.kind {
                                    PatternKind::Ident { name, .. } => name.name.clone(),
                                    PatternKind::Wildcard => continue,
                                    _ => return Err("unsupported nested struct field pattern".to_owned()),
                                },
                            };
                            env.insert(bind_name.clone(), (fty.clone(), false));
                            out.push(VStmt::Let {
                                name: bind_name,
                                ty: fty.clone(),
                                init: VExpr::new(
                                    VExprKind::Field {
                                        base: Box::new(VExpr::new(
                                            VExprKind::Var(tmp.clone()),
                                            bind_ty.clone(),
                                        )),
                                        name: f.name.name.clone(),
                                    },
                                    fty,
                                ),
                            });
                        }
                    }
                    _ => return Err(format!("unsupported `let` pattern `{:?}` in verifier", pattern.kind)),
                }
                Ok(())
            }
            StmtKind::Assign { target, op, value } => {
                let target_v = self.lower_assign_target(target, env)?;
                let target_ty = self.assign_target_ty(&target_v, env)?;
                let target_sz = env
                    .get(target_v.root_var())
                    .is_some_and(|(_, sz)| *sz)
                    && matches!(target_v, AssignTarget::Var(_));
                let rhs = self.lower_expr(value, env, Some(&target_ty), target_sz)?;
                let final_val = if *op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.lower_expr(target, env, Some(&target_ty), target_sz)?;
                    let bin_op = match op {
                        AssignOp::AddAssign => VBinOp::Add,
                        AssignOp::SubAssign => VBinOp::Sub,
                        AssignOp::MulAssign => VBinOp::Mul,
                        AssignOp::DivAssign => VBinOp::Div,
                        AssignOp::RemAssign => VBinOp::Rem,
                        AssignOp::BitAndAssign => VBinOp::BitAnd,
                        AssignOp::BitOrAssign => VBinOp::BitOr,
                        AssignOp::BitXorAssign => VBinOp::BitXor,
                        AssignOp::ShlAssign => VBinOp::Shl,
                        AssignOp::ShrAssign => VBinOp::Shr,
                        AssignOp::Assign => unreachable!(),
                    };
                    VExpr::new(
                        VExprKind::Binary {
                            op: bin_op,
                            lhs: Box::new(cur),
                            rhs: Box::new(rhs),
                        },
                        target_ty,
                    )
                };
                out.push(VStmt::Assign {
                    target: target_v,
                    value: final_val,
                });
                Ok(())
            }
            StmtKind::Expr { expr, .. } => match &expr.kind {
                ExprKind::Return { value } => {
                    let v = match value {
                        Some(e) => Some(self.lower_expr(e, env, expected_ret, expected_ret_size)?),
                        None => None,
                    };
                    out.push(VStmt::Return(v));
                    Ok(())
                }
                ExprKind::Assert { cond, .. } => {
                    let c = self.lower_expr(cond, env, Some(&Ty::Bool), false)?;
                    ensure_bool(&c, "assert")?;
                    out.push(VStmt::Assert(c));
                    Ok(())
                }
                ExprKind::Break { value: None, label: None } => {
                    out.push(VStmt::Break);
                    Ok(())
                }
                ExprKind::Continue { label: None } => {
                    out.push(VStmt::Continue);
                    Ok(())
                }
                ExprKind::If {
                    pattern: None,
                    cond,
                    then_branch,
                    else_branch,
                } => {
                    let c = self.lower_expr(cond, env, Some(&Ty::Bool), false)?;
                    ensure_bool(&c, "if")?;
                    let (mut then_s, then_t) = self.lower_block(
                        then_branch,
                        &mut env.clone(),
                        expected_ret,
                        expected_ret_size,
                        is_target,
                        true,
                    )?;
                    if let Some(t) = then_t {
                        then_s.push(VStmt::Expr(t));
                    }
                    let else_s = match else_branch {
                        None => Vec::new(),
                        Some(ElseBranch::Block(b)) => {
                            let (mut es, et) = self.lower_block(
                                b,
                                &mut env.clone(),
                                expected_ret,
                                expected_ret_size,
                                is_target,
                                true,
                            )?;
                            if let Some(t) = et {
                                es.push(VStmt::Expr(t));
                            }
                            es
                        }
                        Some(ElseBranch::If(nested)) => {
                            let mut es = Vec::new();
                            let fake = Stmt {
                                kind: StmtKind::Expr {
                                    expr: (**nested).clone(),
                                    has_semi: false,
                                },
                                span: nested.span,
                            };
                            self.lower_stmt(
                                &fake,
                                &mut env.clone(),
                                expected_ret,
                                expected_ret_size,
                                is_target,
                                &mut es,
                            )?;
                            es
                        }
                    };
                    out.push(VStmt::If {
                        cond: c,
                        then_body: then_s,
                        else_body: else_s,
                    });
                    Ok(())
                }
                ExprKind::Loop { label: None, body } => {
                    self.lower_while_stmt(None, body, env, expected_ret, expected_ret_size, is_target, out)
                }
                ExprKind::While {
                    label: None,
                    pattern: None,
                    cond,
                    body,
                } => {
                    self.lower_while_stmt(Some(cond), body, env, expected_ret, expected_ret_size, is_target, out)
                }
                ExprKind::For {
                    label: None,
                    binders,
                    iter,
                    body,
                } => {
                    if binders.len() != 1 {
                        return Err("only single-binder range `for` loops are supported".to_owned());
                    }
                    let var = match &binders[0].pattern.kind {
                        PatternKind::Ident { name, .. } => name.name.clone(),
                        PatternKind::Wildcard => "__for_idx".to_owned(),
                        _ => return Err("unsupported `for` binder pattern".to_owned()),
                    };
                    let ExprKind::Range {
                        start: Some(start_e),
                        end: Some(end_e),
                        inclusive,
                    } = &iter.kind
                    else {
                        return Err("only bounded range `for` loops (`lo..hi`) are supported".to_owned());
                    };
                    let start_v = self.lower_expr(start_e, env, None, false)?;
                    let var_ty = start_v.ty.clone();
                    let var_sz = expr_is_size(start_e, env);
                    let end_v = self.lower_expr(end_e, env, Some(&var_ty), var_sz)?;
                    let loop_idx = self.loop_counter;
                    self.loop_counter += 1;
                    self.header_loops_seen += 1;
                    let mut loop_env = env.clone();
                    loop_env.insert(var.clone(), (var_ty.clone(), var_sz));
                    let (invariants, decreases) =
                        self.lower_loop_spec(is_target, loop_idx, &mut loop_env)?;
                    let (mut b_stmts, b_tail) = self.lower_block(
                        body,
                        &mut loop_env,
                        expected_ret,
                        expected_ret_size,
                        is_target,
                        true,
                    )?;
                    if let Some(t) = b_tail {
                        b_stmts.push(VStmt::Expr(t));
                    }
                    out.push(VStmt::ForRange {
                        var,
                        ty: var_ty,
                        start: start_v,
                        end: end_v,
                        inclusive: *inclusive,
                        invariants,
                        decreases,
                        body: b_stmts,
                    });
                    Ok(())
                }
                ExprKind::MethodCall {
                    base,
                    method,
                    args,
                    ..
                } if method.name == "push" && args.len() == 1 => {
                    out.push(self.lower_vec_push_stmt(base, &args[0].value, env)?);
                    Ok(())
                }
                _ => {
                    let e = self.lower_expr(expr, env, None, false)?;
                    out.push(VStmt::Expr(e));
                    Ok(())
                }
            },
            other => Err(format!("unsupported statement `{other:?}` in verifier")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn try_lower_let_if_with_return(
        &mut self,
        target_name: &str,
        expr: &Expr,
        env: &mut BTreeMap<String, (Ty, bool)>,
        hint: Option<&Ty>,
        hint_sz: bool,
        expected_ret: Option<&Ty>,
        expected_ret_size: bool,
    ) -> Result<Option<(Ty, bool, VStmt)>, String> {
        let ExprKind::If {
            pattern: None,
            cond,
            then_branch,
            else_branch: Some(else_br),
        } = &expr.kind
        else {
            return Ok(None);
        };
        let cv = self.lower_expr(cond, env, Some(&Ty::Bool), false)?;
        ensure_bool(&cv, "if")?;
        let (ts, tt) = self.lower_block(
            then_branch,
            &mut env.clone(),
            expected_ret,
            expected_ret_size,
            false,
            false,
        )?;
        let (es, et, else_has_ret) = match else_br {
            ElseBranch::Block(b) => {
                let (s, t) = self.lower_block(
                    b,
                    &mut env.clone(),
                    expected_ret,
                    expected_ret_size,
                    false,
                    false,
                )?;
                let has_r = s.iter().any(|st| matches!(st, VStmt::Return(_)));
                (s, t, has_r)
            }
            ElseBranch::If(nested) => {
                if let Some((ty, sz, nested_stmt)) = self.try_lower_let_if_with_return(
                    target_name,
                    nested,
                    env,
                    hint,
                    hint_sz,
                    expected_ret,
                    expected_ret_size,
                )? {
                    let mut then_body = ts;
                    let then_has_ret = then_body.iter().any(|st| matches!(st, VStmt::Return(_)));
                    if let Some(tval) = tt {
                        then_body.push(VStmt::Assign {
                            target: AssignTarget::Var(target_name.to_owned()),
                            value: tval,
                        });
                    } else if !then_has_ret {
                        return Ok(None);
                    }
                    return Ok(Some((
                        ty,
                        sz,
                        VStmt::If {
                            cond: cv,
                            then_body,
                            else_body: vec![nested_stmt],
                        },
                    )));
                }
                let nested_v = self.lower_expr(nested, env, hint, hint_sz)?;
                (Vec::new(), Some(nested_v), false)
            }
        };
        let then_has_ret = ts.iter().any(|st| matches!(st, VStmt::Return(_)));
        if !then_has_ret && !else_has_ret {
            return Ok(None);
        }
        let val_ty = match (&tt, &et, hint) {
            (Some(t), _, _) => t.ty.clone(),
            (_, Some(e), _) => e.ty.clone(),
            (_, _, Some(h)) => h.clone(),
            _ => return Ok(None),
        };
        let val_sz = match (&tt, &et) {
            (Some(t), _) => {
                (matches!(t.ty, Ty::Int { .. }) && hint_sz)
                    || then_branch
                        .tail
                        .as_deref()
                        .is_some_and(|e| expr_is_size(e, env))
            }
            (_, Some(e)) => matches!(e.ty, Ty::Int { .. }) && hint_sz,
            _ => hint_sz,
        };
        let mut then_body = ts;
        if let Some(tval) = tt {
            then_body.push(VStmt::Assign {
                target: AssignTarget::Var(target_name.to_owned()),
                value: tval,
            });
        }
        let mut else_body = es;
        if let Some(eval) = et {
            else_body.push(VStmt::Assign {
                target: AssignTarget::Var(target_name.to_owned()),
                value: eval,
            });
        }
        Ok(Some((
            val_ty,
            val_sz,
            VStmt::If {
                cond: cv,
                then_body,
                else_body,
            },
        )))
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_while_stmt(
        &mut self,
        cond: Option<&Expr>,
        body: &Block,
        env: &mut BTreeMap<String, (Ty, bool)>,
        expected_ret: Option<&Ty>,
        expected_ret_size: bool,
        is_target: bool,
        out: &mut Vec<VStmt>,
    ) -> Result<(), String> {
        let loop_idx = self.loop_counter;
        self.loop_counter += 1;
        self.header_loops_seen += 1;
        let c = match cond {
            Some(ce) => {
                let lowered = self.lower_expr(ce, env, Some(&Ty::Bool), false)?;
                ensure_bool(&lowered, "while")?;
                lowered
            }
            None => VExpr::new(VExprKind::Lit(Value::Bool(true)), Ty::Bool),
        };
        let (invariants, decreases) = self.lower_loop_spec(is_target, loop_idx, env)?;
        let (mut b_stmts, b_tail) =
            self.lower_block(body, &mut env.clone(), expected_ret, expected_ret_size, is_target, true)?;
        if let Some(t) = b_tail {
            b_stmts.push(VStmt::Expr(t));
        }
        out.push(VStmt::While {
            cond: c,
            invariants,
            decreases,
            body: b_stmts,
        });
        Ok(())
    }

    fn lower_loop_spec(
        &mut self,
        is_target: bool,
        loop_idx: usize,
        env: &mut BTreeMap<String, (Ty, bool)>,
    ) -> Result<(Vec<VExpr>, Option<VExpr>), String> {
        if !is_target {
            return Ok((Vec::new(), None));
        }
        if let Some(spec) = self.override_spec.and_then(|s| s.loops.get(&loop_idx)) {
            let mut invs = Vec::new();
            self.in_loop_inv = true;
            for s in &spec.invariants {
                let ast = match parse_expr_str(s) {
                    Ok(a) => a,
                    Err(e) => {
                        self.in_loop_inv = false;
                        return Err(e);
                    }
                };
                let e = match self.lower_expr(&ast, env, Some(&Ty::Bool), false) {
                    Ok(x) => x,
                    Err(e) => {
                        self.in_loop_inv = false;
                        return Err(e);
                    }
                };
                if let Err(e) = ensure_bool(&e, "invariant") {
                    self.in_loop_inv = false;
                    return Err(e);
                }
                invs.push(e);
            }
            self.in_loop_inv = false;
            let dec = match &spec.decreases {
                Some(d) => {
                    let ast = parse_expr_str(d)?;
                    Some(self.lower_expr(&ast, env, None, false)?)
                }
                None => None,
            };
            return Ok((invs, dec));
        }
        if loop_idx == 0 {
            return Ok((self.header_invariants.clone(), self.header_decreases.clone()));
        }
        Ok((Vec::new(), None))
    }

    fn lower_vec_push_stmt(
        &mut self,
        base: &Expr,
        arg: &Expr,
        env: &mut BTreeMap<String, (Ty, bool)>,
    ) -> Result<VStmt, String> {
        let target_v = self.lower_assign_target(base, env)?;
        let target_ty = self.assign_target_ty(&target_v, env)?;
        let Ty::Slice(elem_ty) = target_ty.clone() else {
            return Err(format!("cannot call `.push(...)` on `{}`", target_ty.slime_name()));
        };
        let cur = self.lower_expr(base, env, Some(&target_ty), false)?;
        let val = self.lower_expr(arg, env, Some(&elem_ty), false)?;
        if val.ty != *elem_ty {
            return Err(format!(
                "method `push` type mismatch: expected `{}`, got `{}`",
                elem_ty.slime_name(),
                val.ty.slime_name()
            ));
        }
        Ok(VStmt::Assign {
            target: target_v,
            value: VExpr::new(
                VExprKind::VecPush {
                    base: Box::new(cur),
                    value: Box::new(val),
                },
                target_ty,
            ),
        })
    }

    fn lower_assign_target(
        &mut self,
        expr: &Expr,
        env: &mut BTreeMap<String, (Ty, bool)>,
    ) -> Result<AssignTarget, String> {
        match &expr.kind {
            ExprKind::Path(p) if p.segments.len() == 1 => {
                Ok(AssignTarget::Var(p.segments[0].ident.name.clone()))
            }
            ExprKind::Field { base, field } => Ok(AssignTarget::Field {
                base: Box::new(self.lower_assign_target(base, env)?),
                name: field.name.clone(),
            }),
            ExprKind::Index { base, index } => {
                let idx_ty = Ty::uint(self.ptr_bits.bits());
                let idx = self.lower_expr(index, env, Some(&idx_ty), true)?;
                Ok(AssignTarget::Index {
                    base: Box::new(self.lower_assign_target(base, env)?),
                    index: idx,
                })
            }
            other => Err(format!("unsupported assignment target `{other:?}`")),
        }
    }

    fn assign_target_ty(
        &self,
        target: &AssignTarget,
        env: &BTreeMap<String, (Ty, bool)>,
    ) -> Result<Ty, String> {
        match target {
            AssignTarget::Var(name) => env
                .get(name)
                .map(|(t, _)| t.clone())
                .ok_or_else(|| format!("unknown variable `{name}`")),
            AssignTarget::Field { base, name } => {
                let bty = self.assign_target_ty(base, env)?;
                self.field_type(&bty, name)
            }
            AssignTarget::Index { base, .. } => match self.assign_target_ty(base, env)? {
                Ty::Slice(elem) => Ok(*elem),
                other => Err(format!("cannot index into `{}`", other.slime_name())),
            },
        }
    }

    fn field_type(&self, base_ty: &Ty, name: &str) -> Result<Ty, String> {
        match base_ty {
            Ty::Struct(sname) => {
                let sdef = self
                    .structs
                    .get(sname)
                    .ok_or_else(|| format!("unknown struct `{sname}`"))?;
                sdef.fields
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, t)| t.clone())
                    .ok_or_else(|| format!("unknown field `{name}` on struct `{sname}`"))
            }
            Ty::Tuple(elems) => {
                let idx = name
                    .parse::<usize>()
                    .map_err(|_| format!("invalid tuple index `{name}`"))?;
                elems
                    .get(idx)
                    .cloned()
                    .ok_or_else(|| format!("tuple index `{idx}` out of bounds"))
            }
            other => Err(format!("cannot access field `{name}` on `{}`", other.slime_name())),
        }
    }

    fn lower_expr(
        &mut self,
        expr: &Expr,
        env: &mut BTreeMap<String, (Ty, bool)>,
        hint: Option<&Ty>,
        hint_size: bool,
    ) -> Result<VExpr, String> {
        match &expr.kind {
            ExprKind::Literal(lit) => self.lower_literal(lit, hint, hint_size),
            ExprKind::Path(path) => self.lower_path(path, env, hint),
            ExprKind::EnumShorthand { name, args } => {
                let Some(hint_ty) = hint else {
                    return Err(format!("enum shorthand `.{}` lacks type context", name.name));
                };
                match hint_ty {
                    Ty::Option(inner) => match name.name.as_str() {
                        "None" => Ok(VExpr::new(VExprKind::OptionNone, hint_ty.clone())),
                        "Some" => {
                            let list = args.as_deref().unwrap_or(&[]);
                            if list.len() != 1 {
                                return Err(".Some expects 1 argument".to_owned());
                            }
                            let v = self.lower_expr(&list[0].value, env, Some(inner), false)?;
                            Ok(VExpr::new(VExprKind::OptionSome(Box::new(v)), hint_ty.clone()))
                        }
                        other => Err(format!("unknown Option variant `.{other}`")),
                    },
                    Ty::Enum(ename) => {
                        let edef = self
                            .enums
                            .get(ename)
                            .cloned()
                            .ok_or_else(|| format!("unknown enum `{ename}`"))?;
                        let vdef = edef
                            .variants
                            .iter()
                            .find(|v| v.name == name.name)
                            .ok_or_else(|| format!("unknown variant `.{}` on `{ename}`", name.name))?;
                        let raw_args = args.as_deref().unwrap_or(&[]);
                        if raw_args.len() != vdef.payload.len() {
                            return Err(format!("variant `{ename}.{}` arity mismatch", name.name));
                        }
                        let mut payload = Vec::new();
                        for (a, pty) in raw_args.iter().zip(&vdef.payload) {
                            payload.push(self.lower_expr(&a.value, env, Some(pty), false)?);
                        }
                        Ok(VExpr::new(
                            VExprKind::EnumLit {
                                name: ename.clone(),
                                variant: name.name.clone(),
                                payload,
                            },
                            hint_ty.clone(),
                        ))
                    }
                    other => Err(format!("unexpected enum shorthand `.{}` for `{}`", name.name, other.slime_name())),
                }
            }
            ExprKind::Unary { op, expr: inner } => match op {
                UnaryOp::Neg => {
                    // Fold `-literal` directly when unambiguous.
                    if let ExprKind::Literal(Literal::Int { base, text, suffix }) = &inner.kind {
                        if let Ok(v) = lower_int_lit(*base, text, suffix.as_deref(), true, self.ptr_bits, hint, hint_size) {
                            return Ok(v);
                        }
                    }
                    let e = self.lower_expr(inner, env, hint, hint_size)?;
                    if !matches!(e.ty, Ty::Int { signed: true, .. }) {
                        return Err(format!("unary `-` requires signed integer, found `{}`", e.ty.slime_name()));
                    }
                    let ty = e.ty.clone();
                    Ok(VExpr::new(VExprKind::Unary { op: VUnaryOp::Neg, expr: Box::new(e) }, ty))
                }
                UnaryOp::Not => {
                    let e = self.lower_expr(inner, env, Some(&Ty::Bool), false)?;
                    ensure_bool(&e, "!")?;
                    Ok(VExpr::new(VExprKind::Unary { op: VUnaryOp::Not, expr: Box::new(e) }, Ty::Bool))
                }
                UnaryOp::BitNot => {
                    let e = self.lower_expr(inner, env, hint, hint_size)?;
                    let ty = e.ty.clone();
                    Ok(VExpr::new(VExprKind::Unary { op: VUnaryOp::BitNot, expr: Box::new(e) }, ty))
                }
            },
            ExprKind::Binary { op, lhs, rhs } => self.lower_binary(*op, lhs, rhs, env, hint, hint_size),
            ExprKind::Tuple(elems) => {
                if elems.is_empty() {
                    return Ok(VExpr::new(VExprKind::Lit(Value::Unit), Ty::Unit));
                }
                let mut ves = Vec::new();
                let mut tys = Vec::new();
                for (i, el) in elems.iter().enumerate() {
                    let eh = match hint {
                        Some(Ty::Tuple(ts)) => ts.get(i),
                        _ => None,
                    };
                    let v = self.lower_expr(el, env, eh, false)?;
                    tys.push(v.ty.clone());
                    ves.push(v);
                }
                Ok(VExpr::new(VExprKind::TupleLit(ves), Ty::Tuple(tys)))
            }
            ExprKind::Array(elems) => {
                let eh = match hint {
                    Some(Ty::Slice(t)) => Some(t.as_ref()),
                    _ => None,
                };
                let mut ves = Vec::new();
                let mut ety = eh.cloned();
                for el in elems {
                    let v = self.lower_expr(el, env, ety.as_ref(), false)?;
                    if ety.is_none() {
                        ety = Some(v.ty.clone());
                    }
                    ves.push(v);
                }
                let elem_ty = ety.unwrap_or(Ty::uint(64));
                Ok(VExpr::new(VExprKind::SliceLit(ves), Ty::Slice(Box::new(elem_ty))))
            }
            ExprKind::Field { base, field } => {
                let bv = self.lower_expr(base, env, None, false)?;
                let fty = self.field_type(&bv.ty, &field.name)?;
                Ok(VExpr::new(
                    VExprKind::Field {
                        base: Box::new(bv),
                        name: field.name.clone(),
                    },
                    fty,
                ))
            }
            ExprKind::Index { base, index } => {
                let bv = self.lower_expr(base, env, None, false)?;
                let Ty::Slice(elem_ty) = bv.ty.clone() else {
                    return Err(format!("cannot index `{}`", bv.ty.slime_name()));
                };
                let idx_ty = Ty::uint(self.ptr_bits.bits());
                let iv = self.lower_expr(index, env, Some(&idx_ty), true)?;
                Ok(VExpr::new(
                    VExprKind::Index {
                        base: Box::new(bv),
                        index: Box::new(iv),
                    },
                    *elem_ty,
                ))
            }
            ExprKind::StructLit { path, fields, rest } => {
                if rest.is_some() {
                    return Err("struct spread `..rest` not yet supported in verifier".to_owned());
                }
                let sname = path
                    .segments
                    .last()
                    .ok_or_else(|| "empty struct path".to_owned())?
                    .ident
                    .name
                    .clone();
                let sdef = self
                    .structs
                    .get(&sname)
                    .cloned()
                    .ok_or_else(|| format!("unknown struct `{sname}`"))?;
                let mut seen_fields = BTreeSet::new();
                for sf in fields {
                    if !sdef.fields.iter().any(|(n, _)| n == &sf.name.name) {
                        return Err(format!("unknown field `{}` in `{sname}` literal", sf.name.name));
                    }
                    if !seen_fields.insert(sf.name.name.clone()) {
                        return Err(format!("duplicate field `{}` in `{sname}` literal", sf.name.name));
                    }
                }
                let mut lowered = Vec::new();
                for (fname, fty) in &sdef.fields {
                    let f = fields
                        .iter()
                        .find(|sf| sf.name.name == *fname)
                        .ok_or_else(|| format!("missing field `{fname}` in `{sname}` literal"))?;
                    let fsz = sdef.field_is_size.get(fname).copied().unwrap_or(false);
                    let val_v = match &f.value {
                        Some(ve) => self.lower_expr(ve, env, Some(fty), fsz)?,
                        None => {
                            let (vt, _) = env
                                .get(fname)
                                .cloned()
                                .ok_or_else(|| format!("unknown shorthand field `{fname}`"))?;
                            if vt != *fty {
                                return Err(format!("field `{fname}` type mismatch"));
                            }
                            VExpr::new(VExprKind::Var(fname.clone()), vt)
                        }
                    };
                    lowered.push((fname.clone(), val_v));
                }
                Ok(VExpr::new(
                    VExprKind::StructLit {
                        name: sname.clone(),
                        fields: lowered,
                    },
                    Ty::Struct(sname),
                ))
            }
            ExprKind::Call { callee, args, .. } => self.lower_call(callee, args, env, hint, hint_size),
            ExprKind::MethodCall {
                base, method, args, ..
            } => {
                if method.name == "new" && args.is_empty() {
                    if let ExprKind::Path(p) = &base.kind {
                        if p.segments.len() == 1 && p.segments[0].ident.name == "Vec" {
                            let Some(ht @ Ty::Slice(_)) = hint else {
                                return Err("`Vec.new()` requires an explicit `Vec<T>` type annotation".to_owned());
                            };
                            return Ok(VExpr::new(VExprKind::VecNew, ht.clone()));
                        }
                    }
                }
                self.lower_method_call(base, &method.name, args, env, hint)
            }
            ExprKind::If {
                pattern: None,
                cond,
                then_branch,
                else_branch: Some(else_br),
            } => {
                let cv = self.lower_expr(cond, env, Some(&Ty::Bool), false)?;
                ensure_bool(&cv, "if")?;
                let (ts, tt) = self.lower_block(then_branch, &mut env.clone(), hint, hint_size, false, false)?;
                let then_e = if ts.is_empty() {
                    tt.unwrap_or_else(|| VExpr::new(VExprKind::Lit(Value::Unit), Ty::Unit))
                } else {
                    let ty = tt.as_ref().map(|t| t.ty.clone()).unwrap_or(Ty::Unit);
                    VExpr::new(VExprKind::Block { stmts: ts, tail: tt.map(Box::new) }, ty)
                };
                let else_e = match else_br {
                    ElseBranch::Block(b) => {
                        let (es, et) = self.lower_block(b, &mut env.clone(), Some(&then_e.ty), hint_size, false, false)?;
                        if es.is_empty() {
                            et.unwrap_or_else(|| VExpr::new(VExprKind::Lit(Value::Unit), Ty::Unit))
                        } else {
                            let ty = et.as_ref().map(|t| t.ty.clone()).unwrap_or(Ty::Unit);
                            VExpr::new(VExprKind::Block { stmts: es, tail: et.map(Box::new) }, ty)
                        }
                    }
                    ElseBranch::If(nested) => self.lower_expr(nested, env, Some(&then_e.ty), hint_size)?,
                };
                let res_ty = then_e.ty.clone();
                Ok(VExpr::new(
                    VExprKind::If {
                        cond: Box::new(cv),
                        then_expr: Box::new(then_e),
                        else_expr: Box::new(else_e),
                    },
                    res_ty,
                ))
            }
            ExprKind::Match { scrutinee, arms } => self.lower_match(scrutinee, arms, env, hint, hint_size),
            ExprKind::Block(b) => {
                let (stmts, tail) = self.lower_block(b, &mut env.clone(), hint, hint_size, false, false)?;
                let ty = tail.as_ref().map(|t| t.ty.clone()).unwrap_or(Ty::Unit);
                Ok(VExpr::new(
                    VExprKind::Block {
                        stmts,
                        tail: tail.map(Box::new),
                    },
                    ty,
                ))
            }
            other => Err(format!("unsupported expression `{other:?}` in verifier")),
        }
    }

    fn lower_literal(
        &self,
        lit: &Literal,
        hint: Option<&Ty>,
        hint_size: bool,
    ) -> Result<VExpr, String> {
        match lit {
            Literal::Bool(b) => Ok(VExpr::new(VExprKind::Lit(Value::Bool(*b)), Ty::Bool)),
            Literal::Int { base, text, suffix } => {
                lower_int_lit(*base, text, suffix.as_deref(), false, self.ptr_bits, hint, hint_size)
            }
            other => Err(format!("unsupported literal `{other:?}` in verifier")),
        }
    }

    fn lower_path(
        &self,
        path: &Path,
        env: &BTreeMap<String, (Ty, bool)>,
        hint: Option<&Ty>,
    ) -> Result<VExpr, String> {
        if path.segments.len() == 1 {
            let name = path.segments[0].ident.name.as_str();
            if name == "None" {
                let ty = hint
                    .filter(|t| matches!(t, Ty::Option(_)))
                    .cloned()
                    .ok_or_else(|| "bare `None` requires Option type context".to_owned())?;
                return Ok(VExpr::new(VExprKind::OptionNone, ty));
            }
            if let Some((ty, _)) = env.get(name) {
                return Ok(VExpr::new(VExprKind::Var(name.to_owned()), ty.clone()));
            }
            return Err(format!("unknown identifier `{name}`"));
        }
        if path.segments.len() == 2 {
            let ty_name = &path.segments[0].ident.name;
            let member = &path.segments[1].ident.name;
            if ty_name == "Option" && member == "None" {
                let ty = hint
                    .filter(|t| matches!(t, Ty::Option(_)))
                    .cloned()
                    .ok_or_else(|| "`Option.None` requires Option type context".to_owned())?;
                return Ok(VExpr::new(VExprKind::OptionNone, ty));
            }
            if let Some(edef) = self.enums.get(ty_name) {
                if edef.variants.iter().any(|v| v.name == *member && v.payload.is_empty()) {
                    return Ok(VExpr::new(
                        VExprKind::EnumLit {
                            name: ty_name.clone(),
                            variant: member.clone(),
                            payload: Vec::new(),
                        },
                        Ty::Enum(ty_name.clone()),
                    ));
                }
            }
            // Associated integer constants (`u64::MAX`, etc.).
            if let Some(val) = int_assoc_const(ty_name, member, self.ptr_bits) {
                let ty = match &val {
                    Value::Int { signed, bits, .. } => Ty::Int {
                        signed: *signed,
                        bits: *bits,
                    },
                    _ => unreachable!(),
                };
                return Ok(VExpr::new(VExprKind::Lit(val), ty));
            }
        }
        Err(format!("unsupported path expression in verifier: {}", path_display(path)))
    }

    fn lower_binary(
        &mut self,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        env: &mut BTreeMap<String, (Ty, bool)>,
        hint: Option<&Ty>,
        hint_size: bool,
    ) -> Result<VExpr, String> {
        let vop = match op {
            BinaryOp::Add => VBinOp::Add,
            BinaryOp::Sub => VBinOp::Sub,
            BinaryOp::Mul => VBinOp::Mul,
            BinaryOp::Div => VBinOp::Div,
            BinaryOp::Rem => VBinOp::Rem,
            BinaryOp::BitAnd => VBinOp::BitAnd,
            BinaryOp::BitOr => VBinOp::BitOr,
            BinaryOp::BitXor => VBinOp::BitXor,
            BinaryOp::Shl => VBinOp::Shl,
            BinaryOp::Shr => VBinOp::Shr,
            BinaryOp::Eq => VBinOp::Eq,
            BinaryOp::Ne => VBinOp::Ne,
            BinaryOp::Lt => VBinOp::Lt,
            BinaryOp::Le => VBinOp::Le,
            BinaryOp::Gt => VBinOp::Gt,
            BinaryOp::Ge => VBinOp::Ge,
            BinaryOp::And => VBinOp::And,
            BinaryOp::Or => VBinOp::Or,
        };
        if matches!(vop, VBinOp::And | VBinOp::Or) {
            let lv = self.lower_expr(lhs, env, Some(&Ty::Bool), false)?;
            let rv = self.lower_expr(rhs, env, Some(&Ty::Bool), false)?;
            ensure_bool(&lv, op.as_str())?;
            ensure_bool(&rv, op.as_str())?;
            return Ok(VExpr::new(
                VExprKind::Binary {
                    op: vop,
                    lhs: Box::new(lv),
                    rhs: Box::new(rv),
                },
                Ty::Bool,
            ));
        }
        let is_cmp = matches!(
            vop,
            VBinOp::Eq | VBinOp::Ne | VBinOp::Lt | VBinOp::Le | VBinOp::Gt | VBinOp::Ge
        );
        let operand_hint = if is_cmp { None } else { hint };
        let lv = self.lower_expr(lhs, env, operand_hint, !is_cmp && hint_size).or_else(|_| {
            self.lower_expr(lhs, env, None, false)
        });
        let rv_try = self.lower_expr(rhs, env, operand_hint, !is_cmp && hint_size);
        let (lv, rv) = match (lv, rv_try) {
            (Ok(l), Ok(r)) => {
                // Re-lower untyped literals if needed so both sides share exact type.
                if is_cmp && l.ty != r.ty {
                    if let Ok(r2) = self.lower_expr(rhs, env, Some(&l.ty), expr_is_size(lhs, env)) {
                        (l, r2)
                    } else if let Ok(l2) = self.lower_expr(lhs, env, Some(&r.ty), expr_is_size(rhs, env)) {
                        (l2, r)
                    } else {
                        (l, r)
                    }
                } else {
                    (l, r)
                }
            }
            (Ok(l), Err(_)) => {
                let r = self.lower_expr(rhs, env, Some(&l.ty), expr_is_size(lhs, env))?;
                (l, r)
            }
            (Err(e), Ok(r)) => {
                let l = self.lower_expr(lhs, env, Some(&r.ty), expr_is_size(rhs, env)).map_err(|_| e)?;
                (l, r)
            }
            (Err(e), Err(_)) => return Err(e),
        };
        if matches!(vop, VBinOp::Shl | VBinOp::Shr) {
            if !matches!(lv.ty, Ty::Int { .. }) || !matches!(rv.ty, Ty::Int { .. }) {
                return Err("shift operands must be integers".to_owned());
            }
            let out_ty = lv.ty.clone();
            return Ok(VExpr::new(
                VExprKind::Binary {
                    op: vop,
                    lhs: Box::new(lv),
                    rhs: Box::new(rv),
                },
                out_ty,
            ));
        }
        if lv.ty != rv.ty {
            return Err(format!(
                "type mismatch for `{}`: `{}` vs `{}`",
                op.as_str(),
                lv.ty.slime_name(),
                rv.ty.slime_name()
            ));
        }
        let out_ty = if is_cmp { Ty::Bool } else { lv.ty.clone() };
        Ok(VExpr::new(
            VExprKind::Binary {
                op: vop,
                lhs: Box::new(lv),
                rhs: Box::new(rv),
            },
            out_ty,
        ))
    }

    fn lower_call(
        &mut self,
        callee: &Expr,
        args: &[slime_syntax::ast::CallArg],
        env: &mut BTreeMap<String, (Ty, bool)>,
        hint: Option<&Ty>,
        _hint_size: bool,
    ) -> Result<VExpr, String> {
        let ExprKind::Path(path) = &callee.kind else {
            return Err("indirect/closure calls are unsupported in verifier".to_owned());
        };
        let name = path_display(path);
        match name.as_str() {
            "Some" => {
                if args.len() != 1 {
                    return Err("Some expects 1 argument".to_owned());
                }
                let inner_hint = match hint {
                    Some(Ty::Option(t)) => Some(t.as_ref()),
                    _ => None,
                };
                let v = self.lower_expr(&args[0].value, env, inner_hint, false)?;
                let ty = Ty::Option(Box::new(v.ty.clone()));
                return Ok(VExpr::new(VExprKind::OptionSome(Box::new(v)), ty));
            }
            "Ok" => {
                if args.len() != 1 {
                    return Err("Ok expects 1 argument".to_owned());
                }
                let (ok_hint, err_ty) = match hint {
                    Some(Ty::Result(ok, err)) => (Some(ok.as_ref()), (**err).clone()),
                    _ => return Err("Ok(...) requires Result return type context".to_owned()),
                };
                let v = self.lower_expr(&args[0].value, env, ok_hint, false)?;
                let ty = Ty::Result(Box::new(v.ty.clone()), Box::new(err_ty));
                return Ok(VExpr::new(VExprKind::ResultOk(Box::new(v)), ty));
            }
            "Err" => {
                if args.len() != 1 {
                    return Err("Err expects 1 argument".to_owned());
                }
                let (ok_ty, err_hint) = match hint {
                    Some(Ty::Result(ok, err)) => ((**ok).clone(), Some(err.as_ref())),
                    _ => return Err("Err(...) requires Result return type context".to_owned()),
                };
                let v = self.lower_expr(&args[0].value, env, err_hint, false)?;
                let ty = Ty::Result(Box::new(ok_ty), Box::new(v.ty.clone()));
                return Ok(VExpr::new(VExprKind::ResultErr(Box::new(v)), ty));
            }
            "old" => {
                if !self.in_ensures && !self.in_loop_inv {
                    return Err("`old(...)` is only allowed inside `ensures` or loop `invariant`".to_owned());
                }
                if args.len() != 1 {
                    return Err("`old` expects 1 argument".to_owned());
                }
                let v = self.lower_expr(&args[0].value, env, hint, false)?;
                let ty = v.ty.clone();
                return Ok(VExpr::new(VExprKind::Old(Box::new(v)), ty));
            }
            "probe_dist0" => {
                if args.len() != 3 {
                    return Err("`probe_dist0(slots, pos, target)` expects 3 arguments".to_owned());
                }
                let slots = self.lower_expr(&args[0].value, env, None, false)?;
                let ok_elem = matches!(
                    &slots.ty,
                    Ty::Slice(elem)
                        if matches!(elem.as_ref(), Ty::Int { signed: false, bits: 32 })
                            || matches!(elem.as_ref(), Ty::Tuple(ts) if matches!(ts.first(), Some(Ty::Int { signed: false, bits: 32 })))
                );
                if !ok_elem {
                    return Err("`probe_dist0` requires a slice of `u32` or tuples starting with `u32`".to_owned());
                }
                let idx_ty = Ty::uint(self.ptr_bits.bits());
                let pos = self.lower_expr(&args[1].value, env, Some(&idx_ty), true)?;
                let target = self.lower_expr(&args[2].value, env, Some(&Ty::uint(32)), false)?;
                return Ok(VExpr::new(
                    VExprKind::ProbeDist0 {
                        slots: Box::new(slots),
                        pos: Box::new(pos),
                        target: Box::new(target),
                    },
                    idx_ty,
                ));
            }
            "implies" => {
                if args.len() != 2 {
                    return Err("`implies` expects 2 arguments".to_owned());
                }
                let a = self.lower_expr(&args[0].value, env, Some(&Ty::Bool), false)?;
                let b = self.lower_expr(&args[1].value, env, Some(&Ty::Bool), false)?;
                ensure_bool(&a, "implies")?;
                ensure_bool(&b, "implies")?;
                return Ok(VExpr::new(
                    VExprKind::Binary {
                        op: VBinOp::Implies,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                    },
                    Ty::Bool,
                ));
            }
            "sorted" => {
                if args.len() != 1 {
                    return Err("`sorted` expects 1 slice argument".to_owned());
                }
                let s = self.lower_expr(&args[0].value, env, None, false)?;
                if !matches!(s.ty, Ty::Slice(_)) {
                    return Err("`sorted` requires a slice argument".to_owned());
                }
                return Ok(VExpr::new(VExprKind::Sorted(Box::new(s)), Ty::Bool));
            }
            "all_digits" => {
                if args.len() != 3 {
                    return Err("`all_digits(bytes, start, end)` expects 3 arguments".to_owned());
                }
                let b = self.lower_expr(&args[0].value, env, None, false)?;
                let idx_ty = Ty::uint(self.ptr_bits.bits());
                let st = self.lower_expr(&args[1].value, env, Some(&idx_ty), true)?;
                let en = self.lower_expr(&args[2].value, env, Some(&idx_ty), true)?;
                return Ok(VExpr::new(
                    VExprKind::AllDigits {
                        bytes: Box::new(b),
                        start: Box::new(st),
                        end: Box::new(en),
                    },
                    Ty::Bool,
                ));
            }
            "dec_fits_u64" => {
                if args.len() != 3 {
                    return Err("`dec_fits_u64(bytes, start, end)` expects 3 arguments".to_owned());
                }
                let b = self.lower_expr(&args[0].value, env, None, false)?;
                let idx_ty = Ty::uint(self.ptr_bits.bits());
                let st = self.lower_expr(&args[1].value, env, Some(&idx_ty), true)?;
                let en = self.lower_expr(&args[2].value, env, Some(&idx_ty), true)?;
                return Ok(VExpr::new(
                    VExprKind::DecFitsU64 {
                        bytes: Box::new(b),
                        start: Box::new(st),
                        end: Box::new(en),
                    },
                    Ty::Bool,
                ));
            }
            "dec_eq" => {
                if args.len() != 4 {
                    return Err("`dec_eq(bytes, start, end, target)` expects 4 arguments".to_owned());
                }
                let b = self.lower_expr(&args[0].value, env, None, false)?;
                let idx_ty = Ty::uint(self.ptr_bits.bits());
                let st = self.lower_expr(&args[1].value, env, Some(&idx_ty), true)?;
                let en = self.lower_expr(&args[2].value, env, Some(&idx_ty), true)?;
                let tgt = self.lower_expr(&args[3].value, env, Some(&Ty::uint(64)), false)?;
                return Ok(VExpr::new(
                    VExprKind::DecEq {
                        bytes: Box::new(b),
                        start: Box::new(st),
                        end: Box::new(en),
                        target: Box::new(tgt),
                    },
                    Ty::Bool,
                ));
            }
            "dec_le" | "dec_lt" | "dec_ge" | "dec_gt" => {
                if args.len() != 4 {
                    return Err(format!("`{name}(bytes, start, end, target)` expects 4 arguments"));
                }
                let b = self.lower_expr(&args[0].value, env, None, false)?;
                let idx_ty = Ty::uint(self.ptr_bits.bits());
                let st = self.lower_expr(&args[1].value, env, Some(&idx_ty), true)?;
                let en = self.lower_expr(&args[2].value, env, Some(&idx_ty), true)?;
                let tgt = self.lower_expr(&args[3].value, env, Some(&Ty::uint(64)), false)?;
                let op = match name.as_str() {
                    "dec_le" => VBinOp::Le,
                    "dec_lt" => VBinOp::Lt,
                    "dec_ge" => VBinOp::Ge,
                    _ => VBinOp::Gt,
                };
                return Ok(VExpr::new(
                    VExprKind::DecCmp {
                        op,
                        bytes: Box::new(b),
                        start: Box::new(st),
                        end: Box::new(en),
                        target: Box::new(tgt),
                    },
                    Ty::Bool,
                ));
            }
            "forall" | "exists" => {
                if args.len() != 4 {
                    return Err(format!("`{name}(var, lo, hi, body)` expects 4 arguments"));
                }
                let ExprKind::Path(vp) = &args[0].value.kind else {
                    return Err(format!("first arg to `{name}` must be an identifier"));
                };
                let var = vp.segments[0].ident.name.clone();
                let idx_ty = Ty::uint(self.ptr_bits.bits());
                let lo = self.lower_expr(&args[1].value, env, Some(&idx_ty), true)?;
                let hi = self.lower_expr(&args[2].value, env, Some(&idx_ty), true)?;
                let mut qenv = env.clone();
                qenv.insert(var.clone(), (idx_ty, true));
                let body = self.lower_expr(&args[3].value, &mut qenv, Some(&Ty::Bool), false)?;
                ensure_bool(&body, &name)?;
                let kind = if name == "forall" {
                    VExprKind::Forall {
                        var,
                        lo: Box::new(lo),
                        hi: Box::new(hi),
                        body: Box::new(body),
                    }
                } else {
                    VExprKind::Exists {
                        var,
                        lo: Box::new(lo),
                        hi: Box::new(hi),
                        body: Box::new(body),
                    }
                };
                return Ok(VExpr::new(kind, Ty::Bool));
            }
            _ => {}
        }

        // Enum variant constructor `Enum.Variant(...)`
        if path.segments.len() == 2 {
            let ename = &path.segments[0].ident.name;
            let vname = &path.segments[1].ident.name;
            if let Some(edef) = self.enums.get(ename).cloned() {
                if let Some(vdef) = edef.variants.iter().find(|v| v.name == *vname) {
                    if args.len() != vdef.payload.len() {
                        return Err(format!("variant `{ename}.{vname}` arity mismatch"));
                    }
                    let mut payload = Vec::new();
                    for (a, pty) in args.iter().zip(&vdef.payload) {
                        payload.push(self.lower_expr(&a.value, env, Some(pty), false)?);
                    }
                    return Ok(VExpr::new(
                        VExprKind::EnumLit {
                            name: ename.clone(),
                            variant: vname.clone(),
                            payload,
                        },
                        Ty::Enum(ename.clone()),
                    ));
                }
            }
        }

        // Module helper function call.
        let lookup = name.replace('.', "::");
        let (fn_key, fn_item, sty) = if let Some((fi, s)) = self.raw_fns.get(&lookup) {
            (lookup, fi.clone(), s.clone())
        } else if let Some((fi, s)) = self.raw_fns.get(&name) {
            (name.clone(), fi.clone(), s.clone())
        } else {
            return Err(format!("unsupported call `{name}` in verifier"));
        };
        let _ = sty;
        let ret_ty = match &fn_item.ret {
            Some(rt) => self.resolve_type(rt)?.0,
            None => Ty::Unit,
        };
        if args.len() != fn_item.params.len() {
            return Err(format!("call `{fn_key}` argument count mismatch"));
        }
        let mut lowered_args = Vec::new();
        for (a, p) in args.iter().zip(&fn_item.params) {
            let (pty, psz) = match &p.ty {
                Some(t) => self.resolve_type(t)?,
                None => return Err(format!("helper `{fn_key}` param missing type")),
            };
            lowered_args.push(self.lower_expr(&a.value, env, Some(&pty), psz)?);
        }
        Ok(VExpr::new(
            VExprKind::Call {
                name: fn_key,
                args: lowered_args,
            },
            ret_ty,
        ))
    }

    fn lower_method_call(
        &mut self,
        base: &Expr,
        method: &str,
        args: &[slime_syntax::ast::CallArg],
        env: &mut BTreeMap<String, (Ty, bool)>,
        _hint: Option<&Ty>,
    ) -> Result<VExpr, String> {
        let bv = self.lower_expr(base, env, None, false)?;
        let idx_ty = Ty::uint(self.ptr_bits.bits());
        match method {
            "len" if args.is_empty() => Ok(VExpr::new(VExprKind::Len(Box::new(bv)), idx_ty)),
            "is_empty" if args.is_empty() => Ok(VExpr::new(VExprKind::IsEmpty(Box::new(bv)), Ty::Bool)),
            "sum" if args.is_empty() => {
                let Ty::Slice(elem) = &bv.ty else {
                    return Err("`.sum()` requires a slice/Vec".to_owned());
                };
                Ok(VExpr::new(VExprKind::Sum(Box::new(bv.clone())), (**elem).clone()))
            }
            "is_some" if args.is_empty() => Ok(VExpr::new(VExprKind::IsSome(Box::new(bv)), Ty::Bool)),
            "is_none" if args.is_empty() => Ok(VExpr::new(VExprKind::IsNone(Box::new(bv)), Ty::Bool)),
            "is_ok" if args.is_empty() => Ok(VExpr::new(VExprKind::IsOk(Box::new(bv)), Ty::Bool)),
            "is_err" if args.is_empty() => Ok(VExpr::new(VExprKind::IsErr(Box::new(bv)), Ty::Bool)),
            "unwrap" if args.is_empty() => {
                let out_ty = match &bv.ty {
                    Ty::Option(t) => (**t).clone(),
                    Ty::Result(ok, _) => (**ok).clone(),
                    other => return Err(format!("cannot call `.unwrap()` on `{}`", other.slime_name())),
                };
                Ok(VExpr::new(VExprKind::Unwrap(Box::new(bv)), out_ty))
            }
            "to_u8" | "to_u16" | "to_u32" | "to_u64" | "to_usize" | "to_i8" | "to_i16"
            | "to_i32" | "to_i64" | "to_isize"
                if args.is_empty() =>
            {
                let (to_ty, to_is_size) = match method {
                    "to_u8" => (Ty::uint(8), false),
                    "to_u16" => (Ty::uint(16), false),
                    "to_u32" => (Ty::uint(32), false),
                    "to_u64" => (Ty::uint(64), false),
                    "to_usize" => (Ty::uint(self.ptr_bits.bits()), true),
                    "to_i8" => (Ty::sint(8), false),
                    "to_i16" => (Ty::sint(16), false),
                    "to_i32" => (Ty::sint(32), false),
                    "to_i64" => (Ty::sint(64), false),
                    _ => (Ty::sint(self.ptr_bits.bits()), true),
                };
                Ok(VExpr::new(
                    VExprKind::Cast {
                        expr: Box::new(bv),
                        to_ty: to_ty.clone(),
                        to_is_size,
                    },
                    to_ty,
                ))
            }
            "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "saturating_add"
            | "saturating_sub"
                if args.len() == 1 =>
            {
                let op = match method {
                    "wrapping_add" => VBinOp::WrappingAdd,
                    "wrapping_sub" => VBinOp::WrappingSub,
                    "wrapping_mul" => VBinOp::WrappingMul,
                    "saturating_add" => VBinOp::SaturatingAdd,
                    _ => VBinOp::SaturatingSub,
                };
                let rhs = self.lower_expr(&args[0].value, env, Some(&bv.ty), false)?;
                if rhs.ty != bv.ty {
                    return Err(format!(
                        "method `{method}` type mismatch: expected `{}`, got `{}`",
                        bv.ty.slime_name(),
                        rhs.ty.slime_name()
                    ));
                }
                let ty = bv.ty.clone();
                Ok(VExpr::new(
                    VExprKind::Binary {
                        op,
                        lhs: Box::new(bv),
                        rhs: Box::new(rhs),
                    },
                    ty,
                ))
            }
            other => {
                if let Ty::Struct(sname) = &bv.ty {
                    let key = format!("{sname}::{other}");
                    if let Some((fn_item, _)) = self.raw_fns.get(&key).cloned() {
                        if args.len() + 1 != fn_item.params.len() {
                            return Err(format!("method `{key}` arity mismatch"));
                        }
                        let mut lowered_args = vec![bv];
                        for (a, p) in args.iter().zip(fn_item.params.iter().skip(1)) {
                            let (pty, psz) = match &p.ty {
                                Some(t) => self.resolve_type(t)?,
                                None => return Err(format!("method `{key}` param missing type")),
                            };
                            lowered_args.push(self.lower_expr(&a.value, env, Some(&pty), psz)?);
                        }
                        let ret_ty = match &fn_item.ret {
                            Some(rt) => self.resolve_type(rt)?.0,
                            None => Ty::Unit,
                        };
                        return Ok(VExpr::new(
                            VExprKind::Call {
                                name: key,
                                args: lowered_args,
                            },
                            ret_ty,
                        ));
                    }
                }
                Err(format!("unsupported method `.{other}(...)` in verifier"))
            }
        }
    }

    fn lower_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        env: &mut BTreeMap<String, (Ty, bool)>,
        hint: Option<&Ty>,
        hint_size: bool,
    ) -> Result<VExpr, String> {
        let sv = self.lower_expr(scrutinee, env, None, false)?;
        let mut lowered_arms = Vec::new();
        let mut out_ty = hint.cloned();
        for arm in arms {
            let mut aenv = env.clone();
            let pat = self.lower_pattern(&arm.pattern, &sv.ty, &mut aenv)?;
            let guard = match &arm.guard {
                Some(g) => Some(self.lower_expr(g, &mut aenv, Some(&Ty::Bool), false)?),
                None => None,
            };
            let body = self.lower_expr(&arm.body, &mut aenv, out_ty.as_ref(), hint_size)?;
            if out_ty.is_none() {
                out_ty = Some(body.ty.clone());
            }
            lowered_arms.push(VMatchArm {
                pattern: pat,
                guard,
                body,
            });
        }
        Ok(VExpr::new(
            VExprKind::Match {
                scrutinee: Box::new(sv),
                arms: lowered_arms,
            },
            out_ty.unwrap_or(Ty::Unit),
        ))
    }

    fn lower_pattern(
        &self,
        pat: &slime_syntax::ast::Pattern,
        scrut_ty: &Ty,
        env: &mut BTreeMap<String, (Ty, bool)>,
    ) -> Result<VPattern, String> {
        match &pat.kind {
            PatternKind::Wildcard => Ok(VPattern::Wildcard),
            PatternKind::Ident { name, .. } => {
                if name.name == "None" && matches!(scrut_ty, Ty::Option(_)) {
                    return Ok(VPattern::OptionNone);
                }
                env.insert(name.name.clone(), (scrut_ty.clone(), false));
                Ok(VPattern::Bind(name.name.clone()))
            }
            PatternKind::Literal { lit, negated } => {
                let v = lower_int_or_bool_lit(lit, *negated, self.ptr_bits, Some(scrut_ty))?;
                Ok(VPattern::Lit(v))
            }
            PatternKind::Path(p) => {
                let s = path_display(p);
                if s == "None" || s == "Option.None" {
                    return Ok(VPattern::OptionNone);
                }
                if let Ty::Enum(ename) = scrut_ty {
                    let vname = p.segments.last().map(|seg| seg.ident.name.clone()).unwrap_or_default();
                    return Ok(VPattern::Enum {
                        enum_name: ename.clone(),
                        variant: vname,
                        payload: Vec::new(),
                    });
                }
                Err(format!("unsupported path pattern `{s}`"))
            }
            PatternKind::EnumShorthand { name, payload } => {
                let vname = name.name.as_str();
                match scrut_ty {
                    Ty::Option(it) if vname == "None" => Ok(VPattern::OptionNone),
                    Ty::Option(it) if vname == "Some" => {
                        let slime_syntax::ast::EnumPatPayload::Tuple(ps) = payload else {
                            return Err(".Some expects tuple payload".to_owned());
                        };
                        if ps.len() != 1 {
                            return Err(".Some expects 1 element".to_owned());
                        }
                        Ok(VPattern::OptionSome(Box::new(
                            self.lower_pattern(&ps[0], it, env)?,
                        )))
                    }
                    Ty::Result(ok, _) if vname == "Ok" => {
                        let slime_syntax::ast::EnumPatPayload::Tuple(ps) = payload else {
                            return Err(".Ok expects tuple payload".to_owned());
                        };
                        Ok(VPattern::ResultOk(Box::new(
                            self.lower_pattern(&ps[0], ok, env)?,
                        )))
                    }
                    Ty::Result(_, err) if vname == "Err" => {
                        let slime_syntax::ast::EnumPatPayload::Tuple(ps) = payload else {
                            return Err(".Err expects tuple payload".to_owned());
                        };
                        Ok(VPattern::ResultErr(Box::new(
                            self.lower_pattern(&ps[0], err, env)?,
                        )))
                    }
                    Ty::Enum(ename) => {
                        let edef = self
                            .enums
                            .get(ename)
                            .ok_or_else(|| format!("unknown enum `{ename}`"))?;
                        let vdef = edef
                            .variants
                            .iter()
                            .find(|v| v.name == vname)
                            .ok_or_else(|| format!("unknown variant `.{vname}` on `{ename}`"))?;
                        let ps = match payload {
                            slime_syntax::ast::EnumPatPayload::Unit => Vec::new(),
                            slime_syntax::ast::EnumPatPayload::Tuple(ts) => {
                                if ts.len() != vdef.payload.len() {
                                    return Err("enum pattern payload arity mismatch".to_owned());
                                }
                                ts.iter()
                                    .zip(&vdef.payload)
                                    .map(|(p, t)| self.lower_pattern(p, t, env))
                                    .collect::<Result<Vec<_>, _>>()?
                            }
                            _ => return Err("unsupported struct-enum pattern".to_owned()),
                        };
                        Ok(VPattern::Enum {
                            enum_name: ename.clone(),
                            variant: vname.to_owned(),
                            payload: ps,
                        })
                    }
                    _ => Err(format!("unsupported shorthand pattern `.{vname}` on `{}`", scrut_ty.slime_name())),
                }
            }
            PatternKind::TupleStruct { path, fields } => {
                let name = path.segments.last().map(|s| s.ident.name.as_str()).unwrap_or("");
                match (scrut_ty, name) {
                    (Ty::Option(it), "Some") if fields.len() == 1 => {
                        Ok(VPattern::OptionSome(Box::new(
                            self.lower_pattern(&fields[0], it, env)?,
                        )))
                    }
                    (Ty::Result(ok, _), "Ok") if fields.len() == 1 => {
                        Ok(VPattern::ResultOk(Box::new(
                            self.lower_pattern(&fields[0], ok, env)?,
                        )))
                    }
                    (Ty::Result(_, err), "Err") if fields.len() == 1 => {
                        Ok(VPattern::ResultErr(Box::new(
                            self.lower_pattern(&fields[0], err, env)?,
                        )))
                    }
                    _ => Err(format!("unsupported tuple-struct pattern `{name}`")),
                }
            }
            PatternKind::Tuple(ps) => {
                let Ty::Tuple(ts) = scrut_ty else {
                    return Err("tuple pattern on non-tuple".to_owned());
                };
                if ps.len() != ts.len() {
                    return Err("tuple pattern arity mismatch".to_owned());
                }
                let out = ps
                    .iter()
                    .zip(ts)
                    .map(|(p, t)| self.lower_pattern(p, t, env))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(VPattern::Tuple(out))
            }
            other => Err(format!("unsupported match pattern `{other:?}`")),
        }
    }
}

fn type_expr_is_vec(ty: &TypeExpr) -> bool {
    match &ty.kind {
        TypeKind::Attributed { inner, .. } => type_expr_is_vec(inner),
        TypeKind::Path(path) => path
            .segments
            .last()
            .is_some_and(|s| s.ident.name == "Vec"),
        _ => false,
    }
}

fn ensure_bool(e: &VExpr, ctx: &str) -> Result<(), String> {
    if e.ty == Ty::Bool {
        Ok(())
    } else {
        Err(format!(
            "`{ctx}` condition must be `bool`, found `{}`",
            e.ty.slime_name()
        ))
    }
}

fn expr_is_size(expr: &Expr, env: &BTreeMap<String, (Ty, bool)>) -> bool {
    match &expr.kind {
        ExprKind::Literal(Literal::Int { suffix: Some(s), .. }) => {
            s == "usize" || s == "isize"
        }
        ExprKind::Path(p) if p.segments.len() == 1 => {
            env.get(&p.segments[0].ident.name).is_some_and(|(_, sz)| *sz)
        }
        ExprKind::MethodCall { method, .. } => {
            method.name == "len" || method.name == "to_usize" || method.name == "to_isize"
        }
        _ => false,
    }
}

fn path_display(path: &Path) -> String {
    path.segments
        .iter()
        .map(|s| s.ident.name.as_str())
        .collect::<Vec<_>>()
        .join(".")
}

fn parse_int_suffix(suffix: Option<&str>, ptr_bits: PointerBits, hint: Option<&Ty>, hint_size: bool) -> (bool, u16, bool) {
    match suffix {
        Some("u8") => (false, 8, false),
        Some("u16") => (false, 16, false),
        Some("u32") => (false, 32, false),
        Some("u64") => (false, 64, false),
        Some("usize") => (false, ptr_bits.bits(), true),
        Some("i8") => (true, 8, false),
        Some("i16") => (true, 16, false),
        Some("i32") => (true, 32, false),
        Some("i64") => (true, 64, false),
        Some("isize") => (true, ptr_bits.bits(), true),
        _ => match hint {
            Some(Ty::Int { signed, bits }) => (*signed, *bits, hint_size),
            _ => (true, 32, false),
        },
    }
}

fn lower_int_lit(
    base: slime_syntax::token::IntBase,
    text: &str,
    suffix: Option<&str>,
    negated: bool,
    ptr_bits: PointerBits,
    hint: Option<&Ty>,
    hint_size: bool,
) -> Result<VExpr, String> {
    let cleaned = text.replace('_', "");
    let raw = u128::from_str_radix(&cleaned, base.radix())
        .map_err(|_| format!("invalid integer literal `{text}`"))?;
    let (signed, bits, is_size) = parse_int_suffix(suffix, ptr_bits, hint, hint_size);
    let val = if negated {
        if raw > i128::MAX as u128 {
            return Err(format!("integer literal `-{text}` out of range"));
        }
        -(raw as i128)
    } else {
        i128::try_from(raw).map_err(|_| format!("integer literal `{text}` out of range"))?
    };
    let v = Value::int(signed, bits, val, is_size)
        .ok_or_else(|| format!("literal `{val}` does not fit in {}{bits}", if signed { "i" } else { "u" }))?;
    Ok(VExpr::new(
        VExprKind::Lit(v),
        Ty::Int { signed, bits },
    ))
}

fn lower_int_or_bool_lit(
    lit: &Literal,
    negated: bool,
    ptr_bits: PointerBits,
    hint: Option<&Ty>,
) -> Result<Value, String> {
    match lit {
        Literal::Bool(b) if !negated => Ok(Value::Bool(*b)),
        Literal::Int { base, text, suffix } => {
            let e = lower_int_lit(*base, text, suffix.as_deref(), negated, ptr_bits, hint, false)?;
            match e.kind {
                VExprKind::Lit(v) => Ok(v),
                _ => unreachable!(),
            }
        }
        other => Err(format!("unsupported pattern literal `{other:?}`")),
    }
}

fn int_assoc_const(ty_name: &str, member: &str, ptr_bits: PointerBits) -> Option<Value> {
    let (signed, bits, is_size) = match ty_name {
        "u8" => (false, 8, false),
        "u16" => (false, 16, false),
        "u32" => (false, 32, false),
        "u64" => (false, 64, false),
        "usize" => (false, ptr_bits.bits(), true),
        "i8" => (true, 8, false),
        "i16" => (true, 16, false),
        "i32" => (true, 32, false),
        "i64" => (true, 64, false),
        "isize" => (true, ptr_bits.bits(), true),
        _ => return None,
    };
    let ty = Ty::Int { signed, bits };
    let val = match member {
        "MIN" => ty.int_min()?,
        "MAX" => ty.int_max()?,
        _ => return None,
    };
    Value::int(signed, bits, val, is_size)
}

fn collect_calls_in_fn(f: &VFunction, out: &mut Vec<String>) {
    for r in &f.contract.requires {
        collect_calls_in_expr(r, out);
    }
    for e in &f.contract.ensures {
        collect_calls_in_expr(e, out);
    }
    for s in &f.body {
        collect_calls_in_stmt(s, out);
    }
    if let Some(t) = &f.tail {
        collect_calls_in_expr(t, out);
    }
}

fn collect_calls_in_stmt(s: &VStmt, out: &mut Vec<String>) {
    match s {
        VStmt::Let { init, .. } => collect_calls_in_expr(init, out),
        VStmt::Assign { target, value } => {
            collect_calls_in_target(target, out);
            collect_calls_in_expr(value, out);
        }
        VStmt::If {
            cond,
            then_body,
            else_body,
        } => {
            collect_calls_in_expr(cond, out);
            for x in then_body {
                collect_calls_in_stmt(x, out);
            }
            for x in else_body {
                collect_calls_in_stmt(x, out);
            }
        }
        VStmt::While {
            cond,
            invariants,
            decreases,
            body,
        } => {
            collect_calls_in_expr(cond, out);
            for inv in invariants {
                collect_calls_in_expr(inv, out);
            }
            if let Some(d) = decreases {
                collect_calls_in_expr(d, out);
            }
            for x in body {
                collect_calls_in_stmt(x, out);
            }
        }
        VStmt::ForRange {
            start,
            end,
            invariants,
            decreases,
            body,
            ..
        } => {
            collect_calls_in_expr(start, out);
            collect_calls_in_expr(end, out);
            for inv in invariants {
                collect_calls_in_expr(inv, out);
            }
            if let Some(d) = decreases {
                collect_calls_in_expr(d, out);
            }
            for x in body {
                collect_calls_in_stmt(x, out);
            }
        }
        VStmt::Return(Some(e)) | VStmt::Assert(e) | VStmt::Expr(e) => collect_calls_in_expr(e, out),
        VStmt::Return(None) | VStmt::Break | VStmt::Continue => {}
    }
}

fn collect_calls_in_target(t: &AssignTarget, out: &mut Vec<String>) {
    match t {
        AssignTarget::Var(_) => {}
        AssignTarget::Field { base, .. } => collect_calls_in_target(base, out),
        AssignTarget::Index { base, index } => {
            collect_calls_in_target(base, out);
            collect_calls_in_expr(index, out);
        }
    }
}

fn collect_calls_in_expr(e: &VExpr, out: &mut Vec<String>) {
    match &e.kind {
        VExprKind::Call { name, args } => {
            out.push(name.clone());
            for a in args {
                collect_calls_in_expr(a, out);
            }
        }
        VExprKind::Binary { lhs, rhs, .. } => {
            collect_calls_in_expr(lhs, out);
            collect_calls_in_expr(rhs, out);
        }
        VExprKind::Unary { expr, .. }
        | VExprKind::Old(expr)
        | VExprKind::Cast { expr, .. }
        | VExprKind::Field { base: expr, .. }
        | VExprKind::Len(expr)
        | VExprKind::IsEmpty(expr)
        | VExprKind::Sum(expr)
        | VExprKind::OptionSome(expr)
        | VExprKind::ResultOk(expr)
        | VExprKind::ResultErr(expr)
        | VExprKind::IsSome(expr)
        | VExprKind::IsNone(expr)
        | VExprKind::IsOk(expr)
        | VExprKind::IsErr(expr)
        | VExprKind::Unwrap(expr)
        | VExprKind::Sorted(expr) => collect_calls_in_expr(expr, out),
        VExprKind::FieldSet { base, value, .. } => {
            collect_calls_in_expr(base, out);
            collect_calls_in_expr(value, out);
        }
        VExprKind::Index { base, index } => {
            collect_calls_in_expr(base, out);
            collect_calls_in_expr(index, out);
        }
        VExprKind::IndexSet { base, index, value } => {
            collect_calls_in_expr(base, out);
            collect_calls_in_expr(index, out);
            collect_calls_in_expr(value, out);
        }
        VExprKind::VecPush { base, value } => {
            collect_calls_in_expr(base, out);
            collect_calls_in_expr(value, out);
        }
        VExprKind::ProbeDist0 { slots, pos, target } => {
            collect_calls_in_expr(slots, out);
            collect_calls_in_expr(pos, out);
            collect_calls_in_expr(target, out);
        }
        VExprKind::StructLit { fields, .. } => {
            for (_, v) in fields {
                collect_calls_in_expr(v, out);
            }
        }
        VExprKind::TupleLit(es)
        | VExprKind::SliceLit(es)
        | VExprKind::EnumLit { payload: es, .. } => {
            for x in es {
                collect_calls_in_expr(x, out);
            }
        }
        VExprKind::If {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_calls_in_expr(cond, out);
            collect_calls_in_expr(then_expr, out);
            collect_calls_in_expr(else_expr, out);
        }
        VExprKind::Match { scrutinee, arms } => {
            collect_calls_in_expr(scrutinee, out);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_calls_in_expr(g, out);
                }
                collect_calls_in_expr(&a.body, out);
            }
        }
        VExprKind::Forall { lo, hi, body, .. } | VExprKind::Exists { lo, hi, body, .. } => {
            collect_calls_in_expr(lo, out);
            collect_calls_in_expr(hi, out);
            collect_calls_in_expr(body, out);
        }
        VExprKind::AllDigits { bytes, start, end }
        | VExprKind::DecFitsU64 { bytes, start, end } => {
            collect_calls_in_expr(bytes, out);
            collect_calls_in_expr(start, out);
            collect_calls_in_expr(end, out);
        }
        VExprKind::DecEq {
            bytes,
            start,
            end,
            target,
        }
        | VExprKind::DecCmp {
            bytes,
            start,
            end,
            target,
            ..
        } => {
            collect_calls_in_expr(bytes, out);
            collect_calls_in_expr(start, out);
            collect_calls_in_expr(end, out);
            collect_calls_in_expr(target, out);
        }
        VExprKind::Block { stmts, tail } => {
            for s in stmts {
                collect_calls_in_stmt(s, out);
            }
            if let Some(t) = tail {
                collect_calls_in_expr(t, out);
            }
        }
        VExprKind::Lit(_) | VExprKind::Var(_) | VExprKind::OptionNone | VExprKind::VecNew => {}
    }
}
