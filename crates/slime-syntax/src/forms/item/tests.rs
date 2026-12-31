//! Test item, fixture and forall parameter parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_test_item(&mut self) -> TestItem {
        let _ = self.bump(); // `test`
        let (name, name_span) = match self.cur_kind().clone() {
            TokenKind::String(s) => {
                let tok = self.bump();
                let s = if self.edition == crate::Edition::V05 {
                    crate::lexer::unescape_v05_braces(s)
                } else {
                    s
                };
                (s, tok.span)
            }
            TokenKind::RawString { value, .. } => {
                let tok = self.bump();
                (value, tok.span)
            }
            _ => {
                self.error_expected("string literal name after `test`");
                (String::new(), self.cur_span())
            }
        };
        let forall = self.check(&TokenKind::LParen);
        let params = if forall {
            self.parse_test_forall_params()
        } else {
            Vec::new()
        };
        let needs = if self.check(&TokenKind::Uses) {
            Some(self.parse_needs_clause())
        } else {
            None
        };
        let replay = if matches!(self.cur_kind(), TokenKind::Ident(id) if id == "replay") {
            let keyword = self.bump().span;
            let caps = needs.as_ref().map(|n| n.capabilities.as_slice());
            if forall || !matches!(caps, Some([cap]) if cap.as_ident().is_some_and(|id| id.name == "Clock")) {
                self.error_msg("E0101", "`replay` requires a plain test with exactly `uses { Clock }`", keyword);
            }
            self.parse_test_fixture("replay")
        } else {
            None
        };
        let releases = if matches!(self.cur_kind(), TokenKind::Ident(id) if id == "releases") {
            let keyword = self.bump().span;
            if forall {
                self.error_msg("E0101", "`releases` requires a plain test without `forall`", keyword);
            }
            self.parse_test_fixture("releases")
        } else {
            None
        };
        let body = self.parse_block();
        TestItem {
            name,
            name_span,
            params,
            needs,
            replay,
            releases,
            body,
        }
    }

    pub(crate) fn parse_test_fixture(&mut self, clause: &str) -> Option<String> {
        match self.cur_kind().clone() {
            TokenKind::String(value) => {
                self.bump();
                let value = if self.edition == crate::Edition::V05 {
                    crate::lexer::unescape_v05_braces(value)
                } else {
                    value
                };
                Some(value)
            }
            TokenKind::RawString { value, .. } => {
                self.bump();
                Some(value)
            }
            _ => {
                self.error_expected(&format!("string literal after `{clause}`"));
                None
            }
        }
    }

    pub(crate) fn parse_test_forall_params(&mut self) -> Vec<TestParam> {
        let _ = self.bump(); // `(`
        let mut params = Vec::new();
        match self.cur_kind() {
            TokenKind::Ident(s) if s == "forall" => {
                let _ = self.bump();
            }
            _ => {
                self.error_expected("`forall` after `(` in test declaration");
            }
        }
        while !self.check(&TokenKind::RParen) && !self.at_eof() {
            let pstart = self.cur_span();
            let Some(name) = self.expect_ident("property test parameter name") else {
                break;
            };
            let _ = self.expect(&TokenKind::Colon, "`:` after property test parameter name");
            let ty = self.parse_type();
            let span = pstart.merge(ty.span);
            params.push(TestParam { name, ty, span });
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        let _ = self.expect(&TokenKind::RParen, "`)` after property test parameter list");
        params
    }
}
