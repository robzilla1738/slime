# R12 — Make text editing lossless

**Agent:** ginkgo  
**Base:** `v0.1.0/integration` at `74bc06813a22d9621bff6064cdd80d203bbb1ddd`  
**Work branch:** `v0.1.0/work/R12-make-text-editing-lossless`  
**Failing regression commit:** `721b69a8941872ebf4817ea723502c7797e1aa6f`  
**Code revision tested:** `72c91e55838e20435ff86030a16177ea05e8a00e`

## Machine and tools

- macOS 27.3 on ARM64 (Apple silicon), Darwin 27.3.0
- Homebrew LLVM/Clang/LLD 23.1.8 (`clang` from `/opt/homebrew/opt/llvm/bin`)
- Rust 1.99.1, Cargo 1.99.1, Node 25.6.1, Python 3.14.6
- AddressSanitizer + UndefinedBehaviorSanitizer + LeakSanitizer for C checks
- `SLIME_ENFORCE_TIMING=0`, target directory on `/Volumes/1TB` via `.swarm/env-ssd.sh`

## What changed

- `runtime/slime-rt-desktop/slime_desktop_v1.c` / `.h`:
  - Complete RFC 3629 UTF-8 validation (overlongs, surrogates, out-of-range,
    truncation, stray continuations) on clipboard reads and writes.
  - Clipboard capacity is explicit: `SLIME_DESKTOP_CLIPBOARD_MAX = 64 MiB` of
    UTF-8 bytes. Too-small reads write nothing, return the full required text
    byte length and `SLIME_IO_ERR_LIMIT_EXCEEDED`; above-limit and invalid
    UTF-8 return clear errors. Successful copies are exact and NUL-terminated.
  - File display names are dynamic UTF-8 strings; `name_buf` truncation stops on
    a scalar boundary and full names are available through
    `slime_desktop_file_display_name`.
  - Save handles stage writes in a sibling `.slime-save-<pid>-<seq>-<try>.tmp`
    file in the granted file's directory. `close` flushes (`fsync`), closes,
    atomically renames over the granted target and syncs the parent directory;
    failed writes/fsync/rename discard the temp and return the error. Destroy or
    abandonment discards staged data. Replay saves stage in memory and commit
    only on a successful `close`.
  - `SLIME_DESKTOP_TEST_HOOKS`-guarded test hooks add direct path grants and
    deterministic fault/crash points (`write:N`, `fsync`, `before_rename`,
    `after_rename`, short-write chunking, injected `ENOSPC`/fsync/rename
    failures). Production builds contain none of these hooks.
- `runtime/slime-rt-desktop/slime_cap_desktop.c`:
  - `slime_cap_desktop_clipboard_get` retries with the full required length and
    returns `LIMIT_EXCEEDED` for text above 64 MiB; `clipboard_set` enforces the
    same limit.
  - Dialog grants cache the full picked display name; `event_text()` exposes
    that name immediately after a successful dialog until the next event.
- `apps/notes/src/main.slime` / `notes.slime` / `apps/notes/slime.lock`:
  - Open reads in 1 MiB chunks until EOF, validates complete UTF-8 and reports
    an explicit 64 MiB file limit or read failure without replacing the current
    document. Loaded/saved documents keep the picked display name.
  - Save clears dirty state only after `write` and `close` both succeed; a
    failed save keeps the original text, name and dirty state and reports it.
  - New, Open (after a file is picked), and window Close ask before replacing
    unsaved work with Save / Discard / Cancel. Save cancels or failures abort
    the pending action; Save success continues New/Open/Close.
- `std/ui.slime`: adds `ConfirmState` / `ConfirmChoice` and
  `UiFrame.confirm_dialog` with named `Save`, `Discard`, `Cancel` buttons and
  Escape-to-cancel, plus a unit test for all three choices.
- Tests: `runtime/slime-rt-desktop/test_desktop_lossless.c` (C runtime,
  boundaries, faults, crash sweep), `crates/slime-cli/tests/r12_notes_lossless.rs`
  (native Notes replay close confirmation), new Slime tests in
  `apps/notes/src/notes.slime` and `std/ui.slime`. No existing test was
  weakened or removed.

## Proof: failing before the fix

Committed failing regression test `721b69a8` (clipboard boundaries and replay
save staging; the full real-file/fault sections are enabled with the test
hooks added by the fix):

```sh
clang -std=c11 -Wall -Wextra -pthread \
  runtime/slime-rt-desktop/test_desktop_lossless.c \
  runtime/slime-rt-desktop/slime_desktop_v1.c \
  runtime/slime-rt-desktop/slime_cap_desktop.c \
  runtime/slime-rt-desktop/slime_a11y_v1.c -lm -o "$TMP/lossless_before"
"$TMP/lossless_before"
```

Observed before (exit 1, 74 failures):

```
FAIL ... boundary roundtrip n=4096 kind=1 st=0 got=4095
FAIL ... boundary roundtrip n=4097 kind=2 st=0 got=4095
FAIL ... too small status=0 required=...
FAIL ... desktop invalid set st=0
FAIL ... write must not commit before close (len=18)
LOSSLESS_FAIL failures=74
```

Audit headless clipboard fixture before:

```sh
clang -std=c11 -pthread docs/v0.1.0/evidence/0.0.10/clipboard.c \
  runtime/slime-rt-desktop/slime_desktop_v1.c \
  runtime/slime-rt-desktop/slime_cap_desktop.c \
  runtime/slime-rt-desktop/slime_a11y_v1.c -lm -o "$TMP/clipboard_before"
SLIME_DESKTOP_HEADLESS=1 "$TMP/clipboard_before"
```

```
sent=4095 received=4095 status=0 exact=1
sent=4096 received=4095 status=0 exact=0
sent=4097 received=4095 status=0 exact=0
exit=1
```

## Proof: passing after the fix

All commands below were run from the worktree with `.swarm/env-ssd.sh` loaded
and `SLIME` set to the debug `slime` binary built from `72c91e55`.

### C runtime lossless suite (with test hooks, production build, sanitizers, SDL compile)

```sh
clang -std=c11 -Wall -Wextra -Werror -DSLIME_DESKTOP_TEST_HOOKS -pthread \
  runtime/slime-rt-desktop/test_desktop_lossless.c \
  runtime/slime-rt-desktop/slime_desktop_v1.c \
  runtime/slime-rt-desktop/slime_cap_desktop.c \
  runtime/slime-rt-desktop/slime_a11y_v1.c -lm -o "$TMP/lossless_hooks"
"$TMP/lossless_hooks"

clang -std=c11 -Wall -Wextra -Werror -pthread \
  runtime/slime-rt-desktop/test_desktop_lossless.c \
  runtime/slime-rt-desktop/slime_desktop_v1.c \
  runtime/slime-rt-desktop/slime_cap_desktop.c \
  runtime/slime-rt-desktop/slime_a11y_v1.c -lm -o "$TMP/lossless_prod"
"$TMP/lossless_prod"

clang -std=c11 -Wall -Wextra -Werror -DSLIME_DESKTOP_TEST_HOOKS \
  -fsanitize=address,undefined -fno-omit-frame-pointer -pthread \
  runtime/slime-rt-desktop/test_desktop_lossless.c \
  runtime/slime-rt-desktop/slime_desktop_v1.c \
  runtime/slime-rt-desktop/slime_cap_desktop.c \
  runtime/slime-rt-desktop/slime_a11y_v1.c -lm -o "$TMP/lossless_asan"
ASAN_OPTIONS=detect_leaks=1 "$TMP/lossless_asan"

clang -std=c11 -Wall -Wextra -Werror -DSLIME_HAS_SDL3 -I/opt/homebrew/include \
  -c runtime/slime-rt-desktop/slime_desktop_v1.c -o "$TMP/desktop_sdl.o"
clang -std=c11 -Wall -Wextra -Werror -DSLIME_HAS_SDL3 -I/opt/homebrew/include \
  -c runtime/slime-rt-desktop/slime_cap_desktop.c -o "$TMP/cap_sdl.o"
```

Observed: `LOSSLESS_OK` (exit 0) for hooks, production and ASan/UBSan/LSan;
`SDL_COMPILE_OK`; hooks test wall time 9.61 s (1.87 s user).

Coverage in `test_desktop_lossless.c`:

- Clipboard round trips with 0–64 MiB text, multibyte `é`, `東`, `🚀`
  endings at 4094–4098, 65535–65537, 1 MiB±1, 16 MiB±1, 64 MiB−1 and 64 MiB;
  exact 64 MiB succeeds; 64 MiB+1 returns `LIMIT_EXCEEDED`; invalid UTF-8
  sequences (overlong 2/3/4, surrogate, >U+10FFFF, truncated 2/3/4, stray
  continuation, 0xFF) return `INVALID_INPUT` and leave the previous clipboard
  unchanged. Direct desktop too-small read returns `LIMIT_EXCEEDED`, required
  length and leaves destination sentinel bytes untouched.
- Replay save writes do not replace the previous saved bytes until a successful
  close; abandoned handles leave old bytes; failed writes leave old bytes.
- Real-file grants: sibling temp exists during write, target remains old until
  close, close renames atomically, no temp remains; read exact at
  4 MiB−1 / 4 MiB / 4 MiB+1; atomic save of 4 MiB+1 exact; Unicode long names
  and valid UTF-8 truncation; short writes (`WRITE_CHUNK=1`), injected disk full
  (`FAIL_WRITE_AFTER=8`), injected fsync/rename failure, abandoned save, real
  `RLIMIT_FSIZE` EFBIG, and SIGKILL at every write chunk plus `fsync`,
  `before_rename`, `after_rename` (target always whole old or whole new).
- Production suite (without `SLIME_DESKTOP_TEST_HOOKS`) exercises the same
  clipboard/replay/Unicode-name checks without any test grant API.

Existing desktop core contract still passes:

```sh
clang -std=c11 -Wall -Wextra -Werror -pthread \
  runtime/slime-rt-desktop/test_slime_desktop_v1.c \
  runtime/slime-rt-desktop/slime_desktop_v1.c \
  runtime/slime-rt-desktop/slime_cap_desktop.c \
  runtime/slime-rt-desktop/slime_a11y_v1.c -lm -o "$TMP/desktop_core"
"$TMP/desktop_core"
```

Observed: `CORE_CONTRACT_OK` (exit 0), including default-deny and stale-handle
checks.

Audit headless clipboard fixture after:

```sh
clang -std=c11 -pthread docs/v0.1.0/evidence/0.0.10/clipboard.c \
  runtime/slime-rt-desktop/slime_desktop_v1.c \
  runtime/slime-rt-desktop/slime_cap_desktop.c \
  runtime/slime-rt-desktop/slime_a11y_v1.c -lm -o "$TMP/clipboard_after"
SLIME_DESKTOP_HEADLESS=1 "$TMP/clipboard_after"
```

```
sent=4095 received=4095 status=0 exact=1
sent=4096 received=4096 status=0 exact=1
sent=4097 received=4097 status=0 exact=1
exit=0
```

### Slime tests and native Notes build

```sh
"$SLIME" test apps/notes
"$SLIME" test std/ui.slime
"$SLIME" check std/ui.slime
"$SLIME" build apps/notes --release --out "$TMP/notes_out"
"$TMP/notes_out/notes" --self-test
SLIME_DESKTOP_HEADLESS=1 "$TMP/notes_out/notes" --window-test
"$SLIME" check --locked apps/notes
```

Observed:

- `apps/notes`: 3 passed, 0 failed (menu/runtime test; unsaved New/Open/Close
  Save/Discard/Cancel dirty-state test; 4095/4096/4097 byte paste ending in
  `東` and `🚀`).
- `std/ui.slime`: 6 passed, 0 failed; `check` 0 errors, 0 warnings.
- Notes release build passed; `--self-test` passed (including dirty New Escape
  Cancel, Discard, save-continuation New, failed-save preserves dirty/name);
  headless `--window-test` passed; `check --locked apps/notes` passed after the
  lockfile hash was refreshed for the edited source.
- Notes macOS ARM64 release binary: 225,400 bytes. No guarded binary in
  `tools/ci_perf_baseline.json` was changed by this order.

### Native integration and replay tests

```sh
cargo test --locked -p slime-cli --test r12_notes_lossless --test ticket28_stage_c
```

Observed:

- `r12_notes_lossless`: 1 passed — native Notes replay types `draft`, sends
  Close (dirty confirmation), presses Escape (cancel), types `X`, sends Close
  again and clicks Discard; final note text is `draftX` and window exits.
- `ticket28_stage_c`: 3 passed — existing Notes/Dispatch check, test, native
  build, denied/headless window modes and typing replay remain green.

### Plan check

```sh
python3 docs/v0.1.0/swarm.py verify
```

Observed: `Valid plan with 177 work orders, 45 gates and 28 inherited tickets.
427 source items traced, none left over.`

## What is still not true / open

- **External hardware check (required by R12):** a Mac with a physical keyboard
  and a second input language for the final paste/typing check was not available
  to this agent. The order stays open for that check.
- Real OS file picker/overwrite-sheet interaction on macOS, Linux and Windows
  was not driven physically; runtime file dialogs were tested through replay
  grants and the headless provider, and the SDL path was compile-checked with
  SDL3 headers. Linux/Windows execution of the new runtime code was not run
  here (macOS ARM64 only).
- Disk-full and interrupted saves were exercised with deterministic write,
  `ENOSPC`, fsync/rename fault hooks, real `RLIMIT_FSIZE` EFBIG, and SIGKILL at
  each save write/fsync/rename stage; an actual full physical filesystem and
  power-loss/filesystem-journal crash were not used. A SIGKILL can leave the
  hidden sibling `.slime-save-*.tmp` behind; the granted target remains the
  whole old or whole new file.
- Notes gets the selected display basename through `event_text()` immediately
  after a successful dialog because the current public `PickedFile` contract
  has no name accessor and `contracts/v007_ops.toml` is held by another order.
  The behavior is implemented and documented in the runtime/cap bridge; a
  first-class contract method would be cleaner but is outside this order's
  claimed files.
- VM/JIT `Desktop` memory-provider code (`crates/slime-cli/src/cap_providers.rs`)
  was not changed; the clipboard/file lossless guarantees are verified on the
  native C runtime and the Notes/UI Slime tests. No full-workspace test or full
  `tools/ci.sh` run was claimed for this order.


## Wave 2G addendum — `PickedFile.display_name`

- **Added `PickedFile.display_name(self) -> Result<String, IoError>`** across `contracts/v007_ops.toml`, `crates/slime-mir/src/trusted/{audit.rs,inventory.tsv,inventory.tsv.gz}`, `crates/slime-llvm/src/calls/{cap_symbols.rs,cap_call.rs}`, `crates/slime-cli/src/cap_providers.rs` (`HeadlessPickedFile::display_name`), `runtime/slime-rt-desktop/{slime_cap_desktop.c,test_desktop_lossless.c}`, `runtime/slime_runtime_contracts.h`, and `runtime/slime-rt-bindings/src/lib.slime`.
- Reuses the existing `slime_desktop_file_display_name` in `runtime/slime-rt-desktop/slime_desktop_v1.c` (zero edits to `slime_desktop_v1.c`), returning a caller-freed copy via `slime_cap_desktop_free_buf`.
- **Verification (macOS ARM64):** `crates/slime-cli/tests/w2g_s05_r12_y05_e2e.rs::r12_picked_file_display_name_typechecks_and_runs_headless` **PASS** (returns `"report.txt"` from `"/tmp/dir/report.txt"` and passes `slime check`); `runtime/contracts/check_contracts.py` **OK** (`710` exported functions).
