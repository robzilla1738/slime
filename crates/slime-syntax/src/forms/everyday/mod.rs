//! Everyday syntax parsing helpers (`defer`, `errdefer`).

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    /// Parses `defer <expr|assign>` or `errdefer <expr|assign>` with optional trailing `;`.
    pub(crate) fn parse_defer_stmt(&mut self, is_err: bool) -> Stmt {
        let start = self.bump().span; // `defer` or `errdefer`
        let first = self.parse_expr(true);
        let body = if let Some(op) = self.eat_assign_op() {
            let value = self.parse_expr(true);
            let assign_span = first.span.merge(value.span);
            Expr {
                kind: ExprKind::Block(Block {
                    stmts: vec![Stmt {
                        kind: StmtKind::Assign {
                            target: first,
                            op,
                            value,
                        },
                        span: assign_span,
                    }],
                    tail: None,
                    span: assign_span,
                }),
                span: assign_span,
            }
        } else {
            first
        };
        let end = self.eat(&TokenKind::Semi).map_or(body.span, |t| t.span);
        Stmt {
            kind: if is_err {
                StmtKind::ErrDefer {
                    body: Box::new(body),
                }
            } else {
                StmtKind::Defer {
                    body: Box::new(body),
                }
            },
            span: start.merge(end),
        }
    }
}
