//! Offline compiler error catalog and language/stdlib topic guide (`slime explain`).

use crate::commands::json_escape;

/// Parsed CLI options for `slime explain`.
///
/// Structured as an enum so Wave 3 (Ticket 07) can add a `Codegen` variant for
/// `slime explain codegen <file|pkg> --fn <NAME>` with minimal diff.
#[derive(Clone, Debug)]
pub(crate) enum ExplainArgs {
    List { json: bool },
    Entry { query: String, json: bool },
    Codegen(crate::codegen_explain::CodegenArgs),
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExampleKind {
    Source,
    Gpu,
    Interop,
    Release,
    Package,
    Internal,
}

#[derive(Clone, Copy)]
struct ErrorEntry {
    code: &'static str,
    phase: &'static str,
    #[cfg_attr(not(test), allow(dead_code))]
    kind: ExampleKind,
    summary: &'static str,
    fix: &'static str,
    failing: &'static str,
    fixed: &'static str,
}

#[derive(Clone, Copy)]
struct TopicEntry {
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    body: &'static str,
}

impl ExplainArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        if args.first().map(String::as_str) == Some("codegen") {
            return crate::codegen_explain::CodegenArgs::parse(&args[1..]).map(Self::Codegen);
        }
        let mut list = false;
        let mut json = false;
        let mut query = None;
        for arg in args {
            match arg.as_str() {
                "--list" => list = true,
                "--json" => json = true,
                flag if flag.starts_with('-') => {
                    return Err(format!("unknown option `{flag}` for `slime explain`"));
                }
                pos => {
                    if query.is_some() {
                        return Err(format!("unexpected extra argument `{pos}` for `slime explain`"));
                    }
                    query = Some(pos.to_owned());
                }
            }
        }
        if list {
            if query.is_some() {
                return Err("`slime explain --list` does not take a query argument".to_owned());
            }
            return Ok(Self::List { json });
        }
        let query = query.ok_or_else(|| {
            "usage: slime explain <E0xxx|E_*|topic> [--json]  (or `--list`, or `codegen <file|pkg> --fn <NAME> [--target native|web|gpu] [--json]`)"
                .to_owned()
        })?;
        Ok(Self::Entry { query, json })
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        match self {
            Self::Codegen(args) => args.run(),
            Self::List { json } => {
                if json {
                    println!("{}", list_json());
                } else {
                    print!("{}", list_human());
                }
                Ok(0)
            }
            Self::Entry { query, json } => {
                if let Some(err) = find_error(&query) {
                    if json {
                        println!("{}", error_json(err));
                    } else {
                        print!("{}", error_human(err));
                    }
                    return Ok(0);
                }
                if let Some(topic) = find_topic(&query) {
                    if json {
                        println!("{}", topic_json(topic));
                    } else {
                        print!("{}", topic_human(topic));
                    }
                    return Ok(0);
                }
                Err(format!(
                    "unknown error code or topic `{query}` (run `slime explain --list`)"
                ))
            }
        }
    }
}

/// Looks up an error code or documentation topic and renders it as RFC 8259 JSON.
pub(crate) fn explain_query_json(query: &str) -> Result<String, String> {
    if query.trim() == "--list" {
        return Ok(list_json());
    }
    if let Some(err) = find_error(query) {
        return Ok(error_json(err));
    }
    if let Some(topic) = find_topic(query) {
        return Ok(topic_json(topic));
    }
    Err(format!(
        "unknown error code or topic `{query}` (run `slime explain --list`)"
    ))
}

fn find_error(query: &str) -> Option<&'static ErrorEntry> {
    let normalized = query.trim().to_ascii_uppercase();
    ERROR_CATALOG.iter().find(|e| e.code == normalized)
}

fn find_topic(query: &str) -> Option<&'static TopicEntry> {
    let normalized = query.trim().to_ascii_lowercase().replace('-', "_").replace('/', ".");
    TOPICS.iter().find(|t| {
        t.name == normalized || t.aliases.iter().any(|a| *a == normalized)
    })
}

fn quote(s: &str) -> String {
    format!("\"{}\"", json_escape(s))
}

fn list_human() -> String {
    let mut out = String::from("Error codes:\n");
    for e in ERROR_CATALOG {
        out.push_str(&format!("  {:<22} [{}] {}\n", e.code, e.phase, e.summary));
    }
    out.push_str("\nTopics:\n");
    for t in TOPICS {
        out.push_str(&format!("  {:<22} {}\n", t.name, t.summary));
    }
    out
}

fn list_json() -> String {
    let errors = ERROR_CATALOG
        .iter()
        .map(|e| {
            format!(
                r#"{{"code":{},"phase":{},"summary":{}}}"#,
                quote(e.code),
                quote(e.phase),
                quote(e.summary)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let topics = TOPICS
        .iter()
        .map(|t| {
            let aliases = t.aliases.iter().map(|a| quote(a)).collect::<Vec<_>>().join(",");
            format!(
                r#"{{"topic":{},"aliases":[{aliases}],"summary":{}}}"#,
                quote(t.name),
                quote(t.summary)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(r#"{{"schema_version":1,"errors":[{errors}],"topics":[{topics}]}}"#)
}

fn error_human(e: &ErrorEntry) -> String {
    format!(
        "{} [{}]\n{}\n\nFix: {}\n\nFailing example:\n{}\n\nFixed example:\n{}\n",
        e.code, e.phase, e.summary, e.fix, e.failing, e.fixed
    )
}

fn error_json(e: &ErrorEntry) -> String {
    format!(
        r#"{{"schema_version":1,"kind":"error","code":{},"phase":{},"summary":{},"fix":{},"failing":{},"fixed":{}}}"#,
        quote(e.code),
        quote(e.phase),
        quote(e.summary),
        quote(e.fix),
        quote(e.failing),
        quote(e.fixed)
    )
}

fn topic_human(t: &TopicEntry) -> String {
    format!("{}\n{}\n\n{}\n", t.name, t.summary, t.body)
}

fn topic_json(t: &TopicEntry) -> String {
    let aliases = t.aliases.iter().map(|a| quote(a)).collect::<Vec<_>>().join(",");
    format!(
        r#"{{"schema_version":1,"kind":"topic","topic":{},"aliases":[{aliases}],"summary":{},"body":{}}}"#,
        quote(t.name),
        quote(t.summary),
        quote(t.body)
    )
}

const ERROR_CATALOG: &[ErrorEntry] = &[
    // Lexical (E0001..E0099)
    ErrorEntry { code: "E0001", phase: "lexer", kind: ExampleKind::Source, summary: "Invalid or unexpected character/token in source.", fix: "Remove stray punctuation or replace non-ASCII delimiters with valid Slime syntax.", failing: "fn main() -> i32 { $ 1 }", fixed: "fn main() -> i32 { 1 }" },
    ErrorEntry { code: "E0002", phase: "lexer", kind: ExampleKind::Source, summary: "Unterminated block comment.", fix: "Add a matching closing `*/` (block comments nest in Slime).", failing: "/* unterminated\nfn main() -> i32 { 1 }", fixed: "/* terminated */\nfn main() -> i32 { 1 }" },
    ErrorEntry { code: "E0003", phase: "lexer", kind: ExampleKind::Source, summary: "Unterminated string literal.", fix: "Close the string with `\"` (or match `#` delimiters on raw strings `r#\"...\"#`).", failing: "fn main() -> str { \"hello }", fixed: "fn main() -> str { \"hello\" }" },
    ErrorEntry { code: "E0004", phase: "lexer", kind: ExampleKind::Source, summary: "Empty or unterminated character literal.", fix: "Write exactly one Unicode scalar inside single quotes, e.g. `'a'` or `'\\n'`.", failing: "fn main() -> i32 { let c = ''\n 1 }", fixed: "fn main() -> i32 { let c = 'a'\n 1 }" },
    ErrorEntry { code: "E0005", phase: "lexer", kind: ExampleKind::Source, summary: "Floating-point exponent has no digits.", fix: "Provide digits after `e`/`E`, e.g. `1.0e-3`.", failing: "fn main() -> f64 { 1.0e }", fixed: "fn main() -> f64 { 1.0e0 }" },
    ErrorEntry { code: "E0006", phase: "lexer", kind: ExampleKind::Source, summary: "Invalid digit for integer literal radix.", fix: "Use only `0-1` for `0b`, `0-7` for `0o`, `0-9` for decimal, and `0-9a-fA-F` for `0x`.", failing: "fn main() -> i32 { 0b102 }", fixed: "fn main() -> i32 { 0b101 }" },
    ErrorEntry { code: "E0007", phase: "lexer", kind: ExampleKind::Source, summary: "Invalid escape sequence in string or char literal.", fix: "Use valid escapes: `\\n`, `\\r`, `\\t`, `\\\\`, `\\\"`, `\\'`, `\\0`, `\\xHH`, or `\\u{H+}`.", failing: "fn main() -> str { \"\\q\" }", fixed: "fn main() -> str { \"\\\\q\" }" },
    ErrorEntry { code: "E0008", phase: "lexer", kind: ExampleKind::Source, summary: "`::` is not used in Slime.", fix: "Use `.` for module paths, associated functions, and enum variants (e.g. `Option.None`, `World.new()`).", failing: "enum M { A, B }\nfn main() -> M { M::A }", fixed: "enum M { A, B }\nfn main() -> M { M.A }" },
    // Syntax (E0100..E0199)
    ErrorEntry { code: "E0101", phase: "parser", kind: ExampleKind::Source, summary: "Syntax error or reserved keyword used as identifier.", fix: "Rename the identifier or match Slime's grammar (`slime explain --list` or `docs/spec/01-grammar-and-types.md`).", failing: "fn main() -> i32 { let x = + }", fixed: "fn main() -> i32 { let x = 1\n x }" },
    ErrorEntry { code: "E0102", phase: "parser", kind: ExampleKind::Source, summary: "Unclosed block or delimiter.", fix: "Add the matching `}`, `)`, or `]`.", failing: "fn main() -> i32 { 1", fixed: "fn main() -> i32 { 1 }" },
    ErrorEntry { code: "E0103", phase: "parser", kind: ExampleKind::Source, summary: "Invalid `comptime for` target; expected `T.fields` or `T.variants`.", fix: "Iterate over `.fields` on a struct or `.variants` on an enum in `comptime for`.", failing: "struct S { x: i32 }\nfn main() { comptime for f in S { } }", fixed: "struct S { x: i32 }\nfn main() { comptime for f in S.fields { } }" },
    ErrorEntry { code: "E0108", phase: "parser", kind: ExampleKind::Source, summary: "Range operators (`..`, `..=`) are non-associative.", fix: "Add explicit parentheses or rewrite as a single range expression.", failing: "fn main() -> bool { let r = 0..1..2\n true }", fixed: "fn main() -> bool { let r = 0..2\n true }" },
    ErrorEntry { code: "E0199", phase: "parser", kind: ExampleKind::Internal, summary: "Source nesting exceeded the parser recursion limit (96).", fix: "Flatten deeply nested blocks, expressions, or types into helper functions.", failing: "fn f() -> i32 { (((... 100 levels ...))) }", fixed: "fn f() -> i32 { let inner = 1\n inner }" },
    // Attributes, resolution, and packages (E0200..E0299)
    ErrorEntry { code: "E0200", phase: "hir", kind: ExampleKind::Source, summary: "Attribute does not accept arguments.", fix: "Remove the `(...)` argument list from the attribute (e.g. write `@copy`, `@no_alloc`).", failing: "@copy(1) struct P { x: i32 }", fixed: "@copy struct P { x: i32 }" },
    ErrorEntry { code: "E0201", phase: "hir/pkg", kind: ExampleKind::Source, summary: "Invalid `@gpu` stage attribute or missing/unreadable `slime.toml` manifest.", fix: "Choose exactly one stage (`@gpu(vertex)`, `@gpu(fragment)`, or `@gpu(compute)`) or fix the manifest path.", failing: "@gpu(bogus) fn k() {}", fixed: "@gpu(compute) @workgroup_size(1) fn k() {}" },
    ErrorEntry { code: "E0202", phase: "hir/vfs", kind: ExampleKind::Source, summary: "`@export` symbol override must be a string literal (or invalid package path).", fix: "Use `@export` or `@export(\"c_symbol_name\")`.", failing: "@export(123) fn f() -> i32 { 1 }", fixed: "@export(\"f_sym\") fn f() -> i32 { 1 }" },
    ErrorEntry { code: "E0203", phase: "hir", kind: ExampleKind::Source, summary: "`@location` expects a single non-negative integer index.", fix: "Write `@location(0)`, `@location(1)`, etc.", failing: "@gpu(vertex) fn v(@location(a) p: vec2) -> @builtin(position) vec4 { vec4(p.x, p.y, 0.0, 1.0) }", fixed: "@gpu(vertex) fn v(@location(0) p: vec2) -> @builtin(position) vec4 { vec4(p.x, p.y, 0.0, 1.0) }" },
    ErrorEntry { code: "E0204", phase: "hir", kind: ExampleKind::Source, summary: "`@builtin` expects a single identifier name.", fix: "Use a valid builtin name such as `@builtin(position)`, `@builtin(vertex_index)`, or `@builtin(global_invocation_id)`.", failing: "@gpu(vertex) fn v(@builtin(0) i: u32) -> @builtin(position) vec4 { vec4(0.0, 0.0, 0.0, 1.0) }", fixed: "@gpu(vertex) fn v(@builtin(vertex_index) i: u32) -> @builtin(position) vec4 { vec4(0.0, 0.0, 0.0, 1.0) }" },
    ErrorEntry { code: "E0205", phase: "hir", kind: ExampleKind::Source, summary: "`@storage` expects `read` or `read_write`.", fix: "Annotate storage parameters with `@storage(read)` or `@storage(read_write)`.", failing: "@gpu(compute) @workgroup_size(1) fn k(@storage(invalid) buf: [f32]) {}", fixed: "@gpu(compute) @workgroup_size(1) fn k(@storage(read) buf: [f32]) {}" },
    ErrorEntry { code: "E0206", phase: "hir", kind: ExampleKind::Source, summary: "`@workgroup_size` expects 1 to 3 positive integer dimensions.", fix: "Write `@workgroup_size(64)` or `@workgroup_size(8, 8, 1)`.", failing: "@gpu(compute) @workgroup_size(0) fn k() {}", fixed: "@gpu(compute) @workgroup_size(64) fn k() {}" },
    ErrorEntry { code: "E0207", phase: "hir", kind: ExampleKind::Source, summary: "`@budget` expects a valid comparison.", fix: "Write e.g. `@!budget(binary_kb <= 512)`, `@!budget(gzip_kb <= 48)`, or `@budget(frame_ms <= 8.0)`.", failing: "@!budget(binary_kb) fn main() -> i32 { 0 }", fixed: "@!budget(binary_kb <= 512)\nfn main() -> i32 { 0 }" },
    ErrorEntry { code: "E0208", phase: "hir", kind: ExampleKind::Source, summary: "`@derive` argument must be a trait name.", fix: "Pass trait identifiers such as `Eq` or `Default`.", failing: "@derive(123) struct P { x: i32 }", fixed: "@copy struct P { x: i32 }" },
    ErrorEntry { code: "E0209", phase: "hir", kind: ExampleKind::Internal, summary: "Warning: unrecognized attribute `@name`.", fix: "Check attribute spelling (`@copy`, `@no_alloc`, `@export`, `@gpu(...)`, `@world`, `@step`, `@render`, `@params`, `@budget`).", failing: "@cpy struct P { x: i32 }", fixed: "@copy struct P { x: i32 }" },
    ErrorEntry { code: "E0210", phase: "hir", kind: ExampleKind::Source, summary: "Duplicate top-level definition.", fix: "Rename or remove one of the conflicting declarations.", failing: "fn dup() -> i32 { 1 }\nfn dup() -> i32 { 2 }", fixed: "fn dup_a() -> i32 { 1 }\nfn dup_b() -> i32 { 2 }" },
    ErrorEntry { code: "E0211", phase: "check", kind: ExampleKind::Source, summary: "Name/value not found in scope.", fix: "Check spelling, imports (`use pkg.item`), or whether the binding is in scope.", failing: "fn main() -> i32 { let count = 1\n coutn }", fixed: "fn main() -> i32 { let count = 1\n count }" },
    ErrorEntry { code: "E0212", phase: "pkg", kind: ExampleKind::Package, summary: "Cyclic package dependency detected.", fix: "Break the cycle between `slime.toml` dependencies by extracting shared types into a third package.", failing: "# a/slime.toml: [deps] b = \"../b\"\n# b/slime.toml: [deps] a = \"../a\"", fixed: "# shared/slime.toml: (no deps)\n# a/slime.toml: [deps] shared = \"../shared\"\n# b/slime.toml: [deps] shared = \"../shared\"" },
    ErrorEntry { code: "E0213", phase: "pkg", kind: ExampleKind::Package, summary: "Vendored dependency name/version mismatch.", fix: "Re-vendor the matching version with `slime vendor <package> --into <client>`.", failing: "# slime.toml requires core 0.2.0, vendor/core has 0.1.0", fixed: "# run: slime vendor ../core --into ." },
    ErrorEntry { code: "E0214", phase: "pkg", kind: ExampleKind::Package, summary: "Package does not support the requested build target.", fix: "Choose a target listed in `slime.toml` or update the package's supported targets.", failing: "# slime.toml: targets = [\"native\"]\n# slime build . --target web", fixed: "# slime.toml: targets = [\"native\", \"web\"]\n# slime build . --target web" },
    ErrorEntry { code: "E0215", phase: "hir", kind: ExampleKind::Source, summary: "Invalid `@binding(group, slot)` GPU binding index.", fix: "Use portable group indices `0..=3` and slot indices `0..=999`.", failing: "@gpu(compute) @workgroup_size(1) fn k(@binding(9, 0) @storage(read) buf: [f32]) {}", fixed: "@gpu(compute) @workgroup_size(1) fn k(@binding(0, 0) @storage(read) buf: [f32]) {}" },
    ErrorEntry { code: "E0220", phase: "pkg", kind: ExampleKind::Package, summary: "`--locked` build/check requested but `slime.lock` is missing.", fix: "Generate `slime.lock` without `--locked` first, then commit it and re-run with `--locked`.", failing: "slime check my_pkg --locked  # no slime.lock", fixed: "slime check my_pkg && slime check my_pkg --locked" },
    ErrorEntry { code: "E0221", phase: "pkg", kind: ExampleKind::Package, summary: "`slime.lock` verification failed against current dependencies.", fix: "Inspect changed dependency hashes or refresh the lockfile intentionally.", failing: "slime check my_pkg --locked  # stale slime.lock hash", fixed: "slime check my_pkg && slime check my_pkg --locked" },
    // Type, trait, and effect checking (E0300..E0399)
    ErrorEntry { code: "E0301", phase: "check", kind: ExampleKind::Source, summary: "Type mismatch, invalid default parameter reference, or cyclic default.", fix: "Match expected types explicitly (no implicit numeric casts) and ensure default expressions only reference earlier parameters.", failing: "fn add(a: i32, b: i64) -> i32 { a + b }", fixed: "fn add(a: i32, b: i64) -> i32 { a + b.to_i32() }" },
    ErrorEntry { code: "E0302", phase: "check", kind: ExampleKind::Source, summary: "Operator applied to incompatible operand type.", fix: "Convert operands explicitly (`.to_i32()`, `.to_f32()`, etc.) or use a supported type.", failing: "fn main() -> i32 { 1 + true }", fixed: "fn main() -> i32 { 1 + 1 }" },
    ErrorEntry { code: "E0304", phase: "check", kind: ExampleKind::Source, summary: "Invalid `Range` element type or non-contiguous slice indexing.", fix: "Use integer ranges (`0..n`, `0usize..n`) and slice only contiguous arrays, slices, or vectors.", failing: "fn main() -> i32 { let r = 0.0..1.0\n 0 }", fixed: "fn main() -> i32 { let r = 0..10\n 0 }" },
    ErrorEntry { code: "E0305", phase: "check", kind: ExampleKind::Source, summary: "Unknown enum variant.", fix: "Use a variant declared on the enum.", failing: "enum Color { Red, Blue }\nfn main() -> Color { Color.Grean }", fixed: "enum Color { Red, Blue }\nfn main() -> Color { Color.Red }" },
    ErrorEntry { code: "E0306", phase: "check", kind: ExampleKind::Source, summary: "Invalid field access, unprojected `columns<T, ...>` field, or duplicate swizzle assignment.", fix: "Access only fields included in the `columns<T, ...>` projection, and do not assign to duplicate swizzles like `p.xx`.", failing: "struct P { x: i32 }\nfn f(p: P) -> i32 { p.z }", fixed: "struct P { x: i32 }\nfn f(p: P) -> i32 { p.x }" },
    ErrorEntry { code: "E0307", phase: "check", kind: ExampleKind::Source, summary: "Missing required field in struct literal.", fix: "Initialize every field that lacks a default value.", failing: "struct P { x: i32, y: i32 }\nfn f() -> P { P { x: 1 } }", fixed: "struct P { x: i32, y: i32 }\nfn f() -> P { P { x: 1, y: 0 } }" },
    ErrorEntry { code: "E0308", phase: "check", kind: ExampleKind::Source, summary: "Attempted to call a non-callable value.", fix: "Call a function, method, or closure value.", failing: "fn f() -> i32 { let x = 5\n x(1) }", fixed: "fn f() -> i32 { let x = 5\n x }" },
    ErrorEntry { code: "E0309", phase: "check", kind: ExampleKind::Source, summary: "Wrong arity, wrong type argument count, or invalid named argument on a callback.", fix: "Match the declared parameter/generic argument count; pass callback arguments positionally.", failing: "fn add(a: i32, b: i32) -> i32 { a + b }\nfn main() -> i32 { add(1) }", fixed: "fn add(a: i32, b: i32) -> i32 { a + b }\nfn main() -> i32 { add(1, 0) }" },
    ErrorEntry { code: "E0310", phase: "check", kind: ExampleKind::Source, summary: "Associated function or method not found on type.", fix: "Check method spelling, imports, and whether `impl` is in scope.", failing: "fn f(x: i32) -> i32 { x.bogus() }", fixed: "fn f(x: i32) -> i32 { x.to_i32() }" },
    ErrorEntry { code: "E0311", phase: "check", kind: ExampleKind::Source, summary: "Type does not implement the trait required by `dyn Trait` or `Box<dyn Trait>`.", fix: "Implement the required trait for the concrete type before boxing or passing as `dyn Trait`.", failing: "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nfn f() { let _: Box<dyn T> = Box.new(S { v: 1i32 }) }", fixed: "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nimpl T for S { fn g(self) -> i32 { self.v } }\nfn f() { let _: Box<dyn T> = Box.new(S { v: 1i32 }) }" },
    ErrorEntry { code: "E0312", phase: "check", kind: ExampleKind::Source, summary: "Non-exhaustive `match` expression.", fix: "Cover every remaining variant/case (note: `if` guards do not count toward exhaustiveness) or add a `_` arm.", failing: "enum M { A, B }\nfn f(m: M) -> i32 { match m { M.A => 1 } }", fixed: "enum M { A, B }\nfn f(m: M) -> i32 { match m { M.A => 1, M.B => 2 } }" },
    ErrorEntry { code: "E0313", phase: "check", kind: ExampleKind::Source, summary: "Incompatible `?` error type or enclosing function does not return `Result`/`Option`.", fix: "Return a matching `Result<T, E>` or `Option<T>`, or map the error before applying `?`.", failing: "fn f(o: Option<i32>) -> i32 { o? }", fixed: "fn f(o: Option<i32>) -> Option<i32> { Some(o?) }" },
    ErrorEntry { code: "E0314", phase: "check", kind: ExampleKind::Source, summary: "Invalid control flow (`let ... else` block does not diverge, or invalid `break`).", fix: "End `let ... else` with `return`, `break`, or `continue`; `while` cannot `break value`.", failing: "fn f(o: Option<i32>) -> i32 { let Some(x) = o else { let y = 0 }\n x }", fixed: "fn f(o: Option<i32>) -> i32 { let Some(x) = o else { return 0 }\n x }" },
    ErrorEntry { code: "E0315", phase: "check", kind: ExampleKind::Source, summary: "A caller lacks a required capability, or a simulation step uses a forbidden capability.", fix: "Trace the call through helpers and callbacks. Declare allowed effects with `uses` at the boundary or supply a scoped provider. Keep presentation and I/O outside `@step` and pass pure inputs via `Tape<I>`.", failing: "@world struct W { t: i32 }\n@step fn s(mut w: W) uses { Gpu } { w.t += 1 }", fixed: "@world struct W { t: i32 }\n@step fn s(mut w: W) { w.t += 1 }" },
    ErrorEntry { code: "E0316", phase: "check", kind: ExampleKind::Source, summary: "Conflicting trait implementation for the same type.", fix: "Keep only one `impl Trait for Type` block.", failing: "trait T { fn v(self) -> i32 }\nstruct S { x: i32 }\nimpl T for S { fn v(self) -> i32 { self.x } }\nimpl T for S { fn v(self) -> i32 { 0 } }", fixed: "trait T { fn v(self) -> i32 }\nstruct S { x: i32 }\nimpl T for S { fn v(self) -> i32 { self.x } }" },
    ErrorEntry { code: "E0317", phase: "check", kind: ExampleKind::Source, summary: "Ambiguous method on a bounded type parameter.", fix: "Disambiguate which trait provides the method or tighten the bound.", failing: "trait A { fn m(self) -> i32 }\ntrait B { fn m(self) -> i32 }\nfn f<T: A + B>(x: T) -> i32 { x.m() }", fixed: "trait A { fn m(self) -> i32 }\nfn f<T: A>(x: T) -> i32 { x.m() }" },
    ErrorEntry { code: "E0318", phase: "check", kind: ExampleKind::Source, summary: "Type does not satisfy required trait bound.", fix: "Add the trait implementation (e.g. `@copy` for `Copy`) or change the argument type.", failing: "trait Need { fn v(self) -> i32 }\nstruct S { x: i32 }\nfn f<T: Need>(x: T) -> i32 { x.v() }\nfn main() -> i32 { f(S { x: 1 }) }", fixed: "trait Need { fn v(self) -> i32 }\nstruct S { x: i32 }\nimpl Need for S { fn v(self) -> i32 { self.x } }\nfn f<T: Need>(x: T) -> i32 { x.v() }\nfn main() -> i32 { f(S { x: 1 }) }" },
    ErrorEntry { code: "E0319", phase: "check", kind: ExampleKind::Source, summary: "Integer literal out of range for target type.", fix: "Use a wider integer type or a literal inside the type's bounds (remember `usize`/`isize` are 32-bit on `wasm32`).", failing: "fn f() -> u8 { 300u8 }", fixed: "fn f() -> u8 { 255u8 }" },
    ErrorEntry { code: "E0320", phase: "check", kind: ExampleKind::Source, summary: "Invalid pattern or fixed array length outside `u32` bounds.", fix: "Adjust the pattern to match the scrutinee type, and keep `[T; N]` lengths within `u32`.", failing: "fn f(x: i32) -> i32 { match x { true => 1, _ => 0 } }", fixed: "fn f(x: i32) -> i32 { match x { 1 => 1, _ => 0 } }" },
    ErrorEntry { code: "E0321", phase: "hir", kind: ExampleKind::Source, summary: "Invalid `const` initializer expression.", fix: "Use a pure compile-time constant expression.", failing: "fn g() -> i32 { 1 }\nconst X: i32 = g()", fixed: "const X: i32 = 1" },
    ErrorEntry { code: "E0322", phase: "check", kind: ExampleKind::Source, summary: "Invalid range value (missing endpoint) or non-iterable `for` target.", fix: "Provide both `start..end` endpoints for stored range values, and iterate ranges, arrays, slices, `table<T>`, or `columns<T>`.", failing: "fn f() -> i32 { for x in 42 { }\n 0 }", fixed: "fn f() -> i32 { for x in 0..42 { }\n 0 }" },
    ErrorEntry { code: "E0323", phase: "lower", kind: ExampleKind::Internal, summary: "Lowering needs a concrete type or a supported operation.", fix: "For an unsupported method, check the receiver type and the method signature. For an unresolved generic layout, specify concrete type arguments such as `foo.<i32>(...)`.", failing: "fn id<T>(x: T) -> T { x }", fixed: "fn id<T>(x: T) -> T { x }\nfn main() -> i32 { id.<i32>(1) }" },
    ErrorEntry { code: "E0324", phase: "hir", kind: ExampleKind::Source, summary: "Local item attempted to capture an outer local binding.", fix: "Pass the captured value as an explicit parameter to the nested `fn`.", failing: "fn outer() -> i32 { let y = 1\n fn inner() -> i32 { y }\n inner() }", fixed: "fn outer() -> i32 { let y = 1\n fn inner(y: i32) -> i32 { y }\n inner(y) }" },
    ErrorEntry { code: "E0330", phase: "hir", kind: ExampleKind::Source, summary: "GPU resource handle used outside direct shader parameter position.", fix: "Pass `texture2d<f32>`, `sampler`, etc. directly as `@binding(group, slot)` shader parameters.", failing: "struct S { tex: texture2d<f32> }", fixed: "@gpu(fragment) fn f(@binding(0, 0) tex: texture2d<f32>, @binding(0, 1) smp: sampler) -> vec4 { vec4(1.0, 0.0, 0.0, 1.0) }" },
    ErrorEntry { code: "E0331", phase: "check", kind: ExampleKind::Source, summary: "Invalid GPU resource binding or sampling operation.", fix: "Verify resource types, binding slots, and fragment-only derivative sampling rules.", failing: "@gpu(vertex) fn v(@binding(0, 0) tex: texture2d<f32>, @binding(0, 1) smp: sampler) -> vec4 { tex.sample(smp, vec2(0.0, 0.0)) }", fixed: "@gpu(fragment) fn f(@binding(0, 0) tex: texture2d<f32>, @binding(0, 1) smp: sampler) -> vec4 { tex.sample(smp, vec2(0.0, 0.0)) }" },
    ErrorEntry { code: "E0332", phase: "check", kind: ExampleKind::Source, summary: "Unsupported parameter type in `forall` property test (or `Secret<T>` leaked into print/format output).", fix: "Use bool, integers, f32/f64, String, Vec<T>, [T; N], or non-linear structs/enums in `forall`; call `.expose_secret()` explicitly instead of formatting a `Secret<T>`.", failing: "test \"bad\" (forall f: fn(i32) -> i32) { assert true }", fixed: "test \"ok\" (forall x: i32) { assert x == x }" },
    ErrorEntry { code: "E0333", phase: "check", kind: ExampleKind::Source, summary: "Invalid or unreadable `embed(\"path\")` asset path.", fix: "Use a compile-time relative string literal inside the package root with no `..` or symlinks escaping the package.", failing: "fn f() -> [u8] { embed(\"../secret.bin\") }", fixed: "fn f() -> [u8] { embed(\"Cargo.toml\") }" },
    ErrorEntry { code: "E0334", phase: "check", kind: ExampleKind::Source, summary: "Invalid `sql_check.<T>(\"...\")` schema or unknown SQL column.", fix: "Pass a struct type `T`, a compile-time SQL literal, and column names matching `T`'s fields.", failing: "struct User { id: i32 }\nfn f() { sql_check.<User>(\"SELECT nope FROM User\") }", fixed: "struct User { id: i32 }\nfn f() { sql_check.<User>(\"SELECT id FROM User\") }" },
    // Ownership, exclusivity, and table safety (E0400..E0499)
    ErrorEntry { code: "E0401", phase: "check", kind: ExampleKind::Source, summary: "`@copy` struct or enum contains a non-`Copy` field.", fix: "Remove `@copy` or replace owning fields (`String`, `Vec`, `table`, `columns`) with `Copy` types or `Id<T>` handles.", failing: "@copy struct Bad { name: String }", fixed: "struct Good { name: String }" },
    ErrorEntry { code: "E0402", phase: "check", kind: ExampleKind::Source, summary: "`@world` struct contains a non-serializable / non-world field.", fix: "Remove raw pointers, live OS handles, closures, or borrowed views from `@world` state.", failing: "@world struct Bad { cb: fn(i32) -> i32 }", fixed: "@world struct Good { tick: i32 }" },
    ErrorEntry { code: "E0403", phase: "check", kind: ExampleKind::Source, summary: "Structural mutation (`insert`, `remove`, `push`, `clear`) during mutable iteration.", fix: "Use `retain_mut` to filter in place, or collect IDs/indices and mutate after the loop ends.", failing: "fn f(mut xs: Vec<i32>) { for x in xs { xs.push(1) } }", fixed: "fn f(mut xs: Vec<i32>) { xs.push(1) }" },
    ErrorEntry { code: "E0404", phase: "check", kind: ExampleKind::Source, summary: "Law of Exclusivity violation: overlapping mutable and shared/mutable access.", fix: "Separate conflicting borrows sequentially, project disjoint struct fields or `columns<T>.project(...)` subsets, or use `pair_mut`/`for_each_pair_mut`.", failing: "fn swap(mut a: i32, mut b: i32) {}\nfn f() { let mut x = 1\n swap(mut x, mut x) }", fixed: "fn swap(mut a: i32, mut b: i32) {}\nfn f() { let mut x = 1\n let mut y = 2\n swap(mut x, mut y) }" },
    ErrorEntry { code: "E0405", phase: "check", kind: ExampleKind::Source, summary: "Attempted write through a shared (immutable) view or non-`mut` binding.", fix: "Mark the binding `let mut` and the parameter/view `mut`.", failing: "fn f() -> i32 { let x = 1\n x = 2\n x }", fixed: "fn f() -> i32 { let mut x = 1\n x = 2\n x }" },
    ErrorEntry { code: "E0406", phase: "check", kind: ExampleKind::Source, summary: "Missing call-site `mut` marker for a mutable parameter.", fix: "Prefix the argument with `mut` at the call site: `f(mut x)`.", failing: "fn bump(mut x: i32) { x += 1 }\nfn f() -> i32 { let mut n = 0\n bump(n)\n n }", fixed: "fn bump(mut x: i32) { x += 1 }\nfn f() -> i32 { let mut n = 0\n bump(mut n)\n n }" },
    ErrorEntry { code: "E0407", phase: "check", kind: ExampleKind::Source, summary: "Use after move (or moving an earlier parameter inside a default expression).", fix: "Pass by read view instead of `take`, clone/copy explicitly if needed, or reorder operations before the move.", failing: "fn consume(take v: Vec<i32>) {}\nfn f(take v: Vec<i32>) -> Vec<i32> { consume(take v)\n v }", fixed: "fn peek(v: Vec<i32>) {}\nfn f(take v: Vec<i32>) -> Vec<i32> { peek(v)\n v }" },
    ErrorEntry { code: "E0408", phase: "check", kind: ExampleKind::Source, summary: "Direct recursive value-type cycle without indirection.", fix: "Break the cycle with a handle (`Id<T>`) or heap-backed collection.", failing: "struct Node { next: Node }", fixed: "struct Node { next: Option<Id<Node>> }" },
    ErrorEntry { code: "E0409", phase: "check", kind: ExampleKind::Internal, summary: "Mutable split view escaped its enclosing `match` arm.", fix: "Consume both split views inside the `match` arm that binds `split_at_mut`.", failing: "let (a, b) = slice.split_at_mut(1) // escaped", fixed: "match slice.split_at_mut(1) { Some((mut a, mut b)) => { ... }, None => {} }" },
    ErrorEntry { code: "E0420", phase: "check", kind: ExampleKind::Source, summary: "Spawned task attempted to capture a raw `MutPtr`.", fix: "Keep raw mutable pointers outside `tasks { spawn { ... } }` scopes.", failing: "fn f(p: MutPtr<u8>) { tasks { spawn { let _ = p } } }", fixed: "fn f() { tasks { spawn { let _ = 1i32 } } }" },
    ErrorEntry { code: "E0421", phase: "check", kind: ExampleKind::Source, summary: "Data race: mutable capture or parent mutation overlapping a `tasks` / `par for` borrow.", fix: "Use `AtomicU64`, `AtomicBool`, `Lock<T>`, or `Chan<T>` in `tasks`, or return per-element contributions from `par for`.", failing: "fn f() { let mut x = 0i32\n tasks { spawn { x = 1i32 } } }", fixed: "fn f() { let x = AtomicU64.new(0u64)\n tasks { spawn { x.store(1u64) } } }" },
    ErrorEntry { code: "E0422", phase: "check", kind: ExampleKind::Source, summary: "Non-thread-safe capture in `tasks` / `par for`, or non-inline closure passed to `Lock.with`.", fix: "Capture only `Send`/shareable values across tasks and pass an inline `|mut x| ...` closure to `Lock.with`.", failing: "fn f(lk: Lock<i64>) { let cb = |mut x: i64| x\n lk.with(cb) }", fixed: "fn f(lk: Lock<i64>) -> i64 { lk.with(|mut x| { x += 1i64; x }) }" },
    ErrorEntry { code: "E0423", phase: "check", kind: ExampleKind::Source, summary: "`@linear` handle captured by `spawn` requires `@on_cancel` cleanup.", fix: "Consume the linear handle before `tasks` or mark the enclosing cleanup handler with `@on_cancel`.", failing: "@linear struct H { id: i32 }\nfn f(take h: H) { tasks { spawn { let _ = h.id } } }", fixed: "@linear struct H { id: i32 }\nfn drop_h(take h: H) { let H { id } = h\n let _ = id }\nfn f(take h: H) { drop_h(take h)\n tasks { spawn { let _ = 1i32 } } }" },
    ErrorEntry { code: "E0424", phase: "check", kind: ExampleKind::Source, summary: "Misplaced `spawn { ... }` outside top-level `tasks { ... }` or `par` without `for`.", fix: "Place `spawn { ... }` directly at the top level of a `tasks { ... }` block, and follow `par` immediately with `for`.", failing: "fn f() { spawn { let _ = 1i32 } }", fixed: "fn f() { tasks { spawn { let _ = 1i32 } } }" },
    ErrorEntry { code: "E0425", phase: "check", kind: ExampleKind::Source, summary: "`Chan<T>` or `Lock<T>` payload is not `Send`.", fix: "Follow the secondary label to the operation requiring Send, even through a generic callback. Transfer owned data such as String in place of borrowed str. Check nested fields for views, raw pointers and non-transferable closures.", failing: "fn f() { let _c: Chan<str> = Chan.bounded(4usize) }", fixed: "fn f() { let _c: Chan<i32> = Chan.bounded(4usize) }" },
    // Refinements, GPU, release (E0500..E0599)
    ErrorEntry { code: "E0501", phase: "check", kind: ExampleKind::Source, summary: "`where` refinement predicate is not of type `bool`.", fix: "Write a boolean condition such as `where self >= 0.0`.", failing: "struct Health { hp: f32 where self }", fixed: "struct Health { hp: f32 where self >= 0.0 }" },
    ErrorEntry { code: "E0510", phase: "lower/gpu", kind: ExampleKind::Gpu, summary: "Type is not legal inside `@gpu` shader code.", fix: "Use only `bool`, `i32`, `u32`, `f32`, `vec2/3/4*`, `mat2/3/4`, fixed arrays, legal `@copy` structs, and `@storage` slices.", failing: "@gpu(compute) @workgroup_size(1) fn k(s: String) {}", fixed: "@gpu(compute) @workgroup_size(1) fn k(@storage(read) x: [f32]) {}" },
    ErrorEntry { code: "E0529", phase: "lower/gpu", kind: ExampleKind::Gpu, summary: "Unsupported operation in `@gpu` shader lowering.", fix: "Keep shader bodies within pure arithmetic, control flow, and legal Naga operations.", failing: "@gpu(compute) @workgroup_size(1) fn k() { println(\"hi\") }", fixed: "@gpu(compute) @workgroup_size(1) fn k() {}" },
    ErrorEntry { code: "E0590", phase: "lower", kind: ExampleKind::Release, summary: "Development-only `Replay` API reachable in a `--release` build.", fix: "Move replay/inspection code into `test \"...\"` blocks or dev-only entry points.", failing: "fn main() -> i32 { Replay.tick() }", fixed: "fn main() -> i32 { 0 }" },
    // Interop and app descriptor (E0600..E0699)
    ErrorEntry { code: "E0610", phase: "lower/interop", kind: ExampleKind::Interop, summary: "Invalid interop ABI module configuration.", fix: "Ensure exported symbol names are unique, valid C identifiers, and use ABI-safe signatures.", failing: "@export(\"dup\") fn a() -> i32 { 1 }\n@export(\"dup\") fn b() -> i32 { 2 }", fixed: "@export(\"a\") fn a() -> i32 { 1 }\n@export(\"b\") fn b() -> i32 { 2 }" },
    ErrorEntry { code: "E0611", phase: "lower/interop", kind: ExampleKind::Interop, summary: "Type is not directly `@export` ABI-exportable.", fix: "Expose scalars, math vectors/matrices, `@copy` structs, slices, `Result`/`Option`, or non-generic concrete types at `@export` boundaries.", failing: "@export fn bad(cb: fn(i32) -> i32) -> i32 { cb(1) }", fixed: "@export fn good(x: i32) -> i32 { x }" },
    ErrorEntry { code: "E0620", phase: "lower/app", kind: ExampleKind::Internal, summary: "Missing mandatory app export (e.g. init/step/render).", fix: "Export the required app lifecycle functions for the selected bundle mode.", failing: "// app missing @step export", fixed: "@world struct W { t: i32 }\n@step fn step(mut w: W) { w.t += 1 }" },
    ErrorEntry { code: "E0621", phase: "lower/app", kind: ExampleKind::Internal, summary: "Ambiguous `@gpu` entry points for automatic app descriptor.", fix: "Expose a single vertex and fragment entry point per app descriptor or bind them explicitly.", failing: "@gpu(fragment) fn a() -> vec4 { vec4(0.0,0.0,0.0,1.0) }\n@gpu(fragment) fn b() -> vec4 { vec4(1.0,1.0,1.0,1.0) }", fixed: "@gpu(fragment) fn main_frag() -> vec4 { vec4(0.0,0.0,0.0,1.0) }" },
    // MIR verifier, ownership, @no_alloc, @gpu, release (E_*)
    ErrorEntry { code: "E_ALIAS_CONFLICT", phase: "mir/ownership", kind: ExampleKind::Internal, summary: "Overlapping exclusive borrow, slice window, or dynamic bound conflict in MIR.", fix: "Use disjoint fields/projections, constant disjoint slice bounds, or sequential statements; avoid mutating loop-carried bound variables.", failing: "swap(mut xs[i], mut xs[j]) // unproved disjoint", fixed: "let (mut a, mut b) = ... // disjoint projections" },
    ErrorEntry { code: "E_ALLOC_IN_NO_ALLOC", phase: "mir/no_alloc", kind: ExampleKind::Source, summary: "`@no_alloc` (or `@gpu`) function transitively reaches a heap allocation path.", fix: "Inspect the printed call chain (or run `slime query <file> explain-allocation --fn NAME`); use `try_push`, `try_insert`, `retain_mut`, or pre-allocated buffers.", failing: "@no_alloc fn f() -> Vec<i32> { let mut v = Vec.new()\n v.push(1)\n v }", fixed: "@copy struct Row { v: i32 }\n@no_alloc fn f(mut c: columns<Row>) { let _ = c.try_push(Row { v: 1 }) }" },
    ErrorEntry { code: "E_BAD_CFG", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Malformed MIR control-flow graph (missing terminator or invalid block target).", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// malformed MIR block without terminator", fixed: "// valid MIR block terminated with Goto/Return" },
    ErrorEntry { code: "E_BAD_ENTRY", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR module references a non-existent entry-point function ID.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// MIR entry points to missing FuncId", fixed: "// MIR entry points to valid FuncId" },
    ErrorEntry { code: "E_BAD_EXTERN_FN", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR module declares an invalid `extern \"c\"` function binding or signature.", fix: "Internal compiler invariant violation; verify the `ExternFnDef` ID, symbol name, and parameter/return types.", failing: "// Function::extern_c points to missing ExternFnId", fixed: "// Function::extern_c points to valid ExternFnDef" },
    ErrorEntry { code: "E_BAD_FAT_PTR", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR fat-pointer descriptor or intrinsic has an invalid layout or vtable reference.", fix: "Internal compiler invariant violation; verify the two-word `(data, vtable)` struct layout and `VtableId`.", failing: "// FatPtrDef references missing VtableId or malformed struct", fixed: "// FatPtrDef references valid VtableId and two-word struct" },
    ErrorEntry { code: "E_BAD_FUNC_ID", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR instruction references an invalid function ID.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// Call targets out-of-range FuncId", fixed: "// Call targets valid FuncId" },
    ErrorEntry { code: "E_BAD_GLOBAL", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR instruction references an invalid global slot.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// WriteGlobal targets missing slot", fixed: "// WriteGlobal targets valid global slot" },
    ErrorEntry { code: "E_BAD_LOCAL_ID", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR instruction references an invalid local slot.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// Place references out-of-range LocalId", fixed: "// Place references valid LocalId" },
    ErrorEntry { code: "E_BAD_PARAMS", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR function parameter declaration mismatch.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// param_count > locals.len()", fixed: "// param_count <= locals.len()" },
    ErrorEntry { code: "E_BAD_PLACE", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR place projection is invalid for the local's type.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// Field(0) projected on Unit", fixed: "// Field(0) projected on struct/tuple" },
    ErrorEntry { code: "E_BAD_SHARED", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR `Shared<T>` struct descriptor or intrinsic has an invalid layout or target.", fix: "Internal compiler invariant violation; verify the `shared_structs` entry and inner payload type.", failing: "// Shared intrinsic targets unregistered struct", fixed: "// Shared intrinsic targets valid shared_structs entry" },
    ErrorEntry { code: "E_BAD_SWITCH", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR switch terminator has incompatible scrutinee or target type.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// SwitchInt on f32", fixed: "// SwitchInt on integer discriminant" },
    ErrorEntry { code: "E_BAD_TABLE_TYPE", phase: "mir/verify", kind: ExampleKind::Internal, summary: "`table<T>` or `columns<T>` references an unknown element type descriptor.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// TableReserve references missing TableTypeId", fixed: "// TableReserve references registered TableTypeId" },
    ErrorEntry { code: "E_BAD_VTABLE", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR vtable definition references an invalid drop function or dispatch method ID.", fix: "Internal compiler invariant violation; verify `VtableDef` method and `drop_fn` IDs.", failing: "// VtableDef points to out-of-range FuncId", fixed: "// VtableDef points to valid FuncId entries" },
    ErrorEntry { code: "E_BAD_WORLD", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Module `@world` type ID does not exist in MIR.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// world_struct points to missing StructId", fixed: "// world_struct points to valid @world StructId" },
    ErrorEntry { code: "E_BORROW_ESCAPE", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Borrowed view or reference tried to escape its scope via return or storage.", fix: "Return an owned value, `@copy` value, or `Id<T>` handle instead of a borrowed slice/view.", failing: "fn f(s: String) -> &str { s }", fixed: "fn f(s: String) -> String { s }" },
    ErrorEntry { code: "E_BUFFER_LAYOUT", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Invalid buffer/container element layout (e.g. non-`Copy` or zero-sized buffer element, or unsupported narrow width).", fix: "Use a non-zero `@copy` element type (8/16-bit narrowing applies only to `i32`/`u32`).", failing: "struct Empty {}\nfn f() -> table<Empty> { table.<Empty>.new() }", fixed: "@copy struct Row { v: i32 }\nfn f() -> table<Row> { table.<Row>.new() }" },
    ErrorEntry { code: "E_COPY_INVALID", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Type marked `Copy` in MIR contains a non-`Copy` field or handle.", fix: "Remove `@copy` from the owning struct/enum.", failing: "// MIR struct flagged is_copy with String field", fixed: "// MIR struct owning String has is_copy=false" },
    ErrorEntry { code: "E_COPY_NON_COPY", phase: "mir/ownership", kind: ExampleKind::Internal, summary: "Attempted implicit copy of a move-only value.", fix: "Borrow with a read view, move explicitly with `take`, or mark the type `@copy` if all fields are `Copy`.", failing: "let a = Vec.new()\nlet b = a\nlet c = a", fixed: "let a = Vec.new()\nlet b = take a" },
    ErrorEntry { code: "E_DIFF_UNSPECIFIED", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Candidate behavior diverged from the baseline on an output or state field not covered by the contract.", fix: "Add an explicit expectation for the changed field in the `.contract` file or revert the unintended behavior change.", failing: "// candidate alters field omitted from order.contract", fixed: "// contract explicitly expects the intended state/response transition" },
    ErrorEntry { code: "E_DROPPED_REQUEST", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Replay or proof detected a recorded request missing its terminal outcome or dropped before commit/reply.", fix: "Ensure every accepted request completes with a committed, rolled-back, or explicitly aborted terminal event.", failing: "// RequestStart recorded with no matching ResponseSent or TxOutcome", fixed: "// every accepted request emits a terminal outcome event" },
    ErrorEntry { code: "E_CANCELLED_COMMIT", phase: "replay/prove", kind: ExampleKind::Internal, summary: "The candidate committed a transaction after observing a client cancellation.", fix: "Roll back the transaction before sending the cancellation reply. Verify the ledger immediately and after the retry.", failing: "// commit a staged debit and return 499", fixed: "// roll back the debit, return 499 and charge only on a successful retry" },
    ErrorEntry { code: "E_REQUEST_HEAP_BUDGET", phase: "replay/prove", kind: ExampleKind::Internal, summary: "A recorded HTTP request exceeded its Slime allocation or peak live byte limit.", fix: "Read the request ID and metric in the proof. Inspect slime_heap.requests for temporary copies and objects kept live across requests. Rerun the same retained test after the change.", failing: "// copy the headers on every reply", fixed: "// borrow the existing headers while encoding the reply" },
    ErrorEntry { code: "E_REQUEST_HTTP_COPY_BUDGET", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Parsing a recorded HTTP request copied more bytes than max_request_http_copy_bytes permits.", fix: "Find the request ID in http_copies.requests. Check how often Http.parse_request copies its method, path, headers and body. Reuse parsed fields and rerun the retained test with the same limit.", failing: "// parse the full request again to read a second header", fixed: "// look up both headers on the same parsed request" },
    ErrorEntry { code: "E_HANDLE_CLEANUP", phase: "replay/prove", kind: ExampleKind::Internal, summary: "A recorded resource lifetime violates the cleanup contract.", fix: "Inspect the handle ID and close or transfer it on every return path, including errors and cancellation.", failing: "// the handler returns with an outstanding database statement", fixed: "// finalize the statement before returning" },
    ErrorEntry { code: "E_DURABLE_MISMATCH", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Candidate produced different durable database state than the expected contract (even if HTTP response matched).", fix: "Repair the durable write/idempotency logic so committed tables match the contract, not just the serialized response.", failing: "// retry A returns 201 matching receipt while charging 12000 instead of 7500", fixed: "// retry A replays original receipt and leaves ledger at 7500" },
    ErrorEntry { code: "E_GPU_BINDING_ALIAS", phase: "gpu/exclusivity", kind: ExampleKind::Internal, summary: "Aliased mutable storage binding or read-only/read-write mismatch within a single GPU dispatch.", fix: "Use disjoint SoA columns or separate dispatches so no `@storage(read_write)` binding overlaps another access, and match `@storage(read|read_write)`/`@uniform` access modes.", failing: "dispatch(mut cols, cols)", fixed: "dispatch(mut cols.project(pos), cols.project(vel))" },
    ErrorEntry { code: "E_GPU_DIVERGENT_BARRIER", phase: "gpu/uniformity", kind: ExampleKind::Internal, summary: "Workgroup or storage barrier executed inside divergent (non-uniform) control flow.", fix: "Move `workgroup_barrier()` outside branches/loops whose condition or early `return`/`break`/`continue` depends on invocation IDs, storage/workgroup loads, or other non-uniform values.", failing: "if tid == 0u32 { workgroup_barrier() }", fixed: "workgroup_barrier()" },
    ErrorEntry { code: "E_GPU_DIVERGENT_DERIVATIVE", phase: "gpu/uniformity", kind: ExampleKind::Internal, summary: "Derivative (`dpdx`, `dpdy`, `fwidth`) or implicit-LOD texture `sample` executed inside non-uniform fragment control flow.", fix: "Compute derivatives or sample in uniform control flow, or use explicit-LOD `sample_level` inside divergent branches/loops.", failing: "if uv.x > 0.5 { dpdx(uv.x) }", fixed: "let dx = dpdx(uv.x)\nif uv.x > 0.5 { dx }" },
    ErrorEntry { code: "E_GPU_EFFECT", phase: "mir/gpu", kind: ExampleKind::Internal, summary: "`@gpu` function or helper requires a forbidden capability or `extern \"c\"` call.", fix: "Remove host effects and `extern \"c\"` calls from `@gpu` entry points and helpers.", failing: "@gpu(compute) @workgroup_size(1) fn k() uses { Fs } {}", fixed: "@gpu(compute) @workgroup_size(1) fn k() {}" },
    ErrorEntry { code: "E_GPU_ILLEGAL_OP", phase: "mir/gpu", kind: ExampleKind::Internal, summary: "Illegal host operation (such as `table<T>`/`columns<T>` allocation) inside `@gpu` code.", fix: "Bind column slices via `@storage(read|read_write)` parameters and pass row values into shaders.", failing: "@gpu(compute) @workgroup_size(1) fn k() { let t = table.<P>.new() }", fixed: "@gpu(compute) @workgroup_size(1) fn k(@storage(read) x: [f32]) {}" },
    ErrorEntry { code: "E_GPU_ILLEGAL_TYPE", phase: "mir/gpu", kind: ExampleKind::Internal, summary: "`@gpu` parameter, local, or return uses a type outside the shader subset.", fix: "Use `bool`, `i32`, `u32`, `f32`, vectors, matrices, fixed arrays, or legal `@copy` structs.", failing: "@gpu(compute) @workgroup_size(1) fn k(s: String) {}", fixed: "@gpu(compute) @workgroup_size(1) fn k(@storage(read) x: [f32]) {}" },
    ErrorEntry { code: "E_GPU_RECURSION", phase: "mir/gpu", kind: ExampleKind::Internal, summary: "Direct or mutual recursion inside `@gpu` call graph.", fix: "Replace recursion with a bounded loop.", failing: "@gpu(compute) @workgroup_size(1) fn k() { k() }", fixed: "@gpu(compute) @workgroup_size(1) fn k() { for i in 0..4 {} }" },
    ErrorEntry { code: "E_GPU_VALIDATION", phase: "gpu/validation", kind: ExampleKind::Gpu, summary: "Shader types, resources or stage interfaces violate GPU requirements.", fix: "Use `@copy` on GPU structs, assign compatible stage locations and keep each entry within its binding limits.", failing: "struct S { @builtin(position) p: vec4 } @gpu(vertex) pub fn v(@location(0) a: vec4) -> S { S { p: a } }", fixed: "@copy struct S { @builtin(position) p: vec4 } @gpu(vertex) pub fn v(@location(0) a: vec4) -> S { S { p: a } }" },
    ErrorEntry { code: "E_INCONCLUSIVE_MISSING_INPUT", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Offline replay or proof lacked required recorded input, prestate, or compilable candidate.", fix: "Re-record with the missing input or supply `--candidate <pkg>` and complete prestate; never fall back to live I/O.", failing: "// SLMRUN02 missing request body field `qty`", fixed: "// SLMRUN02 captures full sanitized request inputs and prestate" },
    ErrorEntry { code: "E_INCONCLUSIVE_REDACTION_GAP", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Offline replay or proof could not evaluate a required value because it was redacted by policy or `Secret<T>`.", fix: "Use a non-secret test fixture or verify the redacted path via an explicit contract invariant without exposing secrets.", failing: "// proof compares a field marked `<REDACTED>` in SLMRUN02", fixed: "// fixture uses synthetic non-secret inputs for proof verification" },
    ErrorEntry { code: "E_INCONCLUSIVE_SCHEDULE_GAP", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Offline replay or proof lacked a recorded deterministic schedule needed to reproduce concurrent interleavings.", fix: "Capture the run with schedule recording enabled or reproduce under a single deterministic VM order.", failing: "// concurrent trace omits task interleaving order", fixed: "// recorded schedule captures every handoff deterministically" },
    ErrorEntry { code: "E_INCONCLUSIVE_TRUNCATED", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Recording was truncated, hit a ring/byte limit, or contained a `RecordGap`, so replay cannot prove completeness.", fix: "Increase the recorder budget or narrow the failing reproducer so zero events are dropped.", failing: "// SLMRUN02 header has complete=false or dropped_events > 0", fixed: "// complete SLMRUN02 capture with dropped_events=0" },
    ErrorEntry { code: "E_INCONCLUSIVE_UNKNOWN_SCHEMA", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Proof contract or archive references an unknown/mismatched schema identity or missing `.contract` file.", fix: "Pass a readable `.contract` matching the archive's `schema_id` and `schema_version`.", failing: "// contract schema_id=\"unknown_v99\" != archive \"service_orders_v1\"", fixed: "// contract schema_id and schema_version match the archive" },
    ErrorEntry { code: "E_INCONCLUSIVE_UNSUPPORTED_EFFECT", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Trace involved an external effect or provider not supported by offline deterministic replay.", fix: "Record supported providers (`Db`, `Clock`, `Fs`, `Net`) or stub the unsupported foreign effect behind a replayable boundary.", failing: "// proof encounters unrecorded ambient FFI side effect", fixed: "// side effect routed through a recorded Slime capability" },
    ErrorEntry { code: "E_INDIRECT_IN_NO_ALLOC", phase: "mir/no_alloc", kind: ExampleKind::Internal, summary: "`@no_alloc` function reaches an indirect/closure call that cannot be proved allocation-free.", fix: "Call concrete `@no_alloc` functions directly or inline the helper.", failing: "@no_alloc fn f(cb: fn() -> i32) -> i32 { cb() }", fixed: "@no_alloc fn h() -> i32 { 1 }\n@no_alloc fn f() -> i32 { h() }" },
    ErrorEntry { code: "E_LEAKED_HANDLE", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Recording or proof detected an open capability handle (`DbConn`, `Tx`, `File`, `TcpStream`) not closed before exit.", fix: "Close or finalize every acquired handle on all exit and error paths.", failing: "// HandleOpen recorded with no matching HandleClose", fixed: "// every HandleOpen is paired with HandleClose before return" },
    ErrorEntry { code: "E_LINEAR_COPY", phase: "check/linear", kind: ExampleKind::Source, summary: "`@linear` resource type was implicitly copied or marked `@copy`.", fix: "Pass `@linear` handles by read/mut view or consume them explicitly with `take` instead of copying.", failing: "@linear @copy struct Token { id: i32 }", fixed: "@linear struct Token { id: i32 }" },
    ErrorEntry { code: "E_LINEAR_UNCONSUMED", phase: "check/linear", kind: ExampleKind::Source, summary: "`@linear` resource handle was dropped or overwritten without being consumed on every path.", fix: "Consume the handle via a `take self` method (or destructure it) on every exit path, including early `?`/`return`/`break`.", failing: "@linear struct Token { id: i32 }\nfn f() { let t = Token { id: 1 } }", fixed: "@linear struct Token { id: i32 }\nfn drop_tok(take t: Token) { let Token { id } = t }\nfn f() { let t = Token { id: 1 }\n drop_tok(take t) }" },
    ErrorEntry { code: "E_MISSING_CAPABILITY", phase: "mir/verify", kind: ExampleKind::Source, summary: "The compiled caller lacks a capability required by its callee. The checker reports this earlier as E0315 at a public source boundary.", fix: "Add the missing capability to `uses { ... }` or satisfy it inside `with { ... } { ... }`.", failing: "fn io() uses { Clock } {}\npub fn f() { io() }", fixed: "fn io() uses { Clock } {}\npub fn f() uses { Clock } { io() }" },
    ErrorEntry { code: "E_MOVE_OUT_OF_BORROW", phase: "mir/ownership", kind: ExampleKind::Internal, summary: "Attempted to move an owned value out of a borrowed parameter or view.", fix: "Read by view or accept `take`. For mutable storage use `swap(mut a, mut b)` or `replace(mut a, take b)`.", failing: "fn take_s(take s: String) {}\nfn f(s: String) { take_s(take s) }", fixed: "fn take_s(take s: String) {}\nfn f(take s: String) { take_s(take s) }" },
    ErrorEntry { code: "E_MUTABILITY", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Attempted write to an immutable MIR place or binding.", fix: "Declare the binding `let mut` and pass `mut` where exclusive access is required.", failing: "fn f() { let x = 1\n x = 2 }", fixed: "fn f() { let mut x = 1\n x = 2 }" },
    ErrorEntry { code: "E_REFUSED_CONTRACT_MUTATION", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Refused attempt to overwrite or mutate read-only expected contract or evidence files.", fix: "Emit regression tests to a separate writable path outside protected contracts and archives.", failing: "// slime prove ... --emit-test order.contract", fixed: "// slime prove ... --emit-test tests/retry.slime" },
    ErrorEntry { code: "E_REFUSED_LIVE_GRANT", phase: "mcp/security", kind: ExampleKind::Internal, summary: "MCP server refused a request attempting to self-grant live OS/FS/network capabilities during offline replay or proof.", fix: "Remove live-grant flags and provide recorded offline evidence instead.", failing: "// slime_prove { \"grant_live\": true }", fixed: "// slime_prove { \"path\": \"retry.slimerun\", \"candidate\": \"shop\" }" },
    ErrorEntry { code: "E_RELEASE_DEV_CAP", phase: "mir/release", kind: ExampleKind::Internal, summary: "Release build (`--release`) reaches a dev-only `Replay.*` or `__test_*` function.", fix: "Keep replay and tests out of release entry points.", failing: "// release entry calls Replay.tick()", fixed: "// Replay calls live only in tests or dev mode" },
    ErrorEntry { code: "E_RESPONSE_MISMATCH", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Candidate returned a different HTTP status or response payload than the contract expected.", fix: "Align response serialization and status codes with the expected contract for the request.", failing: "// expected 201 receipt on retry A, candidate returned 409", fixed: "// candidate replays stored 201 receipt for idempotent retry A" },
    ErrorEntry { code: "E_RPC_BAD_FRAME", phase: "net/rpc", kind: ExampleKind::Internal, summary: "Malformed `SRPC` binary/JSON RPC envelope or invalid frame header.", fix: "Verify frame magic, payload length cap, method token syntax, and matching `request_id` correlation.", failing: "// truncated SRPC frame or CRLF in method name", fixed: "// valid SRPC envelope with matching request_id" },
    ErrorEntry { code: "E_RPC_IFACE_MISMATCH", phase: "net/rpc", kind: ExampleKind::Internal, summary: "Client and server `.slime.iface.json` SHA-256 digests disagree during RPC handshake.", fix: "Rebuild and deploy matching client/server capability interfaces before dispatching RPC calls.", failing: "// client iface digest != server iface digest", fixed: "// client and server share identical iface SHA-256" },
    ErrorEntry { code: "E_RPC_OVERLOADED", phase: "net/rpc", kind: ExampleKind::Internal, summary: "RPC connection pool or backpressure queue reached its configured capacity.", fix: "Retry with bounded exponential backoff or raise pool/queue limits safely.", failing: "// concurrent RPC calls exceed max_inflight", fixed: "// backpressure retry or higher bounded capacity" },
    ErrorEntry { code: "E_RPC_UNAUTHORIZED", phase: "net/rpc", kind: ExampleKind::Internal, summary: "RPC request lacked valid authentication or authorization for the target capability.", fix: "Attach a valid capability token/credential before invoking the remote endpoint.", failing: "// unauthenticated RPC call to Shop.buy", fixed: "// authenticated RPC call with valid session token" },
    ErrorEntry { code: "E_RPC_UNKNOWN_METHOD", phase: "net/rpc", kind: ExampleKind::Internal, summary: "RPC envelope requested a method not exported by the bound capability interface.", fix: "Check the capability method spelling against `.slime.iface.json`.", failing: "// RPC method \"Shop.fly\" not in Shop interface", fixed: "// RPC method \"Shop.buy\" declared on Shop" },
    ErrorEntry { code: "E_TABLE_OP", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Invalid `table<T>` or `columns<T>` operation in MIR.", fix: "Verify receiver is the matching `table<T>` or `columns<T>` instance and check projection field names.", failing: "// TableRemove on non-table local", fixed: "// TableRemove on table<T> local" },
    ErrorEntry { code: "E_TAMPER_DETECTED", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Read-only archive, contract, or fixture digest changed during proof verification.", fix: "Restore the unmodified baseline/fixture files and re-run `slime prove`.", failing: "// fixture SHA-256 differs from contract readonly_digests", fixed: "// fixture and contract digests match before and after proof" },
    ErrorEntry { code: "E_TEST_FAILED", phase: "test/plan", kind: ExampleKind::Internal, summary: "One or more tests failed during `slime test --plan --json`.", fix: "Inspect failing test diagnostics in the JSON report or re-run the failing test directly.", failing: "// slime test --plan --json exits 1 when failed > 0", fixed: "// all planned tests pass (error_code: \"OK\", exit_code: 0)" },
    ErrorEntry { code: "E_TX_ATOMICITY", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Database transaction violated atomicity by leaving partial/orphan writes after failure or rollback.", fix: "Keep related receipt, inventory, and ledger updates inside a single transaction and roll back on error.", failing: "// split transaction writes order row before failing on request receipt", fixed: "// single begin_tx..commit wraps receipt, inventory, and ledger writes" },
    ErrorEntry { code: "E_TYPE_MISMATCH", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR operand or destination type does not match instruction signature.", fix: "Internal compiler invariant violation (or mismatched lowered generic); report a minimal reproducer.", failing: "// Assign i32 rvalue to bool local", fixed: "// Assign matching type to local" },
    ErrorEntry { code: "E_USE_AFTER_MOVE", phase: "mir/ownership", kind: ExampleKind::Internal, summary: "Value was moved earlier and used again.", fix: "Borrow the value instead of moving it, or move it only at its last use.", failing: "fn drop_s(take s: String) {}\nfn f(take s: String) -> String { drop_s(take s)\n s }", fixed: "fn peek_s(s: String) {}\nfn f(take s: String) -> String { peek_s(s)\n s }" },
    ErrorEntry { code: "E_USE_UNINIT", phase: "mir/ownership", kind: ExampleKind::Internal, summary: "Local binding read before initialization on at least one control-flow path.", fix: "Initialize the binding on every branch before reading it.", failing: "// branch skips assigning local before return", fixed: "// every branch assigns local before return" },
    ErrorEntry { code: "E_VALIDATION_BYPASS", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Candidate accepted or mutated state for an invalid request that the contract requires rejecting.", fix: "Restore input validation before mutating durable state or emitting success replies.", failing: "// negative qty or malformed JSON bypasses check and writes ledger", fixed: "// validation rejects invalid input with 400/422 before begin_tx" },
    ErrorEntry { code: "E_WORLD_INVALID", phase: "mir/verify", kind: ExampleKind::Internal, summary: "`@world` struct violates closed serializable world rules.", fix: "Ensure all reachable fields are `@copy`, owned containers, `table<T>`, `columns<T>`, or `Id<T>` with no pointers/views.", failing: "@world struct W { raw: fn() -> i32 }", fixed: "@world struct W { tick: i32 }" },
    ErrorEntry { code: "E_WRONG_TABLE_HANDLE", phase: "mir/verify", kind: ExampleKind::Internal, summary: "`Id<T>` handle used with a table of a different element type.", fix: "Use an `Id<T>` belonging to the exact same `table<T>` type.", failing: "ta.get(id_from_tb)", fixed: "ta.get(id_from_ta)" },
];

const TOPICS: &[TopicEntry] = &[
    TopicEntry {
        name: "columns",
        aliases: &["columns<t>", "soa", "project"],
        summary: "Handle-free dense SoA `columns<T>` and disjoint column projections.",
        body: "Use `columns<T>` when you want pure parallel dense `[Field]` arrays + `len` + `capacity` with zero slot map, reverse index, free list, or generation checks.\n\
               - Construct: `let mut cols = columns.<Particle>.with_capacity(64u32)` or `.new()`.\n\
               - Mutate/filter: `cols.push(p)`, `cols.try_push(p)` (`@no_alloc`), `cols.retain_mut(|mut p| ...)`, `cols.remove(i)`, `cols.swap_remove(i)`.\n\
               - Disjoint projections: `cols.project(pos)` returns `columns<Particle, pos>`. Calling `step(mut cols.project(pos), mut cols.project(vel))` compiles cleanly, while overlapping mutable projections fail with `E0404` and accessing an unprojected field fails with `E0306`.\n\
               - Convert explicitly with `table.into_columns()` and `cols.into_table()` (move-checked `E0407`).\n\
               - Binds directly to `Gpu.draw_instanced` and `@gpu(compute)` identically to `table<T>`.",
    },
    TopicEntry {
        name: "table",
        aliases: &["tables", "table<t>", "id"],
        summary: "Generational SoA `table<T>` with `Id<T>` handles.",
        body: "Use `table<T>` when entities need stable generational identity (`Id<T>`) across removals and reordering.\n\
               - Internal layout: dense parallel columns + `slot_map` + reverse index + deterministic free list + table tag.\n\
               - Operations: `new`, `with_capacity`, `insert`, `try_insert` (`@no_alloc`), `get`, `with_mut`, `remove` (stable), `swap_remove` (O(1)), `retain_mut`, `pair_mut`, `for_each_pair_mut`, `clear`, `stats`, `into_columns`.\n\
               - Stale or wrong-table handles return `None` from `.get(id)` or trap with `GENERATION` (4) / `WRONG_TABLE` (11).",
    },
    TopicEntry {
        name: "ownership",
        aliases: &["copy", "move", "raii", "modes"],
        summary: "Zero-GC value semantics, `@copy`, `mut`/`take` call-site markers, and RAII drops.",
        body: "Slime has zero GC, zero reference-counting cycles, and zero `'a` lifetime syntax.\n\
               - Move by default for owning types (`String`, `Vec<T>`, `Map<K, V>`, `Set<T>`, `table<T>`, `columns<T>`).\n\
               - Opt into POD duplication with `@copy` when every field is `Copy` (`E0401` otherwise).\n\
               - Parameter modes: `x: T` (read view), `mut x: T` (exclusive inout; call site writes `f(mut x)` or `E0406`), `take x: T` (transfer ownership).\n\
               - Deterministic MIR RAII drops run in reverse declaration order at scope exit, early `?`/`return`, `break`, or overwrite.",
    },
    TopicEntry {
        name: "exclusivity",
        aliases: &["borrow", "aliasing", "law_of_exclusivity", "split_at_mut"],
        summary: "Law of Exclusivity (`E0404`, `E_ALIAS_CONFLICT`) and disjoint access rules.",
        body: "An exclusive `mut` access cannot overlap any other live read or write to the same place.\n\
               - Allowed: disjoint struct fields (`step(mut w.players, mut w.bullets)`), disjoint `columns<T>.project(...)` subsets, distinct literal array indices (`a[0]`, `a[2]`), and `pair_mut`/`for_each_pair_mut`.\n\
               - Rejected: `swap(mut a, mut a)` (`E0404`), overlapping `columns<T>` mutable projections (`E0404`), structural mutation during `for ... in` (`E0403`), and overlapping range loans (`E_ALIAS_CONFLICT`).",
    },
    TopicEntry {
        name: "no_alloc",
        aliases: &["alloc", "dsp", "realtime"],
        summary: "Transitive `@no_alloc` static allocation checking for audio, hot loops, and shaders.",
        body: "Annotating `fn` with `@no_alloc` statically checks its entire transitive call graph for heap allocation (`E_ALLOC_IN_NO_ALLOC`) and unverified indirect calls (`E_INDIRECT_IN_NO_ALLOC`).\n\
               - Allowed on `table<T>` / `columns<T>`: `try_insert`, `try_push`, `retain_mut`, `pair_mut`, `for_each_pair_mut`.\n\
               - Rejected: `new`, `with_capacity`, `reserve`, `push`, `insert`, `into_table`, growing `Vec`/`String`/`Map`.\n\
               - Debug exact call chains with `slime query <file> explain-allocation --fn <NAME>`.",
    },
    TopicEntry {
        name: "gpu",
        aliases: &["shaders", "naga", "wgsl", "msl", "hlsl", "spirv"],
        summary: "`@gpu(vertex|fragment|compute)` lowering through Naga to WGSL, SPIR-V, MSL, and HLSL.",
        body: "Pure `@no_alloc` functions with empty `uses { }` compile via Naga IR to WGSL, SPIR-V, MSL, and HLSL.\n\
               - Stages: `@gpu(vertex)`, `@gpu(fragment)`, `@gpu(compute)` + `@workgroup_size(x, y, z)`.\n\
               - Legal types: `bool`, `i32`, `u32`, `f32`, `vec2/3/4*`, `mat2/3/4`, fixed arrays `[T; N]`, legal `@copy` structs, `@storage(read|read_write)` slices, and `@binding(group, slot)` textures/samplers.\n\
               - No recursion (`E_GPU_RECURSION`), no host effects (`E_GPU_EFFECT`), no `table`/`columns` allocation inside shaders (`E_GPU_ILLEGAL_OP`).\n\
               - Inspect bindings, pruned columns, and shader sizes with `slime inspect draw <file>` and `slime inspect layout <file> --type <T>`.",
    },
    TopicEntry {
        name: "cartridges",
        aliases: &["build", "lib", "targets", "web_worklet", "clap", "swift", "rust", "msvc"],
        summary: "Universal `slime build --lib` engine cartridge targets.",
        body: "Export functions with `@export` (or `@export(\"c_name\")`) using ABI-safe types (`E0611`).\n\
               - `--target web`: freestanding `.wasm` + `.wasm.sym` + `.d.ts` + zero-dep `.mjs` loader (+ `--simd128`, `--bundle-html`).\n\
               - `--target web-worklet`: zero-alloc `@no_alloc` `AudioWorkletProcessor` + `SharedArrayBuffer` SPSC ring (+ `--simd128`).\n\
               - `--target clap`: single-file CLAP 1.2 DSP plugin bundle (`.clap`, verified `@no_alloc`, optional `slime.hotswap`).\n\
               - `--target c`: static `.a` + `.h` C11/C++17 header.\n\
               - `--target swift`: `.xcframework` + `module.modulemap` + safe `.swift` wrapper + `.msl`.\n\
               - `--target rust`: static `.a` + safe Rust wrapper crate (`#![forbid(unsafe_code)]` caller).\n\
               - `--target windows-x86_64-msvc`: COFF `.obj`/`.lib` + `.h` + `.hlsl`.",
    },
    TopicEntry {
        name: "errors",
        aliases: &["result", "option", "try"],
        summary: "Single error channel: `Result<T, E>`, `Option<T>`, and `?` (no `null` or exceptions).",
        body: "Slime uses a single value-based error channel with no `null` and no exceptions.\n\
               - Use `Option<T>` (`Some(v)` / `None`) for absence and `Result<T, E>` (`Ok(v)` / `Err(e)`) for errors.\n\
               - Postfix `?` propagates `Err`/`None` out of matching functions (or fails `test \"...\"` cleanly).\n\
               - Integer arithmetic traps on overflow (`OVERFLOW` = 1) in both debug and release; use `.wrapping_*`, `.saturating_*`, or `.checked_*` explicitly.",
    },
    TopicEntry {
        name: "refinements",
        aliases: &["where", "check"],
        summary: "Lightweight `where` predicates and `T.check(value)` constructors.",
        body: "Attach boolean predicates (`E0501`) to struct fields or parameters, e.g. `life: f32 where self >= 0.0`.\n\
               - Defaults follow `where`: `life: f32 where self >= 0.0 = 1.0`.\n\
               - Missing static proofs insert runtime checks (`INVALID_REFINEMENT` = 15); validate untrusted inputs with `T.check(val)`.",
    },
    TopicEntry {
        name: "worlds",
        aliases: &["world", "replay", "tape", "capabilities", "uses", "with"],
        summary: "Explicit `uses`/`with` capabilities and opt-in `@world` deterministic replay.",
        body: "Effects (`Gpu`, `Window`, `Input`, `Audio`, `Clock`, `Fs`, `Net`, `Random`) declare `uses { ... }` and are specialized statically via `with { ... } { ... }`.\n\
               - `@world`, `@params`, `@step`, and `@render` are opt-in and excluded from release binaries that do not use history.\n\
               - Ticks are strictly 0-based: `state[0]` is initial state, and `inputs[t]` transitions `state[t]` -> `state[t + 1]`.",
    },
    TopicEntry {
        name: "budgets",
        aliases: &["size", "ledger", "why"],
        summary: "Decimal byte budgets (`< 1,000,000 B`), `slime size`, and 7-category byte attribution.",
        body: "Declare `@!budget(binary_kb <= N)` or pass `--budget-bytes N` / `--gzip-budget-bytes N` to `slime build` or `slime size`.\n\
               - `slime size <bin> --ledger`: decimal byte ledger across WASM/ELF/Mach-O/COFF.\n\
               - `slime size <bin> --why --source <file> --target native|web`: 7-category attribution aiming for `0 B` unassigned (standalone `.wasm`/`.o`/`.a` artifacts carry no build-profile header, so `profile` is `\"unknown\"` unless debug sections are present on COFF).\n\
               - `slime size <new> --diff <old>`: before/after raw & gzip section delta.",
    },
    TopicEntry {
        name: "upgrade",
        aliases: &["upgrade_diff", "migration", "compat"],
        summary: "Package compatibility checks and v0.2/v0.3 -> v0.4 upgrade audits (`slime upgrade-diff`).",
        body: "Two modes:\n\
               - `slime upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]`: diffs public contracts and rechecks consumers (exit `3` on breakage).\n\
               - `slime upgrade-diff <path> [--baseline OLD.wasm] [--json]`: checks a single v0.2/v0.3 file or package against the current compiler, reports handle-free `columns<T>` candidates, cartridge target opportunities, and optional WASM byte-footprint deltas.",
    },
    TopicEntry {
        name: "std.math",
        aliases: &["math"],
        summary: "Pure `@no_alloc`, GPU-compatible math helpers (`std/math.slime`).",
        body: "Constants: `PI`, `TAU`, `EPSILON`.\n\
               Functions: `lerp`, `clamp01`, `smoothstep`, `remap`, `wrap_angle`, `aabb_overlaps`, `circle_overlaps`, `mat4_ortho`, `mat4_translate_scale`, plus deterministic PRNG helpers.",
    },
    TopicEntry {
        name: "std.io",
        aliases: &["io"],
        summary: "Freestanding `@no_alloc` byte cursors, comparisons, and checked parse/format (`std/io.slime`).",
        body: "Zero OS/allocator dependencies. Provides `Ord`, `ConvertError`, `NumParseError`, `FmtError`, `StreamError`, `combine_errors`, `cmp_u8`/`cmp_u32`/`cmp_i64`/`cmp_u64`, and checked integer/float parse and format into caller-owned `[u8]` buffers.",
    },
    TopicEntry {
        name: "std.collections",
        aliases: &["collections"],
        summary: "Fixed-capacity and allocator-backed collections (`std/collections.slime`).",
        body: "Provides `@copy` `RingQueue16`, `HeapEntry`, `MinHeap16`, `insertion_sort_stable`, and growable `Deque<T>` with checked non-growing `deque_try_push_back` / `deque_try_push_front` operations.",
    },
    TopicEntry {
        name: "std.audio",
        aliases: &["audio"],
        summary: "Real-time `@no_alloc` DSP building blocks (`std/audio.slime`).",
        body: "Provides `TWO_PI`, `Waveform`, `Oscillator`, `EnvStage`, `Adsr`, `OnePoleLowpass`, and `soft_clip`.",
    },
    TopicEntry {
        name: "std.color",
        aliases: &["color"],
        summary: "Pure `@no_alloc`, GPU-compatible color utilities (`std/color.slime`).",
        body: "Provides `Rgba`, `Hsva`, `rgba_lerp`, `premultiply`, `srgb_to_linear`, `hsv_to_rgba`, and `palette_neon`.",
    },
    TopicEntry {
        name: "std.csv",
        aliases: &["csv"],
        summary: "Strict `@no_alloc` streaming and slice CSV parser (`std/csv.slime`).",
        body: "Provides `CsvConfig`, `CsvError`, `CsvEvent`, `CsvParser`, `feed_csv_chunk`, `finish_csv_events`, and `parse_csv_slice_events`.",
    },
    TopicEntry {
        name: "std.json",
        aliases: &["json"],
        summary: "Strict RFC 8259 `@no_alloc` streaming JSON parser (`std/json.slime`).",
        body: "Bounded depth (`JSON_MAX_HARD_DEPTH = 64`), record, and string limits. Provides `DuplicateKeyPolicy`, `JsonLimits`, `JsonError`, `JsonEvent`, `JsonParser`, and chunk-safe streaming entry points.",
    },
    TopicEntry {
        name: "std.physics2d",
        aliases: &["physics2d"],
        summary: "Deterministic `@no_alloc` 2D physics on `table<Body2D>` (`std/physics2d.slime`).",
        body: "Provides `Body2D`, `integrate_bodies`, `resolve_collisions` (`for_each_pair_mut`), and `bounce_bounds`.",
    },
    TopicEntry {
        name: "std.ui",
        aliases: &["ui"],
        summary: "Zero-GC immediate-mode GPU UI layout (`std/ui.slime`).",
        body: "Emits flat `table<UiQuad>` instances for a single instanced draw call: `Rect`, `Insets`, `UiQuad`, `UiViewport`, `UiState`, `UiCommand`, `split_row`, `split_col`, `button`, `progress_bar`, `slider`, `toggle`.",
    },
    TopicEntry {
        name: "std.utf8",
        aliases: &["utf8"],
        summary: "Chunk-safe `@no_alloc` UTF-8 decoder/encoder and escaping (`std/utf8.slime`).",
        body: "Zero OS/allocator dependencies. Provides `Utf8Policy`, `Utf8Decoder`, `utf8_encoded_len`, `encode_utf8_scalar`, `ByteSliceIter`, and strict JSON/ASCII escape/unescape helpers.",
    },
    TopicEntry {
        name: "std.verify",
        aliases: &["verify"],
        summary: "Bounded finite-state model checker executed purely in `slime-vm` (`std/verify.slime`).",
        body: "States are packed into `u64` values with zero reflection or runtime dependencies.\n\
               - Types: `SearchStatus` (`Exhausted`, `MaxStatesReached`, `MaxDepthReached`, `Violation`), `ExploreConfig { action_count: u32, max_depth: u32, max_states: u32 }`, `ExploreResult { status, visited_states, explored_edges, max_depth_seen, failing_state, counterexample: Vec<u32> }`, `HistoryOp { op_kind, arg, result, invoke_time, response_time }`, `RefStep { ok, next_state, output }`, `LinearizeResult { linearizable, truncated, checked_states, witness_order: Vec<u32> }`.\n\
               - `explore(initial: u64, config: ExploreConfig, step: fn(u64, u32) -> Option<u64>, check: fn(u64) -> bool) -> ExploreResult` (BFS shortest counterexample)\n\
               - `explore_dfs(initial: u64, config: ExploreConfig, step: fn(u64, u32) -> Option<u64>, check: fn(u64) -> bool) -> ExploreResult` (DFS tracking shallowest discovery depth)\n\
               - `invariant(initial: u64, config: ExploreConfig, step: fn(u64, u32) -> Option<u64>, pred: fn(u64) -> bool) -> ExploreResult`\n\
               - `invariant_transition(initial: u64, config: ExploreConfig, step: fn(u64, u32) -> Option<u64>, transition_ok: fn(u64, u32, u64) -> bool) -> ExploreResult`\n\
               - `linearizable(initial_ref: u64, ops: [HistoryOp], max_states: u32, ref_step: fn(u64, u32, i32) -> RefStep) -> LinearizeResult` (Wing-Gong up to 64 ops; check `truncated` before trusting `false`).\n\
               - Return `Some(next_state)` from `step(state, action)` when enabled or `None` when disabled.\n\
               - Embedded in `slime-wasm`/Playground VFS as `use std.verify.{...}`; for standalone CLI runs, include `std/verify.slime` in your package (note: concatenating the file directly also runs its embedded `test` blocks).",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    fn collect_codes_in_dir(dir: &Path, out: &mut BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("tests" | "target")
                ) {
                    continue;
                }
                collect_codes_in_dir(&path, out);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            if matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some("explain.rs" | "render.rs" | "fix.rs")
            ) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let bytes = text.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    let start = i + 1;
                    i += 1;
                    while i < bytes.len() && bytes[i] != b'"' {
                        if bytes[i] == b'\\' {
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                    if i <= bytes.len() {
                        let lit = &text[start..i];
                        let is_num_code = lit.len() == 5
                            && lit.starts_with('E')
                            && lit[1..].bytes().all(|b| b.is_ascii_digit());
                        let is_named_code = lit.len() >= 4
                            && lit.starts_with("E_")
                            && lit[2..].bytes().all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
                            && lit[2..].bytes().any(|b| b.is_ascii_uppercase());
                        if is_num_code || is_named_code {
                            out.insert(lit.to_owned());
                        }
                    }
                }
                i += 1;
            }
        }
    }

    fn check_example_errors(entry: &ErrorEntry, src: &str) -> usize {
        match entry.kind {
            ExampleKind::Source => {
                let (_, diags) = crate::fix::check_source_full("explain.slime", src);
                diags
                    .iter()
                    .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                    .count()
            }
            ExampleKind::Gpu => {
                let (_, mut diags) = crate::fix::check_source_full("explain.slime", src);
                if diags
                    .iter()
                    .all(|d| d.severity != slime_diagnostics::Severity::Error)
                {
                    if let Err(err) = slime_lower::compile_to_gpu("explain", src) {
                        diags.extend(err);
                    }
                }
                diags
                    .iter()
                    .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                    .count()
            }
            ExampleKind::Interop => {
                let (_, mut diags) = crate::fix::check_source_full("explain.slime", src);
                if diags
                    .iter()
                    .all(|d| d.severity != slime_diagnostics::Severity::Error)
                {
                    if let Err(err) = slime_lower::compile_to_interop("explain", src) {
                        diags.extend(err);
                    }
                }
                diags
                    .iter()
                    .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                    .count()
            }
            ExampleKind::Release => {
                let mut err_count = 0usize;
                match slime_lower::compile_to_mir_for_target(
                    "explain",
                    src,
                    slime_lower::BuildProfile::Release,
                    slime_check::PointerWidth::W64,
                ) {
                    Ok(mut mir) => {
                        if let Err(ds) = slime_lower::verify_mir(&mut mir) {
                            err_count += ds
                                .iter()
                                .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                                .count();
                        }
                    }
                    Err(ds) => {
                        err_count += ds
                            .iter()
                            .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                            .count();
                    }
                }
                err_count
            }
            ExampleKind::Package | ExampleKind::Internal => 0,
        }
    }

    #[test]
    fn verifier_rejects_lost_private_capability_inference() {
        let source = "fn io() uses { Clock } {}\nfn f() { io() }";
        let mut module = slime_lower::compile_to_mir("private", source).expect("inferred Clock");
        let caller = module.functions.iter_mut().find(|f| f.name == "f").expect("caller");
        assert!(caller.needs.caps.remove("Clock"));
        let errors = slime_lower::verify_mir(&mut module).expect_err("missing capability");
        assert!(errors.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E_MISSING_CAPABILITY")));
    }

    #[test]
    fn catalog_covers_all_compiler_error_codes_and_examples_compile() {
        let workspace_crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("crates dir");
        let mut emitted = BTreeSet::new();
        collect_codes_in_dir(workspace_crates, &mut emitted);
        let catalog: BTreeSet<String> = ERROR_CATALOG.iter().map(|e| e.code.to_owned()).collect();
        let missing: Vec<_> = emitted.difference(&catalog).cloned().collect();
        assert!(
            missing.is_empty(),
            "error codes emitted in crates/ but missing from ERROR_CATALOG: {missing:?}"
        );

        let mut bad_examples = Vec::new();
        for entry in ERROR_CATALOG {
            assert!(
                !entry.failing.trim().is_empty() && !entry.fixed.trim().is_empty(),
                "empty example for {}",
                entry.code
            );
            assert_ne!(
                entry.failing.trim(),
                entry.fixed.trim(),
                "identical failing/fixed examples for {}",
                entry.code
            );
            if matches!(entry.kind, ExampleKind::Package | ExampleKind::Internal) {
                continue;
            }
            let fail_errs = check_example_errors(entry, entry.failing);
            let fix_errs = check_example_errors(entry, entry.fixed);
            if fail_errs == 0 {
                bad_examples.push(format!("{}: failing example compiled cleanly", entry.code));
            }
            if fix_errs > 0 {
                let (_, ds) = crate::fix::check_source_full("explain.slime", entry.fixed);
                let msgs: Vec<_> = ds.iter().map(|d| format!("{:?}: {}", d.code, d.message)).collect();
                bad_examples.push(format!(
                    "{}: fixed example failed with {fix_errs} error(s): {msgs:?}",
                    entry.code
                ));
            }
        }
        assert!(
            bad_examples.is_empty(),
            "invalid explain examples:\n{}",
            bad_examples.join("\n")
        );
    }
}
