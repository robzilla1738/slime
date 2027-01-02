# D09 · OpenType Contextual Formats 1/2, GDEF Mark Filtering Sets, UAX #9 Bidi, and SVG CSS3 Completeness

- **Branch:** `v0.1.0/fix/helium2-d09-svg-font`
- **Base:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **Author:** `d09-svg-font`
- **Scope:** strictly `packages/media/src/{arabic.slime, opentype.slime, svg.slime}`, new tests `packages/media/tests/{test_helium2_opentype_bidi.py, test_helium2_svg_css.py}`, refreshed `packages/media/tests/cli/slime.lock` (`media` package hash only), and this evidence file (`+0 B` compiler/runtime/stdlib impact; zero edits to `crates/`, `runtime/`, `std/`, `lib.slime`, or `tests/cli/src/main.slime`). `cff.slime` was audited and left untouched.
- **Machine & tools:** macOS `27.3.1` `arm64`, `slime 0.0.10` (shared release seed from `64783de0`), `LLVM/LLD 23`, `Python 3.15.3`, `hb-shape (HarfBuzz) 15.2.0`.

## Changes made

### 1. UAX #9 Unicode Bidirectional Algorithm (`packages/media/src/arabic.slime`, `packages/media/src/opentype.slime`)
- Implemented full pure-Slime UAX #9 paragraph resolution in `arabic.slime` (`resolve_bidi`, `bidi_class`, `bidi_paired_bracket`, `bidi_mirror`, `is_bidi_explicit_fmt`) covering:
  - Paragraph base level (`P2`/`P3`, skipping isolate spans).
  - Explicit embedding/override/isolate stack (`X1`–`X8`, max depth `125`) for `LRE`/`RLE`/`LRO`/`RLO`/`PDF`/`LRI`/`RLI`/`FSI`/`PDI`.
  - Level runs & isolating run sequence chaining (`X9`–`X10`).
  - Weak rules (`W1`–`W7`, distinguishing Arabic-Indic `AN` `U+0660..0669` vs Extended Arabic-Indic `EN` `U+06F0..06F9`).
  - Paired bracket resolution (`BD16` max stack depth `63` + `N0`, incl. trailing `NSM` propagation) and neutral rules (`N1`–`N2`).
  - Implicit levels (`I1`–`I2`), separator/trailing whitespace reset (`L1`), visual reordering (`L2`), and common delimiter mirroring (`L4`).
  - Verified `Bidi_Class` exceptions (`0x00A8/AF/B8/BC..BE`, `0x0606/07/0E/0F/DE/E9`, `0x07F6..07F9`, `0xFBC3..FBD2`, `0xFD40..FD4F`, `0xFD90/91`, `0xFDC8..FDCF`, `0xFDD0..FDEF`, `0xFDFD..FDFF`) against Python `unicodedata.bidirectional`.
  - Added inline pure-Slime unit test `UAX #9 bidi levels, brackets, weak rules, isolates and L1/L2` (runs in both VM and JIT).
- Integrated `resolve_bidi` cleanly into `opentype.slime`'s `shape_run` -> `shape_single_run`:
  - Preserves fast paths for pure LTR and pure single-script RTL runs (including `ZWNJ`/`ZWJ`/`ALM` `HIDDEN` -> zero-advance `space` handling).
  - For mixed-direction paragraphs, partitions `L2` visual order into maximal contiguous `(level, script)` runs, reversing odd-level slices back to logical order before shaping, keeping `rtl` driven strictly by `(level & 1)` (so `AN`/`EN` digits inside RTL paragraphs stay LTR at level 2), applying `L4` mirroring when the font maps the mirrored glyph, and omitting `X9` explicit format controls (`LRE`/`RLE`/`LRO`/`RLO`/`PDF`/`LRI`/`RLI`/`FSI`/`PDI`).

### 2. OpenType GSUB/GPOS Contextual Formats 1 & 2, GDEF Mark Filtering Sets, and `rclt` (`packages/media/src/opentype.slime`)
- Implemented bounded `GDEF` v1.0/1.2/1.3 parsing (`parse_gdef`: `GlyphClassDef`, `MarkAttachClassDef`, `MarkGlyphSetsDef` 32-bit coverage offsets) and per-lookup `LookupFilter` (`parse_lookup_filter`, `lookup_skips`, `skippy_next`, `skippy_prev`) enforcing:
  - `IGNORE_BASE_GLYPHS` (`0x0002`), `IGNORE_LIGATURES` (`0x0004`), `IGNORE_MARKS` (`0x0008`),
  - `USE_MARK_FILTERING_SET` (`0x0010` + `markFilteringSet` index bounds validation failing closed with `InvalidData`),
  - `MARK_ATTACHMENT_TYPE_MASK` (`0xFF00`).
- Unified GSUB LookupType 5/6 and GPOS LookupType 7/8 matching (`match_context_subtable`, `ContextMatch`) across **Formats 1 (glyph-based), 2 (class-based, incl. nullable backtrack/lookahead `ClassDef`s), and 3 (coverage-based)** with `LookupFlag` / `MarkFilteringSet` skip traversal and exact `match_positions` tracking across multiple `SubstLookupRecord`s (including `MultipleSubst` expansions and `LigatureSubst` contractions).
- Unified GPOS lookup execution in `LookupList` order (`position_gpos`) covering LookupTypes `1`, `2`, `4`, `5`, `6`, `7`, `8`, and Extension `9`, respecting child lookup `LookupFlag` / `MarkFilteringSet` in `apply_gpos_context_records` and rejecting recursive contextual child lookups (`UnsupportedFeature` `1057`).
- Fixed `splice_gsub_ligature` to preserve only marks that were actually *skipped* by `filter` (never marks consumed as ligature components such as Arabic `fatha+shadda` or Hebrew `shin+shin dot`).
- Enabled OpenType required contextual alternates `rclt` (`0x72636c74`) in `default_feature` (Arabic stage `64`, after `rlig` `32` and before `liga`/`clig` `128`, `stages = 8`), unlocking exact `hb-shape` parity on macOS `SFArabic.ttf` (`rclt` Lookup 6 Formats 1 & 3 + `UseMarkFilteringSet`).
- Clamped `MarkLigPos` component index to `parts - 1` when `parts > 0` (matching HarfBuzz).

### 3. SVG CSS3 Selectors, Combinators, Inheritance, and Stroke Caps/Joins (`packages/media/src/svg.slime`)
- Parsed CSS3 selector AST (`AttrSelector`, `CompoundSelector`, `CssRule`) validated at stylesheet parse time (quote/bracket-aware `,`, `{`, `}`, `[`, `]`, `;`), rejecting malformed selectors, unclosed brackets/quotes, unknown/double-colon pseudo-classes, and `> 64` combinators (`LimitExceeded`). `has_forbidden_css` security checks remain completely unchanged.
- Iterative backtracking `rule_matches` (`<= 64` step cap) supporting arbitrary chains (with or without whitespace) of descendant (` `), child (`>`), adjacent sibling (`+`), and general sibling (`~`) combinators.
- Zero-clone sibling tracking via `sibling_stack: Vec<Vec<usize>>` storing immutable `events` indices, synchronized across normal elements, skipped def tags, self-closing `<use/>`, and paired `<use></use>`, with `ev_idx`/`sib_pos`/`is_last` on `AncestorNode`.
- All 7 attribute selectors (`[attr]`, `=`, `~=`, `|=`, `^=`, `$=`, `*=`, with CSS3 empty `^=`/`$=`/`*=` and whitespace/empty `~=` non-match rules) and structural pseudo-classes `:first-child`/`:last-child` (counting real DOM element siblings incl. `<defs>`/`<style>`). Exact CSS3 specificity `(ids << 16) | (classes << 8) | tags`, source-order tie-break, 4-pass `!important`, and post-cascade `currentColor`.
- Full inheritance and case-insensitive `inherit` keyword (XML attrs + CSS decls, copied from immutable `parent`) across `fill`, `stroke`, `stroke-width`, `stroke-linecap` (`butt`/`round`/`square`), `stroke-linejoin` (`miter`/`round`/`bevel`), `fill-rule`, `font-family` (`sans-serif` verbatim `glyph_5x7`, `serif`, `monospace`), `font-size` (incl. relative `em`/`%` vs `parent.font_size`), `text-anchor`, `visibility` (`visible`/`hidden`/`collapse`, skipping draw only while traversing children), `color`/`currentColor`, `opacity` (`inherit` preserves `parent.opacity` without squaring), `fill-opacity`, and `stroke-opacity`.
- Fixed pre-existing `parse_float_at` bug where `'e'`/`'E'` in `em`/`ex` triggered scientific-exponent `InvalidData` `802` (added digit lookahead).
- Implemented `push_stroke_polyline` (SVG default miter limit `4.0` -> bevel fallback, uniform CW winding via `push_tri_cw`, `push_arc_fan`, `push_stroke_cap`) across `rect`, `circle`, `ellipse`, `line`, `polyline`, `polygon`, and open/closed subpaths from `parse_path_edges`.

## TDD findings caught and fixed during verification
1. `splice_gsub_ligature` initially preserved *all* marks in `[at+1, at+cons)` instead of only marks skipped by `filter`, breaking consumed mark ligatures (`بَّ`, `שָׁלוֹם`) in `test_arabic_layout.py`, `test_script_marks.py`, and `test_review_hebrew_marks.py`. Fixed by checking `lookup_skips(...) && glyph_is_mark(...)`.
2. `SFArabic.ttf` uses `rclt` (including `UseMarkFilteringSet` `flag=0x11` and Lookup 6 Format 1). Adding `rclt` in `default_feature` / Arabic phase `64` turned all 6 `SFArabic.ttf` phrases byte-exact vs `hb-shape 15.2.0`.
3. `parse_float_at` parsed `1.5em` as scientific notation (`ERR InvalidData code=802`). Fixed with digit lookahead after `e`/`E`/`+`/`-`.
4. `update_match_positions` was changed to return `Vec<usize>` rather than rebinding its `mut` parameter.

## Verification commands and results

```sh
SLIME="$PWD/.slime-local/shared-64783de0/slime"
OUT="$PWD/.slime-local/targets/helium2-d09-svg-font/rel"
"$SLIME" check packages/media --offline
"$SLIME" check --locked packages/media/tests/cli/src/main.slime --offline
"$SLIME" build packages/media/tests/cli --out "$OUT/media_cli" --release --target native --offline
"$SLIME" test packages/media --offline --no-record --json
"$SLIME" test packages/media --backend jit --offline --no-record --json
CLI="$OUT/media_cli/media_cli"
"$CLI" fuzz 100000 1337
"$CLI" fuzz 100000 2026
python3 -B packages/media/tests/test_helium2_opentype_bidi.py "$CLI"
python3 -B packages/media/tests/test_helium2_svg_css.py "$CLI"
python3 -B packages/media/tests/test_svg_use.py "$CLI"
python3 -B packages/media/tests/review_svg_scope.py "$CLI"
python3 -B packages/media/tests/test_helium_d09.py "$CLI" svg otf
python3 -B packages/media/tests/test_review_helium_d09.py "$CLI"
python3 -B packages/media/tests/test_review_helium_d09_r2.py "$CLI"
python3 -B packages/media/tests/test_font_pairs.py "$CLI"
python3 -B packages/media/tests/test_font_shaping.py "$CLI" /System/Library/Fonts/Supplemental/Arial.ttf
python3 -B packages/media/tests/test_font_canonical.py "$CLI" /System/Library/Fonts/Supplemental/Arial.ttf /System/Library/Fonts/Supplemental/Georgia.ttf
python3 -B packages/media/tests/test_arabic_layout.py "$CLI" /System/Library/Fonts/Supplemental/Arial.ttf "/System/Library/Fonts/Supplemental/Times New Roman.ttf"
python3 -B packages/media/tests/test_hebrew_context.py "$CLI" "/System/Library/Fonts/Supplemental/Times New Roman.ttf"
python3 -B packages/media/tests/test_script_marks.py "$CLI" /System/Library/Fonts/Supplemental/Arial.ttf "/System/Library/Fonts/Supplemental/Times New Roman.ttf"
python3 -B packages/media/tests/test_review_hebrew_marks.py "$CLI" "/System/Library/Fonts/Supplemental/Times New Roman.ttf"
python3 -B packages/media/tests/review_arabic_runs.py "$CLI" /System/Library/Fonts/Supplemental/Arial.ttf
python3 -B packages/media/tests/review_font_budget.py "$CLI" /System/Library/Fonts/Supplemental/Arial.ttf
```

Observed results:
- `slime check packages/media --offline`: `ok: package media (2 package(s) checked, 0 errors)`
- `slime check --locked packages/media/tests/cli/src/main.slime --offline`: `ok: package media_cli (3 package(s) checked, 0 errors)`
- `slime test packages/media` (VM): **`28 passed, 0 failed`** (`3,372.72 ms`)
- `slime test packages/media --backend jit` (JIT): **`28 passed, 0 failed`** (`7,131.601 ms`)
- `media_cli fuzz`: `FUZZ_OK iters=100000 accepted=19` (seed `1337`), `FUZZ_OK iters=100000 accepted=23` (seed `2026`), 0 traps.
- `test_helium2_opentype_bidi.py`: **PASS (10/10 sections)**:
  - GSUB Lookup 5 Formats 1 & 2 exact vs `hb-shape 15.2.0`
  - GSUB Lookup 6 Formats 1 & 2 exact vs `hb-shape 15.2.0` (incl. nullable backtrack/lookahead `ClassDef`)
  - GPOS Lookups 7 & 8 Formats 1 & 2 exact vs `hb-shape 15.2.0`
  - GDEF `MarkGlyphSetsDef` (`UseMarkFilteringSet` `0x0010`) & `MarkAttachClassDef` exact vs `hb-shape 15.2.0` + fail-closed invalid set index
  - Real system fonts exact vs `hb-shape 15.2.0`: `SFArabic.ttf` (6 phrases, exercises `rclt` + `UseMarkFilteringSet` + Lookup 6 Formats 1 & 3), `SFHebrew.ttf` (5 phrases, exercises `MarkGlyphSetsDef` + `MarkAttachClassDef`), `Times New Roman.ttf` (3 phrases), `STIXTwoText.ttf` (2 phrases)
  - UAX #9 Bidi paragraph itemization, paired brackets (`N0`), isolates, overrides, `AN`/`EN` digits, `L2` reorder, `L4` mirroring (15 cases exact vs independent Python UAX #9 oracle)
  - Malformed Format 1/2 bounds & recursive contextual Format 1 rejection (`UnsupportedFeature`)
- `test_helium2_svg_css.py`: **PASS (11/11 sections)**: combinators (descendant, child, adjacent, general, backtracking, `<use>`), all 7 attribute selectors (incl. empty/ws/quoting), `:first-child`/`:last-child`, compound/specificity/tie-break/`!important`, `visibility` inherit & override, `stroke-linecap` (`butt`/`round`/`square`), `stroke-linejoin` (`miter`/`round`/`bevel` + miter-limit fallback + multi-subpath), `font-family` inheritance & distinct render, relative `font-size` (`em`/`%`), `inherit` on all 14 properties (`currentColor`, `opacity` not squared), security/malformed/combinator-bounds negative controls.
- All 14 existing font & SVG regression suites (`test_svg_use.py`, `review_svg_scope.py`, `test_helium_d09.py svg otf`, `test_review_helium_d09.py` 0 failures, `test_review_helium_d09_r2.py` 6/6, `test_font_pairs.py`, `test_font_shaping.py`, `test_font_canonical.py`, `test_arabic_layout.py`, `test_hebrew_context.py`, `test_script_marks.py`, `test_review_hebrew_marks.py`, `review_arabic_runs.py`, `review_font_budget.py`): **PASS**.
- Additional SVG suites verified by helper on `svg.slime`: `test_w1f_d09`, `closure_d09_tests`, `test_d09_codecs_gpu`, `adversarial_d09_c1`, `test_w2d_d09`, `round2_regressions` SVG checks: **PASS**.
- `git diff --check`: clean. Zero `/Users/` paths in modified/added files. Zero `TODO`/`FIXME`/stubs/skipped tests.

## Binary size (macOS ARM64 Mach-O, release `media_cli` consumer driver)

| Build | Raw size | Code size (`__TEXT,__text` + `__stubs`) | Delta vs `helium-d09-complete.md` `v2_rel` |
| --- | ---: | ---: | ---: |
| `v2_rel` (prior baseline in `helium-d09-complete.md`) | `4,215,352 B` | `3,247,012 B` | — |
| OpenType + Bidi only (before `svg.slime` changes) | `4,283,544 B` | `3,288,676 B` | `+68,192 B` (`+1.62%` raw) |
| Final unified (`arabic.slime` + `opentype.slime` + `svg.slime`) | `4,418,296 B` | `3,420,580 B` | `+202,944 B` (`+4.81%` raw / `+5.35%` code) |

Compiler, runtime, and stdlib binaries have **`+0 B`** impact. The `media_cli` growth comes directly from the new real UAX #9 Bidi, GDEF/LookupFlag, GSUB/GPOS Formats 1/2, CSS3 AST/backtracking/attribute/pseudo-class, and stroke cap/join code in `packages/media/`.

## Still honestly open
- `Arial Unicode.ttf` (`23,278,008 B`) exceeds `media_cli`'s `Fs.read_bytes` input cap, so real-world verification used `SFArabic.ttf`, `SFHebrew.ttf`, `Times New Roman.ttf`, and `STIXTwoText.ttf` alongside synthetic GSUB/GPOS Format 1/2 fixtures.
- Full Unicode `BidiTest.txt` / `BidiCharacterTest.txt` conformance corpus run and 1B-iteration fuzz campaigns remain open.
- Guarded `media_cli` consumer-driver size grew `+4.81%` vs prior `v2_rel` (`> 1%` rule noted honestly; compiler/runtime/stdlib are `+0 B`).
- `packages/media/src/svg.slime` uses bitmap font styling (`serif`/`monospace`/`sans-serif`) for `<text>` rather than invoking `opentype.slime` outlines directly inside SVG; `font-family` inheritance and distinct visual rendering are implemented.
- Linux and Windows CI reruns remain open (verified on macOS `arm64`).
