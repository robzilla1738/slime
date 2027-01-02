# D09 · Video Codec Completeness (AV1 12-bit/Superres/Film Grain, HEVC Tiles/Dep-Slices/LTR/Main12, H.264 LTR/Lossless/Direct4x4, VP9 Profiles 1 & 3 / Scaled Refs)

- **Branch:** `v0.1.0/fix/helium2-d09-video`
- **Base commit:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **Author:** `d09-video` (with isolated codec helpers `av1-eng`, `hevc-eng`, `h264-eng`, `vp9-eng`)
- **Scope:** strictly `packages/media/src/{av1*,hevc*,h264,avc_transform,vp9*}.slime`, new test suites under `packages/media/tests/` (`test_helium2_{av1,hevc,h264,vp9}.py`, standalone `helium2_video_driver/`), and this evidence file. `lib.slime`, `tests/cli/src/main.slime`, `tests/cli/slime.lock`, `crates/`, `runtime/`, and `std/` are untouched (`+0 B` compiler/runtime/stdlib impact).
- **Machine & tools:** macOS `27.3.1` (`26C91`) `arm64`, `slime 0.0.10` (shared release seed from `64783de0`), `Apple clang version 21.0.0`, `ffmpeg version 9.1` (`libsvtav1` 4.3.0, `libdav1d`, `libx265`, `libx264`, `libvpx-vp9`), `dav1d 1.5.5`, `Python 3.15.3`.

## Summary of implementations (pure safe Slime, zero stubs or fallbacks)

1. **AV1 (`av1.slime`, `av1_blend.slime`, `av1_restore.slime`, `av1_tables.slime`, `av1_transform.slime`, `av1_warp.slime`):**
   - **Profile 2 12-bit (`extra == 4u32`) & subsampling (4:2:0, 4:2:2, 4:4:4, mono):** added `decode_av1_main12`, `decode_av1_depth`, `decode_av1_still12`, `decode_av1_packets12`, `decode_av1_ivf12`, `decode_mp4_av1_main12`, `decode_mp4_av1_main12_timed`, `decode_av1_track12`, and `Wedge::weight_xy` (preserving all existing APIs; `decode_av1_still` / `decode_av1_still10` continue rejecting 4:2:2 with `code=1703` to protect `avif.slime`). Fixed `cdef_filter` 4:2:2 `Cdef_Uv_Dir[1][0]`.
   - **Super-resolution (`use_superres`, AV1 §5.9.8 & §7.16):** parses `coded_denom`, validates both coded and upscaled dimensions against `MediaLimits`, runs deblock and CDEF at coded width, applies normative 8-tap horizontal super-resolution upscaling prior to loop restoration, and handles inter frames referencing upscaled superres keyframes (4:2:0 and 4:2:2). Preserves `code=1745` rejection of non-conformant `frame_width > max_frame_width`.
   - **Film grain synthesis (`film_grain_params`, AV1 §5.9.30 & §7.20):** full parser (including `update_grain == 0` slot reuse, monotonicity/range/count validation), LFSR PRNG, AR(24) luma/chroma template synthesis, scaling LUTs, overlap smoothing, CFL, limited/full-range clipping for 8/10/12-bit (including `4:2:2` `sub == 3` fix), applied solely to displayed output without modifying stored reference frames.
2. **HEVC (`hevc.slime`, `hevc_cabac.slime`, `hevc_filter.slime`, `hevc_header.slime`, `hevc_intra.slime`, `hevc_motion.slime`):**
   - **Multi-tile decoding (`tiles_enabled_flag`, H.265 §6.5.1, §7.3.2.3, §9.3):** uniform and non-uniform tile grids, bounds validation (rejecting `tiles && wpp` with `code=2088`), tile-scan decoding with CABAC/QP reset and optional `entry_point_offset_minus1[]`, RS-indexed filter/SAO state, and per-CTB `IntraBounds` / `FilterCell` isolation honoring `loop_filter_across_tiles_enabled_flag`.
   - **Dependent slice segments (`dependent_slice_segment_flag`, H.265 §7.3.6.1, §9.3.2.6):** rejects dependent first slice and gaps; supports non-row-aligned `slice_segment_address`, inherits header/RPL/`slice_id`/`slice_ts`, preserves CABAC context state via `Cabac.resume` across dependent segments while resetting at tile/WPP boundaries.
   - **Long-term reference pictures (`long_term_ref_pics_present_flag`, H.265 §7.3.2.2, §8.3.2, §8.5.3.2):** SPS `long_term_ref_pics_sps` and inline slice LT entries with cumulative `DeltaPocMsbCycleLt`, `total_st + total_lt <= 15`, exact MSB/unique-LSB DPB resolution across POC wrap-around, §8.3.4 RPL ordering, §8.5.3.2.7 `isScaledFlagLX` fix, and §8.5.3.2.8 `br -> ctr` fallback.
   - **Main10 & Main12 4:2:0 (`extra == 4u32`):** added `decode_hevc_main12`, `decode_mp4_hevc_main12`, and `decode_hevc_depth` (8/10/12; rejects others with `UnsupportedFeature` 1944). Supports negative QP, SAO (`limit=31, shift=0u32` for 12-bit), scaling lists, weighted B, WPP, and `hvc1`/`hev1` MP4.
3. **H.264 / AVC (`h264.slime`, `avc_transform.slime`):**
   - **Long-term reference frames (MMCO 0..6 & reordering, H.264 §8.2.4.2–3, §8.2.5.4, §8.4.1.2.2–3):** IDR `long_term_reference_flag` (`max_refs == 0` rejected), structured `Marking`/`MmcoOp` (cap 32) validated against simulated DPB snapshot with deferred mutation, MMCO 5 full DPB/frame_num/POC reset, sliding-window eviction of oldest short-term ref only, ST-then-LT sorting by ascending `long_term_idx`, `RefList.modify` `idc == 2`, and `direct_pair` LT rules for temporal scaling and spatial `colZeroFlag`.
   - **Lossless transform bypass (`qpprime_y_zero_transform_bypass_flag`):** accepts High 4:4:4 Predictive `profile_idc == 244` restricted to 8-bit 4:2:0 (`avcC` `[253, 248, 248, 0]`), skips inverse quant/transform via `add8_bypass`, applies §8.5.12/§8.5.13 DPCM accumulation for intra V/H modes, preserves §8.7.2 deblocking (verified on mixed `qp=40|qp=0` edge), and fixes pre-existing CABAC `I_PCM` byte-alignment.
   - **B-frame `Direct_4x4` (`direct_8x8_inference_flag == 0`):** removed `!seq.direct8` rejection, stores full `4x4` co-located MV grid when `!seq.direct8`, and steps `sw=sh=1` with `row * stride + col` lookup.
4. **VP9 (`vp9.slime`, `vp9_motion.slime`):**
   - **Profiles 1 & 3 (4:2:2, 4:4:0, 4:4:4, RGB; 8/10/12-bit):** full `profile_low_bit`/`profile_high_bit`/`color_config`/`CS_RGB` parsing, 2-byte Profile 3 `show_existing_frame` with `reserved_zero`, subsampling propagation through planes/transforms/intra/inter/loop filter (incl. 4:2:2 odd-right-edge guard and VP9 v0.7 §8.5.1 / `libvpx` 4:2:2 split-MV quirk).
   - **Scaled display & reference frame resampling:** parses `render_width`/`render_height` with strict `MediaLimits` checks (returns coded planes matching `ffmpeg -c:v vp9` and `libvpx-vp9`), tracks per-slot `(width, height, sub_x, sub_y, profile, offset, pool)` in a bounded 8-entry `scaled` pool for exact coded inter prediction, enforces valid scale ratios (`[1/16, 2]`), rejects subsampling switches, and bilinear-resamples display frames to container stride when dimensions change.
5. **Standalone test driver (`packages/media/tests/helium2_video_driver/`):**
   - Minimal consumer binary exercising the new AV1 and HEVC `pub fn`s (`av1-main12`, `av1-still10`, `av1-still12`, `av1-ivf-main12`, `mp4-av1-main12`, `av1-depth{8,10,12,9}`, `hevc-main12`, `mp4-hevc-main12`) without touching `packages/media/src/lib.slime` or `packages/media/tests/cli/src/main.slime`.

## Baseline (`64783de0`) TDD failure evidence

Built clean `64783de0` release `media_cli` from `git archive` and verified every new feature failed closed prior to implementation:

- `av1-video sr8.obu` (SVT-AV1 superres): `rc=1 err=ERR UnsupportedFeature offset=0 code=1707`
- `av1-video fg8.obu` (SVT-AV1 film grain): `rc=1 err=ERR UnsupportedFeature offset=11 code=1705`
- `test_helium2_hevc.py` (`tiles_2x2_uniform.hevc`): `rc=1 err=ERR UnsupportedFeature offset=3 code=1951`
- `hevc-main10 m12.hevc` (12-bit HEVC): `rc=1 err=ERR UnsupportedFeature offset=0 code=1944`
- `test_helium2_h264.py` (`ltr_idr_sliding.h264`): `rc=1 err=ERR UnsupportedFeature offset=2 code=1444`
- `h264-video ll.h264` (`libx264 -qp 0`): `rc=1 err=ERR UnsupportedFeature offset=0 code=1402`
- `test_helium2_vp9.py` (`(1, 'yuv422p', '134x94')`): `rc=1 err=ERR UnsupportedFeature offset=0 code=1822`

## Verification commands and results

```sh
"$SLIME" check "$WT/packages/media/src/lib.slime" --offline
"$SLIME" test "$WT/packages/media" --offline --no-record --json
"$SLIME" test "$WT/packages/media" --backend jit --offline --no-record --json
"$SLIME" build "$WT/packages/media/tests/cli" --out "$OUT/media_cli_rel" --release --target native --offline
"$SLIME" build "$WT/packages/media/tests/helium2_video_driver" --out "$OUT/video_driver_rel" --release --target native --offline
python3 -B "$WT/packages/media/tests/test_helium2_av1.py" "$VDRV"
python3 -B "$WT/packages/media/tests/test_helium2_hevc.py" "$VDRV"
python3 -B "$WT/packages/media/tests/test_helium2_h264.py" "$MCLI"
python3 -B "$WT/packages/media/tests/test_helium2_vp9.py" "$MCLI"
python3 -B "$WT/packages/media/tests/review_av1_restart.py" "$MCLI" 10
python3 -B "$WT/packages/media/tests/test_review_helium_d09.py" "$MCLI"
python3 -B "$WT/packages/media/tests/test_review_helium_d09_complete.py" "$MCLI"
python3 -B "$WT/packages/media/tests/test_review_helium_d09_r2.py" "$MCLI"
python3 -B "$WT/packages/media/tests/test_decoder_fuzz.py" "$MCLI"
"$MCLI" fuzz 100000 1337
```

Observed results:
- `slime check packages/media/src/lib.slime --offline`: `ok: package media (2 package(s) checked, 0 errors)`
- `slime test packages/media` (VM): **`passed: 27, failed: 0`** (`3,935.254 ms`)
- `slime test packages/media --backend jit`: **`passed: 27, failed: 0`** (`compile_ms: 9,043.506`, `run_ms: 124.869`)
- `test_helium2_av1.py`: **37/37 PASS** — byte-exact vs `ffmpeg -c:v libdav1d` & `dav1d 1.5.5` (Profile 2 12-bit 4:2:0/4:2:2/4:4:4/mono lossless & quantized, Wiener/SGR/switchable/CDEF, fractional NEWMV, compound, IVF/MP4/`still12`/`depth12`, SVT-AV1 8/10-bit superres & film grain & combined, odd superres + active LR, inter scaled refs 4:2:0/4:2:2, film grain 12-bit matrix + slot reuse + clean ref + `show_existing_frame`, and negative/guard/truncation/upscaled-budget checks).
- `test_helium2_hevc.py`: **40/40 PASS (`ALL HEVC HELIUM2 TESTS PASSED`)** — byte-exact vs `ffmpeg -c:v hevc` (2x2 uniform/isolated, 3x2 non-uniform, no-EP, P-slice tiles, dependent chains/tiles/P-slice, LTR SPS/inline-MSB/wrap-around/B-frames, Main10, Main12 flat/intra/qp0/neg-qp/SAO/hvc1/hev1/fade/ordered WPP+slices, and all negative rejections).
- `test_helium2_h264.py`: **19/19 PASS** — byte-exact (`MAE == 0.0`) vs `ffmpeg -f rawvideo` (`ltr_idr_sliding`, `ltr_mmco_all`, `ltr_mmco5`, `ltr_temporal_direct`, `ltr_spatial_colzero`, `x264_mmco1`, 14 LTR/MMCO negative cases, lossless CABAC/CAVLC 4x4/8x8 I/P/B/mixed-deblock/`contrast` roundtrip, 3 lossless negative cases, `direct4_temporal`, `direct4_spatial` both verified `!= direct8`, `direct4_trunc`).
- `test_helium2_vp9.py`: **38/38 PASS** — byte-exact vs both `ffmpeg -c:v vp9` and `libvpx-vp9` (17/17 Profile 1 & 3 8/10/12-bit lossless/lossy/odd/RGB/key/IVF/WebM/`show_existing_frame`/negative, 4/4 `render_size`, 9/9 `scaled_rt` round-trips, `scaled_vis + show_existing_frame`, 4:2:2 hscroll/vscroll/dscroll, invalid scale/subsampling-switch/oversized-render/negative headers).
- Existing video/container/review regression sweep (`test_*` and `review_*` covering `av1`, `avif`, `hevc`, `h264`, `avc`, `vp9`, `vp8`, `mp4`, `webm`, `avi`, `d09`, `w1f`, `w2d`, `w4g`, `helium_d09`): **93/93 PASS** (`89/89` in sweep + `review_av1_restart.py 10` [sweep omitted preset arg `sys.argv[2]`] + `test_review_helium_d09.py` 0 failures + `test_review_helium_d09_complete.py` + `test_review_helium_d09_r2.py` 0 failures).
- `test_decoder_fuzz.py`: **27/27 modes PASS**.
- `media_cli fuzz 100000 1337`: **`FUZZ_OK iters=100000 accepted=19`**, 0 traps.

## Binary size (macOS ARM64 Mach-O, release)

| Artifact | Base (`64783de0`) | After (`helium2-d09-video`) | Delta |
| --- | ---: | ---: | ---: |
| `media_cli` (raw) | `5,507,656 B` | `6,027,400 B` | `+519,744 B` (`+9.44%`) |
| `media_cli` (code `__text`+`__stubs`) | `3,351,364 B` | `3,734,440 B` | `+383,076 B` (`+11.43%`) |
| `helium2_video_driver` (new test driver) | — | `1,990,664 B` (`1,041,760 B` code) | test-only |
| Compiler / runtime / stdlib | unchanged | unchanged | **`+0 B`** |

*(Audit note: `git diff -- packages/media/src/` shows zero `unwrap`, `panic`, `unreachable`, `unsafe`, `extern`, `TODO`, `FIXME`, `stub`, `mock`, or `placeholder` across all added lines.)*

## Still honestly open

- **HEVC RExt 4:2:2 / 4:4:4 chroma subsampling:** Main12 4:2:0 is complete; 4:2:2 and 4:4:4 HEVC remain open.
- **AV1 timed decoder models** (operating-point buffer removal timing) and **official conformance corpora / 1B fuzz / Linux & Windows CI reruns** remain open.
- **Guarded size/speed budget:** `media_cli` (consumer test driver, not the compiler binary) grew `+9.44%` raw (`+11.43%` code) for the four newly implemented video codec feature sets; compiler/runtime/stdlib delta is `+0 B`.
- **HEVC `dep_tiles.hevc` note:** independent slice 3 starts at `ts=8 (rs=8)` to avoid an FFmpeg 9.1 quirk when comparing raw `rs` rather than `SliceAddrRs` across tile boundaries; Slime follows H.265 §6.4.1.
- **AV1 SVT-AV1 quirk note:** SVT-AV1 v4.3.0 can emit non-conformant unaligned superres headers (`frame_width > max_frame_width`); Slime retains AV1 §6.8.4 rejection (`code=1745`), and unaligned superres is tested with conformant OBUs verified by both `libdav1d` and `dav1d 1.5.5`.
