//! Parsing and validation of typed target/capability/feature conditions.
//!
//! Accepted forms:
//! - Item-level attribute: `@when(<cond>)`
//! - Expression/statement: `when <cond> { ... } [else when <cond> { ... } | else { ... }]`

use crate::forms::prelude::*;
use crate::forms::targets::{
    is_valid_feature_name, lookup_target_profile, TargetArch, TargetCap, TargetCond, TargetEnv,
    TargetFamily, TargetField, TargetKindName, TargetOs, TargetTier, TargetValue,
};

fn cond_err(msg: impl Into<String>, span: Span, label: impl Into<String>) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(msg)
            .with_code("E0218")
            .with_primary(span, label),
    )
}

/// Parses and validates a `@when(<cond>)` attribute into a typed [`TargetCond`].
pub fn parse_when_attr(attr: &Attribute) -> Result<TargetCond, Box<Diagnostic>> {
    if attr.name.name != "when" {
        return Err(cond_err(
            format!("expected `@when`, found `@{}`", attr.name.name),
            attr.span,
            "expected `@when(...)`",
        ));
    }
    if !attr.has_parens || attr.args.len() != 1 {
        return Err(cond_err(
            "`@when` expects a single condition expression, e.g. `@when(target.os == \"linux\")`",
            attr.span,
            "expected `@when(<condition>)`",
        ));
    }
    let arg = &attr.args[0];
    if let (Some(name), Some(op)) = (&arg.name, arg.op) {
        // `parse_attr_arg` lifts `IDENT op Expr` into a named arg; only `target` / `feature`
        // aren't valid bare names here, so reject with a clear diagnostic.
        return Err(cond_err(
            format!(
                "invalid `@when` condition `{} {} ...`; use `target.<field> == ...`, `capability.<name>`, or `feature(\"<name>\")`",
                name.name,
                op.as_str()
            ),
            arg.span,
            "invalid condition predicate",
        ));
    }
    parse_cond_expr(&arg.value)
}

/// Parses and validates a condition [`Expr`] into a typed [`TargetCond`].
pub fn parse_cond_expr(expr: &Expr) -> Result<TargetCond, Box<Diagnostic>> {
    match &expr.kind {
        ExprKind::Literal(Literal::Bool(b)) => Ok(TargetCond::Bool(*b)),
        ExprKind::Unary {
            op: UnaryOp::Not,
            expr: inner,
        } => Ok(parse_cond_expr(inner)?.negate()),
        ExprKind::Binary {
            op: BinaryOp::And,
            lhs,
            rhs,
        } => Ok(TargetCond::conjoin(
            parse_cond_expr(lhs)?,
            parse_cond_expr(rhs)?,
        )),
        ExprKind::Binary {
            op: BinaryOp::Or,
            lhs,
            rhs,
        } => Ok(TargetCond::disjoin(
            parse_cond_expr(lhs)?,
            parse_cond_expr(rhs)?,
        )),
        ExprKind::Binary {
            op: op @ (BinaryOp::Eq | BinaryOp::Ne),
            lhs,
            rhs,
        } => parse_target_cmp(lhs, *op == BinaryOp::Ne, rhs, expr.span),
        ExprKind::Field { base, field } => parse_capability_field(base, field, expr.span),
        ExprKind::Call {
            callee,
            turbofish,
            args,
        } if turbofish.is_empty() => parse_cond_call(callee, args, expr.span),
        _ => Err(cond_err(
            "invalid target condition; expected `target.<field> == <val>`, `capability.<name>`, `feature(\"<name>\")`, `all(...)`, `any(...)`, `not(...)`, `&&`, `||`, `!`, or `true`/`false`",
            expr.span,
            "invalid condition expression",
        )),
    }
}

fn parse_target_cmp(
    lhs: &Expr,
    negated: bool,
    rhs: &Expr,
    span: Span,
) -> Result<TargetCond, Box<Diagnostic>> {
    let ExprKind::Field { base, field } = &lhs.kind else {
        return Err(cond_err(
            "condition comparison left-hand side must be `target.<field>`",
            lhs.span,
            "expected `target.<field>`",
        ));
    };
    let ExprKind::Path(path) = &base.kind else {
        return Err(cond_err(
            "condition comparison left-hand side must be `target.<field>`",
            base.span,
            "expected `target`",
        ));
    };
    if path.as_ident().map(|id| id.name.as_str()) != Some("target") {
        return Err(cond_err(
            format!(
                "unknown condition namespace `{}`; expected `target.<field>`",
                path_text(path)
            ),
            base.span,
            "expected `target`",
        ));
    }
    let Some(target_field) = TargetField::parse(&field.name) else {
        return Err(cond_err(
            format!(
                "unknown target field `target.{}` (expected one of `id`, `arch`, `os`, `env`, `family`, `pointer_width`, `tier`, `kind`)",
                field.name
            ),
            field.span,
            "unknown target field",
        ));
    };
    let value = parse_target_value(target_field, rhs, span)?;
    Ok(TargetCond::TargetCmp {
        field: target_field,
        value,
        negated,
    })
}

fn parse_target_value(
    field: TargetField,
    rhs: &Expr,
    _span: Span,
) -> Result<TargetValue, Box<Diagnostic>> {
    if field == TargetField::PointerWidth {
        let width = match &rhs.kind {
            ExprKind::Literal(Literal::Int { text, base, .. }) => {
                u16::from_str_radix(&text.replace('_', ""), base.radix()).ok()
            }
            _ => None,
        };
        return match width {
            Some(32 | 64) => Ok(TargetValue::PointerWidth(width.unwrap_or(64))),
            Some(other) => Err(cond_err(
                format!("unsupported `target.pointer_width` value `{other}` (expected `32` or `64`)"),
                rhs.span,
                "expected 32 or 64",
            )),
            None => Err(cond_err(
                "`target.pointer_width` must be compared to integer literal `32` or `64`",
                rhs.span,
                "expected integer literal 32 or 64",
            )),
        };
    }

    let ExprKind::Literal(Literal::String(raw)) = &rhs.kind else {
        return Err(cond_err(
            format!(
                "`target.{}` must be compared to a string literal",
                field.as_str()
            ),
            rhs.span,
            "expected string literal",
        ));
    };

    match field {
        TargetField::Id => {
            if let Some(profile) = lookup_target_profile(raw) {
                Ok(TargetValue::Id(profile.id))
            } else {
                Err(cond_err(
                    format!("unknown target id `{raw}` in condition"),
                    rhs.span,
                    "unrecognized target descriptor id",
                ))
            }
        }
        TargetField::Arch => TargetArch::parse(raw).map(TargetValue::Arch).ok_or_else(|| {
            cond_err(
                format!(
                    "unknown `target.arch` value `{raw}` (expected one of {})",
                    TargetArch::ALL.iter().map(|v| v.as_str()).collect::<Vec<_>>().join(", ")
                ),
                rhs.span,
                "unknown target arch",
            )
        }),
        TargetField::Os => TargetOs::parse(raw).map(TargetValue::Os).ok_or_else(|| {
            cond_err(
                format!(
                    "unknown `target.os` value `{raw}` (expected one of {})",
                    TargetOs::ALL.iter().map(|v| v.as_str()).collect::<Vec<_>>().join(", ")
                ),
                rhs.span,
                "unknown target os",
            )
        }),
        TargetField::Env => TargetEnv::parse(raw).map(TargetValue::Env).ok_or_else(|| {
            cond_err(
                format!(
                    "unknown `target.env` value `{raw}` (expected one of {})",
                    TargetEnv::ALL.iter().map(|v| v.as_str()).collect::<Vec<_>>().join(", ")
                ),
                rhs.span,
                "unknown target env",
            )
        }),
        TargetField::Family => TargetFamily::parse(raw)
            .map(TargetValue::Family)
            .ok_or_else(|| {
                cond_err(
                    format!(
                        "unknown `target.family` value `{raw}` (expected one of {})",
                        TargetFamily::ALL.iter().map(|v| v.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                    rhs.span,
                    "unknown target family",
                )
            }),
        TargetField::Tier => TargetTier::parse(raw).map(TargetValue::Tier).ok_or_else(|| {
            cond_err(
                format!(
                    "unknown `target.tier` value `{raw}` (expected one of {})",
                    TargetTier::ALL.iter().map(|v| v.as_str()).collect::<Vec<_>>().join(", ")
                ),
                rhs.span,
                "unknown target tier",
            )
        }),
        TargetField::Kind => TargetKindName::parse(raw)
            .map(TargetValue::Kind)
            .ok_or_else(|| {
                cond_err(
                    format!(
                        "unknown `target.kind` value `{raw}` (expected `native` or `web`)"
                    ),
                    rhs.span,
                    "unknown target kind",
                )
            }),
        TargetField::PointerWidth => unreachable!("handled above"),
    }
}

fn parse_capability_field(base: &Expr, field: &Ident, span: Span) -> Result<TargetCond, Box<Diagnostic>> {
    let ExprKind::Path(path) = &base.kind else {
        return Err(cond_err(
            "expected `capability.<name>` condition predicate",
            span,
            "invalid predicate",
        ));
    };
    if path.as_ident().map(|id| id.name.as_str()) != Some("capability") {
        return Err(cond_err(
            format!(
                "unknown bare condition predicate `{}.{}`; expected `capability.<name>` or `target.<field> == ...`",
                path_text(path),
                field.name
            ),
            span,
            "invalid predicate",
        ));
    }
    let Some(cap) = TargetCap::parse(&field.name) else {
        return Err(cond_err(
            format!(
                "unknown target capability `capability.{}` (expected one of {})",
                field.name,
                TargetCap::ALL.iter().map(|v| v.as_str()).collect::<Vec<_>>().join(", ")
            ),
            field.span,
            "unknown target capability",
        ));
    };
    Ok(TargetCond::Cap(cap))
}

fn parse_cond_call(callee: &Expr, args: &[CallArg], span: Span) -> Result<TargetCond, Box<Diagnostic>> {
    let ExprKind::Path(path) = &callee.kind else {
        return Err(cond_err(
            "condition predicate call must be `feature(...)`, `all(...)`, `any(...)`, or `not(...)`",
            callee.span,
            "invalid condition call",
        ));
    };
    let Some(name) = path.as_ident().map(|id| id.name.as_str()) else {
        return Err(cond_err(
            format!("unknown condition predicate `{}`", path_text(path)),
            callee.span,
            "unknown condition predicate",
        ));
    };
    if args.iter().any(|a| a.label.is_some() || a.mode != ArgMode::Normal) {
        return Err(cond_err(
            format!("condition predicate `{name}(...)` accepts only positional arguments"),
            span,
            "remove argument labels or passing modes",
        ));
    }
    match name {
        "feature" => {
            let [arg] = args else {
                return Err(cond_err(
                    "`feature(...)` expects exactly one string literal feature name",
                    span,
                    "expected `feature(\"name\")`",
                ));
            };
            let ExprKind::Literal(Literal::String(feat)) = &arg.value.kind else {
                return Err(cond_err(
                    "`feature(...)` argument must be a string literal",
                    arg.value.span,
                    "expected string literal",
                ));
            };
            if !is_valid_feature_name(feat) {
                return Err(cond_err(
                    format!("invalid feature name `{feat}` in condition"),
                    arg.value.span,
                    "expected `[A-Za-z_][A-Za-z0-9_-]*`",
                ));
            }
            Ok(TargetCond::Feature(feat.clone()))
        }
        "not" => {
            let [arg] = args else {
                return Err(cond_err(
                    "`not(...)` expects exactly one condition argument",
                    span,
                    "expected `not(<condition>)`",
                ));
            };
            Ok(parse_cond_expr(&arg.value)?.negate())
        }
        "all" => {
            if args.is_empty() {
                return Err(cond_err(
                    "`all(...)` expects at least one condition argument",
                    span,
                    "add at least one condition",
                ));
            }
            let mut acc = TargetCond::Bool(true);
            for arg in args {
                acc = TargetCond::conjoin(acc, parse_cond_expr(&arg.value)?);
            }
            Ok(acc)
        }
        "any" => {
            if args.is_empty() {
                return Err(cond_err(
                    "`any(...)` expects at least one condition argument",
                    span,
                    "add at least one condition",
                ));
            }
            let mut acc = TargetCond::Bool(false);
            for arg in args {
                acc = TargetCond::disjoin(acc, parse_cond_expr(&arg.value)?);
            }
            Ok(acc)
        }
        _ => Err(cond_err(
            format!(
                "unknown condition predicate `{name}(...)` (expected `feature`, `all`, `any`, or `not`)"
            ),
            callee.span,
            "unknown condition predicate",
        )),
    }
}

fn path_text(path: &Path) -> String {
    path.segments
        .iter()
        .map(|s| s.ident.name.as_str())
        .collect::<Vec<_>>()
        .join(".")
}

impl<'a> Parser<'a> {
    /// Returns `true` when the current token is contextual `when` introducing
    /// a `when <cond> { ... }` expression rather than a variable or function call.
    pub(crate) fn is_when_expr_start(&self) -> bool {
        if !matches!(self.cur_kind(), TokenKind::Ident(s) if s == "when") {
            return false;
        }
        let Some(next) = self.peek_at(1) else {
            return false;
        };
        let starts_cond = matches!(
            &next.kind,
            TokenKind::Capability
                | TokenKind::Bang
                | TokenKind::True
                | TokenKind::False
                | TokenKind::LParen
        ) || matches!(
            &next.kind,
            TokenKind::Ident(s) if matches!(s.as_str(), "target" | "feature" | "all" | "any" | "not")
        );
        if !starts_cond {
            return false;
        }
        // Scan forward at paren depth 0 until a `{` or statement terminator so
        // `let x = when(foo)` or `when + 1` stay ordinary expressions.
        let mut idx = 1usize;
        let mut paren = 0usize;
        while let Some(tok) = self.peek_at(idx) {
            match &tok.kind {
                TokenKind::LParen => paren += 1,
                TokenKind::RParen => {
                    if paren == 0 {
                        return false;
                    }
                    paren -= 1;
                }
                TokenKind::LBrace if paren == 0 => return idx > 1,
                TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof if paren == 0 => return false,
                _ => {}
            }
            idx += 1;
        }
        false
    }

    pub(crate) fn parse_when_expr(&mut self) -> Expr {
        let start = self.bump().span; // contextual `when`
        let saved_in_cond = self.in_target_cond;
        self.in_target_cond = true;
        let cond = self.parse_expr(false);
        self.in_target_cond = saved_in_cond;
        let then_branch = self.parse_block();
        let else_branch = if self.eat(&TokenKind::Else).is_some() {
            if self.is_when_expr_start() {
                Some(Box::new(self.parse_when_expr()))
            } else {
                let block = self.parse_block();
                let span = block.span;
                Some(Box::new(Expr {
                    kind: ExprKind::Block(block),
                    span,
                }))
            }
        } else {
            None
        };
        let end = else_branch
            .as_ref()
            .map(|e| e.span)
            .unwrap_or(then_branch.span);
        Expr {
            kind: ExprKind::When {
                cond: Box::new(cond),
                then_branch,
                else_branch,
            },
            span: start.merge(end),
        }
    }
}
