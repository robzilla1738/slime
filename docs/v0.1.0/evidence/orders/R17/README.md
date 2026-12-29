# R17 · Eliminate silent language errors

- **Agent:** jade
- **Work branch:** `v0.1.0/work/R17-eliminate-silent-language-errors`
- **Base branch:** `v0.1.0/integration`
- **Implementation commits:** `a058712c55d00b779fd3b96a35bd36e0f32e3855` (initial), `d79a0004e467ec9ef957f867bbd0e098296ff202` (first review fixes), `80fb946eaf915110e5596874d5fc0e6e13404926` (second review fix)
- **Evidence commits:** `bf3497f0cec02fb3e0736389bb92fa40cf6e9290` and the follow-up commit containing this file (branch head)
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

## Second review fix (returned by dune, commit `80fb946e`)

- Removed the `has_native_exports`/`explicit_bin && has_native_exports` carve-out completely from `EntryFacts` and `EntryFacts::satisfies`. No list of `@export` functions can satisfy an executable contract anymore:
  - `CheckOrTest`: library/test entry kinds pass; executable entries require `main`, both app-adapter exports (`slime_app_init`/`slime_app_step` for the real app host path), `src/cli_main.c`, or an implicit test-only entry.
  - `Run`: requires `main`.
  - `Executable`: requires `main` or `src/cli_main.c`.
  - `ExecutableOrApp`: requires `main`, both app-adapter exports, or `src/cli_main.c`. App-adapter exports only satisfy the window/web app path; native non-window build and `package --no-window` reject them.
- Gave `apps/slime_importer/src/main.slime` a real `main` that runs the canonical Section 6 fixture through the streaming summary and asserts the checked totals (and refreshed `apps/slime_importer/slime.lock` for the changed source hash). `v02_e2e` stays green without an empty-harness exemption, and the native binary now contains executable code (`code_bytes` > 100 instead of 8).
- Added failing tests first:
  - `export_only_bin_without_main_is_rejected_consistently`: explicit `[[bin]]` with `@export("abi_fn") pub fn foo` — `check`, `test`, `run`, `build`, and `package` all fail E0201 and write no binary/artifact.
  - `export_only_implicit_entry_is_rejected_consistently`: implicit `src/main.slime` with only `@export("abi_fn")` — same consistency across `check`, `test`, `run`, `build`, and `package`.
  - `slime_importer_app_has_real_main_and_non_empty_native_binary`: `check` and `build --locked --offline --target native --release` pass, `slime size --json` reports `code_bytes > 100`, and the binary exits 0.
- Before `80fb946e`: the two export-only tests failed at `check accepted export-only executable`; the importer test failed with `code_bytes` 8 B (`raw_bytes` 16,832) on a 16,832 B binary. After: all 21 CLI tests pass (3 runs: `4.75 s`, `12.92 s`, `9.80 s`), `v02_e2e` passes, and `ticket03_minus_formatter` stays 5/5 (3 runs).
- Re-ran `cargo test -p slime-syntax` (28 passed), `cargo test -p slime-pkg` (all pass except environment-only `t23_pkg_trust`), `v02_e2e` (3/3 including importer check/test/build), `cli_e2e` (18/18), `watch_stdin` (5/5), `ticket28_package` (4/4), and targeted clippy (`slime-syntax`/`slime-pkg` clean; `slime-cli --bin slime` clean with baseline allowances).

## First review fix (returned by dune, commit `d79a0004`)

- **Shared compile/watch entry contract (`crates/slime-pkg/src/compile.rs`)**
  - Added `EntryContract` and `EntryFacts` in `slime-pkg`, read from the lowered root graph (HIR symbols/tests, MIR `main`, interop exports, graph root manifest/kind, `src/cli_main.c`).
  - `compile_package_with_sources` and `compile_package_tracking_calls` enforce `EntryContract::CheckOrTest` on the shared dev/check/test/watch path from lowered facts. This covers one-shot and resident `check`, `test`, `test --watch`, `run`, and other dev compile callers without relying on a one-shot top-level CLI precheck.
  - Inline and file modules now count for app-adapter exports and test-only entries; `src/cli_main.c` is exempt for check/test as well as build. The temporary `@export` carve-out from this round was removed in `80fb946e`.
- **Package and remaining CLI contracts (`crates/slime-cli/src/package.rs`, `crates/slime-cli/src/entry_contract.rs`)**
  - `slime package` validates before creating its output directory or calling `build_for_package`, so a missing-main package produces no `.app`, `.deb`, or `.build/.../binary`.
  - One-shot `run` and native `build` still require the stricter contract (`run` needs `main`; native executable build also rejects implicit test-only entries and app-adapter-only non-window builds). Their checks use the same `EntryFacts` and fall back to the lowered release graph, so inline/file module cases cannot be false-rejected.
- **Formatter block-then-line layout (`crates/slime-syntax/src/format.rs`)**
  - Hoist all line comments from a joined token before inline block comments, so `restore_comments` no longer returns `None` for `/* block */ // line` layouts. `slime fmt --check` now reports noncanonical source, `slime fmt` rewrites it, both comments remain once, and formatting stays idempotent and behavior-preserving.

### Review reproduction before and after

Before `d79a0004` on the submitted `bf3497f0`:

- Missing-main package (`src/main.slime` = `pub fn helper() -> i32 { 42 }`): `slime package . --format app --out pkout` exited 0, packaged a 282,662 B `.app`, and `pkout/.build/t03pkg/t03pkg` exited 0 after one-shot `slime check .` rejected E0201.
- `printf 'check\n' | slime check . --watch --stdin --json` emitted `"ok":true,"diagnostics":[]` (two check events).
- Inline-mod app adapter: `slime check .` failed E0201 while `slime build . --target native --window --release` succeeded.
- Inline-mod test-only `src/main.slime`: `slime check .` and `slime test .` both failed E0201.
- `src/cli_main.c` host package: `slime check .` failed E0201.
- `/* block */ // line` minus layout: `slime fmt --check --json` reported `"changed":0`, `slime fmt --json` changed 0 bytes, and the file stayed noncanonical.
- Added failing tests first: `cargo test -p slime-syntax --test ticket03_minus_formatter` → 4 passed, 1 failed; `cargo test -p slime-cli --test ticket03_no_silent_programs` → 10 passed, 7 failed (the five cases above plus package/watch-test and inline-mod test cases).

After `d79a0004`:

- `slime package . --format app --out pkout` → exit 1, `error: missing \`main\` in executable entry ...`, no output directory or artifact created.
- `printf 'check\n' | slime check . --watch --stdin --json` → two `"event":"error"` events with `"code":"E0201"` and `missing \`main\`` diagnostics, no `"ok":true`.
- Inline-mod app adapter `check` and `build --target native --window --release` both succeed; inline-mod test-only `check`/`test` succeed and `test` runs `inline module test`; `src/cli_main.c` package `check` and `test` succeed.
- `slime fmt --check` rejects the noncanonical block-then-line source, `slime fmt` rewrites it idempotently, both comments appear once, and VM behavior stays `7,7,7,7\n0`.
- `cargo test -p slime-syntax --test ticket03_minus_formatter` → **5 passed, 0 failed**, repeated 3 times.
- `cargo test -p slime-cli --test ticket03_no_silent_programs` → **21 passed, 0 failed**, repeated 3 times in the second review fix (`4.75 s`, `12.92 s`, `9.80 s`).
- `cargo test -p slime-syntax` → **28 passed, 0 failed**.
- `cargo test -p slime-cli --test watch_stdin --test ticket28_package --test cli_e2e --test t26_compiler_ergonomics --test ticket19_diagnostics_and_fuzz --test fix_cli --test ticket04_editions --test ticket16_loop_any_list --test ticket17_multifile_abi --test ticket23_c_interop --no-fail-fast` → all passed (`5 + 4 + 18 + 6 + 6 + 4 + 3 + 3 + 4 + 5`).
- `cargo test -p slime-cli --test v02_e2e v02_multipackage_order_policy_four_clients_and_locked_offline` → passed (explicit `[[bin]]` native ABI artifact compatibility preserved); full selected run also passed `agent_kit_e2e`, `ticket13_context_builtins`, `ticket18_language_gaps`, `ticket20_net_security`, `behavior_diff`, `v05_cli_unify_e2e`, `package_assets`, `watch_repair`, `large_projects`, `map_explain_e2e`. `city_diagnostics::contextual_hints_are_consistent` remains the known baseline failure from the audit.
- Manual watch incremental check: start watch on a package with `main`, edit the file to `pub fn helper()`, send `check`: generation 3 reports `"event":"error"` with E0201 missing main from the shared tracking compile path.
- `cargo test -p slime-pkg --no-fail-fast` → all passed except the environment-only `t23_pkg_trust` author-guard test.
- `cargo clippy --locked --no-deps -p slime-syntax -p slime-pkg --all-targets -- -D warnings -A clippy::unwrap_used` → clean; `cargo clippy --locked --no-deps -p slime-cli --bin slime -- -D warnings -A clippy::unwrap_used -A clippy::cloned_ref_to_slice_refs` → clean (all-targets still hits baseline test/doc lints in `fix_http_run_and_empty_replies.rs` and `cap_providers.rs`).
- `bash tools/check_docs_codeblocks.sh` → **OK: verified 71 slime code blocks**.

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
- Format twice and compare behavior: `formatting_minus_with_comments_twice_preserves_behavior` runs the original on VM, asserts the noncanonical block-then-line layout is rejected by `fmt --check`, runs `slime fmt` then `slime fmt --check`, asserts the file actually changed with each comment preserved once, runs the formatted file, and compares exact stdout (`7,7,7,7\n0`). Parser tests also compare canonical AST before/after formatting across minus/comment/parenthesis layouts.
- Package command: `package_command_rejects_missing_main_and_never_packages_empty_binary` verifies exit failure, missing-main diagnostic, and no `.build` binary or package artifact.
- Watch paths: `watch_check_rejects_missing_main_like_one_shot` runs `printf 'check\n' | slime check . --watch --stdin --json` and requires error events with E0201 diagnostics and no `"ok":true`; `watch_test_rejects_missing_main_like_one_shot` requires the watch test path to emit the missing-entry error event instead of running zero tests.
- Package and watch paths: `package_command_rejects_missing_main_and_never_packages_empty_binary`, `watch_check_rejects_missing_main_like_one_shot`, `watch_test_rejects_missing_main_like_one_shot`, `export_only_bin_without_main_is_rejected_consistently`, and `export_only_implicit_entry_is_rejected_consistently` verify missing executable entries fail consistently with no artifact.
- Importer compatibility without a carve-out: `slime_importer_app_has_real_main_and_non_empty_native_binary` verifies check/build succeed with a real `main`, `code_bytes > 100`, and exit 0; `v02_e2e` passes unchanged.
- Inline/file module and exemption cases: `inline_mod_app_adapter_checks_and_builds_window`, `inline_mod_test_only_entry_checks_and_runs_tests`, `cli_main_host_exempts_executable_entry_check`, and `lowered_graph_covers_file_module_exports_and_tests` verify valid entries are not falsely rejected while test-only executable builds still fail with no binary.
- Missing main in an executable: `missing_main_executable_is_rejected_with_no_empty_binary` verifies `check`, `build`, `run`, and `test` fail with a `main`/`executable` message and that neither `out/t03` nor a standalone executable exists.
- Valid libraries: `valid_library_is_accepted_without_main` verifies `check`, `test`, and `build --lib` succeed; implicit `src/lib.slime` is also checked and built as a library. `valid_library` also verifies an executable build of that library is rejected with no artifact.
- Test entry contracts: `explicit_test_target_without_main_is_accepted_by_check_and_test` verifies a `[[test]]`-only package passes `check`/`test` and rejects executable `build`.
- App adapter: `app_adapter_package_without_main_checks_and_tests_but_does_not_build_empty_native_binary` verifies check/test pass and native non-window build does not emit an empty binary.

## Failure ledger (raised bar)

| Failure | Cause | Fixing commit | Before → after |
| --- | --- | --- | --- |
| `slime-syntax/tests/ticket03_minus_formatter` (5 tests) | Match-arm continuation ignored, return binary merge, comment formatting split expressions, no discarded-minus diagnostic, block-then-line restore_comments fallback | `a058712c`, `d79a0004` | 0/4 → 4/4 → 5/5 (3 runs) |
| `ticket03_no_silent_programs::minus_layouts_run_or_report_actionable_errors` | Match-arm parser rejected indented leading `-`; ambiguous discarded minus silent | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::formatting_minus_with_comments_twice_preserves_behavior` | Formatter hoisted returns; comments inserted mid-line split expressions | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::missing_main_executable_is_rejected_with_no_empty_binary` | No executable-entry contract in check/run/test/build | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::valid_library_is_accepted_without_main` | Native executable build synthesized empty `main` for library packages | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::explicit_test_target_without_main_is_accepted_by_check_and_test` | Manifest ignored `[[test]]` when resolving the primary entry | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::app_adapter_package_without_main_checks_and_tests_but_does_not_build_empty_native_binary` | Native non-window build synthesized empty `main` for app adapter packages | `a058712c` | fail → pass |
| `ticket03_no_silent_programs::package_command_rejects_missing_main_and_never_packages_empty_binary` | `slime package`/`build_for_package` bypassed entry validation | `d79a0004` | 10/17 → pass (18/18 total) |
| `ticket03_no_silent_programs::watch_check_rejects_missing_main_like_one_shot`, `watch_test_rejects_missing_main_like_one_shot` | Watch compile paths bypassed the entry contract | `d79a0004` | fail → pass |
| `ticket03_no_silent_programs::inline_mod_app_adapter_checks_and_builds_window`, `inline_mod_test_only_entry_checks_and_runs_tests`, `cli_main_host_exempts_executable_entry_check`, `lowered_graph_covers_file_module_exports_and_tests` | Top-level AST scan ignored modules and the cli_main exemption | `d79a0004` | fail → pass |
| `ticket03_no_silent_programs::formatting_minus_with_comments_twice_preserves_behavior` block-then-line case | `restore_comments` returned `None` after an inline block comment advanced past the line start | `d79a0004` | fail → pass |
| `ticket03_no_silent_programs::export_only_bin_without_main_is_rejected_consistently`, `export_only_implicit_entry_is_rejected_consistently` | `EntryFacts::satisfies` accepted `has_native_exports` with/without `[[bin]]` as an executable entry | `80fb946e` | 18/21 → 21/21 (3 runs) |
| `ticket03_no_silent_programs::slime_importer_app_has_real_main_and_non_empty_native_binary` | `apps/slime_importer` relied on the empty-harness carve-out (8 B code); now has a real main | `80fb946e` | fail (8 B code) → pass (>100 B code) |
| `main_result_return::ticket21_main_result_http_error_shape_and_minimal_binary`, `city_diagnostics::contextual_hints_are_consistent`, `fix::tests::fix_never_modifies_compiling_programs_and_edition_05_is_idempotent` | Known baseline failures from the 0.0.10 audit (HTTP E0409 / outdated assertion / fixture) | not R17 | baseline fail, unchanged |
| `slime-pkg/tests/t23_pkg_trust::add_package_from_pinned_git_repo_and_signed_static_registry` | Test fixture commits as `Slime CI`, rejected by the host global author-guard hook | not R17 (environment) | baseline environment fail, unchanged |

No existing test was skipped, ignored, weakened, or deleted; no expectation was loosened. No new failing tests remain in the R17 suites.

## Costs

- Implementation: 8 files changed, +1,142 / -13 lines in `a058712c`; first review fix +807 / -184 across 7 files in `d79a0004`; second review fix +166 / -27 across 5 files in `80fb946e` (including 154 lines of new export-only/importer tests and the refreshed importer lockfile hash).
- Time: focused CLI suite ~6–7 s per run; syntax suite <0.2 s after build; docs codeblocks ~1 min; no runtime benchmark regression expected (the shared check reads already-lowered `EntryFacts`; parser/formatter changes are constant-time per line).
- Binary size: no target artifact changes were made; no performance override was used.

## What is still not true / open checks

- **Linux x86-64 not run here** (host is macOS ARM64). The order asks for three repeats on each system where failures appeared; the three repeats above are on macOS ARM64. R19 must run the full suite nine times on Linux and macOS.
- **Full workspace suite not run** in this order; baseline `main_result_return` HTTP failures (R06), baseline clippy failures in other crates, `city_diagnostics::contextual_hints_are_consistent`, the baseline `fix::tests` failure, and the environment-only `t23_pkg_trust` author-guard failure remain outside R17.
- Shared dev `compile_package_with_sources` validation covers dev/check/test/watch compile callers; direct API callers compiling with `BuildProfile::Release` skip that automatic check. CLI `build`/`package` validate their stricter executable contract before building, and release compilation of libraries/web targets stays permissive.
- App-adapter exports are accepted as the real window/web app entry (`slime build --target native --window`, web builds, default `slime package`, `check`/`test`); native non-window builds and `package --no-window` reject them because they have no main.
- `[[test]]` primary entry support uses the first declared test target as the package entry when no bin/lib entry exists; compiling multiple separate `[[test]]` target files together remains an existing limitation.
- `run` on a standalone source file still keeps its existing 0-arg function fallback for compatibility.
- No GPU/Wasm-specific format changes; parser/formatter changes are engine-independent, and VM/JIT/native were compared directly. Wasm builds were exercised through `cli_e2e`/`v02_e2e`.

Reproducible evidence path: `docs/v0.1.0/evidence/orders/R17/README.md`.
