//! Capability item parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_capability_item(&mut self) -> CapabilityItem {
        let _ = self.bump(); // `capability`
        let name = self
            .expect_ident(" after `capability`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let _ = self.expect(&TokenKind::LBrace, " to open `capability` body");
        let mut items = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat(&TokenKind::Semi).is_some() {
                continue;
            }
            let before = self.pos;
            let docs = self.collect_doc_comments(false);
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            if self.check(&TokenKind::Fn) {
                let fn_item = self.parse_fn_item(false);
                items.push(Item {
                    docs,
                    attrs,
                    vis: Visibility::Private,
                    kind: ItemKind::Fn(fn_item),
                    span: start.merge(self.prev_span()),
                });
            } else {
                self.error_expected("capability operation signature (`fn ...`)");
                if self.pos == before {
                    let _ = self.bump();
                }
            }
        }
        let _ = self.expect(&TokenKind::RBrace, " to close `capability` body");
        CapabilityItem { name, items }
    }
}
