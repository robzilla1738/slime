# ui_kit

Shared pure-Slime UI kit (`packages/ui_kit`): - Backward-compatible O(1) retained 100k–1M row ledger reducer (`ui_*`). - Reusable flexible layout, safe-area/RTL/DPI snapping, hit-testing & virtual windowing. - Retained widget tree, accessibility semantics, modal focus trap & WCAG theme tokens. - UTF-8/grapheme-safe rich text editor, RTL detection, IME preedit, spans & undo/redo. - Form validation with Arabic-Indic & Persian digit normalization. - Deterministic chart geometry (bars, lines, histograms, arcs) & damped spring animation. - Broad case-insensitive substring/fuzzy search over packed UTF-8 records. - Plain-data SLU1 deterministic recording & replay journal with FNV-1a64 checksums. All buffers are caller-owned; zero allocations, clocks, or host pointers inside Slime.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 4 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`ui_words`, `ui_init`, `ui_validate`, `ui_get`, `ui_send`, `uikit_fnv_u32_lo`, `uikit_fnv_u32_hi`, `uikit_fnv_u8_lo`, `uikit_fnv_u8_hi`, `uikit_virtual_window`, `uikit_layout_box`, `uikit_layout_flex`, `uikit_layout_grid`, `uikit_hit_test`, `uikit_widgets_words`, `uikit_widgets_init` (+50 more)

## Usage

```sh
slime check packages/ui_kit --offline
slime verify packages/ui_kit --json
slime test packages/ui_kit --offline --no-record --json
```
