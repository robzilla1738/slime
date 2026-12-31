//! Module-level items, attributes, and item dispatch.

use crate::forms::prelude::*;

mod aliases;
mod capability;
mod declarations;
mod enums;
mod externs;
mod functions;
mod structs;
mod tests;
mod traits;

impl<'a> Parser<'a> {
    // -------------------------------------------------------------------------
    // Module & Attributes
    // -------------------------------------------------------------------------

    pub(crate) fn parse_module(&mut self) -> crate::ast::Module {
        let inner_docs = self.collect_doc_comments(true);
        let start = self.cur_span();
        let mut attrs = Vec::new();
        while self.check(&TokenKind::AtBang) {
            if let Some(attr) = self.parse_attribute(true) {
                attrs.push(attr);
            }
        }

        let mut items = Vec::new();
        while !self.at_eof() {
            if self.eat(&TokenKind::Semi).is_some() {
                continue;
            }
            let before = self.pos;
            items.push(self.parse_item());
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
            }
        }

        let span = start.merge(self.prev_span());
        crate::ast::Module {
            edition: self.edition,
            inner_docs,
            attrs,
            items,
            span,
        }
    }

    pub(crate) fn parse_attributes(&mut self) -> Vec<Attribute> {
        let mut attrs = Vec::new();
        while self.check(&TokenKind::At) {
            if let Some(attr) = self.parse_attribute(false) {
                attrs.push(attr);
            }
        }
        attrs
    }

    pub(crate) fn parse_attribute(&mut self, is_module: bool) -> Option<Attribute> {
        let marker = if is_module {
            TokenKind::AtBang
        } else {
            TokenKind::At
        };
        let at_tok = self.eat(&marker)?;
        let name = self.expect_ident(" after `@`")?;
        let mut end_span = name.span;
        let mut args = Vec::new();
        let mut has_parens = false;

        if !self.cur_has_newline() && self.eat(&TokenKind::LParen).is_some() {
            has_parens = true;
            self.delim_depth += 1;
            let saved_in_cond = self.in_target_cond;
            if name.name == "when" {
                self.in_target_cond = true;
            }
            while !self.check(&TokenKind::RParen) && !self.at_eof() {
                let before = self.pos;
                if let Some(arg) = self.parse_attr_arg() {
                    args.push(arg);
                }
                if self.eat(&TokenKind::Comma).is_none() {
                    if !self.check(&TokenKind::RParen) && self.pos == before {
                        let _ = self.bump();
                    } else if !self.check(&TokenKind::RParen) {
                        self.error_expected("`,` or `)` in attribute arguments");
                        break;
                    }
                }
            }
            self.in_target_cond = saved_in_cond;
            self.delim_depth = self.delim_depth.saturating_sub(1);
            if let Some(rp) = self.expect(&TokenKind::RParen, " to close attribute arguments") {
                end_span = rp.span;
            }
        }

        Some(Attribute {
            name,
            args,
            has_parens,
            span: at_tok.span.merge(end_span),
        })
    }

    pub(crate) fn parse_attr_arg(&mut self) -> Option<AttrArg> {
        // Spec §2.1: `AttrArg = IDENT (CmpOp | '=') Expr | Expr`
        if let TokenKind::Ident(ident_name) = self.cur_kind().clone() {
            let op = self.peek_at(1).and_then(|t| match t.kind {
                TokenKind::Eq => Some(AttrArgOp::Assign),
                TokenKind::LtEq => Some(AttrArgOp::Le),
                TokenKind::GtEq => Some(AttrArgOp::Ge),
                TokenKind::Lt => Some(AttrArgOp::Lt),
                TokenKind::Gt => Some(AttrArgOp::Gt),
                TokenKind::EqEq => Some(AttrArgOp::Eq),
                TokenKind::BangEq => Some(AttrArgOp::Ne),
                _ => None,
            });
            if let Some(op) = op {
                let id_tok = self.bump();
                let _ = self.bump();
                let value = self.parse_expr(true);
                let span = id_tok.span.merge(value.span);
                return Some(AttrArg {
                    name: Some(Ident::new(ident_name, id_tok.span)),
                    op: Some(op),
                    value,
                    span,
                });
            }
        }
        let value = self.parse_expr(true);
        let span = value.span;
        Some(AttrArg {
            name: None,
            op: None,
            value,
            span,
        })
    }

    // -------------------------------------------------------------------------
    // Items
    // -------------------------------------------------------------------------

    pub(crate) fn is_view_struct_start(&self) -> bool {
        matches!(self.cur_kind(), TokenKind::Ident(s) if s == "view")
            && matches!(self.peek_at(1).map(|t| &t.kind), Some(TokenKind::Struct))
    }

    pub(crate) fn is_item_start(&self) -> bool {
        self.is_view_struct_start()
            || matches!(
                self.cur_kind(),
                TokenKind::At
                    | TokenKind::Pub
                    | TokenKind::Mod
                    | TokenKind::Use
                    | TokenKind::Fn
                    | TokenKind::Struct
                    | TokenKind::Enum
                    | TokenKind::Trait
                    | TokenKind::Impl
                    | TokenKind::Capability
                    | TokenKind::Type
                    | TokenKind::Const
                    | TokenKind::Extern
            )
            || self.is_test_item_start()
    }

    pub(crate) fn parse_item(&mut self) -> Item {
        let docs = self.collect_doc_comments(false);
        let start = self.cur_span();
        let attrs = self.parse_attributes();
        let vis = if let Some(pub_tok) = self.eat(&TokenKind::Pub) {
            Visibility::Public(pub_tok.span)
        } else {
            Visibility::Private
        };

        let kind = match self.cur_kind() {
            TokenKind::Mod => ItemKind::Mod(self.parse_mod_item()),
            TokenKind::Use => ItemKind::Use(self.parse_use_item()),
            TokenKind::Fn => ItemKind::Fn(self.parse_fn_item(true)),
            TokenKind::Ident(ref kw)
                if kw == "derive" && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::Fn) =>
            {
                let kw_tok = self.bump(); // contextual `derive`
                let mut attrs_with_derive = attrs;
                attrs_with_derive.push(Attribute {
                    name: Ident::new("derive_fn", kw_tok.span),
                    has_parens: false,
                    args: Vec::new(),
                    span: kw_tok.span,
                });
                let kind = ItemKind::Fn(self.parse_fn_item(true));
                let span = start.merge(self.prev_span());
                return Item {
                    docs,
                    attrs: attrs_with_derive,
                    vis,
                    kind,
                    span,
                };
            }
            TokenKind::Struct => ItemKind::Struct(self.parse_struct_item(false)),
            TokenKind::Ident(_) if self.is_view_struct_start() => {
                let _ = self.bump(); // contextual `view`
                ItemKind::Struct(self.parse_struct_item(true))
            }
            TokenKind::Enum => ItemKind::Enum(self.parse_enum_item()),
            TokenKind::Trait => ItemKind::Trait(self.parse_trait_item()),
            TokenKind::Impl => ItemKind::Impl(self.parse_impl_item()),
            TokenKind::Capability => ItemKind::Capability(self.parse_capability_item()),
            TokenKind::Type => ItemKind::TypeAlias(self.parse_type_alias_item(true)),
            TokenKind::Const => ItemKind::Const(self.parse_const_item(true)),
            TokenKind::Extern => ItemKind::Extern(self.parse_extern_item()),
            TokenKind::Test if self.is_test_item_start() => ItemKind::Test(self.parse_test_item()),
            _ => {
                let bad_span = self.cur_span();
                if matches!(self.cur_kind(), TokenKind::Error(_)) {
                    let _ = self.bump();
                } else {
                    self.error_expected("item declaration");
                    self.synchronize_item();
                }
                ItemKind::Error(bad_span.merge(self.prev_span()))
            }
        };

        let span = start.merge(self.prev_span());
        Item {
            docs,
            attrs,
            vis,
            kind,
            span,
        }
    }
}
