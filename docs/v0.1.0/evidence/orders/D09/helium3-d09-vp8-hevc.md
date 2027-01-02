# D09 Track 1 · HEVC 4:2:2/4:4:4 (8/10/12-bit), VP8 Swap & RFC 6386 Audit, AVIF/WebP/PNG/JPEG Profile Gaps

- **Branch:** `v0.1.0/fix/helium3-d09-vp8-hevc`
- **Base commit:** `1ced669432d7dfb9302d383e0f5e05231e0e9a03`
- **Author:** `d09-vp8-hevc`
- **Scope:** strictly `packages/media/src/{hevc,hevc_header,hevc_intra,hevc_motion,hevc_filter,hevc_transform,vp8,avif,jpeg}.slime`, new test suite `packages/media/tests/test_v3_d09_vp8_hevc.py`, and this evidence file. `lib.slime`, `tests/cli/src/main.slime`, `tests/cli/slime.lock`, `tests/helium2_video_driver/slime.lock`, `gpu.slime`, `svg.slime`, `opentype.slime`, `arabic.slime`, `flac.slime`, `wav*.slime`, `opus*.slime`, `celt.slime`, `silk.slime`, `mp3*.slime`, `mp4.slime`, `crates/`, `runtime/`, and `std/` are untouched (`+0 B` compiler/runtime/stdlib impact).
- **Machine & tools:** macOS `27.3.1` (`26C91`) `arm64`, `slime 0.0.10` (shared release seed from `1ced6694`), `Apple clang version 21.0.0 (clang-2100.5.3.3)`, `ffmpeg version 9.1` (`libx265`, `libvpx`, `libsvtav1`, `libdav1d`), `Python 3.15.3`, `Pillow 13.0.0`.

## Summary of root-cause fixes (pure safe Slime, zero stubs or fallbacks)

1. **HEVC Main 4:2:2 & Main 4:4:4 (8/10/12-bit) (`hevc.slime`, `hevc_header.slime`, `hevc_intra.slime`, `hevc_motion.slime`, `hevc_filter.slime`, `hevc_transform.slime`):**
   - Accepted `chroma_format_idc` `1` (4:2:0), `2` (4:2:2), and `3` (4:4:4) in `hevc_header.slime`, deriving `sub_x`/`sub_y`, scaling `conf_win_*_offset` by `sub_x`/`sub_y`, and keeping `chroma == 3 && separate_colour_plane_flag == 1` rejected (`UnsupportedFeature` code `1942`).
   - Updated `Plane.mark`, `IntraBounds` (`ctu_w`/`ctu_h`), motion compensation (`sub_x`/`sub_y` 1/8-pel vs 1/4-pel shifted into the 8-phase table), SAO `apply_offsets`, deblocking `chroma_edge`, and `crop` for rectangular 4:2:2 and full-resolution 4:4:4 planes.
   - Added H.265 Table 8-3 `MAP_422` chroma angle mapping, `chroma_qp` linear rule for 4:2:2/4:4:4 (`min(qp, 51) + offset`), dual stacked chroma TU decoding and inter `any_c` CBF inference for 4:2:2, and 4-mode `PART_NxN` chroma intra + full-res `log == 2..5` chroma TUs for 4:4:4.
   - Fixed 4:4:4 `8x8` chroma intra directional `scanIdx` in `hevc_transform.slime` (`color && !full_chroma && log == 3usize`), clamped 4:4:4 `32x32` scaling-list channel lookup to the 2 coded 32x32 matrices, and enabled H.265 §8.4.4.2.3 reference-sample smoothing for `4:4:4` chroma (`!color || full_chroma`) while keeping §8.4.4.2.6 boundary filtering luma-only (`!color && n < 32usize`, proved by `tu4` 0-diff).
   - Validated `hvcC` byte 16 (`>= 253u8`) against SPS `chroma_format_idc` in `State.config_chroma` and accounted for full planar sample count in `frame_bytes` via checked arithmetic under `MediaLimits`.
2. **VP8 inter-frame reference-swap fix & RFC 6386 audit (`vp8.slime`):**
   - Existing `vp8.slime` / `video.slime` / `ivf.slime` already implemented RFC 6386 inter-frames, subpel 6-tap MC, `SPLITMV`, segmentation, LF deltas, MV prob updates, hidden altref packets, and odd dimensions (verified across 7 odd dims `(1,1)`–`(102,70)`, versions `0..3`, `libvpx` profiles `1..3`, and 2-pass altref).
   - Found and fixed reference-buffer overwrite on simultaneous `copy_golden == 2 && copy_alt == 2` swap by snapshotting `prev_last`, `prev_golden`, and `prev_alt` before updating `state.slots[2]` and `state.slots[3]`.
   - Kept loop filter strictly driven by frame-header `lf_level` / `lf_simple` per RFC 6386 §9.1 (reverted a draft version-based override after verifying §9.1 explicitly states version does not override header filter settings in decoding).
3. **AVIF 12-bit, 4:2:2, `colr` `nclx`, and matrices 4/7/8 (`avif.slime`):**
   - Wired `decode_av1_still12` and `decode_av1_track12` (including `avis` animations) and updated `depth_extra` to check `av1C` `twelve_bit` (`0x20` -> `extra = 4u32`), passing `primary_extra` into `Resources.grid` without changing `pub struct AvifInfo`.
   - Added `sub_factors(sub)` mapping `sub == 3` (4:2:2) to `(2, 1)` across `place`, `Grid.decode`, `plane_size`, and `rgba`.
   - Parsed `colr` `nclx` properties (rejecting truncated `< 11`-byte `nclx` payloads with `InvalidHeader` code `749`) and applied `colr_matrix` / `colr_full` when AV1 leaves `frame.matrix == 2` (unspecified).
   - Added FCC (`4`), SMPTE 240M (`7`), and exact integer YCgCo (`8`) conversion paths in `rgba` while restricting `use_gpu` to the matrices supported by `gpu.slime` (`1`, `2`, `5`, `6`, `9`).
4. **JPEG non-interleaved / partially interleaved sequential multi-scan (`jpeg.slime`):**
   - Added `decode_sequential_scan` supporting `SOF0`/`SOF1` streams with `ns != nf`, tracking `seq_seen[4]` and `seq_planes`, rebuilding `seq_scaled_dqts` per `SOS`, allowing `DHT`/`DRI` between scans, requiring `EOI` and all `nf` components, and keeping the single-scan interleaved fast path untouched.
5. **WebP & PNG/APNG empirical audit (no code changes needed):**
   - `webp.slime`: verified `VP8+ALPH` alpha plane exact vs Pillow and VP8 YUV planes byte-exact vs `ffmpeg -c:v vp8` (RGB noise diff vs Pillow/ffmpeg is chroma-upsampling filter choice; solid is 0-diff). Verified animated `dispose_bg={0,1}` × `no_blend={0,1}` matches Pillow/`libwebp` within `±1` for float-vs-int `composite_over_u8` when `ANIM` background is transparent, and verified non-zero `ANIM.background_color` disposes to `ANIM.background_color` per RFC 9649 §2.7.2.2 (noting `libwebp`'s `WebPAnimDecoder` clears to `(0,0,0,0)`).
   - `png.slime`: verified all 150 combinations of CT `0/2/3/4/6` × valid bit depths `1/2/4/8/16` × non-interlaced/Adam7 × `(1,1),(1,7),(7,1),(5,5),(13,9)` × `tRNS`/`sRGB`/`gAMA` × all 5 filters byte-exact against Pillow/`ffmpeg`, plus 16-bit Adam7 APNG verified exact against standalone `png-decode` and `ffmpeg rgba64le >> 8`.

## Baseline (`1ced6694`) failure evidence

Built clean `1ced6694` release `media_cli` and `helium2_video_driver` from `git archive` and confirmed each newly fixed gap failed prior to the change:

- `test_v3_d09_vp8_hevc.py --only hevc` (`422_8_intra`): `AssertionError: ('422_8_intra', 'ERR UnsupportedFeature offset=0 code=1942\n')`
- `test_v3_d09_vp8_hevc.py --only vp8` (`vp8_swap.ivf`): `AssertionError: ('vp8 copy_golden=2/copy_alt=2 swap', 'byte[1536] 130 != 126 (max_diff=4)')` (`[81, 130, 126, 81, 130, 130]` vs expected `[81, 130, 126, 81, 126, 130]`)
- `test_v3_d09_vp8_hevc.py --only avif` (`avif_12b_420_bt709`): `AssertionError: ('avif_12b_420_bt709', 'ERR UnsupportedFeature offset=4 code=1704\n')`
- `test_v3_d09_vp8_hevc.py --only jpeg` (non-interleaved `SOF0` `16x16`): `AssertionError: ((16, 16, False), 'ERR UnsupportedFeature offset=379 code=566\n')`

*(On `1ced6694`, `test_v3_d09_vp8_hevc.py --only png` passed 150/150 and `--only webp` passed after aligning the non-zero `ANIM` background test with RFC 9649 §2.7.2.2.)*

## Verification commands and results

```sh
"$SLIME" check "$WT/packages/media/src/lib.slime" --offline
"$SLIME" test "$WT/packages/media" --offline --no-record --json
"$SLIME" test "$WT/packages/media" --backend jit --offline --no-record --json
"$SLIME" build "$WT/packages/media/tests/cli" --out "$OUT/new_mcli" --release --target native --offline
"$SLIME" build "$WT/packages/media/tests/helium2_video_driver" --out "$OUT/new_vdrv" --release --target native --offline
python3 -B "$WT/packages/media/tests/test_v3_d09_vp8_hevc.py" "$MCLI" "$VDRV"
# Plus 37 existing/review/Helium-2 suites + 100k fuzz:
#   test_vp8_video.py, test_review_vp8_motion.py, test_webp_playback.py, test_review_webp_extremes.py,
#   test_hevc*.py (8), review_hevc_*.py (7), test_helium2_hevc.py, test_helium2_av1.py,
#   test_avif_*.py (5), review_avif_*.py (2), test_review_avif_*.py (2),
#   test_apng_frames.py, test_review_apng_palette.py, test_jpeg_ycck.py, review_ycck_restart.py,
#   test_avi_playback.py, test_review_avi_layout.py, test_decoder_fuzz.py
"$MCLI" fuzz 100000 1337
```

Observed results:
- `slime check packages/media/src/lib.slime --offline`: `ok: package media (2 package(s) checked, 0 errors)`
- `slime test packages/media` (VM): **`passed: 33, failed: 0`** (`8,076.279 ms`)
- `slime test packages/media --backend jit`: **`passed: 33, failed: 0`** (`compile_ms: 10,783.758`, `run_ms: 152.792`)
- `test_v3_d09_vp8_hevc.py`: **`ALL V3 D09 VP8/HEVC/IMAGE CHECKS PASSED`**:
  - `HEVC RExt PASS (37 exact streams + 4 negative + 2 budget checks)` — all 6 formats (`yuv422p`, `yuv422p10le`, `yuv422p12le`, `yuv444p`, `yuv444p10le`, `yuv444p12le`), intra/inter P+B, `128x96`, `ctu=32`, split TU, WPP, SAO, deblock, QP `0/48/51`, `cbqpoffs`/`crqpoffs`, odd crop, MP4 `hvc1`/`hev1` decode order, `timed-hevc`/`timed-hevc-main10` presentation order, plus monochrome / `separate_colour_plane_flag=1` / `hvcC` mismatch / truncation / `max_output_bytes - 1` rejections.
  - Extra HEVC 4:2:2 & 4:4:4 `128x96` matrix (`scaling-list=default`, `lossless=1`, `scaling-list=default + bframes=2 + sao=1` across all 6 formats): **18/18 byte-exact** vs `ffmpeg -c:v hevc`.
  - `VP8 PASS (7 odd dims + versions 0..3 + libvpx profiles 1..3 + altref + 2 negatives)` and `VP8 copy_golden=2 && copy_alt=2 simultaneous swap PASS (exact vs ffmpeg)` (`[81, 130, 126, 81, 126, 130]`).
  - `AVIF PASS (12-bit 4:2:0/4:2:2/4:4:4 + colr nclx FCC/240M/YCgCo + truncated colr negative)` — exact vs independent YCbCr/YCgCo conversion of `libdav1d`.
  - `WebP PASS (VP8+ALPH alpha+YUV exact; anim transparent max_diff=1; RFC 9649 bg dispose exact)`.
  - `PNG matrix PASS (150 exact combinations)` (plus standalone 16-bit Adam7 APNG verified exact vs `png-decode` and `ffmpeg rgba64le >> 8`).
  - `JPEG PASS (3 non-interleaved multi-scan incl. DHT-between + 16-bit DQT max_diff=2 + 2 negatives)`.
- Regression sweep (37 suites + `fuzz_100k`): **`TOTAL_FAIL=0`**.
- `media_cli fuzz 100000 1337`: **`FUZZ_OK iters=100000 accepted=19`**, 0 traps.

## Binary size (macOS ARM64 Mach-O, release)

| Artifact | Base (`1ced6694`) | After (`helium3-d09-vp8-hevc`) | Delta |
| --- | ---: | ---: | ---: |
| `media_cli` (raw) | `6,297,800 B` | `6,342,744 B` | `+44,944 B` (`+0.71%`) |
| `media_cli` (code `__text`+`__stubs`) | `3,886,124 B` | `3,902,452 B` | `+16,328 B` (`+0.42%`) |
| `helium2_video_driver` (raw) | `2,035,736 B` | `2,039,624 B` | `+3,888 B` (`+0.19%`) |
| `helium2_video_driver` (code `__text`+`__stubs`) | `1,060,180 B` | `1,065,732 B` | `+5,552 B` (`+0.52%`) |
| Compiler / runtime / stdlib | unchanged | unchanged | **`+0 B`** |

*(Cleanliness audit: added lines under `packages/media/src/` contain zero `unwrap`, `panic`, `unreachable`, `unsafe`, `extern`, `TODO`, `FIXME`, `stub`, `mock`, `placeholder`, personal home paths, or local seed paths.)*

## Still honestly open

- **HEVC `chroma_format_idc == 0` (monochrome), `separate_colour_plane_flag == 1`, and `sps_range_extension` / `pps_range_extension`:** remain explicitly rejected (`UnsupportedFeature`).
- **HEVC 4:2:2 / 4:4:4 multi-tile synthetic streams & `1B` fuzz / official conformance corpora:** `libx265` does not emit multi-tile HEVC directly; 4:2:0 multi-tile/dep-slice/LTR passed in `test_helium2_hevc.py`, and Linux/Windows CI reruns remain for integration.
- **JPEG 12-bit extended sequential / progressive & `EXIF` auto-orientation:** `decode_jpeg` preserves unrotated decoded pixel order matching `PIL.Image.open().tobytes()` / `ffmpeg` without silently mutating orientation.
- **AVI `VP80`:** `avi.slime` remains `MJPG` + `BI_RGB` (returning `Vec<ImageRgba>`).
- **WebP `ANIM.background_color` vs `libwebp`:** `webp.slime` implements RFC 9649 §2.7.2.2 literally (dispose to `ANIM.background_color`), while Pillow/`libwebp` `WebPAnimDecoder` clears to transparent `(0,0,0,0)`.
