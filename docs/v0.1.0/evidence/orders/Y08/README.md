# Y08 Evidence · Bring scripting and automation into the toolchain

- **Order:** `Y08` ([work/Y08.md](../../work/Y08.md))
- **Branch:** `v0.1.0/work/Y08-bring-scripting-and-automation-into-the`
- **Base revision:** `aefd1c005f5229a96f7e0a4e490e9ee014c87a7c` (`origin/v0.1.0/integration`, frozen during `#1655` qualification)
- **Submitted commit:** recorded on the PR and `v0.1.0/ledger`
- **Verification host:** Linux `x86_64` (E2B `slime-linux-x64-v2`), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang version 23.1.8 (++20261215074230+8bd1f7f0e771-1~exp1~20261215074251.108)` (`--jobs 4`, sandbox `i7uk0qva9ysa56d1xrsf8`, auto-killed)

## Scope & Implementation

Diff size: `10` modified tracked files (`+614 / -39`) plus `24` new files (8 Rust source files + 1 E2B/E2E integration test + 15 CLI command golden files + this evidence record). Zero `Cargo.*` edits, zero `crates/slime-vm` edits (released for `G07`), zero `unsafe` in new Rust code (`#![forbid(unsafe_code)]`), zero `.unwrap()` in production/new code.

1. **Structured deadlock-free subprocess pipes & scoped children (`slime-io`, `runtime/slime-rt-io`, `contracts`, `slime-llvm`, `slime-cli`):**
   - `crates/slime-io/src/os.rs`: fixed `OsProcess::run` large-pipe deadlock using `std::thread::scope` with concurrent stdin writer and stdout/stderr readers, ignoring `BrokenPipe` so child exit code and stderr remain intact.
   - `runtime/slime-rt-io/slime_cap_process.c`: extracted shared `build_child_argv` and added `slime_cap_process_child_run_piped`, `slime_cap_process_child_pipe_exit_code`, `slime_cap_process_child_pipe_stdout`, `slime_cap_process_child_pipe_stderr`, and `slime_cap_process_child_pipe_free` (POSIX `poll()` non-blocking I/O, `FD_CLOEXEC`, thread-safe `pthread_sigmask` + `sigtimedwait`/`sigwait` `SIGPIPE` suppression, `max_bytes` cap returning `14`, timeout calling `slime_child_scope_kill` and returning `11`, non-POSIX returning `10`). Net runtime lines: `core = 4,151 / 4,151`, `full = 46,654 / 46,654` (`+319` lines from `46,335`; ratchets bumped identically in `runtime/contracts/check_contracts.py` and `crates/slime-mir/src/trusted/mod.rs` from `46,350` to `46,654`).
   - `contracts/v007_ops.toml`: upgraded `child_scope_open`, `child_spawn`, `child_wait`, `child_kill`, `child_scope_close` to `targets = ["vm", "jit", "native"]`; added `child_run_piped`, `child_pipe_exit_code`, `child_pipe_stdout`, `child_pipe_stderr`, `child_pipe_free` across `vm`, `jit`, and `native`.
   - `crates/slime-llvm/src/calls/{cap_symbols,cap_call}.rs`: wired the new pipe symbols (`driver.rs` already links `slime_child_scope` for any `slime_cap_process_child_*` symbol).
   - `crates/slime-cli/src/child_scope.rs` (`493` L, `#![forbid(unsafe_code)]`) & `crates/slime-cli/src/cap_providers.rs`: process-group isolation (`process_group(0)` + `-<pgid>` kill fallback), concurrent bounded readers/writer with post-join overflow check, global `cancel_all_scopes`, and `RunIoConfig::process_args` wired for `RealOs` (denied in `Memory`, `Recorded`, `Failing`, and `TestSandbox`).
2. **Shared scripting, REPL, and snapshot-notebook engine (`crates/slime-cli/src/scripting/`):**
   - `mod.rs` (`890` L): `strip_shebang` (replaces `#!` with `//` preserving byte offsets and line numbers), `//! ```slime.toml` / `//! ```toml` manifest header parser, portable `<script>.lock` normalization (relative `path:` or `sha256:`, no host absolute paths), lockfile verification via `slime_pkg::verify_lockfile_for_target`, static effect reporting (`slime_mir::tree_shake` + `f.needs.caps` + lockfile), grant parsing/validation/JSON, `run_script` preserving `i32`/`Result<T, E>`/`Unit` exit semantics and `process_args` across VM/JIT/Native, and `compile_script_executable` reusing `slime_llvm` directly (`O0`/`Oz`/`O3` + strip on release).
   - `session.rs` (`1,146` L): name-indexed portable `TypedVal` with IEEE bit-exact `F32`/`F64`, canonical JSON + SHA-256 digest, `probe_type` via `slime_lower::compile_source_with_edition` + `check.expr_types` + `ty.display(&hir)`, `ReplSession` with live binding injection, `uses { ... }` enforcement, `:undo` snapshots, `export_slime`, lexer-aware identifier collection, and delimiter balance.
   - `notebook.rs` (`743` L): `// @cell id=... [title="..."] [view=auto|value|table|plot]` / `// @end-cell` parser (plain valid `.slime` file) and DAG dependency builder, `<file>.nbstate` JSON sidecar with history stack, selective snapshot reuse vs dependent-only rerun, multi-statement cell splitting with rollback on failure, `step_back`, `update_cell_in_file`, and deterministic ASCII table + SVG/ASCII plot renderers.
3. **CLI commands & goldens (`crates/slime-cli/src/commands/`, `crates/slime-cli/tests/golden/`):**
   - Added `repl` (order `140`, `407` L), `script` (order `141`, `332` L), `notebook` (order `142`, `293` L), and `completions` (order `143`, `196` L, generated dynamically from `COMMANDS` for `bash`, `zsh`, `fish`, and `powershell`).
   - Updated `crates/slime-cli/tests/golden/help.txt` and added golden specs under `crates/slime-cli/tests/golden/commands/{repl,script,notebook,completions}/`.
   - Added `crates/slime-cli/tests/y08_scripting_e2e.rs` (`651` L, 6 end-to-end tests).

## Verification Commands & Observed Results (E2B `slime-linux-x64-v2`, `rustc 1.101.0`, `clang 23.1.8`)

```text
python3 -c 'import sys, pathlib; sys.path.insert(0, "runtime/contracts"); import check_contracts; e = check_contracts._budget_errors(pathlib.Path(".")); print(e); assert not e'
  -> budget_errors: []  (core=4151/4151, full=46654/46654)

clang -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -Wall -Wextra -Werror \
  -pthread -DSLIME_HAS_CHILD_SCOPE -Iruntime/slime-rt-io -Iruntime/slime-rt-io/lifecycle \
  runtime/slime-rt-io/slime_cap_process.c \
  runtime/slime-rt-io/lifecycle/slime_child_scope.c \
  runtime/slime-rt-io/lifecycle/slime_lifecycle.c \
  /tmp/test_y08_pipes_asan.c -o /tmp/test_y08_pipes_asan && /tmp/test_y08_pipes_asan
  -> PASS_Y08_PIPES_ASAN_UBSAN  (0 warnings; 256 KiB round-trip, early-exit SIGPIPE-safe exit 42 + separate stderr, max_bytes -> 14, timeout -> 11, double-free -> 1)

cargo test -p slime-cli --test y08_scripting_e2e -- --nocapture
  -> repl_warm_latency_ms median=0.628 max=0.700
  -> ok. 6 passed; 0 failed; 0 ignored; 0 measured; finished in 3.85s

cargo test -p slime-cli --test cli_command_goldens global_help_and_version_match_goldens
  -> ok. 1 passed; 0 failed; 0 ignored; 1 filtered out; finished in 0.02s

cargo test -p slime-cli --test d08_process_lifecycle
  -> ok. 3 passed; 0 failed; 0 ignored; 0 measured; finished in 0.62s

cargo test -p slime-cli --test cli_registry_contract
  -> ok. 3 passed; 0 failed; 0 ignored; 0 measured; finished in 0.14s

4 new command goldens (repl, script, notebook, completions; --help + output/json exact match with elapsed_ms normalized):
  -> GOLDEN_OK: repl
  -> GOLDEN_OK: script
  -> GOLDEN_OK: notebook
  -> GOLDEN_OK: completions

cargo clippy -p slime-io -p slime-llvm -p slime-mir -p slime-cli --no-deps --all-targets -- -D warnings
  -> Finished `dev` profile [unoptimized] target(s) in 31.75s  (0 warnings, 0 errors)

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
  -> ok. 86 passed; 0 failed; 0 ignored; 1 filtered out; finished in 10.59s
```

### Passing & Failing Controls

- **Passing controls:**
  - `script_locked_local_dep_spaces_effects_and_tamper_rejection`: local dependency in `./deps/report fmt` locked into a portable `repo report.slime.lock` (no host absolute path), effect report includes `Process`, and `"path with spaces:43"` matches across VM, JIT, and standalone `--release` native executable.
  - `return_exit_and_grant_parity_across_repl_script_and_executable`: `main() -> i32` exits `7`, `Result<i32, str>` `Err("malformed record")` exits `1` with stderr message, and `Fs` grants match identically across REPL, script, and native executable (no grant -> `READ_DENIED` / exit `3`; `--grant-fs --grant-fs-ro` -> `READ_OK` + `WRITE_DENIED` / exit `2`; RW -> `READ_OK` + `WRITE_OK` / exit `0`).
  - `structured_large_pipes_failed_child_and_timeout_kills_descendants`: 256 KiB round-trip through `/bin/cat` (> 64 KiB OS pipe buffer) succeeds without deadlock across VM, JIT, and native; failing child preserves exit code `42`, `OUT_LINE` on stdout, and `ERR_LINE` on stderr; early-exit child ignoring 256 KiB stdin is verified `SIGPIPE`-safe under ASan+UBSan.
  - `zero_shipped_bytes_for_interactive_runtime_and_shell_completions`: `hello_dev` (`16,168 B`) and stripped `hello_rel` (`14,408 B`) link zero unused interactive runtime symbols (`nm_forbidden_hits=0`); `bash`, `zsh`, `fish`, and `powershell` completions cover `repl`, `script`, `notebook`, `completions`, `run`, `build`, and `check`, and `bash -n` accepts the generated Bash script.
  - `notebook_snapshots_selective_rerun_step_back_plots_tables_and_replay`: plain `.slime` notebook passes `slime check` and `slime run`, renders `<svg` plot + `#` ASCII plot + `|` ASCII table, edits `scale` and reruns only `scale` + `scaled` while reusing snapshots for `data` + `label`, steps back to exact `digest1`, and replays the saved `.slime` file in a clean directory to exact `digest2`.
  - `repl_warm_latency_and_shebang_error_line_and_bad_notebook_controls`: 20-line REPL session measures `median = 0.628 ms`, `max = 0.700 ms` (unoptimized debug build, well below the `< 20 ms` limit); data + model dot-product notebook replays in a clean directory with `score = 300`.
- **Failing controls:**
  - Tampered local dependency fails closed under `slime script run --locked` with a lockfile/hash mismatch error.
  - Undeclared `Fs` effect in `slime repl --strict` exits `1`.
  - Timeout on a `sleep 30` child + background grandchild kills the process group within `< 5 s` with zero leaked descendant PID on both VM and native.
  - Shebang script with a type error on line `4` reports `:4:` verbatim.
  - Malformed `// @cell broken_header` fails loudly under `slime notebook inspect`.
  - `slime notebook replay --expect-digest deadbeef` fails loudly.
  - ASan+UBSan C driver confirms `max_bytes` overflow returns `14`, timeout returns `11`, and double-free returns `1`.

## Bugs Caught & Fixed During Verification

1. **`crates/slime-cli/src/child_scope.rs`:** moved overflow check after `out_reader.join()` so fast-exiting children that overflow the pipe cap cannot race past the overflow flag.
2. **`crates/slime-cli/src/scripting/session.rs`:** replaced unsupported `-> _` return inference with `probe_type` using `compile_source_with_edition` + `check.expr_types.get(&init.id)` + `ty.display(&hir)`; moved `self.cell_counter += 1` before borrowing `self` in `referenced_bindings`.
3. **`crates/slime-cli/src/scripting/notebook.rs`:** added `split_top_level_statements` with rollback for multi-`let` cells; extracted `struct PendingCell` to satisfy `clippy::type-complexity` under `-D warnings`.
4. **`crates/slime-cli/tests/y08_scripting_e2e.rs`:** fixed two test-fixture syntax errors (`println(f"...")` -> `println("...")`, `Fs.write_bytes` -> `Fs.write_atomic`) and added stdout/stderr context on `script compile` assertions.

## Applicable Scorecard Rows

| Row | Status for Y08 | Notes |
| --- | --- | --- |
| A01 | Partial | Zero known Y08 defects across `113` passing tests (`y08_scripting_e2e` 6, `cli_command_goldens` 1, `d08_process_lifecycle` 3, `cli_registry_contract` 3, `slime-io` parity 4, `slime-mir` c01 5, `slime-cli` unit 86, 4 new command goldens, ASan+UBSan C driver) and 0 clippy warnings across 4 crates; cross-OS execution and pre-existing unrelated failures remain outside this Linux E2B run. |
| A23 | Open | Developer-study portion (≥20 first-time developers) is not run in this order. |
| A24 | Open | Full nine-journey adoption suite and second-team packages belong to downstream adoption orders. |
| A25 | Open | Peer-comparison benchmarks on two complete products are outside Y08 scope. |
| A26 | Partial | Effects and grants are surfaced identically across prompt, script, and native executable; unsafe/C boundary delta is explicitly ratcheted (`+319` lines in `slime_cap_process.c`), and new Rust code uses `#![forbid(unsafe_code)]`. Independent team incident/rollback drill remains open. |

## Costs, Remaining Risks & Honest Unrun Gaps

- **REPL warm latency:** `median = 0.628 ms`, `max = 0.700 ms` on unoptimized debug `slime` (limit `< 20 ms`).
- **Runtime C line count:** `core = 4,151 / 4,151` (unchanged); `full = 46,654 / 46,654` (`+319` lines in `runtime/slime-rt-io/slime_cap_process.c`; ratchet bumped from `46,350` to `46,654`). Note the repository's whole-runtime `46,654` line count remains governed under `C01`.
- **Unused interactive runtime bytes:** `hello_dev` = `16,168 B`, `hello_rel` (stripped) = `14,408 B`, `nm_forbidden_hits = 0`.
- **Platform / unrun disclosures:**
  - Non-POSIX / Windows `slime_cap_process_child_run_piped` returns `NotSupported (10)`; Windows x86-64, macOS ARM64/x86-64, and Linux ARM64 were not executed in this Linux x86-64 E2B run.
  - Notebook "replayed on another machine" was verified via clean-directory copy of the saved `.slime` file on the same Linux x86-64 host architecture; distinct-host/cross-arch replay remains unrun here.
  - Full `runtime/contracts/check_contracts.py` clang check requires `pkg-config sdl3`, which is absent in E2B `slime-linux-x64-v2`; `_budget_errors` and `c01_trusted_inventory` ran and passed cleanly.
- **Pre-existing unrelated failures on base `aefd1c00` (left untouched):**
  - `explain::tests::catalog_covers_all_compiler_error_codes_and_examples_compile` (91 missing codes, none from Y08).
  - `builtins_table_verify` (`sort_by_key` `E0310` x3, `expose_secret` `E0335` x2 — zero Y08 failures).
  - `cli_command_goldens::every_command_has_golden_help_and_output` (halts alphabetically at `expand` `memory_bytes` `25192` vs `10084`, before `notebook`/`repl`/`script`; all 4 new Y08 command goldens were verified directly via Python script and passed).
