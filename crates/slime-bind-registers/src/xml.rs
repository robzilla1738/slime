//! Strict, bounded, dependency-free XML parser for CMSIS-SVD files.
//!
//! Rejects DTDs, entity declarations (XXE), excessive nesting, oversized inputs,
//! duplicate attributes, and malformed markup with line/column diagnostics.

use std::fmt;

/// Maximum accepted SVD input length (16 MiB).
pub const MAX_XML_BYTES: usize = 16 * 1024 * 1024;
/// Maximum XML element nesting depth.
pub const MAX_XML_DEPTH: usize = 64;
/// Maximum total XML element node count.
pub const MAX_XML_NODES: usize = 200_000;
/// Maximum attributes allowed on a single start tag.
pub const MAX_XML_ATTRS: usize = 64;

/// Line/column source location (1-indexed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XmlPos {
    /// 1-indexed line number.
    pub line: usize,
    /// 1-indexed column number.
    pub col: usize,
}

impl fmt::Display for XmlPos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// XML parse error carrying position context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmlError {
    /// Error location.
    pub pos: XmlPos,
    /// Human-readable message.
    pub message: String,
}

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "XML error at {}: {}", self.pos, self.message)
    }
}

impl std::error::Error for XmlError {}

/// A parsed XML element node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    /// Element tag name.
    pub name: String,
    /// Attribute `(name, decoded_value)` pairs in source order.
    pub attrs: Vec<(String, String)>,
    /// Trimmed concatenated text content from direct text/CDATA children.
    pub text: String,
    /// Direct child elements in source order.
    pub children: Vec<Element>,
    /// Source position of the opening tag.
    pub pos: XmlPos,
}

impl Element {
    /// Find an attribute by exact name.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Find the first child element matching `name`.
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    /// Iterate over all child elements matching `name`.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// Return the trimmed text of the first child named `name`.
    pub fn child_text(&self, name: &str) -> Option<&str> {
        self.child(name).map(|c| c.text.as_str())
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    src: &'a str,
    idx: usize,
    line: usize,
    col: usize,
    nodes: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            src,
            idx: 0,
            line: 1,
            col: 1,
            nodes: 0,
        }
    }

    fn pos(&self) -> XmlPos {
        XmlPos {
            line: self.line,
            col: self.col,
        }
    }

    fn err(&self, message: impl Into<String>) -> XmlError {
        XmlError {
            pos: self.pos(),
            message: message.into(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.idx).copied()
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.src[self.idx..].starts_with(prefix)
    }

    fn bump_char(&mut self) -> Option<char> {
        let ch = self.src[self.idx..].chars().next()?;
        self.idx += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn expect_str(&mut self, expected: &str) -> Result<(), XmlError> {
        if !self.starts_with(expected) {
            return Err(self.err(format!("expected `{expected}`")));
        }
        for _ in expected.chars() {
            self.bump_char();
        }
        Ok(())
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.bump_char();
        }
    }

    fn skip_misc(&mut self) -> Result<(), XmlError> {
        loop {
            self.skip_ws();
            if self.starts_with("<!--") {
                self.skip_comment()?;
            } else if self.starts_with("<?") {
                self.skip_pi()?;
            } else if self.starts_with("<!") {
                return Err(self.err(
                    "DTD/entity declarations (`<!...>`) are forbidden in SVD inputs",
                ));
            } else {
                break;
            }
        }
        Ok(())
    }

    fn skip_comment(&mut self) -> Result<(), XmlError> {
        let start = self.pos();
        self.expect_str("<!--")?;
        while self.idx < self.bytes.len() {
            if self.starts_with("-->") {
                self.expect_str("-->")?;
                return Ok(());
            }
            if self.starts_with("--") {
                return Err(self.err("`--` is not permitted inside XML comments"));
            }
            self.bump_char();
        }
        Err(XmlError {
            pos: start,
            message: "unterminated XML comment".to_owned(),
        })
    }

    fn skip_pi(&mut self) -> Result<(), XmlError> {
        let start = self.pos();
        self.expect_str("<?")?;
        while self.idx < self.bytes.len() {
            if self.starts_with("?>") {
                self.expect_str("?>")?;
                return Ok(());
            }
            self.bump_char();
        }
        Err(XmlError {
            pos: start,
            message: "unterminated processing instruction".to_owned(),
        })
    }

    fn parse_name(&mut self) -> Result<String, XmlError> {
        let start = self.idx;
        let Some(first) = self.peek() else {
            return Err(self.err("unexpected EOF while reading XML name"));
        };
        if !(first.is_ascii_alphabetic() || first == b'_' || first == b':') {
            return Err(self.err(format!("invalid XML name start byte `{}`", first as char)));
        }
        self.bump_char();
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':') {
                self.bump_char();
            } else {
                break;
            }
        }
        Ok(self.src[start..self.idx].to_owned())
    }

    fn parse_entity(&mut self) -> Result<char, XmlError> {
        let start_pos = self.pos();
        self.expect_str("&")?;
        let semi_rel = self.src[self.idx..]
            .find(';')
            .ok_or_else(|| XmlError {
                pos: start_pos,
                message: "unterminated XML entity reference".to_owned(),
            })?;
        if semi_rel > 16 {
            return Err(XmlError {
                pos: start_pos,
                message: "XML entity reference exceeds maximum length".to_owned(),
            });
        }
        let ent = &self.src[self.idx..self.idx + semi_rel];
        for _ in 0..=semi_rel {
            self.bump_char();
        }
        match ent {
            "lt" => Ok('<'),
            "gt" => Ok('>'),
            "amp" => Ok('&'),
            "apos" => Ok('\''),
            "quot" => Ok('"'),
            hex if hex.starts_with("#x") || hex.starts_with("#X") => {
                let code = u32::from_str_radix(&hex[2..], 16).map_err(|_| XmlError {
                    pos: start_pos,
                    message: format!("invalid hex character reference `&{ent};`"),
                })?;
                char::from_u32(code).ok_or_else(|| XmlError {
                    pos: start_pos,
                    message: format!("out-of-range character reference `&{ent};`"),
                })
            }
            dec if dec.starts_with('#') => {
                let code = dec[1..].parse::<u32>().map_err(|_| XmlError {
                    pos: start_pos,
                    message: format!("invalid decimal character reference `&{ent};`"),
                })?;
                char::from_u32(code).ok_or_else(|| XmlError {
                    pos: start_pos,
                    message: format!("out-of-range character reference `&{ent};`"),
                })
            }
            _ => Err(XmlError {
                pos: start_pos,
                message: format!("unsupported XML entity `&{ent};` (custom entities are forbidden)"),
            }),
        }
    }

    fn parse_attr_value(&mut self) -> Result<String, XmlError> {
        let quote = match self.peek() {
            Some(b'"') => '"',
            Some(b'\'') => '\'',
            _ => return Err(self.err("expected quoted attribute value")),
        };
        let start = self.pos();
        self.bump_char();
        let mut out = String::new();
        while let Some(b) = self.peek() {
            if b == quote as u8 {
                self.bump_char();
                return Ok(out);
            }
            if b == b'&' {
                out.push(self.parse_entity()?);
            } else if b == b'<' {
                return Err(self.err("unescaped `<` in attribute value"));
            } else if let Some(ch) = self.bump_char() {
                out.push(ch);
            }
        }
        Err(XmlError {
            pos: start,
            message: "unterminated attribute value".to_owned(),
        })
    }

    fn parse_cdata(&mut self) -> Result<String, XmlError> {
        let start = self.pos();
        self.expect_str("<![CDATA[")?;
        let mut out = String::new();
        while self.idx < self.bytes.len() {
            if self.starts_with("]]>") {
                self.expect_str("]]>")?;
                return Ok(out);
            }
            if let Some(ch) = self.bump_char() {
                out.push(ch);
            }
        }
        Err(XmlError {
            pos: start,
            message: "unterminated CDATA section".to_owned(),
        })
    }

    fn parse_element(&mut self, depth: usize) -> Result<Element, XmlError> {
        if depth > MAX_XML_DEPTH {
            return Err(self.err(format!("XML nesting exceeds limit ({MAX_XML_DEPTH})")));
        }
        self.nodes += 1;
        if self.nodes > MAX_XML_NODES {
            return Err(self.err(format!("XML node count exceeds limit ({MAX_XML_NODES})")));
        }
        let pos = self.pos();
        self.expect_str("<")?;
        let name = self.parse_name()?;
        let mut attrs: Vec<(String, String)> = Vec::new();
        loop {
            self.skip_ws();
            if self.starts_with("/>") {
                self.expect_str("/>")?;
                return Ok(Element {
                    name,
                    attrs,
                    text: String::new(),
                    children: Vec::new(),
                    pos,
                });
            }
            if self.starts_with(">") {
                self.expect_str(">")?;
                break;
            }
            if attrs.len() >= MAX_XML_ATTRS {
                return Err(self.err(format!(
                    "attribute count on `<{name}>` exceeds limit ({MAX_XML_ATTRS})"
                )));
            }
            let attr_name = self.parse_name()?;
            if attrs.iter().any(|(k, _)| k == &attr_name) {
                return Err(self.err(format!(
                    "duplicate attribute `{attr_name}` on element `<{name}>`"
                )));
            }
            self.skip_ws();
            self.expect_str("=")?;
            self.skip_ws();
            let val = self.parse_attr_value()?;
            attrs.push((attr_name, val));
        }

        let mut text = String::new();
        let mut children = Vec::new();
        loop {
            if self.idx >= self.bytes.len() {
                return Err(XmlError {
                    pos,
                    message: format!("unterminated element `<{name}>`"),
                });
            }
            if self.starts_with("</") {
                self.expect_str("</")?;
                let close_name = self.parse_name()?;
                self.skip_ws();
                self.expect_str(">")?;
                if close_name != name {
                    return Err(self.err(format!(
                        "mismatched closing tag `</{close_name}>` for `<{name}>` opened at {pos}"
                    )));
                }
                break;
            } else if self.starts_with("<!--") {
                self.skip_comment()?;
            } else if self.starts_with("<![CDATA[") {
                text.push_str(&self.parse_cdata()?);
            } else if self.starts_with("<?") {
                self.skip_pi()?;
            } else if self.starts_with("<!") {
                return Err(self.err(
                    "DTD/entity declarations (`<!...>`) are forbidden in SVD inputs",
                ));
            } else if self.starts_with("<") {
                children.push(self.parse_element(depth + 1)?);
            } else if self.starts_with("&") {
                text.push(self.parse_entity()?);
            } else if let Some(ch) = self.bump_char() {
                text.push(ch);
            }
        }
        Ok(Element {
            name,
            attrs,
            text: text.trim().to_owned(),
            children,
            pos,
        })
    }
}

/// Parse a complete XML document string into its root [`Element`].
pub fn parse_xml(input: &str) -> Result<Element, XmlError> {
    if input.len() > MAX_XML_BYTES {
        return Err(XmlError {
            pos: XmlPos { line: 1, col: 1 },
            message: format!(
                "XML input length {} exceeds maximum {MAX_XML_BYTES} bytes",
                input.len()
            ),
        });
    }
    let trimmed = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut parser = Parser::new(trimmed);
    parser.skip_misc()?;
    if parser.idx >= parser.bytes.len() {
        return Err(parser.err("empty XML document"));
    }
    let root = parser.parse_element(0)?;
    parser.skip_misc()?;
    if parser.idx < parser.bytes.len() {
        return Err(parser.err("unexpected trailing content after root XML element"));
    }
    Ok(root)
}
