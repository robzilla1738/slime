# Slime Reference — 10 · Editions, Compiler Version Independence, and Intentional Incompatibilities

## 1. Compiler Version vs. Language Edition vs. Package Version (`SL-EDI-001`)

Three distinct version axes never substitute for one another:

| Axis | Where Declared | Current Value | Controls |
| :--- | :--- | :--- | :--- |
| **Compiler version** | Root `Cargo.toml` `[workspace.package] version` (`slime --version`) | See [`facts.json`](../generated/facts.json) | Toolchain features, bug fixes, codegen, CLI flags |
| **Minimum compiler requirement** | Package `slime.toml` `[package] slime = "..."` | Per package (optional) | Refuses older compilers (`manifest.rs:check_min_compiler_version`) |
| **Language edition** | Package `slime.toml` `[package] edition = "0.4" \| "0.5"` | `"0.4"` or `"0.5"` | Source syntax and diagnostic compatibility rules |
| **Package version** | Package `slime.toml` `[package] version = "x.y.z"` | Per package | Semver dependency resolution and `slime upgrade-diff` |

Exact manifest/default resolution (`crates/slime-pkg/src/manifest.rs`):
- `edition = "0.5"` selects Edition `0.5`.
- `edition = "0.4"` or legacy `edition = "2026"` selects Edition `0.4`.
- Omitting `edition` in a package `slime.toml` defaults to Edition `0.4` and emits a warning.
- Standalone `.slime` files outside any package default to Edition `0.5` (`Manifest::source_edition`). A virtual workspace `slime.toml` (no `[package]` table) stops ancestor lookup so enclosing packages never leak their edition.
- Embedded `std.*` modules each carry their own fixed edition in `crates/slime-stdlib/src/lib.rs` (see [`stdlib-and-packages.md`](../generated/stdlib-and-packages.md)), independent of the importing package's edition.

## 2. Mixed-Edition Workspaces and Cross-Edition Linking (`SL-EDI-002`)

Every source file retains its owning package's `Edition` in `HirModule::source_editions` (`FileId -> Edition`). A `0.5` application may freely depend on `0.4` (or `"2026"`) packages and vice versa, and both may import `0.4` and `0.5` `std.*` modules within one compilation graph without rewriting dependencies.

```slime,pkg
// === file: slime.toml ===
[package]
name = "mixed_app"
version = "0.1.0"
edition = "0.5"

[dependencies]
legacy_lib = { path = "dep" }

[[bin]]
name = "mixed_app"
path = "src/main.slime"

// === file: dep/slime.toml ===
[package]
name = "legacy_lib"
version = "0.1.0"
edition = "0.4"

[lib]
path = "src/lib.slime"

// === file: dep/src/lib.slime ===
pub fn legacy_label() -> str {
    "literal {brace}"
}

// === file: src/main.slime ===
use legacy_lib.{legacy_label}

pub fn main() -> i32 uses { Console } {
    let tag = legacy_label()
    println("ok {tag}")
    0
}
```

- Lexical/parser rules (such as `{expr}` string interpolation) apply per source file according to `source_editions[file]`.
- Semantic/effect rules (such as explicit `Console` on `pub fn` boundaries in Edition `0.5` vs implicit compatibility in Edition `0.4`) check each definition against its defining file's edition.
- `slime-db` hashes `source_editions` so switching a package's edition invalidates incremental caches deterministically.

```slime,compile_fail(E0315)
pub fn missing_console() {
    println("hi")
}
```

## 3. Edition Differences (`0.4` → `0.5`) (`SL-EDI-003`)

| Feature | Edition `0.4` (and legacy `"2026"`) | Edition `0.5` (and standalone default) |
| :--- | :--- | :--- |
| Double-quoted string `{...}` | Literal brace characters; `{ident}` matching an in-scope name warns `W0101` | String interpolation (`{expr}`, `:x`, `:X`, `:b`, `:.N`) returning owned `String`; `{{`/`}}` escape literal braces |
| `Console` effect on `pub fn` | Implicit compatibility | Transitive `print`/`println`/`dbg`/`Console.*` must be declared in `uses { Console }` (or satisfied via `with`); top-level `main` and `test` blocks receive an explicit `Console` exemption (`crates/slime-check/src/checker/items.rs:182,324`, `crates/slime-check/src/effects/mod.rs:412`, mirrored by `caller_satisfies_cap` in `slime-mir`) |
| Standalone files outside any `slime.toml` | N/A | Default to `0.5` |

## 4. Automated Migration (`slime fix --edition`) (`SL-EDI-004`)

`slime fix <file|pkg> [--plan] [--edition 0.4|0.5] [--expect-sha256 HEX] [--json]` provides:

- **Previewable**: `--plan` prints human or schema-v1 JSON edits without modifying any file on disk.
- **Stale-text protection**: `--expect-sha256 HEX` refuses to write if the file changed, and disk contents are re-checked immediately before writing.
- **Verified edits only**: candidate rewrites are re-checked with the compiler; edits that fail verification or increase error counts are discarded. When migrating from `<0.5` to `0.5`, package entries are additionally parsed with `Edition::V05` so brace/interpolation errors cannot be masked by the stale `0.4` manifest.
- **Idempotent**: `synthesize_edition_05_brace_edits` skips already-doubled `{{`/`}}`, comments, raw strings (`r"..."`, `r#"..."#`), and char literals (including `\u{...}` and `\xHH`), and `rewrite_console_uses` uses HIR/effect analysis so running `--edition 0.5` a second time emits zero edits.
- **Refuses ambiguous semantic changes**:
  - Fuzzy/non-safe suggestions (typo corrections, narrowing casts that may lose precision) are never auto-applied — they appear as `hint:` entries only.
  - Downgrading `--edition 0.4` on an Edition `0.5` package is **atomic**: every target file is pre-validated before any file is written, so an ambiguous file refuses the entire package rewrite without mutating sibling files. The scanner inspects raw source text (skipping comments, raw strings, char literals, loop labels, and `\` escapes including `\u{...}`/`\xHH`) so escaped Unicode characters are not misclassified as string interpolation.
  - Upgrading a `0.4` file that already contains literal `{{`/`}}` (including odd/mixed runs such as `{{{`/`}}}`/`}}}}`) converts escape-free ordinary strings directly to raw strings (`r"..."`) so Edition `0.5` preserves the **exact** runtime bytes idempotently (for example, `packages/web/src/openapi.slime`'s `"}}}"` → `r"}}}"`). If a `0.4` string combines consecutive braces with backslash escapes (e.g. `"line\n{{two}}"`), `slime fix --edition 0.5` refuses the upgrade **atomically** without mutating any file in the package (and re-running `--edition 0.5` before bumping `slime.toml` on a file already rewritten once with `\"` plus escaped `{{` refuses until `slime.toml` is bumped to `edition = "0.5"`).

### Known Migration Gaps (Disclosed Honestly)

- `slime fix --edition 0.5` rewrites `.slime` files but does not automatically edit `slime.toml`'s `edition = "0.5"` line (operators review `--plan`, verify tests/recordings, then bump `slime.toml`).
- `rewrite_console_uses` walks `ItemKind::Fn` and `ItemKind::Impl` items; `pub fn` items nested inside inline `mod { ... }` or `@when(...)` blocks are not rewritten automatically.
- `collect_slime_dir` walks `src/` when `src/` exists, omitting standalone `tests/*.slime` files outside `src/` unless invoked on them directly.
- Pre-existing lexer bug: `scan_string` (`crates/slime-syntax/src/lexer.rs:622-625`) decodes `\u{7b}` directly into `{` before Edition `0.5` interpolation parsing, so compiling `"\u{7b}"` under `edition = "0.5"` fails with an unterminated format string error (while `slime fix --edition 0.4` scans raw escapes and avoids misreporting it as interpolation).
- Full repository-wide edition migration results (all packages and apps probed in temporary copies) are recorded in `docs/v0.1.0/evidence/orders/L12/README.md`.

## 5. Intentional Incompatibilities (vs. Rust, C, Blood, and Prior Slime) (`SL-CMP-001`)

| Area | Difference from Rust / C / Blood | Rationale / Diagnostic |
| :--- | :--- | :--- |
| Path separator | `.` everywhere, never `::` | Single lookup syntax (`E0008`) |
| Numeric casts | Zero implicit integer or float widening/narrowing; explicit `.to_*()`, `wrapping_to_*()`, `saturating_to_*()`, `T.try_from()` | Prevents silent truncation (`E0301`) |
| Arithmetic overflow | Checked trapping in **both** debug and release; explicit `.wrapping_*`, `.saturating_*`, `.checked_*`, `Wrapping<T>`, `Saturating<T>` | Deterministic cross-backend trap semantics (Trap `1`, `2`) |
| Memory safety | No `'a` lifetime annotations, no GC, no `unsafe` blocks; Law of Exclusivity + returned `view`/`mut` with `from` + `@linear` + generational `table<T>` + handle-free `columns<T>` | Lifetime-free safe systems code (`E0404`, `E0407`, `E0409`, `E_LINEAR_UNCONSUMED`) |
| Errors & absence | No `null`/`nil`, no exceptions (`try`/`catch`/`throw`); single `Result<T, E>` / `Option<T>` + `?` channel | Explicit error flow without hidden unwinding (`E0312`, `E0313`) |
| Capabilities | No ambient I/O; explicit `uses { ... }` / `with { ... }` + runtime `--grant-*` / `SLIME_GRANT_*` | Deterministic sandboxing and replay (`E0315`, Trap `14`) |
| Call-site mutability | Callers must write `f(mut x)` for `mut` params | Visible aliasing at call sites (`E0406`) |
| Negation / bitwise NOT | `!` is logical NOT; `~` is bitwise NOT | Removes overload ambiguity |
| `Option`/`Result` ctors | Bare `Some(v)`, `None`, `Ok(v)`, `Err(e)` (or `.Some(v)`/`.None` in `match`); `Option.None` rejected | Keeps enum namespace clean (`E0323`/`E0320`) |
| Built-in `impl` blocks | Users cannot declare inherent `impl` blocks on built-in types (`Vec`, `String`, `Map`, `Set`, `Option`, `Result`) | Prevents global method hijacking (`E0316`) |
| Floating-point | Strict IEEE-754 + CORE-MATH `0 ULP` transcendentals + canonical NaNs + exact `fmod` by default (`@fast_math` opt-in) | Bit-exact parity across VM, JIT, native, and Wasm32 |
| Native `main() -> i32` | Prints return value and exits `0`; call `Process.exit(code)` (with `uses { Process }`) to return a nonzero exit status | Uniform output/status contract (`01-grammar-and-types.md` §3.5) |
