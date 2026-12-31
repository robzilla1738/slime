# Y08 Evidence · Bring scripting and automation into the toolchain

- **Order:** `Y08` ([work/Y08.md](../../work/Y08.md))
- **Branch:** `v0.1.0/work/Y08-bring-scripting-and-automation-into-the`
- **Base revision:** `aefd1c005f5229a96f7e0a4e490e9ee014c87a7c` (`origin/v0.1.0/integration`, frozen during `#1655` qualification)
- **Submitted commit:** recorded on PR #192 and `v0.1.0/ledger` (R1 `67878850`; R2 `3b40a876` addressed all `#1720` review defects and tightened the C ratchet `-45` lines to `46,609`; R3 addresses both `#1757` blind-test findings: portable root lockfile digest and per-history-entry `preamble_hash`)
- **Verification host (R3):** Linux `x86_64` (E2B `slime-linux-x64-v2`), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang version 23.1.8 (++20261215074230+8bd1f7f0e771-1~exp1~20261215074251.108)` (`--jobs 4`, sandbox `i9wfp46dwcxx6qi5o75mh`, auto-killed)

## Scope & Implementation

Diff size vs `aefd1c00`: `12` modified tracked files + `25` new files (8 Rust source files + 1 E2E integration test + 15 CLI command golden files + this evidence record). Zero `Cargo.*` edits, zero `crates/slime-vm` edits (released for `G07`), zero `unsafe` in new Rust code (`#![forbid(unsafe_code)]`), zero `.unwrap()` in production/new code.

1. **Structured deadlock-free subprocess pipes & scoped children (`slime-io`, `runtime/slime-rt-io`, `contracts`, `slime-llvm`, `slime-cli`):**
   - `crates/slime-io/src/os.rs`: fixed `OsProcess::run` large-pipe deadlock using `std::thread::scope` with concurrent stdin writer and stdout/stderr readers, ignoring `BrokenPipe` so child exit code and stderr remain intact.
   - `runtime/slime-rt-io/lifecycle/slime_child_scope.{h,c}`: exported `slime_child_scope_now_ms` and `slime_child_scope_make_pipe` (reusing existing `posix_now_ns` and `make_cloexec_pipe` with zero duplication).
   - `runtime/slime-rt-io/slime_cap_process.c`: extracted shared `build_child_argv` (preserving trailing empty args such as `"\0"` and `"a\0\0"`) and added `slime_cap_process_child_run_piped`, `slime_cap_process_child_pipe_exit_code`, `slime_cap_process_child_pipe_stdout`, `slime_cap_process_child_pipe_stderr`, and `slime_cap_process_child_pipe_free`:
     - POSIX `poll()` non-blocking I/O, `FD_CLOEXEC`, thread-safe `pthread_sigmask` + `sigtimedwait`/`sigwait` `SIGPIPE` suppression, `poll()` error kills child and returns `SLIME_CHILD_ERR_IO` (no fallthrough to `wait`), `max_bytes` cap returns `14`, timeout kills child scope and returns `11`, Win32 native returns `NotSupported (10)`.
     - Dynamically grown handle table (no 256-handle cap).
     - `copy_pipe_buf` returns private `malloc`'d copies allocated while holding `pipes_lock()` so concurrent `child_pipe_free(h)` cannot trigger a use-after-free; native callers free via existing `slime_cap_process_free_buf`.
     - Net runtime lines: `core = 4,151 / 4,151`, `full = 46,609 / 46,609` (`+274` lines from `46,335`, down `-45` from R1's `46,654`; ratchets bumped identically in `runtime/contracts/check_contracts.py` and `crates/slime-mir/src/trusted/mod.rs` from `46,350` to `46,609`).
   - `contracts/v007_ops.toml`: upgraded `child_scope_open`, `child_spawn`, `child_wait`, `child_kill`, `child_scope_close` to `targets = ["vm", "jit", "native"]`; added `child_run_piped`, `child_pipe_exit_code`, `child_pipe_stdout`, `child_pipe_stderr`, `child_pipe_free` (explicitly documenting POSIX native; Windows native returns `NotSupported (10)`).
   - `crates/slime-llvm/src/calls/{cap_symbols,cap_call}.rs`: wired the new pipe symbols and freed owned stdout/stderr copies with `slime_cap_process_free_buf`.
   - `crates/slime-cli/src/child_scope.rs` (`#![forbid(unsafe_code)]`) & `crates/slime-cli/src/cap_providers.rs`: process-group isolation (`process_group(0)` + `-<pgid>` kill trying `/bin/kill` then `/usr/bin/kill` on failure), trailing empty arg preservation, concurrent bounded readers/writer monitoring `out_done`/`err_done` with post-exit grace + process-group kill even after a parent child exited (so orphaned pipe-holding grandchildren never hang or leak), global `cancel_all_scopes`, and `RunIoConfig::process_args` wired for `RealOs` (denied in `Memory`, `Recorded`, `Failing`, and `TestSandbox`).
2. **Shared scripting, REPL, and snapshot-notebook engine (`crates/slime-cli/src/scripting/`):**
   - `mod.rs`: `strip_shebang` (replaces `#!` with `//` preserving byte offsets and line numbers), `//! ```slime.toml` / `//! ```toml` manifest header parser, portable `<script>.lock` normalization, lockfile verification via `slime_pkg::verify_lockfile_for_target`, static effect reporting, grant parsing/validation/JSON, `run_script` preserving `i32`/`Result<T, E>`/`Unit` exit semantics and `process_args` across VM/JIT/Native (unique `AtomicU64` + nanos temp binary name + Unix `CommandExt::arg0(&prepared.path)`), and `compile_script_executable` reusing `slime_llvm` (`O0`/`Oz`/`O3` + strip on release).
   - `session.rs`: name-indexed portable `TypedVal` (no silent `Unit` array fallback; strict `i32` integer/range JSON decode; IEEE bit-exact `F32`/`F64`; `str` cell materialization to owned `String` while preserving `ty_src = "str"` so non-static slices snapshot cleanly), `CellBinding` JSON codec, `probe_type` via `compile_source_with_edition` + `check.expr_types` + `ty.display(&hir)`, `ReplSession` with `uses { ... }` enforcement, `:undo` snapshots, `export_slime` wrapping bare non-unit expressions in `let _ = { ... }`, depth-aware `parse_let_binding`, `parse_item_name`, and shared `skip_trivia_or_literal` across `collect_identifiers` and `delimiter_balance` (handling `//`, nested `/* */`, `"..."`, and `'...'`).
   - `notebook.rs`: `// @cell id=... [title="..."] [view=auto|value|table|plot]` / `// @end-cell` parser (plain valid `.slime` file) extracting file-level preamble items outside `main()` and brace-depth-0 `let` + item definitions inside cells, `<file>.nbstate` JSON sidecar persisting `preamble_hash` plus every cell's full `bindings` and `items` (restored on snapshot reuse, `preamble_hash` preserved by `step_back`), validate-before-write `render_updated_cell` rejecting embedded markers, `run_notebook_source`, multi-statement cell splitting with rollback on failure, and `NaN`/`Inf`-safe ASCII table + SVG/ASCII plot renderers.
3. **CLI commands & goldens (`crates/slime-cli/src/commands/`, `crates/slime-cli/tests/golden/`):**
   - Added `repl` (order `140`, space-safe `:grant fs <dir> [ro]` with optional quotes, EOF unclosed-delimiter error + exit `1`), `script` (order `141`), `notebook` (order `142`, validate-before-write `edit`), and `completions` (order `143`, dynamically generated from `COMMANDS`).
   - Updated `crates/slime-cli/tests/golden/help.txt` and added golden specs under `crates/slime-cli/tests/golden/commands/{repl,script,notebook,completions}/`.
   - Added `crates/slime-cli/tests/y08_scripting_e2e.rs` (`7` end-to-end tests including R2 regressions).

## Verification Commands & Observed Results (R2, E2B `slime-linux-x64-v2`, `rustc 1.101.0`, `clang 23.1.8`)

```text
python3 -c 'import sys, pathlib; sys.path.insert(0, "runtime/contracts"); import check_contracts; e = check_contracts._budget_errors(pathlib.Path(".")); print(e); assert not e'
  -> budget_errors: []  (core=4151/4151, full=46609/46609)

clang -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -Wall -Wextra -Werror \
  -pthread -DSLIME_HAS_CHILD_SCOPE -Iruntime/slime-rt-io -Iruntime/slime-rt-io/lifecycle \
  runtime/slime-rt-io/slime_cap_process.c \
  runtime/slime-rt-io/lifecycle/slime_child_scope.c \
  runtime/slime-rt-io/lifecycle/slime_lifecycle.c \
  /tmp/test_y08_pipes_asan.c -o /tmp/test_y08_pipes_asan && /tmp/test_y08_pipes_asan
  -> PASS_Y08_PIPES_ASAN_UBSAN  (0 warnings; 256 KiB round-trip, SIGPIPE-safe exit 42 + separate stderr,
     free-handle-before-read zero UAF, trailing empty arg `a\0\0` -> $#==2, 270 concurrent live handles > 256,
     max_bytes -> 14, timeout -> 11, double-free -> 1)

cargo test -p slime-cli --test y08_scripting_e2e -- --nocapture
  -> repl_warm_latency_ms median=0.680 max=0.738
  -> ok. 7 passed; 0 failed; 0 ignored; 0 measured; finished in 4.02s

cargo test -p slime-cli --test cli_command_goldens global_help_and_version_match_goldens
  -> ok. 1 passed; 0 failed; 0 ignored; 1 filtered out; finished in 0.02s

cargo test -p slime-cli --test d08_process_lifecycle
  -> ok. 3 passed; 0 failed; 0 ignored; 0 measured; finished in 0.59s

cargo test -p slime-cli --test cli_registry_contract
  -> ok. 3 passed; 0 failed; 0 ignored; 0 measured; finished in 0.20s

4 new command goldens (repl, script, notebook, completions; --help + output/json exact match with elapsed_ms normalized):
  -> GOLDEN_OK: repl
  -> GOLDEN_OK: script
  -> GOLDEN_OK: notebook
  -> GOLDEN_OK: completions

cargo clippy -p slime-io -p slime-llvm -p slime-mir -p slime-cli --no-deps --all-targets -- -D warnings
  -> 0 warnings, 0 errors

slime script compile hello.slime --dev -o hello_dev --json
  -> raw_bytes: 16168
slime script compile hello.slime --release -o hello_rel --json
  -> raw_bytes: 14408
nm hello_dev | grep -cE 'slime_cap_process_child_run_piped|__repl_cell_|run_notebook|generate_bash'
  -> nm_forbidden_hits=0

cargo test -p slime-io --test parity
  -> ok. 4 passed; 0 failed; 0 ignored; finished in 0.01s

cargo test -p slime-mir --test c01_trusted_inventory
  -> ok. 5 passed; 0 failed; 0 ignored; finished in 0.02s

cargo test -p slime-cli --bin slime -- --skip explain::tests::catalog_covers_all_compiler_error_codes_and_examples_compile
  -> ok. 87 passed; 0 failed; 0 ignored; 1 filtered out; finished in 9.86s
     (includes child_scope::tests::parse_args_nul_preserves_trailing_empty_args)
```

### Passing & Failing Controls

- **Passing controls:**
  - `script_locked_local_dep_spaces_effects_and_tamper_rejection`: portable lockfile in `./deps/report fmt` (no absolute host paths), effect report includes `Process`, `"path with spaces:43"` identical across VM, JIT, and `--release` native executable.
  - `return_exit_and_grant_parity_across_repl_script_and_executable`: `main() -> i32` exits `7`, `Result<i32, str>` `Err("malformed record")` exits `1` with stderr message, and `Fs` grants match across REPL, script, and native executable (none -> `3`, RO -> `2`, RW -> `0`).
  - `structured_large_pipes_failed_child_and_timeout_kills_descendants`: 256 KiB round-trip through `/bin/cat` across VM, JIT, and native; failing child preserves exit code `42`, `OUT_LINE` stdout, `ERR_LINE` stderr; ASan+UBSan verifies SIGPIPE safety, free-before-read zero UAF, trailing empty arg, and 270 concurrent handles.
  - `zero_shipped_bytes_for_interactive_runtime_and_shell_completions`: `hello_dev` (`16,168 B`), stripped `hello_rel` (`14,408 B`), `nm_forbidden_hits=0`, and all 4 shell completions (`bash -n` clean).
  - `notebook_snapshots_selective_rerun_step_back_plots_tables_and_replay`: plain `.slime` notebook passes `slime check`/`run`, renders `<svg`, `#` ASCII plot, and `|` ASCII table, edits `scale` rerunning only `scale`+`scaled`, steps back to exact `digest1`, and replays in a clean directory to exact `digest2`.
  - `repl_warm_latency_and_shebang_error_line_and_bad_notebook_controls`: 20-line REPL session `median = 0.680 ms`, `max = 0.738 ms` (unoptimized debug build, limit `< 20 ms`); data+model notebook replays with `score = 300`.
  - `r2_review_regressions_notebook_repl_arg0_and_orphan_grandchild`: verifies top-level helper `fn` outside `main()`, multi-`let` (incl. nested block `let`) + cell-defined `fn` + trailing `println` surviving snapshot reuse after unrelated edit and dependent re-edit, spaced `:grant fs <dir> ro`, `/* { */` and `'{'` delimiter handling, dynamic `str` slice (`dyn_own.as_str()`) snapshotting, `:save` export passing `slime check` with bare non-unit expr, `Process.arg(0)` matching script path on native and VM, and orphan pipe-holding grandchild (no `; wait`) killed quickly with zero leaked PID on VM and native.
- **Failing controls:**
  - Tampered local dependency fails closed under `slime script run --locked`.
  - Undeclared `Fs` effect in `slime repl --strict` exits `1`; unclosed `{` at EOF in `slime repl --strict` exits non-zero.
  - `notebook edit` with syntax error or embedded `// @end-cell` fails without modifying the `.slime` file on disk.
  - Timeout on `sleep 30` + grandchild kills the process group within `< 5 s` with zero leaked PID on VM and native.
  - Shebang script with a type error on line `4` reports `:4:` verbatim; malformed `// @cell broken_header` fails loudly; `notebook replay --expect-digest deadbeef` fails loudly.
  - ASan+UBSan C driver confirms `max_bytes` overflow returns `14`, timeout returns `11`, and double-free returns `1`.

## R2 Review Fixes (`#1720`)

1. **`slime_cap_process.c` & `slime_child_scope.{h,c}`:** cut `-45` net C lines (`46,654 -> 46,609`, `+274` from `46,335`) by exporting `slime_child_scope_now_ms`/`slime_child_scope_make_pipe` and unifying `copy_pipe_buf`; replaced 256-slot table with dynamic realloc array; eliminated raw-pointer UAF via private copy freed with `slime_cap_process_free_buf`; fixed `poll()` error fallthrough to kill child and return `SLIME_CHILD_ERR_IO`; fixed trailing empty arg preservation (`b"\0"`, `b"a\0\0"`); explicitly noted Windows native `NotSupported (10)` in `contracts/v007_ops.toml`.
2. **`child_scope.rs`:** fixed trailing empty arg preservation (plus unit test), fixed `signal_group` retry across `/bin/kill` and `/usr/bin/kill`, and monitored `out_done`/`err_done` with post-exit grace + process-group kill even after parent exit so orphaned grandchildren holding pipes never hang or leak.
3. **`notebook.rs` & `commands/notebook/mod.rs`:** persisted and restored all cell `bindings` and `items` on snapshot reuse, parsed file-level preamble items outside `main()` and `preamble_hash` (also fixed `step_back` digest to include `preamble_hash`), made `collect_cell_defines` brace-depth-aware with item names, validated `render_updated_cell` in memory before writing to disk (rejecting embedded markers), and guarded `NaN`/`Inf` in ASCII/SVG plots.
4. **`session.rs`:** removed silent `Unit` array fallback, added `str` materialization to owned `String` (preserving `ty_src = "str"`), validated exact `i32` integer/range JSON decode, wrapped bare non-unit expressions in `export_slime`, made `parse_let_binding` depth-aware, and unified comment/string/char scanning in `skip_trivia_or_literal`.
5. **`commands/repl/mod.rs` & `scripting/mod.rs`:** space-safe `:grant fs <dir> [ro]` (optional quotes), EOF unclosed-delimiter error exit, unique `AtomicU64` + nanos temp binary name, and Unix `CommandExt::arg0(&prepared.path)`.

- **R3 Review Fixes (`#1757`):**
  1. **`crates/slime-cli/src/scripting/mod.rs`:** `materialize_script_manifest` now returns both `rewritten_toml` (for staging resolution) and `portable_toml` (un-rewritten relative dependency paths); `portable_lockfile` hashes `portable_toml` + staged sources via `slime_pkg::hash_package_sources` and replaces the root script entry's `sha256` and `source` (`sha256:...`), so relocating `<script>.slime` + `<script>.slime.lock` + relative deps succeeds under `--locked` while tampering with any script/manifest/dep still fails closed.
  2. **`crates/slime-cli/src/scripting/notebook.rs`:** `NotebookState::history` now stores `HistoryEntry { preamble_hash, cells }` (decoding legacy bare arrays cleanly on load), and `step_back` restores both `preamble_hash` and `cells` so stepping back after a preamble edit reproduces the exact prior `notebook_digest`.
  3. **`crates/slime-cli/tests/y08_scripting_e2e.rs`:** added relocation + relocated-script-tamper assertions to `script_locked_local_dep_spaces_effects_and_tamper_rejection` and preamble-edit `step-back` digest equality assertion to `r2_review_regressions_notebook_repl_arg0_and_orphan_grandchild`.

## Applicable Scorecard Rows

| Row | Status for Y08 | Notes |
| --- | --- | --- |
| A01 | Partial | Zero known Y08 defects across `115` passing checks (`y08_scripting_e2e` 7, `cli_command_goldens` 1, `d08_process_lifecycle` 3, `cli_registry_contract` 3, `slime-io` parity 4, `slime-mir` c01 5, `slime-cli` unit 87, 4 new command goldens, ASan+UBSan C driver) and 0 clippy warnings across 4 crates; cross-OS execution and pre-existing unrelated failures remain outside this Linux E2B run. |
| A23 | Open | Developer-study portion (≥20 first-time developers) is not run in this order. |
| A24 | Open | Full nine-journey adoption suite and second-team packages belong to downstream adoption orders. |
| A25 | Open | Peer-comparison benchmarks on two complete products are outside Y08 scope. |
| A26 | Partial | Effects and grants are surfaced identically across prompt, script, and native executable; unsafe/C boundary delta is explicitly ratcheted (`+274` lines total across `slime_cap_process.c` and `slime_child_scope.{h,c}`), and new Rust code uses `#![forbid(unsafe_code)]`. Independent team incident/rollback drill remains open. |

## Costs, Remaining Risks & Honest Unrun Gaps

- **REPL warm latency:** `median = 0.680 ms`, `max = 0.738 ms` on unoptimized debug `slime` (limit `< 20 ms`).
- **Runtime C line count:** `core = 4,151 / 4,151` (unchanged); `full = 46,609 / 46,609` (`+274` lines from `46,335`; ratchet tightened from R1's `46,654` to `46,609`).
- **Unused interactive runtime bytes:** `hello_dev` = `16,168 B`, `hello_rel` (stripped) = `14,408 B`, `nm_forbidden_hits = 0`.
- **Platform / unrun disclosures:**
  - Non-POSIX / Windows `slime_cap_process_child_run_piped` returns `NotSupported (10)`; Windows `Command` does not override `argv[0]` to `prepared.path` on `ScriptBackend::Native`. Windows x86-64, macOS ARM64/x86-64, and Linux ARM64 were not executed in this Linux x86-64 E2B run.
  - Notebook "replayed on another machine" was verified via clean-directory copy of the saved `.slime` file on the same Linux x86-64 host architecture; distinct-host/cross-arch replay remains unrun here.
  - Full `runtime/contracts/check_contracts.py` clang check requires `pkg-config sdl3`, which is absent in E2B `slime-linux-x64-v2`; `_budget_errors` and `c01_trusted_inventory` ran and passed cleanly.
- **Pre-existing unrelated failures on base `aefd1c00` (left untouched):**
  - `explain::tests::catalog_covers_all_compiler_error_codes_and_examples_compile` (91 missing codes, none from Y08).
  - `builtins_table_verify` (`sort_by_key` `E0310` x3, `expose_secret` `E0335` x2 — zero Y08 failures).
  - `cli_command_goldens::every_command_has_golden_help_and_output` (halts alphabetically at `expand` `memory_bytes` `25192` vs `10084`, before `notebook`/`repl`/`script`; all 4 new Y08 command goldens were verified directly via Python script and passed).

## Addendum — Windows Native `child_run_piped` & `argv[0]` (`v0.1.0/fix/y07-t02-y08-missing-functionality`)

- **Changes (`runtime/slime-rt-io/slime_cap_process.c`, `contracts/v007_ops.toml`, `crates/slime-cli/src/scripting/mod.rs`):**
  - Replaced the Win32 `return 10u;` (`NotSupported`) stub in `slime_cap_process_child_run_piped` with a full Win32 implementation using `CreatePipe`, non-inheritable parent handles via `SetHandleInformation`, a kill-on-close Job Object, `CreateProcessW` with quoted UTF-16 command line (`win_wch` / `win_build_cmdline`), and a deadlock-free `PIPE_NOWAIT` / `PeekNamedPipe` / `ReadFile` / `WriteFile` loop (R2: handles `WriteFile == TRUE && wr == 0` without checking stale `GetLastError()`, and clamps `DWORD wms` to `0xFFFFFFFEu`) enforcing `timeout_ms`, `max_bytes`, EOF, and cleanup. Net `runtime/` change: `-1` line (under the `46,397` ratchet).
  - Shared `append_pipe_bytes` across POSIX and Windows.
  - Updated `contracts/v007_ops.toml` doc for `child_run_piped` to `(POSIX and Windows native).`.
  - Passed Windows script `argv[0]` via `SLIME_SCRIPT_ARGV0` in `crates/slime-cli/src/scripting/mod.rs` (`#[cfg(windows)]`), read and immediately cleared in `win_parse_utf8_args()` via `SetEnvironmentVariableW(L"SLIME_SCRIPT_ARGV0", NULL)` so child subprocesses do not inherit it.
- **Verification (`Darwin arm64`, `rustc 1.100.1`, LLVM/Clang `23.1.8`):**

```sh
python3 runtime/contracts/check_contracts.py
clang -std=c11 -Wall -Wextra -Werror -DSLIME_HAS_CHILD_SCOPE -fsyntax-only runtime/slime-rt-io/slime_cap_process.c
cargo test --locked --offline --release -p slime-cli --test y08_scripting_e2e -- --test-threads=1
```

  - `check_contracts.py`: `contracts OK: 707 exported functions across 11 services; slime-rt-c 4151 / 8000 lines; ownership/errors/threads complete; C declarations compile; amalgamations, Slime binding, inventory and wrappers fresh`.
  - POSIX `clang -std=c11 -Wall -Wextra -Werror -DSLIME_HAS_CHILD_SCOPE -fsyntax-only`: **OK** (0 warnings).
  - `y08_scripting_e2e`: **7/7 ok** (`7.35s`).
- **Honest platform disclosure:** The `#ifdef _WIN32` `child_run_piped` loop and `#[cfg(windows)]` `SLIME_SCRIPT_ARGV0` env path could not be compiled or executed on this macOS ARM64 host (no Windows toolchain/runner locally); Windows CI / hardware execution remains open.
