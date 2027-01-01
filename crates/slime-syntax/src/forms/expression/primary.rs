//! Primary expression parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_primary_expr(&mut self, allow_struct_lit: bool) -> Expr {
        let start = self.cur_span();
        match self.cur_kind().clone() {
            TokenKind::Int { base, text, suffix } => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::Int { base, text, suffix }),
                    span: tok.span,
                }
            }
            TokenKind::Float { text, suffix } => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::Float { text, suffix }),
                    span: tok.span,
                }
            }
            TokenKind::String(s) => {
                let tok = self.bump();
                if self.edition == crate::Edition::V05 && (s.contains('{') || s.contains('}')) {
                    self.parse_format_string(s, tok.span)
                } else {
                    Expr {
                        kind: ExprKind::Literal(Literal::String(s)),
                        span: tok.span,
                    }
                }
            }
            TokenKind::RawString { hashes, value } => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::RawString { hashes, value }),
                    span: tok.span,
                }
            }
            TokenKind::Char(c) => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::Char(c)),
                    span: tok.span,
                }
            }
            TokenKind::True => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::Bool(true)),
                    span: tok.span,
                }
            }
            TokenKind::False => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::Bool(false)),
                    span: tok.span,
                }
            }
            TokenKind::SelfLower => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new("self", tok.span),
                            generics: Vec::new(),
                            span: tok.span,
                        }],
                        span: tok.span,
                    }),
                    span: tok.span,
                }
            }
            TokenKind::SelfUpper => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new("Self", tok.span),
                            generics: Vec::new(),
                            span: tok.span,
                        }],
                        span: tok.span,
                    }),
                    span: tok.span,
                }
            }
            TokenKind::Ident(_) | TokenKind::Take | TokenKind::Test => {
                let name = Self::contextual_ident_name(self.cur_kind())
                    .expect("identifier, take and test tokens all have contextual names")
                    .to_owned();
                if name == "comptime" && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::For) {
                    return self.parse_comptime_for_expr();
                }
                if name == "comptime" && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::LBrace) {
                    let start = self.bump().span; // `comptime`
                    let body = self.parse_block();
                    let span = start.merge(body.span);
                    return Expr {
                        kind: ExprKind::ComptimeFor {
                            binder: Ident::new("_", start),
                            target: Box::new(crate::ast::TypeExpr {
                                kind: crate::ast::TypeKind::Tuple(Vec::new()),
                                span: start,
                            }),
                            kind: crate::ast::ReflectKind::Block,
                            body,
                        },
                        span,
                    };
                }
                if name == "tasks"
                    && self
                        .peek_at(1)
                        .is_some_and(|t| t.kind == TokenKind::LBrace || t.kind == TokenKind::LParen)
                {
                    return self.parse_tasks_expr();
                }
                if name == "race"
                    && self
                        .peek_at(1)
                        .is_some_and(|t| t.kind == TokenKind::LBrace || t.kind == TokenKind::LParen)
                {
                    return self.parse_race_expr();
                }
                if name == "select" && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::LBrace) {
                    return self.parse_select_expr();
                }
                if name == "spawn" && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::LBrace) {
                    return self.parse_spawn_expr();
                }
                if name == "par" && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::For) {
                    return self.parse_par_for_expr();
                }
                if name == "forks" && self.is_forks_expr_start() {
                    return self.parse_forks_expr();
                }
                if name == "yield" && self.starts_yield_operand() {
                    return self.parse_yield_expr();
                }
                if allow_struct_lit && self.is_when_expr_start() {
                    return self.parse_when_expr();
                }
                let tok = self.bump();
                let path = Path {
                    segments: vec![PathSegment {
                        ident: Ident::new(name, tok.span),
                        generics: Vec::new(),
                        span: tok.span,
                    }],
                    span: tok.span,
                };
                if allow_struct_lit && !self.cur_has_newline() && self.check(&TokenKind::LBrace) {
                    self.parse_struct_lit(path)
                } else {
                    Expr {
                        kind: ExprKind::Path(path),
                        span: tok.span,
                    }
                }
            }
            // Implicit enum shorthand `.Space`, `.Fixed(dt: 1.0)`
            TokenKind::Dot => {
                let dot = self.bump();
                let Some(name) = self.expect_ident(" after leading `.` for enum variant") else {
                    return Expr {
                        kind: ExprKind::Error,
                        span: dot.span,
                    };
                };
                let args = if !self.cur_has_newline() && self.check(&TokenKind::LParen) {
                    Some(self.parse_call_args())
                } else {
                    None
                };
                Expr {
                    kind: ExprKind::EnumShorthand { name, args },
                    span: dot.span.merge(self.prev_span()),
                }
            }
            TokenKind::LParen => self.parse_tuple_or_group(),
            TokenKind::LBracket => self.parse_array_or_map_lit(),
            TokenKind::LBrace => {
                let block = self.parse_block();
                let span = block.span;
                Expr {
                    kind: ExprKind::Block(block),
                    span,
                }
            }
            TokenKind::Capability
                if self.in_target_cond
                    && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::Dot) =>
            {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new("capability", tok.span),
                            generics: Vec::new(),
                            span: tok.span,
                        }],
                        span: tok.span,
                    }),
                    span: tok.span,
                }
            }
            TokenKind::If => self.parse_if_expr(),
            TokenKind::Match => self.parse_match_expr(),
            TokenKind::For => self.parse_for_expr(),
            TokenKind::While => self.parse_while_expr(),
            TokenKind::Loop => self.parse_loop_expr(),
            TokenKind::Label(_) => self.parse_labelled_loop_expr(),
            TokenKind::With => self.parse_provide_expr(),
            TokenKind::Return => self.parse_return_expr(),
            TokenKind::Break => self.parse_break_expr(),
            TokenKind::Continue => {
                let tok = self.bump();
                let label = self.eat_loop_label();
                let end = label.as_ref().map(|l| l.span).unwrap_or(tok.span);
                Expr {
                    kind: ExprKind::Continue { label },
                    span: tok.span.merge(end),
                }
            }
            TokenKind::Assert => self.parse_assert_expr(),
            TokenKind::Error(_) => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Error,
                    span: tok.span,
                }
            }
            _ => {
                let starts_new_line = matches!(
                    self.cur_kind(),
                    TokenKind::Plus | TokenKind::Minus | TokenKind::Star | TokenKind::Slash
                ) && self
                    .source
                    .get(self.prev_span().end as usize..self.cur_span().start as usize)
                    .is_some_and(|gap| gap.contains('\n'));
                if starts_new_line {
                    let found = self.cur_kind().describe();
                    let span = self.cur_span();
                    self.diagnostics.push(
                        Diagnostic::error(format!("expected expression, found {found}"))
                            .with_code("E0101")
                            .with_primary(span, "expected expression")
                            .with_help("put the operator at the end of the previous line to continue the expression"),
                    );
                } else {
                    self.error_expected("expression");
                }
                if !matches!(
                    self.cur_kind(),
                    TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::RBracket
                        | TokenKind::Comma
                        | TokenKind::Semi
                        | TokenKind::Eof
                ) {
                    let _ = self.bump();
                }
                Expr {
                    kind: ExprKind::Error,
                    span: start,
                }
            }
        }
    }

    fn is_forks_expr_start(&self) -> bool {
        if self.peek_at(1).map(|t| &t.kind) != Some(&TokenKind::LParen) {
            return false;
        }
        let mut idx = 2usize;
        let mut paren = 1usize;
        while let Some(tok) = self.peek_at(idx) {
            match &tok.kind {
                TokenKind::LParen => paren += 1,
                TokenKind::RParen => {
                    paren -= 1;
                    if paren == 0 {
                        return matches!(
                            self.peek_at(idx + 1).map(|t| &t.kind),
                            Some(TokenKind::Pipe | TokenKind::PipePipe)
                        );
                    }
                }
                TokenKind::Eof => return false,
                _ => {}
            }
            idx += 1;
        }
        false
    }

    fn parse_forks_expr(&mut self) -> Expr {
        let start_span = self.bump().span; // contextual `forks`
        let _ = self.expect(&TokenKind::LParen, " to open `forks(start, count)`");
        let init = self.parse_expr(true);
        let init_span = init.span;
        let _ = self.expect(
            &TokenKind::Comma,
            " between snapshot and count in `forks(start, count)`",
        );
        let count = self.parse_expr(true);
        let count_span = count.span;
        let _ = self.expect(&TokenKind::RParen, " to close `forks(start, count)`");
        let closure = self.parse_closure_expr();
        let closure_span = closure.span;
        let span = start_span.merge(closure_span);
        Expr {
            kind: ExprKind::Call {
                callee: Box::new(Expr {
                    kind: ExprKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new("__slime_forks", start_span),
                            generics: Vec::new(),
                            span: start_span,
                        }],
                        span: start_span,
                    }),
                    span: start_span,
                }),
                turbofish: Vec::new(),
                args: vec![
                    CallArg {
                        label: None,
                        mode: ArgMode::Normal,
                        value: init,
                        span: init_span,
                    },
                    CallArg {
                        label: None,
                        mode: ArgMode::Normal,
                        value: count,
                        span: count_span,
                    },
                    CallArg {
                        label: None,
                        mode: ArgMode::Normal,
                        value: closure,
                        span: closure_span,
                    },
                ],
            },
            span,
        }
    }
}
