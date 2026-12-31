//! Extern item parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_extern_item(&mut self) -> ExternItem {
        let _ = self.bump(); // `extern`
        let abi = match self.cur_kind().clone() {
            TokenKind::String(s) => {
                let _ = self.bump();
                let s = if self.edition == crate::Edition::V05 {
                    crate::lexer::unescape_v05_braces(s)
                } else {
                    s
                };
                Some(s)
            }
            _ => None,
        };
        if self.eat(&TokenKind::LBrace).is_some() {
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
                if self.check(&TokenKind::Fn) {
                    let fn_item = self.parse_fn_item(false);
                    items.push(Item {
                        docs,
                        attrs,
                        vis,
                        kind: ItemKind::Fn(fn_item),
                        span: start.merge(self.prev_span()),
                    });
                } else {
                    self.error_expected("`fn` declaration inside `extern` block");
                    if self.pos == before {
                        let _ = self.bump();
                    }
                }
            }
            let _ = self.expect(&TokenKind::RBrace, " to close `extern` block");
            ExternItem {
                abi,
                items,
                is_block: true,
            }
        } else {
            let start = self.cur_span();
            let fn_item = self.parse_fn_item(false);
            let span = start.merge(self.prev_span());
            ExternItem {
                abi,
                items: vec![Item {
                    docs: Vec::new(),
                    attrs: Vec::new(),
                    vis: Visibility::Private,
                    kind: ItemKind::Fn(fn_item),
                    span,
                }],
                is_block: false,
            }
        }
    }
}
