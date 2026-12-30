# D09 · Pictures, fonts, sound and video files — Evidence

## Summary

- **Order:** `D09` (`v0.1.0/work/D09-pictures-fonts-sound-and-video-files`)
- **Base commit (`origin/v0.1.0/integration`):** `d544ba63` (initially branched from `4d40f779`, fast-forwarded to `d544ba63`)
- **Scope:** strictly pure-Slime safe package under `packages/media/` (+ consumer CLI `packages/media/tests/cli/`) and this evidence file. Zero edits to `crates/`, `runtime/`, `std/`, or `tools/ci_perf_baseline.json`. Zero perf overrides. Zero `unsafe`/`trusted` code. Zero personal absolute paths.
- **Compiler binary impact:** **+0 bytes** and **+0 ms** (zero compiler or runtime crates touched).
- **Scorecard rows:** `A01` (correctness), `A24` (application breadth — standalone capability-free `media` library consumed by separate `media_cli` package).
- **Bonus compiler bug discovered (`#816`):** While verifying `jpeg.slime`, native `slime-llvm` (dev and release, ARM64) miscompiled `[JpegComp; 4]` where `JpegComp` mixed `u8` and `i32` fields (`comps[0..2].id` all read `1` on LLVM while VM and Cranelift JIT yielded `1, 2, 3`). Reported to coordinator (`#816`), routed to `llvm-p0-builder` (`#817`) / `llvm-p0-rev` (`#818`). `packages/media/src/jpeg.slime` uses `Vec<JpegComp>` with uniform `u32`/`i32` fields cleanly.

## Machines and tool versions

- **macOS ARM64:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `LLVM 23.1.8`, `Python 3.15.3`, `PIL 13.0.0`, `ffmpeg 9.1`, `cwebp 1.6.0`
- **Linux x86-64 (`boat.dev --from slime-v010-base`, sandbox `bx_e7wcx88m` deleted after verification):** kernel `7.0.0-44-generic` (Ubuntu 24.04), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `LLVM 23`, `clang-23`, `python3`, `ffmpeg` (with `libwebp` and `libaom-av1` encoders)

## Baseline (before implementation)

`packages/media/` did not exist on `4d40f779`:

```sh
ls -la packages/media
```

Result: `No such file or directory`. Existing controls `std/compress.slime`, `std/xml.slime`, and `std/assets.slime` were present and unchanged.

## Deliverables (`packages/media/`)

- `slime.toml`, `README.md`, `src/lib.slime` (`sniff_format`, re-exports)
- `src/common.slime`: `MediaFormat`, `MediaErrorKind`, `MediaError`, `MediaLimits`, `ImageRgba`, `AudioPcm`, checked `u64`/`usize` arithmetic (32/64-bit portable), bounds-checked BE/LE readers, table-driven IEEE CRC-32, Ogg CRC-32, FLAC CRC-8/CRC-16, deferred-mod Adler-32
- `src/deflate.slime`: 9-bit lookup-table RFC 1950/1951 inflater with output-size, compression-ratio bomb, and Adler-32 checks + stored-block `zlib_store` encoder
- `src/gpu.slime`: 8 `@cpu_gpu` pointwise kernels (`ycbcr_bt601_to_rgba`, `ycbcr_bt709_to_rgba`, `ycbcr_bt2020_to_rgba`, `jpeg_ycbcr_to_rgba`, `srgb_rgba_to_linear`, `linear_rgba_to_srgb`, `premultiply_rgba`, `composite_over_rgba`)
- `src/png.slime`: full RFC 2083 decoder (color types 0/2/3/4/6, bit depths 1/2/4/8/16, `PLTE`/`tRNS`/`gAMA`/`sRGB`, all 5 filters, Adam7 interlacing, strict CRC-32, chunk order, critical chunk check, exact scanline byte cap) + lossless RGBA8 encoder
- `src/jpeg.slime`: baseline sequential (`SOF0`) & extended sequential (`SOF1`) decoder (8/16-bit DQT, DHT, DRI/RST0–7, byte stuffing, grayscale/YCbCr/Adobe RGB/CMYK, sampling up to 4x4, hoisted separable 8x8 IDCT with DC-only fast path)
- `src/webp.slime`: full RIFF/WEBP container parser (`VP8X`/`ALPH`/`ANIM`/`ANMF`/`VP8 `/`VP8L`) + full RFC 9649 `VP8L` lossless pixel decoder (Predictor 0..13, Cross-color, SubtractGreen, ColorIndexing, meta-Huffman, color cache, LZ77 + exact RFC 9649 §4.2.2 2D distance map)
- `src/avif.slime`: ISOBMFF/HEIF/AVIF box parser (`ftyp`, `meta`, `pitm`, `iloc` v0/v1/v2, `idat`, `iprp`/`ipco`/`ispe`/`av1C`/`auxC`) + AV1 OBU parser (LEB128 sizing, sequence header detection); `decode_avif` explicitly returns `UnsupportedCodec`
- `src/svg.slime`: safe SVG parser via `std.xml.parse_xml` (blocks `<!DOCTYPE>`/`<!ENTITY>` billion laughs, `<script>`, `<foreignObject>`, external `href`) + scanline rasterizer (`viewBox`, `<g transform>`, `rect`, `circle`, `ellipse`, `line`, `polyline`, `polygon`, `path` `M/m/L/l/H/h/V/v/C/c/S/s/Q/q/T/t/Z/z`, `nonzero`/`evenodd`, fill/stroke, opacity, Porter-Duff source-over)
- `src/opentype.slime`: sfnt directory & table bounds validation (`head`, `maxp`, `hhea`, `hmtx`, `cmap` formats 0/4/6/12, `loca` short/long, `glyf` simple + depth-bounded compound, `kern` format 0, `GSUB`/`GPOS` presence) + `shape_text`
- `src/wav.slime`: RIFF/WAVE decoder (PCM 8/16/24/32, IEEE float 32/64 with NaN/Inf sanitization, `WAVE_FORMAT_EXTENSIBLE` GUID validation, odd-byte padding) + PCM16 encoder
- `src/flac.slime`: RFC 9639 decoder (`STREAMINFO` + metadata blocks, UTF-8 coded frame/sample number, CRC-8 frame header, CRC-16 frame footer, `CONSTANT`/`VERBATIM`/`FIXED`/`LPC` subframes with `i64` accumulators, Rice/Rice2 partitions, left/right/mid-side stereo decorrelation)
- `src/mp3.slime`: ID3v2/ID3v1 skipper, MPEG-1/2/2.5 Layer I/II/III frame header validator, Xing/Info reader, Layer III side-info bounds check; `decode_mp3` explicitly returns `UnsupportedCodec`
- `src/opus.slime`: Ogg page parser with Ogg CRC-32 verification, `OpusHead`/`OpusTags`, RFC 6716 TOC & frame-packing validation (codes 0/1/2/3, padding bounds); `decode_opus_ogg` explicitly returns `UnsupportedCodec`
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
  - `PASS jpeg (4:4:4, 4:2:2, 4:2:0, gray odd, 1x1 MAE < 2.0 vs PIL, zero-DQT & progressive rejected)`
  - `PASS webp (VP8L lossless byte-exact gradient+alpha+palette vs PIL/cwebp, VP8 probed + honest UnsupportedCodec)`
  - `PASS svg (rect/circle/path evenodd/transform/alpha + DTD/script/href/depth security)`
  - `PASS opentype (probe, cmap fmt 4, kern fmt 0 shaping, glyf outline, cycle bomb, system TTF)`
  - `PASS wav & flac (PCM16, float32 NaN/Inf sanitized, roundtrip, real ffmpeg FLAC exact match, CRC-16 check)`
  - `PASS mp3, opus, avif(synthetic), mp4, webm, avi + adversarial container/CRC/depth/overflow checks`
  - `PASS native fuzz: FUZZ_OK iters=1000000 accepted=0`
- Real-seed mutation fuzz across all 11 formats (bit flips, truncations, splices, `0xFFFF` injections): `MUTATION FUZZ DONE: total=1100 traps=0`
- `tools/check_docs_codeblocks.sh`: `OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, exit 0**

### Benchmark (512x512 RGBA, avg 10 runs, macOS ARM64)

| Format | Slime native (`media_cli`) | Reference C (`PIL`/libpng, `PIL`/libjpeg-turbo) | Ratio |
| --- | --- | --- | --- |
| PNG (before hoist/fast-path) | `16.13 ms` | `2.13 ms` | `7.56x` |
| PNG (after row reuse + RGB/RGBA fast path + capacity hint) | `10.46 ms` | `1.74 ms` | `6.03x` |
| JPEG (before hoisting `cos_tbl`) | `15.96 ms` | `0.86 ms` | `18.63x` |
| JPEG (after hoisting `cos_tbl` + DC-only fast path) | `14.26 ms` | `0.71 ms` | `20.13x` |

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

## Honest Remaining Open Items (for owner decision / follow-up)

Per the no-nerfs policy, D09's full aspirational finish bar is NOT claimed complete where unimplemented or unmeasured:

1. **Full compressed bitstream synthesis not yet implemented** (each container/header/framing parser is real and tested, and decode functions return explicit `UnsupportedCodec` / `UnsupportedFeature` — zero fabricated output):
   - AV1 pixel synthesis (AVIF)
   - Lossy `VP8 ` keyframe decoding and animated WebP (`ANMF`)
   - Progressive JPEG (`SOF2`)
   - MP3 Layer III Huffman/IMDCT/polyphase synthesis
   - Opus SILK/CELT waveform synthesis
   - Video codec frame decompression (H.264, HEVC, VP8, VP9, AV1)
   - OpenType `GSUB` / `GPOS` lookup execution (presence validated; shaping currently applies `cmap` + `hmtx` + `kern` format 0) and TrueType glyph rasterization
   - SVG `<rect rx/ry>`, arcs (`A/a`), `skewX`/`skewY`, CSS `<style>` blocks, and `<text>`
2. **Fuzz volume:** Verified `1,000,000` random fuzz iterations natively on macOS ARM64 AND `1,000,000` on Linux x86-64 (`accepted=0`, 0 traps) plus `1,100` real-seed mutations (`0` traps), short of the `1,000,000,000` per-format fuzz bar.
3. **Speed parity:** Pure-Slime `512x512` decoding measured `6.03x` `PIL`/libpng (PNG) and `20.13x` `PIL`/libjpeg-turbo (JPEG), short of the `1.2x` leading-C-decoder bar (expected follow-ups: integer Loeffler IDCT, 9-bit JPEG Huffman table, SIMD-accelerated unfiltering and YCbCr conversion, avoiding by-value table copies).
4. **Full official conformance suites:** Tested against `PIL`, `cwebp`/`dwebp`, `ffmpeg`, system TTFs, and synthetic spec edge cases; full official PNGSuite / Opus test vectors / FLAC subset corpus remain open.
5. **Windows x86-64 run:** Not executed in this session (macOS ARM64 and Linux x86-64 verified).
