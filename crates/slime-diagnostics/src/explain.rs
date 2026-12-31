//! Shared offline compiler error explanation catalog used by `slime-cli` and `slime-wasm`.

use std::fmt::Write as _;

/// Classification of how an error catalog example is verified by the compiler test suite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExampleKind {
    /// Checked as standalone Slime source.
    Source,
    /// Checked through the GPU lowering pipeline.
    Gpu,
    /// Checked through interop/ABI lowering.
    Interop,
    /// Checked under the release build profile.
    Release,
    /// Package/manifest scenario not representable as a single source file.
    Package,
    /// Internal/replay/MIR diagnostic with illustrative pseudo-code examples.
    Internal,
}

/// Structured explanation for a single compiler diagnostic code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorExplanation {
    /// Canonical diagnostic code (for example `"E0404"` or `"E_LINEAR_UNCONSUMED"`).
    pub code: &'static str,
    /// Compiler phase emitting this code.
    pub phase: &'static str,
    /// Verification kind for `failing`/`fixed`.
    pub kind: ExampleKind,
    /// Short summary of what went wrong.
    pub summary: &'static str,
    /// Concrete recovery guidance.
    pub fix: &'static str,
    /// Minimal failing example.
    pub failing: &'static str,
    /// Minimal fixed example.
    pub fixed: &'static str,
}

/// Looks up a compiler error explanation case-insensitively.
pub fn find_error_explanation(query: &str) -> Option<&'static ErrorExplanation> {
    let normalized = query.trim().to_ascii_uppercase();
    ERROR_CATALOG.iter().find(|e| e.code == normalized)
}

fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Renders one error explanation in the canonical schema-v1 JSON format shared across CLI, browser, and editor.
pub fn render_error_explanation_json(e: &ErrorExplanation) -> String {
    let mut out = String::from(r#"{"schema_version":1,"kind":"error","code":"#);
    write_json_str(&mut out, e.code);
    out.push_str(r#","phase":"#);
    write_json_str(&mut out, e.phase);
    out.push_str(r#","summary":"#);
    write_json_str(&mut out, e.summary);
    out.push_str(r#","fix":"#);
    write_json_str(&mut out, e.fix);
    out.push_str(r#","failing":"#);
    write_json_str(&mut out, e.failing);
    out.push_str(r#","fixed":"#);
    write_json_str(&mut out, e.fixed);
    out.push('}');
    out
}

/// Renders the list of all cataloged error codes as RFC 8259 JSON (`{"schema_version":1,"errors":[...]}`).
pub fn render_error_catalog_list_json() -> String {
    let mut out = String::from(r#"{"schema_version":1,"errors":["#);
    for (i, e) in ERROR_CATALOG.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(r#"{"code":"#);
        write_json_str(&mut out, e.code);
        out.push_str(r#","phase":"#);
        write_json_str(&mut out, e.phase);
        out.push_str(r#","summary":"#);
        write_json_str(&mut out, e.summary);
        out.push('}');
    }
    out.push_str("]}");
    out
}

/// Authoritative catalog of compiler error codes and actionable recovery guidance.
pub const ERROR_CATALOG: &[ErrorExplanation] = &[
    // Lexical (E0001..E0099)
    ErrorExplanation { code: "E0001", phase: "lexer", kind: ExampleKind::Source, summary: "Invalid or unexpected character/token in source.", fix: "Remove stray punctuation or replace non-ASCII delimiters with valid Slime syntax.", failing: "fn main() -> i32 { $ 1 }", fixed: "fn main() -> i32 { 1 }" },
    ErrorExplanation { code: "E0002", phase: "lexer", kind: ExampleKind::Source, summary: "Unterminated block comment.", fix: "Add a matching closing `*/` (block comments nest in Slime).", failing: "/* unterminated\nfn main() -> i32 { 1 }", fixed: "/* terminated */\nfn main() -> i32 { 1 }" },
    ErrorExplanation { code: "E0003", phase: "lexer", kind: ExampleKind::Source, summary: "Unterminated string literal.", fix: "Close the string with `\"` (or match `#` delimiters on raw strings `r#\"...\"#`).", failing: "fn main() -> str { \"hello }", fixed: "fn main() -> str { \"hello\" }" },
    ErrorExplanation { code: "E0004", phase: "lexer", kind: ExampleKind::Source, summary: "Empty or unterminated character literal.", fix: "Write exactly one Unicode scalar inside single quotes, e.g. `'a'` or `'\\n'`.", failing: "fn main() -> i32 { let c = ''\n 1 }", fixed: "fn main() -> i32 { let c = 'a'\n 1 }" },
    ErrorExplanation { code: "E0005", phase: "lexer", kind: ExampleKind::Source, summary: "Floating-point exponent has no digits.", fix: "Provide digits after `e`/`E`, e.g. `1.0e-3`.", failing: "fn main() -> f64 { 1.0e }", fixed: "fn main() -> f64 { 1.0e0 }" },
    ErrorExplanation { code: "E0006", phase: "lexer", kind: ExampleKind::Source, summary: "Invalid digit for integer literal radix.", fix: "Use only `0-1` for `0b`, `0-7` for `0o`, `0-9` for decimal, and `0-9a-fA-F` for `0x`.", failing: "fn main() -> i32 { 0b102 }", fixed: "fn main() -> i32 { 0b101 }" },
    ErrorExplanation { code: "E0007", phase: "lexer", kind: ExampleKind::Source, summary: "Invalid escape sequence in string or char literal.", fix: "Use valid escapes: `\\n`, `\\r`, `\\t`, `\\\\`, `\\\"`, `\\'`, `\\0`, `\\xHH`, or `\\u{H+}`.", failing: "fn main() -> str { \"\\q\" }", fixed: "fn main() -> str { \"\\\\q\" }" },
    ErrorExplanation { code: "E0008", phase: "lexer", kind: ExampleKind::Source, summary: "`::` is not used in Slime.", fix: "Use `.` for module paths, associated functions, and enum variants (e.g. `Option.None`, `World.new()`).", failing: "enum M { A, B }\nfn main() -> M { M::A }", fixed: "enum M { A, B }\nfn main() -> M { M.A }" },
    // Syntax (E0100..E0199)
    ErrorExplanation { code: "E0101", phase: "parser", kind: ExampleKind::Source, summary: "Syntax error or reserved keyword used as identifier.", fix: "Rename the identifier or match Slime's grammar (`slime explain --list` or `docs/spec/01-grammar-and-types.md`).", failing: "fn main() -> i32 { let x = + }", fixed: "fn main() -> i32 { let x = 1\n x }" },
    ErrorExplanation { code: "E0102", phase: "parser", kind: ExampleKind::Source, summary: "Unclosed block or delimiter.", fix: "Add the matching `}`, `)`, or `]`.", failing: "fn main() -> i32 { 1", fixed: "fn main() -> i32 { 1 }" },
    ErrorExplanation { code: "E0103", phase: "parser", kind: ExampleKind::Source, summary: "Invalid `comptime for` target; expected `T.fields` or `T.variants`.", fix: "Iterate over `.fields` on a struct or `.variants` on an enum in `comptime for`.", failing: "struct S { x: i32 }\nfn main() { comptime for f in S { } }", fixed: "struct S { x: i32 }\nfn main() { comptime for f in S.fields { } }" },
    ErrorExplanation { code: "E0108", phase: "parser", kind: ExampleKind::Source, summary: "Range operators (`..`, `..=`) are non-associative.", fix: "Add explicit parentheses or rewrite as a single range expression.", failing: "fn main() -> bool { let r = 0..1..2\n true }", fixed: "fn main() -> bool { let r = 0..2\n true }" },
    ErrorExplanation { code: "E0199", phase: "parser", kind: ExampleKind::Internal, summary: "Source nesting exceeded the parser recursion limit (96).", fix: "Flatten deeply nested blocks, expressions, or types into helper functions.", failing: "fn f() -> i32 { (((... 100 levels ...))) }", fixed: "fn f() -> i32 { let inner = 1\n inner }" },
    // Attributes, resolution, and packages (E0200..E0299)
    ErrorExplanation { code: "E0200", phase: "hir", kind: ExampleKind::Source, summary: "Attribute does not accept arguments.", fix: "Remove the `(...)` argument list from the attribute (e.g. write `@copy`, `@no_alloc`).", failing: "@copy(1) struct P { x: i32 }", fixed: "@copy struct P { x: i32 }" },
    ErrorExplanation { code: "E0201", phase: "hir/pkg", kind: ExampleKind::Source, summary: "Invalid `@gpu` stage attribute or missing/unreadable `slime.toml` manifest.", fix: "Choose exactly one stage (`@gpu(vertex)`, `@gpu(fragment)`, or `@gpu(compute)`) or fix the manifest path.", failing: "@gpu(bogus) fn k() {}", fixed: "@gpu(compute) @workgroup_size(1) fn k() {}" },
    ErrorExplanation { code: "E0202", phase: "hir/vfs", kind: ExampleKind::Source, summary: "`@export` symbol override must be a string literal (or invalid package path).", fix: "Use `@export` or `@export(\"c_symbol_name\")`.", failing: "@export(123) fn f() -> i32 { 1 }", fixed: "@export(\"f_sym\") fn f() -> i32 { 1 }" },
    ErrorExplanation { code: "E0203", phase: "hir", kind: ExampleKind::Source, summary: "`@location` expects a single non-negative integer index.", fix: "Write `@location(0)`, `@location(1)`, etc.", failing: "@gpu(vertex) fn v(@location(a) p: vec2) -> @builtin(position) vec4 { vec4(p.x, p.y, 0.0, 1.0) }", fixed: "@gpu(vertex) fn v(@location(0) p: vec2) -> @builtin(position) vec4 { vec4(p.x, p.y, 0.0, 1.0) }" },
    ErrorExplanation { code: "E0204", phase: "hir", kind: ExampleKind::Source, summary: "`@builtin` expects a single identifier name.", fix: "Use a valid builtin name such as `@builtin(position)`, `@builtin(vertex_index)`, or `@builtin(global_invocation_id)`.", failing: "@gpu(vertex) fn v(@builtin(0) i: u32) -> @builtin(position) vec4 { vec4(0.0, 0.0, 0.0, 1.0) }", fixed: "@gpu(vertex) fn v(@builtin(vertex_index) i: u32) -> @builtin(position) vec4 { vec4(0.0, 0.0, 0.0, 1.0) }" },
    ErrorExplanation { code: "E0205", phase: "hir", kind: ExampleKind::Source, summary: "`@storage` expects `read` or `read_write`.", fix: "Annotate storage parameters with `@storage(read)` or `@storage(read_write)`.", failing: "@gpu(compute) @workgroup_size(1) fn k(@storage(invalid) buf: [f32]) {}", fixed: "@gpu(compute) @workgroup_size(1) fn k(@storage(read) buf: [f32]) {}" },
    ErrorExplanation { code: "E0206", phase: "hir", kind: ExampleKind::Source, summary: "`@workgroup_size` expects 1 to 3 positive integer dimensions.", fix: "Write `@workgroup_size(64)` or `@workgroup_size(8, 8, 1)`.", failing: "@gpu(compute) @workgroup_size(0) fn k() {}", fixed: "@gpu(compute) @workgroup_size(64) fn k() {}" },
    ErrorExplanation { code: "E0207", phase: "hir", kind: ExampleKind::Source, summary: "`@budget` expects a valid comparison.", fix: "Write e.g. `@!budget(binary_kb <= 512)`, `@!budget(gzip_kb <= 48)`, or `@budget(frame_ms <= 8.0)`.", failing: "@!budget(binary_kb) fn main() -> i32 { 0 }", fixed: "@!budget(binary_kb <= 512)\nfn main() -> i32 { 0 }" },
    ErrorExplanation { code: "E0208", phase: "hir", kind: ExampleKind::Source, summary: "`@derive` argument must be a trait name.", fix: "Pass trait identifiers such as `Eq` or `Default`.", failing: "@derive(123) struct P { x: i32 }", fixed: "@copy struct P { x: i32 }" },
    ErrorExplanation { code: "E0209", phase: "hir", kind: ExampleKind::Internal, summary: "Warning: unrecognized attribute `@name`.", fix: "Check attribute spelling (`@copy`, `@no_alloc`, `@export`, `@gpu(...)`, `@world`, `@step`, `@render`, `@params`, `@budget`).", failing: "@cpy struct P { x: i32 }", fixed: "@copy struct P { x: i32 }" },
    ErrorExplanation { code: "E0210", phase: "hir", kind: ExampleKind::Source, summary: "Duplicate top-level definition.", fix: "Rename or remove one of the conflicting declarations.", failing: "fn dup() -> i32 { 1 }\nfn dup() -> i32 { 2 }", fixed: "fn dup_a() -> i32 { 1 }\nfn dup_b() -> i32 { 2 }" },
    ErrorExplanation { code: "E0211", phase: "check", kind: ExampleKind::Source, summary: "Name/value not found in scope.", fix: "Check spelling, imports (`use pkg.item`), or whether the binding is in scope.", failing: "fn main() -> i32 { let count = 1\n coutn }", fixed: "fn main() -> i32 { let count = 1\n count }" },
    ErrorExplanation { code: "E0212", phase: "pkg", kind: ExampleKind::Package, summary: "Cyclic package dependency detected.", fix: "Break the cycle between `slime.toml` dependencies by extracting shared types into a third package.", failing: "# a/slime.toml: [deps] b = \"../b\"\n# b/slime.toml: [deps] a = \"../a\"", fixed: "# shared/slime.toml: (no deps)\n# a/slime.toml: [deps] shared = \"../shared\"\n# b/slime.toml: [deps] shared = \"../shared\"" },
    ErrorExplanation { code: "E0213", phase: "pkg", kind: ExampleKind::Package, summary: "Vendored dependency name/version mismatch.", fix: "Re-vendor the matching version with `slime vendor <package> --into <client>`.", failing: "# slime.toml requires core 0.2.0, vendor/core has 0.1.0", fixed: "# run: slime vendor ../core --into ." },
    ErrorExplanation { code: "E0214", phase: "pkg", kind: ExampleKind::Package, summary: "Package does not support the requested build target.", fix: "Choose a target listed in `slime.toml` or update the package's supported targets.", failing: "# slime.toml: targets = [\"native\"]\n# slime build . --target web", fixed: "# slime.toml: targets = [\"native\", \"web\"]\n# slime build . --target web" },
    ErrorExplanation { code: "E0215", phase: "hir", kind: ExampleKind::Source, summary: "Invalid `@binding(group, slot)` GPU binding index.", fix: "Use portable group indices `0..=3` and slot indices `0..=999`.", failing: "@gpu(compute) @workgroup_size(1) fn k(@binding(9, 0) @storage(read) buf: [f32]) {}", fixed: "@gpu(compute) @workgroup_size(1) fn k(@binding(0, 0) @storage(read) buf: [f32]) {}" },
    ErrorExplanation { code: "E0216", phase: "syntax/lanes", kind: ExampleKind::Source, summary: "Invalid `@lanes` vector-width or explicit lane-count attribute argument.", fix: "Write `@lanes`, `@lanes(width = 128|256|512|0)`, or `@lanes(lanes = N)` with `1 <= N <= 1024`.", failing: "@lanes(width = 999) fn k(x: f32) -> f32 { x }", fixed: "@lanes(width = 128) fn k(x: f32) -> f32 { x }" },
    ErrorExplanation { code: "E0217", phase: "syntax/contracts", kind: ExampleKind::Source, summary: "Malformed `requires`, `ensures`, `invariant`, or `decreases` contract clause syntax.", fix: "Supply a boolean expression after the contract keyword and use at most one `|out|` return binder on `ensures`.", failing: "fn f(x: i32) -> i32 requires { x }", fixed: "fn f(x: i32) -> i32 requires x > 0 { x }" },
    ErrorExplanation { code: "E0218", phase: "hir", kind: ExampleKind::Source, summary: "Invalid typed target, capability, or feature condition in `@when(...)` or `when <cond> { ... }`.", fix: "Use valid `target.<field> == <value>`, `capability.<name>`, or declared `feature(\"name\")` predicates combined with `&&`, `||`, `!`, `all(...)`, `any(...)`, or `not(...)`.", failing: "@when(target.os == \"linx\")\nfn ping() -> i32 { 0 }", fixed: "@when(target.os == \"linux\")\nfn ping() -> i32 { 0 }" },
    ErrorExplanation { code: "E0219", phase: "check", kind: ExampleKind::Source, summary: "Conditional target/feature guard mismatch, overlap, signature divergence, or non-additive feature negation.", fix: "Make sibling `@when(...)` conditions mutually exclusive with identical signatures, keep features additive, and guard callers with matching `when` or `@when(...)` conditions.", failing: "@when(target.os == \"linux\") fn only_linux() -> i32 { 1 }\nfn main() -> i32 { only_linux() }", fixed: "@when(target.os == \"linux\") fn only_linux() -> i32 { 1 }\nfn main() -> i32 { when target.os == \"linux\" { only_linux() } else { 0 } }" },
    ErrorExplanation { code: "E0220", phase: "pkg", kind: ExampleKind::Package, summary: "`--locked` build/check requested but `slime.lock` is missing.", fix: "Generate `slime.lock` without `--locked` first, then commit it and re-run with `--locked`.", failing: "slime check my_pkg --locked  # no slime.lock", fixed: "slime check my_pkg && slime check my_pkg --locked" },
    ErrorExplanation { code: "E0221", phase: "pkg", kind: ExampleKind::Package, summary: "`slime.lock` verification failed against current dependencies.", fix: "Inspect changed dependency hashes or refresh the lockfile intentionally.", failing: "slime check my_pkg --locked  # stale slime.lock hash", fixed: "slime check my_pkg && slime check my_pkg --locked" },
    // Type, trait, and effect checking (E0300..E0399)
    ErrorExplanation { code: "E0301", phase: "check", kind: ExampleKind::Source, summary: "Type mismatch, invalid default parameter reference, or cyclic default.", fix: "Match expected types explicitly (no implicit numeric casts) and ensure default expressions only reference earlier parameters.", failing: "fn add(a: i32, b: i64) -> i32 { a + b }", fixed: "fn add(a: i32, b: i64) -> i32 { a + b.to_i32() }" },
    ErrorExplanation { code: "E0302", phase: "check", kind: ExampleKind::Source, summary: "Operator applied to incompatible operand type.", fix: "Convert operands explicitly (`.to_i32()`, `.to_f32()`, etc.) or use a supported type.", failing: "fn main() -> i32 { 1 + true }", fixed: "fn main() -> i32 { 1 + 1 }" },
    ErrorExplanation { code: "E0304", phase: "check", kind: ExampleKind::Source, summary: "Invalid `Range` element type or non-contiguous slice indexing.", fix: "Use integer ranges (`0..n`, `0usize..n`) and slice only contiguous arrays, slices, or vectors.", failing: "fn main() -> i32 { let r = 0.0..1.0\n 0 }", fixed: "fn main() -> i32 { let r = 0..10\n 0 }" },
    ErrorExplanation { code: "E0305", phase: "check", kind: ExampleKind::Source, summary: "Unknown enum variant.", fix: "Use a variant declared on the enum.", failing: "enum Color { Red, Blue }\nfn main() -> Color { Color.Grean }", fixed: "enum Color { Red, Blue }\nfn main() -> Color { Color.Red }" },
    ErrorExplanation { code: "E0306", phase: "check", kind: ExampleKind::Source, summary: "Invalid field access, unprojected `columns<T, ...>` field, or duplicate swizzle assignment.", fix: "Access only fields included in the `columns<T, ...>` projection, and do not assign to duplicate swizzles like `p.xx`.", failing: "struct P { x: i32 }\nfn f(p: P) -> i32 { p.z }", fixed: "struct P { x: i32 }\nfn f(p: P) -> i32 { p.x }" },
    ErrorExplanation { code: "E0307", phase: "check", kind: ExampleKind::Source, summary: "Missing required field in struct literal.", fix: "Initialize every field that lacks a default value.", failing: "struct P { x: i32, y: i32 }\nfn f() -> P { P { x: 1 } }", fixed: "struct P { x: i32, y: i32 }\nfn f() -> P { P { x: 1, y: 0 } }" },
    ErrorExplanation { code: "E0308", phase: "check", kind: ExampleKind::Source, summary: "Attempted to call a non-callable value.", fix: "Call a function, method, or closure value.", failing: "fn f() -> i32 { let x = 5\n x(1) }", fixed: "fn f() -> i32 { let x = 5\n x }" },
    ErrorExplanation { code: "E0309", phase: "check", kind: ExampleKind::Source, summary: "Wrong arity, wrong type argument count, or invalid named argument on a callback.", fix: "Match the declared parameter/generic argument count; pass callback arguments positionally.", failing: "fn add(a: i32, b: i32) -> i32 { a + b }\nfn main() -> i32 { add(1) }", fixed: "fn add(a: i32, b: i32) -> i32 { a + b }\nfn main() -> i32 { add(1, 0) }" },
    ErrorExplanation { code: "E0310", phase: "check", kind: ExampleKind::Source, summary: "Associated function or method not found on type.", fix: "Check method spelling, imports, and whether `impl` is in scope.", failing: "fn f(x: i32) -> i32 { x.bogus() }", fixed: "fn f(x: i32) -> i32 { x.to_i32() }" },
    ErrorExplanation { code: "E0311", phase: "check", kind: ExampleKind::Source, summary: "Type does not implement the trait required by `dyn Trait` or `Box<dyn Trait>`.", fix: "Implement the required trait for the concrete type before boxing or passing as `dyn Trait`.", failing: "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nfn f() { let _: Box<dyn T> = Box.new(S { v: 1i32 }) }", fixed: "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nimpl T for S { fn g(self) -> i32 { self.v } }\nfn f() { let _: Box<dyn T> = Box.new(S { v: 1i32 }) }" },
    ErrorExplanation { code: "E0312", phase: "check", kind: ExampleKind::Source, summary: "Non-exhaustive `match` expression.", fix: "Cover every remaining variant/case (note: `if` guards do not count toward exhaustiveness) or add a `_` arm.", failing: "enum M { A, B }\nfn f(m: M) -> i32 { match m { M.A => 1 } }", fixed: "enum M { A, B }\nfn f(m: M) -> i32 { match m { M.A => 1, M.B => 2 } }" },
    ErrorExplanation { code: "E0313", phase: "check", kind: ExampleKind::Source, summary: "Incompatible `?` error type or enclosing function does not return `Result`/`Option`.", fix: "Return a matching `Result<T, E>` or `Option<T>`, or map the error before applying `?`.", failing: "fn f(o: Option<i32>) -> i32 { o? }", fixed: "fn f(o: Option<i32>) -> Option<i32> { Some(o?) }" },
    ErrorExplanation { code: "E0314", phase: "check", kind: ExampleKind::Source, summary: "Invalid control flow (`let ... else` block does not diverge, or invalid `break`).", fix: "End `let ... else` with `return`, `break`, or `continue`; `while` cannot `break value`.", failing: "fn f(o: Option<i32>) -> i32 { let Some(x) = o else { let y = 0 }\n x }", fixed: "fn f(o: Option<i32>) -> i32 { let Some(x) = o else { return 0 }\n x }" },
    ErrorExplanation { code: "E0315", phase: "check", kind: ExampleKind::Source, summary: "A caller lacks a required capability, or a simulation step uses a forbidden capability.", fix: "Trace the call through helpers and callbacks. Declare allowed effects with `uses` at the boundary or supply a scoped provider. Keep presentation and I/O outside `@step` and pass pure inputs via `Tape<I>`.", failing: "@world struct W { t: i32 }\n@step fn s(mut w: W) uses { Gpu } { w.t += 1 }", fixed: "@world struct W { t: i32 }\n@step fn s(mut w: W) { w.t += 1 }" },
    ErrorExplanation { code: "E0316", phase: "check", kind: ExampleKind::Source, summary: "Conflicting trait implementation for the same type.", fix: "Keep only one `impl Trait for Type` block.", failing: "trait T { fn v(self) -> i32 }\nstruct S { x: i32 }\nimpl T for S { fn v(self) -> i32 { self.x } }\nimpl T for S { fn v(self) -> i32 { 0 } }", fixed: "trait T { fn v(self) -> i32 }\nstruct S { x: i32 }\nimpl T for S { fn v(self) -> i32 { self.x } }" },
    ErrorExplanation { code: "E0317", phase: "check", kind: ExampleKind::Source, summary: "Ambiguous method on a bounded type parameter.", fix: "Disambiguate which trait provides the method or tighten the bound.", failing: "trait A { fn m(self) -> i32 }\ntrait B { fn m(self) -> i32 }\nfn f<T: A + B>(x: T) -> i32 { x.m() }", fixed: "trait A { fn m(self) -> i32 }\nfn f<T: A>(x: T) -> i32 { x.m() }" },
    ErrorExplanation { code: "E0318", phase: "check", kind: ExampleKind::Source, summary: "Type does not satisfy required trait bound.", fix: "Add the trait implementation (e.g. `@copy` for `Copy`) or change the argument type.", failing: "trait Need { fn v(self) -> i32 }\nstruct S { x: i32 }\nfn f<T: Need>(x: T) -> i32 { x.v() }\nfn main() -> i32 { f(S { x: 1 }) }", fixed: "trait Need { fn v(self) -> i32 }\nstruct S { x: i32 }\nimpl Need for S { fn v(self) -> i32 { self.x } }\nfn f<T: Need>(x: T) -> i32 { x.v() }\nfn main() -> i32 { f(S { x: 1 }) }" },
    ErrorExplanation { code: "E0319", phase: "check", kind: ExampleKind::Source, summary: "Integer literal out of range for target type.", fix: "Use a wider integer type or a literal inside the type's bounds (remember `usize`/`isize` are 32-bit on `wasm32`).", failing: "fn f() -> u8 { 300u8 }", fixed: "fn f() -> u8 { 255u8 }" },
    ErrorExplanation { code: "E0320", phase: "check", kind: ExampleKind::Source, summary: "Invalid pattern or fixed array length outside `u32` bounds.", fix: "Adjust the pattern to match the scrutinee type, and keep `[T; N]` lengths within `u32`.", failing: "fn f(x: i32) -> i32 { match x { true => 1, _ => 0 } }", fixed: "fn f(x: i32) -> i32 { match x { 1 => 1, _ => 0 } }" },
    ErrorExplanation { code: "E0321", phase: "hir", kind: ExampleKind::Source, summary: "Invalid `const` initializer expression.", fix: "Use a pure compile-time constant expression.", failing: "fn g() -> i32 { 1 }\nconst X: i32 = g()", fixed: "const X: i32 = 1" },
    ErrorExplanation { code: "E0322", phase: "check", kind: ExampleKind::Source, summary: "Invalid range value (missing endpoint) or non-iterable `for` target.", fix: "Provide both `start..end` endpoints for stored range values, and iterate ranges, arrays, slices, `table<T>`, or `columns<T>`.", failing: "fn f() -> i32 { for x in 42 { }\n 0 }", fixed: "fn f() -> i32 { for x in 0..42 { }\n 0 }" },
    ErrorExplanation { code: "E0323", phase: "lower", kind: ExampleKind::Internal, summary: "Lowering needs a concrete type or a supported operation.", fix: "For an unsupported method, check the receiver type and the method signature. For an unresolved generic layout, specify concrete type arguments such as `foo.<i32>(...)`.", failing: "fn id<T>(x: T) -> T { x }", fixed: "fn id<T>(x: T) -> T { x }\nfn main() -> i32 { id.<i32>(1) }" },
    ErrorExplanation { code: "E0324", phase: "hir", kind: ExampleKind::Source, summary: "Local item attempted to capture an outer local binding.", fix: "Pass the captured value as an explicit parameter to the nested `fn`.", failing: "fn outer() -> i32 { let y = 1\n fn inner() -> i32 { y }\n inner() }", fixed: "fn outer() -> i32 { let y = 1\n fn inner(y: i32) -> i32 { y }\n inner(y) }" },
    ErrorExplanation { code: "E0330", phase: "hir", kind: ExampleKind::Source, summary: "GPU resource handle used outside direct shader parameter position.", fix: "Pass `texture2d<f32>`, `sampler`, etc. directly as `@binding(group, slot)` shader parameters.", failing: "struct S { tex: texture2d<f32> }", fixed: "@gpu(fragment) fn f(@binding(0, 0) tex: texture2d<f32>, @binding(0, 1) smp: sampler) -> vec4 { vec4(1.0, 0.0, 0.0, 1.0) }" },
    ErrorExplanation { code: "E0331", phase: "check", kind: ExampleKind::Source, summary: "Invalid GPU resource binding or sampling operation.", fix: "Verify resource types, binding slots, and fragment-only derivative sampling rules.", failing: "@gpu(vertex) fn v(@binding(0, 0) tex: texture2d<f32>, @binding(0, 1) smp: sampler) -> vec4 { tex.sample(smp, vec2(0.0, 0.0)) }", fixed: "@gpu(fragment) fn f(@binding(0, 0) tex: texture2d<f32>, @binding(0, 1) smp: sampler) -> vec4 { tex.sample(smp, vec2(0.0, 0.0)) }" },
    ErrorExplanation { code: "E0332", phase: "check", kind: ExampleKind::Source, summary: "Unsupported parameter type in `forall` property test (or `Secret<T>` leaked into print/format output).", fix: "Use bool, integers, f32/f64, String, Vec<T>, [T; N], or non-linear structs/enums in `forall`; call `.expose_secret()` explicitly instead of formatting a `Secret<T>`.", failing: "test \"bad\" (forall f: fn(i32) -> i32) { assert true }", fixed: "test \"ok\" (forall x: i32) { assert x == x }" },
    ErrorExplanation { code: "E0333", phase: "check", kind: ExampleKind::Source, summary: "Invalid or unreadable `embed(\"path\")` asset path.", fix: "Use a compile-time relative string literal inside the package root with no `..` or symlinks escaping the package.", failing: "fn f() -> [u8] { embed(\"../secret.bin\") }", fixed: "fn f() -> [u8] { embed(\"Cargo.toml\") }" },
    ErrorExplanation { code: "E0334", phase: "check", kind: ExampleKind::Source, summary: "Invalid `sql_check.<T>(\"...\")` schema or unknown SQL column.", fix: "Pass a struct type `T`, a compile-time SQL literal, and column names matching `T`'s fields.", failing: "struct User { id: i32 }\nfn f() { sql_check.<User>(\"SELECT nope FROM User\") }", fixed: "struct User { id: i32 }\nfn f() { sql_check.<User>(\"SELECT id FROM User\") }" },
    ErrorExplanation { code: "E0335", phase: "check/secret", kind: ExampleKind::Source, summary: "Non-constant-time comparison (`==`, `!=`, `<`, `<=`, `>`, `>=`, prefix/search/cmp) on `Secret<T>` or secret-tainted value.", fix: "Avoid short-circuiting comparisons on secrets; combine differences with constant-time bitwise operations.", failing: "fn bad(a: Secret<u64>, b: Secret<u64>) -> bool { a == b }", fixed: "fn diff_mask(a: Secret<u64>, b: Secret<u64>) -> u64 { a.expose_secret() ^ b.expose_secret() }" },
    ErrorExplanation { code: "E0336", phase: "check/secret", kind: ExampleKind::Source, summary: "Secret-dependent control flow, variable-time op (`/`, `%`, variable shift/rotate), or unchecked indirect/`extern \"c\"` call with secret input.", fix: "Keep branches, loop bounds, divisors, and shift counts independent of secrets; use branchless selection.", failing: "fn bad(s: Secret<bool>) -> i32 { if s { 1 } else { 0 } }", fixed: "fn ct_select(mask: u64, a: Secret<u64>, b: Secret<u64>) -> u64 { (a.expose_secret() & mask) | (b.expose_secret() & (mask ^ 0xffffffffffffffffu64)) }" },
    ErrorExplanation { code: "E0337", phase: "check/secret", kind: ExampleKind::Source, summary: "Secret-dependent array/slice indexing or `Map`/`Set` lookup/insertion key (cache/hash timing leak).", fix: "Scan fixed tables unconditionally or avoid keying maps/sets on secret values.", failing: "fn bad(tbl: [u8], i: Secret<usize>) -> u8 { tbl[i] }", fixed: "fn ok(tbl: [u8], i: usize) -> u8 { tbl[i] }" },
    ErrorExplanation { code: "E0338", phase: "check/secret", kind: ExampleKind::Source, summary: "Secret or secret-tainted value passed to recording, logging, tracing, replay, storage, filesystem, network, or database sink.", fix: "Redacted secrets must never cross logging or I/O sinks; keep secret values inside constant-time boundaries.", failing: "fn bad(s: Secret<String>) uses { Console } { println(s) }", fixed: "fn ok() uses { Console } { println(\"<redacted>\") }" },
    // Ownership, exclusivity, and table safety (E0400..E0499)
    ErrorExplanation { code: "E0401", phase: "check", kind: ExampleKind::Source, summary: "`@copy` struct or enum contains a non-`Copy` field.", fix: "Remove `@copy` or replace owning fields (`String`, `Vec`, `table`, `columns`) with `Copy` types or `Id<T>` handles.", failing: "@copy struct Bad { name: String }", fixed: "struct Good { name: String }" },
    ErrorExplanation { code: "E0402", phase: "check", kind: ExampleKind::Source, summary: "`@world` struct contains a non-serializable / non-world field.", fix: "Remove raw pointers, live OS handles, closures, or borrowed views from `@world` state.", failing: "@world struct Bad { cb: fn(i32) -> i32 }", fixed: "@world struct Good { tick: i32 }" },
    ErrorExplanation { code: "E0403", phase: "check", kind: ExampleKind::Source, summary: "Structural mutation (`insert`, `remove`, `push`, `clear`) during mutable iteration.", fix: "Use `retain_mut` to filter in place, or collect IDs/indices and mutate after the loop ends.", failing: "fn f(mut xs: Vec<i32>) { for x in xs { xs.push(1) } }", fixed: "fn f(mut xs: Vec<i32>) { xs.push(1) }" },
    ErrorExplanation { code: "E0404", phase: "check", kind: ExampleKind::Source, summary: "Law of Exclusivity violation: overlapping mutable and shared/mutable access.", fix: "Separate conflicting borrows sequentially, project disjoint struct fields or `columns<T>.project(...)` subsets, or use `pair_mut`/`for_each_pair_mut`.", failing: "fn swap(mut a: i32, mut b: i32) {}\nfn f() { let mut x = 1\n swap(mut x, mut x) }", fixed: "fn swap(mut a: i32, mut b: i32) {}\nfn f() { let mut x = 1\n let mut y = 2\n swap(mut x, mut y) }" },
    ErrorExplanation { code: "E0405", phase: "check", kind: ExampleKind::Source, summary: "Attempted write through a shared (immutable) view or non-`mut` binding.", fix: "Mark the binding `let mut` and the parameter/view `mut`.", failing: "fn f() -> i32 { let x = 1\n x = 2\n x }", fixed: "fn f() -> i32 { let mut x = 1\n x = 2\n x }" },
    ErrorExplanation { code: "E0406", phase: "check", kind: ExampleKind::Source, summary: "Missing call-site `mut` marker for a mutable parameter.", fix: "Prefix the argument with `mut` at the call site: `f(mut x)`.", failing: "fn bump(mut x: i32) { x += 1 }\nfn f() -> i32 { let mut n = 0\n bump(n)\n n }", fixed: "fn bump(mut x: i32) { x += 1 }\nfn f() -> i32 { let mut n = 0\n bump(mut n)\n n }" },
    ErrorExplanation { code: "E0407", phase: "check", kind: ExampleKind::Source, summary: "Use after move (or moving an earlier parameter inside a default expression).", fix: "Pass by read view instead of `take`, clone/copy explicitly if needed, or reorder operations before the move.", failing: "fn consume(take v: Vec<i32>) {}\nfn f(take v: Vec<i32>) -> Vec<i32> { consume(take v)\n v }", fixed: "fn peek(v: Vec<i32>) {}\nfn f(take v: Vec<i32>) -> Vec<i32> { peek(v)\n v }" },
    ErrorExplanation { code: "E0408", phase: "check", kind: ExampleKind::Source, summary: "Direct recursive value-type cycle without indirection.", fix: "Break the cycle with a handle (`Id<T>`) or heap-backed collection.", failing: "struct Node { next: Node }", fixed: "struct Node { next: Option<Id<Node>> }" },
    ErrorExplanation { code: "E0409", phase: "check", kind: ExampleKind::Internal, summary: "Mutable split view escaped its enclosing `match` arm.", fix: "Consume both split views inside the `match` arm that binds `split_at_mut`.", failing: "let (a, b) = slice.split_at_mut(1) // escaped", fixed: "match slice.split_at_mut(1) { Some((mut a, mut b)) => { ... }, None => {} }" },
    ErrorExplanation { code: "E0420", phase: "check", kind: ExampleKind::Source, summary: "Spawned task attempted to capture a raw `MutPtr`.", fix: "Keep raw mutable pointers outside `tasks { spawn { ... } }` scopes.", failing: "fn f(p: MutPtr<u8>) { tasks { spawn { let _ = p } } }", fixed: "fn f() { tasks { spawn { let _ = 1i32 } } }" },
    ErrorExplanation { code: "E0421", phase: "check", kind: ExampleKind::Source, summary: "Data race: mutable capture or parent mutation overlapping a `tasks` / `par for` borrow.", fix: "Use `AtomicU64`, `AtomicBool`, `Lock<T>`, or `Chan<T>` in `tasks`, or return per-element contributions from `par for`.", failing: "fn f() { let mut x = 0i32\n tasks { spawn { x = 1i32 } } }", fixed: "fn f() { let x = AtomicU64.new(0u64)\n tasks { spawn { x.store(1u64) } } }" },
    ErrorExplanation { code: "E0422", phase: "check", kind: ExampleKind::Source, summary: "Non-thread-safe capture in `tasks` / `par for`, or non-inline closure passed to `Lock.with`.", fix: "Capture only `Send`/shareable values across tasks and pass an inline `|mut x| ...` closure to `Lock.with`.", failing: "fn f(lk: Lock<i64>) { let cb = |mut x: i64| x\n lk.with(cb) }", fixed: "fn f(lk: Lock<i64>) -> i64 { lk.with(|mut x| { x += 1i64; x }) }" },
    ErrorExplanation { code: "E0423", phase: "check", kind: ExampleKind::Source, summary: "`@linear` handle captured by `spawn` requires `@on_cancel` cleanup.", fix: "Consume the linear handle before `tasks` or mark the enclosing cleanup handler with `@on_cancel`.", failing: "@linear struct H { id: i32 }\nfn f(take h: H) { tasks { spawn { let _ = h.id } } }", fixed: "@linear struct H { id: i32 }\nfn drop_h(take h: H) { let H { id } = h\n let _ = id }\nfn f(take h: H) { drop_h(take h)\n tasks { spawn { let _ = 1i32 } } }" },
    ErrorExplanation { code: "E0424", phase: "check", kind: ExampleKind::Source, summary: "Misplaced `spawn { ... }` outside top-level `tasks { ... }` or `par` without `for`.", fix: "Place `spawn { ... }` directly at the top level of a `tasks { ... }` block, and follow `par` immediately with `for`.", failing: "fn f() { spawn { let _ = 1i32 } }", fixed: "fn f() { tasks { spawn { let _ = 1i32 } } }" },
    ErrorExplanation { code: "E0425", phase: "check", kind: ExampleKind::Source, summary: "`Chan<T>` or `Lock<T>` payload is not `Send`.", fix: "Follow the secondary label to the operation requiring Send, even through a generic callback. Transfer owned data such as String in place of borrowed str. Check nested fields for views, raw pointers and non-transferable closures.", failing: "fn f() { let _c: Chan<str> = Chan.bounded(4usize) }", fixed: "fn f() { let _c: Chan<i32> = Chan.bounded(4usize) }" },
    ErrorExplanation { code: "E0426", phase: "mir/llvm", kind: ExampleKind::Internal, summary: "`TableGetMut` on a multi-column SoA struct table is unsupported in the v0.1 LLVM emitter.", fix: "Use `TableRetainMut`, `TablePairMut`, or `columns<T>` projections to update multi-column tables.", failing: "// TableGetMut on multi-column struct table in LLVM emitter", fixed: "// use table.retain_mut or table.pair_mut / columns<T>.project(...)" },
    // Refinements, GPU, release (E0500..E0599)
    ErrorExplanation { code: "E0501", phase: "check", kind: ExampleKind::Source, summary: "`where` refinement predicate is not of type `bool`.", fix: "Write a boolean condition such as `where self >= 0.0`.", failing: "struct Health { hp: f32 where self }", fixed: "struct Health { hp: f32 where self >= 0.0 }" },
    ErrorExplanation { code: "E0510", phase: "lower/gpu", kind: ExampleKind::Gpu, summary: "Type is not legal inside `@gpu` shader code.", fix: "Use only `bool`, `i32`, `u32`, `f32`, `vec2/3/4*`, `mat2/3/4`, fixed arrays, legal `@copy` structs, and `@storage` slices.", failing: "@gpu(compute) @workgroup_size(1) fn k(s: String) {}", fixed: "@gpu(compute) @workgroup_size(1) fn k(@storage(read) x: [f32]) {}" },
    ErrorExplanation { code: "E0529", phase: "lower/gpu", kind: ExampleKind::Gpu, summary: "Unsupported operation in `@gpu` shader lowering.", fix: "Keep shader bodies within pure arithmetic, control flow, and legal Naga operations.", failing: "@gpu(compute) @workgroup_size(1) fn k() { println(\"hi\") }", fixed: "@gpu(compute) @workgroup_size(1) fn k() {}" },
    ErrorExplanation { code: "E0590", phase: "lower", kind: ExampleKind::Release, summary: "Development-only `Replay` API reachable in a `--release` build.", fix: "Move replay/inspection code into `test \"...\"` blocks or dev-only entry points.", failing: "fn main() -> i32 { Replay.tick() }", fixed: "fn main() -> i32 { 0 }" },
    // Interop and app descriptor (E0600..E0699)
    ErrorExplanation { code: "E0610", phase: "lower/interop", kind: ExampleKind::Interop, summary: "Invalid interop ABI module configuration.", fix: "Ensure exported symbol names are unique, valid C identifiers, and use ABI-safe signatures.", failing: "@export(\"dup\") fn a() -> i32 { 1 }\n@export(\"dup\") fn b() -> i32 { 2 }", fixed: "@export(\"a\") fn a() -> i32 { 1 }\n@export(\"b\") fn b() -> i32 { 2 }" },
    ErrorExplanation { code: "E0611", phase: "lower/interop", kind: ExampleKind::Interop, summary: "Type is not directly `@export` ABI-exportable.", fix: "Expose scalars, math vectors/matrices, `@copy` structs, slices, `Result`/`Option`, or non-generic concrete types at `@export` boundaries.", failing: "@export fn bad(cb: fn(i32) -> i32) -> i32 { cb(1) }", fixed: "@export fn good(x: i32) -> i32 { x }" },
    ErrorExplanation { code: "E0620", phase: "lower/app", kind: ExampleKind::Internal, summary: "Missing mandatory app export (e.g. init/step/render).", fix: "Export the required app lifecycle functions for the selected bundle mode.", failing: "// app missing @step export", fixed: "@world struct W { t: i32 }\n@step fn step(mut w: W) { w.t += 1 }" },
    ErrorExplanation { code: "E0621", phase: "lower/app", kind: ExampleKind::Internal, summary: "Ambiguous `@gpu` entry points for automatic app descriptor.", fix: "Expose a single vertex and fragment entry point per app descriptor or bind them explicitly.", failing: "@gpu(fragment) fn a() -> vec4 { vec4(0.0,0.0,0.0,1.0) }\n@gpu(fragment) fn b() -> vec4 { vec4(1.0,1.0,1.0,1.0) }", fixed: "@gpu(fragment) fn main_frag() -> vec4 { vec4(0.0,0.0,0.0,1.0) }" },
    // MIR verifier, ownership, @no_alloc, @gpu, release (E_*)
    ErrorExplanation { code: "E_AD_ALIASED_VIEW", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Indexed borrow created inside a loop cannot be safely reversed by autodiff.", fix: "Move indexed borrows outside loops or write updates through non-aliased locals before differentiating.", failing: "// loop creates aliased indexed borrow inside reverse-mode autodiff", fixed: "// read/write disjoint scalar or pre-indexed locals in differentiated loop" },
    ErrorExplanation { code: "E_AD_BUDGET_EXCEEDED", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Autodiff memory budget is smaller than the minimum checkpoint and one-iteration tape window.", fix: "Increase the reverse-mode memory budget or reduce checkpoint state size.", failing: "// autodiff memory limit < state + 1-iter window", fixed: "// raise autodiff memory budget or shrink carried loop state" },
    ErrorExplanation { code: "E_AD_EFFECTFUL", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Effectful or mutating collection callback operation cannot be differentiated.", fix: "Differentiate only pure numeric kernels without side effects or mutating callbacks.", failing: "// differentiated fn invokes effectful or mutating callback", fixed: "// keep differentiated fn pure and side-effect free" },
    ErrorExplanation { code: "E_AD_FAST_MATH", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Strict IEEE-754 autodiff rejects `@fast_math` functions.", fix: "Remove `@fast_math` from functions passed to autodiff.", failing: "@fast_math fn loss(x: f32) -> f32 { x * x }", fixed: "fn loss(x: f32) -> f32 { x * x }" },
    ErrorExplanation { code: "E_AD_INLINE_LIMIT", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Autodiff CFG inlining exceeded `MAX_INLINE_BLOCKS`.", fix: "Factor the differentiated kernel into smaller bounded sub-expressions or fewer nested calls.", failing: "// deeply inlined call tree exceeds MAX_INLINE_BLOCKS", fixed: "// reduce inlined basic block count below MAX_INLINE_BLOCKS" },
    ErrorExplanation { code: "E_AD_INTERNAL", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Internal autodiff invariant violation (e.g. missing checkpoint plan).", fix: "Minimize the differentiated function and file a compiler bug.", failing: "// reverse-mode autodiff missing checkpoint plan", fixed: "// valid checkpoint plan emitted by autodiff planner" },
    ErrorExplanation { code: "E_AD_INVALID_PARAM", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Requested active parameter index is out of range for the differentiated function.", fix: "Select an active parameter index within `0..param_count`.", failing: "// active parameter index >= param_count", fixed: "// active parameter index < param_count" },
    ErrorExplanation { code: "E_AD_MISSING_FUNCTION", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Autodiff root function ID does not exist in the MIR module.", fix: "Ensure the target function exists in the compiled MIR module.", failing: "// autodiff references out-of-bounds FuncId", fixed: "// autodiff references existing FuncId" },
    ErrorExplanation { code: "E_AD_NON_DIFF_OP", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Piecewise-differentiable or non-differentiable operation rejected (`allow_piecewise=false`).", fix: "Replace the operation with a smooth equivalent or opt into `allow_piecewise` when valid.", failing: "// abs/min/max differentiated with allow_piecewise=false", fixed: "// enable allow_piecewise or use smooth formulation" },
    ErrorExplanation { code: "E_AD_RECURSION", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Recursive function call cannot be differentiated.", fix: "Rewrite recursion as a bounded loop before differentiating.", failing: "// recursive call graph in autodiff target", fixed: "// iterative bounded loop in autodiff target" },
    ErrorExplanation { code: "E_AD_UNSUPPORTED_OP", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Unsupported operation (such as indirect function calls) encountered during autodiff.", fix: "Use direct calls to pure numeric helpers inside differentiated functions.", failing: "// indirect closure/fn pointer call inside differentiated fn", fixed: "// direct call to pure numeric helper fn" },
    ErrorExplanation { code: "E_AD_UNSUPPORTED_TYPE", phase: "mir/autodiff", kind: ExampleKind::Internal, summary: "Unsupported type (such as recursive structs) encountered during autodiff.", fix: "Use scalars, vectors, matrices, fixed arrays, or non-recursive `@copy` structs.", failing: "// recursive struct inside differentiated fn", fixed: "// flat numeric struct inside differentiated fn" },
    ErrorExplanation { code: "E_ALIAS_CONFLICT", phase: "mir/ownership", kind: ExampleKind::Internal, summary: "Overlapping exclusive borrow, slice window, or dynamic bound conflict in MIR.", fix: "Use disjoint fields/projections, constant disjoint slice bounds, or sequential statements; avoid mutating loop-carried bound variables.", failing: "swap(mut xs[i], mut xs[j]) // unproved disjoint", fixed: "let (mut a, mut b) = ... // disjoint projections" },
    ErrorExplanation { code: "E_ALLOC_IN_NO_ALLOC", phase: "mir/no_alloc", kind: ExampleKind::Source, summary: "`@no_alloc` (or `@gpu`) function transitively reaches a heap allocation path.", fix: "Inspect the printed call chain (or run `slime query <file> explain-allocation --fn NAME`); use `try_push`, `try_insert`, `retain_mut`, or pre-allocated buffers.", failing: "@no_alloc fn f() -> Vec<i32> { let mut v = Vec.new()\n v.push(1)\n v }", fixed: "@copy struct Row { v: i32 }\n@no_alloc fn f(mut c: columns<Row>) { let _ = c.try_push(Row { v: 1 }) }" },
    ErrorExplanation { code: "E_ALLOC_IN_REAL_TIME", phase: "mir/suspension", kind: ExampleKind::Source, summary: "`@real_time` function transitively reaches heap allocation or atomic drop.", fix: "Pre-allocate state outside the real-time callback and use fixed-capacity `@no_alloc` structures.", failing: "@real_time pub fn cb() -> Vec<i32> { Vec.with_capacity(8usize) }", fixed: "@real_time pub fn cb(mut buf: [f32]) { buf[0usize] = 0.0 }" },
    ErrorExplanation { code: "E_BAD_CFG", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Malformed MIR control-flow graph (missing terminator or invalid block target).", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// malformed MIR block without terminator", fixed: "// valid MIR block terminated with Goto/Return" },
    ErrorExplanation { code: "E_BAD_ENTRY", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR module references a non-existent entry-point function ID.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// MIR entry points to missing FuncId", fixed: "// MIR entry points to valid FuncId" },
    ErrorExplanation { code: "E_BAD_EXTERN_FN", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR module declares an invalid `extern \"c\"` function binding or signature.", fix: "Internal compiler invariant violation; verify the `ExternFnDef` ID, symbol name, and parameter/return types.", failing: "// Function::extern_c points to missing ExternFnId", fixed: "// Function::extern_c points to valid ExternFnDef" },
    ErrorExplanation { code: "E_BAD_FAT_PTR", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR fat-pointer descriptor or intrinsic has an invalid layout or vtable reference.", fix: "Internal compiler invariant violation; verify the two-word `(data, vtable)` struct layout and `VtableId`.", failing: "// FatPtrDef references missing VtableId or malformed struct", fixed: "// FatPtrDef references valid VtableId and two-word struct" },
    ErrorExplanation { code: "E_BAD_FUNC_ID", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR instruction references an invalid function ID.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// Call targets out-of-range FuncId", fixed: "// Call targets valid FuncId" },
    ErrorExplanation { code: "E_BAD_GLOBAL", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR instruction references an invalid global slot.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// WriteGlobal targets missing slot", fixed: "// WriteGlobal targets valid global slot" },
    ErrorExplanation { code: "E_BAD_LOCAL_ID", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR instruction references an invalid local slot.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// Place references out-of-range LocalId", fixed: "// Place references valid LocalId" },
    ErrorExplanation { code: "E_BAD_PARAMS", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR function parameter declaration mismatch.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// param_count > locals.len()", fixed: "// param_count <= locals.len()" },
    ErrorExplanation { code: "E_BAD_PLACE", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR place projection is invalid for the local's type.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// Field(0) projected on Unit", fixed: "// Field(0) projected on struct/tuple" },
    ErrorExplanation { code: "E_BAD_SHARED", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR `Shared<T>` struct descriptor or intrinsic has an invalid layout or target.", fix: "Internal compiler invariant violation; verify the `shared_structs` entry and inner payload type.", failing: "// Shared intrinsic targets unregistered struct", fixed: "// Shared intrinsic targets valid shared_structs entry" },
    ErrorExplanation { code: "E_BAD_SWITCH", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR switch terminator has incompatible scrutinee or target type.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// SwitchInt on f32", fixed: "// SwitchInt on integer discriminant" },
    ErrorExplanation { code: "E_BAD_TABLE_TYPE", phase: "mir/verify", kind: ExampleKind::Internal, summary: "`table<T>` or `columns<T>` references an unknown element type descriptor.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// TableReserve references missing TableTypeId", fixed: "// TableReserve references registered TableTypeId" },
    ErrorExplanation { code: "E_BAD_TARGET", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Invalid timeline query event index or target specification.", fix: "Pass a non-negative integer event index or valid target expression to the timeline query.", failing: "// slime timeline query --target event:abc", fixed: "// slime timeline query --target event:0" },
    ErrorExplanation { code: "E_BAD_VTABLE", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR vtable definition references an invalid drop function or dispatch method ID.", fix: "Internal compiler invariant violation; verify `VtableDef` method and `drop_fn` IDs.", failing: "// VtableDef points to out-of-range FuncId", fixed: "// VtableDef points to valid FuncId entries" },
    ErrorExplanation { code: "E_BAD_WORLD", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Module `@world` type ID does not exist in MIR.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug.", failing: "// world_struct points to missing StructId", fixed: "// world_struct points to valid @world StructId" },
    ErrorExplanation { code: "E_BLOCKING_IN_MAY_PARK", phase: "mir/suspension", kind: ExampleKind::Source, summary: "`@may_park` task function transitively invokes a worker-blocking OS operation.", fix: "Move blocking I/O or OS waits off cooperative task workers onto a dedicated blocking pool.", failing: "@may_park pub fn task(path: str) -> bool uses { Fs } { match Fs.exists(path) { Ok(v) => v, Err(_) => false } }", fixed: "@may_park pub fn task(ch: Chan<i32>) -> i32 { match ch.recv() { Some(v) => v, None => 0 } }" },
    ErrorExplanation { code: "E_BLOCKING_IN_REAL_TIME", phase: "mir/suspension", kind: ExampleKind::Source, summary: "`@real_time` function transitively invokes a worker-blocking operation.", fix: "Remove locks, sleeps, syscalls, and blocking waits from `@real_time` callbacks.", failing: "@real_time pub fn cb(path: str) -> bool uses { Fs } { match Fs.exists(path) { Ok(v) => v, Err(_) => false } }", fixed: "@real_time pub fn cb(x: f32) -> f32 { x * 0.5 }" },
    ErrorExplanation { code: "E_BORROW_ESCAPE", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Borrowed view or reference tried to escape its scope via return or storage.", fix: "Return an owned value, `@copy` value, or `Id<T>` handle instead of a borrowed slice/view.", failing: "fn f(s: String) -> &str { s }", fixed: "fn f(s: String) -> String { s }" },
    ErrorExplanation { code: "E_BUFFER_LAYOUT", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Invalid buffer/container element layout (e.g. non-`Copy` or zero-sized buffer element, or unsupported narrow width).", fix: "Use a non-zero `@copy` element type (8/16-bit narrowing applies only to `i32`/`u32`).", failing: "struct Empty {}\nfn f() -> table<Empty> { table.<Empty>.new() }", fixed: "@copy struct Row { v: i32 }\nfn f() -> table<Row> { table.<Row>.new() }" },
    ErrorExplanation { code: "E_CONTRACT_MISMATCH", phase: "mir/semantics", kind: ExampleKind::Internal, summary: "Declared semantic contract fact for a function is not established by MIR analysis.", fix: "Tighten the function implementation or update its declared contract fact to match MIR-proven behavior.", failing: "// declared pure/no_alloc fact contradicted by MIR", fixed: "// declared contract fact matches MIR-proven summary" },
    ErrorExplanation { code: "E_CONTRACT_TARGET", phase: "mir/semantics", kind: ExampleKind::Internal, summary: "Declared semantic contract names a function absent from the MIR module.", fix: "Match the contract target name to a real lowered function or remove the stale contract.", failing: "// semantic contract targets missing_fn", fixed: "// semantic contract targets existing MIR function" },
    ErrorExplanation { code: "E_CONTRACT_UNDERAPPROX", phase: "mir/semantics", kind: ExampleKind::Internal, summary: "Declared semantic contract omits a MIR-proven effect or resource fact.", fix: "Add the missing proven fact to the contract so summaries remain sound.", failing: "// contract omits MIR-proven capability/trap fact", fixed: "// contract lists all MIR-proven facts" },
    ErrorExplanation { code: "E_CONTRACT_VERSION", phase: "mir/semantics", kind: ExampleKind::Internal, summary: "Unsupported semantic contract schema version.", fix: "Emit contracts using the supported semantic summary version.", failing: "// semantic contract version 99", fixed: "// semantic contract uses supported version" },
    ErrorExplanation { code: "E_COPY_INVALID", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Type marked `Copy` in MIR contains a non-`Copy` field or handle.", fix: "Remove `@copy` from the owning struct/enum.", failing: "// MIR struct flagged is_copy with String field", fixed: "// MIR struct owning String has is_copy=false" },
    ErrorExplanation { code: "E_COPY_NON_COPY", phase: "mir/ownership", kind: ExampleKind::Internal, summary: "Attempted implicit copy of a move-only value.", fix: "Borrow with a read view, move explicitly with `take`, or mark the type `@copy` if all fields are `Copy`.", failing: "let a = Vec.new()\nlet b = a\nlet c = a", fixed: "let a = Vec.new()\nlet b = take a" },
    ErrorExplanation { code: "E_DIFF_UNSPECIFIED", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Candidate behavior diverged from the baseline on an output or state field not covered by the contract.", fix: "Add an explicit expectation for the changed field in the `.contract` file or revert the unintended behavior change.", failing: "// candidate alters field omitted from order.contract", fixed: "// contract explicitly expects the intended state/response transition" },
    ErrorExplanation { code: "E_DROPPED_REQUEST", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Replay or proof detected a recorded request missing its terminal outcome or dropped before commit/reply.", fix: "Ensure every accepted request completes with a committed, rolled-back, or explicitly aborted terminal event.", failing: "// RequestStart recorded with no matching ResponseSent or TxOutcome", fixed: "// every accepted request emits a terminal outcome event" },
    ErrorExplanation { code: "E_CANCELLED_COMMIT", phase: "replay/prove", kind: ExampleKind::Internal, summary: "The candidate committed a transaction after observing a client cancellation.", fix: "Roll back the transaction before sending the cancellation reply. Verify the ledger immediately and after the retry.", failing: "// commit a staged debit and return 499", fixed: "// roll back the debit, return 499 and charge only on a successful retry" },
    ErrorExplanation { code: "E_REQUEST_HEAP_BUDGET", phase: "replay/prove", kind: ExampleKind::Internal, summary: "A recorded HTTP request exceeded its Slime allocation or peak live byte limit.", fix: "Read the request ID and metric in the proof. Inspect slime_heap.requests for temporary copies and objects kept live across requests. Rerun the same retained test after the change.", failing: "// copy the headers on every reply", fixed: "// borrow the existing headers while encoding the reply" },
    ErrorExplanation { code: "E_REQUEST_HTTP_COPY_BUDGET", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Parsing a recorded HTTP request copied more bytes than max_request_http_copy_bytes permits.", fix: "Find the request ID in http_copies.requests. Check how often Http.parse_request copies its method, path, headers and body. Reuse parsed fields and rerun the retained test with the same limit.", failing: "// parse the full request again to read a second header", fixed: "// look up both headers on the same parsed request" },
    ErrorExplanation { code: "E_HANDLE_CLEANUP", phase: "replay/prove", kind: ExampleKind::Internal, summary: "A recorded resource lifetime violates the cleanup contract.", fix: "Inspect the handle ID and close or transfer it on every return path, including errors and cancellation.", failing: "// the handler returns with an outstanding database statement", fixed: "// finalize the statement before returning" },
    ErrorExplanation { code: "E_DURABLE_MISMATCH", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Candidate produced different durable database state than the expected contract (even if HTTP response matched).", fix: "Repair the durable write/idempotency logic so committed tables match the contract, not just the serialized response.", failing: "// retry A returns 201 matching receipt while charging 12000 instead of 7500", fixed: "// retry A replays original receipt and leaves ledger at 7500" },
    ErrorExplanation { code: "E_EVENT_OOB", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Timeline query requested an event index outside `0..events.len()`.", fix: "Use an event index smaller than the timeline's recorded event count.", failing: "// event index >= timeline.events.len()", fixed: "// event index < timeline.events.len()" },
    ErrorExplanation { code: "E_GPU_ABANDONED_GENERATION", phase: "gpu/resources", kind: ExampleKind::Internal, summary: "Readback, completion, or wait targets a cancelled submission or abandoned device generation.", fix: "Discard handles belonging to cancelled submissions or prior device epochs and resubmit on the live epoch.", failing: "// cancel submission then finish its ReadbackHandle", fixed: "// cancel readback or wait for a live submission fence before finish_readback" },
    ErrorExplanation { code: "E_GPU_BINDING_ALIAS", phase: "gpu/exclusivity", kind: ExampleKind::Internal, summary: "Aliased mutable storage binding or read-only/read-write mismatch within a single GPU dispatch.", fix: "Use disjoint SoA columns or separate dispatches so no `@storage(read_write)` binding overlaps another access, and match `@storage(read|read_write)`/`@uniform` access modes.", failing: "dispatch(mut cols, cols)", fixed: "dispatch(mut cols.project(pos), cols.project(vel))" },
    ErrorExplanation { code: "E_GPU_DATA_RACE", phase: "gpu/race_check", kind: ExampleKind::Internal, summary: "Compute kernel accesses shared workgroup memory or writable storage across lanes without a barrier, lane guard, or atomic operation.", fix: "Insert a workgroup barrier between cross-lane shared accesses, guard scalar summaries with `if li == 0`, index storage uniquely per global invocation, or use atomic operations.", failing: "tile[li] = inp[gi]\nout[gi] = tile[li ^ 1u32]", fixed: "tile[li] = inp[gi]\nGpu.workgroup_barrier()\nout[gi] = tile[li ^ 1u32]" },
    ErrorExplanation { code: "E_GPU_DEVICE_LOST", phase: "gpu/resources", kind: ExampleKind::Internal, summary: "Operation attempted against a lost GPU device epoch before recovery.", fix: "Call `recover_device()` to advance the device epoch and reallocate resources on the new epoch.", failing: "// submit or map buffer on a lost device epoch", fixed: "// recover_device() then allocate fresh buffers on the new epoch" },
    ErrorExplanation { code: "E_GPU_DIVERGENT_BARRIER", phase: "gpu/uniformity", kind: ExampleKind::Internal, summary: "Workgroup or storage barrier executed inside divergent (non-uniform) control flow.", fix: "Move `workgroup_barrier()` outside branches/loops whose condition or early `return`/`break`/`continue` depends on invocation IDs, storage/workgroup loads, or other non-uniform values.", failing: "if tid == 0u32 { workgroup_barrier() }", fixed: "workgroup_barrier()" },
    ErrorExplanation { code: "E_GPU_DIVERGENT_DERIVATIVE", phase: "gpu/uniformity", kind: ExampleKind::Internal, summary: "Derivative (`dpdx`, `dpdy`, `fwidth`) or implicit-LOD texture `sample` executed inside non-uniform fragment control flow.", fix: "Compute derivatives or sample in uniform control flow, or use explicit-LOD `sample_level` inside divergent branches/loops.", failing: "if uv.x > 0.5 { dpdx(uv.x) }", fixed: "let dx = dpdx(uv.x)\nif uv.x > 0.5 { dx }" },
    ErrorExplanation { code: "E_GPU_EFFECT", phase: "mir/gpu", kind: ExampleKind::Internal, summary: "`@gpu` function or helper requires a forbidden capability or `extern \"c\"` call.", fix: "Remove host effects and `extern \"c\"` calls from `@gpu` entry points and helpers.", failing: "@gpu(compute) @workgroup_size(1) fn k() uses { Fs } {}", fixed: "@gpu(compute) @workgroup_size(1) fn k() {}" },
    ErrorExplanation { code: "E_GPU_HOST_MAP", phase: "gpu/resources", kind: ExampleKind::Internal, summary: "Host buffer mapping conflicts with an overlapping mapping or GPU access.", fix: "Use disjoint byte spans, unmap before submitting GPU work, and write only through exclusive `Write` mappings.", failing: "// map_write span then dispatch overlapping write before unmap", fixed: "// write through map handle, unmap_buffer, then encode and submit" },
    ErrorExplanation { code: "E_GPU_ILLEGAL_OP", phase: "mir/gpu", kind: ExampleKind::Internal, summary: "Illegal host operation (such as `table<T>`/`columns<T>` allocation) inside `@gpu` code.", fix: "Bind column slices via `@storage(read|read_write)` parameters and pass row values into shaders.", failing: "@gpu(compute) @workgroup_size(1) fn k() { let t = table.<P>.new() }", fixed: "@gpu(compute) @workgroup_size(1) fn k(@storage(read) x: [f32]) {}" },
    ErrorExplanation { code: "E_GPU_ILLEGAL_TYPE", phase: "mir/gpu", kind: ExampleKind::Internal, summary: "`@gpu` parameter, local, or return uses a type outside the shader subset.", fix: "Use `bool`, `i32`, `u32`, `f32`, vectors, matrices, fixed arrays, or legal `@copy` structs.", failing: "@gpu(compute) @workgroup_size(1) fn k(s: String) {}", fixed: "@gpu(compute) @workgroup_size(1) fn k(@storage(read) x: [f32]) {}" },
    ErrorExplanation { code: "E_GPU_IN_FLIGHT", phase: "gpu/resources", kind: ExampleKind::Internal, summary: "CPU mutation, host read, or unordered cross-queue access conflicts with an in-flight GPU submission or pending encoder.", fix: "Wait for the blocking fence token to complete, order cross-queue submissions with `wait_fences`, or operate on a disjoint byte span.", failing: "// host_write immediately after submit before complete_fence", fixed: "// complete_fence(queue, fence) then host_write" },
    ErrorExplanation { code: "E_GPU_OOM", phase: "gpu/resources", kind: ExampleKind::Internal, summary: "Device buffer allocation exceeds the configured byte budget or generation/slot limit.", fix: "Release unused buffers, wait for retiring cancelled submissions to complete, or raise the device budget.", failing: "// allocate beyond budget while cancelled submissions remain unretired", fixed: "// retire completed fences and release unused buffers before allocating" },
    ErrorExplanation { code: "E_GPU_PRECISION_LOSS", phase: "gpu/exact", kind: ExampleKind::Internal, summary: "Inexact `@within(ulps)` floating-point value flowed into an exact (0 ULP) sink or narrower tolerance boundary.", fix: "Keep the computation in exact mode (default) or annotate the receiving function/output with a compatible `@within(ulps)` bound.", failing: "@within(4) fn fast(x: f32) -> f32 { sin(x) }\n// exact return calls fast(x)", fixed: "// either remove @within(4) or mark the caller @within(4)" },
    ErrorExplanation { code: "E_GPU_QUEUE_FAULT", phase: "gpu/backend", kind: ExampleKind::Internal, summary: "Native or browser GPU queue reported a command buffer or execution fault.", fix: "Inspect the driver error details, check bounds and buffer lifetimes, and recover the device epoch if required.", failing: "// command buffer terminated with driver execution fault", fixed: "// validate kernel bounds and resource lifetimes before submitting" },
    ErrorExplanation { code: "E_GPU_RECURSION", phase: "mir/gpu", kind: ExampleKind::Internal, summary: "Direct or mutual recursion inside `@gpu` call graph.", fix: "Replace recursion with a bounded loop.", failing: "@gpu(compute) @workgroup_size(1) fn k() { k() }", fixed: "@gpu(compute) @workgroup_size(1) fn k() { for i in 0..4 {} }" },
    ErrorExplanation { code: "E_GPU_SHADER_INVALID", phase: "gpu/reflection", kind: ExampleKind::Internal, summary: "Emitted shader binary or reflection table failed integrity or binding verification.", fix: "Regenerate shaders from validated `GpuModule` IR and verify entry points, bindings, and SPIR-V magic/bounds match the manifest.", failing: "// tampered SPIR-V header or mismatched manifest entry point", fixed: "// pass unmodified compiled bundle through validate_bundle_reflection" },
    ErrorExplanation { code: "E_GPU_STALE_HANDLE", phase: "gpu/resources", kind: ExampleKind::Internal, summary: "Buffer, encoder, submission, host map, or readback handle was released, consumed, or refers to an old generation.", fix: "Use only live handles matching the current buffer generation and do not double-release or reuse consumed handles.", failing: "// release buffer slot 0 then reuse old handle after slot reallocation", fixed: "// use only the new generation handle returned by allocate_buffer" },
    ErrorExplanation { code: "E_GPU_UNSUPPORTED", phase: "gpu/capabilities", kind: ExampleKind::Internal, summary: "Requested GPU backend or required hardware capability is unavailable on this device or host.", fix: "Select a supported adapter or request the feature as optional with an explicit portable fallback.", failing: "// require matrix_units or d3d12 on a device lacking it", fixed: "// inspect device.features or pass FeatureRequest { optional: ... }" },
    ErrorExplanation { code: "E_GPU_VALIDATION", phase: "gpu/validation", kind: ExampleKind::Gpu, summary: "Shader types, resources or stage interfaces violate GPU requirements.", fix: "Use `@copy` on GPU structs, assign compatible stage locations and keep each entry within its binding limits.", failing: "struct S { @builtin(position) p: vec4 } @gpu(vertex) pub fn v(@location(0) a: vec4) -> S { S { p: a } }", fixed: "@copy struct S { @builtin(position) p: vec4 } @gpu(vertex) pub fn v(@location(0) a: vec4) -> S { S { p: a } }" },
    ErrorExplanation { code: "E_GRAPH_ALIAS", phase: "mir/graph", kind: ExampleKind::Internal, summary: "Compute-graph node aliases a mutable buffer across conflicting operand versions or slots.", fix: "Separate mutable output buffers from aliased inputs or insert an explicit staging buffer.", failing: "// node reads buffer 0 v0 and mutates buffer 0 v1 simultaneously", fixed: "// node reads immutable input buffer 0 and writes disjoint output buffer 1" },
    ErrorExplanation { code: "E_GRAPH_CAPACITY", phase: "mir/graph", kind: ExampleKind::Internal, summary: "Compute-graph buffer byte size overflows `u64` or exceeds configured capacity.", fix: "Bound element counts and buffer byte sizes within `u64` and device limits.", failing: "// elements * elem_bytes overflows u64", fixed: "// bounded element count fits within u64 and device capacity" },
    ErrorExplanation { code: "E_GRAPH_CYCLE", phase: "mir/graph", kind: ExampleKind::Internal, summary: "Compute graph contains an intra-step dependency cycle without a `StepBoundary`.", fix: "Insert a `StepBoundary` between iterative step reads and writes.", failing: "// node in step 0 depends on later node in step 0", fixed: "// carry state across StepBoundary into step 1" },
    ErrorExplanation { code: "E_GRAPH_DEVICE", phase: "mir/graph", kind: ExampleKind::Internal, summary: "No eligible candidate device was supplied or matched the compute graph requirements.", fix: "Provide at least one compatible device profile supporting the graph's features and memory.", failing: "// select_device called with empty candidate list", fixed: "// pass eligible CPU/GPU device candidates" },
    ErrorExplanation { code: "E_GRAPH_EFFECT", phase: "mir/graph", kind: ExampleKind::Internal, summary: "Compute-graph node or transitive callback invokes a forbidden host capability.", fix: "Keep compute-graph kernels and callbacks pure and free of host I/O.", failing: "// compute node declares forbidden effect Fs", fixed: "// pure compute node with empty effect set" },
    ErrorExplanation { code: "E_GRAPH_LIFETIME", phase: "mir/graph", kind: ExampleKind::Internal, summary: "Compute-graph step boundary fails to advance strictly or transient buffer escapes its lifetime.", fix: "Ensure step boundaries strictly advance step indices and transient buffers stay within their owning step.", failing: "// StepBoundary from step 1 to step 1", fixed: "// StepBoundary from step 0 to step 1" },
    ErrorExplanation { code: "E_GRAPH_NUMERIC", phase: "mir/graph", kind: ExampleKind::Internal, summary: "Compute-graph node requires numeric features (such as native `f64`) missing on the target device.", fix: "Enable portable 64-bit emulation or select a device that supports the required numeric contract.", failing: "// node requires native f64 on device without float64", fixed: "// allow_emulated_64=true or target float64-capable device" },
    ErrorExplanation { code: "E_GRAPH_RACE", phase: "mir/graph", kind: ExampleKind::Internal, summary: "Unordered race between two compute-graph nodes accessing the same buffer in the same step.", fix: "Add explicit dependency ordering or split writes onto disjoint buffers/columns.", failing: "// concurrent unsequenced writes to buffer 0 in step 0", fixed: "// order nodes explicitly or write disjoint buffers" },
    ErrorExplanation { code: "E_GRAPH_SHAPE", phase: "mir/graph", kind: ExampleKind::Internal, summary: "Compute-graph shape mismatch or invalid positive tile dimension.", fix: "Align operand shapes and specify strictly positive tile dimensions.", failing: "// tiled buffer with tile_x=0", fixed: "// tiled buffer with positive tile_x and tile_y" },
    ErrorExplanation { code: "E_GRAPH_VERSION", phase: "lower/graph", kind: ExampleKind::Internal, summary: "Unsupported compute-graph schema version or missing pipeline composer function.", fix: "Match the compute graph version and verify the named pipeline composer function exists.", failing: "// missing pipeline composer fn or unknown graph version", fixed: "// valid composer fn and supported compute graph version" },
    ErrorExplanation { code: "E_HANDLE_BUDGET", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Recorded run exceeded the configured open-handle budget.", fix: "Close capability handles promptly and avoid leaking handles across requests.", failing: "// handle_opens exceeded bundle budget", fixed: "// close handles before request completion" },
    ErrorExplanation { code: "E_HIDDEN_INIT_IN_REAL_TIME", phase: "mir/suspension", kind: ExampleKind::Internal, summary: "`@real_time` function reads or writes a mutable global / hidden lazy initializer.", fix: "Pass pre-initialized state explicitly into `@real_time` functions.", failing: "@real_time fn cb() { mutable_global += 1 }", fixed: "@real_time fn cb(mut state: State) { state.x += 1 }" },
    ErrorExplanation { code: "E_INCONCLUSIVE_AMBIGUOUS_IDENTITY", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Recorded trace contains ambiguous event/request identities, so proof cannot correlate causality.", fix: "Assign unique monotonic event/request IDs during recording.", failing: "// duplicate request IDs in trace", fixed: "// unique monotonic request IDs across trace" },
    ErrorExplanation { code: "E_INCONCLUSIVE_BROKEN_CAUSAL_EDGE", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Recorded trace references a missing or invalid causal parent event.", fix: "Record complete parent/child causal edges without dropping intermediate events.", failing: "// causal edge points to absent event ID", fixed: "// every causal edge resolves to a recorded event" },
    ErrorExplanation { code: "E_INCONCLUSIVE_CORRUPT", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Replay trace failed integrity/checksum or structural validation.", fix: "Re-capture the trace cleanly without modifying archive bytes.", failing: "// corrupted trace checksum or framing", fixed: "// intact trace passing integrity checks" },
    ErrorExplanation { code: "E_INCONCLUSIVE_CORRUPT_ARCHIVE", phase: "live/proof", kind: ExampleKind::Internal, summary: "Live proof could not encode or decode the recording archive.", fix: "Check archive format and completeness before rerunning proof.", failing: "// archive encode/decode failed", fixed: "// valid SLMRUN archive" },
    ErrorExplanation { code: "E_INCONCLUSIVE_CORRUPT_CASE", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Portable replay case bundle failed decoding or validation.", fix: "Regenerate the portable case bundle and verify its digest.", failing: "// malformed portable case bundle", fixed: "// valid portable case bundle" },
    ErrorExplanation { code: "E_INCONCLUSIVE_EMPTY_ARCHIVE", phase: "live/proof", kind: ExampleKind::Internal, summary: "Recording archive contains zero requests, so no proof conclusion can be drawn.", fix: "Capture at least one complete request before running proof.", failing: "// archive with 0 recorded requests", fixed: "// archive containing >= 1 complete request" },
    ErrorExplanation { code: "E_INCONCLUSIVE_FIDELITY_DOWNGRADE", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Trace fidelity is weaker than required for an exact replay proof (e.g. fast-math or foreign taint).", fix: "Re-record under strict deterministic settings without unrecorded foreign mutations.", failing: "// Exact proof requested on BoundaryTainted trace", fixed: "// Exact proof run on Exact trace" },
    ErrorExplanation { code: "E_INCONCLUSIVE_INCOMPATIBLE_VERSION", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Trace or archive schema version is incompatible with this verifier.", fix: "Use matching recorder and verifier versions or migrate the archive.", failing: "// trace schema version mismatch", fixed: "// matching archive schema version" },
    ErrorExplanation { code: "E_INCONCLUSIVE_MISSING_INPUT", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Offline replay or proof lacked required recorded input, prestate, or compilable candidate.", fix: "Re-record with the missing input or supply `--candidate <pkg>` and complete prestate; never fall back to live I/O.", failing: "// SLMRUN02 missing request body field `qty`", fixed: "// SLMRUN02 captures full sanitized request inputs and prestate" },
    ErrorExplanation { code: "E_INCONCLUSIVE_MISSING_OBSERVATION", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Trace lacks a required observation needed to verify the contract.", fix: "Enable full observation recording for the affected effect or state.", failing: "// required observation missing from trace", fixed: "// trace records complete observations" },
    ErrorExplanation { code: "E_INCONCLUSIVE_MISSING_REPLY", phase: "live/proof", kind: ExampleKind::Internal, summary: "Recorded request in a live proof archive has no matching reply.", fix: "Capture the full request-reply lifecycle before running proof.", failing: "// request ID missing reply event", fixed: "// every recorded request includes its reply" },
    ErrorExplanation { code: "E_INCONCLUSIVE_OMITTED_DATA", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Trace explicitly omitted payload data required by the proof.", fix: "Disable payload omission for the fixture trace used in verification.", failing: "// trace marks required payload omitted", fixed: "// trace retains required non-secret payload" },
    ErrorExplanation { code: "E_INCONCLUSIVE_REDACTION_GAP", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Offline replay or proof could not evaluate a required value because it was redacted by policy or `Secret<T>`.", fix: "Use a non-secret test fixture or verify the redacted path via an explicit contract invariant without exposing secrets.", failing: "// proof compares a field marked `<REDACTED>` in SLMRUN02", fixed: "// fixture uses synthetic non-secret inputs for proof verification" },
    ErrorExplanation { code: "E_INCONCLUSIVE_SAMPLED_ONLY", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Trace was collected in sampled mode, which cannot establish deterministic proof completeness.", fix: "Re-record the reproducer with full non-sampled recording enabled.", failing: "// sampled trace passed to exact proof", fixed: "// full un-sampled trace passed to proof" },
    ErrorExplanation { code: "E_INCONCLUSIVE_SCHEDULE_GAP", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Offline replay or proof lacked a recorded deterministic schedule needed to reproduce concurrent interleavings.", fix: "Capture the run with schedule recording enabled or reproduce under a single deterministic VM order.", failing: "// concurrent trace omits task interleaving order", fixed: "// recorded schedule captures every handoff deterministically" },
    ErrorExplanation { code: "E_INCONCLUSIVE_TRUNCATED", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Recording was truncated, hit a ring/byte limit, or contained a `RecordGap`, so replay cannot prove completeness.", fix: "Increase the recorder budget or narrow the failing reproducer so zero events are dropped.", failing: "// SLMRUN02 header has complete=false or dropped_events > 0", fixed: "// complete SLMRUN02 capture with dropped_events=0" },
    ErrorExplanation { code: "E_INCONCLUSIVE_UNKNOWN_SCHEMA", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Proof contract or archive references an unknown/mismatched schema identity or missing `.contract` file.", fix: "Pass a readable `.contract` matching the archive's `schema_id` and `schema_version`.", failing: "// contract schema_id=\"unknown_v99\" != archive \"service_orders_v1\"", fixed: "// contract schema_id and schema_version match the archive" },
    ErrorExplanation { code: "E_INCONCLUSIVE_UNSUPPORTED_EFFECT", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Trace involved an external effect or provider not supported by offline deterministic replay.", fix: "Record supported providers (`Db`, `Clock`, `Fs`, `Net`) or stub the unsupported foreign effect behind a replayable boundary.", failing: "// proof encounters unrecorded ambient FFI side effect", fixed: "// side effect routed through a recorded Slime capability" },
    ErrorExplanation { code: "E_INDIRECT_IN_MAY_PARK", phase: "mir/suspension", kind: ExampleKind::Internal, summary: "`@may_park` function reaches an unverified indirect/closure call that might block a worker.", fix: "Call annotated functions directly so suspension checking can prove non-blocking execution.", failing: "@may_park fn f(cb: fn()) { cb() }", fixed: "@may_park fn f() { known_may_park_fn() }" },
    ErrorExplanation { code: "E_INDIRECT_IN_NO_ALLOC", phase: "mir/no_alloc", kind: ExampleKind::Internal, summary: "`@no_alloc` function reaches an indirect/closure call that cannot be proved allocation-free.", fix: "Call concrete `@no_alloc` functions directly or inline the helper.", failing: "@no_alloc fn f(cb: fn() -> i32) -> i32 { cb() }", fixed: "@no_alloc fn h() -> i32 { 1 }\n@no_alloc fn f() -> i32 { h() }" },
    ErrorExplanation { code: "E_INDIRECT_IN_REAL_TIME", phase: "mir/suspension", kind: ExampleKind::Internal, summary: "`@real_time` function reaches an unverified indirect/closure call.", fix: "Call concrete `@real_time` functions directly so suspension and allocation checks stay closed.", failing: "@real_time fn f(cb: fn()) { cb() }", fixed: "@real_time fn f() { direct_rt_helper() }" },
    ErrorExplanation { code: "E_JIT_SHARED_LIBRARY", phase: "mir/jit", kind: ExampleKind::Internal, summary: "Cranelift JIT cannot resolve an `extern \"c\"` symbol without a loaded shared library path.", fix: "Declare `links = [...]` with an available dynamic library or execute via `--backend native`.", failing: "extern \"c\" fn foo(); // no shared library loaded in JIT", fixed: "// provide links = [...] library or run via --backend native" },
    ErrorExplanation { code: "E_LAYOUT_INVALID", phase: "mir/layout", kind: ExampleKind::Internal, summary: "Invalid layout descriptor (e.g. non-positive tile dimensions on a tiled layout).", fix: "Provide positive alignment, stride, and tile dimensions matching element sizes.", failing: "// tiled layout with tile_x=0", fixed: "// tiled layout with positive tile_x and tile_y" },
    ErrorExplanation { code: "E_LAYOUT_LOST_UPDATE", phase: "mir/layout", kind: ExampleKind::Internal, summary: "Dirty-column tracking mask length disagrees with the table/columns field count.", fix: "Ensure dirty-column masks match the exact number of fields on the type.", failing: "// dirty_mask.len() != field_count", fixed: "// dirty_mask.len() == field_count" },
    ErrorExplanation { code: "E_LAYOUT_OBSERVABLE", phase: "mir/layout", kind: ExampleKind::Internal, summary: "Private representation change was rejected because it alters observable address, ABI, ordering, or identity.", fix: "Preserve observable layout/order guarantees or change the representation explicitly through an ABI break.", failing: "// private layout rewrite changes observable ABI or field order", fixed: "// representation rewrite preserves observable invariants" },
    ErrorExplanation { code: "E_LAYOUT_PADDING_DIFF", phase: "mir/layout", kind: ExampleKind::Internal, summary: "External layout changed footprint, alignment, or padding bytes relative to its baseline contract.", fix: "Restore matching field layout/alignment or bump the ABI version intentionally.", failing: "// external struct size/align/padding drifted", fixed: "// external struct preserves size, align, and padding" },
    ErrorExplanation { code: "E_LAYOUT_STALE_ID", phase: "mir/layout", kind: ExampleKind::Internal, summary: "Layout handle refers to a different table ID than expected.", fix: "Use handles belonging to the matching table descriptor.", failing: "// handle table_id != expected table_id", fixed: "// handle matches target table_id" },
    ErrorExplanation { code: "E_LAYOUT_UNUSED_UPLOAD", phase: "mir/layout", kind: ExampleKind::Internal, summary: "Cold unused field is scheduled for steady-state GPU buffer upload.", fix: "Project only hot columns used by the GPU pass to eliminate wasted bandwidth.", failing: "// unused field uploaded every frame", fixed: "// exclude unused cold field from GPU upload set" },
    ErrorExplanation { code: "E_LEAKED_HANDLE", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Recording or proof detected an open capability handle (`DbConn`, `Tx`, `File`, `TcpStream`) not closed before exit.", fix: "Close or finalize every acquired handle on all exit and error paths.", failing: "// HandleOpen recorded with no matching HandleClose", fixed: "// every HandleOpen is paired with HandleClose before return" },
    ErrorExplanation { code: "E_LINEAR_COPY", phase: "check/linear", kind: ExampleKind::Source, summary: "`@linear` resource type was implicitly copied or marked `@copy`.", fix: "Pass `@linear` handles by read/mut view or consume them explicitly with `take` instead of copying.", failing: "@linear @copy struct Token { id: i32 }", fixed: "@linear struct Token { id: i32 }" },
    ErrorExplanation { code: "E_LINEAR_UNCONSUMED", phase: "check/linear", kind: ExampleKind::Source, summary: "`@linear` resource handle was dropped or overwritten without being consumed on every path.", fix: "Consume the handle via a `take self` method (or destructure it) on every exit path, including early `?`/`return`/`break`.", failing: "@linear struct Token { id: i32 }\nfn f() { let t = Token { id: 1 } }", fixed: "@linear struct Token { id: i32 }\nfn drop_tok(take t: Token) { let Token { id } = t }\nfn f() { let t = Token { id: 1 }\n drop_tok(take t) }" },
    ErrorExplanation { code: "E_MISSING_CAPABILITY", phase: "mir/verify", kind: ExampleKind::Source, summary: "The compiled caller lacks a capability required by its callee. The checker reports this earlier as E0315 at a public source boundary.", fix: "Add the missing capability to `uses { ... }` or satisfy it inside `with { ... } { ... }`.", failing: "fn io() uses { Clock } {}\npub fn f() { io() }", fixed: "fn io() uses { Clock } {}\npub fn f() uses { Clock } { io() }" },
    ErrorExplanation { code: "E_MOVE_OUT_OF_BORROW", phase: "mir/ownership", kind: ExampleKind::Internal, summary: "Attempted to move an owned value out of a borrowed parameter or view.", fix: "Read by view or accept `take`. For mutable storage use `swap(mut a, mut b)` or `replace(mut a, take b)`.", failing: "fn take_s(take s: String) {}\nfn f(s: String) { take_s(take s) }", fixed: "fn take_s(take s: String) {}\nfn f(take s: String) { take_s(take s) }" },
    ErrorExplanation { code: "E_MOVE_OUT_OF_DROP", phase: "mir/cleanup", kind: ExampleKind::Internal, summary: "Attempted to move a field or value out of a type implementing `Drop`.", fix: "Borrow the field or consume the whole value cleanly via its destructor / explicit replacement.", failing: "// move field out of Drop-bearing struct", fixed: "// borrow field or replace/consume entire value" },
    ErrorExplanation { code: "E_MUTABILITY", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Attempted write to an immutable MIR place or binding.", fix: "Declare the binding `let mut` and pass `mut` where exclusive access is required.", failing: "fn f() { let x = 1\n x = 2 }", fixed: "fn f() { let mut x = 1\n x = 2 }" },
    ErrorExplanation { code: "E_PARK_IN_REAL_TIME", phase: "mir/suspension", kind: ExampleKind::Internal, summary: "`@real_time` function transitively invokes a parking/yielding task operation.", fix: "Move channel waits, sleeps, and cooperative yields outside `@real_time` callbacks.", failing: "@real_time fn cb() { chan.recv() }", fixed: "@real_time fn cb() { let _ = chan.try_recv() }" },
    ErrorExplanation { code: "E_RECURSION_IN_REAL_TIME", phase: "mir/suspension", kind: ExampleKind::Internal, summary: "`@real_time` function reaches an unbounded recursion cycle.", fix: "Replace recursion with a bounded loop so stack usage remains statically finite.", failing: "@real_time fn cb(n: i32) { cb(n - 1) }", fixed: "@real_time fn cb(n: i32) { for i in 0..n {} }" },
    ErrorExplanation { code: "E_REFUSED_CONTRACT_MUTATION", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Refused attempt to overwrite or mutate read-only expected contract or evidence files.", fix: "Emit regression tests to a separate writable path outside protected contracts and archives.", failing: "// slime prove ... --emit-test order.contract", fixed: "// slime prove ... --emit-test tests/retry.slime" },
    ErrorExplanation { code: "E_REFUSED_LIVE_GRANT", phase: "mcp/security", kind: ExampleKind::Internal, summary: "MCP server refused a request attempting to self-grant live OS/FS/network capabilities during offline replay or proof.", fix: "Remove live-grant flags and provide recorded offline evidence instead.", failing: "// slime_prove { \"grant_live\": true }", fixed: "// slime_prove { \"path\": \"retry.slimerun\", \"candidate\": \"shop\" }" },
    ErrorExplanation { code: "E_RELEASE_DEV_CAP", phase: "mir/release", kind: ExampleKind::Internal, summary: "Release build (`--release`) reaches a dev-only `Replay.*` or `__test_*` function.", fix: "Keep replay and tests out of release entry points.", failing: "// release entry calls Replay.tick()", fixed: "// Replay calls live only in tests or dev mode" },
    ErrorExplanation { code: "E_REPLAY_CANDIDATE_ERROR", phase: "live/proof", kind: ExampleKind::Internal, summary: "Candidate failed to execute or returned an error during live proof replay.", fix: "Inspect the returned replay error detail and repair the candidate before rerunning proof.", failing: "// live replay candidate returned Err", fixed: "// candidate completes recorded replay cleanly" },
    ErrorExplanation { code: "E_REPLAY_CANDIDATE_PANIC", phase: "live/proof", kind: ExampleKind::Internal, summary: "Candidate panicked during live proof replay.", fix: "Eliminate the panic/trap on the recorded input path and rerun proof.", failing: "// live replay candidate panicked", fixed: "// candidate handles recorded input without panicking" },
    ErrorExplanation { code: "E_RESPONSE_MISMATCH", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Candidate returned a different HTTP status or response payload than the contract expected.", fix: "Align response serialization and status codes with the expected contract for the request.", failing: "// expected 201 receipt on retry A, candidate returned 409", fixed: "// candidate replays stored 201 receipt for idempotent retry A" },
    ErrorExplanation { code: "E_RPC2_CANCELLED", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 call was cancelled before completing.", fix: "Handle cancellation cleanly and avoid retrying non-idempotent side effects blindly.", failing: "// RPC v2 request cancelled", fixed: "// handle cancellation or retry idempotent call with same key" },
    ErrorExplanation { code: "E_RPC2_CORRUPT_FRAME", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "Malformed or checksum-invalid RPC v2 frame.", fix: "Validate frame framing and length bounds before decoding.", failing: "// truncated or corrupt RPC v2 frame", fixed: "// valid framed RPC v2 message" },
    ErrorExplanation { code: "E_RPC2_DEADLINE_EXCEEDED", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 call exceeded its monotonic deadline.", fix: "Check server latency, raise the explicit deadline if appropriate, or fall back cleanly.", failing: "// RPC v2 call timed out past deadline", fixed: "// RPC v2 completes within configured deadline" },
    ErrorExplanation { code: "E_RPC2_IDEMPOTENCY_CONFLICT", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 idempotency key was reused with a different request payload.", fix: "Use a fresh idempotency key for distinct operations and reuse keys only for exact retries.", failing: "// same idempotency key with altered payload", fixed: "// distinct key per logical request" },
    ErrorExplanation { code: "E_RPC2_IDEMPOTENCY_EXPIRED", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 idempotency key fell outside the server's retention window.", fix: "Reconcile state before re-issuing expired mutating operations.", failing: "// retry after idempotency window expiry", fixed: "// retry within window or query authoritative state" },
    ErrorExplanation { code: "E_RPC2_INCONSISTENT_TRACE", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 replay trace violated protocol ordering or causality invariants.", fix: "Re-record the full RPC v2 exchange without dropped or reordered frames.", failing: "// reply precedes matching request in trace", fixed: "// consistent request-before-reply RPC v2 trace" },
    ErrorExplanation { code: "E_RPC2_LINK_LOST", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "Underlying RPC v2 transport connection closed or failed.", fix: "Reconnect and retry only safe/idempotent requests with explicit backoff.", failing: "// TCP/TLS link closed mid-call", fixed: "// reconnect with bounded retry for idempotent RPC" },
    ErrorExplanation { code: "E_RPC2_NON_IDEMPOTENT_RETRY_REFUSED", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "Client refused to retry a non-idempotent RPC v2 method automatically.", fix: "Attach an idempotency key or make the method idempotent before enabling retries.", failing: "// automatic retry of non-idempotent RPC", fixed: "// attach idempotency key or return error to caller" },
    ErrorExplanation { code: "E_RPC2_OVERLOADED", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 peer signalled overload / backpressure.", fix: "Shed load or retry after explicit backoff honoring peer limits.", failing: "// RPC v2 peer queue full", fixed: "// back off or bound client concurrency" },
    ErrorExplanation { code: "E_RPC2_OWNERSHIP_FENCED", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 mutating request was rejected because the sender's lease/fence token is stale.", fix: "Refresh ownership lease/epoch before retrying fenced mutations.", failing: "// stale fence token on write RPC", fixed: "// send current active lease fence token" },
    ErrorExplanation { code: "E_RPC2_PROTOCOL", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 peer violated protocol state machine or header rules.", fix: "Verify both endpoints implement the same RPC v2 handshake and state transitions.", failing: "// unexpected RPC v2 message kind", fixed: "// conformant RPC v2 sequence" },
    ErrorExplanation { code: "E_RPC2_RETRY_EXHAUSTED", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 call exhausted its configured retry budget.", fix: "Inspect root-cause transport/overload errors or adjust bounded retry policy.", failing: "// all retry attempts failed", fixed: "// resolve peer fault within retry budget" },
    ErrorExplanation { code: "E_RPC2_SCHEMA_INCOMPATIBLE", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 client and server negotiated incompatible interface schemas.", fix: "Deploy compatible schema versions or negotiate a shared minor revision.", failing: "// incompatible schema digests on RPC v2 handshake", fixed: "// compatible schema digests negotiated" },
    ErrorExplanation { code: "E_RPC2_UNKNOWN_METHOD", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 server received an unregistered method name.", fix: "Verify method name matches the negotiated RPC v2 interface.", failing: "// unknown RPC v2 method", fixed: "// registered RPC v2 method" },
    ErrorExplanation { code: "E_RPC2_UNKNOWN_REQUIRED_FEATURE", phase: "net/rpc2", kind: ExampleKind::Internal, summary: "RPC v2 handshake requested a required feature flag unsupported by the peer.", fix: "Negotiate optional features or upgrade the peer to support the required flag.", failing: "// peer lacks required feature bit", fixed: "// peer supports required feature set" },
    ErrorExplanation { code: "E_RPC_BAD_FRAME", phase: "net/rpc", kind: ExampleKind::Internal, summary: "Malformed `SRPC` binary/JSON RPC envelope or invalid frame header.", fix: "Verify frame magic, payload length cap, method token syntax, and matching `request_id` correlation.", failing: "// truncated SRPC frame or CRLF in method name", fixed: "// valid SRPC envelope with matching request_id" },
    ErrorExplanation { code: "E_RPC_IFACE_MISMATCH", phase: "net/rpc", kind: ExampleKind::Internal, summary: "Client and server `.slime.iface.json` SHA-256 digests disagree during RPC handshake.", fix: "Rebuild and deploy matching client/server capability interfaces before dispatching RPC calls.", failing: "// client iface digest != server iface digest", fixed: "// client and server share identical iface SHA-256" },
    ErrorExplanation { code: "E_RPC_OVERLOADED", phase: "net/rpc", kind: ExampleKind::Internal, summary: "RPC connection pool or backpressure queue reached its configured capacity.", fix: "Retry with bounded exponential backoff or raise pool/queue limits safely.", failing: "// concurrent RPC calls exceed max_inflight", fixed: "// backpressure retry or higher bounded capacity" },
    ErrorExplanation { code: "E_RPC_UNAUTHORIZED", phase: "net/rpc", kind: ExampleKind::Internal, summary: "RPC request lacked valid authentication or authorization for the target capability.", fix: "Attach a valid capability token/credential before invoking the remote endpoint.", failing: "// unauthenticated RPC call to Shop.buy", fixed: "// authenticated RPC call with valid session token" },
    ErrorExplanation { code: "E_RPC_UNKNOWN_METHOD", phase: "net/rpc", kind: ExampleKind::Internal, summary: "RPC envelope requested a method not exported by the bound capability interface.", fix: "Check the capability method spelling against `.slime.iface.json`.", failing: "// RPC method \"Shop.fly\" not in Shop interface", fixed: "// RPC method \"Shop.buy\" declared on Shop" },
    ErrorExplanation { code: "E_SLMEID01", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Failed to adapt an `SLMEID01` trace into the unified timeline format.", fix: "Ensure the `SLMEID01` trace passes validation before importing.", failing: "// malformed SLMEID01 trace", fixed: "// valid SLMEID01 trace" },
    ErrorExplanation { code: "E_SLMOFF01", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Failed to adapt an `SLMOFF01` offline effect bundle into the unified timeline format.", fix: "Ensure the `SLMOFF01` bundle passes validation before importing.", failing: "// malformed SLMOFF01 bundle", fixed: "// valid SLMOFF01 bundle" },
    ErrorExplanation { code: "E_SLMRUN02", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Failed to adapt an `SLMRUN02` archive into the unified timeline format.", fix: "Ensure every `SLMRUN02` table entry carries required fields such as `name`.", failing: "// SLMRUN02 table entry missing name", fixed: "// valid SLMRUN02 archive" },
    ErrorExplanation { code: "E_TABLE_OP", phase: "mir/verify", kind: ExampleKind::Internal, summary: "Invalid `table<T>` or `columns<T>` operation in MIR.", fix: "Verify receiver is the matching `table<T>` or `columns<T>` instance and check projection field names.", failing: "// TableRemove on non-table local", fixed: "// TableRemove on table<T> local" },
    ErrorExplanation { code: "E_TAMPER_DETECTED", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Read-only archive, contract, or fixture digest changed during proof verification.", fix: "Restore the unmodified baseline/fixture files and re-run `slime prove`.", failing: "// fixture SHA-256 differs from contract readonly_digests", fixed: "// fixture and contract digests match before and after proof" },
    ErrorExplanation { code: "E_TEST_FAILED", phase: "test/plan", kind: ExampleKind::Internal, summary: "One or more tests failed during `slime test --plan --json`.", fix: "Inspect failing test diagnostics in the JSON report or re-run the failing test directly.", failing: "// slime test --plan --json exits 1 when failed > 0", fixed: "// all planned tests pass (error_code: \"OK\", exit_code: 0)" },
    ErrorExplanation { code: "E_TIMELINE_FLOW", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Timeline flow edge references out-of-range or self-looping event indices.", fix: "Keep `from_event` and `to_event` distinct and within `0..events.len()`.", failing: "// flow edge from_event == to_event", fixed: "// distinct in-bounds event indices" },
    ErrorExplanation { code: "E_TIMELINE_FORMAT", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Timeline file does not declare the expected `SLMTIM01` format tag.", fix: "Encode timelines with format tag `SLMTIM01`.", failing: "// format != \"SLMTIM01\"", fixed: "// format == \"SLMTIM01\"" },
    ErrorExplanation { code: "E_TIMELINE_HEX", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Hex-encoded byte field in a timeline payload has odd length or invalid hex digit.", fix: "Emit lowercase even-length hexadecimal bytes.", failing: "// odd-length hex string in timeline JSON", fixed: "// even-length valid hex string" },
    ErrorExplanation { code: "E_TIMELINE_JSON", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Timeline payload is not valid JSON.", fix: "Pass well-formed JSON encoded by the timeline writer.", failing: "// truncated timeline JSON", fixed: "// valid SLMTIM01 JSON" },
    ErrorExplanation { code: "E_TIMELINE_LIMIT", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Timeline memory length or collection size exceeded decoder safety limits.", fix: "Trim or paginate oversized timeline captures below `MAX_DECODE_MEM_BYTES`.", failing: "// mem_len > MAX_DECODE_MEM_BYTES", fixed: "// mem_len <= MAX_DECODE_MEM_BYTES" },
    ErrorExplanation { code: "E_TIMELINE_VERSION", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Unsupported `SLMTIM01` timeline `schema_version`.", fix: "Use the supported timeline schema version.", failing: "// unsupported timeline schema_version", fixed: "// supported timeline schema_version" },
    ErrorExplanation { code: "E_TX_ATOMICITY", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Database transaction violated atomicity by leaving partial/orphan writes after failure or rollback.", fix: "Keep related receipt, inventory, and ledger updates inside a single transaction and roll back on error.", failing: "// split transaction writes order row before failing on request receipt", fixed: "// single begin_tx..commit wraps receipt, inventory, and ledger writes" },
    ErrorExplanation { code: "E_TYPE_MISMATCH", phase: "mir/verify", kind: ExampleKind::Internal, summary: "MIR operand or destination type does not match instruction signature.", fix: "Internal compiler invariant violation (or mismatched lowered generic); report a minimal reproducer.", failing: "// Assign i32 rvalue to bool local", fixed: "// Assign matching type to local" },
    ErrorExplanation { code: "E_USE_AFTER_MOVE", phase: "mir/ownership", kind: ExampleKind::Internal, summary: "Value was moved earlier and used again.", fix: "Borrow the value instead of moving it, or move it only at its last use.", failing: "fn drop_s(take s: String) {}\nfn f(take s: String) -> String { drop_s(take s)\n s }", fixed: "fn peek_s(s: String) {}\nfn f(take s: String) -> String { peek_s(s)\n s }" },
    ErrorExplanation { code: "E_USE_UNINIT", phase: "mir/ownership", kind: ExampleKind::Internal, summary: "Local binding read before initialization on at least one control-flow path.", fix: "Initialize the binding on every branch before reading it.", failing: "// branch skips assigning local before return", fixed: "// every branch assigns local before return" },
    ErrorExplanation { code: "E_VALIDATION_BYPASS", phase: "replay/prove", kind: ExampleKind::Internal, summary: "Candidate accepted or mutated state for an invalid request that the contract requires rejecting.", fix: "Restore input validation before mutating durable state or emitting success replies.", failing: "// negative qty or malformed JSON bypasses check and writes ledger", fixed: "// validation rejects invalid input with 400/422 before begin_tx" },
    ErrorExplanation { code: "E_WASM_JSON", phase: "debug/timeline", kind: ExampleKind::Internal, summary: "Failed to parse WebAssembly trace JSON while building a unified timeline.", fix: "Pass valid JSON emitted by the Wasm trace runner.", failing: "// malformed Wasm trace JSON", fixed: "// valid Wasm trace JSON" },
    ErrorExplanation { code: "E_WORLD_INVALID", phase: "mir/verify", kind: ExampleKind::Internal, summary: "`@world` struct violates closed serializable world rules.", fix: "Ensure all reachable fields are `@copy`, owned containers, `table<T>`, `columns<T>`, or `Id<T>` with no pointers/views.", failing: "@world struct W { raw: fn() -> i32 }", fixed: "@world struct W { tick: i32 }" },
    ErrorExplanation { code: "E_WRONG_TABLE_HANDLE", phase: "mir/verify", kind: ExampleKind::Internal, summary: "`Id<T>` handle used with a table of a different element type.", fix: "Use an `Id<T>` belonging to the exact same `table<T>` type.", failing: "ta.get(id_from_tb)", fixed: "ta.get(id_from_ta)" },
];


/// Structured offline documentation entry for a language or standard-library topic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopicEntry {
    /// Canonical lowercase topic name.
    pub name: &'static str,
    /// Alternate lookup names accepted by `find_topic_explanation`.
    pub aliases: &'static [&'static str],
    /// One-line summary.
    pub summary: &'static str,
    /// Full offline guide body.
    pub body: &'static str,
}

/// Looks up a language or stdlib topic case-insensitively (normalizing `-` to `_` and `/` to `.`).
pub fn find_topic_explanation(query: &str) -> Option<&'static TopicEntry> {
    let normalized = query.trim().to_ascii_lowercase().replace('-', "_").replace('/', ".");
    TOPICS
        .iter()
        .find(|t| t.name == normalized || t.aliases.iter().any(|a| *a == normalized))
}

/// Renders one documentation topic in canonical schema-v1 JSON.
pub fn render_topic_explanation_json(t: &TopicEntry) -> String {
    let mut out = String::from(r#"{"schema_version":1,"kind":"topic","topic":"#);
    write_json_str(&mut out, t.name);
    out.push_str(r#","aliases":["#);
    for (i, a) in t.aliases.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_json_str(&mut out, a);
    }
    out.push_str(r#"],"summary":"#);
    write_json_str(&mut out, t.summary);
    out.push_str(r#","body":"#);
    write_json_str(&mut out, t.body);
    out.push('}');
    out
}

/// Renders both error codes and documentation topics in canonical schema-v1 JSON.
pub fn render_explain_list_json() -> String {
    let mut out = String::from(r#"{"schema_version":1,"errors":["#);
    for (i, e) in ERROR_CATALOG.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(r#"{"code":"#);
        write_json_str(&mut out, e.code);
        out.push_str(r#","phase":"#);
        write_json_str(&mut out, e.phase);
        out.push_str(r#","summary":"#);
        write_json_str(&mut out, e.summary);
        out.push('}');
    }
    out.push_str(r#"],"topics":["#);
    for (i, t) in TOPICS.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(r#"{"topic":"#);
        write_json_str(&mut out, t.name);
        out.push_str(r#","aliases":["#);
        for (j, a) in t.aliases.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            write_json_str(&mut out, a);
        }
        out.push_str(r#"],"summary":"#);
        write_json_str(&mut out, t.summary);
        out.push('}');
    }
    out.push_str("]}");
    out
}

/// Shared offline documentation topics for `slime explain` and the browser engine.
pub const TOPICS: &[TopicEntry] = &[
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
