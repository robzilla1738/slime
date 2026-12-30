//! Struct and tuple-field item parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_struct_item(&mut self, is_view: bool) -> StructItem {
        let _ = self.bump(); // `struct`
        let name = self
            .expect_ident(" after `struct`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let generics = self.parse_optional_generic_params();
        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };

        let body = if self.check(&TokenKind::LBrace) {
            StructBody::Named(self.parse_struct_fields())
        } else if self.eat(&TokenKind::LParen).is_some() {
            self.delim_depth += 1;
            let fields = self.parse_tuple_fields();
            self.delim_depth = self.delim_depth.saturating_sub(1);
            let _ = self.expect(&TokenKind::RParen, " to close tuple struct fields");
            self.eat_term();
            StructBody::Tuple(fields)
        } else {
            self.eat_term();
            StructBody::Unit
        };

        StructItem {
            is_view,
            name,
            generics,
            where_clause,
            body,
        }
    }

    pub(crate) fn parse_struct_fields(&mut self) -> Vec<StructField> {
        let _ = self.expect(&TokenKind::LBrace, " to open struct fields");
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            let docs = self.collect_doc_comments(false);
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            let vis = if let Some(p) = self.eat(&TokenKind::Pub) {
                Visibility::Public(p.span)
            } else {
                Visibility::Private
            };
            let name = self.expect_ident(" for struct field").or_else(|| {
                let span = self.cur_span();
                let word = self
                    .source
                    .get(span.start as usize..span.end as usize)
                    .filter(|w| TokenKind::keyword(w).is_some())?;
                matches!(self.peek_at(1).map(|t| &t.kind), Some(TokenKind::Colon)).then(|| {
                    let word = word.to_owned();
                    let tok = self.bump();
                    Ident::new(word, tok.span)
                })
            });
            if let Some(name) = name {
                let _ = self.expect(&TokenKind::Colon, " after field name");
                let ty = self.parse_type();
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
                fields.push(StructField {
                    docs,
                    attrs,
                    vis,
                    name,
                    ty,
                    refinement,
                    default,
                    span: start.merge(self.prev_span()),
                });
            }
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or newline between struct fields");
                break;
            }
        }
        let _ = self.expect(&TokenKind::RBrace, " to close struct fields");
        fields
    }

    pub(crate) fn parse_tuple_fields(&mut self) -> Vec<TupleField> {
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.at_eof() {
            let before = self.pos;
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            let vis = if let Some(p) = self.eat(&TokenKind::Pub) {
                Visibility::Public(p.span)
            } else {
                Visibility::Private
            };
            let ty = self.parse_type();
            let span = start.merge(ty.span);
            fields.push(TupleField {
                attrs,
                vis,
                ty,
                span,
            });
            if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `)` in tuple field list");
                    break;
                }
            }
        }
        fields
    }

    pub(crate) fn eat_field_sep(&mut self) -> bool {
        if self.eat(&TokenKind::Comma).is_some() {
            return true;
        }
        self.cur_has_newline()
    }
}
