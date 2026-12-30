//! Postfix expression parsing.

use crate::forms::prelude::*;
use super::PostfixStep;

impl<'a> Parser<'a> {
    pub(crate) fn parse_postfix_step(&mut self, lhs: Expr, allow_struct_lit: bool) -> PostfixStep {
        match self.cur_kind() {
            TokenKind::LParen => {
                let args = self.parse_call_args();
                let span = lhs.span.merge(self.prev_span());
                PostfixStep::Applied(Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(lhs),
                        turbofish: Vec::new(),
                        args,
                    },
                    span,
                })
            }
            TokenKind::LBracket => {
                let _ = self.bump();
                self.delim_depth += 1;
                let index = self.parse_expr(true);
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let end = self
                    .expect(&TokenKind::RBracket, " to close index expression")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                let span = lhs.span.merge(end);
                PostfixStep::Applied(Expr {
                    kind: ExprKind::Index {
                        base: Box::new(lhs),
                        index: Box::new(index),
                    },
                    span,
                })
            }
            TokenKind::Question => {
                let q = self.bump();
                let span = lhs.span.merge(q.span);
                PostfixStep::Applied(Expr {
                    kind: ExprKind::Try {
                        expr: Box::new(lhs),
                    },
                    span,
                })
            }
            TokenKind::Dot => {
                // `expr.<T, U>` explicit generic application or call (e.g. `parse.<i32>(s)` or `table.<Particle>.with_capacity(n)`).
                if self.peek_at(1).is_some_and(|t| t.kind == TokenKind::Lt) {
                    let _ = self.bump(); // `.`
                    let turbofish = self.parse_type_args();
                    if !self.cur_has_newline() && self.check(&TokenKind::LParen) {
                        let args = self.parse_call_args();
                        let span = lhs.span.merge(self.prev_span());
                        return PostfixStep::Applied(Expr {
                            kind: ExprKind::Call {
                                callee: Box::new(lhs),
                                turbofish,
                                args,
                            },
                            span,
                        });
                    }
                    let span = lhs.span.merge(self.prev_span());
                    return PostfixStep::Applied(Expr {
                        kind: ExprKind::TypeApply {
                            expr: Box::new(lhs),
                            args: turbofish,
                        },
                        span,
                    });
                }

                // Comptime field projection: `val.(field)`
                if self.peek_at(1).is_some_and(|t| t.kind == TokenKind::LParen) {
                    let _ = self.bump(); // `.`
                    let _ = self.bump(); // `(`
                    let field_var = self
                        .expect_ident(" inside `.(` comptime field projection")
                        .unwrap_or_else(|| Ident::new("", self.prev_span()));
                    let end = self
                        .expect(&TokenKind::RParen, " to close `.(` comptime field projection")
                        .map(|t| t.span)
                        .unwrap_or_else(|| self.prev_span());
                    let span = lhs.span.merge(end);
                    return PostfixStep::Applied(Expr {
                        kind: ExprKind::FieldProject {
                            base: Box::new(lhs),
                            field_var,
                        },
                        span,
                    });
                }

                // Tuple index `pair.0`
                if let Some(TokenKind::Int { text, suffix: None, .. }) =
                    self.peek_at(1).map(|t| &t.kind)
                {
                    let idx_text = text.clone();
                    let _ = self.bump(); // `.`
                    let idx_tok = self.bump();
                    let span = lhs.span.merge(idx_tok.span);
                    return PostfixStep::Applied(Expr {
                        kind: ExprKind::Field {
                            base: Box::new(lhs),
                            field: Ident::new(idx_text, idx_tok.span),
                        },
                        span,
                    });
                }

                let _ = self.bump(); // `.`
                let field = if matches!(self.cur_kind(), TokenKind::With) {
                    let tok = self.bump();
                    Ident::new("with", tok.span)
                } else if matches!(self.cur_kind(), TokenKind::Take) {
                    let tok = self.bump();
                    Ident::new("take", tok.span)
                } else {
                    let Some(f) = self.expect_ident(" after `.`") else {
                        return PostfixStep::Applied(lhs);
                    };
                    f
                };

                // Method call with optional `.<T>(args)` turbofish.
                let turbofish = if !self.cur_has_newline()
                    && self.check(&TokenKind::Dot)
                    && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::Lt)
                {
                    let _ = self.bump(); // `.`
                    self.parse_type_args()
                } else {
                    Vec::new()
                };

                if !self.cur_has_newline() && self.check(&TokenKind::LParen) {
                    let args = self.parse_call_args();
                    let span = lhs.span.merge(self.prev_span());
                    PostfixStep::Applied(Expr {
                        kind: ExprKind::MethodCall {
                            base: Box::new(lhs),
                            method: field,
                            turbofish,
                            args,
                        },
                        span,
                    })
                } else if !turbofish.is_empty() {
                    let field_span = lhs.span.merge(field.span);
                    let base_field = Expr {
                        kind: ExprKind::Field {
                            base: Box::new(lhs),
                            field,
                        },
                        span: field_span,
                    };
                    let span = base_field.span.merge(self.prev_span());
                    PostfixStep::Applied(Expr {
                        kind: ExprKind::TypeApply {
                            expr: Box::new(base_field),
                            args: turbofish,
                        },
                        span,
                    })
                } else {
                    let span = lhs.span.merge(field.span);
                    PostfixStep::Applied(Expr {
                        kind: ExprKind::Field {
                            base: Box::new(lhs),
                            field,
                        },
                        span,
                    })
                }
            }
            TokenKind::LBrace if allow_struct_lit && !self.cur_has_newline() => {
                if let Some(path) = expr_as_path(&lhs) {
                    PostfixStep::Applied(self.parse_struct_lit(path))
                } else {
                    PostfixStep::Done(lhs)
                }
            }
            _ => PostfixStep::Done(lhs),
        }
    }
}

fn expr_as_path(expr: &Expr) -> Option<Path> {
    let mut rev_segments = Vec::new();
    let mut cur = expr;
    loop {
        match &cur.kind {
            ExprKind::Path(path) => {
                let mut segments = path.segments.clone();
                rev_segments.reverse();
                segments.extend(rev_segments);
                return Some(Path {
                    segments,
                    span: expr.span,
                });
            }
            ExprKind::Field { base, field } => {
                rev_segments.push(PathSegment {
                    ident: field.clone(),
                    generics: Vec::new(),
                    span: field.span,
                });
                cur = base;
            }
            _ => return None,
        }
    }
}
