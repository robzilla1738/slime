# D09 Audio & Container Completeness (`helium2-d09-audio`)

- **Base commit:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **Branch:** `v0.1.0/fix/helium2-d09-audio`
- **Machine:** macOS `27.3.1` (`Darwin 27.3.0 arm64`)
- **Tools:** shared release `slime 0.0.10` built from `64783de0` (`.slime-local/shared-64783de0/slime`, no Cargo rebuilds), `ffmpeg 9.1`, `libopus 1.6.1`, `Python 3.15.3`
- **Compiler/runtime/stdlib diff:** none (`+0 B`)

## Changes

All edits stay strictly inside `packages/media/src/{mp3.slime, mp3_tables.slime, opus.slime, celt.slime, silk.slime, mp4.slime}` plus new test files `packages/media/tests/test_helium2_{mp12,opus,mp4}.py` (`960` lines total). `opus_range.slime`, `lib.slime`, `video.slime`, and `tests/cli/src/main.slime` are untouched. `packages/media/tests/cli/slime.lock` was restored to base so parallel D09 branches do not conflict (integrator refreshes once after merging).

| File | Diff | Summary |
| --- | --- | --- |
| `packages/media/src/mp3_tables.slime` | `+40/-4` | Added `SCF_L12: [f32; 64]` (ISO/IEC 11172-3 Table B.1 scale factors pre-multiplied by `0.5` to cancel `SYNTH_WIN`'s exact `2.0x` gain), `L2_Q_LEVELS`, `L2_Q_BITS`, `L2_Q_GROUP`, and quantizer maps `L2_Q_A0..A3`, `L2_Q_C0`, `L2_Q_C1`, `L2_Q_LSF0`, `L2_Q_LSF2`. |
| `packages/media/src/mp3.slime` | `+454/-25` | Implemented ISO/IEC 11172-3 / 13818-3 Layer I (MP1) and Layer II (MP2) decoding (`decode_layer1_frame`, `decode_layer2_frame`, `l2_table_select`, `l2_nbal`, `l2_qid`, `read_l2_triplet`, `Mp3Bs.get_bits_checked`), reusing existing `synth_granule(..., n_slots)` (`12` for L1, `18` for L2/L3) with joint-stereo intensity coding (`bound = min((mext + 1) * 4, sblimit)`), strict forbidden `alloc == 15` (`InvalidData 1160`), truncated bitstream (`Truncated 1161`), grouped codeword bound `cw >= lv^3` (`InvalidData 1162`), layer-switch rejection (`UnsupportedFeature 1145`), and real ISO/IEC 11172-3 §2.4.3.1 CRC-16 (`0x8005`, init `0xFFFF`) verification (`verify_mp3_crc`, `InvalidChecksum 1163`) across Layers I (alloc), II (alloc + `scfsi`), and III (side info). Guarded `xing_offset` on `hdr.layer == 3` in `probe_mp3`. |
| `packages/media/src/celt.slime` | `+499/-19` | Added static `WINDOW[120]` (`pub fn window`) and `Q_COS[481]`; replaced O(N^2) `inverse()` IMDCT with exact radix-2 DIF + Good-Thomas 3x5 FFT DCT-IV IMDCT for `n in {120, 240, 480, 960}` (zero runtime sin/cos, zero extra allocations). Added `CeltDecoder.conceal(...)` pitch/envelope PLC + DTX concealment. |
| `packages/media/src/silk.slime` | `+207/-3` | Added `Channel.{last_voiced, loss_count, dtx_count, rng, plc_fade}` and `Channel.conceal(subframes, dtx)` (voiced 3-tap pitch-periodic residual + bandwidth-expanded stabilized LPC + gradual noise mix; unvoiced/DTX PRNG comfort noise decaying toward `0.0005` floor or silence after 30 PLC frames, preserving `previous_gain`/`previous_lsf`/`previous_lag`). Added `SilkDecoder.conceal(...)`. |
| `packages/media/src/opus.slime` | `+381/-25` | Removed `data.len() < 2` rejection (`1046`); routed `data.len() == 0` to DTX/CNG continuation (1-byte TOC-only and code-3 0-length frames); enabled 1-byte RFC 6716 §3.2.1 frame payloads. Added `Decoder.{conceal_with, conceal, clamp_appended}`, `Streams.conceal`, empty-span (`start == end`) PLC in `decode_opus_packets` (still rejecting `end < start`), `pub fn decode_opus_ogg_with_plc`, and `pub fn decode_opus_packets_plc`. |
| `packages/media/src/mp4.slime` | `+1375/-107` | Added standalone fragmented MP4 probing & decoding types (`Mp4SegmentRef`, `Mp4SegmentIndex`, `Mp4SampleMeta`, `Mp4TfraEntry`, `Mp4TrackRandomAccess`, `Mp4SegmentFragment`, `Mp4SegmentInfo`, `Mp4SegmentState`) and functions (`probe_mp4_segment`, `init_track`, `parse_init_edits`, `segment_track`, `segment_track_next`, `timed_segment_track`, `timed_segment_track_next`, `mp4_segment_clock`). Added `Track.{default_sample_flags, sample_flags, is_sample_sync}` populated from `trex`/`tfhd`/`trun.first_sample_flags`/per-sample flags. Validated `styp`, `sidx`, and `mfra` in `Reader.movie`, checked non-selected `trak`s (`video` and `soun`), rejected `encv`, `enca`, `sinf`, `schm`, `schi`, `tenc`, `frma`, `pssh` (including misplaced `pssh`/protection boxes inside `trak`/`mdia`/`minf`/`stbl` with `1982`), `senc`, `saiz`, `saio`, and external-ref `dref` with `UnsupportedFeature`. Also rejected `pssh` in `avif_tracks`. |
| `packages/media/tests/test_helium2_mp12.py` | new (`342` lines) | 16 real `ffmpeg` MP2 (B.2a/b/c/d/LSF) + 4 MP2 JS + 1 MP2 JS real CRC-16 + 6 MP1 (mono/stereo/JS/real CRC-16) + 7 negative controls (incl. MP1/MP2 CRC-16 bitflips -> `InvalidChecksum`) + 2 probes. |
| `packages/media/tests/test_helium2_opus.py` | new (`206` lines) | Real `libopus` `OPUS_SET_DTX=1` SILK/CELT/Hybrid + special 1B/0B frames + 6 negative controls. |
| `packages/media/tests/test_helium2_mp4.py` | new (`412` lines) | Real `ffmpeg` DASH concat, `sidx` v0/v1, `mfra`/`tfra` v0/v1, `elst`, HEVC/AV1, and encryption/`dref` fail-closed rejections. |

Inline unit tests were added in `mp3.slime`, `celt.slime`, `silk.slime`, `opus.slime`, and `mp4.slime` (including embedded real `ffmpeg -f dash` `16x16` `init.mp4` + `seg1.m4s` + `seg2.m4s` testing `probe_mp4_segment`, `segment_track*`, `timed_segment_track*`, `mp4_segment_clock`, `init_track`, and `parse_init_edits`, since `mod mp4` is private in `lib.slime`).

`git diff --check -- packages/media/src/` passed cleanly. Zero personal home paths appear in any modified or new file.

## Commands & Results

### Baseline TDD Proof (`64783de0`)

Built release `media_cli` from unmodified `64783de0` at `.slime-local/targets/helium2-d09-audio-base/media_cli`:

```sh
python3 packages/media/tests/test_helium2_mp12.py .slime-local/targets/helium2-d09-audio-base/media_cli
```

- Failed as expected on MP2: `[mp2-m1-48k-mono-b2c] rc=1 stderr=b'ERR UnsupportedFeature offset=0 code=1140\n'`.
- Baseline Opus 2s 48k stereo decode: `322.87 ms` vs `ffmpeg 33.40 ms` (`9.67x`).

### Package Check & Inline Unit Tests (VM + JIT)

```sh
.slime-local/shared-64783de0/slime check packages/media/src/lib.slime --offline
.slime-local/shared-64783de0/slime test packages/media --offline --no-record --json
.slime-local/shared-64783de0/slime test packages/media --backend jit --offline --no-record --json
```

- Check: `ok: package media (2 package(s) checked, 0 errors)`.
- VM tests: **`passed: 32, failed: 0`** (`5,338.337 ms`).
- JIT tests: **`passed: 32, failed: 0`** (`compile_ms: 9,354.486`, `run_ms: 157.758`).

### Reference Parity & Regression Suites

All re-run against `.slime-local/targets/helium2-d09-audio-rel2/media_cli` (Opus/AVIF/fuzz unchanged from `rel`):

```sh
python3 packages/media/tests/test_helium2_mp12.py .slime-local/targets/helium2-d09-audio-rel2/media_cli
python3 packages/media/tests/test_helium2_opus.py .slime-local/targets/helium2-d09-audio-rel2/media_cli
python3 packages/media/tests/test_helium2_mp4.py .slime-local/targets/helium2-d09-audio-rel2/media_cli
python3 packages/media/tests/test_decoder_fuzz.py .slime-local/targets/helium2-d09-audio-rel/media_cli
.slime-local/targets/helium2-d09-audio-rel/media_cli fuzz 100000 1337
.slime-local/targets/helium2-d09-audio-rel/media_cli fuzz 100000 2027
```

- `test_helium2_mp12.py`: **PASS** — `27/27` MP1/MP2 fixtures hit `corr=1.00000000` and `max_err <= 6.66e-07` vs `ffmpeg` (plus 7 negative controls incl. MP1/MP2 CRC-16 bitflips -> `InvalidChecksum`, and 2 probes).
- `test_review_gamma_d09_audio.py` (`origin/v0.1.0/review/helium2-d09-audio` @ `de85df1b`): **`46 passed, 0 failed`** (MP1/MP2 CRC-16 bitflips -> `InvalidChecksum 1163`; misplaced `pssh` inside `trak`/`mdia`/`minf`/`stbl` -> `UnsupportedFeature 1982`).
- `test_helium2_opus.py`: **PASS** — `silk_dtx` (`1B=34`, `50.12 dB`, `dtx_rms=0.000000`), `celt_dtx` (`1B=34`, `62.80 dB`, `dtx_rms=0.000000`), `special_frames` (`6720` bounded samples), `hybrid_dtx` (`configs=[15]`, `53.89 dB`), and 6 negative controls.
- `test_helium2_mp4.py`: **PASS**.
- Existing MP3 suites (all **PASS**): `test_mp3_lsf.py` (`nrmse ~4.0e-7`), `test_mp3_gapless.py` (`nrmse ~5.0e-7`), `review_mp3_gapless_short.py`, `review_mp3_lsf_noise.py` (`nrmse ~4.9e-7`).
- Existing Opus suites (all **PASS**, 0 failures): `test_opus_framing.py`, `test_opus_ranges.py`, `test_opus_silk.py` (`31–55 dB`), `test_opus_celt.py` (`CELT 102–140 dB`, `Hybrid 45–51 dB`), `test_opus_switches.py` (`48.67 dB`), `test_opus_surround.py` (`98–126 dB`), `test_opus_chains.py`, `test_webm_opus.py` (`109–134 dB`), `review_opus_mixed.py`, `review_opus_multistream.py`, `review_opus_signal.py`, `review_jan_opus_stereo.py`, `test_review_helium_d09_complete.py`, `test_review_helium_d09_r2.py`.
- Existing MP4/HEVC suites (all **PASS**): `test_mp4_fragments.py`, `test_mp4_edits.py`, `test_mp4_timeline.py`, `test_mp4_video.py`, `review_frag_offsets.py`, `review_mp4_clock.py`, `review_mp4_equal_pts.py`, `review_mp4_matrix_timing.py`, `test_hevc_mp4.py`.
- Existing AVIF suites (all **PASS**): `test_avif_alpha.py`, `test_avif_grid.py`, `test_avif_items.py`, `test_avif_main10.py`, `test_avif_playback.py`.
- `test_decoder_fuzz.py`: **PASS** — `27/27` modes `DECODE_OK`, zero traps.
- Seeded fuzz: `FUZZ_OK iters=100000 accepted=19` (seed `1337`), `FUZZ_OK iters=100000 accepted=11` (seed `2027`).

## Performance & Size

### Opus 2s 48 kHz Stereo Decode

Paired interleaved benchmark (`7` repetitions, same machine):

| Binary | Median | Min | Ratio vs `ffmpeg` |
| --- | ---: | ---: | ---: |
| `base` (`64783de0`) | `333.62 ms` | `320.92 ms` | `9.26x` |
| `new` (`helium2-d09-audio`) | `65.81 ms` | `60.07 ms` | `1.83x` |
| `ffmpeg 9.1` | `36.03 ms` | `32.78 ms` | `1.00x` |

- **Speedup:** `5.07x` faster than base, **`max_diff = 0.000e+00`** (bit-identical output vs base).
- An earlier 9-rep standalone run recorded `394.97 ms` -> `70.76 ms` (`5.58x`) with `ffmpeg 62.63 ms` (`1.13x`) and `85.08 dB` SNR vs `ffmpeg`; the paired interleaved `1.83x` (`65.81 ms` vs `36.03 ms`) is reported as the primary measurement.

### Release `media_cli` Binary Size

| Metric | `base` (`64783de0`) | `new` | Delta |
| --- | ---: | ---: | ---: |
| Raw file | `5,507,656 B` | `5,710,824 B` | `+203,168 B` (`+3.69%`) |
| Code size (`__text` + `__stubs`) | `3,351,364 B` | `3,499,736 B` | `+148,372 B` (`+4.43%`) |
| `Section __text` | `3,350,380 B` | `3,498,752 B` | `+148,372 B` (`+4.43%`) |

Compiler, runtime, and stdlib deltas are `+0 B`.

## Still Open / Out-of-Scope Notes

1. **Three pre-existing test expectations outside file ownership (not edited, not nerfed):**
   - `packages/media/tests/test_w4g_d09.py:221`: expects `mp3-decode l2.mp2` to fail with `UnsupportedFeature`; now succeeds (`rc=0 OK sr=48000 ch=1 bps=16 frames=4608`) because Layer II is implemented.
   - `packages/media/tests/test_helium_d09.py:281` (`make_multi_stsd_frag_mp4`): mutates `moov`/`stsd` and `moof`/`tfhd` shifting `moof` offsets (`[791, 3989]` -> `[959, 4161]`) while leaving stale `mfra`/`tfra.moof_offset` values untouched; strict `parse_mfra` now returns `ERR InvalidData offset=7004 code=2094`.
   - `packages/media/tests/test_review_helium_d09.py:469` (`frag_switch`): same stale `tfra.moof_offset` mutation in `patch_frag_desc`; strict `parse_mfra` returns `ERR InvalidData offset=2653 code=2094`.
2. **`packages/media/tests/cli/slime.lock`:** restored to base (`64783de0`) to avoid merge conflicts with parallel D09 branches; integrator refreshes it once after merging.
3. **Opus vs `ffmpeg` ratio:** `1.83x` (`65.81 ms` vs `36.03 ms`) remains above the `1.2x` stretch goal on the paired interleaved run.
4. **Broader validation:** `media_cli` growth (`+3.69%` raw / `+4.43%` code) reflects the new MP1/MP2 + CRC-16, Opus PLC/DTX/FFT, and standalone fragmented MP4 logic in the test driver (not guarded compiler binaries). Official conformance vectors, 1B-iteration fuzzing, and Linux/Windows CI runs remain open.
