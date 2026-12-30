//! Enum item parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_enum_item(&mut self) -> EnumItem {
        let _ = self.bump(); // `enum`
        let name = self
            .expect_ident(" after `enum`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let generics = self.parse_optional_generic_params();
        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };
        let _ = self.expect(&TokenKind::LBrace, " to open enum body");
        let mut variants = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            let docs = self.collect_doc_comments(false);
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            if let Some(vname) = self.expect_ident(" for enum variant") {
                let kind = if !self.cur_has_newline() && self.eat(&TokenKind::LParen).is_some() {
                    self.delim_depth += 1;
                    let fields = self.parse_tuple_fields();
                    self.delim_depth = self.delim_depth.saturating_sub(1);
                    let _ = self.expect(&TokenKind::RParen, " to close tuple variant");
                    EnumVariantKind::Tuple(fields)
                } else if !self.cur_has_newline() && self.check(&TokenKind::LBrace) {
                    EnumVariantKind::Struct(self.parse_struct_fields())
                } else {
                    EnumVariantKind::Unit
                };
                let discriminant = if self.eat(&TokenKind::Eq).is_some() {
                    Some(self.parse_expr(true))
                } else {
                    None
                };
                variants.push(EnumVariant {
                    docs,
                    attrs,
                    name: vname,
                    kind,
                    discriminant,
                    span: start.merge(self.prev_span()),
                });
            }
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or newline between enum variants");
                break;
            }
        }
        let _ = self.expect(&TokenKind::RBrace, " to close enum body");
        EnumItem {
            name,
            generics,
            where_clause,
            variants,
        }
    }
}
