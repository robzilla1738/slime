//! Identifier escaping, diagnostic codes, and Slime keyword matching.

/// Returns `true` if `word` is one of Slime's 36 reserved keywords.
pub fn is_slime_keyword(word: &str) -> bool {
    matches!(
        word,
        "assert"
            | "break"
            | "capability"
            | "const"
            | "continue"
            | "defer"
            | "else"
            | "enum"
            | "errdefer"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "mut"
            | "pub"
            | "return"
            | "self"
            | "Self"
            | "struct"
            | "take"
            | "test"
            | "trait"
            | "true"
            | "type"
            | "use"
            | "uses"
            | "where"
            | "while"
            | "with"
    )
}

/// Normalizes a Rust identifier (stripping `r#`) and escapes Slime-only keywords
/// such as `assert`, `capability`, `defer`, `errdefer`, `take`, `test`, `uses`, and `with`.
pub fn escape_ident(raw: &str) -> String {
    let trimmed = raw.strip_prefix("r#").unwrap_or(raw);
    match trimmed {
        "self" | "Self" | "crate" | "super" => trimmed.to_owned(),
        w if is_slime_keyword(w) => format!("{w}_"),
        w => w.to_owned(),
    }
}

/// Normalizes a Rust path segment while keeping type/module names unchanged unless they collide
/// with Slime-only reserved keywords.
pub fn escape_path_seg(raw: &str) -> String {
    let trimmed = raw.strip_prefix("r#").unwrap_or(raw);
    match trimmed {
        "self" | "Self" | "crate" | "super" => trimmed.to_owned(),
        w if is_slime_keyword(w) => format!("{w}_"),
        w => w.to_owned(),
    }
}

/// Converts a Rust identifier to a valid Slime package name (lowercase ASCII + `_`).
pub fn sanitize_pkg_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out.insert_str(0, "pkg_");
    }
    if is_slime_keyword(&out) {
        out.push('_');
    }
    out
}

/// Structured diagnostic emitted for constructs requiring manual review or Slime language support.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrateDiag {
    /// Stable diagnostic code (e.g. `M_UNSAFE`, `M_MACRO_UNEXPANDED`).
    pub code: String,
    /// 1-based line in the original Rust source file (0 when item-level/unknown).
    pub line: usize,
    /// Enclosing function or item name, when known.
    pub item: Option<String>,
    /// Concise human-readable explanation of what was left for review.
    pub message: String,
}

impl MigrateDiag {
    /// Constructs a diagnostic tied to an optional source line and enclosing item.
    pub fn new(
        code: impl Into<String>,
        line: usize,
        item: Option<&str>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            line,
            item: item.map(str::to_owned),
            message: message.into(),
        }
    }
}

/// Returns `true` when `ident` starts with an ASCII uppercase letter (heuristic for type/variant names).
pub fn is_type_like_name(ident: &str) -> bool {
    ident
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_uppercase())
}
