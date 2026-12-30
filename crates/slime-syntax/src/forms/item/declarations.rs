//! `mod` and `use` item parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_mod_item(&mut self) -> ModItem {
        let _ = self.bump(); // `mod`
        let name = self
            .expect_ident(" after `mod`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let body = if self.eat(&TokenKind::LBrace).is_some() {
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
            let _ = self.expect(&TokenKind::RBrace, " to close `mod` block");
            Some(items)
        } else {
            self.eat_term();
            None
        };
        ModItem { name, body }
    }

    pub(crate) fn parse_import_alias(&mut self) -> Option<Ident> {
        if matches!(&self.cur().kind, TokenKind::Ident(name) if name == "as") {
            self.bump();
            return self.expect_ident(" after `as` in import");
        }
        None
    }

    pub(crate) fn parse_use_item(&mut self) -> UseItem {
        let _ = self.bump(); // `use`
        let start = self.cur_span();
        let mut segments = Vec::new();
        if let Some(first) = self.expect_ident(" in `use` path") {
            segments.push(PathSegment {
                span: first.span,
                ident: first,
                generics: Vec::new(),
            });
        }

        let mut suffix = None;
        while self.eat(&TokenKind::Dot).is_some() {
            if self.check(&TokenKind::LBrace) {
                suffix = Some(self.parse_use_group());
                break;
            }
            if let Some(star) = self.eat(&TokenKind::Star) {
                suffix = Some(UseSuffix::Glob(star.span));
                break;
            }
            if let Some(seg) = self.expect_ident(" in `use` path") {
                segments.push(PathSegment {
                    span: seg.span,
                    ident: seg,
                    generics: Vec::new(),
                });
            } else {
                break;
            }
        }

        let end = segments.last().map(|s| s.span).unwrap_or(start);
        let alias = if suffix.is_none() { self.parse_import_alias() } else { None };
        self.eat_term();
        UseItem {
            alias,
            path: Path {
                segments,
                span: start.merge(end),
            },
            suffix,
        }
    }

    pub(crate) fn parse_use_group(&mut self) -> UseSuffix {
        let _ = self.bump(); // `{`
        self.delim_depth += 1;
        let mut trees = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let start = self.cur_span();
            let mut segments = Vec::new();
            let mut suffix = None;
            if let Some(first) = self.expect_ident(" in `use` group") {
                segments.push(first);
                while self.eat(&TokenKind::Dot).is_some() {
                    if self.check(&TokenKind::LBrace) {
                        suffix = Some(Box::new(self.parse_use_group()));
                        break;
                    }
                    if let Some(star) = self.eat(&TokenKind::Star) {
                        suffix = Some(Box::new(UseSuffix::Glob(star.span)));
                        break;
                    }
                    if let Some(next) = self.expect_ident(" in `use` tree") {
                        segments.push(next);
                    } else {
                        break;
                    }
                }
                let alias = if suffix.is_none() { self.parse_import_alias() } else { None };
                trees.push(UseTree {
                    alias,
                    segments,
                    suffix,
                    span: start.merge(self.prev_span()),
                });
            } else {
                let _ = self.bump();
            }
            if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RBrace) {
                break;
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RBrace, " to close `use` group");
        UseSuffix::Group(trees)
    }
}
