//! Struct, tuple, array, map and call-argument parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_struct_lit(&mut self, path: Path) -> Expr {
        let start = path.span;
        let _ = self.expect(&TokenKind::LBrace, " to open struct literal");
        self.delim_depth += 1;
        let mut fields = Vec::new();
        let mut rest = None;
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            if self.eat(&TokenKind::DotDot).is_some() {
                rest = Some(Box::new(self.parse_expr(true)));
                let _ = self.eat(&TokenKind::Comma);
                break;
            }
            let Some(name) = self.expect_ident(" for struct field initializer") else {
                if self.pos == before {
                    let _ = self.bump();
                }
                continue;
            };
            let value = if self.eat(&TokenKind::Colon).is_some() {
                Some(self.parse_expr(true))
            } else {
                None
            };
            let span = name.span.merge(value.as_ref().map(|v| v.span).unwrap_or(name.span));
            fields.push(StructLitField { name, value, span });
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or `}` in struct literal");
                break;
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let end = self
            .expect(&TokenKind::RBrace, " to close struct literal")
            .map(|t| t.span)
            .unwrap_or_else(|| self.prev_span());
        Expr {
            kind: ExprKind::StructLit { path, fields, rest },
            span: start.merge(end),
        }
    }

    pub(crate) fn parse_tuple_or_group(&mut self) -> Expr {
        let start = self.bump().span; // `(`
        self.delim_depth += 1;
        if let Some(rp) = self.eat(&TokenKind::RParen) {
            self.delim_depth = self.delim_depth.saturating_sub(1);
            return Expr {
                kind: ExprKind::Tuple(Vec::new()),
                span: start.merge(rp.span),
            };
        }
        let first = self.parse_expr(true);
        if self.eat(&TokenKind::Comma).is_some() {
            let mut elems = vec![first];
            while !self.check(&TokenKind::RParen) && !self.at_eof() {
                let before = self.pos;
                elems.push(self.parse_expr(true));
                if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                    if self.pos == before {
                        let _ = self.bump();
                    } else {
                        self.error_expected("`,` or `)` in tuple literal");
                        break;
                    }
                }
            }
            self.delim_depth = self.delim_depth.saturating_sub(1);
            let end = self
                .expect(&TokenKind::RParen, " to close tuple literal")
                .map(|t| t.span)
                .unwrap_or_else(|| self.prev_span());
            Expr {
                kind: ExprKind::Tuple(elems),
                span: start.merge(end),
            }
        } else {
            self.delim_depth = self.delim_depth.saturating_sub(1);
            let end = self
                .expect(&TokenKind::RParen, " to close grouped expression")
                .map(|t| t.span)
                .unwrap_or_else(|| self.prev_span());
            Expr {
                kind: first.kind,
                span: start.merge(end),
            }
        }
    }

    pub(crate) fn parse_array_or_map_lit(&mut self) -> Expr {
        let start = self.bump().span; // `[`
        self.delim_depth += 1;
        if let Some(rb) = self.eat(&TokenKind::RBracket) {
            self.delim_depth = self.delim_depth.saturating_sub(1);
            return Expr {
                kind: ExprKind::Array(Vec::new()),
                span: start.merge(rb.span),
            };
        }
        let first = self.parse_expr(true);
        let kind = if self.eat(&TokenKind::Semi).is_some() {
            let count = self.parse_expr(true);
            ExprKind::ArrayRepeat {
                value: Box::new(first),
                count: Box::new(count),
            }
        } else if self.eat(&TokenKind::FatArrow).is_some() {
            let first_val = self.parse_expr(true);
            let first_span = first.span.merge(first_val.span);
            let mut entries = vec![MapEntry {
                key: first,
                value: first_val,
                span: first_span,
            }];
            while self.eat(&TokenKind::Comma).is_some() && !self.check(&TokenKind::RBracket) {
                let before = self.pos;
                let key = self.parse_expr(true);
                let _ = self.expect(&TokenKind::FatArrow, " in map literal entry");
                let value = self.parse_expr(true);
                let span = key.span.merge(value.span);
                entries.push(MapEntry { key, value, span });
                if self.pos == before {
                    break;
                }
            }
            ExprKind::MapLit(entries)
        } else {
            let mut elems = vec![first];
            while self.eat(&TokenKind::Comma).is_some() && !self.check(&TokenKind::RBracket) {
                let before = self.pos;
                elems.push(self.parse_expr(true));
                if self.pos == before {
                    break;
                }
            }
            ExprKind::Array(elems)
        };
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let end = self
            .expect(&TokenKind::RBracket, " to close array literal")
            .map(|t| t.span)
            .unwrap_or_else(|| self.prev_span());
        Expr {
            kind,
            span: start.merge(end),
        }
    }

    pub(crate) fn parse_call_args(&mut self) -> Vec<CallArg> {
        let _ = self.bump(); // `(`
        self.delim_depth += 1;
        let mut args = Vec::with_capacity(usize::from(!self.check(&TokenKind::RParen)));
        while !self.check(&TokenKind::RParen) && !self.at_eof() {
            let before = self.pos;
            let start = self.cur_span();

            // Named argument: `IDENT ':' Expr` (spec §2.4)
            let label = if Self::contextual_ident_name(self.cur_kind()).is_some()
                && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::Colon)
            {
                let id = self.expect_ident(" for argument label");
                let _ = self.bump(); // `:`
                id
            } else {
                None
            };

            let mode = if self.eat(&TokenKind::Mut).is_some() {
                ArgMode::Mut
            } else if self.is_take_mode_prefix(false) {
                let _ = self.bump();
                ArgMode::Take
            } else {
                ArgMode::Normal
            };

            let value = self.parse_expr(true);
            let span = start.merge(value.span);
            args.push(CallArg {
                label,
                mode,
                value,
                span,
            });

            if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `)` in call arguments");
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RParen, " to close call arguments");
        args
    }

}
