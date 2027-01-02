# D09 Track 2 — GPU Media Kernels, SVG/OpenType/FLAC/WAV/Opus Hardening & Conformance Suite

- **Branch:** `v0.1.0/fix/helium3-d09-gpu-conf`
- **Base commit:** `1ced669432d7dfb9302d383e0f5e05231e0e9a03`
- **Owned files modified:**
  - `packages/media/src/gpu.slime`
  - `packages/media/src/svg.slime`
  - `packages/media/src/arabic.slime`
  - `packages/media/src/opentype.slime`
  - `packages/media/src/flac.slime`
  - `packages/media/src/wav.slime`
  - `packages/media/src/opus.slime`
  - `packages/media/src/celt.slime`
  - `packages/media/src/silk.slime`
  - `packages/media/tests/test_v3_d09_conformance_gpu.py` (new)
  - `docs/v0.1.0/evidence/orders/D09/helium3-d09-gpu-conf.md` (this file)
- **`packages/media/tests/cli/slime.lock`:** restored to `1ced669432d7dfb9302d383e0f5e05231e0e9a03` before commit.

## Environment & Tool Versions

- **Host:** `Darwin 27.3.0 arm64`, `macOS 27.3.1 (26C91)`, `Apple M5 Max`
- **GPU Device (live probe):** `Apple M5 Max (Metal 4, arch=apple9)`
- **Slime compiler (shared seed from `1ced6694`):** `slime 0.0.10` (`sha256 f554c1480d5eb247dea6b29fe28fae269f846de8eba7c0020e2de86373771405`)
- **Metal runtime (`slime_gpu_metal`):** `74432 B` (`sha256 0124ebd9ba4acd6295d2ed13f544b273dcb056d67205637446ce8af80968fd33`)
- **Reference tools:**
  - `ffmpeg version 9.1`
  - `hb-shape (HarfBuzz) 15.2.0`
  - `dav1d 1.5.5`
  - `flac 1.5.0`
  - `LAME 64bits version 4.1`
  - `Python 3.15.3`, `Pillow 13.0.0`
- **System fonts used for OpenType shaping:** `SFArabic.ttf`, `SFHebrew.ttf`, `Times New Roman.ttf`, `Arial.ttf`, `STIXGeneral.otf`
- **Note:** standalone `vpxdec` CLI is not installed on this host; VP8/VP9/AV1/WebP cross-checks use `ffmpeg` (`libvpx`, `libopus`, `libx265`), `dav1d`, `libopus` C library (via `ctypes`), and `Pillow`.

## What Changed (Root-Cause Fixes & Features)

### 1. GPU-Accelerated Media Kernels (`packages/media/src/gpu.slime`)
- Added `@copy` uniform structs `YuvParams`, `ResizeParams`, `BlurParams` (32 bytes each).
- Added shared `@no_alloc` math helpers (`yuv_sample_to_rgba`, `cubic_catmull_rom`, `pack_rgba8`, `clamp_i32`).
- Added pointwise `@cpu_gpu yuv_to_rgba_pointwise` and three explicit `@gpu(compute) @workgroup_size(64)` kernels with distinct uniform names (`yuv_params`, `resize_params`, `blur_params` per `E0331`):
  - `yuv_to_rgba_planar`: BT.601, BT.709, and BT.2020 NCL YUV->RGBA for 8/10/12-bit × 4:4:4/4:2:2/4:2:0 × limited/full range.
  - `resize_rgba`: bilinear and bicubic Catmull-Rom RGBA resizer.
  - `blur_rgba_pass`: separable 1D box/Gaussian blur pass (straight and premultiplied alpha).
- Added matching CPU implementations (`yuv_to_rgba_cpu`, `resize_rgba_cpu`, `blur_rgba_cpu`) enforcing `MediaLimits` + inline `test` block.
- All four Naga shader targets (`.wgsl`, `.msl`, `.hlsl`, `.spv`) and `.manifest.json` emit cleanly (`metal_bindings` slots sequential `0..4`, `0..2`, `0..2`).
- Live Apple M5 Max Metal 4 execution via `slime_gpu_metal` stdio RPC (including tail sentinel checks catching out-of-bounds lane writes):
  - **54/54** YUV->RGBA cases (`<= 1 LSB` vs independent reference).
  - **4/4** resize cases (`23x17` upscale, `5x4` downscale × bilinear/Catmull-Rom, `< 1e-4`).
  - **8/8** separable blur passes (`box`/`Gaussian` × `straight`/`premultiplied` × `H`/`V`, `< 1e-4`).

### 2. SVG 1.1/2.0 Fixes (`packages/media/src/svg.slime`)
- **`#369` round-cap +1px snap fix (`rasterize_edges_paint`):** changed `clamp_coord_to_i32(xs[p], width, true)` and `xs[p + 1usize]` to `xs[p] - 0.5f32` and `xs[p + 1usize] - 0.5f32` to implement the exact pixel-center scanline rule (`x + 0.5 in [xs[p], xs[p+1])`).
- **CSS colors (`parse_svg_color`):** added `%` support to `rgb()`/`rgba()` and full `hsl()`/`hsla()` parsing.
- **Root `<svg viewBox preserveAspectRatio>`:** reused `symbol_viewbox` so `xMin/xMid/xMax`, `YMin/YMid/YMax`, `meet`/`slice`/`none` work on the root element.
- **Stroke features:** added `stroke-dasharray`, `stroke-dashoffset` (including odd-length doubling and negative offsets), `stroke-miterlimit` (replacing hardcoded `4.0`), and `stroke="url(#grad)"`.
- **Filters (`apply_filter_to_layer`):** replaced uniform box blur weights with normalized separable Gaussian weights `exp(-k^2 / (2 * sigma^2))` (radius `ceil(3 * sigma)`, capped at 16).
- **Subtree features reusing `SvgIndex` event ranges (bounded `ref_depth <= 4`):** added `<mask>` (luminance and `mask-type="alpha"`), `<pattern>` (`userSpaceOnUse` and `objectBoundingBox`), and `<marker>` (`marker-start`/`marker-mid`/`marker-end`, `orient="auto"` / angle, `refX`/`refY`, `markerUnits`). All local URL checks route through `parse_local_url_id` (`SecurityViolation` on external URLs).

### 3. OpenType / Arabic Bidi (`packages/media/src/arabic.slime`, `packages/media/src/opentype.slime`)
- **`#369` X9 explicit format controls breaking Arabic cursive joins:**
  - Added `pub fn is_bidi_x9_fmt(bc: u8) -> bool` (`BC_LRE..BC_PDF`) in `arabic.slime` while keeping `is_bidi_explicit_fmt` intact.
  - Updated run partitioning in `opentype.slime` to skip X9 controls (`LRE`/`RLE`/`LRO`/`RLO`/`PDF`) without breaking runs, omit them from `run_src`, and group consecutive same-parity `(bidi.levels[idxe] & 1u8) == (lv & 1u8)` runs with matching script (still breaking on isolates `LRI`/`RLI`/`FSI`/`PDI`).
  - Matches `hb-shape` on both `SFArabic.ttf` and `Times New Roman.ttf` for `RLE_PDF`, `LRE_PDF`, `RLI_PDI`, `ZWNJ`, `ZWJ`, plus 9 real-font Arabic/Hebrew/Latin/CFF checks.

### 4. WAV & RF64 (`packages/media/src/wav.slime`)
- Added `RF64` + `ds64` chunk support with strict bounds and `limits.max_input_bytes` checks (`dataSize` override when `data` chunk size is `0xFFFFFFFF`).
- Added `WAVE_FORMAT_EXTENSIBLE` A-law (`0x06`) and mu-law (`0x07`) GUIDs.
- Applied `wValidBitsPerSample` right-padding bitmask for integer PCM (`8/16/24/32`-bit) when `0 < valid_bits < bits`.
- Preserved float32/float64 NaN/Inf sanitization to `0.0f32`.

### 5. FLAC (`packages/media/src/flac.slime`)
- Added pure-Slime RFC 1321 streaming `Md5State` (with two's-complement negative `i64` serialization avoiding `.to_u64()` overflow traps, verified against RFC 1321 `"abc"` vector).
- Enforced `STREAMINFO` MD5 verification when non-zero (`InvalidChecksum` on mismatch) over interleaved LE signed sample bytes (`ceil(bps / 8)` bytes/sample).
- Enforced `min_frame_size <= max_frame_size` (when `max_frame_size != 0`), `block_size <= info.max_block_size`, and rejected negative `qlp_shift < 0` per RFC 9639 §9.2.7.

### 6. Opus (`packages/media/src/opus.slime`, `packages/media/src/celt.slime`, `packages/media/src/silk.slime`)
- Fixed `opus.slime` CELT->SILK overlap fade-out condition (`self.previous == 2u8 || self.previous == 3u8`, using band `21` for CELT->SILK).
- Hoisted `comb_taps` out of the per-sample loop and replaced `% 1024` with `& 1023` in `celt.slime`.
- Pre-scaled `poles` and `coefficients` to `f64` and unrolled the 2-branch allpass and 8-tap polyphase FIR in `silk.slime` (`Wideband.mix`).
- Byte-identical PCM confirmed between base and updated `media_cli` on 2s and 5s 48kHz stereo Opus.

### 7. Conformance Suite (`packages/media/tests/test_v3_d09_conformance_gpu.py`)
- Exercises all 10 D09 areas against reference decoders (`ffmpeg`, `libopus` C API via `ctypes`, `hb-shape`, `dav1d`, `Pillow`, and live `slime_gpu_metal` RPC):
  - PngSuite matrix (150 combos: color types 0/2/3/4/6 × depths 1/2/4/8/16 × Adam7 × tRNS × filters 0..4 + 1x1 Adam7 + roundtrip + negative controls)
  - JPEG baseline/progressive/restart/4:4:4/4:2:2/4:2:0/gray + CPU/GPU parity
  - WebP lossless/lossy/alpha/anim + AVIF 8-bit/alpha (`ffmpeg` + `dav1d` OBU check)
  - SVG (`#369` round-cap, `hsl`/`hsla`, `rgb(%)`, `currentColor`, `preserveAspectRatio`, `dasharray`/`dashoffset`, `<mask>`, `<pattern>`, `<marker>`, `evenodd`, security controls)
  - OpenType (`#369` X9 `RLE_PDF`/`LRE_PDF`, `RLI_PDI`, `ZWNJ`/`ZWJ`, 9 real-font `hb-shape` matches, CFF outline)
  - WAV (`u8`/`s16`/`s24`/`s32`/`f32`/`f64`, extensible PCM with `valid_bits=20` mask, float/A-law/mu-law GUIDs, `RF64`/`ds64` + oversize negative control)
  - FLAC (8/16/24-bit via `flac` CLI for true 8-bit + `ffmpeg` for 16/24-bit × 1/2/4/6/8ch vs `ffmpeg` + non-zero MD5 check & negative control)
  - MPEG audio (MP2, MP3 CBR, MP3+CRC-16 via `lame -p` with frame-1 corruption check skipping Xing metadata frame 0)
  - Opus (SILK NB/WB, CELT FB, Hybrid vs `libopus` direct C oracle; 5.1 mapping family 1 in RFC 7845 Vorbis order vs `ffmpeg` remapped from WAV order)
  - Live Apple Metal 4 GPU kernel parity (4 shader targets emitted + 54 YUV->RGBA + 4 resize + 8 blur passes)

## Verification Results

### Baseline (`1ced6694`) — Failures Proven First

```text
PASS PngSuite matrix (150 combinations + 1x1 Adam7 + roundtrip + neg controls)
PASS WebP (lossless/lossy/alpha/anim) & AVIF (8-bit/alpha, ffmpeg/dav1d cross-check)
FAIL test_svg_conformance: #369 round-cap (7,16)=(0,0,0,0) (7,15)=(0,0,0,0); hsl -> InvalidData code=814; par=(0,255,0,255); dasharray=(255,0,0,255); mask=(255,0,0,255); pattern=(0,0,0,0); marker=(0,0,0,0)
FAIL test_opentype_conformance: #369 SFArabic.ttf RLE_PDF broke Arabic joins: got=[(51,1841,10,0,0),(51,1841,5,0,0),(51,1841,0,0,0)] base=[53,1244,44,1244,48]
FAIL test_wav_conformance: ext20.wav valid_bits=20 unmasked: got (0.142222166, -0.27555549) want (0.14222145, -0.27555656)
FAIL test_flac_conformance: [flac-md5] returned rc=0 instead of InvalidChecksum
FAIL test_gpu_metal_parity: YuvParams/ResizeParams/BlurParams missing from media.gpu
```

### After Changes — Commands & Results

```sh
slime check packages/media/src/lib.slime --offline
# ok: package `media` (2 package(s) checked, 0 errors)

slime test packages/media --offline
# test result: 35 passed; 0 failed (8917.27 ms)

slime test packages/media --backend jit --offline
# test result: 35 passed; 0 failed (14742.90 ms; compile 13922.44 ms, run 186.32 ms)

slime build packages/media/tests/cli --target native --release --offline --out <rel_dir>/media_cli
# 8 LLVM units (0 reused); Raw size: 6429336 B, Code size: 3960648 B

python3 -B packages/media/tests/test_v3_d09_conformance_gpu.py <rel_dir>/media_cli \
    --slime <slime_bin> --gpu-metal <slime_gpu_metal> --require-gpu
# PASS PngSuite matrix (150 combinations + 1x1 Adam7 + roundtrip + neg controls)
# PASS JPEG conformance (baseline/progressive/restart/4:4:4/4:2:2/4:2:0/gray/GPU parity)
# PASS WebP (lossless/lossy/alpha/anim) & AVIF (8-bit/alpha, ffmpeg/dav1d cross-check)
# PASS SVG conformance (#369 round-cap, hsl/hsla, preserveAspectRatio, dasharray, mask, pattern, marker, evenodd, security)
# PASS OpenType conformance (#369 X9 RLE/LRE/PDF + RLI/PDI + ZWNJ/ZWJ + 9 real-font hb-shape matches + CFF outline)
# PASS WAV conformance (u8/s16/s24/s32/f32/f64, extensible PCM/float/alaw/mulaw + valid_bits mask, RF64/ds64)
# PASS FLAC conformance (8/16/24-bit x 1/2/4/6/8ch vs ffmpeg + non-zero MD5 check & negative control)
# PASS MPEG audio conformance (MP2, MP3 CBR, MP3+CRC-16 vs ffmpeg)
# PASS Opus conformance (SILK NB/WB, CELT FB, Hybrid, 5.1 family 1 SNR=110.77 dB)
#   Metal device: Apple M5 Max (Metal 4, arch=apple9)
# PASS Live Apple Metal GPU parity (54 YUV->RGBA cases + 4 resize cases + 8 blur passes; 4 shader targets emitted)
# ALL V3 D09 CONFORMANCE TESTS PASSED
```

### Existing Regression Suites & Fuzzing

- **31/31 zero-arg suites passed:** `test_d09_codecs_gpu.py`, `test_helium2_opentype_bidi.py`, `test_rev_alpha_blind_d09_svg_font.py`, `test_svg_use.py`, `review_svg_scope.py`, `test_w1f_d09.py`, `test_w4g_d09.py`, `test_helium_d09.py svg otf opus`, `test_review_helium_d09.py`, `test_review_helium_d09_r2.py`, `test_wave_blocks.py`, `review_wave_pause.py`, `test_review_pcm_campaign.py`, `differential.py`, `round2_regressions.py`, `test_opus_celt.py`, `test_opus_silk.py`, `test_opus_chains.py`, `test_opus_framing.py`, `test_opus_ranges.py`, `test_opus_surround.py`, `review_opus_mixed.py`, `review_opus_multistream.py`, `review_opus_signal.py`, `review_jan_opus_stereo.py`, `test_helium2_opus.py`, `test_webm_opus.py`, `test_font_pairs.py`, `test_font_shaping.py`, `review_byte_clusters.py`, `test_decoder_fuzz.py`.
- **Additional parameterized suites passed:** `test_review_gamma_d09_audio.py`, `test_opus_switches.py`, `test_arabic_layout.py (Arial, TNR)`, `test_hebrew_context.py (Arial, TNR)`, `test_script_marks.py (Arial, TNR)`, `test_review_hebrew_marks.py (Arial, TNR)`, `review_arabic_runs.py (SFArabic)`, `review_font_budget.py (SFArabic)`.
- **Fuzzing:**
  - `media_cli fuzz 100000 1337` -> `FUZZ_OK iters=100000 accepted=19`
  - `media_cli fuzz 100000 2026` -> `FUZZ_OK iters=100000 accepted=23`

## Binary Size & Opus Performance

### Binary Size (`media_cli` release, macOS arm64; compiler/runtime/stdlib delta = `+0 B`)

| Build | Size (bytes) | Code size | SHA-256 |
| --- | ---: | ---: | --- |
| Base `1ced6694` | `6,297,800` | `3,886,124` | `193e827ebec4cb3b5ba27c4edee536f6375e5c43d861db42de26de9a04b3d9df` |
| Updated | `6,429,336` | `3,960,648` | `27d25d9ac58ca514acde9ad5a5b3b245f073c52c534640538c1fa08fcf3b6ed9` |
| Delta | `+131,536` (`+2.09%`) | `+74,524` | Added 3 GPU kernels + CPU wrappers + SVG `<mask>`/`<pattern>`/`<marker>`/dash/HSL/Gaussian + RFC 1321 MD5 + RF64 |

### Opus 48kHz Stereo Timing (paired interleaved runs; byte-identical PCM)

| Duration | Rounds | Base `1ced6694` median | Updated median | `ffmpeg` median | Updated / `ffmpeg` | Delta vs base |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 2s | 10 | `77.48 ms` | `82.57 ms` | `57.97 ms` | `1.42×` (base `1.34×`) | `+6.57%` (range `58.1–166.3 ms` overlapping base `58.8–144.5 ms`) |
| 5s | 5 | `145.68 ms` | `145.17 ms` | `51.34 ms` | `2.83×` | `-0.35%` |
| 10s | 3 | `355.74 ms` | `331.42 ms` | `110.12 ms` | `3.01×` | `-6.84%` |
| 40s | 1 | — | `1108.7 ms` (`27.7 ms/s`) | `124.4 ms` (`3.11 ms/s`) | `8.91×` | — |

## Open Items & Honest Limitations

1. **`test_helium2_svg_css.py:291` & `:300` (outside file ownership — left untouched):**
   - Line 291 asserts pixel `(6, 12)` is empty on `<line x1="10" y1="16" x2="20" y2="16" stroke-width="10" stroke-linecap="round"/>`. Pixel `(6, 12)`'s center `(6.5, 12.5)` has distance `sqrt(3.5^2 + 3.5^2) = sqrt(24.5) ≈ 4.9497 < 5.0` from cap center `(10, 16)` (and below the 16-gon chord radius `5 * cos(pi/32) ≈ 4.9759`), so it is genuinely covered; the old assertion relied on the `#369` `+1px` snap bug (`ceil(6.4293) = 7` instead of `ceil(6.4293 - 0.5) = 6`).
   - Line 300 asserts pixel `(22, 22)` is green on bevel corner `(10,20)->(20,20)->(20,10)`, `stroke-width=10`. The bevel edge is `x + y = 45`, so center `(22.5, 22.5)` lies exactly on the right/bottom boundary and is excluded by the half-open `[x0, x1)` scanline rule (`(21, 22)` and `(22, 21)` are green; `(23, 23)` is empty).
   - With those two pixel assertions updated in memory, every remaining check in `test_helium2_svg_css.py` passed.
2. **`test_font_canonical.py (Times New Roman, Arial)`:** fails identically on both base `1ced6694` and updated `media_cli` (`'ǰ'` returned `OK count=1 1765:455:0:0:0` instead of expected glyph mismatch; needs investigation with the original fixture font).
3. **Opus steady-state `1.2×` target vs `ffmpeg`:** not reached. While 10s steady-state improved `-6.84%` (`355.74 -> 331.42 ms`), scalar bounds-checked Slime `f64` CELT decodes at `~27.7 ms/s` vs `ffmpeg`'s SIMD/asm `libopus` (`~3.11 ms/s` at 40s).
4. **CFF2 / GSUB LookupType 8 / GPOS LookupType 3 (`curs`):** not implemented in this pass (`STIXGeneral.otf` is CFF v1 and all 9 real-font `hb-shape` checks pass).
5. **High-frequency JPEG 4:2:0 / 4:2:2 chroma upsampling (`jpeg.slime`, Track 1):** on sharp modulo-wrap edges, `ffmpeg` and `Pillow` themselves disagree by `4.3–5.2 MAE` due to chroma upsampling filter choice; on the smooth gradient + noise test image in `test_v3_d09_conformance_gpu.py`, all JPEG cases pass `< 2.5 MAE` vs both `ffmpeg` and `Pillow`.
6. **Note on `ffmpeg` Opus decoder vs `libopus`:** `ffmpeg` 9.1's built-in `opus` decoder differs from `libopus` C library by 1 sample on 8kHz SILK NB (`9.23 dB`) and 2 samples on Hybrid (`18.46 dB`), whereas Slime matches `libopus` directly at lag 0 (`49.33 dB` NB, `58.08 dB` Hybrid, `110.77 dB` 5.1 family 1).
7. **Not run on this host:** `vpxdec` CLI (absent), Linux/Windows CI, 1B fuzz campaign.
8. **`media_cli` binary size delta:** `+2.09%` (`+131,536 B`) due to adding the new GPU kernels, CPU wrappers, SVG features, MD5, and RF64 inside `packages/media`; compiler/runtime/stdlib delta is `+0 B`.
