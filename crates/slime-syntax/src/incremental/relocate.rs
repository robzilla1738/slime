//! Shift syntax in the untouched suffix without cloning its strings and trees.
//! Destructure every node exhaustively so new syntax requires an explicit
//! decision about which of its children contain source locations.

use slime_diagnostics::Span;

use crate::ast::*;
use crate::forms::contracts::ContractClause;

pub(crate) trait Relocate {
    fn shift(&mut self, delta: i64);
}

pub(crate) fn shift_expr(expr: &mut Expr, delta: i64) {
    expr.shift(delta);
}

impl Relocate for Span {
    fn shift(&mut self, delta: i64) {
        if *self != Span::DUMMY {
            self.start = (i64::from(self.start) + delta) as u32;
            self.end = (i64::from(self.end) + delta) as u32;
        }
    }
}

impl<T: Relocate> Relocate for Option<T> {
    fn shift(&mut self, delta: i64) {
        if let Some(value) = self {
            value.shift(delta);
        }
    }
}

impl<T: Relocate> Relocate for Vec<T> {
    fn shift(&mut self, delta: i64) {
        for value in self {
            value.shift(delta);
        }
    }
}

impl<T: Relocate> Relocate for Box<T> {
    fn shift(&mut self, delta: i64) {
        self.as_mut().shift(delta);
    }
}

macro_rules! fields {
    ($($name:ident { $($child:ident),* $(; $($skip:ident),*)? })*) => {
        $(impl Relocate for $name {
            fn shift(&mut self, delta: i64) {
                let Self { $($child,)* $($($skip: _,)*)? } = self;
                $($child.shift(delta);)*
            }
        })*
    };
}

fields! {
    Ident { span; name }
    Attribute { name, args, span; has_parens }
    AttrArg { name, value, span; op }
    Item { attrs, vis, kind, span; docs }
    ModItem { name, body }
    UseItem { alias, path, suffix }
    UseTree { alias, segments, suffix, span }
    CapabilityItem { name, items }
    FnItem { name, generics, params, ret, from_clause, needs, where_clause, contracts, body }
    ContractClause { binder, expr, span; kind }
    FromClause { sources, span }
    Param { attrs, name, ty, from_clause, refinement, default, span; mode, is_self }
    NeedsClause { capabilities, span }
    WhereClause { predicates, span }
    StructItem { name, generics, where_clause, body; is_view }
    StructField { attrs, vis, name, ty, refinement, default, span; docs }
    TupleField { attrs, vis, ty, span }
    EnumItem { name, generics, where_clause, variants }
    EnumVariant { attrs, name, kind, discriminant, span; docs }
    TraitItem { name, generics, supertraits, where_clause, items }
    ImplItem { generics, trait_ref, target, where_clause, items }
    TypeAliasItem { name, generics, bounds, where_clause, ty }
    ConstItem { name, ty, value }
    ExternItem { items; abi, is_block }
    TestParam { name, ty, span }
    TestItem { name_span, params, needs, body; name, replay, releases }
    Path { segments, span }
    PathSegment { ident, generics, span }
    TypeExpr { kind, span }
    FnTypeParam { ty, span; mode }
    Block { stmts, tail, span }
    Stmt { kind, span }
    Expr { kind, span }
    MapEntry { key, value, span }
    StructLitField { name, value, span }
    CallArg { label, value, span; mode }
    MatchArm { pattern, guard, body, span }
    ForBinder { pattern, span; is_mut }
    ClosureParam { pattern, ty, span; mode }
    Pattern { kind, span }
    StructPatField { name, pattern, span; is_mut }
}

macro_rules! variants {
    ($($name:ident { $($pat:pat => [$($field:ident),*]),* $(,)? })*) => {
        $(impl Relocate for $name {
            fn shift(&mut self, delta: i64) {
                match self {
                    $($pat => { $($field.shift(delta);)* })*
                }
            }
        })*
    };
}

variants! {
    Visibility {
        Self::Public(span) => [span],
        Self::Private => [],
    }
    ItemKind {
        Self::Mod(node) => [node],
        Self::Use(node) => [node],
        Self::Fn(node) => [node],
        Self::Struct(node) => [node],
        Self::Enum(node) => [node],
        Self::Trait(node) => [node],
        Self::Impl(node) => [node],
        Self::Capability(node) => [node],
        Self::TypeAlias(node) => [node],
        Self::Const(node) => [node],
        Self::Extern(node) => [node],
        Self::Test(node) => [node],
        Self::Error(span) => [span],
    }
    UseSuffix {
        Self::Glob(span) => [span],
        Self::Group(trees) => [trees],
    }
    GenericParam {
        Self::Type { name, bounds, default, span } => [name, bounds, default, span],
        Self::Const { name, ty, default, span } => [name, ty, default, span],
    }
    WherePredicate {
        Self::TypeBound { ty, bounds, span } => [ty, bounds, span],
        Self::Refinement { expr, span } => [expr, span],
    }
    StructBody {
        Self::Named(fields) => [fields],
        Self::Tuple(fields) => [fields],
        Self::Unit => [],
    }
    EnumVariantKind {
        Self::Unit => [],
        Self::Tuple(fields) => [fields],
        Self::Struct(fields) => [fields],
    }
    GenericArg {
        Self::Type(ty) => [ty],
        Self::Const(expr) => [expr],
    }
    TypeKind {
        Self::Path(path) => [path],
        Self::Tuple(items) => [items],
        Self::Array { elem, len } => [elem, len],
        Self::Slice(ty) => [ty],
        Self::Fn { params, ret, needs } => [params, ret, needs],
        Self::Refined { base, predicate } => [base, predicate],
        Self::Attributed { attrs, inner } => [attrs, inner],
        Self::Infer | Self::Error => [],
    }
    StmtKind {
        Self::Let { is_mut: _, pattern, ty, from_clause, init, else_branch } => [pattern, ty, from_clause, init, else_branch],
        Self::Assign { target, op: _, value } => [target, value],
        Self::Expr { expr, has_semi: _ } => [expr],
        Self::Defer { body } | Self::ErrDefer { body } => [body],
        Self::WorkgroupVar { name, ty } => [name, ty],
        Self::Item(item) => [item],
        Self::Empty => [],
    }
    ExprKind {
        Self::Literal(_) | Self::Error => [],
        Self::Continue { label } => [label],
        Self::Yield { value } => [value],
        Self::Path(path) => [path],
        Self::EnumShorthand { name, args } => [name, args],
        Self::Tuple(items) | Self::Array(items) => [items],
        Self::ArrayRepeat { value, count } => [value, count],
        Self::MapLit(entries) => [entries],
        Self::StructLit { path, fields, rest } => [path, fields, rest],
        Self::Unary { op: _, expr } | Self::Try { expr } => [expr],
        Self::Binary { op: _, lhs, rhs } => [lhs, rhs],
        Self::Range { start, end, inclusive: _ } => [start, end],
        Self::Field { base, field } => [base, field],
        Self::FieldProject { base, field_var } => [base, field_var],
        Self::MethodCall { base, method, turbofish, args } => [base, method, turbofish, args],
        Self::TypeApply { expr, args } => [expr, args],
        Self::Call { callee, turbofish, args } => [callee, turbofish, args],
        Self::Index { base, index } => [base, index],
        Self::Block(body) => [body],
        Self::Loop { label, body } => [label, body],
        Self::If { pattern, cond, then_branch, else_branch } => [pattern, cond, then_branch, else_branch],
        Self::Match { scrutinee, arms } => [scrutinee, arms],
        Self::For { label, binders, iter, body } => [label, binders, iter, body],
        Self::While { label, pattern, cond, body } => [label, pattern, cond, body],
        Self::Break { label, value } => [label, value],
        Self::Return { value } => [value],
        Self::Assert { cond, message } => [cond, message],
        Self::Closure { params, ret, body } => [params, ret, body],
        Self::Provide { providers, body } => [providers, body],
        Self::FormatString { parts } => [parts],
        Self::ComptimeFor { binder, target, kind: _, body } => [binder, target, body],
        Self::When { cond, then_branch, else_branch } => [cond, then_branch, else_branch],
    }
    ElseBranch {
        Self::Block(block) => [block],
        Self::If(expr) => [expr],
    }
    PatternKind {
        Self::Wildcard | Self::Literal { lit: _, negated: _ } | Self::Error => [],
        Self::Ident { is_mut: _, name, subpattern } => [name, subpattern],
        Self::Range { start, end, inclusive: _ } => [start, end],
        Self::Path(path) => [path],
        Self::EnumShorthand { name, payload } => [name, payload],
        Self::TupleStruct { path, fields } => [path, fields],
        Self::Struct { path, fields, has_rest: _ } => [path, fields],
        Self::Tuple(items) | Self::Slice(items) | Self::Or(items) => [items],
    }
    EnumPatPayload {
        Self::Unit => [],
        Self::Tuple(items) => [items],
        Self::Struct { fields, has_rest: _ } => [fields],
    }
    FormatPart {
        Self::Literal(_) => [],
        Self::Expr { expr, spec: _, span } => [expr, span],
    }
}
