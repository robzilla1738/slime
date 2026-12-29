# R17 · Eliminate silent language errors

- **Agent:** jade
- **Work branch:** `v0.1.0/work/R17-eliminate-silent-language-errors`
- **Base branch:** `v0.1.0/integration`
- **Implementation commit:** `a058712c55d00b779fd3b96a35bd36e0f32e3855`
- **Evidence commit:** the follow-up commit containing this file (branch head)
- **Host:** macOS ARM64 (`Darwin arm64`), Rust 1.99.1, LLVM/Clang 23.1.8, Node v25.6.1, Python 3.14.6

## What changed

- **Parser (`crates/slime-syntax/src/parser.rs`)**
  - Continued the existing indentation rule for line-leading `-`/`||` in match arms (which previously rejected an indented continuation as a new arm/pattern).
  - Tab indentation is measured in 4-column tab stops instead of one byte.
  - A newline-leading binary operator never continues `return`, `break`, `continue`, `assert`, or a parser-error expression. Previously `return\n        -5` became `(return) - 5` and failed with a confusing operand type error.
  - Line-leading unary `-` statements that would silently discard a value, or that follow `return`/`break`/`continue` or an expression statement whose value is discarded, now report `E0101` with the actionable help “move `-` to the end of the previous line…”. A tail unary expression after a `let` (the existing `t26` control) still runs.
- **Formatter (`crates/slime-syntax/src/format.rs`)**
  - `restore_comments` no longer inserts a line comment in the middle of a printed line and splits an expression. Line comments from joined lines are hoisted above the printed statement; block comments stay inline with stable spacing.
  - Formatting twice is idempotent and preserves the AST and runtime behavior for minus with whitespace, line/block comments, and parentheses.
- **Entry contracts (`crates/slime-pkg/src/manifest.rs`, `crates/slime-cli/src/entry_contract.rs`, `crates/slime-cli/src/main.rs`)**
  - Manifest entries are classified as `Executable`, `Library`, or `Test`; `[[test]]` is used as the primary entry fallback when no bin/lib entry exists.
  - One-shot `check`, `run`, `test`, and `build` validate the entry before the command runs:
    - Missing `main` in an executable package/file is rejected by `check`, `run`, `test`, and native `build`. No output executable (and no output directory) is written by `build`.
    - App-adapter packages exporting `@export("slime_app_init")` and `@export("slime_app_step")` still pass `check`/`test`; a native non-window build without `main` is rejected instead of linking an empty `int main(void) { return 0; }` harness.
    - Library packages (`[lib]`, `src/lib.slime`, `lib.slime`, or `--lib`) need no `main` and pass `check`, `test`, and library `build`.
    - Test targets (`[[test]]`, standalone test files, or an implicit test-only entry) need no `main`.
    - Standalone source `check` remains a library/module check; a standalone native executable `build` still requires `main`.

## Proof: expected vs observed

### Before the fix (base `cdc18ee3` plus the new regression tests)

- `cargo test -p slime-syntax --test ticket03_minus_formatter` → **0 passed, 4 failed**:
  - match-arm indented `- 3` was rejected with `expected '=>' in 'match' arm`.
  - `return\n -5` merged into a binary expression on `return` (no statements in the body).
  - formatter changed AST/behavior and was not idempotent (`let x = 10 // c\n    - 3` reparsed as a separate unary statement).
  - discarded `- 3` had no diagnostic.
- `cargo test -p slime-cli --test ticket03_no_silent_programs` → **5 passed, 6 failed**:
  - `minus_layouts_run_or_report_actionable_errors`: match arm parse error.
  - `formatting_minus_with_comments_twice_preserves_behavior`: `slime fmt` failed with `formatter is not idempotent`.
  - `missing_main_executable_is_rejected_with_no_empty_binary`: `slime check .` accepted a package with no `main`.
  - `valid_library_is_accepted_without_main`: `slime build . --target native` succeeded and wrote a 16,824 B executable for a library package.
  - `explicit_test_target_without_main_is_accepted_by_check_and_test`: `E0201: package has no entry .slime file`.
  - `app_adapter_package_without_main_checks_and_tests_but_does_not_build_empty_native_binary`: native build succeeded with a synthesized empty binary.
- Manual reproduction on the base: a package with `src/main.slime` containing only `pub fn helper() -> i32 { 42 }` passed `slime check .`, built `out/nomain` (16,824 B, 8 B code) that exited 0, and `slime run .` executed the helper.

### After the fix (commit `a058712c`)

- `cargo test -p slime-syntax` → **27 passed, 0 failed** (5 unit, 1 examples round-trip, 4 formatter, 4 incremental, 9 parser, 4 ticket03 minus/formatter).
- `cargo test -p slime-cli --test ticket03_no_silent_programs` → **11 passed, 0 failed**, repeated 3 times (`4.43 s`, `4.14 s`, `4.90 s`).
- `cargo test -p slime-syntax --test ticket03_minus_formatter` → **4 passed, 0 failed**, repeated 3 times (`0.01 s`, `0.00 s`, `0.00 s`).
- `cargo test -p slime-cli --test t26_compiler_ergonomics --test ticket19_diagnostics_and_fuzz --test fix_cli` → **6 + 6 + 4 passed, 0 failed**.
- `cargo test -p slime-cli --test cli_e2e --test ticket22_real_json --test ticket16_loop_any_list --test ticket23_c_interop --test main_result_return --test format_borrows --test ticket04_editions --no-fail-fast`:
  - `cli_e2e` 18/18, `ticket22_real_json` 2/2, `ticket16_loop_any_list` 3/3, `ticket23_c_interop` 5/5, `ticket04_editions` 3/3, `format_borrows` 1/1.
  - `main_result_return`: 1/2; the failing test is the known baseline HTTP `E0409` (`std/http.slime:1459`, owned by R06 and listed in the 0.0.10 audit), not this order.
- `cargo test -p slime-pkg --test pkg_suite` → **15 passed, 0 failed**.
- `cargo test -p slime-pkg --test modules` → **19 passed, 0 failed**.
- `cargo test -p slime-pkg` → all pass except `t23_pkg_trust::add_package_from_pinned_git_repo_and_signed_static_registry`, which fails because the test creates a temporary git commit with author `Slime CI <ci@slime.dev>` and the global author-guard hook rejects that identity; unrelated to R17 and left untouched.
- `bash tools/check_docs_codeblocks.sh` → **OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)**.
- `cargo clippy --locked --no-deps -p slime-syntax -p slime-pkg -p slime-cli --all-targets -- -D warnings -A clippy::unwrap_used`: `slime-syntax` and `slime-pkg` are clean; `slime-cli` hits pre-existing baseline warnings in `crates/slime-cli/src/cap_providers.rs:2333,2337` and the doc comment in `tests/fix_http_run_and_empty_replies.rs:7`. Plain strict clippy is also blocked by the baseline `unwrap_used` in `crates/slime-syntax/src/parser.rs:2834` and baseline `slime-mir` lints; our new files add no warnings.

### Coverage of the proof requirements

- Minus with whitespace, indentation, line/block comments, parentheses, and match arms: exercised on **VM, JIT, and native** in `minus_layouts_run_or_report_actionable_errors` (`7,7,7,7,7,7,7,7,-5,7\n0`). Ambiguous discarded leading-minus forms fail with actionable `E0101` diagnostics naming the previous line and `-`.
- Format twice and compare behavior: `formatting_minus_with_comments_twice_preserves_behavior` runs the original on VM, runs `slime fmt` then `slime fmt --check`, runs the formatted file, and compares exact stdout (`7,7,7\n0`). Parser tests also compare canonical AST before/after formatting across 15 comment/parenthesis layouts.
- Missing main in an executable: `missing_main_executable_is_rejected_with_no_empty_binary` verifies `check`, `build`, `run`, and `test` fail with a `main`/`executable` message and that neither `out/t03` nor a standalone executable exists.
- Valid libraries: `valid_library_is_accepted_without_main` verifies `check`, `test`, and `build --lib` succeed; implicit `src/lib.slime` is also checked and built as a library. `valid_library` also verifies an executable build of that library is rejected with no artifact.
- Test entry contracts: `explicit_test_target_without_main_is_accepted_by_check_and_test` verifies a `[[test]]`-only package passes `check`/`test` and rejects executable `build`.
- App adapter: `app_adapter_package_without_main_checks_and_tests_but_does_not_build_empty_native_binary` verifies check/test pass and native non-window build does not emit an empty binary.

## Failure ledger (raised bar)

| Failure | Cause | Fixing commit | Before → after |
| --- | --- | --- | --- |
| `slime-syntax/tests/ticket03_minus_formatter` (4 tests) | Match-arm continuation ignored, return binary merge, comment formatting split expressions, no discarded-minus diagnostic | `a058712c` | 0/4 → 4/4 (3 runs) |
| `ticket03_no_silent_programs::minus_layouts_run_or_report_actionable_errors` | Match-arm parser rejected indented leading `-`; ambiguous discarded minus silent | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::formatting_minus_with_comments_twice_preserves_behavior` | Formatter hoisted returns; comments inserted mid-line split expressions | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::missing_main_executable_is_rejected_with_no_empty_binary` | No executable-entry contract in check/run/test/build | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::valid_library_is_accepted_without_main` | Native executable build synthesized empty `main` for library packages | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::explicit_test_target_without_main_is_accepted_by_check_and_test` | Manifest ignored `[[test]]` when resolving the primary entry | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::app_adapter_package_without_main_checks_and_tests_but_does_not_build_empty_native_binary` | Native non-window build synthesized empty `main` for app adapter packages | `a058712c` | fail → pass |
| `main_result_return::ticket21_main_result_http_error_shape_and_minimal_binary` | Known baseline `E0409` in `std/http.slime:1459` (R06) | not R17 | baseline fail, unchanged |
| `slime-pkg/tests/t23_pkg_trust::add_package_from_pinned_git_repo_and_signed_static_registry` | Test fixture commits as `Slime CI`, rejected by the host global author-guard hook | not R17 (environment) | baseline environment fail, unchanged |

No existing test was skipped, ignored, weakened, or deleted; no expectation was loosened. No new failing tests remain in the R17 suites.

## Costs

- Implementation: 8 files changed, +1,142 / -13 lines (including ~670 lines of new regression tests; implementation is ~470 lines across parser, formatter, and entry contract).
- Time: focused CLI suite ~4–5 s per run; syntax suite <0.2 s after build; docs codeblocks ~1 min; no runtime benchmark regression expected (the entry check parses one entry module before CLI commands; parser/formatter changes are constant-time per line).
- Binary size: no target artifact changes were made; no performance override was used.

## What is still not true / open checks

- **Linux x86-64 not run here** (host is macOS ARM64). The order asks for three repeats on each system where failures appeared; the three repeats above are on macOS ARM64. R19 must run the full suite nine times on Linux and macOS.
- **Full workspace suite not run** in this order; baseline `main_result_return` HTTP failures (R06), baseline clippy failures in other crates, and the environment-only `t23_pkg_trust` author-guard failure remain outside R17.
- Entry prechecks cover one-shot `check`, `run`, `test`, and `build`; `slime package`/watch paths were not separately changed, and `run` on a standalone source file still keeps its existing 0-arg function fallback for compatibility.
- `[[test]]` primary entry support uses the first declared test target as the package entry when no bin/lib entry exists; compiling multiple separate `[[test]]` target files together remains an existing limitation.
- App-adapter detection in the precheck scans the entry module's top-level exports; exports defined only in a linked submodule are not scanned by the precheck.
- No GPU/Wasm-specific format changes; parser/formatter changes are engine-independent, and VM/JIT/native were compared directly.

Reproducible evidence path: `docs/v0.1.0/evidence/orders/R17/README.md`.
