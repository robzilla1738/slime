#!/usr/bin/env python3
"""Blind adversarial review suite for helium2-d09-video authored by rev-alpha
prior to reading author tests (test_helium2_{av1,hevc,h264,vp9}.py) or diff."""

from __future__ import annotations

import os
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]


def _run(cmd: list[str], cwd: Path | None = None, timeout: int = 30) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    if cwd is not None:
        env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, timeout=timeout)


def _bin_path(env_name: str, default_rel: str) -> str:
    p = os.environ.get(env_name)
    if p:
        return p
    return str(ROOT / default_rel)


MEDIA_CLI = _bin_path("MEDIA_CLI", "target/media_cli")
VIDEO_DRV = _bin_path("HELIUM2_VIDEO_DRV", "target/helium2_video_driver")


def _check_clean_reject(proc: subprocess.CompletedProcess[bytes], label: str) -> None:
    assert proc.returncode != 0, f"{label}: expected rejection, got rc=0"
    assert proc.returncode > 0, f"{label}: crashed with signal {-proc.returncode}: {proc.stderr!r}"


def _write_ivf(path: Path, fourcc: bytes, w: int, h: int, frames: list[bytes]) -> None:
    header = struct.pack("<4sHH4sHHIIII", b"DKIF", 0, 32, fourcc, w, h, 30, 1, len(frames), 0)
    chunks = [header]
    for i, pkt in enumerate(frames):
        chunks.append(struct.pack("<IQ", len(pkt), i))
        chunks.append(pkt)
    path.write_bytes(b"".join(chunks))


def _read_ivf(path: Path) -> tuple[int, int, list[bytes]]:
    data = path.read_bytes()
    assert data[:4] == b"DKIF"
    w, h = struct.unpack_from("<HH", data, 12)
    off = 32
    frames = []
    while off + 12 <= len(data):
        sz, _ = struct.unpack_from("<IQ", data, off)
        off += 12
        frames.append(data[off : off + sz])
        off += sz
    return w, h, frames


class _BitWriter:
    def __init__(self) -> None:
        self.bits: list[int] = []

    def u(self, n: int, val: int) -> None:
        for i in range(n - 1, -1, -1):
            self.bits.append((val >> i) & 1)

    def ue(self, val: int) -> None:
        code = val + 1
        bl = code.bit_length()
        for _ in range(bl - 1):
            self.bits.append(0)
        self.u(bl, code)

    def finish(self, align_one: bool = False) -> bytes:
        if align_one:
            self.bits.append(1)
        while len(self.bits) % 8 != 0:
            self.bits.append(0)
        out = bytearray()
        for i in range(0, len(self.bits), 8):
            b = 0
            for j in range(8):
                b = (b << 1) | self.bits[i + j]
            out.append(b)
        return bytes(out)


def _leb128(n: int) -> bytes:
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def _obu(obu_type: int, payload: bytes) -> bytes:
    # has_size_field = 1, extension_flag = 0
    hdr = bytes([((obu_type & 0xF) << 3) | 0x02])
    return hdr + _leb128(len(payload)) + payload


def _av1_seq_hdr(
    profile: int = 0,
    high_bitdepth: int = 0,
    twelve_bit: int = 0,
    sub_x: int = 1,
    sub_y: int = 1,
    w: int = 64,
    h: int = 64,
    film_grain_present: int = 0,
) -> bytes:
    bw = _BitWriter()
    bw.u(3, profile)
    bw.u(1, 0)  # still_picture
    bw.u(1, 0)  # reduced_still_picture_header
    bw.u(1, 0)  # timing_info_present_flag
    bw.u(1, 0)  # initial_display_delay_present_flag
    bw.u(5, 0)  # operating_points_cnt_minus_1
    bw.u(12, 0)  # operating_point_idc[0]
    bw.u(5, 0)  # seq_level_idx[0]
    bw.u(4, w.bit_length() - 1)  # frame_width_bits_minus_1
    bw.u(4, h.bit_length() - 1)  # frame_height_bits_minus_1
    bw.u(w.bit_length(), w - 1)
    bw.u(h.bit_length(), h - 1)
    bw.u(1, 0)  # frame_id_numbers_present_flag
    bw.u(1, 0)  # use_128x128_superblock
    bw.u(1, 0)  # enable_filter_intra
    bw.u(1, 0)  # enable_intra_edge_filter
    bw.u(1, 0)  # enable_interintra_compound
    bw.u(1, 0)  # enable_masked_compound
    bw.u(1, 0)  # enable_warped_motion
    bw.u(1, 0)  # enable_dual_filter
    bw.u(1, 0)  # enable_order_hint
    bw.u(1, 0)  # seq_choose_screen_content_tools
    bw.u(1, 0)  # seq_force_screen_content_tools
    bw.u(1, 0)  # enable_superres
    bw.u(1, 0)  # enable_cdef
    bw.u(1, 0)  # enable_restoration
    # color_config
    bw.u(1, high_bitdepth)
    if profile == 2 and high_bitdepth:
        bw.u(1, twelve_bit)
    bw.u(1, 0)  # mono_chrome
    bw.u(1, 0)  # color_description_present_flag
    bw.u(1, 0)  # color_range
    if high_bitdepth and twelve_bit and profile == 2:
        bw.u(1, sub_x)
        bw.u(1, sub_y)
        if sub_x and sub_y:
            bw.u(2, 0)  # chroma_sample_position
    elif profile == 0:
        bw.u(2, 0)  # chroma_sample_position
    elif profile == 2:
        bw.u(1, sub_x)
        bw.u(1, sub_y)
        if sub_x and sub_y:
            bw.u(2, 0)
    bw.u(1, 0)  # separate_uv_delta_q
    bw.u(1, film_grain_present)
    return _obu(1, bw.finish(align_one=True))


def _av1_grain_frame_bad(update_grain: int, ref_idx: int = 0, bad_points: bool = False) -> bytes:
    bw = _BitWriter()
    bw.u(1, 0)  # show_existing_frame
    bw.u(2, 0 if update_grain else 1)  # KEY_FRAME or INTER_FRAME
    bw.u(1, 1)  # show_frame
    if update_grain:
        bw.u(1, 0)  # disable_cdf_update
        bw.u(1, 0)  # allow_screen_content_tools
        bw.u(1, 0)  # frame_size_override_flag
        bw.u(1, 0)  # disable_frame_end_update_cdf
        bw.u(2, 0)  # tile_info uniform 1x1 (simplified header; enough to fail grain check or parse)
        bw.u(8, 128)  # base_q_idx
        bw.u(1, 0)
        bw.u(1, 0)
        bw.u(1, 0)
        bw.u(1, 0)
        bw.u(1, 0)
        bw.u(1, 0)
        bw.u(6, 0)
        bw.u(6, 0)
        bw.u(1, 0)
        bw.u(1, 0)
        bw.u(1, 0)
        bw.u(1, 1)  # apply_grain = 1
        bw.u(16, 42)  # grain_seed
        bw.u(1, 1)  # update_grain
        bw.u(4, 15 if bad_points else 2)  # num_y_points (15 > 14 invalid!)
        if bad_points:
            for i in range(15):
                bw.u(8, 200 - i)  # non-monotonic!
                bw.u(8, 10)
    else:
        bw.u(1, 0)  # error_resilient_mode
        bw.u(1, 0)  # disable_cdf_update
        bw.u(1, 0)  # frame_size_override_flag
        bw.u(8, 0)  # refresh_frame_flags
        bw.u(1, 1)  # apply_grain
        bw.u(16, 123)
        bw.u(1, 0)  # update_grain = 0
        bw.u(3, ref_idx)
    return _obu(6, bw.finish(align_one=True))


def _annexb_rbsp(nal_hdr: bytes, rbsp: bytes) -> bytes:
    out = bytearray(b"\x00\x00\x00\x01")
    out.extend(nal_hdr)
    zeros = 0
    for b in rbsp:
        if zeros >= 2 and b <= 3:
            out.append(3)
            zeros = 0
        out.append(b)
        zeros = zeros + 1 if b == 0 else 0
    return bytes(out)


def _hevc_tiles_and_wpp_pps() -> bytes:
    # Minimal HEVC stream with VPS/SPS(minimal)/PPS having tiles_enabled_flag=1 and entropy_coding_sync_enabled_flag=1
    pps = _BitWriter()
    pps.ue(0)  # pps_id
    pps.ue(0)  # sps_id
    pps.u(1, 0)  # dependent_slice_segments_enabled_flag
    pps.u(1, 0)  # output_flag_present_flag
    pps.u(3, 0)  # num_extra_slice_header_bits
    pps.u(1, 0)  # sign_data_hiding_enabled_flag
    pps.u(1, 0)  # cabac_init_present_flag
    pps.ue(0)  # num_ref_idx_l0_default_active_minus1
    pps.ue(0)  # num_ref_idx_l1_default_active_minus1
    pps.ue(0)  # init_qp_minus26 (se 0)
    pps.u(1, 0)  # constrained_intra_pred_flag
    pps.u(1, 0)  # transform_skip_enabled_flag
    pps.u(1, 0)  # cu_qp_delta_enabled_flag
    pps.ue(0)  # pps_cb_qp_offset
    pps.ue(0)  # pps_cr_qp_offset
    pps.u(1, 0)  # pps_slice_chroma_qp_offsets_present_flag
    pps.u(1, 0)  # weighted_pred_flag
    pps.u(1, 0)  # weighted_bipred_flag
    pps.u(1, 0)  # transquant_bypass_enabled_flag
    pps.u(1, 1)  # tiles_enabled_flag = 1
    pps.u(1, 1)  # entropy_coding_sync_enabled_flag = 1 (ILLEGAL COMBINATION!)
    pps.ue(1)  # num_tile_columns_minus1
    pps.ue(1)  # num_tile_rows_minus1
    pps.u(1, 1)  # uniform_spacing_flag
    pps.u(1, 1)  # loop_filter_across_tiles_enabled_flag
    pps.u(1, 1)  # pps_loop_filter_across_slices_enabled_flag
    pps.u(1, 0)  # deblocking_filter_control_present_flag
    pps.u(1, 0)  # pps_scaling_list_data_present_flag
    pps.u(1, 0)  # lists_modification_present_flag
    pps.ue(0)  # log2_parallel_merge_level_minus2
    pps.u(1, 0)  # slice_segment_header_extension_present_flag
    pps.u(1, 0)  # pps_extension_present_flag
    # HEVC PPS NAL type 34 -> (34 << 1) = 0x44, 0x01
    return _annexb_rbsp(bytes([0x44, 0x01]), pps.finish(align_one=True))


def _vp9_p3_show_existing_bad_reserved() -> bytes:
    bw = _BitWriter()
    bw.u(2, 2)  # frame_marker
    bw.u(1, 1)  # profile_low_bit
    bw.u(1, 1)  # profile_high_bit -> profile 3
    bw.u(1, 1)  # reserved_zero MUST BE 0 (set to 1!)
    bw.u(1, 1)  # show_existing_frame = 1
    bw.u(3, 0)  # frame_to_show_map_idx
    return bw.finish()


def _vp9_oversized_render_keyframe() -> bytes:
    bw = _BitWriter()
    bw.u(2, 2)  # frame_marker
    bw.u(1, 0)  # profile 0
    bw.u(1, 0)
    bw.u(1, 0)  # show_existing_frame = 0
    bw.u(1, 0)  # frame_type = KEY_FRAME
    bw.u(1, 1)  # show_frame = 1
    bw.u(1, 0)  # error_resilient_mode
    bw.u(8, 0x49)
    bw.u(8, 0x83)
    bw.u(8, 0x42)  # sync code
    bw.u(3, 0)  # color_space
    bw.u(1, 0)  # color_range
    bw.u(16, 63)  # frame_width_minus_1 = 64
    bw.u(16, 63)  # frame_height_minus_1 = 64
    bw.u(1, 1)  # render_and_frame_size_different = 1
    bw.u(16, 65534)  # render_width = 65535 (exceeds strict limits!)
    bw.u(16, 65534)  # render_height = 65535
    return bw.finish()


def test_av1_svt_film_grain_and_negatives(td: Path) -> None:
    # 1. Live SVT-AV1 film grain encoded stream decoded by helium2_video_driver vs dav1d 1.5.5.
    ivf = td / "av1_fg.ivf"
    enc = _run([
        "ffmpeg", "-y", "-hide_banner", "-loglevel", "error",
        "-f", "lavfi", "-i", "testsrc2=size=128x96:rate=15:duration=0.4",
        "-pix_fmt", "yuv420p", "-c:v", "libsvtav1",
        "-svtav1-params", "film-grain=12:film-grain-denoise=0:enable-overlays=0:keyint=30",
        "-g", "30", "-f", "ivf", str(ivf),
    ])
    assert enc.returncode == 0, f"svtav1 encode failed: {enc.stderr!r}"
    # Extract raw OBUs from IVF? Check dav1d directly on IVF first!
    dav_out = td / "av1_fg_dav.yuv"
    dav = _run(["dav1d", "-i", str(ivf), "-o", str(dav_out)])
    assert dav.returncode == 0, f"dav1d failed: {dav.stderr!r}"
    # Convert IVF frames to length-prefixed / concatenated OBUs (decode_av1_video takes raw OBU stream).
    _, _, pkts = _read_ivf(ivf)
    raw_obu = td / "av1_fg.obu"
    raw_obu.write_bytes(b"".join(pkts))
    slime_out = td / "av1_fg_slime.yuv"
    sp = _run([VIDEO_DRV, "av1-video", raw_obu.name, slime_out.name], cwd=td, timeout=60)
    assert sp.returncode == 0, f"av1-video film grain failed: {sp.stderr!r}"
    want = dav_out.read_bytes()
    got = slime_out.read_bytes()
    assert len(got) == len(want), f"AV1 fg byte len mismatch: got={len(got)} want={len(want)}"
    if got != want:
        first = next(i for i in range(len(want)) if got[i] != want[i])
        raise AssertionError(f"AV1 fg byte mismatch at {first}: got={got[first]} want={want[first]}")

    # 2. Truncated SVT-AV1 stream fails closed without crash.
    for frac in (0.05, 0.25, 0.5, 0.85, 0.99):
        raw_bytes = raw_obu.read_bytes()
        tp = td / f"av1_trunc_{int(frac*100)}.obu"
        tp.write_bytes(raw_bytes[: max(1, int(len(raw_bytes) * frac))])
        _check_clean_reject(_run([VIDEO_DRV, "av1-video", tp.name, "no.yuv"], cwd=td), f"av1 trunc {frac}")

    # 3. Profile 2 12-bit fed to av1-still10 must fail closed.
    p2_12 = td / "av1_p2_12.obu"
    p2_12.write_bytes(_av1_seq_hdr(profile=2, high_bitdepth=1, twelve_bit=1, sub_x=1, sub_y=0))
    _check_clean_reject(_run([VIDEO_DRV, "av1-still10", p2_12.name, "no.yuv"], cwd=td), "av1 p2 12b in still10")

    # 4. 4:2:2 fed to av1-still / av1-still10 must fail closed.
    p2_422 = td / "av1_p2_422.obu"
    p2_422.write_bytes(_av1_seq_hdr(profile=2, high_bitdepth=0, sub_x=1, sub_y=0))
    _check_clean_reject(_run([VIDEO_DRV, "av1-still", p2_422.name, "no.yuv"], cwd=td), "av1 422 in still")
    _check_clean_reject(_run([VIDEO_DRV, "av1-still10", p2_422.name, "no.yuv"], cwd=td), "av1 422 in still10")

    # 5. Corrupt film grain (num_y_points=15, non-monotonic) and uninitialized update_grain=0 slot.
    fg_bad = td / "av1_fg_bad.obu"
    fg_bad.write_bytes(_av1_seq_hdr(film_grain_present=1) + _av1_grain_frame_bad(update_grain=1, bad_points=True))
    _check_clean_reject(_run([VIDEO_DRV, "av1-video", fg_bad.name, "no.yuv"], cwd=td), "av1 bad grain points")

    fg_uninit = td / "av1_fg_uninit.obu"
    fg_uninit.write_bytes(_av1_seq_hdr(film_grain_present=1) + _av1_grain_frame_bad(update_grain=0, ref_idx=3))
    _check_clean_reject(_run([VIDEO_DRV, "av1-video", fg_uninit.name, "no.yuv"], cwd=td), "av1 uninit grain ref")


def test_hevc_main12_slices_and_negatives(td: Path) -> None:
    # 1. HEVC Main12 odd-size (98x66) with B-frames vs ffmpeg.
    src12 = td / "hevc_m12.hevc"
    enc12 = _run([
        "ffmpeg", "-y", "-hide_banner", "-loglevel", "error",
        "-f", "lavfi", "-i", "testsrc2=size=98x66:rate=15:duration=0.4",
        "-pix_fmt", "yuv420p12le", "-c:v", "libx265",
        "-x265-params", "log-level=error:bframes=2:no-open-gop=1:keyint=30",
        "-f", "hevc", str(src12),
    ])
    assert enc12.returncode == 0, f"x265 main12 encode failed: {enc12.stderr!r}"
    ff_out = td / "hevc_m12_ff.yuv"
    ff = _run(["ffmpeg", "-y", "-hide_banner", "-loglevel", "error", "-c:v", "hevc", "-i", str(src12), "-f", "rawvideo", str(ff_out)])
    assert ff.returncode == 0, f"ffmpeg hevc main12 decode failed: {ff.stderr!r}"
    sl_out = td / "hevc_m12_sl.yuv"
    sp = _run([VIDEO_DRV, "hevc-main12", src12.name, sl_out.name], cwd=td, timeout=60)
    assert sp.returncode == 0, f"slime hevc-main12 failed: {sp.stderr!r}"
    assert sl_out.read_bytes() == ff_out.read_bytes(), "HEVC Main12 odd-size mismatch vs ffmpeg"

    # 2. HEVC Main10 multi-slice + WPP (256x256 so x265 emits valid multi-slice rows with 0 ffmpeg warnings) vs ffmpeg.
    src_sl = td / "hevc_slices.hevc"
    enc_sl = _run([
        "ffmpeg", "-y", "-hide_banner", "-loglevel", "error",
        "-f", "lavfi", "-i", "testsrc2=size=256x256:rate=15:duration=0.3",
        "-pix_fmt", "yuv420p10le", "-c:v", "libx265",
        "-x265-params", "log-level=error:slices=2:wpp=1:no-open-gop=1",
        "-f", "hevc", str(src_sl),
    ])
    assert enc_sl.returncode == 0, f"x265 slices encode failed: {enc_sl.stderr!r}"
    ff_sl = td / "hevc_slices_ff.yuv"
    assert _run(["ffmpeg", "-y", "-hide_banner", "-loglevel", "error", "-c:v", "hevc", "-i", str(src_sl), "-f", "rawvideo", str(ff_sl)]).returncode == 0
    sl_sl = td / "hevc_slices_sl.yuv"
    sp2 = _run([VIDEO_DRV, "hevc-main10", src_sl.name, sl_sl.name], cwd=td, timeout=60)
    assert sp2.returncode == 0, f"slime hevc slices failed: {sp2.stderr!r}"
    assert sl_sl.read_bytes() == ff_sl.read_bytes(), "HEVC multi-slice mismatch vs ffmpeg"

    # 3. Crafted HEVC tiles && wpp PPS must fail closed.
    raw10 = src_sl.read_bytes()
    bad_tw = td / "hevc_tiles_wpp.hevc"
    # Prepend VPS+SPS? Extract VPS+SPS from x265 stream and replace PPS.
    nals = raw10.split(b"\x00\x00\x00\x01")
    keep = b"".join(b"\x00\x00\x00\x01" + n for n in nals if n and ((n[0] >> 1) & 0x3F) in (32, 33))
    bad_tw.write_bytes(keep + _hevc_tiles_and_wpp_pps())
    _check_clean_reject(_run([VIDEO_DRV, "hevc-main10", bad_tw.name, "no.yuv"], cwd=td), "hevc tiles && wpp")

    # 4. Truncation fails closed cleanly.
    raw12 = src12.read_bytes()
    for frac in (0.1, 0.4, 0.8):
        tp = td / f"hevc_trunc_{int(frac*100)}.hevc"
        tp.write_bytes(raw12[: max(1, int(len(raw12) * frac))])
        _check_clean_reject(_run([VIDEO_DRV, "hevc-main12", tp.name, "no.yuv"], cwd=td), f"hevc trunc {frac}")


def test_h264_lossless_direct_and_negatives(td: Path) -> None:
    # 1. H.264 lossless (profile_idc=244, 8-bit 4:2:0, odd 98x66).
    src_ll = td / "h264_ll.h264"
    enc_ll = _run([
        "ffmpeg", "-y", "-hide_banner", "-loglevel", "error",
        "-f", "lavfi", "-i", "testsrc2=size=98x66:rate=15:duration=0.4",
        "-pix_fmt", "yuv420p", "-c:v", "libx264", "-qp", "0", "-preset", "ultrafast",
        "-f", "h264", str(src_ll),
    ])
    assert enc_ll.returncode == 0, f"x264 lossless failed: {enc_ll.stderr!r}"
    ff_ll = td / "h264_ll_ff.yuv"
    assert _run(["ffmpeg", "-y", "-hide_banner", "-loglevel", "error", "-c:v", "h264", "-i", str(src_ll), "-f", "rawvideo", str(ff_ll)]).returncode == 0
    sl_ll = td / "h264_ll_sl.yuv"
    sp = _run([MEDIA_CLI, "h264-video", src_ll.name, sl_ll.name], cwd=td, timeout=60)
    assert sp.returncode == 0, f"slime h264 lossless failed: {sp.stderr!r}"
    assert sl_ll.read_bytes() == ff_ll.read_bytes(), "H.264 lossless profile 244 mismatch vs ffmpeg"

    # 2. H.264 with B-frames + no-8x8dct + temporal direct + refs=3 (CABAC).
    src_d = td / "h264_b.h264"
    enc_d = _run([
        "ffmpeg", "-y", "-hide_banner", "-loglevel", "error",
        "-f", "lavfi", "-i", "testsrc2=size=96x64:rate=15:duration=0.5",
        "-pix_fmt", "yuv420p", "-c:v", "libx264", "-profile:v", "main",
        "-x264-params", "bframes=3:direct=temporal:ref=3:b-pyramid=normal:log-level=error",
        "-f", "h264", str(src_d),
    ])
    assert enc_d.returncode == 0, f"x264 bframes failed: {enc_d.stderr!r}"
    ff_d = td / "h264_b_ff.yuv"
    assert _run(["ffmpeg", "-y", "-hide_banner", "-loglevel", "error", "-c:v", "h264", "-i", str(src_d), "-f", "rawvideo", str(ff_d)]).returncode == 0
    sl_d = td / "h264_b_sl.yuv"
    sp2 = _run([MEDIA_CLI, "h264-video", src_d.name, sl_d.name], cwd=td, timeout=60)
    assert sp2.returncode == 0, f"slime h264 bframes failed: {sp2.stderr!r}"
    assert sl_d.read_bytes() == ff_d.read_bytes(), "H.264 B-frames temporal direct mismatch vs ffmpeg"

    # 3. Truncated lossless H.264 fails closed cleanly.
    raw_ll = src_ll.read_bytes()
    for frac in (0.15, 0.5, 0.9):
        tp = td / f"h264_trunc_{int(frac*100)}.h264"
        tp.write_bytes(raw_ll[: max(1, int(len(raw_ll) * frac))])
        _check_clean_reject(_run([MEDIA_CLI, "h264-video", tp.name, "no.yuv"], cwd=td), f"h264 trunc {frac}")


def test_vp9_profiles_1_3_and_negatives(td: Path) -> None:
    cases = [
        ("p1_422_8b", "1", "yuv422p", "vp9-ivf", "66x50"),
        ("p1_444_8b", "1", "yuv444p", "vp9-ivf", "66x50"),
        ("p3_422_10b", "3", "yuv422p10le", "vp9-ivf-10", "66x50"),
        ("p3_444_12b", "3", "yuv444p12le", "vp9-ivf-12", "66x50"),
        ("p1_rgb_8b", "1", "gbrp", "vp9-ivf", "64x48"),
    ]
    ivf_map: dict[str, Path] = {}
    for label, prof, pix_fmt, cmd, size in cases:
        ivf = td / f"vp9_{label}.ivf"
        ivf_map[label] = ivf
        enc = _run([
            "ffmpeg", "-y", "-hide_banner", "-loglevel", "error",
            "-f", "lavfi", "-i", f"testsrc2=size={size}:rate=15:duration=0.3",
            "-pix_fmt", pix_fmt, "-c:v", "libvpx-vp9", "-profile:v", prof,
            "-lossless", "1" if pix_fmt == "gbrp" else "0",
            "-b:v", "200k", "-cpu-used", "8", "-threads", "1",
            "-f", "ivf", str(ivf),
        ])
        assert enc.returncode == 0, f"vp9 {label} encode failed: {enc.stderr!r}"
        ff_yuv = td / f"vp9_{label}_ff.yuv"
        lv_yuv = td / f"vp9_{label}_lv.yuv"
        assert _run(["ffmpeg", "-y", "-hide_banner", "-loglevel", "error", "-c:v", "vp9", "-i", str(ivf), "-f", "rawvideo", str(ff_yuv)]).returncode == 0
        assert _run(["ffmpeg", "-y", "-hide_banner", "-loglevel", "error", "-c:v", "libvpx-vp9", "-i", str(ivf), "-f", "rawvideo", str(lv_yuv)]).returncode == 0
        sl_yuv = td / f"vp9_{label}_sl.yuv"
        sp = _run([MEDIA_CLI, cmd, ivf.name, sl_yuv.name], cwd=td, timeout=60)
        assert sp.returncode == 0, f"slime vp9 {label} failed: {sp.stderr!r}"
        got = sl_yuv.read_bytes()
        assert got == ff_yuv.read_bytes(), f"VP9 {label} mismatch vs ffmpeg vp9"
        assert got == lv_yuv.read_bytes(), f"VP9 {label} mismatch vs libvpx-vp9"

    # Negative 1: Profile 3 show_existing_frame with nonzero reserved_zero.
    bad_p3 = td / "vp9_p3_res.ivf"
    _write_ivf(bad_p3, b"VP90", 64, 48, [_vp9_p3_show_existing_bad_reserved()])
    _check_clean_reject(_run([MEDIA_CLI, "vp9-ivf-10", bad_p3.name, "no.yuv"], cwd=td), "vp9 p3 reserved_zero=1")

    # Negative 2: Oversized render_size (65535x65535).
    bad_rs = td / "vp9_big_render.ivf"
    _write_ivf(bad_rs, b"VP90", 64, 64, [_vp9_oversized_render_keyframe()])
    _check_clean_reject(_run([MEDIA_CLI, "vp9-ivf", bad_rs.name, "no.yuv"], cwd=td), "vp9 oversized render_size")

    # Negative 3: Subsampling switch mid-IVF (4:2:2 -> 4:4:4).
    _, _, f422 = _read_ivf(ivf_map["p1_422_8b"])
    _, _, f444 = _read_ivf(ivf_map["p1_444_8b"])
    sw = td / "vp9_sub_switch.ivf"
    _write_ivf(sw, b"VP90", 66, 50, [f422[0], f444[0]])
    _check_clean_reject(_run([MEDIA_CLI, "vp9-ivf", sw.name, "no.yuv"], cwd=td), "vp9 subsampling switch")


def main() -> int:
    for tool in ("ffmpeg", "dav1d"):
        if shutil.which(tool) is None:
            print(f"MISSING tool: {tool}", file=sys.stderr)
            return 2
    with tempfile.TemporaryDirectory(prefix="slime-rev-alpha-d09-vid-") as raw:
        td = Path(raw)
        tests = [
            ("av1_svt_film_grain_and_negatives", test_av1_svt_film_grain_and_negatives),
            ("hevc_main12_slices_and_negatives", test_hevc_main12_slices_and_negatives),
            ("h264_lossless_direct_and_negatives", test_h264_lossless_direct_and_negatives),
            ("vp9_profiles_1_3_and_negatives", test_vp9_profiles_1_3_and_negatives),
        ]
        failed = 0
        for name, fn in tests:
            try:
                fn(td)
                print(f"PASS {name}")
            except Exception as exc:
                failed += 1
                print(f"FAIL {name}: {exc}", file=sys.stderr)
        print(f"BLIND_SUMMARY passed={len(tests) - failed} failed={failed}")
        return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
