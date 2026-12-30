//! Type alias and constant item parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_type_alias_item(&mut self, require_eq: bool) -> TypeAliasItem {
        let _ = self.bump(); // `type`
        let name = self
            .expect_ident(" after `type`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let generics = self.parse_optional_generic_params();
        let bounds = if self.eat(&TokenKind::Colon).is_some() {
            self.parse_trait_bounds()
        } else {
            Vec::new()
        };
        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };
        let ty = if self.eat(&TokenKind::Eq).is_some() {
            Some(self.parse_type())
        } else {
            if require_eq {
                self.error_expected("`=` in type alias");
            }
            None
        };
        self.eat_term();
        TypeAliasItem {
            name,
            generics,
            bounds,
            where_clause,
            ty,
        }
    }

    pub(crate) fn parse_const_item(&mut self, require_value: bool) -> ConstItem {
        let _ = self.bump(); // `const`
        let name = self
            .expect_ident(" after `const`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let _ = self.expect(&TokenKind::Colon, " after constant name");
        let ty = self.parse_type();
        let value = if self.eat(&TokenKind::Eq).is_some() {
            Some(self.parse_expr(true))
        } else {
            if require_value {
                self.error_expected("`=` in `const` declaration");
            }
            None
        };
        self.eat_term();
        ConstItem { name, ty, value }
    }
}
