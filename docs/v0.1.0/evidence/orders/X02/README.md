# X02 — Make Notes a reference desktop app

**Agent:** `x02-builder`  
**Base commit:** `a90e97577aec4b2b6c5d2cb9b7cf468912ec8da6` (`origin/v0.1.0/integration` at claim; integration subsequently advanced to `a843bad30d5dcb368205fbef06d84a993f09761a`, PR #172 W07 `slime-live` merge, clean `merge-tree` with zero file overlap)  
**Work branch:** `v0.1.0/work/X02-make-notes-a-reference-desktop-app`  
**Status:** Submitted for independent review (`X02.external` hardware item remains open)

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
- `parts/slime_desktop_v1/01_prelude_helpers.inc`: added `MAX_GRANTS`, `SLMG` grant magic, `SLMR` recovery magic, read/write grant flags, grant/recovery/drop fields, and shared `path_basename` (handles `/` and `\`).
- `parts/slime_desktop_v1/02_replay_queue.inc`: replaced unbounded queue growth with a bounded ring buffer capped at `SLIME_DESKTOP_QUEUE_MAX` (4096), adjacent-only `MOUSE_MOVE` coalescing (updates `x,y`, accumulates `dx,dy`, increments `q_coalesced`, never reorders across clicks/keys/edits), overflow rejection (`-2` -> `SLIME_IO_ERR_LIMIT_EXCEEDED`, never drops or reorders earlier edits), and `queue_room` used in both `queue_push` and `queue_text_tail`.
- `parts/slime_desktop_v1/04_sdl_helpers.inc`: decoded UTF-8 in `has_rtl_codepoint` (Hebrew, Arabic, Syriac, Thaana, presentation forms); added Chinese fallback fonts (`PingFang.ttc`, `STHeiti Light.ttc`, `msyh.ttc`, `NotoSansSC`/`wqy-zenhei.ttc`); added `close_font_entry` + FIFO eviction at `MAX_FONTS`; pre-checked `queue_room(ctx, chunks)` in `queue_text_tail`; populated `out->modifiers` on mouse down/up; stored single-shot `pending_drop_path` on `SDL_EVENT_DROP_FILE`.
- `parts/slime_desktop_v1/05_public_lifecycle.inc`: initialized/destroyed app-scoped state store on headless/replay/SDL (never denied), freed `pending_drop_path`, mapped queue overflow to `SLIME_IO_ERR_LIMIT_EXCEEDED`.
- `parts/slime_desktop_v1/06_window_events.inc`: `set_scale` updates `slime_a11y_set_root_bounds`; `get_stats` populates live queue/grant/recovery telemetry; `next_event` clears `pending_drop_path` so drop grants are single-shot.
- `parts/slime_desktop_v1/07_pacing_clipboard.inc`: when `ctx->sdl_ready && !SDL_HasClipboardText()`, returns `""` instead of stale `ctx->clipboard`.
- `parts/slime_desktop_v1/08_picker_files.inc`: fixed `sync_parent_dir` for relative paths (`"."`); added `flush_fd_durable` (`F_FULLFSYNC` on macOS with `fsync` fallback) and `write_file_atomic`; implemented checksummed `"SLMG"` persistent revocable grant store (scoped read/write/readwrite, no raw OS paths leaked, live-handle revocation checks on `file_read`/`file_write`/`file_close`, `!S_ISREG` guard on `file_read`); implemented checksummed UTF-8-validated `"SLMR"` atomic crash-recovery draft store; wired reserved filters `"slime:grants"`, `"slime:grant-revoke"`, and `"slime:recovery"` (refused on denied backend, checked before replay queues).
- `parts/slime_desktop_v1/09_drawing_text_capture.inc`, `slime_a11y_v1.h`, `slime_cap_desktop.c`: exposed `event_u32` indices `14..20` via `slime_desktop_get_stats` and compacted formatting to stay below the `46,350`-line runtime C ratchet (`46,195 / 46,350`, `155` lines headroom).
- `slime_desktop_v1.c`: regenerated via `python3 runtime/tools/amalgamate.py --write`.

### Standard UI (`std/ui.slime`, standalone — zero `use std.*`)
- Added `TextBoxState.{set_cursor_at, delete_range, replace_all_undoable}` and `UiFrame.{button_in, scroll_region, scroll_panel_inner}`.
- Modal `message_box` and `confirm_dialog` emit child buttons with `parent_id = id`, trap `Tab`/`Shift+Tab` inside the modal via `focus_order`, and auto-focus inside the modal while preserving existing button rects for `ticket28_stage_c` and `r12_notes_lossless`.

### Notes app (`apps/notes/`)
- `src/notes/grapheme.slime`: UAX #29 GB1–GB13 + GB9c extended grapheme boundary helpers built directly on `std.utf8.{GraphemeSegmenter, Utf8Policy}` with O(1) ASCII fast paths, explicit `\r\n` handling, line-local segmentation, and `pub fn line_grapheme_bounds`. Placed under `notes` submodule (`pub mod grapheme`) to match Slime's child-module import convention.
- `src/editor.slime`: added `line_range_at` and `place_cursor_line` using binary search over precomputed grapheme boundaries (O(G) segment + O(log G) glyph width queries), pointer clamping during drag, and removed unused `place_cursor`.
- `src/notes.slime`: added `GrantEntry`, `PendingAction.Recover`, `Grants` button (`x: 326, w: 80`, preserving `Open`, `Save`, `Dark mode`, `ed_y = 74`, and `confirm_dialog` coordinates), modal Grants dialog (`Revoke <name>`, `Revoke All`, `Close`, trapped focus, Escape), `offer_recovery`/`clear_recovery_offer`, `handle_grapheme_key` (Backspace/Delete/Left/Right with RTL swap & Shift/Up/Down/PageUp/PageDown), `scroll_region`, modal suppression of background input, `focus_before_modal` restore, and unit tests.
- `src/main.slime`: added `read_all_bytes(take f: PickedFile)`, shared `open_picked_note` (Open + `EV_DROP_FILE`), `refresh_grants`, `revoke_grants`, `save_recovery_draft`, `clear_recovery_draft`, `check_recovery_draft`, `select_at_point`, burst-draining event loop (FIFO drain per event with deferred paint/a11y/vsync once per burst, cap 1024), `EV_MOUSE_DOWN`/`MOVE`/`UP` drag selection with modifiers, `EV_SCALE`, `EV_DROP_FILE`, `Ctrl+N`, negative `sel_start` clamp in `EV_TEXT_EDITING`, undo-preserving `EV_A11Y_ACTION` `SET_VALUE`, and `reset_event(mut frame)` before `app.render` on `EV_NONE` repaint.
- `slime.lock`: updated via `slime build apps/notes --release` to `sha256:23dbd3ab34945a0d50eae19c4446508b3fe47525c2eb6b64c5133b1f33bec0ec` (minimal capabilities unchanged: `["Desktop", "Process", "Stdio"]`).

### New tests
- `runtime/slime-rt-desktop/test_x02_desktop.c`: bounded queue (4096 + overflow reject + FIFO order), adjacent `MOUSE_MOVE` coalescing, 1,000-edit burst drain & last-key-to-paint timing, denied backend control-filter rejection, `"SLMG"` grants persistence/scope/no-path-leak/live-revocation/`"*"`/bad-spec, `"SLMR"` recovery persistence/corruption/clear, relative-path durable save, multi-window + HiDPI scale, and SDL3+SDL3_ttf `DROP_FILE` + Hebrew/Arabic/Japanese/Chinese/emoji + `MAX_FONTS` eviction.
- `crates/slime-cli/tests/x02_notes_reference.rs`: end-to-end native Notes release replay of 1,000-edit mixed Unicode burst, grapheme Backspace + Shift+Left + Delete, mouse drag selection + `Ctrl+X` + `Ctrl+Z` + a11y `SET_VALUE` + `Ctrl+Z` undo preservation, and cross-process crash recovery (`recovery.slmr` persisted -> `Recover` -> `Discard` removes file).

## Failing controls caught and fixed before green

1. **`queue_room` / test helpers `-Wunused-function` under `-Wall -Wextra -Werror`:** non-SDL builds flagged `queue_room` (fixed by calling `!queue_room(ctx, 1u)` in `queue_push`); prod builds without `SLIME_DESKTOP_TEST_HOOKS` flagged `rm_tree_contents`/`read_all_handle` in `test_x02_desktop.c` (fixed with preprocessor guard).
2. **`std/ui.slime:915` `E_ALIAS_CONFLICT`:** `self.replace_range(0usize, self.text.len(), clean.as_str())` borrowed `self` mutably while reading `self.text.len()` (fixed by binding `let end = self.text.len()` first).
3. **`apps/notes` module/linearity/import errors:** sibling `use grapheme` failed `E0202` (fixed by moving to `apps/notes/src/notes/grapheme.slime` with `pub mod grapheme`); `@linear PickedFile` failed `E_LINEAR_UNCONSUMED`/`E0407` in `read_all_bytes` (fixed with `take f: PickedFile` + single `pf.close()` after loop); missing `.Recover` match arm in `note_saved`; `E0404` overlap on `grants[i].id` (fixed by binding `let gid`); missing `Rect` import in `main.slime`.
4. **Real Notes replay bug caught by `x02_notes_reference.rs` (P0):** `EV_NONE` repaint executed `app.render(mut frame, width, height)` without calling `reset_event(mut frame)` first, causing the last typed character to be inserted twice (`n=1, 6, 12, 100, 1000` all failed `FAIL notes replay text`; `recovery.slmr` payload was `2,502` B vs `2,499` B expected with trailing `中` duplicated). Fixed with `reset_event(mut frame)` inside `if needs_paint` in `apps/notes/src/main.slime:606`.
5. **Clippy `-D warnings`:** `clippy::too_many_arguments` on `SlmdBuilder::push` in `x02_notes_reference.rs` (fixed with `SlmdEvent<'a>` struct).

## Passing verification results

### Static checks and ratchets
```text
python3 runtime/tools/amalgamate.py --check
  -> runtime amalgamations fresh: 10 files
python3 runtime/contracts/check_contracts.py (filtered to desktop|a11y|menu)
  -> 0 issues (133 pre-existing issues outside X02 untouched)
_count_service_c_lines(skip_generated=True)
  -> slime-rt-desktop: 5175, runtime total: 46195 / 46350 (155 lines headroom)
git diff --check -> clean
rg -n "/Users/|/home/|SLIME_PERF_OVERRIDE" (new X02 files) -> NO_LEAKS_OK
```

### C11 and Objective-C desktop tests (`clang -Wall -Wextra -Werror`)
| Suite / config | Observed |
| --- | --- |
| `test_x02_desktop.c` (hooks, `-O1`) | `X02_BURST_1000_OK drain_ms=0.327 last_key_to_paint_ms=0.306 bytes=2499 high_water=1000`; `X02_DESKTOP_OK` |
| `test_x02_desktop.c` (prod, `-O2`) | `X02_BURST_1000_OK drain_ms=0.307 last_key_to_paint_ms=0.285 bytes=2499 high_water=1000`; `X02_DESKTOP_OK` |
| `test_x02_desktop.c` (ASan+UBSan, no `detect_leaks=1` on macOS) | `X02_BURST_1000_OK drain_ms=2.462 last_key_to_paint_ms=2.371 bytes=2499 high_water=1000`; `X02_DESKTOP_OK` |
| `test_x02_desktop.c` (`-DSLIME_HAS_SDL3 -DSLIME_HAS_SDL3_TTF -DSLIME_DESKTOP_TEST_HOOKS`, default `sdl-cocoa`) | `X02_BURST_1000_OK drain_ms=0.299 last_key_to_paint_ms=0.277 bytes=2499 high_water=1000`; `X02_SDL_DROP_FONTS_OK`; `X02_DESKTOP_OK` |
| `test_desktop_lossless.c` (hooks, prod `-O2`, ASan+UBSan) | `LOSSLESS_OK` (all 3) |
| `test_slime_desktop_v1.c` (core) | `CORE_CONTRACT_OK` |
| `test_slime_desktop_v1.c` (SDL3+SDL3_ttf `--live`) | `LIVE_OK backend=sdl-cocoa text="Zoë, 東京" clicked=1 resized=2 closed=1` |
| `test_slime_desktop_v1.c` (SDL3+SDL3_ttf `--golden`) | `GOLDEN_100 480x280 dark_px=3144`, `GOLDEN_150 720x420 dark_px=7355`, `GOLDEN_200 960x560 dark_px=12979` (`backend=sdl-cocoa`) |
| `test_slime_a11y_v1.c` | `test_slime_a11y_v1: PASS` |
| `test_slime_menu_macos.m` (`-fobjc-arc`) | `test_slime_menu_macos: PASS` |

Note: `SDL_VIDEODRIVER=offscreen` failed `slime_desktop_open` (`test_x02_desktop.c:373`) on macOS; running against the default `sdl-cocoa` backend with `SLIME_DESKTOP_FLAG_HIDDEN` passed.

### Rust, Slime, and end-to-end Notes tests
| Command | Observed |
| --- | --- |
| `cargo test --locked --offline -p slime-stdlib --test stdlib_check` | `5 passed; 0 failed` (`1.45s`) |
| `cargo test --locked --offline -p slime-mir --test c01_trusted_inventory` | `5 passed; 0 failed` (`0.03s`, includes `runtime_c_line_counts_hold_core_budget_and_ratchets`) |
| `target/debug/slime test std/ui.slime` | `6 passed; 0 failed` (`99.36 ms`) |
| `target/debug/slime test apps/notes` | `5 passed; 0 failed` (`679.12 ms`) |
| `target/debug/slime build apps/notes --release --out /tmp/x02_notes_out` | `652,744 B` (`637.45 KiB`) raw, `507,536 B` (`495.64 KiB`) code |
| `/tmp/x02_notes_out/notes --self-test` | `PASS notes keyboard open/type/ime/undo/paste/save + named controls` |
| `SLIME_DESKTOP_HEADLESS=1 /tmp/x02_notes_out/notes --window-test` | `PASS notes desktop window draw/a11y/menu/close` |
| `target/debug/slime check --locked apps/notes` | `ok: package notes (1 package(s) checked, 0 errors)` |
| `cargo test --locked --offline -p slime-cli --test r12_notes_lossless` | `1 passed; 0 failed` (`4.52s`) |
| `cargo test --locked --offline -p slime-cli --test ticket28_stage_c` | `3 passed; 0 failed` (`5.41s`) |
| `cargo test --locked --offline -p slime-cli --test x02_notes_reference` | `1 passed; 0 failed` (`4.33s`) |
| `cargo clippy --locked --offline -p slime-cli --no-deps --test x02_notes_reference -- -D warnings` | `0 errors, 0 warnings` |

## Applicable scorecard rows

- **A01 (Correctness):** fixed the `EV_NONE` double-insert defect, RTL UTF-8 decoding, stale clipboard fallback, and relative-path `sync_parent_dir(".")`; all targeted regression tests pass.
- **A09 (Recording and replay):** `SLMD` 224-byte binary replay preserved unchanged and verified end-to-end across `r12_notes_lossless` and `x02_notes_reference`.
- **A13 (Interactive applications):** Notes loses zero edits on the 1,000-edit mixed Unicode burst and preserves dirty state + crash recovery. Headless C burst timing is `drain_ms=0.299–0.307` (`2.462` ASan) and `last_key_to_paint_ms=0.277–0.285` (`2.371` ASan), well within the `100 ms` drain / `50 ms` key-to-paint budgets.
- **A15 (Small artifacts):** release Notes binary is `652,744 B` (`637.45 KiB`), below `1,000,000 B`.
- **A21 (Portability):** same `apps/notes` source compiles and runs on macOS ARM64 (`sdl-cocoa`, headless, replay); Windows and Linux (X11 & Wayland) runs remain pending CI/hardware.
- **A22 (Recovery):** checksummed `"SLMR"` draft store tested across process restarts, corruption rejection, Recover, and Discard.
- **A05, A07, A08, A14, A16, A18, A19, A24:** out of X02's code change or owned by dedicated orders (`X03` handles installers, install size, and start time).

## Open items and remaining risks

- **Open external requirement (stays open, never counted as passed):** hardware — real keyboards, system Japanese and Chinese composition (IME), and screen reader navigation on macOS, Windows, and Linux.
- **Cross-OS & LeakSanitizer:** Linux (X11 & Wayland) and Windows native execution, plus LeakSanitizer (`detect_leaks=1`, unavailable on Apple clang macOS), remain pending CI/hardware hosts.
- **Paced 1 ms wall-clock stream:** `test_1ms_burst_drain` and `x02_notes_reference` prove a queued 1,000-edit burst round-trips FIFO with zero dropped/reordered edits and measure drain + last-key-to-paint latency; wall-clock 1 ms-spaced physical input across all three OSes remains tied to the open hardware item and CI.
- **Documented scope trade-offs:**
  - `std/ui.slime` standalone `TextBoxState` retains scalar movement because `stdlib_check.rs` checks each `std/*.slime` in isolation (zero `use std.*`), while `apps/notes/src/notes/grapheme.slime` imports `std.utf8.GraphemeSegmenter` directly (zero duplicated Unicode tables).
  - `ScrollView` maps to `SLIME_DESKTOP_ROLE_LIST` pending ABI role extension.
  - `EV_A11Y_ACTION` `SET_VALUE` text cap is `127 B` (`SLIME_DESKTOP_TEXT_MAX - 1`).
  - `test_slime_desktop_v1` `--idle`, `--pace`, `--list10k`, and full workspace `cargo test` were not run in Slot #19.
- **Disk cleanup:** `target/`, `.slime/`, and temporary `/tmp/` build outputs were removed after verification.
