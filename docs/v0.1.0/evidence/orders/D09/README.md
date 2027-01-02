# D09 · Pictures, fonts, sound and video files — Evidence

## Candidate implementation and qualification

The [brief](../../../work/D09.md) now has safe Slime reconstruction or shaping
paths for each named family. D09 remains provisional. See the
[package support matrix](../../../../../packages/media/README.md) for the
specific profiles and limits. Earlier sections record what was true on the
build under test, including gaps addressed by later commits.

| Implementation as of a7207d52 | Representative comparisons under `packages/media/tests/` |
| --- | --- |
| PNG, APNG, JPEG, WebP stills and animation | `differential.py`, `test_apng_frames.py`, `test_webp_playback.py` |
| AVIF stills, grids, alpha and animation | `test_avif_items.py`, `test_avif_grid.py`, `test_avif_alpha.py`, `test_avif_playback.py` |
| SVG rendering and OpenType script shaping | `test_d09_codecs_gpu.py`, `test_arabic_layout.py`, `test_script_marks.py`, `test_hebrew_context.py` |
| WAV, FLAC and MPEG-1/2/2.5 Layer III PCM | `differential.py`, `test_mp3_gapless.py`, `test_mp3_lsf.py` |
| Opus SILK, CELT, Hybrid, surround and chained streams | `test_opus_switches.py`, `test_opus_surround.py`, `test_opus_chains.py` |
| AVC and HEVC, including bidirectional prediction | `test_avc_b.py`, `test_avc_matrices.py`, `test_hevc_lists.py`, `test_hevc_sets.py` |
| VP8, VP9 and AV1 inter prediction | `test_vp8_video.py`, `test_vp9_altref.py`, `test_av1_compound.py`, `test_av1_segments.py` |
| AVI, MP4 presentation and fragments, WebM video and Opus | `test_avi_playback.py`, `test_mp4_timeline.py`, `test_mp4_fragments.py`, `test_webm_live.py` |
| GPU colour conversion and compositing kernels | `test_d09_codecs_gpu.py` and shader checks below |

Coverage still excludes some profiles, such as high-bit-depth AV1, HEVC
tiles, AVC long-term references, variable-resolution VP9 and automatic
bidirectional itemization of mixed-script paragraphs. The original
acceptance targets remain open. Complete the official conformance corpora,
one billion trap-free fuzz cases per format and measurements within 1.2×
of each leading C decoder. Earlier Linux PNG RGBA and baseline JPEG results
were 2.97× and 3.41× respectively. They miss that target. GPU oracle and
shader compilation checks also need physical-device verification. Measure
performance and size on the qualified candidate, retaining all guards.

## Summary

- **Order:** `D09` (`v0.1.0/work/D09-pictures-fonts-sound-and-video-files`)
- **Base commit (`origin/v0.1.0/integration`):** `d544ba63` (initially branched from `4d40f779`, fast-forwarded to `d544ba63`)
- **Scope:** strictly pure-Slime safe package under `packages/media/` (+ consumer CLI `packages/media/tests/cli/`) and this evidence file. Zero edits to `crates/`, `runtime/`, `std/`, or `tools/ci_perf_baseline.json`. Zero perf overrides. Zero `unsafe`/`trusted` code. Zero personal absolute paths.
- **Compiler binary impact:** **+0 bytes** and **+0 ms** (zero compiler or runtime crates touched).
- **Scorecard rows:** `A01` (correctness), `A24` (application breadth — standalone capability-free `media` library consumed by separate `media_cli` package).
- **Bonus compiler bug discovered (`#816`):** While verifying `jpeg.slime`, native `slime-llvm` (dev and release, ARM64) miscompiled `[JpegComp; 4]` where `JpegComp` mixed `u8` and `i32` fields (`comps[0..2].id` all read `1` on LLVM while VM and Cranelift JIT yielded `1, 2, 3`). Reported to coordinator (`#816`), routed to `llvm-p0-builder` (`#817`) / `llvm-p0-rev` (`#818`). `packages/media/src/jpeg.slime` uses `Vec<JpegComp>` with uniform `u32`/`i32` fields cleanly.

## Machines and tool versions

- **macOS ARM64:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `LLVM 23.1.8`, `Python 3.15.3`, `PIL 13.0.0`, `ffmpeg 9.1`, `cwebp 1.6.0`
- **Linux x86-64 (`boat.dev --from slime-v010-base`, Round 1 `bx_e7wcx88m` and Round 2 `bx_jz695qp9` both deleted after verification):** kernel `7.0.0-44-generic` (Ubuntu 24.04), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `LLVM 23`, `clang-23`, `python3`, `ffmpeg` (with `libwebp` and `libaom-av1` encoders)

## Baseline (before implementation)

`packages/media/` did not exist on `4d40f779`:

```sh
ls -la packages/media
```

Result: `No such file or directory`. Existing controls `std/compress.slime`, `std/xml.slime`, and `std/assets.slime` were present and unchanged.

## Deliverables (`packages/media/`)

- `slime.toml`, `README.md`, `src/lib.slime` (`sniff_format`, re-exports)
- `src/common.slime`: `MediaFormat`, `MediaErrorKind`, `MediaError`, `MediaLimits`, `ImageRgba`, `AudioPcm`, checked `u64`/`usize` arithmetic (32/64-bit portable), bounds-checked BE/LE readers, table-driven IEEE CRC-32, Ogg CRC-32, FLAC CRC-8/CRC-16, deferred-mod Adler-32
- `src/deflate.slime`: 10-bit lookup-table RFC 1950/1951 inflater (4-byte refill, `dist == 1`/`dist >= 4` fast copy, output-size, compression-ratio bomb, and Adler-32 checks) + stored-block `zlib_store` encoder
- `src/gpu.slime`: 8 `@cpu_gpu` pointwise kernels (`ycbcr_bt601_to_rgba`, `ycbcr_bt709_to_rgba`, `ycbcr_bt2020_to_rgba`, `jpeg_ycbcr_to_rgba`, `srgb_rgba_to_linear`, `linear_rgba_to_srgb`, `premultiply_rgba`, `composite_over_rgba`)
- `src/png.slime`: full RFC 2083 decoder (color types 0/2/3/4/6, bit depths 1/2/4/8/16, `PLTE`/`tRNS`/`gAMA`/`sRGB`, all 5 filters, Adam7 interlacing, strict slice-by-4 CRC-32, zero-copy single-`IDAT`, chunk order, critical chunk check, exact scanline byte cap, register-cached RGBA8/RGB8 direct push) + lossless RGBA8 encoder
- `src/jpeg.slime`: baseline sequential (`SOF0`), extended sequential (`SOF1`), and progressive (`SOF2`) decoder (8/16-bit DQT, DHT with 8-bit fast lookup tables, 64-bit `JpegBitReader` with 4-byte non-`0xff` refill, DRI/RST0–7, byte stuffing, spectral selection, successive approximation, grayscale/YCbCr/Adobe RGB/CMYK, sampling up to 4x4, `Q10/C13` `i64` separable AAN 8x8 IDCT with NaN-safe `f32` fallback, DC-only fast path, 2-pixel chroma reuse for `4:2:0`/`4:2:2`)
- `src/webp.slime`: full RIFF/WEBP container parser (`VP8X`/`ALPH`/`ANIM`/`ANMF`/`VP8 `/`VP8L`) + full RFC 9649 `VP8L` lossless pixel decoder (Predictor 0..13, Cross-color, SubtractGreen, ColorIndexing, meta-Huffman, color cache, LZ77 + exact RFC 9649 §4.2.2 2D distance map)
- `src/avif.slime`: ISOBMFF/HEIF/AVIF box parser (`ftyp`, `meta`, `pitm`, `iloc` v0/v1/v2, `idat`, `iprp`/`ipco`/`ispe`/`av1C`/`auxC`) + AV1 OBU parser (LEB128 sizing, sequence header detection); `decode_avif` explicitly returns `UnsupportedCodec`
- `src/svg.slime`: safe SVG parser via `std.xml.parse_xml` (blocks `<!DOCTYPE>`/`<!ENTITY>` billion laughs, `<script>`, `<foreignObject>`, `<iframe>`, `<object>`, `<embed>`, external `href`, unsafe CSS) + scanline rasterizer (`viewBox`, `<g transform>` incl. `skewX`/`skewY`, safe inline `style="..."`, `rect` incl. `rx`/`ry`, `circle`, `ellipse`, `line`, `polyline`, `polygon`, `path` `M/m/L/l/H/h/V/v/C/c/S/s/Q/q/T/t/A/a/Z/z`, `nonzero`/`evenodd`, fill/stroke, opacity, Porter-Duff source-over)
- `src/opentype.slime`: sfnt directory & table bounds validation (`head`, `maxp`, `hhea`, `hmtx`, `cmap` formats 0/4/6/12, `loca` short/long, `glyf` simple + depth-bounded compound, `kern` format 0, `GSUB`/`GPOS` presence) + `shape_text`
- `src/wav.slime`: RIFF/WAVE decoder (PCM 8/16/24/32, IEEE float 32/64 with NaN/Inf sanitization, `WAVE_FORMAT_EXTENSIBLE` GUID validation, odd-byte padding) + PCM16 encoder
- `src/flac.slime`: RFC 9639 decoder (`STREAMINFO` + metadata blocks, UTF-8 coded frame/sample number, CRC-8 frame header, CRC-16 frame footer, `CONSTANT`/`VERBATIM`/`FIXED`/`LPC` subframes with `i64` accumulators, Rice/Rice2 partitions, left/right/mid-side stereo decorrelation)
- `src/mp3.slime`: ID3v2/ID3v1 skipper, MPEG-1/2/2.5 Layer I/II/III frame header validator, Xing/Info reader, Layer III side-info bounds check; `decode_mp3` explicitly returns `UnsupportedCodec`
- `src/opus.slime`: Ogg page parser with Ogg CRC-32 verification and BOS-latched logical serial filtering, `OpusHead`/`OpusTags`, RFC 6716 TOC & frame-packing validation (codes 0/1/2/3, padding bounds); `decode_opus_ogg` explicitly returns `UnsupportedCodec`
- `src/video.slime`: bounded MP4/ISOBMFF (`ftyp`/`moov`/`mvhd`/`trak`/`tkhd`/`hdlr`/`stsd`/`stsz`/`moof`/`traf`), WebM/Matroska (EBML VINT, `Segment`/`Info`/`Tracks`/`Cluster`), and AVI/RIFF (`avih`/`hdrl`) demuxers
- `tests/cli/{slime.toml,slime.lock,src/main.slime}`: separate capability-gated (`Fs`, `Console`, `Process`) consumer package linking `media` with `capabilities = []`
- `tests/differential.py`: differential, adversarial, security, fuzz, and benchmark harness

## Verification Commands & Results

### macOS ARM64

```sh
target/release/slime check packages/media/src/lib.slime
target/release/slime check packages/media/tests/cli/src/main.slime
target/release/slime test packages/media/src/gpu.slime --gpu-oracle --json
target/release/slime build packages/media/src/gpu.slime --lib --target web --release --emit-shaders -o <tmp_gpu_out>/gpu.wasm
target/release/slime build packages/media/tests/cli --release --target native -o <tmp_build>
python3 packages/media/tests/differential.py <tmp_build>/media_cli
bash tools/check_docs_codeblocks.sh
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration
```

Observed results:

- `slime check packages/media/src/lib.slime`: `ok: package media (1 package(s) checked, 0 errors)`
- `slime check packages/media/tests/cli/src/main.slime`: `ok: package media_cli (2 package(s) checked, 0 errors)`
- `slime test packages/media/src/gpu.slime --gpu-oracle --json`: `passed: 8, failed: 0`, every kernel `verified_records: 65, untouched_tail: 63` (`4.288 ms`)
- `slime build packages/media/src/gpu.slime --lib --target web --release --emit-shaders`: **11 artifacts** emitted (`WGSL`, `MSL`, `HLSL`, `SPIR-V`, `Wasm32` `17,250 B` raw / `9,857 B` gzip)
- Native ARM64 Mach-O `media_cli`: `662,984 B` raw (`522,156 B` code), built in `14 s` (LLVM 23, 8 units)
- `differential.py`:
  - `PASS png (all filters, Adam7, 1/2/4/8/16-bit, palette, tRNS, solid256, roundtrip, CRC/Adler/bombs/critical)` (byte-exact vs `PIL`/libpng)
  - `PASS jpeg (4:4:4, 4:2:2, 4:2:0, gray odd, 1x1 MAE < 2.0 vs PIL, zero-DQT rejected)` *(Round 1 originally rejected progressive `SOF2`; implemented and verified `prog_vs_base_MAE=0.0000` in the closure pass below)*
  - `PASS webp (VP8L lossless byte-exact gradient+alpha+palette vs PIL/cwebp, VP8 probed + honest UnsupportedCodec)`
  - `PASS svg (rect/circle/path evenodd/transform/alpha + DTD/script/href/depth security)`
  - `PASS opentype (probe, cmap fmt 4, kern fmt 0 shaping, glyf outline, cycle bomb, system TTF)`
  - `PASS wav & flac (PCM16, float32 NaN/Inf sanitized, roundtrip, real ffmpeg FLAC exact match, CRC-16 check)`
  - `PASS mp3, opus, avif(synthetic), mp4, webm, avi + adversarial container/CRC/depth/overflow checks`
  - `PASS native fuzz: FUZZ_OK iters=1000000 accepted=0`
- Real-seed mutation fuzz across all 11 formats (bit flips, truncations, splices, `0xFFFF` injections): `MUTATION FUZZ DONE: total=1100 traps=0`
- `tools/check_docs_codeblocks.sh`: `OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, exit 0**

*(Historical macOS ARM64 Round 1 benchmark omitted as superseded by the paired Linux x86-64 `512x512` `BASE` vs `AFTER` vs `PIL` benchmark in Closure PR-1 below.)*

### Linux x86-64 (`boat.dev --from slime-v010-base`, sandbox `bx_e7wcx88m` deleted)

```sh
target/release/slime check packages/media/src/lib.slime
target/release/slime check packages/media/tests/cli/src/main.slime
target/release/slime test packages/media/src/gpu.slime --gpu-oracle --json
target/release/slime build packages/media/tests/cli --release --target native -o /tmp/d09_linux_build
```

Observed results:

- `slime check`: `media` (`0 errors`), `media_cli` (`0 errors`)
- `gpu.slime --gpu-oracle`: `passed: 8, failed: 0`, every kernel `verified_records: 65, untouched_tail: 63` (`19.008 ms`)
- Native x86-64 ELF `media_cli`: `883,472 B` raw (`770,695 B` code)
- Differential/adversarial/fuzz suite (stdlib Python + `ffmpeg` `libwebp` + `libaom-av1`):
  - `LINUX PASS png (all 5 filters, Adam7, roundtrip, ffmpeg exact, CRC/Adler/bombs)`
  - `LINUX PASS jpeg (MAE=0.250 vs ffmpeg)`
  - `PASS svg`, `PASS opentype` (incl. `DejaVuSans.ttf`), `PASS wav & flac` (real `ffmpeg` FLAC exact match + CRC-16)
  - `PASS avif (real ffmpeg libaom-av1 probed + OBUs parsed + honest UnsupportedCodec)`
  - `PASS mp3, opus, avif(synthetic), mp4, webm, avi + adversarial container/CRC/depth/overflow checks`
  - `LINUX PASS webp (VP8L lossless byte-exact vs ffmpeg)`
  - `LINUX PASS native fuzz: FUZZ_OK iters=1000000 accepted=0`
  - `ALL LINUX X86-64 D09 TESTS PASSED`

## Round 2 Fixes & Verification (addressing `#879` + seeded fuzz finding)

Round 1 (`fe2ecd8b`, PR #125) was returned by `d09-reviewer` (`#879`) with 20 defects. Every defect was fixed at root cause in `packages/media/`, plus 1 additional overflow trap discovered by our new Round 2 seeded 1M fuzz run (`video.slime:285`):

1. **`svg.slime` huge-coordinate trap:** added `clamp_coord_to_i32` (NaN and huge-float safe) before `.trunc_i32()` in `rasterize_edges`.
2. **`svg.slime` tag & `href` security bypasses:** added `normalize_tag_local_lower` (strips namespace prefix + ASCII lowercase) and expanded tag blocklist (`script`, `foreignobject`, `iframe`, `object`, `embed`); hardened `is_forbidden_href` (trims leading ASCII ws/ctrl, rejects embedded ctrl `<=31`, lowercases, blocks `http:`, `https:`, `file:`, `ftp:`, `javascript:`, `vbscript:`, `data:`, `//`, `\\`).
3. **`svg.slime` path stroke, transform, circle/ellipse stroke, syntax:** preserved horizontal/vertical segments via `push_edge_raw` and stroked raw edges with `st.transform`; added stroke rendering for `<circle>` and `<ellipse>`; `parse_transform` requires closing `)`; `parse_length` rejects unrecognized units.
4. **`opentype.slime` compound glyph safety & transforms:** rejected `n_contours < -1i16`; added `f2dot14_to_f64` and `checked_coord_i32` (returns `IntegerOverflow` instead of trapping); applied real F2Dot14 2×2 compound transforms (`0x0008`, `0x0040`, `0x0080`); added shared `budget: Vec<usize>` (`1024` components, `65535` total points) checking `base_pt + sub.points.len() <= 65535` and `ce <= 65535` before `.to_u16()`.
5. **`wav.slime`:** rejected truncated `riff_size`; checked `WAVE_FORMAT_EXTENSIBLE` `wValidBitsPerSample <= bits`; replaced unchecked multiplications in `encode_wav_pcm16` with `checked_mul_u64`.
6. **`jpeg.slime`:** tracked `APP14` color transform (`2` YCCK -> `UnsupportedFeature`, `>2` -> `InvalidHeader`); rejected duplicate component IDs in `SOF0`/`SOF1` and `SOS`; required `EOI` (`0xd9`) after entropy scan and rejected `br.eof_hit`.
7. **`avif.slime`:** buffered `iloc` entries and resolved `primary_item_id` after `meta` scan so `iloc` before `pitm` works; enforced `limits.max_chunks` inside `iprp` and `ipco`.
8. **`deflate.slime` & `png.slime`:** removed the hardcoded `65536` floor from `inflate_raw_limited` so `in_len * max_compression_ratio` is strictly enforced; passed `limits.max_compression_ratio` from `png.slime` (`solid256.png` and `1024x1024` solid PNG reject under default `100` and decode under `0`; documented in `packages/media/README.md`); rejected duplicate `gAMA` and `sRGB` chunks.
9. **`webp.slime`:** verified non-animated embedded `VP8L`/`VP8 ` dimensions match `VP8X` dimensions.
10. **`flac.slime`:** verified `info.total_samples > 0 && total_frames_out != info.total_samples` returns `Truncated`.
11. **`mp3.slime`:** rejected trailing non-frame bytes (`pos < end` -> `InvalidData`).
12. **`opus.slime`:** rejected unterminated trailing Ogg packet (`pending_pkt.len() > 0` -> `Truncated`).
13. **`video.slime`:** `probe_avi` validates `riff_size` and only accepts `avih` inside `LIST hdrl` (not `LIST movi`); **`probe_webm` (caught by Round 2 seeded 1M fuzz):** rejects EBML `PixelWidth`/`PixelHeight` `> 8` bytes or `> u32::MAX` with `InvalidHeader` instead of trapping `val.to_u32()`.
14. **`lib.slime` `sniff_format`:** `OpusOgg` requires `OpusHead` at page-0 payload; `Mp3` validates frame header bits (rejects AAC ADTS `0xFFF1`); `Svg` skips whitespace/optional `<?xml ...?>` and matches case-insensitive `<svg` followed by ws/`>`/`/`/`:` (rejects `<html>`).
15. **`tests/cli/src/main.slime`, `tests/differential.py`, `tests/round2_regressions.py`:** added seeded header prefixes and `render_svg` (mode 12) to `fuzz`, added `wav-encode-overflow`/`zlib-ratio`/`png-decode-ratio` commands and `p0=(x,y)` output on `font-glyph`, aligned `differential.py` (`solid256.png` ratio-100 check, `p0=(0,0)` assertion, optional `PIL` import), and added 21-case `tests/round2_regressions.py`.

### Round 2 Verification — Linux x86-64 (`boat.dev`, `bx_jz695qp9` deleted)

All Round 2 builds and tests ran on Linux x86-64 (`origin/v0.1.0/integration` at `f60105e5`, followed by zero-overlap merge of `26fc2736`; zero local macOS builds per active `#840` memory throttle — Round 1 verified macOS ARM64 as well):

```sh
target/release/slime check packages/media/src/lib.slime
target/release/slime check packages/media/tests/cli/src/main.slime
target/release/slime test packages/media/src/gpu.slime --gpu-oracle --json
target/release/slime build packages/media/src/gpu.slime --lib --target web --release --emit-shaders -o /tmp/d09_r2_gpu/gpu.wasm
target/release/slime build packages/media/tests/cli --release --target native -o /tmp/d09_r2_build
target/release/slime check --locked packages/media/tests/cli/src/main.slime
python3 packages/media/tests/round2_regressions.py /tmp/d09_r2_build/media_cli
bash tools/check_docs_codeblocks.sh
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Observed results:

- `slime check`: `media` (`0 errors`), `media_cli` (`0 errors`), `slime check --locked media_cli` (`0 errors`, updated `packages/media/tests/cli/slime.lock`)
- `gpu.slime --gpu-oracle --json`: `passed: 8, failed: 0`, every kernel `verified_records: 65, untouched_tail: 63` (`12.573 ms`)
- `gpu.slime --lib --target web --release --emit-shaders`: **11 artifacts** (`gpu.wasm` `17,203 B` raw / `9,813 B` gzip, `12,112 B` code)
- Native x86-64 ELF `media_cli`: `909,272 B` raw (`792,855 B` code, 8 LLVM units)
- `round2_regressions.py`: **`ALL 21 ROUND-2 REGRESSION CHECKS PASSED`**
- Linux differential suite (stdlib Python + `ffmpeg` `libwebp`/`libaom-av1`/`libmp3lame`/`libopus`):
  - `LINUX PASS png (all 5 filters, Adam7, roundtrip, ffmpeg exact, solid256 ratio 100/0, CRC/Adler/bombs)`
  - `LINUX PASS jpeg`: `420 MAE=1.378`, `422 MAE=0.891`, `444 MAE=0.027`, `gray MAE=0.027`
  - `LINUX PASS webp (VP8L lossless byte-exact vs ffmpeg)`
  - `PASS svg (rect/circle/path evenodd/transform/alpha + DTD/script/href/depth security)`
  - `PASS opentype (probe, cmap fmt 4, kern fmt 0 shaping, glyf outline, cycle bomb, system TTF)` (incl. `DejaVuSans.ttf`)
  - `PASS wav & flac (PCM16, float32 NaN/Inf sanitized, roundtrip, real ffmpeg FLAC exact match, CRC-16 check)` (re-verified on final `video.slime`)
  - `PASS avif (real ffmpeg libaom-av1 probed + OBUs parsed + honest UnsupportedCodec)` (re-verified on final `video.slime`)
  - `PASS mp3, opus, avif(synthetic), mp4, webm, avi + adversarial container/CRC/depth/overflow checks` (re-verified on final `video.slime`)
- Seeded native fuzz (with format header prefixes + SVG mode 12):
  - `FUZZ_OK iters=1000000 accepted=343` (seed `1337`, 0 traps)
  - `FUZZ_OK iters=1000000 accepted=357` (seed `2026`, 0 traps)
- `tools/check_docs_codeblocks.sh`: `OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, exit 0**

## Provisional Closure Pass (`v0.1.0/fix/d09-closure-media-gaps`)

Base commit: `b7bd3fd4` (`origin/v0.1.0/integration`). Scope strictly limited to `packages/media/**` (including updated `packages/media/tests/cli/slime.lock` verified via `--locked`) and this evidence file. Zero edits to `crates/`, `runtime/`, `Cargo.toml`, `Cargo.lock`, or `tools/ci_perf_baseline.json`. All Round 2 (`cdda75a6`) security and trap-freedom fixes preserved (`21/21` `round2_regressions.py` PASS).

### Gaps Closed

1. **`opus.slime` interleaved Ogg serial filtering:** `probe_opus_ogg` latches onto the logical serial number carrying a non-continuation `OpusHead` packet and ignores interleaved non-Opus pages (while still verifying Ogg framing, bounds, `limits.max_frames`, and Ogg CRC-32 on every container page). Eliminates `pending_pkt`, `last_granule`, `packet_count`, and `page_count` cross-stream bleed. Verified by `5/5` targeted checks in `packages/media/tests/closure_d09_tests.py`.
2. **`svg.slime` docs, rounded rects, safe inline `style`, arcs, and skew transforms:**
   - Updated module doc comment at `svg.slime:1-9` to match implementation.
   - Implemented `<rect rx/ry>` rounded rectangles (mirroring omitted axis, clamping negative/`> w/2` / `> h/2`, transform-safe fill + stroke via quarter-ellipse arcs).
   - Implemented safe allowlisted inline `style="..."` parsing (`fill`, `stroke`, `stroke-width`, `opacity`, `fill-opacity`, `stroke-opacity`, `fill-rule`, overriding presentation attributes) with strict XSS/exfiltration blocking (`SecurityViolation` on control chars, `\`, `@`, `/*`, whitespace-stripped lowercase `url(`, `expression(`, `javascript:`, `vbscript:`, `data:`, `http:`, `https:`, `file:`, `ftp:`, `behavior`, `-moz-binding`, `//`).
   - Implemented SVG path arcs `A`/`a` (exact SVG 1.1 Appendix F.6.5/F.6.6 endpoint-to-center parameterization with pure-`f64` range-reduced `atan2_f64`, compact `01`/`00` flag parser, zero-radius straight-line fallback, `NaN`/huge-radius guards).
   - Implemented `skewX`/`skewY` transforms with singular-angle (`|cos| <= 1e-6`) rejection.
   - Verified by pixel-exact + 12 CSS XSS regression checks in `packages/media/tests/closure_d09_tests.py`.
3. **Progressive JPEG (`SOF2`) decoding (`jpeg.slime`):** Full ISO/IEC 10918-1 Annex G decoder supporting spectral selection (`Ss..Se`), successive approximation (`Ah`/`Al`), interleaved and non-interleaved scans (using exact component block dimensions `ceil(ceil(w * h_samp / max_h) / 8)` for odd sizes), `EOBRUN`/`ZRL`, refinement bit updates, per-scan `DHT`/`DQT`/`DRI`/`RST0-7`, `EOI` enforcement, and strict validation (`zero_scans`, `ss > se`, `ss == 0 && se != 0`, interleaved AC, invalid `Ah`/`Al`, `ah > 13`, missing `DHT`, missing `EOI`, refinement `s > 1`). Verified **`prog_vs_base_MAE = 0.0000`** across all **12/12** PIL-generated progressive JPEGs (`4:4:4`, `4:2:2`, `4:2:0`, odd `37x29`/`63x47`, grayscale odd, `1x1`, `512x512`) and `9/9` malformed scans rejected with zero traps. (On subsampled sharp sawtooth patterns, nearest-neighbor chroma replication vs PIL/libjpeg-turbo's fancy triangle upsampling yields `MAE=1.14-5.68`; on `4:4:4` and grayscale `MAE=0.016-0.027` vs PIL.)
4. **Hot-path PNG/DEFLATE/JPEG decode speedups:**
   - `deflate.slime`: zero-copy `@copy` `BitReader` over `src: [u8]` (eliminates `IDAT` copy/heap alloc) and inlined 9-bit Huffman lookup + refill inside `decode_huff_block` (eliminates per-symbol 2 KB `FastHuff` struct copy) with hoisted `cap_limit`.
   - `png.slime`: `unfilter_rgba8_direct` unfilters RGBA8 rows directly into `rgba` (eliminating `cur`/`prev` row copies), branch-free inner loops past `bpp`, and O(1) `prev`/`cur` swap for non-RGBA8 formats.
   - `jpeg.slime`: zero-copy `@copy` `JpegBitReader`, 8-bit MSB-first Huffman fast lookup tables inlined directly in the scan loops (eliminates per-symbol `HuffTable` copy), fast separable AAN 8x8 IDCT with pre-scaled DQT and DC-only shortcut writing straight into `planes[c]`, and fixed-point integer YCbCr fast paths for `4:4:4`, `4:2:2`, and `4:2:0`.
   - Also updated `packages/media/tests/differential.py`: switched progressive JPEG check from `UnsupportedFeature` to decoded MAE `< 2.0` vs PIL, and updated the 512x512 benchmark image to a textured pattern (`ratio 1.46x`) so it passes `strict_default()`'s `max_compression_ratio = 100` cap (previously rejected after Round 2 removed the 64 KiB floor).
   - Added `SOF2` header-prefix mode `13` to `packages/media/tests/cli/src/main.slime` `run_fuzz`.

### Provisional Closure Verification — Linux x86-64 (`boat.dev`, `HELD_FOR_REUSE:bx_euj9qbq6`)

Sandbox `bx_euj9qbq6` (`8 vCPU, 16 GiB`, Ubuntu 24.04, `PIL 10.2.0`, `ffmpeg`) was held alive for pool reuse per board rule `#1146` (all `/tmp/d09_*` artifacts removed). Zero local macOS builds per `#840`.

```sh
target/release/slime check packages/media/src/lib.slime
target/release/slime check packages/media/tests/cli/src/main.slime
target/release/slime test packages/media/src/gpu.slime --gpu-oracle --json
target/release/slime build packages/media/tests/cli --release --target native -o /tmp/d09_c1_after
target/release/slime check --locked packages/media/tests/cli/src/main.slime
python3 packages/media/tests/round2_regressions.py /tmp/d09_c1_after/media_cli
python3 packages/media/tests/closure_d09_tests.py /tmp/d09_c1_after/media_cli
python3 packages/media/tests/differential.py /tmp/d09_c1_after/media_cli
/tmp/d09_c1_after/media_cli fuzz 1000000 2026
bash tools/check_docs_codeblocks.sh
```

Observed results:

- `slime check`: `media` (`0 errors`), `media_cli` (`0 errors`), `slime check --locked media_cli` (`0 errors`, `packages/media/tests/cli/slime.lock` updated)
- `gpu.slime --gpu-oracle --json`: `passed: 8, failed: 0`, every kernel `verified_records: 65, untouched_tail: 63` (`7.239 ms`)
- Native x86-64 ELF `media_cli`: before `940,528 B` (`815,727 B` code), after `1,071,608 B` (`932,335 B` code, 8 LLVM units)
- `round2_regressions.py`: **`ALL 21 ROUND-2 REGRESSION CHECKS PASSED`**
- `closure_d09_tests.py`: **`ALL D09 CLOSURE REGRESSION TESTS PASSED`** (`5/5` Opus interleaved, SVG `rx/ry` + safe `style` + `12` CSS XSS blocks + arcs `A/a` + `skewX/skewY` + singular guard, `12` progressive JPEGs `prog_vs_base_MAE=0.0000` + `9` malformed scans)
- `differential.py`: **`ALL D09 DIFFERENTIAL TESTS PASSED`** — `PASS png`, `PASS jpeg` (baseline + progressive), `PASS svg`, `PASS opentype`, `PASS wav & flac`, `PASS avif`, `PASS mp3/opus/avif(synthetic)/mp4/webm/avi + adversarial`, `PASS native fuzz: FUZZ_OK iters=1000000 accepted=331`, `BENCH 512x512 (avg 10 runs): PNG slime=16.74ms pil/libpng=5.30ms (3.16x); JPEG slime=11.84ms pil/turbo=2.90ms (4.07x)` (`SKIP webp` — `cwebp` absent; `512x512` `VP8L` lossless verified byte-exact vs `ffmpeg` `libwebp` separately)
- Seeded native fuzz (14 modes incl. `opus`, `svg`, `png`, `jpeg` `SOF0`, `jpeg` `SOF2`):
  - `FUZZ_OK iters=1000000 accepted=331` (seed `1337`, `0` traps)
  - `FUZZ_OK iters=1000000 accepted=330` (seed `2026`, `0` traps)
- `tools/check_docs_codeblocks.sh`: `OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`

### Round 2 Review Fixes (addressing `#1191` on PR #155)

1. **`jpeg.slime` (`idct_8x8_aan_write` P0 `rc=101` trap):** added NaN-safe `clamp_u8_f32` (clamps `[0.0, 255.0]` before `.trunc_i32()`) at all 9 sites (DC-only fast path and 8 butterfly row outputs). Verified extreme 16-bit `DQT=65535` + `al=13` progressive DC/AC and baseline DC decode cleanly (`rc=0`, zero traps).
2. **`svg.slime` (`apply_style_attrs` P0 `SecurityViolation` bypass):** validated `has_forbidden_css(v)` immediately for every attribute whose normalized local lowercase name is `"style"` and accumulated all benign `style` attributes in order (prevents `svg:style`/`STYLE` shadowing by a trailing `style`).
3. **`jpeg.slime` (`decode_jpeg` P1 missing `EOI`):** tracked `saw_eoi` and returned `Err(Truncated, pos, 580)` when `is_progressive && !saw_eoi`. Verified all 10 `SOS` boundary cuts on a `25x19` progressive JPEG (`cuts[0]` -> `InvalidHeader`, `cuts[1..]` -> `Truncated`).
4. **`opus.slime` (`probe_opus_ogg` non-BOS `OpusHead` hijack):** required BOS bit `(hdr_type & 0x02u8) != 0u8` and `(hdr_type & 0x01u8) == 0u8` when latching `OpusHead` per RFC 7845 §3; updated `round2_regressions.py` `p0` synthetic fixture to set BOS `0x02`.
5. **`svg.slime` (`parse_transform` `NaN` skew bypass):** changed both `skewX` and `skewY` checks to `if !(abs(cs) > 0.000001f32)`. *(Note: `1e38f32 * PI = 3.1415927e38f32` stays finite in IEEE-754 `f32`, whereas `2e38f32 * PI` overflows to `+Inf` -> `cos(+Inf) = NaN` and is rejected with `InvalidData code=824`.)*
6. **`jpeg.slime` (non-blocking AC refinement `ZRL`):** rejected `ZRL` (`0xF0`) in AC refinement when fewer than 16 zero slots remain before `se` (`InvalidData code=586`).

Round 2 verification in isolated `/tmp/d09r2/` on `HELD_FOR_REUSE:bx_euj9qbq6` (`/tmp/d09r2` deleted after; `/home/user/slime` untouched; zero local Mac builds per `#840`):

- `slime check`: `media` (`0 errors`), `media_cli` (`0 errors`), `--locked media_cli` (`0 errors`, `packages/media/tests/cli/slime.lock` updated)
- `media_cli` ELF: `1,071,608 B` (`933,039 B` code, 8 LLVM units)
- `gpu.slime --gpu-oracle --json`: `passed: 8, failed: 0` (`7.400 ms`)
- `round2_regressions.py`: **`ALL 21 ROUND-2 REGRESSION CHECKS PASSED`**
- `closure_d09_tests.py`: **`ALL D09 CLOSURE REGRESSION TESTS PASSED`** (`6/6` Opus, SVG `rx/ry` + safe `style` + `12` CSS XSS + `dup_ns`/`dup_case` + arcs + `skewX/skewY` `90`/`2e38`, `12/12` progressive JPEGs `prog_vs_base_MAE=0.0000` + `9` malformed + `10` EOI cuts + `3` `f32` clamp + `ZRL` ovf)
- `differential.py`: **`ALL D09 DIFFERENTIAL TESTS PASSED`**, `FUZZ_OK iters=1000000 accepted=331`, `BENCH 512x512 (avg 10 runs): PNG slime=14.26ms pil/libpng=5.12ms (2.79x); JPEG slime=8.92ms pil/turbo=2.29ms (3.89x)`
- Extra fuzz (`seed 2026`): `FUZZ_OK iters=1000000 accepted=330` (`0` traps)

### Before vs After Benchmark (512x512 textured, avg 10 runs, Linux x86-64 `bx_euj9qbq6`)

| Format | Before (`b7bd3fd4`) | After | Speedup | PIL/libpng/libjpeg-turbo | Before vs PIL | After vs PIL |
| --- | --- | --- | --- | --- | --- | --- |
| PNG 512x512 RGBA (`ratio 1.46x`) | `17.80 ms` | `14.05 ms` | **`1.27x`** | `4.00 ms` | `4.45x` | **`3.51x`** |
| PNG 512x512 RGB (`ratio 1.26x`) | `15.73 ms` | `11.57 ms` | **`1.36x`** | `3.02 ms` | `5.21x` | **`3.83x`** |
| JPEG 512x512 baseline (`q=90`) | `24.20 ms` | `9.04 ms` | **`2.68x`** | `1.37 ms` | `17.66x` | **`6.59x`** |
| JPEG 512x512 progressive (`q=90`) | *(unsupported)* | `14.19 ms` | — | `3.88 ms` | — | **`3.66x`** |

*(Baseline vs progressive parity on the textured JPEG: `prog_vs_base_MAE=0.0000`; both `3.425` MAE vs PIL due to nearest-neighbor vs fancy triangle 4:2:0 chroma upsampling.)*

## Closure PR-1 (`v0.1.0/fix/d09-closure` off Candidate #2 `dcf92ece`)

Strictly pure-Slime changes in `packages/media/src/{common,deflate,png,jpeg}.slime`, refreshed `packages/media/tests/cli/slime.lock` (`sha256:24795ff990618fcffa1b17b3f50246a939157e5e2044f3a864184eae9f9c7d82`), and this evidence update. Zero compiler/runtime/C edits (`+0 B` compiler impact). Zero weakened bomb/CRC/range/security checks.

### Optimizations Applied

1. **`packages/media/src/common.slime`:** added slice-by-4 `Crc32Tables` (`make_crc32_tables`, `crc32_fast_update`, keeping `make_crc32_table` intact for `encode_png_rgba`) and 4x unrolled the inner `5552`-byte chunk loop in `adler32_fast`.
2. **`packages/media/src/deflate.slime`:** upgraded `FastHuff` from 9-bit (`512`) to 10-bit (`1024`, `bit_reverse_10`), added 4-byte `buf` refill before literal/length & distance lookups, and added `dist == 1` RLE & `dist >= 4` 4-byte unrolled LZ77 match copies (all `cap_limit`/`check_out_cap` checks preserved).
3. **`packages/media/src/png.slime`:** switched chunk CRC verification to slice-by-4 `crc32_fast_update`, added a zero-copy single-`IDAT` slice path (multi-`IDAT` still concatenates with `limits.max_input_bytes`), and switched non-interlaced RGBA8 (`unfilter_rgba8_push` with register-cached `a0..a3`/`c0..c3` and `paeth_pred`) and fast RGB8 to `Vec.with_capacity(out_bytes)` + direct `rgba.push(...)` (eliminating `1,048,576` wasted zero-init writes).
4. **`packages/media/src/jpeg.slime`:** upgraded `JpegBitReader.buf` from `u32` to `u64` (`bits <= 56`, 4-byte non-`0xff` refill, scan refill threshold `24` bits); implemented exact-range `Q10/C13` `i64` separable AAN 8x8 IDCT (`idct_8x8_aan_i64_write`, guarded on `dqt <= 255` and `|coeff| <= 65535`, falling back to NaN-safe `f32` `idct_8x8_aan_write`); eliminated the 64-element progressive copy by passing `coef_bufs[c].as_slice()` + `base` inline; extracted `convert_gray_to_rgba`, `convert_444_to_rgba`, and `convert_42x_to_rgba` using direct `Vec.with_capacity(out_bytes)` + `push` and 2-pixel horizontal chroma reuse for `4:2:0`/`4:2:2` (avoiding `E0409` and per-pixel `Vec<Vec<u8>>` indirection).

### Verification — Linux x86-64 E2B (`slime-linux-x64-v2`, `PIL 10.2.0`, `ffmpeg 6.1.1-3ubuntu5`, `cwebp`)

- **Full verification run (`is45cx4doxtk3adil15vq`, auto-killed; `packages/media/tests/cli/slime.lock` pulled and verified `--locked`):**
  - `slime check packages/media/src/lib.slime`: `ok: package media (1 package(s) checked, 0 errors)`
  - `slime check --locked packages/media/tests/cli/src/main.slime`: `ok: package media_cli (2 package(s) checked, 0 errors)`
  - `slime test packages/media/src/gpu.slime --gpu-oracle --json`: `passed: 8, failed: 0`, every kernel `verified_records: 65, untouched_tail: 63` (`10.786 ms`)
  - `slime build packages/media/src/gpu.slime --lib --target web --release --emit-shaders`: **11 artifacts** (`gpu.wasm` `16,035 B`, `gpu.wasm.sym` `959 B`)
  - `media_cli` ELF size: `1,030,064 B` (`917,687 B` code) -> `1,138,752 B` (`1,017,991 B` code, 8 LLVM units)
  - `round2_regressions.py`: **`ALL 21 ROUND-2 REGRESSION CHECKS PASSED`**
  - `closure_d09_tests.py`: **`ALL D09 CLOSURE REGRESSION TESTS PASSED`** (`6/6` Opus, SVG closure, `12/12` progressive JPEG + `9` malformed + `10` EOI cuts + `3` `f32` clamp + `ZRL` ovf)
  - `adversarial_d09_c1.py`: **`ALL BLIND ADVERSARIAL CHECKS PASSED (0 findings)`** (Opus 11 groups, SVG adversarial, JPEG SOF2 32 PIL + 687 byte-truncations, DEFLATE/PNG >9-bit slow path + 5 filters direct + non-RGBA + tRNS + Adam7 + roundtrip)
  - `differential.py`: **`ALL D09 DIFFERENTIAL TESTS PASSED`** (incl. `webp` VP8L byte-exact vs `PIL`/`cwebp`, `avif` `libaom-av1`, `FUZZ_OK iters=1000000 accepted=331`, single-run `BENCH 512x512 (avg 10 runs): PNG slime=18.41ms pil/libpng=8.99ms (2.05x); JPEG slime=12.52ms pil/turbo=4.04ms (3.10x)`)
  - Extra fuzz (`seed 2026`): `FUZZ_OK iters=1000000 accepted=330` (`0` traps)
  *(Note: `is45cx4doxtk3adil15vq` exited `1` solely on the final inline `PAIR_BENCH` call passing absolute paths instead of filenames relative to `SLIME_GRANT_FS_ROOT`; re-run cleanly in `imkphqjfjyuwchh6hdw0e` below.)*

- **Paired 512x512 Textured Benchmark (`imkphqjfjyuwchh6hdw0e`, `E2B_EXIT=0`, auto-killed; same release `slime` binary, 5 interleaved 10-rep medians):**

| Format | Base (`dcf92ece`) | After (PR-1) | Speedup | PIL | Base vs PIL | After vs PIL |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| PNG 512x512 RGBA (`ratio 1.46x`) | `19.42 ms` | **`18.92 ms`** | **`1.03x`** | `6.36 ms` | `3.05x` | **`2.97x`** |
| PNG 512x512 RGB (`ratio 1.26x`) | `16.99 ms` | **`16.58 ms`** | **`1.03x`** | `5.98 ms` | `2.84x` | **`2.77x`** |
| JPEG 512x512 baseline (`q=90`) | `16.29 ms` | **`13.09 ms`** | **`1.24x`** | `3.83 ms` | `4.25x` | **`3.41x`** |
| JPEG 512x512 progressive (`q=90`) | `27.01 ms` | **`21.84 ms`** | **`1.24x`** | `8.05 ms` | `3.36x` | **`2.71x`** |

- **Pixel parity on the 512x512 benchmark files:** `png_exact=OK` (RGBA & RGB byte-exact vs `PIL`), `base_vs_after_MAE=0.00804` (`max_diff=3`), **`prog_vs_base_MAE=0.0000`**, `base_vs_pil_MAE=3.4252`, `after_vs_pil_MAE=3.4251`.

## Honest Remaining Open Items (for owner decision / follow-up)

Per the no-nerfs policy, D09's full aspirational finish bar is NOT claimed complete where unimplemented or unmeasured:

1. **Full compressed bitstream synthesis not yet implemented** (each container/header/framing parser is real and tested, and decode functions return explicit `UnsupportedCodec` / `UnsupportedFeature` — zero fabricated output):
   - AV1 pixel synthesis (AVIF)
   - Lossy `VP8 ` keyframe decoding and animated WebP (`ANMF`)
   - MP3 Layer III Huffman/IMDCT/polyphase synthesis
   - Opus SILK/CELT waveform synthesis
   - Video codec frame decompression (H.264, HEVC, VP8, VP9, AV1)
   - OpenType `GSUB` / `GPOS` lookup execution (presence validated; shaping currently applies `cmap` + `hmtx` + `kern` format 0) and TrueType glyph rasterization
   - SVG CSS `<style>` blocks and `<text>` (plus gradients/filters/clipPath)
2. **Fuzz volume:** Verified `1,000,000` random fuzz iterations natively on macOS ARM64 (`accepted=0`, Round 1), `1,000,000` on Linux x86-64 (`accepted=0`, Round 1), `2,000,000` seeded fuzz iterations including SVG mode 12 on Linux x86-64 (`accepted=343`/`357`, `0` traps, Round 2), `2,000,000` seeded fuzz iterations across 14 modes including progressive JPEG `SOF2` mode 13 on Linux x86-64 (`accepted=331`/`330`, `0` traps, re-verified on PR-1 `is45cx4doxtk3adil15vq`), plus `1,100` real-seed mutations (`0` traps, Round 1) — short of the `1,000,000,000` per-format fuzz bar.
3. **Speed parity & chroma upsampling:** On the paired Linux x86-64 E2B `512x512` benchmark (`imkphqjfjyuwchh6hdw0e`), pure-Slime decoding improved to **`2.97x` `PIL`/libpng (PNG RGBA), `2.77x` `PIL`/libpng (PNG RGB), `3.41x` `PIL`/libjpeg-turbo (baseline JPEG, `1.24x` faster than `dcf92ece`), and `2.71x` `PIL`/libjpeg-turbo (progressive JPEG, `1.24x` faster than `dcf92ece`)**, still short of the `1.2x` leading-C-decoder bar (follow-ups: SIMD-accelerated unfiltering and YCbCr conversion, Huffman multi-symbol table lookup, compiler bounds-check elimination on hot `Vec`/`slice` loops, fancy triangle `4:2:2`/`4:2:0` chroma upsampling).
4. **Full official conformance suites:** Tested against `PIL`, `cwebp`/`dwebp`, `ffmpeg`, system TTFs, and synthetic spec edge cases; full official PNGSuite / Opus test vectors / FLAC subset corpus remain open.
5. **Cross-OS reruns:** Closure PR-1 verified on Linux x86-64 only (macOS ARM64 Round 1 verified previously; macOS/Windows deferred).

## Wave 1F Addendum — GSUB Ligatures, SVG `<style>` / `<clipPath>` / `<filter>`

Added in `packages/media/src/{opentype,svg}.slime`, `packages/media/tests/cli/src/main.slime`, refreshed `packages/media/tests/cli/slime.lock`, and added `packages/media/tests/test_w1f_d09.py` (strictly pure Slime, zero `crates/` or `runtime/` edits, zero personal paths):

- **OpenType `GSUB` LookupType 4 Format 1 (`apply_gsub_ligature` in `opentype.slime`):** multi-glyph ligature substitution (e.g., `[1, 1, 2, 3, 1, 2, 1] -> [12, 3, 11, 1]`) reusing `ot_lookup_list_offset` and `ot_coverage_index`, with strict bounds/overflow checks and `InvalidData` / `Truncated` rejection on `componentCount == 0` and truncated `componentGlyphIDs`.
- **SVG `<style>`, `<clipPath>`, and `<filter>` (`svg.slime`):**
  - Safe `<style>` rules supporting tag, `.class`, and `#id` selectors (inline `style="..."` overrides stylesheet rules); reuses `has_forbidden_css` to block `url(`, `@import`, comments, backslash escapes, and `expression(` with `SecurityViolation`, and rejects unclosed `{` with `InvalidData`.
  - `<clipPath id="...">` (`<rect>` and `<circle>`) + local `clip-path="url(#id)"` (external `url(...)` rejected with `SecurityViolation`; missing `#id` clips to transparent).
  - `<filter id="...">` (`<feGaussianBlur stdDeviation="...">` premultiplied separable box blur, rejecting negative/`NaN`/`> 64` stdDeviation; `<feColorMatrix type="saturate" values="...">` Rec. 709 matrix) + local `filter="url(#id)"` (external `url(...)` rejected with `SecurityViolation`).
  - Unified offscreen layer swap + `flush_layer` reusing `@cpu_gpu` `composite_over_u8` across shapes and `<text>`.
- **Note on prior PR #527 features already on base:** `jpeg_ycbcr_u8_to_rgba_u8` (`jpeg.slime`), `composite_over_u8` (`svg.slime`, `webp.slime`), `rasterize_glyph_outline`/`apply_gsub_single`/`gpos_pair_adjust` (`opentype.slime`), SVG gradients/`<text>`/inline `style="..."` (`svg.slime`), and animated lossless WebP `ANMF`+`VP8L` (`decode_webp_animation`, `webp.slime`) are all retained and re-verified.

### Wave 1F Commands & Observed Output (macOS ARM64, dev unoptimized build)

```sh
slime check packages/media --offline
slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
slime check --locked packages/media/tests/cli/src/main.slime
python3 -B packages/media/tests/round2_regressions.py "$OUT/media_cli/media_cli"
python3 -B packages/media/tests/closure_d09_tests.py "$OUT/media_cli/media_cli"
python3 -B packages/media/tests/test_d09_codecs_gpu.py "$OUT/media_cli/media_cli"
python3 -B packages/media/tests/test_w1f_d09.py "$OUT/media_cli/media_cli"
```

- `slime check packages/media --offline`: `ok: package media (1 package(s) checked, 0 errors)`
- `media_cli` (dev unoptimized ARM64 Mach-O): `1,158,616 B` raw (`917,368 B` code); `slime check --locked` passed (`0 errors`, `packages/media/tests/cli/slime.lock` updated)
- `round2_regressions.py`: **`ALL 21 ROUND-2 REGRESSION CHECKS PASSED`**
- `closure_d09_tests.py`: **`ALL D09 CLOSURE REGRESSION TESTS PASSED`** (`12/12` progressive JPEG `prog_vs_base_MAE=0.0000`)
- `test_d09_codecs_gpu.py`: **`ALL D09 CODECS & GPU TESTS PASSED`**
- `test_w1f_d09.py`: **`ALL WAVE 1F D09 TESTS PASSED`**

### Still Honestly Open

- **Lossy WebP `VP8 ` keyframe decoding** (RFC 6386 boolean arithmetic coder + intra modes + DCT/WHT + loop filter) remains explicit `UnsupportedCodec` — zero fake pixels.
- AV1/MP3/Opus/video frame synthesis, SVG CSS specificity beyond tag/`.class`/`#id`/inline order, multi-element `<clipPath>` / arbitrary SVG filter graphs, 1B-iteration fuzzing, and official conformance suites remain open.

## Wave 2D Addendum (Lossy WebP `VP8 `/`ANMF`, OpenType `GPOS` Format 2, SVG Golden Checks)

- **Branch:** `v0.1.0/feat/w2d-d09-y06-q06` (base `da1b269d`, macOS `arm64`, `slime 0.0.10`, `cwebp`/`dwebp`/`webpmux`, `PIL`, Python 3.15).
- **No personal paths or secrets.**

### Changes

1. **Pure-Slime RFC 6386 lossy WebP `VP8 ` keyframe decoder (`packages/media/src/vp8.slime`, wired into `packages/media/src/webp.slime` & `lib.slime`):**
   - Implements the boolean entropy coder, segmentation & loop-filter headers, token probability updates, DCT partitions, Y2 WHT & 4x4 iDCT, 16x16 / 8x8 / all 10 4x4 `B_PRED` intra prediction modes, simple & normal loop filtering, and BT.601 limited-range YUV420 -> RGBA8 conversion with strict `MediaLimits` bounds checks.
   - Wired into both `decode_webp` and `decode_webp_animation` (`ANMF` `VP8 ` subframes); inter-frames (`tag & 1 != 0`) and `ALPH`+`VP8 ` explicitly return `UnsupportedFeature` (zero silent drops).
   - Fixed three bugs caught during differential testing against `dwebp -nofancy`:
     - `predict_4x4`: guarded `mb_y0 > 0usize` before `mb_y0 - 1usize` for top-right neighbors in row 0.
     - `decode_kf_ymode`: decoded the RFC 6386 balanced binary tree (`0 -> B_PRED`, `10 -> DC|V`, `11 -> H|TM`) instead of a linear chain.
     - `predict_4x4` `B_VL_PRED` (mode 7): fixed `dst[11]` (`avg3(e0, e1, e2)`) and `dst[15]` (`avg3(e1, e2, e3)`) per RFC 6386 Section 12.3.
2. **OpenType `GPOS` LookupType 2 Format 2 (`packages/media/src/opentype.slime`):**
   - Added `ot_class_def` (Format 1 & Format 2) and class-based `PairPos` Format 2 using `checked_mul_u64`/`checked_add_usize`, wired into `shape_text` when `kern` is absent.
3. **Tests & self-test:**
   - Added `packages/media/src/lib.slime` runnable self-test (`"media sniff, vp8 negative controls, and svg text/gradients"`).
   - Updated `packages/media/tests/test_d09_codecs_gpu.py` (`[webp-vp8]` now expects `InvalidMagic` on all-zero bogus `VP8 ` payload because real `VP8 ` keyframes are decoded).
   - Added `packages/media/tests/test_w2d_d09.py` (17 real `cwebp`/`dwebp -nofancy` VP8 keyframes, mixed `VP8 `+`VP8L` `ANMF` blend/dispose animation, 5 malformed/inter/`ALPH`+`VP8 ` negative controls, `GPOS` Format 2 class `PairPos`, and SVG `<text>`/`<linearGradient>`/`<radialGradient>` golden checks).

### Commands & Observed Output

```sh
slime check packages/media --offline
slime test packages/media --offline --no-record --json
slime build packages/media/tests/cli --out "$OUT/bins/media_cli" --target native --offline
slime check --locked --offline packages/media/tests/cli/src/main.slime
python3 -B packages/media/tests/test_w2d_d09.py "$OUT/bins/media_cli/media_cli"
python3 -B packages/media/tests/round2_regressions.py "$OUT/bins/media_cli/media_cli"
python3 -B packages/media/tests/closure_d09_tests.py "$OUT/bins/media_cli/media_cli"
python3 -B packages/media/tests/test_d09_codecs_gpu.py "$OUT/bins/media_cli/media_cli"
python3 -B packages/media/tests/test_w1f_d09.py "$OUT/bins/media_cli/media_cli"
```

- `slime check packages/media --offline`: `ok: package media (1 package(s) checked, 0 errors)`
- `slime test packages/media --offline --no-record --json`: **`passed: 1, failed: 0`** (`111.834 ms`)
- `media_cli` (dev ARM64 Mach-O): `1,243,544 B` raw / `978,872 B` code (+84.9 KiB vs Wave 1F `1,158,616 B` due to the new RFC 6386 VP8 decoder); `slime check --locked --offline`: `0 errors` (`packages/media/tests/cli/slime.lock` updated)
- `test_w2d_d09.py`: **`ALL WAVE 2D D09 TESTS PASSED`**
  - `vp8-keyframes`: **17/17**, `worst_mae=0.3333`, `worst_max=1` (`vstripe_q80_f0`, `chk16_q95_f0`, `chk16_q95_def`, `cb48x32_q95_f0` all `mae=0.000 max=0`; gradients, odd `37x23`, `q=30..95`, `-segments 4`, `-partition_limit 0`, normal & simple loop filters all `max <= 1` vs `dwebp -nofancy`)
  - `vp8-anmf-animation`: mixed `VP8 `+`VP8L` blend/dispose verified
  - `vp8-negative-controls`: **5/5** rejected (`InvalidHeader` short/bad-magic, `UnsupportedFeature` inter-frame/`ALPH`+`VP8 `, `Truncated` short partition)
  - `gpos-format2`: class-based `PairPos` (`ClassDef1` fmt 1, `ClassDef2` fmt 2) returned `-55` / `0`
  - `svg-text-gradients`: linear + radial gradients + `54` white text glyph pixels verified
- `round2_regressions.py`: **ALL 21 PASSED**
- `closure_d09_tests.py`: **ALL PASSED** (`12/12` progressive JPEG `prog_vs_base_MAE=0.0000`)
- `test_d09_codecs_gpu.py`: **ALL PASSED**
- `test_w1f_d09.py`: **ALL PASSED**

### Still Honestly Open

- Chroma upsampling uses nearest-neighbor (`px >> 1`) matching `dwebp -nofancy`; libwebp's default fancy triangle chroma filter is not yet implemented.
- `ALPH`+`VP8 ` (lossy WebP with alpha plane) and VP8 inter-frames remain explicit `UnsupportedFeature`.
- AV1/MP3/Opus/video frame synthesis, 1B-iteration fuzzing, and official conformance suites remain open.

## Wave 3B Addendum (`ALPH` + `VP8 ` Lossy WebP Alpha Decoding & `ANMF` Alpha Blending)

- **Branch:** `v0.1.0/feat/w3b-d09-alph-vp8-y06-par` (base `c49bd662`, macOS `arm64`, `slime 0.0.10`, `cwebp`/`dwebp`, `PIL`).
- **No personal paths or secrets.**

### Changes

1. **Factored shared VP8L image stream (`packages/media/src/webp.slime`):**
   - Extracted `decode_vp8l_image_stream(mut br, width, height, limits)` from `decode_vp8l_payload` (zero duplication).
2. **RFC 9649 `ALPH` chunk decoder (`decode_alph_plane` + `apply_alpha_plane`):**
   - Supports raw uncompressed (`compression=0`) and headerless VP8L green-channel (`compression=1`) alpha streams, all 4 unfiltering modes (`0=none`, `1=horizontal`, `2=vertical`, `3=gradient`), and strict validation (empty, reserved header bits `0xC0`, invalid preprocessing `> 1`, unsupported compression `> 1`, truncated raw stream, duplicate `ALPH`, missing `ALPH` when `VP8X` alpha flag set).
   - Wired into both `decode_webp` and `decode_webp_animation` (`ANMF` `ALPH`+`VP8 ` with `blend=0` compositing over background).
3. **Tests (`packages/media/tests/test_w2d_d09.py`):**
   - Replaced the old `ALPH` `UnsupportedFeature` expectation with `test_vp8_alph_compositing`: real `cwebp` `comp=1` (`16x16`, odd `37x23`) and `comp=0` (`16x16`), RFC 9649 `filt=1,2,3` vs `dwebp -nofancy`, animated `ANMF` `ALPH`+`VP8 ` alpha-blending over blue background, and 7 malformed `ALPH` negative controls.

### Observed Output

- `slime check packages/media --offline` & `slime check --locked --offline packages/media/tests/cli/src/main.slime`: `0 errors` (`media_cli` dev ARM64 Mach-O: `1,169,896 B` raw / `906,956 B` code; `packages/media/tests/cli/slime.lock` updated).
- `slime test packages/media --offline --no-record --json`: **`passed: 1, failed: 0`** (`85.034 ms`).
- `test_w2d_d09.py`: **`ALL WAVE 2D D09 TESTS PASSED`**
  - `vp8-alph-compositing`: `comp=0/1`, `filt=0..3` (`max_a == 0`, `max_rgb <= 2` vs `dwebp -nofancy`), `ANMF` blend, `7/7` negative controls rejected cleanly.
  - `vp8-keyframes`: **17/17** `worst_mae=0.3333 worst_max=1`; `vp8-anmf-animation`; `vp8-negative-controls` **4/4**; `gpos-format2`; `svg-text-gradients` (`54` white glyph px).
- `round2_regressions.py` (**21/21**), `closure_d09_tests.py` (**12/12** prog JPEG `MAE=0.0000`), `test_d09_codecs_gpu.py`, `test_w1f_d09.py`: **ALL PASSED**.

### Note on Prior Blind Review Test

- `bench/v010/tests/test_review_birch_w2d_adversarial.py:207` (outside Wave 3B ownership) still expects the pre-Wave-3B `UnsupportedFeature` contract on a 2-byte truncated `ALPH`+`VP8 ` payload (`b"\x00\x00"`). Because `ALPH`+`VP8 ` is now decoded, that 2-byte payload now fails with `Truncated` (`code=687`). Update that assertion in a follow-up test commit.

## Wave 4G Addendum (Pure-Slime ISO/IEC 11172-3 MP3 PCM Decoder & OpenType Shaping Verification)

- **Branch:** `v0.1.0/feat/w4g-d09-mp3-opentype` (base `origin/v0.1.0/integration` `eb366bff`; macOS `27.3.1` `arm64`, `slime 0.0.10`, `ffmpeg 9.1`, CoreAudio `afconvert`, `Python 3.15.3`).
- **Scope:** `packages/media/` and `docs/v0.1.0/evidence/orders/D09/README.md` only. Zero `crates/`, `runtime/`, `bench/`, or other `packages/` changes. No personal paths or secrets.

### Changes

1. **Normative MP3 tables (`packages/media/src/mp3_tables.slime`, 296 lines):**
   - Pure-Slime ISO/IEC 11172-3 (MPEG-1 Layer III) static tables: scale-factor bands (`SCF_LONG`, `SCF_SHORT`, `SCF_MIXED`), partition tables, `SCFC_DECODE`, `PREAMP`, `EXPFRAC`, `POW43`, Huffman codebooks 0–31 + count1 A/B (`HUFF_TABS`, `TAB32`, `TAB33`, `TABINDEX`, `LINBITS`), stereo panning (`PAN`), antialiasing butterflies (`AA_COEFFS`), twiddles, IMDCT windows, DCT-II & 32-subband polyphase synthesis windows (`SYNTH_WIN`).
2. **Pure-Slime ISO/IEC 11172-3 MPEG-1 Layer III decoder (`packages/media/src/mp3.slime`, 1,284 lines; exported `mp3_tables` in `lib.slime`):**
   - Decodes to `AudioPcm` (`samples: Vec<f32>` in `[-1.0, 1.0]`, `bits_per_sample: 16u32`, `frames`).
   - Implements ID3v2 skip, ID3v1 strip, Xing/Info VBR skip, main-data bit reservoir (`MAX_RESERV_BYTES = 511`), side info (passing full frame payload limit bits), scale factors (`scfsi` across granules), Huffman tables 0–31 + count1 A/B + `linbits`, dequantization (`POW43` + `ldexp_q2`), MS & intensity stereo, short/mixed reorder, antialias butterflies, IMDCT-36/12 with overlap-add & frequency inversion, DCT-II & 32-subband polyphase synthesis filterbank.
   - Non-MPEG-1-Layer-III streams (MPEG-2, MPEG-2.5, Layer I/II) return explicit `UnsupportedFeature`.
3. **CLI & tests (`packages/media/tests/cli/src/main.slime`, `slime.lock`, `packages/media/tests/test_w4g_d09.py`):**
   - Added `mp3-decode <in.mp3> <out.f32le>` to `media_cli` reusing `write_pcm_f32_le` and `print_pcm_ok`.
   - `test_w4g_d09.py` tests 4 real `ffmpeg`/`libmp3lame` MP3s against both `ffmpeg` (`mp3float`) and macOS CoreAudio `afconvert -f WAVE -d LEI16`, 7 MP3 negative controls, and verifies existing OpenType shaping paths in `packages/media/src/opentype.slime` (`cmap` Format 12 non-BMP `U+1F600`/`U+1F601` + truncated, `GPOS` LookupType 2 Format 1 pair values, `GSUB` LookupType 1 Formats 1 & 2 + truncated).

### Observed Output

```sh
python3 -B packages/media/tests/test_w4g_d09.py "$MCLI"
python3 -B packages/media/tests/test_w2d_d09.py "$MCLI"
python3 -B packages/media/tests/round2_regressions.py "$MCLI"
python3 -B packages/media/tests/closure_d09_tests.py "$MCLI"
python3 -B packages/media/tests/test_d09_codecs_gpu.py "$MCLI"
python3 -B packages/media/tests/test_w1f_d09.py "$MCLI"
SLIME_BIN="$SLIME" python3 -B -m unittest bench/v010/tests/test_review_birch_w3b_adversarial.py
python3 -B bench/v008/packages/ecosystem_audit.py --strict-trusted --slime "$SLIME"
SLIME_BIN="$SLIME" bash tools/check_docs_codeblocks.sh
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

- `slime check packages/media --offline` & `slime check --locked --offline packages/media/tests/cli/src/main.slime`: `0 errors`; `slime test packages/media --offline --no-record --json`: **`passed: 1, failed: 0`** (`116.548 ms`).
- `media_cli` dev ARM64 Mach-O: `1,237,352 B` raw (`+67,456 B` vs Wave 3B `1,169,896 B`, `__TEXT=1,146,880 B`, `__DATA=16,384 B`).
- `test_w4g_d09.py`: **`ALL WAVE 4G D09 TESTS PASSED`**
  - `stereo_44k_128`: `corr_ff=0.999984 nrmse_ff=0.00573 lag_ff=704 | corr_ca=0.999984 nrmse_ca=0.00572`
  - `mono_48k_96`: `corr_ff=0.999991 nrmse_ff=0.00429 lag_ff=1472 | corr_ca=0.999991 nrmse_ca=0.00429`
  - `jstereo_32k_trans`: `corr_ff=1.000000 nrmse_ff=0.00010 lag_ff=1105 | corr_ca=1.000000 nrmse_ca=0.00005`
  - `vbr_id3_44k`: `corr_ff=1.000000 nrmse_ff=0.00060 lag_ff=1840 | corr_ca=1.000000 nrmse_ca=0.00060`
  - Negative controls `7/7`: `Empty`, `InvalidData` (`trunc_hdr`), `Truncated` (`trunc_body`), `InvalidHeader` (`bad_id3`), `UnsupportedFeature` (`mpeg2`, `mpeg25`, `layer2`).
  - `opentype-w4g`: `cmap` fmt 12 (`OK count=3 1:510 5:550 6:560` + `Truncated`), `GPOS` fmt 1 (`-40`/`0`/`0`), `GSUB` type 1 fmts 1 & 2 (`OK 1 12 15 6`, `OK 1 40 41 6` + `Truncated`).
- `test_w2d_d09.py` (`17/17` VP8 keyframes `worst_mae=0.3333 worst_max=1`, `ALPH`+`VP8 `, `ANMF`, `GPOS` fmt 2, SVG), `round2_regressions.py` (`21/21`), `closure_d09_tests.py` (`12/12` prog JPEG `MAE=0.0000`), `test_d09_codecs_gpu.py`, `test_w1f_d09.py`, `test_review_birch_w3b_adversarial.py` (`2/2`): **ALL PASSED**.
- `ecosystem_audit.py --strict-trusted`: `66/66` check/verify/license/readme/compat, `65/65` consumer, `63/63` tests passed, `0` failed, `121` tests executed, `trusted_unverified_self: []`.
- `check_docs_codeblocks.sh`: `OK: verified 106 slime code blocks (check=11, run=52, pkg=1, compile_fail=42, ignore=0, legacy_spec_fragments=0)`.
- `swarm.py verify --against origin/v0.1.0/integration`: clean (`94 accepted, 0 in review, 0 active`).

### Still Honestly Open

- MPEG-2 / MPEG-2.5 Layer III and MPEG Layer I / II remain explicit `UnsupportedFeature`.
- AV1, Opus, H.264, HEVC, VP9 frame synthesis, VP8 inter-frames, fancy triangle chroma upsampling, 1B-iteration fuzzing, and official conformance suites remain open.
- Linux and Windows runs of `test_w4g_d09.py` remain open.

### Round 2 Fixes (`#745` Review Findings)

- `packages/media/src/mp3.slime`: rejected mid-stream channel or sample-rate changes (`hdr.channels != info.channels || hdr.sample_rate != info.sample_rate` -> `UnsupportedFeature` `code=1147`) preventing mono-to-stereo `max_output_bytes` bypass and frame-label corruption, and enforced `limits.max_samples` (`code=1146`) on `est_samples * info.channels`.
- `packages/media/tests/test_w4g_d09.py`: added `mp3-switch-ch` (44.1 kHz mono + stereo) and `mp3-switch-sr` (44.1 kHz + 48 kHz stereo) negative controls (`9/9` negative controls total).
- Re-verified (`exit 0`, macOS `arm64`, `slime 0.0.10`, `media_cli` `1,237,352 B` raw / `959,448 B` code, `slime.lock` updated): `slime check packages/media --offline` (`0 errors`), `slime test packages/media` (`1/1`, `100.819 ms`), `test_w4g_d09.py` (`ALL WAVE 4G D09 TESTS PASSED`, `9/9` neg controls), `ecosystem_audit.py --strict-trusted` (`66/66`, `0` failed, `121` tests), `swarm.py verify --against origin/v0.1.0/integration` clean.

## January 1 follow-up · VP8 video and WebP arithmetic

Implementation `f208a4f87527da937592f63ebf57d22b4981a387` on base `68a02adc`, macOS 27.3.1 arm64, Slime 0.0.10 from the Q10 worktree, FFmpeg 9.1 with libvpx, Python 3.15.3. D09 remains provisional.

- Safe Slime now decodes fixed-size VP8 tracks in IVF and unlaced WebM into tightly packed I420. The packet API accepts ordered byte ranges. [RFC 6386](https://www.rfc-editor.org/rfc/rfc6386.html) defines the entropy context, macroblock motion modes, fractional prediction, filter thresholds and reference state. The video and still-image paths share reconstruction.
- The WebM reader selects the first VP8 video track and skips unrelated blocks. Packet count, nesting, element count, dimensions, pixels, aggregate visible output and byte ranges are checked before reconstruction. Hidden pictures update prediction state without adding output frames.
- At `ceae18a8` the WebP control passed and video exited 2. At `f5f7b429` the CLI incorrectly accepted a shortened coefficient partition. The decoder now detects lookahead exhaustion. At `7a78aad5` it rejected a valid two-pass stream by counting visible pictures against the packet count. At `2d676398` the VM trapped on a dequantized coefficient of 65536 times 35468, with both controls passing. Both transform passes now shift the wide product before narrowing.

Reproduce from the repository root with the Slime binary on PATH.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
slime --version
python3 --version
ffmpeg -version
slime test packages/media --offline --no-record --json
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
slime check --locked --offline packages/media/tests/cli/src/main.slime
python3 -B packages/media/tests/test_vp8_video.py "$MCLI"
python3 -B packages/media/tests/test_w2d_d09.py "$MCLI"
(
  cd "$OUT"
  for phase in 1 2; do
    ffmpeg -loglevel error -f lavfi -i testsrc2=size=160x128:rate=20 -frames:v 60 -threads 1 -c:v libvpx -b:v 180k -pass "$phase" -lag-in-frames 18 -auto-alt-ref 1 -f ivf "alt-$phase.ivf"
  done
  SLIME_GRANT_FS_ROOT="$PWD" leaks --atExit -- "$MCLI" vp8-ivf alt-2.ivf alt-final.yuv
  ffmpeg -loglevel error -i alt-2.ivf -fps_mode passthrough -pix_fmt yuv420p -f rawvideo - | cmp - alt-final.yuv
)
```

- VM 3/3 in 232 ms, including exact frame/output bounds and independent inverse-transform values. The native CLI built in 12.77 s. The dev tool grew from 1,327,864 to 1,379,928 bytes (+52,064 bytes). This measures the test CLI only. No guarded binary or speed qualification is inferred.
- Native output matched FFmpeg byte for byte on 5 solid, 10 cropped, 20 moving, 15 realtime and 60 two-pass frames. Four hidden packets updated references. Twenty frames remuxed with a separate audio track across multiple WebM clusters matched the IVF result. Seven invalid IVF cases and two invalid WebM cases returned errors. The two-pass decode reported zero leaked bytes with the macOS leaks tool.
- Existing WebP tests passed all 17 keyframe cases, mixed animation, alpha and rejection checks. The locked CLI check reported zero errors.

Still open are WebM video lacing and encoded tracks, multiple unknown-sized live clusters, midstream dimension changes, AVIF/AV1 pixel synthesis, VP9, H.264, HEVC, Opus SILK/CELT, broader format and GPU coverage, the official conformance corpora, one billion fuzz cases per format, and the original 1.2× C decoder target. No acceptance or release decision follows from this evidence.

## January 1 follow-up · H.264 intra decoding

Implementation `2b2fb44844519d0da9e47bb0e667335a52d2678d` builds on the VP8 branch at `6792a1a5`. Platform macOS 27.3.1 arm64, Python 3.15.3, FFmpeg 9.1 with libx264, Slime 0.0.10 from the Q10 worktree.

The new public `media.h264.decode_h264_idr` accepts a progressive, single-slice, 8-bit 4:2:0 Annex B IDR access unit. It reads in-band parameter sets, removes emulation-prevention bytes, decodes Exp-Golomb syntax and CAVLC residuals, reconstructs intra 4×4, 16×16, chroma and PCM blocks, filters edges, crops the result and returns planar I420. Coded dimensions, visible dimensions, output size, input size and NAL count are bounded. The implementation uses safe Slime without a host codec. The [ITU H.264 specification](https://www.itu.int/rec/T-REC-H.264-202108-S/en) supplies the numerical mappings in tables 8-15 through 8-17 and 9-4 through 9-10. The variable-length code tables are stored as binary trees.

At `86b61079` the PNG control passed but the new decoder command returned exit 2. The current differential suite independently encodes with libx264, then compares each byte to FFmpeg's native H.264 decoder.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
slime test packages/media --offline --no-record --json
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
slime check --locked --offline packages/media/tests/cli/src/main.slime
python3 -B packages/media/tests/test_h264.py "$MCLI"
(
  cd "$OUT"
  ffmpeg -loglevel error -f lavfi -i testsrc=size=160x96 -pix_fmt yuv420p -c:v libx264 -threads 1 -frames:v 1 -profile:v baseline -qp 14 -x264-params keyint=1:deblock=0,0 test-4.h264
  SLIME_GRANT_FS_ROOT="$PWD" leaks --atExit -- "$MCLI" h264-idr test-4.h264 leak.yuv
  ffmpeg -loglevel error -c:v h264 -i test-4.h264 -pix_fmt yuv420p -f rawvideo - | cmp - leak.yuv
)
```

- The VM passed 4/4 in 224 ms, including a full decoded picture, a one-byte-short output budget, a one-pixel-short limit and an insufficient NAL budget. The locked CLI check passed. The native dev CLI built in 12.91 s and grew from 1,379,928 to 1,431,784 bytes (+51,856). The Mac leaks check reported zero leaked bytes.
- All 13 pictures matched exactly, including the cropped 70×50 picture, deblocking and seeded noise at eight quantizers from 1 to 51. The six negative streams covering truncated headers, damaged payloads, invalid prefixes, a forbidden header bit, CABAC and multiple pictures were rejected.
- D09 stays provisional. This API is for one intra picture. Inter prediction, CABAC, High profile, multiple slices, interlaced pictures and MP4 sample extraction remain open alongside other codecs, official conformance suites, cross-engine and platform proofs, GPU coverage, one billion fuzz runs per format and the 1.2× decoder performance target.

## January 1 follow-up · H.264 multiple slices and P pictures

The base for this change is `ae86a2de`. At `f494f74e`, the five single-slice cases passed and three-slice input returned `UnsupportedFeature`. Commit `9487faed` adds contiguous raster-ordered slices with independent entropy and neighbor boundaries. At `6a0d8c47` video still returned `unknown_command`. Commit `740b19d458589ba11c8f682a4fab9f9dec5fc8cb` adds `decode_h264_video` for Annex B I/P streams using one unweighted short-term reference. It handles skipped macroblocks, partitioned motion down to 4×4, quarter-sample luma, eighth-sample chroma, residuals, edge strength selection, frame-number wrapping and IDR refresh. Frame, packet and aggregate output budgets apply before allocating the next picture.

The differential test correction at `0168b0fb` has its own proof. FFmpeg's default rawvideo muxer duplicated ten frames when converting the 12 fps crop stream to 24 fps. The stream has ten packets per ffprobe. Passthrough framemd5 produced ten distinct matching images. The suite now requires an independent exact byte count from the encoded frame count and dimensions, plus exact equality to every decoded sample.

Reproduced on macOS 27.3.1 arm64 with Slime 0.0.10, FFmpeg 9.1, Python 3.15.3 and the macOS leaks tool.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
slime test packages/media --offline --no-record --json
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
slime check --locked --offline packages/media/tests/cli/src/main.slime
python3 -B packages/media/tests/test_h264.py "$MCLI"
python3 -B packages/media/tests/test_h264_video.py "$MCLI"
(
  cd "$OUT"
  ffmpeg -loglevel error -f lavfi -i testsrc2=size=126x82:rate=12 -pix_fmt yuv420p -c:v libx264 -threads 1 -frames:v 10 -profile:v baseline -qp 23 -x264-params ref=1:scenecut=0:deblock=1,1 crop.h264
  ffprobe -loglevel error -show_entries frame=pkt_pos,pict_type,width,height -of csv crop.h264
  ffmpeg -hide_banner -i crop.h264 -pix_fmt yuv420p -f rawvideo duplicated.yuv
  ffmpeg -loglevel error -i crop.h264 -fps_mode passthrough -pix_fmt yuv420p -f framemd5 -
  ffmpeg -loglevel error -f lavfi -i testsrc2=size=128x96 -pix_fmt yuv420p -c:v libx264 -threads 1 -frames:v 14 -profile:v baseline -qp 23 -x264-params ref=1:scenecut=0:slices=3:keyint=5 test-4.h264
  SLIME_GRANT_FS_ROOT="$PWD" leaks --atExit -- "$MCLI" h264-video test-4.h264 leak.yuv
  ffmpeg -loglevel error -i test-4.h264 -fps_mode passthrough -pix_fmt yuv420p -f rawvideo - | cmp - leak.yuv
)
```

The VM passed 5/5 in 249 ms. The locked CLI check passed. The native dev tool grew from 1,431,784 to 1,466,856 bytes (+35,072). The uncached build took 12.17 seconds. All 16 single-picture cases and 54 pictures in five video streams matched FFmpeg exactly. Nine malformed or unsupported single-picture inputs and three damaged streams were rejected. The 14-frame refresh case reported zero leaked bytes.

Still open are multi-reference lists, reference reordering, weighted prediction, adaptive marking, B pictures, constrained intra prediction in P pictures, CABAC, interlaced/High-profile video, flexible slice ordering, MP4 extraction and the rest of D09 including Opus synthesis, AVIF/AV1 pixels, HEVC, VP9 and all original qualification targets. This is implementation evidence only.

## January 1 follow-up · Ogg Opus SILK synthesis

The baseline at `334a20e4` parsed Ogg headers and returned `UnsupportedCodec` for waveform synthesis. With the independent oracle at `c6806adb`, the probe passed and the CLI lacked a decode command. `60468d86` implements mono SILK. The stereo comparison at `9e512e9d` returned `UnsupportedFeature` until `bd262f91`. In-band redundancy at `f8744bf7` failed until `4695d9a2`. The lost-page case at `e1ca9ba7` initially returned 268 samples despite a gap. Implementation commit `1389fc06eb68a5697fa1da3cd3e67b732667d5ec` rejects discontinuous input and checks full decoded sample budgets before trimming in place.

The Slime implementation follows [RFC 6716 sections 4.1 and 4.2](https://www.rfc-editor.org/rfc/rfc6716#section-4.2) including its probability and vector tables. It uses [the reference resampler's native-rate delays](https://github.com/xiph/opus/blob/main/silk/resampler.c) and [RFC 7845](https://www.rfc-editor.org/rfc/rfc7845) gain and timing units. FFmpeg generates the test inputs. Python calls libopus only as an independent reference decoder. Neither the package nor its CLI links native codec libraries.

Measured on macOS 27.3.1 arm64 with Slime 0.0.10, Python 3.15.3, FFmpeg 9.1, libopus 1.6.1 and macOS leaks.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
slime test packages/media --offline --no-record --json
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
slime check --locked --offline packages/media/tests/cli/src/main.slime
python3 -B packages/media/tests/test_opus_silk.py "$MCLI"
python3 -B packages/media/tests/test_opus_framing.py "$MCLI"
(
  cd "$OUT"
  ffmpeg -loglevel error -f lavfi -i anoisesrc=color=pink:seed=12:sample_rate=8000 -t 0.30 -c:a libopus -application voip -b:a 12k -frame_duration 20 -vbr on noise8000.ogg
  SLIME_GRANT_FS_ROOT="$PWD" leaks --atExit -- "$MCLI" opus-decode noise8000.ogg leak.f32
)
```

The VM passed 6/6 in 263 ms and the locked CLI check passed. The native dev tool grew from 1,466,856 to 1,782,888 bytes (+316,032). The last build took 10.31 seconds. The 2,400-sample leak check reported zero leaked bytes.

All 36 synthetic 8, 12 and 16 kHz waveform comparisons passed at 31.04–55.10 dB SNR without shifting outputs. These cover mono 10/20/40/60 ms frames, stereo and continuous playback with redundant frames. Four packed CBR/VBR streams passed, including padding and negative gain. The decoder rejected all 15 damaged or unsupported inputs. All 2,304 seeded entropy packets in valid envelopes produced bounded PCM of the expected length.

This covers fixed-rate SILK-only streams with mapping family zero. CELT, Hybrid, resampling across rate changes, chained streams, multistream mappings, packet-loss recovery, Opus conformance vectors, the remaining image/video formats, billion-run fuzzing per format and the 1.2× speed target remain open. The synthetic comparison threshold supplements the original requirements. This is implementation evidence only.

## January 1 follow-up · CELT, Hybrid and Opus transitions

Base `cd2fa204` could decode fixed-rate mono and stereo SILK. The independent waveform cases at `5b9c2497` returned `UnsupportedCodec` on the first CELT packet. `2fc5eed7` passed all 12 CELT cases and rejected the first Hybrid packet. `786464fd` implements Hybrid's shared range stream, low-band resampling and upper-band synthesis. The 32-packet mode-change test in `366dc2a8` then returned `UnsupportedFeature` at the first redundant transition. Commit `78fd73ed` adds rate selection, transition-frame decoding, layer resets and crossfades. Final implementation `88eb90c2d73d2dda7170917e15fb3240b95c3017` includes media VM coverage and malformed packet tests.

The decoder follows [RFC 6716 sections 4.1, 4.3 and 4.5](https://www.rfc-editor.org/rfc/rfc6716#section-4.3) with [RFC 8251](https://www.rfc-editor.org/rfc/rfc8251) folding behavior and [Xiph's numerical tables](https://github.com/xiph/opus/tree/v1.5.2/celt). Attribution is in `packages/media/OPUS-NOTICE`. Slime implements both transform and predictive layers. The Python tests use FFmpeg and libopus solely to generate independent packets and reference PCM.

The machine ran macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1, libopus 1.6.1 and macOS leaks.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
slime test packages/media --offline --no-record --json
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
slime check --locked --offline packages/media/tests/cli/src/main.slime
python3 -B packages/media/tests/test_opus_celt.py "$MCLI"
python3 -B packages/media/tests/test_opus_switches.py "$MCLI"
python3 -B packages/media/tests/test_opus_ranges.py "$MCLI"
python3 -B packages/media/tests/test_opus_silk.py "$MCLI"
python3 -B packages/media/tests/test_opus_framing.py "$MCLI"
PYTHONPATH=packages/media/tests python3 -B -c 'from test_opus_switches import encode_transition; import sys; open(sys.argv[1], "wb").write(encode_transition())' "$OUT/switch.ogg"
(
  cd "$OUT"
  SLIME_GRANT_FS_ROOT="$PWD" leaks --atExit -- "$MCLI" opus-decode switch.ogg leak.f32
)
```

The VM passed 7/7 in 372 ms. The locked check passed. The native dev tool grew from 1,782,888 to 2,100,376 bytes (+317,488). The build after implementing switches took 13.84 seconds. The final incremental build took 5.97 seconds. The 30,408-sample transition stream reported zero leaked bytes.

All 12 CELT (102.08–140.47 dB) and six Hybrid (45.12–51.42 dB) synthetic waveform comparisons exceeded the test threshold of 30 dB at 48 kHz without time alignment. The 32-packet mode-change stream reached 48.67 dB. The suite covered 100 bounds and silence cases across all CELT and Hybrid configurations. Prior SILK tests passed with 36 waveform comparisons, four packed streams, 15 rejections and 2,304 seeded payloads.

These results cover Ogg mapping family zero. Chained streams, multistream mapping, concealment for missing or DTX packets, official conformance vectors and hardware qualification remain open. The inverse transform currently uses a direct cosine recurrence. Faster transforms, the original 1.2× speed requirement and billion-run fuzzing remain qualification work. AVIF/AV1, HEVC, VP9 and further AVC coverage remain outside this change.

## Lossless AV1 still pictures and AVIF alpha

The independent oracle in `5b944282` passed the probe on `8d21d75e` but the CLI had no AV1 pixel path (exit 2). Commit `707ca2d7` decoded the first 18 pictures. The alpha cases at `2a149d42` returned `UnsupportedFeature` 750 before `b13b6d15` resolved the primary and auxiliary item associations. The checkerboard added in `e0dbb909` returned `UnsupportedFeature` 1721 before `e3217a807892f6e2b4f51d1c76705b068db67805` implemented palette prediction and cache reuse.

The [AOMedia AV1 bitstream specification](https://aomediacodec.github.io/av1-spec/) supplies the numerical CDF and filter tables. Safe Slime reads the OBUs, decodes arithmetic symbols, partitions each superblock, reconstructs the prediction and 4×4 residual, then converts planes to RGBA. No external decoder runs in the package. Tests ran on macOS 27.3.1 arm64 with Slime 0.0.10, Python 3.15.3, Pillow 13.0.0, libavif 1.4.2 and FFmpeg 9.1.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
slime test packages/media --offline --no-record --json
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
slime check --locked --offline packages/media/tests/cli/src/main.slime
stat -f %z "$MCLI"
python3 -B packages/media/tests/test_av1_lossless.py "$MCLI"
python3 -B packages/media/tests/test_avif_alpha.py "$MCLI"
(
  cd "$OUT"
  export SLIME_GRANT_FS_ROOT="$PWD"
  python3 -B -c 'from PIL import Image; Image.new("RGB",(64,48),"red").save("lossy.avif",quality=65,speed=6); Image.new("RGBA",(16,24),(45,22,19,91)).save("alpha-fixture.avif",quality=100,speed=6,subsampling="4:4:4")'
  "$MCLI" avif-probe lossy.avif
  "$MCLI" avif-decode lossy.avif || test "$?" = 1
  leaks --atExit -- "$MCLI" avif-decode alpha-fixture.avif leak.rgba
)
```

All 24 opaque files matched every output plane byte from libdav1d. Cases include odd sizes, 64-pixel boundaries, 4:4:4 and 4:2:0, noise, gradients, grayscale, flat colors and two-, five- and eight-color patterns. All 4:4:4 conversions agreed with Pillow to one RGB level. All three transparent files preserved alpha exactly. All 15 malformed item references, dimensions, roles, property associations and OBU flags returned errors. The lossy control probed successfully and returned `UnsupportedCodec` 1710 on decode. The local FFmpeg build lacks the optional libaom still-picture encoder flag, so Pillow supplied the encoded inputs.

The VM passed 8/8 in 474 ms and the locked CLI check passed. The development build took 18.01 seconds. Its size grew from 2,100,376 to 2,252,584 bytes (+152,208). macOS leaks reported zero leaked bytes in the alpha run.

This covers single-tile reduced still-picture headers with 8-bit lossless monochrome, 4:2:0 and 4:4:4. The 4:2:0 RGBA conversion uses nearest-neighbor chroma expansion. Other chroma filters, color management, transformed items, premultiplied alpha, multiple extents, AVIF grids and animation remain open. Lossy AV1, intra block copy, multiple tiles, high bit depth, super-resolution, film grain and inter frames remain open. HEVC, VP9, further AVC profiles, official conformance input, billion-run fuzzing, hardware results and the 1.2× speed target still need work.

## Quantized AVIF and intra block copy

Base `065fb12d` probed the generated lossless and lossy items, but returned `UnsupportedCodec` 1710 on the first lossy image in `b8327257`. The extra cases in `b31c9df9` exposed a 12-sample mismatch of one level each on the last chroma row of a 55×33 image. The decoder now retains reconstructed luma beyond the crop for chroma prediction. Commit `85530f45` matched all 46 of the first quantized inputs. The two repeated-label screenshots in `824f8cea` still returned `UnsupportedFeature` 1720.

Implementation `623f812a9c5f52f4ebb5bfa590c5816ca0147cbc` includes intra block copy, integer motion, and variable transform trees. Commit `bc5de482` updates the optional libaom comparison separately. The old valid red image assertion required the unsupported-quantizer error even for correctly decoded pictures. The test now checks the complete decoded planes independently against FFmpeg, and checks the red color and alpha for all 3,072 pixels. The negative sequence-only test remains.

The safe Slime decoder uses [AV1 sections 7.11–7.15 and 9](https://aomediacodec.github.io/av1-spec/) for intra prediction, integer transforms, deblocking, constrained directional enhancement, quantizer weights and probability tables. It decodes WHT, DCT, ADST, flipped ADST and identity transforms. For the coefficient tables, four hexadecimal digits hold one cumulative frequency or update counter. Only the selected probability bank is expanded for the tile. Two digits hold each unsigned weight in the three fundamental quantizer matrices per level and plane type. All smaller matrices use the specified phase and subsampling. The tests generate inputs outside the package using Pillow. Slime receives only AVIF or AV1 bytes.

Machine and tools were macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, Pillow 13.0.0, libavif 1.4.2, FFmpeg 9.1, libdav1d 1.5.5 and macOS leaks.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
slime test packages/media --offline --no-record --json
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
slime check --locked --offline packages/media/tests/cli/src/main.slime
stat -f %z "$MCLI"
python3 -B packages/media/tests/test_av1_quantized.py "$MCLI"
python3 -B packages/media/tests/test_av1_lossless.py "$MCLI"
python3 -B packages/media/tests/test_avif_alpha.py "$MCLI"
python3 -B -c 'from PIL import Image; import sys; Image.new("RGB",(64,48),"red").save(sys.argv[1],quality=65,speed=6,subsampling="4:2:0")' "$OUT/t.avif"
PYTHONPATH=packages/media/tests python3 -B -c 'import differential,sys; differential.check_red_avif(sys.argv[1],differential.Path(sys.argv[2]))' "$MCLI" "$OUT"
(
  cd "$OUT"
  SLIME_GRANT_FS_ROOT="$PWD" leaks --atExit -- "$MCLI" avif-decode t.avif leak.rgba
)
```

All 52 new comparisons (51 quantized pictures and a quality-100 chart) plus the previous 24 lossless pictures matched every plane byte from libdav1d. Inputs included noise, gradients, solid colors, site artwork, a harbor rendering and chart screenshots, up to 512×384. The 4:4:4 RGB conversions matched Pillow to one level. Three alpha planes matched exactly and 15 malformed cases returned errors. VM tests passed 10/10 in 438 ms, including input truncation, transform samples, vector bounds, decode delay and a subsampled footprint. The locked CLI check passed. The red comparison helper passed with a Pillow-encoded equivalent because this FFmpeg build lacks the libaom encoder. The red image reported zero leaked bytes. The development CLI grew from 2,252,584 to 2,537,416 bytes (+284,832). The native build with motion compensation took 14.12 seconds and the final incremental build took 2.93 seconds.

This remains a single-tile 8-bit reduced-header decoder. Multiple tiles, segmentation, local loop-filter deltas, Wiener and self-guided restoration, film grain, high bit depth, super-resolution, inter frames, animation, grid items and color management remain open. The original hardware, speed, billion-run fuzz and independent conformance targets remain open. No qualification or release is asserted.

### AV1 keyframe streams and tile groups

The control and independent decoder comparison at `9507c96a` passed for the reduced-header still and failed with UnsupportedCodec 1703 on an ordinary 128×96 keyframe at `86a382d1`. The standalone test correction at `9c9f7588` accounts for FFmpeg's space-padded header trace columns. Implementation `65bbc12f` adds full sequence and shown keyframe headers, explicit and uniform tile grids, contiguous tile groups, independent per-tile arithmetic and prediction contexts, and cross-tile deblocking and enhancement. The public video path bounds frame count and cumulative decoded bytes. The still path rejects a second frame.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, Pillow 13, FFmpeg 9.1 with SVT-AV1 4.3.0 and libdav1d.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --locked --offline packages/media/tests/cli/src/main.slime
slime test packages/media --offline --no-record --json
time python3 -B packages/media/tests/test_av1_video.py "$MCLI"
(
  cd "$OUT"
  ffmpeg -hide_banner -loglevel error -f lavfi -i testsrc2=size=320x256:rate=3 -frames:v 3 -c:v libsvtav1 -preset 10 -crf 32 -g 1 -svtav1-params tile-columns=1:tile-rows=1 -pix_fmt yuv420p -f obu -y clip.obu
  SLIME_GRANT_FS_ROOT="$PWD" leaks --atExit -- "$MCLI" av1-video clip.obu clip.raw
)
```

The locked package check and 11/11 VM tests passed (2.33 s). The native driver grew from 2,537,416 to 2,621,320 bytes (+83,904). Its build took 17.59 s and the differential test took 1.43 s. All 20 SVT-AV1 keyframes matched every decoded planar byte from libdav1d, as did the AVIF control, split four-group frame and separately repacked nonuniform grid. Malformed group order, gaps, duplicates, truncation, excessive tile lengths and inter prediction were rejected. Three frames of four tiles each reported zero leaked bytes.

Remaining AV1 work includes predictive and hidden frames, container playback, timed decoder models, segmentation, local loop-filter deltas, restoration, film grain, super-resolution, high bit depth and animation. Hardware, performance and billion-run fuzz qualification remain open. This is implementation evidence only.

### VP9 Profile 0 key pictures

The independent test in `42d4c2b3` agreed across FFmpeg's VP9 and libvpx-vp9 decoders on the first input. The driver at `a2451c53` returned unknown command. Implementation `83275195` adds a bounded safe Slime arithmetic decoder, probability updates, recursive partitioning and all ten intra predictors, lossless Walsh-Hadamard and quantized DCT/ADST reconstruction, loop filtering and fixed-resolution keyframe IVF. Numerical tables and algorithm definitions follow the [VP9 specification](https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf) sections 6, 8, 9 and 10. The first lossy run exposed an inverse ADST ordering error, corrected by completing both addition pairs before rotating their outputs.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and libvpx 1.17.0.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
slime check --locked --offline packages/media/tests/cli/src/main.slime
slime test packages/media --offline --no-record --json
stat -f %z "$MCLI"
time python3 -B packages/media/tests/test_vp9.py "$MCLI"
ffmpeg -loglevel error -i site/art/slime.jpg -vf scale=526:318 -c:v libvpx-vp9 -pix_fmt yuv420p -threads 1 -speed 3 -tile-columns 1 -tile-rows 1 -crf 44 -b:v 0 -f ivf -y "$OUT/526x318-44.ivf"
(
  cd "$OUT"
  SLIME_GRANT_FS_ROOT="$PWD" leaks --atExit -- "$MCLI" vp9-ivf 526x318-44.ivf leak.yuv
)
```

All 33 pictures (21 single keyframes, nine frames in three IVF clips and three tiled site artwork frames) matched both independent decoders byte for byte. All 33 negative cases returned errors. The VM passed 12/12 in 2.54 s, including all 384 samples of a lossless keyframe and checks on budgets and arithmetic padding. Locked package check passed. Native test driver size rose from 2,621,320 to 2,724,472 bytes (+103,152). Build time was 17.09 s and the native differential took 3.07 s. A four-tile picture returned zero leaked bytes.

Remaining VP9 work includes inter prediction, hidden and repeated frames, segmentation, higher profiles, scaled display sizes, superframes and WebM playback. The broader D09 conformance, hardware, performance and billion-run fuzz targets remain open.

### VP9 predictive video

Proof `5468763e` at baseline `0fcbb8fc` confirmed the first keyframe against both FFmpeg VP9 decoders, then failed to decode a predicted frame with UnsupportedFeature 1822. Implementation `508ef57d` retains immutable reference offsets into previously decoded planar samples, updates probability contexts and motion fields, reads single-reference inter modes and motion differences, and performs horizontal and vertical subpixel interpolation. Repeated display can address each of eight initialized slots. Unsupported dependencies on serial probability adaptation fail before returning the stream. An early chroma mismatch disappeared when the loop filter selected metadata from the upper-left luma cell of each aligned 2×2 group per section 8.8.2 of the [VP9 specification](https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf).

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and libvpx 1.17.0.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --locked --offline packages/media/tests/cli/src/main.slime
slime test packages/media --offline --no-record --json
time python3 -B packages/media/tests/test_vp9_video.py "$MCLI"
time python3 -B packages/media/tests/test_vp9.py "$MCLI"
(
  cd "$OUT"
  ffmpeg -loglevel error -f lavfi -i testsrc2=size=128x96:rate=12 -frames:v 6 -c:v libvpx-vp9 -g 20 -crf 32 -b:v 0 -threads 1 -f ivf -y default.ivf
  SLIME_GRANT_FS_ROOT="$PWD" leaks --atExit -- "$MCLI" vp9-ivf default.ivf leak.yuv
)
```

Seven clips containing 54 frames plus seven appended repeat displays matched both FFmpeg's VP9 decoder and libvpx-vp9 byte for byte. The streams exercise ordinary motion, low delay, lossless coding, real-time encoding, error resilience, partial blocks, four tiles and a second keyframe. All 21 checks for missing references, truncation and standalone predicted frames failed as expected with the last successful output intact. The 33 keyframe comparisons and malformed cases still passed. The VM passed 12/12 in 2.34 s. The locked package check passed and the six-frame clip reported zero leaked bytes. Native test driver size grew from 2,724,472 to 3,024,520 bytes (+300,048). Build took 21.08 s, the motion comparison took 3.67 s and the keyframe regression took 2.80 s.

WebM, compound prediction, hidden frames, segmentation, serial adaptation, superframes, rescaling and higher profiles remain open. The footprint of the native test driver warrants review during optimization. This proof does not close hardware, performance, conformance or billion-run fuzz targets.

### VP9 WebM playback

At `0fca9bc7` the IVF control from `3b0a660c` matched both VP9 decoders, while the WebM driver returned unknown command. Implementation `a8dcd617` shares bounded WebM traversal between VP8 and VP9, selects the requested video track across clusters and accepts SimpleBlock and unlaced BlockGroup records. IVF and WebM use a common validated VP9 packet path. Container-invisible pictures consume the frame and output budgets. Their samples are retained for prediction until the last packet, then the output is compacted in place.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and libvpx 1.17.0.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
slime test packages/media --offline --no-record --json
time python3 -B packages/media/tests/test_vp9_webm.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_video.py "$MCLI"
time python3 -B packages/media/tests/test_vp8_video.py "$MCLI"
```

The six-frame audio-first WebM, matching BlockGroup stream and four visible frames after suppressing two references matched every expected byte. Nine malformed or unsupported inputs and two wrong-codec calls failed without partial output. Seven VP9 motion clips, VP8 video and WebM, four hidden VP8 reference packets, the 13 VM tests (2.36 s) and the locked dependency check passed. Native driver size grew from 3,024,520 to 3,041,080 bytes (+16,560). Initial build took 18.57 s and the final incremental one took 3.14 s. WebM proof took 0.55 s, VP9 video 3.09 s and VP8 video 0.65 s.

This does not add laced or encrypted tracks, codec-level hidden pictures, VP9 superframes, compound prediction, segmentation, serial adaptation, rescaling, high bit depth, AV1 container playback or HEVC. Broader conformance, hardware, performance and fuzz targets remain open.

### AV1 playback from IVF and WebM

At `2fce9438`, the raw OBU control matched libdav1d and the driver returned unknown command for AV1 IVF. Implementation `fe39d435` uses a common bounded IVF reader for AV1 and VP9. It resolves AV1 OBUs within individual packet spans and supports WebM SimpleBlock and unlaced BlockGroup records. It checks the track dimensions, profile, level, tier, color flags and sequence header against the [Matroska AV1 codec mapping](https://github.com/ietf-wg-cellar/matroska-specification/blob/master/codec/av1.md) and [AV1 syntax](https://aomediacodec.github.io/av1-spec/). A track can store its only sequence header in CodecPrivate.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1, SVT-AV1 4.3.0 and libvpx 1.17.0.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time slime test packages/media --offline --no-record --json
time python3 -B packages/media/tests/test_av1_containers.py "$MCLI"
time python3 -B packages/media/tests/test_av1_video.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_video.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_webm.py "$MCLI"
time python3 -B packages/media/tests/test_vp8_video.py "$MCLI"
```

Three 128×96 SVT-AV1 pictures matched all 55,296 bytes from libdav1d in the raw control, IVF, WebM and a separate BlockGroup stream stripped of every in-band sequence header. Seven malformed WebM and four malformed IVF inputs were rejected, leaving the output untouched (0.81 s). The 14 VM cases passed in 2.95 s including a final unsized frame, the configuration record at byte zero and an OBU budget shared with the track metadata. The locked check, raw AV1 (1.52 s), VP9 video (3.34 s), VP9 WebM (0.59 s) and VP8 video (0.73 s) passed. The native test driver grew from 3,041,080 to 3,075,224 bytes (+34,144). Its build took 20.05 s.

AV1 still requires one displayed keyframe per packet. Inter prediction, multiple pictures per temporal unit, hidden frames, high bit depth, laced or encrypted tracks, HEVC and wider format coverage remain open, as do the original fuzz, speed, hardware and cross-platform targets.

### Indexed MP4 playback

At `23ef331a` FFmpeg's extracted Annex B stream decoded exactly but MP4 playback returned unknown command. Implementation `0fa635a4` resolves the [sample-to-chunk table](https://developer.apple.com/documentation/quicktime-file-format/sample-to-chunk_atom/sample-to-chunk_table), 32- or 64-bit offsets and sample sizes to spans within media data. The AVC decoder reads each length-prefixed NAL unit directly within its sample. The [AV1 file binding](https://aomediacodec.github.io/av1-isobmff/) path passes the configuration and samples to the same packet decoder used by WebM.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 with libx264, SVT-AV1 4.3.0 and libdav1d.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time slime test packages/media --offline --no-record --json
time python3 -B packages/media/tests/test_mp4_video.py "$MCLI"
time python3 -B packages/media/tests/test_h264.py "$MCLI"
time python3 -B packages/media/tests/test_h264_video.py "$MCLI"
time python3 -B packages/media/tests/test_av1_containers.py "$MCLI"
```

All 12 cropped, three-slice AVC pictures matched FFmpeg in an audio-first fast-start movie, a single chunk with trailing metadata, a 64-bit offset table and a stream repacked with two-byte lengths. Four additional AVC pictures with one-byte lengths and three AV1 pictures matched the independent decoders. Fifteen malformed streams preserved the prior output, and two wrong-codec calls failed. The MP4 proof took 0.55 s. The 15 VM cases passed in 2.69 s, including fixed sample sizes, two chunk runs in separate media ranges, a frame limit and an overrun. Locked resolution and focused AVC intra (1.09 s), AVC video (0.41 s) and AV1 container (0.29 s) regressions passed. Native test driver size grew from 3,075,224 to 3,093,032 bytes (+17,808). Initial build 19.08 s, final incremental build 3.27 s.

Output is in decode order. This path handles self-contained tracks with increasing offsets and a single description. It does not implement presentation timing, edit lists, fragmented playback, compact sample sizes, multiple AVC parameter sets or the remaining prediction and profile features above. HEVC, performance, fuzz and hardware qualification remain open.

### HEVC intra playback

At `a87d0d9d` an AVC control decoded while the HEVC command returned unknown command. Implementation `8695f9d4` shares bounded NAL and bit readers between AVC and HEVC. It reconstructs Annex B IDR pictures with CABAC, prediction and transform trees, coefficient groups, quantization, integer inverse transforms, intra prediction, deblocking and sample adaptive offsets. The normative syntax and integer tables come from [ITU-T H.265, August 2021](https://www.itu.int/rec/T-REC-H.265-202108-S/en), clauses 7–9. The decoder stores two pre-offset rows per active plane during offset classification.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and x265 4.4.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time slime test packages/media --offline --no-record --json
time python3 -B packages/media/tests/test_hevc.py "$MCLI"
time python3 -B packages/media/tests/test_h264.py "$MCLI"
time python3 -B packages/media/tests/test_h264_video.py "$MCLI"
time python3 -B packages/media/tests/test_mp4_video.py "$MCLI"
```

The first detailed gradient exposed a CABAC suffix ordering error. Both position prefixes must precede their suffixes, and 4:2:0 chroma uses a diagonal scan at 8×8. With those corrections all 13 source pictures and four more with CABAC zero words matched FFmpeg byte for byte, including cropped, lossless and filtered pictures. Six malformed or wrong-codec inputs preserved the prior output. The HEVC proof took 0.97 s. All 16 VM tests passed in 2.93 s, including exact sample values and NAL, frame and cumulative output limits. The locked check and focused AVC intra (1.53 s), AVC video (0.65 s) and MP4 (1.45 s) tests passed. The native driver grew from 3,093,032 to 3,180,264 bytes (+87,232). Final build took 18.97 s.

The current path needs 8-bit progressive 4:2:0 single-layer, single-slice IDR pictures. Inter prediction, multiple slices, tiles, wavefront synchronization, high bit depth, custom scaling lists, extensions, HEVC MP4 playback, complete conformance, fuzz, hardware and speed qualification remain open.

#### HEVC quantization repair after independent review

The independent 194×126 CRF 23 clip exposed 31,174 wrong bytes in seven pictures at `f4364d9d`. Fixed QP hid the error. A late quantizer delta in a group containing several coding units was incorrectly assigned to earlier units that had no residual. Deblocking and neighboring group predictions then used that changed value. Commit `4ecf1f03` adds two five-frame CRF 24 cases with 16- and 32-pixel quantizer groups. Commit `14aa0e07` stores the quantizer at each leaf coding unit as specified in clause 8.6.1.

Same machine and tools. REVIEW points to the separate review checkout during independent testing.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_hevc.py "$MCLI"
time python3 -B "$REVIEW/packages/media/tests/review_hevc_crops.py" "$MCLI"
```

All samples now match FFmpeg in the original cases, ten additional pictures (318,600 bytes across both clips) and the unchanged seven-picture review. The locked check passed. Rebuild 14.98 s, native test 0.93 s, independent case 0.14 s. The driver remained 3,180,264 bytes. No change to the profile limits or acceptance targets.

### Wavefront-coded HEVC and indexed HEVC playback

At `4aa6302d` the prior single-slice control decoded, but a stream with five CTU rows per picture was rejected with error 1951. Commit `d359563f` implements the probability snapshot after the second CTU, byte-aligned arithmetic restart, row quantizer reset and entry offset validation including emulation-prevention bytes. Rows are processed in sequence. Commit `ca4f212b` incorporates the quantization repair above. Commit `70284ffe` shares the picture decoder with MP4. The hvc1 track uses configuration parameter sets and hev1 permits in-band refreshes. References include [H.265 clauses 7.4.7 and 9.3](https://www.itu.int/rec/T-REC-H.265-202108-S/en) and [HEVC codec registration](https://www.w3.org/TR/webcodecs-hevc-codec-registration/).

Same macOS arm64 environment, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and x265 4.4. REVIEW points to the independent review checkout.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time slime test packages/media --offline --no-record --json
time python3 -B packages/media/tests/test_hevc_mp4.py "$MCLI"
time python3 -B packages/media/tests/test_hevc.py "$MCLI"
time python3 -B packages/media/tests/test_mp4_video.py "$MCLI"
time python3 -B "$REVIEW/packages/media/tests/review_hevc_crops.py" "$MCLI"
```

The three-picture 258×146 stream matched 169,506 bytes from FFmpeg in raw Annex B, both MP4 sample descriptions and both 32- and 64-bit chunk tables. Sixteen malformed MP4 inputs and a changed wavefront entry offset preserved the prior output. Test correction `80716153` uses binary delimiters in the new mutation case and independently checks the exact modified bit with FFmpeg trace_headers. That proof took 3.52 s. The locked check, 16 VM tests (3.10 s), HEVC (1.07 s), AVC and AV1 MP4 (0.56 s) and the original crop review (0.16 s) passed. The native driver grew from 3,180,264 to 3,197,352 bytes (+17,088). Build 20.55 s, final incremental build 3.69 s.

This still requires one progressive 8-bit 4:2:0 IDR picture per sample, with one independent slice. Predictive frames, tiles, multiple simultaneous parameter sets, fragmented playback, high bit depth, broader profile support and the original qualification targets remain open.

### AVC Main profile CABAC

At `7e68c81a` the Baseline control matched FFmpeg and the CABAC IDR failed at the PPS entropy flag (1408). The explicit weighted fade added at `92fbba98` exposed a second rejection (1443). Commit `f41fd98f` decodes Main profile arithmetic slices and weighted single-reference P prediction. The two video codecs share a checked arithmetic engine with separate probability initialization and syntax. AVC stores the neighboring macroblock state in one row. The initialization tables, coefficient syntax and transition rules follow [ITU-T H.264, August 2021](https://www.itu.int/rec/T-REC-H.264-202108-S/en), clauses 8.4 and 9.3.

The old `test_h264.py` negative list included an unmodified, valid x264 Main picture. Test-only commit `358cf14c` requires byte equality on that exact 64×64 IDR against all 6,144 FFmpeg bytes and rejects its nine-byte truncation. The other malformed cases are unchanged. The new suite also checks a Baseline header with a CABAC PPS, a conflicting repeat of an MP4 parameter set, extra bytes and CABAC zero words.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1, x264 core 165 r3222 and x265 4.4.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time slime test packages/media --offline --no-record --json
time python3 -B packages/media/tests/test_h264_cabac.py "$MCLI"
time python3 -B packages/media/tests/test_h264.py "$MCLI"
time python3 -B packages/media/tests/test_h264_video.py "$MCLI"
time python3 -B packages/media/tests/test_mp4_video.py "$MCLI"
time python3 -B packages/media/tests/test_hevc.py "$MCLI"
time python3 -B packages/media/tests/test_hevc_mp4.py "$MCLI"
```

All 46 Main-profile pictures matched FFmpeg, including multi-slice refreshes, skips, fractional motion and a weighted fade. FFmpeg trace_headers confirmed the alternative initialization indices and explicit luma weights. The refresh sequence also matched in MP4 and after adding two CABAC zero words. The focused CABAC proof took 0.95 s. Locked resolution passed. Native driver grew from 3,197,352 to 3,232,680 bytes (+35,328). Final build 21.84 s, AVC intra 1.14 s, AVC motion 0.42 s. Before the final Baseline profile consistency check, 17 VM tests (2.91 s), AVC and AV1 MP4 (0.52 s), HEVC (0.94 s) and HEVC MP4 (0.52 s) passed.

Interlacing, B pictures, multiple references, slice groups, High profile, broader conformance and original fuzz, performance and hardware targets remain open.

### D09 — AVC High profile, progressive I/P

At `82ac95e7` the Main control passed and a High IDR failed with unsupported profile (1402). Commit `1aeb68db` adds High headers, 8×8 prediction with filtered references, adaptive transforms with flat scaling lists, separate Cr quantization and MP4 configuration checking. CABAC uses the additional High contexts. CAVLC keeps the four coefficient lists separate until deblocking. The [ITU-T H.264 specification](https://www.itu.int/rec/T-REC-H.264-202108-S/en) supplies the numerical tables and algorithms, particularly clauses 8.3.2, 8.5.13 and 9.3.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and x264 core 165 r3222.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_h264_high.py "$MCLI"
time python3 -B packages/media/tests/test_h264.py "$MCLI"
time python3 -B packages/media/tests/test_h264_video.py "$MCLI"
time python3 -B packages/media/tests/test_h264_cabac.py "$MCLI"
time python3 -B packages/media/tests/test_mp4_video.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 29 High pictures matched FFmpeg, covering CAVLC, CABAC, cropping, fractional scrolling and multi-slice refresh. The final 11 pictures also matched in MP4. Inconsistent MP4 depth and truncated Annex B failed with prior output preserved. The focused proof took 1.12 s. AVC intra, motion, Main and indexed video controls passed in 1.13, 0.41, 0.86 and 0.45 s. Locked resolution and all 17 VM tests passed (3.08 s for the latter). Native driver size rose from 3,232,680 to 3,249,720 bytes (+17,040) with a 21.62 s build.

Limitations include custom matrices, transform bypass, B pictures, multiple references, interlacing and slice groups. Broad codec conformance, original fuzzing, hardware and performance requirements remain open.

### D09 — low-delay HEVC I/P video

At `5faebf25`, the x265 intra control produced 6,144 matching bytes, then Slime rejected the first P picture with 1970. Commit `21f89328` implements single-reference motion prediction, temporal and spatial candidates, skip and merge, weighted quarter-luma and eighth-chroma interpolation, inter residuals and boundary strengths. The [ITU-T H.265 specification](https://www.itu.int/rec/T-REC-H.265-202108-S/en) supplies the algorithms and numerical constants, especially clauses 8.5, 8.7 and 9.3. A first run on 174×94 crops had 3,196 different bytes. An independent no-deblock encode matched. Treating a skipped coding unit as a transform boundary beside a coded neighbor fixed the filtered output.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1, x265 4.4.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_hevc_inter.py "$MCLI"
time python3 -B packages/media/tests/test_hevc.py "$MCLI"
time python3 -B packages/media/tests/test_hevc_mp4.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 64 pictures in eight low-delay sequences matched FFmpeg byte for byte. Coverage includes cropped motion, fractional scroll, lossless coding, explicit weights confirmed by trace_headers, wavefront rows and IDR refresh. The last ten pictures also matched in both hvc1 and hev1. Missing references, out-of-order pictures and truncation preserved the prior output. The focused proof took 1.20 s. Earlier intra and MP4 controls passed in 0.99 s and 0.53 s. Locked resolution and 17 VM tests passed (2.86 s). Native driver size rose from 3,249,720 to 3,284,280 bytes (+34,560) with a 19.33 s build.

This covers progressive 8-bit 4:2:0 single-layer pictures, one independent slice, inline negative short-term sets, one active immediate predecessor and consecutive POC. Multiple active references, B pictures, tiled and multi-slice video, custom scaling lists, high bit depth and extended syntax remain open along with the original fuzz, hardware and performance proofs.

### D09 — AV1 low-delay inter pictures

The control at `36bbcace` decoded both keyframes, then failed the first low-delay inter sequence with error 1744. Commit `1d20c867` adds a bounded eight-slot reference map over the returned pictures, per-slot probability snapshots, spatial motion prediction, fractional filters and inter residuals. The [AV1 specification](https://aomediacodec.github.io/av1-spec/) supplies the algorithms and numerical tables. A diagnostic trace from a temporary [dav1d 1.5.5](https://github.com/videolan/dav1d/tree/1.5.5) build isolated an arithmetic divergence at a 32×64 transform. The scan clips to 32×32 but the coefficient context still depends on the full rectangle. The decoder remains entirely safe Slime.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1, SVT-AV1 4.3.0 and libdav1d 1.5.5.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_av1_inter.py "$MCLI"
time python3 -B packages/media/tests/test_av1_video.py "$MCLI"
time python3 -B packages/media/tests/test_av1_containers.py "$MCLI"
time python3 -B packages/media/tests/test_mp4_video.py "$MCLI"
time python3 -B packages/media/tests/test_av1_quantized.py "$MCLI"
time python3 -B packages/media/tests/test_av1_lossless.py "$MCLI"
time python3 -B packages/media/tests/test_avif_alpha.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 38 low-delay pictures matched libdav1d. Five scrolling pictures also matched after remuxing to IVF, WebM and MP4. Truncation and a missing keyframe both preserved prior output. Locked resolution and keyframe controls passed. Native driver grew from 3,284,280 to 3,352,440 bytes (+68,160). Native build 18.21 s, cached build 3.41 s, final inter comparison 1.33 s and keyframe control 1.31 s. Before the final sub-8×8 chroma and context-storage refinements, container, MP4, quantized, lossless, AVIF alpha and 17 VM checks passed in 0.33, 0.48, 5.16, 3.28, 0.59 and 3.36 seconds.

Inter pictures require low-delay, fixed-size, single-tile, single-reference motion. Compound and warped prediction, temporal motion fields, hidden pictures, segmentation, loop-filter deltas, high bit depth, restoration and broader conformance remain open. No change to fuzz, hardware or performance requirements.

### D09 — VP9 serial frame contexts

Proof `e9fe83fc` passed a five-frame parallel control, then failed at error 1854 on a serial clip from the same source. Implementation `9ac5e864` collects binary decisions in one frame-wide bank across tiles, restores the prior context, then merges bounded probabilities per VP9 v0.7 section 8.4. Intra pictures retain header changes outside the coefficient tables. Motion counts include implicit precision bits. The extra 3,770 u32 counters are allocated only when saving serial contexts.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and libvpx 1.17.0.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_vp9_contexts.py "$MCLI"
time python3 -B packages/media/tests/test_vp9.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_video.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_webm.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 38 serial pictures matched both FFmpeg VP9 and libvpx, including a key restart, lossless transforms, partial blocks and four tiles. Repeated displays matched as well. Missing references and truncation preserved prior output. Locked check passed. Native build 17.79 s, context proof 2.96 s, driver grew from 3,352,440 to 3,369,688 bytes (+17,248). Before the final entropy helper refactor, keyframe, video, WebM and 17 VM checks passed in 2.95, 3.28, 0.51 and 3.33 seconds. Compound prediction, hidden frames, segmentation, scaled display sizes, superframes and higher profiles remain open.

### D09 — AV1 temporal reference vectors

The control in `c2457c38` passed SVT preset 11 and reproduced error 2023 at preset 10. Implementation `2e43abc0` projects saved 8×8 motion samples from LAST and LAST2, applies order-hint distances and precision rounding and uses temporal candidates in the stack and zero-motion context. It stores one field and scales per destination on lookup. See [AV1 sections 7.9, 7.10 and 7.19](https://aomediacodec.github.io/av1-spec/).

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1, SVT-AV1 4.3.0 and libdav1d 1.5.5. The last three commands use the earlier independent reviewer case unchanged.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_av1_temporal.py "$MCLI"
time python3 -B packages/media/tests/test_av1_inter.py "$MCLI"
time python3 -B packages/media/tests/test_av1_video.py "$MCLI"
time slime test packages/media --offline --no-record --json
git show ada23e9c:packages/media/tests/review_av1_restart.py > "$OUT/review_av1_restart.py"
time python3 -B "$OUT/review_av1_restart.py" "$MCLI" 10
time python3 -B "$OUT/review_av1_restart.py" "$MCLI" 11
```

28 temporal frames and five control frames matched libdav1d, as did 14 pictures across sequence resets at each of presets 10 and 11. Existing inter and keyframe checks passed. The 18 VM checks include a direct displacement and rounding case. Native test driver grew from 3,369,688 to 3,386,920 bytes (+17,232). Initial build 19.40 s, cached build 3.69 s, temporal proof 0.84 s, inter 1.34 s, keyframe 1.46 s, VM 3.43 s, reviewer comparisons 0.14 s each. Locked check passed. Future references, compound prediction, hidden pictures, overlapped and warped motion, and the other AV1 limitations in the package README remain open.

### D09 — VP9 alternative references, superframes and compound prediction

At `b824f39e` an ordinary keyframe passed and the indexed equivalent failed with 1803. Commit `002bb9df` validates VP9 Annex B packet indexes, enforces budgets on every coded picture, retains hidden references and excludes them from display. The two-pass comparison at `64d73826` then hit unsupported compound mode 1850. Commit `d2fb1ff3` selects fixed and variable references by sign bias, adapts the compound mode and reference contexts, searches both vector lists and blends both predictions before adding the residual.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and libvpx 1.17.0.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_vp9_superframes.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_altref.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_contexts.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_video.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_webm.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 32 index widths and count combinations passed. Seven invalid or hidden-only inputs preserved prior output. Two real two-pass streams with 60 displayed and seven hidden pictures matched both libvpx and FFmpeg in IVF and WebM. Locked resolution, serial, video and WebM controls passed, as did 19 VM tests including the three aggregate superframe limits. Native driver grew from 3,386,920 to 3,403,752 bytes (+16,832). Build 19.65 s, cached build 3.43 s. Superframe, two-pass, serial, video, WebM and VM checks took 0.63, 2.74, 2.79, 3.66, 0.55 and 3.42 seconds respectively. Segmentation, hidden non-key intra-only pictures, scaled display sizes and high profiles remain open. No change to fuzz or performance qualification.

### D09 — VP9 segment maps and selective intra refresh

Test `0dba53ac` passed with adaptive quantization disabled but stopped on the variance-mode keyframe (1826). Change `d07f81c9` reads segment features, retained and temporal maps, applies per-segment quantization and filter levels and honors forced references and skip modes. Maps use one byte per 8×8 cell, with separate old and new maps while updating. Proof `b29d3690` then matched the expected slot sequence with two reference decoders but stopped on hidden intra-only syntax (1852). Commit `6e5d3a4b` resets past dependencies independently of the selected slot refresh mask. Reading an uninitialized slot is an error.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and libvpx 1.17.0.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_vp9_intra_refresh.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_segments.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_superframes.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_altref.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_contexts.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 50 pictures across four adaptive quantization modes and the disabled control matched libvpx and FFmpeg, including six temporal cyclic refresh maps. Intra-only streams with and without an initial keyframe matched both decoders. Invalid slot and sync inputs preserved prior output. Locked resolution, superframes, alternative references, serial adaptation and 19 VM tests passed. Build 20.58 s, native driver 3,404,120 bytes (+368). Intra refresh, segmentation, superframes, alternative references, serial adaptation and VM checks took 0.32, 2.92, 0.81, 2.49, 2.80 and 3.35 seconds. The encoder samples exercise quantizer features. Independent vectors for forced references and skip features remain desirable. Scaled output, resolution changes, higher profiles and full conformance remain open.

### D09 — bounded OpenType text shaping

Control `72ca31fd` matched HarfBuzz for a plain font, then returned four glyphs for a run where two ligatures were expected. Test `db8de5a8` showed the pair path applied an inactive style lookup and missed adjustments to the second glyph (540/700 instead of 570/740). Implementation `4a15a7b0` follows [OpenType layout selection](https://learn.microsoft.com/en-us/typography/opentype/spec/chapter2) and [GSUB formats](https://learn.microsoft.com/en-us/typography/opentype/spec/gsub) for default Latin and DFLT horizontal runs. It applies single and ligature lookups in order, compacts glyphs and source clusters together, and handles both value records of individual and class pairs. The low-level glyph ID APIs remain available. Each mapped scalar reserves 32 output bytes before substitution.

macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, HarfBuzz 15.2.0. The installed system fonts were only used for local comparisons.

```sh
OUT=$(mktemp -d)
MCLI="$OUT/media_cli/media_cli"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_font_shaping.py "$MCLI" /System/Library/Fonts/Supplemental/{Silom,Trattatello,Ayuthaya,Krungthep,KefaIII}.ttf
time python3 -B packages/media/tests/test_font_pairs.py "$MCLI"
time PYTHONPATH=packages/media/tests python3 -B - "$MCLI" <<'PY'
from pathlib import Path
import sys, tempfile
from test_d09_codecs_gpu import test_opentype
from test_w1f_d09 import test_gsub_ligature
from test_w2d_d09 import test_gpos_format2_class_pairpos
from test_w4g_d09 import test_opentype_w4g
for test in (test_opentype, test_gsub_ligature, test_gpos_format2_class_pairpos, test_opentype_w4g):
    with tempfile.TemporaryDirectory() as tmp:
        test(sys.argv[1], Path(tmp))
PY
time slime test packages/media --offline --no-record --json
```

Synthetic and real comparisons matched the selected HarfBuzz glyph IDs, advances and byte clusters, with both pair offsets checked separately. An extended ligature lookup after a multibyte prefix retained byte offset two. A 63-byte budget failed for two glyphs, and 64 passed. Invalid lookup indices, glyph IDs and truncated ligature data were rejected. All four prior focused font controls, locked resolution and 19 VM checks passed. Build 18.25 s, driver grew from 3,404,120 to 3,421,656 bytes (+17,536). Shaping and pair comparisons 0.39 and 0.09 s, prior controls 0.17 s, VM 3.39 s. This does not establish support for contextual scripts, mark filtering, bidirectional layout, variable font adjustments, or general Unicode itemization. D09 fuzz and performance qualification remain separate.

### AVC multiple short-term references

Proof `0e9e6ae8`, implementation `6903d1a9`. On macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and x264 0.165.3222. The parent passed the single-reference control then returned 1443 on the two-reference Baseline sequence. The decoder now maintains a sliding window of up to 16 frames. It maps each partition's CAVLC or CABAC index through a slice-local list with frame number wrap and optional reordering. Repeated entries can carry separate weights, and the boundary filter compares resolved pictures.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_avc_refs.py "$MCLI"
for t in test_h264_video test_h264_high test_h264_cabac test_mp4_video; do
    time python3 -B packages/media/tests/$t.py "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

All 103 Annex B pictures and the 20-picture weighted MP4 remux matched FFmpeg byte for byte, including three-slice CABAC, a frame-number wrap and repeated IDR resets. The truncated sequence left existing output intact. The locked check, four focused control scripts and 19 VM cases passed. Build 5.90 s, driver 3,438,456 bytes (up 16,800). New comparisons 1.84 s, controls 2.21 s combined, VM 3.45 s. Long-term references, adaptive marking, B pictures, interlacing and custom scaling matrices remain open. D09 fuzz and performance targets are unqualified.

### AVC display order and hierarchical B pictures

Proof `c49354b5`, reconstruction `e423ccc7`, additional open GOP proof `7936f05c`, non-IDR scene change `83932e1e`. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and x264 0.165.3222. The parent decoded the four-picture P control and rejected the first non-reference B picture with 1433. The open-GOP test subsequently caught the same code at a repeated parameter set before a non-IDR I slice.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_avc_b.py "$MCLI"
for t in test_avc_refs test_h264_video test_h264_high test_h264_cabac test_mp4_video; do
    time python3 -B packages/media/tests/$t.py "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

149 Annex B pictures matched FFmpeg in display order, including the 37-picture open GOP. The remux matched all 33 MP4 pictures in packet order using ffprobe positions. Truncation preserved the old file. Both entropy modes, spatial and temporal direct prediction, hierarchical short-term references, MMCO 1, implicit weights, multi-slice and IDR refresh were exercised. Five prior controls, locked resolution and 19 VM tests passed. Final cached build 6.35 s (20.86 s before comment changes), driver 3,456,520 bytes (+18,064). Comparisons 2.65 s, controls 9.08 s combined, VM 3.86 s. B pictures currently require picture order type 0 and 8×8 direct inference. Explicit B weight tables, long-term marking, other MMCO operations and interlaced playback remain open. Performance and billion-run fuzz qualification remain outstanding.

### HEVC multiple active references and bidirectional pictures

Proof `b94e6f85`, implementation and open-GOP comparison `4d522bc6`. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1, x265 4.4. The prior decoder matched the one-reference control and rejected a four-reference P sequence with code 2015. The new path resolves inline short-term sets against retained picture order counts, projects scaled spatial and temporal motion, and combines two directions at six-bit fractional precision before rounding. Only the co-located 16×16 motion samples stay in the reference pool. AVC and HEVC now share bounded display order insertion.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_hevc_lists.py "$MCLI"
for t in test_hevc_inter test_hevc_mp4 test_hevc test_avc_b; do
    time python3 -B packages/media/tests/$t.py "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

All 155 Annex B pictures matched FFmpeg byte for byte. This includes open and closed GOPs, hierarchical B pictures, weighted prediction and synchronized wavefront rows. The MP4 remux matched 24 pictures in packet order, and truncation preserved prior output. Four related control scripts, locked resolution and 19 VM tests passed. Build 19.79 s, driver 3,507,672 bytes (+51,152), new comparisons 1.82 s, controls 3.97 s combined, VM 3.41 s. SPS reference sets, long-term references, multi-slice pictures, tiles, high bit depth and custom scaling lists remain open. This is functional evidence only. D09 performance and billion-run fuzz qualification remain outstanding.

### Low sampling frequency Layer III audio

Proof `ab9084e3`, silence fixture correction `9496a853`, implementation and intensity checks `86eaa9cb`. On macOS 27.3.1 arm64 with Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and LAME 4.1. The parent matched the 44.1 kHz control, then rejected the valid 22.05 kHz input with 1140. The two prior silence fixtures now require exactly 576 samples per audio packet, all zero, with the same encoder commands as before. A truncated copy of each must fail without replacing prior PCM. No original PCM tolerance changed.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_mp3_lsf.py "$MCLI"
time PYTHONPATH=packages/media/tests python3 -B - "$MCLI" <<'PY'
from pathlib import Path
import sys,tempfile
from test_w4g_d09 import test_mp3_decoder
with tempfile.TemporaryDirectory() as tmp:
    test_mp3_decoder(sys.argv[1],Path(tmp))
PY
time slime test packages/media --offline --no-record --json
```

Each 8, 11.025, 12, 16, 22.05 and 24 kHz transient stream matched FFmpeg's exact 9,792 sample frames, with normalized RMS error below 0.00000042 and no alignment adjustment. All six invalid reservoir backpointers and a short scale partition failed without replacing PCM. Both intensity steps and all four two-bit positions matched a scalar reference using the FFmpeg position-zero signal. For position 3 FFmpeg 9.1 attenuated the left channel and filled the right. [ISO/IEC 13818-3 §2.4](https://ossrs.net/lts/zh-cn/assets/files/ISO_IEC_13818-3-MP3-1997-8bbd47f7cd4e0325f23b9473f6932fa1.pdf#page=33) reserves the maximum position for separate channels when MS is off, so this case explicitly checks that the right stays silent.

Four MPEG-1 FFmpeg and CoreAudio comparisons, both silence files, all nine negative controls, locked resolution and 19 VM tests passed. Build 22.00 s, driver 3,507,832 bytes (+160), low-rate and intensity checks 2.16 s, prior controls 2.40 s, VM 3.38 s. Output includes whole coded granules, with no gapless trim. Layers I and II remain probe-only. Fuzz and speed qualification remain open.

### AVIF locations and display transforms

Proof `d1a3eaf8`, implementation and extra invalid associations `2c30e6ff`. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, Pillow 13.0.0, FFmpeg 9.1. The prior decoder passed a contiguous colour and alpha control, then failed with the same two AV1 payloads split into three extents each. The item reader now checks the combined extent lengths against the input budget before reassembly. Contiguous items still borrow the original bytes. Probe and decode share the displayed dimensions. An inverse coordinate mapping applies the clean aperture, quarter-turn and [libavif mirror convention](https://github.com/AOMediaCodec/libavif/blob/main/include/avif/avif.h) to colour and alpha together.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_avif_items.py "$MCLI"
for t in test_avif_alpha test_av1_lossless test_av1_quantized; do
    time python3 -B packages/media/tests/$t.py "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

Out-of-file-order spans reconstructed the original RGBA bytes. Twelve rotation and mirror combinations matched independently rearranged pixel rows after a 19×12 clean aperture. Premultiplied colours matched scalar unpremultiplication. Seven malformed span, link or property cases preserved the prior output. Three earlier alpha, 24 lossless and 52 quantized cases passed with locked resolution and 19 VM tests. Build 21.61 s, driver 3,524,680 bytes (+16,848), new tests 0.23 s, earlier controls 7.89 s, VM 3.44 s. Fractional pixel boundaries, derived image grids and higher bit depth remain open. This work does not qualify D09 throughput or fuzz targets.

## AV1 Wiener, self-guided and switchable restoration

Proof 63d454f3, implementation b68ec6b2. On macOS 27.3.1 arm64 with Slime 0.0.10, Python 3.15.3, Pillow 13.0.0 and FFmpeg 9.1, the unfiltered control matched 116,886 bytes before this change. The Wiener frame failed with unsupported feature 1731. The reader now adapts the three CDFs, resets coefficient references per tile and locates units on the frame grid. The two filters use immutable CDEF pixels in each stripe and deblocked borders across stripes per [AV1 §7.17](https://aomediacodec.github.io/av1-spec/#loop-restoration-process).

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_av1_restoration.py "$MCLI"
for t in test_av1_quantized test_av1_temporal test_avif_items; do
    time python3 -B packages/media/tests/$t.py "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

Eight pictures matched libdav1d byte for byte, including partial stripes, chroma, a switchable frame and four tiles. The corresponding AVIF items decoded and all truncated OBU controls preserved prior output. Locked resolution, 52 earlier quantized images, four temporal streams, item metadata cases and 19 VM tests passed. Build 24.80 s, driver 3,526,136 bytes (+1,456), new checks 3.92 s, earlier controls 7.51 s, VM 3.49 s. This covers 8-bit planes. Higher bit depths, super-resolution, film grain, compound prediction and D09 fuzz and speed qualification remain open.

## AVIF derived image grids

Proof 7267f1a2, implementation e39ecde5. On macOS 27.3.1 arm64 with Slime 0.0.10, Python 3.15.3, Pillow 13.0.0 and FFmpeg 9.1, all four individual AV1 items decoded and libavif opened the derived image. Before this change the Slime decoder treated the descriptor as an OBU and failed with unsupported feature 1725. The reader now indexes item IDs, validates each dimg association and its extents under a shared byte budget, and composes planes in reference order a cell at a time. It checks [AVIF grid item restrictions](https://aomediacodec.github.io/av1-avif/#grid-derived-image-item) and [libavif grid dimensions](https://github.com/AOMediaCodec/libavif/blob/main/src/avif.c) before placing pixels.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_avif_grid.py "$MCLI"
for t in test_avif_items test_avif_alpha test_av1_restoration; do
    time python3 -B packages/media/tests/$t.py "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

Three 112×104 clipped grids matched the exact independently arranged cell pixels, including 4:2:0, 4:4:4, both field lengths, reversed ID order and a second grid for transparency. Both 4:4:4 outputs agreed with libavif within one code value. All 24 malformed reference, declaration and geometry cases preserved prior output. Locked resolution, prior item, alpha and restoration checks and 19 VM tests passed. Build 21.51 s, driver 3,560,760 bytes (+34,624), new checks 0.71 s, prior controls 4.46 s, VM 3.55 s. Grid cells must be coded AV1 items. Other derivation chains, gain maps, high bit depth and D09 fuzz and speed qualification remain open.

## AV1 alternate references, compound and affine prediction

Proof aaf9e84d, reference and compound implementation 7cde65d6, local warp proof 92446f9c, affine implementation ead7401c. On macOS 27.3.1 arm64 with Slime 0.0.10, Python 3.15.3 and FFmpeg 9.1, the one-picture control passed before implementation and both 17-picture streams stopped at hidden reference headers with code 1744. These passed after compound prediction. The nine-picture case still reached unsupported motion mode 2035. The decoder now estimates and resamples local affine motion per [AV1 §7.10 and §7.11](https://aomediacodec.github.io/av1-spec/). Reference slots keep coded-order indices until an in-place display permutation. Only an explicit repeated display copies a picture and that copy consumes both frame and byte budgets.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_av1_altref.py "$MCLI"
for t in test_av1_video test_av1_inter test_av1_temporal test_av1_containers; do
    time python3 -B packages/media/tests/$t.py "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

All 78 displayed pictures across six default random-access SVT-AV1 preset 11 encodes matched libdav1d in both raw OBU and IVF. The five multi-frame cases also repeated the last valid display exactly. All six invalid attempts to display a non-showable key frame preserved previous output. Prior AV1 picture, inter, temporal and container controls passed, including malformed input. Locked resolution and 19 VM tests passed. Build 23.12 s, driver 3,645,976 bytes (+85,216), new proof 12.31 s, earlier controls 4.16 s, VM 3.69 s. Future-reference temporal projection, masked and distance-weighted compounds, OBMC, inter-intra blending, global motion and multiple tiles on predicted pictures remain open along with D09 speed and fuzz qualification.

## AV1 bidirectional temporal motion fields

Proof 651c49dc, independent expectation correction d6008cbc, implementation 99e75765. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1. A single SVT-AV1 preset 10 key frame matched before implementation. A 17-picture sequence stopped at unsupported feature 2025. The decoder now selects the qualifying stored motion list, projects up to two future sources in [AV1 §7.9](https://aomediacodec.github.io/av1-spec/) order and derives both compound vectors at signed frame distances.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_av1_bidirectional.py "$MCLI"
time python3 -B packages/media/tests/test_av1_temporal.py "$MCLI"
time python3 -B packages/media/tests/test_av1_video.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 69 displayed pictures from five preset 10 clips matched libdav1d through IVF and raw OBU. Four previous low-delay streams matched. The earlier video test expected rejection of a valid three-picture inter sequence. Its original encoding now matches all 55,296 libdav1d bytes, with added truncated and missing-reference negatives preserving the prior file. Prior malformed tile controls remain. The locked check and 20 VM tests passed, including a signed vector calculation independent of libdav1d. Native build 22.50 s, 3,629,464 bytes (16,512 smaller), final test-only rebuild 3.84 s reusing all eight LLVM units. New proof 9.18 s, prior controls 2.44 s, VM 3.44 s. Masked and weighted prediction, advanced motion tools, high bit depth and D09 qualification remain open.

## AV1 mixed spatial and temporal prediction

Proof b39524e4, implementation 7b094196. On macOS 27.3.1 arm64 with Slime 0.0.10, Python 3.15.3 and FFmpeg 9.1, the preset 10 control passed and the preset 8 scroll failed at code 2032. The inter-intra path decodes the blend syntax, builds spatial predictions from reconstructed edges and weights those pixels against fractional inter predictors. Wedge weights are derived directly from [AV1 §7.11.3.11–14](https://aomediacodec.github.io/av1-spec/) master profiles.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_av1_blend.py "$MCLI"
time python3 -B packages/media/tests/test_av1_temporal.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 68 pictures from four encodes matched libdav1d. Each truncated input failed without changing output. The scrolling chart exercised all four smooth blend modes. The VM compares all 16 sign-zero 16×8 wedge masks with dav1d 1.5.5 for luma and 4:2:0 chroma using the sum of each mask value times its one-based row-major position. This checks wedge weights independently of the smooth-blend streams. Four earlier temporal clips, locked resolution and 21 VM tests passed. Build 20.48 s, driver 3,646,472 bytes (+17,008), last incremental build 3.92 s, new proof 4.26 s, earlier clips 0.75 s, VM 3.74 s. Wedge-coded video comparison, other two-reference blend types, overlapped motion, high bit depth and D09 qualification remain open.

## Multistream Ogg Opus

Proof d19ff2cf, implementation ef51b57b. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1 and libopus. Stereo passed before this change. A 5.1 packet failed with invalid single-stream frame size 1019. The new reader handles [RFC 6716 Appendix B](https://www.rfc-editor.org/rfc/rfc6716#appendix-B) length fields, enforces equal packet duration, keeps independent elementary decoder histories and applies [RFC 7845 §5.1.1](https://www.rfc-editor.org/rfc/rfc7845#section-5.1.1) channel mappings under both decoded and output channel limits.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
for t in test_opus_surround test_opus_framing test_opus_celt test_opus_switches; do
    time python3 -B packages/media/tests/$t.py "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

Stereo, 3.0, quad, 5.1 and 7.1 returned the exact 4,800 frames per channel with minimum channel SNR 98.05 dB against libopus multistream at 48 kHz. Verified explicit duplicate and silent outputs, padded self-delimited streams, four invalid headers and three malformed elementary packets with valid Ogg checksums. The malformed inputs preserved prior PCM. Previous framing, CELT, Hybrid and mode transitions, locked resolution and 21 VM tests passed. Build 41.07 s, test driver 4,026,824 bytes (+380,352, a size optimization opportunity), new proof 0.71 s, prior controls 1.80 s, VM 3.70 s. Chained streams, ambisonics, concealment, hardware testing and D09 fuzz and speed qualification remain open.

## Fragmented MP4 playback

Proof 07b785c1, implementation 70764a0a. macOS 27.3.1 arm64, Slime 0.0.10, FFmpeg 9.1, Python 3.15.3. The indexed control passed before the change and identical video packaged with fragments stopped at code 1920.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
for t in test_mp4_fragments test_mp4_video test_hevc_mp4 test_av1_containers; do
    time python3 -B packages/media/tests/$t.py "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

Four audio-first AVC layouts, two video-only layouts and the indexed original each produced the same 12 pictures as FFmpeg. Covered initial indexed samples, explicit and inherited bases, empty initialization, separate track fragments, negative data offsets, multiple runs and sample sizes inherited from track and fragment defaults. Four HEVC and four AV1 pictures matched FFmpeg and libdav1d exactly. Fourteen damaged inputs failed without replacing prior output. Indexed controls, locked resolution and 21 VM tests passed. Build 50.47 s, test driver 4,027,896 bytes (+1,072), fragment proof 0.88 s, previous comparisons 1.52 s, VM 3.55 s. External initialization, encrypted fragments, presentation timestamps, edit lists, hardware verification and D09 fuzz and speed qualification remain open.

## Horizontal Arabic-script shaping

Proof 4e6253eb, implementation e3e506b4. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, HarfBuzz 15.2.0. The previous shaper matched the Latin control but produced four isolated glyphs in source order for “سلام” in Arial. HarfBuzz returned three glyphs with a lam-alef ligature. ICU 78.3 supplied Unicode 17 joining classes during development. The shipped implementation uses the Slime interval table and needs no ICU runtime.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
FONT_DIR=/System/Library/Fonts/Supplemental
time python3 -B packages/media/tests/test_arabic_layout.py "$MCLI" "$FONT_DIR/Arial.ttf" "$FONT_DIR/Tahoma.ttf" "$FONT_DIR/Times New Roman.ttf" "$FONT_DIR/Courier New.ttf"
time python3 -B packages/media/tests/test_font_pairs.py "$MCLI"
time python3 -B packages/media/tests/test_font_shaping.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 68 Arabic-script cases and four Latin controls matched glyph IDs, advances, UTF-8 clusters and both offsets. Includes Persian, transparent marks, join controls, component attachments inside ligatures and stacked marks. Invalid active mark coverage offsets failed on every face. The four-scalar ligature run failed at 127 bytes and passed at 128. Previous pair and substitution controls, locked resolution and 21 VM tests passed. Build 46.18 s, driver 4,044,904 bytes (+17,008), new proof 1.25 s, controls 0.25 s, VM 3.51 s. Inputs are single script runs. Full bidirectional itemization, normalization, contextual lookup types, hardware coverage and D09 fuzz and speed qualification remain open.

## WebM Opus soundtracks

Proof 3ba0d351, implementation e2e98585. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3 and FFmpeg 9.1. The original Ogg control passed against libopus but the same packets in WebM had no decode API or driver command.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
for t in test_webm_opus test_vp9_webm test_av1_containers test_opus_surround test_opus_switches test_opus_silk; do
    time python3 -B packages/media/tests/$t.py "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

Both audio-only and interleaved stereo decoded 4,800 frames at 109.36 dB SNR against libopus multistream. The interleaved 5.1 case reached 134.00 dB. Xiph and signed EBML laces reached 109.36 dB. Repeated fixed-lace packets produced a reference peak of 1.3767. The raw score was 32.19 dB, with maximum absolute error 0.000031 against the reference clamped to the PCM output range. Fixed-lace PCM matched Ogg byte for byte. Ten malformed or unsupported inputs preserved prior output. Previous WebM, AV1, surround, mode transition and SILK controls, locked resolution and 21 VM tests passed. Build 50.57 s, driver 4,128,056 bytes (+83,152 for size follow-up), new proof 0.57 s, previous comparisons 3.05 s, VM 3.63 s. Negative or midstream discard padding, timestamp discontinuities, encrypted tracks, hardware coverage and D09 fuzz and speed qualification remain open.

## AVI picture playback

Proof 8bde65f0, fixture correction 654e0ea5, implementation 761d8d26. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, Pillow 13.0.0 and FFmpeg 9.1. The original decoder handled a standalone JPEG but provided no AVI playback command. The first stream tag in the generated file was inside a JUNK payload. FFmpeg confirmed that mutating it preserved every picture. The corrected fixture keeps this control and separately corrupts the first actual frame size in movi.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_avi_playback.py "$MCLI"
time PYTHONPATH=packages/media/tests python3 -B - "$MCLI" <<'PY'
from pathlib import Path
import tempfile,sys
from differential import test_jpeg
from closure_d09_tests import test_progressive_jpeg
with tempfile.TemporaryDirectory() as tmp:
    test_jpeg(sys.argv[1],Path(tmp))
    test_progressive_jpeg(sys.argv[1],Path(tmp))
PY
time slime test packages/media --offline --no-record --json
```

Five frames each across twelve variants. Motion JPEG mean absolute error 0.0241 against FFmpeg, including omitted Annex K Huffman tables. BGR24 and BGRX32 both matched byte for byte. Includes audio-first tracks, padded rows, both image orientations, odd chunk sizes, record lists and AVIX continuations. All 21 damaged inputs or inadequate limits preserved prior output. The existing JPEG controls, 21 VM tests and locked resolution passed. Build 46.54 s, driver 4,162,024 bytes (+33,968), AVI 0.59 s, JPEG 0.90 s and VM 3.45 s. Interlaced paired fields, palette formats, dropped-frame synthesis, other AVI codecs, hardware testing and D09 fuzz and throughput qualification remain open.

## Gapless Layer III playback

Proof 135bcce0, implementation 385e1131. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, LAME 4.1, FFmpeg 9.1. The raw control returned 10,368 samples per channel from an 8,429-frame input and there was no gapless API. The raw decoder still preserves complete granules. Both entry points budget all coded samples before allocation.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_mp3_gapless.py "$MCLI"
time python3 -B packages/media/tests/test_mp3_lsf.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

Every LAME and Lavc test returned exactly 8,429 frames at the requested rate. Worst normalized RMS error 0.000000507 against FFmpeg mp3float. Includes VBR, CBR, mono, stereo, CRC protection, MPEG-1, MPEG-2 and MPEG-2.5. Fifteen broken extensions preserved previous output. The untagged recording retained the exact raw result. Prior low-rate cases, locked resolution and 21 VM tests passed. Build 43.54 s, driver 4,162,376 bytes (+352), proof 0.64 s, low-rate controls 0.67 s, VM 3.49 s. Metadata outside recognized Xing/Info extensions, decoder flushing for insufficient trailing padding, hardware verification and D09 fuzz and throughput qualification remain open.

## Animated PNG

Proof e14ce597, implementation 9e39c505. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, Pillow 13.0.0, FFmpeg 9.1. Before implementation the static fallback decoded exactly, but the driver returned unknown command for playback.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_apng_frames.py "$MCLI"
time PYTHONPATH=packages/media/tests python3 -B - "$MCLI" <<'PY'
from pathlib import Path
import tempfile,sys
from differential import test_png
with tempfile.TemporaryDirectory() as tmp:
    test_png(sys.argv[1],Path(tmp))
PY
time slime test packages/media --offline --no-record --json
```

Each four-frame RGBA sequence with included and separate fallback matched FFmpeg to within one code value. Fractional delays, play count and selected restored pixels matched exactly. The indexed animation matched Pillow byte for byte. Twelve damaged streams and two insufficient budgets preserved previous output. The existing PNG controls, locked resolution and 21 VM tests passed. Native build 43.79 s, driver 4,162,680 bytes (+304), animation 0.33 s, PNG 0.35 s and VM 3.48 s. The decoder returns straight RGBA8 and retains all canvases within the output cap. APNG encoding, high-depth output, hardware testing and D09 fuzz and throughput qualification remain open.

## WebP playback bounds and metadata

Proof ca3d47e2, implementation 050b3bf6. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, Pillow 13.0.0. Before this change the command returned 3,456 bytes even with a requested limit of 3,455. The driver lacked budget arguments and the decoder checked each canvas independently.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_webp_playback.py "$MCLI"
time PYTHONPATH=packages/media/tests python3 -B - "$MCLI" <<'PY'
from pathlib import Path
import tempfile,sys
from test_d09_codecs_gpu import test_webp_animation
from test_w2d_d09 import test_vp8_anmf_animation, test_vp8_alph_compositing
with tempfile.TemporaryDirectory() as tmp:
    test_webp_animation(sys.argv[1],Path(tmp))
    test_vp8_anmf_animation(sys.argv[1],Path(tmp))
    test_vp8_alph_compositing(sys.argv[1],Path(tmp))
PY
time slime test packages/media --offline --no-record --json
```

All three frames matched byte for byte. Durations including 70,119 ms, loop count 769 and background ARGB matched exactly. First-frame decoding succeeded under a one-canvas cap. Playback rejected insufficient output, frame and aggregate chunk budgets and seven malformed containers without changing the preceding output. Prior VP8L, VP8, ANMF, ALPH and disposal controls passed. Locked resolution and 21 VM tests passed. Native build 44.79 s, driver 4,162,744 bytes (+64), playback 0.27 s, controls 0.38 s and VM 3.64 s. First-frame decoding still validates later frames. Hardware verification and D09 fuzz and throughput qualification remain open.

## Chained Ogg Opus recordings

Proof 6bd4ef7b, iterator-count correction 74c547b4 and implementation 8a449bd3. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, FFmpeg 9.1. Individual links met the libopus threshold before implementation, but a second stereo link failed with UnsupportedFeature 1042. Once the join worked, the proof needed to count an iterator. Independent Ogg lace counts confirmed 8 and 23 packets.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_opus_chains.py "$MCLI"
time PYTHONPATH=packages/media/tests python3 -B - "$MCLI" <<'PY'
from pathlib import Path
import tempfile,sys
from closure_d09_tests import test_opus_interleaved
with tempfile.TemporaryDirectory() as tmp:
    test_opus_interleaved(sys.argv[1],Path(tmp))
PY
time python3 -B packages/media/tests/test_opus_surround.py "$MCLI"
time python3 -B packages/media/tests/test_opus_framing.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

The two stereo recordings joined to exactly 9,600 frames, including with a multiplexed stream. The separate-link API retained all three recordings across the channel change. Each link exceeded 30 dB SNR against libopus and chained output matched the separately decoded links byte for byte. Five damaged chains and three cumulative budget failures preserved prior output. The exact coded-sample cap passed. Prior serial filtering, surround, packet framing and 21 VM cases passed with locked resolution. Native build 41.65 s, driver 4,180,008 bytes (+17,264), proof 0.66 s, serial 0.09 s, surround 0.54 s, framing 0.63 s, VM 3.68 s. The probe continues to report the first logical Opus stream. A single PCM cannot express a rate or channel-count change. Packet loss and DTX concealment, hardware verification and D09 throughput and fuzz qualification remain open.

## Animated AVIF

Proof dbb033d1, implementation c48db47c. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, Pillow 13.0.0, FFmpeg 9.1, SVT-AV1 4.3.0. Previously the primary item worked but the driver lacked a sequence operation. Feeding lossless sequence samples into the video decoder also hit error 2027 when an inter frame inherited entropy state with a different layout. Non-still frames now use consistent probability offsets.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_avif_playback.py "$MCLI"
time python3 -B packages/media/tests/test_avif_alpha.py "$MCLI"
time python3 -B packages/media/tests/test_mp4_fragments.py "$MCLI"
time python3 -B packages/media/tests/test_av1_inter.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

Three six-frame lossy clips matched the FFmpeg reference planes converted to RGBA within one code value. Play counts 0, 1 and 3 and all delays were exact. Four-frame RGB and RGBA lossless recordings at 20, 100, 40 and 80 ms matched Pillow within one RGB step with exact alpha. Eight damaged files and two low limits preserved the prior output. The primary still, alpha, MP4 fragment and AV1 inter controls, locked resolution and 21 VM cases passed. Native build 48.41 s, driver 4,163,928 bytes (−16,080), sequence proof 1.13 s, controls 0.26, 1.16 and 1.35 s, VM 3.50 s. Supports indexed picture tracks with one synchronized auxiliary alpha track. Arbitrary edits, composition offsets, fragmented sequences, unsupported AV1 profiles, hardware verification and D09 throughput and fuzz qualification remain open.

## Hebrew script runs and combining marks

Proof c86436a7, implementation 77bfd8d2. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3 and HarfBuzz 15.2.0. The baseline matched the plain control but emitted two glyphs and two clusters for a decomposed acute accent where Arial and HarfBuzz produce one. The first revision exposed an odd negative kerning difference on Cyrillic in Times New Roman. The new layout API splits that adjustment between cells and shifts the second origin. The existing advance-only API retains the original first-glyph convention.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
FONT_DIR=/System/Library/Fonts/Supplemental
time python3 -B packages/media/tests/test_script_marks.py "$MCLI" "$FONT_DIR/Arial.ttf" "$FONT_DIR/Tahoma.ttf" "$FONT_DIR/Times New Roman.ttf" "$FONT_DIR/Courier New.ttf"
time PYTHONPATH=packages/media/tests python3 -B - "$MCLI" <<'PY'
from pathlib import Path
import tempfile,sys
from differential import test_opentype
with tempfile.TemporaryDirectory() as tmp:
    test_opentype(sys.argv[1],Path(tmp))
PY
time python3 -B packages/media/tests/test_arabic_layout.py "$MCLI" "$FONT_DIR/Arial.ttf" "$FONT_DIR/Tahoma.ttf" "$FONT_DIR/Times New Roman.ttf" "$FONT_DIR/Courier New.ttf"
time python3 -B packages/media/tests/test_font_shaping.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 80 additional runs matched HarfBuzz glyph IDs, advances, byte clusters and offsets exactly. The output limit applies before composing or merging marks. Latin, Arabic, malformed font, legacy kerning, locked resolution and 21 VM controls passed. The local Unicode 17 text library supplies combining classes and canonical pairs with no grants. Native build 48.67 s, driver 4,181,672 bytes (+17,744), new comparisons 2.39 s, legacy 0.09 s, Arabic 1.25 s, Latin 0.21 s and VM 3.76 s. Full normalization, mixed-direction itemization, contextual GSUB/GPOS lookups, hardware and D09 throughput and fuzz qualification remain open.

### Hebrew mark ordering and contextual GPOS repair

Proof 0e278546, implementation e16303d3, returned review case 687c3e1f. The original layout put both qamats and meteg at x=365 on Arial dalet. The single vowel control passed. Format 3 chained lookups now read the font's context coverages and referenced operations. The two marks land at 570 and 100 in either input order. The script order also puts sheva after qamats. Single value and anchor operations check coordinates, offsets and record indices. Nested recursive positioning, contextual formats 1 and 2, and lookup filtering sets remain outside this implementation.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
FONT_DIR=/System/Library/Fonts/Supplemental
git show 687c3e1f:packages/media/tests/test_review_hebrew_marks.py > "$OUT/review.py"
time python3 -B "$OUT/review.py" "$MCLI" "$FONT_DIR/Arial.ttf"
time python3 -B packages/media/tests/test_hebrew_context.py "$MCLI" "$FONT_DIR/Arial.ttf"
for t in test_script_marks test_arabic_layout; do
    time python3 -B packages/media/tests/$t.py "$MCLI" "$FONT_DIR/Arial.ttf" "$FONT_DIR/Tahoma.ttf" "$FONT_DIR/Times New Roman.ttf" "$FONT_DIR/Courier New.ttf"
done
time python3 -B packages/media/tests/test_font_shaping.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

Same machine and versions as above. The unmodified reviewer case passed all 14 inputs in 0.35 s. All 40 new mark order comparisons matched HarfBuzz and corrupt lookup references were rejected in 0.71 s. Four-font controls passed in 1.24 and 1.29 s, Latin in 0.32 s, all 21 VM cases in 3.98 s. Incremental native build 13.10 s, driver 4,182,008 bytes (+336). Speed, hardware and fuzz qualification remain open.

### AV1 compound blending and inherited loop-filter adjustments

Proof 5de0fdb9 and dea53a3e, implementations 5018e106 and b1a78a5a. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, Pillow 13.0.0 and FFmpeg 9.1. The previous decoder passed the intra control then rejected reference filter deltas (2024). After filter support, libaom speed 6 reached unsupported masked compound prediction (2036). Slower libaom modes then exposed a distinct motion-stack issue at speed 2 (1732). AV1 §7.10.2.13 requires completing both lists of a neighboring block before checking whether there are already two candidates.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_av1_compound.py "$MCLI"
time python3 -B packages/media/tests/test_av1_bidirectional.py "$MCLI"
time python3 -B packages/media/tests/test_av1_blend.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 102 libaom pictures at 176×120 across speeds 8, 6, 4, 2, 1 and 0 matched libdav1d byte for byte, plus the SVT intra control (12.45 s). The speed 0 stream enables both masked and distance-weighted compound syntax. Difference masks reuse a single luma buffer of at most 16,384 bytes. Prior bidirectional and inter-intra blend cases passed in 10.73 and 4.40 s, and all 22 VM tests in 3.83 s. Native build 47.75 s, driver 4,215,448 bytes (+33,440 over 4973195c). Overlapped and global motion, segmentation, high bit depth, film grain, throughput and billion-input qualification remain open.

### AV1 overlap and frame-wide motion

Proof 94feb8b4 and 7be0a96a, implementations 2dc95cfa and d267a9c5. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, Pillow 13.0.0 and FFmpeg 9.1. The previous decoder passed the speed 4 overlap control but stopped at 2035 on speed 1, then rejected a rotation at 2026 while passing the unrotated sequence. The new overlap passes use the adjacent reference and filter, with upper edge first. Global transforms are predicted from the primary reference slot. Warped predictors retain intermediate precision through compound blending.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_av1_obmc.py "$MCLI"
time python3 -B packages/media/tests/test_av1_global.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

The new comparisons matched libdav1d for 51 pictures at three speeds with overlap enabled (10.23 s) and 48 pictures with positive and negative camera rotations, an unrotated control and an encoder-default stream (7.94 s). All three truncated containers failed. The 23 VM tests include hand-coded signed translation and six-parameter affine inheritance. Earlier compound and inter-intra comparisons passed during implementation. Native build 47.22 s, driver 4,249,512 bytes (+34,064 over 3bbc94af), VM 4.14 s. General affine and translation-only encoder conformance, segmentation, high bit depth, film grain, hardware, fuzz and throughput qualification remain open.

### MP4 video presentation timelines

Proof eda09df5 and implementation 7afd596c. macOS 27.3.1 arm64, Python 3.15.3, FFmpeg and FFprobe 9.1, Slime 0.0.10 with the LLVM storage-width fix 0a04814a. Rebuild Slime with that fix for native packed byte swaps. At 17d25bee the untimed H.264 control worked, but timed playback was absent. Direct SVT-AV1 files also hit 1767 because the container's initial sequence header preceded encoder tool selection. The decoder now parses both initial headers, accepts only prediction and loop-filter tool differences and uses the in-band header. Later repeats must match exactly.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_mp4_timeline.py "$MCLI"
for t in test_mp4_video test_mp4_fragments test_av1_containers test_avif_playback
do
  time python3 -B "packages/media/tests/$t.py" "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

The 80 pictures matched FFmpeg byte for byte, including signed composition offsets, fragmented AVC, hierarchical HEVC and SVT-AV1. All 80 sample indices, decode ticks, presentation ticks and durations matched the FFprobe media clock after normalizing its DTS origin. Six malformed timing tables or bases and two incompatible AV1 configurations failed without writing output. The new comparison took 1.27 s, retained controls 2.70 s and 24 VM tests 4.17 s. Native build 50.97 s, driver 4,300,680 bytes (+51,168 over 17d25bee, 1.20% on this test driver, pending size qualification against the guarded baseline). Sorting moves timestamps first, then reorders decoded frames in place. Output accounting includes 32 bytes per sample. Movie edits, discontinuity repair, independent hardware, throughput and fuzz qualification remain open.

### HEVC short-term reference sets

Proof 8359aa34, implementation a1eb3e5b on macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3 and FFmpeg 9.1. The previous reader decoded the original x265 control exactly but failed the first indexed sequence with 1947. The test independently transforms the headers of low-delay and B-picture streams while retaining the compressed picture data. FFmpeg must reproduce the original pictures before comparing Slime output.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_hevc_sets.py "$MCLI"
time python3 -B packages/media/tests/test_hevc_lists.py "$MCLI"
time python3 -B packages/media/tests/test_hevc_mp4.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 121 pictures matched, including explicit and predicted slice sets, predictions of both signs in the sequence header, omitted predictors and replacement of 20 stored sets with one and then none. The three malformed count, index and backwards-distance cases kept prior output intact. Limits are 64 stored sets and 15 deltas per set. Parameter state holds one bounded vector shared by slices. Native build 43.28 s, driver 4,301,304 bytes (+624 over 7d03eadd), new comparison 1.31 s, retained list and MP4 comparisons 1.76 s and 0.58 s, 24 VM cases 3.67 s. HEVC long-term pictures, multiple slices, tiles, scaling matrices, high bit depth, hardware, fuzz and throughput qualification remain open.

### AVC High profile scaling matrices

Proof ef25ab73, oracle correction df378ea5 and implementation 54a5e689. macOS 27.3.1 arm64, Python 3.15.3, FFmpeg 9.1, Slime 0.0.10. The previous implementation passed flat weights and failed x264's default non-flat matrices at 2005. FFmpeg's raw H.264 mux timing duplicated each picture in one comparison. Passthrough decoding independently produced 403,326 bytes and SHA-256 7a6ccde6c99c4af353727cfa7f6a2edc9a428f9b6950880b9907a7106bbd0453 for both the original and relocated matrices. The comparison retains exact byte equality.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_avc_matrices.py "$MCLI"
for t in test_h264_high test_h264_video test_h264_cabac test_mp4_timeline
do
  time python3 -B "packages/media/tests/$t.py" "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

110 frames matched FFmpeg. Cases include B pictures, 4×4 only, mixed 4×4 and 8×8, CAVLC, CABAC, sequence inheritance, explicit defaults, picture overrides, chroma and MP4. A delta of +128 and truncated data both failed without replacing prior output. Matrix storage is 224 fixed weight bytes per active parameter set. Native build 44.87 s, driver 4,318,184 bytes (+16,880 over aa701f92). New cases 0.80 s, retained comparisons 2.88 s, 24 VM tests 3.64 s. Transform bypass, long-term references, high bit depth, hardware, fuzz and throughput qualification remain open.

### AV1 per-segment quantization and loop filtering

Proof 488528ec and implementation 90c6c079. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, Pillow 13.0.0 and FFmpeg 9.1. The previous decoder matched the control stream with adaptive quantization off and stopped at 1712 as soon as libaom enabled variance-based segmentation. The implementation decodes spatial maps and predicted IDs, inherits maps and feature data independently, and applies signed per-segment quantization and loop-filter changes.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_av1_segments.py "$MCLI"
time python3 -B packages/media/tests/test_av1_video.py "$MCLI"
time python3 -B packages/media/tests/test_av1_bidirectional.py "$MCLI"
time python3 -B packages/media/tests/test_av1_lossless.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

37 displayed pictures matched libdav1d exactly in 2.18 s. Three quantized streams at different qualities and speeds carry signed deltas and reuse saved maps. An independent rewrite changes four filter channels on every segment in one keyframe and produces different pixels that also match libdav1d. All four truncations failed without replacing output. Prior tiled, bidirectional and lossless comparisons passed in 1.43 s, 9.08 s and 2.06 s. The 25 VM tests include every legal predictor and alphabet size (3.83 s). Native build 50.60 s, driver 4,351,576 bytes (+33,392 over 714d85d4). Segment state uses one byte per padded 4×4 cell for the tile and each saved map, with at most eight reference slots. Temporal ID updates and mixed lossless blocks still need independent streams. Forced references, segment skip and global-motion flags, high bit depth, hardware, fuzz and throughput qualification remain open.

### Live WebM cluster boundaries

Proof b2cd8d61 and implementation d3bcc1db. macOS 27.3.1 arm64, Slime 0.0.10, Python 3.15.3, libvpx, libopus and FFmpeg 9.1. A nonseekable recording with 13 finite clusters passed on the previous reader. Changing the same clusters to stream until the next sibling returned 1268. Probe and decode now scan complete child headers up to the configured chunk limit, without searching compressed payload bytes for a marker.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_webm_live.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_webm.py "$MCLI"
time python3 -B packages/media/tests/test_webm_opus.py "$MCLI"
time python3 -B packages/media/tests/test_av1_containers.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All-open and mixed recordings matched the finite control for 14 VP9 frames and 48,000 Opus samples. Probe reported all 13 clusters despite a sibling Tags element and embedded Cluster and Segment IDs inside Void. Three invalid streams failed on both audio and video without overwriting the prior output. All eight unknown-length widths were exercised (1.04 s). VP9, Opus and AV1 controls passed in 0.58, 0.64 and 0.65 s. 26 VM tests passed including exact chunk budget boundaries in 3.89 s. Native build 45.73 s, driver 4,351,704 bytes (+128 over 5afbba3c). The input must be available as a complete byte slice. This does not add incremental network I/O, video lacing, encrypted tracks or resolution changes.

## Replayable decoder mutation tests

Proof d9d95c5e and implementation a7207d52. macOS 27.3.1 arm64,
Slime 0.0.10 with the packed-byte swap repair, Python 3.15.3,
Pillow 13.0.0 and FFmpeg 9.1. On 1275af5e the 24 short-input control
cases passed, then the CLI rejected the new command. Several short-input
paths exercise only probes. The new mode validates a full seed with the
selected decoder, mutates a reusable input buffer and exercises the same
decoder again for each mutation.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_decoder_fuzz.py "$MCLI" > "$OUT/counts.log"
awk -F'[ =]' '/DECODE_OK/ {ok+=$9; rejected+=$11; ++n} END {print n,ok,rejected}' "$OUT/counts.log"
```

All 27 valid seeds passed. At seed 739 the measured run decoded 96 and
rejected 228 mutations without a trap. Counts can vary with generated
container metadata. Each test checked its input file was unchanged.
Replaying the same PNG produced identical counts. Five invalid controls
failed without reporting success. Build 47.84 s, native test driver
4,368,728 bytes (+17,024 over 1275af5e). The first proof took 3.70 s,
the counted rerun 1.07 s. This covers 12 mutations per selector and
does not establish the billion-case target or physical GPU execution.

## HEVC transform scaling

Proof 40cc4651, implementation 7b01a1e2. macOS 27.3.1 arm64,
Slime 0.0.10 with the packed-byte swap repair, Python 3.15.3,
libx265 and FFmpeg 9.1. On 34d7056c all nine flat control pictures
matched, then the sequence with default scaling failed with code 1946.
The decoder now retains up to 20 compact grids of 65 bytes each per
parameter set. It validates prediction distances, DC and delta ranges,
uses separate luma and chroma entries, and widens weighted products to
64 bits before rounding and clipping.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_hevc_matrices.py "$MCLI"
time python3 -B packages/media/tests/test_hevc.py "$MCLI"
time python3 -B packages/media/tests/test_hevc_lists.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

67 Annex B pictures and a 9-picture MP4 matched FFmpeg byte for byte.
Custom sequence and picture grids produced distinct images. The combined
file matched the picture override. Explicit defaults reproduced the
implicit defaults. Four malformed matrices failed without replacing the
output (1.08 s total). Intra and reference-list controls passed in 0.99 s
and 1.94 s, 26 VM tests in 3.65 s. Native build 50.56 s. Test driver
4,435,432 bytes (+66,704 or 1.53% over 34d7056c). This exceeds 1% in
the test executable. Guarded program size and speed qualification remain
open. HEVC still requires one independent slice and 8-bit 4:2:0.

## HEVC independent row slices

Proofs 2ad9381b and 005a045a, implementation 589c20f3. macOS 27.3.1
arm64, Slime 0.0.10 with the packed-byte swap repair, Python 3.15.3,
libx265 and FFmpeg 9.1. On cc3513eb the one-slice control passed but
the first two-slice clip failed with 1976. Each slice now checks its
address against the rows already decoded. Spatial prediction, QP,
offset merging, CABAC and wavefront entries respect those boundaries.
The decoder retains one frame across slices and applies both loop
filters after checking full row coverage, before retaining references.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_hevc_slices.py "$MCLI"
time python3 -B packages/media/tests/test_hevc_matrices.py "$MCLI"
time python3 -B packages/media/tests/test_hevc_lists.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

58 Annex B pictures plus an 8-picture MP4 matched FFmpeg. Includes
one to five slices, uneven row counts, 32 and 64 pixel coding tree
units, an explicit change in cross-slice filtering and streams without
wavefront entries. All four incomplete or repeated slice sequences
failed without changing output (1.53 s total). Matrix and temporal
controls passed in 0.99 s and 1.91 s. 26 VM tests passed in 3.83 s.
Native build 50.17 s, driver 4,402,504 bytes (-32,928 from cc3513eb).
Dependent slices, mid-row breaks and tiles remain unsupported.

## Explicit H.264 biprediction weights

Proof e32c0548, implementation 952a5280. macOS 27.3.1 arm64, Slime
0.0.10 with the packed-byte swap repair, Python 3.15.3, x264 and FFmpeg
9.1. On b1288fc0 seven ordinary pictures matched. The same B slices with
explicit identity tables failed with 1420. Both reference lists now
share luma and chroma denominators. A bidirectional block stores its
first prediction unweighted, then combines both samples and rounds once
before applying the mean of the signed offsets.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_avc_bweights.py "$MCLI"
time python3 -B packages/media/tests/test_avc_b.py "$MCLI"
time python3 -B packages/media/tests/test_avc_refs.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 70 pictures matched FFmpeg exactly, including both entropy modes
with two slices, identity weights and differing signed weights on either
or both lists. Each nonidentity output differed from the control. All
four invalid cases preserved output (0.98 s total). Prior B-picture
and reference controls passed in 0.90 s and 1.34 s, 26 VM tests in 3.63 s.
Native build 48.20 s, driver 4,402,648 bytes (+144 over b1288fc0).
Long-term references, other order types and 4×4 direct inference
remain open for B pictures.

## MP4 movie time and edit lists

Proof e77c06ee, implementation e7ea1fb6. macOS 27.3.1 arm64, Slime
0.0.10 release seed 44fc823d, Python 3.15.3 and FFmpeg 9.1.
On 9ba48241 the original timed reader passed but the movie seek command
was unavailable. The new API indexes AVC, HEVC or AV1 sample metadata
without decoding pictures. It maps an unsigned movie tick through the
edit interval and both clocks before searching sorted picture times.
Raw timed APIs retain the original media timestamps.

```sh
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_mp4_edits.py "$MCLI"
time python3 -B packages/media/tests/test_mp4_timeline.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

31 AVC seeks reproduced the expected indices and gaps for a normal
FFprobe timeline and two synthetic edit lists, including 64-bit
durations, holds and repeated ranges. Three malformed or unsupported
edits left output unchanged (0.44 s). All 80 original AVC, HEVC and
AV1 timestamp and picture controls passed in 1.16 s and 26 VM tests in
3.71 s. Build 44.71 s, driver 4,452,488 bytes (+49,840 or 1.13% over
9ba48241). Record this size increase for qualification. Other edit
rates, encrypted tracks and physical-device costs remain open.

### Compressed WAV playback

Proof 37366435 against 3a3d4452 passed the PCM16 control and stopped at
A-law with UnsupportedCodec 310. Implementation 0f9276ec adds G.711
and bounded Microsoft and IMA WAV ADPCM reconstruction in safe Slime.
macOS 27.3.1 arm64, Slime 0.0.10 release seed 44fc823d, Python 3.15.3
and FFmpeg 9.1.

```sh
OUT=$(mktemp -d)
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
time python3 -B packages/media/tests/test_wave_blocks.py "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time PYTHONPATH=packages/media/tests python3 -B - "$MCLI" <<'PY'
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from differential import test_wav_and_flac
with TemporaryDirectory() as folder:
    test_wav_and_flac(str(Path(sys.argv[1]).resolve()), Path(folder))
PY
time slime test packages/media --offline --no-record --json
```

18 mono and stereo comparisons matched FFmpeg exactly, including every
G.711 code, ADPCM block boundaries and fact-trimmed tails. All 30
malformed inputs preserved prior output (1.00 s). Locked check passed,
the existing WAV and FLAC differential passed in 0.17 s, and all 26 VM
tests passed in 3.67 s. Driver build 46.23 s, 4,469,304 bytes (+16,816).
ADPCM scope is four-bit mono and stereo. IMA requires complete
four-byte packets per channel. Encoding stays PCM16.

### Main10 HEVC playback in Annex B and MP4

Proof c315817c on d958cefd passed the 8-bit control and failed at
the missing Main10 command. x265's qp=-3 crashed before it wrote any
picture. Proof correction ff532455 codes the same negative QP directly
in two slice headers and retains a distinct QP zero comparison.
Implementation 4299e904 shares prediction, transforms and filtering
with 8-bit playback. Output is planar yuv420p10le with separate
depth-specific entry points. macOS 27.3.1 arm64, Slime release seed
44fc823d, Python 3.15.3, FFmpeg 9.1 with x265.

```sh
OUT=$(mktemp -d)
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
time python3 -B packages/media/tests/test_hevc_main10.py "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_hevc_slices.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 2,622,156 Main10 samples matched FFmpeg, including negative QP,
reference pictures, scaling lists, ordered B-frames, multiple wavefront
slices and indexed and timed MP4. Four truncation and mismatched-depth
controls kept output unchanged (1.25 s). Locked check, original 8-bit
slice comparisons (1.32 s) and 26 VM tests (3.55 s) passed.
Driver build 50.52 s, 4,486,408 bytes (+17,104). Scope stays progressive
4:2:0. Twelve-bit HEVC, dependent or partial-row slices, tiles and
long-term references remain open.

### 10-bit AV1 pictures and playback

Proof 15379e19 passed an 8-bit control on af4e5a34 and stopped at the
missing high-depth command. 4e7ae6d7 adds container checks. Correction
2577b2c4 compares the valid twelve-picture prefix with dav1d and
requires a one-byte short OBU to fail. The initial five-byte cut
removed a whole delimiter and a complete show-existing-frame OBU.
Implementation 3d752886 widens the inverse row transform, uses the
10-bit quantizers and scales CDEF strengths before variance adjustment.
The 8-bit path keeps byte-packed planes. macOS 27.3.1 arm64, Slime
release seed 44fc823d, Python 3.15.3 and FFmpeg 9.1 with SVT and dav1d.

```sh
OUT=$(mktemp -d)
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_av1_main10.py "$MCLI"
time python3 -B packages/media/tests/test_av1_inter.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 2,419,956 10-bit samples matched dav1d across keyframes, filtered
pictures, low-delay and hierarchical streams, IVF, WebM and MP4,
including presentation order and the valid prefix. The truncated
OBU and both depth mismatches preserved output (2.03 s). The 8-bit
inter comparison passed in 1.40 s, locked check passed and all 26 VM
tests passed in 3.83 s. Build 45.58 s, driver 4,487,880 bytes (+1,472).
12-bit output, super-resolution and grain synthesis remain open.

### Exact AVIF channel rounding

The independent case 67ca30fe returned ff08199d. Three neutral
10-bit samples at limited-range luma 502 lost one green level because
floating cancellation moved the exact result of 127.5 just below the
rounding boundary. Fix fc742832 evaluates all three inverse matrices
using signed integer ratios and rounds only at output. Same host and
tools as the AVIF playback checks below.

```sh
OUT=$(mktemp -d)
git show 67ca30fe:packages/media/tests/review_avif_luma.py > "$OUT/review_avif_luma.py"
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
time python3 -B "$OUT/review_avif_luma.py" "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
for file in main10 grid playback; do
    time python3 -B "packages/media/tests/test_avif_${file}.py" "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

The unmodified 94×66 challenge matched its exact rational oracle
(0.30 s), including green 128 at those ties. All three AVIF controls,
locked check and 26 VM tests passed. Build 44.29 s, 4,504,440 bytes
(−80). The remaining format limitations below still apply.

### 10-bit AVIF stills, grids and animations

Proof 8a2182a2 on 7a2233bd passed the 8-bit control then refused a
10-bit still with UnsupportedFeature 1704. Implementation 3c6d91a7
handles separate item and grid-cell configurations, and preserves the
coded precision through colour conversion to RGBA8. macOS 27.3.1 arm64,
Slime release seed 44fc823d, Python 3.15.3, Pillow 13.0.0, FFmpeg 9.1
with SVT and dav1d.

```sh
OUT=$(mktemp -d)
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
for file in main10 grid playback; do
    time python3 -B "packages/media/tests/test_avif_${file}.py" "$MCLI"
done
time slime test packages/media --offline --no-record --json
```

10-bit stills and two animations matched independent conversions
of dav1d planes for SMPTE 170M, full-range BT.709 and limited-range
BT.2020. Durations and repeats matched. Four clipped cells reproduced
the expected composite and a depth mismatch preserved output (0.65 s).
Original RGB and RGBA grid (0.78 s), playback (0.60 s), locked checks
and 26 VM tests (3.73 s) passed. Driver 4,504,520 bytes (+16,640),
build 46.58 s. The output API remains RGBA8. HDR tone mapping and
12-bit input remain open. Auxiliary 10-bit alpha still needs a fixture.

### 10-bit and 12-bit VP9 Profile 2 playback

Proof e65b3037 on ff08199d passed the 8-bit IVF control and failed
at the missing high-depth keyframe command. Implementation ec6b7045
uses the VP9 v0.7 section 6.4.26 high coefficient bits, separate
quantizers, wider transforms, depth-scaled loop filtering and checked
reference offsets in bytes. Profile 2 uses one little-endian word
per sample. macOS 27.3.1 arm64, Slime release seed 44fc823d, Python
3.15.3 and FFmpeg 9.1 with libvpx.

```sh
OUT=$(mktemp -d)
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B packages/media/tests/test_vp9_profile2.py "$MCLI"
time python3 -B packages/media/tests/test_vp9_altref.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

Both independent decoders agreed for each depth and for both lossless
and quantized streams. All 104 displayed pictures, including direct
keyframes, IVF, WebM and repeated display slots, matched exactly.
All 16 truncated or wrong-depth cases retained prior output (2.65 s).
The original Profile 0 alternative-reference checks matched in both
containers (2.64 s), the locked check passed and 26 VM tests passed
in 3.74 s. Driver 4,504,824 bytes (+304), build 47.67 s.
Profiles 1 and 3 and scaled display dimensions remain open.

## Font-aware canonical shaping and mark attachment

Controls b7a24ac3, 0bf5cee0 and 496ed6fe. Implementation 1c1abd23
and 5c9d758f. On 870611be the Arial ring composition control passed
but Å plus a combining dot below yielded glyphs 99 and 1173 instead
of 1188 and 2120. Georgia lacks positioning tables and also needs
geometric attachment for the accents left after decomposition.

macOS 27.3.1 arm64, Slime 0.0.10 release seed 44fc823d,
Python 3.15.3 and HarfBuzz 15.2.0.

```sh
OUT=$(mktemp -d)
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
fonts=/System/Library/Fonts/Supplemental
time python3 -B packages/media/tests/test_font_canonical.py "$MCLI" "$fonts/Arial.ttf" "$fonts/Georgia.ttf"
time python3 -B packages/media/tests/test_script_marks.py "$MCLI" "$fonts/Arial.ttf"
time python3 -B packages/media/tests/test_arabic_layout.py "$MCLI" "$fonts/Arial.ttf"
time python3 -B packages/media/tests/test_font_shaping.py "$MCLI"
time slime test packages/media --offline --no-record --json
```

All 44 shaping comparisons matched, including Arabic joining after
recomposition. Eight exact or short budget checks passed (0.80 s
combined). Marks, Arabic layout and shaping controls passed in 0.34,
0.31 and 0.16 s respectively. Locked check and 26 VM tests passed
(3.80 s VM). Native test driver built in 47.17 s at 4,571,432 bytes
versus 4,521,272 on 7d7f617a (+1.11%, pending size qualification).
Geometric attachment covers common above, below and attached marks
in a left-to-right run with TrueType outlines and no GPOS. CFF
attachment without GPOS, full bidirectional itemization and remaining
contextual lookup types are open.

## SVG local graphics and symbol instances

Proof commits 8d3cefc1 and 48bdb7a4. Implementation 6b7dc48a.
On 26b29233 the plain rectangle and hidden definitions controls
passed, but both referenced tiles were blank, differing first at byte
160. The renderer now indexes half-open event ranges for local IDs.
An explicit stack charges referenced elements and synthetic groups
against the same budgets as the original XML. Viewport clips are
tested in local coordinates after inverting the transform.

macOS 27.3.1 arm64, Slime 0.0.10 release seed 44fc823d and Python 3.15.3.

```sh
OUT=$(mktemp -d)
time slime build packages/media/tests/cli --out "$OUT/media_cli" --target native --offline
MCLI="$OUT/media_cli/media_cli"
stat -f %z "$MCLI"
time python3 -B packages/media/tests/test_svg_use.py "$MCLI"
slime check --offline --locked packages/media/tests/cli/src/main.slime
time python3 -B - "$MCLI" <<'PY'
import sys, tempfile
from pathlib import Path
sys.path.insert(0, 'packages/media/tests')
from differential import test_svg
from test_d09_codecs_gpu import test_svg_gradients_and_text
from test_w1f_d09 import test_svg_style_clip_filter
for test in (test_svg, test_svg_gradients_and_text, test_svg_style_clip_filter):
    with tempfile.TemporaryDirectory() as root:
        test(sys.argv[1], Path(root))
PY
time slime test packages/media --offline --no-record --json
```

15 exact RGBA comparisons passed. 13 malformed, external, cyclic and
over-budget inputs preserved the previous output (0.31 s together).
The original SVG controls passed (0.44 s), including styles, gradients,
text, clipping and filters. Locked check and all 27 VM tests passed
(3.93 s VM) including boundary tests for open groups versus leaf nodes.
Native driver built in 43.21 s, 4,621,928 bytes versus 4,571,432 on
26b29233 (+1.10%, pending size qualification). References are local
only. Stylesheets and paint servers still resolve in document order,
and full CSS cascade and external resources are outside this path.
