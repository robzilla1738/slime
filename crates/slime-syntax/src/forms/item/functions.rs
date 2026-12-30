//! Function items, signatures, parameters, constraints and clauses.

use crate::forms::prelude::*;

pub(crate) struct FnSig {
    name: Ident,
    generics: Vec<GenericParam>,
    params: Vec<Param>,
    ret: Option<TypeExpr>,
    from_clause: Option<FromClause>,
    needs: Option<NeedsClause>,
    where_clause: Option<WhereClause>,
    contracts: Vec<crate::forms::contracts::ContractClause>,
}

impl<'a> Parser<'a> {
    pub(crate) fn parse_fn_item(&mut self, require_body: bool) -> FnItem {
        let sig = self.parse_fn_sig();
        let body = if self.check(&TokenKind::LBrace) {
            Some(self.parse_block())
        } else {
            if require_body {
                self.error_expected("function body `{ ... }`");
            }
            self.eat_term();
            None
        };
        FnItem {
            name: sig.name,
            generics: sig.generics,
            params: sig.params,
            ret: sig.ret,
            from_clause: sig.from_clause,
            needs: sig.needs,
            where_clause: sig.where_clause,
            contracts: sig.contracts,
            body,
        }
    }

    pub(crate) fn parse_fn_sig(&mut self) -> FnSig {
        let _ = self.expect(&TokenKind::Fn, " to start function signature");
        let name = self
            .expect_ident(" for function name")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let generics = self.parse_optional_generic_params();
        let params = self.parse_param_list();

        let ret = if self.eat(&TokenKind::Arrow).is_some() {
            let ret_attrs = self.parse_attributes();
            let inner = self.parse_type();
            if ret_attrs.is_empty() {
                Some(inner)
            } else {
                let span = ret_attrs[0].span.merge(inner.span);
                Some(TypeExpr {
                    kind: TypeKind::Attributed {
                        attrs: ret_attrs,
                        inner: Box::new(inner),
                    },
                    span,
                })
            }
        } else {
            None
        };

        let from_clause = if ret.is_some()
            && matches!(self.cur_kind(), TokenKind::Ident(s) if s == "from")
        {
            Some(self.parse_from_clause(false))
        } else {
            None
        };

        let needs = if self.check(&TokenKind::Uses) {
            Some(self.parse_needs_clause())
        } else {
            None
        };

        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };

        let contracts = self.parse_contract_clauses();

        FnSig {
            name,
            generics,
            params,
            ret,
            from_clause,
            needs,
            where_clause,
            contracts,
        }
    }

    pub(crate) fn parse_from_clause(&mut self, in_param: bool) -> FromClause {
        let start = self.bump().span; // contextual `from`
        let mut sources = Vec::new();
        loop {
            match self.cur_kind().clone() {
                TokenKind::SelfLower => {
                    let tok = self.bump();
                    sources.push(Ident::new("self", tok.span));
                }
                TokenKind::Ident(name) => {
                    let tok = self.bump();
                    sources.push(Ident::new(name, tok.span));
                }
                _ => {
                    if sources.is_empty() {
                        self.error_expected("parameter name after `from`");
                    }
                    break;
                }
            }
            if !self.check(&TokenKind::Comma) {
                break;
            }
            if in_param {
                let next_is_param = matches!(
                    self.peek_at(1).map(|t| &t.kind),
                    Some(TokenKind::Mut | TokenKind::Take | TokenKind::At | TokenKind::RParen)
                ) || matches!(self.peek_at(2).map(|t| &t.kind), Some(TokenKind::Colon));
                if next_is_param {
                    break;
                }
            }
            let _ = self.bump(); // `,`
            if matches!(
                self.cur_kind(),
                TokenKind::LBrace
                    | TokenKind::Uses
                    | TokenKind::Where
                    | TokenKind::Semi
                    | TokenKind::Eq
                    | TokenKind::RParen
                    | TokenKind::Eof
            ) {
                break;
            }
        }
        let end = sources.last().map_or(start, |id| id.span);
        FromClause {
            sources,
            span: start.merge(end),
        }
    }

    pub(crate) fn parse_needs_clause(&mut self) -> NeedsClause {
        let start = self.bump().span; // `uses`
        let _ = self.expect(&TokenKind::LBrace, " after `uses`");
        self.delim_depth += 1;
        let mut capabilities = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            if let Some(path) = self.parse_path(false) {
                capabilities.push(path);
            }
            if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RBrace) {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `}` in `uses` clause");
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let end = self
            .expect(&TokenKind::RBrace, " to close `uses` clause")
            .map(|t| t.span)
            .unwrap_or_else(|| self.prev_span());
        NeedsClause {
            capabilities,
            span: start.merge(end),
        }
    }

    pub(crate) fn parse_optional_generic_params(&mut self) -> Vec<GenericParam> {
        if !self.eat(&TokenKind::Lt).is_some() {
            return Vec::new();
        }
        self.delim_depth += 1;
        let mut params = Vec::new();
        while !self.check_type_gt() && !self.at_eof() {
            let before = self.pos;
            let start = self.cur_span();
            if self.eat(&TokenKind::Const).is_some() {
                if let Some(name) = self.expect_ident(" for const generic parameter") {
                    let _ = self.expect(&TokenKind::Colon, " after const generic parameter name");
                    let ty = self.parse_type();
                    let default = if self.eat(&TokenKind::Eq).is_some() {
                        Some(self.parse_expr_bp(9, false))
                    } else {
                        None
                    };
                    let span = start.merge(self.prev_span());
                    params.push(GenericParam::Const {
                        name,
                        ty,
                        default,
                        span,
                    });
                }
            } else if let Some(name) = self.expect_ident(" for generic parameter") {
                let bounds = if self.eat(&TokenKind::Colon).is_some() {
                    self.parse_trait_bounds()
                } else {
                    Vec::new()
                };
                let default = if self.eat(&TokenKind::Eq).is_some() {
                    Some(self.parse_type())
                } else {
                    None
                };
                let span = start.merge(self.prev_span());
                params.push(GenericParam::Type {
                    name,
                    bounds,
                    default,
                    span,
                });
            }
            if self.eat(&TokenKind::Comma).is_none() && !self.check_type_gt() {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `>` in generic parameter list");
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect_type_gt(" to close generic parameters");
        params
    }

    pub(crate) fn parse_trait_bounds(&mut self) -> Vec<TypeExpr> {
        let mut bounds = Vec::new();
        bounds.push(self.parse_trait_bound());
        while self.eat(&TokenKind::Plus).is_some() {
            bounds.push(self.parse_trait_bound());
        }
        bounds
    }

    fn parse_trait_bound(&mut self) -> TypeExpr {
        if matches!(self.cur_kind(), TokenKind::Ident(s) if matches!(s.as_str(), "Fn" | "FnMut" | "FnOnce"))
            && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::LParen)
        {
            self.parse_closure_fn_type()
        } else {
            self.parse_path_type()
        }
    }

    pub(crate) fn parse_where_clause(&mut self) -> WhereClause {
        let start = self.bump().span; // `where`
        let mut predicates = Vec::new();
        loop {
            if self.check(&TokenKind::LBrace)
                || self.check(&TokenKind::Semi)
                || self.at_eof()
            {
                break;
            }
            let pred_start = self.cur_span();
            let ty = self.parse_path_type();
            if self.eat(&TokenKind::Colon).is_some() {
                let bounds = self.parse_trait_bounds();
                let span = pred_start.merge(self.prev_span());
                predicates.push(WherePredicate::TypeBound { ty, bounds, span });
            } else {
                self.error_expected("`:` after type parameter in `where` clause");
                break;
            }
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        WhereClause {
            span: start.merge(self.prev_span()),
            predicates,
        }
    }

    pub(crate) fn parse_param_list(&mut self) -> Vec<Param> {
        if self.expect(&TokenKind::LParen, " for parameter list").is_none() {
            return Vec::new();
        }
        self.delim_depth += 1;
        // A nonempty list often has one element. Avoid reserving four large nodes.
        let mut params = Vec::with_capacity(usize::from(!self.check(&TokenKind::RParen)));
        while !self.check(&TokenKind::RParen) && !self.at_eof() {
            let before = self.pos;
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            let mode = if self.eat(&TokenKind::Mut).is_some() {
                ParamMode::Mut
            } else if self.is_take_mode_prefix(true) {
                let _ = self.bump();
                ParamMode::Take
            } else {
                ParamMode::Read
            };

            if let Some(self_tok) = self.eat(&TokenKind::SelfLower) {
                let ty = if self.eat(&TokenKind::Colon).is_some() {
                    Some(self.parse_type())
                } else {
                    None
                };
                params.push(Param {
                    attrs,
                    mode,
                    is_self: true,
                    name: Ident::new("self", self_tok.span),
                    ty,
                    from_clause: None,
                    refinement: None,
                    default: None,
                    span: start.merge(self.prev_span()),
                });
            } else if let Some(name) = self.expect_ident(" for parameter name") {
                let ty = if self.expect(&TokenKind::Colon, " after parameter name").is_some() {
                    Some(self.parse_type())
                } else {
                    Some(TypeExpr {
                        kind: TypeKind::Error,
                        span: self.cur_span(),
                    })
                };
                let from_clause = if matches!(self.cur_kind(), TokenKind::Ident(s) if s == "from") {
                    Some(self.parse_from_clause(true))
                } else {
                    None
                };
                let refinement = if self.eat(&TokenKind::Where).is_some() {
                    Some(self.parse_expr(false))
                } else {
                    None
                };
                let default = if self.eat(&TokenKind::Eq).is_some() {
                    Some(self.parse_expr(true))
                } else {
                    None
                };
                params.push(Param {
                    attrs,
                    mode,
                    is_self: false,
                    name,
                    ty,
                    from_clause,
                    refinement,
                    default,
                    span: start.merge(self.prev_span()),
                });
            }

            if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `)` in parameter list");
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RParen, " to close parameter list");
        params
    }
}
