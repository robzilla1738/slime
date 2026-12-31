//! Lossless lexer for Slime producing exact byte spans and preserved trivia.

use slime_diagnostics::{Diagnostic, DiagnosticBag, FileId, Span};

use crate::token::{IntBase, Token, TokenKind, Trivia, TriviaKind};

/// Output of lexing a single Slime source file.
#[derive(Clone, Debug)]
pub struct LexResult {
    /// Non-trivia tokens terminated by a single [`TokenKind::Eof`] token whose
    /// `leading_trivia` captures any trailing whitespace or comments.
    pub tokens: Vec<Token>,
    /// Diagnostics emitted during lexing (never causes a panic).
    pub diagnostics: DiagnosticBag,
}

/// Lexes a Slime source string into tokens with exact spans and preserved trivia.
pub fn lex(file: FileId, source: &str) -> LexResult {
    lex_from_with_edition(file, source, 0, crate::Edition::V04)
}

/// Lexes a Slime source string under the given [`crate::Edition`].
pub fn lex_with_edition(file: FileId, source: &str, edition: crate::Edition) -> LexResult {
    lex_from_with_edition(file, source, 0, edition)
}

/// Start at a known token boundary under the given [`crate::Edition`].
pub(crate) fn lex_from_with_edition(
    file: FileId,
    source: &str,
    start: usize,
    edition: crate::Edition,
) -> LexResult {
    lex_for_parser(file, source, start, edition, TriviaMode::All)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TriviaMode {
    All,
    DocsOnly,
}

pub(crate) fn lex_for_parser(
    file: FileId,
    source: &str,
    start: usize,
    edition: crate::Edition,
    mode: TriviaMode,
) -> LexResult {
    let mut lexer = Lexer::new(file, source, edition);
    lexer.pos = start;
    let tokens = lexer.run(mode);
    LexResult {
        tokens,
        diagnostics: lexer.diagnostics,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrCtx {
    Interp(usize),
    Quote,
    RawQuote(usize),
    Char,
}

struct Lexer<'a> {
    file: FileId,
    source: &'a str,
    pos: usize,
    edition: crate::Edition,
    diagnostics: DiagnosticBag,
}

impl<'a> Lexer<'a> {
    fn new(file: FileId, source: &'a str, edition: crate::Edition) -> Self {
        Self {
            file,
            source,
            pos: 0,
            edition,
            diagnostics: DiagnosticBag::new(),
        }
    }

    #[inline]
    fn rest(&self) -> &'a str {
        self.source.get(self.pos..).unwrap_or("")
    }

    #[inline]
    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    #[inline]
    fn peek_second(&self) -> Option<char> {
        let mut chars = self.rest().chars();
        let _ = chars.next()?;
        chars.next()
    }

    #[inline]
    fn peek_third(&self) -> Option<char> {
        let mut chars = self.rest().chars();
        let _ = chars.next()?;
        let _ = chars.next()?;
        chars.next()
    }

    #[inline]
    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    #[inline]
    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }

    #[inline]
    fn span_from(&self, start: usize) -> Span {
        Span::from_usize(self.file, start, self.pos)
    }

    fn run(&mut self, mode: TriviaMode) -> Vec<Token> {
        let mut tokens = Vec::new();
        loop {
            let (leading_trivia, has_newline_before) = self.scan_trivia(mode);
            let start = self.pos;
            let Some(ch) = self.peek() else {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    span: self.span_from(start),
                    leading_trivia,
                    has_newline_before,
                });
                break;
            };

            let kind = self.scan_token(ch, start);
            let span = self.span_from(start);
            tokens.push(Token {
                kind,
                span,
                leading_trivia,
                has_newline_before,
            });
        }
        tokens
    }

    fn scan_trivia(&mut self, mode: TriviaMode) -> (Vec<Trivia>, bool) {
        let mut trivia = Vec::new();
        let mut has_newline = false;

        while let Some(ch) = self.peek() {
            let start = self.pos;
            // Always scan the same bytes, including unterminated comments and
            // embedded newlines. Only the lossless path needs their raw text.
            let kind = if ch == '\n' || ch == '\r' {
                let _ = self.bump();
                if ch == '\r' {
                    let _ = self.eat('\n');
                }
                has_newline = true;
                TriviaKind::Newline
            } else if ch.is_whitespace() {
                let rest = self.rest();
                self.pos += rest
                    .find(|c: char| c == '\n' || c == '\r' || !c.is_whitespace())
                    .unwrap_or(rest.len());
                TriviaKind::Whitespace
            } else if ch == '/' && self.peek_second() == Some('/') {
                let rest = self.rest();
                let kind = match self.peek_third() {
                    Some('/') if rest.as_bytes().get(3) != Some(&b'/') => TriviaKind::DocComment,
                    Some('!') => TriviaKind::InnerDocComment,
                    _ => TriviaKind::LineComment,
                };
                self.pos += rest.find(['\n', '\r']).unwrap_or(rest.len());
                kind
            } else if ch == '/' && self.peek_second() == Some('*') {
                has_newline |= self.scan_block_comment(start);
                TriviaKind::BlockComment
            } else {
                break;
            };
            if mode == TriviaMode::All || matches!(kind, TriviaKind::DocComment | TriviaKind::InnerDocComment) {
                trivia.push(Trivia {
                    kind,
                    span: self.span_from(start),
                    text: self.source[start..self.pos].to_owned(),
                });
            }
        }

        (trivia, has_newline)
    }

    fn scan_block_comment(&mut self, start: usize) -> bool {
        let _ = self.bump(); // '/'
        let _ = self.bump(); // '*'
        let mut depth = 1usize;
        let mut saw_newline = false;

        while let Some(ch) = self.bump() {
            if ch == '\n' || ch == '\r' {
                saw_newline = true;
            } else if ch == '/' && self.eat('*') {
                depth += 1;
            } else if ch == '*' && self.eat('/') {
                depth -= 1;
                if depth == 0 {
                    return saw_newline;
                }
            }
        }

        let span = self.span_from(start);
        self.diagnostics.push(
            Diagnostic::error("unterminated block comment")
                .with_code("E0002")
                .with_primary(span, "missing closing `*/`")
                .with_help("Slime supports nested `/* ... */` comments; ensure every `/*` is closed"),
        );
        saw_newline
    }

    fn scan_token(&mut self, ch: char, start: usize) -> TokenKind {
        if ch == 'r' && matches!(self.peek_second(), Some('"' | '#')) {
            if let Some(raw) = self.try_scan_raw_string(start) {
                return raw;
            }
        }
        if is_ident_start(ch) {
            return self.scan_ident_or_keyword();
        }
        if ch.is_ascii_digit() {
            return self.scan_number(start);
        }
        if ch == '"' {
            return self.scan_string(start);
        }
        if ch == '\'' {
            return self.scan_char(start);
        }

        let _ = self.bump();
        match ch {
            '(' => TokenKind::LParen,
            ')' => TokenKind::RParen,
            '{' => TokenKind::LBrace,
            '}' => TokenKind::RBrace,
            '[' => TokenKind::LBracket,
            ']' => TokenKind::RBracket,
            ',' => TokenKind::Comma,
            ';' => TokenKind::Semi,
            '@' => {
                if self.eat('!') {
                    TokenKind::AtBang
                } else {
                    TokenKind::At
                }
            }
            '?' => TokenKind::Question,
            '~' => TokenKind::Tilde,
            ':' => {
                if self.eat(':') {
                    let span = self.span_from(start);
                    self.diagnostics.push(
                        Diagnostic::error("`::` is not used in Slime")
                            .with_code("E0008")
                            .with_primary(span, "unexpected path separator `::`")
                            .with_help("use `.` for all module paths, associated functions, and enum variants"),
                    );
                    TokenKind::Dot
                } else {
                    TokenKind::Colon
                }
            }
            '.' => {
                if self.eat('.') {
                    if self.eat('=') {
                        TokenKind::DotDotEq
                    } else {
                        TokenKind::DotDot
                    }
                } else {
                    TokenKind::Dot
                }
            }
            '+' => {
                if self.eat('=') {
                    TokenKind::PlusEq
                } else {
                    TokenKind::Plus
                }
            }
            '-' => {
                if self.eat('>') {
                    TokenKind::Arrow
                } else if self.eat('=') {
                    TokenKind::MinusEq
                } else {
                    TokenKind::Minus
                }
            }
            '*' => {
                if self.eat('=') {
                    TokenKind::StarEq
                } else {
                    TokenKind::Star
                }
            }
            '/' => {
                if self.eat('=') {
                    TokenKind::SlashEq
                } else {
                    TokenKind::Slash
                }
            }
            '%' => {
                if self.eat('=') {
                    TokenKind::PercentEq
                } else {
                    TokenKind::Percent
                }
            }
            '=' => {
                if self.eat('=') {
                    TokenKind::EqEq
                } else if self.eat('>') {
                    TokenKind::FatArrow
                } else {
                    TokenKind::Eq
                }
            }
            '!' => {
                if self.eat('=') {
                    TokenKind::BangEq
                } else {
                    TokenKind::Bang
                }
            }
            '<' => {
                if self.eat('<') {
                    if self.eat('=') {
                        TokenKind::ShlEq
                    } else {
                        TokenKind::Shl
                    }
                } else if self.eat('=') {
                    TokenKind::LtEq
                } else {
                    TokenKind::Lt
                }
            }
            '>' => {
                if self.eat('>') {
                    if self.eat('=') {
                        TokenKind::ShrEq
                    } else {
                        TokenKind::Shr
                    }
                } else if self.eat('=') {
                    TokenKind::GtEq
                } else {
                    TokenKind::Gt
                }
            }
            '&' => {
                if self.eat('&') {
                    TokenKind::AmpAmp
                } else if self.eat('=') {
                    TokenKind::AmpEq
                } else {
                    TokenKind::Amp
                }
            }
            '|' => {
                if self.eat('|') {
                    TokenKind::PipePipe
                } else if self.eat('=') {
                    TokenKind::PipeEq
                } else {
                    TokenKind::Pipe
                }
            }
            '^' => {
                if self.eat('=') {
                    TokenKind::CaretEq
                } else {
                    TokenKind::Caret
                }
            }
            other => {
                let span = self.span_from(start);
                self.diagnostics.push(
                    Diagnostic::error(format!("unexpected character `{other}`"))
                        .with_code("E0001")
                        .with_primary(span, "unrecognized token"),
                );
                TokenKind::Error(other)
            }
        }
    }

    fn scan_ident_or_keyword(&mut self) -> TokenKind {
        // Identifiers are ASCII. The first non-ASCII byte always begins
        // a new scalar, so the next token still starts on a UTF-8 boundary.
        let rest = self.rest();
        let len = rest.bytes().position(|b| !is_ident_continue(char::from(b))).unwrap_or(rest.len());
        self.pos += len;
        let word = &rest[..len];
        if word == "_" {
            TokenKind::Underscore
        } else if let Some(kw) = TokenKind::keyword(word) {
            kw
        } else {
            TokenKind::Ident(word.to_owned())
        }
    }

    fn scan_number(&mut self, start: usize) -> TokenKind {
        // Check radix prefix for non-decimal integers.
        if self.peek() == Some('0') {
            match self.peek_second() {
                Some('x' | 'X') => return self.scan_radix_int(start, IntBase::Hex),
                Some('b' | 'B') => return self.scan_radix_int(start, IntBase::Binary),
                Some('o' | 'O') => return self.scan_radix_int(start, IntBase::Octal),
                _ => {}
            }
        }

        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() || ch == '_' {
                let _ = self.bump();
            } else {
                break;
            }
        }

        let mut is_float = false;

        // Fractional part: only when `.` is followed by an ASCII digit so
        // `0..10`, `12..=14`, and `1.max(2)` remain distinct tokens.
        if self.peek() == Some('.') && self.peek_second().is_some_and(|c| c.is_ascii_digit()) {
            is_float = true;
            let _ = self.bump(); // '.'
            while let Some(ch) = self.peek() {
                if ch.is_ascii_digit() || ch == '_' {
                    let _ = self.bump();
                } else {
                    break;
                }
            }
        }

        // Exponent part (`e`/`E` followed by optional `+`/`-` and digits).
        if matches!(self.peek(), Some('e' | 'E')) {
            is_float = true;
            let _ = self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                let _ = self.bump();
            }
            let exp_start = self.pos;
            while let Some(ch) = self.peek() {
                if ch.is_ascii_digit() || ch == '_' {
                    let _ = self.bump();
                } else {
                    break;
                }
            }
            if !self
                .source
                .get(exp_start..self.pos)
                .unwrap_or("")
                .chars()
                .any(|c| c.is_ascii_digit())
            {
                let span = self.span_from(start);
                self.diagnostics.push(
                    Diagnostic::error("expected at least one digit in floating-point exponent")
                        .with_code("E0005")
                        .with_primary(span, "incomplete exponent"),
                );
            }
        }

        let num_end = self.pos;
        let text = self.source.get(start..num_end).unwrap_or("").to_owned();
        let suffix = self.scan_numeric_suffix();

        if let Some(ref suf) = suffix {
            if matches!(suf.as_str(), "f16" | "bf16" | "f32" | "f64") {
                is_float = true;
            }
        }

        if is_float {
            TokenKind::Float { text, suffix }
        } else {
            TokenKind::Int {
                base: IntBase::Decimal,
                text,
                suffix,
            }
        }
    }

    fn scan_radix_int(&mut self, start: usize, base: IntBase) -> TokenKind {
        let _ = self.bump(); // '0'
        let _ = self.bump(); // 'x'/'b'/'o'
        let digits_start = self.pos;
        let mut saw_digit = false;
        let mut invalid_digit = None;

        while let Some(ch) = self.peek() {
            if ch == '_' {
                let _ = self.bump();
                continue;
            }
            let valid = match base {
                IntBase::Binary => matches!(ch, '0' | '1'),
                IntBase::Octal => matches!(ch, '0'..='7'),
                IntBase::Hex => ch.is_ascii_hexdigit(),
                IntBase::Decimal => ch.is_ascii_digit(),
            };
            if valid {
                saw_digit = true;
                let _ = self.bump();
            } else if ch.is_ascii_digit() {
                if invalid_digit.is_none() {
                    invalid_digit = Some(ch);
                }
                let _ = self.bump();
            } else {
                break;
            }
        }

        let text = self
            .source
            .get(digits_start..self.pos)
            .unwrap_or("")
            .to_owned();
        let suffix = self.scan_numeric_suffix();
        let span = self.span_from(start);

        if let Some(bad) = invalid_digit {
            self.diagnostics.push(
                Diagnostic::error(format!("invalid digit `{bad}` for integer literal"))
                    .with_code("E0006")
                    .with_primary(span, format!("not valid in {} literal", base.prefix())),
            );
        } else if !saw_digit {
            self.diagnostics.push(
                Diagnostic::error("expected digits after integer radix prefix")
                    .with_code("E0006")
                    .with_primary(span, "missing digits"),
            );
        }

        TokenKind::Int { base, text, suffix }
    }

    fn scan_numeric_suffix(&mut self) -> Option<String> {
        let start = self.pos;
        let first = self.peek()?;
        if !is_ident_start(first) {
            return None;
        }
        let _ = self.bump();
        while let Some(ch) = self.peek() {
            if is_ident_continue(ch) {
                let _ = self.bump();
            } else {
                break;
            }
        }
        let suf = self.source.get(start..self.pos).unwrap_or("");
        Some(suf.to_owned())
    }

    fn scan_string(&mut self, start: usize) -> TokenKind {
        let _ = self.bump(); // opening '"'
        let mut value = String::new();
        let mut closed = false;
        let interpolate = self.edition == crate::Edition::V05;
        let mut stack: Vec<StrCtx> = Vec::new();

        while let Some(ch) = self.bump() {
            match stack.last_mut() {
                None => match ch {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\\' => {
                        if let Some(escaped) = self.scan_escape(start) {
                            if interpolate && matches!(escaped, '{' | '}') {
                                value.push(escaped);
                            }
                            value.push(escaped);
                        }
                    }
                    '{' if interpolate => {
                        if self.eat('{') {
                            value.push_str("{{");
                        } else {
                            value.push('{');
                            stack.push(StrCtx::Interp(1));
                        }
                    }
                    '}' if interpolate => {
                        if self.eat('}') {
                            value.push_str("}}");
                        } else {
                            value.push('}');
                        }
                    }
                    other => value.push(other),
                },
                Some(StrCtx::Interp(depth)) => match ch {
                    'r' if matches!(self.peek(), Some('"' | '#'))
                        && !self
                            .source
                            .get(..self.pos.saturating_sub(1))
                            .and_then(|s| s.chars().next_back())
                            .is_some_and(is_ident_continue) =>
                    {
                        let saved = self.pos;
                        let mut hashes = 0usize;
                        while self.eat('#') {
                            hashes += 1;
                        }
                        if self.eat('"') {
                            value.push('r');
                            for _ in 0..hashes {
                                value.push('#');
                            }
                            value.push('"');
                            stack.push(StrCtx::RawQuote(hashes));
                        } else {
                            self.pos = saved;
                            value.push('r');
                        }
                    }
                    '"' => {
                        value.push('"');
                        stack.push(StrCtx::Quote);
                    }
                    '\'' => {
                        value.push('\'');
                        stack.push(StrCtx::Char);
                    }
                    '{' => {
                        value.push('{');
                        *depth += 1;
                    }
                    '}' => {
                        value.push('}');
                        *depth -= 1;
                        if *depth == 0 {
                            let _ = stack.pop();
                        }
                    }
                    '\\' => {
                        if let Some(escaped) = self.scan_escape(start) {
                            if interpolate && matches!(escaped, '{' | '}') {
                                value.push(escaped);
                            }
                            value.push(escaped);
                        }
                    }
                    other => value.push(other),
                },
                Some(StrCtx::Quote) => match ch {
                    '"' => {
                        value.push('"');
                        let _ = stack.pop();
                    }
                    '\\' => {
                        value.push('\\');
                        if let Some(next) = self.bump() {
                            value.push(next);
                            if next == 'u' && self.eat('{') {
                                value.push('{');
                                while let Some(h) = self.bump() {
                                    value.push(h);
                                    if h == '}' {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    '{' => {
                        if self.eat('{') {
                            value.push_str("{{");
                        } else {
                            value.push('{');
                            stack.push(StrCtx::Interp(1));
                        }
                    }
                    '}' => {
                        if self.eat('}') {
                            value.push_str("}}");
                        } else {
                            value.push('}');
                        }
                    }
                    other => value.push(other),
                },
                Some(StrCtx::RawQuote(hashes)) => {
                    value.push(ch);
                    if ch == '"' {
                        let mut matched = 0usize;
                        while matched < *hashes && self.eat('#') {
                            value.push('#');
                            matched += 1;
                        }
                        if matched == *hashes {
                            let _ = stack.pop();
                        }
                    }
                }
                Some(StrCtx::Char) => match ch {
                    '\'' => {
                        value.push('\'');
                        let _ = stack.pop();
                    }
                    '\\' => {
                        value.push('\\');
                        if let Some(next) = self.bump() {
                            value.push(next);
                            if next == 'u' && self.eat('{') {
                                value.push('{');
                                while let Some(h) = self.bump() {
                                    value.push(h);
                                    if h == '}' {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    other => value.push(other),
                },
            }
        }

        if !closed {
            let span = self.span_from(start);
            self.diagnostics.push(
                Diagnostic::error("unterminated string literal")
                    .with_code("E0003")
                    .with_primary(span, "missing closing `\"`"),
            );
        }

        TokenKind::String(value)
    }

    fn scan_char(&mut self, start: usize) -> TokenKind {
        let _ = self.bump(); // opening '\''
        if let Some(ch) = self.peek() {
            if is_ident_start(ch) {
                let mut end = self.pos + ch.len_utf8();
                for c in self.source[end..].chars() {
                    if is_ident_continue(c) {
                        end += c.len_utf8();
                    } else {
                        break;
                    }
                }
                if !self.source[end..].starts_with('\'') {
                    let name = self.source[self.pos..end].to_owned();
                    self.pos = end;
                    return TokenKind::Label(name);
                }
            }
        }
        let value = match self.bump() {
            Some('\\') => self.scan_escape(start).unwrap_or('\0'),
            Some('\'') | None => {
                let span = self.span_from(start);
                self.diagnostics.push(
                    Diagnostic::error("empty or unterminated character literal")
                        .with_code("E0004")
                        .with_primary(span, "expected a single character"),
                );
                return TokenKind::Char('\0');
            }
            Some(ch) => ch,
        };

        if !self.eat('\'') {
            while let Some(ch) = self.peek() {
                if ch == '\'' {
                    let _ = self.bump();
                    break;
                }
                if ch == '\n' || ch == '\r' {
                    break;
                }
                let _ = self.bump();
            }
            let span = self.span_from(start);
            self.diagnostics.push(
                Diagnostic::error("unterminated or multi-character literal")
                    .with_code("E0004")
                    .with_primary(span, "expected closing `'` after one character"),
            );
        }

        TokenKind::Char(value)
    }

    fn scan_escape(&mut self, lit_start: usize) -> Option<char> {
        let esc_start = self.pos.saturating_sub(1);
        let ch = self.bump()?;
        match ch {
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            '\\' => Some('\\'),
            '"' => Some('"'),
            '\'' => Some('\''),
            '0' => Some('\0'),
            'x' => {
                let h1 = self.bump();
                let h2 = self.bump();
                let hex = match (h1, h2) {
                    (Some(a), Some(b)) => {
                        let mut s = String::with_capacity(2);
                        s.push(a);
                        s.push(b);
                        u8::from_str_radix(&s, 16).ok()
                    }
                    _ => None,
                };
                match hex {
                    Some(byte) if byte <= 0x7F => Some(byte as char),
                    _ => {
                        self.diagnostics.push(
                            Diagnostic::error("invalid `\\x` escape sequence")
                                .with_code("E0007")
                                .with_primary(
                                    self.span_from(esc_start),
                                    "expected two hex digits in range 00..=7f",
                                ),
                        );
                        None
                    }
                }
            }
            'u' => {
                if !self.eat('{') {
                    self.diagnostics.push(
                        Diagnostic::error("invalid unicode escape sequence")
                            .with_code("E0007")
                            .with_primary(self.span_from(esc_start), "expected `{` after `\\u`"),
                    );
                    return None;
                }
                let hex_start = self.pos;
                while let Some(c) = self.peek() {
                    if c == '}' || c == '\n' || c == '"' {
                        break;
                    }
                    let _ = self.bump();
                }
                let hex = self.source.get(hex_start..self.pos).unwrap_or("");
                let closed = self.eat('}');
                let parsed = if closed && !hex.is_empty() && hex.len() <= 6 {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else {
                    None
                };
                if parsed.is_none() {
                    self.diagnostics.push(
                        Diagnostic::error("invalid unicode scalar escape")
                            .with_code("E0007")
                            .with_primary(
                                self.span_from(esc_start),
                                "expected `\\u{HEX}` with a valid Unicode scalar value",
                            ),
                    );
                }
                parsed
            }
            other => {
                let _ = lit_start;
                self.diagnostics.push(
                    Diagnostic::error(format!("unknown escape sequence `\\{other}`"))
                        .with_code("E0007")
                        .with_primary(self.span_from(esc_start), "unsupported escape"),
                );
                None
            }
        }
    }
    fn try_scan_raw_string(&mut self, start: usize) -> Option<TokenKind> {
        let saved = self.pos;
        let _ = self.bump(); // 'r'
        let mut hashes = 0usize;
        while self.eat('#') {
            hashes += 1;
        }
        if !self.eat('"') {
            self.pos = saved;
            return None;
        }
        let body_start = self.pos;
        let mut closed = false;
        let mut content_end = self.pos;

        while let Some(ch) = self.bump() {
            if ch == '"' {
                let candidate_end = self.pos - 1;
                let mut matched = 0usize;
                while matched < hashes && self.eat('#') {
                    matched += 1;
                }
                if matched == hashes {
                    content_end = candidate_end;
                    closed = true;
                    break;
                }
            }
        }

        if !closed {
            content_end = self.pos;
            let span = self.span_from(start);
            self.diagnostics.push(
                Diagnostic::error("unterminated raw string literal")
                    .with_code("E0003")
                    .with_primary(span, "missing closing quote and matching `#` delimiters"),
            );
        }

        let value = self
            .source
            .get(body_start..content_end)
            .unwrap_or("")
            .to_owned();
        Some(TokenKind::RawString {
            hashes: u8::try_from(hashes).unwrap_or(u8::MAX),
            value,
        })
    }
}

#[inline]
fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphabetic()
}

#[inline]
fn is_ident_continue(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphanumeric()
}

/// Decodes Edition 0.5 doubled literal braces (`{{`/`}}`) back to `{`/`}` for
/// non-interpolated string token positions (patterns, test names, extern ABIs).
pub(crate) fn unescape_v05_braces(s: String) -> String {
    if !s.contains("{{") && !s.contains("}}") {
        return s;
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if (ch == '{' || ch == '}') && chars.peek() == Some(&ch) {
            let _ = chars.next();
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> (Vec<TokenKind>, usize) {
        let res = lex(FileId(0), src);
        let errs = res.diagnostics.error_count();
        let k = res
            .tokens
            .into_iter()
            .filter(|t| t.kind != TokenKind::Eof)
            .map(|t| t.kind)
            .collect();
        (k, errs)
    }

    #[test]
    fn lexes_nested_block_and_doc_comments() {
        let src = "/// doc\n/* outer /* inner */ still outer */ fn main() // line\n{}";
        let res = lex(FileId(0), src);
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        assert_eq!(res.tokens[0].kind, TokenKind::Fn);
        assert_eq!(res.tokens[0].leading_trivia.len(), 4);
        assert_eq!(res.tokens[0].leading_trivia[0].kind, TriviaKind::DocComment);
        assert_eq!(res.tokens[0].leading_trivia[1].kind, TriviaKind::Newline);
        assert_eq!(res.tokens[0].leading_trivia[2].kind, TriviaKind::BlockComment);
        assert_eq!(res.tokens[0].leading_trivia[3].kind, TriviaKind::Whitespace);
        assert!(res.tokens[4].has_newline_before);
        assert_eq!(res.tokens[4].kind, TokenKind::LBrace);
    }

    #[test]
    fn lexes_numbers_ranges_and_suffixes_accurately() {
        let (k, errs) = kinds("0..10 12..=14 10u32 1.5f32 0xff_00 0b1010 0o755 1e-4 5.max");
        assert_eq!(errs, 0);
        assert_eq!(
            k,
            vec![
                TokenKind::Int { base: IntBase::Decimal, text: "0".into(), suffix: None },
                TokenKind::DotDot,
                TokenKind::Int { base: IntBase::Decimal, text: "10".into(), suffix: None },
                TokenKind::Int { base: IntBase::Decimal, text: "12".into(), suffix: None },
                TokenKind::DotDotEq,
                TokenKind::Int { base: IntBase::Decimal, text: "14".into(), suffix: None },
                TokenKind::Int { base: IntBase::Decimal, text: "10".into(), suffix: Some("u32".into()) },
                TokenKind::Float { text: "1.5".into(), suffix: Some("f32".into()) },
                TokenKind::Int { base: IntBase::Hex, text: "ff_00".into(), suffix: None },
                TokenKind::Int { base: IntBase::Binary, text: "1010".into(), suffix: None },
                TokenKind::Int { base: IntBase::Octal, text: "755".into(), suffix: None },
                TokenKind::Float { text: "1e-4".into(), suffix: None },
                TokenKind::Int { base: IntBase::Decimal, text: "5".into(), suffix: None },
                TokenKind::Dot,
                TokenKind::Ident("max".into()),
            ]
        );
    }

    #[test]
    fn lexes_strings_escapes_and_reports_errors_without_panicking() {
        let (k, errs) = kinds("\"hi\\n\\t\\x41\\u{2603}\" 'a' '\\''");
        assert_eq!(errs, 0);
        assert_eq!(
            k,
            vec![
                TokenKind::String("hi\n\tA\u{2603}".into()),
                TokenKind::Char('a'),
                TokenKind::Char('\''),
            ]
        );

        for bad in [
            "/* unclosed /* nested */",
            "\"unterminated",
            "\"bad \\q escape\"",
            "0x 0b2 1e+",
            "$",
            "'ab'",
            "''",
            "\"\\u{ZZZZ}\"",
        ] {
            let res = lex(FileId(0), bad);
            assert!(res.diagnostics.has_errors(), "expected error for: {bad}");
        }
    }

    #[test]
    fn lexes_loop_labels_without_breaking_char_literals() {
        let (k, errs) = kinds("'outer: for i in 0..3 { break 'outer } 'a");
        assert_eq!(errs, 0);
        assert_eq!(k[0], TokenKind::Label("outer".into()));
        assert_eq!(k[1], TokenKind::Colon);
        assert_eq!(k[10], TokenKind::Label("outer".into()));
        assert_eq!(k[12], TokenKind::Label("a".into()));
        let (kc, ec) = kinds("'a' '\\n' '\\''");
        assert_eq!(ec, 0);
        assert_eq!(kc, vec![TokenKind::Char('a'), TokenKind::Char('\n'), TokenKind::Char('\'')]);
    }

    #[test]
    fn edition_05_unicode_and_hex_brace_escapes_stay_literal() {
        for (src, expected) in [
            (r#"fn f() -> str { "\u{7b}" }"#, "{"),
            (r#"fn f() -> str { "\u{7d}" }"#, "}"),
            (r#"fn f() -> str { "\x7b" }"#, "{"),
            (r#"fn f() -> str { "\x7d" }"#, "}"),
            (r#"fn f() -> str { "\u{007b}x\u{007d}" }"#, "{x}"),
        ] {
            let parsed = crate::parse_with_edition(FileId(0), src, crate::Edition::V05);
            assert!(
                !parsed.diagnostics.has_errors(),
                "unexpected errors for {src}: {:?}",
                parsed.diagnostics.as_slice()
            );
            let crate::ast::ItemKind::Fn(f) = &parsed.module.items[0].kind else {
                panic!("expected fn");
            };
            let Some(crate::ast::ExprKind::Literal(crate::ast::Literal::String(val))) =
                f.body.as_ref().and_then(|b| b.tail.as_ref()).map(|e| &e.kind)
            else {
                panic!("expected literal string for {src}, got {:?}", f.body);
            };
            assert_eq!(val, expected, "source: {src}");
        }

        // Mixed escaped unicode brace + interpolations + literal `{{b}}`.
        let mixed = r#"fn f(a: i32, c: i32) -> String { "\u{7b}{a}{{b}}{c}\u{7d}" }"#;
        let parsed = crate::parse_with_edition(FileId(0), mixed, crate::Edition::V05);
        assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics.as_slice());

        // Pattern string with `\u{7b}` matches literal `{`.
        let pat_src = r#"fn f(s: str) -> i32 { match s { "\u{7b}" => 1, _ => 0 } }"#;
        let pat_parsed = crate::parse_with_edition(FileId(0), pat_src, crate::Edition::V05);
        assert!(!pat_parsed.diagnostics.has_errors(), "{:?}", pat_parsed.diagnostics.as_slice());
        let crate::ast::ItemKind::Fn(pf) = &pat_parsed.module.items[0].kind else {
            panic!("expected fn");
        };
        let Some(crate::ast::ExprKind::Match { arms, .. }) =
            pf.body.as_ref().and_then(|b| b.tail.as_ref()).map(|e| &e.kind)
        else {
            panic!("expected match");
        };
        let crate::ast::PatternKind::Literal {
            lit: crate::ast::Literal::String(pat_val),
            ..
        } = &arms[0].pattern.kind
        else {
            panic!("expected literal string pattern");
        };
        assert_eq!(pat_val, "{");

        // Negative controls: unescaped `{x}` still interpolates; `\\u{7b}` is literal `\\u` + `{7b}` (error).
        let interp = crate::parse_with_edition(
            FileId(0),
            r#"fn f(x: i32) -> String { "{x}" }"#,
            crate::Edition::V05,
        );
        assert!(!interp.diagnostics.has_errors());
        let crate::ast::ItemKind::Fn(fi) = &interp.module.items[0].kind else {
            panic!("expected fn");
        };
        assert!(matches!(
            fi.body.as_ref().and_then(|b| b.tail.as_ref()).map(|e| &e.kind),
            Some(crate::ast::ExprKind::FormatString { .. })
        ));
        let escaped_bs = crate::parse_with_edition(
            FileId(0),
            r#"fn f() -> String { "\\u{7b}" }"#,
            crate::Edition::V05,
        );
        let crate::ast::ItemKind::Fn(fb) = &escaped_bs.module.items[0].kind else {
            panic!("expected fn");
        };
        assert!(
            matches!(
                fb.body.as_ref().and_then(|b| b.tail.as_ref()).map(|e| &e.kind),
                Some(crate::ast::ExprKind::FormatString { parts })
                    if matches!(parts.first(), Some(crate::ast::FormatPart::Literal(s)) if s == r"\u")
            ),
            "expected `\\\\u{{7b}}` to interpolate `{{7b}}`, got {:?}",
            fb.body
        );
        let escaped_bs_bad = crate::parse_with_edition(
            FileId(0),
            r#"fn f() -> String { "\\u{7b +}" }"#,
            crate::Edition::V05,
        );
        assert!(escaped_bs_bad.diagnostics.has_errors(), "expected error for `\\\\u{{7b +}}`");
    }
}
