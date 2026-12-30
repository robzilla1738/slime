//! Trait and impl item parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_trait_item(&mut self) -> TraitItem {
        let _ = self.bump(); // `trait`
        let name = self
            .expect_ident(" after `trait`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let generics = self.parse_optional_generic_params();
        let supertraits = if self.eat(&TokenKind::Colon).is_some() {
            self.parse_trait_bounds()
        } else {
            Vec::new()
        };
        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };
        let _ = self.expect(&TokenKind::LBrace, " to open trait body");
        let mut items = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat(&TokenKind::Semi).is_some() {
                continue;
            }
            let before = self.pos;
            let docs = self.collect_doc_comments(false);
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            let vis = if let Some(p) = self.eat(&TokenKind::Pub) {
                Visibility::Public(p.span)
            } else {
                Visibility::Private
            };
            let kind = match self.cur_kind() {
                TokenKind::Fn => ItemKind::Fn(self.parse_fn_item(false)),
                TokenKind::Type => ItemKind::TypeAlias(self.parse_type_alias_item(false)),
                TokenKind::Const => ItemKind::Const(self.parse_const_item(false)),
                _ => {
                    self.error_expected("trait item (`fn`, `type`, or `const`)");
                    self.synchronize_item();
                    ItemKind::Error(start.merge(self.prev_span()))
                }
            };
            items.push(Item {
                docs,
                attrs,
                vis,
                kind,
                span: start.merge(self.prev_span()),
            });
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
            }
        }
        let _ = self.expect(&TokenKind::RBrace, " to close trait body");
        TraitItem {
            name,
            generics,
            supertraits,
            where_clause,
            items,
        }
    }

    pub(crate) fn parse_impl_item(&mut self) -> ImplItem {
        let _ = self.bump(); // `impl`
        let generics = self.parse_optional_generic_params();
        let first = self.parse_type();
        let (trait_ref, target) = if self.eat_contextual_kw("for") {
            (Some(first), self.parse_type())
        } else {
            (None, first)
        };
        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };
        let _ = self.expect(&TokenKind::LBrace, " to open `impl` body");
        let mut items = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat(&TokenKind::Semi).is_some() {
                continue;
            }
            let before = self.pos;
            items.push(self.parse_item());
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
            }
        }
        let _ = self.expect(&TokenKind::RBrace, " to close `impl` body");
        ImplItem {
            generics,
            trait_ref,
            target,
            where_clause,
            items,
        }
    }

    pub(crate) fn eat_contextual_kw(&mut self, kw: &str) -> bool {
        if kw == "for" && self.check(&TokenKind::For) {
            let _ = self.bump();
            return true;
        }
        false
    }
}
