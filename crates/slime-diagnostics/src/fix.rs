//! Diagnostic fix synthesis, edit-distance matching, edition migration, and safe edit application.

use std::collections::{BTreeMap, BTreeSet};

use crate::diagnostic::{Diagnostic, Suggestion};
use crate::source::{FileId, SourceFile, SourceMap, Span};

// Keep the edit anchor on a real label. Workspace linking and incremental
// edits already remap these spans, including edits before a UTF-8 binding.
const STRING_ORIGIN: &str = "borrowed string initialized here";

impl Diagnostic {
    /// Mark a simple inferred string view whose initializer may be copied.
    pub fn with_string_snapshot(self, initializer: Span) -> Self {
        self.with_secondary(initializer, STRING_ORIGIN)
    }
}

/// Optional semantic context harvested from HIR/check/index tables to enrich fix synthesis.
#[derive(Clone, Debug, Default)]
pub struct FixContext {
    /// Known in-scope symbol names (functions, structs, enums, traits, consts, builtins).
    pub symbols: BTreeSet<String>,
    /// Struct name -> field names.
    pub struct_fields: BTreeMap<String, Vec<String>>,
    /// Enum name -> variant names.
    pub enum_variants: BTreeMap<String, Vec<String>>,
    /// Type name -> method / associated function names.
    pub type_methods: BTreeMap<String, Vec<String>>,
    /// Known capability names (built-ins plus declared capabilities).
    pub capabilities: BTreeSet<String>,
    /// Importable symbol name -> canonical `use` path (e.g., `"lerp" -> "std.math"`).
    pub importable_symbols: BTreeMap<String, String>,
    /// Function/test declaration spans `(name, full_span)`.
    pub fn_spans: Vec<(String, Span)>,
    /// Function declaration span -> `(existing_uses_closing_brace_span, body_lbrace_span)`.
    pub fn_uses_spans: BTreeMap<Span, (Option<Span>, Span)>,
    /// Struct/enum name -> `@copy` attribute span (when present).
    pub copy_attr_spans: BTreeMap<String, Span>,
    /// Struct field `(struct_name, field_name) -> default type literal hint`.
    pub field_types: BTreeMap<(String, String), String>,
    /// Local/param declarations `(name, decl_span, fn_span, is_param)` for inserting `mut`.
    pub binding_spans: Vec<(String, Span, Span, bool)>,
    /// Return types by declaration, including same-named methods and pasted declarations.
    pub fn_return_types: BTreeMap<Span, String>,
}

const KNOWN_ATTRS: &[&str] = &[
    "copy",
    "linear",
    "world",
    "step",
    "render",
    "params",
    "no_alloc",
    "export",
    "gpu",
    "binding",
    "location",
    "builtin",
    "storage",
    "workgroup_size",
    "uniform",
    "budget",
    "derive",
];

const KNOWN_BUILTINS_CAPS: &[&str] = &[
    "Gpu", "Window", "Input", "Audio", "Clock", "Fs", "Net", "Random", "Console", "Env",
    "Process", "Args", "Replay",
];

const KNOWN_TYPES: &[&str] = &[
    "bool", "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "usize", "isize", "f32", "f64",
    "str", "String", "Vec", "Map", "Set", "Option", "Result", "Range", "Id", "Tape", "Run",
    "vec2", "vec3", "vec4", "vec2i", "vec3i", "vec4i", "vec2u", "vec3u", "vec4u", "mat2", "mat3",
    "mat4", "table", "columns", "texture2d", "sampler", "None", "Some", "Ok", "Err", "true",
    "false", "print", "println", "min", "max", "clamp", "abs", "sqrt", "sin", "cos", "tan",
    "floor", "ceil", "round", "fract", "mix", "lerp", "dot", "cross", "normalize", "length",
    "reflect", "simulate",
];

const KNOWN_GPU_BUILTINS: &[&str] = &[
    "position",
    "vertex_index",
    "instance_index",
    "front_facing",
    "frag_depth",
    "local_invocation_id",
    "local_invocation_index",
    "global_invocation_id",
    "workgroup_id",
    "num_workgroups",
];

/// Computes the Unicode-scalar Levenshtein edit distance between `a` and `b`.
pub fn levenshtein(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    let b_chars: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b_chars.len();
    }
    if b_chars.is_empty() {
        return a.chars().count();
    }
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut cur = vec![0usize; b_chars.len() + 1];
    for (i, ac) in a.chars().enumerate() {
        cur[0] = i + 1;
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = usize::from(ac != bc);
            cur[j + 1] = (cur[j] + 1).min(prev[j + 1] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b_chars.len()]
}

/// Finds the closest candidate within `max_dist` (deterministic lexicographic tie-break).
pub fn nearest_match<'a>(
    needle: &str,
    candidates: impl IntoIterator<Item = &'a str>,
    max_dist: usize,
) -> Option<&'a str> {
    let mut best: Option<(usize, &'a str)> = None;
    for cand in candidates {
        if cand == needle || cand.is_empty() {
            continue;
        }
        let d = levenshtein(needle, cand);
        if d <= max_dist {
            match best {
                None => best = Some((d, cand)),
                Some((bd, bc)) if (d, cand) < (bd, bc) => best = Some((d, cand)),
                _ => {}
            }
        }
    }
    best.map(|(_, c)| c)
}

fn typo_suggestion(needle: &str, cand: &str, message: String, span: Span) -> Suggestion {
    if cand.eq_ignore_ascii_case(needle) {
        Suggestion::safe(message, span, cand)
    } else {
        Suggestion::needs_review(message, span, cand)
    }
}

fn max_typo_dist(len: usize) -> usize {
    match len {
        0..=4 => 1,
        5 => 2,
        _ => 3,
    }
}

/// Populates structured [`Suggestion`] edits on any diagnostics that do not yet carry them.
pub fn synthesize_suggestions(diags: &mut [Diagnostic], sources: &SourceMap, ctx: &FixContext) {
    for diag in diags.iter_mut() {
        if !diag.suggestions.is_empty() {
            continue;
        }
        let Some(code) = diag.code.map(|c| c.as_str()) else {
            continue;
        };
        let Some(span) = diag.primary_span() else {
            continue;
        };
        let Some(file) = sources.get(span.file) else {
            continue;
        };
        let added = synthesize_one(code, diag, span, file, ctx);
        diag.suggestions.extend(added);
    }
}

fn synthesize_one(
    code: &str,
    diag: &Diagnostic,
    span: Span,
    file: &SourceFile,
    ctx: &FixContext,
) -> Vec<Suggestion> {
    let src = file.source();
    let snippet = file.slice(span);
    let msg = diag.message.as_str();
    match code {
        "E0001" => fix_e0001(span, snippet),
        "E0002" => vec![Suggestion::needs_review(
            "close block comment with `*/`",
            span.shrink_to_end(),
            " */",
        )],
        "E0003" => vec![fix_e0003(span, snippet)],
        "E0004" => fix_e0004(span, snippet),
        "E0005" => vec![Suggestion::safe(
            "add exponent digit `0`",
            span.shrink_to_end(),
            "0",
        )],
        "E0006" => fix_e0006(span, snippet, msg),
        "E0007" => fix_e0007(span, snippet, msg),
        "E0008" => vec![Suggestion::safe(
            "replace `::` with `.`",
            span,
            ".",
        )],
        "E0101" | "E0102" => fix_syntax(span, file, msg),
        "E0108" => vec![Suggestion::needs_review(
            "parenthesize the inner range expression",
            span,
            format!("({snippet})"),
        )],
        "E0200" => fix_e0200(span, src),
        "E0201" => fix_e0201(span, snippet),
        "E0202" => fix_e0202(span, snippet),
        "E0203" => vec![Suggestion::needs_review(
            "use a non-negative integer location index",
            span,
            if snippet.starts_with("@location") {
                "@location(0)"
            } else {
                "0"
            },
        )],
        "E0204" => fix_e0204(span, snippet),
        "E0205" => fix_e0205(span, snippet),
        "E0206" => fix_e0206(span, snippet),
        "E0207" => fix_e0207(span, snippet),
        "E0208" => vec![Suggestion::needs_review(
            "pass a trait name to `@derive`",
            span,
            "Eq",
        )],
        "E0209" => fix_e0209(span, snippet),
        "E0210" => vec![Suggestion::needs_review(
            "rename the duplicate definition",
            span,
            format!("{snippet}_2"),
        )],
        "E0211" => fix_e0211(span, file, msg, ctx),
        "E0215" => vec![Suggestion::needs_review(
            "use a portable binding `@binding(0, 0)`",
            span,
            "@binding(0, 0)",
        )],
        "E0301" => fix_e0301(span, file, msg, ctx),
        "E0302" => fix_e0302(span, file, msg),
        "E0304" => fix_e0304(span, file, msg),
        "E0305" => fix_e0305(span, snippet, msg, ctx),
        "E0306" => fix_e0306(span, snippet, msg, ctx),
        "E0307" => fix_e0307(span, file, msg, ctx),
        "E0308" => fix_e0308(span, file),
        "E0309" => fix_e0309(span, snippet, msg),
        "E0310" => fix_e0310(span, snippet, msg, ctx),
        "E0312" => fix_e0312(span, file, msg),
        "E0313" => fix_e0313(span, file, msg, ctx),
        "E0314" => fix_e0314(span, snippet, msg),
        "E0315" | "E_MISSING_CAPABILITY" => fix_missing_cap(span, file, msg, ctx),
        "E0316" => vec![Suggestion::needs_review(
            "remove the conflicting declaration",
            span,
            "",
        )],
        "E0317" => vec![Suggestion::needs_review(
            "disambiguate the method call by qualifying the trait",
            span,
            snippet,
        )],
        "E0318" => fix_e0318(span, file, msg),
        "E0319" => fix_e0319(span, snippet, msg),
        "E0320" => fix_e0320(span, snippet, msg),
        "E0321" => vec![Suggestion::needs_review(
            "replace with a compile-time constant expression",
            span,
            "0",
        )],
        "E0322" => fix_e0322(span, snippet, msg),
        "E0323" => fix_e0323(span, snippet, msg),
        "E0324" => vec![Suggestion::needs_review(
            "move this item to module scope or pass captured values as parameters",
            span,
            snippet,
        )],
        "E0330" => vec![Suggestion::needs_review(
            "pass GPU resources directly as `@binding(0, 0)` shader parameters",
            span.shrink_to_start(),
            "@binding(0, 0) ",
        )],
        "E0331" if msg.contains("@workgroup_var") => vec![Suggestion::needs_review(
            "move `@workgroup_var` inside a `@gpu(compute)` function with a fixed-size type",
            span,
            snippet,
        )],
        "E0332" => vec![Suggestion::needs_review(
            "use a supported `forall` parameter type such as `i32`",
            span,
            "i32",
        )],
        "E0401" | "E_LINEAR_COPY" | "E_COPY_INVALID" => fix_remove_copy_attr(span, file, msg, ctx),
        "E0402" | "E_WORLD_INVALID" => vec![Suggestion::needs_review(
            "remove `@world` or replace non-world field with an owned type or `Id<T>`",
            span,
            snippet,
        )],
        "E0403" => vec![Suggestion::needs_review(
            "use `retain_mut` instead of structural mutation during iteration",
            span,
            "retain_mut",
        )],
        // Cloning a write target would redirect the write to a temporary.
        // The paired use diagnostic can instead snapshot a string at its origin.
        "E0404" if msg.contains("holds an active") => Vec::new(),
        "E0404" if msg.contains("overlaps with argument") => vec![Suggestion::needs_review(
            "bind the value you are reading to a `let` variable before the call",
            span,
            snippet,
        )],
        "E_ALIAS_CONFLICT"
            if msg.contains("cannot read") || msg.contains("cannot take shared borrow") =>
        {
            vec![Suggestion::needs_review(
                "bind the value you are reading to a `let` variable before the call",
                span,
                snippet,
            )]
        }
        "E0404" | "E_ALIAS_CONFLICT" => clone_suggestion(
            "copy or clone the overlapping argument, or separate the accesses sequentially",
            span,
            snippet,
            true,
        ),
        "E0405" | "E_MUTABILITY" => fix_mutability(span, file, msg, ctx),
        "E0406" => fix_e0406(span, file),
        "E0407" | "E_USE_AFTER_MOVE" => clone_suggestion(
            "clone the value or pass by read view instead of moving",
            span,
            snippet,
            false,
        ),
        "E0408" => vec![Suggestion::needs_review(
            "break the value-type cycle using `Id<T>`",
            span,
            "Id<Self>",
        )],
        // Copying at the use would still read an expired owner.
        "E0409" if msg.starts_with("borrowed view outlives local")
            || msg == "a spawned task cannot return a borrowed value" => Vec::new(),
        "E0409" if msg.contains("was invalidated by mutation/refill") => {
            let Some(origin) = diag.labels.iter().find(|l| l.message == STRING_ORIGIN) else {
                return Vec::new();
            };
            if origin.span.file != span.file || origin.span.end > span.start {
                return Vec::new();
            }
            let value = file.slice(origin.span);
            if snippet.is_empty() || value.is_empty() {
                return Vec::new();
            }
            vec![Suggestion::needs_review(
                "allocate a string copy before mutation and borrow the copy",
                origin.span,
                format!("String.from({value}); let {snippet} = {snippet}.as_str()"),
            )]
        }
        "E0409" | "E_BORROW_ESCAPE" => vec![Suggestion::needs_review(
            "return an owned value instead of a borrowed view",
            span.shrink_to_end(),
            ".to_owned()",
        )],
        "E0501" => fix_e0501(span, snippet, msg),
        "E0510" | "E_GPU_ILLEGAL_TYPE" => vec![Suggestion::needs_review(
            "use a GPU-compatible scalar/vector type such as `f32`",
            span,
            "f32",
        )],
        "E0529" | "E_GPU_ILLEGAL_OP" | "E_GPU_EFFECT" | "E_GPU_RECURSION"
        | "E_GPU_BINDING_ALIAS" | "E_GPU_DIVERGENT_BARRIER" => vec![Suggestion::needs_review(
            "adjust GPU shader code to satisfy Naga/exclusivity/uniformity rules",
            span,
            snippet,
        )],
        "E0590" | "E_RELEASE_DEV_CAP" => vec![Suggestion::needs_review(
            "move development-only `Replay` usage into a `test` block",
            span,
            "",
        )],
        "E0611" => vec![Suggestion::needs_review(
            "use an ABI-safe scalar, vector, fixed array, or `@copy` struct",
            span,
            snippet,
        )],
        "E_ALLOC_IN_NO_ALLOC" => fix_no_alloc(span, snippet),
        "E_COPY_NON_COPY" => clone_suggestion(
            "pass a read view or call `.clone()` explicitly",
            span,
            snippet,
            false,
        ),
        "E_LINEAR_UNCONSUMED" => Vec::new(),
        "E_MOVE_OUT_OF_BORROW" => vec![Suggestion::needs_review(
            "borrow by read view, accept `take`, or use `swap(mut a, mut b)` or `replace(mut a, take b)` on mutable storage",
            span,
            format!("take {snippet}"),
        )],
        "E_USE_UNINIT" => vec![Suggestion::needs_review(
            "initialize this binding before reading it",
            span,
            snippet,
        )],
        "E_INDIRECT_IN_NO_ALLOC" => vec![Suggestion::needs_review(
            "replace indirect closure call with a direct `@no_alloc` function call",
            span,
            snippet,
        )],
        "E_BUFFER_LAYOUT" | "E_TABLE_OP" | "E_WRONG_TABLE_HANDLE" => {
            vec![Suggestion::needs_review(
                "verify matching handle/element types for this container operation",
                span,
                snippet,
            )]
        }
        _ => Vec::new(),
    }
}

fn fix_e0001(span: Span, snippet: &str) -> Vec<Suggestion> {
    match snippet {
        "\u{201C}" | "\u{201D}" => {
            vec![Suggestion::safe("replace curly quote with ASCII `\"`", span, "\"")]
        }
        "\u{2018}" | "\u{2019}" => {
            vec![Suggestion::safe("replace curly quote with ASCII `'`", span, "'")]
        }
        "\u{2013}" | "\u{2014}" => {
            vec![Suggestion::safe("replace dash with ASCII `-`", span, "-")]
        }
        ";" => vec![Suggestion::safe("remove stray `;`", span, "")],
        "$" | "~" | "`" | "\\" => vec![Suggestion::safe(
            format!("remove unexpected `{snippet}`"),
            span,
            "",
        )],
        _ => Vec::new(),
    }
}

fn fix_e0003(span: Span, snippet: &str) -> Suggestion {
    if let Some(rest) = snippet.strip_prefix('r') {
        let hashes = rest.bytes().take_while(|&b| b == b'#').count();
        let closing = format!("\"{}", "#".repeat(hashes));
        Suggestion::needs_review(
            format!("close raw string literal with `{closing}`"),
            span.shrink_to_end(),
            closing,
        )
    } else {
        Suggestion::needs_review("close string literal with `\"`", span.shrink_to_end(), "\"")
    }
}

fn fix_e0004(span: Span, snippet: &str) -> Vec<Suggestion> {
    if snippet.starts_with('\'') && snippet.ends_with('\'') && snippet.chars().count() > 3 {
        let inner = &snippet[1..snippet.len() - 1];
        return vec![Suggestion::safe(
            "use double quotes for a multi-character string literal",
            span,
            format!("\"{inner}\""),
        )];
    }
    if snippet == "''" {
        return vec![Suggestion::needs_review(
            "insert a character inside the literal",
            span,
            "' '",
        )];
    }
    vec![Suggestion::needs_review(
        "close character literal with `'`",
        span.shrink_to_end(),
        "'",
    )]
}

fn fix_e0006(span: Span, snippet: &str, msg: &str) -> Vec<Suggestion> {
    if msg.contains("expected digits after integer radix prefix") {
        return vec![Suggestion::safe(
            "append digit `0` after radix prefix",
            span.shrink_to_end(),
            "0",
        )];
    }
    if let Some(bad) = extract_backtick_after(msg, "invalid digit `") {
        let cleaned = snippet.replace(bad, "");
        if cleaned != snippet && !cleaned.is_empty() {
            return vec![Suggestion::needs_review(
                format!("remove invalid digit `{bad}`"),
                span,
                cleaned,
            )];
        }
    }
    Vec::new()
}

fn fix_e0007(span: Span, snippet: &str, msg: &str) -> Vec<Suggestion> {
    if msg.contains("expected `{` after `\\u`") {
        let digits: String = snippet
            .strip_prefix("\\u")
            .unwrap_or("")
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .collect();
        if !digits.is_empty() {
            return vec![Suggestion::needs_review(
                "wrap unicode escape digits in braces `\\u{...}`",
                span,
                format!("\\u{{{digits}}}"),
            )];
        }
    }
    vec![Suggestion::needs_review(
        "escape the backslash as `\\\\`",
        span.shrink_to_start(),
        "\\",
    )]
}

fn fix_syntax(span: Span, file: &SourceFile, msg: &str) -> Vec<Suggestion> {
    let src = file.source();
    let start = file.clamp_offset(span.start);
    let end = file.clamp_offset(span.end).max(start);
    let snippet = &src[start..end];
    if snippet == "static" && msg.contains("item declaration") {
        return vec![Suggestion::needs_review(
            "declare a compile-time constant with `const`",
            span,
            "const",
        )];
    }

    // Trailing-dot float literal: `let x = 1.` followed by non-digit/non-ident token.
    if start > 0 && src.as_bytes()[start - 1] == b'.' {
        let before_dot = &src[..start - 1];
        let digits = before_dot
            .bytes()
            .rev()
            .take_while(|b| b.is_ascii_digit() || *b == b'_')
            .count();
        let before_is_ident = before_dot
            .len()
            .checked_sub(digits + 1)
            .and_then(|i| before_dot.as_bytes().get(i))
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_');
        if digits > 0 && !before_is_ident {
            return vec![Suggestion::safe(
                "add fractional digit `0` after trailing `.`",
                Span::new(span.file, start as u32, start as u32),
                "0",
            )];
        }
    }
    // Also detect `1.` right at the error span itself (e.g., `expected identifier, found ...` at `)` after `1.`).
    if let Some(prev_non_ws) = src[..start].trim_end().len().checked_sub(1) {
        let trimmed_end = prev_non_ws + 1;
        if src.as_bytes()[prev_non_ws] == b'.'
            && (prev_non_ws == 0 || src.as_bytes()[prev_non_ws - 1] != b'.')
        {
            let before_dot = &src[..prev_non_ws];
            let digits = before_dot
                .bytes()
                .rev()
                .take_while(|b| b.is_ascii_digit() || *b == b'_')
                .count();
            let before_is_ident = before_dot
                .len()
                .checked_sub(digits + 1)
                .and_then(|i| before_dot.as_bytes().get(i))
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_');
            if digits > 0 && !before_is_ident {
                return vec![Suggestion::safe(
                    "add fractional digit `0` after trailing `.`",
                    Span::new(span.file, trimmed_end as u32, trimmed_end as u32),
                    "0",
                )];
            }
        }
    }

    // Missing closing delimiter (`expected \`}\`, found ...`, `expected \`)\``, `expected \`]\``).
    for delim in ["}", ")", "]"] {
        let pat = format!("expected `{delim}`");
        let pat_plain = format!("expected {delim}");
        if msg.contains(&pat) || msg.contains(&pat_plain) {
            return vec![Suggestion::safe(
                format!("insert missing `{delim}`"),
                span.shrink_to_start(),
                delim,
            )];
        }
    }

    // Common foreign-language keywords.
    if msg.contains("expected") {
        match snippet {
            "def" | "func" | "function" => {
                return vec![Suggestion::safe(
                    "use `fn` to declare a function in Slime",
                    span,
                    "fn",
                )];
            }
            "var" => {
                return vec![Suggestion::safe(
                    "use `let mut` for mutable bindings in Slime",
                    span,
                    "let mut",
                )];
            }
            "elif" => {
                return vec![Suggestion::safe(
                    "use `else if` instead of `elif`",
                    span,
                    "else if",
                )];
            }
            "needs" => {
                return vec![Suggestion::safe(
                    "rename legacy `needs` keyword to `uses`",
                    span,
                    "uses",
                )];
            }
            "provide" => {
                return vec![Suggestion::safe(
                    "rename legacy `provide` keyword to `with`",
                    span,
                    "with",
                )];
            }
            _ => {}
        }
    }

    // Reserved keyword used as identifier.
    if msg.contains("is a reserved word") && !snippet.is_empty() {
        return vec![Suggestion::needs_review(
            format!("rename reserved word `{snippet}`"),
            span,
            format!("{snippet}_val"),
        )];
    }

    // Missing arrow `->` before return type.
    if msg.contains("expected `->`") {
        return vec![Suggestion::safe("insert `->`", span.shrink_to_start(), "-> ")];
    }
    if msg.contains("expected `,`") {
        return vec![Suggestion::safe("insert `,`", span.shrink_to_start(), ", ")];
    }
    if msg.contains("expected `:`") {
        return vec![Suggestion::safe("insert `:`", span.shrink_to_start(), ": ")];
    }
    if msg.contains("expected `=`") {
        return vec![Suggestion::safe("insert `=`", span.shrink_to_start(), "= ")];
    }
    if msg.contains("expected `{`") {
        return vec![Suggestion::needs_review("insert `{`", span.shrink_to_start(), "{ ")];
    }
    // Missing field/method after `.` when followed by non-digit (wait: check trailing float already handled).
    Vec::new()
}

fn fix_e0200(span: Span, src: &str) -> Vec<Suggestion> {
    let snippet = slice_safe(src, span);
    if let Some(paren) = snippet.find('(') {
        let s = span.start + paren as u32;
        return vec![Suggestion::safe(
            "remove unsupported attribute arguments",
            Span::new(span.file, s, span.end),
            "",
        )];
    }
    Vec::new()
}

fn fix_e0201(span: Span, snippet: &str) -> Vec<Suggestion> {
    let curated = match snippet {
        "vert" | "vs" | "v" => Some("vertex"),
        "frag" | "fs" | "f" | "pixel" => Some("fragment"),
        "comp" | "cs" | "c" => Some("compute"),
        _ => None,
    };
    if let Some(r) = curated {
        return vec![Suggestion::safe(format!("use GPU stage `{r}`"), span, r)];
    }
    if let Some(r) = nearest_match(snippet, ["vertex", "fragment", "compute"], 2) {
        return vec![typo_suggestion(snippet, r, format!("use GPU stage `{r}`"), span)];
    }
    Vec::new()
}

fn fix_e0202(span: Span, snippet: &str) -> Vec<Suggestion> {
    if !snippet.is_empty() && !snippet.starts_with('"') {
        return vec![Suggestion::safe(
            "quote the `@export` symbol name as a string literal",
            span,
            format!("\"{snippet}\""),
        )];
    }
    Vec::new()
}

fn fix_e0204(span: Span, snippet: &str) -> Vec<Suggestion> {
    if let Some(m) = nearest_match(snippet, KNOWN_GPU_BUILTINS.iter().copied(), 3) {
        return vec![Suggestion::needs_review(
            format!("did you mean `@builtin({m})`?"),
            span,
            m,
        )];
    }
    Vec::new()
}

fn fix_e0205(span: Span, snippet: &str) -> Vec<Suggestion> {
    let curated = match snippet {
        "ro" | "readonly" | "r" => Some("read"),
        "rw" | "write" | "mut" => Some("read_write"),
        _ => None,
    };
    if let Some(r) = curated {
        return vec![Suggestion::safe(
            format!("use storage access mode `{r}`"),
            span,
            r,
        )];
    }
    if let Some(r) = nearest_match(snippet, ["read", "read_write"], 3) {
        return vec![typo_suggestion(
            snippet,
            r,
            format!("use storage access mode `{r}`"),
            span,
        )];
    }
    Vec::new()
}

fn fix_e0206(span: Span, snippet: &str) -> Vec<Suggestion> {
    if snippet.trim() == "0" {
        return vec![Suggestion::safe(
            "workgroup size dimension must be positive",
            span,
            "1",
        )];
    }
    vec![Suggestion::needs_review(
        "use a positive workgroup size",
        span,
        "@workgroup_size(64)",
    )]
}

fn fix_e0207(span: Span, snippet: &str) -> Vec<Suggestion> {
    if snippet.contains('=') && !snippet.contains("<=") && !snippet.contains("==") {
        return vec![Suggestion::safe(
            "use `<=` in `@budget` constraint",
            span,
            snippet.replace('=', "<="),
        )];
    }
    if snippet.contains(">=") {
        return vec![Suggestion::needs_review(
            "use `<=` in `@budget` constraint",
            span,
            snippet.replace(">=", "<="),
        )];
    }
    if snippet.trim().starts_with("@budget") && !snippet.contains('(') {
        return vec![Suggestion::needs_review(
            "add a `@budget` comparison",
            span,
            "@budget(binary_kb <= 512)",
        )];
    }
    Vec::new()
}

fn fix_e0209(span: Span, snippet: &str) -> Vec<Suggestion> {
    let bare = snippet.trim_start_matches('@').trim_start_matches('!');
    if let Some(m) = nearest_match(bare, KNOWN_ATTRS.iter().copied(), 2) {
        let repl = if snippet.starts_with("@!") {
            format!("@!{m}")
        } else if snippet.starts_with('@') {
            format!("@{m}")
        } else {
            m.to_owned()
        };
        let msg = format!("did you mean `{repl}`?");
        return vec![if bare.eq_ignore_ascii_case(m) {
            Suggestion::safe(msg, span, repl)
        } else {
            Suggestion::needs_review(msg, span, repl)
        }];
    }
    Vec::new()
}

fn fix_e0211(span: Span, file: &SourceFile, msg: &str, ctx: &FixContext) -> Vec<Suggestion> {
    if msg.starts_with("ambiguous import") {
        return Vec::new();
    }
    let Some(raw_name) = extract_first_backtick(msg) else {
        return Vec::new();
    };
    let name = raw_name.rsplit('.').next().unwrap_or(raw_name);
    if name == "length" {
        return vec![Suggestion::needs_review(
            "use `.len()` as a method instead of `length(...)`",
            span,
            file.slice(span),
        )];
    }
    let src = file.source();

    // Exact case-insensitive match to well-known builtins (`True` -> `true`, `string` -> `String`).
    for &builtin in KNOWN_TYPES.iter().chain(KNOWN_BUILTINS_CAPS.iter()) {
        if builtin != name && builtin.eq_ignore_ascii_case(name) {
            return vec![Suggestion::safe(
                format!("did you mean `{builtin}`?"),
                span,
                builtin,
            )];
        }
    }

    // Known importable symbol from std/workspace.
    if let Some(mod_path) = ctx.importable_symbols.get(name) {
        let import_line = format!("use {mod_path}.{{{name}}}\n");
        if !src.contains(&import_line) {
            return vec![Suggestion::safe(
                format!("import `{name}` from `{mod_path}`"),
                Span::new(span.file, 0, 0),
                import_line,
            )];
        }
    }

    // Fuzzy "did you mean" over context symbols + enclosing locals + builtins + capabilities.
    let candidates = ctx
        .symbols
        .iter()
        .map(String::as_str)
        .chain(
            ctx.binding_spans
                .iter()
                .filter(|(_, _, fn_sp, _)| {
                    fn_sp.file == span.file && fn_sp.start <= span.start && span.end <= fn_sp.end
                })
                .map(|(bname, _, _, _)| bname.as_str()),
        )
        .chain(ctx.capabilities.iter().map(String::as_str))
        .chain(KNOWN_TYPES.iter().copied())
        .chain(KNOWN_BUILTINS_CAPS.iter().copied());
    if let Some(cand) = nearest_match(name, candidates, max_typo_dist(name.len())) {
        // When replacing a qualified `a.b`, only replace the final segment span if matched.
        let repl_span = if raw_name.contains('.') {
            let seg_len = name.len() as u32;
            Span::new(span.file, span.end.saturating_sub(seg_len), span.end)
        } else {
            span
        };
        let slice_matches = src
            .get(repl_span.start as usize..repl_span.end as usize)
            .is_some_and(|s| s == name);
        let msg = format!("did you mean `{cand}`?");
        let sugg = if slice_matches {
            typo_suggestion(name, cand, msg, repl_span)
        } else {
            Suggestion::needs_review(msg, repl_span, cand)
        };
        return vec![sugg];
    }
    Vec::new()
}

fn is_numeric_type(ty: &str) -> bool {
    matches!(
        ty,
        "i8" | "i16"
            | "i32"
            | "i64"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "usize"
            | "isize"
            | "f32"
            | "f64"
    )
}

fn is_int_type(ty: &str) -> bool {
    matches!(
        ty,
        "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "usize" | "isize"
    )
}

fn is_float_type(ty: &str) -> bool {
    matches!(ty, "f32" | "f64")
}

fn is_simple_int_literal(s: &str) -> bool {
    let t = s.trim();
    let t = t.strip_prefix('-').unwrap_or(t);
    !t.is_empty()
        && t.bytes().all(|b| b.is_ascii_digit() || b == b'_')
        && !t.contains('.')
}

fn is_simple_float_literal(s: &str) -> bool {
    let t = s.trim();
    let t = t.strip_prefix('-').unwrap_or(t);
    t.contains('.')
        && t.bytes()
            .all(|b| b.is_ascii_digit() || b == b'.' || b == b'_')
}

fn is_balanced_outer_parens(t: &str) -> bool {
    if !(t.starts_with('(') && t.ends_with(')')) {
        return false;
    }
    let bytes = t.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_non_code(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 && i + 1 < bytes.len() {
                    return false;
                }
            }
            _ => {}
        }
        i += 1;
    }
    depth == 0
}

fn wrap_for_method(snippet: &str) -> String {
    let t = snippet.trim();
    if is_balanced_outer_parens(t)
        || (t.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '(' || c == ')')
            && !t.contains(' '))
    {
        t.to_owned()
    } else {
        format!("({t})")
    }
}

fn numeric_conversion_suggestion(span: Span, snippet: &str, expected: &str) -> Option<Suggestion> {
    let t = snippet.trim();
    if t.contains('\n') || t.contains("//") || t.contains("/*") {
        return None;
    }
    if is_float_type(expected) && is_simple_int_literal(t) {
        let repl = format!("{t}.0");
        return Some(Suggestion::safe(
            format!("write floating-point literal `{repl}`"),
            span,
            repl,
        ));
    }
    if is_int_type(expected) && is_simple_int_literal(t) {
        let repl = match expected {
            "i32" => t.to_owned(),
            other => format!("{t}{other}"),
        };
        return Some(Suggestion::safe(
            format!("annotate integer literal as `{expected}`"),
            span,
            repl,
        ));
    }
    if is_int_type(expected) && is_simple_float_literal(t) {
        if let Some(int_part) = t.split('.').next().filter(|p| !p.is_empty()) {
            let suffixed = match expected {
                "i32" => int_part.to_owned(),
                other => format!("{int_part}{other}"),
            };
            return Some(Suggestion::needs_review(
                format!("truncate float literal to `{expected}`"),
                span,
                suffixed,
            ));
        }
    }
    let recv = wrap_for_method(t);
    let repl = format!("{recv}.to_{expected}()");
    Some(Suggestion::safe(
        format!("convert value to `{expected}` with `.to_{expected}()`"),
        span,
        repl,
    ))
}

fn split_single_top_level_binop(snippet: &str) -> Option<(&str, &str, &str, &str, &str)> {
    if snippet.contains('\n') || snippet.contains("//") || snippet.contains("/*") {
        return None;
    }
    let bytes = snippet.as_bytes();
    let mut i = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut found: Option<(usize, usize)> = None;
    while i < bytes.len() {
        if let Some(next) = skip_non_code(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'(' => paren += 1,
            b')' => paren = paren.checked_sub(1)?,
            b'[' => bracket += 1,
            b']' => bracket = bracket.checked_sub(1)?,
            b'{' => brace += 1,
            b'}' => brace = brace.checked_sub(1)?,
            b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^'
                if paren == 0 && bracket == 0 && brace == 0 =>
            {
                let prev = snippet[..i].trim_end();
                if prev.is_empty()
                    || matches!(
                        prev.as_bytes().last(),
                        Some(b'(' | b'[' | b'{' | b',' | b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^' | b'=' | b'<' | b'>' | b'!')
                    )
                {
                    i += 1;
                    continue;
                }
                if i + 1 < bytes.len()
                    && matches!(bytes[i + 1], b'=' | b'&' | b'|' | b'<' | b'>')
                {
                    return None;
                }
                if found.is_some() {
                    return None;
                }
                found = Some((i, i + 1));
            }
            _ => {}
        }
        i += 1;
    }
    if paren != 0 || bracket != 0 || brace != 0 {
        return None;
    }
    let (op_start, op_end) = found?;
    let lhs_raw = &snippet[..op_start];
    let lhs = lhs_raw.trim_end();
    let ws_before = &lhs_raw[lhs.len()..];
    let op = &snippet[op_start..op_end];
    let rhs_raw = &snippet[op_end..];
    let rhs = rhs_raw.trim_start();
    let ws_after = &rhs_raw[..rhs_raw.len() - rhs.len()];
    if lhs.is_empty() || rhs.is_empty() {
        return None;
    }
    Some((lhs, ws_before, op, ws_after, rhs))
}

fn fix_e0301(span: Span, file: &SourceFile, msg: &str, _ctx: &FixContext) -> Vec<Suggestion> {
    let snippet = file.slice(span).trim();
    if snippet.is_empty() {
        return Vec::new();
    }
    let Some((expected, found)) = parse_expected_found(msg) else {
        return Vec::new();
    };
    if is_numeric_type(expected) && is_numeric_type(found) && expected != found {
        if snippet.contains('\n') || snippet.contains("//") || snippet.contains("/*") {
            return Vec::new();
        }
        if let Some((lhs, ws_before, op, ws_after, rhs)) = split_single_top_level_binop(snippet) {
            let rhs_repl = format!(
                "{lhs}{ws_before}{op}{ws_after}{}.to_{expected}()",
                wrap_for_method(rhs)
            );
            let lhs_repl = format!(
                "{}.to_{expected}(){ws_before}{op}{ws_after}{rhs}",
                wrap_for_method(lhs)
            );
            // Operand types are unknown here; mark both needs_review until compile-verified.
            return vec![
                Suggestion::needs_review(
                    format!("convert right operand to `{expected}` with `.to_{expected}()`"),
                    span,
                    rhs_repl,
                ),
                Suggestion::needs_review(
                    format!("convert left operand to `{expected}` with `.to_{expected}()`"),
                    span,
                    lhs_repl,
                ),
            ];
        }
        return numeric_conversion_suggestion(span, snippet, expected)
            .into_iter()
            .collect();
    }
    if expected == "String" && found == "str" {
        return vec![Suggestion::safe(
            "convert `str` to owned `String` with `.to_string()`",
            span,
            format!("{}.to_string()", wrap_for_method(snippet)),
        )];
    }
    if expected == "str" && found == "String" {
        return vec![Suggestion::needs_review(
            "borrow `String` as `str`",
            span,
            format!("{}.as_str()", wrap_for_method(snippet)),
        )];
    }
    if expected == "bool" && is_int_type(found) {
        return vec![Suggestion::needs_review(
            "compare explicitly against `0` for `bool`",
            span,
            format!("{} != 0", wrap_for_method(snippet)),
        )];
    }
    if is_int_type(expected) && found == "bool" {
        return vec![Suggestion::needs_review(
            "convert `bool` explicitly to integer",
            span,
            format!("if {snippet} {{ 1 }} else {{ 0 }}"),
        )];
    }
    if expected.starts_with("Option<") && !found.starts_with("Option<") {
        if let Some(inner) = expected.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
            if inner == found {
                return vec![Suggestion::safe(
                    "wrap value in `Some(...)`",
                    span,
                    format!("Some({snippet})"),
                )];
            }
        }
    }
    if expected.starts_with("Result<") && !found.starts_with("Result<") {
        if let Some(inner) = expected
            .strip_prefix("Result<")
            .and_then(|s| s.split(',').next())
            .map(str::trim)
        {
            if inner == found {
                return vec![Suggestion::safe(
                    "wrap value in `Ok(...)`",
                    span,
                    format!("Ok({snippet})"),
                )];
            }
        }
    }
    if found.starts_with("Option<") || found.starts_with("Result<") {
        if let Some(inner) = found
            .strip_prefix("Option<")
            .and_then(|s| s.strip_suffix('>'))
            .or_else(|| {
                found
                    .strip_prefix("Result<")
                    .and_then(|s| s.split(',').next())
                    .map(str::trim)
            })
        {
            if inner == expected {
                return vec![Suggestion::needs_review(
                    "propagate absence/error with `?`",
                    span.shrink_to_end(),
                    "?",
                )];
            }
        }
    }
    if expected == "()" {
        return vec![Suggestion::needs_review(
            "discard the expression value with `let _ = ...`",
            span.shrink_to_start(),
            "let _ = ",
        )];
    }
    if let Some(default) = default_value_for_type(expected) {
        return vec![Suggestion::needs_review(
            format!("replace with a value of type `{expected}`"),
            span,
            default,
        )];
    }
    Vec::new()
}

fn fix_e0302(span: Span, file: &SourceFile, msg: &str) -> Vec<Suggestion> {
    let snippet = file.slice(span).trim();
    if msg.contains("cannot negate type `") {
        if let Some(ty) = extract_first_backtick(msg) {
            if is_int_type(ty) && ty.starts_with('u') {
                return vec![Suggestion::needs_review(
                    "convert unsigned integer to `i32` before negating",
                    span,
                    format!("-{}.to_i32()", wrap_for_method(snippet.trim_start_matches('-'))),
                )];
            }
            if ty == "bool" && snippet.starts_with('-') {
                let start = file.clamp_offset(span.start) as u32;
                return vec![Suggestion::safe(
                    "use `!` for boolean negation",
                    Span::new(span.file, start, start.saturating_add(1)),
                    "!",
                )];
            }
        }
    }
    if msg.contains("cannot shift type `") {
        return vec![Suggestion::safe(
            "convert left operand to `u32`",
            span,
            format!("{}.to_u32()", wrap_for_method(snippet)),
        )];
    }
    if let Some((expected, found)) = parse_expected_found(msg) {
        if is_numeric_type(expected) && is_numeric_type(found) && expected != found {
            return numeric_conversion_suggestion(span, snippet, expected)
                .into_iter()
                .collect();
        }
    }
    // Common `cannot apply \`+\` to \`i32\` and \`f32\`` pattern.
    let tys: Vec<&str> = extract_all_backticks(msg)
        .into_iter()
        .filter(|t| is_numeric_type(t))
        .collect();
    if tys.len() == 2 && tys[0] != tys[1] {
        return numeric_conversion_suggestion(span, snippet, tys[0])
            .into_iter()
            .collect();
    }
    Vec::new()
}

fn fix_e0304(span: Span, file: &SourceFile, msg: &str) -> Vec<Suggestion> {
    let snippet = file.slice(span);
    if msg.contains("inclusive slice needs an end index") && snippet.contains("..=") {
        return vec![Suggestion::safe(
            "use open-ended `..` range syntax",
            span,
            snippet.replace("..=", ".."),
        )];
    }
    if msg.contains("Range requires an integer element type") {
        return vec![Suggestion::needs_review(
            "convert range bound to `usize`",
            span,
            format!("{}.to_usize()", wrap_for_method(snippet)),
        )];
    }
    Vec::new()
}

fn fix_e0305(span: Span, snippet: &str, msg: &str, ctx: &FixContext) -> Vec<Suggestion> {
    let enum_name = extract_backtick_after(msg, "enum `");
    let variant_name = extract_backtick_after(msg, "variant `").map(|v| v.trim_start_matches('.'));
    if let (Some(ename), Some(vname)) = (enum_name, variant_name) {
        if let Some(variants) = ctx.enum_variants.get(ename) {
            if let Some(m) =
                nearest_match(vname, variants.iter().map(String::as_str), max_typo_dist(vname.len()))
            {
                let repl_span = if snippet.ends_with(vname) {
                    Span::new(span.file, span.end.saturating_sub(vname.len() as u32), span.end)
                } else {
                    span
                };
                return vec![typo_suggestion(
                    vname,
                    m,
                    format!("did you mean `{ename}.{m}`?"),
                    repl_span,
                )];
            }
        }
    }
    Vec::new()
}

fn fix_e0306(span: Span, snippet: &str, msg: &str, ctx: &FixContext) -> Vec<Suggestion> {
    if msg.contains("duplicate swizzle") && snippet.len() >= 2 {
        let mut seen = Vec::new();
        let dedup: String = snippet
            .chars()
            .filter(|c| {
                if seen.contains(c) {
                    false
                } else {
                    seen.push(*c);
                    true
                }
            })
            .collect();
        if !dedup.is_empty() && dedup != snippet {
            return vec![Suggestion::needs_review(
                format!("remove duplicate swizzle component: `.{dedup}`"),
                span,
                dedup,
            )];
        }
    }
    if msg.contains("initialized more than once") {
        return vec![Suggestion::needs_review(
            "remove duplicate field initializer",
            span,
            "",
        )];
    }
    let field_name = extract_backtick_after(msg, "field `");
    let owner_name = extract_backtick_after(msg, "struct `")
        .or_else(|| extract_backtick_after(msg, "type `"));
    if let (Some(fname), Some(oname)) = (field_name, owner_name) {
        let base = oname.split('<').next().unwrap_or(oname);
        if let Some(fields) = ctx.struct_fields.get(base) {
            if let Some(m) =
                nearest_match(fname, fields.iter().map(String::as_str), max_typo_dist(fname.len()))
            {
                return vec![typo_suggestion(
                    fname,
                    m,
                    format!("did you mean field `{m}`?"),
                    span,
                )];
            }
        }
    }
    Vec::new()
}

fn fix_e0307(span: Span, file: &SourceFile, msg: &str, ctx: &FixContext) -> Vec<Suggestion> {
    let Some(field) = extract_backtick_after(msg, "missing required field `") else {
        return Vec::new();
    };
    let owner = extract_backtick_after(msg, "in `").unwrap_or("");
    let default = ctx
        .field_types
        .get(&(owner.to_owned(), field.to_owned()))
        .and_then(|ty| default_value_for_type(ty))
        .unwrap_or("0");
    let start = file.clamp_offset(span.start);
    let end = file.clamp_offset(span.end).max(start);
    let snippet = &file.source()[start..end];
    if let Some(close_rel) = snippet.rfind('}') {
        let insert_pos = (start + close_rel) as u32;
        let before = snippet[..close_rel].trim_end();
        let prefix = if before.ends_with('{') || before.ends_with(',') {
            " "
        } else {
            ", "
        };
        return vec![Suggestion::needs_review(
            format!("initialize missing field `{field}`"),
            Span::new(span.file, insert_pos, insert_pos),
            format!("{prefix}{field}: {default} "),
        )];
    }
    Vec::new()
}

fn fix_e0308(span: Span, file: &SourceFile) -> Vec<Suggestion> {
    let end = file.clamp_offset(span.end);
    let after = &file.source()[end..];
    if after.starts_with("()") {
        return vec![Suggestion::needs_review(
            "remove trailing `()`",
            Span::new(span.file, end as u32, (end + 2) as u32),
            "",
        )];
    }
    Vec::new()
}

fn fix_e0309(span: Span, snippet: &str, msg: &str) -> Vec<Suggestion> {
    if msg.contains("expects ") && msg.contains("argument") {
        return vec![Suggestion::needs_review(
            "match the declared argument count",
            span,
            snippet,
        )];
    }
    Vec::new()
}

fn common_method_alias(method: &str) -> Option<&'static str> {
    match method {
        "append" | "push_back" | "add" => Some("push"),
        "size" | "length" | "count" => Some("len"),
        "to_str" | "str" => Some("to_string"),
        "empty" => Some("is_empty"),
        "has_key" => Some("contains_key"),
        "delete" | "erase" => Some("remove"),
        _ => None,
    }
}

fn fix_e0310(span: Span, snippet: &str, msg: &str, ctx: &FixContext) -> Vec<Suggestion> {
    let method = extract_backtick_after(msg, "named `")
        .or_else(|| extract_backtick_after(msg, "function `"))
        .unwrap_or(snippet);
    let ty = extract_backtick_after(msg, "for type `")
        .or_else(|| extract_backtick_after(msg, "on `"))
        .or_else(|| extract_backtick_after(msg, "capability `"));
    let base_ty = ty.map(|t| t.split('<').next().unwrap_or(t)).unwrap_or("");

    let mut cands: Vec<&str> = Vec::new();
    if let Some(ms) = ctx.type_methods.get(base_ty) {
        cands.extend(ms.iter().map(String::as_str));
    }
    cands.extend_from_slice(crate::builtins::methods_for_type(base_ty));
    if cands.is_empty() {
        for ms in ctx.type_methods.values() {
            cands.extend(ms.iter().map(String::as_str));
        }
    }

    if let Some(alias) = common_method_alias(method) {
        if cands.is_empty() || cands.contains(&alias) {
            return vec![Suggestion::safe(
                format!("use `{alias}` instead of `{method}`"),
                span,
                alias,
            )];
        }
    }

    if let Some(m) = nearest_match(method, cands, max_typo_dist(method.len())) {
        return vec![typo_suggestion(method, m, format!("did you mean `{m}`?"), span)];
    }
    Vec::new()
}

fn fix_e0312(span: Span, file: &SourceFile, msg: &str) -> Vec<Suggestion> {
    let Some(rest) = msg.split("missing pattern(s) ").nth(1) else {
        return Vec::new();
    };
    let start = file.clamp_offset(span.start);
    let end = file.clamp_offset(span.end).max(start);
    let snippet = &file.source()[start..end];
    let Some(close_rel) = snippet.rfind('}') else {
        return Vec::new();
    };
    let insert_pos = (start + close_rel) as u32;
    let mut arms = String::new();
    for pat in rest.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        arms.push_str("    ");
        arms.push_str(pat);
        arms.push_str(" => 0,\n");
    }
    if arms.is_empty() {
        return Vec::new();
    }
    vec![Suggestion::needs_review(
        "add missing match arm(s)",
        Span::new(span.file, insert_pos, insert_pos),
        arms,
    )]
}

fn fix_e0313(span: Span, file: &SourceFile, msg: &str, ctx: &FixContext) -> Vec<Suggestion> {
    let snippet = file.slice(span).trim();
    if msg.contains("enclosing function returning `Result")
        || msg.contains("enclosing function returning `Option")
    {
        let wrapper = if msg.contains("`Result") {
            "Result"
        } else {
            "Option"
        };
        if let Some((fn_name, declaration)) = find_enclosing_fn(span, ctx) {
            if let Some(ret) = ctx.fn_return_types.get(&declaration) {
                return vec![Suggestion::needs_review(
                    format!("handle with `.unwrap_or(...)` or change `{fn_name}` return type to `{wrapper}<{ret}, ...>`"),
                    Span::new(span.file, span.end.saturating_sub(1), span.end),
                    ".unwrap_or(0)",
                )];
            }
        }
        return vec![Suggestion::needs_review(
            "replace `?` with `.unwrap_or(...)`",
            Span::new(span.file, span.end.saturating_sub(1), span.end),
            ".unwrap_or(0)",
        )];
    }
    if !snippet.is_empty() {
        return vec![Suggestion::needs_review(
            "convert the error value before applying `?`",
            span,
            snippet,
        )];
    }
    Vec::new()
}

fn fix_e0314(span: Span, snippet: &str, msg: &str) -> Vec<Suggestion> {
    if msg.contains("else block must exit") {
        let insert_pos = if let Some(rel) = snippet.rfind('}') {
            span.start + rel as u32
        } else {
            span.end
        };
        return vec![Suggestion::safe(
            "add `return` to diverge from `let ... else`",
            Span::new(span.file, insert_pos, insert_pos),
            " return ",
        )];
    }
    if msg.contains("only `loop` can yield a break value") {
        return vec![Suggestion::needs_review(
            "remove the value from `break` or replace `while` with `loop`",
            span,
            "break",
        )];
    }
    Vec::new()
}

fn fix_missing_cap(span: Span, file: &SourceFile, msg: &str, ctx: &FixContext) -> Vec<Suggestion> {
    if msg.contains("no runtime provider") {
        return Vec::new();
    }
    let Some(cap) = extract_backtick_after(msg, "capability `") else {
        return Vec::new();
    };
    if msg.contains("`@step`") {
        let line = file.slice(span);
        let cleaned = strip_cap_from_header(line, cap);
        return vec![Suggestion::needs_review(
            format!("remove `{cap}` from `@step` and move it to `@render`"),
            span,
            cleaned,
        )];
    }
    // Prefer exact HIR-derived header positions when available.
    if let Some((fn_name, declaration)) = find_enclosing_fn(span, ctx) {
        if let Some((existing_uses_close, lbrace)) = ctx.fn_uses_spans.get(&declaration) {
            if let Some(close_span) = existing_uses_close {
                return vec![Suggestion::safe(
                    format!("add `{cap}` to `uses {{ ... }}` on `{fn_name}`"),
                    close_span.shrink_to_start(),
                    format!(", {cap}"),
                )];
            }
            return vec![Suggestion::safe(
                format!("add `uses {{ {cap} }}` to `{fn_name}`"),
                lbrace.shrink_to_start(),
                format!("uses {{ {cap} }} "),
            )];
        }
    }
    // Fallback: scan backwards in source for enclosing `fn ... {`.
    if let Some(sugg) = fallback_insert_uses(span, file.source(), cap) {
        return vec![sugg];
    }
    Vec::new()
}

fn fallback_insert_uses(span: Span, src: &str, cap: &str) -> Option<Suggestion> {
    let limit = clamp_str_offset(src, span.start);
    let fn_pos = rfind_in_code(src, limit, "fn ", true)?;
    let header_tail = &src[fn_pos..limit];
    let lbrace_rel = find_in_code(header_tail, "{", false)?;
    // If `uses { ... }` appears before the body `{`, insert inside it.
    let before_brace = &header_tail[..lbrace_rel];
    if let Some(uses_rel) = find_in_code(before_brace, "uses", true) {
        let after_uses = &header_tail[uses_rel..];
        let u_open = find_in_code(after_uses, "{", false)?;
        let u_close = find_in_code(&after_uses[u_open..], "}", false)? + u_open;
        let inner = after_uses[u_open + 1..u_close].trim();
        if inner.split(',').any(|c| c.trim() == cap) {
            return None;
        }
        let insert_at = (fn_pos + uses_rel + u_close) as u32;
        let repl = if inner.is_empty() {
            format!(" {cap} ")
        } else {
            format!(", {cap}")
        };
        return Some(Suggestion::safe(
            format!("add `{cap}` to `uses {{ ... }}`"),
            Span::new(span.file, insert_at, insert_at),
            repl,
        ));
    }
    let insert_at = (fn_pos + lbrace_rel) as u32;
    Some(Suggestion::safe(
        format!("add `uses {{ {cap} }}` to enclosing function"),
        Span::new(span.file, insert_at, insert_at),
        format!("uses {{ {cap} }} "),
    ))
}

fn fix_e0318(span: Span, file: &SourceFile, msg: &str) -> Vec<Suggestion> {
    let ty = extract_backtick_after(msg, "type `").unwrap_or("");
    let tr = extract_backtick_after(msg, "bound `").unwrap_or("");
    if tr == "Copy" && !ty.is_empty() {
        let needle = format!("struct {ty}");
        if let Some(pos) = find_in_code(file.source(), &needle, true) {
            let line_start = file.source()[..pos].rfind('\n').map_or(0, |i| i + 1);
            let before = &file.source()[line_start..pos];
            if !before.contains("@copy") {
                return vec![Suggestion::needs_review(
                    format!("add `@copy` to struct `{ty}`"),
                    Span::new(span.file, line_start as u32, line_start as u32),
                    "@copy\n",
                )];
            }
        }
    }
    Vec::new()
}

fn fix_e0319(span: Span, snippet: &str, msg: &str) -> Vec<Suggestion> {
    let target = extract_backtick_after(msg, "for `").unwrap_or("i32");
    let wider = match target {
        "i8" | "i16" | "i32" => "i64",
        "u8" | "u16" | "u32" => "u64",
        _ => return Vec::new(),
    };
    let bare = snippet.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    vec![Suggestion::needs_review(
        format!("widen integer literal suffix to `{wider}`"),
        span,
        format!("{bare}{wider}"),
    )]
}

fn fix_e0320(span: Span, snippet: &str, msg: &str) -> Vec<Suggestion> {
    if msg.contains("const generic parameter must have type `usize`") {
        return vec![Suggestion::safe(
            "use `usize` for const generic parameter",
            span,
            "usize",
        )];
    }
    vec![Suggestion::needs_review(
        "adjust pattern to match the scrutinee type",
        span,
        snippet,
    )]
}

fn fix_e0322(span: Span, snippet: &str, msg: &str) -> Vec<Suggestion> {
    if msg.contains("requires both endpoints") {
        let repl = if snippet.starts_with("..") {
            format!("0{snippet}")
        } else {
            format!("{snippet}0")
        };
        return vec![Suggestion::needs_review(
            "provide the missing range endpoint",
            span,
            repl,
        )];
    }
    Vec::new()
}

fn fix_e0323(span: Span, snippet: &str, msg: &str) -> Vec<Suggestion> {
    if msg.contains("missing concrete type arguments") {
        return vec![Suggestion::needs_review(
            "specify concrete generic type argument",
            span,
            format!("{snippet}<i32>"),
        )];
    }
    Vec::new()
}

fn fix_remove_copy_attr(
    span: Span,
    file: &SourceFile,
    msg: &str,
    ctx: &FixContext,
) -> Vec<Suggestion> {
    let name = extract_backtick_after(msg, "struct `")
        .or_else(|| extract_backtick_after(msg, "enum `"));
    if let Some(n) = name {
        if let Some(&attr_span) = ctx.copy_attr_spans.get(n) {
            let expanded = expand_attr_removal(file.source(), attr_span);
            return vec![Suggestion::safe(
                format!("remove `@copy` from `{n}`"),
                expanded,
                "",
            )];
        }
    }
    // Source fallback: scan code tokens only for the nearest `@copy` above `span.start`.
    let limit = file.clamp_offset(span.start);
    if let Some(pos) = rfind_in_code(file.source(), limit, "@copy", true) {
        let raw = Span::new(span.file, pos as u32, (pos + 5) as u32);
        let expanded = expand_attr_removal(file.source(), raw);
        return vec![Suggestion::safe("remove `@copy` attribute", expanded, "")];
    }
    Vec::new()
}

fn strip_cap_from_header(line: &str, cap: &str) -> String {
    if let Some(u) = line.find("uses") {
        if let Some(rel_open) = line[u..].find('{') {
            let open = u + rel_open;
            if let Some(rel_close) = line[open..].find('}') {
                let close = open + rel_close;
                let kept: Vec<&str> = line[open + 1..close]
                    .split(',')
                    .map(str::trim)
                    .filter(|c| !c.is_empty() && *c != cap)
                    .collect();
                let mut out = String::with_capacity(line.len());
                if kept.is_empty() {
                    out.push_str(line[..u].trim_end());
                    out.push_str(&line[close + 1..]);
                } else {
                    out.push_str(&line[..open + 1]);
                    out.push(' ');
                    out.push_str(&kept.join(", "));
                    out.push(' ');
                    out.push_str(&line[close..]);
                }
                return out;
            }
        }
    }
    line.to_owned()
}

fn expand_attr_removal(src: &str, attr_span: Span) -> Span {
    let mut start = attr_span.start as usize;
    let mut end = attr_span.end as usize;
    let bytes = src.as_bytes();
    while start > 0 && matches!(bytes[start - 1], b' ' | b'\t') {
        start -= 1;
    }
    while end < bytes.len() && matches!(bytes[end], b' ' | b'\t') {
        end += 1;
    }
    if end < bytes.len() && bytes[end] == b'\n' && (start == 0 || bytes[start - 1] == b'\n') {
        end += 1;
    } else if start > 0 && bytes[start - 1] != b'\n' && end < bytes.len() && bytes[end] != b'\n' {
        // Keep one separator space between adjacent inline tokens (e.g. `@linear @copy struct`).
        start = attr_span.start as usize;
    }
    Span::new(attr_span.file, start as u32, end as u32)
}

fn fix_mutability(
    span: Span,
    file: &SourceFile,
    msg: &str,
    ctx: &FixContext,
) -> Vec<Suggestion> {
    if msg.contains("shared slice") || msg.contains("read-only") {
        return vec![Suggestion::needs_review(
            "change the parameter or view to `mut`",
            span,
            file.slice(span),
        )];
    }
    let Some(name) = extract_backtick_after(msg, "binding `") else {
        return Vec::new();
    };
    let src = file.source();
    // Prefer exact HIR binding declaration span inside the enclosing function.
    let enclosing = find_enclosing_fn(span, ctx).map(|(_, sp)| sp);
    for (bname, bspan, fn_span, is_param) in &ctx.binding_spans {
        if bname == name
            && enclosing.map_or(true, |ef| ef == *fn_span)
            && bspan.start <= span.start
        {
            let bstart = file.clamp_offset(bspan.start);
            if *is_param {
                let before = &src[..bstart];
                if before.trim_end().ends_with("mut") {
                    return Vec::new();
                }
                return vec![Suggestion::safe(
                    format!("mark parameter `{name}` as `mut`"),
                    bspan.shrink_to_start(),
                    "mut ",
                )];
            }
            let prefix = &src[..bstart];
            if prefix.trim_end().ends_with("let") {
                return vec![Suggestion::safe(
                    format!("declare `{name}` as `let mut {name}`"),
                    bspan.shrink_to_start(),
                    "mut ",
                )];
            }
        }
    }
    // Source fallback: look for `let <name>` in code tokens only before `span.start`.
    // Never rewrite `for <name> in ...` to `for mut <name>` because that mutates the collection.
    let limit = file.clamp_offset(span.start);
    let needle = format!("let {name}");
    if let Some(pos) = rfind_in_code(src, limit, &needle, true) {
        let insert_at = (pos + 4) as u32;
        return vec![Suggestion::safe(
            format!("declare `{name}` as `let mut {name}`"),
            Span::new(span.file, insert_at, insert_at),
            "mut ",
        )];
    }
    Vec::new()
}

fn can_append_clone(snippet: &str) -> bool {
    let trimmed = snippet.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.ends_with(['}', ';']) {
        return false;
    }
    let mut depth = 0i32;
    for ch in trimmed.chars() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '{' | '}' => return false,
            _ if depth == 0 && (ch.is_whitespace() || "+-*/%<>=&|^!,".contains(ch)) => return false,
            _ => {}
        }
    }
    depth == 0
}

fn clone_suggestion(msg: &str, span: Span, snippet: &str, replace_span: bool) -> Vec<Suggestion> {
    if !can_append_clone(snippet) {
        return Vec::new();
    }
    if replace_span {
        vec![Suggestion::needs_review(msg, span, format!("{snippet}.clone()"))]
    } else {
        vec![Suggestion::needs_review(msg, span.shrink_to_end(), ".clone()")]
    }
}

fn fix_e0406(span: Span, file: &SourceFile) -> Vec<Suggestion> {
    let start = file.clamp_offset(span.start);
    let before = &file.source()[..start];
    if before.trim_end().ends_with("mut") {
        let last_word = before.trim_end();
        let word_start = last_word
            .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .map_or(0, |i| i + 1);
        if &last_word[word_start..] == "mut" {
            return Vec::new();
        }
    }
    vec![Suggestion::safe(
        "prefix argument with `mut`",
        Span::new(span.file, start as u32, start as u32),
        "mut ",
    )]
}

fn fix_e0501(span: Span, snippet: &str, msg: &str) -> Vec<Suggestion> {
    if msg.contains("must have type `bool`") {
        return vec![Suggestion::needs_review(
            "turn refinement predicate into a boolean comparison",
            span,
            format!("{snippet} != 0"),
        )];
    }
    if msg.contains("violates `where` predicate") {
        return vec![Suggestion::needs_review(
            "adjust literal to satisfy the `where` constraint",
            span,
            "1",
        )];
    }
    Vec::new()
}

fn fix_no_alloc(span: Span, snippet: &str) -> Vec<Suggestion> {
    if snippet.contains(".push(") {
        return vec![Suggestion::needs_review(
            "use non-allocating `try_push` instead of `push`",
            span,
            snippet.replace(".push(", ".try_push("),
        )];
    }
    if snippet.contains(".insert(") {
        return vec![Suggestion::needs_review(
            "use non-allocating `try_insert` instead of `insert`",
            span,
            snippet.replace(".insert(", ".try_insert("),
        )];
    }
    vec![Suggestion::needs_review(
        "remove heap allocation inside `@no_alloc` function or remove `@no_alloc`",
        span,
        snippet,
    )]
}

fn find_enclosing_fn(span: Span, ctx: &FixContext) -> Option<(&str, Span)> {
    ctx.fn_spans
        .iter()
        .filter(|(_, sp)| sp.file == span.file && sp.start <= span.start && span.end <= sp.end)
        .min_by_key(|(_, sp)| sp.len())
        .map(|(name, sp)| (name.as_str(), *sp))
}

fn default_value_for_type(ty: &str) -> Option<&'static str> {
    match ty {
        "bool" => Some("false"),
        "i8" | "i16" | "i32" | "i64" => Some("0"),
        "u8" | "u16" | "u32" | "u64" => Some("0u32"),
        "usize" => Some("0usize"),
        "isize" => Some("0isize"),
        "f32" | "f64" => Some("0.0"),
        "String" => Some("String.new()"),
        "str" => Some("\"\""),
        "()" => Some("()"),
        t if t.starts_with("Option<") => Some("None"),
        _ => None,
    }
}

fn clamp_str_offset(src: &str, offset: u32) -> usize {
    let mut idx = (offset as usize).min(src.len());
    while idx > 0 && !src.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// If `bytes[i]` starts a comment, raw string, char literal, or string literal,
/// returns the byte index immediately after that non-code token.
/// Advances past a line comment, nested block comment, raw string, char literal, or string literal.
pub fn skip_non_code(bytes: &[u8], mut i: usize) -> Option<usize> {
    let b = *bytes.get(i)?;
    if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
        i += 2;
        while i < bytes.len() && bytes[i] != b'\n' {
            i += 1;
        }
        return Some(i);
    }
    if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
        i += 2;
        let mut depth = 1usize;
        while i < bytes.len() && depth > 0 {
            if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                depth += 1;
                i += 2;
            } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
        }
        return Some(i);
    }
    if b == b'r'
        && (i == 0 || !is_ident_byte(bytes[i - 1]))
        && matches!(bytes.get(i + 1), Some(b'"' | b'#'))
    {
        let mut j = i + 1;
        let mut hashes = 0usize;
        while bytes.get(j) == Some(&b'#') {
            hashes += 1;
            j += 1;
        }
        if bytes.get(j) == Some(&b'"') {
            j += 1;
            while j < bytes.len() {
                if bytes[j] == b'"'
                    && j + 1 + hashes <= bytes.len()
                    && bytes[j + 1..j + 1 + hashes].iter().all(|&h| h == b'#')
                {
                    j += 1 + hashes;
                    break;
                }
                j += 1;
            }
            return Some(j);
        }
    }
    if b == b'\'' {
        i += 1;
        if bytes.get(i) == Some(&b'\\') {
            i = (i + 2).min(bytes.len());
        } else {
            while i < bytes.len() && bytes[i] != b'\'' && bytes[i] != b'\n' {
                i += 1;
            }
        }
        if bytes.get(i) == Some(&b'\'') {
            i += 1;
        }
        return Some(i);
    }
    if b == b'"' {
        i += 1;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i = (i + 2).min(bytes.len()),
                b'"' => {
                    i += 1;
                    break;
                }
                _ => i += 1,
            }
        }
        return Some(i);
    }
    None
}

fn find_in_code(src: &str, needle: &str, word_boundary: bool) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    let bytes = src.as_bytes();
    let nbytes = needle.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_non_code(bytes, i) {
            i = next;
            continue;
        }
        if bytes[i..].starts_with(nbytes) {
            let prev_ok = !word_boundary
                || nbytes[0] == b'@'
                || i == 0
                || !is_ident_byte(bytes[i - 1]);
            let after = i + nbytes.len();
            let next_ok = !word_boundary
                || !is_ident_byte(nbytes[nbytes.len() - 1])
                || !bytes.get(after).is_some_and(|&b| is_ident_byte(b));
            if prev_ok && next_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn rfind_in_code(src: &str, limit: usize, needle: &str, word_boundary: bool) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    let bytes = src.as_bytes();
    let nbytes = needle.as_bytes();
    let end = limit.min(bytes.len());
    let mut i = 0usize;
    let mut last = None;
    while i < end {
        if let Some(next) = skip_non_code(bytes, i) {
            i = next;
            continue;
        }
        if i + nbytes.len() <= end && bytes[i..end].starts_with(nbytes) {
            let prev_ok = !word_boundary
                || nbytes[0] == b'@'
                || i == 0
                || !is_ident_byte(bytes[i - 1]);
            let after = i + nbytes.len();
            let next_ok = !word_boundary
                || !is_ident_byte(nbytes[nbytes.len() - 1])
                || !bytes.get(after).is_some_and(|&b| is_ident_byte(b));
            if prev_ok && next_ok {
                last = Some(i);
            }
        }
        i += 1;
    }
    last
}

fn slice_safe(src: &str, span: Span) -> &str {
    let mut s = (span.start as usize).min(src.len());
    while s > 0 && !src.is_char_boundary(s) {
        s -= 1;
    }
    let mut e = (span.end as usize).min(src.len()).max(s);
    while e > s && !src.is_char_boundary(e) {
        e -= 1;
    }
    &src[s..e]
}

fn extract_first_backtick(msg: &str) -> Option<&str> {
    let start = msg.find('`')? + 1;
    let end = msg[start..].find('`')? + start;
    Some(&msg[start..end])
}

fn extract_backtick_after<'a>(msg: &'a str, marker: &str) -> Option<&'a str> {
    let start = msg.find(marker)? + marker.len();
    let end = msg[start..].find('`')? + start;
    Some(&msg[start..end])
}

fn extract_all_backticks(msg: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = msg;
    while let Some(s) = rest.find('`') {
        let after = &rest[s + 1..];
        let Some(e) = after.find('`') else {
            break;
        };
        out.push(&after[..e]);
        rest = &after[e + 1..];
    }
    out
}

fn parse_expected_found(msg: &str) -> Option<(&str, &str)> {
    let exp = extract_backtick_after(msg, "expected `")?;
    let rest = &msg[msg.find("expected `")? + "expected `".len() + exp.len()..];
    let found = extract_backtick_after(rest, "found `")?;
    Some((exp, found))
}

/// Scans ordinary string literals in `source` and produces safe edits doubling
/// unescaped `{` -> `{{` and `}` -> `}}` for Edition 0.5 string interpolation migration.
///
/// Raw strings (`r#"..."#`), comments, char literals, `\u{...}` escapes, and
/// already-doubled `{{` / `}}` pairs are left untouched so migration is idempotent.
pub fn synthesize_edition_05_brace_edits(source: &str, file: FileId) -> Vec<Suggestion> {
    let bytes = source.as_bytes();
    let mut edits = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        // Line comment
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Nested block comment
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Raw string literal r#"..."# (not interpolated)
        if b == b'r'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
            && matches!(bytes.get(i + 1), Some(b'"' | b'#'))
        {
            let mut j = i + 1;
            let mut hashes = 0usize;
            while bytes.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            if bytes.get(j) == Some(&b'"') {
                j += 1;
                while j < bytes.len() {
                    if bytes[j] == b'"'
                        && j + 1 + hashes <= bytes.len()
                        && bytes[j + 1..j + 1 + hashes].iter().all(|&h| h == b'#')
                    {
                        j += 1 + hashes;
                        break;
                    }
                    j += 1;
                }
                i = j;
                continue;
            }
        }
        // Loop label (`'outer`) or char literal (handle `\u{...}` and `\xHH` escapes without desyncing).
        if b == b'\'' {
            i += 1;
            if let Some(ch) = source[i..].chars().next() {
                if ch.is_ascii_alphabetic() || ch == '_' {
                    let mut end = i + ch.len_utf8();
                    for c in source[end..].chars() {
                        if c.is_ascii_alphanumeric() || c == '_' {
                            end += c.len_utf8();
                        } else {
                            break;
                        }
                    }
                    if bytes.get(end) != Some(&b'\'') {
                        i = end;
                        continue;
                    }
                }
            }
            if bytes.get(i) == Some(&b'\\') {
                if bytes.get(i + 1) == Some(&b'u') && bytes.get(i + 2) == Some(&b'{') {
                    i += 3;
                    while i < bytes.len() && bytes[i] != b'}' && bytes[i] != b'\'' && bytes[i] != b'\n' {
                        i += 1;
                    }
                    if bytes.get(i) == Some(&b'}') {
                        i += 1;
                    }
                } else if bytes.get(i + 1) == Some(&b'x') {
                    i += 2;
                    let mut hex = 0usize;
                    while hex < 2 && bytes.get(i).is_some_and(|c| c.is_ascii_hexdigit()) {
                        i += 1;
                        hex += 1;
                    }
                } else {
                    i = (i + 2).min(bytes.len());
                }
            } else {
                while i < bytes.len() && bytes[i] != b'\'' && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            if bytes.get(i) == Some(&b'\'') {
                i += 1;
            }
            continue;
        }
        // Ordinary double-quoted string literal
        if b == b'"' {
            i += 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => {
                        if bytes.get(i + 1) == Some(&b'u') && bytes.get(i + 2) == Some(&b'{') {
                            i += 3;
                            while i < bytes.len() && bytes[i] != b'}' && bytes[i] != b'"' {
                                i += 1;
                            }
                            if bytes.get(i) == Some(&b'}') {
                                i += 1;
                            }
                        } else {
                            i = (i + 2).min(bytes.len());
                        }
                    }
                    b'"' => {
                        i += 1;
                        break;
                    }
                    b'{' => {
                        if bytes.get(i + 1) == Some(&b'{') {
                            i += 2;
                        } else {
                            let sp = Span::new(file, i as u32, (i + 1) as u32);
                            edits.push(Suggestion::safe(
                                "escape literal `{` for edition 0.5",
                                sp,
                                "{{",
                            ));
                            i += 1;
                        }
                    }
                    b'}' => {
                        if bytes.get(i + 1) == Some(&b'}') {
                            i += 2;
                        } else {
                            let sp = Span::new(file, i as u32, (i + 1) as u32);
                            edits.push(Suggestion::safe(
                                "escape literal `}` for edition 0.5",
                                sp,
                                "}}",
                            ));
                            i += 1;
                        }
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        i += 1;
    }
    edits
}

/// Applies non-overlapping edits deterministically to `source`, returning the
/// rewritten text and the exact subset of edits applied.
pub fn apply_non_overlapping_edits(source: &str, edits: &[Suggestion]) -> (String, Vec<Suggestion>) {
    let mut sorted: Vec<&Suggestion> = edits.iter().collect();
    sorted.sort_unstable_by(|a, b| {
        a.span
            .start
            .cmp(&b.span.start)
            .then_with(|| a.span.end.cmp(&b.span.end))
            .then_with(|| a.replacement.cmp(&b.replacement))
    });

    let mut accepted: Vec<Suggestion> = Vec::with_capacity(sorted.len());
    let mut last_end: Option<usize> = None;
    let mut last_span: Option<(u32, u32)> = None;
    for edit in sorted {
        let s = edit.span.start as usize;
        let e = edit.span.end as usize;
        if s > e || e > source.len() || !source.is_char_boundary(s) || !source.is_char_boundary(e) {
            continue;
        }
        if last_span == Some((edit.span.start, edit.span.end)) {
            continue;
        }
        if let Some(prev_end) = last_end {
            if s < prev_end {
                continue;
            }
        }
        last_end = Some(e);
        last_span = Some((edit.span.start, edit.span.end));
        accepted.push(edit.clone());
    }

    if accepted.is_empty() {
        return (source.to_owned(), accepted);
    }

    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    for edit in &accepted {
        let s = edit.span.start as usize;
        let e = edit.span.end as usize;
        out.push_str(&source[cursor..s]);
        out.push_str(&edit.replacement);
        cursor = e;
    }
    out.push_str(&source[cursor..]);
    (out, accepted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levenshtein_and_nearest_match_are_deterministic() {
        assert_eq!(levenshtein("count", "count"), 0);
        assert_eq!(levenshtein("coutn", "count"), 2);
        assert_eq!(
            nearest_match("coutn", ["amount", "count", "mount"], 2),
            Some("count")
        );
        assert_eq!(nearest_match("xyz", ["count", "value"], 2), None);
    }

    #[test]
    fn synthesizes_and_applies_core_safe_fixes() {
        let mut sm = SourceMap::new();
        let src = "fn f(mut x: i32) {\n    let a = Option::None\n    f(x)\n}\n";
        let fid = sm.add_file("demo.slime", src);
        let colons = src.find("::").expect(":: present") as u32;
        let arg_x = (src.find("f(x)").expect("f(x) present") + 2) as u32;
        let mut diags = vec![
            Diagnostic::error("`::` is not used in Slime")
                .with_code("E0008")
                .with_primary(Span::new(fid, colons, colons + 2), "unexpected `::`"),
            Diagnostic::error("mutable parameter requires `mut` at call site")
                .with_code("E0406")
                .with_primary(Span::new(fid, arg_x, arg_x + 1), "prefix with `mut`"),
        ];
        synthesize_suggestions(&mut diags, &sm, &FixContext::default());
        assert!(diags[0].has_safe_suggestion());
        assert!(diags[1].has_safe_suggestion());
        let edits: Vec<Suggestion> = diags
            .iter()
            .flat_map(|d| d.suggestions.iter().filter(|s| s.is_safe()).cloned())
            .collect();
        let (rewritten, applied) = apply_non_overlapping_edits(src, &edits);
        assert_eq!(applied.len(), 2);
        assert_eq!(
            rewritten,
            "fn f(mut x: i32) {\n    let a = Option.None\n    f(mut x)\n}\n"
        );
    }

    #[test]
    fn edition_05_brace_migration_is_idempotent_and_skips_raw_and_unicode() {
        let src = "let s = \"a={x}, u=\\u{41}\"\nlet r = r#\"{keep}\"#\n// {comment}\nlet c = '{'\n";
        let fid = FileId(0);
        let edits = synthesize_edition_05_brace_edits(src, fid);
        let (once, applied) = apply_non_overlapping_edits(src, &edits);
        assert_eq!(applied.len(), 2);
        assert_eq!(
            once,
            "let s = \"a={{x}}, u=\\u{41}\"\nlet r = r#\"{keep}\"#\n// {comment}\nlet c = '{'\n"
        );
        let second = synthesize_edition_05_brace_edits(&once, fid);
        assert!(second.is_empty(), "expected idempotent migration, got {second:?}");
    }

    const ALL_BUILTINS: &[&str] = &[
        "bool", "i8", "i16", "i32", "i64", "isize", "u8", "u16", "u32", "u64", "usize",
        "f32", "f64", "char", "str", "String", "vec2", "vec2f", "vec3", "vec3f", "vec4",
        "vec4f", "vec2i", "vec3i", "vec4i", "vec2u", "vec3u", "vec4u", "mat2", "mat3", "mat4",
        "texture2d", "texturecube", "depth_texture2d", "sampler", "comparison_sampler",
        "dpdx", "dpdy", "fwidth", "fma", "discard", "Range", "Option", "Result", "Vec",
        "table", "columns", "gpu_buf", "gpu_columns", "Id", "Map", "Set", "StrSpan",
        "ByteSpan", "StrSpan64", "Owned", "FmtError", "Shared", "Box", "Fn", "FnMut", "FnOnce",
        "Ptr", "MutPtr", "Secret", "Chan", "RecvState", "SendOwnedResult", "RecvWaitResult",
        "SendWaitResult", "IoError", "DbError", "FsMeta", "SockAddr", "File", "TcpListener",
        "TcpStream", "DbConn", "DbStmt", "DbTx", "DbRows", "HttpReq", "WsSession", "WsFrame",
        "TlsServerCtx", "TlsClientCtx", "TlsStream", "DesktopWindow", "PickedFile", "Lock", "AtomicU64", "AtomicBool",
        "embed", "sql_check", "Tape", "Run", "Branch", "DiffWitness", "TableStats",
        "CapacityError", "HistoryError", "TapeError", "CheckError", "Some", "None", "Ok",
        "Err", "Copy", "Eq", "Ord", "Hash", "Default", "Display", "Debug", "Sized",
        "Gpu", "Window", "Input", "Audio", "Clock", "Fs", "Net", "Random", "Env", "Args",
        "Db", "Console", "Stdio", "Process", "Http", "Ws", "Tls", "min", "swap", "replace",
        "max", "clamp", "abs", "sqrt", "sin", "cos", "tan", "atan2", "asin", "acos", "sign",
        "exp2", "refract", "floor", "fract", "reflect", "ceil", "round", "div_rn", "pow",
        "exp", "log", "log2", "normalize", "dot", "cross", "lerp", "mix", "smoothstep",
        "step", "simulate", "replay", "load_tape", "print", "println", "dbg", "fmt_into",
        "true", "false", "length",
    ];

    fn one_edit_variants(word: &str) -> Vec<String> {
        let chars: Vec<char> = word.chars().collect();
        let mut out = Vec::new();
        for i in 0..chars.len() {
            let mut del = chars.clone();
            del.remove(i);
            if !del.is_empty() {
                out.push(del.into_iter().collect());
            }
            for ch in ['a', 'x', 'z'] {
                if chars[i] != ch {
                    let mut sub = chars.clone();
                    sub[i] = ch;
                    out.push(sub.into_iter().collect());
                }
            }
            if i + 1 < chars.len() && chars[i] != chars[i + 1] {
                let mut swp = chars.clone();
                swp.swap(i, i + 1);
                out.push(swp.into_iter().collect());
            }
        }
        for i in 0..=chars.len() {
            for ch in ['a', 'x'] {
                let mut ins = chars.clone();
                ins.insert(i, ch);
                out.push(ins.into_iter().collect());
            }
        }
        out
    }

    fn two_edit_samples(word: &str) -> Vec<String> {
        let chars: Vec<char> = word.chars().collect();
        let mut out = Vec::new();
        if chars.len() >= 3 {
            let mut del2 = chars.clone();
            del2.remove(0);
            del2.remove(0);
            out.push(del2.into_iter().collect());
            let mut sub2 = chars.clone();
            let last = sub2.len() - 1;
            sub2[0] = if sub2[0] == 'q' { 'w' } else { 'q' };
            sub2[last] = if sub2[last] == 'z' { 'y' } else { 'z' };
            out.push(sub2.into_iter().collect());
        }
        for prefix in ["a", "x"] {
            let mut s = String::from(prefix);
            s.push_str(word);
            s.push('z');
            out.push(s);
        }
        if chars.len() >= 2 {
            let mut swp = chars;
            let last = swp.len() - 1;
            swp.swap(0, last);
            if swp.iter().collect::<String>() != word {
                out.push(swp.into_iter().collect());
            }
        }
        out
    }

    #[test]
    fn fuzzy_typo_fixes_never_rewrite_misspelled_builtins_to_another_builtin() {
        let builtin_set: BTreeSet<&str> = ALL_BUILTINS.iter().copied().collect();
        let mut ctx = FixContext::default();
        for &b in ALL_BUILTINS {
            ctx.symbols.insert(b.to_owned());
        }
        let mut violations = Vec::new();
        for &b in ALL_BUILTINS {
            let mut variants = one_edit_variants(b);
            variants.extend(two_edit_samples(b));
            for typo in variants {
                if builtin_set.contains(typo.as_str()) || typo.eq_ignore_ascii_case(b) {
                    continue;
                }
                let mut sm = SourceMap::new();
                let src = format!("fn f() {{ {typo}() }}\n");
                let fid = sm.add_file("t.slime", &src);
                let start = src.find(&typo).expect("typo present") as u32;
                let span = Span::new(fid, start, start + typo.len() as u32);
                let mut diags = vec![
                    Diagnostic::error(format!("cannot find value `{typo}` in this scope"))
                        .with_code("E0211")
                        .with_primary(span, "not found"),
                ];
                synthesize_suggestions(&mut diags, &sm, &ctx);
                for s in &diags[0].suggestions {
                    if s.is_safe()
                        && builtin_set.contains(s.replacement.as_str())
                        && !s.replacement.eq_ignore_ascii_case(&typo)
                    {
                        violations.push(format!("{b} -> {typo} auto-rewritten to {}", s.replacement));
                    }
                }
            }
        }
        assert!(
            violations.is_empty(),
            "unsafe builtin typo auto-fixes ({}):\n{}",
            violations.len(),
            violations.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
        );
    }

    #[test]
    fn typo_suggestion_allows_only_pure_case_changes_as_safe() {
        let sp = Span::new(FileId(0), 0, 4);
        assert!(typo_suggestion("ATAN", "atan", "did you mean `atan`?".into(), sp).is_safe());
        assert!(!typo_suggestion("atan", "tan", "did you mean `tan`?".into(), sp).is_safe());
    }

    #[test]
    fn unresolved_ident_never_auto_replaces_compound_span() {
        let src = "fn f() { let stance = 1\n Stance { x: 1 } }\n";
        let mut sm = SourceMap::new();
        let fid = sm.add_file("compound.slime", src);
        let start = src.find("Stance").expect("Stance present") as u32;
        let end = start + "Stance { x: 1 }".len() as u32;
        let mut ctx = FixContext::default();
        ctx.symbols.insert("stance".to_owned());
        let mut diags = vec![
            Diagnostic::error("cannot find value `Stance` in this scope")
                .with_code("E0211")
                .with_primary(Span::new(fid, start, end), "not found"),
        ];
        synthesize_suggestions(&mut diags, &sm, &ctx);
        assert!(
            diags[0].suggestions.iter().all(|s| !s.is_safe()),
            "compound span must not be marked safe: {:?}",
            diags[0].suggestions
        );
    }

    #[test]
    fn clone_suggestion_skips_blocks_braces_and_binary_expressions() {
        let sp = Span::new(FileId(0), 0, 5);
        for bad in ["}", "for x in y { x }", "if a { b } else { c }", "p.top + 1", "a\nb", ""] {
            assert!(clone_suggestion("m", sp, bad, true).is_empty(), "should reject {bad:?}");
            assert!(clone_suggestion("m", sp, bad, false).is_empty(), "should reject {bad:?}");
        }
        for good in ["items[0]", "user.name", "f(a, b)", "x"] {
            assert_eq!(clone_suggestion("m", sp, good, true)[0].replacement, format!("{good}.clone()"));
            assert_eq!(clone_suggestion("m", sp, good, false)[0].replacement, ".clone()");
        }
    }

    #[test]
    fn loop_label_before_string_still_escapes_edition_05_braces() {
        let src = "fn f(x: i32) {\n    'outer: loop {\n        let s = \"hi {x}\"\n        assert s == \"hi {x}\"\n        break 'outer\n    }\n}\n";
        let edits = synthesize_edition_05_brace_edits(src, FileId(0));
        let (out, accepted) = apply_non_overlapping_edits(src, &edits);
        assert_eq!(accepted.len(), 4, "expected 4 brace escapes, got: {edits:?}");
        assert!(out.contains("let s = \"hi {{x}}\""), "got:\n{out}");
        assert!(out.contains("assert s == \"hi {{x}}\""), "got:\n{out}");
        assert!(out.contains("break 'outer"), "got:\n{out}");
    }

    #[test]
    fn unavailable_capability_does_not_suggest_adding_the_declared_effect() {
        let src = "pub fn main() uses { Chan } {}\n";
        let mut sm = SourceMap::new();
        let fid = sm.add_file("cap.slime", src);
        let span = Span::new(fid, 0, src.trim_end().len() as u32);
        let mut diags = vec![
            Diagnostic::error(
                "no runtime provider for capability `Chan` is available on this target yet",
            )
            .with_code("E0315")
            .with_primary(span, "unavailable capability `Chan`"),
        ];
        synthesize_suggestions(&mut diags, &sm, &FixContext::default());
        assert!(
            diags[0].suggestions.is_empty(),
            "unexpected circular suggestion: {:?}",
            diags[0].suggestions
        );
    }
}
