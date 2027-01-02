# D09 · Helium media closures (multi-`stsd` MP4, Ogg serial filtering, SVG CSS3 cascade, CFF v1 + GSUB 2/3/5/6, AVIF GPU)

- **Branch:** `v0.1.0/fix/helium-d09-media` (base `63495054`, `origin/v0.1.0/fix/jan-progress`)
- **Author:** `helium-d09-media`
- **TDD failing-test commit:** `84e6205e` (`test(d09): add failing TDD suite for multi-stsd, opus serial, svg cascade, cff/gsub, avif gpu`)
- **Implementation commit:** `d4195dfc` (`feat(d09): multi-stsd MP4, Ogg serial filter, SVG CSS3 cascade, CFF/GSUB 2-6, AVIF GPU`)
- **Scope:** strictly `packages/media/` and this evidence file (`+0 B` compiler/runtime/stdlib impact; `git diff --stat 63495054 -- crates/ runtime/ std/` is empty).
- **Machine & tools:** macOS `27.3.1` `arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `LLVM/LLD 23`, `Python 3.15.3`, `PIL 13.0.0`, `ffmpeg version 9.1`, `hb-shape (HarfBuzz) 15.2.0`.

## Note on already-closed items on `63495054`

Inspection of `63495054` confirmed that fragmented MP4 (`moof`/`traf`/`tfhd`/`trun`/`tfdt`/`trex`), single-stream BOS-latched Ogg serial skipping in `opus.slime`, SVG elliptical arcs (`A`/`a`) and `skewX`/`skewY` transforms, and `jpeg_ycbcr_u8_to_rgba_u8` / `composite_over_u8` calls in `jpeg.slime`, `svg.slime`, and `webp.slime` were already implemented and retained untouched. This batch closes the real remaining gaps in each family.

## Closures implemented

1. **MP4 multi-sample-description indexing (`mp4.slime`, `h264.slime`, `hevc.slime`, `av1.slime`):**
   - Replaced the single-description restriction (`stsd` entry count `== 1`, `stsc` id `== 1`, `tfhd`/`trex` description `== 1`) for video tracks with bounded `configs: Vec<Span>`, `in_bands: Vec<bool>`, and sparse `sample_descs: Vec<u16>` (empty when `entry_count == 1`, zero extra allocation for single-description tracks).
   - Validates matching codec tags and uniform `(width, height)` across every `stsd` entry, keeping `data_reference_index == 1` and self-contained local `dref`.
   - Wired description switching into `decode_mp4_h264*` (`parse_avcc_entry` + `decode_frames_multi`), `decode_mp4_hevc*` (`state.configure` per active descriptor including mixed `hvc1`/`hev1`), and `decode_mp4_av1*` (contiguous descriptor runs).
   - Picture tracks (`avif_tracks`) retain the single-description requirement.
2. **Ogg/Opus explicit logical serial-number filtering (`opus.slime`):**
   - Added `probe_opus_ogg_serial(data, serial, limits)` and `decode_opus_ogg_serial(data, serial, limits)` backed by `OggCursor.target_serial`.
   - Cleanly selects any requested Opus logical stream out of multiplexed multi-Opus Ogg containers (while verifying framing and Ogg CRC-32 on every container page) and fails closed with `InvalidHeader` when the serial is missing, belongs to a non-Opus stream, or lacks a valid BOS `OpusHead`.
3. **SVG CSS3 cascade & selectors (`svg.slime`):**
   - Replaced document-order simple-selector matching with CSS3 specificity packing (`(ids << 16) | (classes << 8) | tags`), universal `*`, compound selectors (`rect.cmp.two`, `#id.cls`), descendant selectors (`g.outer rect.inner`) backed by an element `AncestorNode` stack synchronized across `<use>` expansions, source-order tie-breaking, `!important` precedence (normal stylesheet -> normal inline -> `!important` stylesheet -> `!important` inline), and inherited `color` / `currentColor` resolution.
   - Preserves unconditional `has_forbidden_css` security validation across every rule and inline `style` attribute.
4. **OpenType CFF v1 outlines, geometric mark placement without `GPOS`, and GSUB types 2/3/5/6 (`cff.slime`, `opentype.slime`):**
   - Added pure-Slime bounded CFF v1 (`CFF `) parser and Type 2 CharString interpreter (`cff.slime`) supporting name-keyed and CID-keyed (`FDArray`/`FDSelect` formats 0 and 3) fonts, local/global subroutines with `limits.max_depth` and `65,536`-step budgets, hintmask/cntrmask, flex operators, and exact cubic Bezier derivative extrema for bounding boxes.
   - Wired `cff.slime` into `read_glyph_outline` and `stack_marks` so CFF/OTF fonts without `GPOS` perform geometric above/below/attached mark placement identically to TrueType `glyf`.
   - Extended `substitute()` in `opentype.slime` with GSUB LookupType 2 (`MultipleSubst` fmt 1 with `capacity` output enforcement), LookupType 3 (`AlternateSubst` fmt 1, index 0), LookupType 5 (`ContextualSubst` fmt 3), and LookupType 6 (`ChainingContextualSubst` fmt 3), unwrapping Extension type 7 and rejecting recursive contextual child lookups (`UnsupportedFeature`).
5. **AVIF `@cpu_gpu` kernel wiring (`avif.slime`):**
   - Added `decode_avif_with_gpu(data, limits)` routing 8-bit limited-range BT.601 (`matrix` 2/5/6), BT.709 (`matrix` 1), and BT.2020 (`matrix` 9) conversion through `media.gpu`'s `@cpu_gpu` kernels (`ycbcr_bt601_to_rgba`, `ycbcr_bt709_to_rgba`, `ycbcr_bt2020_to_rgba`), preserving exact rational integer CPU decoding in `decode_avif` and falling back cleanly for full-range, monochrome, GBR, and 10-bit streams.
6. **Consumer CLI hooks (`packages/media/tests/cli/src/main.slime`, refreshed `slime.lock`):**
   - Added `avif-decode-gpu`, `opus-probe-serial`, `opus-decode-serial`, and `font-glyph-box` (preserving `font-glyph` output format verbatim).

## TDD baseline failures (on `63495054` / `media_cli_base`)

```sh
MCLI="$CARGO_TARGET_DIR/media_cli_base/media_cli"
for g in mp4 opus svg otf avif; do
  python3 -B packages/media/tests/test_helium_d09.py "$MCLI" "$g"
done
```

Observed on `media_cli_base` (`4,622,008 B`):
- `mp4`: `ERR UnsupportedFeature offset=6262 code=1909`
- `opus`: `ERR unknown_command` (`opus-probe-serial`)
- `svg`: `ERR InvalidData offset=0 code=814`
- `otf`: `ERR unknown_command` (`font-glyph-box`; CFF outline returned `UnsupportedFeature 981/982`)
- `avif`: `ERR unknown_command` (`avif-decode-gpu`)

## Verification commands and observed results (on `d4195dfc`)

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="/Users/rcourson/Documents/Vibe/slime/.slime-local/targets/helium-d09-media"
cargo build --locked --offline -p slime-cli
"$CARGO_TARGET_DIR/debug/slime" check packages/media --offline
"$CARGO_TARGET_DIR/debug/slime" check --locked packages/media/tests/cli/src/main.slime
"$CARGO_TARGET_DIR/debug/slime" build packages/media/tests/cli --out "$CARGO_TARGET_DIR/media_cli_after" --target native --offline
"$CARGO_TARGET_DIR/debug/slime" test packages/media --offline --no-record --json
"$CARGO_TARGET_DIR/debug/slime" test packages/media/src/gpu.slime --gpu-oracle --json
python3 -B packages/media/tests/test_helium_d09.py "$CARGO_TARGET_DIR/media_cli_after/media_cli"
"$CARGO_TARGET_DIR/media_cli_after/media_cli" fuzz 200000 1337
"$CARGO_TARGET_DIR/media_cli_after/media_cli" fuzz 200000 2026
"$CARGO_TARGET_DIR/media_cli_after/media_cli" fuzz 200000 4242
```

- `slime check packages/media --offline`: `ok: package media (2 package(s) checked, 0 errors)`
- `slime check --locked packages/media/tests/cli/src/main.slime`: `ok: package media_cli (3 package(s) checked, 0 errors)`
- `slime test packages/media --offline --no-record --json`: **`passed: 27, failed: 0`** (`17,373.4 ms`)
- `slime test packages/media/src/gpu.slime --gpu-oracle --json`: **`passed: 8, failed: 0`** (`34.4 ms`, `verified_records: 65, untouched_tail: 63` on all 8 kernels)
- `test_helium_d09.py`: **`ALL HELIUM D09 TESTS PASSED`**:
  - `PASS mp4 multi-sample-description (stsc + fragmented + HEVC + 6 fail-closed controls)` (byte-exact vs `ffmpeg`)
  - `PASS opus multiplexed Ogg serial-number filtering (vs ffmpeg libopus + 4 fail-closed controls)` (bit-exact `mux == solo`, `< 0.05` max diff vs `libopus`)
  - `PASS svg CSS cascade (specificity, compound, descendant, tie-break, !important, currentColor)` (+ `SecurityViolation` control)
  - `PASS opentype CFF outlines + geometric marks + GSUB types 2/6 (vs HarfBuzz + fail-closed bomb)`:
    - Synthetic CFF `box=(50,0,450,700)` and geometric mark offset `(-450, 212)` exact
    - Subr recursion bomb rejected with `DepthExceeded`
    - GPOS-stripped `STIXGeneral.otf` `'A'`, `'q'` bboxes and `q\u0301` / `A\u0323` (`(-131, 28)`) matched `hb-shape --show-extents` exactly
    - `gsub26.ttf` matched `hb-shape 15.2.0` verbatim: `"AB" -> [gid10, gid12, gid2]`, `"A" -> [gid10, gid11]`
  - `PASS avif-decode-gpu wiring (BT.601, BT.709, BT.2020 max_diff <= 1 vs exact rational CPU)`
- Real system CFF `.otf` smoke check (`gid` 1, 2, 5, 10, 20): 25/25 `OK` with 0 errors across `STIXNonUni.otf`, `STIXGeneral.otf`, `NotoSansGunjalaGondi-Regular.otf`, `NotoSansJavanese-Regular.otf`, and `STIXTwoMath.otf`.
- 25 existing regression suites all passed: `closure_d09_tests`, `test_d09_codecs_gpu`, `test_w1f_d09`, `test_svg_use`, `test_font_shaping`, `test_mp4_video`, `test_mp4_fragments`, `test_mp4_timeline`, `test_mp4_edits`, `test_hevc_mp4`, `test_avif_grid`, `test_avif_main10`, `test_avif_playback`, `test_opus_chains`, `test_opus_surround`, `test_opus_switches`, `test_opus_celt`, `test_decoder_fuzz`, `test_h264_video`, `test_av1_containers`, `test_jpeg_ycck`, `test_font_canonical`, `test_script_marks`, `test_arabic_layout`, `test_hebrew_context`.
- Seeded native fuzz: `FUZZ_OK iters=200000 accepted=33` (seed `1337`), `accepted=37` (seed `2026`), `accepted=30` (seed `4242`), **0 traps**.

## Native `media_cli` size impact

| Build | Raw size (Mach-O arm64) | Code size (`__TEXT,__text` + `__stubs`) | Delta |
| --- | ---: | ---: | ---: |
| Base (`63495054`) | `4,622,008 B` | `3,617,520 B` | — |
| After (`d4195dfc`) | `4,724,600 B` | `3,699,440 B` | **`+102,592 B` (`+2.22%` raw, `+2.26%` code)** |

Note: compiler/runtime/stdlib binary delta is **`+0 B`**.

## Pre-existing failures observed (untouched, reproduced identically on base `63495054`)

1. `packages/media/tests/round2_regressions.py:191` (`jpeg app14 ycck`) expects `UnsupportedFeature` on `ycck.jpg`, while both base `media_cli_base` and `media_cli_after` return `ERR InvalidData offset=101 code=556` (leftover expectation after YCCK support landed in `ycck.md`).
2. `slime build packages/media/src/gpu.slime --lib --target web --release --emit-shaders` fails with `error[E0611]: type Vec is not directly ABI-exportable` at pre-existing `packages/media/src/gpu.slime:148` (`convert_jpeg_ycbcr_packed_to_rgba(ycbcr: [u8]) -> Vec<u8>`). `gpu.slime` was intentionally left untouched.

## Still honestly open

- Full `media_cli` dev native driver grew `+2.22%` (`> 1%` guarded binary rule on this test driver); release/guarded binary size qualification and throughput optimization toward `1.2×` of leading C decoders remain open.
- Remaining codec profiles: AV1 12-bit / super-resolution / film grain, HEVC tiles / dependent slices / long-term references, AVC long-term references / transform bypass, VP9 profiles 1 and 3 / scaled display sizes, standalone fragmented MP4 segments without init movie, encrypted/external-reference MP4 tracks, full Unicode bidirectional paragraph itemization, remaining GSUB/GPOS contextual formats 1 and 2 + mark filtering sets, full CSS3 combinators/selectors/inheritance beyond descendant/compound/`!important`/`currentColor`.
- External qualification: 1 billion fuzz runs per format, official conformance corpora, physical GPU shader dispatch, Linux/Windows CI reruns.

## Review rework (from `origin/v0.1.0/review/helium-d09-media` @ `2f5949af`)

Fast-forwarded `2f5949af` (`packages/media/tests/test_review_helium_d09.py`, untouched) and fixed all 5 root causes reported by `helium-rev-d09`:

1. **CFF v1 bbox `i16` overflow (`packages/media/src/opentype.slime`):** added `checked_coord_i16` (`[-32768, 32767]`, returning `Err(.IntegerOverflow, offset, 983)`) instead of `checked_coord_i32(...)?.to_i16()`.
2. **SVG `<use>` `ancestors` stack balance (`packages/media/src/svg.slime`):** pushed the expanded `<use>` `AncestorNode` alongside `stack.push(st)` and `tag_stack.push(1u8)` so both self-closing (`done.self_closing`) and paired `EndElem` pops leave parent `<g>` / `<svg>` ancestors intact.
3. **SVG `currentColor` cascade order (`packages/media/src/svg.slime`):** added `fill_current`/`stroke_current` flags on `StyleState` (reset at entry so children inherit computed colors, never keyword `currentColor`), updated presentation and CSS decl handling via `is_current_color`, and resolved both after all 4 cascade passes (normal sheet, normal inline, `!important` sheet, `!important` inline).
4. **OpenType GSUB Extension 7 & contextual `shift` (`packages/media/src/opentype.slime`):** gated contextual ops `5`/`6` on `only == 0u16`, passed `only` into child `match_leaf_gsub`, unwrapped Extension 7 when rejecting nested `5`/`6` children, and changed `shift` from saturating `usize` to signed `i64` (advancing `pos` safely when `pos + input_len + shift > pos`, else `pos + 1`).
5. **MP4 multi-`stsd` inter-descriptor switching (`packages/media/src/h264.slime`, `packages/media/src/av1.slime`):**
   - `h264.slime`: in `decode_frames_multi`, allowed multi-`stsd` descriptor switches with matching dimensions at IDR frames (`switched_layout && !idr` still returns `Err(.UnsupportedFeature, ..., 1447)`).
   - `av1.slime`: added `parse_av1c_seq` and `packet_depth_multi` so `track_depth` decodes the whole track in a single `decode_obus` call (preserving all 8 reference slots across `desc 1 -> 2`), validating each switched descriptor's `av1C` bytes `1..=2` and sequence header against initial `av1C` `base_seq` (without being broken by packet 0's in-band `intra_bit`/`loop_bit` replacement of `first`).

### Rework verification

- `slime check packages/media --offline`: `ok: package media (2 package(s) checked, 0 errors)`
- `slime check --locked packages/media/tests/cli/src/main.slime`: `ok: package media_cli (3 package(s) checked, 0 errors)` (updated `packages/media/tests/cli/slime.lock` hash to `13c907e8aeb6b9558195b32e0881a69c941cdb5c4dcf266bcdc952c5e3ddc677`)
- `python3 -B packages/media/tests/test_review_helium_d09.py <media_cli>`: **81/81 PASS (`SUMMARY: 0 failure(s)`)**
- `python3 -B packages/media/tests/test_helium_d09.py <media_cli>`: **5/5 PASS (`ALL HELIUM D09 TESTS PASSED`)**
- `slime test packages/media --offline --no-record --json`: **27/27 PASS** (`19,850.256 ms`)
- Existing regression suites: **10/10 PASS (`ALL_10_REGRESSIONS_OK`)** (`test_svg_use`, `test_mp4_fragments`, `test_mp4_video`, `test_h264_video`, `test_av1_containers`, `test_font_shaping`, `test_opus_chains`, `closure_d09_tests`, `test_d09_codecs_gpu`, `test_w1f_d09`)
- Native `media_cli` dev size after rework: `4,724,600 B` -> **`4,724,872 B`** (`+272 B`, `+0.006%` vs `fff852ee`; code `3,699,440 B` -> `3,704,944 B`).

### Round 2 rework (from `origin/v0.1.0/review/helium-d09-media` @ `ad523ac3`)

- Fixed GSUB 5/6 `sequenceIndex` indexing in `packages/media/src/opentype.slime`: track `cur_len: i64 = input_len.to_i64()`, skip records where `seq_idx.to_i64() >= cur_len`, index directly as `target = pos + seq_idx` in the already-modified glyph sequence (no `shift` added inside the loop), update `cur_len = cur_len + repl.len() - cons`, and advance `pos` using `pos + cur_len` (or `pos + 1` if non-positive).
- Updated `packages/media/tests/cli/slime.lock` (`29dde83909e66ad80c91d3f6e0eaabe4641fdd8b9533c61d8595814fd59380d5`). `test_review_helium_d09_r2.py` untouched.
- Verification: `test_review_helium_d09_r2.py` **6/6 PASS (`SUMMARY: 0 failure(s)`)**, `test_review_helium_d09.py` **81/81 PASS (`SUMMARY: 0 failure(s)`)**, `test_helium_d09.py` **5/5 PASS**, `test_font_shaping.py` **PASS**, `slime test packages/media --offline --no-record --json` **27/27 PASS** (`27,061.263 ms`), `media_cli` dev size **`4,724,872 B`** (code `3,704,880 B`, `-64 B` vs `dcaaab62`).
