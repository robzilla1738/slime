//! Closure expression parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_closure_expr(&mut self) -> Expr {
        let start = self.cur_span();
        let mut params = Vec::new();
        if self.eat(&TokenKind::PipePipe).is_some() {
            // Zero-argument closure `|| expr`
        } else {
            let _ = self.expect(&TokenKind::Pipe, " to open closure parameters");
            self.delim_depth += 1;
            while !self.check(&TokenKind::Pipe) && !self.at_eof() {
                let before = self.pos;
                let p_start = self.cur_span();
                let mode = if self.eat(&TokenKind::Mut).is_some() {
                    ParamMode::Mut
                } else if self.is_take_mode_prefix(true) {
                    let _ = self.bump();
                    ParamMode::Take
                } else {
                    ParamMode::Read
                };
                let pattern = self.parse_single_pattern();
                let ty = if self.eat(&TokenKind::Colon).is_some() {
                    Some(self.parse_type())
                } else {
                    None
                };
                let span = p_start.merge(self.prev_span());
                params.push(ClosureParam {
                    mode,
                    pattern,
                    ty,
                    span,
                });
                if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::Pipe) {
                    if self.pos == before {
                        let _ = self.bump();
                    } else {
                        self.error_expected("`,` or `|` in closure parameters");
                        break;
                    }
                }
            }
            self.delim_depth = self.delim_depth.saturating_sub(1);
            let _ = self.expect(&TokenKind::Pipe, " to close closure parameters");
        }

        let ret = if self.eat(&TokenKind::Arrow).is_some() {
            Some(self.parse_type())
        } else {
            None
        };

        let body = if self.check(&TokenKind::LBrace) {
            let block = self.parse_block();
            let span = block.span;
            Expr {
                kind: ExprKind::Block(block),
                span,
            }
        } else {
            self.parse_expr(true)
        };

        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::Closure {
                params,
                ret: ret.map(Box::new),
                body: Box::new(body),
            },
            span,
        }
    }
}
