# E09 readability rating packet (20-function sample)

Sample: 20 production functions drawn with fixed seed `0xE09` from the 47 functions present in the final working Slime package `translated/slime/` (`token`, `ast`, `fmt_spec`, `lexer`, `lib`). Each entry gives the original Rust source function and the resulting Slime function. Function bodies are shown as written; doc comments are omitted from code blocks for length. The packet does not mark which functions were mechanical output and which were repaired.

Reader: please score each row and the sample on the 1-5 rubric in `rubric.md`; record totals in `score_sheet.md` / `score_sheet.json`. Do not read `baseline/mech/` or `results/` before scoring.

## 1. `ast.rs` :: `as_ident` (Rust line 554, Slime line 521)

**Original Rust**
```rust
/// Returns the simple name if this path has a single unparameterized segment.
    pub fn as_ident(&self) -> Option<&Ident> {
        if self.segments.len() == 1 && self.segments[0].generics.is_empty() {
            Some(&self.segments[0].ident)
        } else {
            None
        }
    }
```

**Translated Slime**
```slime
pub fn as_ident(self) -> Option<view Ident> from self {
        if self.segments.len() == 1 && self.segments[0].generics.is_empty() {
            Some(self.segments[0].ident)
        } else {
            None
        }
    }
```

## 2. `ast.rs` :: `as_str` (Rust line 744, Slime line 703)

**Original Rust**
```rust
/// Source operator spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Assign => "=",
            Self::AddAssign => "+=",
            Self::SubAssign => "-=",
            Self::MulAssign => "*=",
            Self::DivAssign => "/=",
            Self::RemAssign => "%=",
            Self::BitAndAssign => "&=",
            Self::BitOrAssign => "|=",
            Self::BitXorAssign => "^=",
            Self::ShlAssign => "<<=",
            Self::ShrAssign => ">>=",
        }
    }
```

**Translated Slime**
```slime
pub  fn as_str(self) ->  str {
        match self {
            AssignOp.Assign => "=",
            AssignOp.AddAssign => "+=",
            AssignOp.SubAssign => "-=",
            AssignOp.MulAssign => "*=",
            AssignOp.DivAssign => "/=",
            AssignOp.RemAssign => "%=",
            AssignOp.BitAndAssign => "&=",
            AssignOp.BitOrAssign => "|=",
            AssignOp.BitXorAssign => "^=",
            AssignOp.ShlAssign => "<<=",
            AssignOp.ShrAssign => ">>=",
        }
    }
```

## 3. `ast.rs` :: `as_str` (Rust line 774, Slime line 733)

**Original Rust**
```rust
/// Source operator spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Neg => "-",
            Self::Not => "!",
            Self::BitNot => "~",
        }
    }
```

**Translated Slime**
```slime
pub  fn as_str(self) ->  str {
        match self {
            UnaryOp.Neg => "-",
            UnaryOp.Not => "!",
            UnaryOp.BitNot => "~",
        }
    }
```

## 4. `ast.rs` :: `as_str` (Rust line 831, Slime line 790)

**Original Rust**
```rust
/// Source operator spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Or => "||",
            Self::And => "&&",
            Self::BitOr => "|",
            Self::BitXor => "^",
            Self::BitAnd => "&",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
        }
    }
```

**Translated Slime**
```slime
pub  fn as_str(self) ->  str {
        match self {
            BinaryOp.Or => "||",
            BinaryOp.And => "&&",
            BinaryOp.BitOr => "|",
            BinaryOp.BitXor => "^",
            BinaryOp.BitAnd => "&",
            BinaryOp.Eq => "==",
            BinaryOp.Ne => "!=",
            BinaryOp.Lt => "<",
            BinaryOp.Le => "<=",
            BinaryOp.Gt => ">",
            BinaryOp.Ge => ">=",
            BinaryOp.Shl => "<<",
            BinaryOp.Shr => ">>",
            BinaryOp.Add => "+",
            BinaryOp.Sub => "-",
            BinaryOp.Mul => "*",
            BinaryOp.Div => "/",
            BinaryOp.Rem => "%",
        }
    }
```

## 5. `ast.rs` :: `binding_power` (Rust line 856, Slime line 815)

**Original Rust**
```rust
/// Binding power `(left_bp, right_bp)` matching spec §1.5 (high to low):
    /// `* / %` > `+ -` > `<< >>` > `&` > `^` > `|` > (`.. ..=`) > `== != < <= > >=` > `&&` > `||`.
    pub const fn binding_power(self) -> (u8, u8) {
        match self {
            Self::Or => (1, 2),
            Self::And => (3, 4),
            Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge => (5, 6),
            // Range (7, 8) sits between comparison and bitwise OR in spec §1.5.
            Self::BitOr => (9, 10),
            Self::BitXor => (11, 12),
            Self::BitAnd => (13, 14),
            Self::Shl | Self::Shr => (15, 16),
            Self::Add | Self::Sub => (17, 18),
            Self::Mul | Self::Div | Self::Rem => (19, 20),
        }
    }
```

**Translated Slime**
```slime
pub  fn binding_power(self) -> (u8, u8) {
        match self {
            BinaryOp.Or => (1, 2),
            BinaryOp.And => (3, 4),
            BinaryOp.Eq | BinaryOp.Ne | BinaryOp.Lt | BinaryOp.Le | BinaryOp.Gt | BinaryOp.Ge => (5, 6),
            // Range (7, 8) sits between comparison and bitwise OR in spec §1.5.
            BinaryOp.BitOr => (9, 10),
            BinaryOp.BitXor => (11, 12),
            BinaryOp.BitAnd => (13, 14),
            BinaryOp.Shl | BinaryOp.Shr => (15, 16),
            BinaryOp.Add | BinaryOp.Sub => (17, 18),
            BinaryOp.Mul | BinaryOp.Div | BinaryOp.Rem => (19, 20),
        }
    }
```

## 6. `fmt_spec.rs` :: `parse` (Rust line 75, Slime line 75)

**Original Rust**
```rust
/// Parses a format specifier matching `[[fill]align][sign][0][width][.precision][type]`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() {
            return Err("empty format specifier after `:`".to_owned());
        }
        let mut out = Self::default();
        let mut rest = raw;

        let mut chars = rest.chars();
        if let Some(c0) = chars.next() {
            if let Some(c1) = chars.next() {
                if let Some(align) = parse_align(c1) {
                    if c0 == '{' || c0 == '}' {
                        return Err(format!("invalid fill character `{c0}` in format specifier `{raw}`"));
                    }
                    out.fill = c0;
                    out.align = Some(align);
                    rest = &rest[c0.len_utf8() + c1.len_utf8()..];
                } else if let Some(align) = parse_align(c0) {
                    out.align = Some(align);
                    rest = &rest[c0.len_utf8()..];
                }
            } else if let Some(align) = parse_align(c0) {
                out.align = Some(align);
                rest = &rest[c0.len_utf8()..];
            }
        }

        if let Some(after) = rest.strip_prefix('+') {
            out.plus = true;
            rest = after;
        }

        if let Some(after) = rest.strip_prefix('0') {
            if matches!(out.align, Some(FormatAlign::Left | FormatAlign::Center)) {
                return Err(format!(
                    "zero-pad flag `0` cannot be combined with `<` or `^` alignment in `{raw}`"
                ));
            }
            if !after.starts_with(|c: char| c.is_ascii_digit()) {
                return Err(format!("zero-pad flag `0` requires a positive width in `{raw}`"));
            }
            out.zero_pad = true;
            rest = after;
        }

        let w_len = rest
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if w_len > 0 {
            let w_str = &rest[..w_len];
            let w = w_str
                .parse::<u32>()
                .map_err(|_| format!("width `{w_str}` is out of range in format specifier `{raw}`"))?;
            if w == 0 || w > 1024 {
                return Err(format!(
                    "width `{w}` must be between 1 and 1024 in format specifier `{raw}`"
                ));
            }
            out.width = Some(w);
            rest = &rest[w_len..];
        }

        if let Some(after_dot) = rest.strip_prefix('.') {
            let p_len = after_dot
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            if p_len == 0 {
                return Err(format!("expected digits after `.` in format specifier `{raw}`"));
            }
            let p_str = &after_dot[..p_len];
            let p = p_str
                .parse::<u32>()
                .map_err(|_| format!("precision `{p_str}` is out of range in format specifier `{raw}`"))?;
            if p > 12 {
                return Err(format!(
                    "precision `{p}` must be between 0 and 12 in format specifier `{raw}`"
                ));
            }
            out.precision = Some(p);
            rest = &after_dot[p_len..];
        }

        if !rest.is_empty() {
            match rest {
                "x" => out.radix = FormatRadix::HexLower,
                "X" => out.radix = FormatRadix::HexUpper,
                "b" => out.radix = FormatRadix::Bin,
                _ => {
                    return Err(format!(
                        "invalid format specifier `{raw}` (expected `[[fill]align][+][0][width][.precision][x|X|b]`)"
                    ));
                }
            }
        }

        Ok(out)
    }
```

**Translated Slime**
```slime
pub fn parse(raw: str) -> Result<FormatSpec, String> {
        if raw.is_empty() {
            return Err(String.from("empty format specifier after `:`"))
        }
        let mut out = FormatSpec.default()
        let mut rest = raw
        let mut byte_off = 0usize

        let cs = rest.chars()
        if cs.len() > 0usize {
            let c0 = cs[0usize]
            let l0 = char_len(c0)
            if cs.len() > 1usize {
                let c1 = cs[1usize]
                let l1 = char_len(c1)
                match parse_align(c1) {
                    Some(align) => {
                        if c0 == '{' || c0 == '}' {
                            return Err("invalid fill character `{c0}` in format specifier `{raw}`".to_string())
                        }
                        out.fill = c0
                        out.align = Some(align)
                        byte_off += l0 + l1
                    },
                    None => {
                        match parse_align(c0) {
                            Some(align) => {
                                out.align = Some(align)
                                byte_off += l0
                            },
                            None => {},
                        }
                    },
                }
            } else {
                match parse_align(c0) {
                    Some(align) => {
                        out.align = Some(align)
                        byte_off += l0
                    },
                    None => {},
                }
            }
            rest = rest[byte_off..rest.len()]
        }

        match rest.strip_prefix("+") {
            Some(after) => {
                out.plus = true
                rest = after
            },
            None => {},
        }

        match rest.strip_prefix("0") {
            Some(after) => {
                let bad_align = match out.align {
                    Some(FormatAlign.Left) => true,
                    Some(FormatAlign.Center) => true,
                    _ => false,
                }
                if bad_align {
                    return Err("zero-pad flag `0` cannot be combined with `<` or `^` alignment in `{raw}`".to_string())
                }
                let ab = after.as_bytes()
                if ab.len() == 0usize || ab[0usize] < 48u8 || ab[0usize] > 57u8 {
                    return Err("zero-pad flag `0` requires a positive width in `{raw}`".to_string())
                }
                out.zero_pad = true
                rest = after
            },
            None => {},
        }

        let rb = rest.as_bytes()
        let mut w_len = 0usize
        while w_len < rb.len() && rb[w_len] >= 48u8 && rb[w_len] <= 57u8 {
            w_len += 1usize
        }
        if w_len > 0usize {
            let w_str = rest[0usize..w_len]
            let w = match w_str.parse.<u32>() {
                Ok(v) => v,
                Err(_) => {
                    return Err("width `{w_str}` is out of range in format specifier `{raw}`".to_string())
                },
            }
            if w == 0u32 || w > 1024u32 {
                return Err("width `{w}` must be between 1 and 1024 in format specifier `{raw}`".to_string())
            }
            out.width = Some(w)
            rest = rest[w_len..rest.len()]
        }

        match rest.strip_prefix(".") {
            Some(after_dot) => {
                let ab = after_dot.as_bytes()
                let mut p_len = 0usize
                while p_len < ab.len() && ab[p_len] >= 48u8 && ab[p_len] <= 57u8 {
                    p_len += 1usize
                }
                if p_len == 0usize {
                    return Err("expected digits after `.` in format specifier `{raw}`".to_string())
                }
                let p_str = after_dot[0usize..p_len]
                let p = match p_str.parse.<u32>() {
                    Ok(v) => v,
                    Err(_) => {
                        return Err("precision `{p_str}` is out of range in format specifier `{raw}`".to_string())
                    },
                }
                if p > 12u32 {
                    return Err("precision `{p}` must be between 0 and 12 in format specifier `{raw}`".to_string())
                }
                out.precision = Some(p)
                rest = after_dot[p_len..after_dot.len()]
            },
            None => {},
        }

        if !rest.is_empty() {
            match rest {
                "x" => out.radix = FormatRadix.HexLower,
                "X" => out.radix = FormatRadix.HexUpper,
                "b" => out.radix = FormatRadix.Bin,
                _ => {
                    return Err("invalid format specifier `{raw}` (expected `[[fill]align][+][0][width][.precision][x|X|b]`)".to_string())
                },
            }
        }

        Ok(out)
    }
```

## 7. `fmt_spec.rs` :: `parse_align` (Rust line 176, Slime line 223)

**Original Rust**
```rust
const fn parse_align(ch: char) -> Option<FormatAlign> {
    match ch {
        '<' => Some(FormatAlign::Left),
        '>' => Some(FormatAlign::Right),
        '^' => Some(FormatAlign::Center),
        _ => None,
    }
}
```

**Translated Slime**
```slime
fn parse_align(ch: char) -> Option<FormatAlign> {
    match ch {
        '<' => Some(FormatAlign.Left),
        '>' => Some(FormatAlign.Right),
        '^' => Some(FormatAlign.Center),
        _ => None,
    }
}
```

## 8. `lexer.rs` :: `eat` (Rust line 83, Slime line 87)

**Original Rust**
```rust
#[inline]
    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }
```

**Translated Slime**
```slime
fn eat(mut self, expected: char) -> bool {
        match self.peek() {
            Some(c) if c == expected => {
                self.pos += char_len(expected)
                true
            },
            _ => false,
        }
    }
```

## 9. `lexer.rs` :: `is_ident_start` (Rust line 795, Slime line 811)

**Original Rust**
```rust
#[inline]
fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphabetic()
}
```

**Translated Slime**
```slime
fn is_ident_start(ch: char) -> bool {
    ch == '_' || is_ascii_alpha_char(ch)
}
```

## 10. `lexer.rs` :: `peek_second` (Rust line 61, Slime line 62)

**Original Rust**
```rust
#[inline]
    fn peek_second(&self) -> Option<char> {
        let mut chars = self.rest().chars();
        let _ = chars.next()?;
        chars.next()
    }
```

**Translated Slime**
```slime
fn peek_second(self) -> Option<char> {
        let mut chars = self.rest().chars();
        let _ = chars.next()?;
        chars.next()
    }
```

## 11. `lexer.rs` :: `rest` (Rust line 51, Slime line 51)

**Original Rust**
```rust
#[inline]
    fn rest(&self) -> &'a str {
        self.source.get(self.pos..).unwrap_or("")
    }
```

**Translated Slime**
```slime
fn rest(self) -> str from self {
        self.source[self.pos..self.source.len()]
    }
```

## 12. `lexer.rs` :: `scan_block_comment` (Rust line 200, Slime line 208)

**Original Rust**
```rust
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
```

**Translated Slime**
```slime
fn scan_block_comment(mut self, start: usize) -> bool {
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
            Diagnostic.error("unterminated block comment")
                .with_code("E0002")
                .with_primary(span, "missing closing `*/`")
                .with_help("Slime supports nested `/* ... */` comments; ensure every `/*` is closed"),
        );
        saw_newline
    }
```

## 13. `lexer.rs` :: `scan_char` (Rust line 620, Slime line 624)

**Original Rust**
```rust
fn scan_char(&mut self, start: usize) -> TokenKind {
        let _ = self.bump(); // opening '\''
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
```

**Translated Slime**
```slime
fn scan_char(mut self, start: usize) -> TokenKind {
        let _ = self.bump(); // opening '\''
        let value = match self.bump() {
            Some('\\') => self.scan_escape(start).unwrap_or('\0'),
            Some('\'') | None => {
                let span = self.span_from(start);
                self.diagnostics.push(
                    Diagnostic.error("empty or unterminated character literal")
                        .with_code("E0004")
                        .with_primary(span, "expected a single character"),
                );
                return TokenKind.Char('\0');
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
                Diagnostic.error("unterminated or multi-character literal")
                    .with_code("E0004")
                    .with_primary(span, "expected closing `'` after one character"),
            );
        }

        TokenKind.Char(value)
    }
```

## 14. `lexer.rs` :: `scan_numeric_suffix` (Rust line 570, Slime line 574)

**Original Rust**
```rust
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
```

**Translated Slime**
```slime
fn scan_numeric_suffix(mut self) -> Option<String> {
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
        let suf = self.source[start..self.pos];
        Some(suf.to_string())
    }
```

## 15. `lexer.rs` :: `scan_radix_int` (Rust line 514, Slime line 522)

**Original Rust**
```rust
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
```

**Translated Slime**
```slime
fn scan_radix_int(mut self, start: usize, base: IntBase) -> TokenKind {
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
                IntBase.Binary => (match ch { '0' | '1' => true, _ => false }),
                IntBase.Octal => is_octal_char(ch),
                IntBase.Hex => is_ascii_hex_char(ch),
                IntBase.Decimal => is_ascii_digit_char(ch),
            };
            if valid {
                saw_digit = true;
                let _ = self.bump();
            } else if is_ascii_digit_char(ch) {
                if invalid_digit.is_none() {
                    invalid_digit = Some(ch);
                }
                let _ = self.bump();
            } else {
                break;
            }
        }

        let text = self.source[digits_start..self.pos].to_string();
        let suffix = self.scan_numeric_suffix();
        let span = self.span_from(start);

        if let Some(bad) = invalid_digit {
            self.diagnostics.push(
                Diagnostic.error("invalid digit `{bad}` for integer literal")
                    .with_code("E0006")
                    .with_primary(span, "not valid in {base.prefix()} literal"),
            );
        } else if !saw_digit {
            self.diagnostics.push(
                Diagnostic.error("expected digits after integer radix prefix")
                    .with_code("E0006")
                    .with_primary(span, "missing digits"),
            );
        }

        TokenKind.Int { base, text, suffix }
    }
```

## 16. `lexer.rs` :: `scan_trivia` (Rust line 124, Slime line 132)

**Original Rust**
```rust
fn scan_trivia(&mut self) -> (Vec<Trivia>, bool) {
        let mut trivia = Vec::new();
        let mut has_newline = false;

        while let Some(ch) = self.peek() {
            let start = self.pos;
            if ch == '\n' {
                let _ = self.bump();
                has_newline = true;
                trivia.push(Trivia {
                    kind: TriviaKind::Newline,
                    span: self.span_from(start),
                    text: "\n".to_owned(),
                });
            } else if ch == '\r' {
                let _ = self.bump();
                let _ = self.eat('\n');
                has_newline = true;
                let text = self.source.get(start..self.pos).unwrap_or("\r").to_owned();
                trivia.push(Trivia {
                    kind: TriviaKind::Newline,
                    span: self.span_from(start),
                    text,
                });
            } else if ch.is_whitespace() {
                while let Some(ws) = self.peek() {
                    if ws == '\n' || ws == '\r' || !ws.is_whitespace() {
                        break;
                    }
                    let _ = self.bump();
                }
                let text = self.source.get(start..self.pos).unwrap_or("").to_owned();
                trivia.push(Trivia {
                    kind: TriviaKind::Whitespace,
                    span: self.span_from(start),
                    text,
                });
            } else if ch == '/' && self.peek_second() == Some('/') {
                let kind = match self.peek_third() {
                    Some('/') if self.rest().as_bytes().get(3) != Some(&b'/') => {
                        TriviaKind::DocComment
                    }
                    Some('!') => TriviaKind::InnerDocComment,
                    _ => TriviaKind::LineComment,
                };
                while let Some(c) = self.peek() {
                    if c == '\n' || c == '\r' {
                        break;
                    }
                    let _ = self.bump();
                }
                let text = self.source.get(start..self.pos).unwrap_or("").to_owned();
                trivia.push(Trivia {
                    kind,
                    span: self.span_from(start),
                    text,
                });
            } else if ch == '/' && self.peek_second() == Some('*') {
                let saw_nl = self.scan_block_comment(start);
                if saw_nl {
                    has_newline = true;
                }
                let text = self.source.get(start..self.pos).unwrap_or("").to_owned();
                trivia.push(Trivia {
                    kind: TriviaKind::BlockComment,
                    span: self.span_from(start),
                    text,
                });
            } else {
                break;
            }
        }

        (trivia, has_newline)
    }
```

**Translated Slime**
```slime
fn scan_trivia(mut self) -> (Vec<Trivia>, bool) {
        let mut trivia = Vec.new();
        let mut has_newline = false;

        while let Some(ch) = self.peek() {
            let start = self.pos;
            if ch == '\n' {
                let _ = self.bump();
                has_newline = true;
                trivia.push(Trivia {
                    kind: TriviaKind.Newline,
                    span: self.span_from(start),
                    text: String.from("\n"),
                });
            } else if ch == '\r' {
                let _ = self.bump();
                let _ = self.eat('\n');
                has_newline = true;
                let text = self.source[start..self.pos].to_string();
                trivia.push(Trivia {
                    kind: TriviaKind.Newline,
                    span: self.span_from(start),
                    text,
                });
            } else if is_unicode_ws(ch) {
                while let Some(ws) = self.peek() {
                    if ws == '\n' || ws == '\r' || !is_unicode_ws(ws) {
                        break;
                    }
                    let _ = self.bump();
                }
                let text = self.source[start..self.pos].to_string();
                trivia.push(Trivia {
                    kind: TriviaKind.Whitespace,
                    span: self.span_from(start),
                    text,
                });
            } else if ch == '/' && self.peek_second() == Some('/') {
                let kind = match self.peek_third() {
                    Some('/') if (self.rest().as_bytes().len() <= 3usize || self.rest().as_bytes()[3usize] != 47u8) => {
                        TriviaKind.DocComment
                    }
                    Some('!') => TriviaKind.InnerDocComment,
                    _ => TriviaKind.LineComment,
                };
                while let Some(c) = self.peek() {
                    if c == '\n' || c == '\r' {
                        break;
                    }
                    let _ = self.bump();
                }
                let text = self.source[start..self.pos].to_string();
                trivia.push(Trivia {
                    kind,
                    span: self.span_from(start),
                    text,
                });
            } else if ch == '/' && self.peek_second() == Some('*') {
                let saw_nl = self.scan_block_comment(start);
                if saw_nl {
                    has_newline = true;
                }
                let text = self.source[start..self.pos].to_string();
                trivia.push(Trivia {
                    kind: TriviaKind.BlockComment,
                    span: self.span_from(start),
                    text,
                });
            } else {
                break;
            }
        }

        (trivia, has_newline)
    }
```

## 17. `lexer.rs` :: `try_scan_raw_string` (Rust line 742, Slime line 762)

**Original Rust**
```rust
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
```

**Translated Slime**
```slime
fn try_scan_raw_string(mut self, start: usize) -> Option<TokenKind> {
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
                Diagnostic.error("unterminated raw string literal")
                    .with_code("E0003")
                    .with_primary(span, "missing closing quote and matching `#` delimiters"),
            );
        }

        let value = self.source[body_start..content_end].to_string();
        Some(TokenKind.RawString {
            hashes: u8.try_from(hashes).unwrap_or(255u8),
            value,
        })
    }
```

## 18. `token.rs` :: `ends_stmt` (Rust line 439, Slime line 436)

**Original Rust**
```rust
/// Returns `true` if this token can terminate a statement on a newline (spec §1.6).
    pub fn ends_stmt(&self) -> bool {
        matches!(
            self,
            Self::Ident(_)
                | Self::Int { .. }
                | Self::Float { .. }
                | Self::String(_)
                | Self::RawString { .. }
                | Self::Char(_)
                | Self::True
                | Self::False
                | Self::SelfLower
                | Self::SelfUpper
                | Self::Return
                | Self::Break
                | Self::Continue
                | Self::RParen
                | Self::RBracket
                | Self::RBrace
                | Self::Question
        )
    }
```

**Translated Slime**
```slime
pub fn ends_stmt(self) -> bool {
        (match self { TokenKind.Ident(_)
                | TokenKind.Int { .. }
                | TokenKind.Float { .. }
                | TokenKind.String(_)
                | TokenKind.RawString { .. }
                | TokenKind.Char(_)
                | TokenKind.True
                | TokenKind.False
                | TokenKind.SelfLower
                | TokenKind.SelfUpper
                | TokenKind.Return
                | TokenKind.Break
                | TokenKind.Continue
                | TokenKind.RParen
                | TokenKind.RBracket
                | TokenKind.RBrace
                | TokenKind.Question => true, _ => false })
    }
```

## 19. `token.rs` :: `is_comment` (Rust line 36, Slime line 36)

**Original Rust**
```rust
/// Returns `true` if this trivia represents any comment form.
    #[inline]
    pub fn is_comment(&self) -> bool {
        matches!(
            self.kind,
            TriviaKind::LineComment
                | TriviaKind::DocComment
                | TriviaKind::InnerDocComment
                | TriviaKind::BlockComment
        )
    }
```

**Translated Slime**
```slime
pub fn is_comment(self) -> bool {
        (match self.kind { TriviaKind.LineComment
                | TriviaKind.DocComment
                | TriviaKind.InnerDocComment
                | TriviaKind.BlockComment => true, _ => false })
    }
```

## 20. `token.rs` :: `prefix` (Rust line 72, Slime line 69)

**Original Rust**
```rust
/// Prefix string used when formatting this radix.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Decimal => "",
            Self::Binary => "0b",
            Self::Octal => "0o",
            Self::Hex => "0x",
        }
    }
```

**Translated Slime**
```slime
pub  fn prefix(self) ->  str {
        match self {
            IntBase.Decimal => "",
            IntBase.Binary => "0b",
            IntBase.Octal => "0o",
            IntBase.Hex => "0x",
        }
    }
```

