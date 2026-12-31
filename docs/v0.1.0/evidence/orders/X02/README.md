# X02 — Make Notes a reference desktop app

**Agent:** `x02-builder`
**Base commit:** `a90e97577aec4b2b6c5d2cb9b7cf468912ec8da6` (`origin/v0.1.0/integration` at claim; re-checked against latest `origin/v0.1.0/integration` before R2 push)
**Work branch:** `v0.1.0/work/X02-make-notes-a-reference-desktop-app`
**Status:** Round 2 fixes verified and submitted for independent re-review (`X02.external` hardware item remains open)

## Machine and tools

- macOS `27.3.1` (`26C91`), `Darwin 27.3.0 arm64`
- `Apple clang version 21.0.0 (clang-2100.5.3.3)`
- `SDL3 3.4.22`, `SDL3_ttf 3.2.2`
- `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- `Python 3.15.3`, `Node v26.15.1`
- Sanitizers: AddressSanitizer + UndefinedBehaviorSanitizer (`detect_leaks=1` / LeakSanitizer is unsupported by Apple clang on macOS and was omitted)
- Cargo build settings: `CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 nice -n 10`

## What changed

### Desktop C runtime (`runtime/slime-rt-desktop/`)
- `slime_desktop_v1.h`: added `SLIME_DESKTOP_QUEUE_MAX = 4096u` and appended 7 trailing stats fields to `slime_desktop_stats_t` (`queue_depth`, `queue_capacity`, `queue_high_water`, `queue_coalesced`, `queue_rejected`, `active_grants`, `has_recovery`). Zero new exported C functions; `slime_desktop_event_t` 224-byte `SLMD` layout unchanged.
- `parts/slime_desktop_v1/01_prelude_helpers.inc`: added `MAX_GRANTS`, `SLMG` grant magic, `SLMR` recovery magic, read/write grant flags, grant/recovery fields, per-window `pending_drop_path` on `win_slot_t`, verbatim `replay_evs` cursor on `slime_desktop_v1`, and shared `path_basename` (handles `/` and `\`).
- `parts/slime_desktop_v1/02_replay_queue.inc`: replaced unbounded queue growth with a bounded ring buffer capped at `SLIME_DESKTOP_QUEUE_MAX` (4096), adjacent-only `MOUSE_MOVE` coalescing (updates `x,y`, accumulates `dx,dy`, increments `q_coalesced`, never reorders across clicks/keys/edits), overflow rejection (`-2` -> `SLIME_IO_ERR_LIMIT_EXCEEDED`, never drops or reorders earlier edits), and `queue_room` used in both `queue_push` and `queue_text_tail`.
- `parts/slime_desktop_v1/04_sdl_helpers.inc`: shared strict `utf8_decode` validating continuation bytes across 2-, 3-, and 4-byte sequences; `has_rtl_codepoint` matches BMP and supplementary RTL scripts (`U+10800..U+10FFF`, `U+1E800..U+1EFFF`); added Chinese fallback fonts (`PingFang.ttc`, `STHeiti Light.ttc`, `msyh.ttc`, `NotoSansSC`/`wqy-zenhei.ttc`); added `close_font_entry` + FIFO eviction at `MAX_FONTS`; pre-checked `queue_room(ctx, chunks)` in `queue_text_tail`; populated `out->modifiers` on mouse down/up; stored single-shot `w->pending_drop_path` per window on `SDL_EVENT_DROP_FILE`.
- `parts/slime_desktop_v1/05_public_lifecycle.inc`: initialized/destroyed app-scoped state store on headless/replay/SDL (never denied); `slime_desktop_create_replay` validates `SLMD` (bounded by `MAX_REC_BYTES + 12`) and copies events verbatim into `ctx->replay_evs` with zero 4,096 cap and zero `MOUSE_MOVE` coalescing; freed `ctx->replay_evs` on destroy; mapped queue overflow to `SLIME_IO_ERR_LIMIT_EXCEEDED`.
- `parts/slime_desktop_v1/06_window_events.inc`: `set_scale` updates `slime_a11y_set_root_bounds`; `get_stats` populates live queue/grant/recovery telemetry; `slime_desktop_close` frees `w->pending_drop_path`; `next_event` clears `w->pending_drop_path` per window, pops `queue_pop` first, then `ctx->replay_evs` verbatim.
- `parts/slime_desktop_v1/07_pacing_clipboard.inc`: when `ctx->sdl_ready && !SDL_HasClipboardText()`, returns `""` instead of stale `ctx->clipboard`.
- `parts/slime_desktop_v1/08_picker_files.inc`:
  - Fixed `sync_parent_dir` for relative paths (`"."`); added `flush_fd_durable` (`F_FULLFSYNC` on macOS with `fsync` fallback).
  - Implemented recursive `ensure_dir_exists` (`mkdir -p` style) and fixed `tmp.fd` leak on `flush_fd_durable` failure in `write_file_atomic`.
  - Implemented checksummed `"SLMG"` persistent revocable grant store (scoped read/write/readwrite, no raw OS paths leaked, canonicalized paths via `realpath` + parent-dir fallback so `/dir/a.txt` and `/dir/./a.txt` share one grant, `utf8_valid_no_nul` rejecting embedded `\0`, duplicate ID/path and empty name/path rejection on load, `SLIME_IO_ERR_LIMIT_EXCEEDED` on 65th grant, error propagation and state rollback on `grant_save`/`grant_revoke_spec` failures, live-handle revocation checks).
  - `slime_desktop_file_read` opens POSIX files with `O_RDONLY | O_NONBLOCK | O_CLOEXEC`, verifies `fstat` `S_ISREG`, then `fdopen` (prevents blocking on FIFOs/pipes).
  - Implemented checksummed UTF-8/no-NUL `"SLMR"` atomic crash-recovery draft store; wired reserved filters `"slime:grants"`, `"slime:grant-revoke"`, and `"slime:recovery"` (refused on denied backend, checked before replay queues).
- `parts/slime_desktop_v1/09_drawing_text_capture.inc`, `slime_a11y_v1.h`, `slime_cap_desktop.c`: kept ZWJ emoji sequences, `U+FE0F`, skin tones, regional indicators, and keycaps (`[0-9#*] U+FE0F? U+20E3`) unbroken in `next_emoji_run`; fixed dead `dy` centering in `draw_text_run`; reused shared `utf8_decode` and `close_font_entry`; exposed `event_u32` indices `14..20` via `slime_desktop_get_stats`.
- `slime_desktop_v1.c`: regenerated via `python3 runtime/tools/amalgamate.py --write`.

### Standard UI (`std/ui.slime`, standalone — zero `use std.*`)
- Added `TextBoxState.{set_cursor_at, delete_range, replace_all_undoable}` and `UiFrame.{button_in, scroll_region, scroll_panel_inner}`.
- Modal `message_box` and `confirm_dialog` emit child buttons with `parent_id = id`, trap `Tab`/`Shift+Tab` inside the modal via `focus_order`, and auto-focus inside the modal while preserving existing button rects for `ticket28_stage_c` and `r12_notes_lossless`.

### Notes app (`apps/notes/`)
- `src/notes/grapheme.slime`: UAX #29 GB1–GB13 + GB9c extended grapheme boundary helpers built directly on `std.utf8.{GraphemeSegmenter, Utf8Policy}` with O(1) ASCII fast paths, explicit `\r\n` handling, line-local segmentation, and `pub fn line_grapheme_bounds`.
- `src/editor.slime`: added `line_range_at` and `place_cursor_line` using binary search over precomputed grapheme boundaries (O(G) segment + O(log G) glyph width queries), pointer clamping during drag, and removed unused `place_cursor`.
- `src/notes.slime`: added `GrantEntry`, `PendingAction.Recover`, `Grants` button (`x: 326, w: 80`), modal Grants dialog paginated across all 64 grants (`Prev`/`Next`, `Showing A-B of N`, `Revoke <name>`, `Revoke All`, `Close`, trapped focus, Escape), `offer_recovery`/`clear_recovery_offer`, per-line RTL `handle_grapheme_key` (Backspace/Delete/Left/Right with per-line `detect_text_direction` & Shift/Up/Down/PageUp/PageDown), `scroll_region`, modal suppression of background input, `focus_before_modal` restore, and unit tests covering per-line RTL and 17-grant pagination.
- `src/main.slime`: added `read_all_bytes(take f: PickedFile)`, shared `open_picked_note` (Open + `EV_DROP_FILE`), `refresh_grants`, `revoke_grants`, `save_recovery_draft`, `clear_recovery_draft`, `check_recovery_draft`, `select_at_point`, burst-draining event loop (FIFO drain per event with deferred paint/a11y/vsync once per burst, cap 1024), `EV_MOUSE_DOWN`/`MOVE`/`UP` drag selection with modifiers, `EV_SCALE`, `EV_DROP_FILE`, `Ctrl+N`, negative `sel_start` clamp in `EV_TEXT_EDITING`, strict modal gating on `EV_MENU_ACTION` and `EV_A11Y_ACTION` (partitioned by `confirm`, `dialog`, `grants`, or none; `SET_VALUE` sets `dirty` only when text changes), and `reset_event(mut frame)` before `app.render` on `EV_NONE` repaint.
- `slime.lock`: updated via `slime build apps/notes --release` to `sha256:b6676ce13ce8a93862a0f9c7ddf365e4b7a4ff85ab19bc227f4f2a2885ec9c77` (minimal capabilities unchanged: `["Desktop", "Process", "Stdio"]`).

### New tests
- `runtime/slime-rt-desktop/test_x02_desktop.c`: bounded queue (4096 + overflow reject + FIFO order), adjacent `MOUSE_MOVE` coalescing, 1,000-edit burst drain & last-key-to-paint timing, denied backend control-filter rejection, `"SLMG"` grants persistence/scope/no-path-leak/live-revocation/`"*"`/bad-spec, `"SLMR"` recovery persistence/corruption/clear, relative-path durable save, R2 guards (65th grant `LIMIT_EXCEEDED`, nested state dir, `/./` alias deduplication, embedded-NUL `grants.slmg` rejection, POSIX FIFO non-blocking rejection), 4,200-event verbatim `SLMD` replay, multi-window + HiDPI scale, and SDL3+SDL3_ttf `DROP_FILE` + Hebrew/Arabic/Japanese/Chinese/emoji + `MAX_FONTS` eviction.
- `crates/slime-cli/tests/x02_notes_reference.rs`: end-to-end native Notes release replay of 1,000-edit mixed Unicode burst, grapheme Backspace + Shift+Left + Delete, mouse drag selection + `Ctrl+X` + `Ctrl+Z` + a11y `SET_VALUE` + `Ctrl+Z` undo preservation, and cross-process crash recovery (`recovery.slmr` persisted -> `Recover` -> `Discard` removes file).

## Failing controls caught and fixed

### Round 1 (before PR #177)
1. `queue_room` / prod-test `-Wunused-function` under `-Wall -Wextra -Werror` (fixed by calling `!queue_room(ctx, 1u)` in `queue_push` and guarding test helpers).
2. `std/ui.slime:915` `E_ALIAS_CONFLICT` (fixed by binding `let end = self.text.len()`).
3. `apps/notes` sibling `use grapheme` (`E0202`), `@linear PickedFile` (`E_LINEAR_UNCONSUMED`/`E0407`), missing `.Recover` arm, `E0404` on `grants[i].id`, and missing `Rect` import.
4. **Real Notes replay P0 bug** caught by `x02_notes_reference.rs`: `EV_NONE` repaint executed `app.render` without `reset_event(mut frame)`, doubling the last typed character (`2,502` B vs `2,499` B in `recovery.slmr`). Fixed with `reset_event(mut frame)` before `app.render` inside `if needs_paint`.
5. `clippy::too_many_arguments` on `SlmdBuilder::push` (fixed with `SlmdEvent<'a>`).

### Round 2 (addressing independent review `#1495`)
1. P0 silent unrevocable 65th grant (`grant_id = 0`) -> `grant_record` returns `SLIME_IO_ERR_LIMIT_EXCEEDED` and rolls back on save errors; all callers check and reset slots.
2. P1 ignored `grant_save` errors, single-level `ensure_dir_exists`, and `tmp.fd` leak on `flush_fd_durable` failure -> recursive `ensure_dir_exists`, proper fd cleanup, propagated errors and rollback on save/revoke failure.
3. P1 POSIX FIFO hang on `file_read` -> `O_RDONLY | O_NONBLOCK | O_CLOEXEC`, `fstat` `S_ISREG`, then `fdopen`.
4. P1 embedded `\0`, empty/duplicate `grants.slmg` entries, and `/./` path aliasing -> `utf8_valid_no_nul`, duplicate ID/path rejection, and `canonical_path` (`realpath` + parent fallback).
5. P1 modal bypass via `EV_MENU_ACTION` and `EV_A11Y_ACTION` -> strict modal partitioning and changed-only `dirty` on `SET_VALUE`.
6. P1 `create_replay` 4,096 cap / `MOUSE_MOVE` coalescing and cross-window `pending_drop_path` -> dedicated verbatim `ctx->replay_evs` cursor and per-window `w->pending_drop_path`.
7. P1 ZWJ emoji run splitting and dead `dy` centering -> unbroken ZWJ/FE0F/skin-tone/regional-indicator/keycap runs, fixed `dy`, shared strict `utf8_decode` and `close_font_entry`.
8. P2 whole-doc RTL arrows, unpaginated grants >16, and 4-byte RTL / continuation checks -> per-line `detect_text_direction`, `Prev`/`Next` pagination across all 64 grants, and 4-byte strict RTL decoding.
9. P2 `README.md` lock hash mismatch and trailing whitespace -> fixed cleanly.

## Passing verification results (Round 2, Mac Slot #28)

### Static checks and ratchets
```text
python3 runtime/tools/amalgamate.py --check
  -> runtime amalgamations fresh: 10 files
python3 runtime/contracts/check_contracts.py (filtered to desktop|a11y|menu)
  -> 0 issues (133 pre-existing issues outside X02 untouched)
_count_service_c_lines(skip_generated=True)
  -> slime-rt-desktop: 5311, runtime total: 46331 / 46350 (19 lines headroom)
git diff --check -> clean
```

### C11 and Objective-C desktop tests (`clang -Wall -Wextra -Werror`)
| Suite / config | Observed |
| --- | --- |
| `test_x02_desktop.c` (hooks, `-O1`) | `drain_ms=0.316 last_key_to_paint_ms=0.291 bytes=2499 high_water=1000`; `X02_R2_GRANTS_FIFO_OK`; `X02_REPLAY_4200_OK`; `X02_DESKTOP_OK` |
| `test_x02_desktop.c` (prod, `-O2`) | `drain_ms=0.309 last_key_to_paint_ms=0.287 bytes=2499 high_water=1000`; `X02_REPLAY_4200_OK`; `X02_DESKTOP_OK` |
| `test_x02_desktop.c` (ASan+UBSan, no `detect_leaks=1` on macOS) | `drain_ms=1.345 last_key_to_paint_ms=1.294 bytes=2499 high_water=1000`; `X02_R2_GRANTS_FIFO_OK`; `X02_REPLAY_4200_OK`; `X02_DESKTOP_OK` |
| `test_x02_desktop.c` (`-DSLIME_HAS_SDL3 -DSLIME_HAS_SDL3_TTF -DSLIME_DESKTOP_TEST_HOOKS`, default `sdl-cocoa`) | `drain_ms=0.308 last_key_to_paint_ms=0.285 bytes=2499 high_water=1000`; `X02_R2_GRANTS_FIFO_OK`; `X02_REPLAY_4200_OK`; `X02_SDL_DROP_FONTS_OK`; `X02_DESKTOP_OK` |
| `test_desktop_lossless.c` (hooks, prod `-O2`, ASan+UBSan) | `LOSSLESS_OK` (all 3) |
| `test_slime_desktop_v1.c` (core) | `CORE_CONTRACT_OK` |
| `test_slime_desktop_v1.c` (SDL3+SDL3_ttf `--live`) | `LIVE_OK backend=sdl-cocoa text="Zoë, 東京" clicked=1 resized=2 closed=1` |
| `test_slime_desktop_v1.c` (SDL3+SDL3_ttf `--golden`) | `GOLDEN_100 480x280 dark_px=3144`, `GOLDEN_150 720x420 dark_px=7355`, `GOLDEN_200 960x560 dark_px=12979` (`backend=sdl-cocoa`) |
| `test_slime_a11y_v1.c` (Slot #19, unchanged) | `test_slime_a11y_v1: PASS` |
| `test_slime_menu_macos.m` (Slot #19, unchanged) | `test_slime_menu_macos: PASS` |

Note: `SDL_VIDEODRIVER=offscreen` failed software surface creation on macOS; running against default `sdl-cocoa` with `SLIME_DESKTOP_FLAG_HIDDEN` passed.

### Rust, Slime, and end-to-end Notes tests
| Command | Observed |
| --- | --- |
| `cargo test --locked --offline -p slime-stdlib --test stdlib_check` (Slot #19, `std/ui.slime` unchanged in R2) | `5 passed; 0 failed` (`1.45s`) |
| `cargo test --locked --offline -p slime-mir --test c01_trusted_inventory` | `5 passed; 0 failed` (`0.10s`, includes `runtime_c_line_counts_hold_core_budget_and_ratchets`) |
| `target/debug/slime test std/ui.slime` (Slot #19, unchanged in R2) | `6 passed; 0 failed` (`99.36 ms`) |
| `target/debug/slime test apps/notes` | `5 passed; 0 failed` (`742.24 ms`) |
| `target/debug/slime build apps/notes --release --out /tmp/x02_notes_out` | `669,320 B` (`653.63 KiB`) raw, `512,220 B` (`500.21 KiB`) code |
| `/tmp/x02_notes_out/notes --self-test` | `PASS notes keyboard open/type/ime/undo/paste/save + named controls` |
| `SLIME_DESKTOP_HEADLESS=1 /tmp/x02_notes_out/notes --window-test` | `PASS notes desktop window draw/a11y/menu/close` |
| `target/debug/slime check --locked apps/notes` | `ok: package notes (1 package(s) checked, 0 errors)` |
| `cargo test --locked --offline -p slime-cli --test r12_notes_lossless` | `1 passed; 0 failed` (`4.72s`) |
| `cargo test --locked --offline -p slime-cli --test ticket28_stage_c` | `3 passed; 0 failed` (`5.47s`) |
| `cargo test --locked --offline -p slime-cli --test x02_notes_reference` | `1 passed; 0 failed` (`2.27s`) |
| `cargo clippy --locked --offline -p slime-cli --no-deps --test x02_notes_reference -- -D warnings` (Slot #19, unchanged in R2) | `0 errors, 0 warnings` |

## Applicable scorecard rows

- **A01 (Correctness):** fixed `EV_NONE` double-insert, 65th grant handling, `grant_save` rollback, FIFO hang, embedded-NUL/dup-ID validation, path aliasing, modal bypasses, verbatim replay >4,096, ZWJ emoji runs, per-line RTL, and grant pagination.
- **A09 (Recording and replay):** `SLMD` 224-byte binary replay preserved verbatim (including >4,096 events and uncoalesced `MOUSE_MOVE`s) and verified across `test_x02_desktop`, `r12_notes_lossless`, and `x02_notes_reference`.
- **A13 (Interactive applications):** zero lost edits on 1,000-edit mixed Unicode burst; dirty state + crash recovery preserved; headless C burst timing `drain_ms=0.308–0.316` (`1.345` ASan), `last_key_to_paint_ms=0.285–0.291` (`1.294` ASan).
- **A15 (Small artifacts):** release Notes binary is `669,320 B` (`653.63 KiB`), below `1,000,000 B`.
- **A21 (Portability):** verified on macOS ARM64 (`sdl-cocoa`, headless, replay); Windows and Linux (X11 & Wayland) runs remain pending CI/hardware.
- **A22 (Recovery):** checksummed UTF-8/no-NUL `"SLMR"` draft store tested across process restarts, corruption rejection, Recover, and Discard.
- **A05, A07, A08, A14, A16, A18, A19, A24:** out of X02's code change or owned by dedicated orders (`X03` handles installers, install size, and start time).

## Open items and remaining risks

- **Open external requirement (stays open, never counted as passed):** hardware — real keyboards, system Japanese and Chinese composition (IME), and screen reader navigation on macOS, Windows, and Linux.
- **Cross-OS & LeakSanitizer:** Linux (X11 & Wayland) and Windows native execution, plus LeakSanitizer (`detect_leaks=1`, unavailable on Apple clang macOS), remain pending CI/hardware hosts.
- **Paced 1 ms wall-clock stream:** `test_1ms_burst_drain` and `x02_notes_reference` prove a queued 1,000-edit burst round-trips FIFO with zero dropped/reordered edits and measure drain + last-key-to-paint latency; wall-clock 1 ms-spaced physical input across all three OSes remains tied to the open hardware item and CI.
- **Documented scope trade-offs:**
  - `std/ui.slime` standalone `TextBoxState` retains scalar movement because `stdlib_check.rs` checks each `std/*.slime` in isolation (zero `use std.*`), while `apps/notes/src/notes/grapheme.slime` imports `std.utf8.GraphemeSegmenter` directly (zero duplicated Unicode tables).
  - `ScrollView` maps to `SLIME_DESKTOP_ROLE_LIST` pending ABI role extension.
  - `EV_A11Y_ACTION` `SET_VALUE` text cap is `127 B` (`SLIME_DESKTOP_TEXT_MAX - 1`).
  - `test_slime_desktop_v1` `--idle`, `--pace`, `--list10k`, and full workspace `cargo test` were not run in Slot #28.
- **Disk cleanup:** `target/`, `.slime/`, and temporary `/tmp/` build outputs were removed after verification.
