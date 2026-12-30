//! Conditional, match and comptime loop expression parsing.

use crate::forms::prelude::*;
use super::PostfixStep;

impl<'a> Parser<'a> {
    pub(crate) fn parse_if_expr(&mut self) -> Expr {
        let start = self.bump().span; // `if`
        let pattern = if self.eat(&TokenKind::Let).is_some() {
            let pattern = self.parse_pattern();
            let _ = self.expect(&TokenKind::Eq, " after the `if let` pattern");
            Some(Box::new(pattern))
        } else {
            None
        };
        let cond = self.parse_expr(false);
        let then_branch = self.parse_block();
        let else_branch = if self.eat(&TokenKind::Else).is_some() {
            if self.check(&TokenKind::If) {
                Some(ElseBranch::If(Box::new(self.parse_if_expr())))
            } else {
                Some(ElseBranch::Block(self.parse_block()))
            }
        } else {
            None
        };
        let end = match &else_branch {
            Some(ElseBranch::Block(b)) => b.span,
            Some(ElseBranch::If(e)) => e.span,
            None => then_branch.span,
        };
        Expr {
            kind: ExprKind::If {
                pattern,
                cond: Box::new(cond),
                then_branch,
                else_branch,
            },
            span: start.merge(end),
        }
    }

    pub(crate) fn parse_match_expr(&mut self) -> Expr {
        let start = self.bump().span; // `match`
        let scrutinee = self.parse_expr(false);
        let _ = self.expect(&TokenKind::LBrace, " to open `match` body");
        let saved_delim = self.delim_depth;
        self.delim_depth = 0;

        let mut arms = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            let arm_start = self.cur_span();
            let pattern = self.parse_pattern();
            let guard = if self.eat(&TokenKind::If).is_some() {
                Some(self.parse_expr(false))
            } else {
                None
            };
            let _ = self.expect(&TokenKind::FatArrow, " in `match` arm");
            let body = if self.check(&TokenKind::LBrace) {
                let block = self.parse_block();
                let span = block.span;
                Expr {
                    kind: ExprKind::Block(block),
                    span,
                }
            } else {
                self.parse_match_arm_expr()
            };
            let span = arm_start.merge(body.span);
            arms.push(MatchArm {
                pattern,
                guard,
                body,
                span,
            });
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or newline between `match` arms");
                break;
            }
        }

        self.delim_depth = saved_delim;
        let end = self
            .expect(&TokenKind::RBrace, " to close `match` body")
            .map(|t| t.span)
            .unwrap_or_else(|| self.prev_span());
        Expr {
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            span: start.merge(end),
        }
    }

    /// Parses a match arm body without letting a next-line `.Variant =>` pattern
    /// chain as a field access onto the preceding arm's expression.
    pub(crate) fn parse_match_arm_expr(&mut self) -> Expr {
        let expr = self.parse_prefix_expr(true);
        let mut lhs = expr;
        loop {
            if self.delim_depth == 0
                && self.cur_has_newline()
                && self.last_ended_stmt
                && (self.looks_like_match_arm_pattern_on_new_line()
                    || (!self.is_dot_continuation()
                        && !self.continues_binary_across_newline(&lhs)))
            {
                break;
            }
            lhs = match self.parse_postfix_step(lhs, true) {
                PostfixStep::Applied(next) => {
                    lhs = next;
                    continue;
                }
                PostfixStep::Done(same) => same,
            };
            let Some(op) = self.peek_binary_op() else {
                break;
            };
            let (_, r_bp) = op.binding_power();
            let _ = self.bump();
            let rhs = self.parse_expr_bp(r_bp, true);
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        if let Some(op) = self.eat_assign_op() {
            let value = self.parse_expr(true);
            let span = lhs.span.merge(value.span);
            let stmt = Stmt {
                kind: StmtKind::Assign {
                    target: lhs,
                    op,
                    value,
                },
                span,
            };
            return Expr {
                kind: ExprKind::Block(Block {
                    stmts: vec![stmt],
                    tail: None,
                    span,
                }),
                span,
            };
        }
        lhs
    }

    pub(crate) fn looks_like_match_arm_pattern_on_new_line(&self) -> bool {
        if !self.check(&TokenKind::Dot) {
            return false;
        }
        // If the line starts with `.Variant` followed by `=>`, `|`, `if`, or `(`...`) =>`,
        // treat it as the next match arm rather than a chained field/method.
        let mut i = self.pos + 1;
        let mut paren_depth = 0usize;
        while let Some(tok) = self.tokens.get(i) {
            if tok.has_newline_before && paren_depth == 0 {
                break;
            }
            match tok.kind {
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::FatArrow if paren_depth == 0 => return true,
                TokenKind::RBrace | TokenKind::Semi | TokenKind::Eof => break,
                _ => {}
            }
            i += 1;
        }
        false
    }

    pub(crate) fn parse_comptime_for_expr(&mut self) -> Expr {
        let start = self.bump().span; // `comptime`
        let _ = self.bump(); // `for`
        let binder = self
            .expect_ident(" after `comptime for`")
            .unwrap_or_else(|| Ident::new("_", self.prev_span()));
        let _ = self.expect(&TokenKind::In, " in `comptime for` header");
        let mut target = self.parse_type();
        let mut kind = None;
        if let TypeKind::Path(path) = &mut target.kind {
            if path.segments.len() >= 2 && path.segments.last().is_some_and(|s| s.generics.is_empty()) {
                match path.segments.last().map(|s| s.ident.name.as_str()) {
                    Some("fields") => {
                        let _ = path.segments.pop();
                        if let Some(last) = path.segments.last() {
                            path.span = path.segments[0].span.merge(last.span);
                            target.span = path.span;
                        }
                        kind = Some(ReflectKind::Fields);
                    }
                    Some("variants") => {
                        let _ = path.segments.pop();
                        if let Some(last) = path.segments.last() {
                            path.span = path.segments[0].span.merge(last.span);
                            target.span = path.span;
                        }
                        kind = Some(ReflectKind::Variants);
                    }
                    _ => {}
                }
            }
        }
        let kind = match kind {
            Some(k) => k,
            None => {
                if self.eat(&TokenKind::Dot).is_some() {
                    let member = self.expect_ident(" (`fields` or `variants`) after `.`");
                    match member.as_ref().map(|m| m.name.as_str()) {
                        Some("fields") => ReflectKind::Fields,
                        Some("variants") => ReflectKind::Variants,
                        _ => {
                            self.diagnostics.push(
                                Diagnostic::error("expected `.fields` or `.variants` in `comptime for`")
                                    .with_code("E0103")
                                    .with_primary(self.prev_span(), "expected `fields` or `variants`"),
                            );
                            ReflectKind::Fields
                        }
                    }
                } else {
                    self.diagnostics.push(
                        Diagnostic::error("expected `T.fields` or `T.variants` in `comptime for`")
                            .with_code("E0103")
                            .with_primary(target.span, "missing `.fields` or `.variants`"),
                    );
                    ReflectKind::Fields
                }
            }
        };
        let body = self.parse_block();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::ComptimeFor {
                binder,
                target: Box::new(target),
                kind,
                body,
            },
            span,
        }
    }
}
