//! Everyday syntax parsing helpers (`defer`, `errdefer`).

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    /// Parses `defer <expr>` or `errdefer <expr>` with optional trailing `;`.
    pub(crate) fn parse_defer_stmt(&mut self, is_err: bool) -> Stmt {
        let start = self.bump().span; // `defer` or `errdefer`
        let body = self.parse_expr(true);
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
