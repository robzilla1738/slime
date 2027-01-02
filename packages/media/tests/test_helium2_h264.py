"""Differential and adversarial tests for H.264 LTR/MMCO, lossless bypass, and Direct_4x4."""
from pathlib import Path
import random
import re
import subprocess
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_mp4_video import compare


class BitWriter:
    def __init__(self):
        self.bits = []

    def u(self, n, value):
        for shift in range(n - 1, -1, -1):
            self.bits.append((value >> shift) & 1)

    def flag(self, value):
        self.u(1, 1 if value else 0)

    def ue(self, value):
        code = value + 1
        length = code.bit_length()
        for _ in range(length - 1):
            self.bits.append(0)
        self.u(length, code)

    def se(self, value):
        if value <= 0:
            self.ue(-2 * value)
        else:
            self.ue(2 * value - 1)

    def align_zero(self):
        while len(self.bits) % 8 != 0:
            self.bits.append(0)

    def byte(self, value):
        assert len(self.bits) % 8 == 0
        self.u(8, value & 0xFF)

    def finish(self):
        self.bits.append(1)
        self.align_zero()
        out = bytearray()
        for i in range(0, len(self.bits), 8):
            b = 0
            for j in range(8):
                b = (b << 1) | self.bits[i + j]
            out.append(b)
        return bytes(out)


def nal(header, rbsp):
    out = bytearray(b"\x00\x00\x00\x01")
    out.append(header)
    zeros = 0
    for b in rbsp:
        if zeros >= 2 and b <= 3:
            out.append(3)
            zeros = 0
        out.append(b)
        zeros = zeros + 1 if b == 0 else 0
    return bytes(out)


def make_sps(
    profile=77,
    level=30,
    cols=2,
    rows=2,
    max_refs=2,
    frame_bits=4,
    poc_bits=4,
    direct8=True,
    bypass=False,
    chroma_fmt=1,
    bd_luma=0,
    bd_chroma=0,
):
    w = BitWriter()
    w.u(8, profile)
    w.u(8, 0)
    w.u(8, level)
    w.ue(0)  # sps_id
    if profile in (100, 110, 122, 244):
        w.ue(chroma_fmt)
        if chroma_fmt == 3:
            w.flag(False)
        w.ue(bd_luma)
        w.ue(bd_chroma)
        w.flag(bypass)
        w.flag(False)  # seq_scaling_matrix_present_flag
    w.ue(frame_bits - 4)
    w.ue(0)  # poc_type = 0
    w.ue(poc_bits - 4)
    w.ue(max_refs)
    w.flag(False)  # gaps_in_frame_num_value_allowed_flag
    w.ue(cols - 1)
    w.ue(rows - 1)
    w.flag(True)  # frame_mbs_only_flag
    w.flag(direct8)
    w.flag(False)  # frame_cropping_flag
    w.flag(False)  # vui_parameters_present_flag
    return nal(0x67, w.finish())


def make_pps(cabac=False, l0=0, l1=0, qp=26, deblock=False, transform8=False, cr_offset=0):
    w = BitWriter()
    w.ue(0)  # pps_id
    w.ue(0)  # sps_id
    w.flag(cabac)
    w.flag(False)  # bottom_field_pic_order_in_frame_present_flag
    w.ue(0)  # num_slice_groups_minus1
    w.ue(l0)
    w.ue(l1)
    w.flag(False)  # weighted_pred_flag
    w.u(2, 0)  # weighted_bipred_idc
    w.se(qp - 26)
    w.se(qp - 26)
    w.se(0)  # chroma_qp_index_offset
    w.flag(deblock)
    w.flag(False)  # constrained_intra_pred_flag
    w.flag(False)  # redundant_pic_cnt_present_flag
    if transform8 or cr_offset != 0:
        w.flag(transform8)
        w.flag(False)
        w.se(cr_offset)
    return nal(0x68, w.finish())


def write_pcm_mb(w, y_block, u_block, v_block, mb_type):
    w.ue(mb_type)
    w.align_zero()
    for p in y_block:
        w.byte(p)
    for p in u_block:
        w.byte(p)
    for p in v_block:
        w.byte(p)


def make_pcm_frame(width, height, seed):
    rng = random.Random(seed)
    y = bytes(rng.randrange(16, 240) for _ in range(width * height))
    cw, ch = width // 2, height // 2
    u = bytes(rng.randrange(16, 240) for _ in range(cw * ch))
    v = bytes(rng.randrange(16, 240) for _ in range(cw * ch))
    return y, u, v


def mb_planes(frame, width, mb_x, mb_y):
    y_full, u_full, v_full = frame
    y = []
    for row in range(16):
        start = (mb_y * 16 + row) * width + mb_x * 16
        y.extend(y_full[start:start + 16])
    cw = width // 2
    u = []
    v = []
    for row in range(8):
        start = (mb_y * 8 + row) * cw + mb_x * 8
        u.extend(u_full[start:start + 8])
        v.extend(v_full[start:start + 8])
    return y, u, v


def write_slice_header(
    w,
    slice_type,
    frame_num,
    poc,
    idr=False,
    idr_id=0,
    frame_bits=4,
    poc_bits=4,
    spatial=True,
    override_refs=None,
    rplm_l0=None,
    rplm_l1=None,
    idr_lt=False,
    mmco=None,
    retained=True,
    qp_delta=0,
    deblock=False,
    disable_deblock=1,
):
    w.ue(0)  # first_mb_in_slice
    w.ue(slice_type)
    w.ue(0)  # pps_id
    w.u(frame_bits, frame_num)
    if idr:
        w.ue(idr_id)
    w.u(poc_bits, poc)
    if slice_type in (1, 6):
        w.flag(spatial)
    if slice_type in (0, 1, 5, 6):
        if override_refs is None:
            w.flag(False)
        else:
            w.flag(True)
            w.ue(override_refs[0])
            if slice_type in (1, 6):
                w.ue(override_refs[1])
        if rplm_l0 is None:
            w.flag(False)
        else:
            w.flag(True)
            for idc, val in rplm_l0:
                w.ue(idc)
                if idc in (0, 1, 2):
                    w.ue(val)
            w.ue(3)
        if slice_type in (1, 6):
            if rplm_l1 is None:
                w.flag(False)
            else:
                w.flag(True)
                for idc, val in rplm_l1:
                    w.ue(idc)
                    if idc in (0, 1, 2):
                        w.ue(val)
                w.ue(3)
    if idr:
        w.flag(False)  # no_output_of_prior_pics_flag
        w.flag(idr_lt)
    elif retained and mmco is not None:
        w.flag(True)
        for op in mmco:
            w.ue(op[0])
            for arg in op[1:]:
                w.ue(arg)
        w.ue(0)
    elif retained:
        w.flag(False)
    w.se(qp_delta)
    if deblock:
        w.ue(disable_deblock)
        if disable_deblock != 1:
            w.se(0)
            w.se(0)


def write_ref_idx(w, idx, num_active):
    if num_active <= 1:
        return
    if num_active == 2:
        w.flag(idx == 0)
    else:
        w.ue(idx)


def write_cavlc_total_coeff_nc0(w, total, trailing_ones):
    # Minimal Table 9-5 entries for nC in 0..1 when encoding 1 nonzero coeff.
    if total == 0 and trailing_ones == 0:
        w.u(1, 1)
    elif total == 1 and trailing_ones == 1:
        w.u(2, 0b01)
    else:
        raise ValueError((total, trailing_ones))


def write_cavlc_single_dc(w, val, nc=0):
    # Single nonzero coefficient at scan position 0 in a 4x4 luma/AC block.
    if abs(val) == 1:
        write_cavlc_total_coeff_nc0(w, 1, 1)
        w.flag(val < 0)
    else:
        # total_coeff=1, trailing_ones=0 for nC 0..1: code 000101 (6 bits)
        w.u(6, 0b000101)
        # level_code = 2*(|val|-1) + sign; for suffixLength=0 and |val|<=7:
        # wait: first coeff with T1<3 subtracts 2 before coding (level_code_eff = level_code - 2)
        level_code = 2 * (abs(val) - 1) + (1 if val < 0 else 0) - 2
        if level_code < 14:
            for _ in range(level_code):
                w.flag(False)
            w.flag(True)
        elif level_code < 30:
            for _ in range(14):
                w.flag(False)
            w.flag(True)
            w.u(4, level_code - 14)
        else:
            raise ValueError(val)
    # total_zeros = 0 for total_coeff = 1 (Table 9-7: code 1)
    w.u(1, 1)


def make_idr_pcm_nal(frame, cols, rows, poc=0, idr_id=0, idr_lt=False, qp=26, deblock=False, poc_bits=4):
    w = BitWriter()
    write_slice_header(w, 2, 0, poc, idr=True, idr_id=idr_id, idr_lt=idr_lt, poc_bits=poc_bits, deblock=deblock)
    width = cols * 16
    for my in range(rows):
        for mx in range(cols):
            y, u, v = mb_planes(frame, width, mx, my)
            write_pcm_mb(w, y, u, v, 25)
    return nal(0x65, w.finish())


def make_p_pcm_nal(frame, cols, rows, frame_num, poc, ref_idc=0x61, mmco=None, poc_bits=4, frame_bits=4, deblock=False):
    w = BitWriter()
    write_slice_header(w, 0, frame_num, poc, frame_bits=frame_bits, poc_bits=poc_bits, mmco=mmco, deblock=deblock)
    width = cols * 16
    for my in range(rows):
        for mx in range(cols):
            w.ue(0)  # mb_skip_run
            y, u, v = mb_planes(frame, width, mx, my)
            write_pcm_mb(w, y, u, v, 30)  # P slice I_PCM = 5 + 25
    return nal(ref_idc, w.finish())


def make_p_ref_copy_nal(cols, rows, frame_num, poc, ref_idx, num_active, rplm_l0=None, mmco=None, ref_idc=0x61, poc_bits=4, mv=(0, 0), override_refs=None):
    w = BitWriter()
    write_slice_header(
        w,
        0,
        frame_num,
        poc,
        poc_bits=poc_bits,
        override_refs=override_refs,
        rplm_l0=rplm_l0,
        mmco=mmco,
        retained=(ref_idc & 0x60) != 0,
    )
    for _ in range(cols * rows):
        w.ue(0)  # mb_skip_run
        w.ue(0)  # P_L0_16x16
        write_ref_idx(w, ref_idx, num_active)
        w.se(mv[0])
        w.se(mv[1])
        w.ue(0)  # coded_block_pattern = 0
    return nal(ref_idc, w.finish())


def make_b_direct_nal(cols, rows, frame_num, poc, spatial, override_refs=None, rplm_l0=None, rplm_l1=None, poc_bits=4):
    w = BitWriter()
    write_slice_header(
        w,
        1,
        frame_num,
        poc,
        poc_bits=poc_bits,
        spatial=spatial,
        override_refs=override_refs,
        rplm_l0=rplm_l0,
        rplm_l1=rplm_l1,
        retained=False,
    )
    w.ue(cols * rows)  # B_Skip all macroblocks
    return nal(0x01, w.finish())


def decode_ffmpeg(path, frames):
    out = ffmpeg("-c:v", "h264", "-i", str(path), "-fps_mode", "passthrough", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    return out


def assert_exact(cli, path, name, expected_frames):
    expected = decode_ffmpeg(path, expected_frames)
    compare(cli, path, "h264-video", expected)
    return expected


def assert_rejected(cli, root, data, name, command="h264-video"):
    bad = root / f"bad_{name}.h264"
    prior = root / "prior.yuv"
    prior.write_bytes(b"prior")
    bad.write_bytes(data)
    res = decode(cli, bad, prior, command)
    assert res.returncode == 1 and b"ERR " in res.stderr, (name, res.returncode, res.stderr)
    assert prior.read_bytes() == b"prior", (name, "overwrote output on failure")


def test_ltr_and_mmco(cli, root):
    cols, rows = 2, 2
    w_px, h_px = cols * 16, rows * 16
    frames = [make_pcm_frame(w_px, h_px, 100 + i) for i in range(6)]

    # 1a: IDR marked as LTR 0, sliding window keeps LTR 0 while evicting ST refs, plus idc=2 reorder.
    s = bytearray()
    s += make_sps(profile=77, cols=cols, rows=rows, max_refs=2, poc_bits=6)
    s += make_pps(cabac=False, l0=0)
    s += make_idr_pcm_nal(frames[0], cols, rows, poc=0, idr_lt=True, poc_bits=6)
    s += make_p_pcm_nal(frames[1], cols, rows, frame_num=1, poc=2, poc_bits=6)
    # Sliding window with max_refs=2 evicts frame 1 (ST), keeping frame 0 (LTR 0).
    s += make_p_pcm_nal(frames[2], cols, rows, frame_num=2, poc=4, poc_bits=6)
    # Default L0: [frame 2 (ST), frame 0 (LTR 0)]. Reorder LTR 0 to index 0 with idc=2.
    s += make_p_ref_copy_nal(cols, rows, frame_num=3, poc=6, ref_idx=0, num_active=2,
                             rplm_l0=[(2, 0)], override_refs=(1,), poc_bits=6)
    # Confirm default order still has frame 2 (ST) at L0[0] and frame 0 (LTR 0) at L0[1].
    s += make_p_ref_copy_nal(cols, rows, frame_num=4, poc=8, ref_idx=1, num_active=2,
                             override_refs=(1,), poc_bits=6, ref_idc=0x01)
    p = root / "ltr_idr_sliding.h264"
    p.write_bytes(s)
    exp = assert_exact(cli, p, "ltr_idr_sliding", 5)
    fsize = w_px * h_px * 3 // 2
    assert exp[3 * fsize:4 * fsize] == b"".join(frames[0])
    assert exp[4 * fsize:5 * fsize] == b"".join(frames[0])
    print("ltr_idr_sliding exact")

    # 1b: Full MMCO 4, 3, 6, 2, 1, 4(shrink), 0 plus LTR ascending sort in L0.
    s = bytearray()
    s += make_sps(profile=77, cols=cols, rows=rows, max_refs=3, poc_bits=6)
    s += make_pps(cabac=False, l0=0)
    s += make_idr_pcm_nal(frames[0], cols, rows, poc=0, poc_bits=6)
    # Set MaxLongTermFrameIdx = 1 (plus1 = 2), promote frame 0 (diff=0) to LTR 1.
    s += make_p_pcm_nal(frames[1], cols, rows, frame_num=1, poc=2, mmco=[(4, 2), (3, 0, 1)], poc_bits=6)
    # Mark current frame 2 as LTR 0 (MMCO 6). Now active: frame 1 (ST), frame 2 (LTR 0), frame 0 (LTR 1).
    s += make_p_pcm_nal(frames[2], cols, rows, frame_num=2, poc=4, mmco=[(6, 0)], poc_bits=6)
    # Verify default L0 ordering: [ST frame 1, LTR 0 frame 2, LTR 1 frame 0].
    s += make_p_ref_copy_nal(cols, rows, frame_num=3, poc=6, ref_idx=2, num_active=3,
                             override_refs=(2,), poc_bits=6, ref_idc=0x01)
    # Replace LTR 0 with frame 1 (MMCO 3 diff=1 lt=0), unmark old LTR 1 (MMCO 2 lt=1).
    # Then shrink MaxLongTermFrameIdx to 0 (MMCO 4 plus1=1) keeping LTR 0.
    s += make_p_pcm_nal(frames[3], cols, rows, frame_num=3, poc=8,
                        mmco=[(3, 1, 0), (2, 1), (4, 1)], poc_bits=6)
    # Frame 3 is ST (idx 0), frame 1 is LTR 0 (idx 1). Copy LTR 0, then unmark ST frame 3 (MMCO 1 diff=0).
    s += make_p_ref_copy_nal(cols, rows, frame_num=4, poc=10, ref_idx=1, num_active=2,
                             override_refs=(1,), mmco=[(1, 0)], poc_bits=6)
    # Now active: frame 4 (ST, copy of frame 1) at idx 0, frame 1 (LTR 0) at idx 1. Shrink max_lt to none (MMCO 4 plus1=0).
    s += make_p_ref_copy_nal(cols, rows, frame_num=5, poc=12, ref_idx=1, num_active=2,
                             override_refs=(1,), mmco=[(4, 0)], poc_bits=6, ref_idc=0x61)
    # Final non-ref copy from L0[0] (frame 1).
    s += make_p_ref_copy_nal(cols, rows, frame_num=6, poc=14, ref_idx=0, num_active=1,
                             override_refs=(0,), poc_bits=6, ref_idc=0x01)
    p = root / "ltr_mmco_all.h264"
    p.write_bytes(s)
    exp = assert_exact(cli, p, "ltr_mmco_all", 8)
    assert exp[3 * fsize:4 * fsize] == b"".join(frames[0])
    assert exp[5 * fsize:6 * fsize] == b"".join(frames[1])
    assert exp[6 * fsize:7 * fsize] == b"".join(frames[1])
    print("ltr_mmco_all exact")

    # 1c: MMCO 5 resets all refs, max_long_term_frame_idx, frame_num, and POC origin.
    s = bytearray()
    s += make_sps(profile=77, cols=cols, rows=rows, max_refs=3, poc_bits=6)
    s += make_pps(cabac=False, l0=0)
    s += make_idr_pcm_nal(frames[0], cols, rows, poc=0, poc_bits=6)
    s += make_p_pcm_nal(frames[1], cols, rows, frame_num=1, poc=2, mmco=[(4, 1), (3, 0, 0)], poc_bits=6)
    # MMCO 5 resets frame_num->0 and POC->0 after decoding this frame.
    s += make_p_pcm_nal(frames[2], cols, rows, frame_num=2, poc=4, mmco=[(5,)], poc_bits=6)
    # Next ref picture has frame_num=1, poc=2; references frame 2 (now frame_num=0, poc=0).
    s += make_p_ref_copy_nal(cols, rows, frame_num=1, poc=2, ref_idx=0, num_active=1, poc_bits=6)
    # And a B-frame referencing reset origin (poc=0, 4 -> B poc=2) using frame_num=2.
    s = bytearray()
    s += make_sps(profile=77, cols=cols, rows=rows, max_refs=3, poc_bits=6)
    s += make_pps(cabac=False, l0=0)
    s += make_idr_pcm_nal(frames[0], cols, rows, poc=0, poc_bits=6)
    s += make_p_pcm_nal(frames[1], cols, rows, frame_num=1, poc=4, mmco=[(4, 1), (3, 0, 0)], poc_bits=6)
    s += make_p_pcm_nal(frames[2], cols, rows, frame_num=2, poc=8, mmco=[(5,)], poc_bits=6)
    s += make_p_pcm_nal(frames[3], cols, rows, frame_num=1, poc=4, poc_bits=6)
    s += make_b_direct_nal(cols, rows, frame_num=2, poc=2, spatial=True, override_refs=(1, 1), poc_bits=6)
    p = root / "ltr_mmco5.h264"
    p.write_bytes(s)
    assert_exact(cli, p, "ltr_mmco5", 5)
    print("ltr_mmco5 exact")

    # 1d: B-slice temporal direct with LTR refIdxL0 (no POC scaling: mvL0=mvCol, mvL1=0)
    # and B-slice spatial direct with LTR colPic (colZeroFlag=0).
    s = bytearray()
    s += make_sps(profile=77, cols=cols, rows=rows, max_refs=2, poc_bits=6)
    s += make_pps(cabac=False, l0=0, l1=0)
    # Frame 0: IDR marked as LTR 0 (poc=0).
    s += make_idr_pcm_nal(frames[0], cols, rows, poc=0, idr_lt=True, poc_bits=6)
    # Frame 1 (poc=8, frame_num=1): P-frame with all MBs predicting from LTR 0 (L0[0]) with MV=(16, 0).
    s += make_p_ref_copy_nal(cols, rows, frame_num=1, poc=8, ref_idx=0, num_active=1, mv=(16, 0), poc_bits=6)
    # Frame 2 (poc=2, frame_num=2): temporal B_Skip.
    # L0 = [frame 1 (ST, poc=8), frame 0 (LTR 0, poc=0)], L1 = [frame 1 (ST, poc=8), frame 0 (LTR 0, poc=0)] -> swap L1 -> [frame 0, frame 1].
    # Reorder L1 so frame 1 (ST, colPic with mv=(16,0)->LTR 0) is L1[0], and L0 so frame 0 (LTR 0) is L0[0].
    s += make_b_direct_nal(cols, rows, frame_num=2, poc=2, spatial=False,
                           override_refs=(1, 1), rplm_l0=[(2, 0)], rplm_l1=[(0, 0)], poc_bits=6)
    p = root / "ltr_temporal_direct.h264"
    p.write_bytes(s)
    assert_exact(cli, p, "ltr_temporal_direct", 3)
    print("ltr_temporal_direct exact")

    # Spatial direct with LTR colPic (colZeroFlag must be 0 when RefPicList1[0] is long-term).
    s = bytearray()
    s += make_sps(profile=77, cols=cols, rows=rows, max_refs=2, poc_bits=6)
    s += make_pps(cabac=False, l0=0, l1=0)
    s += make_idr_pcm_nal(frames[0], cols, rows, poc=0, poc_bits=6)
    # Frame 1 (poc=4): copy of frame 0 with MV=(0,0), marked as LTR 0.
    s += make_p_ref_copy_nal(cols, rows, frame_num=1, poc=4, ref_idx=0, num_active=1,
                             mmco=[(4, 1), (6, 0)], poc_bits=6)
    # Frame 2 (poc=2): B-slice with L1[0]=LTR 0 (colPic, mv=0), L0[0]=frame 0 (ST).
    # MB 0 uses B_L0_16x16 mv=(20, 0); MB 1..3 use B_Skip (spatial direct).
    # If colZeroFlag wrongly fires, MB 1..3 get (0,0) instead of (20,0).
    w = BitWriter()
    write_slice_header(w, 1, 2, 2, poc_bits=6, spatial=True, override_refs=(1, 1),
                       rplm_l0=[(0, 1)], rplm_l1=[(2, 0)], retained=False)
    w.ue(0)  # mb_skip_run for MB 0
    w.ue(1)  # B_L0_16x16
    write_ref_idx(w, 0, 2)
    w.se(20)
    w.se(0)
    w.ue(0)  # cbp = 0
    w.ue(cols * rows - 1)  # B_Skip remaining MBs
    s += nal(0x01, w.finish())
    p = root / "ltr_spatial_colzero.h264"
    p.write_bytes(s)
    assert_exact(cli, p, "ltr_spatial_colzero", 3)
    print("ltr_spatial_colzero exact")

    # 1e: Real libx264 stream exercising MMCO op 1 (intra-refresh).
    ir = root / "x264_mmco1.h264"
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=64x64:rate=12", "-frames:v", "12",
           "-pix_fmt", "yuv420p", "-threads", "1", "-c:v", "libx264",
           "-x264-params", "ref=3:intra-refresh=1:keyint=10:scenecut=0", str(ir))
    trace = subprocess.run(["ffmpeg", "-i", str(ir), "-c:v", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], capture_output=True, text=True, check=True).stderr
    assert re.search(r"memory_management_control_operation\s+[01]+ = 1", trace)
    assert_exact(cli, ir, "x264_mmco1", 12)
    print("x264_mmco1 exact")

    # Negative tests for LTR/MMCO validation.
    sps_p = make_sps(profile=77, cols=cols, rows=rows, max_refs=2, poc_bits=6)
    pps_p = make_pps(cabac=False, l0=0)
    idr_st = make_idr_pcm_nal(frames[0], cols, rows, poc=0, poc_bits=6)
    idr_lt = make_idr_pcm_nal(frames[0], cols, rows, poc=0, idr_lt=True, poc_bits=6)
    neg_cases = [
        ("mmco_op7", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(7,)], poc_bits=6)),
        ("mmco1_missing", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(1, 5)], poc_bits=6)),
        ("mmco1_hits_ltr", sps_p + pps_p + idr_lt + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(1, 0)], poc_bits=6)),
        ("mmco2_missing", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(2, 0)], poc_bits=6)),
        ("mmco3_no_max", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(3, 0, 0)], poc_bits=6)),
        ("mmco3_oob_idx", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(4, 1), (3, 0, 1)], poc_bits=6)),
        ("mmco3_after_mmco1", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(4, 1), (1, 0), (3, 0, 0)], poc_bits=6)),
        ("mmco4_exceeds_max_refs", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(4, 3)], poc_bits=6)),
        ("mmco6_no_max", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(6, 0)], poc_bits=6)),
        ("mmco5_dup", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(5,), (5,)], poc_bits=6)),
        ("mmco6_dup", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, mmco=[(4, 2), (6, 0), (6, 1)], poc_bits=6)),
        ("rplm_missing_ltr", sps_p + pps_p + idr_st + make_p_ref_copy_nal(cols, rows, 1, 2, 0, 1, rplm_l0=[(2, 0)], poc_bits=6)),
        ("idr_lt_max_refs_0", make_sps(profile=77, cols=cols, rows=rows, max_refs=0, poc_bits=6) + pps_p + idr_lt),
        ("sliding_all_ltr", sps_p + pps_p + idr_lt + make_p_pcm_nal(frames[1], cols, rows, 1, 2, mmco=[(4, 2), (6, 1)], poc_bits=6) +
         make_p_pcm_nal(frames[2], cols, rows, 2, 4, poc_bits=6) + make_p_ref_copy_nal(cols, rows, 3, 6, 0, 1, poc_bits=6)),
    ]
    for name, payload in neg_cases:
        assert_rejected(cli, root, payload, name)
    print("LTR/MMCO negative cases rejected")


def test_lossless_bypass(cli, root):
    for name, source, frames, params in [
        ("ll_i_cabac_8x8", "testsrc2=size=96x80", 1, "keyint=1:8x8dct=1:partitions=all:cabac=1"),
        ("ll_p_cabac_8x8", "testsrc2=size=130x94:rate=12", 8, "ref=3:8x8dct=1:partitions=all:cabac=1:weightp=2:slices=2:deblock=0,0"),
        ("ll_p_cabac_4x4", "testsrc=size=96x64:rate=12", 6, "ref=2:8x8dct=0:partitions=i4x4,p8x8,p4x4:cabac=1:deblock=1,1"),
        ("ll_p_cavlc_8x8", "testsrc2=size=114x78:rate=12", 6, "ref=2:8x8dct=1:partitions=all:cabac=0:no-deblock=1"),
        ("ll_p_cavlc_4x4", "testsrc2=size=80x64:rate=12", 6, "ref=2:8x8dct=0:partitions=all:cabac=0:deblock=0,0"),
    ]:
        path = root / f"{name}.h264"
        ffmpeg("-f", "lavfi", "-i", source, "-frames:v", str(frames), "-pix_fmt", "yuv420p",
               "-threads", "1", "-c:v", "libx264", "-qp", "0", "-x264-params", params, str(path))
        expected = assert_exact(cli, path, name, frames)
        if name == "ll_p_cabac_8x8":
            mp4 = root / "ll_remux.mp4"
            ffmpeg("-i", str(path), "-c:v", "copy", str(mp4))
            compare(cli, mp4, "mp4-h264", expected)
            # Corrupt avcC profile 244 extension byte.
            blob = bytearray(mp4.read_bytes())
            idx = blob.index(b"avcC")
            end = idx - 4 + int.from_bytes(blob[idx - 4:idx], "big")
            assert blob[end - 4:end] == bytes([253, 248, 248, 0])
            blob[end - 3] |= 1
            assert_rejected(cli, root, bytes(blob), "ll_bad_avcc", "mp4-h264")
        print(name, "exact")

    # High-contrast rawvideo roundtrip verifying true lossless equality with original samples.
    w_px, h_px, nframes = 64, 48, 4
    rng = random.Random(2027)
    raw = bytearray()
    for f in range(nframes):
        for y in range(h_px):
            for x in range(w_px):
                if (x + f * 3) % 8 < 4 and y < 24:
                    raw.append(255 if (y % 2 == 0) else 0)
                else:
                    raw.append(rng.randrange(0, 256))
        raw.extend(rng.randrange(0, 256) for _ in range((w_px // 2) * (h_px // 2) * 2))
    raw_path = root / "contrast.yuv"
    raw_path.write_bytes(raw)
    enc = root / "contrast.h264"
    ffmpeg("-f", "rawvideo", "-pixel_format", "yuv420p", "-s", f"{w_px}x{h_px}", "-i", str(raw_path),
           "-c:v", "libx264", "-qp", "0", "-threads", "1", "-x264-params", "8x8dct=1:partitions=all:cabac=1:deblock=0,0", str(enc))
    exp = assert_exact(cli, enc, "contrast", nframes)
    assert exp == bytes(raw), "lossless encode did not match original rawvideo"
    print("contrast lossless roundtrip exact")

    # Constructed lossless B-slice (inter bypass) + mixed-QP deblock boundary check.
    cols, rows = 2, 1
    f0 = make_pcm_frame(32, 16, 701)
    s = bytearray()
    s += make_sps(profile=244, cols=cols, rows=rows, max_refs=2, poc_bits=4, bypass=True)
    s += make_pps(cabac=False, qp=0, deblock=True)
    s += make_idr_pcm_nal(f0, cols, rows, poc=0, qp=0, deblock=True)
    # B-slice at qp=0 with B_L0_16x16 and a nonzero raw residual (bypass inter add) in luma block 0.
    w = BitWriter()
    write_slice_header(w, 1, 1, 2, poc_bits=4, spatial=True, retained=False, qp_delta=0, deblock=True, disable_deblock=0)
    w.ue(0)  # mb_skip_run
    w.ue(1)  # B_L0_16x16
    w.se(0)
    w.se(0)
    w.ue(2)  # coded_block_pattern = 1 (luma 8x8 block 0) via INTER_PATTERN[2] == 1
    w.se(0)  # mb_qp_delta
    write_cavlc_single_dc(w, 5)
    write_cavlc_total_coeff_nc0(w, 0, 0)
    write_cavlc_total_coeff_nc0(w, 0, 0)
    write_cavlc_total_coeff_nc0(w, 0, 0)
    w.ue(1)  # skip MB 1
    s += nal(0x01, w.finish())
    p = root / "ll_b_slice.h264"
    p.write_bytes(s)
    assert_exact(cli, p, "ll_b_slice", 2)
    print("ll_b_slice exact")

    # Mixed-QP P-frame with deblocking enabled: MB 0 lossy (qp=40), MB 1 wraps mod-52 into lossless bypass (qp=0 via delta=+12).
    # Per H.264 §8.7.2.1 (and FFmpeg), deblocking still uses mean(40, 0)=20 across the mixed-QP edge.
    s = bytearray()
    s += make_sps(profile=244, cols=2, rows=1, max_refs=1, poc_bits=4, bypass=True)
    s += make_pps(cabac=False, qp=40, deblock=True)
    f_edge = (
        bytes([130 if (i % 32) < 16 else 125 for i in range(32 * 16)]),
        bytes([128] * (16 * 8)),
        bytes([128] * (16 * 8)),
    )
    s += make_idr_pcm_nal(f_edge, 2, 1, poc=0, qp=40, deblock=True)
    w = BitWriter()
    write_slice_header(w, 0, 1, 2, poc_bits=4, qp_delta=0, deblock=True, disable_deblock=0)
    # MB 0: P_L0_16x16 with qp=40 and nonzero residual (+1 DC).
    w.ue(0)
    w.ue(0)
    w.se(0)
    w.se(0)
    w.ue(2)  # cbp = 1
    w.se(0)  # mb_qp_delta = 0 (qp stays 40)
    write_cavlc_single_dc(w, 1)
    write_cavlc_total_coeff_nc0(w, 0, 0)
    write_cavlc_total_coeff_nc0(w, 0, 0)
    write_cavlc_total_coeff_nc0(w, 0, 0)
    # MB 1: P_L0_16x16 with qp_delta=+12 (40+12 mod 52 -> 0 -> TransformBypassModeFlag=1) and raw +1 residual.
    w.ue(0)
    w.ue(0)
    w.se(0)
    w.se(0)
    w.ue(2)  # cbp = 1
    w.se(12)  # qp -> 0 (bypass)
    write_cavlc_single_dc(w, 1)
    write_cavlc_total_coeff_nc0(w, 0, 0)
    write_cavlc_total_coeff_nc0(w, 0, 0)
    write_cavlc_total_coeff_nc0(w, 0, 0)
    s += nal(0x61, w.finish())
    pm = root / "ll_mixed_deblock.h264"
    pm.write_bytes(s)
    exp = assert_exact(cli, pm, "ll_mixed_deblock", 2)
    fs = 32 * 16 * 3 // 2
    assert list(exp[fs + 14:fs + 18]) == [130, 129, 127, 125], list(exp[fs + 14:fs + 18])
    print("ll_mixed_deblock exact")

    # Negative: profile 244 with non-4:2:0 or >8-bit, and truncated lossless stream.
    assert_rejected(cli, root, make_sps(profile=244, chroma_fmt=3, bypass=True) + make_pps(qp=0) + make_idr_pcm_nal(make_pcm_frame(32, 32, 1), 2, 2), "ll_444")
    assert_rejected(cli, root, make_sps(profile=244, bd_luma=2, bypass=True) + make_pps(qp=0) + make_idr_pcm_nal(make_pcm_frame(32, 32, 1), 2, 2), "ll_10bit")
    assert_rejected(cli, root, enc.read_bytes()[:-16], "ll_trunc")
    print("lossless negative cases rejected")


def test_direct_4x4(cli, root):
    cols, rows = 2, 2
    w_px, h_px = cols * 16, rows * 16
    f0 = make_pcm_frame(w_px, h_px, 901)

    def build_stream(direct8, spatial):
        s = bytearray()
        s += make_sps(profile=77, cols=cols, rows=rows, max_refs=2, poc_bits=4, direct8=direct8)
        s += make_pps(cabac=False, l0=0, l1=0)
        s += make_idr_pcm_nal(f0, cols, rows, poc=0, poc_bits=4)
        # P-frame (poc=4, frame_num=1): put P_8x8 (with P_L0_4x4) on MB 0 (temporal) and MB 1 (spatial)
        # so alternating 4x4 blocks inside the same 8x8 block have mv=(0,0) and |mv|>=16.
        w = BitWriter()
        write_slice_header(w, 0, 1, 4, poc_bits=4)
        # Sub-MB MVD pairs chosen so absolute MVs mix (0,0) and >=16 within each 8x8 block.
        mvs_mb0 = [
            (0, 0), (16, 0), (0, 12), (24, -8),
            (0, 0), (20, 4), (-12, 0), (0, 0),
            (12, 12), (0, 0), (0, 0), (-16, 8),
            (0, 0), (8, -12), (16, 16), (0, 0),
        ]
        mvs_mb1 = [
            (0, 0), (24, 0), (20, 0), (-20, 0),
            (-24, 0), (0, 0), (0, 0), (24, 0),
            (0, 0), (24, 0), (20, 0), (-20, 0),
            (0, 0), (24, 0), (0, 0), (0, 0),
        ]
        if spatial:
            # Keep MB 0 at mv=(0,0) so MB 1's 4x4 predictors start clean at (0,0) and mix colZeroFlag=0/1.
            w.ue(0)
            w.ue(0)
            w.se(0)
            w.se(0)
            w.ue(0)
            mv_list_seq = (mvs_mb1,)
        else:
            mv_list_seq = (mvs_mb0, mvs_mb1)
        for mv_list in mv_list_seq:
            w.ue(0)  # mb_skip_run
            w.ue(3)  # P_8x8
            for _ in range(4):
                w.ue(3)  # P_L0_4x4
            for dx, dy in mv_list:
                w.se(dx)
                w.se(dy)
            w.ue(0)  # cbp = 0
        # MB 2..3: P_L0_16x16 with distinct non-zero MVs.
        for dx, dy in [(0, 8), (-8, -8)]:
            w.ue(0)
            w.ue(0)
            w.se(dx)
            w.se(dy)
            w.ue(0)
        s += nal(0x61, w.finish())

        # B-frame (poc=2, frame_num=2): MB 0..3 Direct (and test spatial MB 0 with non-zero neighbor MV).
        bw = BitWriter()
        write_slice_header(bw, 1, 2, 2, poc_bits=4, spatial=spatial, override_refs=(1, 1), retained=False)
        if spatial:
            # Give MB 0 an explicit B_L0_16x16 MV=(16, 4) so MB 1..3 spatial direct has non-zero predictor,
            # and test MB 1..3 with B_Direct_16x16 / B_8x8(B_Direct_8x8).
            bw.ue(0)
            bw.ue(1)  # B_L0_16x16
            write_ref_idx(bw, 0, 2)
            bw.se(16)
            bw.se(4)
            bw.ue(0)
            # MB 1..3: B_Direct_16x16
            for _ in range(3):
                bw.ue(0)
                bw.ue(0)
                bw.ue(0)
        else:
            # MB 0: B_Direct_16x16, MB 1: B_8x8 with four B_Direct_8x8, MB 2..3: B_Skip.
            bw.ue(0)
            bw.ue(0)
            bw.ue(0)
            bw.ue(0)
            bw.ue(22)  # B_8x8
            for _ in range(4):
                bw.ue(0)  # B_Direct_8x8
            bw.ue(0)
            bw.ue(2)  # B_Skip MB 2..3
        s += nal(0x01, bw.finish())
        return bytes(s)

    for spatial, label in [(False, "temporal"), (True, "spatial")]:
        d4 = root / f"direct4_{label}.h264"
        d8 = root / f"direct8_{label}.h264"
        d4.write_bytes(build_stream(False, spatial))
        d8.write_bytes(build_stream(True, spatial))
        out4 = assert_exact(cli, d4, f"direct4_{label}", 3)
        out8 = assert_exact(cli, d8, f"direct8_{label}", 3)
        assert out4 != out8, f"Direct_4x4 {label} must differ from Direct_8x8"
        print(f"direct4_{label} exact (and differs from direct8)")

    # Negative: truncated Direct_4x4 stream.
    assert_rejected(cli, root, (root / "direct4_temporal.h264").read_bytes()[:-6], "direct4_trunc")
    print("Direct_4x4 negative case rejected")


def exercise(cli, root):
    test_ltr_and_mmco(cli, root)
    test_lossless_bypass(cli, root)
    test_direct_4x4(cli, root)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
