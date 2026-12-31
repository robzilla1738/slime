//! Pattern parsing.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    // -------------------------------------------------------------------------
    // Patterns
    // -------------------------------------------------------------------------

    pub(crate) fn parse_pattern(&mut self) -> Pattern {
        let first = self.parse_single_pattern();
        if !self.check(&TokenKind::Pipe) {
            return first;
        }
        let start = first.span;
        let mut alts = vec![first];
        while self.eat(&TokenKind::Pipe).is_some() {
            alts.push(self.parse_single_pattern());
        }
        let end = alts.last().map(|p| p.span).unwrap_or(start);
        Pattern {
            kind: PatternKind::Or(alts),
            span: start.merge(end),
        }
    }

    pub(crate) fn parse_single_pattern(&mut self) -> Pattern {
        let start = self.cur_span();
        match self.cur_kind().clone() {
            TokenKind::Underscore => {
                let tok = self.bump();
                Pattern {
                    kind: PatternKind::Wildcard,
                    span: tok.span,
                }
            }
            TokenKind::Mut => {
                let mut_tok = self.bump();
                let Some(name) = self.expect_ident(" after `mut` in pattern") else {
                    return Pattern {
                        kind: PatternKind::Error,
                        span: mut_tok.span,
                    };
                };
                let subpattern = if self.eat(&TokenKind::At).is_some() {
                    Some(Box::new(self.parse_single_pattern()))
                } else {
                    None
                };
                let end = subpattern.as_ref().map(|s| s.span).unwrap_or(name.span);
                Pattern {
                    kind: PatternKind::Ident {
                        is_mut: true,
                        name,
                        subpattern,
                    },
                    span: mut_tok.span.merge(end),
                }
            }
            TokenKind::Dot => {
                let dot = self.bump();
                let Some(name) = self.expect_ident(" after `.` in enum pattern") else {
                    return Pattern {
                        kind: PatternKind::Error,
                        span: dot.span,
                    };
                };
                let payload = if !self.cur_has_newline() && self.eat(&TokenKind::LParen).is_some() {
                    self.delim_depth += 1;
                    let mut fields = Vec::new();
                    while !self.check(&TokenKind::RParen) && !self.at_eof() {
                        let before = self.pos;
                        fields.push(self.parse_pattern());
                        if self.eat(&TokenKind::Comma).is_none()
                            && !self.check(&TokenKind::RParen)
                        {
                            if self.pos == before {
                                let _ = self.bump();
                            } else {
                                self.error_expected("`,` or `)` in enum pattern");
                                break;
                            }
                        }
                    }
                    self.delim_depth = self.delim_depth.saturating_sub(1);
                    let _ = self.expect(&TokenKind::RParen, " to close enum pattern");
                    EnumPatPayload::Tuple(fields)
                } else if !self.cur_has_newline() && self.check(&TokenKind::LBrace) {
                    let (fields, has_rest) = self.parse_struct_pat_fields();
                    EnumPatPayload::Struct { fields, has_rest }
                } else {
                    EnumPatPayload::Unit
                };
                Pattern {
                    kind: PatternKind::EnumShorthand { name, payload },
                    span: dot.span.merge(self.prev_span()),
                }
            }
            TokenKind::DotDot | TokenKind::DotDotEq => {
                let inclusive = matches!(self.bump().kind, TokenKind::DotDotEq);
                let end = self.parse_pattern_bound();
                Pattern {
                    span: start.merge(end.span),
                    kind: PatternKind::Range { start: None, end: Some(Box::new(end)), inclusive },
                }
            }
            TokenKind::Minus => {
                let _ = self.bump();
                let lit_pat = self.parse_literal_pattern(start, true);
                self.maybe_pattern_range(lit_pat)
            }
            TokenKind::Int { .. }
            | TokenKind::Float { .. }
            | TokenKind::String(_)
            | TokenKind::RawString { .. }
            | TokenKind::Char(_)
            | TokenKind::True
            | TokenKind::False => {
                let lit_pat = self.parse_literal_pattern(start, false);
                self.maybe_pattern_range(lit_pat)
            }
            TokenKind::LParen => {
                let _ = self.bump();
                self.delim_depth += 1;
                let mut elems = Vec::new();
                while !self.check(&TokenKind::RParen) && !self.at_eof() {
                    let before = self.pos;
                    elems.push(self.parse_pattern());
                    if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                        if self.pos == before {
                            let _ = self.bump();
                        } else {
                            self.error_expected("`,` or `)` in tuple pattern");
                            break;
                        }
                    }
                }
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let end = self
                    .expect(&TokenKind::RParen, " to close tuple pattern")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                Pattern {
                    kind: PatternKind::Tuple(elems),
                    span: start.merge(end),
                }
            }
            TokenKind::LBracket => {
                let _ = self.bump();
                self.delim_depth += 1;
                let mut elems = Vec::new();
                while !self.check(&TokenKind::RBracket) && !self.at_eof() {
                    let before = self.pos;
                    elems.push(self.parse_pattern());
                    if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RBracket) {
                        if self.pos == before {
                            let _ = self.bump();
                        } else {
                            self.error_expected("`,` or `]` in slice pattern");
                            break;
                        }
                    }
                }
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let end = self
                    .expect(&TokenKind::RBracket, " to close slice pattern")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                Pattern {
                    kind: PatternKind::Slice(elems),
                    span: start.merge(end),
                }
            }
            TokenKind::Ident(_) | TokenKind::Take | TokenKind::Test => {
                let Some(path) = self.parse_path(false) else {
                    return Pattern {
                        kind: PatternKind::Error,
                        span: start,
                    };
                };
                if !self.cur_has_newline() && self.eat(&TokenKind::LParen).is_some() {
                    self.delim_depth += 1;
                    let mut fields = Vec::new();
                    while !self.check(&TokenKind::RParen) && !self.at_eof() {
                        let before = self.pos;
                        fields.push(self.parse_pattern());
                        if self.eat(&TokenKind::Comma).is_none()
                            && !self.check(&TokenKind::RParen)
                        {
                            if self.pos == before {
                                let _ = self.bump();
                            } else {
                                self.error_expected("`,` or `)` in tuple struct pattern");
                                break;
                            }
                        }
                    }
                    self.delim_depth = self.delim_depth.saturating_sub(1);
                    let end = self
                        .expect(&TokenKind::RParen, " to close tuple struct pattern")
                        .map(|t| t.span)
                        .unwrap_or_else(|| self.prev_span());
                    Pattern {
                        kind: PatternKind::TupleStruct { path, fields },
                        span: start.merge(end),
                    }
                } else if !self.cur_has_newline() && self.check(&TokenKind::LBrace) {
                    let (fields, has_rest) = self.parse_struct_pat_fields();
                    Pattern {
                        kind: PatternKind::Struct {
                            path,
                            fields,
                            has_rest,
                        },
                        span: start.merge(self.prev_span()),
                    }
                } else if matches!(self.cur_kind(), TokenKind::DotDot | TokenKind::DotDotEq) {
                    self.maybe_pattern_range(Pattern {
                        span: path.span,
                        kind: PatternKind::Path(path),
                    })
                } else if path.segments.len() == 1 {
                    let name = path.segments[0].ident.clone();
                    let subpattern = if self.eat(&TokenKind::At).is_some() {
                        Some(Box::new(self.parse_single_pattern()))
                    } else {
                        None
                    };
                    let end = subpattern.as_ref().map(|s| s.span).unwrap_or(name.span);
                    Pattern {
                        kind: PatternKind::Ident {
                            is_mut: false,
                            name,
                            subpattern,
                        },
                        span: start.merge(end),
                    }
                } else {
                    let span = path.span;
                    Pattern {
                        kind: PatternKind::Path(path),
                        span,
                    }
                }
            }
            _ => {
                self.error_expected_name("pattern");
                if !matches!(
                    self.cur_kind(),
                    TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::FatArrow
                        | TokenKind::Comma
                        | TokenKind::Eof
                ) {
                    let _ = self.bump();
                }
                Pattern {
                    kind: PatternKind::Error,
                    span: start,
                }
            }
        }
    }

    pub(crate) fn parse_literal_pattern(&mut self, start: Span, negated: bool) -> Pattern {
        let lit = match self.cur_kind().clone() {
            TokenKind::Int { base, text, suffix } => {
                let _ = self.bump();
                Literal::Int { base, text, suffix }
            }
            TokenKind::Float { text, suffix } => {
                let _ = self.bump();
                Literal::Float { text, suffix }
            }
            TokenKind::String(s) => {
                let _ = self.bump();
                let s = if self.edition == crate::Edition::V05 {
                    crate::lexer::unescape_v05_braces(s)
                } else {
                    s
                };
                Literal::String(s)
            }
            TokenKind::RawString { hashes, value } => {
                let _ = self.bump();
                Literal::RawString { hashes, value }
            }
            TokenKind::Char(c) => {
                let _ = self.bump();
                Literal::Char(c)
            }
            TokenKind::True => {
                let _ = self.bump();
                Literal::Bool(true)
            }
            TokenKind::False => {
                let _ = self.bump();
                Literal::Bool(false)
            }
            _ => {
                self.error_expected("literal in pattern");
                return Pattern {
                    kind: PatternKind::Error,
                    span: start,
                };
            }
        };
        Pattern {
            kind: PatternKind::Literal { lit, negated },
            span: start.merge(self.prev_span()),
        }
    }

    pub(crate) fn parse_pattern_bound(&mut self) -> Pattern {
        let end_start = self.cur_span();
        if self.eat(&TokenKind::Minus).is_some() {
            self.parse_literal_pattern(end_start, true)
        } else if matches!(self.cur_kind(), TokenKind::Ident(_) | TokenKind::Take | TokenKind::Test) {
            let path = self.parse_path(false).expect("identifier starts a path");
            Pattern { span: path.span, kind: PatternKind::Path(path) }
        } else {
            self.parse_literal_pattern(end_start, false)
        }
    }

    pub(crate) fn maybe_pattern_range(&mut self, start_pat: Pattern) -> Pattern {
        let inclusive = if self.eat(&TokenKind::DotDotEq).is_some() {
            true
        } else if self.eat(&TokenKind::DotDot).is_some() {
            false
        } else {
            return start_pat;
        };
        if !inclusive && matches!(self.cur_kind(), TokenKind::FatArrow | TokenKind::If | TokenKind::Pipe
            | TokenKind::Comma | TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace | TokenKind::Eq) {
            return Pattern {
                span: start_pat.span.merge(self.prev_span()),
                kind: PatternKind::Range { start: Some(Box::new(start_pat)), end: None, inclusive },
            };
        }
        let end_pat = self.parse_pattern_bound();
        let span = start_pat.span.merge(end_pat.span);
        Pattern {
            kind: PatternKind::Range {
                start: Some(Box::new(start_pat)),
                end: Some(Box::new(end_pat)),
                inclusive,
            },
            span,
        }
    }

    pub(crate) fn parse_struct_pat_fields(&mut self) -> (Vec<StructPatField>, bool) {
        let _ = self.expect(&TokenKind::LBrace, " to open struct pattern");
        self.delim_depth += 1;
        let mut fields = Vec::new();
        let mut has_rest = false;
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            if self.eat(&TokenKind::DotDot).is_some() {
                has_rest = true;
                let _ = self.eat(&TokenKind::Comma);
                break;
            }
            let f_start = self.cur_span();
            let is_mut = self.eat(&TokenKind::Mut).is_some();
            if let Some(name) = self.expect_ident(" for struct pattern field") {
                let pattern = if self.eat(&TokenKind::Colon).is_some() {
                    Some(self.parse_pattern())
                } else {
                    None
                };
                let span = f_start.merge(self.prev_span());
                fields.push(StructPatField {
                    name,
                    pattern,
                    is_mut,
                    span,
                });
            }
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or `}` in struct pattern");
                break;
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RBrace, " to close struct pattern");
        (fields, has_rest)
    }
}
