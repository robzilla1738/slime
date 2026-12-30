//! Paths, generic arguments and view type parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    // -------------------------------------------------------------------------
    // Paths & Types
    // -------------------------------------------------------------------------

    pub(crate) fn parse_path(&mut self, allow_type_args: bool) -> Option<Path> {
        let start = self.cur_span();
        let first_ident = if let Some(s) = Self::contextual_ident_name(self.cur_kind()).map(str::to_owned) {
            Ident::new(s, self.bump().span)
        } else if matches!(self.cur_kind(), TokenKind::SelfUpper) {
            Ident::new("Self", self.bump().span)
        } else {
            self.error_expected("path identifier");
            return None;
        };
        let mut segments = Vec::with_capacity(1);
        let first_generics = if allow_type_args && self.check(&TokenKind::Lt) {
            self.parse_type_args()
        } else {
            Vec::new()
        };
        let mut end = self.prev_span();
        segments.push(PathSegment {
            span: first_ident.span.merge(end),
            ident: first_ident,
            generics: first_generics,
        });

        while self.check(&TokenKind::Dot) {
            let next_is_ident = self
                .peek_at(1)
                .is_some_and(|t| matches!(t.kind, TokenKind::Ident(_)));
            if !next_is_ident {
                break;
            }
            let _ = self.bump(); // `.`
            let ident = self.expect_ident(" after `.` in path")?;
            let generics = if allow_type_args && self.check(&TokenKind::Lt) {
                self.parse_type_args()
            } else {
                Vec::new()
            };
            end = self.prev_span();
            segments.push(PathSegment {
                span: ident.span.merge(end),
                ident,
                generics,
            });
        }

        Some(Path {
            segments,
            span: start.merge(end),
        })
    }

    pub(crate) fn parse_type_args(&mut self) -> Vec<GenericArg> {
        if self.eat(&TokenKind::Lt).is_none() {
            return Vec::new();
        }
        self.delim_depth += 1;
        let mut args = Vec::new();
        while !self.check_type_gt() && !self.at_eof() {
            let before = self.pos;
            let arg = if self.looks_like_const_generic_arg() {
                GenericArg::Const(self.parse_expr_bp(9, false))
            } else {
                GenericArg::Type(self.parse_type())
            };
            args.push(arg);
            if self.eat(&TokenKind::Comma).is_none() && !self.check_type_gt() {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `>` in generic arguments");
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect_type_gt(" to close generic arguments");
        args
    }

    pub(crate) fn looks_like_const_generic_arg(&self) -> bool {
        let is_arith = |kind: &TokenKind| {
            matches!(
                kind,
                TokenKind::Plus
                    | TokenKind::Minus
                    | TokenKind::Star
                    | TokenKind::Slash
                    | TokenKind::Percent
            )
        };
        if matches!(
            self.cur_kind(),
            TokenKind::Int { .. }
                | TokenKind::True
                | TokenKind::False
                | TokenKind::Minus
                | TokenKind::LBrace
        ) {
            return true;
        }
        if matches!(self.cur_kind(), TokenKind::Ident(_)) {
            return self.peek_at(1).is_some_and(|t| is_arith(&t.kind));
        }
        if matches!(self.cur_kind(), TokenKind::LParen) {
            let mut depth = 0usize;
            let mut offset = 0usize;
            while let Some(tok) = self.peek_at(offset) {
                match tok.kind {
                    TokenKind::LParen => depth += 1,
                    TokenKind::RParen => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return self.peek_at(offset + 1).is_some_and(|t| is_arith(&t.kind));
                        }
                    }
                    _ => {}
                }
                offset += 1;
            }
        }
        false
    }

    pub(crate) fn parse_path_type(&mut self) -> TypeExpr {
        let start = self.cur_span();
        if let Some(path) = self.parse_path(true) {
            let span = path.span;
            TypeExpr {
                kind: TypeKind::Path(path),
                span,
            }
        } else {
            TypeExpr {
                kind: TypeKind::Error,
                span: start,
            }
        }
    }

    pub(crate) fn starts_view_target(&self) -> bool {
        let Some(next) = self.peek_at(1) else {
            return false;
        };
        if next.has_newline_before {
            return false;
        }
        matches!(
            &next.kind,
            TokenKind::Ident(name) if name != "from"
        ) || matches!(
            next.kind,
            TokenKind::SelfUpper | TokenKind::LParen | TokenKind::LBracket | TokenKind::Fn | TokenKind::Mut
        )
    }

    pub(crate) fn parse_view_type(&mut self, qualifier: &'static str) -> TypeExpr {
        let qual_span = self.bump().span;
        let inner = self.parse_type();
        let span = qual_span.merge(inner.span);
        TypeExpr {
            kind: TypeKind::Path(Path {
                segments: vec![PathSegment {
                    ident: Ident::new(qualifier, qual_span),
                    generics: vec![GenericArg::Type(inner)],
                    span,
                }],
                span,
            }),
            span,
        }
    }
}
