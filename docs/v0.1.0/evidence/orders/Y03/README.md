# Y03 · Shared application UI core

[Brief](../../../work/Y03.md) · **Submitted for independent review. External hardware and screen-reader checks remain open.**

Built on top of checkpoint `070a28a9` (preserving `ui_words`, `ui_init`, `ui_validate`, `ui_get`, and `ui_send` verbatim) and merged with `origin/v0.1.0/integration` (`706a95cc`). Every changed file stays strictly within `packages/ui_kit`, `apps/ledger_ui`, `bench/ui_kit`, and `docs/v0.1.0/evidence/orders/Y03`.

## Environment

- **Host:** macOS 27.3.1 (26C91), arm64 (`Darwin arm64`)
- **Compiler:** `slime 0.0.10` built in release mode (`cargo build --locked --offline --release -p slime-cli`)
- **Tools:** Apple Swift 6.4.4 (`clang-2100.5.3.3`), Homebrew Clang 23.1.8, Node v26.15.1, Python 3.15.3, OpenJDK 21.0.13.1, Google Chrome 159.0.8154.113, iOS 27.0 Simulator (iPhone 18 Pro)
- **Android SDK/NDK/Gradle:** not installed on this host (`ANDROID_SDK_ROOT` / `ANDROID_HOME` unset; `gradle`, `kotlinc`, `adb` absent). The Android Gradle/CMake/Kotlin/Java project and checked JNI bridge are committed in `apps/ledger_ui/android/`, and the exact `UiKitNative.java` -> `ui_kit_jni.c` -> `libui_kit.a` boundary is compiled and verified on the host JVM (`--host-jni`).

## What was built

### 1. Reusable pure-Slime UI core (`packages/ui_kit/src/`)

Caller-owned buffers only: zero heap allocations, zero clocks, zero host pointers, zero hidden globals.

- `lib.slime`: preserves the O(1) 100k–1M row ledger reducer (`ui_*`) and exports the reusable `uikit_*` ABI for Wasm, Swift XCFramework, and C/JNI.
- `layout.slime`: `uikit_virtual_window` (O(1) viewport-bounded row range for 100k–1M+ rows), `uikit_layout_box` (padding + safe-area insets + RTL mirroring + DPR snapping), `uikit_layout_flex` (row/col, grow, min/max clamp, align, justify, RTL, DPR snap), `uikit_layout_grid` (RTL column mirroring), `uikit_hit_test`.
- `widgets.slime`: retained widget tree, accessibility roles/flags, Tab/Shift+Tab focus order skipping disabled nodes, modal dialog focus trap and `Escape` restoration to prior focus ID, and WCAG-checked RGBA tokens (`Light`, `Dark`, `HighContrastLight`, `HighContrastDark`).
- `richtext.slime`: UTF-8-safe text buffer with combining/grapheme cluster boundaries (diacritics, Hebrew niqqud, Arabic harakat, variation selectors, ZWJ chains), RTL/bidi direction detection, formatting spans (`BOLD`, `ITALIC`, `UNDERLINE`, `CODE`, `HEADING1`, `HEADING2`, `QUOTE`, `LINK`, `STRIKE`) that shift/expand/prune on edit, IME preedit staging/cancel/commit (never mutating committed text or undo history until commit), word count, substring search, structural validation, and bounded circular undo/redo snapshots.
- `form.slime`: `uikit_validate_int` (normalizes Arabic-Indic `٠-٩` and Persian `۰-۹` digits), `uikit_validate_length` (UTF-8 scalars), `uikit_validate_email`, `uikit_validate_slug`, `uikit_validate_hex_color`, `uikit_validate_url` (rejects `javascript:` / `data:` / protocol-relative URLs), and `uikit_validate_match`.
- `chart.slime`: `uikit_chart_bars` (with RTL mirroring, active bar marker, and min/max/sum/mean stats), `uikit_chart_line`, `uikit_chart_histogram`, and `uikit_chart_arcs`.
- `animation.slime`: deterministic fixed-step damped spring (`uikit_spring_step`, snaps directly to target when `reduced_motion != 0`) and cubic easing evaluators.
- `search.slime`: zero-allocation ASCII case-insensitive substring and fuzzy subsequence search over packed UTF-8 records (`uikit_search_packed`).
- `replay.slime`: plain-data `SLU1` event journal with chained FNV-1a64 running hashes, strict validation rejecting tampered/truncated journals without mutating live state, divergence detection (`uikit_replay_compare`), and cross-host `uikit_fnv_u32_*` / `uikit_fnv_u8_*` checksums.

### 2. Shared web host modules (`packages/ui_kit/web/`)

- `core.mjs`: single-instance Wasm binding with scratch arena and typed wrappers for all `uikit_*` exports (note: Slime `wasm32` represents `[u8]` slice elements as 4-byte `u32` slots matching generated `ui_kit.mjs`, whereas `ui_kit.h` on C/Swift uses 1-byte `uint8_t*`; `core.mjs` handles that transparently while sharing identical Slime semantics).
- `kit.css`: shared light/dark/high-contrast-light/high-contrast-dark tokens, forced-colors outlines, logical RTL CSS, reduced-motion rules, `[hidden] { display: none !important; }`, focus rings, and responsive breakpoints (`390×844` and `1280×800`).
- `shell.mjs`: shared 7-app navigation bar, theme/language pickers (`en`, `ar` RTL, `ja`), polite `aria-live` announcer, and accessible `SLU1` replay dialog with focus trap and `Escape` restore.
- `chart_view.mjs`: high-DPI (`devicePixelRatio`) Canvas 2D bar, line/area, and donut renderers using Slime geometry **and** Slime RGBA hex tokens directly (avoiding `light-dark(...)` incompatibility in Canvas 2D).
- `richtext_view.mjs`, `i18n.mjs`, `ledger.mjs`, `list.mjs`.

### 3. Seven apps on the shared core (`apps/ledger_ui/`)

All seven share `packages/ui_kit` directly without forks:

1. `index.html` / `app.mjs` — **Fieldwork Inventory** (100,000 & 1,000,000 rows, ID + category + broad substring/fuzzy text search, Arabic-Indic digit validation, nearby-items high-DPI Canvas bar chart, stable selection/focus/undo, `SLU1` replay verification)
2. `notes.html` / `notes.mjs` — **Notes & Rich Text** (span toolbar, Japanese IME commit, combining cluster `Café`, Arabic RTL `مَرْحَبًا`, substring find, undo/redo, live word count)
3. `forms.html` / `forms.mjs` — **Intake Forms & Validation** (all 7 Slime validators, inline `role="alert"` errors, summary banner, focus-on-first-error, Arabic-Indic integer input)
4. `charts.html` / `charts.mjs` — **Telemetry Charts** (bar, line/area, donut arcs, histogram, keyboard arrow stepping, accessible `<table>` toggle)
5. `tasks.html` / `tasks.mjs` — **Task Tracker** (100,000 virtualized tasks, lane filters, keyboard lane transitions, modal detail dialog with Slime focus trap & `Escape` restore)
6. `settings.html` / `settings.mjs` — **Settings & Themes** (ARIA `tablist` with `ArrowLeft`/`ArrowRight`, live WCAG contrast ratio from Slime tokens including `21.0:1` on `hc-dark`, font scale slider, reduced-motion spring preview canvas, live RTL switch)
7. `reader.html` / `reader.mjs` — **Log & Document Reader** (100,000 & 1,000,000 lines, `/` search shortcut, broad Slime text search, severity filter, `b` bookmarking, `dir="ltr"` log rows inside RTL chrome, severity mix Canvas chart)

### 4. Native Apple & Android hosts

- **Apple (`apps/ledger_ui/apple/`):** `UiKitCore.swift` wraps all `uikit_*` C exports; `Fieldwork.swift` adds Slime-backed validation, Canvas nearby-items bar chart, high-contrast awareness, `SLU1` replay checksum badge/verify button, and IME/RTL note input; `tests/Host.swift` exercises 100k/1M ledger, layout RTL, modal focus trap, rich text/combining/RTL/IME, form validation, charts, spring, search, and tampered replay rejection. Links macOS arm64, iOS device arm64 (unsigned), and iOS Simulator arm64.
- **Android (`apps/ledger_ui/android/`):** Complete Gradle/CMake project (`settings.gradle.kts`, `build.gradle.kts`, `app/build.gradle.kts`, `AndroidManifest.xml`, English + Arabic RTL `values-ar/strings.xml`, day/night themes, `CMakeLists.txt`), checked JNI bridge (`ui_kit_jni.c`), shared Java bridge (`UiKitNative.java`), Kotlin `ViewModel` (`UiKitModel.kt`), `RecyclerView` + TalkBack + Canvas `FieldworkActivity.kt`, desktop host-JVM JNI test (`UiKitHostCheck.java`), and `build.sh` (`--host-jni` and SDK-gated APK build).

## Reproduce

Run from the repository root with `SLIME` pointing to a release compiler built from this revision (and `NODE_PATH` resolving `playwright` or `playwright-core`):

```sh
cargo build --locked --offline --release -p slime-cli
export SLIME="$PWD/target/release/slime"
OUT=target/y03
mkdir -p "$OUT/web" "$OUT/web-serve" "$OUT/c" "$OUT/apple" "$OUT/shots" "$OUT/compat"

"$SLIME" check packages/ui_kit --offline --locked
"$SLIME" build packages/ui_kit --lib --target web --release --locked --out "$OUT/web"
node packages/ui_kit/tests/model.mjs "$OUT/web/ui_kit.wasm"
node packages/ui_kit/tests/core.mjs "$OUT/web/ui_kit.wasm"

SLIME="$SLIME" sh apps/ledger_ui/android/build.sh --host-jni "$OUT/android-host"
SLIME="$SLIME" sh apps/ledger_ui/apple/build.sh "$OUT"

cp "$OUT/web/ui_kit.wasm" packages/ui_kit/web/* apps/ledger_ui/*.html apps/ledger_ui/*.mjs apps/ledger_ui/*.css "$OUT/web-serve/"
python3 -m http.server 51789 --bind 127.0.0.1 --directory "$OUT/web-serve" &
SRV=$!
trap 'kill $SRV 2>/dev/null || true' EXIT
node bench/ui_kit/tests/seven_apps.cjs http://127.0.0.1:51789 "$OUT/shots" --check-golden bench/ui_kit/golden
python3 bench/ui_kit/tests/check_golden.py bench/ui_kit/golden "$OUT/shots"
node bench/ui_kit/tests/browser.cjs http://127.0.0.1:51789 "$OUT/compat"
```

Optional iOS Simulator launch (substitute an available device identifier):

```sh
xcrun simctl boot "$SIM"
xcrun simctl bootstatus "$SIM" -b
xcrun simctl install "$SIM" target/y03/iphonesimulator/Fieldwork.app
xcrun simctl launch "$SIM" org.slime.fieldwork
xcrun simctl io "$SIM" screenshot target/y03/sim-fieldwork.png
xcrun simctl shutdown "$SIM"
```

## Before and after proof

- **Failing-first control (checkpoint `070a28a9` archive):**
  - `node packages/ui_kit/tests/model.mjs before/web/ui_kit.wasm` -> PASS (`{ size: 100000, retainedBytes: 401568 }`, `{ size: 1000000, retainedBytes: 4001568 }`).
  - `node packages/ui_kit/tests/core.mjs before/web/ui_kit.wasm` -> FAIL (`EXIT=1`, `TypeError: this[#api].uikit_virtual_window is not a function`).
- **Triple-host deterministic replay parity (identical 64-bit `SLU1` FNV-1a64 checksum across all three hosts):**
  - WebAssembly (`packages/ui_kit/tests/core.mjs`): `fdb702125159c6ba`
  - Android Host JNI (`apps/ledger_ui/android/build.sh --host-jni`, C11 `-Wall -Wextra -Werror`, Java 21 `-Werror -Xlint:all`): `fdb702125159c6ba`
  - Apple Native Swift (`apps/ledger_ui/apple/build.sh`, `-warnings-as-errors`): `fdb702125159c6ba`
- **All 7 web apps (`seven_apps.cjs` + `check_golden.py`, Chrome 159.0.8154.113, DPR=2):**
  - `inventory`, `notes`, `forms`, `charts`, `tasks`, `settings`, `reader`: **7/7 pass**, zero console/page errors, zero horizontal overflow at `390×844` and `1280×800`.
  - Golden images (`bench/ui_kit/golden/`, 10 PNGs, `1.7 MB` total, hashes recorded in `bench/ui_kit/golden/manifest.json`): **10/10 matched with 0 changed pixels (`0.0000%`)**.
  - Backward-compatible `bench/ui_kit/tests/browser.cjs`: **pass** (`100k` 390px `maxRows=8/8`, `1M` 1150px `maxRows=10/10`).
- **iPhone 18 Pro Simulator (iOS 27.0):**
  - `Fieldwork.app` installed, launched, and captured (`sim-fieldwork.png`, `189,268 B`, `sha256: 8c9367d7ea3bb72f...`), displaying 100,000-row virtualized list, Slime Canvas chart, `Replay a291a03cd1d7dc32 · OK · Standard`, and IME/RTL note input.

## Costs (size, memory, latency)

| Artifact | Before (`070a28a9`) | After (Y03) | Note |
| --- | --- | --- | --- |
| `ui_kit.wasm` | 4,233 B raw / 1,768 B gzip | 54,225 B raw / 18,628 B gzip-9 (`sha256: 8d716a29ecc0cc51...`) | Full widget, layout, rich text, form, chart, spring, search & replay kit; < 50 KB gzip A15 combined JS+Wasm target |
| `libui_kit.a` | 6,520 B raw / 3,051 B gzip | 99,120 B raw (`sha256: 0a63b0fca025c4f3...`) | Static arm64 C ABI archive linked directly by Swift & JNI |
| Ledger storage (100k / 1M rows) | 401,568 B / 4,001,568 B | 401,568 B / 4,001,568 B | Unchanged (0% growth) |

Browser viewport-bounded scroll & edit probes (60 steps, Chrome 159.0.8154.113 headless, DPR=2):

| Workload | `maxRows` / `bound` | Sync Slime+DOM median / p95 | `rAF` median / p95 | JS heap |
| --- | --- | --- | --- | --- |
| Inventory 100k (`390×844`) | `8 / 8` | `0.3 ms / 0.4 ms` | `16.7 ms / 16.8 ms` | `3,654,291 B` |
| Inventory 1M (`1280×800`) | `10 / 10` | `1.2 ms / 1.4 ms` | `16.7 ms / 16.8 ms` | `7,306,293 B` |
| Reader 1M (`1280×800`) | `10 / 11` | `0.3 ms / 0.5 ms` | `16.7 ms / 16.8 ms` | `3,067,159 B` |
| Edit-to-paint (1M inventory, Arabic-Indic input) | — | — | `6.9–7.8 ms` (quiet), `14.4–17.6 ms` (concurrent swarm load) | — |

## Open / unverified items (honest gaps)

- **Open external check (`OWNER-LIST.md`):** `hardware: one iPhone and one Android phone`. Physical iPhone signing/execution and physical Android device execution (plus Android SDK/NDK/Gradle APK packaging, absent on this host) remain open.
- **Open external check (`OWNER-LIST.md`):** `hardware: screen readers on each system`. Automated ARIA snapshots, roles, labels, live regions, forced-colors, WCAG contrast, modal focus traps, SwiftUI accessibility traits, and Android `AccessibilityNodeInfo` / live regions are verified; physical VoiceOver, TalkBack, NVDA, and Orca listening sessions remain open.
- **120 fps qualification:** Synchronous Slime+DOM scroll updates measure `0.3–1.2 ms` p95 and edit-to-paint measures `6.9–7.8 ms`, but headless Chrome clamps `requestAnimationFrame` to `16.7 ms` (60 Hz). Sustained 120 fps scrolling on a physical 120 Hz display is **unverified**.
- **Wasm raw size note:** `ui_kit.wasm` is `54,225 B` raw (`18,628 B` gzip-9) because it bundles all eight reusable UI subsystems (`layout`, `widgets`, `richtext`, `form`, `chart`, `animation`, `search`, `replay`) alongside the 100k/1M ledger; splitting per-subsystem builds is optional follow-up if a `< 35 KB` raw single-widget target is needed.
- **Review findings fixed (`PR #494` return):**
  1. `richtext.slime`: undo ring now allocates `max_undo + 1` slots (`undo_ring_slots`) so `max_undo=1` preserves live state across undo/redo (`'' <-> 'A' <-> 'AB'`).
  2. `richtext.slime` + `core.mjs`: `commitPreedit` clears preedit only after `rt_insert_impl` succeeds; `core.mjs` updates `preeditString` only on successful Slime return values.
  3. `layout.slime`: `virtual_window_impl` rejects `NaN` `row_h`/`viewport_h` explicitly (`!=`) and clamps `overscan` before multiplying/adding (preventing `u32` overflow traps at `0x7fffffff`, `0x80000000`, `0xffffffff`).
  4. `widgets.slime` + `core.mjs`: closing a modal via `widgets_set_impl` restores focus and handles nested modals using per-dialog saved focus slot `b + 11`; `widgets.restore` validates snapshot length.
  5. `richtext.slime`: `prev_cluster`/`next_cluster` keep skin-tone modifiers (`U+1F3FB..U+1F3FF`) and regional indicator flag pairs (`U+1F1E6..U+1F1FF`, GB12/GB13 parity) intact.
  6. `apps/ledger_ui/tasks.mjs` + `seven_apps.cjs`: `#td-close` included in the Slime modal Tab trap (`#td-advance` -> `#td-cancel` -> `#td-close` -> `#td-advance`).
  7. `apps/ledger_ui/reader.mjs` + `seven_apps.cjs`: severity filter matches full 1/3 groups (`{1,4}`, `{2,5}`, `{3,6}`) -> `333,334` INFO / `333,333` WARN / `333,333` ERROR of 1,000,000 lines, preserving 1/6 exact template search.
  8. `apps/ledger_ui/apple/{Ledger,Fieldwork}.swift` + `Host.swift`: Arabic-Indic/Persian digit normalization in `Ledger.edit`/`search` matching `uikit_validate_int`; `Fieldwork` seeds `ReplayJournal` with ledger FNV-1a64 digest on appear.
  9. `apps/ledger_ui/notes.mjs`: keeps toolbar `aria-pressed` synced with active formatting spans.
  10. `richtext.slime` (`rt_validate_impl`): validates `H_PRE_CUR <= H_PRE_LEN` and UTF-8 scalar boundaries on spans — which caught and fixed an existing mid-codepoint test span `0..5` -> `0..6` on `"Cafe\u0301"` in `core.mjs`, `Host.swift`, and `UiKitHostCheck.java`.
- **Visual inspection defects caught & fixed during initial Y03:** Canvas 2D ignored CSS `light-dark(...)` tokens (fixed by consuming Slime `uikit_theme_rgba` tokens directly in `chart_view.mjs` / `settings.mjs`), `core.mjs` read an unused header slot for `wordCount` (fixed to call `uikit_rt_word_count`), and `.uk-stack { display: flex }` overrode `[hidden]` (fixed with `[hidden] { display: none !important; }` in `kit.css`).
