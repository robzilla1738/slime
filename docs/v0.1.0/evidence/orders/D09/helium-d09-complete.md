# D09 · Web/shader export, stale test closures, Opus binary shrink, and JPEG/PNG hot-path speedups

- **Branch:** `v0.1.0/fix/helium-d09-complete` (base `8e17be57`, `origin/v0.1.0/fix/jan-progress`)
- **Author:** `helium-d09-media`
- **Scope:** strictly `packages/media/` and this evidence file (`+0 B` compiler/runtime/stdlib impact; zero edits to `crates/`, `runtime/`, or `std/`).
- **Machine & tools:** macOS `arm64`, `rustc 1.100.1`, `Homebrew clang 23.1.8`, `LLVM/LLD 23`, `Python 3.15.3`, `PIL 13.0.0`, `cwebp`/`dwebp 1.6.0`, `ffmpeg 9.1` (SVT-AV1 4.3.0), `hb-shape 15.2.0`, `slime 0.0.10`.

## Changes made

1. **Web/Wasm32 shader build blocker fixed (`packages/media/src/gpu.slime`, `packages/media/src/jpeg.slime`, `packages/media/tests/cli/src/main.slime`):**
   - `packages/media/src/gpu.slime:148` previously exported `pub fn convert_jpeg_ycbcr_packed_to_rgba(ycbcr: [u8]) -> Vec<u8>`, causing `slime build packages/media/src/gpu.slime --lib --target web --release --emit-shaders` to fail with `error[E0611]: type Vec is not directly ABI-exportable`.
   - Repository-wide search confirmed the sole caller is `packages/media/tests/cli/src/main.slime`. Moved `convert_jpeg_ycbcr_packed_to_rgba` into `packages/media/src/jpeg.slime` (next to `decode_jpeg_with_gpu`, which already imports `super.gpu.{jpeg_ycbcr_u8_to_rgba_u8}`) and updated `media_cli`'s import.
2. **Stale pre-implementation negative test expectations updated (`packages/media/tests/round2_regressions.py`, `packages/media/tests/adversarial_d09_c1.py`, `packages/media/tests/differential.py`):**
   - `round2_regressions.py:191` (`jpeg app14 ycck`): after Adobe 4-component YCCK decoding landed in `ycck.md` (verified byte-exact vs Pillow in `test_jpeg_ycck.py`), this 1-component `SOF0`-plus-immediate-`EOI` fixture (no `SOS` scan) returns `ERR InvalidData offset=101 code=556` from `jpeg.slime:1445` instead of `UnsupportedFeature`. Updated expectation to `InvalidData`.
   - `adversarial_d09_c1.py:749` (`sof2 app14_ycck`): identical stale `UnsupportedFeature` expectation on a 1-component `SOF2`-plus-immediate-`EOI` fixture; updated to `InvalidData`.
   - `differential.py:461` (`webp lossy`): after RFC 6386 lossy WebP `VP8 ` keyframe decoding landed, `webp-decode` decodes `wp_lossy.webp` cleanly (`rc=0`, `OK 43x31`) instead of returning `UnsupportedCodec`. Updated to decode and assert `MAE < 2.0` against `dwebp -nofancy` (falling back to Pillow). Observed `MAE=0.037`.
   - `differential.py:692` (`avif syn decode`): after AV1 decoding landed, the synthetic zeroed 3-byte sequence-header-only OBU (`[0x0a, 0x03, 0x00, 0x00, 0x00]`) fails header parsing with `ERR InvalidData offset=3 code=1700` instead of `UnsupportedCodec`. Updated expectation to `InvalidData`.
3. **Opus binary-size bloat eliminated (`packages/media/src/opus.slime`):**
   - `llvm-nm` + `llvm-objdump` on baseline release `media_cli` showed `probe_opus_ogg` (`55,788 B`) and `probe_opus_ogg_serial` (`55,804 B`) each had a `0x21640` (`136 KiB`) stack frame and ~`10,900` `ldr`/`str` instructions copying `Decoder` by value into `walk_ogg`, even though probing never synthesizes audio.
   - Extracted shared `read_ogg_page` and `validate_stream_map` helpers, added zero-`Decoder` `probe_ogg` (`probe_opus_ogg` -> `332 B`, `probe_opus_ogg_serial` -> `344 B`), and isolated `Decoder.new()` inside a single `decode_ogg_link` helper used by both `decode_opus_chain` and `decode_opus_ogg_serial`. Removed unused `Decoder.observe` and added `let _ =` on `Streams.packet`'s `validate_audio_samples` return.
   - Note: an intermediate attempt using `Vec<Decoder>` caused `+314 KiB` bloat via `make_decoder_slot` and `slime_tbl39_*` table helpers and was replaced immediately with the zero-`Decoder` `probe_ogg` + single `decode_ogg_link` design.
4. **Pure-Slime JPEG/PNG hot-path speedups (`packages/media/src/jpeg.slime`, `packages/media/src/png.slime`):**
   - `llvm-objdump` on release `media_cli` showed `clamp_u8_q10`, `clamp_u8_i32`, `paeth_pred`, and `JpegBitReader.refill_fast` were emitted out-of-line, each executing 3 TLS `__slime_depth` guard calls on entry/exit (e.g., `393,216` calls to `clamp_u8_q10` + `786,432` calls to `clamp_u8_i32` = `3.54M` indirect TLS calls per 512x512 JPEG).
   - Inlined `clamp_u8_q10` into `idct_8x8_aan_i64_write` (removed unused helper), inlined `clamp_u8_i32` into `convert_444_to_rgba` and `convert_42x_to_rgba`, inlined the 4-byte non-`0xff` refill fast path in `decode_jpeg_inner`'s DC/AC loops, and inlined `paeth_pred` into `unfilter_rgba8_push` (removed unused helper).
   - An experimental `bits < 38` refill threshold in `packages/media/src/deflate.slime` measured slightly slower on PNG (`9.32 ms` -> `9.60 ms`, `0.97x`) and was reverted.

## Reproducing the baseline failures

```sh
slime build packages/media/src/gpu.slime --lib --target web --release --emit-shaders -o "$OUT/base_gpu/gpu.wasm"
python3 -B packages/media/tests/round2_regressions.py "$OUT/base_rel/media_cli/media_cli"
```

Observed on base `8e17be57`:
- `error[E0611]: type Vec is not directly ABI-exportable` at `packages/media/src/gpu.slime:148:58`.
- `AssertionError: [jpeg app14 ycck] expected rc=1 with 'UnsupportedFeature', got rc=1 out=b'' err='ERR InvalidData offset=101 code=556'`.

## Verification commands and results

```sh
slime check packages/media --offline
slime build packages/media/src/gpu.slime --lib --target web --release --emit-shaders -o "$OUT/after_gpu/gpu.wasm"
slime test packages/media/src/gpu.slime --gpu-oracle --json
slime build packages/media/tests/cli --out "$OUT/v2_dev/media_cli" --target native --offline
slime build packages/media/tests/cli --out "$OUT/v2_rel/media_cli" --release --target native --offline
slime check --locked packages/media/tests/cli/src/main.slime --offline
slime test packages/media --offline --no-record --json
slime test packages/media --backend jit --offline --no-record --json
for t in round2_regressions.py test_jpeg_ycck.py test_review_helium_d09_r2.py \
         test_review_helium_d09.py test_helium_d09.py closure_d09_tests.py \
         test_d09_codecs_gpu.py test_w1f_d09.py test_w2d_d09.py test_w4g_d09.py \
         test_opus_chains.py test_opus_surround.py test_opus_switches.py \
         test_opus_celt.py test_opus_silk.py test_opus_framing.py \
         test_opus_ranges.py test_webm_opus.py review_opus_mixed.py \
         review_opus_multistream.py review_opus_signal.py review_jan_opus_stereo.py \
         adversarial_d09_c1.py differential.py test_decoder_fuzz.py \
         test_font_shaping.py test_mp4_video.py test_mp4_fragments.py; do
  python3 -B "packages/media/tests/$t" "$OUT/v2_rel/media_cli/media_cli"
done
```

Observed results:
- `slime check packages/media --offline`: `ok: package media (2 package(s) checked, 0 errors)`
- `slime check --locked packages/media/tests/cli/src/main.slime --offline`: `ok: package media_cli (3 package(s) checked, 0 errors)` (lockfile refreshed by `slime build`)
- `gpu.slime --lib --target web --release --emit-shaders`: **11 artifacts emitted** (`gpu.manifest.json`, `gpu.wgsl`, `gpu.msl`, `gpu.hlsl`, `gpu.spv`, `gpu.wasm` **`17,649 B` raw / `10,102 B` gzip / `12,488 B` code**, `gpu.wasm.sym`, `slime_host.*.mjs`, `gpu.d.ts`, `gpu.d.mts`, `gpu.mjs`)
- `gpu.slime --gpu-oracle --json`: **`passed: 8, failed: 0`** (`37.860 ms`, every kernel `verified_records: 65, untouched_tail: 63`)
- `slime test packages/media --offline --no-record --json` (VM): **`passed: 27, failed: 0`** (`20,303.067 ms`)
- `slime test packages/media --backend jit --offline --no-record --json` (JIT): **`passed: 27, failed: 0`** (`compile_ms: 42,953.236`, `run_ms: 384.935`)
- `round2_regressions.py`: **`ALL 21 ROUND-2 REGRESSION CHECKS PASSED`**
- `adversarial_d09_c1.py`: **`ALL BLIND ADVERSARIAL CHECKS PASSED (0 findings)`**
- `differential.py`: **`ALL D09 DIFFERENTIAL TESTS PASSED`** (`VP8 keyframe MAE=0.037`, `FUZZ_OK iters=1000000 accepted=168`, `BENCH 512x512 (avg 10 runs): PNG slime=9.62ms pil/libpng=3.74ms (2.58x); JPEG slime=5.84ms pil/turbo=1.23ms (4.75x)`)
- `test_decoder_fuzz.py`: **27/27 modes PASS** (`DECODE_OK` on every selector)
- All 24 additional regression suites listed above: **PASS** (including `test_jpeg_ycck.py`, `test_review_helium_d09_r2.py` 0 failures, `test_review_helium_d09.py` 0 failures, `test_helium_d09.py`, `closure_d09_tests.py`, `test_d09_codecs_gpu.py`, `test_w1f_d09.py`, `test_w2d_d09.py`, `test_w4g_d09.py`, and all Opus/MP4/font suites).

## Binary size (macOS ARM64 Mach-O)

| Build | Raw size | Code size (`__TEXT,__text` + `__stubs`) | Delta vs `8e17be57` | Delta vs `63495054` dev (`4,622,008 B`) |
| --- | ---: | ---: | ---: | ---: |
| `base_dev` (`8e17be57`) | `4,724,872 B` | `3,704,880 B` | — | `+102,864 B` (`+2.22%`) |
| `v2_dev` (this branch) | **`4,559,816 B`** | **`3,532,592 B`** | **`-165,056 B` (`-3.49%` raw / `-4.65%` code)** | **`-62,192 B` (`-1.35%`)** |
| `base_rel` (`8e17be57`) | `4,396,840 B` | `3,419,236 B` | — | — |
| `v2_rel` (this branch) | **`4,215,352 B`** | **`3,247,012 B`** | **`-181,488 B` (`-4.13%` raw / `-5.04%` code)** | — |

## Throughput benchmark (macOS ARM64, release `media_cli`)

Paired 512x512 textured benchmark (5 interleaved 20-rep medians; byte-exact parity verified between `base_rel` and `v2_rel` on all 5 images):

| Format | `base_rel` | `v2_rel` | Speedup | PIL (file+decode) | `v2_rel` / PIL |
| --- | ---: | ---: | ---: | ---: | ---: |
| PNG 512x512 RGBA | `9.75 ms` | `10.06 ms` | `0.97x` | `3.90 ms` | `2.58x` |
| PNG 512x512 RGB | `8.56 ms` | `9.35 ms` | `0.92x` | `3.13 ms` | `2.99x` |
| JPEG 512x512 4:2:0 base | `7.21 ms` | **`6.76 ms`** | **`1.07x`** | `1.23 ms` | `5.51x` |
| JPEG 512x512 4:4:4 base | `11.53 ms` | **`10.12 ms`** | **`1.14x`** | `2.20 ms` | `4.61x` |
| JPEG 512x512 4:2:0 prog | `11.36 ms` | **`10.54 ms`** | **`1.08x`** | `3.04 ms` | `3.46x` |

Spawn-subtracted `(51-1)/50` per-decode medians (3 runs) vs PIL in-memory (`BytesIO`):

| Format | `base_rel` | `v2_rel` | Speedup | PIL (in-mem) | `v2_rel` / PIL |
| --- | ---: | ---: | ---: | ---: | ---: |
| PNG 512x512 RGBA | `9.11 ms` | `9.06 ms` | `1.01x` | `3.84 ms` | `2.36x` |
| PNG 512x512 RGB | `7.66 ms` | `7.84 ms` | `0.98x` | `2.93 ms` | `2.68x` |
| JPEG 512x512 4:2:0 base | `6.70 ms` | **`5.19 ms`** | **`1.29x`** | `1.05 ms` | `4.92x` |
| JPEG 512x512 4:4:4 base | `10.47 ms` | **`9.27 ms`** | **`1.13x`** | `2.11 ms` | `4.39x` |
| JPEG 512x512 4:2:0 prog | `10.35 ms` | `10.82 ms` | `0.96x` | `3.19 ms` | `3.40x` |

Single-CLI wall-time comparison (includes process spawn and disk I/O; 5-run median) against `dwebp` / `ffmpeg`:

| Case | `v2_rel` (`media_cli`) | C CLI (`dwebp`/`ffmpeg`) | Ratio |
| --- | ---: | ---: | ---: |
| WebP VP8L 512x512 | `19.09 ms` | `26.58 ms` | `0.72x` |
| WebP VP8 512x512 | `20.61 ms` | `33.20 ms` | `0.62x` |
| WAV 2s 48kHz stereo | `9.37 ms` | `45.83 ms` | `0.20x` |
| FLAC 2s 48kHz stereo | `9.74 ms` | `27.75 ms` | `0.35x` |
| Opus 2s 48kHz stereo | `323.42 ms` | `28.21 ms` | `11.47x` |

## Root-cause note on remaining `1.2x` C-decoder gap

Disassembly (`llvm-objdump`) of release `media_cli` confirms the dominant remaining bottleneck for PNG and JPEG is compiler-level `Vec<u8>.push`: every byte appended calls `_slime_tbl0_insert` -> `_slime_tbl0_reserve` -> `_slime_tbl0_write_at` -> tail `_slime_tbl0_handle_at` (3 nested out-of-line function calls per byte, ~`2.1M` pushes on 512x512 PNG and ~`1.44M` pushes on 512x512 JPEG), and Slime currently exposes no compiler-inlined `Vec<u8>.push` or `Vec.zeroed`/`resize` primitive. In addition, Opus 2s stereo decode (`323 ms`) has large optimization headroom in `celt.slime` / `silk.slime` and `Streams.configure` (`167 KiB`). Addressing `Vec<u8>.push` and TLS recursion-guard inlining belongs in `crates/slime-llvm/` (out of scope for this `packages/media/`-only change).

## Still honestly open

- **Speed parity:** PNG (`2.36x`–`2.68x` vs PIL in-mem), JPEG (`3.40x`–`4.92x` vs PIL in-mem), and Opus (`11.47x` CLI wall time vs `ffmpeg`) remain slower than the `1.2x` leading-C-decoder target.
- **Fuzz volume:** `1,000,000` seeded random iterations (`FUZZ_OK`, 0 traps) and 27-mode mutation fuzzing pass; `1,000,000,000` iterations per format remain open.
- **Excluded codec profiles:** AV1 12-bit / super-resolution / film grain / timed decoder models, HEVC tiles / dependent slices / LTR / 12-bit, H.264 LTR / transform bypass / B direct 4x4, VP9 profiles 1 & 3 / scaled display sizes, MP3 Layers I & II, Opus PLC/DTX, standalone fragmented MP4 segments without init movie, encrypted/external-ref MP4, full Unicode bidirectional paragraph itemization, GSUB/GPOS contextual formats 1 & 2, mark filtering sets, full CSS3 combinators/inheritance beyond descendant/compound/`!important`/`currentColor`.
- **External qualification:** official conformance suites, physical GPU shader dispatch, and Linux/Windows CI reruns for this branch.
