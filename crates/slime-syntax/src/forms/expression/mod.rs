//! Expression parsing: Pratt core, prefix forms and precedence.

use crate::forms::prelude::*;

mod closure;
mod control;
mod format_string;
mod literals;
mod loops;
mod postfix;
mod primary;

pub(crate) enum PostfixStep {
    Applied(Expr),
    Done(Expr),
}

impl<'a> Parser<'a> {
    // -------------------------------------------------------------------------
    // Expressions (Pratt Parser)
    // -------------------------------------------------------------------------

    pub(crate) fn parse_expr(&mut self, allow_struct_lit: bool) -> Expr {
        self.parse_expr_bp(0, allow_struct_lit)
    }

    pub(crate) fn parse_expr_bp(&mut self, min_bp: u8, allow_struct_lit: bool) -> Expr {
        if !self.enter_recursion() {
            return Expr {
                kind: ExprKind::Error,
                span: self.cur_span(),
            };
        }

        let mut lhs = self.parse_prefix_expr(allow_struct_lit);

        loop {
            // At block statement level, a newline after a statement-ending token terminates
            // the expression unless the next token is a continuation token (`.`, etc.).
            if self.delim_depth == 0
                && self.cur_has_newline()
                && self.last_ended_stmt
                && !self.is_dot_continuation()
                && !self.continues_binary_across_newline(&lhs)
            {
                break;
            }

            // Postfix operators bind tighter than any prefix or infix operator.
            lhs = match self.parse_postfix_step(lhs, allow_struct_lit) {
                PostfixStep::Applied(next) => {
                    lhs = next;
                    continue;
                }
                PostfixStep::Done(same) => same,
            };

            // Range operators (`..`, `..=`) at binding power (7, 8), non-associative.
            if matches!(self.cur_kind(), TokenKind::DotDot | TokenKind::DotDotEq) {
                let (l_bp, r_bp) = (7u8, 8u8);
                if l_bp < min_bp {
                    break;
                }
                let inclusive = matches!(self.bump().kind, TokenKind::DotDotEq);
                let end = if self.starts_expr_after_range() {
                    Some(Box::new(self.parse_expr_bp(r_bp, allow_struct_lit)))
                } else {
                    None
                };
                if matches!(self.cur_kind(), TokenKind::DotDot | TokenKind::DotDotEq)
                    && !(self.delim_depth == 0 && self.cur_has_newline())
                {
                    let span = self.cur_span();
                    self.error_msg("E0108", "range operators are non-associative", span);
                }
                let end_span = end.as_ref().map(|e| e.span).unwrap_or_else(|| self.prev_span());
                let span = lhs.span.merge(end_span);
                lhs = Expr {
                    kind: ExprKind::Range {
                        start: Some(Box::new(lhs)),
                        end,
                        inclusive,
                    },
                    span,
                };
                continue;
            }

            // Infix binary operators.
            let Some(op) = self.peek_binary_op() else {
                break;
            };
            let (l_bp, r_bp) = op.binding_power();
            if l_bp < min_bp {
                break;
            }
            let _ = self.bump();
            let rhs = self.parse_expr_bp(r_bp, allow_struct_lit);

            // Comparisons are non-associative per spec §1.5.
            if op.is_comparison()
                && self.peek_binary_op().is_some_and(BinaryOp::is_comparison)
                && !(self.delim_depth == 0 && self.cur_has_newline())
            {
                let span = self.cur_span();
                self.error_msg(
                    "E0108",
                    "comparison operators cannot be chained; use `&&` or parentheses",
                    span,
                );
            }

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

        self.exit_recursion();
        lhs
    }

    pub(crate) fn peek_binary_op(&self) -> Option<BinaryOp> {
        Some(match self.cur_kind() {
            TokenKind::PipePipe => BinaryOp::Or,
            TokenKind::AmpAmp => BinaryOp::And,
            TokenKind::Pipe => BinaryOp::BitOr,
            TokenKind::Caret => BinaryOp::BitXor,
            TokenKind::Amp => BinaryOp::BitAnd,
            TokenKind::EqEq => BinaryOp::Eq,
            TokenKind::BangEq => BinaryOp::Ne,
            TokenKind::Lt => BinaryOp::Lt,
            TokenKind::LtEq => BinaryOp::Le,
            TokenKind::Gt => BinaryOp::Gt,
            TokenKind::GtEq => BinaryOp::Ge,
            TokenKind::Shl => BinaryOp::Shl,
            TokenKind::Shr => BinaryOp::Shr,
            TokenKind::Plus => BinaryOp::Add,
            TokenKind::Minus => BinaryOp::Sub,
            TokenKind::Star => BinaryOp::Mul,
            TokenKind::Slash => BinaryOp::Div,
            TokenKind::Percent => BinaryOp::Rem,
            _ => return None,
        })
    }

    pub(crate) fn starts_expr_after_range(&self) -> bool {
        if self.delim_depth == 0 && self.cur_has_newline() {
            return false;
        }
        matches!(
            self.cur_kind(),
            TokenKind::Ident(_) | TokenKind::Take | TokenKind::Test
                | TokenKind::SelfLower
                | TokenKind::SelfUpper
                | TokenKind::Int { .. }
                | TokenKind::Float { .. }
                | TokenKind::String(_)
                | TokenKind::RawString { .. }
                | TokenKind::Char(_)
                | TokenKind::True
                | TokenKind::False
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::Minus
                | TokenKind::Bang
                | TokenKind::Tilde
                | TokenKind::Dot
        )
    }

    pub(crate) fn parse_prefix_expr(&mut self, allow_struct_lit: bool) -> Expr {
        let start = self.cur_span();
        match self.cur_kind() {
            TokenKind::Minus => {
                let _ = self.bump();
                let inner = self.parse_expr_bp(21, allow_struct_lit);
                let span = start.merge(inner.span);
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Neg,
                        expr: Box::new(inner),
                    },
                    span,
                }
            }
            TokenKind::Bang => {
                let _ = self.bump();
                let inner = self.parse_expr_bp(21, allow_struct_lit);
                let span = start.merge(inner.span);
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(inner),
                    },
                    span,
                }
            }
            TokenKind::Tilde => {
                let _ = self.bump();
                let inner = self.parse_expr_bp(21, allow_struct_lit);
                let span = start.merge(inner.span);
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::BitNot,
                        expr: Box::new(inner),
                    },
                    span,
                }
            }
            TokenKind::DotDot | TokenKind::DotDotEq => {
                let inclusive = matches!(self.bump().kind, TokenKind::DotDotEq);
                let end = if self.starts_expr_after_range() {
                    Some(Box::new(self.parse_expr_bp(8, allow_struct_lit)))
                } else {
                    None
                };
                let end_span = end.as_ref().map(|e| e.span).unwrap_or(start);
                Expr {
                    kind: ExprKind::Range {
                        start: None,
                        end,
                        inclusive,
                    },
                    span: start.merge(end_span),
                }
            }
            TokenKind::Pipe | TokenKind::PipePipe => self.parse_closure_expr(),
            _ => self.parse_primary_expr(allow_struct_lit),
        }
    }
}
