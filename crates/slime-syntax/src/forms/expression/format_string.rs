//! Interpolated format string parsing and raw placeholder scanning.

use crate::forms::prelude::*;

impl<'a> Parser<'a> {
    pub(crate) fn parse_format_string(&mut self, value: String, span: Span) -> Expr {
        let mut parts = Vec::new();
        let mut lit = String::new();
        let mut chars = value.char_indices().peekable();
        let mut has_expr = false;
        let raw_inner = self
            .source
            .get(span.start as usize..span.end as usize)
            .and_then(|s| s.strip_prefix('"')?.strip_suffix('"'));
        let mut raw_pos = 0usize;

        while let Some((idx, ch)) = chars.next() {
            match ch {
                '{' => {
                    if chars.peek().is_some_and(|&(_, c)| c == '{') {
                        let _ = chars.next();
                        lit.push('{');
                        if let Some(raw) = raw_inner {
                            advance_raw_escaped_brace(raw, &mut raw_pos);
                        }
                        continue;
                    }
                    let mut raw_expr_range: Option<(usize, usize)> = None;
                    if let Some(raw) = raw_inner {
                        if let Some(open_pos) = find_raw_open_brace(raw, raw_pos) {
                            if is_raw_json_object(raw, open_pos) {
                                match scan_raw_json_object(raw, open_pos) {
                                    Ok(close_pos) => {
                                        raw_pos = close_pos + 1;
                                        lit.push('{');
                                        let mut jdepth = 1usize;
                                        let mut in_q = false;
                                        let mut esc = false;
                                        let mut closed = false;
                                        for (_, jc) in chars.by_ref() {
                                            lit.push(jc);
                                            if in_q {
                                                if esc {
                                                    esc = false;
                                                } else if jc == '\\' {
                                                    esc = true;
                                                } else if jc == '"' {
                                                    in_q = false;
                                                }
                                            } else {
                                                match jc {
                                                    '"' => in_q = true,
                                                    '{' => jdepth += 1,
                                                    '}' => {
                                                        jdepth -= 1;
                                                        if jdepth == 0 {
                                                            closed = true;
                                                            break;
                                                        }
                                                    }
                                                    _ => {}
                                                }
                                            }
                                        }
                                        if !closed {
                                            self.diagnostics.push(
                                                Diagnostic::error("unterminated `{` in format string")
                                                    .with_code("E0102")
                                                    .with_primary(span, "missing matching `}`")
                                                    .with_help("escape a literal brace as `{{`"),
                                            );
                                            return Expr {
                                                kind: ExprKind::Error,
                                                span,
                                            };
                                        }
                                        continue;
                                    }
                                    Err(err_msg) => {
                                        self.diagnostics.push(
                                            Diagnostic::error(err_msg)
                                                .with_code("E0102")
                                                .with_primary(span, "nested `{expr}` is not allowed inside a JSON brace literal")
                                                .with_help("escape literal JSON braces as `{{` and `}}` when mixing with `{expr}`"),
                                        );
                                        return Expr {
                                            kind: ExprKind::Error,
                                            span,
                                        };
                                    }
                                }
                            }
                            if let Some(close_pos) = find_raw_placeholder_end(raw, open_pos) {
                                raw_expr_range = Some((open_pos + 1, close_pos));
                                raw_pos = close_pos + 1;
                            } else {
                                raw_pos = raw.len();
                            }
                        }
                    }
                    if !lit.is_empty() {
                        parts.push(FormatPart::Literal(std::mem::take(&mut lit)));
                    }
                    let expr_start = idx + 1;
                    let mut scan_stack = vec![FmtScan::Interp(1)];
                    let mut expr_end = None;
                    let mut prev_is_ident = false;
                    while let Some((j, c)) = chars.next() {
                        let cur_is_ident = c == '_' || c.is_ascii_alphanumeric();
                        match scan_stack.last_mut() {
                            Some(FmtScan::Interp(depth)) => match c {
                                'r' if !prev_is_ident
                                    && matches!(chars.peek().map(|&(_, ch)| ch), Some('"' | '#')) =>
                                {
                                    let saved_chars = chars.clone();
                                    let mut hashes = 0usize;
                                    while chars.peek().is_some_and(|&(_, ch)| ch == '#') {
                                        let _ = chars.next();
                                        hashes += 1;
                                    }
                                    if chars.peek().is_some_and(|&(_, ch)| ch == '"') {
                                        let _ = chars.next();
                                        scan_stack.push(FmtScan::RawQuote(hashes));
                                    } else {
                                        chars = saved_chars;
                                    }
                                }
                                '"' => scan_stack.push(FmtScan::Quote),
                                '\'' => scan_stack.push(FmtScan::Char),
                                '{' => *depth += 1,
                                '}' => {
                                    *depth -= 1;
                                    if *depth == 0 {
                                        let _ = scan_stack.pop();
                                        if scan_stack.is_empty() {
                                            expr_end = Some(j);
                                            break;
                                        }
                                    }
                                }
                                _ => {}
                            },
                            Some(FmtScan::RawQuote(hashes)) => {
                                if c == '"' {
                                    let mut matched = 0usize;
                                    while matched < *hashes
                                        && chars.peek().is_some_and(|&(_, ch)| ch == '#')
                                    {
                                        let _ = chars.next();
                                        matched += 1;
                                    }
                                    if matched == *hashes {
                                        let _ = scan_stack.pop();
                                    }
                                }
                            }
                            Some(FmtScan::Quote) => match c {
                                '"' => {
                                    let _ = scan_stack.pop();
                                }
                                '\\' => {
                                    if let Some((_, next)) = chars.next() {
                                        if next == 'u'
                                            && chars.peek().is_some_and(|&(_, ch)| ch == '{')
                                        {
                                            let _ = chars.next();
                                            for (_, hc) in chars.by_ref() {
                                                if hc == '}' {
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                                '{' => {
                                    if chars.peek().is_some_and(|&(_, ch)| ch == '{') {
                                        let _ = chars.next();
                                    } else {
                                        scan_stack.push(FmtScan::Interp(1));
                                    }
                                }
                                '}' if chars.peek().is_some_and(|&(_, ch)| ch == '}') => {
                                    let _ = chars.next();
                                }
                                _ => {}
                            },
                            Some(FmtScan::Char) => match c {
                                '\'' => {
                                    let _ = scan_stack.pop();
                                }
                                '\\' => {
                                    if let Some((_, next)) = chars.next() {
                                        if next == 'u'
                                            && chars.peek().is_some_and(|&(_, ch)| ch == '{')
                                        {
                                            let _ = chars.next();
                                            for (_, hc) in chars.by_ref() {
                                                if hc == '}' {
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            },
                            None => break,
                        }
                        prev_is_ident = cur_is_ident;
                    }
                    let Some(end_idx) = expr_end else {
                        self.diagnostics.push(
                            Diagnostic::error("unterminated `{` in format string")
                                .with_code("E0102")
                                .with_primary(span, "missing matching `}`")
                                .with_help("escape a literal brace as `{{`"),
                        );
                        return Expr {
                            kind: ExprKind::Error,
                            span,
                        };
                    };
                    let inner = &value[expr_start..end_idx];
                    let (raw_expr_src, spec) = split_format_expr_and_spec(inner);
                    if let Some(ref s) = spec {
                        if let Err(reason) = crate::FormatSpec::parse(s) {
                            self.diagnostics.push(
                                Diagnostic::error(format!("{reason} in string interpolation"))
                                    .with_code("E0102")
                                    .with_primary(span, "expected `[[fill]align][+][0][width][.precision][x|X|b]`")
                                    .with_help("if this is literal text (such as JSON), escape literal braces as `{{` and `}}`"),
                            );
                            return Expr {
                                kind: ExprKind::Error,
                                span,
                            };
                        }
                    }
                    let expr_src = raw_expr_src.trim();
                    if expr_src.is_empty() {
                        self.diagnostics.push(
                            Diagnostic::error("empty `{}` placeholder in format string")
                                .with_code("E0102")
                                .with_primary(span, "expected an expression inside `{...}`"),
                        );
                        return Expr {
                            kind: ExprKind::Error,
                            span,
                        };
                    }
                    let sub_lex = crate::lexer::lex_with_edition(self.file, expr_src, self.edition);
                    let mut sub_parser = Parser::new(
                        self.file,
                        expr_src,
                        &sub_lex.tokens,
                        sub_lex.diagnostics,
                        self.edition,
                    );
                    let mut expr = sub_parser.parse_expr(true);
                    if !sub_parser.at_eof() {
                        sub_parser.diagnostics.push(
                            Diagnostic::error("unexpected trailing tokens inside format placeholder")
                                .with_code("E0102")
                                .with_primary(sub_parser.cur_span(), "expected `}` or format spec `:`"),
                        );
                    }
                    if sub_parser.diagnostics.has_errors() {
                        for d in sub_parser.diagnostics.into_vec() {
                            self.diagnostics.push(d.with_primary(span, "in format string placeholder"));
                        }
                    }
                    let (base_off, trimmed_ws) = if let (Some(raw), Some((rs, re))) = (raw_inner, raw_expr_range) {
                        let raw_slice = raw.get(rs..re).unwrap_or("");
                        let (raw_inner_expr, _) = split_format_expr_and_spec(raw_slice);
                        let ws = raw_inner_expr.len() - raw_inner_expr.trim_start().len();
                        (rs, ws)
                    } else {
                        (expr_start, raw_expr_src.len() - raw_expr_src.trim_start().len())
                    };
                    let delta = i64::from(
                        span.start
                            .saturating_add(1)
                            .saturating_add(base_off as u32)
                            .saturating_add(trimmed_ws as u32)
                            .min(span.end),
                    );
                    crate::incremental::relocate::shift_expr(&mut expr, delta);
                    has_expr = true;
                    parts.push(FormatPart::Expr {
                        expr: Box::new(expr),
                        spec,
                        span,
                    });
                }
                '}' => {
                    if chars.peek().is_some_and(|&(_, c)| c == '}') {
                        let _ = chars.next();
                        lit.push('}');
                    } else {
                        self.diagnostics.push(
                            Diagnostic::error("unmatched `}` in format string")
                                .with_code("E0102")
                                .with_primary(span, "escape literal `}` as `}}`"),
                        );
                        return Expr {
                            kind: ExprKind::Error,
                            span,
                        };
                    }
                }
                other => lit.push(other),
            }
        }
        if !has_expr {
            return Expr {
                kind: ExprKind::Literal(Literal::String(lit)),
                span,
            };
        }
        if !lit.is_empty() {
            parts.push(FormatPart::Literal(lit));
        }
        Expr {
            kind: ExprKind::FormatString { parts },
            span,
        }
    }
}

fn skip_raw_escape(bytes: &[u8], i: &mut usize) {
    if bytes.get(*i) != Some(&b'\\') {
        return;
    }
    *i += 1;
    if bytes.get(*i) == Some(&b'u') && bytes.get(*i + 1) == Some(&b'{') {
        *i += 2;
        while *i < bytes.len() && bytes[*i] != b'}' {
            *i += 1;
        }
        if *i < bytes.len() {
            *i += 1;
        }
    } else if *i < bytes.len() {
        *i += 1;
    }
}

fn find_raw_open_brace(raw: &str, start: usize) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => skip_raw_escape(bytes, &mut i),
            b'{' if bytes.get(i + 1) == Some(&b'{') => i += 2,
            b'{' => return Some(i),
            b'}' if bytes.get(i + 1) == Some(&b'}') => i += 2,
            _ => i += 1,
        }
    }
    None
}

fn raw_escape_char(esc: &str) -> Option<char> {
    if let Some(hex) = esc.strip_prefix(r"\u{").and_then(|s| s.strip_suffix('}')) {
        return u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
    }
    if let Some(hex) = esc.strip_prefix(r"\x") {
        return u8::from_str_radix(hex, 16).ok().filter(|&b| b <= 0x7F).map(char::from);
    }
    None
}

fn advance_raw_escaped_brace(raw: &str, raw_pos: &mut usize) {
    let bytes = raw.as_bytes();
    let mut i = *raw_pos;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                let esc_start = i;
                skip_raw_escape(bytes, &mut i);
                if raw.get(esc_start..i).and_then(raw_escape_char) == Some('{') {
                    *raw_pos = i;
                    return;
                }
            }
            b'{' if bytes.get(i + 1) == Some(&b'{') => {
                *raw_pos = i + 2;
                return;
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') => i += 2,
            _ => i += 1,
        }
    }
}

fn is_raw_json_object(raw: &str, open_brace: usize) -> bool {
    let bytes = raw.as_bytes();
    if bytes.get(open_brace) != Some(&b'{') {
        return false;
    }
    let mut i = open_brace + 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'\\') || bytes.get(i + 1) != Some(&b'"') {
        return false;
    }
    i += 2;
    let mut closed = false;
    let mut escaped_json = false;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if bytes.get(i + 1) == Some(&b'\\') {
                escaped_json = !escaped_json;
                i += 2;
                continue;
            }
            if bytes.get(i + 1) == Some(&b'"') {
                i += 2;
                if !escaped_json {
                    closed = true;
                    break;
                }
                escaped_json = false;
                continue;
            }
            escaped_json = false;
            skip_raw_escape(bytes, &mut i);
            continue;
        }
        escaped_json = false;
        i += 1;
    }
    if !closed {
        return false;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    bytes.get(i) == Some(&b':')
}

fn scan_raw_json_object(raw: &str, open_brace: usize) -> Result<usize, &'static str> {
    let bytes = raw.as_bytes();
    let mut i = open_brace + 1;
    let mut depth = 1usize;
    let mut in_quote = false;
    let mut escaped_json = false;
    while i < bytes.len() {
        if in_quote {
            if bytes[i] == b'\\' {
                if bytes.get(i + 1) == Some(&b'\\') {
                    escaped_json = !escaped_json;
                    i += 2;
                    continue;
                }
                if bytes.get(i + 1) == Some(&b'"') {
                    if !escaped_json {
                        in_quote = false;
                    }
                    escaped_json = false;
                    i += 2;
                    continue;
                }
                escaped_json = false;
                skip_raw_escape(bytes, &mut i);
                continue;
            }
            escaped_json = false;
            i += 1;
            continue;
        }
        match bytes[i] {
            b'\\' if bytes.get(i + 1) == Some(&b'"') => {
                in_quote = true;
                escaped_json = false;
                i += 2;
            }
            b'\\' => skip_raw_escape(bytes, &mut i),
            b'{' => {
                if !is_raw_json_object(raw, i) {
                    return Err("unescaped `{expr}` inside JSON string literal");
                }
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    Err("unterminated `{` in JSON string literal")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FmtScan {
    Interp(usize),
    Quote,
    RawQuote(usize),
    Char,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawScan {
    Interp(usize),
    UnescapedQuote,
    RawQuote(usize),
    EscapedQuote,
    Char,
}

fn find_raw_placeholder_end(raw: &str, open_brace: usize) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut i = open_brace + 1;
    let mut stack = vec![RawScan::Interp(1)];
    while i < bytes.len() {
        match stack.last_mut() {
            Some(RawScan::Interp(depth)) => match bytes[i] {
                b'r' if (i == open_brace + 1
                    || !(bytes[i - 1] == b'_' || bytes[i - 1].is_ascii_alphanumeric()))
                    && matches!(bytes.get(i + 1), Some(b'"' | b'#')) =>
                {
                    let mut j = i + 1;
                    let mut hashes = 0usize;
                    while bytes.get(j) == Some(&b'#') {
                        hashes += 1;
                        j += 1;
                    }
                    if bytes.get(j) == Some(&b'"') {
                        stack.push(RawScan::RawQuote(hashes));
                        i = j + 1;
                    } else {
                        i += 1;
                    }
                }
                b'\\' if bytes.get(i + 1) == Some(&b'"') => {
                    stack.push(RawScan::EscapedQuote);
                    i += 2;
                }
                b'"' => {
                    stack.push(RawScan::UnescapedQuote);
                    i += 1;
                }
                b'\'' => {
                    stack.push(RawScan::Char);
                    i += 1;
                }
                b'\\' => skip_raw_escape(bytes, &mut i),
                b'{' => {
                    *depth += 1;
                    i += 1;
                }
                b'}' => {
                    *depth -= 1;
                    if *depth == 0 {
                        let _ = stack.pop();
                        if stack.is_empty() {
                            return Some(i);
                        }
                    }
                    i += 1;
                }
                _ => i += 1,
            },
            Some(RawScan::UnescapedQuote) => match bytes[i] {
                b'"' => {
                    let _ = stack.pop();
                    i += 1;
                }
                b'\\' => skip_raw_escape(bytes, &mut i),
                b'{' if bytes.get(i + 1) == Some(&b'{') => i += 2,
                b'{' => {
                    stack.push(RawScan::Interp(1));
                    i += 1;
                }
                b'}' if bytes.get(i + 1) == Some(&b'}') => i += 2,
                _ => i += 1,
            },
            Some(RawScan::RawQuote(hashes)) => {
                if bytes[i] == b'"' {
                    let mut j = i + 1;
                    let mut matched = 0usize;
                    while matched < *hashes && bytes.get(j) == Some(&b'#') {
                        matched += 1;
                        j += 1;
                    }
                    if matched == *hashes {
                        let _ = stack.pop();
                    }
                    i = j;
                } else {
                    i += 1;
                }
            }
            Some(RawScan::EscapedQuote) => {
                if bytes[i] == b'\\' {
                    if bytes.get(i + 1) == Some(&b'"') {
                        let _ = stack.pop();
                        i += 2;
                        continue;
                    }
                    skip_raw_escape(bytes, &mut i);
                    continue;
                }
                i += 1;
            }
            Some(RawScan::Char) => {
                if bytes[i] == b'\'' {
                    let _ = stack.pop();
                    i += 1;
                } else if bytes[i] == b'\\' {
                    skip_raw_escape(bytes, &mut i);
                } else {
                    i += 1;
                }
            }
            None => return None,
        }
    }
    None
}

fn split_format_expr_and_spec(inner: &str) -> (&str, Option<String>) {
    let mut depth = 0usize;
    let mut in_quote: Option<char> = None;
    let mut in_raw: Option<usize> = None;
    let mut escaped = false;
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = inner[i..].chars().next().unwrap_or('\0');
        let clen = ch.len_utf8();
        if let Some(hashes) = in_raw {
            if ch == '"' {
                let mut j = i + 1;
                let mut matched = 0usize;
                while matched < hashes && bytes.get(j) == Some(&b'#') {
                    matched += 1;
                    j += 1;
                }
                if matched == hashes {
                    in_raw = None;
                }
                i = j;
                continue;
            }
            i += clen;
            continue;
        }
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
        } else {
            match ch {
                'r' if (i == 0
                    || !(bytes[i - 1] == b'_' || bytes[i - 1].is_ascii_alphanumeric()))
                    && matches!(bytes.get(i + 1), Some(b'"' | b'#')) =>
                {
                    let mut j = i + 1;
                    let mut hashes = 0usize;
                    while bytes.get(j) == Some(&b'#') {
                        hashes += 1;
                        j += 1;
                    }
                    if bytes.get(j) == Some(&b'"') {
                        in_raw = Some(hashes);
                        i = j + 1;
                        continue;
                    }
                }
                '"' | '\'' => in_quote = Some(ch),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth = depth.saturating_sub(1),
                ':' if depth == 0 => {
                    if bytes.get(i + 1) == Some(&b':') {
                        i += 2;
                        continue;
                    }
                    let rest = inner[i + 1..].trim();
                    return (&inner[..i], Some(rest.to_owned()));
                }
                _ => {}
            }
        }
        i += clen;
    }
    (inner, None)
}
