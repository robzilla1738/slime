# E09 repair log (mechanical baseline -> final working package)

The mechanical baseline is `baseline/mech/` (250 produced source functions,
plus 55 macro-generated functions in Rust that the translator cannot emit).
The final working package is `translated/slime/src/` (`diag`, `token`, `ast`,
`fmt_spec`, `lexer`, `lib`). The remaining four mechanical modules
(`parser`, `format`, `incremental`, `relocate`) are kept in
`translated/unported/` and were not repaired to a compiling state.

## Function edits (19 of 47 production functions present)

Every edited production function is byte-different from its mechanical
function text; `tools/measure.py` computes the list. Categories use the fixed
protocol labels (`syntax`, `type`, `ownership`, `stdlib`,
`semantic-rewrite`, `test-harness`).

| Module :: function | Category | What changed and why |
| --- | --- | --- |
| `ast.rs :: Ident::new` | `ownership`, `type` | `impl Into<String>` -> `String`, `.into()` absent in Slime, `take name` required to move the owned `String` into the struct. |
| `ast.rs :: Path::as_ident` | `ownership` | Rust returns `Option<&Ident>`; Slime needs `Option<view Ident> from self` or copying a non-Copy element out of `Vec` fails. |
| `fmt_spec.rs :: FormatSpec::parse` | `stdlib`, `type`, `syntax` | `str::chars().next()` on a temporary fails (`E0405`), `char::len_utf8`/`is_ascii_digit` absent, `str::get`/`.to_owned()` absent, `.parse::<u32>()` error handling rewritten, `matches!` with nested `Some` rewritten. 76 Rust lines became 118 Slime lines plus a new `char_len` helper. |
| `lexer.rs :: Lexer::new` | `ownership` | `view struct` holding borrowed `source` requires `from source`. |
| `lexer.rs :: Lexer::rest` | `stdlib`, `ownership` | `str::get(range).unwrap_or` absent; byte slicing used; `from self`. |
| `lexer.rs :: Lexer::peek` | `stdlib` | `chars().next()` on a temporary fails `E0405`; index `Vec<char>` from `chars()`. |
| `lexer.rs :: Lexer::bump` | `stdlib` | `char::len_utf8` absent -> `char_len` helper; `?` rewritten to `match`. |
| `lexer.rs :: Lexer::eat` | `stdlib` | `char::len_utf8` absent; match with guard. |
| `lexer.rs :: Lexer::run` | `ownership` | Slime treats `let Some(ch) = ... else { ... leading_trivia ...; break }` as a move of `leading_trivia` before its later use (`E0407`); rewritten as `match`. |
| `lexer.rs :: Lexer::scan_trivia` | `stdlib`, `type` | `str::get`, `.to_owned()`, `char::is_whitespace` absent; Unicode whitespace table helper added. |
| `lexer.rs :: Lexer::scan_token` | `stdlib` | `char::is_ascii_digit` absent. |
| `lexer.rs :: Lexer::scan_ident_or_keyword` | `stdlib` | `str::get`, `.to_owned()` absent; uses `.to_string()`. |
| `lexer.rs :: Lexer::scan_number` | `stdlib`, `type`, `ownership` | `char::is_ascii_digit`, `Option::is_some_and`, `str::get` absent; suffix borrow/reuse rewritten as one consumed `match`. |
| `lexer.rs :: Lexer::scan_radix_int` | `type`, `stdlib` | char range pattern `'0'..='7'` rejected (`E0301`); char classification helpers; `str::get`/`.to_owned()`. |
| `lexer.rs :: Lexer::scan_numeric_suffix` | `stdlib` | `str::get`, `.to_owned()` absent. |
| `lexer.rs :: Lexer::scan_escape` | `stdlib`, `type`, `ownership` | `u8::from_str_radix` absent, `byte as char` cast unsupported, `u32::to_char` unsupported (`push_scalar` workaround), nested `self.span_from` inside `self.diagnostics.push(...)` rejected as overlapping mutable borrow (`E_ALIAS_CONFLICT`) -> span hoisted. |
| `lexer.rs :: Lexer::try_scan_raw_string` | `stdlib`, `type` | `str::get`, `.to_owned()`, `u8::MAX` absent; `255u8`; span hoisted. |
| `lexer.rs :: is_ident_start` | `stdlib` | `char::is_ascii_alphabetic` absent. |
| `lexer.rs :: is_ident_continue` | `stdlib` | `char::is_ascii_alphanumeric` absent. |

The 28 production functions kept byte-identical are: `ast.rs` 7 (`as_str`,
`as_str`, `as_str`, `as_str`, `is_pub`, `is_comparison`, `binding_power`);
`fmt_spec.rs` 4 (`default`, `has_layout`, `has_numeric_only`, `parse_align`);
`lexer.rs` 8 (`lex`, `lex_from`, `peek_second`, `peek_third`, `span_from`,
`scan_block_comment`, `scan_string`, `scan_char`); `token.rs` 7 (`is_comment`,
`radix`, `prefix`, `keyword`, `describe`, `ends_stmt`, `is_continuation`);
`lib.rs` 2 (`as_str`, `parse`).

## Type-level and support edits (not production functions)

- `ast.slime`: removed `@derive(Clone, PartialEq)` from all 64 AST struct/enum
  declarations. Slime rejects the derive with `E0208` on recursive `Box<Tree>`
  fields (and the AST is mutually recursive across many types). Replacing
  those derives means hand-written structural `Clone`/`PartialEq` (or Slime
  derive support for `Box`/recursive types), which was not attempted; without
  derives the AST module checks clean.
- `diag.slime` (342 lines, hand-written, outside the Rust function
  denominator): Slime port of the subset of `slime-diagnostics` used by the
  parser crate and tests (`FileId`, `Span`, `Diagnostic`,
  `DiagnosticBag`, `SourceMap`, small `render_diagnostics_{human,json}`).
  Builder methods need `take self` plus field destructuring because Slime
  forbids returning `mut self` (`E_MOVE_OUT_OF_BORROW`).
- New helper functions added to the Slime modules (not in the Rust
  denominator): `fmt_spec.rs` has `char_len`; `lexer.rs` has 10 helpers for
  UTF-8 length, ASCII/Unicode character classes, hex parsing and scalar
  conversion. `lib.slime` adds `Edition.to_string` in place of the omitted
  `fmt::Display` impl; the Rust `Display::fmt` and `FromStr::from_str`
  functions are **not** translated (2 of 250 source functions missing in
  `lib.rs`).
- Lexer inline tests (`test-harness`): `FileId(0)` tuple-struct constructor
  -> `FileId.new(0u32)`; nested `vec![...]` inside `assert_eq!` -> `[...]`;
  `.into()` -> `String.from(...)`; `Vec == Vec` rejected (`E_TYPE_MISMATCH`)
  -> element loop; format-string braces in assertion messages unescaped or
  replaced. `fmt_spec.rs` test message `{{bad}}` -> `{bad}`.
- Module unpacking/imports: Rust `mod`/`use crate::...` paths mapped to
  Slime module files and `crate.*` paths; `relocate` could not be made a child
  module because its macro-generated implementations are unported.

## Unported modules and why

- `format.rs` (56 production functions): mechanical output has 48 parse
  errors (Rust `write!`/`writeln!` 18 uses, `std::fmt::Write`, deref `*`,
  `std::mem::discriminant`/`take`, borrow/view differences). Needs large
  manual rewrite.
- `parser.rs` (129 production functions): 68 parse errors (inherent
  11 functions), 1003 diagnostics in single-file check including unresolved
  `std::sync::OnceLock` static, `*self` deref, `format!` with positional
  args, `impl Into` (mapped by translator), `as` casts, closures/iterators,
  and view/`from` rewrites across nearly every method. Not ported.
- `incremental.rs` (10 production functions): 25 type errors (`std::ops::Range`,
  `str::is_char_boundary`, `i64::from`, `Vec::splice/drain`, `Vec` indexing
  borrows). Depends on `Relocate` impls.
- `incremental/relocate.rs` (6 source functions + **55 macro-generated
  `impl Relocate::shift` functions**): `macro_rules! fields` and
  `macro_rules! variants` expand 40 + 15 exhaustive field-shift impls. Slime
  has no `macro_rules!` equivalent; the macro file does not parse (`$`
  rejected, `E0001`). Hand-expanding 55 impls is mechanical drudgery, not
  translation; a comptime-reflection rewrite would be a semantic rewrite.

## Engine and test notes

- Translated package: `slime check` clean; `slime test` 5 passed, 0 failed on
  both VM (`--backend vm` default) and JIT (`--backend jit`), with runtimes
  ~1.6 s VM and ~38 ms JIT execution after compile.
- Original Rust tests at base commit: 23 passed, 0 failed (5 unit + 1
  examples roundtrip + 4 formatter + 4 incremental + 9 parser suite).
- Only the 5 inline tests exist in the repaired modules; the 18 integration
  tests were not translated because they need `parse`, `format_module` and
  `reparse_module` (unported).
