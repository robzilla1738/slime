//! Type expression parsing.

use crate::forms::prelude::*;

mod paths;

impl<'a> Parser<'a> {
    pub(crate) fn parse_type(&mut self) -> TypeExpr {
        if !self.enter_recursion() {
            return TypeExpr {
                kind: TypeKind::Error,
                span: self.cur_span(),
            };
        }
        let start = self.cur_span();
        let ty = match self.cur_kind() {
            TokenKind::Mut if self.starts_view_target() => self.parse_view_type("mut"),
            TokenKind::Ident(s) if s == "view" && self.starts_view_target() => {
                self.parse_view_type("view")
            }
            TokenKind::Ident(s) if s == "dyn" && self.starts_view_target() => {
                self.parse_view_type("dyn")
            }
            TokenKind::Ident(s) if s == "stored" && self.starts_view_target() => {
                self.parse_view_type("stored")
            }
            TokenKind::Impl if self.starts_view_target() => {
                let impl_span = self.bump().span;
                let bounds = self.parse_trait_bounds();
                let end = bounds.last().map_or(impl_span, |b| b.span);
                let span = impl_span.merge(end);
                TypeExpr {
                    kind: TypeKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new("impl", impl_span),
                            generics: bounds.into_iter().map(GenericArg::Type).collect(),
                            span,
                        }],
                        span,
                    }),
                    span,
                }
            }
            TokenKind::Ident(s)
                if matches!(s.as_str(), "Fn" | "FnMut" | "FnOnce")
                    && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::LParen) =>
            {
                let kind_name = s.clone();
                let name_span = self.bump().span;
                let _ = self.expect(&TokenKind::LParen, " in closure type");
                self.delim_depth += 1;
                let mut params = Vec::new();
                while !self.check(&TokenKind::RParen) && !self.at_eof() {
                    let p_start = self.cur_span();
                    let mode = if self.eat(&TokenKind::Mut).is_some() {
                        ParamMode::Mut
                    } else if self.eat(&TokenKind::Take).is_some() {
                        ParamMode::Take
                    } else {
                        ParamMode::Read
                    };
                    let ty = self.parse_type();
                    let p_span = p_start.merge(ty.span);
                    params.push(FnTypeParam { mode, ty, span: p_span });
                    if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                        self.error_expected("`,` or `)` in closure type");
                        break;
                    }
                }
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let rp_span = self
                    .expect(&TokenKind::RParen, " to close closure type")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                let ret = if self.eat(&TokenKind::Arrow).is_some() {
                    Some(Box::new(self.parse_type()))
                } else {
                    None
                };
                let end = ret.as_ref().map_or(rp_span, |r| r.span);
                let span = start.merge(end);
                let fn_te = TypeExpr {
                    kind: TypeKind::Fn { params, ret, needs: None },
                    span,
                };
                TypeExpr {
                    kind: TypeKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new(kind_name, name_span),
                            generics: vec![GenericArg::Type(fn_te)],
                            span,
                        }],
                        span,
                    }),
                    span,
                }
            }
            TokenKind::LParen => {
                let _ = self.bump();
                self.delim_depth += 1;
                let mut elems = Vec::new();
                let mut trailing_comma = false;
                while !self.check(&TokenKind::RParen) && !self.at_eof() {
                    let before = self.pos;
                    elems.push(self.parse_type());
                    if self.eat(&TokenKind::Comma).is_some() {
                        trailing_comma = true;
                    } else {
                        trailing_comma = false;
                        if !self.check(&TokenKind::RParen) && self.pos == before {
                            let _ = self.bump();
                        } else if !self.check(&TokenKind::RParen) {
                            self.error_expected("`,` or `)` in tuple type");
                            break;
                        }
                    }
                }
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let end = self
                    .expect(&TokenKind::RParen, " to close tuple type")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                if elems.len() == 1 && !trailing_comma {
                    elems.pop().unwrap_or(TypeExpr {
                        kind: TypeKind::Error,
                        span: start.merge(end),
                    })
                } else {
                    TypeExpr {
                        kind: TypeKind::Tuple(elems),
                        span: start.merge(end),
                    }
                }
            }
            TokenKind::LBracket => {
                let _ = self.bump();
                self.delim_depth += 1;
                let elem = self.parse_type();
                let kind = if self.eat(&TokenKind::Semi).is_some() {
                    let len = self.parse_expr(false);
                    TypeKind::Array {
                        elem: Box::new(elem),
                        len: Box::new(len),
                    }
                } else {
                    TypeKind::Slice(Box::new(elem))
                };
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let end = self
                    .expect(&TokenKind::RBracket, " to close array/slice type")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                TypeExpr {
                    kind,
                    span: start.merge(end),
                }
            }
            TokenKind::Fn => {
                let _ = self.bump();
                let _ = self.expect(&TokenKind::LParen, " in `fn` type");
                self.delim_depth += 1;
                let mut params = Vec::new();
                while !self.check(&TokenKind::RParen) && !self.at_eof() {
                    let before = self.pos;
                    let p_start = self.cur_span();
                    let mode = if self.eat(&TokenKind::Mut).is_some() {
                        ParamMode::Mut
                    } else if self.eat(&TokenKind::Take).is_some() {
                        ParamMode::Take
                    } else {
                        ParamMode::Read
                    };
                    let ty = self.parse_type();
                    let p_span = p_start.merge(ty.span);
                    params.push(FnTypeParam {
                        mode,
                        ty,
                        span: p_span,
                    });
                    if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                        if self.pos == before {
                            let _ = self.bump();
                        } else {
                            self.error_expected("`,` or `)` in `fn` type");
                            break;
                        }
                    }
                }
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let _ = self.expect(&TokenKind::RParen, " to close `fn` type parameters");
                let ret = if self.eat(&TokenKind::Arrow).is_some() {
                    Some(Box::new(self.parse_type()))
                } else {
                    None
                };
                let needs = if self.check(&TokenKind::Uses) {
                    Some(self.parse_needs_clause())
                } else {
                    None
                };
                TypeExpr {
                    kind: TypeKind::Fn { params, ret, needs },
                    span: start.merge(self.prev_span()),
                }
            }
            TokenKind::Underscore => {
                let tok = self.bump();
                TypeExpr {
                    kind: TypeKind::Infer,
                    span: tok.span,
                }
            }
            TokenKind::Ident(_) | TokenKind::SelfUpper => self.parse_path_type(),
            _ => {
                self.error_expected("type");
                if matches!(self.cur_kind(), TokenKind::Error(_)) {
                    let _ = self.bump();
                }
                TypeExpr {
                    kind: TypeKind::Error,
                    span: start,
                }
            }
        };
        self.exit_recursion();
        ty
    }
}
