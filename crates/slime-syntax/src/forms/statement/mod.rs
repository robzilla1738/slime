//! Block and statement parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    // -------------------------------------------------------------------------
    // Blocks & Statements
    // -------------------------------------------------------------------------

    pub(crate) fn parse_block(&mut self) -> Block {
        let start = self.cur_span();
        if !self.enter_recursion() {
            return Block {
                stmts: Vec::new(),
                tail: None,
                span: start,
            };
        }
        if self.expect(&TokenKind::LBrace, " to open block").is_none() {
            self.exit_recursion();
            return Block {
                stmts: Vec::new(),
                tail: None,
                span: start,
            };
        }
        let saved_delim = self.delim_depth;
        self.delim_depth = 0;

        let mut stmts = Vec::new();
        let mut tail = None;

        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            if let Some(semi) = self.eat(&TokenKind::Semi) {
                stmts.push(Stmt {
                    kind: StmtKind::Empty,
                    span: semi.span,
                });
                continue;
            }
            let before = self.pos;
            match self.cur_kind() {
                TokenKind::Let => stmts.push(self.parse_let_stmt()),
                TokenKind::Defer => stmts.push(self.parse_defer_stmt(false)),
                TokenKind::ErrDefer => stmts.push(self.parse_defer_stmt(true)),
                TokenKind::At if self.at_workgroup_var_stmt() => {
                    stmts.push(self.parse_workgroup_var_stmt());
                }
                _ if self.is_item_start() => {
                    let item = self.parse_item();
                    let span = item.span;
                    stmts.push(Stmt {
                        kind: StmtKind::Item(Box::new(item)),
                        span,
                    });
                }
                _ => {
                    let line_minus_span = (self.cur_has_newline()
                        && self.check(&TokenKind::Minus))
                        .then(|| self.cur_span());
                    let expr = self.parse_expr(true);
                    if let Some(op) = self.eat_assign_op() {
                        let value = self.parse_expr(true);
                        let has_semi = self.eat(&TokenKind::Semi).is_some();
                        let _ = has_semi;
                        let span = expr.span.merge(value.span);
                        stmts.push(Stmt {
                            kind: StmtKind::Assign {
                                target: expr,
                                op,
                                value,
                            },
                            span,
                        });
                    } else if self.eat(&TokenKind::Semi).is_some() {
                        let span = expr.span.merge(self.prev_span());
                        stmts.push(Stmt {
                            kind: StmtKind::Expr {
                                expr,
                                has_semi: true,
                            },
                            span,
                        });
                    } else if self.check(&TokenKind::RBrace) {
                        if let Some(span) = line_minus_span {
                            if let Some(prev) = stmts.last() {
                                if Self::stmt_diverges(prev) {
                                    self.diagnostics.push(
                                        Diagnostic::error(
                                            "unreachable line-leading `-` expression after `return`, `break`, or `continue`",
                                        )
                                        .with_code("E0101")
                                        .with_primary(span, "this expression can never run")
                                        .with_help(
                                            "move `-` to the end of the previous line to continue the earlier expression, or remove the unreachable expression",
                                        ),
                                    );
                                } else if let StmtKind::Expr { expr: previous, has_semi: false } = &prev.kind {
                                    if !matches!(
                                        previous.kind,
                                        ExprKind::If { .. }
                                            | ExprKind::Match { .. }
                                            | ExprKind::While { .. }
                                            | ExprKind::For { .. }
                                            | ExprKind::Loop { .. }
                                            | ExprKind::Block(_)
                                    ) {
                                        self.diagnostics.push(
                                            Diagnostic::error(
                                                "line-leading `-` after an expression statement is ambiguous; the earlier expression's value is discarded",
                                            )
                                            .with_code("E0101")
                                            .with_primary(span, "value is discarded as a separate statement")
                                            .with_help(
                                                "move `-` to the end of the previous line to continue a subtraction, or bind the result with `let`",
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                        tail = Some(Box::new(expr));
                    } else {
                        if let Some(span) = line_minus_span {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "line-leading `-` starts a new expression whose value is discarded",
                                )
                                .with_code("E0101")
                                .with_primary(span, "value is discarded as a separate statement")
                                .with_help(
                                    "move `-` to the end of the previous line to continue a subtraction, or bind the result with `let`",
                                ),
                            );
                        }
                        if !self.at_stmt_terminator() && self.pos != before {
                            self.error_expected("`;` or newline after statement");
                            self.synchronize_stmt();
                        }
                        let span = expr.span;
                        stmts.push(Stmt {
                            kind: StmtKind::Expr {
                                expr,
                                has_semi: false,
                            },
                            span,
                        });
                    }
                }
            }
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
            }
        }

        self.delim_depth = saved_delim;
        let end = self
            .expect(&TokenKind::RBrace, " to close block")
            .map(|t| t.span)
            .unwrap_or_else(|| self.prev_span());
        self.exit_recursion();

        Block {
            stmts,
            tail,
            span: start.merge(end),
        }
    }

    pub(crate) fn at_workgroup_var_stmt(&self) -> bool {
        matches!(self.cur_kind(), TokenKind::At)
            && matches!(
                self.peek_at(1).map(|t| &t.kind),
                Some(TokenKind::Ident(s)) if s == "workgroup_var"
            )
    }

    pub(crate) fn parse_workgroup_var_stmt(&mut self) -> Stmt {
        let start = self.cur_span();
        let _ = self.bump(); // `@`
        let _ = self.bump(); // `workgroup_var`
        match self.cur_kind() {
            TokenKind::Ident(s) if s == "var" => {
                let _ = self.bump();
            }
            _ => {
                self.error_expected("`var` after `@workgroup_var`");
            }
        }
        let name = self
            .expect_ident("workgroup variable name")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let _ = self.expect(&TokenKind::Colon, "`:` after workgroup variable name");
        let ty = self.parse_type();
        let end = self.eat(&TokenKind::Semi).map_or(ty.span, |t| t.span);
        Stmt {
            kind: StmtKind::WorkgroupVar { name, ty },
            span: start.merge(end),
        }
    }

    pub(crate) fn parse_let_stmt(&mut self) -> Stmt {
        let start = self.bump().span; // `let`
        let is_mut = self.eat(&TokenKind::Mut).is_some();
        let pattern = self.parse_pattern();
        let ty = if self.eat(&TokenKind::Colon).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        let from_clause = if ty.is_some()
            && matches!(self.cur_kind(), TokenKind::Ident(s) if s == "from")
        {
            Some(self.parse_from_clause(false))
        } else {
            None
        };
        let init = if self.expect(&TokenKind::Eq, " in `let` statement").is_some() {
            self.parse_expr(true)
        } else {
            Expr {
                kind: ExprKind::Error,
                span: self.cur_span(),
            }
        };
        let else_branch = self.eat(&TokenKind::Else).map(|_| Box::new(self.parse_block()));
        let end = self.eat(&TokenKind::Semi).map(|t| t.span)
            .or_else(|| else_branch.as_ref().map(|b| b.span)).unwrap_or(init.span);
        Stmt {
            kind: StmtKind::Let {
                is_mut,
                pattern,
                ty: ty.map(Box::new),
                from_clause,
                init,
                else_branch,
            },
            span: start.merge(end),
        }
    }

    pub(crate) fn eat_assign_op(&mut self) -> Option<AssignOp> {
        let op = match self.cur_kind() {
            TokenKind::Eq => AssignOp::Assign,
            TokenKind::PlusEq => AssignOp::AddAssign,
            TokenKind::MinusEq => AssignOp::SubAssign,
            TokenKind::StarEq => AssignOp::MulAssign,
            TokenKind::SlashEq => AssignOp::DivAssign,
            TokenKind::PercentEq => AssignOp::RemAssign,
            TokenKind::AmpEq => AssignOp::BitAndAssign,
            TokenKind::PipeEq => AssignOp::BitOrAssign,
            TokenKind::CaretEq => AssignOp::BitXorAssign,
            TokenKind::ShlEq => AssignOp::ShlAssign,
            TokenKind::ShrEq => AssignOp::ShrAssign,
            _ => return None,
        };
        let _ = self.bump();
        Some(op)
    }
}
