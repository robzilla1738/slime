//! Loop, task, capability binding, return, break and assert expression parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_for_expr(&mut self) -> Expr {
        let start = self.bump().span; // `for`
        let mut binders = Vec::new();
        loop {
            let b_start = self.cur_span();
            let is_mut = self.eat(&TokenKind::Mut).is_some();
            let pattern = self.parse_pattern();
            let span = b_start.merge(pattern.span);
            binders.push(ForBinder {
                is_mut,
                pattern,
                span,
            });
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        let _ = self.expect(&TokenKind::In, " in `for` loop header");
        let iter = self.parse_expr(false);
        let body = self.parse_block();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::For {
                label: None,
                binders,
                iter: Box::new(iter),
                body,
            },
            span,
        }
    }

    pub(crate) fn parse_while_expr(&mut self) -> Expr {
        let start = self.bump().span; // `while`
        let pattern = self.eat(&TokenKind::Let).map(|_| {
            let pat = self.parse_pattern();
            let _ = self.expect(&TokenKind::Eq, " after the `while let` pattern");
            Box::new(pat)
        });
        let cond = self.parse_expr(false);
        let body = self.parse_block();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::While {
                label: None,
                pattern,
                cond: Box::new(cond),
                body,
            },
            span,
        }
    }

    pub(crate) fn parse_loop_expr(&mut self) -> Expr {
        let start = self.bump().span; // `loop`
        let body = self.parse_block();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::Loop { label: None, body },
            span,
        }
    }

    pub(crate) fn parse_labelled_loop_expr(&mut self) -> Expr {
        let ltok = self.bump();
        let name = match ltok.kind {
            TokenKind::Label(name) => name,
            _ => unreachable!("expected loop label token"),
        };
        let label = Some(Ident::new(name, ltok.span));
        let _ = self.expect(&TokenKind::Colon, " after loop label");
        let mut expr = match self.cur_kind() {
            TokenKind::For => self.parse_for_expr(),
            TokenKind::While => self.parse_while_expr(),
            TokenKind::Loop => self.parse_loop_expr(),
            _ => {
                self.error_expected("`for`, `while`, or `loop` after loop label");
                return Expr {
                    kind: ExprKind::Error,
                    span: ltok.span,
                };
            }
        };
        match &mut expr.kind {
            ExprKind::For { label: slot, .. }
            | ExprKind::While { label: slot, .. }
            | ExprKind::Loop { label: slot, .. } => *slot = label,
            _ => {}
        }
        expr.span = ltok.span.merge(expr.span);
        expr
    }

    pub(crate) fn eat_loop_label(&mut self) -> Option<Ident> {
        if self.cur_has_newline() {
            return None;
        }
        match self.cur_kind().clone() {
            TokenKind::Label(name) => {
                let tok = self.bump();
                Some(Ident::new(name, tok.span))
            }
            _ => None,
        }
    }

    pub(crate) fn starts_yield_operand(&self) -> bool {
        let Some(next) = self.peek_at(1) else {
            return false;
        };
        let same_line = self
            .source
            .get(self.cur_span().end as usize..next.span.start as usize)
            .is_some_and(|gap| !gap.contains('\n'));
        same_line
            && matches!(
                next.kind,
                TokenKind::Int { .. }
                    | TokenKind::Float { .. }
                    | TokenKind::String(_)
                    | TokenKind::RawString { .. }
                    | TokenKind::Char(_)
                    | TokenKind::True
                    | TokenKind::False
                    | TokenKind::SelfLower
                    | TokenKind::SelfUpper
                    | TokenKind::Ident(_)
                    | TokenKind::Take
                    | TokenKind::Test
                    | TokenKind::Dot
                    | TokenKind::LParen
                    | TokenKind::LBracket
                    | TokenKind::LBrace
                    | TokenKind::If
                    | TokenKind::Match
                    | TokenKind::For
                    | TokenKind::While
                    | TokenKind::Loop
                    | TokenKind::Label(_)
                    | TokenKind::Bang
                    | TokenKind::Tilde
                    | TokenKind::Pipe
                    | TokenKind::PipePipe
            )
            || (same_line
                && next.kind == TokenKind::Minus
                && !self
                    .source
                    .as_bytes()
                    .get(next.span.end as usize)
                    .is_some_and(|b| b.is_ascii_whitespace()))
    }

    pub(crate) fn parse_yield_expr(&mut self) -> Expr {
        let start = self.bump().span; // contextual `yield`
        let value = Box::new(self.parse_expr(true));
        let span = start.merge(value.span);
        Expr {
            kind: ExprKind::Yield { value },
            span,
        }
    }

    pub(crate) fn parse_provide_expr(&mut self) -> Expr {
        let start = self.bump().span; // `with`
        let _ = self.expect(&TokenKind::LBrace, " after `with`");
        self.delim_depth += 1;
        let mut providers = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            if let Some(binding) = self.try_parse_cap_binding() {
                providers.push(binding);
                if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                    self.error_expected("`,` or `}` in `with` block");
                    break;
                }
                continue;
            }
            providers.push(self.parse_expr(true));
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or `}` in `with` block");
                break;
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RBrace, " to close `with` bindings");
        let body = self.parse_block();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::Provide { providers, body },
            span,
        }
    }

    pub(crate) fn make_sentinel_call(name: &str, kw: Span, label: Option<Ident>, value: Expr, span: Span) -> Expr {
        Expr {
            kind: ExprKind::Call {
                callee: Box::new(Expr {
                    kind: ExprKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new(name, kw),
                            generics: Vec::new(),
                            span: kw,
                        }],
                        span: kw,
                    }),
                    span: kw,
                }),
                turbofish: Vec::new(),
                args: vec![CallArg {
                    label,
                    mode: ArgMode::Normal,
                    value,
                    span,
                }],
            },
            span,
        }
    }

    pub(crate) fn parse_tasks_expr(&mut self) -> Expr {
        self.parse_scoped_task_expr("__slime_tasks", true)
    }

    pub(crate) fn parse_race_expr(&mut self) -> Expr {
        self.parse_scoped_task_expr("__slime_race", false)
    }

    pub(crate) fn parse_select_expr(&mut self) -> Expr {
        let kw = self.bump().span; // `select`
        let _ = self.expect(&TokenKind::LBrace, " to open `select` body");
        let saved_delim = self.delim_depth;
        self.delim_depth = 0;
        let mut args = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            let arm_start = self.cur_span();
            let is_default = matches!(self.cur_kind(), TokenKind::Ident(s) if s == "default")
                && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::FatArrow);
            let is_timeout = matches!(self.cur_kind(), TokenKind::Ident(s) if s == "timeout")
                && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::LParen);
            if is_default {
                self.bump();
                let _ = self.expect(&TokenKind::FatArrow, " after `default`");
                let body = self.parse_expr(true);
                let arm_span = arm_start.merge(body.span);
                args.push(CallArg {
                    label: Some(Ident { name: "default".into(), span: arm_start }),
                    mode: ArgMode::Normal,
                    value: body,
                    span: arm_span,
                });
            } else if is_timeout {
                self.bump();
                let call_args = self.parse_call_args();
                let _ = self.expect(&TokenKind::FatArrow, " after `timeout(...)`");
                let body = self.parse_expr(true);
                let arm_span = arm_start.merge(body.span);
                let dl_expr = call_args.into_iter().next().map(|a| a.value).unwrap_or_else(|| {
                    self.error_msg("E0101", "`timeout(...)` expects a deadline (ns)", arm_start);
                    Expr {
                        kind: ExprKind::Block(Block { stmts: Vec::new(), tail: None, span: arm_start }),
                        span: arm_start,
                    }
                });
                args.push(CallArg {
                    label: Some(Ident { name: "timeout".into(), span: arm_start }),
                    mode: ArgMode::Normal,
                    value: Expr { kind: ExprKind::Tuple(vec![dl_expr, body]), span: arm_span },
                    span: arm_span,
                });
            } else {
                let lhs = self.parse_expr(false);
                let _ = self.expect(&TokenKind::FatArrow, " after `select` arm");
                let p_start = self.cur_span();
                let pattern = if self.eat(&TokenKind::Pipe).is_some() {
                    let pat = self.parse_single_pattern();
                    let _ = self.expect(&TokenKind::Pipe, " after `select` binding");
                    pat
                } else {
                    Pattern { kind: PatternKind::Wildcard, span: p_start }
                };
                let body = self.parse_expr(true);
                let arm_span = arm_start.merge(body.span);
                let pat_span = pattern.span;
                let closure = Expr {
                    kind: ExprKind::Closure {
                        params: vec![ClosureParam {
                            mode: ParamMode::Read,
                            pattern,
                            ty: None,
                            span: pat_span,
                        }],
                        ret: None,
                        body: Box::new(body),
                    },
                    span: pat_span.merge(arm_span),
                };
                args.push(CallArg {
                    label: Some(Ident { name: "recv".into(), span: arm_start }),
                    mode: ArgMode::Normal,
                    value: Expr { kind: ExprKind::Tuple(vec![lhs, closure]), span: arm_span },
                    span: arm_span,
                });
            }
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or newline between `select` arms");
                break;
            }
        }
        self.delim_depth = saved_delim;
        let end = self
            .expect(&TokenKind::RBrace, " to close `select` body")
            .map_or_else(|| self.prev_span(), |t| t.span);
        let span = kw.merge(end);
        Expr {
            kind: ExprKind::Call {
                callee: Box::new(Expr {
                    kind: ExprKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident { name: "__slime_select".into(), span: kw },
                            generics: Vec::new(),
                            span: kw,
                        }],
                        span: kw,
                    }),
                    span: kw,
                }),
                turbofish: Vec::new(),
                args,
            },
            span,
        }
    }

    fn parse_scoped_task_expr(&mut self, sentinel: &str, allow_bounds: bool) -> Expr {
        let kw = self.bump().span;
        let mut limits = Vec::new();
        if self.check(&TokenKind::LParen) {
            limits = self.parse_call_args();
            if limits.is_empty() {
                let msg = if allow_bounds {
                    "expected a named task limit or deadline"
                } else {
                    "expected `deadline:`"
                };
                self.error_msg("E0101", msg, kw);
            }
            let mut max = false;
            let mut running = false;
            let mut deadline = false;
            for arg in &limits {
                let seen = match arg.label.as_ref().map(|label| label.name.as_str()) {
                    Some("max") if allow_bounds => &mut max,
                    Some("running") if allow_bounds => &mut running,
                    Some("deadline") => &mut deadline,
                    _ => {
                        let msg = if allow_bounds {
                            "expected `max:`, `running:`, or `deadline:`"
                        } else {
                            "expected `deadline:`"
                        };
                        self.error_msg("E0101", msg, arg.span);
                        continue;
                    }
                };
                if *seen {
                    self.error_msg("E0101", "duplicate task option", arg.span);
                }
                *seen = true;
                if arg.mode != ArgMode::Normal {
                    self.error_msg("E0101", "task options take integer values", arg.span);
                }
            }
        }
        let block = self.parse_block();
        let span = kw.merge(block.span);
        let mut call = Self::make_sentinel_call(
            sentinel,
            kw,
            None,
            Expr { kind: ExprKind::Block(block), span },
            span,
        );
        if let ExprKind::Call { args, .. } = &mut call.kind {
            args.extend(limits);
        }
        call
    }

    pub(crate) fn parse_spawn_expr(&mut self) -> Expr {
        let kw = self.bump().span;
        let block = self.parse_block();
        let span = kw.merge(block.span);
        let closure = Expr {
            kind: ExprKind::Closure {
                params: Vec::new(),
                ret: None,
                body: Box::new(Expr { kind: ExprKind::Block(block), span }),
            },
            span,
        };
        Self::make_sentinel_call("__slime_spawn", kw, None, closure, span)
    }

    pub(crate) fn parse_par_for_expr(&mut self) -> Expr {
        let kw = self.bump().span;
        let loop_expr = self.parse_for_expr();
        let span = kw.merge(loop_expr.span);
        Self::make_sentinel_call("__slime_par_for", kw, None, loop_expr, span)
    }

    pub(crate) fn try_parse_cap_binding(&mut self) -> Option<Expr> {
        let cap_name = match self.cur_kind() {
            TokenKind::Ident(s) => s.clone(),
            _ => return None,
        };
        if !self.peek_at(1).is_some_and(|t| t.kind == TokenKind::Colon) {
            return None;
        }
        let cap_span = self.bump().span;
        let _ = self.bump(); // `:`
        let is_dyn = matches!(self.cur_kind(), TokenKind::Ident(s) if s == "dyn");
        if is_dyn {
            let _ = self.bump();
        }
        let val = self.parse_expr(true);
        let span = cap_span.merge(val.span);
        let label = Some(Ident::new(if is_dyn { "provide_dyn" } else { "provide" }, cap_span));
        Some(Self::make_sentinel_call(&cap_name, cap_span, label, val, span))
    }

    pub(crate) fn parse_return_expr(&mut self) -> Expr {
        let start = self.bump().span; // `return`
        let value = if self.at_stmt_terminator() || self.check(&TokenKind::Comma) {
            None
        } else {
            Some(Box::new(self.parse_expr(true)))
        };
        let end = value.as_ref().map(|v| v.span).unwrap_or(start);
        Expr {
            kind: ExprKind::Return { value },
            span: start.merge(end),
        }
    }

    pub(crate) fn parse_break_expr(&mut self) -> Expr {
        let start = self.bump().span; // `break`
        let label = self.eat_loop_label();
        let value = if self.at_stmt_terminator() || self.check(&TokenKind::Comma) {
            None
        } else {
            Some(Box::new(self.parse_expr(true)))
        };
        let end = value
            .as_ref()
            .map(|v| v.span)
            .or_else(|| label.as_ref().map(|l| l.span))
            .unwrap_or(start);
        Expr {
            kind: ExprKind::Break { label, value },
            span: start.merge(end),
        }
    }

    pub(crate) fn parse_assert_expr(&mut self) -> Expr {
        let start = self.bump().span; // `assert`
        let mut cond = self.parse_expr(true);
        let mut end = cond.span;
        let message = if self.eat(&TokenKind::Comma).is_some() {
            let message = self.parse_expr(true);
            end = message.span;
            Some(Box::new(message))
        } else if let ExprKind::Tuple(args) = &mut cond.kind {
            if args.len() == 2 {
                let message = args.pop().map(Box::new);
                cond = args.pop().expect("two assertion arguments");
                message
            } else { None }
        } else { None };
        Expr {
            kind: ExprKind::Assert {
                cond: Box::new(cond),
                message,
            },
            span: start.merge(end),
        }
    }
}
