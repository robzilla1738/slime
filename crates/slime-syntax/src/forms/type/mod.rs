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
                self.parse_closure_fn_type()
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
                let (params, ret, needs) = self.parse_fn_type_tail("`fn`");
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

    pub(crate) fn parse_closure_fn_type(&mut self) -> TypeExpr {
        let start = self.cur_span();
        let kind_name = match self.cur_kind() {
            TokenKind::Ident(s) => s.clone(),
            _ => unreachable!("caller checks Fn/FnMut/FnOnce"),
        };
        let name_span = self.bump().span;
        let (params, ret, needs) = self.parse_fn_type_tail("closure");
        let span = start.merge(self.prev_span());
        let fn_te = TypeExpr {
            kind: TypeKind::Fn { params, ret, needs },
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

    fn parse_fn_type_tail(
        &mut self,
        label: &str,
    ) -> (Vec<FnTypeParam>, Option<Box<TypeExpr>>, Option<NeedsClause>) {
        let _ = self.expect(&TokenKind::LParen, &format!(" in {label} type"));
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
                    self.error_expected(&format!("`,` or `)` in {label} type"));
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RParen, &format!(" to close {label} type parameters"));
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
        (params, ret, needs)
    }
}
